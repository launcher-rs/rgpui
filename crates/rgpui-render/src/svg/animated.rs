//! 带内置周期动画的矢量 SVG 元素：流光、发光呼吸与高光扫过。

use std::cell::RefCell;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::time::Duration;

use rgpui::prelude::ActiveTheme as _;
use rgpui::{
    Animation, AnimationExt as _, App, Bounds, ElementId, Hsla, IntoElement, LinearColorStop,
    ParentElement, Pixels, Refineable, RenderOnce, SharedString, StyleRefinement, Styled, Window,
    div, linear_color_stop, point, size,
};

use super::paint::{LinearGradientSpec, SvgPaint};
use super::renderer::{PathBuildCache, SvgGeometry, SvgGlow, SvgPath};

/// 计算扫光渐变的四个停止点：底色 → 高光带 → 底色。
///
/// 相位 0..=1 对应高光带从左到右扫过并移出边界；停止点位置始终单调不减。
fn sheen_stops(base: Hsla, highlight: Hsla, phase: f32) -> [LinearColorStop; 4] {
    // 高光带中心从 -0.15 扫到 1.15，进出边界都有缓冲，不会在半途突变。
    let center = phase * 1.3 - 0.15;
    let leading = (center - 0.16).clamp(0.0, 1.0);
    let center = center.clamp(leading, 1.0);
    let trailing = (center + 0.16).clamp(center, 1.0);
    [
        linear_color_stop(base, 0.0),
        linear_color_stop(base, leading),
        linear_color_stop(highlight, center),
        linear_color_stop(base, trailing),
    ]
}

/// 把相位映射成 0→1→0 的呼吸波形（余弦缓动）。
fn breathe(phase: f32) -> f32 {
    0.5 - 0.5 * (phase * std::f32::consts::TAU).cos()
}

/// 颜色的稳定位模式（用于动画状态键哈希）。
fn color_bits(color: Hsla) -> (u32, u32, u32, u32) {
    let rgba = color.to_rgb();
    (
        rgba.r.to_bits(),
        rgba.g.to_bits(),
        rgba.b.to_bits(),
        rgba.a.to_bits(),
    )
}

/// 把颜色写入哈希器。
fn hash_color(color: Hsla, hasher: &mut impl Hasher) {
    color_bits(color).hash(hasher);
}

/// 把渐变停止点写入哈希器。
fn hash_stops(stops: &[LinearColorStop], hasher: &mut impl Hasher) {
    stops.len().hash(hasher);
    for stop in stops {
        stop.percentage.to_bits().hash(hasher);
        hash_color(stop.color, hasher);
    }
}

/// 把画刷配置写入哈希器（用于生成稳定的动画状态键）。
fn hash_paint(paint: &SvgPaint, hasher: &mut impl Hasher) {
    match paint {
        SvgPaint::Solid(color) => {
            0u8.hash(hasher);
            hash_color(*color, hasher);
        }
        SvgPaint::Linear(gradient) => {
            1u8.hash(hasher);
            gradient.angle.to_bits().hash(hasher);
            hash_stops(&gradient.stops, hasher);
        }
        SvgPaint::Radial(gradient) => {
            2u8.hash(hasher);
            gradient.center_x.to_bits().hash(hasher);
            gradient.center_y.to_bits().hash(hasher);
            gradient.radius.to_bits().hash(hasher);
            hash_stops(&gradient.stops, hasher);
        }
        SvgPaint::Conic(gradient) => {
            3u8.hash(hasher);
            gradient.center_x.to_bits().hash(hasher);
            gradient.center_y.to_bits().hash(hasher);
            gradient.angle_offset.to_bits().hash(hasher);
            hash_stops(&gradient.stops, hasher);
        }
    }
}

/// 按相位旋转线性/锥形渐变（流光）；其它画刷原样克隆。
fn rotate_paint(paint: &SvgPaint, phase: f32) -> SvgPaint {
    match paint {
        SvgPaint::Linear(gradient) => SvgPaint::Linear(LinearGradientSpec::new(
            gradient.angle + phase * 360.0,
            gradient.stops.clone(),
        )),
        SvgPaint::Conic(gradient) => {
            let mut rotated = gradient.clone();
            rotated.angle_offset += phase * 360.0;
            SvgPaint::Conic(rotated)
        }
        other => other.clone(),
    }
}

/// 可附加流光/发光动画的矢量 SVG 元素。
///
/// 用法：
///
/// - **静态渐变**：`AnimatedSvg::new(path).gradient(LinearGradientSpec::brand())`
///   （或 `.fill(...)` 传入纯色 / 径向 / 锥形 / 线性渐变画刷）；
/// - **流光**：再调用 `.flow()`，线性渐变角度或锥形渐变起始角随周期旋转；
/// - **发光呼吸**：`.glow(color, radius).pulse()`；
/// - **高光扫过**：`.fill(color).sheen(highlight)`（若同时指定渐变，则用渐变首个停止点作底色）。
///
/// 所有动画共用同一个 `.cycle(duration)` 周期，通过 `Animation::repeat_synced` 与全局时钟锁相；
/// 系统开启「减少动态效果」时自动静态呈现，不请求动画帧。未启用任何动画时不会注册动画。
///
/// 这是 [`SvgPath`] 的动画构建器：每帧只重算画刷与发光参数，路径构建与绘制仍走
/// `rgpui` 的 GPU 路径图元，不做 CPU 光栅化。
#[derive(IntoElement)]
pub struct AnimatedSvg {
    /// SVG path 数据。
    path_data: SharedString,
    /// 视口范围。
    view_box: Bounds<f32>,
    /// 填充画刷（纯色或线性 / 径向 / 锥形渐变）；未设置时沿用主题前景色。
    paint: Option<SvgPaint>,
    /// 是否禁用填充（仅描边）。
    no_fill: bool,
    /// 描边颜色。
    stroke: Option<Hsla>,
    /// 描边宽度。
    stroke_width: f32,
    /// 轮廓发光。
    glow: Option<SvgGlow>,
    /// 是否旋转渐变角度（流光）。
    flow: bool,
    /// 是否让发光按周期呼吸。
    pulse: bool,
    /// 扫光高光颜色。
    sheen: Option<Hsla>,
    /// 扫光方向角度。
    sheen_angle: f32,
    /// 动画周期（未启用任何动画时不请求帧）。
    cycle: Duration,
    /// 显式元素 ID（动画状态键）；未设置时按配置内容哈希生成。
    id: Option<SharedString>,
    /// 用户样式。
    style: StyleRefinement,
}

impl AnimatedSvg {
    /// 使用 SVG path 数据创建元素，默认视口 100×100、周期 4 秒。
    pub fn new(path_data: impl Into<SharedString>) -> Self {
        Self {
            path_data: path_data.into(),
            view_box: Bounds::new(point(0.0_f32, 0.0_f32), size(100.0_f32, 100.0_f32)),
            paint: None,
            no_fill: false,
            stroke: None,
            stroke_width: 1.0,
            glow: None,
            flow: false,
            pulse: false,
            sheen: None,
            sheen_angle: 30.0,
            cycle: Duration::from_secs(4),
            id: None,
            style: StyleRefinement::default(),
        }
    }

    /// 设置视口范围（x, y, 宽, 高）。
    pub fn view_box(mut self, x: f32, y: f32, width: f32, height: f32) -> Self {
        self.view_box = Bounds::new(point(x, y), size(width, height));
        self
    }

    /// 以线性渐变填充路径（等价于 `fill(gradient)`）。
    pub fn gradient(mut self, gradient: LinearGradientSpec) -> Self {
        self.paint = Some(SvgPaint::Linear(gradient));
        self
    }

    /// 设置填充画刷：纯色（`Hsla` / `Rgba`）或线性 / 径向 / 锥形渐变规格；
    /// 未指定时使用主题前景色。
    pub fn fill(mut self, paint: impl Into<SvgPaint>) -> Self {
        self.paint = Some(paint.into());
        self
    }

    /// 取消填充，只绘制描边或发光轮廓。
    pub fn no_fill(mut self) -> Self {
        self.no_fill = true;
        self
    }

    /// 设置描边颜色。
    pub fn stroke(mut self, color: impl Into<Hsla>) -> Self {
        self.stroke = Some(color.into());
        self
    }

    /// 设置描边宽度。
    pub fn stroke_width(mut self, width: f32) -> Self {
        self.stroke_width = width;
        self
    }

    /// 设置轮廓发光颜色与扩散半径（像素）。
    pub fn glow(mut self, color: impl Into<Hsla>, radius: Pixels) -> Self {
        self.glow = Some(SvgGlow::new(color, radius));
        self
    }

    /// 直接设置完整的发光配置。
    pub fn glow_style(mut self, glow: SvgGlow) -> Self {
        self.glow = Some(glow);
        self
    }

    /// 启用流光：线性渐变角度（或锥形渐变起始角）在一个周期内旋转 360°。
    /// 仅对线性/锥形画刷生效，其它画刷不会因此注册动画。
    pub fn flow(mut self) -> Self {
        self.flow = true;
        self
    }

    /// 启用发光呼吸：发光强度在一个周期内在 `0.35 * intensity` 与 `intensity` 间起伏。
    pub fn pulse(mut self) -> Self {
        self.pulse = true;
        self
    }

    /// 启用扫光：一道高光带在一个周期内沿 [`Self::sheen_angle`] 方向扫过路径。
    ///
    /// 扫光会接管填充：底色取当前画刷的首个停止点（或纯色本身），否则回退主题前景色。
    pub fn sheen(mut self, highlight: impl Into<Hsla>) -> Self {
        self.sheen = Some(highlight.into());
        self
    }

    /// 设置扫光方向角度（默认 30°）。
    pub fn sheen_angle(mut self, angle: f32) -> Self {
        self.sheen_angle = angle;
        self
    }

    /// 设置动画周期（默认 4 秒）。
    pub fn cycle(mut self, cycle: Duration) -> Self {
        self.cycle = cycle;
        self
    }

    /// 设置动画状态键。同一父级下重复使用同一路径的多个实例时应显式区分。
    pub fn id(mut self, id: impl Into<SharedString>) -> Self {
        self.id = Some(id.into());
        self
    }
}

/// 单帧渲染所需的解析后配置（主题色已解析，可跨帧复用）。
#[derive(Clone)]
struct SvgFrameConfig {
    /// 原始 path 数据（DOM 回退与动画 ID 使用）。
    path_data: SharedString,
    /// 视口范围。
    view_box: Bounds<f32>,
    /// 解析一次的路径几何，跨帧共享。
    geometry: SvgGeometry,
    /// 跨帧共享的路径构建缓存（按布局尺寸复用几何轮廓）。
    cache: Rc<RefCell<PathBuildCache>>,
    /// 填充画刷（纯色或线性 / 径向 / 锥形渐变）。
    paint: Option<SvgPaint>,
    /// 是否禁用填充（仅描边）。
    no_fill: bool,
    /// 描边颜色。
    stroke: Option<Hsla>,
    /// 描边宽度。
    stroke_width: f32,
    /// 轮廓发光。
    glow: Option<SvgGlow>,
    /// 是否旋转渐变角度（流光）。
    flow: bool,
    /// 是否让发光按周期呼吸。
    pulse: bool,
    /// 扫光高光颜色。
    sheen: Option<Hsla>,
    /// 扫光方向角度。
    sheen_angle: f32,
    /// 动画周期（未启用任何动画时不请求帧）。
    cycle: Duration,
    /// 主题前景色兜底。
    fallback_color: Hsla,
}

impl SvgFrameConfig {
    /// 按当前相位构造一帧 [`SvgPath`]。
    ///
    /// 路径命令与几何轮廓已解析/预构建并跨帧共享；本函数只计算本帧的填充画刷、
    /// 渐变角度与发光强度，不重复解析字符串，也不重复展开描边轮廓。
    fn frame(&self, phase: f32) -> SvgPath {
        let mut svg = SvgPath::new(self.path_data.clone())
            .view_box(
                self.view_box.origin.x,
                self.view_box.origin.y,
                self.view_box.size.width,
                self.view_box.size.height,
            )
            .with_shared_geometry(self.geometry.clone(), self.cache.clone());

        if self.no_fill {
            svg = svg.no_fill();
        } else if let Some(highlight) = self.sheen {
            let base = self
                .paint
                .as_ref()
                .and_then(SvgPaint::base_color)
                .unwrap_or(self.fallback_color);
            let stops = sheen_stops(base, highlight, phase);
            svg = svg.fill(LinearGradientSpec::new(self.sheen_angle, stops));
        } else if let Some(paint) = &self.paint {
            let paint = if self.flow {
                rotate_paint(paint, phase)
            } else {
                paint.clone()
            };
            svg = svg.fill(paint);
        }

        if let Some(stroke) = self.stroke {
            svg = svg.stroke(stroke).stroke_width(self.stroke_width);
        }

        if let Some(glow) = self.glow {
            let intensity = if self.pulse {
                glow.intensity * (0.35 + 0.65 * breathe(phase))
            } else {
                glow.intensity
            };
            svg = svg.glow_style(glow.with_intensity(intensity));
        }

        svg.size_full()
    }

    /// 按配置内容生成稳定的动画元素 ID。
    fn animation_id(&self) -> ElementId {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.path_data.hash(&mut hasher);
        self.view_box.origin.x.to_bits().hash(&mut hasher);
        self.view_box.origin.y.to_bits().hash(&mut hasher);
        self.view_box.size.width.to_bits().hash(&mut hasher);
        self.view_box.size.height.to_bits().hash(&mut hasher);
        if let Some(paint) = &self.paint {
            hash_paint(paint, &mut hasher);
        }
        self.no_fill.hash(&mut hasher);
        self.stroke.map(color_bits).hash(&mut hasher);
        self.glow.map(|g| color_bits(g.color)).hash(&mut hasher);
        self.flow.hash(&mut hasher);
        self.pulse.hash(&mut hasher);
        self.sheen.map(color_bits).hash(&mut hasher);
        self.cycle.as_nanos().hash(&mut hasher);
        ElementId::Name(SharedString::from(format!(
            "rgpui-render-svg-{:016x}",
            hasher.finish()
        )))
    }
}

impl Styled for AnimatedSvg {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for AnimatedSvg {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let AnimatedSvg {
            path_data,
            view_box,
            paint,
            no_fill,
            stroke,
            stroke_width,
            glow,
            flow,
            pulse,
            sheen,
            sheen_angle,
            cycle,
            id,
            style,
        } = self;

        // 只有线性/锥形渐变会随流光旋转；其它画刷开启 flow 也不注册动画。
        let flow_active = flow
            && matches!(
                paint.as_ref(),
                Some(SvgPaint::Linear(_)) | Some(SvgPaint::Conic(_))
            );
        let geometry = super::cache::cached_geometry(path_data.clone(), view_box);
        let config = SvgFrameConfig {
            path_data,
            view_box,
            geometry,
            cache: Rc::new(RefCell::new(PathBuildCache::default())),
            paint,
            no_fill,
            stroke,
            stroke_width,
            glow,
            flow: flow_active,
            pulse,
            sheen,
            sheen_angle,
            cycle,
            fallback_color: *cx.theme().tokens.foreground,
        };

        let animated = !cycle.is_zero() && (config.flow || config.pulse || config.sheen.is_some());
        let mut wrapper = if animated {
            let element_id = id
                .map(ElementId::Name)
                .unwrap_or_else(|| config.animation_id());
            let animation = Animation::new(cycle).repeat_synced();
            let first = config.frame(0.0);
            div().size_full().child(
                first.with_animation(element_id, animation, move |_, delta| config.frame(delta)),
            )
        } else {
            div().size_full().child(config.frame(0.0))
        };
        wrapper.style().refine(&style);
        wrapper
    }
}

/// 基准测试内部钩子（`bench-internals` feature，非稳定 API）。
#[cfg(feature = "bench-internals")]
#[doc(hidden)]
pub mod bench {
    use super::*;
    use rgpui::rgb;

    /// 预构建的动画帧生成器，用于测量每个动画帧的配置重建开销。
    pub struct BenchAnimated {
        config: SvgFrameConfig,
    }

    impl BenchAnimated {
        /// 构造品牌渐变 + 8 层发光 + 流光 + 呼吸的动画配置。
        pub fn new(path: &str, view_box: (f32, f32, f32, f32), cycle: Duration) -> Self {
            let view_box = Bounds::new(point(view_box.0, view_box.1), size(view_box.2, view_box.3));
            let config = SvgFrameConfig {
                path_data: path.into(),
                view_box,
                geometry: SvgGeometry::parse(path, view_box),
                cache: Rc::new(RefCell::new(PathBuildCache::default())),
                paint: Some(SvgPaint::Linear(LinearGradientSpec::brand())),
                no_fill: false,
                stroke: None,
                stroke_width: 1.0,
                glow: Some(SvgGlow::new(rgb(0x7dd3fc), rgpui::px(16.0))),
                flow: true,
                pulse: true,
                sheen: None,
                sheen_angle: 30.0,
                cycle,
                fallback_color: rgb(0xffffff).into(),
            };
            Self { config }
        }

        /// 按相位构造一帧 `SvgPath`（纯 CPU 配置重建，不含布局与绘制）。
        pub fn frame(&self, phase: f32) -> SvgPath {
            self.config.frame(phase)
        }
    }
}

#[cfg(test)]
mod tests {
    // 避免 `use super::*` 把父模块的 `rgpui` 导入带进 `test` 模块遮蔽内置 `#[test]`。
    use super::{breathe, sheen_stops};
    use rgpui::rgb;

    /// 扫光停止点始终按位置升序，且高光位置随相位从左侧扫到右侧。
    #[test]
    fn sheen_stops_are_monotonic_and_sweep_across() {
        let base = rgb(0x102040).into();
        let highlight = rgb(0xffffff).into();
        let first = sheen_stops(base, highlight, 0.0);
        let mid = sheen_stops(base, highlight, 0.5);
        let last = sheen_stops(base, highlight, 1.0);

        for stops in [first, mid, last] {
            let positions: Vec<f32> = stops.iter().map(|stop| stop.percentage).collect();
            assert!(
                positions.windows(2).all(|pair| pair[0] <= pair[1]),
                "停止点位置必须单调不减：{positions:?}"
            );
            assert_eq!(positions.len(), 4);
        }
        assert!(first[2].percentage < 0.1);
        assert!((mid[2].percentage - 0.5).abs() < 1e-4);
        assert!(last[2].percentage > 0.9);
        assert_eq!(mid[0].color, base);
        assert_eq!(mid[2].color, highlight);
    }

    /// 呼吸波形：起点 0、半程 1、终点回到 0，且始终落在 0..=1。
    #[test]
    fn breathe_is_smooth_wave() {
        assert!(breathe(0.0).abs() < 1e-5);
        assert!((breathe(0.5) - 1.0).abs() < 1e-5);
        assert!(breathe(1.0).abs() < 1e-5);
        for step in 0..=100 {
            let value = breathe(step as f32 / 100.0);
            assert!((0.0..=1.0).contains(&value));
        }
    }
}
