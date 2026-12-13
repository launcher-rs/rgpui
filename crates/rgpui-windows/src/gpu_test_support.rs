//! Windows GPU 测试公共设施（见 TODO S10）。
//!
//! 本 crate 里有若干依赖 WARP 软件 D3D11 设备的单测。它们过去各自复制一份
//! 设备创建代码，且建不出 WARP 时静默 `return` —— 测试报告显示 pass，实际
//! 什么都没验证，正是收据口径里「skipped 不得冒充 verified」要防的情况。
//! 这里统一两件事：
//!
//! 1. [`warp_device`]：复用生产侧的 `create_warp_device`，作为测试侧唯一探测入口；
//! 2. [`report_skip`] / [`skip_if_no_gpu`] / [`warp_device_or_skip`]：让跳过可观测。

use crate::shared_texture_producer::create_warp_device;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11DeviceContext};

/// 探测 WARP 软件设备是否可用，返回设备与即时上下文；不可用则返回 `None`。
///
/// WARP 是 Windows 自带的软件实现，不依赖物理 GPU，CI runner 上也能建出；
/// 只有在极少数连软件适配器都不可用的环境才返回 `None`。设备创建本身委托给
/// 生产函数 `create_warp_device`，避免测试与生产各留一份 D3D11 调用。
pub(crate) fn warp_device() -> Option<(ID3D11Device, ID3D11DeviceContext)> {
    create_warp_device().ok()
}

/// 打印带测试名的 SKIP 理由。以固定 `[gpu-test]` 前缀输出，
/// `cargo test -- --nocapture` 或 CI 日志里能一眼看出哪些测试被跳过。
pub(crate) fn report_skip(test_name: &str, reason: &str) {
    eprintln!("[gpu-test] SKIP {test_name}: {reason}");
}

/// 探测 WARP 是否可用；不可用时打印 SKIP 理由并返回 `true`（调用方应 return）。
///
/// 给「通过别的构造器（如 `SharedTextureVideoProducer::new`）间接用设备」的测试用：
/// 这些测试不需要拿到设备句柄，只需在跳过时留下可观测的理由。
pub(crate) fn skip_if_no_gpu(test_name: &str) -> bool {
    if warp_device().is_none() {
        report_skip(test_name, "本机无法创建 WARP 软件 D3D11 设备");
        true
    } else {
        false
    }
}

/// 需要直接用 WARP 设备句柄的测试用：建不出设备时打印带测试名的 SKIP 理由，
/// 返回 `None` 让调用方用 `let-else` 自行 return（避免在宏里绑定变量触发宏卫生问题）。
pub(crate) fn warp_device_or_skip(test_name: &str) -> Option<(ID3D11Device, ID3D11DeviceContext)> {
    match warp_device() {
        Some(pair) => Some(pair),
        None => {
            report_skip(test_name, "本机无法创建 WARP 软件 D3D11 设备");
            None
        }
    }
}
