//! 动画列表：列表项增删时自动播放进出场动画。

use std::collections::HashSet;
use std::time::Duration;

use crate::animation::*;
use crate::machine::{Attempt, Seq};
use crate::*;

/// 列表项动画阶段。阶段自带令牌：定时器回来时只认自己 key 上的同令牌，
/// 避免「退场中的 key 重现后被旧定时器删掉」这类过期回调（rune presence 代际）。
#[derive(Clone, PartialEq, Eq, Hash)]
enum ItemPhase {
    /// 进场中，携带本次进场的令牌。
    Entering(Attempt),
    /// 正常显示。
    Present,
    /// 退场中，携带本次退场的令牌。
    Exiting(Attempt),
}

/// 动画列表状态：跟踪各项阶段并定时推进退场/进场完成。
pub struct AnimatedListState {
    keys: Vec<SharedString>,
    phases: Vec<(SharedString, ItemPhase)>,
    version: usize,
    enter_duration: Duration,
    exit_duration: Duration,
    /// 阶段令牌源。
    phase_seq: Seq,
    /// 首帧挂载的键直接落位，不播进场动画（rune first-mount 规则）。
    initialized: bool,
}

impl AnimatedListState {
    /// 创建状态。
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self {
            keys: Vec::new(),
            phases: Vec::new(),
            version: 0,
            enter_duration: NORMAL,
            exit_duration: FAST,
            phase_seq: Seq::default(),
            initialized: false,
        }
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

    /// 设置新的键集合，自动为新增项标记进场、移除项标记退场。
    pub fn set_keys(&mut self, new_keys: Vec<SharedString>, cx: &mut Context<Self>) {
        let entering: HashSet<SharedString> = {
            let old_set: HashSet<&SharedString> = self.keys.iter().collect();
            new_keys
                .iter()
                .filter(|k| !old_set.contains(k))
                .cloned()
                .collect()
        };
        let new_set: HashSet<&SharedString> = new_keys.iter().collect();
        let has_exiting = self.keys.iter().any(|k| !new_set.contains(k));

        if entering.is_empty() && !has_exiting {
            self.keys = new_keys;
            return;
        }

        let first = !self.initialized;
        self.initialized = true;
        self.version += 1;

        let mut new_phases: Vec<(SharedString, ItemPhase)> = Vec::new();
        let mut pending_exit: Vec<(SharedString, Attempt)> = Vec::new();
        let mut pending_enter: Vec<(SharedString, Attempt)> = Vec::new();

        for (key, phase) in &self.phases {
            if !new_set.contains(key) {
                // 请求移除：已在退场就沿用原令牌，否则新发令牌并开始退场。
                let next = match phase {
                    ItemPhase::Exiting(attempt) => ItemPhase::Exiting(*attempt),
                    _ => {
                        let attempt = self.phase_seq.issue();
                        pending_exit.push((key.clone(), attempt));
                        ItemPhase::Exiting(attempt)
                    }
                };
                new_phases.push((key.clone(), next));
                continue;
            }
            // 退场中重现：直接落位，不重新淡入（rune revive 规则）。
            let next = match phase {
                ItemPhase::Exiting(_) => ItemPhase::Present,
                other => other.clone(),
            };
            new_phases.push((key.clone(), next));
        }

        for key in &new_keys {
            // 退场中 revive 的 key 已在上面落位为 Present，不能再插一条。
            if !entering.contains(key) || new_phases.iter().any(|(k, _)| k == key) {
                continue;
            }
            let insert_pos = new_phases
                .iter()
                .position(|(k, _)| {
                    let key_idx = new_keys.iter().position(|nk| nk == key).unwrap_or(0);
                    let k_idx = new_keys.iter().position(|nk| nk == k).unwrap_or(0);
                    k_idx > key_idx
                })
                .unwrap_or(new_phases.len());
            let phase = if first {
                ItemPhase::Present
            } else {
                let attempt = self.phase_seq.issue();
                pending_enter.push((key.clone(), attempt));
                ItemPhase::Entering(attempt)
            };
            new_phases.insert(insert_pos, (key.clone(), phase));
        }

        self.phases = new_phases;
        self.keys = new_keys;
        cx.notify();

        let exit_dur = self.exit_duration;
        for (key, attempt) in pending_exit {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(exit_dur).await;
                _ = this.update(cx, |state, cx| state.finish_exit(&key, attempt, cx));
            })
            .detach();
        }

        let enter_dur = self.enter_duration;
        for (key, attempt) in pending_enter {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(enter_dur).await;
                _ = this.update(cx, |state, cx| state.finish_enter(&key, attempt, cx));
            })
            .detach();
        }
    }

    /// 退场定时器回调：只移除仍持有同一令牌的项。
    fn finish_exit(&mut self, key: &SharedString, attempt: Attempt, cx: &mut Context<Self>) {
        if !self
            .phases
            .iter()
            .any(|(k, phase)| k == key && *phase == ItemPhase::Exiting(attempt))
        {
            return;
        }
        self.phases.retain(|(k, _)| k != key);
        cx.notify();
    }

    /// 进场定时器回调：只落地仍持有同一令牌的项。
    fn finish_enter(&mut self, key: &SharedString, attempt: Attempt, cx: &mut Context<Self>) {
        let Some((_, phase)) = self
            .phases
            .iter_mut()
            .find(|(k, phase)| k == key && *phase == ItemPhase::Entering(attempt))
        else {
            return;
        };
        *phase = ItemPhase::Present;
        cx.notify();
    }

    /// 返回当前可见项（key, 是否进场, 是否退场）。
    pub fn visible_keys(&self) -> Vec<(SharedString, bool, bool)> {
        self.phases
            .iter()
            .map(|(key, phase)| {
                let entering = matches!(*phase, ItemPhase::Entering(_));
                let exiting = matches!(*phase, ItemPhase::Exiting(_));
                (key.clone(), entering, exiting)
            })
            .collect()
    }

    /// 返回变更版本号（用于区分动画 ID）。
    pub fn version(&self) -> usize {
        self.version
    }
}

/// 动画列表组件：用 `child_keyed` 注册项，状态驱动进出场动画。
#[derive(IntoElement)]
pub struct AnimatedList {
    id: ElementId,
    state: Entity<AnimatedListState>,
    children_map: Vec<(SharedString, AnyElement)>,
    style: StyleRefinement,
}

impl AnimatedList {
    /// 创建动画列表。
    pub fn new(id: impl Into<ElementId>, state: Entity<AnimatedListState>) -> Self {
        Self {
            id: id.into(),
            state,
            children_map: Vec::new(),
            style: StyleRefinement::default(),
        }
    }

    /// 注册一个带键的列表项。
    pub fn child_keyed(mut self, key: impl Into<SharedString>, element: impl IntoElement) -> Self {
        self.children_map
            .push((key.into(), element.into_any_element()));
        self
    }
}

impl Styled for AnimatedList {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for AnimatedList {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let user_style = self.style;
        let state = self.state.read(cx);
        let visible = state.visible_keys();
        let version = state.version();
        let enter_dur = state.enter_duration;
        let exit_dur = state.exit_duration;

        let mut children_by_key: std::collections::HashMap<SharedString, AnyElement> =
            self.children_map.into_iter().collect();

        let slide_offset = px(12.0);

        let elements: Vec<AnyElement> = visible
            .into_iter()
            .filter_map(|(key, entering, exiting)| {
                children_by_key.remove(&key).map(|element| {
                    if entering {
                        div()
                            .child(element)
                            .with_animation(
                                ElementId::Name(format!("al-enter-{}-{}", key, version).into()),
                                Animation::new(enter_dur).with_easing(ease_out_cubic),
                                move |el, delta| {
                                    el.opacity(delta)
                                        .mt(lerp_pixels(slide_offset, px(0.0), delta))
                                },
                            )
                            .into_any_element()
                    } else if exiting {
                        div()
                            .child(element)
                            .with_animation(
                                ElementId::Name(format!("al-exit-{}-{}", key, version).into()),
                                Animation::new(exit_dur).with_easing(ease_in_cubic),
                                move |el, delta| {
                                    el.opacity(1.0 - delta).mt(lerp_pixels(
                                        px(0.0),
                                        slide_offset,
                                        delta,
                                    ))
                                },
                            )
                            .into_any_element()
                    } else {
                        div().child(element).into_any_element()
                    }
                })
            })
            .collect();

        let mut list = div().id(self.id).flex().flex_col().children(elements);
        list.style().refine(&user_style);
        list
    }
}

#[cfg(test)]
mod tests {
    // 不能 `use super::*`：它带进来的 `crate::test` 会遮蔽内置 `#[test]`。
    use super::AnimatedListState;
    use crate::{AppContext as _, Entity, SharedString, TestAppContext};
    use std::time::Duration;

    fn setup(
        cx: &mut TestAppContext,
        enter: Duration,
        exit: Duration,
    ) -> Entity<AnimatedListState> {
        cx.new(|cx| {
            let mut state = AnimatedListState::new(cx);
            state.enter_duration = enter;
            state.exit_duration = exit;
            state
        })
    }

    fn keys(values: &[&str]) -> Vec<SharedString> {
        values
            .iter()
            .map(|value| SharedString::from(*value))
            .collect()
    }

    /// (key, 进场中, 退场中)。
    fn visible(
        cx: &TestAppContext,
        state: &Entity<AnimatedListState>,
    ) -> Vec<(String, bool, bool)> {
        cx.read_entity(state, |state, _| {
            state
                .visible_keys()
                .into_iter()
                .map(|(key, entering, exiting)| (key.to_string(), entering, exiting))
                .collect()
        })
    }

    fn set_keys(cx: &mut TestAppContext, state: &Entity<AnimatedListState>, values: &[&str]) {
        cx.update_entity(state, |state, cx| state.set_keys(keys(values), cx));
    }

    #[test]
    fn first_mount_lands_present() {
        let mut cx = TestAppContext::single();
        let state = setup(
            &mut cx,
            Duration::from_millis(100),
            Duration::from_millis(100),
        );
        set_keys(&mut cx, &state, &["a", "b"]);

        let shown = visible(&cx, &state);
        assert_eq!(shown.len(), 2);
        assert!(
            shown
                .iter()
                .all(|(_, entering, exiting)| !entering && !exiting)
        );
    }

    /// 退场中的 key 重现后，旧的退场定时器不能把它删掉。
    #[test]
    fn stale_exit_timer_cannot_remove_revived_key() {
        let mut cx = TestAppContext::single();
        let state = setup(
            &mut cx,
            Duration::from_millis(100),
            Duration::from_millis(100),
        );
        set_keys(&mut cx, &state, &["a"]); // 首帧落位
        set_keys(&mut cx, &state, &[]); // 退场，定时器 100ms
        assert!(visible(&cx, &state)[0].2);

        cx.executor().advance_clock(Duration::from_millis(40));
        cx.run_until_parked();
        set_keys(&mut cx, &state, &["a"]); // 重现：直接落位
        let shown = visible(&cx, &state);
        assert_eq!(shown.len(), 1);
        assert!(!shown[0].1 && !shown[0].2, "revive 应直接落位");

        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        assert_eq!(
            visible(&cx, &state).len(),
            1,
            "过期退场定时器不应删掉重现的 key"
        );
    }

    /// 前一次进场的定时器不能把新一轮进场提前标成 Present。
    #[test]
    fn stale_enter_timer_cannot_promote_new_entering_key() {
        let mut cx = TestAppContext::single();
        let state = setup(
            &mut cx,
            Duration::from_millis(200),
            Duration::from_millis(50),
        );
        set_keys(&mut cx, &state, &["b"]); // 首帧落位
        set_keys(&mut cx, &state, &["a", "b"]); // a 进场，N1 在 200ms

        cx.executor().advance_clock(Duration::from_millis(10));
        cx.run_until_parked();
        set_keys(&mut cx, &state, &["b"]); // a 退场，E1 在 60ms
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
        assert!(visible(&cx, &state).iter().all(|(key, _, _)| key != "a"));

        set_keys(&mut cx, &state, &["a", "b"]); // a 再次进场，N2 在 260ms
        cx.executor().advance_clock(Duration::from_millis(140)); // 累计 200ms：N1 到期
        cx.run_until_parked();
        let shown = visible(&cx, &state);
        let a = shown
            .iter()
            .find(|(key, _, _)| key == "a")
            .expect("a 应可见");
        assert!(a.1, "旧进场定时器不应提前结束新一轮进场");

        cx.executor().advance_clock(Duration::from_millis(60)); // 累计 260ms：N2 到期
        cx.run_until_parked();
        let a = visible(&cx, &state)
            .into_iter()
            .find(|(key, _, _)| key == "a")
            .expect("a 应可见");
        assert!(!a.1 && !a.2);
    }
}
