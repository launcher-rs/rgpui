//! 移动端交互约束（1.9.0）：最小点击目标、无 hover 的替代通道、滚动条常隐。
//!
//! 桌面与触摸的差异收敛在这里，组件只查常量/调 helper，不再各自散 `#[cfg]`。
//! 判定一律编译期完成（`IS_MOBILE` / `HAS_HOVER` 是 `const`），移动端与桌面端
//! 都零运行时开销。
//!
//! 设计口径见 `docs/rgpui-book` 的「触摸优先约束」章节。

use crate::{Pixels, PlatformInput, px};
use std::sync::atomic::{AtomicU8, Ordering};

/// 当前编译目标是否移动端（Android / iOS）。
pub const IS_MOBILE: bool = cfg!(any(target_os = "android", target_os = "ios"));

/// 当前目标是否存在指针悬停（触摸屏为 `false`）。
///
/// 移动端组件不能把关键信息只放在 `.hover(...)` 里：那里永远不触发，
/// 用户看不到。要么常显，要么走 `.on_click` / 长按。
///
/// 这是**编译期默认值**；运行期请用 [`last_input_modality`]，它同样覆盖
/// 桌面触屏、平板外接鼠标和 WASM 触摸。
pub const HAS_HOVER: bool = !IS_MOBILE;

/// 最小点击目标边长（逻辑像素）。
///
/// Material Design 建议 48dp、Apple HIG 建议 44pt，取两者的公共下限 44。
/// 触摸命中区小于它就会出现「看着点到了却没反应」。
pub const MIN_TAP_TARGET: f32 = 44.0;

/// 鼠标输入下的紧凑点击目标边长（逻辑像素）。
pub const POINTER_TAP_TARGET: f32 = 32.0;

/// 最近一次交互所用的输入形态。
///
/// 布局相关的判定用它，而不是编译期的 [`IS_MOBILE`] / [`HAS_HOVER`]：
/// 同一份代码可能先被鼠标操作（桌面），再被触摸操作（触屏笔记本、平板），
/// 命中区与悬停反馈都应随最近一次输入切换。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum InputModality {
    /// 鼠标 / 触控板。
    #[default]
    Mouse,
    /// 手指触摸。
    Touch,
    /// 键盘。
    Keyboard,
}

impl InputModality {
    /// 由平台输入事件推导输入形态；不影响布局的事件返回 `None`。
    #[must_use]
    pub fn from_platform_input(input: &PlatformInput) -> Option<Self> {
        match input {
            PlatformInput::Touch(_) => Some(Self::Touch),
            PlatformInput::MouseDown(_)
            | PlatformInput::MouseUp(_)
            | PlatformInput::MouseMove(_)
            | PlatformInput::MousePressure(_)
            | PlatformInput::ScrollWheel(_) => Some(Self::Mouse),
            PlatformInput::KeyDown(_) | PlatformInput::KeyUp(_) => Some(Self::Keyboard),
            PlatformInput::ModifiersChanged(_)
            | PlatformInput::MouseExited(_)
            | PlatformInput::Pinch(_)
            | PlatformInput::FileDrop(_)
            | PlatformInput::Ime(_) => None,
        }
    }

    /// 是否触摸优先（命中区按 44pt 放宽）。
    #[must_use]
    pub const fn prefers_touch_targets(self) -> bool {
        matches!(self, Self::Touch)
    }

    /// 是否为鼠标形态（悬停反馈可靠）。
    #[must_use]
    pub const fn has_hover(self) -> bool {
        matches!(self, Self::Mouse)
    }

    const fn to_u8(self) -> u8 {
        match self {
            Self::Mouse => 0,
            Self::Touch => 1,
            Self::Keyboard => 2,
        }
    }

    const fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Touch,
            2 => Self::Keyboard,
            _ => Self::Mouse,
        }
    }
}

static LAST_INPUT_MODALITY: AtomicU8 = AtomicU8::new(InputModality::Mouse.to_u8());

/// 记录最近一次输入形态，由窗口事件分发调用。
pub fn report_input_modality(modality: InputModality) {
    if modality.to_u8() != LAST_INPUT_MODALITY.load(Ordering::Relaxed) {
        LAST_INPUT_MODALITY.store(modality.to_u8(), Ordering::Relaxed);
    }
}

/// 最近一次输入形态；默认鼠标。
#[must_use]
pub fn last_input_modality() -> InputModality {
    InputModality::from_u8(LAST_INPUT_MODALITY.load(Ordering::Relaxed))
}

/// 当前是否应按触摸命中区布局。
///
/// 移动端编译目标恒为 `true`；桌面端在最近一次输入是触摸时也为 `true`。
#[must_use]
pub fn prefers_touch_targets() -> bool {
    IS_MOBILE || last_input_modality().prefers_touch_targets()
}

/// 最小点击目标（`Pixels` 形式，直接喂给 `.min_h()` / `.min_w()`）。
#[must_use]
pub fn min_tap_target() -> Pixels {
    px(MIN_TAP_TARGET)
}

/// 按当前输入形态取命中区边长：触摸 44pt，鼠标 32pt。
#[must_use]
pub fn touch_target() -> Pixels {
    if prefers_touch_targets() {
        px(MIN_TAP_TARGET)
    } else {
        px(POINTER_TAP_TARGET)
    }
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
        assert!(POINTER_TAP_TARGET < MIN_TAP_TARGET);
    }

    /// 输入形态与命中区偏好一一对应。
    #[test]
    fn modality_predicates() {
        assert!(InputModality::Touch.prefers_touch_targets());
        assert!(!InputModality::Mouse.prefers_touch_targets());
        assert!(!InputModality::Keyboard.prefers_touch_targets());
        assert!(InputModality::Mouse.has_hover());
        assert!(!InputModality::Touch.has_hover());
    }

    /// u8 编解码闭环，保证原子存取不串位。
    #[test]
    fn modality_roundtrips_through_u8() {
        for modality in [
            InputModality::Mouse,
            InputModality::Touch,
            InputModality::Keyboard,
        ] {
            assert_eq!(InputModality::from_u8(modality.to_u8()), modality);
        }
    }
}
