//! 场景自检屏：可编辑参数 + 一次性任务（`rgpui scene` 内核）。
//!
//! 面板进入时停在参数输入态（默认 `--list` 列出注册的场景），Enter 后在后台线程
//! 跑 [`crate::scene::run_with`]，子进程输出按行进日志区；结束后可 `e` 改参数再跑、
//! `r` 用上次参数重跑。界面只做按键转指令与事件转发，参数解析与执行都在 `scene` 内核。

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use super::task::{TaskRecipe, TaskScreen};
use crate::output::LogLevel;

/// 面板标题（标题栏与后台任务标题共用）。
pub(super) const TITLE: &str = "场景自检 · scene";
/// 默认参数：列出场景工具里注册的全部场景。
pub(super) const DEFAULT_ARGS: &str = "--list";

/// 场景自检屏状态。
pub struct SceneScreen {
    /// 参数输入框内容（启动时用 [`split_args`] 拆成 argv）。
    args: String,
    /// 是否停在参数输入态（Enter 运行后转 false）。
    editing: bool,
    /// 当前 / 最近一次运行的任务；首次运行前为 `None`。
    task: Option<TaskScreen>,
    /// 与首页共用：任务运行中禁止开启新的热更新 / 构建 / 场景会话。
    busy: Arc<AtomicBool>,
}

impl SceneScreen {
    /// 进入参数输入态：预填默认参数（`--list`），尚未起后台线程。
    pub fn new() -> Self {
        Self {
            args: DEFAULT_ARGS.to_string(),
            editing: true,
            task: None,
            busy: Arc::new(AtomicBool::new(false)),
        }
    }

    /// 当前参数输入内容。
    pub fn args(&self) -> &str {
        &self.args
    }

    /// 直接替换参数内容（自动化验收钩子用）。
    pub fn set_args(&mut self, args: impl Into<String>) {
        self.args = args.into();
    }

    /// 是否停在参数输入态。
    pub fn editing(&self) -> bool {
        self.editing
    }

    /// 当前任务是否仍在运行。
    pub fn running(&self) -> bool {
        self.task.as_ref().is_some_and(TaskScreen::running)
    }

    /// 当前 / 最近一次运行的任务（渲染日志与状态用）。
    pub fn task(&self) -> Option<&TaskScreen> {
        self.task.as_ref()
    }

    /// 与首页共用的运行标记句柄（进入面板时交给控制台记录）。
    pub fn busy(&self) -> Arc<AtomicBool> {
        self.busy.clone()
    }

    /// 输入态追加一个字符。
    pub fn push_char(&mut self, ch: char) {
        if self.editing {
            self.args.push(ch);
        }
    }

    /// 输入态删除末尾字符。
    pub fn backspace(&mut self) {
        if self.editing {
            self.args.pop();
        }
    }

    /// 按当前参数启动后台运行：退出输入态，新起（或替换）任务屏并清空旧日志。
    pub fn run(&mut self) {
        if !self.editing {
            return;
        }
        self.editing = false;
        let argv = split_args(&self.args);
        let recipe: TaskRecipe = Arc::new(move |out| {
            // `Fn` 任务签名不能把捕获的 argv 移出去，克隆一份传给内核。
            crate::scene::run_with(argv.clone(), out)
        });
        self.task = Some(TaskScreen::start(TITLE, recipe, self.busy.clone()));
    }

    /// 回到参数输入态；运行中拒绝（在日志区提示）并返回 `false`。
    pub fn edit(&mut self) -> bool {
        if self.running() {
            if let Some(task) = &mut self.task {
                task.push_notice(LogLevel::Warn, "场景工具运行中：完成后再编辑参数（e）");
            }
            return false;
        }
        self.editing = true;
        true
    }

    /// 用上次参数重跑（清空旧日志）；运行中或无任务时返回 `false`。
    pub fn rerun(&mut self) -> bool {
        match &mut self.task {
            Some(task) => task.rerun(),
            None => false,
        }
    }

    /// 往当前任务日志追加一条本地提示（如「运行中不能重跑」）。
    pub fn notice(&mut self, level: LogLevel, text: &str) {
        if let Some(task) = &mut self.task {
            task.push_notice(level, text);
        }
    }

    /// 排空后台事件；有变化返回 `true`。
    pub fn drain(&mut self) -> bool {
        self.task.as_mut().is_some_and(TaskScreen::drain)
    }

    /// 向上（正数）/ 向下（负数）滚动日志。
    pub fn scroll_by(&mut self, delta: isize) {
        if let Some(task) = &mut self.task {
            task.scroll_by(delta);
        }
    }

    /// 回到日志顶部。
    pub fn scroll_to_top(&mut self) {
        if let Some(task) = &mut self.task {
            task.scroll_to_top();
        }
    }

    /// 回到底部（跟随最新）。
    pub fn scroll_to_bottom(&mut self) {
        if let Some(task) = &mut self.task {
            task.scroll_to_bottom();
        }
    }
}

/// 把参数行拆成 argv：空白分隔；单 / 双引号内的空白与另一种引号按字面保留，
/// 反斜杠不做转义（避免破坏 Windows 路径）；未闭合的引号按字面处理并交给场景工具校验。
pub(super) fn split_args(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    // 空引号（`""`）也要产出一个空参数，所以单独记「是否已开始当前词」。
    let mut has_token = false;
    for ch in input.chars() {
        match ch {
            '\'' | '"' => {
                if quote == Some(ch) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(ch);
                    has_token = true;
                } else {
                    current.push(ch);
                }
            }
            c if c.is_whitespace() && quote.is_none() => {
                if has_token {
                    args.push(std::mem::take(&mut current));
                    has_token = false;
                }
            }
            c => {
                current.push(c);
                has_token = true;
            }
        }
    }
    if has_token {
        args.push(current);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_ARGS, SceneScreen, TITLE, split_args};
    use crate::output::LogLevel;
    use crate::tui::task::{TaskRecipe, TaskScreen, TaskState};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    /// 参数拆分：空白分隔、引号分组、空引号产出空参数、空输入零参数。
    #[test]
    fn split_args_handles_quotes_and_spaces() {
        assert_eq!(split_args(""), Vec::<String>::new());
        assert_eq!(split_args("   "), Vec::<String>::new());
        assert_eq!(
            split_args("--scene hello --snap out.png"),
            ["--scene", "hello", "--snap", "out.png"]
        );
        assert_eq!(
            split_args(r#"--snap "out dir/a b.png" --tree 'x y.json'"#),
            ["--snap", "out dir/a b.png", "--tree", "x y.json"]
        );
        assert_eq!(split_args(r#"--note="a b""#), ["--note=a b"]);
        assert_eq!(split_args("--empty \"\""), ["--empty", ""]);
        // Windows 路径里的反斜杠保持原样。
        assert_eq!(
            split_args(r#"--snap C:\out\a.png"#),
            ["--snap", r"C:\out\a.png"]
        );
        // 引号内另一种引号按字面保留；未闭合引号按字面处理。
        assert_eq!(split_args(r#""it's fine""#), ["it's fine"]);
        assert_eq!(split_args(r#"--scene "hello"#), ["--scene", "hello"]);
    }

    /// 初始停在输入态并预填 `--list`；输入 / 退格只作用于输入态。
    #[test]
    fn starts_editing_with_default_args_and_edits() {
        let mut screen = SceneScreen::new();
        assert!(screen.editing());
        assert_eq!(screen.args(), DEFAULT_ARGS);
        assert!(screen.task().is_none());
        assert!(!screen.running());
        screen.push_char(' ');
        screen.push_char('x');
        assert_eq!(screen.args(), "--list x");
        screen.backspace();
        screen.backspace();
        assert_eq!(screen.args(), "--list");
    }

    /// Enter 运行后退出输入态、日志进入任务缓冲；结束后可编辑或重跑。
    /// 用 `--help` 参数走不启动子进程的路径，但仍走完「任务线程 → 事件 → 界面」链路。
    #[test]
    fn run_starts_task_and_returns_to_viewing() {
        let mut screen = SceneScreen::new();
        screen.set_args("--help");
        screen.run();
        assert!(!screen.editing(), "运行后应退出输入态");
        assert!(screen.running(), "刚启动应处于运行中");
        assert_eq!(screen.task().map(TaskScreen::title), Some(TITLE));
        screen.task.as_mut().expect("应有任务").wait_until_done();
        assert_eq!(
            screen.task().map(|task| task.state().clone()),
            Some(TaskState::Succeeded)
        );
        let logs = screen.task().expect("应有任务").logs().lines();
        assert!(
            logs.iter()
                .any(|line| line.text.contains("用法: rgpui scene")),
            "帮助输出应进入日志区：{logs:?}"
        );
        // 结束后重跑同一参数：清空旧日志再执行一次。
        assert!(screen.rerun(), "结束后应允许重跑");
        screen.task.as_mut().expect("应有任务").wait_until_done();
        assert_eq!(
            screen.task().map(|task| task.state().clone()),
            Some(TaskState::Succeeded)
        );
        // 结束后可回到输入态改参数（再 Enter 会按新参数重起任务）。
        assert!(screen.edit(), "结束后应允许回到输入态");
        assert!(screen.editing());
    }

    /// 运行中拒绝编辑与重跑，并在日志里补一条提示而不是静默忽略。
    #[test]
    fn edit_and_rerun_are_rejected_while_running() {
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = std::sync::Mutex::new(release_rx);
        let recipe: TaskRecipe = Arc::new(move |_| {
            let _ = release_rx.lock().expect("锁").recv();
            Ok(())
        });
        let busy = Arc::new(AtomicBool::new(false));
        let task = TaskScreen::start(TITLE, recipe, busy.clone());
        let mut screen = SceneScreen {
            args: "ignored".into(),
            editing: false,
            task: Some(task),
            busy,
        };
        assert!(screen.running());
        assert!(!screen.edit(), "运行中不应允许编辑");
        assert!(!screen.editing());
        assert!(!screen.rerun(), "运行中不应允许重跑");
        let has_notice = screen
            .task()
            .expect("应有任务")
            .logs()
            .lines()
            .iter()
            .any(|line| line.text.contains("运行中"));
        assert!(has_notice, "拒绝时应写入提示");

        release_tx.send(()).expect("放行任务");
        screen.task.as_mut().expect("应有任务").wait_until_done();
        assert!(screen.edit(), "结束后应可编辑");
        assert!(screen.editing());

        // notice 在无任务时安全忽略。
        let mut empty = SceneScreen::new();
        empty.notice(LogLevel::Warn, "ignored");
        assert!(empty.task().is_none());
    }
}
