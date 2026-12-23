//! 图集打包与清单往返演示：程序化生成 4 张不同尺寸的 RGBA8 精灵，
//! 经 `pack_atlas` 合成单张图集并导出 JSON 清单，再按清单还原为 `Atlas`，
//! 最后交给 `SpriteBatch` / `SpriteSurface` 批量呈现。
//!
//! 运行：
//!
//! ```text
//! cargo run -p rgpui-render --example atlas_packer
//! ```

#![cfg_attr(target_family = "wasm", no_main)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use rgpui::prelude::*;
use rgpui::{
    App, Bounds, Context, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId,
    Pixels, Render, SharedString, Style, StyleRefinement, Styled, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, px, rgb, rgba, size, v_flex,
};
use rgpui_render::sprite::{
    Atlas, AtlasManifest, Camera2D, ClipRect, PackOptions, PackerInput, Sprite, SpriteBatch,
    SpriteSurface, pack_atlas,
};

/// 精灵画布物理尺寸。
const CANVAS_WIDTH: u32 = 480;
/// 精灵画布物理高度。
const CANVAS_HEIGHT: u32 = 320;
/// 打包留白（防双线性采样渗色）。
const PADDING: u32 = 3;
/// 场景中同时绘制的精灵数量。
const SPRITE_COUNT: usize = 24;

#[derive(Default)]
struct DemoState {
    surface: Option<SpriteSurface>,
    atlas: Option<Atlas>,
    region_names: Vec<String>,
    batch: SpriteBatch,
    started: Option<Instant>,
    backend: Option<&'static str>,
    unsupported: bool,
    drawn: usize,
    manifest_summary: String,
}

/// 生成单张柔边/几何精灵的 RGBA8 像素。
fn procedural_sprite(kind: usize, width: u32, height: u32) -> Vec<u8> {
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    let hw = width as f32 * 0.5;
    let hh = height as f32 * 0.5;
    for y in 0..height {
        for x in 0..width {
            let dx = x as f32 + 0.5 - hw;
            let dy = y as f32 + 0.5 - hh;
            let (r, g, b, a) = match kind {
                0 => {
                    // 菱形。
                    let d = dx.abs() / hw + dy.abs() / hh;
                    if d <= 1.0 {
                        let core = 1.0 - d;
                        (60 + (core * 140.0) as u8, 210, 255, 255)
                    } else {
                        (0, 0, 0, 0)
                    }
                }
                1 => {
                    // 星芒。
                    let dist = (dx * dx / (hw * hw) + dy * dy / (hh * hh)).sqrt();
                    let angle = dy.atan2(dx);
                    let rays = (angle * 4.0).cos().abs().powi(6);
                    let glow = (1.0 - dist).clamp(0.0, 1.0) * (0.35 + 0.65 * rays);
                    if glow > 0.08 {
                        (255, (170.0 + glow * 80.0) as u8, 60, (glow * 255.0) as u8)
                    } else {
                        (0, 0, 0, 0)
                    }
                }
                2 => {
                    // 光球。
                    let dist = (dx * dx / (hw * hw) + dy * dy / (hh * hh)).sqrt();
                    let t = (1.0 - dist).clamp(0.0, 1.0);
                    if t > 0.0 {
                        (
                            255,
                            (60.0 + t * 120.0) as u8,
                            (150.0 + t * 100.0) as u8,
                            (t * 255.0) as u8,
                        )
                    } else {
                        (0, 0, 0, 0)
                    }
                }
                _ => {
                    // 十字徽章。
                    let in_bar = dx.abs() <= hw * 0.28 || dy.abs() <= hh * 0.28;
                    let in_circle = dx * dx / (hw * hw) + dy * dy / (hh * hh) <= 0.85;
                    if in_bar && in_circle {
                        (90, 255, 150, 255)
                    } else {
                        (0, 0, 0, 0)
                    }
                }
            };
            let idx = (y * width + x) as usize * 4;
            pixels[idx..idx + 4].copy_from_slice(&[r, g, b, a]);
        }
    }
    pixels
}

/// 打包 → JSON 清单 → 从清单还原图集，演示资源管线闭环。
fn build_atlas_from_manifest() -> (Atlas, Vec<String>, String) {
    let specs = [
        ("diamond", 24, 24),
        ("starburst", 32, 18),
        ("orb", 20, 28),
        ("badge", 16, 16),
    ];
    let inputs: Vec<PackerInput> = specs
        .iter()
        .enumerate()
        .map(|(kind, &(name, w, h))| {
            PackerInput::new(name, w, h, procedural_sprite(kind, w, h)).unwrap()
        })
        .collect();
    let packed = pack_atlas(
        &inputs,
        PackOptions::default()
            .max_size(128, 128)
            .padding(PADDING)
            .power_of_two(true),
    )
    .unwrap();
    let json = packed.to_json();
    let manifest = AtlasManifest::from_json(&json).unwrap();
    let names: Vec<String> = manifest.regions.keys().cloned().collect();
    let atlas = Atlas::from_manifest(&manifest, packed.atlas().pixels().to_vec()).unwrap();
    let summary = format!(
        "{}×{} · {} regions · padding {}",
        atlas.width(),
        atlas.height(),
        atlas.regions().len(),
        manifest.padding
    );
    (atlas, names, summary)
}

struct AtlasCanvas {
    state: Rc<RefCell<DemoState>>,
    style: StyleRefinement,
}

impl AtlasCanvas {
    fn fill_batch(atlas: &Atlas, names: &[String], batch: &mut SpriteBatch, elapsed_ms: u32) {
        batch.clear();
        let t = elapsed_ms as f32 / 1000.0;
        for i in 0..SPRITE_COUNT {
            let fi = i as f32;
            let name = &names[i % names.len()];
            let Some(region) = atlas.region(name) else {
                continue;
            };
            let ring = 46.0 + (i % 4) as f32 * 38.0;
            let angle = t * (0.35 + (i % 5) as f32 * 0.07) + fi * 0.52;
            let x = CANVAS_WIDTH as f32 * 0.5 + angle.cos() * ring * 1.35;
            let y = CANVAS_HEIGHT as f32 * 0.5 + angle.sin() * ring * 0.85;
            let pulse = 0.85 + 0.25 * (t * 1.7 + fi * 0.3).sin();
            batch.push(
                Sprite::new(region)
                    .position(x, y)
                    .size(region.width as f32 * 2.0, region.height as f32 * 2.0)
                    .rotation(t * (0.5 + (i % 3) as f32 * 0.2))
                    .scale_uniform(pulse)
                    .z((t * 0.8 + fi * 0.25).sin()),
            );
        }
    }
}

impl Element for AtlasCanvas {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.refine(&self.style);
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        _cx: &mut App,
    ) {
        let mut state = self.state.borrow_mut();
        if state.atlas.is_none() {
            let (atlas, names, summary) = build_atlas_from_manifest();
            state.atlas = Some(atlas);
            state.region_names = names;
            state.manifest_summary = summary;
        }
        if state.surface.is_none() {
            let Some(surface) = SpriteSurface::from_window(window, CANVAS_WIDTH, CANVAS_HEIGHT)
            else {
                state.unsupported = true;
                return;
            };
            state.backend = Some(surface.backend_name());
            state.surface = Some(surface);
            state.started = Some(Instant::now());
            state.batch = SpriteBatch::new(CANVAS_WIDTH, CANVAS_HEIGHT);
        }

        let DemoState {
            surface,
            atlas,
            region_names,
            batch,
            started,
            drawn,
            ..
        } = &mut *state;
        let elapsed_ms = started
            .map(|started| started.elapsed().as_millis() as u32)
            .unwrap_or(0);
        let (Some(surface), Some(atlas)) = (surface.as_mut(), atlas.as_ref()) else {
            return;
        };
        Self::fill_batch(atlas, region_names, batch, elapsed_ms);
        let camera = Camera2D::new(
            [CANVAS_WIDTH as f32 * 0.5, CANVAS_HEIGHT as f32 * 0.5],
            1.0,
            0.0,
        );
        let clip = ClipRect {
            x: 10,
            y: 10,
            width: CANVAS_WIDTH - 20,
            height: CANVAS_HEIGHT - 20,
        };
        match surface.render(
            window,
            bounds,
            atlas,
            batch,
            camera,
            Some(clip),
            [9, 14, 30, 255],
        ) {
            Ok(count) => *drawn = count,
            Err(err) => eprintln!("图集呈现失败：{err}"),
        }
    }
}

impl IntoElement for AtlasCanvas {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Styled for AtlasCanvas {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

struct PackerDemo {
    state: Rc<RefCell<DemoState>>,
}

impl Render for PackerDemo {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();

        let (backend, unsupported, drawn, summary) = {
            let state = self.state.borrow();
            (
                state.backend.unwrap_or("探测中"),
                state.unsupported && state.surface.is_none(),
                state.drawn,
                state.manifest_summary.clone(),
            )
        };
        let title: SharedString = match backend {
            "探测中" => "Atlas Packer 图集打包".into(),
            name => format!("Atlas Packer · {name} · {drawn} quads").into(),
        };

        let mut content = v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_4()
            .p_6()
            .bg(rgb(0x070a16))
            .child(div().text_lg().text_color(rgb(0xf4f6ff)).child(title));

        if unsupported {
            content = content.child(
                div()
                    .p_4()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(rgba(0xffffff33))
                    .text_sm()
                    .text_color(rgb(0x9aa4bf))
                    .child("当前平台没有可借出的窗口 GPU 设备（SpriteSurface::from_window 返回 None），已安全降级"),
            );
        } else {
            content = content.child(
                AtlasCanvas {
                    state: Rc::clone(&self.state),
                    style: StyleRefinement::default(),
                }
                .w(px(CANVAS_WIDTH as f32))
                .h(px(CANVAS_HEIGHT as f32))
                .rounded(px(12.0))
                .overflow_hidden(),
            );
        }

        content.child(
            div()
                .text_sm()
                .text_color(rgb(0x9aa4bf))
                .child(format!("JSON 清单往返 → Atlas::from_manifest · {summary}")),
        )
    }
}

fn main() {
    rgpui_platform::application().run(|cx: &mut App| {
        rgpui::theme::init(cx);
        let bounds = Bounds::centered(None, size(px(600.0), px(480.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("rgpui-render · Atlas Packer 图集打包".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| {
                cx.new(|_| PackerDemo {
                    state: Rc::new(RefCell::new(DemoState::default())),
                })
            },
        )
        .unwrap();
        cx.activate(true);
    });
}
