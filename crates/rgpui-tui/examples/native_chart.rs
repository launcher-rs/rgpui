//! 原生 `rgpui::components::charts::LineChart` 在 TUI 后端的显影验证。
//!
//! 上游图表通过 `canvas` + `window.paint_path` 绘制折线、面积与网格，落到
//! Scene 的 `PrimitiveBatch::Paths`。此示例验证 CPU 路径光栅化后 Pixel/Hybrid
//! 模式不再空白；Text 模式不跑图形层，因此只显示标题与说明。
//!
//!   RGPUI_TUI_MODE=hybrid RGPUI_TUI_AUTO_QUIT_MS=1200 cargo run --example native_chart

use std::time::Duration;

use rgpui::components::charts::{LineChart, LineChartPoint, LineChartSeries};
use rgpui::{
    App, AppContext as _, Context, FontWeight, IntoElement, ParentElement, Render, SharedString,
    Styled, Window, div, px, rgb,
};
use rgpui_tui::{application, detected_render_mode};

struct NativeChart;

impl NativeChart {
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
}

impl Render for NativeChart {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let points: Vec<LineChartPoint> = (0..=20)
            .map(|i| {
                let x = i as f64 / 20.0;
                let y = (x * std::f64::consts::TAU).sin() * 0.5 + 0.5;
                LineChartPoint::new(x, y)
            })
            .collect();
        let series = LineChartSeries::new("sine", points)
            .color(rgb(0x22d3ee).into())
            .show_points(true);
        let chart = LineChart::single(series)
            .smooth(true)
            .show_legend(false)
            .show_x_axis(false)
            .show_y_axis(false);
        let mode = format!("{:?}", detected_render_mode());

        div()
            .size_full()
            .bg(rgb(0x0b1120))
            .flex()
            .flex_col()
            .p(px(10.0))
            .gap(px(6.0))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(0x93c5fd))
                    .child(SharedString::from("原生 rgpui charts · paint_path")),
            )
            .child(div().flex_1().w_full().child(chart))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0x94a3b8))
                    .child(SharedString::from(format!(
                        "mode={mode} · Pixel/Hybrid 可见，Text 无图形层"
                    ))),
            )
    }
}

fn main() {
    application().run(|cx: &mut App| {
        if let Err(error) =
            cx.open_window(Default::default(), |_window, cx| cx.new(NativeChart::new))
        {
            eprintln!("建窗失败：{error:?}");
        }
    });
}
