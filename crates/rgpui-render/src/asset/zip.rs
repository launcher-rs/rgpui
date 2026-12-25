//! 标准 ZIP 资源读取器与确定性写入器：零新依赖（复用已在 lock 中的 `flate2`）。
//!
//! [`ZipReader`] 实现 [`ResourceReader`]：支持 EOCD / Zip64 EOCD、中心目录、本地文件头、
//! Store(0) 与 Deflate(8) 两种压缩方式、Zip64 扩展字段、CRC-32 校验与解压大小上限；
//! 目录条目自动跳过，文件名统一 `/` 分隔并经 [`AssetKey::validate`] 拒绝绝对路径与 `..` 逃逸，
//! 重复键、加密与不支持的压缩方式明确报错。归档缓冲由 [`Arc`] 共享，克隆 [`ZipReader`] 不复制数据；
//! 元数据修订号取 CRC-32 与压缩长度，完全确定性、不依赖系统时钟。
//!
//! [`ZipWriter`] 与读取器对称：支持 Store / Deflate、Zip64 扩展与 EOCD、UTF-8 文件名与注释、
//! 固定 DOS 时间戳（1980-01-01 00:00:00），同一组输入逐字节一致；可直接从任意 [`ResourceReader`]
//! 打包，实现 RGPK / ZIP / 磁盘目录之间的双向互转。适合把美术/关卡 ZIP 包直接接入 [`AssetServer`]
//! 与 [`OverlayReader`]，或在开发期用磁盘覆盖层热重载 ZIP 内的单个资源。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;

use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;

use super::reader::{AssetError, AssetKey, ResourceMeta, ResourceReader};

/// 本地文件头签名。
const LOCAL_SIG: u32 = 0x0403_4b50;
/// 中心目录文件头签名。
const CENTRAL_SIG: u32 = 0x0201_4b50;
/// 中央目录结束记录签名。
const EOCD_SIG: u32 = 0x0605_4b50;
/// Zip64 中央目录结束记录签名。
const ZIP64_EOCD_SIG: u32 = 0x0606_4b50;
/// Zip64 结束定位器签名。
const ZIP64_LOCATOR_SIG: u32 = 0x0706_4b50;
/// Zip64 扩展字段 ID。
const ZIP64_EXTRA_ID: u16 = 0x0001;

/// 固定长度记录大小。
const LOCAL_HEADER_LEN: usize = 30;
const CENTRAL_HEADER_LEN: usize = 46;
const EOCD_LEN: usize = 22;
const ZIP64_EOCD_LEN: usize = 56;
const ZIP64_LOCATOR_LEN: usize = 20;
/// 最大 EOCD 注释长度，决定向前搜索窗口。
const MAX_COMMENT_LEN: usize = 0xffff;
/// 单个资源默认最大解压字节数（128 MiB），防止解压炸弹。
pub const DEFAULT_MAX_UNCOMPRESSED: u64 = 128 * 1024 * 1024;

/// ZIP 读取错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ZipError {
    /// 未找到 EOCD，不是标准 ZIP 归档。
    InvalidMagic,
    /// 加密、Zip64 限制或不支持的压缩方式。
    Unsupported(String),
    /// 归档结构、长度或 CRC-32 校验损坏。
    Corrupt(String),
    /// 归档中包含非法资源键（绝对路径、`..` 逃逸等）。
    InvalidKey(String),
    /// 归档中出现重复资源键。
    DuplicateKey(AssetKey),
    /// 解压后大小超过限制。
    LimitExceeded { key: AssetKey, limit: u64 },
    /// 底层文件读取失败。
    Io(String),
}

impl fmt::Display for ZipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMagic => write!(f, "非法的 ZIP 归档（未找到 EOCD 记录）"),
            Self::Unsupported(msg) => write!(f, "不支持的 ZIP 特性：{msg}"),
            Self::Corrupt(msg) => write!(f, "ZIP 归档损坏：{msg}"),
            Self::InvalidKey(key) => write!(f, "ZIP 包含非法资源键：{key}"),
            Self::DuplicateKey(key) => write!(f, "ZIP 包含重复资源键：{}", key.as_str()),
            Self::LimitExceeded { key, limit } => {
                write!(f, "ZIP 资源 {} 解压大小超过限制（{limit} B）", key.as_str())
            }
            Self::Io(msg) => write!(f, "ZIP 归档读取失败：{msg}"),
        }
    }
}

impl std::error::Error for ZipError {}

/// 计算 IEEE 802.3 CRC-32（ZIP 标准校验和，确定性、零外部依赖）。
pub fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for byte in bytes {
        crc = CRC32_TABLE[((crc ^ u32::from(*byte)) & 0xff) as usize] ^ (crc >> 8);
    }
    !crc
}

const fn build_crc32_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut c = i as u32;
        let mut bit = 0;
        while bit < 8 {
            c = if c & 1 != 0 {
                0xedb8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            bit += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
}

static CRC32_TABLE: [u32; 256] = build_crc32_table();

/// 归档内单条目的定位信息。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ZipEntry {
    method: u16,
    crc32: u32,
    compressed_size: u64,
    uncompressed_size: u64,
    data_offset: u64,
}

/// 已解析的 ZIP 读取器：可直接作为 [`ResourceReader`]，与覆盖/服务器层组合。
#[derive(Clone, Debug)]
pub struct ZipReader {
    bytes: Arc<Vec<u8>>,
    entries: Arc<BTreeMap<AssetKey, ZipEntry>>,
    max_uncompressed: u64,
}

impl ZipReader {
    /// 从内存字节解析并完整校验 ZIP 目录结构。
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, ZipError> {
        let entries = parse_zip(&bytes, DEFAULT_MAX_UNCOMPRESSED)?;
        Ok(Self {
            bytes: Arc::new(bytes),
            entries: Arc::new(entries),
            max_uncompressed: DEFAULT_MAX_UNCOMPRESSED,
        })
    }

    /// 从磁盘文件读取并校验 ZIP 归档。
    pub fn open(path: impl AsRef<Path>) -> Result<Self, ZipError> {
        let path = path.as_ref();
        let bytes = std::fs::read(path)
            .map_err(|err| ZipError::Io(format!("{}：{err}", path.display())))?;
        Self::from_bytes(bytes)
    }

    /// 调整单个资源的最大解压字节数（防止解压炸弹）。
    pub fn with_limit(mut self, max_uncompressed: u64) -> Self {
        self.max_uncompressed = max_uncompressed;
        self
    }

    /// 当前单资源解压上限。
    pub fn max_uncompressed(&self) -> u64 {
        self.max_uncompressed
    }

    /// 归档内文件条目数。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 归档是否不含文件条目。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 归档总字节长度。
    pub fn bytes_len(&self) -> usize {
        self.bytes.len()
    }

    /// 读取并校验单个资源条目。
    fn read_entry(&self, key: &AssetKey) -> Result<Vec<u8>, ZipError> {
        let entry = self
            .entries
            .get(key)
            .ok_or_else(|| ZipError::Corrupt(format!("条目 {} 不存在", key.as_str())))?;
        if entry.uncompressed_size > self.max_uncompressed {
            return Err(ZipError::LimitExceeded {
                key: key.clone(),
                limit: self.max_uncompressed,
            });
        }
        let start = entry.data_offset as usize;
        let end = start
            .checked_add(entry.compressed_size as usize)
            .ok_or_else(|| ZipError::Corrupt("条目数据区偏移溢出".to_owned()))?;
        let slice = self
            .bytes
            .get(start..end)
            .ok_or_else(|| ZipError::Corrupt("条目数据区越界".to_owned()))?;
        let bytes = match entry.method {
            0 => slice.to_vec(),
            8 => {
                let limit = self.max_uncompressed.saturating_add(1);
                let mut out = Vec::new();
                DeflateDecoder::new(slice)
                    .take(limit)
                    .read_to_end(&mut out)
                    .map_err(|err| ZipError::Corrupt(format!("Deflate 解压失败：{err}")))?;
                if out.len() as u64 > self.max_uncompressed {
                    return Err(ZipError::LimitExceeded {
                        key: key.clone(),
                        limit: self.max_uncompressed,
                    });
                }
                out
            }
            method => {
                return Err(ZipError::Unsupported(format!("压缩方法 {method}")));
            }
        };
        if bytes.len() as u64 != entry.uncompressed_size {
            return Err(ZipError::Corrupt(format!(
                "条目 {} 解压长度不匹配",
                key.as_str()
            )));
        }
        if crc32_ieee(&bytes) != entry.crc32 {
            return Err(ZipError::Corrupt(format!(
                "条目 {} CRC-32 校验和不匹配",
                key.as_str()
            )));
        }
        Ok(bytes)
    }
}

impl ResourceReader for ZipReader {
    fn read(&self, key: &AssetKey) -> Result<Vec<u8>, AssetError> {
        if !self.entries.contains_key(key) {
            return Err(AssetError::NotFound(key.clone()));
        }
        self.read_entry(key)
            .map_err(|err| AssetError::Parse(format!("ZIP 资源 {}：{err}", key.as_str())))
    }

    fn metadata(&self, key: &AssetKey) -> Option<ResourceMeta> {
        self.entries.get(key).map(|entry| ResourceMeta {
            size: entry.uncompressed_size,
            revision: (u64::from(entry.crc32) << 32) | entry.compressed_size,
        })
    }

    fn keys(&self) -> Vec<AssetKey> {
        self.entries.keys().cloned().collect()
    }
}

/// 读取小端 u16，越界返回损坏错误。
fn u16_at(bytes: &[u8], offset: usize) -> Result<u16, ZipError> {
    let slice = bytes
        .get(offset..offset + 2)
        .ok_or_else(|| ZipError::Corrupt("记录长度不足（u16）".to_owned()))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

/// 读取小端 u32，越界返回损坏错误。
fn u32_at(bytes: &[u8], offset: usize) -> Result<u32, ZipError> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| ZipError::Corrupt("记录长度不足（u32）".to_owned()))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// 读取小端 u64，越界返回损坏错误。
fn u64_at(bytes: &[u8], offset: usize) -> Result<u64, ZipError> {
    let slice = bytes
        .get(offset..offset + 8)
        .ok_or_else(|| ZipError::Corrupt("记录长度不足（u64）".to_owned()))?;
    Ok(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

/// 定位 EOCD 并读取中心目录的范围与条目数（兼容 Zip64）。
fn locate_directory(bytes: &[u8]) -> Result<(u64, u64, u64), ZipError> {
    if bytes.len() < EOCD_LEN {
        return Err(ZipError::InvalidMagic);
    }
    let start = bytes.len().saturating_sub(EOCD_LEN + MAX_COMMENT_LEN);
    let mut eocd = None;
    for pos in (start..=bytes.len() - EOCD_LEN).rev() {
        if u32_at(bytes, pos)? == EOCD_SIG {
            let comment_len = u16_at(bytes, pos + 20)? as usize;
            if pos + EOCD_LEN + comment_len == bytes.len() {
                eocd = Some(pos);
                break;
            }
        }
    }
    let eocd = eocd.ok_or(ZipError::InvalidMagic)?;
    let mut count = u64::from(u16_at(bytes, eocd + 10)?);
    let mut cd_size = u64::from(u32_at(bytes, eocd + 12)?);
    let mut cd_offset = u64::from(u32_at(bytes, eocd + 16)?);

    // Zip64 定位器紧跟在 EOCD 之前。
    if eocd >= ZIP64_LOCATOR_LEN && u32_at(bytes, eocd - ZIP64_LOCATOR_LEN)? == ZIP64_LOCATOR_SIG {
        let locator = eocd - ZIP64_LOCATOR_LEN;
        let zip64_offset = u64_at(bytes, locator + 8)?;
        let zip64_start = usize::try_from(zip64_offset)
            .map_err(|_| ZipError::Unsupported("Zip64 偏移超出地址空间".to_owned()))?;
        if zip64_start + ZIP64_EOCD_LEN > bytes.len()
            || u32_at(bytes, zip64_start)? != ZIP64_EOCD_SIG
        {
            return Err(ZipError::Corrupt("Zip64 EOCD 记录无效".to_owned()));
        }
        let record_size = u64_at(bytes, zip64_start + 4)?;
        if record_size < 44 || zip64_start.saturating_add(12 + record_size as usize) > eocd {
            return Err(ZipError::Corrupt("Zip64 EOCD 长度无效".to_owned()));
        }
        count = u64_at(bytes, zip64_start + 32)?;
        cd_size = u64_at(bytes, zip64_start + 40)?;
        cd_offset = u64_at(bytes, zip64_start + 48)?;
    }

    if count == 0 && cd_size == 0 && cd_offset == 0 {
        return Ok((0, 0, 0));
    }
    let end = cd_offset
        .checked_add(cd_size)
        .ok_or_else(|| ZipError::Corrupt("中心目录范围溢出".to_owned()))?;
    if end > bytes.len() as u64 {
        return Err(ZipError::Corrupt("中心目录超出归档范围".to_owned()));
    }
    Ok((cd_offset, cd_size, count))
}

/// 解析中心目录条目的 Zip64 扩展字段，按哨兵值填充真实 64 位数值。
fn apply_zip64_extra(
    extra: &[u8],
    uncompressed: &mut u64,
    compressed: &mut u64,
    local_offset: &mut u64,
) -> Result<(), ZipError> {
    let need =
        *uncompressed == 0xffff_ffff || *compressed == 0xffff_ffff || *local_offset == 0xffff_ffff;
    if !need {
        return Ok(());
    }
    let mut pos = 0usize;
    let mut found = false;
    while pos + 4 <= extra.len() {
        let id = u16_at(extra, pos)?;
        let size = u16_at(extra, pos + 2)? as usize;
        let data_start = pos + 4;
        let data_end = data_start
            .checked_add(size)
            .ok_or_else(|| ZipError::Corrupt("扩展字段长度溢出".to_owned()))?;
        let data = extra
            .get(data_start..data_end)
            .ok_or_else(|| ZipError::Corrupt("扩展字段越界".to_owned()))?;
        if id == ZIP64_EXTRA_ID {
            found = true;
            let mut cursor = 0usize;
            if *uncompressed == 0xffff_ffff {
                *uncompressed = u64_at(data, cursor)?;
                cursor += 8;
            }
            if *compressed == 0xffff_ffff {
                *compressed = u64_at(data, cursor)?;
                cursor += 8;
            }
            if *local_offset == 0xffff_ffff {
                *local_offset = u64_at(data, cursor)?;
            }
            break;
        }
        pos = data_end;
    }
    if !found {
        return Err(ZipError::Unsupported("缺少 Zip64 扩展字段".to_owned()));
    }
    Ok(())
}

/// 解码 ZIP 文件名（UTF-8 标志或 Latin-1 回退），统一 `/` 分隔。
fn decode_name(raw: &[u8], utf8: bool) -> Result<String, ZipError> {
    let decoded = if utf8 {
        std::str::from_utf8(raw)
            .map(str::to_owned)
            .map_err(|_| ZipError::Corrupt("UTF-8 文件名非法".to_owned()))?
    } else {
        match std::str::from_utf8(raw) {
            Ok(valid) => valid.to_owned(),
            Err(_) => raw.iter().map(|&b| char::from(b)).collect(),
        }
    };
    Ok(decoded.replace('\\', "/"))
}

/// 判断中心目录条目是否为目录。
fn is_directory(name: &str, external_attrs: u32) -> bool {
    if name.ends_with('/') {
        return true;
    }
    let unix_mode = external_attrs >> 16;
    unix_mode != 0 && (unix_mode & 0o170000) == 0o040000
}

/// 解析并校验整个 ZIP 归档，返回升序资源键到条目定位的映射。
fn parse_zip(
    bytes: &[u8],
    max_uncompressed: u64,
) -> Result<BTreeMap<AssetKey, ZipEntry>, ZipError> {
    let (cd_offset, cd_size, count) = locate_directory(bytes)?;
    let mut entries = BTreeMap::new();
    let cd_start = cd_offset as usize;
    let cd_end = cd_start + cd_size as usize;
    let mut pos = cd_start;

    for _ in 0..count {
        if pos + CENTRAL_HEADER_LEN > cd_end {
            return Err(ZipError::Corrupt("中心目录条目越界".to_owned()));
        }
        if u32_at(bytes, pos)? != CENTRAL_SIG {
            return Err(ZipError::Corrupt("中心目录签名不匹配".to_owned()));
        }
        let flags = u16_at(bytes, pos + 8)?;
        let method = u16_at(bytes, pos + 10)?;
        let crc32 = u32_at(bytes, pos + 16)?;
        let mut compressed_size = u64::from(u32_at(bytes, pos + 20)?);
        let mut uncompressed_size = u64::from(u32_at(bytes, pos + 24)?);
        let name_len = u16_at(bytes, pos + 28)? as usize;
        let extra_len = u16_at(bytes, pos + 30)? as usize;
        let comment_len = u16_at(bytes, pos + 32)? as usize;
        let external_attrs = u32_at(bytes, pos + 38)?;
        let mut local_offset = u64::from(u32_at(bytes, pos + 42)?);

        let name_start = pos + CENTRAL_HEADER_LEN;
        let name_end = name_start
            .checked_add(name_len)
            .ok_or_else(|| ZipError::Corrupt("文件名长度溢出".to_owned()))?;
        let extra_start = name_end;
        let extra_end = extra_start
            .checked_add(extra_len)
            .ok_or_else(|| ZipError::Corrupt("扩展字段长度溢出".to_owned()))?;
        let entry_end = extra_end
            .checked_add(comment_len)
            .ok_or_else(|| ZipError::Corrupt("注释长度溢出".to_owned()))?;
        if entry_end > cd_end {
            return Err(ZipError::Corrupt("中心目录条目字段越界".to_owned()));
        }
        let raw_name = bytes
            .get(name_start..name_end)
            .ok_or_else(|| ZipError::Corrupt("文件名越界".to_owned()))?;
        let extra = bytes
            .get(extra_start..extra_end)
            .ok_or_else(|| ZipError::Corrupt("扩展字段越界".to_owned()))?;
        pos = entry_end;

        // 加密与header屏蔽均无法可靠读取，明确拒绝而非产出乱码。
        if flags & 0x0001 != 0 || flags & 0x2000 != 0 {
            return Err(ZipError::Unsupported("加密或屏蔽的 ZIP 条目".to_owned()));
        }
        apply_zip64_extra(
            extra,
            &mut uncompressed_size,
            &mut compressed_size,
            &mut local_offset,
        )?;
        if method != 0 && method != 8 {
            return Err(ZipError::Unsupported(format!("压缩方法 {method}")));
        }

        let name = decode_name(raw_name, flags & 0x0800 != 0)?;
        if is_directory(&name, external_attrs) {
            continue;
        }
        let key = AssetKey(name.trim_end_matches('/').to_owned());
        AssetKey::validate(key.as_str()).map_err(|err| ZipError::InvalidKey(err.to_string()))?;
        if uncompressed_size > max_uncompressed {
            return Err(ZipError::LimitExceeded {
                key,
                limit: max_uncompressed,
            });
        }
        if entries.contains_key(&key) {
            return Err(ZipError::DuplicateKey(key));
        }

        let local_start = usize::try_from(local_offset)
            .map_err(|_| ZipError::Unsupported("本地头偏移超出地址空间".to_owned()))?;
        if local_start + LOCAL_HEADER_LEN > bytes.len() || u32_at(bytes, local_start)? != LOCAL_SIG
        {
            return Err(ZipError::Corrupt(format!(
                "条目 {} 本地文件头无效",
                key.as_str()
            )));
        }
        let local_flags = u16_at(bytes, local_start + 6)?;
        let local_method = u16_at(bytes, local_start + 8)?;
        let local_name_len = u16_at(bytes, local_start + 26)? as usize;
        let local_extra_len = u16_at(bytes, local_start + 28)? as usize;
        if local_flags & 0x0001 != 0 || local_method != method {
            return Err(ZipError::Corrupt(format!(
                "条目 {} 本地头与中心目录不一致",
                key.as_str()
            )));
        }
        let local_name_start = local_start + LOCAL_HEADER_LEN;
        let local_name_end = local_name_start + local_name_len;
        if local_name_end > bytes.len()
            || bytes.get(local_name_start..local_name_end) != Some(raw_name)
        {
            return Err(ZipError::Corrupt(format!(
                "条目 {} 本地文件名与中心目录不一致",
                key.as_str()
            )));
        }
        let data_start = local_name_end
            .checked_add(local_extra_len)
            .ok_or_else(|| ZipError::Corrupt("本地头扩展长度溢出".to_owned()))?;
        let data_end = data_start
            .checked_add(compressed_size as usize)
            .ok_or_else(|| ZipError::Corrupt("条目数据长度溢出".to_owned()))?;
        if data_end > cd_start {
            return Err(ZipError::Corrupt(format!(
                "条目 {} 数据区与中心目录重叠",
                key.as_str()
            )));
        }

        entries.insert(
            key,
            ZipEntry {
                method,
                crc32,
                compressed_size,
                uncompressed_size,
                data_offset: data_start as u64,
            },
        );
    }
    if pos != cd_end {
        return Err(ZipError::Corrupt("中心目录长度与条目数不一致".to_owned()));
    }
    Ok(entries)
}

/// ZIP 条目的压缩方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZipCompression {
    /// 原样存储（method 0），零压缩开销。
    Store,
    /// Deflate 压缩（method 8），由 `flate2` 实现。
    Deflate,
}

impl ZipCompression {
    /// 对应的 ZIP 压缩方法编号。
    pub fn method(self) -> u16 {
        match self {
            Self::Store => 0,
            Self::Deflate => 8,
        }
    }
}

/// 确定性 ZIP 打包选项（无系统时钟、无随机盐）。
#[derive(Clone, Debug)]
pub struct ZipWriterOptions {
    /// 压缩方式（默认 [`ZipCompression::Deflate`]）。
    pub compression: ZipCompression,
    /// Deflate 压缩级别 `0..=9`（默认 6；Store 方式忽略）。
    pub deflate_level: u32,
    /// UTF-8 归档注释（默认空，最长 65535 字节）。
    pub comment: Vec<u8>,
    /// 强制写出 Zip64 扩展字段与 Zip64 EOCD（默认仅在需要时自动升级）。
    pub force_zip64: bool,
    /// 单条目允许的最大原始字节数（默认 [`DEFAULT_MAX_UNCOMPRESSED`]）。
    pub max_uncompressed: u64,
}

impl Default for ZipWriterOptions {
    fn default() -> Self {
        Self {
            compression: ZipCompression::Deflate,
            deflate_level: 6,
            comment: Vec::new(),
            force_zip64: false,
            max_uncompressed: DEFAULT_MAX_UNCOMPRESSED,
        }
    }
}

/// 已编码完成的单个待写条目。
#[derive(Clone, Debug)]
struct PendingEntry {
    name: Vec<u8>,
    crc32: u32,
    compressed: Vec<u8>,
    uncompressed_size: u64,
    local_offset: u64,
    zip64_local: bool,
}

/// 确定性 ZIP 归档写入器：与 [`ZipReader`] 完全对称，可直接作为打包终点。
///
/// 固定 DOS 时间戳（1980-01-01 00:00:00）与 UTF-8 标志位保证相同输入逐字节一致；
/// 条目按调用顺序写入，重复键与非法键在 [`ZipWriter::add`] 时立即拒绝。
#[derive(Clone, Debug)]
pub struct ZipWriter {
    options: ZipWriterOptions,
    entries: Vec<PendingEntry>,
    seen: BTreeSet<AssetKey>,
    cursor: u64,
}

impl Default for ZipWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl ZipWriter {
    /// 使用默认选项（Deflate 级别 6）创建写入器。
    pub fn new() -> Self {
        Self::with_options(ZipWriterOptions::default()).expect("默认选项必然合法")
    }

    /// 按自定义选项创建写入器，校验压缩级别与注释长度。
    pub fn with_options(options: ZipWriterOptions) -> Result<Self, ZipError> {
        if options.deflate_level > 9 {
            return Err(ZipError::Unsupported(format!(
                "Deflate 压缩级别超出 0..=9：{}",
                options.deflate_level
            )));
        }
        if options.comment.len() > usize::from(u16::MAX) {
            return Err(ZipError::Unsupported(
                "ZIP 归档注释超过 65535 字节".to_owned(),
            ));
        }
        Ok(Self {
            options,
            entries: Vec::new(),
            seen: BTreeSet::new(),
            cursor: 0,
        })
    }

    /// 当前选项。
    pub fn options(&self) -> &ZipWriterOptions {
        &self.options
    }

    /// 已加入的条目数。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否尚未加入任何条目。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 加入一个资源条目，立即完成压缩与 CRC-32 计算。
    pub fn add(&mut self, key: impl AsRef<str>, bytes: &[u8]) -> Result<(), ZipError> {
        let raw = key.as_ref();
        AssetKey::validate(raw).map_err(|err| ZipError::InvalidKey(err.to_string()))?;
        let key = AssetKey::new(raw);
        if !self.seen.insert(key.clone()) {
            return Err(ZipError::DuplicateKey(key));
        }
        if bytes.len() as u64 > self.options.max_uncompressed {
            return Err(ZipError::LimitExceeded {
                key,
                limit: self.options.max_uncompressed,
            });
        }
        let name = raw.as_bytes().to_vec();
        if name.len() > usize::from(u16::MAX) {
            return Err(ZipError::Unsupported(
                "资源键编码超过 65535 字节".to_owned(),
            ));
        }
        let crc32 = crc32_ieee(bytes);
        let compressed = match self.options.compression {
            ZipCompression::Store => bytes.to_vec(),
            ZipCompression::Deflate => {
                let mut encoder =
                    DeflateEncoder::new(Vec::new(), Compression::new(self.options.deflate_level));
                encoder
                    .write_all(bytes)
                    .map_err(|err| ZipError::Io(format!("Deflate 压缩失败：{err}")))?;
                encoder
                    .finish()
                    .map_err(|err| ZipError::Io(format!("Deflate 收尾失败：{err}")))?
            }
        };
        let zip64_local = self.options.force_zip64
            || bytes.len() as u64 >= u64::from(u32::MAX)
            || compressed.len() as u64 >= u64::from(u32::MAX);
        let local_extra = if zip64_local {
            zip64_local_extra(bytes.len() as u64, compressed.len() as u64)
        } else {
            Vec::new()
        };
        let local_offset = self.cursor;
        let advance = LOCAL_HEADER_LEN as u64
            + name.len() as u64
            + local_extra.len() as u64
            + compressed.len() as u64;
        self.cursor = self
            .cursor
            .checked_add(advance)
            .ok_or_else(|| ZipError::Unsupported("ZIP 归档偏移溢出".to_owned()))?;
        self.entries.push(PendingEntry {
            name,
            crc32,
            compressed,
            uncompressed_size: bytes.len() as u64,
            local_offset,
            zip64_local,
        });
        Ok(())
    }

    /// 从任意 [`ResourceReader`] 按键升序加入全部资源，返回加入的条目数。
    pub fn add_all<R: ResourceReader>(&mut self, reader: &R) -> Result<usize, ZipError> {
        let keys = reader.keys();
        for key in keys {
            let bytes = reader
                .read(&key)
                .map_err(|err| ZipError::Io(format!("资源 {}：{err}", key.as_str())))?;
            self.add(key.as_str(), &bytes)?;
        }
        Ok(self.entries.len())
    }

    /// 组装完整 ZIP 归档字节。
    pub fn finish(self) -> Result<Vec<u8>, ZipError> {
        let mut central = Vec::new();
        for entry in &self.entries {
            // 中心目录：对超过 32 位阈值的字段写 Zip64 扩展字段。
            let need_zip64 = self.options.force_zip64
                || entry.uncompressed_size >= u64::from(u32::MAX)
                || entry.compressed.len() as u64 >= u64::from(u32::MAX)
                || entry.local_offset >= u64::from(u32::MAX);
            let mut cd_extra = Vec::new();
            let mut cd_u_size = entry.uncompressed_size as u32;
            let mut cd_c_size = entry.compressed.len() as u32;
            let mut cd_offset = entry.local_offset as u32;
            if need_zip64 {
                if entry.uncompressed_size >= u64::from(u32::MAX) {
                    cd_u_size = u32::MAX;
                    push_u64(&mut cd_extra, entry.uncompressed_size);
                }
                if entry.compressed.len() as u64 >= u64::from(u32::MAX) {
                    cd_c_size = u32::MAX;
                    push_u64(&mut cd_extra, entry.compressed.len() as u64);
                }
                if entry.local_offset >= u64::from(u32::MAX) {
                    cd_offset = u32::MAX;
                    push_u64(&mut cd_extra, entry.local_offset);
                }
                if cd_extra.is_empty() {
                    // force_zip64 且所有字段都在 32 位内：写完整三项，读取器按哨兵读取。
                    cd_u_size = u32::MAX;
                    cd_c_size = u32::MAX;
                    cd_offset = u32::MAX;
                    push_u64(&mut cd_extra, entry.uncompressed_size);
                    push_u64(&mut cd_extra, entry.compressed.len() as u64);
                    push_u64(&mut cd_extra, entry.local_offset);
                }
                cd_extra = zip64_extra_field(&cd_extra);
            }
            let cd_version_needed = if need_zip64 { 45 } else { 20 };
            push_u32(&mut central, CENTRAL_SIG);
            push_u16(&mut central, ZIP_UNIX_MADE_BY);
            push_u16(&mut central, cd_version_needed);
            push_u16(&mut central, ZIP_UTF8_FLAG);
            push_u16(&mut central, self.options.compression.method());
            push_u16(&mut central, ZIP_DOS_TIME);
            push_u16(&mut central, ZIP_DOS_DATE);
            push_u32(&mut central, entry.crc32);
            push_u32(&mut central, cd_c_size);
            push_u32(&mut central, cd_u_size);
            push_u16(&mut central, entry.name.len() as u16);
            push_u16(&mut central, cd_extra.len() as u16);
            push_u16(&mut central, 0); // 条目注释长度
            push_u16(&mut central, 0); // 起始磁盘号
            push_u16(&mut central, 0); // 内部属性
            push_u32(&mut central, ZIP_UNIX_FILE_ATTRS);
            push_u32(&mut central, cd_offset);
            central.extend_from_slice(&entry.name);
            central.extend_from_slice(&cd_extra);
        }

        let cd_offset = self.cursor;
        let cd_size = central.len() as u64;
        let count = self.entries.len() as u64;
        let need_zip64_eocd = self.options.force_zip64
            || count >= u64::from(u16::MAX)
            || cd_size >= u64::from(u32::MAX)
            || cd_offset >= u64::from(u32::MAX);
        let mut trailer = Vec::new();
        if need_zip64_eocd {
            let zip64_eocd_offset = cd_offset
                .checked_add(cd_size)
                .ok_or_else(|| ZipError::Unsupported("Zip64 EOCD 偏移溢出".to_owned()))?;
            push_u32(&mut trailer, ZIP64_EOCD_SIG);
            push_u64(&mut trailer, 44);
            push_u16(&mut trailer, 45);
            push_u16(&mut trailer, 45);
            push_u32(&mut trailer, 0);
            push_u32(&mut trailer, 0);
            push_u64(&mut trailer, count);
            push_u64(&mut trailer, count);
            push_u64(&mut trailer, cd_size);
            push_u64(&mut trailer, cd_offset);
            push_u32(&mut trailer, ZIP64_LOCATOR_SIG);
            push_u32(&mut trailer, 0);
            push_u64(&mut trailer, zip64_eocd_offset);
            push_u32(&mut trailer, 1);
        }
        push_u32(&mut trailer, EOCD_SIG);
        push_u16(&mut trailer, 0);
        push_u16(&mut trailer, 0);
        push_u16(
            &mut trailer,
            if need_zip64_eocd {
                u16::MAX
            } else {
                count as u16
            },
        );
        push_u16(
            &mut trailer,
            if need_zip64_eocd {
                u16::MAX
            } else {
                count as u16
            },
        );
        push_u32(
            &mut trailer,
            if need_zip64_eocd {
                u32::MAX
            } else {
                cd_size as u32
            },
        );
        push_u32(
            &mut trailer,
            if need_zip64_eocd {
                u32::MAX
            } else {
                cd_offset as u32
            },
        );
        push_u16(&mut trailer, self.options.comment.len() as u16);

        let total = self
            .cursor
            .checked_add(cd_size)
            .and_then(|v| v.checked_add(trailer.len() as u64))
            .and_then(|v| v.checked_add(self.options.comment.len() as u64))
            .ok_or_else(|| ZipError::Unsupported("ZIP 归档总长度溢出".to_owned()))?;
        let mut out = Vec::new();
        let total_usize = usize::try_from(total)
            .map_err(|_| ZipError::Unsupported("ZIP 归档超出地址空间".to_owned()))?;
        out.try_reserve_exact(total_usize)
            .map_err(|_| ZipError::Unsupported("ZIP 归档内存分配失败".to_owned()))?;
        for entry in &self.entries {
            let version_needed = if entry.zip64_local { 45 } else { 20 };
            push_u32(&mut out, LOCAL_SIG);
            push_u16(&mut out, version_needed);
            push_u16(&mut out, ZIP_UTF8_FLAG);
            push_u16(&mut out, self.options.compression.method());
            push_u16(&mut out, ZIP_DOS_TIME);
            push_u16(&mut out, ZIP_DOS_DATE);
            push_u32(&mut out, entry.crc32);
            let (c_size, u_size) = if entry.zip64_local {
                (u32::MAX, u32::MAX)
            } else {
                (
                    entry.compressed.len() as u32,
                    entry.uncompressed_size as u32,
                )
            };
            push_u32(&mut out, c_size);
            push_u32(&mut out, u_size);
            push_u16(&mut out, entry.name.len() as u16);
            let extra = if entry.zip64_local {
                zip64_local_extra(entry.uncompressed_size, entry.compressed.len() as u64)
            } else {
                Vec::new()
            };
            push_u16(&mut out, extra.len() as u16);
            out.extend_from_slice(&entry.name);
            out.extend_from_slice(&extra);
            out.extend_from_slice(&entry.compressed);
        }
        out.extend_from_slice(&central);
        out.extend_from_slice(&trailer);
        out.extend_from_slice(&self.options.comment);
        Ok(out)
    }

    /// 打包并写入磁盘文件，返回写出的字节数。
    pub fn write_to(self, path: impl AsRef<Path>) -> Result<usize, ZipError> {
        let bytes = self.finish()?;
        let path = path.as_ref();
        std::fs::write(path, &bytes)
            .map_err(|err| ZipError::Io(format!("{}：{err}", path.display())))?;
        Ok(bytes.len())
    }
}

/// UTF-8 文件名标志位（bit 11）。
const ZIP_UTF8_FLAG: u16 = 0x0800;
/// 固定 DOS 时间 00:00:00（无系统时钟）。
const ZIP_DOS_TIME: u16 = 0;
/// 固定 DOS 日期 1980-01-01。
const ZIP_DOS_DATE: u16 = 0x0021;
/// 中心目录 `version made by`：Unix (3) + 2.0。
const ZIP_UNIX_MADE_BY: u16 = 0x031E;
/// Unix 常规文件权限 0644 对应的外部属性高 16 位。
const ZIP_UNIX_FILE_ATTRS: u32 = 0o100644 << 16;

fn push_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

/// 本地文件头 Zip64 扩展字段：原始大小与压缩大小均为哨兵时依次提供两个 u64。
fn zip64_local_extra(uncompressed: u64, compressed: u64) -> Vec<u8> {
    let mut data = Vec::with_capacity(16);
    push_u64(&mut data, uncompressed);
    push_u64(&mut data, compressed);
    zip64_extra_field(&data)
}

/// 包装为 ID = 0x0001 的 Zip64 扩展字段记录。
fn zip64_extra_field(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + data.len());
    push_u16(&mut out, ZIP64_EXTRA_ID);
    push_u16(&mut out, data.len() as u16);
    out.extend_from_slice(data);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset::{MemoryReader, OverlayReader};
    use flate2::write::DeflateEncoder;
    use std::io::Write;

    /// 测试用 ZIP 构造器：支持 store/deflate、目录、UTF-8 标志、Zip64 哨兵与自定义标志。
    struct TestZip {
        files: Vec<(String, Vec<u8>, u16, u16)>,
        dirs: Vec<String>,
    }

    impl TestZip {
        fn new() -> Self {
            Self {
                files: Vec::new(),
                dirs: Vec::new(),
            }
        }

        fn push_store(&mut self, name: &str, data: &[u8]) {
            self.push(name, data, 0, 0);
        }

        fn push_deflate(&mut self, name: &str, data: &[u8]) {
            self.push(name, data, 8, 0);
        }

        fn push(&mut self, name: &str, data: &[u8], method: u16, flags: u16) {
            self.files
                .push((name.to_owned(), data.to_vec(), method, flags));
        }

        fn finish(&self) -> Vec<u8> {
            self.finish_with_zip64(false)
        }

        fn finish_with_zip64(&self, force_zip64: bool) -> Vec<u8> {
            let mut out = Vec::new();
            let mut central = Vec::new();
            for (name, data, method, flags) in &self.files {
                let raw_name = name.as_bytes();
                let compressed = if *method == 8 {
                    let mut encoder =
                        DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                    encoder.write_all(data).unwrap();
                    encoder.finish().unwrap()
                } else {
                    data.clone()
                };
                let local_offset = out.len() as u64;
                let crc = crc32_ieee(data);
                let central_extra = if force_zip64 {
                    let mut extra = Vec::new();
                    extra.extend_from_slice(&ZIP64_EXTRA_ID.to_le_bytes());
                    extra.extend_from_slice(&24u16.to_le_bytes());
                    extra.extend_from_slice(&(data.len() as u64).to_le_bytes());
                    extra.extend_from_slice(&(compressed.len() as u64).to_le_bytes());
                    extra.extend_from_slice(&local_offset.to_le_bytes());
                    extra
                } else {
                    Vec::new()
                };
                out.extend_from_slice(&LOCAL_SIG.to_le_bytes());
                out.extend_from_slice(&45u16.to_le_bytes());
                out.extend_from_slice(&flags.to_le_bytes());
                out.extend_from_slice(&method.to_le_bytes());
                out.extend_from_slice(&0u16.to_le_bytes());
                out.extend_from_slice(&0u16.to_le_bytes());
                out.extend_from_slice(&crc.to_le_bytes());
                out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
                out.extend_from_slice(&(data.len() as u32).to_le_bytes());
                out.extend_from_slice(&(raw_name.len() as u16).to_le_bytes());
                out.extend_from_slice(&0u16.to_le_bytes());
                out.extend_from_slice(raw_name);
                out.extend_from_slice(&compressed);

                central.extend_from_slice(&CENTRAL_SIG.to_le_bytes());
                central.extend_from_slice(&45u16.to_le_bytes());
                central.extend_from_slice(&45u16.to_le_bytes());
                central.extend_from_slice(&flags.to_le_bytes());
                central.extend_from_slice(&method.to_le_bytes());
                central.extend_from_slice(&0u16.to_le_bytes());
                central.extend_from_slice(&0u16.to_le_bytes());
                central.extend_from_slice(&crc.to_le_bytes());
                central.extend_from_slice(
                    &(if force_zip64 {
                        u32::MAX
                    } else {
                        compressed.len() as u32
                    })
                    .to_le_bytes(),
                );
                central.extend_from_slice(
                    &(if force_zip64 {
                        u32::MAX
                    } else {
                        data.len() as u32
                    })
                    .to_le_bytes(),
                );
                central.extend_from_slice(&(raw_name.len() as u16).to_le_bytes());
                central.extend_from_slice(&(central_extra.len() as u16).to_le_bytes());
                central.extend_from_slice(&0u16.to_le_bytes());
                central.extend_from_slice(&0u16.to_le_bytes());
                central.extend_from_slice(&0u16.to_le_bytes());
                central.extend_from_slice(&0u32.to_le_bytes());
                central.extend_from_slice(
                    &(if force_zip64 {
                        u32::MAX
                    } else {
                        local_offset as u32
                    })
                    .to_le_bytes(),
                );
                central.extend_from_slice(raw_name);
                central.extend_from_slice(&central_extra);
            }
            for dir in &self.dirs {
                let raw_name = dir.as_bytes();
                central.extend_from_slice(&CENTRAL_SIG.to_le_bytes());
                central.extend_from_slice(&45u16.to_le_bytes());
                central.extend_from_slice(&45u16.to_le_bytes());
                central.extend_from_slice(&0x0800u16.to_le_bytes());
                central.extend_from_slice(&0u16.to_le_bytes());
                central.extend_from_slice(&0u16.to_le_bytes());
                central.extend_from_slice(&0u16.to_le_bytes());
                central.extend_from_slice(&0u32.to_le_bytes());
                central.extend_from_slice(&0u32.to_le_bytes());
                central.extend_from_slice(&0u32.to_le_bytes());
                central.extend_from_slice(&(raw_name.len() as u16).to_le_bytes());
                central.extend_from_slice(&0u16.to_le_bytes());
                central.extend_from_slice(&0u16.to_le_bytes());
                central.extend_from_slice(&0u16.to_le_bytes());
                central.extend_from_slice(&0u16.to_le_bytes());
                central.extend_from_slice(&0o040755u32.to_le_bytes());
                central.extend_from_slice(&0u32.to_le_bytes());
                central.extend_from_slice(raw_name);
            }
            let cd_offset = out.len() as u64;
            out.extend_from_slice(&central);
            let cd_size = central.len() as u64;
            let count = self.files.len() + self.dirs.len();
            if force_zip64 {
                let zip64_offset = out.len() as u64;
                out.extend_from_slice(&ZIP64_EOCD_SIG.to_le_bytes());
                out.extend_from_slice(&44u64.to_le_bytes());
                out.extend_from_slice(&45u16.to_le_bytes());
                out.extend_from_slice(&45u16.to_le_bytes());
                out.extend_from_slice(&0u32.to_le_bytes());
                out.extend_from_slice(&0u32.to_le_bytes());
                out.extend_from_slice(&(count as u64).to_le_bytes());
                out.extend_from_slice(&(count as u64).to_le_bytes());
                out.extend_from_slice(&cd_size.to_le_bytes());
                out.extend_from_slice(&cd_offset.to_le_bytes());
                out.extend_from_slice(&ZIP64_LOCATOR_SIG.to_le_bytes());
                out.extend_from_slice(&0u32.to_le_bytes());
                out.extend_from_slice(&zip64_offset.to_le_bytes());
                out.extend_from_slice(&1u32.to_le_bytes());
            }
            out.extend_from_slice(&EOCD_SIG.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&(count.min(u16::MAX as usize) as u16).to_le_bytes());
            out.extend_from_slice(&(count.min(u16::MAX as usize) as u16).to_le_bytes());
            out.extend_from_slice(
                &(if force_zip64 {
                    u32::MAX
                } else {
                    cd_size as u32
                })
                .to_le_bytes(),
            );
            out.extend_from_slice(
                &(if force_zip64 {
                    u32::MAX
                } else {
                    cd_offset as u32
                })
                .to_le_bytes(),
            );
            out.extend_from_slice(&0u16.to_le_bytes());
            out
        }
    }

    #[test]
    fn crc32_matches_known_vector() {
        assert_eq!(crc32_ieee(b"123456789"), 0xcbf4_3926);
        assert_eq!(crc32_ieee(b""), 0);
    }

    #[test]
    fn zip_reader_store_and_deflate() {
        let mut zip = TestZip::new();
        zip.push_store("a.json", br#"{"v":1}"#);
        zip.push_deflate("sub/deep/b.txt", b"hello rgpui zip!".repeat(20).as_slice());
        zip.dirs.push("sub/".to_owned());
        let reader = ZipReader::from_bytes(zip.finish()).unwrap();
        assert_eq!(
            reader.keys(),
            vec![AssetKey::new("a.json"), AssetKey::new("sub/deep/b.txt")]
        );
        assert_eq!(reader.len(), 2);
        assert_eq!(
            reader.read(&AssetKey::new("a.json")).unwrap(),
            br#"{"v":1}"#
        );
        assert_eq!(
            reader.read(&AssetKey::new("sub/deep/b.txt")).unwrap(),
            b"hello rgpui zip!".repeat(20)
        );
        let meta = reader.metadata(&AssetKey::new("a.json")).unwrap();
        assert_eq!(meta.size, 7);
        assert_eq!(
            meta.revision,
            (u64::from(crc32_ieee(br#"{"v":1}"#)) << 32) | 7
        );
    }

    #[test]
    fn zip_reader_supports_zip64_and_utf8() {
        let mut zip = TestZip::new();
        zip.push("动画/星星.lottie.json", br#"{"layers":[]}"#, 8, 0x0800);
        let bytes = zip.finish_with_zip64(true);
        let reader = ZipReader::from_bytes(bytes).unwrap();
        assert_eq!(
            reader
                .read(&AssetKey::new("动画/星星.lottie.json"))
                .unwrap(),
            br#"{"layers":[]}"#
        );
        assert_eq!(reader.keys(), vec![AssetKey::new("动画/星星.lottie.json")]);
    }

    #[test]
    fn zip_reader_rejects_path_escape() {
        for bad in ["../evil.txt", "/abs.txt", "a/../b.txt", "C:/win.ini"] {
            let mut zip = TestZip::new();
            zip.push_store(bad, b"x");
            let err = ZipReader::from_bytes(zip.finish()).unwrap_err();
            assert!(
                matches!(err, ZipError::InvalidKey(_)),
                "应拒绝 {bad}：{err}"
            );
        }
    }

    #[test]
    fn zip_reader_normalizes_windows_separators() {
        let mut zip = TestZip::new();
        zip.push_store("demo\\ui\\icon.json", b"ok");
        let reader = ZipReader::from_bytes(zip.finish()).unwrap();
        assert_eq!(reader.keys(), vec![AssetKey::new("demo/ui/icon.json")]);
        assert_eq!(
            reader.read(&AssetKey::new("demo/ui/icon.json")).unwrap(),
            b"ok"
        );
    }

    #[test]
    fn zip_reader_detects_crc_and_length_corruption() {
        let mut zip = TestZip::new();
        zip.push_store("data.bin", b"abcdefgh");
        let mut bytes = zip.finish();
        let data_pos = bytes.windows(8).position(|w| w == b"abcdefgh").unwrap();
        bytes[data_pos] = b'X';
        let reader = ZipReader::from_bytes(bytes).unwrap();
        assert!(matches!(
            reader.read(&AssetKey::new("data.bin")),
            Err(AssetError::Parse(msg)) if msg.contains("CRC-32")
        ));
    }

    #[test]
    fn zip_reader_detects_duplicate_keys() {
        let mut zip = TestZip::new();
        zip.push_store("same.txt", b"1");
        zip.push_store("same.txt", b"2");
        assert_eq!(
            ZipReader::from_bytes(zip.finish()).unwrap_err(),
            ZipError::DuplicateKey(AssetKey::new("same.txt"))
        );
    }

    #[test]
    fn zip_reader_rejects_encrypted_and_unsupported_methods() {
        let mut encrypted = TestZip::new();
        encrypted.push("secret.txt", b"x", 0, 0x0001);
        assert!(matches!(
            ZipReader::from_bytes(encrypted.finish()),
            Err(ZipError::Unsupported(_))
        ));
        let mut unknown = TestZip::new();
        unknown.push("bzip.bin", b"x", 12, 0);
        assert!(matches!(
            ZipReader::from_bytes(unknown.finish()),
            Err(ZipError::Unsupported(_))
        ));
    }

    #[test]
    fn zip_reader_enforces_uncompressed_limit() {
        let mut zip = TestZip::new();
        zip.push_store("big.bin", &[0u8; 64]);
        let bytes = zip.finish();
        assert_eq!(
            parse_zip(&bytes, 16).unwrap_err(),
            ZipError::LimitExceeded {
                key: AssetKey::new("big.bin"),
                limit: 16,
            }
        );
        // with_limit 在读取期同样生效，防止 Deflate 解压炸弹。
        let mut deflated = TestZip::new();
        deflated.push_deflate("repeat.bin", &vec![7u8; 1024]);
        let reader = ZipReader::from_bytes(deflated.finish()).unwrap();
        let limited = reader.clone().with_limit(16);
        assert!(matches!(
            limited.read(&AssetKey::new("repeat.bin")),
            Err(AssetError::Parse(msg)) if msg.contains("超过限制")
        ));
        assert_eq!(
            reader.read(&AssetKey::new("repeat.bin")).unwrap().len(),
            1024
        );
    }

    #[test]
    fn zip_reader_stops_deflate_bomb_by_take_limit() {
        // 中心目录谎报 8 字节、实际 deflate 展开出 1024 字节：解压期上限必须截断。
        let payload = vec![9u8; 1024];
        let mut encoder = DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&payload).unwrap();
        let compressed = encoder.finish().unwrap();
        let name = b"bomb.bin";
        let mut out = Vec::new();
        out.extend_from_slice(&LOCAL_SIG.to_le_bytes());
        out.extend_from_slice(&45u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&8u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc32_ieee(&payload[..8]).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // 带 data descriptor 时本地头可为 0
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(&compressed);
        let cd_offset = out.len() as u64;
        out.extend_from_slice(&CENTRAL_SIG.to_le_bytes());
        out.extend_from_slice(&45u16.to_le_bytes());
        out.extend_from_slice(&45u16.to_le_bytes());
        out.extend_from_slice(&0x0008u16.to_le_bytes()); // data descriptor 标志
        out.extend_from_slice(&8u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc32_ieee(&payload[..8]).to_le_bytes());
        out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        out.extend_from_slice(&8u32.to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(name);
        let cd_size = out.len() as u64 - cd_offset;
        out.extend_from_slice(&EOCD_SIG.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&(cd_size as u32).to_le_bytes());
        out.extend_from_slice(&(cd_offset as u32).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());

        let reader = ZipReader::from_bytes(out).unwrap().with_limit(16);
        assert!(matches!(
            reader.read(&AssetKey::new("bomb.bin")),
            Err(AssetError::Parse(msg)) if msg.contains("超过限制")
        ));
    }

    #[test]
    fn zip_reader_rejects_truncated_and_bad_magic() {
        assert_eq!(
            ZipReader::from_bytes(b"not a zip".to_vec()).unwrap_err(),
            ZipError::InvalidMagic
        );
        let mut zip = TestZip::new();
        zip.push_store("ok.txt", b"ok");
        let bytes = zip.finish();
        assert_eq!(
            ZipReader::from_bytes(bytes[..bytes.len() - 5].to_vec()).unwrap_err(),
            ZipError::InvalidMagic
        );
    }

    #[test]
    fn zip_reader_works_with_overlay_and_missing_keys() {
        let mut zip = TestZip::new();
        zip.push_store("base/a.json", b"from-zip");
        let zip_reader = ZipReader::from_bytes(zip.finish()).unwrap();
        let overlay = MemoryReader::new();
        overlay.insert("base/a.json", b"from-disk".to_vec());
        let combined = OverlayReader::new(Box::new(overlay), Box::new(zip_reader));
        assert_eq!(
            combined.read(&AssetKey::new("base/a.json")).unwrap(),
            b"from-disk"
        );
        assert_eq!(
            combined.read(&AssetKey::new("missing.json")),
            Err(AssetError::NotFound(AssetKey::new("missing.json")))
        );
    }

    #[test]
    fn zip_writer_roundtrip_store_and_deflate() {
        let payload = vec![0x5au8; 4096];
        for compression in [ZipCompression::Store, ZipCompression::Deflate] {
            let options = ZipWriterOptions {
                compression,
                ..ZipWriterOptions::default()
            };
            let mut writer = ZipWriter::with_options(options).unwrap();
            writer.add("a/hello.txt", b"hello").unwrap();
            writer.add("动画/星星.json", br#"{"layers":[]}"#).unwrap();
            writer.add("empty.bin", b"").unwrap();
            writer.add("repeat.bin", &payload).unwrap();
            assert_eq!(writer.len(), 4);
            let bytes = writer.finish().unwrap();
            let reader = ZipReader::from_bytes(bytes).unwrap();
            assert_eq!(reader.len(), 4);
            assert_eq!(
                reader.read(&AssetKey::new("a/hello.txt")).unwrap(),
                b"hello"
            );
            assert_eq!(
                reader.read(&AssetKey::new("动画/星星.json")).unwrap(),
                br#"{"layers":[]}"#
            );
            assert!(reader.read(&AssetKey::new("empty.bin")).unwrap().is_empty());
            assert_eq!(reader.read(&AssetKey::new("repeat.bin")).unwrap(), payload);
            assert_eq!(
                reader.metadata(&AssetKey::new("repeat.bin")).unwrap().size,
                4096
            );
        }
    }

    #[test]
    fn zip_writer_is_deterministic_and_compresses_repeated_data() {
        let make = |compression| {
            let mut writer = ZipWriter::with_options(ZipWriterOptions {
                compression,
                ..ZipWriterOptions::default()
            })
            .unwrap();
            writer.add("b.txt", &vec![3u8; 2048]).unwrap();
            writer.add("a.txt", b"short").unwrap();
            writer.finish().unwrap()
        };
        assert_eq!(make(ZipCompression::Store), make(ZipCompression::Store));
        assert_eq!(make(ZipCompression::Deflate), make(ZipCompression::Deflate));
        assert!(make(ZipCompression::Deflate).len() < make(ZipCompression::Store).len());
    }

    #[test]
    fn zip_writer_supports_comment_and_forced_zip64() {
        let comment = b"rgpui deterministic zip".to_vec();
        let mut writer = ZipWriter::with_options(ZipWriterOptions {
            compression: ZipCompression::Store,
            comment: comment.clone(),
            force_zip64: true,
            ..ZipWriterOptions::default()
        })
        .unwrap();
        writer.add("assets/ui.json", b"{}").unwrap();
        let bytes = writer.finish().unwrap();
        assert!(bytes.ends_with(&comment));
        let eocd = &bytes[bytes.len() - comment.len() - EOCD_LEN..bytes.len() - comment.len()];
        assert_eq!(u32_at(eocd, 0).unwrap(), EOCD_SIG);
        assert_eq!(u16_at(eocd, 8).unwrap(), u16::MAX);
        assert_eq!(u32_at(eocd, 12).unwrap(), u32::MAX);
        let reader = ZipReader::from_bytes(bytes).unwrap();
        assert_eq!(
            reader.read(&AssetKey::new("assets/ui.json")).unwrap(),
            b"{}"
        );
    }

    #[test]
    fn zip_writer_rejects_invalid_and_duplicate_keys() {
        let mut writer = ZipWriter::new();
        for bad in [
            "../evil.txt",
            "/abs.txt",
            "a/../b.txt",
            "C:/win.ini",
            "dir/",
            "",
        ] {
            assert!(
                matches!(writer.add(bad, b"x"), Err(ZipError::InvalidKey(_))),
                "应拒绝 {bad}"
            );
        }
        writer.add("dup.txt", b"1").unwrap();
        assert_eq!(
            writer.add("dup.txt", b"2").unwrap_err(),
            ZipError::DuplicateKey(AssetKey::new("dup.txt"))
        );
        let long = "a".repeat(70_000);
        assert!(matches!(
            writer.add(long, b"x"),
            Err(ZipError::Unsupported(_))
        ));
    }

    #[test]
    fn zip_writer_enforces_options_and_uncompressed_limit() {
        assert!(matches!(
            ZipWriter::with_options(ZipWriterOptions {
                deflate_level: 10,
                ..ZipWriterOptions::default()
            }),
            Err(ZipError::Unsupported(_))
        ));
        assert!(matches!(
            ZipWriter::with_options(ZipWriterOptions {
                comment: vec![b'x'; 70_000],
                ..ZipWriterOptions::default()
            }),
            Err(ZipError::Unsupported(_))
        ));
        let mut writer = ZipWriter::with_options(ZipWriterOptions {
            max_uncompressed: 8,
            ..ZipWriterOptions::default()
        })
        .unwrap();
        assert_eq!(
            writer.add("big.bin", &[0u8; 16]).unwrap_err(),
            ZipError::LimitExceeded {
                key: AssetKey::new("big.bin"),
                limit: 8,
            }
        );
    }

    #[test]
    fn zip_writer_add_all_converts_between_readers() {
        let memory = MemoryReader::new();
        memory.insert("z/last.json", b"last".to_vec());
        memory.insert("a/first.json", b"first".to_vec());
        let mut zip = ZipWriter::new();
        assert_eq!(zip.add_all(&memory).unwrap(), 2);
        let bytes = zip.finish().unwrap();
        let zip_reader = ZipReader::from_bytes(bytes).unwrap();
        assert_eq!(
            zip_reader.keys(),
            vec![AssetKey::new("a/first.json"), AssetKey::new("z/last.json")]
        );
        // ZIP → ZIP 二次打包，键与内容保持一致。
        let mut rezip = ZipWriter::with_options(ZipWriterOptions {
            compression: ZipCompression::Store,
            ..ZipWriterOptions::default()
        })
        .unwrap();
        assert_eq!(rezip.add_all(&zip_reader).unwrap(), 2);
        let again = ZipReader::from_bytes(rezip.finish().unwrap()).unwrap();
        assert_eq!(
            again.read(&AssetKey::new("a/first.json")).unwrap(),
            b"first"
        );
        assert_eq!(again.read(&AssetKey::new("z/last.json")).unwrap(), b"last");
    }

    #[test]
    fn zip_writer_empty_archive_and_write_to_file() {
        let empty = ZipWriter::new().finish().unwrap();
        assert_eq!(ZipReader::from_bytes(empty).unwrap().len(), 0);
        let mut writer = ZipWriter::new();
        writer.add("disk/ok.txt", b"on disk").unwrap();
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "rgpui-zip-writer-{}-{}.zip",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let size = writer.write_to(&path).unwrap();
        assert_eq!(size, std::fs::metadata(&path).unwrap().len() as usize);
        let reader = ZipReader::open(&path).unwrap();
        assert_eq!(
            reader.read(&AssetKey::new("disk/ok.txt")).unwrap(),
            b"on disk"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn zip_writer_fixed_dos_timestamp_and_utf8_flag() {
        let mut writer = ZipWriter::new();
        writer.add("x.txt", b"x").unwrap();
        let bytes = writer.finish().unwrap();
        assert_eq!(u32_at(&bytes, 0).unwrap(), LOCAL_SIG);
        assert_eq!(u16_at(&bytes, 6).unwrap(), ZIP_UTF8_FLAG);
        assert_eq!(u16_at(&bytes, 10).unwrap(), ZIP_DOS_TIME);
        assert_eq!(u16_at(&bytes, 12).unwrap(), ZIP_DOS_DATE);
        let cd = bytes
            .windows(4)
            .position(|w| w == &CENTRAL_SIG.to_le_bytes())
            .unwrap();
        assert_eq!(u16_at(&bytes, cd + 8).unwrap(), ZIP_UTF8_FLAG);
        assert_eq!(u16_at(&bytes, cd + 14).unwrap(), ZIP_DOS_DATE);
        assert_eq!(u32_at(&bytes, cd + 38).unwrap(), ZIP_UNIX_FILE_ATTRS);
    }
}
