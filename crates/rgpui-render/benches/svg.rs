//! `rgpui-render` SVG 特效基准：解析、路径构建、全局缓存命中与无头窗口逐帧绘制。
//!
//! 运行（需要开启 `bench-internals` 以暴露内部钩子）：
//!
//! ```text
//! cargo bench -p rgpui-render --features bench-internals --bench svg
//! ```
//!
//! `svg/frame/static_svgpath` 通过 `TestAppContext` 的模拟窗口走完整 CPU 帧：
//! 布局 → 元素构建 → 画布绘制闭包 → `paint_path` → 路径分桶（`Path::bin`）→ 场景写入；
//! 不包含真实 GPU 光栅化时间，适合对比 CPU 侧每帧代价。

use std::hint::black_box;
use std::time::Duration;

use criterion::{Criterion, criterion_group, criterion_main};
use rgpui::prelude::*;
use rgpui::{TestAppContext, hsla, point, px, rgb, size};
use rgpui_render::svg::bench::{BenchAnimated, BenchGeometry};
use rgpui_render::{LinearGradientSpec, SvgPath};

/// rgpui 品牌连笔 R 的 SVG path 数据（与 `assets/logo.svg` 同源）。
const LOGO_R: &str = "M362 343H598C670 343 725 390 729 455 732 527 672 591 598 591H543L642 689C661 708 684 718 706 716 722 715 729 706 725 693 722 682 713 673 708 664 701 653 703 641 711 632 721 621 737 618 751 626 776 640 791 666 788 696 784 747 739 778 674 778 618 778 577 761 540 722L450 631C439 620 431 615 422 615L399 727C393 759 376 775 344 775H295L327 614C337 557 383 514 444 514H575C605 514 626 498 626 475C626 452 607 436 579 436H444C404 436 369 443 339 457L357 351C358 346 359 343 362 343Z";

/// 品牌 logo 的视口范围（x, y, 宽, 高）。
const VIEW_BOX: (f32, f32, f32, f32) = (287.0, 330.0, 512.0, 461.0);
/// 基准元素在布局中的尺寸（像素）。
const BOUNDS: (f32, f32, f32, f32) = (20.0, 20.0, 190.0, 170.0);

/// 解析、路径构建与缓存命中基准。
fn bench_geometry(c: &mut Criterion) {
    c.bench_function("svg/parse", |b| {
        b.iter(|| black_box(BenchGeometry::parse_commands(black_box(LOGO_R))))
    });
    // 先让解析缓存预热，再测量命中路径。
    let _ = BenchGeometry::cached_parse(LOGO_R, VIEW_BOX);
    c.bench_function("svg/cache/parse_hit", |b| {
        b.iter(|| black_box(BenchGeometry::cached_parse(black_box(LOGO_R), VIEW_BOX)))
    });

    let geometry = BenchGeometry::parse(LOGO_R, VIEW_BOX);
    c.bench_function("svg/build/fill+stroke", |b| {
        b.iter(|| black_box(geometry.build(BOUNDS, 0.0, 8)))
    });
    c.bench_function("svg/build/fill+stroke+glow8", |b| {
        b.iter(|| black_box(geometry.build(BOUNDS, 12.0, 8)))
    });
    c.bench_function("svg/build/fill+stroke+glow12", |b| {
        b.iter(|| black_box(geometry.build(BOUNDS, 12.0, 12)))
    });
    // 首次查询写入全局缓存，后续迭代测量命中路径。
    let _ = geometry.cached_build(BOUNDS, 12.0, 8);
    c.bench_function("svg/cache/paths_hit", |b| {
        b.iter(|| black_box(geometry.cached_build(BOUNDS, 12.0, 8)))
    });
}

/// 无头窗口逐帧绘制基准（布局 + 元素构建 + `paint_path` / 路径分桶）。
fn bench_frame(c: &mut Criterion) {
    let mut cx = TestAppContext::single();
    let window = cx.add_empty_window();
    let viewport = size(px(240.0), px(200.0));

    c.bench_function("svg/frame/static_svgpath", |b| {
        b.iter(|| {
            window.draw(point(px(0.0), px(0.0)), viewport, |_, _| {
                SvgPath::new(LOGO_R)
                    .view_box(VIEW_BOX.0, VIEW_BOX.1, VIEW_BOX.2, VIEW_BOX.3)
                    .fill(LinearGradientSpec::brand())
                    .glow(hsla(0.62, 1.0, 0.62, 0.8), px(12.0))
                    .w(px(BOUNDS.2))
                    .h(px(BOUNDS.3))
                    .into_any_element()
            });
        });
    });

    // 静态元素反复重绘：验证跨元素缓存让后续帧不再重复解析与构建几何。
    c.bench_function("svg/frame/static_svgpath_warm", |b| {
        b.iter(|| {
            window.draw(point(px(0.0), px(0.0)), viewport, |_, _| {
                SvgPath::new(LOGO_R)
                    .view_box(VIEW_BOX.0, VIEW_BOX.1, VIEW_BOX.2, VIEW_BOX.3)
                    .no_fill()
                    .stroke(rgb(0x7dd3fc))
                    .stroke_width(4.0)
                    .glow(hsla(0.62, 1.0, 0.62, 0.8), px(12.0))
                    .w(px(BOUNDS.2))
                    .h(px(BOUNDS.3))
                    .into_any_element()
            });
        });
    });

    // 动画元素每帧重建元素与画刷（几何来自 `AnimatedSvg` 自身缓存）。
    let animated = BenchAnimated::new(LOGO_R, VIEW_BOX, Duration::from_secs(4));
    c.bench_function("svg/frame/animated_config", |b| {
        b.iter(|| black_box(animated.frame(black_box(0.37))))
    });
}

criterion_group!(benches, bench_geometry, bench_frame);
criterion_main!(benches);
