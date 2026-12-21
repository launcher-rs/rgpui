//! 控制台共用配色与行高：深色低饱和底 + 蓝色强调。
//!
//! 层次靠三档底色（页面 / 面板 / 浮起表面）与描边区分：页面最暗、面板次之，
//! 卡片、输入框、按钮与徽标用浮起表面；强调色只给选中项、主按钮与进度状态。

use rgpui::{Rgba, rgb};

/// 日志与检查结果区的单行高度（像素）；渲染行数与滚动窗口都按它算。
pub(super) const LINE_H: f32 = 18.0;

/// 页面底色（最暗）。
pub(super) fn bg_base() -> Rgba {
    rgb(0x0A1020)
}
/// 面板底色（标题栏之外的底栏、未选中列表项）。
pub(super) fn panel_bg() -> Rgba {
    rgb(0x101C31)
}
/// 浮起表面（卡片、输入框、按钮、徽标）。
pub(super) fn surface_bg() -> Rgba {
    rgb(0x16243D)
}
/// 标题栏底色。
pub(super) fn header_bg() -> Rgba {
    rgb(0x14284D)
}
/// 描边（卡片、标题栏底边、底栏顶边、普通按钮）。
pub(super) fn border_color() -> Rgba {
    rgb(0x243A5C)
}
/// 选中/主按钮底色。
pub(super) fn selected_bg() -> Rgba {
    rgb(0x2563EB)
}
/// 键帽底色。
pub(super) fn keycap_bg() -> Rgba {
    rgb(0x1E3358)
}
/// 高亮前景。
pub(super) fn bright_fg() -> Rgba {
    rgb(0xF8FAFC)
}
/// 正文前景。
pub(super) fn text_fg() -> Rgba {
    rgb(0xE2E8F0)
}
/// 次要说明前景。
pub(super) fn muted_fg() -> Rgba {
    rgb(0x93A4BF)
}
/// 成功/通过。
pub(super) fn green_fg() -> Rgba {
    rgb(0x34D399)
}
/// 警告/需要注意。
pub(super) fn amber_fg() -> Rgba {
    rgb(0xFBBF24)
}
/// 失败/错误。
pub(super) fn red_fg() -> Rgba {
    rgb(0xF87171)
}
/// 进行中/强调。
pub(super) fn accent_fg() -> Rgba {
    rgb(0x60A5FA)
}
