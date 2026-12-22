//! 矢量 SVG 路径特效：渐变、发光、流光扫光与呼吸脉冲。
//!
//! 所有特效都通过 [`rgpui::components::SVGRenderer`] 的 GPU 路径图元绘制，
//! 不是位图序列帧：缩放不失真，动画每帧只重算路径参数与渐变停止点。
//!
//! # 示例
//!
//! 示例：
//!
//! ```text
//! use std::time::Duration;
//! use rgpui::{App, Bounds, Context, Render, Window, WindowBounds, WindowOptions, div, prelude::*, px, size};
//! use rgpui_render::{AnimatedSvg, LinearGradientSpec};
//!
//! const LOGO_R: &str = "M362 343H598C670 343 725 390 729 455 732 527 672 591 598 591H543L642 689C661 708 684 718 706 716 722 715 729 706 725 693 722 682 713 673 708 664 701 653 703 641 711 632 721 621 737 618 751 626 776 640 791 666 788 696 784 747 739 778 674 778 618 778 577 761 540 722L450 631C439 620 431 615 422 615L399 727C393 759 376 775 344 775H295L327 614C337 557 383 514 444 514H575C605 514 626 498 626 475C626 452 607 436 579 436H444C404 436 369 443 339 457L357 351C358 346 359 343 362 343Z";
//!
//! struct Logo;
//!
//! impl Render for Logo {
//!     fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
//!         AnimatedSvg::new(LOGO_R)
//!             .view_box(287.0, 330.0, 512.0, 461.0)
//!             .gradient(LinearGradientSpec::brand())
//!             .glow(rgpui::hsla(0.6, 1.0, 0.6, 0.8), px(18.0))
//!             .flow()
//!             .pulse()
//!             .cycle(Duration::from_secs(4))
//!             .w(px(180.0))
//!             .h(px(160.0))
//!     }
//! }
//! ```

use std::hash::{Hash, Hasher};
use std::time::Duration;

use rgpui::components::{SVGRenderer, SvgGlow};
use rgpui::prelude::ActiveTheme as _;
use rgpui::{
    Animation, AnimationExt as _, App, Background, Bounds, ElementId, Hsla, IntoElement,
    LinearColorStop, ParentElement, Pixels, Refineable, RenderOnce, SharedString, StyleRefinement,
    Styled, Window, div, linear_color_stop, multi_stop_linear_gradient, point, rgb, size,
};

/// 线性渐变规格（最多 4 个停止点，与 `rgpui` 渐变图元的能力一致）。
///
/// 与直接使用 [`rgpui::Background`] 不同，这里保留原始角度与停止点，便于动画每帧
/// 以新的角度重新构造渐变。
#[derive(Clone, Debug, PartialEq)]
pub struct LinearGradientSpec {
    /// 渐变角度（度）：0° 向上，顺时针增大。
    pub angle: f32,
    /// 颜色停止点，按位置升序排列；超过 4 个时保留前 4 个。
    pub stops: Vec<LinearColorStop>,
}

impl LinearGradientSpec {
    /// 单个渐变最多支持的停止点数。
    pub const MAX_STOPS: usize = 4;

    /// 创建线性渐变规格。
    pub fn new(angle: f32, stops: impl IntoIterator<Item = LinearColorStop>) -> Self {
        Self {
            angle,
            stops: stops.into_iter().take(Self::MAX_STOPS).collect(),
        }
    }

    /// rgpui 品牌渐变：315° 从 `#00A5F8` 经 `#4914FF` 到 `#9010F5`。
    pub fn brand() -> Self {
        Self::new(
            315.0,
            [
                linear_color_stop(rgb(0x00a5f8), 0.0),
                linear_color_stop(rgb(0x4914ff), 0.5),
                linear_color_stop(rgb(0x9010f5), 1.0),
            ],
        )
    }

    /// 以指定角度重建 `rgpui` 渐变背景。
    fn background(&self, angle: f32) -> Background {
        multi_stop_linear_gradient(angle, &self.stops)
    }

    /// 首个停止点的颜色（扫光/发光组合时的兜底底色）。
    fn base_color(&self) -> Option<Hsla> {
        self.stops.first().map(|stop| stop.color)
    }
}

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

/// 可附加流光/发光动画的矢量 SVG 元素。
///
/// 用法：
///
/// - **静态渐变**：`AnimatedSvg::new(path).gradient(LinearGradientSpec::brand())`；
/// - **流光**：再调用 `.flow()`，渐变角度随周期旋转（需要配合 `.gradient(..)`）；
/// - **发光呼吸**：`.glow(color, radius).pulse()`；
/// - **高光扫过**：`.fill(color).sheen(highlight)`（若同时指定渐变，则用渐变首个停止点作底色）。
///
/// 所有动画共用同一个 `.cycle(duration)` 周期，通过 `Animation::repeat_synced` 与全局时钟锁相；
/// 系统开启「减少动态效果」时自动静态呈现，不请求动画帧。
#[derive(IntoElement)]
pub struct AnimatedSvg {
    /// SVG path 数据。
    path_data: SharedString,
    /// 视口范围。
    view_box: Bounds<f32>,
    /// 渐变填充（优先于纯色填充）。
    gradient: Option<LinearGradientSpec>,
    /// 纯色填充；未设置时沿用主题前景色。
    fill: Option<Hsla>,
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
            gradient: None,
            fill: None,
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

    /// 以线性渐变填充路径（优先于 [`Self::fill`]）。
    pub fn gradient(mut self, gradient: LinearGradientSpec) -> Self {
        self.gradient = Some(gradient);
        self
    }

    /// 以纯色填充路径；未指定渐变/纯色时使用主题前景色。
    pub fn fill(mut self, color: impl Into<Hsla>) -> Self {
        self.fill = Some(color.into());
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

    /// 启用流光：渐变角度在一个周期内旋转 360°（需配合 [`Self::gradient`]）。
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
    /// 扫光会接管填充：底色取 [`Self::fill`] 或渐变的第一个停止点，否则回退主题前景色。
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
    path_data: SharedString,
    view_box: Bounds<f32>,
    gradient: Option<LinearGradientSpec>,
    fill: Option<Hsla>,
    no_fill: bool,
    stroke: Option<Hsla>,
    stroke_width: f32,
    glow: Option<SvgGlow>,
    flow: bool,
    pulse: bool,
    sheen: Option<Hsla>,
    sheen_angle: f32,
    cycle: Duration,
    fallback_color: Hsla,
}

impl SvgFrameConfig {
    /// 按当前相位构造一帧 [`SVGRenderer`]。
    fn frame(&self, phase: f32) -> SVGRenderer {
        let mut svg = SVGRenderer::new()
            .path_data(self.path_data.clone())
            .view_box(
                self.view_box.origin.x,
                self.view_box.origin.y,
                self.view_box.size.width,
                self.view_box.size.height,
            );

        if self.no_fill {
            svg = svg.no_fill();
        } else if let Some(highlight) = self.sheen {
            let base = self
                .fill
                .or_else(|| {
                    self.gradient
                        .as_ref()
                        .and_then(LinearGradientSpec::base_color)
                })
                .unwrap_or(self.fallback_color);
            let stops = sheen_stops(base, highlight, phase);
            svg = svg.fill(multi_stop_linear_gradient(self.sheen_angle, &stops));
        } else if let Some(gradient) = &self.gradient {
            let angle = if self.flow {
                gradient.angle + phase * 360.0
            } else {
                gradient.angle
            };
            svg = svg.fill(gradient.background(angle));
        } else if let Some(color) = self.fill {
            svg = svg.fill(color);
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
        if let Some(gradient) = &self.gradient {
            gradient.angle.to_bits().hash(&mut hasher);
            for stop in &gradient.stops {
                stop.percentage.to_bits().hash(&mut hasher);
                hash_color(stop.color, &mut hasher);
            }
        }
        self.fill.map(color_bits).hash(&mut hasher);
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
            gradient,
            fill,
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

        let config = SvgFrameConfig {
            path_data,
            view_box,
            gradient,
            fill,
            no_fill,
            stroke,
            stroke_width,
            glow,
            flow,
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

#[cfg(test)]
mod tests {
    // 避免 `use super::*` 把父模块的 `rgpui::*` 里的 `test` 模块带进来遮蔽 `#[test]`。
    use super::{LinearGradientSpec, breathe, sheen_stops};
    use rgpui::{linear_color_stop, rgb};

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

    /// 品牌渐变保留三个停止点与 315° 角度；超过 4 个停止点时截断。
    #[test]
    fn gradient_spec_brand_and_max_stops() {
        let brand = LinearGradientSpec::brand();
        assert_eq!(brand.angle, 315.0);
        assert_eq!(brand.stops.len(), 3);
        let first: rgpui::Hsla = rgb(0x00a5f8).into();
        assert_eq!(brand.stops[0].color, first);
        let many = LinearGradientSpec::new(
            0.0,
            (0..8).map(|index| linear_color_stop(rgb(0x000000), index as f32 / 8.0)),
        );
        assert_eq!(many.stops.len(), LinearGradientSpec::MAX_STOPS);
    }
}
