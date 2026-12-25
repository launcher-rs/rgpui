//! 刚体动力学演示：双点接触流形、堆叠稳定性与确定性冲量解算。
//!
//! 把 `play::dynamics` 的 `DynamicsWorld` 与固定步长主循环、动作映射及核心 GPU
//! 实例化精灵批串成可交互场景：平放的箱子通过双点接触保持不倾倒，圆盘会滚动，
//! 倾斜箱子落地后自动放平。HUD 实时显示接触点数 / 流形数，可直接验证双点接触。
//!
//! 同时接入 `DebugHud`（实时 FPS / P95 / sim 耗时 / draw call 与帧时间迷你曲线）与
//! `ReplayDebugger`（录制键盘输入并逐帧回放 / 单步 / 跳转，重放相同事件序列可复现
//! 逐 bit 一致的物理世界）。
//!
//! 操作：左键在点击处投放刚体；空格在顶部投放一摞箱子；←/→ 或 A/D 施加水平推力；
//! P 暂停；R 重开；T 开始/结束录制并切入回放；逗号暂停回放、句点单步、[/] 跳转 10 帧。
//!
//! 运行：
//!
//! ```text
//! cargo run -p rgpui-render --example dynamics_demo
//! ```

#![cfg_attr(target_family = "wasm", no_main)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use rgpui::prelude::*;
use rgpui::{
    App, Bounds, Context, Element, ElementId, FocusHandle, GlobalElementId, InspectorElementId,
    KeyDownEvent, KeyUpEvent, Keystroke, LayoutId, MouseButton, MouseDownEvent, Pixels, Render,
    SharedString, Style, StyleRefinement, Styled, TitlebarOptions, Window, WindowBounds,
    WindowOptions, div, px, rgb, rgba, size,
};
use rgpui_render::{
    ActionId, ActionMap, Atlas, AtlasRegion, Camera2D, ClipRect, DebugHud, DynamicsOutcome,
    DynamicsWorld, GameLoop, GameLoopConfig, HudConfig, InputEvent, InputKey, LoopTick,
    ReplayDebugger, ReplayState, RigidBody, RigidBodyId, Shape, Sprite, SpriteBatch,
    TelemetryConfig, paint_batch,
};

/// 画布逻辑宽（世界坐标与像素 1:1）。
const CANVAS_W: u32 = 480;
/// 画布逻辑高。
const CANVAS_H: u32 = 340;
/// 图集宽（三个 24×24 区域 + 4px 留白）。
const ATLAS_W: u32 = 96;
/// 图集高。
const ATLAS_H: u32 = 32;
/// 纯白方块区域（矩形刚体与静态墙）。
const SOLID: AtlasRegion = AtlasRegion {
    x: 4,
    y: 4,
    width: 24,
    height: 24,
};
/// 纯白圆盘区域（圆形刚体）。
const DISC: AtlasRegion = AtlasRegion {
    x: 36,
    y: 4,
    width: 24,
    height: 24,
};
/// 柔光圆区域（高亮与接触点提示）。
const GLOW: AtlasRegion = AtlasRegion {
    x: 68,
    y: 4,
    width: 24,
    height: 24,
};
/// 地面顶面 y。
const GROUND_Y: f32 = 318.0;

/// 左推力动作。
const LEFT: ActionId = ActionId(1);
/// 右推力动作。
const RIGHT: ActionId = ActionId(2);
/// 投放一摞箱子动作。
const DROP_STACK: ActionId = ActionId(3);
/// 暂停动作。
const PAUSE: ActionId = ActionId(4);
/// 重开动作。
const RESET: ActionId = ActionId(5);
/// 切换录制 / 回放动作。
const TOGGLE_REPLAY: ActionId = ActionId(6);
/// 回放单步动作。
const REPLAY_STEP: ActionId = ActionId(7);
/// 回放暂停 / 继续动作。
const REPLAY_PAUSE: ActionId = ActionId(8);
/// 回放后退 10 帧。
const REPLAY_BACK: ActionId = ActionId(9);
/// 回放前进 10 帧。
const REPLAY_FWD: ActionId = ActionId(10);

/// 刚体外观：颜色与形状类型。
#[derive(Clone, Copy, Debug)]
struct BodyStyle {
    /// 着色（RGBA8）。
    tint: [u8; 4],
    /// 是否为圆形刚体。
    disc: bool,
}

/// 刚体演示世界：固定步长主循环、动作映射与刚体动力学世界。
struct DynamicsDemoWorld {
    /// 固定步长主循环与确定性随机源。
    game: GameLoop,
    /// 键鼠统一动作映射。
    actions: ActionMap,
    /// 刚体动力学世界。
    physics: DynamicsWorld,
    /// 动态刚体 ID 与外观（静态地面/墙不在此列）。
    bodies: Vec<(RigidBodyId, BodyStyle)>,
    /// 复用的精灵批。
    batch: SpriteBatch,
    /// 最近一步的接触统计。
    outcome: DynamicsOutcome,
    /// 投放计数，用于交替生成方块与圆盘。
    spawned: usize,
    /// 待投放的点击位置（帧级输入，在固定步中消费）。
    pending_click: Option<[f32; 2]>,
    /// 性能 HUD（帧遥测 + 迷你曲线）。
    hud: DebugHud,
    /// 确定性输入回放调试器。
    replay: ReplayDebugger,
}

impl DynamicsDemoWorld {
    /// 构建初始场景：静态容器 + 堆叠箱子 + 倾斜箱子 + 圆盘。
    fn new() -> Self {
        let game = GameLoop::new(
            GameLoopConfig::default()
                .fixed_step(1.0 / 120.0)
                .seed(0xD202_6126),
        )
        .unwrap();
        let mut actions = ActionMap::new();
        actions.bind(LEFT, [key("left"), key("a")]);
        actions.bind(RIGHT, [key("right"), key("d")]);
        actions.bind(DROP_STACK, [key("space")]);
        actions.bind(PAUSE, [key("p")]);
        actions.bind(RESET, [key("r")]);
        actions.bind(TOGGLE_REPLAY, [key("t")]);
        actions.bind(REPLAY_STEP, [key(".")]);
        actions.bind(REPLAY_PAUSE, [key(",")]);
        actions.bind(REPLAY_BACK, [key("[")]);
        actions.bind(REPLAY_FWD, [key("]")]);

        let mut physics = DynamicsWorld::new();
        physics.gravity = [0.0, 980.0];
        physics.bounds = Some([0.0, 0.0, CANVAS_W as f32, CANVAS_H as f32]);
        // 静态地面与左右墙。
        physics.insert(
            RigidBody::new(
                Shape::aabb([0.0, 0.0], [CANVAS_W as f32 * 0.5 - 10.0, 10.0]),
                0.0,
            )
            .with_position([CANVAS_W as f32 * 0.5, GROUND_Y + 10.0])
            .with_restitution(0.0)
            .with_friction(0.9),
        );
        physics.insert(
            RigidBody::new(Shape::aabb([0.0, 0.0], [6.0, CANVAS_H as f32 * 0.5]), 0.0)
                .with_position([6.0, CANVAS_H as f32 * 0.5])
                .with_restitution(0.0)
                .with_friction(0.6),
        );
        physics.insert(
            RigidBody::new(Shape::aabb([0.0, 0.0], [6.0, CANVAS_H as f32 * 0.5]), 0.0)
                .with_position([CANVAS_W as f32 - 6.0, CANVAS_H as f32 * 0.5])
                .with_restitution(0.0)
                .with_friction(0.6),
        );

        let mut world = Self {
            game,
            actions,
            physics,
            bodies: Vec::new(),
            batch: SpriteBatch::new(CANVAS_W, CANVAS_H),
            outcome: DynamicsOutcome::default(),
            spawned: 0,
            pending_click: None,
            hud: DebugHud::new(
                HudConfig::default().history(60),
                TelemetryConfig::default().window(60),
            ),
            replay: ReplayDebugger::new(),
        };
        // 左侧三层堆叠：展示双点接触支撑下的稳定堆叠。
        for i in 0..3 {
            let y = GROUND_Y - 11.0 - i as f32 * 22.0;
            world.spawn_box([110.0, y], [18.0, 10.0], 0.0, [96, 200, 255, 255]);
        }
        // 中间倾斜箱子：落地后靠双点接触逐渐放平。
        world.spawn_box([240.0, 80.0], [22.0, 12.0], 0.22, [255, 184, 96, 255]);
        // 横放长木条：偏心冲击下不轻易翻倒。
        world.spawn_box([360.0, 110.0], [34.0, 7.0], 0.0, [176, 140, 255, 255]);
        // 圆盘：展示库仑摩擦与滚动。
        world.spawn_disc([300.0, 40.0], 11.0, [110, 245, 190, 255]);
        world.spawn_disc([390.0, 60.0], 9.0, [255, 130, 180, 255]);
        world
    }

    /// 投放矩形刚体。
    fn spawn_box(&mut self, position: [f32; 2], half_extents: [f32; 2], angle: f32, tint: [u8; 4]) {
        let body = RigidBody::new(Shape::aabb([0.0, 0.0], half_extents), 1.0)
            .with_position(position)
            .with_angle(angle)
            .with_restitution(0.05)
            .with_friction(0.7)
            .with_damping(0.15, 0.25);
        let id = self.physics.insert(body);
        self.bodies.push((id, BodyStyle { tint, disc: false }));
    }

    /// 投放圆盘刚体。
    fn spawn_disc(&mut self, position: [f32; 2], radius: f32, tint: [u8; 4]) {
        let body = RigidBody::new(Shape::circle([0.0, 0.0], radius), 1.0)
            .with_position(position)
            .with_restitution(0.35)
            .with_friction(0.65)
            .with_damping(0.1, 0.15);
        let id = self.physics.insert(body);
        self.bodies.push((id, BodyStyle { tint, disc: true }));
    }

    /// 按投放序号交替生成方块/圆盘并赋予确定性配色。
    fn spawn_from_click(&mut self, position: [f32; 2]) {
        let palette = [
            [96, 210, 255, 255],
            [255, 190, 100, 255],
            [175, 145, 255, 255],
            [120, 240, 185, 255],
            [255, 135, 185, 255],
        ];
        let tint = palette[self.spawned % palette.len()];
        let jitter = self.game.rng().range(-18.0, 18.0);
        let pos = [
            position[0].clamp(30.0, CANVAS_W as f32 - 30.0),
            position[1].clamp(20.0, GROUND_Y - 20.0),
        ];
        if self.spawned.is_multiple_of(2) {
            self.spawn_box(pos, [14.0, 10.0], jitter * 0.004, tint);
        } else {
            self.spawn_disc(pos, 10.0, tint);
        }
        self.spawned += 1;
    }

    /// 在顶部投放一摞箱子。
    fn drop_stack(&mut self) {
        let base_x = 120.0 + (self.spawned % 4) as f32 * 70.0;
        for i in 0..3 {
            self.spawn_box(
                [base_x + i as f32 * 4.0, 24.0 + i as f32 * 26.0],
                [16.0, 11.0],
                0.0,
                [96, 210, 255, 255],
            );
            self.spawned += 1;
        }
    }

    /// 重开场景。
    fn reset(&mut self) {
        *self = Self::new();
    }

    /// 注入键盘输入并在录制状态下按固定步序号记入回放序列。
    fn record_key(&mut self, key: InputKey, pressed: bool) {
        if self.replay.state() == ReplayState::Recording {
            let tick = self.game.time().tick;
            let kind = if pressed {
                InputEvent::press(tick, key.clone())
            } else {
                InputEvent::release(tick, key.clone())
            };
            self.replay.record(kind);
        }
        if pressed {
            self.actions.press(key);
        } else {
            self.actions.release(key);
        }
    }

    /// 用指定事件序列从初始场景重启（保留 HUD 配置）。
    fn restart_with_replay(&mut self, events: Vec<InputEvent>) {
        let hud = self.hud.clone();
        *self = Self::new();
        self.hud = hud;
        self.hud.reset();
        self.replay = if events.is_empty() {
            ReplayDebugger::new()
        } else {
            ReplayDebugger::from_events(events)
        };
    }

    /// 跳转回放并确定性重建物理世界：从初始状态逐帧重放至目标步。
    fn seek_replay(&mut self, target: u64) {
        let events = self.replay.events().to_vec();
        let hud = self.hud.clone();
        *self = Self::new();
        self.hud = hud;
        self.hud.reset();
        self.replay = ReplayDebugger::from_events(events);
        let target = target.min(self.replay.end_tick().saturating_sub(1));
        // 与实时循环一致的节奏：1/120s 固定步 + 每两个固定步（1/60s 帧）推进动作边沿。
        for tick in 0..target {
            self.replay.apply_tick(&mut self.actions, tick);
            self.fixed_update();
            if tick % 2 == 1 {
                self.actions.step();
            }
        }
        self.replay.seek(&mut self.actions, target);
    }

    /// 推入一帧真实时长并按固定步长推进模拟。
    fn step(&mut self, frame_dt: f32) -> LoopTick {
        let sim_start = Instant::now();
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
        if self.actions.just_pressed(TOGGLE_REPLAY) {
            if self.replay.state() == ReplayState::Recording {
                let events = self.replay.finish_recording();
                self.restart_with_replay(events);
                return LoopTick::Render {
                    alpha: 0.0,
                    dropped: 0.0,
                };
            }
            self.reset();
            return LoopTick::Render {
                alpha: 0.0,
                dropped: 0.0,
            };
        }
        if self.actions.just_pressed(REPLAY_PAUSE) && self.replay.state() != ReplayState::Recording
        {
            let state = self.replay.state();
            let actions = &mut self.actions;
            if state == ReplayState::Playing {
                self.replay.pause();
            } else {
                self.replay.play(actions);
            }
        }
        if self.actions.just_pressed(REPLAY_STEP) && self.replay.state() != ReplayState::Recording {
            self.replay.pause();
            let tick = self.replay.tick();
            self.replay.apply_tick(&mut self.actions, tick);
            self.fixed_update();
            self.actions.step();
            return LoopTick::Render {
                alpha: 0.0,
                dropped: 0.0,
            };
        }
        if self.actions.just_pressed(REPLAY_BACK) && self.replay.state() != ReplayState::Recording {
            let tick = self.replay.tick().saturating_sub(10);
            self.seek_replay(tick);
            return LoopTick::Render {
                alpha: 0.0,
                dropped: 0.0,
            };
        }
        if self.actions.just_pressed(REPLAY_FWD) && self.replay.state() != ReplayState::Recording {
            let tick = self.replay.tick() + 10;
            self.seek_replay(tick);
            return LoopTick::Render {
                alpha: 0.0,
                dropped: 0.0,
            };
        }

        let replaying = self.replay.state() != ReplayState::Recording;
        let speed = if replaying {
            self.replay.speed() as f32
        } else {
            1.0
        };
        self.game.push_frame(frame_dt * speed);
        let mut dropped = 0.0;
        let end = loop {
            match self.game.step() {
                LoopTick::FixedUpdate { tick, .. } => {
                    if replaying {
                        self.replay.apply_tick(&mut self.actions, tick - 1);
                    }
                    self.fixed_update();
                }
                LoopTick::Render { dropped: d, .. } => {
                    dropped = d;
                    break LoopTick::Render {
                        alpha: 0.0,
                        dropped: d,
                    };
                }
                other @ (LoopTick::Paused { .. } | LoopTick::Throttled { .. }) => break other,
            }
        };
        self.actions.step();
        let sim_ms = sim_start.elapsed().as_secs_f32() * 1000.0;
        self.hud.record(
            frame_dt * speed,
            sim_ms,
            1,
            self.batch.len() as u32,
            dropped,
        );
        end
    }

    /// 单个固定步的确定性刚体模拟。
    fn fixed_update(&mut self) {
        let dt = self.game.config().fixed_step;
        if let Some(pos) = self.pending_click.take() {
            self.spawn_from_click(pos);
        }
        if self.actions.just_pressed(DROP_STACK) {
            self.drop_stack();
        }
        // 水平推力：直接给动态刚体施加速度增量，由摩擦系数决定最终加速度。
        let axis = self.actions.axis(LEFT, RIGHT);
        if axis != 0.0 {
            for (id, _) in &self.bodies {
                if let Some(body) = self.physics.get_mut(*id) {
                    body.velocity[0] += axis * 900.0 * dt;
                }
            }
        }
        self.outcome = self.physics.step(dt);
    }

    /// 把静态容器与全部动态刚体烘焙为精灵批。
    fn build_batch(&mut self) {
        self.batch.clear();
        let wall = [48, 66, 104, 255];
        self.batch.push(
            Sprite::new(SOLID)
                .position(CANVAS_W as f32 * 0.5, GROUND_Y + 10.0)
                .size(CANVAS_W as f32 - 20.0, 20.0)
                .tint(wall)
                .z(0.0),
        );
        self.batch.push(
            Sprite::new(SOLID)
                .position(6.0, CANVAS_H as f32 * 0.5)
                .size(12.0, CANVAS_H as f32)
                .tint(wall)
                .z(0.0),
        );
        self.batch.push(
            Sprite::new(SOLID)
                .position(CANVAS_W as f32 - 6.0, CANVAS_H as f32 * 0.5)
                .size(12.0, CANVAS_H as f32)
                .tint(wall)
                .z(0.0),
        );
        for (id, style) in &self.bodies {
            let Some(body) = self.physics.get(*id) else {
                continue;
            };
            let (w, h) = match body.shape {
                Shape::Aabb { half_extents, .. } | Shape::Obb { half_extents, .. } => {
                    (half_extents[0] * 2.0, half_extents[1] * 2.0)
                }
                Shape::Circle { radius, .. } => (radius * 2.0, radius * 2.0),
            };
            let region = if style.disc { DISC } else { SOLID };
            // 圆形光晕，便于观察角速度。
            if style.disc {
                self.batch.push(
                    Sprite::new(GLOW)
                        .position(body.position[0], body.position[1])
                        .size(w + 6.0, h + 6.0)
                        .tint([style.tint[0], style.tint[1], style.tint[2], 70])
                        .z(0.5),
                );
            }
            self.batch.push(
                Sprite::new(region)
                    .position(body.position[0], body.position[1])
                    .size(w, h)
                    .rotation(body.angle)
                    .tint(style.tint)
                    .z(1.0),
            );
        }
    }
}

/// 从核心按键串构造输入源。
fn key(name: &str) -> InputKey {
    InputKey::key(Keystroke::parse(name).unwrap())
}

/// 程序化图集：纯白方块、纯白圆盘与柔光圆（24×24，四周 4px 留白防渗色）。
fn build_atlas() -> Atlas {
    let mut pixels = vec![0u8; (ATLAS_W * ATLAS_H * 4) as usize];
    for y in 0..24 {
        for x in 0..24 {
            let dx = x as f32 + 0.5 - 12.0;
            let dy = y as f32 + 0.5 - 12.0;
            let d = dx.hypot(dy);
            let solid_idx = (((y + 4) * ATLAS_W + (x + 4)) * 4) as usize;
            pixels[solid_idx..solid_idx + 4].copy_from_slice(&[255, 255, 255, 255]);
            let disc_alpha = if d <= 11.5 { 255 } else { 0 };
            let disc_idx = (((y + 4) * ATLAS_W + (x + 36)) * 4) as usize;
            pixels[disc_idx..disc_idx + 4].copy_from_slice(&[255, 255, 255, disc_alpha]);
            let glow = (1.0 - d / 12.0).clamp(0.0, 1.0).powf(1.6);
            let glow_idx = (((y + 4) * ATLAS_W + (x + 68)) * 4) as usize;
            pixels[glow_idx..glow_idx + 4].copy_from_slice(&[255, 255, 255, (glow * 255.0) as u8]);
        }
    }
    Atlas::from_rgba(ATLAS_W, ATLAS_H, pixels)
        .unwrap()
        .with_region("solid", SOLID)
        .unwrap()
        .with_region("disc", DISC)
        .unwrap()
        .with_region("glow", GLOW)
        .unwrap()
}

/// 视图与画布元素共享的窗口线程状态。
#[derive(Default)]
struct DemoState {
    /// 程序化图集。
    atlas: Option<Atlas>,
    /// 刚体演示世界。
    world: Option<DynamicsDemoWorld>,
    /// 画布在窗口中的逻辑矩形，用于鼠标坐标换算。
    canvas_bounds: Option<Bounds<Pixels>>,
    /// 上一帧时间。
    last: Option<Instant>,
    /// 最近一帧绘制的四边形数。
    drawn: usize,
}

/// 自定义画布元素：推进模拟并提交核心 GPU 实例化精灵批。
struct DynamicsCanvas {
    /// 共享状态。
    state: Rc<RefCell<DemoState>>,
    /// 样式。
    style: StyleRefinement,
}

impl DynamicsCanvas {
    /// 推进一帧并绘制刚体场景。
    fn paint_frame(&mut self, window: &mut Window, bounds: Bounds<Pixels>) {
        let now = Instant::now();
        let mut state = self.state.borrow_mut();
        if state.atlas.is_none() {
            state.atlas = Some(build_atlas());
            state.world = Some(DynamicsDemoWorld::new());
        }
        state.canvas_bounds = Some(bounds);
        let dt = state
            .last
            .map(|last| (now - last).as_secs_f32())
            .unwrap_or(0.0);
        state.last = Some(now);
        let DemoState {
            atlas: Some(atlas),
            world: Some(world),
            ..
        } = &mut *state
        else {
            return;
        };
        world.step(dt);
        world.build_batch();
        let camera = Camera2D::new([CANVAS_W as f32 * 0.5, CANVAS_H as f32 * 0.5], 1.0, 0.0);
        let clip = ClipRect {
            x: 0,
            y: 0,
            width: CANVAS_W,
            height: CANVAS_H,
        };
        match paint_batch(
            window,
            bounds,
            atlas,
            &world.batch,
            camera,
            Some(clip),
            Some(rgpui::Hsla::from(rgba(0x080d1cff))),
        ) {
            Ok(count) => state.drawn = count,
            Err(err) => eprintln!("刚体绘制失败：{err}"),
        }
    }
}

impl IntoElement for DynamicsCanvas {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Styled for DynamicsCanvas {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl Element for DynamicsCanvas {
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

/// 示例视图：连接键鼠事件并展示刚体数、接触点与流形计数。
struct DynamicsDemo {
    /// 共享状态。
    state: Rc<RefCell<DemoState>>,
    /// 键盘焦点句柄。
    focus: FocusHandle,
}

impl DynamicsDemo {
    /// 把核心按键事件转为动作按下/释放。
    fn on_key(&mut self, key: InputKey, pressed: bool) {
        if let Some(world) = self.state.borrow_mut().world.as_mut() {
            world.record_key(key, pressed);
        }
    }

    /// 把窗口坐标换算为游戏画布局部坐标。
    fn canvas_point(&self, x: f32, y: f32) -> Option<[f32; 2]> {
        let bounds = self.state.borrow().canvas_bounds?;
        let width = bounds.size.width.as_f32();
        let height = bounds.size.height.as_f32();
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        Some([
            (x - bounds.origin.x.as_f32()) * (CANVAS_W as f32 / width),
            (y - bounds.origin.y.as_f32()) * (CANVAS_H as f32 / height),
        ])
    }
}

impl Render for DynamicsDemo {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();
        let (drawn, paused, hud_lines) = {
            let state = self.state.borrow();
            match state.world.as_ref() {
                Some(world) => {
                    let replay = world.replay.state();
                    let tick = if replay == ReplayState::Recording {
                        world.game.time().tick
                    } else {
                        world.replay.tick()
                    };
                    let replay_text = match replay {
                        ReplayState::Recording => "录制中".to_owned(),
                        ReplayState::Playing => "回放中".to_owned(),
                        ReplayState::Paused => "回放暂停（可单步）".to_owned(),
                        ReplayState::Finished => "回放结束".to_owned(),
                    };
                    let extra = vec![format!(
                        "刚体 {} · 接触点 {} · 流形 {} · tick {tick} · {replay_text} · 事件 {}",
                        world.bodies.len(),
                        world.outcome.contacts,
                        world.outcome.manifolds,
                        world.replay.event_count()
                    )];
                    (state.drawn, world.game.is_paused(), world.hud.lines(&extra))
                }
                None => (0, false, Vec::new()),
            }
        };
        let title: SharedString =
            format!("Dynamics 刚体力学 · 双点接触流形 · {drawn} quads").into();
        let status = if paused { "已暂停" } else { "运行中" };
        let mut hud_column = div().gap_1();
        for line in hud_lines {
            hud_column = hud_column.child(div().text_xs().text_color(rgb(0x9aa4bf)).child(line));
        }

        div()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .p_5()
            .bg(rgb(0x070a16))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {
                this.on_key(InputKey::key(event.keystroke.clone()), true);
                cx.stop_propagation();
            }))
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, _window, cx| {
                this.on_key(InputKey::key(event.keystroke.clone()), false);
                cx.stop_propagation();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    if let Some(pos) =
                        this.canvas_point(event.position.x.as_f32(), event.position.y.as_f32())
                    {
                        if let Some(world) = this.state.borrow_mut().world.as_mut() {
                            world.pending_click = Some(pos);
                        }
                    }
                }),
            )
            .child(div().text_lg().text_color(rgb(0xf4f6ff)).child(title))
            .child(
                DynamicsCanvas {
                    state: Rc::clone(&self.state),
                    style: StyleRefinement::default(),
                }
                .w(px(CANVAS_W as f32))
                .h(px(CANVAS_H as f32))
                .rounded(px(12.0))
                .overflow_hidden(),
            )
            .child(hud_column)
            .child(div().text_xs().text_color(rgb(0x6f7b9e)).child(format!(
                "{status} · 左键：投放刚体 · 空格：投一摞箱子 · ←/→：推力 · P：暂停 · R：重开"
            )))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0x6f7b9e))
                    .child("T：结束录制并回放 · ,：暂停回放 · .：单步 · [/]：跳转 10 帧"),
            )
    }
}

fn main() {
    rgpui_platform::application().run(|cx: &mut App| {
        rgpui::theme::init(cx);
        let bounds = Bounds::centered(None, size(px(600.0), px(560.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("rgpui-render · 刚体动力学".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| {
                cx.new(|cx| {
                    let focus = cx.focus_handle();
                    window.focus(&focus, cx);
                    DynamicsDemo {
                        state: Rc::new(RefCell::new(DemoState::default())),
                        focus,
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

    /// 驱动固定输入序列并返回可比较的世界快照。
    fn simulate(frames: usize) -> (usize, usize, usize, Vec<[f32; 2]>) {
        let mut world = DynamicsDemoWorld::new();
        world.pending_click = Some([220.0, 60.0]);
        for frame in 0..frames {
            if frame == 3 {
                world.actions.press(key("space"));
            } else if frame == 5 {
                world.actions.release(key("space"));
            }
            if frame > 20 && frame < 60 {
                world.actions.press(key("right"));
            } else if frame == 60 {
                world.actions.release(key("right"));
            }
            world.step(1.0 / 60.0);
        }
        let positions = world
            .bodies
            .iter()
            .filter_map(|(id, _)| world.physics.get(*id).map(|b| b.position))
            .collect();
        (
            world.bodies.len(),
            world.outcome.contacts,
            world.outcome.manifolds,
            positions,
        )
    }

    #[test]
    fn same_input_sequence_produces_identical_world() {
        assert_eq!(simulate(180), simulate(180));
    }

    #[test]
    fn two_point_contacts_appear_for_resting_boxes() {
        let mut world = DynamicsDemoWorld::new();
        for _ in 0..120 {
            world.step(1.0 / 60.0);
        }
        assert!(
            world.outcome.manifolds >= 3,
            "堆叠箱子与地面应形成多个接触流形"
        );
        assert!(
            world.outcome.contacts > world.outcome.manifolds,
            "面接触应产生双点流形，接触点数多于流形数"
        );
    }

    #[test]
    fn pause_freezes_and_reset_restores_scene() {
        let mut world = DynamicsDemoWorld::new();
        let initial = world.bodies.len();
        world.actions.press(key("p"));
        world.step(1.0 / 60.0);
        world.actions.release(key("p"));
        assert!(world.game.is_paused());
        let tick = world.game.time().tick;
        for _ in 0..10 {
            world.step(1.0 / 60.0);
        }
        assert_eq!(world.game.time().tick, tick);
        world.actions.press(key("r"));
        world.step(1.0 / 60.0);
        assert!(!world.game.is_paused());
        assert_eq!(world.game.time().tick, 0);
        assert_eq!(world.bodies.len(), initial);
    }

    /// 录制按键输入后回放，物理世界与 HUD 采样逐 bit 一致。
    #[test]
    fn replay_debugger_reproduces_recorded_world() {
        let mut live = DynamicsDemoWorld::new();
        for frame in 0..90 {
            if frame == 2 {
                live.record_key(key("space"), true);
            } else if frame == 4 {
                live.record_key(key("space"), false);
            }
            if frame == 20 {
                live.record_key(key("right"), true);
            } else if frame == 45 {
                live.record_key(key("right"), false);
            }
            live.step(1.0 / 60.0);
        }
        let events = live.replay.finish_recording();
        assert!(!events.is_empty());
        let expected: Vec<[f32; 2]> = live
            .bodies
            .iter()
            .filter_map(|(id, _)| live.physics.get(*id).map(|b| b.position))
            .collect();
        let expected_drawn = live.hud.stats();

        let mut replay = DynamicsDemoWorld::new();
        replay.restart_with_replay(events);
        assert_eq!(replay.replay.state(), ReplayState::Playing);
        // 两个固定步 / 60fps 帧；回放按 same dt 推进，逐帧比较刚体位置。
        for _ in 0..90 {
            replay.step(1.0 / 60.0);
        }
        let actual: Vec<[f32; 2]> = replay
            .bodies
            .iter()
            .filter_map(|(id, _)| replay.physics.get(*id).map(|b| b.position))
            .collect();
        assert_eq!(actual, expected);
        assert_eq!(replay.hud.stats().samples, expected_drawn.samples);
        assert_eq!(replay.outcome, live.outcome);
    }
}
