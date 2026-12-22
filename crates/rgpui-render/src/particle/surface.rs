//! 粒子系统的窗口呈现桥：借 [`GpuContext`] 创建同设备纹理，
//! 通过 [`SpriteBatch`] 光栅化粒子实例并单次上传贴回窗口。

use std::any::Any;

use rgpui::{Bounds, Pixels, Window};

use crate::gpu::GpuContext;
use crate::sprite::{Atlas, AtlasRegion, Camera2D, ClipRect, SpriteBatch, SpriteSurface};

use super::{ParticleError, ParticleSystem};

/// 借窗口 GPU 设备的粒子呈现面。
///
/// 内部持有精灵图集、同设备纹理与复用的精灵批，跨帧复用；目标尺寸变化时自动重建纹理。
/// 不支持 `with_render_device` 的平台（macOS / iOS / Web / TUI）返回 `None`，
/// 调用方应降级为静态占位图或核心轻量特效。
pub struct ParticleSurface {
    surface: SpriteSurface,
    atlas: Atlas,
    region: AtlasRegion,
    batch: SpriteBatch,
}

impl ParticleSurface {
    /// 在绘制阶段借窗口设备创建粒子呈现面；不支持的平台返回 `None`。
    pub fn from_window(
        window: &mut Window,
        width: u32,
        height: u32,
        atlas: Atlas,
        region: AtlasRegion,
    ) -> Option<Self> {
        let surface = SpriteSurface::from_window(window, width, height)?;
        Self::from_sprite_surface(surface, atlas, region)
    }

    /// 从类型擦除的设备句柄构造（供 `with_render_device` 回调与测试使用）。
    pub fn from_render_device(
        device: &mut dyn Any,
        width: u32,
        height: u32,
        atlas: Atlas,
        region: AtlasRegion,
    ) -> Option<Self> {
        let surface = SpriteSurface::from_render_device(device, width, height)?;
        Self::from_sprite_surface(surface, atlas, region)
    }

    /// 从已借出的 GPU 上下文构造。
    pub fn from_gpu(
        gpu: GpuContext,
        width: u32,
        height: u32,
        atlas: Atlas,
        region: AtlasRegion,
    ) -> Option<Self> {
        let surface = SpriteSurface::from_gpu(gpu, width, height)?;
        Self::from_sprite_surface(surface, atlas, region)
    }

    /// 从精灵呈现面与图集区域组装。
    fn from_sprite_surface(
        surface: SpriteSurface,
        atlas: Atlas,
        region: AtlasRegion,
    ) -> Option<Self> {
        let (width, height) = surface.size();
        if region.width == 0 || region.height == 0 {
            return None;
        }
        Some(Self {
            surface,
            atlas,
            region,
            batch: SpriteBatch::new(width, height),
        })
    }

    /// 当前后端名称（`"d3d11"` / `"wgpu"`）。
    pub fn backend_name(&self) -> &'static str {
        self.surface.backend_name()
    }

    /// 目标缓冲尺寸 `(width, height)`。
    pub fn size(&self) -> (u32, u32) {
        self.surface.size()
    }

    /// 上一帧光栅化后的 RGBA8 像素（便于测试与手工合成）。
    pub fn frame_rgba(&self) -> &[u8] {
        self.surface.frame_rgba()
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
        self.surface.upload_and_paint(window, bounds)?;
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
        let (width, height) = self.surface.size();
        self.batch.clear();
        self.batch.resize(width, height);
        let mut drawn = 0;
        for (index, system) in systems.iter_mut().enumerate() {
            system.step(dt);
            drawn += system.fill_batch(&self.region, &mut self.batch, index as f32 * 1000.0);
        }
        self.surface
            .render_buffer(&self.atlas, &self.batch, camera, clip, background)?;
        Ok(drawn)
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
