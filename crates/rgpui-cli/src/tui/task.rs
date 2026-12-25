//! 一次性任务屏：后台线程跑一个会输出日志的任务（如构建 Android APK），
//! 界面只展示状态与日志，支持重跑与返回。
//!
//! 与热更新面板共用 [`LogBuffer`]：任务函数拿到 [`Output`]，日志经事件通道回到
//! 界面线程；任务结束（`Ok` / `Err`）转成 [`DevEvent::Ended`]。界面线程在定时
//! tick 里排空通道并刷新。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;

use anyhow::Result;

use super::logbuf::{LineKind, LogBuffer};
use crate::output::{ChannelOutput, DevEvent, LogLevel, Output};

/// 任务函数：拿到输出抽象跑一趟，`Ok(())` 表示成功。
pub type TaskRecipe = Arc<dyn Fn(&Arc<dyn Output>) -> Result<()> + Send + Sync>;

/// 任务状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskState {
    /// 后台线程运行中。
    Running,
    /// 成功结束。
    Succeeded,
    /// 失败结束（附错误信息）。
    Failed(String),
}

/// 一次性任务屏状态。
pub struct TaskScreen {
    title: String,
    logs: LogBuffer,
    rx: Receiver<DevEvent>,
    recipe: TaskRecipe,
    state: TaskState,
    /// 与首页共用：任务运行中禁止开启新的构建 / 热更新会话。
    busy: Arc<AtomicBool>,
}

impl TaskScreen {
    /// 立即启动任务（后台线程）并返回可渲染的界面状态。
    pub fn start(title: impl Into<String>, recipe: TaskRecipe, busy: Arc<AtomicBool>) -> Self {
        let (tx, rx) = mpsc::channel();
        let mut screen = Self {
            title: title.into(),
            logs: LogBuffer::default(),
            rx,
            recipe,
            state: TaskState::Running,
            busy,
        };
        screen.spawn_worker(tx);
        screen
    }

    /// 起工作线程执行任务；成功、失败或 panic 兜底都会发 `Ended` 收尾。
    fn spawn_worker(&mut self, tx: Sender<DevEvent>) {
        let recipe = self.recipe.clone();
        let busy = self.busy.clone();
        busy.store(true, Ordering::SeqCst);
        let worker_busy = busy.clone();
        let spawned = thread::Builder::new()
            .name("rgpui-task".into())
            .spawn(move || {
                let out: Arc<dyn Output> = Arc::new(ChannelOutput::new(tx.clone()));
                // 任务函数 panic 也要落成失败事件，界面不能永远停在「运行中」。
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| recipe(&out)));
                let error = match result {
                    Ok(Ok(())) => None,
                    Ok(Err(err)) => Some(format!("{err:#}")),
                    Err(_) => Some("任务线程异常退出".to_string()),
                };
                // 先清 busy 再发 Ended：接收方看到「完成」时 busy 必须已经释放，
                // 否则测试 / 界面会读到「任务已结束但 busy 仍为 true」的中间态。
                worker_busy.store(false, Ordering::SeqCst);
                let _ = tx.send(DevEvent::Ended(error));
            });
        if let Err(error) = spawned {
            busy.store(false, Ordering::SeqCst);
            let message = format!("无法启动任务线程：{error}");
            self.state = TaskState::Failed(message.clone());
            self.logs.push_level(LogLevel::Error, &message);
        }
    }

    /// 面板标题。
    pub fn title(&self) -> &str {
        &self.title
    }

    /// 当前状态。
    pub fn state(&self) -> &TaskState {
        &self.state
    }

    /// 是否仍在运行。
    pub fn running(&self) -> bool {
        self.state == TaskState::Running
    }

    /// 日志缓冲（渲染用）。
    pub fn logs(&self) -> &LogBuffer {
        &self.logs
    }

    /// 追加一条本地反馈（如「运行中不能切换档位」）。
    pub fn push_notice(&mut self, level: LogLevel, text: &str) {
        self.logs.push_level(level, text);
    }

    /// 重跑同一任务：清空旧日志并新起线程；运行中调用返回 `false`。
    pub fn rerun(&mut self) -> bool {
        if self.running() {
            return false;
        }
        self.logs.clear();
        self.state = TaskState::Running;
        let (tx, rx) = mpsc::channel();
        self.rx = rx;
        self.spawn_worker(tx);
        true
    }

    /// 排空后台事件；有变化返回 `true`。
    pub fn drain(&mut self) -> bool {
        if !self.running() {
            return false;
        }
        let mut changed = false;
        loop {
            match self.rx.try_recv() {
                Ok(event) => {
                    self.apply(event);
                    changed = true;
                    if !self.running() {
                        break;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // 没收到 Ended 就断开（线程异常终止）：别永远停在「运行中」。
                    let message = "任务线程意外中断".to_string();
                    self.logs.push_level(LogLevel::Error, &message);
                    self.state = TaskState::Failed(message);
                    self.busy.store(false, Ordering::SeqCst);
                    changed = true;
                    break;
                }
            }
        }
        changed
    }

    /// 消费一条后台事件。
    fn apply(&mut self, event: DevEvent) {
        match event {
            DevEvent::Log { level, text } => self.logs.push_level(level, &text),
            DevEvent::Output(line) => self.logs.push(LineKind::Child, &line),
            DevEvent::Stage(_)
            | DevEvent::Connected(_)
            | DevEvent::TargetProcess { .. }
            | DevEvent::TargetStats(_) => {}
            DevEvent::Ended(error) => {
                match error {
                    Some(message) => {
                        self.logs.push_level(LogLevel::Error, &message);
                        self.state = TaskState::Failed(message);
                    }
                    None => self.state = TaskState::Succeeded,
                }
                // 兜底：无论线程侧如何收尾，界面确认结束时都同步释放 busy。
                self.busy.store(false, Ordering::SeqCst);
            }
        }
    }

    /// 向上（正数）/ 向下（负数）滚动日志。
    pub fn scroll_by(&mut self, delta: isize) {
        self.logs.scroll_by(delta);
    }

    /// 回到日志顶部。
    pub fn scroll_to_top(&mut self) {
        self.logs.scroll_to_top();
    }

    /// 回到底部（跟随最新）。
    pub fn scroll_to_bottom(&mut self) {
        self.logs.scroll_to_bottom();
    }
}

#[cfg(test)]
mod tests {
    use super::super::logbuf::{LineKind, LogBuffer};
    use super::{TaskRecipe, TaskScreen, TaskState};
    use crate::output::LogLevel;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    impl TaskScreen {
        /// 阻塞等后台线程发完 `Ended`（测试不靠 sleep 轮询）。
        pub(crate) fn wait_until_done(&mut self) {
            while self.running() {
                let event = self
                    .rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("等待任务事件超时");
                self.apply(event);
            }
        }
    }

    /// 任务日志（含子进程原始行）进入日志区；正常返回后状态为成功且清掉 busy。
    #[test]
    fn worker_logs_events_and_finishes_successfully() {
        let recipe: TaskRecipe = Arc::new(|out| {
            out.log("build", LogLevel::Info, "step 1");
            out.raw("child line");
            Ok(())
        });
        let busy = Arc::new(AtomicBool::new(false));
        let mut screen = TaskScreen::start("测试任务", recipe, busy.clone());
        assert_eq!(screen.title(), "测试任务");
        screen.wait_until_done();
        assert_eq!(screen.state(), &TaskState::Succeeded);
        assert!(!screen.running());
        assert!(!busy.load(Ordering::SeqCst), "结束后应清掉 busy 标记");
        let lines: Vec<(LineKind, &str)> = screen
            .logs()
            .lines()
            .iter()
            .map(|line| (line.kind, line.text.as_ref()))
            .collect();
        assert!(
            lines.contains(&(LineKind::Level(LogLevel::Info), "step 1")),
            "内核日志应入队：{lines:?}"
        );
        assert!(
            lines.contains(&(LineKind::Child, "child line")),
            "子进程输出应入队：{lines:?}"
        );
    }

    /// 任务返回错误：状态带错误信息，日志区末尾补一条 Error 行。
    #[test]
    fn failure_reports_error_line_and_state() {
        let recipe: TaskRecipe = Arc::new(|_| anyhow::bail!("编不过"));
        let busy = Arc::new(AtomicBool::new(false));
        let mut screen = TaskScreen::start("测试", recipe, busy.clone());
        screen.wait_until_done();
        assert_eq!(screen.state(), &TaskState::Failed("编不过".into()));
        let last = screen.logs().lines().back().expect("应有错误日志");
        assert_eq!(last.kind, LineKind::Level(LogLevel::Error));
        assert!(last.text.contains("编不过"));
        assert!(!busy.load(Ordering::SeqCst));
    }

    /// 重跑会清空旧日志并再执行一次任务函数。
    #[test]
    fn rerun_clears_logs_and_runs_again() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let recipe: TaskRecipe = Arc::new(move |out| {
            let count = counter.fetch_add(1, Ordering::SeqCst) + 1;
            out.log("", LogLevel::Info, &format!("run {count}"));
            Ok(())
        });
        let busy = Arc::new(AtomicBool::new(false));
        let mut screen = TaskScreen::start("测试", recipe, busy);
        screen.wait_until_done();
        assert!(screen.rerun());
        assert!(screen.running(), "重跑后立即回到运行态");
        screen.wait_until_done();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        let lines: Vec<&str> = screen
            .logs()
            .lines()
            .iter()
            .map(|line| line.text.as_ref())
            .collect();
        assert_eq!(lines, ["run 2"], "重跑应清掉上一轮日志");
    }

    /// 运行中调用重跑被拒绝，且原任务仍能正常收尾。
    #[test]
    fn rerun_is_rejected_while_running() {
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Mutex::new(release_rx);
        let recipe: TaskRecipe = Arc::new(move |_| {
            let _ = release_rx.lock().expect("锁").recv();
            Ok(())
        });
        let busy = Arc::new(AtomicBool::new(false));
        let mut screen = TaskScreen::start("测试", recipe, busy);
        assert!(screen.running());
        assert!(!screen.rerun(), "运行中不应允许重跑");
        release_tx.send(()).expect("放行任务");
        screen.wait_until_done();
        assert_eq!(screen.state(), &TaskState::Succeeded);
    }

    /// 没收到 Ended 通道就断开（线程异常终止）时标记失败而不是永远运行中。
    #[test]
    fn disconnected_channel_marks_failed() {
        let (tx, rx) = std::sync::mpsc::channel();
        drop(tx);
        let mut screen = TaskScreen {
            title: "测试".into(),
            logs: LogBuffer::default(),
            rx,
            recipe: Arc::new(|_| Ok(())),
            state: TaskState::Running,
            busy: Arc::new(AtomicBool::new(false)),
        };
        assert!(screen.drain());
        assert!(matches!(screen.state(), TaskState::Failed(message) if message.contains("中断")));
        assert!(
            screen
                .logs()
                .lines()
                .iter()
                .any(|line| line.text.contains("中断"))
        );
    }
}
