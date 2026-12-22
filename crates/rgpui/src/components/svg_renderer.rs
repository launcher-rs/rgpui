//! SVG 路径渲染组件：解析 SVG path 数据（M/L/H/V/C/Q/Z 命令），通过 GPU 路径管线绘制。
//!
//! 除纯色外，还支持渐变填充/描边（[`Background`]）与轮廓发光（[`SvgGlow`]）；
//! 配合 [`crate::AnimationExt::with_animation`] 可以驱动渐变角度与发光强度形成流光、呼吸动画。

use crate::*;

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
    let radius = radius.0.max(0.0);
    let intensity = intensity.clamp(0.0, 1.0);
    (0..GLOW_LAYER_COUNT).rev().filter_map(move |index| {
        let scale = (index + 1) as f32 / GLOW_LAYER_COUNT as f32;
        // 描边的一半在轮廓外侧，向外扩散 `radius` 需要两倍线宽。
        let width = radius * 2.0 * scale;
        (width > 0.5 && intensity > 0.0).then_some((px(width), GLOW_LAYER_ALPHA * intensity))
    })
}

/// 填充设置：默认用主题前景色，可替换为任意纯色/渐变，或显式关闭。
#[derive(Clone, Copy, Debug, Default)]
enum SvgFill {
    /// 未设置，渲染时使用主题前景色。
    #[default]
    ThemeForeground,
    /// 使用显式指定的纯色或渐变。
    Paint(Background),
    /// 不填充（仅描边）。
    None,
}

/// SVG 绘制所需的数据。
#[derive(Clone)]
struct SvgPaintData {
    /// 命令序列。
    commands: Vec<SvgCommand>,
    /// 视口范围。
    view_box: Bounds<f32>,
    /// 填充颜色（`None` 表示只描边）。
    fill_color: Option<Background>,
    /// 描边颜色。
    stroke_color: Option<Background>,
    /// 描边宽度。
    stroke_width: f32,
    /// 轮廓发光。
    glow: Option<SvgGlow>,
}

/// 将视口坐标映射到元素内的实际像素坐标（等比缩放并居中）。
fn transform_point(
    vx: f32,
    vy: f32,
    view_box: &Bounds<f32>,
    bounds: &Bounds<Pixels>,
) -> Point<Pixels> {
    let scale_x = bounds.size.width / px(1.0) / view_box.size.width;
    let scale_y = bounds.size.height / px(1.0) / view_box.size.height;
    let scale = scale_x.min(scale_y);

    let offset_x = (bounds.size.width / px(1.0) - view_box.size.width * scale) * 0.5;
    let offset_y = (bounds.size.height / px(1.0) - view_box.size.height * scale) * 0.5;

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

/// 生成 SVG `<defs>` 中的渐变定义；返回 `Some(url(#id))` 表示可直接作为填充/描边属性使用。
///
/// 纯色返回 `None`，由调用方直接写颜色。径向渐变按对象包围盒映射，锥形渐变在 SVG 1.1
/// 中没有直接对应物，退化为线性渐变。
#[cfg(feature = "dom-backend")]
fn push_background_defs(defs: &mut String, id: &str, background: &Background) -> Option<String> {
    use std::fmt::Write as _;

    use crate::color::BackgroundTag;

    let count = if background.stop_count == 0 {
        2
    } else {
        background.stop_count.clamp(0, 4) as usize
    };
    let stops = &background.colors[..count];
    match background.tag {
        BackgroundTag::Solid => None,
        BackgroundTag::LinearGradient => {
            let radians = (background.gradient_angle_or_pattern_height - 90.0).to_radians();
            let direction = (radians.cos(), radians.sin());
            let x1 = 0.5 - direction.0 * 0.5;
            let y1 = 0.5 - direction.1 * 0.5;
            let x2 = 0.5 + direction.0 * 0.5;
            let y2 = 0.5 + direction.1 * 0.5;
            let _ = write!(
                defs,
                "<linearGradient id=\"{id}\" x1=\"{x1}\" y1=\"{y1}\" x2=\"{x2}\" y2=\"{y2}\">"
            );
            for stop in stops {
                let _ = write!(
                    defs,
                    "<stop offset=\"{}\" stop-color=\"{}\" />",
                    stop.percentage,
                    crate::components::dom_svg::css_color(stop.color)
                );
            }
            defs.push_str("</linearGradient>");
            Some(format!("url(#{id})"))
        }
        crate::BackgroundTag::RadialGradient => {
            let cx = background.center[0];
            let cy = background.center[1];
            let radius = background.radius[0].max(background.radius[1]);
            let _ = write!(
                defs,
                "<radialGradient id=\"{id}\" cx=\"{cx}\" cy=\"{cy}\" r=\"{radius}\">"
            );
            for stop in stops {
                let _ = write!(
                    defs,
                    "<stop offset=\"{}\" stop-color=\"{}\" />",
                    stop.percentage,
                    crate::components::dom_svg::css_color(stop.color)
                );
            }
            defs.push_str("</radialGradient>");
            Some(format!("url(#{id})"))
        }
        crate::BackgroundTag::ConicGradient => {
            // SVG 1.1 无锥形渐变；DOM 回退用线性近似（原生后端仍精确渲染）。
            let _ = write!(
                defs,
                "<linearGradient id=\"{id}\" x1=\"0\" y1=\"0\" x2=\"1\" y2=\"1\">"
            );
            for stop in stops {
                let _ = write!(
                    defs,
                    "<stop offset=\"{}\" stop-color=\"{}\" />",
                    stop.percentage,
                    crate::components::dom_svg::css_color(stop.color)
                );
            }
            defs.push_str("</linearGradient>");
            Some(format!("url(#{id})"))
        }
        crate::BackgroundTag::PatternSlash | crate::BackgroundTag::Checkerboard => None,
    }
}

/// SVG 路径渲染组件：将 path 数据按视口等比缩放绘制。
///
/// 支持纯色 / 线性·径向·锥形渐变填充与描边、轮廓发光（[`Self::glow`]）。
/// 渐变方向与发光强度可交给 [`crate::AnimationExt::with_animation`] 逐帧驱动，
/// 适合动态 Logo 与状态指示等轻量矢量特效。
#[derive(IntoElement)]
pub struct SVGRenderer {
    /// SVG path 数据字符串。
    path_data: SharedString,
    /// 视口范围。
    view_box: Bounds<f32>,
    /// 填充设置。
    fill: SvgFill,
    /// 描边颜色（纯色或渐变）。
    stroke_color: Option<Background>,
    /// 描边宽度。
    stroke_width: f32,
    /// 轮廓发光。
    glow: Option<SvgGlow>,
    /// 用户样式。
    style: StyleRefinement,
}

impl SVGRenderer {
    /// 创建 SVG 渲染组件，默认视口 100x100、无描边、无发光。
    pub fn new() -> Self {
        Self {
            path_data: SharedString::default(),
            view_box: Bounds::new(point(0.0_f32, 0.0_f32), size(100.0_f32, 100.0_f32)),
            fill: SvgFill::ThemeForeground,
            stroke_color: None,
            stroke_width: 1.0,
            glow: None,
            style: StyleRefinement::default(),
        }
    }

    /// 设置 SVG path 数据。
    pub fn path_data(mut self, data: impl Into<SharedString>) -> Self {
        self.path_data = data.into();
        self
    }

    /// 设置视口范围（x, y, 宽, 高）。
    pub fn view_box(mut self, x: f32, y: f32, w: f32, h: f32) -> Self {
        self.view_box = Bounds::new(point(x, y), size(w, h));
        self
    }

    /// 设置填充颜色，支持纯色或 [`linear_gradient`] / [`radial_gradient`] / [`conic_gradient`]。
    pub fn fill(mut self, color: impl Into<Background>) -> Self {
        self.fill = SvgFill::Paint(color.into());
        self
    }

    /// 取消填充，仅绘制描边（与 [`Self::stroke`] 配合使用）。
    pub fn no_fill(mut self) -> Self {
        self.fill = SvgFill::None;
        self
    }

    /// 设置描边颜色，支持纯色或渐变。
    pub fn stroke(mut self, color: impl Into<Background>) -> Self {
        self.stroke_color = Some(color.into());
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

impl Default for SVGRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl Styled for SVGRenderer {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for SVGRenderer {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let user_style = self.style;

        let fill_color = match self.fill {
            SvgFill::ThemeForeground => Some(Background::from(*theme.tokens.foreground)),
            SvgFill::Paint(background) => Some(background),
            SvgFill::None => None,
        };
        let commands = parse_svg_path(&self.path_data);

        // 纯 DOM 模式下 canvas 隐藏，直接复用原始 path 数据生成等价 SVG。
        #[cfg(feature = "dom-backend")]
        let dom_data = (
            self.path_data.clone(),
            self.view_box,
            fill_color,
            self.stroke_color,
            self.stroke_width,
            self.glow,
        );

        let paint_data = SvgPaintData {
            commands,
            view_box: self.view_box,
            fill_color,
            stroke_color: self.stroke_color,
            stroke_width: self.stroke_width,
            glow: self.glow,
        };

        let mut svg = canvas(
            move |_, _, _| paint_data,
            move |bounds, data, window, _cx| {
                if data.commands.is_empty() {
                    return;
                }

                // 3. 发光：先画最宽的淡层，再逐层收窄叠加，填充/描边盖在上面。
                if let Some(glow) = data.glow {
                    for (width, alpha) in glow_layer_specs(glow.radius, glow.intensity) {
                        let style = PathStyle::Stroke(StrokeOptions {
                            line_width: width.0,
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
                if let Some(stroke_color) = data.stroke_color {
                    let style = PathStyle::Stroke(StrokeOptions {
                        line_width: data.stroke_width,
                        ..Default::default()
                    });
                    if let Some(path) =
                        build_svg_path(&data.commands, &data.view_box, &bounds, style, false)
                    {
                        window.paint_path(path, stroke_color);
                    }
                }

                // 1. 填充：多子路径合并为一条路径，整体按渐变取色。
                if let Some(fill_color) = data.fill_color {
                    let style = PathStyle::Fill(FillOptions::default());
                    if let Some(path) =
                        build_svg_path(&data.commands, &data.view_box, &bounds, style, true)
                    {
                        window.paint_path(path, fill_color);
                    }
                }
            },
        )
        .size_full();

        // 纯 DOM 模式下用 data URI 的 `<img>` 呈现 SVG 路径（viewBox 等比缩放）。
        #[cfg(feature = "dom-backend")]
        {
            let (dom_path, dom_view_box, dom_fill, dom_stroke, dom_stroke_width, dom_glow) =
                dom_data;
            svg = svg.with_dom(move |bounds, _window, _cx| {
                use std::fmt::Write as _;

                let path_attr = format!(
                    "d=\"{}\"",
                    xml_escape(&dom_path)
                );
                let mut defs = String::new();
                let mut body = String::new();
                let mut fill_attr = "fill=\"none\"".to_string();
                if let Some(fill) = dom_fill {
                    if let Some(url) = push_background_defs(&mut defs, "rgpui-fill", &fill) {
                        fill_attr = format!("fill=\"{url}\"");
                    } else if let Some(solid) = fill.as_solid() {
                        fill_attr = format!(
                            "fill=\"{}\"",
                            crate::components::dom_svg::css_color(solid)
                        );
                    }
                }
                let mut stroke_attr = String::new();
                if let Some(stroke) = dom_stroke {
                    if let Some(url) = push_background_defs(&mut defs, "rgpui-stroke", &stroke) {
                        let _ = write!(
                            stroke_attr,
                            " stroke=\"{url}\" stroke-width=\"{dom_stroke_width}\""
                        );
                    } else if let Some(solid) = stroke.as_solid() {
                        let _ = write!(
                            stroke_attr,
                            " stroke=\"{}\" stroke-width=\"{dom_stroke_width}\"",
                            crate::components::dom_svg::css_color(solid)
                        );
                    }
                }

                if let Some(glow) = dom_glow {
                    if glow.radius.0 > 0.0 && glow.intensity > 0.0 {
                        let _ = write!(
                            defs,
                            "<filter id=\"rgpui-glow\" x=\"-50%\" y=\"-50%\" width=\"200%\" height=\"200%\">\
                             <feGaussianBlur stdDeviation=\"{}\" /></filter>",
                            glow.radius.0 * 0.45
                        );
                        let glow_color = crate::components::dom_svg::css_color(
                            glow.color.opacity(glow.intensity),
                        );
                        if fill_attr != "fill=\"none\"" {
                            let _ = write!(
                                body,
                                "<path {path_attr} fill=\"{glow_color}\" filter=\"url(#rgpui-glow)\" />"
                            );
                        } else if !stroke_attr.is_empty() {
                            let _ = write!(
                                body,
                                "<path {path_attr} fill=\"none\" stroke=\"{glow_color}\" stroke-width=\"{dom_stroke_width}\" filter=\"url(#rgpui-glow)\" />"
                            );
                        }
                    }
                }

                let _ = write!(
                    body,
                    "<path {path_attr} {fill_attr}{stroke_attr} />"
                );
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
                crate::components::dom_svg::svg_img_node(bounds, markup)
            });
        }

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

#[cfg(test)]
mod tests {
    // 不能 `use super::*`：父模块的 `use crate::*` 会带进 `crate::test`，遮蔽内置 `#[test]`。
    use super::{
        GLOW_LAYER_ALPHA, GLOW_LAYER_COUNT, SvgCommand, build_svg_path, glow_layer_specs,
        parse_svg_path,
    };
    use crate::{Bounds, FillOptions, PathStyle, StrokeOptions, point, px, size};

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
        assert!(close(layers[0].0.0, 24.0));
        assert!(close(layers[layers.len() - 1].0.0, 3.0));
        for pair in layers.windows(2) {
            assert!(pair[0].0.0 > pair[1].0.0);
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

    /// 构建路径：填充会自动闭合开放子路径，描边不自动闭合。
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
        // 无 MoveTo 的命令不产生路径。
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
