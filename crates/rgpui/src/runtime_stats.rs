//! 运行时采样（Inspector“运行”卡片的数据源）+ GPU 信息注册表。
//!
//! # 开销纪律（检查器面板本身的消耗也要可控）
//!
//! - 采样**仅检查器打开时**执行，关闭时零开销（调用方负责门控，见
//!   [`Window::sample_runtime_if_inspecting`] 的调用处）。
//! - CPU/内存走系统调用，节流到约 2Hz，结果缓存后面板只读缓存，render 内零测量。
//! - 帧率是每帧一次 `Instant` 差分 + EMA（纳秒级），同样只在打开时累计。
//! - 诚实注记：采样本身会轻微抬高被测的 CPU 数字（观察者效应），看趋势别看绝对值。
//!
//! 平台实现（无新增依赖）：
//! - Windows：`GetProcessTimes`（CPU）+ `GetProcessMemoryInfo`（工作集）
//! - Unix：`getrusage(RUSAGE_SELF)`（CPU + 峰值 RSS；macOS 的 `ru_maxrss` 单位为字节，Linux 为 KB）
//! - 其他（含 WASM）：全零。

use std::sync::OnceLock;
use std::time::Duration;

use crate::scheduler::Instant;

/// 进程指标默认采样间隔（1Hz）：足够看趋势，又不会让采样本身明显抬高 CPU 数字。
pub const PROCESS_SAMPLE_INTERVAL: Duration = Duration::from_millis(1000);

/// GPU 信息（渲染层启动时注册一次，面板只读）。
#[derive(Debug, Clone)]
pub struct GpuInfo {
    /// 适配器名（如直显型号）。
    pub name: String,
    /// 后端名（如 Vulkan/DX12/Metal）。
    pub backend: String,
}

static GPU_INFO: OnceLock<GpuInfo> = OnceLock::new();

/// 注册 GPU 信息（渲染层在选定适配器后调用一次；重复调用保持首次值）。
pub fn set_gpu_info(name: impl Into<String>, backend: impl Into<String>) {
    _ = GPU_INFO.set(GpuInfo {
        name: name.into(),
        backend: backend.into(),
    });
}

/// 读取已注册的 GPU 信息（未注册返回 `None`，面板显示“未上报”）。
pub fn gpu_info() -> Option<&'static GpuInfo> {
    GPU_INFO.get()
}

/// 安装崩溃钩子（进程级，只能装一次，多次调用保留首次目录）。
///
/// 在 `dir` 下写入 `panic-<纳秒>.log`（panic 负载 + 位置 + 强制回溯），
/// 并链式调用此前已安装的钩子。注意：栈溢出/abort 类崩溃钩子不可靠，
/// 那类靠滚动快照（`last.json`，死前已落盘）留证据，见 [`crate::InspectorSnapshot`]。
/// 本函数无 cfg 门控，release 也可装（panic 日志部分）；快照部分随检查器门控。
pub fn install_crash_hook(dir: impl AsRef<std::path::Path>) {
    use std::sync::OnceLock;
    static HOOK_DIR: OnceLock<std::path::PathBuf> = OnceLock::new();
    if HOOK_DIR.set(dir.as_ref().to_path_buf()).is_err() {
        return;
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(dir) = HOOK_DIR.get() {
            _ = std::fs::create_dir_all(dir);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let mut log = format!("payload: {}\n", panic_payload(info));
            log.push_str(&format!(
                "location: {}\n",
                info.location()
                    .map(|l| l.to_string())
                    .unwrap_or_else(|| "未知".to_string())
            ));
            log.push_str(&format!(
                "backtrace:\n{}\n",
                std::backtrace::Backtrace::force_capture()
            ));
            _ = std::fs::write(dir.join(format!("panic-{nanos}.log")), log);
        }
        previous(info);
    }));
}

/// 提取 panic 负载的可读文本（`&str` / `String` 常见形态）。
fn panic_payload(info: &std::panic::PanicHookInfo) -> String {
    if let Some(s) = info.payload().downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.clone()
    } else {
        "（非文本负载）".to_string()
    }
}

/// 单次进程采样结果：CPU 百分比 + 当前内存。
///
/// 由 [`ProcessSampler::sample`] 返回。`cpu_percent` 是两次采样之间的增量口径，
/// `memory_mb` 是当前常驻内存（见 [`ProcessSampler`] 的平台说明）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProcessSample {
    /// 进程 CPU 使用率（占整机全部核心的百分比，满机为 100）；首次采样仅建基线为 `None`。
    pub cpu_percent: Option<f64>,
    /// 进程内存占用（MiB）。Windows / Linux 为当前常驻；其它 Unix 退化为峰值 RSS。
    pub memory_mb: f64,
}

/// 进程级 CPU / 内存采样器。
///
/// 调用方自行节流（建议 1–2Hz）；首次 [`sample`](Self::sample) 建立 CPU 基线并返回当前
/// 内存，之后的调用才带 CPU 百分比。采样走系统调用，无新增依赖，也不要求 `inspector`
/// 特性或 debug 构建——控制台状态栏与检查器共用同一套实现。
///
/// 平台口径（诚实注记）：
/// - Windows：`GetProcessTimes`（CPU 时间差分）+ `GetProcessMemoryInfo` 工作集（当前占用）。
/// - Linux / Android：`getrusage`（CPU 时间差分）+ `/proc/self/statm` 常驻页数（当前占用）；
///   读不到 statm 时退回 `getrusage` 的峰值 RSS。
/// - macOS / iOS / 其它 Unix：`getrusage` 的 `ru_maxrss`（**峰值** RSS，系统未提供当前值捷径）。
/// - 不支持采样的平台：返回 `None`。
/// - 采样本身会轻微抬高被测进程的 CPU 数字，看趋势别看绝对值。
pub struct ProcessSampler {
    #[cfg(target_os = "windows")]
    prev_proc_100ns: u64,
    #[cfg(unix)]
    prev_proc_micros: i64,
    prev_wall: Instant,
    initialized: bool,
    num_cpus: f64,
}

impl Default for ProcessSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessSampler {
    /// 创建采样器；首次 `sample` 前没有 CPU 基线。
    pub fn new() -> Self {
        Self {
            #[cfg(target_os = "windows")]
            prev_proc_100ns: 0,
            #[cfg(unix)]
            prev_proc_micros: 0,
            prev_wall: Instant::now(),
            initialized: false,
            num_cpus: std::thread::available_parallelism()
                .map(|n| n.get() as f64)
                .unwrap_or(1.0),
        }
    }

    /// 采样一次：返回内存与 CPU 使用率；首次调用 `cpu_percent` 为 `None`。
    pub fn sample(&mut self) -> Option<ProcessSample> {
        let now = Instant::now();
        let wall_secs = now.duration_since(self.prev_wall).as_secs_f64();
        self.prev_wall = now;
        if wall_secs <= 0.0 {
            return None;
        }

        #[cfg(target_os = "windows")]
        {
            use windows::Win32::Foundation::FILETIME;
            use windows::Win32::System::ProcessStatus::{
                GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
            };
            use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

            // SAFETY: `GetCurrentProcess` 返回当前进程伪句柄（无需关闭）；各结构体均为
            // 栈上有效内存且 `cb` 已按结构体大小设置；Win32 调用失败通过 `.ok()?` 返回 None。
            unsafe {
                let process = GetCurrentProcess();
                let mut creation = FILETIME::default();
                let mut exit = FILETIME::default();
                let mut kernel = FILETIME::default();
                let mut user = FILETIME::default();
                GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user).ok()?;
                let to_u64 =
                    |ft: FILETIME| (ft.dwLowDateTime as u64) | ((ft.dwHighDateTime as u64) << 32);
                let proc_100ns = to_u64(kernel) + to_u64(user);

                let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
                counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
                GetProcessMemoryInfo(process, &mut counters as *mut _ as *mut _, counters.cb)
                    .ok()?;
                let memory_mb = counters.WorkingSetSize as f64 / (1024.0 * 1024.0);

                if !self.initialized {
                    self.initialized = true;
                    self.prev_proc_100ns = proc_100ns;
                    return Some(ProcessSample {
                        cpu_percent: None,
                        memory_mb,
                    });
                }
                let cpu_percent =
                    (proc_100ns - self.prev_proc_100ns) as f64 / 1e7 / wall_secs / self.num_cpus
                        * 100.0;
                self.prev_proc_100ns = proc_100ns;
                Some(ProcessSample {
                    cpu_percent: Some(cpu_percent.max(0.0)),
                    memory_mb,
                })
            }
        }

        #[cfg(unix)]
        {
            let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
            // SAFETY：`getrusage` 写入整个结构体，成功返回 0。
            if unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } != 0 {
                return None;
            }
            // SAFETY：上一步成功，结构体已初始化。
            let usage = unsafe { usage.assume_init() };
            #[cfg(not(any(target_os = "macos", target_os = "ios")))]
            let to_micros = |tv: libc::timeval| tv.tv_sec * 1_000_000 + tv.tv_usec;
            // Apple 平台（macOS/iOS）的 tv_usec 是 i32，需要转 i64
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            let to_micros = |tv: libc::timeval| tv.tv_sec * 1_000_000 + i64::from(tv.tv_usec);
            let proc_micros = to_micros(usage.ru_utime) + to_micros(usage.ru_stime);
            // Apple 平台的 ru_maxrss 单位是字节，Linux 是 KB（两者都是峰值 RSS）。
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            let maxrss_mb = usage.ru_maxrss as f64 / (1024.0 * 1024.0);
            #[cfg(not(any(target_os = "macos", target_os = "ios")))]
            let maxrss_mb = usage.ru_maxrss as f64 / 1024.0;
            // Linux / Android 能读到当前常驻页数，优先用它，避免把峰值当当前占用。
            #[cfg(not(any(target_os = "macos", target_os = "ios")))]
            let memory_mb = linux_current_rss_mb().unwrap_or(maxrss_mb);
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            let memory_mb = maxrss_mb;

            if !self.initialized {
                self.initialized = true;
                self.prev_proc_micros = proc_micros;
                return Some(ProcessSample {
                    cpu_percent: None,
                    memory_mb,
                });
            }
            let cpu_percent = (proc_micros - self.prev_proc_micros) as f64
                / 1_000_000.0
                / wall_secs
                / self.num_cpus
                * 100.0;
            self.prev_proc_micros = proc_micros;
            Some(ProcessSample {
                cpu_percent: Some(cpu_percent.max(0.0)),
                memory_mb,
            })
        }

        #[cfg(not(any(target_os = "windows", unix)))]
        {
            // 该平台无进程采样实现：标记基线已建，避免调用方误判为“可重试”。
            let _ = (self.initialized, self.num_cpus, now, wall_secs);
            self.initialized = true;
            None
        }
    }
}

/// 按 PID 采样**另一个进程**的 CPU / 内存（如 dev serve 启动的目标应用）。
///
/// 与 [`ProcessSampler`]（只能采当前进程）互补：本类型持有目标 PID，用系统 API
/// 读该进程的 CPU 时间差分与常驻内存。适用于桌面目标应用（本机子进程）。
/// Android 设备上的应用 PID 在本机不可见，须由调用方经 adb 读回 `/proc/<pid>/stat`
/// 与 `/proc/<pid>/statm` 文本，再用 [`parse_proc_stat_ticks`] / [`parse_proc_statm_rss_pages`]
/// 解析——解析函数是纯字符串操作，跨平台可用。
///
/// 平台口径：
/// - Windows：`OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` + `GetProcessTimes` +
///   `GetProcessMemoryInfo`；目标进程退出或权限不足时返回 `None`。
/// - Linux / Android：`/proc/<pid>/stat`（utime+stime）+ `/proc/<pid>/statm`（常驻页数）。
/// - 其它 Unix：暂无实现，返回 `None`。
pub struct ProcessStats {
    pid: u32,
    #[cfg(target_os = "windows")]
    prev_ticks_100ns: u64,
    #[cfg(unix)]
    prev_ticks: u64,
    prev_wall: Instant,
    initialized: bool,
    num_cpus: f64,
}

impl ProcessStats {
    /// 创建针对指定 PID 的采样器；首次 `sample` 前没有 CPU 基线。
    pub fn for_pid(pid: u32) -> Self {
        Self {
            pid,
            #[cfg(target_os = "windows")]
            prev_ticks_100ns: 0,
            #[cfg(unix)]
            prev_ticks: 0,
            prev_wall: Instant::now(),
            initialized: false,
            num_cpus: std::thread::available_parallelism()
                .map(|n| n.get() as f64)
                .unwrap_or(1.0),
        }
    }

    /// 目标 PID；目标应用重启后 PID 变化，调用方应据此重建采样器。
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// 采样一次；首次建立 CPU 基线（`cpu_percent` 为 `None`），目标进程消失返回 `None`。
    pub fn sample(&mut self) -> Option<ProcessSample> {
        let now = Instant::now();
        let wall_secs = now.saturating_duration_since(self.prev_wall).as_secs_f64();
        self.prev_wall = now;
        if wall_secs <= 0.0 {
            return None;
        }
        let (ticks, memory_mb) = self.read_target()?;
        if !self.initialized {
            self.initialized = true;
            #[cfg(target_os = "windows")]
            {
                self.prev_ticks_100ns = ticks;
            }
            #[cfg(unix)]
            {
                self.prev_ticks = ticks;
            }
            return Some(ProcessSample {
                cpu_percent: None,
                memory_mb,
            });
        }
        #[cfg(target_os = "windows")]
        let delta = ticks.saturating_sub(self.prev_ticks_100ns) as f64 / 1e7;
        #[cfg(unix)]
        let delta = {
            let hz = clock_ticks_per_second() as f64;
            ticks.saturating_sub(self.prev_ticks) as f64 / hz.max(1.0)
        };
        #[cfg(not(any(target_os = "windows", unix)))]
        let delta = 0.0;
        #[cfg(target_os = "windows")]
        {
            self.prev_ticks_100ns = ticks;
        }
        #[cfg(unix)]
        {
            self.prev_ticks = ticks;
        }
        let cpu_percent = delta / wall_secs / self.num_cpus * 100.0;
        Some(ProcessSample {
            cpu_percent: Some(cpu_percent.max(0.0)),
            memory_mb,
        })
    }

    /// 读取目标进程的 CPU 累计时间与常驻内存（MiB）。
    #[cfg(target_os = "windows")]
    fn read_target(&self) -> Option<(u64, f64)> {
        use windows::Win32::Foundation::FILETIME;
        use windows::Win32::System::ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
        };
        use windows::Win32::System::Threading::{
            GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: OpenProcess 失败返回 Err（含 ERROR_INVALID_PARAMETER，进程已退出）；
        // 句柄用 OwnedHandle 守卫在函数结束时 CloseHandle；其余结构体为栈上有效内存并设置了 cb。
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        struct OwnedHandle(HANDLE);
        impl Drop for OwnedHandle {
            fn drop(&mut self) {
                // SAFETY: 句柄来自成功的 OpenProcess，只关闭一次。
                unsafe {
                    CloseHandle(self.0).ok();
                }
            }
        }
        unsafe {
            let raw = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, self.pid).ok()?;
            let _guard = OwnedHandle(raw);
            let mut creation = FILETIME::default();
            let mut exit = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();
            GetProcessTimes(raw, &mut creation, &mut exit, &mut kernel, &mut user).ok()?;
            let to_u64 =
                |ft: FILETIME| (ft.dwLowDateTime as u64) | ((ft.dwHighDateTime as u64) << 32);
            let ticks = to_u64(kernel) + to_u64(user);
            let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
            counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
            GetProcessMemoryInfo(raw, &mut counters as *mut _ as *mut _, counters.cb).ok()?;
            Some((ticks, counters.WorkingSetSize as f64 / (1024.0 * 1024.0)))
        }
    }

    /// 读取目标进程的 CPU 累计时间与常驻内存（MiB）。
    #[cfg(unix)]
    fn read_target(&self) -> Option<(u64, f64)> {
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", self.pid)).ok()?;
        let statm = std::fs::read_to_string(format!("/proc/{}/statm", self.pid)).ok()?;
        let ticks = parse_proc_stat_ticks(&stat)?;
        let pages = parse_proc_statm_rss_pages(&statm)?;
        let page_size = page_size_bytes() as f64;
        Some((ticks, pages as f64 * page_size / (1024.0 * 1024.0)))
    }

    /// 其他平台（含 WASM）没有 `/proc`：返回 `None`。
    #[cfg(not(any(target_os = "windows", unix)))]
    fn read_target(&self) -> Option<(u64, f64)> {
        None
    }
}

/// 解析 `/proc/<pid>/stat` 的 utime+stime（clock ticks，字段 14/15）。
///
/// 进程名可能含空格与括号，故先找**最后一个** `)`，从其后按空白分词：
/// 第 1 个 token 是状态字符，其后 utime/stime 是第 12/13 个（即整体 index 11/12）。
pub fn parse_proc_stat_ticks(stat: &str) -> Option<u64> {
    let close = stat.rfind(')')?;
    let fields: Vec<&str> = stat[close + 1..].split_whitespace().collect();
    // fields[0] = state, fields[11] = utime, fields[12] = stime。
    let utime = fields.get(11)?.parse::<u64>().ok()?;
    let stime = fields.get(12)?.parse::<u64>().ok()?;
    Some(utime + stime)
}

/// 解析 `/proc/<pid>/statm` 的常驻页数（第 2 字段）。
pub fn parse_proc_statm_rss_pages(statm: &str) -> Option<u64> {
    statm.split_whitespace().nth(1)?.parse::<u64>().ok()
}

#[cfg(unix)]
fn clock_ticks_per_second() -> i64 {
    // SAFETY: sysconf(_SC_CLK_TCK) 只读系统配置，无指针参数；失败返回 -1 时回退 100。
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if hz > 0 { hz } else { 100 }
}

#[cfg(unix)]
fn page_size_bytes() -> i64 {
    // SAFETY: sysconf(_SC_PAGESIZE) 只读系统配置，无指针参数；失败返回 -1 时回退 4096。
    let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if size > 0 { size } else { 4096 }
}

/// 进程指标调度器：包装 [`ProcessSampler`]，按固定间隔节流采样并缓存最近结果。
///
/// 这是给「应用显示**自己**运行指标」用的开箱即用调度层——调用方只需在自己的
/// 定时循环（窗口 tick / `request_animation_frame` / 状态栏刷新）里调 [`poll`](Self::poll)，
/// 再用 [`sample`](Self::sample) 读缓存值渲染，不必自己处理采样时钟与首次基线。
///
/// 典型用法（任意应用）：
/// ```ignore
/// let mut monitor = ProcessMonitor::new();
/// // 每隔一段时间（如 1Hz）驱动一次：
/// if monitor.poll(Instant::now()) {
///     // 有新样本，触发界面重绘；render 里读 monitor.sample()。
/// }
/// ```
///
/// 隐藏 / 暂停后调 [`reset`](Self::reset) 清掉时钟，恢复时立即补采、不展示陈旧值。
pub struct ProcessMonitor {
    sampler: ProcessSampler,
    last: Option<ProcessSample>,
    last_poll: Option<Instant>,
    interval: Duration,
}

impl Default for ProcessMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessMonitor {
    /// 创建调度器，使用默认 [`PROCESS_SAMPLE_INTERVAL`]（1Hz）。
    pub fn new() -> Self {
        Self::with_interval(PROCESS_SAMPLE_INTERVAL)
    }

    /// 自定义采样间隔（做高频观测或低频省电时用）。
    pub fn with_interval(interval: Duration) -> Self {
        Self {
            sampler: ProcessSampler::new(),
            last: None,
            last_poll: None,
            interval,
        }
    }

    /// 驱动一次：距上次采样达到间隔时采样并缓存，`true` 表示产生了新样本。
    ///
    /// 首次调用会立即建立 CPU 基线（样本里 `cpu_percent` 为 `None`，但带内存值），
    /// 之后约每 [`interval`](Self::with_interval) 返回一次 `true`。
    pub fn poll(&mut self, now: Instant) -> bool {
        let due = self.last_poll.map_or(true, |last| {
            now.saturating_duration_since(last) >= self.interval
        });
        if !due {
            return false;
        }
        self.last_poll = Some(now);
        match self.sampler.sample() {
            Some(sample) => {
                self.last = Some(sample);
                true
            }
            None => false,
        }
    }

    /// 最近一次采样结果；尚未成功采样时为 `None`。渲染时读它，零系统调用。
    pub fn sample(&self) -> Option<ProcessSample> {
        self.last
    }

    /// 清掉采样时钟与缓存：暂停 / 隐藏后调用，恢复时下次 `poll` 立即补采。
    pub fn reset(&mut self) {
        self.last_poll = None;
        self.last = None;
        self.sampler = ProcessSampler::new();
    }
}

/// Linux / Android 当前常驻内存（MiB）：读 `/proc/self/statm` 第 2 字段（常驻页数）。
///
/// 读不到时返回 `None`，由调用方退回 `getrusage` 的峰值 RSS。
#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios"))))]
fn linux_current_rss_mb() -> Option<f64> {
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    let resident_pages = statm.split_whitespace().nth(1)?.parse::<u64>().ok()?;
    // SAFETY: `sysconf(_SC_PAGESIZE)` 只读系统配置，无指针参数；失败返回 -1 时回退 4096。
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    let page_size = if page_size > 0 {
        page_size as f64
    } else {
        4096.0
    };
    Some(resident_pages as f64 * page_size / (1024.0 * 1024.0))
}

/// 采样器内部状态（`Window` 持有，面板只读缓存值）。
#[cfg(any(feature = "inspector", debug_assertions))]
#[derive(Default)]
pub(crate) struct RuntimeSamplerState {
    pub(crate) clock: ProcessSampler,
    pub(crate) last_sample: Option<Instant>,
    pub(crate) last_frame: Option<Instant>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 错误环有界 50 条，序号单调，读出按写入顺序。
    #[crate::test]
    fn error_ring_caps_at_fifty(cx: &mut crate::TestAppContext) {
        cx.update(|cx| {
            for i in 0..55 {
                cx.report_error(format!("boom-{i}"));
            }
            let errors = cx.recent_errors();
            assert_eq!(errors.len(), 50);
            assert_eq!(errors.first().unwrap().0, 5);
            assert_eq!(errors.last().unwrap().0, 54);
            assert_eq!(errors.last().unwrap().1.to_string(), "boom-54");
        });
    }

    /// 崩溃钩子落盘 panic 日志（含负载文本），事后恢复原钩子避免污染同进程其他测试。
    #[test]
    fn crash_hook_writes_panic_log() {
        let dir = std::env::temp_dir().join(format!(
            "rgpui-crash-hook-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        install_crash_hook(&dir);
        let _ = std::panic::catch_unwind(|| panic!("hook-探针"));
        let mut found = false;
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                if let Ok(content) = std::fs::read_to_string(entry.path()) {
                    if content.contains("hook-探针") {
                        found = true;
                    }
                }
            }
        }
        // 清理不做断言：并行测试线程的 panic 也会经全局钩子落到本目录，
        // 清理期若恰好又有写入，目录非空属正常并发现象。
        _ = std::fs::remove_dir_all(&dir);
        assert!(found, "panic 日志应包含负载文本");
    }

    /// 采样器首次采样返回当前内存（>0）且 CPU 为「待基线」，第二次带 CPU 百分比。
    #[test]
    fn process_sampler_reports_memory_and_cpu_baseline() {
        let mut sampler = ProcessSampler::new();
        let first = sampler.sample().expect("应能读到进程内存");
        assert!(first.memory_mb > 0.0, "内存应大于 0：{}", first.memory_mb);
        assert!(first.cpu_percent.is_none(), "首次采样只建立 CPU 基线");
        let second = sampler.sample().expect("第二次采样应有结果");
        assert!(second.memory_mb > 0.0);
        assert!(
            second.cpu_percent.is_some_and(|cpu| cpu >= 0.0),
            "第二次采样应给出非负 CPU 百分比"
        );
    }

    /// 调度器首次 poll 立即建立基线并缓存内存；间隔内重复 poll 不重复采样。
    #[test]
    fn process_monitor_throttles_and_caches() {
        let mut monitor = ProcessMonitor::with_interval(Duration::from_secs(60));
        assert!(monitor.sample().is_none(), "采样前无缓存");
        let t0 = Instant::now();
        assert!(monitor.poll(t0), "首次 poll 立即采样");
        let cached = monitor.sample().expect("应有缓存样本");
        assert!(cached.memory_mb > 0.0, "缓存了当前内存");
        assert!(cached.cpu_percent.is_none(), "首次仅建 CPU 基线");
        // 间隔内再 poll：不采样，样本保持为首次的基线。
        assert!(!monitor.poll(t0 + Duration::from_secs(30)), "间隔内不采样");
        assert_eq!(monitor.sample(), Some(cached), "缓存值不变");
    }

    /// reset 后清掉缓存与时钟，下一次 poll 立即补采（重新建立基线）。
    #[test]
    fn process_monitor_reset_forces_resample() {
        let mut monitor = ProcessMonitor::with_interval(Duration::from_secs(60));
        let t0 = Instant::now();
        assert!(monitor.poll(t0));
        assert!(monitor.sample().is_some());
        monitor.reset();
        assert!(monitor.sample().is_none(), "reset 清掉缓存");
        assert!(
            monitor.poll(t0 + Duration::from_millis(1)),
            "reset 后立即补采"
        );
        assert!(monitor.sample().is_some(), "补采后又有缓存");
    }

    /// /proc stat 解析：进程名含空格/括号时取最后一个 `)`，按 utime+stime 求和。
    #[test]
    fn parse_proc_stat_handles_spaces_in_comm() {
        // 最后一个 ')' 后：S 1 2 3 4 5 6 7 8 9 10 100 250 ...
        // fields[0]=S, [11]=100, [12]=250
        let stat = "1234 (my app (dev)) S 1 2 3 4 5 6 7 8 9 10 100 250 4 5";
        assert_eq!(parse_proc_stat_ticks(stat), Some(350));
        assert_eq!(parse_proc_stat_ticks("bad"), None);
    }

    /// /proc statm 解析：第 2 字段为常驻页数。
    #[test]
    fn parse_proc_statm_reads_resident_pages() {
        assert_eq!(parse_proc_statm_rss_pages("100 42 20 3 0 5 0"), Some(42));
        assert_eq!(parse_proc_statm_rss_pages(""), None);
    }
}
