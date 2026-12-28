//! 终端物理像素尺寸探测。
//!
//! 逻辑坐标系 = 物理像素：帧缓冲尺寸 = `cols × cell_w` × `rows × cell_h`，
//! KGP 把它放到 `cols × rows` 字符格时正好 1:1，字形不会再被终端放大成块。
//!
//! 探测优先级：`RGPUI_TUI_CELL` 显式值 > KGP ioctl（Unix，非阻塞）> 保守默认。
//! ANSI 模式与其它模式共用同一套物理像素坐标系：每个终端 cell 仍是
//! `cell_w × cell_h` 像素，只是输出时把每格压成上下两个采样点（▀）。
//! 早先 ANSI 把逻辑像素设成 1×2，导致 20px 的字被终端放大成 200px 的块。

use crate::terminal::RenderMode;

/// 终端字符格的物理像素尺寸。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TerminalMetrics {
    pub(crate) cols: u16,
    pub(crate) rows: u16,
    pub(crate) cell_w: usize,
    pub(crate) cell_h: usize,
}

impl TerminalMetrics {
    pub(crate) fn detect(cols: u16, rows: u16, _mode: RenderMode) -> Self {
        let (cell_w, cell_h) = detect_cell_pixels();
        Self {
            cols,
            rows,
            cell_w,
            cell_h,
        }
    }

    /// 帧缓冲宽度（像素）。
    pub(crate) fn pixel_width(&self) -> usize {
        self.cols as usize * self.cell_w
    }

    /// 帧缓冲高度（像素）。
    pub(crate) fn pixel_height(&self) -> usize {
        self.rows as usize * self.cell_h
    }
}

/// 当前终端字符格的物理像素尺寸 `(cell_w, cell_h)`。
///
/// TUI 下逻辑像素 = 物理像素，Scene 坐标以字符格为最小单位：需要与字形落格
/// 对齐的绘制（如文本光标、选区）可用它把像素矩形吸附到格子上，避免出现
/// 「一个矩形跨两格」「光标与文字不同格」的错位。
pub fn cell_pixels() -> (usize, usize) {
    detect_cell_pixels()
}

/// 探测字符格物理像素尺寸。
fn detect_cell_pixels() -> (usize, usize) {
    // 1. 显式覆盖：RGPUI_TUI_CELL=10x20
    if let Ok(spec) = std::env::var("RGPUI_TUI_CELL") {
        let parts: Vec<&str> = spec.split(['x', 'X']).collect();
        if parts.len() == 2
            && let (Ok(w), Ok(h)) = (parts[0].parse::<usize>(), parts[1].parse::<usize>())
            && (1..=64).contains(&w)
            && (2..=128).contains(&h)
        {
            return (w, h);
        }
    }

    // 2. 终端主动探测的 `CSI 16 t` 字体像素尺寸，比 ioctl 更通用（含 Windows Terminal）。
    if let Some((w, h)) = crate::capabilities::probed_font_size() {
        return (w, h);
    }

    // 3. KGP TIOCGWINSZ ioctl —— Unix 上非阻塞，但多数终端不填 xpixel/ypixel，
    //    只有值合理时才采信。纯文本构建不带 KGP 依赖，直接走保守默认。
    #[cfg(feature = "kgp")]
    if let Ok(ws) = kitty_graphics_protocol::get_window_size() {
        let w = ws.cell_width() as usize;
        let h = ws.cell_height() as usize;
        if (4..=64).contains(&w) && (8..=128).contains(&h) {
            return (w, h);
        }
    }

    // 3. 保守默认：典型等宽终端 10×20。
    (10, 20)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ansi_and_text_share_physical_coordinate_system() {
        let ansi = TerminalMetrics::detect(80, 24, RenderMode::Ansi);
        let text = TerminalMetrics::detect(80, 24, RenderMode::Text);
        assert_eq!(
            (ansi.cell_w, ansi.cell_h),
            (text.cell_w, text.cell_h),
            "Ansi 只改变输出采样，不能改变逻辑坐标系"
        );
        assert_eq!(ansi.pixel_width(), 80 * ansi.cell_w);
        assert_eq!(ansi.pixel_height(), 24 * ansi.cell_h);
    }
}
