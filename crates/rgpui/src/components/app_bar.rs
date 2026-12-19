//! 统一顶栏：窄屏是普通标题栏，宽屏可放进自绘 `TitleBar` 使用。
//!
//! 顶栏自己处理顶部安全区；移动端与 WASM 不会绘制任何原生窗口控件。

use crate::{prelude::FluentBuilder as _, *};
use smallvec::SmallVec;

/// 应用顶栏。
#[derive(IntoElement)]
pub struct AppBar {
    id: ElementId,
    leading: Option<AnyElement>,
    title: Option<SharedString>,
    subtitle: Option<SharedString>,
    actions: SmallVec<[AnyElement; 2]>,
    bottom: Option<AnyElement>,
    style: StyleRefinement,
}

impl AppBar {
    /// 创建顶栏。
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            leading: None,
            title: None,
            subtitle: None,
            actions: SmallVec::new(),
            bottom: None,
            style: StyleRefinement::default(),
        }
    }

    /// 标题左侧区域（返回按钮、菜单按钮等）。
    pub fn leading(mut self, element: impl IntoElement) -> Self {
        self.leading = Some(element.into_any_element());
        self
    }

    /// 主标题。
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// 副标题，跟在主标题下方。
    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    /// 追加一个右侧动作。
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }

    /// 顶栏底部的附加行（标签页、搜索框等）。
    pub fn bottom(mut self, element: impl IntoElement) -> Self {
        self.bottom = Some(element.into_any_element());
        self
    }

    /// 桌面端把顶栏放进自绘 `TitleBar` 时使用的窗口选项。
    ///
    /// 移动端与 WASM 返回默认选项，避免出现无意义的窗口按钮。
    #[must_use]
    pub fn window_options() -> WindowOptions {
        if crate::mobile::IS_MOBILE || cfg!(target_family = "wasm") {
            WindowOptions::default()
        } else {
            crate::title_bar::TitleBar::window_options()
        }
    }
}

impl Styled for AppBar {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for AppBar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let top_inset = window.safe_area_insets().top;
        let title_color = theme.tokens.foreground;
        let subtitle_color = theme.tokens.muted_foreground;
        let user_style = self.style;
        let family = theme.style_family;
        let bar_height = family.bar_height(crate::mobile::prefers_touch_targets());
        let title_size = if family.is_cupertino() {
            px(17.0)
        } else {
            px(16.0)
        };

        div()
            .id(self.id)
            .w_full()
            .pt(top_inset)
            .bg(theme.tokens.background)
            .border_b_1()
            .border_color(theme.tokens.border)
            .child(
                h_flex()
                    .h(bar_height)
                    .w_full()
                    .items_center()
                    .gap(px(12.0))
                    .px(px(12.0))
                    .when_some(self.leading, |this, leading| this.child(leading))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .when_some(self.title, |this, title| {
                                this.child(
                                    div()
                                        .text_size(title_size)
                                        .text_color(title_color)
                                        .child(title),
                                )
                            })
                            .when_some(self.subtitle, |this, subtitle| {
                                this.child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(subtitle_color)
                                        .child(subtitle),
                                )
                            }),
                    )
                    .children(self.actions),
            )
            .when_some(self.bottom, |this, bottom| this.child(bottom))
            .map(|mut this| {
                this.style().refine(&user_style);
                this
            })
    }
}
