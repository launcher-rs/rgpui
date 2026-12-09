//! 帧耗时预算底座：滑动窗口样本与百分位。
//!
//! 性能验收不看单帧最优值，而看一段连续帧的 p50 / p95：
//! - p50 反映常态负载，回归往往直接抬高它；
//! - p95 反映抖动，GC、缓存淘汰、偶发长尾都藏在这里。
//!
//! 样本用固定容量环形缓冲存在栈上，稳定态零堆分配；百分位只在读取快照时
//! 计算，不落在每帧的绘制热路径上。

use std::time::Duration;

use super::stats::FrameStatsSnapshot;

/// 帧预算阈值。缺省为「只观测不判定」：耗时阈值取无穷大，脏区不设上限。
///
/// 绝对值随机器差异很大，因此 CI 调用方应显式传入阈值；默认宽松值让本地
/// 随手跑的基准不会因为机器慢而误报失败。
#[derive(Debug, Clone, Copy)]
pub struct FrameBudget {
    /// p50 上限（毫秒），超过即失败。
    pub p50_ms: f64,
    /// p95 上限（毫秒），超过即失败。
    pub p95_ms: f64,
    /// 上一帧新写入像素数上限；`None` 表示不判定。
    pub damaged_pixels: Option<u64>,
}

impl Default for FrameBudget {
    fn default() -> Self {
        Self {
            p50_ms: f64::INFINITY,
            p95_ms: f64::INFINITY,
            damaged_pixels: None,
        }
    }
}

/// 一帧预算的判定结果。三个维度分别记录，便于一次看到全部越界项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetVerdict {
    /// 是否全部达标。
    pub passed: bool,
    /// p50 是否越界。
    pub p50_exceeded: bool,
    /// p95 是否越界。
    pub p95_exceeded: bool,
    /// 脏区像素是否越界。
    pub damage_exceeded: bool,
}

/// 用预算阈值判定一帧统计快照。
///
/// 判定只看快照里的 p50 / p95 / 脏区像素，不重新计时，因此可在任意线程调用。
pub fn eval_budget(snapshot: &FrameStatsSnapshot, budget: &FrameBudget) -> BudgetVerdict {
    let p50_exceeded = snapshot.p50_ms > budget.p50_ms;
    let p95_exceeded = snapshot.p95_ms > budget.p95_ms;
    let damage_exceeded = budget
        .damaged_pixels
        .is_some_and(|limit| snapshot.damaged_pixels > limit);
    BudgetVerdict {
        passed: !p50_exceeded && !p95_exceeded && !damage_exceeded,
        p50_exceeded,
        p95_exceeded,
        damage_exceeded,
    }
}

/// 滑动窗口容量（帧）。256 帧在 60 FPS 下约覆盖 4 秒，足以抹平冷启动抖动。
const SAMPLE_CAPACITY: usize = 256;

/// 最近若干帧的 `draw` 段耗时样本（微秒），固定容量环形缓冲。
#[derive(Debug)]
pub(crate) struct LatencySamples {
    slots: [u64; SAMPLE_CAPACITY],
    /// 当前有效样本数，最大为 `SAMPLE_CAPACITY`。
    len: usize,
    /// 下一个写入位置；缓冲填满后它指向最旧的样本。
    next: usize,
}

impl LatencySamples {
    /// 创建空样本窗口。
    pub(crate) fn new() -> Self {
        Self {
            slots: [0; SAMPLE_CAPACITY],
            len: 0,
            next: 0,
        }
    }

    /// 追加一帧耗时；缓冲填满后覆盖最旧的一帧。
    pub(crate) fn push(&mut self, sample: Duration) {
        self.slots[self.next] = u64::try_from(sample.as_micros()).unwrap_or(u64::MAX);
        self.next = (self.next + 1) % SAMPLE_CAPACITY;
        if self.len < SAMPLE_CAPACITY {
            self.len += 1;
        }
    }

    /// 当前有效样本数。
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// nearest-rank 百分位：`p` 为 1..=100，取排序后第 `ceil(p/100 * n)` 个样本。
    /// 样本为空时返回零时长。
    pub(crate) fn percentile(&self, p: u8) -> Duration {
        if self.len == 0 {
            return Duration::ZERO;
        }

        // 按时间顺序把有效样本搬到栈上数组再排序；环形缓冲本身保持不动。
        let mut ordered = [0u64; SAMPLE_CAPACITY];
        if self.next >= self.len {
            // 尚未绕回：有效段是 slots[0..len]。
            ordered[..self.len].copy_from_slice(&self.slots[..self.len]);
        } else {
            // 已绕回：从 next 起顺序取 len 个（尾部一段 + 头部一段）。
            let tail = SAMPLE_CAPACITY - self.next;
            ordered[..tail].copy_from_slice(&self.slots[self.next..]);
            ordered[tail..self.len].copy_from_slice(&self.slots[..self.len - tail]);
        }

        let window = &mut ordered[..self.len];
        window.sort_unstable();
        let rank = (usize::from(p).max(1) * self.len).div_ceil(100);
        let index = rank.saturating_sub(1).min(self.len - 1);
        Duration::from_micros(window[index])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples(values: &[u64]) -> LatencySamples {
        let mut out = LatencySamples::new();
        for &value in values {
            out.push(Duration::from_micros(value));
        }
        out
    }

    #[test]
    fn empty_window_has_zero_percentiles() {
        let window = LatencySamples::new();
        assert_eq!(window.percentile(50), Duration::ZERO);
        assert_eq!(window.percentile(95), Duration::ZERO);
    }

    #[test]
    fn nearest_rank_percentiles_match_sorted_samples() {
        // 10 帧：100..1000 微秒。p50 = 第 5 个 = 500，p95 = 第 10 个 = 1000。
        let window = samples(&[700, 100, 500, 300, 900, 200, 600, 400, 1000, 800]);
        assert_eq!(window.len(), 10);
        assert_eq!(window.percentile(50), Duration::from_micros(500));
        assert_eq!(window.percentile(95), Duration::from_micros(1000));
        assert_eq!(window.percentile(100), Duration::from_micros(1000));
    }

    #[test]
    fn ring_buffer_keeps_only_the_most_recent_window() {
        // 写满 256 帧后再写 4 帧：最旧的 0..3 应被 1000..1003 覆盖。
        let mut window = LatencySamples::new();
        for value in 0..SAMPLE_CAPACITY as u64 {
            window.push(Duration::from_micros(value));
        }
        for value in 1000..1004 {
            window.push(Duration::from_micros(value));
        }
        assert_eq!(window.len(), SAMPLE_CAPACITY);
        // 最旧的 0..3 被挤出，最小样本变成 4；最大是刚写入的 1003。
        assert_eq!(window.percentile(1), Duration::from_micros(6));
        assert_eq!(window.percentile(100), Duration::from_micros(1003));
    }

    fn snapshot(p50_ms: f64, p95_ms: f64, damaged_pixels: u64) -> FrameStatsSnapshot {
        FrameStatsSnapshot {
            frames: 10,
            last_ms: p50_ms,
            avg_ms: p50_ms,
            max_ms: p95_ms,
            p50_ms,
            p95_ms,
            retention_on: true,
            views_reused: 0,
            views_rebuilt: 0,
            layout_nodes_reused: 0,
            layout_nodes_rewritten: 0,
            layout_nodes_allocated: 0,
            damaged_pixels,
            damage_rects: 1,
            redraw_age2_full: false,
            redraw_age2_pixels: damaged_pixels,
        }
    }

    #[test]
    fn default_budget_never_fails() {
        let verdict = eval_budget(&snapshot(9.0, 40.0, 500_000), &FrameBudget::default());
        assert!(verdict.passed);
        assert!(!verdict.p50_exceeded && !verdict.p95_exceeded && !verdict.damage_exceeded);
    }

    #[test]
    fn budget_reports_each_exceeded_dimension() {
        let budget = FrameBudget {
            p50_ms: 5.0,
            p95_ms: 10.0,
            damaged_pixels: Some(1000),
        };
        // p50 达标、p95 与脏区越界。
        let verdict = eval_budget(&snapshot(4.0, 12.0, 2000), &budget);
        assert!(!verdict.passed);
        assert!(!verdict.p50_exceeded);
        assert!(verdict.p95_exceeded);
        assert!(verdict.damage_exceeded);
    }

    #[test]
    fn budget_passes_when_all_dimensions_within_limits() {
        let budget = FrameBudget {
            p50_ms: 5.0,
            p95_ms: 10.0,
            damaged_pixels: Some(1000),
        };
        let verdict = eval_budget(&snapshot(5.0, 10.0, 1000), &budget);
        assert!(verdict.passed);
    }
}
