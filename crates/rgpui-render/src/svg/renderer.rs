//! 矢量 SVG 路径元素的独立实现。
//!
//! 只依赖 `rgpui` 公开的绘制图元（`canvas`、`PathBuilder`、`Window::paint_path`、
//! `Background` 渐变与主题色），不向核心添加任何组件或 API。

use rgpui::prelude::ActiveTheme as _;
use rgpui::{
    App, Bounds, FillOptions, Hsla, IntoElement, LineCap, LineJoin, ParentElement, Path,
    PathBuilder, PathStyle, Pixels, Refineable, RenderOnce, SharedString, StrokeOptions,
    StyleRefinement, Styled, Window, canvas, div, point, px, size,
};

use super::paint::SvgPaint;

/// 轮廓发光的渲染状态。
///
/// 发光由多层圆角描边由外向内叠加近似高斯衰减，保持矢量清晰度且跨渲染后端可用；
/// 不需要时（`None`）不会产生额外路径绘制。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SvgGlow {
    /// 发光颜色。
    pub color: Hsla,
    /// 发光从轮廓向外扩散的半径（像素）。
    pub radius: Pixels,
    /// 发光强度倍率，0.0 为不发光，1.0 为默认亮度（会被钳制到 0.0..=1.0）。
    pub intensity: f32,
}

impl SvgGlow {
    /// 创建默认强度的发光。
    pub fn new(color: impl Into<Hsla>, radius: Pixels) -> Self {
        Self {
            color: color.into(),
            radius,
            intensity: 1.0,
        }
    }

    /// 设置发光强度倍率（钳制到 0.0..=1.0）。
    pub fn with_intensity(mut self, intensity: f32) -> Self {
        self.intensity = intensity.clamp(0.0, 1.0);
        self
    }
}

/// 发光分层数量：层数越多衰减越平滑，但每帧描边展开也越贵。
const GLOW_LAYER_COUNT: usize = 8;
/// 每层叠加的透明度系数（逐层累积后边缘处接近 0.6）。
const GLOW_LAYER_ALPHA: f32 = 0.10;

/// 生成发光描边层：从最宽（扩散半径）到最窄，返回 `(描边宽度, 该层透明度)`。
///
/// 与绘制顺序一致：先画最宽的一层（最淡），后画窄层叠加出由外向内的亮度渐变。
fn glow_layer_specs(radius: Pixels, intensity: f32) -> impl Iterator<Item = (Pixels, f32)> {
    let radius = radius.as_f32().max(0.0);
    let intensity = intensity.clamp(0.0, 1.0);
    (0..GLOW_LAYER_COUNT).rev().filter_map(move |index| {
        let scale = (index + 1) as f32 / GLOW_LAYER_COUNT as f32;
        // 描边的一半在轮廓外侧，向外扩散 `radius` 需要两倍线宽。
        let width = radius * 2.0 * scale;
        (width > 0.5 && intensity > 0.0).then_some((px(width), GLOW_LAYER_ALPHA * intensity))
    })
}

/// SVG 路径命令。
#[derive(Clone, Copy, Debug)]
enum SvgCommand {
    /// M 移动到。
    MoveTo(f32, f32),
    /// L 直线。
    LineTo(f32, f32),
    /// C 三次贝塞尔曲线。
    CurveTo(f32, f32, f32, f32, f32, f32),
    /// Q 二次贝塞尔曲线。
    QuadTo(f32, f32, f32, f32),
    /// Z 闭合路径。
    Close,
}

/// 解析 SVG path 数据为命令序列。
fn parse_svg_path(data: &str) -> Vec<SvgCommand> {
    let mut commands = Vec::new();
    let mut chars = data.chars().peekable();
    let mut current_cmd = ' ';

    /// 跳过空白字符与逗号。
    fn skip_ws_and_commas(chars: &mut std::iter::Peekable<std::str::Chars>) {
        while let Some(&c) = chars.peek() {
            if c.is_whitespace() || c == ',' {
                chars.next();
            } else {
                break;
            }
        }
    }

    /// 解析一个浮点数。
    fn parse_number(chars: &mut std::iter::Peekable<std::str::Chars>) -> Option<f32> {
        skip_ws_and_commas(chars);
        let mut s = String::new();
        if let Some(&c) = chars.peek() {
            if c == '-' || c == '+' {
                s.push(c);
                chars.next();
            }
        }
        let mut has_dot = false;
        while let Some(&c) = chars.peek() {
            if c.is_ascii_digit() {
                s.push(c);
                chars.next();
            } else if c == '.' && !has_dot {
                has_dot = true;
                s.push(c);
                chars.next();
            } else {
                break;
            }
        }
        if s.is_empty() || s == "-" || s == "+" {
            None
        } else {
            s.parse().ok()
        }
    }

    while chars.peek().is_some() {
        skip_ws_and_commas(&mut chars);
        if let Some(&c) = chars.peek() {
            if c.is_ascii_alphabetic() {
                current_cmd = c;
                chars.next();
            }
        }

        match current_cmd {
            'M' => {
                if let (Some(x), Some(y)) = (parse_number(&mut chars), parse_number(&mut chars)) {
                    commands.push(SvgCommand::MoveTo(x, y));
                    current_cmd = 'L';
                } else {
                    break;
                }
            }
            'L' => {
                if let (Some(x), Some(y)) = (parse_number(&mut chars), parse_number(&mut chars)) {
                    commands.push(SvgCommand::LineTo(x, y));
                } else {
                    break;
                }
            }
            'H' => {
                if let Some(x) = parse_number(&mut chars) {
                    commands.push(SvgCommand::LineTo(x, f32::NAN));
                } else {
                    break;
                }
            }
            'V' => {
                if let Some(y) = parse_number(&mut chars) {
                    commands.push(SvgCommand::LineTo(f32::NAN, y));
                } else {
                    break;
                }
            }
            'C' => {
                if let (Some(x1), Some(y1), Some(x2), Some(y2), Some(x), Some(y)) = (
                    parse_number(&mut chars),
                    parse_number(&mut chars),
                    parse_number(&mut chars),
                    parse_number(&mut chars),
                    parse_number(&mut chars),
                    parse_number(&mut chars),
                ) {
                    commands.push(SvgCommand::CurveTo(x1, y1, x2, y2, x, y));
                } else {
                    break;
                }
            }
            'Q' => {
                if let (Some(cx1), Some(cy1), Some(x), Some(y)) = (
                    parse_number(&mut chars),
                    parse_number(&mut chars),
                    parse_number(&mut chars),
                    parse_number(&mut chars),
                ) {
                    commands.push(SvgCommand::QuadTo(cx1, cy1, x, y));
                } else {
                    break;
                }
            }
            'Z' | 'z' => {
                commands.push(SvgCommand::Close);
                current_cmd = 'M';
            }
            _ => {
                chars.next();
            }
        }
    }

    commands
}

/// 将视口坐标映射到元素内的实际像素坐标（等比缩放并居中）。
fn transform_point(
    vx: f32,
    vy: f32,
    view_box: &Bounds<f32>,
    bounds: &Bounds<Pixels>,
) -> rgpui::Point<Pixels> {
    let scale_x = bounds.size.width / px(1.0) / view_box.size.width;
    let scale_y = bounds.size.height / px(1.0) / view_box.size.height;
    let scale = scale_x.min(scale_y);

    let offset_x = (bounds.size.width / px(1.0) - view_box.size.width * scale) * 0.5;
    let offset_y = (bounds.size.height / px(1.0) - view_box.size.height * scale) * 0.5;

    // 视口原点偏移要同时计入缩放后的平移与居中偏移。
    point(
        bounds.left() + px(offset_x + (vx - view_box.origin.x) * scale),
        bounds.top() + px(offset_y + (vy - view_box.origin.y) * scale),
    )
}

/// 把 SVG 命令序列构建成单条路径。
///
/// `auto_close` 为真时（填充）每条子路径隐式闭合；描边保持显式 `Z` 的闭合语义，
/// 避免开放路径端点被错误连线。所有子路径合并为同一条 [`Path`]，渐变按整体边界取色。
fn build_svg_path(
    commands: &[SvgCommand],
    view_box: &Bounds<f32>,
    bounds: &Bounds<Pixels>,
    style: PathStyle,
    auto_close: bool,
) -> Option<Path> {
    let mut builder = PathBuilder::default().with_style(style);
    let (mut current_x, mut current_y) = (0.0_f32, 0.0_f32);
    let mut has_move = false;
    let mut open = false;

    for cmd in commands {
        match cmd {
            SvgCommand::MoveTo(x, y) => {
                if auto_close && open {
                    builder.close();
                }
                let pt = transform_point(*x, *y, view_box, bounds);
                builder.move_to(pt);
                current_x = *x;
                current_y = *y;
                has_move = true;
                open = true;
            }
            SvgCommand::LineTo(x, y) => {
                if !open {
                    continue;
                }
                let fx = if x.is_nan() { current_x } else { *x };
                let fy = if y.is_nan() { current_y } else { *y };
                let pt = transform_point(fx, fy, view_box, bounds);
                builder.line_to(pt);
                current_x = fx;
                current_y = fy;
            }
            SvgCommand::CurveTo(x1, y1, x2, y2, x, y) => {
                if !open {
                    continue;
                }
                let control1 = transform_point(*x1, *y1, view_box, bounds);
                let control2 = transform_point(*x2, *y2, view_box, bounds);
                let end = transform_point(*x, *y, view_box, bounds);
                builder.cubic_bezier_to(end, control1, control2);
                current_x = *x;
                current_y = *y;
            }
            SvgCommand::QuadTo(cx1, cy1, x, y) => {
                if !open {
                    continue;
                }
                let control = transform_point(*cx1, *cy1, view_box, bounds);
                let end = transform_point(*x, *y, view_box, bounds);
                builder.curve_to(end, control);
                current_x = *x;
                current_y = *y;
            }
            SvgCommand::Close => {
                if open {
                    builder.close();
                    open = false;
                }
            }
        }
    }

    if auto_close && open {
        builder.close();
    }
    if !has_move {
        return None;
    }
    builder.build().ok()
}

/// 填充设置：默认用主题前景色，可替换为任意画刷，或显式关闭。
#[derive(Clone, Debug)]
enum SvgFill {
    /// 未设置，渲染时使用主题前景色。
    ThemeForeground,
    /// 使用指定的纯色或渐变。
    Paint(SvgPaint),
    /// 不填充（仅描边）。
    None,
}

/// 单帧绘制所需的数据。
#[derive(Clone)]
struct SvgPaintData {
    /// 路径命令。
    commands: Vec<SvgCommand>,
    /// 视口范围。
    view_box: Bounds<f32>,
    /// 填充画刷（`None` 表示只描边）。
    fill: Option<SvgPaint>,
    /// 描边画刷。
    stroke: Option<SvgPaint>,
    /// 描边宽度。
    stroke_width: f32,
    /// 轮廓发光。
    glow: Option<SvgGlow>,
}

/// 矢量 SVG 路径元素：将 path 数据按视口等比缩放，用 `rgpui` 的 GPU 路径图元绘制。
///
/// 支持纯色 / 线性渐变填充与描边、轮廓发光（[`Self::glow`]）。渐变方向与发光强度
/// 可交给 `rgpui` 的 `with_animation` 逐帧驱动；需要内置动画时使用
/// [`AnimatedSvg`](super::AnimatedSvg)。
///
/// 与 `rgpui` 核心自带的 `SVGRenderer` 相比，本元素额外支持渐变画刷、单路径合并、
/// 开放路径描边语义与多层描边发光；核心不感知本元素，二者可并存。
///
/// > 跨后端说明：macOS Metal 后端目前只取渐变前两个停止点（核心管线限制），
/// > Windows / Linux / TUI 支持完整 4 个停止点。
///
/// # 示例
///
/// ```text
/// use rgpui::prelude::*;
/// use rgpui::{hsla, px};
/// use rgpui_render::{LinearGradientSpec, SvgPath};
///
/// SvgPath::new(LOGO_R_PATH)
///     .view_box(287.0, 330.0, 512.0, 461.0)
///     .fill(LinearGradientSpec::brand())
///     .glow(hsla(0.62, 1.0, 0.62, 0.8), px(10.0))
///     .w(px(180.0))
///     .h(px(160.0))
/// ```
#[derive(IntoElement)]
pub struct SvgPath {
    /// SVG path 数据字符串。
    path_data: SharedString,
    /// 视口范围。
    view_box: Bounds<f32>,
    /// 填充设置。
    fill: SvgFill,
    /// 描边画刷（纯色或渐变）。
    stroke: Option<SvgPaint>,
    /// 描边宽度。
    stroke_width: f32,
    /// 轮廓发光。
    glow: Option<SvgGlow>,
    /// 用户样式。
    style: StyleRefinement,
}

impl SvgPath {
    /// 使用 SVG path 数据创建元素，默认视口 100×100、使用主题前景色填充、无描边。
    pub fn new(path_data: impl Into<SharedString>) -> Self {
        Self {
            path_data: path_data.into(),
            view_box: Bounds::new(point(0.0_f32, 0.0_f32), size(100.0_f32, 100.0_f32)),
            fill: SvgFill::ThemeForeground,
            stroke: None,
            stroke_width: 1.0,
            glow: None,
            style: StyleRefinement::default(),
        }
    }

    /// 设置视口范围（x, y, 宽, 高）。
    pub fn view_box(mut self, x: f32, y: f32, w: f32, h: f32) -> Self {
        self.view_box = Bounds::new(point(x, y), size(w, h));
        self
    }

    /// 设置填充画刷：纯色（`Hsla` / `Rgba`）或 [`LinearGradientSpec`]。
    pub fn fill(mut self, paint: impl Into<SvgPaint>) -> Self {
        self.fill = SvgFill::Paint(paint.into());
        self
    }

    /// 取消填充，仅绘制描边（与 [`Self::stroke`] 配合使用）。
    pub fn no_fill(mut self) -> Self {
        self.fill = SvgFill::None;
        self
    }

    /// 设置描边画刷：纯色（`Hsla` / `Rgba`）或 [`LinearGradientSpec`]。
    pub fn stroke(mut self, paint: impl Into<SvgPaint>) -> Self {
        self.stroke = Some(paint.into());
        self
    }

    /// 设置描边宽度。
    pub fn stroke_width(mut self, width: f32) -> Self {
        self.stroke_width = width;
        self
    }

    /// 设置轮廓发光颜色与扩散半径（像素）。
    ///
    /// 发光画在填充/描边下层，由多层圆角描边叠加出由内向外衰减的光晕；
    /// 可通过 [`Self::glow_intensity`] 调整强度，或配合动画做呼吸效果。
    pub fn glow(mut self, color: impl Into<Hsla>, radius: Pixels) -> Self {
        self.glow = Some(SvgGlow::new(color, radius));
        self
    }

    /// 直接设置完整发光配置。
    pub fn glow_style(mut self, glow: SvgGlow) -> Self {
        self.glow = Some(glow);
        self
    }

    /// 调整发光强度倍率（0.0..=1.0）；未设置发光时无效果。
    pub fn glow_intensity(mut self, intensity: f32) -> Self {
        if let Some(glow) = self.glow.as_mut() {
            glow.intensity = intensity.clamp(0.0, 1.0);
        }
        self
    }
}

impl Styled for SvgPath {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for SvgPath {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let user_style = self.style;

        let fill_paint = match self.fill {
            SvgFill::ThemeForeground => Some(SvgPaint::solid(*theme.tokens.foreground)),
            SvgFill::Paint(paint) => Some(paint),
            SvgFill::None => None,
        };
        let commands = parse_svg_path(&self.path_data);

        // 纯 DOM 模式下 canvas 隐藏，直接复用原始 path 数据生成等价 SVG。
        #[cfg(feature = "dom-backend")]
        let dom_data = (
            self.path_data.clone(),
            self.view_box,
            fill_paint.clone(),
            self.stroke.clone(),
            self.stroke_width,
            self.glow,
        );

        let paint_data = SvgPaintData {
            commands,
            view_box: self.view_box,
            fill: fill_paint,
            stroke: self.stroke,
            stroke_width: self.stroke_width,
            glow: self.glow,
        };

        let svg = canvas(
            move |_, _, _| paint_data,
            move |bounds, data, window, _cx| {
                if data.commands.is_empty() {
                    return;
                }

                // 3. 发光：先画最宽的淡层，再逐层收窄叠加，填充/描边盖在上面。
                if let Some(glow) = data.glow {
                    for (width, alpha) in glow_layer_specs(glow.radius, glow.intensity) {
                        let style = PathStyle::Stroke(StrokeOptions {
                            line_width: width.as_f32(),
                            line_cap: LineCap::Round,
                            line_join: LineJoin::Round,
                            miter_limit: 4.0,
                        });
                        if let Some(path) =
                            build_svg_path(&data.commands, &data.view_box, &bounds, style, false)
                        {
                            window.paint_path(path, glow.color.opacity(alpha));
                        }
                    }
                }

                // 2. 描边：保持开放子路径语义，仅显式 Z 闭合。
                if let Some(stroke) = &data.stroke {
                    let style = PathStyle::Stroke(StrokeOptions {
                        line_width: data.stroke_width,
                        ..Default::default()
                    });
                    if let Some(path) =
                        build_svg_path(&data.commands, &data.view_box, &bounds, style, false)
                    {
                        window.paint_path(path, stroke.to_background());
                    }
                }

                // 1. 填充：多子路径合并为一条路径，整体按渐变取色。
                if let Some(fill) = &data.fill {
                    let style = PathStyle::Fill(FillOptions::default());
                    if let Some(path) =
                        build_svg_path(&data.commands, &data.view_box, &bounds, style, true)
                    {
                        window.paint_path(path, fill.to_background());
                    }
                }
            },
        )
        .size_full();

        // 纯 DOM 模式下用 data URI 的 `<img>` 呈现 SVG 路径（viewBox 等比缩放）。
        #[cfg(feature = "dom-backend")]
        let svg = {
            let (dom_path, dom_view_box, dom_fill, dom_stroke, dom_stroke_width, dom_glow) =
                dom_data;
            svg.with_dom(move |bounds, _window, _cx| {
                use std::fmt::Write as _;

                let path_attr = format!("d=\"{}\"", xml_escape(&dom_path));
                let mut defs = String::new();
                let mut body = String::new();
                let mut fill_attr = "fill=\"none\"".to_string();
                if let Some(fill) = &dom_fill {
                    fill_attr = format!("fill=\"{}\"", paint_attr(&mut defs, "rgpui-fill", fill));
                }
                let mut stroke_attr = String::new();
                if let Some(stroke) = &dom_stroke {
                    let _ = write!(
                        stroke_attr,
                        " stroke=\"{}\" stroke-width=\"{dom_stroke_width}\"",
                        paint_attr(&mut defs, "rgpui-stroke", stroke)
                    );
                }

                if let Some(glow) = dom_glow {
                    if glow.radius.as_f32() > 0.0 && glow.intensity > 0.0 {
                        let _ = write!(
                            defs,
                            "<filter id=\"rgpui-glow\" x=\"-50%\" y=\"-50%\" width=\"200%\" height=\"200%\">\
                             <feGaussianBlur stdDeviation=\"{}\" /></filter>",
                            glow.radius.as_f32() * 0.45
                        );
                        let glow_color = css_color(glow.color.opacity(glow.intensity));
                        if dom_fill.is_some() {
                            let _ = write!(
                                body,
                                "<path {path_attr} fill=\"{glow_color}\" filter=\"url(#rgpui-glow)\" />"
                            );
                        } else if dom_stroke.is_some() {
                            let _ = write!(
                                body,
                                "<path {path_attr} fill=\"none\" stroke=\"{glow_color}\" stroke-width=\"{dom_stroke_width}\" filter=\"url(#rgpui-glow)\" />"
                            );
                        }
                    }
                }

                let _ = write!(body, "<path {path_attr} {fill_attr}{stroke_attr} />");
                let mut markup = format!(
                    "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"{} {} {} {}\">",
                    dom_view_box.origin.x,
                    dom_view_box.origin.y,
                    dom_view_box.size.width,
                    dom_view_box.size.height
                );
                if !defs.is_empty() {
                    let _ = write!(markup, "<defs>{defs}</defs>");
                }
                markup.push_str(&body);
                markup.push_str("</svg>");
                svg_img_node(bounds, markup)
            })
        };

        let mut root = div().size_full().child(svg);
        root.style().refine(&user_style);
        root
    }
}

/// DOM 标记里转义 `path d` 的属性值，避免引号/尖括号破坏标签。
#[cfg(feature = "dom-backend")]
fn xml_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// 把 [`Hsla`] 转为 CSS `rgba(r,g,b,a)` 字符串。
#[cfg(feature = "dom-backend")]
fn css_color(color: Hsla) -> String {
    let rgba = color.to_rgb();
    let r = (rgba.r * 255.0).round() as u8;
    let g = (rgba.g * 255.0).round() as u8;
    let b = (rgba.b * 255.0).round() as u8;
    format!("rgba({},{},{},{})", r, g, b, rgba.a)
}

/// 把画刷序列化为填充/描边属性值；线性渐变会向 `defs` 追加 `<linearGradient>`。
#[cfg(feature = "dom-backend")]
fn paint_attr(defs: &mut String, id: &str, paint: &SvgPaint) -> String {
    use std::fmt::Write as _;

    match paint {
        SvgPaint::Solid(color) => css_color(*color),
        SvgPaint::Linear(gradient) => {
            let radians = (gradient.angle - 90.0).to_radians();
            let direction = (radians.cos(), radians.sin());
            let x1 = 0.5 - direction.0 * 0.5;
            let y1 = 0.5 - direction.1 * 0.5;
            let x2 = 0.5 + direction.0 * 0.5;
            let y2 = 0.5 + direction.1 * 0.5;
            let _ = write!(
                defs,
                "<linearGradient id=\"{id}\" x1=\"{x1}\" y1=\"{y1}\" x2=\"{x2}\" y2=\"{y2}\">"
            );
            for stop in &gradient.stops {
                let _ = write!(
                    defs,
                    "<stop offset=\"{}\" stop-color=\"{}\" />",
                    stop.percentage,
                    css_color(stop.color)
                );
            }
            defs.push_str("</linearGradient>");
            format!("url(#{id})")
        }
    }
}

/// 生成指向 SVG 标记的 base64 data URI。
#[cfg(feature = "dom-backend")]
fn svg_data_uri(svg: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let input = svg.as_bytes();
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        let n = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[n as usize & 63] as char
        } else {
            '='
        });
    }
    format!("data:image/svg+xml;base64,{out}")
}

/// 构造指向 SVG data URI 的 `<img>` DOM 节点，尺寸与布局 bounds 对齐。
#[cfg(feature = "dom-backend")]
fn svg_img_node(bounds: Bounds<Pixels>, svg: String) -> Option<rgpui::DomNode> {
    use rgpui::{DomNode, DomNodeKind, DomStyle};

    if bounds.size.width <= px(0.0) || bounds.size.height <= px(0.0) {
        return None;
    }
    Some(DomNode {
        kind: DomNodeKind::Element {
            tag: "img",
            attrs: vec![
                ("src".into(), svg_data_uri(&svg)),
                ("draggable".into(), "false".into()),
            ],
            children: Vec::new(),
        },
        style: DomStyle::from_bounds(bounds),
        scroll_handle: None,
    })
}

#[cfg(test)]
mod tests {
    // 避免 `use super::*` 把父模块的 `rgpui` 导入带进 `test` 模块遮蔽内置 `#[test]`。
    use super::{
        GLOW_LAYER_ALPHA, GLOW_LAYER_COUNT, SvgCommand, build_svg_path, glow_layer_specs,
        parse_svg_path,
    };
    use rgpui::{Bounds, FillOptions, PathStyle, StrokeOptions, point, px, size};

    /// 基本命令解析：M/L/H/V/C/Q/Z 都能产出命令。
    #[test]
    fn parses_supported_svg_commands() {
        let commands = parse_svg_path("M10 20 L30 40 H50 V60 C1 2 3 4 5 6 Q7 8 9 10 Z");
        assert_eq!(commands.len(), 7);
        assert!(matches!(commands[0], SvgCommand::MoveTo(10.0, 20.0)));
        assert!(matches!(commands[1], SvgCommand::LineTo(30.0, 40.0)));
        match commands[2] {
            SvgCommand::LineTo(x, y) => {
                assert_eq!(x, 50.0);
                assert!(y.is_nan());
            }
            other => panic!("期望 H 命令转为水平 LineTo，实际为 {other:?}"),
        }
        match commands[3] {
            SvgCommand::LineTo(x, y) => {
                assert!(x.is_nan());
                assert_eq!(y, 60.0);
            }
            other => panic!("期望 V 命令转为垂直 LineTo，实际为 {other:?}"),
        }
        assert!(matches!(
            commands[4],
            SvgCommand::CurveTo(1.0, 2.0, 3.0, 4.0, 5.0, 6.0)
        ));
        assert!(matches!(
            commands[5],
            SvgCommand::QuadTo(7.0, 8.0, 9.0, 10.0)
        ));
        assert!(matches!(commands[6], SvgCommand::Close));
    }

    /// 发光层从宽到窄排列，每层透明度随强度缩放，半径/强度为 0 时不产生绘制。
    #[test]
    fn glow_layers_widen_outward_and_scale_with_intensity() {
        let layers: Vec<_> = glow_layer_specs(px(12.0), 1.0).collect();
        assert_eq!(layers.len(), GLOW_LAYER_COUNT);
        // 第一层最宽（2 * radius），最后一层最窄。
        assert!(close(layers[0].0.as_f32(), 24.0));
        assert!(close(layers[layers.len() - 1].0.as_f32(), 3.0));
        for pair in layers.windows(2) {
            assert!(pair[0].0.as_f32() > pair[1].0.as_f32());
        }
        assert!(
            layers
                .iter()
                .all(|(_, alpha)| close(*alpha, GLOW_LAYER_ALPHA))
        );
        assert_eq!(glow_layer_specs(px(0.0), 1.0).count(), 0);
        assert_eq!(glow_layer_specs(px(12.0), 0.0).count(), 0);
        let half: Vec<_> = glow_layer_specs(px(12.0), 0.5).collect();
        assert!(close(half[0].1, GLOW_LAYER_ALPHA * 0.5));
    }

    /// 构建路径：填充会自动闭合开放子路径，描边不自动闭合；无 MoveTo 时不产生路径。
    #[test]
    fn build_path_respects_auto_close() {
        let commands = parse_svg_path("M0 0 L10 0 L10 10");
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(100.0), px(100.0)));
        let view_box = Bounds::new(point(0.0_f32, 0.0_f32), size(10.0_f32, 10.0_f32));

        let fill = build_svg_path(
            &commands,
            &view_box,
            &bounds,
            PathStyle::Fill(FillOptions::default()),
            true,
        );
        let stroke = build_svg_path(
            &commands,
            &view_box,
            &bounds,
            PathStyle::Stroke(StrokeOptions::default()),
            false,
        );
        assert!(fill.is_some());
        assert!(stroke.is_some());
        assert!(
            build_svg_path(
                &[SvgCommand::LineTo(1.0, 1.0)],
                &view_box,
                &bounds,
                PathStyle::Fill(FillOptions::default()),
                true
            )
            .is_none()
        );
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }
}
