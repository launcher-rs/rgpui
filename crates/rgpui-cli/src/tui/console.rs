//! 控制台界面：首页（项目总览 + 快捷动作）与 Android 热更新面板。
//!
//! 界面只做两件事：把内核事件画出来、把按键/鼠标转成指令。构建、补丁与状态机
//! 都在 [`crate::dev::android_serve::run_with`] 里；工作线程通过事件通道上报，
//! 本模块用 60ms 的定时任务把通道里的 [`DevEvent`] 排空后刷新画面。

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
    ScrollWheelEvent, SharedString, Styled, Window, div, px, rgb,
};
use rgpui_tui::application;

use crate::dev::android_serve::{self, DevCommand, Options};
use crate::output::{ChannelOutput, DevEvent, LogLevel, Output, Stage};

/// 日志区单行高度（像素）；渲染行数与滚动窗口都按它算。
const LOG_LINE_H: f32 = 18.0;
/// 日志最多保留的行数，超出丢最旧的（长跑会话不至于无限涨内存）。
const MAX_LOG_LINES: usize = 4000;
/// 滚轮一格滚动的行数。
const WHEEL_STEP: usize = 3;
/// 事件排空定时器间隔。
const TICK_MS: u64 = 60;

// 配色：与 rgpui-tui 示例（todo/showcase）一致的低饱和暗色层次。
fn bg_base() -> Rgba {
    rgb(0x0B1120)
}
fn panel_bg() -> Rgba {
    rgb(0x111C33)
}
fn header_bg() -> Rgba {
    rgb(0x1E3A8A)
}
fn selected_bg() -> Rgba {
    rgb(0x2563EB)
}
fn bright_fg() -> Rgba {
    rgb(0xF8FAFC)
}
fn text_fg() -> Rgba {
    rgb(0xE2E8F0)
}
fn muted_fg() -> Rgba {
    rgb(0x94A3B8)
}
fn green_fg() -> Rgba {
    rgb(0x34D399)
}
fn amber_fg() -> Rgba {
    rgb(0xFBBF24)
}
fn red_fg() -> Rgba {
    rgb(0xF87171)
}
fn accent_fg() -> Rgba {
    rgb(0x60A5FA)
}

/// 首页快捷动作（标题, 说明）。顺序即列表顺序，`home_activate` 按索引分派。
const HOME_ACTIONS: [(&str, &str); 2] = [
    (
        "Android 热更新开发",
        "构建并安装 debug APK → 启动应用 → 监看源码；面板里 r 立即热更新 / R 重启 / q 返回",
    ),
    ("退出控制台", "回到 shell（q / Esc 同样退出）"),
];

/// 启动控制台：创建 rgpui 应用并打开全屏根视图。
pub fn run() -> Result<()> {
    let app = application();
    app.run(|cx: &mut App| {
        if let Err(error) = cx.open_window(Default::default(), |_, cx| cx.new(Console::new)) {
            eprintln!("控制台窗口创建失败：{error:?}");
        }
    });
    Ok(())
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

/// 读取当前目录的项目概况（首页用；读不到也不报错，只体现在说明里）。
fn load_project_info() -> ProjectInfo {
    let cwd = std::env::current_dir().ok();
    let dir_name = cwd
        .as_deref()
        .and_then(|path| path.file_name())
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| ".".to_string());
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

/// 一个 Android dev 会话：事件通道 + 展示状态。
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
}

impl DevScreen {
    /// 起工作线程跑内核，返回界面侧的会话句柄。
    fn start(opts: Options, busy: Arc<AtomicBool>) -> Self {
        let (ev_tx, ev_rx) = mpsc::channel();
        let (cmd_tx, cmd_rx) = mpsc::channel();
        busy.store(true, Ordering::SeqCst);
        let worker_busy = busy;
        let spawned = std::thread::Builder::new()
            .name("rgpui-dev-tui".into())
            .spawn(move || {
                let out: Arc<dyn Output> = Arc::new(ChannelOutput::new(ev_tx.clone()));
                let error = match android_serve::run_with(opts, &out, || cmd_rx.try_recv().ok()) {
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
        }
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
    dev: Option<DevScreen>,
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
            dev: None,
            last_busy: None,
        };
        // 自动化验收钩子：`RGPUI_TUI_AUTO_DEV=1` 启动即进入 Android 热更新面板
        // （配合 AUTO_QUIT / ALLOW_NON_TTY 在无交互环境里验证面板渲染）。
        if std::env::var_os("RGPUI_TUI_AUTO_DEV").is_some() {
            console.try_start_dev(cx);
        }
        console
    }

    /// 把会话通道里的事件全部应用到界面状态。
    fn tick(&mut self, cx: &mut Context<Self>) {
        let Some(dev) = self.dev.as_mut() else {
            return;
        };
        let mut changed = false;
        while let Ok(event) = dev.rx.try_recv() {
            dev.apply(event);
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    /// 键盘输入：首页与热更新面板各有一套按键。
    fn on_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if self.dev.is_some() {
            self.dev_key(key, cx);
        } else {
            self.home_key(key, cx);
        }
    }

    /// 滚轮：面板里滚日志，首页忽略。
    fn on_scroll(
        &mut self,
        event: &ScrollWheelEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ScrollDelta::Lines(delta) = event.delta else {
            return;
        };
        if delta.y.abs() < 0.1 {
            return;
        }
        // rgpui 约定向下为正：滚轮向下 = 看更新的行 = back 减小。
        let dir = if delta.y > 0.0 { -1 } else { 1 };
        if let Some(dev) = self.dev.as_mut() {
            dev.scroll_by(dir * WHEEL_STEP as isize);
            cx.notify();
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
            1 => cx.quit(),
            _ => {}
        }
    }

    /// 进入 Android 热更新面板：先检查项目与上一会话是否已收尾。
    fn try_start_dev(&mut self, cx: &mut Context<Self>) {
        if let Some(busy) = &self.last_busy
            && busy.load(Ordering::SeqCst)
        {
            self.home_note = Some("上一会话正在收尾（构建/安装可能需要几秒），稍候再试".into());
            cx.notify();
            return;
        }
        if !self.project.has_project {
            self.home_note = Some(
                "当前目录没有 Cargo.toml：切到 rgpui 项目根目录，或用 `rgpui new <name>` 新建"
                    .into(),
            );
            cx.notify();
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
        let dev = DevScreen::start(Options::from_config(&cfg), busy.clone());
        self.last_busy = Some(busy);
        self.dev = Some(dev);
        self.home_note = None;
        cx.notify();
    }

    fn dev_key(&mut self, key: &str, cx: &mut Context<Self>) {
        match key {
            "r" => self.dev_reload(cx),
            "R" => self.dev_restart(cx),
            "q" | "escape" => self.dev_leave(cx),
            "up" | "k" => {
                if let Some(dev) = self.dev.as_mut() {
                    dev.scroll_by(1);
                }
                cx.notify();
            }
            "down" | "j" => {
                if let Some(dev) = self.dev.as_mut() {
                    dev.scroll_by(-1);
                }
                cx.notify();
            }
            "pageup" => {
                if let Some(dev) = self.dev.as_mut() {
                    dev.scroll_by(10);
                }
                cx.notify();
            }
            "pagedown" => {
                if let Some(dev) = self.dev.as_mut() {
                    dev.scroll_by(-10);
                }
                cx.notify();
            }
            "g" | "home" => {
                if let Some(dev) = self.dev.as_mut() {
                    dev.scroll_to_top();
                }
                cx.notify();
            }
            "G" | "end" => {
                if let Some(dev) = self.dev.as_mut() {
                    dev.scroll_to_bottom();
                }
                cx.notify();
            }
            _ => {}
        }
    }

    /// 面板里 `r`：发重编译并下发补丁指令。
    fn dev_reload(&mut self, cx: &mut Context<Self>) {
        if let Some(dev) = self.dev.as_mut() {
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
        if let Some(dev) = self.dev.as_mut() {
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
        if let Some(dev) = self.dev.take() {
            let _ = dev.cmd_tx.send(DevCommand::Quit);
        }
        self.home_note = Some("已返回首页；上一会话正在停止（需要重进请稍候）".into());
        cx.notify();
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
        let viewport_h = window.viewport_size().height.as_f32();
        // 扣掉标题栏、底栏与内边距后能放下多少行日志。
        let rows = (((viewport_h - 96.0).max(0.0)) / LOG_LINE_H).floor() as usize;
        let rows = rows.max(1);

        let Some(dev) = self.dev.as_ref() else {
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
        let dir_name = self.project.dir_name.clone();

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
                            .child(SharedString::from(format!("Android 热更新 · {dir_name}"))),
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
}

impl Render for Console {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = if self.dev.is_some() {
            self.render_dev(window, cx)
        } else {
            self.render_home(cx)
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
    let (glyph, color) = match line.kind {
        LineKind::Level(LogLevel::Info) => ("·", text_fg()),
        LineKind::Level(LogLevel::Ok) => ("✓", green_fg()),
        LineKind::Level(LogLevel::Warn) => ("!", amber_fg()),
        LineKind::Level(LogLevel::Error) => ("✗", red_fg()),
        LineKind::Child => (" ", muted_fg()),
    };
    div()
        .w_full()
        .h(px(LOG_LINE_H))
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
                .child(SharedString::from(line.text.clone())),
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
}
