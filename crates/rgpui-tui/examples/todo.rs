//! 复刻 ratatui `todo-list` 示例：可选择列表 + 状态切换 + 详情面板。
//!
//!   RGPUI_TUI_MODE=text cargo run --example todo
//!   RGPUI_TUI_AUTO_QUIT_MS=1200 cargo run --example todo   # 自动退出验收
//!
//! 操作：↓↑/j k 移动，←/h 取消选择，→/Enter/l 切换状态，g/G 首尾，
//! t 切换 边界/循环，q/Esc/Ctrl+C 退出；鼠标点击行可选中，滚轮移动。

use std::time::Duration;

use rgpui::{
    App, AppContext as _, Context, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, ParentElement, Render, ScrollDelta, ScrollWheelEvent, SharedString,
    Styled, Window, div, px, rgb,
};
use rgpui_tui::{application, detected_render_mode};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Todo,
    Completed,
}

struct TodoItem {
    title: &'static str,
    info: &'static str,
    status: Status,
}

// 配色：低饱和暗色主题，层次为 背景 < 面板 < 行 < 选中 < 文字。
fn bg_base() -> rgpui::Rgba {
    rgb(0x0B1120)
}
fn panel_bg() -> rgpui::Rgba {
    rgb(0x111C33)
}
fn row_bg(index: usize) -> rgpui::Rgba {
    if index.is_multiple_of(2) {
        rgb(0x111C33)
    } else {
        rgb(0x0F1A2E)
    }
}
fn header_bg() -> rgpui::Rgba {
    rgb(0x1E3A8A)
}
fn selected_bg() -> rgpui::Rgba {
    rgb(0x2563EB)
}
fn bright_fg() -> rgpui::Rgba {
    rgb(0xF8FAFC)
}
fn text_fg() -> rgpui::Rgba {
    rgb(0xE2E8F0)
}
fn done_fg() -> rgpui::Rgba {
    rgb(0x34D399)
}
fn muted_fg() -> rgpui::Rgba {
    rgb(0x94A3B8)
}
fn accent_fg() -> rgpui::Rgba {
    rgb(0x60A5FA)
}
fn status_fg() -> rgpui::Rgba {
    rgb(0xFBBF24)
}
fn divider_bg() -> rgpui::Rgba {
    rgb(0x334155)
}

struct TodoApp {
    focus: FocusHandle,
    items: Vec<TodoItem>,
    selected: Option<usize>,
    wrap: bool,
    status: SharedString,
}

impl TodoApp {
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
            items: vec![
                TodoItem {
                    title: "用 Rust 重写整个宇宙",
                    info: "内心的声音在催促：把整个宇宙都用 Rust 重写一遍！",
                    status: Status::Todo,
                },
                TodoItem {
                    title: "用 Ratatui 重写所有 TUI 应用",
                    info: "没错，就是把它全部换成 Ratatui。",
                    status: Status::Completed,
                },
                TodoItem {
                    title: "摸摸你的猫",
                    info: "Minnak 喜欢被你摸，别忘了给它一点零食！",
                    status: Status::Todo,
                },
                TodoItem {
                    title: "遛遛你的狗",
                    info: "Max 已经无聊了，快带它出去走走吧！",
                    status: Status::Todo,
                },
                TodoItem {
                    title: "支付账单",
                    info: "火车订阅别忘了续费！",
                    status: Status::Completed,
                },
                TodoItem {
                    title: "重构列表例子",
                    info: "看到这条信息，就说明这个任务已经完成啦！",
                    status: Status::Completed,
                },
            ],
            selected: Some(0),
            wrap: false,
            status: "就绪".into(),
        }
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.items.len();
        self.selected = Some(match self.selected {
            Some(i) => {
                if self.wrap {
                    (i as isize + delta).rem_euclid(len as isize) as usize
                } else {
                    (i as isize + delta).clamp(0, len as isize - 1) as usize
                }
            }
            None => 0,
        });
        self.status = format!("已选第 {} 项", self.selected.unwrap() + 1).into();
        cx.notify();
    }

    fn toggle_status(&mut self, cx: &mut Context<Self>) {
        if let Some(i) = self.selected {
            let item = &mut self.items[i];
            item.status = match item.status {
                Status::Todo => Status::Completed,
                Status::Completed => Status::Todo,
            };
            self.status = format!("已切换第 {} 项", i + 1).into();
            cx.notify();
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "j" | "down" => self.move_selection(1, cx),
            "k" | "up" => self.move_selection(-1, cx),
            "g" | "home" => {
                self.selected = Some(0);
                self.status = "已到首项".into();
                cx.notify();
            }
            "G" | "end" => {
                self.selected = Some(self.items.len() - 1);
                self.status = "已到末项".into();
                cx.notify();
            }
            "h" | "left" => {
                self.selected = None;
                self.status = "未选择任务".into();
                cx.notify();
            }
            "l" | "right" | "enter" => self.toggle_status(cx),
            "t" => {
                self.wrap = !self.wrap;
                self.status = if self.wrap {
                    "循环模式".into()
                } else {
                    "边界模式".into()
                };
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
            self.move_selection(if delta.y > 0.0 { 1 } else { -1 }, cx);
        }
    }
}

impl Render for TodoApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.focus.clone();
        let selected = self.selected;
        let wrap = self.wrap;
        let status = self.status.clone();
        let mode = format!("{:?}", detected_render_mode());

        let (detail_title, detail_info) = match selected {
            Some(i) => {
                let item = &self.items[i];
                let mark = if item.status == Status::Completed {
                    "✓ 已完成"
                } else {
                    "☐ 待办"
                };
                (format!("{mark} · {}", item.title), item.info.to_string())
            }
            None => (
                "未选择任务".to_string(),
                "按 ↑ ↓ 选择一项，查看详情。".to_string(),
            ),
        };

        let done_count = self
            .items
            .iter()
            .filter(|item| item.status == Status::Completed)
            .count();
        let todo_count = self.items.len() - done_count;
        let summary = format!(
            "共 {} 项 · 待办 {} · 已完成 {}",
            self.items.len(),
            todo_count,
            done_count
        );
        let mode_text = if wrap { "循环" } else { "边界" };

        let rows: Vec<_> = self
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let active = selected == Some(i);
                let bg = if active { selected_bg() } else { row_bg(i) };
                let marker = if active { "▸" } else { " " };
                let symbol = if item.status == Status::Completed {
                    "✓"
                } else {
                    "☐"
                };
                let fg = if item.status == Status::Completed {
                    done_fg()
                } else {
                    text_fg()
                };
                div()
                    .h(px(32.0))
                    .w_full()
                    .bg(bg)
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.selected = Some(i);
                            this.status = format!("已点击第 {} 项", i + 1).into();
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(if active { bright_fg() } else { muted_fg() })
                            .child(SharedString::from(marker)),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child(SharedString::from(symbol)),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(if active { bright_fg() } else { fg })
                            .child(SharedString::from(item.title)),
                    )
            })
            .collect();

        div()
            .size_full()
            .bg(bg_base())
            .flex()
            .flex_col()
            .track_focus(&focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_scroll_wheel(cx.listener(Self::on_scroll))
            // 标题栏：单行单色，避免跨列基线差异。
            .child(
                div()
                    .h(px(32.0))
                    .w_full()
                    .bg(header_bg())
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::BOLD)
                            .text_color(bright_fg())
                            .child(SharedString::from("待 办 清 单")),
                    ),
            )
            // 主体：列表 + 详情卡片。
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .flex()
                    .gap(px(8.0))
                    .p(px(8.0))
                    .child(div().flex_1().flex().flex_col().gap(px(2.0)).children(rows))
                    // 详情卡片：每行单字号单色，降低富文本行聚类撕裂风险。
                    .child(
                        div()
                            .w(px(360.0))
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .p(px(10.0))
                            .bg(panel_bg())
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(accent_fg())
                                    .child(SharedString::from("任务详情")),
                            )
                            .child(div().h(px(1.0)).w_full().bg(divider_bg()))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(bright_fg())
                                    .child(SharedString::from(detail_title)),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(muted_fg())
                                    .child(SharedString::from(detail_info)),
                            )
                            .child(div().h(px(1.0)).w_full().bg(divider_bg()))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(accent_fg())
                                    .child(SharedString::from(summary)),
                            ),
                    ),
            )
            // 底部：两行各自独立、高度固定为字符行高，避免垂直居中造成基线漂移。
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .bg(bg_base())
                    .child(
                        div()
                            .h(px(20.0))
                            .w_full()
                            .flex()
                            .items_center()
                            .px(px(10.0))
                            .text_sm()
                            .text_color(muted_fg())
                            .child(SharedString::from(
                                "↑↓ 移动 | ← 取消 | →/回车 切换 | g/G 首尾 | t 边界/循环 | q 退出",
                            )),
                    )
                    .child(
                        div()
                            .h(px(20.0))
                            .w_full()
                            .flex()
                            .items_center()
                            .px(px(10.0))
                            .text_sm()
                            .text_color(status_fg())
                            .child(SharedString::from(format!(
                                "{status} · 模式：{mode_text} · 渲染：{mode}"
                            ))),
                    ),
            )
    }
}

fn main() {
    application().run(|cx: &mut App| {
        if let Err(error) = cx.open_window(Default::default(), |_window, cx| cx.new(TodoApp::new)) {
            eprintln!("建窗失败：{error:?}");
        }
    });
}
