//! Scene → RGBA 帧的 CPU 光栅化器（Pixel 模式核心）。
//!
//! 按绘制序处理 Quad（纯色背景、圆角、边框、变换）、字形精灵（灰度/亚像素/多色）、
//! 下划线、路径与阴影。关键性质：字形在 Scene 里已是位图，光栅化器直接 alpha
//! 混合即可，完全不需要知道它对应哪个字符——这正是像素路径绕开
//! 「GlyphId→char 反查」的原因。

use crate::atlas::TuiAtlas;
use crate::background::PaintBackground;
use rgpui::{Bounds, Rgba, ScaledPixels, Scene};

pub(crate) struct Framebuffer {
    /// 逻辑全屏尺寸；所有 draw_* 仍以全屏坐标工作。
    pub width: usize,
    pub height: usize,
    /// 实际分配并存储的矩形（逻辑坐标）。裁剪模式下只存这块区域。
    clip: (usize, usize, usize, usize),
    stride: usize,
    pub rgba: Vec<u8>,
}

impl Framebuffer {
    #[cfg(test)]
    pub(crate) fn new(width: usize, height: usize, bg: [u8; 4]) -> Self {
        Self::new_clipped(width, height, (0, 0, width, height), bg)
    }

    /// 只分配 `clip` 区域的紧凑 RGBA，逻辑坐标仍按 `width × height` 解释。
    pub(crate) fn new_clipped(
        width: usize,
        height: usize,
        clip: (usize, usize, usize, usize),
        bg: [u8; 4],
    ) -> Self {
        let (x0, y0, x1, y1) = clip;
        let stride = x1.saturating_sub(x0);
        let rows = y1.saturating_sub(y0);
        Self {
            width,
            height,
            clip,
            stride,
            rgba: bg.repeat(stride * rows),
        }
    }

    fn pixel_index(&self, x: i32, y: i32) -> Option<usize> {
        let (x0, y0, x1, y1) = self.clip;
        if x < x0 as i32 || y < y0 as i32 || x >= x1 as i32 || y >= y1 as i32 {
            return None;
        }
        Some(((y as usize - y0) * self.stride + (x as usize - x0)) * 4)
    }

    fn blend(&mut self, x: i32, y: i32, rgb: [u8; 3], alpha: u8) {
        let Some(idx) = self.pixel_index(x, y) else {
            return;
        };
        let src_a = alpha as f32 / 255.0;
        let dst = &mut self.rgba[idx..idx + 4];
        for c in 0..3 {
            dst[c] = (rgb[c] as f32 * src_a + dst[c] as f32 * (1.0 - src_a)) as u8;
        }
        dst[3] = 255;
    }

    fn blend_with_mode(&mut self, x: i32, y: i32, rgb: [u8; 3], alpha: u8, mode: u32) {
        let Some(idx) = self.pixel_index(x, y) else {
            return;
        };
        let src_a = alpha as f32 / 255.0;
        let dst = &mut self.rgba[idx..idx + 4];
        for c in 0..3 {
            let cb = dst[c] as f32 / 255.0;
            let cs = rgb[c] as f32 / 255.0;
            let blended = match mode {
                1 => cb * cs,
                2 => cb + cs - cb * cs,
                3 => {
                    if cb <= 0.5 {
                        2.0 * cb * cs
                    } else {
                        1.0 - 2.0 * (1.0 - cb) * (1.0 - cs)
                    }
                }
                4 => {
                    if cs <= 0.5 {
                        cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb)
                    } else {
                        let d = if cb <= 0.25 {
                            ((16.0 * cb - 12.0) * cb + 4.0) * cb
                        } else {
                            cb.sqrt()
                        };
                        cb + (2.0 * cs - 1.0) * (d - cb)
                    }
                }
                5 => (cb - cs).abs(),
                _ => cs,
            };
            let out = src_a * blended + (1.0 - src_a) * cb;
            dst[c] = (out.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
        dst[3] = 255;
    }

    /// LCD 分通道混合：tile 的 R/G/B 各是子像素覆盖率，分别决定对应颜色通道的
    /// 前景/背景权重。这是 subpixel 渲染提升水平分辨率的关键——相邻子像素能
    /// 独立调亮，等效 3 倍水平采样密度。
    fn blend_subpixel(&mut self, x: i32, y: i32, rgb: [u8; 3], coverage: [u8; 3]) {
        let Some(idx) = self.pixel_index(x, y) else {
            return;
        };
        let dst = &mut self.rgba[idx..idx + 4];
        for c in 0..3 {
            let a = coverage[c] as f32 / 255.0;
            dst[c] = (rgb[c] as f32 * a + dst[c] as f32 * (1.0 - a)) as u8;
        }
        dst[3] = 255;
    }

    fn clip_rect(&self, x0: i32, y0: i32, x1: i32, y1: i32) -> (i32, i32, i32, i32) {
        let (cx0, cy0, cx1, cy1) = self.clip;
        (
            x0.max(cx0 as i32),
            y0.max(cy0 as i32),
            x1.min(cx1 as i32),
            y1.min(cy1 as i32),
        )
    }

    fn fill_rect_with_alpha(&mut self, bounds: &Bounds<ScaledPixels>, rgb: [u8; 3], alpha: u8) {
        let x0 = bounds.origin.x.as_f32().round() as i32;
        let y0 = bounds.origin.y.as_f32().round() as i32;
        let x1 = x0 + bounds.size.width.as_f32().round() as i32;
        let y1 = y0 + bounds.size.height.as_f32().round() as i32;
        let (x0, y0, x1, y1) = self.clip_rect(x0, y0, x1, y1);
        for y in y0..y1 {
            for x in x0..x1 {
                self.blend(x, y, rgb, alpha);
            }
        }
    }
}

/// 把图元 bounds 裁到 content_mask 内。默认 mask（零尺寸）视为「未设置」，
/// 不裁剪——Scene 里的某些图元没有显式 mask，直接相交会让它们全部消失。
fn clipped_bounds(
    bounds: Bounds<ScaledPixels>,
    mask: &Bounds<ScaledPixels>,
) -> Bounds<ScaledPixels> {
    if mask.size.width.as_f32() <= 0.0 || mask.size.height.as_f32() <= 0.0 {
        return bounds;
    }
    bounds.intersect(mask)
}

fn rgb_to_u8(rgb: [f32; 3]) -> [u8; 3] {
    fn c(v: f32) -> u8 {
        (v.clamp(0.0, 1.0) * 255.0).round() as u8
    }
    [c(rgb[0]), c(rgb[1]), c(rgb[2])]
}

fn to_u8(color: Rgba) -> [u8; 3] {
    rgb_to_u8([color.r, color.g, color.b])
}

/// 把 Scene 栅格化为 RGBA 帧（Pixel / ANSI 模式：字形也画成位图）。
pub(crate) fn rasterize(
    scene: &Scene,
    atlas: &TuiAtlas,
    width: usize,
    height: usize,
) -> Framebuffer {
    rasterize_inner(scene, atlas, width, height, true, None)
}

/// 只栅格化图形层（Hybrid 模式）：跳过能反查成终端字符的字形 sprite，
/// 把文字交给上层真字符层，避免同一段文字既画成像素又画成字符。
pub(crate) fn rasterize_graphics(
    scene: &Scene,
    atlas: &TuiAtlas,
    width: usize,
    height: usize,
) -> Framebuffer {
    rasterize_inner(scene, atlas, width, height, false, None)
}

/// 仅栅格化 `clip` 矩形内的图形层，返回紧凑 RGBA（宽 = x1-x0，高 = y1-y0）。
/// Sixel Hybrid 只需要图片区域的像素，避免每帧为全屏背景做数百万次混合。
pub(crate) fn rasterize_graphics_clipped(
    scene: &Scene,
    atlas: &TuiAtlas,
    width: usize,
    height: usize,
    clip: (usize, usize, usize, usize),
) -> Framebuffer {
    rasterize_inner(scene, atlas, width, height, false, Some(clip))
}

/// 计算与 `clip` 相交的图元签名，用于缓存静止图片区域的 RGBA。
/// 编辑文字时若未触及图片区域，签名保持不变，可跳过整块图片光栅化。
pub(crate) fn image_clip_signature(scene: &Scene, clip: (usize, usize, usize, usize)) -> u64 {
    fn mix(h: &mut u64, bytes: &[u8]) {
        for &b in bytes {
            *h = (*h ^ b as u64).wrapping_mul(0x100000001b3);
        }
    }
    fn intersects(bounds: &Bounds<ScaledPixels>, clip: (usize, usize, usize, usize)) -> bool {
        let x0 = bounds.origin.x.as_f32();
        let y0 = bounds.origin.y.as_f32();
        let x1 = x0 + bounds.size.width.as_f32();
        let y1 = y0 + bounds.size.height.as_f32();
        x1 > clip.0 as f32 && x0 < clip.2 as f32 && y1 > clip.1 as f32 && y0 < clip.3 as f32
    }
    fn screen_bounds(
        bounds: Bounds<ScaledPixels>,
        t: &rgpui::TransformationMatrix,
    ) -> Bounds<ScaledPixels> {
        if is_identity_transform(t) {
            bounds
        } else {
            transformed_bounds(bounds, t)
        }
    }

    let mut h = 0xcbf29ce484222325u64;
    for v in [clip.0, clip.1, clip.2, clip.3] {
        mix(&mut h, &v.to_le_bytes());
    }
    for batch in scene.batches() {
        match batch {
            rgpui::PrimitiveBatch::Quads(range) => {
                for quad in &scene.quads[range] {
                    if intersects(&screen_bounds(quad.bounds, &quad.transform), clip) {
                        mix(&mut h, b"quad");
                        mix(&mut h, format!("{quad:?}").as_bytes());
                    }
                }
            }
            rgpui::PrimitiveBatch::MonochromeSprites { range, .. } => {
                for sprite in &scene.monochrome_sprites[range] {
                    if intersects(&screen_bounds(sprite.bounds, &sprite.transformation), clip) {
                        mix(&mut h, b"mono");
                        mix(&mut h, format!("{sprite:?}").as_bytes());
                    }
                }
            }
            rgpui::PrimitiveBatch::SubpixelSprites { range, .. } => {
                for sprite in &scene.subpixel_sprites[range] {
                    if intersects(&screen_bounds(sprite.bounds, &sprite.transformation), clip) {
                        mix(&mut h, b"sub");
                        mix(&mut h, format!("{sprite:?}").as_bytes());
                    }
                }
            }
            rgpui::PrimitiveBatch::PolychromeSprites { range, .. } => {
                for sprite in &scene.polychrome_sprites[range] {
                    if intersects(&screen_bounds(sprite.bounds, &sprite.transformation), clip) {
                        mix(&mut h, b"poly");
                        mix(&mut h, format!("{sprite:?}").as_bytes());
                        mix(&mut h, &sprite.tile.tile_id.0.to_le_bytes());
                    }
                }
            }
            rgpui::PrimitiveBatch::Underlines(range) => {
                for underline in &scene.underlines[range] {
                    if intersects(&underline.bounds, clip) {
                        mix(&mut h, b"underline");
                        mix(&mut h, format!("{underline:?}").as_bytes());
                    }
                }
            }
            rgpui::PrimitiveBatch::Paths(range) => {
                for path in &scene.paths[range] {
                    if intersects(&path.bounds(), clip) {
                        mix(&mut h, b"path");
                        mix(&mut h, format!("{path:?}").as_bytes());
                    }
                }
            }
            rgpui::PrimitiveBatch::Shadows(range) => {
                for shadow in &scene.shadows[range] {
                    if intersects(&shadow.bounds, clip) {
                        mix(&mut h, b"shadow");
                        mix(&mut h, format!("{shadow:?}").as_bytes());
                    }
                }
            }
            _ => {}
        }
    }
    h
}

fn rasterize_inner(
    scene: &Scene,
    atlas: &TuiAtlas,
    width: usize,
    height: usize,
    include_glyphs: bool,
    clip: Option<(usize, usize, usize, usize)>,
) -> Framebuffer {
    let mut fb = Framebuffer::new_clipped(
        width,
        height,
        clip.unwrap_or((0, 0, width, height)),
        [16, 18, 24, 255],
    );

    for batch in scene.batches() {
        match batch {
            rgpui::PrimitiveBatch::Quads(range) => {
                for quad in &scene.quads[range] {
                    draw_quad(&mut fb, quad);
                }
            }
            rgpui::PrimitiveBatch::MonochromeSprites { range, .. } => {
                for sprite in &scene.monochrome_sprites[range] {
                    // 图形层不需要文字；但无法反查成字符的精灵（如图标）仍按像素画。
                    if !include_glyphs && atlas.glyph_for_tile(&sprite.tile).is_some() {
                        continue;
                    }
                    draw_sprite(&mut fb, atlas, sprite);
                }
            }
            rgpui::PrimitiveBatch::SubpixelSprites { range, .. } => {
                for sprite in &scene.subpixel_sprites[range] {
                    // 图形层不需要文字；但无法反查成字符的精灵仍按像素画。
                    if !include_glyphs && atlas.glyph_for_tile(&sprite.tile).is_some() {
                        continue;
                    }
                    draw_subpixel_sprite(&mut fb, atlas, sprite);
                }
            }
            rgpui::PrimitiveBatch::Underlines(range) => {
                for underline in &scene.underlines[range] {
                    draw_underline(&mut fb, underline);
                }
            }
            rgpui::PrimitiveBatch::Paths(range) => {
                for path in &scene.paths[range] {
                    draw_path(&mut fb, path);
                }
            }
            rgpui::PrimitiveBatch::Shadows(range) => {
                for shadow in &scene.shadows[range] {
                    draw_shadow(&mut fb, shadow);
                }
            }
            rgpui::PrimitiveBatch::PolychromeSprites { range, .. } => {
                for sprite in &scene.polychrome_sprites[range] {
                    // 彩色 emoji 字形在 Hybrid 图形层让位给真字符层，图片仍按像素画。
                    if !include_glyphs && atlas.glyph_for_tile(&sprite.tile).is_some() {
                        continue;
                    }
                    draw_polychrome_sprite(&mut fb, atlas, sprite);
                }
            }
            // POC 阶段忽略：原生表面。
            _ => {}
        }
    }

    fb
}

pub(crate) fn is_identity_transform(t: &rgpui::TransformationMatrix) -> bool {
    t.rotation_scale == [[1.0, 0.0], [0.0, 1.0]] && t.translation == [0.0, 0.0]
}

fn transformed_bounds(
    bounds: Bounds<ScaledPixels>,
    transform: &rgpui::TransformationMatrix,
) -> Bounds<ScaledPixels> {
    let x0 = bounds.origin.x.as_f32();
    let y0 = bounds.origin.y.as_f32();
    let w = bounds.size.width.as_f32();
    let h = bounds.size.height.as_f32();
    let rs = transform.rotation_scale;
    let t = transform.translation;
    let corners = [(x0, y0), (x0 + w, y0), (x0, y0 + h), (x0 + w, y0 + h)];
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for (x, y) in corners {
        let tx = rs[0][0] * x + rs[0][1] * y + t[0];
        let ty = rs[1][0] * x + rs[1][1] * y + t[1];
        min_x = min_x.min(tx);
        min_y = min_y.min(ty);
        max_x = max_x.max(tx);
        max_y = max_y.max(ty);
    }
    Bounds {
        origin: rgpui::Point::new(min_x.into(), min_y.into()),
        size: rgpui::size((max_x - min_x).into(), (max_y - min_y).into()),
    }
}

fn invert_linear(rs: [[f32; 2]; 2]) -> Option<[[f32; 2]; 2]> {
    let det = rs[0][0] * rs[1][1] - rs[0][1] * rs[1][0];
    if det.abs() < 1e-9 {
        return None;
    }
    Some([
        [rs[1][1] / det, -rs[0][1] / det],
        [-rs[1][0] / det, rs[0][0] / det],
    ])
}

const CONTINUOUS_CORNER_EXPONENT: f32 = 5.0;

fn quad_sdf_corner(corner_center_to_point: [f32; 2], corner_radius: f32, continuous: bool) -> f32 {
    if corner_radius == 0.0 {
        return corner_center_to_point[0].max(corner_center_to_point[1]);
    }
    let px = corner_center_to_point[0].max(0.0);
    let py = corner_center_to_point[1].max(0.0);
    let outside = if continuous {
        let n = CONTINUOUS_CORNER_EXPONENT;
        (px.powf(n) + py.powf(n)).powf(1.0 / n)
    } else {
        px.hypot(py)
    };
    let inside = corner_center_to_point[0]
        .max(corner_center_to_point[1])
        .min(0.0);
    outside + inside - corner_radius
}

fn quarter_ellipse_sdf(point: [f32; 2], radii: [f32; 2]) -> f32 {
    let safe = |r: f32| if r.abs() < 1e-6 { 1e-6 } else { r };
    let rx = safe(radii[0]);
    let ry = safe(radii[1]);
    let circle_vec = [point[0] / rx, point[1] / ry];
    let unit_circle_sdf = circle_vec[0].hypot(circle_vec[1]) - 1.0;
    unit_circle_sdf * (rx + ry) * -0.5
}

fn corner_dash_velocity(dv1: f32, dv2: f32) -> f32 {
    if dv1 == 0.0 {
        dv2
    } else if dv2 == 0.0 {
        dv1
    } else {
        dv1.min(dv2)
    }
}

fn dash_alpha(t: f32, period: f32, length: f32, dash_velocity: f32, threshold: f32) -> f32 {
    if dash_velocity <= 0.0 || period <= 0.0 {
        return 0.0;
    }
    let half_period = period / 2.0;
    let half_length = length / 2.0;
    let centered = (t + half_period - half_length) % period - half_period;
    let signed_distance = centered.abs() - half_length;
    saturate(threshold - signed_distance / dash_velocity)
}

#[allow(clippy::too_many_arguments)]
fn border_dash_alpha(
    quad: &rgpui::Quad,
    unrounded: bool,
    point: [f32; 2],
    size: [f32; 2],
    center_to_point: [f32; 2],
    corner_center_to_point: [f32; 2],
    is_near_rounded_corner: bool,
    corner_radius: f32,
    threshold: f32,
) -> f32 {
    const DASH_LENGTH_PER_WIDTH: f32 = 2.0;
    const DASH_GAP_PER_WIDTH: f32 = 1.0;
    const DASH_PERIOD_PER_WIDTH: f32 = DASH_LENGTH_PER_WIDTH + DASH_GAP_PER_WIDTH;

    let dv_numerator = 1.0 / DASH_PERIOD_PER_WIDTH;
    let mut dash_velocity = 0.0;
    let mut t = 0.0;
    let mut max_t = 0.0;

    if unrounded {
        let is_horizontal = corner_center_to_point[0] < corner_center_to_point[1];
        let dashed_border = [
            quad.border_widths
                .bottom
                .as_f32()
                .max(quad.border_widths.top.as_f32()),
            quad.border_widths
                .right
                .as_f32()
                .max(quad.border_widths.left.as_f32()),
        ];
        let border_width = if is_horizontal {
            dashed_border[0]
        } else {
            dashed_border[1]
        };
        if border_width > 0.0 {
            dash_velocity = dv_numerator / border_width;
            let coordinate = if is_horizontal { point[0] } else { point[1] };
            let extent = if is_horizontal { size[0] } else { size[1] };
            t = coordinate * dash_velocity;
            max_t = extent * dash_velocity;
        }
    } else {
        let r_tr = quad.corner_radii.top_right.as_f32();
        let r_br = quad.corner_radii.bottom_right.as_f32();
        let r_bl = quad.corner_radii.bottom_left.as_f32();
        let r_tl = quad.corner_radii.top_left.as_f32();

        let w_t = quad.border_widths.top.as_f32();
        let w_r = quad.border_widths.right.as_f32();
        let w_b = quad.border_widths.bottom.as_f32();
        let w_l = quad.border_widths.left.as_f32();

        let dv_t = if w_t <= 0.0 { 0.0 } else { dv_numerator / w_t };
        let dv_r = if w_r <= 0.0 { 0.0 } else { dv_numerator / w_r };
        let dv_b = if w_b <= 0.0 { 0.0 } else { dv_numerator / w_b };
        let dv_l = if w_l <= 0.0 { 0.0 } else { dv_numerator / w_l };

        let s_t = (size[0] - r_tl - r_tr) * dv_t;
        let s_r = (size[1] - r_tr - r_br) * dv_r;
        let s_b = (size[0] - r_br - r_bl) * dv_b;
        let s_l = (size[1] - r_bl - r_tl) * dv_l;

        let corner_dv_tr = corner_dash_velocity(dv_t, dv_r);
        let corner_dv_br = corner_dash_velocity(dv_b, dv_r);
        let corner_dv_bl = corner_dash_velocity(dv_b, dv_l);
        let corner_dv_tl = corner_dash_velocity(dv_t, dv_l);

        let half_pi = std::f32::consts::FRAC_PI_2;
        let c_tr = r_tr * half_pi * corner_dv_tr;
        let c_br = r_br * half_pi * corner_dv_br;
        let c_bl = r_bl * half_pi * corner_dv_bl;
        let c_tl = r_tl * half_pi * corner_dv_tl;

        let upto_tr = s_t;
        let upto_r = upto_tr + c_tr;
        let upto_br = upto_r + s_r;
        let upto_b = upto_br + c_br;
        let upto_bl = upto_b + s_b;
        let upto_l = upto_bl + c_bl;
        let upto_tl = upto_l + s_l;
        max_t = upto_tl + c_tl;

        if is_near_rounded_corner {
            let radians = corner_center_to_point[1].atan2(corner_center_to_point[0]);
            let corner_t = radians * corner_radius;
            if center_to_point[0] >= 0.0 {
                if center_to_point[1] < 0.0 {
                    dash_velocity = corner_dv_tr;
                    t = upto_r - corner_t * dash_velocity;
                } else {
                    dash_velocity = corner_dv_br;
                    t = upto_br + corner_t * dash_velocity;
                }
            } else if center_to_point[1] >= 0.0 {
                dash_velocity = corner_dv_bl;
                t = upto_l - corner_t * dash_velocity;
            } else {
                dash_velocity = corner_dv_tl;
                t = upto_tl + corner_t * dash_velocity;
            }
        } else {
            let is_horizontal = corner_center_to_point[0] < corner_center_to_point[1];
            if is_horizontal {
                if center_to_point[1] < 0.0 {
                    dash_velocity = dv_t;
                    t = (point[0] - r_tl) * dash_velocity;
                } else {
                    dash_velocity = dv_b;
                    t = upto_bl - (point[0] - r_bl) * dash_velocity;
                }
            } else if center_to_point[0] < 0.0 {
                dash_velocity = dv_l;
                t = upto_tl - (point[1] - r_tl) * dash_velocity;
            } else {
                dash_velocity = dv_r;
                t = upto_r + (point[1] - r_tr) * dash_velocity;
            }
        }
    }

    if dash_velocity <= 0.0 {
        return 1.0;
    }
    let dash_length = DASH_LENGTH_PER_WIDTH / DASH_PERIOD_PER_WIDTH;
    max_t -= if unrounded { dash_length } else { 0.0 };
    if max_t >= 1.0 {
        let dash_count = max_t.floor();
        let dash_period = max_t / dash_count;
        dash_alpha(t, dash_period, dash_length, dash_velocity, threshold)
    } else if unrounded {
        let dash_gap = max_t - dash_length;
        if dash_gap > 0.0 {
            let dash_period = dash_length + dash_gap;
            dash_alpha(t, dash_period, dash_length, dash_velocity, threshold)
        } else {
            1.0
        }
    } else {
        1.0
    }
}

fn over_color(below: [f32; 4], above: [f32; 4]) -> [f32; 4] {
    let alpha = above[3] + below[3] * (1.0 - above[3]);
    if alpha <= 1e-6 {
        return [0.0; 4];
    }
    let inv = 1.0 / alpha;
    [
        (above[0] * above[3] + below[0] * below[3] * (1.0 - above[3])) * inv,
        (above[1] * above[3] + below[1] * below[3] * (1.0 - above[3])) * inv,
        (above[2] * above[3] + below[2] * below[3] * (1.0 - above[3])) * inv,
        alpha,
    ]
}

fn draw_quad(fb: &mut Framebuffer, quad: &rgpui::Quad) {
    let Some(background) = PaintBackground::parse(&quad.background) else {
        return;
    };
    let border_rgba = quad.border_color.to_rgb();
    let unrounded = quad.corner_radii.top_left.as_f32() == 0.0
        && quad.corner_radii.top_right.as_f32() == 0.0
        && quad.corner_radii.bottom_right.as_f32() == 0.0
        && quad.corner_radii.bottom_left.as_f32() == 0.0;
    let has_border = quad.border_widths.top.as_f32() != 0.0
        || quad.border_widths.right.as_f32() != 0.0
        || quad.border_widths.bottom.as_f32() != 0.0
        || quad.border_widths.left.as_f32() != 0.0;
    let identity = is_identity_transform(&quad.transform);

    let blend_mode = quad.blend_mode;
    if identity
        && unrounded
        && !has_border
        && blend_mode == rgpui::BlendMode::Normal as u32
        && let Some(bg) = background.solid_color()
    {
        let bounds = clipped_bounds(quad.bounds, &quad.content_mask.bounds);
        let alpha = (bg[3].clamp(0.0, 1.0) * 255.0).round() as u8;
        if alpha > 0 {
            fb.fill_rect_with_alpha(&bounds, rgb_to_u8([bg[0], bg[1], bg[2]]), alpha);
        }
        return;
    }

    let inverse = if identity {
        None
    } else {
        match invert_linear(quad.transform.rotation_scale) {
            Some(inv) => Some(inv),
            None => return,
        }
    };
    let screen_bounds = if identity {
        quad.bounds
    } else {
        transformed_bounds(quad.bounds, &quad.transform)
    };
    let clipped = clipped_bounds(screen_bounds, &quad.content_mask.bounds);
    if clipped.size.width.as_f32() <= 0.0 || clipped.size.height.as_f32() <= 0.0 {
        return;
    }
    let left = clipped.origin.x.as_f32();
    let top = clipped.origin.y.as_f32();
    let right = left + clipped.size.width.as_f32();
    let bottom = top + clipped.size.height.as_f32();
    let (cx0, cy0, cx1, cy1) = fb.clip;
    let x0 = (left.floor() as i32).max(cx0 as i32);
    let y0 = (top.floor() as i32).max(cy0 as i32);
    let x1 = (right.ceil() as i32).min(cx1 as i32);
    let y1 = (bottom.ceil() as i32).min(cy1 as i32);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let mask = &quad.content_mask.bounds;
    let mask_set = mask.size.width.as_f32() > 0.0 && mask.size.height.as_f32() > 0.0;
    let mask_left = mask.origin.x.as_f32();
    let mask_top = mask.origin.y.as_f32();
    let mask_right = mask_left + mask.size.width.as_f32();
    let mask_bottom = mask_top + mask.size.height.as_f32();

    let size = [
        quad.bounds.size.width.as_f32(),
        quad.bounds.size.height.as_f32(),
    ];
    let half_size = [size[0] / 2.0, size[1] / 2.0];
    let bounds_origin = [quad.bounds.origin.x.as_f32(), quad.bounds.origin.y.as_f32()];
    let radii = [
        quad.corner_radii.top_left.as_f32(),
        quad.corner_radii.top_right.as_f32(),
        quad.corner_radii.bottom_right.as_f32(),
        quad.corner_radii.bottom_left.as_f32(),
    ];
    let widths = [
        quad.border_widths.left.as_f32(),
        quad.border_widths.right.as_f32(),
        quad.border_widths.top.as_f32(),
        quad.border_widths.bottom.as_f32(),
    ];
    let border = [border_rgba.r, border_rgba.g, border_rgba.b, border_rgba.a];
    let antialias_threshold = 0.5;
    let translation = quad.transform.translation;
    let dashed = matches!(quad.border_style, rgpui::BorderStyle::Dashed);
    let continuous = quad.continuous_corners != 0;

    for y in y0..y1 {
        let screen_y = y as f32 + 0.5;
        for x in x0..x1 {
            let screen_x = x as f32 + 0.5;
            if mask_set
                && (screen_x < mask_left
                    || screen_x >= mask_right
                    || screen_y < mask_top
                    || screen_y >= mask_bottom)
            {
                continue;
            }
            let local = if let Some(inv) = inverse {
                let dx = screen_x - translation[0];
                let dy = screen_y - translation[1];
                [
                    inv[0][0] * dx + inv[0][1] * dy,
                    inv[1][0] * dx + inv[1][1] * dy,
                ]
            } else {
                [screen_x, screen_y]
            };
            let bg = background.sample(local, bounds_origin, size);
            let point = [local[0] - bounds_origin[0], local[1] - bounds_origin[1]];
            let center_to_point = [point[0] - half_size[0], point[1] - half_size[1]];
            let corner_radius = if center_to_point[0] < 0.0 {
                if center_to_point[1] < 0.0 {
                    radii[0]
                } else {
                    radii[3]
                }
            } else if center_to_point[1] < 0.0 {
                radii[1]
            } else {
                radii[2]
            };
            let corner_to_point = [
                center_to_point[0].abs() - half_size[0],
                center_to_point[1].abs() - half_size[1],
            ];
            let corner_center_to_point = [
                corner_to_point[0] + corner_radius,
                corner_to_point[1] + corner_radius,
            ];
            let is_near_rounded_corner =
                corner_center_to_point[0] >= 0.0 && corner_center_to_point[1] >= 0.0;
            let border_x = if center_to_point[0] < 0.0 {
                widths[0]
            } else {
                widths[1]
            };
            let border_y = if center_to_point[1] < 0.0 {
                widths[2]
            } else {
                widths[3]
            };
            let reduced_x = if border_x == 0.0 {
                -antialias_threshold
            } else {
                border_x
            };
            let reduced_y = if border_y == 0.0 {
                -antialias_threshold
            } else {
                border_y
            };
            let straight_border_inner_corner_to_point = [
                corner_to_point[0] + reduced_x,
                corner_to_point[1] + reduced_y,
            ];
            let is_beyond_inner_straight_border = straight_border_inner_corner_to_point[0] > 0.0
                || straight_border_inner_corner_to_point[1] > 0.0;
            let is_within_inner_straight_border = straight_border_inner_corner_to_point[0]
                < -antialias_threshold
                && straight_border_inner_corner_to_point[1] < -antialias_threshold;

            let (color, coverage) = if is_within_inner_straight_border && !is_near_rounded_corner {
                (bg, 1.0)
            } else {
                let outer_sdf = quad_sdf_corner(corner_center_to_point, corner_radius, continuous);
                let inner_sdf =
                    if corner_center_to_point[0] <= 0.0 || corner_center_to_point[1] <= 0.0 {
                        -straight_border_inner_corner_to_point[0]
                            .max(straight_border_inner_corner_to_point[1])
                    } else if is_beyond_inner_straight_border {
                        -1.0
                    } else if reduced_x == reduced_y {
                        -(outer_sdf + reduced_x)
                    } else {
                        let ellipse_radii = [
                            (corner_radius - reduced_x).max(0.0),
                            (corner_radius - reduced_y).max(0.0),
                        ];
                        quarter_ellipse_sdf(corner_center_to_point, ellipse_radii)
                    };
                let border_sdf = inner_sdf.max(outer_sdf);
                let mut color = bg;
                if border_sdf < antialias_threshold {
                    let mut border_color = border;
                    if dashed {
                        let dash = border_dash_alpha(
                            quad,
                            unrounded,
                            point,
                            size,
                            center_to_point,
                            corner_center_to_point,
                            is_near_rounded_corner,
                            corner_radius,
                            antialias_threshold,
                        );
                        border_color[3] *= dash;
                    }
                    let blended_border = over_color(bg, border_color);
                    let t = saturate(antialias_threshold - inner_sdf);
                    color = [
                        bg[0] + (blended_border[0] - bg[0]) * t,
                        bg[1] + (blended_border[1] - bg[1]) * t,
                        bg[2] + (blended_border[2] - bg[2]) * t,
                        bg[3] + (blended_border[3] - bg[3]) * t,
                    ];
                }
                (color, saturate(antialias_threshold - outer_sdf))
            };

            let alpha = (color[3] * coverage).clamp(0.0, 1.0);
            if alpha <= 0.0 {
                continue;
            }
            let rgb = [
                (color[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                (color[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                (color[2].clamp(0.0, 1.0) * 255.0).round() as u8,
            ];
            let alpha = (alpha * 255.0).round() as u8;
            if alpha > 0 {
                if blend_mode == rgpui::BlendMode::Normal as u32 {
                    fb.blend(x, y, rgb, alpha);
                } else {
                    fb.blend_with_mode(x, y, rgb, alpha, blend_mode);
                }
            }
        }
    }
}

fn draw_underline(fb: &mut Framebuffer, underline: &rgpui::Underline) {
    let rgba = underline.color.to_rgb();
    let color_alpha = rgba.a.clamp(0.0, 1.0);
    if color_alpha <= 0.0 {
        return;
    }
    let clipped = clipped_bounds(underline.bounds, &underline.content_mask.bounds);
    let rgb = to_u8(rgba);
    if (underline.wavy & 0xFF) == 0 {
        let alpha = (color_alpha * 255.0).round() as u8;
        if alpha > 0 {
            fb.fill_rect_with_alpha(&clipped, rgb, alpha);
        }
        return;
    }

    let left = clipped.origin.x.as_f32();
    let top = clipped.origin.y.as_f32();
    let right = left + clipped.size.width.as_f32();
    let bottom = top + clipped.size.height.as_f32();
    let (cx0, cy0, cx1, cy1) = fb.clip;
    let x0 = (left.floor() as i32).max(cx0 as i32);
    let y0 = (top.floor() as i32).max(cy0 as i32);
    let x1 = (right.ceil() as i32).min(cx1 as i32);
    let y1 = (bottom.ceil() as i32).min(cy1 as i32);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let size_y = underline.bounds.size.height.as_f32();
    if size_y <= 0.0 {
        return;
    }
    let thickness = underline.thickness.as_f32();
    let half_thickness = thickness * 0.5;
    let frequency = std::f32::consts::PI * 2.0 * thickness / size_y;
    let amplitude = thickness * 0.8 / size_y;
    let bounds_origin_x = underline.bounds.origin.x.as_f32();
    let bounds_origin_y = underline.bounds.origin.y.as_f32();

    for y in y0..y1 {
        let center_y = y as f32 + 0.5;
        if center_y < top || center_y >= bottom {
            continue;
        }
        let st_y = (center_y - bounds_origin_y) / size_y - 0.5;
        for x in x0..x1 {
            let center_x = x as f32 + 0.5;
            if center_x < left || center_x >= right {
                continue;
            }
            let st_x = (center_x - bounds_origin_x) / size_y;
            let angle = st_x * frequency;
            let sine = angle.sin() * amplitude;
            let d_sine = angle.cos() * amplitude * frequency;
            let distance = (st_y - sine) / (1.0 + d_sine * d_sine).sqrt();
            let distance_px = distance * size_y;
            let distance_from_top = distance_px - half_thickness;
            let distance_from_bottom = distance_px + half_thickness;
            let alpha = saturate(0.5 - (-distance_from_bottom).max(distance_from_top));
            let alpha = (alpha * color_alpha * 255.0).round() as u8;
            if alpha > 0 {
                fb.blend(x, y, rgb, alpha);
            }
        }
    }
}

fn draw_path(fb: &mut Framebuffer, path: &rgpui::PaintedPath) {
    let mut paints = Vec::new();
    let mut curves = Vec::new();
    let mut tiles = Vec::new();
    path.append_to(&mut paints, &mut curves, &mut tiles);
    let Some(paint) = paints.first() else {
        return;
    };
    let Some(background) = PaintBackground::parse(&paint.color) else {
        return;
    };
    if let Some(color) = background.solid_color()
        && color[3].clamp(0.0, 1.0) <= 0.0
    {
        return;
    }
    let paint_bounds_origin = [
        paint.bounds.origin.x.as_f32(),
        paint.bounds.origin.y.as_f32(),
    ];
    let paint_bounds_size = [
        paint.bounds.size.width.as_f32(),
        paint.bounds.size.height.as_f32(),
    ];
    let solid_color = background.solid_color();

    let mask = &paint.content_mask.bounds;
    let mask_set = mask.size.width.as_f32() > 0.0 && mask.size.height.as_f32() > 0.0;
    for tile in &tiles {
        let mut left = tile.top_left.x;
        let mut top = tile.top_left.y;
        let mut right = tile.bottom_right.x;
        let mut bottom = tile.bottom_right.y;
        if mask_set {
            left = left.max(mask.origin.x.as_f32());
            top = top.max(mask.origin.y.as_f32());
            right = right.min(mask.origin.x.as_f32() + mask.size.width.as_f32());
            bottom = bottom.min(mask.origin.y.as_f32() + mask.size.height.as_f32());
        }
        let (cx0, cy0, cx1, cy1) = fb.clip;
        let x0 = (left.floor() as i32).max(cx0 as i32);
        let y0 = (top.floor() as i32).max(cy0 as i32);
        let x1 = (right.ceil() as i32).min(cx1 as i32);
        let y1 = (bottom.ceil() as i32).min(cy1 as i32);
        if x0 >= x1 || y0 >= y1 {
            continue;
        }

        let start = tile.curve_start as usize;
        let end = (start + tile.curve_count as usize).min(curves.len());
        let tile_curves = &curves[start..end];
        let reference = [tile.reference.x, tile.reference.y];
        for y in y0..y1 {
            let center_y = y as f32 + 0.5;
            if center_y < top || center_y >= bottom {
                continue;
            }
            for x in x0..x1 {
                let center_x = x as f32 + 0.5;
                if center_x < left || center_x >= right {
                    continue;
                }
                let coverage = path_coverage(
                    tile_curves,
                    tile.backdrop,
                    paint.even_odd != 0,
                    reference,
                    [center_x, center_y],
                );
                if coverage <= 0.0 {
                    continue;
                }
                let color = match solid_color {
                    Some(color) => color,
                    None => background.sample(
                        [center_x, center_y],
                        paint_bounds_origin,
                        paint_bounds_size,
                    ),
                };
                let alpha = (coverage * color[3].clamp(0.0, 1.0) * 255.0).round() as u8;
                if alpha > 0 {
                    fb.blend(x, y, rgb_to_u8([color[0], color[1], color[2]]), alpha);
                }
            }
        }
    }
}

fn monotone_quadratic_root(a: f32, b: f32, c: f32, direction: f32) -> f32 {
    let discriminant = (b * b - 4.0 * a * c).max(0.0);
    let denominator = b + direction * discriminant.sqrt();
    if denominator == 0.0 {
        0.0
    } else {
        (-2.0 * c / denominator).clamp(0.0, 1.0)
    }
}

fn add_curve_winding(
    curve: &rgpui::PathCurve,
    center: [f32; 2],
    winding: &mut [f32; 2],
    weight: &mut [f32; 2],
) {
    let min_x = curve.p0.x.min(curve.p1.x);
    let max_x = curve.p0.x.max(curve.p1.x);
    let saturate = |value: f32| value.clamp(0.0, 1.0);

    if curve.p0.y <= center[1] && center[1] < curve.p1.y {
        if max_x <= center[0] - 0.5 {
            winding[0] += curve.sign;
        } else {
            let t = monotone_quadratic_root(curve.a.y, curve.b.y, curve.p0.y - center[1], 1.0);
            let x = (curve.a.x * t + curve.b.x) * t + curve.p0.x;
            let distance = center[0] - x;
            winding[0] += curve.sign * saturate(distance + 0.5);
            weight[0] = weight[0].max(saturate(1.0 - 2.0 * distance.abs()));
        }
    }

    if min_x <= center[0] && center[0] < max_x {
        let direction = if curve.p1.x > curve.p0.x { 1.0 } else { -1.0 };
        if curve.p1.y <= center[1] - 0.5 {
            winding[1] -= curve.sign * direction;
        } else if curve.p0.y < center[1] + 0.5 {
            let t =
                monotone_quadratic_root(curve.a.x, curve.b.x, curve.p0.x - center[0], direction);
            let y = (curve.a.y * t + curve.b.y) * t + curve.p0.y;
            let distance = center[1] - y;
            winding[1] -= curve.sign * direction * saturate(distance + 0.5);
            weight[1] = weight[1].max(saturate(1.0 - 2.0 * distance.abs()));
        }
    }
}

fn correct_for_endpoint(
    endpoint: [f32; 2],
    step: f32,
    reference: [f32; 2],
    center: [f32; 2],
    winding: &mut [f32; 2],
) {
    if endpoint[0] <= reference[0] {
        winding[0] -= step
            * ((endpoint[1] <= center[1]) as i32 - (endpoint[1] <= reference[1]) as i32) as f32;
    }
    if endpoint[1] <= reference[1] && endpoint[0] <= center[0] {
        winding[1] += step;
    }
}

fn path_coverage(
    curves: &[rgpui::PathCurve],
    backdrop: i32,
    even_odd: bool,
    reference: [f32; 2],
    center: [f32; 2],
) -> f32 {
    let mut winding = [backdrop as f32, backdrop as f32];
    let mut weight = [0.0f32, 0.0f32];
    for curve in curves {
        if curve.p0.x.min(curve.p1.x) >= center[0] + 0.5 {
            break;
        }
        if curve.p0.y < center[1] + 0.5 {
            add_curve_winding(curve, center, &mut winding, &mut weight);
            correct_for_endpoint(
                [curve.p0.x, curve.p0.y],
                curve.sign,
                reference,
                center,
                &mut winding,
            );
            correct_for_endpoint(
                [curve.p1.x, curve.p1.y],
                -curve.sign,
                reference,
                center,
                &mut winding,
            );
        }
    }
    let interpolated = (winding[0] * weight[0] + winding[1] * weight[1]).abs()
        / (weight[0] + weight[1]).max(1.0 / 65536.0);
    let mut coverage = interpolated.max(winding[0].abs().min(winding[1].abs()));
    if even_odd {
        coverage = 1.0 - ((coverage * 0.5).fract() * 2.0 - 1.0).abs();
    } else {
        coverage = coverage.clamp(0.0, 1.0);
    }
    coverage
}

pub(crate) fn saturate(value: f32) -> f32 {
    value.clamp(0.0, 1.0)
}

fn pick_corner_radius(center_to_point: [f32; 2], radii: &rgpui::Corners<ScaledPixels>) -> f32 {
    let x_neg = center_to_point[0] < 0.0;
    let y_neg = center_to_point[1] < 0.0;
    match (x_neg, y_neg) {
        (true, true) => radii.top_left.as_f32(),
        (true, false) => radii.bottom_left.as_f32(),
        (false, true) => radii.top_right.as_f32(),
        (false, false) => radii.bottom_right.as_f32(),
    }
}

pub(crate) fn quad_sdf(
    point: [f32; 2],
    bounds: &Bounds<ScaledPixels>,
    radii: &rgpui::Corners<ScaledPixels>,
) -> f32 {
    let half_width = bounds.size.width.as_f32() / 2.0;
    let half_height = bounds.size.height.as_f32() / 2.0;
    let center = [
        bounds.origin.x.as_f32() + half_width,
        bounds.origin.y.as_f32() + half_height,
    ];
    let center_to_point = [point[0] - center[0], point[1] - center[1]];
    let corner_radius = pick_corner_radius(center_to_point, radii);
    let corner_to_point = [
        center_to_point[0].abs() - half_width,
        center_to_point[1].abs() - half_height,
    ];
    let corner_center_to_point = [
        corner_to_point[0] + corner_radius,
        corner_to_point[1] + corner_radius,
    ];
    if corner_radius == 0.0 {
        corner_center_to_point[0].max(corner_center_to_point[1])
    } else {
        let outside = corner_center_to_point[0]
            .max(0.0)
            .hypot(corner_center_to_point[1].max(0.0));
        let inside = corner_center_to_point[0]
            .max(corner_center_to_point[1])
            .min(0.0);
        outside + inside - corner_radius
    }
}

fn shadow_gaussian(x: f32, sigma: f32) -> f32 {
    (-(x * x) / (2.0 * sigma * sigma)).exp() / ((2.0 * std::f32::consts::PI).sqrt() * sigma)
}

fn shadow_erf(v: f32) -> f32 {
    let sign = v.signum();
    let a = v.abs();
    let r1 = 1.0 + (0.278393 + (0.230389 + (0.000972 + 0.078108 * a) * a) * a) * a;
    let r2 = r1 * r1;
    sign - sign / (r2 * r2)
}

fn shadow_blur_along_x(x: f32, y: f32, sigma: f32, corner: f32, half_size: [f32; 2]) -> f32 {
    let delta = (half_size[1] - corner - y.abs()).min(0.0);
    let curved = half_size[0] - corner + (corner * corner - delta * delta).max(0.0).sqrt();
    let scale = (0.5f32).sqrt() / sigma;
    let integral = 0.5 + 0.5 * shadow_erf((x - curved) * scale);
    let integral_hi = 0.5 + 0.5 * shadow_erf((x + curved) * scale);
    integral_hi - integral
}

pub(crate) fn shadow_alpha(shadow: &rgpui::Shadow, point: [f32; 2]) -> f32 {
    let half_size = [
        shadow.shape_bounds.size.width.as_f32() / 2.0,
        shadow.shape_bounds.size.height.as_f32() / 2.0,
    ];
    let center = [
        shadow.shape_bounds.origin.x.as_f32() + half_size[0],
        shadow.shape_bounds.origin.y.as_f32() + half_size[1],
    ];
    let center_to_point = [point[0] - center[0], point[1] - center[1]];
    let blur = shadow.blur_radius.as_f32();
    let mut alpha;
    if blur == 0.0 {
        alpha = saturate(0.5 - quad_sdf(point, &shadow.shape_bounds, &shadow.corner_radii));
    } else {
        let corner_radius = pick_corner_radius(center_to_point, &shadow.corner_radii);
        let low = center_to_point[1] - half_size[1];
        let high = center_to_point[1] + half_size[1];
        let start = (-3.0 * blur).clamp(low, high);
        let end = (3.0 * blur).clamp(low, high);
        let step = (end - start) / 4.0;
        let mut y = start + step * 0.5;
        alpha = 0.0;
        for _ in 0..4 {
            alpha += shadow_blur_along_x(
                center_to_point[0],
                center_to_point[1] - y,
                blur,
                corner_radius,
                half_size,
            ) * shadow_gaussian(y, blur)
                * step;
            y += step;
        }
    }

    let element_distance = quad_sdf(point, &shadow.element_bounds, &shadow.element_corner_radii);
    if shadow.inset != 0 {
        alpha = (1.0 - alpha) * saturate(0.5 - element_distance);
    } else {
        alpha *= saturate(0.5 + element_distance);
    }
    alpha
}

fn draw_shadow(fb: &mut Framebuffer, shadow: &rgpui::Shadow) {
    let rgba = shadow.color.to_rgb();
    let color_alpha = rgba.a.clamp(0.0, 1.0);
    if color_alpha <= 0.0 {
        return;
    }
    let clipped = clipped_bounds(shadow.bounds, &shadow.content_mask.bounds);
    let left = clipped.origin.x.as_f32();
    let top = clipped.origin.y.as_f32();
    let right = left + clipped.size.width.as_f32();
    let bottom = top + clipped.size.height.as_f32();
    let (cx0, cy0, cx1, cy1) = fb.clip;
    let x0 = (left.floor() as i32).max(cx0 as i32);
    let y0 = (top.floor() as i32).max(cy0 as i32);
    let x1 = (right.ceil() as i32).min(cx1 as i32);
    let y1 = (bottom.ceil() as i32).min(cy1 as i32);
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let rgb = to_u8(rgba);
    for y in y0..y1 {
        let center_y = y as f32 + 0.5;
        if center_y < top || center_y >= bottom {
            continue;
        }
        for x in x0..x1 {
            let center_x = x as f32 + 0.5;
            if center_x < left || center_x >= right {
                continue;
            }
            let alpha = shadow_alpha(shadow, [center_x, center_y]);
            let alpha = (alpha * color_alpha * 255.0).round() as u8;
            if alpha > 0 {
                fb.blend(x, y, rgb, alpha);
            }
        }
    }
}

fn mask_rect(mask: &Bounds<ScaledPixels>) -> Option<[f32; 4]> {
    let width = mask.size.width.as_f32();
    let height = mask.size.height.as_f32();
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let left = mask.origin.x.as_f32();
    let top = mask.origin.y.as_f32();
    Some([left, top, left + width, top + height])
}

pub(crate) fn in_mask(mask: Option<[f32; 4]>, x: f32, y: f32) -> bool {
    match mask {
        None => true,
        Some([left, top, right, bottom]) => x >= left && x < right && y >= top && y < bottom,
    }
}

fn screen_to_local(inverse: [[f32; 2]; 2], translation: [f32; 2], x: f32, y: f32) -> [f32; 2] {
    let dx = x - translation[0];
    let dy = y - translation[1];
    [
        inverse[0][0] * dx + inverse[0][1] * dy,
        inverse[1][0] * dx + inverse[1][1] * dy,
    ]
}

fn draw_polychrome_sprite(
    fb: &mut Framebuffer,
    atlas: &TuiAtlas,
    sprite: &rgpui::PolychromeSprite,
) {
    let Some(pixels) = atlas.pixels_for(&sprite.tile) else {
        return;
    };
    let w = sprite.tile.bounds.size.width.0 as usize;
    let h = sprite.tile.bounds.size.height.0 as usize;
    if w == 0 || h == 0 || pixels.len() < w * h * 4 {
        return;
    }

    let bounds = sprite.bounds;
    let mask = mask_rect(&sprite.content_mask.bounds);
    let opacity = sprite.opacity.clamp(0.0, 1.0);
    if opacity <= 0.0 {
        return;
    }

    let sample = |sx: usize, sy: usize| {
        let idx = (sy * w + sx) * 4;
        let src_alpha = pixels[idx + 3] as f32 / 255.0;
        let mut rgb = [pixels[idx], pixels[idx + 1], pixels[idx + 2]];
        if sprite.grayscale {
            let gray = 0.2126 * rgb[0] as f32 + 0.7152 * rgb[1] as f32 + 0.0722 * rgb[2] as f32;
            let gray = gray.round().clamp(0.0, 255.0) as u8;
            rgb = [gray, gray, gray];
        }
        let tint = sprite.tint;
        let rgb = [
            (rgb[0] as f32 * tint[0]).round().clamp(0.0, 255.0) as u8,
            (rgb[1] as f32 * tint[1]).round().clamp(0.0, 255.0) as u8,
            (rgb[2] as f32 * tint[2]).round().clamp(0.0, 255.0) as u8,
        ];
        (rgb, (src_alpha * tint[3]).clamp(0.0, 1.0))
    };

    if is_identity_transform(&sprite.transformation) {
        let x0 = bounds.origin.x.as_f32().round() as i32;
        let y0 = bounds.origin.y.as_f32().round() as i32;
        let target_w = bounds.size.width.as_f32().round().max(1.0) as i32;
        let target_h = bounds.size.height.as_f32().round().max(1.0) as i32;
        let (px0, py0, px1, py1) = fb.clip_rect(x0, y0, x0 + target_w, y0 + target_h);
        for py in py0..py1 {
            let dy = py - y0;
            let center_y = py as f32 + 0.5;
            let sy = (dy as f32 / target_h as f32 * h as f32) as usize;
            if sy >= h {
                continue;
            }
            for px in px0..px1 {
                let dx = px - x0;
                let center_x = px as f32 + 0.5;
                if !in_mask(mask, center_x, center_y) {
                    continue;
                }
                let sx = (dx as f32 / target_w as f32 * w as f32) as usize;
                if sx >= w {
                    continue;
                }
                let (rgb, src_alpha) = sample(sx, sy);
                if src_alpha <= 0.0 {
                    continue;
                }
                let distance = quad_sdf([center_x, center_y], &bounds, &sprite.corner_radii);
                let alpha = src_alpha * opacity * saturate(0.5 - distance);
                let alpha = (alpha * 255.0).round() as u8;
                if alpha > 0 {
                    fb.blend(px, py, rgb, alpha);
                }
            }
        }
        return;
    }

    let Some(inverse) = invert_linear(sprite.transformation.rotation_scale) else {
        return;
    };
    let screen_bounds = transformed_bounds(bounds, &sprite.transformation);
    let clipped = clipped_bounds(screen_bounds, &sprite.content_mask.bounds);
    let left = clipped.origin.x.as_f32();
    let top = clipped.origin.y.as_f32();
    let right = left + clipped.size.width.as_f32();
    let bottom = top + clipped.size.height.as_f32();
    let (cx0, cy0, cx1, cy1) = fb.clip;
    let x0 = (left.floor() as i32).max(cx0 as i32);
    let y0 = (top.floor() as i32).max(cy0 as i32);
    let x1 = (right.ceil() as i32).min(cx1 as i32);
    let y1 = (bottom.ceil() as i32).min(cy1 as i32);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let origin = [bounds.origin.x.as_f32(), bounds.origin.y.as_f32()];
    let size = [bounds.size.width.as_f32(), bounds.size.height.as_f32()];
    if size[0] <= 0.0 || size[1] <= 0.0 {
        return;
    }
    let translation = sprite.transformation.translation;

    for y in y0..y1 {
        let center_y = y as f32 + 0.5;
        for x in x0..x1 {
            let center_x = x as f32 + 0.5;
            if center_y < top
                || center_y >= bottom
                || center_x < left
                || center_x >= right
                || !in_mask(mask, center_x, center_y)
            {
                continue;
            }
            let local = screen_to_local(inverse, translation, center_x, center_y);
            let u = (local[0] - origin[0]) / size[0];
            let v = (local[1] - origin[1]) / size[1];
            if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                continue;
            }
            let sx = (u * w as f32) as usize;
            let sy = (v * h as f32) as usize;
            if sx >= w || sy >= h {
                continue;
            }
            let (rgb, src_alpha) = sample(sx, sy);
            if src_alpha <= 0.0 {
                continue;
            }
            let distance = quad_sdf(local, &bounds, &sprite.corner_radii);
            let alpha = src_alpha * opacity * saturate(0.5 - distance);
            let alpha = (alpha * 255.0).round() as u8;
            if alpha > 0 {
                fb.blend(x, y, rgb, alpha);
            }
        }
    }
}

fn draw_sprite(fb: &mut Framebuffer, atlas: &TuiAtlas, sprite: &rgpui::MonochromeSprite) {
    let tile = &sprite.tile;
    let Some(pixels) = atlas.pixels_for(tile) else {
        return;
    };
    let w = tile.bounds.size.width.0 as usize;
    let h = tile.bounds.size.height.0 as usize;
    if w == 0 || h == 0 || pixels.len() < w * h * 4 {
        return;
    }
    let color = sprite.color.to_rgb();
    let color_alpha = color.a.clamp(0.0, 1.0);
    if color_alpha <= 0.0 {
        return;
    }
    let rgb = to_u8(color);
    let bounds = sprite.bounds;
    let mask = mask_rect(&sprite.content_mask.bounds);
    let size = [
        bounds.size.width.as_f32().max(1.0),
        bounds.size.height.as_f32().max(1.0),
    ];

    if is_identity_transform(&sprite.transformation) {
        let x0 = bounds.origin.x.as_f32().round() as i32;
        let y0 = bounds.origin.y.as_f32().round() as i32;
        for dy in 0..size[1].round() as i32 {
            let py = y0 + dy;
            let center_y = py as f32 + 0.5;
            for dx in 0..size[0].round() as i32 {
                let px = x0 + dx;
                if !in_mask(mask, px as f32 + 0.5, center_y) {
                    continue;
                }
                let sx = (dx as f32 / size[0] * w as f32) as usize;
                let sy = (dy as f32 / size[1] * h as f32) as usize;
                if sx >= w || sy >= h {
                    continue;
                }
                let alpha = (pixels[(sy * w + sx) * 4 + 3] as f32 * color_alpha).round() as u8;
                if alpha > 0 {
                    fb.blend(px, py, rgb, alpha);
                }
            }
        }
        return;
    }

    let Some(inverse) = invert_linear(sprite.transformation.rotation_scale) else {
        return;
    };
    let screen_bounds = transformed_bounds(bounds, &sprite.transformation);
    let clipped = clipped_bounds(screen_bounds, &sprite.content_mask.bounds);
    let left = clipped.origin.x.as_f32();
    let top = clipped.origin.y.as_f32();
    let right = left + clipped.size.width.as_f32();
    let bottom = top + clipped.size.height.as_f32();
    let (cx0, cy0, cx1, cy1) = fb.clip;
    let x0 = (left.floor() as i32).max(cx0 as i32);
    let y0 = (top.floor() as i32).max(cy0 as i32);
    let x1 = (right.ceil() as i32).min(cx1 as i32);
    let y1 = (bottom.ceil() as i32).min(cy1 as i32);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let origin = [bounds.origin.x.as_f32(), bounds.origin.y.as_f32()];
    let translation = sprite.transformation.translation;

    for y in y0..y1 {
        let center_y = y as f32 + 0.5;
        for x in x0..x1 {
            let center_x = x as f32 + 0.5;
            if center_y < top
                || center_y >= bottom
                || center_x < left
                || center_x >= right
                || !in_mask(mask, center_x, center_y)
            {
                continue;
            }
            let local = screen_to_local(inverse, translation, center_x, center_y);
            let u = (local[0] - origin[0]) / size[0];
            let v = (local[1] - origin[1]) / size[1];
            if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                continue;
            }
            let sx = (u * w as f32) as usize;
            let sy = (v * h as f32) as usize;
            if sx >= w || sy >= h {
                continue;
            }
            let alpha = (pixels[(sy * w + sx) * 4 + 3] as f32 * color_alpha).round() as u8;
            if alpha > 0 {
                fb.blend(x, y, rgb, alpha);
            }
        }
    }
}

/// 绘制 LCD 亚像素精灵：tile 的 RGBA 里 R/G/B 是三个子像素的覆盖率。
fn draw_subpixel_sprite(fb: &mut Framebuffer, atlas: &TuiAtlas, sprite: &rgpui::SubpixelSprite) {
    let tile = &sprite.tile;
    let Some(pixels) = atlas.pixels_for(tile) else {
        return;
    };
    let w = tile.bounds.size.width.0 as usize;
    let h = tile.bounds.size.height.0 as usize;
    if w == 0 || h == 0 || pixels.len() < w * h * 4 {
        return;
    }
    let color = sprite.color.to_rgb();
    let color_alpha = color.a.clamp(0.0, 1.0);
    if color_alpha <= 0.0 {
        return;
    }
    let rgb = to_u8(color);
    let bounds = sprite.bounds;
    let mask = mask_rect(&sprite.content_mask.bounds);
    let size = [
        bounds.size.width.as_f32().max(1.0),
        bounds.size.height.as_f32().max(1.0),
    ];
    let coverage_at = |sx: usize, sy: usize| {
        let src = (sy * w + sx) * 4;
        [
            (pixels[src] as f32 * color_alpha).round() as u8,
            (pixels[src + 1] as f32 * color_alpha).round() as u8,
            (pixels[src + 2] as f32 * color_alpha).round() as u8,
        ]
    };

    if is_identity_transform(&sprite.transformation) {
        let x0 = bounds.origin.x.as_f32().round() as i32;
        let y0 = bounds.origin.y.as_f32().round() as i32;
        for dy in 0..size[1].round() as i32 {
            let py = y0 + dy;
            let center_y = py as f32 + 0.5;
            for dx in 0..size[0].round() as i32 {
                let px = x0 + dx;
                if !in_mask(mask, px as f32 + 0.5, center_y) {
                    continue;
                }
                let sx = (dx as f32 / size[0] * w as f32) as usize;
                let sy = (dy as f32 / size[1] * h as f32) as usize;
                if sx >= w || sy >= h {
                    continue;
                }
                let coverage = coverage_at(sx, sy);
                if coverage != [0, 0, 0] {
                    fb.blend_subpixel(px, py, rgb, coverage);
                }
            }
        }
        return;
    }

    let Some(inverse) = invert_linear(sprite.transformation.rotation_scale) else {
        return;
    };
    let screen_bounds = transformed_bounds(bounds, &sprite.transformation);
    let clipped = clipped_bounds(screen_bounds, &sprite.content_mask.bounds);
    let left = clipped.origin.x.as_f32();
    let top = clipped.origin.y.as_f32();
    let right = left + clipped.size.width.as_f32();
    let bottom = top + clipped.size.height.as_f32();
    let (cx0, cy0, cx1, cy1) = fb.clip;
    let x0 = (left.floor() as i32).max(cx0 as i32);
    let y0 = (top.floor() as i32).max(cy0 as i32);
    let x1 = (right.ceil() as i32).min(cx1 as i32);
    let y1 = (bottom.ceil() as i32).min(cy1 as i32);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let origin = [bounds.origin.x.as_f32(), bounds.origin.y.as_f32()];
    let translation = sprite.transformation.translation;

    for y in y0..y1 {
        let center_y = y as f32 + 0.5;
        for x in x0..x1 {
            let center_x = x as f32 + 0.5;
            if center_y < top
                || center_y >= bottom
                || center_x < left
                || center_x >= right
                || !in_mask(mask, center_x, center_y)
            {
                continue;
            }
            let local = screen_to_local(inverse, translation, center_x, center_y);
            let u = (local[0] - origin[0]) / size[0];
            let v = (local[1] - origin[1]) / size[1];
            if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                continue;
            }
            let sx = (u * w as f32) as usize;
            let sy = (v * h as f32) as usize;
            if sx >= w || sy >= h {
                continue;
            }
            let coverage = coverage_at(sx, sy);
            if coverage != [0, 0, 0] {
                fb.blend_subpixel(x, y, rgb, coverage);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_mask_clips_primitive_bounds() {
        let bounds = Bounds {
            origin: rgpui::Point::new(ScaledPixels(10.0), ScaledPixels(10.0)),
            size: rgpui::size(ScaledPixels(20.0), ScaledPixels(20.0)),
        };
        let mask = Bounds {
            origin: rgpui::Point::new(ScaledPixels(15.0), ScaledPixels(15.0)),
            size: rgpui::size(ScaledPixels(10.0), ScaledPixels(10.0)),
        };
        let clipped = clipped_bounds(bounds, &mask);
        assert_eq!(clipped.origin.x.as_f32(), 15.0);
        assert_eq!(clipped.size.width.as_f32(), 10.0);

        // 默认 mask 是零尺寸，视为未设置，否则所有 Quad 都会消失。
        assert_eq!(clipped_bounds(bounds, &Bounds::default()), bounds);
    }

    #[test]
    fn subpixel_blend_applies_channels_independently() {
        let mut fb = Framebuffer::new(1, 1, [0, 0, 0, 255]);
        // R 全覆盖 → 255；G 半覆盖 → ~127；B 不覆盖 → 0。
        fb.blend_subpixel(0, 0, [255, 255, 255], [255, 127, 0]);
        assert_eq!(fb.rgba[0], 255);
        assert!((fb.rgba[1] as i32 - 127).abs() <= 1);
        assert_eq!(fb.rgba[2], 0);
        assert_eq!(fb.rgba[3], 255);
    }

    fn filled_rect(x0: f32, y0: f32, x1: f32, y1: f32) -> rgpui::Path {
        let mut builder = rgpui::PathBuilder::fill();
        builder.move_to(rgpui::point(rgpui::px(x0), rgpui::px(y0)));
        builder.line_to(rgpui::point(rgpui::px(x1), rgpui::px(y0)));
        builder.line_to(rgpui::point(rgpui::px(x1), rgpui::px(y1)));
        builder.line_to(rgpui::point(rgpui::px(x0), rgpui::px(y1)));
        builder.close();
        builder.build().expect("rect path")
    }

    fn pixel(fb: &Framebuffer, x: usize, y: usize) -> [u8; 3] {
        let idx = (y * fb.width + x) * 4;
        [fb.rgba[idx], fb.rgba[idx + 1], fb.rgba[idx + 2]]
    }

    fn content_mask(width: f32, height: f32) -> rgpui::ContentMask<rgpui::Pixels> {
        rgpui::ContentMask {
            bounds: Bounds {
                origin: rgpui::Point::new(rgpui::px(0.0), rgpui::px(0.0)),
                size: rgpui::size(rgpui::px(width), rgpui::px(height)),
            },
        }
    }

    fn scaled_rect(width: f32, height: f32) -> Bounds<ScaledPixels> {
        Bounds {
            origin: rgpui::Point::new(ScaledPixels(0.0), ScaledPixels(0.0)),
            size: rgpui::size(ScaledPixels(width), ScaledPixels(height)),
        }
    }

    fn test_quad(
        bounds: Bounds<ScaledPixels>,
        corner_radii: rgpui::Corners<ScaledPixels>,
        border_widths: rgpui::Edges<ScaledPixels>,
        border_color: rgpui::Hsla,
        background: rgpui::Background,
        content_mask: rgpui::ContentMask<ScaledPixels>,
        transform: rgpui::TransformationMatrix,
    ) -> rgpui::Quad {
        rgpui::Quad {
            order: 0,
            border_style: rgpui::BorderStyle::Solid,
            bounds,
            content_mask,
            background,
            border_color,
            corner_radii,
            border_widths,
            continuous_corners: 0,
            transform,
            blend_mode: 0,
            depth: 0.0,
        }
    }

    #[test]
    fn quads_rounded_corners_antialias() {
        let quad = test_quad(
            scaled_rect(10.0, 10.0),
            rgpui::Corners {
                top_left: ScaledPixels(5.0),
                top_right: ScaledPixels(5.0),
                bottom_right: ScaledPixels(5.0),
                bottom_left: ScaledPixels(5.0),
            },
            Default::default(),
            rgpui::hsla(0.0, 0.0, 0.0, 0.0),
            rgpui::Background::from(rgpui::rgb(0xFF0000)),
            Default::default(),
            rgpui::TransformationMatrix::unit(),
        );
        let mut fb = Framebuffer::new(10, 10, [0, 0, 0, 255]);
        draw_quad(&mut fb, &quad);

        assert_eq!(pixel(&fb, 0, 0), [0, 0, 0]);
        assert_eq!(pixel(&fb, 5, 5), [255, 0, 0]);
        let edge = pixel(&fb, 1, 1);
        assert!(
            edge[0] > 0 && edge[0] < 255,
            "rounded corner should antialias, got {edge:?}"
        );
    }

    #[test]
    fn quads_border_draws_ring_and_clips_content_mask() {
        let quad = test_quad(
            scaled_rect(12.0, 12.0),
            Default::default(),
            rgpui::Edges {
                top: ScaledPixels(2.0),
                right: ScaledPixels(2.0),
                bottom: ScaledPixels(2.0),
                left: ScaledPixels(2.0),
            },
            rgpui::rgb(0xFF0000).into(),
            rgpui::Background::from(rgpui::rgb(0x0000FF)),
            scaled_mask(6.0, 12.0),
            rgpui::TransformationMatrix::unit(),
        );
        let mut fb = Framebuffer::new(12, 12, [0, 0, 0, 255]);
        draw_quad(&mut fb, &quad);

        assert_eq!(pixel(&fb, 0, 6), [255, 0, 0]);
        assert_eq!(pixel(&fb, 4, 6), [0, 0, 255]);
        // 内容遮罩 6px 宽，右半部分必须保持背景。
        assert_eq!(pixel(&fb, 8, 6), [0, 0, 0]);
    }

    #[test]
    fn quads_dashed_border_alternates_dash_and_gap() {
        let mut quad = test_quad(
            scaled_rect(20.0, 10.0),
            Default::default(),
            rgpui::Edges {
                top: ScaledPixels(2.0),
                right: ScaledPixels(2.0),
                bottom: ScaledPixels(2.0),
                left: ScaledPixels(2.0),
            },
            rgpui::rgb(0xFF0000).into(),
            rgpui::Background::from(rgpui::rgb(0x0000FF)),
            Default::default(),
            rgpui::TransformationMatrix::unit(),
        );
        quad.border_style = rgpui::BorderStyle::Dashed;
        let mut fb = Framebuffer::new(20, 10, [0, 0, 0, 255]);
        draw_quad(&mut fb, &quad);

        assert_eq!(pixel(&fb, 2, 0), [255, 0, 0]);
        assert_eq!(pixel(&fb, 5, 0), [0, 0, 255]);
        assert_eq!(pixel(&fb, 8, 0), [255, 0, 0]);
        assert_eq!(pixel(&fb, 5, 5), [0, 0, 255]);
    }

    #[test]
    fn quads_dashed_rounded_border_follows_perimeter() {
        let mut quad = test_quad(
            scaled_rect(24.0, 24.0),
            rgpui::Corners::all(ScaledPixels(6.0)),
            rgpui::Edges::all(ScaledPixels(2.0)),
            rgpui::rgb(0xFF0000).into(),
            rgpui::Background::from(rgpui::rgb(0x0000FF)),
            Default::default(),
            rgpui::TransformationMatrix::unit(),
        );
        quad.border_style = rgpui::BorderStyle::Dashed;
        let mut fb = Framebuffer::new(24, 24, [0, 0, 0, 255]);
        draw_quad(&mut fb, &quad);

        let mut dash_pixels = 0;
        let mut gap_or_bg = 0;
        for y in 0..24 {
            for x in 0..24 {
                let p = pixel(&fb, x, y);
                if p[0] > 200 && p[2] < 50 {
                    dash_pixels += 1;
                } else if p[2] > 200 {
                    gap_or_bg += 1;
                }
            }
        }
        assert!(
            dash_pixels > 20,
            "expected dashed border pixels, got {dash_pixels}"
        );
        assert!(gap_or_bg > 40, "expected visible gaps/background");
        // 圆角处外角像素不可见，边框带内应出现红色弧段。
        assert_eq!(pixel(&fb, 0, 0), [0, 0, 0]);
        let mut corner_dashes = 0;
        for y in 0..8 {
            for x in 0..8 {
                let p = pixel(&fb, x, y);
                if p[0] > 200 && p[2] < 50 {
                    corner_dashes += 1;
                }
            }
        }
        assert!(corner_dashes > 0, "expected dash on rounded corner");
    }

    #[test]
    fn quads_blend_modes_combine_with_destination() {
        let cases: [(rgpui::BlendMode, [u8; 3], [u8; 3]); 5] = [
            (rgpui::BlendMode::Multiply, [255, 255, 255], [128, 64, 192]),
            (rgpui::BlendMode::Screen, [255, 255, 255], [255, 255, 255]),
            (rgpui::BlendMode::Overlay, [255, 255, 255], [255, 128, 255]),
            (
                rgpui::BlendMode::Difference,
                [255, 255, 255],
                [127, 191, 63],
            ),
            (
                rgpui::BlendMode::SoftLight,
                [255, 255, 255],
                [181, 128, 221],
            ),
        ];
        for (mode, source, expected) in cases {
            let mut quad = test_quad(
                scaled_rect(4.0, 4.0),
                Default::default(),
                Default::default(),
                rgpui::hsla(0.0, 0.0, 0.0, 0.0),
                rgpui::Background::from(rgpui::rgb(
                    (source[0] as u32) << 16 | (source[1] as u32) << 8 | source[2] as u32,
                )),
                Default::default(),
                rgpui::TransformationMatrix::unit(),
            );
            quad.blend_mode = mode as u32;
            let mut fb = Framebuffer::new(4, 4, [128, 64, 192, 255]);
            draw_quad(&mut fb, &quad);
            assert_eq!(pixel(&fb, 1, 1), expected, "{mode:?}");
        }

        // 非不透明源按 alpha 与背景混合。
        let mut quad = test_quad(
            scaled_rect(4.0, 4.0),
            Default::default(),
            Default::default(),
            rgpui::hsla(0.0, 0.0, 0.0, 0.0),
            rgpui::Background::from(rgpui::rgb(0xFFFFFF)),
            Default::default(),
            rgpui::TransformationMatrix::unit(),
        );
        quad.blend_mode = rgpui::BlendMode::Difference as u32;
        quad.background = rgpui::hsla(0.0, 0.0, 1.0, 0.5).into();
        let mut fb = Framebuffer::new(4, 4, [128, 64, 192, 255]);
        draw_quad(&mut fb, &quad);
        // half * |cb - 1| + half * cb = 0.5
        let p = pixel(&fb, 1, 1);
        assert!((p[0] as i32 - 128).abs() <= 1);
        assert!((p[1] as i32 - 128).abs() <= 1);
        assert!((p[2] as i32 - 128).abs() <= 1);
    }

    #[test]
    fn quads_transform_maps_bounds() {
        let quad = test_quad(
            scaled_rect(4.0, 2.0),
            Default::default(),
            Default::default(),
            rgpui::hsla(0.0, 0.0, 0.0, 0.0),
            rgpui::Background::from(rgpui::rgb(0xFF0000)),
            Default::default(),
            rgpui::TransformationMatrix {
                rotation_scale: [[2.0, 0.0], [0.0, 1.0]],
                translation: [10.0, 0.0],
            },
        );
        let mut fb = Framebuffer::new(20, 4, [0, 0, 0, 255]);
        draw_quad(&mut fb, &quad);

        assert_eq!(pixel(&fb, 8, 1), [0, 0, 0]);
        assert_eq!(pixel(&fb, 12, 1), [255, 0, 0]);
        assert_eq!(pixel(&fb, 17, 1), [255, 0, 0]);
        assert_eq!(pixel(&fb, 18, 1), [0, 0, 0]);
    }

    #[test]
    fn quads_alpha_blends_over_background() {
        let quad = test_quad(
            scaled_rect(4.0, 4.0),
            Default::default(),
            Default::default(),
            rgpui::hsla(0.0, 0.0, 0.0, 0.0),
            rgpui::Background::from(rgpui::hsla(0.0, 1.0, 0.5, 0.5)),
            Default::default(),
            rgpui::TransformationMatrix::unit(),
        );
        let mut fb = Framebuffer::new(4, 4, [0, 0, 0, 255]);
        draw_quad(&mut fb, &quad);

        let blended = pixel(&fb, 2, 2);
        assert_eq!(blended[1], 0);
        assert_eq!(blended[2], 0);
        assert!(
            (blended[0] as i32 - 128).abs() <= 1,
            "50% red over black should be ~128, got {blended:?}"
        );
    }

    #[test]
    fn quads_render_gradient_and_checkerboard_backgrounds() {
        let gradient = rgpui::linear_gradient(
            90.0,
            rgpui::linear_color_stop(rgpui::rgb(0xFF0000), 0.0),
            rgpui::linear_color_stop(rgpui::rgb(0x0000FF), 1.0),
        );
        let quad = test_quad(
            scaled_rect(40.0, 4.0),
            Default::default(),
            Default::default(),
            rgpui::hsla(0.0, 0.0, 0.0, 0.0),
            gradient,
            Default::default(),
            rgpui::TransformationMatrix::unit(),
        );
        let mut fb = Framebuffer::new(40, 4, [0, 0, 0, 255]);
        draw_quad(&mut fb, &quad);
        let left = pixel(&fb, 0, 2);
        let middle = pixel(&fb, 20, 2);
        let right = pixel(&fb, 39, 2);
        assert!(left[0] > 200 && left[2] < 20, "left={left:?}");
        assert!(right[2] > 200 && right[0] < 20, "right={right:?}");
        assert!(
            middle[0] > 40 && middle[0] < 100 && middle[2] > 40 && middle[2] < 100,
            "middle={middle:?}"
        );

        let checker = rgpui::checkerboard(rgpui::rgb(0xFF0000), 10.0);
        let quad = test_quad(
            scaled_rect(20.0, 20.0),
            Default::default(),
            Default::default(),
            rgpui::hsla(0.0, 0.0, 0.0, 0.0),
            checker,
            Default::default(),
            rgpui::TransformationMatrix::unit(),
        );
        let mut fb = Framebuffer::new(20, 20, [0, 0, 0, 255]);
        draw_quad(&mut fb, &quad);
        assert_eq!(pixel(&fb, 5, 5), [0, 0, 0]);
        assert_eq!(pixel(&fb, 15, 5), [255, 0, 0]);
        assert_eq!(pixel(&fb, 5, 15), [255, 0, 0]);
        assert_eq!(pixel(&fb, 15, 15), [0, 0, 0]);
    }

    #[test]
    fn quads_continuous_corners_fill_squircle_corner_region() {
        let build_quad = |continuous: u32| {
            let mut quad = test_quad(
                scaled_rect(24.0, 24.0),
                rgpui::Corners::all(ScaledPixels(8.0)),
                Default::default(),
                rgpui::hsla(0.0, 0.0, 0.0, 0.0),
                rgpui::Background::from(rgpui::rgb(0xFF0000)),
                Default::default(),
                rgpui::TransformationMatrix::unit(),
            );
            quad.continuous_corners = continuous;
            quad
        };
        let mut circular = Framebuffer::new(24, 24, [0, 0, 0, 255]);
        draw_quad(&mut circular, &build_quad(0));
        let mut continuous = Framebuffer::new(24, 24, [0, 0, 0, 255]);
        draw_quad(&mut continuous, &build_quad(1));

        assert_eq!(pixel(&circular, 1, 1), [0, 0, 0]);
        assert_eq!(pixel(&continuous, 1, 1), [255, 0, 0]);
        // 超椭圆外角仍被裁掉，中心与直边不受影响。
        assert_eq!(pixel(&continuous, 0, 0), [0, 0, 0]);
        assert_eq!(pixel(&continuous, 12, 12), [255, 0, 0]);
        assert_eq!(pixel(&continuous, 1, 12), [255, 0, 0]);
    }

    #[test]
    fn paths_render_gradient_background() {
        let gradient = rgpui::linear_gradient(
            90.0,
            rgpui::linear_color_stop(rgpui::rgb(0xFF0000), 0.0),
            rgpui::linear_color_stop(rgpui::rgb(0x0000FF), 1.0),
        );
        let painted = rgpui::PaintedPath::new(
            filled_rect(0.0, 0.0, 20.0, 12.0),
            1.0,
            content_mask(20.0, 12.0),
            gradient,
        );
        let mut fb = Framebuffer::new(20, 12, [0, 0, 0, 255]);
        draw_path(&mut fb, &painted);
        let left = pixel(&fb, 1, 6);
        let right = pixel(&fb, 18, 6);
        assert!(left[0] > 200 && left[2] < 40, "left={left:?}");
        assert!(right[2] > 200 && right[0] < 40, "right={right:?}");
    }

    #[test]
    fn paths_fill_solid_and_clip_to_content_mask() {
        let painted = rgpui::PaintedPath::new(
            filled_rect(2.0, 2.0, 12.0, 12.0),
            1.0,
            content_mask(8.0, 16.0),
            rgpui::Background::from(rgpui::rgb(0x3366CC)),
        );
        let mut fb = Framebuffer::new(16, 16, [0, 0, 0, 255]);
        draw_path(&mut fb, &painted);

        assert_eq!(pixel(&fb, 5, 5), [0x33, 0x66, 0xCC]);
        assert_eq!(pixel(&fb, 1, 1), [0, 0, 0]);
        // 内容遮罩 8px 宽：右侧像素必须保持背景。
        assert_eq!(pixel(&fb, 10, 5), [0, 0, 0]);
    }

    #[test]
    fn shadows_paint_outside_element_and_clip_inside() {
        let shadow = rgpui::Shadow {
            order: 0,
            blur_radius: ScaledPixels(0.0),
            bounds: Bounds {
                origin: rgpui::Point::new(ScaledPixels(0.0), ScaledPixels(0.0)),
                size: rgpui::size(ScaledPixels(12.0), ScaledPixels(12.0)),
            },
            shape_bounds: Bounds {
                origin: rgpui::Point::new(ScaledPixels(0.0), ScaledPixels(0.0)),
                size: rgpui::size(ScaledPixels(12.0), ScaledPixels(12.0)),
            },
            corner_radii: Default::default(),
            content_mask: Default::default(),
            color: rgpui::rgb(0xFF0000).into(),
            element_bounds: Bounds {
                origin: rgpui::Point::new(ScaledPixels(6.0), ScaledPixels(0.0)),
                size: rgpui::size(ScaledPixels(12.0), ScaledPixels(12.0)),
            },
            element_corner_radii: Default::default(),
            inset: 0,
            pad: 0,
        };
        let mut fb = Framebuffer::new(16, 12, [0, 0, 0, 255]);
        draw_shadow(&mut fb, &shadow);

        assert_eq!(pixel(&fb, 2, 5), [255, 0, 0]);
        assert_eq!(pixel(&fb, 8, 5), [0, 0, 0]);
    }

    #[test]
    fn blurred_shadow_fades_from_shape() {
        let shadow = rgpui::Shadow {
            order: 0,
            blur_radius: ScaledPixels(2.0),
            bounds: Bounds {
                origin: rgpui::Point::new(ScaledPixels(0.0), ScaledPixels(0.0)),
                size: rgpui::size(ScaledPixels(16.0), ScaledPixels(16.0)),
            },
            shape_bounds: Bounds {
                origin: rgpui::Point::new(ScaledPixels(4.0), ScaledPixels(4.0)),
                size: rgpui::size(ScaledPixels(8.0), ScaledPixels(8.0)),
            },
            corner_radii: Default::default(),
            content_mask: Default::default(),
            color: rgpui::rgb(0xFFFFFF).into(),
            element_bounds: Bounds {
                origin: rgpui::Point::new(ScaledPixels(100.0), ScaledPixels(100.0)),
                size: rgpui::size(ScaledPixels(8.0), ScaledPixels(8.0)),
            },
            element_corner_radii: Default::default(),
            inset: 0,
            pad: 0,
        };
        let mut fb = Framebuffer::new(16, 16, [0, 0, 0, 255]);
        draw_shadow(&mut fb, &shadow);

        let center = pixel(&fb, 8, 8)[0];
        let far = pixel(&fb, 0, 0)[0];
        assert!(
            center > 200,
            "shadow center should be near opaque, got {center}"
        );
        assert!(
            far < center,
            "shadow should fade toward bounds edge: {far} vs {center}"
        );
    }

    fn scaled_mask(width: f32, height: f32) -> rgpui::ContentMask<ScaledPixels> {
        rgpui::ContentMask {
            bounds: Bounds {
                origin: rgpui::Point::new(ScaledPixels(0.0), ScaledPixels(0.0)),
                size: rgpui::size(ScaledPixels(width), ScaledPixels(height)),
            },
        }
    }

    #[test]
    fn polychrome_sprites_decode_bgra_and_blend_alpha() {
        use rgpui::PlatformAtlas as _;
        use std::borrow::Cow;

        let atlas = TuiAtlas::new();
        // BGRA 输入：红不透明 + 绿半透明。
        let bytes = [0u8, 0, 255, 255, 0, 255, 0, 128];
        let mut build = || {
            Ok(Some((
                rgpui::size(rgpui::DevicePixels(2), rgpui::DevicePixels(1)),
                Cow::Borrowed(bytes.as_slice()),
            )))
        };
        let tile = atlas
            .get_or_insert_with(
                &rgpui::AtlasKey::Image(rgpui::RenderImageParams {
                    image_id: rgpui::ImageId(7),
                    frame_index: 0,
                }),
                &mut build,
            )
            .unwrap()
            .unwrap();
        let mut sprite = rgpui::PolychromeSprite {
            order: 0,
            pad: 0,
            grayscale: false,
            opacity: 1.0,
            tint_padding: [0; 2],
            tint: [1.0; 4],
            bounds: Bounds {
                origin: rgpui::Point::new(ScaledPixels(0.0), ScaledPixels(0.0)),
                size: rgpui::size(ScaledPixels(2.0), ScaledPixels(1.0)),
            },
            content_mask: Default::default(),
            corner_radii: Default::default(),
            tile,
            transformation: rgpui::TransformationMatrix::unit(),
        };
        let mut fb = Framebuffer::new(2, 1, [0, 0, 0, 255]);
        draw_polychrome_sprite(&mut fb, &atlas, &sprite);

        assert_eq!(pixel(&fb, 0, 0), [255, 0, 0]);
        let green = pixel(&fb, 1, 0);
        assert_eq!(green[0], 0);
        assert!((green[1] as i32 - 128).abs() <= 1);
        assert_eq!(green[2], 0);

        // 内容遮罩只保留左半像素。
        fb = Framebuffer::new(2, 1, [0, 0, 0, 255]);
        sprite.content_mask = scaled_mask(1.0, 1.0);
        draw_polychrome_sprite(&mut fb, &atlas, &sprite);
        assert_eq!(pixel(&fb, 0, 0), [255, 0, 0]);
        assert_eq!(pixel(&fb, 1, 0), [0, 0, 0]);

        // 变换矩阵：2×1 精灵横向放大 2 倍并平移 4px。
        sprite.content_mask = Default::default();
        sprite.transformation = rgpui::TransformationMatrix {
            rotation_scale: [[2.0, 0.0], [0.0, 1.0]],
            translation: [4.0, 0.0],
        };
        fb = Framebuffer::new(8, 1, [0, 0, 0, 255]);
        draw_polychrome_sprite(&mut fb, &atlas, &sprite);
        assert_eq!(pixel(&fb, 3, 0), [0, 0, 0]);
        // 局部坐标落在边缘 0.25px 处，覆盖率 0.75。
        assert!((pixel(&fb, 4, 0)[0] as i32 - 191).abs() <= 1);
        assert_eq!(pixel(&fb, 5, 0), [255, 0, 0]);
        assert_eq!(pixel(&fb, 6, 0), [0, 128, 0]);
        assert!((pixel(&fb, 7, 0)[1] as i32 - 96).abs() <= 1);
    }

    fn solid_image_tile(
        bytes: &[u8],
        width: u32,
        height: u32,
        image_id: usize,
    ) -> (std::sync::Arc<TuiAtlas>, rgpui::AtlasTile) {
        use rgpui::PlatformAtlas as _;
        use std::borrow::Cow;

        let atlas = TuiAtlas::new();
        let mut build = || {
            Ok(Some((
                rgpui::size(
                    rgpui::DevicePixels(width as i32),
                    rgpui::DevicePixels(height as i32),
                ),
                Cow::Borrowed(bytes),
            )))
        };
        let tile = atlas
            .get_or_insert_with(
                &rgpui::AtlasKey::Image(rgpui::RenderImageParams {
                    image_id: rgpui::ImageId(image_id),
                    frame_index: 0,
                }),
                &mut build,
            )
            .unwrap()
            .unwrap();
        (atlas, tile)
    }

    #[test]
    fn underlines_support_solid_wavy_and_alpha() {
        let solid = rgpui::Underline {
            order: 0,
            pad: 0,
            bounds: scaled_rect(8.0, 4.0),
            content_mask: Default::default(),
            color: rgpui::hsla(0.0, 0.0, 1.0, 0.5),
            thickness: ScaledPixels(2.0),
            wavy: 0,
        };
        let mut fb = Framebuffer::new(8, 4, [0, 0, 0, 255]);
        draw_underline(&mut fb, &solid);
        let blended = pixel(&fb, 4, 2);
        assert!((blended[0] as i32 - 128).abs() <= 1);
        assert_eq!(blended[1], blended[0]);

        let wavy = rgpui::Underline {
            bounds: scaled_rect(16.0, 8.0),
            color: rgpui::rgb(0xFFFFFF).into(),
            wavy: 1,
            ..solid
        };
        let mut fb = Framebuffer::new(16, 8, [0, 0, 0, 255]);
        draw_underline(&mut fb, &wavy);
        assert_eq!(pixel(&fb, 4, 0), [0, 0, 0]);
        let lit = (0..8)
            .flat_map(|y| (0..16).map(move |x| (x, y)))
            .filter(|&(x, y)| pixel(&fb, x, y)[0] > 0)
            .count();
        assert!(
            lit > 0 && lit < 16 * 8,
            "wavy underline should skip pixels, lit={lit}"
        );
    }

    #[test]
    fn monochrome_sprites_clip_and_blend_color_alpha() {
        let bytes = [0u8, 0, 0, 255, 0, 0, 0, 255];
        let (atlas, tile) = solid_image_tile(&bytes, 2, 1, 11);
        let sprite = rgpui::MonochromeSprite {
            order: 0,
            animation: rgpui::SpriteAnimationId::NONE,
            bounds: scaled_rect(2.0, 1.0),
            content_mask: scaled_mask(1.0, 1.0),
            color: rgpui::hsla(0.0, 1.0, 0.5, 0.5),
            tile,
            transformation: rgpui::TransformationMatrix::unit(),
        };
        let mut fb = Framebuffer::new(2, 1, [0, 0, 0, 255]);
        draw_sprite(&mut fb, &atlas, &sprite);
        let left = pixel(&fb, 0, 0);
        assert!((left[0] as i32 - 128).abs() <= 1);
        assert_eq!(pixel(&fb, 1, 0), [0, 0, 0]);

        let transformed = rgpui::MonochromeSprite {
            content_mask: Default::default(),
            transformation: rgpui::TransformationMatrix {
                rotation_scale: [[2.0, 0.0], [0.0, 1.0]],
                translation: [4.0, 0.0],
            },
            ..sprite
        };
        let mut fb = Framebuffer::new(8, 1, [0, 0, 0, 255]);
        draw_sprite(&mut fb, &atlas, &transformed);
        assert_eq!(pixel(&fb, 3, 0), [0, 0, 0]);
        assert!(pixel(&fb, 4, 0)[0] > 0);
        assert!(pixel(&fb, 7, 0)[0] > 0);
    }

    #[test]
    fn paths_stroke_is_visible() {
        let mut builder = rgpui::PathBuilder::stroke(rgpui::px(2.0));
        builder.move_to(rgpui::point(rgpui::px(2.0), rgpui::px(8.0)));
        builder.line_to(rgpui::point(rgpui::px(14.0), rgpui::px(8.0)));
        let painted = rgpui::PaintedPath::new(
            builder.build().expect("stroke path"),
            1.0,
            content_mask(16.0, 16.0),
            rgpui::Background::from(rgpui::rgb(0xFF0000)),
        );
        let mut fb = Framebuffer::new(16, 16, [0, 0, 0, 255]);
        draw_path(&mut fb, &painted);

        let hit = pixel(&fb, 8, 8);
        assert!(hit[0] > 200, "stroke should paint red, got {hit:?}");
        assert_eq!(pixel(&fb, 8, 1), [0, 0, 0]);
    }

    #[test]
    fn clipped_framebuffer_stores_only_the_clip_rect_in_logical_coordinates() {
        // Sixel Hybrid 的图片区域紧凑缓冲：逻辑尺寸 8×6，只存 (2,1)..(6,5)。
        let mut fb = Framebuffer::new_clipped(8, 6, (2, 1, 6, 5), [0, 0, 0, 255]);
        assert_eq!(fb.rgba.len(), 4 * 4 * 4);
        assert_eq!(fb.pixel_index(1, 1), None);
        assert_eq!(fb.pixel_index(2, 0), None);
        assert_eq!(fb.pixel_index(6, 4), None);
        assert_eq!(fb.pixel_index(2, 5), None);
        assert_eq!(fb.pixel_index(2, 1), Some(0));
        assert_eq!(fb.pixel_index(5, 4), Some((3 * 4 + 3) * 4));
        assert_eq!(fb.clip_rect(0, 0, 8, 6), (2, 1, 6, 5));

        fb.blend(2, 1, [255, 0, 0], 255);
        fb.blend(5, 4, [0, 255, 0], 255);
        assert_eq!(&fb.rgba[0..4], &[255, 0, 0, 255]);
        assert_eq!(&fb.rgba[60..64], &[0, 255, 0, 255]);
        assert!(
            fb.rgba[4..60]
                .as_chunks::<4>()
                .0
                .iter()
                .all(|px| px == &[0, 0, 0, 255])
        );
    }

    #[test]
    fn rasterize_graphics_clipped_keeps_quad_outside_clip_untouched() {
        let mut scene = rgpui::Scene::default();
        scene.insert_primitive(test_quad(
            scaled_rect(8.0, 6.0),
            Default::default(),
            Default::default(),
            rgpui::hsla(0.0, 0.0, 0.0, 0.0),
            rgpui::Background::from(rgpui::rgb(0xFF0000)),
            rgpui::ContentMask {
                bounds: scaled_rect(8.0, 6.0),
            },
            rgpui::TransformationMatrix::unit(),
        ));
        let atlas = TuiAtlas::new();
        let fb = rasterize_graphics_clipped(&scene, &atlas, 8, 6, (2, 1, 6, 5));
        assert_eq!(fb.rgba.len(), 4 * 4 * 4);
        // 裁剪区内的每格都应是纯红，紧凑缓冲没有越界写到其它逻辑坐标。
        assert!(
            fb.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|px| px == &[255, 0, 0, 255])
        );
    }
}
