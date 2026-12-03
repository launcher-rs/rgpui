//! 迷你工具栏（Mini toolbar）—— 选中文本/对象时就近浮出的紧凑命令条
//! （feature `ribbon`）。
//!
//! 与 [`QuickAccessToolbar`](crate::qat::QuickAccessToolbar) 复用同一套
//! [`QatItem`](crate::qat::QatItem)：按钮按**命令 id** 绑定，点击经
//! [`App::dispatch_command`](crate::App::dispatch_command) 派发。
//!
//! 迷你工具栏本身不决定「何时/在哪」出现，由调用方控制：用
//! [`MiniToolbar::at`] 以绝对定位钉在父容器坐标上（父容器需 `relative()`），
//! 拖动选择 / 右键 / 悬浮时按需渲染，四周留出边距避免遮住选区。
//!
//! 除命令按钮外，还可放任意元素（字体/字号下拉等）并分多行：
//!
//! ```ignore
//! use rgpui::mini_toolbar::MiniToolbar;
//! use rgpui::qat::QatItem;
//! use rgpui::{IconName, point, px};
//!
//! div().relative().size_full().child(
//!     MiniToolbar::new()
//!         .at(point(px(120.0), px(64.0)))
//!         .item(QatItem::button("app::Bold").icon(IconName::Asterisk))
//!         .row()  // 换行
//!         .element(Select::new(fonts))
//! )
//! ```
//!
//! 提示：工具栏会吞掉左键按下与鼠标移动事件，避免点击工具栏时触发父级
//! 拖选手势；点击外部关闭由调用方自行处理（工具栏不抢占全局事件）。

use crate::qat::{QatItem, render_item};
use crate::{
    Anchor, AnyElement, App, InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels,
    Point, RenderOnce, Styled, StyledExt as _, Window, anchored, h_flex, px, v_flex,
};

/// 一行迷你工具栏的内容：命令按钮或任意元素。
enum ToolbarEntry {
    Item(QatItem),
    Element(Box<dyn Fn(&mut Window, &mut App) -> AnyElement>),
}

/// 一行工具栏。
struct ToolbarRow {
    entries: Vec<ToolbarEntry>,
}

/// 迷你工具栏：选中后就近浮出的紧凑命令条，支持多行与自定义元素。
#[derive(IntoElement)]
pub struct MiniToolbar {
    rows: Vec<ToolbarRow>,
    at: Option<Point<Pixels>>,
    /// 窗口坐标锚点：由 rgpui 用 `anchored` 定位并自动防溢出。
    anchored_at: Option<Point<Pixels>>,
    gap: Pixels,
}

impl MiniToolbar {
    /// 创建空的迷你工具栏。
    pub fn new() -> Self {
        Self {
            rows: vec![ToolbarRow {
                entries: Vec::new(),
            }],
            at: None,
            anchored_at: None,
            gap: px(1.0),
        }
    }

    /// 追加一个项到当前行。
    pub fn item(mut self, item: impl Into<QatItem>) -> Self {
        if let Some(row) = self.rows.last_mut() {
            row.entries.push(ToolbarEntry::Item(item.into()));
        }
        self
    }

    /// 批量追加项到当前行（每一项都需可转换为 [`QatItem`]）。
    pub fn items<I>(mut self, items: I) -> Self
    where
        I: IntoIterator,
        I::Item: Into<QatItem>,
    {
        if let Some(row) = self.rows.last_mut() {
            row.entries
                .extend(items.into_iter().map(|i| ToolbarEntry::Item(i.into())));
        }
        self
    }

    /// 在当前行追加一个任意元素（字体/字号下拉等）。
    ///
    /// 传入闭包而非 `AnyElement`，因为元素每次渲染都要重新构造。
    pub fn element<F, E>(mut self, builder: F) -> Self
    where
        F: Fn(&mut Window, &mut App) -> E + 'static,
        E: IntoElement,
    {
        if let Some(row) = self.rows.last_mut() {
            row.entries
                .push(ToolbarEntry::Element(Box::new(move |window, cx| {
                    builder(window, cx).into_any_element()
                })));
        }
        self
    }

    /// 换到新的一行。
    pub fn row(mut self) -> Self {
        self.rows.push(ToolbarRow {
            entries: Vec::new(),
        });
        self
    }

    /// 设置按钮之间的间距。
    pub fn gap(mut self, gap: Pixels) -> Self {
        self.gap = gap;
        self
    }

    /// 以绝对定位放置在父容器坐标 `at` 处（父容器需为 `relative()`）。
    ///
    /// 不调用时按普通流式元素渲染，交给调用方自行布局。
    pub fn at(mut self, at: Point<Pixels>) -> Self {
        self.at = Some(at);
        self
    }

    /// 以**窗口坐标**锚定工具栏，由 rgpui 处理窗口内防溢出。
    ///
    /// 适合"选中文字后就近浮出"这类场景：选区坐标来自输入框的
    /// `range_to_bounds`（窗口坐标），无需自己换算父容器偏移。
    pub fn anchored_at(mut self, at: Point<Pixels>) -> Self {
        self.anchored_at = Some(at);
        self
    }
}

impl RenderOnce for MiniToolbar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let gap = self.gap;
        let bar = v_flex()
            .gap(px(2.0))
            .p(px(3.0))
            .popover_style(cx)
            .children(self.rows.into_iter().map(|row| {
                h_flex()
                    .gap(gap)
                    .items_center()
                    .children(row.entries.into_iter().map(|entry| match entry {
                        ToolbarEntry::Item(item) => render_item(&item, cx),
                        ToolbarEntry::Element(builder) => builder(_window, cx),
                    }))
            }))
            // 吞掉左键按下：避免点击工具栏时触发父级的拖选手势。
            .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                cx.stop_propagation();
            });

        match (self.anchored_at, self.at) {
            (Some(at), _) => anchored()
                .position(at)
                .anchor(Anchor::BottomLeft)
                .snap_to_window_with_margin(px(8.0))
                .child(bar)
                .into_any_element(),
            (None, Some(at)) => bar.absolute().left(at.x).top(at.y).into_any_element(),
            (None, None) => bar.into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    // 注：不能 `use super::*`——本模块的 glob 会把 `crate::test` 带进来遮蔽内置 `#[test]`。
    use super::MiniToolbar;
    use crate::qat::QatItem;
    use crate::{IntoElement, ParentElement as _, Render, Styled as _, Window, div, point, px};

    /// 流式渲染（不指定位置）冒烟测试。
    #[rgpui::test]
    fn renders_in_flow(cx: &mut crate::TestAppContext) {
        struct Probe;
        impl Render for Probe {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut crate::Context<Self>,
            ) -> impl IntoElement {
                MiniToolbar::new()
                    .item(QatItem::button("rgpui_test::Open"))
                    .item(QatItem::separator())
            }
        }

        let (_view, cx) = cx.add_window_view(|_window, _cx| Probe);
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
    }

    /// 绝对定位渲染冒烟测试。
    #[rgpui::test]
    fn renders_positioned(cx: &mut crate::TestAppContext) {
        struct Probe;
        impl Render for Probe {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut crate::Context<Self>,
            ) -> impl IntoElement {
                div().relative().size_full().child(
                    MiniToolbar::new()
                        .at(point(px(40.0), px(24.0)))
                        .item(QatItem::button("rgpui_test::Open")),
                )
            }
        }

        let (_view, cx) = cx.add_window_view(|_window, _cx| Probe);
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
    }

    /// 多行 + 自定义元素渲染冒烟测试。
    #[rgpui::test]
    fn renders_rows_and_elements(cx: &mut crate::TestAppContext) {
        struct Probe;
        impl Render for Probe {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut crate::Context<Self>,
            ) -> impl IntoElement {
                MiniToolbar::new()
                    .item(QatItem::button("rgpui_test::Open"))
                    .row()
                    .element(|_window, _cx| div().child("字体"))
            }
        }

        let (_view, cx) = cx.add_window_view(|_window, _cx| Probe);
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
    }
}
