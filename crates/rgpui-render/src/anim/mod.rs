//! 关键帧动画时间轴：在核心动画原语之上提供可组合的轨道、事件与元素绑定。
//!
//! 核心 `rgpui` 已有 `Animation`（时间驱动）、`animation::easings`、
//! `animation::Spring`（值驱动）与 `anim_timeline`（时间线编辑器）；本模块负责
//! 把它们串成**运行时时间轴**：多条类型化轨道（浮点 / 二维偏移 / 颜色）、
//! 段级缓动、Tween、序列/并行组合、时间轴事件，以及把采样结果绑定到任意
//! `IntoElement`（含 [`crate::SvgPath`] / [`crate::AnimatedSvg`] 与普通元素）。
//!
//! 边界：不做 SVG path 命令 morph（属于 P3 Lottie 管线）；路径参数（渐变角、
//! 描边宽度、发光强度、变换等）通过浮点/颜色/偏移轨道驱动。
//!
//! 示例：
//!
//! ```text
//! use std::time::Duration;
//! use rgpui::prelude::*;
//! use rgpui_render::anim::{Easing, Repeat, Timeline, TimelinePlayer, TrackId, Tween, Value};
//! use rgpui_render::SvgPath;
//!
//! let spin = Tween::new(TrackId(1), 0.0_f32, 360.0_f32, Duration::from_secs(2))
//!     .easing(Easing::from_fn(rgpui::ease_in_out_cubic))
//!     .into_timeline()
//!     .repeat(Repeat::Infinite);
//! let player = TimelinePlayer::new("spin", spin, move |frame| {
//!     SvgPath::new("M 50 0 L 100 100 L 0 100 Z")
//!         .transform(SvgTransform::default().rotation(frame.float(TrackId(1), 0.0)))
//! });
//! ```

mod player;
mod timeline;

pub use player::{TimelineBind, TimelinePlayer};
pub use timeline::{
    Easing, EventId, Frame, Keyframe, Repeat, Timeline, TimelineEvent, Track, TrackId, Tween, Value,
};
