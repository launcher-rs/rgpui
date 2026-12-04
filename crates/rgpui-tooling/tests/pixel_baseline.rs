//! 像素基线：用无头渲染器画一个无文字色板场景，与仓库里的 golden PNG 比对。
//!
//! 无文字是有意的：字体、DPR、后端抗锯齿都可能跨机器不同，纯色矩形最稳。
//! 首次生成或有意更新基线：
//!
//! ```sh
//! UPDATE_GOLDEN=1 cargo test -p rgpui-tooling --test pixel_baseline
//! ```
//!
//! 没有可用 GPU 的环境直接跳过（与 `headless_renderer.rs` 的口径一致）。

use rgpui::{AnyElement, IntoElement, div, prelude::*, px, rgb};
use rgpui_tooling::{
    RunOptions, Scene, SceneRegistry, WgpuHeadlessRenderer, compare_rgba, diff_image, run,
};
use std::path::PathBuf;

const WIDTH: u32 = 320;
const HEIGHT: u32 = 240;
const TOLERANCE: u8 = 1;

fn palette_scene(_window: &mut rgpui::Window, _app: &mut rgpui::App) -> AnyElement {
    div()
        .id("root")
        .size_full()
        .bg(rgb(0xffffff))
        .p(px(16.0))
        .gap(px(8.0))
        .flex()
        .flex_col()
        .child(div().id("swatch-red").size(px(64.0)).bg(rgb(0xe5484d)))
        .child(div().id("swatch-blue").size(px(64.0)).bg(rgb(0x2f80ed)))
        .into_any_element()
}

fn registry() -> SceneRegistry {
    let mut registry = SceneRegistry::new();
    registry
        .register(Scene {
            name: "palette",
            description: "无文字色板，像素基线用",
            build: palette_scene,
        })
        .expect("测试场景注册不应失败");
    registry
}

#[test]
fn palette_matches_golden() {
    let device_size = rgpui::size(px(WIDTH as f32), px(HEIGHT as f32)).to_device_pixels(2.0);
    if WgpuHeadlessRenderer::new(device_size).is_err() {
        eprintln!("跳过：本机没有可用的离屏渲染器");
        return;
    }

    let options = RunOptions {
        scene: "palette".to_owned(),
        width: WIDTH,
        height: HEIGHT,
        ..RunOptions::default()
    };
    let (_, image) = run(&registry(), &options).expect("无头渲染应成功");

    let golden = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden/palette-320x240.png");
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        if let Some(parent) = golden.parent() {
            std::fs::create_dir_all(parent).expect("创建 golden 目录应成功");
        }
        image.save(&golden).expect("写 golden PNG 应成功");
        eprintln!("已更新 golden: {}", golden.display());
        return;
    }

    let expected = image::open(&golden)
        .unwrap_or_else(|error| panic!("读取 golden '{}' 失败: {error}", golden.display()))
        .to_rgba8();
    let diff = compare_rgba(&expected, &image, TOLERANCE);
    if !diff.passed {
        let diff_path = std::env::temp_dir().join("rgpui-pixel-diff.png");
        let _ = diff_image(&expected, &image, TOLERANCE).save(&diff_path);
        panic!(
            "像素基线不一致：{}\n差异图: {}",
            diff.summary(),
            diff_path.display()
        );
    }
}
