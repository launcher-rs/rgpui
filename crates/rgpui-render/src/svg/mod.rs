//! 矢量 SVG 特效层：独立于 `rgpui` 核心的增强渲染能力。
//!
//! 本模块完全构建在 `rgpui` 的公开绘制图元之上（`canvas`、`PathBuilder`、
//! `Window::paint_path`、`Background` 渐变与 `with_animation`），不依赖也不修改
//! `rgpui` 核心组件；特效的解析、画刷建模与动画编排都留在本 crate 内。
//!
//! - [`SvgPath`]：静态矢量路径元素，支持纯色/线性渐变填充与描边、轮廓发光；
//! - [`AnimatedSvg`]：在 `SvgPath` 之上的动画构建器，提供流光、发光呼吸与高光扫过；
//! - [`SvgGlow`]：发光配置（颜色、半径、强度）；
//! - [`LinearGradientSpec`] / [`SvgPaint`]：画刷模型。
//!
//! 示例：
//!
//! ```text
//! use std::time::Duration;
//! use rgpui::prelude::*;
//! use rgpui::{hsla, px};
//! use rgpui_render::{AnimatedSvg, LinearGradientSpec};
//!
//! AnimatedSvg::new(LOGO_R_PATH)
//!     .view_box(287.0, 330.0, 512.0, 461.0)
//!     .gradient(LinearGradientSpec::brand())
//!     .glow(hsla(0.6, 1.0, 0.6, 0.8), px(18.0))
//!     .flow()
//!     .pulse()
//!     .cycle(Duration::from_secs(4))
//!     .w(px(180.0))
//!     .h(px(160.0))
//! ```

mod animated;
mod paint;
mod renderer;

pub use animated::AnimatedSvg;
pub use paint::{LinearGradientSpec, SvgPaint};
pub use renderer::{SvgGlow, SvgPath};
