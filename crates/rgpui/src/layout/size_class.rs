//! 按窗口可用宽度推导的布局档位。
//!
//! 判定一律基于 `Window::viewport_size()` 返回的**逻辑像素**，因此多窗口、
//! 分屏和浏览器缩放都会得到正确结果；不要用物理设备尺寸或 `IS_MOBILE` 做布局分支。

use crate::{Pixels, Size, Window, px};

/// 进入 medium 档位的窗口宽度（逻辑像素）。
pub const MEDIUM_BREAKPOINT: Pixels = px(600.0);

/// 进入 expanded 档位的窗口宽度（逻辑像素）。
pub const EXPANDED_BREAKPOINT: Pixels = px(840.0);

/// 窗口尺寸档位。
///
/// 断点取窗口可用宽度而非设备物理尺寸：同一个 app 在桌面窄窗口、
/// 分屏平板和缩放后的 WASM 页面里都应该得到同样的呈现。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum WindowSizeClass {
    /// 窄窗口：底部导航、单栏内容。
    #[default]
    Compact,
    /// 中等窗口：侧边 rail、内容仍保持单栏。
    Medium,
    /// 宽窗口：常驻抽屉 / 双栏内容。
    Expanded,
}

impl WindowSizeClass {
    /// 由窗口宽度推导档位。
    #[must_use]
    pub const fn from_width(width: Pixels) -> Self {
        if width.0 < MEDIUM_BREAKPOINT.0 {
            Self::Compact
        } else if width.0 < EXPANDED_BREAKPOINT.0 {
            Self::Medium
        } else {
            Self::Expanded
        }
    }

    /// 由逻辑尺寸推导档位，高度不参与判定。
    #[must_use]
    pub const fn from_size(size: Size<Pixels>) -> Self {
        Self::from_width(size.width)
    }

    /// 由当前窗口推导档位。
    #[must_use]
    pub fn from_window(window: &Window) -> Self {
        Self::from_size(window.viewport_size())
    }

    /// 显式档位优先于窗口推导（移动端横屏仍保留手机布局时用）。
    #[must_use]
    pub const fn resolve(override_class: Option<Self>, actual: Self) -> Self {
        match override_class {
            Some(class) => class,
            None => actual,
        }
    }

    /// 是否为窄窗口。
    #[must_use]
    pub const fn is_compact(self) -> bool {
        matches!(self, Self::Compact)
    }

    /// 是否为中等窗口。
    #[must_use]
    pub const fn is_medium(self) -> bool {
        matches!(self, Self::Medium)
    }

    /// 是否为宽窗口。
    #[must_use]
    pub const fn is_expanded(self) -> bool {
        matches!(self, Self::Expanded)
    }

    /// 对应的一栏内容推荐最大宽度。
    ///
    /// 宽屏上不让正文无限拉宽；组件可用它给内容区设 `max_w`。
    #[must_use]
    pub const fn content_max_width(self) -> Pixels {
        match self {
            Self::Compact => px(f32::MAX),
            Self::Medium => px(720.0),
            Self::Expanded => px(960.0),
        }
    }

    /// 当前档位对应的呈现形态。
    #[must_use]
    pub const fn form_factor(self) -> FormFactor {
        match self {
            Self::Compact => FormFactor::Handset,
            Self::Medium => FormFactor::Tablet,
            Self::Expanded => FormFactor::Desktop,
        }
    }
}

/// 窗口当前的呈现形态。
///
/// 这是由尺寸档位推导出来的**布局形态**，不是物理设备类型：
/// 桌面窄窗口同样是 `Handset` 形态，宽屏平板同样是 `Desktop` 形态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FormFactor {
    /// 窄窗口形态。
    #[default]
    Handset,
    /// 中等窗口形态。
    Tablet,
    /// 宽窗口形态。
    Desktop,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breakpoints_are_inclusive_on_the_upper_side() {
        assert_eq!(
            WindowSizeClass::from_width(px(599.0)),
            WindowSizeClass::Compact
        );
        assert_eq!(
            WindowSizeClass::from_width(px(600.0)),
            WindowSizeClass::Medium
        );
        assert_eq!(
            WindowSizeClass::from_width(px(839.0)),
            WindowSizeClass::Medium
        );
        assert_eq!(
            WindowSizeClass::from_width(px(840.0)),
            WindowSizeClass::Expanded
        );
    }

    #[test]
    fn from_size_ignores_height() {
        let compact = Size {
            width: px(400.0),
            height: px(1200.0),
        };
        let expanded = Size {
            width: px(1024.0),
            height: px(400.0),
        };
        assert_eq!(
            WindowSizeClass::from_size(compact),
            WindowSizeClass::Compact
        );
        assert_eq!(
            WindowSizeClass::from_size(expanded),
            WindowSizeClass::Expanded
        );
    }

    /// 移动端横屏/分屏可显式锁定 Compact，避免 `AppShell` 按宽度切到 rail。
    #[test]
    fn explicit_class_overrides_window_width() {
        assert_eq!(
            WindowSizeClass::resolve(Some(WindowSizeClass::Compact), WindowSizeClass::Expanded),
            WindowSizeClass::Compact
        );
        assert_eq!(
            WindowSizeClass::resolve(None, WindowSizeClass::Medium),
            WindowSizeClass::Medium
        );
    }

    #[test]
    fn predicates_and_form_factor_follow_class() {
        let compact = WindowSizeClass::Compact;
        assert!(compact.is_compact());
        assert!(!compact.is_medium());
        assert!(!compact.is_expanded());
        assert_eq!(compact.form_factor(), FormFactor::Handset);

        let expanded = WindowSizeClass::Expanded;
        assert!(expanded.is_expanded());
        assert_eq!(expanded.form_factor(), FormFactor::Desktop);
        assert_eq!(expanded.content_max_width(), px(960.0));
    }
}
