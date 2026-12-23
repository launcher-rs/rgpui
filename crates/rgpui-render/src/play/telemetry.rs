//! 帧遥测：FPS、帧时间分布、模拟耗时与绘制计数（零新依赖、确定性输入）。
//!
//! 由调用方每帧推入真实帧时长（秒）与指标，内部用固定容量环形缓冲统计均值与
//! P95，并用指数移动平均平滑 HUD 读数；不读取系统时钟，可直接在固定步长回放中复现。

use std::collections::VecDeque;

/// 帧遥测配置。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TelemetryConfig {
    /// 统计窗口帧数（默认 120）。
    pub window: usize,
    /// 指数移动平均系数 `0..=1`（默认 0.15）。
    pub smoothing: f32,
}

impl Default for TelemetryConfig {
    fn default() -> Self {
        Self {
            window: 120,
            smoothing: 0.15,
        }
    }
}

impl TelemetryConfig {
    /// 设置统计窗口帧数。
    pub fn window(mut self, window: usize) -> Self {
        self.window = window.max(1);
        self
    }

    /// 设置平滑系数。
    pub fn smoothing(mut self, smoothing: f32) -> Self {
        self.smoothing = smoothing.clamp(0.0, 1.0);
        self
    }
}

/// 一帧遥测快照。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameStats {
    /// 窗口平均 FPS。
    pub fps: f32,
    /// 平滑后的帧时间（毫秒）。
    pub frame_ms: f32,
    /// 窗口内最短帧时间（毫秒）。
    pub min_frame_ms: f32,
    /// 窗口内最长帧时间（毫秒）。
    pub max_frame_ms: f32,
    /// 窗口内第 95 百分位帧时间（毫秒）。
    pub p95_frame_ms: f32,
    /// 上一帧模拟耗时（毫秒）。
    pub sim_ms: f32,
    /// 上一帧 draw call 数量。
    pub draw_calls: u32,
    /// 上一帧提交精灵数量。
    pub sprites: u32,
    /// 因固定步预算被丢弃的累积时长（秒）。
    pub dropped: f32,
    /// 已记录的帧数。
    pub samples: usize,
}

impl FrameStats {
    /// 生成适合 HUD 单行展示的紧凑文本。
    pub fn summary_line(&self) -> String {
        format!(
            "{:.1} FPS · {:.2} ms (p95 {:.2}) · sim {:.2} ms · {} draws / {} sprites",
            self.fps, self.frame_ms, self.p95_frame_ms, self.sim_ms, self.draw_calls, self.sprites
        )
    }
}

/// 环形帧遥测采集器。
#[derive(Clone, Debug)]
pub struct Telemetry {
    config: TelemetryConfig,
    frames: VecDeque<f32>,
    smoothed_ms: f32,
    last: FrameStats,
}

impl Telemetry {
    /// 创建遥测采集器。
    pub fn new(config: TelemetryConfig) -> Self {
        Self {
            config,
            frames: VecDeque::with_capacity(config.window),
            smoothed_ms: 0.0,
            last: FrameStats::default(),
        }
    }

    /// 当前配置。
    pub fn config(&self) -> TelemetryConfig {
        self.config
    }

    /// 记录一帧：真帧时长 `frame_dt`（秒）、模拟耗时 `sim_ms`（毫秒）、绘制计数与丢弃时长。
    pub fn record(
        &mut self,
        frame_dt: f32,
        sim_ms: f32,
        draw_calls: u32,
        sprites: u32,
        dropped: f32,
    ) -> FrameStats {
        let frame_ms = if frame_dt.is_finite() && frame_dt > 0.0 {
            (frame_dt * 1000.0).clamp(0.0, 100_000.0)
        } else {
            0.0
        };
        if self.frames.len() == self.config.window {
            self.frames.pop_front();
        }
        self.frames.push_back(frame_ms);
        self.smoothed_ms = if self.last.samples == 0 {
            frame_ms
        } else {
            self.smoothed_ms + (frame_ms - self.smoothed_ms) * self.config.smoothing
        };

        let mut sorted: Vec<f32> = self.frames.iter().copied().collect();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let count = sorted.len();
        let mean_ms = sorted.iter().sum::<f32>() / count as f32;
        let p95_index = ((count - 1) as f32 * 0.95).round() as usize;
        self.last = FrameStats {
            fps: if mean_ms > 0.0 { 1000.0 / mean_ms } else { 0.0 },
            frame_ms: self.smoothed_ms,
            min_frame_ms: sorted[0],
            max_frame_ms: sorted[count - 1],
            p95_frame_ms: sorted[p95_index.min(count - 1)],
            sim_ms: sim_ms.max(0.0),
            draw_calls,
            sprites,
            dropped: dropped.max(0.0),
            samples: self.last.samples + 1,
        };
        self.last
    }

    /// 最近一次统计快照。
    pub fn stats(&self) -> FrameStats {
        self.last
    }

    /// 清空历史并重置平滑值。
    pub fn reset(&mut self) {
        self.frames.clear();
        self.smoothed_ms = 0.0;
        self.last = FrameStats::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_fps_percentiles_and_smoothing() {
        let mut telemetry = Telemetry::new(TelemetryConfig::default().window(4).smoothing(0.5));
        let mut stats = FrameStats::default();
        for dt in [0.01, 0.02, 0.03, 0.04] {
            stats = telemetry.record(dt, 1.5, 2, 42, 0.0);
        }
        assert_eq!(stats.samples, 4);
        assert!((stats.fps - 40.0).abs() < 1e-4, "实际 fps：{}", stats.fps);
        assert_eq!(stats.min_frame_ms, 10.0);
        assert_eq!(stats.max_frame_ms, 40.0);
        assert!((stats.p95_frame_ms - 40.0).abs() < 1e-4);
        assert_eq!(stats.sim_ms, 1.5);
        assert_eq!(stats.draw_calls, 2);
        assert_eq!(stats.sprites, 42);
        assert_eq!(stats.frame_ms, 31.25);
        assert!(stats.summary_line().contains("40.0 FPS"));

        // 滑出最早 10ms 帧，窗口只剩 [20, 30, 40, 50]
        stats = telemetry.record(0.05, 2.0, 3, 80, 0.01);
        assert!((stats.fps - 1000.0 / 35.0).abs() < 1e-4);
        assert_eq!(stats.min_frame_ms, 20.0);
        assert_eq!(stats.max_frame_ms, 50.0);
        assert_eq!(stats.dropped, 0.01);
    }

    #[test]
    fn ignores_invalid_frame_dt_and_resets() {
        let mut telemetry = Telemetry::new(TelemetryConfig::default().window(2));
        let stats = telemetry.record(f32::NAN, 0.0, 0, 0, 0.0);
        assert_eq!(stats.samples, 1);
        assert_eq!(stats.frame_ms, 0.0);
        assert_eq!(stats.fps, 0.0);
        telemetry.reset();
        assert_eq!(telemetry.stats(), FrameStats::default());
    }
}
