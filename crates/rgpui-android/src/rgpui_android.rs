//! Android 平台实现（1.4.0 移动端，Android 优先）。
//!
//! M2 在 `android-activity` 单路径上打通真机：`bridge`（入口 + 事件循环）、
//! `window`（`ANativeWindow` + wgpu 三态）、输入（触摸扇出 + 按键）、
//! 字体（系统字体 + CBDT Emoji）、显示（安全区 + 深浅色）。
//! 详见 `docs/mobile/mobile-dev-plan.md` 的 M2 节。
//! Android 特有依赖一律 `cfg(target_os = "android")` 门控，主机可测。

pub mod dispatcher;
pub mod display;
pub mod document_picker;
/// Android 系统字体发现与可渲染性判断（真机加载 + 主机单测）。
#[cfg(any(target_os = "android", test))]
pub mod fonts;
pub mod gestures;
pub mod image_picker;
#[cfg(target_os = "android")]
pub mod ime;
pub mod keyboard;
pub mod permissions;
pub mod platform;
pub mod platform_view;
/// Android PlatformView 真机合成（JNI + 独立 PopupWindow；仅真机编译）。
#[cfg(target_os = "android")]
pub mod platform_view_android;
pub mod window;

/// 帧节拍（`frame_source` 的平台无关内核；仅 Android 库与主机单测编译）。
///
/// 桌面 `-D warnings` 下不能常驻：没有 `frame_source` 的真实调用点时会被
/// dead_code 判失败。`cfg(test)` 下仍编入，9 个纯逻辑单测照常在主机跑。
#[cfg(any(target_os = "android", test))]
pub mod frame_pacer;
/// vsync 帧源（真机走 `AChoreographer`；主机用空桩保持平台包装可无 `cfg` 直调）。
pub mod frame_source;

#[cfg(target_os = "android")]
pub mod bridge;

/// 热更新 ASLR 锚点：在 Unix 上让 `subsecond::aslr_reference()` 的
/// `dlsym(RTLD_DEFAULT, "main")` 找得到哨兵（详见模块文档）。
/// 模块本身在主机也编译（空实现 + 单测），真机逻辑按 target 门控。
pub mod aslr_anchor;

pub use dispatcher::AndroidDispatcher;
pub use display::AndroidDisplay;
/// 重导出框架使用的 `jni` crate：应用侧调 Activity / 平台方法时经
/// `rgpui_android::jni::{jni_str, jni_sig}` 引用即可，无需另加依赖、版本自动对齐。
/// JNI 只在 Android 目标编译，主机测试无此重导出。
#[cfg(target_os = "android")]
pub use jni;
pub use platform::{AndroidPlatform, SharedPlatform};
pub use window::{AndroidPlatformWindow, AndroidWindow, SafeAreaInsets};

use std::rc::Rc;

/// 从**任意线程**请求一帧重绘（热更新补丁装载后在 devserver 回调线程调用）。
///
/// 包一层 [`frame_source::schedule_frame`]：它支持跨线程（不在循环线程时记需求并
/// 叫醒主 looper 代投），比只叫醒 looper 的 `wake()` 多一步真正的帧投递。
/// 同时置「下一帧强制全刷」：只投帧不够——核心会按有没有脏决定是否真的画，
/// 而补丁装载后画面本身没有任何改动，不强制就一直是旧画面。
/// 非 Android 目标（主机单测）是空操作。
pub fn request_frame_from_any_thread() {
    #[cfg(target_os = "android")]
    {
        frame_source::mark_force_redraw();
        frame_source::schedule_frame();
    }
    #[cfg(not(target_os = "android"))]
    {}
}

/// 返回 Android 平台实现（与 `rgpui_linux::current_platform` 同签名）。
///
/// /// `headless` 为 true 时不触碰任何原生窗口，专供主机单测与文档构建。
pub fn current_platform(headless: bool) -> Rc<dyn rgpui::Platform> {
    Rc::new(AndroidPlatform::new(headless))
}

// ── GPU 后端选择 ─────────────────────────────────────────────────────────────

/// Android 的 GPU 后端偏好（Vulkan 优先，GLES 兜底）。
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum AndroidBackend {
    /// Vulkan（强烈偏好）。
    #[default]
    Vulkan,
    /// OpenGL ES（无 Vulkan 1.1 的设备回退）。
    Gles,
}

impl std::fmt::Display for AndroidBackend {
    /// 返回后端展示名。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Vulkan => write!(f, "Vulkan"),
            Self::Gles => write!(f, "OpenGL ES"),
        }
    }
}

// ── 输入事件类型 ─────────────────────────────────────────────────────────────

/// 精简键事件（NDK `KeyEvent` 中 GPUI 需要的子集）。
#[derive(Clone, Debug)]
pub struct AndroidKeyEvent {
    /// Android 键码（`KEYCODE_*`）。
    pub key_code: i32,
    /// `ACTION_DOWN = 0` / `ACTION_UP = 1`。
    pub action: i32,
    /// 修饰键位图（`META_SHIFT_ON` / `META_CTRL_ON` …）。
    pub meta_state: i32,
    /// 产生的 Unicode 字符（无则为 0）。
    pub unicode_char: u32,
}

/// NDK 输入队列送来的单个触摸点。
#[derive(Clone, Debug)]
pub struct TouchPoint {
    /// 触摸点标识。
    pub id: i32,
    /// 物理像素横坐标（相对 surface）。
    pub x: f32,
    /// 物理像素纵坐标（相对 surface）。
    pub y: f32,
    /// 单指掩码后的动作（`AMOTION_EVENT_ACTION_*`）。
    pub action: u32,
}

// ── 软键盘输入回调 ───────────────────────────────────────────────────────────

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};

/// 软键盘文本回调类型。
pub type TextInputCallbackFn = Box<dyn FnMut(&str)>;

/// 收到键盘文本、待重渲染的全局标记。
///
/// 键盘文本绕过 GPUI 的 invalidator，平台帧回调见此标记即强制渲染一帧，
/// 由 `request_frame` 包装把文本刷进 UI。
pub static TEXT_INPUT_DIRTY: AtomicBool = AtomicBool::new(false);

/// 置脏并唤醒帧源（真机叫醒循环；主机无循环，只记标记供下帧消费）。
pub(crate) fn mark_text_input_dirty() {
    TEXT_INPUT_DIRTY.store(true, Ordering::Release);
    #[cfg(target_os = "android")]
    {
        // 文本/选区可能已变，Java 的输入法查询缓存需要下一轮刷新。
        crate::ime::mark_snapshot_dirty();
        frame_source::wake();
    }
}

thread_local! {
    /// 当前聚焦输入框注册的软键盘文本回调（同一时刻最多一个）。
    static TEXT_INPUT_CALLBACK: RefCell<Option<TextInputCallbackFn>> = RefCell::new(None);
}

/// 注册软键盘文本回调（`None` 为注销，通常由获焦的输入框调用）。
pub fn set_text_input_callback(callback: Option<TextInputCallbackFn>) {
    TEXT_INPUT_CALLBACK.with(|slot| {
        *slot.borrow_mut() = callback;
    });
}

/// 把键盘文本分发给已注册回调（平台层在收到键盘文本时调用）。
///
/// 有回调处理即返回 true，并置 [`TEXT_INPUT_DIRTY`] 强制下一帧渲染。
pub fn dispatch_text_input(text: &str) -> bool {
    TEXT_INPUT_CALLBACK.with(|slot| {
        if let Some(callback) = slot.borrow_mut().as_mut() {
            callback(text);
            mark_text_input_dirty();
            // 硬件按键/文本输入同样改了文档，让主循环补推输入法快照，
            // 否则 Java 侧缓存的文本与选区会停留在旧值。
            #[cfg(target_os = "android")]
            ime::mark_snapshot_dirty();
            true
        } else {
            false
        }
    })
}

// ── 软键盘类型与高度 ─────────────────────────────────────────────────────────

/// 软键盘类型（映射 iOS `UIKeyboardType` / Android `InputType`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyboardType {
    /// 标准文本键盘。
    #[default]
    Default,
    /// 邮箱键盘（含 @ 与 .）。
    EmailAddress,
    /// 电话拨号盘。
    Phone,
    /// 纯数字键盘。
    NumberPad,
    /// URL 键盘。
    URL,
    /// 小数键盘（数字 + 小数点）。
    Decimal,
}

/// 弹出软键盘（默认类型；非移动端为空操作）。
pub fn show_keyboard() {
    show_keyboard_with_type(KeyboardType::Default);
}

/// 按指定类型弹出软键盘（非移动端为空操作）。
pub fn show_keyboard_with_type(keyboard_type: KeyboardType) {
    #[cfg(target_os = "android")]
    {
        // 类型存档供 `EditorInfo` 取；真机重弹键盘时 `onCreateInputConnection` 生效。
        ime::set_input_type(keyboard_type);
        bridge::show_keyboard_android(keyboard_type);
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = keyboard_type;
    }
}

/// 收起软键盘（非移动端为空操作）。
pub fn hide_keyboard() {
    #[cfg(target_os = "android")]
    {
        bridge::hide_keyboard_android();
    }
    #[cfg(not(target_os = "android"))]
    {}
}

use std::sync::atomic::AtomicU32;

/// 当前软键盘高度（逻辑点，`f32` 位模式存原子量；0 表收起）。
pub static KEYBOARD_HEIGHT_BITS: AtomicU32 = AtomicU32::new(0);
/// 读取当前软键盘高度（逻辑点，收起时 0）。
pub fn keyboard_height() -> f32 {
    f32::from_bits(KEYBOARD_HEIGHT_BITS.load(Ordering::Relaxed))
}

/// 更新软键盘高度（平台层在键盘显隐时调用，变化超 0.5pt 才置脏）。
pub fn set_keyboard_height(height: f32) {
    let prev = f32::from_bits(KEYBOARD_HEIGHT_BITS.load(Ordering::Relaxed));
    if (prev - height).abs() > 0.5 {
        KEYBOARD_HEIGHT_BITS.store(height.to_bits(), Ordering::Release);
        mark_text_input_dirty();
    }
}

// ── BACK 键：软键盘优先 ───────────────────────────────────────────────────────

/// 一次 BACK 键事件的处理决定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackKeyAction {
    /// 是否吞掉事件（`true` 为 `Handled`，`false` 为放行系统退出）。
    pub handled: bool,
    /// 是否顺手收起软键盘。
    pub hide_keyboard: bool,
    /// 更新后的「本次 BACK 已处理」锁存，供配对 UP 沿用。
    pub latch: bool,
}

/// 判断 BACK 键事件怎么处理（纯函数，主机可单测）。
///
/// 键盘展开且应用未消费时，收键盘并吞掉这次 BACK；配对的 UP 沿用 DOWN 的
/// 决定——Java 侧 `hideKeyboard()` 会异步把高度同步成 0，若 UP 只看当时高度
/// 就会误判成「键盘已收起」而放行系统退出。应用自己消费的 BACK 保持吞掉，
/// 并让配对 UP 也吞掉，避免「按下吃了、抬起退出」。
pub fn back_key_action(
    action_down: bool,
    consumed: bool,
    keyboard_height: f32,
    latched: bool,
) -> BackKeyAction {
    if consumed {
        return BackKeyAction {
            handled: true,
            hide_keyboard: false,
            latch: action_down,
        };
    }
    if action_down {
        // 新一次按下：忽略上一次没配对 UP 的残留锁存，按当前高度重新决定。
        if keyboard_height > 0.0 {
            return BackKeyAction {
                handled: true,
                hide_keyboard: true,
                latch: true,
            };
        }
        return BackKeyAction {
            handled: false,
            hide_keyboard: false,
            latch: false,
        };
    }
    // 抬起：沿用按下的决定，即便高度已被异步清零也不误退出。
    BackKeyAction {
        handled: latched,
        hide_keyboard: false,
        latch: false,
    }
}

// ── 系统 chrome（状态栏/导航栏） ──────────────────────────────────────────────

/// 状态栏内容（文字/图标）深浅。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatusBarContentStyle {
    /// 白字（深背景用）。
    Light,
    /// 黑字（浅背景用）。
    #[default]
    Dark,
}

/// 系统 chrome 样式（颜色为 `0xRRGGBB`，不带 alpha；`None` 表不动）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SystemChromeStyle {
    /// 状态栏底色。
    pub status_bar_color: Option<u32>,
    /// 状态栏内容深浅。
    pub status_bar_style: StatusBarContentStyle,
    /// 导航栏底色。
    pub navigation_bar_color: Option<u32>,
}

impl Default for SystemChromeStyle {
    /// 默认样式（只深色文字，其余不动）。
    fn default() -> Self {
        Self {
            status_bar_color: None,
            status_bar_style: StatusBarContentStyle::Dark,
            navigation_bar_color: None,
        }
    }
}

/// 应用系统 chrome 样式（状态栏/导航栏底色与文字深浅；主机空操作）。
pub fn set_system_chrome(style: &SystemChromeStyle) {
    #[cfg(target_os = "android")]
    {
        bridge::set_system_chrome(style);
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = style;
    }
}

/// 设置 Android 冷启动页背景色（0xRRGGBB），随主题切换时调用。
///
/// 颜色会持久化并在下次冷启动时沿用；启动页的文字与加载动画按底色明暗自动取色。
/// 未调用时使用应用资源 `@color/splash_background`。主机平台空操作。
pub fn set_splash_background(color: u32) {
    #[cfg(target_os = "android")]
    {
        bridge::set_splash_background(color);
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = color;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_height_round_trip() {
        set_keyboard_height(0.0);
        assert_eq!(keyboard_height(), 0.0);
        set_keyboard_height(280.5);
        assert_eq!(keyboard_height(), 280.5);
        // 变化小于 0.5pt 视为抖动，忽略。
        set_keyboard_height(280.8);
        assert_eq!(keyboard_height(), 280.5);
        set_keyboard_height(0.0);
        assert_eq!(keyboard_height(), 0.0);
    }

    #[test]
    fn back_hides_keyboard_then_paired_up_stays_handled() {
        // 键盘展开：DOWN 收键盘并吞掉。
        let down = back_key_action(true, false, 280.0, false);
        assert_eq!(
            down,
            BackKeyAction {
                handled: true,
                hide_keyboard: true,
                latch: true
            }
        );
        // Java 侧异步把高度清零后，配对的 UP 仍吞掉（不误退出）。
        let up = back_key_action(false, false, 0.0, down.latch);
        assert_eq!(
            up,
            BackKeyAction {
                handled: true,
                hide_keyboard: false,
                latch: false
            }
        );
    }

    #[test]
    fn back_exits_when_keyboard_closed_and_unconsumed() {
        let down = back_key_action(true, false, 0.0, false);
        assert_eq!(
            down,
            BackKeyAction {
                handled: false,
                hide_keyboard: false,
                latch: false
            }
        );
        let up = back_key_action(false, false, 0.0, down.latch);
        assert!(!up.handled);
        assert!(!up.hide_keyboard);
    }

    #[test]
    fn back_consumed_by_app_keeps_pair_handled() {
        let down = back_key_action(true, true, 0.0, false);
        assert!(down.handled);
        assert!(!down.hide_keyboard);
        let up = back_key_action(false, false, 0.0, down.latch);
        assert!(up.handled);
        assert!(!up.hide_keyboard);
    }

    #[test]
    fn stale_latch_does_not_block_next_press() {
        // 上一次 DOWN 没有配对的 UP 留了残留锁存；新 DOWN 按当前高度重新判断。
        let down = back_key_action(true, false, 0.0, true);
        assert!(!down.handled);
        assert!(!down.hide_keyboard);
        assert!(!down.latch);
    }
}
