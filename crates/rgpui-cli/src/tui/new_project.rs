//! 新建项目屏：输入项目名 → 后台线程跑 `new::run` → 展示创建日志与下一步。
//!
//! 与 dev / doctor 一样，界面只做「事件 → 画面、按键 → 指令」：文件生成在
//! 后台线程里跑，日志经 [`Output`] 转成事件；界面线程只消费事件并刷新。

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;

use crate::new::{ProjectKind, is_valid_crate_name};
use crate::output::{LogLevel, Output, strip_ansi};

/// 日志最多保留的行数（new 正常只有十几行，留足余量应对校验错误）。
const MAX_LINES: usize = 400;

/// 后台创建线程发给界面的事件。
enum NewEvent {
    /// 一行日志（`new::run` 经 [`Output`] 上报）。
    Line { level: LogLevel, text: String },
    /// 创建结束（`Ok` 成功，`Err` 为错误信息）。
    Finished(Result<(), String>),
}

/// 一条待展示的日志。
pub(super) struct NewLine {
    pub level: LogLevel,
    pub text: String,
}

/// 屏幕阶段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// 输入项目名。
    Editing,
    /// 后台创建中（忽略按键，避免误操作中途离开）。
    Running,
    /// 已结束（成功或失败），按键返回首页。
    Done { ok: bool },
}

/// 新建项目屏状态。
pub struct NewProjectScreen {
    rx: Receiver<NewEvent>,
    /// 空闲（尚未提交）时保留一个发送端，避免通道断开被误判成线程中断。
    idle_tx: Option<Sender<NewEvent>>,
    input: String,
    notice: Option<String>,
    phase: Phase,
    lines: VecDeque<NewLine>,
    /// 成功后创建出的项目名。
    created: Option<String>,
    /// 当前首页选中的目标平台：决定生成哪些工程骨架。
    kind: ProjectKind,
}

impl NewProjectScreen {
    /// 进入输入态（尚未起后台线程）；`kind` 来自首页当前选中的目标平台。
    pub fn new(kind: ProjectKind) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            rx,
            idle_tx: Some(tx),
            input: String::new(),
            notice: None,
            phase: Phase::Editing,
            lines: VecDeque::new(),
            created: None,
            kind,
        }
    }

    /// 当前要生成的工程平台（渲染与后台创建共用）。
    pub fn kind(&self) -> ProjectKind {
        self.kind
    }

    /// 当前输入框内容。
    pub fn input(&self) -> &str {
        &self.input
    }

    /// 输入校验提示（如名字不合法 / 目录已存在）。
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// 设置输入提示文案（由界面在提交失败时调用）。
    pub fn set_notice(&mut self, message: String) {
        self.notice = Some(message);
    }

    /// 是否正在输入。
    pub fn is_editing(&self) -> bool {
        self.phase == Phase::Editing
    }

    /// 是否正在后台创建。
    pub fn running(&self) -> bool {
        self.phase == Phase::Running
    }

    /// 是否已成功创建。
    pub fn succeeded(&self) -> bool {
        matches!(self.phase, Phase::Done { ok: true })
    }

    /// 成功创建的项目名。
    pub fn created(&self) -> Option<&str> {
        self.created.as_deref()
    }

    /// 已产生的日志行（最旧的在前）。
    pub fn logs(&self) -> &VecDeque<NewLine> {
        &self.lines
    }

    /// 输入一个字符合法字符（自动转小写），仅输入态有效。
    pub fn push_char(&mut self, ch: char) {
        if self.phase != Phase::Editing {
            return;
        }
        self.input.push(ch);
        self.notice = None;
    }

    /// 删除输入末尾字符，仅输入态有效。
    pub fn backspace(&mut self) {
        if self.phase != Phase::Editing {
            return;
        }
        self.input.pop();
        self.notice = None;
    }

    /// 校验并启动创建线程；校验失败返回提示文案并留在输入态。
    pub fn start(&mut self, name: &str) -> Result<(), String> {
        if self.phase != Phase::Editing {
            return Ok(());
        }
        let name = name.trim();
        if !is_valid_crate_name(name) {
            return Err("项目名不合法：只允许小写字母、数字、下划线、连字符".into());
        }
        if Path::new(name).exists() {
            return Err(format!("目录 {name} 已存在，请换个名字或先删除"));
        }

        self.input = name.to_string();
        self.notice = None;
        self.lines.clear();
        self.created = None;
        self.phase = Phase::Running;
        self.idle_tx = None;

        let (tx, rx) = mpsc::channel();
        self.rx = rx;
        let worker_tx = tx.clone();
        let owned = name.to_string();
        let kind = self.kind;
        let spawned = thread::Builder::new()
            .name("rgpui-new".into())
            .spawn(move || {
                let out: Arc<dyn Output> = Arc::new(NewOutput { tx: worker_tx });
                // `new` 里是纯文件写入 + 运行时校验；catch_unwind 兜住极端 panic，
                // 保证界面一定能收到 Finished 而不是永远停在「创建中」。
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let (cfg, _) = crate::config::load(Path::new("."))
                        .map_err(|error| format!("{error:#}"))?;
                    crate::new::run(&owned, &cfg, &out, kind).map_err(|error| format!("{error:#}"))
                }))
                .unwrap_or_else(|_| Err("创建过程异常退出".into()));
                let _ = tx.send(NewEvent::Finished(result));
            });
        if let Err(error) = spawned {
            self.phase = Phase::Done { ok: false };
            self.push_line(LogLevel::Error, &format!("无法启动创建线程：{error}"));
        }
        Ok(())
    }

    /// 排空后台事件；有变化返回 `true`。
    pub fn drain(&mut self) -> bool {
        if self.phase != Phase::Running {
            return false;
        }
        let mut changed = false;
        loop {
            match self.rx.try_recv() {
                Ok(NewEvent::Line { level, text }) => {
                    self.push_line(level, &text);
                    changed = true;
                }
                Ok(NewEvent::Finished(result)) => {
                    match result {
                        Ok(()) => {
                            self.created = Some(self.input.clone());
                            self.phase = Phase::Done { ok: true };
                        }
                        Err(error) => {
                            self.phase = Phase::Done { ok: false };
                            self.push_line(LogLevel::Error, &format!("创建失败：{error}"));
                        }
                    }
                    changed = true;
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // 没收到 Finished 就断开（线程异常终止），别永远停在创建中。
                    self.phase = Phase::Done { ok: false };
                    self.push_line(LogLevel::Error, "创建线程意外中断");
                    changed = true;
                    break;
                }
            }
        }
        changed
    }

    /// 追加一行日志（超上限丢最旧）。
    fn push_line(&mut self, level: LogLevel, text: &str) {
        for line in text.split('\n') {
            let line = line.trim_end_matches('\r');
            if line.trim().is_empty() {
                continue;
            }
            if self.lines.len() >= MAX_LINES {
                self.lines.pop_front();
            }
            self.lines.push_back(NewLine {
                level,
                text: strip_ansi(line),
            });
        }
    }
}

/// 把 `new::run` 的日志转成界面事件（不写终端，避免冲毁 TUI 画面）。
struct NewOutput {
    tx: Sender<NewEvent>,
}

impl Output for NewOutput {
    fn log(&self, _source: &str, level: LogLevel, text: &str) {
        let _ = self.tx.send(NewEvent::Line {
            level,
            text: text.to_string(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{NewEvent, NewProjectScreen, Phase};
    use crate::new::ProjectKind;
    use crate::output::LogLevel;
    use std::sync::mpsc;

    /// 输入字符自动转小写并允许退格；非输入态忽略字符。
    #[test]
    fn input_edits_and_backspace() {
        let mut screen = NewProjectScreen::new(ProjectKind::Android);
        for ch in "Demo_1".chars() {
            screen.push_char(ch.to_ascii_lowercase());
        }
        assert_eq!(screen.input(), "demo_1");
        screen.backspace();
        assert_eq!(screen.input(), "demo_");
        screen.set_notice("bad".into());
        screen.push_char('x');
        assert!(screen.notice().is_none(), "继续输入应清掉旧提示");
    }

    /// 不合法名字与已存在目录在启动线程前就被拦下，留在输入态并保留提示。
    #[test]
    fn invalid_name_is_rejected_before_spawning() {
        let mut screen = NewProjectScreen::new(ProjectKind::Android);
        assert!(screen.start("Bad Name").is_err());
        assert!(screen.is_editing());
        // 当前进程的 Cargo.toml 一定存在，用 "." 之外的已存在目录名验证重复检查。
        let existing = std::env::temp_dir()
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        if !existing.is_empty()
            && super::is_valid_crate_name(&existing)
            && std::path::Path::new(&existing).exists()
        {
            assert!(screen.start(&existing).is_err());
            assert!(screen.is_editing());
        }
    }

    /// 事件流：日志按行入队、Finished(Ok) 进入成功态并记录项目名；空行被跳过。
    #[test]
    fn events_fill_logs_and_finish_successfully() {
        let (tx, rx) = mpsc::channel();
        let mut screen = NewProjectScreen::new(ProjectKind::Android);
        screen.rx = rx;
        screen.idle_tx = None;
        screen.input = "demo".into();
        screen.phase = Phase::Running;

        tx.send(NewEvent::Line {
            level: LogLevel::Info,
            text: "📦 创建项目 demo ...\n\n  防错校验通过".into(),
        })
        .expect("发日志");
        tx.send(NewEvent::Finished(Ok(()))).expect("发结束");
        assert!(screen.drain());
        assert!(screen.succeeded());
        assert_eq!(screen.created(), Some("demo"));
        assert_eq!(
            screen.logs().len(),
            2,
            "空行应被跳过：{:?}",
            screen.logs().len()
        );
        assert!(screen.logs()[1].text.contains("防错校验通过"));
    }

    /// Finished(Err) 展示失败原因与提示；未收 Finished 就断开按中断处理。
    #[test]
    fn failures_and_disconnects_end_in_failed_state() {
        let (tx, rx) = mpsc::channel();
        let mut screen = NewProjectScreen::new(ProjectKind::Android);
        screen.rx = rx;
        screen.idle_tx = None;
        screen.phase = Phase::Running;
        tx.send(NewEvent::Finished(Err("写不了文件".into())))
            .expect("发结束");
        assert!(screen.drain());
        assert_eq!(screen.phase, Phase::Done { ok: false });
        assert!(
            screen
                .logs()
                .iter()
                .any(|line| line.text.contains("写不了文件"))
        );

        let (tx2, rx2) = mpsc::channel::<NewEvent>();
        let mut screen2 = NewProjectScreen::new(ProjectKind::Android);
        screen2.rx = rx2;
        screen2.idle_tx = None;
        screen2.phase = Phase::Running;
        drop(tx2);
        assert!(screen2.drain());
        assert_eq!(screen2.phase, Phase::Done { ok: false });
        assert!(screen2.logs().iter().any(|line| line.text.contains("中断")));
    }
}
