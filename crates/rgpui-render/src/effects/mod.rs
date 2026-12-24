//! 离屏渲染（RTT）后处理链：对 RGBA8 帧执行模糊、Bloom、色差、调色、色调映射、
//! W3C 混合模式叠加、锐化、噪点与溶解，再经 [`gpu::GpuContext`] 上传到同设备离屏纹理、
//! 通过 `surface()` 贴回窗口。
//!
//! 这一层是 [`gpu`] 之上的纯像素管线，不引入新依赖，也不修改 `rgpui` 核心渲染管线：
//! - 无 `gpu` feature 时仍可使用 [`EffectChain`] 处理任意 RGBA8 缓冲（含无头测试）；
//! - 开启 `gpu` feature（默认）后可用 [`EffectSurface`] 直接把后处理结果呈现到窗口；
//! - 不支持 `with_render_device` 的平台（macOS / iOS / Web / TUI）由调用方降级为静态
//!   CPU 图元或 [`SvgPath`] 的普通发光路径，不会 panic。
//!
//! # 当前实现与边界
//!
//! 模糊采用**可分离滑动窗口盒式模糊**（`BlurQuality` 控制 1/2/3 次迭代，中心极限定理下
//! 逼近高斯），计算复杂度与半径无关，适合每帧动画；Bloom 在阈值提取后复用同一模糊核。
//! 所有涉及邻域采样的效果都在**预乘 Alpha** 空间计算，避免透明边缘出现黑边。
//! 本模块处理的是调用方提供的 RGBA8 图像；`SvgPath` 大半径发光自动重定向到 RTT 需要
//! 核心提供离屏渲染目标 API，当前未做（roadmap P1 后续项）。
//!
//! # 示例（元素绘制阶段）
//!
//! ```text
//! use rgpui::prelude::*;
//! use rgpui_render::effects::{Effect, EffectSurface};
//!
//! fn paint_post(window: &mut Window, bounds: Bounds<Pixels>, source_rgba: &[u8]) {
//!     let Some(surface) = EffectSurface::from_window(window, 256, 192) else {
//!         return; // 当前后端不支持借设备：降级
//!     };
//!     // 实际用法把 surface 保存在视图状态中跨帧复用，避免每帧重建纹理与缓冲池
//!     let mut surface = surface;
//!     let _ = surface.render(window, bounds, source_rgba, &[
//!         Effect::Bloom { threshold: 0.5, intensity: 0.9, radius: 6.0 },
//!         Effect::Vignette { strength: 0.4 },
//!     ]);
//! }
//! ```

use std::error::Error;
use std::fmt;

pub use crate::lottie::LottieBlendMode as BlendMode;
use crate::lottie::{composite_premultiplied, premultiply};

#[cfg(feature = "gpu")]
use crate::gpu::{GpuContext, GpuTexture};
#[cfg(feature = "gpu")]
use rgpui::{Bounds, Pixels, Window};
#[cfg(feature = "gpu")]
use std::any::Any;

/// 离屏缓冲池上限（防止动画帧长期持有过多暂存缓冲）。
const MAX_POOL_BUFFERS: usize = 8;

/// 盒式模糊迭代次数档位：多次迭代逼近高斯分布。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BlurQuality {
    /// 1 次盒式模糊，开销最低。
    Fast,
    /// 2 次盒式模糊，默认推荐。
    #[default]
    Balanced,
    /// 3 次盒式模糊，边缘最柔和。
    High,
}

impl BlurQuality {
    /// 该档位的盒式模糊迭代次数。
    pub fn passes(self) -> usize {
        match self {
            Self::Fast => 1,
            Self::Balanced => 2,
            Self::High => 3,
        }
    }
}

/// 色调映射曲线：把曝光后的线性场景亮度压缩到 `0.0..=1.0` 显示范围。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToneMapCurve {
    /// Reinhard：`x / (1 + x)`，温和压缩、无肩部过曝突变。
    #[default]
    Reinhard,
    /// Jim Hejl / Richard Burgess-Dawson 电影曲线：暗部对比更扎实。
    Filmic,
    /// Narkowicz ACES 拟合：高光过渡自然，适合 Bloom 之后使用。
    Aces,
}

/// 单个后处理效果。
///
/// 颜色与强度参数均为线性直观数值：`threshold` / `progress` / `strength` 属于 `0.0..=1.0`，
/// `radius` / `offset` 为物理像素；超出范围的值会被钳制，不 panic。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Effect {
    /// 可分离盒式近似高斯模糊（在预乘 Alpha 空间处理）。
    Blur {
        /// 模糊半径（物理像素），0 表示无效果。
        radius: f32,
        /// 质量档位（迭代次数）。
        quality: BlurQuality,
    },
    /// 亮部提取 + 模糊 + 叠加，模拟泛光。
    Bloom {
        /// 亮度阈值（0.0..=1.0），高于阈值的像素贡献泛光。
        threshold: f32,
        /// 泛光叠加强度（0.0..=2.0）。
        intensity: f32,
        /// 泛光模糊半径（物理像素）。
        radius: f32,
    },
    /// 水平色差：红通道右移、蓝通道左移，绿通道不动。
    ChromaticAberration {
        /// 偏移量（物理像素，内部钳制到 `0.0..=64.0`）。
        offset: f32,
    },
    /// 曝光 / 对比度 / 饱和度调色。
    ColorGrade {
        /// 曝光倍率（1.0 为中性，内部钳制到 `0.0..=4.0`）。
        exposure: f32,
        /// 对比度倍率（1.0 为中性，内部钳制到 `0.0..=3.0`）。
        contrast: f32,
        /// 饱和度倍率（1.0 为中性，0.0 为灰度，内部钳制到 `0.0..=3.0`）。
        saturation: f32,
    },
    /// 色调映射：输入 RGBA8 视为线性场景亮度，经曝光与曲线压缩后以 sRGB 输出（Alpha 不变）。
    ToneMap {
        /// 曝光倍率（1.0 为中性，内部钳制到 `0.0..=8.0`）。
        exposure: f32,
        /// 压缩曲线。
        curve: ToneMapCurve,
    },
    /// 以纯色层按 W3C 混合模式叠加到当前帧（复用 Lottie 的 16 种混合公式）。
    BlendColor {
        /// 叠加色（直通 RGBA8，Alpha 决定覆盖强度）。
        color: [u8; 4],
        /// 混合模式。
        mode: BlendMode,
        /// 叠加层整体不透明度（0.0..=1.0）。
        opacity: f32,
    },
    /// 3×3 反锐化掩膜（在预乘 Alpha 空间提取高频并叠回），增强边缘清晰度。
    Sharpen {
        /// 锐化强度（0.0 为无效果，内部钳制到 `0.0..=2.0`）。
        strength: f32,
    },
    /// 沿指定角度扫过的斜向高光带（扫光按钮/卡片流光），只提亮非透明像素。
    Sweep {
        /// 高光带中心位置（0.0 起点 → 1.0 终点，超出范围钳制）。
        offset: f32,
        /// 扫光行进方向角度（度，0 为左→右，45 为左上→右下）。
        angle_deg: f32,
        /// 光带半宽（相对画幅，内部钳制到 `0.01..=0.5`）。
        width: f32,
        /// 高光强度（0.0..=2.0）。
        intensity: f32,
        /// 高光颜色（RGBA8，仅使用 RGB）。
        color: [u8; 4],
    },
    /// 确定性逐像素噪点（同一 `seed` 输出稳定）。
    Noise {
        /// 噪点强度（0.0..=1.0）。
        strength: f32,
        /// 噪声种子。
        seed: u32,
    },
    /// 基于确定性噪声的溶解转场（`progress` 为已溶解比例）。
    Dissolve {
        /// 溶解进度（0.0 完整显示，1.0 全部溶解）。
        progress: f32,
        /// 溶解边缘发光带宽度（0.0..=0.25）。
        edge_width: f32,
        /// 溶解边缘颜色（RGBA8）。
        edge_color: [u8; 4],
    },
    /// 径向暗角。
    Vignette {
        /// 暗角强度（0.0..=1.0）。
        strength: f32,
    },
}

/// 后处理链的错误类型。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EffectError {
    /// 输入像素长度与链尺寸不符。
    InvalidPixelLength {
        /// 期望的 RGBA8 字节数。
        expected: usize,
        /// 实际字节数。
        actual: usize,
    },
    /// 离屏纹理尺寸非法（宽或高为 0 / 过大）。
    InvalidSize,
    /// 上传 GPU 纹理失败（需 `gpu` feature）。
    #[cfg(feature = "gpu")]
    Gpu(String),
    /// 当前窗口没有可借出的 GPU 设备（需 `gpu` feature）。
    #[cfg(feature = "gpu")]
    NoGpuDevice,
}

impl fmt::Display for EffectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPixelLength { expected, actual } => {
                write!(f, "RGBA8 像素长度不符：期望 {expected}，实际 {actual}")
            }
            Self::InvalidSize => write!(f, "离屏后处理尺寸非法"),
            #[cfg(feature = "gpu")]
            Self::Gpu(message) => write!(f, "上传离屏纹理失败：{message}"),
            #[cfg(feature = "gpu")]
            Self::NoGpuDevice => write!(f, "当前窗口没有可借出的 GPU 设备"),
        }
    }
}

impl Error for EffectError {}

/// 离屏后处理链：复用内部 RGBA8 缓冲池，对一帧依次应用多个效果。
///
/// 缓冲池在尺寸不变时跨帧复用，避免每帧重新分配多张全屏图像；`output()` 返回最近一帧
/// 的处理结果，可用于调试或手工上传。
#[derive(Debug)]
pub struct EffectChain {
    width: u32,
    height: u32,
    /// 可复用的暂存 RGBA8 缓冲。
    pool: Vec<Vec<u8>>,
    /// 最近一帧的输出缓冲（下一帧直接复用，避免一次拷贝）。
    output: Option<Vec<u8>>,
}

impl EffectChain {
    /// 创建指定物理尺寸的后处理链。
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pool: Vec::new(),
            output: None,
        }
    }

    /// 链宽度（物理像素）。
    pub fn width(&self) -> u32 {
        self.width
    }

    /// 链高度（物理像素）。
    pub fn height(&self) -> u32 {
        self.height
    }

    /// 调整链尺寸；尺寸变化时清空已缓存的输出并保留可复用的缓冲容量。
    pub fn resize(&mut self, width: u32, height: u32) {
        if self.width != width || self.height != height {
            self.width = width;
            self.height = height;
            self.output = None;
        }
    }

    /// 当前池中暂存的缓冲数量（用于诊断与验证复用）。
    pub fn pooled_buffers(&self) -> usize {
        self.pool.len()
    }

    /// 最近一帧的处理结果（未处理任何帧时为 `None`）。
    pub fn output(&self) -> Option<&[u8]> {
        self.output.as_deref()
    }

    /// 对 `source` 依次应用 `effects`，返回内部输出缓冲的借用。
    ///
    /// `source` 长度必须恰为 `width * height * 4`；`effects` 为空时直接返回 `source`。
    pub fn apply<'a>(
        &'a mut self,
        source: &'a [u8],
        effects: &[Effect],
    ) -> Result<&'a [u8], EffectError> {
        let expected = self.expected_len()?;
        if source.len() != expected {
            return Err(EffectError::InvalidPixelLength {
                expected,
                actual: source.len(),
            });
        }
        if effects.is_empty() {
            self.output = None;
            return Ok(source);
        }

        // 复用上一帧的输出缓冲作为本帧起点，避免额外一次全帧分配。
        let mut current = self
            .output
            .take()
            .unwrap_or_else(|| self.take_buffer(expected));
        current.clear();
        current.extend_from_slice(source);

        for effect in effects {
            let mut next = self.take_buffer(expected);
            self.apply_one(*effect, &current, &mut next);
            self.put_buffer(current);
            current = next;
        }

        self.output = Some(current);
        Ok(self.output.as_deref().expect("刚写入输出缓冲"))
    }

    /// 期望的 RGBA8 字节数。
    fn expected_len(&self) -> Result<usize, EffectError> {
        let len = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or(EffectError::InvalidSize)?;
        if len == 0 {
            return Err(EffectError::InvalidSize);
        }
        Ok(len)
    }

    /// 从缓冲池取一张容量足够的缓冲，池空时新建。
    fn take_buffer(&mut self, len: usize) -> Vec<u8> {
        if let Some(index) = self.pool.iter().position(|buf| buf.capacity() >= len) {
            return self.pool.remove(index);
        }
        Vec::with_capacity(len)
    }

    /// 归还暂存缓冲（超过池上限时直接释放）。
    fn put_buffer(&mut self, mut buf: Vec<u8>) {
        buf.clear();
        if self.pool.len() < MAX_POOL_BUFFERS {
            self.pool.push(buf);
        }
    }

    /// 执行单个效果，保持输出长度与输入一致。
    fn apply_one(&mut self, effect: Effect, src: &[u8], dst: &mut Vec<u8>) {
        let width = self.width as usize;
        let height = self.height as usize;
        dst.clear();
        dst.resize(src.len(), 0);
        match effect {
            Effect::Blur { radius, quality } => blur_rgba(src, dst, width, height, radius, quality),
            Effect::Bloom {
                threshold,
                intensity,
                radius,
            } => bloom_rgba(src, dst, width, height, threshold, intensity, radius),
            Effect::ChromaticAberration { offset } => {
                chromatic_aberration(src, dst, width, height, offset)
            }
            Effect::ColorGrade {
                exposure,
                contrast,
                saturation,
            } => color_grade(src, dst, exposure, contrast, saturation),
            Effect::ToneMap { exposure, curve } => tone_map(src, dst, exposure, curve),
            Effect::BlendColor {
                color,
                mode,
                opacity,
            } => blend_color(src, dst, color, mode, opacity),
            Effect::Sharpen { strength } => sharpen_rgba(src, dst, width, height, strength),
            Effect::Sweep {
                offset,
                angle_deg,
                width: band_width,
                intensity,
                color,
            } => sweep_rgba(
                src, dst, width, height, offset, angle_deg, band_width, intensity, color,
            ),
            Effect::Noise { strength, seed } => noise_rgba(src, dst, width, height, strength, seed),
            Effect::Dissolve {
                progress,
                edge_width,
                edge_color,
            } => dissolve_rgba(src, dst, width, height, progress, edge_width, edge_color),
            Effect::Vignette { strength } => vignette_rgba(src, dst, width, height, strength),
        }
    }
}

/// 借窗口 GPU 设备与同设备离屏纹理，把后处理链的结果直接呈现到窗口。
///
/// 应保存在视图状态中跨帧复用；绘制阶段调用 [`Self::render`] 完成「后处理 → 上传 →
/// `GpuTexture::paint`」。不支持借设备的平台返回 `None`，调用方应显示降级内容。
#[cfg(feature = "gpu")]
pub struct EffectSurface {
    gpu: Option<GpuContext>,
    texture: Option<GpuTexture>,
    chain: EffectChain,
}

#[cfg(feature = "gpu")]
impl EffectSurface {
    /// 在绘制阶段借窗口设备并创建离屏纹理；不支持的平台返回 `None`。
    pub fn from_window(window: &mut Window, width: u32, height: u32) -> Option<Self> {
        let gpu = GpuContext::from_window(window)?;
        let texture = gpu.create_texture(width, height).ok()?;
        Some(Self {
            gpu: Some(gpu),
            texture: Some(texture),
            chain: EffectChain::new(width, height),
        })
    }

    /// 从类型擦除的设备句柄构造（供 `with_render_device` 回调与测试使用）。
    pub fn from_render_device(device: &mut dyn Any, width: u32, height: u32) -> Option<Self> {
        let gpu = GpuContext::from_render_device(device)?;
        let texture = gpu.create_texture(width, height).ok()?;
        Some(Self {
            gpu: Some(gpu),
            texture: Some(texture),
            chain: EffectChain::new(width, height),
        })
    }

    /// 当前后端名称（`"d3d11"` / `"wgpu"`）。
    pub fn backend_name(&self) -> Option<&'static str> {
        self.gpu.as_ref().map(GpuContext::backend_name)
    }

    /// 内部后处理链的只读引用。
    pub fn chain(&self) -> &EffectChain {
        &self.chain
    }

    /// 内部后处理链的可变引用（调整尺寸后下次 [`Self::render`] 会重建纹理）。
    pub fn chain_mut(&mut self) -> &mut EffectChain {
        &mut self.chain
    }

    /// 仅执行后处理并返回 RGBA8 结果（不上传 GPU，便于测试与手工合成）。
    pub fn frame_rgba<'a>(
        &'a mut self,
        source: &'a [u8],
        effects: &[Effect],
    ) -> Result<&'a [u8], EffectError> {
        self.chain.apply(source, effects)
    }

    /// 执行后处理、上传到离屏纹理并按 `bounds` 贴回窗口。
    pub fn render(
        &mut self,
        window: &mut Window,
        bounds: Bounds<Pixels>,
        source: &[u8],
        effects: &[Effect],
    ) -> Result<(), EffectError> {
        let Self {
            gpu,
            texture,
            chain,
        } = self;
        let (chain_width, chain_height) = (chain.width(), chain.height());
        let pixels = chain.apply(source, effects)?;
        let Some(gpu) = gpu.as_ref() else {
            return Err(EffectError::NoGpuDevice);
        };
        // 尺寸变化时重建同设备纹理，保证上传长度与纹理一致。
        if texture
            .as_ref()
            .is_none_or(|tex| tex.width() != chain_width || tex.height() != chain_height)
        {
            *texture = Some(
                gpu.create_texture(chain_width, chain_height)
                    .map_err(|err| EffectError::Gpu(err.to_string()))?,
            );
        }
        let texture = texture.as_ref().expect("纹理已创建");
        gpu.upload_rgba(texture, pixels)
            .map_err(|err| EffectError::Gpu(err.to_string()))?;
        texture.paint(window, bounds);
        Ok(())
    }
}

/// 把紧凑 RGBA8 转为预乘 Alpha（0..=255 整数，保留 8 位精度）。
fn to_premultiplied(buf: &mut [u8]) {
    for pixel in buf.chunks_exact_mut(4) {
        let a = pixel[3] as u16;
        pixel[0] = ((pixel[0] as u16 * a + 127) / 255) as u8;
        pixel[1] = ((pixel[1] as u16 * a + 127) / 255) as u8;
        pixel[2] = ((pixel[2] as u16 * a + 127) / 255) as u8;
    }
}

/// 把预乘 Alpha 还原为直通 RGBA8。
fn from_premultiplied(buf: &mut [u8]) {
    for pixel in buf.chunks_exact_mut(4) {
        let a = pixel[3] as u32;
        if a == 0 {
            pixel[0] = 0;
            pixel[1] = 0;
            pixel[2] = 0;
            continue;
        }
        let factor = 255.0 / a as f32;
        pixel[0] = (pixel[0] as f32 * factor).round().min(255.0) as u8;
        pixel[1] = (pixel[1] as f32 * factor).round().min(255.0) as u8;
        pixel[2] = (pixel[2] as f32 * factor).round().min(255.0) as u8;
    }
}

/// 可分离盒式模糊：预乘 Alpha 空间下按 `passes` 次水平 + 垂直滑动窗口求和。
fn blur_rgba(
    src: &[u8],
    dst: &mut [u8],
    width: usize,
    height: usize,
    radius: f32,
    quality: BlurQuality,
) {
    let passes = quality.passes();
    let sigma = (radius.max(0.0) * 0.5).min(64.0);
    // 盒式模糊方差 ≈ r²/3，n 次迭代的等效半径需除以 √n。
    let box_radius = (sigma * 3.0_f32.sqrt() / (passes as f32).sqrt()).round() as i32;
    if box_radius <= 0 {
        dst.copy_from_slice(src);
        return;
    }

    let mut a = src.to_vec();
    to_premultiplied(&mut a);
    let mut b = vec![0u8; a.len()];
    for _ in 0..passes {
        box_blur_h(&a, &mut b, width, height, box_radius);
        box_blur_v(&b, &mut a, width, height, box_radius);
    }
    from_premultiplied(&mut a);
    dst.copy_from_slice(&a);
}

/// 水平方向滑动窗口盒式模糊（边界钳制复制）。
fn box_blur_h(src: &[u8], dst: &mut [u8], width: usize, height: usize, radius: i32) {
    let radius = radius as isize;
    let divisor = (2 * radius + 1) as f32;
    let last_x = width as isize - 1;
    for y in 0..height {
        let row = y * width * 4;
        let mut sum = [0.0f32; 4];
        for dx in -radius..=radius {
            let sx = dx.clamp(0, last_x) as usize;
            let offset = row + sx * 4;
            for c in 0..4 {
                sum[c] += src[offset + c] as f32;
            }
        }
        for x in 0..width {
            let offset = row + x * 4;
            for c in 0..4 {
                dst[offset + c] = (sum[c] / divisor).round().clamp(0.0, 255.0) as u8;
            }
            let remove = (x as isize - radius).clamp(0, last_x) as usize;
            let add = (x as isize + radius + 1).clamp(0, last_x) as usize;
            let r_off = row + remove * 4;
            let a_off = row + add * 4;
            for c in 0..4 {
                sum[c] += src[a_off + c] as f32 - src[r_off + c] as f32;
            }
        }
    }
}

/// 垂直方向滑动窗口盒式模糊（边界钳制复制）。
fn box_blur_v(src: &[u8], dst: &mut [u8], width: usize, height: usize, radius: i32) {
    let radius = radius as isize;
    let divisor = (2 * radius + 1) as f32;
    let last_y = height as isize - 1;
    for x in 0..width {
        let col = x * 4;
        let mut sum = [0.0f32; 4];
        for dy in -radius..=radius {
            let sy = dy.clamp(0, last_y) as usize;
            let offset = sy * width * 4 + col;
            for c in 0..4 {
                sum[c] += src[offset + c] as f32;
            }
        }
        for y in 0..height {
            let offset = y * width * 4 + col;
            for c in 0..4 {
                dst[offset + c] = (sum[c] / divisor).round().clamp(0.0, 255.0) as u8;
            }
            let remove = (y as isize - radius).clamp(0, last_y) as usize;
            let add = (y as isize + radius + 1).clamp(0, last_y) as usize;
            let r_off = remove * width * 4 + col;
            let a_off = add * width * 4 + col;
            for c in 0..4 {
                sum[c] += src[a_off + c] as f32 - src[r_off + c] as f32;
            }
        }
    }
}

/// 亮部提取 + 模糊 + 叠加，得到泛光结果。
fn bloom_rgba(
    src: &[u8],
    dst: &mut [u8],
    width: usize,
    height: usize,
    threshold: f32,
    intensity: f32,
    radius: f32,
) {
    let threshold = threshold.clamp(0.0, 1.0);
    let intensity = intensity.clamp(0.0, 2.0);
    if intensity <= 0.0 || radius <= 0.0 {
        dst.copy_from_slice(src);
        return;
    }
    let denom = (1.0 - threshold).max(0.001);
    let mut bright = vec![0u8; src.len()];
    for (out, pixel) in bright.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
        let lum = (0.2126 * pixel[0] as f32 + 0.7152 * pixel[1] as f32 + 0.0722 * pixel[2] as f32)
            / 255.0;
        let weight = ((lum - threshold).max(0.0) / denom * intensity).clamp(0.0, 1.0);
        out[0] = (pixel[0] as f32 * weight).round().clamp(0.0, 255.0) as u8;
        out[1] = (pixel[1] as f32 * weight).round().clamp(0.0, 255.0) as u8;
        out[2] = (pixel[2] as f32 * weight).round().clamp(0.0, 255.0) as u8;
        out[3] = (pixel[3] as f32 * weight).round().clamp(0.0, 255.0) as u8;
    }
    let mut glow = vec![0u8; src.len()];
    blur_rgba(
        &bright,
        &mut glow,
        width,
        height,
        radius,
        BlurQuality::Balanced,
    );
    for ((out, pixel), glow_pixel) in dst
        .chunks_exact_mut(4)
        .zip(src.chunks_exact(4))
        .zip(glow.chunks_exact(4))
    {
        for c in 0..3 {
            out[c] = (pixel[c] as u16 + glow_pixel[c] as u16).min(255) as u8;
        }
        out[3] = pixel[3].max(glow_pixel[3]);
    }
}

/// 水平色差：红通道内容右移 `offset`、蓝通道内容左移 `offset`（采样方向相反）。
fn chromatic_aberration(src: &[u8], dst: &mut [u8], width: usize, height: usize, offset: f32) {
    let offset = offset.clamp(0.0, 64.0).round() as isize;
    if offset == 0 {
        dst.copy_from_slice(src);
        return;
    }
    let last_x = width as isize - 1;
    for y in 0..height {
        let row = y * width * 4;
        for x in 0..width {
            let offset_out = row + x * 4;
            let r_x = (x as isize - offset).clamp(0, last_x) as usize;
            let b_x = (x as isize + offset).clamp(0, last_x) as usize;
            dst[offset_out] = src[row + r_x * 4];
            dst[offset_out + 1] = src[offset_out + 1];
            dst[offset_out + 2] = src[row + b_x * 4 + 2];
            dst[offset_out + 3] = src[offset_out + 3];
        }
    }
}

/// 曝光 / 对比度 / 饱和度调色（保持 Alpha 不变）。
fn color_grade(src: &[u8], dst: &mut [u8], exposure: f32, contrast: f32, saturation: f32) {
    let exposure = exposure.clamp(0.0, 4.0);
    let contrast = contrast.clamp(0.0, 3.0);
    let saturation = saturation.clamp(0.0, 3.0);
    for (out, pixel) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
        for c in 0..3 {
            let mut v = pixel[c] as f32 / 255.0 * exposure;
            v = (v - 0.5) * contrast + 0.5;
            out[c] = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
        let luma = 0.2126 * out[0] as f32 + 0.7152 * out[1] as f32 + 0.0722 * out[2] as f32;
        for c in 0..3 {
            out[c] = (luma + (out[c] as f32 - luma) * saturation)
                .round()
                .clamp(0.0, 255.0) as u8;
        }
        out[3] = pixel[3];
    }
}

/// 色调映射曲线单通道求值（输入为曝光后的线性场景亮度）。
fn tone_map_channel(x: f32, curve: ToneMapCurve) -> f32 {
    let x = x.max(0.0);
    let y = match curve {
        ToneMapCurve::Reinhard => x / (1.0 + x),
        ToneMapCurve::Filmic => {
            let v = (x - 0.004).max(0.0);
            (v * (6.2 * v + 0.5)) / (v * (6.2 * v + 1.7) + 0.06)
        }
        ToneMapCurve::Aces => (x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14),
    };
    // 线性显示值编码到 sRGB，与 RGBA8 直通像素一致。
    let y = y.clamp(0.0, 1.0);
    if y <= 0.003_130_8 {
        12.92 * y
    } else {
        1.055 * y.powf(1.0 / 2.4) - 0.055
    }
}

/// 曝光 + 色调映射（保持 Alpha 不变）。
fn tone_map(src: &[u8], dst: &mut [u8], exposure: f32, curve: ToneMapCurve) {
    let exposure = exposure.clamp(0.0, 8.0);
    for (out, pixel) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
        for c in 0..3 {
            let x = pixel[c] as f32 / 255.0 * exposure;
            out[c] = (tone_map_channel(x, curve) * 255.0)
                .round()
                .clamp(0.0, 255.0) as u8;
        }
        out[3] = pixel[3];
    }
}

/// 以纯色按 W3C 混合模式叠加到整帧（预乘 Alpha 空间，复用 Lottie 混合公式）。
fn blend_color(src: &[u8], dst: &mut [u8], color: [u8; 4], mode: BlendMode, opacity: f32) {
    let opacity = opacity.clamp(0.0, 1.0);
    let alpha = color[3] as f32 / 255.0 * opacity;
    if alpha <= 0.0 {
        dst.copy_from_slice(src);
        return;
    }
    let top = premultiply([
        color[0] as f32 / 255.0,
        color[1] as f32 / 255.0,
        color[2] as f32 / 255.0,
        alpha,
    ]);
    let top_buf = top.repeat(src.len() / 4);
    let mut base = src.to_vec();
    to_premultiplied(&mut base);
    composite_premultiplied(&mut base, &top_buf, mode);
    from_premultiplied(&mut base);
    dst.copy_from_slice(&base);
}

/// 3×3 反锐化掩膜：在预乘 Alpha 空间叠回高频细节，保持 Alpha 不变。
fn sharpen_rgba(src: &[u8], dst: &mut [u8], width: usize, height: usize, strength: f32) {
    let strength = strength.clamp(0.0, 2.0);
    if strength <= 0.0 {
        dst.copy_from_slice(src);
        return;
    }
    let mut pm = src.to_vec();
    to_premultiplied(&mut pm);
    let mut tmp = vec![0u8; pm.len()];
    let mut blurred = vec![0u8; pm.len()];
    box_blur_h(&pm, &mut tmp, width, height, 1);
    box_blur_v(&tmp, &mut blurred, width, height, 1);
    // 逐像素把原预乘值相对 3×3 盒式模糊的高频按强度叠回。
    for (out, (orig, blur)) in dst
        .chunks_exact_mut(4)
        .zip(pm.chunks_exact(4).zip(blurred.chunks_exact(4)))
    {
        for c in 0..3 {
            let v = orig[c] as f32 + strength * (orig[c] as f32 - blur[c] as f32);
            out[c] = v.round().clamp(0.0, 255.0) as u8;
        }
        out[3] = orig[3];
    }
    from_premultiplied(dst);
}

/// 斜向扫光带：按归一化投影距离生成平滑钟形高光，仅叠加到非透明像素。
#[allow(clippy::too_many_arguments)]
fn sweep_rgba(
    src: &[u8],
    dst: &mut [u8],
    width: usize,
    height: usize,
    offset: f32,
    angle_deg: f32,
    band_width: f32,
    intensity: f32,
    color: [u8; 4],
) {
    let center = offset.clamp(0.0, 1.0);
    let half_width = band_width.clamp(0.01, 0.5);
    let intensity = intensity.clamp(0.0, 2.0);
    if intensity <= 0.0 {
        dst.copy_from_slice(src);
        return;
    }
    let radians = angle_deg.to_radians();
    let (cos, sin) = (radians.cos(), radians.sin());
    let span = cos.abs() + sin.abs();
    let cx = (width as f32 - 1.0).max(1.0);
    let cy = (height as f32 - 1.0).max(1.0);
    for y in 0..height {
        let v = y as f32 / cy - 0.5;
        for x in 0..width {
            let o = (y * width + x) * 4;
            if src[o + 3] == 0 {
                dst[o..o + 4].copy_from_slice(&src[o..o + 4]);
                continue;
            }
            let u = x as f32 / cx - 0.5;
            let t = (u * cos + v * sin) / span + 0.5;
            let d = (t - center).abs() / half_width;
            let band = if d >= 1.0 {
                0.0
            } else {
                let q = 1.0 - d * d;
                q * q * intensity * (src[o + 3] as f32 / 255.0)
            };
            for c in 0..3 {
                dst[o + c] = (src[o + c] as f32 + color[c] as f32 * band)
                    .round()
                    .clamp(0.0, 255.0) as u8;
            }
            dst[o + 3] = src[o + 3];
        }
    }
}

/// 确定性整数哈希：把像素坐标与种子映射到 `0.0..1.0`。
fn pixel_hash(x: usize, y: usize, seed: u32) -> f32 {
    let mut h = (x as u32)
        .wrapping_mul(0x9e37_79b9)
        .wrapping_add((y as u32).wrapping_mul(0x85eb_ca6b))
        .wrapping_add(seed.wrapping_mul(0xc2b2_ae35));
    h ^= h >> 16;
    h = h.wrapping_mul(0x7feb_352d);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846c_a685);
    h ^= h >> 16;
    (h as f32) / (u32::MAX as f32)
}

/// 确定性逐像素噪点（仅改 RGB，保持 Alpha）。
fn noise_rgba(src: &[u8], dst: &mut [u8], width: usize, height: usize, strength: f32, seed: u32) {
    let strength = strength.clamp(0.0, 1.0);
    if strength <= 0.0 {
        dst.copy_from_slice(src);
        return;
    }
    for y in 0..height {
        for x in 0..width {
            let offset = (y * width + x) * 4;
            let n = (pixel_hash(x, y, seed) * 2.0 - 1.0) * strength * 255.0;
            for c in 0..3 {
                dst[offset + c] = (src[offset + c] as f32 + n).round().clamp(0.0, 255.0) as u8;
            }
            dst[offset + 3] = src[offset + 3];
        }
    }
}

/// 基于确定性噪声的溶解转场，并在溶解前沿绘制边缘色带。
#[allow(clippy::too_many_arguments)]
fn dissolve_rgba(
    src: &[u8],
    dst: &mut [u8],
    width: usize,
    height: usize,
    progress: f32,
    edge_width: f32,
    edge_color: [u8; 4],
) {
    let progress = progress.clamp(0.0, 1.0);
    let edge_width = edge_width.clamp(0.0, 0.25);
    if progress <= 0.0 {
        dst.copy_from_slice(src);
        return;
    }
    if progress >= 1.0 {
        dst.fill(0);
        return;
    }
    for y in 0..height {
        for x in 0..width {
            let offset = (y * width + x) * 4;
            let threshold = pixel_hash(x, y, 0x5eed_1234);
            if threshold >= progress {
                dst[offset..offset + 4].copy_from_slice(&src[offset..offset + 4]);
            } else if threshold + edge_width >= progress {
                dst[offset..offset + 4].copy_from_slice(&edge_color);
            } else {
                dst[offset..offset + 4].fill(0);
            }
        }
    }
}

/// 径向暗角：按归一化半径平方衰减亮度，保持 Alpha。
fn vignette_rgba(src: &[u8], dst: &mut [u8], width: usize, height: usize, strength: f32) {
    let strength = strength.clamp(0.0, 1.0);
    if strength <= 0.0 {
        dst.copy_from_slice(src);
        return;
    }
    let cx = (width as f32 - 1.0) * 0.5;
    let cy = (height as f32 - 1.0) * 0.5;
    let max_dist = cx.hypot(cy).max(1.0);
    for y in 0..height {
        for x in 0..width {
            let offset = (y * width + x) * 4;
            let r = ((x as f32 - cx).hypot(y as f32 - cy) / max_dist).min(1.0);
            let factor = 1.0 - strength * r * r;
            for c in 0..3 {
                dst[offset + c] = (src[offset + c] as f32 * factor).round().clamp(0.0, 255.0) as u8;
            }
            dst[offset + 3] = src[offset + 3];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 生成全尺寸纯色 RGBA8 缓冲。
    fn solid(width: usize, height: usize, color: [u8; 4]) -> Vec<u8> {
        let mut buf = vec![0u8; width * height * 4];
        for pixel in buf.chunks_exact_mut(4) {
            pixel.copy_from_slice(&color);
        }
        buf
    }

    /// 读取指定像素。
    fn pixel_at(buf: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
        let offset = (y * width + x) * 4;
        [
            buf[offset],
            buf[offset + 1],
            buf[offset + 2],
            buf[offset + 3],
        ]
    }

    #[test]
    fn blur_preserves_uniform_color_and_smooths_impulse() {
        let mut chain = EffectChain::new(9, 9);
        let white = solid(9, 9, [255, 255, 255, 255]);
        assert_eq!(
            chain
                .apply(
                    &white,
                    &[Effect::Blur {
                        radius: 4.0,
                        quality: BlurQuality::High
                    }]
                )
                .unwrap(),
            white.as_slice()
        );

        let mut impulse = solid(9, 9, [0, 0, 0, 255]);
        impulse[4 * 9 * 4 + 4 * 4..4 * 9 * 4 + 4 * 4 + 4].copy_from_slice(&[255, 255, 255, 255]);
        let out = chain
            .apply(
                &impulse,
                &[Effect::Blur {
                    radius: 3.0,
                    quality: BlurQuality::High,
                }],
            )
            .unwrap()
            .to_vec();
        let center = pixel_at(&out, 9, 4, 4)[0];
        let neighbor = pixel_at(&out, 9, 5, 4)[0];
        let far = pixel_at(&out, 9, 8, 4)[0];
        assert!(center > neighbor, "中心应最亮：{center} vs {neighbor}");
        assert!(
            neighbor > 0 && neighbor < 255,
            "中心邻域应被平滑：{neighbor}"
        );
        assert!(far < neighbor, "远处应衰减：{far} vs {neighbor}");
        assert_eq!(pixel_at(&out, 9, 3, 4)[0], neighbor, "模糊应对称");
    }

    #[test]
    fn bloom_adds_glow_around_bright_pixel() {
        let mut chain = EffectChain::new(16, 16);
        let mut dark = solid(16, 16, [0, 0, 0, 255]);
        dark[8 * 16 * 4 + 8 * 4..8 * 16 * 4 + 8 * 4 + 4].copy_from_slice(&[255, 255, 255, 255]);
        let bloom = Effect::Bloom {
            threshold: 0.5,
            intensity: 1.0,
            radius: 3.0,
        };
        let out = chain.apply(&dark, &[bloom]).unwrap().to_vec();
        assert_eq!(pixel_at(&out, 16, 8, 8), [255, 255, 255, 255]);
        assert!(pixel_at(&out, 16, 9, 8)[0] > 0, "亮像素邻域应出现泛光");
        assert_eq!(pixel_at(&out, 16, 0, 0), [0, 0, 0, 255], "远处保持黑色");
    }

    #[test]
    fn chromatic_aberration_shifts_red_and_blue_in_opposite_directions() {
        let mut chain = EffectChain::new(8, 2);
        let mut src = solid(8, 2, [0, 0, 0, 255]);
        // x=1 红色、x=5 蓝色，偏移 2 后两者都落在 x=3。
        src[4] = 255;
        src[5 * 4 + 2] = 255;
        let out = chain
            .apply(&src, &[Effect::ChromaticAberration { offset: 2.0 }])
            .unwrap()
            .to_vec();
        assert_eq!(pixel_at(&out, 8, 3, 0), [255, 0, 255, 255]);
        assert_eq!(pixel_at(&out, 8, 1, 0), [0, 0, 0, 255]);
    }

    #[test]
    fn color_grade_exposure_and_saturation() {
        let mut chain = EffectChain::new(2, 1);
        let src = [255, 0, 0, 255, 128, 128, 128, 255];
        let out = chain
            .apply(
                &src,
                &[Effect::ColorGrade {
                    exposure: 0.5,
                    contrast: 1.0,
                    saturation: 0.0,
                }],
            )
            .unwrap()
            .to_vec();
        // 红色降曝光后转灰度，灰块同样按曝光 0.5 减半，但保持中性灰。
        assert_eq!(out[0], out[1]);
        assert_eq!(out[1], out[2]);
        assert_eq!(pixel_at(&out, 2, 1, 0), [64, 64, 64, 255]);
    }

    #[test]
    fn noise_is_deterministic_and_dissolve_respects_progress() {
        let mut chain = EffectChain::new(16, 16);
        let white = solid(16, 16, [255, 255, 255, 255]);
        let effect = Effect::Noise {
            strength: 0.5,
            seed: 7,
        };
        let first = chain.apply(&white, &[effect]).unwrap().to_vec();
        let second = chain.apply(&white, &[effect]).unwrap().to_vec();
        assert_eq!(first, second);
        assert_ne!(first, white);

        assert_eq!(
            chain
                .apply(
                    &white,
                    &[Effect::Dissolve {
                        progress: 0.0,
                        edge_width: 0.05,
                        edge_color: [255, 160, 0, 255],
                    }]
                )
                .unwrap(),
            white.as_slice()
        );
        let half = chain
            .apply(
                &white,
                &[Effect::Dissolve {
                    progress: 0.5,
                    edge_width: 0.02,
                    edge_color: [255, 160, 0, 255],
                }],
            )
            .unwrap()
            .to_vec();
        let visible = half.chunks_exact(4).filter(|p| p[3] > 0).count();
        assert!(
            (108..=148).contains(&visible),
            "应溶解约一半像素：{visible}/256"
        );
        let full = chain
            .apply(
                &white,
                &[Effect::Dissolve {
                    progress: 1.0,
                    edge_width: 0.05,
                    edge_color: [255, 160, 0, 255],
                }],
            )
            .unwrap()
            .to_vec();
        assert!(full.chunks_exact(4).all(|p| p[3] == 0));
    }

    #[test]
    fn vignette_darkens_corners_and_chain_reuses_pool() {
        let mut chain = EffectChain::new(16, 16);
        let white = solid(16, 16, [255, 255, 255, 255]);
        for _ in 0..3 {
            let out = chain
                .apply(&white, &[Effect::Vignette { strength: 0.8 }])
                .unwrap()
                .to_vec();
            assert!(pixel_at(&out, 16, 8, 8)[0] >= 250, "中心几乎不受暗角影响");
            assert!(pixel_at(&out, 16, 0, 0)[0] < 100);
        }
        assert_eq!(chain.pooled_buffers(), 1, "多帧应复用同一张暂存缓冲");
        assert!(chain.output().is_some());
    }

    #[test]
    fn invalid_pixel_length_and_size_are_rejected() {
        let mut chain = EffectChain::new(4, 4);
        assert_eq!(
            chain.apply(&[0u8; 10], &[Effect::Vignette { strength: 0.5 }]),
            Err(EffectError::InvalidPixelLength {
                expected: 64,
                actual: 10
            })
        );
        let mut empty = EffectChain::new(0, 4);
        assert_eq!(
            empty.apply(&[], &[Effect::Vignette { strength: 0.5 }]),
            Err(EffectError::InvalidSize)
        );
    }

    #[test]
    fn tone_map_compresses_highlights_monotonically_and_preserves_alpha() {
        let mut chain = EffectChain::new(4, 4);
        for curve in [
            ToneMapCurve::Reinhard,
            ToneMapCurve::Filmic,
            ToneMapCurve::Aces,
        ] {
            let mut src = solid(4, 4, [0, 0, 0, 128]);
            for x in 0..4 {
                let v = (x as u8) * 80;
                for y in 0..4 {
                    let o = (y * 4 + x) * 4;
                    src[o..o + 4].copy_from_slice(&[v, v, v, 128]);
                }
            }
            let out = chain
                .apply(
                    &src,
                    &[Effect::ToneMap {
                        exposure: 1.0,
                        curve,
                    }],
                )
                .unwrap()
                .to_vec();
            let mut prev = 0u8;
            for x in 0..4 {
                let p = pixel_at(&out, 4, x, 0);
                assert!(p[0] >= prev, "{curve:?} 单调");
                assert_eq!(p[3], 128, "Alpha 不变");
                prev = p[0];
            }
            assert!(prev > 180, "{curve:?} 高光应映射到接近显示白");
        }
        // 曝光为 0 时全黑，但 Alpha 保持。
        let white = solid(4, 4, [255, 255, 255, 64]);
        let out = chain
            .apply(
                &white,
                &[Effect::ToneMap {
                    exposure: 0.0,
                    curve: ToneMapCurve::Aces,
                }],
            )
            .unwrap()
            .to_vec();
        assert_eq!(pixel_at(&out, 4, 1, 1), [0, 0, 0, 64]);
    }

    #[test]
    fn blend_color_applies_w3c_modes_and_opacity() {
        let mut chain = EffectChain::new(4, 4);
        let base = solid(4, 4, [80, 120, 200, 255]);
        // 正片叠底：[80,120,200] × [255,128,64] / 255 = [80,60,50]。
        let multiply = chain
            .apply(
                &base,
                &[Effect::BlendColor {
                    color: [255, 128, 64, 255],
                    mode: BlendMode::Multiply,
                    opacity: 1.0,
                }],
            )
            .unwrap()
            .to_vec();
        assert_eq!(pixel_at(&multiply, 4, 2, 2), [80, 60, 50, 255]);

        // 滤色在纯黑底上退化为叠加色本身；透明度 0 时保持原帧。
        let black = solid(4, 4, [0, 0, 0, 255]);
        let screen = chain
            .apply(
                &black,
                &[Effect::BlendColor {
                    color: [40, 90, 160, 255],
                    mode: BlendMode::Screen,
                    opacity: 0.5,
                }],
            )
            .unwrap()
            .to_vec();
        assert_eq!(pixel_at(&screen, 4, 1, 1), [20, 45, 80, 255]);
        let unchanged = chain
            .apply(
                &base,
                &[Effect::BlendColor {
                    color: [255, 0, 0, 255],
                    mode: BlendMode::Difference,
                    opacity: 0.0,
                }],
            )
            .unwrap();
        assert_eq!(unchanged, &base[..]);
    }

    #[test]
    fn sharpen_enhances_step_edge_without_changing_alpha() {
        let mut chain = EffectChain::new(8, 4);
        let mut src = solid(8, 4, [40, 40, 40, 200]);
        for y in 0..4 {
            for x in 4..8 {
                let o = (y * 8 + x) * 4;
                src[o..o + 4].copy_from_slice(&[200, 200, 200, 200]);
            }
        }
        let out = chain
            .apply(&src, &[Effect::Sharpen { strength: 1.0 }])
            .unwrap()
            .to_vec();
        // 阶跃两侧高频被拉大，Alpha 保持原值。
        assert!(pixel_at(&out, 8, 3, 1)[0] < 40, "暗侧过冲");
        assert!(pixel_at(&out, 8, 4, 1)[0] > 200, "亮侧过冲");
        assert_eq!(pixel_at(&out, 8, 0, 1)[3], 200);
        assert_eq!(pixel_at(&out, 8, 7, 1)[3], 200);
        // 平坦区不变。
        assert_eq!(pixel_at(&out, 8, 0, 1)[0], 40);
        assert_eq!(pixel_at(&out, 8, 7, 1)[0], 200);
        // 强度 0 直接透传。
        let passthrough = chain
            .apply(&src, &[Effect::Sharpen { strength: 0.0 }])
            .unwrap();
        assert_eq!(passthrough, &src[..]);
    }

    #[test]
    fn sweep_moves_highlight_band_and_preserves_transparency() {
        let mut chain = EffectChain::new(16, 8);
        let mut src = solid(16, 8, [40, 60, 80, 200]);
        // 最右侧透明，扫光不应在透明区域产生颜色。
        for y in 0..8 {
            for x in 12..16 {
                let o = (y * 16 + x) * 4;
                src[o..o + 4].fill(0);
            }
        }
        let left = chain
            .apply(
                &src,
                &[Effect::Sweep {
                    offset: 0.2,
                    angle_deg: 0.0,
                    width: 0.12,
                    intensity: 1.0,
                    color: [255, 255, 255, 255],
                }],
            )
            .unwrap()
            .to_vec();
        let right = chain
            .apply(
                &src,
                &[Effect::Sweep {
                    offset: 0.45,
                    angle_deg: 0.0,
                    width: 0.12,
                    intensity: 1.0,
                    color: [255, 255, 255, 255],
                }],
            )
            .unwrap()
            .to_vec();
        assert!(pixel_at(&left, 16, 3, 4)[0] > pixel_at(&right, 16, 3, 4)[0]);
        assert!(pixel_at(&right, 16, 7, 4)[0] > pixel_at(&left, 16, 7, 4)[0]);
        assert_eq!(pixel_at(&left, 16, 12, 4), [0, 0, 0, 0]);
        assert_eq!(pixel_at(&right, 16, 12, 4), [0, 0, 0, 0]);
        assert_eq!(pixel_at(&left, 16, 2, 4)[3], 200);
        // 45° 斜向扫光与水平扫光结果不同。
        let diagonal = chain
            .apply(
                &src,
                &[Effect::Sweep {
                    offset: 0.5,
                    angle_deg: 45.0,
                    width: 0.12,
                    intensity: 1.0,
                    color: [255, 255, 255, 255],
                }],
            )
            .unwrap()
            .to_vec();
        assert_ne!(pixel_at(&diagonal, 16, 2, 0), pixel_at(&diagonal, 16, 2, 7));
    }

    /// Windows WARP 设备上验证 `EffectSurface` 构造、后处理输出与 D3D11 上传链路。
    #[cfg(all(test, feature = "gpu", target_os = "windows"))]
    #[test]
    fn effect_surface_produces_processed_rgba_on_warp_device() {
        use crate::gpu::backend::test_warp_device;
        use rgpui::{DevicePixels, SurfaceSource};
        use rgpui_windows::WindowsRenderDevice;

        let Some((device, device_context)) = test_warp_device() else {
            return;
        };
        let mut erased = WindowsRenderDevice {
            device,
            device_context,
        };
        let mut surface = EffectSurface::from_render_device(&mut erased, 8, 8).expect("WARP 设备");
        assert_eq!(surface.backend_name(), Some("d3d11"));

        let mut src = solid(8, 8, [0, 0, 0, 255]);
        src[4 * 8 * 4 + 4 * 4..4 * 8 * 4 + 4 * 4 + 4].copy_from_slice(&[255, 255, 255, 255]);
        let out = surface
            .frame_rgba(
                &src,
                &[Effect::Bloom {
                    threshold: 0.5,
                    intensity: 1.0,
                    radius: 2.0,
                }],
            )
            .unwrap()
            .to_vec();
        assert_eq!(pixel_at(&out, 8, 4, 4), [255, 255, 255, 255]);
        assert!(pixel_at(&out, 8, 5, 4)[0] > 0);

        // 上传到同设备纹理并校验本地帧的尺寸与格式（读回正确性由 gpu::backend 单测覆盖）。
        let gpu = GpuContext::from_render_device(&mut erased).unwrap();
        let texture = surface.texture.as_ref().expect("纹理已创建");
        gpu.upload_rgba(texture, &out).unwrap();
        let SurfaceSource::SharedTexture(frame) = texture.surface_source() else {
            panic!("D3D11 后端应产出 SharedTexture 帧");
        };
        assert!(frame.is_local_texture());
        assert_eq!(frame.size.width, DevicePixels(8));
        assert_eq!(frame.size.height, DevicePixels(8));
    }
}
