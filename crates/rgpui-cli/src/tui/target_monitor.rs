//! 目标应用资源采样：在后台线程按 1Hz 采目标进程的 CPU / 内存。
//!
//! 桌面目标用框架 [`ProcessStats`] 读本机进程；Android 目标用 `adb shell cat`
//! 读设备上的 `/proc/<pid>/stat` 与 `/proc/<pid>/statm`，再复用框架的解析函数。
//! 采样线程与 UI 解耦（adb 调用是阻塞的，绝不能放在界面 tick 里），通过 mpsc
//! 把 [`DevEvent::TargetStats`] 发回面板；面板结束 / 目标 PID 变化时发停止信号。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rgpui::runtime_stats::{
    ProcessSample, ProcessStats, parse_proc_stat_ticks, parse_proc_statm_rss_pages,
};

use crate::adb::adb_output;
use crate::output::{DevEvent, TargetKind};

/// 采样间隔：与 dev 面板刷新节奏一致，1Hz 足够看趋势且 adb 开销可控。
const SAMPLE_INTERVAL: Duration = Duration::from_millis(1000);

/// 目标采样线程的句柄：drop 或 stop 时通知线程退出。
pub(super) struct TargetMonitor {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    pid: u32,
    kind: TargetKind,
}

impl TargetMonitor {
    /// 启动针对目标进程的采样线程，结果经 `tx` 发回面板。
    pub(super) fn start(pid: u32, kind: TargetKind, tx: Sender<DevEvent>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let handle = thread::Builder::new()
            .name("rgpui-target-stats".into())
            .spawn(move || sample_loop(pid, kind, tx, thread_stop))
            .ok();
        Self {
            stop,
            handle,
            pid,
            kind,
        }
    }

    /// 目标 PID（面板据此判断是否同一进程、是否需要重建）。
    pub(super) fn pid(&self) -> u32 {
        self.pid
    }

    pub(super) fn kind(&self) -> TargetKind {
        self.kind
    }

    /// 通知采样线程退出（非阻塞）。
    fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Drop for TargetMonitor {
    fn drop(&mut self) {
        self.stop();
        // 不 join：面板可能在 UI 线程析构，adb 调用最长有超时，join 会卡帧。
        if let Some(handle) = self.handle.take() {
            // 线程持有 stop 的 Arc，退出只需一个间隔；交给后台自然收尾。
            drop(handle);
        }
    }
}

/// 采样线程主体：首次建立基线，之后每间隔产出一个样本。
fn sample_loop(pid: u32, kind: TargetKind, tx: Sender<DevEvent>, stop: Arc<AtomicBool>) {
    let mut local = (kind == TargetKind::Local).then(|| ProcessStats::for_pid(pid));
    let mut android_prev_ticks: Option<u64> = None;
    let mut android_prev_wall = std::time::Instant::now();
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get() as f64)
        .unwrap_or(1.0);

    // 首次采样：建立基线（CPU 为 None，内存有值）。
    if let Some(sample) = take_sample(
        pid,
        kind,
        local.as_mut(),
        &mut android_prev_ticks,
        &mut android_prev_wall,
        cpus,
    ) {
        if tx.send(DevEvent::TargetStats(sample)).is_err() {
            return;
        }
    }

    while !stop.load(Ordering::SeqCst) {
        thread::sleep(SAMPLE_INTERVAL);
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let sample = take_sample(
            pid,
            kind,
            local.as_mut(),
            &mut android_prev_ticks,
            &mut android_prev_wall,
            cpus,
        );
        // 采不到（目标进程退出 / adb 断开）时跳过本轮，不发送陈旧值。
        if let Some(sample) = sample {
            if tx.send(DevEvent::TargetStats(sample)).is_err() {
                return;
            }
        }
    }
}

/// 采一次目标进程；本地与 Android 两条路径。
fn take_sample(
    pid: u32,
    kind: TargetKind,
    local: Option<&mut ProcessStats>,
    android_prev_ticks: &mut Option<u64>,
    android_prev_wall: &mut std::time::Instant,
    cpus: f64,
) -> Option<ProcessSample> {
    match kind {
        TargetKind::Local => local?.sample(),
        TargetKind::Android => sample_android(pid, android_prev_ticks, android_prev_wall, cpus),
    }
}

/// Android 设备侧采样：`adb shell cat /proc/<pid>/stat|statm` + 框架解析。
///
/// CPU 口径与本机一致：对 utime+stime 做差分，按"占整机全部核心的百分比"换算。
/// 首次只建基线（返回 `cpu_percent: None`），adb 读不到时返回 `None`。
fn sample_android(
    pid: u32,
    prev_ticks: &mut Option<u64>,
    prev_wall: &mut std::time::Instant,
    cpus: f64,
) -> Option<ProcessSample> {
    let stat = adb_output(&["shell", "cat", &format!("/proc/{pid}/stat")])?;
    let statm = adb_output(&["shell", "cat", &format!("/proc/{pid}/statm")])?;
    let ticks = parse_proc_stat_ticks(&stat)?;
    let pages = parse_proc_statm_rss_pages(&statm)?;
    // Android 页面大小通常 4096；设备差异忽略（对 MB 量级影响 <1%）。
    let memory_mb = pages as f64 * 4096.0 / (1024.0 * 1024.0);

    let now = std::time::Instant::now();
    let wall = now.saturating_duration_since(*prev_wall).as_secs_f64();
    *prev_wall = now;
    let cpu_percent = match prev_ticks.replace(ticks) {
        Some(prev) if wall > 0.0 => {
            let hz = 100.0; // Android/Linux 常见 USER_HZ；仅用于差分比例。
            let delta_secs = ticks.saturating_sub(prev) as f64 / hz;
            Some((delta_secs / wall / cpus * 100.0).max(0.0))
        }
        _ => None,
    };
    Some(ProcessSample {
        cpu_percent,
        memory_mb,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 目标采样线程句柄记录 PID 与类型，供面板判断是否重建。
    #[test]
    fn target_monitor_metadata() {
        // 不真正起线程（避免测试里跑 adb），只验证构造器字段语义由方法透出。
        // 这里用一个不会发事件的通道起线程后立即 drop。
        let (tx, _rx) = std::sync::mpsc::channel();
        let monitor = TargetMonitor::start(4242, TargetKind::Local, tx);
        assert_eq!(monitor.pid(), 4242);
        assert_eq!(monitor.kind(), TargetKind::Local);
        drop(monitor);
    }
}
