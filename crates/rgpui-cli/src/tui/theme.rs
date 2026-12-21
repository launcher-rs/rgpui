//! 控制台共用配色与行高：与 `rgpui-tui` 示例（todo/showcase）一致的低饱和暗色层次。

use rgpui::{Rgba, rgb};

/// 日志与检查结果区的单行高度（像素）；渲染行数与滚动窗口都按它算。
pub(super) const LINE_H: f32 = 18.0;

/// 底色。
pub(super) fn bg_base() -> Rgba {
    rgb(0x0B1120)
}
/// 面板底色。
pub(super) fn panel_bg() -> Rgba {
    rgb(0x111C33)
}
/// 标题栏底色。
pub(super) fn header_bg() -> Rgba {
    rgb(0x1E3A8A)
}
/// 选中/主按钮底色。
pub(super) fn selected_bg() -> Rgba {
    rgb(0x2563EB)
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
    rgb(0x94A3B8)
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
