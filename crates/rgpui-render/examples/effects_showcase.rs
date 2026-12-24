//! RTT 后处理链示例：在离屏 RGBA8 缓冲上实时绘制光球与渐变面板，
//! 由 `anim::Timeline` 驱动 Bloom / 色差 / 色调映射 / W3C 混合 / 锐化 / 溶解 / 噪点 / 扫光，
//! 再经 `EffectSurface` 贴回窗口。
//!
//! 运行：
//!
//! ```text
//! cargo run -p rgpui-render --example effects_showcase
//! ```

#![cfg_attr(target_family = "wasm", no_main)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use rgpui::prelude::*;
use rgpui::{
    App, Bounds, Context, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId,
    Pixels, Render, SharedString, Style, StyleRefinement, Styled, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, h_flex, px, rgb, rgba, size, v_flex,
};
use rgpui::{ease_in_out_cubic, ease_out_cubic};
use rgpui_render::anim;
use rgpui_render::effects::{BlendMode, Effect, EffectSurface, ToneMapCurve};

/// 离屏纹理物理尺寸（按 2× 贴回窗口）。
const TEX_WIDTH: u32 = 192;
const TEX_HEIGHT: u32 = 144;

const BLOOM: anim::TrackId = anim::TrackId(1);
const ABERRATION: anim::TrackId = anim::TrackId(2);
const DISSOLVE: anim::TrackId = anim::TrackId(3);
const NOISE: anim::TrackId = anim::TrackId(4);
const SWEEP: anim::TrackId = anim::TrackId(5);

/// 三张画布各自的状态（只在窗口 UI 线程访问）。
#[derive(Default)]
struct CanvasState {
    /// 借设备创建的离屏纹理与后处理链。
    surface: Option<EffectSurface>,
    /// 后端名称（`d3d11` / `wgpu`）。
    backend: Option<&'static str>,
    /// 当前后端不支持借设备时为 true。
    unsupported: bool,
    /// 动画起始时间。
    started: Option<Instant>,
    /// 源 RGBA8 缓冲，跨帧复用。
    source: Vec<u8>,
}

/// 画布类型：泛光光球、溶解面板与扫光按钮。
#[derive(Clone, Copy)]
enum CanvasKind {
    BloomOrb,
    DissolvePanel,
    SweepButton,
}

/// 在绘制阶段执行 RTT 后处理并贴回窗口的元素。
struct EffectCanvas {
    state: Rc<RefCell<CanvasState>>,
    kind: CanvasKind,
    timeline: anim::Timeline,
    style: StyleRefinement,
}

impl EffectCanvas {
    /// 生成左侧光球源图：深色背景 + 随时间脉动的青紫光球与双环。
    fn render_orb(pixels: &mut Vec<u8>, elapsed_ms: u32) {
        pixels.resize((TEX_WIDTH * TEX_HEIGHT * 4) as usize, 0);
        let cx = TEX_WIDTH as f32 * 0.5;
        let cy = TEX_HEIGHT as f32 * 0.5;
        let t = elapsed_ms as f32 * 0.001;
        let orb_r = 26.0 + 5.0 * (t * 2.4).sin();
        let orbit_x = cx + 42.0 * (t * 0.9).cos();
        let orbit_y = cy + 28.0 * (t * 1.3).sin();

        for y in 0..TEX_HEIGHT {
            for x in 0..TEX_WIDTH {
                let px = x as f32;
                let py = y as f32;
                let d = (px - cx).hypot(py - cy);
                let d2 = (px - orbit_x).hypot(py - orbit_y);

                // 背景渐变：越靠上越偏深蓝。
                let mut r = 8.0 + 10.0 * (1.0 - py / TEX_HEIGHT as f32);
                let mut g = 12.0 + 14.0 * (1.0 - py / TEX_HEIGHT as f32);
                let mut b = 30.0 + 26.0 * (1.0 - py / TEX_HEIGHT as f32);

                // 主光球：青色核心 + 紫色外晕。
                let core = (1.0 - (d / orb_r).min(1.0)).max(0.0).powi(2);
                let halo = (1.0 - (d / (orb_r * 2.2)).min(1.0)).max(0.0).powi(2);
                r += 90.0 * halo + 180.0 * core;
                g += 190.0 * halo + 235.0 * core;
                b += 255.0 * halo + 255.0 * core;

                // 环绕的小亮点。
                let spark = (1.0 - (d2 / 12.0).min(1.0)).max(0.0).powi(2);
                r += 255.0 * spark;
                g += 130.0 * spark;
                b += 200.0 * spark;

                // 细环：距离主光球 orb_r * 1.55 的窄带。
                let ring = (1.0 - ((d - orb_r * 1.55).abs() / 2.0).min(1.0)).max(0.0);
                r += 70.0 * ring;
                g += 210.0 * ring;
                b += 255.0 * ring;

                let offset = ((y * TEX_WIDTH + x) * 4) as usize;
                pixels[offset] = r.clamp(0.0, 255.0) as u8;
                pixels[offset + 1] = g.clamp(0.0, 255.0) as u8;
                pixels[offset + 2] = b.clamp(0.0, 255.0) as u8;
                pixels[offset + 3] = 0xff;
            }
        }
    }

    /// 生成右侧渐变面板源图：暖色斜向渐变 + 居中的浅色徽章。
    fn render_panel(pixels: &mut Vec<u8>, elapsed_ms: u32) {
        pixels.resize((TEX_WIDTH * TEX_HEIGHT * 4) as usize, 0);
        let t = elapsed_ms as f32 * 0.001;
        let cx = TEX_WIDTH as f32 * 0.5;
        let cy = TEX_HEIGHT as f32 * 0.5;

        for y in 0..TEX_HEIGHT {
            for x in 0..TEX_WIDTH {
                let u = x as f32 / TEX_WIDTH as f32;
                let v = y as f32 / TEX_HEIGHT as f32;
                let wave = (u * 6.0 + v * 3.0 - t * 1.4).sin() * 0.5 + 0.5;
                let mut r = 60.0 + 150.0 * u + 35.0 * wave;
                let mut g = 40.0 + 80.0 * (1.0 - v) + 45.0 * wave;
                let mut b = 110.0 + 90.0 * v;

                // 中心浅色菱形徽章，给溶解边缘提供清晰轮廓。
                let d = (x as f32 - cx).abs() / 44.0 + (y as f32 - cy).abs() / 34.0;
                if d < 1.0 {
                    let edge = (1.0 - d).min(1.0);
                    r += 150.0 * edge;
                    g += 170.0 * edge;
                    b += 120.0 * edge;
                }

                let offset = ((y * TEX_WIDTH + x) * 4) as usize;
                pixels[offset] = r.clamp(0.0, 255.0) as u8;
                pixels[offset + 1] = g.clamp(0.0, 255.0) as u8;
                pixels[offset + 2] = b.clamp(0.0, 255.0) as u8;
                pixels[offset + 3] = 0xff;
            }
        }
    }

    /// 生成扫光按钮源图：透明背景 + 圆角靛蓝渐变按钮 + 居中播放三角。
    fn render_sweep_button(pixels: &mut Vec<u8>) {
        pixels.resize((TEX_WIDTH * TEX_HEIGHT * 4) as usize, 0);
        let (left, right) = (24.0f32, 168.0f32);
        let (top, bottom) = (48.0f32, 96.0f32);
        let radius = 18.0f32;
        for y in 0..TEX_HEIGHT {
            for x in 0..TEX_WIDTH {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let qx = (px - (left + right) * 0.5).abs() - (right - left) * 0.5 + radius;
                let qy = (py - (top + bottom) * 0.5).abs() - (bottom - top) * 0.5 + radius;
                let sdf = qx.max(qy).min(0.0) + qx.max(0.0).hypot(qy.max(0.0)) - radius;
                if sdf > 1.0 {
                    continue;
                }
                let u = (px - left) / (right - left);
                let v = (py - top) / (bottom - top);
                let mut r = 62.0 + 88.0 * u;
                let mut g = 74.0 + 44.0 * (1.0 - v);
                let mut b = 178.0 + 62.0 * v;
                // 细边框与顶部高光。
                if sdf > -2.0 {
                    r += 60.0;
                    g += 70.0;
                    b += 45.0;
                }
                // 居中的白色播放三角。
                let tx = px - 94.0;
                let ty = py - 72.0;
                if (-10.0..=14.0).contains(&tx) && (-12.0..=12.0).contains(&ty) {
                    let bound = 12.0 - (tx + 10.0).abs() * 0.75;
                    if ty.abs() < bound {
                        r = 246.0;
                        g = 248.0;
                        b = 255.0;
                    }
                }
                let offset = ((y * TEX_WIDTH + x) * 4) as usize;
                let cov = (1.0 - sdf.clamp(0.0, 1.0)).round();
                pixels[offset] = r.clamp(0.0, 255.0) as u8;
                pixels[offset + 1] = g.clamp(0.0, 255.0) as u8;
                pixels[offset + 2] = b.clamp(0.0, 255.0) as u8;
                pixels[offset + 3] = (255.0 * cov) as u8;
            }
        }
    }
}

impl Element for EffectCanvas {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.refine(&self.style);
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        _cx: &mut App,
    ) {
        let mut state = self.state.borrow_mut();
        if state.surface.is_none() && !state.unsupported {
            match EffectSurface::from_window(window, TEX_WIDTH, TEX_HEIGHT) {
                Some(surface) => {
                    state.backend = surface.backend_name();
                    state.surface = Some(surface);
                    state.started = Some(Instant::now());
                    state.unsupported = false;
                }
                None => state.unsupported = true,
            }
        }
        let CanvasState {
            surface,
            source,
            started,
            ..
        } = &mut *state;
        let Some(surface) = surface.as_mut() else {
            return;
        };
        let elapsed = started.map(|s| s.elapsed()).unwrap_or(Duration::ZERO);
        let frame = self.timeline.sample_at(elapsed);
        let elapsed_ms = elapsed.as_millis() as u32;

        let effects = match self.kind {
            CanvasKind::BloomOrb => {
                Self::render_orb(source, elapsed_ms);
                vec![
                    Effect::Bloom {
                        threshold: 0.35,
                        intensity: frame.float(BLOOM, 0.8),
                        radius: 6.0,
                    },
                    Effect::BlendColor {
                        color: [0x3a, 0x10, 0x5c, 0xff],
                        mode: BlendMode::Screen,
                        opacity: frame.float(BLOOM, 0.8) * 0.22,
                    },
                    Effect::ToneMap {
                        exposure: 1.25,
                        curve: ToneMapCurve::Aces,
                    },
                    Effect::ChromaticAberration {
                        offset: frame.float(ABERRATION, 1.0),
                    },
                    Effect::Vignette { strength: 0.35 },
                ]
            }
            CanvasKind::DissolvePanel => {
                Self::render_panel(source, elapsed_ms);
                vec![
                    Effect::Dissolve {
                        progress: frame.float(DISSOLVE, 0.0),
                        edge_width: 0.07,
                        edge_color: [0xff, 0xc2, 0x52, 0xff],
                    },
                    Effect::Noise {
                        strength: frame.float(NOISE, 0.08),
                        seed: elapsed_ms / 50,
                    },
                    Effect::ColorGrade {
                        exposure: 1.05,
                        contrast: 1.1,
                        saturation: 1.2,
                    },
                    Effect::Sharpen { strength: 0.45 },
                ]
            }
            CanvasKind::SweepButton => {
                Self::render_sweep_button(source);
                vec![
                    Effect::Sweep {
                        offset: frame.float(SWEEP, -0.25),
                        angle_deg: 35.0,
                        width: 0.14,
                        intensity: 0.9,
                        color: [255, 255, 255, 255],
                    },
                    Effect::Bloom {
                        threshold: 0.72,
                        intensity: 0.35 * frame.float(SWEEP, 0.0).clamp(0.0, 1.0),
                        radius: 3.0,
                    },
                ]
            }
        };

        if let Err(err) = surface.render(window, bounds, source, &effects) {
            eprintln!("RTT 后处理呈现失败：{err}");
        }
    }
}

impl IntoElement for EffectCanvas {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Styled for EffectCanvas {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

/// 左侧光球时间轴：泛光强度与色差偏移呼吸循环。
fn orb_timeline() -> anim::Timeline {
    let period = Duration::from_millis(2400);
    anim::Timeline::new(period)
        .tween(
            anim::Tween::new(BLOOM, 0.55_f32, 1.35_f32, period)
                .easing(anim::Easing::from_fn(ease_out_cubic)),
        )
        .tween(
            anim::Tween::new(ABERRATION, 0.5_f32, 3.0_f32, period)
                .easing(anim::Easing::from_fn(ease_in_out_cubic)),
        )
        .repeat(anim::Repeat::Infinite)
}

/// 右侧面板时间轴：溶解进度往返（前进 + 回退），伴随噪点起伏。
fn panel_timeline() -> anim::Timeline {
    let half = Duration::from_millis(1500);
    let forward = anim::Timeline::new(half).tween(
        anim::Tween::new(DISSOLVE, 0.0_f32, 0.72_f32, half)
            .easing(anim::Easing::from_fn(ease_in_out_cubic)),
    );
    let backward = anim::Timeline::new(half)
        .tween(
            anim::Tween::new(DISSOLVE, 0.72_f32, 0.0_f32, half)
                .easing(anim::Easing::from_fn(ease_in_out_cubic)),
        )
        .tween(anim::Tween::new(NOISE, 0.05_f32, 0.16_f32, half));
    forward.then(backward).repeat(anim::Repeat::Infinite)
}

/// 扫光按钮时间轴：斜向高光带从左下扫向右上，末尾留出停顿再循环。
fn sweep_timeline() -> anim::Timeline {
    let period = Duration::from_millis(2200);
    let sweep = Duration::from_millis(1600);
    anim::Timeline::new(period)
        .tween(
            anim::Tween::new(SWEEP, -0.25_f32, 1.25_f32, sweep)
                .easing(anim::Easing::from_fn(ease_in_out_cubic)),
        )
        .repeat(anim::Repeat::Infinite)
}

/// 示例视图：三张并排的离屏后处理画布与降级提示。
struct EffectsShowcase {
    orb: Rc<RefCell<CanvasState>>,
    panel: Rc<RefCell<CanvasState>>,
    button: Rc<RefCell<CanvasState>>,
}

impl Render for EffectsShowcase {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();

        let backend = self
            .orb
            .borrow()
            .backend
            .or_else(|| self.panel.borrow().backend)
            .or_else(|| self.button.borrow().backend)
            .unwrap_or("探测中");
        let unsupported = self.orb.borrow().unsupported
            && self.panel.borrow().unsupported
            && self.button.borrow().unsupported;
        let title: SharedString = match backend {
            "探测中" => "RTT 后处理链 · EffectChain".into(),
            name => format!("RTT 后处理链 · {name}").into(),
        };

        let mut root = v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_4()
            .p_6()
            .bg(rgb(0x070a16))
            .child(div().text_lg().text_color(rgb(0xf4f6ff)).child(title));

        if unsupported {
            root = root.child(
                div()
                    .p_4()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(rgba(0xffffff33))
                    .text_sm()
                    .text_color(rgb(0x9aa4bf))
                    .child("当前平台没有可借出的窗口 GPU 设备（EffectSurface::from_window 返回 None），已安全降级"),
            );
        } else {
            root = root.child(
                h_flex()
                    .gap_5()
                    .child(
                        v_flex()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(0x7dd3fc))
                                    .child("Bloom + 色差 + 暗角（时间轴呼吸）"),
                            )
                            .child(
                                EffectCanvas {
                                    state: Rc::clone(&self.orb),
                                    kind: CanvasKind::BloomOrb,
                                    timeline: orb_timeline(),
                                    style: StyleRefinement::default(),
                                }
                                .w(px(TEX_WIDTH as f32 * 2.0))
                                .h(px(TEX_HEIGHT as f32 * 2.0))
                                .rounded(px(12.0))
                                .overflow_hidden(),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(0xffc252))
                                    .child("溶解 + 噪点 + 调色（往返转场）"),
                            )
                            .child(
                                EffectCanvas {
                                    state: Rc::clone(&self.panel),
                                    kind: CanvasKind::DissolvePanel,
                                    timeline: panel_timeline(),
                                    style: StyleRefinement::default(),
                                }
                                .w(px(TEX_WIDTH as f32 * 2.0))
                                .h(px(TEX_HEIGHT as f32 * 2.0))
                                .rounded(px(12.0))
                                .overflow_hidden(),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(0xa5b4fc))
                                    .child("扫光按钮 + Bloom（45° 斜向流光）"),
                            )
                            .child(
                                EffectCanvas {
                                    state: Rc::clone(&self.button),
                                    kind: CanvasKind::SweepButton,
                                    timeline: sweep_timeline(),
                                    style: StyleRefinement::default(),
                                }
                                .w(px(TEX_WIDTH as f32 * 2.0))
                                .h(px(TEX_HEIGHT as f32 * 2.0))
                                .rounded(px(12.0))
                                .overflow_hidden(),
                            ),
                    ),
            );
        }

        root.child(div().text_sm().text_color(rgb(0x9aa4bf)).child(
            "EffectChain：RGBA8 缓冲池 → 模糊 / Bloom / 色差 / 调色 / 色调映射 / W3C 混合 / 锐化 / 扫光 / 噪点 / 溶解 → EffectSurface",
        ))
    }
}

/// 启动示例应用。
fn main() {
    rgpui_platform::application().run(|cx: &mut App| {
        rgpui::theme::init(cx);
        let bounds = Bounds::centered(None, size(px(1260.0), px(540.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("rgpui-render · RTT 后处理链".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| {
                cx.new(|_| EffectsShowcase {
                    orb: Rc::new(RefCell::new(CanvasState::default())),
                    panel: Rc::new(RefCell::new(CanvasState::default())),
                    button: Rc::new(RefCell::new(CanvasState::default())),
                })
            },
        )
        .unwrap();
        cx.activate(true);
    });
}
