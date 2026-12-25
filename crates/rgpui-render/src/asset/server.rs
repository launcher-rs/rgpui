//! 版本化资源缓存、后台异步加载与显式热重载检测。
//!
//! 前台线程只做非阻塞的 `poll()`：异步读取由调用方提供的 [`BackgroundExecutor`]
//! 驱动，结果经共享完成槽回传，定时器与系统时钟完全不参与，便于确定性回放与单测。

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use rgpui::BackgroundExecutor;

use super::reader::{
    AssetChecksum, AssetError, AssetKey, AssetVersion, ResourceMeta, ResourceReader,
};

/// 资源加载结果（完成槽载荷）。
pub type AssetLoadOutcome = Result<(Vec<u8>, Option<ResourceMeta>), AssetError>;
/// 共享完成槽：同一资源键的重复请求合并为一次后台读取。
type Completion = Arc<Mutex<Option<AssetLoadOutcome>>>;

/// 资产状态（显式状态机）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssetState {
    /// 正在后台读取。
    Loading,
    /// 已缓存对应版本。
    Ready(AssetVersion),
    /// 最近一次加载失败；`previous` 表示仍保留的上一次成功版本。
    Failed {
        /// 失败原因。
        message: String,
        /// 上一次成功版本（若有）。
        previous: Option<AssetVersion>,
    },
}

/// 缓存中的资产条目。
#[derive(Clone, Debug)]
pub struct AssetEntry {
    /// 原始字节。
    pub bytes: Vec<u8>,
    /// 内容校验和。
    pub checksum: AssetChecksum,
    /// 当前版本号。
    pub version: AssetVersion,
    /// 读取时的元数据（若有）。
    pub meta: Option<ResourceMeta>,
}

/// 资产服务器产生的事件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssetEvent {
    /// 首次加载成功。
    Loaded {
        /// 资源键。
        key: AssetKey,
        /// 分配的版本号。
        version: AssetVersion,
        /// 内容校验和。
        checksum: AssetChecksum,
        /// 字节长度。
        bytes: usize,
    },
    /// 热重载成功。
    Reloaded {
        /// 资源键。
        key: AssetKey,
        /// 新版本号。
        version: AssetVersion,
        /// 新内容校验和。
        checksum: AssetChecksum,
        /// 字节长度。
        bytes: usize,
    },
    /// 加载失败（含原因）。
    Failed {
        /// 资源键。
        key: AssetKey,
        /// 错误描述。
        message: String,
    },
    /// 缓存条目被移除。
    Removed {
        /// 资源键。
        key: AssetKey,
    },
}

/// 待完成的加载凭据：可克隆、可丢弃，服务器始终能收取结果。
#[derive(Clone, Debug)]
pub struct AssetTicket {
    key: AssetKey,
    completion: Completion,
}

impl AssetTicket {
    /// 无阻塞地读取本次加载结果（不消耗服务器的事件通知）；尚未完成时返回 `None`。
    pub fn poll(&self) -> Option<AssetLoadOutcome> {
        self.completion
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().cloned())
    }

    /// 资源键。
    pub fn key(&self) -> &AssetKey {
        &self.key
    }

    /// 该加载是否已完成。
    pub fn is_ready(&self) -> bool {
        self.completion
            .lock()
            .map(|slot| slot.is_some())
            .unwrap_or(false)
    }
}

/// 资源变更（供 [`AssetWatcher`] 输出与 [`AssetServer::apply_changes`] 消费）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssetChange {
    /// 新增资源。
    Added(AssetKey),
    /// 内容修订号或大小变化。
    Modified(AssetKey),
    /// 资源被删除。
    Removed(AssetKey),
}

/// 比较两份元数据快照，按资源键升序产出新增、修改与删除。
pub(crate) fn diff_snapshots(
    old: &BTreeMap<AssetKey, ResourceMeta>,
    current: &BTreeMap<AssetKey, ResourceMeta>,
) -> Vec<AssetChange> {
    let mut changes = Vec::new();
    for (key, meta) in current {
        match old.get(key) {
            None => changes.push(AssetChange::Added(key.clone())),
            Some(previous) if *previous != *meta => {
                changes.push(AssetChange::Modified(key.clone()))
            }
            _ => {}
        }
    }
    for key in old.keys() {
        if !current.contains_key(key) {
            changes.push(AssetChange::Removed(key.clone()));
        }
    }
    changes
}

/// 版本化资源服务器。
pub struct AssetServer<R: ResourceReader + 'static> {
    reader: Arc<R>,
    entries: BTreeMap<AssetKey, AssetEntry>,
    inflight: BTreeMap<AssetKey, Completion>,
    failures: BTreeMap<AssetKey, String>,
    next_version: u64,
}

impl<R: ResourceReader + 'static> AssetServer<R> {
    /// 以资源读取器构造空服务器。
    pub fn new(reader: Arc<R>) -> Self {
        Self {
            reader,
            entries: BTreeMap::new(),
            inflight: BTreeMap::new(),
            failures: BTreeMap::new(),
            next_version: 1,
        }
    }

    /// 返回底层读取器。
    pub fn reader(&self) -> &Arc<R> {
        &self.reader
    }

    /// 查询已缓存的资产条目。
    pub fn get(&self, key: &AssetKey) -> Option<&AssetEntry> {
        self.entries.get(key)
    }

    /// 查询资产状态。
    pub fn state(&self, key: &AssetKey) -> AssetState {
        let previous = self.entries.get(key).map(|entry| entry.version);
        if let Some(message) = self.failures.get(key) {
            return AssetState::Failed {
                message: message.clone(),
                previous,
            };
        }
        if self.inflight.contains_key(key) {
            return AssetState::Loading;
        }
        match previous {
            Some(version) => AssetState::Ready(version),
            None => AssetState::Failed {
                message: AssetError::NotFound(key.clone()).to_string(),
                previous: None,
            },
        }
    }

    /// 已缓存资产数量。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否没有缓存资产。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 已缓存资产键（升序）。
    pub fn keys(&self) -> Vec<AssetKey> {
        self.entries.keys().cloned().collect()
    }

    /// 加载资源：命中缓存时返回已完成的凭据，否则发起读取。
    ///
    /// 传入 `Some(executor)` 时在后台线程读取（前台不阻塞）；传入 `None` 时同步读取，
    /// 仅建议对内存读取器或测试使用。随后调用 [`Self::poll`] 收取版本化事件。
    pub fn load(
        &mut self,
        key: AssetKey,
        executor: Option<&BackgroundExecutor>,
    ) -> Result<AssetTicket, AssetError> {
        if let Some(completion) = self.inflight.get(&key) {
            return Ok(AssetTicket {
                key,
                completion: Arc::clone(completion),
            });
        }
        if self.entries.contains_key(&key) {
            let completion: Completion = Arc::new(Mutex::new(None));
            return Ok(AssetTicket { key, completion });
        }
        self.start_load(key, executor)
    }

    /// 强制重新加载资源（即使缓存命中），用于热重载与手动刷新。
    pub fn reload(
        &mut self,
        key: AssetKey,
        executor: Option<&BackgroundExecutor>,
    ) -> Result<AssetTicket, AssetError> {
        if let Some(completion) = self.inflight.get(&key) {
            return Ok(AssetTicket {
                key,
                completion: Arc::clone(completion),
            });
        }
        self.start_load(key, executor)
    }

    /// 移除缓存条目，返回 `Removed` 事件。
    pub fn invalidate(&mut self, key: &AssetKey) -> Vec<AssetEvent> {
        self.inflight.remove(key);
        self.failures.remove(key);
        if self.entries.remove(key).is_some() {
            vec![AssetEvent::Removed { key: key.clone() }]
        } else {
            Vec::new()
        }
    }

    /// 收取所有已完成的后台/同步加载结果并更新缓存。
    pub fn poll(&mut self) -> Vec<AssetEvent> {
        let mut events = Vec::new();
        let completed: Vec<AssetKey> = self
            .inflight
            .iter()
            .filter_map(|(key, completion)| {
                completion
                    .lock()
                    .ok()
                    .filter(|slot| slot.is_some())
                    .map(|_| key.clone())
            })
            .collect();
        for key in completed {
            let Some(completion) = self.inflight.remove(&key) else {
                continue;
            };
            let outcome = completion.lock().ok().and_then(|mut slot| slot.take());
            let Some(outcome) = outcome else {
                continue;
            };
            match outcome {
                Ok((bytes, meta)) => {
                    let version = AssetVersion(self.next_version);
                    self.next_version = self.next_version.saturating_add(1);
                    let checksum = AssetChecksum::of(&bytes);
                    let len = bytes.len();
                    let existed = self.entries.contains_key(&key);
                    self.failures.remove(&key);
                    self.entries.insert(
                        key.clone(),
                        AssetEntry {
                            bytes,
                            checksum,
                            version,
                            meta,
                        },
                    );
                    events.push(if existed {
                        AssetEvent::Reloaded {
                            key,
                            version,
                            checksum,
                            bytes: len,
                        }
                    } else {
                        AssetEvent::Loaded {
                            key,
                            version,
                            checksum,
                            bytes: len,
                        }
                    });
                }
                Err(err) => {
                    let message = err.to_string();
                    self.failures.insert(key.clone(), message.clone());
                    events.push(AssetEvent::Failed { key, message });
                }
            }
        }
        events
    }

    /// 应用 [`AssetWatcher::check`] 产出的变更列表，自动失效并重新加载。
    pub fn apply_changes(
        &mut self,
        changes: &[AssetChange],
        executor: Option<&BackgroundExecutor>,
    ) -> Vec<AssetEvent> {
        let mut events = Vec::new();
        for change in changes {
            match change {
                AssetChange::Added(key) | AssetChange::Modified(key) => {
                    if let Err(err) = self.reload(key.clone(), executor) {
                        events.push(AssetEvent::Failed {
                            key: key.clone(),
                            message: err.to_string(),
                        });
                    }
                }
                AssetChange::Removed(key) => {
                    events.extend(self.invalidate(key));
                }
            }
        }
        events.extend(self.poll());
        events
    }

    /// 发起一次加载并登记到 in-flight 表；返回可轮询的凭据。
    fn start_load(
        &mut self,
        key: AssetKey,
        executor: Option<&BackgroundExecutor>,
    ) -> Result<AssetTicket, AssetError> {
        let completion: Completion = Arc::new(Mutex::new(None));
        self.inflight.insert(key.clone(), Arc::clone(&completion));
        if let Some(executor) = executor {
            let reader = Arc::clone(&self.reader);
            let read_key = key.clone();
            let slot = Arc::clone(&completion);
            // 分离后台任务使其运行至完成；直接丢弃 Task 会立即取消读取。
            executor
                .spawn(async move {
                    let meta = reader.metadata(&read_key);
                    let outcome = reader.read(&read_key).map(|bytes| (bytes, meta));
                    if let Ok(mut guard) = slot.lock() {
                        *guard = Some(outcome);
                    }
                })
                .detach();
        } else {
            let meta = self.reader.metadata(&key);
            let outcome = self.reader.read(&key).map(|bytes| (bytes, meta));
            if let Ok(mut guard) = completion.lock() {
                *guard = Some(outcome);
            }
        }
        Ok(AssetTicket { key, completion })
    }
}

/// 显式资源变更检测器：无后台轮询、无系统时钟，调用 `check()` 比较元数据快照。
pub struct AssetWatcher<R: ResourceReader + 'static> {
    reader: Arc<R>,
    snapshots: BTreeMap<AssetKey, ResourceMeta>,
}

impl<R: ResourceReader + 'static> AssetWatcher<R> {
    /// 以读取器构造检测器；首次 `check()` 会把现有资源报告为 `Added`。
    pub fn new(reader: Arc<R>) -> Self {
        Self {
            reader,
            snapshots: BTreeMap::new(),
        }
    }

    /// 检测自上次调用以来的新增、修改与删除，并更新内部快照。
    pub fn check(&mut self) -> Vec<AssetChange> {
        let mut current = BTreeMap::new();
        for key in self.reader.keys() {
            if let Some(meta) = self.reader.metadata(&key) {
                current.insert(key, meta);
            }
        }
        let changes = diff_snapshots(&self.snapshots, &current);
        self.snapshots = current;
        changes
    }

    /// 返回检测器使用的读取器（便于与 [`AssetServer`] 共享同一数据源）。
    pub fn reader(&self) -> &Arc<R> {
        &self.reader
    }

    /// 当前快照条目数。
    pub fn tracked(&self) -> usize {
        self.snapshots.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset::reader::MemoryReader;

    #[test]
    fn load_poll_and_versioning() {
        let reader = MemoryReader::new();
        reader.insert("a.json", b"v1".to_vec());
        let mut server = AssetServer::new(Arc::new(reader));
        assert_eq!(
            server.state(&AssetKey::new("a.json")),
            AssetState::Failed {
                message: "资源不存在：a.json".into(),
                previous: None,
            }
        );
        let _ = server.load(AssetKey::new("a.json"), None).unwrap();
        let events = server.poll();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            AssetEvent::Loaded { key, version: AssetVersion(1), bytes: 2, .. }
                if key.as_str() == "a.json"
        ));
        assert_eq!(server.get(&AssetKey::new("a.json")).unwrap().bytes, b"v1");
        assert_eq!(
            server.state(&AssetKey::new("a.json")),
            AssetState::Ready(AssetVersion(1))
        );
        // 缓存命中不产生新事件、不递增版本。
        let _ = server.load(AssetKey::new("a.json"), None).unwrap();
        assert!(server.poll().is_empty());
        assert_eq!(server.len(), 1);
    }

    #[test]
    fn reload_and_invalidate() {
        let reader = MemoryReader::new();
        reader.insert("a.json", b"v1".to_vec());
        let mut server = AssetServer::new(Arc::new(reader.clone()));
        let _ = server.load(AssetKey::new("a.json"), None).unwrap();
        assert_eq!(server.poll().len(), 1);

        reader.insert("a.json", b"v2-updated".to_vec());
        let _ = server.reload(AssetKey::new("a.json"), None).unwrap();
        let events = server.poll();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            AssetEvent::Reloaded {
                version: AssetVersion(2),
                bytes: 10,
                ..
            }
        ));
        assert_eq!(
            server.get(&AssetKey::new("a.json")).unwrap().checksum,
            AssetChecksum::of(b"v2-updated")
        );

        let removed = server.invalidate(&AssetKey::new("a.json"));
        assert_eq!(
            removed,
            vec![AssetEvent::Removed {
                key: AssetKey::new("a.json")
            }]
        );
        assert!(server.is_empty());
    }

    #[test]
    fn failure_keeps_previous_version() {
        let reader = MemoryReader::new();
        reader.insert("a.json", b"ok".to_vec());
        let mut server = AssetServer::new(Arc::new(reader.clone()));
        let _ = server.load(AssetKey::new("a.json"), None).unwrap();
        assert_eq!(server.poll().len(), 1);

        reader.remove(&AssetKey::new("a.json"));
        let ticket = server.reload(AssetKey::new("a.json"), None).unwrap();
        assert!(ticket.is_ready());
        assert!(matches!(ticket.poll(), Some(Err(AssetError::NotFound(_)))));
        let events = server.poll();
        assert_eq!(events.len(), 1);
        assert!(matches!(&events[0], AssetEvent::Failed { key, .. } if key.as_str() == "a.json"));
        assert_eq!(server.get(&AssetKey::new("a.json")).unwrap().bytes, b"ok");
        assert!(matches!(
            server.state(&AssetKey::new("a.json")),
            AssetState::Failed {
                previous: Some(AssetVersion(1)),
                ..
            }
        ));
    }

    #[test]
    fn watcher_detects_add_modify_remove() {
        let reader = MemoryReader::new();
        reader.insert("a.json", b"v1".to_vec());
        let mut watcher = AssetWatcher::new(Arc::new(reader.clone()));
        let changes = watcher.check();
        assert_eq!(changes, vec![AssetChange::Added(AssetKey::new("a.json"))]);
        assert_eq!(watcher.check(), Vec::<AssetChange>::new());

        let mut server = AssetServer::new(Arc::new(reader.clone()));
        assert_eq!(server.apply_changes(&changes, None).len(), 1);

        reader.insert("a.json", b"changed".to_vec());
        assert_eq!(
            watcher.check(),
            vec![AssetChange::Modified(AssetKey::new("a.json"))]
        );
        let events = server.apply_changes(&[AssetChange::Modified(AssetKey::new("a.json"))], None);
        assert!(matches!(&events[0], AssetEvent::Reloaded { .. }));

        reader.remove(&AssetKey::new("a.json"));
        assert_eq!(
            watcher.check(),
            vec![AssetChange::Removed(AssetKey::new("a.json"))]
        );
        let events = server.apply_changes(&[AssetChange::Removed(AssetKey::new("a.json"))], None);
        assert_eq!(
            events,
            vec![AssetEvent::Removed {
                key: AssetKey::new("a.json")
            }]
        );
        assert_eq!(watcher.tracked(), 0);
    }

    #[test]
    fn duplicate_loads_share_one_completion() {
        let reader = MemoryReader::new();
        reader.insert("a.json", b"data".to_vec());
        let mut server = AssetServer::new(Arc::new(reader));
        let first = server.load(AssetKey::new("a.json"), None).unwrap();
        let second = server.load(AssetKey::new("a.json"), None).unwrap();
        assert!(first.is_ready());
        // 合并到同一完成槽：重复凭据读到同一结果，服务器只产生一次事件。
        assert!(first.poll().is_some());
        assert_eq!(second.poll(), first.poll());
        assert_eq!(server.poll().len(), 1);
    }
}
