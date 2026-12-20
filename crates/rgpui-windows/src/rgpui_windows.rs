#![cfg(target_os = "windows")]

//! Windows 平台特定的 RGPUI 实现
//!
//! 本模块提供了 RGPUI 在 Windows 操作系统上的完整平台支持，包括：
//! - 使用 DirectX 11 进行 GPU 加速渲染
//! - 使用 DirectWrite 进行高质量文本渲染
//! - 使用 DirectComposition 进行窗口合成
//! - 使用 Win32 API 处理窗口管理和输入事件

mod auto_launch;
mod clipboard;
mod destination_list;
mod direct_manipulation;
mod direct_write;
mod directx_atlas;
mod directx_devices;
mod directx_renderer;
mod dispatcher;
mod display;
mod events;
mod fast;
mod focused_window;
mod global_hotkey;
#[cfg(all(test, feature = "gpu-tests"))]
mod gpu_test_support;
mod keyboard;
mod native_menu;
mod notifications;
mod platform;
mod power;
mod render_device;
mod shared_texture_producer;
mod system_info;
mod system_settings;
mod tray;
mod util;
mod vsync;
mod window;
mod wrapper;

pub(crate) use auto_launch::*;
pub(crate) use clipboard::*;
pub(crate) use destination_list::*;
pub(crate) use direct_write::*;
pub(crate) use directx_atlas::*;
pub(crate) use directx_devices::*;
pub(crate) use directx_renderer::*;
pub(crate) use dispatcher::*;
pub(crate) use display::*;
pub(crate) use events::*;
pub(crate) use focused_window::*;
pub(crate) use global_hotkey::*;
pub(crate) use keyboard::*;
pub(crate) use notifications::*;
pub(crate) use platform::*;
pub(crate) use power::*;
pub(crate) use system_info::*;
pub(crate) use system_settings::*;
pub(crate) use tray::*;
pub(crate) use util::*;
pub(crate) use vsync::*;
pub(crate) use window::*;
pub(crate) use wrapper::*;

/// Windows 平台实现，实现了 RGPUI 的 `Platform` trait
pub use platform::WindowsPlatform;

/// paint 阶段从窗口借出的 D3D11 设备句柄（见 TODO S2）。
/// 用 `downcast_mut::<WindowsRenderDevice>()` 从 `Window::with_render_device` 的回调里取得。
pub use render_device::WindowsRenderDevice;

/// 真实视频纹理生产者：把 DXGI 共享纹理交给 `SurfaceProducer` seam（见 TODO S3）。
pub use shared_texture_producer::SharedTextureVideoProducer;

/// 借用 paint 期窗口设备的生产者：用同设备 local 纹理走 C18 快路径（见 TODO S2）。
pub use shared_texture_producer::BorrowedTextureVideoProducer;

/// 枚举本机 DXGI 适配器摘要，供外部解码 crate 在建窗前按身份/厂商选卡（见 TODO S5）。
pub use directx_devices::enumerate_gpus;

pub(crate) use windows::Win32::Foundation::HWND;
