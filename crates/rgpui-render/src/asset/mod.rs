//! 资源加载与热重载：统一读取器、后台异步加载、版本化缓存与预览解析。
//!
//! - [`reader`]：内存 / 文件 / 覆盖读取器，`AssetKey` 与内容修订号。
//! - [`server`]：`AssetServer` 版本化缓存、异步加载凭据与 `AssetWatcher` 显式变更检测。
//! - [`preview`]：按内容识别 Lottie / 图集清单 / Tiled 地图 / 字体并生成 HUD 摘要。
//!
//! 前台线程只调用非阻塞的 `AssetServer::poll`；文件 I/O 通过 `BackgroundExecutor`
//! 在后台执行，符合核心「前台不阻塞」约束，也不依赖系统时钟。

/// 统一资源类型解析与预览摘要。
pub mod preview;
/// 资源读取器、键、元数据与错误。
pub mod reader;
/// 版本化资源缓存、异步加载与热重载检测。
pub mod server;

pub use preview::{AssetKind, AssetSummary, AssetValue, parse_asset, preview_entry};
pub use reader::{
    AssetChecksum, AssetError, AssetKey, AssetVersion, FileReader, MemoryReader, OverlayReader,
    ResourceMeta, ResourceReader,
};
pub use server::{
    AssetChange, AssetEntry, AssetEvent, AssetLoadOutcome, AssetServer, AssetState, AssetTicket,
    AssetWatcher,
};
