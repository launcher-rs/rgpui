//! 单线程 dispatcher：前台任务进主循环的 mpsc 队列，后台任务丢到工作线程队列。
//! 定时器由**一个** worker 线程配合最小堆统一到期，避免「每个定时器一个线程」随
//! 任务数线性膨胀；平台退出时可被立即唤醒并忘记所有未触发任务。

use parking_lot::{Condvar, Mutex};
use rgpui::{PlatformDispatcher, Priority, RunnableVariant};
use std::{
    cmp::Ordering,
    collections::BinaryHeap,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering as AtomicOrdering},
        mpsc,
    },
    thread::{self, ThreadId},
    time::{Duration, Instant},
};

type Runnable = (Priority, RunnableVariant);

/// 定时器条目。`Ord` 反向实现，使 due 最早（同一时刻按插入顺序）的条目位于堆顶。
struct TimerEntry {
    due: Instant,
    seq: u64,
    runnable: RunnableVariant,
}

impl PartialEq for TimerEntry {
    fn eq(&self, other: &Self) -> bool {
        self.due == other.due && self.seq == other.seq
    }
}

impl Eq for TimerEntry {}

impl PartialOrd for TimerEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for TimerEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        // BinaryHeap 是最大堆；反转比较让 due 最小、seq 最小者排在堆顶。
        other
            .due
            .cmp(&self.due)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

struct TimerQueueState {
    heap: BinaryHeap<TimerEntry>,
    next_seq: u64,
    /// 平台退出后置位：worker 立即唤醒、忘记所有未触发任务并结束。
    stopped: bool,
}

struct TimerQueue {
    state: Mutex<TimerQueueState>,
    condvar: Condvar,
    /// worker 结束后置位，供退出确认使用（不持有 JoinHandle 以避免自引用）。
    worker_exited: Arc<AtomicBool>,
}

impl TimerQueue {
    /// 通知 worker 停止：唤醒等待中的定时器线程，让它清理 pending 后退出。
    fn shutdown(&self) {
        let mut state = self.state.lock();
        if state.stopped {
            return;
        }
        state.stopped = true;
        self.condvar.notify_all();
    }
}

/// 单一定时器 worker：按 due 顺序唤醒，把到期的 runnable 送回前台队列由主循环执行。
///
/// 关键约束：runnable 可能包装 `!Send` 的 local task，绝不能在本线程 drop——只能通过
/// channel 交给主循环；退出时未触发的任务一律 `mem::forget`，与旧实现及各平台后端一致。
fn timer_worker(timers: Arc<TimerQueue>, foreground_tx: mpsc::Sender<Runnable>) {
    let exited = timers.worker_exited.clone();
    let mut state = timers.state.lock();
    loop {
        if state.stopped {
            // 平台退出：忘记所有尚未触发的定时器，避免跨线程 drop local task 断言。
            for entry in state.heap.drain() {
                std::mem::forget(entry.runnable);
            }
            break;
        }
        let Some(entry) = state.heap.peek() else {
            timers.condvar.wait(&mut state);
            continue;
        };
        let due = entry.due;
        if due > Instant::now() {
            timers.condvar.wait_until(&mut state, due);
            continue;
        }
        let entry = state.heap.pop().expect("peek 之后堆非空");
        drop(state);
        // 前台接收端消失说明主循环已退出；runnable 交给谁都无法安全执行，忘记它。
        if foreground_tx.send((Priority::Low, entry.runnable)).is_err() {
            let mut state = timers.state.lock();
            state.stopped = true;
            timers.condvar.notify_all();
            drop(state);
        }
        state = timers.state.lock();
    }
    exited.store(true, AtomicOrdering::Release);
}

pub(crate) struct TuiDispatcher {
    foreground_tx: mpsc::Sender<Runnable>,
    background_tx: mpsc::Sender<Runnable>,
    main_thread: ThreadId,
    timers: Arc<TimerQueue>,
}

impl TuiDispatcher {
    pub(crate) fn new(
        foreground_tx: mpsc::Sender<Runnable>,
        background_tx: mpsc::Sender<Runnable>,
    ) -> Arc<Self> {
        let timers = Arc::new(TimerQueue {
            state: Mutex::new(TimerQueueState {
                heap: BinaryHeap::new(),
                next_seq: 0,
                stopped: false,
            }),
            condvar: Condvar::new(),
            worker_exited: Arc::new(AtomicBool::new(false)),
        });
        let worker_timers = timers.clone();
        let worker_tx = foreground_tx.clone();
        // 单个 worker 服务所有定时器；创建失败时退化为无定时器（与旧实现一致）。
        thread::Builder::new()
            .name("tui-timer".into())
            .spawn(move || timer_worker(worker_timers, worker_tx))
            .ok();
        Arc::new(Self {
            foreground_tx,
            background_tx,
            main_thread: thread::current().id(),
            timers,
        })
    }
}

impl Drop for TuiDispatcher {
    fn drop(&mut self) {
        // 平台销毁：唤醒 worker，忘记所有未触发的定时器并让它退出。
        self.timers.shutdown();
    }
}

impl PlatformDispatcher for TuiDispatcher {
    fn is_main_thread(&self) -> bool {
        thread::current().id() == self.main_thread
    }

    fn dispatch(&self, runnable: RunnableVariant, priority: Priority) {
        if let Err(error) = self.background_tx.send((priority, runnable)) {
            let runnable = error.0.1;
            std::mem::forget(runnable);
        }
    }

    fn dispatch_on_main_thread(&self, runnable: RunnableVariant, priority: Priority) {
        if let Err(error) = self.foreground_tx.send((priority, runnable)) {
            let runnable = error.0.1;
            std::mem::forget(runnable);
        }
    }

    fn dispatch_after(&self, duration: Duration, runnable: RunnableVariant) {
        let mut state = self.timers.state.lock();
        if state.stopped {
            // 平台已退出：runnable 可能包装 local task，忘记而非跨线程 drop。
            std::mem::forget(runnable);
            return;
        }
        let seq = state.next_seq;
        state.next_seq += 1;
        state.heap.push(TimerEntry {
            due: Instant::now() + duration,
            seq,
            runnable,
        });
        self.timers.condvar.notify_one();
    }

    fn spawn_realtime(&self, f: Box<dyn FnOnce() + Send>) {
        thread::spawn(f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rgpui::BackgroundExecutor;
    use std::sync::Mutex as StdMutex;

    /// 构造一套与生产一致的运行时：后台 worker 线程 + 前台待 pump 的接收端。
    /// `timer()` 只在 `BackgroundExecutor` 上，且定时完成 runnable 会被送回前台队列。
    fn new_runtime() -> (
        Arc<TuiDispatcher>,
        mpsc::Receiver<Runnable>,
        BackgroundExecutor,
    ) {
        let (fg_tx, fg_rx) = mpsc::channel();
        let (bg_tx, bg_rx): (mpsc::Sender<Runnable>, mpsc::Receiver<Runnable>) = mpsc::channel();
        thread::Builder::new()
            .name("tui-test-worker".into())
            .spawn(move || {
                for (_, runnable) in bg_rx {
                    runnable.run();
                }
            })
            .expect("启动测试后台 worker");
        let dispatcher = TuiDispatcher::new(fg_tx, bg_tx);
        let background = BackgroundExecutor::new(dispatcher.clone());
        (dispatcher, fg_rx, background)
    }

    /// 在主测试线程执行一个前台 runnable（定时器完成时唤醒等待的 task）。
    fn pump_once(rx: &mpsc::Receiver<Runnable>) -> bool {
        match rx.try_recv() {
            Ok((_, runnable)) => {
                runnable.run();
                true
            }
            Err(_) => false,
        }
    }

    /// 定时器行为本身依赖真实时间流逝，故用带截止时间的轮询（对齐上游测试口径）。
    fn spin_until(deadline: Instant, mut done: impl FnMut() -> bool) -> bool {
        while Instant::now() < deadline {
            if done() {
                return true;
            }
            thread::sleep(Duration::from_millis(1));
        }
        done()
    }

    fn wait_worker_exit(dispatcher: &TuiDispatcher) -> bool {
        spin_until(Instant::now() + Duration::from_secs(5), || {
            dispatcher
                .timers
                .worker_exited
                .load(AtomicOrdering::Acquire)
        })
    }

    #[test]
    fn timers_fire_in_due_order() {
        let (dispatcher, fg_rx, background) = new_runtime();
        let fired = Arc::new(StdMutex::new(Vec::new()));
        let started = Arc::new(AtomicUsize::new(0));

        // 创建顺序与到期顺序不一致：2(60ms) → 3(400ms) → 1(900ms)。
        // 间隔取宽一些并等待三个任务都进入 `timer.await`，避免 CI 上后台线程迟到轮询时
        // 按创建顺序直接完成（或注册时刻抖动）造成假失败。
        for (id, ms) in [(1u8, 900u64), (2, 60), (3, 400)] {
            let timer = background.timer(Duration::from_millis(ms));
            let fired = fired.clone();
            let started = started.clone();
            background
                .spawn(async move {
                    started.fetch_add(1, AtomicOrdering::SeqCst);
                    timer.await;
                    fired.lock().unwrap().push(id);
                })
                .detach();
        }
        let all_waiting = spin_until(Instant::now() + Duration::from_secs(5), || {
            started.load(AtomicOrdering::SeqCst) == 3
        });
        assert!(all_waiting, "三个定时任务应在超时前全部开始等待");

        let deadline = Instant::now() + Duration::from_secs(5);
        while fired.lock().unwrap().len() < 3 && Instant::now() < deadline {
            pump_once(&fg_rx);
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            *fired.lock().unwrap(),
            vec![2, 3, 1],
            "定时器应按到期顺序触发，而非创建顺序"
        );
        // 显式 shutdown，避免测试结束时后台 worker 持有未清理的定时器。
        dispatcher.timers.shutdown();
    }

    #[test]
    fn shutdown_stops_worker_and_drops_pending_timers() {
        let (dispatcher, fg_rx, background) = new_runtime();
        // 一个很久以后才到期的定时器：正常路径不会在测试期内触发。
        let timer = background.timer(Duration::from_secs(3600));
        let fired = Arc::new(AtomicBool::new(false));
        let flag = fired.clone();
        background
            .spawn(async move {
                timer.await;
                flag.store(true, AtomicOrdering::SeqCst);
            })
            .detach();

        assert!(
            !dispatcher
                .timers
                .worker_exited
                .load(AtomicOrdering::Acquire),
            "worker 不应在 shutdown 前退出"
        );

        dispatcher.timers.shutdown();
        assert!(
            wait_worker_exit(&dispatcher),
            "worker 应在 shutdown 后立即退出，而非等到定时器到期"
        );

        // 尽力 pump：未触发的定时器永远不会送回前台，等待的 task 不会完成。
        for _ in 0..16 {
            pump_once(&fg_rx);
        }
        assert!(
            !fired.load(AtomicOrdering::SeqCst),
            "已取消的定时器不应触发"
        );
    }

    #[test]
    fn dispatch_after_after_shutdown_forgets_without_queuing() {
        let (dispatcher, fg_rx, background) = new_runtime();
        dispatcher.timers.shutdown();
        assert!(wait_worker_exit(&dispatcher));

        // shutdown 后再创建定时器：runnable 应被就地 forget，不进前台队列。
        let _timer = background.timer(Duration::from_millis(1));
        thread::sleep(Duration::from_millis(50));
        assert!(
            !pump_once(&fg_rx),
            "shutdown 后新建的定时器不应产生前台任务"
        );
    }

    #[test]
    fn drop_stops_worker() {
        let (fg_tx, _fg_rx) = mpsc::channel();
        let (bg_tx, _bg_rx) = mpsc::channel();
        let dispatcher = TuiDispatcher::new(fg_tx, bg_tx);
        let exited = dispatcher.timers.worker_exited.clone();
        drop(dispatcher);
        let stopped = spin_until(Instant::now() + Duration::from_secs(5), || {
            exited.load(AtomicOrdering::Acquire)
        });
        assert!(stopped, "dispatcher 销毁应唤醒 worker 清理 pending 后退出");
    }
}
