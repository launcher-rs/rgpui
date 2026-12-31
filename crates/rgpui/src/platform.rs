//! 平台抽象层：定义 `Platform` trait 和 `PlatformWindow` trait，供各平台 crate 实现。

mod app_menu;
mod keyboard;
mod keystroke;

/// 用于配置父窗口锚定弹出窗口的类型，如下拉菜单、弹出菜单和工具提示。
pub mod popup;

#[cfg(all(
    any(test, feature = "test-support"),
    any(
        target_os = "windows",
        target_os = "linux",
        target_os = "macos",
        target_family = "wasm"
    )
))]
mod threaded_dispatcher;

/// Linux 面板窗口的参数 —— Wayland 直接映射成 layer-shell 请求，
/// X11 映射成 DOCK 窗口 + EWMH strut，所以两个后端都要能用这些类型。
#[cfg(target_os = "linux")]
pub mod layer_shell;

#[cfg(any(test, feature = "test-support"))]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
// 测试支撑模块：断言失败就该炸（同 clippy.toml 的 allow-*-in-tests 口径）
mod test;

#[cfg(all(target_os = "macos", any(test, feature = "test-support")))]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
// 测试支撑模块：断言失败就该炸（同 clippy.toml 的 allow-*-in-tests 口径）
mod visual_test;

#[cfg(all(
    feature = "screen-capture",
    any(target_os = "windows", target_os = "linux", target_os = "freebsd",)
))]
pub mod scap_screen_capture;

#[cfg(all(
    any(target_os = "windows", target_os = "linux"),
    feature = "screen-capture"
))]
pub(crate) type PlatformScreenCaptureFrame = scap::frame::Frame;
#[cfg(not(feature = "screen-capture"))]
pub(crate) type PlatformScreenCaptureFrame = ();
#[cfg(all(target_os = "macos", feature = "screen-capture"))]
pub(crate) type PlatformScreenCaptureFrame = core_video::image_buffer::CVImageBuffer;

use crate::menu::NativeMenu;
use crate::rgpui_util;
use crate::scheduler::Instant;
pub use crate::scheduler::RunnableMeta;
use crate::{
    Action, AnyWindowHandle, App, AsyncWindowContext, BackgroundExecutor, Bounds,
    DEFAULT_WINDOW_SIZE, DevicePixels, DispatchEventResult, Font, FontId, FontMetrics, FontRun,
    ForegroundExecutor, GlyphId, GpuDeviceInfo, GpuSpecs, Hsla, ImageSource, Keymap, LineLayout,
    Pixels, PlatformInput, Point, Priority, RenderGlyphParams, RenderImage, RenderImageParams,
    RenderSvgParams, Scene, ShapedGlyph, ShapedRun, SharedString, Size, SvgRenderer,
    SystemWindowTab, Task, Window, WindowControlArea, hash, point, px, size,
};
use crate::{Tray, TrayIconEvent, TrayMenuItem};
use anyhow::Result;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
use anyhow::bail;
use async_task::Runnable;
use futures::channel::oneshot;
#[cfg(any(test, feature = "test-support"))]
use image::RgbaImage;
use image::codecs::gif::GifDecoder;
use image::{AnimationDecoder as _, Frame};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use schemars::JsonSchema;
use seahash::SeaHasher;
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use std::borrow::Cow;
use std::hash::{Hash, Hasher};
use std::io::Cursor;
use std::ops;
use std::time::Duration;
use std::{
    any::Any,
    fmt::{self, Debug},
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};
use strum::EnumIter;
use uuid::Uuid;

/// 内部不变量：值为 `None` 说明前提被破坏（类型不符、状态缺失等），必须立刻暴露。
///
/// 统一走这里而不是散落的 `unwrap`：语义与原先一致（同样 panic），但把「这是不变量
/// 断言」的意图写进调用点，模块级 `deny` 仍能拦住随手写的 unwrap。
#[inline]
#[allow(clippy::panic)] // 不变量断言：前提被破坏必须立刻暴露
fn invariant<T>(value: Option<T>, message: &str) -> T {
    match value {
        Some(value) => value,
        None => panic!("{message}"),
    }
}

/// 内部不变量：结果为 `Err` 说明前提被破坏（恒成功的调用失败等），必须立刻暴露。
#[inline]
#[allow(clippy::panic)] // 不变量断言：前提被破坏必须立刻暴露
fn invariant_result<T, E>(result: Result<T, E>, message: &str) -> T {
    match result {
        Ok(value) => value,
        Err(_) => panic!("{message}"),
    }
}

pub use app_menu::*;
pub use keyboard::*;
pub use keystroke::*;

#[cfg(any(test, feature = "test-support"))]
pub(crate) use test::*;

#[cfg(any(test, feature = "test-support"))]
pub use test::{TestDispatcher, TestScreenCaptureSource, TestScreenCaptureStream};

#[cfg(all(
    any(test, feature = "test-support"),
    any(
        target_os = "windows",
        target_os = "linux",
        target_os = "macos",
        target_family = "wasm"
    )
))]
pub use threaded_dispatcher::ThreadedDispatcher;

#[cfg(all(target_os = "macos", any(test, feature = "test-support")))]
pub use visual_test::VisualTestPlatform;

// TODO(jk): return an enum instead of a string
/// 返回当前使用的合成器名称（猜测），
/// 不会尝试连接到指定的合成器。
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[inline]
pub fn guess_compositor() -> &'static str {
    if std::env::var_os("ZED_HEADLESS").is_some() {
        return "Headless";
    }

    #[cfg(feature = "wayland")]
    let wayland_display = std::env::var_os("WAYLAND_DISPLAY");
    #[cfg(not(feature = "wayland"))]
    let wayland_display: Option<std::ffi::OsString> = None;

    #[cfg(feature = "x11")]
    let x11_display = std::env::var_os("DISPLAY");
    #[cfg(not(feature = "x11"))]
    let x11_display: Option<std::ffi::OsString> = None;

    let use_wayland = wayland_display.is_some_and(|display| !display.is_empty());
    let use_x11 = x11_display.is_some_and(|display| !display.is_empty());

    if use_wayland {
        "Wayland"
    } else if use_x11 {
        "X11"
    } else {
        "Headless"
    }
}

// ============================================================================
// 缺失的系统类型定义
// ============================================================================

/// 系统电源事件
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemPowerEvent {
    /// 系统即将进入睡眠
    Sleep,
    /// 系统已从睡眠唤醒
    WakeUp,
}

/// 电源阻止器类型
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerSaveBlockerKind {
    /// 阻止系统休眠
    PreventSleep,
    /// 阻止屏幕关闭
    PreventDisplaySleep,
}

/// 电源阻止器句柄：由平台实现，内部持有系统资源，`Drop` 即取消抑制。
///
/// 见 [`Platform::start_power_save_blocker`]：留着返回值抑制就在，丢弃它立刻恢复
/// 系统的省电策略。刻意不给 `stop()` / 阻止器 ID —— 平台按 ID 保存句柄正是泄漏的源头。
pub trait PowerSaveBlocker: Send {}

/// 操作系统信息
#[derive(Debug, Clone)]
pub struct OsInfo {
    /// 操作系统名称
    pub name: String,
    /// 操作系统版本
    pub version: String,
}

/// 权限状态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionStatus {
    /// 未确定
    NotDetermined,
    /// 已授权
    Granted,
    /// 已拒绝
    Denied,
    /// 不可用
    Unavailable,
}

/// 权限类型（用于描述应用在系统中申请的权限类别）
///
/// 通常用于 macOS / Windows 等系统能力访问控制，例如辅助功能、屏幕录制、输入监控等。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionType {
    /// 辅助功能权限（Accessibility）
    ///
    /// 用于允许应用模拟用户操作、读取 UI 元素、控制系统界面等能力。
    Accessibility,

    /// 屏幕录制/屏幕捕获权限（Screen Capture）
    ///
    /// 用于获取屏幕内容，例如截图、录屏或远程桌面功能。
    ScreenCapture,

    /// 输入监控权限（Input Monitoring）
    ///
    /// 用于监听键盘和鼠标输入事件（如全局快捷键、输入记录等）。
    InputMonitoring,

    /// 通知权限（Notification）
    ///
    /// 用于发送系统通知。在 Android 13+ 对应 POST_NOTIFICATIONS 运行时权限；
    /// 桌面平台通常无独立运行时权限开关。
    Notification,

    /// 相机权限（Camera）
    Camera,

    /// 麦克风权限（Microphone）
    Microphone,

    /// 定位权限（Location）
    Location,

    /// 相册/媒体库权限（Photo / Media Library）
    PhotoLibrary,
}

/// 网络状态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkStatus {
    /// 无法连接网络
    Disconnected,
    /// 已连接但不满足服务要求
    ConnectedBelowRequired,
    /// 已连接且满足服务要求
    Connected,
}

/// 聚焦窗口信息
#[derive(Debug, Clone)]
pub struct FocusedWindowInfo {
    /// 窗口所属应用名称
    pub app_name: String,
    /// 窗口标题
    pub window_title: String,
    /// Bundle ID（macOS 特有）
    pub bundle_id: Option<String>,
    /// 进程 ID
    pub pid: Option<u32>,
}

/// 语义化窗口位置，用于计算窗口的屏幕位置
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WindowPosition {
    /// 在主显示区域居中
    Center,
    /// 在指定显示区域居中
    CenterOnDisplay(DisplayId),
    /// 在托盘图标上方居中
    TrayCenter(Bounds<Pixels>),
    /// 屏幕右上角（带边距）
    TopRight {
        /// 与屏幕边缘的距离
        margin: Pixels,
    },
    /// 屏幕右下角（带边距）
    BottomRight {
        /// 与屏幕边缘的距离
        margin: Pixels,
    },
    /// 屏幕左上角（带边距）
    TopLeft {
        /// 与屏幕边缘的距离
        margin: Pixels,
    },
    /// 屏幕左下角（带边距）
    BottomLeft {
        /// 与屏幕边缘的距离
        margin: Pixels,
    },
}

/// 跨平台应用抽象层，由各平台 crate（rgpui-windows、rgpui-macos、rgpui-linux、rgpui-web）实现。
///
/// 提供应用生命周期、窗口管理、系统集成（托盘、快捷键、通知、电源等）的统一接口。
/// 应用通过 [`rgpui_platform::application()`] 获取实现此 trait 的实例。
pub trait Platform: 'static {
    /// 返回后台线程执行器，用于调度异步任务。
    fn background_executor(&self) -> BackgroundExecutor;
    /// 返回主线程执行器，用于调度需要在 UI 线程运行的任务。
    fn foreground_executor(&self) -> ForegroundExecutor;
    /// 返回文本渲染系统实例，负责字体加载、文本布局和渲染。
    fn text_system(&self) -> Arc<dyn PlatformTextSystem>;

    /// 启动应用主循环，`on_finish_launching` 在启动完成后回调。
    fn run(&self, on_finish_launching: Box<dyn 'static + FnOnce()>);
    /// 退出应用进程。
    fn quit(&self);
    /// 重启应用，可选指定新的二进制路径。
    fn restart(&self, binary_path: Option<PathBuf>);
    /// 激活应用（将窗口置于前台），`ignoring_other_apps` 在 macOS 下是否忽略其他应用。
    fn activate(&self, ignoring_other_apps: bool);
    /// 隐藏应用（macOS 下隐藏所有窗口，其他平台最小化）。
    fn hide(&self);
    /// 隐藏当前应用以外的所有其他应用的窗口。
    fn hide_other_apps(&self);
    /// 取消隐藏所有被 `hide_other_apps` 隐藏的应用。
    fn unhide_other_apps(&self);

    /// 返回所有可用显示器的列表。
    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>>;
    /// 返回主显示器（包含任务栏/菜单栏的显示器）。
    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>>;
    /// 返回当前获得焦点的窗口句柄。
    fn active_window(&self) -> Option<AnyWindowHandle>;
    /// 返回窗口栈（Z-order），从最顶层到最底层。
    fn window_stack(&self) -> Option<Vec<AnyWindowHandle>> {
        None
    }

    /// 当前平台是否支持屏幕捕获功能。
    fn is_screen_capture_supported(&self) -> bool {
        false
    }

    /// 获取可用的屏幕捕获源列表（屏幕/窗口），通过 oneshot channel 异步返回。
    fn screen_capture_sources(
        &self,
    ) -> oneshot::Receiver<anyhow::Result<Vec<Rc<dyn ScreenCaptureSource>>>> {
        let (sources_tx, sources_rx) = oneshot::channel();
        sources_tx
            .send(Err(anyhow::anyhow!(
                "rgpui was compiled without the screen-capture feature"
            )))
            .ok();
        sources_rx
    }

    /// 枚举本机可渲染的物理 GPU 摘要，供建窗前的能力谓词筛选（见 TODO S5）。
    ///
    /// 只返回身份与软件标记，不含名字 / 显存等需要重查询的字段；调用方据此
    /// 选择目标 GPU，选定后再查询能力。默认返回空列表：离屏 / 测试 / 尚未接入
    /// 的平台没有可枚举的真实 GPU，调用方应把空列表当作「无候选、用默认设备」。
    /// 顺序不保证稳定，调用方应按 [`crate::GpuDeviceId`] 而非下标匹配。
    fn available_gpus(&self) -> Vec<GpuDeviceInfo> {
        Vec::new()
    }

    /// 根据窗口参数创建平台原生窗口，返回 `PlatformWindow` 实例。
    fn open_window(
        &self,
        handle: AnyWindowHandle,
        options: WindowParams,
    ) -> anyhow::Result<Box<dyn PlatformWindow>>;

    /// 返回应用窗口的外观模式（亮色/暗色）。
    fn window_appearance(&self) -> WindowAppearance;

    /// 返回系统是否开启了「减少动态效果」无障碍设置。
    ///
    /// 默认 `false`，即未覆写的平台保持动画开启；核心层由
    /// [`App::reduce_motion`](crate::App::reduce_motion) 消费此值。
    fn reduce_motion_enabled(&self) -> bool {
        false
    }

    /// 返回窗口按钮布局配置（如 macOS 红绿灯位置、Windows 按钮顺序）。
    fn button_layout(&self) -> Option<WindowButtonLayout> {
        None
    }

    /// 在系统默认浏览器中打开 URL。
    ///
    /// 这是 fire-and-forget 调用：各平台异步启动外部程序，失败只记日志，
    /// 调用方无法从此方法得知是否成功（部分平台会回退到门户 API）。
    fn open_url(&self, url: &str);
    /// 触发一次短振动（移动端触觉反馈；桌面端无操作）。
    fn vibrate(&self, duration_ms: u64);
    /// 读取电池状态（移动端实装；桌面端恒为未知）。
    fn battery_status(&self) -> BatteryStatus;
    /// 注册 URL scheme 回调，当应用通过自定义 URL scheme 打开时触发。
    ///
    /// 各平台从各自的系统入口派发：macOS 由 AppKit 的 `application:openURLs:` 调用；
    /// Linux 在回调注册时重放本次启动命令行里由桌面入口 `%u` 传入的 URL；
    /// Windows 当前只保存回调、没有派发点。
    fn on_open_urls(&self, callback: Box<dyn FnMut(Vec<String>)>);
    /// 注册自定义 URL scheme（如 `myapp://`），使系统将该 scheme 的 URL 分发到本应用。
    fn register_url_scheme(&self, url: &str) -> Task<Result<()>>;

    /// 打开文件选择对话框，返回用户选择的路径列表。
    ///
    /// 返回 [`PickedPath`]：本地路径可直接作为文件系统路径使用；Android SAF
    /// 无法映射的目录 URI 会以 `content://` 形式返回，可用
    /// [`PickedPath::is_content_uri`] 判断。
    fn prompt_for_paths(
        &self,
        options: PathPromptOptions,
    ) -> oneshot::Receiver<Result<Option<Vec<PickedPath>>>>;

    /// 打开图片选择/拍照流程（移动端优先）。
    ///
    /// 默认实现返回“不支持”；平台可按能力覆盖（Android 使用系统相册/相机）。
    fn prompt_for_images(
        &self,
        options: ImagePickOptions,
    ) -> oneshot::Receiver<Result<Option<Vec<PickedPath>>>> {
        let _ = options;
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(Err(anyhow::anyhow!("当前平台暂不支持图片选择")));
        rx
    }
    /// 打开文件保存对话框，返回用户指定的保存目标。
    ///
    /// 调用方应写入 [`SavePath::path`]，完成后调用 [`SavePath::commit`]。
    /// 普通文件系统路径的 `commit` 是 no-op；Android SAF 等环境会在 `commit` 时导出。
    fn prompt_for_new_path(
        &self,
        directory: &Path,
        suggested_name: Option<&str>,
    ) -> oneshot::Receiver<Result<Option<SavePath>>>;
    /// 文件选择对话框是否支持同时选择文件和目录。
    fn can_select_mixed_files_and_dirs(&self) -> bool;
    /// 在系统文件管理器中显示（reveal）指定路径。
    ///
    /// 同 `open_url`：fire-and-forget，失败只记日志，调用方无从判断结果。
    fn reveal_path(&self, path: &Path);
    /// 使用系统默认应用打开指定路径。
    fn open_with_system(&self, path: &Path);

    /// 列出目录条目。
    ///
    /// 对本地文件系统路径使用 `std::fs::read_dir`；Android 上对 `content://`
    /// tree/document URI 使用 `ContentResolver`/`DocumentsContract`。
    fn list_directory(&self, path: &Path) -> oneshot::Receiver<Result<Vec<DirectoryEntry>>>;

    /// 读取文件字节。支持本地路径；Android 上也支持 `content://` URI。
    fn read_file(&self, path: &Path) -> oneshot::Receiver<Result<Vec<u8>>>;

    /// 写入文件字节。支持本地路径；Android 上也支持 `content://` URI。
    fn write_file(&self, path: &Path, contents: Vec<u8>) -> oneshot::Receiver<Result<()>>;

    /// 注册应用退出时的回调。
    fn on_quit(&self, callback: Box<dyn FnMut()>);
    /// 注册应用从后台恢复（macOS Dock 图标点击）时的回调。
    fn on_reopen(&self, callback: Box<dyn FnMut()>);

    /// 设置应用菜单栏（macOS 为全局菜单栏，其他平台为窗口菜单）。
    fn set_menus(&self, menus: Vec<Menu>, keymap: &Keymap);
    /// 获取当前应用菜单的副本。
    fn get_menus(&self) -> Option<Vec<OwnedMenu>> {
        None
    }

    /// 设置 macOS Dock 栏右键菜单。
    fn set_dock_menu(&self, menu: Vec<MenuItem>, keymap: &Keymap);
    /// 执行 Dock 菜单中的操作。
    fn perform_dock_menu_action(&self, _action: usize) {}
    /// 将路径添加到最近打开文档列表。
    fn add_recent_document(&self, _path: &Path) {}
    /// 更新 Windows 跳转列表（任务栏右键菜单中的最近文档）。
    fn update_jump_list(
        &self,
        _menus: Vec<MenuItem>,
        _entries: Vec<SmallVec<[PathBuf; 2]>>,
    ) -> Task<Vec<SmallVec<[PathBuf; 2]>>> {
        Task::ready(Vec::new())
    }
    /// 注册应用菜单操作回调，当用户点击菜单项时触发。
    fn on_app_menu_action(&self, callback: Box<dyn FnMut(&dyn Action)>);
    /// 注册菜单即将打开时的回调（可用于动态更新菜单项状态）。
    fn on_will_open_app_menu(&self, callback: Box<dyn FnMut()>);
    /// 注册菜单命令验证回调，返回 `false` 可禁用菜单项。
    fn on_validate_app_menu_command(&self, callback: Box<dyn FnMut(&dyn Action) -> bool>);

    /// 返回系统热状态（正常、警告、临界）。
    fn thermal_state(&self) -> ThermalState;
    /// 注册系统热状态变化回调。
    fn on_thermal_state_change(&self, callback: Box<dyn FnMut()>);

    /// 返回合成器名称（如 "dwm"、"mutter"），用于诊断。
    fn compositor_name(&self) -> &'static str {
        ""
    }
    /// 返回应用自身可执行文件的路径。
    fn app_path(&self) -> Result<PathBuf>;
    /// 返回辅助可执行文件的路径（如子进程、插件）。
    fn path_for_auxiliary_executable(&self, name: &str) -> Result<PathBuf>;

    /// 设置鼠标光标样式（箭头、手型、文本光标等）。
    fn set_cursor_style(&self, style: CursorStyle);

    /// 隐藏鼠标光标，直到用户移动鼠标时自动恢复显示。
    fn hide_cursor_until_mouse_moves(&self);

    /// 返回鼠标光标当前是否可见。
    fn is_cursor_visible(&self) -> bool;

    /// 是否自动隐藏滚动条（鼠标靠近时才显示）。
    fn should_auto_hide_scrollbars(&self) -> bool;

    /// 从系统剪贴板读取内容。
    fn read_from_clipboard(&self) -> Option<ClipboardItem>;
    /// 写入内容到系统剪贴板。
    fn write_to_clipboard(&self, item: ClipboardItem);

    /// 从 Linux/X11 主选择区（Primary Selection）读取内容。
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn read_from_primary(&self) -> Option<ClipboardItem>;
    /// 写入内容到 Linux/X11 主选择区。
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn write_to_primary(&self, item: ClipboardItem);

    /// 从 macOS 查找粘贴板（Find Pasteboard）读取内容。
    #[cfg(target_os = "macos")]
    fn read_from_find_pasteboard(&self) -> Option<ClipboardItem>;
    /// 写入内容到 macOS 查找粘贴板。
    #[cfg(target_os = "macos")]
    fn write_to_find_pasteboard(&self, item: ClipboardItem);

    /// 将凭据（URL、用户名、密码）写入系统密钥链。
    fn write_credentials(&self, url: &str, username: &str, password: &[u8]) -> Task<Result<()>>;
    /// 从系统密钥链读取指定 URL 的凭据。
    fn read_credentials(&self, url: &str) -> Task<Result<Option<(String, Vec<u8>)>>>;
    /// 从系统密钥链删除指定 URL 的凭据。
    fn delete_credentials(&self, url: &str) -> Task<Result<()>>;

    /// 返回当前键盘布局信息。
    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout>;
    /// 返回键盘映射器，用于将原始按键事件转换为字符输入。
    fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper>;
    /// 注册键盘布局变化回调（用户切换输入法/布局时触发）。
    fn on_keyboard_layout_change(&self, callback: Box<dyn FnMut()>);

    /// 设置系统托盘图标、菜单和按键绑定。
    fn set_tray(&self, _tray: Tray, _menus: Option<Vec<MenuItem>>, _keymap: &Keymap) {}
    /// 更新系统托盘图标，`None` 表示移除图标。
    fn set_tray_icon(&self, _icon: Option<&[u8]>) {}
    /// 更新系统托盘右键菜单。
    fn set_tray_menu(&self, _menu: Vec<TrayMenuItem>) {}
    /// 设置鼠标悬停在托盘图标上时显示的工具提示文本。
    fn set_tray_tooltip(&self, _tooltip: &str) {}
    /// 设置托盘面板模式（Windows 下影响图标的显示行为）。
    fn set_tray_panel_mode(&self, _enabled: bool) {}
    /// 返回系统托盘图标在屏幕上的边界矩形。
    fn get_tray_icon_bounds(&self) -> Option<Bounds<Pixels>> {
        None
    }
    /// 注册托盘图标事件回调（单击、双击、右键等）。
    fn on_tray_icon_event(&self, _callback: Box<dyn FnMut(TrayIconEvent)>) {}
    /// 注册托盘菜单项操作回调。
    fn on_tray_menu_action(&self, _callback: Box<dyn FnMut(SharedString)>) {}

    /// 注册全局系统快捷键，`id` 用于标识快捷键，`keystroke` 定义按键组合。
    ///
    /// 注意：trait 默认实现返回 `Ok(())` 但什么都不做。未覆盖此方法的后端会
    /// 「注册成功」却永远收不到按键；Wayland 会如实返回不支持的错误。
    fn register_global_hotkey(&self, _id: u32, _keystroke: &Keystroke) -> Result<()> {
        Ok(())
    }
    /// 取消注册全局系统快捷键。
    fn unregister_global_hotkey(&self, _id: u32) {}
    /// 注册全局快捷键触发回调，`id` 对应注册时的标识。
    fn on_global_hotkey(&self, _callback: Box<dyn FnMut(u32)>) {}

    /// 显示系统通知，返回 `Ok(())` 表示通知已发送。
    ///
    /// trait 默认实现返回 `Ok(())` 但什么都不做（1.4.1 批量修过一批这类
    /// 「假实现」）。Linux 无头构建会如实报错；调用方不能只看 `Ok` 判断送达。
    fn show_notification(&self, _title: &str, _body: &str) -> Result<()> {
        Ok(())
    }

    /// 设置开机自启动，`app_id` 为应用唯一标识。
    ///
    /// trait 默认实现返回 `Ok(())` 但什么都不做；`is_auto_launch_enabled` 同理
    /// 恒返回 `false`。未覆盖的后端上不要据此判断自启已生效。
    fn set_auto_launch(&self, _app_id: &str, _enabled: bool) -> Result<()> {
        Ok(())
    }
    /// 查询开机自启动是否已启用。
    fn is_auto_launch_enabled(&self, _app_id: &str) -> bool {
        false
    }

    /// 返回当前系统中获得焦点的窗口信息（标题、进程名等）。
    ///
    /// Wayland 原生会话恒为 `None`（没有读取其它客户端窗口信息的协议），
    /// 调用方无法区分「不支持」与「当前没有焦点窗口」。macOS 当前只提供
    /// app_name / bundle_id / pid，`window_title` 为空。
    fn focused_window_info(&self) -> Option<FocusedWindowInfo> {
        None
    }

    /// 查询指定类别的系统权限状态。
    ///
    /// 这是权限类别的统一入口：`PermissionType` 里的每一项都要能问，
    /// 不要再为单个类别增设 `xxx_status` 特例方法 —— 特例只会让某一平台
    /// 已经做好的判定逻辑在应用层根本没有调用点。
    /// 无法判定（系统没有这个概念、或总线/服务不可达）时返回
    /// [`PermissionStatus::Unavailable`]，不要返回 `Granted` 假装可用。
    fn check_permission(&self, _kind: PermissionType) -> PermissionStatus {
        PermissionStatus::Unavailable
    }
    /// 请求指定类别的系统权限：有系统授权弹窗的就弹窗，没有的会输出可操作的引导日志。
    fn request_permission(&self, _kind: PermissionType) {}

    /// 注册系统电源事件回调（系统即将睡眠 / 已从睡眠唤醒）。
    fn on_system_power_event(&self, _callback: Box<dyn FnMut(SystemPowerEvent)>) {}

    /// 注册系统唤醒时的回调函数。
    fn on_system_wake(&self, _callback: Box<dyn FnMut()>) {}

    /// 启动电源阻止器：阻止系统休眠或息屏。
    ///
    /// 返回的句柄**持有即生效、`Drop` 即释放**，所以没有配套的
    /// `stop_power_save_blocker(id)` —— 「返回 ID、再按 ID 停止」的形状会把底层
    /// 资源（Linux 上是 logind `Inhibit` 返回的 fifo fd）泄漏在平台内部，
    /// 进程退出前抑制一直挂着，应用忘没忘停都无人知晓。
    /// 平台不支持或判定通道不可达时返回 `None`，不要假装阻止成功。
    fn start_power_save_blocker(
        &self,
        _kind: PowerSaveBlockerKind,
    ) -> Option<Box<dyn PowerSaveBlocker>> {
        None
    }

    /// 返回系统空闲时间（自上次用户输入以来的时长）。
    fn system_idle_time(&self) -> Option<Duration> {
        None
    }

    /// 返回当前网络连接状态。
    fn network_status(&self) -> NetworkStatus {
        NetworkStatus::Connected
    }

    /// 返回操作系统信息（名称、版本号）。
    fn os_info(&self) -> OsInfo {
        OsInfo {
            name: String::new(),
            version: String::new(),
        }
    }

    /// 是否运行在 Wayland。
    fn is_wayland(&self) -> bool {
        false
    }

    /// Wayland 键盘快捷键抑制能力是否可用。
    fn keyboard_shortcuts_inhibit_available(&self) -> bool {
        false
    }

    /// 启用/关闭键盘快捷键抑制（Wayland 聚焦 surface）；返回是否生效。
    fn set_keyboard_shortcuts_inhibited(&self, _inhibited: bool) -> bool {
        false
    }

    /// 设置下次窗口激活要消费的外部 activation token（一次性）。
    fn set_next_activation_token(&self, _token: String) {}
}

/// 平台显示器句柄，代表一个物理显示器或笔记本屏幕。
pub trait PlatformDisplay: Debug {
    /// 获取显示器 ID。
    fn id(&self) -> DisplayId;

    /// 返回显示器的持久化唯一标识符，可在系统重启后继续使用。
    fn uuid(&self) -> Result<Uuid>;

    /// 获取显示器的边界区域（包含任务栏/Dock 区域）。
    fn bounds(&self) -> Bounds<Pixels>;

    /// 获取显示器的可见边界区域（排除任务栏/Dock 区域）。
    /// 这是可放置窗口且不会被遮挡的可用区域。
    /// 未覆盖时默认返回完整显示器边界。
    fn visible_bounds(&self) -> Bounds<Pixels> {
        self.bounds()
    }

    /// 获取显示器的默认窗口放置区域。
    fn default_bounds(&self) -> Bounds<Pixels> {
        let bounds = self.bounds();
        let center = bounds.center();
        let clipped_window_size = DEFAULT_WINDOW_SIZE.min(&bounds.size);

        let offset = clipped_window_size / 2.0;
        let origin = point(center.x - offset.width, center.y - offset.height);
        Bounds::new(origin, clipped_window_size)
    }
}

/// 系统热状态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThermalState {
    /// 系统无热限制
    Nominal,
    /// 系统轻微受限，应减少非必要工作
    Fair,
    /// 系统中度受限，应减少 CPU/GPU 密集型工作
    Serious,
    /// 系统严重受限，应最小化所有资源使用
    Critical,
}

/// 屏幕捕获源的元数据
#[derive(Clone)]
pub struct SourceMetadata {
    /// 屏幕的不透明标识符。
    pub id: u64,
    /// 人类可读的源标签。
    pub label: Option<SharedString>,
    /// 该源是否为主显示器。
    pub is_main: Option<bool>,
    /// 该源的视频分辨率。
    pub resolution: Size<DevicePixels>,
}

/// 可被捕获的屏幕视频内容源。
pub trait ScreenCaptureSource {
    /// 返回该源的元数据。
    fn metadata(&self) -> Result<SourceMetadata>;

    /// 开始从该源捕获视频，每帧调用给定的回调函数。
    fn stream(
        &self,
        foreground_executor: &ForegroundExecutor,
        frame_callback: Box<dyn Fn(ScreenCaptureFrame) + Send>,
    ) -> oneshot::Receiver<Result<Box<dyn ScreenCaptureStream>>>;
}

/// 从屏幕捕获的视频流。
pub trait ScreenCaptureStream {
    /// 返回该源的元数据。
    fn metadata(&self) -> Result<SourceMetadata>;
}

/// 从屏幕捕获的视频帧。
pub struct ScreenCaptureFrame(pub PlatformScreenCaptureFrame);

#[cfg(all(
    any(target_os = "windows", target_os = "linux"),
    feature = "screen-capture"
))]
impl ScreenCaptureFrame {
    /// 获取帧宽度（像素）
    pub fn width(&self) -> u32 {
        match &self.0 {
            scap::frame::Frame::YUVFrame(f) => f.width as u32,
            scap::frame::Frame::RGB(f) => f.width as u32,
            scap::frame::Frame::RGBx(f) => f.width as u32,
            scap::frame::Frame::XBGR(f) => f.width as u32,
            scap::frame::Frame::BGRx(f) => f.width as u32,
            scap::frame::Frame::BGR0(f) => f.width as u32,
            scap::frame::Frame::BGRA(f) => f.width as u32,
        }
    }

    /// 获取帧高度（像素）
    pub fn height(&self) -> u32 {
        match &self.0 {
            scap::frame::Frame::YUVFrame(f) => f.height as u32,
            scap::frame::Frame::RGB(f) => f.height as u32,
            scap::frame::Frame::RGBx(f) => f.height as u32,
            scap::frame::Frame::XBGR(f) => f.height as u32,
            scap::frame::Frame::BGRx(f) => f.height as u32,
            scap::frame::Frame::BGR0(f) => f.height as u32,
            scap::frame::Frame::BGRA(f) => f.height as u32,
        }
    }

    /// 将帧转换为 RGBA 图像
    ///
    /// 支持所有 scap 输出格式：BGRA、BGR0、BGRx、XBGR、RGB、RGBx、YUV(NV12)。
    /// YUV 格式使用 BT.601 标准进行色彩空间转换。
    pub fn to_rgba(&self) -> Option<image::RgbaImage> {
        match &self.0 {
            scap::frame::Frame::BGRA(f) => {
                let w = f.width as u32;
                let h = f.height as u32;
                let mut rgba = Vec::with_capacity((w * h * 4) as usize);
                for chunk in f.data.chunks_exact(4) {
                    rgba.push(chunk[2]); // R
                    rgba.push(chunk[1]); // G
                    rgba.push(chunk[0]); // B
                    rgba.push(chunk[3]); // A
                }
                image::RgbaImage::from_raw(w, h, rgba)
            }
            scap::frame::Frame::BGR0(f) => {
                let w = f.width as u32;
                let h = f.height as u32;
                let mut rgba = Vec::with_capacity((w * h * 4) as usize);
                for chunk in f.data.chunks_exact(4) {
                    rgba.push(chunk[2]); // R
                    rgba.push(chunk[1]); // G
                    rgba.push(chunk[0]); // B
                    rgba.push(255); // A (不透明)
                }
                image::RgbaImage::from_raw(w, h, rgba)
            }
            scap::frame::Frame::BGRx(f) => {
                let w = f.width as u32;
                let h = f.height as u32;
                let mut rgba = Vec::with_capacity((w * h * 4) as usize);
                for chunk in f.data.chunks_exact(4) {
                    rgba.push(chunk[2]); // R
                    rgba.push(chunk[1]); // G
                    rgba.push(chunk[0]); // B
                    rgba.push(255); // A (不透明)
                }
                image::RgbaImage::from_raw(w, h, rgba)
            }
            scap::frame::Frame::XBGR(f) => {
                let w = f.width as u32;
                let h = f.height as u32;
                let mut rgba = Vec::with_capacity((w * h * 4) as usize);
                for chunk in f.data.chunks_exact(4) {
                    rgba.push(chunk[3]); // R
                    rgba.push(chunk[2]); // G
                    rgba.push(chunk[1]); // B
                    rgba.push(255); // A (不透明)
                }
                image::RgbaImage::from_raw(w, h, rgba)
            }
            scap::frame::Frame::RGB(f) => {
                let w = f.width as u32;
                let h = f.height as u32;
                let mut rgba = Vec::with_capacity((w * h * 4) as usize);
                for chunk in f.data.chunks_exact(3) {
                    rgba.push(chunk[0]); // R
                    rgba.push(chunk[1]); // G
                    rgba.push(chunk[2]); // B
                    rgba.push(255); // A (不透明)
                }
                image::RgbaImage::from_raw(w, h, rgba)
            }
            scap::frame::Frame::RGBx(f) => {
                let w = f.width as u32;
                let h = f.height as u32;
                let mut rgba = Vec::with_capacity((w * h * 4) as usize);
                for chunk in f.data.chunks_exact(4) {
                    rgba.push(chunk[0]); // R
                    rgba.push(chunk[1]); // G
                    rgba.push(chunk[2]); // B
                    rgba.push(255); // A (不透明)
                }
                image::RgbaImage::from_raw(w, h, rgba)
            }
            scap::frame::Frame::YUVFrame(f) => {
                let w = f.width as u32;
                let h = f.height as u32;
                let mut rgba = Vec::with_capacity((w * h * 4) as usize);

                // NV12 格式：Y 平面 + 交错 UV 平面
                let y_plane = &f.luminance_bytes;
                let uv_plane = &f.chrominance_bytes;
                let y_stride = f.luminance_stride as usize;
                let uv_stride = f.chrominance_stride as usize;

                for row in 0..h as usize {
                    for col in 0..w as usize {
                        // 读取 Y 值（考虑步长）
                        let y_idx = row * y_stride + col;
                        let y = if y_idx < y_plane.len() {
                            y_plane[y_idx] as i32
                        } else {
                            0
                        };

                        // 读取 U、V 值（UV 交错，每两个像素共享）
                        let uv_row = row / 2;
                        let uv_col = (col / 2) * 2;
                        let uv_idx = uv_row * uv_stride + uv_col;
                        let u = if uv_idx < uv_plane.len() {
                            uv_plane[uv_idx] as i32
                        } else {
                            128
                        };
                        let v = if uv_idx + 1 < uv_plane.len() {
                            uv_plane[uv_idx + 1] as i32
                        } else {
                            128
                        };

                        // BT.601 YUV → RGB 转换
                        let c = 298 * (y - 16);
                        let r = ((c + 409 * (v - 128) + 128) >> 8).clamp(0, 255) as u8;
                        let g = ((c - 100 * (u - 128) - 208 * (v - 128) + 128) >> 8).clamp(0, 255)
                            as u8;
                        let b = ((c + 516 * (u - 128) + 128) >> 8).clamp(0, 255) as u8;

                        rgba.push(r);
                        rgba.push(g);
                        rgba.push(b);
                        rgba.push(255); // A (不透明)
                    }
                }
                image::RgbaImage::from_raw(w, h, rgba)
            }
        }
    }
}

#[cfg(all(target_os = "macos", feature = "screen-capture"))]
impl ScreenCaptureFrame {
    /// 获取帧宽度（像素）
    pub fn width(&self) -> u32 {
        0
    }

    /// 获取帧高度（像素）
    pub fn height(&self) -> u32 {
        0
    }

    /// 将帧转换为 RGBA 图像
    pub fn to_rgba(&self) -> Option<image::RgbaImage> {
        None
    }
}

/// 硬件显示器的不透明标识符
#[derive(PartialEq, Eq, Hash, Copy, Clone)]
pub struct DisplayId(pub(crate) u64);

impl DisplayId {
    /// 从原始平台显示器标识符创建新的 `DisplayId`。
    pub fn new(id: u64) -> Self {
        Self(id)
    }
}

impl From<u64> for DisplayId {
    fn from(id: u64) -> Self {
        Self(id)
    }
}

impl From<DisplayId> for u64 {
    fn from(id: DisplayId) -> Self {
        id.0
    }
}

impl Debug for DisplayId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DisplayId({})", self.0)
    }
}

/// 窗口调整大小的边缘方向
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeEdge {
    /// 上边缘
    Top,
    /// 右上角
    TopRight,
    /// 右边缘
    Right,
    /// 右下角
    BottomRight,
    /// 下边缘
    Bottom,
    /// 左下角
    BottomLeft,
    /// 左边缘
    Left,
    /// 左上角
    TopLeft,
}

/// 描述窗口外观类型的枚举
#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash, Default)]
pub enum WindowDecorations {
    #[default]
    /// 服务端装饰
    Server,
    /// 客户端装饰
    Client,
}

/// 描述窗口当前装饰配置的类型
#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash, Default)]
pub enum Decorations {
    /// 窗口配置为使用服务端装饰
    #[default]
    Server,
    /// 窗口配置为使用客户端装饰
    Client {
        /// 边缘平铺状态
        tiling: Tiling,
    },
}

/// 平台支持的窗口控件
#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash)]
pub struct WindowControls {
    /// 该平台是否支持全屏
    pub fullscreen: bool,
    /// 该平台是否支持最大化
    pub maximize: bool,
    /// 该平台是否支持最小化
    pub minimize: bool,
    /// 该平台是否支持窗口菜单
    pub window_menu: bool,
}

impl Default for WindowControls {
    fn default() -> Self {
        // 默认假设所有功能都可用，除非另有说明
        Self {
            fullscreen: true,
            maximize: true,
            minimize: true,
            window_menu: true,
        }
    }
}

/// [`WindowButtonLayout`] 中使用的窗口控制按钮类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowButton {
    /// 最小化按钮
    Minimize,
    /// 最大化按钮
    Maximize,
    /// 关闭按钮
    Close,
}

impl WindowButton {
    /// 返回该按钮渲染时使用的稳定元素 ID。
    pub fn id(&self) -> &'static str {
        match self {
            WindowButton::Minimize => "minimize",
            WindowButton::Maximize => "maximize",
            WindowButton::Close => "close",
        }
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn index(&self) -> usize {
        match self {
            WindowButton::Minimize => 0,
            WindowButton::Maximize => 1,
            WindowButton::Close => 2,
        }
    }
}

/// 标题栏每侧最大的 [`WindowButton`] 数量。
pub const MAX_BUTTONS_PER_SIDE: usize = 3;

/// 描述标题栏每侧出现的 [`WindowButton`]。
///
/// 在 Linux 上，此配置从桌面环境的配置中读取
/// （例如 GNOME 的 `gtk-decoration-layout` gsetting），通过 [`WindowButtonLayout::parse`] 解析。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowButtonLayout {
    /// 标题栏左侧的按钮。
    pub left: [Option<WindowButton>; MAX_BUTTONS_PER_SIDE],
    /// 标题栏右侧的按钮。
    pub right: [Option<WindowButton>; MAX_BUTTONS_PER_SIDE],
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
impl WindowButtonLayout {
    /// 返回 Zed 内置的 Linux 标题栏回退按钮布局。
    pub fn linux_default() -> Self {
        Self {
            left: [None; MAX_BUTTONS_PER_SIDE],
            right: [
                Some(WindowButton::Minimize),
                Some(WindowButton::Maximize),
                Some(WindowButton::Close),
            ],
        }
    }

    /// 解析 GNOME 风格的 `button-layout` 字符串（如 `"close,minimize:maximize"`）。
    pub fn parse(layout_string: &str) -> Result<Self> {
        fn parse_side(
            s: &str,
            seen_buttons: &mut [bool; MAX_BUTTONS_PER_SIDE],
            unrecognized: &mut Vec<String>,
        ) -> [Option<WindowButton>; MAX_BUTTONS_PER_SIDE] {
            let mut result = [None; MAX_BUTTONS_PER_SIDE];
            let mut i = 0;
            for name in s.split(',') {
                let trimmed = name.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let button = match trimmed {
                    "minimize" => Some(WindowButton::Minimize),
                    "maximize" => Some(WindowButton::Maximize),
                    "close" => Some(WindowButton::Close),
                    other => {
                        unrecognized.push(other.to_string());
                        None
                    }
                };
                if let Some(button) = button {
                    if seen_buttons[button.index()] {
                        continue;
                    }
                    if let Some(slot) = result.get_mut(i) {
                        *slot = Some(button);
                        seen_buttons[button.index()] = true;
                        i += 1;
                    }
                }
            }
            result
        }

        let (left_str, right_str) = layout_string.split_once(':').unwrap_or(("", layout_string));
        let mut unrecognized = Vec::new();
        let mut seen_buttons = [false; MAX_BUTTONS_PER_SIDE];
        let layout = Self {
            left: parse_side(left_str, &mut seen_buttons, &mut unrecognized),
            right: parse_side(right_str, &mut seen_buttons, &mut unrecognized),
        };

        if !unrecognized.is_empty()
            && layout.left.iter().all(Option::is_none)
            && layout.right.iter().all(Option::is_none)
        {
            bail!(
                "button layout string {:?} contains no valid buttons (unrecognized: {})",
                layout_string,
                unrecognized.join(", ")
            );
        }

        Ok(layout)
    }

    /// 将布局格式化为 GNOME 风格的 `button-layout` 字符串。
    #[cfg(test)]
    pub fn format(&self) -> String {
        fn format_side(buttons: &[Option<WindowButton>; MAX_BUTTONS_PER_SIDE]) -> String {
            buttons
                .iter()
                .flatten()
                .map(|button| match button {
                    WindowButton::Minimize => "minimize",
                    WindowButton::Maximize => "maximize",
                    WindowButton::Close => "close",
                })
                .collect::<Vec<_>>()
                .join(",")
        }

        format!("{}:{}", format_side(&self.left), format_side(&self.right))
    }
}

/// 描述窗口各边当前的平铺状态
#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash, Default)]
pub struct Tiling {
    /// 上边缘是否平铺
    pub top: bool,
    /// 左边缘是否平铺
    pub left: bool,
    /// 右边缘是否平铺
    pub right: bool,
    /// 下边缘是否平铺
    pub bottom: bool,
}

impl Tiling {
    /// 创建一个所有边都平铺的 [`Tiling`] 实例。
    pub fn tiled() -> Self {
        Self {
            top: true,
            left: true,
            right: true,
            bottom: true,
        }
    }

    /// 是否有任何边缘处于平铺状态
    pub fn is_tiled(&self) -> bool {
        self.top || self.left || self.right || self.bottom
    }
}

/// 辅助功能适配器的回调函数。
pub struct A11yCallbacks {
    /// 适配器被激活时调用（屏幕阅读器连接）。
    pub activation: Box<dyn Fn() -> Option<accesskit::TreeUpdate> + Send + 'static>,
    /// 屏幕阅读器请求操作时调用。
    pub action: Box<dyn Fn(accesskit::ActionRequest) + Send + 'static>,
    /// 适配器被停用时调用（屏幕阅读器断开连接）。
    pub deactivation: Box<dyn Fn() + Send + 'static>,
}

/// 帧请求选项，控制平台何时请求重绘。
#[derive(Debug, Copy, Clone, Eq, PartialEq, Default)]
pub struct RequestFrameOptions {
    /// 是否需要呈现帧（提交到屏幕）。
    pub require_presentation: bool,
    /// 为 `true` 时强制刷新所有渲染状态。
    pub force_render: bool,
}

/// 平台原生窗口抽象，由各平台 crate 实现，提供窗口管理、输入、渲染等能力。
///
/// 通过 [`Platform::open_window`] 创建实例，通过 [`PlatformWindow`] trait 与窗口交互。
pub trait PlatformWindow: HasWindowHandle + HasDisplayHandle {
    /// 返回窗口在屏幕上的边界矩形（包含标题栏和边框）。
    fn bounds(&self) -> Bounds<Pixels>;
    /// 窗口是否处于最大化状态。
    fn is_maximized(&self) -> bool;
    /// 返回窗口当前边界状态（窗口化/最大化/全屏）。
    fn window_bounds(&self) -> WindowBounds;
    /// 返回窗口内容区域的尺寸（不含标题栏和边框）。
    fn content_size(&self) -> Size<Pixels>;
    /// 调整窗口内容区域的尺寸。
    fn resize(&mut self, size: Size<Pixels>);
    /// 返回窗口安全区内边距（逻辑像素），用于避开系统栏/刘海等遮挡。
    fn safe_area_insets(&self) -> crate::SafeAreaInsets {
        crate::SafeAreaInsets::default()
    }
    /// 返回窗口的显示缩放因子（如 1.0、1.5、2.0）。
    fn scale_factor(&self) -> f32;
    /// 返回窗口当前的外观模式（亮色/暗色）。
    fn appearance(&self) -> WindowAppearance;
    /// 返回窗口所在的显示器。
    fn display(&self) -> Option<Rc<dyn PlatformDisplay>>;
    /// 返回鼠标光标在窗口内的位置。
    fn mouse_position(&self) -> Point<Pixels>;
    /// 返回当前修饰键状态（Ctrl/Shift/Alt/Command）。
    fn modifiers(&self) -> Modifiers;
    /// 返回 Caps Lock 锁定状态。
    fn capslock(&self) -> Capslock;
    /// 设置输入处理器，用于处理 IME（输入法）组合文本。
    fn set_input_handler(&mut self, input_handler: PlatformInputHandler);
    /// 取出并返回当前输入处理器（take 语义）。
    fn take_input_handler(&mut self) -> Option<PlatformInputHandler>;
    /// 显示模态提示对话框，返回用户选择的按钮索引。
    fn prompt(
        &self,
        level: PromptLevel,
        msg: &str,
        detail: Option<&str>,
        answers: &[PromptButton],
    ) -> Option<oneshot::Receiver<usize>>;
    /// 在窗口的指定位置弹出 OS 原生菜单（Windows `TrackPopupMenuEx`、macOS `NSMenu`）。
    ///
    /// 菜单模态地跑在自己的事件循环里，所以选中结果只能异步回传：返回的通道在用户
    /// 点中某项时送出该项的 `id`，用户直接关掉菜单则通道被丢弃。
    ///
    /// 默认实现返回 `None` —— 表示该平台没有原生弹出菜单能力（Linux 的窗口菜单只能由
    /// 窗管自己画，装不下应用提供的项），调用方据此回退到框架自绘的菜单。
    fn show_native_menu(
        &self,
        _position: Point<Pixels>,
        _menu: NativeMenu,
    ) -> Option<oneshot::Receiver<SharedString>> {
        None
    }
    /// 将窗口置于前台并获得焦点。
    fn activate(&self);
    /// 窗口是否当前处于活动（获得焦点）状态。
    fn is_active(&self) -> bool;
    /// 鼠标光标是否悬停在窗口上方。
    fn is_hovered(&self) -> bool;
    /// 返回窗口背景外观（透明/不透明/毛玻璃）。
    fn background_appearance(&self) -> WindowBackgroundAppearance;
    /// 设置窗口标题文本。
    fn set_title(&mut self, title: &str);
    /// 设置窗口背景外观模式。
    fn set_background_appearance(&self, background_appearance: WindowBackgroundAppearance);
    /// 最小化窗口。
    fn minimize(&self);
    /// 最大化窗口（macOS 下为缩放/zoom）。
    fn zoom(&self);
    /// 切换全屏状态。
    fn toggle_fullscreen(&self);
    /// 窗口是否处于全屏状态。
    fn is_fullscreen(&self) -> bool;
    /// 注册帧请求回调，平台在需要重绘时调用。
    fn on_request_frame(&self, callback: Box<dyn FnMut(RequestFrameOptions)>);
    /// 注册输入事件回调，处理键盘、鼠标、触摸等事件。
    fn on_input(&self, callback: Box<dyn FnMut(PlatformInput) -> DispatchEventResult>);
    /// 注册窗口活动状态变化回调（获得/失去焦点时触发）。
    fn on_active_status_change(&self, callback: Box<dyn FnMut(bool)>);
    /// 注册鼠标悬停状态变化回调（进入/离开窗口时触发）。
    fn on_hover_status_change(&self, callback: Box<dyn FnMut(bool)>);
    /// 注册窗口尺寸变化回调，参数为新尺寸和缩放因子。
    fn on_resize(&self, callback: Box<dyn FnMut(Size<Pixels>, f32)>);
    /// 注册窗口位置变化回调。
    fn on_moved(&self, callback: Box<dyn FnMut()>);
    /// 注册窗口关闭请求回调，返回 `false` 可阻止关闭。
    fn on_should_close(&self, callback: Box<dyn FnMut() -> bool>);
    /// 注册窗口控件区域命中测试回调（用于自定义标题栏拖拽区域）。
    ///
    /// 只有 Windows / Web 后端会在命中测试时调用该回调；Linux 与 macOS 后端当前
    /// 不读取它。跨平台标题栏应改用显式鼠标事件 + `Window::start_window_move` /
    /// `zoom_window` / `minimize_window`，或直接使用 [`crate::title_bar::TitleBar`]。
    fn on_hit_test_window_control(&self, callback: Box<dyn FnMut() -> Option<WindowControlArea>>);
    /// 注册窗口关闭回调，窗口关闭时调用。
    fn on_close(&self, callback: Box<dyn FnOnce()>);
    /// 注册窗口外观变化回调（系统切换亮色/暗色主题时触发）。
    fn on_appearance_changed(&self, callback: Box<dyn FnMut()>);
    /// 注册窗口按钮布局变化回调（macOS 全屏按钮位置变化等）。
    fn on_button_layout_changed(&self, _callback: Box<dyn FnMut()>) {}
    /// 将渲染场景提交到窗口进行绘制。
    fn draw(&self, scene: &Scene);

    /// 在绘制阶段把底层渲染设备借给调用方（类型擦除为 `&mut dyn Any`）。
    ///
    /// 供外部渲染器（如 3D 视口、视频解码器）复用窗口自己的 GPU 设备，
    /// 免去共享纹理句柄的跨设备拷贝。对象类型由平台定义并在对应平台 crate 导出，
    /// 调用方 `downcast_mut::<T>()` 取用；不认识该类型的平台什么也不做并返回 `Ok(())`。
    ///
    /// 默认实现返回可恢复错误：离屏 / 测试平台没有真实渲染设备，调用方应把
    /// `Err` 当作「本平台不支持借设备」正常降级，绝不能因此 panic（见 TODO S2）。
    /// 各平台实现须保证：设备忙 / 已丢失时也返回 `Err`，不 panic。
    fn with_render_device(&self, _callback: &mut dyn FnMut(&mut dyn Any)) -> Result<()> {
        Err(anyhow::anyhow!("当前平台无可借出的渲染设备"))
    }

    /// 通知平台当前帧已完成渲染。
    fn completed_frame(&self) {}
    /// 返回精灵图集（用于图标、表情符号等位图渲染）。
    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas>;
    /// 是否支持亚像素渲染（ClearType 文本渲染）。
    fn is_subpixel_rendering_supported(&self) -> bool;

    /// 该平台窗口是否支持 Web DOM 后端。
    ///
    /// 返回 `true` 时，核心会在每帧构建 DOM 树并通过 [`Self::dom_tree_update`] 交付，
    /// 桌面平台默认 `false` 以保持零开销。
    #[cfg(feature = "dom-backend")]
    fn supports_dom(&self) -> bool {
        false
    }

    /// 交付当前帧的 DOM 树（每帧一次，仅当 `supports_dom()` 为真）。
    ///
    /// DOM 层渲染在 canvas 之上的覆盖层中（v1 接受双重绘制），
    /// 平台侧负责增量对账（见 `rgpui-dom` crate 的 reconcile）。
    #[cfg(feature = "dom-backend")]
    fn dom_tree_update(&self, _tree: &crate::dom::DomTree) {}

    /// 注册 Web DOM 事件委托回调。
    ///
    /// 点击 DOM 覆盖层上的元素时，平台按 `data-gpui-id` 反查 DOM key 链并回调，
    /// 由核心按 key 链直接命中 hitbox（绕过坐标 hit-test）。桌面平台默认空实现。
    #[cfg(feature = "dom-backend")]
    fn on_dom_event(
        &self,
        _callback: Box<
            dyn FnMut(Vec<crate::DomNodeKey>, PlatformInput, Point<Pixels>) -> DispatchEventResult,
        >,
    ) {
    }

    /// 由 DOM 后端在可滚动容器发生浏览器原生滚动（`scroll` 事件）后回调，
    /// 参数为事件链与滚动视口的 `scrollLeft`/`scrollTop`（向下/向右为正）。
    /// 默认空实现：仅 Web DOM 后端使用。
    #[cfg(feature = "dom-backend")]
    fn on_dom_scroll(&self, _callback: Box<dyn FnMut(Vec<crate::DomNodeKey>, f64, f64)>) {}

    // macOS specific methods
    /// 返回窗口标题文本。
    fn get_title(&self) -> String {
        String::new()
    }
    /// 返回当前窗口的标签页组（macOS 标签页功能）。
    fn tabbed_windows(&self) -> Option<Vec<SystemWindowTab>> {
        None
    }
    /// 标签页栏是否可见。
    fn tab_bar_visible(&self) -> bool {
        false
    }
    /// 标记文档是否已编辑（macOS 窗口标题栏红点标记）。
    fn set_edited(&mut self, _edited: bool) {}
    /// 设置文档路径（macOS 标题栏显示文件名）。
    fn set_document_path(&self, _path: Option<&std::path::Path>) {}
    /// 设置 macOS 红绿灯按钮位置。
    #[cfg(target_os = "macos")]
    fn set_traffic_light_position(&self, _position: Point<Pixels>) {}
    /// 显示系统字符面板（emoji、特殊符号）。
    fn show_character_palette(&self) {}
    /// 处理标题栏双击事件（可自定义行为，如最大化/缩放）。
    fn titlebar_double_click(&self, _is_resizable: bool, _is_minimizable: bool) {}
    /// 注册"将标签页移至新窗口"回调。
    fn on_move_tab_to_new_window(&self, _callback: Box<dyn FnMut()>) {}
    /// 注册"合并所有窗口"回调。
    fn on_merge_all_windows(&self, _callback: Box<dyn FnMut()>) {}
    /// 注册"切换到上一个标签页"回调。
    fn on_select_previous_tab(&self, _callback: Box<dyn FnMut()>) {}
    /// 注册"切换到下一个标签页"回调。
    fn on_select_next_tab(&self, _callback: Box<dyn FnMut()>) {}
    /// 注册"切换标签页栏可见性"回调。
    fn on_toggle_tab_bar(&self, _callback: Box<dyn FnMut()>) {}
    /// 合并所有窗口为一个窗口的标签页。
    fn merge_all_windows(&self) {}
    /// 将当前标签页移至新窗口。
    fn move_tab_to_new_window(&self) {}
    /// 切换标签页总览视图（macOS Exposé 风格）。
    fn toggle_window_tab_overview(&self) {}
    /// 设置窗口的 tabbing identifier（控制标签页分组）。
    fn set_tabbing_identifier(&self, _identifier: Option<String>) {}

    /// 返回窗口的原始 HWND 句柄（仅 Windows；后端 `open_window` 登记用）。
    #[cfg(target_os = "windows")]
    fn get_raw_handle(&self) -> windows::Win32::Foundation::HWND;

    /// 返回窗口的内部边界（Linux 下包含 CSD 装饰区域）。
    fn inner_window_bounds(&self) -> WindowBounds {
        self.window_bounds()
    }
    /// 请求设置窗口装饰模式（客户端装饰/服务端装饰）。
    fn request_decorations(&self, _decorations: WindowDecorations) {}
    /// 在指定位置显示窗口系统菜单（Linux 右键标题栏）。
    fn show_window_menu(&self, _position: Point<Pixels>) {}
    /// 启动窗口拖拽移动（Linux CSD 模式下从自定义标题栏触发）。
    fn start_window_move(&self) {}
    /// 启动窗口边缘调整大小（Linux CSD 模式下从自定义边框触发）。
    fn start_window_resize(&self, _edge: ResizeEdge) {}
    /// 设置窗口输入区域（指定哪些区域接收鼠标事件，其余区域穿透）。
    fn set_input_region(&self, _region: Option<&[Bounds<Pixels>]>) {}
    /// 返回当前窗口装饰类型（客户端/服务端/无装饰）。
    fn window_decorations(&self) -> Decorations {
        Decorations::Server
    }
    /// 设置 Wayland app_id（用于窗口标识和桌面集成）。
    fn set_app_id(&mut self, _app_id: &str) {}
    /// 映射窗口（X11 下将窗口显示到屏幕）。
    ///
    /// Wayland 没有对应的显式操作：窗口在建窗时 `surface.commit()` 即隐式映射，
    /// 走此默认实现返回 `Ok(())` 并非失败，而是「平台隐式完成」。
    fn map_window(&mut self) -> anyhow::Result<()> {
        Ok(())
    }
    /// 返回窗口控件信息（最小化/最大化/关闭按钮位置）。
    fn window_controls(&self) -> WindowControls {
        WindowControls::default()
    }
    /// 设置客户端区域的内边距（Wayland layer-shell 排除区域）。
    fn set_client_inset(&self, _inset: Pixels) {}
    /// 返回 GPU 硬件信息（设备名称、显存等）。
    fn gpu_specs(&self) -> Option<GpuSpecs>;

    /// 更新输入法（IME）候选框的位置。
    fn update_ime_position(&self, _bounds: Bounds<Pixels>);

    /// 请求显示软键盘（移动端文字输入获焦时由核心调用；桌面平台默认无操作）。
    fn show_soft_keyboard(&self) {}

    /// 收起软键盘（焦点离开文字输入时由核心调用；桌面平台默认无操作）。
    fn hide_soft_keyboard(&self) {}

    /// 播放系统提示音。
    fn play_system_bell(&self) {}

    /// 初始化辅助功能适配器，注册辅助功能回调。
    fn a11y_init(&self, _callbacks: A11yCallbacks) {}

    /// 向辅助功能适配器提供无障碍树更新数据（accesskit）。
    fn a11y_tree_update(&self, _tree_update: accesskit::TreeUpdate) {}

    /// 使用指定场景渲染到 RGBA 图像纹理（仅测试用途）。
    #[cfg(any(test, feature = "test-support"))]
    fn as_test(&mut self) -> Option<&mut TestWindow> {
        None
    }

    /// 主动释放本窗口持有的无头渲染器 GPU context（仅测试用途）。
    ///
    /// 默认空实现：只有配置了 [`PlatformHeadlessRenderer`] 的测试窗口需要覆写。
    #[cfg(any(test, feature = "test-support"))]
    fn release_headless_renderer(&mut self) {}

    /// 将给定场景渲染到纹理并返回 RGBA 像素数据（仅测试用途）。
    /// 不会将帧呈现到屏幕，用于视觉测试。
    #[cfg(any(test, feature = "test-support"))]
    fn render_to_image(&self, _scene: &Scene) -> Result<RgbaImage> {
        anyhow::bail!("render_to_image not implemented for this platform")
    }

    /// 为窗口保留多少屏幕空间（逻辑像素），使其他窗口不遮挡它。
    ///
    /// Wayland 走 layer-shell 的 `set_exclusive_zone`，X11 走 EWMH strut
    /// （`_NET_WM_STRUT_PARTIAL`）；两边口径一致：从 `set_exclusive_edge` 指定的
    /// 屏幕边缘起，往外保留这么宽的一条区域，贴边面板取面板自身高度即可。
    /// 非正值表示不保留。只有面板类窗口（layer-shell / DOCK）设置才有意义。
    fn set_exclusive_zone(&self, _zone: Pixels) {}
    /// 指定 [`Self::set_exclusive_zone`] 作用于哪条屏幕边缘，必须是单一边缘
    /// （`TOP` / `BOTTOM` / `LEFT` / `RIGHT` 之一），多bit会被忽略。
    ///
    /// Wayland 只在角锚定表面上需要它，其余情况边缘由锚点推断；X11 的 strut
    /// 没有「保留哪条边」的默认推断，必须先确定边缘才会写入。
    #[cfg(all(target_os = "linux", any(feature = "wayland", feature = "x11")))]
    fn set_exclusive_edge(&self, _edge: layer_shell::Anchor) {}

    /// 请求用户注意力（任务栏闪烁/弹跳，提示用户查看窗口）。
    ///
    /// - X11：`WM_HINTS` urgency 位（`xdotool set_window --urgency 1` 同款）。
    /// - Windows：`FlashWindowEx` 闪烁任务栏按钮与标题栏一次。
    /// - macOS：`NSApplication.requestUserAttention` 弹跳 Dock 图标。
    /// - Wayland：无对应协议，走默认空操作。
    ///
    /// 窗口已激活时各实现应直接返回，避免打扰用户。需要跨端文字提示时请改用
    /// `App::show_notification`。
    fn request_attention(&self) {}

    /// 请求再出一帧（即使窗口当前没有失效区域）。
    ///
    /// 场景里有定时变换动画时由帧循环调用：动画只推进场景里的精灵、不重绘视图，
    /// 但仍然需要平台再交付一次帧回调。
    ///
    /// **默认实现为空**。各平台的实际情况：
    /// - Windows：`RedrawWindow(RDW_INVALIDATE|RDW_NOERASE|RDW_NOFRAME)`；
    /// - macOS：CVDisplayLink 以屏幕刷新率持续驱动帧回调，无需显式请求；
    /// - Android：按需帧源向 `AChoreographer` 投一发 vsync 回调（跨线程安全）；
    /// - Wayland：`complete_frame` 的 `surface.commit()` 会触发合成器的帧回调；
    /// - X11：尚未实现（需要在 xcb 连接上异步投递重绘请求；同步调 `refresh`
    ///   会在帧回调里递归，不能照抄）。X11 上动画目前只在其它事件引起出帧时推进。
    fn request_frame(&self) {}

    /// 设置窗口在屏幕上的位置。
    ///
    /// X11 / Windows 会真正设置；Wayland 只改内部 geometry，合成器可不尊重该请求；
    /// macOS 当前为空操作。调用方不应假定位置一定生效。
    fn set_position(&mut self, _position: Point<Pixels>) {}

    /// 隐藏窗口（从任务栏移除，托盘模式下使用）。
    fn hide(&self) {}

    /// 设置鼠标事件是否穿透窗口（桌面宠物/覆盖层场景）。
    fn set_mouse_passthrough(&self, _passthrough: bool) {}

    /// 设置标题栏是否可见（控制自定义标题栏/原生标题栏切换）。
    ///
    /// Windows 切换标准窗口样式，X11 清零 Motif `_MOTIF_WM_HINTS` 的装饰位（整个原生
    /// 框架消失）；Wayland 没有对应协议，macOS 侧未实现，两者都是空操作。
    fn set_titlebar_visible(&self, _visible: bool) {}

    /// 设置输入框的语义内容类型（如 `password`、`email`），
    /// 供系统输入法/自动填充识别。macOS 通过 `NSTextContent` 实现，其他平台为空操作。
    fn set_text_content_type(&self, _content_type: Option<&'static str>) {}
}

/// 无头窗口渲染器，可生成真实渲染输出。
#[cfg(any(test, feature = "test-support"))]
pub trait PlatformHeadlessRenderer {
    /// 渲染场景并作为 RGBA 图像返回结果
    fn render_scene_to_image(
        &mut self,
        scene: &Scene,
        size: Size<DevicePixels>,
    ) -> Result<RgbaImage>;

    /// 渲染场景到离屏目标，不读取结果
    ///
    /// 这是绘制到真实窗口的无头等效操作：它执行与绘制到真实窗口相同的 CPU 端场景编码和 GPU 提交，但不阻塞 GPU 完成或复制像素回来
    fn render_scene(&mut self, scene: &Scene, size: Size<DevicePixels>) -> Result<()>;

    /// 返回此渲染器使用的精灵图集
    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas>;

    /// 主动释放渲染器持有的 GPU 资源（设备句柄、管线、离屏纹理）。
    ///
    /// 无头截图链路在取完图像后调用它，让 GPU context 在进程退出前就释放，
    /// 而不是等上下文/窗口作用域结束时隐式 drop。默认空实现兼容不持 GPU
    /// 资源的渲染器；实现方应保证本方法幂等且调用后本渲染器不再用于渲染。
    fn destroy_gpu_context(&mut self) {}
}

/// 带元数据的可运行任务类型别名。
/// 之前是单变体枚举，现在简化为直接类型别名。
#[doc(hidden)]
pub type RunnableVariant = Runnable<RunnableMeta>;

#[doc(hidden)]
pub type TimerResolutionGuard = rgpui_util::Deferred<Box<dyn FnOnce() + Send>>;

#[doc(hidden)]
pub enum TasksIncluded {
    OnlyCompleted,
    CompletedAndRunning,
}

/// 此类型公开是为了测试宏可以生成和使用它，但不应视为公共 API 的一部分。
#[doc(hidden)]
pub trait PlatformDispatcher: Send + Sync {
    fn is_main_thread(&self) -> bool;
    fn dispatch(&self, runnable: RunnableVariant, priority: Priority);
    fn dispatch_on_main_thread(&self, runnable: RunnableVariant, priority: Priority);
    fn dispatch_after(&self, duration: Duration, runnable: RunnableVariant);

    fn spawn_realtime(&self, f: Box<dyn FnOnce() + Send>);

    fn now(&self) -> Instant {
        Instant::now()
    }

    fn increase_timer_resolution(&self) -> TimerResolutionGuard {
        rgpui_util::defer(Box::new(|| {}))
    }

    #[cfg(any(test, feature = "test-support"))]
    fn as_test(&self) -> Option<&TestDispatcher> {
        None
    }

    // 此 cfg 必须与 `threaded_dispatcher` 模块的匹配，该模块在编译时实现此方法
    #[cfg(all(
        any(test, feature = "test-support"),
        any(
            target_os = "windows",
            target_os = "linux",
            target_os = "macos",
            target_family = "wasm"
        )
    ))]
    fn as_threaded(&self) -> Option<&ThreadedDispatcher> {
        None
    }
}

/// 平台文本系统抽象 — 提供字体加载、字形光栅化、文本排版等能力。各平台需实现此 trait。
pub trait PlatformTextSystem: Send + Sync {
    /// 加载指定的字体数据（TTF/OTF 字节流）。
    fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> Result<()>;
    /// 获取所有可用的字体名称。
    fn all_font_names(&self) -> Vec<String>;
    /// 根据字体描述符获取字体 ID。
    fn font_id(&self, descriptor: &Font) -> Result<FontId>;
    /// 获取字体的度量信息。
    fn font_metrics(&self, font_id: FontId) -> FontMetrics;
    /// 获取字形的排版边界。
    fn typographic_bounds(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Bounds<f32>>;
    /// 获取字形的前进宽度。
    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Size<f32>>;
    /// 获取字符对应的字形 ID。
    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId>;
    /// 获取字形的光栅化边界。
    fn glyph_raster_bounds(&self, params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>>;
    /// 光栅化字形。
    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        raster_bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>)>;
    /// 使用给定的字体运行（Font Run）排版一行文本。
    fn layout_line(&self, text: &str, font_size: Pixels, runs: &[FontRun]) -> LineLayout;
    /// 返回给定字体和大小的推荐文本渲染模式。
    fn recommended_rendering_mode(&self, _font_id: FontId, _font_size: Pixels)
    -> TextRenderingMode;
    /// 返回以给定颜色绘制字形时使用的膨胀级别。
    fn glyph_dilation_for_color(&self, _color: Hsla) -> u8 {
        0
    }
}

/// 空操作文本系统实现，所有方法返回默认值。用于测试或无文本系统需求的平台。
pub struct NoopTextSystem;

impl NoopTextSystem {
    /// 创建一个新的空操作文本系统实例。
    pub fn new() -> Self {
        Self
    }
}

impl PlatformTextSystem for NoopTextSystem {
    fn add_fonts(&self, _fonts: Vec<Cow<'static, [u8]>>) -> Result<()> {
        Ok(())
    }

    fn all_font_names(&self) -> Vec<String> {
        Vec::new()
    }

    fn font_id(&self, _descriptor: &Font) -> Result<FontId> {
        Ok(FontId(1))
    }

    fn font_metrics(&self, _font_id: FontId) -> FontMetrics {
        FontMetrics {
            units_per_em: 1000,
            ascent: 1025.0,
            descent: -275.0,
            line_gap: 0.0,
            underline_position: -95.0,
            underline_thickness: 60.0,
            cap_height: 698.0,
            x_height: 516.0,
            bounding_box: Bounds {
                origin: Point {
                    x: -260.0,
                    y: -245.0,
                },
                size: Size {
                    width: 1501.0,
                    height: 1364.0,
                },
            },
        }
    }

    fn typographic_bounds(&self, _font_id: FontId, _glyph_id: GlyphId) -> Result<Bounds<f32>> {
        Ok(Bounds {
            origin: Point { x: 54.0, y: 0.0 },
            size: size(392.0, 528.0),
        })
    }

    fn advance(&self, _font_id: FontId, glyph_id: GlyphId) -> Result<Size<f32>> {
        Ok(size(600.0 * glyph_id.0 as f32, 0.0))
    }

    fn glyph_for_char(&self, _font_id: FontId, ch: char) -> Option<GlyphId> {
        Some(GlyphId(ch.len_utf16() as u32))
    }

    fn glyph_raster_bounds(&self, _params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>> {
        Ok(Default::default())
    }

    fn rasterize_glyph(
        &self,
        _params: &RenderGlyphParams,
        raster_bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>)> {
        Ok((raster_bounds.size, Vec::new()))
    }

    fn layout_line(&self, text: &str, font_size: Pixels, _runs: &[FontRun]) -> LineLayout {
        let mut position = px(0.);
        let metrics = self.font_metrics(FontId(0));
        // NoopTextSystem 自身的 glyph_for_char 恒返回 Some、advance 恒返回 Ok
        let glyph = invariant(
            self.glyph_for_char(FontId(0), 'm'),
            "NoopTextSystem：字符 'm' 必有字形",
        );
        let advance = invariant_result(
            self.advance(FontId(0), glyph),
            "NoopTextSystem：advance 必成功",
        );
        let em_width = font_size * advance.width / metrics.units_per_em as f32;
        let mut glyphs = Vec::new();
        for (ix, c) in text.char_indices() {
            if let Some(glyph) = self.glyph_for_char(FontId(0), c) {
                glyphs.push(ShapedGlyph {
                    id: glyph,
                    position: point(position, px(0.)),
                    index: ix,
                    is_emoji: glyph.0 == 2,
                });
                if glyph.0 == 2 {
                    position += em_width * 2.0;
                } else {
                    position += em_width;
                }
            } else {
                position += em_width
            }
        }
        let mut runs = Vec::default();
        if !glyphs.is_empty() {
            runs.push(ShapedRun {
                font_size: px(16.0),
                font_id: FontId(0),
                glyphs,
            });
        } else {
            position = px(0.);
        }

        LineLayout {
            font_size,
            width: position,
            ascent: font_size * (metrics.ascent / metrics.units_per_em as f32),
            descent: font_size * (metrics.descent / metrics.units_per_em as f32),
            runs,
            len: text.len(),
        }
    }

    fn recommended_rendering_mode(
        &self,
        _font_id: FontId,
        _font_size: Pixels,
    ) -> TextRenderingMode {
        TextRenderingMode::Grayscale
    }
}

// Adapted from https://github.com/microsoft/terminal/blob/1283c0f5b99a2961673249fa77c6b986efb5086c/src/renderer/atlas/dwrite.cpp
// Copyright (c) Microsoft Corporation.
// Licensed under the MIT license.
/// 计算亚像素文本渲染的伽马校正比率。
pub fn get_gamma_correction_ratios(gamma: f32) -> [f32; 4] {
    const GAMMA_INCORRECT_TARGET_RATIOS: [[f32; 4]; 13] = [
        [0.0000 / 4.0, 0.0000 / 4.0, 0.0000 / 4.0, 0.0000 / 4.0], // gamma = 1.0
        [0.0166 / 4.0, -0.0807 / 4.0, 0.2227 / 4.0, -0.0751 / 4.0], // gamma = 1.1
        [0.0350 / 4.0, -0.1760 / 4.0, 0.4325 / 4.0, -0.1370 / 4.0], // gamma = 1.2
        [0.0543 / 4.0, -0.2821 / 4.0, 0.6302 / 4.0, -0.1876 / 4.0], // gamma = 1.3
        [0.0739 / 4.0, -0.3963 / 4.0, 0.8167 / 4.0, -0.2287 / 4.0], // gamma = 1.4
        [0.0933 / 4.0, -0.5161 / 4.0, 0.9926 / 4.0, -0.2616 / 4.0], // gamma = 1.5
        [0.1121 / 4.0, -0.6395 / 4.0, 1.1588 / 4.0, -0.2877 / 4.0], // gamma = 1.6
        [0.1300 / 4.0, -0.7649 / 4.0, 1.3159 / 4.0, -0.3080 / 4.0], // gamma = 1.7
        [0.1469 / 4.0, -0.8911 / 4.0, 1.4644 / 4.0, -0.3234 / 4.0], // gamma = 1.8
        [0.1627 / 4.0, -1.0170 / 4.0, 1.6051 / 4.0, -0.3347 / 4.0], // gamma = 1.9
        [0.1773 / 4.0, -1.1420 / 4.0, 1.7385 / 4.0, -0.3426 / 4.0], // gamma = 2.0
        [0.1908 / 4.0, -1.2652 / 4.0, 1.8650 / 4.0, -0.3476 / 4.0], // gamma = 2.1
        [0.2031 / 4.0, -1.3864 / 4.0, 1.9851 / 4.0, -0.3501 / 4.0], // gamma = 2.2
    ];

    const NORM13: f32 = ((0x10000 as f64) / (255.0 * 255.0) * 4.0) as f32;
    const NORM24: f32 = ((0x100 as f64) / (255.0) * 4.0) as f32;

    let index = ((gamma * 10.0).round() as usize).clamp(10, 22) - 10;
    let ratios = GAMMA_INCORRECT_TARGET_RATIOS[index];

    [
        ratios[0] * NORM13,
        ratios[1] * NORM24,
        ratios[2] * NORM13,
        ratios[3] * NORM24,
    ]
}

/// 精灵图集的缓存键，标识一种可渲染的图元（字形、SVG 或图像）。
#[derive(PartialEq, Eq, Hash, Clone)]
pub enum AtlasKey {
    /// 字形图元
    Glyph(RenderGlyphParams),
    /// SVG 矢量图元
    Svg(RenderSvgParams),
    /// 位图图像图元
    Image(RenderImageParams),
}

impl AtlasKey {
    /// 返回该图集键的纹理类型。
    pub fn texture_kind(&self) -> AtlasTextureKind {
        match self {
            AtlasKey::Glyph(params) => {
                if params.is_emoji {
                    AtlasTextureKind::Polychrome
                } else if params.subpixel_rendering {
                    AtlasTextureKind::Subpixel
                } else {
                    AtlasTextureKind::Monochrome
                }
            }
            AtlasKey::Svg(_) => AtlasTextureKind::Monochrome,
            AtlasKey::Image(_) => AtlasTextureKind::Polychrome,
        }
    }
}

impl From<RenderGlyphParams> for AtlasKey {
    fn from(params: RenderGlyphParams) -> Self {
        Self::Glyph(params)
    }
}

impl From<RenderSvgParams> for AtlasKey {
    fn from(params: RenderSvgParams) -> Self {
        Self::Svg(params)
    }
}

impl From<RenderImageParams> for AtlasKey {
    fn from(params: RenderImageParams) -> Self {
        Self::Image(params)
    }
}

/// 平台精灵图集抽象 — 管理 GPU 纹理中的图元缓存（字形、SVG、图像）。
pub trait PlatformAtlas {
    /// 根据键获取图集瓦片，若不存在则通过 build 闭包创建并插入。
    fn get_or_insert_with<'a>(
        &self,
        key: &AtlasKey,
        build: &mut dyn FnMut() -> Result<Option<(Size<DevicePixels>, Cow<'a, [u8]>)>>,
    ) -> Result<Option<AtlasTile>>;
    /// 从图集中移除指定键对应的瓦片。
    fn remove(&self, key: &AtlasKey);
    /// 测试断言用：图集是否包含指定键（默认实现恒返回 false）。
    #[cfg(any(test, feature = "test-support"))]
    fn contains(&self, _key: &AtlasKey) -> bool {
        false
    }
}

#[doc(hidden)]
pub struct AtlasTextureList<T> {
    pub textures: Vec<Option<T>>,
    pub free_list: Vec<usize>,
}

impl<T> Default for AtlasTextureList<T> {
    fn default() -> Self {
        Self {
            textures: Vec::default(),
            free_list: Vec::default(),
        }
    }
}

impl<T> ops::Index<usize> for AtlasTextureList<T> {
    type Output = Option<T>;

    fn index(&self, index: usize) -> &Self::Output {
        &self.textures[index]
    }
}

impl<T> AtlasTextureList<T> {
    #[allow(unused)]
    pub fn drain(&mut self) -> std::vec::Drain<'_, Option<T>> {
        self.free_list.clear();
        self.textures.drain(..)
    }

    pub fn iter_mut(&mut self) -> impl DoubleEndedIterator<Item = &mut T> {
        self.textures.iter_mut().flatten()
    }
}

/// 精灵图集中的一块瓦片，描述其在纹理中的位置和边距。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct AtlasTile {
    /// 该瓦片所属的纹理。
    pub texture_id: AtlasTextureId,
    /// 该瓦片在其纹理内的唯一 ID。
    pub tile_id: TileId,
    /// 瓦片内容周围的像素边距。
    pub padding: u32,
    /// 该瓦片在纹理中的边界区域。
    pub bounds: Bounds<DevicePixels>,
}

/// 图集纹理的唯一标识符，包含索引和内容类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(C)]
pub struct AtlasTextureId {
    // 使用 u32 而非 usize 以兼容 Metal Shader Language
    /// 该纹理在图集中的索引。
    pub index: u32,
    /// 该纹理中存储的内容类型。
    pub kind: AtlasTextureKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(C)]
/// 图集纹理的内容类型，决定颜色格式和渲染路径。
pub enum AtlasTextureKind {
    /// 单色（灰度字形）
    Monochrome,
    /// 多色（彩色图像、Emoji）
    Polychrome,
    /// 亚像素渲染（LCD 抗锯齿字形）
    Subpixel,
}

/// 图集瓦片的唯一标识符，封装 etagere 分配器的序列化 ID。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(C)]
pub struct TileId(pub u32);

impl From<etagere::AllocId> for TileId {
    fn from(id: etagere::AllocId) -> Self {
        Self(id.serialize())
    }
}

impl From<TileId> for etagere::AllocId {
    fn from(id: TileId) -> Self {
        Self::deserialize(id.0)
    }
}

/// 输入处理器快照：供移动端输入法查询光标上下文（UTF-16 偏移）。
///
/// Java `InputConnection.getTextBeforeCursor` 等查询必须同步返回，而文本在
/// native 线程的 `InputHandler` 里；native 侧据此生成快照、单向推给 Java，
/// Java 查询读本地缓存，避免 Java UI 线程阻塞等 native（ANR + 死锁）。
#[derive(Clone, Debug, Default)]
pub struct ImeSnapshot {
    /// 聚焦输入框全文（UTF-8 字符串，偏移按 UTF-16 计）。
    pub text: String,
    /// 选区起点（UTF-16 偏移）。
    pub selection_start: usize,
    /// 选区终点（UTF-16 偏移）。
    pub selection_end: usize,
    /// 组合串起点（UTF-16 偏移，无组合为 None）。
    pub marked_start: Option<usize>,
    /// 组合串终点（UTF-16 偏移）。
    pub marked_end: Option<usize>,
}

/// 输入法编辑器（IME）组合事件（移动端 `InputConnection` / 桌面 IME 统一通道）。
#[derive(Clone, Debug)]
pub enum ImeEvent {
    /// 提交确定文本（替换当前选区）。
    Commit(String),
    /// 设置组合串（未确认，下划线显示）。
    SetComposing {
        /// 组合串文本。
        text: String,
        /// IME 的 `newCursor` 语义（>0 相对组合尾 -1，<=0 相对组合头）。
        cursor: i32,
    },
    /// 结束组合（确认当前组合串）。
    FinishComposing,
    /// 删除光标前后文本（UTF-16 单位，超界由实现钳制）。
    DeleteSurrounding {
        /// 光标前删除数。
        before: i32,
        /// 光标后删除数。
        after: i32,
    },
    /// 输入法移动光标/选区（Android `InputConnection.setSelection`）。
    /// 偏移以 UTF-16 单元计。
    SetSelection {
        /// 选区起点。
        start: usize,
        /// 选区终点。
        end: usize,
    },
    /// 请求把当前输入框状态写入共享槽（Android IME 查询用）。
    ///
    /// 由原生事件线程经 `handle_ime` 投递，在持有 `&mut Window`/`&mut App` 的
    /// 上下文里读取 `InputHandler`，结果写回槽；调用方只在此线程读取，
    /// Java 侧不阻塞等待。
    Snapshot(std::sync::Arc<parking_lot::Mutex<Option<ImeSnapshot>>>),
}

/// 计算 IME 删除的 UTF-16 范围，端点向外对齐到字符边界，避免劈开代理对。
///
/// Android 的 `deleteSurroundingText` 以 UTF-16 单元计数；emoji 等增补平面
/// 字符占两个单元，直接相减/相加可能落在代理对中间，删出无效字符串。
fn ime_deletion_range(
    text: &str,
    selection: ops::Range<usize>,
    before: usize,
    after: usize,
) -> ops::Range<usize> {
    let mut boundaries = vec![0usize];
    for ch in text.chars() {
        let next = boundaries.last().copied().unwrap_or(0) + ch.len_utf16();
        boundaries.push(next);
    }
    let last = boundaries.len() - 1;
    let start_offset = selection.start.saturating_sub(before);
    let end_offset = selection
        .end
        .saturating_add(after)
        .min(boundaries.last().copied().unwrap_or(0));
    // 起点向下取整到字符边界，终点向上取整，宁可多删一个完整字符也不劈开。
    let start_index = boundaries
        .partition_point(|offset| *offset <= start_offset)
        .saturating_sub(1);
    let end_index = boundaries.partition_point(|offset| *offset < end_offset);
    boundaries[start_index]..boundaries[end_index.min(last)]
}

/// 计算 Android `setComposingText` 的 `newCursorPosition` 对应的光标位置。
///
/// 返回相对**新组合串开头**的 UTF-16 偏移（`0..=composing_len`），供
/// [`PlatformInputHandler::apply_ime_event`] 交给 `replace_and_mark_text_in_range`
/// 的 `new_selected_range_utf16`——下游会把它当作相对新插入文本的偏移，
/// 因此这里绝不能混入文档的绝对偏移，否则长句中光标会落到组合串中间。
///
/// Android 语义：`cursor > 0` 表示相对组合串**末尾**（`1` = 紧跟文本，
/// `2` = 末尾后一位）；`cursor <= 0` 表示相对组合串**开头**（`0` = 开头，
/// 负数钳到开头）。`composing_len` 是组合串的 UTF-16 单元数。
fn ime_composing_caret(composing_len: usize, cursor: i32) -> usize {
    if cursor > 0 {
        // 末尾 + (cursor - 1)：cursor=1 → composing_len，cursor=2 → +1。
        composing_len.saturating_add(cursor.saturating_sub(1) as usize)
    } else {
        // 相对开头，负位置钳到 0。
        0
    }
}

/// 把输入法给出的选区端点钳到文档长度并规整方向。
fn ime_selection_range(start: usize, end: usize, len: usize) -> ops::Range<usize> {
    let start = start.min(len);
    let end = end.min(len);
    if start <= end { start..end } else { end..start }
}

/// 平台输入处理器：持有窗口异步上下文与核心输入处理器。
pub struct PlatformInputHandler {
    cx: AsyncWindowContext,
    handler: Box<dyn InputHandler>,
}
impl PlatformInputHandler {
    /// 创建新的输入处理器。
    pub fn new(cx: AsyncWindowContext, handler: Box<dyn InputHandler>) -> Self {
        Self { cx, handler }
    }

    /// 获取当前选中的文本范围（UTF-16 偏移）。
    pub fn selected_text_range(&mut self, ignore_disabled_input: bool) -> Option<UTF16Selection> {
        self.cx
            .update(|window, cx| {
                self.handler
                    .selected_text_range(ignore_disabled_input, window, cx)
            })
            .ok()
            .flatten()
    }

    /// 获取当前标记（未确认）文本的范围。
    pub fn marked_text_range(&mut self) -> Option<Range<usize>> {
        self.cx
            .update(|window, cx| self.handler.marked_text_range(window, cx))
            .ok()
            .flatten()
    }

    /// 获取指定 UTF-16 范围内的文本内容。
    pub fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
    ) -> Option<String> {
        self.cx
            .update(|window, cx| {
                self.handler
                    .text_for_range(range_utf16, adjusted, window, cx)
            })
            .ok()
            .flatten()
    }

    /// 替换指定范围内的文本。
    pub fn replace_text_in_range(&mut self, replacement_range: Option<Range<usize>>, text: &str) {
        self.cx
            .update(|window, cx| {
                self.handler
                    .replace_text_in_range(replacement_range, text, window, cx);
            })
            .ok();
    }

    /// 替换指定范围内的文本并设置标记（IME 组合文本）。
    pub fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
    ) {
        self.cx
            .update(|window, cx| {
                self.handler.replace_and_mark_text_in_range(
                    range_utf16,
                    new_text,
                    new_selected_range,
                    window,
                    cx,
                )
            })
            .ok();
    }

    /// 清除标记文本（确认输入）。
    pub fn unmark_text(&mut self) {
        self.cx
            .update(|window, cx| self.handler.unmark_text(window, cx))
            .ok();
    }

    /// 直接把选区设为给定 UTF-16 范围。
    ///
    /// Web 平台在浏览器原生拖选结束后用它把选区回写给框架：DOM 里的选区只存在
    /// 于浏览器，不同步进核心的话，接着输入会插在框架自己的光标处，而不是替换
    /// 用户看到的那段选中内容。
    pub fn set_selected_text_range(&mut self, start: usize, end: usize) {
        let _ = self.cx.update(|window, cx| {
            let len = self
                .handler
                .text_length_utf16(window, cx)
                .or_else(|| {
                    self.handler
                        .text_for_range(0..usize::MAX, &mut None, window, cx)
                        .map(|text| text.encode_utf16().count())
                })
                .unwrap_or(usize::MAX);
            self.handler
                .set_selected_text_range(ime_selection_range(start, end, len), window, cx);
        });
    }

    /// 获取指定 UTF-16 范围在屏幕上的边界矩形。
    pub fn bounds_for_range(&mut self, range_utf16: Range<usize>) -> Option<Bounds<Pixels>> {
        self.cx
            .update(|window, cx| self.handler.bounds_for_range(range_utf16, window, cx))
            .ok()
            .flatten()
    }

    /// macOS: 是否启用长按弹出字符面板功能。
    pub fn apple_press_and_hold_enabled(&mut self) -> bool {
        self.handler.apple_press_and_hold_enabled()
    }

    /// 直接分发文本输入（绕过 IME 组合流程）。
    pub fn dispatch_input(&mut self, input: &str, window: &mut Window, cx: &mut App) {
        self.handler.replace_text_in_range(None, input, window, cx);
    }

    /// 直接应用 IME 组合事件（调用方已持有 `window`/`cx` 时用，如窗口事件分发内部；
    /// 不经过 `AsyncWindowContext::update`，在 App 已借出时后者会静默失败）。
    pub fn apply_ime_event(&mut self, event: &ImeEvent, window: &mut Window, cx: &mut App) {
        match event {
            ImeEvent::Snapshot(slot) => {
                let mut snapshot = ImeSnapshot {
                    text: self
                        .handler
                        .text_for_range(0..usize::MAX, &mut None, window, cx)
                        .unwrap_or_default(),
                    ..ImeSnapshot::default()
                };
                if let Some(selection) = self.handler.selected_text_range(false, window, cx) {
                    snapshot.selection_start = selection.range.start;
                    snapshot.selection_end = selection.range.end;
                }
                if let Some(marked) = self.handler.marked_text_range(window, cx) {
                    snapshot.marked_start = Some(marked.start);
                    snapshot.marked_end = Some(marked.end);
                }
                *slot.lock() = Some(snapshot);
            }
            ImeEvent::Commit(text) => {
                self.handler.replace_text_in_range(None, text, window, cx);
            }
            ImeEvent::SetComposing { text, cursor } => {
                let composing_len = text.encode_utf16().count();
                // `new_selected_range_utf16` 是相对新组合串的偏移（下游
                // `replace_and_mark_text_in_range` 内部再叠加替换段起点），
                // 因此这里只算相对组合串的 caret，不加文档绝对偏移 anchor：
                // 短句/单字时旧公式被钳制掩盖，长句游标记为 0 时会落到组合串
                // 中间，逐词累积错位（AND-001）。
                let caret = ime_composing_caret(composing_len, *cursor).min(composing_len);
                self.handler.replace_and_mark_text_in_range(
                    None,
                    text,
                    Some(caret..caret),
                    window,
                    cx,
                );
            }
            ImeEvent::SetSelection { start, end } => {
                // 端点钳到文档 UTF-16 长度，避免输入法给出越界选区。
                let len = self
                    .handler
                    .text_length_utf16(window, cx)
                    .or_else(|| {
                        self.handler
                            .text_for_range(0..usize::MAX, &mut None, window, cx)
                            .map(|text| text.encode_utf16().count())
                    })
                    .unwrap_or(usize::MAX);
                self.handler.set_selected_text_range(
                    ime_selection_range(*start, *end, len),
                    window,
                    cx,
                );
            }
            ImeEvent::FinishComposing => {
                self.handler.unmark_text(window, cx);
            }
            ImeEvent::DeleteSurrounding { before, after } => {
                if let Some(selection) = self.handler.selected_text_range(false, window, cx) {
                    if let Some(text) =
                        self.handler
                            .text_for_range(0..usize::MAX, &mut None, window, cx)
                    {
                        // 直接按 UTF-16 数字减法会劈开 emoji 的代理对，留下无效
                        // 的半个字符。把端点向外对齐到字符边界（移植自 gpui-mobile）。
                        let range = ime_deletion_range(
                            &text,
                            selection.range,
                            (*before).max(0) as usize,
                            (*after).max(0) as usize,
                        );
                        if range.start < range.end {
                            self.handler
                                .replace_text_in_range(Some(range), "", window, cx);
                        }
                    }
                }
            }
        }
    }

    /// 计算 IME 候选框的屏幕位置（基于标记文本范围和选区位置）。
    pub fn compute_ime_candidate_bounds(
        marked_range: Option<Range<usize>>,
        selection: &UTF16Selection,
        mut bounds_for_range: impl FnMut(Range<usize>) -> Option<Bounds<Pixels>>,
    ) -> Option<Bounds<Pixels>> {
        if let Some(marked_range) = marked_range {
            // Default to the start of the marked (composing) range.
            let mut line_start = marked_range.start;

            // Walk backward from the caret looking for a line break. A change in
            // the Y coordinate means we crossed into the previous visual line, so
            // the line start is one position after the break point.
            let caret = selection.range.end;
            if let Some(caret_bounds) = bounds_for_range(caret..caret) {
                for i in (marked_range.start..caret).rev() {
                    if let Some(b) = bounds_for_range(i..i) {
                        if (b.origin.y - caret_bounds.origin.y).abs() > px(0.1) {
                            line_start = i + 1;
                            break;
                        }
                    }
                }
            }
            bounds_for_range(line_start..line_start)
        } else {
            // No active composition  — use the selection endpoint.
            let offset = if selection.reversed {
                selection.range.start
            } else {
                selection.range.end
            };
            bounds_for_range(offset..offset)
        }
    }

    /// 获取当前选中文本的边界框。
    pub fn selected_bounds(&mut self, window: &mut Window, cx: &mut App) -> Option<Bounds<Pixels>> {
        let marked_range = self.handler.marked_text_range(window, cx);
        let selection = self.handler.selected_text_range(true, window, cx)?;
        Self::compute_ime_candidate_bounds(marked_range, &selection, |range| {
            self.handler.bounds_for_range(range, window, cx)
        })
    }

    /// 获取 IME 候选区域的边界框。
    pub fn ime_candidate_bounds(&mut self) -> Option<Bounds<Pixels>> {
        let marked_range = self.marked_text_range();
        let selection = self.selected_text_range(true)?;
        Self::compute_ime_candidate_bounds(marked_range, &selection, |range| {
            self.bounds_for_range(range)
        })
    }

    /// 根据屏幕坐标返回最近的字符索引。
    #[allow(unused)]
    pub fn character_index_for_point(&mut self, point: Point<Pixels>) -> Option<usize> {
        self.cx
            .update(|window, cx| self.handler.character_index_for_point(point, window, cx))
            .ok()
            .flatten()
    }

    /// 查询当前是否接受文本输入。
    pub fn accepts_text_input(&mut self, window: &mut Window, cx: &mut App) -> bool {
        self.handler.accepts_text_input(window, cx)
    }

    /// 查询当前是否接受文本输入（异步版本）。
    pub fn query_accepts_text_input(&mut self) -> bool {
        self.cx
            .update(|window, cx| self.handler.accepts_text_input(window, cx))
            .unwrap_or(true)
    }

    /// 参见 [`InputHandler::prefers_ime_for_printable_keys`]。
    ///
    /// 这不是对处理器简单的委托：当多按键绑定处于待处理状态时，无论处理器的偏好如何，
    /// 该函数都会返回 `false`，因为下一个可打印按键可能完成一个前缀已绕过 IME 的绑定。
    pub fn query_prefers_ime_for_printable_keys(&mut self) -> bool {
        self.cx
            .update(|window, cx| {
                // 下一个可打印按键可能完成一个前缀已绕过 IME 的按键组合。
                !window.has_pending_keystrokes()
                    && self.handler.prefers_ime_for_printable_keys(window, cx)
            })
            .unwrap_or(false)
    }
}

/// 表示文本缓冲区中的选区，以 UTF16 字符为单位。
/// 与 Range 不同，选区的头部可能在尾部之前。
#[derive(Debug)]
pub struct UTF16Selection {
    /// 该选区对应的文档中文本的范围（以 UTF16 字符为单位）。
    pub range: Range<usize>,
    /// 选区的头部是否在范围的起始位置（true）或结束位置（false）。
    pub reversed: bool,
}

/// Zed 的平台 IME 系统文本输入处理接口。
/// 目前是 NSTextInputClient API 的 1:1 映射：
///
/// <https://developer.apple.com/documentation/appkit/nstextinputclient>
pub trait InputHandler: 'static {
    /// 获取用户当前选中文本的范围（如果有）。
    /// 对应 [selectedRange()](https://developer.apple.com/documentation/appkit/nstextinputclient/1438242-selectedrange)
    ///
    /// 返回值以 UTF-16 字符为单位，范围从 0 到文档长度。
    fn selected_text_range(
        &mut self,
        ignore_disabled_input: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<UTF16Selection>;

    /// 获取当前标记（未确认）文本的范围（如果有）。
    /// 对应 [markedRange()](https://developer.apple.com/documentation/appkit/nstextinputclient/1438250-markedrange)
    ///
    /// 返回值以 UTF-16 字符为单位，范围从 0 到文档长度。
    fn marked_text_range(&mut self, window: &mut Window, cx: &mut App) -> Option<Range<usize>>;

    /// 获取给定文档范围内的文本（以 UTF-16 字符为单位）。
    /// 对应 [attributedSubstring(forProposedRange: actualRange:)](https://developer.apple.com/documentation/appkit/nstextinputclient/1438238-attributedsubstring)
    ///
    /// range_utf16 以 UTF-16 字符为单位。
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<String>;

    /// 用给定文本替换文档中指定范围的文本。
    /// 对应 [insertText(_:replacementRange:)](https://developer.apple.com/documentation/appkit/nstextinputclient/1438258-inserttext)
    ///
    /// replacement_range 以 UTF-16 字符为单位。
    fn replace_text_in_range(
        &mut self,
        replacement_range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    );

    /// 用给定文本替换文档中指定范围的文本，
    /// 并将给定文本标记为 IME「组合」状态的一部分。
    /// 对应 [setMarkedText(_:selectedRange:replacementRange:)](https://developer.apple.com/documentation/appkit/nstextinputclient/1438246-setmarkedtext)
    ///
    /// range_utf16 以 UTF-16 字符为单位。
    /// new_selected_range 以 UTF-16 字符为单位。
    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    );

    /// 移除文档中的 IME「组合」状态。
    /// 对应 [unmarkText()](https://developer.apple.com/documentation/appkit/nstextinputclient/1438239-unmarktext)
    fn unmark_text(&mut self, window: &mut Window, cx: &mut App);

    /// 获取给定文档范围在屏幕坐标中的边界区域。
    /// 对应 [firstRect(forCharacterRange:actualRange:)](https://developer.apple.com/documentation/appkit/nstextinputclient/1438240-firstrect)
    ///
    /// 用于定位 IME 候选窗口。
    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>>;

    /// 获取给定点在 UTF16 字符中的字符偏移量。
    ///
    /// 对应 [characterIndexForPoint:](https://developer.apple.com/documentation/appkit/nstextinputclient/characterindex(for:))
    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<usize>;

    /// 允许输入上下文选择接收原始按键重复，而非将其发送到平台。
    /// TODO: 理想情况下应能通过 NSUserDefaults 设置 ApplePressAndHoldEnabled
    /// （iTerm 就是这样做的），但目前似乎不生效。
    fn apple_press_and_hold_enabled(&mut self) -> bool {
        true
    }

    /// 返回此处理器是否接受要插入的文本输入。
    fn accepts_text_input(&mut self, _window: &mut Window, _cx: &mut App) -> bool {
        true
    }

    /// 返回在非 ASCII 输入源（如日语、韩语、中文 IME）激活时，
    /// 可打印按键是否应在按键绑定匹配之前先路由到 IME。
    /// 这防止了 `jj` 等多击按键绑定拦截 IME 应该组合的按键。
    ///
    /// 默认为 `false`。编辑器根据是否期望字符输入来覆盖此值
    /// （例如 Vim 插入模式返回 `true`，正常模式返回 `false`）。
    /// 终端保持默认的 `false`，以便原始按键到达终端进程。
    fn prefers_ime_for_printable_keys(&mut self, _window: &mut Window, _cx: &mut App) -> bool {
        false
    }

    /// 设置输入中的选中文本范围。
    fn set_selected_text_range(
        &mut self,
        _range_utf16: Range<usize>,
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }

    /// 获取元素在屏幕坐标中的边界区域。
    fn element_bounds(&mut self, _window: &mut Window, _cx: &mut App) -> Option<Bounds<Pixels>> {
        None
    }

    /// 获取文本的长度（以 UTF-16 字符为单位）。
    fn text_length_utf16(&mut self, _window: &mut Window, _cx: &mut App) -> Option<usize> {
        None
    }
}

/// 创建窗口时可配置的变量
#[derive(Debug)]
pub struct WindowOptions {
    /// 指定窗口在屏幕坐标中的状态和边界。
    /// - `None`：继承边界。
    /// - `Some(WindowBounds)`：以对应的状态和恢复尺寸打开窗口。
    pub window_bounds: Option<WindowBounds>,

    /// 窗口标题栏配置
    pub titlebar: Option<TitlebarOptions>,

    /// 窗口创建时是否获取焦点
    pub focus: bool,

    /// 窗口创建时是否显示
    pub show: bool,

    /// 要创建的窗口类型
    pub kind: WindowKind,

    /// 窗口是否可被用户拖拽移动。
    /// Windows 用窗口样式落地；X11 写入 Motif functions 位（尊重它的 WM 生效）；
    /// Wayland 没有禁止移动的协议，`false` 仅用于让框架收敛标题栏交互。
    pub is_movable: bool,

    /// 窗口是否可被用户调整大小。
    /// Windows / X11 会真正阻止缩放，Wayland 尽力而为（协议不提供强制禁用）。
    pub is_resizable: bool,

    /// 窗口是否可被用户最小化。
    /// Windows / X11 会真正阻止最小化，Wayland 尽力而为。
    /// 三个平台都会让 `window_controls()` 收敛对应按钮，不画出点不动的按钮。
    pub is_minimizable: bool,

    /// 在哪个显示器上创建窗口，若为 None，
    /// 则在主显示器上创建
    pub display_id: Option<DisplayId>,

    /// 窗口背景外观。
    pub window_background: WindowBackgroundAppearance,

    /// 窗口的应用标识符，桌面环境可用于将应用分组。
    pub app_id: Option<String>,

    /// 窗口最小尺寸
    pub window_min_size: Option<Size<Pixels>>,

    /// 使用客户端还是服务端装饰（Wayland 与 X11）。
    ///
    /// 这只是**请求**：Wayland 无 xdg-decoration 支持时服务端装饰会回退为客户端
    /// 装饰，X11 无合成器时客户端装饰会回退为服务端装饰。回退记 `warn` 日志，
    /// 实际生效值用 `Window::window_decorations()` 查询。
    ///
    /// 保持 `None`（期望系统装饰）的普通顶层窗口在回退为客户端装饰时，框架会
    /// 自动补画一个默认标题栏，以避免 Wayland 上「系统不画、应用也不画」的
    /// 无标题栏窗口；显式设为 [`WindowDecorations::Client`] 表示应用自行渲染
    /// `TitleBar`，框架不会重复补画。
    pub window_decorations: Option<WindowDecorations>,

    /// 图标图片（仅 X11）
    pub icon: Option<Arc<image::RgbaImage>>,

    /// 标签页组名称，允许在 macOS 10.12+ 上以原生标签页方式打开窗口。具有相同 tabbing identifier 的窗口将被分组在一起。
    pub tabbing_identifier: Option<String>,

    /// macOS 专用：应用是否自行处理标题栏拖拽。当使用自定义标题栏时设置为 true，
    /// 使 AppKit 不拦截标题栏点击，由应用通过 `Window::start_window_move` 自行处理。
    pub app_owns_titlebar_drag: bool,

    /// Windows/Linux：是否启用鼠标事件穿透（点击穿透到后面的窗口）。
    /// 用于桌面宠物、覆盖层等需要让鼠标点击穿透到下层窗口的场景。
    pub mouse_passthrough: bool,

    /// 窗口是否不因点击/系统激活而获得键盘焦点，但仍接收鼠标事件。
    ///
    /// Windows 上对应 `WS_EX_NOACTIVATE`：适合输入法候选窗、屏幕键盘等
    /// 「鼠标操作但不能抢走正在打字窗口焦点」的场景。
    /// Linux/macOS 目前忽略此选项。
    pub no_activate: bool,

    /// 窗口失焦时的最小帧间隔，默认约 30fps（`33_333µs`）。
    ///
    /// - `None`：失焦时不限帧（动画窗口、需要后台持续刷新的窗口可这么设）。
    /// - `Some(Duration::ZERO)`：等价于不限帧。
    ///
    /// 高速率输入（≥60fps 的鼠标移动等）期间本档自动暂停，避免输入延迟抖动；
    /// 强制呈现（如拖动窗口、连续滚动）也不受本档限制。与温控档同时命中时
    /// **取较长的那条间隔**。
    pub inactive_frame_interval: Option<Duration>,

    /// 系统温控进入 `Serious` / `Critical` 时的最小帧间隔，默认约 60fps（`16_667µs`）。
    ///
    /// `None` 表示温控降频时也不限帧。`Nominal` / `Fair` 不触发本档——
    /// `Fair` 只是「减少非必要工作」的提示，不构成限帧依据。
    ///
    /// 强制呈现同样不受本档限制；与失焦档同时命中时取较长的那条间隔。
    pub thermal_frame_interval: Option<Duration>,
}

/// 创建窗口时的配置参数。
#[derive(Debug)]
pub struct WindowParams {
    /// 窗口初始位置和尺寸。
    pub bounds: Bounds<Pixels>,

    /// 标题栏配置。
    pub titlebar: Option<TitlebarOptions>,

    /// 窗口类型（普通窗口、覆盖层等）。
    pub kind: WindowKind,

    /// 窗口是否可被用户拖拽移动。
    pub is_movable: bool,

    /// 窗口是否可被用户调整大小。
    pub is_resizable: bool,

    /// 窗口是否可被用户最小化。
    pub is_minimizable: bool,

    /// 窗口打开后是否自动获取焦点。
    pub focus: bool,

    /// 窗口打开后是否立即显示。
    pub show: bool,

    /// 窗口图标（仅 X11 有效）。
    pub icon: Option<Arc<image::RgbaImage>>,

    /// 指定显示在哪个显示器上（None 为默认）。
    pub display_id: Option<DisplayId>,

    /// 应用标识符（主要用于 Wayland）。
    pub app_id: Option<String>,

    /// 窗口最小尺寸限制。
    pub window_min_size: Option<Size<Pixels>>,
    /// macOS 标签页分组标识符，相同标识符的窗口可合并为标签页。
    #[cfg(target_os = "macos")]
    pub tabbing_identifier: Option<String>,

    /// macOS only: 应用是否自行处理标题栏拖拽。
    /// 当使用自定义标题栏时设置为 true（macOS 专用，其他平台无效果）。
    pub app_owns_titlebar_drag: bool,

    /// Windows/Linux: 是否启用鼠标事件穿透（点击穿透到后面的窗口）。
    /// 覆盖层窗口需要此选项让鼠标事件穿透到底层窗口。
    pub mouse_passthrough: bool,

    /// 窗口是否不因点击/系统激活而获得键盘焦点，但仍接收鼠标事件。
    ///
    /// Windows 上对应 `WS_EX_NOACTIVATE`：适合输入法候选窗、屏幕键盘等
    /// 「用户用鼠标操作、但不能抢走正在打字窗口焦点」的场景。
    /// Linux/macOS 目前忽略此选项。
    pub no_activate: bool,

    /// 窗口背景外观。X11 需要在创建窗口时据此选择 24 位不透明 visual 还是
    /// 32 位 ARGB visual，窗口创建之后无法再更换 visual。
    pub window_background: WindowBackgroundAppearance,
}

/// 表示窗口打开时应处于的状态
#[derive(Debug, Copy, Clone, PartialEq)]
pub enum WindowBounds {
    /// 表示窗口应以窗口化状态打开，使用给定的边界。
    Windowed(Bounds<Pixels>),
    /// 表示窗口应以最大化状态打开。
    /// 此处提供的边界表示窗口的恢复尺寸。
    Maximized(Bounds<Pixels>),
    /// 表示窗口应以全屏模式打开。
    /// 此处提供的边界表示窗口的恢复尺寸。
    Fullscreen(Bounds<Pixels>),
}

impl Default for WindowBounds {
    fn default() -> Self {
        WindowBounds::Windowed(Bounds::default())
    }
}

impl WindowBounds {
    /// 获取内部边界
    pub fn get_bounds(&self) -> Bounds<Pixels> {
        match self {
            WindowBounds::Windowed(bounds) => *bounds,
            WindowBounds::Maximized(bounds) => *bounds,
            WindowBounds::Fullscreen(bounds) => *bounds,
        }
    }

    /// 创建一个新的窗口边界，使窗口在屏幕上居中。
    pub fn centered(size: Size<Pixels>, cx: &App) -> Self {
        WindowBounds::Windowed(Bounds::centered(None, size, cx))
    }
}

impl Default for WindowOptions {
    fn default() -> Self {
        Self {
            window_bounds: None,
            titlebar: Some(TitlebarOptions {
                title: Default::default(),
                appears_transparent: Default::default(),
                traffic_light_position: Default::default(),
            }),
            focus: true,
            show: true,
            kind: WindowKind::Normal,
            is_movable: true,
            is_resizable: true,
            is_minimizable: true,
            display_id: None,
            window_background: WindowBackgroundAppearance::default(),
            icon: None,
            app_id: None,
            window_min_size: None,
            window_decorations: None,
            tabbing_identifier: None,
            app_owns_titlebar_drag: false,
            mouse_passthrough: false,
            no_activate: false,
            inactive_frame_interval: Some(crate::frame_throttle::DEFAULT_INACTIVE_FRAME_INTERVAL),
            thermal_frame_interval: Some(crate::frame_throttle::DEFAULT_THERMAL_FRAME_INTERVAL),
        }
    }
}

/// 窗口标题栏可配置的选项
#[derive(Debug, Default)]
pub struct TitlebarOptions {
    /// 窗口的初始标题
    pub title: Option<SharedString>,

    /// 是否隐藏默认系统标题栏以使用自定义绘制的标题栏？（仅 macOS 和 Windows）
    /// Linux 上请参见 [`WindowOptions::window_decorations`]
    pub appears_transparent: bool,

    /// macOS 红绿灯按钮的位置
    pub traffic_light_position: Option<Point<Pixels>>,
}

/// 要创建的窗口类型
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowKind {
    /// 普通应用窗口
    Normal,

    /// 出现在所有其他窗口上方的窗口，通常用于警告或弹出窗口。
    /// 应谨慎使用！
    PopUp,

    /// 父窗口锚定的原生弹出窗口，用于菜单、组合框、上下文菜单和工具提示。
    /// 与 [`WindowKind::PopUp`] 不同，它相对于父窗口定位。
    ///
    /// 弹出窗口的大小来自 [`WindowOptions::window_bounds`]，其原点被忽略。
    /// 参见 [`popup::PopupOptions`] 了解放置选项。没有原生实现的平台
    /// 会以 [`popup::PopupNotSupportedError`] 拒绝。
    AnchoredPopup(popup::PopupOptions),

    /// 出现在父窗口上方的浮动窗口
    Floating,

    /// Linux 面板窗口：Wayland 上是 layer-shell 表面，X11 上是 DOCK 窗口 + strut，
    /// 用于覆盖层、面板、桌面背景一类不跟普通窗口抢位置的场景。
    #[cfg(target_os = "linux")]
    LayerShell(layer_shell::LayerShellOptions),

    /// 出现在父窗口上方的模态窗口，阻止与父窗口的交互，
    /// 直到模态窗口关闭
    Dialog,

    /// 覆盖层窗口：始终置顶、无边框、支持透明度
    Overlay,
}

/// 窗口的外观，由操作系统定义。
///
/// 在 macOS 上，这对应于命名的 [`NSAppearance`](https://developer.apple.com/documentation/appkit/nsappearance)
/// 值。
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum WindowAppearance {
    /// 亮色外观。
    ///
    /// 在 macOS 上，这对应于 `aqua` 外观。
    #[default]
    Light,

    /// 带有鲜艳颜色的亮色外观。
    ///
    /// 在 macOS 上，这对应于 `NSAppearanceNameVibrantLight` 外观。
    VibrantLight,

    /// 暗色外观。
    ///
    /// 在 macOS 上，这对应于 `darkAqua` 外观。
    Dark,

    /// 带有鲜艳颜色的暗色外观。
    ///
    /// 在 macOS 上，这对应于 `NSAppearanceNameVibrantDark` 外观。
    VibrantDark,
}

/// 窗口本身的背景外观，在没有内容或内容透明时显示。
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub enum WindowBackgroundAppearance {
    /// 不透明。
    ///
    /// 告诉窗口管理器此窗口背后的内容不需要绘制。
    ///
    /// 实际颜色取决于系统，主题应定义完全不透明的背景色。
    #[default]
    Opaque,
    /// 纯 Alpha 透明。
    Transparent,
    /// 透明，但窗口背后的内容会被模糊。
    ///
    /// 并非总是支持。
    Blurred,
    /// Mica 背景材质，Windows 11 支持。
    MicaBackdrop,
    /// Mica Alt 背景材质，Windows 11 支持。
    MicaAltBackdrop,
}

/// 绘制字形时使用的文本渲染模式。
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum TextRenderingMode {
    /// 使用平台默认的文本渲染模式。
    #[default]
    PlatformDefault,
    /// 使用亚像素（ClearType 风格）文本渲染。
    Subpixel,
    /// 使用灰度文本渲染。
    Grayscale,
}

/// 图片选择来源。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImagePickSource {
    /// 相册/图库。
    #[default]
    Gallery,
    /// 相机拍摄。
    Camera,
}

/// 图片选择选项。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImagePickOptions {
    /// 来源（相册/相机）。
    pub source: ImagePickSource,
    /// 是否允许多选（相机通常忽略）。
    pub multiple: bool,
    /// 相机是否优先前置。
    pub front_camera: bool,
}

/// 文件对话框提示可配置的选项
#[derive(Clone, Debug)]
pub struct PathPromptOptions {
    /// 提示是否允许选择文件？
    pub files: bool,
    /// 提示是否允许选择目录？
    pub directories: bool,
    /// 提示是否允许多选文件？
    pub multiple: bool,
    /// 选择路径时显示给用户的提示文本
    pub prompt: Option<SharedString>,
}

/// `prompt_for_new_path` 的保存目标。
///
/// 桌面平台通常直接返回普通文件系统路径；Android SAF 等环境可能无法把
/// `content://` URI 暴露为可写 `PathBuf`，此时返回一个临时可写路径，并在
/// [`commit`](Self::commit) 时把内容导出到用户选择的位置。
pub struct SavePath {
    path: PathBuf,
    commit: Option<Box<dyn FnOnce() -> anyhow::Result<()> + Send>>,
    target: Option<String>,
    /// 平台目标最终采用的显示名（例如 Android SAF 另存框里用户改过的文件名）。
    display_name: Option<String>,
}

impl SavePath {
    /// 创建普通文件系统路径目标（提交为 no-op）。
    pub fn local(path: PathBuf) -> Self {
        Self {
            path,
            commit: None,
            target: None,
            display_name: None,
        }
    }

    /// 创建“先写入临时路径，完成后提交导出”的目标。
    pub fn with_commit(
        path: PathBuf,
        commit: impl FnOnce() -> anyhow::Result<()> + Send + 'static,
    ) -> Self {
        Self {
            path,
            commit: Some(Box::new(commit)),
            target: None,
            display_name: None,
        }
    }

    /// 记录平台目标标识（例如 Android SAF 的 `content://` URI），供调用方
    /// 在保存成功后记住该位置、后续保存直接写回而不再次弹另存对话框。
    pub fn with_target(mut self, target: impl Into<String>) -> Self {
        self.target = Some(target.into());
        self
    }

    /// 平台目标标识：SAF 保存目标为 `content://` URI，普通路径目标为 `None`。
    pub fn target(&self) -> Option<&str> {
        self.target.as_deref()
    }

    /// 记录平台目标最终使用的显示名（用户可能在系统另存框里改掉了建议名）。
    pub fn with_display_name(mut self, name: impl Into<String>) -> Self {
        self.display_name = Some(name.into());
        self
    }

    /// 平台目标的显示名；未记录时调用方应回退到 `path()` 的文件名。
    pub fn display_name(&self) -> Option<&str> {
        self.display_name.as_deref()
    }

    /// 调用方应写入的路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 消费并返回调用方应写入的路径。
    pub fn into_path(self) -> PathBuf {
        self.path
    }

    /// 提交保存。普通路径目标为 no-op；SAF 导出目标会把临时文件写回用户选择的位置。
    pub fn commit(self) -> anyhow::Result<()> {
        if let Some(commit) = self.commit {
            commit()?;
        }
        Ok(())
    }

    /// 将字节写入目标路径并提交。适合“生成内容后一次性保存”的场景。
    pub fn save(self, bytes: impl AsRef<[u8]>) -> anyhow::Result<()> {
        std::fs::write(&self.path, bytes.as_ref())?;
        self.commit()
    }

    /// 是否需要显式提交。
    pub fn needs_commit(&self) -> bool {
        self.commit.is_some()
    }
}

impl std::fmt::Debug for SavePath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SavePath")
            .field("path", &self.path)
            .field("needs_commit", &self.commit.is_some())
            .field("target", &self.target)
            .field("display_name", &self.display_name)
            .finish()
    }
}

/// `prompt_for_paths` 返回的已选路径。
///
/// 大多数平台返回本地文件系统路径。Android SAF 在无法映射为文件系统路径时
/// 可能返回 `content://` URI（例如非 primary/home provider 的目录选择）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickedPath {
    path: PathBuf,
}

impl PickedPath {
    /// 创建本地文件系统路径。
    pub fn local(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// 返回路径（可能是本地路径或 `content://` URI 字符串）。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 消费并返回路径。
    pub fn into_path(self) -> PathBuf {
        self.path
    }

    /// 是否为 `content://` URI（Android SAF 无法映射为本地路径时）。
    pub fn is_content_uri(&self) -> bool {
        self.path
            .to_str()
            .is_some_and(|s| s.starts_with("content://"))
    }
}

impl AsRef<Path> for PickedPath {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl From<PathBuf> for PickedPath {
    fn from(path: PathBuf) -> Self {
        Self::local(path)
    }
}

impl From<PickedPath> for PathBuf {
    fn from(value: PickedPath) -> Self {
        value.path
    }
}

/// 目录条目（用于 [`Platform::list_directory`]）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectoryEntry {
    /// 条目路径或 content:// URI。
    pub path: PickedPath,
    /// 显示名称。
    pub name: String,
    /// 是否为目录。
    pub is_dir: bool,
}

/// 列出本地文件系统目录条目（桌面平台/回退实现）。
pub fn local_list_directory(path: &Path) -> Result<Vec<DirectoryEntry>> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let name = entry.file_name().to_string_lossy().into_owned();
        entries.push(DirectoryEntry {
            path: PickedPath::local(entry.path()),
            name,
            is_dir: file_type.is_dir(),
        });
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
    Ok(entries)
}

/// 读取本地文件字节（桌面平台/回退实现）。
pub fn local_read_file(path: &Path) -> Result<Vec<u8>> {
    Ok(std::fs::read(path)?)
}

/// 写入本地文件字节（桌面平台/回退实现）。
pub fn local_write_file(path: &Path, contents: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(path, contents)?;
    Ok(())
}

/// 提示样式类型
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum PromptLevel {
    /// 通知用户的提示
    Info,

    /// 警告用户潜在问题的提示
    Warning,

    /// 发生严重问题时的提示
    Critical,
}

/// 提示对话框按钮
#[derive(Clone, Debug, PartialEq)]
pub enum PromptButton {
    /// 确认按钮
    Ok(SharedString),
    /// 取消按钮
    Cancel(SharedString),
    /// 其他按钮
    Other(SharedString),
}

impl PromptButton {
    /// 创建带标签的按钮
    pub fn new(label: impl Into<SharedString>) -> Self {
        PromptButton::Other(label.into())
    }

    /// 创建确认按钮
    pub fn ok(label: impl Into<SharedString>) -> Self {
        PromptButton::Ok(label.into())
    }

    /// 创建取消按钮
    pub fn cancel(label: impl Into<SharedString>) -> Self {
        PromptButton::Cancel(label.into())
    }

    /// 返回此按钮是否为取消按钮。
    pub fn is_cancel(&self) -> bool {
        matches!(self, PromptButton::Cancel(_))
    }

    /// 返回按钮的标签文本
    pub fn label(&self) -> &SharedString {
        match self {
            PromptButton::Ok(label) => label,
            PromptButton::Cancel(label) => label,
            PromptButton::Other(label) => label,
        }
    }
}

impl From<&str> for PromptButton {
    fn from(value: &str) -> Self {
        match value.to_lowercase().as_str() {
            "ok" => PromptButton::Ok("OK".into()),
            "cancel" => PromptButton::Cancel("Cancel".into()),
            _ => PromptButton::Other(SharedString::from(value.to_owned())),
        }
    }
}

/// 光标（指针）样式
#[derive(Copy, Clone, Default, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub enum CursorStyle {
    /// 默认光标
    #[default]
    Arrow,

    /// 文本输入光标
    /// 对应 CSS cursor 值 `text`
    IBeam,

    /// 十字光标
    /// 对应 CSS cursor 值 `crosshair`
    Crosshair,

    /// 闭合手型光标
    /// 对应 CSS cursor 值 `grabbing`
    ClosedHand,

    /// 张开手型光标
    /// 对应 CSS cursor 值 `grab`
    OpenHand,

    /// 指向手型光标
    /// 对应 CSS cursor 值 `pointer`
    PointingHand,

    /// 向左调整大小光标
    /// 对应 CSS cursor 值 `w-resize`
    ResizeLeft,

    /// 向右调整大小光标
    /// 对应 CSS cursor 值 `e-resize`
    ResizeRight,

    /// 左右调整大小光标
    /// 对应 CSS cursor 值 `ew-resize`
    ResizeLeftRight,

    /// 向上调整大小光标
    /// 对应 CSS cursor 值 `n-resize`
    ResizeUp,

    /// 向下调整大小光标
    /// 对应 CSS cursor 值 `s-resize`
    ResizeDown,

    /// 上下调整大小光标
    /// 对应 CSS cursor 值 `ns-resize`
    ResizeUpDown,

    /// 向左上和右下调整大小光标
    /// 对应 CSS cursor 值 `nesw-resize`
    ResizeUpLeftDownRight,

    /// 向右上和左下调整大小光标
    /// 对应 CSS cursor 值 `nwse-resize`
    ResizeUpRightDownLeft,

    /// 表示可以水平调整大小的光标
    /// 对应 CSS cursor 值 `col-resize`
    ResizeColumn,

    /// 表示可以垂直调整大小的光标
    /// 对应 CSS cursor 值 `row-resize`
    ResizeRow,

    /// 垂直布局的文本输入光标
    /// 对应 CSS cursor 值 `vertical-text`
    IBeamCursorForVerticalLayout,

    /// 表示操作不允许的光标
    /// 对应 CSS cursor 值 `not-allowed`
    OperationNotAllowed,

    /// 表示操作将产生链接的光标
    /// 对应 CSS cursor 值 `alias`
    DragLink,

    /// 表示操作将产生副本的光标
    /// 对应 CSS cursor 值 `copy`
    DragCopy,

    /// 表示操作将产生上下文菜单的光标
    /// 对应 CSS cursor 值 `context-menu`
    ContextualMenu,
}

/// 一份带 MIME 类型的剪贴板原始负载。
///
/// 用于 HTML / RTF / CSV / 应用自定义格式等 [`ClipboardEntry::String`] 无法表达的富负载。
/// 平台层负责把它映射到原生剪贴板格式（Windows 注册格式、macOS UTType、Linux MIME atom）。
/// 一份 [`ClipboardItem`] 通常同时携带纯文本条目与富负载条目，供不同目标程序择一取用。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClipboardFormat {
    /// 负载的 MIME 类型（参见同名常量，如 [`ClipboardFormat::HTML`]）。
    pub mime_type: String,
    /// 与 MIME 类型对应的原始字节。
    pub bytes: Vec<u8>,
}

impl ClipboardFormat {
    /// 纯文本（UTF-8）。
    pub const PLAIN_TEXT: &'static str = "text/plain";
    /// HTML 片段。平台层写盘时按需补全 `CF_HTML` / 完整文档外壳。
    pub const HTML: &'static str = "text/html";
    /// RTF 富文本。
    pub const RTF: &'static str = "text/rtf";
    /// Markdown。
    pub const MARKDOWN: &'static str = "text/markdown";
    /// 逗号分隔值。
    pub const CSV: &'static str = "text/csv";
    /// 制表符分隔值。
    pub const TSV: &'static str = "text/tab-separated-values";
    /// URI 列表（每行一个）。
    pub const URI_LIST: &'static str = "text/uri-list";

    /// 以 MIME 类型与原始字节创建。
    pub fn new(mime_type: impl Into<String>, bytes: Vec<u8>) -> Self {
        Self {
            mime_type: mime_type.into(),
            bytes,
        }
    }

    /// 以 MIME 类型与 UTF-8 文本创建。
    pub fn new_text(mime_type: impl Into<String>, text: impl Into<String>) -> Self {
        Self::new(mime_type, text.into().into_bytes())
    }

    /// 负载是否为合法 UTF-8；是则返回其文本。
    pub fn text(&self) -> Option<&str> {
        std::str::from_utf8(&self.bytes).ok()
    }
}

/// 应复制到剪贴板的剪贴板项目
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClipboardItem {
    /// 此剪贴板项目的条目。
    pub entries: Vec<ClipboardEntry>,
}

/// 剪贴板字符串或剪贴板图像
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClipboardEntry {
    /// 字符串条目
    String(ClipboardString),
    /// 图像条目
    Image(Image),
    /// 文件条目
    ExternalPaths(crate::ExternalPaths),
    /// 带 MIME 类型的富负载条目（HTML / RTF / CSV / 自定义格式）。
    Format(ClipboardFormat),
}

impl ClipboardItem {
    /// 创建一个不带关联元数据的新 ClipboardItem::String
    pub fn new_string(text: String) -> Self {
        Self {
            entries: vec![ClipboardEntry::String(ClipboardString::new(text))],
        }
    }

    /// 创建一个带有关联元数据的新 ClipboardItem::String
    pub fn new_string_with_metadata(text: String, metadata: String) -> Self {
        Self {
            entries: vec![ClipboardEntry::String(ClipboardString {
                text,
                metadata: Some(metadata),
            })],
        }
    }

    /// 创建一个带有关联元数据（JSON 序列化）的新 ClipboardItem::String
    pub fn new_string_with_json_metadata<T: Serialize>(text: String, metadata: T) -> Self {
        Self {
            entries: vec![ClipboardEntry::String(
                ClipboardString::new(text).with_json_metadata(metadata),
            )],
        }
    }

    /// 创建一个不带关联元数据的新 ClipboardItem::Image
    pub fn new_image(image: &Image) -> Self {
        Self {
            entries: vec![ClipboardEntry::Image(image.clone())],
        }
    }

    /// 创建一个「纯文本 + HTML」项目。
    ///
    /// `plain_text` 为 `Some` 时作为降级表示排在前面，不支持 HTML 的目标程序取到纯文本；
    /// HTML 片段本身不含 `CF_HTML` 头，由平台层在写入时补全。
    pub fn new_html(html: impl Into<String>, plain_text: Option<String>) -> Self {
        let mut entries = Vec::with_capacity(2);
        if let Some(text) = plain_text {
            entries.push(ClipboardEntry::String(ClipboardString::new(text)));
        }
        entries.push(ClipboardEntry::Format(ClipboardFormat::new_text(
            ClipboardFormat::HTML,
            html,
        )));
        Self { entries }
    }

    /// 创建一个「纯文本 + RTF」项目。语义同 [`ClipboardItem::new_html`]。
    pub fn new_rtf(rtf: impl Into<String>, plain_text: Option<String>) -> Self {
        let mut entries = Vec::with_capacity(2);
        if let Some(text) = plain_text {
            entries.push(ClipboardEntry::String(ClipboardString::new(text)));
        }
        entries.push(ClipboardEntry::Format(ClipboardFormat::new_text(
            ClipboardFormat::RTF,
            rtf,
        )));
        Self { entries }
    }

    /// 创建一个仅含单个富负载的项目。
    pub fn new_with_format(format: ClipboardFormat) -> Self {
        Self {
            entries: vec![ClipboardEntry::Format(format)],
        }
    }

    /// 追加一段纯文本条目并返回自身。
    pub fn with_string(mut self, text: impl Into<String>) -> Self {
        self.entries
            .push(ClipboardEntry::String(ClipboardString::new(text.into())));
        self
    }

    /// 追加一个富负载条目并返回自身。
    pub fn with_format(mut self, format: ClipboardFormat) -> Self {
        self.entries.push(ClipboardEntry::Format(format));
        self
    }

    /// 连接项目中所有 ClipboardString 条目的文本。
    /// 如果没有 ClipboardString 条目则返回 None。
    pub fn text(&self) -> Option<String> {
        let mut answer = String::new();

        for entry in self.entries.iter() {
            if let ClipboardEntry::String(ClipboardString { text, metadata: _ }) = entry {
                answer.push_str(text);
            }
        }

        if answer.is_empty() {
            for entry in self.entries.iter() {
                if let ClipboardEntry::ExternalPaths(paths) = entry {
                    for path in &paths.0 {
                        use std::fmt::Write as _;
                        _ = write!(answer, "{}", path.display());
                    }
                }
            }
        }

        if !answer.is_empty() {
            Some(answer)
        } else {
            None
        }
    }

    /// 如果此项目是单个 ClipboardEntry::String，返回其元数据。
    pub fn metadata(&self) -> Option<&String> {
        match self.entries().first() {
            Some(ClipboardEntry::String(clipboard_string)) if self.entries.len() == 1 => {
                clipboard_string.metadata.as_ref()
            }
            _ => None,
        }
    }

    /// 获取项目的条目
    pub fn entries(&self) -> &[ClipboardEntry] {
        &self.entries
    }

    /// 获取项目条目的所有权版本
    pub fn into_entries(self) -> impl Iterator<Item = ClipboardEntry> {
        self.entries.into_iter()
    }

    /// 查找指定 MIME 类型的富负载。
    pub fn format(&self, mime_type: &str) -> Option<&ClipboardFormat> {
        self.entries.iter().find_map(|entry| match entry {
            ClipboardEntry::Format(format) if format.mime_type == mime_type => Some(format),
            _ => None,
        })
    }

    /// 遍历项目中的所有富负载条目。
    pub fn formats(&self) -> impl Iterator<Item = &ClipboardFormat> {
        self.entries.iter().filter_map(|entry| match entry {
            ClipboardEntry::Format(format) => Some(format),
            _ => None,
        })
    }

    /// HTML 富负载（[`ClipboardFormat::HTML`]）的文本。
    pub fn html(&self) -> Option<&str> {
        self.format(ClipboardFormat::HTML)?.text()
    }

    /// RTF 富负载（[`ClipboardFormat::RTF`]）的文本。
    pub fn rtf(&self) -> Option<&str> {
        self.format(ClipboardFormat::RTF)?.text()
    }
}

/// 电池状态（移动端 `BatteryManager` 读数；桌面端恒为未知）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BatteryStatus {
    /// 电量百分比（0–100；读不到时为 `None`）。
    pub level_percent: Option<u8>,
    /// 是否正在充电（含已充满）。
    pub charging: bool,
}

impl BatteryStatus {
    /// 未知状态（桌面端/读取失败的回退值）。
    pub fn unknown() -> Self {
        Self {
            level_percent: None,
            charging: false,
        }
    }
}

impl From<ClipboardString> for ClipboardEntry {
    fn from(value: ClipboardString) -> Self {
        Self::String(value)
    }
}

impl From<String> for ClipboardEntry {
    fn from(value: String) -> Self {
        Self::from(ClipboardString::from(value))
    }
}

impl From<Image> for ClipboardEntry {
    fn from(value: Image) -> Self {
        Self::Image(value)
    }
}

impl From<ClipboardFormat> for ClipboardEntry {
    fn from(value: ClipboardFormat) -> Self {
        Self::Format(value)
    }
}

impl From<ClipboardEntry> for ClipboardItem {
    fn from(value: ClipboardEntry) -> Self {
        Self {
            entries: vec![value],
        }
    }
}

impl From<String> for ClipboardItem {
    fn from(value: String) -> Self {
        Self::from(ClipboardEntry::from(value))
    }
}

impl From<Image> for ClipboardItem {
    fn from(value: Image) -> Self {
        Self::from(ClipboardEntry::from(value))
    }
}

impl From<ClipboardFormat> for ClipboardItem {
    fn from(value: ClipboardFormat) -> Self {
        Self::from(ClipboardEntry::from(value))
    }
}

#[cfg(test)]
mod clipboard_tests {
    use super::*;

    /// 纯文本 + HTML 项目同时暴露两种表示。
    #[test]
    fn html_item_exposes_text_and_html() {
        let item = ClipboardItem::new_html("<b>Hi</b>", Some("Hi".to_string()));
        assert_eq!(item.text().as_deref(), Some("Hi"));
        assert_eq!(item.html(), Some("<b>Hi</b>"));
        assert_eq!(item.rtf(), None);
        assert_eq!(item.formats().count(), 1);
    }

    /// 纯文本 + RTF 项目。
    #[test]
    fn rtf_item_exposes_rtf() {
        let item = ClipboardItem::new_rtf(r"{\rtf1 hi}", Some("hi".to_string()));
        assert_eq!(item.text().as_deref(), Some("hi"));
        assert_eq!(item.rtf(), Some(r"{\rtf1 hi}"));
    }

    /// 无纯文本时只保留富负载，`text()` 返回 None。
    #[test]
    fn format_only_item_has_no_plain_text() {
        let item = ClipboardItem::new_with_format(ClipboardFormat::new_text(
            ClipboardFormat::CSV,
            "a,b\n1,2",
        ));
        assert_eq!(item.text(), None);
        assert_eq!(
            item.format(ClipboardFormat::CSV)
                .and_then(ClipboardFormat::text),
            Some("a,b\n1,2")
        );
    }

    /// 二进制负载不是合法 UTF-8 时 `text()` 返回 None。
    #[test]
    fn non_utf8_format_has_no_text() {
        let format = ClipboardFormat::new("application/octet-stream", vec![0xff, 0xfe]);
        assert_eq!(format.text(), None);
        assert_eq!(format.mime_type, "application/octet-stream");
    }

    /// 构建器按序追加条目。
    #[test]
    fn builder_appends_entries_in_order() {
        let item = ClipboardItem::new_string("plain".to_string()).with_format(
            ClipboardFormat::new_text(ClipboardFormat::HTML, "<i>plain</i>"),
        );
        assert_eq!(item.entries.len(), 2);
        assert!(matches!(item.entries[0], ClipboardEntry::String(_)));
        assert!(matches!(item.entries[1], ClipboardEntry::Format(_)));
    }
}

/// 编辑器支持的图像格式之一（如 PNG、JPEG）- 用于处理剪贴板中的图像
#[derive(Clone, Copy, Debug, Eq, PartialEq, EnumIter, Hash)]
pub enum ImageFormat {
    // 按粘贴到编辑器的可能性从高到低排序，
    // 在遍历检查剪贴板内容是否匹配时这很重要。
    /// .png
    Png,
    /// .jpeg 或 .jpg
    Jpeg,
    /// .webp
    Webp,
    /// .gif
    Gif,
    /// .svg
    Svg,
    /// .bmp
    Bmp,
    /// .tif 或 .tiff
    Tiff,
    /// .ico
    Ico,
    /// Netpbm 图像格式（.pbm、.ppm、.pgm）。
    Pnm,
}

impl ImageFormat {
    /// 返回 ImageFormat 的 MIME 类型
    pub const fn mime_type(self) -> &'static str {
        match self {
            ImageFormat::Png => "image/png",
            ImageFormat::Jpeg => "image/jpeg",
            ImageFormat::Webp => "image/webp",
            ImageFormat::Gif => "image/gif",
            ImageFormat::Svg => "image/svg+xml",
            ImageFormat::Bmp => "image/bmp",
            ImageFormat::Tiff => "image/tiff",
            ImageFormat::Ico => "image/ico",
            ImageFormat::Pnm => "image/x-portable-anymap",
        }
    }

    /// 根据 MIME 类型返回对应的 ImageFormat，包括已知别名。
    pub fn from_mime_type(mime_type: &str) -> Option<Self> {
        use strum::IntoEnumIterator;
        Self::iter()
            .find(|format| format.mime_type() == mime_type)
            .or_else(|| Self::from_mime_type_alias(mime_type))
    }

    /// 非规范的 MIME 类型，一些生产者在实际使用中使用。
    /// 不同于返回单一规范形式的 `mime_type()`，
    /// 这些是我们仍需识别的遗留或缩写变体。
    fn from_mime_type_alias(mime_type: &str) -> Option<Self> {
        match mime_type {
            "image/jpg" => Some(Self::Jpeg),
            "image/tif" => Some(Self::Tiff),
            _ => None,
        }
    }
}

/// 图像，包含格式和字节数据
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    /// 字节数据表示的图像格式（如 PNG）
    pub format: ImageFormat,
    /// 原始图像字节
    pub bytes: Vec<u8>,
    /// 图像的唯一 ID
    pub id: u64,
}

impl Hash for Image {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.id);
    }
}

impl Image {
    /// 一个不包含数据的空图像
    pub fn empty() -> Self {
        Self::from_bytes(ImageFormat::Png, Vec::new())
    }

    /// 从格式和字节数据创建图像
    pub fn from_bytes(format: ImageFormat, bytes: Vec<u8>) -> Self {
        Self {
            id: hash(&bytes),
            format,
            bytes,
        }
    }

    /// 获取图像的 ID
    pub fn id(&self) -> u64 {
        self.id
    }

    /// 使用 RGPUI `use_asset` API 使此图像可渲染
    pub fn use_render_image(
        self: Arc<Self>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Arc<RenderImage>> {
        ImageSource::Image(self)
            .use_data(None, window, cx)
            .and_then(|result| result.ok())
    }

    /// 使用 RGPUI `get_asset` API 使此图像可渲染
    pub fn get_render_image(
        self: Arc<Self>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Arc<RenderImage>> {
        ImageSource::Image(self)
            .get_data(None, window, cx)
            .and_then(|result| result.ok())
    }

    /// 使用 RGPUI `remove_asset` API 移除此图像（如果可能）。
    pub fn remove_asset(self: Arc<Self>, cx: &mut App) {
        ImageSource::Image(self).remove_asset(cx);
    }

    /// 将剪贴板图像转换为 `ImageData` 对象。
    pub fn to_image_data(&self, svg_renderer: SvgRenderer) -> Result<Arc<RenderImage>> {
        fn frames_for_image(
            bytes: &[u8],
            format: image::ImageFormat,
        ) -> Result<SmallVec<[Frame; 1]>> {
            let mut data = image::load_from_memory_with_format(bytes, format)?.into_rgba8();

            // Convert from RGBA to BGRA.
            for pixel in data.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }

            Ok(SmallVec::from_elem(Frame::new(data), 1))
        }

        let frames = match self.format {
            ImageFormat::Gif => {
                let decoder = GifDecoder::new(Cursor::new(&self.bytes))?;
                let mut frames = SmallVec::new();

                for frame in decoder.into_frames() {
                    match frame {
                        Ok(mut frame) => {
                            // Convert from RGBA to BGRA.
                            for pixel in frame.buffer_mut().chunks_exact_mut(4) {
                                pixel.swap(0, 2);
                            }
                            frames.push(frame);
                        }
                        Err(err) => {
                            log::debug!("Skipping GIF frame due to decode error: {err}");
                        }
                    }
                }

                if frames.is_empty() {
                    anyhow::bail!("GIF could not be decoded: all frames failed");
                }

                frames
            }
            ImageFormat::Png => match crate::image_frames::decode_apng_frames(&self.bytes)? {
                Some(frames) if !frames.is_empty() => frames,
                Some(_) => anyhow::bail!("APNG could not be decoded: all frames failed"),
                None => frames_for_image(&self.bytes, image::ImageFormat::Png)?,
            },
            ImageFormat::Jpeg => frames_for_image(&self.bytes, image::ImageFormat::Jpeg)?,
            ImageFormat::Webp => frames_for_image(&self.bytes, image::ImageFormat::WebP)?,
            ImageFormat::Bmp => frames_for_image(&self.bytes, image::ImageFormat::Bmp)?,
            ImageFormat::Tiff => {
                #[cfg(feature = "image-tiff")]
                {
                    frames_for_image(&self.bytes, image::ImageFormat::Tiff)?
                }
                #[cfg(not(feature = "image-tiff"))]
                {
                    anyhow::bail!("TIFF format not enabled, enable `image-tiff` feature")
                }
            }
            ImageFormat::Ico => frames_for_image(&self.bytes, image::ImageFormat::Ico)?,
            ImageFormat::Svg => {
                return svg_renderer
                    .render_single_frame(&self.bytes, 1.0)
                    .map_err(Into::into);
            }
            ImageFormat::Pnm => frames_for_image(&self.bytes, image::ImageFormat::Pnm)?,
        };

        Ok(Arc::new(RenderImage::new(frames)))
    }

    /// 获取剪贴板图像的格式
    pub fn format(&self) -> ImageFormat {
        self.format
    }

    /// 获取剪贴板图像的原始字节
    pub fn bytes(&self) -> &[u8] {
        self.bytes.as_slice()
    }
}

/// 应复制到剪贴板的剪贴板字符串项目
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClipboardString {
    /// 文本内容。
    pub text: String,
    /// 关联的可选元数据。
    pub metadata: Option<String>,
}

impl ClipboardString {
    /// 创建一个新的剪贴板字符串
    pub fn new(text: String) -> Self {
        Self {
            text,
            metadata: None,
        }
    }

    /// 返回一个新的剪贴板项目，其元数据通过 JSON 序列化后替换为给定值。
    ///
    /// 序列化失败（自定义 `Serialize` 实现报错、非字符串键等）时保留原元数据并记警告，
    /// 剪贴板文本本身不受影响。
    pub fn with_json_metadata<T: Serialize>(mut self, metadata: T) -> Self {
        match serde_json::to_string(&metadata) {
            Ok(json) => self.metadata = Some(json),
            Err(err) => log::warn!("[rgpui::platform] 剪贴板元数据 JSON 序列化失败，已忽略：{err}"),
        }
        self
    }

    /// 获取剪贴板字符串的文本
    pub fn text(&self) -> &String {
        &self.text
    }

    /// 获取剪贴板字符串的所有权文本
    pub fn into_text(self) -> String {
        self.text
    }

    /// 获取剪贴板字符串的元数据（JSON 格式）
    pub fn metadata_json<T>(&self) -> Option<T>
    where
        T: for<'a> Deserialize<'a>,
    {
        self.metadata
            .as_ref()
            .and_then(|m| serde_json::from_str(m).ok())
    }

    /// 计算给定文本的哈希值，用于剪贴板变化检测。
    pub fn text_hash(text: &str) -> u64 {
        let mut hasher = SeaHasher::new();
        text.hash(&mut hasher);
        hasher.finish()
    }
}

impl From<String> for ClipboardString {
    fn from(value: String) -> Self {
        Self {
            text: value,
            metadata: None,
        }
    }
}

#[cfg(all(test, feature = "svg"))]
mod image_tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn test_svg_image_to_image_data_converts_to_bgra() {
        let image = Image::from_bytes(
            ImageFormat::Svg,
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1">
<rect width="1" height="1" fill="#38BDF8"/>
</svg>"##
                .to_vec(),
        );

        let render_image = image.to_image_data(SvgRenderer::new(Arc::new(()))).unwrap();
        let bytes = render_image.as_bytes(0).unwrap();

        for pixel in bytes.chunks_exact(4) {
            assert_eq!(pixel, &[0xF8, 0xBD, 0x38, 0xFF]);
        }
    }

    /// 剪贴板/图像数据转换保留 APNG 全部帧并转换为 BGRA。
    #[test]
    fn test_apng_image_to_image_data_keeps_frames() {
        let bytes = crate::image_frames::tests::encode_test_apng();
        let image = Image::from_bytes(ImageFormat::Png, bytes);
        let render_image = image.to_image_data(SvgRenderer::new(Arc::new(()))).unwrap();

        assert_eq!(
            render_image.as_bytes(0).unwrap(),
            &[0, 0, 255, 255, 0, 0, 255, 255]
        );
        assert_eq!(
            render_image.as_bytes(1).unwrap(),
            &[255, 0, 0, 255, 255, 0, 0, 255]
        );
        assert!(render_image.as_bytes(2).is_none());
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "freebsd")))]
mod tests {
    use super::*;
    use rgpui::collections::HashSet;

    #[test]
    fn test_window_button_layout_parse_standard() {
        let layout = WindowButtonLayout::parse("close,minimize:maximize").unwrap();
        assert_eq!(
            layout.left,
            [
                Some(WindowButton::Close),
                Some(WindowButton::Minimize),
                None
            ]
        );
        assert_eq!(layout.right, [Some(WindowButton::Maximize), None, None]);
    }

    #[test]
    fn test_window_button_layout_parse_right_only() {
        let layout = WindowButtonLayout::parse("minimize,maximize,close").unwrap();
        assert_eq!(layout.left, [None, None, None]);
        assert_eq!(
            layout.right,
            [
                Some(WindowButton::Minimize),
                Some(WindowButton::Maximize),
                Some(WindowButton::Close)
            ]
        );
    }

    #[test]
    fn test_window_button_layout_parse_left_only() {
        let layout = WindowButtonLayout::parse("close,minimize,maximize:").unwrap();
        assert_eq!(
            layout.left,
            [
                Some(WindowButton::Close),
                Some(WindowButton::Minimize),
                Some(WindowButton::Maximize)
            ]
        );
        assert_eq!(layout.right, [None, None, None]);
    }

    #[test]
    fn test_window_button_layout_parse_with_whitespace() {
        let layout = WindowButtonLayout::parse(" close , minimize : maximize ").unwrap();
        assert_eq!(
            layout.left,
            [
                Some(WindowButton::Close),
                Some(WindowButton::Minimize),
                None
            ]
        );
        assert_eq!(layout.right, [Some(WindowButton::Maximize), None, None]);
    }

    #[test]
    fn test_window_button_layout_parse_empty() {
        let layout = WindowButtonLayout::parse("").unwrap();
        assert_eq!(layout.left, [None, None, None]);
        assert_eq!(layout.right, [None, None, None]);
    }

    #[test]
    fn test_window_button_layout_parse_intentionally_empty() {
        let layout = WindowButtonLayout::parse(":").unwrap();
        assert_eq!(layout.left, [None, None, None]);
        assert_eq!(layout.right, [None, None, None]);
    }

    #[test]
    fn test_window_button_layout_parse_invalid_buttons() {
        let layout = WindowButtonLayout::parse("close,invalid,minimize:maximize,foo").unwrap();
        assert_eq!(
            layout.left,
            [
                Some(WindowButton::Close),
                Some(WindowButton::Minimize),
                None
            ]
        );
        assert_eq!(layout.right, [Some(WindowButton::Maximize), None, None]);
    }

    #[test]
    fn test_window_button_layout_parse_deduplicates_same_side_buttons() {
        let layout = WindowButtonLayout::parse("close,close,minimize").unwrap();
        assert_eq!(
            layout.right,
            [
                Some(WindowButton::Close),
                Some(WindowButton::Minimize),
                None
            ]
        );
        assert_eq!(layout.format(), ":close,minimize");
    }

    #[test]
    fn test_window_button_layout_parse_deduplicates_buttons_across_sides() {
        let layout = WindowButtonLayout::parse("close:maximize,close,minimize").unwrap();
        assert_eq!(layout.left, [Some(WindowButton::Close), None, None]);
        assert_eq!(
            layout.right,
            [
                Some(WindowButton::Maximize),
                Some(WindowButton::Minimize),
                None
            ]
        );

        let button_ids: Vec<_> = layout
            .left
            .iter()
            .chain(layout.right.iter())
            .flatten()
            .map(WindowButton::id)
            .collect();
        let unique_button_ids = button_ids.iter().copied().collect::<HashSet<_>>();
        assert_eq!(unique_button_ids.len(), button_ids.len());
        assert_eq!(layout.format(), "close:maximize,minimize");
    }

    #[test]
    fn test_window_button_layout_parse_gnome_style() {
        let layout = WindowButtonLayout::parse("close").unwrap();
        assert_eq!(layout.left, [None, None, None]);
        assert_eq!(layout.right, [Some(WindowButton::Close), None, None]);
    }

    #[test]
    fn test_window_button_layout_parse_elementary_style() {
        let layout = WindowButtonLayout::parse("close:maximize").unwrap();
        assert_eq!(layout.left, [Some(WindowButton::Close), None, None]);
        assert_eq!(layout.right, [Some(WindowButton::Maximize), None, None]);
    }

    #[test]
    fn test_window_button_layout_round_trip() {
        let cases = [
            "close:minimize,maximize",
            "minimize,maximize,close:",
            ":close",
            "close:",
            "close:maximize",
            ":",
        ];

        for case in cases {
            let layout = WindowButtonLayout::parse(case).unwrap();
            assert_eq!(layout.format(), case, "Round-trip failed for: {}", case);
        }
    }

    #[test]
    fn test_window_button_layout_linux_default() {
        let layout = WindowButtonLayout::linux_default();
        assert_eq!(layout.left, [None, None, None]);
        assert_eq!(
            layout.right,
            [
                Some(WindowButton::Minimize),
                Some(WindowButton::Maximize),
                Some(WindowButton::Close)
            ]
        );

        let round_tripped = WindowButtonLayout::parse(&layout.format()).unwrap();
        assert_eq!(round_tripped, layout);
    }

    #[test]
    fn test_window_button_layout_parse_all_invalid() {
        assert!(WindowButtonLayout::parse("asdfghjkl").is_err());
    }
}

#[cfg(test)]
mod ime_deletion_tests {
    use super::{ime_deletion_range, ime_selection_range};

    #[test]
    fn ime_delete_never_splits_surrogate_pair() {
        // "你😀好" 的 UTF-16 边界是 0,1,3,4；😀 占 1..3。
        assert_eq!(ime_deletion_range("你😀好", 3..3, 1, 0), 1..3);
        assert_eq!(ime_deletion_range("你😀好", 1..1, 0, 1), 1..3);
        // 超长删除钳制到全文
        assert_eq!(ime_deletion_range("你😀好", 0..0, 99, 99), 0..4);
        // 普通 BMP 字符按单元删除
        assert_eq!(ime_deletion_range("abc", 2..2, 1, 1), 1..3);
    }

    #[test]
    fn ime_selection_clamps_and_normalizes() {
        assert_eq!(ime_selection_range(2, 5, 10), 2..5);
        // 输入法可能给出反向选区，规整为 start <= end。
        assert_eq!(ime_selection_range(5, 2, 10), 2..5);
        // 越界端点钳到文档 UTF-16 长度。
        assert_eq!(ime_selection_range(1, 99, 4), 1..4);
        assert_eq!(ime_selection_range(99, 1, 4), 1..4);
    }

    #[test]
    fn ime_composing_caret_is_relative_to_composition() {
        // Android `setComposingText` 的 newCursor > 0 相对组合串末尾（1=紧跟），
        // <= 0 相对组合串开头。返回值是相对**新组合串**的 UTF-16 偏移，供
        // `replace_and_mark_text_in_range` 的 `new_selected_range_utf16` 使用；
        // 绝不能混入文档绝对偏移（长句中会让光标落到组合串中间）。
        use super::ime_composing_caret;
        assert_eq!(ime_composing_caret(2, 1), 2); // "ni" + 光标紧跟
        assert_eq!(ime_composing_caret(2, 0), 0); // 光标在组合串开头
        assert_eq!(ime_composing_caret(4, 2), 5); // 组合串后 1 位（含越界，由调用方钳制）
        assert_eq!(ime_composing_caret(3, -1), 0); // 组合串开头前→钳到开头
        // emoji 组合串按 UTF-16 计长（😀=2 单元）。
        assert_eq!(ime_composing_caret("你😀".encode_utf16().count(), 1), 3);
    }

    /// 中文长句 IME 端到端：在已有文本后连续更新组合串再上屏，
    /// 驱动真实的 `PlatformInputHandler::apply_ime_event` 序列（AND-001）。
    #[crate::test]
    fn ime_long_chinese_composition_updates_then_commits(cx: &mut crate::TestAppContext) {
        use crate::input_ui::InputState;
        use crate::{Bounds, ElementInputHandler, ImeEvent, PlatformInputHandler};

        cx.update(crate::input_ui::init);
        cx.update(crate::theme::init);
        let (state, cx) =
            cx.add_window_view(|window, cx| InputState::new(window, cx).multi_line(true));
        // 前缀：已有中文长句的前半段，光标在末尾（UTF-16 offset 4）。
        cx.update(|window, cx| {
            state.update(cx, |state, cx| state.replace("你好世界", window, cx));
        });
        cx.update(|_, cx| state.update(cx, |state, cx| state.set_selected_range(12..12, cx)));

        // 构造平台输入处理器（与 Android IME 同一条 apply_ime_event 路径）。
        let mut make_handler = |window: &mut crate::Window, cx: &mut crate::App| {
            let async_cx = window.to_async(cx);
            PlatformInputHandler::new(
                async_cx,
                Box::new(ElementInputHandler::new(Bounds::default(), state.clone())),
            )
        };

        // 拼音逐字更新组合串：n → ni → nihao，cursor=1（光标紧跟组合串）。
        for composed in ["n", "ni", "nihao"] {
            cx.update(|window, cx| {
                let mut handler = make_handler(window, cx);
                handler.apply_ime_event(
                    &ImeEvent::SetComposing {
                        text: composed.to_string(),
                        cursor: 1,
                    },
                    window,
                    cx,
                );
            });
        }
        // 组合串期间：前缀保留，当前显示 = 前缀 + 拼音串。
        assert_eq!(
            state.read_with(cx, |state, _| state.value().to_string()),
            "你好世界nihao"
        );

        // 输入法把光标移回组合串开头（newCursor=0，改首字母场景）。
        // 长句前缀的文档绝对偏移是 4（UTF-16），旧逻辑会把它当成相对
        // 组合串的偏移，光标落到组合串末尾（7），这是 AND-001 的错位根因。
        cx.update(|window, cx| {
            let mut handler = make_handler(window, cx);
            handler.apply_ime_event(
                &ImeEvent::SetComposing {
                    text: "nihao".to_string(),
                    cursor: 0,
                },
                window,
                cx,
            );
        });
        let slot = std::sync::Arc::new(parking_lot::Mutex::new(None));
        cx.update(|window, cx| {
            let mut handler = make_handler(window, cx);
            handler.apply_ime_event(&ImeEvent::Snapshot(slot.clone()), window, cx);
        });
        let snapshot = slot.lock().clone().expect("IME 快照应写入");
        assert_eq!(
            snapshot.selection_start, 4,
            "newCursor=0 时光标应落在组合串开头（前缀 UTF-16 长度 4），而非文档偏移或组合串末尾"
        );

        // 上屏：commitText("你好") 替换组合串。
        cx.update(|window, cx| {
            let mut handler = make_handler(window, cx);
            handler.apply_ime_event(&ImeEvent::Commit("你好".to_string()), window, cx);
        });
        assert_eq!(
            state.read_with(cx, |state, _| state.value().to_string()),
            "你好世界你好"
        );
    }
}

#[cfg(test)]
mod saf_path_tests {
    use super::PickedPath;

    /// 通用 SAF 回退识别：第三方 provider 的 tree/document URI 必须以 content://
    /// 前缀被识别，才能走 ContentResolver 的 list/read/write 路径，而不是被当成
    /// 本地文件系统路径（AND-003）。
    #[test]
    fn content_uri_is_recognized_for_generic_tree_and_document() {
        // 根 tree URI
        let root = PickedPath::local(
            "content://com.android.externalstorage.documents/tree/primary:Download",
        );
        assert!(root.is_content_uri());
        // 树内 document URI（通用 SAF 深入子目录）
        let doc = PickedPath::local(
            "content://clipmeta.provider/documents/tree/root/document/root%2F%E6%96%B0%E9%85%8D%E7%BD%AE",
        );
        assert!(doc.is_content_uri());
        // ACTION_CREATE_DOCUMENT 目标
        let created =
            PickedPath::local("content://com.android.providers.downloads.documents/document/42");
        assert!(created.is_content_uri());
    }

    /// 本地路径不能被误判为 content URI（否则会错误走 SAF 路径）。
    #[test]
    fn local_paths_are_not_content_uris() {
        assert!(!PickedPath::local("/sdcard/Download").is_content_uri());
        assert!(!PickedPath::local("C:\\data\\notes.md").is_content_uri());
        // 以 content 开头但不是 content:// scheme 的相对路径不算。
        assert!(!PickedPath::local("content-file.txt").is_content_uri());
        // 非 UTF-8 路径安全地返回 false，不 panic。
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let raw = std::ffi::OsStr::from_bytes(&[0xff, 0xfe]);
            assert!(!PickedPath::local(std::path::PathBuf::from(raw)).is_content_uri());
        }
    }
}
