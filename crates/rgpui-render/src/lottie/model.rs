//! Lottie JSON 子集模型与解析。
//!
//! 支持 Phase 1/2/3 所需的结构：合成元信息、资源表与字体表、形状层/纯色层/空层/
//! 预合成层/图片层/文本层、图层遮罩、混合模式与图层效果、形状组、贝塞尔路径、
//! 矩形/椭圆/星形图元、纯色与渐变填充/描边、虚线、修剪路径、重复器、圆角与变换。
//! 未知形状类型会作为 [`LottieShapeItem::Unsupported`] 跳过，不因导出工具
//! 携带的额外字段而中断解析；所有数值统一解析为 `f32`，不读取系统时钟。

use std::error::Error;
use std::fmt;

use serde_json::Value;

use super::expr::{LottieEvalContext, LottieExpression};

/// Lottie 解析错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LottieError {
    /// JSON 语法错误。
    InvalidJson(String),
    /// 根节点或必需字段缺失。
    MissingField(&'static str),
    /// 字段类型或数值不符合预期。
    InvalidProperty(String),
    /// 关键帧序列不合法。
    InvalidKeyframes(String),
    /// 渐变停止点数据不合法。
    InvalidGradient(String),
    /// 合成尺寸或帧率非法。
    InvalidComposition(String),
}

impl fmt::Display for LottieError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidJson(message) => write!(f, "Lottie JSON 无效：{message}"),
            Self::MissingField(field) => write!(f, "Lottie 缺少必需字段：{field}"),
            Self::InvalidProperty(message) => write!(f, "Lottie 属性无效：{message}"),
            Self::InvalidKeyframes(message) => write!(f, "Lottie 关键帧无效：{message}"),
            Self::InvalidGradient(message) => write!(f, "Lottie 渐变无效：{message}"),
            Self::InvalidComposition(message) => write!(f, "Lottie 合成无效：{message}"),
        }
    }
}

impl Error for LottieError {}

/// 贝塞尔缓动控制点（X/Y 各一个或两个分量，分别对应多维属性）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BezierEase {
    /// 出控制点 X（时间比例 0..=1）。
    pub x1: f32,
    /// 出控制点 Y（值比例，可以超出 0..=1 形成回弹）。
    pub y1: f32,
    /// 入控制点 X（时间比例 0..=1）。
    pub x2: f32,
    /// 入控制点 Y（值比例）。
    pub y2: f32,
}

impl Default for BezierEase {
    fn default() -> Self {
        Self {
            x1: 0.0,
            y1: 0.0,
            x2: 1.0,
            y2: 1.0,
        }
    }
}

impl BezierEase {
    /// 从 Lottie 关键帧的 `o`（出控制点）与 `i`（入控制点）解析；
    /// 多维属性在数组中逐维给出控制点，Phase 1 取首分量统一驱动整组值。
    fn parse(out: Option<&Value>, inn: Option<&Value>) -> Result<Self, LottieError> {
        let mut ease = Self::default();
        if let Some(out) = out {
            ease.x1 = first_number(field(out, "x")?)?;
            ease.y1 = first_number(field(out, "y")?)?;
        }
        if let Some(inn) = inn {
            ease.x2 = first_number(field(inn, "x")?)?;
            ease.y2 = first_number(field(inn, "y")?)?;
        }
        Ok(ease)
    }
}

/// Lottie 贝塞尔路径数据：`v` 顶点、`i` 入切线、`o` 出切线（均相对顶点）、`c` 闭合。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LottiePathData {
    /// 顶点坐标。
    pub vertices: Vec<[f32; 2]>,
    /// 每个顶点的入切线（相对偏移）。
    pub in_tangents: Vec<[f32; 2]>,
    /// 每个顶点的出切线（相对偏移）。
    pub out_tangents: Vec<[f32; 2]>,
    /// 路径是否闭合。
    pub closed: bool,
}

/// 数值、路径或文本属性的一次求值结果。
#[derive(Clone, Debug, PartialEq)]
pub enum LottieValue {
    /// 标量（透明度、旋转、宽度、修剪百分比等）。
    Scalar(f32),
    /// 向量（位置、锚点、缩放、颜色、大小等）。
    Vec(Vec<f32>),
    /// 贝塞尔路径。
    Path(LottiePathData),
    /// 文本（文本层的源文本，离散切换）。
    Text(String),
}

impl LottieValue {
    /// 取标量值；非标量返回默认值。
    pub fn as_scalar(&self) -> f32 {
        match self {
            Self::Scalar(v) => *v,
            Self::Vec(values) => values.first().copied().unwrap_or(0.0),
            Self::Path(_) | Self::Text(_) => 0.0,
        }
    }

    /// 取二维坐标；缺失分量补 `default`。
    pub fn as_vec2(&self, default: [f32; 2]) -> [f32; 2] {
        match self {
            Self::Vec(values) => [
                values.first().copied().unwrap_or(default[0]),
                values.get(1).copied().unwrap_or(default[1]),
            ],
            Self::Scalar(v) => [*v, default[1]],
            Self::Path(_) | Self::Text(_) => default,
        }
    }

    /// 取 RGBA 颜色（0..=1）；不足 4 个分量时 alpha 补 1。
    pub fn as_color(&self) -> [f32; 4] {
        match self {
            Self::Vec(values) => [
                values.first().copied().unwrap_or(1.0),
                values.get(1).copied().unwrap_or(1.0),
                values.get(2).copied().unwrap_or(1.0),
                values.get(3).copied().unwrap_or(1.0),
            ],
            Self::Scalar(v) => [*v, *v, *v, 1.0],
            Self::Path(_) | Self::Text(_) => [1.0, 1.0, 1.0, 1.0],
        }
    }

    /// 取路径数据；非路径返回 `None`。
    pub fn as_path(&self) -> Option<&LottiePathData> {
        match self {
            Self::Path(path) => Some(path),
            _ => None,
        }
    }

    /// 取文本内容；非文本返回 `None`。
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text.as_str()),
            _ => None,
        }
    }
}

/// 关键帧：Lottie 的 `s`/`e` 与 `o`/`i` 缓动、`h` 保持、空间切线 `to`/`ti`。
#[derive(Clone, Debug, PartialEq)]
pub struct LottieKeyframe {
    /// 关键帧时间（合成帧号）。
    pub time: f32,
    /// 起始值。
    pub value: LottieValue,
    /// 结束值（旧版导出会显式给出；新版由下一关键帧的 `s` 提供）。
    pub end_value: Option<LottieValue>,
    /// 时间缓动：`(x1, y1)` 来自 `o`，`(x2, y2)` 来自 `i`。
    pub ease: BezierEase,
    /// 是否为保持关键帧（阶跃，不做插值）。
    pub hold: bool,
    /// 空间出切线（位置动画使用）。
    pub spatial_out: Option<[f32; 2]>,
    /// 空间入切线（位置动画使用）。
    pub spatial_in: Option<[f32; 2]>,
}

/// 可静态可动画的属性：静态属性只有一个关键帧，采样时直接返回。
#[derive(Clone, Debug, PartialEq)]
pub struct LottieProperty {
    /// 按时间升序排列的关键帧。
    keyframes: Vec<LottieKeyframe>,
    /// 可选表达式（JSON 中的 `x` 字段，解析失败时忽略）。
    expression: Option<LottieExpression>,
}

impl LottieProperty {
    /// 用静态值构造属性。
    pub fn constant(value: LottieValue) -> Self {
        Self {
            keyframes: vec![LottieKeyframe {
                time: 0.0,
                value,
                end_value: None,
                ease: BezierEase::default(),
                hold: false,
                spatial_out: None,
                spatial_in: None,
            }],
            expression: None,
        }
    }

    /// 用关键帧序列构造属性（要求非空且按时间升序）。
    pub fn animated(keyframes: Vec<LottieKeyframe>) -> Result<Self, LottieError> {
        if keyframes.is_empty() {
            return Err(LottieError::InvalidKeyframes("关键帧序列为空".into()));
        }
        if keyframes.windows(2).any(|pair| pair[1].time < pair[0].time) {
            return Err(LottieError::InvalidKeyframes("关键帧时间必须非递减".into()));
        }
        Ok(Self {
            keyframes,
            expression: None,
        })
    }

    /// 关键帧列表。
    pub fn keyframes(&self) -> &[LottieKeyframe] {
        &self.keyframes
    }

    /// 是否包含动画关键帧。
    pub fn is_animated(&self) -> bool {
        self.keyframes.len() > 1
    }

    /// 表达式源码（`x` 字段）；未提供、为空或语法不在子集内时返回 `None`。
    pub fn expression(&self) -> Option<&str> {
        self.expression.as_ref().map(LottieExpression::source)
    }

    /// 内部访问已解析表达式（供属性求值使用）。
    pub(crate) fn expression_node(&self) -> Option<&LottieExpression> {
        self.expression.as_ref()
    }
}

/// 渐变颜色停止点（位置 0..=1，RGBA 0..=1）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LottieGradientStop {
    /// 停止点位置（0..=1）。
    pub offset: f32,
    /// RGBA 颜色。
    pub color: [f32; 4],
}

/// 渐变规格：线性（1）或径向（2），支持颜色与透明度停止点。
#[derive(Clone, Debug, PartialEq)]
pub struct LottieGradient {
    /// 1=线性，2=径向。
    pub kind: u8,
    /// 颜色停止点。
    pub color_stops: Vec<(f32, [f32; 3])>,
    /// 透明度停止点（可选，按位置线性插值后合并到颜色停止点）。
    pub alpha_stops: Vec<(f32, f32)>,
}

impl LottieGradient {
    /// 合并颜色与透明度停止点，输出位置升序的 RGBA 停止点列表。
    pub fn stops(&self) -> Vec<LottieGradientStop> {
        let mut stops: Vec<LottieGradientStop> = self
            .color_stops
            .iter()
            .map(|(offset, rgb)| LottieGradientStop {
                offset: offset.clamp(0.0, 1.0),
                color: [rgb[0], rgb[1], rgb[2], self.alpha_at(*offset)],
            })
            .collect();
        stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
        stops
    }

    /// 按位置采样透明度停止点；无透明度停止点时返回 1。
    fn alpha_at(&self, offset: f32) -> f32 {
        if self.alpha_stops.is_empty() {
            return 1.0;
        }
        let mut stops = self.alpha_stops.clone();
        stops.sort_by(|a, b| a.0.total_cmp(&b.0));
        if offset <= stops[0].0 {
            return stops[0].1;
        }
        if offset >= stops[stops.len() - 1].0 {
            return stops[stops.len() - 1].1;
        }
        for pair in stops.windows(2) {
            let (x0, y0) = pair[0];
            let (x1, y1) = pair[1];
            if offset >= x0 && offset <= x1 {
                let t = if (x1 - x0).abs() > 1e-6 {
                    (offset - x0) / (x1 - x0)
                } else {
                    0.0
                };
                return y0 + (y1 - y0) * t;
            }
        }
        1.0
    }
}

/// 描边虚线数组中的一项（`d` 数组，如 `{"n":"d","v":...}`）。
#[derive(Clone, Debug, PartialEq)]
pub struct LottieDash {
    /// 项类型：`d`=实线长度，`g`=间隔长度，`o`=整体偏移。
    pub name: String,
    /// 可动画的数值属性（Lottie 坐标系长度）。
    pub value: LottieProperty,
}

/// 图层混合模式（`bm`），与 After Effects 混合模式编码一致。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LottieBlendMode {
    /// 正常（0）。
    #[default]
    Normal,
    /// 正片叠底（1）。
    Multiply,
    /// 滤色（2）。
    Screen,
    /// 叠加（3）。
    Overlay,
    /// 变暗（4）。
    Darken,
    /// 变亮（5）。
    Lighten,
    /// 颜色减淡（6）。
    ColorDodge,
    /// 颜色加深（7）。
    ColorBurn,
    /// 强光（8）。
    HardLight,
    /// 柔光（9）。
    SoftLight,
    /// 差值（10）。
    Difference,
    /// 排除（11）。
    Exclusion,
    /// 色相（12）。
    Hue,
    /// 饱和度（13）。
    Saturation,
    /// 颜色（14）。
    Color,
    /// 明度（15）。
    Luminosity,
}

impl LottieBlendMode {
    /// 由 Lottie `bm` 编码构造；未知编码回退到正常。
    pub fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Multiply,
            2 => Self::Screen,
            3 => Self::Overlay,
            4 => Self::Darken,
            5 => Self::Lighten,
            6 => Self::ColorDodge,
            7 => Self::ColorBurn,
            8 => Self::HardLight,
            9 => Self::SoftLight,
            10 => Self::Difference,
            11 => Self::Exclusion,
            12 => Self::Hue,
            13 => Self::Saturation,
            14 => Self::Color,
            15 => Self::Luminosity,
            _ => Self::Normal,
        }
    }

    /// 返回 Lottie `bm` 编码。
    pub fn code(self) -> u8 {
        match self {
            Self::Normal => 0,
            Self::Multiply => 1,
            Self::Screen => 2,
            Self::Overlay => 3,
            Self::Darken => 4,
            Self::Lighten => 5,
            Self::ColorDodge => 6,
            Self::ColorBurn => 7,
            Self::HardLight => 8,
            Self::SoftLight => 9,
            Self::Difference => 10,
            Self::Exclusion => 11,
            Self::Hue => 12,
            Self::Saturation => 13,
            Self::Color => 14,
            Self::Luminosity => 15,
        }
    }
}

/// 图层效果（`ef` 数组），仅解析本子集支持的效果，其余静默跳过。
#[derive(Clone, Debug, PartialEq)]
pub enum LottieEffect {
    /// 高斯模糊（`ty = 29`）。
    GaussianBlur {
        /// 模糊半径（合成坐标系）。
        radius: LottieProperty,
    },
    /// 投影（`ty = 25`）。
    DropShadow {
        /// 阴影颜色（RGBA 0..=1）。
        color: LottieProperty,
        /// 不透明度 0..=100。
        opacity: LottieProperty,
        /// 方向角（度，0=向右，90=向下）。
        direction: LottieProperty,
        /// 偏移距离（合成坐标系）。
        distance: LottieProperty,
        /// 柔和度 / 模糊半径（合成坐标系）。
        softness: LottieProperty,
    },
    /// 填充效果（`ty = 21`）：以纯色覆盖图层已有像素。
    Fill {
        /// 颜色（RGBA 0..=1）。
        color: LottieProperty,
        /// 不透明度 0..=100。
        opacity: LottieProperty,
    },
}

/// 变换属性集合（图层与形状组共用）。
#[derive(Clone, Debug, PartialEq)]
pub struct LottieTransform {
    /// 透明度 0..=100。
    pub opacity: LottieProperty,
    /// 旋转角（度，顺时针）。
    pub rotation: LottieProperty,
    /// 位置（合成坐标）；分离维度时仅保存其关键帧在帧 0 的静态合成值，
    /// 实时采样请用 [`sample_position`](Self::sample_position)。
    pub position: LottieProperty,
    /// 分离维度位置 `{s: true, x, y}`：分别保存 x/y 标量属性（可各自动画与带表达式）；
    /// `None` 表示使用组合的 [`position`](Self::position)。
    pub separated_position: Option<[LottieProperty; 2]>,
    /// 锚点（局部坐标）。
    pub anchor: LottieProperty,
    /// 缩放百分比 `[100, 100]`。
    pub scale: LottieProperty,
}

impl Default for LottieTransform {
    fn default() -> Self {
        Self {
            opacity: LottieProperty::constant(LottieValue::Scalar(100.0)),
            rotation: LottieProperty::constant(LottieValue::Scalar(0.0)),
            position: LottieProperty::constant(LottieValue::Vec(vec![0.0, 0.0])),
            separated_position: None,
            anchor: LottieProperty::constant(LottieValue::Vec(vec![0.0, 0.0])),
            scale: LottieProperty::constant(LottieValue::Vec(vec![100.0, 100.0])),
        }
    }
}

/// 形状项：路径、参数化图元、画刷、修剪路径或嵌套组。
#[derive(Clone, Debug, PartialEq)]
pub enum LottieShapeItem {
    /// 形状组（含子项与组变换）。
    Group {
        /// 组名。
        name: String,
        /// 组内形状项。
        items: Vec<LottieShapeItem>,
        /// 组变换。
        transform: LottieTransform,
    },
    /// 贝塞尔路径（`ty = "sh"`）。
    Path {
        /// 形状名。
        name: String,
        /// 路径属性。
        path: LottieProperty,
    },
    /// 椭圆（`ty = "el"`）。
    Ellipse {
        /// 形状名。
        name: String,
        /// 中心位置。
        position: LottieProperty,
        /// 宽高。
        size: LottieProperty,
    },
    /// 矩形（`ty = "rc"`）。
    Rect {
        /// 形状名。
        name: String,
        /// 中心位置。
        position: LottieProperty,
        /// 宽高。
        size: LottieProperty,
        /// 圆角半径。
        radius: LottieProperty,
    },
    /// 星形 / 多边形（`ty = "sr"`）。
    Polystar {
        /// 形状名。
        name: String,
        /// 1=星形，2=多边形。
        kind: u8,
        /// 顶点数。
        points: LottieProperty,
        /// 中心位置。
        position: LottieProperty,
        /// 旋转角（度）。
        rotation: LottieProperty,
        /// 外半径。
        outer_radius: LottieProperty,
        /// 内半径（星形）。
        inner_radius: LottieProperty,
        /// 外圆角。
        outer_roundness: LottieProperty,
        /// 内圆角。
        inner_roundness: LottieProperty,
    },
    /// 纯色填充（`ty = "fl"`）。
    Fill {
        /// 颜色（RGBA 0..=1）。
        color: LottieProperty,
        /// 透明度 0..=100。
        opacity: LottieProperty,
        /// 填充规则：1=非零，2=奇偶。
        rule: u8,
    },
    /// 纯色描边（`ty = "st"`）。
    Stroke {
        /// 颜色（RGBA 0..=1）。
        color: LottieProperty,
        /// 透明度 0..=100。
        opacity: LottieProperty,
        /// 线宽。
        width: LottieProperty,
        /// 端点：1=平头，2=圆头，3=方头。
        line_cap: u8,
        /// 拐角：1=斜接，2=圆角，3=斜切。
        line_join: u8,
        /// 斜接上限。
        miter_limit: f32,
        /// 虚线数组（`d`；空表示实线）。
        dashes: Vec<LottieDash>,
    },
    /// 渐变填充（`ty = "gf"`）。
    GradientFill {
        /// 1=线性，2=径向。
        kind: u8,
        /// 渐变起点。
        start: LottieProperty,
        /// 渐变终点。
        end: LottieProperty,
        /// 渐变停止点。
        gradient: LottieGradient,
        /// 透明度 0..=100。
        opacity: LottieProperty,
        /// 填充规则：1=非零，2=奇偶。
        rule: u8,
    },
    /// 渐变描边（`ty = "gs"`）。
    GradientStroke {
        /// 1=线性，2=径向。
        kind: u8,
        /// 渐变起点。
        start: LottieProperty,
        /// 渐变终点。
        end: LottieProperty,
        /// 渐变停止点。
        gradient: LottieGradient,
        /// 透明度 0..=100。
        opacity: LottieProperty,
        /// 线宽。
        width: LottieProperty,
        /// 端点：1=平头，2=圆头，3=方头。
        line_cap: u8,
        /// 拐角：1=斜接，2=圆角，3=斜切。
        line_join: u8,
        /// 斜接上限。
        miter_limit: f32,
        /// 虚线数组（`d`；空表示实线）。
        dashes: Vec<LottieDash>,
    },
    /// 修剪路径（`ty = "tm"`）：按弧长裁剪路径范围。
    Trim {
        /// 起点百分比 0..=100。
        start: LottieProperty,
        /// 终点百分比 0..=100。
        end: LottieProperty,
        /// 偏移角（度，360° 为一周）。
        offset: LottieProperty,
        /// 1=同时作用各子路径，2=按整条连续路径作用。
        mode: u8,
    },
    /// 重复器（`ty = "rp"`）：将已累积的路径复制多份并逐份插值变换。
    Repeater {
        /// 副本数量。
        copies: LottieProperty,
        /// 起始副本偏移。
        offset: LottieProperty,
        /// 副本间累积变换。
        transform: LottieTransform,
        /// 起始副本不透明度 0..=100（`tr.so`）。
        start_opacity: LottieProperty,
        /// 末尾副本不透明度 0..=100（`tr.eo`）。
        end_opacity: LottieProperty,
        /// 1=下方（先重复后应用后续项），2=上方。
        composite: u8,
    },
    /// 圆角（`ty = "rd"`）：对折线拐角做三次贝塞尔圆角化。
    RoundCorners {
        /// 圆角半径。
        radius: LottieProperty,
    },
    /// 组末尾的变换项（解析时折叠到所在 [`Self::Group`]）。
    Transform,
    /// 本子集暂不支持的形状项（静默跳过，保证向前兼容）。
    Unsupported,
}

/// 图层类型。
#[derive(Clone, Debug, PartialEq)]
pub enum LottieLayerKind {
    /// 形状层（`ty = 4`）。
    Shape,
    /// 纯色层（`ty = 1`）。
    Solid,
    /// 空层 / 父变换层（`ty = 3`）。
    Null,
    /// 预合成层（`ty = 0`），引用 `assets` 中的合成。
    Precomp {
        /// 资源 ID（`refId`）。
        ref_id: String,
        /// 时间伸缩（`sr`，>0 时为慢放倍率）。
        time_stretch: f32,
    },
    /// 图片层（`ty = 2`），引用 `assets` 中的图片。
    Image {
        /// 资源 ID（`refId`）。
        ref_id: String,
    },
    /// 文本层（`ty = 5`）。
    Text,
}

/// 图层遮罩模式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LottieMaskMode {
    /// 相加（`a`）。
    Add,
    /// 相减（`s`）。
    Subtract,
    /// 相交（`i`）。
    Intersect,
    /// 关闭（`n`）。
    None,
}

/// 图层遮罩（`masksProperties` 中的一项）。
#[derive(Clone, Debug, PartialEq)]
pub struct LottieMask {
    /// 遮罩名。
    pub name: String,
    /// 合成模式。
    pub mode: LottieMaskMode,
    /// 遮罩路径（局部坐标）。
    pub path: LottieProperty,
    /// 不透明度 0..=100。
    pub opacity: LottieProperty,
    /// 路径外扩像素（正值扩大遮罩区域）。
    pub expansion: LottieProperty,
    /// 是否反转遮罩区域。
    pub inverted: bool,
}

/// 文本层文档（Lottie `t.d.k` 中的静态或动画源文本）。
#[derive(Clone, Debug, PartialEq)]
pub struct LottieTextDocument {
    /// 文本内容（支持按关键帧离散切换）。
    pub text: LottieProperty,
    /// 字体名（`f`）。
    pub font_name: String,
    /// 字号（`s`）。
    pub font_size: f32,
    /// 行高（`lh`）。
    pub line_height: f32,
    /// 字距（`tr`）。
    pub tracking: f32,
    /// 对齐：0=左，1=右，2=居中（`j`）。
    pub justification: u8,
    /// 填充颜色（`fc`）。
    pub fill_color: Option<[f32; 4]>,
    /// 描边颜色（`sc`）。
    pub stroke_color: Option<[f32; 4]>,
    /// 描边宽度（`sw`）。
    pub stroke_width: f32,
    /// 基线偏移（`ls`）。
    pub baseline_shift: f32,
}

/// 合成资源：预合成或图片。
#[derive(Clone, Debug, PartialEq)]
pub enum LottieAsset {
    /// 预合成资源（`assets[]` 中含 `layers`）。
    Composition {
        /// 资源 ID（`id`）。
        id: String,
        /// 预合成内容。
        composition: Box<LottieComposition>,
    },
    /// 图片资源（`assets[]` 中含 `p` / `u` / `e`）。
    Image {
        /// 资源 ID（`id`）。
        id: String,
        /// 路径与目录拼接后的资源路径。
        path: String,
        /// 内嵌 data URI 中的 base64 内容（`e = 1`）。
        embedded: Option<String>,
    },
}

/// 字体表条目（`fonts.list[]`）。
#[derive(Clone, Debug, PartialEq)]
pub struct LottieFont {
    /// 字体名（`fName`）。
    pub name: String,
    /// 字体族（`fFamily`）。
    pub family: String,
    /// 字体样式（`fStyle`）。
    pub style: String,
    /// 上升高度（`ascent`）。
    pub ascent: f32,
}

/// 合成中的一个图层。
#[derive(Clone, Debug, PartialEq)]
pub struct LottieLayer {
    /// 图层索引（`ind`，用于 `parent` 引用）。
    pub index: u32,
    /// 图层名。
    pub name: String,
    /// 图层类型。
    pub kind: LottieLayerKind,
    /// 入场帧。
    pub in_point: f32,
    /// 出场帧。
    pub out_point: f32,
    /// 时间偏移。
    pub start_time: f32,
    /// 父图层索引。
    pub parent: Option<u32>,
    /// 图层变换。
    pub transform: LottieTransform,
    /// 形状项（仅形状层非空；按 Lottie 绘制顺序存储，渲染时反向遍历）。
    pub shapes: Vec<LottieShapeItem>,
    /// 纯色层颜色（RGBA 0..=1）。
    pub solid_color: Option<[f32; 4]>,
    /// 纯色层尺寸。
    pub solid_size: Option<[f32; 2]>,
    /// 图层混合模式（`bm`）。
    pub blend_mode: LottieBlendMode,
    /// 图层遮罩列表。
    pub masks: Vec<LottieMask>,
    /// 图层效果列表（`ef`）。
    pub effects: Vec<LottieEffect>,
    /// 文本层文档（仅文本层非空）。
    pub text: Option<LottieTextDocument>,
}

/// 解析后的 Lottie 合成（不可变，求值可重复调用）。
#[derive(Clone, Debug, PartialEq)]
pub struct LottieComposition {
    /// 合成名。
    pub name: String,
    /// 合成宽（Lottie 坐标系）。
    pub width: f32,
    /// 合成高（Lottie 坐标系）。
    pub height: f32,
    /// 帧率（帧/秒）。
    pub frame_rate: f32,
    /// 起始帧。
    pub in_point: f32,
    /// 结束帧（不含）。
    pub out_point: f32,
    /// 图层列表（按 Lottie 顺序，索引 0 为最上层）。
    pub layers: Vec<LottieLayer>,
    /// 资源表（预合成与图片）。
    pub assets: Vec<LottieAsset>,
    /// 字体表。
    pub fonts: Vec<LottieFont>,
}

impl LottieComposition {
    /// 从 JSON 文本解析合成。
    pub fn from_json(json: &str) -> Result<Self, LottieError> {
        let root: Value =
            serde_json::from_str(json).map_err(|err| LottieError::InvalidJson(err.to_string()))?;
        Self::from_value(&root)
    }

    /// 从 `serde_json::Value` 解析合成。
    pub fn from_value(root: &Value) -> Result<Self, LottieError> {
        let width = as_f32(field(root, "w")?)
            .ok_or(LottieError::InvalidComposition("w 必须为数值".into()))?;
        let height = as_f32(field(root, "h")?)
            .ok_or(LottieError::InvalidComposition("h 必须为数值".into()))?;
        let frame_rate = as_f32(field(root, "fr")?).unwrap_or(60.0);
        let in_point = as_f32(field(root, "ip")?).unwrap_or(0.0);
        let out_point = as_f32(field(root, "op")?).unwrap_or(60.0);
        if width <= 0.0 || height <= 0.0 || frame_rate <= 0.0 || out_point <= in_point {
            return Err(LottieError::InvalidComposition(
                "尺寸、帧率或帧区间非法".into(),
            ));
        }
        let name = root
            .get("nm")
            .and_then(Value::as_str)
            .unwrap_or("Lottie")
            .to_owned();
        let layers = root
            .get("layers")
            .and_then(Value::as_array)
            .ok_or(LottieError::MissingField("layers"))?
            .iter()
            .map(parse_layer)
            .collect::<Result<Vec<_>, _>>()?;
        let assets = root
            .get("assets")
            .and_then(Value::as_array)
            .map(|array| {
                array
                    .iter()
                    .map(|item| parse_asset(item, width, height, frame_rate))
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?
            .unwrap_or_default();
        let fonts = root
            .get("fonts")
            .and_then(|fonts| fonts.get("list"))
            .and_then(Value::as_array)
            .map(|array| array.iter().filter_map(parse_font).collect())
            .unwrap_or_default();

        Ok(Self {
            name,
            width,
            height,
            frame_rate,
            in_point,
            out_point,
            layers,
            assets,
            fonts,
        })
    }

    /// 总帧数（`out_point - in_point`）。
    pub fn duration_frames(&self) -> f32 {
        self.out_point - self.in_point
    }

    /// 总时长（秒）。
    pub fn duration_secs(&self) -> f32 {
        self.duration_frames() / self.frame_rate
    }

    /// 属性表达式求值上下文（帧率、尺寸与帧区间）。
    pub fn eval_context(&self) -> LottieEvalContext {
        LottieEvalContext {
            frame_rate: self.frame_rate,
            width: self.width,
            height: self.height,
            in_point: self.in_point,
            out_point: self.out_point,
        }
    }
}

/// 读取对象字段并报统一错误。
fn field<'a>(value: &'a Value, name: &'static str) -> Result<&'a Value, LottieError> {
    value.get(name).ok_or(LottieError::MissingField(name))
}

/// 转换为有限 `f32`；NaN / Inf 视为非法。
fn as_f32(value: &Value) -> Option<f32> {
    value.as_f64().map(|v| v as f32).filter(|v| v.is_finite())
}

/// 从数值或单元素数组取首个数。
fn first_number(value: &Value) -> Result<f32, LottieError> {
    match value {
        Value::Array(items) => items
            .first()
            .and_then(as_f32)
            .ok_or_else(|| LottieError::InvalidProperty("缓动控制点不是数值".into())),
        _ => as_f32(value).ok_or_else(|| LottieError::InvalidProperty("缓动控制点不是数值".into())),
    }
}

/// 读取可选的 `u8` 枚举字段，缺失时返回默认值。
fn u8_or(value: &Value, name: &str, default: u8) -> u8 {
    value
        .get(name)
        .and_then(as_f32)
        .map(|v| v.round() as u8)
        .unwrap_or(default)
}

/// 读取可选的 `f32` 字段，缺失时返回默认值。
fn f32_or(value: &Value, name: &str, default: f32) -> f32 {
    value.get(name).and_then(as_f32).unwrap_or(default)
}

/// 解析图层。
fn parse_layer(value: &Value) -> Result<LottieLayer, LottieError> {
    let ty = u8_or(value, "ty", 0);
    let ref_id = || {
        value
            .get("refId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let kind = match ty {
        0 => LottieLayerKind::Precomp {
            ref_id: ref_id(),
            time_stretch: f32_or(value, "sr", 1.0).abs().max(1e-3),
        },
        1 => LottieLayerKind::Solid,
        2 => LottieLayerKind::Image { ref_id: ref_id() },
        3 => LottieLayerKind::Null,
        4 => LottieLayerKind::Shape,
        5 => LottieLayerKind::Text,
        _ => LottieLayerKind::Null,
    };
    let shapes = match value.get("shapes") {
        Some(Value::Array(items)) => items
            .iter()
            .map(parse_shape_item)
            .collect::<Result<Vec<_>, _>>()?,
        _ => Vec::new(),
    };
    let solid_color = value.get("sc").and_then(parse_vec).map(|values| {
        [
            values.first().copied().unwrap_or(1.0),
            values.get(1).copied().unwrap_or(1.0),
            values.get(2).copied().unwrap_or(1.0),
            values.get(3).copied().unwrap_or(1.0),
        ]
    });
    let solid_size = value
        .get("sw")
        .and_then(as_f32)
        .map(|w| [w, value.get("sh").and_then(as_f32).unwrap_or(w)]);
    let text = if matches!(kind, LottieLayerKind::Text) {
        value.get("t").map(parse_text_document).transpose()?
    } else {
        None
    };
    let masks = value
        .get("masksProperties")
        .and_then(Value::as_array)
        .map(|array| array.iter().map(parse_mask).collect::<Result<Vec<_>, _>>())
        .transpose()?
        .unwrap_or_default();
    let effects = value
        .get("ef")
        .and_then(Value::as_array)
        .map(|array| array.iter().filter_map(parse_effect).collect())
        .unwrap_or_default();
    Ok(LottieLayer {
        index: u8_or(value, "ind", 0) as u32,
        name: value
            .get("nm")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        kind,
        in_point: f32_or(value, "ip", 0.0),
        out_point: if ty == 0 || ty == 4 {
            f32_or(value, "op", f32::MAX)
        } else {
            f32_or(value, "op", 0.0)
        },
        start_time: f32_or(value, "st", 0.0),
        parent: value.get("parent").and_then(as_f32).map(|v| v as u32),
        transform: parse_transform(value.get("ks"))?,
        shapes,
        solid_color,
        solid_size,
        blend_mode: LottieBlendMode::from_code(u8_or(value, "bm", 0)),
        masks,
        effects,
        text,
    })
}

/// 解析图层效果数组中的一项；不支持的效果返回 `None`。
fn parse_effect(value: &Value) -> Option<LottieEffect> {
    if value.get("en").and_then(Value::as_bool) == Some(false) {
        return None;
    }
    let params = value.get("ef").and_then(Value::as_array);
    let param = |names: &[&str], index: usize| -> Option<&Value> {
        let list = params?;
        list.iter()
            .find(|item| {
                item.get("nm").and_then(Value::as_str).is_some_and(|name| {
                    names
                        .iter()
                        .any(|candidate| name.eq_ignore_ascii_case(candidate))
                })
            })
            .or_else(|| list.get(index))
            .and_then(|item| item.get("v"))
    };
    match u8_or(value, "ty", 0) {
        29 => {
            let fallback = parse_property_or(
                value,
                "v",
                LottieProperty::constant(LottieValue::Scalar(0.0)),
            )
            .ok()?;
            let radius = param(&["blurriness", "blur"], 0)
                .and_then(|v| parse_property(v).ok())
                .unwrap_or(fallback);
            Some(LottieEffect::GaussianBlur { radius })
        }
        25 => {
            let color = param(&["shadow color", "color"], 0)?;
            let opacity = param(&["opacity"], 1)?;
            let direction = param(&["direction"], 2)?;
            let distance = param(&["distance"], 3)?;
            let softness = param(&["softness", "blur"], 4)?;
            Some(LottieEffect::DropShadow {
                color: parse_property(color).ok()?,
                opacity: parse_property(opacity).ok()?,
                direction: parse_property(direction).ok()?,
                distance: parse_property(distance).ok()?,
                softness: parse_property(softness).ok()?,
            })
        }
        21 => {
            let color = param(&["fill color", "color"], 0)?;
            let opacity = param(&["fill opacity", "opacity"], 1)?;
            Some(LottieEffect::Fill {
                color: parse_property(color).ok()?,
                opacity: parse_property(opacity).ok()?,
            })
        }
        _ => None,
    }
}

/// 解析描边虚线数组 `d`。
fn parse_dashes(value: Option<&Value>) -> Result<Vec<LottieDash>, LottieError> {
    let Some(Value::Array(items)) = value else {
        return Ok(Vec::new());
    };
    let mut dashes = Vec::with_capacity(items.len());
    for item in items {
        let name = item
            .get("n")
            .or_else(|| item.get("nm"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let value = parse_property_or(
            item,
            "v",
            LottieProperty::constant(LottieValue::Scalar(0.0)),
        )?;
        dashes.push(LottieDash { name, value });
    }
    Ok(dashes)
}

/// 解析资源表条目：预合成或图片。
fn parse_asset(
    value: &Value,
    fallback_width: f32,
    fallback_height: f32,
    fallback_frame_rate: f32,
) -> Result<LottieAsset, LottieError> {
    let id = value
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if value.get("layers").is_some() {
        let width = value.get("w").and_then(as_f32).unwrap_or(fallback_width);
        let height = value.get("h").and_then(as_f32).unwrap_or(fallback_height);
        let frame_rate = value
            .get("fr")
            .and_then(as_f32)
            .unwrap_or(fallback_frame_rate);
        let in_point = value.get("ip").and_then(as_f32).unwrap_or(0.0);
        let out_point = value.get("op").and_then(as_f32).unwrap_or(f32::MAX);
        let layers = value
            .get("layers")
            .and_then(Value::as_array)
            .ok_or(LottieError::MissingField("layers"))?
            .iter()
            .map(parse_layer)
            .collect::<Result<Vec<_>, _>>()?;
        let name = value
            .get("nm")
            .and_then(Value::as_str)
            .unwrap_or(&id)
            .to_owned();
        return Ok(LottieAsset::Composition {
            id,
            composition: Box::new(LottieComposition {
                name,
                width,
                height,
                frame_rate,
                in_point,
                out_point,
                layers,
                assets: Vec::new(),
                fonts: Vec::new(),
            }),
        });
    }
    let dir = value.get("u").and_then(Value::as_str).unwrap_or("");
    let file = value.get("p").and_then(Value::as_str).unwrap_or("");
    let embedded = if value.get("e").and_then(as_f32).unwrap_or(0.0) >= 0.5 {
        Some(
            file.strip_prefix("data:")
                .and_then(|uri| uri.split_once(',').map(|(_, data)| data))
                .unwrap_or(file)
                .to_owned(),
        )
    } else {
        None
    };
    Ok(LottieAsset::Image {
        id,
        path: format!("{dir}{file}"),
        embedded,
    })
}

/// 解析字体表条目。
fn parse_font(value: &Value) -> Option<LottieFont> {
    Some(LottieFont {
        name: value.get("fName")?.as_str()?.to_owned(),
        family: value
            .get("fFamily")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        style: value
            .get("fStyle")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        ascent: value.get("ascent").and_then(as_f32).unwrap_or(0.0),
    })
}

/// 解析图层遮罩。
fn parse_mask(value: &Value) -> Result<LottieMask, LottieError> {
    let mode = match value.get("mode").and_then(Value::as_str).unwrap_or("a") {
        "s" => LottieMaskMode::Subtract,
        "i" => LottieMaskMode::Intersect,
        "n" => LottieMaskMode::None,
        _ => LottieMaskMode::Add,
    };
    Ok(LottieMask {
        name: value
            .get("nm")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        mode,
        path: parse_property_or(
            value,
            "pt",
            LottieProperty::constant(LottieValue::Path(LottiePathData::default())),
        )?,
        opacity: parse_property_or(
            value,
            "o",
            LottieProperty::constant(LottieValue::Scalar(100.0)),
        )?,
        expansion: parse_property_or(
            value,
            "x",
            LottieProperty::constant(LottieValue::Scalar(0.0)),
        )?,
        inverted: value.get("inv").and_then(Value::as_bool).unwrap_or(false),
    })
}

/// 解析文本层文档与可动画的源文本。
fn parse_text_document(value: &Value) -> Result<LottieTextDocument, LottieError> {
    let source = field(value, "d")?;
    let key_list = field(source, "k")?
        .as_array()
        .ok_or_else(|| LottieError::InvalidProperty("文本层 d.k 必须为数组".into()))?;
    let mut keyframes = Vec::with_capacity(key_list.len());
    let mut first_doc = None;
    for item in key_list {
        let time = item.get("t").and_then(as_f32).unwrap_or(0.0);
        let doc = item.get("s").unwrap_or(item);
        first_doc.get_or_insert(doc);
        let text = doc
            .get("t")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        keyframes.push(LottieKeyframe {
            time,
            value: LottieValue::Text(text),
            end_value: None,
            ease: BezierEase::default(),
            hold: true,
            spatial_out: None,
            spatial_in: None,
        });
    }
    let mut text = if keyframes.len() <= 1 {
        LottieProperty::constant(
            first_doc
                .and_then(|doc| doc.get("t"))
                .and_then(Value::as_str)
                .map_or_else(
                    || LottieValue::Text(String::new()),
                    |s| LottieValue::Text(s.to_owned()),
                ),
        )
    } else {
        LottieProperty::animated(keyframes)?
    };
    // 源文本属性 `t.d` 的 `x` 表达式：按帧生成文本（如字幕、计数器）。
    if let Some(source_expression) = source.get("x").and_then(Value::as_str) {
        text.expression = LottieExpression::parse(source_expression);
    }
    let doc = first_doc.unwrap_or(&Value::Null);
    Ok(LottieTextDocument {
        text,
        font_name: doc
            .get("f")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        font_size: doc.get("s").and_then(as_f32).unwrap_or(24.0),
        line_height: doc.get("lh").and_then(as_f32).unwrap_or(0.0),
        tracking: doc.get("tr").and_then(as_f32).unwrap_or(0.0),
        justification: u8_or(doc, "j", 0),
        fill_color: doc.get("fc").and_then(parse_vec).map(|v| {
            [
                v.first().copied().unwrap_or(1.0),
                v.get(1).copied().unwrap_or(1.0),
                v.get(2).copied().unwrap_or(1.0),
                v.get(3).copied().unwrap_or(1.0),
            ]
        }),
        stroke_color: doc.get("sc").and_then(parse_vec).map(|v| {
            [
                v.first().copied().unwrap_or(0.0),
                v.get(1).copied().unwrap_or(0.0),
                v.get(2).copied().unwrap_or(0.0),
                v.get(3).copied().unwrap_or(1.0),
            ]
        }),
        stroke_width: doc.get("sw").and_then(as_f32).unwrap_or(0.0),
        baseline_shift: doc.get("ls").and_then(as_f32).unwrap_or(0.0),
    })
}

/// 解析图层或形状组变换；缺字段沿用恒等变换。
fn parse_transform(value: Option<&Value>) -> Result<LottieTransform, LottieError> {
    let Some(value) = value else {
        return Ok(LottieTransform::default());
    };
    // 位置支持分离维度对象 `{s: true, x: ..., y: ...}`：保留 x/y 两个属性（含各自动画与表达式），
    // 同时把帧 0 的关键帧值合并进 `position` 供只读该字段的调用方使用。
    let mut separated_position = None;
    let position = match value.get("p") {
        Some(pos) if pos.get("s").and_then(Value::as_bool) == Some(true) => {
            let x = parse_property(field(pos, "x")?)?;
            let y = parse_property(field(pos, "y")?)?;
            let combined = LottieProperty::constant(LottieValue::Vec(vec![
                x.sample_keyframes(0.0).as_scalar(),
                y.sample_keyframes(0.0).as_scalar(),
            ]));
            separated_position = Some([x, y]);
            combined
        }
        Some(pos) => parse_property(pos)?,
        None => LottieTransform::default().position,
    };
    Ok(LottieTransform {
        opacity: parse_property_or(value, "o", LottieTransform::default().opacity)?,
        rotation: parse_property_or(value, "r", LottieTransform::default().rotation)?,
        position,
        separated_position,
        anchor: parse_property_or(value, "a", LottieTransform::default().anchor)?,
        scale: parse_property_or(value, "s", LottieTransform::default().scale)?,
    })
}

/// 解析可选属性；缺失时返回默认值。
fn parse_property_or(
    value: &Value,
    name: &str,
    default: LottieProperty,
) -> Result<LottieProperty, LottieError> {
    match value.get(name) {
        Some(prop) => parse_property(prop),
        None => Ok(default),
    }
}

/// 解析数值数组（忽略非数值分量）。
fn parse_vec(value: &Value) -> Option<Vec<f32>> {
    let items = value.as_array()?;
    let mut result = Vec::with_capacity(items.len());
    for item in items {
        result.push(as_f32(item)?);
    }
    Some(result)
}

/// 解析二维点数组。
fn parse_vec2_array(value: &Value) -> Option<Vec<[f32; 2]>> {
    let items = value.as_array()?;
    let mut result = Vec::with_capacity(items.len());
    for item in items {
        let pair = item.as_array()?;
        result.push([as_f32(pair.first()?)?, as_f32(pair.get(1)?)?]);
    }
    Some(result)
}

/// 解析路径数据对象 `{v, i, o, c}`。
fn parse_path_data(value: &Value) -> Result<LottiePathData, LottieError> {
    let vertices = parse_vec2_array(field(value, "v")?)
        .ok_or_else(|| LottieError::InvalidProperty("路径顶点 v 非法".into()))?;
    let in_tangents = parse_vec2_array(field(value, "i")?)
        .ok_or_else(|| LottieError::InvalidProperty("路径入切线 i 非法".into()))?;
    let out_tangents = parse_vec2_array(field(value, "o")?)
        .ok_or_else(|| LottieError::InvalidProperty("路径出切线 o 非法".into()))?;
    if in_tangents.len() != vertices.len() || out_tangents.len() != vertices.len() {
        return Err(LottieError::InvalidProperty(
            "路径切线与顶点数量不一致".into(),
        ));
    }
    Ok(LottiePathData {
        vertices,
        in_tangents,
        out_tangents,
        closed: value.get("c").and_then(Value::as_bool).unwrap_or(false),
    })
}

/// 解析属性值为标量 / 向量 / 路径 / 文本。
fn parse_value(value: &Value) -> Result<LottieValue, LottieError> {
    if let Some(text) = value.as_str() {
        return Ok(LottieValue::Text(text.to_owned()));
    }
    if let Some(number) = as_f32(value) {
        return Ok(LottieValue::Scalar(number));
    }
    if value.is_object() && value.get("v").is_some() {
        return Ok(LottieValue::Path(parse_path_data(value)?));
    }
    if let Some(vec) = parse_vec(value) {
        return Ok(LottieValue::Vec(vec));
    }
    Err(LottieError::InvalidProperty(format!(
        "无法识别的属性值：{value}"
    )))
}

/// 解析关键帧的 `s` / `e`：Lottie 常把标量包裹成单元素数组，路径包裹成单元素对象数组。
fn parse_keyframe_value(value: &Value) -> Result<LottieValue, LottieError> {
    if let Some(array) = value.as_array() {
        if array.len() == 1 && (array[0].is_object() || array[0].is_array()) {
            return parse_value(&array[0]);
        }
    }
    parse_value(value)
}

/// 解析静态或动画属性；可选的 `x` 表达式解析失败时静默回退关键帧求值。
pub fn parse_property(value: &Value) -> Result<LottieProperty, LottieError> {
    let animated = value.get("a").and_then(as_f32).unwrap_or(0.0) >= 0.5;
    let data = field(value, "k")?;
    let mut property = if !animated {
        LottieProperty::constant(parse_keyframe_value(data)?)
    } else {
        let array = data
            .as_array()
            .ok_or_else(|| LottieError::InvalidKeyframes("动画属性 k 必须为数组".into()))?;
        let mut keyframes = Vec::with_capacity(array.len());
        for item in array {
            let time = as_f32(field(item, "t")?)
                .ok_or_else(|| LottieError::InvalidKeyframes("关键帧 t 非法".into()))?;
            let raw_value = item.get("s").unwrap_or(item);
            let parsed = parse_keyframe_value(raw_value)?;
            let end_value = match item.get("e") {
                Some(end) => Some(parse_keyframe_value(end)?),
                None => None,
            };
            let spatial_out = item
                .get("to")
                .and_then(parse_vec)
                .and_then(|v| (v.len() >= 2).then_some([v[0], v[1]]));
            let spatial_in = item
                .get("ti")
                .and_then(parse_vec)
                .and_then(|v| (v.len() >= 2).then_some([v[0], v[1]]));
            keyframes.push(LottieKeyframe {
                time,
                value: parsed,
                end_value,
                ease: BezierEase::parse(item.get("o"), item.get("i"))?,
                hold: item.get("h").and_then(as_f32).unwrap_or(0.0) >= 0.5,
                spatial_out,
                spatial_in,
            });
        }
        LottieProperty::animated(keyframes)?
    };
    if let Some(source) = value.get("x").and_then(Value::as_str) {
        property.expression = LottieExpression::parse(source);
    }
    Ok(property)
}

/// 解析渐变对象 `{p, k}`。
fn parse_gradient(value: &Value) -> Result<LottieGradient, LottieError> {
    let count = u8_or(value, "p", 0) as usize;
    let prop = field(value, "k")?;
    let flat = prop
        .get("k")
        .unwrap_or(prop)
        .as_array()
        .ok_or_else(|| LottieError::InvalidGradient("渐变数据 k 必须为数组".into()))?;
    let numbers = flat
        .iter()
        .map(as_f32)
        .collect::<Option<Vec<f32>>>()
        .ok_or_else(|| LottieError::InvalidGradient("渐变数据包含非数值".into()))?;
    let color_count = if count > 0 { count } else { numbers.len() / 4 };
    let mut color_stops = Vec::with_capacity(color_count);
    for index in 0..color_count {
        let base = index * 4;
        if base + 3 >= numbers.len() {
            return Err(LottieError::InvalidGradient("渐变颜色停止点不足".into()));
        }
        color_stops.push((
            numbers[base],
            [numbers[base + 1], numbers[base + 2], numbers[base + 3]],
        ));
    }
    let alpha_offset = color_count * 4;
    let mut alpha_stops = Vec::new();
    let mut index = alpha_offset;
    while index + 1 < numbers.len() {
        alpha_stops.push((numbers[index], numbers[index + 1]));
        index += 2;
    }
    Ok(LottieGradient {
        kind: 1,
        color_stops,
        alpha_stops,
    })
}

/// 解析单个形状项。
fn parse_shape_item(value: &Value) -> Result<LottieShapeItem, LottieError> {
    let ty = value.get("ty").and_then(Value::as_str).unwrap_or("");
    let name = value
        .get("nm")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    match ty {
        "gr" => {
            let items = value
                .get("it")
                .and_then(Value::as_array)
                .map(|array| {
                    array
                        .iter()
                        .map(parse_shape_item)
                        .collect::<Result<Vec<_>, _>>()
                })
                .transpose()?
                .unwrap_or_default();
            // 组末尾的 `tr` 折叠为组变换，不再作为子项保留。
            let transform = value
                .get("it")
                .and_then(Value::as_array)
                .and_then(|array| array.last())
                .and_then(|last| {
                    (last.get("ty").and_then(Value::as_str) == Some("tr")).then_some(last)
                })
                .map(|last| parse_transform(Some(last)))
                .transpose()?
                .unwrap_or_default();
            let items = items
                .into_iter()
                .filter(|item| !matches!(item, LottieShapeItem::Transform))
                .collect();
            Ok(LottieShapeItem::Group {
                name,
                items,
                transform,
            })
        }
        "sh" => Ok(LottieShapeItem::Path {
            name,
            path: parse_property_or(value, "ks", {
                LottieProperty::constant(LottieValue::Path(LottiePathData::default()))
            })?,
        }),
        "el" => Ok(LottieShapeItem::Ellipse {
            name,
            position: parse_property_or(
                value,
                "p",
                LottieProperty::constant(LottieValue::Vec(vec![0.0, 0.0])),
            )?,
            size: parse_property_or(
                value,
                "s",
                LottieProperty::constant(LottieValue::Vec(vec![0.0, 0.0])),
            )?,
        }),
        "rc" => Ok(LottieShapeItem::Rect {
            name,
            position: parse_property_or(
                value,
                "p",
                LottieProperty::constant(LottieValue::Vec(vec![0.0, 0.0])),
            )?,
            size: parse_property_or(
                value,
                "s",
                LottieProperty::constant(LottieValue::Vec(vec![0.0, 0.0])),
            )?,
            radius: parse_property_or(
                value,
                "r",
                LottieProperty::constant(LottieValue::Scalar(0.0)),
            )?,
        }),
        "sr" => Ok(LottieShapeItem::Polystar {
            name,
            kind: u8_or(value, "sy", 1),
            points: parse_property_or(
                value,
                "pt",
                LottieProperty::constant(LottieValue::Scalar(5.0)),
            )?,
            position: parse_property_or(
                value,
                "p",
                LottieProperty::constant(LottieValue::Vec(vec![0.0, 0.0])),
            )?,
            rotation: parse_property_or(
                value,
                "r",
                LottieProperty::constant(LottieValue::Scalar(0.0)),
            )?,
            outer_radius: parse_property_or(
                value,
                "or",
                LottieProperty::constant(LottieValue::Scalar(0.0)),
            )?,
            inner_radius: parse_property_or(
                value,
                "ir",
                LottieProperty::constant(LottieValue::Scalar(0.0)),
            )?,
            outer_roundness: parse_property_or(
                value,
                "os",
                LottieProperty::constant(LottieValue::Scalar(0.0)),
            )?,
            inner_roundness: parse_property_or(
                value,
                "is",
                LottieProperty::constant(LottieValue::Scalar(0.0)),
            )?,
        }),
        "fl" => Ok(LottieShapeItem::Fill {
            color: parse_property_or(
                value,
                "c",
                LottieProperty::constant(LottieValue::Vec(vec![1.0, 1.0, 1.0, 1.0])),
            )?,
            opacity: parse_property_or(
                value,
                "o",
                LottieProperty::constant(LottieValue::Scalar(100.0)),
            )?,
            rule: u8_or(value, "r", 1),
        }),
        "st" => Ok(LottieShapeItem::Stroke {
            color: parse_property_or(
                value,
                "c",
                LottieProperty::constant(LottieValue::Vec(vec![1.0, 1.0, 1.0, 1.0])),
            )?,
            opacity: parse_property_or(
                value,
                "o",
                LottieProperty::constant(LottieValue::Scalar(100.0)),
            )?,
            width: parse_property_or(
                value,
                "w",
                LottieProperty::constant(LottieValue::Scalar(1.0)),
            )?,
            line_cap: u8_or(value, "lc", 1),
            line_join: u8_or(value, "lj", 1),
            miter_limit: f32_or(value, "ml", 4.0),
            dashes: parse_dashes(value.get("d"))?,
        }),
        "gf" | "gs" => {
            let mut gradient = parse_gradient(field(value, "g")?)?;
            gradient.kind = u8_or(value, "t", 1);
            let start = parse_property_or(
                value,
                "s",
                LottieProperty::constant(LottieValue::Vec(vec![0.0, 0.0])),
            )?;
            let end = parse_property_or(
                value,
                "e",
                LottieProperty::constant(LottieValue::Vec(vec![100.0, 0.0])),
            )?;
            let opacity = parse_property_or(
                value,
                "o",
                LottieProperty::constant(LottieValue::Scalar(100.0)),
            )?;
            let rule = u8_or(value, "r", 1);
            let width = parse_property_or(
                value,
                "w",
                LottieProperty::constant(LottieValue::Scalar(1.0)),
            )?;
            let line_cap = u8_or(value, "lc", 1);
            let line_join = u8_or(value, "lj", 1);
            let miter_limit = f32_or(value, "ml", 4.0);
            if ty == "gf" {
                Ok(LottieShapeItem::GradientFill {
                    kind: gradient.kind,
                    start,
                    end,
                    gradient,
                    opacity,
                    rule,
                })
            } else {
                Ok(LottieShapeItem::GradientStroke {
                    kind: gradient.kind,
                    start,
                    end,
                    gradient,
                    opacity,
                    width,
                    line_cap,
                    line_join,
                    miter_limit,
                    dashes: parse_dashes(value.get("d"))?,
                })
            }
        }
        "tm" => Ok(LottieShapeItem::Trim {
            start: parse_property_or(
                value,
                "s",
                LottieProperty::constant(LottieValue::Scalar(0.0)),
            )?,
            end: parse_property_or(
                value,
                "e",
                LottieProperty::constant(LottieValue::Scalar(100.0)),
            )?,
            offset: parse_property_or(
                value,
                "o",
                LottieProperty::constant(LottieValue::Scalar(0.0)),
            )?,
            mode: u8_or(value, "m", 1),
        }),
        "rp" => {
            let mut transform = parse_transform(value.get("tr"))?;
            let start_opacity = parse_property_or(
                value.get("tr").unwrap_or(value),
                "so",
                LottieProperty::constant(LottieValue::Scalar(100.0)),
            )?;
            let end_opacity = parse_property_or(
                value.get("tr").unwrap_or(value),
                "eo",
                start_opacity.clone(),
            )?;
            transform.opacity = start_opacity.clone();
            Ok(LottieShapeItem::Repeater {
                copies: parse_property_or(
                    value,
                    "c",
                    LottieProperty::constant(LottieValue::Scalar(1.0)),
                )?,
                offset: parse_property_or(
                    value,
                    "o",
                    LottieProperty::constant(LottieValue::Scalar(0.0)),
                )?,
                transform,
                start_opacity,
                end_opacity,
                composite: u8_or(value, "m", 1),
            })
        }
        "rd" => Ok(LottieShapeItem::RoundCorners {
            radius: parse_property_or(
                value,
                "r",
                LottieProperty::constant(LottieValue::Scalar(0.0)),
            )?,
        }),
        "tr" => Ok(LottieShapeItem::Transform),
        _ => Ok(LottieShapeItem::Unsupported),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 最小合成解析：尺寸、帧率、形状层与纯色填充。
    #[test]
    fn parses_minimal_composition() {
        let json = r#"{
            "v":"5.7.4","fr":30,"ip":0,"op":60,"w":200,"h":100,"nm":"Demo",
            "layers":[{"ddd":0,"ind":1,"ty":4,"nm":"Circle","ip":0,"op":60,
                "ks":{"o":{"a":0,"k":100},"r":{"a":0,"k":0},"p":{"a":0,"k":[100,50,0]},
                      "a":{"a":0,"k":[0,0,0]},"s":{"a":0,"k":[100,100,100]}},
                "shapes":[{"ty":"gr","it":[
                    {"ty":"el","p":{"a":0,"k":[0,0]},"s":{"a":0,"k":[40,40]}},
                    {"ty":"fl","c":{"a":0,"k":[1,0,0,1]},"o":{"a":0,"k":100}},
                    {"ty":"tr","p":{"a":0,"k":[0,0]},"a":{"a":0,"k":[0,0]},"s":{"a":0,"k":[100,100]},"r":{"a":0,"k":0},"o":{"a":0,"k":100}}
                ]}]
            }]
        }"#;
        let comp = LottieComposition::from_json(json).unwrap();
        assert_eq!(comp.name, "Demo");
        assert_eq!((comp.width, comp.height), (200.0, 100.0));
        assert_eq!(comp.duration_frames(), 60.0);
        assert_eq!(comp.duration_secs(), 2.0);
        assert_eq!(comp.layers.len(), 1);
        let LottieShapeItem::Group {
            items, transform, ..
        } = &comp.layers[0].shapes[0]
        else {
            panic!("应为形状组");
        };
        assert_eq!(items.len(), 2);
        assert_eq!(
            transform.position.sample(0.0),
            LottieValue::Vec(vec![0.0, 0.0])
        );
        assert!(matches!(items[0], LottieShapeItem::Ellipse { .. }));
        assert!(matches!(items[1], LottieShapeItem::Fill { .. }));
    }

    /// 分离维度位置 `{s: true, x, y}` 保留两个独立属性：各自的关键帧与表达式都按帧求值。
    #[test]
    fn parses_separated_position_properties() {
        let json = r#"{
            "fr":30,"ip":0,"op":30,"w":100,"h":100,
            "layers":[{"ind":1,"ty":3,"nm":"Sep","ip":0,"op":30,
                "ks":{"p":{"s":true,
                    "x":{"a":0,"k":10,"x":"value + time * 20"},
                    "y":{"a":1,"k":[{"t":0,"s":[0]},{"t":10,"s":[50]}]}}}}
            ]}"#;
        let comp = LottieComposition::from_json(json).unwrap();
        let transform = &comp.layers[0].transform;
        let separated = transform
            .separated_position
            .as_ref()
            .expect("应解析分离维度位置");
        assert_eq!(separated[0].expression(), Some("value + time * 20"));
        assert_eq!(separated[1].expression(), None);
        // 兼容字段 position 保留帧 0 的静态合成值。
        assert_eq!(
            transform.position.sample(0.0),
            LottieValue::Vec(vec![10.0, 0.0])
        );
        let context = crate::lottie::LottieEvalContext::new(30.0);
        // 帧 30（time = 1s）：x = 10 + 20 = 30；y 关键帧 10 已过 → 50。
        assert_eq!(transform.sample_position(30.0, &context), [30.0, 50.0]);
        assert_eq!(transform.sample_position(0.0, &context), [10.0, 0.0]);
    }

    /// 动画属性解析：关键帧时间、缓动、保持与空间切线。
    #[test]
    fn parses_animated_keyframes() {
        let json = r#"{"a":1,"k":[
            {"t":0,"s":[0,0],"o":{"x":0.2,"y":0.0},"i":{"x":0.8,"y":1.0},"to":[10,0],"ti":[-10,0]},
            {"t":10,"s":[100,50],"h":1},
            {"t":20,"s":[200,100]}
        ]}"#;
        let prop = parse_property(&serde_json::from_str(json).unwrap()).unwrap();
        assert!(prop.is_animated());
        let keys = prop.keyframes();
        assert_eq!(keys.len(), 3);
        assert_eq!(
            keys[0].ease,
            BezierEase {
                x1: 0.2,
                y1: 0.0,
                x2: 0.8,
                y2: 1.0
            }
        );
        assert_eq!(keys[0].spatial_out, Some([10.0, 0.0]));
        assert_eq!(keys[0].spatial_in, Some([-10.0, 0.0]));
        assert!(keys[1].hold);
        assert_eq!(prop.sample(15.0), LottieValue::Vec(vec![100.0, 50.0]));
    }

    /// 渐变解析：颜色与透明度停止点合并采样。
    #[test]
    fn parses_gradient_and_merges_alpha() {
        let json = r#"{"ty":"gf","p":2,"g":{"p":2,"k":{"a":0,"k":[
            0,1,0,0, 1,0,0,1,
            0,1, 1,0.25
        ]}},"s":{"a":0,"k":[0,0]},"e":{"a":0,"k":[100,0]},"o":{"a":0,"k":100}}"#;
        let LottieShapeItem::GradientFill { gradient, .. } =
            parse_shape_item(&serde_json::from_str(json).unwrap()).unwrap()
        else {
            panic!("应为渐变填充");
        };
        let stops = gradient.stops();
        assert_eq!(stops.len(), 2);
        assert_eq!(stops[0].color, [1.0, 0.0, 0.0, 1.0]);
        assert!((stops[1].color[3] - 0.25).abs() < 1e-5);
    }

    /// 非法输入返回明确错误而非 panic。
    #[test]
    fn rejects_invalid_composition_and_keyframes() {
        assert!(LottieComposition::from_json("not json").is_err());
        assert!(
            LottieComposition::from_json(r#"{"w":0,"h":10,"fr":30,"ip":0,"op":10,"layers":[]}"#)
                .is_err()
        );
        assert!(LottieComposition::from_json(r#"{"w":10,"h":10,"fr":30,"ip":0,"op":10}"#).is_err());
        assert!(parse_property(&serde_json::from_str(r#"{"a":1,"k":[]}"#).unwrap()).is_err());
    }

    /// 虚线数组、混合模式与图层效果解析。
    #[test]
    fn parses_dashes_blend_mode_and_effects() {
        let json = r#"{
            "v":"5.7.4","fr":30,"ip":0,"op":30,"w":100,"h":100,
            "layers":[
                {"ind":1,"ty":4,"nm":"Dashed","bm":1,"ip":0,"op":30,
                 "ef":[
                    {"ty":29,"en":1,"nm":"Gaussian Blur","ef":[{"ty":0,"nm":"Blurriness","v":{"a":0,"k":8}}]},
                    {"ty":25,"en":1,"nm":"Drop Shadow","ef":[
                        {"ty":2,"nm":"Shadow Color","v":{"a":0,"k":[0,0,0,1]}},
                        {"ty":0,"nm":"Opacity","v":{"a":0,"k":60}},
                        {"ty":0,"nm":"Direction","v":{"a":0,"k":90}},
                        {"ty":0,"nm":"Distance","v":{"a":0,"k":6}},
                        {"ty":0,"nm":"Softness","v":{"a":0,"k":4}}
                    ]},
                    {"ty":21,"en":1,"nm":"Fill","ef":[
                        {"ty":2,"nm":"Fill Color","v":{"a":0,"k":[1,0,0,1]}},
                        {"ty":0,"nm":"Fill Opacity","v":{"a":0,"k":50}}
                    ]},
                    {"ty":99,"en":1,"nm":"Unknown"}
                 ],
                 "shapes":[{"ty":"st","c":{"a":0,"k":[1,1,1,1]},"o":{"a":0,"k":100},"w":{"a":0,"k":2},
                    "d":[
                        {"n":"d","nm":"dash","v":{"a":0,"k":12}},
                        {"n":"g","nm":"gap","v":{"a":0,"k":6}},
                        {"n":"o","nm":"offset","v":{"a":1,"k":[{"t":0,"s":[0]},{"t":30,"s":[18]}]}}
                    ]}]
                },
                {"ind":2,"ty":4,"nm":"Default","ip":0,"op":30,"shapes":[]}
            ]
        }"#;
        let comp = LottieComposition::from_json(json).unwrap();
        assert_eq!(comp.layers[0].blend_mode, LottieBlendMode::Multiply);
        assert_eq!(comp.layers[1].blend_mode, LottieBlendMode::Normal);
        assert_eq!(comp.layers[0].effects.len(), 3);
        assert!(matches!(
            comp.layers[0].effects[0],
            LottieEffect::GaussianBlur { .. }
        ));
        assert!(matches!(
            comp.layers[0].effects[1],
            LottieEffect::DropShadow { .. }
        ));
        assert!(matches!(
            comp.layers[0].effects[2],
            LottieEffect::Fill { .. }
        ));
        let LottieShapeItem::Stroke { dashes, .. } = &comp.layers[0].shapes[0] else {
            panic!("应为描边");
        };
        assert_eq!(dashes.len(), 3);
        assert_eq!(dashes[0].name, "d");
        assert_eq!(dashes[1].value.sample(0.0).as_scalar(), 6.0);
        assert_eq!(dashes[2].value.sample(15.0).as_scalar(), 9.0);
        assert_eq!(LottieBlendMode::from_code(15).code(), 15);
    }
}
