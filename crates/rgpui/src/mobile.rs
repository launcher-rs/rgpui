//! 移动端交互约束（1.9.0）：最小点击目标、无 hover 的替代通道、滚动条常隐。
//!
//! 桌面与触摸的差异收敛在这里，组件只查常量/调 helper，不再各自散 `#[cfg]`。
//! 判定一律编译期完成（`IS_MOBILE` / `HAS_HOVER` 是 `const`），移动端与桌面端
//! 都零运行时开销。
//!
//! 设计口径见 `docs/rgpui-book` 的「触摸优先约束」章节。

use crate::{Pixels, px};

/// 当前编译目标是否移动端（Android / iOS）。
pub const IS_MOBILE: bool = cfg!(any(target_os = "android", target_os = "ios"));

/// 当前目标是否存在指针悬停（触摸屏为 `false`）。
///
/// 移动端组件不能把关键信息只放在 `.hover(...)` 里：那里永远不触发，
/// 用户看不到。要么常显，要么走 `.on_click` / 长按。
pub const HAS_HOVER: bool = !IS_MOBILE;

/// 最小点击目标边长（逻辑像素）。
///
/// Material Design 建议 48dp、Apple HIG 建议 44pt，取两者的公共下限 44。
/// 触摸命中区小于它就会出现「看着点到了却没反应」。
pub const MIN_TAP_TARGET: f32 = 44.0;

/// 最小点击目标（`Pixels` 形式，直接喂给 `.min_h()` / `.min_w()`）。
#[must_use]
pub fn min_tap_target() -> Pixels {
    px(MIN_TAP_TARGET)
}

/// 是否启用移动端宽松间距（点击目标 + 文字行高一起放宽）。
#[must_use]
pub const fn relaxed_touch_layout() -> bool {
    IS_MOBILE
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 常量之间自洽：移动端没有 hover，桌面端有。
    #[test]
    fn hover_follows_mobile() {
        assert_eq!(HAS_HOVER, !IS_MOBILE);
    }

    /// 最小点击目标等于 HIG 下限。
    #[test]
    fn tap_target_matches_constant() {
        assert_eq!(f32::from(min_tap_target()), MIN_TAP_TARGET);
        assert!(MIN_TAP_TARGET >= 44.0);
    }
}
