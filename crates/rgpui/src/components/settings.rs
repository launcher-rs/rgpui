//! 设置页骨架。
//!
//! [`SettingsList`] 竖排若干 [`SettingsSection`]；每个 section 是一张卡片（标题 + 可选说明 +
//! 若干行 + 可选脚注），行内左侧是标题/说明、右侧是控件（开关、下拉、按钮……）。
//!
//! [`SettingsRow`] 本身可以带点击回调，用于「点了进二级页」这类整行可点的设置项：此时整行是
//! Tab 停靠点，支持 Enter/Space，并带 `Click` 无障碍动作。行内控件与行的点击互不干扰——
//! 控件自己消费事件后不会冒泡到行。

use crate::{prelude::*, *};
use std::rc::Rc;

/// 一组设置分区。
#[derive(IntoElement)]
pub struct SettingsList {
    sections: Vec<AnyElement>,
    gap: Pixels,
    max_width: Option<Pixels>,
    style: StyleRefinement,
}

impl SettingsList {
    /// 创建空的设置列表：分区间距 16px。
    pub fn new() -> Self {
        Self {
            sections: Vec::new(),
            gap: px(16.),
            max_width: None,
            style: StyleRefinement::default(),
        }
    }

    /// 追加一个分区。
    pub fn section(mut self, section: impl IntoElement) -> Self {
        self.sections.push(section.into_any_element());
        self
    }

    /// 设置分区间距。
    pub fn gap(mut self, gap: Pixels) -> Self {
        self.gap = gap;
        self
    }

    /// 限制整体最大宽度（设置页通常不希望正文拉满超宽屏）。
    pub fn max_width(mut self, max_width: Pixels) -> Self {
        self.max_width = Some(max_width);
        self
    }
}

impl Default for SettingsList {
    fn default() -> Self {
        Self::new()
    }
}

impl Styled for SettingsList {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for SettingsList {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        v_flex()
            .gap(self.gap)
            .w_full()
            .when_some(self.max_width, |this, max_width| this.max_w(max_width))
            .children(self.sections)
            .map(|mut this| {
                this.style().refine(&self.style);
                this
            })
    }
}

/// 一个设置分区（卡片）。
#[derive(IntoElement)]
pub struct SettingsSection {
    id: SharedString,
    title: SharedString,
    description: Option<SharedString>,
    rows: Vec<AnyElement>,
    footer: Option<AnyElement>,
    style: StyleRefinement,
}

impl SettingsSection {
    /// 创建分区。
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            description: None,
            rows: Vec::new(),
            footer: None,
            style: StyleRefinement::default(),
        }
    }

    /// 设置分区说明（标题下方的一行灰字）。
    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// 追加一行。
    pub fn row(mut self, row: impl IntoElement) -> Self {
        self.rows.push(row.into_any_element());
        self
    }

    /// 追加脚注（行区域下方的一行说明）。
    pub fn footer(mut self, footer: impl IntoElement) -> Self {
        self.footer = Some(footer.into_any_element());
        self
    }
}

impl Styled for SettingsSection {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for SettingsSection {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let border = theme.tokens.border.color;
        let foreground = theme.tokens.foreground.color;
        let muted = theme.tokens.muted_foreground.color;
        let selector = format!("settings-section-{}", self.id);
        let debug_selector = selector.clone();

        let mut body = v_flex().w_full();
        for (index, row) in self.rows.into_iter().enumerate() {
            // 行之间用 1px 分隔线，首行上方不留线。
            if index > 0 {
                body = body.child(div().h(px(1.)).w_full().bg(border));
            }
            body = body.child(row);
        }

        v_flex()
            .id(SharedString::from(selector))
            .debug_selector(move || debug_selector)
            .role(accesskit::Role::Group)
            .aria_label(self.title.clone())
            .gap(px(8.))
            .w_full()
            .p(px(12.))
            .border_1()
            .border_color(border)
            .rounded(px(8.))
            .child(
                v_flex()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(foreground)
                            .child(self.title),
                    )
                    .when_some(self.description, |this, description| {
                        this.child(div().text_xs().text_color(muted).child(description))
                    }),
            )
            .child(body)
            .when_some(self.footer, |this, footer| this.child(footer))
            .map(|mut this| {
                this.style().refine(&self.style);
                this
            })
    }
}

/// 一行设置。
#[derive(IntoElement)]
pub struct SettingsRow {
    id: SharedString,
    title: SharedString,
    description: Option<SharedString>,
    control: Option<AnyElement>,
    on_click: Option<Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>>,
    disabled: bool,
    style: StyleRefinement,
}

impl SettingsRow {
    /// 创建一行设置。
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            description: None,
            control: None,
            on_click: None,
            disabled: false,
            style: StyleRefinement::default(),
        }
    }

    /// 设置行说明。
    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// 设置右侧控件。
    pub fn control(mut self, control: impl IntoElement) -> Self {
        self.control = Some(control.into_any_element());
        self
    }

    /// 整行可点（跳转类设置项）。
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }

    /// 设置禁用状态：变灰且不再响应点击与键盘。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl Styled for SettingsRow {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for SettingsRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let foreground = theme.tokens.foreground.color;
        let muted = theme.tokens.muted_foreground.color;
        let hover = theme.tokens.list_hover;
        let clickable = self.on_click.is_some() && !self.disabled;
        let selector = format!("settings-row-{}", self.id);
        let debug_selector = selector.clone();
        let title_selector = format!("settings-row-{}-title", self.id);
        let title_debug_selector = title_selector.clone();
        let control_selector = format!("settings-row-{}-control", self.id);
        let control_debug_selector = control_selector.clone();

        let focus_key = SharedString::from(format!("settings-row-focus-{}", self.id));
        let focus_handle = window
            .use_keyed_state(focus_key, cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let is_focused = focus_handle.is_focused(window);
        let click = self.on_click.clone();
        let key_click = self.on_click.clone();

        h_flex()
            .id(SharedString::from(selector))
            .debug_selector(move || debug_selector)
            .role(accesskit::Role::Group)
            .aria_label(self.title.clone())
            .when_some(self.description.clone(), |this, description| {
                this.aria_description(description)
            })
            .aria_disabled(self.disabled)
            .w_full()
            .items_center()
            .gap(px(12.))
            .py(px(8.))
            .px(px(4.))
            .rounded(px(4.))
            .when(self.disabled, |this| this.opacity(0.5))
            .when(clickable, |this| {
                this.cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .track_focus(&focus_handle.tab_index(0).tab_stop(true))
                    .focus_ring(is_focused, px(2.), window, cx)
                    .on_click(move |event, window, cx| {
                        if let Some(click) = &click {
                            click(event, window, cx);
                        }
                    })
                    .on_key_down(move |event, window, cx| {
                        let key = event.keystroke.key.as_str();
                        if key.eq_ignore_ascii_case("enter") || key.eq_ignore_ascii_case("space") {
                            if let Some(click) = &key_click {
                                click(&ClickEvent::default(), window, cx);
                            }
                            cx.stop_propagation();
                        }
                    })
                    .on_a11y_action(AccessibleAction::Click, {
                        let click = self.on_click.clone();
                        move |_, window, cx| {
                            if let Some(click) = &click {
                                click(&ClickEvent::default(), window, cx);
                            }
                        }
                    })
            })
            .child(
                v_flex()
                    .id(SharedString::from(title_selector))
                    .debug_selector(move || title_debug_selector)
                    .flex_1()
                    .min_w(px(0.))
                    .gap(px(2.))
                    .child(div().text_sm().text_color(foreground).child(self.title))
                    .when_some(self.description, |this, description| {
                        this.child(div().text_xs().text_color(muted).child(description))
                    }),
            )
            .when_some(self.control, |this, control| {
                this.child(
                    div()
                        .id(SharedString::from(control_selector))
                        .debug_selector(move || control_debug_selector)
                        .flex_shrink_0()
                        .child(control),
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
    use super::{SettingsList, SettingsRow, SettingsSection};
    use crate::{
        Context, InteractiveElement as _, IntoElement, Modifiers, ParentElement as _, Render,
        Styled as _, TestAppContext, VisualTestContext, Window, div, px,
    };
    use serde_json::Value;
    use std::cell::RefCell;
    use std::rc::Rc;

    struct Host {
        clicks: Rc<RefCell<Vec<&'static str>>>,
        disabled: bool,
        max_width: Option<crate::Pixels>,
    }

    impl Render for Host {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let sink = self.clicks.clone();
            let mut row = SettingsRow::new("theme", "主题")
                .description("跟随系统或手动选择")
                .control(
                    div()
                        .id("theme-control")
                        .debug_selector(|| "theme-control".to_string())
                        .child("浅色"),
                )
                .on_click(move |_, _, _| sink.borrow_mut().push("theme"));
            if self.disabled {
                row = row.disabled(true);
            }

            let section = SettingsSection::new("appearance", "外观")
                .description("决定界面配色")
                .row(row);
            let list = SettingsList::new().section(section);
            div().w_full().child(match self.max_width {
                Some(max_width) => list.max_width(max_width).into_any_element(),
                None => list.into_any_element(),
            })
        }
    }

    fn setup(
        cx: &mut TestAppContext,
        disabled: bool,
        max_width: Option<crate::Pixels>,
    ) -> (Rc<RefCell<Vec<&'static str>>>, &mut VisualTestContext) {
        cx.update(crate::theme::init);
        let clicks: Rc<RefCell<Vec<&'static str>>> = Rc::default();
        let sink = clicks.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Host {
            clicks: sink,
            disabled,
            max_width,
        });
        (clicks, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
    }

    #[rgpui::test]
    fn section_and_row_expose_labels_and_descriptions(cx: &mut TestAppContext) {
        let (_, cx) = setup(cx, false, None);
        draw(cx);
        cx.update(|window, cx| {
            window.force_a11y_active_for_test();
            _ = window.draw(cx);
        });
        let json = cx
            .update(|window, _| window.debug_a11y_tree_json())
            .expect("无障碍树未捕获");
        let tree: Value = serde_json::from_str(&json).expect("树 JSON 必可解析");
        let nodes = tree["nodes"].as_object().expect("nodes 必为对象");

        let section = nodes
            .values()
            .find(|node| node["aria"]["label"] == "外观")
            .expect("分区必须以标签形式出现在无障碍树里");
        assert_eq!(section["aria"]["role"], "Group");

        let row = nodes
            .values()
            .find(|node| node["aria"]["label"] == "主题")
            .expect("设置行必须以标签形式出现在无障碍树里");
        assert_eq!(row["aria"]["role"], "Group");
        assert_eq!(row["aria"]["description"], "跟随系统或手动选择");
    }

    #[rgpui::test]
    fn control_is_placed_after_the_title(cx: &mut TestAppContext) {
        let (_, cx) = setup(cx, false, None);
        draw(cx);

        let title = cx
            .debug_bounds("settings-row-theme-title")
            .expect("标题边界");
        let control = cx
            .debug_bounds("settings-row-theme-control")
            .expect("控件边界");
        assert!(
            control.origin.x >= title.origin.x + title.size.width,
            "控件应在标题右侧，实际 title={:?} control={:?}",
            title,
            control
        );
    }

    #[rgpui::test]
    fn clickable_row_fires_on_click_and_enter(cx: &mut TestAppContext) {
        let (clicks, cx) = setup(cx, false, None);
        draw(cx);

        let bounds = cx.debug_bounds("settings-row-theme").expect("设置行边界");
        cx.simulate_click(bounds.center(), Modifiers::default());
        draw(cx);
        assert_eq!(clicks.borrow().as_slice(), &["theme"]);

        cx.update(|window, cx| {
            window.focus_next(cx);
            assert!(window.focused(cx).is_some(), "整行可点时应进入 Tab 顺序");
        });
        draw(cx);
        cx.simulate_keystrokes("enter");
        draw(cx);
        assert_eq!(clicks.borrow().as_slice(), &["theme", "theme"]);
    }

    #[rgpui::test]
    fn disabled_row_ignores_click_and_keyboard(cx: &mut TestAppContext) {
        let (clicks, cx) = setup(cx, true, None);
        draw(cx);

        let bounds = cx.debug_bounds("settings-row-theme").expect("设置行边界");
        cx.simulate_click(bounds.center(), Modifiers::default());
        draw(cx);
        assert!(clicks.borrow().is_empty(), "禁用行不应响应点击");

        cx.update(|window, cx| {
            window.focus_next(cx);
            assert!(window.focused(cx).is_none(), "禁用行不应进入 Tab 顺序");
        });
        cx.simulate_keystrokes("enter");
        draw(cx);
        assert!(clicks.borrow().is_empty(), "禁用行不应响应键盘");
    }

    #[rgpui::test]
    fn list_respects_max_width(cx: &mut TestAppContext) {
        let (_, cx) = setup(cx, false, Some(px(200.)));
        draw(cx);

        let section = cx
            .debug_bounds("settings-section-appearance")
            .expect("分区边界");
        assert!(
            section.size.width <= px(200.),
            "分区宽度应被 max_width 限制，实际 {}",
            section.size.width
        );
    }
}
