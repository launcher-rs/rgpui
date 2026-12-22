//! 控制台共用界面组件：标题栏、状态徽标、底栏、动作按钮与空态占位。
//!
//! 各面板统一用这里的组件拼装，保证标题栏 / 底栏高度、内边距与按钮外观一致。

use rgpui::prelude::FluentBuilder as _;
use rgpui::{
    AnyElement, App, FontWeight, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, Rgba, SharedString, Styled, Window, div, px,
};

use super::theme::{
    accent_fg, amber_fg, bright_fg, header_bg, muted_fg, panel_bg, selected_bg, surface_bg, text_fg,
};

/// 顶部标题栏高度（像素）：恰好一行字符格（20px），文本模式下标题与右侧状态同占一行。
///
/// 标题栏不画底边框：字符层会把边框折成整行 `─` 并盖掉同一行文字，改用底色区分。
pub(super) const HEADER_H: f32 = 20.0;
/// 底部操作栏高度（像素）：同样恰好一行字符格，按钮与提示落在同一字符行。
pub(super) const FOOTER_H: f32 = 20.0;

/// 顶部标题栏：左侧标题，右侧放状态徽标与滚动提示。
pub(super) fn header(title: impl Into<SharedString>, right: impl IntoElement) -> AnyElement {
    div()
        .h(px(HEADER_H))
        .w_full()
        .flex_none()
        .bg(header_bg())
        .px(px(12.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .text_base()
                .font_weight(FontWeight::BOLD)
                .text_color(bright_fg())
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .flex_shrink_0()
                .child(title.into()),
        )
        .child(
            div()
                .h(px(HEADER_H))
                .flex()
                .items_center()
                .gap(px(8.0))
                .flex_shrink_0()
                .child(right),
        )
        .into_any_element()
}

/// 状态标记：语义色圆点 + 文字，不描边也不铺底。
///
/// 胶囊尺寸的小框在字符层会被折成两行 box-drawing 字符并把文字挤出去，
/// 入栈成一串框线；纯文字 + 圆点在任何模式下都只占一行，和相邻文字对齐。
pub(super) fn status(color: Rgba, text: impl Into<SharedString>) -> AnyElement {
    div()
        .h(px(FOOTER_H))
        .flex()
        .items_center()
        .gap(px(10.0))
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

/// 底部操作栏：左侧运行指标 + 提示（窄终端优先省略提示、保住指标），右侧动作按钮组。
///
/// 不画顶边框：字符层会把 1px 边折成整行 `─` 色带，挤占提示或按钮所在行；
/// 用 panel_bg 与页面底色区分层次。`metrics` 为空串时不占位（`F2` 隐藏指标时）。
pub(super) fn footer(
    hints: impl Into<SharedString>,
    hints_color: Rgba,
    metrics: impl Into<SharedString>,
    actions: impl IntoElement,
) -> AnyElement {
    let hints = hints.into();
    let metrics = metrics.into();
    div()
        .h(px(FOOTER_H))
        .w_full()
        .flex_none()
        .bg(panel_bg())
        .px(px(12.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex_1()
                .flex()
                .items_center()
                .gap(px(12.0))
                .overflow_hidden()
                .when(!metrics.as_ref().is_empty(), |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(accent_fg())
                            .whitespace_nowrap()
                            .child(metrics),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .text_xs()
                        .text_color(hints_color)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(hints),
                ),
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

/// 动作按钮：粗体按键前缀 + 文案，整块可点击。
///
/// 高度取一行字符格（20px）且不描边：底栏里 20px 高的色块恰好落在一个字符行内，
/// 字符层只染格子背景；带边框会在单行里拼出 `─` 覆盖文字。
pub(super) fn button(
    key: &'static str,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let (bg, key_fg, label_fg) = match kind {
        ButtonKind::Primary => (selected_bg(), bright_fg(), bright_fg()),
        ButtonKind::Secondary => (surface_bg(), accent_fg(), text_fg()),
        ButtonKind::Warn => (surface_bg(), amber_fg(), amber_fg()),
    };
    div()
        .h(px(FOOTER_H))
        .px(px(8.0))
        .rounded(px(4.0))
        .bg(bg)
        .flex()
        .items_center()
        .gap(px(5.0))
        .flex_shrink_0()
        .on_mouse_down(MouseButton::Left, on_click)
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .text_color(key_fg)
                .whitespace_nowrap()
                .child(SharedString::from(key)),
        )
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
