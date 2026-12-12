//! paint 阶段借给外部渲染器的 Windows D3D11 设备句柄。
//!
//! 核心 crate 的 [`rgpui::Window::with_render_device`] 只传 `&mut dyn Any`，
//! 具体类型由平台 crate 定义并导出。外部渲染器 downcast 到 [`WindowsRenderDevice`]
//! 后即可复用窗口自己的设备创建纹理，免去共享纹理句柄的跨设备拷贝（TODO S2）。

use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11DeviceContext};

/// 从窗口借出的 D3D11 设备与即时上下文。
///
/// 两个 COM 接口都是引用计数 clone，句柄持有者决定生命周期；即使窗口已关闭，
/// 只要还持有本句柄，底层 COM 对象就仍然有效。即时上下文不是线程安全的，
/// 只能在窗口所属的 UI 线程、且绘制阶段内使用。
pub struct WindowsRenderDevice {
    /// 借出的 D3D11 设备，可用于 `CreateTexture2D` 等资源创建。
    pub device: ID3D11Device,
    /// 借出的即时上下文，用于复制 / 渲染到自有纹理。
    pub device_context: ID3D11DeviceContext,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::any::Any;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
        D3D11_USAGE_DEFAULT, D3D11CreateDevice,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

    fn warp_device() -> Option<(ID3D11Device, ID3D11DeviceContext)> {
        let mut device = None;
        let mut context = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .ok()?;
        Some((device?, context?))
    }

    /// core 只传 `&mut dyn Any`，平台句柄必须能被 downcast 回具体类型并真正可用。
    /// 强反证：在借出的设备上建纹理成功——若句柄里的 device 是空壳就过不了。
    #[test]
    fn borrowed_handle_downcasts_and_device_is_usable() {
        let Some((device, context)) = warp_device() else {
            return;
        };
        let mut handle = WindowsRenderDevice {
            device,
            device_context: context,
        };

        let mut used = false;
        let erased: &mut dyn Any = &mut handle;
        if let Some(borrowed) = erased.downcast_mut::<WindowsRenderDevice>() {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: 4,
                Height: 4,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                // D3D11 要求 Count=1；Default 给 0 会让 CreateTexture2D 失败。
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: Default::default(),
                CPUAccessFlags: Default::default(),
                MiscFlags: Default::default(),
            };
            let mut texture = None;
            let hr = unsafe {
                borrowed
                    .device
                    .CreateTexture2D(&desc, None, Some(&mut texture))
            };
            assert!(hr.is_ok(), "借出的设备应能创建纹理");
            assert!(texture.is_some(), "纹理不为空");
            used = true;
        }
        assert!(used, "句柄应能 downcast 回 WindowsRenderDevice");
    }

    /// 类型不匹配时 downcast 返回 None，不 panic——调用方据此安全降级。
    #[test]
    fn wrong_type_downcast_returns_none() {
        let mut value = 42u32;
        let erased: &mut dyn Any = &mut value;
        assert!(erased.downcast_mut::<WindowsRenderDevice>().is_none());
    }
}
