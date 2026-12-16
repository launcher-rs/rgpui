//! 输入链路验收：真实 rgpui 输入框 + bracketed paste + 焦点状态 + 退出回调。
//!
//!   RGPUI_TUI_MODE=text cargo run --example input
//!   RGPUI_TUI_AUTO_QUIT_MS=1500 cargo run --example input   # 自动退出验收
//!
//! 操作：点击输入框（或用 Tab 聚焦）后打字、Ctrl+V 粘贴；方向键/Home/End
//! 移动光标；Ctrl+C / q / Esc 退出。

use std::time::Duration;

use rgpui::{
    App, AppContext as _, Context, Entity, FocusHandle, IntoElement, ParentElement, Render,
    SharedString, Styled, Window, div,
    input_ui::{Input, InputEvent, InputState},
    px, rgb,
};
use rgpui_tui::{application, detected_render_mode};

struct InputDemo {
    _focus: FocusHandle,
    input: Entity<InputState>,
    status: SharedString,
}

impl InputDemo {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        if let Ok(ms) = std::env::var("RGPUI_TUI_AUTO_QUIT_MS")
            && let Ok(ms) = ms.parse::<u64>()
        {
            cx.spawn(async move |_, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(ms))
                    .await;
                cx.update(|app| app.quit());
            })
            .detach();
        }

        let input = cx.new(|cx| InputState::new(window, cx).placeholder("输入文本，Ctrl+V 粘贴"));
        cx.subscribe(&input, |this, input, event, cx| {
            let text = input.read(cx).text().to_string();
            this.status = match event {
                InputEvent::Change => format!("CHANGE {} chars", text.chars().count()),
                InputEvent::PressEnter { .. } => "ENTER".into(),
                InputEvent::Focus => "FOCUS GAINED".into(),
                InputEvent::Blur => "FOCUS LOST".into(),
                InputEvent::SelectionChanged { has_selection } => {
                    format!("SELECTION {}", has_selection)
                }
            }
            .into();
            cx.notify();
        })
        .detach();

        Self {
            _focus: cx.focus_handle(),
            input,
            status: "READY — 点击输入框开始".into(),
        }
    }
}

impl Render for InputDemo {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(rgb(0x101218))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(12.0))
            .child(
                div()
                    .text_xl()
                    .text_color(rgb(0x7ee787))
                    .child(SharedString::from("rgpui-tui 输入链路")),
            )
            .child(div().w_full().child(Input::new(&self.input).w_full()))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0xffa657))
                    .child(self.status.clone()),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0x8b949e))
                    .child(SharedString::from(format!(
                        "mode={:?}  q / Esc / Ctrl+C 退出",
                        detected_render_mode()
                    ))),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0x8b949e))
                    .child(SharedString::from(format!(
                        "text={:?}",
                        self.input.read(cx).text().to_string()
                    ))),
            )
    }
}

fn main() {
    application().run(|cx: &mut App| {
        if let Err(error) = cx.open_window(Default::default(), |window, cx| {
            cx.new(|cx| InputDemo::new(window, cx))
        }) {
            eprintln!("建窗失败：{error:?}");
        }
    });
}
