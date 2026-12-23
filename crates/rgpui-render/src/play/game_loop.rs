//! 固定步长主循环：与帧率解耦、渲染插值、失焦暂停与确定性随机。

use std::error::Error;
use std::fmt;

use crate::rng::DeterministicRng;

/// 固定步长主循环配置。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GameLoopConfig {
    /// 单次固定模拟步长（秒，必须大于 0；默认 1/60）。
    pub fixed_step: f32,
    /// 单帧真实时长上限（秒，防止挂起恢复后补帧螺旋；默认 0.25）。
    pub max_frame_dt: f32,
    /// 单帧最多执行的固定步数（默认 8）。
    pub max_steps_per_frame: u32,
    /// 窗口失焦时的策略（默认 [`BackgroundPolicy::Pause`]）。
    pub background: BackgroundPolicy,
    /// 确定性随机种子（默认固定非零常量）。
    pub seed: u64,
}

impl Default for GameLoopConfig {
    fn default() -> Self {
        Self {
            fixed_step: 1.0 / 60.0,
            max_frame_dt: 0.25,
            max_steps_per_frame: 8,
            background: BackgroundPolicy::default(),
            seed: 0x9E37_79B9_7F4A_7C15,
        }
    }
}

impl GameLoopConfig {
    /// 设置固定模拟步长。
    pub fn fixed_step(mut self, fixed_step: f32) -> Self {
        self.fixed_step = fixed_step;
        self
    }

    /// 设置单帧真实时长上限。
    pub fn max_frame_dt(mut self, max_frame_dt: f32) -> Self {
        self.max_frame_dt = max_frame_dt;
        self
    }

    /// 设置单帧最多执行的固定步数。
    pub fn max_steps_per_frame(mut self, max_steps_per_frame: u32) -> Self {
        self.max_steps_per_frame = max_steps_per_frame;
        self
    }

    /// 设置窗口失焦时的策略。
    pub fn background(mut self, background: BackgroundPolicy) -> Self {
        self.background = background;
        self
    }

    /// 设置确定性随机种子。
    pub fn seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// 校验配置合法性。
    pub fn validate(&self) -> Result<(), GameLoopError> {
        if !self.fixed_step.is_finite() || self.fixed_step <= 0.0 {
            return Err(GameLoopError::InvalidFixedStep);
        }
        if !self.max_frame_dt.is_finite() || self.max_frame_dt <= 0.0 {
            return Err(GameLoopError::InvalidMaxFrameDt);
        }
        if self.max_steps_per_frame == 0 {
            return Err(GameLoopError::InvalidMaxSteps);
        }
        if let BackgroundPolicy::Throttle(fps) = self.background {
            if !fps.is_finite() || fps <= 0.0 {
                return Err(GameLoopError::InvalidBackgroundPolicy);
            }
        }
        Ok(())
    }
}

/// 窗口失焦时主循环的策略。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum BackgroundPolicy {
    /// 失焦自动暂停模拟，重新聚焦后从空累积恢复（默认）。
    #[default]
    Pause,
    /// 失焦继续运行，但把推入帧时间按目标帧率合并降频（如 `30.0` 表示后台约 30 FPS）。
    Throttle(f32),
}

/// 主循环配置错误。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameLoopError {
    /// 固定步长必须为正的有限数。
    InvalidFixedStep,
    /// 单帧时长上限必须为正的有限数。
    InvalidMaxFrameDt,
    /// 单帧最多步数必须大于 0。
    InvalidMaxSteps,
    /// 后台降频目标帧率必须为正的有限数。
    InvalidBackgroundPolicy,
}

impl fmt::Display for GameLoopError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFixedStep => write!(f, "固定步长必须为正的有限数"),
            Self::InvalidMaxFrameDt => write!(f, "单帧时长上限必须为正的有限数"),
            Self::InvalidMaxSteps => write!(f, "单帧最多步数必须大于 0"),
            Self::InvalidBackgroundPolicy => write!(f, "后台降频目标帧率必须为正的有限数"),
        }
    }
}

impl Error for GameLoopError {}

/// 供模拟与渲染读取的时间快照。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Time {
    /// 已完成的模拟总时长（秒，等于 `tick * fixed_step`）。
    pub elapsed: f32,
    /// 已完成的固定步数。
    pub tick: u64,
    /// 固定模拟步长（秒）。
    pub fixed_step: f32,
    /// 渲染插值系数 `0..1`：在上一与当前固定步状态之间插值。
    pub alpha: f32,
    /// 是否处于失焦/暂停状态。
    pub paused: bool,
}

impl Time {
    /// 对标量在上一固定步与当前固定步之间插值。
    pub fn interpolate(&self, previous: f32, current: f32) -> f32 {
        previous + (current - previous) * self.alpha
    }

    /// 对二维位置（或尺寸）做插值。
    pub fn interpolate_point(&self, previous: [f32; 2], current: [f32; 2]) -> [f32; 2] {
        [
            self.interpolate(previous[0], current[0]),
            self.interpolate(previous[1], current[1]),
        ]
    }
}

/// `GameLoop::step` 返回的 effect：调用方据此执行模拟或渲染，不直接执行用户逻辑。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LoopTick {
    /// 推进一个固定步长；调用方保存上一状态后执行确定性模拟。
    FixedUpdate {
        /// 本次固定步的序号（从 1 开始）。
        tick: u64,
        /// 固定步长（秒）。
        dt: f32,
        /// 当前累积进度，供调试或即时插值参考。
        alpha: f32,
    },
    /// 本帧固定步长已追平，调用方按 `alpha` 插值渲染。
    Render {
        /// 渲染插值系数 `0..1`。
        alpha: f32,
        /// 因超出单帧步数预算被丢弃的累积时长（秒，正常为 0）。
        dropped: f32,
    },
    /// 失焦/暂停：不推进模拟，`alpha` 冻结。
    Paused {
        /// 暂停前最后的插值系数。
        alpha: f32,
    },
    /// 后台降频：本帧不渲染也不推进固定步，等待累积到目标帧率间隔。
    Throttled {
        /// 当前插值系数。
        alpha: f32,
    },
}

/// 暂停原因：区分主动暂停与窗口失焦自动暂停，避免重新聚焦时误恢复手动暂停。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseReason {
    /// 调用方主动暂停（如暂停菜单）。
    Manual,
    /// 窗口失焦自动暂停（重新激活时自动恢复）。
    Unfocused,
}

/// 主循环的显式状态：只保留当前状态下有效的字段。
#[derive(Clone, Debug)]
enum LoopState {
    /// 运行中：累积真实帧时间并按固定步长推进。
    Running {
        /// 当前帧钳制后的真实时长（秒）。
        frame_dt: f32,
        /// 尚未消费的累积时长（秒）。
        accumulator: f32,
        /// 本帧已执行的固定步数。
        steps: u32,
        /// 本帧因步数预算被丢弃的时长（秒）。
        dropped: f32,
        /// 本帧是否因后台降频跳过渲染。
        throttled: bool,
    },
    /// 失焦/暂停：丢弃累积时间，避免恢复时瞬间补帧。
    Paused {
        /// 进入暂停的原因。
        reason: PauseReason,
    },
}

/// 固定步长主循环：状态机 + 确定性随机源。
#[derive(Clone, Debug)]
pub struct GameLoop {
    config: GameLoopConfig,
    state: LoopState,
    focused: bool,
    /// 后台降频时累计的未消费帧时间（秒）。
    throttle_accum: f32,
    tick: u64,
    elapsed: f32,
    alpha: f32,
    rng: DeterministicRng,
}

impl GameLoop {
    /// 创建并校验主循环。
    pub fn new(config: GameLoopConfig) -> Result<Self, GameLoopError> {
        config.validate()?;
        Ok(Self {
            config,
            state: LoopState::Running {
                frame_dt: 0.0,
                accumulator: 0.0,
                steps: 0,
                dropped: 0.0,
                throttled: false,
            },
            focused: true,
            throttle_accum: 0.0,
            tick: 0,
            elapsed: 0.0,
            alpha: 0.0,
            rng: DeterministicRng::new(config.seed),
        })
    }

    /// 当前配置。
    pub fn config(&self) -> GameLoopConfig {
        self.config
    }

    /// 当前时间快照。
    pub fn time(&self) -> Time {
        Time {
            elapsed: self.elapsed,
            tick: self.tick,
            fixed_step: self.config.fixed_step,
            alpha: self.alpha,
            paused: self.is_paused(),
        }
    }

    /// 访问确定性随机源（供游戏逻辑、掉落、AI 等使用）。
    pub fn rng(&mut self) -> &mut DeterministicRng {
        &mut self.rng
    }

    /// 是否处于失焦/暂停状态。
    pub fn is_paused(&self) -> bool {
        matches!(self.state, LoopState::Paused { .. })
    }

    /// 暂停原因；运行中返回 `None`。
    pub fn pause_reason(&self) -> Option<PauseReason> {
        match self.state {
            LoopState::Paused { reason } => Some(reason),
            LoopState::Running { .. } => None,
        }
    }

    /// 窗口当前是否处于聚焦状态（默认 `true`）。
    pub fn is_focused(&self) -> bool {
        self.focused
    }

    /// 失焦或主动暂停：丢弃未消费的累积时间，冻结插值系数。
    ///
    /// 若当前是因失焦暂停，主动暂停会接管为 [`PauseReason::Manual`]，
    /// 这样重新聚焦时不会把手动暂停误恢复。
    pub fn pause(&mut self) {
        self.state = LoopState::Paused {
            reason: PauseReason::Manual,
        };
    }

    /// 恢复运行：从空累积重新开始，不补暂停期间的时间。
    pub fn resume(&mut self) {
        self.state = LoopState::Running {
            frame_dt: 0.0,
            accumulator: 0.0,
            steps: 0,
            dropped: 0.0,
            throttled: false,
        };
    }

    /// 把窗口焦点变化接到主循环：失焦时按 [`BackgroundPolicy`] 暂停或降频（不覆盖手动暂停），
    /// 重新聚焦时清空降频累积并仅恢复因失焦而暂停的循环。
    ///
    /// 在窗口激活观察者中调用：
    /// `cx.observe_window_activation(window, |this, window, _| this.game.set_focused(window.is_window_active()))`。
    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
        self.throttle_accum = 0.0;
        if focused {
            if matches!(
                self.state,
                LoopState::Paused {
                    reason: PauseReason::Unfocused
                }
            ) {
                self.resume();
            }
        } else if self.config.background == BackgroundPolicy::Pause
            && matches!(self.state, LoopState::Running { .. })
        {
            self.state = LoopState::Paused {
                reason: PauseReason::Unfocused,
            };
        }
    }

    /// 重置模拟时间、步数与随机源，用于确定性回放。
    pub fn reset(&mut self) {
        self.resume();
        self.tick = 0;
        self.elapsed = 0.0;
        self.alpha = 0.0;
        self.rng.reseed(self.config.seed);
    }

    /// 推入一帧真实经过时长（秒）；负值/非有限值视为 0，超过上限被钳制，暂停时忽略。
    ///
    /// 失焦且配置为 [`BackgroundPolicy::Throttle`] 时，把帧时间累积到目标帧率间隔
    /// 再一次性推入，间隔内 `step()` 返回 [`LoopTick::Throttled`]（不渲染、不推进固定步）。
    pub fn push_frame(&mut self, frame_dt: f32) {
        if let LoopState::Running {
            frame_dt: slot,
            accumulator,
            steps,
            dropped,
            throttled,
        } = &mut self.state
        {
            *throttled = false;
            let mut clamped = if frame_dt.is_finite() && frame_dt > 0.0 {
                frame_dt.min(self.config.max_frame_dt)
            } else {
                0.0
            };
            if !self.focused {
                if let BackgroundPolicy::Throttle(fps) = self.config.background {
                    self.throttle_accum += clamped;
                    let interval = 1.0 / fps;
                    if self.throttle_accum < interval {
                        *slot = 0.0;
                        *steps = 0;
                        *dropped = 0.0;
                        *throttled = true;
                        return;
                    }
                    clamped = self.throttle_accum.min(self.config.max_frame_dt);
                    self.throttle_accum = 0.0;
                }
            }
            *slot = clamped;
            *accumulator += clamped;
            *steps = 0;
            *dropped = 0.0;
        }
    }

    /// 推进一步，返回 [`LoopTick`] effect；调用方在收到 [`LoopTick::Render`] 或
    /// [`LoopTick::Paused`] 前持续调用并执行固定步模拟。
    pub fn step(&mut self) -> LoopTick {
        let LoopState::Running {
            accumulator,
            steps,
            dropped,
            throttled,
            ..
        } = &mut self.state
        else {
            return LoopTick::Paused { alpha: self.alpha };
        };

        let fixed = self.config.fixed_step;
        if *accumulator >= fixed && *steps < self.config.max_steps_per_frame {
            *accumulator -= fixed;
            *steps += 1;
            self.tick += 1;
            self.elapsed += fixed;
            self.alpha = (*accumulator / fixed).clamp(0.0, 1.0);
            return LoopTick::FixedUpdate {
                tick: self.tick,
                dt: fixed,
                alpha: self.alpha,
            };
        }

        if *throttled {
            *throttled = false;
            return LoopTick::Throttled { alpha: self.alpha };
        }

        // 单帧步数达到预算仍有剩余累积时间：丢弃余量，防止死亡螺旋。
        if *accumulator >= fixed {
            *dropped = *accumulator;
            *accumulator = 0.0;
            self.alpha = 0.0;
        }
        LoopTick::Render {
            alpha: self.alpha,
            dropped: *dropped,
        }
    }

    /// 单次消费一帧：反复执行固定步模拟闭包，返回最终渲染 effect。
    pub fn advance(&mut self, frame_dt: f32, mut simulate: impl FnMut(&Time)) -> LoopTick {
        self.push_frame(frame_dt);
        loop {
            match self.step() {
                LoopTick::FixedUpdate { .. } => simulate(&self.time()),
                other => return other,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_configs() {
        let base = GameLoopConfig::default();
        assert_eq!(
            GameLoop::new(base.fixed_step(0.0)).unwrap_err(),
            GameLoopError::InvalidFixedStep
        );
        assert_eq!(
            GameLoop::new(base.fixed_step(f32::NAN)).unwrap_err(),
            GameLoopError::InvalidFixedStep
        );
        assert_eq!(
            GameLoop::new(base.max_frame_dt(-1.0)).unwrap_err(),
            GameLoopError::InvalidMaxFrameDt
        );
        assert_eq!(
            GameLoop::new(base.max_steps_per_frame(0)).unwrap_err(),
            GameLoopError::InvalidMaxSteps
        );
        assert_eq!(
            GameLoop::new(base.background(BackgroundPolicy::Throttle(0.0))).unwrap_err(),
            GameLoopError::InvalidBackgroundPolicy
        );
        assert_eq!(
            GameLoop::new(base.background(BackgroundPolicy::Throttle(f32::NAN))).unwrap_err(),
            GameLoopError::InvalidBackgroundPolicy
        );
        assert!(GameLoop::new(base.background(BackgroundPolicy::Throttle(30.0))).is_ok());
        assert!(GameLoop::new(base).is_ok());
    }

    #[test]
    fn fixed_steps_decouple_simulation_from_frame_rate() {
        // 0.125 与 1/32、1/16 均为二进制精确值，避免帧边界浮点误差干扰断言。
        let cfg = GameLoopConfig::default()
            .fixed_step(0.125)
            .max_frame_dt(1.0);
        let mut loop_a = GameLoop::new(cfg).unwrap();
        let mut loop_b = GameLoop::new(cfg).unwrap();
        let mut observed_a = Vec::new();
        let mut observed_b = Vec::new();
        // 32Hz × 64 帧与 16Hz × 32 帧都是 2s，应恰好 16 个固定步。
        for _ in 0..64 {
            loop_a.advance(1.0 / 32.0, |time| observed_a.push(time.tick));
        }
        for _ in 0..32 {
            loop_b.advance(1.0 / 16.0, |time| observed_b.push(time.tick));
        }
        let expected: Vec<u64> = (1..=16).collect();
        assert_eq!(observed_a, expected);
        assert_eq!(observed_b, expected);
        assert_eq!(loop_a.time().elapsed, 2.0);
        assert_eq!(loop_b.time().elapsed, 2.0);
    }

    #[test]
    fn render_alpha_interpolates_between_fixed_states() {
        let mut game = GameLoop::new(GameLoopConfig::default().fixed_step(0.125)).unwrap();
        game.push_frame(0.1875);
        match game.step() {
            LoopTick::FixedUpdate { tick, dt, alpha } => {
                assert_eq!(tick, 1);
                assert_eq!(dt, 0.125);
                assert!((alpha - 0.5).abs() < 1e-6, "实际 alpha：{alpha}");
            }
            other => panic!("应返回 FixedUpdate，实际 {other:?}"),
        }
        match game.step() {
            LoopTick::Render { alpha, dropped } => {
                assert!((alpha - 0.5).abs() < 1e-6);
                assert_eq!(dropped, 0.0);
            }
            other => panic!("应返回 Render，实际 {other:?}"),
        }
        assert_eq!(game.time().interpolate(10.0, 20.0), 15.0);
        assert_eq!(
            game.time().interpolate_point([0.0, 2.0], [4.0, 6.0]),
            [2.0, 4.0]
        );
    }

    #[test]
    fn pause_and_resume_discard_accumulated_time() {
        let mut game = GameLoop::new(GameLoopConfig::default().fixed_step(0.1)).unwrap();
        game.push_frame(0.09);
        game.pause();
        assert_eq!(game.step(), LoopTick::Paused { alpha: 0.0 });
        game.push_frame(10.0);
        assert_eq!(game.step(), LoopTick::Paused { alpha: 0.0 });
        game.resume();
        assert_eq!(
            game.step(),
            LoopTick::Render {
                alpha: 0.0,
                dropped: 0.0
            }
        );
        assert_eq!(game.time().tick, 0);
    }

    #[test]
    fn frame_dt_is_clamped_and_budget_excess_is_dropped() {
        let cfg = GameLoopConfig::default()
            .fixed_step(0.1)
            .max_frame_dt(0.5)
            .max_steps_per_frame(2);
        let mut game = GameLoop::new(cfg).unwrap();
        game.push_frame(10.0); // 钳制到 0.5s，预算仅 2 步（0.2s）
        assert!(matches!(game.step(), LoopTick::FixedUpdate { tick: 1, .. }));
        assert!(matches!(game.step(), LoopTick::FixedUpdate { tick: 2, .. }));
        match game.step() {
            LoopTick::Render { alpha, dropped } => {
                assert_eq!(alpha, 0.0);
                assert!((dropped - 0.3).abs() < 1e-5, "实际丢弃：{dropped}");
            }
            other => panic!("应返回 Render，实际 {other:?}"),
        }
        assert_eq!(game.time().tick, 2);
        assert!((game.time().elapsed - 0.2).abs() < 1e-6);

        game.push_frame(f32::NAN);
        assert_eq!(
            game.step(),
            LoopTick::Render {
                alpha: 0.0,
                dropped: 0.0
            }
        );
    }

    #[test]
    fn focus_loss_pauses_and_restores_only_auto_pause() {
        let mut game = GameLoop::new(GameLoopConfig::default().fixed_step(0.1)).unwrap();
        assert!(game.is_focused());
        assert_eq!(game.pause_reason(), None);
        game.push_frame(0.05);
        game.set_focused(false);
        assert!(!game.is_focused());
        assert_eq!(game.pause_reason(), Some(PauseReason::Unfocused));
        assert_eq!(game.step(), LoopTick::Paused { alpha: 0.0 });
        // 失焦期间推入的帧被忽略，重新聚焦后不补帧。
        game.push_frame(5.0);
        game.set_focused(true);
        assert_eq!(game.pause_reason(), None);
        assert_eq!(
            game.step(),
            LoopTick::Render {
                alpha: 0.0,
                dropped: 0.0
            }
        );
        // 手动暂停后失焦/重新聚焦不会自动恢复。
        game.pause();
        game.set_focused(false);
        game.set_focused(true);
        assert_eq!(game.pause_reason(), Some(PauseReason::Manual));
        assert!(game.is_paused());
        // 失焦自动暂停期间调用 pause 会接管为 Manual，重新聚焦仍保持暂停。
        game.resume();
        game.set_focused(false);
        assert_eq!(game.pause_reason(), Some(PauseReason::Unfocused));
        game.pause();
        game.set_focused(true);
        assert_eq!(game.pause_reason(), Some(PauseReason::Manual));
        game.resume();
        assert_eq!(game.pause_reason(), None);
        assert!(!game.is_paused());
    }

    #[test]
    fn background_throttle_reduces_unfocused_steps() {
        let cfg = GameLoopConfig::default()
            .fixed_step(0.1)
            .max_frame_dt(1.0)
            .background(BackgroundPolicy::Throttle(10.0));
        let mut game = GameLoop::new(cfg).unwrap();
        game.set_focused(false);
        assert!(!game.is_paused(), "降频策略下失焦不应暂停");
        let mut throttled = 0;
        let mut rendered = 0;
        for _ in 0..60 {
            game.push_frame(1.0 / 60.0);
            loop {
                match game.step() {
                    LoopTick::FixedUpdate { .. } => {}
                    LoopTick::Render { .. } => {
                        rendered += 1;
                        break;
                    }
                    LoopTick::Throttled { .. } => {
                        throttled += 1;
                        break;
                    }
                    LoopTick::Paused { .. } => panic!("降频策略下不应暂停"),
                }
            }
        }
        // 1s / 10fps ≈ 10 次实际渲染，其余帧被降频跳过；模拟仍前进 10 个固定步。
        assert_eq!(game.time().tick, 10);
        assert!((9..=11).contains(&rendered), "实际渲染次数：{rendered}");
        assert!((49..=51).contains(&throttled), "实际跳过次数：{throttled}");
        // 重新聚焦后恢复逐帧正常推进，不残留降频累积。
        game.set_focused(true);
        for _ in 0..8 {
            game.advance(1.0 / 60.0, |_| {});
        }
        assert_eq!(game.time().tick, 11);
    }

    #[test]
    fn reset_restores_time_and_deterministic_rng() {
        let mut game = GameLoop::new(GameLoopConfig::default().seed(123)).unwrap();
        game.advance(1.0 / 60.0, |_| {});
        let first: Vec<u64> = (0..4).map(|_| game.rng().next_u64()).collect();
        game.reset();
        assert_eq!(game.time().tick, 0);
        assert_eq!(game.time().elapsed, 0.0);
        let replay: Vec<u64> = (0..4).map(|_| game.rng().next_u64()).collect();
        assert_eq!(first, replay);
    }
}
