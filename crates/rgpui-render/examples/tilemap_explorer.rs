//! 瓦片地图探索演示：把 `TileMap`（TMJ/TSJ、动画瓦片、视口剔除、碰撞导出）、
//! `CameraController`（死区跟随、视差、震屏）、`SaveManager`（版本化存档）、
//! `Telemetry`（帧遥测）与核心 GPU 实例化精灵批串成可玩闭环。
//!
//! 操作：←/→ 或 A/D 移动；空格跳跃；P 暂停；R 重开；S 手动存档；L 读档。
//! 收集水晶得分，触碰红色尖刺扣分会回到出生点；相机自动跟随并支持震屏。
//!
//! 运行：
//!
//! ```text
//! cargo run -p rgpui-render --example tilemap_explorer
//! ```

#![cfg_attr(target_family = "wasm", no_main)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use rgpui::prelude::*;
use rgpui::{
    App, BorderStyle, Bounds, Context, Corners, Edges, Element, ElementId, FocusHandle,
    GlobalElementId, Hsla, InspectorElementId, KeyDownEvent, KeyUpEvent, Keystroke, LayoutId,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Render,
    SharedString, Style, StyleRefinement, Styled, Subscription, TitlebarOptions, TouchId,
    TouchPhase, Window, WindowBounds, WindowOptions, div, point, px, rgb, rgba, size,
};
use rgpui_render::{
    ActionId, ActionMap, Atlas, AtlasRegion, Camera2D, CameraController, ClipRect, ColliderId,
    CollisionWorld, FrameStats, GameLoop, GameLoopConfig, GamepadButton, GamepadManager, InputKey,
    LoopTick, MemoryBackend, PlatformBody, PlatformInput, PlatformPhysics, SaveManager, Shape,
    Sprite, SpriteBatch, Telemetry, TelemetryConfig, TileMap, TouchControls, VirtualButton,
    VirtualStick, paint_batch,
};

/// 画布逻辑宽。
const CANVAS_W: u32 = 480;
/// 画布逻辑高。
const CANVAS_H: u32 = 320;
/// 地图列数（32×32 瓦片）。
const MAP_W: u32 = 24;
/// 地图行数。
const MAP_H: u32 = 14;
/// 单块瓦片边长。
const TILE: u32 = 32;
/// 玩家半宽。
const PLAYER_HW: f32 = 7.0;
/// 玩家半高。
const PLAYER_HH: f32 = 11.0;
/// 水平移动速度（像素/秒）。
const MOVE_SPEED: f32 = 140.0;
/// 存档结构版本。
const SAVE_VERSION: u32 = 2;
/// 存档槽名。
const SAVE_SLOT: &str = "explorer";

/// 虚拟摇杆中心（逻辑画布坐标）。
const STICK_CENTER: [f32; 2] = [72.0, 250.0];
/// 虚拟摇杆半径。
const STICK_RADIUS: f32 = 38.0;
/// 虚拟跳跃按钮槽位。
const JUMP_BUTTON_SLOT: u32 = 0;
/// 虚拟跳跃按钮中心（逻辑画布坐标）。
const JUMP_BUTTON_CENTER: [f32; 2] = [412.0, 258.0];
/// 虚拟跳跃按钮半径。
const JUMP_BUTTON_RADIUS: f32 = 32.0;

/// 静态层碰撞位。
const LAYER_SOLID: u32 = 1;
/// 玩家碰撞位。
const LAYER_PLAYER: u32 = 2;

/// 瓦片图集区域：石砖（GID 1）。
const TILE_STONE: AtlasRegion = AtlasRegion {
    x: 0,
    y: 0,
    width: 32,
    height: 32,
};
/// 水面动画帧 A（GID 2 局部 1）。
const TILE_WATER_A: AtlasRegion = AtlasRegion {
    x: 32,
    y: 0,
    width: 32,
    height: 32,
};
/// 水面动画帧 B（GID 3 局部 2）。
const TILE_WATER_B: AtlasRegion = AtlasRegion {
    x: 64,
    y: 0,
    width: 32,
    height: 32,
};
/// 星点/水晶（GID 4 局部 3）。
const TILE_STAR: AtlasRegion = AtlasRegion {
    x: 96,
    y: 0,
    width: 32,
    height: 32,
};
/// 玩家角色区域。
const HERO: AtlasRegion = AtlasRegion {
    x: 144,
    y: 0,
    width: 16,
    height: 24,
};
/// 柔光圆区域。
const GLOW: AtlasRegion = AtlasRegion {
    x: 168,
    y: 0,
    width: 16,
    height: 16,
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
/// 存档动作。
const SAVE: ActionId = ActionId(6);
/// 读档动作。
const LOAD: ActionId = ActionId(7);

/// 存档数据结构。
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct SaveData {
    best_score: u32,
    score: u32,
    x: f32,
    y: f32,
    collected: u32,
}

impl Default for SaveData {
    fn default() -> Self {
        Self {
            best_score: 0,
            score: 0,
            x: 112.0,
            y: 352.0,
            collected: 0,
        }
    }
}

/// 解析核心按键名。
fn key(name: &str) -> Keystroke {
    Keystroke::parse(name).unwrap()
}

/// 生成示例 TMJ 地图（内嵌 tileset、三层瓦片 + 对象层）。
fn sample_map_json() -> String {
    let mut stars = vec![0u32; (MAP_W * MAP_H) as usize];
    let mut ground = vec![0u32; (MAP_W * MAP_H) as usize];
    let set = |grid: &mut Vec<u32>, col: u32, row: u32, gid: u32| {
        if col < MAP_W && row < MAP_H {
            grid[(row * MAP_W + col) as usize] = gid;
        }
    };
    // 远景星点（视差层）。
    for i in 0..24u32 {
        let col = (i * 5 + 1) % MAP_W;
        let row = (i * 3 + 1) % 7;
        set(&mut stars, col, row, 4);
    }
    // 地面与石砖平台。
    for col in 0..MAP_W {
        set(&mut ground, col, 12, 1);
        set(&mut ground, col, 13, 1);
    }
    for col in 1..6 {
        set(&mut ground, col, 8, 1);
    }
    for col in 10..15 {
        set(&mut ground, col, 6, 1);
    }
    for col in 18..23 {
        set(&mut ground, col, 9, 1);
    }
    // 水面动画（GID 2）。
    for col in 7..10 {
        set(&mut ground, col, 11, 2);
    }
    for col in 15..18 {
        set(&mut ground, col, 11, 2);
    }
    // 水晶（GID 4，收集后清空）。
    for (col, row) in [
        (3, 7),
        (4, 7),
        (11, 5),
        (12, 5),
        (13, 5),
        (19, 8),
        (21, 8),
        (8, 10),
        (16, 10),
    ] {
        set(&mut ground, col, row, 4);
    }
    let tiles_json = serde_json::json!({
        "type": "tilelayer", "name": "stars", "width": MAP_W, "height": MAP_H,
        "opacity": 0.55, "z": -10, "data": stars
    });
    let ground_json = serde_json::json!({
        "type": "tilelayer", "name": "ground", "width": MAP_W, "height": MAP_H,
        "opacity": 1.0, "z": 0, "data": ground
    });
    let objects_json = serde_json::json!({
        "type": "objectgroup", "name": "entities", "z": 5,
        "objects": [
            {"id": 1, "name": "spawn", "type": "spawn", "x": 96, "y": 320, "width": 32, "height": 32},
            {"id": 2, "name": "spike1", "type": "hazard", "x": 400, "y": 368, "width": 32, "height": 16,
             "properties": [{"name": "sensor", "type": "bool", "value": true}]},
            {"id": 3, "name": "spike2", "type": "hazard", "x": 560, "y": 368, "width": 32, "height": 16,
             "properties": [{"name": "sensor", "type": "bool", "value": true}]}
        ]
    });
    let root = serde_json::json!({
        "orientation": "orthogonal",
        "width": MAP_W, "height": MAP_H, "tilewidth": TILE, "tileheight": TILE,
        "backgroundcolor": "#0b1226",
        "tilesets": [{
            "firstgid": 1, "name": "terrain", "tilewidth": TILE, "tileheight": TILE,
            "columns": 4, "tilecount": 4, "image": "tiles.png",
            "imagewidth": 128, "imageheight": 32,
            "tiles": [
                {"id": 0, "properties": [{"name": "collision", "type": "bool", "value": true}]},
                {"id": 1, "animation": [
                    {"tileid": 1, "duration": 250}, {"tileid": 2, "duration": 250}
                ]},
                {"id": 2, "properties": [{"name": "collision", "type": "bool", "value": true}]}
            ]
        }],
        "layers": [tiles_json, ground_json, objects_json]
    });
    root.to_string()
}

/// 构造共享图集（纯 RGBA8 像素，无需外部图片资源）。
fn build_atlas() -> Atlas {
    let mut pixels = vec![0u8; (256 * 64 * 4) as usize];
    let mut put = |x: u32, y: u32, rgba: [u8; 4]| {
        if x < 256 && y < 64 {
            let idx = ((y * 256 + x) as usize) * 4;
            pixels[idx..idx + 4].copy_from_slice(&rgba);
        }
    };
    // tile_0：石砖（带缝隙与高光）。
    for y in 0..32 {
        for x in 0..32 {
            let seam = y == 0 || y == 16 || x % 16 == 0;
            let color = if seam {
                [34, 48, 82, 255]
            } else if y % 16 == 1 {
                [82, 112, 168, 255]
            } else {
                [52, 72, 118, 255]
            };
            put(x, y, color);
        }
    }
    // tile_1 / tile_2：水面两帧（波纹错位）。
    for (offset_x, base) in [(32u32, [30u8, 128, 186, 255]), (64u32, [42, 164, 212, 255])] {
        for y in 0..32 {
            for x in 0..32 {
                let wave = ((x as i32 + y as i32 / 3 + offset_x as i32) % 12) < 3;
                let color = if wave { [148, 226, 255, 255] } else { base };
                put(offset_x + x, y, color);
            }
        }
    }
    // tile_3：星点/水晶。
    for y in 0..32 {
        for x in 0..32 {
            let dx = x as i32 - 16;
            let dy = y as i32 - 16;
            let dist = (dx * dx + dy * dy) as f32;
            let color = if dist < 28.0 {
                [255, 246, 200, 255]
            } else if dist < 90.0 {
                [255, 196, 108, 170]
            } else {
                [0, 0, 0, 0]
            };
            put(96 + x, y, color);
        }
    }
    // 角色（16×24，青色头盔 + 紫色躯干）。
    for y in 0..24 {
        for x in 0..16 {
            let color = if (5..13).contains(&y) && (3..13).contains(&x) {
                [80, 224, 240, 255]
            } else if (13..21).contains(&y) && (4..12).contains(&x) {
                [150, 104, 250, 255]
            } else {
                [0, 0, 0, 0]
            };
            put(144 + x, y, color);
        }
    }
    // 柔光圆。
    for y in 0..16 {
        for x in 0..16 {
            let dx = x as f32 - 7.5;
            let dy = y as f32 - 7.5;
            let a = (1.0 - (dx * dx + dy * dy) / 64.0).clamp(0.0, 1.0);
            put(168 + x, y, [255, 255, 255, (a * 255.0) as u8]);
        }
    }
    Atlas::from_rgba(256, 64, pixels).unwrap()
}

/// GID 到图集区域的映射（含动画帧与翻转标志）。
fn region_for_gid(map: &TileMap, gid: u32) -> Option<AtlasRegion> {
    let info = map.gid_info(gid)?;
    Some(match info.tile_id {
        0 => TILE_STONE,
        1 => TILE_WATER_A,
        2 => TILE_WATER_B,
        3 => TILE_STAR,
        _ => return None,
    })
}

/// 瓦片探索世界：固定步长模拟 + 相机 + 存档 + 遥测。
struct ExplorerWorld {
    game: GameLoop,
    actions: ActionMap,
    touch: TouchControls,
    /// 手柄管理器：每帧轮询设备并把按钮边沿同步进 `actions`。
    ///
    /// 预置 stub——无真实手柄时恒空快照，键鼠/触屏路径不受影响；未来接入真实后端时
    /// 只需替换设备。DPad ←/→ 移动、South（A）跳跃与虚拟触屏按钮共用动作槽位。
    gamepad: GamepadManager,
    map: TileMap,
    collision: CollisionWorld,
    player: ColliderId,
    hazards: Vec<Shape>,
    camera: CameraController,
    saves: SaveManager<MemoryBackend>,
    telemetry: Telemetry,
    spawn: [f32; 2],
    body: PlatformBody,
    physics: PlatformPhysics,
    score: u32,
    best_score: u32,
    collected: u32,
    deaths: u32,
    elapsed_ms: u32,
    drawn: usize,
    message: String,
}

impl ExplorerWorld {
    /// 创建世界并尝试恢复存档。
    fn new() -> Self {
        let map = TileMap::from_json(&sample_map_json()).unwrap();
        let spawn = map
            .object_layer("entities")
            .and_then(|layer| layer.objects.iter().find(|o| o.kind == "spawn"))
            .map_or([112.0, 352.0], |o| [o.x + 16.0, o.y + 32.0 - PLAYER_HH]);
        let mut collision = CollisionWorld::new(TILE as f32);
        map.add_tile_colliders(&mut collision, LAYER_SOLID, LAYER_PLAYER, Some("ground"));
        map.add_object_colliders(&mut collision, LAYER_SOLID, LAYER_PLAYER, |object| {
            object.kind == "hazard"
        });
        // 对象层尖刺形状按碰撞体读取（保存形状副本供伤害判定）。
        let hazard_shapes: Vec<Shape> = (0..collision.len() as u32)
            .filter_map(|id| {
                let collider = collision.get(ColliderId(id))?;
                (collider.layer == LAYER_SOLID && collider.sensor).then_some(collider.shape)
            })
            .collect();
        let body = PlatformBody::new(spawn, [PLAYER_HW, PLAYER_HH]);
        let player = collision.insert(body.collider(LAYER_PLAYER, LAYER_SOLID));
        let mut actions = ActionMap::new();
        actions.bind(
            LEFT,
            [
                InputKey::key(key("left")),
                InputKey::key(key("a")),
                GamepadButton::DpadLeft.as_input_key(),
            ],
        );
        actions.bind(
            RIGHT,
            [
                InputKey::key(key("right")),
                InputKey::key(key("d")),
                GamepadButton::DpadRight.as_input_key(),
            ],
        );
        actions.bind(
            JUMP,
            [
                InputKey::key(key("space")),
                // 虚拟触屏按钮与手柄 South（A）共用跳跃动作：槽位数值相同。
                InputKey::Gamepad(JUMP_BUTTON_SLOT),
                GamepadButton::South.as_input_key(),
            ],
        );
        actions.bind(PAUSE, [InputKey::key(key("p"))]);
        actions.bind(RESET, [InputKey::key(key("r"))]);
        actions.bind(SAVE, [InputKey::key(key("s"))]);
        actions.bind(LOAD, [InputKey::key(key("l"))]);

        let bounds = map.world_bounds();
        let physics = PlatformPhysics::default()
            .with_layers(LAYER_SOLID, LAYER_PLAYER, LAYER_SOLID)
            .with_bounds(bounds);
        let camera = CameraController::new(Camera2D::default())
            .with_target(spawn)
            .with_deadzone(48.0, 28.0)
            .with_smoothing(8.0)
            .with_bounds(bounds)
            .with_viewport(CANVAS_W as f32, CANVAS_H as f32);
        let mut world = Self {
            game: GameLoop::new(GameLoopConfig::default().fixed_step(1.0 / 120.0)).unwrap(),
            actions,
            gamepad: GamepadManager::with_stub(),
            touch: TouchControls::new()
                .with_stick(VirtualStick::new(STICK_CENTER, STICK_RADIUS))
                .with_button(VirtualButton::new(
                    JUMP_BUTTON_SLOT,
                    JUMP_BUTTON_CENTER,
                    JUMP_BUTTON_RADIUS,
                )),
            map,
            collision,
            player,
            hazards: hazard_shapes,
            camera,
            saves: SaveManager::new(MemoryBackend::new(), SAVE_VERSION),
            telemetry: Telemetry::new(TelemetryConfig::default().window(60)),
            spawn,
            body,
            physics,
            score: 0,
            best_score: 0,
            collected: 0,
            deaths: 0,
            elapsed_ms: 0,
            drawn: 0,
            message: "探索地图，收集水晶".to_owned(),
        };
        if let Ok(Some(data)) = world.saves.load::<SaveData>(SAVE_SLOT) {
            world.apply_save(data);
            world.message = "已恢复上次存档".to_owned();
        }
        world
    }

    /// 应用存档快照。
    fn apply_save(&mut self, data: SaveData) {
        self.body.position = [data.x, data.y];
        self.body.velocity = [0.0, 0.0];
        self.collision.update(
            self.player,
            self.body
                .collider(self.physics.body_layer, self.physics.body_mask),
        );
        self.score = data.score;
        self.best_score = data.best_score.max(data.score);
        self.collected = data.collected;
        self.camera = self.camera.clone().with_target(self.body.position);
    }

    /// 当前存档快照。
    fn snapshot(&self) -> SaveData {
        SaveData {
            best_score: self.best_score.max(self.score),
            score: self.score,
            x: self.body.position[0],
            y: self.body.position[1],
            collected: self.collected,
        }
    }

    /// 手动保存。
    fn save(&mut self) {
        match self.saves.save(SAVE_SLOT, &self.snapshot()) {
            Ok(()) => self.message = "已保存进度".to_owned(),
            Err(err) => self.message = format!("保存失败：{err}"),
        }
    }

    /// 手动读档。
    fn load(&mut self) {
        match self.saves.load::<SaveData>(SAVE_SLOT) {
            Ok(Some(data)) => {
                self.apply_save(data);
                self.message = "已读取存档".to_owned();
            }
            Ok(None) => self.message = "暂无存档".to_owned(),
            Err(err) => self.message = format!("读档失败：{err}"),
        }
    }

    /// 重开地图（清空已收集水晶并恢复出生点）。
    fn reset(&mut self) {
        self.game.reset();
        self.actions.clear();
        self.map = TileMap::from_json(&sample_map_json()).unwrap();
        self.collision = CollisionWorld::new(TILE as f32);
        self.map.add_tile_colliders(
            &mut self.collision,
            LAYER_SOLID,
            LAYER_PLAYER,
            Some("ground"),
        );
        self.map
            .add_object_colliders(&mut self.collision, LAYER_SOLID, LAYER_PLAYER, |object| {
                object.kind == "hazard"
            });
        self.body = PlatformBody::new(self.spawn, [PLAYER_HW, PLAYER_HH]);
        self.player = self
            .collision
            .insert(self.body.collider(LAYER_PLAYER, LAYER_SOLID));
        self.score = 0;
        self.collected = 0;
        self.deaths = 0;
        self.elapsed_ms = 0;
        self.camera = CameraController::new(Camera2D::default())
            .with_target(self.spawn)
            .with_deadzone(48.0, 28.0)
            .with_smoothing(8.0)
            .with_bounds(self.map.world_bounds())
            .with_viewport(CANVAS_W as f32, CANVAS_H as f32);
        self.message = "已重开地图".to_owned();
    }

    /// 推入一帧：帧级控制键、模拟推进与遥测记录。
    fn step(&mut self, frame_dt: f32) {
        let sim_start = Instant::now();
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
            self.telemetry.record(frame_dt, 0.0, 0, 0, 0.0);
            return;
        }
        // 把手柄设备快照同步进动作映射（DPad 移动、South 跳跃），与虚拟触屏/键鼠边沿在同一帧合并。
        let gamepad_snapshot = self.gamepad.poll_devices();
        self.gamepad
            .sync_actions(&mut self.actions, &gamepad_snapshot);
        // 把触屏/鼠标虚拟控件的按下/释放同步进动作映射，再推进固定步。
        self.touch.sync_actions(&mut self.actions);
        self.game.push_frame(frame_dt);
        let mut dropped = 0.0;
        loop {
            match self.game.step() {
                LoopTick::FixedUpdate { .. } => self.fixed_update(),
                LoopTick::Render { dropped: d, .. } => {
                    dropped = d;
                    break;
                }
                LoopTick::Throttled { .. } | LoopTick::Paused { .. } => break,
            }
        }
        // 输入边沿按帧消费一次：同一帧内所有固定步都观察到同一次 JustPressed/Held。
        self.actions.step();
        let sim_ms = sim_start.elapsed().as_secs_f32() * 1000.0;
        self.telemetry
            .record(frame_dt, sim_ms, 2, self.drawn as u32, dropped);
    }

    /// 单个固定步：输入 → 平台物理 → 收集 → 相机 → 计时。
    fn fixed_update(&mut self) {
        let dt = self.game.config().fixed_step;
        let axis = (self.actions.axis(LEFT, RIGHT) + self.touch.axis()[0]).clamp(-1.0, 1.0);
        let outcome = self.physics.step(
            dt,
            &mut self.body,
            PlatformInput {
                move_x: axis * MOVE_SPEED,
                move_y: 0.0,
                jump: self.actions.just_pressed(JUMP),
            },
            &mut self.collision,
            self.player,
        );
        self.collect_crystals();
        self.check_hazards();

        self.camera = self.camera.clone().with_target(self.body.position);
        self.camera.update(dt, self.game.rng());
        self.elapsed_ms = self.elapsed_ms.saturating_add((dt * 1000.0).round() as u32);
        if outcome.jumped {
            self.message = "跳跃！".to_owned();
        }
        // 帧级触发的保存/读档在第一个固定步消费，避免暂停时无响应。
        if self.actions.just_pressed(SAVE) {
            self.save();
        }
        if self.actions.just_pressed(LOAD) {
            self.load();
        }
    }

    /// 拾取水晶并自动存档。
    fn collect_crystals(&mut self) {
        let Some(layer_index) = self.map.layer_index("ground") else {
            return;
        };
        let rgpui_render::Layer::Tiles(layer) = &self.map.layers[layer_index] else {
            return;
        };
        let mut picked = Vec::new();
        for row in 0..layer.height {
            for col in 0..layer.width {
                if layer.tile(col, row) != Some(4) {
                    continue;
                }
                let cx = (col as f32 + 0.5) * TILE as f32;
                let cy = (row as f32 + 0.5) * TILE as f32;
                if (cx - self.body.position[0]).hypot(cy - self.body.position[1]) < 22.0 {
                    picked.push((col, row));
                }
            }
        }
        if picked.is_empty() {
            return;
        }
        if let rgpui_render::Layer::Tiles(layer) = &mut self.map.layers[layer_index] {
            for (col, row) in picked {
                layer.set_tile(col, row, 0);
                self.score += 10;
                self.collected += 1;
            }
        }
        self.best_score = self.best_score.max(self.score);
        self.camera.shake(2.5, 0.12);
        self.message = format!("水晶 +10 · 得分 {}", self.score);
        self.save();
    }

    /// 触碰尖刺时扣分并回到出生点。
    fn check_hazards(&mut self) {
        let player_shape = self.body.shape();
        if self
            .hazards
            .iter()
            .any(|shape| rgpui_render::intersect(player_shape, *shape).is_some())
        {
            self.deaths += 1;
            self.score = self.score.saturating_sub(5);
            self.body = PlatformBody::new(self.spawn, [PLAYER_HW, PLAYER_HH]);
            self.collision
                .update(self.player, self.body.collider(LAYER_PLAYER, LAYER_SOLID));
            self.camera.shake(7.0, 0.28);
            self.message = format!("碰到尖刺！扣分并回到出生点（{} 次）", self.deaths);
        }
    }

    /// 构建视差远景与主场景精灵批。
    fn build_batches(&self) -> (SpriteBatch, SpriteBatch) {
        let viewport = [CANVAS_W as f32, CANVAS_H as f32];
        let parallax = self.camera.parallax_camera(0.35);
        let mut bg = SpriteBatch::new(CANVAS_W, CANVAS_H);
        bg.extend(self.map.visible_sprites_in_layer(
            "stars",
            parallax,
            viewport,
            self.elapsed_ms,
            |gid| region_for_gid(&self.map, gid),
        ));
        let main = self.camera.camera();
        let mut batch = SpriteBatch::new(CANVAS_W, CANVAS_H);
        batch.extend(self.map.visible_sprites_in_layer(
            "ground",
            main,
            viewport,
            self.elapsed_ms,
            |gid| region_for_gid(&self.map, gid),
        ));
        // 角色脚底光晕与角色本体。
        batch.push(
            Sprite::new(GLOW)
                .position(self.body.position[0], self.body.position[1] + PLAYER_HH)
                .size(22.0, 6.0)
                .tint([8, 14, 32, 150])
                .z(4.0),
        );
        batch.push(
            Sprite::new(HERO)
                .position(self.body.position[0], self.body.position[1])
                .size(16.0, 24.0)
                .z(5.0),
        );
        (bg, batch)
    }

    /// 当前遥测快照。
    fn stats(&self) -> FrameStats {
        self.telemetry.stats()
    }
}

/// 共享状态。
struct DemoState {
    atlas: Option<Atlas>,
    world: Option<ExplorerWorld>,
    /// 画布在窗口中的逻辑矩形，用于指针坐标换算。
    canvas_bounds: Option<Bounds<Pixels>>,
    last: Option<Instant>,
    /// 窗口当前是否聚焦（失焦时主循环自动暂停）。
    focused: bool,
}

impl Default for DemoState {
    fn default() -> Self {
        Self {
            atlas: None,
            world: None,
            canvas_bounds: None,
            last: None,
            focused: true,
        }
    }
}

/// 承载核心 GPU 实例化绘制的自定义元素。
struct MapCanvas {
    state: Rc<RefCell<DemoState>>,
    style: StyleRefinement,
}

impl MapCanvas {
    fn paint_frame(&mut self, window: &mut Window, bounds: Bounds<Pixels>) {
        let now = Instant::now();
        let mut state = self.state.borrow_mut();
        state.canvas_bounds = Some(bounds);
        if state.atlas.is_none() {
            state.atlas = Some(build_atlas());
            let mut world = ExplorerWorld::new();
            world.game.set_focused(state.focused);
            state.world = Some(world);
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
        let (bg, batch) = world.build_batches();
        let clip = ClipRect {
            x: 0,
            y: 0,
            width: CANVAS_W,
            height: CANVAS_H,
        };
        let background = Some(rgpui::Hsla::from(rgba(0x0b1226ff)));
        let result = paint_batch(
            window,
            bounds,
            atlas,
            &bg,
            world.camera.parallax_camera(0.35),
            Some(clip),
            background,
        )
        .and_then(|_| {
            paint_batch(
                window,
                bounds,
                atlas,
                &batch,
                world.camera.camera(),
                Some(clip),
                None,
            )
        });
        match result {
            Ok(count) => world.drawn = count,
            Err(err) => eprintln!("瓦片地图绘制失败：{err}"),
        }
        paint_touch_overlay(window, bounds, &world.touch);
    }
}

/// 在画布上绘制虚拟摇杆与按钮（半透明叠加层，按画布逻辑坐标换算到窗口像素）。
fn paint_touch_overlay(window: &mut Window, bounds: Bounds<Pixels>, touch: &TouchControls) {
    let scale_x = bounds.size.width.as_f32() / CANVAS_W as f32;
    let scale_y = bounds.size.height.as_f32() / CANVAS_H as f32;
    let scale = scale_x.min(scale_y);
    if scale <= 0.0 {
        return;
    }
    let origin = [bounds.origin.x.as_f32(), bounds.origin.y.as_f32()];
    let quad = |center: [f32; 2], radius: f32, color: Hsla| PaintQuad {
        bounds: Bounds {
            origin: point(
                px(origin[0] + (center[0] - radius) * scale),
                px(origin[1] + (center[1] - radius) * scale),
            ),
            size: size(px(radius * 2.0 * scale), px(radius * 2.0 * scale)),
        },
        corner_radii: Corners::all(px(radius * scale)),
        background: color.into(),
        border_widths: Edges::default(),
        border_color: Hsla::from(rgba(0x00000000)),
        border_style: BorderStyle::default(),
    };
    if let Some(stick) = touch.stick() {
        window.paint_quad(quad(
            stick.center,
            stick.radius,
            Hsla::from(rgba(0xffffff24)),
        ));
        window.paint_quad(quad(
            stick.center,
            stick.radius * 0.72,
            Hsla::from(rgba(0xffffff14)),
        ));
        if let Some(knob) = touch.stick_knob() {
            let color = if touch.stick_active() {
                rgba(0x6fe0c8cc)
            } else {
                rgba(0xffffff66)
            };
            window.paint_quad(quad(knob, stick.radius * 0.38, Hsla::from(color)));
        }
    }
    let pressed = touch.pressed_buttons();
    for button in touch.buttons() {
        let active = pressed.contains(&button.slot);
        let color = if active {
            rgba(0x6fe0c8cc)
        } else {
            rgba(0xffffff30)
        };
        window.paint_quad(quad(button.center, button.radius, Hsla::from(color)));
        let inner = if active {
            rgba(0xffffff59)
        } else {
            rgba(0xffffff1f)
        };
        window.paint_quad(quad(button.center, button.radius * 0.62, Hsla::from(inner)));
    }
}

impl IntoElement for MapCanvas {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Styled for MapCanvas {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl Element for MapCanvas {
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
    ) {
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

/// 示例视图：键盘事件、状态与遥测 HUD。
struct TilemapDemo {
    state: Rc<RefCell<DemoState>>,
    focus: FocusHandle,
    /// 保持窗口激活观察者订阅存活。
    _activation: Subscription,
}

impl TilemapDemo {
    fn on_key(&mut self, key: InputKey, pressed: bool) {
        if let Some(world) = self.state.borrow_mut().world.as_mut() {
            if pressed {
                world.actions.press(key);
            } else {
                world.actions.release(key);
            }
        }
    }

    /// 把鼠标事件当作单指触摸转发给虚拟控件（桌面调试；画布坐标按当前矩形换算）。
    fn on_pointer(&mut self, phase: TouchPhase, position: rgpui::Point<Pixels>) {
        let mut state = self.state.borrow_mut();
        let Some(bounds) = state.canvas_bounds else {
            return;
        };
        let width = bounds.size.width.as_f32();
        let height = bounds.size.height.as_f32();
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        let x = (position.x.as_f32() - bounds.origin.x.as_f32()) * (CANVAS_W as f32 / width);
        let y = (position.y.as_f32() - bounds.origin.y.as_f32()) * (CANVAS_H as f32 / height);
        if let Some(world) = state.world.as_mut() {
            world.touch.handle_touch(TouchId(0), phase, [x, y]);
        }
    }
}

impl Render for TilemapDemo {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();
        let (score, best, collected, deaths, drawn, message, stats) = {
            let state = self.state.borrow();
            match state.world.as_ref() {
                Some(world) => (
                    world.score,
                    world.best_score,
                    world.collected,
                    world.deaths,
                    world.drawn,
                    world.message.clone(),
                    world.stats(),
                ),
                None => (0, 0, 0, 0, 0, String::new(), FrameStats::default()),
            }
        };
        let title: SharedString =
            format!("瓦片地图探索 · 得分 {score} · 最佳 {best} · {drawn} quads").into();
        div()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .p_4()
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
                    this.on_pointer(TouchPhase::Started, event.position);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, _cx| {
                this.on_pointer(TouchPhase::Moved, event.position);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _window, _cx| {
                    this.on_pointer(TouchPhase::Ended, event.position);
                }),
            )
            .child(div().text_lg().text_color(rgb(0xf4f6ff)).child(title))
            .child(
                MapCanvas {
                    state: Rc::clone(&self.state),
                    style: StyleRefinement::default(),
                }
                .w(px(CANVAS_W as f32))
                .h(px(CANVAS_H as f32))
                .rounded(px(12.0))
                .overflow_hidden(),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0x9aa4bf))
                    .child(format!("{message} · 水晶 {collected} · 受伤 {deaths}")),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0x6fe0c8))
                    .child(stats.summary_line()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0x6f7b9e))
                    .child("←/→ 或 A/D：移动 · 空格：跳跃 · P：暂停 · R：重开 · S：存档 · L：读档 · 鼠标/触屏：左下摇杆移动、右下按钮跳跃"),
            )
    }
}

fn main() {
    rgpui_platform::application().run(|cx: &mut App| {
        rgpui::theme::init(cx);
        let bounds = Bounds::centered(None, size(px(600.0), px(540.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("rgpui-render · 瓦片地图与相机".into()),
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
                            let mut state = state.borrow_mut();
                            let focused = window.is_window_active();
                            state.focused = focused;
                            if let Some(world) = state.world.as_mut() {
                                world.game.set_focused(focused);
                                if !focused {
                                    // 失焦时清空按键与触控捕获，避免恢复后粘键。
                                    world.actions.clear();
                                    world.touch.clear();
                                }
                            }
                        }
                    });
                    TilemapDemo {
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

    #[test]
    fn sample_map_parses_and_exports_colliders() {
        let map = TileMap::from_json(&sample_map_json()).unwrap();
        assert_eq!(map.world_bounds(), [0.0, 0.0, 768.0, 448.0]);
        assert_eq!(map.layer_index("stars"), Some(0));
        assert_eq!(map.layer_index("ground"), Some(1));
        assert_eq!(map.animated_gid(2, 0), 2);
        assert_eq!(
            map.animated_gid(2, 300),
            3,
            "水面第二帧为局部 ID 2，对应 GID 3"
        );
        let mut world = CollisionWorld::new(32.0);
        let tiles = map.add_tile_colliders(&mut world, LAYER_SOLID, LAYER_PLAYER, Some("ground"));
        assert_eq!(tiles.len(), MAP_W as usize * 2 + 5 + 5 + 5);
        let hazards = map.add_object_colliders(&mut world, LAYER_SOLID, LAYER_PLAYER, |o| {
            o.kind == "hazard"
        });
        assert_eq!(hazards.len(), 2);
    }

    #[test]
    fn crystals_are_reachable_by_jumping() {
        // 扫描起跳时机，确认至少一条常规跳跃路径能拾取水晶（避免不可达关卡）。
        let mut best = 0;
        for jump_frame in 0..120 {
            let mut world = ExplorerWorld::new();
            world.actions.press(InputKey::key(key("right")));
            for frame in 0..140 {
                if frame == jump_frame {
                    world.actions.press(InputKey::key(key("space")));
                } else if frame == jump_frame + 3 {
                    world.actions.release(InputKey::key(key("space")));
                }
                world.step(1.0 / 60.0);
            }
            best = best.max(world.collected);
        }
        assert!(best > 0, "应存在可通过跳跃拾取的水晶路径");
    }

    #[test]
    fn touch_controls_drive_stick_and_jump() {
        let mut world = ExplorerWorld::new();
        // 先落稳到地面（出生点距地面约 32px，需约 16 帧），确保跳跃边沿在着地时被消费。
        for _ in 0..40 {
            world.step(1.0 / 60.0);
        }
        assert!(world.body.on_ground);
        let stick = *world.touch.stick().unwrap();
        let button = world.touch.buttons()[0];
        let start_x = world.body.position[0];
        let stick_out = world.touch.handle_touch(
            TouchId(1),
            TouchPhase::Started,
            [stick.center[0] + stick.radius, stick.center[1]],
        );
        assert!(stick_out.captured);
        assert!(world.touch.axis()[0] > 0.9);
        let press = world
            .touch
            .handle_touch(TouchId(2), TouchPhase::Started, button.center);
        assert_eq!(press.pressed_button, Some(JUMP_BUTTON_SLOT));
        world.touch.sync_actions(&mut world.actions);
        assert!(world.actions.is_down(JUMP));
        assert!(world.actions.just_pressed(JUMP));
        for _ in 0..20 {
            world.step(1.0 / 60.0);
        }
        assert!(
            world.body.position[0] > start_x + 5.0,
            "摇杆应驱动角色向右移动: {} -> {}",
            start_x,
            world.body.position[0]
        );
        assert!(
            world.body.position[1] < world.spawn[1] - 5.0,
            "按钮应触发跳跃: {}",
            world.body.position[1]
        );
        let release = world
            .touch
            .handle_touch(TouchId(2), TouchPhase::Ended, button.center);
        assert_eq!(release.released_button, Some(JUMP_BUTTON_SLOT));
        let end = world.touch.handle_touch(
            TouchId(1),
            TouchPhase::Ended,
            [stick.center[0] + stick.radius, stick.center[1]],
        );
        assert!(end.captured);
        assert_eq!(world.touch.axis(), [0.0, 0.0]);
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
    fn gamepad_dpad_and_south_drive_player_move_and_jump() {
        let mut world = ExplorerWorld::new();
        // 先落稳到地面，确保跳跃边沿在着地时被消费。
        for _ in 0..40 {
            world.step(1.0 / 60.0);
        }
        assert!(world.body.on_ground);
        let start_x = world.body.position[0];
        let start_y = world.body.position[1];

        // 脚本设备：DPadRight 持续按住 + South（A）按住一帧后松开。
        let pad = ScriptedPad {
            snapshots: [
                Some(snap_with(GamepadButton::DpadRight)),
                Some(snap_with(GamepadButton::DpadRight)),
                Some(snap_with(GamepadButton::DpadRight)),
                Some({
                    let mut s = snap_with(GamepadButton::DpadRight);
                    s.buttons.insert(GamepadButton::South);
                    s
                }),
                Some(snap_with(GamepadButton::DpadRight)),
            ]
            .into_iter()
            .collect(),
        };
        let mut manager = GamepadManager::new();
        manager.add_device(Box::new(pad));
        world.gamepad = manager;

        for _ in 0..30 {
            world.step(1.0 / 60.0);
        }
        assert!(
            world.body.position[0] > start_x + 5.0,
            "DPadRight 应驱动角色右移: {} -> {}",
            start_x,
            world.body.position[0]
        );
        assert!(
            world.body.position[1] < start_y - 5.0,
            "South（A）应触发跳跃离地: {} -> {}",
            start_y,
            world.body.position[1]
        );
    }

    #[test]
    fn deterministic_input_replay_and_save_roundtrip() {
        fn run() -> (f32, f32, u32, u32, usize) {
            let mut world = ExplorerWorld::new();
            for frame in 0..180 {
                if frame > 10 && frame < 90 {
                    world.actions.press(InputKey::key(key("right")));
                } else if frame == 90 {
                    world.actions.release(InputKey::key(key("right")));
                }
                if frame == 40 {
                    world.actions.press(InputKey::key(key("space")));
                } else if frame == 45 {
                    world.actions.release(InputKey::key(key("space")));
                }
                world.step(1.0 / 60.0);
            }
            let (bg, batch) = world.build_batches();
            (
                world.body.position[0],
                world.body.position[1],
                world.score,
                world.collected,
                bg.len() + batch.len(),
            )
        }
        assert_eq!(run(), run());
        let (x, _y, score, collected, count) = run();
        assert!(
            x > 270.0 && x < 340.0,
            "按右 80 帧（1.33s）应按 140px/s 推进到约 298，实际 {x}"
        );
        assert!(count > 0);
        assert!(score >= collected * 10);

        let mut world = ExplorerWorld::new();
        world.save();
        let snapshot = world.snapshot();
        world.reset();
        assert_eq!(world.score, 0);
        world.load();
        assert_eq!(world.snapshot(), snapshot);
        assert_eq!(world.body.position, [snapshot.x, snapshot.y]);
    }
}
