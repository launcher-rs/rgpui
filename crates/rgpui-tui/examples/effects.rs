//! 阴影与彩色精灵演示：外阴影、模糊阴影、内阴影与 emoji。
//!
//!   RGPUI_TUI_AUTO_QUIT_MS=1200 cargo run --example effects

use std::time::Duration;

use rgpui::{
    App, AppContext as _, BoxShadow, Context, FontWeight, IntoElement, ParentElement, Render,
    SharedString, Styled, Window, div, px, rgb,
};
use rgpui_tui::application;

struct EffectsApp;

impl EffectsApp {
    fn new(cx: &mut Context<Self>) -> Self {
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
        Self
    }

    fn card(title: &'static str, shadows: Vec<BoxShadow>) -> impl IntoElement {
        div()
            .w(px(150.0))
            .h(px(110.0))
            .p(px(10.0))
            .bg(rgb(0x1e293b))
            .rounded(px(8.0))
            .border_1()
            .border_color(rgb(0x334155))
            .shadow(shadows)
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(0xe2e8f0))
                    .child(SharedString::from(title)),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0x94a3b8))
                    .child(SharedString::from("shadow demo")),
            )
    }
}

impl Render for EffectsApp {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(rgb(0x020617))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .p(px(24.0))
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(0x93c5fd))
                    .child(SharedString::from("Shadows & Polychrome Sprites")),
            )
            .child(
                div()
                    .flex()
                    .gap(px(24.0))
                    .child(Self::card(
                        "Drop shadow",
                        vec![BoxShadow::new(px(4.0), px(4.0), rgb(0x000000).into())],
                    ))
                    .child(Self::card(
                        "Blurred",
                        vec![
                            BoxShadow::new(px(6.0), px(6.0), rgb(0x22d3ee).into())
                                .blur_radius(px(6.0)),
                        ],
                    ))
                    .child(Self::card(
                        "Inset",
                        vec![
                            BoxShadow::new(px(0.0), px(0.0), rgb(0xfacc15).into())
                                .blur_radius(px(5.0))
                                .inset(),
                        ],
                    )),
            )
            .child(
                div()
                    .text_xl()
                    .text_color(rgb(0xf8fafc))
                    .child(SharedString::from("Color emoji: 🎨 ✨ 🚀 🔥")),
            )
    }
}

fn main() {
    application().run(|cx: &mut App| {
        if let Err(error) = cx.open_window(Default::default(), |_, cx| cx.new(EffectsApp::new)) {
            eprintln!("建窗失败：{error:?}");
        }
    });
}
