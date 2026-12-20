// 无头渲染器在 `test-support` feature 后才导出，整套 oracle 测试随之门控。
#![cfg(feature = "test-support")]

//! 增量重画正确性 oracle：验证「只重画脏区」与「整帧重画」逐像素一致。
//!
//! GPU 局部提交的命门是：交换链纹理是几帧前的，必须把那几帧的脏区并起来重画，
//! 且脏区外必须原样保留上一帧。这里在同一张离屏纹理上先整帧画 `previous`、
//! 再带 scissor 增量画 `current`，与整帧画 `current` 的结果逐像素比对。
//! 脏区由测试显式给出（不依赖场景自动产生的 damage），因此本机无头平台也能验证。

use rgpui::{
    Bounds, ContentMask, DevicePixels, Hsla, Point, Quad, ScaledPixels, Scene, Size, hsla,
    solid_background,
};
use rgpui_wgpu::WgpuRenderer;

/// 无 GPU adapter 的 runner 跳过 oracle；渲染器初始化的其他错误仍然失败。
fn headless_renderer(size: Size<DevicePixels>) -> Option<WgpuRenderer> {
    match WgpuRenderer::new_headless(size, false) {
        Ok(renderer) => Some(renderer),
        Err(error) if error.to_string().contains("No GPU adapters found") => {
            eprintln!("跳过：当前环境没有 GPU adapter，无法运行增量 oracle 测试");
            None
        }
        Err(error) => panic!("无头渲染器创建失败: {error}"),
    }
}

fn bounds(x: f32, y: f32, w: f32, h: f32) -> Bounds<ScaledPixels> {
    Bounds {
        origin: Point {
            x: ScaledPixels(x),
            y: ScaledPixels(y),
        },
        size: Size {
            width: ScaledPixels(w),
            height: ScaledPixels(h),
        },
    }
}

fn solid_quad(b: Bounds<ScaledPixels>, color: Hsla) -> Quad {
    Quad {
        bounds: b,
        content_mask: ContentMask { bounds: b },
        background: solid_background(color),
        border_color: color,
        ..Quad::default()
    }
}

/// 整帧画出的参考像素。
fn full_pixels(renderer: &mut WgpuRenderer, scene: &Scene, size: Size<DevicePixels>) -> Vec<u8> {
    let (_, _, pixels) = renderer
        .render_scene_to_pixels_at(scene, size)
        .expect("整帧回读失败");
    pixels
}

fn assert_pixels_equal(a: &[u8], b: &[u8], label: &str) {
    assert_eq!(a.len(), b.len(), "{label}: 像素长度不一致");
    let mut first_diff = None;
    for (i, (x, y)) in a.iter().zip(b.iter()).enumerate() {
        if x != y {
            first_diff = Some((i, *x, *y));
            break;
        }
    }
    if let Some((i, x, y)) = first_diff {
        let pixel = i / 4;
        panic!("{label}: 第 {pixel} 像素不一致（字节 {i}）—— 增量={x} 全量={y}");
    }
}

/// 脏区内方块换色：增量重画的结果必须与整帧重画逐像素一致。
#[test]
fn delta_matches_full_when_only_dirty_rect_changes() {
    let size = Size {
        width: DevicePixels(16),
        height: DevicePixels(16),
    };
    let Some(mut renderer) = headless_renderer(size) else {
        return;
    };

    let red = hsla(0.0, 1.0, 0.5, 1.0);
    let green = hsla(0.33, 1.0, 0.5, 1.0);
    let blue = hsla(0.66, 1.0, 0.5, 1.0);

    // 两帧共享同一全屏红底；差异只在中央 6x6 方块（绿 → 蓝）。
    let mut previous = Scene::default();
    previous.insert_primitive(solid_quad(bounds(0.0, 0.0, 16.0, 16.0), red));
    previous.insert_primitive(solid_quad(bounds(5.0, 5.0, 6.0, 6.0), green));
    previous.finish();

    let mut current = Scene::default();
    current.insert_primitive(solid_quad(bounds(0.0, 0.0, 16.0, 16.0), red));
    current.insert_primitive(solid_quad(bounds(5.0, 5.0, 6.0, 6.0), blue));
    current.finish();

    let expected = full_pixels(&mut renderer, &current, size);

    // 脏区恰好覆盖方块；脏区外的红底必须靠 Load 从 previous 保留。
    let dirty = wgpu::Rect {
        x: 5,
        y: 5,
        w: 6,
        h: 6,
    };
    let (w, h, actual) = renderer
        .render_delta_to_pixels(&previous, &current, dirty, size)
        .expect("增量回读失败");
    assert_eq!((w, h), (16, 16));
    assert_pixels_equal(&actual, &expected, "脏区内换色");
}

/// 半透明混合：脏区外已混合好的像素靠 Load 保留，必须与整帧重画一致。
#[test]
fn delta_matches_full_with_blended_pixels_outside_dirty_rect() {
    let size = Size {
        width: DevicePixels(16),
        height: DevicePixels(16),
    };
    let Some(mut renderer) = headless_renderer(size) else {
        return;
    };

    let red = hsla(0.0, 1.0, 0.5, 1.0);
    let blue = hsla(0.66, 1.0, 0.5, 1.0); // 不透明蓝，做脏区内的变化
    let translucent_green = hsla(0.33, 1.0, 0.5, 0.5); // 半透明绿，覆盖全屏

    // 两帧都有半透明绿叠在红底上（脏区外也有混合）；差异只在中央蓝块。
    let scene_with = |block_color: Hsla| {
        let mut scene = Scene::default();
        scene.insert_primitive(solid_quad(bounds(0.0, 0.0, 16.0, 16.0), red));
        scene.insert_primitive(solid_quad(bounds(5.0, 5.0, 6.0, 6.0), block_color));
        scene.insert_primitive(solid_quad(bounds(0.0, 0.0, 16.0, 16.0), translucent_green));
        scene.finish();
        scene
    };
    let previous = scene_with(red);
    let current = scene_with(blue);

    let expected = full_pixels(&mut renderer, &current, size);
    let dirty = wgpu::Rect {
        x: 5,
        y: 5,
        w: 6,
        h: 6,
    };
    let (_, _, actual) = renderer
        .render_delta_to_pixels(&previous, &current, dirty, size)
        .expect("增量回读失败");
    assert_pixels_equal(&actual, &expected, "半透明混合");
}

/// 反向验证：脏区漏掉变化像素时，增量结果必须和全量不同——证明 oracle 不是永真。
#[test]
fn delta_detects_missed_damage() {
    let size = Size {
        width: DevicePixels(16),
        height: DevicePixels(16),
    };
    let Some(mut renderer) = headless_renderer(size) else {
        return;
    };

    let red = hsla(0.0, 1.0, 0.5, 1.0);
    let blue = hsla(0.66, 1.0, 0.5, 1.0);

    let mut previous = Scene::default();
    previous.insert_primitive(solid_quad(bounds(0.0, 0.0, 16.0, 16.0), red));
    previous.finish();

    let mut current = Scene::default();
    current.insert_primitive(solid_quad(bounds(0.0, 0.0, 16.0, 16.0), red));
    current.insert_primitive(solid_quad(bounds(4.0, 4.0, 8.0, 8.0), blue));
    current.finish();

    let expected = full_pixels(&mut renderer, &current, size);

    // 脏区只盖到蓝块左半，右半的变化被漏掉。
    let dirty = wgpu::Rect {
        x: 4,
        y: 4,
        w: 4,
        h: 8,
    };
    let (_, _, actual) = renderer
        .render_delta_to_pixels(&previous, &current, dirty, size)
        .expect("增量回读失败");
    assert_ne!(
        actual, expected,
        "脏区漏掉蓝块右半时，增量结果应暴露差异（否则 oracle 无效）"
    );
}

/// 跨帧累积：首帧全量 + 后续帧只在脏区重画，每一帧的结果都必须与「逐帧全量」
/// 完全一致。这正是生产累积纹理（颜色 `Load` + scissor）跨帧保留的核心机制。
#[test]
fn accumulated_frames_match_full_redraw() {
    let size = Size {
        width: DevicePixels(16),
        height: DevicePixels(16),
    };
    let Some(mut renderer) = headless_renderer(size) else {
        return;
    };

    let red = hsla(0.0, 1.0, 0.5, 1.0);
    let green = hsla(0.33, 1.0, 0.5, 1.0);
    let blue = hsla(0.66, 1.0, 0.5, 1.0);

    // 三帧共享全屏红底；变化集中在不同方块。
    let frame_with = |block_color: Hsla, x: f32| {
        let mut scene = Scene::default();
        scene.insert_primitive(solid_quad(bounds(0.0, 0.0, 16.0, 16.0), red));
        scene.insert_primitive(solid_quad(bounds(x, 5.0, 6.0, 6.0), block_color));
        scene.finish();
        scene
    };
    let f0 = frame_with(green, 2.0);
    let f1 = frame_with(blue, 2.0); // 换色：脏区 (2,5,6,6)
    let f2 = frame_with(blue, 9.0); // 移动：需要覆盖旧块与新块

    // 逐帧全量的参考结果。
    let expected0 = full_pixels(&mut renderer, &f0, size);
    let expected1 = full_pixels(&mut renderer, &f1, size);
    let expected2 = full_pixels(&mut renderer, &f2, size);

    // 同一张累积纹理：首帧全量，后两帧按脏区增量。
    // f2 的脏区取旧块与新块的并集 (2,5)-(15,11)。
    let frames = [
        (
            &f0,
            wgpu::Rect {
                x: 0,
                y: 0,
                w: 16,
                h: 16,
            },
        ),
        (
            &f1,
            wgpu::Rect {
                x: 2,
                y: 5,
                w: 6,
                h: 6,
            },
        ),
        (
            &f2,
            wgpu::Rect {
                x: 2,
                y: 5,
                w: 13,
                h: 6,
            },
        ),
    ];
    let actual = renderer
        .render_accumulated_to_pixels(&frames, size)
        .expect("累积回读失败");
    assert_eq!(actual.len(), 3);
    assert_pixels_equal(&actual[0], &expected0, "累积首帧");
    assert_pixels_equal(&actual[1], &expected1, "累积换色帧");
    assert_pixels_equal(&actual[2], &expected2, "累积移动帧");
}

/// 窗口 resize：尺寸变化时累积纹理必须重建并回退整帧重画。若错误沿用旧尺寸
/// 纹理做增量 Load，新扩展区域会缺块/错位，逐像素比对必然失败。
#[test]
fn resize_rebuilds_accumulation_and_matches_full_redraw() {
    let size16 = Size {
        width: DevicePixels(16),
        height: DevicePixels(16),
    };
    let size24x20 = Size {
        width: DevicePixels(24),
        height: DevicePixels(20),
    };
    let Some(mut renderer) = headless_renderer(size16) else {
        return;
    };

    let red = hsla(0.0, 1.0, 0.5, 1.0);
    let green = hsla(0.33, 1.0, 0.5, 1.0);
    let blue = hsla(0.66, 1.0, 0.5, 1.0);

    let frame = |w: f32, h: f32, block_color: Hsla, x: f32, y: f32| {
        let mut scene = Scene::default();
        scene.insert_primitive(solid_quad(bounds(0.0, 0.0, w, h), red));
        scene.insert_primitive(solid_quad(bounds(x, y, 6.0, 6.0), block_color));
        scene.finish();
        scene
    };

    // f0/f1 在 16x16；f2 resize 到 24x20；f3 在新尺寸下继续增量。
    let f0 = frame(16.0, 16.0, green, 2.0, 5.0);
    let f1 = frame(16.0, 16.0, blue, 2.0, 5.0);
    let f2 = frame(24.0, 20.0, blue, 2.0, 5.0);
    let f3 = frame(24.0, 20.0, blue, 12.0, 9.0);

    // 逐帧全量的参考结果（各自尺寸）。
    let expected0 = full_pixels(&mut renderer, &f0, size16);
    let expected1 = full_pixels(&mut renderer, &f1, size16);
    let expected2 = full_pixels(&mut renderer, &f2, size24x20);
    let expected3 = full_pixels(&mut renderer, &f3, size24x20);

    let frames = [
        (
            &f0,
            size16,
            wgpu::Rect {
                x: 0,
                y: 0,
                w: 16,
                h: 16,
            },
        ),
        (
            &f1,
            size16,
            wgpu::Rect {
                x: 2,
                y: 5,
                w: 6,
                h: 6,
            },
        ),
        // resize 帧：尺寸变化，脏区被忽略、强制全量。
        (
            &f2,
            size24x20,
            wgpu::Rect {
                x: 2,
                y: 5,
                w: 6,
                h: 6,
            },
        ),
        // resize 后增量：脏区覆盖旧块 (2,5) 与新块 (12,9) 的并集。
        (
            &f3,
            size24x20,
            wgpu::Rect {
                x: 2,
                y: 5,
                w: 16,
                h: 10,
            },
        ),
    ];
    let actual = renderer
        .render_resize_to_pixels(&frames)
        .expect("resize 回读失败");

    assert_eq!(actual.len(), 4);
    assert_eq!((actual[0].0, actual[0].1), (16, 16));
    assert_eq!((actual[2].0, actual[2].1), (24, 20), "resize 后尺寸未生效");
    assert_pixels_equal(&actual[0].2, &expected0, "resize 前首帧");
    assert_pixels_equal(&actual[1].2, &expected1, "resize 前增量帧");
    assert_pixels_equal(&actual[2].2, &expected2, "resize 帧应回退全量");
    assert_pixels_equal(&actual[3].2, &expected3, "resize 后增量帧");
}

/// blit 链路：整帧画到累积纹理再经 blit 复制到目标，必须与直接整帧画逐像素一致。
/// 验证增量呈现最后一道全屏 blit 不改色、不翻转、不错位。
#[test]
fn blit_matches_full_redraw() {
    let size = Size {
        width: DevicePixels(16),
        height: DevicePixels(16),
    };
    let Some(mut renderer) = headless_renderer(size) else {
        return;
    };

    let red = hsla(0.0, 1.0, 0.5, 1.0);
    let green = hsla(0.33, 1.0, 0.5, 1.0);
    let blue = hsla(0.66, 1.0, 0.5, 1.0);

    // 非对称布局：如果 blit 发生 y 翻转或错位，逐像素比对必然失败。
    let mut scene = Scene::default();
    scene.insert_primitive(solid_quad(bounds(0.0, 0.0, 16.0, 16.0), red));
    scene.insert_primitive(solid_quad(bounds(1.0, 2.0, 4.0, 9.0), green));
    scene.insert_primitive(solid_quad(bounds(9.0, 11.0, 5.0, 3.0), blue));
    scene.finish();

    let expected = full_pixels(&mut renderer, &scene, size);
    let (w, h, actual) = renderer
        .render_blit_to_pixels(&scene, size)
        .expect("blit 回读失败");
    assert_eq!((w, h), (16, 16));
    assert_pixels_equal(&actual, &expected, "累积 blit");
}

/// 脏区比实际变化更大时（多画一点）也必须一致——这是「宁可多画不漏画」的兜底。
#[test]
fn delta_matches_full_when_dirty_rect_is_larger() {
    let size = Size {
        width: DevicePixels(16),
        height: DevicePixels(16),
    };
    let Some(mut renderer) = headless_renderer(size) else {
        return;
    };

    let red = hsla(0.0, 1.0, 0.5, 1.0);
    let blue = hsla(0.66, 1.0, 0.5, 1.0);

    let mut previous = Scene::default();
    previous.insert_primitive(solid_quad(bounds(0.0, 0.0, 16.0, 16.0), red));
    previous.finish();

    let mut current = Scene::default();
    current.insert_primitive(solid_quad(bounds(0.0, 0.0, 16.0, 16.0), red));
    current.insert_primitive(solid_quad(bounds(4.0, 4.0, 4.0, 4.0), blue));
    current.finish();

    let expected = full_pixels(&mut renderer, &current, size);

    // 故意把脏区放大到 12x12，覆盖蓝块并多画一圈红底。
    let dirty = wgpu::Rect {
        x: 2,
        y: 2,
        w: 12,
        h: 12,
    };
    let (_, _, actual) = renderer
        .render_delta_to_pixels(&previous, &current, dirty, size)
        .expect("增量回读失败");
    assert_pixels_equal(&actual, &expected, "脏区放大");
}
