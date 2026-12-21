//! 控制台界面：首页（项目总览 + 快捷动作）、Android / 桌面热更新面板、
//! doctor 检查面板与新建项目向导。
//!
//! 界面只做两件事：把内核事件画出来、把按键/鼠标转成指令。构建、补丁与状态机
//! 都在 [`crate::dev::android_serve::run_with`] / [`crate::dev::serve::run_with`] 里；
//! 工作线程通过事件通道上报，本模块用 60ms 的定时任务把通道里的 [`DevEvent`]
//! 排空后刷新画面。doctor 检查同样在后台线程跑，事件由 [`DoctorScreen`] 消费。

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use anyhow::Result;
use rgpui::prelude::FluentBuilder as _;
use rgpui::{
    AnyElement, App, AppContext as _, Context, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, ParentElement, Render, Rgba, ScrollDelta,
    ScrollWheelEvent, SharedString, Styled, Window, div, px,
};
use rgpui_tui::application;

use super::doctor::{DoctorScreen, RowKind};
use super::new_project::NewProjectScreen;
use super::theme::{
    LINE_H, accent_fg, amber_fg, bg_base, bright_fg, green_fg, header_bg, muted_fg, panel_bg,
    red_fg, selected_bg, text_fg,
};
use crate::dev::{DevCommand, android_serve, serve};
use crate::output::{ChannelOutput, DevEvent, LogLevel, Output, Stage};

/// 日志最多保留的行数，超出丢最旧的（长跑会话不至于无限涨内存）。
const MAX_LOG_LINES: usize = 4000;
/// 滚轮一格滚动的行数。
const WHEEL_STEP: usize = 3;
/// 事件排空定时器间隔。
const TICK_MS: u64 = 60;

/// 首页快捷动作（标题, 说明）。顺序即列表顺序，`home_activate` 按索引分派。
const HOME_ACTIONS: [(&str, &str); 5] = [
    (
        "Android 热更新开发",
        "构建并安装 debug APK → 启动应用 → 监看源码；面板里 r 立即热更新 / R 重启 / q 返回",
    ),
    (
        "桌面热更新开发（dev serve）",
        "胖构建 → 启动桌面应用 → 监看源码并打补丁；面板里 r 立即补丁 / R 重启应用 / q 返回",
    ),
    (
        "环境检查（doctor）",
        "后台检查所有平台工具链与设备，结果列表展示；r 重新检查 / q 返回",
    ),
    (
        "新建项目",
        "输入项目名，在当前目录生成 Cargo.toml + src + android/ 工程骨架",
    ),
    ("退出控制台", "回到 shell（q / Esc 同样退出）"),
];

/// 当前展示的屏幕。
enum Screen {
    /// 首页：项目信息 + 快捷动作。
    Home,
    /// 热更新面板（Android 或桌面，标题区分）。
    Dev(DevScreen),
    /// doctor 环境检查结果面板。
    Doctor(DoctorScreen),
    /// 新建项目向导（输入名称 → 后台创建 → 日志反馈）。
    NewProject(NewProjectScreen),
}

/// 启动控制台：创建 rgpui 应用并打开全屏根视图。
pub fn run() -> Result<()> {
    let app = application();
    app.run(|cx: &mut App| {
        if let Err(error) = cx.open_window(Default::default(), |window, cx| {
            let view = cx.new(Console::new);
            // 显式聚焦根视图：TUI 窗口不会自动把键盘事件送给根 `track_focus` 节点。
            let focus = view.read(cx).focus.clone();
            window.focus(&focus, cx);
            view
        }) {
            eprintln!("控制台窗口创建失败：{error:?}");
        }
    });
    Ok(())
}

/// 扣掉标题栏、底栏与内边距后列表区能放下的行数（渲染与分页共用）。
fn view_rows(window: &Window) -> usize {
    let viewport_h = window.viewport_size().height.as_f32();
    ((((viewport_h - 96.0).max(0.0)) / LINE_H).floor().max(1.0)) as usize
}

/// 首页展示的当前目录项目信息。
#[derive(Clone, Debug)]
struct ProjectInfo {
    /// 当前目录名（取不到时用 "."）。
    dir_name: String,
    /// 当前目录是否有 Cargo.toml（没有就不让进热更新面板）。
    has_project: bool,
    /// 配置加载结果的一句话说明。
    config_note: String,
}

/// 当前目录名（取不到时用 "."），面板标题与首页项目名共用。
fn current_dir_name() -> String {
    std::env::current_dir()
        .ok()
        .as_deref()
        .and_then(|path| path.file_name())
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| ".".to_string())
}

/// 读取当前目录的项目概况（首页用；读不到也不报错，只体现在说明里）。
fn load_project_info() -> ProjectInfo {
    let dir_name = current_dir_name();
    let has_project = Path::new("Cargo.toml").is_file();
    let config_note = match crate::config::load(Path::new(".")) {
        Ok((cfg, _)) => format!(
            "rgpui.toml 已加载 · rgpui {} · Android 默认 ABI {}",
            cfg.version(),
            cfg.primary_abi()
        ),
        Err(_) if has_project => "找到 Cargo.toml（无 rgpui.toml，使用默认配置）".to_string(),
        Err(_) => "当前目录既没有 Cargo.toml 也没有 rgpui.toml".to_string(),
    };
    ProjectInfo {
        dir_name,
        has_project,
        config_note,
    }
}

/// 日志行来源：内核消息带级别，子进程输出（cargo/gradle）单列一类便于淡显。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LineKind {
    Level(LogLevel),
    Child,
}

/// 一条日志。
#[derive(Clone, Debug)]
struct LogLine {
    kind: LineKind,
    text: String,
}

/// 计算日志区当前应显示的行区间 `[start, end)`。
///
/// `back` 是距底部的行数（0 = 跟随最新）；上翻超过总行数时夹到顶部。
fn visible_range(total: usize, rows: usize, back: usize) -> (usize, usize) {
    let rows = rows.max(1);
    let back = back.min(total.saturating_sub(1));
    let end = total.saturating_sub(back);
    let start = end.saturating_sub(rows);
    (start, end)
}

/// 一个热更新开发会话（Android 或桌面）：事件通道 + 展示状态。
struct DevScreen {
    rx: Receiver<DevEvent>,
    cmd_tx: Sender<DevCommand>,
    logs: VecDeque<LogLine>,
    stage: Stage,
    connected: Option<String>,
    /// 距底部的行数；0 表示跟随最新。
    scroll_back: usize,
    /// 内核是否已结束（结束后 r/R 无效，只能返回）。
    ended: bool,
    /// 面板标题（「Android 热更新 · 目录」/「桌面热更新 · 目录」）。
    title: String,
}

impl DevScreen {
    /// 起工作线程跑内核，返回界面侧的会话句柄。
    ///
    /// `worker` 拿到事件输出与指令接收端：Android 与桌面两种内核套同一层界面
    /// （阶段条 + 日志区 + `r`/`R`/`q` 按钮），只是标题与内核入口不同。
    fn spawn(
        title: String,
        busy: Arc<AtomicBool>,
        worker: impl FnOnce(Arc<dyn Output>, Receiver<DevCommand>) -> Result<()> + Send + 'static,
    ) -> Self {
        let (ev_tx, ev_rx) = mpsc::channel();
        let (cmd_tx, cmd_rx) = mpsc::channel();
        busy.store(true, Ordering::SeqCst);
        let worker_busy = busy;
        let spawned = std::thread::Builder::new()
            .name("rgpui-dev-tui".into())
            .spawn(move || {
                let out: Arc<dyn Output> = Arc::new(ChannelOutput::new(ev_tx.clone()));
                let error = match worker(out, cmd_rx) {
                    Ok(()) => None,
                    Err(err) => Some(format!("{err:#}")),
                };
                let _ = ev_tx.send(DevEvent::Ended(error));
                worker_busy.store(false, Ordering::SeqCst);
            });
        if let Err(error) = spawned {
            // 线程都起不来时仍然返回一个可渲染的会话，让错误显示在日志区而不是 panic。
            let (cmd_tx, _cmd_rx) = mpsc::channel();
            let (_tx, rx) = mpsc::channel();
            let mut screen = Self {
                rx,
                cmd_tx,
                logs: VecDeque::new(),
                stage: Stage::Failed,
                connected: None,
                scroll_back: 0,
                ended: true,
                title,
            };
            screen.push_system(LogLevel::Error, &format!("无法启动内核线程：{error}"));
            return screen;
        }
        Self {
            rx: ev_rx,
            cmd_tx,
            logs: VecDeque::new(),
            stage: Stage::Preflight,
            connected: None,
            scroll_back: 0,
            ended: false,
            title,
        }
    }

    /// 起 Android 热更新会话（内核走 [`android_serve::run_with`]）。
    fn start_android(opts: android_serve::Options, busy: Arc<AtomicBool>) -> Self {
        let title = format!("Android 热更新 · {}", current_dir_name());
        Self::spawn(title, busy, move |out, cmd_rx| {
            android_serve::run_with(opts, &out, || cmd_rx.try_recv().ok())
        })
    }

    /// 起桌面热更新会话（内核走 [`serve::run_with`]）。
    fn start_desktop(opts: serve::Options, busy: Arc<AtomicBool>) -> Self {
        let title = format!("桌面热更新 · {}", current_dir_name());
        Self::spawn(title, busy, move |out, cmd_rx| {
            serve::run_with(opts, &out, || cmd_rx.try_recv().ok())
        })
    }

    /// 追加一条日志（多行文本按行拆开；超上限丢最旧）。
    fn push(&mut self, kind: LineKind, text: &str) {
        for line in text.split('\n') {
            if self.logs.len() >= MAX_LOG_LINES {
                self.logs.pop_front();
            }
            self.logs.push_back(LogLine {
                kind,
                text: line.trim_end_matches('\r').to_string(),
            });
        }
    }

    /// 追加一条内核提示（本地反馈，如「已请求重启」）。
    fn push_system(&mut self, level: LogLevel, text: &str) {
        self.push(LineKind::Level(level), text);
    }

    /// 消费一条内核事件。
    fn apply(&mut self, event: DevEvent) {
        match event {
            DevEvent::Log { level, text } => self.push(LineKind::Level(level), &text),
            DevEvent::Output(line) => self.push(LineKind::Child, &line),
            DevEvent::Stage(stage) => self.stage = stage,
            DevEvent::Connected(summary) => self.connected = Some(summary),
            DevEvent::Ended(error) => {
                self.ended = true;
                match error {
                    Some(error) => {
                        self.stage = Stage::Failed;
                        self.push_system(LogLevel::Error, &error);
                    }
                    None => {
                        if self.stage != Stage::Failed {
                            self.stage = Stage::Stopped;
                        }
                    }
                }
            }
        }
    }

    /// 排空事件通道；有事件返回 `true`。
    fn drain(&mut self) -> bool {
        let mut changed = false;
        while let Ok(event) = self.rx.try_recv() {
            self.apply(event);
            changed = true;
        }
        changed
    }

    /// 向上（正数）/ 向下（负数）滚动日志行，最大不超过已有行数。
    fn scroll_by(&mut self, delta: isize) {
        let max = self.logs.len().saturating_sub(1);
        let next = self.scroll_back as isize + delta;
        self.scroll_back = next.clamp(0, max as isize) as usize;
    }

    /// 回到顶部 / 回到底部（跟随最新）。
    fn scroll_to_top(&mut self) {
        self.scroll_back = self.logs.len().saturating_sub(1);
    }

    fn scroll_to_bottom(&mut self) {
        self.scroll_back = 0;
    }
}

/// 控制台根视图。
struct Console {
    focus: FocusHandle,
    project: ProjectInfo,
    home_selected: usize,
    home_note: Option<String>,
    screen: Screen,
    /// 上一会话的工作线程是否仍在收尾（避免同时跑两个内核抢设备/状态目录）。
    last_busy: Option<Arc<AtomicBool>>,
}

impl Console {
    fn new(cx: &mut Context<Self>) -> Self {
        // 定时排空事件通道：有事件才 notify，静止时不做无谓重绘。
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(TICK_MS))
                    .await;
                let alive = this.update(cx, |console, cx| console.tick(cx));
                if alive.is_err() {
                    return;
                }
            }
        })
        .detach();
        // 自动化验收钩子：设置 RGPUI_TUI_AUTO_QUIT_MS 后定时退出（与 rgpui-tui 示例一致）。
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
        let mut console = Self {
            focus: cx.focus_handle(),
            project: load_project_info(),
            home_selected: 0,
            home_note: None,
            screen: Screen::Home,
            last_busy: None,
        };
        // 自动化验收钩子：`RGPUI_TUI_AUTO_DEV=1` / `RGPUI_TUI_AUTO_DOCTOR=1` 启动即进入
        // 对应面板（配合 AUTO_QUIT / ALLOW_NON_TTY 在无交互环境里验证面板渲染）。
        if std::env::var_os("RGPUI_TUI_AUTO_DEV").is_some() {
            console.try_start_dev(cx);
        } else if std::env::var_os("RGPUI_TUI_AUTO_DOCTOR").is_some() {
            console.try_start_doctor(cx);
        } else if let Ok(name) = std::env::var("RGPUI_TUI_AUTO_NEW") {
            console.try_start_new(cx);
            if let Screen::NewProject(screen) = &mut console.screen
                && let Err(message) = screen.start(name.trim())
            {
                screen.set_notice(message);
            }
        }
        console
    }

    /// 把当前屏幕通道里的事件全部应用到界面状态。
    fn tick(&mut self, cx: &mut Context<Self>) {
        let changed = match &mut self.screen {
            Screen::Dev(dev) => dev.drain(),
            Screen::Doctor(doc) => doc.drain(),
            Screen::NewProject(form) => form.drain(),
            Screen::Home => false,
        };
        if changed {
            cx.notify();
        }
    }

    /// 键盘输入：首页、热更新面板与 doctor 面板各有一套按键。
    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if matches!(self.screen, Screen::Home) {
            self.home_key(key, cx);
        } else if matches!(self.screen, Screen::Dev(_)) {
            self.dev_key(key, window, cx);
        } else if matches!(self.screen, Screen::Doctor(_)) {
            self.doctor_key(key, window, cx);
        } else {
            self.new_key(event, cx);
        }
    }

    /// 滚轮：面板里滚内容，首页忽略。
    fn on_scroll(&mut self, event: &ScrollWheelEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ScrollDelta::Lines(delta) = event.delta else {
            return;
        };
        if delta.y.abs() < 0.1 {
            return;
        }
        // rgpui 约定向下为正：滚轮向下 = 看更新的行 = back 减小。
        let dir = if delta.y > 0.0 { -1 } else { 1 };
        match &mut self.screen {
            Screen::Dev(dev) => {
                dev.scroll_by(dir * WHEEL_STEP as isize);
                cx.notify();
            }
            Screen::Doctor(doc) => {
                doc.scroll_by(dir * WHEEL_STEP as isize, view_rows(window));
                cx.notify();
            }
            Screen::NewProject(_) | Screen::Home => {}
        }
    }

    fn home_key(&mut self, key: &str, cx: &mut Context<Self>) {
        let len = HOME_ACTIONS.len();
        match key {
            "j" | "down" => {
                self.home_selected = (self.home_selected + 1) % len;
                self.home_note = None;
                cx.notify();
            }
            "k" | "up" => {
                self.home_selected = (self.home_selected + len - 1) % len;
                self.home_note = None;
                cx.notify();
            }
            "enter" | "l" | "space" => self.home_activate(cx),
            "q" | "escape" => cx.quit(),
            _ => {}
        }
    }

    fn home_activate(&mut self, cx: &mut Context<Self>) {
        match self.home_selected {
            0 => self.try_start_dev(cx),
            1 => self.try_start_desktop(cx),
            2 => self.try_start_doctor(cx),
            3 => self.try_start_new(cx),
            4 => cx.quit(),
            _ => {}
        }
    }

    /// 开发面板公共入口检查：上一会话收尾中 / 当前目录没有项目。
    ///
    /// 返回 `false` 表示已写入首页提示、不应进入面板。
    fn can_start_dev(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(busy) = &self.last_busy
            && busy.load(Ordering::SeqCst)
        {
            self.home_note = Some("上一会话正在收尾（构建/安装可能需要几秒），稍候再试".into());
            cx.notify();
            return false;
        }
        if !self.project.has_project {
            self.home_note = Some(
                "当前目录没有 Cargo.toml：切到 rgpui 项目根目录，或用 `rgpui new <name>` 新建"
                    .into(),
            );
            cx.notify();
            return false;
        }
        true
    }

    /// 进入 Android 热更新面板：先检查项目与上一会话是否已收尾。
    fn try_start_dev(&mut self, cx: &mut Context<Self>) {
        if !self.can_start_dev(cx) {
            return;
        }
        let cfg = match crate::config::load(Path::new(".")) {
            Ok((cfg, _)) => cfg,
            Err(error) => {
                self.home_note = Some(format!("读取配置失败：{error:#}"));
                cx.notify();
                return;
            }
        };
        let busy = Arc::new(AtomicBool::new(false));
        let dev = DevScreen::start_android(android_serve::Options::from_config(&cfg), busy.clone());
        self.last_busy = Some(busy);
        self.screen = Screen::Dev(dev);
        self.home_note = None;
        cx.notify();
    }

    /// 进入桌面热更新面板（`dev serve` 内核）。
    ///
    /// 补丁链路目前只在 Windows（MSVC 垫片 + thin 补丁）与 Linux（ELF .so 补丁）
    /// 上实现，其它桌面平台给出提示而不是让内核必然失败。
    fn try_start_desktop(&mut self, cx: &mut Context<Self>) {
        if !cfg!(any(target_os = "windows", target_os = "linux")) {
            self.home_note = Some(
                "桌面热更新面板当前仅支持 Windows / Linux；其它平台请用 `rgpui dev serve`".into(),
            );
            cx.notify();
            return;
        }
        if !self.can_start_dev(cx) {
            return;
        }
        let busy = Arc::new(AtomicBool::new(false));
        let dev = DevScreen::start_desktop(serve::Options::default(), busy.clone());
        self.last_busy = Some(busy);
        self.screen = Screen::Dev(dev);
        self.home_note = None;
        cx.notify();
    }

    /// 进入 doctor 检查面板：后台线程跑全平台检查，不依赖当前目录有没有项目。
    fn try_start_doctor(&mut self, cx: &mut Context<Self>) {
        self.screen = Screen::Doctor(DoctorScreen::start());
        self.home_note = None;
        cx.notify();
    }

    /// 进入新建项目向导（先停在输入态）。
    fn try_start_new(&mut self, cx: &mut Context<Self>) {
        self.screen = Screen::NewProject(NewProjectScreen::new());
        self.home_note = None;
        cx.notify();
    }

    /// 新建项目向导按键：输入态收字符/退格/Enter/Esc；创建中忽略；结束后 Enter/q/Esc 返回。
    fn new_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let (editing, ended) = match &self.screen {
            Screen::NewProject(screen) => (
                screen.is_editing(),
                !screen.is_editing() && !screen.running(),
            ),
            _ => return,
        };
        if ended {
            if matches!(key, "enter" | "q" | "escape") {
                self.new_leave(cx);
            }
            return;
        }
        if !editing {
            // 后台创建中：忽略按键，避免误触离开导致以为被取消。
            return;
        }
        match key {
            "escape" => self.new_leave(cx),
            "enter" => {
                let name = match &self.screen {
                    Screen::NewProject(screen) => screen.input().trim().to_string(),
                    _ => String::new(),
                };
                let outcome = match &mut self.screen {
                    Screen::NewProject(screen) => screen.start(&name),
                    _ => Ok(()),
                };
                if let Err(message) = outcome
                    && let Screen::NewProject(screen) = &mut self.screen
                {
                    screen.set_notice(message);
                }
                cx.notify();
            }
            "backspace" => {
                if let Screen::NewProject(screen) = &mut self.screen {
                    screen.backspace();
                }
                cx.notify();
            }
            _ => {
                // 项目名只收 ASCII 字母/数字/-/_（大写自动转小写），其余按键忽略。
                let mut chars = key.chars();
                if let (Some(ch), None) = (chars.next(), chars.next())
                    && (ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
                {
                    if let Screen::NewProject(screen) = &mut self.screen {
                        screen.push_char(ch.to_ascii_lowercase());
                    }
                    cx.notify();
                }
            }
        }
    }

    /// 离开新建项目向导回到首页；创建中不允许离开；成功后把项目名带到首页提示。
    fn new_leave(&mut self, cx: &mut Context<Self>) {
        let created = match &self.screen {
            Screen::NewProject(screen) => {
                if screen.running() {
                    return;
                }
                screen.created().map(str::to_string)
            }
            _ => return,
        };
        self.screen = Screen::Home;
        if let Some(name) = created {
            self.home_note = Some(format!(
                "已创建项目 {name}：cd {name} 后运行 rgpui 进入新项目"
            ));
        }
        cx.notify();
    }

    fn dev_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let rows = view_rows(window);
        match key {
            "r" => self.dev_reload(cx),
            "R" => self.dev_restart(cx),
            "q" | "escape" => self.dev_leave(cx),
            "up" | "k" => self.dev_scroll(1, cx),
            "down" | "j" => self.dev_scroll(-1, cx),
            "pageup" => self.dev_scroll(rows.saturating_sub(1).max(1) as isize, cx),
            "pagedown" => self.dev_scroll(-(rows.saturating_sub(1).max(1) as isize), cx),
            "g" | "home" => {
                if let Screen::Dev(dev) = &mut self.screen {
                    dev.scroll_to_top();
                }
                cx.notify();
            }
            "G" | "end" => {
                if let Screen::Dev(dev) = &mut self.screen {
                    dev.scroll_to_bottom();
                }
                cx.notify();
            }
            _ => {}
        }
    }

    /// 热更新面板滚动若干行（正数向上翻旧日志）。
    fn dev_scroll(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Screen::Dev(dev) = &mut self.screen {
            dev.scroll_by(delta);
        }
        cx.notify();
    }

    /// 面板里 `r`：发重编译并下发补丁指令。
    fn dev_reload(&mut self, cx: &mut Context<Self>) {
        if let Screen::Dev(dev) = &mut self.screen {
            if dev.ended {
                dev.push_system(LogLevel::Warn, "会话已结束：按 q 返回首页后重新进入");
            } else if dev.cmd_tx.send(DevCommand::Reload).is_ok() {
                dev.push_system(LogLevel::Info, "→ 已请求：立即重编译并热更新（r）");
                dev.scroll_to_bottom();
            }
        }
        cx.notify();
    }

    /// 面板里 `R`：重启应用。
    fn dev_restart(&mut self, cx: &mut Context<Self>) {
        if let Screen::Dev(dev) = &mut self.screen {
            if dev.ended {
                dev.push_system(LogLevel::Warn, "会话已结束：按 q 返回首页后重新进入");
            } else if dev.cmd_tx.send(DevCommand::Restart).is_ok() {
                dev.push_system(LogLevel::Info, "→ 已请求：重启应用（R）");
                dev.scroll_to_bottom();
            }
        }
        cx.notify();
    }

    /// 面板里 `q` / Esc：结束会话并返回首页。
    fn dev_leave(&mut self, cx: &mut Context<Self>) {
        if matches!(self.screen, Screen::Dev(_)) {
            if let Screen::Dev(dev) = std::mem::replace(&mut self.screen, Screen::Home) {
                let _ = dev.cmd_tx.send(DevCommand::Quit);
            }
            self.home_note = Some("已返回首页；上一会话正在停止（需要重进请稍候）".into());
            cx.notify();
        }
    }

    /// doctor 面板按键：滚动、`r` 重跑、`q` 返回。
    fn doctor_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let rows = view_rows(window);
        match key {
            "r" => self.try_start_doctor(cx),
            "q" | "escape" => self.doctor_leave(cx),
            "up" | "k" => self.doctor_scroll(-1, rows, cx),
            "down" | "j" => self.doctor_scroll(1, rows, cx),
            "pageup" => self.doctor_scroll(-(rows.saturating_sub(1).max(1) as isize), rows, cx),
            "pagedown" => self.doctor_scroll(rows.saturating_sub(1).max(1) as isize, rows, cx),
            "g" | "home" => {
                if let Screen::Doctor(doc) = &mut self.screen {
                    doc.scroll_to_top();
                }
                cx.notify();
            }
            "G" | "end" => {
                if let Screen::Doctor(doc) = &mut self.screen {
                    doc.scroll_to_bottom(rows);
                }
                cx.notify();
            }
            _ => {}
        }
    }

    /// doctor 面板滚动若干行。
    fn doctor_scroll(&mut self, delta: isize, rows: usize, cx: &mut Context<Self>) {
        if let Screen::Doctor(doc) = &mut self.screen {
            doc.scroll_by(delta, rows);
        }
        cx.notify();
    }

    /// doctor 面板 `q` / Esc：丢弃结果回到首页（后台线程发送失败会自行退出）。
    fn doctor_leave(&mut self, cx: &mut Context<Self>) {
        if matches!(self.screen, Screen::Doctor(_)) {
            self.screen = Screen::Home;
            self.home_note = None;
            cx.notify();
        }
    }

    /// 首页视图。
    fn render_home(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.home_selected;
        let rows: Vec<AnyElement> = HOME_ACTIONS
            .iter()
            .enumerate()
            .map(|(index, (title, desc))| {
                let active = index == selected;
                let bg = if active { selected_bg() } else { panel_bg() };
                let title_fg = if active { bright_fg() } else { text_fg() };
                let desc_fg = if active { bright_fg() } else { muted_fg() };
                let marker = if active { "▸ " } else { "  " };
                div()
                    .w_full()
                    .h(px(48.0))
                    .bg(bg)
                    .px(px(12.0))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(2.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.home_selected = index;
                            this.home_activate(cx);
                        }),
                    )
                    .child(
                        div()
                            .text_base()
                            .font_weight(if active {
                                FontWeight::BOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(title_fg)
                            .child(SharedString::from(format!("{marker}{title}"))),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(desc_fg)
                            .child(SharedString::from(*desc)),
                    )
                    .into_any_element()
            })
            .collect();

        let note = self.home_note.clone();
        let busy_hint = self
            .last_busy
            .as_ref()
            .filter(|busy| busy.load(Ordering::SeqCst))
            .map(|_| "后台会话收尾中…");

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(34.0))
                    .w_full()
                    .bg(header_bg())
                    .px(px(12.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::BOLD)
                            .text_color(bright_fg())
                            .child(SharedString::from("rgpui 控制台")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(bright_fg())
                            .child(SharedString::from(format!(
                                "v{} · 无参数即控制台，带参数走 CLI",
                                env!("CARGO_PKG_VERSION")
                            ))),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .p(px(12.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .w_full()
                            .bg(panel_bg())
                            .px(px(12.0))
                            .py(px(8.0))
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(text_fg())
                                    .child(SharedString::from(format!(
                                        "项目：{}",
                                        self.project.dir_name
                                    ))),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted_fg())
                                    .child(SharedString::from(self.project.config_note.clone())),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted_fg())
                            .child(SharedString::from("快捷动作")),
                    )
                    .children(rows),
            )
            .child(
                div()
                    .w_full()
                    .bg(panel_bg())
                    .px(px(12.0))
                    .py(px(6.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .when(note.is_some() || busy_hint.is_some(), |el| {
                        let msg = note
                            .clone()
                            .or_else(|| busy_hint.map(str::to_string))
                            .unwrap_or_default();
                        el.child(
                            div()
                                .text_xs()
                                .text_color(amber_fg())
                                .child(SharedString::from(msg)),
                        )
                    })
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted_fg())
                            .child(SharedString::from(
                                "↑↓ / j k 选择 · Enter 执行 · 鼠标点击 · q 退出",
                            )),
                    ),
            )
            .into_any_element()
    }

    /// 热更新面板视图。
    fn render_dev(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let rows = view_rows(window);
        let Screen::Dev(dev) = &self.screen else {
            return div().size_full().into_any_element();
        };
        let total = dev.logs.len();
        let (start, end) = visible_range(total, rows, dev.scroll_back);
        let log_rows: Vec<AnyElement> = dev
            .logs
            .iter()
            .skip(start)
            .take(end.saturating_sub(start))
            .map(log_row)
            .collect();
        let stage = dev.stage;
        let connected = dev.connected.clone();
        let ended = dev.ended;
        let back = dev.scroll_back.min(total.saturating_sub(1));
        let title = dev.title.clone();

        let stage_text = stage.label();

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(30.0))
                    .w_full()
                    .bg(header_bg())
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::BOLD)
                            .text_color(bright_fg())
                            .child(SharedString::from(title)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .when(back > 0, |el| {
                                el.child(div().text_xs().text_color(amber_fg()).child(
                                    SharedString::from(format!("上翻 {back} 行（G 回到底部）")),
                                ))
                            })
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(stage_color(stage))
                                    .child(SharedString::from(format!("● {}", stage_text))),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .px(px(10.0))
                    .py(px(4.0))
                    .flex()
                    .flex_col()
                    .when(log_rows.is_empty(), |el| {
                        el.child(
                            div()
                                .text_sm()
                                .text_color(muted_fg())
                                .child(SharedString::from("等待内核事件……")),
                        )
                    })
                    .children(log_rows),
            )
            .child(
                div()
                    .h(px(30.0))
                    .w_full()
                    .bg(panel_bg())
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(if connected.is_some() {
                                        green_fg()
                                    } else {
                                        muted_fg()
                                    })
                                    .child(SharedString::from(match &connected {
                                        Some(summary) => format!("● {summary}"),
                                        None => "○ 未连接".to_string(),
                                    })),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(if ended { amber_fg() } else { muted_fg() })
                                    .child(SharedString::from(if ended {
                                        "会话已结束 · 按 q 返回首页"
                                    } else {
                                        "↑↓ 滚日志 · g/G 首尾 · r 热更新 · R 重启 · q 返回"
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .h(px(24.0))
                                    .px(px(8.0))
                                    .bg(selected_bg())
                                    .flex()
                                    .items_center()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| this.dev_reload(cx)),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(bright_fg())
                                            .child(SharedString::from("r 热更新")),
                                    ),
                            )
                            .child(
                                div()
                                    .h(px(24.0))
                                    .px(px(8.0))
                                    .bg(panel_bg())
                                    .flex()
                                    .items_center()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| this.dev_restart(cx)),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(text_fg())
                                            .child(SharedString::from("R 重启")),
                                    ),
                            )
                            .child(
                                div()
                                    .h(px(24.0))
                                    .px(px(8.0))
                                    .bg(panel_bg())
                                    .flex()
                                    .items_center()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| this.dev_leave(cx)),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(amber_fg())
                                            .child(SharedString::from("q 返回")),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// doctor 检查面板视图：状态条 + 可滚动结果列表 + 底部按钮。
    fn render_doctor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let rows_per_page = view_rows(window);
        let (slice, summary, running, aborted, total, top) = {
            let Screen::Doctor(doc) = &mut self.screen else {
                return div().size_full().into_any_element();
            };
            // 数据还在追加时视口顶部可能越界：夹回合法范围再取切片。
            doc.scroll_to(doc.scroll_top(), rows_per_page);
            let all = doc.rows();
            let total = all.len();
            let top = doc.scroll_top();
            let end = (top + rows_per_page).min(total);
            let slice: Vec<(RowKind, String)> = all
                .into_iter()
                .skip(top)
                .take(end.saturating_sub(top))
                .map(|row| (row.kind, row.text))
                .collect();
            (
                slice,
                doc.summary(),
                doc.running(),
                doc.aborted(),
                total,
                top,
            )
        };
        let (total_checks, failed) = summary;
        let (status_text, status_color) = if running {
            ("● 检查中…".to_string(), accent_fg())
        } else if aborted {
            ("● 检查中断".to_string(), amber_fg())
        } else if failed == 0 {
            (format!("● 全部通过（{total_checks} 项）"), green_fg())
        } else {
            (format!("● {failed}/{total_checks} 项未通过"), red_fg())
        };
        let hidden_below = total.saturating_sub(top + rows_per_page);
        let row_els: Vec<AnyElement> = slice.into_iter().map(doctor_row).collect();

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(30.0))
                    .w_full()
                    .bg(header_bg())
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::BOLD)
                            .text_color(bright_fg())
                            .child(SharedString::from("环境检查 · doctor")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .when(hidden_below > 0, |el| {
                                el.child(div().text_xs().text_color(amber_fg()).child(
                                    SharedString::from(format!(
                                        "下方还有 {hidden_below} 行（G 到底）"
                                    )),
                                ))
                            })
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(status_color)
                                    .child(SharedString::from(status_text)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .px(px(10.0))
                    .py(px(4.0))
                    .flex()
                    .flex_col()
                    .children(row_els),
            )
            .child(
                div()
                    .h(px(30.0))
                    .w_full()
                    .bg(panel_bg())
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted_fg())
                            .child(SharedString::from(
                                "↑↓ / j k 滚动 · PgUp PgDn 翻页 · g/G 首尾 · 滚轮",
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .h(px(24.0))
                                    .px(px(8.0))
                                    .bg(selected_bg())
                                    .flex()
                                    .items_center()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| this.try_start_doctor(cx)),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(bright_fg())
                                            .child(SharedString::from("r 重新检查")),
                                    ),
                            )
                            .child(
                                div()
                                    .h(px(24.0))
                                    .px(px(8.0))
                                    .bg(panel_bg())
                                    .flex()
                                    .items_center()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| this.doctor_leave(cx)),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(amber_fg())
                                            .child(SharedString::from("q 返回")),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// 新建项目向导视图：项目名输入框 + 后台创建日志 + 底部提示/按钮。
    fn render_new_project(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let rows = view_rows(window);
        let (editing, running, succeeded, input, notice, created, log_lines) = {
            let Screen::NewProject(screen) = &self.screen else {
                return div().size_full().into_any_element();
            };
            // 日志区最多留出 rows - 6 行（输入框/标题/提示各占若干行），优先显示最新日志。
            let keep = rows.saturating_sub(6).max(3);
            let lines: Vec<(LogLevel, String)> = screen
                .logs()
                .iter()
                .rev()
                .take(keep)
                .rev()
                .map(|line| (line.level, line.text.clone()))
                .collect();
            (
                screen.is_editing(),
                screen.running(),
                screen.succeeded(),
                screen.input().to_string(),
                screen.notice().map(str::to_string),
                screen.created().map(str::to_string),
                lines,
            )
        };
        let log_els: Vec<AnyElement> = log_lines
            .into_iter()
            .map(|(level, text)| styled_log_row(LineKind::Level(level), &text))
            .collect();
        let (status_text, status_color) = if editing {
            ("● 输入项目名".to_string(), accent_fg())
        } else if running {
            ("● 创建中…".to_string(), accent_fg())
        } else if succeeded {
            ("● 已创建".to_string(), green_fg())
        } else {
            ("● 创建失败".to_string(), red_fg())
        };
        let input_display = if editing {
            format!("{input}▏")
        } else {
            input
        };
        let hint = if editing {
            "输入字母/数字/-/_（大写自动转小写） · Backspace 删除 · Enter 创建 · Esc 取消"
        } else if running {
            "正在生成项目骨架（Cargo.toml / src / android/）……"
        } else {
            "Enter / q / Esc 返回首页"
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(30.0))
                    .w_full()
                    .bg(header_bg())
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::BOLD)
                            .text_color(bright_fg())
                            .child(SharedString::from("新建项目 · rgpui new")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(status_color)
                            .child(SharedString::from(status_text)),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .px(px(12.0))
                    .py(px(10.0))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .w_full()
                            .bg(panel_bg())
                            .px(px(12.0))
                            .py(px(8.0))
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted_fg())
                                    .child(SharedString::from(
                                        "项目名（在当前目录下创建 <项目名>/）",
                                    )),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .bg(bg_base())
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .flex()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_base()
                                            .text_color(if editing {
                                                bright_fg()
                                            } else {
                                                text_fg()
                                            })
                                            .child(SharedString::from(input_display)),
                                    ),
                            )
                            .when(notice.is_some(), |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(amber_fg())
                                        .child(SharedString::from(notice.unwrap_or_default())),
                                )
                            }),
                    )
                    .when(!log_els.is_empty(), |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(muted_fg())
                                .child(SharedString::from("创建日志")),
                        )
                        .child(div().w_full().flex().flex_col().children(log_els))
                    })
                    .when(succeeded, |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(green_fg())
                                .child(SharedString::from(format!(
                                    "下一步：cd {} 后运行 rgpui（控制台）或 rgpui android dev",
                                    created.clone().unwrap_or_default()
                                ))),
                        )
                    }),
            )
            .child(
                div()
                    .h(px(30.0))
                    .w_full()
                    .bg(panel_bg())
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted_fg())
                            .child(SharedString::from(hint)),
                    )
                    .when(editing || !running, |el| {
                        let label = if editing { "Esc 取消" } else { "q 返回" };
                        let fg = if editing { amber_fg() } else { bright_fg() };
                        let bg = if editing { panel_bg() } else { selected_bg() };
                        el.child(
                            div()
                                .h(px(24.0))
                                .px(px(8.0))
                                .bg(bg)
                                .flex()
                                .items_center()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| this.new_leave(cx)),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(fg)
                                        .child(SharedString::from(label)),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }
}

impl Render for Console {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = if matches!(self.screen, Screen::Home) {
            self.render_home(cx)
        } else if matches!(self.screen, Screen::Dev(_)) {
            self.render_dev(window, cx)
        } else if matches!(self.screen, Screen::Doctor(_)) {
            self.render_doctor(window, cx)
        } else {
            self.render_new_project(window, cx)
        };
        div()
            .size_full()
            .bg(bg_base())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_scroll_wheel(cx.listener(Self::on_scroll))
            .child(body)
    }
}

/// 状态条颜色：完成/异常/进行中三档。
fn stage_color(stage: Stage) -> Rgba {
    match stage {
        Stage::Failed => red_fg(),
        Stage::NeedsRestart => amber_fg(),
        Stage::Watching => green_fg(),
        Stage::Stopped => muted_fg(),
        _ => accent_fg(),
    }
}

/// 把一条日志渲染成定高单行（超宽省略，不换行，保证滚动行数稳定）。
fn log_row(line: &LogLine) -> AnyElement {
    styled_log_row(line.kind, &line.text)
}

/// 按来源/级别渲染一条定高日志行（dev 面板与新建项目向导共用）。
fn styled_log_row(kind: LineKind, text: &str) -> AnyElement {
    let (glyph, color) = match kind {
        LineKind::Level(LogLevel::Info) => ("·", text_fg()),
        LineKind::Level(LogLevel::Ok) => ("✓", green_fg()),
        LineKind::Level(LogLevel::Warn) => ("!", amber_fg()),
        LineKind::Level(LogLevel::Error) => ("✗", red_fg()),
        LineKind::Child => (" ", muted_fg()),
    };
    div()
        .w_full()
        .h(px(LINE_H))
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            div()
                .w(px(10.0))
                .text_sm()
                .text_color(color)
                .child(SharedString::from(glyph)),
        )
        .child(
            div()
                .flex_1()
                .text_sm()
                .text_color(color)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(SharedString::from(text.to_string())),
        )
        .into_any_element()
}

/// 把一条 doctor 结果行渲染成定高单行（超宽省略，不换行，保证滚动行数稳定）。
fn doctor_row((kind, text): (RowKind, String)) -> AnyElement {
    let color = match kind {
        RowKind::Section => accent_fg(),
        RowKind::Pending => muted_fg(),
        RowKind::Ok => green_fg(),
        RowKind::Fail => red_fg(),
        RowKind::Detail => muted_fg(),
    };
    div()
        .w_full()
        .h(px(LINE_H))
        .flex()
        .items_center()
        .px(px(2.0))
        .child(
            div()
                .flex_1()
                .text_sm()
                .text_color(color)
                .when(kind == RowKind::Section, |el| {
                    el.font_weight(FontWeight::BOLD)
                })
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(SharedString::from(text)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{DevScreen, LineKind, LogLevel, Stage, mpsc, visible_range};
    use crate::output::DevEvent;

    /// 起一个不带真实内核的会话句柄（通道对端保留在结构体里）。
    fn dummy_screen() -> DevScreen {
        let (ev_tx, ev_rx) = mpsc::channel();
        let (cmd_tx, _cmd_rx) = mpsc::channel();
        // 保留事件发送端，防止通道提前断开。
        std::mem::forget(ev_tx);
        DevScreen {
            rx: ev_rx,
            cmd_tx,
            logs: std::collections::VecDeque::new(),
            stage: Stage::Preflight,
            connected: None,
            scroll_back: 0,
            ended: false,
            title: "测试面板".into(),
        }
    }

    /// 日志、阶段、连接与结束事件都要更新到界面状态；多行日志按行拆开。
    #[test]
    fn apply_events_updates_state() {
        let mut screen = dummy_screen();
        screen.apply(DevEvent::Log {
            level: LogLevel::Ok,
            text: "第一行\n第二行".into(),
        });
        assert_eq!(screen.logs.len(), 2);
        assert!(matches!(screen.logs[1].kind, LineKind::Level(LogLevel::Ok)));
        assert_eq!(screen.logs[1].text, "第二行");

        screen.apply(DevEvent::Output("Compiling foo".into()));
        assert!(matches!(screen.logs[2].kind, LineKind::Child));

        screen.apply(DevEvent::Stage(Stage::Watching));
        screen.apply(DevEvent::Connected("pid 7".into()));
        assert_eq!(screen.stage, Stage::Watching);
        assert_eq!(screen.connected.as_deref(), Some("pid 7"));

        screen.apply(DevEvent::Ended(Some("boom".into())));
        assert!(screen.ended);
        assert_eq!(screen.stage, Stage::Failed);
        assert_eq!(screen.logs.len(), 4);
        assert!(matches!(
            screen.logs[3].kind,
            LineKind::Level(LogLevel::Error)
        ));
    }

    /// `Ended(None)`（正常停止）不应把状态标成 Failed。
    #[test]
    fn normal_end_keeps_non_failed_stage() {
        let mut screen = dummy_screen();
        screen.apply(DevEvent::Stage(Stage::Watching));
        screen.apply(DevEvent::Ended(None));
        assert!(screen.ended);
        assert_eq!(screen.stage, Stage::Stopped);
        assert!(screen.logs.is_empty());
    }

    /// 滚动偏移夹在 `[0, 总行数 - 1]`，滚动窗口跟随底部、上翻露旧行。
    #[test]
    fn scroll_back_and_visible_range() {
        assert_eq!(visible_range(10, 4, 0), (6, 10));
        assert_eq!(visible_range(10, 4, 2), (4, 8));
        assert_eq!(visible_range(10, 4, 99), (0, 1));
        assert_eq!(visible_range(2, 4, 0), (0, 2));
        assert_eq!(visible_range(0, 4, 0), (0, 0));

        let mut screen = dummy_screen();
        for i in 0..5 {
            screen.apply(DevEvent::Log {
                level: LogLevel::Info,
                text: format!("line {i}"),
            });
        }
        screen.scroll_by(2);
        assert_eq!(screen.scroll_back, 2);
        screen.scroll_by(-10);
        assert_eq!(screen.scroll_back, 0);
        screen.scroll_to_top();
        assert_eq!(screen.scroll_back, 4);
        screen.scroll_by(10);
        assert_eq!(screen.scroll_back, 4);
        screen.scroll_to_bottom();
        assert_eq!(screen.scroll_back, 0);
    }

    /// 定时排空必须把通道里已到达的事件应用到状态并报告变化（静止时返回 false）。
    #[test]
    fn drain_applies_pending_events_once() {
        let (ev_tx, ev_rx) = mpsc::channel();
        let (cmd_tx, _cmd_rx) = mpsc::channel();
        let mut screen = DevScreen {
            rx: ev_rx,
            cmd_tx,
            logs: std::collections::VecDeque::new(),
            stage: Stage::Preflight,
            connected: None,
            scroll_back: 0,
            ended: false,
            title: "测试面板".into(),
        };
        assert!(!screen.drain(), "没有事件时不应报告变化");
        ev_tx
            .send(DevEvent::Stage(Stage::Watching))
            .expect("发阶段");
        ev_tx
            .send(DevEvent::Log {
                level: LogLevel::Ok,
                text: "done".into(),
            })
            .expect("发日志");
        assert!(screen.drain());
        assert_eq!(screen.stage, Stage::Watching);
        assert_eq!(screen.logs.len(), 1);
        assert!(!screen.drain(), "事件只消费一次");
    }

    /// 通用会话层：内核闭包的事件经通道进日志区，界面发出的指令能送达内核，
    /// 闭包正常返回后会话以 Ended(None) 收尾（桌面与 Android 面板共用这条链路）。
    #[test]
    fn spawn_worker_pipes_events_and_commands() {
        use super::DevCommand;
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;

        let (done_tx, done_rx) = mpsc::channel();
        let busy = Arc::new(AtomicBool::new(false));
        let mut screen = DevScreen::spawn("测试会话".into(), busy, move |out, cmd_rx| {
            out.stage(Stage::Watching);
            out.log("test", LogLevel::Ok, "已接上");
            let command = cmd_rx.recv().expect("应收到界面指令");
            let _ = done_tx.send(command);
            Ok(())
        });
        assert_eq!(screen.title, "测试会话");
        screen.cmd_tx.send(DevCommand::Quit).expect("发送退出指令");
        assert_eq!(
            done_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("内核闭包应收到指令"),
            DevCommand::Quit
        );
        // 直接阻塞等事件通道，不靠 sleep 轮询：日志、阶段与 Ended 都应按序到达。
        loop {
            let event = screen
                .rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("会话应发结束事件");
            screen.apply(event);
            if screen.ended {
                break;
            }
        }
        assert_eq!(screen.stage, Stage::Stopped);
        assert!(
            screen.logs.iter().any(|line| line.text == "已接上"),
            "内核日志应进入日志区：{:?}",
            screen.logs
        );
    }
}
