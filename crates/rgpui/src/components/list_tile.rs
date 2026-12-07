//! 列表项组件（Material 风格，适合移动端设置/信息列表）。

use crate::{prelude::FluentBuilder as _, *};
use std::sync::Arc;

/// 列表项（Material 风格，适合移动端设置/信息列表）。
#[derive(IntoElement)]
pub struct ListTile {
    /// 元素 ID。
    id: ElementId,
    /// 主标题。
    title: SharedString,
    /// 副标题。
    subtitle: Option<SharedString>,
    /// 前置图标。
    leading_icon: Option<IconName>,
    /// 尾部文本。
    trailing_text: Option<SharedString>,
    /// 尾部图标。
    trailing_icon: Option<IconName>,
    /// 点击回调。
    on_click: Option<Arc<dyn Fn(&ClickEvent, &mut Window, &mut App) + Send + Sync>>,
    /// 是否禁用。
    disabled: bool,
    /// 用户样式。
    style: StyleRefinement,
}

impl ListTile {
    /// 创建列表项。
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            subtitle: None,
            leading_icon: None,
            trailing_text: None,
            trailing_icon: None,
            on_click: None,
            disabled: false,
            style: StyleRefinement::default(),
        }
    }

    /// 设置副标题。
    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    /// 设置前置图标。
    pub fn leading_icon(mut self, icon: IconName) -> Self {
        self.leading_icon = Some(icon);
        self
    }

    /// 设置尾部文本。
    pub fn trailing_text(mut self, text: impl Into<SharedString>) -> Self {
        self.trailing_text = Some(text.into());
        self
    }

    /// 设置尾部图标。
    pub fn trailing_icon(mut self, icon: IconName) -> Self {
        self.trailing_icon = Some(icon);
        self
    }

    /// 设置点击回调。
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + Send + Sync + 'static,
    ) -> Self {
        self.on_click = Some(Arc::new(handler));
        self
    }

    /// 设置禁用状态。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl Styled for ListTile {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for ListTile {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let fg = theme.tokens.foreground;
        let muted = theme.tokens.muted_foreground;
        let border = theme.tokens.border;
        let hover = theme.tokens.list_hover;
        let user_style = self.style;
        let on_click = self.on_click;
        let disabled = self.disabled;

        div()
            .id(self.id)
            .flex()
            .items_center()
            .gap(px(12.0))
            .w_full()
            .px(px(16.0))
            .py(px(12.0))
            .border_b_1()
            .border_color(border)
            .when(!disabled, |d| d.cursor_pointer().hover(|s| s.bg(hover)))
            .when(disabled, |d| d.opacity(0.5))
            .map(|mut this| {
                this.style().refine(&user_style);
                this
            })
            .when_some(self.leading_icon, |d, icon| {
                d.child(Icon::new(icon).with_size(px(20.0)).text_color(muted))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .gap(px(2.0))
                    .min_w(px(0.0))
                    .child(div().text_size(px(14.0)).text_color(fg).child(self.title))
                    .when_some(self.subtitle, |d, subtitle| {
                        d.child(div().text_size(px(12.0)).text_color(muted).child(subtitle))
                    }),
            )
            .when_some(self.trailing_text, |d, text| {
                d.child(div().text_size(px(12.0)).text_color(muted).child(text))
            })
            .when_some(self.trailing_icon, |d, icon| {
                d.child(Icon::new(icon).with_size(px(16.0)).text_color(muted))
            })
            .when_some(on_click.filter(|_| !disabled), |d, on_click| {
                d.on_click(move |event, window, cx| {
                    on_click(event, window, cx);
                })
            })
    }
}
