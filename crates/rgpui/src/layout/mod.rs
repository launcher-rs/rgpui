//! 多端自适应布局的基础判定。
//!
//! 这里只负责把「窗口当前有多大」换算成稳定档位，不关心物理设备类型。
//! 组件应按档位切换呈现，而不是按 Android / iOS / 桌面各写一套。

pub mod size_class;

pub use size_class::*;
