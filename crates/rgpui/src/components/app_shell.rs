//! 应用壳：一份目的地数据，按窗口档位切换底栏 / rail / 抽屉。
//!
//! 业务侧只声明导航目的地和页面内容；窄屏、桌面窄窗口、宽窗口各自得到
//! 合适的主导航，不需要维护两套组件树。

use super::{app_bar::AppBar, bottom_nav::BottomNav, nav::NavDestination, nav_rail::NavRail};
use crate::{prelude::FluentBuilder as _, *};
use smallvec::SmallVec;
use std::sync::Arc;

type NavSelect = Arc<dyn Fn(&SharedString, &mut Window, &mut App) + Send + Sync>;

/// 应用壳。
#[derive(IntoElement)]
pub struct AppShell {
    id: ElementId,
    destinations: Vec<NavDestination>,
    selected: SharedString,
    on_select: Option<NavSelect>,
    top_bar: Option<AnyElement>,
    title: Option<SharedString>,
    content: Option<AnyElement>,
    fab: Option<AnyElement>,
    overlays: SmallVec<[AnyElement; 2]>,
    /// 显式尺寸档位（移动端横屏/分屏强制 Compact 时用）。
    size_class_override: Option<WindowSizeClass>,
    style: StyleRefinement,
}

impl AppShell {
    /// 创建应用壳。
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            destinations: Vec::new(),
            selected: SharedString::default(),
            on_select: None,
            top_bar: None,
            title: None,
            content: None,
            fab: None,
            overlays: SmallVec::new(),
            size_class_override: None,
            style: StyleRefinement::default(),
        }
    }

    /// 设置主导航目的地。
    pub fn destinations(mut self, destinations: impl IntoIterator<Item = NavDestination>) -> Self {
        self.destinations = destinations.into_iter().collect();
        self
    }

    /// 设置当前选中的目的地。
    pub fn selected(mut self, selected: impl Into<SharedString>) -> Self {
        self.selected = selected.into();
        self
    }

    /// 设置导航切换回调。
    pub fn on_select(
        mut self,
        handler: impl Fn(&SharedString, &mut Window, &mut App) + Send + Sync + 'static,
    ) -> Self {
        self.on_select = Some(Arc::new(handler));
        self
    }

    /// 完全自定义顶栏；设置后 `title` 不再生效。
    pub fn top_bar(mut self, top_bar: impl IntoElement) -> Self {
        self.top_bar = Some(top_bar.into_any_element());
        self
    }

    /// 未提供自定义顶栏时使用的标题。
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// 设置主体内容。
    pub fn content(mut self, content: impl IntoElement) -> Self {
        self.content = Some(content.into_any_element());
        self
    }

    /// 设置悬浮操作按钮，放在内容区右下角。
    pub fn fab(mut self, fab: impl IntoElement) -> Self {
        self.fab = Some(fab.into_any_element());
        self
    }

    /// 追加一个浮层（对话框 / 抽屉 / 通知等）。
    pub fn overlay(mut self, overlay: impl IntoElement) -> Self {
        self.overlays.push(overlay.into_any_element());
        self
    }

    /// 显式指定尺寸档位，覆盖按窗口宽度的自动推导。
    ///
    /// 移动端横屏/分屏想继续用底部导航时传 `WindowSizeClass::Compact`。
    pub fn size_class(mut self, class: WindowSizeClass) -> Self {
        self.size_class_override = Some(class);
        self
    }
}

impl Styled for AppShell {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

/// 顶栏 + 内容的纵向栈。
fn main_column(top_bar: impl IntoElement, body: impl IntoElement) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .child(top_bar)
        .child(body)
        .into_any_element()
}

impl RenderOnce for AppShell {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let class = WindowSizeClass::resolve(
            self.size_class_override,
            WindowSizeClass::from_window(window),
        );
        let id = self.id.clone();
        let selected = self.selected.clone();
        let title = self.title.clone();
        let on_select = self.on_select.clone();
        let user_style = self.style;

        let top_bar = self.top_bar.unwrap_or_else(|| {
            title
                .map(|title| {
                    AppBar::new(ElementId::Name(format!("{}-app-bar", id).into()))
                        .title(title)
                        .into_any_element()
                })
                .unwrap_or_else(|| div().into_any_element())
        });

        let content = div()
            .relative()
            .flex_1()
            .min_w(px(0.0))
            .max_w(class.content_max_width())
            .child(self.content.unwrap_or_else(|| div().into_any_element()))
            .when_some(self.fab, |this, fab| {
                this.child(div().absolute().bottom(px(16.0)).right(px(16.0)).child(fab))
            });

        let body = div()
            .flex()
            .flex_1()
            .min_h(px(0.0))
            .min_w(px(0.0))
            .child(content);

        let destinations = self.destinations;

        let shell = match class {
            WindowSizeClass::Compact => {
                let mut nav = BottomNav::new(ElementId::Name(format!("{}-nav", id).into()))
                    .items(destinations)
                    .selected(selected);
                if let Some(handler) = on_select {
                    nav = nav.on_select(move |id, window, cx| handler(id, window, cx));
                }
                div()
                    .flex()
                    .flex_col()
                    .h_full()
                    .min_h(px(0.0))
                    .child(top_bar)
                    .child(body)
                    .child(nav)
            }
            WindowSizeClass::Medium => {
                let mut rail = NavRail::new(ElementId::Name(format!("{}-rail", id).into()))
                    .destinations(destinations)
                    .selected(selected);
                if let Some(handler) = on_select {
                    rail = rail.on_select(move |id, window, cx| handler(id, window, cx));
                }
                div()
                    .flex()
                    .flex_row()
                    .h_full()
                    .min_h(px(0.0))
                    .child(rail)
                    .child(main_column(top_bar, body))
            }
            WindowSizeClass::Expanded => {
                let mut drawer = NavRail::drawer(ElementId::Name(format!("{}-drawer", id).into()))
                    .destinations(destinations)
                    .selected(selected);
                if let Some(handler) = on_select {
                    drawer = drawer.on_select(move |id, window, cx| handler(id, window, cx));
                }
                div()
                    .flex()
                    .flex_row()
                    .h_full()
                    .min_h(px(0.0))
                    .child(drawer)
                    .child(main_column(top_bar, body))
            }
        };

        shell.children(self.overlays).map(|mut this| {
            this.style().refine(&user_style);
            this
        })
    }
}
