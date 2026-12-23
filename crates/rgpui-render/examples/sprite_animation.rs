//! 帧动画状态机与九宫格演示：把 `GameLoop` 固定步长、`ActionMap` 输入、
//! `AnimationController` 状态机、`NineSlice` 面板与核心 GPU 实例化精灵批串成闭环。
//!
//! 操作：←/→ 或 A/D 移动；空格跳跃；P 暂停；R 重开。
//!
//! 运行：
//!
//! ```text
//! cargo run -p rgpui-render --example sprite_animation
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
    ActionId, ActionMap, AnimationController, AnimationFrame, AnimationId, AnimationMachine,
    AnimationState, Atlas, AtlasRegion, Camera2D, ClipRect, ControllerEffect, GameLoop,
    GameLoopConfig, InputKey, LoopMode, LoopTick, NineSlice, Sprite, SpriteBatch, Transition,
    TransitionTrigger, TriggerId, paint_batch,
};

/// 画布逻辑宽（世界坐标与像素 1:1）。
const CANVAS_W: u32 = 480;
/// 画布逻辑高。
const CANVAS_H: u32 = 320;
/// 图集宽。
const ATLAS_W: u32 = 256;
/// 图集高。
const ATLAS_H: u32 = 128;
/// 角色帧边长。
const FRAME_SIZE: u32 = 32;
/// 角色帧间距与留白。
const FRAME_STEP: u32 = 36;
/// 地面 y 坐标（角色脚底）。
const GROUND_Y: f32 = 264.0;
/// 角色水平速度（像素/秒）。
const MOVE_SPEED: f32 = 130.0;
/// 起跳初速度（像素/秒）。
const JUMP_SPEED: f32 = 340.0;
/// 重力加速度（像素/秒²）。
const GRAVITY: f32 = 980.0;

/// 纯白区域（地面与阴影）。
const SOLID: AtlasRegion = AtlasRegion {
    x: 216,
    y: 4,
    width: 16,
    height: 16,
};
/// 柔光圆区域（尘土与脚底光晕）。
const GLOW: AtlasRegion = AtlasRegion {
    x: 216,
    y: 24,
    width: 16,
    height: 16,
};
/// 九宫格面板源区域。
const PANEL: AtlasRegion = AtlasRegion {
    x: 160,
    y: 4,
    width: 48,
    height: 48,
};

/// 左移动作。
const LEFT: ActionId = ActionId(1);
/// 右移动作。
const RIGHT: ActionId = ActionId(2);
/// 跳跃动作。
const JUMP: ActionId = ActionId(3);
/// 暂停动作。
const PAUSE: ActionId = ActionId(4);
/// 重开动作。
const RESET: ActionId = ActionId(5);

/// 待机状态。
const ST_IDLE: AnimationId = AnimationId(0);
/// 奔跑状态。
const ST_RUN: AnimationId = AnimationId(1);
/// 跳跃状态。
const ST_JUMP: AnimationId = AnimationId(2);
/// 脚步事件（落地尘土的触发点）。
const FOOTSTEP: TriggerId = TriggerId(0);

/// 脚底尘土实例。
#[derive(Clone, Copy, Debug, PartialEq)]
struct Dust {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    life: f32,
    max_life: f32,
}

/// 解析核心按键名（测试与绑定共用）。
fn key(name: &str) -> Keystroke {
    Keystroke::parse(name).unwrap()
}

/// 写入一个 32×32 角色帧：头盔、身体、摆臂与迈腿随帧变化。
fn paint_character_frame(pixels: &mut [u8], origin_x: u32, origin_y: u32, kind: u8, step: u32) {
    // 帧局部坐标 (lx, ly) 写入 RGBA8。
    let mut put = |lx: u32, ly: u32, rgba: [u8; 4]| {
        if lx >= FRAME_SIZE || ly >= FRAME_SIZE {
            return;
        }
        let idx = (((origin_y + ly) * ATLAS_W + origin_x + lx) as usize) * 4;
        pixels[idx..idx + 4].copy_from_slice(&rgba);
    };
    let (leg_l, leg_r, arm_l, arm_r, body_dy) = match kind {
        // 待机：轻微呼吸。
        0 => (0, 0, 0, 0, step as i32 % 2),
        // 奔跑：四肢交替摆动。
        1 => match step % 4 {
            0 => (-3, 3, 2, -2, 0),
            1 => (0, 0, 0, 0, 1),
            2 => (3, -3, -2, 2, 0),
            _ => (0, 0, 0, 0, 1),
        },
        // 跳跃：收腿、张臂。
        _ => (-2, 2, -4, -4, 0),
    };
    let body_dy = body_dy as u32;
    // 头盔（青色）与面罩（浅色）。
    for ly in 5..16 {
        for lx in 9..23 {
            let dx = (lx as i32 - 16).abs();
            let dy = (ly as i32 - 11).abs();
            if dx * dx + dy * dy <= 36 {
                put(lx, ly + body_dy, [64, 214, 232, 255]);
            }
        }
    }
    for ly in 10..14 {
        for lx in 12..20 {
            put(lx, ly + body_dy, [226, 248, 255, 255]);
        }
    }
    // 躯干（紫色）。
    for ly in 16..24 {
        for lx in 12..20 {
            put(lx, ly + body_dy, [138, 92, 246, 255]);
        }
    }
    // 腰带高光。
    for lx in 12..20 {
        put(lx, 23 + body_dy, [255, 196, 92, 255]);
    }
    // 手臂。
    for i in 0..6 {
        let ly = 17 + i + arm_l;
        put(10, ly.max(0) as u32 + body_dy, [116, 74, 214, 255]);
        let ly = 17 + i + arm_r;
        put(21, ly.max(0) as u32 + body_dy, [116, 74, 214, 255]);
    }
    // 双腿。
    for i in 0..7 {
        let ly = 24 + i + leg_l;
        put(13, ly.max(0) as u32 + body_dy, [58, 66, 120, 255]);
        let ly = 24 + i + leg_r;
        put(18, ly.max(0) as u32 + body_dy, [58, 66, 120, 255]);
    }
}

/// 构造共享图集：8 个角色帧 + 九宫格面板 + 纯白/柔光区域。
fn build_atlas() -> Atlas {
    let mut pixels = vec![0u8; (ATLAS_W * ATLAS_H * 4) as usize];
    // 九宫格面板按源区域局部坐标填充边框、内高光与深色中心；角色帧保持透明底。
    for y in 0..PANEL.height {
        for x in 0..PANEL.width {
            let border = x < 8 || y < 8 || x >= PANEL.width - 8 || y >= PANEL.height - 8;
            let inner = x == 8 || y == 8 || x == PANEL.width - 9 || y == PANEL.height - 9;
            let color = if border {
                [92, 122, 224, 240]
            } else if inner {
                [150, 184, 255, 180]
            } else {
                [20, 27, 56, 225]
            };
            let idx = (((PANEL.y + y) * ATLAS_W + PANEL.x + x) as usize) * 4;
            pixels[idx..idx + 4].copy_from_slice(&color);
        }
    }
    // 纯白与柔光圆区域。
    for y in 0..16 {
        for x in 0..16 {
            let idx = (((4 + y) * ATLAS_W + 216 + x) as usize) * 4;
            pixels[idx..idx + 4].copy_from_slice(&[255, 255, 255, 255]);
            let dx = x as f32 - 7.5;
            let dy = y as f32 - 7.5;
            let a = (1.0 - (dx * dx + dy * dy) / 64.0).clamp(0.0, 1.0);
            let glow = (((24 + y) * ATLAS_W + 216 + x) as usize) * 4;
            pixels[glow..glow + 4].copy_from_slice(&[255, 255, 255, (a * 255.0) as u8]);
        }
    }
    // 8 个角色帧：行 0 为待机/奔跑，行 1 为奔跑/跳跃。
    let kinds = [0, 0, 1, 1, 1, 1, 2, 2];
    for i in 0..8usize {
        let col = (i % 4) as u32;
        let row = (i / 4) as u32;
        paint_character_frame(
            &mut pixels,
            4 + col * FRAME_STEP,
            4 + row * FRAME_STEP,
            kinds[i],
            i as u32,
        );
    }
    let mut atlas = Atlas::from_rgba(ATLAS_W, ATLAS_H, pixels).unwrap();
    for i in 0..8 {
        let col = (i % 4) as u32;
        let row = (i / 4) as u32;
        atlas = atlas
            .with_region(
                format!("frame_{i}"),
                AtlasRegion {
                    x: 4 + col * FRAME_STEP,
                    y: 4 + row * FRAME_STEP,
                    width: FRAME_SIZE,
                    height: FRAME_SIZE,
                },
            )
            .unwrap();
    }
    atlas.with_region("panel", PANEL).unwrap()
}

/// 构建帧动画状态机：idle / run / jump 及事件与自动转移。
fn build_machine() -> AnimationMachine {
    let mut machine = AnimationMachine::new();
    let footstep = machine.register_trigger("footstep");
    assert_eq!(footstep, FOOTSTEP);
    let idle = machine.add_state(
        AnimationState::new(
            "idle",
            vec![AnimationFrame::new(0, 0.28), AnimationFrame::new(1, 0.28)],
        )
        .loop_mode(LoopMode::Repeat),
    );
    let run = machine.add_state(
        AnimationState::new(
            "run",
            vec![
                AnimationFrame::new(2, 0.10),
                AnimationFrame::new(3, 0.10),
                AnimationFrame::new(4, 0.10),
                AnimationFrame::new(5, 0.10),
            ],
        )
        .loop_mode(LoopMode::Repeat)
        .event(3, footstep),
    );
    let jump = machine.add_state(
        AnimationState::new(
            "jump",
            vec![AnimationFrame::new(6, 0.16), AnimationFrame::new(7, 0.16)],
        )
        .loop_mode(LoopMode::Once),
    );
    machine.add_transition(Transition {
        from: jump,
        to: idle,
        trigger: TransitionTrigger::Complete,
    });
    machine.set_initial(idle);
    assert_eq!(idle, ST_IDLE);
    assert_eq!(run, ST_RUN);
    assert_eq!(jump, ST_JUMP);
    machine
}

/// 帧动画演示世界：固定步长驱动角色位移、跳跃、状态机与尘土。
struct AnimationWorld {
    game: GameLoop,
    actions: ActionMap,
    machine: AnimationMachine,
    controller: AnimationController,
    frame_regions: Vec<AtlasRegion>,
    x: f32,
    y: f32,
    vy: f32,
    facing: f32,
    dust: Vec<Dust>,
    footstep_events: u32,
    jumps: u32,
}

impl AnimationWorld {
    /// 创建初始世界（角色位于画布中央地面）。
    fn new() -> Self {
        let machine = build_machine();
        let controller = AnimationController::new(&machine);
        let mut actions = ActionMap::new();
        actions.bind(LEFT, [InputKey::key(key("left")), InputKey::key(key("a"))]);
        actions.bind(
            RIGHT,
            [InputKey::key(key("right")), InputKey::key(key("d"))],
        );
        actions.bind(JUMP, [InputKey::key(key("space"))]);
        actions.bind(PAUSE, [InputKey::key(key("p"))]);
        actions.bind(RESET, [InputKey::key(key("r"))]);
        let frame_regions = (0..8)
            .map(|i| AtlasRegion {
                x: 4 + (i % 4) as u32 * FRAME_STEP,
                y: 4 + (i / 4) as u32 * FRAME_STEP,
                width: FRAME_SIZE,
                height: FRAME_SIZE,
            })
            .collect();
        Self {
            game: GameLoop::new(GameLoopConfig::default().fixed_step(1.0 / 120.0)).unwrap(),
            actions,
            machine,
            controller,
            frame_regions,
            x: CANVAS_W as f32 * 0.5,
            y: GROUND_Y,
            vy: 0.0,
            facing: 1.0,
            dust: Vec::new(),
            footstep_events: 0,
            jumps: 0,
        }
    }

    /// 重开：恢复位置、状态机与统计，但不清除按键绑定。
    fn reset(&mut self) {
        self.game.reset();
        self.actions.clear();
        self.controller.play(&self.machine, ST_IDLE, |_| {});
        self.x = CANVAS_W as f32 * 0.5;
        self.y = GROUND_Y;
        self.vy = 0.0;
        self.facing = 1.0;
        self.dust.clear();
        self.footstep_events = 0;
        self.jumps = 0;
    }

    /// 推入一帧真实时长：帧级处理暂停/重开，再按固定步推进模拟。
    fn step(&mut self, frame_dt: f32) {
        if self.actions.just_pressed(PAUSE) {
            if self.game.is_paused() {
                self.game.resume();
            } else {
                self.game.pause();
                self.actions.clear();
            }
        }
        if self.actions.just_pressed(RESET) {
            self.reset();
            self.actions.step();
            return;
        }
        self.game.push_frame(frame_dt);
        while let LoopTick::FixedUpdate { .. } = self.game.step() {
            self.fixed_update();
            self.actions.step();
        }
    }

    /// 单个固定步：输入 → 物理 → 状态机 → 事件效果。
    fn fixed_update(&mut self) {
        let dt = self.game.config().fixed_step;
        let axis = self.actions.axis(LEFT, RIGHT);
        let on_ground = self.y >= GROUND_Y - 0.01;
        if axis != 0.0 {
            self.facing = axis.signum();
            self.x = (self.x + axis * MOVE_SPEED * dt).clamp(32.0, CANVAS_W as f32 - 32.0);
        }
        if on_ground && self.actions.just_pressed(JUMP) {
            self.vy = -JUMP_SPEED;
            self.controller.play(&self.machine, ST_JUMP, |_| {});
            self.jumps += 1;
        }
        self.vy += GRAVITY * dt;
        self.y += self.vy * dt;
        let landed = self.y >= GROUND_Y && self.vy > 0.0;
        if self.y >= GROUND_Y {
            self.y = GROUND_Y;
            self.vy = 0.0;
        }
        if landed {
            self.spawn_dust(4, 0.6);
        }

        let airborne = self.y < GROUND_Y - 0.01 || self.vy < 0.0;
        let desired = if airborne {
            None
        } else if axis != 0.0 {
            Some(ST_RUN)
        } else {
            Some(ST_IDLE)
        };
        if let Some(target) = desired {
            if self.controller.state() != target {
                self.controller.play(&self.machine, target, |_| {});
            }
        }
        let mut effects = Vec::new();
        self.controller
            .step(dt, &self.machine, |effect| effects.push(effect));
        for effect in effects {
            if let ControllerEffect::Event { trigger } = effect {
                if trigger == FOOTSTEP {
                    self.footstep_events += 1;
                    self.spawn_dust(2, 0.45);
                }
            }
        }
        self.dust.retain_mut(|d| {
            d.life -= dt;
            d.x += d.vx * dt;
            d.y += d.vy * dt;
            d.vy += 120.0 * dt;
            d.life > 0.0
        });
    }

    /// 在脚底生成若干尘土颗粒。
    fn spawn_dust(&mut self, count: usize, speed: f32) {
        for i in 0..count {
            let spread = (i as f32 - (count as f32 - 1.0) * 0.5) * 0.6;
            self.dust.push(Dust {
                x: self.x + spread * 8.0,
                y: GROUND_Y - 3.0,
                vx: spread * 28.0 * speed,
                vy: -18.0 * speed,
                life: 0.32,
                max_life: 0.32,
            });
        }
    }

    /// 展开当前帧的所有精灵：九宫格面板、地面、尘土、阴影与角色。
    fn build_batch(&self, atlas: &Atlas) -> SpriteBatch {
        let mut batch = SpriteBatch::new(CANVAS_W, CANVAS_H);
        let panel = NineSlice::new(atlas.region("panel").unwrap(), 8, 8, 8, 8).unwrap();
        batch.extend(
            panel
                .sprites(
                    12.0,
                    12.0,
                    CANVAS_W as f32 - 24.0,
                    CANVAS_H as f32 - 24.0,
                    0.0,
                    [255; 4],
                )
                .unwrap(),
        );
        batch.push(
            Sprite::new(SOLID)
                .position(CANVAS_W as f32 * 0.5, GROUND_Y + 4.0)
                .size(CANVAS_W as f32 - 44.0, 3.0)
                .tint([72, 216, 206, 255])
                .z(1.0),
        );
        let height = (GROUND_Y - self.y).max(0.0);
        let shadow_alpha = (190.0 - height * 0.5).clamp(50.0, 190.0) as u8;
        batch.push(
            Sprite::new(GLOW)
                .position(self.x, GROUND_Y + 2.0)
                .size(30.0 - height * 0.04, 6.0)
                .tint([6, 10, 24, shadow_alpha])
                .z(1.5),
        );
        for d in &self.dust {
            let alpha = (d.life / d.max_life * 180.0) as u8;
            batch.push(
                Sprite::new(GLOW)
                    .position(d.x, d.y)
                    .size(8.0, 8.0)
                    .tint([180, 232, 255, alpha])
                    .z(2.0),
            );
        }
        if let Some(mut sprite) = self.controller.sprite_from_regions(
            &self.machine,
            &self.frame_regions,
            [self.x, self.y - 24.0],
            3.0,
        ) {
            sprite = sprite.size(48.0, 48.0);
            sprite.flip_x = self.facing < 0.0;
            batch.push(sprite);
        }
        batch
    }

    /// 当前状态名（HUD 显示）。
    fn state_name(&self) -> &'static str {
        match self.controller.state() {
            ST_IDLE => "idle",
            ST_RUN => "run",
            ST_JUMP => "jump",
            _ => "?",
        }
    }
}

/// 共享状态，供画布元素与视图读取。
#[derive(Default)]
struct DemoState {
    atlas: Option<Atlas>,
    world: Option<AnimationWorld>,
    last: Option<Instant>,
    drawn: usize,
}

/// 承载核心 GPU 实例化绘制的自定义元素。
struct AnimCanvas {
    state: Rc<RefCell<DemoState>>,
    style: StyleRefinement,
}

impl AnimCanvas {
    /// 在元素绘制阶段推进世界并提交精灵批。
    fn paint_frame(&mut self, window: &mut Window, bounds: Bounds<Pixels>) {
        let now = Instant::now();
        let mut state = self.state.borrow_mut();
        if state.atlas.is_none() {
            state.atlas = Some(build_atlas());
            state.world = Some(AnimationWorld::new());
        }
        let dt = state
            .last
            .map(|last| (now - last).as_secs_f32())
            .unwrap_or(0.0);
        state.last = Some(now);
        let DemoState { atlas, world, .. } = &mut *state;
        let (Some(atlas), Some(world)) = (atlas.as_ref(), world.as_mut()) else {
            return;
        };
        world.step(dt);
        let batch = world.build_batch(atlas);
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
            &batch,
            camera,
            Some(clip),
            Some(rgpui::Hsla::from(rgba(0x070a16ff))),
        ) {
            Ok(count) => state.drawn = count,
            Err(err) => eprintln!("帧动画绘制失败：{err}"),
        }
    }
}

impl IntoElement for AnimCanvas {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Styled for AnimCanvas {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl Element for AnimCanvas {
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

/// 示例视图：连接键盘事件并展示动画状态、帧与事件统计。
struct SpriteAnimationDemo {
    state: Rc<RefCell<DemoState>>,
    focus: FocusHandle,
}

impl SpriteAnimationDemo {
    /// 把核心按键事件转为动作按下/释放。
    fn on_key(&mut self, key: InputKey, pressed: bool) {
        if let Some(world) = self.state.borrow_mut().world.as_mut() {
            if pressed {
                world.actions.press(key);
            } else {
                world.actions.release(key);
            }
        }
    }
}

impl Render for SpriteAnimationDemo {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();
        let (state_name, frame, events, jumps, tick, drawn) = {
            let state = self.state.borrow();
            match state.world.as_ref() {
                Some(world) => (
                    world.state_name(),
                    world.controller.frame(),
                    world.footstep_events,
                    world.jumps,
                    world.game.time().tick,
                    state.drawn,
                ),
                None => ("idle", 0, 0, 0, 0, 0),
            }
        };
        let title: SharedString = format!("帧动画状态机 · {state_name} · {drawn} quads").into();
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
                cx.listener(|this, _event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                }),
            )
            .child(div().text_lg().text_color(rgb(0xf4f6ff)).child(title))
            .child(
                AnimCanvas {
                    state: Rc::clone(&self.state),
                    style: StyleRefinement::default(),
                }
                .w(px(CANVAS_W as f32))
                .h(px(CANVAS_H as f32))
                .rounded(px(12.0))
                .overflow_hidden(),
            )
            .child(div().text_sm().text_color(rgb(0x9aa4bf)).child(format!(
                "状态 {state_name} · 帧 {frame} · 脚步事件 {events} · 跳跃 {jumps} · tick {tick}"
            )))
            .child(div().text_xs().text_color(rgb(0x6f7b9e)).child(
                "←/→ 或 A/D：移动 · 空格：跳跃 · P：暂停 · R：重开（九宫格面板 + 帧事件尘土）",
            ))
    }
}

fn main() {
    rgpui_platform::application().run(|cx: &mut App| {
        rgpui::theme::init(cx);
        let bounds = Bounds::centered(None, size(px(600.0), px(500.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("rgpui-render · 帧动画与九宫格".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| {
                cx.new(|cx| {
                    let focus = cx.focus_handle();
                    window.focus(&focus, cx);
                    SpriteAnimationDemo {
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
    fn simulate(frames: usize) -> (AnimationId, usize, u32, u32, f32, f32, u64) {
        let mut world = AnimationWorld::new();
        for frame in 0..frames {
            if frame > 10 && frame < 80 {
                world.actions.press(InputKey::key(key("right")));
            } else if frame == 80 {
                world.actions.release(InputKey::key(key("right")));
            }
            if frame == 40 {
                world.actions.press(InputKey::key(key("space")));
            } else if frame == 43 {
                world.actions.release(InputKey::key(key("space")));
            }
            world.step(1.0 / 60.0);
        }
        (
            world.controller.state(),
            world.controller.frame(),
            world.footstep_events,
            world.jumps,
            world.x,
            world.y,
            world.game.time().tick,
        )
    }

    #[test]
    fn same_input_sequence_produces_identical_animation() {
        assert_eq!(simulate(180), simulate(180));
    }

    #[test]
    fn run_emits_footstep_events_and_jump_switches_state() {
        let mut world = AnimationWorld::new();
        world.actions.press(InputKey::key(key("right")));
        for _ in 0..60 {
            world.step(1.0 / 60.0);
        }
        assert_eq!(world.controller.state(), ST_RUN);
        assert!(world.footstep_events > 0);
        assert!(world.x > CANVAS_W as f32 * 0.5);
        world.actions.press(InputKey::key(key("space")));
        world.step(1.0 / 60.0);
        world.actions.release(InputKey::key(key("space")));
        assert_eq!(world.controller.state(), ST_JUMP);
        assert_eq!(world.jumps, 1);
        assert!(world.y < GROUND_Y);
    }

    #[test]
    fn jump_completes_and_automatically_returns_to_idle() {
        let mut world = AnimationWorld::new();
        world.actions.press(InputKey::key(key("space")));
        world.step(1.0 / 60.0);
        world.actions.release(InputKey::key(key("space")));
        for _ in 0..180 {
            world.step(1.0 / 60.0);
        }
        assert_eq!(world.controller.state(), ST_IDLE);
        assert_eq!(world.y, GROUND_Y);
        assert_eq!(world.game.time().tick, 362);
    }

    #[test]
    fn pause_freezes_and_reset_restores_world() {
        let mut world = AnimationWorld::new();
        world.actions.press(InputKey::key(key("right")));
        for _ in 0..10 {
            world.step(1.0 / 60.0);
        }
        world.actions.press(InputKey::key(key("p")));
        world.step(1.0 / 60.0);
        assert!(world.game.is_paused());
        let x = world.x;
        let tick = world.game.time().tick;
        for _ in 0..10 {
            world.step(1.0 / 60.0);
        }
        assert_eq!(world.x, x);
        assert_eq!(world.game.time().tick, tick);
        world.actions.press(InputKey::key(key("r")));
        world.step(1.0 / 60.0);
        assert!(!world.game.is_paused());
        assert_eq!(world.x, CANVAS_W as f32 * 0.5);
        assert_eq!(world.controller.state(), ST_IDLE);
        assert_eq!(world.footstep_events, 0);
    }

    #[test]
    fn atlas_frame_regions_and_machine_are_consistent() {
        let atlas = build_atlas();
        let machine = build_machine();
        assert_eq!(atlas.regions().len(), 9);
        assert_eq!(machine.state(ST_IDLE).unwrap().name, "idle");
        assert_eq!(machine.state(ST_RUN).unwrap().name, "run");
        assert_eq!(machine.state(ST_JUMP).unwrap().name, "jump");
        for state in machine.states() {
            for frame in &state.frames {
                assert!(atlas.region(&format!("frame_{}", frame.region)).is_some());
            }
        }
        assert_eq!(
            machine.transition(ST_JUMP, TransitionTrigger::Complete),
            Some(ST_IDLE)
        );
    }
}
