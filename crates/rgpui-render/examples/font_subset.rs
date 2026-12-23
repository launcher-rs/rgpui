//! TrueType 字体子集化演示：按当前文案实时裁剪 TTF → 用子集字体构建 SDF 图集 →
//! 按字号重建预乘 RGBA8 字形 → 一次合批经核心 GPU 实例化管线绘制。
//!
//! 交互：←/→ 切换文案（同时重新子集化字体），↑/↓ 调整字号，空格暂停/恢复，R 重置。
//!
//! 运行：
//!
//! ```text
//! cargo run -p rgpui-render --example font_subset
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
use rgpui_render::{
    Camera2D, ClipRect, FontSubsetOptions, SdfAtlas, SdfFont, SdfText, SubsetReport, TextAlign,
    TextSpan, subset_font,
};

/// 演示画布宽度。
const CANVAS_WIDTH: u32 = 560;
/// 演示画布高度。
const CANVAS_HEIGHT: u32 = 340;
/// 内置字体（仓库自有，Apache-2.0 / OFL）。
const FONT_REGULAR: &[u8] =
    include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf");

/// 三组游戏内文案（主标题、副标题、说明）。
const PHRASES: &[(&str, &str, &str)] = &[
    (
        "GAME OVER",
        "COMBO x12 / SCORE 04800",
        "ONLY GLYPHS USED BY THIS SCREEN ARE PACKED INTO THE SUBSET FONT",
    ),
    (
        "LEVEL UP!",
        "HP 100/100 / MP 42/60",
        "COMPOSITE GLYPHS, CMAP AND HMTX ARE REBUILT DETERMINISTICALLY",
    ),
    (
        "VICTORY",
        "TIME 01:23.45 / RANK S",
        "SMALLER TTF FEEDBACK INTO THE SDF / MSDF ATLAS PIPELINE",
    ),
];

/// 按文案子集化后的字体与图集状态。
struct SubsetBundle {
    /// 子集字体字节。
    bytes: Vec<u8>,
    /// 子集统计。
    report: SubsetReport,
    /// 任意缩放文本渲染器。
    text: SdfText,
}

impl SubsetBundle {
    /// 按给定文案生成最小 TTF 并立即构建 MSDF 图集。
    fn for_phrase(phrase: usize) -> Self {
        let (title, sub, desc) = PHRASES[phrase];
        let mut chars = String::new();
        for part in [title, sub, desc] {
            chars.push_str(part);
        }
        // 标题同时作为水印使用，全部字符已包含在文案集合内。
        let (bytes, report) =
            subset_font(FONT_REGULAR, chars.chars(), FontSubsetOptions::default())
                .expect("子集化内置字体");
        let font = Rc::new(SdfFont::from_bytes(&bytes, 0).expect("解析子集字体"));
        let atlas = SdfAtlas::new(font, 64, 6, &chars).expect("构建子集 MSDF 图集");
        Self {
            bytes,
            report,
            text: SdfText::new(atlas),
        }
    }
}

/// 示例视图与绘制元素共享的状态。
struct DemoState {
    /// 当前文案对应的子集字体与图集。
    bundle: SubsetBundle,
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
    /// 初始化第一组文案的子集状态。
    fn new() -> Self {
        Self {
            bundle: SubsetBundle::for_phrase(0),
            started: None,
            frozen_t: 0.0,
            base_size: 68.0,
            phrase: 0,
            paused: false,
            drawn: 0,
        }
    }

    /// 切换文案并重新子集化。
    fn select_phrase(&mut self, phrase: usize) {
        self.phrase = phrase;
        self.bundle = SubsetBundle::for_phrase(phrase);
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

    /// 构建本帧的多段文本。
    fn spans(&mut self) -> Vec<TextSpan> {
        let t = self.time();
        let (title, sub, desc) = PHRASES[self.phrase];
        let size = self.base_size * (1.0 + 0.18 * (t * 1.3).sin());
        let phase = t * 0.8;
        let color = [
            (180.0 + 75.0 * phase.sin()).round() as u8,
            (130.0 + 110.0 * (phase + 2.1).sin()).round() as u8,
            (190.0 + 65.0 * (phase + 4.2).sin()).round() as u8,
            255,
        ];
        vec![
            TextSpan::new(
                "SUBSET",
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

/// 示例主视图。
struct FontSubsetDemo {
    focus: FocusHandle,
    state: Rc<RefCell<DemoState>>,
}

impl Render for FontSubsetDemo {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = SharedString::from("rgpui-render · TrueType 字体子集");
        let state = self.state.borrow();
        let size = state.base_size;
        let phrase = state.phrase;
        let paused = state.paused;
        let report = state.bundle.report;
        let atlas_size = state.bundle.text.atlas().size();
        let glyphs = state.bundle.text.atlas().glyph_count();
        let subset_len = state.bundle.bytes.len();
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
                    "right" => {
                        let next = (state.phrase + 1) % PHRASES.len();
                        state.select_phrase(next);
                    }
                    "left" => {
                        let next = (state.phrase + PHRASES.len() - 1) % PHRASES.len();
                        state.select_phrase(next);
                    }
                    "space" => {
                        state.paused = !state.paused;
                        let _ = state.time();
                    }
                    "r" => {
                        state.base_size = 68.0;
                        state.paused = false;
                        state.started = Some(Instant::now());
                        state.select_phrase(0);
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
                SubsetCanvas {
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
                        "字号 {size:.0}px · 文案 {}/{} · {} · TTF {} → {} B（节省 {:.1}%）· 字形 {}/{} · MSDF {}×{} ({} 字形) · 精灵 {drawn}",
                        phrase + 1,
                        PHRASES.len(),
                        if paused { "已暂停" } else { "播放中" },
                        report.original_bytes,
                        subset_len,
                        report.saved_ratio() * 100.0,
                        report.glyph_count,
                        report.original_glyph_count,
                        atlas_size.0,
                        atlas_size.1,
                        glyphs,
                    )),
            )
            .child(
                div().text_xs().text_color(rgb(0x6d7a9c)).child(
                    "↑/↓ 字号 · ←/→ 切换文案并重新子集化 · 空格 暂停 · R 重置 | glyf/loca/hmtx/cmap 重写 → SDF 图集",
                ),
            )
    }
}

/// 自定义绘制元素：在绘制阶段把多段文本合批提交给核心实例化管线。
struct SubsetCanvas {
    state: Rc<RefCell<DemoState>>,
    style: StyleRefinement,
}

impl Element for SubsetCanvas {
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
        let spans = state.spans();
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
            .bundle
            .text
            .paint_spans(window, bounds, &spans, camera, Some(clip))
            .unwrap_or(0);
        state.drawn = drawn;
        window.request_animation_frame();
    }
}

impl IntoElement for SubsetCanvas {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Styled for SubsetCanvas {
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
                    title: Some("rgpui-render · 字体子集与 SDF 文本".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| {
                cx.new(|cx| FontSubsetDemo {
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
    fn every_phrase_subsets_into_renderable_sdf_atlas() {
        let original = SdfFont::from_bytes(FONT_REGULAR, 0).unwrap();
        for phrase in 0..PHRASES.len() {
            let bundle = SubsetBundle::for_phrase(phrase);
            assert!(bundle.report.saved_ratio() > 0.5);
            assert!(bundle.bytes.len() < FONT_REGULAR.len());
            let reduced = SdfFont::from_bytes(&bundle.bytes, 0).unwrap();
            assert_eq!(original.metrics(), reduced.metrics());
            let (title, sub, desc) = PHRASES[phrase];
            for ch in title.chars().chain(sub.chars()).chain(desc.chars()) {
                if ch == ' ' {
                    continue;
                }
                assert!(bundle.text.atlas().glyph(ch).is_some(), "子集图集缺少 {ch}");
                assert_eq!(
                    original.outline(ch).unwrap().commands,
                    reduced.outline(ch).unwrap().commands
                );
            }
        }
    }

    #[test]
    fn subset_bundle_is_deterministic() {
        let a = SubsetBundle::for_phrase(1);
        let b = SubsetBundle::for_phrase(1);
        assert_eq!(a.bytes, b.bytes);
        assert_eq!(a.report, b.report);
        let mut state = DemoState::new();
        state.frozen_t = 0.75;
        let spans = state.spans();
        let frame_a = state
            .bundle
            .text
            .render_rgba_spans(CANVAS_WIDTH, CANVAS_HEIGHT, &spans, [0; 4])
            .expect("CPU 渲染");
        let mut other = DemoState::new();
        other.frozen_t = 0.75;
        let spans_b = other.spans();
        let frame_b = other
            .bundle
            .text
            .render_rgba_spans(CANVAS_WIDTH, CANVAS_HEIGHT, &spans_b, [0; 4])
            .expect("CPU 渲染");
        assert_eq!(frame_a, frame_b);
        assert!(frame_a.chunks_exact(4).any(|p| p[3] > 200));
    }
}
