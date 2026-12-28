//! rgpui-tui：rgpui 的终端平台后端。
//!
//! 把现代终端当帧缓冲用 —— Scene 渲染成 RGBA，经图形协议（或半块字符降级）
//! 推送到终端。详见仓库根目录的 DESIGN.md。
//!
//! `kgp` / `iterm2` / `sixel` 三个 feature 分别控制 Kitty 图形协议、iTerm2
//! OSC 1337 与 Sixel 输出，默认全开；用 `default-features = false` 可得到只
//! 依赖 ANSI 真字符/半块字符的纯文本后端，未启用的模式会自动降级。

mod atlas;
mod background;
mod capabilities;
mod dispatcher;
mod metrics;
mod platform;
mod raster;
mod terminal;
mod text_grid;
mod text_system;
mod window;

pub use metrics::cell_pixels;
pub use terminal::RenderMode;

use rgpui::Application;
use std::rc::Rc;

/// 用默认终端尺寸创建 TUI 平台后端。
pub fn tui_platform() -> Rc<dyn rgpui::Platform> {
    let (cols, rows) = crossterm::terminal::size().unwrap_or((80, 24));
    platform::TuiPlatform::new(cols, rows)
}

/// 用指定终端尺寸创建 TUI 平台后端（测试/嵌入场景）。
pub fn tui_platform_with_size(cols: u16, rows: u16) -> Rc<dyn rgpui::Platform> {
    platform::TuiPlatform::new(cols, rows)
}

/// 快速启动一个使用 TUI 后端的 rgpui 应用。
pub fn application() -> Application {
    Application::with_platform(tui_platform())
}

/// 探测当前终端会使用的输出模式。
///
/// 可用 `RGPUI_TUI_MODE=kitty|hybrid|iterm2|sixel|text|ansi` 显式覆盖自动探测结果。
pub fn detected_render_mode() -> RenderMode {
    terminal::detect_render_mode()
}
