//! 矢量 SVG 路径元素的独立实现。
//!
//! 只依赖 `rgpui` 公开的绘制图元（`canvas`、`PathBuilder`、`Window::paint_path`、
//! `Background` 渐变与主题色），不向核心添加任何组件或 API。

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use rgpui::prelude::ActiveTheme as _;
use rgpui::{
    App, Bounds, FillOptions, Hsla, IntoElement, LineCap, LineJoin, ParentElement, Path,
    PathBuilder, PathStyle, Pixels, Refineable, RenderOnce, SharedString, StrokeOptions,
    StyleRefinement, Styled, Window, canvas, div, point, px, size,
};

use super::paint::SvgPaint;

/// 发光质量档位：用叠加层数换取平滑度与性能。
///
/// 层数越多，光晕由外向内衰减越平滑，但每帧需要展开并绘制更多描边路径；
/// 小尺寸或同屏大量动画元素建议降低档位。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GlowQuality {
    /// 4 层描边：最快，适合小图标与数量较多的发光元素。
    Low,
    /// 8 层描边：默认档位，兼顾效果与开销。
    #[default]
    Medium,
    /// 12 层描边：最平滑，适合大尺寸主视觉。
    High,
}

impl GlowQuality {
    /// 该档位使用的叠加层数。
    pub const fn layers(self) -> u8 {
        match self {
            Self::Low => 4,
            Self::Medium => 8,
            Self::High => 12,
        }
    }
}

/// 矢量路径的仿射变换：在 SVG 视口坐标系内平移，绕视口中心缩放与旋转。
///
/// 可用于由 [`crate::anim`] 时间轴驱动位置、缩放与旋转动画；变换为正交变换，
/// 与等比视口映射叠加后仍保持矢量锐利，不需要 CPU 光栅化。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SvgTransform {
    /// 水平平移（视口单位）。
    pub translate_x: f32,
    /// 垂直平移（视口单位）。
    pub translate_y: f32,
    /// 缩放倍率（会钳制到至少 1e-3，避免退化成零面积）。
    pub scale: f32,
    /// 顺时针旋转角（度）。
    pub rotation_deg: f32,
}

impl Default for SvgTransform {
    fn default() -> Self {
        Self {
            translate_x: 0.0,
            translate_y: 0.0,
            scale: 1.0,
            rotation_deg: 0.0,
        }
    }
}

impl SvgTransform {
    /// 设置平移（视口单位）。
    pub fn translation(mut self, x: f32, y: f32) -> Self {
        self.translate_x = x;
        self.translate_y = y;
        self
    }

    /// 设置缩放倍率。
    pub fn scale(mut self, scale: f32) -> Self {
        self.scale = scale.max(1e-3);
        self
    }

    /// 设置顺时针旋转角（度）。
    pub fn rotation(mut self, degrees: f32) -> Self {
        self.rotation_deg = degrees;
        self
    }

    /// 是否为恒等变换（用于 DOM 回退时省略 `<g transform>`）。
    #[cfg(any(feature = "dom-backend", test))]
    pub(crate) fn is_identity(&self) -> bool {
        self.translate_x == 0.0
            && self.translate_y == 0.0
            && self.scale == 1.0
            && self.rotation_deg == 0.0
    }

    /// 用于缓存键的四分量位模式（f32 位模式，兼容 NaN）。
    pub(crate) fn bits(&self) -> [u32; 4] {
        [
            self.translate_x.to_bits(),
            self.translate_y.to_bits(),
            self.scale.to_bits(),
            self.rotation_deg.to_bits(),
        ]
    }

    /// 把视口坐标变换到新的视口坐标（绕视口中心缩放/旋转，再平移）。
    fn apply(&self, x: f32, y: f32, view_box: &Bounds<f32>) -> (f32, f32) {
        let cx = view_box.origin.x + view_box.size.width * 0.5;
        let cy = view_box.origin.y + view_box.size.height * 0.5;
        let scale = self.scale.max(1e-3);
        let dx = (x - cx) * scale;
        let dy = (y - cy) * scale;
        let radians = self.rotation_deg.to_radians();
        let (cos, sin) = (radians.cos(), radians.sin());
        (
            cx + dx * cos - dy * sin + self.translate_x,
            cy + dx * sin + dy * cos + self.translate_y,
        )
    }
}

/// 轮廓发光的渲染状态。
///
/// 发光由多层圆角描边由外向内叠加近似高斯衰减，保持矢量清晰度且跨渲染后端可用；
/// 不需要时（`None`）不会产生额外路径绘制。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SvgGlow {
    /// 发光颜色。
    pub color: Hsla,
    /// 发光从轮廓向外扩散的半径（像素）。
    pub radius: Pixels,
    /// 发光强度倍率，0.0 为不发光，1.0 为默认亮度（会被钳制到 0.0..=1.0）。
    pub intensity: f32,
    /// 描边叠加层数（1..=16）；层数越多越平滑，也越消耗几何构建与填充率。
    layers: u8,
}

impl SvgGlow {
    /// 创建默认强度的发光（默认 8 层）。
    pub fn new(color: impl Into<Hsla>, radius: Pixels) -> Self {
        Self {
            color: color.into(),
            radius,
            intensity: 1.0,
            layers: GLOW_LAYER_COUNT as u8,
        }
    }

    /// 设置发光强度倍率（钳制到 0.0..=1.0）。
    pub fn with_intensity(mut self, intensity: f32) -> Self {
        self.intensity = intensity.clamp(0.0, 1.0);
        self
    }

    /// 设置发光叠加层数（钳制到 1..=16）。
    ///
    /// 每层透明度会按总层数自动归一化，降低层数时整体亮度基本不变、边缘更硬；
    /// 升高层数时衰减更平滑。需要固定档位时可用 [`Self::with_quality`]。
    pub fn with_layers(mut self, layers: u8) -> Self {
        self.layers = layers.clamp(MIN_GLOW_LAYERS, MAX_GLOW_LAYERS);
        self
    }

    /// 按质量档位设置叠加层数。
    pub fn with_quality(mut self, quality: GlowQuality) -> Self {
        self.layers = quality.layers();
        self
    }

    /// 当前叠加层数。
    pub fn layers(&self) -> u8 {
        self.layers
    }
}

/// 发光分层数量：层数越多衰减越平滑，但每帧描边展开也越贵。
const GLOW_LAYER_COUNT: usize = 8;
/// 单层叠加的基线透明度（默认 8 层时逐层累积，边缘处接近 0.57）。
const GLOW_LAYER_ALPHA: f32 = 0.10;
/// 允许的最小/最大发光层数。
const MIN_GLOW_LAYERS: u8 = 1;
const MAX_GLOW_LAYERS: u8 = 16;

/// 生成发光描边层：从最宽（扩散半径）到最窄，返回 `(描边宽度, 该层基础透明度)`。
///
/// 不乘发光强度：强度在绘制时逐帧相乘，这样脉冲动画不需要重建路径几何。
/// 每层透明度按层数归一化（`GLOW_LAYER_ALPHA * 8 / layers`），保持总亮度稳定。
fn glow_layer_specs(radius: Pixels, layers: u8) -> impl Iterator<Item = (Pixels, f32)> {
    let radius = radius.as_f32().max(0.0);
    let layers = layers.clamp(MIN_GLOW_LAYERS, MAX_GLOW_LAYERS) as usize;
    let alpha = GLOW_LAYER_ALPHA * GLOW_LAYER_COUNT as f32 / layers as f32;
    (0..layers).rev().filter_map(move |index| {
        let scale = (index + 1) as f32 / layers as f32;
        // 描边的一半在轮廓外侧，向外扩散 `radius` 需要两倍线宽。
        let width = radius * 2.0 * scale;
        (width > 0.5).then_some((px(width), alpha))
    })
}

/// SVG 路径命令。
#[derive(Clone, Copy, Debug)]
enum SvgCommand {
    /// M 移动到。
    MoveTo(f32, f32),
    /// L 直线。
    LineTo(f32, f32),
    /// C 三次贝塞尔曲线。
    CurveTo(f32, f32, f32, f32, f32, f32),
    /// Q 二次贝塞尔曲线。
    QuadTo(f32, f32, f32, f32),
    /// Z 闭合路径。
    Close,
}

/// 解析 SVG path 数据为命令序列。
fn parse_svg_path(data: &str) -> Vec<SvgCommand> {
    let mut commands = Vec::new();
    let mut chars = data.chars().peekable();
    let mut current_cmd = ' ';

    /// 跳过空白字符与逗号。
    fn skip_ws_and_commas(chars: &mut std::iter::Peekable<std::str::Chars>) {
        while let Some(&c) = chars.peek() {
            if c.is_whitespace() || c == ',' {
                chars.next();
            } else {
                break;
            }
        }
    }

    /// 解析一个浮点数。
    fn parse_number(chars: &mut std::iter::Peekable<std::str::Chars>) -> Option<f32> {
        skip_ws_and_commas(chars);
        let mut s = String::new();
        if let Some(&c) = chars.peek() {
            if c == '-' || c == '+' {
                s.push(c);
                chars.next();
            }
        }
        let mut has_dot = false;
        while let Some(&c) = chars.peek() {
            if c.is_ascii_digit() {
                s.push(c);
                chars.next();
            } else if c == '.' && !has_dot {
                has_dot = true;
                s.push(c);
                chars.next();
            } else {
                break;
            }
        }
        if s.is_empty() || s == "-" || s == "+" {
            None
        } else {
            s.parse().ok()
        }
    }

    while chars.peek().is_some() {
        skip_ws_and_commas(&mut chars);
        if let Some(&c) = chars.peek() {
            if c.is_ascii_alphabetic() {
                current_cmd = c;
                chars.next();
            }
        }

        match current_cmd {
            'M' => {
                if let (Some(x), Some(y)) = (parse_number(&mut chars), parse_number(&mut chars)) {
                    commands.push(SvgCommand::MoveTo(x, y));
                    current_cmd = 'L';
                } else {
                    break;
                }
            }
            'L' => {
                if let (Some(x), Some(y)) = (parse_number(&mut chars), parse_number(&mut chars)) {
                    commands.push(SvgCommand::LineTo(x, y));
                } else {
                    break;
                }
            }
            'H' => {
                if let Some(x) = parse_number(&mut chars) {
                    commands.push(SvgCommand::LineTo(x, f32::NAN));
                } else {
                    break;
                }
            }
            'V' => {
                if let Some(y) = parse_number(&mut chars) {
                    commands.push(SvgCommand::LineTo(f32::NAN, y));
                } else {
                    break;
                }
            }
            'C' => {
                if let (Some(x1), Some(y1), Some(x2), Some(y2), Some(x), Some(y)) = (
                    parse_number(&mut chars),
                    parse_number(&mut chars),
                    parse_number(&mut chars),
                    parse_number(&mut chars),
                    parse_number(&mut chars),
                    parse_number(&mut chars),
                ) {
                    commands.push(SvgCommand::CurveTo(x1, y1, x2, y2, x, y));
                } else {
                    break;
                }
            }
            'Q' => {
                if let (Some(cx1), Some(cy1), Some(x), Some(y)) = (
                    parse_number(&mut chars),
                    parse_number(&mut chars),
                    parse_number(&mut chars),
                    parse_number(&mut chars),
                ) {
                    commands.push(SvgCommand::QuadTo(cx1, cy1, x, y));
                } else {
                    break;
                }
            }
            'Z' | 'z' => {
                commands.push(SvgCommand::Close);
                current_cmd = 'M';
            }
            _ => {
                chars.next();
            }
        }
    }

    commands
}

/// 将视口坐标映射到元素内的实际像素坐标（先应用仿射变换，再等比缩放并居中）。
fn transform_point(
    vx: f32,
    vy: f32,
    view_box: &Bounds<f32>,
    bounds: &Bounds<Pixels>,
    transform: SvgTransform,
) -> rgpui::Point<Pixels> {
    let (vx, vy) = transform.apply(vx, vy, view_box);
    let scale_x = bounds.size.width / px(1.0) / view_box.size.width;
    let scale_y = bounds.size.height / px(1.0) / view_box.size.height;
    let scale = scale_x.min(scale_y);

    let offset_x = (bounds.size.width / px(1.0) - view_box.size.width * scale) * 0.5;
    let offset_y = (bounds.size.height / px(1.0) - view_box.size.height * scale) * 0.5;

    // 视口原点偏移要同时计入缩放后的平移与居中偏移。
    point(
        bounds.left() + px(offset_x + (vx - view_box.origin.x) * scale),
        bounds.top() + px(offset_y + (vy - view_box.origin.y) * scale),
    )
}

/// 把 SVG 命令序列构建成单条路径。
///
/// `auto_close` 为真时（填充）每条子路径隐式闭合；描边保持显式 `Z` 的闭合语义，
/// 避免开放路径端点被错误连线。所有子路径合并为同一条 [`Path`]，渐变按整体边界取色。
fn build_svg_path(
    commands: &[SvgCommand],
    view_box: &Bounds<f32>,
    bounds: &Bounds<Pixels>,
    style: PathStyle,
    auto_close: bool,
    transform: SvgTransform,
) -> Option<Path> {
    let mut builder = PathBuilder::default().with_style(style);
    let (mut current_x, mut current_y) = (0.0_f32, 0.0_f32);
    let mut has_move = false;
    let mut open = false;

    for cmd in commands {
        match cmd {
            SvgCommand::MoveTo(x, y) => {
                if auto_close && open {
                    builder.close();
                }
                let pt = transform_point(*x, *y, view_box, bounds, transform);
                builder.move_to(pt);
                current_x = *x;
                current_y = *y;
                has_move = true;
                open = true;
            }
            SvgCommand::LineTo(x, y) => {
                if !open {
                    continue;
                }
                let fx = if x.is_nan() { current_x } else { *x };
                let fy = if y.is_nan() { current_y } else { *y };
                let pt = transform_point(fx, fy, view_box, bounds, transform);
                builder.line_to(pt);
                current_x = fx;
                current_y = fy;
            }
            SvgCommand::CurveTo(x1, y1, x2, y2, x, y) => {
                if !open {
                    continue;
                }
                let control1 = transform_point(*x1, *y1, view_box, bounds, transform);
                let control2 = transform_point(*x2, *y2, view_box, bounds, transform);
                let end = transform_point(*x, *y, view_box, bounds, transform);
                builder.cubic_bezier_to(end, control1, control2);
                current_x = *x;
                current_y = *y;
            }
            SvgCommand::QuadTo(cx1, cy1, x, y) => {
                if !open {
                    continue;
                }
                let control = transform_point(*cx1, *cy1, view_box, bounds, transform);
                let end = transform_point(*x, *y, view_box, bounds, transform);
                builder.curve_to(end, control);
                current_x = *x;
                current_y = *y;
            }
            SvgCommand::Close => {
                if open {
                    builder.close();
                    open = false;
                }
            }
        }
    }

    if auto_close && open {
        builder.close();
    }
    if !has_move {
        return None;
    }
    builder.build().ok()
}

/// 预解析的 SVG 路径几何，可在多帧之间共享。
#[derive(Clone)]
pub(crate) struct SvgGeometry {
    /// 解析后的路径命令。
    commands: Arc<[SvgCommand]>,
    /// 视口范围。
    view_box: Bounds<f32>,
    /// 原始 path 数据（用于跨元素缓存键与 DOM 回退）。
    path_data: SharedString,
}

impl SvgGeometry {
    /// 解析 path 数据得到共享几何（每个动画元素只解析一次）。
    pub(crate) fn parse(path_data: impl Into<SharedString>, view_box: Bounds<f32>) -> Self {
        let path_data = path_data.into();
        Self {
            commands: parse_svg_path(&path_data).into(),
            view_box,
            path_data,
        }
    }

    /// 解析后的命令序列。
    fn commands(&self) -> &[SvgCommand] {
        &self.commands
    }

    /// 视口范围。
    fn view_box(&self) -> Bounds<f32> {
        self.view_box
    }

    /// 原始 path 数据。
    pub(crate) fn path_data(&self) -> &SharedString {
        &self.path_data
    }

    /// 视口范围引用（缓存键使用）。
    pub(crate) fn view_box_ref(&self) -> &Bounds<f32> {
        &self.view_box
    }
}

/// 填充设置：默认用主题前景色，可替换为任意画刷，或显式关闭。
#[derive(Clone, Debug)]
enum SvgFill {
    /// 未设置，渲染时使用主题前景色。
    ThemeForeground,
    /// 使用指定的纯色或渐变。
    Paint(SvgPaint),
    /// 不填充（仅描边）。
    None,
}

/// 一层发光描边的预构建路径：宽度固定，透明度 = `alpha * intensity`。
struct GlowLayerPath {
    /// 未乘强度的层透明度。
    alpha: f32,
    /// 预构建的描边轮廓。
    path: Path,
}

/// 按当前布局与配置预构建好的全部路径（填充 / 描边 / 各发光层）。
///
/// 路径几何只依赖命令、视口、布局尺寸与线宽；动画只改变颜色、渐变角度与发光强度，
/// 因此同一布局下可以跨帧复用，每帧只克隆 `Path`（内部为 `Arc` 曲线共享）。
#[derive(Default)]
pub(crate) struct PreparedPaths {
    /// 填充路径（开放子路径自动闭合）。
    fill: Option<Path>,
    /// 描边路径（保留显式闭合语义）。
    stroke: Option<Path>,
    /// 发光层（由宽到窄）。
    glow_layers: Vec<GlowLayerPath>,
}

impl PreparedPaths {
    /// 按当前布局 bounds 构建全部路径。
    pub(crate) fn build(data: &SvgPaintData, bounds: &Bounds<Pixels>) -> Self {
        let commands = data.geometry.commands();
        let view_box = data.geometry.view_box();

        let glow_layers = match data.glow {
            Some(glow) if glow.radius.as_f32() > 0.0 && glow.layers > 0 => {
                glow_layer_specs(glow.radius, glow.layers)
                    .filter_map(|(width, alpha)| {
                        let style = PathStyle::Stroke(StrokeOptions {
                            line_width: width.as_f32(),
                            line_cap: LineCap::Round,
                            line_join: LineJoin::Round,
                            miter_limit: 4.0,
                        });
                        build_svg_path(commands, &view_box, bounds, style, false, data.transform)
                            .map(|path| GlowLayerPath { alpha, path })
                    })
                    .collect()
            }
            _ => Vec::new(),
        };

        let stroke = data.stroke.as_ref().and_then(|_| {
            let style = PathStyle::Stroke(StrokeOptions {
                line_width: data.stroke_width,
                ..Default::default()
            });
            build_svg_path(commands, &view_box, bounds, style, false, data.transform)
        });

        let fill = data.fill.as_ref().and_then(|_| {
            let style = PathStyle::Fill(FillOptions::default());
            build_svg_path(commands, &view_box, bounds, style, true, data.transform)
        });

        Self {
            fill,
            stroke,
            glow_layers,
        }
    }
}

/// 路径构建缓存：按布局 `bounds` 复用预构建路径。
///
/// 由 `AnimatedSvg` 在渲染时创建并经 `Rc<RefCell<_>>` 跨动画帧共享：
/// 首次绘制构建 1 份填充 + 1 份描边 + N 层发光轮廓，之后每帧只复用。
#[derive(Default)]
pub(crate) struct PathBuildCache {
    /// 上次构建对应的布局 bounds 与变换位模式。
    key: Option<[u32; 8]>,
    /// 已构建的路径集合。
    paths: Arc<PreparedPaths>,
    /// 累计重建次数（供测试验证缓存命中，不参与渲染逻辑）。
    builds: usize,
}

impl PathBuildCache {
    /// 获取与 `bounds` 和变换匹配的预构建路径；任一变化时重建。
    fn paths(&mut self, data: &SvgPaintData, bounds: &Bounds<Pixels>) -> Arc<PreparedPaths> {
        let key = bounds_and_transform_key(bounds, data.transform);
        if self.key != Some(key) {
            self.key = Some(key);
            self.paths = Arc::new(PreparedPaths::build(data, bounds));
            self.builds += 1;
        }
        self.paths.clone()
    }
}

/// 布局 bounds 与变换的稳定键（f32 位模式，兼容 NaN 比较）。
fn bounds_and_transform_key(bounds: &Bounds<Pixels>, transform: SvgTransform) -> [u32; 8] {
    let mut key = [
        bounds.origin.x.as_f32().to_bits(),
        bounds.origin.y.as_f32().to_bits(),
        bounds.size.width.as_f32().to_bits(),
        bounds.size.height.as_f32().to_bits(),
        0,
        0,
        0,
        0,
    ];
    key[4..].copy_from_slice(&transform.bits());
    key
}

/// 单帧绘制所需的数据。
#[derive(Clone)]
pub(crate) struct SvgPaintData {
    /// 预解析的路径几何。
    pub(crate) geometry: SvgGeometry,
    /// 填充画刷（`None` 表示只描边）。
    pub(crate) fill: Option<SvgPaint>,
    /// 描边画刷。
    pub(crate) stroke: Option<SvgPaint>,
    /// 描边宽度。
    pub(crate) stroke_width: f32,
    /// 轮廓发光。
    pub(crate) glow: Option<SvgGlow>,
    /// 仿射变换（位置 / 缩放 / 旋转）。
    pub(crate) transform: SvgTransform,
    /// 跨帧共享的路径构建缓存；`None` 时走跨元素全局缓存（静态元素复用）。
    cache: Option<Rc<RefCell<PathBuildCache>>>,
}

impl SvgPaintData {
    /// 预解析的路径几何。
    pub(crate) fn geometry(&self) -> &SvgGeometry {
        &self.geometry
    }

    /// 获取与当前 bounds 对应的路径集合（命中缓存时零几何构建）。
    fn paths(&self, bounds: &Bounds<Pixels>) -> Arc<PreparedPaths> {
        match &self.cache {
            Some(cache) => cache.borrow_mut().paths(self, bounds),
            None => super::cache::cached_paths(self, bounds),
        }
    }
}

/// 矢量 SVG 路径元素：将 path 数据按视口等比缩放，用 `rgpui` 的 GPU 路径图元绘制。
///
/// 支持纯色 / 线性渐变填充与描边、轮廓发光（[`Self::glow`]）。渐变方向与发光强度
/// 可交给 `rgpui` 的 `with_animation` 逐帧驱动；需要内置动画时使用
/// [`AnimatedSvg`](super::AnimatedSvg)。
///
/// 与 `rgpui` 核心自带的 `SVGRenderer` 相比，本元素额外支持渐变画刷、单路径合并、
/// 开放路径描边语义与多层描边发光；核心不感知本元素，二者可并存。
///
/// > 跨后端说明：macOS Metal 后端目前只取渐变前两个停止点（核心管线限制），
/// > Windows / Linux / TUI 支持完整 4 个停止点。
///
/// # 示例
///
/// ```text
/// use rgpui::prelude::*;
/// use rgpui::{hsla, px};
/// use rgpui_render::{LinearGradientSpec, SvgPath};
///
/// SvgPath::new(LOGO_R_PATH)
///     .view_box(287.0, 330.0, 512.0, 461.0)
///     .fill(LinearGradientSpec::brand())
///     .glow(hsla(0.62, 1.0, 0.62, 0.8), px(10.0))
///     .w(px(180.0))
///     .h(px(160.0))
/// ```
#[derive(IntoElement)]
pub struct SvgPath {
    /// SVG path 数据字符串。
    path_data: SharedString,
    /// 视口范围。
    view_box: Bounds<f32>,
    /// 填充设置。
    fill: SvgFill,
    /// 描边画刷（纯色或渐变）。
    stroke: Option<SvgPaint>,
    /// 描边宽度。
    stroke_width: f32,
    /// 轮廓发光。
    glow: Option<SvgGlow>,
    /// 仿射变换（位置 / 缩放 / 旋转）。
    transform: SvgTransform,
    /// 预解析几何（仅动画构建器注入，避免每帧重复解析）。
    geometry: Option<SvgGeometry>,
    /// 跨帧共享的路径缓存（仅动画构建器注入）。
    cache: Option<Rc<RefCell<PathBuildCache>>>,
    /// 用户样式。
    style: StyleRefinement,
}

impl SvgPath {
    /// 使用 SVG path 数据创建元素，默认视口 100×100、使用主题前景色填充、无描边。
    pub fn new(path_data: impl Into<SharedString>) -> Self {
        Self {
            path_data: path_data.into(),
            view_box: Bounds::new(point(0.0_f32, 0.0_f32), size(100.0_f32, 100.0_f32)),
            fill: SvgFill::ThemeForeground,
            stroke: None,
            stroke_width: 1.0,
            glow: None,
            transform: SvgTransform::default(),
            geometry: None,
            cache: None,
            style: StyleRefinement::default(),
        }
    }

    /// 注入已解析几何与共享路径缓存（crate 内部供 `AnimatedSvg` 跨帧复用）。
    pub(crate) fn with_shared_geometry(
        mut self,
        geometry: SvgGeometry,
        cache: Rc<RefCell<PathBuildCache>>,
    ) -> Self {
        self.geometry = Some(geometry);
        self.cache = Some(cache);
        self
    }

    /// 设置视口范围（x, y, 宽, 高）。
    pub fn view_box(mut self, x: f32, y: f32, w: f32, h: f32) -> Self {
        self.view_box = Bounds::new(point(x, y), size(w, h));
        self
    }

    /// 设置填充画刷：纯色（`Hsla` / `Rgba`）或 [`LinearGradientSpec`]。
    pub fn fill(mut self, paint: impl Into<SvgPaint>) -> Self {
        self.fill = SvgFill::Paint(paint.into());
        self
    }

    /// 取消填充，仅绘制描边（与 [`Self::stroke`] 配合使用）。
    pub fn no_fill(mut self) -> Self {
        self.fill = SvgFill::None;
        self
    }

    /// 设置描边画刷：纯色（`Hsla` / `Rgba`）或 [`LinearGradientSpec`]。
    pub fn stroke(mut self, paint: impl Into<SvgPaint>) -> Self {
        self.stroke = Some(paint.into());
        self
    }

    /// 设置描边宽度。
    pub fn stroke_width(mut self, width: f32) -> Self {
        self.stroke_width = width;
        self
    }

    /// 设置轮廓发光颜色与扩散半径（像素）。
    ///
    /// 发光画在填充/描边下层，由多层圆角描边叠加出由内向外衰减的光晕；
    /// 可通过 [`Self::glow_intensity`] 调整强度，或配合动画做呼吸效果。
    pub fn glow(mut self, color: impl Into<Hsla>, radius: Pixels) -> Self {
        self.glow = Some(SvgGlow::new(color, radius));
        self
    }

    /// 直接设置完整发光配置。
    pub fn glow_style(mut self, glow: SvgGlow) -> Self {
        self.glow = Some(glow);
        self
    }

    /// 调整发光强度倍率（0.0..=1.0）；未设置发光时无效果。
    pub fn glow_intensity(mut self, intensity: f32) -> Self {
        if let Some(glow) = self.glow.as_mut() {
            glow.intensity = intensity.clamp(0.0, 1.0);
        }
        self
    }

    /// 设置路径的仿射变换（平移 / 缩放 / 旋转，视口坐标系内绕中心变换）。
    ///
    /// 适合由 [`crate::anim`] 时间轴逐帧更新位置、缩放与旋转，不触发 CPU 光栅化。
    pub fn transform(mut self, transform: SvgTransform) -> Self {
        self.transform = transform;
        self
    }
}

impl Styled for SvgPath {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for SvgPath {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let user_style = self.style;

        let fill_paint = match self.fill {
            SvgFill::ThemeForeground => Some(SvgPaint::solid(*theme.tokens.foreground)),
            SvgFill::Paint(paint) => Some(paint),
            SvgFill::None => None,
        };
        let geometry = match self.geometry {
            Some(geometry) => geometry,
            None => super::cache::cached_geometry(self.path_data.clone(), self.view_box),
        };

        // 纯 DOM 模式下 canvas 隐藏，直接复用原始 path 数据生成等价 SVG。
        #[cfg(feature = "dom-backend")]
        let dom_data = (
            self.path_data.clone(),
            self.view_box,
            fill_paint.clone(),
            self.stroke.clone(),
            self.stroke_width,
            self.glow,
            self.transform,
        );

        let paint_data = SvgPaintData {
            geometry,
            fill: fill_paint,
            stroke: self.stroke,
            stroke_width: self.stroke_width,
            glow: self.glow,
            transform: self.transform,
            cache: self.cache,
        };

        let svg = canvas(
            move |_, _, _| paint_data,
            move |bounds, data, window, _cx| {
                if data.geometry.commands().is_empty() {
                    return;
                }

                // 只在首次或布局变化时构建路径几何；动画帧直接复用缓存。
                let paths = data.paths(&bounds);

                // 3. 发光：先画最宽的淡层，再逐层收窄叠加，填充/描边盖在上面。
                if let Some(glow) = data.glow {
                    let intensity = glow.intensity.clamp(0.0, 1.0);
                    if intensity > 0.0 {
                        for layer in &paths.glow_layers {
                            window.paint_path(
                                layer.path.clone(),
                                glow.color.opacity(layer.alpha * intensity),
                            );
                        }
                    }
                }

                // 2. 描边：保持开放子路径语义，仅显式 Z 闭合；多段渐变逐段绘制。
                if let Some(stroke) = &data.stroke {
                    if let Some(path) = &paths.stroke {
                        for background in stroke.backgrounds() {
                            window.paint_path(path.clone(), background);
                        }
                    }
                }

                // 1. 填充：多子路径合并为一条路径，整体按渐变取色；超过 4 个
                //    停止点的线性渐变拆成多段依次绘制。
                if let Some(fill) = &data.fill {
                    if let Some(path) = &paths.fill {
                        for background in fill.backgrounds() {
                            window.paint_path(path.clone(), background);
                        }
                    }
                }
            },
        )
        .size_full();

        // 纯 DOM 模式下用 data URI 的 `<img>` 呈现 SVG 路径（viewBox 等比缩放）。
        #[cfg(feature = "dom-backend")]
        let svg = {
            let (
                dom_path,
                dom_view_box,
                dom_fill,
                dom_stroke,
                dom_stroke_width,
                dom_glow,
                dom_transform,
            ) = dom_data;
            svg.with_dom(move |bounds, _window, _cx| {
                use std::fmt::Write as _;

                let path_attr = format!("d=\"{}\"", xml_escape(&dom_path));
                let mut defs = String::new();
                let mut body = String::new();
                let mut fill_attr = "fill=\"none\"".to_string();
                if let Some(fill) = &dom_fill {
                    fill_attr = format!("fill=\"{}\"", paint_attr(&mut defs, "rgpui-fill", fill));
                }
                let mut stroke_attr = String::new();
                if let Some(stroke) = &dom_stroke {
                    let _ = write!(
                        stroke_attr,
                        " stroke=\"{}\" stroke-width=\"{dom_stroke_width}\"",
                        paint_attr(&mut defs, "rgpui-stroke", stroke)
                    );
                }

                if let Some(glow) = dom_glow {
                    if glow.radius.as_f32() > 0.0 && glow.intensity > 0.0 {
                        let _ = write!(
                            defs,
                            "<filter id=\"rgpui-glow\" x=\"-50%\" y=\"-50%\" width=\"200%\" height=\"200%\">\
                             <feGaussianBlur stdDeviation=\"{}\" /></filter>",
                            glow.radius.as_f32() * 0.45
                        );
                        let glow_color = css_color(glow.color.opacity(glow.intensity));
                        if dom_fill.is_some() {
                            let _ = write!(
                                body,
                                "<path {path_attr} fill=\"{glow_color}\" filter=\"url(#rgpui-glow)\" />"
                            );
                        } else if dom_stroke.is_some() {
                            let _ = write!(
                                body,
                                "<path {path_attr} fill=\"none\" stroke=\"{glow_color}\" stroke-width=\"{dom_stroke_width}\" filter=\"url(#rgpui-glow)\" />"
                            );
                        }
                    }
                }

                let _ = write!(body, "<path {path_attr} {fill_attr}{stroke_attr} />");
                let mut markup = format!(
                    "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"{} {} {} {}\">",
                    dom_view_box.origin.x,
                    dom_view_box.origin.y,
                    dom_view_box.size.width,
                    dom_view_box.size.height
                );
                if !defs.is_empty() {
                    let _ = write!(markup, "<defs>{defs}</defs>");
                }
                // SVG 变换列表从右到左应用：先绕视口中心缩放/旋转，再平移。
                if dom_transform.is_identity() {
                    markup.push_str(&body);
                } else {
                    let cx = dom_view_box.origin.x + dom_view_box.size.width * 0.5;
                    let cy = dom_view_box.origin.y + dom_view_box.size.height * 0.5;
                    let _ = write!(
                        markup,
                        "<g transform=\"translate({} {}) rotate({}) scale({}) translate({} {})\">{body}</g>",
                        cx + dom_transform.translate_x,
                        cy + dom_transform.translate_y,
                        dom_transform.rotation_deg,
                        dom_transform.scale.max(1e-3),
                        -cx,
                        -cy
                    );
                }
                markup.push_str("</svg>");
                svg_img_node(bounds, markup)
            })
        };

        let mut root = div().size_full().child(svg);
        root.style().refine(&user_style);
        root
    }
}

/// DOM 标记里转义 `path d` 的属性值，避免引号/尖括号破坏标签。
#[cfg(feature = "dom-backend")]
fn xml_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// 把 [`Hsla`] 转为 CSS `rgba(r,g,b,a)` 字符串。
#[cfg(feature = "dom-backend")]
fn css_color(color: Hsla) -> String {
    let rgba = color.to_rgb();
    let r = (rgba.r * 255.0).round() as u8;
    let g = (rgba.g * 255.0).round() as u8;
    let b = (rgba.b * 255.0).round() as u8;
    format!("rgba({},{},{},{})", r, g, b, rgba.a)
}

/// 把画刷序列化为填充/描边属性值；渐变会向 `defs` 追加对应 `<defs>` 定义。
///
/// SVG 原生支持任意数量停止点；锥形渐变在 SVG 1.1 中无直接对应，退化为沿
/// `angle_offset` 方向的线性渐变。
#[cfg(feature = "dom-backend")]
fn paint_attr(defs: &mut String, id: &str, paint: &SvgPaint) -> String {
    use std::fmt::Write as _;

    /// 写入渐变停止点序列。
    fn write_stops(defs: &mut String, stops: &[rgpui::LinearColorStop]) {
        for stop in stops {
            let _ = write!(
                defs,
                "<stop offset=\"{}\" stop-color=\"{}\" />",
                stop.percentage,
                css_color(stop.color)
            );
        }
    }

    /// 线性渐变定义（角度：0° 向上，顺时针增大）。
    fn write_linear(defs: &mut String, id: &str, angle: f32, stops: &[rgpui::LinearColorStop]) {
        let radians = (angle - 90.0).to_radians();
        let direction = (radians.cos(), radians.sin());
        let x1 = 0.5 - direction.0 * 0.5;
        let y1 = 0.5 - direction.1 * 0.5;
        let x2 = 0.5 + direction.0 * 0.5;
        let y2 = 0.5 + direction.1 * 0.5;
        let _ = write!(
            defs,
            "<linearGradient id=\"{id}\" x1=\"{x1}\" y1=\"{y1}\" x2=\"{x2}\" y2=\"{y2}\">"
        );
        write_stops(defs, stops);
        defs.push_str("</linearGradient>");
    }

    match paint {
        SvgPaint::Solid(color) => css_color(*color),
        SvgPaint::Linear(gradient) => {
            write_linear(defs, id, gradient.angle, &gradient.stops);
            format!("url(#{id})")
        }
        SvgPaint::Radial(gradient) => {
            let _ = write!(
                defs,
                "<radialGradient id=\"{id}\" cx=\"{}\" cy=\"{}\" r=\"{}\">",
                gradient.center_x, gradient.center_y, gradient.radius
            );
            write_stops(defs, &gradient.stops);
            defs.push_str("</radialGradient>");
            format!("url(#{id})")
        }
        SvgPaint::Conic(gradient) => {
            // SVG 1.1 没有锥形渐变：退化为沿起始角度方向的线性渐变。
            write_linear(defs, id, gradient.angle_offset, &gradient.stops);
            format!("url(#{id})")
        }
    }
}

/// 生成指向 SVG 标记的 base64 data URI。
#[cfg(feature = "dom-backend")]
fn svg_data_uri(svg: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let input = svg.as_bytes();
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        let n = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[n as usize & 63] as char
        } else {
            '='
        });
    }
    format!("data:image/svg+xml;base64,{out}")
}

/// 构造指向 SVG data URI 的 `<img>` DOM 节点，尺寸与布局 bounds 对齐。
#[cfg(feature = "dom-backend")]
fn svg_img_node(bounds: Bounds<Pixels>, svg: String) -> Option<rgpui::DomNode> {
    use rgpui::{DomNode, DomNodeKind, DomStyle};

    if bounds.size.width <= px(0.0) || bounds.size.height <= px(0.0) {
        return None;
    }
    Some(DomNode {
        kind: DomNodeKind::Element {
            tag: "img",
            attrs: vec![
                ("src".into(), svg_data_uri(&svg)),
                ("draggable".into(), "false".into()),
            ],
            children: Vec::new(),
        },
        style: DomStyle::from_bounds(bounds),
        scroll_handle: None,
    })
}

#[cfg(test)]
mod tests {
    // 避免 `use super::*` 把父模块的 `rgpui` 导入带进 `test` 模块遮蔽内置 `#[test]`。
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;

    use super::{
        GLOW_LAYER_ALPHA, GLOW_LAYER_COUNT, GlowQuality, MAX_GLOW_LAYERS, MIN_GLOW_LAYERS,
        PathBuildCache, SvgCommand, SvgGeometry, SvgGlow, SvgPaint, SvgPaintData, SvgTransform,
        bounds_and_transform_key, build_svg_path, glow_layer_specs, parse_svg_path,
        transform_point,
    };
    use rgpui::{Bounds, FillOptions, PathStyle, StrokeOptions, point, px, rgb, size};

    /// 基本命令解析：M/L/H/V/C/Q/Z 都能产出命令。
    #[test]
    fn parses_supported_svg_commands() {
        let commands = parse_svg_path("M10 20 L30 40 H50 V60 C1 2 3 4 5 6 Q7 8 9 10 Z");
        assert_eq!(commands.len(), 7);
        assert!(matches!(commands[0], SvgCommand::MoveTo(10.0, 20.0)));
        assert!(matches!(commands[1], SvgCommand::LineTo(30.0, 40.0)));
        match commands[2] {
            SvgCommand::LineTo(x, y) => {
                assert_eq!(x, 50.0);
                assert!(y.is_nan());
            }
            other => panic!("期望 H 命令转为水平 LineTo，实际为 {other:?}"),
        }
        match commands[3] {
            SvgCommand::LineTo(x, y) => {
                assert!(x.is_nan());
                assert_eq!(y, 60.0);
            }
            other => panic!("期望 V 命令转为垂直 LineTo，实际为 {other:?}"),
        }
        assert!(matches!(
            commands[4],
            SvgCommand::CurveTo(1.0, 2.0, 3.0, 4.0, 5.0, 6.0)
        ));
        assert!(matches!(
            commands[5],
            SvgCommand::QuadTo(7.0, 8.0, 9.0, 10.0)
        ));
        assert!(matches!(commands[6], SvgCommand::Close));
    }

    /// 发光层从宽到窄排列，透明度按层数归一化，半径/层数无效时不产生绘制。
    #[test]
    fn glow_layers_widen_outward_and_normalize_alpha() {
        let layers: Vec<_> = glow_layer_specs(px(12.0), 8).collect();
        assert_eq!(layers.len(), GLOW_LAYER_COUNT);
        // 第一层最宽（2 * radius），最后一层最窄。
        assert!(close(layers[0].0.as_f32(), 24.0));
        assert!(close(layers[layers.len() - 1].0.as_f32(), 3.0));
        for pair in layers.windows(2) {
            assert!(pair[0].0.as_f32() > pair[1].0.as_f32());
        }
        assert!(
            layers
                .iter()
                .all(|(_, alpha)| close(*alpha, GLOW_LAYER_ALPHA))
        );
        assert_eq!(glow_layer_specs(px(0.0), 8).count(), 0);

        // 低档位层数减半、单层透明度翻倍，整体累积亮度保持稳定。
        let low: Vec<_> = glow_layer_specs(px(12.0), GlowQuality::Low.layers()).collect();
        assert_eq!(low.len(), 4);
        assert!(close(low[0].1, GLOW_LAYER_ALPHA * 2.0));
        let high: Vec<_> = glow_layer_specs(px(12.0), GlowQuality::High.layers()).collect();
        assert_eq!(high.len(), 12);
        assert!(close(high[0].1, GLOW_LAYER_ALPHA * 8.0 / 12.0));

        assert_eq!(
            SvgGlow::new(rgb(0xffffff), px(8.0)).with_layers(0).layers(),
            MIN_GLOW_LAYERS
        );
        assert_eq!(
            SvgGlow::new(rgb(0xffffff), px(8.0))
                .with_layers(99)
                .layers(),
            MAX_GLOW_LAYERS
        );
        assert_eq!(
            SvgGlow::new(rgb(0xffffff), px(8.0))
                .with_quality(GlowQuality::High)
                .layers(),
            12
        );
        assert_eq!(GlowQuality::default(), GlowQuality::Medium);
    }

    /// 同一布局重复取路径命中缓存，只构建一次；布局变化时重建。
    #[test]
    fn path_cache_reuses_built_paths_until_layout_changes() {
        let view_box = Bounds::new(point(0.0_f32, 0.0_f32), size(100.0_f32, 100.0_f32));
        let geometry = SvgGeometry::parse("M0 0 L10 0 L10 10 Z", view_box);
        let cache = Rc::new(RefCell::new(PathBuildCache::default()));
        let data = SvgPaintData {
            geometry,
            fill: Some(SvgPaint::solid(rgb(0xffffff))),
            stroke: Some(SvgPaint::solid(rgb(0x000000))),
            stroke_width: 2.0,
            glow: Some(SvgGlow::new(rgb(0x00ffff), px(8.0))),
            transform: SvgTransform::default(),
            cache: Some(cache.clone()),
        };
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(120.0), px(100.0)));
        let first = data.paths(&bounds);
        let second = data.paths(&bounds);
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(cache.borrow().builds, 1);
        assert!(first.fill.is_some());
        assert!(first.stroke.is_some());
        assert_eq!(first.glow_layers.len(), GLOW_LAYER_COUNT);

        let resized = Bounds::new(point(px(0.0), px(0.0)), size(px(240.0), px(200.0)));
        let third = data.paths(&resized);
        assert!(!Arc::ptr_eq(&second, &third));
        assert_eq!(cache.borrow().builds, 2);
    }

    /// 静态 SvgPath（无实例缓存）跨元素复用解析几何与预构建路径。
    #[test]
    fn static_elements_reuse_cached_geometry_and_paths() {
        let view_box = Bounds::new(point(0.0_f32, 0.0_f32), size(100.0_f32, 100.0_f32));
        let path = "M1 1 L41 0 L41 33 Z";
        let first = crate::svg::cache::cached_geometry(path, view_box);
        let second = crate::svg::cache::cached_geometry(path, view_box);
        assert!(Arc::ptr_eq(&first.commands, &second.commands));

        let data = SvgPaintData {
            geometry: first,
            fill: Some(SvgPaint::solid(rgb(0xffffff))),
            stroke: Some(SvgPaint::solid(rgb(0x000000))),
            stroke_width: 2.0,
            glow: Some(SvgGlow::new(rgb(0x00ffff), px(6.0))),
            transform: SvgTransform::default(),
            cache: None,
        };
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(140.0), px(120.0)));
        let a = data.paths(&bounds);
        let b = data.paths(&bounds);
        assert!(Arc::ptr_eq(&a, &b));

        // 改变布局或影响轮廓宽度的参数时必须重新构建，避免复用错误几何。
        let resized = Bounds::new(point(px(0.0), px(0.0)), size(px(280.0), px(240.0)));
        assert!(!Arc::ptr_eq(&b, &data.paths(&resized)));
        let wider = SvgPaintData {
            stroke_width: 4.0,
            ..data
        };
        assert!(!Arc::ptr_eq(&b, &wider.paths(&bounds)));
    }

    /// 构建路径：填充会自动闭合开放子路径，描边不自动闭合；无 MoveTo 时不产生路径。
    #[test]
    fn build_path_respects_auto_close() {
        let commands = parse_svg_path("M0 0 L10 0 L10 10");
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(100.0), px(100.0)));
        let view_box = Bounds::new(point(0.0_f32, 0.0_f32), size(10.0_f32, 10.0_f32));

        let fill = build_svg_path(
            &commands,
            &view_box,
            &bounds,
            PathStyle::Fill(FillOptions::default()),
            true,
            SvgTransform::default(),
        );
        let stroke = build_svg_path(
            &commands,
            &view_box,
            &bounds,
            PathStyle::Stroke(StrokeOptions::default()),
            false,
            SvgTransform::default(),
        );
        assert!(fill.is_some());
        assert!(stroke.is_some());
        assert!(
            build_svg_path(
                &[SvgCommand::LineTo(1.0, 1.0)],
                &view_box,
                &bounds,
                PathStyle::Fill(FillOptions::default()),
                true,
                SvgTransform::default()
            )
            .is_none()
        );
    }

    /// 仿射变换：绕视口中心缩放/旋转后平移，缓存键随变换变化。
    #[test]
    fn svg_transform_changes_point_mapping_and_cache_key() {
        let view_box = Bounds::new(point(0.0_f32, 0.0_f32), size(100.0_f32, 100.0_f32));
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(100.0), px(100.0)));
        let identity = SvgTransform::default();
        let rotated = identity.rotation(90.0).scale(2.0).translation(10.0, 0.0);
        assert!(identity.is_identity());
        assert!(!rotated.is_identity());
        assert!(SvgTransform::default().scale(0.0).scale >= 1e-3);

        let center = transform_point(50.0, 50.0, &view_box, &bounds, rotated);
        assert!(close(center.x.as_f32(), 60.0));
        assert!(close(center.y.as_f32(), 50.0));
        // (50,0) 相对中心 dy=-50，放大 2 倍后旋转 90° → dx=100，再加平移 10 → x=160。
        let top = transform_point(50.0, 0.0, &view_box, &bounds, rotated);
        assert!(close(top.x.as_f32(), 160.0));
        assert!(close(top.y.as_f32(), 50.0));

        assert_ne!(
            bounds_and_transform_key(&bounds, identity),
            bounds_and_transform_key(&bounds, rotated)
        );
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }
}

/// 基准测试内部钩子（`bench-internals` feature，非稳定 API）。
///
/// 只用于 `benches/svg.rs` 隔离测量解析、路径构建与缓存命中，不参与默认构建。
#[cfg(feature = "bench-internals")]
#[doc(hidden)]
pub mod bench {
    use super::*;
    use rgpui::rgb;

    /// 预解析的路径几何句柄：把解析耗时与路径构建耗时分开测量。
    pub struct BenchGeometry(SvgGeometry);

    impl BenchGeometry {
        /// 解析一次 path（不计入后续 `build` 测量）。
        pub fn parse(path: &str, view_box: (f32, f32, f32, f32)) -> Self {
            let view_box = Bounds::new(point(view_box.0, view_box.1), size(view_box.2, view_box.3));
            Self(SvgGeometry::parse(path, view_box))
        }

        /// 直接解析 path 字符串并返回命令数量（测量解析开销）。
        pub fn parse_commands(path: &str) -> usize {
            parse_svg_path(path).len()
        }

        /// 从全局解析缓存查询并返回命令数量（命中时零解析）。
        pub fn cached_parse(path: &str, view_box: (f32, f32, f32, f32)) -> usize {
            let view_box = Bounds::new(point(view_box.0, view_box.1), size(view_box.2, view_box.3));
            crate::svg::cache::cached_geometry(path, view_box)
                .commands()
                .len()
        }

        /// 以给定布局与发光参数构建路径，返回成功构建的路径数量。
        pub fn build(
            &self,
            bounds: (f32, f32, f32, f32),
            glow_radius: f32,
            glow_layers: u8,
        ) -> usize {
            let data = self.paint_data(bounds, glow_radius, glow_layers);
            let bounds = pixel_bounds(bounds);
            let paths = PreparedPaths::build(&data, &bounds);
            paths.fill.is_some() as usize
                + paths.stroke.is_some() as usize
                + paths.glow_layers.len()
        }

        /// 经全局静态缓存取路径，返回路径数量（命中后不再重建几何）。
        pub fn cached_build(
            &self,
            bounds: (f32, f32, f32, f32),
            glow_radius: f32,
            glow_layers: u8,
        ) -> usize {
            let data = self.paint_data(bounds, glow_radius, glow_layers);
            let bounds = pixel_bounds(bounds);
            let paths = data.paths(&bounds);
            paths.fill.is_some() as usize
                + paths.stroke.is_some() as usize
                + paths.glow_layers.len()
        }

        /// 构造固定颜色/宽度的绘制配置（不含颜色特效，仅用于几何基准）。
        fn paint_data(
            &self,
            _bounds: (f32, f32, f32, f32),
            glow_radius: f32,
            glow_layers: u8,
        ) -> SvgPaintData {
            SvgPaintData {
                geometry: self.0.clone(),
                fill: Some(SvgPaint::solid(rgb(0xffffff))),
                stroke: Some(SvgPaint::solid(rgb(0x000000))),
                stroke_width: 2.0,
                glow: (glow_radius > 0.0)
                    .then(|| SvgGlow::new(rgb(0x00ffff), px(glow_radius)).with_layers(glow_layers)),
                transform: SvgTransform::default(),
                cache: None,
            }
        }
    }

    /// 把元组 bounds 转为像素 bounds。
    fn pixel_bounds(bounds: (f32, f32, f32, f32)) -> Bounds<Pixels> {
        Bounds::new(
            point(px(bounds.0), px(bounds.1)),
            size(px(bounds.2), px(bounds.3)),
        )
    }
}
