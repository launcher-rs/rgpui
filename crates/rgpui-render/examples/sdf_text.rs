//! 游戏内 SDF / 伪 MSDF 文本渲染演示：ttf-parser 解析字形轮廓 → 三通道距离场图集 →
//! 按目标字号与颜色重建预乘 RGBA8 字形 → 一次合批经核心 GPU 实例化管线绘制。
//!
//! 交互：↑/↓ 调整主标题基础字号（24..110），←/→ 切换文案，空格暂停/恢复动画，R 重置。
//!
//! 运行：
//!
//! ```text
//! cargo run -p rgpui-render --example sdf_text
//! ```

#![cfg_attr(target_family = "wasm", no_main)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use rgpui::prelude::*;
use rgpui::{
    App, Bounds, Context, Element, ElementId, FocusHandle, GlobalElementId, InspectorElementId,
    KeyDownEvent, LayoutId, Pixels, Render, SharedString, Style, StyleRefinement, Styled,
    TitlebarOptions, Window, WindowBounds, WindowOptions, div, px, rgb, size,
};
use rgpui_render::{Camera2D, ClipRect, SdfAtlas, SdfFont, SdfText, TextAlign, TextSpan};

/// 演示画布宽度。
const CANVAS_WIDTH: u32 = 560;
/// 演示画布高度。
const CANVAS_HEIGHT: u32 = 340;
/// 内置字体（仓库自有，Apache-2.0 / OFL）。
const FONT_REGULAR: &[u8] =
    include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf");
const FONT_SEMIBOLD: &[u8] =
    include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-SemiBold.ttf");

/// 三组游戏内文案（主标题、副标题、说明）。
const PHRASES: &[(&str, &str, &str)] = &[
    (
        "GAME OVER",
        "COMBO x12 / SCORE 04800",
        "ONE DISTANCE FIELD ATLAS · SHARP EDGES AT ANY ZOOM · CACHED SPRITE REBUILD",
    ),
    (
        "LEVEL UP!",
        "HP 100/100 / MP 42/60",
        "TTF OUTLINE -> SUPERSAMPLED COVERAGE -> YCM PSEUDO-MSDF -> MEDIAN RECONSTRUCTION",
    ),
    (
        "VICTORY",
        "TIME 01:23.45 / RANK S",
        "SAME GLYPHS · ARBITRARY SCALE · GPU INSTANCED ATLAS SPRITES · DETERMINISTIC",
    ),
];

/// 示例视图与绘制元素共享的状态。
struct DemoState {
    /// 任意缩放文本渲染器。
    text: SdfText,
    /// 动画起点。
    started: Option<Instant>,
    /// 暂停时冻结的时间（秒）。
    frozen_t: f32,
    /// 主标题基础字号（像素/em）。
    base_size: f32,
    /// 当前文案序号。
    phrase: usize,
    /// 是否暂停动画。
    paused: bool,
    /// 最近一帧实际提交的精灵数。
    drawn: usize,
}

impl DemoState {
    /// 用内置字体和全部文案字符构建 MSDF 图集。
    fn new() -> Self {
        let font = Rc::new(SdfFont::from_bytes(FONT_SEMIBOLD, 0).expect("解析内置 SemiBold 字体"));
        // 同时验证 Regular 字重的轮廓解析（可按需为不同字重各建一份图集）。
        let _regular = SdfFont::from_bytes(FONT_REGULAR, 0).expect("解析内置 Regular 字体");
        let mut chars = String::from("SDF0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ!./-:· ");
        for &(title, sub, desc) in PHRASES {
            chars.push_str(title);
            chars.push_str(sub);
            chars.push_str(desc);
        }
        let atlas = SdfAtlas::new(font, 64, 6, &chars).expect("构建 MSDF 图集");
        Self {
            text: SdfText::new(atlas),
            started: None,
            frozen_t: 0.0,
            base_size: 68.0,
            phrase: 0,
            paused: false,
            drawn: 0,
        }
    }

    /// 当前动画时间（秒）。
    fn time(&mut self) -> f32 {
        if self.paused {
            return self.frozen_t;
        }
        let t = self.started.map_or(0.0, |s| s.elapsed().as_secs_f32());
        self.frozen_t = t;
        t
    }
}

/// 示例主视图。
struct SdfTextDemo {
    focus: FocusHandle,
    state: Rc<RefCell<DemoState>>,
}

impl SdfTextDemo {
    /// 构建本帧的多段文本（背景水印、主标题、副标题与自动换行说明）。
    fn spans(state: &mut DemoState) -> Vec<TextSpan> {
        let t = state.time();
        let (title, sub, desc) = PHRASES[state.phrase];
        let size = state.base_size * (1.0 + 0.22 * (t * 1.3).sin());
        // 主标题在金 / 青 / 洋红之间循环，展示逐帧颜色重建与缓存。
        let phase = t * 0.8;
        let color = [
            (180.0 + 75.0 * phase.sin()).round() as u8,
            (130.0 + 110.0 * (phase + 2.1).sin()).round() as u8,
            (190.0 + 65.0 * (phase + 4.2).sin()).round() as u8,
            255,
        ];
        vec![
            TextSpan::new(
                "SDF",
                0.0,
                14.0,
                132.0 + 14.0 * (t * 0.7).sin(),
                [28, 42, 78, 255],
            )
            .align(TextAlign::Center, Some(CANVAS_WIDTH as f32)),
            TextSpan::new(title, 0.0, 86.0, size, color)
                .align(TextAlign::Center, Some(CANVAS_WIDTH as f32 - 24.0))
                .letter_spacing(0.02),
            TextSpan::new(sub, 0.0, 214.0, 22.0, [110, 232, 255, 255])
                .align(TextAlign::Center, Some(CANVAS_WIDTH as f32 - 24.0)),
            TextSpan::new(desc, 30.0, 266.0, 13.0, [164, 178, 210, 255])
                .align(TextAlign::Left, Some(CANVAS_WIDTH as f32 - 60.0)),
        ]
    }
}

impl Render for SdfTextDemo {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = SharedString::from("rgpui-render · SDF / MSDF 文本");
        let state = self.state.borrow();
        let size = state.base_size;
        let phrase = state.phrase;
        let paused = state.paused;
        let (hits, misses) = state.text.cache_stats();
        let atlas_size = state.text.atlas().size();
        let glyphs = state.text.atlas().glyph_count();
        let drawn = state.drawn;
        drop(state);

        div()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .p_5()
            .bg(rgb(0x070a16))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {
                let key = event.keystroke.key.as_str();
                let mut state = this.state.borrow_mut();
                match key {
                    "up" => state.base_size = (state.base_size + 6.0).min(110.0),
                    "down" => state.base_size = (state.base_size - 6.0).max(24.0),
                    "right" => state.phrase = (state.phrase + 1) % PHRASES.len(),
                    "left" => state.phrase = (state.phrase + PHRASES.len() - 1) % PHRASES.len(),
                    "space" => {
                        state.paused = !state.paused;
                        let _ = state.time();
                    }
                    "r" => {
                        state.base_size = 68.0;
                        state.phrase = 0;
                        state.paused = false;
                        state.started = Some(Instant::now());
                    }
                    _ => {}
                }
                cx.notify();
                cx.stop_propagation();
            }))
            .child(
                div()
                    .text_lg()
                    .text_color(rgb(0xf4f6ff))
                    .child(title),
            )
            .child(
                SdfCanvas {
                    state: Rc::clone(&self.state),
                    style: StyleRefinement::default(),
                }
                .w(px(CANVAS_WIDTH as f32))
                .h(px(CANVAS_HEIGHT as f32))
                .rounded(px(12.0))
                .overflow_hidden(),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0x9aa4bf))
                    .child(format!(
                        "字号 {size:.0}px · 文案 {}/{} · {} · MSDF 图集 {}×{} ({} 字形) · 缓存命中 {hits}/未命中 {misses} · 精灵 {drawn}",
                        phrase + 1,
                        PHRASES.len(),
                        if paused { "已暂停" } else { "播放中" },
                        atlas_size.0,
                        atlas_size.1,
                        glyphs,
                    )),
            )
            .child(
                div().text_xs().text_color(rgb(0x6d7a9c)).child(
                    "↑/↓ 字号 · ←/→ 文案 · 空格 暂停 · R 重置 | 一次 MSDF 图集 → 按字号重建 → paint_atlas_sprites",
                ),
            )
    }
}

/// 自定义绘制元素：在绘制阶段把多段文本合批提交给核心实例化管线。
struct SdfCanvas {
    state: Rc<RefCell<DemoState>>,
    style: StyleRefinement,
}

impl Element for SdfCanvas {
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
    ) {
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
        if state.started.is_none() {
            state.started = Some(Instant::now());
        }
        let spans = SdfTextDemo::spans(&mut state);
        let camera = Camera2D::new(
            [CANVAS_WIDTH as f32 * 0.5, CANVAS_HEIGHT as f32 * 0.5],
            1.0,
            0.0,
        );
        let clip = ClipRect {
            x: 0,
            y: 0,
            width: CANVAS_WIDTH,
            height: CANVAS_HEIGHT,
        };
        let drawn = state
            .text
            .paint_spans(window, bounds, &spans, camera, Some(clip))
            .unwrap_or(0);
        state.drawn = drawn;
        window.request_animation_frame();
    }
}

impl IntoElement for SdfCanvas {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Styled for SdfCanvas {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

/// 启动示例应用。
fn main() {
    rgpui_platform::application().run(|cx: &mut App| {
        rgpui::theme::init(cx);
        let bounds = Bounds::centered(None, size(px(620.0), px(540.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("rgpui-render · SDF / MSDF 游戏文本".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| {
                cx.new(|cx| SdfTextDemo {
                    focus: cx.focus_handle(),
                    state: Rc::new(RefCell::new(DemoState::new())),
                })
            },
        )
        .unwrap();
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_fonts_parse_and_atlas_covers_phrases() {
        let regular = SdfFont::from_bytes(FONT_REGULAR, 0).expect("Regular 字体");
        let bold = SdfFont::from_bytes(FONT_SEMIBOLD, 0).expect("SemiBold 字体");
        assert!(regular.metrics().units_per_em >= 1000);
        assert!(bold.outline('G').is_some());
        let state = DemoState::new();
        assert!(state.text.atlas().glyph_count() >= 30);
        for &(title, _, _) in PHRASES {
            for ch in title.chars() {
                if ch != ' ' {
                    assert!(state.text.atlas().glyph(ch).is_some(), "缺少字形 {ch}");
                }
            }
        }
    }

    #[test]
    fn spans_render_deterministically_and_reuse_cache() {
        let mut a = DemoState::new();
        let mut b = DemoState::new();
        a.frozen_t = 1.25;
        b.frozen_t = 1.25;
        let spans = SdfTextDemo::spans(&mut a);
        let frame_a = a
            .text
            .render_rgba_spans(CANVAS_WIDTH, CANVAS_HEIGHT, &spans, [0; 4])
            .expect("CPU 渲染");
        let spans_b = SdfTextDemo::spans(&mut b);
        let frame_b = b
            .text
            .render_rgba_spans(CANVAS_WIDTH, CANVAS_HEIGHT, &spans_b, [0; 4])
            .expect("CPU 渲染");
        assert_eq!(frame_a, frame_b, "相同时间与文案逐字节可复现");
        assert!(
            frame_a.chunks_exact(4).any(|p| p[3] > 200),
            "应绘制出可见字形"
        );

        // 连续帧内字号变化缓慢时缓存命中率应提升。
        let before = a.text.cache_stats().0;
        for _ in 0..2 {
            let spans = SdfTextDemo::spans(&mut a);
            let _ = a
                .text
                .render_rgba_spans(CANVAS_WIDTH, CANVAS_HEIGHT, &spans, [0; 4]);
        }
        assert!(a.text.cache_stats().0 > before);
    }
}
