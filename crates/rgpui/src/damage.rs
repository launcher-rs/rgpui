//! 脏区累加：把一帧里变化过的图元边界压成少量互不相交的整数矩形。
//!
//! 这里的矩形使用缩放后的物理像素坐标。集合容量固定，合并与归并都不分配，
//! 因而可以在每一帧的绘制热路径上直接累加；矩形太多时宁可多画一些像素，
//! 也不丢失任何变化区域。

use crate::{Bounds, ScaledPixels, Size};

/// 脏区集合最多保留的矩形数。
const CAPACITY: usize = 4;

/// 物理像素下的整数矩形，坐标区间为左闭右开。
///
/// 坐标以缩放后的物理像素为单位；渲染器可直接把它换算成 scissor 矩形。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DamageRect {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}

impl DamageRect {
    /// 空矩形。
    pub(crate) const EMPTY: Self = Self {
        x0: 0,
        y0: 0,
        x1: 0,
        y1: 0,
    };

    /// 左边界（含）。
    pub const fn x0(&self) -> i32 {
        self.x0
    }

    /// 上边界（含）。
    pub const fn y0(&self) -> i32 {
        self.y0
    }

    /// 右边界（不含）。
    pub const fn x1(&self) -> i32 {
        self.x1
    }

    /// 下边界（不含）。
    pub const fn y1(&self) -> i32 {
        self.y1
    }

    /// 矩形宽度（像素）。
    pub const fn width(&self) -> i32 {
        self.x1 - self.x0
    }

    /// 矩形高度（像素）。
    pub const fn height(&self) -> i32 {
        self.y1 - self.y0
    }

    /// 从缩放像素边界构造矩形，向外取整以保证覆盖所有受影响像素。
    fn from_bounds(bounds: &Bounds<ScaledPixels>) -> Self {
        let x = bounds.origin.x.as_f32();
        let y = bounds.origin.y.as_f32();
        let right = x + bounds.size.width.as_f32();
        let bottom = y + bounds.size.height.as_f32();
        let x0 = x.floor() as i32;
        let y0 = y.floor() as i32;
        let x1 = right.ceil() as i32;
        let y1 = bottom.ceil() as i32;
        if x1 <= x0 || y1 <= y0 {
            Self::EMPTY
        } else {
            Self { x0, y0, x1, y1 }
        }
    }

    /// 矩形是否为空。
    fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }

    /// 矩形覆盖的像素数。
    fn area(&self) -> u64 {
        let width = (self.x1 - self.x0).max(0) as i64;
        let height = (self.y1 - self.y0).max(0) as i64;
        width.saturating_mul(height) as u64
    }

    /// 两个矩形是否有交集。
    fn intersects(&self, other: &Self) -> bool {
        self.x0 < other.x1 && other.x0 < self.x1 && self.y0 < other.y1 && other.y0 < self.y1
    }

    /// 两个矩形的最小包围矩形。
    fn union(&self, other: &Self) -> Self {
        Self {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }

    /// 两个矩形的交集；不相交时返回空矩形。
    fn intersect(&self, other: &Self) -> Self {
        let x0 = self.x0.max(other.x0);
        let y0 = self.y0.max(other.y0);
        let x1 = self.x1.min(other.x1);
        let y1 = self.y1.min(other.y1);
        if x1 <= x0 || y1 <= y0 {
            Self::EMPTY
        } else {
            Self { x0, y0, x1, y1 }
        }
    }

    /// 吞并另一个矩形后多出来的像素数。
    fn growth(&self, other: &Self) -> u64 {
        self.union(other).area().saturating_sub(self.area())
    }
}

/// 一帧的脏区集合：最多 [`CAPACITY`] 个互不相交矩形。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DamageRegion {
    rects: [DamageRect; CAPACITY],
    len: usize,
}

impl Default for DamageRegion {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl DamageRegion {
    /// 空脏区。
    pub(crate) const EMPTY: Self = Self {
        rects: [DamageRect::EMPTY; CAPACITY],
        len: 0,
    };

    /// 加入一块缩放像素边界。
    pub(crate) fn add_bounds(&mut self, bounds: &Bounds<ScaledPixels>) {
        self.add_rect(DamageRect::from_bounds(bounds));
    }

    /// 加入一个整数矩形；与已有矩形重叠时立即合并。
    pub(crate) fn add_rect(&mut self, rect: DamageRect) {
        if rect.is_empty() {
            return;
        }

        let mut merged = rect;
        let mut index = 0;
        while index < self.len {
            if self.rects[index].intersects(&merged) {
                merged = self.rects[index].union(&merged);
                self.remove(index);
                index = 0;
            } else {
                index += 1;
            }
        }

        if self.len < CAPACITY {
            self.rects[self.len] = merged;
            self.len += 1;
            return;
        }

        // 容量已满：并入面积增长最小的矩形，宁可多画也不漏画。
        let mut best = 0;
        let mut best_growth = u64::MAX;
        for i in 0..self.len {
            let growth = self.rects[i].growth(&merged);
            if growth < best_growth {
                best_growth = growth;
                best = i;
            }
        }
        let combined = self.rects[best].union(&merged);
        self.remove(best);
        self.rects[self.len] = combined;
        self.len += 1;
    }

    /// 脏区覆盖的像素总数。
    pub fn area(&self) -> u64 {
        self.iter().map(DamageRect::area).sum()
    }

    /// 脏区矩形数量。
    pub fn rect_count(&self) -> usize {
        self.len
    }

    /// 遍历脏区矩形。
    pub fn iter(&self) -> impl Iterator<Item = &DamageRect> {
        self.rects[..self.len].iter()
    }

    /// 把脏区裁剪到给定视口内，返回裁剪后的集合。
    pub fn clipped(&self, viewport: &DamageRect) -> Self {
        let mut result = Self::EMPTY;
        for rect in self.iter() {
            result.add_rect(rect.intersect(viewport));
        }
        result
    }

    /// 清空脏区，供下一帧复用同一块存储。
    pub(crate) fn clear(&mut self) {
        self.len = 0;
    }

    /// 把另一个脏区集合的全部矩形并入本集合。
    fn add_region(&mut self, other: &Self) {
        for rect in other.iter() {
            self.add_rect(*rect);
        }
    }

    /// 删除指定下标的矩形，保持剩余元素连续。
    fn remove(&mut self, index: usize) {
        for i in index + 1..self.len {
            self.rects[i - 1] = self.rects[i];
        }
        self.len -= 1;
    }
}

/// 缓冲年龄重画规划器保留的帧历史长度。
///
/// 三重缓冲最多会拿到 2 帧前的纹理，留 4 帧余量覆盖交换链抖动。
const HISTORY: usize = 4;

/// 一帧的重画决策。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RedrawPlan {
    /// 整帧重画（脏区过大、缓冲年龄未知或历史不足）。
    Full,
    /// 只重画这些脏区矩形。
    Partial(DamageRegion),
}

/// 根据缓冲年龄决定本帧要重画哪些区域。
///
/// 交换链是三缓冲时，`get_current_texture()` 拿到的纹理可能已经呈现过 1～2 帧。
/// 若只重画本帧脏区，旧纹理上残留的更早变化不会被覆盖，导致画面缺块。因此必须
/// 把「那张纹理上次呈现之后到现在」所有帧的脏区取并集重画——这就是缓冲年龄。
///
/// 内部用固定长度环形缓冲存最近若干帧的脏区，全程不堆分配；历史不足或合并脏区
/// 面积超过视口的阈值时回退到全量重画，避免局部重画反而比全量更贵。
#[derive(Debug, Clone, Copy)]
pub struct RedrawPlanner {
    /// 最近 HISTORY 帧的脏区，按写入顺序环形排列。
    history: [DamageRegion; HISTORY],
    /// 下一帧要写入的槽位。
    head: usize,
    /// 已写入的帧数（上限 HISTORY）。
    len: usize,
    /// 合并脏区面积超过视口这个比例时回退全量。
    full_threshold: f64,
}

impl Default for RedrawPlanner {
    fn default() -> Self {
        Self::new()
    }
}

impl RedrawPlanner {
    /// 创建规划器，默认阈值 0.6（与「脏区超过六成屏幕就不值得局部重画」一致）。
    pub const fn new() -> Self {
        Self::with_full_threshold(0.6)
    }

    /// 创建规划器并指定全量回退阈值（0.0～1.0）。
    pub const fn with_full_threshold(full_threshold: f64) -> Self {
        Self {
            history: [DamageRegion::EMPTY; HISTORY],
            head: 0,
            len: 0,
            full_threshold,
        }
    }

    /// 帧末记录一帧脏区，供后续按缓冲年龄回溯。
    pub fn push(&mut self, region: DamageRegion) {
        self.history[self.head] = region;
        self.head = (self.head + 1) % HISTORY;
        self.len = (self.len + 1).min(HISTORY);
    }

    /// 给定缓冲年龄与视口尺寸，给出本帧的重画决策。
    ///
    /// `buffer_age` 是目标纹理距上次呈现经过的帧数：1 表示上一帧刚呈现过，
    /// 2 表示更早一帧。0 表示年龄未知，一律全量重画。
    pub fn plan(&self, buffer_age: usize, viewport: Size<u32>) -> RedrawPlan {
        let viewport_area = viewport.width as u64 * viewport.height as u64;
        if buffer_age == 0 || viewport_area == 0 || buffer_age > self.len {
            return RedrawPlan::Full;
        }

        // 取最近 buffer_age 帧：环形缓冲里从 head 往前数。
        let mut merged = DamageRegion::EMPTY;
        for back in (0..buffer_age).rev() {
            let slot = (self.head + HISTORY - 1 - back) % HISTORY;
            merged.add_region(&self.history[slot]);
        }

        let viewport_rect = DamageRect {
            x0: 0,
            y0: 0,
            x1: viewport.width as i32,
            y1: viewport.height as i32,
        };
        let clipped = merged.clipped(&viewport_rect);
        if clipped.area() as f64 > viewport_area as f64 * self.full_threshold {
            RedrawPlan::Full
        } else {
            RedrawPlan::Partial(clipped)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{point, size};

    fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> DamageRect {
        DamageRect { x0, y0, x1, y1 }
    }

    fn bounds(x: f32, y: f32, width: f32, height: f32) -> Bounds<ScaledPixels> {
        Bounds::new(
            point(ScaledPixels(x), ScaledPixels(y)),
            size(ScaledPixels(width), ScaledPixels(height)),
        )
    }

    #[test]
    fn overlapping_rects_merge() {
        let mut region = DamageRegion::EMPTY;
        region.add_rect(rect(0, 0, 10, 10));
        region.add_rect(rect(5, 5, 15, 15));
        assert_eq!(region.rect_count(), 1);
        assert_eq!(region.iter().next(), Some(&rect(0, 0, 15, 15)));
        assert_eq!(region.area(), 225);
    }

    #[test]
    fn disjoint_rects_stay_separate() {
        let mut region = DamageRegion::EMPTY;
        region.add_rect(rect(0, 0, 10, 10));
        region.add_rect(rect(20, 20, 30, 30));
        assert_eq!(region.rect_count(), 2);
        assert_eq!(region.area(), 200);
    }

    #[test]
    fn overflow_merges_into_least_growth() {
        let mut region = DamageRegion::EMPTY;
        for x in [0, 100, 200, 300] {
            region.add_rect(rect(x, 0, x + 10, 10));
        }
        assert_eq!(region.rect_count(), CAPACITY);
        region.add_rect(rect(5, 0, 15, 10));
        assert_eq!(region.rect_count(), CAPACITY);
        assert!(region.iter().any(|r| *r == rect(0, 0, 15, 10)));
        assert_eq!(region.area(), 450);
    }

    #[test]
    fn bounds_round_outward() {
        let mut region = DamageRegion::EMPTY;
        region.add_bounds(&bounds(0.2, 0.2, 9.9, 9.9));
        assert_eq!(region.iter().next(), Some(&rect(0, 0, 11, 11)));
    }

    #[test]
    fn empty_bounds_are_ignored() {
        let mut region = DamageRegion::EMPTY;
        region.add_bounds(&bounds(1.0, 1.0, 0.0, 5.0));
        region.add_rect(rect(4, 4, 4, 4));
        assert_eq!(region.rect_count(), 0);
        assert_eq!(region.area(), 0);
    }

    #[test]
    fn clear_resets_region() {
        let mut region = DamageRegion::EMPTY;
        region.add_rect(rect(0, 0, 10, 10));
        region.clear();
        assert_eq!(region.rect_count(), 0);
        assert_eq!(region.area(), 0);
    }

    #[test]
    fn clipped_intersects_viewport() {
        let mut region = DamageRegion::EMPTY;
        region.add_rect(rect(-5, -5, 10, 10));
        region.add_rect(rect(100, 100, 200, 200));
        let clipped = region.clipped(&rect(0, 0, 20, 20));
        assert_eq!(clipped.rect_count(), 1);
        assert_eq!(clipped.iter().next(), Some(&rect(0, 0, 10, 10)));
    }

    fn region(x0: i32, y0: i32, x1: i32, y1: i32) -> DamageRegion {
        let mut r = DamageRegion::EMPTY;
        r.add_rect(rect(x0, y0, x1, y1));
        r
    }

    #[test]
    fn unknown_or_missing_age_falls_back_to_full() {
        let mut planner = RedrawPlanner::new();
        planner.push(region(0, 0, 10, 10));
        // 年龄 0 表示未知。
        assert_eq!(planner.plan(0, size(100, 100)), RedrawPlan::Full);
        // 只记录了 1 帧，却要回溯 2 帧，历史不足。
        assert_eq!(planner.plan(2, size(100, 100)), RedrawPlan::Full);
        // 零视口。
        assert_eq!(planner.plan(1, size(0, 100)), RedrawPlan::Full);
    }

    #[test]
    fn age_one_replays_only_last_frame() {
        let mut planner = RedrawPlanner::new();
        planner.push(region(0, 0, 10, 10));
        planner.push(region(20, 20, 30, 30));
        match planner.plan(1, size(100, 100)) {
            RedrawPlan::Partial(r) => {
                assert_eq!(r.rect_count(), 1);
                assert_eq!(r.iter().next(), Some(&rect(20, 20, 30, 30)));
            }
            RedrawPlan::Full => panic!("年龄 1 不应回退全量"),
        }
    }

    #[test]
    fn age_two_merges_recent_frames() {
        let mut planner = RedrawPlanner::new();
        planner.push(region(0, 0, 10, 10));
        planner.push(region(20, 20, 30, 30));
        match planner.plan(2, size(100, 100)) {
            RedrawPlan::Partial(r) => {
                assert_eq!(r.rect_count(), 2);
                assert_eq!(r.area(), 200);
            }
            RedrawPlan::Full => panic!("年龄 2 不应回退全量"),
        }
    }

    #[test]
    fn overlapping_frames_merge_into_one_rect() {
        let mut planner = RedrawPlanner::new();
        planner.push(region(0, 0, 10, 10));
        planner.push(region(5, 5, 15, 15));
        match planner.plan(2, size(100, 100)) {
            RedrawPlan::Partial(r) => {
                assert_eq!(r.rect_count(), 1);
                assert_eq!(r.iter().next(), Some(&rect(0, 0, 15, 15)));
            }
            RedrawPlan::Full => panic!("年龄 2 不应回退全量"),
        }
    }

    #[test]
    fn large_merged_damage_falls_back_to_full() {
        let mut planner = RedrawPlanner::new();
        planner.push(region(0, 0, 80, 100));
        // 80% > 60% 阈值。
        assert_eq!(planner.plan(1, size(100, 100)), RedrawPlan::Full);
    }

    #[test]
    fn clipped_damage_can_avoid_full_fallback() {
        let mut planner = RedrawPlanner::new();
        // 脏区超大但大部分在视口外，裁剪后只剩 10%。
        planner.push(region(-100, 0, 10, 100));
        assert_eq!(
            planner.plan(1, size(100, 100)),
            RedrawPlan::Partial(region(0, 0, 10, 100))
        );
    }

    #[test]
    fn history_ring_keeps_only_recent_frames() {
        let mut planner = RedrawPlanner::new();
        for i in 0..HISTORY {
            let x = i as i32 * 10;
            planner.push(region(x, 0, x + 5, 5));
        }
        // 再推一帧，最老的 0..5 应被覆盖。
        planner.push(region(90, 0, 95, 5));
        match planner.plan(HISTORY, size(100, 100)) {
            RedrawPlan::Partial(r) => {
                assert_eq!(r.rect_count(), HISTORY);
                assert!(!r.iter().any(|item| *item == rect(0, 0, 5, 5)));
                assert!(r.iter().any(|item| *item == rect(90, 0, 95, 5)));
            }
            RedrawPlan::Full => panic!("满历史不应回退全量"),
        }
    }
}
