//! 经核心 [`Window::paint_atlas_sprites`] 的 GPU 实例化精灵批路径。
//!
//! 与 [`super::SpriteSurface`] 的 CPU 光栅化路径相比，本模块不逐像素烘焙整帧，
//! 也不上传整帧纹理：RGBA8 图集转换一次 BGRA8 后按内容哈希注册到核心平台图集
//! （跨帧复用），每个烘焙后的 [`SpriteQuad`] 转为核心 [`AtlasSprite`] 由
//! Windows D3D11 / Linux·Android wgpu / macOS Metal 既有实例化管线绘制。

use rgpui::{
    AtlasSprite, Bounds, DevicePixels, Hsla, Pixels, Point, TransformationMatrix, Window, fill,
    point, px, size,
};

use super::{Atlas, Camera2D, ClipRect, SpriteBatch, SpriteError, SpriteQuad};

/// 把精灵批直接提交给核心 GPU 实例化管线，返回实际绘制的四边形数。
///
/// `bounds` 为目标区域在窗口中的逻辑像素矩形；`clip` 与 `SpriteBatch::build` 的裁剪一致。
/// 背景色在精灵之前绘制；不需要背景时传 `None`。图集应为稳定复用的资源：每帧变化像素
/// 会不断占用新的核心图集瓦片。
pub fn paint_batch(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    atlas: &Atlas,
    batch: &SpriteBatch,
    camera: Camera2D,
    clip: Option<ClipRect>,
    background: Option<Hsla>,
) -> Result<usize, SpriteError> {
    if bounds.size.width.as_f32() <= 0.0 || bounds.size.height.as_f32() <= 0.0 {
        return Err(SpriteError::InvalidSize);
    }
    if atlas.width() == 0 || atlas.height() == 0 {
        return Err(SpriteError::InvalidSize);
    }
    if let Some(background) = background {
        window.paint_quad(fill(bounds, background));
    }

    let pixels = atlas.pixels();
    let expected = (atlas.width() as usize)
        .checked_mul(atlas.height() as usize)
        .and_then(|count| count.checked_mul(4))
        .ok_or(SpriteError::InvalidSize)?;
    if pixels.len() != expected {
        return Err(SpriteError::InvalidPixelLength {
            expected,
            actual: pixels.len(),
        });
    }
    // 核心 RenderImage / 平台图集统一使用 BGRA8 字节顺序。
    let mut bgra = Vec::with_capacity(expected);
    for rgba in pixels.chunks_exact(4) {
        bgra.extend_from_slice(&[rgba[2], rgba[1], rgba[0], rgba[3]]);
    }

    let clip_bounds = clip.map(|clip| Bounds {
        origin: point(
            bounds.origin.x + px(clip.x as f32),
            bounds.origin.y + px(clip.y as f32),
        ),
        size: size(px(clip.width as f32), px(clip.height as f32)),
    });
    let mut sprites = Vec::with_capacity(batch.len());
    for quad in batch.build(atlas, camera, clip) {
        if let Some(mut sprite) = quad_to_atlas_sprite(&quad, atlas, bounds.origin) {
            if let Some(clip) = clip_bounds {
                sprite = sprite.clip(clip);
            }
            sprites.push(sprite);
        }
    }

    let atlas_size = size(
        DevicePixels(atlas.width() as i32),
        DevicePixels(atlas.height() as i32),
    );
    window
        .paint_atlas_sprites(atlas_size, &bgra, &sprites)
        .map_err(|err| SpriteError::Paint(err.to_string()))?;
    Ok(sprites.len())
}

/// 把烘焙后的四边形反解为核心 [`AtlasSprite`]。
///
/// 核心 `PolychromeSprite` 用「外接矩形 + 2×2 旋转缩放 + 平移」表示仿射四边形，
/// 与 `SpriteQuad` 的四角一一对应（正交相机下一定是平行四边形）。UV 翻转通过负
/// 图集瓦片尺寸表达，与 `SpriteQuad::uv` 的角顺序一致。
fn quad_to_atlas_sprite(
    quad: &SpriteQuad,
    atlas: &Atlas,
    origin: Point<Pixels>,
) -> Option<AtlasSprite> {
    let [p0, p1, _, p3] = quad.corners;
    let min_x = quad
        .corners
        .iter()
        .map(|corner| corner[0])
        .fold(f32::MAX, f32::min);
    let max_x = quad
        .corners
        .iter()
        .map(|corner| corner[0])
        .fold(f32::MIN, f32::max);
    let min_y = quad
        .corners
        .iter()
        .map(|corner| corner[1])
        .fold(f32::MAX, f32::min);
    let max_y = quad
        .corners
        .iter()
        .map(|corner| corner[1])
        .fold(f32::MIN, f32::max);
    let width = max_x - min_x;
    let height = max_y - min_y;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let dx1 = p1[0] - p0[0];
    let dy1 = p1[1] - p0[1];
    let dx3 = p3[0] - p0[0];
    let dy3 = p3[1] - p0[1];
    let a = dx1 / width;
    let b = dy1 / width;
    let c = dx3 / height;
    let d = dy3 / height;
    // 核心着色器对整个 bounds（含窗口原点）施加仿射：`position = 窗口坐标 + 局部`,
    // 再计算 `rotation_scale * position + translation`。因此平移必须同时抵消窗口原点
    // 分量，否则 `bounds.origin` 非零且精灵有旋转时会被额外平移 `(I - R) * origin`。
    let abs_min_x = origin.x.as_f32() + min_x;
    let abs_min_y = origin.y.as_f32() + min_y;
    let transformation = TransformationMatrix {
        rotation_scale: [[a, c], [b, d]],
        translation: [
            origin.x.as_f32() + p0[0] - (a * abs_min_x + c * abs_min_y),
            origin.y.as_f32() + p0[1] - (b * abs_min_x + d * abs_min_y),
        ],
    };

    let u0 = quad.uv.iter().map(|uv| uv[0]).fold(f32::MAX, f32::min);
    let u1 = quad.uv.iter().map(|uv| uv[0]).fold(f32::MIN, f32::max);
    let v0 = quad.uv.iter().map(|uv| uv[1]).fold(f32::MAX, f32::min);
    let v1 = quad.uv.iter().map(|uv| uv[1]).fold(f32::MIN, f32::max);
    let rx = (u0 * atlas.width() as f32).round() as u32;
    let ry = (v0 * atlas.height() as f32).round() as u32;
    let rw = ((u1 - u0) * atlas.width() as f32).round() as u32;
    let rh = ((v1 - v0) * atlas.height() as f32).round() as u32;
    if rw == 0 || rh == 0 {
        return None;
    }

    let bounds = Bounds {
        origin: point(origin.x + px(min_x), origin.y + px(min_y)),
        size: size(px(width), px(height)),
    };
    let tint = quad.tint;
    Some(
        AtlasSprite::new([rx, ry, rw, rh], bounds)
            .transformation(transformation)
            .tint([
                tint[0] as f32 / 255.0,
                tint[1] as f32 / 255.0,
                tint[2] as f32 / 255.0,
                1.0,
            ])
            .opacity(tint[3] as f32 / 255.0)
            .flip_x(quad.uv[0][0] > quad.uv[1][0])
            .flip_y(quad.uv[0][1] > quad.uv[3][1]),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sprite::Sprite;

    /// 用三端着色器一致的行点乘公式
    /// `[dot(rotation_scale[0], position), dot(rotation_scale[1], position)] + translation`
    /// 还原四边形四角，验证仿射反解正确。
    fn transformed_corner(sprite: &AtlasSprite, unit: [f32; 2]) -> [f32; 2] {
        let r = sprite.transformation.rotation_scale;
        let t = sprite.transformation.translation;
        let position = [
            unit[0] * sprite.bounds.size.width.as_f32() + sprite.bounds.origin.x.as_f32(),
            unit[1] * sprite.bounds.size.height.as_f32() + sprite.bounds.origin.y.as_f32(),
        ];
        [
            r[0][0] * position[0] + r[0][1] * position[1] + t[0],
            r[1][0] * position[0] + r[1][1] * position[1] + t[1],
        ]
    }

    #[test]
    fn quad_to_atlas_sprite_preserves_corners_uv_and_tint() {
        let atlas = Atlas::from_rgba(16, 16, vec![255u8; 16 * 16 * 4]).unwrap();
        let region = crate::sprite::AtlasRegion {
            x: 2,
            y: 3,
            width: 4,
            height: 5,
        };
        let mut batch = SpriteBatch::new(64, 64);
        batch.push(
            Sprite::new(region)
                .position(32.0, 40.0)
                .size(10.0, 20.0)
                .rotation(0.7)
                .scale(1.2, 0.8)
                .tint([100, 150, 200, 128])
                .flip(true, false),
        );
        let quads = batch.build(&atlas, Camera2D::default(), None);
        assert_eq!(quads.len(), 1);
        // 用非零窗口原点：着色器对含窗口原点的绝对坐标施加仿射，必须验证平移已抵消
        // 原点分量，否则旋转后的精灵会整体偏移 `(I - R) * origin`。
        let origin = point(px(120.0), px(80.0));
        let sprite = quad_to_atlas_sprite(&quads[0], &atlas, origin).unwrap();
        assert_eq!(sprite.region, [2, 3, 4, 5]);
        assert!(sprite.flip_x);
        assert!(!sprite.flip_y);
        assert!((sprite.opacity - 128.0 / 255.0).abs() < 1e-5);
        assert!((sprite.tint[0] - 100.0 / 255.0).abs() < 1e-5);
        let units = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        for (corner, unit) in quads[0].corners.iter().zip(units) {
            let restored = transformed_corner(&sprite, unit);
            let expected = [corner[0] + 120.0, corner[1] + 80.0];
            assert!(
                (restored[0] - expected[0]).abs() < 1e-3
                    && (restored[1] - expected[1]).abs() < 1e-3,
                "角点不一致：{restored:?} vs {expected:?}"
            );
        }
    }
}
