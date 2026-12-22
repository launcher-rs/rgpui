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

use anyhow::Result;
use rgpui::prelude::FluentBuilder as _;
use rgpui::{
    AnyElement, App, AppContext as _, Context, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, Modifiers, MouseButton, ParentElement, PlatformInput, Render, Rgba,
    ScrollDelta, ScrollWheelEvent, SharedString, Styled, TouchPhase, Window, div, point, px,
};
use rgpui_tui::application;

use super::android_tools::{AndroidToolsScreen, ToolAction};
use super::auto_keys::{self, AutoStep};
use super::config_screen::ConfigScreen;
use super::doctor::{DoctorScreen, RowKind};
use super::logbuf::{LineKind, LogBuffer, LogLine};
use super::new_project::NewProjectScreen;
use super::runtime::RuntimeMonitor;
use super::scene::{self as scene_screen, SceneScreen};
use super::target::TargetScreen;
use super::target_monitor::TargetMonitor;
use super::task::{TaskRecipe, TaskScreen, TaskState};
use super::theme::{
    LINE_H, accent_fg, amber_fg, bg_base, border_color, bright_fg, green_fg, muted_fg, panel_bg,
    red_fg, selected_bg, surface_bg, text_fg,
};
use super::widgets::{self, ButtonKind};
use super::workspace::{DevTarget, discover_targets};
use crate::config::Config;
use crate::dev::{DevCommand, android_serve, serve};
use crate::output::{ChannelOutput, DevEvent, LogLevel, Output, Stage};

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

/// 注册 SIGINT / SIGTERM 处理器，让 Ctrl+C 与外部终止请求走正常退出路径
/// （退出码 0），而不是让默认处理器直接结束进程留下 0xffffffff。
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
    /// 构建 Android APK。
    AndroidBuild,
    /// Android 工程维护。
    AndroidTools,
    /// Android 环境查看 / 快捷配置（SDK / NDK / 设备 / 模拟器）。
    AndroidEnv,
    /// 桌面热更新开发（dev serve）。
    DesktopDev,
    /// 构建桌面可执行文件（cargo build）。
    DesktopBuild,
    /// 构建 Web/WASM 产物（trunk build）。
    WebBuild,
    /// 本地预览 Web 工程（trunk serve）。
    WebPreview,
    /// 构建 TUI 应用（cargo build，隔离 target/tui）。
    TuiBuild,
    /// 列出 rgpui-tui 自带示例。
    TuiExamples,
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
                | Self::AndroidBuild
                | Self::AndroidTools
                | Self::DesktopDev
                | Self::DesktopBuild
                | Self::WebBuild
                | Self::WebPreview
                | Self::TuiBuild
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
                | Self::AndroidBuild
                | Self::AndroidTools
                | Self::DesktopDev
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
            Self::DesktopBuild => ("构建可执行文件", "后台跑 cargo build（本机桌面程序）"),
            Self::WebBuild => ("构建 WASM", "后台跑 trunk build（生成 dist/ 静态站点）"),
            Self::WebPreview => (
                "本地预览（trunk serve）",
                "后台启动 trunk serve，浏览器打开 127.0.0.1:8080 预览",
            ),
            Self::TuiBuild => ("构建 TUI", "后台跑 cargo build（产物隔离到 target/tui）"),
            Self::TuiExamples => ("终端示例列表", "列出 rgpui-tui 自带示例及运行命令"),
            Self::Scene => (
                "场景自检（scene）",
                "输入参数（默认 --list 列出场景）后台跑 rgpui scene 自检",
            ),
            Self::SelectTarget => (
                "选择目标 crate",
                "workspace 里选一个 crate 作为工作目录，后续热更新 / 构建作用于它",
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
            HomeAction::AndroidBuild,
            HomeAction::AndroidTools,
            HomeAction::AndroidEnv,
        ],
        HomePlatform::Desktop => vec![HomeAction::DesktopDev, HomeAction::DesktopBuild],
        HomePlatform::Web => vec![HomeAction::WebBuild, HomeAction::WebPreview],
        HomePlatform::Tui => vec![HomeAction::TuiBuild, HomeAction::TuiExamples],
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

/// 把按键归一成大小写敏感的名字：rgpui 会把 Shift+字母规范成
/// `key = "r" + modifiers.shift = true`，而面板按钮文案写的是 `R` / `G`，
/// 所以判定前先还原 Shift 大写，否则 `R 重启` 与 `G 滚到底` 永远不会触发。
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
/// 标题栏与底栏各占 1 个字符行（40px），再扣列表区上下内边距与余量 28px。
fn view_rows(window: &Window) -> usize {
    let viewport_h = window.viewport_size().height.as_f32();
    ((((viewport_h - 68.0).max(0.0)) / LINE_H).floor().max(1.0)) as usize
}

/// 场景自检面板日志区能放下的行数：在 [`view_rows`] 基础上再扣掉顶部参数输入卡。
fn scene_log_rows(window: &Window) -> usize {
    let viewport_h = window.viewport_size().height.as_f32();
    ((((viewport_h - 68.0 - SCENE_INPUT_H).max(0.0)) / LINE_H)
        .floor()
        .max(1.0)) as usize
}

/// Android 工程维护面板日志区能放下的行数：在 [`view_rows`] 基础上再扣掉顶部动作菜单。
fn android_tools_log_rows(window: &Window) -> usize {
    let viewport_h = window.viewport_size().height.as_f32();
    ((((viewport_h - 68.0 - TOOLS_MENU_H).max(0.0)) / LINE_H)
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
            }
            DevEvent::TargetStats(sample) => self.target_stats = Some(sample),
            DevEvent::Ended(error) => {
                self.ended = true;
                self.target_monitor = None;
                self.target_stats = None;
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
    screen: Screen,
    /// 上一会话的工作线程是否仍在收尾（避免同时跑两个内核抢设备/状态目录）。
    last_busy: Option<Arc<AtomicBool>>,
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
                // Ctrl+C / SIGTERM：走正常退出（退出码 0），不让默认信号处理器
                // 粗暴结束进程留下 0xffffffff。signal handler 只置位，这里做优雅退出。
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
            screen: Screen::Home,
            last_busy: None,
            build_release: false,
            runtime: RuntimeMonitor::new(),
            preview_cancel: None,
            task_profile: false,
            workspace_root,
            targets,
            active_target: None,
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

    /// 是否值得显示「选择目标 crate」动作：workspace 里有 2 个以上可运行目标。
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

    /// 状态栏指标文本：显示**目标应用**的 CPU / 内存（仅在 dev 面板连上目标后），
    /// 绘制耗时取 `Window::frame_stats()` 的平均值（CPU 侧布局 + 场景构建）。
    /// 首页等无目标应用的面板不显示任何指标——不看控制台自己。
    fn metrics_text(&self, window: &Window) -> String {
        let target = match &self.screen {
            Screen::Dev(dev) => dev.target_stats(),
            _ => None,
        };
        self.runtime.bar_text(target, window.frame_stats().avg_ms)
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
        // 目标应用采样在后台线程进行，结果经 DevEvent::TargetStats 由 drain 消费；
        // 这里不再轮询控制台自身进程。
        if changed {
            cx.notify();
        }
    }

    /// 键盘输入：各屏幕有各自的一套按键。
    ///
    /// `event_key` 会把 Shift+字母归一成大写（`R` / `G`），与面板按钮上的文案一致；
    /// 需要原始字符的文本输入（场景参数、项目名）继续读 `event` 里的 `key_char`。
    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event_key(event);
        let key: &str = key.as_ref();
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
                self.home_note = None;
                cx.notify();
            }
            "enter" | "l" | "space" => self.home_activate(cx),
            "q" | "escape" => cx.quit(),
            _ => {}
        }
    }

    fn home_activate(&mut self, cx: &mut Context<Self>) {
        let list = self.home_actions();
        let Some(action) = list.get(self.home_selected).copied() else {
            return;
        };
        match action {
            HomeAction::AndroidDev => self.try_start_dev(cx),
            HomeAction::AndroidBuild => self.try_start_build(cx),
            HomeAction::AndroidTools => self.try_start_android_tools(cx),
            HomeAction::AndroidEnv => self.try_start_android_env(cx),
            HomeAction::DesktopDev => self.try_start_desktop(cx),
            HomeAction::DesktopBuild => self.try_start_desktop_build(cx),
            HomeAction::WebBuild => self.try_start_web_build(cx),
            HomeAction::WebPreview => self.try_start_web_preview(cx),
            HomeAction::TuiBuild => self.try_start_tui_build(cx),
            HomeAction::TuiExamples => self.try_start_tui_examples(cx),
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
            self.home_note = Some("后台会话仍在运行（构建或热更新进行中），完成后再试".into());
            cx.notify();
            return false;
        }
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
        let recipe: TaskRecipe = Arc::new(|out| {
            let mut cmd = std::process::Command::new("cargo");
            cmd.args(["build", "--color", "never"]);
            cmd.env("CARGO_TARGET_DIR", "target/tui");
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

    /// 列出 rgpui-tui 自带示例：后台跑 `rgpui term examples`，输出回显到日志区。
    fn try_start_tui_examples(&mut self, cx: &mut Context<Self>) {
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("rgpui"));
        let recipe: TaskRecipe = Arc::new(move |out| {
            let mut cmd = std::process::Command::new(&exe);
            cmd.args(["term", "examples"]);
            let status = crate::output::run_command(&mut cmd, out)?;
            if !status.success() {
                anyhow::bail!("rgpui term examples 退出码：{status}");
            }
            Ok(())
        });
        let busy = Arc::new(AtomicBool::new(false));
        let title = "终端示例列表（rgpui-tui）".to_string();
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

    /// 面板里 `R`：重启应用。
    fn dev_restart(&mut self, cx: &mut Context<Self>) {
        if let Screen::Dev(dev) = &mut self.screen {
            if dev.ended {
                dev.push_system(LogLevel::Warn, "会话已结束：按 q 返回首页后重新进入");
            } else if dev.cmd_tx.send(DevCommand::Restart).is_ok() {
                dev.push_system(LogLevel::Info, "→ 已请求：重启应用（R）");
                dev.logs.scroll_to_bottom();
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

    /// 任务面板按键：`r` 重跑、`t` 切换 Android 构建档位、`q`/Esc 返回，滚动同日志面板。
    fn task_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let rows = view_rows(window);
        match key {
            "r" => self.task_rerun(cx),
            "t" if self.task_profile => self.task_toggle_profile(cx),
            "q" | "escape" => self.task_leave(cx),
            "up" | "k" => self.log_scroll(1, cx),
            "down" | "j" => self.log_scroll(-1, cx),
            "pageup" => self.log_scroll(rows.saturating_sub(1).max(1) as isize, cx),
            "pagedown" => self.log_scroll(-(rows.saturating_sub(1).max(1) as isize), cx),
            "g" | "home" => self.log_scroll_top(cx),
            "G" | "end" => self.log_scroll_bottom(cx),
            _ => {}
        }
    }

    /// 任务面板 `r`：重跑同一任务（清空旧日志）；运行中只记一条提示。
    fn task_rerun(&mut self, cx: &mut Context<Self>) {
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

    /// 任务面板 `q` / Esc：返回首页；预览这类长驻任务置取消标志停掉子进程，
    /// busy 标记保留到后台线程真正结束后才清。
    fn task_leave(&mut self, cx: &mut Context<Self>) {
        if matches!(self.screen, Screen::Task(_)) {
            if let Some(cancel) = self.preview_cancel.take() {
                cancel.store(true, Ordering::SeqCst);
            }
            self.screen = Screen::Home;
            self.home_note = None;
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
            .map(|_| "后台会话仍在运行…");
        // 未选具体 crate 时常驻引导：workspace 根是 virtual manifest，必须先选目标。
        let target_hint = if !self.target_ready() {
            Some(
                "多目标 workspace：先选目标 crate 再热更新 / 构建（根目录不可直接构建）"
                    .to_string(),
            )
        } else {
            None
        };
        let footer_msg = note.or(busy_hint.map(str::to_string)).or(target_hint);

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(widgets::header(
                "rgpui 控制台",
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
                    .p(px(HOME_CONTENT_PAD))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(px(HOME_CONTENT_GAP))
                    .child(
                        // 项目概览卡：无边框，纯表面底色 + 三行整字符行文本。
                        // 带边框会被字符层折成 `┌─` / `└─` 并把首末行文字顶到框线上。
                        div()
                            .w_full()
                            .h(px(HOME_CARD_H))
                            .bg(surface_bg())
                            .rounded(px(4.0))
                            .px(px(12.0))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .h(px(20.0))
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
                            .child(
                                div()
                                    .h(px(20.0))
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .text_base()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(bright_fg())
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(SharedString::from(self.project.dir_path.clone())),
                            )
                            .child(
                                div()
                                    .h(px(20.0))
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
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(SharedString::from(format!(
                                        "Tab / ←→ 切平台 · ↑↓ 选择 · Enter 执行 · F2 指标:{} · q 退出",
                                        if self.runtime.is_visible() {
                                            "开"
                                        } else {
                                            "关"
                                        }
                                    ))),
                            ),
                    ),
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
            "↑↓ / j k 选择 · Enter 进入目标 · q 返回 · 切换后热更新 / 构建作用于该 crate"
                .to_string()
        });
        let status = if len > 1 {
            (green_fg(), format!("{} 个可选目标", len - 1))
        } else {
            (amber_fg(), "当前平台无可用 crate".to_string())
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
        let log_rows: Vec<AnyElement> = dev
            .logs
            .lines()
            .iter()
            .skip(start)
            .take(end.saturating_sub(start))
            .map(log_row)
            .collect();
        let stage = dev.stage;
        let connected = dev.connected.clone();
        let ended = dev.ended;
        let back = dev.logs.back();
        let title = dev.title.clone();

        let stage_text = stage.label();
        let (log_hints, hints_color) = if ended {
            ("会话已结束 · 按 q 返回首页", amber_fg())
        } else {
            (
                "r 热更新 · R 重启 · q 返回 · ↑↓ / j k 滚动 · PgUp PgDn 翻页 · 滚轮",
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
                    .px(px(10.0))
                    .py(px(4.0))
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
                        "R",
                        "重启",
                        ButtonKind::Secondary,
                        cx.listener(|this, _, _, cx| this.dev_restart(cx)),
                    ))
                    .child(widgets::button(
                        "q",
                        "返回",
                        ButtonKind::Warn,
                        cx.listener(|this, _, _, cx| this.dev_leave(cx)),
                    )),
            ))
            .into_any_element()
    }

    /// 一次性任务面板视图（如构建 Android APK）：状态条 + 可滚动日志 + 底部按钮。
    fn render_task(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let metrics = self.metrics_text(window);
        let rows = view_rows(window);
        let (title, state, back, log_rows) = {
            let Screen::Task(task) = &self.screen else {
                return div().size_full().into_any_element();
            };
            let (start, end) = task.logs().visible_range(rows);
            let log_rows: Vec<AnyElement> = task
                .logs()
                .lines()
                .iter()
                .skip(start)
                .take(end.saturating_sub(start))
                .map(log_row)
                .collect();
            (
                task.title().to_string(),
                task.state().clone(),
                task.logs().back(),
                log_rows,
            )
        };
        let (status_text, status_color) = match state {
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
        // 只有 APK 构建任务支持切档位；Web/TUI 任务底栏不显示 t 按钮。
        let hints = if self.task_profile {
            "r 重新构建 · t 切档位 · q 返回 · ↑↓ / j k 滚动 · PgUp PgDn 翻页 · 滚轮"
        } else {
            "r 重新运行 · q 返回 · ↑↓ / j k 滚动 · PgUp PgDn 翻页 · 滚轮"
        };
        let profile = self.task_profile;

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
                    .px(px(10.0))
                    .py(px(4.0))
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
                        "重新构建",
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
        let (title, selected, notice, state, back, log_rows) = {
            let Screen::AndroidTools(tools) = &self.screen else {
                return div().size_full().into_any_element();
            };
            let (start, end) = match tools.task() {
                Some(task) => task.logs().visible_range(rows),
                None => (0, 0),
            };
            let log_rows: Vec<AnyElement> = match tools.task() {
                Some(task) => task
                    .logs()
                    .lines()
                    .iter()
                    .skip(start)
                    .take(end.saturating_sub(start))
                    .map(log_row)
                    .collect(),
                None => Vec::new(),
            };
            (
                tools.title().to_string(),
                tools.selected_action(),
                tools.notice().map(str::to_string),
                tools.task_state().cloned(),
                tools.task().map(|task| task.logs().back()).unwrap_or(0),
                log_rows,
            )
        };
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
                "↑↓ / j k 选动作 · Enter 运行 · r 重跑 · q 返回 · PgUp PgDn 滚日志".to_string(),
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
                    .px(px(10.0))
                    .py(px(4.0))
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
        let (editing, args, state, back, log_rows) = {
            let Screen::Scene(scene) = &self.screen else {
                return div().size_full().into_any_element();
            };
            let log_rows: Vec<AnyElement> = match scene.task() {
                Some(task) => {
                    let (start, end) = task.logs().visible_range(rows);
                    task.logs()
                        .lines()
                        .iter()
                        .skip(start)
                        .take(end.saturating_sub(start))
                        .map(log_row)
                        .collect()
                }
                None => Vec::new(),
            };
            (
                scene.editing(),
                scene.args().to_string(),
                scene.task().map(|task| task.state().clone()),
                scene.task().map(|task| task.logs().back()).unwrap_or(0),
                log_rows,
            )
        };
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
            "e 改参数 · r 重跑 · q 返回 · ↑↓ / j k 滚动 · PgUp PgDn 翻页 · 滚轮"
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
                    .px(px(12.0))
                    .py(px(4.0))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .w_full()
                            .flex_none()
                            .bg(surface_bg())
                            .border_1()
                            .border_color(border_color())
                            .rounded(px(4.0))
                            .px(px(10.0))
                            .py(px(6.0))
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div().h(px(20.0)).flex().items_center().child(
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
                                    .h(px(28.0))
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
                            .px(px(2.0))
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
        let input_display = if editing {
            format!("{input}▏")
        } else {
            input
        };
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
        shown.push('▏');
    }
    shown
}

/// 配置屏的一行：key 定宽 + 生效值自适应省略。
fn config_row((key, value): (String, String)) -> AnyElement {
    div()
        .w_full()
        .h(px(LINE_H))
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
    use crate::output::{DevEvent, LogLevel, Stage};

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
        assert_eq!(screen.logs.lines()[1].text, "第二行");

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
            screen.logs.lines().iter().any(|line| line.text == "已接上"),
            "内核日志应进入日志区：{:?}",
            screen.logs.lines()
        );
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
    /// 否则面板里「R 重启」「G 滚到底」的按钮文案永远匹配不到真实按键。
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
        assert!(web.contains(&HomeAction::WebBuild) && web.contains(&HomeAction::WebPreview));
        assert!(tui.contains(&HomeAction::TuiBuild) && tui.contains(&HomeAction::TuiExamples));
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
        assert_eq!(super::args_display(true, "--list"), "--list▏");
        assert_eq!(super::args_display(false, "--list"), "--list");
        let long = format!("--scene hello {}", "x".repeat(60));
        let shown = super::args_display(true, &long);
        assert!(shown.starts_with('…'), "过长应加省略号：{shown}");
        assert!(shown.ends_with("▏"), "输入态应带光标：{shown}");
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
        // 依赖工程的动作分类：dev / build / tools / scene 都在内，tui 示例不在。
        assert!(HomeAction::AndroidDev.needs_project());
        assert!(HomeAction::AndroidBuild.needs_project());
        assert!(HomeAction::DesktopDev.needs_project());
        assert!(HomeAction::WebBuild.needs_project());
        assert!(HomeAction::TuiBuild.needs_project());
        assert!(HomeAction::Scene.needs_project());
        assert!(!HomeAction::TuiExamples.needs_project());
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
                ready.iter().any(|action| action.needs_target())
                    || platform == HomePlatform::Tui && ready.contains(&HomeAction::TuiExamples),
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
            HomeAction::AndroidBuild,
            HomeAction::AndroidTools,
            HomeAction::DesktopDev,
            HomeAction::DesktopBuild,
            HomeAction::WebBuild,
            HomeAction::WebPreview,
            HomeAction::TuiBuild,
        ] {
            assert!(action.needs_target(), "{action:?} 应依赖具体目标");
        }
        for action in [
            HomeAction::Scene,
            HomeAction::TuiExamples,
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
