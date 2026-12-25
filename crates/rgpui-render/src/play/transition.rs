//! 场景转场：淡入淡出与四向滑动，显式 Outgoing → Incoming 状态机。
//!
//! 转场只负责计算「旧场景退场 / 新场景入场」的偏移与遮罩进度，不直接改场景栈；
//! 调用方在 [`TransitionFrame::switched`] 为真的那一固定步切换 [`super::scene::SceneStack`]
//! 的内容（此时画面完全被遮罩覆盖或新场景恰好滑入起点），在 [`TransitionFrame::completed`]
//! 时转场结束。所有输出均由固定步长确定性推进，可直接驱动渲染插值。

/// 滑动方向（场景整体移动的方向）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlideDirection {
    /// 向左滑动：新场景从右侧滑入。
    Left,
    /// 向右滑动：新场景从左侧滑入。
    Right,
    /// 向上滑动：新场景从下方滑入。
    Up,
    /// 向下滑动：新场景从上方滑入。
    Down,
}

impl SlideDirection {
    /// 归一化方向向量（屏幕坐标 y 向下）。
    pub fn unit(self) -> [f32; 2] {
        match self {
            Self::Left => [-1.0, 0.0],
            Self::Right => [1.0, 0.0],
            Self::Up => [0.0, -1.0],
            Self::Down => [0.0, 1.0],
        }
    }
}

/// 转场类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransitionKind {
    /// 淡出到遮罩色再淡入（遮罩颜色与绘制由调用方决定，按 `overlay_alpha` 混合）。
    Fade,
    /// 旧场景滑出、新场景从反方向滑入。
    Slide(SlideDirection),
}

/// 转场阶段。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TransitionPhase {
    /// 未在转场中。
    #[default]
    Idle,
    /// 旧场景退场（Fade 遮罩渐显 / Slide 旧场景滑出）。
    Outgoing,
    /// 新场景入场（Fade 遮罩渐隐 / Slide 新场景滑入）。
    Incoming,
}

/// 单步推进后的转场画面参数。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TransitionFrame {
    /// 当前阶段。
    pub phase: TransitionPhase,
    /// 旧场景偏移（视口归一化，`-1..=1`；Fade 恒为 0）。
    pub outgoing_offset: [f32; 2],
    /// 新场景偏移（视口归一化，`-1..=1`；Fade 恒为 0）。
    pub incoming_offset: [f32; 2],
    /// 遮罩不透明度 `0..=1`（Fade 用；Slide 也可用作暗场叠加）。
    pub overlay_alpha: f32,
    /// 本步是否刚跨入 Incoming 阶段：调用方应在此刻切换场景。
    pub switched: bool,
    /// 本步是否完成整个转场（回到 Idle）。
    pub completed: bool,
}

/// 场景转场状态机：`Idle → Outgoing → Incoming → Idle`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneTransition {
    kind: TransitionKind,
    duration: f32,
    phase: TransitionPhase,
    elapsed: f32,
}

impl Default for SceneTransition {
    fn default() -> Self {
        Self::new(TransitionKind::Fade, 0.3)
    }
}

impl SceneTransition {
    /// 创建转场；`duration` 为整个转场总时长（两段各占一半），负值按 0 处理。
    pub fn new(kind: TransitionKind, duration: f32) -> Self {
        Self {
            kind,
            duration: if duration.is_finite() {
                duration.max(0.0)
            } else {
                0.0
            },
            phase: TransitionPhase::Idle,
            elapsed: 0.0,
        }
    }

    /// 重新开始一次转场（覆盖进行中的转场）。
    pub fn start(&mut self, kind: TransitionKind, duration: f32) {
        *self = Self::new(kind, duration);
        self.phase = TransitionPhase::Outgoing;
    }

    /// 转场类型。
    pub fn kind(&self) -> TransitionKind {
        self.kind
    }

    /// 当前阶段。
    pub fn phase(&self) -> TransitionPhase {
        self.phase
    }

    /// 是否处于转场中。
    pub fn is_active(&self) -> bool {
        self.phase != TransitionPhase::Idle
    }

    /// 取消转场并回到 Idle。
    pub fn cancel(&mut self) {
        self.phase = TransitionPhase::Idle;
        self.elapsed = 0.0;
    }

    /// 推进一个固定步并返回本步的画面参数。
    ///
    /// 单步 `dt` 足够大时可跨越 Outgoing → Incoming 甚至直接完成；
    /// `switched` 与 `completed` 会在同一步同时为真。
    pub fn step(&mut self, dt: f32) -> TransitionFrame {
        if self.phase == TransitionPhase::Idle {
            return TransitionFrame::default();
        }
        let half = self.duration * 0.5;
        if half <= f32::EPSILON {
            self.phase = TransitionPhase::Idle;
            self.elapsed = 0.0;
            return TransitionFrame {
                switched: true,
                completed: true,
                ..TransitionFrame::default()
            };
        }
        let advance = if dt.is_finite() && dt > 0.0 { dt } else { 0.0 };
        let total = self.elapsed + advance;
        if total < half {
            self.elapsed = total;
            return self.frame_at();
        }
        match self.phase {
            TransitionPhase::Outgoing => {
                let leftover = total - half;
                self.phase = TransitionPhase::Incoming;
                if leftover >= half {
                    self.phase = TransitionPhase::Idle;
                    self.elapsed = 0.0;
                    return TransitionFrame {
                        switched: true,
                        completed: true,
                        ..TransitionFrame::default()
                    };
                }
                self.elapsed = leftover;
                let mut frame = self.frame_at();
                frame.switched = true;
                frame
            }
            TransitionPhase::Incoming => {
                self.phase = TransitionPhase::Idle;
                self.elapsed = 0.0;
                TransitionFrame {
                    completed: true,
                    ..TransitionFrame::default()
                }
            }
            TransitionPhase::Idle => TransitionFrame::default(),
        }
    }

    /// 按当前阶段与已用时间计算画面参数。
    fn frame_at(&self) -> TransitionFrame {
        let half = (self.duration * 0.5).max(f32::EPSILON);
        let progress = (self.elapsed / half).clamp(0.0, 1.0);
        let direction = match self.kind {
            TransitionKind::Fade => [0.0, 0.0],
            TransitionKind::Slide(direction) => direction.unit(),
        };
        let (overlay_alpha, outgoing_offset, incoming_offset) = match self.phase {
            TransitionPhase::Outgoing => (
                progress,
                [direction[0] * progress, direction[1] * progress],
                [-direction[0], -direction[1]],
            ),
            TransitionPhase::Incoming => (
                1.0 - progress,
                direction,
                [
                    -direction[0] * (1.0 - progress),
                    -direction[1] * (1.0 - progress),
                ],
            ),
            TransitionPhase::Idle => (0.0, [0.0, 0.0], [0.0, 0.0]),
        };
        TransitionFrame {
            phase: self.phase,
            outgoing_offset,
            incoming_offset,
            overlay_alpha,
            switched: false,
            completed: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: [f32; 2], expected: [f32; 2]) {
        assert!(
            (actual[0] - expected[0]).abs() < 1e-4 && (actual[1] - expected[1]).abs() < 1e-4,
            "实际 {actual:?}，期望 {expected:?}"
        );
    }

    #[test]
    fn fade_reaches_full_cover_at_switch_and_completes() {
        let mut transition = SceneTransition::new(TransitionKind::Fade, 1.0);
        assert!(!transition.is_active());
        assert_eq!(transition.step(0.5), TransitionFrame::default());

        transition.start(TransitionKind::Fade, 1.0);
        assert_eq!(transition.phase(), TransitionPhase::Outgoing);
        let first = transition.step(0.25);
        assert_eq!(first.phase, TransitionPhase::Outgoing);
        assert!((first.overlay_alpha - 0.5).abs() < 1e-4);
        assert!(!first.switched && !first.completed);
        assert_close(first.outgoing_offset, [0.0, 0.0]);

        // 跨过中点：切换场景，遮罩最浓（alpha = 1），进入 Incoming。
        let switched = transition.step(0.25);
        assert!(switched.switched && !switched.completed);
        assert_eq!(switched.phase, TransitionPhase::Incoming);
        assert!((switched.overlay_alpha - 1.0).abs() < 1e-4);

        let mid = transition.step(0.25);
        assert!((mid.overlay_alpha - 0.5).abs() < 1e-4);
        assert!(!mid.switched);

        let done = transition.step(0.25);
        assert!(done.completed && !done.switched);
        assert_eq!(done.phase, TransitionPhase::Idle);
        assert_eq!(done.overlay_alpha, 0.0);
        assert!(!transition.is_active());
    }

    #[test]
    fn slide_offsets_follow_direction() {
        let mut transition = SceneTransition::new(TransitionKind::Slide(SlideDirection::Left), 1.0);
        transition.start(TransitionKind::Slide(SlideDirection::Left), 1.0);
        let early = transition.step(0.25);
        // 旧场景向左滑出半个视口，新场景停在右侧待入场。
        assert_close(early.outgoing_offset, [-0.5, 0.0]);
        assert_close(early.incoming_offset, [1.0, 0.0]);
        let switch = transition.step(0.25);
        assert!(switch.switched);
        assert_close(switch.outgoing_offset, [-1.0, 0.0]);
        assert_close(switch.incoming_offset, [1.0, 0.0]);
        let incoming = transition.step(0.25);
        assert_eq!(incoming.phase, TransitionPhase::Incoming);
        assert_close(incoming.incoming_offset, [0.5, 0.0]);
        let done = transition.step(0.25);
        assert!(done.completed);

        // 向下滑动：旧场景向下（y 正），新场景从上方（y 负）滑入。
        let mut down = SceneTransition::new(TransitionKind::Slide(SlideDirection::Down), 0.4);
        down.start(TransitionKind::Slide(SlideDirection::Down), 0.4);
        let frame = down.step(0.1);
        assert_close(frame.outgoing_offset, [0.0, 0.5]);
        assert_close(frame.incoming_offset, [0.0, -1.0]);
    }

    #[test]
    fn large_step_and_zero_duration_finish_immediately() {
        let mut transition = SceneTransition::new(TransitionKind::Fade, 0.5);
        transition.start(TransitionKind::Fade, 0.5);
        let frame = transition.step(10.0);
        assert!(frame.switched && frame.completed);
        assert_eq!(frame.phase, TransitionPhase::Idle);
        assert!(!transition.is_active());

        let mut instant = SceneTransition::new(TransitionKind::Fade, 0.0);
        instant.start(TransitionKind::Fade, 0.0);
        let frame = instant.step(0.0);
        assert!(frame.switched && frame.completed);
        assert_eq!(instant.phase(), TransitionPhase::Idle);

        // 负时长与 NaN 时长按 0 处理，不 panic。
        let mut negative = SceneTransition::new(TransitionKind::Fade, -1.0);
        negative.start(TransitionKind::Fade, f32::NAN);
        assert!(negative.step(0.0).completed);
    }

    #[test]
    fn cancel_and_restart_mid_transition() {
        let mut transition = SceneTransition::new(TransitionKind::Fade, 1.0);
        transition.start(TransitionKind::Fade, 1.0);
        transition.step(0.25);
        transition.cancel();
        assert!(!transition.is_active());
        assert_eq!(transition.step(0.25), TransitionFrame::default());

        transition.start(TransitionKind::Slide(SlideDirection::Up), 0.6);
        let first = transition.step(0.15);
        assert_eq!(first.phase, TransitionPhase::Outgoing);
        assert_close(first.outgoing_offset, [0.0, -0.5]);
    }
}
