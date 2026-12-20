//! 音频推子（fader）。
//!
//! 沿轨道方向拖动或方向键改值，值按 `step` 量化并钳制到 `[min, max]`；
//! 竖向推子向上为增大（0 在底部），横向推子向右为增大。状态由 [`FaderState`] 持有。
//!
//! 与 [`Knob`](crate::components::Knob) 的差别：旋钮是相对拖动（180px 覆盖全量程），
//! 推子按轨道长度换算，拖多远就变多少，长行程推子能做出更细的调节。

use crate::{prelude::*, *};

/// 推子方向。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FaderOrientation {
    /// 自下而上（默认）。
    #[default]
    Vertical,
    /// 自左而右。
    Horizontal,
}

impl FaderOrientation {
    fn is_vertical(self) -> bool {
        matches!(self, Self::Vertical)
    }
}

/// 拖动标识（只用于匹配同一推子的拖拽移动事件）。
#[derive(Clone)]
struct FaderDrag(EntityId);

impl Render for FaderDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        crate::Empty
    }
}

/// 推子状态。
pub struct FaderState {
    min: f32,
    max: f32,
    step: f32,
    value: f32,
    /// 拖拽起点：(起始轴坐标, 起始值)。
    drag_origin: Option<(f32, f32)>,
}

impl FaderState {
    /// 创建推子：范围 `[0, 100]`、步长 1、当前值 0。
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

    /// 按比例（0..=1）设置当前值。
    pub fn set_fraction(&mut self, fraction: f32, cx: &mut Context<Self>) {
        self.set_value(
            self.min + fraction.clamp(0.0, 1.0) * (self.max - self.min),
            cx,
        );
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

    fn begin_drag(&mut self, position: Point<Pixels>, orientation: FaderOrientation) {
        self.drag_origin = Some((axis(position, orientation), self.value));
    }

    /// `length` 是轨道沿轴的长度：拖过整条轨道正好走完整个量程。
    fn drag_to(
        &mut self,
        position: Point<Pixels>,
        orientation: FaderOrientation,
        length: Pixels,
        cx: &mut Context<Self>,
    ) {
        if let Some((start_axis, start_value)) = self.drag_origin {
            let span = (self.max - self.min).abs().max(f32::EPSILON);
            let travelled = match orientation {
                // 向上拖增大
                FaderOrientation::Vertical => start_axis - axis(position, orientation),
                // 向右拖增大
                FaderOrientation::Horizontal => axis(position, orientation) - start_axis,
            };
            let length = length.0.max(1.0);
            self.set_value(start_value + travelled / length * span, cx);
        }
    }

    fn end_drag(&mut self) {
        self.drag_origin = None;
    }
}

fn axis(position: Point<Pixels>, orientation: FaderOrientation) -> f32 {
    match orientation {
        FaderOrientation::Vertical => position.y.0,
        FaderOrientation::Horizontal => position.x.0,
    }
}

impl Default for FaderState {
    fn default() -> Self {
        Self::new()
    }
}

/// 推子视图。
#[derive(IntoElement)]
pub struct Fader {
    state: Entity<FaderState>,
    orientation: FaderOrientation,
    length: Pixels,
    thickness: Pixels,
    label: SharedString,
    disabled: bool,
    style: StyleRefinement,
}

impl Fader {
    /// 创建绑定到 [`FaderState`] 的推子：竖向、长 160px、轨道粗 6px。
    pub fn new(state: &Entity<FaderState>) -> Self {
        Self {
            state: state.clone(),
            orientation: FaderOrientation::default(),
            length: px(160.),
            thickness: px(6.),
            label: "Fader".into(),
            disabled: false,
            style: StyleRefinement::default(),
        }
    }

    /// 设置方向。
    pub fn orientation(mut self, orientation: FaderOrientation) -> Self {
        self.orientation = orientation;
        self
    }

    /// 设置轨道长度（竖向为高、横向为宽）。
    pub fn length(mut self, length: Pixels) -> Self {
        self.length = length;
        self
    }

    /// 设置轨道粗细。
    pub fn thickness(mut self, thickness: Pixels) -> Self {
        self.thickness = thickness;
        self
    }

    /// 设置无障碍标签。
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = label.into();
        self
    }

    /// 设置禁用状态。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl Styled for Fader {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Fader {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let entity_id = self.state.entity_id();
        let focus_handle = window
            .use_keyed_state(("fader-focus", entity_id), cx, |_, cx| cx.focus_handle())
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
        let track = theme.tokens.muted.color.opacity(0.35);
        let accent = theme.tokens.primary.color;
        let border = theme.tokens.border.color;
        let foreground = theme.tokens.foreground.color;
        let vertical = self.orientation.is_vertical();
        let orientation = self.orientation;

        // 拇指横跨轨道两侧，沿轴方向固定一截，所以可用行程要扣掉拇指自身长度。
        let thumb_across = self.thickness * 3.0;
        let thumb_along = px(14.);
        let usable = (self.length - thumb_along).max(px(0.));
        let offset = usable * fraction;
        let thumb_state = self.state.clone();

        let fill = if vertical {
            div()
                .absolute()
                .bottom(px(0.))
                .left(px(0.))
                .w_full()
                .h(self.length * fraction)
                .rounded_full()
                .bg(if self.disabled { foreground } else { accent })
        } else {
            div()
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .h_full()
                .w(self.length * fraction)
                .rounded_full()
                .bg(if self.disabled { foreground } else { accent })
        };

        let thumb = div()
            .absolute()
            .when(vertical, |this| {
                this.bottom(offset)
                    .left((self.thickness - thumb_across) / 2.0)
                    .w(thumb_across)
                    .h(thumb_along)
            })
            .when(!vertical, |this| {
                this.left(offset)
                    .top((self.thickness - thumb_across) / 2.0)
                    .w(thumb_along)
                    .h(thumb_across)
            })
            .rounded(px(3.))
            .border_1()
            .border_color(border)
            .bg(theme.tokens.background.color);

        div()
            .id(("fader", entity_id))
            .debug_selector(|| "fader".to_string())
            .role(Role::Slider)
            .aria_label(self.label.clone())
            .aria_numeric_value(value as f64)
            .aria_min_numeric_value(min as f64)
            .aria_max_numeric_value(max as f64)
            .aria_numeric_value_step(step as f64)
            .aria_orientation(if vertical {
                accesskit::Orientation::Vertical
            } else {
                accesskit::Orientation::Horizontal
            })
            .aria_disabled(self.disabled)
            .when(!self.disabled, |this| {
                this.track_focus(&focus_handle.tab_stop(true))
                    .focus_ring(is_focused, px(2.), window, cx)
                    .on_key_down(move |event, _, cx| {
                        thumb_state.update(cx, |state, cx| state.handle_key_down(event, cx));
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
            .when(vertical, |this| this.w(self.thickness).h(self.length))
            .when(!vertical, |this| this.w(self.length).h(self.thickness))
            .child(div().absolute().size_full().rounded_full().bg(track))
            .child(fill)
            .child(thumb)
            .when(self.disabled, |this| this.opacity(0.5))
            .when(!self.disabled, |this| {
                this.on_mouse_down(
                    MouseButton::Left,
                    window.listener_for(&self.state, move |state, e: &MouseDownEvent, _, _| {
                        state.begin_drag(e.position, orientation);
                    }),
                )
                .on_drag(FaderDrag(entity_id), move |drag, _, _, cx| {
                    cx.stop_propagation();
                    cx.new(|_| drag.clone())
                })
                .on_drag_move(window.listener_for(
                    &self.state,
                    move |state, e: &DragMoveEvent<FaderDrag>, _, cx| {
                        if e.drag(cx).0 == entity_id {
                            state.drag_to(e.event.position, orientation, self.length, cx);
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
    use super::{Fader, FaderOrientation, FaderState};
    use crate::{
        AppContext as _, Context, Entity, IntoElement, KeyDownEvent, Keystroke, Modifiers,
        MouseButton, ParentElement as _, Render, TestAppContext, VisualTestContext, Window, div,
        point, px,
    };
    use serde_json::Value;

    struct Host {
        fader: Entity<FaderState>,
        orientation: FaderOrientation,
    }

    impl Render for Host {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().child(
                Fader::new(&self.fader)
                    .orientation(self.orientation)
                    .label("音量"),
            )
        }
    }

    fn setup(
        cx: &mut TestAppContext,
        orientation: FaderOrientation,
    ) -> (Entity<FaderState>, &mut VisualTestContext) {
        cx.update(crate::theme::init);
        let fader = cx.update(|cx| cx.new(|_| FaderState::new()));
        let probe = fader.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Host {
            fader: probe,
            orientation,
        });
        (fader, cx)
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

    /// 在推子中心按下，沿轴拖 `travel` 像素（正数表示增大方向）。
    fn drag(cx: &mut VisualTestContext, travel: f32, orientation: FaderOrientation) {
        draw(cx);
        let bounds = cx.debug_bounds("fader").expect("推子边界");
        let center = bounds.center();
        let target = match orientation {
            FaderOrientation::Vertical => point(center.x, center.y - px(travel)),
            FaderOrientation::Horizontal => point(center.x + px(travel), center.y),
        };
        let step = match orientation {
            FaderOrientation::Vertical => point(center.x, center.y - px(travel * 0.25)),
            FaderOrientation::Horizontal => point(center.x + px(travel * 0.25), center.y),
        };

        cx.simulate_mouse_down(center, MouseButton::Left, Modifiers::default());
        // 第一次移动先跨过拖拽阈值启动拖拽，第二次移动才进入 on_drag_move。
        cx.simulate_mouse_move(step, Some(MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_move(target, Some(MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_up(target, MouseButton::Left, Modifiers::default());
        draw(cx);
    }

    #[rgpui::test]
    fn values_are_quantized_and_clamped(cx: &mut TestAppContext) {
        let fader = cx.update(|cx| {
            cx.new(|_| {
                FaderState::new()
                    .min(0.0)
                    .max(10.0)
                    .step(2.0)
                    .default_value(3.0)
            })
        });
        assert_eq!(fader.read_with(cx, |state, _| state.value()), 4.0);

        fader.update(cx, |state, cx| state.set_value(99.0, cx));
        assert_eq!(fader.read_with(cx, |state, _| state.value()), 10.0);

        fader.update(cx, |state, cx| state.set_value(-5.0, cx));
        assert_eq!(fader.read_with(cx, |state, _| state.value()), 0.0);
    }

    #[rgpui::test]
    fn keyboard_steps_and_jumps(cx: &mut TestAppContext) {
        let fader = cx.update(|cx| {
            cx.new(|_| {
                FaderState::new()
                    .min(0.0)
                    .max(100.0)
                    .step(2.0)
                    .default_value(40.0)
            })
        });

        fader.update(cx, |state, cx| state.handle_key_down(&key("up"), cx));
        assert_eq!(fader.read_with(cx, |state, _| state.value()), 42.0);

        fader.update(cx, |state, cx| state.handle_key_down(&key("pageup"), cx));
        assert_eq!(fader.read_with(cx, |state, _| state.value()), 62.0);

        fader.update(cx, |state, cx| state.handle_key_down(&key("home"), cx));
        assert_eq!(fader.read_with(cx, |state, _| state.value()), 0.0);

        fader.update(cx, |state, cx| state.handle_key_down(&key("end"), cx));
        assert_eq!(fader.read_with(cx, |state, _| state.value()), 100.0);
    }

    #[rgpui::test]
    fn fader_is_exposed_as_a_vertical_slider(cx: &mut TestAppContext) {
        let (fader, cx) = setup(cx, FaderOrientation::Vertical);
        fader.update(cx, |state, cx| state.set_value(60.0, cx));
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
            .expect("推子必须以 Slider 角色出现在无障碍树里");
        assert_eq!(node["aria"]["label"], "音量");
        assert_eq!(node["aria"]["numeric_value"], 60.0);
        assert_eq!(node["aria"]["min_numeric_value"], 0.0);
        assert_eq!(node["aria"]["max_numeric_value"], 100.0);
        assert_eq!(node["aria"]["orientation"], "Vertical");
    }

    #[rgpui::test]
    fn vertical_drag_maps_track_length_to_the_full_range(cx: &mut TestAppContext) {
        let (fader, cx) = setup(cx, FaderOrientation::Vertical);
        fader.update(cx, |state, cx| state.set_value(50.0, cx));
        // 默认轨道 160px，上拖 40px 正好是量程的 25%。
        drag(cx, 40.0, FaderOrientation::Vertical);

        let value = fader.read_with(cx, |state, _| state.value());
        assert!(
            (value - 75.0).abs() < 0.01,
            "上拖 40px 应增加量程 25%，实际 {value}"
        );
    }

    #[rgpui::test]
    fn horizontal_fader_increases_to_the_right(cx: &mut TestAppContext) {
        let (fader, cx) = setup(cx, FaderOrientation::Horizontal);
        fader.update(cx, |state, cx| state.set_value(20.0, cx));
        drag(cx, 80.0, FaderOrientation::Horizontal);

        let value = fader.read_with(cx, |state, _| state.value());
        assert!(
            (value - 70.0).abs() < 0.01,
            "右拖 80px 应增加量程 50%，实际 {value}"
        );
    }
}
