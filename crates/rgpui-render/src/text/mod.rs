//! 游戏内 SDF / 伪 MSDF 字形图集与缩放文本渲染。
//!
//! 与核心文本系统的边界：普通 UI 正文、复杂排版与 IME 继续走 `rgpui` 的 `TextSystem`；
//! 本模块面向游戏内需要频繁大幅缩放、旋转、染色与批渲染的标题/伤害数字/计分板等文本，
//! 以 `ttf-parser` 解析字形轮廓并生成多通道距离场图集，同一份字形可按任意字号重建锐利边缘，
//! 输出 `Sprite` 列表复用 `sprite::paint_batch` 的 GPU 实例化管线。

/// SDF 字形图集、文本排版与按字号重建的精灵渲染器。
pub mod atlas;
/// 字体轮廓解析（TTF / CFF → em 屏幕坐标命令流）。
pub mod outline;
/// 扫描线光栅化、精确欧氏距离变换与 SDF / 伪 MSDF 生成重建。
pub mod sdf;
/// TrueType 字体子集化（按字符集裁剪 `glyf` 轮廓，输出最小 TTF）。
pub mod subset;

pub use atlas::{
    PlacedGlyph, SdfAtlas, SdfGlyph, SdfText, TextAlign, TextLayout, TextSpan, layout_text,
    tint_to_hsla,
};
pub use outline::{FontMetrics, GlyphOutline, OutlineCmd, SdfFont, TextError};
pub use sdf::{
    AA_WIDTH, DEFAULT_SPREAD, DEFAULT_SUPERSAMPLE, edt_squared, flatten_outline,
    msdf_from_contours, rasterize_coverage, reconstruct_glyph_rgba, sample_msdf, sdf_from_contours,
    sdf_from_coverage,
};
pub use subset::{FontSubsetOptions, SubsetError, SubsetReport, subset_font};
