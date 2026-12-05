//! 可热更新的「视图数据」模块。
//!
//! 编辑本文件并保存，运行中的 `hot_reload` 窗口会重新编译这个小动态库、
//! 原子替换模块，并保持宿主侧的计数器不变。重点观察两处：
//!
//! 1. [`build_frame`] 改标题、提示、强调色 —— 界面外观立即变化；
//! 2. [`reduce`] 把步长从 1 改成 2（或别的算法）—— 行为立即变化，
//!    而计数器本身的数值不会归零。
//!
//! 约束：本 crate 只依赖 `hot_reload_abi`，绝不依赖 `rgpui`。跨 ABI 的
//! 只有固定大小的 POD 帧和整数，这样重建只需编译几行 Rust，而不是把
//! 整个 UI 框架重新链接一遍。

use std::panic::{AssertUnwindSafe, catch_unwind};

use hot_reload_abi::{HOT_ABI_VERSION, HOT_ERR_NULL, HOT_ERR_PANIC, HOT_OK, HOT_SCHEMA, HotFrame};

/// 宿主用它确认动态库实现了预期的 ABI。
#[unsafe(no_mangle)]
pub extern "C" fn rgpui_hot_abi_version() -> u32 {
    HOT_ABI_VERSION
}

/// 宿主用它确认帧结构语义一致。
#[unsafe(no_mangle)]
pub extern "C" fn rgpui_hot_schema() -> u32 {
    HOT_SCHEMA
}

/// 填充一帧界面描述。这里只做数据计算，不构造任何 GPUI 元素。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rgpui_hot_build(out: *mut HotFrame) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if out.is_null() {
            return HOT_ERR_NULL;
        }
        // SAFETY: 宿主保证 `out` 指向一个可写的、对齐的 `HotFrame`。
        // 本函数只会整体赋值，不读取未初始化内容。
        unsafe { *out = build_frame() }
        HOT_OK
    }))
    .unwrap_or(HOT_ERR_PANIC)
}

/// 点击动作：把当前计数变换成新计数。改这个函数即可验证「行为」热更新。
#[unsafe(no_mangle)]
pub extern "C" fn rgpui_hot_reduce(state: i32, action: u32) -> i32 {
    catch_unwind(AssertUnwindSafe(|| reduce(state, action))).unwrap_or(state)
}

fn build_frame() -> HotFrame {
    let mut frame = HotFrame::EMPTY;
    frame.abi = HOT_ABI_VERSION;
    frame.schema = HOT_SCHEMA;
    frame.generation = 2;
    frame.accent = 0x2F6FEB;
    frame.step = 1;
    frame.set_title("计数器 +1（热更新）");
    frame.set_hint("改本文件的 generation / 颜色 / 标题，保存后窗口直接刷新");
    frame
}

fn reduce(state: i32, action: u32) -> i32 {
    if action == 1 { state + 1 } else { state }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_carries_valid_abi() {
        let frame = build_frame();
        assert_eq!(frame.abi, HOT_ABI_VERSION);
        assert_eq!(frame.schema, HOT_SCHEMA);
        assert!(frame.title_len > 0);
        assert!(std::str::from_utf8(&frame.title[..frame.title_len as usize]).is_ok());
        assert!(std::str::from_utf8(&frame.hint[..frame.hint_len as usize]).is_ok());
    }

    #[test]
    fn reduce_only_handles_known_action() {
        assert_eq!(reduce(41, 1), 42);
        assert_eq!(reduce(41, 0), 41);
    }

    #[test]
    fn exported_build_rejects_null() {
        assert_eq!(
            unsafe { rgpui_hot_build(std::ptr::null_mut()) },
            HOT_ERR_NULL
        );
    }

    #[test]
    fn exported_build_fills_frame() {
        let mut frame = HotFrame::EMPTY;
        let code = unsafe { rgpui_hot_build(&mut frame) };
        assert_eq!(code, HOT_OK);
        assert_eq!(frame.abi, HOT_ABI_VERSION);
    }
}
