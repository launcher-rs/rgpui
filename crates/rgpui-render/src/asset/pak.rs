//! 确定性 RGPK 资源包：把多个资源键与字节归档为单文件，并作为 [`ResourceReader`] 读取。
//!
//! 格式（小端序，无压缩，零外部依赖）：
//!
//! ```text
//! Header  28B: magic "RGPK" | version u16 | flags u16 | entry_count u32
//!              | dir_size u32 | reserved u32 | data_offset u64
//! Entries N×: key_len u32 | key_checksum u32 | offset u64 | size u64
//!              | data_checksum u32 | key UTF-8 字节（按 key 升序）
//! Data       : 逐条目原始字节（顺序与条目表一致）
//! Footer  8B: 数据区 FNV-1a 64 位校验和
//! ```
//!
//! 所有校验和均为确定性 FNV-1a；打包同组输入逐字节一致，读取时逐项验证，
//! 损坏、截断、路径逃逸与键重复都会在解析阶段暴露。

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::sync::Arc;

use super::reader::{AssetChecksum, AssetError, AssetKey, ResourceMeta, ResourceReader};

/// 资源包魔数。
pub const PAK_MAGIC: [u8; 4] = *b"RGPK";
/// 当前资源包格式版本。
pub const PAK_VERSION: u16 = 1;
/// 头部字节长度。
pub const PAK_HEADER_LEN: usize = 28;
/// 单条目固定字段字节长度（不含键名）。
pub const PAK_ENTRY_LEN: usize = 28;
/// 尾部校验和字节长度。
pub const PAK_FOOTER_LEN: usize = 8;

const FNV_OFFSET_64: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME_64: u64 = 0x0100_0000_01b3;

/// 计算字节切片的 FNV-1a 64 位校验和（确定性、无系统时钟）。
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = FNV_OFFSET_64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME_64);
    }
    hash
}

/// 资源包错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PakError {
    /// 魔数不匹配，不是 RGPK 归档。
    InvalidMagic,
    /// 格式版本不受支持。
    UnsupportedVersion(u16),
    /// 归档结构或校验和损坏。
    Corrupt(String),
    /// 资源键不合法（绝对路径、`..` 逃逸等）。
    InvalidKey(String),
    /// 归档中出现重复资源键。
    DuplicateKey(AssetKey),
    /// 底层文件读取失败。
    Io(String),
}

impl fmt::Display for PakError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMagic => write!(f, "非法的资源包魔数（期望 RGPK）"),
            Self::UnsupportedVersion(v) => write!(f, "不支持的资源包版本：{v}"),
            Self::Corrupt(msg) => write!(f, "资源包损坏：{msg}"),
            Self::InvalidKey(key) => write!(f, "资源包含非法资源键：{key}"),
            Self::DuplicateKey(key) => write!(f, "资源包含重复资源键：{}", key.as_str()),
            Self::Io(msg) => write!(f, "资源包读取失败：{msg}"),
        }
    }
}

impl std::error::Error for PakError {}

/// 归档内单条目的定位信息。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PakEntry {
    offset: u64,
    size: u64,
    checksum: u32,
}

/// 已解析的资源包读取器：克隆共享同一份归档缓冲，可直接作为 [`ResourceReader`]。
#[derive(Clone, Debug)]
pub struct PakReader {
    bytes: Arc<Vec<u8>>,
    entries: Arc<BTreeMap<AssetKey, PakEntry>>,
    data_checksum: u64,
}

impl PakReader {
    /// 从内存字节解析并完整校验资源包。
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, PakError> {
        let entries = parse_pak(&bytes)?;
        let data_checksum = read_u64(&bytes, bytes.len() - PAK_FOOTER_LEN);
        Ok(Self {
            bytes: Arc::new(bytes),
            entries: Arc::new(entries),
            data_checksum,
        })
    }

    /// 从磁盘文件读取并校验资源包。
    pub fn open(path: impl AsRef<Path>) -> Result<Self, PakError> {
        let path = path.as_ref();
        let bytes = std::fs::read(path)
            .map_err(|err| PakError::Io(format!("{}：{err}", path.display())))?;
        Self::from_bytes(bytes)
    }

    /// 数据区 FNV-1a 64 位校验和（可用于检测归档版本变化）。
    pub fn checksum(&self) -> u64 {
        self.data_checksum
    }

    /// 归档内资源条目数。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 归档是否为空。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 归档总字节长度（含头尾）。
    pub fn bytes_len(&self) -> usize {
        self.bytes.len()
    }
}

impl ResourceReader for PakReader {
    fn read(&self, key: &AssetKey) -> Result<Vec<u8>, AssetError> {
        let entry = self
            .entries
            .get(key)
            .ok_or_else(|| AssetError::NotFound(key.clone()))?;
        let start = entry.offset as usize;
        let end = start + entry.size as usize;
        let bytes = self.bytes[start..end].to_vec();
        if AssetChecksum::of(&bytes).0 != entry.checksum {
            return Err(AssetError::Parse(format!(
                "资源包条目校验和不匹配：{}",
                key.as_str()
            )));
        }
        Ok(bytes)
    }

    fn metadata(&self, key: &AssetKey) -> Option<ResourceMeta> {
        self.entries.get(key).map(|entry| ResourceMeta {
            size: entry.size,
            revision: u64::from(entry.checksum),
        })
    }

    fn keys(&self) -> Vec<AssetKey> {
        self.entries.keys().cloned().collect()
    }
}

/// 资源包写入器：按键升序归档，保证相同输入逐字节确定。
#[derive(Clone, Debug, Default)]
pub struct PakWriter {
    entries: BTreeMap<AssetKey, Vec<u8>>,
}

impl PakWriter {
    /// 创建空的资源包写入器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 从任意 [`ResourceReader`] 收集全部资源（升序确定性顺序）。
    pub fn from_reader(reader: &dyn ResourceReader) -> Result<Self, PakError> {
        let mut writer = Self::new();
        for key in reader.keys() {
            let bytes = reader
                .read(&key)
                .map_err(|err| PakError::Corrupt(format!("{}：{err}", key.as_str())))?;
            writer.add(key, bytes)?;
        }
        Ok(writer)
    }

    /// 插入或替换条目；非法键直接拒绝，重复键返回 [`PakError::DuplicateKey`]。
    pub fn add(
        &mut self,
        key: impl Into<AssetKey>,
        bytes: impl Into<Vec<u8>>,
    ) -> Result<(), PakError> {
        let key = key.into();
        AssetKey::validate(key.as_str()).map_err(|err| match err {
            AssetError::InvalidPath(path) => PakError::InvalidKey(path),
            other => PakError::Corrupt(other.to_string()),
        })?;
        if self.entries.contains_key(&key) {
            return Err(PakError::DuplicateKey(key));
        }
        self.entries.insert(key, bytes.into());
        Ok(())
    }

    /// 当前条目数。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否为空包。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 序列化为完整的 RGPK 归档字节。
    pub fn finish(&self) -> Vec<u8> {
        let dir_len: usize = self
            .entries
            .keys()
            .map(|key| PAK_ENTRY_LEN + key.as_str().len())
            .sum();
        let data_offset = (PAK_HEADER_LEN + dir_len) as u64;
        let mut dir = Vec::with_capacity(dir_len);
        let mut data = Vec::new();
        for (key, bytes) in &self.entries {
            let key_bytes = key.as_str().as_bytes();
            let offset = data_offset + data.len() as u64;
            push_u32(&mut dir, key_bytes.len() as u32);
            push_u32(&mut dir, AssetChecksum::of(key_bytes).0);
            push_u64(&mut dir, offset);
            push_u64(&mut dir, bytes.len() as u64);
            push_u32(&mut dir, AssetChecksum::of(bytes).0);
            dir.extend_from_slice(key_bytes);
            data.extend_from_slice(bytes);
        }
        debug_assert_eq!(dir.len(), dir_len);
        let mut out = Vec::with_capacity(PAK_HEADER_LEN + dir.len() + data.len() + PAK_FOOTER_LEN);
        out.extend_from_slice(&PAK_MAGIC);
        push_u16(&mut out, PAK_VERSION);
        push_u16(&mut out, 0);
        push_u32(&mut out, self.entries.len() as u32);
        push_u32(&mut out, dir.len() as u32);
        push_u32(&mut out, 0);
        push_u64(&mut out, data_offset);
        out.extend_from_slice(&dir);
        out.extend_from_slice(&data);
        push_u64(&mut out, fnv1a64(&data));
        out
    }
}

/// 解析并验证归档头部与目录表。
fn parse_pak(bytes: &[u8]) -> Result<BTreeMap<AssetKey, PakEntry>, PakError> {
    if bytes.len() < PAK_HEADER_LEN + PAK_FOOTER_LEN {
        return Err(PakError::Corrupt("长度不足".into()));
    }
    if bytes[0..4] != PAK_MAGIC {
        return Err(PakError::InvalidMagic);
    }
    let version = read_u16(bytes, 4);
    if version != PAK_VERSION {
        return Err(PakError::UnsupportedVersion(version));
    }
    if read_u16(bytes, 6) != 0 || read_u32(bytes, 16) != 0 {
        return Err(PakError::Corrupt("保留字段非零".into()));
    }
    let count = read_u32(bytes, 8) as usize;
    let dir_size = read_u32(bytes, 12) as usize;
    let data_offset = read_u64(bytes, 20);
    let data_end = bytes.len() - PAK_FOOTER_LEN;
    if data_offset != (PAK_HEADER_LEN + dir_size) as u64 {
        return Err(PakError::Corrupt("目录表长度与数据区偏移不一致".into()));
    }
    if data_end < data_offset as usize {
        return Err(PakError::Corrupt("数据区越界".into()));
    }
    if fnv1a64(&bytes[data_offset as usize..data_end]) != read_u64(bytes, data_end) {
        return Err(PakError::Corrupt("数据区校验和不匹配".into()));
    }

    let dir_end = PAK_HEADER_LEN + dir_size;
    let mut cursor = PAK_HEADER_LEN;
    let mut entries = BTreeMap::new();
    for i in 0..count {
        if cursor + PAK_ENTRY_LEN > dir_end {
            return Err(PakError::Corrupt(format!("条目 {i} 越出目录表")));
        }
        let key_len = read_u32(bytes, cursor) as usize;
        let key_checksum = read_u32(bytes, cursor + 4);
        let offset = read_u64(bytes, cursor + 8);
        let size = read_u64(bytes, cursor + 16);
        let data_checksum = read_u32(bytes, cursor + 24);
        cursor += PAK_ENTRY_LEN;
        if cursor + key_len > dir_end {
            return Err(PakError::Corrupt(format!("条目 {i} 键名越出目录表")));
        }
        let key_str = std::str::from_utf8(&bytes[cursor..cursor + key_len])
            .map_err(|_| PakError::Corrupt(format!("条目 {i} 键名非 UTF-8")))?;
        cursor += key_len;
        AssetKey::validate(key_str).map_err(|err| match err {
            AssetError::InvalidPath(path) => PakError::InvalidKey(path),
            other => PakError::Corrupt(other.to_string()),
        })?;
        if AssetChecksum::of(key_str.as_bytes()).0 != key_checksum {
            return Err(PakError::Corrupt(format!("条目 {i} 键名校验和不匹配")));
        }
        let key = AssetKey::new(key_str);
        if entries.contains_key(&key) {
            return Err(PakError::DuplicateKey(key));
        }
        let start = usize::try_from(offset).map_err(|_| PakError::Corrupt("偏移溢出".into()))?;
        let len = usize::try_from(size).map_err(|_| PakError::Corrupt("长度溢出".into()))?;
        if start < data_offset as usize || start > data_end || len > data_end - start {
            return Err(PakError::Corrupt(format!("条目 {i} 数据范围越界")));
        }
        if AssetChecksum::of(&bytes[start..start + len]).0 != data_checksum {
            return Err(PakError::Corrupt(format!("条目 {i} 数据校验和不匹配")));
        }
        entries.insert(
            key,
            PakEntry {
                offset,
                size,
                checksum: data_checksum,
            },
        );
    }
    if cursor != dir_end {
        return Err(PakError::Corrupt("目录表存在多余字节".into()));
    }
    Ok(entries)
}

fn push_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}
fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}
fn push_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}
fn read_u16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}
fn read_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}
fn read_u64(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes([
        bytes[at],
        bytes[at + 1],
        bytes[at + 2],
        bytes[at + 3],
        bytes[at + 4],
        bytes[at + 5],
        bytes[at + 6],
        bytes[at + 7],
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset::MemoryReader;

    #[test]
    fn pak_roundtrip_is_deterministic() {
        let mut writer = PakWriter::new();
        writer.add("b/two.bin", b"BBBB".to_vec()).unwrap();
        writer.add("a/one.json", b"{\"v\":1}".to_vec()).unwrap();
        writer.add("empty", Vec::new()).unwrap();
        let a = writer.finish();
        let b = writer.finish();
        assert_eq!(a, b, "相同输入必须逐字节一致");

        let reader = PakReader::from_bytes(a.clone()).unwrap();
        assert_eq!(reader.len(), 3);
        assert!(!reader.is_empty());
        assert_eq!(reader.bytes_len(), a.len());
        assert_eq!(
            reader.keys(),
            vec![
                AssetKey::new("a/one.json"),
                AssetKey::new("b/two.bin"),
                AssetKey::new("empty"),
            ]
        );
        assert_eq!(reader.read(&AssetKey::new("b/two.bin")).unwrap(), b"BBBB");
        assert_eq!(reader.read(&AssetKey::new("empty")).unwrap(), b"");
        let meta = reader.metadata(&AssetKey::new("a/one.json")).unwrap();
        assert_eq!(meta.size, 7);
        assert_eq!(meta.revision, u64::from(AssetChecksum::of(b"{\"v\":1}").0));
        assert_eq!(
            reader.read(&AssetKey::new("missing")),
            Err(AssetError::NotFound(AssetKey::new("missing")))
        );
    }

    #[test]
    fn pak_writer_rejects_invalid_and_duplicate_keys() {
        let mut writer = PakWriter::new();
        writer.add("a.txt", b"a".to_vec()).unwrap();
        assert!(matches!(
            writer.add("a.txt", b"b".to_vec()),
            Err(PakError::DuplicateKey(_))
        ));
        for bad in ["../escape", "/abs", "a\\b", "C:/x", "a/../b", ""] {
            assert!(
                matches!(writer.add(bad, b"x".to_vec()), Err(PakError::InvalidKey(_))),
                "应拒绝键：{bad}"
            );
        }
    }

    #[test]
    fn pak_reader_detects_corruption() {
        let mut writer = PakWriter::new();
        writer.add("a.txt", b"hello".to_vec()).unwrap();
        let good = writer.finish();

        let mut bad_magic = good.clone();
        bad_magic[0] = b'X';
        assert!(matches!(
            PakReader::from_bytes(bad_magic),
            Err(PakError::InvalidMagic)
        ));

        let mut bad_version = good.clone();
        bad_version[4] = 2;
        assert!(matches!(
            PakReader::from_bytes(bad_version),
            Err(PakError::UnsupportedVersion(2))
        ));

        assert!(matches!(
            PakReader::from_bytes(good[..good.len() - 1].to_vec()),
            Err(PakError::Corrupt(_))
        ));
        assert!(matches!(
            PakReader::from_bytes(Vec::new()),
            Err(PakError::Corrupt(_))
        ));

        // 篡改数据区字节但保留尾部：数据区与条目校验和均失配。
        let mut flipped = good.clone();
        let last = *flipped.last().unwrap();
        flipped[PAK_HEADER_LEN + PAK_ENTRY_LEN + 5] ^= 0x01;
        *flipped.last_mut().unwrap() = last;
        assert!(matches!(
            PakReader::from_bytes(flipped),
            Err(PakError::Corrupt(_))
        ));

        // 篡改条目表中的键校验和。
        let mut bad_key_crc = good;
        bad_key_crc[PAK_HEADER_LEN + 4] ^= 0x01;
        assert!(matches!(
            PakReader::from_bytes(bad_key_crc),
            Err(PakError::Corrupt(_))
        ));
    }

    #[test]
    fn pak_writer_from_reader_and_open_file() {
        let memory = MemoryReader::new();
        memory.insert("z/one.json", b"one".to_vec());
        memory.insert("a/two.txt", b"two".to_vec());
        let writer = PakWriter::from_reader(&memory).unwrap();
        let bytes = writer.finish();
        let path = std::env::temp_dir().join(format!("rgpui_pak_test_{}.pak", std::process::id()));
        std::fs::write(&path, &bytes).unwrap();
        let reader = PakReader::open(&path).unwrap();
        assert_eq!(reader.read(&AssetKey::new("z/one.json")).unwrap(), b"one");
        assert_eq!(reader.read(&AssetKey::new("a/two.txt")).unwrap(), b"two");
        assert_eq!(reader.checksum(), fnv1a64(b"twoone"));
        let _ = std::fs::remove_file(&path);
    }
}
