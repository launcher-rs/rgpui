//! 粒子烟花展示：确定性固定步长主循环驱动自动烟花表演与鼠标点击烟花，
//! 粒子经 `ParticleSurface` 光栅化后合成到夜空背景，再交给 `EffectSurface`
//! 叠加 Bloom / ACES 色调映射 / 暗角；无法借出窗口 GPU 设备时回退为核心实例化路径。
//!
//! 操作：鼠标左键在画布任意位置放一朵烟花；P / 空格暂停；R 重开。
//!
//! 运行：
//!
//! ```text
//! cargo run -p rgpui-render --example fireworks
//! ```

#![cfg_attr(target_family = "wasm", no_main)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use rgpui::prelude::*;
use rgpui::{
    App, Bounds, Context, Element, ElementId, FocusHandle, GlobalElementId, Hsla,
    InspectorElementId, KeyDownEvent, KeyUpEvent, Keystroke, LayoutId, MouseButton, MouseDownEvent,
    Pixels, Render, SharedString, Style, StyleRefinement, Styled, Subscription, TitlebarOptions,
    Window, WindowBounds, WindowOptions, div, px, rgb, rgba, size, v_flex,
};
use rgpui_render::effects::{Effect, EffectSurface, ToneMapCurve};
use rgpui_render::{
    ActionId, ActionMap, Atlas, AtlasRegion, Camera2D, ClipRect, ColorRamp, DeterministicRng,
    EmitterShape, Force, GameLoop, GameLoopConfig, InputKey, LoopTick, ParticleConfig,
    ParticleSurface, ParticleSystem,
};

/// 离屏画布物理宽度（贴回窗口时按 2× 放大）。
const CANVAS_W: u32 = 400;
/// 离屏画布物理高度。
const CANVAS_H: u32 = 260;
/// 图集边长（单帧 24×24，四周 4px 留白防渗色）。
const ATLAS_SIZE: u32 = 32;
/// 粒子贴图区域边长。
const FRAME_SIZE: u32 = 24;
/// 固定模拟步长（与粒子系统内部步长一致）。
const FIXED_STEP: f32 = 1.0 / 120.0;
/// 同时在场的烟花朵数上限，超出时回收最早的一朵。
const MAX_BURSTS: usize = 10;

/// 暂停动作。
const PAUSE: ActionId = ActionId(1);
/// 重开动作。
const RESET: ActionId = ActionId(2);

/// 单套烟花配色：白热核心 → 主色 → 尾色 → 透明。
#[derive(Clone, Copy)]
struct BurstPalette {
    /// 刚爆开时的白热核心色。
    core: [u8; 4],
    /// 生命周期前段的主色。
    main: [u8; 4],
    /// 余烬阶段的尾色（最终淡出到全透明）。
    tail: [u8; 4],
}

impl BurstPalette {
    /// 构造按生命周期取样的颜色渐变。
    fn ramp(self) -> ColorRamp {
        ColorRamp::new([
            (0.0, self.core),
            (0.2, self.main),
            (0.62, self.tail),
            (1.0, [self.tail[0], self.tail[1], self.tail[2], 0]),
        ])
        .expect("烟花配色停止点有序且非空")
    }
}

/// 五套烟花配色。
const BURST_PALETTES: [BurstPalette; 5] = [
    // 金菊：暖金 → 橙红。
    BurstPalette {
        core: [255, 246, 214, 255],
        main: [255, 190, 70, 255],
        tail: [255, 96, 32, 255],
    },
    // 碧蓝：冰白 → 青蓝。
    BurstPalette {
        core: [232, 250, 255, 255],
        main: [86, 214, 255, 255],
        tail: [46, 102, 255, 255],
    },
    // 品红：粉白 → 紫罗兰。
    BurstPalette {
        core: [255, 235, 250, 255],
        main: [255, 110, 208, 255],
        tail: [150, 62, 255, 255],
    },
    // 翠绿：浅绿白 → 青绿。
    BurstPalette {
        core: [238, 255, 238, 255],
        main: [112, 255, 160, 255],
        tail: [22, 190, 170, 255],
    },
    // 珊瑚：暖白 → 橙粉。
    BurstPalette {
        core: [255, 244, 230, 255],
        main: [255, 138, 92, 255],
        tail: [224, 52, 120, 255],
    },
];

/// 烟花爆开样式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BurstStyle {
    /// 牡丹：宽速度带向四周均匀炸开，扩散后缓慢下坠。
    Peony,
    /// 圆环：速度带很窄，形成较规整的扩散光环。
    Ring,
    /// 垂柳：长寿命、低阻尼、较大重力，余烬向下垂落。
    Willow,
}

impl BurstStyle {
    /// 该样式的单朵发射粒子数。
    fn emit_count(self) -> usize {
        match self {
            Self::Peony => 170,
            Self::Ring => 140,
            Self::Willow => 150,
        }
    }

    /// 按样式序号轮换（0 牡丹、1 圆环、2 垂柳）。
    fn from_index(index: usize) -> Self {
        match index % 3 {
            0 => Self::Peony,
            1 => Self::Ring,
            _ => Self::Willow,
        }
    }
}

/// 按样式与配色构造一朵烟花的粒子配置（仅手动 `emit` 爆发，不连续发射）。
fn burst_config(origin: [f32; 2], palette: usize, style: BurstStyle, seed: u64) -> ParticleConfig {
    let (speed, lifetime, size, drag, gravity) = match style {
        BurstStyle::Peony => ((40.0, 185.0), (0.85, 1.65), (4.5, 9.0), 1.3, [0.0, 48.0]),
        BurstStyle::Ring => ((150.0, 162.0), (0.85, 1.4), (4.0, 7.5), 1.15, [0.0, 40.0]),
        BurstStyle::Willow => ((28.0, 122.0), (1.5, 2.6), (4.0, 8.0), 0.62, [0.0, 96.0]),
    };
    let shape = match style {
        BurstStyle::Ring => EmitterShape::Point,
        _ => EmitterShape::Disk { radius: 2.5 },
    };
    ParticleConfig::default()
        .shape(shape)
        .origin(origin[0], origin[1])
        .rate(0.0)
        .capacity(style.emit_count() * 2)
        .lifetime(lifetime.0, lifetime.1)
        .speed(speed.0, speed.1)
        .direction(0.0, std::f32::consts::TAU)
        .size(size.0, size.1)
        .size_curve(1.15, 0.16)
        .rotation(0.0, std::f32::consts::TAU)
        .spin(-2.4, 2.4)
        .color(BURST_PALETTES[palette % BURST_PALETTES.len()].ramp())
        .force(Force::Drag(drag))
        .force(Force::Gravity(gravity))
        .seed(seed)
}

/// 烟花表演状态机：固定步长主循环、输入动作映射与多组爆发粒子系统。
struct FireworksShow {
    /// 固定步长主循环与确定性随机源。
    game: GameLoop,
    /// 键鼠动作映射。
    actions: ActionMap,
    /// 当前在场的各朵烟花粒子系统。
    systems: Vec<ParticleSystem>,
    /// 下一次自动发射的固定步序号。
    next_launch_tick: u64,
    /// 已发射烟花总朵数。
    launched: u64,
    /// 配色轮换游标。
    palette_cursor: usize,
    /// 样式轮换游标。
    style_cursor: usize,
    /// 待处理的鼠标点击位置（画布逻辑坐标）。
    pending_bursts: Vec<[f32; 2]>,
    /// 最近一个固定步结束后的存活粒子数。
    particles: usize,
}

impl FireworksShow {
    /// 创建初始表演：初始化主循环与按键映射。
    fn new() -> Self {
        let game = GameLoop::new(
            GameLoopConfig::default()
                .fixed_step(FIXED_STEP)
                .seed(0xF17E_2026),
        )
        .expect("固定步长配置合法");
        let mut actions = ActionMap::new();
        actions.bind(PAUSE, [key("p"), key("space")]);
        actions.bind(RESET, [key("r")]);
        Self {
            game,
            actions,
            systems: Vec::new(),
            next_launch_tick: 24,
            launched: 0,
            palette_cursor: 0,
            style_cursor: 0,
            pending_bursts: Vec::new(),
            particles: 0,
        }
    }

    /// 记录一次手动点击：下一固定步在指定画布位置放一朵烟花。
    fn request_burst(&mut self, origin: [f32; 2]) {
        self.pending_bursts.push(origin);
    }

    /// 重置主循环、随机源、按键状态与全部在场烟花。
    fn reset(&mut self) {
        self.game.reset();
        self.actions.clear();
        self.systems.clear();
        self.next_launch_tick = 24;
        self.launched = 0;
        self.palette_cursor = 0;
        self.style_cursor = 0;
        self.pending_bursts.clear();
        self.particles = 0;
    }

    /// 推入一帧真实时长并消费输入边沿。
    ///
    /// 与 `breakout` 一致：暂停/重开属于帧级控制，必须在 `push_frame` 之前处理，
    /// 否则暂停后主循环不再产生固定步，无法用 P / R 恢复或重开。
    fn step(&mut self, frame_dt: f32) -> LoopTick {
        if self.actions.just_pressed(PAUSE) {
            if self.game.is_paused() {
                self.game.resume();
            } else {
                self.game.pause();
            }
        }
        if self.actions.just_pressed(RESET) {
            self.reset();
            self.actions.step();
            return LoopTick::Render {
                alpha: self.game.time().alpha,
                dropped: 0.0,
            };
        }
        self.game.push_frame(frame_dt);
        let end = loop {
            match self.game.step() {
                LoopTick::FixedUpdate { .. } => self.fixed_update(),
                other => break other,
            }
        };
        self.actions.step();
        end
    }

    /// 单个固定步：处理点击与自动表演，推进并回收在场烟花。
    fn fixed_update(&mut self) {
        let dt = self.game.config().fixed_step;
        let clicks = std::mem::take(&mut self.pending_bursts);
        for origin in clicks {
            self.spawn_burst(origin);
        }

        let tick = self.game.time().tick;
        if tick >= self.next_launch_tick {
            let wait = 42 + self.game.rng().next_u64() % 46;
            let x = self.game.rng().range(54.0, CANVAS_W as f32 - 54.0);
            let y = self.game.rng().range(44.0, CANVAS_H as f32 * 0.52);
            self.next_launch_tick = tick + wait;
            self.spawn_burst([x, y]);
        }

        for system in &mut self.systems {
            system.step(dt);
        }
        self.systems.retain(|system| !system.is_empty());
        self.particles = self.systems.iter().map(ParticleSystem::len).sum();
    }

    /// 在指定位置生成一朵烟花：按游标轮换样式与配色，用主循环随机源派生独立种子。
    fn spawn_burst(&mut self, origin: [f32; 2]) {
        if self.systems.len() >= MAX_BURSTS {
            self.systems.remove(0);
        }
        let style = BurstStyle::from_index(self.style_cursor);
        self.style_cursor = self.style_cursor.wrapping_add(1);
        // 垂柳固定用金菊配色，呈现经典的"金柳垂落"。
        let palette = if matches!(style, BurstStyle::Willow) {
            0
        } else {
            self.palette_cursor % BURST_PALETTES.len()
        };
        self.palette_cursor = self.palette_cursor.wrapping_add(1);
        let seed = self.game.rng().next_u64() ^ self.launched.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let config = burst_config(origin, palette, style, seed);
        let Ok(mut system) = ParticleSystem::new(config) else {
            return;
        };
        if system.emit(style.emit_count()) == 0 {
            return;
        }
        self.systems.push(system);
        self.launched = self.launched.wrapping_add(1);
    }
}

/// 从核心按键串构造输入源。
fn key(name: &str) -> InputKey {
    InputKey::key(Keystroke::parse(name).unwrap())
}

/// 程序化生成 32×32 柔边光点图集（中心亮、边缘平滑衰减到透明）。
fn build_atlas() -> (Atlas, AtlasRegion) {
    let mut pixels = vec![0u8; (ATLAS_SIZE * ATLAS_SIZE * 4) as usize];
    let half = FRAME_SIZE as f32 * 0.5;
    let pad = (ATLAS_SIZE - FRAME_SIZE) / 2;
    for y in 0..FRAME_SIZE {
        for x in 0..FRAME_SIZE {
            let dx = x as f32 + 0.5 - half;
            let dy = y as f32 + 0.5 - half;
            let dist = (dx * dx + dy * dy).sqrt() / half;
            let falloff = (1.0 - dist).clamp(0.0, 1.0);
            let alpha = falloff.powf(2.4);
            let core = falloff.powf(6.0);
            let value = (215.0 + core * 40.0).clamp(0.0, 255.0) as u8;
            let idx = ((y + pad) * ATLAS_SIZE + (x + pad)) as usize * 4;
            pixels[idx..idx + 4].copy_from_slice(&[value, value, value, (alpha * 255.0) as u8]);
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
        .with_region("spark", region)
        .unwrap();
    (atlas, region)
}

/// 预渲染夜空背景：深蓝到靛紫的竖直渐变 + 确定性星点。
fn build_backdrop() -> Vec<u8> {
    let width = CANVAS_W as usize;
    let height = CANVAS_H as usize;
    let mut pixels = vec![0u8; width * height * 4];
    for y in 0..height {
        let v = y as f32 / (height.saturating_sub(1)).max(1) as f32;
        let r = 9.0 + 10.0 * v;
        let g = 14.0 + 12.0 * v;
        let b = 34.0 + 26.0 * v;
        for x in 0..width {
            let idx = (y * width + x) * 4;
            pixels[idx] = r as u8;
            pixels[idx + 1] = g as u8;
            pixels[idx + 2] = b as u8;
            pixels[idx + 3] = 255;
        }
    }
    let mut rng = DeterministicRng::new(0x57A2_5EED);
    for _ in 0..120 {
        let x = (rng.range(0.0, width as f32) as usize).min(width - 1);
        let y = (rng.range(0.0, height as f32) as usize).min(height - 1);
        let brightness = rng.range(70.0, 250.0);
        let idx = (y * width + x) * 4;
        pixels[idx] = (pixels[idx] as f32 + brightness * 0.85).min(255.0) as u8;
        pixels[idx + 1] = (pixels[idx + 1] as f32 + brightness * 0.9).min(255.0) as u8;
        pixels[idx + 2] = (pixels[idx + 2] as f32 + brightness).min(255.0) as u8;
    }
    pixels
}

/// 把预乘 Alpha 的粒子帧合成到不透明夜空背景上（输出为不透明 RGBA8）。
fn composite_over(backdrop: &[u8], frame: &[u8], out: &mut Vec<u8>) {
    out.resize(backdrop.len(), 0);
    for ((dst, bg), px) in out
        .chunks_exact_mut(4)
        .zip(backdrop.chunks_exact(4))
        .zip(frame.chunks_exact(4))
    {
        let alpha = px[3] as f32 / 255.0;
        let inv = 1.0 - alpha;
        dst[0] = (px[0] as f32 + bg[0] as f32 * inv)
            .round()
            .clamp(0.0, 255.0) as u8;
        dst[1] = (px[1] as f32 + bg[1] as f32 * inv)
            .round()
            .clamp(0.0, 255.0) as u8;
        dst[2] = (px[2] as f32 + bg[2] as f32 * inv)
            .round()
            .clamp(0.0, 255.0) as u8;
        dst[3] = 255;
    }
}

/// 视图与绘制元素共享的状态（只在窗口 UI 线程访问）。
#[derive(Default)]
struct DemoState {
    /// 烟花表演逻辑。
    show: Option<FireworksShow>,
    /// 粒子呈现面（负责合批与光栅化/实例化）。
    particle_surface: Option<ParticleSurface>,
    /// 借到窗口设备时的离屏后处理面。
    effect_surface: Option<EffectSurface>,
    /// 预渲染夜空背景。
    backdrop: Vec<u8>,
    /// 合成的待后处理帧，跨帧复用。
    source: Vec<u8>,
    /// 上一帧时间。
    last: Option<Instant>,
    /// 画布在窗口中的逻辑矩形，用于鼠标坐标换算。
    canvas_bounds: Option<Bounds<Pixels>>,
    /// 最近一帧绘制的粒子数。
    drawn: usize,
    /// 呈现后端名称。
    backend: Option<&'static str>,
}

/// 自定义画布元素：推进烟花模拟并呈现粒子与后处理。
struct FireworksCanvas {
    /// 共享状态。
    state: Rc<RefCell<DemoState>>,
    /// 样式。
    style: StyleRefinement,
}

impl FireworksCanvas {
    /// 推进一步模拟并按可用后端呈现一帧。
    fn paint_frame(&mut self, window: &mut Window, bounds: Bounds<Pixels>) {
        let now = Instant::now();
        let mut state = self.state.borrow_mut();
        state.canvas_bounds = Some(bounds);

        if state.show.is_none() {
            let (atlas, region) = build_atlas();
            let Some(surface) = ParticleSurface::new(CANVAS_W, CANVAS_H, atlas, region) else {
                return;
            };
            state.backdrop = build_backdrop();
            state.source = state.backdrop.clone();
            state.particle_surface = Some(surface);
            state.show = Some(FireworksShow::new());
            match EffectSurface::from_window(window, CANVAS_W, CANVAS_H) {
                Some(effect) => {
                    state.backend = Some(effect.backend_name().unwrap_or("rtt"));
                    state.effect_surface = Some(effect);
                }
                None => {
                    state.backend = Some("core-instanced");
                }
            }
            state.last = Some(now);
        }

        let dt = state
            .last
            .map(|last| (now - last).as_secs_f32())
            .unwrap_or(0.0);
        state.last = Some(now);

        let DemoState {
            show,
            particle_surface,
            effect_surface,
            backdrop,
            source,
            drawn,
            ..
        } = &mut *state;
        let (Some(show), Some(particle_surface)) = (show.as_mut(), particle_surface.as_mut())
        else {
            return;
        };
        show.step(dt);
        // 粒子已在固定步内推进；绘制阶段传 0.0，只做合批与光栅化/实例化。
        let particles = show.particles;
        let mut systems: Vec<&mut ParticleSystem> = show.systems.iter_mut().collect();
        let camera = Camera2D::new([CANVAS_W as f32 * 0.5, CANVAS_H as f32 * 0.5], 1.0, 0.0);
        let clip = ClipRect {
            x: 0,
            y: 0,
            width: CANVAS_W,
            height: CANVAS_H,
        };

        if let Some(effect) = effect_surface.as_mut() {
            if let Err(err) = particle_surface.render_buffer_all(
                &mut systems,
                0.0,
                camera,
                Some(clip),
                [0, 0, 0, 0],
            ) {
                eprintln!("烟花粒子光栅化失败：{err}");
                return;
            }
            composite_over(backdrop, particle_surface.frame_rgba(), source);
            let effects = [
                Effect::Bloom {
                    threshold: 0.32,
                    intensity: 0.95,
                    radius: 6.0,
                },
                Effect::ToneMap {
                    exposure: 1.18,
                    curve: ToneMapCurve::Aces,
                },
                Effect::Vignette { strength: 0.28 },
            ];
            if let Err(err) = effect.render(window, bounds, source, &effects) {
                eprintln!("烟花后处理呈现失败：{err}");
            }
            *drawn = particles;
        } else {
            // 无借设备能力（macOS / Web / TUI 等）：直接走核心 GPU 实例化路径。
            let background = Hsla::from(rgba(0x060916ff));
            match particle_surface.paint_instanced_all(
                window,
                bounds,
                &mut systems,
                0.0,
                camera,
                Some(clip),
                Some(background),
            ) {
                Ok(count) => *drawn = count,
                Err(err) => eprintln!("烟花绘制失败：{err}"),
            }
        }
    }
}

impl Element for FireworksCanvas {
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
        window.request_animation_frame();
        self.paint_frame(window, bounds);
    }
}

impl IntoElement for FireworksCanvas {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Styled for FireworksCanvas {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

/// 示例视图：展示烟花表演、后端与操作提示。
struct FireworksDemo {
    /// 共享状态。
    state: Rc<RefCell<DemoState>>,
    /// 键盘焦点句柄。
    focus: FocusHandle,
    /// 保持窗口激活观察者订阅存活。
    _activation: Subscription,
}

impl FireworksDemo {
    /// 把核心按键事件转为动作按下/释放。
    fn on_key(&mut self, keystroke: Keystroke, pressed: bool) {
        let mut state = self.state.borrow_mut();
        let Some(show) = state.show.as_mut() else {
            return;
        };
        let key = InputKey::key(keystroke);
        if pressed {
            show.actions.press(key);
        } else {
            show.actions.release(key);
        }
    }

    /// 把窗口坐标换算为画布局部坐标并钳制到画布范围内。
    fn canvas_point(&self, x: f32, y: f32) -> Option<[f32; 2]> {
        let bounds = self.state.borrow().canvas_bounds?;
        let width = bounds.size.width.as_f32();
        let height = bounds.size.height.as_f32();
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        let cx = ((x - bounds.origin.x.as_f32()) * (CANVAS_W as f32 / width))
            .clamp(0.0, CANVAS_W as f32);
        let cy = ((y - bounds.origin.y.as_f32()) * (CANVAS_H as f32 / height))
            .clamp(0.0, CANVAS_H as f32);
        Some([cx, cy])
    }
}

impl Render for FireworksDemo {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();

        let (backend, bursts, particles, launched, tick, paused) = {
            let state = self.state.borrow();
            let (bursts, particles, launched, tick, paused) = match state.show.as_ref() {
                Some(show) => (
                    show.systems.len(),
                    show.particles,
                    show.launched,
                    show.game.time().tick,
                    show.game.is_paused(),
                ),
                None => (0, 0, 0, 0, false),
            };
            (
                state.backend.unwrap_or("探测中"),
                bursts,
                particles,
                launched,
                tick,
                paused,
            )
        };
        let status = if paused { "已暂停" } else { "运行中" };
        let title: SharedString =
            format!("粒子烟花 · {backend} · {bursts} 朵 · {particles} particles").into();

        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .p_5()
            .bg(rgb(0x05070f))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {
                this.on_key(event.keystroke.clone(), true);
                cx.stop_propagation();
            }))
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, _window, cx| {
                this.on_key(event.keystroke.clone(), false);
                cx.stop_propagation();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    if let Some(origin) =
                        this.canvas_point(event.position.x.as_f32(), event.position.y.as_f32())
                    {
                        if let Some(show) = this.state.borrow_mut().show.as_mut() {
                            show.request_burst(origin);
                        }
                    }
                }),
            )
            .child(div().text_lg().text_color(rgb(0xf4f6ff)).child(title))
            .child(
                FireworksCanvas {
                    state: Rc::clone(&self.state),
                    style: StyleRefinement::default(),
                }
                .w(px(CANVAS_W as f32 * 2.0))
                .h(px(CANVAS_H as f32 * 2.0))
                .rounded(px(12.0))
                .overflow_hidden(),
            )
            .child(div().text_sm().text_color(rgb(0x9aa4bf)).child(format!(
                "{status} · 已发射 {launched} 朵 · tick {tick} · GameLoop 固定步长 1/120s"
            )))
            .child(div().text_xs().text_color(rgb(0x6f7b9e)).child(
                "鼠标左键：在指针处放烟花 · P / 空格：暂停 · R：重开 · 失焦自动暂停 · 粒子 → RTT Bloom / ACES / 暗角",
            ))
    }
}

/// 启动示例应用。
fn main() {
    rgpui_platform::application().run(|cx: &mut App| {
        rgpui::theme::init(cx);
        let bounds = Bounds::centered(None, size(px(880.0), px(660.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("rgpui-render · 粒子烟花".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| {
                cx.new(|cx| {
                    let focus = cx.focus_handle();
                    window.focus(&focus, cx);
                    let state = Rc::new(RefCell::new(DemoState::default()));
                    let _activation = cx.observe_window_activation(window, {
                        let state = Rc::clone(&state);
                        move |_this, window, _cx| {
                            let focused = window.is_window_active();
                            let mut state = state.borrow_mut();
                            if let Some(show) = state.show.as_mut() {
                                show.game.set_focused(focused);
                                if !focused {
                                    // 失焦时清空按键状态，避免恢复后粘键。
                                    show.actions.clear();
                                }
                            }
                        }
                    });
                    FireworksDemo {
                        state,
                        focus,
                        _activation,
                    }
                })
            },
        )
        .unwrap();
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 对所有存活粒子的位置做位精确校验和，用于比较两次模拟是否逐 bit 一致。
    fn motion_checksum(show: &FireworksShow) -> u64 {
        let mut acc = 0u64;
        for system in &show.systems {
            for particle in system.particles() {
                let x = particle.position[0].to_bits() as u64;
                let y = (particle.position[1].to_bits() as u64).rotate_left(21);
                acc = acc.rotate_left(5) ^ x ^ y;
            }
        }
        acc
    }

    /// 驱动同一段自动表演 + 点击 + 暂停/恢复序列，返回可比较快照。
    fn run_show(frames: usize) -> (u64, u64, usize, usize, u64) {
        let mut show = FireworksShow::new();
        for frame in 0..frames {
            match frame {
                5 => show.request_burst([180.0, 92.0]),
                15 => show.request_burst([260.0, 70.0]),
                40 => show.actions.press(key("p")),
                43 => show.actions.release(key("p")),
                70 => show.actions.press(key("p")),
                73 => show.actions.release(key("p")),
                _ => {}
            }
            show.step(1.0 / 60.0);
        }
        (
            show.game.time().tick,
            show.launched,
            show.systems.len(),
            show.particles,
            motion_checksum(&show),
        )
    }

    #[test]
    fn same_input_sequence_produces_identical_show() {
        assert_eq!(run_show(150), run_show(150));
    }

    #[test]
    fn auto_show_launches_bursts_periodically() {
        let mut show = FireworksShow::new();
        for _ in 0..180 {
            show.step(1.0 / 60.0);
        }
        assert!(
            show.launched >= 3,
            "自动表演应持续发射烟花：{}",
            show.launched
        );
        assert!(show.particles > 0, "场上应仍有存活烟花粒子");
    }

    #[test]
    fn click_burst_emits_at_pointer_and_expires() {
        let mut show = FireworksShow::new();
        show.request_burst([200.0, 120.0]);
        show.step(1.0 / 60.0);
        assert_eq!(show.launched, 1);
        assert!(show.particles > 0, "点击后应立刻爆开粒子");
        let nearest = show
            .systems
            .iter()
            .flat_map(ParticleSystem::particles)
            .map(|p| (p.position[0] - 200.0).hypot(p.position[1] - 120.0))
            .fold(f32::MAX, f32::min);
        assert!(
            nearest < 18.0,
            "点击位置附近应出现粒子，实际最近距离 {nearest}"
        );

        // 关闭自动表演，等待全部粒子寿命结束后系统应被回收。
        show.next_launch_tick = u64::MAX;
        for _ in 0..260 {
            show.step(1.0 / 60.0);
        }
        assert!(show.systems.is_empty(), "粒子全部死亡后应回收粒子系统");
        assert_eq!(show.particles, 0);
    }

    #[test]
    fn pause_freezes_and_reset_clears_show() {
        let mut show = FireworksShow::new();
        show.request_burst([120.0, 80.0]);
        for _ in 0..30 {
            show.step(1.0 / 60.0);
        }
        assert!(show.game.time().tick > 0);

        show.actions.press(key("p"));
        show.step(1.0 / 60.0);
        show.actions.release(key("p"));
        assert!(show.game.is_paused());
        let tick = show.game.time().tick;
        let before = (
            show.launched,
            show.systems.len(),
            show.particles,
            motion_checksum(&show),
        );
        for _ in 0..10 {
            show.step(1.0 / 60.0);
        }
        assert_eq!(show.game.time().tick, tick, "暂停期间固定步不再推进");
        assert_eq!(
            (
                show.launched,
                show.systems.len(),
                show.particles,
                motion_checksum(&show),
            ),
            before,
            "暂停期间烟花状态保持不变"
        );

        show.actions.press(key("r"));
        show.step(1.0 / 60.0);
        assert!(!show.game.is_paused());
        assert_eq!(show.game.time().tick, 0);
        assert!(show.systems.is_empty());
        assert_eq!(show.launched, 0);
        assert_eq!(show.particles, 0);
    }

    #[test]
    fn composite_over_blends_premultiplied_particles_onto_backdrop() {
        let backdrop = vec![10, 20, 30, 255, 10, 20, 30, 255];
        let frame = vec![0, 0, 0, 0, 128, 64, 32, 128];
        let mut out = Vec::new();
        composite_over(&backdrop, &frame, &mut out);
        assert_eq!(out.len(), backdrop.len());
        assert_eq!(&out[0..4], &[10, 20, 30, 255]);
        // 半透明预乘粒子覆盖背景：premult + bg × (1 − alpha)，实测 128/255 权重。
        assert_eq!(&out[4..8], &[133, 74, 47, 255]);
    }
}
