//! Android 热更新的 ASLR 锚点哨兵。
//!
//! # 为什么需要
//!
//! `subsecond::aslr_reference()` 在 unix（含 Android）上只做一件事：
//! `dlsym(RTLD_DEFAULT, "main")`——拿 `main` 符号的运行时绝对地址当基准，
//! 补丁里的 jump table 再用 `运行时地址 - 编译期地址` 算 ASLR 偏移。
//!
//! Android 应用是 cdylib，由 Java `System.loadLibrary` 以 **RTLD_LOCAL** 加载，
//! 且入口是 `android_main` 而不是 `main`。两个原因叠加：
//!
//! 1. so 里没有 `main` 符号 → `dlsym` 返回 null → 锚点 0；
//! 2. 即便有，RTLD_LOCAL 的符号不在 `RTLD_DEFAULT` 作用域里，`dlsym` 仍找不到。
//!
//! 锚点为 0 时 devserver 会拒发补丁（`ClientInfo::ready()` 要求 > 0），补丁链路从根上断掉。
//!
//! # 解法
//!
//! 两步，缺一不可：
//!
//! 1. 导出一个 C ABI 的 `main` 函数当**哨兵**（见 [`main`]）。它永远不会被调用，
//!    语义上等价于 Windows 胖构建的 `/EXPORT:main`——只要地址，不要行为。
//!    补丁 .so 同样由本 crate 编译，链接器也会导出同名符号供 `lib.get(b"main")` 取新基址。
//! 2. 在 `hot_reload::connect()` **之前**调用 [`ensure_aslr_anchor`]：用 `dladdr` 拿到
//!    自身 so 路径，再 `dlopen(RTLD_NOW | RTLD_GLOBAL)` 把符号表注入全局作用域。
//!    顺序关键——`dioxus_devtools::connect_at` 构造握手 URL 时会首次调用
//!    `aslr_reference()` 并缓存 `MAIN_PTR`，之后再提升作用域就晚了。
//!
//! 这两个动作都只在 Android 真机有意义；桌面 Windows 由 shim 的 `/EXPORT:main` 提供哨兵，
//! Linux/macOS 的 exe 本来就有 `main`。

/// `subsecond::aslr_reference()` 在 Android 上要找的哨兵符号。
///
/// **不要调用它**：它只是一个地址锚点，函数体是空的。名字和 C ABI 都是刻意的——
/// `dlsym(RTLD_DEFAULT, "main")` 与补丁侧的 `lib.get::<*const ()>(b"main")` 都按这个名字取。
///
/// 对应 Windows 胖构建的 `/EXPORT:main`（见 `crates/rgpui-cli/src/dev/shim.rs`）。
/// 不放在应用 crate 的 `main.rs` 里，是因为 bin target 的 `fn main` 在 Android 上只是
/// cargo check 占位；哨兵必须编进 cdylib 才会被 `System.loadLibrary` 加载。
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "C" fn main() -> i32 {
    0
}

/// 把当前 so 的符号表提升进全局作用域，返回 `dlsym(RTLD_DEFAULT, "main")` 的地址。
///
/// 必须在 `rgpui::hot_reload::connect()` 之前调用一次。返回 0 表示失败，
/// 此时 up 层应打日志提示锚点不可用（补丁会被 devserver 拒绝，不会panic）。
///
/// # 实现要点
///
/// - `dladdr` 拿自身路径：传入本模块函数的地址即可，linker 会回填 `dli_fname`。
/// - `dlopen(RTLD_NOW | RTLD_GLOBAL)` 重新加载同一个 so：bionic 对已加载路径返回同一个
///   handle，但会把它加入全局符号作用域——这正是 `RTLD_DEFAULT` 搜索的范围。
/// - **不** `dlclose`：句柄要活到进程结束，早期 close 会让全局作用域里的符号失效。
#[cfg(target_os = "android")]
pub fn ensure_aslr_anchor() -> usize {
    use std::ffi::{CStr, c_char, c_void};

    // SAFETY: 均为 libc FFI：传入的函数指针与 C 字符串有效，`Dl_info` 由 `dladdr` 填充后读取，
    // `dlerror` 返回的指针在下一次调用前有效；不调用 `dlclose` 使句柄常驻进程。
    unsafe {
        // dladdr 的 info 结构是 libc::Dl_info；dli_fname 是指向 so 路径的 C 字符串。
        let mut info: libc::Dl_info = std::mem::zeroed();
        let probe = ensure_aslr_anchor as *const c_void;
        if libc::dladdr(probe, &mut info) == 0 || info.dli_fname.is_null() {
            log::error!("[rgpui-hot] dladdr 拿不到自身 so 路径，ASLR 锚点不可用");
            return 0;
        }
        let path: &CStr = CStr::from_ptr(info.dli_fname as *const c_char);
        let handle = libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL);
        if handle.is_null() {
            let err = libc::dlerror();
            let msg = if err.is_null() {
                "未知错误".to_string()
            } else {
                CStr::from_ptr(err as *const c_char)
                    .to_string_lossy()
                    .into_owned()
            };
            log::error!(
                "[rgpui-hot] dlopen(RTLD_GLOBAL) {} 失败：{msg}，ASLR 锚点不可用",
                path.to_string_lossy()
            );
            return 0;
        }
        // 故意不 dlclose(handle)：保持 so 在全局作用域常驻，与进程同生命周期。
        let anchor = libc::dlsym(libc::RTLD_DEFAULT, c"main".as_ptr()) as usize;
        if anchor == 0 {
            log::error!(
                "[rgpui-hot] dlsym(RTLD_DEFAULT, \"main\") 返回 0：so 未导出 main 哨兵或未进全局作用域"
            );
        } else {
            log::info!("[rgpui-hot] ASLR 锚点就绪：0x{anchor:x}");
        }
        anchor
    }
}

/// 非 Android 目标（主机单测 / 桌面预览）的空实现。
#[cfg(not(target_os = "android"))]
pub fn ensure_aslr_anchor() -> usize {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_android_anchor_is_zero() {
        // 主机上空实现，便于 CI 验证这条路径始终存在且不 panic。
        assert_eq!(ensure_aslr_anchor(), 0);
    }
}
