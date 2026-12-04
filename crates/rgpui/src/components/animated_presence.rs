//! 进出场动画：内容在显示/隐藏时带淡入淡出 + 滑动过渡。
//!
//! 退场异步计时借 rune 的 presence 代际做栅栏：每次退场领一个 [`Attempt`]，
//! 重新显示或再次退场都会换发令牌，旧定时器回来时已被作废，不能把节点提前卸载。

use std::time::Duration;

use crate::animation::*;
use crate::machine::{Attempt, Seq};
use crate::*;

/// 进出场动画状态：管理可见性切换与退场计时。
pub struct AnimatedPresenceState {
    is_visible: bool,
    is_animating_out: bool,
    /// 动画 element id 的序号；每次可见性翻转 +1。
    version: usize,
    exit_duration: Duration,
    /// 退场令牌源。只有最新令牌的定时器能落位。
    exit_seq: Seq,
    /// 这一段可见性直接落位、不播动画：首帧挂载与退场中 revive。
    land_without_animation: bool,
}

impl AnimatedPresenceState {
    /// 创建状态，默认 300ms 退场时长。
    pub fn new() -> Self {
        Self {
            is_visible: false,
            is_animating_out: false,
            version: 0,
            exit_duration: NORMAL,
            exit_seq: Seq::default(),
            // 首帧挂载直接出现，不淡入（rune 的 first-mount 规则）。
            land_without_animation: true,
        }
    }

    /// 设置可见性：隐藏时先播退场动画再真正移除。
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if visible {
            if self.is_visible && !self.is_animating_out {
                return;
            }
            let land = self.land_without_animation || self.is_animating_out;
            self.is_visible = true;
            self.is_animating_out = false;
            self.version += 1;
            // 换发令牌：仍在路上的退场定时器从此作废。
            self.exit_seq.issue();
            // 首帧挂载、退场中 revive 都直接落位，不从 opacity 0 重新淡入。
            self.land_without_animation = land;
            cx.notify();
        } else {
            if !self.is_visible || self.is_animating_out {
                return;
            }
            self.is_animating_out = true;
            self.land_without_animation = false;
            self.version += 1;
            cx.notify();

            let attempt = self.exit_seq.issue();
            let duration = self.exit_duration;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(duration).await;
                _ = this.update(cx, |state, cx| state.finish_exit(attempt, cx));
            })
            .detach();
        }
    }

    /// 退场定时器回调用法：令牌必须仍是最新一次退场发放的。
    fn finish_exit(&mut self, attempt: Attempt, cx: &mut Context<Self>) {
        if attempt != self.exit_seq.current() || !self.is_animating_out {
            return;
        }
        self.is_visible = false;
        self.is_animating_out = false;
        cx.notify();
    }

    /// 判断当前是否可见。
    pub fn is_visible(&self) -> bool {
        self.is_visible
    }

    /// 判断是否正在退场动画中。
    pub fn is_animating_out(&self) -> bool {
        self.is_animating_out
    }

    /// 当前可见性是否应直接落位（首帧挂载 / 退场中 revive），不播进场动画。
    pub fn lands_without_animation(&self) -> bool {
        self.land_without_animation
    }
}

impl Default for AnimatedPresenceState {
    fn default() -> Self {
        Self::new()
    }
}

/// 进出场动画组件：由 `AnimatedPresenceState` 驱动淡入/淡出 + 滑入/滑出。
#[derive(IntoElement)]
pub struct AnimatedPresence {
    base: Div,
    id: ElementId,
    state: Entity<AnimatedPresenceState>,
    show: Option<bool>,
    enter_duration: Duration,
    exit_duration: Duration,
}

impl AnimatedPresence {
    /// 创建进出场动画组件。
    pub fn new(id: impl Into<ElementId>, state: Entity<AnimatedPresenceState>) -> Self {
        Self {
            base: div(),
            id: id.into(),
            state,
            show: None,
            enter_duration: NORMAL,
            exit_duration: FAST,
        }
    }

    /// 设置期望的可见状态（渲染时驱动状态切换）。
    pub fn show(mut self, visible: bool) -> Self {
        self.show = Some(visible);
        self
    }

    /// 设置进场动画时长。
    pub fn enter_duration(mut self, duration: Duration) -> Self {
        self.enter_duration = duration;
        self
    }

    /// 设置退场动画时长。
    pub fn exit_duration(mut self, duration: Duration) -> Self {
        self.exit_duration = duration;
        self
    }
}

impl RenderOnce for AnimatedPresence {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        if let Some(desired) = self.show {
            // 读锁只在判断期间持有，避免与下面的 update 在同一实体上借用重叠。
            let (needs_show, needs_hide) = {
                let state = self.state.read(cx);
                (
                    desired && !state.is_visible(),
                    !desired && state.is_visible() && !state.is_animating_out(),
                )
            };
            if needs_show || needs_hide {
                let exit_dur = self.exit_duration;
                self.state.update(cx, |state, cx| {
                    state.exit_duration = exit_dur;
                    state.set_visible(desired, cx);
                });
            }
        }

        let state = self.state.read(cx);
        let is_visible = state.is_visible();
        let is_animating_out = state.is_animating_out();
        let version = state.version;
        let lands_without_animation = state.lands_without_animation();

        if !is_visible && !is_animating_out {
            return div().into_any_element();
        }
        if lands_without_animation {
            // 首帧挂载 / 退场中 revive：直接落位，不从 opacity 0 弹出。
            return self.base.into_any_element();
        }

        let enter_dur = self.enter_duration;
        let exit_dur = self.exit_duration;
        let slide_offset = px(8.0);

        if is_animating_out {
            self.base
                .with_animation(
                    ElementId::Name(format!("{}-exit-{}", self.id, version).into()),
                    Animation::new(exit_dur).with_easing(ease_in_cubic),
                    move |el, delta| {
                        el.opacity(1.0 - delta)
                            .mt(lerp_pixels(px(0.0), slide_offset, delta))
                    },
                )
                .into_any_element()
        } else {
            self.base
                .with_animation(
                    ElementId::Name(format!("{}-enter-{}", self.id, version).into()),
                    Animation::new(enter_dur).with_easing(ease_out_cubic),
                    move |el, delta| {
                        el.opacity(delta)
                            .mt(lerp_pixels(slide_offset, px(0.0), delta))
                    },
                )
                .into_any_element()
        }
    }
}

impl Styled for AnimatedPresence {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl InteractiveElement for AnimatedPresence {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl StatefulInteractiveElement for AnimatedPresence {}

impl ParentElement for AnimatedPresence {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.base.extend(elements)
    }
}

#[cfg(test)]
mod tests {
    // 不能 `use super::*`：它带进来的 `crate::test` 会遮蔽内置 `#[test]`。
    use super::AnimatedPresenceState;
    use crate::{AppContext as _, TestAppContext};
    use std::time::Duration;

    fn setup(cx: &mut TestAppContext) -> crate::Entity<AnimatedPresenceState> {
        cx.new(|_| {
            let mut state = AnimatedPresenceState::new();
            state.exit_duration = Duration::from_millis(100);
            state
        })
    }

    /// 退场 → 重现 → 再退场：旧定时器到期时不能把第二次退场提前结束。
    #[test]
    fn stale_exit_timer_cannot_unmount_revived_node() {
        let mut cx = TestAppContext::single();
        let state = setup(&mut cx);

        cx.update_entity(&state, |state, cx| {
            state.set_visible(true, cx);
            state.set_visible(false, cx);
        });
        assert!(cx.read_entity(&state, |state, _| state.is_visible()
            && state.is_animating_out()));

        // 40ms 时重现（作废旧令牌），紧接着再次退场（发放新令牌）。
        cx.executor().advance_clock(Duration::from_millis(40));
        cx.run_until_parked();
        cx.update_entity(&state, |state, cx| state.set_visible(true, cx));
        cx.update_entity(&state, |state, cx| state.set_visible(false, cx));

        // 累计 110ms：旧定时器到期，但新退场仍在进行。
        cx.executor().advance_clock(Duration::from_millis(70));
        cx.run_until_parked();
        assert!(
            cx.read_entity(&state, |state, _| state.is_visible()
                && state.is_animating_out()),
            "过期定时器不应提前卸载节点"
        );

        // 累计 150ms：新定时器到期，才真正落位。
        cx.executor().advance_clock(Duration::from_millis(40));
        cx.run_until_parked();
        assert!(cx.read_entity(&state, |state, _| !state.is_visible()
            && !state.is_animating_out()));
    }

    /// 首帧挂载直接落位，不播进场动画。
    #[test]
    fn first_show_lands_without_animation() {
        let mut cx = TestAppContext::single();
        let state = setup(&mut cx);
        cx.update_entity(&state, |state, cx| state.set_visible(true, cx));
        assert!(cx.read_entity(&state, |state, _| state.is_visible()
            && state.lands_without_animation()));
    }

    #[test]
    fn revive_during_exit_lands_without_animation() {
        let mut cx = TestAppContext::single();
        let state = setup(&mut cx);
        cx.update_entity(&state, |state, cx| {
            state.set_visible(true, cx);
            state.set_visible(false, cx);
        });
        assert!(cx.read_entity(&state, |state, _| !state.lands_without_animation()));

        cx.update_entity(&state, |state, cx| state.set_visible(true, cx));
        assert!(cx.read_entity(&state, |state, _| state.is_visible()
            && state.lands_without_animation()));
    }

    /// 退场真正完成后再次进场，仍应走常规淡入。
    #[test]
    fn enter_after_completed_exit_is_animated() {
        let mut cx = TestAppContext::single();
        let state = setup(&mut cx);
        cx.update_entity(&state, |state, cx| {
            state.set_visible(true, cx);
            state.set_visible(false, cx);
        });
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        assert!(!cx.read_entity(&state, |state, _| state.is_visible()));

        cx.update_entity(&state, |state, cx| state.set_visible(true, cx));
        assert!(cx.read_entity(&state, |state, _| !state.lands_without_animation()));
    }

    /// 重现后不再退场：旧定时器也不能把节点隐藏。
    #[test]
    fn cancelled_exit_timer_does_not_hide_node() {
        let mut cx = TestAppContext::single();
        let state = setup(&mut cx);

        cx.update_entity(&state, |state, cx| {
            state.set_visible(true, cx);
            state.set_visible(false, cx);
        });
        cx.executor().advance_clock(Duration::from_millis(40));
        cx.run_until_parked();
        cx.update_entity(&state, |state, cx| state.set_visible(true, cx));
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();

        assert!(cx.read_entity(&state, |state, _| state.is_visible()
            && !state.is_animating_out()));
    }
}
