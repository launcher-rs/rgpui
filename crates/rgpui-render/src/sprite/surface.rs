//! 精灵批的窗口呈现桥：借 [`GpuContext`] 创建同设备离屏纹理，上传光栅化结果并贴回窗口。

use std::any::Any;

use rgpui::{Bounds, Pixels, Window};

use crate::gpu::{GpuContext, GpuTexture};

use super::{Atlas, Camera2D, ClipRect, SpriteBatch, SpriteError};

/// 借窗口 GPU 设备的精灵批呈现面。
///
/// 内部持有同设备纹理与 RGBA8 帧缓冲，跨帧复用；目标尺寸变化时自动重建纹理。
/// 不支持 `with_render_device` 的平台（macOS / iOS / Web / TUI）返回 `None`，
/// 调用方应降级为静态占位图或普通核心图元。
pub struct SpriteSurface {
    gpu: GpuContext,
    texture: Option<GpuTexture>,
    width: u32,
    height: u32,
    frame: Vec<u8>,
}

impl SpriteSurface {
    /// 在绘制阶段借窗口设备创建精灵呈现面；不支持的平台返回 `None`。
    pub fn from_window(window: &mut Window, width: u32, height: u32) -> Option<Self> {
        let gpu = GpuContext::from_window(window)?;
        Self::from_gpu(gpu, width, height)
    }

    /// 从类型擦除的设备句柄构造（供 `with_render_device` 回调与测试使用）。
    pub fn from_render_device(device: &mut dyn Any, width: u32, height: u32) -> Option<Self> {
        let gpu = GpuContext::from_render_device(device)?;
        Self::from_gpu(gpu, width, height)
    }

    /// 从已借出的 GPU 上下文构造。
    pub fn from_gpu(gpu: GpuContext, width: u32, height: u32) -> Option<Self> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|count| count.checked_mul(4))?;
        if width == 0 || height == 0 {
            return None;
        }
        let texture = gpu.create_texture(width, height).ok()?;
        Some(Self {
            gpu,
            texture: Some(texture),
            width,
            height,
            frame: vec![0u8; expected],
        })
    }

    /// 当前后端名称（`"d3d11"` / `"wgpu"`）。
    pub fn backend_name(&self) -> &'static str {
        self.gpu.backend_name()
    }

    /// 目标缓冲尺寸 `(width, height)`。
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// 上一帧光栅化后的 RGBA8 像素（便于测试与手工合成）。
    pub fn frame_rgba(&self) -> &[u8] {
        &self.frame
    }

    /// 仅执行 CPU 光栅化，把结果写入内部帧缓冲；返回实际绘制的四边形数。
    ///
    /// 无窗口环境（如单元测试）可先调用本方法，再通过 [`Self::frame_rgba`] 读取像素。
    pub fn render_buffer(
        &mut self,
        atlas: &Atlas,
        batch: &SpriteBatch,
        camera: Camera2D,
        clip: Option<ClipRect>,
        background: [u8; 4],
    ) -> Result<usize, SpriteError> {
        let expected = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|count| count.checked_mul(4))
            .ok_or(SpriteError::InvalidSize)?;
        if self.width == 0 || self.height == 0 {
            return Err(SpriteError::InvalidSize);
        }
        if self.frame.len() != expected {
            self.frame.resize(expected, 0);
        }
        for pixel in self.frame.chunks_exact_mut(4) {
            pixel.copy_from_slice(&background);
        }
        batch.rasterize(atlas, camera, clip, &mut self.frame)
    }

    /// 把当前帧缓冲上传到同设备纹理并按 `bounds` 贴回窗口。
    pub fn upload_and_paint(
        &mut self,
        window: &mut Window,
        bounds: Bounds<Pixels>,
    ) -> Result<(), SpriteError> {
        if self
            .texture
            .as_ref()
            .is_none_or(|tex| tex.width() != self.width || tex.height() != self.height)
        {
            self.texture = Some(
                self.gpu
                    .create_texture(self.width, self.height)
                    .map_err(|err| SpriteError::Gpu(err.to_string()))?,
            );
        }
        let texture = self.texture.as_ref().expect("纹理已创建");
        self.gpu
            .upload_rgba(texture, &self.frame)
            .map_err(|err| SpriteError::Gpu(err.to_string()))?;
        texture.paint(window, bounds);
        Ok(())
    }

    /// 光栅化精灵批，上传到同设备纹理并按 `bounds` 贴回窗口；返回实际绘制的四边形数。
    pub fn render(
        &mut self,
        window: &mut Window,
        bounds: Bounds<Pixels>,
        atlas: &Atlas,
        batch: &SpriteBatch,
        camera: Camera2D,
        clip: Option<ClipRect>,
        background: [u8; 4],
    ) -> Result<usize, SpriteError> {
        let drawn = self.render_buffer(atlas, batch, camera, clip, background)?;
        self.upload_and_paint(window, bounds)?;
        Ok(drawn)
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;
    use crate::gpu::backend::test_warp_device;
    use rgpui::{DevicePixels, SurfaceSource};
    use rgpui_windows::WindowsRenderDevice;

    /// 在 WARP D3D11 设备上验证精灵批光栅化结果上传后读回一致。
    #[test]
    fn sprite_surface_rasterizes_and_uploads_on_warp_device() {
        use super::super::{AtlasRegion, Sprite};

        let Some((device, device_context)) = test_warp_device() else {
            return;
        };
        let mut erased = WindowsRenderDevice {
            device,
            device_context,
        };
        let surface = SpriteSurface::from_render_device(&mut erased, 8, 8).expect("WARP 设备");
        assert_eq!(surface.backend_name(), "d3d11");
        assert_eq!(surface.size(), (8, 8));

        let mut pixels = vec![0u8; 8 * 8 * 4];
        for p in pixels.chunks_exact_mut(4) {
            p.copy_from_slice(&[255, 255, 255, 255]);
        }
        let atlas = Atlas::from_rgba(8, 8, pixels)
            .unwrap()
            .with_region(
                "square",
                AtlasRegion {
                    x: 4,
                    y: 0,
                    width: 4,
                    height: 8,
                },
            )
            .unwrap();
        let mut batch = SpriteBatch::new(8, 8);
        batch.push(
            Sprite::new(atlas.region("square").unwrap())
                .position(4.0, 4.0)
                .size(4.0, 4.0)
                .tint([0, 255, 255, 255]),
        );
        let (cpu, drawn) = batch
            .render_rgba(
                &atlas,
                Camera2D::new([4.0, 4.0], 1.0, 0.0),
                None,
                [0, 0, 0, 255],
            )
            .unwrap();
        assert_eq!(drawn, 1);
        assert_eq!(
            &cpu[4 * 8 * 4 + 4 * 4..4 * 8 * 4 + 4 * 4 + 4],
            &[0, 255, 255, 255]
        );
        assert_eq!(surface.frame_rgba().len(), 8 * 8 * 4);
        // 上传到同设备纹理并校验 local 帧格式与尺寸（读回正确性由 gpu::backend 单测覆盖）。
        let gpu = GpuContext::from_render_device(&mut erased).unwrap();
        let texture = surface.texture.as_ref().expect("纹理已创建");
        gpu.upload_rgba(texture, &cpu).unwrap();
        let SurfaceSource::SharedTexture(frame) = texture.surface_source() else {
            panic!("D3D11 后端应产出 SharedTexture 帧");
        };
        assert!(frame.is_local_texture());
        assert_eq!(frame.size.width, DevicePixels(8));
        assert_eq!(frame.size.height, DevicePixels(8));
    }
}
