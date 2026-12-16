//! 单线程 dispatcher：前台任务进主循环的 mpsc 队列，后台任务丢到工作线程队列。
//! POC 阶段故意保持简单——不做优先级排序、不做高精度定时器。

use rgpui::{PlatformDispatcher, Priority, RunnableVariant};
use std::{
    sync::{Arc, mpsc},
    thread::{self, ThreadId},
    time::Duration,
};

pub(crate) struct TuiDispatcher {
    foreground_tx: mpsc::Sender<(Priority, RunnableVariant)>,
    background_tx: mpsc::Sender<(Priority, RunnableVariant)>,
    main_thread: ThreadId,
}

impl TuiDispatcher {
    pub(crate) fn new(
        foreground_tx: mpsc::Sender<(Priority, RunnableVariant)>,
        background_tx: mpsc::Sender<(Priority, RunnableVariant)>,
    ) -> Arc<Self> {
        Arc::new(Self {
            foreground_tx,
            background_tx,
            main_thread: thread::current().id(),
        })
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
        let tx = self.foreground_tx.clone();
        if thread::Builder::new()
            .name("tui-timer".into())
            .spawn(move || {
                thread::sleep(duration);
                if let Err(error) = tx.send((Priority::Low, runnable)) {
                    let runnable = error.0;
                    // 主循环已退出， receiver 不存在。runnable 可能包装 !Send
                    // future（例如 cx.spawn 的 local task），在这个定时器线程
                    // 上 drop 会触发 rgpui 的「task dropped by another thread」
                    // 断言。与上游 LinuxDispatcher 一致：忘记它而不是 drop。
                    std::mem::forget(runnable);
                }
            })
            .is_err()
        {
            // 线程创建失败：runnable 就地丢弃，等价于任务取消。
        }
    }

    fn spawn_realtime(&self, f: Box<dyn FnOnce() + Send>) {
        thread::spawn(f);
    }
}
