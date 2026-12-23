//! 图集打包与 JSON 清单：把多张 RGBA8 图像合成为一张图集，供 [`super::SpriteBatch`] 单次上传。
//!
//! 打包采用按高度降序的 Shelf（行式）算法，零新图像依赖；四周与帧间留 `padding` 像素，
//! 避免双线性采样时相邻精灵渗色。清单为稳定 JSON，可由 CLI 打包期生成、运行时经
//! [`super::Atlas::from_manifest`] 还原，保证离线资源管线闭环。

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{Atlas, AtlasRegion, SpriteError};

/// 图集清单格式版本；不兼容的变更需递增此值。
pub const MANIFEST_VERSION: u32 = 1;

/// 单张待打包的 RGBA8 精灵图像。
#[derive(Clone, Debug)]
pub struct PackerInput {
    /// 精灵名称（清单中的唯一键）。
    pub name: String,
    /// 宽度（像素）。
    pub width: u32,
    /// 高度（像素）。
    pub height: u32,
    /// 紧凑 RGBA8 像素，长度必须为 `width * height * 4`。
    pub pixels: Vec<u8>,
}

impl PackerInput {
    /// 创建并校验一张待打包的 RGBA8 精灵。
    pub fn new(
        name: impl Into<String>,
        width: u32,
        height: u32,
        pixels: Vec<u8>,
    ) -> Result<Self, SpriteError> {
        let name = name.into();
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|count| count.checked_mul(4))
            .ok_or_else(|| SpriteError::PackFailed(format!("精灵 {name} 尺寸溢出")))?;
        if width == 0 || height == 0 {
            return Err(SpriteError::PackFailed(format!("精灵 {name} 尺寸为 0")));
        }
        if pixels.len() != expected {
            return Err(SpriteError::PackFailed(format!(
                "精灵 {name} 像素长度不符：期望 {expected}，实际 {}",
                pixels.len()
            )));
        }
        Ok(Self {
            name,
            width,
            height,
            pixels,
        })
    }
}

/// 图集打包选项。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackOptions {
    /// 图集最大宽度（像素）。
    pub max_width: u32,
    /// 图集最大高度（像素）。
    pub max_height: u32,
    /// 像素四周与相邻精灵之间的留白（像素），用于防渗色。
    pub padding: u32,
    /// 是否把最终图集尺寸向上对齐到 2 的幂。
    pub power_of_two: bool,
}

impl Default for PackOptions {
    fn default() -> Self {
        Self {
            max_width: 1024,
            max_height: 1024,
            padding: 1,
            power_of_two: false,
        }
    }
}

impl PackOptions {
    /// 设置图集最大宽高。
    pub fn max_size(mut self, width: u32, height: u32) -> Self {
        self.max_width = width;
        self.max_height = height;
        self
    }

    /// 设置防渗色留白。
    pub fn padding(mut self, padding: u32) -> Self {
        self.padding = padding;
        self
    }

    /// 是否将最终图集尺寸对齐到 2 的幂。
    pub fn power_of_two(mut self, enabled: bool) -> Self {
        self.power_of_two = enabled;
        self
    }
}

/// 可序列化/反序列化的图集清单，与 [`super::Atlas`] 的命名区域一一对应。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AtlasManifest {
    /// 清单格式版本。
    pub version: u32,
    /// 图集宽度（像素）。
    pub width: u32,
    /// 图集高度（像素）。
    pub height: u32,
    /// 打包时使用的留白（像素）。
    pub padding: u32,
    /// 精灵名称 → 图集内区域。
    pub regions: BTreeMap<String, AtlasRegion>,
}

impl AtlasManifest {
    /// 序列化为便于人工检查与版本控制的 JSON 文本。
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    /// 从 JSON 文本解析清单。
    pub fn from_json(json: &str) -> Result<Self, SpriteError> {
        serde_json::from_str(json)
            .map_err(|err| SpriteError::PackFailed(format!("清单 JSON 解析失败：{err}")))
    }
}

/// 打包结果：包含 RGBA8 图集、命名区域与可持久化的清单。
#[derive(Clone, Debug)]
pub struct PackedAtlas {
    atlas: Atlas,
    manifest: AtlasManifest,
}

impl PackedAtlas {
    /// 打包后的图集。
    pub fn atlas(&self) -> &Atlas {
        &self.atlas
    }

    /// 打包后的清单。
    pub fn manifest(&self) -> &AtlasManifest {
        &self.manifest
    }

    /// 取出图集本体。
    pub fn into_atlas(self) -> Atlas {
        self.atlas
    }

    /// 导出清单 JSON。
    pub fn to_json(&self) -> String {
        self.manifest.to_json()
    }
}

/// 把多张 RGBA8 精灵打包为单张图集与 JSON 清单。
///
/// 精灵按高度降序（同高按名称升序）放入当前行，行满后换行；所有尺寸校验通过后
/// 才会分配图集像素。超出 `max_width` / `max_height` 时返回 [`SpriteError::PackFailed`]。
pub fn pack_atlas(
    inputs: &[PackerInput],
    options: PackOptions,
) -> Result<PackedAtlas, SpriteError> {
    if inputs.is_empty() {
        return Err(SpriteError::PackFailed("没有待打包的精灵".to_string()));
    }
    if options.max_width == 0 || options.max_height == 0 {
        return Err(SpriteError::PackFailed("图集最大尺寸不能为 0".to_string()));
    }

    let mut names = BTreeSet::new();
    for input in inputs {
        if !names.insert(input.name.as_str()) {
            return Err(SpriteError::PackFailed(format!(
                "精灵名称重复：{}",
                input.name
            )));
        }
        let pad = options.padding.saturating_mul(2);
        if input.width.saturating_add(pad) > options.max_width
            || input.height.saturating_add(pad) > options.max_height
        {
            return Err(SpriteError::PackFailed(format!(
                "精灵 {} 尺寸（{}×{}，含留白 {}）超过图集上限 {}×{}",
                input.name,
                input.width,
                input.height,
                options.padding,
                options.max_width,
                options.max_height
            )));
        }
    }

    let mut order: Vec<&PackerInput> = inputs.iter().collect();
    order.sort_by(|a, b| b.height.cmp(&a.height).then_with(|| a.name.cmp(&b.name)));

    let padding = options.padding;
    // 四周统一留 `padding`，相邻精灵之间留 `2 * padding`。
    let mut cursor_x = 0u32;
    let mut shelf_y = 0u32;
    let mut shelf_height = 0u32;
    let mut used_width = 0u32;
    let mut used_bottom = 0u32;
    let mut placements: Vec<(String, AtlasRegion)> = Vec::with_capacity(order.len());

    for input in order {
        let mut x = cursor_x.saturating_add(padding);
        let mut y = shelf_y.saturating_add(padding);
        let right = x.saturating_add(input.width).saturating_add(padding);
        let bottom = y.saturating_add(input.height).saturating_add(padding);
        if right > options.max_width || bottom > options.max_height {
            // 换行时先结算当前行高度，再重新从左侧开始。
            shelf_y = shelf_y.saturating_add(shelf_height).saturating_add(padding);
            shelf_height = 0;
            x = padding;
            y = shelf_y.saturating_add(padding);
        }
        let right = x.saturating_add(input.width).saturating_add(padding);
        let bottom = y.saturating_add(input.height).saturating_add(padding);
        if right > options.max_width || bottom > options.max_height {
            return Err(SpriteError::PackFailed(format!(
                "图集容量不足，无法放置精灵 {}（{}×{}，上限 {}×{}）",
                input.name, input.width, input.height, options.max_width, options.max_height
            )));
        }
        let region = AtlasRegion {
            x,
            y,
            width: input.width,
            height: input.height,
        };
        used_width = used_width.max(right);
        used_bottom = used_bottom.max(bottom);
        cursor_x = right;
        shelf_height = shelf_height.max(input.height);
        placements.push((input.name.clone(), region));
    }
    let used_height = used_bottom;

    let (width, height) = if options.power_of_two {
        let limit_w = largest_power_of_two_at_most(options.max_width);
        let limit_h = largest_power_of_two_at_most(options.max_height);
        let w = next_power_of_two(used_width);
        let h = next_power_of_two(used_height);
        if w > limit_w || h > limit_h {
            return Err(SpriteError::PackFailed(format!(
                "2 的幂对齐后尺寸 {w}×{h} 超过上限 {}×{}",
                limit_w, limit_h
            )));
        }
        (w, h)
    } else {
        (used_width, used_height)
    };

    let mut pixels = vec![0u8; (width as usize) * (height as usize) * 4];
    let mut by_name: BTreeMap<&str, &PackerInput> =
        inputs.iter().map(|i| (i.name.as_str(), i)).collect();
    let mut regions = BTreeMap::new();
    for (name, region) in placements {
        let input = by_name
            .remove(name.as_str())
            .ok_or_else(|| SpriteError::PackFailed(format!("精灵 {name} 丢失")))?;
        blit_rgba(
            &mut pixels,
            width,
            &region,
            &input.pixels,
            input.width,
            input.height,
        );
        regions.insert(name, region);
    }

    let mut atlas = Atlas::from_rgba(width, height, pixels)?;
    for (name, region) in &regions {
        atlas = atlas.with_region(name.clone(), *region)?;
    }
    let manifest = AtlasManifest {
        version: MANIFEST_VERSION,
        width,
        height,
        padding,
        regions,
    };
    Ok(PackedAtlas { atlas, manifest })
}

/// 把单张精灵的 RGBA8 像素拷贝到图集指定区域。
fn blit_rgba(
    atlas: &mut [u8],
    atlas_width: u32,
    region: &AtlasRegion,
    src: &[u8],
    src_width: u32,
    src_height: u32,
) {
    let aw = atlas_width as usize;
    for row in 0..src_height as usize {
        let dst_start = ((region.y as usize + row) * aw + region.x as usize) * 4;
        let src_start = row * (src_width as usize) * 4;
        let len = (src_width as usize) * 4;
        atlas[dst_start..dst_start + len].copy_from_slice(&src[src_start..src_start + len]);
    }
}

fn next_power_of_two(value: u32) -> u32 {
    if value <= 1 {
        1
    } else {
        value.next_power_of_two()
    }
}

fn largest_power_of_two_at_most(value: u32) -> u32 {
    if value == 0 {
        0
    } else {
        1 << (31 - value.leading_zeros())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_input(name: &str, width: u32, height: u32, rgba: [u8; 4]) -> PackerInput {
        PackerInput::new(
            name,
            width,
            height,
            rgba.repeat((width as usize) * (height as usize)),
        )
        .unwrap()
    }

    #[test]
    fn packs_regions_without_overlap_and_preserves_pixels() {
        let inputs = vec![
            solid_input("a", 4, 4, [255, 0, 0, 255]),
            solid_input("b", 8, 2, [0, 255, 0, 255]),
            solid_input("c", 2, 6, [0, 0, 255, 255]),
        ];
        let packed = pack_atlas(&inputs, PackOptions::default().padding(2)).unwrap();
        let atlas = packed.atlas();
        assert_eq!(atlas.regions().len(), 3);
        assert_eq!(packed.manifest().padding, 2);
        assert_eq!(packed.manifest().version, MANIFEST_VERSION);

        let regions: Vec<_> = atlas.regions().values().copied().collect();
        for (i, &r) in regions.iter().enumerate() {
            assert!(r.x >= 2 && r.y >= 2);
            assert!(r.x + r.width + 2 <= atlas.width());
            assert!(r.y + r.height + 2 <= atlas.height());
            for (j, &other) in regions.iter().enumerate() {
                if i == j {
                    continue;
                }
                let separated = r.x + r.width + 2 <= other.x
                    || other.x + other.width + 2 <= r.x
                    || r.y + r.height + 2 <= other.y
                    || other.y + other.height + 2 <= r.y;
                assert!(separated, "区域 {r:?} 与 {other:?} 未留足 padding");
            }
        }

        for input in &inputs {
            let region = atlas.region(&input.name).unwrap();
            for row in 0..region.height as usize {
                let dst =
                    ((region.y as usize + row) * atlas.width() as usize + region.x as usize) * 4;
                let src = row * (region.width as usize) * 4;
                assert_eq!(
                    &atlas.pixels()[dst..dst + region.width as usize * 4],
                    &input.pixels[src..src + region.width as usize * 4]
                );
            }
            // padding 环带保持透明。
            let left = ((region.y as usize) * atlas.width() as usize + region.x as usize - 1) * 4;
            assert_eq!(&atlas.pixels()[left..left + 4], &[0, 0, 0, 0]);
        }
    }

    #[test]
    fn manifest_json_round_trip_restores_atlas() {
        let inputs = vec![
            solid_input("hero", 6, 4, [10, 20, 30, 255]),
            solid_input("coin", 3, 3, [200, 180, 20, 255]),
        ];
        let packed = pack_atlas(&inputs, PackOptions::default().padding(1)).unwrap();
        let json = packed.to_json();
        let manifest = AtlasManifest::from_json(&json).unwrap();
        assert_eq!(manifest, *packed.manifest());

        let restored = Atlas::from_manifest(&manifest, packed.atlas().pixels().to_vec()).unwrap();
        assert_eq!(restored.width(), packed.atlas().width());
        assert_eq!(restored.height(), packed.atlas().height());
        assert_eq!(restored.regions(), packed.atlas().regions());
        assert_eq!(restored.pixels(), packed.atlas().pixels());
    }

    #[test]
    fn power_of_two_rounds_up_and_respects_max() {
        let inputs = vec![solid_input("a", 5, 5, [255, 255, 255, 255])];
        let packed = pack_atlas(
            &inputs,
            PackOptions::default()
                .max_size(16, 16)
                .padding(1)
                .power_of_two(true),
        )
        .unwrap();
        assert_eq!(packed.atlas().width(), 8);
        assert_eq!(packed.atlas().height(), 8);

        // 上限 7×7 可容纳 5×5 + padding，但 2 的幂对齐后为 8×8，超出上限内的最大 2 的幂（4×4）。
        let err = pack_atlas(
            &inputs,
            PackOptions::default()
                .max_size(7, 7)
                .padding(1)
                .power_of_two(true),
        )
        .unwrap_err();
        assert!(matches!(err, SpriteError::PackFailed(_)));
    }

    #[test]
    fn rejects_invalid_inputs_and_manifest() {
        assert!(matches!(
            pack_atlas(&[], PackOptions::default()),
            Err(SpriteError::PackFailed(_))
        ));
        let a = solid_input("dup", 2, 2, [1, 2, 3, 4]);
        assert!(matches!(
            pack_atlas(&[a.clone(), a.clone()], PackOptions::default()),
            Err(SpriteError::PackFailed(_))
        ));
        assert!(matches!(
            PackerInput::new("bad", 2, 2, vec![0; 8]),
            Err(SpriteError::PackFailed(_))
        ));
        let packed = pack_atlas(&[a], PackOptions::default()).unwrap();
        assert!(matches!(
            Atlas::from_manifest(
                &AtlasManifest {
                    version: MANIFEST_VERSION + 1,
                    ..packed.manifest().clone()
                },
                packed.atlas().pixels().to_vec()
            ),
            Err(SpriteError::PackFailed(_))
        ));
        assert!(matches!(
            Atlas::from_manifest(packed.manifest(), vec![0; 4]),
            Err(SpriteError::InvalidPixelLength { .. })
        ));
        assert!(AtlasManifest::from_json("{not json").is_err());
    }

    #[test]
    fn wraps_to_new_shelf_when_width_exhausted() {
        let inputs = vec![
            solid_input("a", 8, 4, [10, 0, 0, 255]),
            solid_input("b", 8, 4, [0, 10, 0, 255]),
            solid_input("c", 8, 4, [0, 0, 10, 255]),
        ];
        let packed =
            pack_atlas(&inputs, PackOptions::default().max_size(20, 32).padding(1)).unwrap();
        let a = packed.atlas().region("a").unwrap();
        let c = packed.atlas().region("c").unwrap();
        assert!(c.y > a.y, "第三块应换行放置");
        assert_eq!(packed.atlas().regions().len(), 3);
    }
}
