//! 输入法（IME）组合串：自定义 Activity 的 `InputConnection` 入口。
//!
//! 线程模型（见 `bridge` 模块头死锁说明）：
//! * Java 侧（UI 线程）调进来的 JNI 函数**只入队、不拿任何窗口锁**，
//!   入队后叫醒主循环即返回；查询类调用（`getTextBeforeCursor` 等）
//!   现阶段直接回空（M3-2b 再接快照）。
//! * 主循环（native 线程，`bridge::drain_ime_ops`）逐个取出，经
//!   `AndroidWindow::handle_ime` → `input_callback` 交核心
//!   `Window::dispatch_ime_event`（take/restore 输入处理器，与 macOS 同模式）。
//!
//! 本模块仅 Android 编译（`#[cfg(target_os = "android")]` 门控），
//! Java 对端见 `examples/hello_mobile/android/.../launcher/rgpui/`。

use parking_lot::Mutex;
use rgpui::ImeEvent;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

/// 待消化的 IME 操作队列（Java UI 线程生产，主循环消费）。
static IME_OPS: Mutex<VecDeque<ImeEvent>> = Mutex::new(VecDeque::new());

/// 当前键盘类型（`show_keyboard_with_type` 存，`EditorInfo` 经 JNI 来取）。
static INPUT_TYPE: AtomicU8 = AtomicU8::new(KeyboardTypeTag::Default as u8);

/// 与 [`super::KeyboardType`] 一一对应的可存标签（`AtomicU8` 存盘符）。
#[derive(Clone, Copy)]
enum KeyboardTypeTag {
    Default = 0,
    EmailAddress = 1,
    Phone = 2,
    NumberPad = 3,
    Url = 4,
    Decimal = 5,
}

/// 记下调用方想要的键盘类型（真机下次弹键盘时经 `EditorInfo` 生效）。
pub fn set_input_type(keyboard_type: super::KeyboardType) {
    let tag = match keyboard_type {
        super::KeyboardType::Default => KeyboardTypeTag::Default,
        super::KeyboardType::EmailAddress => KeyboardTypeTag::EmailAddress,
        super::KeyboardType::Phone => KeyboardTypeTag::Phone,
        super::KeyboardType::NumberPad => KeyboardTypeTag::NumberPad,
        super::KeyboardType::URL => KeyboardTypeTag::Url,
        super::KeyboardType::Decimal => KeyboardTypeTag::Decimal,
    };
    INPUT_TYPE.store(tag as u8, Ordering::Relaxed);
}

/// 当前键盘类型对应的 Android `InputType` 整型（供 Java `EditorInfo` 用）。
///
/// 常量：`TYPE_CLASS_TEXT = 1`，`TYPE_TEXT_VARIATION_EMAIL_ADDRESS = 32`，
/// `TYPE_CLASS_PHONE = 3`，`TYPE_CLASS_NUMBER = 2`，
/// `TYPE_TEXT_VARIATION_URI = 16`，`TYPE_NUMBER_FLAG_DECIMAL = 8192`。
pub fn input_type_int() -> i32 {
    match INPUT_TYPE.load(Ordering::Relaxed) {
        1 => 1 | 32,
        2 => 3,
        3 => 2,
        4 => 1 | 16,
        5 => 2 | 8192,
        _ => 1,
    }
}

/// 输入状态可能已变化，下一轮主循环需要重推快照给 Java。
static SNAPSHOT_DIRTY: AtomicBool = AtomicBool::new(false);

/// 标记快照过期（文本/选区操作或软键盘文本回调触发）。
pub(crate) fn mark_snapshot_dirty() {
    SNAPSHOT_DIRTY.store(true, Ordering::Release);
}

/// 帧渲染后是否需要再推一次快照。
///
/// IME 回车拆块/换块后，新块的输入处理器要到下一帧绘制结束才装到窗口上，
/// 紧随操作后的那次快照仍是旧块的文本与选区；等这一帧画完再推一次，
/// Java 侧 `getTextBeforeCursor` / 选区缓存才能与新焦点一致。
static SNAPSHOT_AFTER_FRAME: AtomicBool = AtomicBool::new(false);

/// 标记帧渲染后补推一次快照。
pub(crate) fn mark_snapshot_after_frame() {
    SNAPSHOT_AFTER_FRAME.store(true, Ordering::Release);
}

/// 取走帧后补推标记（主循环消费）。
pub(crate) fn take_snapshot_after_frame() -> bool {
    SNAPSHOT_AFTER_FRAME.swap(false, Ordering::AcqRel)
}

/// 取走快照脏标记（主循环消费）。
pub(crate) fn take_snapshot_dirty() -> bool {
    SNAPSHOT_DIRTY.swap(false, Ordering::AcqRel)
}

/// 入队一个 IME 操作并叫醒主循环（Java UI 线程调，无锁等待）。
pub(crate) fn push_ime_op(event: ImeEvent) {
    IME_OPS.lock().push_back(event);
    mark_snapshot_dirty();
    super::mark_text_input_dirty();
}

/// 取出全部待消化操作（主循环调）。
pub(crate) fn take_ime_ops() -> Vec<ImeEvent> {
    IME_OPS.lock().drain(..).collect()
}

/// 当前输入法快照（原生事件线程写完、同线程读走推给 Java）。
static IME_SNAPSHOT: std::sync::Mutex<Option<rgpui::ImeSnapshot>> = std::sync::Mutex::new(None);

/// 向核心请求一次输入状态快照（原生事件线程调，经 `handle_ime` 同步落到槽里）。
///
/// 与 Java UI 线程无等待关系：native 侧投递 `Snapshot` 事件，核心在持有
/// `&mut Window`/`&mut App` 时读 `InputHandler` 并写槽，本函数随后读回。
pub(crate) fn refresh_snapshot(window: &super::window::AndroidWindow) {
    let slot = std::sync::Arc::new(parking_lot::Mutex::new(None));
    window.handle_ime(ImeEvent::Snapshot(slot.clone()));
    let snapshot = slot.lock().clone();
    *IME_SNAPSHOT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = snapshot;
    push_snapshot_to_java();
}

/// 取当前快照的克隆（Java 查询缓存刷新用）。
pub(crate) fn current_snapshot() -> Option<rgpui::ImeSnapshot> {
    IME_SNAPSHOT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// 把快照单向推给 Java 侧 `RgpuiInputConnection.updateSnapshot`。
///
/// 这一步只在原生事件线程执行，不等 Java 回值；Java 查询只读本地缓存。
fn push_snapshot_to_java() {
    let Some(snapshot) = current_snapshot() else {
        return;
    };
    let _ = super::bridge::with_env(|env| {
        let class = super::bridge::find_app_class(env, "launcher.rgpui.RgpuiInputConnection")?;
        let text = env
            .new_string(&snapshot.text)
            .map_err(|error| error.to_string())?;
        let marked_start = snapshot.marked_start.unwrap_or(0) as i32;
        let marked_end = snapshot.marked_end.unwrap_or(0) as i32;
        env.call_static_method(
            &class,
            jni::jni_str!("updateSnapshot"),
            jni::jni_sig!("(Ljava/lang/String;IIII)V"),
            &[
                jni::objects::JValue::Object(&text),
                jni::objects::JValue::Int(snapshot.selection_start as i32),
                jni::objects::JValue::Int(snapshot.selection_end as i32),
                jni::objects::JValue::Int(marked_start),
                jni::objects::JValue::Int(marked_end),
            ],
        )
        .map_err(|error| {
            env.exception_describe();
            env.exception_clear();
            error.to_string()
        })?;
        Ok(())
    });
}

// ── JNI 入口（Java `RgpuiInputConnection` / `RgpuiInputActivity` 调） ─────────────
// 包名固定 `launcher.rgpui`（与应用 `applicationId` 无关），函数名按 JNI 规范拼接。
// 一律经 `run_jni`（异常转日志 + panic 截获），只入队即返回。

/// JNI 字符串转 Rust 字符串（空指针给空串）。
fn jstring_to_string(env: &mut jni::Env<'_>, raw: jni::sys::jstring) -> String {
    if raw.is_null() {
        return String::new();
    }
    // SAFETY: `raw` 已判非空，是 JNI 调用方传入的 `jstring` 局部引用；
    // `JObject::from_raw` 不接管所有权，借用期间 `env` 有效。
    let obj = unsafe { jni::objects::JObject::from_raw(env, raw as jni::sys::jobject) };
    super::bridge::get_string(env, &obj)
}

/// 提交确定文本。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_launcher_rgpui_RgpuiInputConnection_nativeCommitText(
    raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jobject,
    text: jni::sys::jstring,
) {
    super::bridge::run_jni(raw_env, |env| {
        let text = jstring_to_string(env, text);
        if !text.is_empty() {
            push_ime_op(ImeEvent::Commit(text));
        }
    });
}

/// 设置组合串（`new_cursor` 照 Android `setComposingText` 语义透传，core 侧换算）。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_launcher_rgpui_RgpuiInputConnection_nativeSetComposingText(
    raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jobject,
    text: jni::sys::jstring,
    new_cursor: jni::sys::jint,
) {
    super::bridge::run_jni(raw_env, |env| {
        let text = jstring_to_string(env, text);
        push_ime_op(ImeEvent::SetComposing {
            text,
            cursor: new_cursor,
        });
    });
}

/// 输入法移动光标/选区（UTF-16 偏移）。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_launcher_rgpui_RgpuiInputConnection_nativeSetSelection(
    raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jobject,
    start: jni::sys::jint,
    end: jni::sys::jint,
) {
    super::bridge::run_jni(raw_env, |_env| {
        let start = start.max(0) as usize;
        let end = end.max(0) as usize;
        let (start, end) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        push_ime_op(ImeEvent::SetSelection { start, end });
    });
}

/// 结束组合（确认当前组合串）。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_launcher_rgpui_RgpuiInputConnection_nativeFinishComposing(
    raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jobject,
) {
    super::bridge::run_jni(raw_env, |_env| {
        push_ime_op(ImeEvent::FinishComposing);
    });
}

/// 删除光标前后文本（Java 侧 UTF-16 计数，core 侧超界钳制）。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_launcher_rgpui_RgpuiInputConnection_nativeDeleteSurroundingText(
    raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jobject,
    before: jni::sys::jint,
    after: jni::sys::jint,
) {
    super::bridge::run_jni(raw_env, |_env| {
        push_ime_op(ImeEvent::DeleteSurrounding { before, after });
    });
}

/// 输入法按键（只处理退格/回车，其余走 NDK 按键通道不管）。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_launcher_rgpui_RgpuiInputConnection_nativeSendKeyEvent(
    raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jobject,
    key_code: jni::sys::jint,
    action: jni::sys::jint,
) {
    super::bridge::run_jni(raw_env, |_env| {
        if let Some(event) = super::keyboard::ime_event_for_key(key_code, action) {
            push_ime_op(event);
        }
    });
}

/// 编辑器动作（搜索/发送/完成等收键盘；未指定则提交换行）。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_launcher_rgpui_RgpuiInputConnection_nativePerformEditorAction(
    raw_env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jobject,
    action: jni::sys::jint,
) {
    super::bridge::run_jni(raw_env, |_env| {
        // `EditorInfo.IME_ACTION_UNSPECIFIED = 0`：提交换行；其余一律收键盘。
        if action == 0 {
            push_ime_op(ImeEvent::Commit("\n".to_string()));
        } else {
            super::bridge::hide_keyboard_android();
        }
    });
}

/// 取当前键盘类型的 `InputType` 整型（`RgpuiInputView.onCreateInputConnection` 用）。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_launcher_rgpui_RgpuiInputView_nativeGetInputType(
    _env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jobject,
) -> jni::sys::jint {
    // 纯读原子量，不碰 JNI 环境，直接返回。
    input_type_int()
}
