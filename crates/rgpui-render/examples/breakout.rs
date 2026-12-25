//! 弹球小游戏演示：把 `play` 运行时的固定步长主循环、层级场景树、输入动作映射、
//! 分层掩码碰撞与核心 GPU 实例化精灵批串成完整可玩闭环。
//!
//! 操作：←/→ 或 A/D 移动挡板；空格或鼠标左键发球；P 暂停；R 重开。
//! 手柄：DPad ←/→ 移动、A（South）发球、X（West）暂停、B（East）重开
//! （经 `play::gamepad` 抽象接入，无真实手柄时静默降级，不影响键鼠路径）。
//!
//! 运行：
//!
//! ```text
//! cargo run -p rgpui-render --example breakout
//! ```

#![cfg_attr(target_family = "wasm", no_main)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use rgpui::prelude::*;
use rgpui::{
    App, Bounds, Context, Element, ElementId, FocusHandle, GlobalElementId, InspectorElementId,
    KeyDownEvent, KeyUpEvent, Keystroke, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Render, SharedString, Style, StyleRefinement, Styled, TitlebarOptions,
    Window, WindowBounds, WindowOptions, div, px, rgb, rgba, size,
};
use rgpui_render::{
    ActionId, ActionMap, Atlas, AtlasRegion, Camera2D, ClipRect, Collider, ColliderId,
    CollisionWorld, GameLoop, GameLoopConfig, GamepadButton, GamepadManager, InputKey, LoopTick,
    Node, NodeId, Scene, Shape, Sprite, SpriteBatch, Transform2D, paint_batch,
};

/// 游戏逻辑画布宽（世界坐标单位与像素 1:1）。
const CANVAS_W: u32 = 480;
/// 游戏逻辑画布高。
const CANVAS_H: u32 = 320;
/// 图集宽（两块 24×24 区域 + 4px 留白）。
const ATLAS_W: u32 = 64;
/// 图集高。
const ATLAS_H: u32 = 32;
/// 挡板中心 y。
const PADDLE_Y: f32 = 284.0;
/// 挡板半宽。
const PADDLE_HALF_W: f32 = 40.0;
/// 挡板半高。
const PADDLE_HALF_H: f32 = 6.0;
/// 球半径。
const BALL_RADIUS: f32 = 6.0;

/// 图集纯白区域（靠 tint 与尺寸绘制挡板、砖块与球芯）。
const SOLID: AtlasRegion = AtlasRegion {
    x: 4,
    y: 4,
    width: 24,
    height: 24,
};
/// 图集柔光圆区域（球的光晕）。
const GLOW: AtlasRegion = AtlasRegion {
    x: 36,
    y: 4,
    width: 24,
    height: 24,
};

/// 墙碰撞层。
const LAYER_WALL: u32 = 0b0001;
/// 挡板碰撞层。
const LAYER_PADDLE: u32 = 0b0010;
/// 砖块碰撞层。
const LAYER_BRICK: u32 = 0b0100;
/// 球碰撞层。
const LAYER_BALL: u32 = 0b1000;
/// 球可碰撞的层。
const BALL_MASK: u32 = LAYER_WALL | LAYER_PADDLE | LAYER_BRICK;

/// 左移动作。
const LEFT: ActionId = ActionId(1);
/// 右移动作。
const RIGHT: ActionId = ActionId(2);
/// 发球动作。
const LAUNCH: ActionId = ActionId(3);
/// 暂停动作。
const PAUSE: ActionId = ActionId(4);
/// 重开动作。
const RESET: ActionId = ActionId(5);

/// 砖块：场景节点、碰撞体、颜色与尺寸。
struct Brick {
    /// 场景节点 ID。
    node: NodeId,
    /// 碰撞体 ID。
    collider: ColliderId,
    /// 着色（RGBA8）。
    tint: [u8; 4],
    /// 宽高。
    size: [f32; 2],
}

/// 弹球世界：把主循环、场景、输入与碰撞组合为确定性模拟。
struct BreakoutWorld {
    /// 固定步长主循环与确定性随机源。
    game: GameLoop,
    /// 键鼠统一动作映射。
    actions: ActionMap,
    /// 手柄管理器：每帧轮询设备并把按钮边沿同步进 `actions`。
    ///
    /// 默认预置 [`GamepadManager::with_stub`]——没有真实手柄时 stub 恒空快照，
    /// 不产生任何输入，键鼠路径完全不受影响；未来接入真实后端时只需替换设备。
    gamepad: GamepadManager,
    /// 节点树（世界根 → 砖块/挡板/球）。
    scene: Scene,
    /// 分层碰撞世界。
    colliders: CollisionWorld,
    /// 复用的精灵批。
    batch: SpriteBatch,
    /// 挡板节点。
    paddle_node: NodeId,
    /// 球节点。
    ball_node: NodeId,
    /// 挡板碰撞体。
    paddle_collider: ColliderId,
    /// 球碰撞体。
    ball_collider: ColliderId,
    /// 存活砖块列表。
    bricks: Vec<Brick>,
    /// 挡板中心 x。
    paddle_x: f32,
    /// 球中心坐标。
    ball_pos: [f32; 2],
    /// 球速度（世界单位/秒）。
    ball_vel: [f32; 2],
    /// 球是否已发射。
    launched: bool,
    /// 当前得分。
    score: u32,
    /// 剩余生命。
    lives: u32,
    /// 最近一步检测到的接触数。
    contacts: usize,
    /// 鼠标目标 x（有键盘方向输入时忽略）。
    pointer_x: Option<f32>,
}

impl BreakoutWorld {
    /// 构建初始关卡与全部子系统。
    fn new() -> Self {
        let game = GameLoop::new(
            GameLoopConfig::default()
                .fixed_step(1.0 / 120.0)
                .seed(0x5EED_2026),
        )
        .unwrap();
        let mut actions = ActionMap::new();
        // 手柄按钮槽位与键盘/鼠标共用同一动作：DPad 左右移动、South（A）发球、
        // West（X）暂停、East（B）重开。无真实手柄时这些绑定不会产生输入。
        actions.bind(
            LEFT,
            [
                key("left"),
                key("a"),
                GamepadButton::DpadLeft.as_input_key(),
            ],
        );
        actions.bind(
            RIGHT,
            [
                key("right"),
                key("d"),
                GamepadButton::DpadRight.as_input_key(),
            ],
        );
        actions.bind(
            LAUNCH,
            [
                key("space"),
                InputKey::mouse(MouseButton::Left),
                GamepadButton::South.as_input_key(),
            ],
        );
        actions.bind(PAUSE, [key("p"), GamepadButton::West.as_input_key()]);
        actions.bind(RESET, [key("r"), GamepadButton::East.as_input_key()]);

        let mut scene = Scene::new();
        let root = scene.add_root(Node::new("world"));
        let paddle_node = scene
            .add_child(
                root,
                Node::new("paddle")
                    .with_local(Transform2D::translation(CANVAS_W as f32 * 0.5, PADDLE_Y))
                    .with_z(2.0),
            )
            .unwrap();
        let ball_node = scene
            .add_child(
                root,
                Node::new("ball")
                    .with_local(Transform2D::translation(CANVAS_W as f32 * 0.5, 268.0))
                    .with_z(3.0),
            )
            .unwrap();

        let mut colliders = CollisionWorld::new(48.0);
        // 左、右、上三面围墙；底部为失球判定线，不设碰撞体。
        colliders.insert(Collider::new(
            Shape::aabb([-4.0, CANVAS_H as f32 * 0.5], [4.0, CANVAS_H as f32]),
            LAYER_WALL,
            LAYER_BALL,
        ));
        colliders.insert(Collider::new(
            Shape::aabb(
                [CANVAS_W as f32 + 4.0, CANVAS_H as f32 * 0.5],
                [4.0, CANVAS_H as f32],
            ),
            LAYER_WALL,
            LAYER_BALL,
        ));
        colliders.insert(Collider::new(
            Shape::aabb([CANVAS_W as f32 * 0.5, -4.0], [CANVAS_W as f32, 4.0]),
            LAYER_WALL,
            LAYER_BALL,
        ));
        let paddle_collider = colliders.insert(Collider::new(
            Shape::aabb(
                [CANVAS_W as f32 * 0.5, PADDLE_Y],
                [PADDLE_HALF_W, PADDLE_HALF_H],
            ),
            LAYER_PADDLE,
            LAYER_BALL,
        ));
        let ball_collider = colliders.insert(Collider::new(
            Shape::circle([CANVAS_W as f32 * 0.5, 268.0], BALL_RADIUS),
            LAYER_BALL,
            BALL_MASK,
        ));

        let palette = [
            [80, 230, 255, 255],
            [96, 180, 255, 255],
            [168, 132, 255, 255],
            [255, 120, 200, 255],
            [255, 202, 96, 255],
        ];
        let mut bricks = Vec::new();
        for row in 0..5usize {
            for col in 0..9usize {
                let cx = 34.0 + col as f32 * 48.0 + 22.0;
                let cy = 40.0 + row as f32 * 22.0 + 7.0;
                let node = scene
                    .add_child(
                        root,
                        Node::new("brick")
                            .with_local(Transform2D::translation(cx, cy))
                            .with_z(1.0),
                    )
                    .unwrap();
                let collider = colliders.insert(Collider::new(
                    Shape::aabb([cx, cy], [22.0, 7.0]),
                    LAYER_BRICK,
                    LAYER_BALL,
                ));
                bricks.push(Brick {
                    node,
                    collider,
                    tint: palette[row],
                    size: [44.0, 14.0],
                });
            }
        }

        let mut world = Self {
            game,
            actions,
            gamepad: GamepadManager::with_stub(),
            scene,
            colliders,
            batch: SpriteBatch::new(CANVAS_W, CANVAS_H),
            paddle_node,
            ball_node,
            paddle_collider,
            ball_collider,
            bricks,
            paddle_x: CANVAS_W as f32 * 0.5,
            ball_pos: [CANVAS_W as f32 * 0.5, 268.0],
            ball_vel: [0.0, 0.0],
            launched: false,
            score: 0,
            lives: 3,
            contacts: 0,
            pointer_x: None,
        };
        world.sync_scene();
        world
    }

    /// 把挡板与球位置同步到场景节点。
    fn sync_scene(&mut self) {
        if let Some(node) = self.scene.node_mut(self.paddle_node) {
            node.local.position = [self.paddle_x, PADDLE_Y];
        }
        if let Some(node) = self.scene.node_mut(self.ball_node) {
            node.local.position = self.ball_pos;
        }
    }

    /// 重置球与挡板（保留分数与剩余砖块）。
    fn reset_ball(&mut self) {
        self.paddle_x = CANVAS_W as f32 * 0.5;
        self.ball_pos = [CANVAS_W as f32 * 0.5, 268.0];
        self.ball_vel = [0.0, 0.0];
        self.launched = false;
        self.pointer_x = None;
        self.sync_scene();
    }

    /// 重开整关（分数与生命清零，重建砖块）。
    fn reset(&mut self) {
        self.game.reset();
        self.actions.clear();
        for brick in self.bricks.drain(..) {
            self.colliders.remove(brick.collider);
            self.scene.remove(brick.node);
        }
        self.score = 0;
        self.lives = 3;
        self.contacts = 0;
        let palette = [
            [80, 230, 255, 255],
            [96, 180, 255, 255],
            [168, 132, 255, 255],
            [255, 120, 200, 255],
            [255, 202, 96, 255],
        ];
        let root = self.scene.node(self.paddle_node).and_then(|n| n.parent);
        if let Some(root) = root {
            for row in 0..5usize {
                for col in 0..9usize {
                    let cx = 34.0 + col as f32 * 48.0 + 22.0;
                    let cy = 40.0 + row as f32 * 22.0 + 7.0;
                    let node = self
                        .scene
                        .add_child(
                            root,
                            Node::new("brick")
                                .with_local(Transform2D::translation(cx, cy))
                                .with_z(1.0),
                        )
                        .unwrap();
                    let collider = self.colliders.insert(Collider::new(
                        Shape::aabb([cx, cy], [22.0, 7.0]),
                        LAYER_BRICK,
                        LAYER_BALL,
                    ));
                    self.bricks.push(Brick {
                        node,
                        collider,
                        tint: palette[row],
                        size: [44.0, 14.0],
                    });
                }
            }
        }
        self.reset_ball();
    }

    /// 推入一帧真实时长，按固定步长推进模拟并同步消费输入边沿。
    ///
    /// 暂停与重开属于帧级控制：暂停期间主循环不产生固定步，因此必须在 `push_frame`
    /// 之前处理，否则暂停后无法用 P / R 恢复或重开。
    fn step(&mut self, frame_dt: f32) -> LoopTick {
        // 手柄轮询先于键鼠边沿消费：每帧拉取设备快照并把按下/释放写进 actions，
        // 与键鼠事件回调注入的边沿在同一帧内合并。无真实手柄时 stub 恒空，无副作用。
        let snapshot = self.gamepad.poll_devices();
        self.gamepad.sync_actions(&mut self.actions, &snapshot);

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
                LoopTick::FixedUpdate { .. } => {
                    self.fixed_update();
                    if !self.game.is_paused() {
                        self.sync_scene();
                    }
                }
                other => break other,
            }
        };
        // 输入边沿按帧消费一次：一帧内所有固定步都能观察到同一次 JustPressed。
        self.actions.step();
        end
    }

    /// 单个固定步的确定性模拟。
    fn fixed_update(&mut self) {
        let dt = self.game.config().fixed_step;
        let min_x = PADDLE_HALF_W + 4.0;
        let max_x = CANVAS_W as f32 - PADDLE_HALF_W - 4.0;
        let axis = self.actions.axis(LEFT, RIGHT);
        if axis != 0.0 {
            self.pointer_x = None;
            self.paddle_x = (self.paddle_x + axis * 320.0 * dt).clamp(min_x, max_x);
        } else if let Some(target) = self.pointer_x {
            self.paddle_x = target.clamp(min_x, max_x);
        }

        if !self.launched && self.actions.just_pressed(LAUNCH) {
            self.launched = true;
            let angle = self.game.rng().range(-0.35, 0.35);
            let speed = 240.0;
            self.ball_vel = [angle.sin() * speed, -angle.cos() * speed];
        }
        if self.launched {
            self.ball_pos[0] += self.ball_vel[0] * dt;
            self.ball_pos[1] += self.ball_vel[1] * dt;
        }

        self.colliders.update(
            self.paddle_collider,
            Collider::new(
                Shape::aabb([self.paddle_x, PADDLE_Y], [PADDLE_HALF_W, PADDLE_HALF_H]),
                LAYER_PADDLE,
                LAYER_BALL,
            ),
        );
        self.colliders.update(
            self.ball_collider,
            Collider::new(
                Shape::circle(self.ball_pos, BALL_RADIUS),
                LAYER_BALL,
                BALL_MASK,
            ),
        );

        let contacts = self.colliders.contacts();
        self.contacts = contacts.len();
        for (a, b, manifold) in contacts {
            let (other, normal) = if a == self.ball_collider {
                (b, manifold.normal)
            } else if b == self.ball_collider {
                (a, [-manifold.normal[0], -manifold.normal[1]])
            } else {
                continue;
            };
            self.ball_pos[0] += normal[0] * manifold.depth;
            self.ball_pos[1] += normal[1] * manifold.depth;
            let vn = self.ball_vel[0] * normal[0] + self.ball_vel[1] * normal[1];
            if vn < 0.0 {
                self.ball_vel[0] -= 2.0 * vn * normal[0];
                self.ball_vel[1] -= 2.0 * vn * normal[1];
            }
            if other == self.paddle_collider {
                let offset = ((self.ball_pos[0] - self.paddle_x) / PADDLE_HALF_W).clamp(-1.0, 1.0);
                self.ball_vel[0] += offset * 90.0;
                let speed = self.ball_vel[0].hypot(self.ball_vel[1]).clamp(220.0, 360.0);
                let len = self.ball_vel[0].hypot(self.ball_vel[1]).max(1e-6);
                self.ball_vel[0] = self.ball_vel[0] / len * speed;
                self.ball_vel[1] = self.ball_vel[1] / len * speed;
            }
            if let Some(index) = self.bricks.iter().position(|brick| brick.collider == other) {
                let brick = self.bricks.swap_remove(index);
                self.colliders.remove(brick.collider);
                self.scene.remove(brick.node);
                self.score += 10;
            }
        }

        if self.ball_pos[1] > CANVAS_H as f32 + 12.0 {
            self.lives = self.lives.saturating_sub(1);
            if self.lives == 0 {
                self.reset();
            } else {
                self.reset_ball();
            }
        } else if self.bricks.is_empty() {
            self.reset();
        }
    }

    /// 按场景绘制顺序构建精灵批；节点世界位置与继承透明度均取自场景树。
    fn build_batch(&mut self) {
        self.batch.clear();
        let order = self.scene.draw_order();
        for id in order {
            let Some(node) = self.scene.node(id) else {
                continue;
            };
            let alpha = self.scene.world_alpha(id);
            let center = self
                .scene
                .world_point(id, [0.0, 0.0])
                .unwrap_or(node.local.position);
            match node.name.as_str() {
                "paddle" => self.batch.push(
                    Sprite::new(SOLID)
                        .position(center[0], center[1])
                        .size(PADDLE_HALF_W * 2.0, PADDLE_HALF_H * 2.0)
                        .tint([96, 235, 255, (alpha * 255.0) as u8])
                        .z(node.z),
                ),
                "ball" => {
                    if self.launched {
                        self.batch.push(
                            Sprite::new(GLOW)
                                .position(center[0], center[1])
                                .size(22.0, 22.0)
                                .tint([255, 180, 90, (alpha * 130.0) as u8])
                                .z(node.z - 0.1),
                        );
                    }
                    self.batch.push(
                        Sprite::new(SOLID)
                            .position(center[0], center[1])
                            .size(BALL_RADIUS * 2.0, BALL_RADIUS * 2.0)
                            .tint([255, 246, 220, (alpha * 255.0) as u8])
                            .z(node.z),
                    );
                }
                "brick" => {
                    if let Some(brick) = self.bricks.iter().find(|b| b.node == id) {
                        self.batch.push(
                            Sprite::new(SOLID)
                                .position(center[0], center[1])
                                .size(brick.size[0], brick.size[1])
                                .tint([
                                    brick.tint[0],
                                    brick.tint[1],
                                    brick.tint[2],
                                    (alpha * brick.tint[3] as f32) as u8,
                                ])
                                .z(node.z),
                        );
                    }
                }
                _ => {}
            }
        }
    }

    /// 构建视口内的四条装饰边框（不参与碰撞）。
    fn border_sprites() -> SpriteBatch {
        let mut batch = SpriteBatch::new(CANVAS_W, CANVAS_H);
        let border = [42, 58, 92, 255];
        batch.push(
            Sprite::new(SOLID)
                .position(CANVAS_W as f32 * 0.5, 2.0)
                .size(CANVAS_W as f32, 4.0)
                .tint(border)
                .z(0.0),
        );
        batch.push(
            Sprite::new(SOLID)
                .position(2.0, CANVAS_H as f32 * 0.5)
                .size(4.0, CANVAS_H as f32)
                .tint(border)
                .z(0.0),
        );
        batch.push(
            Sprite::new(SOLID)
                .position(CANVAS_W as f32 - 2.0, CANVAS_H as f32 * 0.5)
                .size(4.0, CANVAS_H as f32)
                .tint(border)
                .z(0.0),
        );
        batch
    }
}

/// 从核心按键串构造输入源。
fn key(name: &str) -> InputKey {
    InputKey::key(Keystroke::parse(name).unwrap())
}

/// 程序化图集：两块 24×24 区域（纯白方块 + 柔光圆），四周 4px 留白防渗色。
fn build_atlas() -> Atlas {
    let mut pixels = vec![0u8; (ATLAS_W * ATLAS_H * 4) as usize];
    for y in 0..24 {
        for x in 0..24 {
            let idx = (((y + 4) * ATLAS_W + (x + 4)) * 4) as usize;
            pixels[idx..idx + 4].copy_from_slice(&[255, 255, 255, 255]);
            let glow_idx = (((y + 4) * ATLAS_W + (x + 36)) * 4) as usize;
            let dx = x as f32 + 0.5 - 12.0;
            let dy = y as f32 + 0.5 - 12.0;
            let t = (1.0 - dx.hypot(dy) / 12.0).clamp(0.0, 1.0).powf(1.6);
            pixels[glow_idx..glow_idx + 4].copy_from_slice(&[255, 255, 255, (t * 255.0) as u8]);
        }
    }
    Atlas::from_rgba(ATLAS_W, ATLAS_H, pixels)
        .unwrap()
        .with_region("solid", SOLID)
        .unwrap()
        .with_region("glow", GLOW)
        .unwrap()
}

/// 视图与绘制元素共享的窗口线程状态。
#[derive(Default)]
struct DemoState {
    /// 程序化图集。
    atlas: Option<Atlas>,
    /// 弹球世界。
    world: Option<BreakoutWorld>,
    /// 画布在窗口中的逻辑矩形，用于鼠标坐标换算。
    canvas_bounds: Option<Bounds<Pixels>>,
    /// 上一帧时间。
    last: Option<Instant>,
    /// 最近一帧绘制的四边形数。
    drawn: usize,
}

/// 自定义画布元素：推进模拟并提交核心 GPU 实例化精灵批。
struct BreakoutCanvas {
    /// 共享状态。
    state: Rc<RefCell<DemoState>>,
    /// 样式。
    style: StyleRefinement,
}

impl BreakoutCanvas {
    fn paint_frame(&mut self, window: &mut Window, bounds: Bounds<Pixels>) {
        let now = Instant::now();
        let mut state = self.state.borrow_mut();
        if state.atlas.is_none() {
            state.atlas = Some(build_atlas());
            state.world = Some(BreakoutWorld::new());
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
        let mut batch = BreakoutWorld::border_sprites();
        for sprite in world.batch.sprites() {
            batch.push(*sprite);
        }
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
            Some(rgpui::Hsla::from(rgba(0x090e1eff))),
        ) {
            Ok(count) => state.drawn = count,
            Err(err) => eprintln!("弹球绘制失败：{err}"),
        }
    }
}

impl IntoElement for BreakoutCanvas {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Styled for BreakoutCanvas {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl Element for BreakoutCanvas {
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

/// 示例视图：连接键鼠事件并展示得分/生命/碰撞状态。
struct BreakoutDemo {
    /// 共享状态。
    state: Rc<RefCell<DemoState>>,
    /// 键盘焦点句柄。
    focus: FocusHandle,
}

impl BreakoutDemo {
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

    /// 把窗口内鼠标 x 换算为游戏画布局部 x。
    fn pointer_x(&self, window_x: f32) -> Option<f32> {
        let bounds = self.state.borrow().canvas_bounds?;
        let width = bounds.size.width.as_f32();
        if width <= 0.0 {
            return None;
        }
        Some((window_x - bounds.origin.x.as_f32()) * (CANVAS_W as f32 / width))
    }
}

impl Render for BreakoutDemo {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();
        let (score, lives, bricks, tick, contacts, drawn) = {
            let state = self.state.borrow();
            match state.world.as_ref() {
                Some(world) => (
                    world.score,
                    world.lives,
                    world.bricks.len(),
                    world.game.time().tick,
                    world.contacts,
                    state.drawn,
                ),
                None => (0, 3, 45, 0, 0, 0),
            }
        };
        let title: SharedString = format!("Breakout 弹球 · play 运行时闭环 · {drawn} quads").into();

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
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, _cx| {
                if let Some(x) = this.pointer_x(event.position.x.as_f32()) {
                    if let Some(world) = this.state.borrow_mut().world.as_mut() {
                        world.pointer_x = Some(x);
                    }
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.on_key(InputKey::mouse(MouseButton::Left), true);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, _window, _cx| {
                    this.on_key(InputKey::mouse(MouseButton::Left), false);
                }),
            )
            .child(div().text_lg().text_color(rgb(0xf4f6ff)).child(title))
            .child(
                BreakoutCanvas {
                    state: Rc::clone(&self.state),
                    style: StyleRefinement::default(),
                }
                .w(px(CANVAS_WIDTH_F))
                .h(px(CANVAS_HEIGHT_F))
                .rounded(px(12.0))
                .overflow_hidden(),
            )
            .child(div().text_sm().text_color(rgb(0x9aa4bf)).child(format!(
                "分数 {score} · 生命 {lives} · 砖块 {bricks} · 接触 {contacts} · tick {tick}"
            )))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0x6f7b9e))
                    .child("←/→ 或 A/D：挡板 · 空格/左键：发球 · P：暂停 · R：重开"),
            )
    }
}

/// 画布逻辑宽（f32 形式，供 px() 使用）。
const CANVAS_WIDTH_F: f32 = CANVAS_W as f32;
/// 画布逻辑高（f32 形式，供 px() 使用）。
const CANVAS_HEIGHT_F: f32 = CANVAS_H as f32;

fn main() {
    rgpui_platform::application().run(|cx: &mut App| {
        rgpui::theme::init(cx);
        let bounds = Bounds::centered(None, size(px(600.0), px(540.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("rgpui-render · Breakout 弹球".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| {
                cx.new(|cx| {
                    let focus = cx.focus_handle();
                    window.focus(&focus, cx);
                    BreakoutDemo {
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

    /// 驱动一段固定输入序列并返回可比较的世界快照。
    fn simulate(frames: usize) -> (u32, usize, usize, [f32; 2], u64) {
        let mut world = BreakoutWorld::new();
        world.actions.press(key("space"));
        for frame in 0..frames {
            if frame == 3 {
                world.actions.release(key("space"));
            }
            if frame > 20 && frame < 60 {
                world.actions.press(key("right"));
            } else if frame == 60 {
                world.actions.release(key("right"));
            }
            world.step(1.0 / 60.0);
        }
        (
            world.score,
            world.bricks.len(),
            world.contacts,
            world.ball_pos,
            world.game.time().tick,
        )
    }

    #[test]
    fn same_input_sequence_produces_identical_world() {
        assert_eq!(simulate(180), simulate(180));
    }

    #[test]
    fn launch_and_paddle_axis_advance_world() {
        let mut world = BreakoutWorld::new();
        assert!(!world.launched);
        let start_x = world.paddle_x;
        world.actions.press(key("space"));
        world.actions.press(key("right"));
        for _ in 0..10 {
            world.step(1.0 / 60.0);
        }
        assert!(world.launched);
        assert!(world.paddle_x > start_x);
        assert!(world.ball_pos[1] < 268.0);
        assert_eq!(world.game.time().tick, 20);
    }

    #[test]
    fn pause_freezes_and_reset_restores_level() {
        let mut world = BreakoutWorld::new();
        world.actions.press(key("space"));
        world.step(1.0 / 60.0);
        world.actions.release(key("space"));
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
        assert_eq!(world.bricks.len(), 45);
    }

    /// 脚本化手柄：按预置快照序列轮询，用于验证 GamepadManager → ActionMap 链路。
    struct ScriptedPad {
        snapshots: std::collections::VecDeque<Option<rgpui_render::GamepadSnapshot>>,
    }

    impl rgpui_render::GamepadDevice for ScriptedPad {
        fn name(&self) -> &str {
            "scripted"
        }

        fn poll(&mut self) -> Option<rgpui_render::GamepadSnapshot> {
            self.snapshots.pop_front()?
        }
    }

    /// 构造一个只按下指定按钮的快照。
    fn snap_with(button: GamepadButton) -> rgpui_render::GamepadSnapshot {
        let mut s = rgpui_render::GamepadSnapshot::empty();
        s.buttons.insert(button);
        s
    }

    #[test]
    fn gamepad_buttons_drive_paddle_and_launch_via_manager() {
        let mut world = BreakoutWorld::new();
        // 替换为脚本化手柄：帧1 DPadRight 按住；帧2 仍按住；帧3 松开。
        let pad = ScriptedPad {
            snapshots: [
                Some(snap_with(GamepadButton::DpadRight)),
                Some(snap_with(GamepadButton::DpadRight)),
                Some(rgpui_render::GamepadSnapshot::empty()),
            ]
            .into_iter()
            .collect(),
        };
        let mut manager = GamepadManager::new();
        manager.add_device(Box::new(pad));
        world.gamepad = manager;

        let start_x = world.paddle_x;
        // 驱动两帧（DPadRight 持续按住），挡板应右移。
        world.step(1.0 / 60.0);
        world.step(1.0 / 60.0);
        assert!(
            world.paddle_x > start_x,
            "DPadRight 应驱动挡板右移，start={start_x} now={}",
            world.paddle_x
        );

        // 帧3 松开，挡板不再因手柄右移。
        let x_after = world.paddle_x;
        world.step(1.0 / 60.0);
        // 球未发射时挡板只受输入驱动；松开后轴值 0，挡板保持。
        assert_eq!(world.paddle_x, x_after);
    }

    #[test]
    fn gamepad_south_button_launches_ball() {
        let mut world = BreakoutWorld::new();
        assert!(!world.launched);
        let pad = ScriptedPad {
            snapshots: [
                Some(snap_with(GamepadButton::South)),
                Some(rgpui_render::GamepadSnapshot::empty()),
            ]
            .into_iter()
            .collect(),
        };
        let mut manager = GamepadManager::new();
        manager.add_device(Box::new(pad));
        world.gamepad = manager;

        world.step(1.0 / 60.0); // South 按下 → 发球
        assert!(world.launched, "手柄 South（A）应触发发球");
    }
}
