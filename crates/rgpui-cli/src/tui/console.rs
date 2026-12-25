//! 控制台界面：首页（项目总览 + 快捷动作）、Android / 桌面热更新面板、
//! 一次性任务面板（如构建 Android APK）、Android 工程维护面板
//! （sync / init / install / keystore）、场景自检面板（可编辑参数运行 `scene`）、
//! doctor 检查面板、配置屏与新建项目向导。
//!
//! 界面只做两件事：把内核事件画出来、把按键/鼠标转成指令。构建、补丁与状态机
//! 都在 [`crate::dev::android_serve::run_with`] / [`crate::dev::serve::run_with`] 里；
//! 工作线程通过事件通道上报，本模块用 60ms 的定时任务把通道里的 [`DevEvent`]
//! 排空后刷新画面。doctor 检查同样在后台线程跑，事件由 [`DoctorScreen`] 消费。

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use anyhow::{Context as _, Result};
use rgpui::prelude::FluentBuilder as _;
use rgpui::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, FocusHandle, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, PlatformInput, Render, Rgba, ScrollDelta,
    ScrollWheelEvent, SharedString, Styled, TitlebarOptions, TouchPhase, Window, WindowOptions,
    div, point, px,
};
use rgpui_tui::application;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use super::android_tools::{AndroidToolsScreen, ToolAction};
use super::auto_keys::{self, AutoStep};
use super::config_screen::ConfigScreen;
use super::doctor::{DoctorScreen, RowKind};
use super::logbuf::{LineKind, LogBuffer};
use super::new_project::NewProjectScreen;
use super::runtime::RuntimeMonitor;
use super::scene::{self as scene_screen, SceneScreen};
use super::target::TargetScreen;
use super::target_monitor::TargetMonitor;
use super::task::{TaskRecipe, TaskScreen, TaskState};
use super::theme::{
    accent_fg, amber_fg, bg_base, border_color, bright_fg, green_fg, header_bg, line_h, muted_fg,
    panel_bg, red_fg, selected_bg, surface_bg, text_fg, tui_cell_size,
};
use super::widgets::{self, ButtonKind};
use super::workspace::{DevTarget, discover_targets};
use crate::config::Config;
use crate::dev::{DevCommand, android_serve, serve};
use crate::output::{ChannelOutput, DevEvent, LogLevel, Output, Stage, TargetKind};

/// 滚轮一格滚动的行数。
const WHEEL_STEP: usize = 3;
/// 事件排空定时器间隔。
const TICK_MS: u64 = 60;
/// Ctrl+C / SIGTERM 收到的退出请求：signal handler 只置位，定时循环里优雅退出。
static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

/// 信号处理函数：只做 signal-safe 的原子置位，实际退出在主循环的定时器里执行。
extern "C" fn on_shutdown_signal(_sig: i32) {
    SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
}

/// 注册 SIGINT / SIGTERM 处理器，让外部终止请求（kill -INT / kill -TERM）走正常
/// 退出路径（退出码 0），而不是让默认处理器直接结束进程留下 0xffffffff。
/// TUI 的交互式 Ctrl+C 在 on_key 里被当作「复制所选」消费，不会走到这里。
fn install_signal_handlers() {
    // SAFETY: handler 只写一个 AtomicBool，满足 signal-safe；SIGINT/SIGTERM 是合法信号号。
    unsafe {
        let handler = on_shutdown_signal as *const () as libc::sighandler_t;
        libc::signal(libc::SIGINT, handler);
        libc::signal(libc::SIGTERM, handler);
    }
}
/// 自动化按键脚本：首键前的预热时间（等首帧和自动进入面板的初始化完成）。
const AUTO_KEY_LEAD_MS: u64 = 160;
/// 自动化按键脚本：相邻两步之间的默认间隔（让画面与焦点有机会刷新）。
const AUTO_KEY_GAP_MS: u64 = 70;

// 首页垂直节奏按文本模式默认字符格（10×20px）的整数倍设计：标题栏 1 行、
// 项目卡 3 行、小标题 1 行、动作项各 2 行。这样每个块都落在整字符行上，
// 切换选中项时高亮块与文字始终对齐同一组字符行，不会因像素相位不同而错位。

/// 首页标题栏高度（像素，1 行字符格）。
const HOME_HEADER_H: f32 = 20.0;
/// 首页底栏高度（像素，2 行字符格）；固定高度让快捷动作的翻页容量在提示变化时也稳定。
const HOME_FOOTER_H: f32 = 40.0;
/// 首页项目卡高度（像素，3 行字符格：标签 / 项目名 / 配置说明）。
const HOME_CARD_H: f32 = 60.0;
/// 首页「快捷动作」小标题高度（像素，1 行字符格）。
const HOME_LABEL_H: f32 = 20.0;
/// 首页平台选择器高度（像素，1 行字符格）。
const HOME_PLATFORM_H: f32 = 20.0;
/// 首页内容区内边距（像素，1 行字符格）。
const HOME_CONTENT_PAD: f32 = 20.0;
/// 首页内容区子块间距（像素，1 行字符格）：卡片 / 小标题 / 动作列表之间各空一行。
const HOME_CONTENT_GAP: f32 = 20.0;
/// 首页单个快捷动作高度（像素，2 行字符格：标题 / 说明）。
const HOME_ACTION_H: f32 = 40.0;
/// 首页快捷动作之间的间距（像素）：动作高已是字符格整数倍，项间无需再留缝。
const HOME_ACTION_GAP: f32 = 0.0;
/// 场景自检面板顶部参数输入卡高度（像素，含与日志区的间距；渲染与滚动行数共用）。
const SCENE_INPUT_H: f32 = 72.0;
/// Android 工程维护面板顶部动作菜单高度（像素，含上下内边距；渲染与滚动行数共用）。
/// 4 个动作各占 1 行字符格（20px），上下各留 1 行内边距。
const TOOLS_MENU_H: f32 = 120.0;

/// 首页目标平台：先选平台，再开发。选中的平台决定动作列表的前几项，
/// 也决定新建项目时生成哪套工程骨架。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HomePlatform {
    /// Android 设备 / 模拟器。
    Android,
    /// 当前开发机的桌面应用（Windows / Linux）。
    Desktop,
    /// 浏览器 / WASM（trunk 构建与本地预览）。
    Web,
    /// 终端渲染后端（rgpui-tui，命令行 `term` 平台）。
    Tui,
}

impl HomePlatform {
    /// 平台切换顺序（Tab / ←→ 循环）。
    const ALL: [Self; 4] = [Self::Android, Self::Desktop, Self::Web, Self::Tui];

    fn label(self) -> &'static str {
        match self {
            Self::Android => "Android",
            Self::Desktop => "桌面",
            Self::Web => "Web",
            Self::Tui => "TUI",
        }
    }

    /// 平台副标题：让用户明白桌面跑的是当前 OS，不是可以挑的第三个桌面系统。
    fn subtitle(self) -> &'static str {
        match self {
            Self::Android => "设备 / 模拟器",
            Self::Desktop => {
                #[cfg(target_os = "windows")]
                {
                    "本机 Windows"
                }
                #[cfg(target_os = "linux")]
                {
                    "本机 Linux"
                }
                #[cfg(not(any(target_os = "windows", target_os = "linux")))]
                {
                    "本机（仅 Windows / Linux 支持热更新）"
                }
            }
            Self::Web => "浏览器 / WASM",
            Self::Tui => "终端渲染",
        }
    }

    /// 新建项目要生成的骨架：与首页选中的平台一一对应。
    fn project_kind(self) -> crate::new::ProjectKind {
        match self {
            Self::Android => crate::new::ProjectKind::Android,
            Self::Desktop => crate::new::ProjectKind::Desktop,
            Self::Web => crate::new::ProjectKind::Web,
            Self::Tui => crate::new::ProjectKind::Tui,
        }
    }

    /// 从工程骨架反查平台（新建项目面板标题用）。
    fn from_kind(kind: crate::new::ProjectKind) -> Self {
        match kind {
            crate::new::ProjectKind::Android => Self::Android,
            crate::new::ProjectKind::Desktop => Self::Desktop,
            crate::new::ProjectKind::Web => Self::Web,
            crate::new::ProjectKind::Tui => Self::Tui,
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Android => Self::Desktop,
            Self::Desktop => Self::Web,
            Self::Web => Self::Tui,
            Self::Tui => Self::Android,
        }
    }

    fn prev(self) -> Self {
        match self {
            Self::Android => Self::Tui,
            Self::Desktop => Self::Android,
            Self::Web => Self::Desktop,
            Self::Tui => Self::Web,
        }
    }
}

/// 首页动作标签：分派用（选中索引 → 标签 → 具体入口）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HomeAction {
    /// Android 热更新开发。
    AndroidDev,
    /// 普通构建、安装并启动 Android 应用。
    AndroidRun,
    /// 构建 Android APK。
    AndroidBuild,
    /// Android 工程维护。
    AndroidTools,
    /// Android 环境查看 / 快捷配置（SDK / NDK / 设备 / 模拟器）。
    AndroidEnv,
    /// 桌面热更新开发（dev serve）。
    DesktopDev,
    /// 运行桌面可执行文件（cargo run，不依赖热更新埋点）。
    DesktopRun,
    /// 构建桌面可执行文件（cargo build）。
    DesktopBuild,
    /// 构建 Web/WASM 产物（trunk build）。
    WebBuild,
    /// 本地预览 Web 工程（trunk serve）。
    WebPreview,
    /// 构建 TUI 应用（cargo build，隔离 target/tui）。
    TuiBuild,
    /// 构建后在独立终端窗口运行 TUI 应用。
    TuiRun,
    /// 场景自检。
    Scene,
    /// 选择 workspace 里的目标 crate（切换工作目录）。
    SelectTarget,
    /// 环境检查。
    Doctor,
    /// 配置查看 / 初始化。
    Config,
    /// 新建项目。
    NewProject,
    /// 退出控制台。
    Quit,
}

impl HomeAction {
    /// 该动作是否依赖当前目录处于 Rust 工程内（项目根或 workspace 子目录）。
    /// 非项目目录下这些动作会被首页过滤掉，避免点了必然失败。
    fn needs_project(self) -> bool {
        matches!(
            self,
            Self::AndroidDev
                | Self::AndroidRun
                | Self::AndroidBuild
                | Self::AndroidTools
                | Self::DesktopDev
                | Self::DesktopRun
                | Self::DesktopBuild
                | Self::WebBuild
                | Self::WebPreview
                | Self::TuiBuild
                | Self::TuiRun
                | Self::Scene
        )
    }

    /// 该动作是否必须在「选定具体 crate」后才能执行。
    ///
    /// 热更新 / 构建 / 工程维护都读当前目录的 Cargo.toml 与工程文件；在多目标
    /// workspace 根目录（virtual manifest，没有 `[package]`）执行会失败，必须先
    /// 用「选择目标 crate」切到具体 crate。场景自检、doctor、配置、新建、示例列表
    /// 是 CLI 自身能力，与具体 crate 无关，不在此列。
    fn needs_target(self) -> bool {
        matches!(
            self,
            Self::AndroidDev
                | Self::AndroidRun
                | Self::AndroidBuild
                | Self::AndroidTools
                | Self::DesktopDev
                | Self::DesktopRun
                | Self::DesktopBuild
                | Self::WebBuild
                | Self::WebPreview
                | Self::TuiBuild
        )
    }

    /// (标题, 说明)。说明只描述做什么，快捷键进入面板后再看。
    fn text(self) -> (&'static str, &'static str) {
        match self {
            Self::AndroidDev => (
                "热更新开发",
                "构建并安装 debug APK → 启动应用 → 监看源码并热更新",
            ),
            Self::AndroidRun => (
                "运行 Android 应用",
                "普通构建 APK → 安装到设备 → 启动应用并查看日志",
            ),
            Self::AndroidBuild => ("构建 APK", "后台跑 rgpui android build（需项目根目录）"),
            Self::AndroidTools => (
                "工程维护",
                "sync / init / install / keystore 四个维护动作后台执行",
            ),
            Self::AndroidEnv => (
                "Android 环境 / 设备",
                "查看 SDK / NDK / 设备与模拟器配置，c 快捷配置 ANDROID_HOME",
            ),
            Self::DesktopDev => (
                "热更新开发（dev serve）",
                "胖构建 → 启动桌面应用 → 监看源码并打补丁",
            ),
            Self::DesktopRun => (
                "运行桌面程序",
                "后台跑 cargo run（本机桌面程序，无需热更新埋点）",
            ),
            Self::DesktopBuild => ("构建可执行文件", "后台跑 cargo build（本机桌面程序）"),
            Self::WebBuild => ("构建 WASM", "后台跑 trunk build（生成 dist/ 静态站点）"),
            Self::WebPreview => (
                "本地预览（trunk serve）",
                "后台启动 trunk serve，浏览器打开 127.0.0.1:8080 预览",
            ),
            Self::TuiBuild => ("构建 TUI", "后台跑 cargo build（产物隔离到 target/tui）"),
            Self::TuiRun => ("运行 TUI", "先构建 TUI，再在独立终端窗口启动可执行文件"),
            Self::Scene => (
                "场景自检（scene）",
                "输入参数（默认 --list 列出场景）后台跑 rgpui scene 自检",
            ),
            Self::SelectTarget => (
                "选择目标 crate",
                "列出 workspace 全部成员，选中后切到该 crate；未含 Android 工程的可再进维护面板添加",
            ),
            Self::Doctor => (
                "环境检查（doctor）",
                "后台检查所有平台工具链与设备，结果列表展示",
            ),
            Self::Config => (
                "配置（查看 / 初始化）",
                "查看生效配置（与 rgpui config show 同源），可生成默认 rgpui.toml",
            ),
            Self::NewProject => (
                "新建项目",
                "输入项目名，按所选平台生成工程骨架（Android 含 android/，其它平台只生成 Rust 工程）",
            ),
            Self::Quit => ("退出控制台", "回到 shell"),
        }
    }
}

/// 通用动作（两个平台都有，排在平台动作之后）。
const COMMON_ACTIONS: [HomeAction; 5] = [
    HomeAction::Scene,
    HomeAction::Doctor,
    HomeAction::Config,
    HomeAction::NewProject,
    HomeAction::Quit,
];

/// 给定平台返回动作列表：平台专属动作在前，通用动作在后。
/// `has_project` 为 false 时过滤掉依赖工程的动作（含场景自检），
/// 避免在非项目目录里摆一堆点了必然失败的入口。
/// `has_targets` 为 true（workspace 里有多个可选 crate）时插入「选择目标 crate」。
/// `target_ready` 为 false 时（多目标 workspace 还没选具体 crate）过滤掉依赖具体
/// crate 的动作，并把「选择目标 crate」置顶作为引导：workspace 根是 virtual
/// manifest，此时热更新 / 构建必然失败，必须先选目标。
/// `in_target` 为 true 时（已选定具体 crate、正在目标上下文里）隐藏「新建项目」：
/// 该入口只在workspace 根 / 非项目目录这类「尚未进入某个具体目标」的场景才有意义。
fn actions_for(
    platform: HomePlatform,
    has_project: bool,
    has_targets: bool,
    target_ready: bool,
    in_target: bool,
) -> Vec<HomeAction> {
    let mut platform_actions = match platform {
        HomePlatform::Android => vec![
            HomeAction::AndroidDev,
            HomeAction::AndroidRun,
            HomeAction::AndroidBuild,
            HomeAction::AndroidTools,
            HomeAction::AndroidEnv,
        ],
        HomePlatform::Desktop => vec![
            HomeAction::DesktopDev,
            HomeAction::DesktopRun,
            HomeAction::DesktopBuild,
        ],
        HomePlatform::Web => vec![HomeAction::WebBuild, HomeAction::WebPreview],
        HomePlatform::Tui => vec![HomeAction::TuiBuild, HomeAction::TuiRun],
    };
    platform_actions.retain(|action| {
        (has_project || !action.needs_project()) && (target_ready || !action.needs_target())
    });
    let mut list = platform_actions;
    // 选择目标排在通用动作前：workspace 里第一件事就是选要开发的 crate。
    // 未选目标时置顶，让用户一眼看到「先选 crate」这个必经步骤。
    if has_targets {
        if target_ready {
            list.push(HomeAction::SelectTarget);
        } else {
            list.insert(0, HomeAction::SelectTarget);
        }
    }
    list.extend(COMMON_ACTIONS.iter().copied().filter(|action| {
        (has_project || !action.needs_project())
            && !(in_target && *action == HomeAction::NewProject)
    }));
    list
}

/// 当前展示的屏幕。
enum Screen {
    /// 首页：项目信息 + 快捷动作。
    Home,
    /// 热更新面板（Android 或桌面，标题区分）。
    Dev(DevScreen),
    /// 一次性任务面板（如构建 Android APK）。
    Task(TaskScreen),
    /// Android 工程维护面板（sync / init / install / keystore）。
    AndroidTools(AndroidToolsScreen),
    /// 场景自检面板（可编辑参数 + 后台运行 scene）。
    Scene(SceneScreen),
    /// doctor 环境检查结果面板。
    Doctor(DoctorScreen),
    /// 配置屏：生效配置查看 / 生成默认 rgpui.toml。
    Config(ConfigScreen),
    /// 新建项目向导（输入名称 → 后台创建 → 日志反馈）。
    NewProject(NewProjectScreen),
    /// 目标选择屏：列出 workspace 里的 crate，选中后切换工作目录。
    Target(TargetScreen),
}

/// 启动控制台：创建 rgpui 应用并打开全屏根视图。
pub fn run() -> Result<()> {
    install_signal_handlers();
    let app = application();
    app.run(|cx: &mut App| {
        let window_options = WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some(SharedString::from("rgpui 控制台")),
                ..Default::default()
            }),
            ..Default::default()
        };
        if let Err(error) = cx.open_window(window_options, |window, cx| {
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

/// 把按键归一成大小写敏感的名字：rgpui 会把 Shift+字母规范成
/// `key = "r" + modifiers.shift = true`，而面板对外文案写的是 `shift+r` / `shift+g`，
/// 所以判定前先还原 Shift 大写，否则 `shift+r 重启` 与 `shift+g 滚到底` 匹配不到真实按键。
fn event_key(event: &KeyDownEvent) -> Cow<'_, str> {
    let key = event.keystroke.key.as_str();
    let is_letter = key.len() == 1 && key.as_bytes()[0].is_ascii_alphabetic();
    if is_letter && event.keystroke.modifiers.shift {
        Cow::Owned(key.to_ascii_uppercase())
    } else {
        Cow::Borrowed(key)
    }
}

/// 自动化验收：按 `RGPUI_TUI_AUTO_KEYS` 解析出的步骤依次向窗口注入真实平台事件。
///
/// 与单元测试直接调用处理函数不同，这里走 `Window::dispatch_event` 的焦点路由、
/// 帧刷新与后台线程，可端到端验证“首页 → 面板 → 按键 → 返回”的完整链路。
fn spawn_auto_keys(cx: &mut Context<Console>, steps: Vec<AutoStep>) {
    if steps.is_empty() {
        return;
    }
    cx.spawn(async move |this, cx| {
        cx.background_executor()
            .timer(Duration::from_millis(AUTO_KEY_LEAD_MS))
            .await;
        for step in steps {
            let outcome = match step {
                AutoStep::Wait(ms) => {
                    cx.background_executor()
                        .timer(Duration::from_millis(ms))
                        .await;
                    Ok(())
                }
                AutoStep::Key(keystroke) => {
                    let outcome = this.update_in(cx, |_console, window, cx| {
                        // 不能在持有 Console 借用时直接派发：按键会同步重绘根视图并再次
                        // 更新 Console（双重借用 panic）。`window.defer` 把派发推迟到
                        // 本次更新结束、实体借用归还之后。
                        window.defer(cx, move |window, cx| {
                            window.dispatch_event(
                                PlatformInput::KeyDown(KeyDownEvent {
                                    keystroke,
                                    is_held: false,
                                    prefer_character_input: false,
                                }),
                                cx,
                            );
                        });
                    });
                    if outcome.is_ok() {
                        cx.background_executor()
                            .timer(Duration::from_millis(AUTO_KEY_GAP_MS))
                            .await;
                    }
                    outcome
                }
                AutoStep::Wheel(delta_y) => {
                    let outcome = this.update_in(cx, |_console, window, cx| {
                        let position = window.bounds().center();
                        window.defer(cx, move |window, cx| {
                            window.dispatch_event(
                                PlatformInput::ScrollWheel(ScrollWheelEvent {
                                    position,
                                    delta: ScrollDelta::Lines(point(0.0, delta_y)),
                                    modifiers: Modifiers::default(),
                                    touch_phase: TouchPhase::Moved,
                                }),
                                cx,
                            );
                        });
                    });
                    if outcome.is_ok() {
                        cx.background_executor()
                            .timer(Duration::from_millis(AUTO_KEY_GAP_MS))
                            .await;
                    }
                    outcome
                }
                AutoStep::Click(x, y) => {
                    let outcome = this.update_in(cx, |_console, window, cx| {
                        let position = point(px(x), px(y));
                        window.defer(cx, move |window, cx| {
                            // 鼠标 hit-test 用 window.mouse_position()（由 MouseMove 更新），
                            // 不是事件自身的 position：先派发一次 Move 把位置设到目标点。
                            window.dispatch_event(
                                PlatformInput::MouseMove(MouseMoveEvent {
                                    position,
                                    pressed_button: None,
                                    modifiers: Modifiers::default(),
                                }),
                                cx,
                            );
                            window.dispatch_event(
                                PlatformInput::MouseDown(MouseDownEvent {
                                    button: MouseButton::Left,
                                    position,
                                    modifiers: Modifiers::default(),
                                    click_count: 1,
                                    first_mouse: false,
                                }),
                                cx,
                            );
                            window.dispatch_event(
                                PlatformInput::MouseUp(MouseUpEvent {
                                    button: MouseButton::Left,
                                    position,
                                    modifiers: Modifiers::default(),
                                    click_count: 1,
                                }),
                                cx,
                            );
                        });
                    });
                    if outcome.is_ok() {
                        cx.background_executor()
                            .timer(Duration::from_millis(AUTO_KEY_GAP_MS))
                            .await;
                    }
                    outcome
                }
                AutoStep::Drag(x1, y1, x2, y2) => {
                    let outcome = this.update_in(cx, |_console, window, cx| {
                        let start = point(px(x1), px(y1));
                        let end = point(px(x2), px(y2));
                        let mid = point(px((x1 + x2) / 2.0), px((y1 + y2) / 2.0));
                        window.defer(cx, move |window, cx| {
                            window.dispatch_event(
                                PlatformInput::MouseMove(MouseMoveEvent {
                                    position: start,
                                    pressed_button: None,
                                    modifiers: Modifiers::default(),
                                }),
                                cx,
                            );
                            window.dispatch_event(
                                PlatformInput::MouseDown(MouseDownEvent {
                                    button: MouseButton::Left,
                                    position: start,
                                    modifiers: Modifiers::default(),
                                    click_count: 1,
                                    first_mouse: false,
                                }),
                                cx,
                            );
                            for position in [mid, end] {
                                window.dispatch_event(
                                    PlatformInput::MouseMove(MouseMoveEvent {
                                        position,
                                        pressed_button: Some(MouseButton::Left),
                                        modifiers: Modifiers::default(),
                                    }),
                                    cx,
                                );
                            }
                            window.dispatch_event(
                                PlatformInput::MouseUp(MouseUpEvent {
                                    button: MouseButton::Left,
                                    position: end,
                                    modifiers: Modifiers::default(),
                                    click_count: 1,
                                }),
                                cx,
                            );
                        });
                    });
                    if outcome.is_ok() {
                        cx.background_executor()
                            .timer(Duration::from_millis(AUTO_KEY_GAP_MS))
                            .await;
                    }
                    outcome
                }
            };
            // 实体 / 窗口已关闭（脚本里已退出）：停止注入后续按键。
            if outcome.is_err() {
                return;
            }
        }
    })
    .detach();
}

/// 扣掉标题栏、底栏与内边距后列表区能放下的行数（渲染与分页共用）。
///
/// 标题栏与底栏各占 1 个字符行（各 `line_h()`），再扣列表区上下内边距与余量 28px。
fn view_rows(window: &Window) -> usize {
    let viewport_h = window.viewport_size().height.as_f32();
    ((((viewport_h - 2.0 * line_h() - 28.0).max(0.0)) / line_h())
        .floor()
        .max(1.0)) as usize
}

/// 场景自检面板日志区能放下的行数：在 [`view_rows`] 基础上再扣掉顶部参数输入卡。
fn scene_log_rows(window: &Window) -> usize {
    let viewport_h = window.viewport_size().height.as_f32();
    ((((viewport_h - 2.0 * line_h() - 28.0 - SCENE_INPUT_H).max(0.0)) / line_h())
        .floor()
        .max(1.0)) as usize
}

/// Android 工程维护面板日志区能放下的行数：在 [`view_rows`] 基础上再扣掉顶部动作菜单。
fn android_tools_log_rows(window: &Window) -> usize {
    let viewport_h = window.viewport_size().height.as_f32();
    ((((viewport_h - 2.0 * line_h() - 28.0 - TOOLS_MENU_H).max(0.0)) / line_h())
        .floor()
        .max(1.0)) as usize
}

/// 给定视口高度时首页快捷动作最多能完整显示几项（至少 1 项）。
/// `total` 为当前平台的动作总数，用于把容量夹到实际项数。
fn home_actions_fitting(viewport_h: f32, total: usize) -> usize {
    let fixed = HOME_HEADER_H
        + HOME_FOOTER_H
        + HOME_CARD_H
        + HOME_PLATFORM_H
        + HOME_LABEL_H
        + HOME_CONTENT_PAD * 2.0
        + HOME_CONTENT_GAP * 3.0;
    let avail = (viewport_h - fixed).max(0.0);
    let count = ((avail + HOME_ACTION_GAP) / (HOME_ACTION_H + HOME_ACTION_GAP)).floor();
    (count.max(1.0) as usize).min(total.max(1))
}

/// 首页快捷动作列表在当前视口下能显示几项（渲染与翻页共用）。
fn home_action_capacity(window: &Window, total: usize) -> usize {
    home_actions_fitting(window.viewport_size().height.as_f32(), total)
}

/// 滚轮增量 → 日志类缓冲（`scroll_back` 语义）的滚动步数。
///
/// rgpui 约定滚轮向上为正（`delta.y > 0`）：向上应看更旧的行，`scroll_back` 增大；
/// 按顶部行下标滚动的面板（doctor / 配置）取相反数即可。
fn wheel_log_delta(delta_y: f32) -> isize {
    if delta_y > 0.0 {
        WHEEL_STEP as isize
    } else {
        -(WHEEL_STEP as isize)
    }
}

/// 启动时检测到的工程上下文：决定哪些动作对当前目录有效。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProjectContext {
    /// 当前目录就是 Cargo.toml 所在的项目 / workspace 根。
    Root,
    /// 当前目录没有 Cargo.toml，但祖先目录是声明了 `[workspace]` 的根。
    WorkspaceMember,
    /// 当前目录及祖先都没有可用的 Cargo.toml（开发 / 构建类动作无效）。
    NoProject,
}

/// 首页展示的当前目录项目信息。
#[derive(Clone, Debug)]
struct ProjectInfo {
    /// 当前目录的完整路径（首页展示，取不到时用 "."）。
    dir_path: String,
    /// 工程上下文（项目根 / workspace 子目录 / 非项目）。
    context: ProjectContext,
    /// 配置加载结果的一句话说明。
    config_note: String,
}

impl ProjectInfo {
    /// 当前目录是否处于 Rust 工程内（项目根或 workspace 子目录）。
    fn has_project(&self) -> bool {
        self.context != ProjectContext::NoProject
    }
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

/// 从 Cargo.toml 读 TUI 可执行文件名：`default-run` > 首个 `[[bin]].name` > `[package].name`。
///
/// `cargo build` 默认产出的可执行文件名取决于这三个字段的优先级，这里复刻同样的
/// 选择逻辑以精确定位 `target/tui/<profile>/<name>` 路径。
fn read_tui_bin_name(project_dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(project_dir.join("Cargo.toml")).ok()?;
    let manifest: toml::Value = toml::from_str(&text).ok()?;
    // 1. [package].default-run
    if let Some(name) = manifest
        .get("package")
        .and_then(|p| p.get("default-run"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
    {
        return Some(name);
    }
    // 2. 首个 [[bin]].name
    if let Some(bins) = manifest.get("bin").and_then(|v| v.as_array()) {
        for entry in bins {
            if let Some(name) = entry.get("name").and_then(|v| v.as_str()) {
                return Some(name.to_string());
            }
        }
    }
    // 3. [package].name
    manifest
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

/// 定位 TUI 构建产物可执行文件路径：`target/tui/<profile>/<bin_name>{.exe}`。
///
/// `profile` 传入 cargo profile 名（如 `debug` / `release` / `size`）；
/// Windows 自动补 `.exe` 后缀。路径相对于 `project_dir`（cargo 在该目录执行）。
fn locate_tui_exe(project_dir: &Path, profile: &str, bin_name: &str) -> PathBuf {
    let exe_name = if cfg!(windows) {
        format!("{bin_name}.exe")
    } else {
        bin_name.to_string()
    };
    project_dir
        .join("target")
        .join("tui")
        .join(profile)
        .join(exe_name)
}

/// 在独立终端窗口启动 TUI 可执行文件（跨平台）。
///
/// TUI 程序是终端全屏应用，不能在当前控制台终端里直接运行（会和控制台自身抢
/// raw mode），必须新开一个终端窗口。Windows 用 `cmd /c start`、Linux 尝试
/// 常见终端模拟器（`x-terminal-emulator` / `gnome-terminal` / `konsole` / `xterm`）、
/// macOS 用 `open -a Terminal`。工作目录设为 `project_dir`，让应用读到项目文件。
fn spawn_in_terminal(exe: &Path, project_dir: &Path, out: &Arc<dyn Output>) -> Result<()> {
    let exe_str = exe.to_string_lossy();
    // macOS 分支通过 `cmd.current_dir` 设置工作目录，不使用 `dir_str`。
    #[cfg(not(target_os = "macos"))]
    let dir_str = project_dir.to_string_lossy();
    #[cfg(target_os = "windows")]
    {
        // `cmd /c start "" /D "工作目录" "exe"`：start 的第一个引号参数是窗口标题。
        // 必须显式传空标题 `""`（带引号），否则 /D 或 exe 路径可能被误当成标题。
        let mut cmd = std::process::Command::new("cmd");
        cmd.args(["/c", "start", "", "/D", &dir_str, &exe_str]);
        cmd.stdin(std::process::Stdio::null());
        cmd.stdout(std::process::Stdio::null());
        cmd.stderr(std::process::Stdio::null());
        let status = cmd.status().context("启动独立终端失败（cmd /c start）")?;
        if !status.success() {
            anyhow::bail!("cmd /c start 退出码：{status}");
        }
        out.log("", LogLevel::Info, "已在独立终端窗口启动 TUI 应用");
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        // macOS：`open -a Terminal --args <exe>`，工作目录无法直接指定，
        // Terminal.app 会用用户的 home；这里用 sh -c 先 cd 再跑。
        let mut cmd = std::process::Command::new("open");
        cmd.args(["-a", "Terminal", "--args", &exe_str]);
        cmd.current_dir(project_dir);
        let status = cmd.status().context("启动 Terminal.app 失败")?;
        if !status.success() {
            anyhow::bail!("open -a Terminal 退出码：{status}");
        }
        out.log("", LogLevel::Info, "已在 Terminal.app 启动 TUI 应用");
        return Ok(());
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // Linux / *BSD：尝试常见终端模拟器，第一个可用的胜出。
        // x-terminal-emulator（Debian 系 alternatives）优先；其次 GNOME / KDE / 通用。
        let candidates: &[&str] = &[
            "x-terminal-emulator",
            "gnome-terminal",
            "konsole",
            "xfce4-terminal",
            "alacritty",
            "kitty",
            "xterm",
        ];
        let terminal = candidates
            .iter()
            .find(|name| which_terminal(name).is_some())
            .copied()
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "未找到可用的终端模拟器（尝试了 {}）；请手动在终端中运行：{}",
                    candidates.join(" / "),
                    exe_str
                )
            })?;
        // 多数终端用 `-e` 执行命令；gnome-terminal 用 `--` 分隔。
        let mut cmd = std::process::Command::new(terminal);
        cmd.current_dir(project_dir);
        if terminal == "gnome-terminal" {
            cmd.args([
                "--",
                "sh",
                "-c",
                &format!("cd '{dir_str}' && exec '{exe_str}'"),
            ]);
        } else {
            cmd.args([
                "-e",
                "sh",
                "-c",
                &format!("cd '{dir_str}' && exec '{exe_str}'"),
            ]);
        }
        cmd.stdin(std::process::Stdio::null());
        let status = cmd.status().context(format!("启动 {terminal} 失败"))?;
        if !status.success() {
            anyhow::bail!("{terminal} 退出码：{status}");
        }
        out.log(
            "",
            LogLevel::Info,
            &format!("已在 {terminal} 启动 TUI 应用"),
        );
        return Ok(());
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", unix)))]
    {
        let _ = (exe_str, dir_str);
        anyhow::bail!("当前平台不支持在独立终端启动 TUI 应用");
    }
}

/// 在 PATH 中查找终端模拟器可执行文件（Linux 用）。
#[cfg(all(unix, not(target_os = "macos")))]
fn which_terminal(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths).find_map(|dir| {
            let full = dir.join(name);
            if full.is_file() { Some(full) } else { None }
        })
    })
}

/// 从 `dir` 起向上查找 Cargo.toml：当前目录有即项目根；祖先有且声明了
/// `[workspace]` 即 workspace 子目录；其它情况视为非项目（cargo 在那里跑不起来）。
/// 最多向上 32 层，纯读文件、无副作用，便于单测直接喂临时目录。
fn detect_project(dir: &Path) -> (ProjectContext, Option<String>) {
    let mut current = Some(dir);
    for _ in 0..32 {
        let Some(path) = current else { break };
        let manifest = path.join("Cargo.toml");
        if manifest.is_file() {
            if path == dir {
                return (ProjectContext::Root, None);
            }
            let is_workspace = std::fs::read_to_string(&manifest)
                .map(|text| text.contains("[workspace]"))
                .unwrap_or(false);
            if is_workspace {
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| path.to_string_lossy().to_string());
                return (ProjectContext::WorkspaceMember, Some(name));
            }
            return (ProjectContext::NoProject, None);
        }
        current = path.parent();
    }
    (ProjectContext::NoProject, None)
}

/// 读取当前目录的项目概况（首页用；读不到也不报错，只体现在说明里）。
fn load_project_info() -> ProjectInfo {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let dir_path = cwd.to_string_lossy().to_string();
    let (context, root_name) = detect_project(&cwd);
    let scope = match (&context, &root_name) {
        (ProjectContext::Root, _) => "项目根目录".to_string(),
        (ProjectContext::WorkspaceMember, Some(root)) => format!("workspace「{root}」子目录"),
        _ => "非项目目录".to_string(),
    };
    let config_note = if context == ProjectContext::NoProject {
        // config::load 缺文件时也返回 Ok（用默认值），所以这里先看工程上下文，
        // 非项目目录直接给引导，避免显示「已加载」误导。
        "未找到 Cargo.toml / workspace：热更新、构建、场景自检无效；先新建项目或 cd 到项目根目录"
            .to_string()
    } else {
        match crate::config::load(Path::new(".")) {
            Ok((cfg, sources)) => {
                let project_loaded = sources
                    .iter()
                    .any(|(name, loaded)| *name == "project" && *loaded);
                let source = if project_loaded {
                    "rgpui.toml 已加载"
                } else {
                    "无 rgpui.toml，使用默认配置"
                };
                format!(
                    "{scope} · {source} · rgpui {} · ABI {}",
                    cfg.version(),
                    cfg.primary_abi()
                )
            }
            Err(error) => format!("{scope} · 配置读取失败：{error:#}"),
        }
    };
    ProjectInfo {
        dir_path,
        context,
        config_note,
    }
}

/// 一个热更新开发会话（Android 或桌面）：事件通道 + 展示状态。
struct DevScreen {
    rx: Receiver<DevEvent>,
    cmd_tx: Sender<DevCommand>,
    logs: LogBuffer,
    stage: Stage,
    connected: Option<String>,
    /// 内核是否已结束（结束后 r/R 无效，只能返回）。
    ended: bool,
    /// 面板标题（「Android 热更新 · 目录」/「桌面热更新 · 目录」）。
    title: String,
    /// 事件发送端副本：给目标采样线程回传 TargetStats 用。
    ev_tx: Sender<DevEvent>,
    /// 目标应用资源采样线程（连上后启动，PID 变化时重建）。
    target_monitor: Option<TargetMonitor>,
    /// 最近一次目标应用采样（供状态栏显示，缺数据为 None）。
    target_stats: Option<rgpui::runtime_stats::ProcessSample>,
    /// shift+r 重启两段确认：true 表示已按过一次 shift+r，等待再次确认。
    confirm_restart: bool,
    /// 当前目标类型（决定状态栏是否显示 CPU：Android 省略）。
    target_kind: Option<TargetKind>,
    /// 所属平台（q 返回挂起、同平台再进入时据此恢复）。
    platform: HomePlatform,
}

/// 日志选区里的一个位置：行是日志绝对行下标，列是该行 Unicode 字符下标。
///
/// 列用字符下标而非字节下标：渲染按字符拆 span，复制也按字符拼接，中文与 emoji
/// 一个字符算一格，避免 UTF-8 多字节边界把选区截在半个字符上。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct TextPos {
    line: usize,
    col: usize,
}

impl TextPos {
    fn new(line: usize, col: usize) -> Self {
        Self { line, col }
    }
}

/// 日志列表容器的左右内边距（`px(10)`）。
/// 日志区左右内边距：1 个字符格。
///
/// 所有日志区横向偏移都必须是 `cell_w` 的整数倍：TUI 文本层把字形坐标按
/// `x / cell_w` 向下取整落到字符格，而背景 Quad 按 `cell_range` 向外取整
/// （碰到就整格染色）。若文本起点落在格内（旧版 26px = 2.6 格），字形会落在
/// 第 2 格、高亮块却横跨第 2~3 格，表现为选中偏移/多染一格。
/// 行内文本起点 = 图标 1 格 + 间距 1 格 = 2 格，加上容器 1 格后窗口坐标起点为 3 格。
fn log_pad_x() -> f32 {
    tui_cell_size().0
}

/// 把窗口鼠标 x 换算成文本字符下标。
///
/// 与 `rgpui-tui` 的 `text_grid` 同规则：按 Unicode 字素簇计格，ASCII 1 格、
/// CJK/emoji 2 格、组合字符 0 格；返回落在第几格上的那个字符的下标。
/// 超出文本末尾时返回字符数（表示行尾），便于拖选到末尾。
fn col_from_mouse_x(mouse_x: f32, text: &str, cell_w: f32) -> usize {
    col_from_mouse_x_base(mouse_x, text, cell_w, 3.0 * cell_w.max(1.0))
}

/// 按「文本起点窗口 x」换算鼠标所在字符列（日志行/首页项目路径等共用）。
fn col_from_mouse_x_base(mouse_x: f32, text: &str, cell_w: f32, base_px: f32) -> usize {
    let cw = cell_w.max(1.0);
    let x = (mouse_x - base_px).max(0.0);
    let cell = (x / cw).floor() as usize;
    let mut used = 0usize;
    let mut col = 0usize;
    for grapheme in text.graphemes(true) {
        let cells = UnicodeWidthStr::width(grapheme);
        if cell < used + cells {
            return col;
        }
        used += cells;
        col += grapheme.chars().count();
    }
    col
}

/// 选区字节区间 → 行内高亮块的 `(left, width)`（像素，相对行左边）。
///
/// 宽度按 Unicode 字素簇的终端字符格数计算（CJK/emoji 2 格），与 TUI 文本层
/// 的 advance 完全一致；`width` 不依赖字体真实 advance，保证背景和文字对齐。
/// 不再用 `StyledText::with_highlights`：它的背景矩形会溢出 1px，TUI 字符层按
/// 「碰到即整格染色」会多染下一行，看起来像选中了多行。
/// 选区内的字符格位置 `(前面字符格数, 选中字符格数)`；空区间/非字符边界返回 None。
fn selection_cells(text: &str, range: std::ops::Range<usize>) -> Option<(usize, usize)> {
    if range.start > range.end || range.end > text.len() {
        return None;
    }
    let prefix = text.get(..range.start)?;
    let selected = text.get(range)?;
    let cells_before = UnicodeWidthStr::width(prefix);
    let cells_selected = UnicodeWidthStr::width(selected);
    (cells_selected > 0).then_some((cells_before, cells_selected))
}

fn selection_highlight_span(
    text: &str,
    range: std::ops::Range<usize>,
    cell_w: f32,
) -> Option<(f32, f32)> {
    let (cells_before, cells_selected) = selection_cells(text, range)?;
    let cell_w = cell_w.max(1.0);
    Some((
        2.0 * cell_w + cells_before as f32 * cell_w,
        cells_selected as f32 * cell_w,
    ))
}

/// 计算某一行在选区内的字节区间 `[start, end)`。
///
/// 列按字符计，`end.col == usize::MAX` 表示到行尾。`None` 表示该行无选中。
fn selection_byte_range(
    text: &str,
    line: usize,
    sel: Option<LogSelection>,
) -> Option<std::ops::Range<usize>> {
    const TO_END: usize = usize::MAX;
    let sel = sel?;
    let (start, end) = sel.range();
    if line < start.line || line > end.line {
        return None;
    }
    let char_count = text.chars().count();
    let from_col = if line == start.line { start.col } else { 0 };
    let to_col = if line == end.line {
        if end.col == TO_END {
            char_count
        } else {
            (end.col + 1).min(char_count)
        }
    } else {
        char_count
    };
    if from_col >= to_col {
        return None;
    }
    // 字符下标 → UTF-8 字节下标（沿字符边界推进）。
    let from = text
        .char_indices()
        .nth(from_col)
        .map(|(i, _)| i)
        .unwrap_or(text.len());
    let to = text
        .char_indices()
        .nth(to_col)
        .map(|(i, _)| i)
        .unwrap_or(text.len());
    (from < to).then_some(from..to)
}

/// 日志选区：两个锚点（起、止）都是字符级位置，`range()` 规范化为闭区间。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LogSelection {
    anchor: TextPos,
    head: TextPos,
}

impl LogSelection {
    fn new(anchor: TextPos, head: TextPos) -> Self {
        Self { anchor, head }
    }

    /// 规范化为 `(start, end)`（含首尾，按行优先、列次之比较）。
    fn range(&self) -> (TextPos, TextPos) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }

    /// 从行切片里取选区文本，按行拼接；越界锚点夹到末尾。
    ///
    /// 单行选区只取 `[start.col, end.col)` 的字符；跨行时首行从 `start.col` 到行尾、
    /// 末行从行首到 `end.col`（含），中间行整行。列按字符计，末列 `usize::MAX`
    /// 表示「整行到末尾」（全选 / 点击行号区域时用）。
    fn text_from<T: AsRef<str>>(lines: &[T], range: (TextPos, TextPos)) -> String {
        const TO_END: usize = usize::MAX;
        let (start, end) = range;
        if start.line >= lines.len() {
            return String::new();
        }
        let end_line = end.line.min(lines.len().saturating_sub(1));
        let mut out = Vec::new();
        for line_no in start.line..=end_line {
            let chars: Vec<char> = lines[line_no].as_ref().chars().collect();
            let from = if line_no == start.line {
                start.col.min(chars.len())
            } else {
                0
            };
            let to = if line_no == end_line {
                if end.col == TO_END {
                    chars.len()
                } else {
                    (end.col + 1).min(chars.len())
                }
            } else {
                chars.len()
            };
            if from <= to {
                out.push(chars[from..to].iter().collect::<String>());
            }
        }
        out.join("\n")
    }
}

/// 右上角提示条：复制等动作后给一次性可见反馈（对标 opencode 的 Copied toast）。
/// `seq` 递增，让同一文案的连续触发也能重启自动消失计时。
#[derive(Clone, Debug, PartialEq, Eq)]
struct ToastState {
    text: String,
    seq: u64,
}

/// 日志区右键菜单：记录菜单出现的窗口坐标与右键所在行。
#[derive(Clone, Copy, Debug, PartialEq)]
struct ContextMenuState {
    /// 菜单左上角（窗口坐标，像素）。
    x: f32,
    y: f32,
    /// 右键落在哪条日志（绝对行下标），供「复制此行」用。
    line: usize,
}

/// 右键菜单动作：复制范围不同，执行后都在右上角给 toast 反馈。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ContextAction {
    /// 复制当前选区（无选区时退化为复制右键所在行）。
    CopySelection,
    /// 复制右键所在的那一行。
    CopyLine,
    /// 全选所有日志（不复制，仅设选区）。
    SelectAll,
    /// 复制全部日志。
    CopyAll,
}

impl ContextAction {
    /// 菜单项顺序（键盘 ↑↓ 导航与渲染共用同一顺序）。
    const ALL: [Self; 4] = [
        Self::CopySelection,
        Self::CopyLine,
        Self::SelectAll,
        Self::CopyAll,
    ];

    /// 菜单项显示文案。
    fn label(self) -> &'static str {
        match self {
            Self::CopySelection => "复制所选",
            Self::CopyLine => "复制此行",
            Self::SelectAll => "全选日志",
            Self::CopyAll => "复制全部",
        }
    }
}

/// 挂起的热更新会话槽：`q` 返回时把 DevScreen 存这里（内核继续跑、端口保留），
/// 再次进入同平台直接恢复（不重新编译），`x` 退出时取回并发 Quit 真正结束。
#[derive(Default)]
struct DevPark {
    session: Option<(DevScreen, HomePlatform)>,
}

impl DevPark {
    fn is_empty(&self) -> bool {
        self.session.is_none()
    }

    /// 是否有可恢复的同平台会话（且会话未被内核结束）。
    fn can_restore(&self, platform: HomePlatform) -> bool {
        self.session
            .as_ref()
            .is_some_and(|(screen, parked)| *parked == platform && !screen.ended)
    }

    /// 挂起会话（覆盖同平台旧会话；不同平台返回时先由调用方 exit）。
    fn park(&mut self, screen: DevScreen, platform: HomePlatform) {
        self.session = Some((screen, platform));
    }

    /// 恢复同平台会话；平台不匹配或已结束时返回 None。
    fn restore(&mut self, platform: HomePlatform) -> Option<DevScreen> {
        if self.can_restore(platform) {
            self.session.take().map(|(screen, _)| screen)
        } else {
            None
        }
    }

    /// 取回会话以便发 Quit 真正结束；无会话返回 None。
    fn exit(&mut self) -> Option<(DevScreen, HomePlatform)> {
        self.session.take()
    }
}

/// 一次 R 按键的处置结果，决定界面写哪条提示。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RestartAction {
    /// 首次按下：只进入待确认态，尚未下发指令。
    Armed,
    /// 二次确认：已下发 Restart 指令。
    Restarted,
    /// 会话已结束 / 通道断开：本次按键无效。
    Ignored,
}

impl DevScreen {
    /// 起工作线程跑内核，返回界面侧的会话句柄。
    ///
    /// `worker` 拿到事件输出与指令接收端：Android 与桌面两种内核套同一层界面
    /// （阶段条 + 日志区 + `r`/`shift+r`/`q` 按钮），只是标题与内核入口不同。
    fn spawn(
        title: String,
        platform: HomePlatform,
        busy: Arc<AtomicBool>,
        worker: impl FnOnce(Arc<dyn Output>, Receiver<DevCommand>) -> Result<()> + Send + 'static,
    ) -> Self {
        let (ev_tx, ev_rx) = mpsc::channel();
        let (cmd_tx, cmd_rx) = mpsc::channel();
        busy.store(true, Ordering::SeqCst);
        let worker_busy = busy;
        // 留一份发送端给目标采样线程回传 TargetStats。
        let monitor_tx = ev_tx.clone();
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
                logs: LogBuffer::default(),
                stage: Stage::Failed,
                connected: None,
                ended: true,
                title,
                ev_tx: _tx,
                target_monitor: None,
                target_stats: None,
                confirm_restart: false,
                target_kind: None,
                platform,
            };
            screen.push_system(LogLevel::Error, &format!("无法启动内核线程：{error}"));
            return screen;
        }
        Self {
            rx: ev_rx,
            cmd_tx,
            logs: LogBuffer::default(),
            stage: Stage::Preflight,
            connected: None,
            ended: false,
            title,
            ev_tx: monitor_tx,
            target_monitor: None,
            target_stats: None,
            confirm_restart: false,
            target_kind: None,
            platform,
        }
    }

    /// 一次 R 按键的确认状态机：会话已结束直接忽略；首次进入待确认态；
    /// 待确认态再次按下才下发 Restart 并清除状态。纯状态逻辑，便于单测。
    fn request_restart(&mut self) -> RestartAction {
        if self.ended {
            return RestartAction::Ignored;
        }
        if self.confirm_restart {
            self.confirm_restart = false;
            if self.cmd_tx.send(DevCommand::Restart).is_ok() {
                RestartAction::Restarted
            } else {
                RestartAction::Ignored
            }
        } else {
            self.confirm_restart = true;
            RestartAction::Armed
        }
    }

    /// 任意其它键取消待确认的重启（避免误触累积成二次确认）。
    fn cancel_restart_confirm(&mut self) {
        self.confirm_restart = false;
    }

    /// 起 Android 热更新会话（内核走 [`android_serve::run_with`]）。
    fn start_android(opts: android_serve::Options, busy: Arc<AtomicBool>) -> Self {
        let title = format!("Android 热更新 · {}", current_dir_name());
        Self::spawn(title, HomePlatform::Android, busy, move |out, cmd_rx| {
            android_serve::run_with(opts, &out, || cmd_rx.try_recv().ok())
        })
    }

    /// 起桌面热更新会话（内核走 [`serve::run_with`]）。
    fn start_desktop(opts: serve::Options, busy: Arc<AtomicBool>) -> Self {
        let title = format!("桌面热更新 · {}", current_dir_name());
        Self::spawn(title, HomePlatform::Desktop, busy, move |out, cmd_rx| {
            serve::run_with(opts, &out, || cmd_rx.try_recv().ok())
        })
    }

    /// 追加一条内核提示（本地反馈，如「已请求重启」）。
    fn push_system(&mut self, level: LogLevel, text: &str) {
        self.logs.push_level(level, text);
    }

    /// 消费一条内核事件。
    fn apply(&mut self, event: DevEvent) {
        match event {
            DevEvent::Log { level, text } => self.logs.push_level(level, &text),
            DevEvent::Output(line) => self.logs.push(LineKind::Child, &line),
            DevEvent::Stage(stage) => self.stage = stage,
            DevEvent::Connected(summary) => self.connected = Some(summary),
            DevEvent::TargetProcess { pid, kind } => {
                // 同一 PID 不重复起采样线程；PID 变化（重启）时重建。
                let same = self
                    .target_monitor
                    .as_ref()
                    .is_some_and(|m| m.pid() == pid && m.kind() == kind);
                if !same {
                    self.target_monitor = Some(TargetMonitor::start(pid, kind, self.ev_tx.clone()));
                    self.target_stats = None;
                }
                self.target_kind = Some(kind);
            }
            DevEvent::TargetStats(sample) => self.target_stats = Some(sample),
            DevEvent::Ended(error) => {
                self.ended = true;
                self.target_monitor = None;
                self.target_stats = None;
                self.target_kind = None;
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

    /// 最近一次目标应用采样（供状态栏显示）。
    fn target_stats(&self) -> Option<rgpui::runtime_stats::ProcessSample> {
        self.target_stats
    }

    /// 目标类型（供状态栏决定是否显示 CPU：Android 省略，桌面保留）。
    fn target_kind(&self) -> Option<TargetKind> {
        self.target_kind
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
}

/// 控制台根视图。
struct Console {
    focus: FocusHandle,
    project: ProjectInfo,
    home_selected: usize,
    /// 首页当前选中的目标平台（先选平台，再开发）。
    home_platform: HomePlatform,
    /// 快捷动作列表顶部对应的动作下标（小终端下随选中项滚动）。
    home_scroll: usize,
    home_note: Option<String>,
    /// 桌面热更新前置确认：项目未开启 hot-reload 时等待用户确认是否自动配置。
    pending_hot_reload_setup: bool,
    screen: Screen,
    /// 上一会话的工作线程是否仍在收尾（避免同时跑两个内核抢设备/状态目录）。
    last_busy: Option<Arc<AtomicBool>>,
    /// 从任务面板返回首页后保留任务状态，按 `b` 可重新打开日志与任务操作。
    parked_task: Option<TaskScreen>,
    /// Android APK 构建任务当前档位：`false` = Debug，`true` = Release（面板里 `t` 切换）。
    build_release: bool,
    /// 状态栏运行指标（CPU / 内存 / 绘制耗时），`F2` 切换显示。
    runtime: RuntimeMonitor,
    /// Web 预览长驻服务的取消标志：面板按 q 返回时置位，停掉 `trunk serve`。
    preview_cancel: Option<Arc<AtomicBool>>,
    /// 当前任务面板是否支持 `t` 切 Android 构建档位（仅 APK 构建任务为 true）。
    task_profile: bool,
    /// 启动目录（workspace 根）：切回「工作区根目录」时用。
    workspace_root: PathBuf,
    /// 启动时用 cargo metadata 发现的 workspace 目标（可运行 / 可构建的 crate）。
    targets: Vec<DevTarget>,
    /// 当前选中的目标 crate（None = 还在 workspace 根，动作作用于整个 workspace）。
    active_target: Option<DevTarget>,
    /// 挂起的热更新会话：q 返回保留、同平台再进入恢复、x 退出才真正结束。
    parked_dev: DevPark,
    /// 日志区鼠标选区（dev 面板）：拖动起止为字符级位置。
    log_selection: Option<LogSelection>,
    /// 日志区是否正处于鼠标拖拽选择中。
    log_dragging: bool,
    /// 右上角一次性提示（复制成功/失败等）。
    toast: Option<ToastState>,
    /// toast 自增序号，每次触发 +1 以重启消失计时。
    toast_seq: u64,
    /// 日志区右键菜单（有值时渲染浮层）。
    context_menu: Option<ContextMenuState>,
    /// 右键菜单当前选中的项下标（键盘 ↑↓ 导航）。
    context_menu_selected: usize,
}

impl Console {
    fn new(cx: &mut Context<Self>) -> Self {
        // workspace 目标发现：只读 cargo metadata，失败时为空列表（单 crate 项目
        // 也是 1 个目标，但「选择目标」只在多于 1 个时才有意义）。
        let workspace_root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let targets = discover_targets(&workspace_root);
        // 定时排空事件通道：有事件才 notify，静止时不做无谓重绘。
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(TICK_MS))
                    .await;
                // 外部 SIGINT / SIGTERM：走正常退出（退出码 0），不让默认信号处理器
                // 粗暴结束进程留下 0xffffffff。交互式 Ctrl+C 已在 on_key 消费为复制。
                if SHUTDOWN_REQUESTED.load(Ordering::SeqCst) {
                    cx.update(|app| app.quit());
                    return;
                }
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
            home_platform: HomePlatform::Android,
            home_scroll: 0,
            home_note: None,
            pending_hot_reload_setup: false,
            screen: Screen::Home,
            last_busy: None,
            parked_task: None,
            build_release: false,
            runtime: RuntimeMonitor::new(),
            preview_cancel: None,
            task_profile: false,
            workspace_root,
            targets,
            active_target: None,
            parked_dev: DevPark::default(),
            log_selection: None,
            log_dragging: false,
            toast: None,
            toast_seq: 0,
            context_menu: None,
            context_menu_selected: 0,
        };
        // 自动化验收钩子：`RGPUI_TUI_AUTO_DEV=1` / `RGPUI_TUI_AUTO_BUILD=1` /
        // `RGPUI_TUI_AUTO_ANDROID_TOOLS=1` / `RGPUI_TUI_AUTO_SCENE[=<args>]` /
        // `RGPUI_TUI_AUTO_DOCTOR=1` / `RGPUI_TUI_AUTO_CONFIG=1`
        // 启动即进入对应面板（配合 AUTO_QUIT / ALLOW_NON_TTY 在无交互环境里验证面板渲染）。
        if std::env::var_os("RGPUI_TUI_AUTO_DEV").is_some() {
            console.try_start_dev(cx);
        } else if std::env::var_os("RGPUI_TUI_AUTO_BUILD").is_some() {
            console.try_start_build(cx);
        } else if std::env::var_os("RGPUI_TUI_AUTO_ANDROID_TOOLS").is_some() {
            console.try_start_android_tools(cx);
        } else if let Ok(args) = std::env::var("RGPUI_TUI_AUTO_SCENE") {
            console.try_start_scene(cx);
            if let Screen::Scene(screen) = &mut console.screen {
                let args = args.trim();
                // 值非空且不是 `1` 时当作要传给 scene 的参数；`1` / 空串沿用默认 `--list`。
                if !args.is_empty() && args != "1" {
                    screen.set_args(args);
                }
                screen.run();
            }
        } else if std::env::var_os("RGPUI_TUI_AUTO_DOCTOR").is_some() {
            console.try_start_doctor(cx);
        } else if std::env::var_os("RGPUI_TUI_AUTO_CONFIG").is_some() {
            console.try_start_config(cx);
        } else if let Ok(name) = std::env::var("RGPUI_TUI_AUTO_NEW") {
            console.try_start_new(cx);
            if let Screen::NewProject(screen) = &mut console.screen
                && let Err(message) = screen.start(name.trim())
            {
                screen.set_notice(message);
            }
        }
        // 自动化验收：`RGPUI_TUI_AUTO_KEYS` 按键脚本（与上面的 AUTO_* 钩子配合，
        // 通过真实窗口派发注入按键 / 滚轮，能自动走完“首页 → 面板 → 按键 → 返回”）。
        if let Ok(script) = std::env::var("RGPUI_TUI_AUTO_KEYS") {
            spawn_auto_keys(cx, auto_keys::parse(&script));
        }
        console
    }

    /// 是否值得显示「选择目标 crate」动作：workspace 里有 2 个以上成员 crate。
    fn has_targets(&self) -> bool {
        self.targets.len() > 1
    }

    /// 是否已经选定具体 crate，可以执行热更新 / 构建。
    ///
    /// 单 crate 项目（非多目标 workspace）当前目录就是目标，恒为 ready；
    /// 多目标 workspace 必须先选具体 crate，否则内核读 workspace 根的
    /// virtual manifest 会失败。
    fn target_ready(&self) -> bool {
        !self.has_targets() || self.active_target.is_some()
    }

    /// 当前首页的动作列表（统一入口，避免多处参数漂移）。
    /// `in_target` 仅指「多目标 workspace 里已选具体 crate」；单 crate 项目根目录
    /// 不算进入目标上下文，仍保留「新建项目」入口。
    fn home_actions(&self) -> Vec<HomeAction> {
        let in_target = self.has_targets() && self.active_target.is_some();
        actions_for(
            self.home_platform,
            self.project.has_project(),
            self.has_targets(),
            self.target_ready(),
            in_target,
        )
    }

    /// 当前生效的工作目录名：选了目标 crate 就用它，否则用启动目录名。
    fn work_dir_name(&self) -> String {
        self.active_target
            .as_ref()
            .map(|target| target.package.clone())
            .unwrap_or_else(|| current_dir_name())
    }

    /// 当前屏幕可选择的日志行文本（dev / 任务 / Android 维护 / 场景自检共用）。
    fn current_log_lines(&self) -> Option<Vec<&str>> {
        match &self.screen {
            Screen::Dev(dev) => Some(
                dev.logs
                    .lines()
                    .iter()
                    .map(|line| line.text.as_ref())
                    .collect(),
            ),
            Screen::Task(task) => Some(
                task.logs()
                    .lines()
                    .iter()
                    .map(|line| line.text.as_ref())
                    .collect(),
            ),
            Screen::AndroidTools(tools) => Some(
                tools
                    .task()?
                    .logs()
                    .lines()
                    .iter()
                    .map(|line| line.text.as_ref())
                    .collect(),
            ),
            Screen::Scene(scene) => Some(
                scene
                    .task()?
                    .logs()
                    .lines()
                    .iter()
                    .map(|line| line.text.as_ref())
                    .collect(),
            ),
            Screen::Home => Some(vec![self.project.dir_path.as_str()]),
            _ => None,
        }
    }

    /// 把当前日志面板选中的日志行复制到剪贴板；无选区或当前屏无日志返回 None。
    fn copy_log_selection(&self, cx: &mut Context<Self>) -> Option<String> {
        let selection = self.log_selection?;
        let texts = self.current_log_lines()?;
        let text = LogSelection::text_from(&texts, selection.range());
        if text.is_empty() {
            return None;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        Some(text)
    }

    /// 清空日志选区与右键菜单（切换面板 / 重跑清空日志时调用）。
    fn clear_log_selection(&mut self) {
        self.log_selection = None;
        self.log_dragging = false;
        self.context_menu = None;
        self.context_menu_selected = 0;
    }

    /// 右上角显示一次性提示，3 秒后自动消失（seq 递增让新提示取消旧的消失计时）。
    fn show_toast(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.toast_seq = self.toast_seq.wrapping_add(1);
        let seq = self.toast_seq;
        self.toast = Some(ToastState {
            text: text.into(),
            seq,
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            _ = this.update(cx, |console, cx| {
                if console.toast.as_ref().is_some_and(|t| t.seq == seq) {
                    console.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 全选当前日志面板的全部日志（右键菜单 / 快捷键用）。
    fn select_all_logs(&mut self, cx: &mut Context<Self>) {
        let Some(lines) = self.current_log_lines() else {
            return;
        };
        let total = lines.len();
        if total == 0 {
            return;
        }
        self.log_selection = Some(LogSelection::new(
            TextPos::new(0, 0),
            TextPos::new(total - 1, usize::MAX),
        ));
        cx.notify();
    }

    /// 执行右键菜单动作，统一给 toast 反馈。
    fn run_context_action(&mut self, action: ContextAction, line: usize, cx: &mut Context<Self>) {
        self.context_menu = None;
        match action {
            ContextAction::CopySelection => {
                let copied = self.copy_log_selection(cx);
                let note = match &copied {
                    Some(text) => format!("✓ 已复制选中内容（{} 行）", text.lines().count()),
                    None => match self.copy_line(line, cx) {
                        Some(text) => format!("✓ 已复制本行：{}", trunc_for_toast(&text, 28)),
                        None => "未选中日志，当前行也为空".into(),
                    },
                };
                self.show_toast(note, cx);
            }
            ContextAction::CopyLine => {
                let note = match self.copy_line(line, cx) {
                    Some(text) => format!("✓ 已复制本行：{}", trunc_for_toast(&text, 28)),
                    None => "该行为空，无可复制内容".into(),
                };
                self.show_toast(note, cx);
            }
            ContextAction::SelectAll => {
                self.select_all_logs(cx);
                self.show_toast("已全选所有日志", cx);
            }
            ContextAction::CopyAll => {
                let note = match self.copy_all_logs(cx) {
                    Some(text) => format!("✓ 已复制全部日志（{} 行）", text.lines().count()),
                    None => "暂无日志可复制".into(),
                };
                self.show_toast(note, cx);
            }
        }
    }

    /// 复制指定行的整行文本（右键菜单「复制此行」用）。
    fn copy_line(&self, line: usize, cx: &mut Context<Self>) -> Option<String> {
        let texts = self.current_log_lines()?;
        let text = texts.get(line)?.to_string();
        if text.is_empty() {
            return None;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        Some(text)
    }

    /// 复制全部日志到剪贴板（右键菜单用）：不依赖当前选区。
    fn copy_all_logs(&self, cx: &mut Context<Self>) -> Option<String> {
        let texts = self.current_log_lines()?;
        if texts.is_empty() {
            return None;
        }
        let text = texts.join("\n");
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        Some(text)
    }

    /// 整行渲染一条日志：文字用单个 `StyledText`（保持 TUI 字符格对齐），
    /// 选中区间用一个绝对定位背景块铺底色（宽高严格等于字符格），鼠标事件挂
    /// 整行由框架 hit-test 选行，列用窗口鼠标 x 按 `cell_w` 与字素簇宽度换算。
    ///
    /// 早先逐字符 div 方案在 TUI 文本模式下会错位：字符 advance 锁成 cell_w（默认
    /// 10px），而 flex 里字符 div 按字体宽度（~7px）排布、行高 18px 又 ≠ cell_h 20px，
    /// 逐行累积后 hitbox 与屏幕字符格错开，表现为文字错乱、点到别的行。
    /// `StyledText::with_highlights` 的高亮矩形也会溢出到下一字符行，故改为独立背景块。
    fn styled_log_row_chars(
        &mut self,
        kind: LineKind,
        text: std::sync::Arc<str>,
        line_idx: usize,
        selection: Option<LogSelection>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (glyph, color) = match kind {
            LineKind::Level(LogLevel::Info) => ("·", text_fg()),
            LineKind::Level(LogLevel::Ok) => ("✓", green_fg()),
            LineKind::Level(LogLevel::Warn) => ("!", amber_fg()),
            LineKind::Level(LogLevel::Error) => ("✗", red_fg()),
            LineKind::Child => (" ", muted_fg()),
        };
        let cell_w = tui_cell_size().0;
        let text_ref = text.as_ref();
        let highlight = selection_byte_range(text_ref, line_idx, selection)
            .and_then(|range| selection_highlight_span(text_ref, range, cell_w));
        // listener 闭包需要 'static：直接克隆 Arc<str>（仅增引用计数），避免按帧复制日志文本。
        let text_for_down = text.clone();
        let text_for_move = text.clone();
        let text_for_right = text.clone();
        div()
            .relative()
            .w_full()
            .h(px(line_h()))
            .flex()
            .items_center()
            .gap(px(cell_w))
            .when_some(highlight, |el, (left, width)| {
                el.child(
                    div()
                        .absolute()
                        .left(px(left))
                        .top(px(0.0))
                        .w(px(width))
                        .h(px(line_h()))
                        .bg(selected_bg()),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    let cell_w = tui_cell_size().0;
                    let col = col_from_mouse_x(event.position.x.as_f32(), &text_for_down, cell_w);
                    let pos = TextPos::new(line_idx, col);
                    this.log_dragging = true;
                    let next = if event.modifiers.shift {
                        let anchor = this.log_selection.map(|sel| sel.anchor).unwrap_or(pos);
                        LogSelection::new(anchor, pos)
                    } else {
                        LogSelection::new(pos, pos)
                    };
                    this.log_selection = Some(next);
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                // 必须左键真的按住才扩展选区：mouse_up 可能被浮层吞掉，只靠标志残留
                // 会让单纯移动鼠标把选区拖成多行。左键已松开则立即收敛。
                if !this.log_dragging {
                    return;
                }
                if !event.dragging() {
                    this.log_dragging = false;
                    return;
                }
                let cell_w = tui_cell_size().0;
                let col = col_from_mouse_x(event.position.x.as_f32(), &text_for_move, cell_w);
                let pos = TextPos::new(line_idx, col);
                let anchor = this.log_selection.map(|sel| sel.anchor).unwrap_or(pos);
                let next = LogSelection::new(anchor, pos);
                if this.log_selection != Some(next) {
                    this.log_selection = Some(next);
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    // 保留已有选区；无选区时按右键位置选中该字符所在行。
                    if this.log_selection.is_none() {
                        let cell_w = tui_cell_size().0;
                        let col =
                            col_from_mouse_x(event.position.x.as_f32(), &text_for_right, cell_w);
                        this.log_selection = Some(LogSelection::new(
                            TextPos::new(line_idx, col),
                            TextPos::new(line_idx, usize::MAX),
                        ));
                    }
                    this.context_menu = Some(ContextMenuState {
                        x: (event.position.x + px(4.0)).as_f32(),
                        y: (event.position.y + px(4.0)).as_f32(),
                        line: line_idx,
                    });
                    this.context_menu_selected = 0;
                    this.log_dragging = false;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .w(px(cell_w))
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
                    .child(rgpui::StyledText::new(text.as_ref().to_owned())),
            )
            .into_any_element()
    }

    /// 状态栏指标文本：显示**目标应用**的 CPU / 内存（仅在 dev 面板连上目标后），
    /// 绘制耗时取 `Window::frame_stats()` 的平均值（CPU 侧布局 + 场景构建）。
    /// 首页等无目标应用的面板不显示任何指标——不看控制台自己。
    fn metrics_text(&self, window: &Window) -> String {
        let (target, show_cpu) = match &self.screen {
            Screen::Dev(dev) => (
                dev.target_stats(),
                dev.target_kind() != Some(TargetKind::Android),
            ),
            _ => (None, true),
        };
        self.runtime
            .bar_text(target, window.frame_stats().avg_ms, show_cpu)
    }

    /// 把当前屏幕通道里的事件全部应用到界面状态。
    fn tick(&mut self, cx: &mut Context<Self>) {
        let changed = match &mut self.screen {
            Screen::Dev(dev) => dev.drain(),
            Screen::Task(task) => task.drain(),
            Screen::AndroidTools(tools) => tools.drain(),
            Screen::Scene(scene) => scene.drain(),
            Screen::Doctor(doc) => doc.drain(),
            Screen::NewProject(form) => form.drain(),
            Screen::Config(_) | Screen::Home | Screen::Target(_) => false,
        };
        let parked_changed = self.parked_task.as_mut().is_some_and(TaskScreen::drain);
        // 目标应用采样在后台线程进行，结果经 DevEvent::TargetStats 由 drain 消费；
        // 这里不再轮询控制台自身进程。
        if changed || parked_changed {
            cx.notify();
        }
    }

    /// 键盘输入：各屏幕有各自的一套按键。
    ///
    /// `event_key` 会把 Shift+字母归一成大写（`R` / `G`），对应面板文案 `shift+r` / `shift+g`；
    /// 需要原始字符的文本输入（场景参数、项目名）继续读 `event` 里的 `key_char`。
    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event_key(event);
        let key: &str = key.as_ref();
        // 右键菜单打开时，键盘优先导航菜单：↑↓ 选项、Enter 执行、Esc 关闭。
        if self.context_menu.is_some() {
            match key {
                "up" | "k" => {
                    let n = ContextAction::ALL.len();
                    self.context_menu_selected = (self.context_menu_selected + n - 1) % n;
                }
                "down" | "j" => {
                    let n = ContextAction::ALL.len();
                    self.context_menu_selected = (self.context_menu_selected + 1) % n;
                }
                "enter" => {
                    let action = ContextAction::ALL[self.context_menu_selected.min(3)];
                    let line = self.context_menu.map(|m| m.line).unwrap_or(0);
                    cx.stop_propagation();
                    self.run_context_action(action, line, cx);
                    return;
                }
                "escape" | "q" => {
                    self.context_menu = None;
                    cx.notify();
                    return;
                }
                _ => {}
            }
        }
        // F2 全局切换运行指标：所有面板都可用，文本输入视图也不拦截。
        // 首页没有目标应用时指标区本就为空，这里给一行状态提示，让按键有可见反馈。
        if key == "f2" {
            let visible = self.runtime.toggle();
            self.home_note = Some(if visible {
                "运行指标已开启：连接目标应用后状态栏显示 CPU / 内存 / 绘制耗时".into()
            } else {
                "运行指标已关闭".into()
            });
            cx.notify();
            return;
        }
        // Ctrl+C / Cmd+C：一律当作「复制所选」，绝不终止程序。
        // 无条件 stop_propagation：TUI 平台层对未被消费的 Ctrl+C 有兜底退出逻辑
        // （platform.rs 的 is_ctrl_c），这里消费掉事件，退出只走 q / x / 首页 Quit。
        let command = event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
        if command && key == "c" {
            cx.stop_propagation();
            let note = match self.copy_log_selection(cx) {
                Some(text) => format!("已复制 {} 行到剪贴板", text.lines().count()),
                None => "未选中内容：请先拖动鼠标选择".into(),
            };
            self.home_note = Some(note.clone());
            self.show_toast(note, cx);
            return;
        }
        if matches!(self.screen, Screen::Home) {
            self.home_key(key, cx);
        } else if matches!(self.screen, Screen::Dev(_)) {
            self.dev_key(key, window, cx);
        } else if matches!(self.screen, Screen::Task(_)) {
            self.task_key(key, window, cx);
        } else if matches!(self.screen, Screen::AndroidTools(_)) {
            self.android_tools_key(key, window, cx);
        } else if matches!(self.screen, Screen::Scene(_)) {
            self.scene_key(event, window, cx);
        } else if matches!(self.screen, Screen::Doctor(_)) {
            self.doctor_key(key, window, cx);
        } else if matches!(self.screen, Screen::Config(_)) {
            self.config_key(key, window, cx);
        } else if matches!(self.screen, Screen::Target(_)) {
            self.target_key(key, cx);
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
        // rgpui 约定滚轮向上为正；日志类面板向上 = 看更旧的行，按顶部行号滚动的
        // 面板（doctor / 配置）方向相反。
        let log_delta = wheel_log_delta(delta.y);
        if matches!(self.screen, Screen::Home) {
            // 首页：滚轮上下移动选中项（与 j/k 一致，动作列表随选中项滚动）。
            let len = self.home_actions().len();
            self.home_selected = if log_delta > 0 {
                (self.home_selected + len - 1) % len
            } else {
                (self.home_selected + 1) % len
            };
            self.home_note = None;
            cx.notify();
            return;
        }
        let rows = view_rows(window);
        match &mut self.screen {
            Screen::Dev(dev) => {
                dev.logs.scroll_by(log_delta);
                cx.notify();
            }
            Screen::Task(task) => {
                task.scroll_by(log_delta);
                cx.notify();
            }
            Screen::AndroidTools(tools) => {
                tools.scroll_by(log_delta);
                cx.notify();
            }
            Screen::Scene(scene) => {
                scene.scroll_by(log_delta);
                cx.notify();
            }
            Screen::Doctor(doc) => {
                doc.scroll_by(-log_delta, rows);
                cx.notify();
            }
            Screen::Config(screen) => {
                screen.scroll_by(-log_delta, rows);
                cx.notify();
            }
            Screen::NewProject(_) | Screen::Home | Screen::Target(_) => {}
        }
    }

    fn home_key(&mut self, key: &str, cx: &mut Context<Self>) {
        // 自动配置热更新的待确认态：y/Enter 确认，其余键一律取消（避免误触累积）。
        if self.pending_hot_reload_setup {
            match key {
                "y" | "enter" => self.confirm_hot_reload_setup(cx),
                _ => self.cancel_hot_reload_setup(cx, "已取消自动配置热更新"),
            }
            return;
        }
        if key == "b" {
            if let Some(task) = self.parked_task.take() {
                self.screen = Screen::Task(task);
                self.home_note = None;
                cx.notify();
            } else {
                self.home_note = Some("目前没有可恢复的后台任务".into());
                cx.notify();
            }
            return;
        }
        let len = self.home_actions().len();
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
            // 平台切换：Tab / ← / → 在 Android 与桌面之间切换，选中项归零。
            "tab" | "right" | "left" => {
                self.home_platform = if key == "left" {
                    self.home_platform.prev()
                } else {
                    self.home_platform.next()
                };
                self.home_selected = 0;
                self.home_scroll = 0;
                self.pending_hot_reload_setup = false;
                let hot_reload = crate::dev::detect_hot_reload_feature(Path::new("."));
                self.home_note = if self.home_platform == HomePlatform::Desktop
                    && !hot_reload.is_enabled()
                {
                    Some(format!(
                        "当前项目未开启热更新，选择「热更新开发」时可自动配置；也可直接用 cargo run：{}",
                        hot_reload.hint()
                    ))
                } else {
                    None
                };
                cx.notify();
            }
            "enter" | "l" | "space" => self.home_activate(cx),
            "c" => {
                let note = match self.copy_log_selection(cx) {
                    Some(text) => format!("已复制当前项目路径：{text}"),
                    None => "未选中内容：请先拖动选择当前项目路径".into(),
                };
                self.home_note = Some(note.clone());
                self.show_toast(note, cx);
            }
            "q" | "escape" => cx.quit(),
            _ => {}
        }
    }

    fn home_activate(&mut self, cx: &mut Context<Self>) {
        if self.pending_hot_reload_setup {
            self.cancel_hot_reload_setup(cx, "已取消自动配置热更新");
            return;
        }
        let list = self.home_actions();
        let Some(action) = list.get(self.home_selected).copied() else {
            return;
        };
        self.clear_log_selection();
        match action {
            HomeAction::AndroidDev => self.try_start_dev(cx),
            HomeAction::AndroidRun => self.try_start_android_run(cx),
            HomeAction::AndroidBuild => self.try_start_build(cx),
            HomeAction::AndroidTools => self.try_start_android_tools(cx),
            HomeAction::AndroidEnv => self.try_start_android_env(cx),
            HomeAction::DesktopDev => self.try_start_desktop(cx),
            HomeAction::DesktopRun => self.try_start_desktop_run(cx),
            HomeAction::DesktopBuild => self.try_start_desktop_build(cx),
            HomeAction::WebBuild => self.try_start_web_build(cx),
            HomeAction::WebPreview => self.try_start_web_preview(cx),
            HomeAction::TuiBuild => self.try_start_tui_build(cx),
            HomeAction::TuiRun => self.try_start_tui_run(cx),
            HomeAction::Scene => self.try_start_scene(cx),
            HomeAction::SelectTarget => self.try_start_target(cx),
            HomeAction::Doctor => self.try_start_doctor(cx),
            HomeAction::Config => self.try_start_config(cx),
            HomeAction::NewProject => self.try_start_new(cx),
            HomeAction::Quit => cx.quit(),
        }
    }

    /// 开发 / 构建会话公共入口检查：上一会话运行中 / 当前目录没有项目 /
    /// 多目标 workspace 还没选具体 crate。
    ///
    /// 返回 `false` 表示已写入首页提示、不应进入面板。这里是最后一道保险：
    /// 即使动作列表被绕过（自动化钩子、旧代码路径），也不会在 workspace 根跑
    /// 必然失败的热更新 / 构建。
    fn can_start_dev(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(busy) = &self.last_busy
            && busy.load(Ordering::SeqCst)
        {
            let title = self
                .parked_task
                .as_ref()
                .map(TaskScreen::title)
                .unwrap_or("后台会话");
            self.home_note = Some(format!(
                "后台任务仍在运行：{title}。按 b 查看日志，按 x 停止"
            ));
            cx.notify();
            return false;
        }
        self.parked_task = None;
        if !self.project.has_project() {
            self.home_note = Some(
                "启动目录未检测到 Cargo.toml / workspace：cd 到项目目录后重启，或选「新建项目」"
                    .into(),
            );
            cx.notify();
            return false;
        }
        if !self.target_ready() {
            self.home_note = Some(
                "多目标 workspace：先选目标 crate，再热更新 / 构建（根目录是 virtual manifest）"
                    .into(),
            );
            cx.notify();
            return false;
        }
        true
    }

    /// 进入 Android 热更新面板：同平台挂起会话优先恢复，否则检查后新建。
    fn try_start_dev(&mut self, cx: &mut Context<Self>) {
        if self.restore_or_clear_parked(HomePlatform::Android) {
            cx.notify();
            return;
        }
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
                "桌面热更新面板当前仅支持 Windows / Linux；其它平台请用「运行桌面程序（cargo run）」".into(),
            );
            cx.notify();
            return;
        }
        if self.restore_or_clear_parked(HomePlatform::Desktop) {
            cx.notify();
            return;
        }
        if !self.can_start_dev(cx) {
            return;
        }
        // 项目未开启热更新时不降级、也不直接跑必然失败的 dev serve：
        // 先询问是否自动配置热更新（Cargo.toml feature 转发与入口 connect()）。
        let hot_reload = crate::dev::detect_hot_reload_feature(Path::new("."));
        if !hot_reload.is_enabled() {
            self.pending_hot_reload_setup = true;
            self.home_note = Some(format!(
                "当前项目未开启热更新：{}\n\
                 是否自动配置热更新？y/Enter 确认（将修改工程文件），n/Esc 取消",
                hot_reload.hint()
            ));
            cx.notify();
            return;
        }
        self.start_desktop_dev(cx);
    }

    /// 启动桌面热更新面板（`dev serve` 内核），调用前应确认前置条件已满足。
    fn start_desktop_dev(&mut self, cx: &mut Context<Self>) {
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

    /// 用户确认自动配置热更新：写入工程配置后启动桌面热更新会话。
    fn confirm_hot_reload_setup(&mut self, cx: &mut Context<Self>) {
        self.pending_hot_reload_setup = false;
        match crate::dev::auto_configure_hot_reload(Path::new(".")) {
            Ok(setup) => {
                let mut note = String::from("已自动配置热更新");
                if !setup.modified.is_empty() {
                    note.push_str("（修改 ");
                    note.push_str(
                        &setup
                            .modified
                            .iter()
                            .map(|p| p.display().to_string())
                            .collect::<Vec<_>>()
                            .join("、"),
                    );
                    note.push('）');
                }
                for line in &setup.notices {
                    note.push('\n');
                    note.push_str(line);
                }
                self.start_desktop_dev(cx);
                self.home_note = Some(note);
            }
            Err(err) => {
                self.home_note = Some(format!("自动配置热更新失败：{err:#}"));
            }
        }
        cx.notify();
    }

    /// 取消自动配置热更新询问，留在首页。
    fn cancel_hot_reload_setup(&mut self, cx: &mut Context<Self>, reason: &str) {
        self.pending_hot_reload_setup = false;
        self.home_note = Some(format!(
            "{reason}；可使用「运行桌面程序（cargo run）」或手动开启热更新"
        ));
        cx.notify();
    }

    /// 进入「运行桌面程序」任务面板：后台跑长驻的 `cargo run`，返回首页时置取消标志停掉它。
    fn try_start_desktop_run(&mut self, cx: &mut Context<Self>) {
        if !self.can_start_dev(cx) {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let recipe: TaskRecipe = Arc::new(move |out| {
            let mut cmd = std::process::Command::new("cargo");
            cmd.args(["run", "--color", "never"]);
            match crate::output::run_command_cancellable(&mut cmd, out, &worker_cancel)? {
                Some(status) if !status.success() => {
                    anyhow::bail!("cargo run 退出码：{status}");
                }
                Some(_) => {}
                None => out.log("", LogLevel::Info, "桌面程序已停止"),
            }
            Ok(())
        });
        let busy = Arc::new(AtomicBool::new(false));
        let title = format!("运行桌面程序（cargo run） · {}", current_dir_name());
        let task = TaskScreen::start(title, recipe, busy.clone());
        self.last_busy = Some(busy);
        // 复用长驻任务的取消通道：任务面板 q / Esc 返回首页时终止子进程。
        self.preview_cancel = Some(cancel);
        self.task_profile = false;
        self.screen = Screen::Task(task);
        self.home_note = None;
        cx.notify();
    }

    /// 进入「构建 Android APK」任务面板：默认 Debug 档，面板里 `t` 可切 Release 后重跑。
    fn try_start_build(&mut self, cx: &mut Context<Self>) {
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
        self.build_release = false;
        self.start_build_task(cfg, cx);
    }

    /// 普通运行 Android 应用：复用 CLI run 流程构建、安装、启动并显示 logcat，不启动热更新服务。
    fn try_start_android_run(&mut self, cx: &mut Context<Self>) {
        if !self.can_start_dev(cx) {
            return;
        }
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("rgpui"));
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let recipe: TaskRecipe = Arc::new(move |out| {
            let mut cmd = std::process::Command::new(&exe);
            cmd.args(["android", "run"]);
            match crate::output::run_command_cancellable(&mut cmd, out, &worker_cancel)? {
                Some(status) if !status.success() => {
                    anyhow::bail!("rgpui android run 退出码：{status}");
                }
                Some(_) => {}
                None => out.log("", LogLevel::Info, "Android 应用运行会话已停止"),
            }
            Ok(())
        });
        let busy = Arc::new(AtomicBool::new(false));
        let title = format!("运行 Android 应用（普通模式） · {}", current_dir_name());
        let task = TaskScreen::start(title, recipe, busy.clone());
        self.last_busy = Some(busy);
        self.preview_cancel = Some(cancel);
        self.task_profile = false;
        self.screen = Screen::Task(task);
        self.home_note = None;
        cx.notify();
    }

    /// 用当前 [`Console::build_release`] 档位起构建任务（替换当前屏，日志从新开始）。
    fn start_build_task(&mut self, cfg: Config, cx: &mut Context<Self>) {
        let release = self.build_release;
        let recipe: TaskRecipe =
            Arc::new(move |out| crate::build::run(release, &cfg, None, None, out));
        let busy = Arc::new(AtomicBool::new(false));
        let title = format!(
            "构建 Android APK（{}） · {}",
            if release { "Release" } else { "Debug" },
            current_dir_name()
        );
        let task = TaskScreen::start(title, recipe, busy.clone());
        self.last_busy = Some(busy);
        self.task_profile = true;
        self.screen = Screen::Task(task);
        self.home_note = None;
        cx.notify();
    }

    /// 进入「构建桌面可执行文件」任务面板：后台跑 `cargo build`（本机桌面程序）。
    fn try_start_desktop_build(&mut self, cx: &mut Context<Self>) {
        if !self.can_start_dev(cx) {
            return;
        }
        let recipe: TaskRecipe = Arc::new(|out| {
            let mut cmd = std::process::Command::new("cargo");
            cmd.args(["build", "--color", "never"]);
            let status = crate::output::run_command(&mut cmd, out)?;
            if !status.success() {
                anyhow::bail!("cargo build 退出码：{status}");
            }
            Ok(())
        });
        let busy = Arc::new(AtomicBool::new(false));
        let title = format!("构建桌面可执行文件 · {}", current_dir_name());
        let task = TaskScreen::start(title, recipe, busy.clone());
        self.last_busy = Some(busy);
        self.task_profile = false;
        self.screen = Screen::Task(task);
        self.home_note = None;
        cx.notify();
    }

    /// 进入「构建 WASM」任务面板：后台跑 `trunk build`（需项目根目录有 index.html）。
    fn try_start_web_build(&mut self, cx: &mut Context<Self>) {
        if !self.can_start_dev(cx) {
            return;
        }
        let recipe: TaskRecipe = Arc::new(|out| {
            let mut cmd = std::process::Command::new("trunk");
            cmd.args(["build", "--color", "always"]);
            let status = crate::output::run_command(&mut cmd, out)?;
            if !status.success() {
                anyhow::bail!("trunk build 退出码：{status}");
            }
            Ok(())
        });
        let busy = Arc::new(AtomicBool::new(false));
        let title = format!("构建 WASM（trunk） · {}", current_dir_name());
        let task = TaskScreen::start(title, recipe, busy.clone());
        self.last_busy = Some(busy);
        self.task_profile = false;
        self.screen = Screen::Task(task);
        self.home_note = None;
        cx.notify();
    }

    /// 进入「本地预览」任务面板：后台跑长驻的 `trunk serve`，返回首页时置取消标志停掉它。
    fn try_start_web_preview(&mut self, cx: &mut Context<Self>) {
        if !self.can_start_dev(cx) {
            return;
        }
        if !Path::new("index.html").is_file() {
            self.home_note =
                Some("当前目录没有 index.html：先在 Web 平台新建项目或补上 trunk 入口".into());
            cx.notify();
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let recipe: TaskRecipe = Arc::new(move |out| {
            let mut cmd = std::process::Command::new("trunk");
            cmd.arg("serve");
            match crate::output::run_command_cancellable(&mut cmd, out, &worker_cancel)? {
                Some(status) if !status.success() => {
                    anyhow::bail!("trunk serve 退出码：{status}");
                }
                Some(_) => {}
                None => out.log("", LogLevel::Info, "预览已停止"),
            }
            Ok(())
        });
        let busy = Arc::new(AtomicBool::new(false));
        let title = format!("本地预览（trunk serve） · {}", current_dir_name());
        let task = TaskScreen::start(title, recipe, busy.clone());
        self.last_busy = Some(busy);
        self.preview_cancel = Some(cancel);
        self.task_profile = false;
        self.screen = Screen::Task(task);
        self.home_note = None;
        cx.notify();
    }

    /// 进入「构建 TUI」任务面板：后台跑 `cargo build`，产物隔离到 target/tui。
    fn try_start_tui_build(&mut self, cx: &mut Context<Self>) {
        if !self.can_start_dev(cx) {
            return;
        }
        let project_dir = std::path::PathBuf::from(&self.project.dir_path);
        if !crate::platforms::tui_feature_available_at(&project_dir) {
            self.home_note = Some(format!(
                "项目 {} 未声明 tui feature，无法构建Tui后端",
                project_dir.display()
            ));
            cx.notify();
            return;
        }
        let mut build_opts = crate::platform::BuildOpts::default();
        crate::platforms::enable_tui_feature(&mut build_opts);
        let recipe: TaskRecipe = Arc::new(move |out| {
            let mut cmd = std::process::Command::new("cargo");
            cmd.current_dir(&project_dir);
            cmd.args(["build", "--color", "never"]);
            cmd.args(crate::platforms::tui_target_args(&build_opts));
            cmd.env("CARGO_TARGET_DIR", "target/tui");
            out.log(
                "",
                LogLevel::Info,
                "明确启用 TUI 后端：--no-default-features --features tui",
            );
            let status = crate::output::run_command(&mut cmd, out)?;
            if !status.success() {
                anyhow::bail!("cargo build（TUI）退出码：{status}");
            }
            Ok(())
        });
        let busy = Arc::new(AtomicBool::new(false));
        let title = format!("构建 TUI · {}", current_dir_name());
        let task = TaskScreen::start(title, recipe, busy.clone());
        self.last_busy = Some(busy);
        self.task_profile = false;
        self.screen = Screen::Task(task);
        self.home_note = None;
        cx.notify();
    }

    /// 进入「运行 TUI」任务面板：先构建（产物隔离到 target/tui），成功后在独立终端窗口启动。
    ///
    /// TUI 程序本身是终端全屏应用，不能在当前控制台终端里直接运行（会和控制台
    /// 自身抢终端 raw mode），必须新开一个终端窗口。构建参数与 [`try_start_tui_build`]
    /// 完全一致，构建成功后按 manifest 的 `default-run` / 首个 `[[bin]]` / 包名定位
    /// 可执行文件，再跨平台启动独立终端执行它。
    fn try_start_tui_run(&mut self, cx: &mut Context<Self>) {
        if !self.can_start_dev(cx) {
            return;
        }
        let project_dir = std::path::PathBuf::from(&self.project.dir_path);
        if !crate::platforms::tui_feature_available_at(&project_dir) {
            self.home_note = Some(format!(
                "项目 {} 未声明 tui feature，无法构建Tui后端",
                project_dir.display()
            ));
            cx.notify();
            return;
        }
        let mut build_opts = crate::platform::BuildOpts::default();
        crate::platforms::enable_tui_feature(&mut build_opts);
        // 读 bin 名（独立终端启动可执行文件需要精确路径）。
        let bin_name = match read_tui_bin_name(&project_dir) {
            Some(name) => name,
            None => {
                self.home_note = Some(format!(
                    "无法从 {} 解析 bin 名：缺 [package].name 或 [[bin]]",
                    project_dir.join("Cargo.toml").display()
                ));
                cx.notify();
                return;
            }
        };
        let profile = build_opts
            .profile
            .clone()
            .unwrap_or_else(|| "debug".to_string());
        let recipe: TaskRecipe = Arc::new(move |out| {
            // —— 构建 ——
            let mut cmd = std::process::Command::new("cargo");
            cmd.current_dir(&project_dir);
            cmd.args(["build", "--color", "never"]);
            cmd.args(crate::platforms::tui_target_args(&build_opts));
            cmd.env("CARGO_TARGET_DIR", "target/tui");
            out.log(
                "",
                LogLevel::Info,
                "明确启用 TUI 后端：--no-default-features --features tui",
            );
            let status = crate::output::run_command(&mut cmd, out)?;
            if !status.success() {
                anyhow::bail!("cargo build（TUI）退出码：{status}");
            }
            // —— 定位可执行文件 ——
            let exe_path = locate_tui_exe(&project_dir, &profile, &bin_name);
            if !exe_path.is_file() {
                anyhow::bail!(
                    "构建成功但找不到可执行文件：{}（期望 bin={}）",
                    exe_path.display(),
                    bin_name
                );
            }
            out.log(
                "",
                LogLevel::Info,
                &format!("构建成功，启动独立终端：{}", exe_path.display()),
            );
            // —— 在独立终端窗口启动 ——
            spawn_in_terminal(&exe_path, &project_dir, out)?;
            Ok(())
        });
        let busy = Arc::new(AtomicBool::new(false));
        let title = format!("运行 TUI · {}", current_dir_name());
        let task = TaskScreen::start(title, recipe, busy.clone());
        self.last_busy = Some(busy);
        self.task_profile = false;
        self.screen = Screen::Task(task);
        self.home_note = None;
        cx.notify();
    }

    /// 进入 Android 工程维护面板：默认选中 `sync`，Enter 才在后台运行。
    fn try_start_android_tools(&mut self, cx: &mut Context<Self>) {
        if !self.can_start_dev(cx) {
            return;
        }
        let screen = AndroidToolsScreen::new(&current_dir_name());
        self.last_busy = Some(screen.busy());
        self.screen = Screen::AndroidTools(screen);
        self.home_note = None;
        cx.notify();
    }

    /// 进入场景自检面板：先停在参数输入态（默认 `--list`），Enter 才启动后台运行。
    fn try_start_scene(&mut self, cx: &mut Context<Self>) {
        if !self.can_start_dev(cx) {
            return;
        }
        let screen = SceneScreen::new();
        self.last_busy = Some(screen.busy());
        self.screen = Screen::Scene(screen);
        self.home_note = None;
        cx.notify();
    }

    /// 进入配置屏：读取当前目录生效配置（与 `rgpui config show` 同源）。
    fn try_start_config(&mut self, cx: &mut Context<Self>) {
        self.screen = Screen::Config(ConfigScreen::load());
        self.home_note = None;
        cx.notify();
    }

    /// 进入 Android 环境面板：只跑 Android 平台 doctor（SDK / NDK / 设备）。
    /// 不依赖当前目录有没有工程，非项目目录也能查看与快捷配置。
    fn try_start_android_env(&mut self, cx: &mut Context<Self>) {
        self.screen = Screen::Doctor(DoctorScreen::start_android());
        self.home_note = None;
        cx.notify();
    }

    /// 进入 doctor 检查面板：后台线程跑全平台检查，不依赖当前目录有没有项目。
    fn try_start_doctor(&mut self, cx: &mut Context<Self>) {
        self.screen = Screen::Doctor(DoctorScreen::start());
        self.home_note = None;
        cx.notify();
    }

    /// 进入目标选择屏：列出当前平台下 workspace 里可选的 crate。
    fn try_start_target(&mut self, cx: &mut Context<Self>) {
        if !self.has_targets() {
            self.home_note = Some("当前目录不是多目标 workspace，无需选择目标".into());
            cx.notify();
            return;
        }
        // 切换工作目录是进程级的：后台会话（热更新 / 构建）在跑时切目录会让
        // 内核的文件监听与 cargo 路径指向错的目标，必须先等它收尾。
        if let Some(busy) = &self.last_busy
            && busy.load(Ordering::SeqCst)
        {
            self.home_note = Some("后台会话仍在运行，完成后再切换目标".into());
            cx.notify();
            return;
        }
        let screen = TargetScreen::new(
            self.workspace_root.clone(),
            &self.targets,
            self.home_platform,
        );
        self.screen = Screen::Target(screen);
        self.home_note = None;
        cx.notify();
    }

    /// 目标选择屏按键：↑↓/j k 选择，Enter 确认切换，q/Esc 返回首页。
    fn target_key(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(screen) = (match &mut self.screen {
            Screen::Target(screen) => Some(screen),
            _ => None,
        }) else {
            return;
        };
        match key {
            "j" | "down" => screen.select_next(),
            "k" | "up" => screen.select_prev(),
            "enter" | "l" | "space" => {
                let dir = screen.chosen_dir().map(Path::to_path_buf);
                let is_root = screen.selecting_root();
                self.target_activate(dir, is_root, cx);
                return;
            }
            "q" | "escape" => {
                self.screen = Screen::Home;
                self.home_note = None;
                cx.notify();
                return;
            }
            _ => return,
        }
        cx.notify();
    }

    /// 确认目标：把工作目录切到选中 crate（或切回 workspace 根），
    /// 更新项目信息与当前目标标记，然后回首页。
    ///
    /// 工作目录切换是进程级的，但所有内核都读当前目录的 Cargo.toml；切目录
    /// 是让「选中的 crate」真正成为后续热更新 / 构建目标的唯一方式。后台会话
    /// 运行时禁止切换（由 can_start_dev 的 busy 判断挡住入口）。
    fn target_activate(&mut self, dir: Option<PathBuf>, is_root: bool, cx: &mut Context<Self>) {
        let target_dir = if is_root {
            self.workspace_root.clone()
        } else {
            match dir {
                Some(dir) => dir,
                None => {
                    if let Screen::Target(screen) = &mut self.screen {
                        screen.set_notice("无法解析目标目录");
                        cx.notify();
                    }
                    return;
                }
            }
        };
        if let Err(error) = std::env::set_current_dir(&target_dir) {
            if let Screen::Target(screen) = &mut self.screen {
                screen.set_notice(format!("切换目录失败：{error}"));
                cx.notify();
            }
            return;
        }
        // 目录已切：重新读项目信息（配置、状态徽标都随新目录刷新）。
        self.project = load_project_info();
        self.active_target = if is_root {
            None
        } else {
            self.targets
                .iter()
                .find(|target| target.dir == target_dir)
                .cloned()
        };
        let name = self.work_dir_name();
        self.screen = Screen::Home;
        self.home_note = Some(format!("当前目标：{name}（后续热更新 / 构建作用于此目录）"));
        self.home_selected = 0;
        cx.notify();
    }

    /// 进入新建项目向导（先停在输入态）：骨架按首页当前选中的平台生成。
    fn try_start_new(&mut self, cx: &mut Context<Self>) {
        let kind = self.home_platform.project_kind();
        self.screen = Screen::NewProject(NewProjectScreen::new(kind));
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
        self.clear_log_selection();
        if let Some(name) = created {
            self.home_note = Some(format!(
                "已创建项目 {name}：cd {name} 后运行 rgpui 进入新项目"
            ));
        }
        cx.notify();
    }

    fn dev_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        // 重启两段确认：除 shift+r（归一化为 R）外任意键都取消待确认态，避免误触累积成二次确认。
        if key != "R" {
            if let Screen::Dev(dev) = &mut self.screen {
                dev.cancel_restart_confirm();
            }
        }
        let rows = view_rows(window);
        match key {
            "r" => self.dev_reload(cx),
            "R" => self.dev_restart(cx),
            "c" => {
                let note = match self.copy_log_selection(cx) {
                    Some(text) => format!("已复制 {} 行到剪贴板", text.lines().count()),
                    None => "未选中日志：请先在日志区拖动选择".into(),
                };
                self.show_toast(note, cx);
            }
            "m" => {
                // 键盘入口：m 在视口中部弹出与右键相同的菜单，方便无鼠标环境。
                let line = match &self.screen {
                    Screen::Dev(dev) => dev
                        .logs
                        .lines()
                        .len()
                        .saturating_sub(1)
                        .min(dev.logs.back() + rows / 2),
                    _ => 0,
                };
                self.context_menu = Some(ContextMenuState {
                    x: 40.0,
                    y: 60.0,
                    line,
                });
                self.context_menu_selected = 0;
                cx.notify();
            }
            "q" | "escape" => self.dev_leave(cx),
            "x" => self.dev_exit(cx),
            "up" | "k" => self.log_scroll(1, cx),
            "down" | "j" => self.log_scroll(-1, cx),
            "pageup" => self.log_scroll(rows.saturating_sub(1).max(1) as isize, cx),
            "pagedown" => self.log_scroll(-(rows.saturating_sub(1).max(1) as isize), cx),
            "g" | "home" => self.log_scroll_top(cx),
            "G" | "end" => self.log_scroll_bottom(cx),
            _ => {}
        }
    }

    /// 日志类面板（热更新 / 任务 / Android 维护）滚动若干行（正数向上翻旧日志）。
    fn log_scroll(&mut self, delta: isize, cx: &mut Context<Self>) {
        match &mut self.screen {
            Screen::Dev(dev) => dev.logs.scroll_by(delta),
            Screen::Task(task) => task.scroll_by(delta),
            Screen::AndroidTools(tools) => tools.scroll_by(delta),
            _ => {}
        }
        cx.notify();
    }

    /// 日志类面板回到顶部（最旧的行）。
    fn log_scroll_top(&mut self, cx: &mut Context<Self>) {
        match &mut self.screen {
            Screen::Dev(dev) => dev.logs.scroll_to_top(),
            Screen::Task(task) => task.scroll_to_top(),
            Screen::AndroidTools(tools) => tools.scroll_to_top(),
            _ => {}
        }
        cx.notify();
    }

    /// 日志类面板回到底部（跟随最新）。
    fn log_scroll_bottom(&mut self, cx: &mut Context<Self>) {
        match &mut self.screen {
            Screen::Dev(dev) => dev.logs.scroll_to_bottom(),
            Screen::Task(task) => task.scroll_to_bottom(),
            Screen::AndroidTools(tools) => tools.scroll_to_bottom(),
            _ => {}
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
                dev.logs.scroll_to_bottom();
            }
        }
        cx.notify();
    }

    /// 面板里 `shift+r`：两段确认后重启应用。首次按下只提示、不下发指令，
    /// 避免与 `r`（热更新）只差一个 Shift 的误触直接丢掉应用状态。
    fn dev_restart(&mut self, cx: &mut Context<Self>) {
        if let Screen::Dev(dev) = &mut self.screen {
            match dev.request_restart() {
                RestartAction::Armed => dev.push_system(
                    LogLevel::Warn,
                    "⚠ 重启会丢失应用当前状态：再按一次 shift+r 确认 · 其它任意键取消",
                ),
                RestartAction::Restarted => {
                    dev.push_system(LogLevel::Info, "→ 已确认：重启应用（shift+r）")
                }
                RestartAction::Ignored => {
                    dev.push_system(LogLevel::Warn, "会话已结束：按 q 返回首页后重新进入")
                }
            }
            dev.logs.scroll_to_bottom();
        }
        cx.notify();
    }

    /// 面板里 `q` / Esc：返回首页但**保留会话在后台**（内核继续跑、端口保留），
    /// 再次进入同平台直接恢复，不重新编译；要真正结束请按 `x`。
    fn dev_leave(&mut self, cx: &mut Context<Self>) {
        self.clear_log_selection();
        if let Screen::Dev(dev) = std::mem::replace(&mut self.screen, Screen::Home) {
            let platform = dev.platform;
            // 内核已结束的会话不值得挂起（恢复也只能看到失败态）。
            if dev.ended {
                self.home_note = Some("会话已结束，已返回首页".into());
            } else {
                self.parked_dev.park(dev, platform);
                self.home_note = Some(
                    "已返回首页，会话在后台继续；再次进入同平台可恢复，按 x 退出并释放端口".into(),
                );
            }
            cx.notify();
        }
    }

    /// 面板里 `x`：真正结束会话——发 Quit 让内核退出、Server drop 释放端口。
    fn dev_exit(&mut self, cx: &mut Context<Self>) {
        self.clear_log_selection();
        // 结束当前面板（若有）与挂起的会话：两者都发 Quit。
        let mut ended_any = false;
        if let Screen::Dev(dev) = std::mem::replace(&mut self.screen, Screen::Home) {
            if !dev.ended {
                let _ = dev.cmd_tx.send(DevCommand::Quit);
                ended_any = true;
            }
        }
        if let Some((dev, _)) = self.parked_dev.exit() {
            if !dev.ended {
                let _ = dev.cmd_tx.send(DevCommand::Quit);
                ended_any = true;
            }
        }
        self.home_note = Some(if ended_any {
            "已退出热更新会话，端口已释放".into()
        } else {
            "没有正在运行的热更新会话".into()
        });
        cx.notify();
    }

    /// 进入 dev 面板前先尝试恢复挂起的会话：同平台直接恢复（不重新编译），
    /// 不同平台则先把旧会话结束掉（释放端口）再新建。
    /// 返回 true 表示已恢复到挂起会话、调用方无需再 spawn。
    fn restore_or_clear_parked(&mut self, platform: HomePlatform) -> bool {
        if self.parked_dev.is_empty() {
            return false;
        }
        if self.parked_dev.can_restore(platform) {
            if let Some(dev) = self.parked_dev.restore(platform) {
                self.screen = Screen::Dev(dev);
                self.home_note = Some("已恢复后台热更新会话（未重新编译）".into());
                return true;
            }
        }
        // 挂起的是别的平台：先真正结束它，避免两个内核抢端口。
        if let Some((dev, _)) = self.parked_dev.exit() {
            if !dev.ended {
                let _ = dev.cmd_tx.send(DevCommand::Quit);
            }
        }
        false
    }

    /// 任务面板按键：`r` 重跑、`t` 切档位、`q` 返回、`x` 停止任务并返回控制台。
    fn task_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let rows = view_rows(window);
        match key {
            "r" => self.task_rerun(cx),
            "t" if self.task_profile => self.task_toggle_profile(cx),
            "c" => {
                let note = match self.copy_log_selection(cx) {
                    Some(text) => format!("已复制 {} 行到剪贴板", text.lines().count()),
                    None => "未选中日志：请先在日志区拖动选择".into(),
                };
                self.show_toast(note, cx);
            }
            "q" | "escape" => self.task_leave(cx),
            "x" => self.task_stop(cx),
            "up" | "k" => self.log_scroll(1, cx),
            "down" | "j" => self.log_scroll(-1, cx),
            "pageup" => self.log_scroll(rows.saturating_sub(1).max(1) as isize, cx),
            "pagedown" => self.log_scroll(-(rows.saturating_sub(1).max(1) as isize), cx),
            "g" | "home" => self.log_scroll_top(cx),
            "G" | "end" => self.log_scroll_bottom(cx),
            _ => {}
        }
    }

    /// 停止可取消的长驻应用并返回控制台；短任务提示用户等待完成。
    fn task_stop(&mut self, cx: &mut Context<Self>) {
        if self.preview_cancel.is_none() {
            if let Screen::Task(task) = &mut self.screen {
                task.push_notice(LogLevel::Warn, "当前任务不能中断；完成后按 q 返回控制台");
            }
            cx.notify();
            return;
        }
        if let Some(cancel) = self.preview_cancel.take() {
            cancel.store(true, Ordering::SeqCst);
        }
        self.task_leave(cx);
    }

    /// 任务面板 `r`：重跑同一任务（清空旧日志）；运行中只记一条提示。
    fn task_rerun(&mut self, cx: &mut Context<Self>) {
        self.clear_log_selection();
        if let Screen::Task(task) = &mut self.screen
            && !task.rerun()
        {
            task.push_notice(LogLevel::Warn, "任务运行中：完成后再重跑（r）");
        }
        cx.notify();
    }

    /// 任务面板 `t`：切换 Android 构建档位（Debug / Release）并重新开始构建。
    fn task_toggle_profile(&mut self, cx: &mut Context<Self>) {
        let running = match &self.screen {
            Screen::Task(task) => task.running(),
            _ => return,
        };
        if running {
            if let Screen::Task(task) = &mut self.screen {
                task.push_notice(LogLevel::Warn, "构建进行中：完成后再切换 Debug / Release");
            }
            cx.notify();
            return;
        }
        self.build_release = !self.build_release;
        match crate::config::load(Path::new(".")) {
            Ok((cfg, _)) => self.start_build_task(cfg, cx),
            Err(error) => {
                // 配置读不到就还原档位，避免按钮文案与实际构建档位不一致。
                self.build_release = !self.build_release;
                if let Screen::Task(task) = &mut self.screen {
                    task.push_notice(LogLevel::Error, &format!("读取配置失败：{error:#}"));
                }
                cx.notify();
            }
        }
    }

    /// 任务面板 `q` / Esc：返回首页并保留任务；`x` 才会停止可取消的长驻进程。
    fn task_leave(&mut self, cx: &mut Context<Self>) {
        if matches!(self.screen, Screen::Task(_)) {
            self.clear_log_selection();
            let screen = std::mem::replace(&mut self.screen, Screen::Home);
            if let Screen::Task(task) = screen {
                let running = task.running();
                self.parked_task = Some(task);
                let title = self
                    .parked_task
                    .as_ref()
                    .map(TaskScreen::title)
                    .unwrap_or("后台任务");
                self.home_note = Some(if running {
                    format!("后台任务仍在运行：{title}。按 b 查看任务日志，按 x 停止")
                } else {
                    format!("任务已结束：{title}。按 b 查看任务结果")
                });
            }
            cx.notify();
        }
    }

    /// Android 工程维护面板按键：↑↓/jk 选动作、Enter 运行、r 重跑上次、q 返回，
    /// 日志滚动用 PgUp/PgDn/g/G/滚轮（方向键留给动作选择）。
    fn android_tools_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let rows = android_tools_log_rows(window);
        match key {
            "up" | "k" => {
                if let Screen::AndroidTools(tools) = &mut self.screen {
                    tools.select_prev();
                }
                cx.notify();
            }
            "down" | "j" => {
                if let Screen::AndroidTools(tools) = &mut self.screen {
                    tools.select_next();
                }
                cx.notify();
            }
            "enter" | "l" | "space" => self.android_tools_run(cx),
            "r" => self.android_tools_rerun(cx),
            "c" => {
                let note = match self.copy_log_selection(cx) {
                    Some(text) => format!("已复制 {} 行到剪贴板", text.lines().count()),
                    None => "未选中日志：请先在日志区拖动选择".into(),
                };
                self.show_toast(note, cx);
            }
            "q" | "escape" => self.android_tools_leave(cx),
            "pageup" => self.log_scroll(rows.saturating_sub(1).max(1) as isize, cx),
            "pagedown" => self.log_scroll(-(rows.saturating_sub(1).max(1) as isize), cx),
            "g" | "home" => self.log_scroll_top(cx),
            "G" | "end" => self.log_scroll_bottom(cx),
            _ => {}
        }
    }

    /// Android 维护面板 Enter / 点击动作：运行当前选中动作。
    fn android_tools_run(&mut self, cx: &mut Context<Self>) {
        if let Screen::AndroidTools(tools) = &mut self.screen {
            tools.run_selected();
        }
        cx.notify();
    }

    /// Android 维护面板点击动作行：先选中再运行（与首页动作点击一致）。
    fn android_tools_click(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Screen::AndroidTools(tools) = &mut self.screen {
            tools.select(index);
            tools.run_selected();
        }
        cx.notify();
    }

    /// Android 维护面板 `r`：重跑最近一次动作（运行中拒绝并写提示）。
    fn android_tools_rerun(&mut self, cx: &mut Context<Self>) {
        if let Screen::AndroidTools(tools) = &mut self.screen {
            tools.rerun();
        }
        cx.notify();
    }

    /// Android 维护面板 `q` / Esc：返回首页（运行中返回则任务在后台收尾，busy 保持到结束）。
    fn android_tools_leave(&mut self, cx: &mut Context<Self>) {
        if matches!(self.screen, Screen::AndroidTools(_)) {
            self.clear_log_selection();
            self.screen = Screen::Home;
            self.home_note = None;
            cx.notify();
        }
    }

    /// 场景自检面板按键：输入态收字符 / Backspace / Enter 运行 / Esc 返回；
    /// 运行或结束后 `e` 改参数、`r` 重跑、`q` / Esc 返回，滚动同任务面板。
    fn scene_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event_key(event);
        let key: &str = key.as_ref();
        let editing = match &self.screen {
            Screen::Scene(scene) => scene.editing(),
            _ => return,
        };
        if editing {
            match key {
                "escape" => self.scene_leave(cx),
                "enter" => self.scene_run(cx),
                "backspace" => {
                    if let Screen::Scene(scene) = &mut self.screen {
                        scene.backspace();
                    }
                    cx.notify();
                }
                _ => {
                    // 文本输入优先读 `key_char`：Shift 大写（`key` 字段恒为小写）与
                    // 输入法结果都落在这里；控制字符（enter/tab 等）不作为可见字符插入。
                    let ch = event
                        .keystroke
                        .key_char
                        .as_deref()
                        .and_then(|text| {
                            let mut chars = text.chars();
                            match (chars.next(), chars.next()) {
                                (Some(ch), None) => Some(ch),
                                _ => None,
                            }
                        })
                        .filter(|ch| !ch.is_control());
                    if let Some(ch) = ch {
                        if let Screen::Scene(scene) = &mut self.screen {
                            scene.push_char(ch);
                        }
                        cx.notify();
                    }
                }
            }
            return;
        }
        let rows = scene_log_rows(window);
        match key {
            "e" => self.scene_edit(cx),
            "r" => self.scene_rerun(cx),
            "c" => {
                let note = match self.copy_log_selection(cx) {
                    Some(text) => format!("已复制 {} 行到剪贴板", text.lines().count()),
                    None => "未选中日志：请先在日志区拖动选择".into(),
                };
                self.show_toast(note, cx);
            }
            "q" | "escape" => self.scene_leave(cx),
            "up" | "k" => self.scene_scroll(1, cx),
            "down" | "j" => self.scene_scroll(-1, cx),
            "pageup" => self.scene_scroll(rows.saturating_sub(1).max(1) as isize, cx),
            "pagedown" => self.scene_scroll(-(rows.saturating_sub(1).max(1) as isize), cx),
            "g" | "home" => self.scene_scroll_top(cx),
            "G" | "end" => self.scene_scroll_bottom(cx),
            _ => {}
        }
    }

    /// 场景面板在输入态按 Enter：用当前参数启动后台运行。
    fn scene_run(&mut self, cx: &mut Context<Self>) {
        if let Screen::Scene(scene) = &mut self.screen {
            scene.run();
        }
        cx.notify();
    }

    /// 场景面板 `e`：回到参数输入态（运行中拒绝并在日志区提示）。
    fn scene_edit(&mut self, cx: &mut Context<Self>) {
        if let Screen::Scene(scene) = &mut self.screen {
            scene.edit();
        }
        cx.notify();
    }

    /// 场景面板 `r`：用上次参数重跑（运行中只提示，不打断当前任务）。
    fn scene_rerun(&mut self, cx: &mut Context<Self>) {
        if let Screen::Scene(scene) = &mut self.screen
            && !scene.rerun()
        {
            scene.notice(LogLevel::Warn, "场景工具运行中：完成后再重新运行（r）");
        }
        cx.notify();
    }

    /// 场景面板 `q` / Esc：返回首页（运行中返回则任务继续在后台收尾，busy 保持到结束）。
    fn scene_leave(&mut self, cx: &mut Context<Self>) {
        if matches!(self.screen, Screen::Scene(_)) {
            self.clear_log_selection();
            self.screen = Screen::Home;
            self.home_note = None;
            cx.notify();
        }
    }

    /// 场景面板滚动若干行（正数向上翻旧日志）。
    fn scene_scroll(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Screen::Scene(scene) = &mut self.screen {
            scene.scroll_by(delta);
        }
        cx.notify();
    }

    /// 场景面板回到日志顶部。
    fn scene_scroll_top(&mut self, cx: &mut Context<Self>) {
        if let Screen::Scene(scene) = &mut self.screen {
            scene.scroll_to_top();
        }
        cx.notify();
    }

    /// 场景面板回到底部（跟随最新）。
    fn scene_scroll_bottom(&mut self, cx: &mut Context<Self>) {
        if let Screen::Scene(scene) = &mut self.screen {
            scene.scroll_to_bottom();
        }
        cx.notify();
    }

    /// doctor 面板按键：滚动、`r` 重跑、`c` Android 快捷配置、`q` 返回。
    fn doctor_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let rows = view_rows(window);
        let is_android = matches!(&self.screen, Screen::Doctor(doc) if doc.is_android());
        match key {
            "r" => {
                if is_android {
                    self.try_start_android_env(cx);
                } else {
                    self.try_start_doctor(cx);
                }
            }
            "c" if is_android => {
                if let Screen::Doctor(doc) = &mut self.screen {
                    doc.quick_config_android();
                }
                cx.notify();
            }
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

    /// 配置屏按键：`i` 生成默认 rgpui.toml、`r` 重新读取、`q`/Esc 返回，滚动同 doctor。
    fn config_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let rows = view_rows(window);
        match key {
            "i" => self.config_init(cx),
            "r" => self.config_reload(cx),
            "q" | "escape" => self.config_leave(cx),
            "up" | "k" => self.config_scroll(-1, rows, cx),
            "down" | "j" => self.config_scroll(1, rows, cx),
            "pageup" => self.config_scroll(-(rows.saturating_sub(1).max(1) as isize), rows, cx),
            "pagedown" => self.config_scroll(rows.saturating_sub(1).max(1) as isize, rows, cx),
            "g" | "home" => {
                if let Screen::Config(screen) = &mut self.screen {
                    screen.scroll_to_top();
                }
                cx.notify();
            }
            "G" | "end" => {
                if let Screen::Config(screen) = &mut self.screen {
                    screen.scroll_to_bottom(rows);
                }
                cx.notify();
            }
            _ => {}
        }
    }

    /// 配置屏滚动若干行（正数向下）。
    fn config_scroll(&mut self, delta: isize, rows: usize, cx: &mut Context<Self>) {
        if let Screen::Config(screen) = &mut self.screen {
            screen.scroll_by(delta, rows);
        }
        cx.notify();
    }

    /// 重新读取当前目录项目概况（配置屏生成 / 重读后刷新首页信息卡）。
    fn refresh_project(&mut self) {
        self.project = load_project_info();
    }

    /// 配置屏 `i`：生成默认 `rgpui.toml`（已存在则拒绝覆盖，结果体现在提示行）。
    fn config_init(&mut self, cx: &mut Context<Self>) {
        let written = match &mut self.screen {
            Screen::Config(screen) => screen.init(),
            _ => false,
        };
        if written {
            self.refresh_project();
        }
        cx.notify();
    }

    /// 配置屏 `r`：重新读取生效配置（外部改了 rgpui.toml 后刷新）。
    fn config_reload(&mut self, cx: &mut Context<Self>) {
        if let Screen::Config(screen) = &mut self.screen {
            screen.reload();
            self.refresh_project();
        }
        cx.notify();
    }

    /// 配置屏 `q` / Esc：返回首页。
    fn config_leave(&mut self, cx: &mut Context<Self>) {
        if matches!(self.screen, Screen::Config(_)) {
            self.screen = Screen::Home;
            self.home_note = None;
            self.refresh_project();
            cx.notify();
        }
    }

    /// 首页视图（项目概要 + 可随视口滚动的快捷动作列表）。
    fn render_home(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let metrics = self.metrics_text(window);
        let selected = self.home_selected;
        let platform = self.home_platform;
        let actions = self.home_actions();
        let capacity = home_action_capacity(window, actions.len());
        let len = actions.len();
        let max_top = len.saturating_sub(capacity);
        // 让选中项始终留在可见窗口里；窗口变大时把偏移夹回合法范围。
        let top = if selected < self.home_scroll {
            selected
        } else if selected >= self.home_scroll + capacity {
            selected + 1 - capacity
        } else {
            self.home_scroll
        }
        .min(max_top);
        self.home_scroll = top;
        let end = (top + capacity).min(len);

        let rows: Vec<AnyElement> = actions[top..end]
            .iter()
            .enumerate()
            .map(|(offset, action)| {
                let index = top + offset;
                let (title, desc) = action.text();
                let active = index == selected;
                let bg = if active { selected_bg() } else { panel_bg() };
                let title_fg = if active { bright_fg() } else { text_fg() };
                let desc_fg = if active { bright_fg() } else { muted_fg() };
                // 选中态只用整行背景高亮 + 加粗标题表达，不画四边框：文本模式下
                // 边框字符会与文字争同一格，且随元素所在字符行相位时有时无。
                // 动作项高 2 行字符格：标题与说明各占一行，顶部对齐让首行落在
                // 第 1 个字符行、说明落在第 2 个字符行（居中会把首行挤到第 2 行）。
                div()
                    .w_full()
                    .h(px(HOME_ACTION_H))
                    .bg(bg)
                    .rounded(px(4.0))
                    .px(px(12.0))
                    .flex()
                    .items_start()
                    .gap(px(8.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.home_selected = index;
                            this.home_activate(cx);
                        }),
                    )
                    .child(
                        div()
                            .w(px(10.0))
                            .h(px(20.0))
                            .flex()
                            .items_center()
                            .text_base()
                            .text_color(if active { bright_fg() } else { accent_fg() })
                            .child(SharedString::from(if active { "▸" } else { "•" })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(if active {
                                        FontWeight::BOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(title_fg)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(SharedString::from(title)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(desc_fg)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(SharedString::from(desc)),
                            ),
                    )
                    .into_any_element()
            })
            .collect();

        // 列表超出视口时的上下剩余项提示（小终端下避免动作被静默裁掉）。
        let more = match (top > 0, end < len) {
            (true, true) => format!("↑ {top} 项 · ↓ {} 项", len - end),
            (true, false) => format!("↑ {top} 项"),
            (false, true) => format!("↓ {} 项", len - end),
            (false, false) => String::new(),
        };

        // 平台选择器：两个标签并排，选中标签高亮；Tab / ←→ 切换，也可鼠标点击。
        let platform_tabs = HomePlatform::ALL
            .iter()
            .map(|p| {
                let active = *p == platform;
                let p = *p;
                div()
                    .h(px(HOME_PLATFORM_H))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .bg(if active { selected_bg() } else { panel_bg() })
                    .text_color(if active { bright_fg() } else { muted_fg() })
                    .text_xs()
                    .font_weight(if active {
                        FontWeight::BOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .child(SharedString::from(if active { "●" } else { "○" }))
                    .child(SharedString::from(p.label()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.home_platform = p;
                            this.home_selected = 0;
                            this.home_scroll = 0;
                            this.home_note = None;
                            cx.notify();
                        }),
                    )
                    .into_any_element()
            })
            .collect::<Vec<AnyElement>>();

        let note = self.home_note.clone();
        let busy_hint = self
            .last_busy
            .as_ref()
            .filter(|busy| busy.load(Ordering::SeqCst))
            .map(|_| {
                self.parked_task
                    .as_ref()
                    .map(|task| format!("后台任务仍在运行：{}（b 查看 · x 停止）", task.title()))
                    .unwrap_or_else(|| "后台维护会话仍在运行，完成后可继续操作".into())
            });
        // 未选具体 crate 时常驻引导：workspace 根是 virtual manifest，必须先选目标。
        let target_hint = if !self.target_ready() {
            Some(
                "多目标 workspace：先选目标 crate 再热更新 / 构建（根目录不可直接构建）"
                    .to_string(),
            )
        } else {
            None
        };
        let footer_msg = note.or(busy_hint).or(target_hint);
        let cell_w = tui_cell_size().0;
        let path_row = self.home_project_row(cx, cell_w);

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(widgets::header(
                format!("rgpui 控制台 · {}", self.work_dir_name()),
                div().h(px(20.0)).flex().items_center().child(
                    div()
                        .text_xs()
                        .text_color(accent_fg())
                        .whitespace_nowrap()
                        .child(SharedString::from(format!(
                            "v{}",
                            env!("CARGO_PKG_VERSION")
                        ))),
                ),
            ))
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(px(HOME_CONTENT_GAP))
                    .px(px(2.0 * cell_w))
                    .py(px(line_h()))
                    .child(
                        // 项目概览卡：无边框，纯表面底色 + 三行整字符行文本。
                        // 带边框会被字符层折成 `┌─` / `└─` 并把首末行文字顶到框线上。
                        div()
                            .w_full()
                            .h(px(3.0 * line_h()))
                            .bg(surface_bg())
                            .rounded(px(4.0))
                            .px(px(2.0 * cell_w))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .h(px(line_h()))
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(10.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(muted_fg())
                                            .whitespace_nowrap()
                                            .child(SharedString::from("当前项目")),
                                    )
                                    .child(widgets::status(
                                        match self.project.context {
                                            ProjectContext::Root
                                            | ProjectContext::WorkspaceMember => green_fg(),
                                            ProjectContext::NoProject => amber_fg(),
                                        },
                                        match self.project.context {
                                            ProjectContext::Root => "Cargo 项目",
                                            ProjectContext::WorkspaceMember => "Workspace 子目录",
                                            ProjectContext::NoProject => "非项目目录",
                                        },
                                    )),
                            )
                            .child(path_row)
                            .child(
                                div()
                                    .h(px(line_h()))
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .text_xs()
                                    .text_color(muted_fg())
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(SharedString::from(self.project.config_note.clone())),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(HOME_PLATFORM_H))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted_fg())
                                    .whitespace_nowrap()
                                    .child(SharedString::from("目标平台")),
                            )
                            .children(platform_tabs)
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted_fg())
                                    .whitespace_nowrap()
                                    .child(SharedString::from(platform.subtitle())),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(HOME_LABEL_H))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted_fg())
                                    .child(SharedString::from(format!(
                                        "{} 动作",
                                        platform.label()
                                    ))),
                            )
                            .when(!more.is_empty(), |el| el.child(widgets::scroll_hint(more))),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(HOME_ACTION_GAP))
                            .children(rows),
                    ),
            )
            .child(
                div()
                    .h(px(HOME_FOOTER_H))
                    .w_full()
                    .flex_none()
                    .bg(panel_bg())
                    .px(px(12.0))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .child(div().h(px(20.0)).flex().items_center().when(
                        footer_msg.is_some(),
                        |el| {
                            el.child(
                                div()
                                    .text_xs()
                                    .text_color(amber_fg())
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(SharedString::from(footer_msg.unwrap_or_default())),
                            )
                        },
                    ))
                    .child(
                        div()
                            .h(px(20.0))
                            .flex()
                            .items_center()
                            .gap(px(12.0))
                            .when(!metrics.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(accent_fg())
                                        .whitespace_nowrap()
                                        .child(SharedString::from(metrics)),
                                )
                            })
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted_fg())
                                    .whitespace_nowrap()
                                    .child(SharedString::from(format!(
                                        "Tab / ←→ 切平台 · ↑↓ 选择 · Enter 执行 · F2 指标:{}",
                                        if self.runtime.is_visible() {
                                            "开"
                                        } else {
                                            "关"
                                        }
                                    ))),
                            )
                            // 底栏「q 退出」做成可点击按钮：鼠标点它直接退出，
                            // 与键盘 q 等价（此前只是纯文本，点了没反应）。
                            // 命中区填满剩余高度，避免 20px 行高里细小文字难以点中。
                            .child(
                                div()
                                    .h_full()
                                    .flex()
                                    .items_center()
                                    .text_xs()
                                    .text_color(accent_fg())
                                    .whitespace_nowrap()
                                    .px(px(4.0))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|_, _, _, cx| cx.quit()),
                                    )
                                    .child(SharedString::from("q 退出")),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// 首页当前项目路径行：支持与日志相同的字符级选择/右键复制。
    ///
    /// 文本起点固定在窗口 `x = 4 * cell_w`（内容区左右各 2 格 + 卡片左右各 2 格），
    /// 行高 = `line_h()` 且上方标题行也为 1 行，落在字符格边界上；高亮块用绝对定位
    /// 背景精确覆盖选中字符格。
    fn home_project_row(&mut self, cx: &mut Context<Self>, cell_w: f32) -> AnyElement {
        let text = self.project.dir_path.clone();
        let highlight = selection_byte_range(&text, 0, self.log_selection)
            .and_then(|range| selection_cells(&text, range))
            .map(|(before, selected)| (before as f32 * cell_w, selected as f32 * cell_w));
        let text_down = text.clone();
        let text_move = text.clone();
        let text_right = text.clone();
        div()
            .relative()
            .w_full()
            .h(px(line_h()))
            .flex()
            .items_center()
            .overflow_hidden()
            .when_some(highlight, |el, (left, width)| {
                el.child(
                    div()
                        .absolute()
                        .left(px(left))
                        .top(px(0.0))
                        .w(px(width))
                        .h(px(line_h()))
                        .bg(selected_bg()),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    let cell_w = tui_cell_size().0;
                    let base = 4.0 * cell_w;
                    let col =
                        col_from_mouse_x_base(event.position.x.as_f32(), &text_down, cell_w, base);
                    let pos = TextPos::new(0, col);
                    this.log_dragging = true;
                    let next = if event.modifiers.shift {
                        let anchor = this.log_selection.map(|sel| sel.anchor).unwrap_or(pos);
                        LogSelection::new(anchor, pos)
                    } else {
                        LogSelection::new(pos, pos)
                    };
                    this.log_selection = Some(next);
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                if !this.log_dragging {
                    return;
                }
                if !event.dragging() {
                    this.log_dragging = false;
                    return;
                }
                let cell_w = tui_cell_size().0;
                let base = 4.0 * cell_w;
                let col =
                    col_from_mouse_x_base(event.position.x.as_f32(), &text_move, cell_w, base);
                let pos = TextPos::new(0, col);
                let anchor = this.log_selection.map(|sel| sel.anchor).unwrap_or(pos);
                let next = LogSelection::new(anchor, pos);
                if this.log_selection != Some(next) {
                    this.log_selection = Some(next);
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    if this.log_selection.is_none() {
                        let cell_w = tui_cell_size().0;
                        let base = 4.0 * cell_w;
                        let col = col_from_mouse_x_base(
                            event.position.x.as_f32(),
                            &text_right,
                            cell_w,
                            base,
                        );
                        this.log_selection = Some(LogSelection::new(
                            TextPos::new(0, col),
                            TextPos::new(0, usize::MAX),
                        ));
                    }
                    this.context_menu = Some(ContextMenuState {
                        x: (event.position.x + px(4.0)).as_f32(),
                        y: (event.position.y + px(4.0)).as_f32(),
                        line: 0,
                    });
                    this.context_menu_selected = 0;
                    this.log_dragging = false;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::BOLD)
                    .text_color(bright_fg())
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(SharedString::from(text)),
            )
            .into_any_element()
    }

    /// 目标选择屏视图：workspace 根目录 + 当前平台下可用的 crate 列表。
    fn render_target(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let metrics = self.metrics_text(window);
        let platform = self.home_platform;
        let (len, selected, notice, root, entries) = {
            let Screen::Target(screen) = &mut self.screen else {
                return div().size_full().into_any_element();
            };
            (
                screen.len(),
                screen.selected(),
                screen.notice().map(str::to_string),
                screen.root().to_string_lossy().to_string(),
                (0..screen.len())
                    .filter_map(|index| {
                        screen
                            .entry_text(index)
                            .map(|(a, b)| (index, a.to_string(), b))
                    })
                    .collect::<Vec<_>>(),
            )
        };
        let rows_per_page = view_rows(window);
        let max_top = len.saturating_sub(rows_per_page);
        let top = if selected >= max_top {
            max_top
        } else {
            selected
        };
        let end = (top + rows_per_page).min(len);
        let row_els: Vec<AnyElement> = entries
            .into_iter()
            .skip(top)
            .take(end - top)
            .map(|(index, label, detail)| {
                let active = index == selected;
                div()
                    .w_full()
                    .h(px(40.0))
                    .bg(if active { selected_bg() } else { panel_bg() })
                    .rounded(px(4.0))
                    .px(px(12.0))
                    .flex()
                    .items_start()
                    .gap(px(8.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if let Screen::Target(screen) = &mut this.screen {
                                screen.select(index);
                            }
                            this.target_key("enter", cx);
                        }),
                    )
                    .child(
                        div()
                            .w(px(10.0))
                            .h(px(20.0))
                            .flex()
                            .items_center()
                            .text_base()
                            .text_color(if active { bright_fg() } else { accent_fg() })
                            .child(SharedString::from(if active { "▸" } else { "•" })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(if active {
                                        FontWeight::BOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if active { bright_fg() } else { text_fg() })
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(SharedString::from(label)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(if active { bright_fg() } else { muted_fg() })
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(SharedString::from(detail)),
                            ),
                    )
                    .into_any_element()
            })
            .collect();
        let has_notice = notice.is_some();
        let footer_hint = notice.unwrap_or_else(|| {
            "↑↓ / j k 选择 · Enter 进入目标 · q 返回 · 可先选 crate 再用工程维护添加 Android"
                .to_string()
        });
        let status = if len > 1 {
            (green_fg(), format!("{} 个 workspace 成员", len - 1))
        } else {
            (amber_fg(), "workspace 无成员 crate".to_string())
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(widgets::header(
                format!("选择目标 · {}", platform.label()),
                div()
                    .h(px(20.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(widgets::status(status.0, status.1)),
            ))
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .px(px(10.0))
                    .py(px(4.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .h(px(20.0))
                            .flex()
                            .items_center()
                            .text_xs()
                            .text_color(muted_fg())
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(SharedString::from(format!("工作区：{root}"))),
                    )
                    .children(row_els),
            )
            .child(widgets::footer(
                footer_hint,
                if has_notice { amber_fg() } else { muted_fg() },
                metrics,
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(widgets::button(
                        "q",
                        "返回",
                        ButtonKind::Warn,
                        cx.listener(|this, _, _, cx| {
                            this.screen = Screen::Home;
                            this.home_note = None;
                            cx.notify();
                        }),
                    )),
            ))
            .into_any_element()
    }

    /// 热更新面板视图。
    fn render_dev(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let metrics = self.metrics_text(window);
        let rows = view_rows(window);
        let Screen::Dev(dev) = &self.screen else {
            return div().size_full().into_any_element();
        };
        let (start, end) = dev.logs.visible_range(rows);
        let selection = self.log_selection;
        // 先克隆可见行（含绝对行号），释放对 self.screen 的借用后再建字符级元素。
        let visible: Vec<(usize, LineKind, std::sync::Arc<str>)> = dev
            .logs
            .lines()
            .iter()
            .enumerate()
            .skip(start)
            .take(end.saturating_sub(start))
            .map(|(idx, line)| (idx, line.kind, line.text.clone()))
            .collect();
        let stage = dev.stage;
        let connected = dev.connected.clone();
        let ended = dev.ended;
        let back = dev.logs.back();
        let title = dev.title.clone();
        let confirm_restart = dev.confirm_restart;

        // dev 借用已结束，这里可以安全地用 &mut self 建字符级选区元素。
        let log_rows: Vec<AnyElement> = visible
            .into_iter()
            .map(|(idx, kind, text)| self.styled_log_row_chars(kind, text, idx, selection, cx))
            .collect();

        let stage_text = stage.label();
        let (log_hints, hints_color) = if ended {
            ("会话已结束 · 按 x 退出并返回首页", amber_fg())
        } else if confirm_restart {
            ("⚠ 再按一次 shift+r 确认重启 · 其它任意键取消", amber_fg())
        } else {
            (
                "r 热更新 · shift+r 重启(二次确认) · c/Ctrl+C 复制 · m/右键 菜单 · q 返回 · x 退出 · ↑↓/j k 滚动 · 滚轮",
                muted_fg(),
            )
        };
        let conn_color = if connected.is_some() {
            green_fg()
        } else {
            muted_fg()
        };
        let conn_text = match &connected {
            Some(summary) => summary.clone(),
            None => "未连接".to_string(),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(widgets::header(
                title,
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .when(back > 0, |el| {
                        el.child(widgets::scroll_hint(format!("上翻 {back} 行 · G 回到底部")))
                    })
                    .child(widgets::status(stage_color(stage), stage_text)),
            ))
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .px(px(log_pad_x()))
                    .py(px(0.0))
                    .flex()
                    .flex_col()
                    .when(log_rows.is_empty(), |el| {
                        el.child(widgets::empty_state("等待内核事件……"))
                    })
                    .children(log_rows),
            )
            .child(widgets::footer(
                log_hints,
                hints_color,
                metrics,
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(widgets::status(conn_color, conn_text))
                    .child(widgets::button(
                        "r",
                        "热更新",
                        ButtonKind::Primary,
                        cx.listener(|this, _, _, cx| this.dev_reload(cx)),
                    ))
                    .child(widgets::button(
                        "shift+r",
                        if confirm_restart {
                            "确认重启"
                        } else {
                            "重启"
                        },
                        if confirm_restart {
                            ButtonKind::Warn
                        } else {
                            ButtonKind::Secondary
                        },
                        cx.listener(|this, _, _, cx| this.dev_restart(cx)),
                    ))
                    .child(widgets::button(
                        "c",
                        "复制所选",
                        ButtonKind::Secondary,
                        cx.listener(|this, _, _, cx| {
                            let note = match this.copy_log_selection(cx) {
                                Some(text) => {
                                    format!("已复制 {} 行到剪贴板", text.lines().count())
                                }
                                None => "未选中日志：请先在日志区拖动选择".into(),
                            };
                            this.show_toast(note, cx);
                        }),
                    ))
                    .child(widgets::button(
                        "q",
                        "返回",
                        ButtonKind::Secondary,
                        cx.listener(|this, _, _, cx| this.dev_leave(cx)),
                    ))
                    .child(widgets::button(
                        "x",
                        "退出",
                        ButtonKind::Warn,
                        cx.listener(|this, _, _, cx| this.dev_exit(cx)),
                    )),
            ))
            .into_any_element()
    }

    /// 一次性任务面板视图（如构建 Android APK）：状态条 + 可滚动日志 + 底部按钮。
    fn render_task(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let metrics = self.metrics_text(window);
        let rows = view_rows(window);
        let (title, state, back, visible) = {
            let Screen::Task(task) = &self.screen else {
                return div().size_full().into_any_element();
            };
            let (start, end) = task.logs().visible_range(rows);
            let visible: Vec<(usize, LineKind, std::sync::Arc<str>)> = task
                .logs()
                .lines()
                .iter()
                .enumerate()
                .skip(start)
                .take(end.saturating_sub(start))
                .map(|(idx, line)| (idx, line.kind, line.text.clone()))
                .collect();
            (
                task.title().to_string(),
                task.state().clone(),
                task.logs().back(),
                visible,
            )
        };
        let selection = self.log_selection;
        let log_rows: Vec<AnyElement> = visible
            .into_iter()
            .map(|(idx, kind, text)| self.styled_log_row_chars(kind, text, idx, selection, cx))
            .collect();
        let (status_text, status_color) = match &state {
            TaskState::Running => ("运行中…", accent_fg()),
            TaskState::Succeeded => ("成功", green_fg()),
            TaskState::Failed(_) => ("失败", red_fg()),
        };
        // 按钮文案写“按下去会切到的档位”，与标题里的当前档位区分开。
        let toggle_label = if self.build_release {
            "切到 Debug"
        } else {
            "切到 Release"
        };
        // 只有 APK 构建任务支持切档位；操作按钮统一放在底栏右侧，提示区只放导航与复制。
        let hints = "c/Ctrl+C 复制 · ↑↓ / j k 滚动 · PgUp PgDn 翻页 · g/G 首尾";
        let rerun_label = if title.starts_with("构建") {
            "重新构建"
        } else {
            "重新运行"
        };
        let profile = self.task_profile;
        let can_stop = self.preview_cancel.is_some() && matches!(state, TaskState::Running);

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(widgets::header(
                title,
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .when(back > 0, |el| {
                        el.child(widgets::scroll_hint(format!("上翻 {back} 行 · G 回到底部")))
                    })
                    .child(widgets::status(status_color, status_text)),
            ))
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .px(px(log_pad_x()))
                    .py(px(0.0))
                    .flex()
                    .flex_col()
                    .when(log_rows.is_empty(), |el| {
                        el.child(widgets::empty_state("等待任务输出……"))
                    })
                    .children(log_rows),
            )
            .child(widgets::footer(
                hints,
                muted_fg(),
                metrics,
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(widgets::button(
                        "r",
                        rerun_label,
                        ButtonKind::Primary,
                        cx.listener(|this, _, _, cx| this.task_rerun(cx)),
                    ))
                    .when(profile, |el| {
                        el.child(widgets::button(
                            "t",
                            toggle_label,
                            ButtonKind::Secondary,
                            cx.listener(|this, _, _, cx| this.task_toggle_profile(cx)),
                        ))
                    })
                    .when(can_stop, |el| {
                        el.child(widgets::button(
                            "x",
                            "停止",
                            ButtonKind::Warn,
                            cx.listener(|this, _, _, cx| this.task_stop(cx)),
                        ))
                    })
                    .child(widgets::button(
                        "q",
                        "返回",
                        ButtonKind::Warn,
                        cx.listener(|this, _, _, cx| this.task_leave(cx)),
                    )),
            ))
            .into_any_element()
    }

    /// Android 工程维护面板视图：四个动作（↑↓ 选择 / Enter 或点击运行）、
    /// 可滚动日志区与底栏按钮。
    fn render_android_tools(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let metrics = self.metrics_text(window);
        let rows = android_tools_log_rows(window);
        let (title, selected, notice, state, back, visible) = {
            let Screen::AndroidTools(tools) = &self.screen else {
                return div().size_full().into_any_element();
            };
            let (start, end) = match tools.task() {
                Some(task) => task.logs().visible_range(rows),
                None => (0, 0),
            };
            let visible: Vec<(usize, LineKind, std::sync::Arc<str>)> = match tools.task() {
                Some(task) => task
                    .logs()
                    .lines()
                    .iter()
                    .enumerate()
                    .skip(start)
                    .take(end.saturating_sub(start))
                    .map(|(idx, line)| (idx, line.kind, line.text.clone()))
                    .collect(),
                None => Vec::new(),
            };
            (
                tools.title().to_string(),
                tools.selected_action(),
                tools.notice().map(str::to_string),
                tools.task_state().cloned(),
                tools.task().map(|task| task.logs().back()).unwrap_or(0),
                visible,
            )
        };
        let selection = self.log_selection;
        let log_rows: Vec<AnyElement> = visible
            .into_iter()
            .map(|(idx, kind, text)| self.styled_log_row_chars(kind, text, idx, selection, cx))
            .collect();
        let (status_text, status_color) = match &state {
            None => ("待运行", accent_fg()),
            Some(TaskState::Running) => ("运行中…", accent_fg()),
            Some(TaskState::Succeeded) => ("成功", green_fg()),
            Some(TaskState::Failed(_)) => ("失败", red_fg()),
        };
        let empty_text = match &state {
            None => "选择动作后按 Enter 运行（后台执行，输出逐行回显在这里）",
            Some(TaskState::Running) => "等待任务输出……",
            Some(TaskState::Succeeded) => "任务没有输出",
            Some(TaskState::Failed(_)) => "任务失败（无输出）",
        };
        let action_rows: Vec<AnyElement> = ToolAction::ALL
            .iter()
            .enumerate()
            .map(|(index, action)| {
                let active = *action == selected;
                let bg = if active { selected_bg() } else { panel_bg() };
                let title_fg = if active { bright_fg() } else { text_fg() };
                let desc_fg = if active { bright_fg() } else { muted_fg() };
                // 动作行固定 1 行字符格高（20px），选中态用整行背景高亮；不用边框，
                // 否则文本模式下边框字符会随行位置时有时无。
                div()
                    .w_full()
                    .h(px(20.0))
                    .bg(bg)
                    .rounded(px(4.0))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| this.android_tools_click(index, cx)),
                    )
                    .child(
                        div()
                            .w(px(10.0))
                            .text_xs()
                            .text_color(if active { bright_fg() } else { accent_fg() })
                            .child(SharedString::from(if active { "▸" } else { "•" })),
                    )
                    .child(
                        div()
                            .w(px(62.0))
                            .flex_none()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(if active { bright_fg() } else { accent_fg() })
                            .whitespace_nowrap()
                            .child(SharedString::from(action.short())),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(if active {
                                FontWeight::BOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(title_fg)
                            .whitespace_nowrap()
                            .child(SharedString::from(action.label())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(desc_fg)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(SharedString::from(action.description())),
                    )
                    .into_any_element()
            })
            .collect();
        let (hints, hints_color) = match notice {
            Some(note) => (note, amber_fg()),
            None => (
                "↑↓ / j k 选动作 · Enter 运行 · r 重跑 · c/Ctrl+C 复制 · q 返回 · PgUp PgDn 滚日志"
                    .to_string(),
                muted_fg(),
            ),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(widgets::header(
                title,
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .when(back > 0, |el| {
                        el.child(widgets::scroll_hint(format!("上翻 {back} 行 · G 回到底部")))
                    })
                    .child(widgets::status(status_color, status_text)),
            ))
            .child(
                div()
                    .w_full()
                    .h(px(TOOLS_MENU_H))
                    .flex_none()
                    .px(px(10.0))
                    .py(px(20.0))
                    .flex()
                    .flex_col()
                    .children(action_rows),
            )
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .px(px(log_pad_x()))
                    .py(px(0.0))
                    .flex()
                    .flex_col()
                    .when(log_rows.is_empty(), |el| {
                        el.child(widgets::empty_state(empty_text))
                    })
                    .children(log_rows),
            )
            .child(widgets::footer(
                hints,
                hints_color,
                metrics,
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(widgets::button(
                        "Enter",
                        "运行选中",
                        ButtonKind::Primary,
                        cx.listener(|this, _, _, cx| this.android_tools_run(cx)),
                    ))
                    .child(widgets::button(
                        "r",
                        "重跑上次",
                        ButtonKind::Secondary,
                        cx.listener(|this, _, _, cx| this.android_tools_rerun(cx)),
                    ))
                    .child(widgets::button(
                        "q",
                        "返回",
                        ButtonKind::Warn,
                        cx.listener(|this, _, _, cx| this.android_tools_leave(cx)),
                    )),
            ))
            .into_any_element()
    }

    /// 场景自检面板视图：参数输入卡 + 可滚动日志区 + 底部按钮。
    fn render_scene(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let metrics = self.metrics_text(window);
        let rows = scene_log_rows(window);
        let (editing, args, state, back, visible) = {
            let Screen::Scene(scene) = &self.screen else {
                return div().size_full().into_any_element();
            };
            let visible: Vec<(usize, LineKind, std::sync::Arc<str>)> = match scene.task() {
                Some(task) => {
                    let (start, end) = task.logs().visible_range(rows);
                    task.logs()
                        .lines()
                        .iter()
                        .enumerate()
                        .skip(start)
                        .take(end.saturating_sub(start))
                        .map(|(idx, line)| (idx, line.kind, line.text.clone()))
                        .collect()
                }
                None => Vec::new(),
            };
            (
                scene.editing(),
                scene.args().to_string(),
                scene.task().map(|task| task.state().clone()),
                scene.task().map(|task| task.logs().back()).unwrap_or(0),
                visible,
            )
        };
        let selection = self.log_selection;
        let log_rows: Vec<AnyElement> = visible
            .into_iter()
            .map(|(idx, kind, text)| self.styled_log_row_chars(kind, text, idx, selection, cx))
            .collect();
        let (status_text, status_color) = if editing {
            ("编辑参数", accent_fg())
        } else {
            match state {
                Some(TaskState::Running) => ("运行中…", accent_fg()),
                Some(TaskState::Succeeded) => ("成功", green_fg()),
                Some(TaskState::Failed(_)) => ("失败", red_fg()),
                None => ("未运行", muted_fg()),
            }
        };
        let input_border = if editing { accent_fg() } else { border_color() };
        let input_fg = if editing { bright_fg() } else { text_fg() };
        let args_display = args_display(editing, &args);
        let empty_hint = if editing {
            "按 Enter 运行场景工具（默认 --list 列出已注册场景）"
        } else {
            "等待场景工具输出……"
        };
        let hints = if editing {
            "输入参数（空格分隔；含空格用引号）· Backspace 删除 · Enter 运行 · Esc 返回"
        } else {
            "e 改参数 · r 重跑 · c/Ctrl+C 复制 · q 返回 · ↑↓ / j k 滚动 · PgUp PgDn 翻页 · 滚轮"
        };
        let actions = if editing {
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(widgets::button(
                    "Esc",
                    "返回",
                    ButtonKind::Warn,
                    cx.listener(|this, _, _, cx| this.scene_leave(cx)),
                ))
                .into_any_element()
        } else {
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(widgets::button(
                    "e",
                    "编辑参数",
                    ButtonKind::Secondary,
                    cx.listener(|this, _, _, cx| this.scene_edit(cx)),
                ))
                .child(widgets::button(
                    "r",
                    "重新运行",
                    ButtonKind::Primary,
                    cx.listener(|this, _, _, cx| this.scene_rerun(cx)),
                ))
                .child(widgets::button(
                    "q",
                    "返回",
                    ButtonKind::Warn,
                    cx.listener(|this, _, _, cx| this.scene_leave(cx)),
                ))
                .into_any_element()
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(widgets::header(
                scene_screen::TITLE,
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .when(back > 0, |el| {
                        el.child(widgets::scroll_hint(format!("上翻 {back} 行 · G 回到底部")))
                    })
                    .child(widgets::status(status_color, status_text)),
            ))
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .px(px(log_pad_x()))
                    .py(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(line_h()))
                    .child(
                        div()
                            .w_full()
                            .flex_none()
                            .h(px(3.0 * line_h()))
                            .bg(surface_bg())
                            .border_1()
                            .border_color(border_color())
                            .rounded(px(4.0))
                            .px(px(10.0))
                            .py(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(0.0))
                            .child(
                                div().h(px(line_h())).flex().items_center().child(
                                    div()
                                        .text_xs()
                                        .text_color(muted_fg())
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(SharedString::from(
                                            "参数（rgpui scene 之后的部分）",
                                        )),
                                ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(px(line_h()))
                                    .bg(bg_base())
                                    .border_1()
                                    .border_color(input_border)
                                    .rounded(px(3.0))
                                    .px(px(8.0))
                                    .flex()
                                    .items_center()
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .text_base()
                                            .text_color(input_fg)
                                            .whitespace_nowrap()
                                            .child(SharedString::from(args_display)),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .w_full()
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .when(log_rows.is_empty(), |el| {
                                el.child(widgets::empty_state(empty_hint))
                            })
                            .children(log_rows),
                    ),
            )
            .child(widgets::footer(hints, muted_fg(), metrics, actions))
            .into_any_element()
    }

    /// 配置屏视图：生效配置列表 + 生成 / 重读 / 返回按钮。
    fn render_config(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let metrics = self.metrics_text(window);
        let rows_per_page = view_rows(window);
        let (total, top, slice, has_file, notice) = {
            let Screen::Config(screen) = &mut self.screen else {
                return div().size_full().into_any_element();
            };
            screen.scroll_to(screen.scroll_top(), rows_per_page);
            let total = screen.rows().len();
            let top = screen.scroll_top();
            let end = (top + rows_per_page).min(total);
            (
                total,
                top,
                screen.rows()[top..end].to_vec(),
                screen.has_project_config(),
                screen.notice().map(str::to_string),
            )
        };
        let hidden_below = total.saturating_sub(top + rows_per_page);
        let row_els: Vec<AnyElement> = slice.into_iter().map(config_row).collect();
        let (status_text, status_color) = if has_file {
            ("已读取 rgpui.toml", green_fg())
        } else {
            ("使用默认配置（无 rgpui.toml）", amber_fg())
        };
        let has_notice = notice.is_some();
        let footer_text = notice.unwrap_or_else(|| {
            "i 生成 rgpui.toml · r 重新读取 · q 返回 · ↑↓ / j k 滚动 · PgUp PgDn 翻页".to_string()
        });

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(widgets::header(
                "配置 · rgpui.toml",
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .when(hidden_below > 0, |el| {
                        el.child(widgets::scroll_hint(format!(
                            "下方还有 {hidden_below} 行 · G 到底"
                        )))
                    })
                    .child(widgets::status(status_color, status_text)),
            ))
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .px(px(10.0))
                    .py(px(4.0))
                    .flex()
                    .flex_col()
                    .when(row_els.is_empty(), |el| {
                        el.child(widgets::empty_state("没有可显示的配置项"))
                    })
                    .children(row_els),
            )
            .child(widgets::footer(
                footer_text,
                if has_notice { amber_fg() } else { muted_fg() },
                metrics,
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(widgets::button(
                        "i",
                        "生成默认 rgpui.toml",
                        ButtonKind::Primary,
                        cx.listener(|this, _, _, cx| this.config_init(cx)),
                    ))
                    .child(widgets::button(
                        "r",
                        "重新读取",
                        ButtonKind::Secondary,
                        cx.listener(|this, _, _, cx| this.config_reload(cx)),
                    ))
                    .child(widgets::button(
                        "q",
                        "返回",
                        ButtonKind::Warn,
                        cx.listener(|this, _, _, cx| this.config_leave(cx)),
                    )),
            ))
            .into_any_element()
    }

    /// doctor 检查面板视图：状态条 + 可滚动结果列表 + 底部按钮。
    fn render_doctor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let metrics = self.metrics_text(window);
        let rows_per_page = view_rows(window);
        let (slice, summary, running, aborted, total, top, title, notice, is_android) = {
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
                doc.title(),
                doc.notice().map(str::to_string),
                doc.is_android(),
            )
        };
        let (total_checks, failed) = summary;
        let (status_text, status_color) = if running {
            ("检查中…".to_string(), accent_fg())
        } else if aborted {
            ("检查中断".to_string(), amber_fg())
        } else if failed == 0 {
            (format!("全部通过（{total_checks} 项）"), green_fg())
        } else {
            (format!("{failed}/{total_checks} 项未通过"), red_fg())
        };
        let hidden_below = total.saturating_sub(top + rows_per_page);
        let row_els: Vec<AnyElement> = slice.into_iter().map(doctor_row).collect();

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(widgets::header(
                title,
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .when(hidden_below > 0, |el| {
                        el.child(widgets::scroll_hint(format!(
                            "下方还有 {hidden_below} 行 · G 到底"
                        )))
                    })
                    .child(widgets::status(status_color, status_text)),
            ))
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .px(px(10.0))
                    .py(px(4.0))
                    .flex()
                    .flex_col()
                    .when(notice.is_some(), |el| {
                        el.child(
                            div()
                                .h(px(20.0))
                                .text_xs()
                                .text_color(amber_fg())
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(SharedString::from(notice.unwrap_or_default())),
                        )
                    })
                    .when(row_els.is_empty(), |el| {
                        el.child(widgets::empty_state("等待检查结果……"))
                    })
                    .children(row_els),
            )
            .child(widgets::footer(
                if is_android {
                    "r 重检 · c 快捷配置 SDK · q 返回 · ↑↓ / j k 滚动 · g/G 首尾"
                } else {
                    "r 重新检查 · q 返回 · ↑↓ / j k 滚动 · PgUp PgDn 翻页 · g/G 首尾"
                },
                muted_fg(),
                metrics,
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(widgets::button(
                        "r",
                        "重新检查",
                        ButtonKind::Primary,
                        cx.listener(move |this, _, _, cx| {
                            if is_android {
                                this.try_start_android_env(cx);
                            } else {
                                this.try_start_doctor(cx);
                            }
                        }),
                    ))
                    .when(is_android, |el| {
                        el.child(widgets::button(
                            "c",
                            "快捷配置SDK",
                            ButtonKind::Primary,
                            cx.listener(|this, _, _, cx| {
                                if let Screen::Doctor(doc) = &mut this.screen {
                                    doc.quick_config_android();
                                }
                                cx.notify();
                            }),
                        ))
                    })
                    .child(widgets::button(
                        "q",
                        "返回",
                        ButtonKind::Warn,
                        cx.listener(|this, _, _, cx| this.doctor_leave(cx)),
                    )),
            ))
            .into_any_element()
    }

    /// 新建项目向导视图：项目名输入框 + 后台创建日志 + 底部提示/按钮。
    fn render_new_project(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let metrics = self.metrics_text(window);
        let rows = view_rows(window);
        let (editing, running, succeeded, input, notice, created, log_lines, kind) = {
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
                screen.kind(),
            )
        };
        let log_els: Vec<AnyElement> = log_lines
            .into_iter()
            .map(|(level, text)| styled_log_row(LineKind::Level(level), &text))
            .collect();
        let (status_text, status_color) = if editing {
            ("输入项目名", accent_fg())
        } else if running {
            ("创建中…", accent_fg())
        } else if succeeded {
            ("已创建", green_fg())
        } else {
            ("创建失败", red_fg())
        };
        let input_display = if editing { format!("{input}_") } else { input };
        let hint = if editing {
            "输入字母/数字/-/_（大写自动转小写） · Backspace 删除 · Enter 创建 · Esc 取消"
        } else if running {
            "正在按所选平台生成项目骨架（Cargo.toml / src，Android 另含 android/）……"
        } else {
            "Enter / q / Esc 返回首页"
        };
        let input_border = if editing { accent_fg() } else { border_color() };
        let action = if running {
            div().into_any_element()
        } else if editing {
            widgets::button(
                "Esc",
                "取消",
                ButtonKind::Warn,
                cx.listener(|this, _, _, cx| this.new_leave(cx)),
            )
        } else {
            widgets::button(
                "q",
                "返回",
                ButtonKind::Warn,
                cx.listener(|this, _, _, cx| this.new_leave(cx)),
            )
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(widgets::header(
                format!("新建项目 · {} 平台", HomePlatform::from_kind(kind).label()),
                widgets::status(status_color, status_text),
            ))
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
                            .bg(surface_bg())
                            .border_1()
                            .border_color(border_color())
                            .rounded(px(4.0))
                            .px(px(10.0))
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
                                    .h(px(28.0))
                                    .bg(bg_base())
                                    .border_1()
                                    .border_color(input_border)
                                    .rounded(px(3.0))
                                    .px(px(8.0))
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
                                .w_full()
                                .bg(surface_bg())
                                .border_1()
                                .border_color(border_color())
                                .rounded(px(4.0))
                                .px(px(10.0))
                                .py(px(6.0))
                                .child(div().text_xs().text_color(green_fg()).child(
                                    SharedString::from(format!(
                                        "下一步：cd {} 后运行 {}",
                                        created.clone().unwrap_or_default(),
                                        match kind {
                                            crate::new::ProjectKind::Android => "rgpui android dev",
                                            crate::new::ProjectKind::Desktop => "cargo run",
                                            crate::new::ProjectKind::Web => "trunk serve",
                                            crate::new::ProjectKind::Tui => "rgpui term run",
                                        }
                                    )),
                                )),
                        )
                    }),
            )
            .child(widgets::footer(hint, muted_fg(), metrics, action))
            .into_any_element()
    }
}

impl Render for Console {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = if matches!(self.screen, Screen::Home) {
            self.render_home(window, cx)
        } else if matches!(self.screen, Screen::Dev(_)) {
            self.render_dev(window, cx)
        } else if matches!(self.screen, Screen::Task(_)) {
            self.render_task(window, cx)
        } else if matches!(self.screen, Screen::AndroidTools(_)) {
            self.render_android_tools(window, cx)
        } else if matches!(self.screen, Screen::Scene(_)) {
            self.render_scene(window, cx)
        } else if matches!(self.screen, Screen::Doctor(_)) {
            self.render_doctor(window, cx)
        } else if matches!(self.screen, Screen::Config(_)) {
            self.render_config(window, cx)
        } else if matches!(self.screen, Screen::Target(_)) {
            self.render_target(window, cx)
        } else {
            self.render_new_project(window, cx)
        };
        let context_menu_open = self.context_menu.is_some();
        let toast_el = render_toast_el(self, cx);
        let menu_el = render_context_menu_el(self, cx);
        let root = div()
            .size_full()
            .relative()
            .bg(bg_base())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_scroll_wheel(cx.listener(Self::on_scroll))
            .capture_any_mouse_up(cx.listener(|this: &mut Self, _: &MouseUpEvent, _, cx| {
                if this.log_dragging {
                    this.log_dragging = false;
                    cx.notify();
                }
            }))
            .child(body);
        // 菜单打开时先铺一层透明遮罩：点击任意处关闭菜单（菜单项自身在更高层，
        // 通过 z-index 之上渲染并消费点击）。
        let root = if context_menu_open {
            root.child(div().absolute().inset_0().on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.context_menu = None;
                    cx.notify();
                }),
            ))
        } else {
            root
        };
        let root = if let Some(menu) = menu_el {
            root.child(menu)
        } else {
            root
        };
        if let Some(toast) = toast_el {
            root.child(toast)
        } else {
            root
        }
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

/// 场景参数输入框显示文本：输入态过长时保留末尾并加省略号，保证光标可见；
/// 非输入态原样显示（超宽由输入框裁剪）。
fn args_display(editing: bool, args: &str) -> String {
    const MAX_CHARS: usize = 48;
    let count = args.chars().count();
    let mut shown = if editing && count > MAX_CHARS {
        let tail: String = args.chars().skip(count - (MAX_CHARS - 1)).collect();
        format!("…{tail}")
    } else {
        args.to_string()
    };
    if editing {
        shown.push('_');
    }
    shown
}

/// 配置屏的一行：key 定宽 + 生效值自适应省略。
fn config_row((key, value): (String, String)) -> AnyElement {
    div()
        .w_full()
        .h(px(line_h()))
        .flex()
        .items_center()
        .gap(px(10.0))
        .px(px(4.0))
        .child(
            div()
                .w(px(210.0))
                .text_sm()
                .text_color(muted_fg())
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(SharedString::from(key)),
        )
        .child(
            div()
                .flex_1()
                .text_sm()
                .text_color(text_fg())
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(SharedString::from(value)),
        )
        .into_any_element()
}

/// 按来源/级别渲染一条定高日志行（dev 面板与新建项目向导共用）。
/// `selected` 为 true 时整行铺选中底色（鼠标拖拽选区）。
fn styled_log_row_selected(kind: LineKind, text: &str, selected: bool) -> AnyElement {
    let (glyph, color) = match kind {
        LineKind::Level(LogLevel::Info) => ("·", text_fg()),
        LineKind::Level(LogLevel::Ok) => ("✓", green_fg()),
        LineKind::Level(LogLevel::Warn) => ("!", amber_fg()),
        LineKind::Level(LogLevel::Error) => ("✗", red_fg()),
        LineKind::Child => (" ", muted_fg()),
    };
    div()
        .w_full()
        .h(px(line_h()))
        .flex()
        .items_center()
        .gap(px(6.0))
        .when(selected, |el| el.bg(selected_bg()))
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

/// 右上角 toast 浮层：复制等动作后的一次性反馈，对标 opencode 的 Copied 提示。
fn render_toast_el(console: &Console, cx: &mut Context<Console>) -> Option<AnyElement> {
    let toast = console.toast.clone()?;
    let panel = div()
        .absolute()
        .top(px(2.0))
        .right(px(2.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .px(px(10.0))
        .py(px(4.0))
        .bg(surface_bg())
        .border_1()
        .border_color(border_color())
        .rounded(px(2.0))
        .child(
            div()
                .text_sm()
                .text_color(green_fg())
                .child(SharedString::from("✓")),
        )
        .child(
            div()
                .text_sm()
                .text_color(bright_fg())
                .child(SharedString::from(toast.text)),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                this.toast = None;
                cx.notify();
            }),
        );
    Some(panel.into_any_element())
}

/// 日志区右键菜单浮层：复制所选 / 复制此行 / 全选 / 复制全部。
///
/// TUI 文本模式下菜单会盖在蓝色选中区上，因此用最深的 `bg_base()` 作底、
/// 亮蓝 `accent_fg()` 作整圈边框，并加一条标题行与分割线，确保菜单轮廓清晰、
/// 不被日志选中色淹没（不能只靠阴影——文本模式不渲染阴影）。
fn render_context_menu_el(console: &Console, cx: &mut Context<Console>) -> Option<AnyElement> {
    let menu = console.context_menu?;
    let selected = console.context_menu_selected;
    let rows: Vec<AnyElement> = ContextAction::ALL
        .iter()
        .enumerate()
        .map(|(i, &action)| {
            let active = i == selected;
            div()
                .w_full()
                .h(px(line_h()))
                .flex()
                .items_center()
                .gap(px(6.0))
                .px(px(8.0))
                .text_sm()
                .text_color(if active { bright_fg() } else { text_fg() })
                .when(active, |el| el.bg(selected_bg()))
                .hover(|el| el.bg(selected_bg()).text_color(bright_fg()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.run_context_action(action, menu.line, cx);
                    }),
                )
                // 行首游标：选中项始终可见，键盘导航有明确焦点。
                .child(
                    div()
                        .w(px(10.0))
                        .text_color(if active { bright_fg() } else { muted_fg() })
                        .child(SharedString::from(if active { "›" } else { " " })),
                )
                .child(SharedString::from(action.label()))
                .into_any_element()
        })
        .collect();
    let panel = div()
        .absolute()
        .left(px(menu.x))
        .top(px(menu.y))
        .w(px(180.0))
        .flex()
        .flex_col()
        // 深底 + 亮边框：对比明显，压得住底下的蓝色选中高亮。
        .bg(bg_base())
        .border_1()
        .border_color(accent_fg())
        .rounded(px(2.0))
        .child(
            div()
                .w_full()
                .h(px(line_h()))
                .flex()
                .items_center()
                .px(px(8.0))
                .bg(header_bg())
                .text_xs()
                .text_color(accent_fg())
                .child(SharedString::from("日志操作")),
        )
        .child(div().w_full().h(px(1.0)).bg(border_color()))
        .children(rows);
    Some(panel.into_any_element())
}

/// 把文本截断到指定字符数用于 toast 单行展示，超出加省略号。
fn trunc_for_toast(text: &str, max: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max {
        return text.to_string();
    }
    let mut out: String = chars[..max].iter().collect();
    out.push('…');
    out
}

/// 不带选中的日志行（新建项目向导等共用）。
fn styled_log_row(kind: LineKind, text: &str) -> AnyElement {
    styled_log_row_selected(kind, text, false)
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
        .h(px(line_h()))
        .flex()
        .items_center()
        .when(kind == RowKind::Section, |el| {
            el.bg(surface_bg()).px(px(6.0)).rounded(px(2.0))
        })
        .when(kind != RowKind::Section, |el| el.px(px(4.0)))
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
    use super::super::logbuf::{LineKind, LogBuffer};
    use super::{
        DevScreen, HomeAction, HomePlatform, ProjectContext, WHEEL_STEP, actions_for,
        detect_project, home_actions_fitting, mpsc, wheel_log_delta,
    };
    use crate::dev::DevCommand;
    use crate::output::{DevEvent, LogLevel, Stage};
    use std::sync::mpsc::Receiver;

    /// 起一个不带真实内核的会话句柄（通道对端保留在结构体里）。
    fn dummy_screen() -> DevScreen {
        let (ev_tx, ev_rx) = mpsc::channel();
        let (cmd_tx, _cmd_rx) = mpsc::channel();
        // 保留事件发送端，防止通道提前断开；字段里也持有一份。
        let screen_tx = ev_tx.clone();
        std::mem::forget(ev_tx);
        DevScreen {
            rx: ev_rx,
            cmd_tx,
            logs: LogBuffer::default(),
            stage: Stage::Preflight,
            connected: None,
            ended: false,
            title: "测试面板".into(),
            ev_tx: screen_tx,
            target_monitor: None,
            target_stats: None,
            confirm_restart: false,
            target_kind: None,
            platform: HomePlatform::Android,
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
        assert_eq!(screen.logs.lines().len(), 2);
        assert!(matches!(
            screen.logs.lines()[1].kind,
            LineKind::Level(LogLevel::Ok)
        ));
        assert_eq!(&*screen.logs.lines()[1].text, "第二行");

        screen.apply(DevEvent::Output("Compiling foo".into()));
        assert!(matches!(screen.logs.lines()[2].kind, LineKind::Child));

        screen.apply(DevEvent::Stage(Stage::Watching));
        screen.apply(DevEvent::Connected("pid 7".into()));
        assert_eq!(screen.stage, Stage::Watching);
        assert_eq!(screen.connected.as_deref(), Some("pid 7"));

        screen.apply(DevEvent::Ended(Some("boom".into())));
        assert!(screen.ended);
        assert_eq!(screen.stage, Stage::Failed);
        assert_eq!(screen.logs.lines().len(), 4);
        assert!(matches!(
            screen.logs.lines()[3].kind,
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
        assert_eq!(screen.logs.lines().len(), 0);
    }

    /// 定时排空必须把通道里已到达的事件应用到状态并报告变化（静止时返回 false）。
    #[test]
    fn drain_applies_pending_events_once() {
        let (ev_tx, ev_rx) = mpsc::channel();
        let (cmd_tx, _cmd_rx) = mpsc::channel();
        let mut screen = DevScreen {
            rx: ev_rx,
            cmd_tx,
            logs: LogBuffer::default(),
            stage: Stage::Preflight,
            connected: None,
            ended: false,
            title: "测试面板".into(),
            ev_tx: ev_tx.clone(),
            target_monitor: None,
            target_stats: None,
            confirm_restart: false,
            target_kind: None,
            platform: HomePlatform::Android,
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
        assert_eq!(screen.logs.lines().len(), 1);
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
        let mut screen = DevScreen::spawn(
            "测试会话".into(),
            HomePlatform::Android,
            busy,
            move |out, cmd_rx| {
                out.stage(Stage::Watching);
                out.log("test", LogLevel::Ok, "已接上");
                let command = cmd_rx.recv().expect("应收到界面指令");
                let _ = done_tx.send(command);
                Ok(())
            },
        );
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
            screen
                .logs
                .lines()
                .iter()
                .any(|line| line.text.as_ref() == "已接上"),
            "内核日志应进入日志区：{:?}",
            screen.logs.lines()
        );
    }

    /// 带指令接收端的会话句柄，用于验证 R 是否真的下发了 Restart。
    fn dummy_screen_with_cmd_rx() -> (DevScreen, Receiver<DevCommand>) {
        let (ev_tx, ev_rx) = mpsc::channel();
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let screen_tx = ev_tx.clone();
        std::mem::forget(ev_tx);
        let screen = DevScreen {
            rx: ev_rx,
            cmd_tx,
            logs: LogBuffer::default(),
            stage: Stage::Preflight,
            connected: None,
            ended: false,
            title: "测试面板".into(),
            ev_tx: screen_tx,
            target_monitor: None,
            target_stats: None,
            confirm_restart: false,
            target_kind: None,
            platform: HomePlatform::Android,
        };
        (screen, cmd_rx)
    }

    /// R 重启必须两段确认：首次只进入待确认态、不下发指令，再次按才真正重启。
    #[test]
    fn restart_needs_two_presses() {
        use super::RestartAction;
        let (mut screen, cmd_rx) = dummy_screen_with_cmd_rx();
        assert_eq!(screen.request_restart(), RestartAction::Armed);
        assert!(screen.confirm_restart);
        assert!(
            cmd_rx.try_recv().is_err(),
            "首次按 R 只应进入待确认态，不应下发 Restart"
        );
        assert_eq!(screen.request_restart(), RestartAction::Restarted);
        assert!(!screen.confirm_restart, "重启后应清除待确认态");
        assert_eq!(cmd_rx.try_recv().unwrap(), DevCommand::Restart);
    }

    /// 待确认态下任意其它键取消：再按 R 仍是首次，不会直接重启。
    #[test]
    fn other_key_cancels_pending_restart() {
        use super::RestartAction;
        let (mut screen, cmd_rx) = dummy_screen_with_cmd_rx();
        assert_eq!(screen.request_restart(), RestartAction::Armed);
        screen.cancel_restart_confirm();
        assert!(!screen.confirm_restart);
        assert_eq!(screen.request_restart(), RestartAction::Armed);
        assert!(
            cmd_rx.try_recv().is_err(),
            "取消后再次按 R 应重新进入待确认，而非直接重启"
        );
    }

    /// 会话已结束时 R 无效：既不进入待确认，也不下发指令。
    #[test]
    fn restart_ignored_when_ended() {
        use super::RestartAction;
        let (mut screen, cmd_rx) = dummy_screen_with_cmd_rx();
        screen.ended = true;
        assert_eq!(screen.request_restart(), RestartAction::Ignored);
        assert!(!screen.confirm_restart);
        assert!(cmd_rx.try_recv().is_err());
    }

    /// 日志选区：字符级起止锚点规范化，越界安全，复制文本按字符区间裁剪。
    #[test]
    fn log_selection_range_and_text() {
        use super::{LogSelection, TextPos};
        let pos = TextPos::new;
        let sel = LogSelection::new(pos(2, 4), pos(0, 1));
        assert_eq!(
            sel.range(),
            (pos(0, 1), pos(2, 4)),
            "起止倒序也按行列规范化"
        );
        let (lo, hi) = sel.range();
        assert!(pos(1, 0) > lo && pos(1, 0) < hi, "中间行落在选区范围内");
        assert!(pos(0, 0) < lo, "首行列 0 在选区外");
        assert!(pos(3, 0) > hi, "末行之后在选区外");

        let lines = ["第一行", "第二行", "第三行", "第四行"];
        // 单行部分选择：第 2 行「第三行」col 1..=2（含），即「三行」。
        assert_eq!(
            LogSelection::text_from(&lines, (pos(2, 1), pos(2, 2))),
            "三行"
        );
        // 跨行：首行 col 1 到行尾，中间整行，末行行首到 col 1（闭区间）。
        assert_eq!(
            LogSelection::text_from(&lines, (pos(0, 1), pos(2, 1))),
            "一行\n第二行\n第三"
        );
        // TO_END 表示整行到末尾（全选用）。
        assert_eq!(
            LogSelection::text_from(&lines, (pos(2, 0), pos(usize::MAX, usize::MAX))),
            "第三行\n第四行"
        );
    }

    /// 字符级选区按 Unicode 字符裁剪：中文/emoji 一字符算一格，不会截在 UTF-8 半字节。
    #[test]
    fn log_selection_text_is_char_boundary_safe() {
        use super::{LogSelection, TextPos};
        let lines = ["ab中c", "x🙂y"];
        assert_eq!(
            LogSelection::text_from(&lines, (TextPos::new(0, 2), TextPos::new(0, 2))),
            "中",
            "中文按一个字符裁剪"
        );
        assert_eq!(
            LogSelection::text_from(&lines, (TextPos::new(1, 1), TextPos::new(1, 1))),
            "🙂",
            "emoji 按一个字符裁剪"
        );
    }

    /// 鼠标 x 是窗口坐标：扣掉容器 1 格 + 图标 1 格 + 间距 1 格后按字符格换算；
    /// ASCII 1 格，CJK / emoji 2 格，末尾夹到字符数（不是 chars-1）。
    #[test]
    fn col_from_mouse_x_maps_window_cells_to_columns() {
        use super::col_from_mouse_x;
        let cell_w = 10.0;
        let base = 3.0 * cell_w;
        let ascii = "abcdefghij";
        assert_eq!(
            col_from_mouse_x(base - 5.0, ascii, cell_w),
            0,
            "文本左侧夹到列 0"
        );
        assert_eq!(
            col_from_mouse_x(base + 25.0, ascii, cell_w),
            2,
            "第 3 格是列 2"
        );
        assert_eq!(
            col_from_mouse_x(base + 95.0, ascii, cell_w),
            9,
            "第 10 格是列 9"
        );
        assert_eq!(
            col_from_mouse_x(base + 120.0, ascii, cell_w),
            10,
            "超出末尾夹到字符数（可选到行尾）"
        );

        // 格布局：a=0 b=1 中=2..3 c=4 🙂=5..6 d=7
        let mixed = "ab中c🙂d";
        for (x, expected) in [
            (15.0, 1),
            (25.0, 2),
            (35.0, 2),
            (45.0, 3),
            (55.0, 4),
            (65.0, 4),
            (75.0, 5),
        ] {
            assert_eq!(
                col_from_mouse_x(base + x, mixed, cell_w),
                expected,
                "偏移 {x:.0}px 应落在字符列 {expected}"
            );
        }
    }

    /// 高亮块几何：行内起点 2 格（图标 1 格 + 间距 1 格），CJK/emoji 按 2 格宽，
    /// 严格落在字符格上（与 TUI 文本层字形落格位置一致）。
    #[test]
    fn selection_highlight_span_aligns_cells() {
        use super::selection_highlight_span;
        let cell_w = 10.0;
        let text = "ab中c🙂d";
        // 「中」在字节 2..5，前面两个 ASCII 格。
        let (left, width) = selection_highlight_span(text, 2..5, cell_w).expect("应有高亮块");
        assert_eq!(left, 2.0 * cell_w + 2.0 * cell_w);
        assert_eq!(width, 2.0 * cell_w, "中文占 2 个字符格");
        // emoji 占 2 格；前面是 ab(2)+中(2)+c(1)=5 格。
        let emoji = "🙂".len();
        let start = "ab中c".len();
        let (left, width) =
            selection_highlight_span(text, start..start + emoji, cell_w).expect("应有高亮块");
        assert_eq!(left, 2.0 * cell_w + 5.0 * cell_w);
        assert_eq!(width, 2.0 * cell_w);
        // 空区间 / 非字符边界不产生高亮。
        assert!(selection_highlight_span(text, 3..3, cell_w).is_none());
        assert!(selection_highlight_span(text, 0..3, cell_w).is_none());
    }

    /// 选区 → 字节区间：中文/emoji 按字符边界换算，不截在 UTF-8 半字节上。
    #[test]
    fn selection_byte_range_is_char_boundary_safe() {
        use super::{LogSelection, TextPos, selection_byte_range};
        let text = "ab中c🙂d";
        let range = |a, b| LogSelection::new(TextPos::new(0, a), TextPos::new(0, b));
        // 单行 col 2..=3 →「中c」；字节区间须落在字符边界。
        let r = selection_byte_range(text, 0, Some(range(2, 3))).expect("应有选中区间");
        assert_eq!(&text[r], "中c");
        // 单字符 emoji（col 4）。
        let r = selection_byte_range(text, 0, Some(range(4, 4))).expect("应有选中区间");
        assert_eq!(&text[r], "🙂");
        // 到行尾（TO_END）。
        let r = selection_byte_range(text, 0, Some(range(2, usize::MAX))).expect("应有选中区间");
        assert_eq!(&text[r], "中c🙂d");
        // 非选区行返回 None。
        assert!(selection_byte_range(text, 1, Some(range(0, 3))).is_none());
        assert!(selection_byte_range(text, 0, None).is_none());
    }

    /// 挂起槽：q 返回存会话、同平台恢复、x 退出清空；平台不匹配不误恢复。
    #[test]
    fn dev_park_park_restore_exit() {
        use super::DevPark;
        let mut park = DevPark::default();
        assert!(park.is_empty());
        assert!(!park.can_restore(HomePlatform::Android));

        park.park(dummy_screen(), HomePlatform::Android);
        assert!(!park.is_empty());
        assert!(park.can_restore(HomePlatform::Android));
        assert!(!park.can_restore(HomePlatform::Desktop), "不同平台不应恢复");

        let restored = park.restore(HomePlatform::Android);
        assert!(restored.is_some(), "同平台应恢复挂起的会话");
        assert!(park.is_empty(), "恢复后槽清空");

        park.park(dummy_screen(), HomePlatform::Desktop);
        let exited = park.exit();
        assert!(exited.is_some(), "x 退出应取回会话去发 Quit");
        assert!(park.is_empty());
    }

    /// 首页快捷动作在小终端里只显示能放下的项数：80x24（480px 高）下为 6 项，
    /// 足够高时全部显示，窗口太矮至少留 1 项。
    #[test]
    fn home_actions_fitting_respects_viewport_height() {
        assert_eq!(home_actions_fitting(480.0, 8), 5);
        assert_eq!(home_actions_fitting(900.0, 8), 8);
        assert_eq!(home_actions_fitting(120.0, 8), 1);
    }

    /// rgpui 约定滚轮向上为正：向上滚日志看更旧的行（`scroll_back` 增大），
    /// 向下滚看更新的行（`scroll_back` 减小）。
    #[test]
    fn wheel_up_scrolls_toward_older_lines() {
        assert_eq!(wheel_log_delta(3.0), WHEEL_STEP as isize);
        assert_eq!(wheel_log_delta(-3.0), -(WHEEL_STEP as isize));
    }

    /// Shift+字母要还原成 `R` / `G`：rgpui 的 `key` 字段恒为小写，
    /// 否则面板里「shift+r 重启」「shift+g 滚到底」的按钮文案永远匹配不到真实按键。
    #[test]
    fn shifted_letters_normalize_to_uppercase_key_names() {
        let event = |text: &str| rgpui::KeyDownEvent {
            keystroke: rgpui::Keystroke::parse(text)
                .expect("合法按键")
                .with_simulated_ime(),
            is_held: false,
            prefer_character_input: false,
        };
        assert_eq!(super::event_key(&event("r")).as_ref(), "r");
        assert_eq!(super::event_key(&event("R")).as_ref(), "R");
        assert_eq!(super::event_key(&event("shift-g")).as_ref(), "G");
        assert_eq!(super::event_key(&event("enter")).as_ref(), "enter");
        assert_eq!(super::event_key(&event("escape")).as_ref(), "escape");
        assert_eq!(super::event_key(&event("space")).as_ref(), "space");
    }

    /// 四个平台各有专属动作，且都带通用动作（场景 / doctor / 配置 / 新建 / 退出）；
    /// 新建项目按平台映射成对应的工程骨架。
    #[test]
    fn platforms_have_distinct_actions_and_project_kinds() {
        let android = actions_for(HomePlatform::Android, true, false, true, false);
        let desktop = actions_for(HomePlatform::Desktop, true, false, true, false);
        let web = actions_for(HomePlatform::Web, true, false, true, false);
        let tui = actions_for(HomePlatform::Tui, true, false, true, false);
        assert!(android.contains(&HomeAction::AndroidDev));
        assert!(
            android.contains(&HomeAction::AndroidEnv),
            "Android 平台应有环境/设备配置入口"
        );
        assert!(desktop.contains(&HomeAction::DesktopDev));
        assert!(desktop.contains(&HomeAction::DesktopRun));
        assert!(desktop.contains(&HomeAction::DesktopBuild));
        assert_eq!(
            desktop
                .iter()
                .filter(|a| matches!(
                    a,
                    HomeAction::DesktopDev | HomeAction::DesktopRun | HomeAction::DesktopBuild
                ))
                .count(),
            3,
            "桌面端应同时提供热更新 / cargo run / cargo build 三个入口"
        );
        assert!(web.contains(&HomeAction::WebBuild) && web.contains(&HomeAction::WebPreview));
        assert!(tui.contains(&HomeAction::TuiBuild));
        assert!(!tui.iter().any(|action| action.text().0.contains("示例")));
        assert!(android.contains(&HomeAction::AndroidRun));
        for list in [&android, &desktop, &web, &tui] {
            assert!(list.contains(&HomeAction::NewProject));
            assert!(list.contains(&HomeAction::Quit));
        }
        assert_eq!(HomePlatform::ALL.len(), 4);
        // 平台循环：next 一圈回到原点，prev 是 next 的逆。
        for p in HomePlatform::ALL {
            assert_eq!(p.next().prev(), p);
        }
        assert_eq!(
            crate::new::ProjectKind::Web,
            HomePlatform::Web.project_kind()
        );
        assert_eq!(
            crate::new::ProjectKind::Tui,
            HomePlatform::Tui.project_kind()
        );
    }

    /// 场景参数过长时输入态只保留末尾（带省略号与光标），非输入态原样返回。
    #[test]
    fn args_display_keeps_tail_and_cursor_while_editing() {
        assert_eq!(super::args_display(true, "--list"), "--list_");
        assert_eq!(super::args_display(false, "--list"), "--list");
        let long = format!("--scene hello {}", "x".repeat(60));
        let shown = super::args_display(true, &long);
        assert!(shown.starts_with('…'), "过长应加省略号：{shown}");
        assert!(shown.ends_with("_"), "输入态应带光标：{shown}");
        assert_eq!(shown.chars().count(), 49, "省略号 + 47 字符 + 光标");
        assert!(shown.contains("xxxx"), "应保留参数末尾");
    }

    /// 非项目目录下只保留不依赖工程的动作，四个平台都不会摆出无效入口。
    #[test]
    fn actions_without_project_are_filtered() {
        for platform in HomePlatform::ALL {
            let list = actions_for(platform, false, false, true, false);
            assert!(
                list.iter().all(|action| !action.needs_project()),
                "{platform:?} 非项目列表不应含依赖工程的动作：{list:?}"
            );
            // 通用动作里 doctor / 配置 / 新建 / 退出与工程无关，仍要保留。
            assert!(list.contains(&HomeAction::Doctor));
            assert!(list.contains(&HomeAction::Config));
            assert!(list.contains(&HomeAction::NewProject));
            assert!(list.contains(&HomeAction::Quit));
        }
        // 依赖工程的动作分类：dev / run / build / tools / scene 都在内。
        assert!(HomeAction::AndroidDev.needs_project());
        assert!(HomeAction::AndroidRun.needs_project());
        assert!(HomeAction::AndroidBuild.needs_project());
        assert!(HomeAction::DesktopDev.needs_project());
        assert!(HomeAction::DesktopRun.needs_project());
        assert!(HomeAction::WebBuild.needs_project());
        assert!(HomeAction::TuiBuild.needs_project());
        assert!(HomeAction::Scene.needs_project());
        assert!(!HomeAction::Doctor.needs_project());
    }

    /// 多目标 workspace 未选具体 crate：过滤掉所有依赖具体目标的动作，
    /// 把「选择目标 crate」置顶作为引导；通用动作（不依赖工程）仍保留。
    #[test]
    fn actions_require_target_before_dev_build() {
        for platform in HomePlatform::ALL {
            let list = actions_for(platform, true, true, false, false);
            assert_eq!(
                list.first(),
                Some(&HomeAction::SelectTarget),
                "{platform:?} 未选目标时选择目标应置顶"
            );
            assert!(
                list.iter().all(|action| !action.needs_target()),
                "{platform:?} 未选目标时不应含依赖具体 crate 的动作：{list:?}"
            );
            assert!(list.contains(&HomeAction::Doctor));
            assert!(list.contains(&HomeAction::NewProject));
            // 选中目标后 dev/build 恢复，选择目标退居其后。
            let ready = actions_for(platform, true, true, true, true);
            assert!(
                ready.iter().any(|action| action.needs_target()),
                "{platform:?} 选目标后应恢复平台动作：{ready:?}"
            );
            assert!(
                !ready.contains(&HomeAction::NewProject),
                "进入目标上下文应隐藏新建项目"
            );
            assert!(ready.contains(&HomeAction::SelectTarget));
        }
        // needs_target 分类：dev / build / tools 在内，示例 / 通用动作不在。
        for action in [
            HomeAction::AndroidDev,
            HomeAction::AndroidRun,
            HomeAction::AndroidBuild,
            HomeAction::AndroidTools,
            HomeAction::DesktopDev,
            HomeAction::DesktopRun,
            HomeAction::DesktopBuild,
            HomeAction::WebBuild,
            HomeAction::WebPreview,
            HomeAction::TuiBuild,
        ] {
            assert!(action.needs_target(), "{action:?} 应依赖具体目标");
        }
        for action in [
            HomeAction::Scene,
            HomeAction::SelectTarget,
            HomeAction::AndroidEnv,
            HomeAction::Doctor,
            HomeAction::Config,
            HomeAction::NewProject,
            HomeAction::Quit,
        ] {
            assert!(!action.needs_target(), "{action:?} 不应依赖具体目标");
        }
    }

    /// 项目检测：当前目录有 Cargo.toml → Root；祖先有 workspace → WorkspaceMember；
    /// 都没有 → NoProject。全部在临时目录里做，不碰真实工程。
    #[test]
    fn detect_project_classifies_three_contexts() {
        let base =
            std::env::temp_dir().join(format!("rgpui-detect-project-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let sub = base.join("crates").join("member");
        std::fs::create_dir_all(&sub).unwrap();

        // 空目录：既无 Cargo.toml 也无 workspace。
        let (ctx, _) = detect_project(&sub);
        assert_eq!(ctx, ProjectContext::NoProject);

        // 祖先 Cargo.toml 声明 workspace → 子目录算工程内。
        std::fs::write(
            base.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\n",
        )
        .unwrap();
        let (ctx, root) = detect_project(&sub);
        assert_eq!(ctx, ProjectContext::WorkspaceMember);
        assert!(root.is_some());

        // 当前目录自己有 Cargo.toml → 项目根，即便祖先也是 workspace。
        std::fs::write(sub.join("Cargo.toml"), "[package]\nname = \"member\"\n").unwrap();
        let (ctx, _) = detect_project(&sub);
        assert_eq!(ctx, ProjectContext::Root);

        // 祖先有 Cargo.toml 但不是 workspace → 非项目（cargo 在那里跑不起来）。
        let plain = base.join("plain");
        std::fs::create_dir_all(plain.join("child")).unwrap();
        std::fs::write(plain.join("Cargo.toml"), "[package]\nname = \"plain\"\n").unwrap();
        let (ctx, _) = detect_project(&plain.join("child"));
        assert_eq!(ctx, ProjectContext::NoProject);

        let _ = std::fs::remove_dir_all(&base);
    }
}
