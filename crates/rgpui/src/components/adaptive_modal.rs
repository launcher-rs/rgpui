//! 自适应浮层：窄窗口底部弹层，宽窗口居中对话框，内容只写一份。
//!
//! 业务侧声明标题、正文与动作，由窗口档位决定呈现方式；弹层宽度、圆角
//! 和底部留白同时受风格族与安全区影响。

use crate::{prelude::FluentBuilder as _, *};
use smallvec::SmallVec;
use std::{rc::Rc, time::Duration};

/// 浮层呈现方式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ModalPresentation {
    /// 按窗口档位自动选择：窄窗口底部弹层，其余居中对话框。
    #[default]
    Auto,
    /// 强制底部弹层。
    Sheet,
    /// 强制居中对话框。
    Dialog,
}

impl ModalPresentation {
    /// 解析成具体呈现方式。
    #[must_use]
    pub const fn resolve(self, class: WindowSizeClass) -> Self {
        match self {
            Self::Auto => {
                if class.is_compact() {
                    Self::Sheet
                } else {
                    Self::Dialog
                }
            }
            other => other,
        }
    }
}

/// 自适应浮层。
#[derive(IntoElement)]
pub struct AdaptiveModal {
    id: ElementId,
    title: Option<SharedString>,
    description: Option<SharedString>,
    content: Option<AnyElement>,
    actions: SmallVec<[AnyElement; 2]>,
    presentation: ModalPresentation,
    close_on_backdrop_click: bool,
    on_close: Option<Rc<dyn Fn(&mut Window, &mut App)>>,
    style: StyleRefinement,
}

impl AdaptiveModal {
    /// 创建自适应浮层。
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            title: None,
            description: None,
            content: None,
            actions: SmallVec::new(),
            presentation: ModalPresentation::Auto,
            close_on_backdrop_click: true,
            on_close: None,
            style: StyleRefinement::default(),
        }
    }

    /// 标题。
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// 说明文字。
    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// 正文内容。
    pub fn content(mut self, content: impl IntoElement) -> Self {
        self.content = Some(content.into_any_element());
        self
    }

    /// 追加一个底部动作。
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }

    /// 指定呈现方式；默认按窗口档位自动选择。
    pub fn presentation(mut self, presentation: ModalPresentation) -> Self {
        self.presentation = presentation;
        self
    }

    /// 点击遮罩是否关闭，默认关闭。
    pub fn close_on_backdrop_click(mut self, close: bool) -> Self {
        self.close_on_backdrop_click = close;
        self
    }

    /// 关闭回调。
    pub fn on_close(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_close = Some(Rc::new(handler));
        self
    }
}

impl Styled for AdaptiveModal {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

/// 浮层接近屏幕底部时应留出的距离（安全区 + 边距）。
///
/// `Toast` / `SnackBar` 这类贴边浮层用它定位，避免叠在系统手势区上。
#[must_use]
pub fn overlay_bottom_offset(window: &Window, class: WindowSizeClass) -> Pixels {
    let margin = if class.is_expanded() {
        px(24.0)
    } else {
        px(16.0)
    };
    window.safe_area_insets().bottom + margin
}

impl RenderOnce for AdaptiveModal {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let class = WindowSizeClass::from_window(window);
        let presentation = self.presentation.resolve(class);
        let family = theme.style_family;
        let background = theme.tokens.background;
        let border = theme.tokens.border;
        let foreground = theme.tokens.foreground;
        let muted_foreground = theme.tokens.muted_foreground;
        let font_size = theme.font_size;
        let bottom_inset = window.safe_area_insets().bottom;
        let dialog_width = family.dialog_width();
        let sheet_radius = family.sheet_radius();
        let on_close = self.on_close.clone();
        let user_style = self.style;
        let close_on_backdrop = self.close_on_backdrop_click;
        let has_header = self.title.is_some() || self.description.is_some();

        let header = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .when_some(self.title, |this, title| {
                this.child(
                    div()
                        .text_size(font_size * 1.15)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(foreground)
                        .child(title),
                )
            })
            .when_some(self.description, |this, description| {
                this.child(
                    div()
                        .text_size(font_size * 0.85)
                        .text_color(muted_foreground)
                        .child(description),
                )
            });

        let actions = (!self.actions.is_empty()).then(|| {
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(8.0))
                .children(self.actions)
        });

        let body = div()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .px(px(20.0))
            .py(px(16.0))
            .when(has_header, |this| this.child(header))
            .when_some(self.content, |this, content| this.child(content))
            .when_some(actions, |this, actions| this.child(actions));

        let panel = match presentation {
            ModalPresentation::Sheet => div()
                .id(ElementId::Name(format!("{}-sheet", self.id).into()))
                .occlude()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .max_h(px(560.0))
                .flex()
                .flex_col()
                .bg(background)
                .border_t_1()
                .border_color(border)
                .rounded_tl(sheet_radius)
                .rounded_tr(sheet_radius)
                .pb(bottom_inset)
                .shadow(vec![BoxShadow {
                    color: hsla(0.0, 0.0, 0.0, 0.3),
                    offset: point(px(0.0), px(-4.0)),
                    blur_radius: px(24.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .child(body)
                .on_mouse_down(MouseButton::Left, |_, _, _| {})
                .with_animation(
                    ElementId::Name(format!("{}-sheet-slide", self.id).into()),
                    Animation::new(Duration::from_millis(220)).with_easing(crate::ease_out_cubic),
                    |this, delta| this.mb(px(-600.0 * (1.0 - delta))),
                )
                .into_any_element(),
            _ => div()
                .id(ElementId::Name(format!("{}-dialog", self.id).into()))
                .occlude()
                .absolute()
                .top(px(0.0))
                .left(px(0.0))
                .right(px(0.0))
                .bottom(px(0.0))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .w(dialog_width)
                        .max_w(relative(0.9))
                        .max_h(relative(0.85))
                        .flex()
                        .flex_col()
                        .rounded_lg()
                        .border_1()
                        .border_color(border)
                        .bg(background)
                        .overflow_hidden()
                        .shadow(vec![BoxShadow {
                            color: hsla(0.0, 0.0, 0.0, 0.3),
                            offset: point(px(0.0), px(8.0)),
                            blur_radius: px(32.0),
                            spread_radius: px(0.0),
                            inset: false,
                        }])
                        .child(body)
                        .on_mouse_down(MouseButton::Left, |_, _, _| {}),
                )
                .into_any_element(),
        };

        deferred(
            div()
                .id(self.id)
                .occlude()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .bg(hsla(0.0, 0.0, 0.0, 0.5))
                .when(close_on_backdrop, |this| {
                    let on_close = on_close.clone();
                    this.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        if let Some(handler) = on_close.as_ref() {
                            handler(window, cx);
                        }
                    })
                })
                .child(panel)
                .map(|mut this| {
                    this.style().refine(&user_style);
                    this
                }),
        )
        .with_priority(1)
    }
}

#[cfg(test)]
mod tests {
    use super::{ModalPresentation, WindowSizeClass};

    #[test]
    fn auto_presentation_follows_size_class() {
        assert_eq!(
            ModalPresentation::Auto.resolve(WindowSizeClass::Compact),
            ModalPresentation::Sheet
        );
        assert_eq!(
            ModalPresentation::Auto.resolve(WindowSizeClass::Medium),
            ModalPresentation::Dialog
        );
        assert_eq!(
            ModalPresentation::Auto.resolve(WindowSizeClass::Expanded),
            ModalPresentation::Dialog
        );
    }

    #[test]
    fn forced_presentation_wins_over_size_class() {
        assert_eq!(
            ModalPresentation::Dialog.resolve(WindowSizeClass::Compact),
            ModalPresentation::Dialog
        );
        assert_eq!(
            ModalPresentation::Sheet.resolve(WindowSizeClass::Expanded),
            ModalPresentation::Sheet
        );
    }
}
