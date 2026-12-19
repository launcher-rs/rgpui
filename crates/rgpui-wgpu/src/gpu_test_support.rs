//! GPU 测试辅助（wgpu / Linux lavapipe / 软件适配器）。
//!
//! 供 `rgpui-wgpu` 与 Linux 侧 GPU 相关测试复用：
//! 1. [`headless_renderer_or_skip`]：建不出可回读的离屏渲染器时**可观测跳过**；
//! 2. 不 silent return —— 跳过必须打印 `[gpu-test] SKIP ...`，避免假绿。

use crate::WgpuHeadlessRenderer;
use rgpui::{DevicePixels, Size};

/// 在 stderr 打印可观测的跳过原因。
pub fn report_skip(test_name: &str, reason: &str) {
    eprintln!("[gpu-test] SKIP {test_name}: {reason}");
}

/// 尝试创建离屏渲染器；失败时返回 `None` 并打印可观测跳过原因。
///
/// 失败通常意味着没有可用 Vulkan/GL 驱动，或只有 lavapipe 但离屏回读探测未通过。
pub fn headless_renderer_or_skip(
    test_name: &str,
    width: i32,
    height: i32,
) -> Option<WgpuHeadlessRenderer> {
    let size = Size {
        width: DevicePixels(width),
        height: DevicePixels(height),
    };
    match WgpuHeadlessRenderer::new(size) {
        Ok(renderer) => Some(renderer),
        Err(error) => {
            report_skip(test_name, &format!("无可用离屏 GPU 渲染器: {error:#}"));
            None
        }
    }
}
