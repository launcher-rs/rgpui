//! 平台后端实现：Windows D3D11 与 Linux / Android / Web(wgpu) 后端，其它平台为不可构造的空后端。

#[cfg(target_os = "windows")]
mod platform {
    use std::any::Any;

    use anyhow::{Context as _, Result, bail};
    use rgpui::{DevicePixels, SharedTextureFrame, Size, SurfaceSource};
    use rgpui_windows::WindowsRenderDevice;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_WRITE, D3D11_MAP_WRITE,
        D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
        ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM};
    use windows::core::Interface as _;

    /// D3D11 同设备纹理格式：与渲染目标一致，采样器直接解释为 BGRA。
    const FORMAT: DXGI_FORMAT = DXGI_FORMAT_B8G8R8A8_UNORM;

    /// 借出的 D3D11 设备与即时上下文（COM 引用克隆，自持有效）。
    #[derive(Clone)]
    pub(crate) struct Context {
        device: ID3D11Device,
        device_context: ID3D11DeviceContext,
    }

    /// 同设备 D3D11 纹理 + CPU 可写 staging。
    pub(crate) struct Texture {
        texture: ID3D11Texture2D,
        staging: ID3D11Texture2D,
        pub(super) width: u32,
        pub(super) height: u32,
    }

    impl Context {
        /// 从类型擦除句柄里识别 `WindowsRenderDevice` 并克隆 COM 引用。
        pub(crate) fn from_render_device(device: &mut dyn Any) -> Option<Self> {
            let handle = device.downcast_ref::<WindowsRenderDevice>()?;
            Some(Self {
                device: handle.device.clone(),
                device_context: handle.device_context.clone(),
            })
        }

        pub(crate) fn backend_name(&self) -> &'static str {
            "d3d11"
        }

        /// 在借出的设备上创建同设备采样纹理和对应的 staging 上传缓冲。
        pub(crate) fn create_texture(&self, width: u32, height: u32) -> Result<Texture> {
            if width == 0 || height == 0 {
                bail!("GPU 纹理尺寸必须非零：{width}x{height}");
            }
            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: FORMAT,
                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut texture = None;
            unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut texture)) }
                .context("创建 GPU 纹理失败")?;
            let texture: ID3D11Texture2D = texture.context("GPU 纹理为空")?;

            let staging_desc = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..desc
            };
            let mut staging = None;
            unsafe {
                self.device
                    .CreateTexture2D(&staging_desc, None, Some(&mut staging))
            }
            .context("创建 staging 纹理失败")?;
            let staging: ID3D11Texture2D = staging.context("staging 纹理为空")?;

            Ok(Texture {
                texture,
                staging,
                width,
                height,
            })
        }

        /// 把 RGBA8 像素按行转换为 BGRA 写入 staging 再复制进采样纹理。
        pub(crate) fn upload_rgba(&self, texture: &Texture, pixels: &[u8]) -> Result<()> {
            let row_bytes = texture.width as usize * 4;
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe {
                self.device_context
                    .Map(&texture.staging, 0, D3D11_MAP_WRITE, 0, Some(&mut mapped))
            }
            .context("Map staging 纹理失败")?;

            for y in 0..texture.height as usize {
                let src = &pixels[y * row_bytes..(y + 1) * row_bytes];
                // SAFETY: `y < height`，staging 纹理尺寸与 `texture.size` 一致且由
                // D3D11 保证 `RowPitch >= row_bytes`，目标行可写。
                let dst = unsafe {
                    std::slice::from_raw_parts_mut(
                        (mapped.pData as *mut u8).add(y * mapped.RowPitch as usize),
                        row_bytes,
                    )
                };
                for (dst_pixel, src_pixel) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                    // RGBA → BGRA（DXGI_FORMAT_B8G8R8A8_UNORM 的内存布局）。
                    dst_pixel[0] = src_pixel[2];
                    dst_pixel[1] = src_pixel[1];
                    dst_pixel[2] = src_pixel[0];
                    dst_pixel[3] = src_pixel[3];
                }
            }

            unsafe {
                self.device_context.Unmap(&texture.staging, 0);
                // 同设备同即时上下文：Copy 与后续渲染器采样命令天然有序，无需 Flush。
                self.device_context.CopySubresourceRegion(
                    &texture.texture,
                    0,
                    0,
                    0,
                    0,
                    &texture.staging,
                    0,
                    None,
                );
            }
            Ok(())
        }
    }

    impl Texture {
        /// 包装成走同设备 local 快路径的 `SharedTextureFrame`。
        pub(crate) fn surface_source(&self, size: Size<DevicePixels>) -> SurfaceSource {
            SurfaceSource::SharedTexture(SharedTextureFrame::new_local_texture(
                self.texture.as_raw() as isize,
                size,
                FORMAT.0 as u32,
            ))
        }
    }

    /// 测试辅助：创建 WARP 设备句柄对；无 GPU 环境失败返回 `None`。
    #[cfg(test)]
    pub(crate) fn test_warp_device() -> Option<(ID3D11Device, ID3D11DeviceContext)> {
        use windows::Win32::Foundation::HMODULE;
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice,
        };

        let mut device: Option<ID3D11Device> = None;
        let mut device_context: Option<ID3D11DeviceContext> = None;
        let result = unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut device_context),
            )
        };
        if result.is_err() {
            eprintln!("[gpu-test] SKIP: 无法创建 WARP D3D11 设备");
            return None;
        }
        Some((device?, device_context?))
    }

    /// 测试辅助：把纹理复制到可读 staging 并读回 RGBA 像素（从内存 BGRA 换回）。
    #[cfg(test)]
    pub(crate) fn test_readback_rgba(context: &Context, texture: &Texture) -> Vec<u8> {
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_TEXTURE2D_DESC,
        };

        let desc = D3D11_TEXTURE2D_DESC {
            Width: texture.width,
            Height: texture.height,
            MipLevels: 1,
            ArraySize: 1,
            Format: FORMAT,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging = None;
        unsafe {
            context
                .device
                .CreateTexture2D(&desc, None, Some(&mut staging))
        }
        .expect("读回 staging 应能创建");
        let staging: ID3D11Texture2D = staging.expect("读回 staging 非空");
        unsafe {
            context.device_context.CopySubresourceRegion(
                &staging,
                0,
                0,
                0,
                0,
                &texture.texture,
                0,
                None,
            );
        }
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            context
                .device_context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .expect("读回 staging 应能 Map");
        }
        let row_bytes = texture.width as usize * 4;
        let mut rgba = vec![0u8; row_bytes * texture.height as usize];
        for y in 0..texture.height as usize {
            let src = unsafe {
                std::slice::from_raw_parts(
                    (mapped.pData as *const u8).add(y * mapped.RowPitch as usize),
                    row_bytes,
                )
            };
            let dst = &mut rgba[y * row_bytes..(y + 1) * row_bytes];
            for (dst_pixel, src_pixel) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                // BGRA → RGBA，换回调用方的 RGBA 口径。
                dst_pixel[0] = src_pixel[2];
                dst_pixel[1] = src_pixel[1];
                dst_pixel[2] = src_pixel[0];
                dst_pixel[3] = src_pixel[3];
            }
        }
        unsafe { context.device_context.Unmap(&staging, 0) };
        rgba
    }
}

#[cfg(any(target_os = "linux", target_os = "android", target_family = "wasm"))]
mod platform {
    use std::any::Any;
    use std::sync::Arc;

    use anyhow::{Result, bail};
    use rgpui::{DevicePixels, Size, SurfaceSource, WgpuTextureFrame};
    use rgpui_wgpu::WgpuRenderDevice;
    use rgpui_wgpu::wgpu;

    /// 借出的 wgpu 设备与队列（`Arc` 克隆，自持有效）。
    #[derive(Clone)]
    pub(crate) struct Context {
        device: Arc<wgpu::Device>,
        queue: Arc<wgpu::Queue>,
    }

    /// 同设备 wgpu 纹理（`Rgba8Unorm`，可直接被渲染器采样）。
    pub(crate) struct Texture {
        texture: wgpu::Texture,
        width: u32,
        height: u32,
    }

    impl Context {
        /// 从类型擦除句柄里识别 `WgpuRenderDevice` 并克隆设备/队列 `Arc`。
        pub(crate) fn from_render_device(device: &mut dyn Any) -> Option<Self> {
            let handle = device.downcast_ref::<WgpuRenderDevice>()?;
            Some(Self {
                device: handle.device.clone(),
                queue: handle.queue.clone(),
            })
        }

        pub(crate) fn backend_name(&self) -> &'static str {
            "wgpu"
        }

        /// 在借出的 wgpu 设备上创建 `Rgba8Unorm` 纹理（绑定采样 + 允许队列写入）。
        pub(crate) fn create_texture(&self, width: u32, height: u32) -> Result<Texture> {
            if width == 0 || height == 0 {
                bail!("GPU 纹理尺寸必须非零：{width}x{height}");
            }
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("rgpui_render_gpu_texture"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            Ok(Texture {
                texture,
                width,
                height,
            })
        }

        /// 通过队列写入整张 RGBA8 纹理（行主序紧凑排列）。
        pub(crate) fn upload_rgba(&self, texture: &Texture, pixels: &[u8]) -> Result<()> {
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(texture.width * 4),
                    rows_per_image: Some(texture.height),
                },
                wgpu::Extent3d {
                    width: texture.width,
                    height: texture.height,
                    depth_or_array_layers: 1,
                },
            );
            Ok(())
        }
    }

    impl Texture {
        /// 包装成 `SurfaceSource::WgpuTexture` 同设备帧。
        ///
        /// 直接用核心的 `WgpuTextureFrame` 构造（`rgpui_wgpu::wgpu_surface_frame` 只在
        /// Linux 暴露，Android 目标没有该辅助）；`WgpuTexture` 由渲染器按 RGBA8 直通采样。
        pub(crate) fn surface_source(&self, size: Size<DevicePixels>) -> SurfaceSource {
            SurfaceSource::WgpuTexture(WgpuTextureFrame::new(Arc::new(self.texture.clone()), size))
        }
    }
}

#[cfg(not(any(
    target_os = "windows",
    target_os = "linux",
    target_os = "android",
    target_family = "wasm"
)))]
mod platform {
    use std::any::Any;

    use anyhow::Result;
    use rgpui::{DevicePixels, Size, SurfaceSource};

    /// 当前平台没有可借出的窗口渲染设备（macOS / iOS / TUI），类型不可构造。
    #[derive(Clone)]
    pub(crate) enum Context {}

    /// 不可构造的纹理占位类型。
    pub(crate) enum Texture {}

    impl Context {
        pub(crate) fn from_render_device(_device: &mut dyn Any) -> Option<Self> {
            None
        }

        pub(crate) fn backend_name(&self) -> &'static str {
            match *self {}
        }

        pub(crate) fn create_texture(&self, _width: u32, _height: u32) -> Result<Texture> {
            match *self {}
        }

        pub(crate) fn upload_rgba(&self, _texture: &Texture, _pixels: &[u8]) -> Result<()> {
            match *self {}
        }
    }

    impl Texture {
        pub(crate) fn surface_source(&self, _size: Size<DevicePixels>) -> SurfaceSource {
            match *self {}
        }
    }
}

pub(crate) use platform::{Context, Texture};
#[cfg(all(test, target_os = "windows"))]
pub(crate) use platform::{test_readback_rgba, test_warp_device};

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::{Context, test_readback_rgba, test_warp_device};
    use rgpui::{DevicePixels, SurfaceSource, size};
    use rgpui_windows::WindowsRenderDevice;

    /// 借出的 D3D11 句柄应被识别；上传的 RGBA 像素经 BGRA 转换后能原样读回，
    /// 产出的帧必须是同设备 local 帧并携带正确尺寸与 DXGI 格式。
    #[test]
    fn d3d11_context_uploads_rgba_and_emits_local_frame() {
        let Some((device, device_context)) = test_warp_device() else {
            return;
        };
        let mut handle = WindowsRenderDevice {
            device,
            device_context,
        };
        assert!(
            Context::from_render_device(&mut 42u32).is_none(),
            "错误类型必须返回 None"
        );
        let borrowed = Context::from_render_device(&mut handle)
            .expect("WindowsRenderDevice 应被识别为 d3d11 后端");
        assert_eq!(borrowed.backend_name(), "d3d11");

        assert!(borrowed.create_texture(0, 4).is_err());
        assert!(borrowed.create_texture(4, 0).is_err());
        let texture = borrowed.create_texture(4, 4).expect("创建纹理");
        assert_eq!(texture.width, 4);
        assert_eq!(texture.height, 4);

        // 左上角 (0,0) 橙色，(1,0) 蓝色，其余透明黑。
        let mut pixels = vec![0u8; 4 * 4 * 4];
        pixels[0..4].copy_from_slice(&[250, 180, 40, 255]);
        pixels[4..8].copy_from_slice(&[10, 20, 30, 255]);
        borrowed.upload_rgba(&texture, &pixels).expect("上传像素");
        let readback = test_readback_rgba(&borrowed, &texture);
        assert_eq!(&readback[0..8], &[250, 180, 40, 255, 10, 20, 30, 255]);
        assert_eq!(&readback[8..12], &[0, 0, 0, 0]);

        let source = texture.surface_source(size(DevicePixels(4), DevicePixels(4)));
        let SurfaceSource::SharedTexture(frame) = source else {
            panic!("D3D11 后端应产出 SharedTexture 帧");
        };
        let expected_format =
            windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32;
        assert!(frame.is_local_texture(), "必须走同设备 local 快路径");
        assert_ne!(frame.handle, 0);
        assert_eq!(frame.size.width.0, 4);
        assert_eq!(frame.size.height.0, 4);
        assert_eq!(frame.format, expected_format);
    }

    /// 高阶 `GpuContext` 走同样的句柄识别与纹理创建/上传路径，且错误长度被拒绝。
    #[test]
    fn gpu_context_d3d11_round_trip_and_validates_pixel_length() {
        let Some((device, device_context)) = test_warp_device() else {
            return;
        };
        let mut handle = WindowsRenderDevice {
            device,
            device_context,
        };
        let erased: &mut dyn std::any::Any = &mut handle;
        let Some(gpu) = crate::gpu::GpuContext::from_render_device(erased) else {
            panic!("WindowsRenderDevice 应被高层 GpuContext 识别");
        };
        assert_eq!(gpu.backend_name(), "d3d11");
        let texture = gpu.create_texture(2, 2).expect("创建纹理");
        assert_eq!(texture.width(), 2);
        assert_eq!(texture.height(), 2);
        assert!(gpu.upload_rgba(&texture, &[0u8; 3]).is_err());
        gpu.upload_rgba(&texture, &[255u8; 2 * 2 * 4])
            .expect("正确长度应能上传");
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "android")))]
mod tests {
    use super::Context;
    use rgpui::{
        Bounds, ContentMask, DevicePixels, PaintSurface, ScaledPixels, Scene, Size, SurfaceSource,
        point, size,
    };

    /// wgpu 后端端到端：借无头渲染器设备 → 建纹理 → 上传 RGBA → 经 `PaintSurface` 采样读回。
    #[test]
    fn wgpu_context_uploads_rgba_and_presents_texture() {
        let mut renderer = match rgpui_wgpu::WgpuRenderer::new_headless(
            size(DevicePixels(4), DevicePixels(4)),
            true,
        ) {
            Ok(renderer) => renderer,
            Err(error) => {
                eprintln!(
                    "[gpu-test] SKIP wgpu_context_uploads_rgba_and_presents_texture: 无可用离屏 GPU 渲染器: {error:#}"
                );
                return;
            }
        };
        let mut borrowed = renderer
            .borrowed_render_device()
            .expect("无头渲染器应暴露可借设备");
        assert!(Context::from_render_device(&mut 42u32).is_none());
        let context = Context::from_render_device(&mut borrowed).expect("wgpu 设备应被识别");
        assert_eq!(context.backend_name(), "wgpu");
        assert!(context.create_texture(0, 4).is_err());
        assert!(context.create_texture(4, 0).is_err());

        let texture = context.create_texture(4, 4).expect("创建纹理");
        let mut pixels = vec![0u8; 4 * 4 * 4];
        for pixel in pixels.chunks_exact_mut(4) {
            // 橙色，便于与透明/黑色背景区分。
            pixel.copy_from_slice(&[250, 180, 40, 255]);
        }
        context.upload_rgba(&texture, &pixels).expect("上传 RGBA");

        let source = texture.surface_source(size(DevicePixels(4), DevicePixels(4)));
        assert!(matches!(source, SurfaceSource::WgpuTexture(_)));
        let mut scene = Scene::default();
        let bounds = Bounds {
            origin: point(ScaledPixels(0.0), ScaledPixels(0.0)),
            size: Size {
                width: ScaledPixels(4.0),
                height: ScaledPixels(4.0),
            },
        };
        scene.insert_primitive(PaintSurface {
            order: 0,
            bounds,
            content_mask: ContentMask { bounds },
            source,
        });
        let (width, height, rgba) = renderer
            .render_scene_to_pixels_at(&scene, size(DevicePixels(4), DevicePixels(4)))
            .expect("渲染应成功");
        assert_eq!((width, height), (4, 4));
        let pixel = &rgba[0..4];
        assert!(
            pixel[0] > 200 && pixel[1] > 130 && pixel[1] < 230 && pixel[2] < 90 && pixel[3] > 200,
            "上传的 RGBA 纹理应被 surface 采样渲染出橙色，得到 {pixel:?}"
        );
    }
}
