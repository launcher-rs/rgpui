//! Lottie 图层效果与混合模式的纯 CPU 实现（默认 feature 可用，零新依赖）。
//!
//! 像素缓冲统一采用 tiny-skia 约定的**预乘 RGBA8**；混合计算遵循 W3C
//! Compositing and Blending 的可分离与非可分离混合公式，效果按 Lottie 图层
//! 效果顺序确定性应用，不依赖系统时钟或 GPU 设备。

use rgpui::Rgba;

use super::eval::LottieEffectDraw;
use super::model::LottieBlendMode;

/// 把预乘 RGBA8 转为非预乘 RGBA（0..=1）。
pub fn unpremultiply(pixel: [u8; 4]) -> [f32; 4] {
    let a = pixel[3] as f32 / 255.0;
    if a <= 1e-6 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    [
        (pixel[0] as f32 / 255.0 / a).clamp(0.0, 1.0),
        (pixel[1] as f32 / 255.0 / a).clamp(0.0, 1.0),
        (pixel[2] as f32 / 255.0 / a).clamp(0.0, 1.0),
        a,
    ]
}

/// 把非预乘 RGBA（0..=1）转为预乘 RGBA8。
pub fn premultiply(rgba: [f32; 4]) -> [u8; 4] {
    let a = rgba[3].clamp(0.0, 1.0);
    let alpha = (a * 255.0).round().min(255.0) as u8;
    // 仅 RGB 与 Alpha 相乘；Alpha 通道本身不重复乘 `a`。
    let channel = |v: f32| (v.clamp(0.0, 1.0) * a * 255.0).round().min(255.0) as u8;
    [channel(rgba[0]), channel(rgba[1]), channel(rgba[2]), alpha]
}

/// 可分离混合通道函数 `B(Cb, Cs)`。
fn blend_channel(mode: LottieBlendMode, cb: f32, cs: f32) -> f32 {
    match mode {
        LottieBlendMode::Normal => cs,
        LottieBlendMode::Multiply => cb * cs,
        LottieBlendMode::Screen => cb + cs - cb * cs,
        LottieBlendMode::Overlay => hard_light(cs, cb),
        LottieBlendMode::Darken => cb.min(cs),
        LottieBlendMode::Lighten => cb.max(cs),
        LottieBlendMode::ColorDodge => {
            if cs >= 1.0 {
                1.0
            } else if cb <= 0.0 {
                0.0
            } else {
                (cb / (1.0 - cs)).min(1.0)
            }
        }
        LottieBlendMode::ColorBurn => {
            if cs <= 0.0 {
                0.0
            } else if cb >= 1.0 {
                1.0
            } else {
                (1.0 - (1.0 - cb) / cs).max(0.0)
            }
        }
        LottieBlendMode::HardLight => hard_light(cb, cs),
        LottieBlendMode::SoftLight => soft_light(cb, cs),
        LottieBlendMode::Difference => (cb - cs).abs(),
        LottieBlendMode::Exclusion => cb + cs - 2.0 * cb * cs,
        LottieBlendMode::Hue
        | LottieBlendMode::Saturation
        | LottieBlendMode::Color
        | LottieBlendMode::Luminosity => cs,
    }
}

/// 强光基函数（叠加与强光共用）。
fn hard_light(cb: f32, cs: f32) -> f32 {
    if cs <= 0.5 {
        2.0 * cb * cs
    } else {
        1.0 - 2.0 * (1.0 - cb) * (1.0 - cs)
    }
}

/// W3C 柔光公式。
fn soft_light(cb: f32, cs: f32) -> f32 {
    let d = if cs <= 0.25 {
        ((16.0 * cb - 12.0) * cb + 4.0) * cb
    } else {
        cb.sqrt()
    };
    if cs <= 0.5 {
        cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb)
    } else {
        cb + (2.0 * cs - 1.0) * (d - cb)
    }
}

/// 按 W3C 公式对非预乘背景 `cb` 与前景 `cs` 做混合，返回非预乘结果。
pub fn blend_straight(cb: [f32; 4], cs: [f32; 4], mode: LottieBlendMode) -> [f32; 4] {
    let rgb = match mode {
        LottieBlendMode::Hue => set_lum(set_sat(cs, sat(cb)), lum(cb)),
        LottieBlendMode::Saturation => set_lum(set_sat(cb, sat(cs)), lum(cb)),
        LottieBlendMode::Color => set_lum(cs, lum(cb)),
        LottieBlendMode::Luminosity => set_lum(cb, lum(cs)),
        _ => std::array::from_fn(|i| blend_channel(mode, cb[i], cs[i])),
    };
    [
        rgb[0].clamp(0.0, 1.0),
        rgb[1].clamp(0.0, 1.0),
        rgb[2].clamp(0.0, 1.0),
        cs[3],
    ]
}

/// 明度 `lum(C) = 0.3·R + 0.59·G + 0.11·B`。
fn lum(color: [f32; 4]) -> f32 {
    0.3 * color[0] + 0.59 * color[1] + 0.11 * color[2]
}

/// 把明度设为 `target`（ClampColor 后返回）。
fn set_lum(color: [f32; 4], target: f32) -> [f32; 4] {
    let delta = target - lum(color);
    std::array::from_fn(|i| (color[i] + delta).clamp(0.0, 1.0))
}

/// 饱和度（最大通道减最小通道）。
fn sat(color: [f32; 4]) -> f32 {
    let max = color[0].max(color[1]).max(color[2]);
    let min = color[0].min(color[1]).min(color[2]);
    max - min
}

/// 把饱和度设为 `target`（W3C SetSat）。
fn set_sat(color: [f32; 4], target: f32) -> [f32; 4] {
    let max = color[0].max(color[1]).max(color[2]);
    let min = color[0].min(color[1]).min(color[2]);
    let span = max - min;
    if span <= 1e-6 {
        return [0.0, 0.0, 0.0, color[3]];
    }
    std::array::from_fn(|i| {
        let c = ((color[i] - min) / span) * target;
        (max - span + c).clamp(0.0, 1.0)
    })
}

/// 按 `mode` 把预乘 RGBA8 图层 `top` 合成到预乘 RGBA8 缓冲 `base` 上。
pub fn composite_premultiplied(base: &mut [u8], top: &[u8], mode: LottieBlendMode) {
    debug_assert_eq!(base.len(), top.len());
    for (dst, src) in base.chunks_exact_mut(4).zip(top.chunks_exact(4)) {
        let ab = dst[3] as f32 / 255.0;
        let as_ = src[3] as f32 / 255.0;
        if as_ <= 0.0 {
            continue;
        }
        if ab <= 0.0 {
            dst.copy_from_slice(src);
            continue;
        }
        let cs = unpremultiply([src[0], src[1], src[2], src[3]]);
        let cb = unpremultiply([dst[0], dst[1], dst[2], dst[3]]);
        let blended = blend_straight(cb, cs, mode);
        // W3C 源-over 混合输出已是预乘颜色：αo = αs + αb(1-αs)。
        let out = [
            as_ * (1.0 - ab) * cs[0] + ab * (1.0 - as_) * cb[0] + as_ * ab * blended[0],
            as_ * (1.0 - ab) * cs[1] + ab * (1.0 - as_) * cb[1] + as_ * ab * blended[1],
            as_ * (1.0 - ab) * cs[2] + ab * (1.0 - as_) * cb[2] + as_ * ab * blended[2],
            as_ + ab * (1.0 - as_),
        ];
        dst.copy_from_slice(&premultiply(out));
    }
}

/// 三次盒式模糊近似高斯模糊（预乘 RGBA8 原地处理）。
pub fn box_blur_rgba(pixels: &mut [u8], width: u32, height: u32, radius: f32) {
    let width = width as usize;
    let height = height as usize;
    if width == 0 || height == 0 || pixels.len() < width * height * 4 {
        return;
    }
    let radius = radius.round().clamp(0.0, 64.0) as usize;
    if radius == 0 {
        return;
    }
    let mut scratch = vec![0_u8; pixels.len()];
    for _ in 0..3 {
        box_blur_pass(pixels, &mut scratch, width, height, radius, true);
        box_blur_pass(&scratch, pixels, width, height, radius, false);
    }
}

/// 单趟滑动窗口盒式模糊（水平或垂直），边界像素钳制。
fn box_blur_pass(
    src: &[u8],
    dst: &mut [u8],
    width: usize,
    height: usize,
    radius: usize,
    horizontal: bool,
) {
    let outer = if horizontal { height } else { width };
    let inner = if horizontal { width } else { height };
    let window = (2 * radius + 1) as f32;
    let advance = if horizontal { 4 } else { width * 4 };
    for o in 0..outer {
        let row = if horizontal { o * width * 4 } else { o * 4 };
        let mut sums = [0.0_f32; 4];
        for i in 0..=radius.min(inner - 1) {
            let base = row + i * advance;
            for c in 0..4 {
                sums[c] += src[base + c] as f32;
            }
        }
        for i in 0..inner {
            if i > 0 {
                let remove = i as isize - 1 - radius as isize;
                if remove >= 0 {
                    let base = row + remove as usize * advance;
                    for c in 0..4 {
                        sums[c] -= src[base + c] as f32;
                    }
                }
            }
            let add = i + radius;
            if add < inner {
                let base = row + add * advance;
                for c in 0..4 {
                    sums[c] += src[base + c] as f32;
                }
            }
            let out = row + i * advance;
            for c in 0..4 {
                dst[out + c] = (sums[c] / window).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}

/// 投影效果：按方向与距离偏移源 alpha，柔化后着色并置于源图层之下。
pub fn drop_shadow_rgba(
    layer: &mut [u8],
    width: u32,
    height: u32,
    color: [f32; 4],
    direction_deg: f32,
    distance: f32,
    softness: f32,
    scale: f32,
) {
    let width = width as usize;
    let height = height as usize;
    if width == 0 || height == 0 || layer.len() < width * height * 4 || color[3] <= 0.0 {
        return;
    }
    let radians = direction_deg.to_radians();
    let dx = (radians.cos() * distance * scale).round() as isize;
    let dy = (radians.sin() * distance * scale).round() as isize;
    let mut shadow = vec![0_u8; layer.len()];
    for y in 0..height {
        for x in 0..width {
            let sx = x as isize - dx;
            let sy = y as isize - dy;
            if sx < 0 || sy < 0 || sx >= width as isize || sy >= height as isize {
                continue;
            }
            let source_alpha = layer[(sy as usize * width + sx as usize) * 4 + 3] as f32 / 255.0;
            let alpha = (source_alpha * color[3]).clamp(0.0, 1.0);
            let out = (y * width + x) * 4;
            shadow[out..out + 4]
                .copy_from_slice(&premultiply([color[0], color[1], color[2], alpha]));
        }
    }
    box_blur_rgba(&mut shadow, width as u32, height as u32, softness * scale);
    composite_premultiplied(&mut shadow, layer, LottieBlendMode::Normal);
    layer.copy_from_slice(&shadow);
}

/// 填充效果：以纯色覆盖图层非透明像素（保留源 alpha 形状）。
pub fn fill_rgba(layer: &mut [u8], color: [f32; 4]) {
    for pixel in layer.chunks_exact_mut(4) {
        let a = pixel[3] as f32 / 255.0;
        if a <= 0.0 {
            continue;
        }
        let alpha = a * color[3].clamp(0.0, 1.0);
        pixel.copy_from_slice(&premultiply([color[0], color[1], color[2], alpha]));
    }
}

/// 按效果列表顺序对图层应用全部效果；`scale` 为合成坐标到像素的缩放系数。
pub fn apply_effects(
    layer: &mut [u8],
    width: u32,
    height: u32,
    effects: &[LottieEffectDraw],
    scale: f32,
) {
    for effect in effects {
        match effect {
            LottieEffectDraw::GaussianBlur { radius } => {
                box_blur_rgba(layer, width, height, radius * scale);
            }
            LottieEffectDraw::DropShadow {
                color,
                direction,
                distance,
                softness,
            } => {
                let rgba = Rgba::from(*color);
                drop_shadow_rgba(
                    layer,
                    width,
                    height,
                    [rgba.r, rgba.g, rgba.b, rgba.a],
                    *direction,
                    *distance,
                    *softness,
                    scale,
                );
            }
            LottieEffectDraw::Fill { color } => {
                let rgba = Rgba::from(*color);
                fill_rgba(layer, [rgba.r, rgba.g, rgba.b, rgba.a]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 正片叠底与滤色在非预乘通道上符合 W3C 公式。
    #[test]
    fn separable_blend_modes_match_w3c() {
        let cb = [0.8, 0.4, 0.2, 1.0];
        let cs = [0.5, 0.5, 0.5, 1.0];
        let mul = blend_straight(cb, cs, LottieBlendMode::Multiply);
        assert!((mul[0] - 0.4).abs() < 1e-6);
        assert!((mul[1] - 0.2).abs() < 1e-6);
        let screen = blend_straight(cb, cs, LottieBlendMode::Screen);
        assert!((screen[0] - 0.9).abs() < 1e-6);
        let diff = blend_straight(cb, cs, LottieBlendMode::Difference);
        assert!((diff[0] - 0.3).abs() < 1e-6);
        // 全不透明叠加应等价于直接混合。
        let mut base = premultiply(cb);
        let top = premultiply(cs);
        composite_premultiplied(&mut base, &top, LottieBlendMode::Multiply);
        assert_eq!(base, premultiply(mul));
    }

    /// 非可分离混合模式保持背景明度或色相。
    #[test]
    fn non_separable_blend_modes() {
        let cb = [0.6, 0.4, 0.2, 1.0];
        let cs = [0.2, 0.5, 0.3, 1.0];
        let hue = blend_straight(cb, cs, LottieBlendMode::Hue);
        assert!((lum(hue) - lum(cb)).abs() < 1e-5);
        let color = blend_straight(cb, cs, LottieBlendMode::Color);
        assert!((lum(color) - lum(cb)).abs() < 1e-5);
    }

    /// 盒式模糊降低单像素脉冲的峰值并保持总能量近似不变。
    #[test]
    fn box_blur_spreads_pixel_energy() {
        let mut pixels = vec![0_u8; 9 * 9 * 4];
        let center = (4 * 9 + 4) * 4;
        pixels[center] = 255;
        pixels[center + 3] = 255;
        let before: u32 = pixels.chunks_exact(4).map(|p| p[3] as u32).sum();
        box_blur_rgba(&mut pixels, 9, 9, 1.0);
        assert!(pixels[center + 3] < 255);
        assert!(pixels[center + 3] > 0);
        let after: u32 = pixels.chunks_exact(4).map(|p| p[3] as u32).sum();
        assert!((after as i32 - before as i32).abs() < 30);
    }

    /// 半透明预乘时 Alpha 通道不重复相乘，往返无损。
    #[test]
    fn premultiply_keeps_alpha_and_roundtrips() {
        let rgba = [0.5f32, 0.25, 0.75, 0.5];
        let pm = premultiply(rgba);
        assert_eq!(pm[3], 128);
        assert_eq!(pm[0], 64);
        assert_eq!(pm[1], 32);
        assert_eq!(pm[2], 96);
        let back = unpremultiply(pm);
        for c in 0..4 {
            assert!((back[c] - rgba[c]).abs() < 0.01, "通道 {c} 往返误差");
        }
    }

    /// 投影在指定方向产生非透明阴影，填充仅覆盖非透明像素。
    #[test]
    fn drop_shadow_and_fill_effects() {
        let mut pixels = vec![0_u8; 16 * 16 * 4];
        let center = (8 * 16 + 8) * 4;
        pixels[center..center + 4].copy_from_slice(&premultiply([1.0, 0.0, 0.0, 1.0]));
        drop_shadow_rgba(
            &mut pixels,
            16,
            16,
            [0.0, 0.0, 0.0, 1.0],
            0.0,
            4.0,
            1.0,
            1.0,
        );
        let shadow = (8 * 16 + 12) * 4 + 3;
        assert!(pixels[shadow] > 0, "右方 4px 应出现阴影");
        fill_rgba(&mut pixels, [0.0, 1.0, 0.0, 1.0]);
        assert_eq!(pixels[center + 1], 255, "源像素应被绿色填充");
        assert_eq!(pixels[center], 0);
        assert_eq!(pixels[3], 0, "透明区域保持透明");
    }
}
