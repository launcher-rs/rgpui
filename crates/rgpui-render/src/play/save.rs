//! 版本化存档：校验和、顺序迁移、原子写入与内存/文件后端。
//!
//! 面向小游戏进度与设置：
//! - 每个存档封装为带魔数、版本号与 FNV-1a 校验和的信封，损坏或手改可被检出；
//! - [`SaveFormat`] 支持 JSON（默认，向后兼容）、RON 文本与 postcard 紧凑二进制三种编码，
//!   读取时按字节前缀自动识别，切换编码不影响读取旧存档；
//! - [`SaveManager::load_with_migrations`] 按版本逐级运行 [`Migration`]，旧版本存档
//!   可平滑升级到当前结构；
//! - [`FileBackend`] 采用「临时文件 + `sync_all` + `rename`」原子替换，避免崩溃写坏存档；
//!   [`MemoryBackend`] 供无文件系统平台（WASM）与确定性测试使用。

use std::collections::HashMap;
use std::error::Error;
use std::fmt;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 存档信封魔数。
pub const SAVE_MAGIC: &str = "RGPS";
/// 存档文件扩展名。
pub const SAVE_EXTENSION: &str = ".rgpsave";

/// 存档错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveError {
    /// 存储介质读写失败。
    Io(String),
    /// 序列化失败。
    Serialize(String),
    /// 反序列化失败。
    Deserialize(String),
    /// 存档魔数不匹配（非本游戏存档或文件损坏）。
    InvalidMagic,
    /// 校验和不匹配（存档被截断或篡改）。
    ChecksumMismatch {
        /// 信封中记录的校验和。
        expected: u32,
        /// 按内容重新计算的校验和。
        actual: u32,
    },
    /// 存档版本高于程序支持版本。
    UnsupportedVersion(u32),
    /// 缺少从 `from_version` 出发的迁移规则。
    MissingMigration(u32),
    /// 迁移函数失败。
    MigrationFailed(String),
    /// 存档槽名非法（含路径分隔符等）。
    InvalidSlot(String),
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(message) => write!(f, "存档 IO 失败：{message}"),
            Self::Serialize(message) => write!(f, "存档序列化失败：{message}"),
            Self::Deserialize(message) => write!(f, "存档反序列化失败：{message}"),
            Self::InvalidMagic => write!(f, "存档魔数不匹配"),
            Self::ChecksumMismatch { expected, actual } => {
                write!(
                    f,
                    "存档校验和不匹配：期望 {expected:08x}，实际 {actual:08x}"
                )
            }
            Self::UnsupportedVersion(version) => write!(f, "不支持的存档版本：{version}"),
            Self::MissingMigration(version) => write!(f, "缺少从版本 {version} 出发的迁移规则"),
            Self::MigrationFailed(message) => write!(f, "存档迁移失败：{message}"),
            Self::InvalidSlot(slot) => write!(f, "存档槽名非法：{slot}"),
        }
    }
}

impl Error for SaveError {}

/// FNV-1a 32 位校验和（只用于检测损坏，不用于安全防伪）。
pub fn checksum(bytes: &[u8]) -> u32 {
    let mut hash = 0x811C_9DC5u32;
    for byte in bytes {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// 校验槽名：非空、仅允许 ASCII 字母/数字/`_`/`-`，防止路径逃逸。
pub fn validate_slot(slot: &str) -> Result<(), SaveError> {
    if slot.is_empty()
        || slot.len() > 64
        || !slot
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(SaveError::InvalidSlot(slot.to_owned()));
    }
    Ok(())
}

/// 存档数据编码格式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SaveFormat {
    /// 人类可读的 JSON 信封（默认，与历史存档兼容）。
    #[default]
    Json,
    /// RON 文本信封：保留 `Value` 结构，比 JSON 更贴近 Rust 字面量，便于调试。
    Ron,
    /// postcard 紧凑二进制信封：体积最小，适合发布版。
    Postcard,
}

impl SaveFormat {
    /// 按存档字节前缀探测编码格式；无法识别时返回 `None`。
    ///
    /// JSON 信封以 `{` 开头，RON 结构以 `(` 开头，postcard 信封以魔数字符串长度
    /// 前缀 `[4, b'R', b'G', b'P', b'S']` 开头。
    pub fn detect(bytes: &[u8]) -> Option<Self> {
        match bytes.first()? {
            b'{' => Some(Self::Json),
            b'(' => Some(Self::Ron),
            _ if bytes.starts_with(&[4, b'R', b'G', b'P', b'S']) => Some(Self::Postcard),
            _ => None,
        }
    }
}

/// 存档信封（JSON / RON 共用）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct SaveEnvelope {
    magic: String,
    version: u32,
    checksum: u32,
    data: Value,
}

/// postcard 非自描述格式无法直接反序列化 `serde_json::Value`（需要 `deserialize_any`），
/// 用显式枚举表示 JSON 值树，让解码端无需类型提示即可还原。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum EncodedValue {
    Null,
    Bool(bool),
    I64(i64),
    U64(u64),
    F64(f64),
    Str(String),
    Array(Vec<EncodedValue>),
    Map(Vec<(String, EncodedValue)>),
}

impl EncodedValue {
    /// 把 JSON 值树编码为 postcard 可序列化的显式枚举。
    fn from_value(value: &Value) -> Result<Self, SaveError> {
        Ok(match value {
            Value::Null => Self::Null,
            Value::Bool(v) => Self::Bool(*v),
            Value::Number(n) => {
                if let Some(v) = n.as_i64() {
                    Self::I64(v)
                } else if let Some(v) = n.as_u64() {
                    Self::U64(v)
                } else if let Some(v) = n.as_f64() {
                    Self::F64(v)
                } else {
                    return Err(SaveError::Serialize(format!("不支持的数值：{n}")));
                }
            }
            Value::String(s) => Self::Str(s.clone()),
            Value::Array(items) => Self::Array(
                items
                    .iter()
                    .map(Self::from_value)
                    .collect::<Result<_, SaveError>>()?,
            ),
            Value::Object(map) => Self::Map(
                map.iter()
                    .map(|(k, v)| Ok((k.clone(), Self::from_value(v)?)))
                    .collect::<Result<_, SaveError>>()?,
            ),
        })
    }

    /// 还原为 JSON 值树（保持对象键的插入顺序）。
    fn into_value(self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Bool(v) => Value::Bool(v),
            Self::I64(v) => Value::from(v),
            Self::U64(v) => Value::from(v),
            Self::F64(v) => Value::from(v),
            Self::Str(v) => Value::from(v),
            Self::Array(items) => Value::Array(items.into_iter().map(Self::into_value).collect()),
            Self::Map(entries) => Value::Object(
                entries
                    .into_iter()
                    .map(|(k, v)| (k, v.into_value()))
                    .collect(),
            ),
        }
    }
}

/// postcard 二进制信封（字段布局与 [`SaveEnvelope`] 一致，仅 `data` 换显式值树）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct PostcardEnvelope {
    magic: String,
    version: u32,
    checksum: u32,
    data: EncodedValue,
}

impl SaveEnvelope {
    /// 按指定格式编码信封；校验和始终基于 `data` 的规范化 JSON 字节，与编码格式无关。
    fn encode(version: u32, data: Value, format: SaveFormat) -> Result<Vec<u8>, SaveError> {
        let canonical =
            serde_json::to_vec(&data).map_err(|e| SaveError::Serialize(e.to_string()))?;
        let checksum = checksum(&canonical);
        let envelope = Self {
            magic: SAVE_MAGIC.to_owned(),
            version,
            checksum,
            data,
        };
        match format {
            SaveFormat::Json => {
                serde_json::to_vec(&envelope).map_err(|e| SaveError::Serialize(e.to_string()))
            }
            SaveFormat::Ron => ron::to_string(&envelope)
                .map(String::into_bytes)
                .map_err(|e| SaveError::Serialize(e.to_string())),
            SaveFormat::Postcard => {
                let binary = PostcardEnvelope {
                    magic: envelope.magic,
                    version,
                    checksum,
                    data: EncodedValue::from_value(&envelope.data)?,
                };
                postcard::to_stdvec(&binary).map_err(|e| SaveError::Serialize(e.to_string()))
            }
        }
    }

    /// 解码信封：按字节前缀自动识别 JSON / RON / postcard，再校验魔数与校验和。
    fn decode(bytes: &[u8]) -> Result<Self, SaveError> {
        let format = SaveFormat::detect(bytes)
            .ok_or_else(|| SaveError::Deserialize("无法识别的存档格式".to_owned()))?;
        let envelope = match format {
            SaveFormat::Json => {
                serde_json::from_slice(bytes).map_err(|e| SaveError::Deserialize(e.to_string()))?
            }
            SaveFormat::Ron => {
                let text = std::str::from_utf8(bytes)
                    .map_err(|e| SaveError::Deserialize(e.to_string()))?;
                ron::from_str(text).map_err(|e| SaveError::Deserialize(e.to_string()))?
            }
            SaveFormat::Postcard => {
                let binary: PostcardEnvelope = postcard::from_bytes(bytes)
                    .map_err(|e| SaveError::Deserialize(e.to_string()))?;
                Self {
                    magic: binary.magic,
                    version: binary.version,
                    checksum: binary.checksum,
                    data: binary.data.into_value(),
                }
            }
        };
        if envelope.magic != SAVE_MAGIC {
            return Err(SaveError::InvalidMagic);
        }
        let canonical =
            serde_json::to_vec(&envelope.data).map_err(|e| SaveError::Serialize(e.to_string()))?;
        let actual = checksum(&canonical);
        if actual != envelope.checksum {
            return Err(SaveError::ChecksumMismatch {
                expected: envelope.checksum,
                actual,
            });
        }
        Ok(envelope)
    }
}

/// 存档存储后端。
pub trait SaveBackend {
    /// 读取原始存档字节；槽不存在时返回 `Ok(None)`。
    fn read(&self, slot: &str) -> Result<Option<Vec<u8>>, SaveError>;
    /// 写入原始存档字节（实现应保证原子性）。
    fn write(&mut self, slot: &str, bytes: &[u8]) -> Result<(), SaveError>;
    /// 删除指定槽；不存在时返回 `Ok(false)`。
    fn remove(&mut self, slot: &str) -> Result<bool, SaveError>;
    /// 列出所有已存在的槽名（升序）。
    fn slots(&self) -> Result<Vec<String>, SaveError>;
}

/// 内存存档后端（无文件系统平台与确定性测试适用）。
#[derive(Clone, Debug, Default)]
pub struct MemoryBackend {
    slots: HashMap<String, Vec<u8>>,
}

impl MemoryBackend {
    /// 创建空的内存后端。
    pub fn new() -> Self {
        Self::default()
    }

    /// 已存槽数量。
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}

impl SaveBackend for MemoryBackend {
    fn read(&self, slot: &str) -> Result<Option<Vec<u8>>, SaveError> {
        validate_slot(slot)?;
        Ok(self.slots.get(slot).cloned())
    }

    fn write(&mut self, slot: &str, bytes: &[u8]) -> Result<(), SaveError> {
        validate_slot(slot)?;
        self.slots.insert(slot.to_owned(), bytes.to_vec());
        Ok(())
    }

    fn remove(&mut self, slot: &str) -> Result<bool, SaveError> {
        validate_slot(slot)?;
        Ok(self.slots.remove(slot).is_some())
    }

    fn slots(&self) -> Result<Vec<String>, SaveError> {
        let mut names: Vec<String> = self.slots.keys().cloned().collect();
        names.sort();
        Ok(names)
    }
}

/// 目录文件存档后端，写入使用临时文件 + `rename` 原子替换。
#[derive(Clone, Debug)]
pub struct FileBackend {
    root: PathBuf,
}

impl FileBackend {
    /// 以指定目录作为存档根目录（不存在时写入时自动创建）。
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// 存档根目录。
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn slot_path(&self, slot: &str) -> Result<PathBuf, SaveError> {
        validate_slot(slot)?;
        Ok(self.root.join(format!("{slot}{SAVE_EXTENSION}")))
    }
}

impl SaveBackend for FileBackend {
    fn read(&self, slot: &str) -> Result<Option<Vec<u8>>, SaveError> {
        let path = self.slot_path(slot)?;
        match fs::read(&path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(SaveError::Io(e.to_string())),
        }
    }

    fn write(&mut self, slot: &str, bytes: &[u8]) -> Result<(), SaveError> {
        let path = self.slot_path(slot)?;
        fs::create_dir_all(&self.root).map_err(|e| SaveError::Io(e.to_string()))?;
        let temporary = self.root.join(format!("{slot}.tmp{SAVE_EXTENSION}"));
        {
            let mut file = File::create(&temporary).map_err(|e| SaveError::Io(e.to_string()))?;
            file.write_all(bytes)
                .map_err(|e| SaveError::Io(e.to_string()))?;
            file.sync_all().map_err(|e| SaveError::Io(e.to_string()))?;
        }
        fs::rename(&temporary, &path).map_err(|e| {
            let _ = fs::remove_file(&temporary);
            SaveError::Io(e.to_string())
        })?;
        Ok(())
    }

    fn remove(&mut self, slot: &str) -> Result<bool, SaveError> {
        let path = self.slot_path(slot)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(SaveError::Io(e.to_string())),
        }
    }

    fn slots(&self) -> Result<Vec<String>, SaveError> {
        let entries = match fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(SaveError::Io(e.to_string())),
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| SaveError::Io(e.to_string()))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(slot) = name.strip_suffix(SAVE_EXTENSION) {
                if !slot.ends_with(".tmp") && validate_slot(slot).is_ok() {
                    names.push(slot.to_owned());
                }
            }
        }
        names.sort();
        Ok(names)
    }
}

/// 单步版本迁移：把 `from_version` 的 JSON 数据转换为下一版本结构。
#[derive(Clone)]
pub struct Migration {
    /// 迁移起点版本。
    pub from_version: u32,
    /// 转换函数。
    pub apply: Arc<dyn Fn(Value) -> Result<Value, SaveError>>,
}

impl fmt::Debug for Migration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Migration")
            .field("from_version", &self.from_version)
            .finish()
    }
}

impl Migration {
    /// 构造从 `from_version` 出发的迁移规则。
    pub fn new(
        from_version: u32,
        apply: impl Fn(Value) -> Result<Value, SaveError> + 'static,
    ) -> Self {
        Self {
            from_version,
            apply: Arc::new(apply),
        }
    }
}

/// 版本化存档管理器。
#[derive(Clone, Debug)]
pub struct SaveManager<B: SaveBackend> {
    backend: B,
    current_version: u32,
    format: SaveFormat,
}

impl<B: SaveBackend> SaveManager<B> {
    /// 创建管理器，并指定当前存档结构版本（必须 >= 1）；默认以 JSON 编码写入。
    pub fn new(backend: B, current_version: u32) -> Self {
        Self {
            backend,
            current_version: current_version.max(1),
            format: SaveFormat::default(),
        }
    }

    /// 设置写入编码格式（读取始终按字节前缀自动识别，不受此设置限制）。
    pub fn with_format(mut self, format: SaveFormat) -> Self {
        self.format = format;
        self
    }

    /// 当前写入编码格式。
    pub fn format(&self) -> SaveFormat {
        self.format
    }

    /// 当前存档结构版本。
    pub fn version(&self) -> u32 {
        self.current_version
    }

    /// 访问底层存储后端。
    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// 可变访问底层存储后端。
    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    /// 写入存档槽（自动加盖版本与校验和，按当前 [`SaveFormat`] 编码）。
    pub fn save<T: Serialize>(&mut self, slot: &str, value: &T) -> Result<(), SaveError> {
        let data = serde_json::to_value(value).map_err(|e| SaveError::Serialize(e.to_string()))?;
        let bytes = SaveEnvelope::encode(self.current_version, data, self.format)?;
        self.backend.write(slot, &bytes)
    }

    /// 是否已有指定槽的存档。
    pub fn exists(&self, slot: &str) -> Result<bool, SaveError> {
        Ok(self.backend.read(slot)?.is_some())
    }

    /// 删除存档槽。
    pub fn remove(&mut self, slot: &str) -> Result<bool, SaveError> {
        self.backend.remove(slot)
    }

    /// 列出所有存档槽。
    pub fn slots(&self) -> Result<Vec<String>, SaveError> {
        self.backend.slots()
    }

    /// 读取存档槽并按迁移链升级到当前版本；槽不存在时返回 `Ok(None)`。
    pub fn load_with_migrations<T: DeserializeOwned>(
        &self,
        slot: &str,
        migrations: &[Migration],
    ) -> Result<Option<T>, SaveError> {
        let Some(bytes) = self.backend.read(slot)? else {
            return Ok(None);
        };
        let envelope = SaveEnvelope::decode(&bytes)?;
        if envelope.version > self.current_version {
            return Err(SaveError::UnsupportedVersion(envelope.version));
        }
        let mut data = envelope.data;
        let mut version = envelope.version;
        while version < self.current_version {
            let Some(migration) = migrations.iter().find(|m| m.from_version == version) else {
                return Err(SaveError::MissingMigration(version));
            };
            data = (migration.apply)(data)?;
            version += 1;
        }
        let value =
            serde_json::from_value(data).map_err(|e| SaveError::Deserialize(e.to_string()))?;
        Ok(Some(value))
    }

    /// 读取当前版本存档（不执行迁移）。
    pub fn load<T: DeserializeOwned>(&self, slot: &str) -> Result<Option<T>, SaveError> {
        self.load_with_migrations(slot, &[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    struct Progress {
        level: u32,
        score: u64,
    }

    #[test]
    fn roundtrip_detects_corruption_and_wrong_magic() {
        let mut saves = SaveManager::new(MemoryBackend::new(), 1);
        let progress = Progress {
            level: 3,
            score: 4200,
        };
        saves.save("slot1", &progress).unwrap();
        assert!(saves.exists("slot1").unwrap());
        assert_eq!(saves.load::<Progress>("slot1").unwrap(), Some(progress));
        assert_eq!(saves.load::<Progress>("missing").unwrap(), None);
        assert_eq!(saves.slots().unwrap(), vec!["slot1".to_owned()]);

        let mut corrupted = saves.backend().read("slot1").unwrap().unwrap();
        let last = corrupted.len() - 1;
        corrupted[last] ^= 0x01;
        let mut raw = MemoryBackend::new();
        raw.write("slot1", &corrupted).unwrap();
        let broken = SaveManager::new(raw, 1);
        assert!(matches!(
            broken.load::<Progress>("slot1"),
            Err(SaveError::Deserialize(_)) | Err(SaveError::ChecksumMismatch { .. })
        ));

        let mut invalid = b"{\"magic\":\"FAKE\",\"version\":1,\"checksum\":0,\"data\":{}}".to_vec();
        let mut raw2 = MemoryBackend::new();
        raw2.write("slot1", &invalid).unwrap();
        invalid.clear();
        assert_eq!(
            SaveManager::new(raw2, 1)
                .load::<Progress>("slot1")
                .unwrap_err(),
            SaveError::InvalidMagic
        );
    }

    #[test]
    fn checksum_mismatch_is_reported_when_data_edited() {
        let mut saves = SaveManager::new(MemoryBackend::new(), 1);
        saves
            .save(
                "s",
                &Progress {
                    level: 1,
                    score: 10,
                },
            )
            .unwrap();
        let mut bytes = saves.backend().read("s").unwrap().unwrap();
        let mut envelope: Value = serde_json::from_slice(&bytes).unwrap();
        envelope["data"]["score"] = Value::from(999999u64);
        bytes = serde_json::to_vec(&envelope).unwrap();
        let mut backend = MemoryBackend::new();
        backend.write("s", &bytes).unwrap();
        assert!(matches!(
            SaveManager::new(backend, 1).load::<Progress>("s"),
            Err(SaveError::ChecksumMismatch { .. })
        ));
    }

    #[test]
    fn migrates_older_versions_step_by_step() {
        static V1_TO_V2: AtomicU64 = AtomicU64::new(0);
        let mut backend = MemoryBackend::new();
        let v1 = b"{\"magic\":\"RGPS\",\"version\":1,\"checksum\":0,\"data\":{\"score\":7}}";
        let data = serde_json::from_slice::<Value>(v1).unwrap()["data"].clone();
        backend
            .write(
                "old",
                &SaveEnvelope::encode(1, data, SaveFormat::Json).unwrap(),
            )
            .unwrap();

        let migrations = vec![
            Migration::new(1, |mut data| {
                V1_TO_V2.fetch_add(1, Ordering::SeqCst);
                let score = data["score"].as_u64().unwrap_or(0);
                data["score"] = Value::from(score * 2);
                data["level"] = Value::from(1u32);
                Ok(data)
            }),
            Migration::new(2, |mut data| {
                data["score"] = Value::from(data["score"].as_u64().unwrap_or(0) + 1);
                Ok(data)
            }),
        ];
        let saves = SaveManager::new(backend, 3);
        let loaded: Progress = saves
            .load_with_migrations("old", &migrations)
            .unwrap()
            .unwrap();
        assert_eq!(
            loaded,
            Progress {
                level: 1,
                score: 15
            }
        );
        assert_eq!(V1_TO_V2.load(Ordering::SeqCst), 1);
        assert_eq!(
            saves.load::<Progress>("old").unwrap_err(),
            SaveError::MissingMigration(1)
        );
    }

    #[test]
    fn rejects_future_version_and_invalid_slot_names() {
        let mut backend = MemoryBackend::new();
        backend
            .write(
                "future",
                &SaveEnvelope::encode(
                    9,
                    serde_json::json!({"level":1,"score":0}),
                    SaveFormat::Json,
                )
                .unwrap(),
            )
            .unwrap();
        let mut saves = SaveManager::new(backend, 2);
        assert_eq!(
            saves.load::<Progress>("future").unwrap_err(),
            SaveError::UnsupportedVersion(9)
        );
        assert_eq!(
            saves
                .save("bad/slot", &Progress { level: 1, score: 0 })
                .unwrap_err(),
            SaveError::InvalidSlot("bad/slot".to_owned())
        );
    }

    #[test]
    fn file_backend_writes_atomically_and_lists_slots() {
        let root = std::env::temp_dir().join(format!("rgpui-save-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mut saves = SaveManager::new(FileBackend::new(&root), 1);
        saves
            .save(
                "alpha",
                &Progress {
                    level: 2,
                    score: 88,
                },
            )
            .unwrap();
        saves
            .save(
                "beta",
                &Progress {
                    level: 5,
                    score: 999,
                },
            )
            .unwrap();
        assert_eq!(
            saves.slots().unwrap(),
            vec!["alpha".to_owned(), "beta".to_owned()]
        );
        assert_eq!(
            saves.load::<Progress>("alpha").unwrap(),
            Some(Progress {
                level: 2,
                score: 88
            })
        );
        assert!(root.join("alpha.rgpsave").exists());
        assert!(!root.join("alpha.tmp.rgpsave").exists());
        assert!(saves.remove("alpha").unwrap());
        assert!(!saves.remove("alpha").unwrap());
        assert_eq!(saves.slots().unwrap(), vec!["beta".to_owned()]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ron_and_postcard_formats_roundtrip_detect_and_migrate() {
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
        struct Profile {
            name: String,
            level: u32,
            score: u64,
            ratio: f32,
            badges: Vec<String>,
            extra: Option<u32>,
        }

        let profile = Profile {
            name: "探索者".to_owned(),
            level: 7,
            score: 98_765,
            ratio: 0.5,
            badges: vec!["first-jump".to_owned(), "all-crystals".to_owned()],
            extra: None,
        };
        let mut sizes = Vec::new();
        for format in [SaveFormat::Json, SaveFormat::Ron, SaveFormat::Postcard] {
            let mut saves = SaveManager::new(MemoryBackend::new(), 1).with_format(format);
            assert_eq!(saves.format(), format);
            saves.save("profile", &profile).unwrap();
            let bytes = saves.backend().read("profile").unwrap().unwrap();
            assert_eq!(SaveFormat::detect(&bytes), Some(format));
            assert_eq!(
                saves.load::<Profile>("profile").unwrap(),
                Some(profile.clone())
            );
            sizes.push(bytes.len());

            // 读取与写入格式解耦：默认 JSON 管理器也能读任意编码的存档。
            let mut raw = MemoryBackend::new();
            raw.write("profile", &bytes).unwrap();
            let reader = SaveManager::new(raw, 1);
            assert_eq!(reader.format(), SaveFormat::Json);
            assert_eq!(
                reader.load::<Profile>("profile").unwrap(),
                Some(profile.clone())
            );

            // 迁移作用于解码后的 JSON 值树，对三种编码一致生效。
            let mut raw = MemoryBackend::new();
            raw.write("profile", &bytes).unwrap();
            let migrator = SaveManager::new(raw, 2).with_format(format);
            let migration = [Migration::new(1, |mut data| {
                data["score"] = Value::from(data["score"].as_u64().unwrap_or(0) + 1);
                Ok(data)
            })];
            let migrated: Profile = migrator
                .load_with_migrations("profile", &migration)
                .unwrap()
                .unwrap();
            assert_eq!(migrated.score, profile.score + 1);
            assert_eq!(migrated.badges, profile.badges);
        }
        assert!(sizes[2] < sizes[0], "postcard 应比 JSON 更紧凑：{sizes:?}");

        // 篡改载荷（翻转末字节）能被解码错误或校验和检出。
        let mut saves = SaveManager::new(MemoryBackend::new(), 1).with_format(SaveFormat::Postcard);
        saves.save("slot", &profile).unwrap();
        let mut bytes = saves.backend().read("slot").unwrap().unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0x01;
        let mut raw = MemoryBackend::new();
        raw.write("slot", &bytes).unwrap();
        assert!(matches!(
            SaveManager::new(raw, 1).load::<Profile>("slot"),
            Err(SaveError::Deserialize(_)) | Err(SaveError::ChecksumMismatch { .. })
        ));
        assert_eq!(SaveFormat::detect(b"not-a-save"), None);
    }
}
