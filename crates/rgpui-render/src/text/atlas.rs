//! SDF 字形图集、文本排版与按字号重建的精灵渲染器。
//!
//! `SdfAtlas` 一次按基准字号生成所有字符的伪 MSDF 纹理；`SdfText` 在运行时按
//! 目标字号与颜色从距离场重建预乘 RGBA8 字形纹理，缓存到精灵图集并复用
//! `sprite::paint_batch` 的 GPU 实例化管线。同一份 MSDF 可服务任意放大倍率，
//! 避免为每个字号单独光栅化字体。

use std::collections::HashMap;
use std::rc::Rc;

use rgpui::{Bounds, Hsla, Pixels, Window, hsla};

use super::outline::{SdfFont, TextError};
use super::sdf::{
    DEFAULT_SUPERSAMPLE, flatten_outline, msdf_from_contours, rasterize_coverage,
    reconstruct_glyph_rgba,
};
use crate::sprite::{
    Atlas, AtlasRegion, Camera2D, ClipRect, Sprite, SpriteBatch, SpriteError, paint_batch,
};

/// 单个字符的伪 MSDF 字形数据。
#[derive(Clone, Debug)]
pub struct SdfGlyph {
    /// 对应字符。
    pub ch: char,
    /// 字体内部字形编号。
    pub glyph_id: u16,
    /// 水平前进宽度（em）。
    pub advance: f32,
    /// 轮廓左上角相对基线的偏移（em，屏幕方向）。
    pub offset: [f32; 2],
    /// MSDF 纹理尺寸（像素，含 `spread` 外扩）。
    pub size: [u32; 2],
    /// 距离场外扩（生成字号下的像素）。
    pub spread: f32,
    /// 生成时的字号（像素/em）。
    pub source_pixel_size: f32,
    /// 行优先 RGBA8：RGB 为伪 MSDF 三通道，A 为精确单通道 SDF。
    pub msdf: Vec<u8>,
    /// 在 [`SdfAtlas`] 图集中的 `[x, y, w, h]`。
    pub region: [u32; 4],
}

/// 多行文本对齐方式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextAlign {
    /// 左对齐。
    #[default]
    Left,
    /// 居中对齐。
    Center,
    /// 右对齐。
    Right,
}

/// 排版后的单个字形位置（以首行基线为 y = 0）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedGlyph {
    /// 字符。
    pub ch: char,
    /// 字形 pen 位置的 x（像素）。
    pub x: f32,
    /// 所在行基线的 y（像素）。
    pub y: f32,
}

/// 文本排版结果。
#[derive(Clone, Debug, PartialEq)]
pub struct TextLayout {
    /// 逐字形位置（不含空格与不可见控制字符）。
    pub glyphs: Vec<PlacedGlyph>,
    /// 排版宽度（像素）。
    pub width: f32,
    /// 排版高度（像素，按行数与行高计算）。
    pub height: f32,
    /// 行数。
    pub line_count: usize,
}

/// 按给定字号与规则排版纯文本（不含双向文字与复杂脚本整形）。
///
/// `max_width` 为 Some 时按单词边界（空格）换行，超长单词直接断行；
/// `line_height` 为行距（em），`letter_spacing` 为额外字距（em）。
pub fn layout_text(
    font: &SdfFont,
    text: &str,
    size: f32,
    letter_spacing: f32,
    line_height: f32,
    max_width: Option<f32>,
    align: TextAlign,
) -> TextLayout {
    let mut lines: Vec<Vec<(char, f32)>> = Vec::new();
    let mut current: Vec<(char, f32)> = Vec::new();
    let spacing = letter_spacing * size;
    let limit = max_width.filter(|w| *w > 0.0);

    for ch in text.chars() {
        if ch == '\n' {
            lines.push(std::mem::take(&mut current));
            continue;
        }
        let advance = font.advance(ch) * size + spacing;
        if let Some(max) = limit {
            let current_width: f32 = current.iter().map(|(_, a)| *a).sum();
            if !current.is_empty() && current_width + advance > max {
                // 丢弃行尾空格，再优先在最后一个空格处断行以保持单词完整。
                while current.last().is_some_and(|(c, _)| *c == ' ') {
                    current.pop();
                }
                let split = current.iter().rposition(|(c, _)| *c == ' ');
                if let Some(pos) = split {
                    let tail: Vec<(char, f32)> = current.drain(pos + 1..).collect();
                    let head: Vec<(char, f32)> = current.drain(..pos).collect();
                    if !head.is_empty() {
                        lines.push(head);
                    }
                    current = tail;
                } else if !current.is_empty() {
                    lines.push(std::mem::take(&mut current));
                }
            }
        }
        current.push((ch, advance));
    }
    lines.push(current);

    let row_height = line_height * size;
    let widest = lines
        .iter()
        .map(|line| line.iter().map(|(_, a)| *a).sum::<f32>())
        .fold(0.0f32, f32::max);
    let box_width = limit.unwrap_or(widest);
    let mut glyphs = Vec::new();
    for (row, line) in lines.iter().enumerate() {
        let width = line.iter().map(|(_, a)| *a).sum::<f32>();
        let start_x = match align {
            TextAlign::Left => 0.0,
            TextAlign::Center => (box_width - width) * 0.5,
            TextAlign::Right => box_width - width,
        };
        let baseline_y = row as f32 * row_height;
        let mut pen_x = start_x;
        for &(ch, advance) in line {
            if ch != ' ' {
                glyphs.push(PlacedGlyph {
                    ch,
                    x: pen_x,
                    y: baseline_y,
                });
            }
            pen_x += advance;
        }
    }
    TextLayout {
        glyphs,
        width: box_width,
        height: (lines.len() as f32) * row_height,
        line_count: lines.len(),
    }
}

/// 基准字号下打包的伪 MSDF 字形图集。
#[derive(Debug)]
pub struct SdfAtlas {
    font: Rc<SdfFont>,
    pixel_size: u32,
    spread: u32,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    glyphs: HashMap<char, SdfGlyph>,
}

impl SdfAtlas {
    /// 按 `pixel_size`（像素/em）为 `chars` 中的唯一字符生成伪 MSDF 图集。
    ///
    /// `spread` 为距离场外扩像素（建议 4~8），越大越支持极端放大与发光描边。
    pub fn new(
        font: Rc<SdfFont>,
        pixel_size: u32,
        spread: u32,
        chars: &str,
    ) -> Result<Self, TextError> {
        if pixel_size < 4 || pixel_size > 256 || spread < 1 || spread > 32 {
            return Err(TextError::InvalidConfig(
                "pixel_size 需在 4..=256，spread 需在 1..=32",
            ));
        }
        let mut atlas = Self {
            font,
            pixel_size,
            spread,
            width: 1,
            height: 1,
            pixels: Vec::new(),
            glyphs: HashMap::new(),
        };
        atlas.extend(chars)?;
        Ok(atlas)
    }

    /// 追加字符并重新打包图集，返回实际新增的字形数。
    pub fn extend(&mut self, chars: &str) -> Result<usize, TextError> {
        let scale = self.pixel_size as f32;
        let spread = self.spread as f32;
        let mut added = 0usize;
        for ch in chars.chars() {
            if self.glyphs.contains_key(&ch) || ch == '\n' || ch == '\r' {
                continue;
            }
            let Some(outline) = self.font.outline(ch) else {
                continue;
            };
            let [min_x, min_y, max_x, max_y] = outline.bounds;
            let origin_x = min_x * scale - spread;
            let origin_y = min_y * scale - spread;
            let w = ((max_x - min_x) * scale).ceil().max(1.0) as u32 + self.spread * 2;
            let h = ((max_y - min_y) * scale).ceil().max(1.0) as u32 + self.spread * 2;
            let msdf = if outline.is_empty() {
                Vec::new()
            } else {
                let contours = flatten_outline(&outline, scale, [-origin_x, -origin_y], 0.25);
                let coverage = rasterize_coverage(&contours, w, h, DEFAULT_SUPERSAMPLE);
                msdf_from_contours(&contours, &coverage, w, h, spread)
            };
            self.glyphs.insert(
                ch,
                SdfGlyph {
                    ch,
                    glyph_id: outline.glyph_id,
                    advance: outline.advance,
                    offset: [min_x, min_y],
                    size: if outline.is_empty() { [0, 0] } else { [w, h] },
                    spread,
                    source_pixel_size: scale,
                    msdf,
                    region: [0; 4],
                },
            );
            added += 1;
        }
        if added > 0 {
            self.repack()?;
        }
        Ok(added)
    }

    /// 所关联的字体。
    pub fn font(&self) -> &Rc<SdfFont> {
        &self.font
    }

    /// 生成字号的像素/em。
    pub fn pixel_size(&self) -> u32 {
        self.pixel_size
    }

    /// 距离场外扩半径（像素）。
    pub fn spread(&self) -> u32 {
        self.spread
    }

    /// 图集尺寸 `(width, height)`。
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// 打包后的 RGBA8 图集像素。
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// 已生成的字形数量。
    pub fn glyph_count(&self) -> usize {
        self.glyphs.len()
    }

    /// 查询单个字形。
    pub fn glyph(&self, ch: char) -> Option<&SdfGlyph> {
        self.glyphs.get(&ch)
    }

    /// Shelf 装箱重排所有字形并写回图集像素。
    fn repack(&mut self) -> Result<(), TextError> {
        let mut order: Vec<char> = self.glyphs.keys().copied().collect();
        // 按字形高度降序、宽度降序、字符升序排布，保证相同输入产生相同图集布局。
        order.sort_by(|a, b| {
            let ga = &self.glyphs[a];
            let gb = &self.glyphs[b];
            gb.size[1]
                .cmp(&ga.size[1])
                .then_with(|| gb.size[0].cmp(&ga.size[0]))
                .then_with(|| a.cmp(b))
        });
        let max_glyph_w = self.glyphs.values().map(|g| g.size[0]).max().unwrap_or(0);
        let max_width = max_glyph_w
            .max(64)
            .next_power_of_two()
            .min(2048)
            .max(self.spread * 2 + 8);
        let mut x = 0u32;
        let mut y = 0u32;
        let mut row_h = 0u32;
        let mut used_w = 0u32;
        for ch in &order {
            let [w, h] = self.glyphs[ch].size;
            let place_w = w.max(1);
            let place_h = h.max(1);
            if x > 0 && x + place_w > max_width {
                x = 0;
                y += row_h;
                row_h = 0;
            }
            if place_w > max_width || y + place_h > 4096 {
                return Err(TextError::AtlasOverflow);
            }
            self.glyphs.get_mut(ch).expect("排序自图集键").region = [x, y, w, h];
            x += place_w;
            used_w = used_w.max(x);
            row_h = row_h.max(place_h);
        }
        self.width = used_w.max(1);
        self.height = (y + row_h).max(1);
        self.pixels = vec![0u8; (self.width * self.height) as usize * 4];
        for ch in &order {
            let glyph = &self.glyphs[ch];
            if glyph.msdf.is_empty() {
                continue;
            }
            let [rx, ry, rw, rh] = glyph.region;
            for row in 0..rh {
                let src = (row * rw) as usize * 4;
                let dst = (((ry + row) * self.width + rx) as usize) * 4;
                self.pixels[dst..dst + rw as usize * 4]
                    .copy_from_slice(&glyph.msdf[src..src + rw as usize * 4]);
            }
        }
        Ok(())
    }
}

/// 重建缓存条目：指定量化字号与颜色的字形像素及精灵图集区域。
#[derive(Clone, Debug)]
struct RasterEntry {
    key: RasterKey,
    region: AtlasRegion,
    size: [u32; 2],
    pixels: Vec<u8>,
    scale: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct RasterKey {
    ch: char,
    size_q: u16,
    tint: [u8; 4],
}

/// 一段可独立指定字号、颜色与对齐的文本，供 [`SdfText::paint_spans`] 一次合批提交。
#[derive(Clone, Debug)]
pub struct TextSpan {
    /// 文本内容。
    pub text: String,
    /// 文本块左上角 x（像素）。
    pub x: f32,
    /// 文本块左上角 y（像素）。
    pub y: f32,
    /// 字号（像素/em）。
    pub size: f32,
    /// 直通 sRGB 颜色与透明度。
    pub color: [u8; 4],
    /// 对齐方式。
    pub align: TextAlign,
    /// 最大行宽（用于自动换行与对齐）。
    pub max_width: Option<f32>,
    /// 额外字距（em）。
    pub letter_spacing: f32,
}

impl TextSpan {
    /// 构造一段默认左对齐、无换行的文本。
    pub fn new(text: impl Into<String>, x: f32, y: f32, size: f32, color: [u8; 4]) -> Self {
        Self {
            text: text.into(),
            x,
            y,
            size,
            color,
            align: TextAlign::Left,
            max_width: None,
            letter_spacing: 0.0,
        }
    }

    /// 设置对齐方式。
    pub fn align(mut self, align: TextAlign, max_width: Option<f32>) -> Self {
        self.align = align;
        self.max_width = max_width;
        self
    }

    /// 设置额外字距（em）。
    pub fn letter_spacing(mut self, spacing: f32) -> Self {
        self.letter_spacing = spacing;
        self
    }
}

/// 任意缩放文本渲染器：把 MSDF 字形按目标字号/颜色重建为精灵并批渲染。
///
/// 适用于游戏内大字号标题、伤害数字、计分板等；量化到 0.25px 字号步长，
/// 连续缩放时缓存命中率高，不逐帧重新光栅化字体。
#[derive(Debug)]
pub struct SdfText {
    atlas: SdfAtlas,
    cache: Vec<RasterEntry>,
    atlas_pixels: Vec<u8>,
    atlas_width: u32,
    atlas_height: u32,
    sprite_atlas: Option<Atlas>,
    cache_hits: usize,
    cache_misses: usize,
}

impl SdfText {
    /// 基于 MSDF 图集创建渲染器。
    pub fn new(atlas: SdfAtlas) -> Self {
        Self {
            atlas,
            cache: Vec::new(),
            atlas_pixels: Vec::new(),
            atlas_width: 1,
            atlas_height: 1,
            sprite_atlas: None,
            cache_hits: 0,
            cache_misses: 0,
        }
    }

    /// 底层 MSDF 图集。
    pub fn atlas(&self) -> &SdfAtlas {
        &self.atlas
    }

    /// 缓存命中与未命中次数（用于性能 HUD）。
    pub fn cache_stats(&self) -> (usize, usize) {
        (self.cache_hits, self.cache_misses)
    }

    /// 当前重建精灵图集尺寸。
    pub fn sprite_atlas_size(&self) -> (u32, u32) {
        (self.atlas_width, self.atlas_height)
    }

    /// 确保指定字符在目标字号与颜色下已重建，返回其精灵区域与屏幕缩放比。
    fn ensure_glyph(
        &mut self,
        ch: char,
        size_px: f32,
        tint: [u8; 4],
    ) -> Option<(AtlasRegion, f32)> {
        let size_q = (size_px * 4.0).round().max(1.0) as u16;
        let key = RasterKey { ch, size_q, tint };
        if let Some(entry) = self.cache.iter().find(|e| e.key == key) {
            self.cache_hits += 1;
            return Some((entry.region, entry.scale));
        }
        self.cache_misses += 1;
        let glyph = self.atlas.glyph(ch)?;
        if glyph.msdf.is_empty() {
            return None;
        }
        let size = f32::from(size_q) / 4.0;
        let scale = size / glyph.source_pixel_size;
        let target_size = [
            ((glyph.size[0] as f32 * scale).round().max(1.0)) as u32,
            ((glyph.size[1] as f32 * scale).round().max(1.0)) as u32,
        ];
        let pixels = reconstruct_glyph_rgba(
            &glyph.msdf,
            glyph.size,
            target_size,
            glyph.spread,
            scale,
            tint,
        );
        let entry = RasterEntry {
            key,
            region: AtlasRegion::default(),
            size: target_size,
            pixels,
            scale,
        };
        self.cache.push(entry);
        self.repack_render_atlas().ok()?;
        let last = self.cache.last().expect("刚插入缓存条目");
        Some((last.region, last.scale))
    }

    /// 重排重建字形到精灵图集；容量足够时原地覆盖，不足时扩大并重用缓存像素。
    fn repack_render_atlas(&mut self) -> Result<(), TextError> {
        let mut order: Vec<usize> = (0..self.cache.len()).collect();
        order.sort_by(|&a, &b| {
            self.cache[b]
                .size
                .iter()
                .zip(self.cache[a].size.iter())
                .fold(std::cmp::Ordering::Equal, |ord, (x, y)| {
                    ord.then_with(|| x.cmp(y))
                })
                .then_with(|| a.cmp(&b))
        });
        let max_w = self.cache.iter().map(|e| e.size[0]).max().unwrap_or(1);
        let max_width = max_w.max(64).next_power_of_two().min(2048);
        let mut x = 0u32;
        let mut y = 0u32;
        let mut row_h = 0u32;
        let mut used_w = 0u32;
        let mut regions = vec![AtlasRegion::default(); self.cache.len()];
        for idx in order {
            let [w, h] = self.cache[idx].size;
            if x > 0 && x + w > max_width {
                x = 0;
                y += row_h;
                row_h = 0;
            }
            if w > max_width || y + h > 4096 {
                return Err(TextError::AtlasOverflow);
            }
            regions[idx] = AtlasRegion {
                x,
                y,
                width: w,
                height: h,
            };
            x += w;
            used_w = used_w.max(x);
            row_h = row_h.max(h);
        }
        let new_w = used_w.max(1);
        let new_h = (y + row_h).max(1);
        if new_w > self.atlas_width || new_h > self.atlas_height || self.cache.len() == 1 {
            self.atlas_width = new_w;
            self.atlas_height = new_h;
            self.atlas_pixels = vec![0u8; (new_w * new_h) as usize * 4];
        }
        for (entry, region) in self.cache.iter_mut().zip(regions) {
            entry.region = region;
            for row in 0..region.height {
                let src = (row * region.width) as usize * 4;
                let dst = (((region.y + row) * self.atlas_width + region.x) as usize) * 4;
                self.atlas_pixels[dst..dst + region.width as usize * 4]
                    .copy_from_slice(&entry.pixels[src..src + region.width as usize * 4]);
            }
        }
        self.sprite_atlas = None;
        Ok(())
    }

    /// 取得最新重建精灵图集（按需构造 `sprite::Atlas`）。
    fn current_atlas(&mut self) -> Option<&Atlas> {
        if self.sprite_atlas.is_none() {
            let mut atlas = Atlas::from_rgba(
                self.atlas_width,
                self.atlas_height,
                self.atlas_pixels.clone(),
            )
            .ok()?;
            for (i, entry) in self.cache.iter().enumerate() {
                atlas = atlas.with_region(format!("g{i}"), entry.region).ok()?;
            }
            self.sprite_atlas = Some(atlas);
        }
        self.sprite_atlas.as_ref()
    }

    /// 按排版生成字形精灵列表。
    ///
    /// `x, y` 为文本块左上角，`size` 为字号（像素/em），`color` 为直通 sRGB 颜色与透明度。
    pub fn sprites(
        &mut self,
        text: &str,
        x: f32,
        y: f32,
        size: f32,
        color: [u8; 4],
        align: TextAlign,
        max_width: Option<f32>,
        letter_spacing: f32,
    ) -> Vec<Sprite> {
        let font = self.atlas.font().clone();
        let metrics = font.metrics();
        let layout = layout_text(
            &font,
            text,
            size,
            letter_spacing,
            metrics.line_height.abs().max(1.0),
            max_width,
            align,
        );
        let baseline_offset = -metrics.ascender * size;
        let mut sprites = Vec::with_capacity(layout.glyphs.len());
        for placed in &layout.glyphs {
            let Some((region, scale)) = self.ensure_glyph(placed.ch, size, color) else {
                continue;
            };
            let Some(glyph) = self.atlas.glyph(placed.ch) else {
                continue;
            };
            let left = x + placed.x + glyph.offset[0] * size - glyph.spread * scale;
            let top =
                y + baseline_offset + placed.y + glyph.offset[1] * size - glyph.spread * scale;
            sprites.push(
                Sprite::new(region)
                    .position(left, top)
                    .size(region.width as f32, region.height as f32)
                    .z(placed.y),
            );
        }
        sprites
    }

    /// 把单段文本经核心 `paint_atlas_sprites` GPU 实例化管线绘制到元素 bounds 内。
    ///
    /// 返回实际提交的精灵数；图集溢出或 bounds 非法时返回 `SpriteError`。
    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &mut self,
        window: &mut Window,
        bounds: Bounds<Pixels>,
        text: &str,
        x: f32,
        y: f32,
        size: f32,
        color: [u8; 4],
        align: TextAlign,
        max_width: Option<f32>,
        camera: Camera2D,
        clip: Option<ClipRect>,
    ) -> Result<usize, SpriteError> {
        let span = TextSpan::new(text, x, y, size, color).align(align, max_width);
        self.paint_spans(window, bounds, &[span], camera, clip)
    }

    /// 一次合批绘制多段不同字号/颜色的文本，共享同一重建精灵图集与一次 GPU 提交。
    pub fn paint_spans(
        &mut self,
        window: &mut Window,
        bounds: Bounds<Pixels>,
        spans: &[TextSpan],
        camera: Camera2D,
        clip: Option<ClipRect>,
    ) -> Result<usize, SpriteError> {
        let mut all = Vec::new();
        for span in spans {
            all.extend(self.sprites(
                &span.text,
                span.x,
                span.y,
                span.size,
                span.color,
                span.align,
                span.max_width,
                span.letter_spacing,
            ));
        }
        let atlas = self.current_atlas().ok_or(SpriteError::InvalidSize)?;
        let mut batch = SpriteBatch::new(
            bounds.size.width.as_f32().max(1.0) as u32,
            bounds.size.height.as_f32().max(1.0) as u32,
        );
        batch.extend(all);
        paint_batch(window, bounds, atlas, &batch, camera, clip, None)
    }

    /// 无窗口 CPU 光栅化单段文本，返回预乘 Alpha 的 RGBA8 帧缓冲（用于单测与离线预览）。
    #[allow(clippy::too_many_arguments)]
    pub fn render_rgba(
        &mut self,
        width: u32,
        height: u32,
        text: &str,
        x: f32,
        y: f32,
        size: f32,
        color: [u8; 4],
        align: TextAlign,
        max_width: Option<f32>,
        background: [u8; 4],
    ) -> Result<Vec<u8>, SpriteError> {
        let span = TextSpan::new(text, x, y, size, color).align(align, max_width);
        self.render_rgba_spans(width, height, &[span], background)
    }

    /// 无窗口 CPU 合批光栅化多段文本，返回预乘 Alpha 的 RGBA8 帧缓冲。
    pub fn render_rgba_spans(
        &mut self,
        width: u32,
        height: u32,
        spans: &[TextSpan],
        background: [u8; 4],
    ) -> Result<Vec<u8>, SpriteError> {
        let mut all = Vec::new();
        for span in spans {
            all.extend(self.sprites(
                &span.text,
                span.x,
                span.y,
                span.size,
                span.color,
                span.align,
                span.max_width,
                span.letter_spacing,
            ));
        }
        let atlas = self.current_atlas().ok_or(SpriteError::InvalidSize)?;
        let mut batch = SpriteBatch::new(width, height);
        batch.extend(all);
        Ok(batch
            .render_rgba(atlas, Camera2D::default(), None, background)?
            .0)
    }
}

/// 把 `[u8; 4]` 颜色转成核心 `Hsla`（用于 HUD/背景色）。
pub fn tint_to_hsla(color: [u8; 4]) -> Hsla {
    let a = color[3] as f32 / 255.0;
    let r = color[0] as f32 / 255.0;
    let g = color[1] as f32 / 255.0;
    let b = color[2] as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let h = if delta < 1e-5 {
        0.0
    } else if max == r {
        ((g - b) / delta).rem_euclid(6.0)
    } else if max == g {
        (b - r) / delta + 2.0
    } else {
        (r - g) / delta + 4.0
    } * 60.0;
    let l = (max + min) * 0.5;
    let s = if delta < 1e-5 {
        0.0
    } else {
        delta / (1.0 - (2.0 * l - 1.0).abs())
    };
    hsla(h / 360.0, s, l, a)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FONT: &[u8] =
        include_bytes!("../../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf");

    fn atlas() -> SdfAtlas {
        let font = Rc::new(SdfFont::from_bytes(FONT, 0).unwrap());
        SdfAtlas::new(font, 48, 4, "ABCO12 -!").unwrap()
    }

    #[test]
    fn atlas_builds_msdf_glyphs_and_packs_regions() {
        let atlas = atlas();
        assert!(atlas.glyph_count() >= 8);
        assert!(atlas.size().0 > 0 && atlas.size().1 > 0);
        assert_eq!(
            atlas.pixels().len(),
            (atlas.size().0 * atlas.size().1) as usize * 4
        );
        let a = atlas.glyph('A').expect("A 字形");
        assert_eq!(a.size[0] > 0 && a.size[1] > 0, true);
        assert_eq!(a.msdf.len(), (a.size[0] * a.size[1]) as usize * 4);
        assert!(a.advance > 0.4);
        let [rx, ry, rw, rh] = a.region;
        assert!(rx + rw <= atlas.size().0 && ry + rh <= atlas.size().1);
        assert!(atlas.pixels()[((ry * atlas.size().0 + rx) as usize) * 4..].len() > 0);
    }

    #[test]
    fn atlas_extend_adds_new_chars() {
        let mut atlas = atlas();
        assert_eq!(atlas.extend("AB").unwrap(), 0);
        assert_eq!(atlas.extend("XYZ").unwrap(), 3);
        assert!(atlas.glyph('X').is_some());
        assert!(atlas.glyph('Z').is_some());
    }

    #[test]
    fn layout_wraps_and_aligns() {
        let font = SdfFont::from_bytes(FONT, 0).unwrap();
        let left = layout_text(&font, "AB CD", 20.0, 0.0, 1.2, None, TextAlign::Left);
        assert_eq!(left.line_count, 1);
        assert_eq!(left.glyphs.len(), 4);
        assert!(left.glyphs[1].x > left.glyphs[0].x);
        assert_eq!(left.glyphs[0].y, 0.0);

        let wrapped = layout_text(&font, "AB CD", 20.0, 0.0, 1.2, Some(28.0), TextAlign::Right);
        assert_eq!(wrapped.line_count, 2);
        assert!(wrapped.glyphs.iter().any(|g| g.y > 0.0));
        assert!(wrapped.width >= 28.0);

        let centered = layout_text(&font, "AB", 20.0, 0.0, 1.2, Some(100.0), TextAlign::Center);
        let right = layout_text(&font, "AB", 20.0, 0.0, 1.2, Some(100.0), TextAlign::Right);
        assert!(centered.glyphs[0].x > left.glyphs[0].x);
        assert!(centered.glyphs[0].x < right.glyphs[0].x);
    }

    #[test]
    fn text_render_is_deterministic_and_scales() {
        let mut small = SdfText::new(atlas());
        let mut big = SdfText::new(atlas());
        let white = [255, 255, 255, 255];
        let a = small
            .render_rgba(
                160,
                80,
                "AB",
                10.0,
                10.0,
                24.0,
                white,
                TextAlign::Left,
                None,
                [0; 4],
            )
            .unwrap();
        let a2 = SdfText::new(atlas())
            .render_rgba(
                160,
                80,
                "AB",
                10.0,
                10.0,
                24.0,
                white,
                TextAlign::Left,
                None,
                [0; 4],
            )
            .unwrap();
        assert_eq!(a, a2, "相同输入逐字节可复现");

        let b = big
            .render_rgba(
                320,
                160,
                "AB",
                10.0,
                10.0,
                72.0,
                white,
                TextAlign::Left,
                None,
                [0; 4],
            )
            .unwrap();
        let count = |buf: &[u8]| buf.chunks_exact(4).filter(|p| p[3] > 128).count();
        assert!(
            count(&b) > count(&a) * 4,
            "放大 3 倍后实心覆盖面积应显著增长"
        );
        assert!(
            small
                .sprites("AB", 0.0, 0.0, 24.0, white, TextAlign::Left, None, 0.0)
                .len()
                >= 2
        );
    }

    #[test]
    fn color_tint_applies_to_reconstructed_glyphs() {
        let mut text = SdfText::new(atlas());
        let red = text
            .render_rgba(
                120,
                80,
                "A",
                10.0,
                10.0,
                40.0,
                [255, 0, 0, 255],
                TextAlign::Left,
                None,
                [0; 4],
            )
            .unwrap();
        let blue = text
            .render_rgba(
                120,
                80,
                "A",
                10.0,
                10.0,
                40.0,
                [0, 0, 255, 255],
                TextAlign::Left,
                None,
                [0; 4],
            )
            .unwrap();
        let red_px = red
            .chunks_exact(4)
            .find(|p| p[3] > 240)
            .expect("红色实心像素");
        let blue_px = blue
            .chunks_exact(4)
            .find(|p| p[3] > 240)
            .expect("蓝色实心像素");
        assert!(red_px[0] > 230 && red_px[0] > red_px[2] + 200);
        assert!(blue_px[2] > 230 && blue_px[2] > blue_px[0] + 200);
    }

    #[test]
    fn cache_reuses_glyphs_across_frames() {
        let mut text = SdfText::new(atlas());
        for _ in 0..3 {
            let _ = text.sprites(
                "AB",
                0.0,
                0.0,
                32.0,
                [255, 255, 255, 255],
                TextAlign::Left,
                None,
                0.0,
            );
        }
        let (hits, misses) = text.cache_stats();
        assert_eq!(misses, 2);
        assert_eq!(hits, 4);
    }
}
