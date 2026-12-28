//! TUI 平台的文本系统。
//!
//! 默认加载系统等宽 TTF（Windows Consolas / Linux DejaVu Sans Mono / macOS Menlo），
//! 用 ab_glyph 做真正的轮廓栅格化——物理像素模式下字形平滑，不再是 5×7 点阵块。
//! 字体不可用时回退到内置 5×7 ASCII 点阵，保证任何环境都能跑。
//!
//! 关键：Scene 里的字形始终是位图，光栅化器只做 alpha 混合，不需要字符语义。

use ab_glyph::{Font, FontArc, PxScale, ScaleFont, point};
use rgpui::{
    Bounds, DevicePixels, FontId, FontMetrics, GlyphId, LineLayout, PlatformTextSystem, Point,
    RenderGlyphParams, TextRenderingMode, size,
};
use std::{
    borrow::Cow,
    collections::HashMap,
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicU32, Ordering},
    },
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// 参考字号：给没有 font_size 参数的 trait 方法（advance / typographic_bounds）用。
const REF_PX: f32 = 16.0;

/// 字形样式：从 rgpui 的 Font 描述符派生，用于 Text 模式的 SGR 输出。
///
/// 终端栅格化仍用系统等宽字体（无法真的切换粗体/斜体字形），但样式位
/// 通过 `FontRun` 传播到字形反查链，字符层可以输出 SGR 1/3 让终端自己
/// 用粗体/斜体字形渲染——这是终端能力范围内的忠实表达。
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct GlyphStyle {
    pub(crate) bold: bool,
    pub(crate) italic: bool,
}

/// 5×7 ASCII 点阵，仅作 TTF 不可用时的 fallback。
const FONT5X7: &[(char, [u8; 7])] = &[
    (' ', [0x00; 7]),
    ('!', [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04]),
    ('"', [0x0a, 0x0a, 0x00, 0x00, 0x00, 0x00, 0x00]),
    ('#', [0x0a, 0x0a, 0x1f, 0x0a, 0x1f, 0x0a, 0x0a]),
    ('0', [0x0e, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0e]),
    ('1', [0x04, 0x0c, 0x04, 0x04, 0x04, 0x04, 0x0e]),
    ('2', [0x0e, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1f]),
    ('3', [0x1f, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0e]),
    ('4', [0x02, 0x06, 0x0a, 0x12, 0x1f, 0x02, 0x02]),
    ('5', [0x1f, 0x10, 0x1e, 0x01, 0x01, 0x11, 0x0e]),
    ('6', [0x06, 0x08, 0x10, 0x1e, 0x11, 0x11, 0x0e]),
    ('7', [0x1f, 0x11, 0x01, 0x02, 0x04, 0x04, 0x04]),
    ('8', [0x0e, 0x11, 0x11, 0x0e, 0x11, 0x11, 0x0e]),
    ('9', [0x0e, 0x11, 0x11, 0x0f, 0x01, 0x02, 0x0c]),
    ('A', [0x0e, 0x11, 0x11, 0x1f, 0x11, 0x11, 0x11]),
    ('B', [0x1e, 0x11, 0x11, 0x1e, 0x11, 0x11, 0x1e]),
    ('C', [0x0e, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0e]),
    ('D', [0x1e, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1e]),
    ('E', [0x1f, 0x10, 0x10, 0x1e, 0x10, 0x10, 0x1f]),
    ('F', [0x1f, 0x10, 0x10, 0x1e, 0x10, 0x10, 0x10]),
    ('G', [0x0e, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0f]),
    ('H', [0x11, 0x11, 0x11, 0x1f, 0x11, 0x11, 0x11]),
    ('I', [0x0e, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0e]),
    ('J', [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0c]),
    ('K', [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11]),
    ('L', [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1f]),
    ('M', [0x11, 0x1b, 0x15, 0x15, 0x11, 0x11, 0x11]),
    ('N', [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11]),
    ('O', [0x0e, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0e]),
    ('P', [0x1e, 0x11, 0x11, 0x1e, 0x10, 0x10, 0x10]),
    ('Q', [0x0e, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0d]),
    ('R', [0x1e, 0x11, 0x11, 0x1e, 0x14, 0x12, 0x11]),
    ('S', [0x0f, 0x10, 0x10, 0x0e, 0x01, 0x01, 0x1e]),
    ('T', [0x1f, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04]),
    ('U', [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0e]),
    ('V', [0x11, 0x11, 0x11, 0x11, 0x11, 0x0a, 0x04]),
    ('W', [0x11, 0x11, 0x11, 0x15, 0x15, 0x1b, 0x11]),
    ('X', [0x11, 0x11, 0x0a, 0x04, 0x0a, 0x11, 0x11]),
    ('Y', [0x11, 0x11, 0x0a, 0x04, 0x04, 0x04, 0x04]),
    ('Z', [0x1f, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1f]),
    ('a', [0x0e, 0x00, 0x0e, 0x11, 0x11, 0x13, 0x0d]),
    ('b', [0x10, 0x10, 0x1e, 0x11, 0x11, 0x11, 0x1e]),
    ('c', [0x00, 0x0e, 0x11, 0x10, 0x10, 0x11, 0x0e]),
    ('d', [0x01, 0x01, 0x0f, 0x11, 0x11, 0x11, 0x0f]),
    ('e', [0x00, 0x0e, 0x11, 0x1f, 0x10, 0x11, 0x0e]),
    ('f', [0x06, 0x09, 0x08, 0x1e, 0x08, 0x08, 0x08]),
    ('g', [0x0f, 0x11, 0x11, 0x0f, 0x01, 0x01, 0x0e]),
    ('h', [0x10, 0x10, 0x1e, 0x11, 0x11, 0x11, 0x11]),
    ('i', [0x04, 0x00, 0x0c, 0x04, 0x04, 0x04, 0x0e]),
    ('j', [0x02, 0x00, 0x06, 0x02, 0x02, 0x12, 0x0c]),
    ('k', [0x10, 0x10, 0x12, 0x14, 0x18, 0x14, 0x12]),
    ('l', [0x0c, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0e]),
    ('m', [0x00, 0x1a, 0x15, 0x15, 0x15, 0x15, 0x15]),
    ('n', [0x00, 0x1e, 0x11, 0x11, 0x11, 0x11, 0x11]),
    ('o', [0x00, 0x0e, 0x11, 0x11, 0x11, 0x11, 0x0e]),
    ('p', [0x1e, 0x11, 0x11, 0x1e, 0x10, 0x10, 0x10]),
    ('q', [0x0f, 0x11, 0x11, 0x0f, 0x01, 0x01, 0x01]),
    ('r', [0x00, 0x15, 0x1a, 0x10, 0x10, 0x10, 0x10]),
    ('s', [0x00, 0x0f, 0x10, 0x0e, 0x01, 0x11, 0x0e]),
    ('t', [0x08, 0x08, 0x1e, 0x08, 0x08, 0x09, 0x06]),
    ('u', [0x00, 0x11, 0x11, 0x11, 0x11, 0x13, 0x0d]),
    ('v', [0x00, 0x11, 0x11, 0x11, 0x11, 0x0a, 0x04]),
    ('w', [0x00, 0x11, 0x11, 0x15, 0x15, 0x1b, 0x11]),
    ('x', [0x00, 0x11, 0x0a, 0x04, 0x04, 0x0a, 0x11]),
    ('y', [0x11, 0x11, 0x11, 0x0f, 0x01, 0x01, 0x0e]),
    ('z', [0x00, 0x1f, 0x02, 0x04, 0x08, 0x10, 0x1f]),
    (',', [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08]),
    ('.', [0x00, 0x00, 0x00, 0x00, 0x00, 0x0c, 0x0c]),
    ('-', [0x00, 0x00, 0x00, 0x1f, 0x00, 0x00, 0x00]),
    (':', [0x00, 0x0c, 0x0c, 0x00, 0x0c, 0x0c, 0x00]),
    ('?', [0x0e, 0x11, 0x01, 0x02, 0x04, 0x00, 0x04]),
];

pub(crate) struct TuiTextSystem {
    font: Option<FontArc>,
    /// 系统等宽字体缺字时的 CJK 回退字体（如 Windows 微软雅黑 / macOS 苹方 / Linux Noto CJK）。
    /// 像素模式（Sixel/KGP/iTerm2/Ansi）按 TTF 轮廓栅格化，没有它中文会显示成方框。
    fallback_font: Option<FontArc>,
    /// 哪些 GlyphId 实际由 CJK 回退字体栅格化。
    fallback_glyphs: Mutex<HashMap<u32, ()>>,
    /// 逻辑 px → 物理 px 的字体缩放：cell_h / 2（ANSI=1，KGP≈10）。
    /// 应用用 text_xl() 等预设字号时，两种模式的视觉比例保持一致。
    font_scale: f32,
    /// 网格对齐步进（Text/Hybrid 模式）：字符 advance 锁成 cell_w 的整数倍，
    /// 字形物理坐标天然落在字符格上，text_grid 不再需要反推列号。
    /// 像素模式（Kitty/iTerm2/Sixel/ANSI）为 None，保持真实字体 advance。
    grid_cell: Option<usize>,
    /// LCD 亚像素渲染开关（`RGPUI_TUI_SUBPIXEL=1|rgb|bgr`）。默认灰度，保守兼容。
    /// 开启时窗口声明支持 subpixel，Scene 生成 SubpixelSprite，走三通道光栅化。
    subpixel: bool,
    /// 子像素条纹顺序：`false` = RGB，`true` = BGR。部分显示器的物理条纹是 BGR，
    /// 用错顺序会让亚像素渲染反而更模糊。
    subpixel_bgr: bool,
    /// rgpui GlyphId → ab_glyph GlyphId。
    glyph_map: Mutex<HashMap<u32, ab_glyph::GlyphId>>,
    /// rgpui GlyphId → char（所有字形都记录，Hybrid 真字符模式反查用）。
    char_map: Mutex<HashMap<u32, char>>,
    /// rgpui GlyphId → 样式（Text 模式据此输出 SGR 1/3）。
    glyph_styles: Mutex<HashMap<u32, GlyphStyle>>,
    /// (font_id, char, bold, italic) → 稳定 GlyphId。图集以 GlyphId 为键缓存
    /// tile，同一字符每帧换 ID 会让图集和反查表无限膨胀；必须复用同一个 ID。
    /// 样式纳入键：同一字符的粗体/常规必须分到不同 ID，否则 SGR 会串味。
    char_to_glyph: Mutex<HashMap<(usize, char, bool, bool), GlyphId>>,
    /// 应用注册的字体 ID，按描述符稳定分配。
    font_ids: Mutex<HashMap<String, FontId>>,
    /// FontId → 样式。layout_line 按 runs 分段时据此给字形打样式位。
    font_styles: Mutex<HashMap<usize, GlyphStyle>>,
    /// FontId → 选中的注册字体下标；未命中时走系统等宽字体。
    font_faces: Mutex<HashMap<usize, usize>>,
    /// rgpui GlyphId → 实际栅格化用的注册字体下标；缺省为系统字体。
    glyph_fonts: Mutex<HashMap<u32, usize>>,
    /// 渲染参数 → 该字形相对笔位/基线的 raster origin（Scene 精灵 bounds 已叠加它）。
    raster_origins: Mutex<HashMap<RenderGlyphParams, [f32; 2]>>,
    /// 应用注册的字体：字形轮廓、解析出的家族名与粗细/斜体元数据。
    registered_fonts: Mutex<Vec<RegisteredFont>>,
    next_glyph: AtomicU32,
}

struct RegisteredFont {
    font: FontArc,
    family: String,
    weight: f32,
    italic: bool,
}

impl TuiTextSystem {
    pub(crate) fn new(font_scale: f32, grid_cell: Option<usize>) -> Self {
        let font = load_font();
        let fallback_font = load_fallback_font();
        // 显式 `0` / `false` / `off` / 空串视为关闭；`1` / `rgb` / `bgr` 等开启。
        let setting = std::env::var("RGPUI_TUI_SUBPIXEL").unwrap_or_default();
        let subpixel = !matches!(
            setting.trim().to_ascii_lowercase().as_str(),
            "" | "0" | "false" | "off"
        );
        let subpixel_bgr = matches!(setting.trim().to_ascii_lowercase().as_str(), "bgr" | "bgrx");
        if std::env::var_os("RGPUI_TUI_DEBUG").is_some() {
            eprintln!(
                "[rgpui-tui] font source = {}, subpixel = {}",
                if font.is_some() {
                    "system TTF"
                } else {
                    "5x7 bitmap fallback"
                },
                if subpixel {
                    if subpixel_bgr { "bgr" } else { "rgb" }
                } else {
                    "off"
                }
            );
        }
        Self {
            font,
            fallback_font,
            fallback_glyphs: Mutex::new(HashMap::new()),
            font_scale: font_scale.max(1.0),
            grid_cell,
            subpixel,
            subpixel_bgr,
            glyph_map: Mutex::new(HashMap::new()),
            char_map: Mutex::new(HashMap::new()),
            glyph_styles: Mutex::new(HashMap::new()),
            char_to_glyph: Mutex::new(HashMap::new()),
            font_ids: Mutex::new(HashMap::new()),
            font_styles: Mutex::new(HashMap::new()),
            font_faces: Mutex::new(HashMap::new()),
            glyph_fonts: Mutex::new(HashMap::new()),
            raster_origins: Mutex::new(HashMap::new()),
            registered_fonts: Mutex::new(Vec::new()),
            next_glyph: AtomicU32::new(1),
        }
    }

    /// 窗口侧查询：是否应声明支持 LCD 亚像素渲染。
    pub(crate) fn subpixel_enabled(&self) -> bool {
        let has_registered = self
            .registered_fonts
            .lock()
            .map(|fonts| !fonts.is_empty())
            .unwrap_or(false);
        self.subpixel && (self.font.is_some() || has_registered)
    }

    fn selected_font_index(&self, font_id: FontId) -> Option<usize> {
        self.font_faces
            .lock()
            .ok()
            .and_then(|faces| faces.get(&font_id.0).copied())
    }

    /// 字形实际使用的字体：注册字体优先，缺失时回落到系统等宽字体。
    fn glyph_font(&self, glyph_id: GlyphId) -> Option<FontArc> {
        let registered = self
            .glyph_fonts
            .lock()
            .ok()
            .and_then(|fonts| fonts.get(&glyph_id.0).copied());
        if let Some(index) = registered
            && let Some(font) = self
                .registered_fonts
                .lock()
                .ok()
                .and_then(|fonts| fonts.get(index).map(|font| font.font.clone()))
        {
            return Some(font);
        }
        if self
            .fallback_glyphs
            .lock()
            .ok()
            .is_some_and(|glyphs| glyphs.contains_key(&glyph_id.0))
        {
            return self.fallback_font.clone();
        }
        self.font.clone()
    }

    fn ab_glyph_id(&self, id: GlyphId) -> Option<ab_glyph::GlyphId> {
        self.glyph_map.lock().ok()?.get(&id.0).copied()
    }

    /// Hybrid 反查：GlyphId → 原始字符。
    pub(crate) fn char_for_glyph(&self, id: GlyphId) -> Option<char> {
        self.char_map.lock().ok()?.get(&id.0).copied()
    }

    /// 按字体 ID 查样式；未注册的字体（如 layout_line 默认 FontId(1)）返回默认样式。
    fn style_for_font(&self, font_id: FontId) -> GlyphStyle {
        self.font_styles
            .lock()
            .ok()
            .and_then(|map| map.get(&font_id.0).copied())
            .unwrap_or_default()
    }

    /// Text 模式反查：GlyphId → 样式（粗体/斜体）。
    pub(crate) fn style_for_glyph(&self, id: GlyphId) -> GlyphStyle {
        self.glyph_styles
            .lock()
            .ok()
            .and_then(|map| map.get(&id.0).copied())
            .unwrap_or_default()
    }

    /// 字形精灵 bounds 相对基线笔位的偏移（由 rasterize_glyph 记录的 px bounds 原点）。
    pub(crate) fn raster_origin_for(&self, params: &RenderGlyphParams) -> [f32; 2] {
        self.raster_origins
            .lock()
            .ok()
            .and_then(|map| map.get(params).copied())
            .unwrap_or([0.0, 0.0])
    }

    /// 按参数选择栅格化路径：TTF 灰度 / TTF LCD 三通道 / 5×7 点阵 fallback。
    /// fallback 无 subpixel 能力，即便 params 要求也返回单通道 alpha。
    fn raster_for(&self, params: &RenderGlyphParams) -> (rgpui::Size<DevicePixels>, Vec<u8>) {
        if let Some(font) = self.glyph_font(params.glyph_id)
            && let Some(ab_id) = self.ab_glyph_id(params.glyph_id)
        {
            if params.subpixel_rendering {
                Self::raster_ttf_subpixel(
                    &font,
                    ab_id,
                    params.font_size.as_f32(),
                    params.subpixel_variant,
                    self.subpixel_bgr,
                )
            } else {
                Self::raster_ttf(&font, ab_id, params.font_size.as_f32())
            }
        } else {
            self.raster_bitmap(params)
        }
    }

    /// 终端字符宽度：宽字符占 2 格，combining mark 占 0 格。
    pub(crate) fn char_cells(ch: char) -> usize {
        UnicodeWidthChar::width(ch).unwrap_or(0)
    }

    /// 以 Unicode 字素簇为单位计算终端宽度，覆盖组合字符、旗标和 ZWJ emoji。
    pub(crate) fn text_cells(text: &str) -> usize {
        UnicodeWidthStr::width(text)
    }

    /// 字形 advance。网格对齐模式下锁成 `cell_w × char_cells`，与字体无关；
    /// 像素模式仍用真实 TTF advance（保持 KGP 下的自然字距）。
    fn advance_at(&self, id: GlyphId, px: f32) -> f32 {
        if let Some(cell_w) = self.grid_cell {
            let cells = self
                .char_map
                .lock()
                .ok()
                .and_then(|map| map.get(&id.0).copied())
                .map(Self::char_cells)
                .unwrap_or(1);
            return cell_w as f32 * cells as f32;
        }
        let Some(font) = self.glyph_font(id) else {
            return 6.0 * px / 7.0;
        };
        let Some(ab_id) = self.ab_glyph_id(id) else {
            return 6.0 * px / 7.0;
        };
        font.as_scaled(PxScale::from(px)).h_advance(ab_id)
    }

    /// 用 ab_glyph 栅格化 TTF 字形，返回 (尺寸, 单通道 alpha)。
    fn raster_ttf(
        font: &FontArc,
        ab_id: ab_glyph::GlyphId,
        font_size: f32,
    ) -> (rgpui::Size<DevicePixels>, Vec<u8>) {
        let glyph = ab_id.with_scale_and_position(PxScale::from(font_size), point(0.0, 0.0));
        let Some(outlined) = font.outline_glyph(glyph) else {
            return (size(DevicePixels(0), DevicePixels(0)), Vec::new());
        };
        let bounds = outlined.px_bounds();
        let w = bounds.width().ceil().max(0.0) as usize;
        let h = bounds.height().ceil().max(0.0) as usize;
        let mut alpha = vec![0u8; w * h];
        outlined.draw(|x, y, coverage| {
            let (x, y) = (x as usize, y as usize);
            if x < w && y < h {
                alpha[y * w + x] = (coverage.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        });
        (size(DevicePixels(w as i32), DevicePixels(h as i32)), alpha)
    }

    /// LCD 亚像素栅格化：水平 3 倍超采样，每 3 列合并为一个像素的 R/G/B coverage。
    ///
    /// ab_glyph 只输出灰度 coverage，没有内置 subpixel 采样。这里把水平缩放设为
    /// 3 倍（垂直不变），字形原点按 `subpixel_variant.x / SUBPIXEL_VARIANTS_X` 偏移
    /// 一个像素的分数——与 wgpu/windows 后端对 variant 的处理一致。栅格化得到的
    /// 3W×H 灰度图，每 3 列按 R/G/B（或 B/G/R）重排成 W×H×3，交给 SubpixelSprite
    /// 分通道混合。`bgr` 适配物理条纹为 BGR 的显示器。
    fn raster_ttf_subpixel(
        font: &FontArc,
        ab_id: ab_glyph::GlyphId,
        font_size: f32,
        variant: rgpui::Point<u8>,
        bgr: bool,
    ) -> (rgpui::Size<DevicePixels>, Vec<u8>) {
        // 先按常规尺寸取边界，决定输出像素宽高。
        let normal = ab_id.with_scale_and_position(PxScale::from(font_size), point(0.0, 0.0));
        let Some(normal_outlined) = font.outline_glyph(normal) else {
            return (size(DevicePixels(0), DevicePixels(0)), Vec::new());
        };
        let nb = normal_outlined.px_bounds();
        let w = nb.width().ceil().max(0.0) as usize;
        let h = nb.height().ceil().max(0.0) as usize;
        if w == 0 || h == 0 {
            return (size(DevicePixels(0), DevicePixels(0)), Vec::new());
        }

        let offset_x = variant.x as f32 / rgpui::SUBPIXEL_VARIANTS_X as f32;
        let offset_y = variant.y as f32 / rgpui::SUBPIXEL_VARIANTS_Y as f32;
        let scale = PxScale {
            x: font_size * 3.0,
            y: font_size,
        };
        let glyph = ab_id.with_scale_and_position(scale, point(offset_x, offset_y));
        let Some(outlined) = font.outline_glyph(glyph) else {
            return (
                size(DevicePixels(w as i32), DevicePixels(h as i32)),
                vec![0; w * h * 3],
            );
        };

        // 3 倍水平分辨率：超采样网格宽 3*w，覆盖常规尺寸的边界。
        let sw = w * 3;
        let mut samples = vec![0u8; sw * h];
        outlined.draw(|x, y, coverage| {
            let (x, y) = (x as usize, y as usize);
            if x < sw && y < h {
                samples[y * sw + x] = (coverage.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        });
        let mut rgb = vec![0u8; w * h * 3];
        for y in 0..h {
            for x in 0..w {
                let dst = (y * w + x) * 3;
                let src = y * sw + x * 3;
                // 超采样网格按 R/G/B 顺序排列；BGR 显示器交换首尾通道。
                let (first, second, third) = (samples[src], samples[src + 1], samples[src + 2]);
                if bgr {
                    rgb[dst] = third;
                    rgb[dst + 1] = second;
                    rgb[dst + 2] = first;
                } else {
                    rgb[dst] = first;
                    rgb[dst + 1] = second;
                    rgb[dst + 2] = third;
                }
            }
        }
        (size(DevicePixels(w as i32), DevicePixels(h as i32)), rgb)
    }

    /// 5×7 点阵 fallback。
    fn raster_bitmap(&self, params: &RenderGlyphParams) -> (rgpui::Size<DevicePixels>, Vec<u8>) {
        let scale = (params.font_size.as_f32() / 7.0).max(1.0).round() as usize;
        let w = 5 * scale;
        let h = 7 * scale;
        let mut alpha = vec![0u8; w * h];
        let ch = self
            .char_map
            .lock()
            .ok()
            .and_then(|map| map.get(&params.glyph_id.0).copied());
        let pattern = ch.and_then(|c| FONT5X7.iter().find(|(k, _)| *k == c).map(|(_, p)| *p));
        if let Some(pattern) = pattern {
            for (row, bits) in pattern.iter().enumerate() {
                for col in 0..5 {
                    if bits & (1 << (4 - col)) != 0 {
                        for dy in 0..scale {
                            for dx in 0..scale {
                                alpha[(row * scale + dy) * w + col * scale + dx] = 255;
                            }
                        }
                    }
                }
            }
        }
        (size(DevicePixels(w as i32), DevicePixels(h as i32)), alpha)
    }
}

fn system_font_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Ok(path) = std::env::var("RGPUI_TUI_FONT") {
        paths.push(PathBuf::from(path));
    }
    #[cfg(target_os = "windows")]
    {
        paths.push(PathBuf::from(r"C:\Windows\Fonts\consola.ttf"));
        paths.push(PathBuf::from(r"C:\Windows\Fonts\segoeui.ttf"));
    }
    #[cfg(target_os = "linux")]
    {
        paths.push(PathBuf::from(
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        ));
        paths.push(PathBuf::from(
            "/usr/share/fonts/truetype/liberation2/LiberationMono-Regular.ttf",
        ));
    }
    #[cfg(target_os = "macos")]
    {
        paths.push(PathBuf::from("/System/Library/Fonts/Menlo.ttc"));
        paths.push(PathBuf::from(
            "/System/Library/Fonts/Supplemental/Andale Mono.ttf",
        ));
    }
    paths
}

/// 按平台常见路径找系统等宽字体。
fn load_font() -> Option<FontArc> {
    for path in system_font_paths() {
        if let Ok(bytes) = std::fs::read(&path)
            && let Ok(font) = FontArc::try_from_vec(bytes)
        {
            return Some(font);
        }
    }
    None
}

/// 系统等宽字体缺字时的 CJK 回退字体路径。
fn cjk_font_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Ok(path) = std::env::var("RGPUI_TUI_CJK_FONT") {
        paths.push(PathBuf::from(path));
    }
    #[cfg(target_os = "windows")]
    {
        paths.push(PathBuf::from(r"C:\Windows\Fonts\msyh.ttc"));
        paths.push(PathBuf::from(r"C:\Windows\Fonts\simhei.ttf"));
        paths.push(PathBuf::from(r"C:\Windows\Fonts\Deng.ttf"));
        paths.push(PathBuf::from(r"C:\Windows\Fonts\simsun.ttc"));
        paths.push(PathBuf::from(r"C:\Windows\Fonts\NotoSansSC-VF.ttf"));
    }
    #[cfg(target_os = "macos")]
    {
        paths.push(PathBuf::from("/System/Library/Fonts/PingFang.ttc"));
        paths.push(PathBuf::from("/System/Library/Fonts/STHeiti Light.ttc"));
        paths.push(PathBuf::from("/System/Library/Fonts/Hiragino Sans GB.ttc"));
    }
    #[cfg(target_os = "linux")]
    {
        paths.push(PathBuf::from(
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        ));
        paths.push(PathBuf::from(
            "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
        ));
        paths.push(PathBuf::from("/usr/share/fonts/truetype/arphic/uming.ttc"));
    }
    paths
}

/// 加载 CJK 回退字体（TTC 集合取 index 0，即微软雅黑/苹方/Noto Sans CJK 常规体）。
fn load_fallback_font() -> Option<FontArc> {
    for path in cjk_font_paths() {
        if let Ok(bytes) = std::fs::read(&path)
            && let Ok(font) = FontArc::try_from_vec(bytes)
            && font.glyph_id('中') != ab_glyph::GlyphId(0)
        {
            return Some(font);
        }
    }
    None
}

fn font_family_from_face(face: &ttf_parser::Face<'_>) -> Option<String> {
    let mut candidates = Vec::new();
    for name in face.names() {
        if name.name_id != 16 && name.name_id != 1 {
            continue;
        }
        let Some(value) = name.to_string() else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        let english =
            name.platform_id == ttf_parser::PlatformId::Windows && name.language_id == 0x0409;
        candidates.push((
            if name.name_id == 16 { 0u8 } else { 1u8 },
            !english,
            value.to_string(),
        ));
    }
    candidates.sort_by_key(|(id_priority, not_english, _)| (*id_priority, *not_english));
    candidates.into_iter().next().map(|(_, _, name)| name)
}

fn select_registered_font(fonts: &[RegisteredFont], descriptor: &rgpui::Font) -> Option<usize> {
    let requested_family = descriptor.family.as_ref();
    let requested_weight = descriptor.weight.0;
    let requested_italic = !matches!(descriptor.style, rgpui::FontStyle::Normal);
    let mut best: Option<(usize, u8, f32)> = None;
    for (index, font) in fonts.iter().enumerate() {
        let alias = format!("TuiRegistered{index}");
        let family_matches = font.family.eq_ignore_ascii_case(requested_family)
            || alias.eq_ignore_ascii_case(requested_family);
        if !family_matches {
            continue;
        }
        let italic_mismatch = u8::from(font.italic != requested_italic);
        let weight_distance = (font.weight - requested_weight).abs();
        let better = match best {
            None => true,
            Some((_, best_italic, best_weight)) => {
                italic_mismatch < best_italic
                    || (italic_mismatch == best_italic
                        && weight_distance.total_cmp(&best_weight).is_lt())
            }
        };
        if better {
            best = Some((index, italic_mismatch, weight_distance));
        }
    }
    best.map(|(index, _, _)| index)
}

impl PlatformTextSystem for TuiTextSystem {
    fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> rgpui::Result<()> {
        let mut registered = self
            .registered_fonts
            .lock()
            .map_err(|_| anyhow::anyhow!("字体注册表锁失效"))?;
        for bytes in fonts {
            let bytes = bytes.into_owned();
            let parsed = ttf_parser::Face::parse(&bytes, 0).ok();
            let family = parsed
                .as_ref()
                .and_then(font_family_from_face)
                .unwrap_or_else(|| format!("TuiRegistered{}", registered.len()));
            let weight = parsed
                .as_ref()
                .map_or(400.0, |face| f32::from(face.weight().to_number()));
            let italic = parsed.as_ref().is_some_and(|face| face.is_italic());
            if let Ok(font) = FontArc::try_from_vec(bytes) {
                registered.push(RegisteredFont {
                    font,
                    family,
                    weight,
                    italic,
                });
            }
        }
        Ok(())
    }

    fn all_font_names(&self) -> Vec<String> {
        let mut names = vec![
            if self.font.is_some() {
                "TuiSystemMono"
            } else {
                "TuiBitmap5x7"
            }
            .into(),
        ];
        if let Ok(fonts) = self.registered_fonts.lock() {
            for font in fonts.iter() {
                if !names.contains(&font.family) {
                    names.push(font.family.clone());
                }
            }
        }
        names
    }

    fn font_id(&self, descriptor: &rgpui::Font) -> rgpui::Result<FontId> {
        let key = format!("{:?}", descriptor);
        let mut ids = self
            .font_ids
            .lock()
            .map_err(|_| anyhow::anyhow!("字体 ID 表锁失效"))?;
        if let Some(id) = ids.get(&key) {
            return Ok(*id);
        }
        // FontId(1) 专供 layout_line 在无 runs 时回退的隐式默认常规字体；
        // 注册字体从 2 起分配，否则应用注册的第一个粗体字体拿到 1 会与
        // 默认常规撞 ID，样式位串味（glyph_for_char 的 key 会把它当常规）。
        let id = FontId(ids.len() + 2);
        ids.insert(key, id);
        // 从 Font 描述符派生样式位：SEMIBOLD(600) 及以上算粗体，
        // Italic/Oblique 都算斜体。字符层可输出 SGR 让终端表达样式。
        let style = GlyphStyle {
            bold: descriptor.weight.0 >= 600.0,
            italic: !matches!(descriptor.style, rgpui::FontStyle::Normal),
        };
        if let Ok(mut styles) = self.font_styles.lock() {
            styles.insert(id.0, style);
        }
        if let Some(index) = self
            .registered_fonts
            .lock()
            .ok()
            .and_then(|fonts| select_registered_font(&fonts, descriptor))
            && let Ok(mut faces) = self.font_faces.lock()
        {
            faces.insert(id.0, index);
        }
        Ok(id)
    }

    fn font_metrics(&self, _font_id: FontId) -> FontMetrics {
        FontMetrics {
            units_per_em: 1000,
            ascent: 800.0,
            descent: -200.0,
            line_gap: 0.0,
            underline_position: -150.0,
            underline_thickness: 50.0,
            cap_height: 700.0,
            x_height: 550.0,
            bounding_box: Bounds {
                origin: Point::default(),
                size: size(600.0, 800.0),
            },
        }
    }

    fn typographic_bounds(
        &self,
        _font_id: FontId,
        glyph_id: GlyphId,
    ) -> rgpui::Result<Bounds<f32>> {
        let advance = self.advance_at(glyph_id, REF_PX);
        Ok(Bounds {
            origin: Point::default(),
            size: size(advance, REF_PX),
        })
    }

    fn advance(&self, _font_id: FontId, glyph_id: GlyphId) -> rgpui::Result<rgpui::Size<f32>> {
        Ok(size(self.advance_at(glyph_id, REF_PX), 0.0))
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        let style = self.style_for_font(font_id);
        let key = (font_id.0, ch, style.bold, style.italic);
        let mut cache = self.char_to_glyph.lock().ok()?;
        if let Some(id) = cache.get(&key) {
            return Some(*id);
        }
        let id = self.next_glyph.fetch_add(1, Ordering::Relaxed);
        let selected = self.selected_font_index(font_id);
        let registered_font = selected.and_then(|index| {
            self.registered_fonts
                .lock()
                .ok()
                .and_then(|fonts| fonts.get(index).map(|font| font.font.clone()))
        });
        let mut glyph_font_index = None;
        let mut ab_glyph = None;
        let mut use_fallback = false;
        if let Some(font) = registered_font {
            let glyph = font.glyph_id(ch);
            if glyph != ab_glyph::GlyphId(0) {
                ab_glyph = Some(glyph);
                glyph_font_index = selected;
            } else if let Some(system) = self.font.as_ref() {
                let system_glyph = system.glyph_id(ch);
                if system_glyph != ab_glyph::GlyphId(0) {
                    ab_glyph = Some(system_glyph);
                } else if let Some(cjk) = self.fallback_font.as_ref() {
                    let cjk_glyph = cjk.glyph_id(ch);
                    if cjk_glyph != ab_glyph::GlyphId(0) {
                        ab_glyph = Some(cjk_glyph);
                        use_fallback = true;
                    }
                }
            } else {
                ab_glyph = Some(glyph);
            }
        } else if let Some(system) = self.font.as_ref() {
            let system_glyph = system.glyph_id(ch);
            if system_glyph != ab_glyph::GlyphId(0) {
                ab_glyph = Some(system_glyph);
            } else if let Some(cjk) = self.fallback_font.as_ref() {
                let cjk_glyph = cjk.glyph_id(ch);
                if cjk_glyph != ab_glyph::GlyphId(0) {
                    ab_glyph = Some(cjk_glyph);
                    use_fallback = true;
                }
            }
        } else if let Some(cjk) = self.fallback_font.as_ref() {
            let cjk_glyph = cjk.glyph_id(ch);
            if cjk_glyph != ab_glyph::GlyphId(0) {
                ab_glyph = Some(cjk_glyph);
                use_fallback = true;
            }
        }
        if let Some(ab_id) = ab_glyph
            && let Ok(mut map) = self.glyph_map.lock()
        {
            map.insert(id, ab_id);
        }
        if use_fallback && let Ok(mut map) = self.fallback_glyphs.lock() {
            map.insert(id, ());
        }
        if let Some(index) = glyph_font_index
            && let Ok(mut map) = self.glyph_fonts.lock()
        {
            map.insert(id, index);
        }
        // 无论 TTF 还是点阵，都记录 char 供 Hybrid 反查。
        if let Ok(mut map) = self.char_map.lock() {
            map.insert(id, ch);
        }
        if let Ok(mut map) = self.glyph_styles.lock() {
            map.insert(id, style);
        }
        cache.insert(key, GlyphId(id));
        Some(GlyphId(id))
    }

    fn glyph_raster_bounds(
        &self,
        params: &RenderGlyphParams,
    ) -> rgpui::Result<Bounds<DevicePixels>> {
        // ab_glyph 的像素边界原点可能为负（'g' / 'j' 的下伸部）。位图本身从
        // px_bounds.min 开始，必须把原点一起回传，否则 Scene 会按基线定位位图，
        // 负 bearing 的字形被裁掉半截。fallback 点阵没有 bearing，保持原点 0。
        if let Some(font) = self.glyph_font(params.glyph_id)
            && let Some(ab_id) = self.ab_glyph_id(params.glyph_id)
        {
            let glyph = ab_id
                .with_scale_and_position(PxScale::from(params.font_size.as_f32()), point(0.0, 0.0));
            if let Some(outlined) = font.outline_glyph(glyph) {
                let px = outlined.px_bounds();
                let w = px.width().ceil().max(0.0) as i32;
                let h = px.height().ceil().max(0.0) as i32;
                if w > 0 && h > 0 {
                    return Ok(Bounds {
                        origin: Point::new(
                            DevicePixels(px.min.x as i32),
                            DevicePixels(px.min.y as i32),
                        ),
                        size: size(DevicePixels(w), DevicePixels(h)),
                    });
                }
            }
        }
        let (bitmap_size, _) = self.raster_for(params);
        Ok(Bounds {
            origin: Point::default(),
            size: bitmap_size,
        })
    }

    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        raster_bounds: Bounds<DevicePixels>,
    ) -> rgpui::Result<(rgpui::Size<DevicePixels>, Vec<u8>)> {
        if let Ok(mut map) = self.raster_origins.lock() {
            map.insert(
                params.clone(),
                [
                    raster_bounds.origin.x.0 as f32,
                    raster_bounds.origin.y.0 as f32,
                ],
            );
        }
        Ok(self.raster_for(params))
    }

    fn layout_line(
        &self,
        text: &str,
        font_size: rgpui::Pixels,
        runs: &[rgpui::FontRun],
    ) -> LineLayout {
        // 应用给的是逻辑 px，这里放大到物理 px；LineLayout 回传的 font_size
        // 也是放大后的值，于是 rasterize_glyph 收到的是物理字号，TTF 按真实
        // 分辨率栅格化，字形平滑且与应用布局的比例一致。
        let physical_px = font_size.as_f32() * self.font_scale;
        let mut glyphs = Vec::new();
        let mut x = 0.0f32;
        let mut byte_index = 0usize;

        // FontRun.len 是 UTF-8 字节数，runs 按顺序覆盖整行。按字节范围
        // 给每个字素找 font_id：不同 Font（粗体/斜体/字号）在 font_id() 里
        // 已分配不同 ID，样式位由 glyph_for_char 记录到 glyph_styles。
        // runs 为空时（直接调用 layout_line 的场景）回退到默认 FontId(1)。
        let mut run_cursor = 0usize;
        let mut run_end = runs.first().map_or(0, |r| r.len);
        let mut run_font = runs.first().map_or(FontId(1), |r| r.font_id);

        for grapheme in text.graphemes(true) {
            let grapheme_end = byte_index + grapheme.len();
            while grapheme_end > run_end && run_cursor + 1 < runs.len() {
                run_cursor += 1;
                run_end += runs[run_cursor].len;
                run_font = runs[run_cursor].font_id;
            }
            let mut grapheme_advance = None;
            for ch in grapheme.chars() {
                if let Some(id) = self.glyph_for_char(run_font, ch) {
                    glyphs.push(rgpui::ShapedGlyph {
                        id,
                        position: Point {
                            x: rgpui::px(x),
                            y: rgpui::px(0.0),
                        },
                        index: byte_index,
                        is_emoji: false,
                    });
                    grapheme_advance.get_or_insert_with(|| self.advance_at(id, physical_px));
                }
            }
            if let Some(cell_w) = self.grid_cell {
                x += cell_w as f32 * Self::text_cells(grapheme) as f32;
            } else if let Some(advance) = grapheme_advance {
                x += advance;
            }
            byte_index = grapheme_end;
        }
        let physical_size = rgpui::px(physical_px);
        LineLayout {
            font_size: physical_size,
            width: rgpui::px(x),
            ascent: rgpui::px(physical_px * 0.8),
            descent: rgpui::px(physical_px * 0.2),
            runs: vec![rgpui::ShapedRun {
                font_id: runs.first().map_or(FontId(1), |r| r.font_id),
                font_size: physical_size,
                glyphs,
            }],
            len: text.len(),
        }
    }

    fn recommended_rendering_mode(
        &self,
        _font_id: FontId,
        _font_size: rgpui::Pixels,
    ) -> TextRenderingMode {
        if self.subpixel_enabled() {
            TextRenderingMode::Subpixel
        } else {
            TextRenderingMode::Grayscale
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subpixel_rasterizer_produces_three_channels_per_pixel() {
        let Some(font) = load_font() else {
            // 没有系统 TTF 的环境跳过：fallback 点阵不支持 subpixel。
            return;
        };
        let ab_id = font.glyph_id('H');
        let (size, rgb) =
            TuiTextSystem::raster_ttf_subpixel(&font, ab_id, 20.0, Point::new(0, 0), false);
        let w = size.width.0 as usize;
        let h = size.height.0 as usize;
        assert!(w > 0 && h > 0, "字形应有非零尺寸");
        assert_eq!(rgb.len(), w * h * 3, "每像素应有 R/G/B 三个覆盖率");

        // 同字形的不同 subpixel variant 应产生不同采样（否则 variant 无意义）。
        let (_, shifted) =
            TuiTextSystem::raster_ttf_subpixel(&font, ab_id, 20.0, Point::new(2, 0), false);
        assert_eq!(shifted.len(), rgb.len());
        assert_ne!(shifted, rgb, "1/2 像素偏移应改变子像素覆盖率");
    }

    #[test]
    fn grid_mode_snaps_advance_and_glyph_positions_to_cell_width() {
        let ts = TuiTextSystem::new(1.0, Some(10));
        let a = ts.glyph_for_char(FontId(1), 'A').unwrap();
        assert_eq!(ts.advance_at(a, 20.0), 10.0, "ASCII 应占一格");

        let layout = ts.layout_line("A中B", rgpui::px(20.0), &[]);
        let positions: Vec<f32> = layout.runs[0]
            .glyphs
            .iter()
            .map(|g| g.position.x.as_f32())
            .collect();
        assert_eq!(positions, vec![0.0, 10.0, 30.0], "CJK 应占两格");
        assert_eq!(layout.width.as_f32(), 40.0, "总宽度应为 4 格");
    }

    #[test]
    fn grid_mode_keeps_each_grapheme_at_one_grid_origin() {
        let ts = TuiTextSystem::new(1.0, Some(10));
        let layout = ts.layout_line("e\u{301}👩‍💻中", rgpui::px(20.0), &[]);
        let positions: Vec<f32> = layout.runs[0]
            .glyphs
            .iter()
            .map(|g| g.position.x.as_f32())
            .collect();
        assert_eq!(positions, vec![0.0, 0.0, 10.0, 10.0, 10.0, 30.0]);
        assert_eq!(layout.width.as_f32(), 50.0);
    }

    #[test]
    fn glyph_ids_are_stable_per_font_and_character() {
        let ts = TuiTextSystem::new(1.0, None);
        let a = ts.glyph_for_char(FontId(1), 'A').unwrap();
        for _ in 0..100 {
            assert_eq!(ts.glyph_for_char(FontId(1), 'A'), Some(a));
        }
        assert_ne!(ts.glyph_for_char(FontId(2), 'A'), Some(a));
        assert_ne!(ts.glyph_for_char(FontId(1), 'B'), Some(a));
        assert_eq!(ts.char_for_glyph(a), Some('A'));
    }

    #[test]
    fn font_style_is_recorded_and_reverse_looked_up_per_glyph() {
        use rgpui::{FontStyle, FontWeight, PlatformTextSystem as _};

        let ts = TuiTextSystem::new(1.0, None);
        let mut font = rgpui::font("TestMono");
        font.weight = FontWeight::BOLD;
        font.style = FontStyle::Italic;
        let bold_italic = ts.font_id(&font).unwrap();

        let plain = ts.glyph_for_char(FontId(1), 'A').unwrap();
        let styled = ts.glyph_for_char(bold_italic, 'A').unwrap();
        assert_ne!(plain, styled, "粗斜体与常规的同字符必须分到不同 GlyphId");

        assert_eq!(ts.style_for_glyph(plain), GlyphStyle::default());
        let style = ts.style_for_glyph(styled);
        assert!(style.bold && style.italic, "样式位应随字形反查回来");
        // 重复获取仍稳定，图集不会因样式位膨胀。
        assert_eq!(ts.glyph_for_char(bold_italic, 'A'), Some(styled));
    }

    #[test]
    fn layout_line_uses_run_font_ids_by_byte_range() {
        use rgpui::{FontWeight, PlatformTextSystem as _};

        let ts = TuiTextSystem::new(1.0, Some(10));
        let mut bold = rgpui::font("TestMono");
        bold.weight = FontWeight::BOLD;
        let bold_id = ts.font_id(&bold).unwrap();

        // "AB" 常规 + "C" 粗体：前两字节走 FontId(1)，第三字节走 bold_id。
        let runs = [
            rgpui::FontRun {
                len: 2,
                font_id: FontId(1),
                font_size: rgpui::px(16.0),
            },
            rgpui::FontRun {
                len: 1,
                font_id: bold_id,
                font_size: rgpui::px(16.0),
            },
        ];
        let layout = ts.layout_line("ABC", rgpui::px(16.0), &runs);
        let glyphs = &layout.runs[0].glyphs;
        assert_eq!(glyphs.len(), 3);
        let a = ts.glyph_for_char(FontId(1), 'A').unwrap();
        let c_bold = ts.glyph_for_char(bold_id, 'C').unwrap();
        assert_eq!(glyphs[0].id, a);
        assert_eq!(glyphs[2].id, c_bold, "第三段字形应使用粗体 run 的 font_id");
        assert!(ts.style_for_glyph(glyphs[2].id).bold);
        assert!(!ts.style_for_glyph(glyphs[0].id).bold);
    }

    #[test]
    fn registered_fonts_select_by_family_and_rasterize_outlines() {
        use rgpui::PlatformTextSystem as _;

        let Some((family, bytes)) = system_font_paths().into_iter().find_map(|path| {
            let bytes = std::fs::read(&path).ok()?;
            let face = ttf_parser::Face::parse(&bytes, 0).ok()?;
            let family = font_family_from_face(&face)?;
            FontArc::try_from_vec(bytes.clone()).ok()?;
            Some((family, bytes))
        }) else {
            return;
        };

        let mut ts = TuiTextSystem::new(1.0, None);
        ts.font = None;
        ts.add_fonts(vec![Cow::Owned(bytes)]).unwrap();
        assert!(ts.all_font_names().contains(&family));

        let regular = ts.font_id(&rgpui::font(family.clone())).unwrap();
        assert_ne!(regular, FontId(1));
        assert_eq!(ts.selected_font_index(regular), Some(0));
        let glyph = ts.glyph_for_char(regular, 'H').unwrap();
        let params = RenderGlyphParams {
            font_id: regular,
            glyph_id: glyph,
            font_size: rgpui::px(20.0),
            subpixel_variant: Point::new(0, 0),
            scale_factor: 1.0,
            is_emoji: false,
            subpixel_rendering: false,
            dilation: 0,
        };
        let bounds = Bounds {
            origin: Point::default(),
            size: size(DevicePixels(0), DevicePixels(0)),
        };
        let (glyph_size, alpha) = ts.rasterize_glyph(&params, bounds).unwrap();
        let bitmap = ts.raster_bitmap(&params);
        assert!(
            (glyph_size, alpha) != bitmap,
            "注册字体应按 TTF 轮廓栅格化，而不是 5×7 点阵"
        );
        assert!(ts.glyph_font(glyph).is_some());
        assert!(ts.advance_at(glyph, 20.0) > 0.0);

        // 粗体/斜体描述符仍能匹配同一家族（没有专用 face 时退而求其次）。
        let mut bold = rgpui::font(family);
        bold.weight = rgpui::FontWeight::BOLD;
        bold.style = rgpui::FontStyle::Italic;
        let bold_id = ts.font_id(&bold).unwrap();
        assert_ne!(bold_id, regular);
        assert_eq!(ts.selected_font_index(bold_id), Some(0));

        let unknown = ts.font_id(&rgpui::font("NoSuchFontFamily")).unwrap();
        assert_eq!(ts.selected_font_index(unknown), None);
    }

    #[test]
    fn pixel_mode_keeps_real_font_advance() {
        let ts = TuiTextSystem::new(1.0, None);
        let a = ts.glyph_for_char(FontId(1), 'A').unwrap();
        let advance = ts.advance_at(a, 16.0);
        assert!(advance > 0.0 && advance < 16.0, "像素模式应使用真实字距");
    }

    #[test]
    fn cjk_fallback_rasterizes_chinese_glyphs() {
        let ts = TuiTextSystem::new(1.0, None);
        let Some(cjk) = ts.fallback_font.as_ref() else {
            return;
        };
        assert_ne!(cjk.glyph_id('中'), ab_glyph::GlyphId(0));
        let glyph = ts.glyph_for_char(FontId(1), '中').unwrap();
        assert!(ts.fallback_glyphs.lock().unwrap().contains_key(&glyph.0));
        let font = ts.glyph_font(glyph).expect("CJK fallback font");
        assert_ne!(font.glyph_id('中'), ab_glyph::GlyphId(0));
        let params = RenderGlyphParams {
            font_id: FontId(1),
            glyph_id: glyph,
            font_size: rgpui::px(20.0),
            subpixel_variant: Point::new(0, 0),
            scale_factor: 1.0,
            is_emoji: false,
            subpixel_rendering: false,
            dilation: 0,
        };
        let bounds = Bounds {
            origin: Point::default(),
            size: size(DevicePixels(0), DevicePixels(0)),
        };
        let (size, alpha) = ts.rasterize_glyph(&params, bounds).unwrap();
        assert!(size.width.0 > 0 && size.height.0 > 0);
        assert!(alpha.iter().any(|&a| a > 0), "中文应栅格化出笔画");
    }

    #[test]
    fn char_cells_follows_terminal_wcwidth() {
        assert_eq!(TuiTextSystem::char_cells('A'), 1);
        assert_eq!(TuiTextSystem::char_cells('中'), 2);
        assert_eq!(TuiTextSystem::char_cells('😀'), 2);
        assert_eq!(TuiTextSystem::char_cells('\u{0301}'), 0);
        assert_eq!(TuiTextSystem::text_cells("e\u{301}"), 1);
        assert_eq!(TuiTextSystem::text_cells("🇨🇳"), 2);
        assert_eq!(TuiTextSystem::text_cells("👩‍💻"), 2);
    }

    #[test]
    fn subpixel_bgr_swaps_first_and_third_channels() {
        let Some(font) = load_font() else {
            return;
        };
        let ab_id = font.glyph_id('H');
        let (_, rgb) =
            TuiTextSystem::raster_ttf_subpixel(&font, ab_id, 20.0, Point::new(1, 0), false);
        let (_, bgr) =
            TuiTextSystem::raster_ttf_subpixel(&font, ab_id, 20.0, Point::new(1, 0), true);
        assert_eq!(rgb.len(), bgr.len());
        assert_ne!(rgb, bgr, "BGR 排列应与 RGB 不同");
        assert!(
            rgb.as_chunks::<3>()
                .0
                .iter()
                .zip(bgr.as_chunks::<3>().0)
                .all(|(a, b)| a[0] == b[2] && a[1] == b[1] && a[2] == b[0]),
            "BGR 仅交换首尾通道，中间通道不变"
        );
    }
}
