//! 资源键、错误、元数据与读取器抽象。
//!
//! 读取器是纯数据源，不持有解析结果；热重载检测只需比较 [`ResourceMeta`]，
//! 因此测试可用 [`MemoryReader`] 显式推进 revision，完全不依赖系统时钟。

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

/// 资源键：相对资源根的路径（统一用 `/` 分隔）。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AssetKey(pub String);

impl AssetKey {
    /// 由任意可转为字符串的路径构造资源键。
    pub fn new(path: impl Into<String>) -> Self {
        Self(path.into())
    }

    /// 返回资源键文本。
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// 返回小写扩展名（不含点），无扩展名时返回 `None`。
    pub fn extension(&self) -> Option<&str> {
        let name = self.0.rsplit('/').next()?;
        let (_, ext) = name.rsplit_once('.')?;
        if ext.is_empty() { None } else { Some(ext) }
    }

    /// 校验资源键是否为安全的相对路径（统一 `/` 分隔、无 `..` 逃逸与盘符）。
    pub fn validate(raw: &str) -> Result<(), AssetError> {
        if raw.is_empty() || raw.starts_with('/') || raw.contains('\\') || raw.contains(':') {
            return Err(AssetError::InvalidPath(raw.to_owned()));
        }
        for part in raw.split('/') {
            if part.is_empty() || part == "." || part == ".." {
                return Err(AssetError::InvalidPath(raw.to_owned()));
            }
            if Path::new(part)
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
            {
                return Err(AssetError::InvalidPath(raw.to_owned()));
            }
        }
        Ok(())
    }
}

impl From<&str> for AssetKey {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl From<String> for AssetKey {
    fn from(value: String) -> Self {
        Self(value)
    }
}

/// 资源版本号：每次加载或热重载成功均单调加一。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AssetVersion(pub u64);

/// 资源字节的轻量指纹（FNV-1a 32 位，确定性、无系统时钟）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct AssetChecksum(pub u32);

impl AssetChecksum {
    /// 计算字节切片的内容校验和。
    pub fn of(bytes: &[u8]) -> Self {
        let mut hash = 0x811c_9dc5u32;
        for byte in bytes {
            hash ^= u32::from(*byte);
            hash = hash.wrapping_mul(0x0100_0193);
        }
        Self(hash)
    }
}

/// 资源元数据，用于检测「新增 / 修改 / 删除」。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResourceMeta {
    /// 字节长度。
    pub size: u64,
    /// 单调递增的内容修订号；文件系统读取器使用修改时间的纳秒值。
    pub revision: u64,
}

/// 资源层错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssetError {
    /// 资源键不存在。
    NotFound(AssetKey),
    /// 资源键不合法（绝对路径、`..` 逃逸、盘符等）。
    InvalidPath(String),
    /// 底层读取失败。
    Io(String),
    /// 资源解析失败。
    Parse(String),
    /// 无可用后台执行器，无法发起异步加载。
    AbsentExecutor,
    /// 异步加载通道已关闭。
    Closed,
}

impl fmt::Display for AssetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(key) => write!(f, "资源不存在：{}", key.as_str()),
            Self::InvalidPath(path) => write!(f, "非法的资源路径：{path}"),
            Self::Io(msg) => write!(f, "资源读取失败：{msg}"),
            Self::Parse(msg) => write!(f, "资源解析失败：{msg}"),
            Self::AbsentExecutor => write!(f, "当前上下文无后台执行器"),
            Self::Closed => write!(f, "资源加载通道已关闭"),
        }
    }
}

impl std::error::Error for AssetError {}

/// 资源读取器：由后台执行器或调用方驱动，不假设前台可安全执行阻塞 I/O。
pub trait ResourceReader: Send + Sync {
    /// 读取资源字节。
    fn read(&self, key: &AssetKey) -> Result<Vec<u8>, AssetError>;

    /// 返回资源元数据；不存在时返回 `None`。
    fn metadata(&self, key: &AssetKey) -> Option<ResourceMeta>;

    /// 列举当前可见的全部资源键（升序确定性顺序）。
    fn keys(&self) -> Vec<AssetKey>;
}

/// 内存读取器的共享状态：克隆 [`MemoryReader`] 共享同一份资源池，便于热重载测试。
#[derive(Debug, Default)]
struct MemoryState {
    entries: BTreeMap<AssetKey, (Vec<u8>, u64)>,
    revision: u64,
}

/// 内存资源读取器：用于单元测试、打包资源与嵌入式清单，每次写入递增 revision。
#[derive(Clone, Debug, Default)]
pub struct MemoryReader {
    state: Arc<Mutex<MemoryState>>,
}

impl MemoryReader {
    /// 创建空的内存读取器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 插入或替换资源，并递增全局 revision；返回新的修订号。
    pub fn insert(&self, key: impl Into<AssetKey>, bytes: impl Into<Vec<u8>>) -> u64 {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.revision = state.revision.saturating_add(1);
        let bytes = bytes.into();
        let meta = ResourceMeta {
            size: bytes.len() as u64,
            revision: state.revision,
        };
        state.entries.insert(key.into(), (bytes, meta.revision));
        meta.revision
    }

    /// 移除资源并递增全局 revision；返回是否确实移除了条目。
    pub fn remove(&self, key: &AssetKey) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.revision = state.revision.saturating_add(1);
        state.entries.remove(key).is_some()
    }

    /// 当前全局修订号。
    pub fn revision(&self) -> u64 {
        self.state.lock().map(|state| state.revision).unwrap_or(0)
    }
}

impl ResourceReader for MemoryReader {
    fn read(&self, key: &AssetKey) -> Result<Vec<u8>, AssetError> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .entries
            .get(key)
            .map(|(bytes, _)| bytes.clone())
            .ok_or_else(|| AssetError::NotFound(key.clone()))
    }

    fn metadata(&self, key: &AssetKey) -> Option<ResourceMeta> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .entries
            .get(key)
            .map(|(bytes, revision)| ResourceMeta {
                size: bytes.len() as u64,
                revision: *revision,
            })
    }

    fn keys(&self) -> Vec<AssetKey> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.entries.keys().cloned().collect()
    }
}

/// 本地文件系统读取器：所有键都相对 `root` 解析，拒绝绝对路径与 `..` 逃逸。
#[derive(Clone, Debug)]
pub struct FileReader {
    root: PathBuf,
    prefix: String,
}

impl FileReader {
    /// 以指定根目录构造读取器。
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            prefix: String::new(),
        }
    }

    /// 限定只读取根目录下指定前缀的资源（如 `"demo/"`）；资源键仍为相对根目录的完整路径。
    pub fn scoped(mut self, prefix: impl Into<String>) -> Self {
        let mut prefix = prefix.into();
        if !prefix.is_empty() && !prefix.ends_with('/') {
            prefix.push('/');
        }
        self.prefix = prefix;
        self
    }

    /// 返回资源根目录。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 把资源键解析为根目录内的安全路径；非法键或越出前缀时返回 `AssetError::InvalidPath`。
    pub fn resolve(&self, key: &AssetKey) -> Result<PathBuf, AssetError> {
        let raw = key.as_str();
        if !raw.starts_with(&self.prefix) {
            return Err(AssetError::InvalidPath(raw.to_owned()));
        }
        AssetKey::validate(raw)?;
        Ok(raw.split('/').fold(self.root.clone(), |mut path, part| {
            path.push(part);
            path
        }))
    }

    /// 把文件系统修改时间转换为确定性修订号（纳秒），不可用时退回 0。
    fn file_revision(metadata: &std::fs::Metadata) -> u64 {
        metadata
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0)
    }
}

impl ResourceReader for FileReader {
    fn read(&self, key: &AssetKey) -> Result<Vec<u8>, AssetError> {
        let path = self.resolve(key)?;
        std::fs::read(&path).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                AssetError::NotFound(key.clone())
            } else {
                AssetError::Io(format!("{}：{err}", path.display()))
            }
        })
    }

    fn metadata(&self, key: &AssetKey) -> Option<ResourceMeta> {
        let path = self.resolve(key).ok()?;
        let meta = std::fs::metadata(path).ok()?;
        if !meta.is_file() {
            return None;
        }
        Some(ResourceMeta {
            size: meta.len(),
            revision: Self::file_revision(&meta),
        })
    }

    fn keys(&self) -> Vec<AssetKey> {
        fn walk(root: &Path, dir: &Path, prefix: &str, out: &mut Vec<AssetKey>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                let rel = if prefix.is_empty() {
                    name
                } else {
                    format!("{prefix}{name}")
                };
                let path = entry.path();
                if path.is_dir() {
                    // 跟随目录树时重新基于根目录校验，防止符号链接逃逸。
                    let dir_key = AssetKey(rel.trim_end_matches('/').to_owned());
                    if FileReader::new(root).resolve(&dir_key).is_ok() {
                        walk(root, &path, &format!("{rel}/"), out);
                    }
                } else if path.is_file() {
                    out.push(AssetKey(rel));
                }
            }
        }
        let mut out = Vec::new();
        if self.prefix.is_empty() {
            walk(&self.root, &self.root, "", &mut out);
        } else {
            let dir = self.root.join(
                self.prefix
                    .trim_end_matches('/')
                    .replace('/', std::path::MAIN_SEPARATOR_STR),
            );
            walk(&self.root, &dir, &self.prefix, &mut out);
        }
        out.sort();
        out
    }
}

/// 覆盖读取器：优先从 `primary` 读取，未命中时回落到 `fallback`。
///
/// 典型用法是开发期用 `FileReader` 覆盖打包进内存的 `MemoryReader`，
/// 修改磁盘文件即可热重载，无需重新构建资源包。
pub struct OverlayReader {
    primary: Box<dyn ResourceReader>,
    fallback: Box<dyn ResourceReader>,
}

impl fmt::Debug for OverlayReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OverlayReader { primary, fallback }")
    }
}

impl OverlayReader {
    /// 以覆盖层与底层读取器构造。
    pub fn new(primary: Box<dyn ResourceReader>, fallback: Box<dyn ResourceReader>) -> Self {
        Self { primary, fallback }
    }
}

impl ResourceReader for OverlayReader {
    fn read(&self, key: &AssetKey) -> Result<Vec<u8>, AssetError> {
        match self.primary.read(key) {
            Ok(bytes) => Ok(bytes),
            Err(AssetError::NotFound(_)) => self.fallback.read(key),
            Err(err) => Err(err),
        }
    }

    fn metadata(&self, key: &AssetKey) -> Option<ResourceMeta> {
        self.primary
            .metadata(key)
            .or_else(|| self.fallback.metadata(key))
    }

    fn keys(&self) -> Vec<AssetKey> {
        let mut keys = self.primary.keys();
        keys.extend(self.fallback.keys());
        keys.sort();
        keys.dedup();
        keys
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_key_extension() {
        assert_eq!(AssetKey::new("anim/hero.json").extension(), Some("json"));
        assert_eq!(AssetKey::new("atlas.atlas.json").extension(), Some("json"));
        assert_eq!(AssetKey::new("README").extension(), None);
        assert_eq!(AssetKey::new("dir.").extension(), None);
    }

    #[test]
    fn checksum_is_stable() {
        assert_eq!(AssetChecksum::of(b"rgpui"), AssetChecksum::of(b"rgpui"));
        assert_ne!(AssetChecksum::of(b"rgpui"), AssetChecksum::of(b"rgpui!"));
    }

    #[test]
    fn memory_reader_revisions() {
        let reader = MemoryReader::new();
        assert_eq!(
            reader.read(&AssetKey::new("a.json")),
            Err(AssetError::NotFound(AssetKey::new("a.json")))
        );
        let r1 = reader.insert("a.json", b"v1".to_vec());
        assert_eq!(
            reader.metadata(&AssetKey::new("a.json")),
            Some(ResourceMeta {
                size: 2,
                revision: r1
            })
        );
        let r2 = reader.insert("a.json", b"v2-longer".to_vec());
        assert!(r2 > r1);
        assert_eq!(reader.read(&AssetKey::new("a.json")).unwrap(), b"v2-longer");
        assert!(reader.remove(&AssetKey::new("a.json")));
        assert_eq!(reader.keys(), Vec::<AssetKey>::new());
    }

    #[test]
    fn file_reader_rejects_escape() {
        let reader = FileReader::new("assets");
        for bad in [
            "../Cargo.toml",
            "/etc/passwd",
            "a\\b.txt",
            "a/../b.txt",
            "C:/Windows/win.ini",
            "a//b.txt",
            "",
        ] {
            assert!(
                matches!(
                    reader.read(&AssetKey::new(bad)),
                    Err(AssetError::InvalidPath(_))
                ),
                "应拒绝路径：{bad}"
            );
        }
    }

    #[test]
    fn file_reader_reads_nested_file() {
        let root = std::env::temp_dir().join(format!("rgpui_asset_reader_{}", std::process::id()));
        let nested = root.join("sub");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("hello.txt"), b"hello").unwrap();
        let reader = FileReader::new(&root);
        let key = AssetKey::new("sub/hello.txt");
        assert_eq!(reader.read(&key).unwrap(), b"hello");
        assert_eq!(reader.metadata(&key).unwrap().size, 5);
        assert_eq!(reader.keys(), vec![key]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn file_reader_scoped_prefix() {
        let root = std::env::temp_dir().join(format!("rgpui_asset_scoped_{}", std::process::id()));
        std::fs::create_dir_all(root.join("demo/sub")).unwrap();
        std::fs::write(root.join("demo/a.json"), b"a").unwrap();
        std::fs::write(root.join("demo/sub/b.json"), b"b").unwrap();
        std::fs::write(root.join("other.json"), b"c").unwrap();
        let reader = FileReader::new(&root).scoped("demo/");
        assert_eq!(
            reader.keys(),
            vec![
                AssetKey::new("demo/a.json"),
                AssetKey::new("demo/sub/b.json")
            ]
        );
        assert_eq!(reader.read(&AssetKey::new("demo/a.json")).unwrap(), b"a");
        assert_eq!(
            reader.read(&AssetKey::new("demo/sub/b.json")).unwrap(),
            b"b"
        );
        assert!(matches!(
            reader.read(&AssetKey::new("other.json")),
            Err(AssetError::InvalidPath(_))
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn overlay_reader_prefers_primary() {
        let primary = MemoryReader::new();
        primary.insert("a.json", b"override".to_vec());
        let fallback = MemoryReader::new();
        fallback.insert("a.json", b"base".to_vec());
        fallback.insert("b.json", b"only-base".to_vec());
        let overlay = OverlayReader::new(Box::new(primary), Box::new(fallback));
        assert_eq!(overlay.read(&AssetKey::new("a.json")).unwrap(), b"override");
        assert_eq!(
            overlay.read(&AssetKey::new("b.json")).unwrap(),
            b"only-base"
        );
        assert_eq!(
            overlay.keys(),
            vec![AssetKey::new("a.json"), AssetKey::new("b.json")]
        );
    }
}
