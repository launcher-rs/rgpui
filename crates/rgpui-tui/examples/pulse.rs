//! 增量传输验证：小区域周期性变色，其余画面保持不变。
//! 运行：RGPUI_TUI_MODE=kitty RGPUI_TUI_DEBUG=1 cargo run --example pulse

use std::time::Duration;

use rgpui::{
    App, AppContext as _, Context, IntoElement, ParentElement, Render, SharedString, Styled,
    Window, div, px, rgb,
};
use rgpui_tui::application;

struct Pulse {
    phase: usize,
}

impl Pulse {
    fn new(cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                let alive = this.update(cx, |pulse, cx| {
                    pulse.phase = pulse.phase.wrapping_add(1);
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
        })
        .detach();
        Self { phase: 0 }
    }
}

impl Render for Pulse {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let color = if self.phase.is_multiple_of(2) {
            rgb(0xff5555)
        } else {
            rgb(0x55ff55)
        };
        div()
            .size_full()
            .bg(rgb(0x101218))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0x8b949e))
                    .child(SharedString::from("dirty rect demo")),
            )
            .child(
                div()
                    .absolute()
                    .left(px(4.0))
                    .top(px(40.0))
                    .w(px(6.0))
                    .h(px(4.0))
                    .bg(color),
            )
    }
}

fn main() {
    application().run(|cx: &mut App| {
        if let Err(error) = cx.open_window(Default::default(), |_, cx| cx.new(Pulse::new)) {
            eprintln!("建窗失败：{error:?}");
        }
    });
}
