//! 复刻 ratatui `table` 示例：交互表格 + 行列选择 + 滚动条 + 配色切换。
//!
//!   RGPUI_TUI_MODE=text cargo run --example table
//!   RGPUI_TUI_AUTO_QUIT_MS=1200 cargo run --example table   # 自动退出验收
//!
//! 操作：↓↑/j k 行移动，←→/h l 列移动，Shift+←→ 切换配色，
//! g/G 首尾行，q/Esc/Ctrl+C 退出；鼠标点击行选中，滚轮移动。

use std::time::Duration;

use rgpui::prelude::FluentBuilder;
use rgpui::{
    App, AppContext as _, Context, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, ParentElement, Render, ScrollDelta, ScrollWheelEvent, SharedString,
    Styled, Window, div, px, rgb,
};
use rgpui_tui::{application, detected_render_mode};

const PALETTES: [u32; 4] = [0x3b82f6, 0x10b981, 0x6366f1, 0xef4444];
const VISIBLE_ROWS: usize = 12;

fn palette(i: usize) -> u32 {
    PALETTES[i % PALETTES.len()]
}

fn bg(hex: u32) -> rgpui::Rgba {
    rgb(hex)
}

#[derive(Clone)]
struct Entry {
    name: String,
    address: String,
    email: String,
}

fn entries() -> Vec<Entry> {
    let first = [
        "Ada", "Grace", "Linus", "Barbara", "Dennis", "Ken", "Margaret", "Alan", "Edsger",
        "Donald", "Tim", "Guido", "Bjarne", "James", "Brendan", "Anders", "Martin", "Rich", "John",
        "Barbara", "Jean", "Ralph", "Sherry", "Radia",
    ];
    let last = [
        "Lovelace",
        "Hopper",
        "Torvalds",
        "Liskov",
        "Ritchie",
        "Thompson",
        "Hamilton",
        "Turing",
        "Dijkstra",
        "Knuth",
        "Berners-Lee",
        "van Rossum",
        "Stroustrup",
        "Gosling",
        "Eich",
        "Hejlsberg",
        "Fowler",
        "Hickey",
        "Carmack",
        "Jordan",
        "Bartik",
        "Bakaitis",
        "Turkel",
        "Perlman",
    ];
    first
        .iter()
        .zip(last.iter())
        .enumerate()
        .map(|(i, (a, b))| Entry {
            name: format!("{a} {b}"),
            address: format!("{i}0 Terminal Way, Suite {}", 100 + i),
            email: format!("{}.{}@example.com", a.to_lowercase(), b.to_lowercase()),
        })
        .collect()
}

struct TableApp {
    focus: FocusHandle,
    items: Vec<Entry>,
    selected_row: usize,
    selected_col: usize,
    color_index: usize,
    status: SharedString,
}

impl TableApp {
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

        Self {
            focus: cx.focus_handle(),
            items: entries(),
            selected_row: 0,
            selected_col: 0,
            color_index: 0,
            status: "READY".into(),
        }
    }

    fn move_row(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.items.len();
        self.selected_row = (self.selected_row as isize + delta).rem_euclid(len as isize) as usize;
        self.status = format!("ROW {}", self.selected_row + 1).into();
        cx.notify();
    }

    fn move_col(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.selected_col = (self.selected_col as isize + delta).rem_euclid(3) as usize;
        self.status = format!("COL {}", self.selected_col + 1).into();
        cx.notify();
    }

    fn shift_color(&mut self, delta: isize, cx: &mut Context<Self>) {
        let n = PALETTES.len() as isize;
        self.color_index = (self.color_index as isize + delta).rem_euclid(n) as usize;
        self.status = format!("PALETTE {}", self.color_index + 1).into();
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let shift = event.keystroke.modifiers.shift;
        match event.keystroke.key.as_str() {
            "j" | "down" => self.move_row(1, cx),
            "k" | "up" => self.move_row(-1, cx),
            "l" | "right" if shift => self.shift_color(1, cx),
            "h" | "left" if shift => self.shift_color(-1, cx),
            "l" | "right" => self.move_col(1, cx),
            "h" | "left" => self.move_col(-1, cx),
            "g" | "home" => {
                self.selected_row = 0;
                cx.notify();
            }
            "G" | "end" => {
                self.selected_row = self.items.len() - 1;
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
        if delta.y.abs() > 0.1 {
            self.move_row(if delta.y > 0.0 { 1 } else { -1 }, cx);
        }
    }
}

impl Render for TableApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.focus.clone();
        let selected_row = self.selected_row;
        let selected_col = self.selected_col;
        let accent = bg(palette(self.color_index));
        let status = self.status.clone();
        let mode = format!("{:?}", detected_render_mode());

        // 滚动窗口：保证选中行始终可见。
        let start = if selected_row >= VISIBLE_ROWS {
            selected_row - VISIBLE_ROWS + 1
        } else {
            0
        };
        let end = (start + VISIBLE_ROWS).min(self.items.len());
        let rows: Vec<_> = self.items[start..end]
            .iter()
            .enumerate()
            .map(|(offset, entry)| {
                let i = start + offset;
                let active = i == selected_row;
                let row_bg = if active {
                    bg(palette(self.color_index))
                } else if i % 2 == 0 {
                    bg(0x0f172a)
                } else {
                    bg(0x162033)
                };
                let text_color = if active { bg(0x020617) } else { bg(0xe2e8f0) };
                let cells = [
                    entry.name.as_str(),
                    entry.address.as_str(),
                    entry.email.as_str(),
                ];
                let cell_elements: Vec<_> = cells
                    .iter()
                    .enumerate()
                    .map(|(col, text)| {
                        let highlight = active && col == selected_col;
                        div()
                            .w(if col == 0 {
                                px(190.0)
                            } else if col == 1 {
                                px(230.0)
                            } else {
                                px(280.0)
                            })
                            .flex_shrink_0()
                            .px(px(6.0))
                            .text_sm()
                            .text_color(if highlight { bg(0xfef08a) } else { text_color })
                            .when(highlight, |this| this.bg(bg(palette(self.color_index + 1))))
                            .child(SharedString::from(*text))
                    })
                    .collect();
                div()
                    .h(px(20.0))
                    .w_full()
                    .flex()
                    .items_center()
                    .bg(row_bg)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.selected_row = i;
                            this.status = format!("CLICK ROW {}", i + 1).into();
                            cx.notify();
                        }),
                    )
                    .children(cell_elements)
            })
            .collect();

        let thumb_ratio = VISIBLE_ROWS as f32 / self.items.len() as f32;
        let thumb_len = (24.0 * thumb_ratio).max(2.0) as usize;
        let thumb_pos = (selected_row as f32 / (self.items.len() - VISIBLE_ROWS) as f32 * 24.0)
            .clamp(0.0, (24 - thumb_len) as f32) as usize;
        let scrollbar: Vec<_> = (0..24)
            .map(|i| {
                let active = (thumb_pos..thumb_pos + thumb_len).contains(&i);
                div()
                    .h(px(8.0))
                    .w(px(8.0))
                    .bg(if active { accent } else { bg(0x1e293b) })
            })
            .collect();

        div()
            .size_full()
            .bg(bg(0x020617))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p(px(8.0))
            .track_focus(&focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_scroll_wheel(cx.listener(Self::on_scroll))
            .child(
                div()
                    .h(px(24.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::BOLD)
                            .text_color(bg(0x93c5fd))
                            .child(SharedString::from("Ratatui Table — rgpui-tui port")),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child({
                                let headers =
                                    [("Name", 190.0), ("Address", 230.0), ("Email", 280.0)];
                                let cells: Vec<_> = headers
                                    .iter()
                                    .enumerate()
                                    .map(|(i, (title, width))| {
                                        div()
                                            .w(px(*width))
                                            .flex_shrink_0()
                                            .px(px(6.0))
                                            .text_sm()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(if i == selected_col {
                                                bg(0xfef08a)
                                            } else {
                                                bg(0xe2e8f0)
                                            })
                                            .child(SharedString::from(*title))
                                    })
                                    .collect();
                                div()
                                    .h(px(22.0))
                                    .flex()
                                    .items_center()
                                    .bg(accent)
                                    .children(cells)
                            })
                            .children(rows),
                    )
                    .child(div().flex().flex_col().gap(px(1.0)).children(scrollbar)),
            )
            .child(
                div()
                    .h(px(42.0))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .child(
                        div()
                            .text_sm()
                            .text_color(bg(0xe2e8f0))
                            .child(SharedString::from(
                                "↑↓ rows | ←→ columns | Shift+←→ palette | g/G top/bottom",
                            )),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(bg(0x93c5fd))
                            .child(SharedString::from(format!(
                                "{status} | palette {} | mode={mode} | q/Esc quit",
                                self.color_index + 1
                            ))),
                    ),
            )
    }
}

fn main() {
    application().run(|cx: &mut App| {
        if let Err(error) = cx.open_window(Default::default(), |_window, cx| cx.new(TableApp::new))
        {
            eprintln!("建窗失败：{error:?}");
        }
    });
}
