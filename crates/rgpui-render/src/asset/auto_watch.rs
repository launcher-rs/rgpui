//! 后台自动文件监听：由调用方帧节拍驱动、在 [`BackgroundExecutor`] 上采集元数据快照。
//!
//! 与 [`super::server::AssetWatcher`] 的显式 `check()` 不同，本模块把「何时扫描」
//! 交给调用方的 `tick()` 计数（例如应用动画帧），把「扫描文件」放到后台执行器，
//! 前台只做非阻塞的 `poll()` / `tick()` 收取完成槽并比对快照。无系统时钟、无后台
//! 常驻线程，任务由测试调度器驱动，便于确定性回放与单测。

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use rgpui::BackgroundExecutor;

use super::reader::{AssetKey, ResourceMeta, ResourceReader};
use super::server::{AssetChange, AssetEvent, AssetServer, diff_snapshots};

/// 自动监听的对外可见阶段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoWatchPhase {
    /// 空闲，等待下一次 `tick()` 或 [`AutoWatcher::rescan`]。
    Idle,
    /// 后台正在采集元数据快照。
    Scanning,
}

/// 自动监听状态机：仅在 `Scanning` 状态下持有后台完成槽。
enum AutoWatchState {
    Idle,
    Scanning(Arc<Mutex<Option<Snapshot>>>),
}

/// 元数据快照（按资源键升序）。
type Snapshot = BTreeMap<AssetKey, ResourceMeta>;

/// 自动监听配置。
#[derive(Clone, Copy, Debug)]
pub struct AutoWatchConfig {
    /// 每隔多少个 tick 发起一次后台扫描（0 归一化为 1）。
    pub interval_ticks: u32,
    /// 构造后是否立即发起首次扫描。
    pub scan_on_start: bool,
}

impl Default for AutoWatchConfig {
    fn default() -> Self {
        Self {
            // 默认 30 帧扫描一次，兼顾响应与文件遍历开销。
            interval_ticks: 30,
            scan_on_start: true,
        }
    }
}

/// 后台自动监听器：把磁盘/资源读取器的元数据变化转换为 [`AssetChange`]。
pub struct AutoWatcher<R: ResourceReader + 'static> {
    reader: Arc<R>,
    executor: BackgroundExecutor,
    config: AutoWatchConfig,
    snapshots: Snapshot,
    state: AutoWatchState,
    ticks: u32,
    scans: u64,
}

impl<R: ResourceReader + 'static> AutoWatcher<R> {
    /// 以默认配置构造监听器；默认在构造时立即发起首次扫描。
    pub fn new(reader: Arc<R>, executor: BackgroundExecutor) -> Self {
        Self::with_config(reader, executor, AutoWatchConfig::default())
    }

    /// 以指定配置构造监听器。
    pub fn with_config(
        reader: Arc<R>,
        executor: BackgroundExecutor,
        config: AutoWatchConfig,
    ) -> Self {
        let mut watcher = Self {
            reader,
            executor,
            config,
            snapshots: Snapshot::new(),
            state: AutoWatchState::Idle,
            ticks: 0,
            scans: 0,
        };
        if config.scan_on_start {
            watcher.rescan();
        }
        watcher
    }

    /// 返回底层读取器（便于与 [`AssetServer`] 共享同一数据源）。
    pub fn reader(&self) -> &Arc<R> {
        &self.reader
    }

    /// 当前配置。
    pub fn config(&self) -> AutoWatchConfig {
        self.config
    }

    /// 更新配置；缩小间隔时不会立即触发扫描，由下一次 `tick()` 决定。
    pub fn set_config(&mut self, config: AutoWatchConfig) {
        self.config = config;
    }

    /// 当前阶段。
    pub fn phase(&self) -> AutoWatchPhase {
        match self.state {
            AutoWatchState::Idle => AutoWatchPhase::Idle,
            AutoWatchState::Scanning(_) => AutoWatchPhase::Scanning,
        }
    }

    /// 是否有后台扫描尚未收取结果。
    pub fn is_scanning(&self) -> bool {
        matches!(self.state, AutoWatchState::Scanning(_))
    }

    /// 已发起的后台扫描次数（含尚未完成的扫描）。
    pub fn scans(&self) -> u64 {
        self.scans
    }

    /// 已确认快照中的资源数量。
    pub fn tracked(&self) -> usize {
        self.snapshots.len()
    }

    /// 立即发起一次后台扫描；已有扫描在途时返回 `false` 且不重复派发。
    pub fn rescan(&mut self) -> bool {
        if !matches!(self.state, AutoWatchState::Idle) {
            return false;
        }
        let slot: Arc<Mutex<Option<Snapshot>>> = Arc::new(Mutex::new(None));
        let reader = Arc::clone(&self.reader);
        let write_slot = Arc::clone(&slot);
        // 分离后台任务使其运行至完成；直接丢弃 Task 会立即取消扫描。
        self.executor
            .spawn(async move {
                let mut snapshot = Snapshot::new();
                for key in reader.keys() {
                    if let Some(meta) = reader.metadata(&key) {
                        snapshot.insert(key, meta);
                    }
                }
                if let Ok(mut guard) = write_slot.lock() {
                    *guard = Some(snapshot);
                }
            })
            .detach();
        self.state = AutoWatchState::Scanning(slot);
        self.ticks = 0;
        self.scans = self.scans.saturating_add(1);
        true
    }

    /// 非阻塞收取已完成的扫描结果，返回与上一次快照的差异。
    pub fn poll(&mut self) -> Vec<AssetChange> {
        let slot = match &self.state {
            AutoWatchState::Scanning(slot) => Arc::clone(slot),
            AutoWatchState::Idle => return Vec::new(),
        };
        let Some(current) = slot.lock().ok().and_then(|mut guard| guard.take()) else {
            return Vec::new();
        };
        self.state = AutoWatchState::Idle;
        let changes = diff_snapshots(&self.snapshots, &current);
        self.snapshots = current;
        changes
    }

    /// 推进一次帧节拍：达到间隔且空闲时发起后台扫描，并收取一次已完成结果。
    pub fn tick(&mut self) -> Vec<AssetChange> {
        self.ticks = self.ticks.saturating_add(1);
        if matches!(self.state, AutoWatchState::Idle)
            && self.ticks >= self.config.interval_ticks.max(1)
        {
            self.rescan();
        }
        self.poll()
    }

    /// 收取变更并立即应用到资源服务器；返回服务器产生的加载/重载事件。
    pub fn apply_to(
        &mut self,
        server: &mut AssetServer<R>,
        executor: Option<&BackgroundExecutor>,
    ) -> Vec<AssetEvent> {
        let changes = self.poll();
        server.apply_changes(&changes, executor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset::reader::MemoryReader;
    use rgpui::{BackgroundExecutor, TestDispatcher};

    /// 构造确定性的测试后台执行器。
    fn test_executor() -> (TestDispatcher, BackgroundExecutor) {
        let dispatcher = TestDispatcher::new(0);
        let executor = BackgroundExecutor::new(Arc::new(dispatcher.clone()));
        (dispatcher, executor)
    }

    #[test]
    fn auto_watcher_detects_add_modify_remove_by_ticks() {
        let (dispatcher, executor) = test_executor();
        let reader = MemoryReader::new();
        reader.insert("a.json", b"v1".to_vec());
        let mut watcher = AutoWatcher::with_config(
            Arc::new(reader.clone()),
            executor,
            AutoWatchConfig {
                interval_ticks: 3,
                scan_on_start: true,
            },
        );
        assert_eq!(watcher.phase(), AutoWatchPhase::Scanning);
        assert_eq!(watcher.scans(), 1);
        // 后台扫描尚未运行时，前台 poll 不阻塞也不产生变更。
        assert_eq!(watcher.poll(), Vec::<AssetChange>::new());

        dispatcher.run_until_parked();
        assert_eq!(
            watcher.poll(),
            vec![AssetChange::Added(AssetKey::new("a.json"))]
        );
        assert_eq!(watcher.phase(), AutoWatchPhase::Idle);
        assert_eq!(watcher.tracked(), 1);

        // 两次 tick 不触发扫描，第三次发起新扫描。
        reader.insert("b.json", b"new".to_vec());
        assert_eq!(watcher.tick(), Vec::<AssetChange>::new());
        assert_eq!(watcher.tick(), Vec::<AssetChange>::new());
        assert_eq!(watcher.scans(), 1);
        assert_eq!(watcher.tick(), Vec::<AssetChange>::new());
        assert_eq!(watcher.scans(), 2);
        dispatcher.run_until_parked();
        assert_eq!(
            watcher.tick(),
            vec![AssetChange::Added(AssetKey::new("b.json"))]
        );

        reader.insert("a.json", b"v2-changed".to_vec());
        assert!(watcher.rescan());
        dispatcher.run_until_parked();
        assert_eq!(
            watcher.poll(),
            vec![AssetChange::Modified(AssetKey::new("a.json"))]
        );

        assert!(reader.remove(&AssetKey::new("b.json")));
        assert!(watcher.rescan());
        dispatcher.run_until_parked();
        assert_eq!(
            watcher.poll(),
            vec![AssetChange::Removed(AssetKey::new("b.json"))]
        );
        assert_eq!(watcher.tracked(), 1);
    }

    #[test]
    fn auto_watcher_coalesces_scans_and_manual_rescan() {
        let (dispatcher, executor) = test_executor();
        let reader = MemoryReader::new();
        reader.insert("a.json", b"v1".to_vec());
        let mut watcher = AutoWatcher::with_config(
            Arc::new(reader),
            executor,
            AutoWatchConfig {
                interval_ticks: 1,
                scan_on_start: false,
            },
        );
        assert_eq!(watcher.phase(), AutoWatchPhase::Idle);
        assert_eq!(watcher.scans(), 0);
        assert_eq!(watcher.tick(), Vec::<AssetChange>::new());
        assert_eq!(watcher.scans(), 1);
        // 扫描在途时重复 tick / rescan 不产生额外后台任务。
        for _ in 0..5 {
            assert_eq!(watcher.tick(), Vec::<AssetChange>::new());
        }
        assert!(!watcher.rescan());
        assert_eq!(watcher.scans(), 1);
        dispatcher.run_until_parked();
        assert_eq!(
            watcher.poll(),
            vec![AssetChange::Added(AssetKey::new("a.json"))]
        );
        assert_eq!(watcher.phase(), AutoWatchPhase::Idle);
        assert!(watcher.rescan());
        assert_eq!(watcher.scans(), 2);
    }

    #[test]
    fn auto_watcher_applies_changes_to_server() {
        let (dispatcher, executor) = test_executor();
        let reader = MemoryReader::new();
        reader.insert("a.json", b"v1".to_vec());
        let mut watcher = AutoWatcher::new(Arc::new(reader.clone()), executor.clone());
        let mut server = AssetServer::new(Arc::clone(watcher.reader()));
        // 后台监听 + 后台异步加载：分别驱动扫描与读取任务。
        dispatcher.run_until_parked();
        let mut events = watcher.apply_to(&mut server, Some(&executor));
        dispatcher.run_until_parked();
        events.extend(server.poll());
        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            AssetEvent::Loaded { version, .. } if version.0 == 1
        ));
        assert_eq!(server.get(&AssetKey::new("a.json")).unwrap().bytes, b"v1");

        reader.insert("a.json", b"v2".to_vec());
        assert!(watcher.rescan());
        dispatcher.run_until_parked();
        let mut events = watcher.apply_to(&mut server, Some(&executor));
        dispatcher.run_until_parked();
        events.extend(server.poll());
        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            AssetEvent::Reloaded { version, .. } if version.0 == 2
        ));
        assert_eq!(server.get(&AssetKey::new("a.json")).unwrap().bytes, b"v2");

        assert!(reader.remove(&AssetKey::new("a.json")));
        assert!(watcher.rescan());
        dispatcher.run_until_parked();
        let mut events = watcher.apply_to(&mut server, Some(&executor));
        dispatcher.run_until_parked();
        events.extend(server.poll());
        assert_eq!(
            events,
            vec![AssetEvent::Removed {
                key: AssetKey::new("a.json")
            }]
        );
        assert!(server.is_empty());
    }

    #[test]
    fn auto_watcher_detects_disk_changes() {
        use crate::asset::reader::FileReader;

        let (dispatcher, executor) = test_executor();
        let root = std::env::temp_dir().join(format!("rgpui_auto_watch_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("demo.json");
        std::fs::write(&path, b"v1").unwrap();
        let reader = Arc::new(FileReader::new(&root));
        let mut watcher = AutoWatcher::new(Arc::clone(&reader), executor);
        let mut server = AssetServer::new(reader);

        dispatcher.run_until_parked();
        assert_eq!(
            watcher.apply_to(&mut server, None),
            vec![AssetEvent::Loaded {
                key: AssetKey::new("demo.json"),
                version: crate::asset::reader::AssetVersion(1),
                checksum: crate::asset::reader::AssetChecksum::of(b"v1"),
                bytes: 2,
            }]
        );

        // 写入不同长度的内容，确保元数据 size 变化即可触发修改检测。
        std::fs::write(&path, b"v2-updated").unwrap();
        assert!(watcher.rescan());
        dispatcher.run_until_parked();
        let events = watcher.apply_to(&mut server, None);
        assert_eq!(events.len(), 1);
        assert!(matches!(&events[0], AssetEvent::Reloaded { bytes: 10, .. }));

        std::fs::remove_file(&path).unwrap();
        assert!(watcher.rescan());
        dispatcher.run_until_parked();
        assert_eq!(
            watcher.apply_to(&mut server, None),
            vec![AssetEvent::Removed {
                key: AssetKey::new("demo.json")
            }]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn auto_watcher_normalizes_zero_interval() {
        let (dispatcher, executor) = test_executor();
        let reader = MemoryReader::new();
        reader.insert("a.json", b"data".to_vec());
        let mut watcher = AutoWatcher::with_config(
            Arc::new(reader),
            executor,
            AutoWatchConfig {
                interval_ticks: 0,
                scan_on_start: false,
            },
        );
        assert_eq!(watcher.tick(), Vec::<AssetChange>::new());
        assert_eq!(watcher.scans(), 1);
        dispatcher.run_until_parked();
        assert_eq!(
            watcher.tick(),
            vec![AssetChange::Added(AssetKey::new("a.json"))]
        );
    }
}
