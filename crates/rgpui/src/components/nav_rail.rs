//! 侧边导航：图标 rail 与常驻抽屉，和 `BottomNav` 共用一份目的地数据。
//!
//! 窄窗口用底栏、中等窗口用 rail、宽窗口用常驻抽屉，三者消费同一个
//! [`NavDestination`] 列表；切换档位只换呈现，不换状态。
//!
//! 条目支持 hover 高亮、键盘 Tab 焦点与 Enter / Space 激活。

use super::nav::NavDestination;
use crate::{prelude::FluentBuilder as _, *};
use std::sync::Arc;

type NavSelect = Arc<dyn Fn(&SharedString, &mut Window, &mut App) + Send + Sync>;

/// 图标 rail 的推荐宽度（逻辑像素）。
pub const NAV_RAIL_WIDTH: f32 = 88.0;

/// 常驻抽屉的推荐宽度（逻辑像素）。
pub const NAV_DRAWER_WIDTH: f32 = 224.0;

/// 侧边导航。
///
/// 默认是图标 rail（`expanded == false`）；调用 [`NavRail::expanded`] 或
/// 用 [`NavRail::drawer`] 创建则显示图标 + 文字。
#[derive(IntoElement)]
pub struct NavRail {
    id: ElementId,
    destinations: Vec<NavDestination>,
    selected: Option<SharedString>,
    on_select: Option<NavSelect>,
    expanded: bool,
    style: StyleRefinement,
}

impl NavRail {
    /// 创建图标 rail。
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            destinations: Vec::new(),
            selected: None,
            on_select: None,
            expanded: false,
            style: StyleRefinement::default(),
        }
    }

    /// 创建常驻抽屉（图标 + 文字）。
    pub fn drawer(id: impl Into<ElementId>) -> Self {
        Self::new(id).expanded(true)
    }

    /// 设置导航目的地。
    pub fn destinations(mut self, destinations: impl IntoIterator<Item = NavDestination>) -> Self {
        self.destinations = destinations.into_iter().collect();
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

    /// 是否显示文字标签。
    #[must_use]
    pub fn expanded(mut self, expanded: bool) -> Self {
        self.expanded = expanded;
        self
    }

    /// 当前呈现宽度。
    #[must_use]
    pub fn width(&self) -> Pixels {
        px(if self.expanded {
            NAV_DRAWER_WIDTH
        } else {
            NAV_RAIL_WIDTH
        })
    }
}

impl Styled for NavRail {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for NavRail {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let primary = theme.tokens.primary;
        let muted = theme.tokens.muted_foreground;
        let selected_bg = theme.tokens.accent;
        let hover_bg = theme.tokens.muted;
        let border = theme.tokens.border;
        let surface = theme.tokens.background;
        let ring = theme.tokens.ring;
        let danger = theme.tokens.danger;
        let danger_foreground = theme.tokens.danger_foreground;
        // Cupertino 的圆角更圆；组件树不变，只切形状。
        let rounder = theme.style_family.is_cupertino();

        let selected = self.selected.clone();
        let on_select = self.on_select.clone();
        let expanded = self.expanded;
        let width = self.width();
        let top_inset = window.safe_area_insets().top;
        let bottom_inset = window.safe_area_insets().bottom;

        div()
            .id(self.id)
            .flex()
            .flex_col()
            .w(width)
            .h_full()
            .min_h(px(0.0))
            .gap(px(4.0))
            .pt(top_inset + px(12.0))
            .pb(bottom_inset + px(12.0))
            .when(expanded, |this| this.px(px(12.0)))
            .when(!expanded, |this| this.px(px(8.0)))
            .border_r_1()
            .border_color(border)
            .bg(surface)
            .children(self.destinations.into_iter().map(|item| {
                let is_selected = selected.as_ref() == Some(&item.id);
                let enabled = item.enabled;
                let color = if !enabled {
                    muted
                } else if is_selected {
                    primary
                } else {
                    muted
                };
                let item_id = item.id.clone();
                let click_id = item.id.clone();
                let on_select = on_select.clone();
                let badge = item.badge.clone();

                let mut node = div()
                    .id(ElementId::Name(format!("nav-rail-{}", item_id).into()))
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .px(px(10.0))
                    .py(px(10.0))
                    .min_h(crate::mobile::touch_target())
                    .when(rounder, |this| this.rounded_lg())
                    .when(!rounder, |this| this.rounded_md())
                    .when(expanded, |this| this.justify_start())
                    .when(!expanded, |this| {
                        this.flex_col().justify_center().gap(px(4.0))
                    })
                    .when(is_selected && enabled, |this| this.bg(selected_bg))
                    .when(enabled, |this| {
                        this.cursor_pointer()
                            .hover(move |style| style.bg(hover_bg))
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(move |style| style.border_1().border_color(ring))
                    })
                    .child(
                        div()
                            .relative()
                            .child(Icon::new(item.icon).with_size(px(20.0)).text_color(color))
                            .when_some(badge, |this, badge| {
                                this.child(
                                    div()
                                        .absolute()
                                        .top(px(-6.0))
                                        .right(px(-8.0))
                                        .min_w(px(16.0))
                                        .h(px(16.0))
                                        .px(px(4.0))
                                        .rounded_full()
                                        .bg(danger)
                                        .text_color(danger_foreground)
                                        .text_size(px(10.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(badge),
                                )
                            }),
                    )
                    .when(expanded, |this| {
                        this.child(
                            div()
                                .text_size(px(13.0))
                                .text_color(color)
                                .child(item.label),
                        )
                    });

                if enabled {
                    node = node.when_some(on_select, move |this, on_select| {
                        this.on_click(move |_, window, cx| {
                            on_select(&click_id, window, cx);
                        })
                    });
                }
                node.into_any_element()
            }))
            .map(|this| {
                let mut this = this;
                this.style().refine(&self.style);
                this
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{NAV_DRAWER_WIDTH, NAV_RAIL_WIDTH, NavRail};
    use crate::px;

    #[test]
    fn rail_and_drawer_report_their_widths() {
        let rail = NavRail::new("rail");
        assert!(!rail.expanded);
        assert_eq!(rail.width(), px(NAV_RAIL_WIDTH));

        let drawer = NavRail::drawer("drawer");
        assert!(drawer.expanded);
        assert_eq!(drawer.width(), px(NAV_DRAWER_WIDTH));
        assert!(NAV_DRAWER_WIDTH > NAV_RAIL_WIDTH);
    }

    #[test]
    fn expanded_toggles_width() {
        let mut rail = NavRail::new("nav").expanded(true);
        assert_eq!(rail.width(), px(NAV_DRAWER_WIDTH));
        rail = rail.expanded(false);
        assert_eq!(rail.width(), px(NAV_RAIL_WIDTH));
    }
}
