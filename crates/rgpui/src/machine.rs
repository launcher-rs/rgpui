//! 显式状态机原语：`Attempt` 栅栏令牌。
//!
//! 借鉴 rune 的做法，但不引入它的 `Tx`/调度器。异步回复、平台对话框或定时器
//! 回来时带着当初发放的 [`Attempt`]；状态里已经换成了新的 `Attempt`，就说明
//! 这是过期回复，原样丢弃即可。
//!
//! ```
//! use rgpui::machine::{Attempt, Seq};
//!
//! #[derive(Default)]
//! struct Timer {
//!     seq: Seq,
//!     armed: Option<Attempt>,
//! }
//!
//! impl Timer {
//!     fn arm(&mut self) -> Attempt {
//!         let attempt = self.seq.issue();
//!         self.armed = Some(attempt);
//!         attempt
//!     }
//!
//!     /// 只有仍是最新一次的定时器能落地。
//!     fn fire(&mut self, attempt: Attempt) -> bool {
//!         if self.armed != Some(attempt) {
//!             return false;
//!         }
//!         self.armed = None;
//!         true
//!     }
//! }
//!
//! let mut timer = Timer::default();
//! let stale = timer.arm();
//! let fresh = timer.arm();
//! assert!(!timer.fire(stale));
//! assert!(timer.fire(fresh));
//! ```

/// 异步请求、平台对话框或定时器的栅栏令牌。
///
/// 发起方保存它，回复时原样带回；状态里已经换成了新的 `Attempt` 就说明
/// 这是过期回复，丢弃即可。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Attempt(u32);

impl Attempt {
    /// 令牌的数值（仅用于日志/调试）。
    pub fn get(self) -> u32 {
        self.0
    }
}

/// 单调发放 [`Attempt`] 的序号源。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Seq(u32);

impl Seq {
    /// 发放一个与之前都不同的令牌（`u32` 回绕后才会重复）。
    ///
    /// 刻意不实现 `Iterator::next`：它总是有下一个令牌，返回 `Attempt` 而不是
    /// `Option<Attempt>`。
    pub fn issue(&mut self) -> Attempt {
        self.0 = self.0.wrapping_add(1);
        Attempt(self.0)
    }

    /// 最近一次发放的令牌。
    pub fn current(self) -> Attempt {
        Attempt(self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attempts_are_distinct_and_current_tracks_last() {
        let mut seq = Seq::default();
        let first = seq.issue();
        let second = seq.issue();
        assert_ne!(first, second);
        assert_eq!(seq.current(), second);
    }

    #[test]
    fn only_current_attempt_wins() {
        let mut seq = Seq::default();
        let stale = seq.issue();
        let fresh = seq.issue();
        assert_ne!(seq.current(), stale);
        assert_eq!(seq.current(), fresh);
    }
}
