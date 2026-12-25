//! Lottie 帧绘制与播放器元素。
//!
//! [`LottieFrame::paint`] 直接把求值结果映射到核心 `Window::paint_path` /
//! `Window::paint_image` 与 `Background` 画刷；[`LottieFrame::paint_with_app`]
//! 额外用核心文本系统排版绘制文本层；[`LottieFrame::to_svg_paths`] 输出
//! [`SvgPath`] 元素列表，便于叠加发光等既有 SVG 特效。开启 `lottie-raster`
//! feature 后，带遮罩的图层经 `tiny-skia` 光栅合成。[`LottiePlayer`] 提供无系统
//! 时钟的确定性播放状态，[`LottieView`] 把它接入 rgpui 元素树并遵循核心动画帧调度。

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

// wasm 不支持 std 的 Instant::now()；web-time 在桌面透传 std、在浏览器走 performance.now。
use web_time::Instant;

use rgpui::{
    App, Bounds, Corners, FillOptions, Font, IntoElement, ParentElement as _, PathBuilder,
    PathStyle, Pixels, Point, Refineable, RenderImage, RenderOnce, SharedString, StrokeOptions,
    StyleRefinement, Styled, TextAlign, TextRun, Window, canvas, div, font, point, px,
};

use crate::svg::SvgPath;

use super::eval::{LottieFrame, LottieImageDraw, LottieShape, LottieTextDraw};
use super::model::LottieComposition;

/// 图片资源解析回调：按图片绘制项返回已解码的 `RenderImage`。
pub type LottieImageResolver<'a> = dyn Fn(&LottieImageDraw) -> Option<Arc<RenderImage>> + 'a;

/// 合成视口到像素坐标的等比映射。
pub(super) struct ViewMap {
    /// 元素左上角 X（像素）。
    left: f32,
    /// 元素左上角 Y（像素）。
    top: f32,
    /// 等比缩放系数。
    pub(super) scale: f32,
    /// 水平居中留白。
    pub(super) offset_x: f32,
    /// 垂直居中留白。
    pub(super) offset_y: f32,
    /// 合成视口 `[x, y, width, height]`。
    pub(super) view_box: [f32; 4],
}

impl ViewMap {
    /// 根据元素 bounds 与合成视口构造映射。
    pub(super) fn new(bounds: Bounds<Pixels>, view_box: [f32; 4]) -> Self {
        let scale = (bounds.size.width.as_f32() / view_box[2].max(1e-3))
            .min(bounds.size.height.as_f32() / view_box[3].max(1e-3));
        Self {
            left: bounds.left().as_f32(),
            top: bounds.top().as_f32(),
            offset_x: (bounds.size.width.as_f32() - view_box[2] * scale) * 0.5,
            offset_y: (bounds.size.height.as_f32() - view_box[3] * scale) * 0.5,
            scale,
            view_box,
        }
    }

    /// 合成坐标映射到相对元素左上角的像素坐标。
    pub(super) fn map_pixels(&self, coord: [f32; 2]) -> [f32; 2] {
        [
            self.offset_x + (coord[0] - self.view_box[0]) * self.scale,
            self.offset_y + (coord[1] - self.view_box[1]) * self.scale,
        ]
    }

    /// 合成坐标映射到窗口 `Point<Pixels>`。
    fn map(&self, coord: [f32; 2]) -> Point<Pixels> {
        let mapped = self.map_pixels(coord);
        point(px(self.left + mapped[0]), px(self.top + mapped[1]))
    }
}

impl LottieFrame {
    /// 绘制本帧形状与图片（不含文本与遮罩）到 `bounds`。
    ///
    /// 渐变超过 4 个停止点时自动拆成多段 GPU 绘制。
    /// 需要文本层与遮罩合成时请调用 [`Self::paint_with_app`]。
    pub fn paint(&self, window: &mut Window, bounds: Bounds<Pixels>) {
        let map = ViewMap::new(bounds, self.view_box);
        #[cfg(feature = "lottie-raster")]
        if self.needs_compositing()
            && super::raster::paint_composited_frame(self, window, bounds, &map, &|_| None)
        {
            return;
        }
        for layer in &self.layers {
            paint_shapes(&layer.shapes, window, &map);
            paint_images(&layer.images, window, &map, &|_| None);
        }
    }

    /// 绘制全部内容：形状、图片、文本与（启用 `lottie-raster` 时的）遮罩。
    pub fn paint_with_app(&self, window: &mut Window, cx: &mut App, bounds: Bounds<Pixels>) {
        self.paint_with_images(window, cx, bounds, &|_| None);
    }

    /// 绘制全部内容，并用 `resolver` 解析图片层的 [`RenderImage`]。
    pub fn paint_with_images(
        &self,
        window: &mut Window,
        cx: &mut App,
        bounds: Bounds<Pixels>,
        resolver: &LottieImageResolver<'_>,
    ) {
        let map = ViewMap::new(bounds, self.view_box);
        #[cfg(feature = "lottie-raster")]
        if self.needs_compositing()
            && super::raster::paint_composited_frame(self, window, bounds, &map, resolver)
        {
            // 文本层沿用核心排版系统绘制（不参与遮罩/效果/混合）。
            for layer in &self.layers {
                paint_texts(&layer.texts, window, cx, &map);
            }
            return;
        }
        for layer in &self.layers {
            paint_shapes(&layer.shapes, window, &map);
            paint_images(&layer.images, window, &map, resolver);
            paint_texts(&layer.texts, window, cx, &map);
        }
    }

    /// 是否需要走离屏光栅合成（遮罩、图层效果或非正常混合模式）。
    #[cfg(feature = "lottie-raster")]
    fn needs_compositing(&self) -> bool {
        self.layers.iter().any(|layer| {
            !layer.masks.is_empty()
                || !layer.effects.is_empty()
                || layer.blend_mode != super::model::LottieBlendMode::Normal
        })
    }

    /// 把本帧形状转换为 [`SvgPath`] 元素列表（复用既有 SVG 画刷与发光能力）。
    ///
    /// 与 [`Self::paint`] 相比，`SvgPath` 不携带自定义 line cap / join / miter；
    /// 需要完整描边参数时直接调用 `paint`。
    pub fn to_svg_paths(&self) -> Vec<SvgPath> {
        let mut paths = Vec::with_capacity(self.shapes.len());
        for shape in &self.shapes {
            let mut element = SvgPath::new(shape.svg_path.clone())
                .view_box(
                    self.view_box[0],
                    self.view_box[1],
                    self.view_box[2],
                    self.view_box[3],
                )
                .no_fill();
            if let Some((paint, _)) = &shape.fill {
                element = element.fill(paint.clone());
            }
            if let Some((paint, stroke)) = &shape.stroke {
                element = element.stroke(paint.clone()).stroke_width(stroke.width);
            }
            paths.push(element);
        }
        paths
    }

    /// 合成视口到元素像素的等比缩放系数。
    pub fn view_scale(&self, bounds: Bounds<Pixels>) -> f32 {
        ViewMap::new(bounds, self.view_box).scale
    }
}

/// 绘制图层内所有形状（填充与描边）。
fn paint_shapes(shapes: &[LottieShape], window: &mut Window, map: &ViewMap) {
    for shape in shapes {
        if let Some((paint, rule)) = &shape.fill {
            let style = PathStyle::Fill(FillOptions { fill_rule: *rule });
            if let Some(path) = build_core_path(&shape.path, map, style) {
                for background in paint.backgrounds() {
                    window.paint_path(path.clone(), background);
                }
            }
        }
        if let Some((paint, stroke)) = &shape.stroke {
            let style = PathStyle::Stroke(StrokeOptions {
                line_width: stroke.width * map.scale,
                line_cap: stroke.line_cap,
                line_join: stroke.line_join,
                miter_limit: stroke.miter_limit,
            });
            if let Some(path) = build_core_path(&shape.path, map, style) {
                for background in paint.backgrounds() {
                    window.paint_path(path.clone(), background);
                }
            }
        }
    }
}

/// 绘制图片层（按四边形外接矩形贴回，旋转图片退化为轴对齐包围盒）。
fn paint_images(
    images: &[LottieImageDraw],
    window: &mut Window,
    map: &ViewMap,
    resolver: &LottieImageResolver<'_>,
) {
    for image in images {
        let Some(data) = resolver(image) else {
            continue;
        };
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for corner in &image.corners {
            let p = map.map(*corner);
            min_x = min_x.min(p.x.as_f32());
            min_y = min_y.min(p.y.as_f32());
            max_x = max_x.max(p.x.as_f32());
            max_y = max_y.max(p.y.as_f32());
        }
        if !min_x.is_finite() || max_x <= min_x || max_y <= min_y {
            continue;
        }
        let bounds = Bounds::new(
            point(px(min_x), px(min_y)),
            rgpui::size(px(max_x - min_x), px(max_y - min_y)),
        );
        let _ = window.paint_image(bounds, Corners::all(px(0.0)), data, 0, false);
    }
}

/// 用核心文本系统排版并绘制文本层。
pub(super) fn paint_texts(
    texts: &[LottieTextDraw],
    window: &mut Window,
    cx: &mut App,
    map: &ViewMap,
) {
    for item in texts {
        let color = item.fill.or_else(|| item.stroke.map(|(color, _)| color));
        let Some(color) = color else {
            continue;
        };
        let font: Font = if item.font_name.is_empty() {
            Font::default()
        } else {
            font(item.font_name.as_str())
        };
        let font_size = px(item.font_size * map.scale);
        let line_height = px(item.line_height * map.scale);
        let align = match item.justification {
            1 => TextAlign::Right,
            2 => TextAlign::Center,
            _ => TextAlign::Left,
        };
        let origin = map.map(item.origin);
        let mut y = origin.y;
        for line in item.text.split('\n') {
            if line.is_empty() {
                y += line_height;
                continue;
            }
            let run = TextRun {
                len: line.len(),
                font: font.clone(),
                font_size: Some(font_size),
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shaped = window.text_system().shape_line(
                SharedString::from(line.to_owned()),
                font_size,
                &[run],
                None,
            );
            let _ = shaped.paint(point(origin.x, y), line_height, align, None, window, cx);
            y += line_height;
        }
    }
}

/// 把 Lottie 贝塞尔路径构建为核心 `Path`。
fn build_core_path(
    geometry: &super::geom::LottieBezierPath,
    map: &ViewMap,
    style: PathStyle,
) -> Option<rgpui::Path> {
    let mut builder = PathBuilder::default().with_style(style);
    for subpath in &geometry.subpaths {
        let Some(first) = subpath.segments.first() else {
            continue;
        };
        builder.move_to(map.map(first.p0));
        for segment in &subpath.segments {
            builder.cubic_bezier_to(
                map.map(segment.p3),
                map.map(segment.c1),
                map.map(segment.c2),
            );
        }
        if subpath.closed {
            builder.close();
        }
    }
    builder.build().ok()
}

/// 确定性 Lottie 播放状态：不读取系统时钟，`advance` 由调用方传入真实 `dt`。
#[derive(Clone, Debug)]
pub struct LottiePlayer {
    /// 解析后的合成。
    composition: Arc<LottieComposition>,
    /// 当前帧号（合成时间轴）。
    frame: f32,
    /// 是否正在播放。
    playing: bool,
    /// 是否循环播放。
    looping: bool,
    /// 播放倍速（钳制到 0.1..=4.0）。
    speed: f32,
    /// 上次实时推进时间戳（仅 [`Self::advance_realtime`] 使用；跨帧保存在播放器上，
    /// 避免视图每帧重建元素时把计时器重置为 `None` 导致动画停在首帧）。
    last_wall: Option<Instant>,
}

impl LottiePlayer {
    /// 从合成创建播放器，初始停在入场帧并处于播放状态。
    pub fn new(composition: impl Into<Arc<LottieComposition>>) -> Self {
        let composition = composition.into();
        let frame = composition.in_point;
        Self {
            composition,
            frame,
            playing: true,
            looping: true,
            speed: 1.0,
            last_wall: None,
        }
    }

    /// 关联的合成。
    pub fn composition(&self) -> &Arc<LottieComposition> {
        &self.composition
    }

    /// 当前帧号。
    pub fn frame(&self) -> f32 {
        self.frame
    }

    /// 当前播放进度 `0..=1`。
    pub fn progress(&self) -> f32 {
        let span = self.composition.duration_frames().max(1e-3);
        ((self.frame - self.composition.in_point) / span).clamp(0.0, 1.0)
    }

    /// 是否正在播放。
    pub fn is_playing(&self) -> bool {
        self.playing
    }

    /// 是否循环播放。
    pub fn is_looping(&self) -> bool {
        self.looping
    }

    /// 播放倍速。
    pub fn speed(&self) -> f32 {
        self.speed
    }

    /// 是否停在结束帧（非循环播放结束）。
    pub fn is_finished(&self) -> bool {
        !self.looping && self.frame >= self.composition.out_point - 1e-4
    }

    /// 跳转到指定帧号（钳制到 `[in_point, out_point)`）。
    pub fn seek(&mut self, frame: f32) {
        let span = self.composition.duration_frames();
        self.frame =
            (frame - self.composition.in_point).clamp(0.0, span - 1e-4) + self.composition.in_point;
    }

    /// 跳转到进度 `0..=1`。
    pub fn seek_progress(&mut self, progress: f32) {
        self.seek(
            self.composition.in_point
                + progress.clamp(0.0, 1.0) * self.composition.duration_frames(),
        );
    }

    /// 按真实秒数推进播放帧；暂停或未循环到终点时保持静止。
    pub fn advance(&mut self, dt_secs: f32) {
        if !self.playing || !dt_secs.is_finite() || dt_secs <= 0.0 {
            return;
        }
        let delta = dt_secs * self.composition.frame_rate * self.speed;
        let span = self.composition.duration_frames();
        let next = self.frame - self.composition.in_point + delta;
        if self.looping {
            self.frame = self.composition.in_point + next.rem_euclid(span);
        } else if next >= span {
            self.frame = self.composition.out_point;
            self.playing = false;
        } else {
            self.frame = self.composition.in_point + next;
        }
    }

    /// 开始播放。
    pub fn play(&mut self) {
        if self.is_finished() {
            self.seek(self.composition.in_point);
        }
        self.playing = true;
    }

    /// 暂停播放。
    pub fn pause(&mut self) {
        self.playing = false;
    }

    /// 切换播放/暂停。
    pub fn toggle(&mut self) {
        if self.playing {
            self.pause();
        } else {
            self.play();
        }
    }

    /// 设置循环播放。
    pub fn set_looping(&mut self, looping: bool) {
        self.looping = looping;
    }

    /// 设置播放倍速（钳制到 `0.1..=4.0`）。
    pub fn set_speed(&mut self, speed: f32) {
        self.speed = speed.clamp(0.1, 4.0);
    }

    /// 按真实时钟自动推进播放：`LottieView` 每帧绘制时调用。
    ///
    /// 计时器存储在播放器自身而非元素闭包里，因此即使上层视图每帧重建
    /// `LottieView`（`RenderOnce::render` 重新执行）也能连续累计帧差；单次
    /// 帧差上限 0.1s，避免故事切换/标签页挂起后恢复时瞬间跳到片尾。
    pub fn advance_realtime(&mut self) {
        let now = Instant::now();
        let dt = self
            .last_wall
            .map(|previous| (now - previous).as_secs_f32())
            .unwrap_or(0.0)
            .clamp(0.0, 0.1);
        self.last_wall = Some(now);
        self.advance(dt);
    }

    /// 求值当前帧。
    pub fn evaluate(&self) -> LottieFrame {
        self.composition.evaluate(self.frame)
    }
}

/// 可复用的 Lottie 动画元素：借核心动画帧调度推进共享 [`LottiePlayer`]。
///
/// 与外部控件共享同一个 `Rc<RefCell<LottiePlayer>>`，即可在播放中暂停、倍速、
/// 逐帧步进或拖动进度条；元素只负责按帧绘制，不强制接管播放状态。
pub struct LottieView {
    /// 共享播放状态。
    player: Rc<RefCell<LottiePlayer>>,
    /// 可选的图片资源解析器（用于图片层）。
    images: Option<Rc<dyn Fn(&LottieImageDraw) -> Option<Arc<RenderImage>>>>,
    /// 用户样式。
    style: StyleRefinement,
}

impl LottieView {
    /// 用共享播放器创建动画元素。
    pub fn new(player: Rc<RefCell<LottiePlayer>>) -> Self {
        Self {
            player,
            images: None,
            style: StyleRefinement::default(),
        }
    }

    /// 绑定图片层资源解析器（如 `super::raster::decode_lottie_image`）。
    pub fn with_images(
        mut self,
        resolver: impl Fn(&LottieImageDraw) -> Option<Arc<RenderImage>> + 'static,
    ) -> Self {
        self.images = Some(Rc::new(resolver));
        self
    }
}

impl Styled for LottieView {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl IntoElement for LottieView {
    type Element = rgpui::ViewElement<Self>;

    fn into_element(self) -> Self::Element {
        rgpui::ViewElement::new(self)
    }
}

impl RenderOnce for LottieView {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let player = self.player;
        let images = self.images;
        let style = self.style;

        let canvas = canvas(
            move |_bounds, _window, _cx| player,
            move |bounds, player, window, cx| {
                window.request_animation_frame();
                player.borrow_mut().advance_realtime();
                let frame = player.borrow().evaluate();
                if let Some(resolver) = &images {
                    frame.paint_with_images(window, cx, bounds, &**resolver);
                } else {
                    frame.paint_with_app(window, cx, bounds);
                }
            },
        )
        .size_full();

        let mut root = div().size_full().child(canvas);
        root.style().refine(&style);
        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lottie::model::LottieComposition;

    fn sample_composition() -> LottieComposition {
        LottieComposition::from_json(
            r#"{"fr":30,"ip":0,"op":30,"w":100,"h":100,"layers":[
                {"ind":1,"ty":4,"nm":"Dot","ip":0,"op":30,
                 "ks":{"p":{"a":1,"k":[{"t":0,"s":[0,0]},{"t":30,"s":[100,0]}]}},
                 "shapes":[{"ty":"gr","it":[
                     {"ty":"el","p":{"a":0,"k":[0,0]},"s":{"a":0,"k":[20,20]}},
                     {"ty":"fl","c":{"a":0,"k":[1,0,0,1]},"o":{"a":0,"k":100}},
                     {"ty":"tr","p":{"a":0,"k":[0,0]},"a":{"a":0,"k":[0,0]},"s":{"a":0,"k":[100,100]},"r":{"a":0,"k":0},"o":{"a":0,"k":100}}
                 ]}]}
            ]}"#,
        )
        .unwrap()
    }

    /// 播放器按帧率与倍速推进，循环时回绕，非循环停在终点。
    #[test]
    fn player_advances_loops_and_stops() {
        let mut player = LottiePlayer::new(sample_composition());
        player.advance(0.5); // 15 帧
        assert!((player.frame() - 15.0).abs() < 1e-4);
        assert!((player.progress() - 0.5).abs() < 1e-4);
        player.advance(1.0); // 30 帧 → 回绕到 15
        assert!((player.frame() - 15.0).abs() < 1e-4);

        player.set_looping(false);
        player.seek(20.0);
        player.set_speed(2.0);
        player.advance(0.2); // 12 帧 → 停在 30
        assert!(player.is_finished());
        assert_eq!(player.frame(), 30.0);
        player.play();
        assert_eq!(player.frame(), 0.0);
        assert!(player.is_playing());
    }

    /// 暂停时 advance 不改变帧号；seek 钳制到合法区间。
    #[test]
    fn pause_freezes_and_seek_clamps() {
        let mut player = LottiePlayer::new(sample_composition());
        player.pause();
        player.advance(5.0);
        assert_eq!(player.frame(), 0.0);
        player.seek(-10.0);
        assert_eq!(player.frame(), 0.0);
        player.seek_progress(2.0);
        assert!((player.frame() - 29.9999).abs() < 1e-3);
    }

    /// 帧求值可输出 `SvgPath` 元素列表，供复用 SVG 发光等能力。
    #[test]
    fn frame_converts_to_svg_paths() {
        let frame = sample_composition().evaluate(0.0);
        let paths = frame.to_svg_paths();
        assert_eq!(paths.len(), 1);
        assert!(!frame.shapes[0].svg_path.is_empty());
    }
}
