//! 输出抽象：CLI 内核只负责产出「日志 / 子进程输出 / 阶段」，
//! 行式命令用 [`PlainOutput`] 直接打印，TUI 控制台用 [`ChannelOutput`]
//! 把同一份内容转成 [`DevEvent`] 供界面线程渲染。
//!
//! 这样 `android dev` 的构建、补丁、重启逻辑只有一份（见 `dev::android_serve`），
//! 行式与面板只是两个消费者。

use std::io::{BufRead, BufReader, Read};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::Duration;

use rgpui::runtime_stats::ProcessSample;

/// 日志级别（决定行式输出的流向与 TUI 的着色）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    /// 普通进度/说明。
    Info,
    /// 成功结果。
    Ok,
    /// 警告（行式写 stderr）。
    Warn,
    /// 错误（行式写 stderr）。
    Error,
}

/// 长驻开发循环的阶段，驱动 TUI 状态条（行式 CLI 不展示阶段事件）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// 启动前预检（adb / cargo ndk / 设备）。
    Preflight,
    /// 构建 debug APK。
    BuildingApk,
    /// 安装 APK 到设备。
    InstallingApk,
    /// 启动 devserver、推送地址文件。
    StartingServer,
    /// 构建初始基线（Android: 基线 so；桌面: 基线 exe）。
    BuildingBaseline,
    /// 启动应用。
    StartingApp,
    /// 等待应用连接 devserver。
    WaitingApp,
    /// 监视源码，等待保存。
    Watching,
    /// 检测到结构改动：热补丁无法生效，需要重建/重装并重启。
    NeedsRestart,
    /// 重编译补丁。
    Rebuilding,
    /// 下发补丁到应用（设备或本机进程）。
    Patching,
    /// 重启应用。
    Restarting,
    /// 已停止（收到退出命令）。
    Stopped,
    /// 会话因错误结束。
    Failed,
}

impl Stage {
    /// 状态条上的一句话文案。
    pub fn label(self) -> &'static str {
        match self {
            Stage::Preflight => "预检环境",
            Stage::BuildingApk => "构建 debug APK",
            Stage::InstallingApk => "安装 APK",
            Stage::StartingServer => "启动 devserver",
            Stage::BuildingBaseline => "构建基线",
            Stage::StartingApp => "启动应用",
            Stage::WaitingApp => "等待应用连接",
            Stage::Watching => "监视源码 · 保存即热更新",
            Stage::NeedsRestart => "结构改动：需重建重启",
            Stage::Rebuilding => "重编译补丁",
            Stage::Patching => "下发补丁",
            Stage::Restarting => "重启应用",
            Stage::Stopped => "已停止",
            Stage::Failed => "出错结束",
        }
    }
}

/// 内核 → 界面的结构化事件（TUI 消费；行式 CLI 直接经 [`PlainOutput`] 打印）。
#[derive(Clone, Debug)]
pub enum DevEvent {
    /// 内核日志（`text` 已去掉来源前缀，TUI 日志区原样显示）。
    Log {
        /// 级别。
        level: LogLevel,
        /// 正文（可能包含多行）。
        text: String,
    },
    /// 被捕获的子进程原始输出行（cargo / gradle / strip）。
    Output(String),
    /// 阶段变化。
    Stage(Stage),
    /// 应用已连接（调试信息摘要）。
    Connected(String),
    /// 目标应用进程已就绪，TUI 据此采样它的 CPU / 内存。
    TargetProcess {
        /// 目标 PID：桌面为本机进程，Android 为设备上的进程。
        pid: u32,
        /// 目标类型，决定采样走本机 API 还是 adb。
        kind: TargetKind,
    },
    /// 目标应用的一次资源采样结果（由采样线程周期产生）。
    TargetStats(ProcessSample),
    /// 会话结束（`Some` 为错误信息）。
    Ended(Option<String>),
}

/// 目标应用类型：决定资源采样走本机系统 API 还是 adb 设备命令。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetKind {
    /// 桌面 dev serve 启动的本机子进程。
    Local,
    /// Android 设备 / 模拟器上的应用进程（PID 是设备侧 PID）。
    Android,
}

/// 输出目的地：内核只依赖这个 trait，不关心终端长什么样。
pub trait Output: Send + Sync {
    /// 一条带来源的日志；`source` 为空表示内容自带格式（如构建步骤）。
    fn log(&self, source: &str, level: LogLevel, text: &str);

    /// 子进程的原始输出行。
    fn raw(&self, text: &str) {
        self.log("", LogLevel::Info, text);
    }

    /// 阶段变化（默认忽略）。
    fn stage(&self, _stage: Stage) {}

    /// 应用连接成功（默认忽略）。
    fn connected(&self, _summary: &str) {}

    /// 目标应用进程就绪（默认忽略）。TUI 据此启动资源采样线程。
    fn target_process(&self, _pid: u32, _kind: TargetKind) {}

    /// 是否捕获子进程 stdout/stderr。行式为 `false`（继承终端保留进度与颜色），
    /// TUI 必须为 `true`（否则子进程输出会冲毁整屏）。
    fn capture_child(&self) -> bool {
        false
    }
}

/// 行式输出：普通 CLI 命令使用，行为与历史 `println!` 完全一致。
pub struct PlainOutput;

impl Output for PlainOutput {
    fn log(&self, source: &str, level: LogLevel, text: &str) {
        let full = if source.is_empty() {
            text.to_string()
        } else {
            format!("[{source}] {text}")
        };
        match level {
            LogLevel::Warn | LogLevel::Error => eprintln!("{full}"),
            LogLevel::Info | LogLevel::Ok => println!("{full}"),
        }
    }

    fn raw(&self, text: &str) {
        println!("{text}");
    }
}

/// 事件通道输出：TUI 会话使用，把日志与阶段转成 [`DevEvent`] 发给界面线程。
pub struct ChannelOutput {
    tx: Sender<DevEvent>,
}

impl ChannelOutput {
    /// 用事件发送端创建输出。
    pub fn new(tx: Sender<DevEvent>) -> Self {
        Self { tx }
    }
}

impl Output for ChannelOutput {
    fn log(&self, _source: &str, level: LogLevel, text: &str) {
        // TUI 日志区不显示 `[android-dev]` 之类的前缀：当前屏本身已经表明来源。
        let _ = self.tx.send(DevEvent::Log {
            level,
            text: strip_ansi(text),
        });
    }

    fn raw(&self, text: &str) {
        let _ = self.tx.send(DevEvent::Output(strip_ansi(text)));
    }

    fn stage(&self, stage: Stage) {
        let _ = self.tx.send(DevEvent::Stage(stage));
    }

    fn connected(&self, summary: &str) {
        let _ = self.tx.send(DevEvent::Connected(summary.to_string()));
    }

    fn target_process(&self, pid: u32, kind: TargetKind) {
        let _ = self.tx.send(DevEvent::TargetProcess { pid, kind });
    }

    fn capture_child(&self) -> bool {
        true
    }
}

/// 行式命令统一使用的输出（避免每个调用点都构造一次）。
pub fn plain() -> Arc<dyn Output> {
    Arc::new(PlainOutput)
}

/// 去掉 ANSI 控制序列（SGR 颜色、光标移动等），供 TUI 日志区纯文本显示。
pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\u{1b}' {
            out.push(ch);
            continue;
        }
        match chars.peek().copied() {
            // CSI：ESC [ 参数… 终止字节 0x40..=0x7e
            Some('[') => {
                chars.next();
                for c in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&c) {
                        break;
                    }
                }
            }
            // OSC：ESC ] … BEL(0x07) 或 ESC \
            Some(']') => {
                chars.next();
                while let Some(c) = chars.next() {
                    if c == '\u{07}' {
                        break;
                    }
                    if c == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            // 其它两字节转义序列
            Some(_) => {
                chars.next();
            }
            // 孤立 ESC：丢弃
            None => {}
        }
    }
    out
}

/// 运行子进程并把输出接到 [`Output`]。
///
/// 行式输出直接继承终端（保留 cargo/gradle 的进度与颜色）；TUI 模式下把
/// stdout/stderr 按行转发给日志区，避免子进程输出冲毁整屏。
pub fn run_command(cmd: &mut Command, out: &Arc<dyn Output>) -> std::io::Result<ExitStatus> {
    run_command_io(cmd, out, true, true)
}

/// 按需捕获子进程的 stdout / stderr。
///
/// 行式模式：stdio 由调用方按旧行为配置好，这里直接等进程结束。
/// TUI 模式：`true` 的那一路接管道逐行转发给日志区；`false` 的那一路接
/// `Stdio::null()`——绝不能继承终端，否则 cargo/链接器输出会冲毁整屏界面。
pub fn run_command_io(
    cmd: &mut Command,
    out: &Arc<dyn Output>,
    capture_stdout: bool,
    capture_stderr: bool,
) -> std::io::Result<ExitStatus> {
    if !out.capture_child() {
        // 行式模式：stdio 由调用方按旧行为配置好，这里不干预。
        return cmd.status();
    }
    cmd.stdin(Stdio::null());
    if capture_stdout {
        cmd.stdout(Stdio::piped());
    } else {
        cmd.stdout(Stdio::null());
    }
    if capture_stderr {
        cmd.stderr(Stdio::piped());
    } else {
        cmd.stderr(Stdio::null());
    }
    let mut child = cmd.spawn()?;
    let stdout = child
        .stdout
        .take()
        .map(|pipe| spawn_reader(pipe, out.clone()));
    let stderr = child
        .stderr
        .take()
        .map(|pipe| spawn_reader(pipe, out.clone()));
    let status = child.wait()?;
    if let Some(handle) = stdout {
        let _ = handle.join();
    }
    if let Some(handle) = stderr {
        let _ = handle.join();
    }
    Ok(status)
}

/// 运行一个长驻子进程（如 `trunk serve`），输出接到 [`Output`]，并支持通过
/// `cancel` 标志中止：置位后 kill 子进程，函数返回 `Ok(None)`；子进程自行结束
/// 时返回它的 `ExitStatus`。TUI 面板按 q 返回首页时置位即可停掉预览服务。
///
/// 与 [`run_command`] 的区别：这里用 `try_wait` 轮询而不是阻塞 `wait`，
/// 才能兼顾「子进程自己退出」与「用户主动停止」两条收尾路径。
pub fn run_command_cancellable(
    cmd: &mut Command,
    out: &Arc<dyn Output>,
    cancel: &Arc<AtomicBool>,
) -> std::io::Result<Option<ExitStatus>> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        cmd.process_group(0);
    }
    cmd.stdin(Stdio::null());
    if out.capture_child() {
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
    }
    let mut child = cmd.spawn()?;
    let stdout = if out.capture_child() {
        child
            .stdout
            .take()
            .map(|pipe| spawn_reader(pipe, out.clone()))
    } else {
        None
    };
    let stderr = if out.capture_child() {
        child
            .stderr
            .take()
            .map(|pipe| spawn_reader(pipe, out.clone()))
    } else {
        None
    };
    let status = loop {
        if cancel.load(Ordering::SeqCst) {
            terminate_process_tree(&mut child);
            let _ = child.wait();
            break None;
        }
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        thread::sleep(Duration::from_millis(100));
    };
    if let Some(handle) = stdout {
        let _ = handle.join();
    }
    if let Some(handle) = stderr {
        let _ = handle.join();
    }
    Ok(status)
}

/// 停止长驻命令及其后代进程，避免只杀掉 cargo/trunk 而留下实际应用。
fn terminate_process_tree(child: &mut std::process::Child) {
    #[cfg(windows)]
    {
        let pid = child.id().to_string();
        let _ = Command::new("taskkill")
            .args(["/PID", &pid, "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(unix)]
    {
        let pid = child.id() as libc::pid_t;
        // SAFETY: `run_command_cancellable` places the child in a new process group;
        // a negative pid targets only that group and SIGKILL carries no pointer arguments.
        let _ = unsafe { libc::kill(-pid, libc::SIGKILL) };
    }
    let _ = child.kill();
}

/// 每根管道一个线程按行读完（只读一根会在另一根写满时互锁）。
fn spawn_reader<R: Read + Send + 'static>(pipe: R, out: Arc<dyn Output>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let reader = BufReader::new(pipe);
        for line in reader.lines().map_while(Result::ok) {
            out.raw(&line);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{ChannelOutput, DevEvent, LogLevel, Output, Stage, plain, run_command, strip_ansi};
    use std::process::Command;
    use std::sync::mpsc;

    /// 去掉 SGR 颜色与 OSC 标题序列，普通文本（含中文）保持原样。
    #[test]
    fn strips_ansi_color_and_osc_sequences() {
        assert_eq!(strip_ansi("plain 中文"), "plain 中文");
        assert_eq!(strip_ansi("\u{1b}[32m成功\u{1b}[0m！"), "成功！");
        assert_eq!(strip_ansi("a\u{1b}[1;31mb\u{1b}]0;title\u{07}c"), "abc");
        assert_eq!(strip_ansi("x\u{1b}]8;;url\u{1b}\\y"), "xy");
    }

    /// 行式输出保持旧的 `[source] text` 形态（走 stdout；告警级别走 stderr）。
    #[test]
    fn plain_output_is_not_capturing() {
        let out = plain();
        assert!(!out.capture_child());
    }

    /// 通道输出：日志去前缀并清掉 ANSI，阶段与连接转成对应事件。
    #[test]
    fn channel_output_emits_events() {
        let (tx, rx) = mpsc::channel();
        let out = ChannelOutput::new(tx);
        out.log("android-dev", LogLevel::Ok, "\u{1b}[32m补丁已下发\u{1b}[0m");
        out.stage(Stage::Patching);
        out.connected("pid=42");
        let events: Vec<DevEvent> = rx.try_iter().collect();
        assert!(out.capture_child());
        assert_eq!(events.len(), 3);
        match &events[0] {
            DevEvent::Log { level, text } => {
                assert_eq!(*level, LogLevel::Ok);
                assert_eq!(text, "补丁已下发");
            }
            other => panic!("期望 Log，得到 {other:?}"),
        }
        assert!(matches!(events[1], DevEvent::Stage(Stage::Patching)));
        assert!(matches!(&events[2], DevEvent::Connected(s) if s == "pid=42"));
    }

    /// TUI 模式下子进程输出必须被捕获并逐行转发，而不是继承终端。
    #[test]
    fn captured_child_output_is_forwarded_line_by_line() {
        let (tx, rx) = mpsc::channel();
        let out: std::sync::Arc<dyn Output> = std::sync::Arc::new(ChannelOutput::new(tx));
        #[cfg(windows)]
        let mut cmd = {
            let mut c = Command::new("cmd");
            c.args(["/C", "echo alpha && echo beta 1>&2"]);
            c
        };
        #[cfg(not(windows))]
        let mut cmd = {
            let mut c = Command::new("sh");
            c.args(["-c", "echo alpha; echo beta 1>&2"]);
            c
        };
        let status = run_command(&mut cmd, &out).expect("启动子进程");
        assert!(status.success());
        let mut texts = Vec::new();
        for event in rx.try_iter() {
            if let DevEvent::Output(line) = event {
                texts.push(line);
            }
        }
        assert!(
            texts.iter().any(|l| l.trim() == "alpha"),
            "stdout 未转发：{texts:?}"
        );
        assert!(
            texts.iter().any(|l| l.trim() == "beta"),
            "stderr 未转发：{texts:?}"
        );
    }

    /// 阶段文案必须非空且互不相同，便于状态条直接展示。
    #[test]
    fn stage_labels_are_distinct() {
        let stages = [
            Stage::Preflight,
            Stage::BuildingApk,
            Stage::InstallingApk,
            Stage::StartingServer,
            Stage::BuildingBaseline,
            Stage::StartingApp,
            Stage::WaitingApp,
            Stage::Watching,
            Stage::NeedsRestart,
            Stage::Rebuilding,
            Stage::Patching,
            Stage::Restarting,
            Stage::Stopped,
            Stage::Failed,
        ];
        let labels: Vec<&str> = stages.iter().map(|s| s.label()).collect();
        let mut unique = labels.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), labels.len());
        assert!(labels.iter().all(|l| !l.is_empty()));
    }
}
