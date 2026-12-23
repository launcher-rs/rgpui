//! 小游戏运行时基础：固定步长主循环、时间插值与确定性随机。
//!
//! 先以 [`rgpui_render`](crate) 内模块形态落地，复用 [`crate::rng::DeterministicRng`]、
//! [`crate::sprite`] 与 [`crate::particle`]；后续若运行时层（碰撞/音频/瓦片地图）扩大，
//! 可独立拆为 `rgpui-play` crate。
//!
//! 主循环采用显式状态机（运行 / 暂停）与 effect 返回：调用方先在每帧推入真实 `dt`，
//! 再反复 `step()` 直到得到 [`LoopTick::Render`]，中间每个 [`LoopTick::FixedUpdate`]
//! 执行确定性模拟；失焦暂停时不累积时间，恢复后不补帧。

pub mod game_loop;
pub use game_loop::{GameLoop, GameLoopConfig, GameLoopError, LoopTick, Time};
