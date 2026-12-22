//! 窗口 GPU 上下文：探测并借用窗口渲染设备，创建离屏纹理，再经 `surface()` 贴回窗口。
//!
//! 这是 `rgpui-render` 面向自定义 GPU 渲染的最小抽象层——后续的 RTT 后处理、精灵批渲染、
//! GPU 粒子都会复用它「借设备 → 建纹理 → 上传/渲染 → 呈现」这条链路。
//!
//! # 支持的后端
//!
//! | 平台 | 后端 | 借出的设备类型 | 离屏纹理 |
//! |------|------|----------------|----------|
//! | Windows | D3D11 | `rgpui_windows::WindowsRenderDevice` | 同设备 `B8G8R8A8` 本地纹理（C18 快路径，`new_local_texture`） |
//! | Linux / Android | wgpu | `rgpui_wgpu::WgpuRenderDevice` | 同设备 `Rgba8Unorm` 纹理（`SurfaceSource::WgpuTexture`） |
//! | macOS / iOS / Web / TUI | 无 | — | [`GpuContext::from_window`] 返回 `None`，调用方降级 |
//!
//! 各后端差异被封装在本模块内，调用方只看到统一的 [`GpuContext`] 与 [`GpuTexture`]；
//! 不认识或被停用的后端一律安全返回 `None` / 错误，不 panic。
//!
//! # 使用约束
//!
//! - **只能在绘制阶段使用**：`Window::with_render_device`、`paint_surface` 与
//!   [`GpuTexture::paint`] 都只能作为元素 `Element::paint` 的一部分调用；
//!   在 `render` / 事件回调里调用会触发调试断言或借不到设备。
//! - **只在窗口 UI 线程使用**：借出的设备句柄（D3D11 即时上下文 / wgpu 队列）不属于
//!   线程安全类型，`GpuContext` / `GpuTexture` 不应跨线程发送。
//! - **像素布局**：[`GpuContext::upload_rgba`] 接受紧凑排列的 RGBA8
//!   （长度恰为 `width * height * 4`）。Windows 后端内部转换为 BGRA8 上传到 DXGI
//!   `B8G8R8A8_UNORM` 纹理；wgpu 后端直接写入 `Rgba8Unorm` 纹理。
//! - **纹理生命周期**：[`GpuTexture::paint`] 自动把纹理存活期登记到
//!   [`Window::release_surface_after_present`] 的呈现后队列，纹理在本帧 GPU 采样完成后
//!   才会释放；若手工使用 [`GpuTexture::surface_source`] 配 `surface()`，调用方必须
//!   自行保证纹理活到下一帧呈现完成（例如保存在视图状态或 `Surface::with_release` 中）。
//!
//! # 示例（元素绘制阶段）
//!
//! ```text
//! use rgpui::prelude::*;
//! use rgpui_render::gpu::GpuContext;
//!
//! fn paint_offscreen(window: &mut Window, bounds: Bounds<Pixels>) {
//!     let Some(gpu) = GpuContext::from_window(window) else {
//!         return; // 当前后端不支持（macOS / Web / TUI）或设备忙：降级显示占位图
//!     };
//!     let texture = gpu.create_texture(320, 240).expect("创建离屏纹理");
//!     gpu.upload_rgba(&texture, &pixels_rgba).expect("上传 RGBA8 像素");
//!     texture.paint(window, bounds); // 经 surface() 贴回窗口，自动保活到呈现完成
//! }
//! ```

pub(crate) mod backend;

use std::any::Any;
use std::sync::Arc;

use anyhow::Result;
use rgpui::{Bounds, DevicePixels, Pixels, Size, SurfaceSource, Window};

use backend as imp;

/// 借出的窗口 GPU 上下文。
///
/// 通过 [`GpuContext::from_window`] 在绘制阶段从窗口探测并借用当前渲染设备（保存的是
/// 设备句柄的引用计数克隆，回调结束后仍然有效），用它创建同设备的离屏纹理并上传像素。
/// 当前不支持的平台（macOS / iOS / Web / TUI）上类型仍然存在，但无法构造。
#[derive(Clone)]
pub struct GpuContext {
    inner: imp::Context,
}

impl GpuContext {
    /// 从当前窗口借出渲染设备并构造上下文。
    ///
    /// 只能在元素的绘制阶段（`Element::paint`）调用，与
    /// `Window::with_render_device` 的调用时机约束一致。以下情况返回 `None`，调用方
    /// 应降级（占位图 / CPU 路径 / 静态呈现），不要 panic：
    /// - 当前平台没有可借出的渲染设备（macOS / iOS / Web / TUI / 无头测试窗口）；
    /// - 设备当前正被占用（设备忙）；
    /// - 借出的句柄类型不是本库认识的后端句柄。
    pub fn from_window(window: &mut Window) -> Option<Self> {
        let mut context = None;
        let result = window.with_render_device(&mut |device| {
            context = Self::from_render_device(device);
        });
        match result {
            Ok(()) => context,
            Err(_) => None,
        }
    }

    /// 从类型擦除的渲染设备句柄构造上下文。
    ///
    /// 可在 `Window::with_render_device` 的回调内直接调用；认识的类型会被克隆成自持
    /// 句柄（Windows 克隆 COM 引用、wgpu 克隆 `Arc`），不认识的类型返回 `None`。
    pub fn from_render_device(device: &mut dyn Any) -> Option<Self> {
        imp::Context::from_render_device(device).map(|inner| Self { inner })
    }

    /// 当前上下文使用的后端名称（`"d3d11"` 或 `"wgpu"`），用于诊断与日志。
    pub fn backend_name(&self) -> &'static str {
        self.inner.backend_name()
    }

    /// 在当前借出的设备上创建一张离屏纹理（物理像素尺寸，需非零）。
    ///
    /// 纹理与窗口渲染器同设备：Windows 返回可直接走 local 快路径采样的 D3D11 纹理，
    /// Linux / Android 返回 wgpu `Rgba8Unorm` 纹理；初始内容未定义，需通过
    /// [`Self::upload_rgba`] 写入后再呈现。
    pub fn create_texture(&self, width: u32, height: u32) -> Result<GpuTexture> {
        let inner = self.inner.create_texture(width, height)?;
        Ok(GpuTexture {
            inner: Arc::new(inner),
            size: Size {
                width: DevicePixels(width as i32),
                height: DevicePixels(height as i32),
            },
        })
    }

    /// 把紧凑排列的 RGBA8 像素上传到纹理（`pixels.len()` 必须恰为 `width * height * 4`）。
    ///
    /// Windows 后端内部把每行 RGBA 转为 BGRA 写入 DXGI `B8G8R8A8_UNORM` 纹理；
    /// wgpu 后端直接写入 `Rgba8Unorm` 纹理。上传命令与后续呈现使用同一设备/队列，
    /// 先上传再 [`GpuTexture::paint`] 时本帧即可看到新像素。
    pub fn upload_rgba(&self, texture: &GpuTexture, pixels: &[u8]) -> Result<()> {
        let expected = (texture.size.width.0 as usize)
            .checked_mul(texture.size.height.0 as usize)
            .and_then(|count| count.checked_mul(4))
            .ok_or_else(|| anyhow::anyhow!("纹理尺寸过大，像素数量溢出"))?;
        if pixels.len() != expected {
            anyhow::bail!(
                "RGBA 像素长度不符：期望 {expected}（{}×{}×4），实际 {}",
                texture.size.width.0,
                texture.size.height.0,
                pixels.len()
            );
        }
        self.inner.upload_rgba(&texture.inner, pixels)
    }
}

/// 由 [`GpuContext::create_texture`] 创建的离屏 GPU 纹理。
///
/// 内部持有纹理句柄的 `Arc`，克隆仅增加引用；纹理可以跨帧保存并反复上传、呈现，
/// 也可以在设备更换后重新创建（旧纹理仍可正常释放，不会 panic）。
#[derive(Clone)]
pub struct GpuTexture {
    inner: Arc<imp::Texture>,
    size: Size<DevicePixels>,
}

impl GpuTexture {
    /// 纹理的宽高（物理像素）。
    pub fn size(&self) -> Size<DevicePixels> {
        self.size
    }

    /// 纹理宽度（物理像素）。
    pub fn width(&self) -> u32 {
        self.size.width.0.max(0) as u32
    }

    /// 纹理高度（物理像素）。
    pub fn height(&self) -> u32 {
        self.size.height.0.max(0) as u32
    }

    /// 生成可交给 `Window::paint_surface` / `surface()` 的帧描述（同设备纹理）。
    ///
    /// 帧内句柄只借用纹理底层对象，**纹理必须存活到本帧呈现完成**；推荐直接用
    /// [`Self::paint`]，它已通过 `release_surface_after_present` 自动保活。
    pub fn surface_source(&self) -> SurfaceSource {
        self.inner.surface_source(self.size)
    }

    /// 在本帧把纹理按 `bounds` 贴到窗口（元素绘制阶段调用）。
    ///
    /// 等价于「登记纹理存活到呈现完成 → `Window::paint_surface`」：即使调用方随后
    /// 丢弃本 `GpuTexture`，底层纹理也会保留到 GPU 采样完成后再释放。
    pub fn paint(&self, window: &mut Window, bounds: Bounds<Pixels>) {
        let keepalive = self.clone();
        window.release_surface_after_present(move || drop(keepalive));
        window.paint_surface(bounds, self.surface_source());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 不认识的句柄类型必须安全返回 `None`，不能 panic。
    #[test]
    fn unknown_device_handle_is_rejected() {
        let mut value = 42u32;
        let erased: &mut dyn Any = &mut value;
        assert!(GpuContext::from_render_device(erased).is_none());
    }
}
