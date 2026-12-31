//! Android 桥：`android-activity` 入口、主循环、JNI 小件。
//!
//! 线程模型：`android-activity` 起一根 native 线程调 `android_main`，
//! GPUI 的 draw/event 全跑这根线程；`AndroidApp` 句柄 `Send + Sync` 可共享。
//! 事件循环阻塞在 looper 上：生命周期命令、输入、主任务、vsync 回调
//! 各走各的 fd，谁到谁叫醒；延后任务按 `next_delayed_due` 定超时。
//!
//! M2 走 `android-activity` 单路径（`NativeActivity`，零 Java 代码）。
//! 自定义 Activity（`InputConnection` 组合串）记 M3，见开发文档。
//!
//! 本模块仅 Android 编译（`#[cfg(target_os = "android")]` 门控）。

#![allow(unsafe_code)]

use android_activity::{AndroidApp, MainEvent, PollEvent};
use jni::JavaVM;
use jni::objects::{JObject, JString, JValue};
use parking_lot::RwLock;
use rgpui::WindowAppearance;
use std::{
    ffi::c_void,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use super::display::{normalize_density_dpi, scale_factor_from_density};
use super::frame_source;
use super::platform::{AndroidPlatform, SharedPlatform};
use super::window::{AndroidWindow, LocalAppearance};
use super::{AndroidKeyEvent, TouchPoint};

// ── 延迟生命周期标记 ─────────────────────────────────────────────────────────
// `poll_events` 回调里只记标记、不干活：Java 侧回调在 condvar 上等 native
// 线程处理完命令，此时去拿窗口锁（渲染线程可能正抱着画）必死锁。
// 主循环每轮在 `poll_events` 返回后逐个消化。

/// surface 销毁待处理。
static TERM_WINDOW_PENDING: AtomicBool = AtomicBool::new(false);
/// surface 新建待处理。
static INIT_WINDOW_PENDING: AtomicBool = AtomicBool::new(false);
/// 尺寸变化待处理。
static WINDOW_RESIZED_PENDING: AtomicBool = AtomicBool::new(false);
/// 配置变化待处理（键盘布局/深浅色）。
static CONFIG_CHANGED_PENDING: AtomicBool = AtomicBool::new(false);
/// 进后台待处理。
static PAUSE_PENDING: AtomicBool = AtomicBool::new(false);
/// 回前台待处理。
static RESUME_PENDING: AtomicBool = AtomicBool::new(false);

/// 首窗就绪（应用视图已挂上；不等于首帧已 present）。
pub static NATIVE_INITIALIZED: AtomicBool = AtomicBool::new(false);
/// 首帧已真正 present（Java 启动页据此撤掉，避免亮屏后仍是黑 surface）。
pub static FIRST_FRAME_PRESENTED: AtomicBool = AtomicBool::new(false);

/// 标记首帧已 present；重复调用只记一次日志。
pub fn mark_first_frame_presented() {
    if !FIRST_FRAME_PRESENTED.swap(true, Ordering::AcqRel) {
        log::info!("首帧已 present，Java 启动页可撤");
    }
}

/// Java `RgpuiSplash.show()` 调：新 Activity 的启动页开始显示，重置 present 标记。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_launcher_rgpui_RgpuiSplash_nativeSplashShown(
    _env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jobject,
) {
    FIRST_FRAME_PRESENTED.store(false, Ordering::Release);
}

/// Java `RgpuiSplash` 轮询：首帧是否已 present。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_launcher_rgpui_RgpuiSplash_nativeFirstFramePresented(
    _env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jobject,
) -> jni::sys::jboolean {
    FIRST_FRAME_PRESENTED.load(Ordering::Acquire)
}

/// `finish_launching` 是否已调（surface 重建后重跑一次初始化回调）。
static INIT_WINDOW_DONE: AtomicBool = AtomicBool::new(false);

// ── 全局状态 ─────────────────────────────────────────────────────────────────

/// `android_main` 存的 `AndroidApp`（每次 Activity 重建都更新，只读用）。
static ANDROID_APP: RwLock<Option<AndroidApp>> = RwLock::new(None);

/// 进程级 `AndroidPlatform`（每次 Activity 重建都换新，旧实例释放时注销 looper）。
static PLATFORM: RwLock<Option<Arc<AndroidPlatform>>> = RwLock::new(None);

/// JVM 包装（`JavaVM::from_raw` 包一次，多线程复用）。
static JAVA_VM: OnceLock<JavaVM> = OnceLock::new();

/// 取已存的 `AndroidApp`（初始化前为空）。
pub fn android_app() -> Option<AndroidApp> {
    ANDROID_APP.read().clone()
}

/// 取全局平台（初始化前为空；返回克隆，调用方持有期间旧平台不释放）。
pub fn platform() -> Option<Arc<AndroidPlatform>> {
    locked_platform()
}

/// 取当前全局平台（内部用，读锁下克隆）。
fn locked_platform() -> Option<Arc<AndroidPlatform>> {
    PLATFORM.read().clone()
}

/// 取 `Application::with_platform` 要的共享平台包装。
pub fn shared_platform() -> Option<SharedPlatform> {
    locked_platform().map(|platform| SharedPlatform::new(platform))
}

/// JVM 裸指针（`platform.rs` 的 JNI 调用用）。
pub fn java_vm() -> *mut c_void {
    ANDROID_APP
        .read()
        .as_ref()
        .map(|app| app.vm_as_ptr())
        .unwrap_or(std::ptr::null_mut())
}

/// Activity 的 JNI 全局引用（`android-activity` 保证进程期有效）。
pub fn activity_as_ptr() -> *mut c_void {
    ANDROID_APP
        .read()
        .as_ref()
        .map(|app| app.activity_as_ptr())
        .unwrap_or(std::ptr::null_mut())
}

// ── JNI 小件（`jni 0.22` 安全包装） ───────────────────────────────────────────

/// 取/建静态 `JavaVM` 包装。
fn java_vm_safe() -> Result<&'static JavaVM, String> {
    if let Some(vm) = JAVA_VM.get() {
        return Ok(vm);
    }
    let ptr = java_vm();
    if ptr.is_null() {
        return Err("JavaVM 不可用".into());
    }
    // SAFETY: `ptr` 由宿主传入且已判非空，是进程内有效的 `JavaVM*`，生命周期与进程相同。
    Ok(JAVA_VM.get_or_init(|| unsafe { JavaVM::from_raw(ptr as *mut jni::sys::JavaVM) }))
}

/// 在 JNI 入口（Java UI 线程）跑闭包：只做入队/读值等轻活，
/// 异常转日志；panic 由 `with_env` 截获，不会 unwind 进 JVM 保进程不 abort。
pub(crate) fn run_jni(raw_env: *mut jni::sys::JNIEnv, task: impl FnOnce(&mut jni::Env)) {
    // SAFETY: `raw_env` 是 JNI 入口传入的当前线程有效 `JNIEnv*`；`EnvUnowned` 只在本函数调用期间借用。
    let mut unowned = unsafe { jni::EnvUnowned::from_raw(raw_env) };
    let _ = unowned.with_env(|env| {
        task(env);
        Ok::<(), jni::errors::Error>(())
    });
}

/// 在当前线程附着 JVM 跑闭包（未附着则自动 detach）。
pub fn with_env<T>(task: impl FnOnce(&mut jni::Env) -> Result<T, String>) -> Result<T, String> {
    let vm = java_vm_safe()?;
    let mut result: Option<Result<T, String>> = None;
    vm.attach_current_thread(|env: &mut jni::Env| -> Result<(), jni::errors::Error> {
        result = Some(task(env));
        Ok(())
    })
    .map_err(|error: jni::errors::Error| error.to_string())?;
    result.unwrap_or_else(|| Err("JNI 闭包无返回".into()))
}

/// 取 pending Java 异常及其 cause/suppressed 的可读文本，并清空异常。
/// class loader 的真因常藏在 cause/suppressed 里，只打 `toString()` 不够。
pub fn describe_pending_exception(env: &mut jni::Env) -> String {
    fn text(env: &mut jni::Env, throwable: &JObject) -> String {
        env.call_method(
            throwable,
            jni::jni_str!("toString"),
            jni::jni_sig!("()Ljava/lang/String;"),
            &[],
        )
        .and_then(|value| value.l())
        .ok()
        // SAFETY: `string` 是刚由 `toString` 返回的 `java.lang.String` 局部引用；
        // `from_raw` 不接管所有权，转换期间 `env` 有效。
        .map(|string| unsafe { JString::from_raw(env, string.as_raw()) }.to_string())
        .unwrap_or_else(|| "?".into())
    }

    let Some(throwable) = env.exception_occurred() else {
        return "no pending exception".into();
    };
    let _ = env.exception_clear();
    let throwable: JObject = throwable.into();
    let mut out = text(env, &throwable);

    let suppressed = env.call_method(
        &throwable,
        jni::jni_str!("getSuppressed"),
        jni::jni_sig!("()[Ljava/lang/Throwable;"),
        &[],
    );
    if let Ok(array) = suppressed.and_then(|value| value.l()) {
        // SAFETY: `array` 是刚由 `getSuppressed` 返回的 `Throwable[]` 局部引用且已判非空，
        // 类型与 `JObjectArray<JObject>` 一致；借用期间 `env` 有效。
        let array = unsafe {
            jni::objects::JObjectArray::<jni::objects::JObject>::from_raw(
                env,
                array.as_raw() as jni::sys::jobjectArray,
            )
        };
        let count = array.len(env).unwrap_or(0);
        for index in 0..count {
            if let Ok(item) = array.get_element(env, index) {
                out.push_str(" | suppressed: ");
                out.push_str(&text(env, &item));
            }
        }
    }

    let cause = env.call_method(
        &throwable,
        jni::jni_str!("getCause"),
        jni::jni_sig!("()Ljava/lang/Throwable;"),
        &[],
    );
    if let Ok(cause) = cause.and_then(|value| value.l())
        && !cause.is_null()
    {
        out.push_str(" | cause: ");
        out.push_str(&text(env, &cause));
    }
    out
}

/// 取 Activity 的 [`JObject`]（`jni 0.22` 的 `from_raw` 绑局部帧生命周期）。
pub fn activity<'local>(env: &jni::Env<'local>) -> Result<JObject<'local>, String> {
    let ptr = activity_as_ptr();
    if ptr.is_null() {
        return Err("Activity 不可用".into());
    }
    // SAFETY: `ptr` 是宿主持有的 Activity 全局引用且已判非空；`JObject` 不接管引用所有权，
    // 其生命周期绑定 `env` 的局部帧。
    Ok(unsafe { JObject::from_raw(env, ptr as jni::sys::jobject) })
}

/// 取 Activity 窗口的 decorView（`android.view.View`），供无障碍适配器作 host。
///
/// 路径：`Activity.getWindow().getDecorView()`。返回局部引用，只在当前 JNI 帧有效；
/// 适配器内部会自行提升为全局引用。
pub fn activity_decor_view<'local>(env: &mut jni::Env<'local>) -> Result<JObject<'local>, String> {
    let act = activity(env)?;
    let window = env
        .call_method(
            &act,
            jni::jni_str!("getWindow"),
            jni::jni_sig!("()Landroid/view/Window;"),
            &[],
        )
        .and_then(|value| value.l())
        .map_err(|error| {
            env.exception_clear();
            error.to_string()
        })?;
    if window.is_null() {
        return Err("getWindow 为空".into());
    }
    let decor = env
        .call_method(
            &window,
            jni::jni_str!("getDecorView"),
            jni::jni_sig!("()Landroid/view/View;"),
            &[],
        )
        .and_then(|value| value.l())
        .map_err(|error| {
            env.exception_clear();
            error.to_string()
        })?;
    if decor.is_null() {
        return Err("decorView 为空".into());
    }
    Ok(decor)
}

/// 用 Activity 的 ClassLoader 查找应用类（点分名，如 `launcher.rgpui.RgpuiPathPicker`）。
///
/// 原生线程上的 `FindClass` 走系统 ClassLoader，看不到应用自己的类；必须从
/// Activity 实例拿 `getClassLoader()` 再 `loadClass()`。`NativeActivity` 属于
/// 框架类，其 `getClass().getClassLoader()` 同样看不到应用类，不能用。
pub fn find_app_class<'local>(
    env: &mut jni::Env<'local>,
    class_name: &str,
) -> Result<jni::objects::JClass<'local>, String> {
    use jni::objects::JValue;

    let act = activity(env)?;
    let loader = env
        .call_method(
            &act,
            jni::jni_str!("getClassLoader"),
            jni::jni_sig!("()Ljava/lang/ClassLoader;"),
            &[],
        )
        .and_then(|value| value.l())
        .map_err(|error| {
            env.exception_clear();
            format!("getClassLoader 失败：{error}")
        })?;
    let name = env
        .new_string(class_name)
        .map_err(|error| error.to_string())?;
    let loaded = env
        .call_method(
            &loader,
            jni::jni_str!("loadClass"),
            jni::jni_sig!("(Ljava/lang/String;)Ljava/lang/Class;"),
            &[JValue::Object(&name)],
        )
        .and_then(|value| value.l())
        .map_err(|error| {
            env.exception_describe();
            env.exception_clear();
            format!("loadClass({class_name}) 失败：{error}")
        })?;
    // SAFETY: `loaded` 是刚由 `ClassLoader.loadClass` 返回的 `java.lang.Class` 局部引用，
    // 类型匹配；借用期间 `env` 有效。
    Ok(unsafe { jni::objects::JClass::from_raw(env, loaded.as_raw()) })
}

/// 把 Activity 的 ClassLoader 设到当前线程的 context ClassLoader。
///
/// 第三方库（如 `accesskit_android`）走 `FindClass` 而不是 `ClassLoader.loadClass`：
/// `FindClass` 在原生线程上传 null loader，ART 会退回线程的
/// `class_loader_override`（即 Java 侧 `Thread.setContextClassLoader` 的值）；
/// 该值没设过就只剩 boot ClassLoader，应用类（`dev.accesskit.android.Delegate`
/// 这类打在 `classesN.dex` 里的）必然 `ClassNotFoundException`。
///
/// `android-activity` 只在 `android_main` 线程上设一次，若调用点换了线程就失效，
/// 所以这里按需重设，保证 `FindClass` 一定解析到应用 ClassLoader。
pub fn ensure_app_context_class_loader(env: &mut jni::Env<'_>) -> Result<(), String> {
    use jni::objects::JValue;

    let act = activity(env)?;
    let loader = env
        .call_method(
            &act,
            jni::jni_str!("getClassLoader"),
            jni::jni_sig!("()Ljava/lang/ClassLoader;"),
            &[],
        )
        .and_then(|value| value.l())
        .map_err(|error| {
            env.exception_clear();
            format!("getClassLoader 失败：{error}")
        })?;
    if loader.is_null() {
        return Err("Activity ClassLoader 为空".into());
    }
    let thread = env
        .call_static_method(
            jni::jni_str!("java/lang/Thread"),
            jni::jni_str!("currentThread"),
            jni::jni_sig!("()Ljava/lang/Thread;"),
            &[],
        )
        .and_then(|value| value.l())
        .map_err(|error| {
            env.exception_clear();
            format!("Thread.currentThread 失败：{error}")
        })?;
    env.call_method(
        &thread,
        jni::jni_str!("setContextClassLoader"),
        jni::jni_sig!("(Ljava/lang/ClassLoader;)V"),
        &[JValue::Object(&loader)],
    )
    .map_err(|error| {
        env.exception_describe();
        env.exception_clear();
        format!("setContextClassLoader 失败：{error}")
    })?;
    Ok(())
}

/// Java `String` 转 Rust `String`（空/错给空串）。
pub fn get_string(env: &mut jni::Env<'_>, obj: &JObject<'_>) -> String {
    if obj.is_null() {
        return String::new();
    }
    // SAFETY: `obj` 已判非空，是调用方传入的 `java.lang.String` 引用；
    // `from_raw` 不接管所有权，转换期间 `env` 有效。
    let raw = unsafe { JString::from_raw(env, obj.as_raw()) };
    raw.to_string()
}

/// 经 JNI 取按键的 unicode（`KeyEvent.getUnicodeChar`，失败给 0）。
pub fn unicode_char_for_key_event(key_code: i32, action: i32, meta_state: i32) -> u32 {
    with_env(|env| {
        let key_event = match env.new_object(
            jni::jni_str!("android/view/KeyEvent"),
            jni::jni_sig!("(II)V"),
            &[JValue::Int(action), JValue::Int(key_code)],
        ) {
            Ok(object) => object,
            Err(_) => {
                env.exception_clear();
                return Ok(0);
            }
        };
        match env.call_method(
            &key_event,
            jni::jni_str!("getUnicodeChar"),
            jni::jni_sig!("(I)I"),
            &[JValue::Int(meta_state)],
        ) {
            Ok(value) => {
                let symbol = value.i().unwrap_or(0);
                Ok(if symbol > 0 { symbol as u32 } else { 0 })
            }
            Err(_) => {
                env.exception_clear();
                Ok(0)
            }
        }
    })
    .unwrap_or(0)
}

/// 经 NDK `Configuration` 查深浅色（`uiMode_night == Yes` 即深色）。
pub fn is_dark_mode() -> bool {
    let Some(app) = android_app() else {
        return false;
    };
    let config = ndk::configuration::Configuration::from_asset_manager(&app.asset_manager());
    config.ui_mode_night() == ndk::configuration::UiModeNight::Yes
}

// ── 软键盘（NativeActivity 兼容路径） ─────────────────────────────────────────
// 自定义 `RgpuiInputActivity` 的 `InputConnection` 组合串记 M3；
// M2 用系统输入法开关 + 按键事件明文（见 `window.rs` 的键盘分支）。

/// 弹出软键盘（调自家 Activity 的 `showKeyboard`：挂输入视图 + 聚焦 + 显键盘；
/// 不走 `android-activity` 的 helper，那条路不经过 `RgpuiInputView` 就没有组合串）。
pub fn show_keyboard_android(keyboard_type: super::KeyboardType) {
    let _ = keyboard_type;
    let result = with_env(|env| {
        let activity_obj = activity(env)?;
        let _ = env.call_method(
            &activity_obj,
            jni::jni_str!("showKeyboard"),
            jni::jni_sig!("()V"),
            &[],
        );
        env.exception_clear();
        Ok(())
    });
    if let Err(error) = result {
        log::warn!("软键盘弹出失败：{error}");
    }
}

/// 收起软键盘（调自家 Activity 的 `hideKeyboard`）。
pub fn hide_keyboard_android() {
    let result = with_env(|env| {
        let activity_obj = activity(env)?;
        let _ = env.call_method(
            &activity_obj,
            jni::jni_str!("hideKeyboard"),
            jni::jni_sig!("()V"),
            &[],
        );
        env.exception_clear();
        Ok(())
    });
    if let Err(error) = result {
        log::warn!("软键盘收起失败：{error}");
    }
}

/// 结束当前 Activity 并从最近任务移除（`Platform::quit` 在 Android 上的收尾）。
///
/// `run_event_loop` 只跳出 native 事件循环，不会销毁 `LAUNCHER` Activity；
/// `launchMode="singleTask"` 下用户再点桌面图标会复用旧实例、停在旧页面。
/// 优先调模板 Activity 的 `exitApp()`（内部切 UI 线程 `finishAndRemoveTask()`），
/// 旧项目没有该方法时兜底直接调 Activity 继承的 `finishAndRemoveTask()`。
pub fn finish_activity() -> Result<(), String> {
    with_env(|env| {
        let activity = activity(env)?;
        match env.call_method(
            &activity,
            jni::jni_str!("exitApp"),
            jni::jni_sig!("()V"),
            &[],
        ) {
            Ok(_) => return Ok(()),
            Err(error) => {
                log::warn!("Activity.exitApp 不可用（{error}），回退 finishAndRemoveTask");
                env.exception_clear();
            }
        }
        env.call_method(
            &activity,
            jni::jni_str!("finishAndRemoveTask"),
            jni::jni_sig!("()V"),
            &[],
        )
        .map_err(|error| {
            env.exception_clear();
            format!("finishAndRemoveTask 失败：{error}")
        })?;
        Ok(())
    })
}

/// 软键盘高度回传（Java `RgpuiInputActivity` 的 layout 回调；UI 线程轻活）。
///
/// 只写原子量 + 唤醒主循环，不拿窗口锁、不等 native，避免 UI 线程 ANR。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_launcher_rgpui_RgpuiInputActivity_nativeKeyboardHeight(
    _env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jobject,
    height_dp: jni::sys::jfloat,
) {
    // 负值/NaN 视为收起。
    let height = if height_dp > 0.0 && height_dp.is_finite() {
        height_dp
    } else {
        0.0
    };
    super::set_keyboard_height(height);
    // 软键盘显隐会改变可用内容高度：触发一次 resize 让布局重算。
    WINDOW_RESIZED_PENDING.store(true, Ordering::Relaxed);
}

/// BACK 键 DOWN 已处理标记（配对的 UP 沿用决定，防收键盘顺带退出）。
static BACK_KEY_LATCH: AtomicBool = AtomicBool::new(false);

// ── 初始化 ───────────────────────────────────────────────────────────────────

/// panic 进 `logcat`（`android_main` 第一行调）。
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let payload = if let Some(text) = info.payload().downcast_ref::<&str>() {
            (*text).to_string()
        } else if let Some(text) = info.payload().downcast_ref::<String>() {
            text.clone()
        } else {
            "Box<dyn Any>".to_string()
        };
        match info.location() {
            Some(location) => log::error!(
                "PANIC {}:{}:{}：{}",
                location.file(),
                location.line(),
                location.column(),
                payload
            ),
            None => log::error!("PANIC：{payload}"),
        }
    }));
}

/// 存 `AndroidApp` 并建全局平台（每次 `android_main` 都调：返回键退出后
/// 进程还在，同进程重进会起新 native 线程，必须换新平台——旧平台绑定的
/// 线程/looper 已随旧 Activity 销毁，复用会在 `App` 主线程断言处 panic）。
pub fn init_platform(app: &AndroidApp) -> Arc<AndroidPlatform> {
    *ANDROID_APP.write() = Some(app.clone());
    log::info!("init_platform：AndroidApp 已存");
    // 内置 text_view PlatformView 工厂（应用也可注册自己的类型）。
    super::platform_view_android::register_default_factories();
    let platform = Arc::new(AndroidPlatform::new(false));
    log::info!("init_platform：AndroidPlatform 已建");
    let old = PLATFORM.write().replace(platform.clone());
    if old.is_some() {
        log::info!("init_platform：Activity 重建，旧平台已替换（Drop 注销 looper）");
    }
    platform
}

// ── 主循环 ───────────────────────────────────────────────────────────────────

/// 事件循环（`Platform::run` 内阻塞到 `quit()` 或 Activity 销毁）。
pub fn run_event_loop(app: &AndroidApp) {
    log::info!("run_event_loop：进主循环");
    INIT_WINDOW_DONE.store(false, Ordering::Relaxed);
    super::frame_source::install();
    let mut app_is_active = false;

    loop {
        if let Some(platform) = locked_platform() {
            if platform.should_quit() {
                log::info!("run_event_loop：平台要求退出");
                break;
            }
            platform.tick();
        }

        // 阻塞等事：生命周期命令、输入、主任务、vsync 回调；
        // 超时只兜延后任务与无 choreographer 的挂钟。
        let timeout = frame_source::poll_timeout(
            locked_platform().and_then(|platform| platform.next_delayed_due()),
            INIT_WINDOW_DONE.load(Ordering::Relaxed) && app_is_active,
        );
        app.poll_events(Some(timeout), |event| match event {
            PollEvent::Main(main_event) => handle_main_event(main_event),
            PollEvent::Wake | PollEvent::Timeout | _ => {}
        });

        // 延迟生命周期消化（`poll_events` 返回后，无锁竞争）。
        drain_pending_lifecycle(app);
        // 静默尺寸对账：旋转等场景 glue 可能零事件，每轮自查自愈。
        watch_window_size(app);
        if let Some(platform) = locked_platform() {
            if let Some(window) = platform.primary_window() {
                let is_active = window.is_active();
                if is_active != app_is_active {
                    log::info!("前后台：{app_is_active} → {is_active}");
                    app_is_active = is_active;
                }
            }
        }

        process_input_events(app);
        drain_ime_ops();
        invoke_deferred_init_callbacks();

        // 渲染：可画且节拍器欠帧才 tick GPUI 一次。
        if let Some(platform) = locked_platform() {
            if INIT_WINDOW_DONE.load(Ordering::Relaxed) && app_is_active {
                let ran = platform.flush_main_thread_tasks();
                if ran > 0 {
                    // 主任务跑了（定时器/动画下一拍多半在里面）：补一帧需求。
                    frame_source::schedule_frame();
                }
                if crate::TEXT_INPUT_DIRTY.load(Ordering::Acquire) {
                    frame_source::schedule_frame();
                }
                if frame_source::take_frame() {
                    log::info!("tick：欠帧取出，跑一帧");
                    if let Some(window) = platform.primary_window() {
                        window.request_frame();
                        // 帧内可能切换了焦点（如 IME 回车拆块后的新块），
                        // 此时输入处理器才装到窗口上，补推一次快照给 Java。
                        if super::ime::take_snapshot_after_frame() {
                            super::ime::refresh_snapshot(&window);
                        }
                    }
                }
            }
        }
    }
    log::info!("run_event_loop：出主循环");
}

/// 消化 IME 操作队列（主循环调；经窗口回调交核心，无窗即丢）。
fn drain_ime_ops() {
    let ops = super::ime::take_ime_ops();
    // 文本也可能被非 IME 队列的路径改掉（软键盘文本回调、native 直接改 buffer），
    // 所以除了队列里的操作，还要看独立的快照脏标记。
    let snapshot_dirty = super::ime::take_snapshot_dirty();
    if ops.is_empty() && !snapshot_dirty {
        return;
    }
    log::debug!("ime：消化 {} 个操作", ops.len());
    let Some(window) = locked_platform().and_then(|platform| platform.primary_window()) else {
        return;
    };
    let had_ops = !ops.is_empty();
    for op in ops {
        window.handle_ime(op);
    }
    // 提交/组合/删除后刷新输入法快照：native 单向推给 Java 缓存，
    // 下一次 getTextBeforeCursor 等查询即可拿到真实文本（Java 不等 native）。
    super::ime::refresh_snapshot(&window);
    if had_ops {
        // 操作可能让焦点换到新块（回车拆块等），帧后再补推一次。
        super::ime::mark_snapshot_after_frame();
    }
}

/// 挂载原生窗口（`InitWindow` 与静默换面共用；首窗开新、旧窗重挂）。
fn attach_native_window(
    app: &AndroidApp,
    platform: &Arc<AndroidPlatform>,
    native_window: ndk::native_window::NativeWindow,
) {
    let (width, height) = (native_window.width(), native_window.height());
    log::info!("InitWindow：{width}×{height}");
    // 分屏/自由窗口的密度覆盖只在 Activity 配置里，`AssetManager` 是 Application 级的。
    let density = normalize_density_dpi(app.config().density());
    platform.update_primary_display(&native_window, density);
    let scale = scale_factor_from_density(Some(density));
    if let Some(existing) = platform.primary_window() {
        let gpu = platform.gpu_context();
        match existing.init_window(native_window, gpu) {
            Ok(()) => log::info!("旧窗 surface 已重挂"),
            Err(error) => log::error!("surface 重挂失败：{error:#}"),
        }
        existing.handle_resize();
        let rect = app.content_rect();
        existing.update_safe_area_from_content_rect(rect.left, rect.top, rect.right, rect.bottom);
        apply_system_appearance(&existing);
        INIT_WINDOW_DONE.store(true, Ordering::Relaxed);
    } else {
        match platform.open_window(native_window, scale, false) {
            Ok(window) => {
                log::info!("首窗已开 scale={scale:.1}");
                let rect = app.content_rect();
                window.update_safe_area_from_content_rect(
                    rect.left,
                    rect.top,
                    rect.right,
                    rect.bottom,
                );
                apply_system_appearance(&window);
            }
            Err(error) => log::error!("开窗失败：{error:#}"),
        }
    }
    sync_activity_density(app);
}

/// 把 Activity 当前密度同步到显示器与窗口：分屏/自由窗口会覆盖基础密度，
/// 不重算逻辑尺寸会让整页 UI 缩小、可点区域错位。
fn sync_activity_density(app: &AndroidApp) {
    let Some(platform) = locked_platform() else {
        return;
    };
    let Some(window) = platform.primary_window() else {
        return;
    };
    let density = normalize_density_dpi(app.config().density());
    if platform.primary_display().map(|display| display.dpi()) != Some(density) {
        platform.set_primary_density(density);
    }
    let scale = scale_factor_from_density(Some(density));
    if window.set_scale_factor(scale) {
        log::info!("密度对账：Activity {density}dpi，scale={scale:.4}");
        window.notify_resize();
        let rect = app.content_rect();
        window.update_safe_area_from_content_rect(rect.left, rect.top, rect.right, rect.bottom);
        frame_source::schedule_frame();
    }
}

/// 静默尺寸对账（旋转时 glue 可能零事件）：surface 对象换了走重挂，
/// 同对象尺寸变了走重配 + 安全区更新；都对上则直接返回。
fn watch_window_size(app: &AndroidApp) {
    let Some(platform) = locked_platform() else {
        return;
    };
    let Some(window) = platform.primary_window() else {
        return;
    };
    sync_activity_density(app);
    let Some(native) = app.native_window() else {
        return;
    };
    let incoming = native.ptr().as_ptr() as usize;
    if incoming != window.surface_addr() {
        log::info!("尺寸对账：surface 已换，重走挂载流程");
        attach_native_window(app, &platform, native);
        return;
    }
    let (width, height) = (native.width(), native.height());
    let (known_width, known_height) = window.surface_size();
    if width == known_width && height == known_height {
        return;
    }
    log::info!("尺寸对账：同面缩放 {known_width}×{known_height} → {width}×{height}");
    window.handle_resize();
    let rect = app.content_rect();
    window.update_safe_area_from_content_rect(rect.left, rect.top, rect.right, rect.bottom);
}

/// 消化延迟生命周期标记（`InitWindow` 建窗/`TermWindow` 卸面等）。
fn drain_pending_lifecycle(app: &AndroidApp) {
    // 每次处理后排空一次 Java 侧新到的命令（防 UI 线程 condvar 久等 ANR）。
    let drain = |app: &AndroidApp| {
        app.poll_events(Some(Duration::ZERO), |event| {
            if let PollEvent::Main(main_event) = event {
                handle_main_event(main_event);
            }
        });
    };

    if TERM_WINDOW_PENDING.swap(false, Ordering::Relaxed) {
        log::info!("lifecycle：TerminateWindow");
        INIT_WINDOW_DONE.store(false, Ordering::Relaxed);
        reset_chrome_style();
        if let Some(platform) = locked_platform() {
            if let Some(window) = platform.primary_window() {
                window.term_window();
            }
        }
        drain(app);
    }

    if INIT_WINDOW_PENDING.swap(false, Ordering::Relaxed) {
        log::info!("lifecycle：InitWindow");
        if let Some(platform) = locked_platform() {
            if let Some(native_window) = app.native_window() {
                attach_native_window(app, &platform, native_window);
            }
        }
        drain(app);
    }

    if WINDOW_RESIZED_PENDING.swap(false, Ordering::Relaxed) {
        // 分屏拖分隔条时尺寸与密度会一起变，尺寸事件里也做一次密度对账。
        sync_activity_density(app);
        if let Some(platform) = locked_platform() {
            if let Some(window) = platform.primary_window() {
                window.handle_resize();
                // 键盘显隐不改变物理尺寸，handle_resize 可能早退；补发一次尺寸回调，
                // 让框架按新的 content_size（扣除键盘高度）重算布局。
                window.notify_resize();
                frame_source::schedule_frame();
                let rect = app.content_rect();
                window.update_safe_area_from_content_rect(
                    rect.left,
                    rect.top,
                    rect.right,
                    rect.bottom,
                );
            }
        }
    }

    if CONFIG_CHANGED_PENDING.swap(false, Ordering::Relaxed) {
        // 配置变化可能同时改密度（分屏拖拽、字体缩放），立即对账不等下一轮看门狗。
        sync_activity_density(app);
        if let Some(platform) = locked_platform() {
            platform.notify_keyboard_layout_change();
            if let Some(window) = platform.primary_window() {
                apply_system_appearance(&window);
            }
        }
    }

    if PAUSE_PENDING.swap(false, Ordering::Relaxed) {
        log::info!("lifecycle：Pause");
        if let Some(platform) = locked_platform() {
            platform.did_enter_background();
            if let Some(window) = platform.primary_window() {
                window.set_active(false);
            }
        }
    }

    if RESUME_PENDING.swap(false, Ordering::Relaxed) {
        log::info!("lifecycle：Resume");
        rearm_deferred_system_chrome();
        if let Some(platform) = locked_platform() {
            platform.did_become_active();
            if let Some(window) = platform.primary_window() {
                window.set_active(true);
            }
        }
    }
}

/// 按系统深浅色刷窗口外观。
fn apply_system_appearance(window: &AndroidWindow) {
    window.set_appearance(if is_dark_mode() {
        LocalAppearance::Dark
    } else {
        LocalAppearance::Light
    });
}

/// 首窗就绪后调延后回调（`finish_launching` 与 `on_init_window` 只跑一次）。
fn invoke_deferred_init_callbacks() {
    if INIT_WINDOW_DONE.load(Ordering::Relaxed) {
        return;
    }
    let Some(platform) = locked_platform() else {
        return;
    };
    if platform.primary_window().is_none() {
        return;
    }
    if let Some(finish) = platform.take_finish_launching_callback() {
        log::info!("调 finish_launching 回调");
        finish();
    }
    if let Some(on_window) = platform.take_on_init_window_callback() {
        let window = platform.primary_window().expect("主窗应在");
        log::info!("调 on_init_window 回调");
        on_window(window);
    }
    INIT_WINDOW_DONE.store(true, Ordering::Relaxed);
    NATIVE_INITIALIZED.store(true, Ordering::Release);
    log::info!("NATIVE_INITIALIZED = true");
    platform.flush_main_thread_tasks();
    if let Some(window) = platform.primary_window() {
        window.request_frame();
    }
}

/// 单个主事件只记标记（见模块头死锁说明）。
fn handle_main_event(event: MainEvent<'_>) {
    match event {
        MainEvent::InitWindow { .. } => {
            INIT_WINDOW_PENDING.store(true, Ordering::Relaxed);
        }
        MainEvent::TerminateWindow { .. } => {
            TERM_WINDOW_PENDING.store(true, Ordering::Relaxed);
        }
        MainEvent::WindowResized { .. } => {
            WINDOW_RESIZED_PENDING.store(true, Ordering::Relaxed);
        }
        MainEvent::GainedFocus | MainEvent::Resume { .. } => {
            RESUME_PENDING.store(true, Ordering::Relaxed);
        }
        MainEvent::LostFocus | MainEvent::Pause => {
            PAUSE_PENDING.store(true, Ordering::Relaxed);
        }
        MainEvent::ConfigChanged { .. } => {
            CONFIG_CHANGED_PENDING.store(true, Ordering::Relaxed);
        }
        MainEvent::InsetsChanged { .. } | MainEvent::ContentRectChanged { .. } => {
            WINDOW_RESIZED_PENDING.store(true, Ordering::Relaxed);
        }
        MainEvent::Start | MainEvent::Stop | MainEvent::SaveState { .. } => {
            log::debug!("lifecycle：次要事件");
        }
        MainEvent::LowMemory => {
            log::warn!("系统内存吃紧，考虑放缓存");
        }
        MainEvent::Destroy => {
            log::info!("lifecycle：Destroy");
            if let Some(platform) = locked_platform() {
                // 系统已销毁 Activity，只让主循环退出，不再重复 finish。
                platform.quit_from_destroy();
            }
        }
        _ => {}
    }
}

// ── 输入处理 ─────────────────────────────────────────────────────────────────

/// 触摸动作常量（NDK `AMOTION_EVENT_ACTION_*`）。
const ACTION_DOWN: u32 = 0;
/// 触摸动作常量。
const ACTION_UP: u32 = 1;
/// 触摸动作常量。
const ACTION_MOVE: u32 = 2;
/// 触摸动作常量。
const ACTION_CANCEL: u32 = 3;

/// 耗尽输入队列喂窗口（每批输入补一帧需求，触摸采样才跟手）。
fn process_input_events(app: &AndroidApp) {
    let Some(platform) = locked_platform() else {
        return;
    };
    let Some(window) = platform.primary_window() else {
        return;
    };
    let scale = window.scale_factor();
    let events = match app.input_events_iter() {
        Ok(iterator) => iterator,
        Err(error) => {
            log::error!("输入迭代器拿不到：{error:?}");
            return;
        }
    };
    let mut iterator = events;
    let mut saw_input = false;
    loop {
        let more = iterator.next(|event| {
            saw_input = true;
            use android_activity::input::{InputEvent, KeyAction, MotionAction};
            match event {
                InputEvent::MotionEvent(motion) => {
                    let action = motion.action();
                    let count = motion.pointer_count();
                    for index in 0..count {
                        let pointer = motion.pointer_at_index(index);
                        let touch_action = match action {
                            MotionAction::Down => ACTION_DOWN,
                            MotionAction::PointerDown => {
                                if index != motion.pointer_index() {
                                    continue;
                                }
                                ACTION_DOWN
                            }
                            MotionAction::Up => ACTION_UP,
                            MotionAction::PointerUp => {
                                if index != motion.pointer_index() {
                                    continue;
                                }
                                ACTION_UP
                            }
                            MotionAction::Move => ACTION_MOVE,
                            MotionAction::Cancel => ACTION_CANCEL,
                            _ => continue,
                        };
                        // 命中原生 View 的触摸转给 View.dispatchTouchEvent，
                        // 不再喂给 wgpu 场景（PlatformView 自己消费输入）。
                        let logical_x = pointer.x() / scale;
                        let logical_y = pointer.y() / scale;
                        if super::platform_view::PlatformViewRegistry::global()
                            .hit_test(logical_x, logical_y)
                        {
                            super::platform_view_android::dispatch_touch(
                                touch_action,
                                logical_x,
                                logical_y,
                            );
                            continue;
                        }
                        window.handle_touch(TouchPoint {
                            id: pointer.pointer_id(),
                            x: pointer.x(),
                            y: pointer.y(),
                            action: touch_action,
                        });
                    }
                    android_activity::InputStatus::Handled
                }
                InputEvent::KeyEvent(key_event) => {
                    let action = match key_event.action() {
                        KeyAction::Down => 0,
                        KeyAction::Up => 1,
                        _ => return android_activity::InputStatus::Unhandled,
                    };
                    let code: u32 = key_event.key_code().into();
                    let meta: u32 = key_event.meta_state().0;
                    let unicode = unicode_char_for_key_event(code as i32, action, meta as i32);
                    let consumed = window.handle_key_event(AndroidKeyEvent {
                        key_code: code as i32,
                        action,
                        meta_state: meta as i32,
                        unicode_char: unicode,
                    });
                    // 返回键：键盘展开且应用未消费时先收键盘（不退出）；
                    // 键盘收起时才放行系统默认处理。其余按键恒视为已消费。
                    if code as i32 == super::keyboard::AKEYCODE_BACK {
                        let latched = BACK_KEY_LATCH.swap(false, Ordering::AcqRel);
                        let decision = super::back_key_action(
                            action == 0,
                            consumed,
                            super::keyboard_height(),
                            latched,
                        );
                        BACK_KEY_LATCH.store(decision.latch, Ordering::Release);
                        if decision.hide_keyboard {
                            log::info!("BACK：软键盘展开，先收键盘不退出");
                            hide_keyboard_android();
                        }
                        if decision.handled {
                            android_activity::InputStatus::Handled
                        } else {
                            android_activity::InputStatus::Unhandled
                        }
                    } else {
                        android_activity::InputStatus::Handled
                    }
                }
                _ => android_activity::InputStatus::Unhandled,
            }
        });
        if !more {
            break;
        }
    }
    if saw_input {
        frame_source::schedule_frame();
    }
}

/// 查键盘布局标识（`InputMethodManager` 当前子类型 locale，失败回 `en-US`）。
pub fn keyboard_layout_id() -> String {
    with_env(|env| {
        let activity_obj = activity(env)?;
        let service = env
            .new_string("input_method")
            .map_err(|error| error.to_string())?;
        let manager = env
            .call_method(
                &activity_obj,
                jni::jni_str!("getSystemService"),
                jni::jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
                &[JValue::Object(&service)],
            )
            .and_then(|value| value.l())
            .map_err(|error| {
                env.exception_clear();
                error.to_string()
            })?;
        if manager.is_null() {
            return Ok(None);
        }
        let subtype = env
            .call_method(
                &manager,
                jni::jni_str!("getCurrentInputMethodSubtype"),
                jni::jni_sig!("()Landroid/view/inputmethod/InputMethodSubtype;"),
                &[],
            )
            .and_then(|value| value.l())
            .map_err(|error| {
                env.exception_clear();
                error.to_string()
            })?;
        if subtype.is_null() {
            return Ok(None);
        }
        let locale = env
            .call_method(
                &subtype,
                jni::jni_str!("getLocale"),
                jni::jni_sig!("()Ljava/lang/String;"),
                &[],
            )
            .and_then(|value| value.l())
            .map_err(|error| {
                env.exception_clear();
                error.to_string()
            })?;
        let id = get_string(env, &locale).replace('_', "-");
        Ok(if id.is_empty() { None } else { Some(id) })
    })
    .ok()
    .flatten()
    .unwrap_or_else(|| "en-US".to_string())
}

/// 查窗口外观（深浅色，供 `Platform::window_appearance`）。
pub fn system_window_appearance() -> WindowAppearance {
    if is_dark_mode() {
        WindowAppearance::Dark
    } else {
        WindowAppearance::Light
    }
}

// ── 系统 chrome（状态栏/导航栏） ──────────────────────────────────────────────

type ChromeStyleKey = (Option<u32>, Option<u32>, super::StatusBarContentStyle);

#[derive(Default)]
struct ChromeStyleState {
    applied: Option<ChromeStyleKey>,
    pending: Option<ChromeStyleKey>,
    /// 重试耗尽后挂起，等 resume 再排一次，避免每帧空转。
    retry_on_resume: Option<ChromeStyleKey>,
}

static CHROME_STYLE: std::sync::Mutex<ChromeStyleState> = std::sync::Mutex::new(ChromeStyleState {
    applied: None,
    pending: None,
    retry_on_resume: None,
});

/// 一次请求最多尝试 3 次（首次 + 2 次延迟重试）。
const MAX_CHROME_ATTEMPTS: u8 = 3;
const CHROME_RETRY_DELAY_MS: u64 = 16;

/// 取全局 chrome 样式状态锁；持锁线程 panic 后沿用内部状态，避免连锁崩溃。
fn lock_chrome_style() -> std::sync::MutexGuard<'static, ChromeStyleState> {
    CHROME_STYLE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

fn reset_chrome_style() {
    *lock_chrome_style() = ChromeStyleState::default();
}

fn merge_chrome_style(previous: ChromeStyleKey, next: ChromeStyleKey) -> ChromeStyleKey {
    (next.0.or(previous.0), next.1.or(previous.1), next.2)
}

fn claim_chrome_style(
    state: &mut ChromeStyleState,
    next: ChromeStyleKey,
) -> Option<ChromeStyleKey> {
    let merged = state
        .pending
        .or(state.retry_on_resume)
        .map_or(next, |previous| merge_chrome_style(previous, next));
    if state.pending == Some(merged) || state.retry_on_resume == Some(merged) {
        return None;
    }
    if state.pending.is_none() && state.applied == Some(merged) {
        state.retry_on_resume = None;
        return None;
    }
    state.pending = Some(merged);
    state.retry_on_resume = None;
    Some(merged)
}

fn complete_chrome_style(state: &mut ChromeStyleState, key: ChromeStyleKey) {
    if state.pending == Some(key) {
        state.pending = None;
        state.applied = Some(key);
        state.retry_on_resume = None;
    }
}

fn should_retry_chrome(state: &ChromeStyleState, key: ChromeStyleKey, attempt: u8) -> bool {
    state.pending == Some(key) && attempt.saturating_add(1) < MAX_CHROME_ATTEMPTS
}

fn defer_chrome_style(state: &mut ChromeStyleState, key: ChromeStyleKey) -> bool {
    if state.pending != Some(key) {
        return false;
    }
    state.pending = None;
    state.retry_on_resume = Some(key);
    true
}

fn take_deferred_chrome_style(state: &mut ChromeStyleState) -> Option<ChromeStyleKey> {
    if state.pending.is_some() {
        return None;
    }
    let key = state.retry_on_resume.take()?;
    state.pending = Some(key);
    Some(key)
}

fn chrome_style_from_key(key: ChromeStyleKey) -> super::SystemChromeStyle {
    super::SystemChromeStyle {
        status_bar_color: key.0,
        navigation_bar_color: key.1,
        status_bar_style: key.2,
    }
}

/// 应用系统 chrome 样式。View 操作必须在 Java UI 线程执行，否则会与 UI 线程
/// 抢锁；这里只负责投递，真正的 JNI 在 `apply_system_chrome` 里跑。
pub fn set_system_chrome(style: &super::SystemChromeStyle) {
    let requested = (
        style.status_bar_color,
        style.navigation_bar_color,
        style.status_bar_style,
    );
    let Some(key) = claim_chrome_style(&mut lock_chrome_style(), requested) else {
        return;
    };
    let Some(app) = android_app() else {
        if defer_chrome_style(&mut lock_chrome_style(), key) {
            log::warn!("set_system_chrome：Activity 尚未就绪，等待 resume 重试");
        }
        return;
    };
    post_system_chrome(app, chrome_style_from_key(key), key, 0);
}

fn post_system_chrome(
    app: AndroidApp,
    style: super::SystemChromeStyle,
    key: ChromeStyleKey,
    attempt: u8,
) {
    let retry_app = app.clone();
    app.run_on_java_main_thread(Box::new(move || {
        {
            let state = lock_chrome_style();
            if state.pending != Some(key) {
                return;
            }
        }
        match apply_system_chrome(&style) {
            Ok(()) => {
                complete_chrome_style(&mut lock_chrome_style(), key);
                log::info!(
                    "set_system_chrome：status_bar_color={:?}, nav_bar_color={:?}, style={:?}",
                    style.status_bar_color,
                    style.navigation_bar_color,
                    style.status_bar_style
                );
            }
            Err(error) => {
                log::warn!(
                    "set_system_chrome 尝试 {}/{}：{error}",
                    attempt + 1,
                    MAX_CHROME_ATTEMPTS
                );
                let retry = should_retry_chrome(&lock_chrome_style(), key, attempt);
                if retry {
                    let delay =
                        Duration::from_millis(CHROME_RETRY_DELAY_MS * u64::from(attempt + 1));
                    if let Err(error) = std::thread::Builder::new()
                        .name("rgpui-android-chrome-retry".into())
                        .spawn(move || {
                            std::thread::sleep(delay);
                            if lock_chrome_style().pending == Some(key) {
                                post_system_chrome(retry_app, style, key, attempt + 1);
                            }
                        })
                    {
                        if defer_chrome_style(&mut lock_chrome_style(), key) {
                            log::warn!("set_system_chrome 排重试失败：{error}；等待 resume");
                        }
                    }
                } else if defer_chrome_style(&mut lock_chrome_style(), key) {
                    log::warn!("set_system_chrome 重试耗尽；等待 resume");
                }
            }
        }
    }));
}

/// 设置启动页背景色并写入应用侧 SharedPreferences，供下次冷启动使用。
///
/// 调应用胶水类 `launcher.rgpui.RgpuiSplash.setBackgroundColor(Activity, int)`；
/// 启动页会按底色明暗自动选前景/加载动画颜色。非 Android 或缺少胶水类时只记日志。
pub fn set_splash_background(color: u32) {
    let argb = ((color & 0x00FF_FFFF) | 0xFF00_0000) as i32;
    let result = with_env(|env| {
        let activity_obj = activity(env)?;
        let class = find_app_class(env, "launcher.rgpui.RgpuiSplash")?;
        env.call_static_method(
            &class,
            jni::jni_str!("setBackgroundColor"),
            jni::jni_sig!("(Landroid/app/Activity;I)V"),
            &[JValue::Object(&activity_obj), JValue::Int(argb)],
        )
        .map_err(|error| {
            env.exception_clear();
            error.to_string()
        })?;
        env.exception_clear();
        Ok(())
    });
    if let Err(error) = result {
        log::warn!("set_splash_background 失败：{error}");
    }
}

/// resume 时重新投递「重试耗尽/Activity 未就绪」的样式。
fn rearm_deferred_system_chrome() {
    let Some(key) = take_deferred_chrome_style(&mut lock_chrome_style()) else {
        return;
    };
    let Some(app) = android_app() else {
        defer_chrome_style(&mut lock_chrome_style(), key);
        return;
    };
    log::info!("set_system_chrome：resume 时重排延迟样式");
    post_system_chrome(app, chrome_style_from_key(key), key, 0);
}

/// 在 Java UI 线程上执行真正的 JNI 调用。
fn apply_system_chrome(style: &super::SystemChromeStyle) -> Result<(), String> {
    with_env(|env| {
        let activity_obj = activity(env)?;
        let window = env
            .call_method(
                &activity_obj,
                jni::jni_str!("getWindow"),
                jni::jni_sig!("()Landroid/view/Window;"),
                &[],
            )
            .and_then(|value| value.l())
            .map_err(|error| {
                env.exception_clear();
                error.to_string()
            })?;
        if window.is_null() {
            return Err("getWindow 为空".into());
        }
        // 状态栏底色（补 alpha FF）。
        if let Some(color) = style.status_bar_color {
            let argb = (0xFF00_0000u32 | color) as i32;
            let _ = env.call_method(
                &window,
                jni::jni_str!("setStatusBarColor"),
                jni::jni_sig!("(I)V"),
                &[JValue::Int(argb)],
            );
            env.exception_clear();
        }
        // 导航栏底色。
        if let Some(color) = style.navigation_bar_color {
            let argb = (0xFF00_0000u32 | color) as i32;
            let _ = env.call_method(
                &window,
                jni::jni_str!("setNavigationBarColor"),
                jni::jni_sig!("(I)V"),
                &[JValue::Int(argb)],
            );
            env.exception_clear();
        }
        // 状态栏文字深浅：API 30+ 走 WindowInsetsController，否则 decorView 标志位。
        let controller = env.call_method(
            &window,
            jni::jni_str!("getInsetsController"),
            jni::jni_sig!("()Landroid/view/WindowInsetsController;"),
            &[],
        );
        match controller {
            Ok(value) => {
                if let Ok(ctl) = value.l() {
                    if !ctl.is_null() {
                        const MASK: i32 = 0x0000_0008;
                        let appearance = match style.status_bar_style {
                            super::StatusBarContentStyle::Dark => 0x0000_0008,
                            super::StatusBarContentStyle::Light => 0,
                        };
                        let _ = env.call_method(
                            &ctl,
                            jni::jni_str!("setSystemBarsAppearance"),
                            jni::jni_sig!("(II)V"),
                            &[JValue::Int(appearance), JValue::Int(MASK)],
                        );
                        env.exception_clear();
                    }
                }
            }
            Err(_) => {
                env.exception_clear();
                if let Ok(decor) = env
                    .call_method(
                        &window,
                        jni::jni_str!("getDecorView"),
                        jni::jni_sig!("()Landroid/view/View;"),
                        &[],
                    )
                    .and_then(|value| value.l())
                {
                    if !decor.is_null() {
                        if let Ok(current) = env
                            .call_method(
                                &decor,
                                jni::jni_str!("getSystemUiVisibility"),
                                jni::jni_sig!("()I"),
                                &[],
                            )
                            .and_then(|value| value.i())
                        {
                            const LIGHT_FLAG: i32 = 0x0000_2000;
                            let next = match style.status_bar_style {
                                super::StatusBarContentStyle::Dark => current | LIGHT_FLAG,
                                super::StatusBarContentStyle::Light => current & !LIGHT_FLAG,
                            };
                            let _ = env.call_method(
                                &decor,
                                jni::jni_str!("setSystemUiVisibility"),
                                jni::jni_sig!("(I)V"),
                                &[JValue::Int(next)],
                            );
                            env.exception_clear();
                        }
                    }
                }
            }
        }
        Ok(())
    })
}

// ── 剪贴板（`ClipboardManager`） ──────────────────────────────────────────────

/// 取 `ClipboardManager` 服务对象。
fn clipboard_manager<'local>(env: &mut jni::Env<'local>) -> Result<JObject<'local>, String> {
    let activity_obj = activity(env)?;
    let service = env
        .new_string("clipboard")
        .map_err(|error| error.to_string())?;
    let manager = env
        .call_method(
            &activity_obj,
            jni::jni_str!("getSystemService"),
            jni::jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
            &[JValue::Object(&service)],
        )
        .and_then(|value| value.l())
        .map_err(|error| {
            env.exception_clear();
            error.to_string()
        })?;
    if manager.is_null() {
        return Err("剪贴板服务为空".into());
    }
    Ok(manager)
}

/// 读系统剪贴板文本（空/错回空）。
pub fn read_clipboard_android() -> Option<String> {
    with_env(|env| {
        let manager = clipboard_manager(env)?;
        let clip = env
            .call_method(
                &manager,
                jni::jni_str!("getPrimaryClip"),
                jni::jni_sig!("()Landroid/content/ClipData;"),
                &[],
            )
            .and_then(|value| value.l())
            .map_err(|error| {
                env.exception_clear();
                error.to_string()
            })?;
        if clip.is_null() {
            return Ok(None);
        }
        let item = env
            .call_method(
                &clip,
                jni::jni_str!("getItemAt"),
                jni::jni_sig!("(I)Landroid/content/ClipData$Item;"),
                &[JValue::Int(0)],
            )
            .and_then(|value| value.l())
            .map_err(|error| {
                env.exception_clear();
                error.to_string()
            })?;
        if item.is_null() {
            return Ok(None);
        }
        let text = env
            .call_method(
                &item,
                jni::jni_str!("getText"),
                jni::jni_sig!("()Ljava/lang/CharSequence;"),
                &[],
            )
            .and_then(|value| value.l())
            .map_err(|error| {
                env.exception_clear();
                error.to_string()
            })?;
        if text.is_null() {
            return Ok(None);
        }
        Ok(Some(get_string(env, &text)))
    })
    .ok()
    .flatten()
}

/// 写系统剪贴板文本。
pub fn write_clipboard_android(text: &str) {
    let result = with_env(|env| {
        let manager = clipboard_manager(env)?;
        let label = env.new_string("rgpui").map_err(|error| error.to_string())?;
        let content = env.new_string(text).map_err(|error| error.to_string())?;
        let clip = env
            .call_static_method(
                jni::jni_str!("android/content/ClipData"),
                jni::jni_str!("newPlainText"),
                jni::jni_sig!(
                    "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Landroid/content/ClipData;"
                ),
                &[JValue::Object(&label), JValue::Object(&content)],
            )
            .and_then(|value| value.l())
            .map_err(|error| {
                env.exception_clear();
                error.to_string()
            })?;
        let _ = env.call_method(
            &manager,
            jni::jni_str!("setPrimaryClip"),
            jni::jni_sig!("(Landroid/content/ClipData;)V"),
            &[JValue::Object(&clip)],
        );
        env.exception_clear();
        Ok(())
    });
    if let Err(error) = result {
        log::warn!("剪贴板写入失败：{error}");
    }
}

// ── 系统打开链接（`ACTION_VIEW`） ─────────────────────────────────────────────
/// 用系统默认应用打开 URL（浏览器/商店等按 scheme 分发）。
pub fn open_url_android(url: &str) {
    let result = with_env(|env| {
        let activity_obj = activity(env)?;
        let uri_string = env.new_string(url).map_err(|error| error.to_string())?;
        let uri = env
            .call_static_method(
                jni::jni_str!("android/net/Uri"),
                jni::jni_str!("parse"),
                jni::jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"),
                &[JValue::Object(&uri_string)],
            )
            .and_then(|value| value.l())
            .map_err(|error| {
                env.exception_clear();
                error.to_string()
            })?;
        let action = env
            .new_string("android.intent.action.VIEW")
            .map_err(|error| error.to_string())?;
        let intent = env
            .new_object(
                jni::jni_str!("android/content/Intent"),
                jni::jni_sig!("(Ljava/lang/String;Landroid/net/Uri;)V"),
                &[JValue::Object(&action), JValue::Object(&uri)],
            )
            .map_err(|error| {
                env.exception_clear();
                error.to_string()
            })?;
        let _ = env.call_method(
            &intent,
            jni::jni_str!("addFlags"),
            jni::jni_sig!("(I)Landroid/content/Intent;"),
            &[JValue::Int(0x1000_0000)],
        );
        env.exception_clear();
        let _ = env.call_method(
            &activity_obj,
            jni::jni_str!("startActivity"),
            jni::jni_sig!("(Landroid/content/Intent;)V"),
            &[JValue::Object(&intent)],
        );
        env.exception_clear();
        Ok(())
    });
    if let Err(error) = result {
        log::warn!("open_url({url}) 失败：{error}");
    }
}

/// 用系统默认应用打开本地文件。
pub fn open_with_system_android(path: &str) {
    let result = with_env(|env| {
        let activity_obj = activity(env)?;
        let action = env
            .new_string("android.intent.action.VIEW")
            .map_err(|e| e.to_string())?;
        let intent = env
            .new_object(
                jni::jni_str!("android/content/Intent"),
                jni::jni_sig!("(Ljava/lang/String;)V"),
                &[JValue::Object(&action)],
            )
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })?;

        if path.starts_with("content://") {
            let uri_jstr = env.new_string(path).map_err(|e| e.to_string())?;
            let uri = env
                .call_static_method(
                    jni::jni_str!("android/net/Uri"),
                    jni::jni_str!("parse"),
                    jni::jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"),
                    &[JValue::Object(&uri_jstr)],
                )
                .and_then(|v| v.l())
                .map_err(|e| {
                    env.exception_clear();
                    e.to_string()
                })?;
            let mime = env
                .call_method(
                    &activity_obj,
                    jni::jni_str!("getContentResolver"),
                    jni::jni_sig!("()Landroid/content/ContentResolver;"),
                    &[],
                )
                .and_then(|v| v.l())
                .ok()
                .and_then(|resolver| {
                    let t = env
                        .call_method(
                            &resolver,
                            jni::jni_str!("getType"),
                            jni::jni_sig!("(Landroid/net/Uri;)Ljava/lang/String;"),
                            &[JValue::Object(&uri)],
                        )
                        .and_then(|v| v.l())
                        .ok()?;
                    if t.is_null() { None } else { Some(t) }
                });
            let mime = match mime {
                Some(m) => m,
                None => env.new_string("*/*").map_err(|e| e.to_string())?.into(),
            };
            let _ = env.call_method(
                &intent,
                jni::jni_str!("setDataAndType"),
                jni::jni_sig!("(Landroid/net/Uri;Ljava/lang/String;)Landroid/content/Intent;"),
                &[JValue::Object(&uri), JValue::Object(&mime)],
            );
            env.exception_clear();
        } else {
            let path_jstr = env.new_string(path).map_err(|e| e.to_string())?;
            let file = env
                .new_object(
                    jni::jni_str!("java/io/File"),
                    jni::jni_sig!("(Ljava/lang/String;)V"),
                    &[JValue::Object(&path_jstr.into())],
                )
                .map_err(|e| {
                    env.exception_clear();
                    e.to_string()
                })?;

            // 优先尝试 FileProvider（避免 Android 7+ FileUriExposedException）
            let uri = match file_provider_uri(env, &activity_obj, &file) {
                Ok(u) => u,
                Err(_) => env
                    .call_static_method(
                        jni::jni_str!("android/net/Uri"),
                        jni::jni_str!("fromFile"),
                        jni::jni_sig!("(Ljava/io/File;)Landroid/net/Uri;"),
                        &[JValue::Object(&file)],
                    )
                    .and_then(|v| v.l())
                    .map_err(|e| {
                        env.exception_clear();
                        e.to_string()
                    })?,
            };

            let mime = guess_mime_from_path(env, path)
                .unwrap_or_else(|_| env.new_string("*/*").expect("mime fallback").into());
            let _ = env.call_method(
                &intent,
                jni::jni_str!("setDataAndType"),
                jni::jni_sig!("(Landroid/net/Uri;Ljava/lang/String;)Landroid/content/Intent;"),
                &[JValue::Object(&uri), JValue::Object(&mime)],
            );
            env.exception_clear();
        }

        // FLAG_ACTIVITY_NEW_TASK | FLAG_GRANT_READ_URI_PERMISSION
        let _ = env.call_method(
            &intent,
            jni::jni_str!("addFlags"),
            jni::jni_sig!("(I)Landroid/content/Intent;"),
            &[JValue::Int(0x1000_0001i32)],
        );
        env.exception_clear();
        let _ = env.call_method(
            &activity_obj,
            jni::jni_str!("startActivity"),
            jni::jni_sig!("(Landroid/content/Intent;)V"),
            &[JValue::Object(&intent)],
        );
        env.exception_clear();
        Ok(())
    });
    if let Err(error) = result {
        log::warn!("open_with_system({path}) 失败：{error}");
    }
}

/// 在系统文件管理器中显示路径（尽力而为：打开父目录）。
pub fn reveal_path_android(path: &str) {
    if path.starts_with("content://") {
        open_with_system_android(path);
        return;
    }
    let p = std::path::Path::new(path);
    let target = if p.is_dir() {
        p
    } else {
        p.parent().unwrap_or(p)
    };
    open_with_system_android(&target.to_string_lossy());
}

/// 通过 FileProvider 获取 content:// URI。
fn file_provider_uri<'a>(
    env: &mut jni::Env<'a>,
    activity_obj: &JObject<'a>,
    file: &JObject<'a>,
) -> Result<JObject<'a>, String> {
    let pkg = env
        .call_method(
            activity_obj,
            jni::jni_str!("getPackageName"),
            jni::jni_sig!("()Ljava/lang/String;"),
            &[],
        )
        .and_then(|v| v.l())
        .map_err(|e| {
            env.exception_clear();
            e.to_string()
        })?;
    let pkg_str = get_string(env, &pkg);
    let authority = env
        .new_string(format!("{pkg_str}.fileprovider"))
        .map_err(|e| e.to_string())?;
    let uri = env
        .call_static_method(
            jni::jni_str!("androidx/core/content/FileProvider"),
            jni::jni_str!("getUriForFile"),
            jni::jni_sig!(
                "(Landroid/content/Context;Ljava/lang/String;Ljava/io/File;)Landroid/net/Uri;"
            ),
            &[
                JValue::Object(activity_obj),
                JValue::Object(&authority),
                JValue::Object(file),
            ],
        )
        .and_then(|v| v.l())
        .map_err(|e| {
            env.exception_clear();
            e.to_string()
        })?;
    Ok(uri)
}

/// 根据文件名猜测 MIME 类型。
fn guess_mime_from_path<'a>(env: &mut jni::Env<'a>, path: &str) -> Result<JObject<'a>, String> {
    let name = env.new_string(path).map_err(|e| e.to_string())?;
    let mime = env
        .call_static_method(
            jni::jni_str!("java/net/URLConnection"),
            jni::jni_str!("guessContentTypeFromName"),
            jni::jni_sig!("(Ljava/lang/String;)Ljava/lang/String;"),
            &[JValue::Object(&name)],
        )
        .and_then(|v| v.l())
        .map_err(|e| {
            env.exception_clear();
            e.to_string()
        })?;
    if mime.is_null() {
        return env
            .new_string("*/*")
            .map(|s| s.into())
            .map_err(|e| e.to_string());
    }
    Ok(mime)
}
/// 显示系统通知（Android NotificationManager）。
pub fn show_notification_android(title: &str, body: &str) {
    let result = with_env(|env| {
        let activity_obj = activity(env)?;
        let class = find_app_class(env, "launcher.rgpui.RgpuiNotifications")?;
        let title = env.new_string(title).map_err(|e| e.to_string())?;
        let body = env.new_string(body).map_err(|e| e.to_string())?;
        env.call_static_method(
            &class,
            jni::jni_str!("show"),
            jni::jni_sig!("(Landroid/app/Activity;Ljava/lang/String;Ljava/lang/String;)V"),
            &[
                JValue::Object(&activity_obj),
                JValue::Object(&title),
                JValue::Object(&body),
            ],
        )
        .map_err(|e| {
            env.exception_clear();
            e.to_string()
        })?;
        env.exception_clear();
        Ok(())
    });
    if let Err(error) = result {
        log::warn!("show_notification 失败：{error}");
    }
}

// ── 振动器（`Vibrator`） ───────────────────────────────────────────────────────
// 需要 `android.permission.VIBRATE`（普通权限，声明即授，不用动态申请）。

/// 取 `Vibrator` 服务对象。
fn vibrator<'local>(env: &mut jni::Env<'local>) -> Result<JObject<'local>, String> {
    let activity_obj = activity(env)?;
    let service = env
        .new_string("vibrator")
        .map_err(|error| error.to_string())?;
    let manager = env
        .call_method(
            &activity_obj,
            jni::jni_str!("getSystemService"),
            jni::jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
            &[JValue::Object(&service)],
        )
        .and_then(|value| value.l())
        .map_err(|error| {
            env.exception_clear();
            error.to_string()
        })?;
    if manager.is_null() {
        return Err("振动服务为空".into());
    }
    Ok(manager)
}

/// 触发一次短振动（`VibrationEffect.createOneShot`，API 26+；失败只记日志）。
pub fn vibrate_android(duration_ms: u64) {
    let result = with_env(|env| {
        let vibrator = vibrator(env)?;
        // `VibrationEffect.DEFAULT_AMPLITUDE`（-1 表系统默认）。
        let amplitude = env
            .get_static_field(
                jni::jni_str!("android/os/VibrationEffect"),
                jni::jni_str!("DEFAULT_AMPLITUDE"),
                jni::jni_sig!("I"),
            )
            .and_then(|value| value.i())
            .map_err(|error| {
                env.exception_clear();
                error.to_string()
            })?;
        let effect = env
            .call_static_method(
                jni::jni_str!("android/os/VibrationEffect"),
                jni::jni_str!("createOneShot"),
                jni::jni_sig!("(JI)Landroid/os/VibrationEffect;"),
                &[JValue::Long(duration_ms as i64), JValue::Int(amplitude)],
            )
            .and_then(|value| value.l())
            .map_err(|error| {
                env.exception_clear();
                error.to_string()
            })?;
        let _ = env.call_method(
            &vibrator,
            jni::jni_str!("vibrate"),
            jni::jni_sig!("(Landroid/os/VibrationEffect;)V"),
            &[JValue::Object(&effect)],
        );
        env.exception_clear();
        Ok(())
    });
    if let Err(error) = result {
        log::warn!("振动失败：{error}");
    }
}

// ── 电池状态（粘性广播 `ACTION_BATTERY_CHANGED`） ──────────────────────────────

/// 电池状态缓存（广播接收器推送更新；读不到时回退即时粘性广播）。
static BATTERY_CACHE: std::sync::Mutex<Option<rgpui::BatteryStatus>> = std::sync::Mutex::new(None);

/// 由原始读数算电池状态（读不到给未知）。
fn battery_from_raw(level: i32, scale: i32, status: i32) -> rgpui::BatteryStatus {
    let level_percent = if level >= 0 && scale > 0 {
        Some((level * 100 / scale).clamp(0, 100) as u8)
    } else {
        None
    };
    // `BatteryManager.BATTERY_STATUS_CHARGING = 2`，`BATTERY_STATUS_FULL = 5`。
    let charging = status == 2 || status == 5;
    rgpui::BatteryStatus {
        level_percent,
        charging,
    }
}

/// 存一份电池状态（广播推送用；存完置脏帧，重绘时界面即刷新）。
fn store_battery_status(status: rgpui::BatteryStatus) {
    if let Ok(mut cache) = BATTERY_CACHE.lock() {
        *cache = Some(status);
    }
    super::mark_text_input_dirty();
}

/// 电池广播推送（Java `RgpuiInputActivity` 的 receiver 调；只存取脏，不拿窗口锁）。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_launcher_rgpui_RgpuiInputActivity_nativeBatteryChanged(
    _env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jobject,
    level: jni::sys::jint,
    scale: jni::sys::jint,
    status: jni::sys::jint,
) {
    store_battery_status(battery_from_raw(level, scale, status));
}

/// 读电池电量百分比与充电状态（缓存命中直接回；未命中读一次粘性广播播种）。
pub fn battery_status_android() -> rgpui::BatteryStatus {
    if let Ok(cache) = BATTERY_CACHE.lock() {
        if let Some(status) = *cache {
            return status;
        }
    }
    with_env(|env| {
        let activity_obj = activity(env)?;
        let action = env
            .new_string("android.intent.action.BATTERY_CHANGED")
            .map_err(|error| error.to_string())?;
        let filter = env
            .new_object(
                jni::jni_str!("android/content/IntentFilter"),
                jni::jni_sig!("(Ljava/lang/String;)V"),
                &[JValue::Object(&action)],
            )
            .map_err(|error| {
                env.exception_clear();
                error.to_string()
            })?;
        // 传 null receiver 取粘性广播的最新 Intent（不同步注册）。
        let intent = env
            .call_method(
                &activity_obj,
                jni::jni_str!("registerReceiver"),
                jni::jni_sig!(
                    "(Landroid/content/BroadcastReceiver;Landroid/content/IntentFilter;)Landroid/content/Intent;"
                ),
                &[JValue::Object(&JObject::null()), JValue::Object(&filter)],
            )
            .and_then(|value| value.l())
            .map_err(|error| {
                env.exception_clear();
                error.to_string()
            })?;
        if intent.is_null() {
            return Err("电池广播为空".into());
        }
        let mut int_extra = |name: &str| -> Result<i32, String> {
            let key = env.new_string(name).map_err(|error| error.to_string())?;
            env.call_method(
                &intent,
                jni::jni_str!("getIntExtra"),
                jni::jni_sig!("(Ljava/lang/String;I)I"),
                &[JValue::Object(&key), JValue::Int(-1)],
            )
            .and_then(|value| value.i())
            .map_err(|error| {
                env.exception_clear();
                error.to_string()
            })
        };
        let level = int_extra("level")?;
        let scale = int_extra("scale")?;
        let status = int_extra("status")?;
        let battery = battery_from_raw(level, scale, status);
        store_battery_status(battery);
        Ok(battery)
    })
    .unwrap_or_else(|error| {
        log::warn!("电池状态读取失败：{error}");
        rgpui::BatteryStatus::unknown()
    })
}

#[cfg(test)]
mod chrome_style_tests {
    use super::*;
    use crate::StatusBarContentStyle;

    #[test]
    fn exhausted_chrome_retry_waits_for_resume_without_spinning() {
        let mut state = ChromeStyleState::default();
        let key = (None, None, StatusBarContentStyle::Dark);
        assert_eq!(claim_chrome_style(&mut state, key), Some(key));
        assert_eq!(claim_chrome_style(&mut state, key), None);
        assert!(should_retry_chrome(&state, key, 0));
        assert!(should_retry_chrome(&state, key, 1));
        assert!(!should_retry_chrome(&state, key, 2));

        assert!(defer_chrome_style(&mut state, key));
        assert_eq!(state.pending, None);
        assert_eq!(state.retry_on_resume, Some(key));
        assert_eq!(claim_chrome_style(&mut state, key), None);

        assert_eq!(take_deferred_chrome_style(&mut state), Some(key));
        assert_eq!(state.pending, Some(key));
        assert_eq!(state.retry_on_resume, None);
        complete_chrome_style(&mut state, key);
        assert_eq!(state.applied, Some(key));
        assert_eq!(claim_chrome_style(&mut state, key), None);
    }

    #[test]
    fn deferred_chrome_request_keeps_pending_colors() {
        let mut state = ChromeStyleState::default();
        let first = (Some(0x112233), Some(0x445566), StatusBarContentStyle::Light);
        assert_eq!(claim_chrome_style(&mut state, first), Some(first));
        assert!(defer_chrome_style(&mut state, first));

        let second = (None, None, StatusBarContentStyle::Dark);
        let merged = (Some(0x112233), Some(0x445566), StatusBarContentStyle::Dark);
        assert_eq!(claim_chrome_style(&mut state, second), Some(merged));
        assert_eq!(state.pending, Some(merged));
        assert_eq!(state.retry_on_resume, None);
    }
}
