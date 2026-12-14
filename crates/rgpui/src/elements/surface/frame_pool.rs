//! 外部表面的帧生命周期契约。
//!
//! 外部帧（硬解视频、3D 视口、录屏）不归我们分配，但「什么时候可以复用」必须由我们
//! 判定。几条规则写进 API，而不是只写在文档里：
//!
//! - 被合成器/渲染器采样期间的槽位不能交还给生产者，否则出现撕裂或黑帧；
//! - 「等 N 次提交再复用」这种猜法必然翻车，release 只能由渲染器的提交完成回调给出；
//! - 没有呈现出去的帧同样要 release，否则槽位永久泄漏，几秒后就没帧可用了；
//! - 超时兜底：渲染器丢回调（窗口销毁、设备丢失）时按超时回收，宁可多显示一帧旧画面；
//! - 没有新帧时继续显示 last-good，不要清屏。
//!
//! 本模块只管槽位与租约，不碰 GPU 句柄；具体帧数据由调用方按 `FrameLease` 的槽位存放。
//! [`PresentReleaseQueue`] 负责把归还动作延后到「呈现完成、GPU 不再采样」的时点。

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// 默认槽位数：3 槽刚好容下「生产者正在写」「合成器正在采样」「上一帧仍被引用」。
pub const DEFAULT_SLOTS: usize = 3;

/// 默认回收超时：250ms 覆盖大多数合成器掉帧场景，又不至于让池长期枯竭。
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(250);

/// 一次帧占用。租约由 [`SurfaceFramePool::acquire`] 发出，
/// 渲染器提交完成后用它调 [`SurfaceFramePool::release`]。
///
/// 租约带 generation：槽位被超时回收后重新发出时旧租约作废，
/// 迟到的 release 不会误放掉别人的帧。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameLease {
    slot: u32,
    generation: u64,
}

impl FrameLease {
    /// 槽位下标（0..capacity）。
    pub fn slot(self) -> usize {
        self.slot as usize
    }

    /// 槽位的代数：同一个槽位每次重新发出都会 +1。
    pub fn generation(self) -> u64 {
        self.generation
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotState {
    /// 空闲，可以交给生产者写。
    Free,
    /// 已交给渲染器，等 release 或超时回收。
    Presented,
}

struct Slot {
    generation: u64,
    state: SlotState,
    presented_at: Option<Instant>,
}

impl Slot {
    fn free() -> Self {
        Self {
            generation: 0,
            state: SlotState::Free,
            presented_at: None,
        }
    }
}

/// 帧池的观测数据，用于日志与自检。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FramePoolStats {
    /// 累计发出的租约数。
    pub acquired: u64,
    /// 累计正常归还数（渲染器提交完成回调）。
    pub released: u64,
    /// 累计超时回收数。持续增长说明渲染器没给回调，要查呈现路径。
    pub timed_out: u64,
}

/// 固定容量 + 一帧提前量的帧池。
///
/// 「一帧提前量」：容量 3 的池最多同时有 2 帧在途，永远留一个空槽，
/// 这样即使合成器多留一帧，生产者也不会因为无槽可用而卡住。
pub struct SurfaceFramePool {
    slots: Vec<Slot>,
    free: VecDeque<usize>,
    timeout: Duration,
    max_in_flight: usize,
    in_flight: usize,
    stats: FramePoolStats,
}

impl SurfaceFramePool {
    /// 默认池：3 槽、250ms 超时、一帧提前量。
    pub fn ring() -> Self {
        Self::new(DEFAULT_SLOTS, DEFAULT_TIMEOUT)
    }

    /// 自定义容量与超时。容量下限是 2（1 帧在途 + 1 帧提前量）。
    pub fn new(capacity: usize, timeout: Duration) -> Self {
        let capacity = capacity.max(2);
        Self {
            slots: (0..capacity).map(|_| Slot::free()).collect(),
            free: (0..capacity).collect(),
            timeout,
            max_in_flight: capacity - 1,
            in_flight: 0,
            stats: FramePoolStats::default(),
        }
    }

    /// 槽位总数。
    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    /// 允许同时在途的帧数（容量减一）。
    pub fn max_in_flight(&self) -> usize {
        self.max_in_flight
    }

    /// 当前在途帧数。
    pub fn in_flight(&self) -> usize {
        self.in_flight
    }

    /// 是否所有槽位都已归还。
    pub fn is_idle(&self) -> bool {
        self.in_flight == 0 && self.free.len() == self.slots.len()
    }

    /// 观测数据。
    pub fn stats(&self) -> FramePoolStats {
        self.stats
    }

    /// 取一个槽位写帧；池满或全部在途时返回 `None`（调用方沿用 last-good，不要 spin 等）。
    pub fn acquire(&mut self, now: Instant) -> Option<FrameLease> {
        self.sweep(now);
        if self.in_flight >= self.max_in_flight {
            return None;
        }
        let index = self.free.pop_front()?;
        let slot = &mut self.slots[index];
        slot.generation = slot.generation.wrapping_add(1);
        slot.state = SlotState::Presented;
        slot.presented_at = Some(now);
        self.in_flight += 1;
        self.stats.acquired += 1;
        Some(FrameLease {
            slot: index as u32,
            generation: slot.generation,
        })
    }

    /// 归还槽位。租约已过期（槽位被超时回收并重新发出）时返回 `false`，不误放别人的帧。
    pub fn release(&mut self, lease: FrameLease) -> bool {
        let index = lease.slot();
        let Some(slot) = self.slots.get_mut(index) else {
            return false;
        };
        if slot.generation != lease.generation || slot.state != SlotState::Presented {
            return false;
        }
        slot.state = SlotState::Free;
        slot.presented_at = None;
        self.free.push_back(index);
        self.in_flight -= 1;
        self.stats.released += 1;
        true
    }

    /// 回收超时未归还的槽位，返回回收数量。
    ///
    /// 渲染器在窗口销毁、设备丢失时可能永远不给提交完成回调；不做这一步，
    /// 池会在一两次后彻底枯竭。每个渲染循环开头调一次即可。
    pub fn sweep(&mut self, now: Instant) -> usize {
        let mut reclaimed = 0;
        for index in 0..self.slots.len() {
            let slot = &mut self.slots[index];
            if slot.state != SlotState::Presented {
                continue;
            }
            let Some(presented_at) = slot.presented_at else {
                continue;
            };
            if now.saturating_duration_since(presented_at) < self.timeout {
                continue;
            }
            slot.state = SlotState::Free;
            slot.presented_at = None;
            self.free.push_back(index);
            self.in_flight -= 1;
            reclaimed += 1;
        }
        if reclaimed > 0 {
            self.stats.timed_out += reclaimed as u64;
        }
        reclaimed
    }
}

/// 呈现完成回调队列：把「帧已交给渲染器」到「可以安全归还」之间的延迟集中管理。
///
/// 渲染是流水线的：本帧 paint 提交的 surface，GPU 可能还在采样，立刻 release 会让生产者
/// 覆写正在被读的纹理。队列用两槽错开一帧——提交时放进 `staged`，下一次 `finish_present`
/// 把上一批 `in_flight` 归还、再把 `staged` 提升为在途。这样归还总比提交晚一个呈现周期，
/// 且不需要 GPU 提交完成回调（那要改三端 renderer，验证成本高）。
///
/// 泛型 `T` 是归还动作本身：通常是持有 `Rc<RefCell<SurfaceFramePool>>` 与租约的闭包。
/// 队列不解释 `T`，只保证「先进先出 + 延迟一帧」的时序，因此可脱离 GPU 单测。
#[derive(Debug)]
pub struct PresentReleaseQueue<T> {
    /// 本帧 paint 阶段登记、尚未呈现的归还动作。
    staged: Vec<T>,
    /// 已呈现过一次、等待下次呈现后归还的动作。
    in_flight: Vec<T>,
}

impl<T> Default for PresentReleaseQueue<T> {
    fn default() -> Self {
        Self {
            staged: Vec::new(),
            in_flight: Vec::new(),
        }
    }
}

impl<T> PresentReleaseQueue<T> {
    /// 空队列。
    pub fn new() -> Self {
        Self::default()
    }

    /// paint 阶段登记一个帧归还动作；它最早在**下一次** `finish_present` 才会被交出。
    pub fn submit(&mut self, release: T) {
        self.staged.push(release);
    }

    /// 一帧已经呈现完成后调用：归还上一批在途动作，并把本帧 staged 提升为在途。
    ///
    /// 返回值按提交顺序排列，调用方逐个执行（执行 `T` 才会真正把租约还给池子）。
    /// 分离「交出」与「执行」是为了让调用方能在合适的借用上下文里消费，队列本身不碰池。
    pub fn finish_present(&mut self) -> Vec<T> {
        let due = std::mem::take(&mut self.in_flight);
        self.in_flight = std::mem::take(&mut self.staged);
        due
    }

    /// 丢弃所有未归还动作（窗口销毁时调用；租约会由帧池的超时 sweep 兜底回收）。
    pub fn clear(&mut self) {
        self.staged.clear();
        self.in_flight.clear();
    }

    /// 尚未归还的动作总数（在途 + 本帧 staged）。
    pub fn len(&self) -> usize {
        self.staged.len() + self.in_flight.len()
    }

    /// 队列是否为空。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64) -> Instant {
        // 用固定基准 + 偏移，避免测试依赖真实时钟推进。
        static BASE: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        *BASE.get_or_init(Instant::now) + Duration::from_millis(ms)
    }

    #[test]
    fn ring_keeps_one_slot_in_reserve() {
        let mut pool = SurfaceFramePool::ring();
        assert_eq!(pool.capacity(), 3);
        assert_eq!(pool.max_in_flight(), 2);

        let first = pool.acquire(at(0));
        let second = pool.acquire(at(0));
        assert!(first.is_some());
        assert!(second.is_some());
        // 第 3 帧被挡住：留一个空槽给「上一帧仍被合成器引用」的情况。
        assert!(pool.acquire(at(0)).is_none());
        assert_eq!(pool.in_flight(), 2);
    }

    #[test]
    fn release_returns_slot_and_bumps_generation() {
        let mut pool = SurfaceFramePool::ring();
        let first = pool.acquire(at(0)).expect("空池应能取到槽位");
        let second = pool.acquire(at(0)).expect("第二个槽位");
        assert!(!pool.is_idle());

        assert!(pool.release(first));
        assert_eq!(pool.stats().released, 1);
        let third = pool.acquire(at(1)).expect("归还后应能再次取得槽位");
        assert!(pool.release(second));

        // 空槽 FIFO 轮转一圈后回到最初的槽位，代数必须已经变化。
        let fourth = pool.acquire(at(2)).expect("第四帧");
        assert_eq!(fourth.slot(), first.slot());
        assert_ne!(fourth.generation(), first.generation());
        // 旧租约迟到的 release 不能把新帧放掉。
        assert!(!pool.release(first));
        assert_eq!(pool.in_flight(), 2);
        assert!(pool.release(fourth));
        assert!(pool.release(third));
        assert!(pool.is_idle());
    }

    #[test]
    fn sweep_reclaims_after_timeout() {
        let mut pool = SurfaceFramePool::new(3, Duration::from_millis(250));
        let lease = pool.acquire(at(0)).expect("空池应能取到槽位");

        assert_eq!(pool.sweep(at(100)), 0, "未到超时不应回收");
        assert_eq!(pool.sweep(at(251)), 1, "超过超时应收敛槽位");
        assert_eq!(pool.stats().timed_out, 1);
        assert_eq!(pool.in_flight(), 0);
        assert!(!pool.release(lease), "被回收的租约不能再归还");
    }

    #[test]
    fn acquire_sweeps_before_blocking() {
        let mut pool = SurfaceFramePool::new(2, Duration::from_millis(50));
        let _first = pool.acquire(at(0)).expect("第 1 帧");
        // 2 槽池只允许 1 帧在途，此时应当被挡住。
        assert!(pool.acquire(at(10)).is_none());
        // 超时后 acquire 自己先回收，不需要调用方手动 sweep。
        assert!(pool.acquire(at(100)).is_some());
        assert_eq!(pool.stats().timed_out, 1);
    }

    #[test]
    fn release_queue_defers_by_one_present() {
        let mut queue = PresentReleaseQueue::new();
        queue.submit("f1");
        // 提交当帧不能归还：GPU 可能还在采样。
        assert!(queue.finish_present().is_empty());
        assert_eq!(queue.len(), 1);

        // 下一帧呈现后，f1 才交出。
        assert_eq!(queue.finish_present(), vec!["f1"]);
        assert!(queue.is_empty());
    }

    #[test]
    fn release_queue_keeps_submission_order() {
        let mut queue = PresentReleaseQueue::new();
        queue.submit(1);
        queue.submit(2);
        queue.finish_present(); // 提升为在途
        queue.submit(3);
        // 前两帧按提交顺序归还，本帧的 3 留到下一轮。
        assert_eq!(queue.finish_present(), vec![1, 2]);
        assert_eq!(queue.finish_present(), vec![3]);
    }

    #[test]
    fn release_queue_clear_drops_everything() {
        let mut queue = PresentReleaseQueue::new();
        queue.submit(1);
        queue.finish_present();
        queue.submit(2);
        assert_eq!(queue.len(), 2);
        queue.clear();
        assert!(queue.is_empty());
        assert!(queue.finish_present().is_empty());
    }

    /// 队列 + 帧池端到端：提交租约后隔一帧归还，槽位可再次 acquire。
    #[test]
    fn release_queue_returns_lease_to_pool_after_present() {
        let mut pool = SurfaceFramePool::ring();
        let mut queue = PresentReleaseQueue::<FrameLease>::new();
        let lease = pool.acquire(at(0)).expect("空池应能取到槽位");
        queue.submit(lease);
        assert_eq!(pool.in_flight(), 1);

        assert!(queue.finish_present().is_empty());
        assert_eq!(pool.in_flight(), 1, "提交当帧仍在途");
        for due in queue.finish_present() {
            assert!(pool.release(due));
        }
        assert!(pool.is_idle(), "隔一帧归还后槽位应全部空闲");
    }
}
