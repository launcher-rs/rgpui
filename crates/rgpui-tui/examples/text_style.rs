//! 文本样式验收：粗体 / 斜体 / 粗斜体 / 下划线在 Text 模式的 SGR 表达。
//!
//! 运行：cargo run --example text_style
//! 需要在真终端观察（或用 RGPUI_TUI_AUTO_QUIT_MS 自动退出后捕获 ANSI）。
//!
//! 背景：终端栅格化仍用系统等宽字体，无法真的切换粗/斜字形；但这些样式位
//! 通过 rgpui 的 FontRun 传播到字形反查链，字符层输出 SGR 1/3 让终端用
//! 自己的粗体/斜体字形渲染——这是终端能力范围内的忠实表达。

use rgpui::{
    App, AppContext as _, Context, FontWeight, IntoElement, ParentElement, Render, SharedString,
    Styled, Window, div, px, rgb,
};
use rgpui_tui::application;

struct TextStyleDemo;

impl Render for TextStyleDemo {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(rgb(0x0d1117))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(14.0))
            .px(px(40.0))
            .child(
                div()
                    .text_xl()
                    .text_color(rgb(0x58a6ff))
                    .child(SharedString::from("文本样式验收 · Text 模式 SGR")),
            )
            .child(
                div()
                    .text_base()
                    .text_color(rgb(0xc9d1d9))
                    .child("普通文字 normal"),
            )
            .child(
                div()
                    .text_base()
                    .text_color(rgb(0xc9d1d9))
                    .font_weight(FontWeight::BOLD)
                    .child("粗体 bold (SGR 1)"),
            )
            .child(
                div()
                    .text_base()
                    .text_color(rgb(0xc9d1d9))
                    .italic()
                    .child("斜体 italic (SGR 3)"),
            )
            .child(
                div()
                    .text_base()
                    .text_color(rgb(0xc9d1d9))
                    .font_weight(FontWeight::BOLD)
                    .italic()
                    .child("粗斜体 bold + italic (SGR 1+3)"),
            )
            .child(
                div()
                    .text_base()
                    .text_color(rgb(0x7ee787))
                    .underline()
                    .child("下划线 underline (SGR 4)"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0x8b949e))
                    .child(SharedString::from("q / Esc 退出")),
            )
    }
}

fn main() {
    application().run(|cx: &mut App| {
        if let Err(error) = cx.open_window(Default::default(), |_, cx| cx.new(|_| TextStyleDemo)) {
            eprintln!("建窗失败：{error:?}");
        }
    });
}
