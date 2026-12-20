//! 可展开卡片：带展开/收起动画的卡片组件。

use crate::{prelude::FluentBuilder as _, *};
use std::time::Duration;

use crate::animation::{durations, easing::easings};

/// 可展开卡片状态：管理展开/收起与动画过程。
pub struct ExpandableCardState {
    /// 是否已展开。
    is_expanded: bool,
    /// 是否正在动画。
    is_animating: bool,
    /// 是否正在展开（区分展开/收起动画）。
    is_expanding: bool,
    /// 动画版本号。
    animation_version: usize,
}

impl ExpandableCardState {
    /// 创建状态。
    pub fn new() -> Self {
        Self {
            is_expanded: false,
            is_animating: false,
            is_expanding: false,
            animation_version: 0,
        }
    }

    /// 是否已展开。
    pub fn is_expanded(&self) -> bool {
        self.is_expanded
    }

    /// 切换展开/收起。
    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.is_expanded {
            self.collapse(cx);
        } else {
            self.expand(cx);
        }
    }

    /// 展开卡片。
    pub fn expand(&mut self, cx: &mut Context<Self>) {
        if !self.is_expanded && !self.is_animating {
            self.is_expanded = true;
            self.is_expanding = true;
            self.is_animating = true;
            self.animation_version = self.animation_version.wrapping_add(1);
            cx.notify();

            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                _ = this.update(cx, |state, cx| {
                    state.is_animating = false;
                    state.is_expanding = false;
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// 收起卡片。
    pub fn collapse(&mut self, cx: &mut Context<Self>) {
        if self.is_expanded && !self.is_animating {
            self.is_expanding = false;
            self.is_animating = true;
            self.animation_version = self.animation_version.wrapping_add(1);
            cx.notify();

            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                _ = this.update(cx, |state, cx| {
                    state.is_expanded = false;
                    state.is_animating = false;
                    cx.notify();
                });
            })
            .detach();
        }
    }
}

/// 可展开卡片组件。
#[derive(IntoElement)]
pub struct ExpandableCard {
    /// 元素 ID。
    id: ElementId,
    /// 绑定状态实体。
    state: Entity<ExpandableCardState>,
    /// 可选的头部内容。设置后点击切换只绑定在头部，卡片内容区不再响应点击。
    header: Option<AnyElement>,
    /// 是否让整张卡片响应点击切换。设置 `header` 时自动关闭，避免与卡内按钮冲突。
    toggle_on_card_click: bool,
    /// 收起状态的内容。
    collapsed_content: Option<AnyElement>,
    /// 展开状态的内容。
    expanded_content: Option<AnyElement>,
    /// 动画时长。
    duration: Duration,
    /// 用户样式。
    style: StyleRefinement,
}

impl ExpandableCard {
    /// 创建可展开卡片。
    pub fn new(id: impl Into<ElementId>, state: Entity<ExpandableCardState>) -> Self {
        Self {
            id: id.into(),
            state,
            header: None,
            toggle_on_card_click: true,
            collapsed_content: None,
            expanded_content: None,
            duration: durations::NORMAL,
            style: StyleRefinement::default(),
        }
    }

    /// 设置卡片头部内容。
    ///
    /// 头部独立响应点击切换展开/收起，卡片其余部分（含其中的按钮等交互元素）
    /// 不再触发切换。这是避免「整卡点击」与卡内按钮冲突的推荐用法。
    pub fn header(mut self, content: impl IntoElement) -> Self {
        self.header = Some(content.into_any_element());
        // 有明确的头部可点击时关闭整卡点击，否则卡内按钮仍会误触切换。
        self.toggle_on_card_click = false;
        self
    }

    /// 是否让整张卡片响应点击切换，默认 `true`。
    ///
    /// 通常无需手动设置：调用 [`Self::header`] 会自动关闭整卡点击。
    /// 若完全自绘头部与切换逻辑，可显式传入 `false` 关闭内置点击处理。
    pub fn toggle_on_card_click(mut self, enabled: bool) -> Self {
        self.toggle_on_card_click = enabled;
        self
    }

    /// 设置收起状态的内容。
    pub fn collapsed(mut self, content: impl IntoElement) -> Self {
        self.collapsed_content = Some(content.into_any_element());
        self
    }

    /// 设置展开状态的内容。
    pub fn expanded(mut self, content: impl IntoElement) -> Self {
        self.expanded_content = Some(content.into_any_element());
        self
    }

    /// 设置动画时长。
    pub fn duration(mut self, duration: Duration) -> Self {
        self.duration = duration;
        self
    }
}

impl Styled for ExpandableCard {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for ExpandableCard {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let user_style = self.style;
        let state = self.state.read(cx);
        let is_expanded = state.is_expanded;
        let is_animating = state.is_animating;
        let is_expanding = state.is_expanding;
        let animation_version = state.animation_version;
        let duration = self.duration;
        let state_for_click = self.state.clone();
        let state_for_header_click = self.state.clone();

        let shadow = BoxShadow {
            color: hsla(0.0, 0.0, 0.0, 0.08),
            offset: point(px(0.0), px(1.0)),
            blur_radius: px(3.0),
            spread_radius: px(0.0),
            inset: false,
        };

        div()
            .id(self.id)
            .bg(theme.tokens.popover)
            .border_1()
            .border_color(theme.tokens.border)
            .rounded(theme.radius_lg)
            .shadow(vec![shadow])
            .overflow_hidden()
            .when(self.toggle_on_card_click, |this| {
                this.cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        state_for_click.update(cx, |s, cx| s.toggle(cx));
                    })
            })
            .when_some(self.header, |this, header| {
                this.child(
                    div()
                        .px(px(24.0))
                        .py(px(16.0))
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            state_for_header_click.update(cx, |s, cx| s.toggle(cx));
                        })
                        .child(header),
                )
            })
            .when(!is_expanded && !is_animating, |this| {
                this.when_some(self.collapsed_content, |this, content| {
                    this.child(div().px(px(24.0)).py(px(16.0)).child(content))
                })
            })
            .when(is_expanded || is_animating, |this| {
                this.when_some(self.expanded_content, |this, content| {
                    this.child(
                        div()
                            .id("expandable-content")
                            .px(px(24.0))
                            .py(px(16.0))
                            .overflow_hidden()
                            .child(content)
                            .with_animation(
                                ElementId::Name(format!("expand-{}", animation_version).into()),
                                Animation::new(duration).with_easing(easings::ease_out_cubic),
                                move |el, delta| {
                                    if is_expanding {
                                        el.opacity(delta)
                                    } else if is_animating && !is_expanding {
                                        el.opacity(1.0 - delta)
                                    } else {
                                        el.opacity(1.0)
                                    }
                                },
                            ),
                    )
                })
            })
            .map(|this| {
                let mut el = this;
                el.style().refine(&user_style);
                el
            })
    }
}

#[cfg(test)]
mod tests {
    // 显式导入，避免 `use super::*` 把 `rgpui::test` 宏带入本模块后
    // 让 `#[test]` 自递归展开。
    use super::{ExpandableCard, ExpandableCardState};
    use crate::{AppContext, ParentElement, div};

    #[rgpui::test]
    fn header_disables_card_wide_click(cx: &mut crate::TestAppContext) {
        let state = cx.new(|_| ExpandableCardState::new());
        let card = ExpandableCard::new("card", state).header(div().child("Title"));
        assert!(card.header.is_some(), "设置 header 后应保存头部元素");
        assert!(
            !card.toggle_on_card_click,
            "设置 header 后应关闭整卡点击，避免卡内按钮误触切换"
        );
    }

    #[rgpui::test]
    fn card_wide_click_enabled_by_default(cx: &mut crate::TestAppContext) {
        let state = cx.new(|_| ExpandableCardState::new());
        let card = ExpandableCard::new("card", state.clone());
        assert!(card.toggle_on_card_click, "默认整卡可点击切换");

        let card = ExpandableCard::new("card", state)
            .toggle_on_card_click(false)
            .header(div().child("Title"));
        assert!(!card.toggle_on_card_click, "显式关闭整卡点击后应保持关闭");
    }
}
