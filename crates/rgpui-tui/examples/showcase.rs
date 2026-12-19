//! 综合演示：把 rgpui-tui 的几种能力放在同一屏里 —— 图形背景、真字符文本、
//! 动画，以及键盘/鼠标交互。六种输出模式都能跑，推荐 Hybrid：
//!
//!   RGPUI_TUI_MODE=hybrid cargo run --example showcase
//!
//! 操作：方向键 / h j k l 切换卡片，Enter 确认，q / Esc 退出；
//! 鼠标点击卡片可选中，滚轮切换卡片，悬停高亮——覆盖键盘/鼠标/滚轮完整事件通路。

use std::time::Duration;

use rgpui::{
    App, AppContext as _, Context, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, ParentElement, Render, ScrollDelta, ScrollWheelEvent, SharedString, Styled,
    Window, div, px, rgb,
};
use rgpui_tui::{application, detected_render_mode};

const CARDS: [(&str, &str, u32, u32); 4] = [
    ("KITTY", "RGBA pixel", 0x58a6ff, 87),
    ("HYBRID", "pixel + text", 0x7ee787, 92),
    ("ITERM2", "OSC 1337 PNG", 0xd2a8ff, 76),
    ("SIXEL", "256-color DCS", 0xffa657, 81),
];

struct Showcase {
    focus: FocusHandle,
    selected: usize,
    tick: usize,
    mode: String,
    status: String,
}

impl Showcase {
    fn new(cx: &mut Context<Self>) -> Self {
        // 自动化验收钩子：设置 RGPUI_TUI_AUTO_QUIT_MS 后定时退出，
        // 用来在无 TTY 环境里覆盖 run → quit → TerminalInput::drop 全流程。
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
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                let alive = this.update(cx, |this, cx| {
                    this.tick = this.tick.wrapping_add(1);
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
        })
        .detach();
        Self {
            focus: cx.focus_handle(),
            selected: 0,
            tick: 0,
            mode: format!("{:?}", detected_render_mode()),
            status: "READY".into(),
        }
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let n = CARDS.len() as isize;
        self.selected = ((self.selected as isize + delta).rem_euclid(n)) as usize;
        self.status = format!("SELECTED {}", CARDS[self.selected].0);
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "right" | "l" | "down" | "j" => self.move_selection(1, cx),
            "left" | "h" | "up" | "k" => self.move_selection(-1, cx),
            "enter" | "space" => {
                self.status = format!("ACTIVATE {}", CARDS[self.selected].0);
                cx.notify();
            }
            "q" | "escape" => cx.quit(),
            _ => {}
        }
    }

    fn on_scroll(
        &mut self,
        event: &ScrollWheelEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ScrollDelta::Lines(delta) = event.delta else {
            return;
        };
        // 向下滚（dy>0）前进，向上滚后退；横向滚动也映射到同一选择链。
        let steps = delta.y + delta.x;
        if steps.abs() < 0.1 {
            return;
        }
        self.move_selection(if steps > 0.0 { 1 } else { -1 }, cx);
    }

    fn card(cx: &mut Context<Self>, index: usize, selected: usize) -> impl IntoElement {
        let (title, subtitle, color, value) = CARDS[index];
        let active = index == selected;
        let fg = if active { rgb(0x0d1117) } else { rgb(0xe6edf3) };
        let bg = if active { rgb(color) } else { rgb(0x161b22) };
        div()
            .flex_1()
            .h(px(72.0))
            .bg(bg)
            .p(px(6.0))
            .flex()
            .flex_col()
            .justify_between()
            .hover(|style| style.bg(rgb(0x30363d)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.selected = index;
                    this.status = format!("SELECTED {}", CARDS[index].0);
                    cx.notify();
                }),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(fg)
                    .child(SharedString::from(title)),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(fg)
                    .child(SharedString::from(subtitle)),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(fg)
                    .child(SharedString::from(format!("{value}%"))),
            )
    }
}

impl Render for Showcase {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mode = self.mode.clone();
        let tick = self.tick;
        let selected = self.selected;
        let status = self.status.clone();
        let progress = ((tick * 3) % 100) as f32 * 6.0;

        div()
            .size_full()
            .bg(rgb(0x0d1117))
            .flex()
            .flex_col()
            .p(px(6.0))
            .gap(px(6.0))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_scroll_wheel(cx.listener(Self::on_scroll))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_xl()
                            .text_color(rgb(0x7ee787))
                            .child(SharedString::from("rgpui-tui SHOWCASE")),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(0x8b949e))
                            .child(SharedString::from(format!("MODE {mode}"))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(6.0))
                    .child(Showcase::card(cx, 0, selected))
                    .child(Showcase::card(cx, 1, selected))
                    .child(Showcase::card(cx, 2, selected))
                    .child(Showcase::card(cx, 3, selected)),
            )
            .child(
                div()
                    .h(px(12.0))
                    .bg(rgb(0x21262d))
                    .child(div().h_full().w(px(progress)).bg(rgb(0x58a6ff))),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(0x8b949e))
                            .child(SharedString::from(format!("STATUS {status}"))),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(0x8b949e))
                            .child(SharedString::from(
                                "ARROWS/WHEEL select  ENTER activate  CLICK select  q quit",
                            )),
                    ),
            )
    }
}

fn main() {
    application().run(|cx: &mut App| {
        if let Err(error) = cx.open_window(Default::default(), |window, cx| {
            let view = cx.new(Showcase::new);
            let focus = view.read(cx).focus.clone();
            window.focus(&focus, cx);
            view
        }) {
            eprintln!("建窗失败：{error:?}");
        }
    });
}
