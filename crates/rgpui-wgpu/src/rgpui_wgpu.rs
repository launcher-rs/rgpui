/// 文本系统实现，基于 cosmic-text 库
mod cosmic_text_system;
/// Linux dma-buf 导入（Vulkan HAL）。
#[cfg(target_os = "linux")]
pub mod dmabuf_import;
/// GPU 测试辅助（可观测跳过 / lavapipe）。
#[cfg(all(not(target_family = "wasm"), feature = "test-support"))]
pub mod gpu_test_support;
/// paint 阶段借给外部渲染器的 wgpu 设备句柄。
mod render_device;
/// 共享 wgpu GPU 上下文（跨 crate 复用）
#[cfg(not(target_family = "wasm"))]
pub mod shared_context;
/// 同设备 wgpu surface 生产者（S2/S3 快路径）。
#[cfg(target_os = "linux")]
mod surface_producer;
/// wgpu 纹理图集管理
mod wgpu_atlas;
/// wgpu GPU 上下文封装
mod wgpu_context;
/// 无头（离屏）渲染器，供视觉测试与基准测试使用
#[cfg(all(not(target_family = "wasm"), feature = "test-support"))]
mod wgpu_headless;
/// wgpu 渲染器实现
mod wgpu_renderer;
pub use cosmic_text_system::*;
pub use render_device::WgpuRenderDevice;
#[cfg(target_os = "linux")]
pub use surface_producer::{BorrowedWgpuTextureProducer, wgpu_surface_frame};
pub use wgpu;
pub use wgpu_atlas::*;
pub use wgpu_context::*;
#[cfg(all(not(target_family = "wasm"), feature = "test-support"))]
pub use wgpu_headless::WgpuHeadlessRenderer;
pub use wgpu_renderer::{GpuContext, WgpuRenderer, WgpuSurfaceConfig};
