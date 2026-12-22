//! # rgpui-render
//!
//! rgpui 生态的高级渲染扩展库：在 `rgpui` 的界面、布局与事件之上，提供基于 GPU 路径/着色器
//! 的高级视觉表现能力（矢量图形、SVG 特效、动画、视觉效果与未来的实时渲染）。
//!
//! 当前已落地的是 **矢量 SVG 特效层** [`svg`]：渐变填充/描边、轮廓发光、流光扫光与呼吸脉冲，
//! 全部走 rgpui 的 GPU 路径图元，任意分辨率保持锐利，不依赖 CPU 逐帧光栅化。
//! Shader、粒子、Lottie 等模块见仓库 `docs/rendering-effects-research.md` 的路线规划。

pub mod svg;

pub use svg::{AnimatedSvg, LinearGradientSpec};
