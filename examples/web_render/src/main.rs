//! rgpui-render 的 Web 宿主示例：在浏览器中验证三条 GPU 呈现链路——
//! 1. `GpuContext` 借窗口 wgpu 设备、创建同设备离屏纹理并贴回窗口（`SurfaceSource::WgpuTexture`）；
//! 2. `EffectSurface` 的 RTT 后处理链（Bloom / Blend / ToneMap / 色差 / 暗角）；
//! 3. `SpriteBatch` + `paint_batch` 经核心 GPU 实例化管线绘制精灵。
//!
//! 桌面端同样可运行（Windows D3D11 / Linux wgpu 后端）。
//!
//! 运行：
//!
//! ```text
//! # Web（需要 trunk，在 examples/web_render 目录执行）
//! # 用 release：debug 构建带完整调试信息，wasm 约 340MB，浏览器无法加载。
//! trunk serve --release
//!
//! # 用查询参数直接打开指定模式：gpu（默认）/ rtt / sprite
//! # http://127.0.0.1:8083/?mode=rtt
//!
//! # 桌面（也可用 WEB_RENDER_MODE=rtt|sprite 指定模式）
//! cargo run -p web_render
//! ```

#![cfg_attr(target_family = "wasm", no_main)]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use rgpui::prelude::*;
use rgpui::{
    App, Bounds, Context, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId,
    Pixels, Render, SharedString, Style, StyleRefinement, Styled, TitlebarOptions, ToggleGroup,
    Window, WindowBounds, WindowOptions, div, px, rgb, rgba, size, v_flex,
};
use rgpui_render::effects::{BlendMode, Effect, EffectSurface, ToneMapCurve};
use rgpui_render::{
    Atlas, Camera2D, ClipRect, GpuContext, GpuTexture, Sprite, SpriteBatch, SpriteSheet,
    paint_batch,
};

/// 离屏纹理的物理尺寸（GPU 纹理与 RTT 特效共用）。
const TEXTURE_WIDTH: u32 = 192;
/// 离屏纹理的物理高度。
const TEXTURE_HEIGHT: u32 = 144;
/// 棋盘格单元边长（像素）。
const CELL: u32 = 12;

/// 精灵画布物理宽度。
const SPRITE_CANVAS_WIDTH: u32 = 480;
/// 精灵画布物理高度。
const SPRITE_CANVAS_HEIGHT: u32 = 320;
/// 精灵图集尺寸（2×2 网格，帧间 4px 留白）。
const SPRITE_ATLAS_SIZE: u32 = 64;
/// 精灵图集网格列数。
const SPRITE_ATLAS_COLUMNS: u32 = 2;
/// 精灵图集网格行数。
const SPRITE_ATLAS_ROWS: u32 = 2;
/// 精灵图集帧间留白。
const SPRITE_ATLAS_PADDING: u32 = 4;
/// 场景中同时绘制的精灵数量。
const SPRITE_COUNT: usize = 48;

/// 每帧推进的假定毫秒数（wasm 上无 `std::time::Instant`，用帧计数驱动动画）。
const FRAME_MS: u32 = 16;

#[cfg(target_family = "wasm")]
use std::borrow::Cow;

#[cfg(target_family = "wasm")]
thread_local! {
    /// wasm 下 `run_embedded` 立即返回，必须持有 `ApplicationHandle` 防止 App 被释放。
    static APPLICATION: RefCell<Option<rgpui::ApplicationHandle>> = const { RefCell::new(None) };
}

// ==================== 模式 1：GPU 离屏纹理 ====================

/// 视图与绘制元素共享的 GPU 状态（只在窗口 UI 线程访问）。
#[derive(Default)]
struct GpuState {
    /// 借出的窗口 GPU 上下文（保存设备句柄克隆）。
    gpu: Option<GpuContext>,
    /// 创建的离屏纹理。
    texture: Option<GpuTexture>,
    /// 已绘制的帧计数（wasm 上无 `std::time::Instant`，用帧计数驱动动画）。
    frame: u32,
    /// 后端名称（`d3d11` / `wgpu`）。
    backend: Option<&'static str>,
    /// 当前后端不支持 `GpuContext`（macOS / TUI）时为 true，用于显示降级提示。
    unsupported: bool,
    /// CPU 像素暂存，避免每帧重新分配。
    pixels: Vec<u8>,
}

/// 在元素绘制阶段驱动 GPU 纹理的示例元素。
struct GpuCanvas {
    state: Rc<RefCell<GpuState>>,
    style: StyleRefinement,
}

impl GpuCanvas {
    /// 滚动棋盘格 RGBA8 像素：格子随帧计数横向移动，高亮竖条向右扫动。
    fn fill_checkerboard(pixels: &mut Vec<u8>, shift: u32, phase: u32) {
        pixels.resize((TEXTURE_WIDTH * TEXTURE_HEIGHT * 4) as usize, 0);
        for y in 0..TEXTURE_HEIGHT {
            for x in 0..TEXTURE_WIDTH {
                let cell_index = (x / CELL).wrapping_add(shift) + y / CELL;
                let base = if cell_index.is_multiple_of(2) {
                    (0x10u8, 0x18u8, 0x38u8)
                } else {
                    (0x1du8, 0x52u8, 0xd0u8)
                };
                let accent = x.abs_diff(phase % TEXTURE_WIDTH) < CELL / 2;
                let (r, g, b) = if accent {
                    (0x7du8, 0xe3u8, 0xfcu8)
                } else {
                    base
                };
                let offset = ((y * TEXTURE_WIDTH + x) * 4) as usize;
                pixels[offset] = r;
                pixels[offset + 1] = g;
                pixels[offset + 2] = b;
                pixels[offset + 3] = 0xff;
            }
        }
    }
}

impl Element for GpuCanvas {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    /// 按样式请求布局。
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

    /// 无需预绘制状态。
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

    /// 借窗口设备创建离屏纹理、上传 RGBA8 并经 `surface()` 贴回窗口。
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

        // 首次绘制：借窗口设备并创建同设备纹理；不支持的后端降级显示占位文案。
        if state.gpu.is_none() {
            let Some(gpu) = GpuContext::from_window(window) else {
                state.unsupported = true;
                return;
            };
            match gpu.create_texture(TEXTURE_WIDTH, TEXTURE_HEIGHT) {
                Ok(texture) => {
                    state.backend = Some(gpu.backend_name());
                    state.gpu = Some(gpu);
                    state.texture = Some(texture);
                    state.unsupported = false;
                }
                Err(err) => {
                    eprintln!("创建 GPU 离屏纹理失败：{err:#}");
                    state.unsupported = true;
                    return;
                }
            }
        }

        let frame = state.frame;
        state.frame = state.frame.wrapping_add(1);
        let shift = (frame / 5) % (TEXTURE_WIDTH / CELL);
        let phase = (frame * 2) % (TEXTURE_WIDTH + 40);
        Self::fill_checkerboard(&mut state.pixels, shift, phase);

        let (Some(gpu), Some(texture)) = (state.gpu.as_ref(), state.texture.as_ref()) else {
            return;
        };
        if let Err(err) = gpu.upload_rgba(texture, state.pixels.as_slice()) {
            eprintln!("上传 GPU 离屏纹理失败：{err:#}");
            return;
        }
        // 经 surface() 贴回窗口；paint() 自动登记纹理存活到呈现完成。
        texture.paint(window, bounds);
    }
}

impl IntoElement for GpuCanvas {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Styled for GpuCanvas {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

// ==================== 模式 2：RTT 后处理链 ====================

/// RTT 后处理链示例状态。
#[derive(Default)]
struct EffectsState {
    /// 借设备创建的离屏纹理与后处理链。
    surface: Option<EffectSurface>,
    /// 后端名称。
    backend: Option<&'static str>,
    /// 当前后端不支持借设备时为 true。
    unsupported: bool,
    /// 最近一次后处理/呈现失败信息（显示在界面上便于 Web 排障）。
    error: Option<String>,
    /// 已绘制的帧计数。
    frame: u32,
    /// 源 RGBA8 缓冲，跨帧复用。
    source: Vec<u8>,
}

/// 生成光球源图：深色背景 + 随时间脉动的青紫光球、环绕亮点与细环。
fn render_orb(pixels: &mut Vec<u8>, elapsed_ms: u32) {
    pixels.resize((TEXTURE_WIDTH * TEXTURE_HEIGHT * 4) as usize, 0);
    let cx = TEXTURE_WIDTH as f32 * 0.5;
    let cy = TEXTURE_HEIGHT as f32 * 0.5;
    let t = elapsed_ms as f32 * 0.001;
    let orb_r = 26.0 + 5.0 * (t * 2.4).sin();
    let orbit_x = cx + 42.0 * (t * 0.9).cos();
    let orbit_y = cy + 28.0 * (t * 1.3).sin();

    for y in 0..TEXTURE_HEIGHT {
        for x in 0..TEXTURE_WIDTH {
            let px = x as f32;
            let py = y as f32;
            let d = (px - cx).hypot(py - cy);
            let d2 = (px - orbit_x).hypot(py - orbit_y);

            // 背景渐变：越靠上越偏深蓝。
            let mut r = 8.0 + 10.0 * (1.0 - py / TEXTURE_HEIGHT as f32);
            let mut g = 12.0 + 14.0 * (1.0 - py / TEXTURE_HEIGHT as f32);
            let mut b = 30.0 + 26.0 * (1.0 - py / TEXTURE_HEIGHT as f32);

            // 主光球：青色核心 + 紫色外晕。
            let core = (1.0 - (d / orb_r).min(1.0)).max(0.0).powi(2);
            let halo = (1.0 - (d / (orb_r * 2.2)).min(1.0)).max(0.0).powi(2);
            r += 90.0 * halo + 180.0 * core;
            g += 190.0 * halo + 235.0 * core;
            b += 255.0 * halo + 255.0 * core;

            // 环绕的小亮点。
            let spark = (1.0 - (d2 / 12.0).min(1.0)).max(0.0).powi(2);
            r += 255.0 * spark;
            g += 130.0 * spark;
            b += 200.0 * spark;

            // 细环：距离主光球 orb_r * 1.55 的窄带。
            let ring = (1.0 - ((d - orb_r * 1.55).abs() / 2.0).min(1.0)).max(0.0);
            r += 70.0 * ring;
            g += 210.0 * ring;
            b += 255.0 * ring;

            let offset = ((y * TEXTURE_WIDTH + x) * 4) as usize;
            pixels[offset] = r.clamp(0.0, 255.0) as u8;
            pixels[offset + 1] = g.clamp(0.0, 255.0) as u8;
            pixels[offset + 2] = b.clamp(0.0, 255.0) as u8;
            pixels[offset + 3] = 0xff;
        }
    }
}

/// 在绘制阶段执行 RTT 后处理并贴回窗口的示例元素。
struct EffectCanvas {
    state: Rc<RefCell<EffectsState>>,
    style: StyleRefinement,
}

impl Element for EffectCanvas {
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

    /// 借窗口设备创建 `EffectSurface`，逐帧生成源图并应用后处理链后贴回窗口。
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
        if state.surface.is_none() && !state.unsupported {
            match EffectSurface::from_window(window, TEXTURE_WIDTH, TEXTURE_HEIGHT) {
                Some(surface) => {
                    state.backend = surface.backend_name();
                    state.surface = Some(surface);
                    state.unsupported = false;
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

        let frame = state.frame;
        state.frame = state.frame.wrapping_add(1);
        let elapsed_ms = frame.saturating_mul(FRAME_MS);
        render_orb(&mut state.source, elapsed_ms);
        let t = elapsed_ms as f32 * 0.001;

        // 参数用正弦随时间呼吸，替代桌面示例的时间轴，避免依赖 `Instant`。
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

        let EffectsState {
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
            Err(err) => {
                report_error(&format!("RTT render failed: {err}"));
                *error = Some(format!("RTT render failed: {err}"));
            }
        }
    }
}

impl IntoElement for EffectCanvas {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Styled for EffectCanvas {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

// ==================== 模式 3：SpriteBatch 精灵批 ====================

/// 精灵批示例状态。
#[derive(Default)]
struct SpriteState {
    /// 程序化图集。
    atlas: Option<Atlas>,
    /// 精灵表（用于帧动画 UV 切换与裁剪）。
    sheet: Option<SpriteSheet>,
    /// 复用的精灵批。
    batch: SpriteBatch,
    /// 已绘制的帧计数。
    frame: u32,
    /// 最近一帧实际绘制的四边形数量。
    drawn: usize,
    /// 最近一次呈现失败信息。
    error: Option<String>,
}

/// 程序化生成 2×2 图集：青色菱形、金色星芒、洋红光球、翠绿十字。
fn build_sprite_atlas() -> (Atlas, SpriteSheet) {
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
    let atlas = Atlas::from_rgba(SPRITE_ATLAS_SIZE, SPRITE_ATLAS_SIZE, pixels).unwrap();
    let sheet = SpriteSheet::new(
        atlas.clone(),
        SPRITE_ATLAS_COLUMNS,
        SPRITE_ATLAS_ROWS,
        SPRITE_ATLAS_PADDING,
    )
    .unwrap();
    (atlas, sheet)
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
        batch.push(
            Sprite::new(region)
                .position(x, y)
                .size(frame_w as f32 * 1.6, frame_h as f32 * 1.6)
                .rotation(t * (0.6 + (i % 3) as f32 * 0.25) * if i % 2 == 0 { 1.0 } else { -1.0 })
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

/// 在绘制阶段驱动精灵批的示例元素。
struct SpriteCanvas {
    state: Rc<RefCell<SpriteState>>,
    style: StyleRefinement,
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

    /// 初始化图集/精灵表并逐帧重建精灵批，经 `paint_batch` 交给核心 GPU 实例化管线。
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
        // Web 首帧的窗口视口可能还是 0×0（等浏览器回报尺寸），此时跳过绘制而不是
        // 把瞬时零尺寸当成错误，后续帧拿到有效尺寸即可正常出图。
        if bounds.size.width.as_f32() <= 0.0 || bounds.size.height.as_f32() <= 0.0 {
            return;
        }

        let mut state = self.state.borrow_mut();
        let SpriteState {
            atlas,
            sheet,
            batch,
            frame,
            drawn,
            error,
        } = &mut *state;

        if atlas.is_none() {
            let (new_atlas, new_sheet) = build_sprite_atlas();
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
        // 相机轻微缩放呼吸，裁剪区留出 12px 边框展示裁剪效果。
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
            Err(err) => {
                // 同步到 console 与错误 box：Web 画布缺少 CJK 字体，中文错误在界面不可读，
                // console 里能拿到完整的诊断信息。
                let viewport = window.viewport_size();
                report_error(&format!(
                    "SpriteBatch present failed: {err} | bounds=({:.1},{:.1},{:.1},{:.1}) vp=({:.1},{:.1}) atlas=({},{})",
                    bounds.origin.x.as_f32(),
                    bounds.origin.y.as_f32(),
                    bounds.size.width.as_f32(),
                    bounds.size.height.as_f32(),
                    viewport.width.as_f32(),
                    viewport.height.as_f32(),
                    atlas.width(),
                    atlas.height()
                ));
                *error = Some(format!("SpriteBatch present failed: {err}"));
            }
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

// ==================== 根视图：模式切换 ====================

/// 根视图：顶部切换组 + 当前模式的画布与说明。
struct WebDemo {
    /// 当前模式下标（0 = GPU 纹理，1 = RTT 特效，2 = 精灵批）。
    mode: Arc<AtomicUsize>,
    /// 模式 1 状态。
    gpu: Rc<RefCell<GpuState>>,
    /// 模式 2 状态。
    effects: Rc<RefCell<EffectsState>>,
    /// 模式 3 状态。
    sprites: Rc<RefCell<SpriteState>>,
}

impl Render for WebDemo {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();

        let mode = self.mode.load(Ordering::Relaxed).min(2);
        let selector = ToggleGroup::new(vec![
            "GPU Texture".into(),
            "RTT Effects".into(),
            "SpriteBatch".into(),
        ])
        .selected(Some(mode))
        .on_change({
            let mode = Arc::clone(&self.mode);
            move |ix, _, _| {
                mode.store(ix, Ordering::Relaxed);
            }
        });

        let mut root = v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_4()
            .p_6()
            .bg(rgb(0x070a16))
            .child(selector);

        match mode {
            0 => {
                let (backend, unsupported) = {
                    let state = self.gpu.borrow();
                    (
                        state.backend.unwrap_or("probing"),
                        state.unsupported && state.gpu.is_none(),
                    )
                };
                let title: SharedString = match backend {
                    "probing" => "GPU offscreen texture".into(),
                    name => format!("GPU offscreen texture · {name}").into(),
                };
                root = root.child(div().text_lg().text_color(rgb(0xf4f6ff)).child(title));
                if unsupported {
                    root = root.child(
                        div()
                            .p_4()
                            .rounded(px(10.0))
                            .border_1()
                            .border_color(rgba(0xffffff33))
                            .text_sm()
                            .text_color(rgb(0x9aa4bf))
                            .child("No borrowable window GPU device on this platform (GpuContext::from_window returned None); degraded safely"),
                    );
                } else {
                    root = root.child(
                        GpuCanvas {
                            state: Rc::clone(&self.gpu),
                            style: StyleRefinement::default(),
                        }
                        .w(px(TEXTURE_WIDTH as f32 * 2.0))
                        .h(px(TEXTURE_HEIGHT as f32 * 2.0))
                        .rounded(px(12.0))
                        .overflow_hidden(),
                    );
                }
                root = root.child(div().text_sm().text_color(rgb(0x9aa4bf)).child(
                    "GpuContext::from_window → create_texture → upload_rgba → GpuTexture::paint",
                ));
            }
            1 => {
                let (backend, unsupported, error) = {
                    let state = self.effects.borrow();
                    (
                        state.backend.unwrap_or("probing"),
                        state.unsupported && state.surface.is_none(),
                        state.error.clone(),
                    )
                };
                let title: SharedString = match backend {
                    "probing" => "RTT effect chain".into(),
                    name => format!("RTT effect chain · {name}").into(),
                };
                root = root.child(div().text_lg().text_color(rgb(0xf4f6ff)).child(title));
                if unsupported {
                    root = root.child(
                        div()
                            .p_4()
                            .rounded(px(10.0))
                            .border_1()
                            .border_color(rgba(0xffffff33))
                            .text_sm()
                            .text_color(rgb(0x9aa4bf))
                            .child("EffectSurface unavailable on this platform; degraded safely"),
                    );
                } else {
                    // 画布常驻，错误只作为附加提示：瞬时失败（如首帧视口为 0）后仍能
                    // 在后续帧自动恢复，不能因为错误把画布卸载掉导致永远无法重试。
                    root = root.child(
                        EffectCanvas {
                            state: Rc::clone(&self.effects),
                            style: StyleRefinement::default(),
                        }
                        .w(px(TEXTURE_WIDTH as f32 * 2.0))
                        .h(px(TEXTURE_HEIGHT as f32 * 2.0))
                        .rounded(px(12.0))
                        .overflow_hidden(),
                    );
                    if let Some(message) = error {
                        root = root.child(
                            div()
                                .p_4()
                                .rounded(px(10.0))
                                .border_1()
                                .border_color(rgba(0xff6b6b80))
                                .text_sm()
                                .text_color(rgb(0xffb3b3))
                                .child(message),
                        );
                    }
                }
                root = root.child(
                    div()
                        .text_sm()
                        .text_color(rgb(0x9aa4bf))
                        .child("EffectSurface::from_window → EffectChain (Bloom / Screen / ACES / ChromaticAberration / Vignette) → EffectSurface::render"),
                );
            }
            _ => {
                let (drawn, error) = {
                    let state = self.sprites.borrow();
                    (state.drawn, state.error.clone())
                };
                let title: SharedString =
                    format!("SpriteBatch · core-instanced · {drawn} quads").into();
                root = root.child(div().text_lg().text_color(rgb(0xf4f6ff)).child(title));
                // 画布常驻，错误只作为附加提示：瞬时失败后仍能在后续帧自动恢复。
                root = root.child(
                    SpriteCanvas {
                        state: Rc::clone(&self.sprites),
                        style: StyleRefinement::default(),
                    }
                    .w(px(SPRITE_CANVAS_WIDTH as f32))
                    .h(px(SPRITE_CANVAS_HEIGHT as f32))
                    .rounded(px(12.0))
                    .overflow_hidden(),
                );
                if let Some(message) = error {
                    root = root.child(
                        div()
                            .p_4()
                            .rounded(px(10.0))
                            .border_1()
                            .border_color(rgba(0xff6b6b80))
                            .text_sm()
                            .text_color(rgb(0xffb3b3))
                            .child(message),
                    );
                }
                root = root.child(
                    div()
                        .text_sm()
                        .text_color(rgb(0x9aa4bf))
                        .child("Atlas → SpriteSheet → SpriteBatch::build (z sort / camera / clip) → paint_batch (core GPU instancing)"),
                );
            }
        }

        root
    }
}

/// 输出错误诊断：Web 写到浏览器 console（画布缺 CJK 字体，中文错误在界面不可读），
/// 桌面写 stderr。
fn report_error(message: &str) {
    #[cfg(target_family = "wasm")]
    {
        web_sys::console::error_1(&message.into());
    }
    #[cfg(not(target_family = "wasm"))]
    {
        eprintln!("{message}");
    }
}

/// 解析初始模式：Web 读 `?mode=gpu|rtt|sprite`，桌面读 `WEB_RENDER_MODE` 环境变量。
/// 模式切换控件画在 canvas 上，查询参数便于直接打开某一模式与自动化验证。
fn initial_mode() -> usize {
    #[cfg(target_family = "wasm")]
    {
        use web_sys::UrlSearchParams;
        let Some(window) = web_sys::window() else {
            return 0;
        };
        let Ok(search) = window.location().search() else {
            return 0;
        };
        let Ok(params) = UrlSearchParams::new_with_str(&search) else {
            return 0;
        };
        match params.get("mode").as_deref() {
            Some("rtt" | "effects") => 1,
            Some("sprite" | "sprites") => 2,
            _ => 0,
        }
    }
    #[cfg(not(target_family = "wasm"))]
    {
        match std::env::var("WEB_RENDER_MODE").as_deref() {
            Ok("rtt" | "effects") => 1,
            Ok("sprite" | "sprites") => 2,
            _ => 0,
        }
    }
}

/// 启动示例应用（桌面与 Web 共用）。
fn run_demo() {
    let app = {
        #[cfg(target_family = "wasm")]
        {
            rgpui_platform::single_threaded_web()
        }
        #[cfg(not(target_family = "wasm"))]
        {
            rgpui_platform::application()
        }
    };

    let launch = move |cx: &mut App| {
        rgpui::theme::init(cx);

        // wasm 下无系统字体，内嵌示例使用的拉丁字体，避免回退到不存在的系统字体。
        #[cfg(target_family = "wasm")]
        {
            let ui_font = Cow::Borrowed(
                include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf")
                    .as_slice(),
            );
            cx.text_system()
                .add_fonts(vec![ui_font])
                .expect("字体加载失败");
            cx.global_mut::<rgpui::Theme>().font_family = "IBM Plex Sans".into();
        }

        let bounds = Bounds::centered(None, size(px(680.0), px(560.0)), cx);
        let _ = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("rgpui-render · Web GPU demos".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| {
                cx.new(|_| WebDemo {
                    mode: Arc::new(AtomicUsize::new(initial_mode())),
                    gpu: Rc::new(RefCell::new(GpuState::default())),
                    effects: Rc::new(RefCell::new(EffectsState::default())),
                    sprites: Rc::new(RefCell::new(SpriteState::default())),
                })
            },
        );
        cx.activate(true);
    };

    // wasm 下 `run_embedded` 立即返回，须持有句柄保活；桌面端 `run` 阻塞至退出。
    #[cfg(target_family = "wasm")]
    APPLICATION.with(|application| {
        *application.borrow_mut() = Some(app.run_embedded(launch));
    });
    #[cfg(not(target_family = "wasm"))]
    app.run(launch);
}

#[cfg(not(target_family = "wasm"))]
fn main() {
    run_demo();
}

/// Web 入口：初始化 panic hook / 日志后启动应用（trunk 经 wasm-bindgen 调用）。
#[cfg(target_family = "wasm")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    rgpui_platform::web_init();
    run_demo();
}
