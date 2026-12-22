//! 控制台共用配色与行高：深色低饱和底 + 蓝色强调。
//!
//! 层次靠三档底色（页面 / 面板 / 浮起表面）与描边区分：页面最暗、面板次之，
//! 卡片、输入框、按钮与徽标用浮起表面；强调色只给选中项、主按钮与进度状态。

use rgpui::{Rgba, rgb};

/// TUI 终端字符格的物理像素尺寸（与 `rgpui-tui` 的 `detect_cell_pixels` 同源）。
///
/// 文本模式下字符 advance 锁定为 `cell_w × 字符格数`，鼠标坐标也是
/// `column × cell_w`。应用层通过 `RGPUI_TUI_CELL` 读取（后端若显式指定过，
/// 该变量一定存在），未指定则是后端保守默认 10×20。
pub(super) fn tui_cell_size() -> (f32, f32) {
    std::env::var("RGPUI_TUI_CELL")
        .ok()
        .and_then(|spec| parse_cell_spec(&spec))
        .unwrap_or((10.0, 20.0))
}

/// 解析 `WxH` 形式的字符格尺寸；非法值回退到后端默认 10×20。
fn parse_cell_spec(spec: &str) -> Option<(f32, f32)> {
    let parts: Vec<&str> = spec.split(['x', 'X']).collect();
    if parts.len() == 2
        && let (Ok(w), Ok(h)) = (parts[0].parse::<f32>(), parts[1].parse::<f32>())
        && (1.0..=64.0).contains(&w)
        && (2.0..=128.0).contains(&h)
    {
        Some((w, h))
    } else {
        None
    }
}

/// 日志 / 检查结果 / 标题栏 / 底栏的单行高度，始终等于当前字符格高度。
///
/// 旧常量 18px 比默认 cell_h 小 2px，逐行累积后会让鼠标命中错行、文字看起来
/// 错乱。改为按实际字符格高度取值后，`RGPUI_TUI_CELL=WxH` 也能保持对齐。
pub(super) fn line_h() -> f32 {
    tui_cell_size().1
}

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

#[cfg(test)]
mod tests {
    use super::{line_h, parse_cell_spec, tui_cell_size};

    #[test]
    fn parse_cell_spec_accepts_valid_override() {
        assert_eq!(parse_cell_spec("12x24"), Some((12.0, 24.0)));
        assert_eq!(parse_cell_spec("9X18"), Some((9.0, 18.0)));
        assert_eq!(parse_cell_spec("12x0"), None, "行高过小应忽略");
        assert_eq!(parse_cell_spec("bad"), None);
    }

    #[test]
    fn line_height_matches_detected_cell_height() {
        let (_, h) = tui_cell_size();
        assert_eq!(line_h(), h, "行高必须等于当前字符格高度");
    }
}
