//! 音频旋钮。
//!
//! 垂直拖动或方向键改值，值按 `step` 量化并钳制到 `[min, max]`；
//! 视觉上以 -135°..135° 的指针表示当前位置。状态由 [`KnobState`] 持有。

use crate::{prelude::*, *};

/// 拖动标识（只用于匹配同一旋钮的拖拽移动事件）。
#[derive(Clone)]
struct KnobDrag(EntityId);

impl Render for KnobDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        crate::Empty
    }
}

/// 旋钮状态。
pub struct KnobState {
    min: f32,
    max: f32,
    step: f32,
    value: f32,
    /// 拖拽起点：(起始 Y, 起始值)。
    drag_origin: Option<(f32, f32)>,
}

impl KnobState {
    /// 创建旋钮：范围 `[0, 100]`、步长 1、当前值 0。
    pub fn new() -> Self {
        Self {
            min: 0.0,
            max: 100.0,
            step: 1.0,
            value: 0.0,
            drag_origin: None,
        }
    }

    /// 设置最小值。
    pub fn min(mut self, min: f32) -> Self {
        self.min = min;
        self.value = self.quantize(self.value);
        self
    }

    /// 设置最大值。
    pub fn max(mut self, max: f32) -> Self {
        self.max = max;
        self.value = self.quantize(self.value);
        self
    }

    /// 设置步长（0 或负数表示连续值）。
    pub fn step(mut self, step: f32) -> Self {
        self.step = step.max(0.0);
        self.value = self.quantize(self.value);
        self
    }

    /// 设置初始值。
    pub fn default_value(mut self, value: f32) -> Self {
        self.value = self.quantize(value);
        self
    }

    /// 设置当前值。
    pub fn set_value(&mut self, value: f32, cx: &mut Context<Self>) {
        let next = self.quantize(value);
        if (next - self.value).abs() > f32::EPSILON {
            self.value = next;
            cx.notify();
        }
    }

    /// 当前值。
    pub fn value(&self) -> f32 {
        self.value
    }

    /// 最小值。
    pub fn min_value(&self) -> f32 {
        self.min
    }

    /// 最大值。
    pub fn max_value(&self) -> f32 {
        self.max
    }

    /// 步长。
    pub fn step_value(&self) -> f32 {
        self.step
    }

    /// 当前值在范围内的比例（0..=1）。
    pub fn fraction(&self) -> f32 {
        if self.max <= self.min {
            0.0
        } else {
            ((self.value - self.min) / (self.max - self.min)).clamp(0.0, 1.0)
        }
    }

    fn quantize(&self, value: f32) -> f32 {
        let clamped = value.clamp(self.min, self.max);
        if self.step <= 0.0 {
            clamped
        } else {
            let steps = ((clamped - self.min) / self.step).round();
            (self.min + steps * self.step).clamp(self.min, self.max)
        }
    }

    fn step_by(&mut self, steps: f32, cx: &mut Context<Self>) {
        self.set_value(self.value + steps * self.step.max(f32::EPSILON), cx);
    }

    fn handle_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        match key {
            "left" | "down" => self.step_by(-1.0, cx),
            "right" | "up" => self.step_by(1.0, cx),
            "pagedown" => self.step_by(-10.0, cx),
            "pageup" => self.step_by(10.0, cx),
            "home" => self.set_value(self.min, cx),
            "end" => self.set_value(self.max, cx),
            _ => {}
        }
    }

    fn begin_drag(&mut self, position: Point<Pixels>) {
        self.drag_origin = Some((position.y.0, self.value));
    }

    fn drag_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some((start_y, start_value)) = self.drag_origin {
            let span = (self.max - self.min).abs().max(f32::EPSILON);
            // 180px 覆盖整个量程；向上拖增大。
            let delta = (start_y - position.y.0) / 180.0 * span;
            self.set_value(start_value + delta, cx);
        }
    }

    fn end_drag(&mut self) {
        self.drag_origin = None;
    }
}

impl Default for KnobState {
    fn default() -> Self {
        Self::new()
    }
}

/// 旋钮视图。
#[derive(IntoElement)]
pub struct Knob {
    state: Entity<KnobState>,
    label: SharedString,
    size: Pixels,
    disabled: bool,
    style: StyleRefinement,
}

impl Knob {
    /// 创建绑定到 [`KnobState`] 的旋钮。
    pub fn new(state: &Entity<KnobState>) -> Self {
        Self {
            state: state.clone(),
            label: "Knob".into(),
            size: px(48.),
            disabled: false,
            style: StyleRefinement::default(),
        }
    }

    /// 设置无障碍标签。
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = label.into();
        self
    }

    /// 设置直径。
    pub fn size(mut self, size: Pixels) -> Self {
        self.size = size;
        self
    }

    /// 设置禁用状态。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl Styled for Knob {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Knob {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let entity_id = self.state.entity_id();
        let focus_handle = window
            .use_keyed_state(("knob-focus", entity_id), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let is_focused = focus_handle.is_focused(window);
        let state = self.state.read(cx);
        let value = state.value();
        let min = state.min_value();
        let max = state.max_value();
        let step = state.step_value();
        let fraction = state.fraction();
        let theme = cx.theme();
        let track = theme.tokens.muted.color;
        let border = theme.tokens.border.color;
        let accent = theme.tokens.primary.color;
        let foreground = theme.tokens.foreground.color;
        let angle = -135.0 + 270.0 * fraction;
        let indicator_width = (self.size.0 * 0.04).max(2.0);
        let indicator_height = self.size.0 * 0.3;
        let inset = self.size.0 * 0.12;
        let knob_state = self.state.clone();

        div()
            .id(("knob", entity_id))
            .debug_selector(|| "knob".to_string())
            .role(Role::Slider)
            .aria_label(self.label.clone())
            .aria_numeric_value(value as f64)
            .aria_min_numeric_value(min as f64)
            .aria_max_numeric_value(max as f64)
            .aria_numeric_value_step(step as f64)
            .aria_disabled(self.disabled)
            .when(!self.disabled, |this| {
                this.track_focus(&focus_handle.tab_stop(true))
                    .focus_ring(is_focused, px(2.), window, cx)
                    .on_key_down(move |event, _, cx| {
                        knob_state.update(cx, |state, cx| state.handle_key_down(event, cx));
                    })
                    .on_a11y_action(AccessibleAction::Increment, {
                        let state = self.state.clone();
                        move |_, _, cx| {
                            state.update(cx, |state, cx| state.step_by(1.0, cx));
                        }
                    })
                    .on_a11y_action(AccessibleAction::Decrement, {
                        let state = self.state.clone();
                        move |_, _, cx| {
                            state.update(cx, |state, cx| state.step_by(-1.0, cx));
                        }
                    })
            })
            .relative()
            .size(self.size)
            .rounded_full()
            .border_1()
            .border_color(border)
            .bg(track)
            .when(self.disabled, |this| this.opacity(0.5))
            .child(
                div().absolute().size_full().rotate(angle).child(
                    div()
                        .absolute()
                        .top(px(inset))
                        .left((self.size - px(indicator_width)) / 2.0)
                        .w(px(indicator_width))
                        .h(px(indicator_height))
                        .rounded_full()
                        .bg(if self.disabled { foreground } else { accent }),
                ),
            )
            .child(
                div()
                    .absolute()
                    .top(self.size * 0.28)
                    .left(self.size * 0.28)
                    .size(self.size * 0.44)
                    .rounded_full()
                    .bg(theme.tokens.background.color),
            )
            .when(!self.disabled, |this| {
                this.on_mouse_down(
                    MouseButton::Left,
                    window.listener_for(&self.state, move |state, e: &MouseDownEvent, _, _| {
                        state.begin_drag(e.position);
                    }),
                )
                .on_drag(KnobDrag(entity_id), move |drag, _, _, cx| {
                    cx.stop_propagation();
                    cx.new(|_| drag.clone())
                })
                .on_drag_move(window.listener_for(
                    &self.state,
                    move |state, e: &DragMoveEvent<KnobDrag>, _, cx| {
                        if e.drag(cx).0 == entity_id {
                            state.drag_to(e.event.position, cx);
                        }
                    },
                ))
                .on_mouse_up(
                    MouseButton::Left,
                    window.listener_for(&self.state, move |state, _, _, _| {
                        state.end_drag();
                    }),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    window.listener_for(&self.state, move |state, _, _, _| {
                        state.end_drag();
                    }),
                )
            })
            .map(|mut this| {
                this.style().refine(&self.style);
                this
            })
    }
}

#[cfg(test)]
mod tests {
    // 不能 `use super::*`：本模块的 glob 会把 `crate::test` 带进来遮蔽内置 `#[test]`。
    use super::{Knob, KnobState};
    use crate::{
        AppContext as _, Context, Entity, IntoElement, KeyDownEvent, Keystroke, Modifiers,
        MouseButton, ParentElement as _, Render, TestAppContext, VisualTestContext, Window, div,
        point, px,
    };
    use serde_json::Value;

    struct Host {
        knob: Entity<KnobState>,
    }

    impl Render for Host {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().child(Knob::new(&self.knob).label("增益"))
        }
    }

    fn setup(cx: &mut TestAppContext) -> (Entity<KnobState>, &mut VisualTestContext) {
        cx.update(crate::theme::init);
        let knob = cx.update(|cx| cx.new(|_| KnobState::new()));
        let probe = knob.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Host { knob: probe });
        (knob, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
    }

    fn key(key: &str) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke::parse(key).expect("测试按键必须可解析"),
            is_held: false,
            prefer_character_input: false,
        }
    }

    #[rgpui::test]
    fn values_are_quantized_and_clamped(cx: &mut TestAppContext) {
        let knob = cx.update(|cx| {
            cx.new(|_| {
                KnobState::new()
                    .min(0.0)
                    .max(10.0)
                    .step(2.0)
                    .default_value(3.0)
            })
        });
        assert_eq!(knob.read_with(cx, |state, _| state.value()), 4.0);

        knob.update(cx, |state, cx| state.set_value(99.0, cx));
        assert_eq!(knob.read_with(cx, |state, _| state.value()), 10.0);

        knob.update(cx, |state, cx| state.set_value(-5.0, cx));
        assert_eq!(knob.read_with(cx, |state, _| state.value()), 0.0);
    }

    #[rgpui::test]
    fn keyboard_steps_and_jumps(cx: &mut TestAppContext) {
        let knob = cx.update(|cx| {
            cx.new(|_| {
                KnobState::new()
                    .min(0.0)
                    .max(100.0)
                    .step(2.0)
                    .default_value(40.0)
            })
        });

        knob.update(cx, |state, cx| state.handle_key_down(&key("right"), cx));
        assert_eq!(knob.read_with(cx, |state, _| state.value()), 42.0);

        knob.update(cx, |state, cx| state.handle_key_down(&key("pagedown"), cx));
        assert_eq!(knob.read_with(cx, |state, _| state.value()), 22.0);

        knob.update(cx, |state, cx| state.handle_key_down(&key("home"), cx));
        assert_eq!(knob.read_with(cx, |state, _| state.value()), 0.0);

        knob.update(cx, |state, cx| state.handle_key_down(&key("end"), cx));
        assert_eq!(knob.read_with(cx, |state, _| state.value()), 100.0);
    }

    #[rgpui::test]
    fn knob_is_exposed_as_a_slider(cx: &mut TestAppContext) {
        let (knob, cx) = setup(cx);
        knob.update(cx, |state, cx| state.set_value(50.0, cx));
        draw(cx);

        cx.update(|window, cx| {
            window.force_a11y_active_for_test();
            _ = window.draw(cx);
        });
        let json = cx
            .update(|window, _| window.debug_a11y_tree_json())
            .expect("无障碍树未捕获");
        let tree: Value = serde_json::from_str(&json).expect("树 JSON 必可解析");
        let node = tree["nodes"]
            .as_object()
            .expect("nodes 必为对象")
            .values()
            .find(|node| node["aria"]["role"] == "Slider")
            .expect("旋钮必须以 Slider 角色出现在无障碍树里");
        assert_eq!(node["aria"]["label"], "增益");
        assert_eq!(node["aria"]["numeric_value"], 50.0);
        assert_eq!(node["aria"]["min_numeric_value"], 0.0);
        assert_eq!(node["aria"]["max_numeric_value"], 100.0);
    }

    #[rgpui::test]
    fn vertical_drag_changes_the_value(cx: &mut TestAppContext) {
        let (knob, cx) = setup(cx);
        draw(cx);
        let bounds = cx.debug_bounds("knob").expect("旋钮边界");
        let center = bounds.center();

        cx.simulate_mouse_down(center, MouseButton::Left, Modifiers::default());
        // 第一次移动先跨过拖拽阈值启动拖拽，第二次移动才进入 on_drag_move。
        cx.simulate_mouse_move(
            point(center.x, center.y - px(10.0)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.simulate_mouse_move(
            point(center.x, center.y - px(45.0)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.simulate_mouse_up(
            point(center.x, center.y - px(45.0)),
            MouseButton::Left,
            Modifiers::default(),
        );
        draw(cx);

        let value = knob.read_with(cx, |state, _| state.value());
        assert!(
            (value - 25.0).abs() < 0.01,
            "上拖 45px 应约为量程 25%，实际 {value}"
        );
    }
}
