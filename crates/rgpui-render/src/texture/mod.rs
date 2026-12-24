//! KTX2 压缩纹理容器解析与 CPU 解码（零新增版本依赖）。
//!
//! 容器层复用已在 `Cargo.lock` 中的 `ktx2`（RFC KTX2 头、mip 索引、DFD、KVD），
//! 本模块补齐超压缩解压（None / ZLIB / Zstandard）与常见 GPU 块格式解码为
//! RGBA8（含 BC7/BPTC 全 8 模式、BC6H HDR 全 14 模式与 ASTC 2D LDR/HDR 全 14 种块尺寸），
//! 供资源预览、缩略图与无 GPU 环境降级使用。
//! BasisLZ 仍返回明确的不支持诊断，不静默输出错误像素。

/// ASTC 2D LDR / HDR 块解码（内部实现）。
mod astc;
/// BC6H / BPTC HDR 块解码（内部实现）。
mod bc6h;
/// BC7 / BPTC 块解码（内部实现）。
mod bc7;
/// KTX2 容器解析、超压缩解压与块格式解码。
pub mod ktx2;

pub use ktx2::{
    KTX2_DEFAULT_MAX_DIMENSION, KTX2_DEFAULT_MAX_UNCOMPRESSED, Ktx2Error, Ktx2Format, Ktx2Image,
    Ktx2Info, Ktx2Options, Ktx2Reader, Ktx2Supercompression,
};
