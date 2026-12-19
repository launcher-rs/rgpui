//! 字形图集：存单通道 alpha 位图，供 Scene 光栅化器按 tile_id 取回。
//! 与 GPU 图集的区别是不上传纹理，直接在 CPU 端做 alpha 混合。

use parking_lot::Mutex;
use rgpui::{
    AtlasKey, AtlasTextureId, AtlasTextureKind, AtlasTile, DevicePixels, GlyphId, PlatformAtlas,
    RenderGlyphParams, Size, TileId,
};
use std::{borrow::Cow, collections::HashMap, sync::Arc};

pub(crate) struct TuiAtlas {
    state: Mutex<AtlasState>,
}

struct AtlasState {
    next_id: u32,
    tiles: HashMap<AtlasKey, AtlasTile>,
    /// tile_id → RGBA 像素（单字形 alpha 位图展开为白色 + alpha）。
    pixels: HashMap<u32, Arc<Vec<u8>>>,
    /// tile_id → 字形 ID（Hybrid 真字符模式反查 tile → GlyphId → char）。
    glyphs: HashMap<u32, GlyphId>,
    /// tile_id → 渲染参数（字符层还原基线时查询 raster origin）。
    glyph_params: HashMap<u32, RenderGlyphParams>,
}

impl TuiAtlas {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(AtlasState {
                next_id: 1,
                tiles: HashMap::new(),
                pixels: HashMap::new(),
                glyphs: HashMap::new(),
                glyph_params: HashMap::new(),
            }),
        })
    }

    /// 按 tile_id 取出图集里的 RGBA 位图，供光栅化器使用。
    pub(crate) fn pixels_for(&self, tile: &AtlasTile) -> Option<Arc<Vec<u8>>> {
        self.state.lock().pixels.get(&tile.tile_id.0).cloned()
    }

    /// 按 tile_id 反查字形 ID（Hybrid 真字符模式用）。
    pub(crate) fn glyph_for_tile(&self, tile: &AtlasTile) -> Option<GlyphId> {
        self.state.lock().glyphs.get(&tile.tile_id.0).copied()
    }

    /// 按 tile_id 取回字形渲染参数，供字符层换算基线位置。
    pub(crate) fn params_for_tile(&self, tile: &AtlasTile) -> Option<RenderGlyphParams> {
        self.state.lock().glyph_params.get(&tile.tile_id.0).cloned()
    }
}

impl PlatformAtlas for TuiAtlas {
    fn get_or_insert_with<'a>(
        &self,
        key: &AtlasKey,
        build: &mut dyn FnMut() -> anyhow::Result<Option<(Size<DevicePixels>, Cow<'a, [u8]>)>>,
    ) -> anyhow::Result<Option<AtlasTile>> {
        {
            let state = self.state.lock();
            if let Some(tile) = state.tiles.get(key) {
                return Ok(Some(*tile));
            }
        }

        let Some((size, bytes)) = build()? else {
            return Ok(None);
        };

        // 记录 tile → GlyphId / 参数，供 Hybrid 真字符模式反查语义与基线。
        let glyph = match key {
            AtlasKey::Glyph(params) => Some((params.glyph_id, params.clone())),
            _ => None,
        };
        let kind = key.texture_kind();

        let mut state = self.state.lock();
        let id = state.next_id;
        state.next_id += 1;

        // 单通道 alpha 展开成 RGBA（白色字形）；LCD 三通道 coverage 直接作为
        // RGB（R/G/B 各子像素覆盖率）存入，alpha=255 表示整像素覆盖，供光栅化器
        // 按通道分别混合。多色精灵来自 RenderImage/emoji，字节已是 BGRA，转成
        // RGBA 供 CPU 光栅化器直接混合。
        let rgba = match kind {
            AtlasTextureKind::Subpixel => {
                let mut rgba = Vec::with_capacity(bytes.len() / 3 * 4);
                for triple in bytes.as_chunks::<3>().0 {
                    rgba.extend_from_slice(&[triple[0], triple[1], triple[2], 255]);
                }
                rgba
            }
            AtlasTextureKind::Polychrome => {
                let mut rgba = Vec::with_capacity(bytes.len());
                for px in bytes.as_chunks::<4>().0 {
                    rgba.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
                }
                rgba
            }
            AtlasTextureKind::Monochrome => {
                let mut rgba = Vec::with_capacity(bytes.len() * 4);
                for &a in bytes.iter() {
                    rgba.extend_from_slice(&[255, 255, 255, a]);
                }
                rgba
            }
        };
        state.pixels.insert(id, Arc::new(rgba));
        if let Some((glyph_id, params)) = glyph {
            state.glyphs.insert(id, glyph_id);
            state.glyph_params.insert(id, params);
        }

        let tile = AtlasTile {
            texture_id: AtlasTextureId { index: 0, kind },
            tile_id: TileId(id),
            padding: 0,
            bounds: rgpui::Bounds {
                origin: rgpui::Point::default(),
                size,
            },
        };
        state.tiles.insert(key.clone(), tile);
        Ok(Some(tile))
    }

    fn remove(&self, key: &AtlasKey) {
        let mut state = self.state.lock();
        if let Some(tile) = state.tiles.remove(key) {
            state.pixels.remove(&tile.tile_id.0);
            state.glyphs.remove(&tile.tile_id.0);
            state.glyph_params.remove(&tile.tile_id.0);
        }
    }
}
