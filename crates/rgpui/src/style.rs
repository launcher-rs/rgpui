//! 样式系统：定义元素样式属性（边距、填充、背景、边框等）及其合并逻辑。

use std::{
    hash::{Hash, Hasher},
    iter, mem,
    ops::Range,
};

use crate::bidi::TextDirection;
use crate::collections::HashSet;
use crate::refineable::Refineable;
use crate::{
    AbsoluteLength, App, Background, BackgroundTag, BlendMode, BorderStyle, Bounds, ContentMask,
    Corners, CornersRefinement, CursorStyle, DefiniteLength, DevicePixels, Edges, EdgesRefinement,
    Font, FontFallbacks, FontFeatures, FontStyle, FontWeight, GridLocation, Hsla, Length, Pixels,
    Point, PointRefinement, Radians, Rgba, SharedString, Size, SizeRefinement, Styled, TextRun,
    TransformationMatrix, Window, black, phi, point, px, quad, rems, size,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 使用此结构与你自己元素中的 'debug_below' 样式进行交互。
/// 如果父元素设置了此样式，则此结构将被设置为 RGPUI 中的全局值。
#[cfg(debug_assertions)]
pub struct DebugBelow;

#[cfg(debug_assertions)]
impl crate::Global for DebugBelow {}

/// 图像如何适应元素边界的方式。
pub enum ObjectFit {
    /// 图像将拉伸以填充元素的边界。
    Fill,
    /// 图像将缩放以适应元素的边界。
    Contain,
    /// 图像将缩放以覆盖元素的边界。
    Cover,
    /// 图像将缩小以适应元素的边界。
    ScaleDown,
    /// 图像将保持其原始大小。
    None,
}

impl ObjectFit {
    /// 获取给定边界内图像的边界。
    pub fn get_bounds(
        &self,
        bounds: Bounds<Pixels>,
        image_size: Size<DevicePixels>,
    ) -> Bounds<Pixels> {
        let image_size = image_size.map(|dimension| Pixels::from(u32::from(dimension)));
        let image_ratio = image_size.width / image_size.height;
        let bounds_ratio = bounds.size.width / bounds.size.height;

        match self {
            ObjectFit::Fill => bounds,
            ObjectFit::Contain => {
                let new_size = if bounds_ratio > image_ratio {
                    size(
                        image_size.width * (bounds.size.height / image_size.height),
                        bounds.size.height,
                    )
                } else {
                    size(
                        bounds.size.width,
                        image_size.height * (bounds.size.width / image_size.width),
                    )
                };

                Bounds {
                    origin: point(
                        bounds.origin.x + (bounds.size.width - new_size.width) / 2.0,
                        bounds.origin.y + (bounds.size.height - new_size.height) / 2.0,
                    ),
                    size: new_size,
                }
            }
            ObjectFit::ScaleDown => {
                // Check if the image is larger than the bounds in either dimension.
                if image_size.width > bounds.size.width || image_size.height > bounds.size.height {
                    // If the image is larger, use the same logic as Contain to scale it down.
                    let new_size = if bounds_ratio > image_ratio {
                        size(
                            image_size.width * (bounds.size.height / image_size.height),
                            bounds.size.height,
                        )
                    } else {
                        size(
                            bounds.size.width,
                            image_size.height * (bounds.size.width / image_size.width),
                        )
                    };

                    Bounds {
                        origin: point(
                            bounds.origin.x + (bounds.size.width - new_size.width) / 2.0,
                            bounds.origin.y + (bounds.size.height - new_size.height) / 2.0,
                        ),
                        size: new_size,
                    }
                } else {
                    // 如果图像小于或等于容器，则以其原始大小显示，
                    // 居中于容器内。
                    let original_size = size(image_size.width, image_size.height);
                    Bounds {
                        origin: point(
                            bounds.origin.x + (bounds.size.width - original_size.width) / 2.0,
                            bounds.origin.y + (bounds.size.height - original_size.height) / 2.0,
                        ),
                        size: original_size,
                    }
                }
            }
            ObjectFit::Cover => {
                let new_size = if bounds_ratio > image_ratio {
                    size(
                        bounds.size.width,
                        image_size.height * (bounds.size.width / image_size.width),
                    )
                } else {
                    size(
                        image_size.width * (bounds.size.height / image_size.height),
                        bounds.size.height,
                    )
                };

                Bounds {
                    origin: point(
                        bounds.origin.x + (bounds.size.width - new_size.width) / 2.0,
                        bounds.origin.y + (bounds.size.height - new_size.height) / 2.0,
                    ),
                    size: new_size,
                }
            }
            ObjectFit::None => Bounds {
                origin: bounds.origin,
                size: image_size,
            },
        }
    }
}

/// 网格布局中列或行的最小尺寸
#[derive(
    Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Default, JsonSchema, Serialize, Deserialize,
)]
pub enum GridTemplateMinSize {
    /// 列或行大小可能为 0
    #[default]
    Zero,
    /// 列或行大小可以由最小内容决定
    MinContent,
    /// 列或行大小可以由最大内容决定
    MaxContent,
}

/// `grid-template-*` 值的简化表示
#[derive(
    Copy,
    Clone,
    Refineable,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Debug,
    Default,
    JsonSchema,
    Serialize,
    Deserialize,
)]
pub struct GridTemplate {
    /// 此模板指令应如何重复
    pub repeat: u16,
    /// 在 repeat(<>, minmax(_, 1fr)) 方程中的最小大小
    pub min_size: GridTemplateMinSize,
}

/// 可以通过 `Styled` trait 应用于元素的 CSS 样式
#[derive(Clone, Refineable, Debug)]
#[refineable(Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Style {
    /// 应使用什么布局策略？
    pub display: Display,

    /// 元素是否应在屏幕上绘制？
    pub visibility: Visibility,

    // 溢出属性
    /// 子元素溢出容器时如何影响布局
    #[refineable]
    pub overflow: Point<Overflow>,
    /// 应为 `Overflow::Scroll` 和 `Overflow::Auto` 节点的滚动条保留多少空间（以点为单位）。
    pub scrollbar_width: AbsoluteLength,
    /// x 和 y 轴是否应同时可滚动。
    pub allow_concurrent_scroll: bool,
    /// 滚动是否应限制在鼠标滚轮指示的轴上。
    ///
    /// 这意味着：
    /// - 仅使用鼠标滚轮将永远只滚动 Y 轴。
    /// - 按住 `Shift` 并使用鼠标滚轮将滚动 X 轴。
    ///
    /// ## 动机
    ///
    /// 在 Web 上使用鼠标滚轮滚动时，上下滚动将永远只滚动 Y 轴，即使
    /// 鼠标位于水平可滚动元素上方。
    ///
    /// 唯一水平滚动的方法是在滚动时按住 `Shift`，这会将滚动轴
    /// 更改为 X 轴。
    ///
    /// 目前，GPUI 的操作与 Web 不同，它会在仅使用鼠标滚轮滚动时在 X 或 Y 轴上滚动元素。这会导致在包含
    /// 水平可滚动元素的垂直列表中滚动时出现问题，因为当你到达水平可滚动元素时滚动会被
    /// 劫持。
    ///
    /// 理想情况下我们将匹配 Web 的行为并且不需要这个，但目前我们添加了这个可选的
    /// 样式属性以限制潜在的爆炸半径。
    pub restrict_scroll_to_axis: bool,

    // 位置属性
    /// 此结构的 `position` 值应使用什么作为基础偏移量？
    pub position: Position,
    /// 相对于定义的布局，此元素的位置应如何调整？
    #[refineable]
    pub inset: Edges<Length>,

    // 大小属性
    /// 设置项目的初始大小
    #[refineable]
    pub size: Size<Length>,
    /// 控制项目的最小大小
    #[refineable]
    pub min_size: Size<Length>,
    /// 控制项目的最大大小
    #[refineable]
    pub max_size: Size<Length>,
    /// 设置项目的首选宽高比。宽高比计算为宽度除以高度。
    pub aspect_ratio: Option<f32>,

    // 间距属性
    /// 每边的边距应有多大？
    #[refineable]
    pub margin: Edges<Length>,
    /// 每边的内边距应有多大？
    #[refineable]
    pub padding: Edges<DefiniteLength>,
    /// 每边的边框应有多大？
    #[refineable]
    pub border_widths: Edges<AbsoluteLength>,

    // 对齐属性
    /// 此节点的子节点如何在交叉/块轴中对齐？
    pub align_items: Option<AlignItems>,
    /// 此节点如何在交叉/块轴中对齐。如果未设置，则回退到父节点的 [`AlignItems`]
    pub align_self: Option<AlignSelf>,
    /// 此项目中包含的内容如何在交叉/块轴中对齐
    pub align_content: Option<AlignContent>,
    /// 此项目中包含的内容如何在主/内联轴中对齐
    pub justify_content: Option<JustifyContent>,
    /// flex 容器中项目之间的间隙应有多大？
    #[refineable]
    pub gap: Size<DefiniteLength>,

    // Flexbox 属性
    /// 主轴在哪个方向流动？
    pub flex_direction: FlexDirection,
    /// 元素应换行还是保持在单行中？
    pub flex_wrap: FlexWrap,
    /// 设置项目的主轴初始大小
    pub flex_basis: Length,
    /// 此项目在扩展以填充空间时的相对增长率，0.0 是默认值，此值必须为正。
    pub flex_grow: f32,
    /// 此项目在收缩以适应空间时的相对收缩率，1.0 是默认值，此值必须为正。
    pub flex_shrink: f32,

    /// 此元素的填充颜色
    pub background: Option<Fill>,

    /// 此元素的边框颜色
    pub border_color: Option<Hsla>,

    /// 此元素的边框样式
    pub border_style: BorderStyle,

    /// 此元素角的半径
    #[refineable]
    pub corner_radii: Corners<AbsoluteLength>,

    /// 是否使用连续（圆角）角舍入而不是圆形。
    pub continuous_corners: bool,

    /// 元素的盒阴影
    pub box_shadow: Vec<BoxShadow>,

    /// 此元素的文本样式
    #[refineable]
    pub text: TextStyleRefinement,

    /// 鼠标指针位于元素上方时显示的鼠标光标样式。
    pub mouse_cursor: Option<CursorStyle>,

    /// 此元素的透明度
    pub opacity: Option<f32>,

    /// 渲染此元素背景时应用的混合模式。
    pub blend_mode: Option<BlendMode>,

    /// 旋转角度（顺时针，弧度制）
    pub rotate: Option<f32>,

    /// 缩放因子 (x, y)。未设置时默认为 (1.0, 1.0)
    pub scale: Option<Point<f32>>,

    /// 变换原点，以元素大小的比例表示 (0.0-1.0)。默认为中心 (0.5, 0.5)
    pub transform_origin: Option<Point<f32>>,

    /// 显式的绘制层级（类似 CSS `z-index`）。数值越大越靠前绘制、越晚被覆盖；
    /// 未设置时按元素之间的视觉重叠关系自动分配绘制顺序。
    pub z_index: Option<i32>,

    /// 此元素的网格列
    /// 大致等效于 Tailwind 的 `grid-cols-<number>`
    pub grid_cols: Option<GridTemplate>,

    /// 此元素的行跨度
    /// 等效于 Tailwind 的 `grid-rows-<number>`
    pub grid_rows: Option<GridTemplate>,

    /// 此元素的网格位置
    pub grid_location: Option<GridLocation>,

    /// 是否在此元素周围绘制红色调试轮廓
    #[cfg(debug_assertions)]
    pub debug: bool,

    /// 是否在此元素及其所有符合条件的子元素周围绘制红色调试轮廓
    #[cfg(debug_assertions)]
    pub debug_below: bool,
}

impl Styled for StyleRefinement {
    fn style(&mut self) -> &mut StyleRefinement {
        self
    }
}

impl StyleRefinement {
    /// 此元素的网格位置
    pub fn grid_location_mut(&mut self) -> &mut GridLocation {
        self.grid_location.get_or_insert_default()
    }
}

/// 类似于 CSS `visibility` 属性的可见性值
#[derive(Default, Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub enum Visibility {
    /// 元素应正常绘制。
    #[default]
    Visible,
    /// 元素不应绘制，但仍应在布局中占据空间。
    Hidden,
}

/// box-shadow 属性的可能值
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BoxShadow {
    /// 阴影应有什么颜色？
    pub color: Hsla,
    /// 阴影应与其元素偏移多少？
    pub offset: Point<Pixels>,
    /// 阴影应模糊多少？
    pub blur_radius: Pixels,
    /// 阴影应扩散多少？
    pub spread_radius: Pixels,
    /// 是否为内阴影（绘制在元素内部）？
    pub inset: bool,
}

impl BoxShadow {
    /// 创建一个新的 [`BoxShadow`]，给定偏移量和颜色，匹配 CSS `box-shadow` 属性的顺序。
    /// 使用 builder 方法设置模糊半径、扩散半径和内阴影。
    pub fn new(offset_x: Pixels, offset_y: Pixels, color: Hsla) -> Self {
        Self {
            color,
            offset: point(offset_x, offset_y),
            blur_radius: px(0.),
            spread_radius: px(0.),
            inset: false,
        }
    }

    /// 设置阴影的模糊半径。
    pub fn blur_radius(mut self, blur_radius: Pixels) -> Self {
        self.blur_radius = blur_radius;
        self
    }

    /// 设置阴影的扩散半径。
    pub fn spread_radius(mut self, spread_radius: Pixels) -> Self {
        self.spread_radius = spread_radius;
        self
    }

    /// 将阴影标记为内阴影（在元素边界内部绘制）。
    pub fn inset(mut self) -> Self {
        self.inset = true;
        self
    }
}

/// 如何处理文本中的空白字符
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum WhiteSpace {
    /// 文本溢出元素宽度时正常换行
    #[default]
    Normal,
    /// 不换行，文本将溢出元素宽度
    Nowrap,
    /// 不换行且保留空白字符（按 `pre` 排布）。
    ///
    /// 与 [`Self::Nowrap`] 的区别是连续空格不会被折叠：单行输入框的文本
    /// 需要与用户实际输入的字符一一对应，折叠空白会让光标位置与字符数脱节。
    Pre,
}

/// 如何截断超出元素宽度的文本
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum TextOverflow {
    /// 文本不适合时在末尾截断，并通过显示提供的字符串表示此截断（例如，"很长的 te..."）。
    Truncate(SharedString),
    /// 文本不适合时在开头截断，并在开头显示提供的字符串（例如，"...ong text here"）。
    /// 通常更适合文件路径，因为结尾比开头更重要。
    TruncateStart(SharedString),
    /// 在中间截断文本，保留字符串的开头和结尾（例如，"long fi…name.rs"）。
    /// 适用于文件名，其中前缀和扩展名都是重要的上下文。
    TruncateMiddle(SharedString),
}

/// 如何对齐元素内的文本
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum TextAlign {
    /// 将文本对齐到元素的左侧
    #[default]
    Left,

    /// 在元素内居中
    Center,

    /// 将文本对齐到元素的右侧
    Right,

    /// 对齐到文本的**起始边**：按段落基准方向解析（LTR 段落为左、RTL 段落为右）。
    ///
    /// 段落方向由 [`TextDirection::resolve`](crate::bidi::TextDirection::resolve) 从文本
    /// 自身推出（HTML `dir=auto` 口径），中英混排与 RTL 文本因此都能「向起始边对齐」，
    /// 而不必由应用判断该用左还是右。
    Start,

    /// 对齐到文本的**结束边**：LTR 段落为右、RTL 段落为左。
    End,
}

impl TextAlign {
    /// 把 `Start` / `End` 解析成绝对方向（`Left` / `Right`）。
    ///
    /// `Left` / `Center` / `Right` 原样返回；`Start` / `End` 依 `direction` 翻转。
    /// 文本行绘制时以**段落自身**的方向调用本方法，因此同一份布局在 LTR / RTL
    /// 文本下呈现相反的对齐。
    pub fn resolve(self, direction: TextDirection) -> TextAlign {
        match self {
            TextAlign::Start => {
                if direction.is_rtl() {
                    TextAlign::Right
                } else {
                    TextAlign::Left
                }
            }
            TextAlign::End => {
                if direction.is_rtl() {
                    TextAlign::Left
                } else {
                    TextAlign::Right
                }
            }
            TextAlign::Left | TextAlign::Center | TextAlign::Right => self,
        }
    }
}

/// 可用于在 RGPUI 中设置文本样式的属性
#[derive(Refineable, Clone, Debug, PartialEq)]
#[refineable(Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TextStyle {
    /// 文本的颜色
    pub color: Hsla,

    /// 要使用的字体系列
    pub font_family: SharedString,

    /// 要使用的字体特性
    pub font_features: FontFeatures,

    /// 要使用的后备字体
    pub font_fallbacks: Option<FontFallbacks>,

    /// 要使用的字体大小，以像素或 rem 为单位。
    pub font_size: AbsoluteLength,

    /// 要使用的行高，以像素或分数为单位
    pub line_height: DefiniteLength,

    /// 字体粗细，例如 bold
    pub font_weight: FontWeight,

    /// 字体样式，例如 italic
    pub font_style: FontStyle,

    /// 文本的背景颜色
    pub background_color: Option<Hsla>,

    /// 文本的下划线样式
    pub underline: Option<UnderlineStyle>,

    /// 文本的删除线样式
    pub strikethrough: Option<StrikethroughStyle>,

    /// 如何处理文本中的空白字符
    pub white_space: WhiteSpace,

    /// 如果文本溢出元素的宽度，则应截断文本
    pub text_overflow: Option<TextOverflow>,

    /// 文本应如何在元素内对齐
    pub text_align: TextAlign,

    /// 截断文本前显示的行数
    pub line_clamp: Option<usize>,
}

impl Default for TextStyle {
    fn default() -> Self {
        TextStyle {
            color: black(),
            // todo(linux) 使其可配置或选择更好的默认值
            font_family: ".SystemUIFont".into(),
            font_features: FontFeatures::default(),
            font_fallbacks: None,
            font_size: rems(1.).into(),
            line_height: phi(),
            font_weight: FontWeight::default(),
            font_style: FontStyle::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
            white_space: WhiteSpace::Normal,
            text_overflow: None,
            text_align: TextAlign::default(),
            line_clamp: None,
        }
    }
}

impl TextStyle {
    /// 创建应用给定高亮的新文本样式。
    pub fn highlight(mut self, style: impl Into<HighlightStyle>) -> Self {
        let style = style.into();
        if let Some(weight) = style.font_weight {
            self.font_weight = weight;
        }
        if let Some(style) = style.font_style {
            self.font_style = style;
        }

        if let Some(color) = style.color {
            self.color = self.color.blend(color);
        }

        if let Some(factor) = style.fade_out {
            self.color.fade_out(factor);
        }

        if let Some(background_color) = style.background_color {
            self.background_color = Some(background_color);
        }

        if let Some(underline) = style.underline {
            self.underline = Some(underline);
        }

        if let Some(strikethrough) = style.strikethrough {
            self.strikethrough = Some(strikethrough);
        }

        self
    }

    /// 获取为此文本样式配置的字体。
    pub fn font(&self) -> Font {
        Font {
            family: self.font_family.clone(),
            features: self.font_features.clone(),
            fallbacks: self.font_fallbacks.clone(),
            weight: self.font_weight,
            style: self.font_style,
        }
    }

    /// 返回四舍五入的行高（以像素为单位）。
    pub fn line_height_in_pixels(&self, rem_size: Pixels) -> Pixels {
        self.line_height.to_pixels(self.font_size, rem_size).round()
    }

    /// 将此文本样式转换为给定文本长度的 [`TextRun`]。
    ///
    /// 字号不在这里给出：同一个 `TextStyle` 可能被用在基准字号不同的行里，
    /// 需要逐段字号的调用方（如输入框）直接给 `TextRun::font_size` 赋值。
    pub fn to_run(&self, len: usize) -> TextRun {
        TextRun {
            font_size: None,
            len,
            font: Font {
                family: self.font_family.clone(),
                features: self.font_features.clone(),
                fallbacks: self.font_fallbacks.clone(),
                weight: self.font_weight,
                style: self.font_style,
            },
            color: self.color,
            background_color: self.background_color,
            underline: self.underline,
            strikethrough: self.strikethrough,
        }
    }
}

/// 高亮样式，类似于 `TextStyle`，但适用于单一字体、
/// 统一大小和间距的文本。
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct HighlightStyle {
    /// 文本的颜色
    pub color: Option<Hsla>,

    /// 字体粗细，例如 bold
    pub font_weight: Option<FontWeight>,

    /// 字体样式，例如 italic
    pub font_style: Option<FontStyle>,

    /// 字号的像素值；`None` 表示沿用所在行基准字号。
    ///
    /// 用于输入框等需要逐片段字号的场景（Word 里一行内几个字放大）。
    pub font_size: Option<Pixels>,

    /// 文本的背景颜色
    pub background_color: Option<Hsla>,

    /// 文本的下划线样式
    pub underline: Option<UnderlineStyle>,

    /// 文本的删除线样式
    pub strikethrough: Option<StrikethroughStyle>,

    /// 类似于 CSS 的 `opacity` 属性，这将使文本变得不那么鲜艳。
    pub fade_out: Option<f32>,
}

impl Eq for HighlightStyle {}

impl Hash for HighlightStyle {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.color.hash(state);
        self.font_weight.hash(state);
        self.font_style.hash(state);
        state.write_u32(u32::from_be_bytes(
            self.font_size
                .map(|f| f.0.to_be_bytes())
                .unwrap_or_default(),
        ));
        self.background_color.hash(state);
        self.underline.hash(state);
        self.strikethrough.hash(state);
        state.write_u32(u32::from_be_bytes(
            self.fade_out.map(|f| f.to_be_bytes()).unwrap_or_default(),
        ));
    }
}

impl Style {
    /// 如果样式可见且背景不透明则返回 true。
    pub fn has_opaque_background(&self) -> bool {
        self.background
            .as_ref()
            .is_some_and(|fill| fill.color().is_some_and(|color| !color.is_transparent()))
    }

    /// 获取此元素样式中的文本样式。
    pub fn text_style(&self) -> Option<&TextStyleRefinement> {
        if self.text.is_some() {
            Some(&self.text)
        } else {
            None
        }
    }

    /// 获取此元素样式的内容掩码，基于给定的边界。
    /// 如果元素不隐藏其溢出，则将返回 `None`。
    pub fn overflow_mask(
        &self,
        bounds: Bounds<Pixels>,
        rem_size: Pixels,
    ) -> Option<ContentMask<Pixels>> {
        match self.overflow {
            Point {
                x: Overflow::Visible,
                y: Overflow::Visible,
            } => None,
            _ => {
                let mut min = bounds.origin;
                let mut max = bounds.bottom_right();

                if self
                    .border_color
                    .is_some_and(|color| !color.is_transparent())
                {
                    min.x += self.border_widths.left.to_pixels(rem_size);
                    max.x -= self.border_widths.right.to_pixels(rem_size);
                    min.y += self.border_widths.top.to_pixels(rem_size);
                    max.y -= self.border_widths.bottom.to_pixels(rem_size);
                }

                let bounds = match (
                    self.overflow.x == Overflow::Visible,
                    self.overflow.y == Overflow::Visible,
                ) {
                    // x and y both visible
                    (true, true) => return None,
                    // x visible, y hidden
                    (true, false) => Bounds::from_corners(
                        point(min.x, bounds.origin.y),
                        point(max.x, bounds.bottom_right().y),
                    ),
                    // x hidden, y visible
                    (false, true) => Bounds::from_corners(
                        point(bounds.origin.x, min.y),
                        point(bounds.bottom_right().x, max.y),
                    ),
                    // both hidden
                    (false, false) => Bounds::from_corners(min, max),
                };

                Some(ContentMask { bounds })
            }
        }
    }

    /// 根据 `rotate`、`scale`、`transform_origin` 计算围绕元素变换原点的仿射变换
    /// （逻辑像素空间，先缩放再旋转）。三者均为默认时返回 `None`，表示无需包裹子树。
    pub fn transform_matrix(&self, bounds: Bounds<Pixels>) -> Option<TransformationMatrix> {
        const EPSILON: f32 = 1e-6;
        let rotate = self.rotate.unwrap_or(0.0);
        let scale = self.scale.unwrap_or_else(|| point(1.0, 1.0));
        if rotate.abs() < EPSILON
            && (scale.x - 1.0).abs() < EPSILON
            && (scale.y - 1.0).abs() < EPSILON
        {
            return None;
        }
        let origin_ratio = self.transform_origin.unwrap_or_else(|| point(0.5, 0.5));
        let origin = Point::new(
            bounds.origin.x + bounds.size.width * origin_ratio.x,
            bounds.origin.y + bounds.size.height * origin_ratio.y,
        );
        Some(TransformationMatrix::around(
            origin,
            Radians(rotate),
            size(scale.x, scale.y),
        ))
    }

    /// 使用此样式绘制元素的背景。
    pub fn paint(
        &self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
        continuation: impl FnOnce(&mut Window, &mut App),
    ) {
        #[cfg(debug_assertions)]
        if self.debug_below {
            cx.set_global(DebugBelow)
        }

        #[cfg(debug_assertions)]
        if self.debug || cx.has_global::<DebugBelow>() {
            window.paint_quad(crate::outline(bounds, crate::red(), BorderStyle::default()));
        }

        let rem_size = window.rem_size();
        let corner_radii = self
            .corner_radii
            .to_pixels(rem_size)
            .clamp_radii_for_quad_size(bounds.size);

        window.paint_drop_shadows(bounds, corner_radii, &self.box_shadow);

        let background_color = self.background.as_ref().and_then(Fill::color);
        if background_color.is_some_and(|color| !color.is_transparent()) {
            let mut border_color = match background_color {
                Some(color) => match color.tag {
                    BackgroundTag::Solid
                    | BackgroundTag::PatternSlash
                    | BackgroundTag::Checkerboard => color.solid,

                    BackgroundTag::LinearGradient
                    | BackgroundTag::RadialGradient
                    | BackgroundTag::ConicGradient => color
                        .colors
                        .first()
                        .map(|stop| stop.color)
                        .unwrap_or_default(),
                },
                None => Hsla::default(),
            };
            border_color.a = 0.;
            let bg_quad = quad(
                bounds,
                corner_radii,
                background_color.unwrap_or_default(),
                Edges::default(),
                border_color,
                self.border_style,
            );
            window.paint_quad(bg_quad);
        }

        window.paint_inset_shadows(bounds, corner_radii, &self.box_shadow);

        continuation(window, cx);

        if self.is_border_visible() {
            let border_widths = self.border_widths.to_pixels(rem_size);
            let max_border_width = border_widths.max();
            let max_corner_radius = corner_radii.max();

            let top_bounds = Bounds::from_corners(
                bounds.origin,
                bounds.top_right() + point(Pixels::ZERO, max_border_width.max(max_corner_radius)),
            );
            let bottom_bounds = Bounds::from_corners(
                bounds.bottom_left() - point(Pixels::ZERO, max_border_width.max(max_corner_radius)),
                bounds.bottom_right(),
            );
            let left_bounds = Bounds::from_corners(
                top_bounds.bottom_left(),
                bottom_bounds.origin + point(max_border_width, Pixels::ZERO),
            );
            let right_bounds = Bounds::from_corners(
                top_bounds.bottom_right() - point(max_border_width, Pixels::ZERO),
                bottom_bounds.top_right(),
            );

            let mut background = self.border_color.unwrap_or_default();
            background.a = 0.;
            let quad = quad(
                bounds,
                corner_radii,
                background,
                border_widths,
                self.border_color.unwrap_or_default(),
                self.border_style,
            );

            window.with_content_mask(Some(ContentMask { bounds: top_bounds }), |window| {
                window.paint_quad(quad.clone());
            });
            window.with_content_mask(
                Some(ContentMask {
                    bounds: right_bounds,
                }),
                |window| window.paint_quad(quad.clone()),
            );
            window.with_content_mask(
                Some(ContentMask {
                    bounds: bottom_bounds,
                }),
                |window| {
                    window.paint_quad(quad.clone());
                },
            );
            window.with_content_mask(
                Some(ContentMask {
                    bounds: left_bounds,
                }),
                |window| {
                    window.paint_quad(quad);
                },
            );
        }

        #[cfg(debug_assertions)]
        if self.debug_below {
            cx.remove_global::<DebugBelow>();
        }
    }

    fn is_border_visible(&self) -> bool {
        self.border_color
            .is_some_and(|color| !color.is_transparent())
            && self.border_widths.any(|length| !length.is_zero())
    }
}

impl Default for Style {
    fn default() -> Self {
        Style {
            display: Display::Block,
            visibility: Visibility::Visible,
            overflow: Point {
                x: Overflow::Visible,
                y: Overflow::Visible,
            },
            allow_concurrent_scroll: false,
            restrict_scroll_to_axis: false,
            scrollbar_width: AbsoluteLength::default(),
            position: Position::Relative,
            inset: Edges::auto(),
            margin: Edges::<Length>::zero(),
            padding: Edges::<DefiniteLength>::zero(),
            border_widths: Edges::<AbsoluteLength>::zero(),
            size: Size::auto(),
            min_size: Size::auto(),
            max_size: Size::auto(),
            aspect_ratio: None,
            gap: Size::default(),
            // Alignment
            align_items: None,
            align_self: None,
            align_content: None,
            justify_content: None,
            // Flexbox
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::NoWrap,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: Length::Auto,
            background: None,
            border_color: None,
            border_style: BorderStyle::default(),
            corner_radii: Corners::default(),
            continuous_corners: false,
            box_shadow: Default::default(),
            text: TextStyleRefinement::default(),
            mouse_cursor: None,
            opacity: None,
            blend_mode: None,
            rotate: None,
            scale: None,
            transform_origin: None,
            z_index: None,
            grid_rows: None,
            grid_cols: None,
            grid_location: None,

            #[cfg(debug_assertions)]
            debug: false,
            #[cfg(debug_assertions)]
            debug_below: false,
        }
    }
}

/// 可以应用于下划线的属性。
#[derive(
    Refineable, Copy, Clone, Default, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct UnderlineStyle {
    /// 下划线的粗细。
    pub thickness: Pixels,

    /// 下划线的颜色。
    pub color: Option<Hsla>,

    /// 下划线是否应为波浪形，类似拼写检查器中的样式。
    pub wavy: bool,
}

/// 可以应用于删除线的属性。
#[derive(
    Refineable, Copy, Clone, Default, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct StrikethroughStyle {
    /// 删除线的粗细。
    pub thickness: Pixels,

    /// 删除线的颜色。
    pub color: Option<Hsla>,
}

/// 可以应用于形状的填充类型。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub enum Fill {
    /// 纯色填充。
    Color(Background),
}

impl Fill {
    /// 如果这是纯色填充，则将其解包为纯色。
    ///
    /// 如果填充不是纯色，则此方法返回 `None`。
    pub fn color(&self) -> Option<Background> {
        match self {
            Fill::Color(color) => Some(*color),
        }
    }
}

impl Default for Fill {
    fn default() -> Self {
        Self::Color(Background::default())
    }
}

impl From<Hsla> for Fill {
    fn from(color: Hsla) -> Self {
        Self::Color(color.into())
    }
}

impl From<Rgba> for Fill {
    fn from(color: Rgba) -> Self {
        Self::Color(color.into())
    }
}

impl From<Background> for Fill {
    fn from(background: Background) -> Self {
        Self::Color(background)
    }
}

impl From<TextStyle> for HighlightStyle {
    fn from(other: TextStyle) -> Self {
        Self::from(&other)
    }
}

impl From<&TextStyle> for HighlightStyle {
    fn from(other: &TextStyle) -> Self {
        Self {
            color: Some(other.color),
            font_weight: Some(other.font_weight),
            font_style: Some(other.font_style),
            font_size: match other.font_size {
                AbsoluteLength::Pixels(size) => Some(size),
                AbsoluteLength::Rems(_) => None,
            },
            background_color: other.background_color,
            underline: other.underline,
            strikethrough: other.strikethrough,
            fade_out: None,
        }
    }
}

impl HighlightStyle {
    /// 创建仅包含颜色的高亮样式
    pub fn color(color: Hsla) -> Self {
        Self {
            color: Some(color),
            ..Default::default()
        }
    }
    /// 将此高亮样式与另一个混合。
    /// 非连续属性（如 font_weight 和 font_style）将被覆盖。
    #[must_use]
    pub fn highlight(self, other: HighlightStyle) -> Self {
        Self {
            color: other
                .color
                .map(|other_color| {
                    if let Some(color) = self.color {
                        color.blend(other_color)
                    } else {
                        other_color
                    }
                })
                .or(self.color),
            font_weight: other.font_weight.or(self.font_weight),
            font_style: other.font_style.or(self.font_style),
            font_size: other.font_size.or(self.font_size),
            background_color: other.background_color.or(self.background_color),
            underline: other.underline.or(self.underline),
            strikethrough: other.strikethrough.or(self.strikethrough),
            fade_out: other
                .fade_out
                .map(|source_fade| {
                    self.fade_out
                        .map(|dest_fade| (dest_fade * (1. + source_fade)).clamp(0., 1.))
                        .unwrap_or(source_fade)
                })
                .or(self.fade_out),
        }
    }
}

impl From<Hsla> for HighlightStyle {
    fn from(color: Hsla) -> Self {
        Self {
            color: Some(color),
            ..Default::default()
        }
    }
}

impl From<FontWeight> for HighlightStyle {
    fn from(font_weight: FontWeight) -> Self {
        Self {
            font_weight: Some(font_weight),
            ..Default::default()
        }
    }
}

impl From<FontStyle> for HighlightStyle {
    fn from(font_style: FontStyle) -> Self {
        Self {
            font_style: Some(font_style),
            ..Default::default()
        }
    }
}

impl From<Rgba> for HighlightStyle {
    fn from(color: Rgba) -> Self {
        Self {
            color: Some(color.into()),
            ..Default::default()
        }
    }
}

/// 组合并合并两个迭代器中的高亮和范围。
pub fn combine_highlights(
    a: impl IntoIterator<Item = (Range<usize>, HighlightStyle)>,
    b: impl IntoIterator<Item = (Range<usize>, HighlightStyle)>,
) -> impl Iterator<Item = (Range<usize>, HighlightStyle)> {
    let mut endpoints = Vec::new();
    let mut highlights = Vec::new();
    for (range, highlight) in a.into_iter().chain(b) {
        if !range.is_empty() {
            let highlight_id = highlights.len();
            endpoints.push((range.start, highlight_id, true));
            endpoints.push((range.end, highlight_id, false));
            highlights.push(highlight);
        }
    }
    endpoints.sort_unstable_by_key(|(position, _, _)| *position);
    let mut endpoints = endpoints.into_iter().peekable();

    let mut active_styles = HashSet::default();
    let mut ix = 0;
    iter::from_fn(move || {
        while let Some((endpoint_ix, highlight_id, is_start)) = endpoints.peek() {
            let prev_index = mem::replace(&mut ix, *endpoint_ix);
            if ix > prev_index && !active_styles.is_empty() {
                let current_style = active_styles
                    .iter()
                    .fold(HighlightStyle::default(), |acc, highlight_id| {
                        acc.highlight(highlights[*highlight_id])
                    });
                return Some((prev_index..ix, current_style));
            }

            if *is_start {
                active_styles.insert(*highlight_id);
            } else {
                active_styles.remove(highlight_id);
            }
            endpoints.next();
        }
        None
    })
}

/// 用于控制子节点的对齐方式。
/// 对于 Flexbox，控制交叉轴中的对齐
/// 对于 Grid，控制块轴中的对齐
///
/// [MDN](https://developer.mozilla.org/en-US/docs/Web/CSS/align-items)
#[derive(Copy, Clone, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
// Copy of taffy::style type of the same name, to derive JsonSchema.
pub enum AlignItems {
    /// 项目打包到轴的起始位置
    Start,
    /// 项目打包到轴的末尾
    End,
    /// 项目打包到相对于 flex 的轴的起始位置。
    ///
    /// 对于 flex_direction 为 RowReverse 或 ColumnReverse 的 flex 容器，这等效于 End。在所有其他情况下，它等效于 Start。
    FlexStart,
    /// 项目打包到相对于 flex 的轴的末尾。
    ///
    /// 对于 flex_direction 为 RowReverse 或 ColumnReverse 的 flex 容器，这等效于 Start。在所有其他情况下，它等效于 End。
    FlexEnd,
    /// 项目沿交叉轴中心打包
    Center,
    /// 项目对齐使其基线对齐
    Baseline,
    /// 拉伸以填充容器
    Stretch,
}
/// 用于控制如何对齐子节点。
/// 不适用于 Flexbox，如果在 flex 容器上指定将被忽略
/// 对于 Grid，它控制内联轴中的对齐
///
/// [MDN](https://developer.mozilla.org/en-US/docs/Web/CSS/justify-items)
pub type JustifyItems = AlignItems;
/// 用于控制如何对齐指定的节点。
/// 覆盖父节点的 `AlignItems` 属性。
/// 对于 Flexbox，它控制交叉轴中的对齐
/// 对于 Grid，它控制块轴中的对齐
///
/// [MDN](https://developer.mozilla.org/en-US/docs/Web/CSS/align-self)
pub type AlignSelf = AlignItems;
/// 用于控制如何对齐指定的节点。
/// 覆盖父节点的 `JustifyItems` 属性。
/// 不适用于 Flexbox，如果在 flex 子项上指定将被忽略
/// 对于 Grid，它控制内联轴中的对齐
///
/// [MDN](https://developer.mozilla.org/en-US/docs/Web/CSS/justify-self)
pub type JustifySelf = AlignItems;

/// 设置内容之间和周围的空间分布
/// 对于 Flexbox，它控制交叉轴中的对齐
/// 对于 Grid，它控制块轴中的对齐
///
/// [MDN](https://developer.mozilla.org/en-US/docs/Web/CSS/align-content)
#[derive(Copy, Clone, PartialEq, Eq, Debug, Serialize, Deserialize, JsonSchema)]
// 复制同名的 taffy::style 类型，以派生 JsonSchema。
pub enum AlignContent {
    /// 项目打包到轴的起始位置
    Start,
    /// 项目打包到轴的末尾
    End,
    /// 项目打包到相对于 flex 的轴的起始位置。
    ///
    /// 对于 flex_direction 为 RowReverse 或 ColumnReverse 的 flex 容器，这等效于 End。在所有其他情况下，它等效于 Start。
    FlexStart,
    /// 项目打包到相对于 flex 的轴的末尾。
    ///
    /// 对于 flex_direction 为 RowReverse 或 ColumnReverse 的 flex 容器，这等效于 Start。在所有其他情况下，它等效于 End。
    FlexEnd,
    /// 项目沿轴中心居中
    Center,
    /// 项目拉伸以填充容器
    Stretch,
    /// 第一个和最后一个项目与容器边缘对齐（无间隙）
    /// 项目之间的间隙均匀分布。
    SpaceBetween,
    /// 第一个和最后一个项目之间的间隙与项目之间的间隙完全相同。
    /// 间隙均匀分布
    SpaceEvenly,
    /// 第一个和最后一个项目之间的间隙恰好是项目之间间隙的一半。
    /// 间隙按这些比例均匀分布。
    SpaceAround,
}

/// 设置内容之间和周围的空间分布
/// 对于 Flexbox，它控制主轴中的对齐
/// 对于 Grid，它控制内联轴中的对齐
///
/// [MDN](https://developer.mozilla.org/en-US/docs/Web/CSS/justify-content)
pub type JustifyContent = AlignContent;

/// 设置此节点子项使用的布局
///
/// 默认值取决于启用的功能标志。优先级顺序为：Flex、Grid、Block、None。
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize, JsonSchema)]
// 复制同名的 taffy::style 类型，以派生 JsonSchema。
pub enum Display {
    /// 子项将遵循块布局算法
    Block,
    /// 子项将遵循 flexbox 布局算法
    #[default]
    Flex,
    /// 子项将遵循 CSS Grid 布局算法
    Grid,
    /// 子项将不进行布局，并将遵循绝对定位
    None,
}

/// 控制 flex 项目是否强制放在一行或可以换行到多行。
///
/// 默认值为 [`FlexWrap::NoWrap`]
///
/// [规范](https://www.w3.org/TR/css-flexbox-1/#flex-wrap-property)
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize, JsonSchema)]
// 复制同名的 taffy::style 类型，以派生 JsonSchema。
pub enum FlexWrap {
    /// 项目不会换行并保持在单行上
    #[default]
    NoWrap,
    /// 项目将根据此项目的 [`FlexDirection`] 换行
    Wrap,
    /// 项目将以与此项目的 [`FlexDirection`] 相反的方向换行
    WrapReverse,
}

/// flexbox 布局主轴的方向。
///
/// 总是有两个垂直的布局轴：主（或主要）和交叉（或次要）。
/// 添加项目将导致它们沿主轴彼此相邻定位。
/// 通过在整个树中变化此值，你可以创建复杂的轴对齐布局。
///
/// 项目始终相对于交叉轴对齐，并相对于主轴对齐。
///
/// 默认行为是 [`FlexDirection::Row`]。
///
/// [规范](https://www.w3.org/TR/css-flexbox-1/#flex-direction-property)
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize, JsonSchema)]
// 复制同名的 taffy::style 类型，以派生 JsonSchema。
pub enum FlexDirection {
    /// 定义 +x 为主轴
    ///
    /// 项目将从左到右添加到行中。
    #[default]
    Row,
    /// 定义 +y 为主轴
    ///
    /// 项目将从上到下添加到列中。
    Column,
    /// 定义 -x 为主轴
    ///
    /// 项目将从右到左添加到行中。
    RowReverse,
    /// 定义 -y 为主轴
    ///
    /// 项目将从下到上添加到列中。
    ColumnReverse,
}

/// 子元素溢出容器时如何影响布局
///
/// 在 CSS 中，此属性的主要效果是控制溢出父容器的内容是否应
/// 仍然显示、被裁剪或触发容器成为滚动容器。但它也对布局有次要影响，
/// 主要的是：
///
///   - 具有非 `Visible` 溢出的 Flexbox/CSS Grid 项目的自动最小大小为 `0` 而不是基于内容
///   - `Overflow::Scroll` 节点在布局中为滚动条保留空间（宽度由 `scrollbar_width` 属性控制）
///
/// 在 Taffy 中，我们仅实现与布局相关的次要效果，因为我们不关心绘制/绘画。为
/// 滚动条保留的空间量由 `scrollbar_width` 属性控制。如果这是 `0`，则 `Scroll` 的行为与 `Hidden` 相同。
///
/// <https://developer.mozilla.org/en-US/docs/Web/CSS/overflow>
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize, JsonSchema)]
// 复制同名的 taffy::style 类型，以派生 JsonSchema。
pub enum Overflow {
    /// 此节点作为 flexbox/grid 项目的自动最小大小应基于其内容的大小。
    /// 溢出此节点的内容*应*贡献到其父节点的滚动区域。
    #[default]
    Visible,
    /// 此节点作为 flexbox/grid 项目的自动最小大小应基于其内容的大小。
    /// 溢出此节点的内容*不应*贡献到其父节点的滚动区域。
    Clip,
    /// 此节点作为 flexbox/grid 项目的自动最小大小应为 `0`。
    /// 溢出此节点的内容*不应*贡献到其父节点的滚动区域。
    Hidden,
    /// 此节点作为 flexbox/grid 项目的自动最小大小应为 `0`。此外，应保留空间
    /// 用于滚动条。保留的空间量由 `scrollbar_width` 属性控制。
    /// 溢出此节点的内容*不应*贡献到其父节点的滚动区域。
    Scroll,
}

/// 此项目的定位策略。
///
/// 这控制 [`Style::position`] 字段的原点如何确定，
/// 以及项目是否将由 flexbox 的布局算法控制。
///
/// 警告：此枚举遵循 [CSS 的 `position` 属性](https://developer.mozilla.org/en-US/docs/Web/CSS/position) 的行为，
/// 这可能不直观。
///
/// [`Position::Relative`] 是默认值，与 CSS 中的默认行为相反。
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize, JsonSchema)]
// 复制同名的 taffy::style 类型，以派生 JsonSchema。
pub enum Position {
    /// 偏移量相对于布局算法给出的最终位置计算。
    /// 偏移量不影响任何其他项目的位置；它们实际上是在最后应用的校正因子。
    #[default]
    Relative,
    /// 偏移量相对于此项目最近定位的祖先计算（如果有）。
    /// 否则，它相对于原点放置。
    /// 页面布局中不为项目创建空间，其大小也不会改变。
    ///
    /// 警告：要完全退出布局，你必须在 [`Style`] 对象上使用 [`Display::None`]。
    Absolute,
}

impl From<AlignItems> for taffy::style::AlignItems {
    fn from(value: AlignItems) -> Self {
        match value {
            AlignItems::Start => Self::START,
            AlignItems::End => Self::END,
            AlignItems::FlexStart => Self::FLEX_START,
            AlignItems::FlexEnd => Self::FLEX_END,
            AlignItems::Center => Self::CENTER,
            AlignItems::Baseline => Self::BASELINE,
            AlignItems::Stretch => Self::STRETCH,
        }
    }
}

impl From<AlignContent> for taffy::style::AlignContent {
    fn from(value: AlignContent) -> Self {
        match value {
            AlignContent::Start => Self::START,
            AlignContent::End => Self::END,
            AlignContent::FlexStart => Self::FLEX_START,
            AlignContent::FlexEnd => Self::FLEX_END,
            AlignContent::Center => Self::CENTER,
            AlignContent::Stretch => Self::STRETCH,
            AlignContent::SpaceBetween => Self::SPACE_BETWEEN,
            AlignContent::SpaceEvenly => Self::SPACE_EVENLY,
            AlignContent::SpaceAround => Self::SPACE_AROUND,
        }
    }
}

impl From<Display> for taffy::style::Display {
    fn from(value: Display) -> Self {
        match value {
            Display::Block => Self::Block,
            Display::Flex => Self::Flex,
            Display::Grid => Self::Grid,
            Display::None => Self::None,
        }
    }
}

impl From<FlexWrap> for taffy::style::FlexWrap {
    fn from(value: FlexWrap) -> Self {
        match value {
            FlexWrap::NoWrap => Self::NoWrap,
            FlexWrap::Wrap => Self::Wrap,
            FlexWrap::WrapReverse => Self::WrapReverse,
        }
    }
}

impl From<FlexDirection> for taffy::style::FlexDirection {
    fn from(value: FlexDirection) -> Self {
        match value {
            FlexDirection::Row => Self::Row,
            FlexDirection::Column => Self::Column,
            FlexDirection::RowReverse => Self::RowReverse,
            FlexDirection::ColumnReverse => Self::ColumnReverse,
        }
    }
}

impl From<Overflow> for taffy::style::Overflow {
    fn from(value: Overflow) -> Self {
        match value {
            Overflow::Visible => Self::Visible,
            Overflow::Clip => Self::Clip,
            Overflow::Hidden => Self::Hidden,
            Overflow::Scroll => Self::Scroll,
        }
    }
}

impl From<Position> for taffy::style::Position {
    fn from(value: Position) -> Self {
        match value {
            Position::Relative => Self::Relative,
            Position::Absolute => Self::Absolute,
        }
    }
}
