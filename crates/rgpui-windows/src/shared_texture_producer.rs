//! 真实视频纹理生产者：把动画像素写进 D3D11 纹理，交给 `SurfaceProducer` seam。
//!
//! 两种生产者对应 S3 的两条路径：
//! - [`SharedTextureVideoProducer`]：独立 D3D11 设备 → 共享纹理 → `GetSharedHandle` →
//!   渲染器 `OpenSharedResource`（跨设备导入，Windows 上第一个真实生产者）。
//! - [`BorrowedTextureVideoProducer`]：paint 期经 `Window::with_render_device` 借到窗口
//!   自己的 D3D11 设备 → 在该设备上建**普通**纹理 → `new_local_texture` 标志 → 渲染器
//!   跳过 `OpenSharedResource` 直接建 SRV（S2 生产者侧 + S3 同设备快路径）。
//!
//! 设计边界（诚实口径，见 docs/TODO.md S3）：
//! - 内容是 CPU 合成的动画像素（滚动彩条），**不是**真解码器输出；ffmpeg/VAAPI 解码线程
//!   仍属 TODO S7「待接真实解码器」。两者验证的都是生产者→帧描述→导入→绘制链路。
//! - 跨设备生产者不用 fence（写入在提交前完成，`fence_value=0`，跨设备靠 `Flush()`）；
//!   借用设备生产者与渲染器共用同一设备 / 即时上下文，命令天然有序，也无需 fence。
//! - 各自持有固定 [`SLOT_COUNT`] 张纹理轮转：写入第 N+1 张时不去动 GPU 可能仍在采样的
//!   第 N 张。纹理所有权始终在生产者，渲染器导入时另取 COM 强引用。
//!   因此不接 `SurfaceFramePool` 的租约——那条路要等渲染器提交完成回调（尚未实现）。

use std::any::Any;
use std::time::Instant;

use anyhow::{Context, Result};
use rgpui::{
    DevicePixels, PlaybackClock, SharedTextureFrame, Size, SurfaceProducer, SurfaceSource,
};

use crate::WindowsRenderDevice;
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
        let width = self.width as usize;
        let height = self.height as usize;
        fill_animation_pixels(&mut self.pixels, width, height, self.frame_index);

        let slot = &self.slots[slot_index];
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

/// 滚动彩条动画：两种生产者共用的确定性像素源。
///
/// 全部整数运算，便于读回断言（x=8,y=2,phase=0 是橙色而非黑 / 白）。
fn fill_animation_pixels(pixels: &mut [u8], width: usize, height: usize, phase: u64) {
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
            pixels[offset] = bb;
            pixels[offset + 1] = gg;
            pixels[offset + 2] = rr;
            pixels[offset + 3] = 255;
        }
    }
}

struct LocalSlot {
    /// 在窗口设备上创建的普通纹理（不带 MISC_SHARED，不能跨设备导入）。
    texture: ID3D11Texture2D,
    /// CPU 可写的暂存纹理。
    staging: ID3D11Texture2D,
}

/// 借用窗口渲染设备产出**同设备**纹理的视频源（TODO S2 生产者侧）。
///
/// 与 [`SharedTextureVideoProducer`] 的差异：
/// - 构造时**不建设备**：纹理在 `Window::with_render_device` 的回调里用借到的
///   `WindowsRenderDevice` 创建；直接调 `next_frame()` 恒为 `None`（没设备可用）。
/// - 产出帧带 `new_local_texture` 标志，`handle` 是 `ID3D11Texture2D` 的 IUnknown
///   指针；渲染器走 C18 快路径，跳过 `OpenSharedResource`。
/// - 生产者持有 3 张纹理的 COM 引用直到槽位被轮换覆盖，覆盖期间渲染器可能仍持有
///   上一帧的强引用（每次导入都 `clone`），因此指针在其被采样期间始终有效。
///
/// 设备丢失 / 换窗口时按 `ID3D11Device` 原始指针检测并重建全部槽位，不 panic。
pub struct BorrowedTextureVideoProducer {
    slots: Vec<LocalSlot>,
    /// 创建槽位时所用设备的原始指针；变化时重建，避免把旧设备纹理标成当前设备 local。
    device_ptr: isize,
    context: Option<ID3D11DeviceContext>,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    clock: PlaybackClock,
    frame_index: u64,
    next_slot: usize,
}

impl BorrowedTextureVideoProducer {
    /// 只记录配置，不创建设备；设备必须由绘制阶段的 `with_render_device` 借出。
    pub fn new(width: u32, height: u32, fps: f32) -> Result<Self> {
        if width == 0 || height == 0 {
            anyhow::bail!("借用设备纹理尺寸必须非零：{width}x{height}");
        }
        Ok(Self {
            slots: Vec::new(),
            device_ptr: 0,
            context: None,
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

    /// 窗口可见性；不可见时不出帧。
    pub fn set_visible(&mut self, visible: bool) {
        self.clock.set_visible(visible);
    }

    /// 节拍观测数据。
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

    /// 槽位必须属于当前借到的设备；设备换了就整批重建。
    fn ensure_slots(&mut self, device: &ID3D11Device) -> Result<()> {
        let raw = device.as_raw() as isize;
        if self.device_ptr == raw && self.slots.len() == SLOT_COUNT {
            return Ok(());
        }
        self.slots.clear();
        for _ in 0..SLOT_COUNT {
            let (texture, staging) = create_texture_pair(device, self.width, self.height, false)?;
            self.slots.push(LocalSlot { texture, staging });
        }
        self.device_ptr = raw;
        Ok(())
    }

    fn write_frame(&mut self, slot_index: usize) -> Result<()> {
        let width = self.width as usize;
        let height = self.height as usize;
        fill_animation_pixels(&mut self.pixels, width, height, self.frame_index);

        let context = self.context.as_ref().context("借出的即时上下文为空")?;
        let slot = &self.slots[slot_index];
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            context
                .Map(&slot.staging, 0, D3D11_MAP_WRITE, 0, Some(&mut mapped))
                .context("Map staging texture")?;
        }
        let row_bytes = width * 4;
        for y in 0..height {
            let src = &self.pixels[y * row_bytes..(y + 1) * row_bytes];
            let dst_offset = y * (mapped.RowPitch as usize);
            let dst = unsafe {
                std::slice::from_raw_parts_mut((mapped.pData as *mut u8).add(dst_offset), row_bytes)
            };
            dst.copy_from_slice(src);
        }
        unsafe {
            context.Unmap(&slot.staging, 0);
            context.CopySubresourceRegion(&slot.texture, 0, 0, 0, 0, &slot.staging, 0, None);
            // 同设备同上下文：Copy 与后续 draw_surfaces 的采样命令天然有序，
            // 不需要跨设备 Flush，也不需要 fence（legacy 路径才需要）。
        }
        self.frame_index = self.frame_index.wrapping_add(1);
        Ok(())
    }
}

impl SurfaceProducer for BorrowedTextureVideoProducer {
    fn next_frame(&mut self) -> Option<SurfaceSource> {
        // 没有设备就产不出同设备纹理；返回 None 让调用方沿用上一帧。
        None
    }

    fn next_frame_with_device(&mut self, device: &mut dyn Any) -> Option<SurfaceSource> {
        let handle = device.downcast_mut::<WindowsRenderDevice>()?;
        let now = Instant::now();
        if !self.clock.due(now) {
            return None;
        }
        if let Err(err) = self.ensure_slots(&handle.device) {
            log::debug!("借用设备创建纹理失败，沿用上一帧：{err:#}");
            return None;
        }
        self.context = Some(handle.device_context.clone());
        let slot_index = self.next_slot;
        if let Err(err) = self.write_frame(slot_index) {
            log::debug!("写入借用设备纹理失败，沿用上一帧：{err:#}");
            return None;
        }
        self.next_slot = (self.next_slot + 1) % self.slots.len();
        self.clock.mark_presented(now);

        let texture_ptr = self.slots[slot_index].texture.as_raw() as isize;
        Some(SurfaceSource::SharedTexture(
            SharedTextureFrame::new_local_texture(texture_ptr, self.size(), FORMAT.0 as u32),
        ))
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

/// 建一对「采样纹理 + CPU 可写 staging」。`shared=true` 导出 legacy 共享句柄供
/// 跨设备导入；`shared=false` 产出只能在当前设备上采样的 local 纹理（C18 快路径）。
fn create_texture_pair(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    shared: bool,
) -> Result<(ID3D11Texture2D, ID3D11Texture2D)> {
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
        MiscFlags: if shared {
            D3D11_RESOURCE_MISC_SHARED.0 as u32
        } else {
            0
        },
    };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }.context("创建纹理失败")?;
    let texture: ID3D11Texture2D = texture.context("纹理为空")?;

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

    Ok((texture, staging))
}

fn create_slot(device: &ID3D11Device, width: u32, height: u32) -> Result<Slot> {
    let (texture, staging) = create_texture_pair(device, width, height, true)?;
    let dxgi: IDXGIResource = texture.cast().context("共享纹理转 IDXGIResource 失败")?;
    let handle = unsafe { dxgi.GetSharedHandle() }.context("导出 DXGI 共享句柄失败")?;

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
    #[cfg(feature = "gpu-tests")]
    use crate::gpu_test_support::{report_skip, skip_if_no_gpu, warp_device};
    #[cfg(feature = "gpu-tests")]
    use std::time::Duration;

    #[cfg(feature = "gpu-tests")]
    #[test]
    fn producer_emits_frames_on_beat_and_pauses() {
        if skip_if_no_gpu("producer_emits_frames_on_beat_and_pauses") {
            return;
        }
        let mut producer =
            SharedTextureVideoProducer::new(16, 16, 30.0).expect("WARP 可用时 producer 应能构造");

        // 首帧立即出。
        let first = producer.next_frame().expect("首帧应立即产出");
        let SurfaceSource::SharedTexture(frame) = first else {
            panic!("expected SharedTexture");
        };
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
        let SurfaceSource::SharedTexture(frame2) = second else {
            panic!("expected SharedTexture");
        };
        assert_eq!(frame2.size, frame.size);
        assert_eq!(producer.stats().frames, 2);
    }

    #[test]
    fn producer_rejects_zero_size() {
        assert!(SharedTextureVideoProducer::new(0, 16, 30.0).is_err());
        assert!(SharedTextureVideoProducer::new(16, 0, 30.0).is_err());
    }

    #[cfg(feature = "gpu-tests")]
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
    #[cfg(feature = "gpu-tests")]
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
    #[cfg(feature = "gpu-tests")]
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

    /// S2 生产者侧正向证据：借到窗口设备后真的在该设备上建纹理、写入真实像素，
    /// 并产出 local 标志帧。读回 x=8,y=2 的橙色可证伪「空壳纹理 / 全黑填充」。
    #[cfg(feature = "gpu-tests")]
    #[test]
    fn borrowed_device_producer_emits_local_texture_with_real_pixels() {
        if skip_if_no_gpu("borrowed_device_producer_emits_local_texture_with_real_pixels") {
            return;
        }
        let Some((device, context)) = warp_device() else {
            report_skip(
                "borrowed_device_producer_emits_local_texture_with_real_pixels",
                "WARP 设备无法创建，跳过借用生产者验证",
            );
            return;
        };
        let mut producer =
            BorrowedTextureVideoProducer::new(16, 16, 30.0).expect("尺寸合法时借用生产者应能构造");

        // 没有设备 / 类型不匹配都必须安全降级，返回 None 而不是 panic 或假帧。
        assert!(
            producer.next_frame().is_none(),
            "没有借到设备时不应凭空产出同设备纹理"
        );
        let mut wrong_type = 42u32;
        let erased_wrong: &mut dyn Any = &mut wrong_type;
        assert!(
            producer.next_frame_with_device(erased_wrong).is_none(),
            "downcast 到错误类型应安全返回 None"
        );

        let mut handle = WindowsRenderDevice {
            device: device.clone(),
            device_context: context.clone(),
        };
        let erased: &mut dyn Any = &mut handle;
        let Some(SurfaceSource::SharedTexture(frame)) = producer.next_frame_with_device(erased)
        else {
            panic!("借到设备后首帧应立即产出");
        };
        assert!(
            frame.is_local_texture(),
            "借用设备生产者必须产出 local 标志帧"
        );
        assert_ne!(frame.handle, 0, "纹理指针应有效");
        assert_eq!(frame.size, producer.size());
        assert_eq!(frame.format, FORMAT.0 as u32);
        assert_eq!(producer.stats().frames, 1);

        let px = readback_pixel(&device, &context, &producer.slots[0].texture, 8, 2);
        assert_eq!(
            px,
            (50, 150, 245, 255),
            "借用设备写出的像素应是橙色 BGRA（不是黑 / 白填充）"
        );
    }

    /// 换设备时槽位必须重建：旧设备的纹理标成新设备 local 是 unsafe 契约违约。
    #[cfg(feature = "gpu-tests")]
    #[test]
    fn borrowed_device_producer_rebuilds_when_device_changes() {
        if skip_if_no_gpu("borrowed_device_producer_rebuilds_when_device_changes") {
            return;
        }
        let Some((first_device, first_context)) = warp_device() else {
            report_skip(
                "borrowed_device_producer_rebuilds_when_device_changes",
                "第一个 WARP 设备无法创建，跳过设备切换验证",
            );
            return;
        };
        let Some((second_device, second_context)) = warp_device() else {
            report_skip(
                "borrowed_device_producer_rebuilds_when_device_changes",
                "第二个 WARP 设备无法创建，跳过设备切换验证",
            );
            return;
        };
        let mut producer = BorrowedTextureVideoProducer::new(16, 16, 1000.0)
            .expect("尺寸合法时借用生产者应能构造");

        let mut first_handle = WindowsRenderDevice {
            device: first_device,
            device_context: first_context,
        };
        let erased_first: &mut dyn Any = &mut first_handle;
        let Some(SurfaceSource::SharedTexture(first_frame)) =
            producer.next_frame_with_device(erased_first)
        else {
            panic!("第一个设备应能产出首帧");
        };

        std::thread::sleep(Duration::from_millis(3));
        let mut second_handle = WindowsRenderDevice {
            device: second_device.clone(),
            device_context: second_context.clone(),
        };
        let erased_second: &mut dyn Any = &mut second_handle;
        let Some(SurfaceSource::SharedTexture(second_frame)) =
            producer.next_frame_with_device(erased_second)
        else {
            panic!("切换设备后应继续出帧");
        };
        assert_ne!(
            first_frame.handle, second_frame.handle,
            "换设备必须重建纹理，不能沿用旧设备的指针"
        );
        assert_eq!(producer.device_ptr, second_device.as_raw() as isize);

        // 从产出帧携带的 local 指针读回：同时验证指针指向的正是刚写的那张纹理。
        let raw = second_frame.handle as *mut core::ffi::c_void;
        let borrowed = unsafe { ID3D11Texture2D::from_raw_borrowed(&raw) }
            .expect("产出帧的 local 纹理指针应有效");
        let px = readback_pixel(&second_device, &second_context, borrowed, 8, 2);
        assert_eq!(px, (50, 150, 245, 255), "新设备纹理仍应写出真实像素");
    }
}
