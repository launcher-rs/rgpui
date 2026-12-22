# FPS HUD 与进程指标采样

**目录：** [概述](#概述) · [进程指标采样](#进程指标采样) · [FpsHudState](#fpshudstate) · [FpsHud](#fpshud) · [最佳实践](#最佳实践)

## 概述

`crates/rgpui/src/fps_hud.rs`（`pub mod fps_hud;`），prelude 重导出 `FpsHud` / `FpsHudState`。
用于显示 FPS / 帧时间 / 绘制耗时的调试浮层。示例：`cargo run -p showcase --bin core_gallery -- fps_hud`。

`DRAW` 行默认读取 [`Window::frame_stats`] 的 `avg_ms`（CPU 侧 draw 段：布局 +
场景构建 + 文本绘制，不含 GPU 提交与桌面合成），也可经 `FpsHudState::update_draw_ms` 覆盖。

**FpsHud 不内置进程采样**：它只显示 FPS / DRAW，CPU / 内存两行由调用方喂数据。
进程指标采样是独立的可复用 API（见下），两者组合由应用自己决定——框架不假设"显示谁"。

## 进程指标采样

`crates/rgpui/src/runtime_stats.rs`，不依赖 `inspector` feature 或 debug 构建，release 可用，无新增依赖。
类型都从 crate 根重导出（`rgpui::ProcessSampler` / `ProcessMonitor` / `ProcessStats` / `ProcessSample`）。

| 类型 / 方法 | 说明 |
|----|------|
| `ProcessSampler::new()` + `sample()` | 采**当前进程**；首次返回内存 + `cpu_percent: None`，之后带 CPU%；调用方自行节流 |
| `ProcessMonitor::new()` / `with_interval(Duration)` | 包装 `ProcessSampler` 的调度器：1Hz 节流 `poll(now)` + 缓存 `sample()` + `reset()` |
| `ProcessStats::for_pid(pid)` + `sample()` | 采**另一个 PID** 的 CPU / 内存（Windows `OpenProcess`，Linux `/proc/<pid>`）；目标退出返回 `None` |
| `ProcessSample { cpu_percent: Option<f64>, memory_mb: f64 }` | CPU 为占整机全部核心的百分比（满机 100）；内存单位 MiB |
| `parse_proc_stat_ticks(stat)` / `parse_proc_statm_rss_pages(statm)` | 纯字符串解析 `/proc/<pid>` 文本，跨平台可用（Android 经 adb 读回后用） |

平台口径：Windows `GetProcessTimes` + `GetProcessMemoryInfo` 工作集（当前进程用 `GetCurrentProcess`，
按 PID 用 `OpenProcess`）；Linux / Android `getrusage` 或 `/proc/<pid>/stat` + `/proc/<pid>/statm` 当前 RSS；
macOS / iOS 当前进程退回 `ru_maxrss`（峰值 RSS，系统无当前值捷径）。

```rust
use rgpui::runtime_stats::{ProcessMonitor, ProcessStats};

// 1) 显示自己：调度器帮你节流，读缓存渲染
let mut monitor = ProcessMonitor::new();
if monitor.poll(Instant::now()) {
    let cpu = monitor.sample().and_then(|s| s.cpu_percent);
}

// 2) 监控目标应用：按 PID 采样（PID 变化要重建采样器）
let mut target = ProcessStats::for_pid(pid);
if let Some(sample) = target.sample() {
    // sample.cpu_percent / sample.memory_mb
}
```

- 采样自身会轻微抬高被测进程 CPU 数字，看趋势别看绝对值；首次无基线时显示 `—`。
- `ProcessMonitor` 只包装当前进程的 `ProcessSampler`；按 PID 监控用 `ProcessStats`，调度由调用方负责
  （CLI 控制台用后台线程按 1Hz 驱动，见 `crates/rgpui-cli/src/tui/target_monitor.rs`）。
- Android 设备 PID 本机不可见：用 `adb shell cat /proc/<pid>/stat|statm` 读回文本，再交给
  `parse_proc_stat_ticks` / `parse_proc_statm_rss_pages` 解析。

## FpsHudState

`FpsHudState` 方法：

| 方法 | 说明 |
|------|------|
| `new()` | 创建 |
| `update_fps(fps: f64)` | 直接设置 FPS |
| `record_frame(now: Instant)` | 记录一帧（自动统计） |
| `reset_sampling()` | 重置 FPS 采样 |
| `update_cpu(usage: f64)` | 手动喂入 CPU（配合 `FpsHud::show_cpu`） |
| `update_memory(mb: f64)` | 手动喂入内存（配合 `FpsHud::show_memory`） |
| `update_draw_ms(avg_ms: f64)` | 覆盖窗口统计的 DRAW 值；置 0 回退 |
| `toggle()` | 显示/隐藏 |
| `average_fps() -> f64` | 历史平均帧率 |

## FpsHud

`FpsHud`：`new(Entity<FpsHudState>)`、`position(Point<Pixels>)`、`show_cpu(bool)`、
`show_memory(bool)`、`continuous(bool)`（默认 `true`）。

```rust
let state = cx.new(|_| FpsHudState::new());
// 显示 FPS / DRAW；CPU / 内存行由外部用 update_cpu/update_memory 喂
let hud = cx.new(|_| FpsHud::new(state).show_cpu(true).show_memory(true));
```

## 最佳实践

- **HUD 只管显示**：FPS / DRAW 自动，CPU / 内存用 `update_cpu` / `update_memory` 喂外部采样结果。
- **监控别的进程的指标**：桌面用 `ProcessStats::for_pid`，Android 用 adb + 解析函数；
  采样放后台线程（adb 阻塞），别放在 render / UI tick 里。
- **`continuous(true)`** 用于持续刷新；否则按需 `toggle()`。
- **排查性能回归先看 `DRAW`**：它来自 `Window::frame_stats().avg_ms`；程序化采集时直接读 `window.frame_stats()`。
  DRAW 是 CPU 绘制耗时，不等同于端到端帧时间。
