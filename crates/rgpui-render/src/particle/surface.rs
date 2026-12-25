//! 粒子系统的呈现桥：提供核心 GPU 实例化路径与可选的离屏纹理上传路径。
//!
//! 默认推荐 [`ParticleSurface::paint_instanced_all`]：光球图集注册到核心精灵图集一次，
//! 每个粒子作为核心 `PolychromeSprite` 实例由平台既有 GPU 实例化管线绘制，
//! 不需要借窗口设备或上传整帧纹理；[`ParticleSurface::render_all`] 保留 CPU 光栅化 +
//! 同设备纹理上传路径，用于像素回读与需要离屏缓冲的场景。

use std::any::Any;

use rgpui::{Bounds, Hsla, Pixels, Window};

use crate::sprite::{Atlas, AtlasRegion, Camera2D, ClipRect, SpriteBatch};

#[cfg(feature = "gpu")]
use crate::gpu::{GpuContext, GpuTexture};

use super::{ParticleError, ParticleSystem};

/// 粒子呈现面：持有复用的图集、精灵批与 CPU 帧缓冲，可选持有窗口 GPU 设备。
///
/// 通过 [`Self::new`] 构造即可在所有平台使用核心 GPU 实例化路径；只有调用
/// [`Self::render_all`] 等非实例化离屏方法时才需要 `with_render_device` 能力。
pub struct ParticleSurface {
    width: u32,
    height: u32,
    frame: Vec<u8>,
    atlas: Atlas,
    region: AtlasRegion,
    batch: SpriteBatch,
    #[cfg(feature = "gpu")]
    gpu: Option<GpuContext>,
    #[cfg(feature = "gpu")]
    texture: Option<GpuTexture>,
}

impl ParticleSurface {
    /// 按图集与尺寸构造粒子呈现面，无需借窗口设备（适用于核心实例化路径）。
    pub fn new(width: u32, height: u32, atlas: Atlas, region: AtlasRegion) -> Option<Self> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|count| count.checked_mul(4))?;
        if width == 0 || height == 0 || region.width == 0 || region.height == 0 {
            return None;
        }
        Some(Self {
            width,
            height,
            frame: vec![0u8; expected],
            atlas,
            region,
            batch: SpriteBatch::new(width, height),
            #[cfg(feature = "gpu")]
            gpu: None,
            #[cfg(feature = "gpu")]
            texture: None,
        })
    }

    /// 在绘制阶段构造粒子呈现面，并尽量借窗口设备以支持离屏纹理上传。
    ///
    /// 当前平台没有 `with_render_device` 时仍返回 `Some`，只是后端名为 `"core-instanced"`，
    /// 实例化路径照常工作，离屏上传路径返回错误。
    pub fn from_window(
        window: &mut Window,
        width: u32,
        height: u32,
        atlas: Atlas,
        region: AtlasRegion,
    ) -> Option<Self> {
        let mut surface = Self::new(width, height, atlas, region)?;
        #[cfg(feature = "gpu")]
        {
            if let Some(gpu) = GpuContext::from_window(window) {
                surface.texture = gpu.create_texture(width, height).ok();
                surface.gpu = Some(gpu);
            }
        }
        #[cfg(not(feature = "gpu"))]
        let _ = window;
        Some(surface)
    }

    /// 从类型擦除的设备句柄构造（供 `with_render_device` 回调与测试使用）。
    #[cfg(feature = "gpu")]
    pub fn from_render_device(
        device: &mut dyn Any,
        width: u32,
        height: u32,
        atlas: Atlas,
        region: AtlasRegion,
    ) -> Option<Self> {
        let gpu = GpuContext::from_render_device(device)?;
        Self::from_gpu(gpu, width, height, atlas, region)
    }

    /// 从已借出的 GPU 上下文构造。
    #[cfg(feature = "gpu")]
    pub fn from_gpu(
        gpu: GpuContext,
        width: u32,
        height: u32,
        atlas: Atlas,
        region: AtlasRegion,
    ) -> Option<Self> {
        let mut surface = Self::new(width, height, atlas, region)?;
        surface.texture = gpu.create_texture(width, height).ok();
        surface.gpu = Some(gpu);
        Some(surface)
    }

    /// 当前后端名称（`"d3d11"` / `"wgpu"` / `"core-instanced"`）。
    pub fn backend_name(&self) -> &'static str {
        #[cfg(feature = "gpu")]
        if let Some(gpu) = &self.gpu {
            return gpu.backend_name();
        }
        "core-instanced"
    }

    /// 目标缓冲尺寸 `(width, height)`。
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// 上一帧光栅化后的 RGBA8 像素（便于测试与手工合成）。
    pub fn frame_rgba(&self) -> &[u8] {
        &self.frame
    }

    /// 推进一组粒子系统并经核心 GPU 实例化管线绘制，返回实际绘制的粒子数。
    ///
    /// 与 [`Self::render_all`] 不同，本方法不借窗口 GPU 设备、不烘焙整帧像素、不上传
    /// 整帧纹理：光球图集只注册一次，每个粒子作为核心 `PolychromeSprite` 实例提交。
    pub fn paint_instanced_all(
        &mut self,
        window: &mut Window,
        bounds: Bounds<Pixels>,
        systems: &mut [&mut ParticleSystem],
        dt: f32,
        camera: Camera2D,
        clip: Option<ClipRect>,
        background: Option<Hsla>,
    ) -> Result<usize, ParticleError> {
        self.step_and_fill(systems, dt);
        crate::sprite::paint_batch(
            window,
            bounds,
            &self.atlas,
            &self.batch,
            camera,
            clip,
            background,
        )
        .map_err(ParticleError::Sprite)
    }

    /// 推进单个粒子系统并经核心 GPU 实例化管线绘制。
    pub fn paint_instanced(
        &mut self,
        window: &mut Window,
        bounds: Bounds<Pixels>,
        system: &mut ParticleSystem,
        dt: f32,
        camera: Camera2D,
        clip: Option<ClipRect>,
        background: Option<Hsla>,
    ) -> Result<usize, ParticleError> {
        self.paint_instanced_all(window, bounds, &mut [system], dt, camera, clip, background)
    }

    /// 推进一组粒子系统、合批光栅化并上传到同设备纹理，按 `bounds` 贴回窗口。
    ///
    /// 多个发射器共享同一图集与单次纹理上传，返回实际绘制的粒子四边形总数。
    pub fn render_all(
        &mut self,
        window: &mut Window,
        bounds: Bounds<Pixels>,
        systems: &mut [&mut ParticleSystem],
        dt: f32,
        camera: Camera2D,
        clip: Option<ClipRect>,
        background: [u8; 4],
    ) -> Result<usize, ParticleError> {
        let drawn = self.render_buffer_all(systems, dt, camera, clip, background)?;
        #[cfg(feature = "gpu")]
        {
            let (Some(gpu), Some(texture)) = (self.gpu.as_ref(), self.texture.as_ref()) else {
                return Err(ParticleError::Gpu(
                    "当前平台不支持离屏纹理上传，请改用 paint_instanced_all".into(),
                ));
            };
            gpu.upload_rgba(texture, &self.frame)
                .map_err(|err| ParticleError::Gpu(err.to_string()))?;
            texture.paint(window, bounds);
        }
        #[cfg(not(feature = "gpu"))]
        let _ = (window, bounds);
        Ok(drawn)
    }

    /// 推进一组粒子系统并仅执行 CPU 合批光栅化，返回实际绘制的四边形总数。
    ///
    /// 无窗口环境（如单元测试）可调用本方法，然后通过 [`Self::frame_rgba`] 读取像素。
    pub fn render_buffer_all(
        &mut self,
        systems: &mut [&mut ParticleSystem],
        dt: f32,
        camera: Camera2D,
        clip: Option<ClipRect>,
        background: [u8; 4],
    ) -> Result<usize, ParticleError> {
        self.step_and_fill(systems, dt);
        for pixel in self.frame.chunks_exact_mut(4) {
            pixel.copy_from_slice(&background);
        }
        self.batch
            .rasterize(&self.atlas, camera, clip, &mut self.frame)
            .map_err(ParticleError::Sprite)
    }

    /// 推进单个粒子系统、光栅化并上传到同设备纹理，按 `bounds` 贴回窗口。
    pub fn render(
        &mut self,
        window: &mut Window,
        bounds: Bounds<Pixels>,
        system: &mut ParticleSystem,
        dt: f32,
        camera: Camera2D,
        clip: Option<ClipRect>,
        background: [u8; 4],
    ) -> Result<usize, ParticleError> {
        self.render_all(window, bounds, &mut [system], dt, camera, clip, background)
    }

    /// 推进单个粒子系统并仅执行 CPU 光栅化，返回实际绘制的四边形数。
    ///
    /// 无窗口环境（如单元测试）可调用本方法，然后通过 [`Self::frame_rgba`] 读取像素。
    pub fn render_buffer(
        &mut self,
        system: &mut ParticleSystem,
        dt: f32,
        camera: Camera2D,
        clip: Option<ClipRect>,
        background: [u8; 4],
    ) -> Result<usize, ParticleError> {
        self.render_buffer_all(&mut [system], dt, camera, clip, background)
    }

    /// 推进全部发射器并按 z 层填充复用精灵批。
    fn step_and_fill(&mut self, systems: &mut [&mut ParticleSystem], dt: f32) {
        self.batch.clear();
        self.batch.resize(self.width, self.height);
        for (index, system) in systems.iter_mut().enumerate() {
            system.step(dt);
            system.fill_batch(&self.region, &mut self.batch, index as f32 * 1000.0);
        }
        self.batch.sort_by_z();
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;
    use crate::gpu::backend::test_warp_device;
    use crate::particle::{ColorRamp, EmitterShape, Force, ParticleConfig, WorldBounds};
    use rgpui_windows::WindowsRenderDevice;

    /// 生成 8×8 白色图集，其中 4×4 区域供粒子采样。
    fn particle_atlas() -> (Atlas, AtlasRegion) {
        let mut pixels = vec![0u8; 8 * 8 * 4];
        for p in pixels.chunks_exact_mut(4) {
            p.copy_from_slice(&[255, 255, 255, 255]);
        }
        let region = AtlasRegion {
            x: 0,
            y: 0,
            width: 4,
            height: 4,
        };
        let atlas = Atlas::from_rgba(8, 8, pixels)
            .unwrap()
            .with_region("particle", region)
            .unwrap();
        (atlas, region)
    }

    /// 在 WARP D3D11 设备上验证粒子发射、模拟、光栅化与同设备纹理上传。
    #[test]
    fn particle_surface_emits_rasterizes_and_uploads_on_warp_device() {
        let Some((device, device_context)) = test_warp_device() else {
            return;
        };
        let mut erased = WindowsRenderDevice {
            device,
            device_context,
        };
        let (atlas, region) = particle_atlas();
        let mut surface = ParticleSurface::from_render_device(&mut erased, 16, 16, atlas, region)
            .expect("WARP 设备");
        assert_eq!(surface.backend_name(), "d3d11");
        assert_eq!(surface.size(), (16, 16));

        let config = ParticleConfig::default()
            .rate(0.0)
            .shape(EmitterShape::Point)
            .origin(8.0, 8.0)
            .speed(0.0, 0.0)
            .rotation(0.0, 0.0)
            .spin(0.0, 0.0)
            .size(4.0, 4.0)
            .size_curve(1.0, 1.0)
            .lifetime(1.0, 1.0)
            .force(Force::Gravity([0.0, 0.0]))
            .bounds(WorldBounds::new([0.0, 0.0], [16.0, 16.0], 0.5).unwrap())
            .color(ColorRamp::two([0, 255, 255, 255], [0, 255, 255, 255]));
        let mut system = ParticleSystem::new(config).unwrap();
        system.emit(1);
        let camera = Camera2D::new([8.0, 8.0], 1.0, 0.0);
        let drawn = surface
            .render_buffer(&mut system, 0.0, camera, None, [0, 0, 0, 255])
            .unwrap();
        assert_eq!(drawn, 1);
        // 中心 4×4 区域应为青色粒子，角落保持背景黑。
        let center = 8 * 16 * 4 + 8 * 4;
        assert_eq!(
            &surface.frame_rgba()[center..center + 4],
            &[0, 255, 255, 255]
        );
        assert_eq!(&surface.frame_rgba()[0..4], &[0, 0, 0, 255]);
        // 不合法的区域尺寸返回 None。
        assert!(
            ParticleSurface::from_render_device(
                &mut erased,
                16,
                16,
                particle_atlas().0,
                AtlasRegion::default()
            )
            .is_none()
        );
    }
}
