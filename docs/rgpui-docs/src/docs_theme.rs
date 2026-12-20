//! 文档站品牌主题。
//!
//! 默认主题是 shadcn neutral（黑白灰），作为组件库基准很合适，但用在文档站上
//! 整页偏素。文档站启动时会注册这两套品牌主题并设为浅色/深色的默认方案：
//! 用靛蓝作为主色、青绿/琥珀作为辅助色，保留近白的底色与足够的对比度，
//! 让页面骨架和组件预览都带统一的品牌色，同时浅色/深色切换仍是同一套色板。
//!
//! 主题配置通过 `ThemeRegistry::load_themes_from_str` 注册，只有 `colors` 字段，
//! 其余字体/圆角沿用默认主题；`apply_config` 会用内置 light/dark 作缺省补全，
//! 因此不必罗列全部颜色。

use rgpui::{App, Theme, ThemeRegistry};

const DOCS_THEMES: &str = r##"{
  "name": "rgpui Docs Themes",
  "themes": [
    {
      "name": "rgpui Docs Light",
      "mode": "light",
      "colors": {
        "background": "#ffffff",
        "foreground": "#1e293b",
        "border": "#e2e8f0",
        "muted.background": "#f1f5f9",
        "muted.foreground": "#64748b",
        "accent.background": "#eef2ff",
        "accent.foreground": "#3730a3",
        "primary.background": "#4f46e5",
        "primary.foreground": "#ffffff",
        "primary.hover.background": "#4338ca",
        "primary.active.background": "#3730a3",
        "secondary.background": "#e0e7ff",
        "secondary.foreground": "#312e81",
        "info.background": "#0284c7",
        "info.foreground": "#ffffff",
        "success.background": "#059669",
        "success.foreground": "#ffffff",
        "warning.background": "#d97706",
        "warning.foreground": "#ffffff",
        "danger.background": "#dc2626",
        "danger.foreground": "#ffffff",
        "link.foreground": "#4f46e5",
        "link.hover.foreground": "#4338ca",
        "link.active.foreground": "#3730a3",
        "ring": "#6366f1",
        "caret": "#4f46e5",
        "selection.background": "#c7d2fe",
        "list.background": "#ffffff",
        "list.even.background": "#f8fafc",
        "list.head.background": "#f1f5f9",
        "list.hover.background": "#eef2ff",
        "list.active.background": "#e0e7ff",
        "list.active.border": "#6366f1",
        "progress_bar.background": "#4f46e5",
        "slider.bar.background": "#4f46e5",
        "switch.background": "#cbd5e1",
        "drag_border": "#6366f1",
        "drop_target.background": "#6366f133",
        "tab.active.foreground": "#4338ca",
        "tab_bar.background": "#f1f5f9",
        "sidebar.background": "#f8fafc",
        "sidebar.foreground": "#334155",
        "sidebar.border": "#e2e8f0",
        "sidebar.accent.background": "#eef2ff",
        "sidebar.accent.foreground": "#3730a3",
        "sidebar.primary.background": "#4f46e5",
        "sidebar.primary.foreground": "#ffffff",
        "skeleton.background": "#e2e8f0",
        "chart_1": "#6366f1",
        "chart_2": "#06b6d4",
        "chart_3": "#10b981",
        "chart_4": "#f59e0b",
        "chart_5": "#ec4899",
        "chart_bullish": "#10b981",
        "chart_bearish": "#ef4444"
      }
    },
    {
      "name": "rgpui Docs Dark",
      "mode": "dark",
      "colors": {
        "background": "#0f172a",
        "foreground": "#e2e8f0",
        "border": "#334155",
        "muted.background": "#1e293b",
        "muted.foreground": "#94a3b8",
        "accent.background": "#312e81",
        "accent.foreground": "#e0e7ff",
        "primary.background": "#6366f1",
        "primary.foreground": "#ffffff",
        "primary.hover.background": "#818cf8",
        "primary.active.background": "#4f46e5",
        "secondary.background": "#334155",
        "secondary.foreground": "#e2e8f0",
        "info.background": "#0ea5e9",
        "info.foreground": "#ffffff",
        "success.background": "#10b981",
        "success.foreground": "#052e16",
        "warning.background": "#f59e0b",
        "warning.foreground": "#451a03",
        "danger.background": "#ef4444",
        "danger.foreground": "#ffffff",
        "link.foreground": "#818cf8",
        "link.hover.foreground": "#a5b4fc",
        "link.active.foreground": "#c7d2fe",
        "ring": "#818cf8",
        "caret": "#818cf8",
        "selection.background": "#4338ca",
        "list.background": "#0f172a",
        "list.even.background": "#16233b",
        "list.head.background": "#1e293b",
        "list.hover.background": "#312e81",
        "list.active.background": "#3730a3",
        "list.active.border": "#818cf8",
        "progress_bar.background": "#818cf8",
        "slider.bar.background": "#818cf8",
        "switch.background": "#475569",
        "drag_border": "#818cf8",
        "drop_target.background": "#818cf833",
        "tab.active.foreground": "#a5b4fc",
        "tab_bar.background": "#1e293b",
        "sidebar.background": "#0b1220",
        "sidebar.foreground": "#cbd5e1",
        "sidebar.border": "#1e293b",
        "sidebar.accent.background": "#312e81",
        "sidebar.accent.foreground": "#e0e7ff",
        "sidebar.primary.background": "#4f46e5",
        "sidebar.primary.foreground": "#ffffff",
        "skeleton.background": "#334155",
        "chart_1": "#818cf8",
        "chart_2": "#22d3ee",
        "chart_3": "#34d399",
        "chart_4": "#fbbf24",
        "chart_5": "#f472b6",
        "chart_bullish": "#34d399",
        "chart_bearish": "#f87171"
      }
    }
  ]
}"##;

/// 注册文档站品牌主题，并把它设为两种模式的当前主题。
///
/// 在 `theme::init(cx)` 之后调用：`init` 会创建全局 Theme 并应用默认主题，
/// 这里覆盖其 `light_theme` / `dark_theme`，再按当前模式重新应用一次。
/// 之后顶栏的 `Theme::change` 切换就会在这两套品牌主题间进行。
pub(crate) fn init(cx: &mut App) {
    let registry = ThemeRegistry::global_mut(cx);
    if let Err(error) = registry.load_themes_from_str(DOCS_THEMES) {
        eprintln!("文档站品牌主题解析失败，沿用默认主题: {error}");
        return;
    }

    let light = registry
        .themes()
        .get("rgpui Docs Light")
        .cloned();
    let dark = registry
        .themes()
        .get("rgpui Docs Dark")
        .cloned();
    let (Some(light), Some(dark)) = (light, dark) else {
        return;
    };

    let theme = cx.global_mut::<Theme>();
    theme.light_theme = light;
    theme.dark_theme = dark;
    let mode = theme.mode;
    let config = if mode.is_dark() {
        theme.dark_theme.clone()
    } else {
        theme.light_theme.clone()
    };
    theme.apply_config(&config);
}
