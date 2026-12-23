//! 资源加载与热重载：统一读取器、后台异步加载、版本化缓存与预览解析。
//!
//! - [`reader`]：内存 / 文件 / 覆盖读取器，`AssetKey` 与内容修订号。
//! - [`server`]：`AssetServer` 版本化缓存、异步加载凭据与 `AssetWatcher` 显式变更检测。
//! - [`auto_watch`]：`AutoWatcher` 帧节拍驱动的后台自动监听（非阻塞快照与变更检测）。
//! - [`preview`]：按内容识别 Lottie / 图集清单 / Tiled 地图 / 字体并生成 HUD 摘要。
//! - [`pak`]：确定性 RGPK 归档打包与校验读取（可作为 [`ResourceReader`] 接入）。
//! - [`zip`]：标准 ZIP 归档读取与确定性写入（Store/Deflate、Zip64、CRC-32 与解压上限）。
//!
//! 前台线程只调用非阻塞的 `AssetServer::poll`；文件 I/O 通过 `BackgroundExecutor`
//! 在后台执行，符合核心「前台不阻塞」约束，也不依赖系统时钟。

/// 帧节拍驱动的后台自动资源监听。
pub mod auto_watch;
/// 确定性 RGPK 资源包打包与读取。
pub mod pak;
/// 统一资源类型解析与预览摘要。
pub mod preview;
/// 资源读取器、键、元数据与错误。
pub mod reader;
/// 版本化资源缓存、异步加载与热重载检测。
pub mod server;
/// 标准 ZIP 归档读取器与确定性写入器（零新依赖）。
pub mod zip;

pub use auto_watch::{AutoWatchConfig, AutoWatchPhase, AutoWatcher};
pub use pak::{PAK_HEADER_LEN, PAK_MAGIC, PAK_VERSION, PakError, PakReader, PakWriter, fnv1a64};
pub use preview::{AssetKind, AssetSummary, AssetValue, parse_asset, preview_entry};
pub use reader::{
    AssetChecksum, AssetError, AssetKey, AssetVersion, FileReader, MemoryReader, OverlayReader,
    ResourceMeta, ResourceReader,
};
pub use server::{
    AssetChange, AssetEntry, AssetEvent, AssetLoadOutcome, AssetServer, AssetState, AssetTicket,
    AssetWatcher,
};
pub use zip::{
    DEFAULT_MAX_UNCOMPRESSED, ZipCompression, ZipError, ZipReader, ZipWriter, ZipWriterOptions,
    crc32_ieee,
};
