//! Hybrid/Text 模式：把 Scene 里的字形位图还原成真实终端字符。
//!
//! 反查链：`sprite.tile.tile_id → GlyphId → char`（atlas + text_system 维护）。
//! 关键价值：终端里输出的是真字符，可选中、可复制、可被 tmux 回滚——
//! 这是纯像素模式（KGP）做不到的。
//!
//! 坐标映射：Text/Hybrid 模式下 TuiTextSystem 的字符 advance 锁定为 cell_w 的整数倍，
//! 字形物理坐标天然落在字符格上，列号直接 `x / cell_w` 精确得出。
//! 像素模式不受影响——KGP 的优势正是突破字符格做自由像素布局。

use crate::{
    atlas::TuiAtlas,
    background::PaintBackground,
    raster::{in_mask, is_identity_transform, quad_sdf, saturate},
    text_system::{GlyphStyle, TuiTextSystem},
};
use rgpui::{Rgba, Scene};

/// 单个字符格：Unicode 字素簇 + 前景色（文字）+ 背景色（Quad 填充）。
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct CellChar {
    ch: char,
    trailing: Option<Box<str>>,
    pub(crate) fg: [u8; 3],
    pub(crate) bg: [u8; 3],
    /// Text 模式的下划线：Scene 的 Underline 图元在字符层用 SGR 4 表达。
    pub(crate) underline: bool,
    /// Text 模式的粗体/斜体：从字形样式反查，字符层用 SGR 1/3 表达。
    pub(crate) bold: bool,
    pub(crate) italic: bool,
    continuation: bool,
}

impl CellChar {
    pub(crate) fn with_background(bg: [u8; 3]) -> Self {
        Self {
            ch: ' ',
            trailing: None,
            fg: bg,
            bg,
            underline: false,
            bold: false,
            italic: false,
            continuation: false,
        }
    }

    /// Text 模式半块像素：上半格用前景色、下半格用背景色。
    fn set_halfblock(&mut self, top: [u8; 3], bottom: [u8; 3]) {
        self.ch = '▀';
        self.trailing = None;
        self.fg = top;
        self.bg = bottom;
        self.underline = false;
        self.bold = false;
        self.italic = false;
        self.continuation = false;
    }

    /// Text 模式 Braille 像素：一格 2×4 子像素，亮点用前景色、底色用背景色。
    fn set_braille(&mut self, fg: [u8; 3], bg: [u8; 3], bits: u8) {
        self.ch = char::from_u32(0x2800 + u32::from(bits)).unwrap_or(' ');
        self.trailing = None;
        self.fg = fg;
        self.bg = bg;
        self.underline = false;
        self.bold = false;
        self.italic = false;
        self.continuation = false;
    }

    #[cfg(test)]
    pub(crate) fn with_text(text: &str, fg: [u8; 3], bg: [u8; 3]) -> Self {
        let mut cell = Self::with_background(bg);
        cell.set_text(text, fg, GlyphStyle::default());
        cell
    }

    #[cfg(test)]
    pub(crate) fn continuation(bg: [u8; 3]) -> Self {
        let mut cell = Self::with_background(bg);
        cell.mark_continuation();
        cell
    }

    fn set_text(&mut self, text: &str, fg: [u8; 3], style: GlyphStyle) {
        let mut chars = text.chars();
        self.ch = chars.next().unwrap_or(' ');
        let trailing: String = chars.collect();
        self.trailing = (!trailing.is_empty()).then(|| trailing.into_boxed_str());
        self.fg = fg;
        self.bold = style.bold;
        self.italic = style.italic;
        self.continuation = false;
    }

    fn mark_continuation(&mut self) {
        self.ch = ' ';
        self.trailing = None;
        self.fg = self.bg;
        self.underline = false;
        self.bold = false;
        self.italic = false;
        self.continuation = true;
    }

    fn clear(&mut self) {
        self.ch = ' ';
        self.trailing = None;
        self.fg = self.bg;
        self.underline = false;
        self.bold = false;
        self.italic = false;
        self.continuation = false;
    }

    pub(crate) fn is_continuation(&self) -> bool {
        self.continuation
    }

    pub(crate) fn width(&self) -> usize {
        if self.continuation {
            return 1;
        }
        if self.trailing.is_some() {
            TuiTextSystem::text_cells(&self.text())
        } else {
            TuiTextSystem::char_cells(self.ch)
        }
        .max(1)
    }

    fn text(&self) -> String {
        let mut text = String::new();
        text.push(self.ch);
        if let Some(trailing) = &self.trailing {
            text.push_str(trailing);
        }
        text
    }

    pub(crate) fn write_text(&self, output: &mut impl std::io::Write) -> std::io::Result<()> {
        write!(output, "{}", self.ch)?;
        if let Some(trailing) = &self.trailing {
            output.write_all(trailing.as_bytes())?;
        }
        Ok(())
    }
}

impl Default for CellChar {
    fn default() -> Self {
        Self::with_background([0, 0, 0])
    }
}

/// 字符帧：cols × rows 的真字符网格。
pub(crate) struct CharGrid {
    pub(crate) cols: usize,
    pub(crate) rows: usize,
    pub(crate) cells: Vec<CellChar>,
}

impl CharGrid {
    fn new(cols: usize, rows: usize, bg: [u8; 3]) -> Self {
        Self {
            cols,
            rows,
            cells: vec![CellChar::with_background(bg); cols * rows],
        }
    }

    fn clear(&mut self, col: usize, row: usize) {
        if col < self.cols && row < self.rows {
            self.cells[row * self.cols + col].clear();
        }
    }

    /// 写入字素簇前，先清掉覆盖范围内旧宽字符遗留的尾格。
    ///
    /// 一个尾格只知道「自己被前面的字符覆盖」，不知道覆盖它的新字符有多宽。
    /// 若新字符比旧字符窄，旧尾格落在范围外就会变成孤儿空格；若新字符覆盖了
    /// 另一个宽字符的首格，那个字符的尾格同样需要清理。ratatui 的
    /// `Buffer::set_stringn` 也在这里显式 reset 后续格子。
    fn clear_covered(&mut self, col: usize, row: usize, width: usize) {
        let end = col.saturating_add(width).min(self.cols);
        for current in col..end {
            let index = row * self.cols + current;
            let (continuation, leading_width) = {
                let cell = &self.cells[index];
                if cell.is_continuation() {
                    (true, 1)
                } else {
                    (false, cell.width())
                }
            };
            if continuation {
                let lead = current.saturating_sub(1);
                if lead < col {
                    self.clear(lead, row);
                }
            } else if leading_width > 1 {
                for tail in (current + 1)..(current + leading_width).min(self.cols) {
                    if tail < col || tail >= end {
                        self.clear(tail, row);
                    }
                }
            }
        }
    }

    fn put_text(&mut self, col: usize, row: usize, text: &str, fg: [u8; 3], style: GlyphStyle) {
        if col >= self.cols || row >= self.rows {
            return;
        }
        let width = TuiTextSystem::text_cells(text);
        if width == 0 {
            return;
        }
        let end = col.saturating_add(width);
        if end > self.cols {
            // 宽字符跨出右边界时宁可裁掉，也不能让终端自动换行破坏网格。
            self.clear_covered(col, row, self.cols - col);
            for current in col..self.cols {
                self.clear(current, row);
            }
            return;
        }

        self.clear_covered(col, row, width);
        let index = row * self.cols + col;
        self.cells[index].set_text(text, fg, style);
        for offset in 1..width {
            self.cells[index + offset].mark_continuation();
        }
        if width == 1
            && self
                .cells
                .get(index + 1)
                .is_some_and(|cell| cell.is_continuation())
        {
            self.clear(col + 1, row);
        }
    }
}

fn to_u8(color: Rgba) -> [u8; 3] {
    fn c(v: f32) -> u8 {
        (v.clamp(0.0, 1.0) * 255.0).round() as u8
    }
    [c(color.r), c(color.g), c(color.b)]
}

fn blend_rgb(src: [u8; 3], dst: [u8; 3], alpha: f32) -> [u8; 3] {
    if alpha >= 1.0 {
        return src;
    }
    let mut out = [0u8; 3];
    for c in 0..3 {
        let value = src[c] as f32 * alpha + dst[c] as f32 * (1.0 - alpha);
        out[c] = value.clamp(0.0, 255.0).round() as u8;
    }
    out
}

fn blend_cell_bg(
    grid: &mut CharGrid,
    cols: usize,
    row: usize,
    col: usize,
    rgb: [u8; 3],
    alpha: f32,
) {
    let cell = &mut grid.cells[row * cols + col];
    let old = cell.bg;
    let blended = blend_rgb(rgb, old, alpha);
    if cell.fg == old {
        cell.fg = blended;
    }
    cell.bg = blended;
}

/// 对平均得到的 RGB 应用灰度、tint 与 alpha。
fn apply_sprite_tint(rgb: [f32; 3], alpha: f32, grayscale: bool, tint: [f32; 4]) -> ([u8; 3], f32) {
    let rgb = if grayscale {
        let gray = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
        [gray, gray, gray]
    } else {
        rgb
    };
    let rgb = [
        (rgb[0] * tint[0]).round().clamp(0.0, 255.0) as u8,
        (rgb[1] * tint[1]).round().clamp(0.0, 255.0) as u8,
        (rgb[2] * tint[2]).round().clamp(0.0, 255.0) as u8,
    ];
    (rgb, (alpha * tint[3]).clamp(0.0, 1.0))
}

/// 对精灵在屏幕矩形 `[left, right) × [top, bottom)` 内覆盖的源像素做面积平均。
///
/// 单点采样会恰好命中 ClearType 子像素边缘，把纯色底上的白字渲染成零散的
/// 紫/橙色噪点；按半格区域平均后，抗锯齿彩边被平滑，笔画轮廓与透明渐变
/// 也更接近原始图像。透明像素不参与 RGB 加权，避免污染不透明区域的颜色。
fn sample_sprite_rect(
    pixels: &[u8],
    w: usize,
    h: usize,
    bounds: &rgpui::Bounds<rgpui::ScaledPixels>,
    rect_left: f32,
    rect_top: f32,
    rect_right: f32,
    rect_bottom: f32,
    grayscale: bool,
    tint: [f32; 4],
) -> ([u8; 3], f32) {
    let left = bounds.origin.x.as_f32();
    let top = bounds.origin.y.as_f32();
    let bw = bounds.size.width.as_f32().max(f32::EPSILON);
    let bh = bounds.size.height.as_f32().max(f32::EPSILON);
    let sx0 = ((rect_left - left) / bw * w as f32)
        .floor()
        .clamp(0.0, w.saturating_sub(1) as f32) as usize;
    let sy0 = ((rect_top - top) / bh * h as f32)
        .floor()
        .clamp(0.0, h.saturating_sub(1) as f32) as usize;
    let sx1 = ((rect_right - left) / bw * w as f32)
        .ceil()
        .clamp(sx0.saturating_add(1) as f32, w as f32) as usize;
    let sy1 = ((rect_bottom - top) / bh * h as f32)
        .ceil()
        .clamp(sy0.saturating_add(1) as f32, h as f32) as usize;
    // 大图/高缩放时均匀跳采，把每半格的开销限制在 8×8 以内；
    // 以区域平均为底色、混入中心区域的轻度反锐化，近似 ratatui-image 的
    // Triangle 重采样锐度，既保留渐变平滑又不把边缘抹平（纯色区域无变化）。
    let span_x = (sx1 - sx0).max(1) as f32;
    let span_y = (sy1 - sy0).max(1) as f32;
    let step_x = (span_x / 8.0).max(1.0);
    let step_y = (span_y / 8.0).max(1.0);
    let mut sum_rgb = [0.0f32; 3];
    let mut sum_alpha = 0.0f32;
    let mut sum_weight = 0.0f32;
    let mut core_rgb = [0.0f32; 3];
    let mut core_alpha = 0.0f32;
    let mut sy_f = sy0 as f32;
    while sy_f < sy1 as f32 {
        let fy = (sy_f + 0.5 - sy0 as f32) / span_y;
        let wy = triangle_weight(fy);
        let sy = (sy_f as usize).min(sy1 - 1);
        let mut sx_f = sx0 as f32;
        while sx_f < sx1 as f32 {
            let fx = (sx_f + 0.5 - sx0 as f32) / span_x;
            let wx = triangle_weight(fx);
            let weight = (0.2 + 0.8 * wx) * (0.2 + 0.8 * wy);
            let sx = (sx_f as usize).min(sx1 - 1);
            let idx = (sy * w + sx) * 4;
            let a = pixels[idx + 3] as f32 / 255.0;
            let is_core = fx > 0.25 && fx < 0.75 && fy > 0.25 && fy < 0.75;
            for ch in 0..3 {
                let c = pixels[idx + ch] as f32 * a;
                sum_rgb[ch] += c * weight;
                if is_core {
                    core_rgb[ch] += c;
                }
            }
            sum_alpha += a * weight;
            sum_weight += weight;
            if is_core {
                core_alpha += a;
            }
            sx_f += step_x;
        }
        sy_f += step_y;
    }
    let rgb = if sum_alpha > 0.0 {
        let avg = [
            sum_rgb[0] / sum_alpha,
            sum_rgb[1] / sum_alpha,
            sum_rgb[2] / sum_alpha,
        ];
        if core_alpha > 0.0 {
            let core = [
                core_rgb[0] / core_alpha,
                core_rgb[1] / core_alpha,
                core_rgb[2] / core_alpha,
            ];
            // 轻度反锐化（0.55），纯色区域 avg == core 不受影响。
            [
                (avg[0] + 0.55 * (core[0] - avg[0])).clamp(0.0, 255.0),
                (avg[1] + 0.55 * (core[1] - avg[1])).clamp(0.0, 255.0),
                (avg[2] + 0.55 * (core[2] - avg[2])).clamp(0.0, 255.0),
            ]
        } else {
            avg
        }
    } else {
        [0.0; 3]
    };
    apply_sprite_tint(
        rgb,
        sum_alpha / sum_weight.max(f32::EPSILON),
        grayscale,
        tint,
    )
}

/// 归一化位置 `t ∈ [0, 1]` 上的三角核权重：中心 1、边缘 0。
fn triangle_weight(t: f32) -> f32 {
    (1.0 - (t * 2.0 - 1.0).abs()).clamp(0.0, 1.0)
}

fn luminance(rgb: [u8; 3]) -> f32 {
    0.2126 * rgb[0] as f32 + 0.7152 * rgb[1] as f32 + 0.0722 * rgb[2] as f32
}

fn average_rgb(samples: &[[u8; 3]]) -> [u8; 3] {
    if samples.is_empty() {
        return [0; 3];
    }
    let mut sum = [0.0f32; 3];
    for rgb in samples {
        for ch in 0..3 {
            sum[ch] += rgb[ch] as f32;
        }
    }
    let n = samples.len() as f32;
    [
        (sum[0] / n).round().clamp(0.0, 255.0) as u8,
        (sum[1] / n).round().clamp(0.0, 255.0) as u8,
        (sum[2] / n).round().clamp(0.0, 255.0) as u8,
    ]
}

/// Text 模式下的位图/SVG 字符近似：默认 `▀` 双色半块（上下各一个真彩色采样点，
/// 与 ratatui-image Halfblocks 一致，照片渐变与色彩最自然）；
/// `RGPUI_TUI_IMAGE_MODE=braille` 可切到 Braille 2×4 点阵（前景亮点 + 背景底色，
/// 适合纯色底的高反差文字或线稿）。
/// 字形在之后绘制，上层文字仍可覆盖图片。
///
/// 仅处理轴对齐精灵（带变换的精灵仍由像素模式表现），并按 `content_mask`、
/// 圆角 SDF、不透明 Quad 遮挡顺序裁剪，避免图片溢出滚动区域或盖住上层面板。
fn paint_halfblock_sprites(
    grid: &mut CharGrid,
    scene: &rgpui::Scene,
    atlas: &TuiAtlas,
    occluders: &[Option<rgpui::DrawOrder>],
    cols: usize,
    rows: usize,
    cell_w: usize,
    cell_h: usize,
    braille: bool,
) {
    let cell_w_f = cell_w.max(1) as f32;
    let cell_h_f = cell_h.max(1) as f32;
    for batch in scene.batches() {
        let rgpui::PrimitiveBatch::PolychromeSprites { range, .. } = batch else {
            continue;
        };
        for sprite in &scene.polychrome_sprites[range] {
            let opacity = sprite.opacity.clamp(0.0, 1.0);
            if opacity <= 0.0 || !is_identity_transform(&sprite.transformation) {
                continue;
            }
            // 带 GlyphId 的多色精灵是 emoji 等字形，由后续字符层输出原字符，
            // 不能当作位图采样成 ▀（否则背景色会污染 emoji 所在格）。
            if atlas.glyph_for_tile(&sprite.tile).is_some() {
                continue;
            }
            let Some(pixels) = atlas.pixels_for(&sprite.tile) else {
                continue;
            };
            let w = sprite.tile.bounds.size.width.0 as usize;
            let h = sprite.tile.bounds.size.height.0 as usize;
            if w == 0 || h == 0 || pixels.len() < w * h * 4 {
                continue;
            }
            let bounds = sprite.bounds;
            let left = bounds.origin.x.as_f32();
            let top = bounds.origin.y.as_f32();
            let bw = bounds.size.width.as_f32();
            let bh = bounds.size.height.as_f32();
            if bw <= 0.0 || bh <= 0.0 {
                continue;
            }
            let mask = visible_mask(&sprite.content_mask).map(|(l, t, r, b)| [l, t, r, b]);
            let mut vis_left = left;
            let mut vis_top = top;
            let mut vis_right = left + bw;
            let mut vis_bottom = top + bh;
            if let Some([ml, mt, mr, mb]) = mask {
                vis_left = vis_left.max(ml);
                vis_top = vis_top.max(mt);
                vis_right = vis_right.min(mr);
                vis_bottom = vis_bottom.min(mb);
                if vis_right <= vis_left || vis_bottom <= vis_top {
                    continue;
                }
            }
            let sample_rect = |x0: f32, y0: f32, x1: f32, y1: f32| {
                sample_sprite_rect(
                    &pixels,
                    w,
                    h,
                    &bounds,
                    x0,
                    y0,
                    x1,
                    y1,
                    sprite.grayscale,
                    sprite.tint,
                )
            };
            let (x0, x1) = cell_range(vis_left, vis_right - vis_left, cell_w, cols);
            let (y0, y1) = cell_range(vis_top, vis_bottom - vis_top, cell_h, rows);
            for row in y0..y1 {
                let cell_top = row as f32 * cell_h_f;
                for col in x0..x1 {
                    if is_occluded(occluders, cols, row, col, sprite.order) {
                        continue;
                    }
                    let cx = col as f32 * cell_w_f + cell_w_f * 0.5;
                    let cy = cell_top + cell_h_f * 0.5;
                    if !in_mask(mask, cx, cy) {
                        continue;
                    }
                    let corner_alpha =
                        saturate(0.5 - quad_sdf([cx, cy], &bounds, &sprite.corner_radii));
                    let alpha = opacity * corner_alpha;
                    if alpha <= 0.0 {
                        continue;
                    }
                    let col_left = col as f32 * cell_w_f;
                    let col_right = col_left + cell_w_f;
                    let cell = &mut grid.cells[row * cols + col];
                    let base = cell.bg;
                    if braille {
                        // Unicode Braille 点序：bit0..2 左列上→下，bit3..5 右列上→下，
                        // bit6 左列第 4 行，bit7 右列第 4 行。
                        const SUBS: [(usize, usize, u8); 8] = [
                            (0, 0, 0x01),
                            (1, 0, 0x08),
                            (0, 1, 0x02),
                            (1, 1, 0x10),
                            (0, 2, 0x04),
                            (1, 2, 0x20),
                            (0, 3, 0x40),
                            (1, 3, 0x80),
                        ];
                        let mut colors = [[0u8; 3]; 8];
                        for (i, &(sub_col, sub_row, _)) in SUBS.iter().enumerate() {
                            let sx0 = col_left + sub_col as f32 * cell_w_f * 0.5;
                            let sy0 = cell_top + sub_row as f32 * cell_h_f * 0.25;
                            let (rgb, a) =
                                sample_rect(sx0, sy0, sx0 + cell_w_f * 0.5, sy0 + cell_h_f * 0.25);
                            colors[i] = blend_rgb(rgb, base, a * alpha);
                        }
                        let lums = colors.map(luminance);
                        let min_l = lums.iter().copied().fold(f32::INFINITY, f32::min);
                        let max_l = lums.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                        // 纯色区域不点亮点阵，避免抗锯齿噪点把大片底色打成花点。
                        if max_l - min_l < 12.0 {
                            let flat = average_rgb(&colors);
                            cell.set_braille(flat, flat, 0);
                        } else {
                            let mid = min_l + (max_l - min_l) * 0.45;
                            let mut bits = 0u8;
                            let mut light = Vec::with_capacity(8);
                            let mut dark = Vec::with_capacity(8);
                            for (i, &(_, _, bit)) in SUBS.iter().enumerate() {
                                if lums[i] >= mid {
                                    bits |= bit;
                                    light.push(colors[i]);
                                } else {
                                    dark.push(colors[i]);
                                }
                            }
                            let fg = average_rgb(&light);
                            let bg = average_rgb(&dark);
                            cell.set_braille(fg, bg, bits);
                        }
                    } else {
                        let half_h = cell_h_f * 0.5;
                        let (top_rgb, top_alpha) =
                            sample_rect(col_left, cell_top, col_right, cell_top + half_h);
                        let (bottom_rgb, bottom_alpha) = sample_rect(
                            col_left,
                            cell_top + half_h,
                            col_right,
                            cell_top + cell_h_f,
                        );
                        let top_alpha = top_alpha * alpha;
                        let bottom_alpha = bottom_alpha * alpha;
                        if top_alpha <= 0.0 && bottom_alpha <= 0.0 {
                            continue;
                        }
                        let fg = blend_rgb(top_rgb, base, top_alpha);
                        let bottom = blend_rgb(bottom_rgb, base, bottom_alpha);
                        cell.set_halfblock(fg, bottom);
                    }
                }
            }
        }
    }
}

/// 把 `[origin, origin + size)` 的像素区间换算成终端格子范围 `[start, end)`。
///
/// 终端一格是不可再分的最小单位：只要 Quad 碰到格子（哪怕只覆盖 1px），
/// 就要把这整格染色。终点必须**向上取整**——原来的向下取整会让高度
/// 小于 `cell_h` 的 Quad（例如 12px 进度条落在 20px 字符格里）被整个跳过，
/// 也会让卡片最后一行文字落在没有背景的格子上变成深字深底。
fn cell_range(origin: f32, size: f32, cell: usize, limit: usize) -> (usize, usize) {
    let cell = cell.max(1);
    let start = (origin.max(0.0) as usize / cell).min(limit);
    let end = ((origin.max(0.0) + size.max(0.0)) as usize)
        .div_ceil(cell)
        .min(limit);
    (start, end.max(start))
}

/// 把矩形两端吸附到最近字符格边界后再换算格范围。
///
/// TUI 下亚格 margin/padding/gap 无法表达，却会把控件推离格边界：
/// 例如 4px 内边距 + 21px 高按钮占 y=25..46，按包围盒会跨两格（row 1 与 2），
/// 悬停高亮就盖住下一行控件。吸附后高亮稳定落在应占的整格上。
fn snapped_cell_range(origin: f32, size: f32, cell: usize, limit: usize) -> (usize, usize) {
    let cell_f = cell.max(1) as f32;
    let start = (origin / cell_f).round() * cell_f;
    let end = ((origin + size.max(0.0)) / cell_f).round() * cell_f;
    let (start_cell, end_cell) = cell_range(start, (end - start).max(0.0), cell, limit);
    // 小于半格的控件（12px 进度条、18px 按钮、8px 滚动条）两端会吸附到同一格边界，
    // 整块消失；退回到「碰到哪格染哪格」的保守口径，保证控件至少落在它覆盖的格上。
    if start_cell == end_cell && size > 0.0 {
        cell_range(origin, size, cell, limit)
    } else {
        (start_cell, end_cell)
    }
}

/// Sixel Hybrid 模式：收集场景中所有位图精灵（非字形、轴对齐、可见）的字符格矩形，
/// 排除被更晚绘制的不透明 Quad（弹出菜单、浮层、提示弹窗等）遮住的格子后，
/// 合并重叠/相邻区域，供 Sixel 输出只重绘真正可见的图片区域。
///
/// 字符层的 `rasterize_text` 已按 `occluders` 处理了浮层遮挡；这里必须同步排除，
/// 否则 `sixel_hybrid_loop` 会把浮层所在的图片格刷成空格，并在字符层之前吐出
/// 覆盖菜单的 Sixel 位图（含 Mermaid 图片时「导出」子菜单的下半截会消失）。
pub(crate) fn image_sprite_rects(
    scene: &rgpui::Scene,
    atlas: &TuiAtlas,
    cols: usize,
    rows: usize,
    cell_w: usize,
    cell_h: usize,
) -> Vec<crate::terminal::ImageRect> {
    use crate::terminal::ImageRect;

    let occluders = collect_occluders(scene, cell_w, cell_h, cols, rows, true);
    let mut visible = vec![vec![false; cols]; rows];
    for batch in scene.batches() {
        let rgpui::PrimitiveBatch::PolychromeSprites { range, .. } = batch else {
            continue;
        };
        for sprite in &scene.polychrome_sprites[range] {
            if sprite.opacity <= 0.0
                || !crate::raster::is_identity_transform(&sprite.transformation)
            {
                continue;
            }
            if atlas.glyph_for_tile(&sprite.tile).is_some() {
                continue;
            }
            let bounds = sprite.bounds;
            let left = bounds.origin.x.as_f32();
            let top = bounds.origin.y.as_f32();
            let bw = bounds.size.width.as_f32();
            let bh = bounds.size.height.as_f32();
            if bw <= 0.0 || bh <= 0.0 {
                continue;
            }
            let (mut vl, mut vt, mut vr, mut vb) = (left, top, left + bw, top + bh);
            if let Some((ml, mt, mr, mb)) = visible_mask(&sprite.content_mask) {
                vl = vl.max(ml);
                vt = vt.max(mt);
                vr = vr.min(mr);
                vb = vb.min(mb);
                if vr <= vl || vb <= vt {
                    continue;
                }
            }
            let (x0, x1) = cell_range(vl, vr - vl, cell_w, cols);
            let (y0, y1) = cell_range(vt, vb - vt, cell_h, rows);
            for row in y0..y1 {
                for col in x0..x1 {
                    if !is_occluded(&occluders, cols, row, col, sprite.order) {
                        visible[row][col] = true;
                    }
                }
            }
        }
    }

    // 逐行合并连续可见格，再对 x 区间完全相同的相邻行做纵向合并。
    // 不用包围盒合并：浮层可能把图片切成两块，包围盒会把被遮住的格子重新圈进来。
    let mut rects: Vec<ImageRect> = Vec::new();
    for (row, flags) in visible.iter().enumerate() {
        let mut col = 0;
        while col < cols {
            if !flags[col] {
                col += 1;
                continue;
            }
            let start = col;
            while col < cols && flags[col] {
                col += 1;
            }
            if let Some(last) = rects.last_mut() {
                if last.y1 == row as u16 && last.x0 == start as u16 && last.x1 == col as u16 {
                    last.y1 = (row + 1) as u16;
                    continue;
                }
            }
            rects.push(ImageRect {
                x0: start as u16,
                y0: row as u16,
                x1: col as u16,
                y1: (row + 1) as u16,
            });
        }
    }
    rects
}

#[cfg(test)]
mod tests {
    use super::*;
    use rgpui::{DevicePixels, PlatformAtlas as _};
    use std::borrow::Cow;

    #[test]
    fn quad_shorter_than_one_cell_stills_fills_a_cell() {
        // 12px 高的进度条落在 20px 字符格里：起点 120→第 6 行，
        // 终点 132 向上取整→第 7 行，必须覆盖 row 6。
        assert_eq!(cell_range(120.0, 12.0, 20, 30), (6, 7));
        // 72px 卡片：40..112 → row 2..6（含第 5 行的 "87%"）。
        assert_eq!(cell_range(40.0, 72.0, 20, 30), (2, 6));
        // 起点/终点都被 limit 夹住，且不会产生 start > end。
        assert_eq!(cell_range(0.0, 1200.0, 10, 120), (0, 120));
        assert_eq!(cell_range(1190.0, 50.0, 10, 120), (119, 120));
        assert_eq!(cell_range(f32::NAN, 10.0, 10, 120), (0, 1));
    }

    #[test]
    fn snapped_cell_range_keeps_sub_cell_elements_visible_at_any_phase() {
        // 小于一格的控件在任意相位下都不能被吸附成空区间（原来的 round 两端会落在
        // 同一格边界上，例如 12px 进度条在 y=115、8px 滚动条在 x=5、18px 按钮在 y=11）。
        for size in [4.0_f32, 8.0, 12.0, 18.0, 20.0] {
            for phase in 0..20 {
                for base in [0.0_f32, 100.0, 115.0] {
                    let origin = base + phase as f32;
                    let (start, end) = snapped_cell_range(origin, size, 20, 200);
                    assert!(
                        end > start,
                        "size={size} origin={origin} 被吸附成了空区间 ({start}, {end})"
                    );
                }
            }
        }
    }

    #[test]
    fn snapped_cell_range_snaps_cell_sized_quads_to_one_cell() {
        // 整格高的控件按最近边界吸附：不管相位如何都只占一格，高亮不会跨两格。
        for phase in 0..20 {
            let (start, end) = snapped_cell_range(phase as f32, 20.0, 20, 200);
            assert_eq!(
                end - start,
                1,
                "phase={phase} 应只占一格，实际 ({start}, {end})"
            );
        }
        // 典型的 4px padding + 21px 按钮：吸附后只占一格。
        assert_eq!(snapped_cell_range(25.0, 21.0, 20, 30), (1, 2));
        // 12px 进度条被吸附到同一边界时退回保守口径，覆盖它碰到的两格。
        assert_eq!(snapped_cell_range(115.0, 12.0, 20, 30), (5, 7));
        // 零尺寸 Quad 不额外染色。
        assert_eq!(snapped_cell_range(7.0, 0.0, 20, 30), (0, 0));
    }

    #[test]
    fn graphemes_keep_combining_marks_and_wide_emoji_in_one_cell() {
        let mut grid = CharGrid::new(4, 1, [0, 0, 0]);
        grid.put_text(0, 0, "e\u{301}", [255, 255, 255], GlyphStyle::default());
        grid.put_text(1, 0, "👩‍💻", [255, 255, 255], GlyphStyle::default());

        assert_eq!(grid.cells[0].text(), "e\u{301}");
        assert_eq!(grid.cells[1].text(), "👩‍💻");
        assert!(grid.cells[2].is_continuation());
        assert_eq!(grid.cells[3].text(), " ");
    }

    #[test]
    fn put_text_carries_bold_and_italic_style() {
        let mut grid = CharGrid::new(2, 1, [0, 0, 0]);
        let style = GlyphStyle {
            bold: true,
            italic: true,
        };
        grid.put_text(0, 0, "A", [255, 255, 255], style);
        assert!(grid.cells[0].bold && grid.cells[0].italic);
        // 未写入的格子保持默认样式。
        assert!(!grid.cells[1].bold && !grid.cells[1].italic);
    }

    #[test]
    fn overwriting_wide_text_clears_its_continuation_cell() {
        let mut grid = CharGrid::new(3, 1, [1, 2, 3]);
        grid.put_text(0, 0, "中", [255, 255, 255], GlyphStyle::default());
        grid.put_text(0, 0, "A", [0, 0, 0], GlyphStyle::default());

        assert_eq!(grid.cells[0].text(), "A");
        assert_eq!(grid.cells[1].text(), " ");
        assert!(!grid.cells[1].is_continuation());
        assert_eq!(grid.cells[1].bg, [1, 2, 3]);
    }

    #[test]
    fn wide_text_is_clipped_instead_of_wrapping_the_terminal() {
        let mut grid = CharGrid::new(2, 1, [0, 0, 0]);
        grid.put_text(0, 0, "中", [255, 255, 255], GlyphStyle::default());
        grid.put_text(1, 0, "中", [255, 255, 255], GlyphStyle::default());

        assert_eq!(grid.cells[1].text(), " ");
        assert!(!grid.cells[1].is_continuation());
    }

    #[test]
    fn wide_text_clears_orphaned_trailing_cell() {
        let mut grid = CharGrid::new(4, 1, [0, 0, 0]);
        grid.put_text(1, 0, "中", [255, 255, 255], GlyphStyle::default());
        assert!(grid.cells[2].is_continuation());

        // 新宽字符覆盖 col 1，旧宽字符的尾格 col 2 落在覆盖范围外，必须清掉。
        grid.put_text(0, 0, "中", [255, 255, 255], GlyphStyle::default());
        assert_eq!(grid.cells[0].text(), "中");
        assert!(grid.cells[1].is_continuation());
        assert_eq!(grid.cells[2].text(), " ");
        assert!(!grid.cells[2].is_continuation());
    }

    fn text_grid_mask(width: f32, height: f32) -> rgpui::ContentMask<rgpui::ScaledPixels> {
        rgpui::ContentMask {
            bounds: rgpui::Bounds {
                origin: rgpui::Point::new(rgpui::ScaledPixels(0.0), rgpui::ScaledPixels(0.0)),
                size: rgpui::size(rgpui::ScaledPixels(width), rgpui::ScaledPixels(height)),
            },
        }
    }

    fn text_grid_quad(
        bounds: rgpui::Bounds<rgpui::ScaledPixels>,
        background: rgpui::Hsla,
        mask: rgpui::ContentMask<rgpui::ScaledPixels>,
    ) -> rgpui::Quad {
        rgpui::Quad {
            order: 0,
            border_style: rgpui::BorderStyle::Solid,
            bounds,
            content_mask: mask,
            background: background.into(),
            border_color: rgpui::hsla(0.0, 0.0, 0.0, 0.0),
            corner_radii: Default::default(),
            border_widths: Default::default(),
            continuous_corners: 0,
            transform: rgpui::TransformationMatrix::unit(),
            blend_mode: 0,
            depth: 0.0,
        }
    }

    #[test]
    fn quads_in_text_grid_blend_alpha_and_respect_content_mask() {
        let full = rgpui::Bounds {
            origin: rgpui::Point::new(rgpui::ScaledPixels(0.0), rgpui::ScaledPixels(0.0)),
            size: rgpui::size(rgpui::ScaledPixels(40.0), rgpui::ScaledPixels(40.0)),
        };
        let mut scene = rgpui::Scene::default();
        scene.insert_primitive(text_grid_quad(
            full,
            rgpui::hsla(0.0, 1.0, 0.5, 0.5),
            text_grid_mask(40.0, 40.0),
        ));
        // 白色不透明 Quad 被 content_mask 裁到左上角 10×20（仅第 0 格）。
        scene.insert_primitive(text_grid_quad(
            full,
            rgpui::hsla(0.0, 0.0, 1.0, 1.0),
            text_grid_mask(10.0, 20.0),
        ));
        let atlas = TuiAtlas::new();
        let text_system = TuiTextSystem::new(1.0, Some(10));
        let grid = rasterize_text(
            &scene,
            &atlas,
            &text_system,
            TextGridConfig {
                cols: 4,
                rows: 2,
                cell_w: 10,
                cell_h: 20,
                include_underlines: true,
                include_borders: true,
                include_shadows: true,
            },
        );

        // 默认格底色 [16,18,24] 与 50% 红混合。
        assert_eq!(grid.cells[0].bg, [255, 255, 255]);
        assert_eq!(grid.cells[0].fg, [255, 255, 255]);
        assert_eq!(grid.cells[1].bg, [136, 9, 12]);
        assert_eq!(grid.cells[1].fg, [136, 9, 12]);
        // 遮罩高度只到第 0 行，第二行仍是半透明叠加结果。
        assert_eq!(grid.cells[4].bg, [136, 9, 12]);
    }

    #[test]
    fn quads_in_text_grid_sample_gradient_per_cell_center() {
        let full = rgpui::Bounds {
            origin: rgpui::Point::new(rgpui::ScaledPixels(0.0), rgpui::ScaledPixels(0.0)),
            size: rgpui::size(rgpui::ScaledPixels(40.0), rgpui::ScaledPixels(20.0)),
        };
        let mut quad = text_grid_quad(
            full,
            rgpui::hsla(0.0, 0.0, 0.0, 0.0),
            text_grid_mask(40.0, 20.0),
        );
        quad.background = rgpui::linear_gradient(
            90.0,
            rgpui::linear_color_stop(rgpui::rgb(0xFF0000), 0.0),
            rgpui::linear_color_stop(rgpui::rgb(0x0000FF), 1.0),
        );
        let mut scene = rgpui::Scene::default();
        scene.insert_primitive(quad);
        let atlas = TuiAtlas::new();
        let text_system = TuiTextSystem::new(1.0, Some(10));
        let grid = rasterize_text(
            &scene,
            &atlas,
            &text_system,
            TextGridConfig {
                cols: 4,
                rows: 1,
                cell_w: 10,
                cell_h: 20,
                include_underlines: true,
                include_borders: true,
                include_shadows: true,
            },
        );
        let left = grid.cells[0].bg;
        let right = grid.cells[3].bg;
        assert!(left[0] > 150 && left[2] < 30, "left={left:?}");
        assert!(right[2] > 150 && right[0] < 30, "right={right:?}");
    }

    #[test]
    fn glyph_sprites_use_raster_adjusted_baseline_origin() {
        use rgpui::{AtlasKey, DevicePixels, FontId, PlatformAtlas, PlatformTextSystem as _};
        use std::borrow::Cow;

        let atlas = TuiAtlas::new();
        let text_system = TuiTextSystem::new(1.0, Some(10));
        let mut scene = rgpui::Scene::default();

        // 两个字形共享基线 (x=20/30, y=36)，但 raster origin 不同：
        // A 左侧 bearing -5，sprite 顶部落在 (15, 36)；B 顶部高出 18px 落在 (30, 18)。
        // 不还原偏移会把 A 归到 col1、把 B 归到 row0；还原后都应在 row1 的 col2/col3。
        for (ch, pen_x, origin) in [
            ('A', 20.0_f32, [-5.0_f32, 0.0_f32]),
            ('B', 30.0, [0.0, -18.0]),
        ] {
            let glyph = text_system.glyph_for_char(FontId(1), ch).unwrap();
            let params = rgpui::RenderGlyphParams {
                font_id: FontId(1),
                glyph_id: glyph,
                font_size: rgpui::px(16.0),
                subpixel_variant: rgpui::Point::new(0, 0),
                scale_factor: 1.0,
                is_emoji: false,
                subpixel_rendering: false,
                dilation: 0,
            };
            let raster_bounds = rgpui::Bounds {
                origin: rgpui::Point::new(
                    DevicePixels(origin[0] as i32),
                    DevicePixels(origin[1] as i32),
                ),
                size: rgpui::size(DevicePixels(4), DevicePixels(4)),
            };
            text_system.rasterize_glyph(&params, raster_bounds).unwrap();
            let tile = atlas
                .get_or_insert_with(&AtlasKey::Glyph(params), &mut || {
                    Ok(Some((
                        rgpui::size(DevicePixels(4), DevicePixels(4)),
                        Cow::Owned(vec![255u8; 16]),
                    )))
                })
                .unwrap()
                .unwrap();
            scene.insert_primitive(rgpui::MonochromeSprite {
                order: 0,
                animation: rgpui::SpriteAnimationId::NONE,
                bounds: rgpui::Bounds {
                    origin: rgpui::Point::new(
                        rgpui::ScaledPixels(pen_x + origin[0]),
                        rgpui::ScaledPixels(36.0 + origin[1]),
                    ),
                    size: rgpui::size(rgpui::ScaledPixels(4.0), rgpui::ScaledPixels(4.0)),
                },
                content_mask: text_grid_mask(60.0, 60.0),
                color: rgpui::hsla(0.0, 0.0, 1.0, 1.0),
                tile,
                transformation: rgpui::TransformationMatrix::unit(),
            });
        }

        let grid = rasterize_text(
            &scene,
            &atlas,
            &text_system,
            TextGridConfig {
                cols: 6,
                rows: 3,
                cell_w: 10,
                cell_h: 20,
                include_underlines: true,
                include_borders: true,
                include_shadows: true,
            },
        );
        assert_eq!(grid.cells[6 + 2].text(), "A");
        assert_eq!(grid.cells[6 + 3].text(), "B");
        assert_eq!(grid.cells[0].text(), " ");
    }

    #[test]
    fn glyphs_on_adjacent_rows_do_not_collapse_into_one_line() {
        use rgpui::{AtlasKey, DevicePixels, FontId, PlatformAtlas, PlatformTextSystem as _};
        use std::borrow::Cow;

        let atlas = TuiAtlas::new();
        let text_system = TuiTextSystem::new(1.0, Some(10));
        let mut scene = rgpui::Scene::default();

        // 主菜单与子菜单的基线可能相差几个像素（B y=55、C y=60），
        // 但 C 属于下一字符格行（row 3），不能被并到 B 的 row 2。
        for (ch, pen_x, pen_y) in [
            ('A', 34.0_f32, 35.0_f32), // row 1, col 3
            ('B', 34.0, 55.0),         // row 2, col 3
            ('C', 14.0, 60.0),         // row 3, col 1
            ('D', 34.0, 75.0),         // row 3, col 3
        ] {
            let glyph = text_system.glyph_for_char(FontId(1), ch).unwrap();
            let params = rgpui::RenderGlyphParams {
                font_id: FontId(1),
                glyph_id: glyph,
                font_size: rgpui::px(16.0),
                subpixel_variant: rgpui::Point::new(0, 0),
                scale_factor: 1.0,
                is_emoji: false,
                subpixel_rendering: false,
                dilation: 0,
            };
            text_system
                .rasterize_glyph(
                    &params,
                    rgpui::Bounds {
                        origin: rgpui::Point::new(DevicePixels(0), DevicePixels(0)),
                        size: rgpui::size(DevicePixels(4), DevicePixels(4)),
                    },
                )
                .unwrap();
            let tile = atlas
                .get_or_insert_with(&AtlasKey::Glyph(params), &mut || {
                    Ok(Some((
                        rgpui::size(DevicePixels(4), DevicePixels(4)),
                        Cow::Owned(vec![255u8; 16]),
                    )))
                })
                .unwrap()
                .unwrap();
            scene.insert_primitive(rgpui::MonochromeSprite {
                order: 0,
                animation: rgpui::SpriteAnimationId::NONE,
                bounds: rgpui::Bounds {
                    origin: rgpui::Point::new(
                        rgpui::ScaledPixels(pen_x),
                        rgpui::ScaledPixels(pen_y),
                    ),
                    size: rgpui::size(rgpui::ScaledPixels(4.0), rgpui::ScaledPixels(4.0)),
                },
                content_mask: text_grid_mask(100.0, 100.0),
                color: rgpui::hsla(0.0, 0.0, 1.0, 1.0),
                tile,
                transformation: rgpui::TransformationMatrix::unit(),
            });
        }

        let grid = rasterize_text(
            &scene,
            &atlas,
            &text_system,
            TextGridConfig {
                cols: 10,
                rows: 5,
                cell_w: 10,
                cell_h: 20,
                include_underlines: true,
                include_borders: true,
                include_shadows: true,
            },
        );
        assert_eq!(grid.cells[10 + 3].text(), "A");
        assert_eq!(grid.cells[2 * 10 + 3].text(), "B");
        assert_eq!(grid.cells[3 * 10 + 1].text(), "C");
        assert_eq!(grid.cells[3 * 10 + 3].text(), "D");
    }

    #[test]
    fn small_markers_render_as_dot_glyphs_instead_of_full_cell_blocks() {
        let mask = text_grid_mask(40.0, 20.0);
        let marker_bounds = |left: f32| rgpui::Bounds {
            origin: rgpui::Point::new(rgpui::ScaledPixels(left), rgpui::ScaledPixels(7.0)),
            size: rgpui::size(rgpui::ScaledPixels(5.0), rgpui::ScaledPixels(5.0)),
        };
        let mut bullet = text_grid_quad(marker_bounds(2.0), rgpui::hsla(0.0, 0.0, 0.0, 1.0), mask);
        bullet.corner_radii = rgpui::Corners::all(rgpui::ScaledPixels(2.5));

        let mut ring = text_grid_quad(marker_bounds(12.0), rgpui::hsla(0.0, 0.0, 0.0, 0.0), mask);
        ring.corner_radii = rgpui::Corners::all(rgpui::ScaledPixels(2.5));
        ring.border_widths = rgpui::Edges::all(rgpui::ScaledPixels(1.0));
        ring.border_color = rgpui::hsla(0.0, 0.0, 1.0, 1.0);

        let mut scene = rgpui::Scene::default();
        scene.insert_primitive(bullet);
        scene.insert_primitive(ring);
        let atlas = TuiAtlas::new();
        let text_system = TuiTextSystem::new(1.0, Some(10));
        let grid = rasterize_text(
            &scene,
            &atlas,
            &text_system,
            TextGridConfig {
                cols: 4,
                rows: 1,
                cell_w: 10,
                cell_h: 20,
                include_underlines: true,
                include_borders: true,
                include_shadows: true,
            },
        );
        // 实心圆点落在第 0 格：用 • 而不是把整格背景染黑。
        assert_eq!(grid.cells[0].text(), "•");
        assert_eq!(grid.cells[0].bg, [16, 18, 24]);
        assert_eq!(grid.cells[0].fg, [0, 0, 0]);
        // 空心圆环落在第 1 格：用 ◦ 而不是残缺 box-drawing。
        assert_eq!(grid.cells[1].text(), "◦");
        assert_eq!(grid.cells[1].fg, [255, 255, 255]);
        // 未受影响的格子保持空白背景。
        assert_eq!(grid.cells[2].text(), " ");
        assert_eq!(grid.cells[2].bg, [16, 18, 24]);
    }

    #[test]
    fn small_rounded_checkbox_renders_as_box_glyph() {
        let mask = text_grid_mask(40.0, 20.0);
        let bounds = rgpui::Bounds {
            origin: rgpui::Point::new(rgpui::ScaledPixels(2.0), rgpui::ScaledPixels(3.0)),
            size: rgpui::size(rgpui::ScaledPixels(14.0), rgpui::ScaledPixels(14.0)),
        };
        // gpui 把复选框拆成同 bounds 的填充 Quad 与边框 Quad。
        let mut fill = text_grid_quad(bounds, rgpui::hsla(0.0, 0.0, 0.95, 1.0), mask);
        fill.corner_radii = rgpui::Corners::all(rgpui::ScaledPixels(4.0));
        let mut border = text_grid_quad(bounds, rgpui::hsla(0.0, 0.0, 0.0, 0.0), mask);
        border.corner_radii = rgpui::Corners::all(rgpui::ScaledPixels(4.0));
        border.border_widths = rgpui::Edges::all(rgpui::ScaledPixels(1.0));
        border.border_color = rgpui::hsla(0.0, 0.0, 0.3, 1.0);

        let mut scene = rgpui::Scene::default();
        scene.insert_primitive(fill);
        scene.insert_primitive(border);
        let atlas = TuiAtlas::new();
        let text_system = TuiTextSystem::new(1.0, Some(10));
        let grid = rasterize_text(
            &scene,
            &atlas,
            &text_system,
            TextGridConfig {
                cols: 4,
                rows: 1,
                cell_w: 10,
                cell_h: 20,
                include_underlines: true,
                include_borders: true,
                include_shadows: true,
            },
        );
        assert_eq!(grid.cells[0].text(), "☐");
        // 方框背景不整格铺色，保留底层背景。
        assert_eq!(grid.cells[0].bg, [16, 18, 24]);
        assert_eq!(grid.cells[1].text(), " ");
    }

    #[test]
    fn glyphs_outside_content_mask_are_clipped_in_text_layer() {
        use rgpui::{AtlasKey, DevicePixels, FontId, PlatformAtlas, PlatformTextSystem as _};
        use std::borrow::Cow;

        let text_system = TuiTextSystem::new(1.0, Some(10));
        let glyph = text_system.glyph_for_char(FontId(1), 'A').unwrap();
        let params = rgpui::RenderGlyphParams {
            font_id: FontId(1),
            glyph_id: glyph,
            font_size: rgpui::px(16.0),
            subpixel_variant: rgpui::Point::new(0, 0),
            scale_factor: 1.0,
            is_emoji: false,
            subpixel_rendering: false,
            dilation: 0,
        };
        text_system
            .rasterize_glyph(
                &params,
                rgpui::Bounds {
                    origin: rgpui::Point::new(DevicePixels(0), DevicePixels(0)),
                    size: rgpui::size(DevicePixels(4), DevicePixels(4)),
                },
            )
            .unwrap();

        let scene_with_mask = |mask_width: f32| {
            let atlas = TuiAtlas::new();
            let tile = atlas
                .get_or_insert_with(&AtlasKey::Glyph(params.clone()), &mut || {
                    Ok(Some((
                        rgpui::size(DevicePixels(4), DevicePixels(4)),
                        Cow::Owned(vec![255u8; 16]),
                    )))
                })
                .unwrap()
                .unwrap();
            let mut scene = rgpui::Scene::default();
            scene.insert_primitive(rgpui::MonochromeSprite {
                order: 0,
                animation: rgpui::SpriteAnimationId::NONE,
                bounds: rgpui::Bounds {
                    origin: rgpui::Point::new(rgpui::ScaledPixels(20.0), rgpui::ScaledPixels(36.0)),
                    size: rgpui::size(rgpui::ScaledPixels(4.0), rgpui::ScaledPixels(4.0)),
                },
                content_mask: rgpui::ContentMask {
                    bounds: rgpui::Bounds {
                        origin: rgpui::Point::new(
                            rgpui::ScaledPixels(0.0),
                            rgpui::ScaledPixels(0.0),
                        ),
                        size: rgpui::size(
                            rgpui::ScaledPixels(mask_width),
                            rgpui::ScaledPixels(60.0),
                        ),
                    },
                },
                color: rgpui::hsla(0.0, 0.0, 1.0, 1.0),
                tile,
                transformation: rgpui::TransformationMatrix::unit(),
            });
            let grid = rasterize_text(
                &scene,
                &atlas,
                &text_system,
                TextGridConfig {
                    cols: 6,
                    rows: 3,
                    cell_w: 10,
                    cell_h: 20,
                    include_underlines: true,
                    include_borders: true,
                    include_shadows: true,
                },
            );
            (0..6)
                .map(|col| grid.cells[6 + col].text())
                .collect::<Vec<_>>()
                .join("")
        };

        // 蒙版只覆盖左侧两列，col2 的 A 必须被裁掉。
        assert_eq!(scene_with_mask(20.0), "      ");
        // 蒙版扩到 col2 之后字形正常输出。
        assert_eq!(scene_with_mask(40.0), "  A   ");
    }

    /// 上层不透明 Quad 晚于字形绘制时应遮住下层文字（如右键菜单盖住日志），
    /// 但更早绘制的背景 Quad 不能反过来遮住其后的文字。
    #[test]
    fn opaque_quad_painted_after_glyph_hides_underlying_text() {
        use rgpui::{AtlasKey, DevicePixels, FontId, PlatformAtlas, PlatformTextSystem as _};
        use std::borrow::Cow;

        let text_system = TuiTextSystem::new(1.0, Some(10));
        let glyph = text_system.glyph_for_char(FontId(1), 'A').unwrap();
        let params = rgpui::RenderGlyphParams {
            font_id: FontId(1),
            glyph_id: glyph,
            font_size: rgpui::px(16.0),
            subpixel_variant: rgpui::Point::new(0, 0),
            scale_factor: 1.0,
            is_emoji: false,
            subpixel_rendering: false,
            dilation: 0,
        };
        text_system
            .rasterize_glyph(
                &params,
                rgpui::Bounds {
                    origin: rgpui::Point::new(DevicePixels(0), DevicePixels(0)),
                    size: rgpui::size(DevicePixels(4), DevicePixels(4)),
                },
            )
            .unwrap();

        // 0 = 背景先画、1 = 不透明块后画、2 = 后画但只有 4px 高的圆角/边框细边带。
        let render = |mode: u8| -> CharGrid {
            let atlas = TuiAtlas::new();
            let tile = atlas
                .get_or_insert_with(&AtlasKey::Glyph(params.clone()), &mut || {
                    Ok(Some((
                        rgpui::size(DevicePixels(4), DevicePixels(4)),
                        Cow::Owned(vec![255u8; 16]),
                    )))
                })
                .unwrap()
                .unwrap();
            let sprite = rgpui::MonochromeSprite {
                order: 0,
                animation: rgpui::SpriteAnimationId::NONE,
                bounds: rgpui::Bounds {
                    origin: rgpui::Point::new(rgpui::ScaledPixels(20.0), rgpui::ScaledPixels(36.0)),
                    size: rgpui::size(rgpui::ScaledPixels(4.0), rgpui::ScaledPixels(4.0)),
                },
                content_mask: text_grid_mask(60.0, 60.0),
                color: rgpui::hsla(0.0, 0.0, 1.0, 1.0),
                tile,
                transformation: rgpui::TransformationMatrix::unit(),
            };
            let mut overlay = text_grid_quad(
                rgpui::Bounds {
                    origin: rgpui::Point::new(rgpui::ScaledPixels(20.0), rgpui::ScaledPixels(20.0)),
                    size: rgpui::size(rgpui::ScaledPixels(10.0), rgpui::ScaledPixels(20.0)),
                },
                rgpui::hsla(0.0, 0.0, 0.2, 1.0),
                text_grid_mask(60.0, 60.0),
            );
            if mode == 2 {
                // 模拟 `Window::insert_quad` 给圆角 Quad 拆出的细边带：只覆盖格子顶部
                // 4px，但 bounds 仍是整个 10×20 区域，不能被当成整格遮挡。
                overlay.content_mask.bounds = rgpui::Bounds {
                    origin: rgpui::Point::new(rgpui::ScaledPixels(0.0), rgpui::ScaledPixels(20.0)),
                    size: rgpui::size(rgpui::ScaledPixels(60.0), rgpui::ScaledPixels(4.0)),
                };
            }
            let mut scene = rgpui::Scene::default();
            if mode == 1 || mode == 2 {
                scene.insert_primitive(sprite);
                scene.insert_primitive(overlay);
            } else {
                scene.insert_primitive(overlay);
                scene.insert_primitive(sprite);
            }
            rasterize_text(
                &scene,
                &atlas,
                &text_system,
                TextGridConfig {
                    cols: 6,
                    rows: 3,
                    cell_w: 10,
                    cell_h: 20,
                    include_underlines: true,
                    include_borders: true,
                    include_shadows: true,
                },
            )
        };

        // 背景先画、文字后画：字保留在格子里（不透明底只铺底色）。
        let behind = render(0);
        assert_eq!(behind.cells[6 + 2].text(), "A");
        // 不透明面板后画：盖住先画的字形，不能从面板里透出来。
        let covered = render(1);
        assert_eq!(covered.cells[6 + 2].text(), " ");
        assert_eq!(covered.cells[6 + 2].bg, [51, 51, 51]);
        // 圆角拆出的细边带后画：只是同一格边缘的 4px 着色，不能遮掉整格文字
        // （否则首页圆角动作行的标题会被误清空）。
        let strip = render(2);
        assert_eq!(strip.cells[6 + 2].text(), "A");
    }

    fn rasterize_test_quad(quad: rgpui::Quad, cols: usize, rows: usize, borders: bool) -> CharGrid {
        let mut scene = rgpui::Scene::default();
        scene.insert_primitive(quad);
        let atlas = TuiAtlas::new();
        let text_system = TuiTextSystem::new(1.0, Some(10));
        rasterize_text(
            &scene,
            &atlas,
            &text_system,
            TextGridConfig {
                cols,
                rows,
                cell_w: 10,
                cell_h: 20,
                include_underlines: true,
                include_borders: borders,
                include_shadows: true,
            },
        )
    }

    fn bordered_quad(
        bounds: rgpui::Bounds<rgpui::ScaledPixels>,
        mask: rgpui::ContentMask<rgpui::ScaledPixels>,
        color: rgpui::Hsla,
    ) -> rgpui::Quad {
        let mut quad = text_grid_quad(bounds, rgpui::hsla(0.0, 0.0, 0.0, 0.0), mask);
        quad.border_color = color;
        quad.border_widths = rgpui::Edges {
            top: rgpui::ScaledPixels(1.0),
            right: rgpui::ScaledPixels(1.0),
            bottom: rgpui::ScaledPixels(1.0),
            left: rgpui::ScaledPixels(1.0),
        };
        quad
    }

    #[test]
    fn quad_borders_in_text_grid_draw_box_drawing_with_border_color() {
        let bounds = rgpui::Bounds {
            origin: rgpui::Point::new(rgpui::ScaledPixels(0.0), rgpui::ScaledPixels(0.0)),
            size: rgpui::size(rgpui::ScaledPixels(40.0), rgpui::ScaledPixels(40.0)),
        };
        let grid = rasterize_test_quad(
            bordered_quad(
                bounds,
                text_grid_mask(40.0, 40.0),
                rgpui::hsla(0.0, 0.0, 1.0, 1.0),
            ),
            4,
            2,
            true,
        );
        let top: String = (0..4).map(|col| grid.cells[col].text()).collect();
        let bottom: String = (0..4).map(|col| grid.cells[4 + col].text()).collect();
        assert_eq!(top, "┌──┐");
        assert_eq!(bottom, "└──┘");
        assert_eq!(grid.cells[0].fg, [255, 255, 255]);
        assert_eq!(grid.cells[0].bg, [16, 18, 24]);
    }

    #[test]
    fn quad_borders_respect_alpha_mask_disable_and_dashed_style() {
        let bounds = rgpui::Bounds {
            origin: rgpui::Point::new(rgpui::ScaledPixels(0.0), rgpui::ScaledPixels(0.0)),
            size: rgpui::size(rgpui::ScaledPixels(40.0), rgpui::ScaledPixels(40.0)),
        };

        // 透明边框不输出任何字符。
        let transparent = rasterize_test_quad(
            bordered_quad(
                bounds,
                text_grid_mask(40.0, 40.0),
                rgpui::hsla(0.0, 0.0, 1.0, 0.0),
            ),
            4,
            2,
            true,
        );
        assert!(transparent.cells.iter().all(|cell| cell.text() == " "));

        // Hybrid 不启用字符边框，避免与图形层重复。
        let disabled = rasterize_test_quad(
            bordered_quad(
                bounds,
                text_grid_mask(40.0, 40.0),
                rgpui::hsla(0.0, 0.0, 1.0, 1.0),
            ),
            4,
            2,
            false,
        );
        assert!(disabled.cells.iter().all(|cell| cell.text() == " "));

        // content_mask 裁掉右半边：只保留左两列，且角/边仍正确。
        let masked = rasterize_test_quad(
            bordered_quad(
                bounds,
                text_grid_mask(20.0, 40.0),
                rgpui::hsla(0.0, 0.0, 1.0, 1.0),
            ),
            4,
            2,
            true,
        );
        let row0: String = (0..2).map(|col| masked.cells[col].text()).collect();
        let row1: String = (0..2).map(|col| masked.cells[4 + col].text()).collect();
        assert_eq!(row0, "┌─");
        assert_eq!(row1, "└─");
        assert_eq!(masked.cells[2].text(), " ");
        assert_eq!(masked.cells[4 + 2].text(), " ");

        // 虚线边框：横/竖直线段用虚线连接符，角保持实线。
        let tall_bounds = rgpui::Bounds {
            origin: rgpui::Point::new(rgpui::ScaledPixels(0.0), rgpui::ScaledPixels(0.0)),
            size: rgpui::size(rgpui::ScaledPixels(40.0), rgpui::ScaledPixels(60.0)),
        };
        let mut dashed_quad = bordered_quad(
            tall_bounds,
            text_grid_mask(40.0, 60.0),
            rgpui::hsla(0.0, 0.0, 1.0, 1.0),
        );
        dashed_quad.border_style = rgpui::BorderStyle::Dashed;
        let dashed = rasterize_test_quad(dashed_quad, 4, 3, true);
        let row0: String = (0..4).map(|col| dashed.cells[col].text()).collect();
        assert_eq!(row0, "┌┄┄┐");
        assert_eq!(dashed.cells[4].text(), "┆");
        assert_eq!(dashed.cells[4 + 3].text(), "┆");
        let row2: String = (0..4).map(|col| dashed.cells[8 + col].text()).collect();
        assert_eq!(row2, "└┄┄┘");
    }

    /// 只有 1 行高（≤1 字符格）的四边框矩形：上下边落在同一格行，只能画成一条横线，
    /// 不能把左右竖边也塞进这一格拼成 `├──┤`。
    #[test]
    fn single_row_border_draws_one_line_instead_of_crossing_ends() {
        let bounds = rgpui::Bounds {
            origin: rgpui::Point::new(rgpui::ScaledPixels(0.0), rgpui::ScaledPixels(0.0)),
            size: rgpui::size(rgpui::ScaledPixels(40.0), rgpui::ScaledPixels(20.0)),
        };
        let grid = rasterize_test_quad(
            bordered_quad(
                bounds,
                text_grid_mask(40.0, 20.0),
                rgpui::hsla(0.0, 0.0, 1.0, 1.0),
            ),
            4,
            2,
            true,
        );
        let row0: String = (0..4).map(|col| grid.cells[col].text()).collect();
        let row1: String = (0..4).map(|col| grid.cells[4 + col].text()).collect();
        assert_eq!(row0, "────");
        assert_eq!(row1, "    ");
    }

    /// 只有 1 列宽（≤1 字符格）的四边框矩形：左右边落在同一列，只画一条竖线，
    /// 不能与上下边在同一格拼成 `┼`。
    #[test]
    fn single_column_border_draws_one_line_instead_of_crossing_ends() {
        let bounds = rgpui::Bounds {
            origin: rgpui::Point::new(rgpui::ScaledPixels(0.0), rgpui::ScaledPixels(0.0)),
            size: rgpui::size(rgpui::ScaledPixels(10.0), rgpui::ScaledPixels(40.0)),
        };
        let grid = rasterize_test_quad(
            bordered_quad(
                bounds,
                text_grid_mask(40.0, 40.0),
                rgpui::hsla(0.0, 0.0, 1.0, 1.0),
            ),
            4,
            2,
            true,
        );
        let col0: String = (0..2).map(|row| grid.cells[row * 4].text()).collect();
        assert_eq!(col0, "││");
        assert_eq!(grid.cells[1].text(), " ");
    }

    fn text_grid_shadow(mask: rgpui::ContentMask<rgpui::ScaledPixels>) -> rgpui::Shadow {
        rgpui::Shadow {
            order: 0,
            blur_radius: rgpui::ScaledPixels(0.0),
            bounds: rgpui::Bounds {
                origin: rgpui::Point::new(rgpui::ScaledPixels(0.0), rgpui::ScaledPixels(0.0)),
                size: rgpui::size(rgpui::ScaledPixels(40.0), rgpui::ScaledPixels(20.0)),
            },
            shape_bounds: rgpui::Bounds {
                origin: rgpui::Point::new(rgpui::ScaledPixels(0.0), rgpui::ScaledPixels(0.0)),
                size: rgpui::size(rgpui::ScaledPixels(40.0), rgpui::ScaledPixels(20.0)),
            },
            corner_radii: Default::default(),
            content_mask: mask,
            color: rgpui::hsla(0.0, 0.0, 0.0, 1.0),
            element_bounds: rgpui::Bounds {
                origin: rgpui::Point::new(rgpui::ScaledPixels(10.0), rgpui::ScaledPixels(0.0)),
                size: rgpui::size(rgpui::ScaledPixels(20.0), rgpui::ScaledPixels(20.0)),
            },
            element_corner_radii: Default::default(),
            inset: 0,
            pad: 0,
        }
    }

    fn shadow_scene(shadow: rgpui::Shadow) -> rgpui::Scene {
        let mut scene = rgpui::Scene::default();
        scene.insert_primitive(shadow);
        scene
    }

    #[test]
    fn shadows_in_text_grid_blend_cell_backgrounds_around_element() {
        let scene = shadow_scene(text_grid_shadow(text_grid_mask(40.0, 20.0)));
        let atlas = TuiAtlas::new();
        let text_system = TuiTextSystem::new(1.0, Some(10));
        let grid = rasterize_text(
            &scene,
            &atlas,
            &text_system,
            TextGridConfig {
                cols: 4,
                rows: 1,
                cell_w: 10,
                cell_h: 20,
                include_underlines: true,
                include_borders: true,
                include_shadows: true,
            },
        );
        // 元素占 col1..col2；外侧 col0/col3 在阴影形状内，混成黑色阴影。
        assert_eq!(grid.cells[0].bg, [0, 0, 0]);
        assert_eq!(grid.cells[1].bg, [16, 18, 24]);
        assert_eq!(grid.cells[2].bg, [16, 18, 24]);
        assert_eq!(grid.cells[3].bg, [0, 0, 0]);
        // 阴影格的前景色随空背景同步，避免空白格仍是默认文字色。
        assert_eq!(grid.cells[0].fg, [0, 0, 0]);
    }

    #[test]
    fn shadows_in_text_grid_respect_mask_transparency_and_disable() {
        let atlas = TuiAtlas::new();
        let text_system = TuiTextSystem::new(1.0, Some(10));
        // content_mask 只保留 x=30..40，仅 col3 可见。
        let clipped_mask = rgpui::ContentMask {
            bounds: rgpui::Bounds {
                origin: rgpui::Point::new(rgpui::ScaledPixels(30.0), rgpui::ScaledPixels(0.0)),
                size: rgpui::size(rgpui::ScaledPixels(10.0), rgpui::ScaledPixels(20.0)),
            },
        };
        let scene = shadow_scene(text_grid_shadow(clipped_mask));
        let grid = rasterize_text(
            &scene,
            &atlas,
            &text_system,
            TextGridConfig {
                cols: 4,
                rows: 1,
                cell_w: 10,
                cell_h: 20,
                include_underlines: true,
                include_borders: true,
                include_shadows: true,
            },
        );
        assert_eq!(grid.cells[0].bg, [16, 18, 24]);
        assert_eq!(grid.cells[3].bg, [0, 0, 0]);

        // 透明阴影不绘制。
        let transparent = shadow_scene(rgpui::Shadow {
            color: rgpui::hsla(0.0, 0.0, 0.0, 0.0),
            ..text_grid_shadow(text_grid_mask(40.0, 20.0))
        });
        let grid = rasterize_text(
            &transparent,
            &atlas,
            &text_system,
            TextGridConfig {
                cols: 4,
                rows: 1,
                cell_w: 10,
                cell_h: 20,
                include_underlines: true,
                include_borders: true,
                include_shadows: true,
            },
        );
        assert!(grid.cells.iter().all(|cell| cell.bg == [16, 18, 24]));

        // Hybrid 关闭字符层阴影，避免与图形层重复。
        let disabled = shadow_scene(text_grid_shadow(text_grid_mask(40.0, 20.0)));
        let grid = rasterize_text(
            &disabled,
            &atlas,
            &text_system,
            TextGridConfig {
                cols: 4,
                rows: 1,
                cell_w: 10,
                cell_h: 20,
                include_underlines: true,
                include_borders: true,
                include_shadows: false,
            },
        );
        assert!(grid.cells.iter().all(|cell| cell.bg == [16, 18, 24]));
    }

    #[test]
    fn polychrome_emoji_sprites_reverse_to_text_cells_and_respect_mask() {
        use rgpui::{AtlasKey, DevicePixels, FontId, PlatformAtlas, PlatformTextSystem as _};
        use std::borrow::Cow;

        let atlas = TuiAtlas::new();
        let text_system = TuiTextSystem::new(1.0, Some(10));
        let glyph = text_system.glyph_for_char(FontId(1), '🚀').unwrap();
        let params = rgpui::RenderGlyphParams {
            font_id: FontId(1),
            glyph_id: glyph,
            font_size: rgpui::px(16.0),
            subpixel_variant: rgpui::Point::new(0, 0),
            scale_factor: 1.0,
            is_emoji: true,
            subpixel_rendering: false,
            dilation: 0,
        };
        let origin = rgpui::Point::new(DevicePixels(-2), DevicePixels(-4));
        let raster_bounds = rgpui::Bounds {
            origin,
            size: rgpui::size(DevicePixels(4), DevicePixels(4)),
        };
        text_system.rasterize_glyph(&params, raster_bounds).unwrap();
        let tile = atlas
            .get_or_insert_with(&AtlasKey::Glyph(params), &mut || {
                Ok(Some((
                    rgpui::size(DevicePixels(4), DevicePixels(4)),
                    Cow::Owned(vec![255u8; 16]),
                )))
            })
            .unwrap()
            .unwrap();

        let mut scene = rgpui::Scene::default();
        scene.insert_primitive(rgpui::PolychromeSprite {
            order: 0,
            pad: 0,
            grayscale: false,
            opacity: 1.0,
            bounds: rgpui::Bounds {
                origin: rgpui::Point::new(
                    rgpui::ScaledPixels(20.0 + origin.x.0 as f32),
                    rgpui::ScaledPixels(36.0 + origin.y.0 as f32),
                ),
                size: rgpui::size(rgpui::ScaledPixels(4.0), rgpui::ScaledPixels(4.0)),
            },
            content_mask: text_grid_mask(60.0, 60.0),
            corner_radii: Default::default(),
            tile,
            transformation: rgpui::TransformationMatrix::unit(),
            tint_padding: [0; 2],
            tint: [1.0; 4],
        });
        let grid = rasterize_text(
            &scene,
            &atlas,
            &text_system,
            TextGridConfig {
                cols: 6,
                rows: 3,
                cell_w: 10,
                cell_h: 20,
                include_underlines: true,
                include_borders: true,
                include_shadows: true,
            },
        );
        // 基线 (20, 36) 还原到 row1 col2；emoji 宽 2 格，col3 为延续格。
        assert_eq!(grid.cells[6 + 2].text(), "🚀");
        assert!(grid.cells[6 + 3].is_continuation());

        // content_mask 与精灵不相交时不输出字符。
        let mut masked = rgpui::Scene::default();
        masked.insert_primitive(rgpui::PolychromeSprite {
            order: 0,
            pad: 0,
            grayscale: false,
            opacity: 1.0,
            bounds: rgpui::Bounds {
                origin: rgpui::Point::new(rgpui::ScaledPixels(20.0), rgpui::ScaledPixels(36.0)),
                size: rgpui::size(rgpui::ScaledPixels(4.0), rgpui::ScaledPixels(4.0)),
            },
            content_mask: rgpui::ContentMask {
                bounds: rgpui::Bounds {
                    origin: rgpui::Point::new(rgpui::ScaledPixels(0.0), rgpui::ScaledPixels(0.0)),
                    size: rgpui::size(rgpui::ScaledPixels(5.0), rgpui::ScaledPixels(5.0)),
                },
            },
            corner_radii: Default::default(),
            tile,
            transformation: rgpui::TransformationMatrix::unit(),
            tint_padding: [0; 2],
            tint: [1.0; 4],
        });
        let grid = rasterize_text(
            &masked,
            &atlas,
            &text_system,
            TextGridConfig {
                cols: 6,
                rows: 3,
                cell_w: 10,
                cell_h: 20,
                include_underlines: true,
                include_borders: true,
                include_shadows: true,
            },
        );
        assert!(grid.cells.iter().all(|cell| cell.text() == " "));
    }

    #[test]
    fn polychrome_sprites_render_as_halfblocks_in_text_mode() {
        let atlas = TuiAtlas::new();
        let tile = atlas
            .get_or_insert_with(
                &rgpui::AtlasKey::Image(rgpui::RenderImageParams {
                    image_id: rgpui::ImageId(7),
                    frame_index: 0,
                }),
                &mut || {
                    // 2×4 BGRA：上两行红、下两行蓝。
                    let mut bytes = Vec::new();
                    for _ in 0..2 {
                        bytes.extend_from_slice(&[0, 0, 255, 255, 0, 0, 255, 255]);
                    }
                    for _ in 0..2 {
                        bytes.extend_from_slice(&[255, 0, 0, 255, 255, 0, 0, 255]);
                    }
                    Ok(Some((
                        rgpui::size(DevicePixels(2), DevicePixels(4)),
                        Cow::Owned(bytes),
                    )))
                },
            )
            .unwrap()
            .unwrap();
        let mut scene = rgpui::Scene::default();
        scene.insert_primitive(rgpui::PolychromeSprite {
            order: 0,
            pad: 0,
            grayscale: false,
            opacity: 1.0,
            bounds: rgpui::Bounds {
                origin: rgpui::Point::default(),
                size: rgpui::size(rgpui::ScaledPixels(20.0), rgpui::ScaledPixels(20.0)),
            },
            content_mask: text_grid_mask(20.0, 20.0),
            corner_radii: Default::default(),
            tile,
            transformation: rgpui::TransformationMatrix::unit(),
            tint_padding: [0; 2],
            tint: [1.0; 4],
        });
        let text_system = TuiTextSystem::new(1.0, Some(10));
        let config = TextGridConfig {
            cols: 2,
            rows: 1,
            cell_w: 10,
            cell_h: 20,
            include_underlines: true,
            include_borders: true,
            include_shadows: true,
        };
        let grid = rasterize_text_with_image_mode(&scene, &atlas, &text_system, config, false);
        // 精灵覆盖 2×1 个字符格；每格上半采样到红、下半采样到蓝：▀ + 红前景 + 蓝背景。
        for cell in &grid.cells {
            assert_eq!(cell.text(), "▀");
            assert_eq!(cell.fg, [255, 0, 0]);
            assert_eq!(cell.bg, [0, 0, 255]);
        }
        // 可选 Braille 模式：同一精灵按 2×4 子像素量化，上两行亮点为红、下两行底色为蓝。
        let grid = rasterize_text_with_image_mode(&scene, &atlas, &text_system, config, true);
        for cell in &grid.cells {
            assert_eq!(cell.text(), "⠛");
            assert_eq!(cell.fg, [255, 0, 0]);
            assert_eq!(cell.bg, [0, 0, 255]);
        }
        // Hybrid 模式由图形层绘制真实像素，字符层不重复输出 ▀。
        let hybrid = rasterize_text_with_image_mode(
            &scene,
            &atlas,
            &text_system,
            TextGridConfig {
                cols: 2,
                rows: 1,
                cell_w: 10,
                cell_h: 20,
                include_underlines: false,
                include_borders: false,
                include_shadows: false,
            },
            true,
        );
        assert!(hybrid.cells.iter().all(|cell| cell.text() == " "));
    }

    #[test]
    fn halfblock_sampling_averages_subpixel_fringing() {
        // 4×2 RGBA：上半左半白、右半红（模拟白字 ClearType 抗锯齿边缘），下半全红。
        // 区域平均应得到均匀浅红，而不是单点采样时的纯白/彩色噪点。
        let pixels = vec![
            255, 255, 255, 255, 255, 255, 255, 255, 217, 83, 79, 255, 217, 83, 79, 255, 217, 83,
            79, 255, 217, 83, 79, 255, 217, 83, 79, 255, 217, 83, 79, 255,
        ];
        let bounds = rgpui::Bounds {
            origin: rgpui::Point::default(),
            size: rgpui::size(rgpui::ScaledPixels(10.0), rgpui::ScaledPixels(20.0)),
        };
        let (rgb, alpha) = sample_sprite_rect(
            &pixels, 4, 2, &bounds, 0.0, 0.0, 10.0, 10.0, false, [1.0; 4],
        );
        assert_eq!(rgb, [236, 169, 167]);
        assert_eq!(alpha, 1.0);

        let (bottom, _) = sample_sprite_rect(
            &pixels, 4, 2, &bounds, 0.0, 10.0, 10.0, 20.0, false, [1.0; 4],
        );
        assert_eq!(bottom, [217, 83, 79]);
    }

    #[test]
    fn image_sprite_rects_merges_adjacent_images_and_skips_glyphs_and_invisible() {
        use rgpui::{AtlasKey, DevicePixels, FontId, PlatformAtlas as _, PlatformTextSystem as _};
        use std::borrow::Cow;

        let atlas = TuiAtlas::new();
        let image_tile = |image_id: usize| {
            let mut build = || {
                Ok(Some((
                    rgpui::size(rgpui::DevicePixels(1), rgpui::DevicePixels(1)),
                    Cow::Owned(vec![255u8; 4]),
                )))
            };
            atlas
                .get_or_insert_with(
                    &rgpui::AtlasKey::Image(rgpui::RenderImageParams {
                        image_id: rgpui::ImageId(image_id),
                        frame_index: 0,
                    }),
                    &mut build,
                )
                .unwrap()
                .unwrap()
        };
        let sprite = |x: f32, y: f32, w: f32, h: f32, opacity: f32, tile| rgpui::PolychromeSprite {
            order: 0,
            pad: 0,
            grayscale: false,
            opacity,
            bounds: rgpui::Bounds {
                origin: rgpui::Point::new(rgpui::ScaledPixels(x), rgpui::ScaledPixels(y)),
                size: rgpui::size(rgpui::ScaledPixels(w), rgpui::ScaledPixels(h)),
            },
            content_mask: text_grid_mask(100.0, 60.0),
            corner_radii: Default::default(),
            tile,
            transformation: rgpui::TransformationMatrix::unit(),
            tint_padding: [0; 2],
            tint: [1.0; 4],
        };

        let mut scene = rgpui::Scene::default();
        // 两张相邻图片 (0,0)..(20,20) 与 (20,0)..(40,20) 应合并成一个区域。
        scene.insert_primitive(sprite(0.0, 0.0, 20.0, 20.0, 1.0, image_tile(1)));
        scene.insert_primitive(sprite(20.0, 0.0, 20.0, 20.0, 1.0, image_tile(2)));
        // 完全透明的图片不参与 Sixel 输出。
        scene.insert_primitive(sprite(0.0, 40.0, 10.0, 10.0, 0.0, image_tile(3)));

        // 字形精灵应交给字符层，不能圈进图片区域。
        let text_system = TuiTextSystem::new(1.0, Some(10));
        let glyph = text_system.glyph_for_char(FontId(1), '🚀').unwrap();
        let params = rgpui::RenderGlyphParams {
            font_id: FontId(1),
            glyph_id: glyph,
            font_size: rgpui::px(16.0),
            subpixel_variant: rgpui::Point::new(0, 0),
            scale_factor: 1.0,
            is_emoji: true,
            subpixel_rendering: false,
            dilation: 0,
        };
        let raster_bounds = rgpui::Bounds {
            origin: rgpui::Point::new(DevicePixels(0), DevicePixels(0)),
            size: rgpui::size(DevicePixels(4), DevicePixels(4)),
        };
        text_system.rasterize_glyph(&params, raster_bounds).unwrap();
        let glyph_tile = atlas
            .get_or_insert_with(&AtlasKey::Glyph(params), &mut || {
                Ok(Some((
                    rgpui::size(DevicePixels(4), DevicePixels(4)),
                    Cow::Owned(vec![255u8; 16]),
                )))
            })
            .unwrap()
            .unwrap();
        scene.insert_primitive(sprite(60.0, 0.0, 10.0, 20.0, 1.0, glyph_tile));

        let rects = image_sprite_rects(&scene, &atlas, 10, 3, 10, 20);
        assert_eq!(rects.len(), 1, "相邻图片应合并成一个 Sixel 区域");
        assert_eq!(
            rects[0],
            crate::terminal::ImageRect {
                x0: 0,
                y0: 0,
                x1: 4,
                y1: 1
            }
        );
    }

    #[test]
    fn image_sprite_rects_excludes_cells_occluded_by_overlay() {
        use rgpui::PlatformAtlas as _;
        use std::borrow::Cow;

        let atlas = TuiAtlas::new();
        let mut build = || {
            Ok(Some((
                rgpui::size(rgpui::DevicePixels(1), rgpui::DevicePixels(1)),
                Cow::Owned(vec![255u8; 4]),
            )))
        };
        let tile = atlas
            .get_or_insert_with(
                &rgpui::AtlasKey::Image(rgpui::RenderImageParams {
                    image_id: rgpui::ImageId(9),
                    frame_index: 0,
                }),
                &mut build,
            )
            .unwrap()
            .unwrap();
        let mask = text_grid_mask(60.0, 60.0);
        let mut scene = rgpui::Scene::default();
        scene.insert_primitive(rgpui::PolychromeSprite {
            order: 0,
            pad: 0,
            grayscale: false,
            opacity: 1.0,
            bounds: rgpui::Bounds {
                origin: rgpui::Point::new(rgpui::ScaledPixels(0.0), rgpui::ScaledPixels(0.0)),
                size: rgpui::size(rgpui::ScaledPixels(60.0), rgpui::ScaledPixels(60.0)),
            },
            content_mask: mask,
            corner_radii: Default::default(),
            tile,
            transformation: rgpui::TransformationMatrix::unit(),
            tint_padding: [0; 2],
            tint: [1.0; 4],
        });
        // 更晚绘制的不透明浮层（如弹出菜单）盖住 col 2..4、row 1..2。
        let mut overlay = text_grid_quad(
            rgpui::Bounds {
                origin: rgpui::Point::new(rgpui::ScaledPixels(20.0), rgpui::ScaledPixels(20.0)),
                size: rgpui::size(rgpui::ScaledPixels(20.0), rgpui::ScaledPixels(20.0)),
            },
            rgpui::hsla(0.0, 0.0, 1.0, 1.0),
            mask,
        );
        overlay.order = 1;
        scene.insert_primitive(overlay);

        let rects = image_sprite_rects(&scene, &atlas, 6, 3, 10, 20);
        let covered = |rect: &crate::terminal::ImageRect, col: usize, row: usize| {
            col >= rect.x0 as usize
                && col < rect.x1 as usize
                && row >= rect.y0 as usize
                && row < rect.y1 as usize
        };
        for row in 0..3 {
            for col in 0..6 {
                let expected = !(row == 1 && (2..4).contains(&col));
                assert_eq!(
                    rects.iter().any(|r| covered(r, col, row)),
                    expected,
                    "格 ({col},{row}) 的 Sixel 可见性应遵守浮层遮挡"
                );
            }
        }
    }
}

/// 待放置的字形（已反查出字符）。
#[derive(Clone)]
struct Glyph {
    text: String,
    x: f32,
    y: f32,
    fg: [u8; 3],
    style: GlyphStyle,
    /// 精灵的 content_mask 可见矩形；格子完全落在蒙版外时不得输出（滚动裁剪）。
    mask: Option<(f32, f32, f32, f32)>,
    /// 绘制顺序：被更晚绘制的不透明图元盖住的字形不得漏到上层（如右键菜单）。
    order: rgpui::DrawOrder,
}

/// 字符层的小型几何标记（列表圆点/方点、空心圆环等）。
///
/// 这些图元远小于一个字符格：若按整格背景填色，一个 5px 圆点会把 10×20 的格子
/// 整个染黑成方块；若走边框字符又会退化成残缺的 box-drawing。这里记下近似字形，
/// 在字符层用 `•` / `▪` / `◦` 居中表达，前景色由调用方与格底色混合。
#[derive(Clone, Copy)]
struct MarkerGlyph {
    ch: char,
    col: usize,
    row: usize,
    color: [u8; 3],
    alpha: f32,
    order: rgpui::DrawOrder,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MarkerKind {
    Filled,
    Hollow,
}

/// 判断 Quad 是否是亚格精度的列表标记，并给出近似字符与颜色。
///
/// 只接管明显小于一格的近方形/圆形图元；光标竖条、复选框（≥1 格）、按钮等
/// 继续走既有整格背景/边框路径，避免影响正文排版与交互控件。
fn marker_shape(
    quad: &rgpui::Quad,
    cell_w: usize,
    cell_h: usize,
) -> Option<(MarkerKind, char, [u8; 3], f32)> {
    // 完全被 content_mask 裁掉的图元不产生标记。
    visible_quad_rect(quad)?;
    let w = quad.bounds.size.width.as_f32();
    let h = quad.bounds.size.height.as_f32();
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let cw = cell_w.max(1) as f32;
    let ch = cell_h.max(1) as f32;
    if w > cw * 0.75 || h > ch * 0.75 {
        return None;
    }
    let aspect = w / h;
    if !(0.5..=2.0).contains(&aspect) {
        return None;
    }
    let radius = quad
        .corner_radii
        .top_left
        .as_f32()
        .max(quad.corner_radii.top_right.as_f32())
        .max(quad.corner_radii.bottom_left.as_f32())
        .max(quad.corner_radii.bottom_right.as_f32());
    let circular = radius >= w.min(h) * 0.35;
    let border = quad.border_widths.top.as_f32()
        + quad.border_widths.right.as_f32()
        + quad.border_widths.bottom.as_f32()
        + quad.border_widths.left.as_f32();
    if let Some(rgba) = PaintBackground::parse(&quad.background).and_then(|bg| bg.solid_color())
        && rgba[3] > 0.0
    {
        let ch = if circular {
            '•'
        } else if w >= cw * 0.55 {
            '■'
        } else {
            '▪'
        };
        return Some((
            MarkerKind::Filled,
            ch,
            to_u8(Rgba {
                r: rgba[0],
                g: rgba[1],
                b: rgba[2],
                a: rgba[3],
            }),
            rgba[3].clamp(0.0, 1.0),
        ));
    }
    if border > 0.0 && circular {
        let rgba = quad.border_color.to_rgb();
        if rgba.a > 0.0 {
            return Some((MarkerKind::Hollow, '◦', to_u8(rgba), rgba.a.clamp(0.0, 1.0)));
        }
    }
    None
}

/// 图元中心落在哪个字符格。
fn marker_cell(
    quad: &rgpui::Quad,
    cell_w: usize,
    cell_h: usize,
    cols: usize,
    rows: usize,
) -> Option<(usize, usize)> {
    let cx = quad.bounds.origin.x.as_f32() + quad.bounds.size.width.as_f32() / 2.0;
    let cy = quad.bounds.origin.y.as_f32() + quad.bounds.size.height.as_f32() / 2.0;
    let col = (cx.max(0.0) / cell_w.max(1) as f32) as usize;
    let row = (cy.max(0.0) / cell_h.max(1) as f32) as usize;
    (col < cols && row < rows).then_some((col, row))
}

/// 字符层的小型圆角方框（如任务列表复选框）。
///
/// 复选框在桌面端是 14px 左右的圆角方框 + 可选 `✓` 字形；直接映射到字符格会变成
/// 整格色块/残缺边框。字符层改为输出 `☐` / `☑`：方框内的 `✓` 字形被吸收并置为选中态。
#[derive(Clone, Copy)]
struct CheckBoxGlyph {
    col: usize,
    row: usize,
    rect: (f32, f32, f32, f32),
    border: [u8; 3],
    border_alpha: f32,
    fill: [u8; 3],
    fill_alpha: f32,
    checked: bool,
    order: rgpui::DrawOrder,
}

/// 复选框的几何判定：14px 左右的圆角方框（宽约 1.15~1.95 格、高约半格到一格）。
///
/// gpui 可能把背景填充与边框拆成两个同 bounds 的 Quad，因此这里只判形状，
/// 由 [`collect_checkboxes`] 汇总同一矩形的填充与边框，两者齐全才认定为复选框。
fn checkbox_geometry(
    quad: &rgpui::Quad,
    cell_w: usize,
    cell_h: usize,
) -> Option<(f32, f32, f32, f32)> {
    visible_quad_rect(quad)?;
    let left = quad.bounds.origin.x.as_f32();
    let top = quad.bounds.origin.y.as_f32();
    let w = quad.bounds.size.width.as_f32();
    let h = quad.bounds.size.height.as_f32();
    let cw = cell_w.max(1) as f32;
    let ch = cell_h.max(1) as f32;
    if !(cw * 1.15..=cw * 1.95).contains(&w) || !(ch * 0.5..=ch * 1.0).contains(&h) {
        return None;
    }
    let aspect = w / h;
    if !(0.8..=1.25).contains(&aspect) {
        return None;
    }
    let corner = quad
        .corner_radii
        .top_left
        .as_f32()
        .min(quad.corner_radii.top_right.as_f32())
        .min(quad.corner_radii.bottom_left.as_f32())
        .min(quad.corner_radii.bottom_right.as_f32());
    if corner < w.min(h) * 0.08 || corner > w.min(h) * 0.45 {
        return None;
    }
    Some((left, top, left + w, top + h))
}

fn rects_match(a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)) -> bool {
    (a.0 - b.0).abs() <= 1.0
        && (a.1 - b.1).abs() <= 1.0
        && (a.2 - b.2).abs() <= 1.0
        && (a.3 - b.3).abs() <= 1.0
}

/// 扫描 Scene 中成对的「填充 Quad + 边框 Quad」，确认为复选框并汇总其颜色。
fn collect_checkboxes(
    scene: &Scene,
    cell_w: usize,
    cell_h: usize,
    cols: usize,
    rows: usize,
) -> Vec<CheckBoxGlyph> {
    struct Candidate {
        rect: (f32, f32, f32, f32),
        fill: Option<([u8; 3], f32)>,
        border: Option<([u8; 3], f32)>,
        order: rgpui::DrawOrder,
    }
    let mut candidates: Vec<Candidate> = Vec::new();
    for batch in scene.batches() {
        if let rgpui::PrimitiveBatch::Quads(range) = batch {
            for quad in &scene.quads[range] {
                let Some(rect) = checkbox_geometry(quad, cell_w, cell_h) else {
                    continue;
                };
                let index = candidates
                    .iter()
                    .position(|candidate| rects_match(candidate.rect, rect));
                let index = match index {
                    Some(index) => index,
                    None => {
                        candidates.push(Candidate {
                            rect,
                            fill: None,
                            border: None,
                            order: quad.order,
                        });
                        candidates.len() - 1
                    }
                };
                let candidate = &mut candidates[index];
                candidate.order = candidate.order.max(quad.order);
                if let Some(rgba) =
                    PaintBackground::parse(&quad.background).and_then(|bg| bg.solid_color())
                    && rgba[3] > 0.0
                {
                    candidate.fill = Some((
                        to_u8(Rgba {
                            r: rgba[0],
                            g: rgba[1],
                            b: rgba[2],
                            a: rgba[3],
                        }),
                        rgba[3].clamp(0.0, 1.0),
                    ));
                }
                let border_width = quad.border_widths.top.as_f32()
                    + quad.border_widths.right.as_f32()
                    + quad.border_widths.bottom.as_f32()
                    + quad.border_widths.left.as_f32();
                let border = quad.border_color.to_rgb();
                if border_width > 0.0 && border.a > 0.0 {
                    candidate.border = Some((to_u8(border), border.a.clamp(0.0, 1.0)));
                }
            }
        }
    }
    candidates
        .into_iter()
        .filter_map(|candidate| {
            let (fill, fill_alpha) = candidate.fill?;
            let (border, border_alpha) = candidate.border?;
            let col = (candidate.rect.0.max(0.0) / cell_w.max(1) as f32) as usize;
            let row = (candidate.rect.1.max(0.0) / cell_h.max(1) as f32) as usize;
            (col < cols && row < rows).then_some(CheckBoxGlyph {
                col,
                row,
                rect: candidate.rect,
                border,
                border_alpha,
                fill,
                fill_alpha,
                checked: false,
                order: candidate.order,
            })
        })
        .collect()
}

/// 这个 Quad 是否属于已确认的复选框（背景/边框都要让位给 ☐/☑）。
fn is_checkbox_quad(
    quad: &rgpui::Quad,
    checkboxes: &[CheckBoxGlyph],
    cell_w: usize,
    cell_h: usize,
) -> bool {
    checkbox_geometry(quad, cell_w, cell_h).is_some_and(|rect| {
        checkboxes
            .iter()
            .any(|checkbox| rects_match(checkbox.rect, rect))
    })
}

fn visible_mask(mask: &rgpui::ContentMask<rgpui::ScaledPixels>) -> Option<(f32, f32, f32, f32)> {
    let w = mask.bounds.size.width.as_f32();
    let h = mask.bounds.size.height.as_f32();
    (w > 0.0 && h > 0.0).then(|| {
        let left = mask.bounds.origin.x.as_f32();
        let top = mask.bounds.origin.y.as_f32();
        (left, top, left + w, top + h)
    })
}

/// 把 Scene 还原为字符帧。
/// 文本栅格化的网格参数，避免位置参数过多。
#[derive(Clone, Copy)]
pub(crate) struct TextGridConfig {
    pub(crate) cols: usize,
    pub(crate) rows: usize,
    pub(crate) cell_w: usize,
    pub(crate) cell_h: usize,
    /// Text 模式为 true（字符层用 SGR 4 表达下划线）；Hybrid 为 false（图形层已画）。
    pub(crate) include_underlines: bool,
    /// Text 模式为 true（字符层用 box-drawing 近似 Quad 边框）；Hybrid 为 false（图形层已画）。
    pub(crate) include_borders: bool,
    /// Text 模式为 true（字符层按格中心近似 Shadows）；Hybrid 为 false（图形层已画）。
    pub(crate) include_shadows: bool,
}

const ARM_LEFT: u8 = 1;
const ARM_RIGHT: u8 = 2;
const ARM_UP: u8 = 4;
const ARM_DOWN: u8 = 8;

#[derive(Clone, Copy)]
struct BorderPaint {
    color: [u8; 3],
    alpha: f32,
    dashed: bool,
    order: rgpui::DrawOrder,
}

#[derive(Clone, Copy)]
struct CellBorder {
    arms: u8,
    color: [u8; 3],
    alpha: f32,
    dashed: bool,
}

impl Default for CellBorder {
    fn default() -> Self {
        Self {
            arms: 0,
            color: [0, 0, 0],
            alpha: 0.0,
            dashed: false,
        }
    }
}

/// 把 Quad 四条边框带映射到字符格，并用连接方向位合并角落/交叉。
///
/// `full_range` 是整条边在未裁剪轴上的完整格范围，用于判断连接方向（角落/虚线
/// 片段不能因为 mask 裁剪就丢掉朝向盒内的臂）；`target` 是本次真正可见的格子矩形。
fn mark_border_strip(
    borders: &mut [CellBorder],
    cols: usize,
    occluders: &[Option<rgpui::DrawOrder>],
    full_range: (usize, usize),
    target: (usize, usize, usize, usize),
    horizontal_line: bool,
    paint: BorderPaint,
) {
    let (x0, x1, y0, y1) = target;
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let (full_start, full_end) = full_range;
    for row in y0..y1 {
        for col in x0..x1 {
            let arms = if horizontal_line {
                let mut arms = 0;
                if col > full_start {
                    arms |= ARM_LEFT;
                }
                if col + 1 < full_end {
                    arms |= ARM_RIGHT;
                }
                if full_start + 1 == full_end {
                    arms |= ARM_LEFT | ARM_RIGHT;
                }
                arms
            } else {
                let mut arms = 0;
                if row > full_start {
                    arms |= ARM_UP;
                }
                if row + 1 < full_end {
                    arms |= ARM_DOWN;
                }
                if full_start + 1 == full_end {
                    arms |= ARM_UP | ARM_DOWN;
                }
                arms
            };
            if is_occluded(occluders, cols, row, col, paint.order) {
                continue;
            }
            let cell = &mut borders[row * cols + col];
            cell.arms |= arms;
            cell.color = paint.color;
            cell.alpha = paint.alpha;
            cell.dashed = paint.dashed;
        }
    }
}

fn border_glyph(arms: u8, dashed: bool) -> Option<char> {
    let straight_h = if dashed { '┄' } else { '─' };
    let straight_v = if dashed { '┆' } else { '│' };
    let glyph = if arms == (ARM_LEFT | ARM_RIGHT) {
        straight_h
    } else if arms == (ARM_UP | ARM_DOWN) {
        straight_v
    } else if arms == (ARM_RIGHT | ARM_DOWN) {
        '┌'
    } else if arms == (ARM_LEFT | ARM_DOWN) {
        '┐'
    } else if arms == (ARM_RIGHT | ARM_UP) {
        '└'
    } else if arms == (ARM_LEFT | ARM_UP) {
        '┘'
    } else if arms == (ARM_LEFT | ARM_RIGHT | ARM_DOWN) {
        '┬'
    } else if arms == (ARM_LEFT | ARM_RIGHT | ARM_UP) {
        '┴'
    } else if arms == (ARM_UP | ARM_DOWN | ARM_RIGHT) {
        '├'
    } else if arms == (ARM_UP | ARM_DOWN | ARM_LEFT) {
        '┤'
    } else if arms == (ARM_LEFT | ARM_RIGHT | ARM_UP | ARM_DOWN) {
        '┼'
    } else if arms & (ARM_LEFT | ARM_RIGHT) != 0 {
        straight_h
    } else if arms & (ARM_UP | ARM_DOWN) != 0 {
        straight_v
    } else {
        return None;
    };
    Some(glyph)
}

/// 返回 Quad 经 content_mask 裁剪后的可见像素矩形 `(left, top, right, bottom)`。
fn visible_quad_rect(quad: &rgpui::Quad) -> Option<(f32, f32, f32, f32)> {
    let mut left = quad.bounds.origin.x.as_f32();
    let mut top = quad.bounds.origin.y.as_f32();
    let mut right = left + quad.bounds.size.width.as_f32();
    let mut bottom = top + quad.bounds.size.height.as_f32();
    let mask = &quad.content_mask.bounds;
    let mask_w = mask.size.width.as_f32();
    let mask_h = mask.size.height.as_f32();
    if mask_w > 0.0 && mask_h > 0.0 {
        let mask_left = mask.origin.x.as_f32();
        let mask_top = mask.origin.y.as_f32();
        left = left.max(mask_left);
        top = top.max(mask_top);
        right = right.min(mask_left + mask_w);
        bottom = bottom.min(mask_top + mask_h);
    }
    (right > left && bottom > top).then_some((left, top, right, bottom))
}

fn visible_shadow_rect(shadow: &rgpui::Shadow) -> Option<(f32, f32, f32, f32)> {
    let mut left = shadow.bounds.origin.x.as_f32();
    let mut top = shadow.bounds.origin.y.as_f32();
    let mut right = left + shadow.bounds.size.width.as_f32();
    let mut bottom = top + shadow.bounds.size.height.as_f32();
    let mask = &shadow.content_mask.bounds;
    let mask_w = mask.size.width.as_f32();
    let mask_h = mask.size.height.as_f32();
    if mask_w > 0.0 && mask_h > 0.0 {
        let mask_left = mask.origin.x.as_f32();
        let mask_top = mask.origin.y.as_f32();
        left = left.max(mask_left);
        top = top.max(mask_top);
        right = right.min(mask_left + mask_w);
        bottom = bottom.min(mask_top + mask_h);
    }
    (right > left && bottom > top).then_some((left, top, right, bottom))
}

fn pen_origin(
    atlas: &TuiAtlas,
    text_system: &TuiTextSystem,
    tile: &rgpui::AtlasTile,
    bounds_origin: rgpui::Point<rgpui::ScaledPixels>,
) -> (f32, f32) {
    let offset = atlas
        .params_for_tile(tile)
        .map(|params| text_system.raster_origin_for(&params))
        .unwrap_or([0.0, 0.0]);
    (
        bounds_origin.x.as_f32() - offset[0],
        bounds_origin.y.as_f32() - offset[1],
    )
}

/// 收集每格「最晚覆盖它的不透明 Quad」绘制序。
///
/// 字符层把背景和文字分开画：所有 Quad 先把格子底色铺好，文字再统一反查落格。
/// 但真实绘制是图元按 order 依次画——上层不透明面板（如右键菜单）会盖住下层文字。
/// 这里记录遮挡顺序，后续字形/边框/标记只保留绘制序晚于遮挡层的那些，避免下层
/// 日志文字从菜单里透出来（文本层没有像素遮挡，背景色块本身压不住下层字形）。
fn collect_occluders(
    scene: &Scene,
    cell_w: usize,
    cell_h: usize,
    cols: usize,
    rows: usize,
    include_borders: bool,
) -> Vec<Option<rgpui::DrawOrder>> {
    let cell_w_f = cell_w.max(1) as f32;
    let cell_h_f = cell_h.max(1) as f32;
    let mut occluders = vec![None; cols * rows];
    for batch in scene.batches() {
        let rgpui::PrimitiveBatch::Quads(range) = batch else {
            continue;
        };
        for quad in &scene.quads[range] {
            if include_borders
                && (marker_shape(quad, cell_w, cell_h).is_some()
                    || checkbox_geometry(quad, cell_w, cell_h).is_some())
            {
                continue;
            }
            let Some(background) = PaintBackground::parse(&quad.background) else {
                continue;
            };
            let Some(color) = background.solid_color() else {
                continue;
            };
            if color[3].clamp(0.0, 1.0) < 1.0 - 1e-3 {
                continue;
            }
            let mut left = quad.bounds.origin.x.as_f32();
            let mut top = quad.bounds.origin.y.as_f32();
            let mut right = left + quad.bounds.size.width.as_f32();
            let mut bottom = top + quad.bounds.size.height.as_f32();
            let mask = &quad.content_mask.bounds;
            let mask_w = mask.size.width.as_f32();
            let mask_h = mask.size.height.as_f32();
            if mask_w > 0.0 && mask_h > 0.0 {
                let mask_left = mask.origin.x.as_f32();
                let mask_top = mask.origin.y.as_f32();
                left = left.max(mask_left);
                top = top.max(mask_top);
                right = right.min(mask_left + mask_w);
                bottom = bottom.min(mask_top + mask_h);
                if right <= left || bottom <= top {
                    continue;
                }
            }
            // 带圆角的 Quad 在 `Window::insert_quad` 里会被拆成「内部 + 四条细边带」，
            // 边带只是 1~4px 的圆角/边框着色区域，不能代表整格遮挡——否则会把同一
            // 字符格里的上层文字误判成被盖住。只认尺寸至少接近一格的整块背景。
            if right - left < cell_w_f * 0.75 || bottom - top < cell_h_f * 0.75 {
                continue;
            }
            let (x0, x1) = snapped_cell_range(left, right - left, cell_w, cols);
            let (y0, y1) = snapped_cell_range(top, bottom - top, cell_h, rows);
            for row in y0..y1 {
                for col in x0..x1 {
                    let slot = &mut occluders[row * cols + col];
                    if slot.is_none_or(|order| quad.order > order) {
                        *slot = Some(quad.order);
                    }
                }
            }
        }
    }
    occluders
}

/// 该格是否被绘制序更晚的不透明 Quad 完全遮住（下层字形不得漏出）。
fn is_occluded(
    occluders: &[Option<rgpui::DrawOrder>],
    cols: usize,
    row: usize,
    col: usize,
    order: rgpui::DrawOrder,
) -> bool {
    occluders
        .get(row * cols + col)
        .copied()
        .flatten()
        .is_some_and(|occluder| occluder > order)
}

pub(crate) fn rasterize_text(
    scene: &Scene,
    atlas: &TuiAtlas,
    text_system: &TuiTextSystem,
    config: TextGridConfig,
) -> CharGrid {
    let braille = std::env::var("RGPUI_TUI_IMAGE_MODE")
        .map(|mode| mode.eq_ignore_ascii_case("braille"))
        .unwrap_or(false);
    rasterize_text_with_image_mode(scene, atlas, text_system, config, braille)
}

#[cfg_attr(not(test), allow(dead_code))]
fn rasterize_text_with_image_mode(
    scene: &Scene,
    atlas: &TuiAtlas,
    text_system: &TuiTextSystem,
    config: TextGridConfig,
    braille: bool,
) -> CharGrid {
    let TextGridConfig {
        cols,
        rows,
        cell_w,
        cell_h,
        include_underlines,
        include_borders,
        include_shadows,
    } = config;
    let mut grid = CharGrid::new(cols, rows, [16, 18, 24]);
    let mut markers: Vec<MarkerGlyph> = Vec::new();
    let mut checkboxes = if include_borders {
        collect_checkboxes(scene, cell_w, cell_h, cols, rows)
    } else {
        Vec::new()
    };
    let occluders = collect_occluders(scene, cell_w, cell_h, cols, rows, include_borders);

    // 1. Quad 层：填充背景色（按 content_mask 裁剪并按 alpha 混合到当前格底色）。
    //    非纯色背景按格子中心采样；字符层没有像素精度，渐变/棋盘格只表达近似色。
    let cell_w_f = cell_w.max(1) as f32;
    let cell_h_f = cell_h.max(1) as f32;
    for batch in scene.batches() {
        if let rgpui::PrimitiveBatch::Quads(range) = batch {
            for quad in &scene.quads[range] {
                // 小型实心标记（列表圆点/方点）不整格铺底，改为居中近似字符。
                if include_borders
                    && let Some((MarkerKind::Filled, ch, color, alpha)) =
                        marker_shape(quad, cell_w, cell_h)
                {
                    if let Some((col, row)) = marker_cell(quad, cell_w, cell_h, cols, rows) {
                        markers.push(MarkerGlyph {
                            ch,
                            col,
                            row,
                            color,
                            alpha,
                            order: quad.order,
                        });
                    }
                    continue;
                }
                // 小型圆角方框（复选框）不整格铺底，稍后统一输出 ☐/☑。
                if include_borders && is_checkbox_quad(quad, &checkboxes, cell_w, cell_h) {
                    continue;
                }
                let Some(background) = PaintBackground::parse(&quad.background) else {
                    continue;
                };
                let bounds_origin = [quad.bounds.origin.x.as_f32(), quad.bounds.origin.y.as_f32()];
                let bounds_size = [
                    quad.bounds.size.width.as_f32(),
                    quad.bounds.size.height.as_f32(),
                ];
                let mut left = bounds_origin[0];
                let mut top = bounds_origin[1];
                let mut right = left + bounds_size[0];
                let mut bottom = top + bounds_size[1];
                let mask = &quad.content_mask.bounds;
                let mask_w = mask.size.width.as_f32();
                let mask_h = mask.size.height.as_f32();
                if mask_w > 0.0 && mask_h > 0.0 {
                    let mask_left = mask.origin.x.as_f32();
                    let mask_top = mask.origin.y.as_f32();
                    left = left.max(mask_left);
                    top = top.max(mask_top);
                    right = right.min(mask_left + mask_w);
                    bottom = bottom.min(mask_top + mask_h);
                    if right <= left || bottom <= top {
                        continue;
                    }
                }
                let (x0, x1) = snapped_cell_range(left, right - left, cell_w, cols);
                let (y0, y1) = snapped_cell_range(top, bottom - top, cell_h, rows);
                if let Some(color) = background.solid_color() {
                    let alpha = color[3].clamp(0.0, 1.0);
                    if alpha <= 0.0 {
                        continue;
                    }
                    let rgb = to_u8(Rgba {
                        r: color[0],
                        g: color[1],
                        b: color[2],
                        a: color[3],
                    });
                    for row in y0..y1 {
                        for col in x0..x1 {
                            blend_cell_bg(&mut grid, cols, row, col, rgb, alpha);
                        }
                    }
                } else {
                    for row in y0..y1 {
                        let center_y = (row as f32 + 0.5) * cell_h_f;
                        for col in x0..x1 {
                            let center_x = (col as f32 + 0.5) * cell_w_f;
                            let color =
                                background.sample([center_x, center_y], bounds_origin, bounds_size);
                            let alpha = color[3].clamp(0.0, 1.0);
                            if alpha <= 0.0 {
                                continue;
                            }
                            let rgb = to_u8(Rgba {
                                r: color[0],
                                g: color[1],
                                b: color[2],
                                a: color[3],
                            });
                            blend_cell_bg(&mut grid, cols, row, col, rgb, alpha);
                        }
                    }
                }
            }
        }
    }

    // 1a. Shadow 图元：Text 模式没有像素层，按格子中心采样阴影 SDF/高斯模糊
    //     覆盖率并混入格底色；Hybrid 图形层会画真实阴影，不重复叠加。
    if include_shadows {
        for batch in scene.batches() {
            if let rgpui::PrimitiveBatch::Shadows(range) = batch {
                for shadow in &scene.shadows[range] {
                    let rgba = shadow.color.to_rgb();
                    let color_alpha = rgba.a.clamp(0.0, 1.0);
                    if color_alpha <= 0.0 {
                        continue;
                    }
                    let Some((left, top, right, bottom)) = visible_shadow_rect(shadow) else {
                        continue;
                    };
                    let (x0, x1) = cell_range(left, right - left, cell_w, cols);
                    let (y0, y1) = cell_range(top, bottom - top, cell_h, rows);
                    let rgb = to_u8(rgba);
                    for row in y0..y1 {
                        let center_y = (row as f32 + 0.5) * cell_h_f;
                        if center_y < top || center_y >= bottom {
                            continue;
                        }
                        for col in x0..x1 {
                            let center_x = (col as f32 + 0.5) * cell_w_f;
                            if center_x < left || center_x >= right {
                                continue;
                            }
                            let alpha = (crate::raster::shadow_alpha(shadow, [center_x, center_y])
                                * color_alpha)
                                .clamp(0.0, 1.0);
                            if alpha <= 0.0 {
                                continue;
                            }
                            blend_cell_bg(&mut grid, cols, row, col, rgb, alpha);
                        }
                    }
                }
            }
        }
    }

    // 1b. Quad 边框：Text 模式没有像素层，用 box-drawing 字符近似表达边框；
    //     Hybrid 图形层会画真实像素边框，不重复输出。字符层只保留边框所在格，
    //     圆角/变换/混合模式按轴对齐边框降级，虚线用虚线连接符近似。
    if include_borders {
        let mut borders = vec![CellBorder::default(); cols * rows];
        for batch in scene.batches() {
            if let rgpui::PrimitiveBatch::Quads(range) = batch {
                for quad in &scene.quads[range] {
                    // 小型空心圆环（如二级列表符号）用 `◦` 表达，不走残缺的
                    // box-drawing 拼接；实心标记在背景层已处理，这里一并跳过。
                    if let Some((kind, ch, color, alpha)) = marker_shape(quad, cell_w, cell_h) {
                        if kind == MarkerKind::Hollow
                            && let Some((col, row)) = marker_cell(quad, cell_w, cell_h, cols, rows)
                        {
                            markers.push(MarkerGlyph {
                                ch,
                                col,
                                row,
                                color,
                                alpha,
                                order: quad.order,
                            });
                        }
                        continue;
                    }
                    // 复选框方框本身由 ☐/☑ 表达，不再拼 box-drawing。
                    if is_checkbox_quad(quad, &checkboxes, cell_w, cell_h) {
                        continue;
                    }
                    let w_t = quad.border_widths.top.as_f32();
                    let w_r = quad.border_widths.right.as_f32();
                    let w_b = quad.border_widths.bottom.as_f32();
                    let w_l = quad.border_widths.left.as_f32();
                    if w_t <= 0.0 && w_r <= 0.0 && w_b <= 0.0 && w_l <= 0.0 {
                        continue;
                    }
                    let border = quad.border_color.to_rgb();
                    let alpha = border.a.clamp(0.0, 1.0);
                    if alpha <= 0.0 {
                        continue;
                    }
                    let Some((vis_left, vis_top, vis_right, vis_bottom)) = visible_quad_rect(quad)
                    else {
                        continue;
                    };
                    let rgb = to_u8(border);
                    let dashed = matches!(quad.border_style, rgpui::BorderStyle::Dashed);
                    let q_left = quad.bounds.origin.x.as_f32();
                    let q_top = quad.bounds.origin.y.as_f32();
                    let q_right = q_left + quad.bounds.size.width.as_f32();
                    let q_bottom = q_top + quad.bounds.size.height.as_f32();
                    // 文本层只能整格表达边框：四边吸附到 Quad 覆盖字符格的
                    // 外沿（顶/底取首末行，左/右取首末列）。若按 1px 像素带所在
                    // 格去画，边框落在字符格内的位置会随元素坐标相位变化，同一
                    // 尺寸的元素会时而是 2 行框、时而少一边，或四边挤进同一格
                    // 拼成 ├─┤。
                    let (qx0, qx1) = cell_range(q_left, q_right - q_left, cell_w, cols);
                    let (qy0, qy1) = cell_range(q_top, q_bottom - q_top, cell_h, rows);
                    let (vis_x0, vis_x1) = cell_range(vis_left, vis_right - vis_left, cell_w, cols);
                    let (vis_y0, vis_y1) = cell_range(vis_top, vis_bottom - vis_top, cell_h, rows);
                    let (x0, x1) = (vis_x0.max(qx0), vis_x1.min(qx1));
                    let (y0, y1) = (vis_y0.max(qy0), vis_y1.min(qy1));
                    if x0 >= x1 || y0 >= y1 {
                        continue;
                    }
                    let paint = BorderPaint {
                        color: rgb,
                        alpha,
                        dashed,
                        order: quad.order,
                    };
                    // 只有边带在可见区里仍然露出时才画这一边（滚动裁剪后不能凭空补边）。
                    let top_visible = w_t > 0.0 && (q_top + w_t) > vis_top && q_top < vis_bottom;
                    let bottom_visible =
                        w_b > 0.0 && q_bottom > vis_top && (q_bottom - w_b) < vis_bottom;
                    let left_visible = w_l > 0.0 && (q_left + w_l) > vis_left && q_left < vis_right;
                    let right_visible =
                        w_r > 0.0 && q_right > vis_left && (q_right - w_r) < vis_right;
                    let horizontal = top_visible || bottom_visible;
                    let vertical = left_visible || right_visible;
                    let one_row = qy1.saturating_sub(qy0) <= 1;
                    let one_col = qx1.saturating_sub(qx0) <= 1;
                    // 只有 1 行高时上下边落在同一行、只有 1 列宽时左右边落在同一列；
                    // 若两轴都画会拼出 ├ / ┤，让存在边框的那一轴独占。
                    let (draw_horizontal, draw_vertical) = if one_row {
                        (horizontal, !horizontal && vertical)
                    } else if one_col {
                        (horizontal && !vertical, vertical)
                    } else {
                        (true, true)
                    };
                    if draw_horizontal {
                        let paint_h = |borders: &mut [CellBorder], row: usize| {
                            mark_border_strip(
                                borders,
                                cols,
                                &occluders,
                                (qx0, qx1),
                                (x0, x1, row, row + 1),
                                true,
                                paint,
                            );
                        };
                        if top_visible {
                            paint_h(&mut borders, qy0);
                        }
                        if bottom_visible && !(one_row && top_visible) {
                            let row = if one_row { qy0 } else { qy1 - 1 };
                            paint_h(&mut borders, row);
                        }
                    }
                    if draw_vertical {
                        let paint_v = |borders: &mut [CellBorder], col: usize| {
                            mark_border_strip(
                                borders,
                                cols,
                                &occluders,
                                (qy0, qy1),
                                (col, col + 1, y0, y1),
                                false,
                                paint,
                            );
                        };
                        if left_visible {
                            paint_v(&mut borders, qx0);
                        }
                        if right_visible && !(one_col && left_visible) {
                            let col = if one_col { qx0 } else { qx1 - 1 };
                            paint_v(&mut borders, col);
                        }
                    }
                }
            }
        }
        // 相邻的水平边框段在字符网格上相连（例如并排表格单元格各自的顶边框）：
        // 接缝两侧都有水平臂时补上相对的臂，避免用字符网格把相邻的线断成两个角。
        for row in 0..rows {
            for col in 0..cols.saturating_sub(1) {
                let left = borders[row * cols + col];
                let right = borders[row * cols + col + 1];
                let left_h = left.arms & (ARM_LEFT | ARM_RIGHT) != 0;
                let right_h = right.arms & (ARM_LEFT | ARM_RIGHT) != 0;
                if left_h && right_h {
                    borders[row * cols + col].arms |= ARM_RIGHT;
                    borders[row * cols + col + 1].arms |= ARM_LEFT;
                }
            }
        }
        // 相邻的垂直边框段在字符网格上相连（例如表格某行底框线与下一行单元格竖边）：
        // 上方格只有向上臂、下方格有竖边时补下臂，反方向同理。只补被水平线截断的
        // 那一侧（缺臂的一侧），避免把上下相邻盒子的普通圆角连成十字。
        for row in 0..rows.saturating_sub(1) {
            for col in 0..cols {
                let top = borders[row * cols + col];
                let bottom = borders[(row + 1) * cols + col];
                let top_v = top.arms & (ARM_UP | ARM_DOWN) != 0;
                let bottom_v = bottom.arms & (ARM_UP | ARM_DOWN) != 0;
                if top.arms & ARM_UP != 0 && top.arms & ARM_DOWN == 0 && bottom_v {
                    borders[row * cols + col].arms |= ARM_DOWN;
                }
                if bottom.arms & ARM_DOWN != 0 && bottom.arms & ARM_UP == 0 && top_v {
                    borders[(row + 1) * cols + col].arms |= ARM_UP;
                }
            }
        }
        for row in 0..rows {
            for col in 0..cols {
                let border = borders[row * cols + col];
                let Some(ch) = border_glyph(border.arms, border.dashed) else {
                    continue;
                };
                let bg = grid.cells[row * cols + col].bg;
                let fg = blend_rgb(border.color, bg, border.alpha);
                let mut encoded = [0u8; 4];
                let text = ch.encode_utf8(&mut encoded);
                grid.put_text(col, row, text, fg, GlyphStyle::default());
            }
        }
        // 1b'. 位图/SVG 精灵按 Braille/半块字符近似落在边框之上、字形之下：
        //      边框仍清晰，后续文字层也能正常覆盖图片。
        paint_halfblock_sprites(
            &mut grid, scene, atlas, &occluders, cols, rows, cell_w, cell_h, braille,
        );
    }

    // 1c. Underline 图元：Text 模式没有像素层，必须在字符层用 SGR 4 表达；
    //     Hybrid 模式图形层已经画了下划线，这里不再叠加。
    if include_underlines {
        for batch in scene.batches() {
            if let rgpui::PrimitiveBatch::Underlines(range) = batch {
                for underline in &scene.underlines[range] {
                    let (x0, x1) = cell_range(
                        underline.bounds.origin.x.as_f32(),
                        underline.bounds.size.width.as_f32(),
                        cell_w,
                        cols,
                    );
                    let (y0, y1) = cell_range(
                        underline.bounds.origin.y.as_f32(),
                        underline.bounds.size.height.as_f32(),
                        cell_h,
                        rows,
                    );
                    for row in y0..y1 {
                        for col in x0..x1 {
                            if is_occluded(&occluders, cols, row, col, underline.order) {
                                continue;
                            }
                            grid.cells[row * cols + col].underline = true;
                        }
                    }
                }
            }
        }
    }

    // 1d. 应用小型几何标记的近似字形：此时背景与边框已就位，用格底色混合前景。
    for marker in markers {
        if is_occluded(&occluders, cols, marker.row, marker.col, marker.order) {
            continue;
        }
        let bg = grid.cells[marker.row * cols + marker.col].bg;
        let fg = blend_rgb(marker.color, bg, marker.alpha);
        let mut encoded = [0u8; 4];
        let text = marker.ch.encode_utf8(&mut encoded);
        grid.put_text(marker.col, marker.row, text, fg, GlyphStyle::default());
    }

    // 2. 收集所有字形，反查字符。灰度与 LCD 亚像素精灵都必须收集：
    //    开启 subpixel 后 Scene 会生成 SubpixelSprite，漏掉会让真字符层空白。
    let mut glyphs: Vec<Glyph> = Vec::new();
    for batch in scene.batches() {
        match batch {
            rgpui::PrimitiveBatch::MonochromeSprites { range, .. } => {
                for sprite in &scene.monochrome_sprites[range] {
                    if let Some(glyph) = atlas.glyph_for_tile(&sprite.tile)
                        && let Some(ch) = text_system.char_for_glyph(glyph)
                    {
                        let (x, y) =
                            pen_origin(atlas, text_system, &sprite.tile, sprite.bounds.origin);
                        glyphs.push(Glyph {
                            text: ch.to_string(),
                            x,
                            y,
                            fg: to_u8(sprite.color.to_rgb()),
                            style: text_system.style_for_glyph(glyph),
                            mask: visible_mask(&sprite.content_mask),
                            order: sprite.order,
                        });
                    }
                }
            }
            rgpui::PrimitiveBatch::SubpixelSprites { range, .. } => {
                for sprite in &scene.subpixel_sprites[range] {
                    if let Some(glyph) = atlas.glyph_for_tile(&sprite.tile)
                        && let Some(ch) = text_system.char_for_glyph(glyph)
                    {
                        let (x, y) =
                            pen_origin(atlas, text_system, &sprite.tile, sprite.bounds.origin);
                        glyphs.push(Glyph {
                            text: ch.to_string(),
                            x,
                            y,
                            fg: to_u8(sprite.color.to_rgb()),
                            style: text_system.style_for_glyph(glyph),
                            mask: visible_mask(&sprite.content_mask),
                            order: sprite.order,
                        });
                    }
                }
            }
            rgpui::PrimitiveBatch::PolychromeSprites { range, .. } => {
                for sprite in &scene.polychrome_sprites[range] {
                    if sprite.opacity <= 0.0 {
                        continue;
                    }
                    let mask = &sprite.content_mask.bounds;
                    let mask_w = mask.size.width.as_f32();
                    let mask_h = mask.size.height.as_f32();
                    if mask_w > 0.0
                        && mask_h > 0.0
                        && !sprite.bounds.intersects(&sprite.content_mask.bounds)
                    {
                        continue;
                    }
                    if let Some(glyph) = atlas.glyph_for_tile(&sprite.tile)
                        && let Some(ch) = text_system.char_for_glyph(glyph)
                    {
                        let (x, y) =
                            pen_origin(atlas, text_system, &sprite.tile, sprite.bounds.origin);
                        glyphs.push(Glyph {
                            text: ch.to_string(),
                            x,
                            y,
                            fg: [255, 255, 255],
                            style: text_system.style_for_glyph(glyph),
                            mask: visible_mask(&sprite.content_mask),
                            order: sprite.order,
                        });
                    }
                }
            }
            _ => {}
        }
    }

    // 复选框内的 ✓ 字形吸收为 ☑ 状态：不单独输出，避免方框里再叠一个勾。
    if !checkboxes.is_empty() {
        let mut kept = Vec::with_capacity(glyphs.len());
        for glyph in glyphs {
            let is_check = matches!(glyph.text.as_str(), "✓" | "✔" | "√");
            if is_check
                && let Some(checkbox) = checkboxes.iter_mut().find(|checkbox| {
                    glyph.x >= checkbox.rect.0 - 2.0
                        && glyph.x <= checkbox.rect.2
                        && glyph.y >= checkbox.rect.1 - 2.0
                        && glyph.y <= checkbox.rect.3 + 4.0
                })
            {
                checkbox.checked = true;
                continue;
            }
            kept.push(glyph);
        }
        glyphs = kept;
    }

    // 3. 按字符格行号分组：不同控件（例如主菜单与子菜单）的文字基线可能相差几个
    //    像素，用「y 差 < cell_h/2」把整行聚在一起会把相邻两行的字形混成一组，
    //    再取组内首个字形的行号落格，导致上一行的字被写到下一行并覆盖下一行文字。
    //    字符格终端中同一视觉行的字形基线必然落在同一字符格内，直接按 y/cell_h
    //    分组即可保证每组的落格行号与字形自身一致。
    glyphs.sort_by(|a, b| {
        a.y.partial_cmp(&b.y)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal))
    });
    let mut lines: Vec<(usize, Vec<Glyph>)> = Vec::new();
    for glyph in glyphs {
        let row = (glyph.y.max(0.0) / cell_h.max(1) as f32) as usize;
        if let Some((line_row, line)) = lines.last_mut()
            && *line_row == row
        {
            line.push(glyph);
        } else {
            lines.push((row, vec![glyph]));
        }
    }
    lines.sort_by_key(|(row, _)| *row);

    // 4. 同一 x 上的字形属于一个字素簇（组合符、旗标、ZWJ emoji）。
    // advance 已按字素簇宽度锁格，因此 x/cell_w 就是起始列号。
    for (row, line) in &lines {
        let mut sorted = line.clone();
        sorted.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
        let mut clusters: Vec<(
            f32,
            String,
            [u8; 3],
            GlyphStyle,
            Option<(f32, f32, f32, f32)>,
        )> = Vec::new();
        for glyph in &sorted {
            // 被更晚绘制的不透明面板盖住的字形（例如右键菜单下的日志）不能漏出。
            let glyph_col = glyph.x.max(0.0) as usize / cell_w.max(1);
            let glyph_row = glyph.y.max(0.0) as usize / cell_h.max(1);
            if is_occluded(&occluders, cols, glyph_row, glyph_col, glyph.order) {
                continue;
            }
            if let Some(last) = clusters
                .last_mut()
                .filter(|(x, _, _, _, _)| (*x - glyph.x).abs() < 0.5)
            {
                last.1.push_str(&glyph.text);
            } else {
                clusters.push((
                    glyph.x,
                    glyph.text.clone(),
                    glyph.fg,
                    glyph.style,
                    glyph.mask,
                ));
            }
        }
        for (x, text, fg, style, mask) in clusters {
            let col = x.max(0.0) as usize / cell_w.max(1);
            // 字符格完全落在 content_mask 外时跳过：滚动区域外的文字不能在
            // 字符层泄漏到状态栏/其它面板上（字符层没有像素裁剪）。
            let cell_left = col as f32 * cell_w.max(1) as f32;
            let cell_top = *row as f32 * cell_h.max(1) as f32;
            let cell_width = cell_w.max(1) as f32 * TuiTextSystem::text_cells(&text) as f32;
            let cell_height = cell_h.max(1) as f32;
            if let Some((ml, mt, mr, mb)) = mask
                && (cell_left + cell_width <= ml
                    || cell_left >= mr
                    || cell_top + cell_height <= mt
                    || cell_top >= mb)
            {
                continue;
            }
            grid.put_text(col, *row, &text, fg, style);
        }
    }

    // 5. 复选框最后落字符：文字层已就位，方框用 ☐ / ☑ 单独占一个标记格。
    for checkbox in checkboxes {
        if is_occluded(&occluders, cols, checkbox.row, checkbox.col, checkbox.order) {
            continue;
        }
        let bg = grid.cells[checkbox.row * cols + checkbox.col].bg;
        let (ch, color, alpha) = if checkbox.checked {
            ('☑', checkbox.fill, checkbox.fill_alpha)
        } else {
            ('☐', checkbox.border, checkbox.border_alpha)
        };
        let fg = blend_rgb(color, bg, alpha);
        let mut encoded = [0u8; 4];
        let text = ch.encode_utf8(&mut encoded);
        grid.put_text(checkbox.col, checkbox.row, text, fg, GlyphStyle::default());
    }

    grid
}
