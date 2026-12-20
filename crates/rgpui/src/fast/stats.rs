//! 单窗口帧统计：普通模式基线与 Retained 模式对比的统一口径。
//!
//! 骨架阶段只记录“帧数 + draw 段墙钟耗时 + 开关状态”，后续阶段在此追加
//! `views_reused / views_rebuilt / spliced / layout_nodes_reused` 等计数器，
//! 对比口径（同一场景、同一窗口尺寸、release 构建）保持不变。

use std::fmt;
use std::time::Duration;

use super::budget::LatencySamples;
use crate::{DamageRegion, RedrawPlan, RedrawPlanner, Size};

/// 单窗口累计帧统计（仅追加记录，零行为变更）。
#[derive(Debug)]
pub(crate) struct FrameStats {
    /// 已记录帧数。
    frames: u64,
    /// draw 段累计耗时。
    total_draw: Duration,
    /// 上一帧 draw 段耗时。
    last_draw: Duration,
    /// 历史最大单帧 draw 段耗时。
    max_draw: Duration,
    /// 最近若干帧 draw 段耗时样本，用于 p50 / p95 预算判定。
    samples: LatencySamples,
    /// 记录上一帧时保留总开关的状态（用于区分基线与 Retained 数据）。
    retention_on: bool,
    /// 复用上帧输出的视图数（P2a：全部状态视图）。
    views_reused: u64,
    /// 重新绘制的视图数。
    views_rebuilt: u64,
    /// 无写入复用的布局节点数（P3a：样式／子节点／测量全命中）。
    layout_nodes_reused: u64,
    /// 命中但改写的布局节点数（仅省分配）。
    layout_nodes_rewritten: u64,
    /// 新分配的布局节点数（含同键重复请求新开的槽位）。
    layout_nodes_allocated: u64,
    /// 上一帧新写入图元覆盖的像素数（重放图元不计）。
    damaged_pixels: u64,
    /// 上一帧脏区压成的矩形数。
    damage_rects: usize,
    /// 缓冲年龄重画规划器：每帧喂入脏区历史，供局部提交决策。
    redraw_planner: RedrawPlanner,
    /// 按典型三缓冲年龄 2 估算的下一帧决策是否为全量。
    redraw_age2_full: bool,
    /// 按典型三缓冲年龄 2 估算的下一帧需重画像素数。
    redraw_age2_pixels: u64,
}

impl FrameStats {
    /// 创建空统计。
    pub(crate) fn new() -> Self {
        Self {
            frames: 0,
            total_draw: Duration::ZERO,
            last_draw: Duration::ZERO,
            max_draw: Duration::ZERO,
            samples: LatencySamples::new(),
            retention_on: super::retention_enabled(),
            views_reused: 0,
            views_rebuilt: 0,
            layout_nodes_reused: 0,
            layout_nodes_rewritten: 0,
            layout_nodes_allocated: 0,
            damaged_pixels: 0,
            damage_rects: 0,
            redraw_planner: RedrawPlanner::new(),
            redraw_age2_full: false,
            redraw_age2_pixels: 0,
        }
    }

    /// 记录一帧 draw 段耗时（含 `draw_roots` 三阶段与其前后帧装配）。
    pub(crate) fn record_draw(&mut self, elapsed: Duration, retention_on: bool) {
        self.frames += 1;
        self.total_draw += elapsed;
        self.last_draw = elapsed;
        self.max_draw = self.max_draw.max(elapsed);
        self.samples.push(elapsed);
        self.retention_on = retention_on;
    }

    /// 记录一次视图复用（上帧输出直接重放）。
    pub(crate) fn note_view_reused(&mut self) {
        self.views_reused += 1;
    }

    /// 记录一次视图重建（重新渲染／布局／绘制）。
    pub(crate) fn note_view_rebuilt(&mut self) {
        self.views_rebuilt += 1;
    }

    /// 记录一帧布局节点统计（Retained P3a：帧末汇总）。
    pub(crate) fn note_layout_nodes(&mut self, reused: u64, rewritten: u64, allocated: u64) {
        self.layout_nodes_reused += reused;
        self.layout_nodes_rewritten += rewritten;
        self.layout_nodes_allocated += allocated;
    }

    /// 记录一帧脏区统计；每次调用覆盖上一帧读数。
    ///
    /// 同时把脏区喂入规划器，并按典型三缓冲年龄 2 估算下一帧的重画决策。
    /// 真实提交时渲染器应传入它拿到的实际缓冲年龄，这里只是观测口径。
    pub(crate) fn note_damage(&mut self, damage: &DamageRegion, viewport: Size<u32>) {
        self.damaged_pixels = damage.area();
        self.damage_rects = damage.rect_count();
        self.redraw_planner.push(*damage);
        match self.redraw_planner.plan(2, viewport) {
            RedrawPlan::Full => {
                self.redraw_age2_full = true;
                self.redraw_age2_pixels = viewport.width as u64 * viewport.height as u64;
            }
            RedrawPlan::Partial(region) => {
                self.redraw_age2_full = false;
                self.redraw_age2_pixels = region.area();
            }
        }
    }

    /// 生成当前快照（测量输出与基准测试的统一读取口）。
    pub(crate) fn snapshot(&self) -> FrameStatsSnapshot {
        let avg_ms = if self.frames == 0 {
            0.0
        } else {
            self.total_draw.as_secs_f64() * 1000.0 / self.frames as f64
        };
        FrameStatsSnapshot {
            frames: self.frames,
            last_ms: self.last_draw.as_secs_f64() * 1000.0,
            avg_ms,
            max_ms: self.max_draw.as_secs_f64() * 1000.0,
            p50_ms: self.samples.percentile(50).as_secs_f64() * 1000.0,
            p95_ms: self.samples.percentile(95).as_secs_f64() * 1000.0,
            retention_on: self.retention_on,
            views_reused: self.views_reused,
            views_rebuilt: self.views_rebuilt,
            layout_nodes_reused: self.layout_nodes_reused,
            layout_nodes_rewritten: self.layout_nodes_rewritten,
            layout_nodes_allocated: self.layout_nodes_allocated,
            damaged_pixels: self.damaged_pixels,
            damage_rects: self.damage_rects,
            redraw_age2_full: self.redraw_age2_full,
            redraw_age2_pixels: self.redraw_age2_pixels,
        }
    }
}

/// 单个窗口的帧统计快照（可打印、可断言）。
///
/// 耗时均为 CPU 侧 draw 段（布局 + 场景构建 + 文本绘制），不含 GPU 提交与桌面
/// 合成；单位为毫秒。经 [`Window::frame_stats`](crate::Window::frame_stats) 读取，
/// 仅用于调试与性能观测，字段可能随 Retained 实验扩展。
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct FrameStatsSnapshot {
    /// 已记录帧数。
    pub frames: u64,
    /// 上一帧耗时（毫秒）。
    pub last_ms: f64,
    /// 平均帧耗时（毫秒）。
    pub avg_ms: f64,
    /// 最大单帧耗时（毫秒）。
    pub max_ms: f64,
    /// 最近 256 帧 draw 耗时的 p50（毫秒）。
    pub p50_ms: f64,
    /// 最近 256 帧 draw 耗时的 p95（毫秒）。
    pub p95_ms: f64,
    /// 记录时保留总开关是否开启。
    pub retention_on: bool,
    /// 复用上帧输出的视图数。
    pub views_reused: u64,
    /// 重新绘制的视图数。
    pub views_rebuilt: u64,
    /// 无写入复用的布局节点数。
    pub layout_nodes_reused: u64,
    /// 命中但改写的布局节点数。
    pub layout_nodes_rewritten: u64,
    /// 新分配的布局节点数。
    pub layout_nodes_allocated: u64,
    /// 上一帧新写入图元覆盖的像素数（重放图元不计）。
    pub damaged_pixels: u64,
    /// 上一帧脏区压成的矩形数。
    pub damage_rects: usize,
    /// 按缓冲年龄 2 估算的下一帧是否需全量重画（观测口径，非真实提交决策）。
    pub redraw_age2_full: bool,
    /// 按缓冲年龄 2 估算的下一帧需重画像素数（全量时为整屏面积）。
    pub redraw_age2_pixels: u64,
}

impl fmt::Display for FrameStatsSnapshot {
    /// 单行输出，供 `MEASUREMENTS` 日志与基准测试直接采集。
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[fast] frames={} last={:.3}ms avg={:.3}ms p50={:.3}ms p95={:.3}ms max={:.3}ms retention={} reused={} rebuilt={} layout(reused/rewrote/alloc)={}/{}/{} damage={}px/{}rects redraw_age2={}px/{}",
            self.frames,
            self.last_ms,
            self.avg_ms,
            self.p50_ms,
            self.p95_ms,
            self.max_ms,
            if self.retention_on { "on" } else { "off" },
            self.views_reused,
            self.views_rebuilt,
            self.layout_nodes_reused,
            self.layout_nodes_rewritten,
            self.layout_nodes_allocated,
            self.damaged_pixels,
            self.damage_rects,
            self.redraw_age2_pixels,
            if self.redraw_age2_full {
                "full"
            } else {
                "partial"
            }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 累计、平均与开关状态快照正确。
    #[test]
    fn snapshot_reports_counts_and_average() {
        let mut stats = FrameStats::new();
        stats.record_draw(Duration::from_millis(2), false);
        stats.record_draw(Duration::from_millis(4), false);
        stats.note_view_reused();
        stats.note_view_rebuilt();
        stats.note_view_rebuilt();
        let snapshot = stats.snapshot();
        assert_eq!(snapshot.frames, 2);
        assert!((snapshot.avg_ms - 3.0).abs() < f64::EPSILON);
        assert!((snapshot.last_ms - 4.0).abs() < f64::EPSILON);
        assert!((snapshot.max_ms - 4.0).abs() < f64::EPSILON);
        // 两个样本 [2, 4]：nearest-rank p50 取第 1 个=2，p95 取第 2 个=4。
        assert!((snapshot.p50_ms - 2.0).abs() < f64::EPSILON);
        assert!((snapshot.p95_ms - 4.0).abs() < f64::EPSILON);
        assert!(!snapshot.retention_on);
        assert_eq!(snapshot.views_reused, 1);
        assert_eq!(snapshot.views_rebuilt, 2);
        assert!(format!("{snapshot}").contains("retention=off"));
    }

    fn damage_region(x0: i32, y0: i32, x1: i32, y1: i32) -> DamageRegion {
        let mut region = DamageRegion::EMPTY;
        region.add_bounds(&crate::Bounds::new(
            crate::point(
                crate::ScaledPixels(x0 as f32),
                crate::ScaledPixels(y0 as f32),
            ),
            crate::size(
                crate::ScaledPixels((x1 - x0) as f32),
                crate::ScaledPixels((y1 - y0) as f32),
            ),
        ));
        region
    }

    /// 脏区读数按帧覆盖，且进入日志快照。
    #[test]
    fn damage_snapshot_reports_last_frame_only() {
        let mut stats = FrameStats::new();
        stats.note_damage(&damage_region(0, 0, 20, 20), Size::new(100, 100));
        stats.note_damage(&damage_region(0, 0, 3, 3), Size::new(100, 100));
        let snapshot = stats.snapshot();
        assert_eq!(snapshot.damaged_pixels, 9);
        assert_eq!(snapshot.damage_rects, 1);
        assert!(format!("{snapshot}").contains("damage=9px/1rects"));
    }

    /// 规划器按年龄合并多帧脏区；age=2 的估算进入快照。
    #[test]
    fn redraw_estimate_merges_recent_damage() {
        let mut stats = FrameStats::new();
        stats.note_damage(&damage_region(0, 0, 10, 10), Size::new(100, 100));
        stats.note_damage(&damage_region(20, 20, 30, 30), Size::new(100, 100));
        let snapshot = stats.snapshot();
        // 两帧各 100px，年龄 2 合并后 200px，未超 60% 阈值 → 局部重画。
        assert!(!snapshot.redraw_age2_full);
        assert_eq!(snapshot.redraw_age2_pixels, 200);
        assert!(format!("{snapshot}").contains("redraw_age2=200px/partial"));
    }

    /// 历史不足时年龄 2 回退全量，估算像素数为整屏面积。
    #[test]
    fn redraw_estimate_falls_back_when_history_short() {
        let mut stats = FrameStats::new();
        stats.note_damage(&damage_region(0, 0, 10, 10), Size::new(100, 100));
        let snapshot = stats.snapshot();
        assert!(snapshot.redraw_age2_full);
        assert_eq!(snapshot.redraw_age2_pixels, 10_000);
    }
}
