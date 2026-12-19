//! 复刻 ratatui `chart` 示例：动画折线 + 柱状 + 折线 + 散点四张图。
//!
//! 上游 rgpui 的 `components::charts` 走 canvas / `paint_path`，现已由 CPU
//! 路径光栅化支持（见 `native_chart` 示例），但 Text 模式没有图形层；这里仍用
//! 背景色块手绘，保证六种输出模式都能看到内容。
//!
//!   RGPUI_TUI_MODE=text cargo run --example charts
//!   RGPUI_TUI_AUTO_QUIT_MS=1200 cargo run --example charts   # 自动退出验收
//!
//! 操作：空格暂停/继续动画，←→ 调整窗口，q/Esc/Ctrl+C 退出。

use std::time::Duration;

use rgpui::{
    App, AppContext as _, Context, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Render, SharedString, Styled, Window, div, px, rgb,
};
use rgpui_tui::{application, detected_render_mode};

const COLS: usize = 44;
const ROWS: usize = 12;
const CELL: f32 = 10.0;

const PLOT_BG: u32 = 0x0f172a;
const GRID: u32 = 0x1e293b;
const CYAN: u32 = 0x22d3ee;
const YELLOW: u32 = 0xfacc15;
const BLUE: u32 = 0x3b82f6;
const MAGENTA: u32 = 0xe879f9;

fn c(hex: u32) -> rgpui::Rgba {
    rgb(hex)
}

/// 把归一化坐标 (0..=1, 0..=1) 的采样点画进字符网格；y=0 在顶部。
fn plot(points: &[(f32, f32)], color: u32, connect: bool, grid: &mut [Vec<u32>]) {
    let mut mapped: Vec<(usize, usize)> = points
        .iter()
        .map(|(x, y)| {
            let col = (x.clamp(0.0, 1.0) * (COLS - 1) as f32).round() as usize;
            let row = ((1.0 - y.clamp(0.0, 1.0)) * (ROWS - 1) as f32).round() as usize;
            (col, row)
        })
        .collect();
    mapped.dedup();

    for pair in mapped.windows(2) {
        let (x0, y0) = pair[0];
        let (x1, y1) = pair[1];
        let steps = x0.abs_diff(x1).max(y0.abs_diff(y1));
        if !connect || steps == 0 {
            continue;
        }
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let x = (x0 as f32 + (x1 as isize - x0 as isize) as f32 * t).round() as usize;
            let y = (y0 as f32 + (y1 as isize - y0 as isize) as f32 * t).round() as usize;
            if x < COLS && y < ROWS {
                grid[y][x] = color;
            }
        }
    }
    if let Some(&(x, y)) = mapped.first()
        && x < COLS
        && y < ROWS
    {
        grid[y][x] = color;
    }
    if let Some(&(x, y)) = mapped.last()
        && x < COLS
        && y < ROWS
    {
        grid[y][x] = color;
    }
}

/// 柱状图：每个采样点从底部填充到对应高度。
fn bars(points: &[(f32, f32)], color: u32, grid: &mut [Vec<u32>]) {
    for &(x, y) in points {
        let col = (x.clamp(0.0, 1.0) * (COLS - 1) as f32).round() as usize;
        let height = (y.clamp(0.0, 1.0) * ROWS as f32).round() as usize;
        for row in (ROWS.saturating_sub(height)..ROWS).rev() {
            if col < COLS && row < ROWS {
                grid[row][col] = color;
            }
        }
    }
}

fn plot_element(grid: Vec<Vec<u32>>) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(1.0))
        .children(grid.into_iter().map(|row| {
            div()
                .flex()
                .gap(px(1.0))
                .children(row.into_iter().map(|color| {
                    div()
                        .w(px(CELL))
                        .h(px(CELL))
                        .bg(c(if color == GRID { PLOT_BG } else { color }))
                }))
        }))
}

fn blank_grid() -> Vec<Vec<u32>> {
    vec![vec![GRID; COLS]; ROWS]
}

struct ChartApp {
    focus: FocusHandle,
    tick: usize,
    paused: bool,
    offset: f32,
    status: SharedString,
}

impl ChartApp {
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
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let alive = this.update(cx, |this, cx| {
                    if !this.paused {
                        this.tick += 1;
                        this.offset += 0.25;
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    return;
                }
            }
        })
        .detach();

        Self {
            focus: cx.focus_handle(),
            tick: 0,
            paused: false,
            offset: 0.0,
            status: "RUNNING".into(),
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "space" => {
                self.paused = !self.paused;
                self.status = if self.paused { "PAUSED" } else { "RUNNING" }.into();
                cx.notify();
            }
            "left" => {
                self.offset -= 0.5;
                cx.notify();
            }
            "right" => {
                self.offset += 0.5;
                cx.notify();
            }
            "q" | "escape" => cx.quit(),
            _ => {}
        }
    }

    fn animated(&self) -> Vec<Vec<u32>> {
        let mut grid = blank_grid();
        let phase = self.offset;
        let data1: Vec<(f32, f32)> = (0..COLS)
            .map(|col| {
                let x = col as f32 / (COLS - 1) as f32;
                let y = ((x * 8.0 + phase) * 0.5).sin() * 0.35 + 0.5;
                (x, y)
            })
            .collect();
        let data2: Vec<(f32, f32)> = (0..COLS)
            .map(|col| {
                let x = col as f32 / (COLS - 1) as f32;
                let y = ((x * 12.0 + phase * 1.5) * 0.5).sin() * 0.25 + 0.35;
                (x, y)
            })
            .collect();
        plot(&data1, CYAN, false, &mut grid);
        plot(&data2, YELLOW, false, &mut grid);
        grid
    }

    fn bell(&self) -> Vec<Vec<u32>> {
        let mut grid = blank_grid();
        let data: Vec<(f32, f32)> = (0..COLS)
            .map(|col| {
                let x = col as f32 / (COLS - 1) as f32;
                let y = (-40.0 * (x - 0.5).powi(2)).exp();
                (x, y)
            })
            .collect();
        bars(&data, BLUE, &mut grid);
        grid
    }

    fn line(&self) -> Vec<Vec<u32>> {
        let mut grid = blank_grid();
        plot(&[(0.1, 0.1), (0.9, 0.9)], YELLOW, true, &mut grid);
        grid
    }

    fn scatter(&self) -> Vec<Vec<u32>> {
        let mut grid = blank_grid();
        let heavy = [
            (0.08, 0.12),
            (0.12, 0.08),
            (0.34, 0.88),
            (0.45, 0.42),
            (0.61, 0.16),
            (0.72, 0.24),
            (0.88, 0.06),
            (0.94, 0.11),
        ];
        let medium = [
            (0.15, 0.36),
            (0.22, 0.44),
            (0.30, 0.32),
            (0.48, 0.68),
            (0.55, 0.52),
            (0.78, 0.38),
        ];
        let small = [(0.18, 0.72), (0.38, 0.60), (0.58, 0.82), (0.82, 0.70)];
        plot(&heavy, YELLOW, false, &mut grid);
        plot(&medium, MAGENTA, false, &mut grid);
        plot(&small, CYAN, false, &mut grid);
        grid
    }

    fn panel(title: &'static str, grid: Vec<Vec<u32>>) -> impl IntoElement {
        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p(px(6.0))
            .bg(c(0x0b1120))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::BOLD)
                    .text_color(c(0x93c5fd))
                    .child(SharedString::from(title)),
            )
            .child(plot_element(grid))
    }
}

impl Render for ChartApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.focus.clone();
        let status = self.status.clone();
        let tick = self.tick;
        let mode = format!("{:?}", detected_render_mode());
        let animated = Self::panel("Animated sine (250ms tick)", self.animated());
        let bell = Self::panel("Bar chart — bell curve", self.bell());
        let line = Self::panel("Line chart", self.line());
        let scatter = Self::panel("Scatter chart", self.scatter());

        div()
            .size_full()
            .bg(c(0x020617))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p(px(6.0))
            .track_focus(&focus)
            .on_key_down(cx.listener(Self::on_key))
            .child(
                div()
                    .h(px(24.0))
                    .flex()
                    .justify_center()
                    .items_center()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::BOLD)
                            .text_color(c(0x93c5fd))
                            .child(SharedString::from("Ratatui Chart — rgpui-tui port")),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .gap(px(4.0))
                            .child(animated)
                            .child(bell),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .gap(px(4.0))
                            .child(line)
                            .child(scatter),
                    ),
            )
            .child(
                div()
                    .h(px(30.0))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .child(
                        div()
                            .text_sm()
                            .text_color(c(0xe2e8f0))
                            .child(SharedString::from(
                                "space: pause | ←→: window | q/Esc: quit",
                            )),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(c(0x93c5fd))
                            .child(SharedString::from(format!(
                                "{status} | tick={tick} | mode={mode}"
                            ))),
                    ),
            )
    }
}

fn main() {
    application().run(|cx: &mut App| {
        if let Err(error) = cx.open_window(Default::default(), |_window, cx| cx.new(ChartApp::new))
        {
            eprintln!("建窗失败：{error:?}");
        }
    });
}
