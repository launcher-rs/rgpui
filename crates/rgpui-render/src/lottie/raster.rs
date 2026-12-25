//! Lottie 图层遮罩、效果与混合模式的 CPU 光栅合成（feature `lottie-raster`）。
//!
//! 核心 `Window::paint_path` 不提供任意矢量路径裁剪、图层效果或混合模式；当一帧
//! 包含遮罩 / 效果 / 非正常混合模式时，本模块用 `tiny-skia` 把各图层绘到离屏
//! RGBA8 缓冲，按 [`super::fx`] 的 W3C 公式逐层合成，再经 `RenderImage` 贴回窗口。
//! 渐变在光栅图层退化为首停止点纯色，文本层在合成图之后单独排版绘制。

use std::sync::Arc;

use rgpui::{
    Bounds, Corners, Hsla, Pixels, RenderImage, Rgba, Window, point, px, size, swap_rgba_pa_to_bgra,
};
use tiny_skia::{Color, FillRule, Mask, Paint, PathBuilder, Pixmap, Shader, Stroke, Transform};

use crate::svg::SvgPaint;

use super::eval::{LottieFrame, LottieImageDraw, LottieMaskDraw, LottieShape};
use super::geom::LottieBezierPath;
use super::model::{LottieAsset, LottieBlendMode, LottieMaskMode};
use super::render::{LottieImageResolver, ViewMap};

/// 把 Lottie 内嵌 base64 图片资源解码为核心 `RenderImage`（BGRA8）。
pub fn decode_lottie_image(asset: &LottieAsset) -> Option<Arc<RenderImage>> {
    let LottieAsset::Image {
        embedded: Some(data),
        ..
    } = asset
    else {
        return None;
    };
    let bytes = super::eval::decode_embedded_base64(data)?;
    let rgba = image::load_from_memory(&bytes).ok()?.to_rgba8();
    let mut raw = rgba.as_raw().clone();
    for pixel in raw.chunks_exact_mut(4) {
        swap_rgba_pa_to_bgra(pixel);
    }
    let bgra = image::RgbaImage::from_raw(rgba.width(), rgba.height(), raw)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(bgra)])))
}

/// 最大光栅缓冲边长（防止大合成造成过量内存分配）。
const MAX_RASTER_SIDE: u32 = 4096;

/// 合成视口对应的光栅缓冲尺寸。
fn raster_size(map: &ViewMap) -> (u32, u32) {
    let width = (map.view_box[2] * map.scale)
        .round()
        .clamp(1.0, MAX_RASTER_SIDE as f32) as u32;
    let height = (map.view_box[3] * map.scale)
        .round()
        .clamp(1.0, MAX_RASTER_SIDE as f32) as u32;
    (width, height)
}

/// 把整帧按图层顺序光栅化、应用遮罩/效果/混合模式并贴回窗口；成功返回 `true`。
pub(super) fn paint_composited_frame(
    frame: &LottieFrame,
    window: &mut Window,
    bounds: Bounds<Pixels>,
    map: &ViewMap,
    resolver: &LottieImageResolver<'_>,
) -> bool {
    let (width, height) = raster_size(map);
    let Some(mut output) = Pixmap::new(width, height) else {
        return false;
    };
    for layer in &frame.layers {
        let Some(mut layer_pix) = Pixmap::new(width, height) else {
            return false;
        };
        draw_layer_shapes(&mut layer_pix, &layer.shapes, map);
        draw_layer_images(&mut layer_pix, &layer.images, map, resolver);
        if !layer.masks.is_empty() {
            let Some(mask) = build_combined_mask(&layer.masks, width, height, map) else {
                continue;
            };
            apply_alpha_mask(layer_pix.data_mut(), &mask);
        }
        if !layer.effects.is_empty() {
            super::fx::apply_effects(
                layer_pix.data_mut(),
                width,
                height,
                &layer.effects,
                map.scale,
            );
        }
        super::fx::composite_premultiplied(output.data_mut(), layer_pix.data(), layer.blend_mode);
    }
    let mut raw = output.take();
    for pixel in raw.chunks_exact_mut(4) {
        swap_rgba_pa_to_bgra(pixel);
    }
    let Some(buffer) = image::RgbaImage::from_raw(width, height, raw) else {
        return false;
    };
    let render_image = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
    let origin = point(
        bounds.left() + px(map.offset_x),
        bounds.top() + px(map.offset_y),
    );
    let rect = Bounds::new(origin, size(px(width as f32), px(height as f32)));
    window
        .paint_image(rect, Corners::all(px(0.0)), render_image, 0, false)
        .is_ok()
}

/// 把形状列表绘到离屏图层（含虚线拆分后的独立开放子路径）。
fn draw_layer_shapes(pixmap: &mut Pixmap, shapes: &[LottieShape], map: &ViewMap) {
    for shape in shapes {
        let Some(path) = build_skia_path(&shape.path, map) else {
            continue;
        };
        if let Some((paint, rule)) = &shape.fill {
            let skia_paint = solid_paint(*first_color(paint));
            let fill_rule = match rule {
                rgpui::FillRule::EvenOdd => FillRule::EvenOdd,
                rgpui::FillRule::NonZero => FillRule::Winding,
            };
            pixmap.fill_path(&path, &skia_paint, fill_rule, Transform::identity(), None);
        }
        if let Some((paint, stroke)) = &shape.stroke {
            let skia_paint = solid_paint(*first_color(paint));
            let line_cap = match stroke.line_cap {
                rgpui::LineCap::Round => tiny_skia::LineCap::Round,
                rgpui::LineCap::Square => tiny_skia::LineCap::Square,
                rgpui::LineCap::Butt => tiny_skia::LineCap::Butt,
            };
            let line_join = match stroke.line_join {
                rgpui::LineJoin::Round => tiny_skia::LineJoin::Round,
                rgpui::LineJoin::Bevel => tiny_skia::LineJoin::Bevel,
                rgpui::LineJoin::Miter | rgpui::LineJoin::MiterClip => tiny_skia::LineJoin::Miter,
            };
            let stroke_style = Stroke {
                width: stroke.width * map.scale,
                miter_limit: stroke.miter_limit,
                line_cap,
                line_join,
                dash: None,
            };
            pixmap.stroke_path(
                &path,
                &skia_paint,
                &stroke_style,
                Transform::identity(),
                None,
            );
        }
    }
}

/// 把图片层按外接四边形采样贴入离屏图层（最近邻采样）。
fn draw_layer_images(
    pixmap: &mut Pixmap,
    images: &[LottieImageDraw],
    map: &ViewMap,
    resolver: &LottieImageResolver<'_>,
) {
    let width = pixmap.width() as usize;
    let height = pixmap.height() as usize;
    for image in images {
        let Some(data) = resolver(image) else {
            continue;
        };
        let (Some(bytes), src_size) = (data.as_bytes(0), data.size(0)) else {
            continue;
        };
        let (sw, sh) = (src_size.width.0 as usize, src_size.height.0 as usize);
        if sw == 0 || sh == 0 || bytes.len() < sw * sh * 4 {
            continue;
        }
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for corner in &image.corners {
            let p = map.map_pixels(*corner);
            min_x = min_x.min(p[0]);
            min_y = min_y.min(p[1]);
            max_x = max_x.max(p[0]);
            max_y = max_y.max(p[1]);
        }
        if !min_x.is_finite() || max_x <= min_x || max_y <= min_y {
            continue;
        }
        let x0 = min_x.floor().max(0.0) as usize;
        let y0 = min_y.floor().max(0.0) as usize;
        let x1 = max_x.ceil().min(width as f32) as usize;
        let y1 = max_y.ceil().min(height as f32) as usize;
        for y in y0..y1 {
            let v = ((y as f32 + 0.5 - min_y) / (max_y - min_y)).clamp(0.0, 0.9999);
            let sy = (v * sh as f32) as usize;
            for x in x0..x1 {
                let u = ((x as f32 + 0.5 - min_x) / (max_x - min_x)).clamp(0.0, 0.9999);
                let sx = (u * sw as f32) as usize;
                // RenderImage 为 BGRA8，转回 RGBA 后预乘图层不透明度。
                let bgra = &bytes[(sy * sw + sx) * 4..(sy * sw + sx) * 4 + 4];
                let straight = super::fx::unpremultiply([bgra[2], bgra[1], bgra[0], bgra[3]]);
                let premul = super::fx::premultiply([
                    straight[0],
                    straight[1],
                    straight[2],
                    (straight[3] * image.opacity).clamp(0.0, 1.0),
                ]);
                let mut pixel = [0_u8; 4];
                pixel.copy_from_slice(&premul);
                let out = (y * width + x) * 4;
                super::fx::composite_premultiplied(
                    &mut pixmap.data_mut()[out..out + 4],
                    &pixel,
                    LottieBlendMode::Normal,
                );
            }
        }
    }
}

/// 合成图层的所有遮罩为单张 alpha 蒙版。
fn build_combined_mask(
    masks: &[LottieMaskDraw],
    width: u32,
    height: u32,
    map: &ViewMap,
) -> Option<Mask> {
    let mut mask = Mask::new(width, height)?;
    let mut has_mask = false;
    for item in masks {
        if !apply_mask(&mut mask, item, map, has_mask) {
            continue;
        }
        has_mask = true;
    }
    has_mask.then_some(mask)
}

/// 把蒙版 alpha 乘到预乘 RGBA8 图层上。
fn apply_alpha_mask(pixels: &mut [u8], mask: &Mask) {
    for (pixel, alpha) in pixels.chunks_exact_mut(4).zip(mask.data()) {
        let factor = *alpha as u32;
        for channel in pixel.iter_mut() {
            *channel = ((*channel as u32 * factor + 127) / 255).min(255) as u8;
        }
    }
}

/// 把单条遮罩按 Lottie 模式合成到累计遮罩。
fn apply_mask(mask: &mut Mask, item: &LottieMaskDraw, map: &ViewMap, has_existing: bool) -> bool {
    if item.mode == LottieMaskMode::None || item.opacity <= 0.0 {
        return false;
    }
    let Some(path) = build_skia_path(&item.path, map) else {
        return false;
    };
    let Some(mut submask) = Mask::new(mask.width(), mask.height()) else {
        return false;
    };
    submask.fill_path(&path, FillRule::Winding, true, Transform::identity());
    if item.inverted {
        submask.invert();
    }
    let opacity = item.opacity.clamp(0.0, 1.0);
    for (current, value) in mask.data_mut().iter_mut().zip(submask.data()) {
        let weighted = (*value as f32 * opacity).round() as u8;
        *current = match item.mode {
            LottieMaskMode::Add => (*current).max(weighted),
            LottieMaskMode::Subtract => (*current).min(255 - weighted),
            LottieMaskMode::Intersect => {
                if has_existing {
                    (*current).min(weighted)
                } else {
                    weighted
                }
            }
            LottieMaskMode::None => *current,
        };
    }
    true
}

/// 把 Lottie 贝塞尔路径转换为 tiny-skia 路径（合成坐标 → 光栅像素坐标）。
fn build_skia_path(geometry: &LottieBezierPath, map: &ViewMap) -> Option<tiny_skia::Path> {
    let mut builder = PathBuilder::new();
    for subpath in &geometry.subpaths {
        let Some(first) = subpath.segments.first() else {
            continue;
        };
        let start = map.map_pixels(first.p0);
        builder.move_to(start[0], start[1]);
        for segment in &subpath.segments {
            let c1 = map.map_pixels(segment.c1);
            let c2 = map.map_pixels(segment.c2);
            let end = map.map_pixels(segment.p3);
            builder.cubic_to(c1[0], c1[1], c2[0], c2[1], end[0], end[1]);
        }
        if subpath.closed {
            builder.close();
        }
    }
    builder.finish()
}

/// 取画刷首个停止点颜色（遮罩层渐变降级为纯色）。
fn first_color(paint: &SvgPaint) -> &Hsla {
    match paint {
        SvgPaint::Solid(color) => color,
        SvgPaint::Linear(spec) => spec.stops.first().map(|stop| &stop.color).unwrap_or(&WHITE),
        SvgPaint::Radial(spec) => spec.stops.first().map(|stop| &stop.color).unwrap_or(&WHITE),
        SvgPaint::Conic(spec) => spec.stops.first().map(|stop| &stop.color).unwrap_or(&WHITE),
    }
}

/// 兜底白色。
static WHITE: Hsla = Hsla {
    h: 0.0,
    s: 0.0,
    l: 1.0,
    a: 1.0,
};

/// 把 `Hsla` 转成 tiny-skia 纯色画刷。
fn solid_paint(color: Hsla) -> Paint<'static> {
    let rgba = Rgba::from(color);
    Paint {
        shader: Shader::SolidColor(Color::from_rgba8(
            (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u8,
            (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u8,
            (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u8,
            (rgba.a.clamp(0.0, 1.0) * 255.0).round() as u8,
        )),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造矩形遮罩绘制项。
    fn rect_mask(mode: LottieMaskMode, x0: f32, x1: f32, inverted: bool) -> LottieMaskDraw {
        LottieMaskDraw {
            mode,
            path: LottieBezierPath::rounded_rect([(x0 + x1) * 0.5, 50.0], [x1 - x0, 100.0], 0.0),
            opacity: 1.0,
            inverted,
        }
    }

    /// 构造 100×100 像素、1:1 映射的视图。
    fn view_map() -> ViewMap {
        ViewMap::new(
            Bounds::new(point(px(0.0), px(0.0)), size(px(100.0), px(100.0))),
            [0.0, 0.0, 100.0, 100.0],
        )
    }

    /// 读取遮罩像素透明度。
    fn alpha_at(mask: &Mask, x: usize, y: usize) -> u8 {
        mask.data()[y * mask.width() as usize + x]
    }

    /// Add / Subtract / Intersect / Inverted 四种遮罩模式合成正确。
    #[test]
    fn combines_mask_modes() {
        let map = view_map();
        let mut mask = Mask::new(100, 100).unwrap();
        assert!(apply_mask(
            &mut mask,
            &rect_mask(LottieMaskMode::Add, 10.0, 90.0, false),
            &map,
            false
        ));
        assert!(alpha_at(&mask, 50, 50) > 250);
        assert_eq!(alpha_at(&mask, 5, 50), 0);

        assert!(apply_mask(
            &mut mask,
            &rect_mask(LottieMaskMode::Subtract, 40.0, 60.0, false),
            &map,
            true
        ));
        assert!(alpha_at(&mask, 50, 50) < 5, "相减区域内应被挖空");
        assert!(alpha_at(&mask, 20, 50) > 250);

        // Intersect 首次单独作用时应以自身区域为起点。
        let mut only_intersect = Mask::new(100, 100).unwrap();
        assert!(apply_mask(
            &mut only_intersect,
            &rect_mask(LottieMaskMode::Intersect, 40.0, 60.0, false),
            &map,
            false
        ));
        assert!(alpha_at(&only_intersect, 50, 50) > 250);
        assert_eq!(alpha_at(&only_intersect, 20, 50), 0);

        let mut inverted = Mask::new(100, 100).unwrap();
        assert!(apply_mask(
            &mut inverted,
            &rect_mask(LottieMaskMode::Add, 40.0, 60.0, true),
            &map,
            false
        ));
        assert!(alpha_at(&inverted, 50, 50) < 5);
        assert!(alpha_at(&inverted, 20, 50) > 250);
    }

    /// 蒙版 alpha 正确裁剪预乘像素。
    #[test]
    fn alpha_mask_clips_premultiplied_pixels() {
        let mut pixels = vec![255_u8; 4];
        let mask = Mask::new(1, 1).unwrap();
        apply_alpha_mask(&mut pixels, &mask);
        assert_eq!(pixels, [0, 0, 0, 0]);
    }
}
