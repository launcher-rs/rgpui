//! 同设备 wgpu 纹理生产者（Linux S2/S3 快路径）。
//!
//! 在 paint 期通过 [`crate::WgpuRenderDevice`] 借到窗口自己的 wgpu 设备后，
//! 在该设备上创建普通 RGBA 纹理、写入动画像素，并以 [`rgpui::WgpuTextureFrame`]
//!（`SurfaceSource::WgpuTexture`）交给渲染器直接采样。因为纹理与渲染器同设备，
//! 不需要 dma-buf 导出/导入。
//!
//! 边界（诚实口径）：
//! - 内容是 CPU 合成的滚动彩条，**不是**真实解码器输出；用于验证
//!   “借设备 → 产纹理 → SurfaceSource → 渲染器采样”链路。
//! - 不接 `SurfaceFramePool` 租约；固定槽位轮转，避免覆写 GPU 可能仍在采样的纹理。
//! - 真实视频解码线程/零拷贝 dmabuf 仍属 TODO S3③/S7。

use std::any::Any;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Result, bail};
use rgpui::{DevicePixels, PlaybackClock, Size, SurfaceProducer, SurfaceSource, WgpuTextureFrame};

use crate::WgpuRenderDevice;

/// 把同设备 `wgpu::Texture` 包装成可放进 `SurfaceSource::WgpuTexture` 的帧描述。
///
/// 这是 S2 借设备生产者的便捷入口：拿到窗口设备创建/写入纹理后，调用本函数即可交给
/// `rgpui::surface(...)`。纹理必须与渲染器同设备。
pub fn wgpu_surface_frame(texture: wgpu::Texture, size: Size<DevicePixels>) -> WgpuTextureFrame {
    WgpuTextureFrame::new(Arc::new(texture), size)
}

/// 轮转纹理数：容下“正在写 / GPU 采样中 / 上一帧仍被引用”。
const SLOT_COUNT: usize = 3;

/// 借窗口 wgpu 设备产出同设备纹理的动画生产者。
pub struct BorrowedWgpuTextureProducer {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    clock: PlaybackClock,
    frame_index: u64,
    next_slot: usize,
    /// 当前绑定的设备身份（`Arc::as_ptr`），用于检测设备变化后重建槽位。
    device_ptr: usize,
    slots: Vec<wgpu::Texture>,
}

impl BorrowedWgpuTextureProducer {
    /// 创建生产者；真实纹理在首次拿到借用设备时才分配。
    pub fn new(width: u32, height: u32, fps: f32) -> Result<Self> {
        if width == 0 || height == 0 {
            bail!("wgpu surface 尺寸必须非零：{width}x{height}");
        }
        Ok(Self {
            width,
            height,
            pixels: vec![0u8; (width as usize) * (height as usize) * 4],
            clock: PlaybackClock::with_fps(fps),
            frame_index: 0,
            next_slot: 0,
            device_ptr: 0,
            slots: Vec::new(),
        })
    }

    /// 暂停 / 恢复。恢复时重新对齐墙钟，不补播暂停期间的帧。
    pub fn set_paused(&mut self, paused: bool) {
        self.clock.set_paused(paused, Instant::now());
    }

    /// 是否暂停。
    pub fn is_paused(&self) -> bool {
        self.clock.is_paused()
    }

    /// 窗口可见性；不可见时不出帧。
    pub fn set_visible(&mut self, visible: bool) {
        self.clock.set_visible(visible);
    }

    fn ensure_slots(&mut self, device: &Arc<wgpu::Device>) {
        let ptr = Arc::as_ptr(device) as usize;
        if self.device_ptr == ptr && !self.slots.is_empty() {
            return;
        }
        self.slots.clear();
        for i in 0..SLOT_COUNT {
            self.slots
                .push(device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(&format!("borrowed_wgpu_surface_{i}")),
                    size: wgpu::Extent3d {
                        width: self.width,
                        height: self.height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                }));
        }
        self.device_ptr = ptr;
        self.next_slot = 0;
    }

    fn fill_pattern(&mut self) {
        // 滚动彩条：横向色带 + 竖向亮条，随帧序号移动；用于肉眼确认“在动且非黑白噪声”。
        let w = self.width as usize;
        let h = self.height as usize;
        let shift = (self.frame_index * 3) as usize;
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                let band = ((x + shift) / 24) % 3;
                let (r, g, b) = match band {
                    0 => (220u8, 70u8, 40u8),
                    1 => (50u8, 200u8, 90u8),
                    _ => (40u8, 110u8, 230u8),
                };
                let pulse = if ((x as i32 - (shift as i32 % w as i32)).abs()) < 3 {
                    35u8
                } else {
                    0u8
                };
                self.pixels[i] = r.saturating_add(pulse);
                self.pixels[i + 1] = g.saturating_add(pulse);
                self.pixels[i + 2] = b.saturating_add(pulse);
                self.pixels[i + 3] = 255;
            }
        }
        // 左上角固定色块，便于读回测试定位。
        for y in 0..h.min(2) {
            for x in 0..w.min(2) {
                let i = (y * w + x) * 4;
                self.pixels[i] = 250;
                self.pixels[i + 1] = 180;
                self.pixels[i + 2] = 40;
                self.pixels[i + 3] = 255;
            }
        }
    }

    fn render_to_slot(&mut self, device: &Arc<wgpu::Device>, queue: &wgpu::Queue) -> SurfaceSource {
        self.ensure_slots(device);
        self.fill_pattern();
        let slot = self.next_slot % self.slots.len();
        self.next_slot = (self.next_slot + 1) % self.slots.len();

        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.slots[slot],
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &self.pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(self.width * 4),
                rows_per_image: Some(self.height),
            },
            wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
        );

        self.frame_index += 1;
        SurfaceSource::WgpuTexture(wgpu_surface_frame(
            self.slots[slot].clone(),
            Size::new(
                DevicePixels(self.width as i32),
                DevicePixels(self.height as i32),
            ),
        ))
    }
}

impl SurfaceProducer for BorrowedWgpuTextureProducer {
    fn next_frame(&mut self) -> Option<SurfaceSource> {
        // 无借用设备时无法保证同设备；调用方应走 next_frame_with_device。
        None
    }

    fn next_frame_with_device(&mut self, device: &mut dyn Any) -> Option<SurfaceSource> {
        let render_device = device.downcast_ref::<WgpuRenderDevice>()?;
        let now = Instant::now();
        if !self.clock.due(now) {
            return None;
        }
        let frame = self.render_to_slot(&render_device.device, &render_device.queue);
        self.clock.mark_presented(now);
        Some(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rgpui::{
        Bounds, ContentMask, DevicePixels, PaintSurface, ScaledPixels, Scene, Size, point, size,
    };

    /// Linux 借设备生产者（S2 生产者侧）应产出同设备 WgpuTexture 帧，并能被 wgpu 渲染器采样出真实像素。
    ///
    /// 若 producer 未使用借来的设备、或渲染器未接通 WgpuTexture 绘制，读回会是透明/黑色而不是彩条像素。
    #[test]
    fn borrowed_device_producer_emits_renderable_wgpu_texture_frame() {
        let mut renderer = match crate::WgpuRenderer::new_headless(
            size(DevicePixels(4), DevicePixels(4)),
            true,
        ) {
            Ok(r) => r,
            Err(error) => {
                eprintln!(
                    "[gpu-test] SKIP borrowed_device_producer_emits_renderable_wgpu_texture_frame: 无可用离屏 GPU 渲染器: {error:#}"
                );
                return;
            }
        };

        let mut borrowed = renderer
            .borrowed_render_device()
            .expect("headless renderer should expose borrowed device");

        let mut producer = BorrowedWgpuTextureProducer::new(4, 4, 30.0).expect("producer");
        // 第一次 due() 必然为 true（next_due=None）。
        let source = producer
            .next_frame_with_device(&mut borrowed)
            .expect("producer should emit a frame when due");

        match &source {
            SurfaceSource::WgpuTexture(frame) => {
                assert_eq!(frame.size, Size::new(DevicePixels(4), DevicePixels(4)));
            }
            _ => panic!("expected WgpuTexture source"),
        }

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

        let (w, h, rgba) = renderer
            .render_scene_to_pixels_at(&scene, size(DevicePixels(4), DevicePixels(4)))
            .expect("render should succeed");
        assert_eq!((w, h), (4, 4));
        // 左上角固定色块 (250,180,40,255)，与 fill_pattern 一致。
        let p = &rgba[0..4];
        assert!(
            p[0] > 200 && p[1] > 130 && p[1] < 230 && p[2] < 90 && p[3] > 200,
            "borrowed producer frame 应被渲染出彩条/定位色块，得到 {:?}",
            p
        );
    }

    /// 暂停时不出帧（节拍器语义），避免写没人要的纹理。
    #[test]
    fn borrowed_device_producer_respects_pause() {
        let renderer = match crate::WgpuRenderer::new_headless(
            size(DevicePixels(2), DevicePixels(2)),
            true,
        ) {
            Ok(r) => r,
            Err(error) => {
                eprintln!(
                    "[gpu-test] SKIP borrowed_device_producer_respects_pause: 无可用离屏 GPU 渲染器: {error:#}"
                );
                return;
            }
        };
        let mut borrowed = renderer
            .borrowed_render_device()
            .expect("headless renderer should expose borrowed device");
        let mut producer = BorrowedWgpuTextureProducer::new(2, 2, 30.0).expect("producer");
        producer.set_paused(true);
        assert!(producer.is_paused());
        assert!(producer.next_frame_with_device(&mut borrowed).is_none());
    }

    /// 设备变化后应重建槽位并继续产出可渲染帧（模拟窗口设备重建）。
    #[test]
    fn borrowed_device_producer_rebuilds_on_device_change() {
        let mut renderer_a = match crate::WgpuRenderer::new_headless(
            size(DevicePixels(2), DevicePixels(2)),
            true,
        ) {
            Ok(r) => r,
            Err(error) => {
                eprintln!(
                    "[gpu-test] SKIP borrowed_device_producer_rebuilds_on_device_change: 无可用离屏 GPU 渲染器: {error:#}"
                );
                return;
            }
        };
        let mut renderer_b = match crate::WgpuRenderer::new_headless(
            size(DevicePixels(2), DevicePixels(2)),
            true,
        ) {
            Ok(r) => r,
            Err(error) => {
                eprintln!(
                    "[gpu-test] SKIP borrowed_device_producer_rebuilds_on_device_change: 无可用离屏 GPU 渲染器: {error:#}"
                );
                return;
            }
        };
        let mut dev_a = renderer_a.borrowed_render_device().expect("device a");
        let mut dev_b = renderer_b.borrowed_render_device().expect("device b");

        let mut producer = BorrowedWgpuTextureProducer::new(2, 2, 30.0).expect("producer");
        let first = producer
            .next_frame_with_device(&mut dev_a)
            .expect("first frame");
        // 强制下一帧到期：重置时钟状态（新 clock，next_due=None）。
        producer.clock = PlaybackClock::with_fps(30.0);
        let second = producer
            .next_frame_with_device(&mut dev_b)
            .expect("frame after device change");

        // 两帧都应是 WgpuTexture，且都能被各自设备渲染器采样。
        let mut scene_a = Scene::default();
        let bounds = Bounds {
            origin: point(ScaledPixels(0.0), ScaledPixels(0.0)),
            size: Size {
                width: ScaledPixels(2.0),
                height: ScaledPixels(2.0),
            },
        };
        scene_a.insert_primitive(PaintSurface {
            order: 0,
            bounds,
            content_mask: ContentMask { bounds },
            source: first,
        });
        let (_, _, rgba_a) = renderer_a
            .render_scene_to_pixels_at(&scene_a, size(DevicePixels(2), DevicePixels(2)))
            .expect("render a");
        assert!(rgba_a[3] > 200, "frame from device A should render");

        let mut scene_b = Scene::default();
        scene_b.insert_primitive(PaintSurface {
            order: 0,
            bounds,
            content_mask: ContentMask { bounds },
            source: second,
        });
        let (_, _, rgba_b) = renderer_b
            .render_scene_to_pixels_at(&scene_b, size(DevicePixels(2), DevicePixels(2)))
            .expect("render b");
        assert!(rgba_b[3] > 200, "frame from device B should render");
    }
}
