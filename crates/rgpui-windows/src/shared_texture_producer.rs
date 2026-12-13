//! 真实视频纹理生产者：把动画像素写进 DXGI 共享纹理，交给 `SurfaceProducer` seam。
//!
//! 这是 Windows 上第一个**真实**的 `SurfaceProducer` 实现（此前只有单测里手造的帧）。
//! 它存在的意义是把 S3 的导入链路从「合成帧能画」推进到「有生产者持续供帧」：
//! 独立 D3D11 设备 → 共享纹理 → `GetSharedHandle` → `SharedTextureFrame` → 渲染器 `OpenSharedResource`。
//!
//! 设计边界（诚实口径，见 docs/TODO.md S3）：
//! - 内容是 CPU 合成的动画像素（滚动彩条），**不是**真解码器输出；ffmpeg/VAAPI 解码线程
//!   仍属 TODO S7「待接真实解码器」。它验证的是 S3 的生产者→句柄→导入→绘制链路。
//! - 生产者设备与渲染器设备**分离**（各自建设备），走的是 S3 的跨设备导入路径；
//!   也因此不用 fence（帧率由窗口合成节奏保证，写入在提交前完成，`fence_value=0`）。
//! - 持有固定 [`SLOT_COUNT`] 张共享纹理轮转：写入第 N+1 张时不去动 GPU 可能仍在采样的第 N 张。
//!   渲染器逐帧 `OpenSharedResource` 拿新引用、帧末释放；句柄所有权始终在生产者的纹理里，
//!   因此不接 `SurfaceFramePool` 的租约——那条路要等渲染器提交完成回调（尚未实现）。

use std::time::Instant;

use anyhow::{Context, Result};
use rgpui::{
    DevicePixels, PlaybackClock, SharedTextureFrame, Size, SurfaceProducer, SurfaceSource,
};
use windows::Win32::{
    Foundation::HMODULE,
    Graphics::{
        Direct3D::D3D_DRIVER_TYPE_WARP,
        Direct3D11::{
            D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_WRITE, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            D3D11_MAP_WRITE, D3D11_MAPPED_SUBRESOURCE, D3D11_RESOURCE_MISC_SHARED,
            D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
            D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
        },
        Dxgi::{
            Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
            IDXGIResource,
        },
    },
};
use windows::core::Interface as _;

/// 轮转纹理数：3 张容下「正在写」「GPU 采样中」「上一帧仍被引用」。
const SLOT_COUNT: usize = 3;
/// BGRA8，与渲染器 `RENDER_TARGET_FORMAT` 一致。
const FORMAT: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT = DXGI_FORMAT_B8G8R8A8_UNORM;

struct Slot {
    /// 共享纹理（生产者持有，句柄在此纹理存活期间有效）。
    texture: ID3D11Texture2D,
    /// CPU 可写的暂存纹理，用于写入动画像素。
    staging: ID3D11Texture2D,
    /// `IDXGIResource::GetSharedHandle` 导出的 legacy DXGI 共享句柄。
    handle: isize,
}

/// 动画视频帧生产者。
///
/// 每帧按 [`PlaybackClock`] 节拍产出一张滚动彩条纹理；不可见 / 暂停时返回 `None`
/// （沿用上一帧），与真实解码器「按墙钟出帧」的语义一致。
pub struct SharedTextureVideoProducer {
    context: ID3D11DeviceContext,
    slots: Vec<Slot>,
    width: u32,
    height: u32,
    /// BGRA 像素暂存，避免每帧分配。
    pixels: Vec<u8>,
    clock: PlaybackClock,
    /// 已写出的帧序号，驱动动画相位。
    frame_index: u64,
    /// 下一个要写的槽位。
    next_slot: usize,
}

impl SharedTextureVideoProducer {
    /// 用 WARP 软件设备构造，尺寸为物理像素，帧率交给节拍器。
    ///
    /// 选 WARP 而不是硬件设备：CI 的 Windows runner 无独显也能跑，且跨设备导入路径
    /// 与真实生产者（解码器设备）更接近。建不出 WARP 设备时返回错误，由调用方降级。
    pub fn new(width: u32, height: u32, fps: f32) -> Result<Self> {
        if width == 0 || height == 0 {
            anyhow::bail!("共享纹理尺寸必须非零：{width}x{height}");
        }
        let (device, context) = create_warp_device()?;

        let mut slots = Vec::with_capacity(SLOT_COUNT);
        for _ in 0..SLOT_COUNT {
            slots.push(create_slot(&device, width, height)?);
        }

        Ok(Self {
            context,
            slots,
            width,
            height,
            pixels: vec![0u8; (width as usize) * (height as usize) * 4],
            clock: PlaybackClock::with_fps(fps),
            frame_index: 0,
            next_slot: 0,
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

    /// 窗口可见性；不可见时不出帧，避免写没人采样的纹理。
    pub fn set_visible(&mut self, visible: bool) {
        self.clock.set_visible(visible);
    }

    /// 节拍观测数据（供 demo 显示帧率 / 迟到统计）。
    pub fn stats(&self) -> rgpui::PlaybackStats {
        self.clock.stats()
    }

    /// 纹理的物理尺寸。
    pub fn size(&self) -> Size<DevicePixels> {
        size(
            DevicePixels(self.width as i32),
            DevicePixels(self.height as i32),
        )
    }

    /// 写下一帧动画像素到指定槽位。
    fn write_frame(&mut self, slot_index: usize) -> Result<()> {
        let slot = &self.slots[slot_index];
        let width = self.width as usize;
        let height = self.height as usize;
        let phase = self.frame_index;

        // 滚动彩条：横向 8 条色带，随时间向下滚动；叠加一列移动的高亮竖条。
        // 全部整数运算，确定性，便于读回断言。
        let band_height = (height / 8).max(1);
        let stripe_x = ((phase as usize) * 3) % width.max(1);
        for y in 0..height {
            let band = ((y + phase as usize) / band_height) % 8;
            let (r, g, b): (u8, u8, u8) = match band {
                0 => (230, 60, 70),
                1 => (245, 150, 50),
                2 => (235, 220, 70),
                3 => (90, 200, 110),
                4 => (60, 190, 210),
                5 => (70, 110, 230),
                6 => (160, 90, 220),
                _ => (225, 100, 180),
            };
            for x in 0..width {
                let highlight = x.abs_diff(stripe_x) < 4;
                let (rr, gg, bb) = if highlight {
                    (255, 255, 255)
                } else {
                    (r, g, b)
                };
                let offset = (y * width + x) * 4;
                // BGRA 内存布局。
                self.pixels[offset] = bb;
                self.pixels[offset + 1] = gg;
                self.pixels[offset + 2] = rr;
                self.pixels[offset + 3] = 255;
            }
        }

        // Map staging → 写像素 → Unmap → Copy 到共享纹理。
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.context
                .Map(&slot.staging, 0, D3D11_MAP_WRITE, 0, Some(&mut mapped))
                .context("Map staging texture")?;
        }
        let row_bytes = width * 4;
        for y in 0..height {
            let src = &self.pixels[y * row_bytes..(y + 1) * row_bytes];
            let dst_offset = y * (mapped.RowPitch as usize);
            // staging 的 RowPitch 通常等于行字节数（BGRA8 四字节对齐），但按实际 pitch 写更稳。
            let dst = unsafe {
                std::slice::from_raw_parts_mut((mapped.pData as *mut u8).add(dst_offset), row_bytes)
            };
            dst.copy_from_slice(src);
        }
        unsafe {
            self.context.Unmap(&slot.staging, 0);
            self.context
                .CopySubresourceRegion(&slot.texture, 0, 0, 0, 0, &slot.staging, 0, None);
            // 跨设备共享：必须 Flush 提交写入，另一个设备 OpenSharedResource 才能读到新像素。
            // 不 Flush 时命令可能还留在生产者设备的队列里，导入方读到的是旧内容（全 0）。
            let _ = self.context.Flush();
        }
        self.frame_index = self.frame_index.wrapping_add(1);
        Ok(())
    }
}

impl SurfaceProducer for SharedTextureVideoProducer {
    fn next_frame(&mut self) -> Option<SurfaceSource> {
        let now = Instant::now();
        if !self.clock.due(now) {
            return None;
        }

        let slot_index = self.next_slot;
        if let Err(err) = self.write_frame(slot_index) {
            // 写帧失败不能让整帧渲染失败（否则窗口白屏）；记日志并沿用上一帧。
            log::debug!("写入共享纹理帧失败，沿用上一帧：{err:#}");
            return None;
        }
        self.next_slot = (self.next_slot + 1) % self.slots.len();
        self.clock.mark_presented(now);

        let frame =
            SharedTextureFrame::new(self.slots[slot_index].handle, self.size(), FORMAT.0 as u32);
        Some(SurfaceSource::SharedTexture(frame))
    }
}

/// 创建 WARP 软件 D3D11 设备，供生产者构造与 GPU 测试共用（见 `gpu_test_support`）。
pub(crate) fn create_warp_device() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let mut device: Option<ID3D11Device> = None;
    let mut device_context: Option<ID3D11DeviceContext> = None;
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
            Some(&mut device_context),
        )
    }
    .context("创建 WARP D3D11 设备失败")?;
    Ok((
        device.context("D3D11 设备为空")?,
        device_context.context("D3D11 设备上下文为空")?,
    ))
}

fn create_slot(device: &ID3D11Device, width: u32, height: u32) -> Result<Slot> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: FORMAT,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: D3D11_RESOURCE_MISC_SHARED.0 as u32,
    };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }
        .context("创建共享纹理失败")?;
    let texture: ID3D11Texture2D = texture.context("共享纹理为空")?;
    let dxgi: IDXGIResource = texture.cast().context("共享纹理转 IDXGIResource 失败")?;
    let handle = unsafe { dxgi.GetSharedHandle() }.context("导出 DXGI 共享句柄失败")?;

    let staging_desc = D3D11_TEXTURE2D_DESC {
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        MiscFlags: 0,
        ..desc
    };
    let mut staging = None;
    unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut staging)) }
        .context("创建 staging 纹理失败")?;
    let staging: ID3D11Texture2D = staging.context("staging 纹理为空")?;

    Ok(Slot {
        texture,
        staging,
        handle: handle.0 as isize,
    })
}

// 小工具：把 (w, h) 转成 rgpui 的 Size，避免顶层再导入 size 函数带来的命名冲突。
fn size(w: DevicePixels, h: DevicePixels) -> Size<DevicePixels> {
    Size {
        width: w,
        height: h,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu_test_support::{report_skip, skip_if_no_gpu, warp_device};
    use std::time::Duration;

    #[test]
    fn producer_emits_frames_on_beat_and_pauses() {
        if skip_if_no_gpu("producer_emits_frames_on_beat_and_pauses") {
            return;
        }
        let mut producer =
            SharedTextureVideoProducer::new(16, 16, 30.0).expect("WARP 可用时 producer 应能构造");

        // 首帧立即出。
        let first = producer.next_frame().expect("首帧应立即产出");
        // Windows 上 SurfaceSource 只有 SharedTexture 一个变体，直接解构（let-else 不可达）。
        let SurfaceSource::SharedTexture(frame) = first;
        assert_ne!(frame.handle, 0, "共享句柄应有效");
        assert_eq!(frame.size.width.0, 16);
        assert_eq!(frame.size.height.0, 16);
        assert_eq!(frame.fence_value, 0, "合成源用隐式同步");
        assert_eq!(frame.format, FORMAT.0 as u32);

        // 30fps 下紧接着再问：不该出帧（沿用上一帧）。
        assert!(producer.next_frame().is_none(), "未到节拍不应出新帧");

        // 暂停后也不出帧。
        producer.set_paused(true);
        assert!(producer.next_frame().is_none());
        assert!(producer.is_paused());

        // 恢复后重新对齐，立刻出一帧，且轮换到了另一张纹理。
        producer.set_paused(false);
        let second = producer.next_frame().expect("恢复后应立即产出");
        let SurfaceSource::SharedTexture(frame2) = second;
        assert_eq!(frame2.size, frame.size);
        assert_eq!(producer.stats().frames, 2);
    }

    #[test]
    fn producer_rejects_zero_size() {
        assert!(SharedTextureVideoProducer::new(0, 16, 30.0).is_err());
        assert!(SharedTextureVideoProducer::new(16, 0, 30.0).is_err());
    }

    #[test]
    fn three_slots_rotate_before_reusing() {
        if skip_if_no_gpu("three_slots_rotate_before_reusing") {
            return;
        }
        let mut producer =
            SharedTextureVideoProducer::new(8, 8, 1000.0).expect("WARP 可用时 producer 应能构造");
        // 高频节拍下连续取 3 帧应轮换 3 个不同槽位（句柄不同），第 4 帧才回到第一张。
        let mut handles = Vec::new();
        for _ in 0..3 {
            let Some(SurfaceSource::SharedTexture(frame)) = producer.next_frame() else {
                continue;
            };
            handles.push(frame.handle);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(handles.len() >= 2, "应能连续产出多帧");
        let unique: std::collections::HashSet<_> = handles.iter().collect();
        assert_eq!(unique.len(), handles.len(), "在轮转完一轮前句柄不应重复");
    }

    /// 把一张纹理 Copy 到 staging 并读回指定像素（BGRA）。
    /// 刻意读非高亮区（x=8）：高亮竖条是纯白，读到白色无法区分「真像素」与「纯白填充」。
    fn readback_pixel(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        texture: &ID3D11Texture2D,
        x: usize,
        y: usize,
    ) -> (u8, u8, u8, u8) {
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_USAGE_STAGING,
        };
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: 16,
            Height: 16,
            MipLevels: 1,
            ArraySize: 1,
            Format: FORMAT,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging = None;
        unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut staging)) }
            .expect("staging 应能创建");
        let staging: ID3D11Texture2D = staging.expect("staging 非空");
        unsafe { context.CopySubresourceRegion(&staging, 0, 0, 0, 0, texture, 0, None) };

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .expect("staging 应能 Map 读回");
        }
        let px = unsafe {
            let p = (mapped.pData as *const u8).add(y * mapped.RowPitch as usize + x * 4);
            (
                p.add(0).read(),
                p.add(1).read(),
                p.add(2).read(),
                p.add(3).read(),
            )
        };
        unsafe { context.Unmap(&staging, 0) };
        px
    }

    /// S3 跨设备链路的核心证据：生产者写入的像素能被**另一个** D3D11 设备
    /// 通过 legacy shared handle 打开并读回。同时做同设备读回对照，用于区分
    /// 「写入逻辑错」与「WARP 跨设备共享限制」——这是 A3 证据链要求的反证判据。
    #[test]
    fn cross_device_readback_sees_producer_pixels() {
        use windows::Win32::Foundation::HANDLE;

        if skip_if_no_gpu("cross_device_readback_sees_producer_pixels") {
            return;
        }
        let mut producer =
            SharedTextureVideoProducer::new(16, 16, 30.0).expect("WARP 可用时 producer 应能构造");
        let Some(SurfaceSource::SharedTexture(frame)) = producer.next_frame() else {
            panic!("首帧应产出");
        };

        // 对照 1：同一设备读回生产者刚写的纹理，验证写入逻辑本身正确。
        let producer_device: ID3D11Device =
            unsafe { producer.context.GetDevice() }.expect("应能从 context 取回设备");
        let same_device_px = readback_pixel(
            &producer_device,
            &producer.context,
            &producer.slots[0].texture,
            8,
            2,
        );

        // 对照 2：第二个独立 WARP 设备，通过 shared handle 导入后读回。
        let Some((device, context)) = warp_device() else {
            report_skip(
                "cross_device_readback_sees_producer_pixels",
                "第二个 WARP 设备无法创建，跳过跨设备对照",
            );
            return;
        };
        let mut imported: Option<ID3D11Texture2D> = None;
        unsafe {
            device.OpenSharedResource(
                HANDLE(frame.handle as *mut core::ffi::c_void),
                &mut imported,
            )
        }
        .expect("跨设备打开共享纹理应成功");
        let imported: ID3D11Texture2D = imported.expect("导入纹理非空");
        let other_device_px = readback_pixel(&device, &context, &imported, 8, 2);

        eprintln!("像素对照（BGRA）：同设备 {same_device_px:?} / 跨设备 {other_device_px:?}");

        // 写入逻辑必须正确：x=8,y=2 在 phase=0 时是调色板 band 1 的橙色
        // RGB (245,150,50) → 内存 BGRA (50,150,245,255)。既不是黑也不是白——
        // 纯白高亮在 x=0，读这里才能证伪「全白填充」这种假通过。
        assert_eq!(
            same_device_px,
            (50, 150, 245, 255),
            "写入像素应是预期的橙色 BGRA"
        );

        // S3 核心断言：跨设备读回与同设备一致。
        assert_eq!(
            other_device_px, same_device_px,
            "跨设备导入读回应与同设备一致（S3 导入链路）"
        );
    }
}
