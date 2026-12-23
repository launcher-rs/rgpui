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
/// 2D 碰撞：AABB / 圆 / OBB-SAT、射线与空间网格宽相。
pub mod collision;
/// 固定步长主循环与时间插值。
pub mod game_loop;
/// 轻量 2D 场景层：层级变换、可见性继承、z 序与场景栈。
pub mod scene;

pub use action::{
    ActionError, ActionId, ActionMap, ActionPhase, InputEvent, InputKey, InputKind, InputRecorder,
    InputReplay,
};
pub use collision::{
    Collider, ColliderId, CollisionWorld, Manifold, Ray, RayHit, Shape, SpatialGrid, intersect,
    raycast,
};
pub use game_loop::{GameLoop, GameLoopConfig, GameLoopError, LoopTick, Time};
pub use scene::{Node, NodeId, Scene, SceneError, SceneStack, Transform2D};
