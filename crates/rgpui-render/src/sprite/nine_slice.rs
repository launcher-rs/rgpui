//! 九宫格（3×3 slice）精灵：保持四角不变形，仅拉伸四边与中心，常用于可缩放面板与按钮底板。
//!
//! 九块区域按行优先排列：左上、上、右上、左、中、右、左下、下、右下。
//! [`NineSlice::sprites`] 直接产出 9 个 [`Sprite`]，可并入 [`SpriteBatch`] 经
//! [`paint_batch`](super::paint_batch) 一次提交 GPU 实例化管线，不引入额外绘制调用。
//!
//! [`NineSlice::rasterize`] 是面向 CPU/离屏路径的整块光栅化：每个目标像素按所在切片
//! 连续映射回源图后做一次预乘双线性采样（切片边界处源坐标连续，不因分块独立采样出现
//! 接缝或边缘重影），目标外边界按像素覆盖面积做抗锯齿。

use super::{Atlas, AtlasRegion, Sprite, SpriteError};

/// 九宫格源区域与四边边距（均为源像素单位）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NineSlice {
    /// 图集中的完整源区域。
    pub region: AtlasRegion,
    /// 左边距。
    pub left: u32,
    /// 上边距。
    pub top: u32,
    /// 右边距。
    pub right: u32,
    /// 下边距。
    pub bottom: u32,
}

impl NineSlice {
    /// 用源区域与四边边距创建九宫格；边距之和超出源区域时返回 [`SpriteError::InvalidSize`]。
    pub fn new(
        region: AtlasRegion,
        left: u32,
        top: u32,
        right: u32,
        bottom: u32,
    ) -> Result<Self, SpriteError> {
        if left.saturating_add(right) > region.width || top.saturating_add(bottom) > region.height {
            return Err(SpriteError::InvalidSize);
        }
        Ok(Self {
            region,
            left,
            top,
            right,
            bottom,
        })
    }

    /// 目标尺寸的最小宽高（四角与四边之和）。
    pub fn min_size(&self) -> (f32, f32) {
        (
            (self.left + self.right) as f32,
            (self.top + self.bottom) as f32,
        )
    }

    /// 按行优先返回 9 块源区域：左上、上、右上、左、中、右、左下、下、右下。
    pub fn slices(&self) -> [AtlasRegion; 9] {
        let mid_w = self.region.width - self.left - self.right;
        let mid_h = self.region.height - self.top - self.bottom;
        let xs = [
            self.region.x,
            self.region.x + self.left,
            self.region.x + self.left + mid_w,
        ];
        let ys = [
            self.region.y,
            self.region.y + self.top,
            self.region.y + self.top + mid_h,
        ];
        let ws = [self.left, mid_w, self.right];
        let hs = [self.top, mid_h, self.bottom];
        let mut out = [AtlasRegion::default(); 9];
        for row in 0..3 {
            for col in 0..3 {
                out[row * 3 + col] = AtlasRegion {
                    x: xs[col],
                    y: ys[row],
                    width: ws[col],
                    height: hs[row],
                };
            }
        }
        out
    }

    /// 展开为 9 个精灵：`(x, y)` 为目标左上角，`width`/`height` 为目标尺寸。
    ///
    /// 目标尺寸小于 [`min_size`](Self::min_size) 或非有限值时返回 [`SpriteError::InvalidSize`]。
    pub fn sprites(
        &self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        z: f32,
        tint: [u8; 4],
    ) -> Result<Vec<Sprite>, SpriteError> {
        let (min_w, min_h) = self.min_size();
        if !width.is_finite() || !height.is_finite() || width < min_w || height < min_h {
            return Err(SpriteError::InvalidSize);
        }
        let ws = [
            self.left as f32,
            width - (self.left + self.right) as f32,
            self.right as f32,
        ];
        let hs = [
            self.top as f32,
            height - (self.top + self.bottom) as f32,
            self.bottom as f32,
        ];
        let xs = [x, x + ws[0], x + ws[0] + ws[1]];
        let ys = [y, y + hs[0], y + hs[0] + hs[1]];
        let regions = self.slices();
        let mut sprites = Vec::with_capacity(9);
        for (index, region) in regions.iter().enumerate() {
            let row = index / 3;
            let col = index % 3;
            if region.width == 0 || region.height == 0 {
                continue;
            }
            sprites.push(
                Sprite::new(*region)
                    .position(xs[col] + ws[col] * 0.5, ys[row] + hs[row] * 0.5)
                    .size(ws[col], hs[row])
                    .tint(tint)
                    .z(z),
            );
        }
        Ok(sprites)
    }

    /// 把九宫格直接光栅化到 RGBA8 目标缓冲的指定矩形（外边界覆盖率抗锯齿）。
    ///
    /// 与 [`sprites`](Self::sprites) 的 9 块独立提交不同：每个目标像素先按所在切片连续映射
    /// 回源图区域，再做一次预乘双线性采样，切片边界处源坐标连续，因此不会出现分块独立采样
    /// 造成的接缝与边缘重影；目标矩形外沿按像素方格与矩形的交叠面积（0..=1）抗锯齿，支持
    /// 非整数位置与尺寸。返回实际写入的像素数。
    ///
    /// `target` 为 `target_size.0 × target_size.1` 的 RGBA8 缓冲（与背景已有像素按 src-over
    /// 合成）；`destination` 为目标矩形 `(x, y, width, height)`。目标尺寸小于
    /// [`min_size`](Self::min_size)、非有限、缓冲长度不符或源区域越出图集时返回错误。
    pub fn rasterize(
        &self,
        atlas: &Atlas,
        target: &mut [u8],
        target_size: (u32, u32),
        destination: (f32, f32, f32, f32),
        tint: [u8; 4],
    ) -> Result<usize, SpriteError> {
        let (x, y, width, height) = destination;
        let (min_w, min_h) = self.min_size();
        if !x.is_finite()
            || !y.is_finite()
            || !width.is_finite()
            || !height.is_finite()
            || width < min_w
            || height < min_h
        {
            return Err(SpriteError::InvalidSize);
        }
        let (target_w, target_h) = target_size;
        if target_w == 0 || target_h == 0 {
            return Err(SpriteError::InvalidSize);
        }
        let expected = (target_w as usize)
            .checked_mul(target_h as usize)
            .and_then(|count| count.checked_mul(4))
            .ok_or(SpriteError::InvalidSize)?;
        if target.len() != expected {
            return Err(SpriteError::InvalidPixelLength {
                expected,
                actual: target.len(),
            });
        }
        let region = self.region;
        if region.width == 0
            || region.height == 0
            || region.x.saturating_add(region.width) > atlas.width()
            || region.y.saturating_add(region.height) > atlas.height()
        {
            return Err(SpriteError::RegionOutOfBounds {
                name: "nine_slice".to_owned(),
            });
        }
        // 目标包围盒裁剪到缓冲范围：左/上取 floor（部分覆盖的边缘像素），右/下取 ceil。
        let bx0 = x.floor().clamp(0.0, target_w as f32) as u32;
        let by0 = y.floor().clamp(0.0, target_h as f32) as u32;
        let bx1 = (x + width).ceil().clamp(0.0, target_w as f32) as u32;
        let by1 = (y + height).ceil().clamp(0.0, target_h as f32) as u32;
        if bx0 >= bx1 || by0 >= by1 {
            return Ok(0);
        }
        let mid_src_w = region.width - self.left - self.right;
        let mid_src_h = region.height - self.top - self.bottom;
        let tint_scale = tint.map(|value| value as f32 / 255.0);
        let mut written = 0usize;
        for gy in by0..by1 {
            let gyf = gy as f32;
            let cov_y = ((gyf + 1.0).min(y + height) - gyf.max(y)).clamp(0.0, 1.0);
            if cov_y <= 0.0 {
                continue;
            }
            let ly = (gyf + 0.5 - y).clamp(0.0, height);
            let sy = map_axis(ly, height, self.top, mid_src_h, self.bottom, region.y);
            for gx in bx0..bx1 {
                let gxf = gx as f32;
                let cov_x = ((gxf + 1.0).min(x + width) - gxf.max(x)).clamp(0.0, 1.0);
                let coverage = cov_x * cov_y;
                if coverage <= 0.0 {
                    continue;
                }
                let lx = (gxf + 0.5 - x).clamp(0.0, width);
                let sx = map_axis(lx, width, self.left, mid_src_w, self.right, region.x);
                let sample = sample_region_premultiplied(atlas, region, sx, sy);
                let alpha = (sample[3] / 255.0) * tint_scale[3] * coverage;
                if alpha <= 0.0 {
                    continue;
                }
                let sr = sample[0] * tint_scale[0] * tint_scale[3] * coverage;
                let sg = sample[1] * tint_scale[1] * tint_scale[3] * coverage;
                let sb = sample[2] * tint_scale[2] * tint_scale[3] * coverage;
                let idx = (gy as usize * target_w as usize + gx as usize) * 4;
                let inv_alpha = 1.0 - alpha;
                let dst = &mut target[idx..idx + 4];
                dst[0] = (sr + dst[0] as f32 * inv_alpha).round().clamp(0.0, 255.0) as u8;
                dst[1] = (sg + dst[1] as f32 * inv_alpha).round().clamp(0.0, 255.0) as u8;
                dst[2] = (sb + dst[2] as f32 * inv_alpha).round().clamp(0.0, 255.0) as u8;
                dst[3] = (alpha * 255.0 + dst[3] as f32 * inv_alpha)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                written += 1;
            }
        }
        Ok(written)
    }
}

/// 单轴九宫格映射：把目标局部坐标（0..=total）映射为源图连续采样坐标（像素中心索引）。
///
/// 固定边两段按 1:1 比例映射、中间段按目标/源长度比例拉伸；返回坐标已减去 0.5 以对齐
/// 双线性采样的像素中心约定（整数坐标即对应源像素中心）。
fn map_axis(local: f32, total: f32, lead: u32, mid_src: u32, trail: u32, src_start: u32) -> f32 {
    let lead_f = lead as f32;
    let trail_f = trail as f32;
    let mid_dst = (total - lead_f - trail_f).max(0.0);
    let (ratio, src_origin, src_len) = if local < lead_f {
        (local / lead_f, src_start as f32, lead_f)
    } else if local < lead_f + mid_dst {
        let ratio = if mid_dst > 0.0 {
            (local - lead_f) / mid_dst
        } else {
            0.0
        };
        (ratio, (src_start + lead) as f32, mid_src as f32)
    } else if trail_f > 0.0 {
        let ratio = ((local - lead_f - mid_dst) / trail_f).clamp(0.0, 1.0);
        (ratio, (src_start + lead + mid_src) as f32, trail_f)
    } else {
        (0.0, (src_start + lead + mid_src) as f32, 0.0)
    };
    src_origin + ratio.clamp(0.0, 1.0) * src_len - 0.5
}

/// 读取图集内单个预乘 Alpha 像素（调用方保证坐标在图集范围内）。
fn premultiplied_pixel(atlas: &Atlas, x: u32, y: u32) -> [f32; 4] {
    let idx = (y as usize * atlas.width() as usize + x as usize) * 4;
    let pixel = &atlas.pixels()[idx..idx + 4];
    let alpha = pixel[3] as f32;
    let scale = alpha / 255.0;
    [
        pixel[0] as f32 * scale,
        pixel[1] as f32 * scale,
        pixel[2] as f32 * scale,
        alpha,
    ]
}

/// 在九宫格源区域内做预乘双线性采样：采样坐标钳制在区域内部，避免读入图集其它区域。
fn sample_region_premultiplied(atlas: &Atlas, region: AtlasRegion, sx: f32, sy: f32) -> [f32; 4] {
    let floor_x = sx.floor();
    let floor_y = sy.floor();
    let fx = (sx - floor_x).clamp(0.0, 1.0);
    let fy = (sy - floor_y).clamp(0.0, 1.0);
    let min_x = region.x as f32;
    let min_y = region.y as f32;
    let max_x = (region.x + region.width - 1) as f32;
    let max_y = (region.y + region.height - 1) as f32;
    let x0 = floor_x.clamp(min_x, max_x) as u32;
    let x1 = (floor_x + 1.0).clamp(min_x, max_x) as u32;
    let y0 = floor_y.clamp(min_y, max_y) as u32;
    let y1 = (floor_y + 1.0).clamp(min_y, max_y) as u32;
    let p00 = premultiplied_pixel(atlas, x0, y0);
    let p10 = premultiplied_pixel(atlas, x1, y0);
    let p01 = premultiplied_pixel(atlas, x0, y1);
    let p11 = premultiplied_pixel(atlas, x1, y1);
    let mut out = [0.0f32; 4];
    for (channel, value) in out.iter_mut().enumerate() {
        let top = p00[channel] * (1.0 - fx) + p10[channel] * fx;
        let bottom = p01[channel] * (1.0 - fx) + p11[channel] * fx;
        *value = top * (1.0 - fy) + bottom * fy;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slices_cover_source_without_overlap() {
        let region = AtlasRegion {
            x: 4,
            y: 6,
            width: 20,
            height: 16,
        };
        let nine = NineSlice::new(region, 3, 2, 5, 4).unwrap();
        let slices = nine.slices();
        assert_eq!(
            slices[0],
            AtlasRegion {
                x: 4,
                y: 6,
                width: 3,
                height: 2
            }
        );
        assert_eq!(
            slices[4],
            AtlasRegion {
                x: 7,
                y: 8,
                width: 12,
                height: 10
            }
        );
        assert_eq!(
            slices[8],
            AtlasRegion {
                x: 19,
                y: 18,
                width: 5,
                height: 4
            }
        );
        let sum: u32 = slices.iter().map(|s| s.width * s.height).sum();
        assert_eq!(sum, region.width * region.height);
        for a in 0..9 {
            for b in a + 1..9 {
                let sa = slices[a];
                let sb = slices[b];
                let overlap = sa.x < sb.x + sb.width
                    && sb.x < sa.x + sa.width
                    && sa.y < sb.y + sb.height
                    && sb.y < sa.y + sa.height;
                assert!(!overlap, "slice {a} and {b} overlap");
            }
        }
    }

    #[test]
    fn sprites_fill_target_without_gaps() {
        let nine = NineSlice::new(
            AtlasRegion {
                x: 0,
                y: 0,
                width: 20,
                height: 16,
            },
            3,
            2,
            5,
            4,
        )
        .unwrap();
        let sprites = nine
            .sprites(10.0, 20.0, 100.0, 60.0, 2.0, [255, 0, 0, 128])
            .unwrap();
        assert_eq!(sprites.len(), 9);
        assert_eq!(sprites[0].position, [11.5, 21.0]);
        assert_eq!(sprites[0].size, [3.0, 2.0]);
        assert_eq!(sprites[4].position, [10.0 + 3.0 + 46.0, 20.0 + 2.0 + 27.0]);
        assert_eq!(sprites[4].size, [92.0, 54.0]);
        assert_eq!(
            sprites[8].position,
            [10.0 + 3.0 + 92.0 + 2.5, 20.0 + 2.0 + 54.0 + 2.0]
        );
        assert_eq!(sprites[8].size, [5.0, 4.0]);
        for sprite in &sprites {
            assert_eq!(sprite.tint, [255, 0, 0, 128]);
            assert_eq!(sprite.z, 2.0);
        }
    }

    #[test]
    fn rejects_invalid_margins_and_targets() {
        let region = AtlasRegion {
            x: 0,
            y: 0,
            width: 10,
            height: 10,
        };
        assert_eq!(
            NineSlice::new(region, 6, 0, 5, 0),
            Err(SpriteError::InvalidSize)
        );
        let nine = NineSlice::new(region, 2, 2, 2, 2).unwrap();
        assert_eq!(nine.min_size(), (4.0, 4.0));
        assert_eq!(
            nine.sprites(0.0, 0.0, 3.0, 10.0, 0.0, [255; 4]),
            Err(SpriteError::InvalidSize)
        );
        assert_eq!(
            nine.sprites(0.0, 0.0, 10.0, f32::NAN, 0.0, [255; 4]),
            Err(SpriteError::InvalidSize)
        );
    }

    #[test]
    fn zero_width_middle_skips_center_column() {
        let nine = NineSlice::new(
            AtlasRegion {
                x: 0,
                y: 0,
                width: 10,
                height: 10,
            },
            5,
            2,
            5,
            2,
        )
        .unwrap();
        let sprites = nine.sprites(0.0, 0.0, 10.0, 20.0, 0.0, [255; 4]).unwrap();
        assert_eq!(sprites.len(), 6);
    }

    /// 构造 6×6 图集：左上 2×2 为红色，其余为蓝色。
    fn red_corner_atlas() -> Atlas {
        let mut pixels = vec![0u8; 6 * 6 * 4];
        for y in 0..6 {
            for x in 0..6 {
                let idx = (y * 6 + x) * 4;
                let color = if x < 2 && y < 2 {
                    [255, 0, 0, 255]
                } else {
                    [0, 0, 255, 255]
                };
                pixels[idx..idx + 4].copy_from_slice(&color);
            }
        }
        Atlas::from_rgba(6, 6, pixels).unwrap()
    }

    /// 取目标缓冲中的像素。
    fn pixel_at(buffer: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let idx = (y * width + x) as usize * 4;
        [
            buffer[idx],
            buffer[idx + 1],
            buffer[idx + 2],
            buffer[idx + 3],
        ]
    }

    #[test]
    fn rasterize_maps_slices_without_seams_and_keeps_corners() {
        let atlas = red_corner_atlas();
        let nine = NineSlice::new(
            AtlasRegion {
                x: 0,
                y: 0,
                width: 6,
                height: 6,
            },
            2,
            2,
            2,
            2,
        )
        .unwrap();
        let mut target = vec![0u8; 20 * 20 * 4];
        for pixel in target.chunks_exact_mut(4) {
            pixel.copy_from_slice(&[0, 0, 0, 255]);
        }
        let written = nine
            .rasterize(
                &atlas,
                &mut target,
                (20, 20),
                (0.0, 0.0, 20.0, 20.0),
                [255; 4],
            )
            .unwrap();
        assert_eq!(written, 20 * 20);
        // 左上角块 1:1 保持红色原像素。
        for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            assert_eq!(pixel_at(&target, 20, x, y), [255, 0, 0, 255]);
        }
        // 角块固定 2px：x = 3 已进入拉伸区（红→蓝连续插值而非整图拉伸的纯红），中部为蓝，
        // 且整块目标无背景黑像素。
        let stretched = pixel_at(&target, 20, 3, 0);
        assert!(
            stretched[2] > stretched[0],
            "x = 3 应进入拉伸区并偏向蓝色：{stretched:?}"
        );
        assert_eq!(pixel_at(&target, 20, 10, 10), [0, 0, 255, 255]);
        for pixel in target.chunks_exact(4) {
            assert_ne!(&pixel[..4], &[0, 0, 0, 255], "九宫格不应出现缝隙");
        }
    }

    #[test]
    fn rasterize_antialiases_non_integer_bounds() {
        let mut pixels = vec![0u8; 6 * 6 * 4];
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.copy_from_slice(&[10, 20, 30, 255]);
        }
        let atlas = Atlas::from_rgba(6, 6, pixels).unwrap();
        let nine = NineSlice::new(
            AtlasRegion {
                x: 0,
                y: 0,
                width: 6,
                height: 6,
            },
            2,
            2,
            2,
            2,
        )
        .unwrap();
        let mut target = vec![0u8; 8 * 8 * 4];
        for pixel in target.chunks_exact_mut(4) {
            pixel.copy_from_slice(&[0, 0, 0, 255]);
        }
        // 宽 4.25：第 5 列像素（gx = 4）覆盖 0.25。
        let written = nine
            .rasterize(&atlas, &mut target, (8, 8), (0.0, 0.0, 4.25, 4.0), [255; 4])
            .unwrap();
        assert_eq!(written, 5 * 4);
        assert_eq!(pixel_at(&target, 8, 2, 2), [10, 20, 30, 255]);
        assert_eq!(pixel_at(&target, 8, 4, 1), [3, 5, 8, 255]);
        assert_eq!(pixel_at(&target, 8, 5, 1), [0, 0, 0, 255]);
        // 非整数位置：左/上边缘像素按覆盖比例渐隐，内部保持原色。
        let mut shifted = vec![0u8; 8 * 8 * 4];
        for pixel in shifted.chunks_exact_mut(4) {
            pixel.copy_from_slice(&[0, 0, 0, 255]);
        }
        nine.rasterize(
            &atlas,
            &mut shifted,
            (8, 8),
            (0.5, 0.25, 4.0, 4.0),
            [255; 4],
        )
        .unwrap();
        assert_eq!(pixel_at(&shifted, 8, 0, 0), [4, 8, 11, 255]);
        assert_eq!(pixel_at(&shifted, 8, 1, 1), [10, 20, 30, 255]);
        // 右边缘像素（gx = 4）同样按 0.5 横向覆盖渐隐，gx = 5 为背景。
        assert_eq!(pixel_at(&shifted, 8, 4, 0), [4, 8, 11, 255]);
        assert_eq!(pixel_at(&shifted, 8, 5, 0), [0, 0, 0, 255]);
    }

    #[test]
    fn rasterize_rejects_invalid_inputs() {
        let atlas = red_corner_atlas();
        let nine = NineSlice::new(
            AtlasRegion {
                x: 0,
                y: 0,
                width: 6,
                height: 6,
            },
            2,
            2,
            2,
            2,
        )
        .unwrap();
        let mut target = vec![0u8; 8 * 8 * 4];
        assert_eq!(
            nine.rasterize(&atlas, &mut target, (8, 8), (0.0, 0.0, 3.0, 8.0), [255; 4]),
            Err(SpriteError::InvalidSize)
        );
        assert_eq!(
            nine.rasterize(
                &atlas,
                &mut target,
                (8, 8),
                (0.0, 0.0, f32::NAN, 8.0),
                [255; 4]
            ),
            Err(SpriteError::InvalidSize)
        );
        assert_eq!(
            nine.rasterize(
                &atlas,
                &mut [0u8; 3],
                (8, 8),
                (0.0, 0.0, 8.0, 8.0),
                [255; 4]
            ),
            Err(SpriteError::InvalidPixelLength {
                expected: 8 * 8 * 4,
                actual: 3
            })
        );
        let outside = NineSlice::new(
            AtlasRegion {
                x: 4,
                y: 0,
                width: 4,
                height: 4,
            },
            1,
            1,
            1,
            1,
        )
        .unwrap();
        assert_eq!(
            outside.rasterize(&atlas, &mut target, (8, 8), (0.0, 0.0, 8.0, 8.0), [255; 4]),
            Err(SpriteError::RegionOutOfBounds {
                name: "nine_slice".to_owned()
            })
        );
    }
}
