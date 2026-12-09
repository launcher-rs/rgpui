//! 帧耗时预算门禁：跑一个固定场景，按 p50 / p95 阈值判定，越界则非零退出。
//!
//! 测量走 `TestAppContext` 的无头绘制（CPU 侧 draw 段：布局 + 场景构建 + 文本
//! 排版），不依赖窗口、置顶或 GPU，可在 CI 上稳定复现。绝对值随机器差异很大，
//! 阈值应由调用方显式传入；不给阈值时只报告、不失败。
//!
//! ```sh
//! cargo run -p rgpui-tooling --release --bin perf_budget -- \
//!     --warmup 10 --frames 60 --p50-ms 8 --p95-ms 16
//! ```
//!
//! 输出为单行摘要，便于脚本 grep：
//! `BUDGET verdict=pass p50=Xms p95=Yms frames=N`
//!
//! 说明：无头假平台的文本图元边界为零，`damage` 读数在此场景恒为 0，故门禁只判
//! 耗时；脏区维度由 `FrameBudget` 留给真实窗口的调用方使用。

use anyhow::{Result, bail};
use rgpui::{
    App, AppContext, Context, Entity, FrameBudget, IntoElement, ParentElement, Render,
    SharedString, TestAppContext, Window, div, eval_budget, px, size, v_flex,
};
use std::time::Instant;

/// 面板数 × 每面板标签数：固定负载，跨运行可比。
const PANELS: usize = 60;
const LABELS: usize = 64;
/// 每帧变更的面板数；0 表示纯静态复用帧。
const CHANGED_PER_FRAME: usize = 6;

struct BenchPanel {
    id: usize,
    tick: usize,
}

impl Render for BenchPanel {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex().children((0..LABELS).map(|ix| {
            div().child(SharedString::from(format!(
                "p{}-l{ix} t{}",
                self.id, self.tick
            )))
        }))
    }
}

struct BenchRoot {
    panels: Vec<Entity<BenchPanel>>,
}

impl Render for BenchRoot {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex().children(self.panels.iter().map(|panel| panel.clone()))
    }
}

/// 命令行参数。阈值缺省为 `None`，表示只观测不判定。
struct Options {
    warmup: usize,
    frames: usize,
    p50_ms: Option<f64>,
    p95_ms: Option<f64>,
}

impl Options {
    fn parse(args: &[String]) -> Result<Self> {
        let mut options = Self {
            warmup: 10,
            frames: 60,
            p50_ms: None,
            p95_ms: None,
        };
        let mut index = 0;
        while index < args.len() {
            let arg = &args[index];
            index += 1;
            let value = || -> Result<f64> {
                let raw = args
                    .get(index)
                    .ok_or_else(|| anyhow::anyhow!("参数 {arg} 缺少取值"))?;
                raw.parse()
                    .map_err(|_| anyhow::anyhow!("参数 {arg} 的取值不是数字: {raw}"))
            };
            match arg.as_str() {
                "--warmup" => {
                    options.warmup = value()? as usize;
                    index += 1;
                }
                "--frames" => {
                    options.frames = value()? as usize;
                    index += 1;
                }
                "--p50-ms" => {
                    options.p50_ms = Some(value()?);
                    index += 1;
                }
                "--p95-ms" => {
                    options.p95_ms = Some(value()?);
                    index += 1;
                }
                "--help" => {
                    println!(
                        "用法: perf_budget [--warmup N] [--frames N] [--p50-ms MS] [--p95-ms MS]"
                    );
                    std::process::exit(0);
                }
                other => bail!("未知参数: {other}"),
            }
        }
        if options.frames == 0 {
            bail!("--frames 必须大于 0");
        }
        Ok(options)
    }

    fn budget(&self) -> FrameBudget {
        let mut budget = FrameBudget::default();
        if let Some(limit) = self.p50_ms {
            budget.p50_ms = limit;
        }
        if let Some(limit) = self.p95_ms {
            budget.p95_ms = limit;
        }
        budget
    }
}

fn draw_window(test_app: &mut TestAppContext, window: rgpui::AnyWindowHandle) -> Result<()> {
    test_app.update_window(window, |_, window, cx| {
        let started = Instant::now();
        window.draw(cx).clear(cx);
        let _ = started.elapsed();
    })?;
    Ok(())
}

fn notify_first(cx: &mut App, panels: &[Entity<BenchPanel>], changed: usize) {
    for panel in panels.iter().take(changed) {
        panel.update(cx, |panel, cx| {
            panel.tick += 1;
            cx.notify();
        });
    }
}

fn run(options: &Options) -> Result<bool> {
    let mut test_app = TestAppContext::single();
    let mut stash: Option<Vec<Entity<BenchPanel>>> = None;
    let window = test_app.open_window(size(px(1200.), px(800.)), |_, cx| {
        let panels = (0..PANELS)
            .map(|id| cx.new(|_| BenchPanel { id, tick: 0 }))
            .collect::<Vec<_>>();
        stash = Some(panels.clone());
        BenchRoot { panels }
    });
    let panels = stash.ok_or_else(|| anyhow::anyhow!("场景未创建面板"))?;
    let any_window: rgpui::AnyWindowHandle = window.into();

    // 预热：让字体、布局缓存就绪，再开始统计。
    for _ in 0..options.warmup {
        test_app.update(|cx| notify_first(cx, &panels, CHANGED_PER_FRAME));
        draw_window(&mut test_app, any_window)?;
    }
    // 计时帧：帧统计内部按 256 帧滑动窗口累积 p50/p95。
    for _ in 0..options.frames {
        test_app.update(|cx| notify_first(cx, &panels, CHANGED_PER_FRAME));
        draw_window(&mut test_app, any_window)?;
    }

    let snapshot = test_app.update_window(any_window, |_, window, _| window.frame_stats())?;
    let verdict = eval_budget(&snapshot, &options.budget());

    println!(
        "BUDGET verdict={} p50={:.3}ms p95={:.3}ms frames={}",
        if verdict.passed { "pass" } else { "fail" },
        snapshot.p50_ms,
        snapshot.p95_ms,
        snapshot.frames
    );
    Ok(verdict.passed)
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let options = Options::parse(&args)?;
    if run(&options)? {
        Ok(())
    } else {
        bail!("帧预算未达标")
    }
}
