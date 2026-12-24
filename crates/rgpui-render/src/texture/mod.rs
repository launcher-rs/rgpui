//! KTX2 压缩纹理容器解析、CPU 解码与编码（零新增版本依赖）。
//!
//! 容器层复用已在 `Cargo.lock` 中的 `ktx2`（RFC KTX2 头、mip 索引、DFD、KVD），
//! 本模块补齐超压缩解压/压缩（None / ZLIB / Zstandard）、常见 GPU 块格式解码为
//! RGBA8（含 BC7/BPTC 全 8 模式、BC6H HDR 全 14 模式与 ASTC 2D LDR/HDR 全 14 种块尺寸），
//! 以及 RGBA8 → 未压缩通道格式 / BC1·BC3·BC4·BC5 / ETC2·EAC / BC7 / BC6H HDR 的确定性编码与 mipmap 生成，
//! 供资源预览、缩略图与无 GPU 环境降级使用。
//! BasisLZ 仍返回明确的不支持诊断，不静默输出错误像素。

/// ASTC 2D LDR / HDR 块解码（内部实现）。
mod astc;
/// RGBA8 → ASTC 2D LDR 确定性块编码（内部实现）。
mod astc_encode;
/// RGBA8 → ASTC 2D HDR/SFLOAT 确定性块编码（内部实现）。
mod astc_hdr_encode;
/// BC6H / BPTC HDR 块解码（内部实现）。
mod bc6h;
/// RGBA8 → BC6H/BPTC HDR 确定性块编码（内部实现）。
mod bc6h_encode;
/// BC7 / BPTC 块解码（内部实现）。
mod bc7;
/// RGBA8 → BC7/BPTC 确定性块编码（内部实现）。
mod bc7_encode;
/// RGBA8 → KTX2 确定性编码（通道重排、BC1/BC3/BC4/BC5、ETC2/EAC、BC7、mipmap）。
pub mod encode;
/// KTX2 容器解析、写入、超压缩解压与块格式解码。
pub mod ktx2;

pub use encode::{Ktx2EncodeFormat, Ktx2EncodeOptions, Ktx2MipLevels, encode_rgba8};
pub use ktx2::{
    KTX2_DEFAULT_MAX_DIMENSION, KTX2_DEFAULT_MAX_UNCOMPRESSED, Ktx2Error, Ktx2Format, Ktx2Image,
    Ktx2Info, Ktx2Options, Ktx2Reader, Ktx2Supercompression, Ktx2Writer,
};
