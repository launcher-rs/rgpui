//! paint 阶段借给外部渲染器的 wgpu 设备句柄（Linux / wgpu 后端）。
//!
//! 核心 crate 的 [`rgpui::Window::with_render_device`] 只传 `&mut dyn Any`，
//! 具体类型由平台 crate 定义并导出。外部渲染器 downcast 到 [`WgpuRenderDevice`]
//! 后即可复用窗口自己的设备创建纹理，免去跨设备拷贝（TODO S2）。

use std::sync::Arc;

/// 从窗口借出的 wgpu 设备与队列。
///
/// 两者都是 `Arc` 克隆，窗口关闭后只要调用方还持有句柄，底层 GPU 资源就仍然有效。
/// 命令提交由调用方在自己的线程/时序上保证与窗口渲染不冲突；即时命令与 present
/// 都走同一队列，wgpu 内部负责同步。
#[derive(Clone)]
pub struct WgpuRenderDevice {
    /// 借出的 wgpu 设备，可用于创建纹理 / 视图 / 绑定组等资源。
    pub device: Arc<wgpu::Device>,
    /// 借出的队列，用于提交纹理写入或渲染命令。
    pub queue: Arc<wgpu::Queue>,
}
