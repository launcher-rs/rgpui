//! 控制台共用界面组件：标题栏、状态徽标、底栏、动作按钮、键帽与空态占位。
//!
//! 各面板统一用这里的组件拼装，保证标题栏 / 底栏高度、内边距与按钮外观一致。

use rgpui::{
    AnyElement, App, FontWeight, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, Rgba, SharedString, Styled, Window, div, px,
};

use super::theme::{
    accent_fg, amber_fg, border_color, bright_fg, header_bg, keycap_bg, muted_fg, panel_bg,
    selected_bg, surface_bg, text_fg,
};

/// 顶部标题栏高度（像素）。
pub(super) const HEADER_H: f32 = 34.0;
/// 底部操作栏高度（像素）。
pub(super) const FOOTER_H: f32 = 32.0;
/// 动作按钮高度（像素）。
const BUTTON_H: f32 = 22.0;

/// 顶部标题栏：左侧强调竖条 + 标题，右侧放状态徽标与滚动提示。
pub(super) fn header(title: impl Into<SharedString>, right: impl IntoElement) -> AnyElement {
    div()
        .h(px(HEADER_H))
        .w_full()
        .flex_none()
        .bg(header_bg())
        .border_b_1()
        .border_color(border_color())
        .px(px(12.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .flex_shrink_0()
                .child(
                    div()
                        .w(px(3.0))
                        .h(px(14.0))
                        .rounded(px(1.5))
                        .bg(accent_fg()),
                )
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::BOLD)
                        .text_color(bright_fg())
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(title.into()),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .flex_shrink_0()
                .child(right),
        )
        .into_any_element()
}

/// 状态徽标：圆点 + 文字，浮起底 + 描边，颜色只表达语义。
pub(super) fn status(color: Rgba, text: impl Into<SharedString>) -> AnyElement {
    div()
        .h(px(20.0))
        .px(px(8.0))
        .rounded(px(10.0))
        .bg(surface_bg())
        .border_1()
        .border_color(border_color())
        .flex()
        .items_center()
        .gap(px(5.0))
        .flex_shrink_0()
        .child(
            div()
                .text_xs()
                .text_color(color)
                .child(SharedString::from("●")),
        )
        .child(
            div()
                .text_xs()
                .text_color(color)
                .whitespace_nowrap()
                .child(text.into()),
        )
        .into_any_element()
}

/// 滚动提示（琥珀色小字）：上翻行数、下方剩余行数等。
pub(super) fn scroll_hint(text: impl Into<SharedString>) -> AnyElement {
    div()
        .text_xs()
        .text_color(amber_fg())
        .whitespace_nowrap()
        .child(text.into())
        .into_any_element()
}

/// 底部操作栏：左侧提示（可高亮为注意），右侧动作按钮组。
pub(super) fn footer(
    hints: impl Into<SharedString>,
    hints_color: Rgba,
    actions: impl IntoElement,
) -> AnyElement {
    div()
        .h(px(FOOTER_H))
        .w_full()
        .flex_none()
        .bg(panel_bg())
        .border_t_1()
        .border_color(border_color())
        .px(px(12.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex_1()
                .text_xs()
                .text_color(hints_color)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(hints.into()),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .flex_shrink_0()
                .child(actions),
        )
        .into_any_element()
}

/// 动作按钮的视觉级别。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ButtonKind {
    /// 主操作（蓝底）。
    Primary,
    /// 普通操作（浮起表面）。
    Secondary,
    /// 返回/退出类（琥珀强调）。
    Warn,
}

/// 键帽：小方块底色 + 粗体按键名（`r`、`Enter` 等）。
pub(super) fn keycap(key: impl Into<SharedString>, color: Rgba) -> AnyElement {
    div()
        .h(px(15.0))
        .px(px(4.0))
        .rounded(px(3.0))
        .bg(keycap_bg())
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .text_color(color)
                .whitespace_nowrap()
                .child(key.into()),
        )
        .into_any_element()
}

/// 动作按钮：键帽 + 文案，整块可点击。
pub(super) fn button(
    key: &'static str,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let (bg, border, key_fg, label_fg) = match kind {
        ButtonKind::Primary => (selected_bg(), accent_fg(), bright_fg(), bright_fg()),
        ButtonKind::Secondary => (surface_bg(), border_color(), accent_fg(), text_fg()),
        ButtonKind::Warn => (surface_bg(), border_color(), amber_fg(), amber_fg()),
    };
    div()
        .h(px(BUTTON_H))
        .px(px(6.0))
        .rounded(px(4.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .gap(px(5.0))
        .flex_shrink_0()
        .on_mouse_down(MouseButton::Left, on_click)
        .child(keycap(key, key_fg))
        .child(
            div()
                .text_xs()
                .text_color(label_fg)
                .whitespace_nowrap()
                .child(label.into()),
        )
        .into_any_element()
}

/// 列表/日志为空时的占位提示。
pub(super) fn empty_state(text: impl Into<SharedString>) -> AnyElement {
    div()
        .w_full()
        .py(px(24.0))
        .flex()
        .justify_center()
        .child(div().text_sm().text_color(muted_fg()).child(text.into()))
        .into_any_element()
}
