//! Linux dma-buf 导入（Vulkan HAL，S3③）。
//!
//! 只在 Vulkan 后端 + 单平面 + 已知格式时导入；不支持的情况返回可观测错误，
//! 调用方负责降级跳过（不 panic）。导入通过 `dup()` fd 完成，生产者保留原始 fd
//! 所有权（与 `DmaBufFrame` 约定一致）；实际像素内存零拷贝。

#![cfg(target_os = "linux")]

use std::os::fd::{FromRawFd, OwnedFd, RawFd};

use rgpui::{DmaBufFrame, SurfaceFormatKind};

/// 将单平面 dma-buf 导入为 wgpu 纹理（Vulkan 后端）。
///
/// 仅支持：
/// - Vulkan hal 设备可用；
/// - 单平面（`planes.len() == 1`）；
/// - 已声明且可映射的格式（当前：Rgba8/Bgra8）；
/// - 驱动已启用 `VK_EXT_external_memory_dma_buf` / `VK_EXT_image_drm_format_modifier` /
///   `VK_KHR_external_memory_fd`（wgpu-hal 在适配器支持时默认启用）。
///
/// 不支持时返回 `Err`，不 panic。
pub fn import_dmabuf_texture(
    device: &wgpu::Device,
    frame: &DmaBufFrame,
) -> Result<wgpu::Texture, String> {
    if frame.planes.len() != 1 {
        return Err(format!(
            "dmabuf 导入暂仅支持单平面，当前 planes={}",
            frame.planes.len()
        ));
    }
    let plane = frame
        .planes
        .first()
        .ok_or_else(|| "dmabuf 缺少 plane 描述".to_string())?;
    let format = map_format(frame.format_kind)?;
    let width = frame.size.width.0.max(0) as u32;
    let height = frame.size.height.0.max(0) as u32;
    if width == 0 || height == 0 {
        return Err("dmabuf 尺寸必须非零".to_string());
    }

    // 复制 fd：hal 导入成功时会消费传入的 OwnedFd，失败时会关闭它；
    // 生产者仍持有原始 fd（DmaBufFrame 契约）。
    let owned = dup_fd(frame.fd)?;

    // SAFETY: `owned` 是 `dup_fd` 复制出的独立 fd 所有权（hal 导入成功会接管、失败会关闭，
    // 不影响生产者持有的原 fd）；格式、尺寸已校验非零并与 `plane` 描述一致。
    let hal_texture =
        unsafe { import_vulkan_hal(device, owned, frame, plane, format, width, height)? };

    let wgpu_desc = wgpu::TextureDescriptor {
        label: Some("dmabuf-import"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2),
    };

    // SAFETY: hal_texture 是从同一 Vulkan device 导入的同格式/同尺寸图像，
    // 且 usage 与描述一致；wgpu 接管其生命周期。cleared=false：内容由 dmabuf 提供。
    let texture = unsafe {
        device.create_texture_from_hal::<wgpu::hal::api::Vulkan>(
            hal_texture,
            &wgpu_desc,
            wgpu::TextureUses::RESOURCE,
            false,
        )
    };
    Ok(texture)
}

fn map_format(kind: SurfaceFormatKind) -> Result<wgpu::TextureFormat, String> {
    match kind {
        SurfaceFormatKind::Rgba8 => Ok(wgpu::TextureFormat::Rgba8Unorm),
        SurfaceFormatKind::Bgra8 => Ok(wgpu::TextureFormat::Bgra8Unorm),
        SurfaceFormatKind::Nv12 | SurfaceFormatKind::P010 | SurfaceFormatKind::I420 => {
            Err("dmabuf YUV/多平面格式导入尚未接通；当前仅支持单平面 RGBA8/BGRA8".to_string())
        }
        SurfaceFormatKind::Unknown => {
            Err("dmabuf format_kind=Unknown，无法安全导入（请显式声明 format_kind）".to_string())
        }
    }
}

fn dup_fd(fd: RawFd) -> Result<OwnedFd, String> {
    // SAFETY: fd 由生产者保证在帧存活期有效；dup 不消费原 fd。
    let new_fd = unsafe { libc_dup(fd) };
    if new_fd < 0 {
        return Err(format!(
            "dup(dmabuf fd={fd}) 失败: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: dup 返回新拥有的 fd。
    Ok(unsafe { OwnedFd::from_raw_fd(new_fd) })
}

unsafe extern "C" {
    fn dup(fd: std::ffi::c_int) -> std::ffi::c_int;
}

unsafe fn libc_dup(fd: RawFd) -> RawFd {
    // SAFETY: 调用方保证 `fd` 是有效且仍打开的 fd；`dup` 不消费原 fd，成功返回新 fd。
    unsafe { dup(fd) }
}

unsafe fn import_vulkan_hal(
    device: &wgpu::Device,
    owned_fd: OwnedFd,
    frame: &DmaBufFrame,
    plane: &rgpui::DmaBufPlane,
    format: wgpu::TextureFormat,
    width: u32,
    height: u32,
) -> Result<wgpu::hal::vulkan::Texture, String> {
    // SAFETY: 调用方已确认在 Linux；我们只在 Vulkan 后端时使用返回值。
    let hal: Option<_> = unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() };
    let Some(hal) = hal else {
        // fd 必须被关闭：未交给 hal，显式 drop。
        drop(owned_fd);
        return Err("当前 wgpu 设备不是 Vulkan 后端，无法导入 dma-buf".to_string());
    };

    let hal_desc = wgpu::hal::TextureDescriptor {
        label: Some("dmabuf-import"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUses::RESOURCE,
        memory_flags: wgpu::hal::MemoryFlags::empty(),
        view_formats: vec![],
        texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2),
    };

    // SAFETY: fd 为 dup 得到的有效 dma-buf fd；drm_modifier/stride/offset 来自生产者元数据。
    // 成功时 Vulkan 接管 fd；失败时 hal 会关闭 fd。
    let hal_texture = unsafe {
        (*hal).texture_from_dmabuf_fd(
            owned_fd,
            &hal_desc,
            frame.modifier,
            plane.stride as u64,
            plane.offset as u64,
        )
    }
    .map_err(|e| format!("Vulkan dma-buf 导入失败: {e:?}"))?;

    Ok(hal_texture)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_format_accepts_single_plane_rgba_bgra() {
        assert_eq!(
            map_format(SurfaceFormatKind::Rgba8).ok(),
            Some(wgpu::TextureFormat::Rgba8Unorm)
        );
        assert_eq!(
            map_format(SurfaceFormatKind::Bgra8).ok(),
            Some(wgpu::TextureFormat::Bgra8Unorm)
        );
    }

    #[test]
    fn map_format_rejects_yuv_and_unknown() {
        assert!(map_format(SurfaceFormatKind::Nv12).is_err());
        assert!(map_format(SurfaceFormatKind::P010).is_err());
        assert!(map_format(SurfaceFormatKind::I420).is_err());
        assert!(map_format(SurfaceFormatKind::Unknown).is_err());
    }

    #[test]
    fn dup_fd_rejects_invalid_fd() {
        let err = dup_fd(9999);
        assert!(err.is_err());
    }
}
