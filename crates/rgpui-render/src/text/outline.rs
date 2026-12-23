//! 字体轮廓解析：把 TTF / CFF 字形转换为以 em 为单位的屏幕坐标命令流。
//!
//! 单位约定：以 `units_per_em` 归一化到 1.0 em，x 向右为正、y 向下为正（与字体原生向上 y 相反），
//! 原点位于基线。所有命令仅依赖字形轮廓本身，与具体字号无关，因此同一份字形可复用到任意缩放。

use std::collections::HashMap;
use std::sync::Mutex;

use ttf_parser::{Face, OutlineBuilder};

/// 字形轮廓命令（坐标单位：em，屏幕方向）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OutlineCmd {
    /// 开始一条新子轮廓。
    MoveTo([f32; 2]),
    /// 直线到终点。
    LineTo([f32; 2]),
    /// 二次贝塞尔：控制点、终点。
    QuadTo([f32; 2], [f32; 2]),
    /// 三次贝塞尔：第一控制点、第二控制点、终点。
    CurveTo([f32; 2], [f32; 2], [f32; 2]),
    /// 闭合当前子轮廓。
    Close,
}

/// 单个字形的轮廓与水平度量。
#[derive(Clone, Debug, PartialEq)]
pub struct GlyphOutline {
    /// 字体内部的字形编号。
    pub glyph_id: u16,
    /// 水平前进宽度（em）。
    pub advance: f32,
    /// 轮廓命令序列（按字体绘制顺序）。
    pub commands: Vec<OutlineCmd>,
    /// 轮廓包围盒 `[min_x, min_y, max_x, max_y]`（em，屏幕方向）；空字形为全 0。
    pub bounds: [f32; 4],
}

impl GlyphOutline {
    /// 该字形是否包含可见轮廓。
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    /// 以 `pixel_size` 像素/em 输出等价 SVG path 的 `d` 属性字符串。
    ///
    /// 适用于少量大字号标题直接走核心矢量路径绘制，无需 SDF 图集。
    pub fn to_svg_path(&self, pixel_size: f32) -> String {
        let mut out = String::new();
        let fmt = |p: [f32; 2]| (p[0] * pixel_size, p[1] * pixel_size);
        let mut closed = true;
        for cmd in &self.commands {
            match *cmd {
                OutlineCmd::MoveTo(p) => {
                    let (x, y) = fmt(p);
                    out.push_str(&format!("M{x:.3} {y:.3}"));
                    closed = false;
                }
                OutlineCmd::LineTo(p) => {
                    let (x, y) = fmt(p);
                    out.push_str(&format!("L{x:.3} {y:.3}"));
                }
                OutlineCmd::QuadTo(c, p) => {
                    let (cx, cy) = fmt(c);
                    let (x, y) = fmt(p);
                    out.push_str(&format!("Q{cx:.3} {cy:.3} {x:.3} {y:.3}"));
                }
                OutlineCmd::CurveTo(c1, c2, p) => {
                    let (x1, y1) = fmt(c1);
                    let (x2, y2) = fmt(c2);
                    let (x, y) = fmt(p);
                    out.push_str(&format!("C{x1:.3} {y1:.3} {x2:.3} {y2:.3} {x:.3} {y:.3}"));
                }
                OutlineCmd::Close => {
                    if !closed {
                        out.push('Z');
                        closed = true;
                    }
                }
            }
        }
        if !closed {
            out.push('Z');
        }
        out
    }
}

/// 字体竖直度量（em 单位，屏幕方向：ascender 为负，descender 为正）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontMetrics {
    /// 字体设计单位，用于把 font units 归一化到 em。
    pub units_per_em: u16,
    /// 基线上方高度（em，负值）。
    pub ascender: f32,
    /// 基线下方深度（em，正值）。
    pub descender: f32,
    /// 行高（em）。
    pub line_height: f32,
}

/// 字体解析或字形生成错误。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextError {
    /// 字体数据无法解析，或指定 face 序号不存在。
    InvalidFont(u32),
    /// 图集尺寸或字号参数非法。
    InvalidConfig(&'static str),
    /// 图集容量不足，无法容纳所需字形。
    AtlasOverflow,
}

impl std::fmt::Display for TextError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidFont(index) => write!(f, "无法解析字体数据或 face 索引 {index}"),
            Self::InvalidConfig(reason) => write!(f, "非法文本渲染配置：{reason}"),
            Self::AtlasOverflow => write!(f, "字形图集容量不足"),
        }
    }
}

impl std::error::Error for TextError {}

/// 从字体字节缓冲解析的字形轮廓源。
///
/// 内部持有字体数据并缓存逐字符轮廓，避免每帧重复解析 TTF 表；
/// 适合放进视图状态长期复用。
pub struct SdfFont {
    data: Vec<u8>,
    index: u32,
    metrics: FontMetrics,
    cache: Mutex<HashMap<char, Option<GlyphOutline>>>,
}

impl std::fmt::Debug for SdfFont {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SdfFont")
            .field("index", &self.index)
            .field("bytes", &self.data.len())
            .field("metrics", &self.metrics)
            .finish()
    }
}

impl SdfFont {
    /// 解析字体字节数据（支持 TrueType `glyf` 与 CFF 轮廓），`index` 为字体集合中的 face 序号。
    pub fn from_bytes(data: &[u8], index: u32) -> Result<Self, TextError> {
        let face = Face::parse(data, index).map_err(|_| TextError::InvalidFont(index))?;
        let upem = face.units_per_em();
        if upem == 0 {
            return Err(TextError::InvalidFont(index));
        }
        let scale = 1.0 / f32::from(upem);
        // ttf-parser 的 ascender 为基线以上正值、descender 为基线以下负值；
        // 统一转成屏幕坐标（y 向下为正）：ascender 为负、descender 为正。
        let metrics = FontMetrics {
            units_per_em: upem,
            ascender: -f32::from(face.ascender()) * scale,
            descender: -f32::from(face.descender()) * scale,
            line_height: f32::from(face.height()) * scale,
        };
        Ok(Self {
            data: data.to_vec(),
            index,
            metrics,
            cache: Mutex::new(HashMap::new()),
        })
    }

    /// 字体的竖直度量。
    pub fn metrics(&self) -> FontMetrics {
        self.metrics
    }

    /// 取字符的字形轮廓（含水平 advance）；字体缺字时返回 `None`。
    pub fn outline(&self, ch: char) -> Option<GlyphOutline> {
        if let Some(cached) = self.cache.lock().ok().and_then(|c| c.get(&ch).cloned()) {
            return cached;
        }
        let face = Face::parse(&self.data, self.index).ok()?;
        let glyph_id = face.glyph_index(ch)?;
        let scale = 1.0 / f32::from(self.metrics.units_per_em);
        let advance = face.glyph_hor_advance(glyph_id).unwrap_or(0) as f32 * scale;
        let mut builder = EmOutlineBuilder::new(scale);
        face.outline_glyph(glyph_id, &mut builder);
        let bounds = builder.bounds();
        let outline = Some(GlyphOutline {
            glyph_id: glyph_id.0,
            advance,
            commands: builder.commands,
            bounds,
        });
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert(ch, outline.clone());
        }
        outline
    }

    /// 按字符取字形 advance（em）；缺字时返回 0。
    pub fn advance(&self, ch: char) -> f32 {
        self.outline(ch).map_or(0.0, |g| g.advance)
    }

    /// 直接输出字符的矢量 SVG path（以 `pixel_size` 为 em 像素尺寸）。
    pub fn glyph_svg_path(&self, ch: char, pixel_size: f32) -> Option<String> {
        let outline = self.outline(ch)?;
        if outline.is_empty() {
            return None;
        }
        Some(outline.to_svg_path(pixel_size))
    }
}

/// 把字体原生轮廓回调收集为 em 屏幕坐标命令流。
struct EmOutlineBuilder {
    scale: f32,
    commands: Vec<OutlineCmd>,
    min: [f32; 2],
    max: [f32; 2],
    started: bool,
}

impl EmOutlineBuilder {
    fn new(scale: f32) -> Self {
        Self {
            scale,
            commands: Vec::new(),
            min: [f32::INFINITY; 2],
            max: [f32::NEG_INFINITY; 2],
            started: false,
        }
    }

    fn include(&mut self, p: [f32; 2]) {
        for axis in 0..2 {
            self.min[axis] = self.min[axis].min(p[axis]);
            self.max[axis] = self.max[axis].max(p[axis]);
        }
        self.started = true;
    }

    fn to_screen(&self, x: f32, y: f32) -> [f32; 2] {
        [x * self.scale, -y * self.scale]
    }

    fn bounds(&self) -> [f32; 4] {
        if self.started {
            [self.min[0], self.min[1], self.max[0], self.max[1]]
        } else {
            [0.0; 4]
        }
    }
}

impl OutlineBuilder for EmOutlineBuilder {
    fn move_to(&mut self, x: f32, y: f32) {
        let p = self.to_screen(x, y);
        self.include(p);
        self.commands.push(OutlineCmd::MoveTo(p));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.to_screen(x, y);
        self.include(p);
        self.commands.push(OutlineCmd::LineTo(p));
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let c = self.to_screen(x1, y1);
        let p = self.to_screen(x, y);
        self.include(c);
        self.include(p);
        self.commands.push(OutlineCmd::QuadTo(c, p));
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let c1 = self.to_screen(x1, y1);
        let c2 = self.to_screen(x2, y2);
        let p = self.to_screen(x, y);
        self.include(c1);
        self.include(c2);
        self.include(p);
        self.commands.push(OutlineCmd::CurveTo(c1, c2, p));
    }

    fn close(&mut self) {
        self.commands.push(OutlineCmd::Close);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FONT: &[u8] =
        include_bytes!("../../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf");

    #[test]
    fn parses_font_metrics_and_outline() {
        let font = SdfFont::from_bytes(FONT, 0).expect("解析字体");
        let metrics = font.metrics();
        assert!(metrics.units_per_em >= 1000);
        assert!(metrics.ascender < 0.0);
        assert!(metrics.descender > 0.0);
        assert!(metrics.line_height > 0.0);

        let a = font.outline('A').expect("A 字形");
        assert!(a.advance > 0.4 && a.advance < 1.0);
        assert!(!a.is_empty());
        assert!(a.bounds[0] < a.bounds[2]);
        assert!(a.bounds[1] < a.bounds[3]);
        let o = font.outline('O').expect("O 字形");
        assert!(
            o.commands
                .iter()
                .any(|c| matches!(c, OutlineCmd::CurveTo(..) | OutlineCmd::QuadTo(..)))
        );
        assert_eq!(font.outline('A'), Some(a));
    }

    #[test]
    fn spaces_have_advance_but_no_contours() {
        let font = SdfFont::from_bytes(FONT, 0).unwrap();
        let space = font.outline(' ').expect("空格字形");
        assert!(space.is_empty());
        assert!(space.advance > 0.1);
        assert_eq!(space.bounds, [0.0; 4]);
    }

    #[test]
    fn svg_path_is_scaled_and_non_empty() {
        let font = SdfFont::from_bytes(FONT, 0).unwrap();
        let path = font.glyph_svg_path('A', 64.0).expect("A path");
        assert!(path.starts_with('M'));
        assert!(path.contains('Z'));
        assert!(path.contains('.'));
    }

    #[test]
    fn invalid_font_reports_error() {
        assert_eq!(
            SdfFont::from_bytes(b"not a font", 0).err(),
            Some(TextError::InvalidFont(0))
        );
        assert_eq!(
            SdfFont::from_bytes(FONT, 9).err(),
            Some(TextError::InvalidFont(9))
        );
    }
}
