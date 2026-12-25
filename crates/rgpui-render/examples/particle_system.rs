//! 2D 粒子系统演示：同一图集上经核心 GPU 实例化管线呈现两组发射器
//! （左下喷泉：重力 + 阻尼 + 边界反弹；右侧旋涡：环发射 + 涡旋切向力 + 径向吸引）。
//!
//! 运行：
//!
//! ```text
//! cargo run -p rgpui-render --example particle_system
//! ```

#![cfg_attr(target_family = "wasm", no_main)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use rgpui::prelude::*;
use rgpui::{
    App, Bounds, Context, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId,
    Pixels, Render, SharedString, Style, StyleRefinement, Styled, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, px, rgb, rgba, size, v_flex,
};
use rgpui_render::{
    Atlas, AtlasRegion, Camera2D, ClipRect, ColorRamp, EmitterShape, Force, GameLoop,
    GameLoopConfig, LoopTick, ParticleConfig, ParticleSurface, ParticleSystem, WorldBounds,
};

/// 粒子画布物理尺寸。
const CANVAS_WIDTH: u32 = 480;
/// 粒子画布物理高度。
const CANVAS_HEIGHT: u32 = 320;
/// 图集尺寸（单帧 24×24，四周 4px 留白防渗色）。
const ATLAS_SIZE: u32 = 32;
/// 粒子贴图区域尺寸。
const FRAME_SIZE: u32 = 24;

/// 视图与绘制元素共享的状态（只在窗口 UI 线程访问）。
#[derive(Default)]
struct DemoState {
    /// 粒子呈现面（复用图集、精灵批与 CPU 缓冲）。
    surface: Option<ParticleSurface>,
    /// 左侧喷泉发射器。
    fountain: Option<ParticleSystem>,
    /// 右侧旋涡发射器。
    vortex: Option<ParticleSystem>,
    /// 上一帧时间，用于计算真实 `dt`。
    last: Option<Instant>,
    /// 固定步长主循环（1/120s，与粒子模拟步长一致）。
    game: Option<GameLoop>,
    /// 已完成的固定步数（HUD 展示）。
    tick: u64,
    /// 渲染插值系数（HUD 展示）。
    alpha: f32,
    /// 后端名称。
    backend: Option<&'static str>,
    /// 最近一帧实际绘制的粒子四边形数量。
    drawn: usize,
}

/// 程序化生成 32×32 柔边光球图集（单区域，中心高光、边缘透明）。
fn build_atlas() -> (Atlas, AtlasRegion) {
    let mut pixels = vec![0u8; (ATLAS_SIZE * ATLAS_SIZE * 4) as usize];
    let half = FRAME_SIZE as f32 * 0.5;
    let pad = (ATLAS_SIZE - FRAME_SIZE) / 2;
    for y in 0..FRAME_SIZE {
        for x in 0..FRAME_SIZE {
            let dx = x as f32 + 0.5 - half;
            let dy = y as f32 + 0.5 - half;
            let dist = (dx * dx + dy * dy).sqrt() / half;
            let alpha = (1.0 - dist).clamp(0.0, 1.0).powf(1.6);
            let core = (1.0 - dist).clamp(0.0, 1.0).powf(4.0);
            let r = (200.0 + core * 55.0).clamp(0.0, 255.0) as u8;
            let g = (215.0 + core * 40.0).clamp(0.0, 255.0) as u8;
            let b = 255;
            let idx = ((y + pad) * ATLAS_SIZE + (x + pad)) as usize * 4;
            pixels[idx..idx + 4].copy_from_slice(&[r, g, b, (alpha * 255.0) as u8]);
        }
    }
    let region = AtlasRegion {
        x: pad,
        y: pad,
        width: FRAME_SIZE,
        height: FRAME_SIZE,
    };
    let atlas = Atlas::from_rgba(ATLAS_SIZE, ATLAS_SIZE, pixels)
        .unwrap()
        .with_region("glow", region)
        .unwrap();
    (atlas, region)
}

/// 构建左下喷泉：向上扇形发射，受重力与阻尼影响，触底反弹并淡出。
fn build_fountain() -> ParticleSystem {
    let config = ParticleConfig::default()
        .shape(EmitterShape::Disk { radius: 8.0 })
        .origin(120.0, 268.0)
        .rate(130.0)
        .capacity(700)
        .lifetime(1.1, 1.9)
        .speed(160.0, 250.0)
        .direction(-2.35, -0.8)
        .size(8.0, 14.0)
        .size_curve(1.1, 0.3)
        .rotation(0.0, std::f32::consts::TAU)
        .spin(-1.5, 1.5)
        .color(
            ColorRamp::new([
                (0.0, [255, 245, 190, 255]),
                (0.35, [255, 160, 80, 235]),
                (0.75, [235, 75, 175, 160]),
                (1.0, [120, 40, 220, 0]),
            ])
            .unwrap(),
        )
        .force(Force::Gravity([0.0, 360.0]))
        .force(Force::Drag(0.35))
        .bounds(WorldBounds::new([12.0, 12.0], [468.0, 308.0], 0.55).unwrap())
        .seed(0xF0A1_7A);
    ParticleSystem::new(config).unwrap()
}

/// 构建右侧旋涡：圆环发射，切向涡旋 + 轻微径向吸引，形成星云环流。
fn build_vortex() -> ParticleSystem {
    let center = [340.0, 160.0];
    let config = ParticleConfig::default()
        .shape(EmitterShape::Ring {
            inner: 26.0,
            outer: 54.0,
        })
        .origin(center[0], center[1])
        .rate(95.0)
        .capacity(700)
        .lifetime(1.4, 2.4)
        .speed(12.0, 38.0)
        .direction(0.0, std::f32::consts::TAU)
        .size(7.0, 12.0)
        .size_curve(0.6, 1.15)
        .rotation(0.0, std::f32::consts::TAU)
        .spin(-2.5, 2.5)
        .color(
            ColorRamp::new([
                (0.0, [120, 240, 255, 220]),
                (0.45, [90, 150, 255, 235]),
                (0.8, [180, 90, 255, 165]),
                (1.0, [80, 60, 200, 0]),
            ])
            .unwrap(),
        )
        .force(Force::Vortex {
            center,
            strength: 620.0,
            radius: 140.0,
        })
        .force(Force::Radial {
            center,
            strength: -110.0,
            radius: 140.0,
        })
        .force(Force::Drag(0.85))
        .bounds(WorldBounds::new([12.0, 12.0], [468.0, 308.0], 0.4).unwrap())
        .seed(0x5EED_2026);
    ParticleSystem::new(config).unwrap()
}

/// 在绘制阶段驱动粒子系统的示例元素。
struct ParticleCanvas {
    state: Rc<RefCell<DemoState>>,
    style: StyleRefinement,
}

impl Element for ParticleCanvas {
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
        let now = Instant::now();
        if state.surface.is_none() {
            let (atlas, region) = build_atlas();
            let Some(surface) = ParticleSurface::new(CANVAS_WIDTH, CANVAS_HEIGHT, atlas, region)
            else {
                return;
            };
            state.backend = Some(surface.backend_name());
            state.surface = Some(surface);
            state.fountain = Some(build_fountain());
            state.vortex = Some(build_vortex());
            state.game =
                Some(GameLoop::new(GameLoopConfig::default().fixed_step(1.0 / 120.0)).unwrap());
            state.last = Some(now);
        }

        let dt = state
            .last
            .map(|last| (now - last).as_secs_f32())
            .unwrap_or(0.0);
        state.last = Some(now);

        // 主循环把真实帧时长量化为固定步长，仅用已完成的步长推进粒子模拟。
        let mut simulated = 0.0;
        if let Some(game) = state.game.as_mut() {
            let end = game.advance(dt, |time| simulated += time.fixed_step);
            let time = game.time();
            state.tick = time.tick;
            state.alpha = time.alpha;
            if matches!(end, LoopTick::Paused { .. }) {
                simulated = 0.0;
            }
        }

        let DemoState {
            surface,
            fountain,
            vortex,
            drawn,
            ..
        } = &mut *state;
        let (Some(surface), Some(fountain), Some(vortex)) =
            (surface.as_mut(), fountain.as_mut(), vortex.as_mut())
        else {
            return;
        };
        let camera = Camera2D::new(
            [CANVAS_WIDTH as f32 * 0.5, CANVAS_HEIGHT as f32 * 0.5],
            1.0,
            0.0,
        );
        let clip = ClipRect {
            x: 12,
            y: 12,
            width: CANVAS_WIDTH - 24,
            height: CANVAS_HEIGHT - 24,
        };
        match surface.paint_instanced_all(
            window,
            bounds,
            &mut [fountain, vortex],
            simulated,
            camera,
            Some(clip),
            Some(rgpui::Hsla::from(rgba(0x090e1eff))),
        ) {
            Ok(count) => *drawn = count,
            Err(err) => eprintln!("粒子呈现失败：{err}"),
        }
    }
}

impl IntoElement for ParticleCanvas {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Styled for ParticleCanvas {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

/// 示例视图：展示两组发射器、力场与生命周期渐变。
struct ParticleDemo {
    state: Rc<RefCell<DemoState>>,
}

impl Render for ParticleDemo {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();

        let (backend, drawn) = {
            let state = self.state.borrow();
            (state.backend.unwrap_or("core-instanced"), state.drawn)
        };
        let title: SharedString =
            format!("ParticleSystem 粒子系统 · {backend} · {drawn} particles").into();

        let mut content = v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_4()
            .p_6()
            .bg(rgb(0x070a16))
            .child(div().text_lg().text_color(rgb(0xf4f6ff)).child(title));

        content = content.child(
            ParticleCanvas {
                state: Rc::clone(&self.state),
                style: StyleRefinement::default(),
            }
            .w(px(CANVAS_WIDTH as f32))
            .h(px(CANVAS_HEIGHT as f32))
            .rounded(px(12.0))
            .overflow_hidden(),
        );

        let (tick, alpha) = {
            let state = self.state.borrow();
            (state.tick, state.alpha)
        };
        content.child(div().text_sm().text_color(rgb(0x9aa4bf)).child(format!(
            "GameLoop 固定步长 1/120s · tick {tick} · α {alpha:.2} → 重力/阻尼/涡旋/边界反弹 → 核心 GPU 实例化"
        )))
    }
}

/// 启动示例应用。
fn main() {
    rgpui_platform::application().run(|cx: &mut App| {
        rgpui::theme::init(cx);
        let bounds = Bounds::centered(None, size(px(600.0), px(500.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("rgpui-render · ParticleSystem 粒子系统".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| {
                cx.new(|_| ParticleDemo {
                    state: Rc::new(RefCell::new(DemoState::default())),
                })
            },
        )
        .unwrap();
        cx.activate(true);
    });
}
