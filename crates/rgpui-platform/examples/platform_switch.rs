//! 后端切换示例：同一份 `run(|cx| ...)` 应用代码，手动选择 GUI / TUI 平台。
//!
//! 用法：
//!   RGPUI_BACKEND=tui cargo run -p rgpui-platform --features tui --example platform_switch
//!   RGPUI_BACKEND=gui cargo run -p rgpui-platform --features tui --example platform_switch
//!
//! 两种后端都注入同一个 `Rc<dyn Platform>` 槽位，返回同一个 `rgpui::Application`，
//! 业务代码（Render 实现 + open_window）完全不感知平台差异。

use std::rc::Rc;

use rgpui::{
    App, AppContext as _, Context, IntoElement, ParentElement, Platform, Render, SharedString,
    Styled, Window, div, px, rgb,
};

struct BackendDemo {
    selected: &'static str,
    platform: &'static str,
}

impl Render for BackendDemo {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(rgb(0x0d1117))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.0))
            .child(
                div()
                    .text_xl()
                    .text_color(rgb(0x58a6ff))
                    .child(SharedString::from("同一份应用代码，两种后端")),
            )
            .child(
                div()
                    .text_xl()
                    .text_color(rgb(0x7ee787))
                    .child(SharedString::from(self.selected)),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0x8b949e))
                    .child(SharedString::from(self.platform)),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0x8b949e))
                    .child(SharedString::from("RGPUI_BACKEND=gui | tui")),
            )
    }
}

/// 唯一的平台差异点：选择注入哪个 `Platform` 实现。
fn choose_platform(use_gui: bool) -> (Rc<dyn Platform>, &'static str, &'static str) {
    if use_gui {
        (
            rgpui_platform::current_platform(false),
            "GUI 后端（桌面窗口）",
            "Platform: rgpui_platform::current_platform()",
        )
    } else {
        (
            rgpui_platform::tui_platform(),
            "TUI 后端（终端窗口）",
            "Platform: rgpui_platform::tui_platform()",
        )
    }
}

fn main() {
    let backend = std::env::var("RGPUI_BACKEND").unwrap_or_default();
    let use_gui = matches!(backend.as_str(), "gui" | "desktop" | "native");

    let (platform, selected, platform_name) = choose_platform(use_gui);

    // 以下业务代码两种后端完全一致。
    rgpui::Application::with_platform(platform).run(|cx: &mut App| {
        if let Err(error) = cx.open_window(Default::default(), |_, cx| {
            cx.new(|_| BackendDemo {
                selected,
                platform: platform_name,
            })
        }) {
            eprintln!("建窗失败：{error:?}");
        }
    });
}
