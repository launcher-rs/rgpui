//! 九宫格（3×3 slice）精灵：保持四角不变形，仅拉伸四边与中心，常用于可缩放面板与按钮底板。
//!
//! 九块区域按行优先排列：左上、上、右上、左、中、右、左下、下、右下。
//! [`NineSlice::sprites`] 直接产出 9 个 [`Sprite`]，可并入 [`SpriteBatch`] 经
//! [`paint_batch`](super::paint_batch) 一次提交 GPU 实例化管线，不引入额外绘制调用。

use super::{AtlasRegion, Sprite, SpriteError};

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
}
