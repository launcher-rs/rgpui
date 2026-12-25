//! Lottie JSON 子集管线（Phase 1/2/3）：解析、关键帧求值、核心路径绘制与 `SvgPath` 输出。
//!
//! 复用 `serde_json` 与核心 `PathBuilder` / `Window::paint_path` / 文本系统：
//!
//! - [`LottieComposition`] 解析合成、资源表、字体表、图层与形状组；
//! - 支持形状层 / 纯色层 / 空层 / 预合成层 / 图片层 / 文本层，图层父子变换、遮罩、
//!   混合模式与图层效果，贝塞尔路径、椭圆 / 矩形 / 星形、纯色与渐变填充与描边、
//!   虚线描边（含动画偏移）、修剪路径、重复器、圆角、关键帧缓动与空间切线；
//! - [`LottieFrame::paint`] / [`LottieFrame::paint_with_app`] 输出核心 `paint_path`、
//!   `paint_image` 与排版文本；[`LottieFrame::to_svg_paths`] 输出
//!   [`SvgPath`](crate::svg::SvgPath) 元素列表；
//! - [`LottiePlayer`] 提供无系统时钟的确定性播放状态，[`LottieView`] 接入元素树；
//! - 可选 `lottie-raster` feature 用 `tiny-skia` 与 [`fx`] 合成图层遮罩、效果与混合模式。
//!
//! 属性表达式子集（算术、条件、`Math.*`、`linear`/`ease`/`clamp`、`wiggle`、`loopOut`、
//! `valueAtTime`、`thisComp.*`、路径表达式 `createPath` / `value.vertices` 等，以及分离维度
//! 位置的 x/y 独立属性与文本层源文本 `t.d` 的表达式）在解析期编译、按合成帧率与上下文
//! 确定性求值，失败时回退关键帧。
//!
//! 暂不支持：虚线描边的实时 dash 动画以外的描边效果、顶点数变化路径的逐点
//! 形变（按缓动进度确定性切帧回退）；未知形状项会静默跳过，不影响其它层求值。

mod ease;
mod eval;
mod expr;
mod fx;
mod geom;
mod model;
#[cfg(feature = "lottie-raster")]
mod raster;
mod render;

pub use ease::cubic_bezier_ease;
pub use eval::{
    LottieEffectDraw, LottieFrame, LottieImageDraw, LottieLayerFrame, LottieMaskDraw, LottieShape,
    LottieStrokeStyle, LottieTextDraw, decode_embedded_base64,
};
pub use expr::LottieEvalContext;
pub use fx::{
    apply_effects, blend_straight, box_blur_rgba, composite_premultiplied, drop_shadow_rgba,
    fill_rgba, premultiply, unpremultiply,
};
pub use geom::{CubicSegment, LottieAffine, LottieBezierPath, LottieSubpath};
pub use model::{
    BezierEase, LottieAsset, LottieBlendMode, LottieComposition, LottieDash, LottieEffect,
    LottieError, LottieFont, LottieGradient, LottieGradientStop, LottieKeyframe, LottieLayer,
    LottieLayerKind, LottieMask, LottieMaskMode, LottiePathData, LottieProperty, LottieShapeItem,
    LottieTextDocument, LottieTransform, LottieValue, parse_property,
};
pub use render::{LottieImageResolver, LottiePlayer, LottieView};

#[cfg(feature = "lottie-raster")]
pub use raster::decode_lottie_image;
