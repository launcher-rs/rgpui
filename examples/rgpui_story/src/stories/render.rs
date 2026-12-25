//! rgpui-render 高级渲染示例：
//! - RTT 后处理链（`EffectSurface` + Bloom / Screen / ACES / 色差 / 暗角）；
//! - GPU 精灵批（`SpriteBatch` + `paint_batch` 核心 GPU 实例化管线）；
//! - 粒子系统（`ParticleSurface::paint_instanced_all` 两组力场发射器）；
//! - Lottie 矢量动画（渐变描边、修剪路径、父子变换与贝塞尔轨道）。
//!
//! 所有示例在桌面与 wasm（WebGPU）上共用同一套绘制代码；动画由帧计数或
//! `web_time::Instant` 驱动，不依赖桌面时钟。

use std::cell::RefCell;
use std::rc::Rc;

use rgpui::prelude::*;
use rgpui::{
    App, Bounds, Button, Context, Element, ElementId, GlobalElementId, InspectorElementId,
    LayoutId, Pixels, Render, Style, StyleRefinement, Styled, Window, div, h_flex, px, rgb, rgba,
    v_flex,
};
use rgpui_render::effects::{BlendMode, Effect, EffectSurface, ToneMapCurve};
use rgpui_render::{
    Atlas, AtlasRegion, Camera2D, ClipRect, ColorRamp, EmitterShape, Force, GameLoop,
    GameLoopConfig, LoopTick, LottieComposition, LottiePlayer, LottieView, ParticleConfig,
    ParticleSurface, ParticleSystem, Sprite, SpriteBatch, SpriteSheet, WorldBounds, paint_batch,
};

use super::StoryItem;

/// 注册 rgpui-render 相关故事。
pub fn stories() -> Vec<StoryItem> {
    vec![
        StoryItem {
            title: "RTT 后处理特效",
            build: |_, cx| cx.new(|_| RttEffectsStory::new()).into(),
        },
        StoryItem {
            title: "GPU 精灵批",
            build: |_, cx| cx.new(|_| SpriteBatchStory::new()).into(),
        },
        StoryItem {
            title: "粒子系统",
            build: |_, cx| cx.new(|_| ParticleStory::new()).into(),
        },
        StoryItem {
            title: "Lottie 动画",
            build: |_, cx| cx.new(|_| LottieStory::new()).into(),
        },
    ]
}

/// 离屏纹理/RTT 物理尺寸。
const EFFECT_WIDTH: u32 = 192;
/// 离屏纹理/RTT 物理高度。
const EFFECT_HEIGHT: u32 = 144;

/// 精灵画布物理宽度。
const SPRITE_CANVAS_WIDTH: u32 = 480;
/// 精灵画布物理高度。
const SPRITE_CANVAS_HEIGHT: u32 = 320;
/// 精灵图集尺寸。
const SPRITE_ATLAS_SIZE: u32 = 64;
/// 精灵图集列数。
const SPRITE_ATLAS_COLUMNS: u32 = 2;
/// 精灵图集行数。
const SPRITE_ATLAS_ROWS: u32 = 2;
/// 精灵图集帧内留白。
const SPRITE_ATLAS_PADDING: u32 = 4;
/// 场景中同时绘制的精灵数量。
const SPRITE_COUNT: usize = 48;

/// 粒子画布物理宽度。
const PARTICLE_WIDTH: u32 = 480;
/// 粒子画布物理高度。
const PARTICLE_HEIGHT: u32 = 320;
/// 粒子图集尺寸（单帧 24×24，四周留白防渗色）。
const PARTICLE_ATLAS_SIZE: u32 = 32;
/// 粒子贴图区域尺寸。
const PARTICLE_FRAME_SIZE: u32 = 24;

/// 帧计数动画的假定每帧毫秒数（wasm 上无 std::time::Instant，统一用帧计数）。
const FRAME_MS: u32 = 16;

/// 闭包型画布元素：把自定义 GPU/CPU 绘制逻辑接入 rgpui 布局与样式系统。
struct PaintCanvas {
    /// 实际绘制闭包（捕获共享状态）。
    paint_fn: Rc<dyn Fn(Bounds<Pixels>, &mut Window)>,
    /// 样式细化（宽高/圆角/裁剪等）。
    style: StyleRefinement,
}

impl PaintCanvas {
    /// 从闭包创建画布元素。
    fn new(paint_fn: impl Fn(Bounds<Pixels>, &mut Window) + 'static) -> Self {
        Self {
            paint_fn: Rc::new(paint_fn),
            style: StyleRefinement::default(),
        }
    }
}

impl Element for PaintCanvas {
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
        (self.paint_fn)(bounds, window);
    }
}

impl IntoElement for PaintCanvas {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Styled for PaintCanvas {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

// ==================== RTT 后处理链 ====================

/// RTT 后处理状态。
#[derive(Default)]
struct RttState {
    /// 借窗口设备创建的离屏纹理与后处理链。
    surface: Option<EffectSurface>,
    /// 后端名称（d3d11 / wgpu）。
    backend: Option<&'static str>,
    /// 当前平台不支持借设备时为 true。
    unsupported: bool,
    /// 最近一次呈现错误。
    error: Option<String>,
    /// 帧计数。
    frame: u32,
    /// 源 RGBA8 像素缓冲。
    source: Vec<u8>,
}

/// 生成光球源图：深色背景 + 脉动青紫光球、环绕亮点与细环。
fn render_orb(pixels: &mut Vec<u8>, elapsed_ms: u32) {
    pixels.resize((EFFECT_WIDTH * EFFECT_HEIGHT * 4) as usize, 0);
    let cx = EFFECT_WIDTH as f32 * 0.5;
    let cy = EFFECT_HEIGHT as f32 * 0.5;
    let t = elapsed_ms as f32 * 0.001;
    let orb_r = 26.0 + 5.0 * (t * 2.4).sin();
    let orbit_x = cx + 42.0 * (t * 0.9).cos();
    let orbit_y = cy + 28.0 * (t * 1.3).sin();

    for y in 0..EFFECT_HEIGHT {
        for x in 0..EFFECT_WIDTH {
            let px = x as f32;
            let py = y as f32;
            let d = (px - cx).hypot(py - cy);
            let d2 = (px - orbit_x).hypot(py - orbit_y);
            let grad = 1.0 - py / EFFECT_HEIGHT as f32;

            let mut r = 8.0 + 10.0 * grad;
            let mut g = 12.0 + 14.0 * grad;
            let mut b = 30.0 + 26.0 * grad;

            let core = (1.0 - (d / orb_r).min(1.0)).max(0.0).powi(2);
            let halo = (1.0 - (d / (orb_r * 2.2)).min(1.0)).max(0.0).powi(2);
            r += 90.0 * halo + 180.0 * core;
            g += 190.0 * halo + 235.0 * core;
            b += 255.0 * halo + 255.0 * core;

            let spark = (1.0 - (d2 / 12.0).min(1.0)).max(0.0).powi(2);
            r += 255.0 * spark;
            g += 130.0 * spark;
            b += 200.0 * spark;

            let ring = (1.0 - ((d - orb_r * 1.55).abs() / 2.0).min(1.0)).max(0.0);
            r += 70.0 * ring;
            g += 210.0 * ring;
            b += 255.0 * ring;

            let offset = ((y * EFFECT_WIDTH + x) * 4) as usize;
            pixels[offset] = r.clamp(0.0, 255.0) as u8;
            pixels[offset + 1] = g.clamp(0.0, 255.0) as u8;
            pixels[offset + 2] = b.clamp(0.0, 255.0) as u8;
            pixels[offset + 3] = 0xff;
        }
    }
}

/// RTT 后处理故事视图。
struct RttEffectsStory {
    /// 共享绘制状态。
    state: Rc<RefCell<RttState>>,
}

impl RttEffectsStory {
    /// 创建故事视图（GPU 资源在首次绘制时惰性初始化）。
    fn new() -> Self {
        Self {
            state: Rc::new(RefCell::new(RttState::default())),
        }
    }
}

impl Render for RttEffectsStory {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();
        let (backend, unsupported, error) = {
            let state = self.state.borrow();
            (
                state.backend.unwrap_or("探测中"),
                state.unsupported && state.surface.is_none(),
                state.error.clone(),
            )
        };

        let mut root = v_flex()
            .id("render-rtt-story")
            .size_full()
            .p(px(16.0))
            .gap(px(12.0))
            .child(
                div()
                    .text_size(px(16.0))
                    .child(format!("RTT 后处理链 · {backend}")),
            );

        if unsupported {
            root = root.child(div().p(px(16.0)).rounded(px(10.0)).border_1().child(
                "当前平台无法借用窗口 GPU 设备（GpuContext::from_window 返回 None），已安全降级。",
            ));
        } else {
            let state = Rc::clone(&self.state);
            root = root.child(
                PaintCanvas::new(move |bounds, window| {
                    if bounds.size.width.as_f32() <= 0.0 || bounds.size.height.as_f32() <= 0.0 {
                        return;
                    }
                    let mut state = state.borrow_mut();
                    if state.surface.is_none() && !state.unsupported {
                        match EffectSurface::from_window(window, EFFECT_WIDTH, EFFECT_HEIGHT) {
                            Some(surface) => {
                                state.backend = surface.backend_name();
                                state.surface = Some(surface);
                            }
                            None => {
                                state.unsupported = true;
                                return;
                            }
                        }
                    }
                    if state.surface.is_none() {
                        return;
                    }
                    let elapsed_ms = state.frame.saturating_mul(FRAME_MS);
                    state.frame = state.frame.wrapping_add(1);
                    render_orb(&mut state.source, elapsed_ms);

                    let t = elapsed_ms as f32 * 0.001;
                    let effects = [
                        Effect::Bloom {
                            threshold: 0.35,
                            intensity: 0.95 + 0.40 * (t * 2.4).sin(),
                            radius: 6.0,
                        },
                        Effect::BlendColor {
                            color: [0x3a, 0x10, 0x5c, 0xff],
                            mode: BlendMode::Screen,
                            opacity: 0.20,
                        },
                        Effect::ToneMap {
                            exposure: 1.25,
                            curve: ToneMapCurve::Aces,
                        },
                        Effect::ChromaticAberration {
                            offset: 1.75 + 1.2 * (t * 1.4).sin(),
                        },
                        Effect::Vignette { strength: 0.35 },
                    ];
                    let RttState {
                        surface,
                        source,
                        error,
                        ..
                    } = &mut *state;
                    let Some(surface) = surface.as_mut() else {
                        return;
                    };
                    match surface.render(window, bounds, source.as_slice(), &effects) {
                        Ok(()) => *error = None,
                        Err(err) => *error = Some(format!("RTT 呈现失败：{err}")),
                    }
                })
                .w(px(EFFECT_WIDTH as f32 * 2.0))
                .h(px(EFFECT_HEIGHT as f32 * 2.0))
                .rounded(px(12.0))
                .overflow_hidden(),
            );
        }

        if let Some(message) = error {
            root = root.child(
                div()
                    .p(px(12.0))
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(rgba(0xff6b6b80))
                    .text_color(rgb(0xb3261e))
                    .text_size(px(12.0))
                    .child(message),
            );
        }

        root.child(
            div()
                .text_size(px(12.0))
                .child("EffectSurface::from_window → EffectChain（Bloom / Screen / ACES / ChromaticAberration / Vignette）→ EffectSurface::render"),
        )
    }
}

// ==================== GPU 精灵批 ====================

/// 精灵批状态。
#[derive(Default)]
struct SpriteState {
    /// 程序化图集。
    atlas: Option<Atlas>,
    /// 精灵表（帧动画 UV 切换与裁剪）。
    sheet: Option<SpriteSheet>,
    /// 复用的精灵批。
    batch: SpriteBatch,
    /// 帧计数。
    frame: u32,
    /// 最近一帧实际绘制的四边形数量。
    drawn: usize,
    /// 最近一次呈现错误。
    error: Option<String>,
}

/// 程序化生成 2×2 图集：青色菱形、金色星芒、洋红光球、翠绿十字。
fn build_sprite_atlas() -> Option<(Atlas, SpriteSheet)> {
    let mut pixels = vec![0u8; (SPRITE_ATLAS_SIZE * SPRITE_ATLAS_SIZE * 4) as usize];
    let usable = SPRITE_ATLAS_SIZE - SPRITE_ATLAS_PADDING * (SPRITE_ATLAS_COLUMNS + 1);
    let frame = usable / SPRITE_ATLAS_COLUMNS;
    for row in 0..SPRITE_ATLAS_ROWS {
        for col in 0..SPRITE_ATLAS_COLUMNS {
            let index = (row * SPRITE_ATLAS_COLUMNS + col) as usize;
            let ox = SPRITE_ATLAS_PADDING + col * (frame + SPRITE_ATLAS_PADDING);
            let oy = SPRITE_ATLAS_PADDING + row * (frame + SPRITE_ATLAS_PADDING);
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
                    let idx = (py * SPRITE_ATLAS_SIZE + px) as usize * 4;
                    pixels[idx..idx + 4].copy_from_slice(&[r, g, b, a]);
                }
            }
        }
    }
    let atlas = Atlas::from_rgba(SPRITE_ATLAS_SIZE, SPRITE_ATLAS_SIZE, pixels).ok()?;
    let sheet = SpriteSheet::new(
        atlas.clone(),
        SPRITE_ATLAS_COLUMNS,
        SPRITE_ATLAS_ROWS,
        SPRITE_ATLAS_PADDING,
    )
    .ok()?;
    Some((atlas, sheet))
}

/// 按时间重建 48 个精灵：多层轨道旋转、缩放呼吸、tint 与 z 交错。
fn fill_sprite_batch(sheet: &SpriteSheet, batch: &mut SpriteBatch, elapsed_ms: u32) {
    batch.clear();
    let t = elapsed_ms as f32 / 1000.0;
    let (frame_w, frame_h) = sheet.frame_size();
    for i in 0..SPRITE_COUNT {
        let fi = i as f32;
        let ring = 50.0 + (i % 4) as f32 * 42.0;
        let speed = 0.35 + (i % 5) as f32 * 0.08;
        let angle = t * speed + fi * 0.47;
        let x = SPRITE_CANVAS_WIDTH as f32 * 0.5 + angle.cos() * ring * 1.35;
        let y = SPRITE_CANVAS_HEIGHT as f32 * 0.5 + angle.sin() * ring * 0.85;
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
        let rotation = t * (0.6 + (i % 3) as f32 * 0.25) * if i % 2 == 0 { 1.0 } else { -1.0 };
        batch.push(
            Sprite::new(region)
                .position(x, y)
                .size(frame_w as f32 * 1.6, frame_h as f32 * 1.6)
                .rotation(rotation)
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
                .position(
                    SPRITE_CANVAS_WIDTH as f32 * 0.5,
                    SPRITE_CANVAS_HEIGHT as f32 * 0.5,
                )
                .size(frame_w as f32 * 4.0, frame_h as f32 * 4.0)
                .rotation(t * 0.4)
                .scale_uniform(1.0 + 0.08 * (t * 2.0).sin())
                .z(10.0),
        );
    }
}

/// GPU 精灵批故事视图。
struct SpriteBatchStory {
    /// 共享绘制状态。
    state: Rc<RefCell<SpriteState>>,
}

impl SpriteBatchStory {
    /// 创建故事视图。
    fn new() -> Self {
        Self {
            state: Rc::new(RefCell::new(SpriteState::default())),
        }
    }
}

impl Render for SpriteBatchStory {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();
        let (drawn, error) = {
            let state = self.state.borrow();
            (state.drawn, state.error.clone())
        };

        let mut root = v_flex()
            .id("render-sprite-story")
            .size_full()
            .p(px(16.0))
            .gap(px(12.0))
            .child(
                div()
                    .text_size(px(16.0))
                    .child(format!("GPU 精灵批 · {drawn} quads")),
            );

        let state = Rc::clone(&self.state);
        root = root.child(
            PaintCanvas::new(move |bounds, window| {
                // Web 首帧视口可能仍是 0×0，跳过绘制而非把瞬时零尺寸当成错误。
                if bounds.size.width.as_f32() <= 0.0 || bounds.size.height.as_f32() <= 0.0 {
                    return;
                }
                let mut state = state.borrow_mut();
                let SpriteState {
                    atlas,
                    sheet,
                    batch,
                    frame,
                    drawn,
                    error,
                } = &mut *state;
                if atlas.is_none() {
                    let Some((new_atlas, new_sheet)) = build_sprite_atlas() else {
                        *error = Some("程序化图集创建失败".into());
                        return;
                    };
                    *atlas = Some(new_atlas);
                    *sheet = Some(new_sheet);
                    *batch = SpriteBatch::new(SPRITE_CANVAS_WIDTH, SPRITE_CANVAS_HEIGHT);
                }
                let elapsed_ms = frame.saturating_mul(FRAME_MS);
                *frame = frame.wrapping_add(1);
                let (Some(atlas), Some(sheet)) = (atlas.as_ref(), sheet.as_ref()) else {
                    return;
                };
                fill_sprite_batch(sheet, batch, elapsed_ms);
                let camera = Camera2D::new(
                    [
                        SPRITE_CANVAS_WIDTH as f32 * 0.5,
                        SPRITE_CANVAS_HEIGHT as f32 * 0.5,
                    ],
                    1.0 + 0.04 * (elapsed_ms as f32 / 900.0).sin(),
                    0.0,
                );
                let clip = ClipRect {
                    x: 12,
                    y: 12,
                    width: SPRITE_CANVAS_WIDTH - 24,
                    height: SPRITE_CANVAS_HEIGHT - 24,
                };
                match paint_batch(
                    window,
                    bounds,
                    atlas,
                    batch,
                    camera,
                    Some(clip),
                    Some(rgpui::Hsla::from(rgba(0x090e1eff))),
                ) {
                    Ok(count) => {
                        *drawn = count;
                        *error = None;
                    }
                    Err(err) => *error = Some(format!("SpriteBatch 呈现失败：{err}")),
                }
            })
            .w(px(SPRITE_CANVAS_WIDTH as f32))
            .h(px(SPRITE_CANVAS_HEIGHT as f32))
            .rounded(px(12.0))
            .overflow_hidden(),
        );

        if let Some(message) = error {
            root = root.child(
                div()
                    .p(px(12.0))
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(rgba(0xff6b6b80))
                    .text_color(rgb(0xb3261e))
                    .text_size(px(12.0))
                    .child(message),
            );
        }

        root.child(div().text_size(px(12.0)).child(
            "SpriteSheet 帧动画 + 旋转/缩放呼吸/tint/z 交错 + 相机呼吸 + 裁剪 → paint_batch（核心 GPU 实例化管线）",
        ))
    }
}

// ==================== 粒子系统 ====================

/// 粒子系统状态。
#[derive(Default)]
struct ParticleState {
    /// 粒子呈现面。
    surface: Option<ParticleSurface>,
    /// 左下喷泉发射器。
    fountain: Option<ParticleSystem>,
    /// 右侧旋涡发射器。
    vortex: Option<ParticleSystem>,
    /// 上一帧时间（web_time 在浏览器走 performance.now）。
    last: Option<web_time::Instant>,
    /// 固定步长主循环。
    game: Option<GameLoop>,
    /// 已完成的固定步数。
    tick: u64,
    /// 后端名称。
    backend: Option<&'static str>,
    /// 当前平台不支持时为 true。
    unsupported: bool,
    /// 最近一帧绘制的粒子四边形数量。
    drawn: usize,
    /// 最近一次呈现错误。
    error: Option<String>,
}

/// 程序化生成 32×32 柔边光球图集。
fn build_particle_atlas() -> Option<(Atlas, AtlasRegion)> {
    let mut pixels = vec![0u8; (PARTICLE_ATLAS_SIZE * PARTICLE_ATLAS_SIZE * 4) as usize];
    let half = PARTICLE_FRAME_SIZE as f32 * 0.5;
    let pad = (PARTICLE_ATLAS_SIZE - PARTICLE_FRAME_SIZE) / 2;
    for y in 0..PARTICLE_FRAME_SIZE {
        for x in 0..PARTICLE_FRAME_SIZE {
            let dx = x as f32 + 0.5 - half;
            let dy = y as f32 + 0.5 - half;
            let dist = (dx * dx + dy * dy).sqrt() / half;
            let alpha = (1.0 - dist).clamp(0.0, 1.0).powf(1.6);
            let core = (1.0 - dist).clamp(0.0, 1.0).powf(4.0);
            let r = (200.0 + core * 55.0).clamp(0.0, 255.0) as u8;
            let g = (215.0 + core * 40.0).clamp(0.0, 255.0) as u8;
            let idx = ((y + pad) * PARTICLE_ATLAS_SIZE + (x + pad)) as usize * 4;
            pixels[idx..idx + 4].copy_from_slice(&[r, g, 255, (alpha * 255.0) as u8]);
        }
    }
    let region = AtlasRegion {
        x: pad,
        y: pad,
        width: PARTICLE_FRAME_SIZE,
        height: PARTICLE_FRAME_SIZE,
    };
    let atlas = Atlas::from_rgba(PARTICLE_ATLAS_SIZE, PARTICLE_ATLAS_SIZE, pixels)
        .ok()?
        .with_region("glow", region)
        .ok()?;
    Some((atlas, region))
}

/// 构建左下喷泉：向上扇形发射，受重力与阻尼影响，触底反弹并淡出。
fn build_fountain() -> Option<ParticleSystem> {
    let config = ParticleConfig::default()
        .shape(EmitterShape::Disk { radius: 8.0 })
        .origin(120.0, 268.0)
        .rate(130.0)
        .capacity(700)
        .lifetime(1.1, 1.9)
        .speed(160.0, 250.0)
        .direction(-2.35, -0.8)
        .size(8.0, 14.0)
        .size_curve(1.1, 0.3)
        .rotation(0.0, std::f32::consts::TAU)
        .spin(-1.5, 1.5)
        .color(
            ColorRamp::new([
                (0.0, [255, 245, 190, 255]),
                (0.35, [255, 160, 80, 235]),
                (0.75, [235, 75, 175, 160]),
                (1.0, [120, 40, 220, 0]),
            ])
            .ok()?,
        )
        .force(Force::Gravity([0.0, 360.0]))
        .force(Force::Drag(0.35))
        .bounds(WorldBounds::new([12.0, 12.0], [468.0, 308.0], 0.55).ok()?)
        .seed(0xF0A1_7A);
    ParticleSystem::new(config).ok()
}

/// 构建右侧旋涡：圆环发射，切向涡旋 + 轻微径向吸引。
fn build_vortex() -> Option<ParticleSystem> {
    let center = [340.0, 160.0];
    let config = ParticleConfig::default()
        .shape(EmitterShape::Ring {
            inner: 26.0,
            outer: 54.0,
        })
        .origin(center[0], center[1])
        .rate(95.0)
        .capacity(700)
        .lifetime(1.4, 2.4)
        .speed(12.0, 38.0)
        .direction(0.0, std::f32::consts::TAU)
        .size(7.0, 12.0)
        .size_curve(0.6, 1.15)
        .rotation(0.0, std::f32::consts::TAU)
        .spin(-2.5, 2.5)
        .color(
            ColorRamp::new([
                (0.0, [120, 240, 255, 220]),
                (0.45, [90, 150, 255, 235]),
                (0.8, [180, 90, 255, 165]),
                (1.0, [80, 60, 200, 0]),
            ])
            .ok()?,
        )
        .force(Force::Vortex {
            center,
            strength: 620.0,
            radius: 140.0,
        })
        .force(Force::Radial {
            center,
            strength: -110.0,
            radius: 140.0,
        })
        .force(Force::Drag(0.85))
        .bounds(WorldBounds::new([12.0, 12.0], [468.0, 308.0], 0.4).ok()?)
        .seed(0x5EED_2026);
    ParticleSystem::new(config).ok()
}

/// 粒子系统故事视图。
struct ParticleStory {
    /// 共享绘制状态。
    state: Rc<RefCell<ParticleState>>,
}

impl ParticleStory {
    /// 创建故事视图（粒子系统在首次绘制时惰性初始化）。
    fn new() -> Self {
        Self {
            state: Rc::new(RefCell::new(ParticleState::default())),
        }
    }
}

impl Render for ParticleStory {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();
        let (backend, drawn, tick, unsupported, error) = {
            let state = self.state.borrow();
            (
                state.backend.unwrap_or("探测中"),
                state.drawn,
                state.tick,
                state.unsupported && state.surface.is_none(),
                state.error.clone(),
            )
        };

        let mut root = v_flex()
            .id("render-particle-story")
            .size_full()
            .p(px(16.0))
            .gap(px(12.0))
            .child(
                div()
                    .text_size(px(16.0))
                    .child(format!("粒子系统 · {drawn} 粒子 · {tick} 步 · {backend}")),
            );

        if unsupported {
            root = root.child(
                div()
                    .p(px(16.0))
                    .rounded(px(10.0))
                    .border_1()
                    .child("当前平台无法创建粒子呈现面，已安全降级。"),
            );
        } else {
            let state = Rc::clone(&self.state);
            root = root.child(
                PaintCanvas::new(move |bounds, window| {
                    if bounds.size.width.as_f32() <= 0.0 || bounds.size.height.as_f32() <= 0.0 {
                        return;
                    }
                    let mut state = state.borrow_mut();
                    let now = web_time::Instant::now();
                    if state.surface.is_none() && !state.unsupported {
                        let Some((atlas, region)) = build_particle_atlas() else {
                            state.error = Some("粒子图集创建失败".into());
                            return;
                        };
                        let Some(surface) =
                            ParticleSurface::new(PARTICLE_WIDTH, PARTICLE_HEIGHT, atlas, region)
                        else {
                            state.unsupported = true;
                            return;
                        };
                        let (Some(fountain), Some(vortex)) = (build_fountain(), build_vortex())
                        else {
                            state.error = Some("粒子发射器创建失败".into());
                            return;
                        };
                        let Ok(game) =
                            GameLoop::new(GameLoopConfig::default().fixed_step(1.0 / 120.0))
                        else {
                            state.error = Some("固定步长主循环创建失败".into());
                            return;
                        };
                        state.backend = Some(surface.backend_name());
                        state.surface = Some(surface);
                        state.fountain = Some(fountain);
                        state.vortex = Some(vortex);
                        state.game = Some(game);
                        state.last = Some(now);
                    }

                    let dt = state
                        .last
                        .map(|last| (now - last).as_secs_f32())
                        .unwrap_or(0.0)
                        .min(0.1);
                    state.last = Some(now);

                    let mut simulated = 0.0;
                    if let Some(game) = state.game.as_mut() {
                        let end = game.advance(dt, |time| simulated += time.fixed_step);
                        let time = game.time();
                        state.tick = time.tick;
                        if matches!(end, LoopTick::Paused { .. }) {
                            simulated = 0.0;
                        }
                    }

                    let camera = Camera2D::new(
                        [PARTICLE_WIDTH as f32 * 0.5, PARTICLE_HEIGHT as f32 * 0.5],
                        1.0,
                        0.0,
                    );
                    let clip = ClipRect {
                        x: 12,
                        y: 12,
                        width: PARTICLE_WIDTH - 24,
                        height: PARTICLE_HEIGHT - 24,
                    };
                    let ParticleState {
                        surface,
                        fountain,
                        vortex,
                        drawn,
                        error,
                        ..
                    } = &mut *state;
                    let (Some(surface), Some(fountain), Some(vortex)) =
                        (surface.as_mut(), fountain.as_mut(), vortex.as_mut())
                    else {
                        return;
                    };
                    match surface.paint_instanced_all(
                        window,
                        bounds,
                        &mut [fountain, vortex],
                        simulated,
                        camera,
                        Some(clip),
                        Some(rgpui::Hsla::from(rgba(0x090e1eff))),
                    ) {
                        Ok(count) => {
                            *drawn = count;
                            *error = None;
                        }
                        Err(err) => *error = Some(format!("粒子呈现失败：{err}")),
                    }
                })
                .w(px(PARTICLE_WIDTH as f32))
                .h(px(PARTICLE_HEIGHT as f32))
                .rounded(px(12.0))
                .overflow_hidden(),
            );
        }

        if let Some(message) = error {
            root = root.child(
                div()
                    .p(px(12.0))
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(rgba(0xff6b6b80))
                    .text_color(rgb(0xb3261e))
                    .text_size(px(12.0))
                    .child(message),
            );
        }

        root.child(div().text_size(px(12.0)).child(
            "ParticleConfig（Disk / Ring 发射器 + Gravity / Vortex / Radial / Drag 力场 + 颜色渐变）→ GameLoop 固定 1/120s 步长 → ParticleSurface::paint_instanced_all",
        ))
    }
}

// ==================== Lottie 动画 ====================

/// 内置 Lottie 子集合成（300×240、60 帧 @ 30fps）：修剪路径圆环、
/// 父子变换渐变五角星、贝塞尔轨道圆点，背景放在数组末尾（Lottie 数组首项最靠前，
/// 求值层按反向遍历让末项先绘制，放首位会把其他图形全部盖住）。
const LOTTIE_DEMO: &str = r#"{
  "v": "5.7.4", "fr": 30, "ip": 0, "op": 60, "w": 300, "h": 240, "nm": "rgpui story Lottie Demo",
  "layers": [
    {
      "ind": 2, "ty": 4, "nm": "Trim Ring", "ip": 0, "op": 61,
      "ks": {
        "p": {"a": 0, "k": [150, 120, 0]},
        "a": {"a": 0, "k": [0, 0, 0]},
        "s": {"a": 0, "k": [100, 100, 100]},
        "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}
      },
      "shapes": [{
        "ty": "gr", "it": [
          {"ty": "el", "p": {"a": 0, "k": [0, 0]}, "s": {"a": 0, "k": [156, 156]}},
          {"ty": "tm",
           "s": {"a": 1, "k": [{"t": 0, "s": [0], "o": {"x": 0.4, "y": 0}, "i": {"x": 0.6, "y": 1}},
                              {"t": 60, "s": [70]}]},
           "e": {"a": 1, "k": [{"t": 0, "s": [55], "o": {"x": 0.4, "y": 0}, "i": {"x": 0.6, "y": 1}},
                              {"t": 60, "s": [125]}]},
           "o": {"a": 0, "k": 0}, "m": 1},
          {"ty": "gs", "t": 1,
           "g": {"p": 3, "k": {"a": 0, "k": [0, 0.0, 0.82, 1.0, 0.5, 0.55, 0.25, 1.0, 1, 1.0, 0.25, 0.65]}},
           "s": {"a": 0, "k": [-78, -78]}, "e": {"a": 0, "k": [78, 78]},
           "w": {"a": 0, "k": 6}, "o": {"a": 0, "k": 100}, "lc": 2, "lj": 2, "ml": 4},
          {"ty": "tr", "p": {"a": 0, "k": [0, 0]}, "a": {"a": 0, "k": [0, 0]},
           "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}}
        ]
      }]
    },
    {
      "ind": 3, "ty": 4, "nm": "Gradient Star", "ip": 0, "op": 61, "parent": 5,
      "ks": {
        "p": {"a": 0, "k": [0, 0, 0]}, "a": {"a": 0, "k": [0, 0, 0]},
        "s": {"a": 1, "k": [{"t": 0, "s": [100, 100, 100], "o": {"x": 0.42, "y": 0}, "i": {"x": 0.58, "y": 1}},
                            {"t": 30, "s": [112, 112, 100], "o": {"x": 0.42, "y": 0}, "i": {"x": 0.58, "y": 1}},
                            {"t": 60, "s": [100, 100, 100]}]},
        "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}
      },
      "shapes": [{
        "ty": "gr", "it": [
          {"ty": "sr", "sy": 1, "pt": {"a": 0, "k": 5},
           "p": {"a": 0, "k": [0, 0]}, "r": {"a": 0, "k": 0},
           "or": {"a": 0, "k": 44}, "ir": {"a": 0, "k": 19},
           "os": {"a": 0, "k": 0}, "is": {"a": 0, "k": 0}},
          {"ty": "st", "c": {"a": 0, "k": [1, 1, 1, 1]}, "o": {"a": 0, "k": 85},
           "w": {"a": 0, "k": 2}, "lc": 2, "lj": 2, "ml": 4},
          {"ty": "gf", "t": 1,
           "g": {"p": 3, "k": {"a": 0, "k": [0, 0.05, 0.9, 0.95, 0.5, 0.45, 0.35, 1.0, 1, 0.98, 0.35, 0.6]}},
           "s": {"a": 0, "k": [-44, -44]}, "e": {"a": 0, "k": [44, 44]},
           "o": {"a": 0, "k": 100}, "r": 1},
          {"ty": "tr", "p": {"a": 0, "k": [0, 0]}, "a": {"a": 0, "k": [0, 0]},
           "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}}
        ]
      }]
    },
    {
      "ind": 4, "ty": 4, "nm": "Orbiting Dot", "ip": 0, "op": 61,
      "ks": {
        "p": {"a": 1, "k": [
          {"t": 0,  "s": [150, 42, 0],  "to": [50, 0, 0],   "ti": [-50, 0, 0]},
          {"t": 30, "s": [150, 198, 0], "to": [-50, 0, 0],  "ti": [50, 0, 0]},
          {"t": 60, "s": [150, 42, 0]}
        ]},
        "a": {"a": 0, "k": [0, 0, 0]}, "s": {"a": 0, "k": [100, 100, 100]},
        "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}
      },
      "shapes": [{
        "ty": "gr", "it": [
          {"ty": "el", "p": {"a": 0, "k": [0, 0]}, "s": {"a": 0, "k": [18, 18]}},
          {"ty": "fl", "c": {"a": 0, "k": [0.45, 1.0, 0.75, 1]}, "o": {"a": 0, "k": 100}},
          {"ty": "tr", "p": {"a": 0, "k": [0, 0]}, "a": {"a": 0, "k": [0, 0]},
           "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}}
        ]
      }]
    },
    {
      "ind": 5, "ty": 3, "nm": "Star Parent", "ip": 0, "op": 61,
      "ks": {
        "p": {"a": 0, "k": [150, 120, 0]}, "a": {"a": 0, "k": [0, 0, 0]},
        "s": {"a": 0, "k": [100, 100, 100]},
        "r": {"a": 1, "k": [{"t": 0, "s": [0], "o": {"x": 0.25, "y": 0.1}, "i": {"x": 0.75, "y": 0.9}},
                            {"t": 60, "s": [360]}]},
        "o": {"a": 0, "k": 100}
      }
    },
    {
      "ind": 1, "ty": 1, "nm": "Background", "ip": 0, "op": 61,
      "sc": [0.035, 0.055, 0.11, 1], "sw": 300, "sh": 240,
      "ks": {"p": {"a": 0, "k": [150, 120, 0]}}
    }
  ]
}"#;

/// Lottie 动画故事视图。
struct LottieStory {
    /// 共享 Lottie 播放器；解析失败时为 None。
    player: Option<Rc<RefCell<LottiePlayer>>>,
    /// 合成解析错误信息。
    error: Option<String>,
}

impl LottieStory {
    /// 解析内置 Lottie 合成并创建处于播放状态的播放器。
    fn new() -> Self {
        match LottieComposition::from_json(LOTTIE_DEMO) {
            Ok(composition) => Self {
                player: Some(Rc::new(RefCell::new(LottiePlayer::new(composition)))),
                error: None,
            },
            Err(err) => Self {
                player: None,
                error: Some(format!("Lottie 合成解析失败：{err}")),
            },
        }
    }
}

impl Render for LottieStory {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();
        let Some(player) = self.player.as_ref() else {
            return v_flex()
                .id("render-lottie-story")
                .size_full()
                .p(px(16.0))
                .gap(px(12.0))
                .child(div().text_size(px(16.0)).child("Lottie 动画"))
                .child(div().child(self.error.clone().unwrap_or_default()));
        };

        let (frame, playing, looping, speed, shapes, texts, layers, progress) = {
            let player = player.borrow();
            let evaluated = player.evaluate();
            (
                player.frame(),
                player.is_playing(),
                player.is_looping(),
                player.speed(),
                evaluated.shapes.len(),
                evaluated.texts.len(),
                evaluated.layers.len(),
                player.progress(),
            )
        };
        let status = if playing { "播放中" } else { "已暂停" };
        let loop_text = if looping { "循环" } else { "单次" };

        v_flex()
            .id("render-lottie-story")
            .size_full()
            .p(px(16.0))
            .gap(px(12.0))
            .child(
                div().text_size(px(16.0)).child(format!(
                    "Lottie 矢量动画 · 第 {frame:.1} 帧 · {shapes} 条路径 · {texts} 文本 · {layers} 图层"
                )),
            )
            .child(
                h_flex()
                    .gap(px(8.0))
                    .items_center()
                    .child(
                        Button::new("render-lottie-toggle")
                            .small()
                            .label(if playing { "暂停" } else { "播放" })
                            .on_click(cx.listener(|this: &mut Self, _, _, cx| {
                                if let Some(player) = this.player.as_ref() {
                                    player.borrow_mut().toggle();
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("render-lottie-loop")
                            .small()
                            .label(if looping { "循环开" } else { "循环关" })
                            .on_click(cx.listener(|this: &mut Self, _, _, cx| {
                                if let Some(player) = this.player.as_ref() {
                                    let mut player = player.borrow_mut();
                                    let looping = player.is_looping();
                                    player.set_looping(!looping);
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("render-lottie-restart")
                            .small()
                            .label("重播")
                            .on_click(cx.listener(|this: &mut Self, _, _, cx| {
                                if let Some(player) = this.player.as_ref() {
                                    let mut player = player.borrow_mut();
                                    player.seek(0.0);
                                    player.set_speed(1.0);
                                    player.play();
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                LottieView::new(Rc::clone(player))
                    .w(px(300.0))
                    .h(px(240.0))
                    .rounded(px(12.0))
                    .overflow_hidden(),
            )
            .child(div().text_size(px(12.0)).child(format!(
                "{status} · {loop_text} · {speed:.1}× · 进度 {:.0}%",
                progress * 100.0
            )))
            .child(div().text_size(px(12.0)).child(
                "LottieComposition::from_json（五角星渐变填充 + 修剪路径 + 贝塞尔轨道 + 父子变换）→ LottiePlayer → LottieView",
            ))
    }
}
