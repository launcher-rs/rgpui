//! Android 工程维护屏：把 `android sync` / `android init` / `android install` /
//! `android keystore` 四个常用维护动作放进同一个面板，后台执行并把输出逐行入日志区。
//!
//! 界面只负责动作选择与日志展示：`Enter` 运行选中动作、`r` 重跑最近一次动作、
//! `q` 返回；四个动作都复用 [`TaskScreen`] 的一次性任务线程与 [`crate::output::Output`]
//! 通道，运行中由首页的 `busy` 标记阻止再开新的构建 / 热更新会话。

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use super::task::{TaskRecipe, TaskScreen, TaskState};
use crate::output::LogLevel;

/// 面板标题前缀（渲染标题栏与自动化测试共用）。
pub(super) const TITLE: &str = "Android 工程维护";

/// 动作配方生成器：把动作映射成可执行任务；测试可注入替身配方。
type RecipeBuilder = Arc<dyn Fn(ToolAction) -> TaskRecipe + Send + Sync>;

/// 面板里的四个一次性维护动作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ToolAction {
    /// 同步框架胶水与启动页资源。
    Sync,
    /// 给已有 Rust 项目补齐 `android/` 工程目录。
    Init,
    /// 安装已构建的 debug APK 到设备。
    Install,
    /// 生成 release 签名证书并写入 `keystore.properties`。
    Keystore,
}

impl ToolAction {
    /// 全部动作，顺序即面板列表顺序与默认选中顺序。
    pub(super) const ALL: [ToolAction; 4] = [
        ToolAction::Sync,
        ToolAction::Init,
        ToolAction::Install,
        ToolAction::Keystore,
    ];

    /// 动作命令行短名（列表左侧键帽与说明使用）。
    pub(super) fn short(self) -> &'static str {
        match self {
            ToolAction::Sync => "sync",
            ToolAction::Init => "init",
            ToolAction::Install => "install",
            ToolAction::Keystore => "keystore",
        }
    }

    /// 动作标题。
    pub(super) fn label(self) -> &'static str {
        match self {
            ToolAction::Sync => "同步框架胶水与资源",
            ToolAction::Init => "补齐 android/ 工程目录",
            ToolAction::Install => "安装 debug APK 到设备",
            ToolAction::Keystore => "生成 release 签名证书",
        }
    }

    /// 一句话说明（对应 `rgpui android <short>` 的行为与限制）。
    pub(super) fn description(self) -> &'static str {
        match self {
            ToolAction::Sync => {
                "同步 Java 胶水 / 启动页资源并检查 Manifest 与 Gradle（rgpui android sync）"
            }
            ToolAction::Init => {
                "给已有 Rust 项目补 android/ 模板；目录已存在会拒绝（不覆盖，防误伤）"
            }
            ToolAction::Install => {
                "adb install 已构建的 debug APK（Release 包请用 CLI `rgpui android install --release`）"
            }
            ToolAction::Keystore => {
                "keytool 生成 PKCS12 并写 keystore.properties；自动口令会显示在日志区"
            }
        }
    }

    /// 默认真实配方：加载当前目录配置后调用对应内核（输出全部走 `out`）。
    fn recipe(self) -> TaskRecipe {
        Arc::new(move |out| match self {
            ToolAction::Sync => {
                let (cfg, _) = crate::config::load(Path::new("."))?;
                crate::android::sync(false, false, false, cfg.splash(), out)
            }
            ToolAction::Init => {
                let (cfg, _) = crate::config::load(Path::new("."))?;
                crate::android::init(&cfg, false, cfg.splash(), false, out)
            }
            ToolAction::Install => crate::install::run(false, out),
            ToolAction::Keystore => {
                crate::keystore::run(crate::keystore::KeystoreOptions::with_defaults(), out)
            }
        })
    }
}

/// Android 工程维护屏状态。
pub(super) struct AndroidToolsScreen {
    title: String,
    /// 当前选中的动作下标（`ToolAction::ALL`）。
    selected: usize,
    /// 最近一次运行的动作（`r` 重跑它，而不是当前高亮项）。
    last: Option<ToolAction>,
    /// 当前 / 最近一次运行的任务；首次运行前为 `None`。
    task: Option<TaskScreen>,
    /// 与首页共用：任务运行中禁止开启新的构建 / 热更新会话。
    busy: Arc<AtomicBool>,
    /// 尚未起任务时的本地提示（如未运行过就按 `r`）。
    notice: Option<String>,
    builder: RecipeBuilder,
}

impl AndroidToolsScreen {
    /// 进入面板：默认选中第一个动作（`sync`），尚未运行任何任务。
    pub(super) fn new(dir: &str) -> Self {
        Self::with_builder(dir, Arc::new(ToolAction::recipe))
    }

    /// 用指定配方生成器构造（测试注入替身任务用）。
    fn with_builder(dir: &str, builder: RecipeBuilder) -> Self {
        Self {
            title: format!("{TITLE} · {dir}"),
            selected: 0,
            last: None,
            task: None,
            busy: Arc::new(AtomicBool::new(false)),
            notice: None,
            builder,
        }
    }

    /// 面板标题（`Android 工程维护 · 目录`）。
    pub(super) fn title(&self) -> &str {
        &self.title
    }

    /// 当前选中的动作。
    pub(super) fn selected_action(&self) -> ToolAction {
        ToolAction::ALL[self.selected]
    }

    /// 当前任务是否仍在运行。
    pub(super) fn running(&self) -> bool {
        self.task.as_ref().is_some_and(TaskScreen::running)
    }

    /// 当前 / 最近一次运行的任务（渲染日志与状态用）。
    pub(super) fn task(&self) -> Option<&TaskScreen> {
        self.task.as_ref()
    }

    /// 与首页共用的运行标记句柄（进入面板时交给控制台记录）。
    pub(super) fn busy(&self) -> Arc<AtomicBool> {
        self.busy.clone()
    }

    /// 尚未起任务时的本地提示（运行后清空）。
    pub(super) fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// 选中指定下标的动作（点击动作行用；下标越界回绕，清掉旧提示）。
    pub(super) fn select(&mut self, index: usize) {
        self.selected = index % ToolAction::ALL.len();
        self.notice = None;
    }

    /// 选择下一个动作（循环，运行中也可预先切换）。
    pub(super) fn select_next(&mut self) {
        self.selected = (self.selected + 1) % ToolAction::ALL.len();
        self.notice = None;
    }

    /// 选择上一个动作（循环）。
    pub(super) fn select_prev(&mut self) {
        self.selected = (self.selected + ToolAction::ALL.len() - 1) % ToolAction::ALL.len();
        self.notice = None;
    }

    /// 运行当前选中的动作：替换旧任务与日志；运行中返回 `false` 并写提示。
    pub(super) fn run_selected(&mut self) -> bool {
        if self.running() {
            if let Some(task) = &mut self.task {
                task.push_notice(
                    LogLevel::Warn,
                    "任务运行中：完成后再运行或切换动作（Enter）",
                );
            }
            return false;
        }
        let action = self.selected_action();
        self.start_action(action);
        true
    }

    /// 重跑最近一次动作（清空旧日志）；运行中或尚未运行过返回 `false`。
    pub(super) fn rerun(&mut self) -> bool {
        if self.running() {
            if let Some(task) = &mut self.task {
                task.push_notice(LogLevel::Warn, "任务运行中：完成后再重跑（r）");
            }
            return false;
        }
        let Some(action) = self.last else {
            self.notice = Some("尚未运行过动作：用 ↑↓ 选择后按 Enter 运行".into());
            return false;
        };
        self.start_action(action);
        true
    }

    /// 用 `builder` 生成配方并启动新任务（清空旧日志与本地提示）。
    fn start_action(&mut self, action: ToolAction) {
        self.last = Some(action);
        self.notice = None;
        let recipe = (self.builder)(action);
        let title = format!("{} · {}", self.title, action.label());
        self.task = Some(TaskScreen::start(title, recipe, self.busy.clone()));
    }

    /// 排空后台事件；有变化返回 `true`。
    pub(super) fn drain(&mut self) -> bool {
        self.task.as_mut().is_some_and(TaskScreen::drain)
    }

    /// 向上（正数）/ 向下（负数）滚动日志。
    pub(super) fn scroll_by(&mut self, delta: isize) {
        if let Some(task) = &mut self.task {
            task.scroll_by(delta);
        }
    }

    /// 回到日志顶部。
    pub(super) fn scroll_to_top(&mut self) {
        if let Some(task) = &mut self.task {
            task.scroll_to_top();
        }
    }

    /// 回到底部（跟随最新）。
    pub(super) fn scroll_to_bottom(&mut self) {
        if let Some(task) = &mut self.task {
            task.scroll_to_bottom();
        }
    }

    /// 当前任务状态；未运行时返回 `None`（渲染状态徽标用）。
    pub(super) fn task_state(&self) -> Option<&TaskState> {
        self.task.as_ref().map(TaskScreen::state)
    }
}

#[cfg(test)]
mod tests {
    use super::{AndroidToolsScreen, RecipeBuilder, TITLE, ToolAction};
    use crate::output::LogLevel;
    use crate::tui::task::TaskState;
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};

    /// 四个动作的命令短名、标题与说明都必须非空且互不重复。
    #[test]
    fn actions_have_distinct_metadata() {
        assert_eq!(ToolAction::ALL.len(), 4);
        let mut shorts = Vec::new();
        let mut labels = Vec::new();
        let mut descs = Vec::new();
        for action in ToolAction::ALL {
            assert!(!action.short().is_empty());
            assert!(!action.label().is_empty());
            assert!(!action.description().is_empty());
            shorts.push(action.short());
            labels.push(action.label());
            descs.push(action.description());
        }
        for list in [&mut shorts, &mut labels, &mut descs] {
            list.sort_unstable();
            list.dedup();
            assert_eq!(list.len(), ToolAction::ALL.len(), "动作元数据不应重复");
        }
    }

    /// 初始选中第一个动作；上下选择循环回绕并清掉旧提示。
    #[test]
    fn selection_wraps_and_clears_notice() {
        let mut screen = AndroidToolsScreen::new("demo");
        assert_eq!(screen.title(), format!("{TITLE} · demo"));
        assert_eq!(screen.selected_action(), ToolAction::Sync);
        assert!(!screen.running());
        assert!(screen.task().is_none());
        screen.select_prev();
        assert_eq!(screen.selected_action(), ToolAction::Keystore);
        screen.select_next();
        assert_eq!(screen.selected_action(), ToolAction::Sync);
        screen.select_next();
        assert_eq!(screen.selected_action(), ToolAction::Init);
    }

    /// 未运行过按重跑只给本地提示、不创建任务；选择动作后提示清空。
    #[test]
    fn rerun_before_first_run_sets_notice() {
        let mut screen = AndroidToolsScreen::new("demo");
        assert!(!screen.rerun());
        assert!(screen.task().is_none());
        assert!(
            screen
                .notice()
                .is_some_and(|text| text.contains("尚未运行")),
            "应提示先运行：{:?}",
            screen.notice()
        );
        screen.select_next();
        assert!(screen.notice().is_none(), "切换动作应清空旧提示");
    }

    /// 运行选中动作会起任务并置 busy；运行中拒绝再次运行 / 重跑并写提示；
    /// 结束后 `r` 重跑的是「最近一次动作」而不是当前高亮项。
    #[test]
    fn run_rerun_and_busy_rejection() {
        let calls: Arc<Mutex<Vec<ToolAction>>> = Arc::new(Mutex::new(Vec::new()));
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let seen = calls.clone();
        let builder: RecipeBuilder = Arc::new(move |action| {
            let seen = seen.clone();
            let rx = release_rx.clone();
            Arc::new(move |out| {
                seen.lock().expect("锁").push(action);
                out.log("test", LogLevel::Info, &format!("run {}", action.short()));
                rx.lock()
                    .expect("锁")
                    .recv()
                    .map_err(|_| anyhow::anyhow!("已关闭"))?;
                Ok(())
            })
        });
        let mut screen = AndroidToolsScreen::with_builder("demo", builder);
        let busy = screen.busy();

        assert!(screen.run_selected(), "首次运行应成功启动");
        assert!(screen.running());
        assert!(busy.load(Ordering::SeqCst), "运行中应置 busy");
        assert_eq!(
            screen.task().map(|task| task.state().clone()),
            Some(TaskState::Running)
        );

        // 选中切到 init，但任务运行中：再次 Enter / r 都被拒绝并写入日志提示
        // （提示由界面线程同步追加；任务自身的日志随后经通道排空）。
        screen.select_next();
        assert_eq!(screen.selected_action(), ToolAction::Init);
        assert!(!screen.run_selected(), "运行中不应再次启动任务");
        assert!(!screen.rerun(), "运行中不应重跑");
        let logs: Vec<String> = screen
            .task()
            .expect("应有任务")
            .logs()
            .lines()
            .iter()
            .map(|line| line.text.to_string())
            .collect();
        assert!(
            logs.iter().any(|line| line.contains("运行中")),
            "被拒绝时应写入提示：{logs:?}"
        );

        // 放行第一次运行，任务结束并清 busy；此时日志区应有任务输出，
        // 调用记录里只有一次 sync（被拒绝的 Enter / r 没有执行）。
        release_tx.send(()).expect("放行");
        screen.task.as_mut().expect("应有任务").wait_until_done();
        assert_eq!(
            screen.task().map(|task| task.state().clone()),
            Some(TaskState::Succeeded)
        );
        assert!(!screen.running());
        assert!(!busy.load(Ordering::SeqCst), "结束后应清 busy");
        let logs: Vec<String> = screen
            .task()
            .expect("应有任务")
            .logs()
            .lines()
            .iter()
            .map(|line| line.text.to_string())
            .collect();
        assert!(
            logs.iter().any(|line| line.contains("run sync")),
            "{logs:?}"
        );
        assert_eq!(
            calls.lock().expect("锁").as_slice(),
            [ToolAction::Sync],
            "被拒绝的请求不应执行"
        );

        // 结束后 r 重跑最近一次动作（sync），而不是高亮的 init。
        assert!(screen.rerun());
        assert!(screen.running());
        assert!(screen.notice().is_none());
        release_tx.send(()).expect("放行重跑");
        screen.task.as_mut().expect("应有任务").wait_until_done();
        let logs: Vec<String> = screen
            .task()
            .expect("应有任务")
            .logs()
            .lines()
            .iter()
            .map(|line| line.text.to_string())
            .collect();
        assert_eq!(logs, ["run sync"], "重跑应清空旧日志再执行");
        assert_eq!(
            calls.lock().expect("锁").as_slice(),
            [ToolAction::Sync, ToolAction::Sync]
        );

        // 结束后 Enter 运行当前高亮项 init。
        assert!(!screen.running(), "等待结束后应不再是运行中");
        assert!(screen.run_selected());
        release_tx.send(()).expect("放行 init");
        screen.task.as_mut().expect("应有任务").wait_until_done();
        assert_eq!(
            calls.lock().expect("锁").as_slice(),
            [ToolAction::Sync, ToolAction::Sync, ToolAction::Init]
        );
    }
}
