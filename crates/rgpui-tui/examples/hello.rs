//! 最小 POC：rgpui 应用 + TUI 后端，在终端里渲染一个 hello world 帧。
//! 运行：cargo run --example hello

use rgpui::{
    App, AppContext as _, Context, IntoElement, ParentElement, Render, SharedString, Styled,
    Window, div, px, rgb,
};
use rgpui_tui::application;

struct HelloWorld;

impl Render for HelloWorld {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(rgb(0x101218))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .child(
                div()
                    .text_xl()
                    .text_color(rgb(0x7ee787))
                    .child(SharedString::from("Hello from rgpui-tui")),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0x8b949e))
                    .child(SharedString::from("Scene -> RGBA -> terminal framebuffer")),
            )
    }
}

fn main() {
    application().run(|cx: &mut App| {
        if let Err(error) = cx.open_window(Default::default(), |_, cx| cx.new(|_| HelloWorld)) {
            eprintln!("建窗失败：{error:?}");
        }
    });
}
