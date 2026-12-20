//! 数值步进器。
//!
//! 一对增减按钮包住当前数值：点击（或聚焦后按 Enter/Space）按 `step` 增减，
//! 并钳制到 `[min, max]`。状态由父视图持有，组件只发 [`Stepper::on_change`] 回调。
//!
//! 两个按钮各自是键盘焦点停靠点，带 `SpinButton` 角色与 `aria_label`，
//! 到边界时对应按钮不响应点击与键盘操作。

use crate::{prelude::*, *};
use std::sync::Arc;

type ChangeCallback = Arc<dyn Fn(f64, &mut Window, &mut App) + Send + Sync + 'static>;

/// 数值步进器（无状态；值由父持有）。
#[derive(IntoElement)]
pub struct Stepper {
    instance: SharedString,
    value: f64,
    step: f64,
    min: f64,
    max: f64,
    precision: usize,
    disabled: bool,
    on_change: Option<ChangeCallback>,
    style: StyleRefinement,
}

impl Stepper {
    /// 创建步进器。默认步长 1、范围 `[0, 100]`、整数精度。
    #[track_caller]
    pub fn new(value: f64) -> Self {
        Self {
            instance: crate::caller_element_id("stepper"),
            value,
            step: 1.0,
            min: 0.0,
            max: 100.0,
            precision: 0,
            disabled: false,
            on_change: None,
            style: StyleRefinement::default(),
        }
    }

    /// 设置步长（必须为正）。
    pub fn step(mut self, step: f64) -> Self {
        self.step = step.abs().max(f64::EPSILON);
        self
    }

    /// 设置取值范围 `[min, max]`（max 小于 min 时交换）。
    pub fn range(mut self, min: f64, max: f64) -> Self {
        (self.min, self.max) = if min <= max { (min, max) } else { (max, min) };
        self
    }

    /// 设置显示的小数位数。
    pub fn precision(mut self, precision: usize) -> Self {
        self.precision = precision;
        self
    }

    /// 设置整体禁用。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 设置实例 ID（循环内多实例必须显式设置）。
    pub fn id(mut self, id: impl Into<SharedString>) -> Self {
        self.instance = id.into();
        self
    }

    /// 设置变更回调，参数为新值（已钳制）。
    pub fn on_change<F>(mut self, f: F) -> Self
    where
        F: Fn(f64, &mut Window, &mut App) + Send + Sync + 'static,
    {
        self.on_change = Some(Arc::new(f));
        self
    }

    /// 派发一次变更；统一在此处钳制，点击与键盘走同一条路径。
    fn emit(
        on_change: &Option<ChangeCallback>,
        base: f64,
        delta: f64,
        step: f64,
        min: f64,
        max: f64,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(callback) = on_change {
            callback((base + delta * step).clamp(min, max), window, cx);
        }
    }
}

impl Default for Stepper {
    fn default() -> Self {
        Self::new(0.0)
    }
}

impl Styled for Stepper {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Stepper {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let border = theme.tokens.border.color;
        let foreground = theme.tokens.foreground.color;
        let muted = theme.tokens.muted_foreground.color;
        let instance = self.instance;
        let value = self.value.clamp(self.min, self.max);
        let precision = self.precision;
        let can_decrement = !self.disabled && value > self.min;
        let can_increment = !self.disabled && value < self.max;

        let mut trigger = |kind: &'static str, enabled: bool, delta: f64| {
            let selector = format!("stepper-{instance}-{kind}");
            let focus_handle = window
                .use_keyed_state(selector.clone(), cx, |_, cx| cx.focus_handle())
                .read(cx)
                .clone();
            let is_focused = focus_handle.is_focused(window);
            let (base, step, min, max) = (value, self.step, self.min, self.max);
            let debug_selector = selector.clone();
            let click_change = self.on_change.clone();
            let key_change = self.on_change.clone();

            div()
                .id(SharedString::from(selector))
                .debug_selector(move || debug_selector)
                .role(Role::SpinButton)
                .aria_label(SharedString::from(kind))
                .aria_disabled(!enabled)
                .w(px(28.))
                .h(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .border_1()
                .border_color(border)
                .rounded(px(4.))
                .cursor_pointer()
                .text_color(if enabled { foreground } else { muted })
                .when(enabled, |this| {
                    this.track_focus(&focus_handle.tab_index(0).tab_stop(true))
                        .focus_ring(is_focused, px(2.), window, cx)
                        .on_click(move |_, window, cx| {
                            Self::emit(&click_change, base, delta, step, min, max, window, cx);
                        })
                        .on_key_down(move |event, window, cx| {
                            let key = event.keystroke.key.as_str();
                            if key.eq_ignore_ascii_case("enter")
                                || key.eq_ignore_ascii_case("space")
                            {
                                Self::emit(&key_change, base, delta, step, min, max, window, cx);
                                cx.stop_propagation();
                            }
                        })
                })
                .child(if delta < 0.0 { "−" } else { "+" })
                .into_any_element()
        };

        let value_selector = format!("stepper-{instance}-value");
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(trigger("decrement", can_decrement, -1.0))
            .child(
                div()
                    .id(SharedString::from(value_selector.clone()))
                    .debug_selector(move || value_selector)
                    .role(Role::Label)
                    .min_w(px(48.))
                    .text_center()
                    .text_color(foreground)
                    .child(SharedString::from(format!("{value:.precision$}"))),
            )
            .child(trigger("increment", can_increment, 1.0))
            .map(|mut this| {
                this.style().refine(&self.style);
                this
            })
    }
}

#[cfg(test)]
mod tests {
    // 不能 `use super::*`：本模块的 glob 会把 `crate::test` 带进来遮蔽内置 `#[test]`。
    use super::Stepper;
    use crate::{
        Context, Entity, IntoElement, Modifiers, ParentElement as _, Render, TestAppContext,
        VisualTestContext, Window, div,
    };
    use std::sync::{Arc, Mutex};

    /// 测试宿主：值始终由父视图持有，Stepper 只回传新值。
    struct Host {
        value: f64,
        min: f64,
        max: f64,
        step: f64,
        disabled: bool,
        changes: Arc<Mutex<Vec<f64>>>,
    }

    impl Host {
        fn new(value: f64) -> Self {
            Self {
                value,
                min: 0.0,
                max: 100.0,
                step: 1.0,
                disabled: false,
                changes: Arc::default(),
            }
        }

        fn range(mut self, min: f64, max: f64) -> Self {
            (self.min, self.max) = (min, max);
            self
        }

        fn step(mut self, step: f64) -> Self {
            self.step = step;
            self
        }

        fn disabled(mut self, disabled: bool) -> Self {
            self.disabled = disabled;
            self
        }
    }

    impl Render for Host {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let (value, min, max, step, disabled) =
                (self.value, self.min, self.max, self.step, self.disabled);
            let changes = self.changes.clone();
            div().child(
                Stepper::new(value)
                    .id("probe")
                    .range(min, max)
                    .step(step)
                    .disabled(disabled)
                    .on_change(move |next, _, _| {
                        changes.lock().unwrap().push(next);
                    }),
            )
        }
    }

    fn setup(
        cx: &mut TestAppContext,
        host: Host,
    ) -> (Entity<Host>, Arc<Mutex<Vec<f64>>>, &mut VisualTestContext) {
        cx.update(crate::theme::init);
        let changes = host.changes.clone();
        let (view, cx) = cx.add_window_view(|_, _| host);
        (view, changes, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| {
            panic!("未找到 {selector} 的边界");
        });
        cx.simulate_click(bounds.center(), Modifiers::default());
        draw(cx);
    }

    fn changes(changes: &Arc<Mutex<Vec<f64>>>) -> Vec<f64> {
        changes.lock().unwrap().clone()
    }

    #[rgpui::test]
    fn clicking_increment_emits_value_clamped_to_max(cx: &mut TestAppContext) {
        let (_, sink, cx) = setup(cx, Host::new(9.0).range(0.0, 10.0).step(2.0));
        draw(cx);
        assert!(cx.debug_bounds("stepper-probe-value").is_some());

        click(cx, "stepper-probe-increment");

        assert_eq!(changes(&sink), vec![10.0]);
    }

    #[rgpui::test]
    fn clicking_decrement_emits_value_clamped_to_min(cx: &mut TestAppContext) {
        let (_, sink, cx) = setup(cx, Host::new(1.0).range(0.0, 10.0).step(2.0));
        draw(cx);

        click(cx, "stepper-probe-decrement");

        assert_eq!(changes(&sink), vec![0.0]);
    }

    #[rgpui::test]
    fn keyboard_activation_emits_change(cx: &mut TestAppContext) {
        let (_, sink, cx) = setup(cx, Host::new(5.0).range(0.0, 10.0));
        draw(cx);
        cx.update(|window, cx| {
            // 第一个停靠点是减号，第二个才是加号。
            window.focus_next(cx);
            window.focus_next(cx);
            assert!(window.focused(cx).is_some(), "Tab 应落到加号按钮上");
        });
        draw(cx);

        cx.simulate_keystrokes("enter");
        draw(cx);

        assert_eq!(changes(&sink), vec![6.0], "聚焦加号后回车应增加一个步长");
    }

    #[rgpui::test]
    fn buttons_at_boundaries_do_not_emit(cx: &mut TestAppContext) {
        let (_, sink, cx) = setup(cx, Host::new(10.0).range(0.0, 10.0));
        draw(cx);

        click(cx, "stepper-probe-increment");
        assert!(changes(&sink).is_empty(), "达最大值时加号不应触发回调");

        let (_, sink, cx) = setup(cx, Host::new(0.0).range(0.0, 10.0));
        draw(cx);

        click(cx, "stepper-probe-decrement");
        assert!(changes(&sink).is_empty(), "达最小值时减号不应触发回调");
    }

    #[rgpui::test]
    fn disabled_stepper_does_not_emit(cx: &mut TestAppContext) {
        let (_, sink, cx) = setup(cx, Host::new(5.0).range(0.0, 10.0).disabled(true));
        draw(cx);

        click(cx, "stepper-probe-increment");
        click(cx, "stepper-probe-decrement");

        assert!(changes(&sink).is_empty(), "禁用时两个按钮都不应触发回调");
    }
}
