//! 底部导航栏组件（Material 风格，适合移动端主导航）。

use crate::{prelude::FluentBuilder as _, *};
use std::sync::Arc;

/// 底部导航项。
#[derive(Clone)]
pub struct BottomNavItem {
    /// 项标识。
    pub id: SharedString,
    /// 图标。
    pub icon: IconName,
    /// 文本标签。
    pub label: SharedString,
    /// 可选角标文本。
    pub badge: Option<SharedString>,
}

impl BottomNavItem {
    /// 创建底部导航项。
    pub fn new(
        id: impl Into<SharedString>,
        icon: IconName,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            icon,
            label: label.into(),
            badge: None,
        }
    }

    /// 设置角标文本。
    pub fn badge(mut self, badge: impl Into<SharedString>) -> Self {
        self.badge = Some(badge.into());
        self
    }
}

/// 底部导航栏（Material 风格，适合移动端主导航）。
#[derive(IntoElement)]
pub struct BottomNav {
    /// 元素 ID。
    id: ElementId,
    /// 导航项。
    items: Vec<BottomNavItem>,
    /// 当前选中项 ID。
    selected: Option<SharedString>,
    /// 选中回调。
    on_select: Option<Arc<dyn Fn(&SharedString, &mut Window, &mut App) + Send + Sync>>,
    /// 用户样式。
    style: StyleRefinement,
}

impl BottomNav {
    /// 创建底部导航栏。
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            items: Vec::new(),
            selected: None,
            on_select: None,
            style: StyleRefinement::default(),
        }
    }

    /// 设置导航项。
    pub fn items(mut self, items: impl IntoIterator<Item = BottomNavItem>) -> Self {
        self.items = items.into_iter().collect();
        self
    }

    /// 设置当前选中项。
    pub fn selected(mut self, selected: impl Into<SharedString>) -> Self {
        self.selected = Some(selected.into());
        self
    }

    /// 设置选中回调。
    pub fn on_select(
        mut self,
        handler: impl Fn(&SharedString, &mut Window, &mut App) + Send + Sync + 'static,
    ) -> Self {
        self.on_select = Some(Arc::new(handler));
        self
    }
}

impl Styled for BottomNav {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for BottomNav {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let primary = theme.tokens.primary;
        let muted = theme.tokens.muted_foreground;
        let border = theme.tokens.border;
        let surface = theme.tokens.background;
        let selected = self.selected.clone();
        let on_select = self.on_select.clone();
        let user_style = self.style;
        let bottom_inset = window.safe_area_insets().bottom;

        div()
            .id(self.id)
            .flex()
            .flex_row()
            .w_full()
            .border_t_1()
            .border_color(border)
            .bg(surface)
            // 适配移动端系统导航栏/手势区，避免底栏与系统栏重叠。
            .pb(bottom_inset)
            .map(|mut this| {
                this.style().refine(&user_style);
                this
            })
            .children(self.items.into_iter().map(|item| {
                let is_selected = selected.as_ref() == Some(&item.id);
                let color = if is_selected { primary } else { muted };
                let item_id = item.id.clone();
                let on_select = on_select.clone();
                let badge = item.badge.clone();

                div()
                    .id(ElementId::Name(format!("bottom-nav-{}", item_id).into()))
                    .flex()
                    .flex_col()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap(px(4.0))
                    .py(px(10.0))
                    .min_h(px(64.0))
                    .cursor_pointer()
                    .child(
                        div()
                            .relative()
                            .child(Icon::new(item.icon).with_size(px(20.0)).text_color(color))
                            .when_some(badge, |d, badge| {
                                d.child(
                                    div()
                                        .absolute()
                                        .top(px(-6.0))
                                        .right(px(-10.0))
                                        .min_w(px(16.0))
                                        .h(px(16.0))
                                        .px(px(4.0))
                                        .rounded_full()
                                        .bg(theme.tokens.danger)
                                        .text_color(theme.tokens.danger_foreground)
                                        .text_size(px(10.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(badge),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(color)
                            .child(item.label),
                    )
                    .when_some(on_select, |d, on_select| {
                        d.on_mouse_up(MouseButton::Left, move |_, window, cx| {
                            on_select(&item_id, window, cx);
                        })
                    })
            }))
    }
}
