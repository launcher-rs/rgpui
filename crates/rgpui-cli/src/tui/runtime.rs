//! 控制台指标状态栏：显示**正在开发的目标应用**的 CPU / 内存，外加界面绘制耗时。
//!
//! 目标应用的采样由 [`super::target_monitor`] 后台线程负责（桌面按 PID 读本机进程、
//! Android 走 adb 读设备 `/proc`），本模块只负责显隐开关（F2 / 环境变量）与文本格式化。
//! 不再显示控制台自身的进程指标——首页等没有目标应用的面板不显示任何指标。

use rgpui::runtime_stats::ProcessSample;

/// 状态栏指标：只保留显隐开关，数据来自目标应用采样线程。
pub(super) struct RuntimeMonitor {
    /// 是否在状态栏显示；`F2` 切换。
    visible: bool,
}

impl RuntimeMonitor {
    /// 创建监控；默认显示，`RGPUI_TUI_PERF=0|off|false|no` 时默认隐藏。
    pub(super) fn new() -> Self {
        let visible = !matches!(
            std::env::var("RGPUI_TUI_PERF").as_deref(),
            Ok("0" | "off" | "false" | "no")
        );
        Self { visible }
    }

    /// 切换显示；返回切换后的可见性。
    pub(super) fn toggle(&mut self) -> bool {
        self.visible = !self.visible;
        self.visible
    }

    /// 当前是否显示指标（底栏 F2 状态提示用，让按键有可见反馈）。
    pub(super) fn is_visible(&self) -> bool {
        self.visible
    }

    /// 状态栏文本：有目标样本时返回 `目标 CPU x.x% · 内存 xxMB · 绘制 x.xms`；
    /// 隐藏或没有目标应用时返回空串（不显示控制台自身指标）。
    pub(super) fn bar_text(&self, target: Option<ProcessSample>, draw_avg_ms: f64) -> String {
        if !self.visible {
            return String::new();
        }
        match target {
            Some(sample) => format_status(sample, draw_avg_ms),
            None => String::new(),
        }
    }
}

/// 拼装状态栏文案；抽成纯函数便于单测（不依赖真实采样）。
fn format_status(sample: ProcessSample, draw_avg_ms: f64) -> String {
    let cpu = match sample.cpu_percent {
        Some(percent) => format!("{percent:.1}%"),
        None => "—".to_string(),
    };
    let memory = format_memory_mb(sample.memory_mb);
    format!("目标 CPU {cpu} · 内存 {memory} · 绘制 {draw_avg_ms:.1}ms")
}

/// 内存 MB → 展示文本：1024MB 以下取整 MB，以上换算 GB（一位小数）。
fn format_memory_mb(mb: f64) -> String {
    if mb >= 1024.0 {
        format!("{:.1}GB", mb / 1024.0)
    } else {
        format!("{mb:.0}MB")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 状态栏在首次无 CPU 基线 / 完整采样两种情况下都给出稳定骨架。
    #[test]
    fn status_text_degrades_gracefully() {
        let memory_only = ProcessSample {
            cpu_percent: None,
            memory_mb: 48.2,
        };
        assert_eq!(
            format_status(memory_only, 1.24),
            "目标 CPU — · 内存 48MB · 绘制 1.2ms",
            "首次采样只有内存、CPU 等基线"
        );
        let full = ProcessSample {
            cpu_percent: Some(2.34),
            memory_mb: 1536.0,
        };
        assert_eq!(
            format_status(full, 0.96),
            "目标 CPU 2.3% · 内存 1.5GB · 绘制 1.0ms"
        );
    }

    /// 内存单位在 MB / GB 之间切换，避免大占用显示成五千多 MB。
    #[test]
    fn memory_format_switches_to_gb() {
        assert_eq!(format_memory_mb(0.0), "0MB");
        assert_eq!(format_memory_mb(1023.4), "1023MB");
        assert_eq!(format_memory_mb(1024.0), "1.0GB");
        assert_eq!(format_memory_mb(2048.0), "2.0GB");
    }

    /// 隐藏态返回空串；有目标才显示、无目标（首页等）也是空串——绝不显示控制台自己。
    #[test]
    fn bar_text_only_shows_with_target() {
        let mut monitor = RuntimeMonitor::new();
        let sample = ProcessSample {
            cpu_percent: Some(1.0),
            memory_mb: 64.0,
        };
        assert!(
            !monitor.bar_text(Some(sample), 1.0).is_empty(),
            "默认可见且有目标"
        );
        assert_eq!(monitor.bar_text(None, 1.0), "", "无目标不显示");
        assert!(!monitor.toggle(), "F2 切换后隐藏");
        assert!(!monitor.is_visible(), "隐藏态可被底栏状态提示读到");
        assert_eq!(monitor.bar_text(Some(sample), 1.0), "", "隐藏时为空");
        assert!(monitor.toggle(), "再切换后显示");
        assert!(monitor.is_visible(), "显示态可被底栏状态提示读到");
    }
}
