//! 小游戏运行时基础：固定步长主循环、场景树、输入映射与 2D 碰撞。
//!
//! 先以 [`rgpui_render`](crate) 内模块形态落地，复用 [`crate::rng::DeterministicRng`]、
//! [`crate::sprite`] 与 [`crate::particle`]；后续若运行时层（音频/瓦片地图）扩大，
//! 可独立拆为 `rgpui-play` crate。
//!
//! 主循环采用显式状态机（运行 / 暂停）与 effect 返回：调用方先在每帧推入真实 `dt`，
//! 再反复 `step()` 直到得到 [`LoopTick::Render`]，中间每个 [`LoopTick::FixedUpdate`]
//! 执行确定性模拟；失焦暂停时不累积时间，恢复后不补帧。

/// 输入动作映射：键鼠/手柄统一动作、重绑定与确定性回放。
pub mod action;
/// 相机控制：死区跟随、平滑、边界钳制、确定性震屏与视差层。
pub mod camera;
/// 2D 碰撞：AABB / 圆 / OBB-SAT、射线与空间网格宽相。
pub mod collision;
/// 轻量组件表：按节点挂载组件、双组件查询与实体清理。
pub mod components;
/// 调试工具：性能 HUD 与确定性输入回放调试器。
pub mod debug;
/// 2D 刚体动力学：确定性顺序冲量解算（弹性 + 摩擦 + 角冲量 + 位置修正）。
pub mod dynamics;
/// 固定步长主循环与时间插值。
pub mod game_loop;
/// 手柄输入抽象：设备快照、多设备聚合与边沿同步到动作映射（零依赖，真实后端由未来 crate 实现）。
pub mod gamepad;
/// 平台角色物理：按轴最大分离、贴地探测与确定性跳跃。
pub mod physics;
/// 版本化存档：校验和、顺序迁移、原子写入与内存/文件后端。
pub mod save;
/// 轻量 2D 场景层：层级变换、可见性继承、z 序与场景栈。
pub mod scene;
/// 帧遥测：FPS、帧时间分布、模拟耗时与绘制计数。
pub mod telemetry;
/// Tiled JSON 瓦片地图：图层、动画瓦片、视口剔除与碰撞导出。
pub mod tilemap;
/// 虚拟触屏控件：虚拟摇杆、触屏按钮与多指捕获。
pub mod touch;
/// 场景转场：淡入淡出与四向滑动。
pub mod transition;

pub use action::{
    ActionError, ActionId, ActionMap, ActionPhase, InputEvent, InputKey, InputKind, InputRecorder,
    InputReplay,
};
pub use camera::CameraController;
pub use collision::{
    Collider, ColliderId, CollisionWorld, ContactManifold, ContactPoint, Manifold, Ray, RayHit,
    Shape, SpatialGrid, contact_manifold, intersect, raycast,
};
pub use components::{ComponentTable, ComponentWorld};
pub use debug::{DebugHud, HudConfig, HudMetric, ReplayDebugger, ReplayState, ReplayStep};
pub use dynamics::{DynamicsOutcome, DynamicsWorld, RigidBody, RigidBodyId};
pub use game_loop::{
    BackgroundPolicy, GameLoop, GameLoopConfig, GameLoopError, LoopTick, PauseReason, Time,
};
pub use gamepad::{
    GamepadAxis, GamepadButton, GamepadDevice, GamepadManager, GamepadSnapshot, StubGamepad,
};
pub use physics::{
    Locomotion, MovingPlatform, PlatformBody, PlatformInput, PlatformOutcome, PlatformPhysics,
    SlopeDirection,
};
pub use save::{
    FileBackend, MemoryBackend, Migration, SAVE_EXTENSION, SAVE_MAGIC, SaveBackend, SaveError,
    SaveFormat, SaveManager, checksum, validate_slot,
};
pub use scene::{Node, NodeId, Scene, SceneError, SceneStack, Transform2D};
pub use telemetry::{FrameStats, Telemetry, TelemetryConfig};
pub use tilemap::{
    GID_FLAGS, GID_FLIP_D, GID_FLIP_H, GID_FLIP_V, GidInfo, GroupLayer, ImageLayer, Layer,
    MapObject, ObjectLayer, ObjectShape, StaggerAxis, StaggerIndex, TileAnimationFrame, TileChunk,
    TileDef, TileImage, TileLayerData, TileMap, TileMapError, TileOrientation, TileProperty,
    Tileset, WangColor, WangId, WangSet, WangTile,
};
pub use touch::{TouchControls, TouchOutcome, VirtualButton, VirtualStick};
pub use transition::{
    SceneTransition, SlideDirection, TransitionFrame, TransitionKind, TransitionPhase,
};
