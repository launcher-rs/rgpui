//! 2D 精灵批渲染演示：程序化生成图集与精灵表，按正交相机和时间轴/轨道参数
//! 批量构建 48 个精灵四边形（旋转、缩放、tint、z 排序、UV 帧切换、裁剪），
//! 光栅化后经 `SpriteSurface` 上传到同设备纹理并贴回窗口。
//!
//! 运行：
//!
//! ```text
//! cargo run -p rgpui-render --example sprite_batch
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
use rgpui_render::{Atlas, Camera2D, ClipRect, Sprite, SpriteBatch, SpriteSheet, SpriteSurface};

/// 精灵画布物理尺寸。
const CANVAS_WIDTH: u32 = 480;
/// 精灵画布物理高度。
const CANVAS_HEIGHT: u32 = 320;
/// 图集尺寸（2×2 网格，帧间 4px 留白，帧尺寸 26×26）。
const ATLAS_SIZE: u32 = 64;
/// 图集网格列数。
const ATLAS_COLUMNS: u32 = 2;
/// 图集网格行数。
const ATLAS_ROWS: u32 = 2;
/// 图集帧间留白。
const ATLAS_PADDING: u32 = 4;
/// 场景中同时绘制的精灵数量。
const SPRITE_COUNT: usize = 48;

/// 视图与绘制元素共享的状态（只在窗口 UI 线程访问）。
#[derive(Default)]
struct DemoState {
    /// 借窗口设备创建的精灵呈现面。
    surface: Option<SpriteSurface>,
    /// 程序化图集。
    atlas: Option<Atlas>,
    /// 精灵表（用于帧动画 UV 切换）。
    sheet: Option<SpriteSheet>,
    /// 复用的精灵批。
    batch: SpriteBatch,
    /// 动画起始时间。
    started: Option<Instant>,
    /// 后端名称。
    backend: Option<&'static str>,
    /// 当前平台不支持借设备时为 true。
    unsupported: bool,
    /// 最近一帧实际绘制的四边形数量。
    drawn: usize,
}

/// 程序化生成 2×2 图集：青色菱形、金色星芒、洋红光球、翠绿十字。
fn build_atlas() -> (Atlas, SpriteSheet) {
    let mut pixels = vec![0u8; (ATLAS_SIZE * ATLAS_SIZE * 4) as usize];
    let usable = ATLAS_SIZE - ATLAS_PADDING * (ATLAS_COLUMNS + 1);
    let frame = usable / ATLAS_COLUMNS;
    for row in 0..ATLAS_ROWS {
        for col in 0..ATLAS_COLUMNS {
            let index = (row * ATLAS_COLUMNS + col) as usize;
            let ox = ATLAS_PADDING + col * (frame + ATLAS_PADDING);
            let oy = ATLAS_PADDING + row * (frame + ATLAS_PADDING);
            let half = frame as f32 * 0.5;
            for y in 0..frame {
                for x in 0..frame {
                    let dx = x as f32 + 0.5 - half;
                    let dy = y as f32 + 0.5 - half;
                    let (r, g, b, a) = match index {
                        0 => {
                            // 菱形：曼哈顿距离形成硬边，中心更亮。
                            let d = dx.abs() + dy.abs();
                            if d <= half - 1.0 {
                                let core = 1.0 - (d / half).clamp(0.0, 1.0);
                                (60 + (core * 140.0) as u8, 210, 255, 255)
                            } else {
                                (0, 0, 0, 0)
                            }
                        }
                        1 => {
                            // 星芒：叠加轴向与对角光束。
                            let dist = (dx * dx + dy * dy).sqrt();
                            let angle = dy.atan2(dx);
                            let rays = (angle * 4.0).cos().abs().powi(6);
                            let glow = (1.0 - dist / half).clamp(0.0, 1.0) * (0.35 + 0.65 * rays);
                            if glow > 0.08 {
                                (255, (170.0 + glow * 80.0) as u8, 60, (glow * 255.0) as u8)
                            } else {
                                (0, 0, 0, 0)
                            }
                        }
                        2 => {
                            // 光球：径向柔边与中心高光。
                            let dist = (dx * dx + dy * dy).sqrt();
                            let t = (1.0 - dist / (half - 1.0)).clamp(0.0, 1.0);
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
                            let in_bar = dx.abs() <= 3.0 || dy.abs() <= 3.0;
                            let in_circle = dx * dx + dy * dy <= (half - 2.0) * (half - 2.0);
                            if in_bar && in_circle {
                                (
                                    90,
                                    255,
                                    (150.0 + dx.abs() * 5.0).clamp(0.0, 255.0) as u8,
                                    255,
                                )
                            } else {
                                (0, 0, 0, 0)
                            }
                        }
                    };
                    let px = ox + x;
                    let py = oy + y;
                    let idx = (py * ATLAS_SIZE + px) as usize * 4;
                    pixels[idx..idx + 4].copy_from_slice(&[r, g, b, a]);
                }
            }
        }
    }
    let atlas = Atlas::from_rgba(ATLAS_SIZE, ATLAS_SIZE, pixels).unwrap();
    let sheet = SpriteSheet::new(atlas.clone(), ATLAS_COLUMNS, ATLAS_ROWS, ATLAS_PADDING).unwrap();
    (atlas, sheet)
}

/// 在绘制阶段驱动精灵批的示例元素。
struct SpriteCanvas {
    state: Rc<RefCell<DemoState>>,
    style: StyleRefinement,
}

impl SpriteCanvas {
    /// 按时间重建 48 个精灵：多层轨道旋转、缩放呼吸、tint 与 z 交错。
    fn fill_batch(sheet: &SpriteSheet, batch: &mut SpriteBatch, elapsed_ms: u32) {
        batch.clear();
        let t = elapsed_ms as f32 / 1000.0;
        let (frame_w, frame_h) = sheet.frame_size();
        for i in 0..SPRITE_COUNT {
            let fi = i as f32;
            let ring = 50.0 + (i % 4) as f32 * 42.0;
            let speed = 0.35 + (i % 5) as f32 * 0.08;
            let angle = t * speed + fi * 0.47;
            let x = CANVAS_WIDTH as f32 * 0.5 + angle.cos() * ring * 1.35;
            let y = CANVAS_HEIGHT as f32 * 0.5 + angle.sin() * ring * 0.85;
            let frame_index = (i + (elapsed_ms / 260) as usize) % sheet.frame_count();
            let Some(region) = sheet.frame(frame_index) else {
                continue;
            };
            let pulse = 0.75 + 0.35 * (t * 1.8 + fi * 0.3).sin();
            let z = (t * 0.8 + fi * 0.25).sin();
            let tint = match i % 3 {
                0 => [255, 255, 255, 255],
                1 => [255, 225, 190, 245],
                _ => [200, 230, 255, 235],
            };
            batch.push(
                Sprite::new(region)
                    .position(x, y)
                    .size(frame_w as f32 * 1.6, frame_h as f32 * 1.6)
                    .rotation(
                        t * (0.6 + (i % 3) as f32 * 0.25) * if i % 2 == 0 { 1.0 } else { -1.0 },
                    )
                    .scale_uniform(pulse)
                    .tint(tint)
                    .z(z)
                    .flip(i % 7 == 0, i % 11 == 0),
            );
        }
        // 中央一枚放大的主精灵，z 最高，展示叠放顺序与裁剪效果。
        if let Some(region) = sheet.frame((elapsed_ms / 400) as usize % sheet.frame_count()) {
            batch.push(
                Sprite::new(region)
                    .position(CANVAS_WIDTH as f32 * 0.5, CANVAS_HEIGHT as f32 * 0.5)
                    .size(frame_w as f32 * 4.0, frame_h as f32 * 4.0)
                    .rotation(t * 0.4)
                    .scale_uniform(1.0 + 0.08 * (t * 2.0).sin())
                    .z(10.0),
            );
        }
    }
}

impl Element for SpriteCanvas {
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
            let (atlas, sheet) = build_atlas();
            state.atlas = Some(atlas);
            state.sheet = Some(sheet);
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
            sheet,
            batch,
            started,
            drawn,
            ..
        } = &mut *state;
        let elapsed_ms = started
            .map(|started| started.elapsed().as_millis() as u32)
            .unwrap_or(0);
        let (Some(surface), Some(atlas), Some(sheet)) =
            (surface.as_mut(), atlas.as_ref(), sheet.as_ref())
        else {
            return;
        };
        Self::fill_batch(sheet, batch, elapsed_ms);
        // 相机轻微缩放呼吸，裁剪区留出 12px 边框展示裁剪效果。
        let camera = Camera2D::new(
            [CANVAS_WIDTH as f32 * 0.5, CANVAS_HEIGHT as f32 * 0.5],
            1.0 + 0.04 * (elapsed_ms as f32 / 900.0).sin(),
            0.0,
        );
        let clip = ClipRect {
            x: 12,
            y: 12,
            width: CANVAS_WIDTH - 24,
            height: CANVAS_HEIGHT - 24,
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
            Err(err) => eprintln!("精灵批呈现失败：{err}"),
        }
    }
}

impl IntoElement for SpriteCanvas {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Styled for SpriteCanvas {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

/// 示例视图：展示图集、精灵批、正交相机与呈现面。
struct SpriteDemo {
    state: Rc<RefCell<DemoState>>,
}

impl Render for SpriteDemo {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();

        let (backend, unsupported, drawn) = {
            let state = self.state.borrow();
            (
                state.backend.unwrap_or("探测中"),
                state.unsupported && state.surface.is_none(),
                state.drawn,
            )
        };
        let title: SharedString = match backend {
            "探测中" => "SpriteBatch 精灵批".into(),
            name => format!("SpriteBatch 精灵批 · {name} · {drawn} quads").into(),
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
                SpriteCanvas {
                    state: Rc::clone(&self.state),
                    style: StyleRefinement::default(),
                }
                .w(px(CANVAS_WIDTH as f32))
                .h(px(CANVAS_HEIGHT as f32))
                .rounded(px(12.0))
                .overflow_hidden(),
            );
        }

        content.child(div().text_sm().text_color(rgb(0x9aa4bf)).child(
            "Atlas → SpriteSheet → SpriteBatch::build（z 排序 / 相机 / 裁剪）→ SpriteSurface::render",
        ))
    }
}

/// 启动示例应用。
fn main() {
    rgpui_platform::application().run(|cx: &mut App| {
        rgpui::theme::init(cx);
        let bounds = Bounds::centered(None, size(px(600.0), px(500.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("rgpui-render · SpriteBatch 精灵批".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| {
                cx.new(|_| SpriteDemo {
                    state: Rc::new(RefCell::new(DemoState::default())),
                })
            },
        )
        .unwrap();
        cx.activate(true);
    });
}
