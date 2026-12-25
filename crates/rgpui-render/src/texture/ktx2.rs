//! KTX2 纹理容器、超压缩解压与常见 GPU 块格式解码。
//!
//! - 容器：复用 `ktx2` 解析头、mip 索引、DFD 与 KVD，并补充 4 字节对齐、
//!   维度与 level 长度一致性检查。
//! - 超压缩：支持 None / ZLIB / Zstandard（复用已在 lock 的 `flate2` / `zstd`），
//!   BasisLZ 与其它方案给出明确诊断；解压受 `Ktx2Options` 上限约束。
//! - 解码：支持 RGBA8/BGRA8/RGB8/RG8/R8、BC1–BC5、BC6H（BPTC HDR 全 14 模式）、
//!   BC7（BPTC 全 8 模式）、ETC2 RGB/A1/A8 与 EAC，
//!   输出预乘无关、行优先的 RGBA8 缓冲；sRGB 格式保留编码值供 GPU 采样或
//!   PNG 输出，不在此处做线性化；BC6H 半浮点 HDR 钳制到 0..=255。

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::Read;
use std::path::Path;

use flate2::read::ZlibDecoder;
use ktx2::{ColorModel, DfdBlockBasic, Format, Header, SupercompressionScheme};

/// 单个 mip 级解压后允许的最大字节数（默认 128 MiB）。
pub const KTX2_DEFAULT_MAX_UNCOMPRESSED: usize = 128 * 1024 * 1024;
/// 允许的最大纹理边长（默认 16384）。
pub const KTX2_DEFAULT_MAX_DIMENSION: u32 = 16384;

/// KTX2 解析与解码上限配置。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ktx2Options {
    /// 单个 mip 级解压后的最大字节数。
    pub max_uncompressed: usize,
    /// 0 级允许的最大宽/高。
    pub max_dimension: u32,
}

impl Default for Ktx2Options {
    fn default() -> Self {
        Self {
            max_uncompressed: KTX2_DEFAULT_MAX_UNCOMPRESSED,
            max_dimension: KTX2_DEFAULT_MAX_DIMENSION,
        }
    }
}

impl Ktx2Options {
    /// 设置单 mip 级解压上限。
    pub fn max_uncompressed(mut self, bytes: usize) -> Self {
        self.max_uncompressed = bytes.max(1);
        self
    }

    /// 设置 0 级最大边长。
    pub fn max_dimension(mut self, dimension: u32) -> Self {
        self.max_dimension = dimension.max(1);
        self
    }
}

/// KTX2 文件头魔数（12 字节）。
const KTX2_MAGIC: [u8; 12] = [
    0xAB, b'K', b'T', b'X', b' ', b'2', b'0', 0xBB, b'\r', b'\n', 0x1A, b'\n',
];

/// KTX2 解析与解码错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ktx2Error {
    /// 文件头魔数不匹配。
    InvalidMagic,
    /// 容器结构非法或越界。
    Malformed(String),
    /// 纹理格式尚未支持。
    UnsupportedFormat(String),
    /// 超压缩方案尚未支持。
    UnsupportedSupercompression(String),
    /// 超压缩数据解压失败。
    Decompress(String),
    /// 超过配置的大小或维度上限。
    LimitExceeded(String),
    /// 文件读取失败。
    Io(String),
}

impl fmt::Display for Ktx2Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMagic => f.write_str("不是有效的 KTX2 文件（魔数不匹配）"),
            Self::Malformed(msg) => write!(f, "KTX2 结构错误：{msg}"),
            Self::UnsupportedFormat(msg) => write!(f, "不支持的 KTX2 纹理格式：{msg}"),
            Self::UnsupportedSupercompression(msg) => {
                write!(f, "不支持的 KTX2 超压缩方案：{msg}")
            }
            Self::Decompress(msg) => write!(f, "KTX2 解压失败：{msg}"),
            Self::LimitExceeded(msg) => write!(f, "KTX2 超出资源上限：{msg}"),
            Self::Io(msg) => write!(f, "KTX2 读取失败：{msg}"),
        }
    }
}

impl std::error::Error for Ktx2Error {}

/// KTX2 超压缩方案。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ktx2Supercompression {
    /// 无超压缩。
    None,
    /// Zstandard。
    Zstandard,
    /// ZLIB。
    Zlib,
}

impl Ktx2Supercompression {
    /// 方案的展示名。
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Zstandard => "zstd",
            Self::Zlib => "zlib",
        }
    }
}

/// 本模块支持 CPU 解码的 vkFormat 集合。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ktx2Format {
    /// VK_FORMAT_R8_UNORM (9)。
    R8Unorm,
    /// VK_FORMAT_R8_SRGB (15)。
    R8Srgb,
    /// VK_FORMAT_R8G8_UNORM (16)。
    R8G8Unorm,
    /// VK_FORMAT_R8G8_SRGB (22)。
    R8G8Srgb,
    /// VK_FORMAT_R8G8B8_UNORM (23)。
    R8G8B8Unorm,
    /// VK_FORMAT_R8G8B8_SRGB (29)。
    R8G8B8Srgb,
    /// VK_FORMAT_B8G8R8_UNORM (30)。
    B8G8R8Unorm,
    /// VK_FORMAT_B8G8R8_SRGB (36)。
    B8G8R8Srgb,
    /// VK_FORMAT_R8G8B8A8_UNORM (37)。
    R8G8B8A8Unorm,
    /// VK_FORMAT_R8G8B8A8_SRGB (43)。
    R8G8B8A8Srgb,
    /// VK_FORMAT_B8G8R8A8_UNORM (44)。
    B8G8R8A8Unorm,
    /// VK_FORMAT_B8G8R8A8_SRGB (50)。
    B8G8R8A8Srgb,
    /// VK_FORMAT_BC1_RGB_UNORM_BLOCK (131)。
    Bc1RgbUnorm,
    /// VK_FORMAT_BC1_RGB_SRGB_BLOCK (132)。
    Bc1RgbSrgb,
    /// VK_FORMAT_BC1_RGBA_UNORM_BLOCK (133)。
    Bc1RgbaUnorm,
    /// VK_FORMAT_BC1_RGBA_SRGB_BLOCK (134)。
    Bc1RgbaSrgb,
    /// VK_FORMAT_BC2_UNORM_BLOCK (135)。
    Bc2Unorm,
    /// VK_FORMAT_BC2_SRGB_BLOCK (136)。
    Bc2Srgb,
    /// VK_FORMAT_BC3_UNORM_BLOCK (137)。
    Bc3Unorm,
    /// VK_FORMAT_BC3_SRGB_BLOCK (138)。
    Bc3Srgb,
    /// VK_FORMAT_BC4_UNORM_BLOCK (139)。
    Bc4Unorm,
    /// VK_FORMAT_BC5_UNORM_BLOCK (141)。
    Bc5Unorm,
    /// VK_FORMAT_BC6H_UFLOAT_BLOCK (143)。
    Bc6hUfloat,
    /// VK_FORMAT_BC6H_SFLOAT_BLOCK (144)。
    Bc6hSfloat,
    /// VK_FORMAT_BC7_UNORM_BLOCK (145)。
    Bc7Unorm,
    /// VK_FORMAT_BC7_SRGB_BLOCK (146)。
    Bc7Srgb,
    /// VK_FORMAT_ETC2_R8G8B8_UNORM_BLOCK (147)。
    Etc2RgbUnorm,
    /// VK_FORMAT_ETC2_R8G8B8_SRGB_BLOCK (148)。
    Etc2RgbSrgb,
    /// VK_FORMAT_ETC2_R8G8B8A1_UNORM_BLOCK (149)。
    Etc2RgbA1Unorm,
    /// VK_FORMAT_ETC2_R8G8B8A1_SRGB_BLOCK (150)。
    Etc2RgbA1Srgb,
    /// VK_FORMAT_ETC2_R8G8B8A8_UNORM_BLOCK (151)。
    Etc2RgbA8Unorm,
    /// VK_FORMAT_ETC2_R8G8B8A8_SRGB_BLOCK (152)。
    Etc2RgbA8Srgb,
    /// VK_FORMAT_EAC_R11_UNORM_BLOCK (153)。
    EacR11Unorm,
    /// VK_FORMAT_EAC_R11G11_UNORM_BLOCK (155)。
    EacR11G11Unorm,
    /// VK_FORMAT_ASTC_4x4_UNORM_BLOCK (157)。
    Astc4x4Unorm,
    /// VK_FORMAT_ASTC_4x4_SRGB_BLOCK (158)。
    Astc4x4Srgb,
    /// VK_FORMAT_ASTC_5x4_UNORM_BLOCK (159)。
    Astc5x4Unorm,
    /// VK_FORMAT_ASTC_5x4_SRGB_BLOCK (160)。
    Astc5x4Srgb,
    /// VK_FORMAT_ASTC_5x5_UNORM_BLOCK (161)。
    Astc5x5Unorm,
    /// VK_FORMAT_ASTC_5x5_SRGB_BLOCK (162)。
    Astc5x5Srgb,
    /// VK_FORMAT_ASTC_6x5_UNORM_BLOCK (163)。
    Astc6x5Unorm,
    /// VK_FORMAT_ASTC_6x5_SRGB_BLOCK (164)。
    Astc6x5Srgb,
    /// VK_FORMAT_ASTC_6x6_UNORM_BLOCK (165)。
    Astc6x6Unorm,
    /// VK_FORMAT_ASTC_6x6_SRGB_BLOCK (166)。
    Astc6x6Srgb,
    /// VK_FORMAT_ASTC_8x5_UNORM_BLOCK (167)。
    Astc8x5Unorm,
    /// VK_FORMAT_ASTC_8x5_SRGB_BLOCK (168)。
    Astc8x5Srgb,
    /// VK_FORMAT_ASTC_8x6_UNORM_BLOCK (169)。
    Astc8x6Unorm,
    /// VK_FORMAT_ASTC_8x6_SRGB_BLOCK (170)。
    Astc8x6Srgb,
    /// VK_FORMAT_ASTC_8x8_UNORM_BLOCK (171)。
    Astc8x8Unorm,
    /// VK_FORMAT_ASTC_8x8_SRGB_BLOCK (172)。
    Astc8x8Srgb,
    /// VK_FORMAT_ASTC_10x5_UNORM_BLOCK (173)。
    Astc10x5Unorm,
    /// VK_FORMAT_ASTC_10x5_SRGB_BLOCK (174)。
    Astc10x5Srgb,
    /// VK_FORMAT_ASTC_10x6_UNORM_BLOCK (175)。
    Astc10x6Unorm,
    /// VK_FORMAT_ASTC_10x6_SRGB_BLOCK (176)。
    Astc10x6Srgb,
    /// VK_FORMAT_ASTC_10x8_UNORM_BLOCK (177)。
    Astc10x8Unorm,
    /// VK_FORMAT_ASTC_10x8_SRGB_BLOCK (178)。
    Astc10x8Srgb,
    /// VK_FORMAT_ASTC_10x10_UNORM_BLOCK (179)。
    Astc10x10Unorm,
    /// VK_FORMAT_ASTC_10x10_SRGB_BLOCK (180)。
    Astc10x10Srgb,
    /// VK_FORMAT_ASTC_12x10_UNORM_BLOCK (181)。
    Astc12x10Unorm,
    /// VK_FORMAT_ASTC_12x10_SRGB_BLOCK (182)。
    Astc12x10Srgb,
    /// VK_FORMAT_ASTC_12x12_UNORM_BLOCK (183)。
    Astc12x12Unorm,
    /// VK_FORMAT_ASTC_12x12_SRGB_BLOCK (184)。
    Astc12x12Srgb,
    /// VK_FORMAT_ASTC_*_SFLOAT_BLOCK (1000066000..=1000066013，以块宽高区分)。
    AstcHdr(u8, u8),
}

/// ASTC SFLOAT 14 种 2D 块尺寸的宽高表，与 vkFormat 1000066000..=1000066013 一一对应。
const ASTC_HDR_DIMS: [(u8, u8); 14] = [
    (4, 4),
    (5, 4),
    (5, 5),
    (6, 5),
    (6, 6),
    (8, 5),
    (8, 6),
    (8, 8),
    (10, 5),
    (10, 6),
    (10, 8),
    (10, 10),
    (12, 10),
    (12, 12),
];

/// ASTC SFLOAT 展示名表。
const ASTC_HDR_LABELS: [&str; 14] = [
    "ASTC 4×4 SFLOAT",
    "ASTC 5×4 SFLOAT",
    "ASTC 5×5 SFLOAT",
    "ASTC 6×5 SFLOAT",
    "ASTC 6×6 SFLOAT",
    "ASTC 8×5 SFLOAT",
    "ASTC 8×6 SFLOAT",
    "ASTC 8×8 SFLOAT",
    "ASTC 10×5 SFLOAT",
    "ASTC 10×6 SFLOAT",
    "ASTC 10×8 SFLOAT",
    "ASTC 10×10 SFLOAT",
    "ASTC 12×10 SFLOAT",
    "ASTC 12×12 SFLOAT",
];

impl Ktx2Format {
    /// 由 ASTC SFLOAT 块尺寸表下标构造格式。
    fn from_astc_hdr_index(index: usize) -> Self {
        let (bw, bh) = ASTC_HDR_DIMS[index];
        Self::AstcHdr(bw, bh)
    }

    /// 返回 ASTC SFLOAT 块尺寸表下标。
    fn astc_hdr_index(self) -> Option<usize> {
        match self {
            Self::AstcHdr(bw, bh) => ASTC_HDR_DIMS.iter().position(|&dims| dims == (bw, bh)),
            _ => None,
        }
    }

    /// 是否为 ASTC SFLOAT（HDR）格式。
    pub fn is_astc_hdr(self) -> bool {
        matches!(self, Self::AstcHdr(..))
    }

    /// 从 vkFormat 数值解析支持的格式。
    pub fn from_vk_format(vk_format: u32) -> Option<Self> {
        let format = Format::new(vk_format)?;
        if (1000066000..=1000066013).contains(&vk_format) {
            return Some(Self::from_astc_hdr_index((vk_format - 1000066000) as usize));
        }
        Some(match format {
            Format::R8_UNORM => Self::R8Unorm,
            Format::R8_SRGB => Self::R8Srgb,
            Format::R8G8_UNORM => Self::R8G8Unorm,
            Format::R8G8_SRGB => Self::R8G8Srgb,
            Format::R8G8B8_UNORM => Self::R8G8B8Unorm,
            Format::R8G8B8_SRGB => Self::R8G8B8Srgb,
            Format::B8G8R8_UNORM => Self::B8G8R8Unorm,
            Format::B8G8R8_SRGB => Self::B8G8R8Srgb,
            Format::R8G8B8A8_UNORM => Self::R8G8B8A8Unorm,
            Format::R8G8B8A8_SRGB => Self::R8G8B8A8Srgb,
            Format::B8G8R8A8_UNORM => Self::B8G8R8A8Unorm,
            Format::B8G8R8A8_SRGB => Self::B8G8R8A8Srgb,
            Format::BC1_RGB_UNORM_BLOCK => Self::Bc1RgbUnorm,
            Format::BC1_RGB_SRGB_BLOCK => Self::Bc1RgbSrgb,
            Format::BC1_RGBA_UNORM_BLOCK => Self::Bc1RgbaUnorm,
            Format::BC1_RGBA_SRGB_BLOCK => Self::Bc1RgbaSrgb,
            Format::BC2_UNORM_BLOCK => Self::Bc2Unorm,
            Format::BC2_SRGB_BLOCK => Self::Bc2Srgb,
            Format::BC3_UNORM_BLOCK => Self::Bc3Unorm,
            Format::BC3_SRGB_BLOCK => Self::Bc3Srgb,
            Format::BC4_UNORM_BLOCK => Self::Bc4Unorm,
            Format::BC5_UNORM_BLOCK => Self::Bc5Unorm,
            Format::BC6H_UFLOAT_BLOCK => Self::Bc6hUfloat,
            Format::BC6H_SFLOAT_BLOCK => Self::Bc6hSfloat,
            Format::BC7_UNORM_BLOCK => Self::Bc7Unorm,
            Format::BC7_SRGB_BLOCK => Self::Bc7Srgb,
            Format::ETC2_R8G8B8_UNORM_BLOCK => Self::Etc2RgbUnorm,
            Format::ETC2_R8G8B8_SRGB_BLOCK => Self::Etc2RgbSrgb,
            Format::ETC2_R8G8B8A1_UNORM_BLOCK => Self::Etc2RgbA1Unorm,
            Format::ETC2_R8G8B8A1_SRGB_BLOCK => Self::Etc2RgbA1Srgb,
            Format::ETC2_R8G8B8A8_UNORM_BLOCK => Self::Etc2RgbA8Unorm,
            Format::ETC2_R8G8B8A8_SRGB_BLOCK => Self::Etc2RgbA8Srgb,
            Format::EAC_R11_UNORM_BLOCK => Self::EacR11Unorm,
            Format::EAC_R11G11_UNORM_BLOCK => Self::EacR11G11Unorm,
            Format::ASTC_4x4_UNORM_BLOCK => Self::Astc4x4Unorm,
            Format::ASTC_4x4_SRGB_BLOCK => Self::Astc4x4Srgb,
            Format::ASTC_5x4_UNORM_BLOCK => Self::Astc5x4Unorm,
            Format::ASTC_5x4_SRGB_BLOCK => Self::Astc5x4Srgb,
            Format::ASTC_5x5_UNORM_BLOCK => Self::Astc5x5Unorm,
            Format::ASTC_5x5_SRGB_BLOCK => Self::Astc5x5Srgb,
            Format::ASTC_6x5_UNORM_BLOCK => Self::Astc6x5Unorm,
            Format::ASTC_6x5_SRGB_BLOCK => Self::Astc6x5Srgb,
            Format::ASTC_6x6_UNORM_BLOCK => Self::Astc6x6Unorm,
            Format::ASTC_6x6_SRGB_BLOCK => Self::Astc6x6Srgb,
            Format::ASTC_8x5_UNORM_BLOCK => Self::Astc8x5Unorm,
            Format::ASTC_8x5_SRGB_BLOCK => Self::Astc8x5Srgb,
            Format::ASTC_8x6_UNORM_BLOCK => Self::Astc8x6Unorm,
            Format::ASTC_8x6_SRGB_BLOCK => Self::Astc8x6Srgb,
            Format::ASTC_8x8_UNORM_BLOCK => Self::Astc8x8Unorm,
            Format::ASTC_8x8_SRGB_BLOCK => Self::Astc8x8Srgb,
            Format::ASTC_10x5_UNORM_BLOCK => Self::Astc10x5Unorm,
            Format::ASTC_10x5_SRGB_BLOCK => Self::Astc10x5Srgb,
            Format::ASTC_10x6_UNORM_BLOCK => Self::Astc10x6Unorm,
            Format::ASTC_10x6_SRGB_BLOCK => Self::Astc10x6Srgb,
            Format::ASTC_10x8_UNORM_BLOCK => Self::Astc10x8Unorm,
            Format::ASTC_10x8_SRGB_BLOCK => Self::Astc10x8Srgb,
            Format::ASTC_10x10_UNORM_BLOCK => Self::Astc10x10Unorm,
            Format::ASTC_10x10_SRGB_BLOCK => Self::Astc10x10Srgb,
            Format::ASTC_12x10_UNORM_BLOCK => Self::Astc12x10Unorm,
            Format::ASTC_12x10_SRGB_BLOCK => Self::Astc12x10Srgb,
            Format::ASTC_12x12_UNORM_BLOCK => Self::Astc12x12Unorm,
            Format::ASTC_12x12_SRGB_BLOCK => Self::Astc12x12Srgb,
            _ => return None,
        })
    }

    /// 对应的 vkFormat 数值。
    pub fn vk_format(self) -> u32 {
        if let Some(index) = self.astc_hdr_index() {
            return 1000066000 + index as u32;
        }
        let format = match self {
            Self::R8Unorm => Format::R8_UNORM,
            Self::R8Srgb => Format::R8_SRGB,
            Self::R8G8Unorm => Format::R8G8_UNORM,
            Self::R8G8Srgb => Format::R8G8_SRGB,
            Self::R8G8B8Unorm => Format::R8G8B8_UNORM,
            Self::R8G8B8Srgb => Format::R8G8B8_SRGB,
            Self::B8G8R8Unorm => Format::B8G8R8_UNORM,
            Self::B8G8R8Srgb => Format::B8G8R8_SRGB,
            Self::R8G8B8A8Unorm => Format::R8G8B8A8_UNORM,
            Self::R8G8B8A8Srgb => Format::R8G8B8A8_SRGB,
            Self::B8G8R8A8Unorm => Format::B8G8R8A8_UNORM,
            Self::B8G8R8A8Srgb => Format::B8G8R8A8_SRGB,
            Self::Bc1RgbUnorm => Format::BC1_RGB_UNORM_BLOCK,
            Self::Bc1RgbSrgb => Format::BC1_RGB_SRGB_BLOCK,
            Self::Bc1RgbaUnorm => Format::BC1_RGBA_UNORM_BLOCK,
            Self::Bc1RgbaSrgb => Format::BC1_RGBA_SRGB_BLOCK,
            Self::Bc2Unorm => Format::BC2_UNORM_BLOCK,
            Self::Bc2Srgb => Format::BC2_SRGB_BLOCK,
            Self::Bc3Unorm => Format::BC3_UNORM_BLOCK,
            Self::Bc3Srgb => Format::BC3_SRGB_BLOCK,
            Self::Bc4Unorm => Format::BC4_UNORM_BLOCK,
            Self::Bc5Unorm => Format::BC5_UNORM_BLOCK,
            Self::Bc6hUfloat => Format::BC6H_UFLOAT_BLOCK,
            Self::Bc6hSfloat => Format::BC6H_SFLOAT_BLOCK,
            Self::Bc7Unorm => Format::BC7_UNORM_BLOCK,
            Self::Bc7Srgb => Format::BC7_SRGB_BLOCK,
            Self::Etc2RgbUnorm => Format::ETC2_R8G8B8_UNORM_BLOCK,
            Self::Etc2RgbSrgb => Format::ETC2_R8G8B8_SRGB_BLOCK,
            Self::Etc2RgbA1Unorm => Format::ETC2_R8G8B8A1_UNORM_BLOCK,
            Self::Etc2RgbA1Srgb => Format::ETC2_R8G8B8A1_SRGB_BLOCK,
            Self::Etc2RgbA8Unorm => Format::ETC2_R8G8B8A8_UNORM_BLOCK,
            Self::Etc2RgbA8Srgb => Format::ETC2_R8G8B8A8_SRGB_BLOCK,
            Self::EacR11Unorm => Format::EAC_R11_UNORM_BLOCK,
            Self::EacR11G11Unorm => Format::EAC_R11G11_UNORM_BLOCK,
            Self::Astc4x4Unorm => Format::ASTC_4x4_UNORM_BLOCK,
            Self::Astc4x4Srgb => Format::ASTC_4x4_SRGB_BLOCK,
            Self::Astc5x4Unorm => Format::ASTC_5x4_UNORM_BLOCK,
            Self::Astc5x4Srgb => Format::ASTC_5x4_SRGB_BLOCK,
            Self::Astc5x5Unorm => Format::ASTC_5x5_UNORM_BLOCK,
            Self::Astc5x5Srgb => Format::ASTC_5x5_SRGB_BLOCK,
            Self::Astc6x5Unorm => Format::ASTC_6x5_UNORM_BLOCK,
            Self::Astc6x5Srgb => Format::ASTC_6x5_SRGB_BLOCK,
            Self::Astc6x6Unorm => Format::ASTC_6x6_UNORM_BLOCK,
            Self::Astc6x6Srgb => Format::ASTC_6x6_SRGB_BLOCK,
            Self::Astc8x5Unorm => Format::ASTC_8x5_UNORM_BLOCK,
            Self::Astc8x5Srgb => Format::ASTC_8x5_SRGB_BLOCK,
            Self::Astc8x6Unorm => Format::ASTC_8x6_UNORM_BLOCK,
            Self::Astc8x6Srgb => Format::ASTC_8x6_SRGB_BLOCK,
            Self::Astc8x8Unorm => Format::ASTC_8x8_UNORM_BLOCK,
            Self::Astc8x8Srgb => Format::ASTC_8x8_SRGB_BLOCK,
            Self::Astc10x5Unorm => Format::ASTC_10x5_UNORM_BLOCK,
            Self::Astc10x5Srgb => Format::ASTC_10x5_SRGB_BLOCK,
            Self::Astc10x6Unorm => Format::ASTC_10x6_UNORM_BLOCK,
            Self::Astc10x6Srgb => Format::ASTC_10x6_SRGB_BLOCK,
            Self::Astc10x8Unorm => Format::ASTC_10x8_UNORM_BLOCK,
            Self::Astc10x8Srgb => Format::ASTC_10x8_SRGB_BLOCK,
            Self::Astc10x10Unorm => Format::ASTC_10x10_UNORM_BLOCK,
            Self::Astc10x10Srgb => Format::ASTC_10x10_SRGB_BLOCK,
            Self::Astc12x10Unorm => Format::ASTC_12x10_UNORM_BLOCK,
            Self::Astc12x10Srgb => Format::ASTC_12x10_SRGB_BLOCK,
            Self::Astc12x12Unorm => Format::ASTC_12x12_UNORM_BLOCK,
            Self::Astc12x12Srgb => Format::ASTC_12x12_SRGB_BLOCK,
            Self::AstcHdr(..) => unreachable!("ASTC SFLOAT 已在函数入口返回"),
        };
        format.value()
    }

    /// 展示名（包含 sRGB 标记）。
    pub fn label(self) -> &'static str {
        if let Some(index) = self.astc_hdr_index() {
            return ASTC_HDR_LABELS[index];
        }
        match self {
            Self::R8Unorm => "R8",
            Self::R8Srgb => "R8 sRGB",
            Self::R8G8Unorm => "RG8",
            Self::R8G8Srgb => "RG8 sRGB",
            Self::R8G8B8Unorm => "RGB8",
            Self::R8G8B8Srgb => "RGB8 sRGB",
            Self::B8G8R8Unorm => "BGR8",
            Self::B8G8R8Srgb => "BGR8 sRGB",
            Self::R8G8B8A8Unorm => "RGBA8",
            Self::R8G8B8A8Srgb => "RGBA8 sRGB",
            Self::B8G8R8A8Unorm => "BGRA8",
            Self::B8G8R8A8Srgb => "BGRA8 sRGB",
            Self::Bc1RgbUnorm => "BC1 RGB",
            Self::Bc1RgbSrgb => "BC1 RGB sRGB",
            Self::Bc1RgbaUnorm => "BC1 RGBA",
            Self::Bc1RgbaSrgb => "BC1 RGBA sRGB",
            Self::Bc2Unorm => "BC2",
            Self::Bc2Srgb => "BC2 sRGB",
            Self::Bc3Unorm => "BC3",
            Self::Bc3Srgb => "BC3 sRGB",
            Self::Bc4Unorm => "BC4",
            Self::Bc5Unorm => "BC5",
            Self::Bc6hUfloat => "BC6H UF16",
            Self::Bc6hSfloat => "BC6H SF16",
            Self::Bc7Unorm => "BC7",
            Self::Bc7Srgb => "BC7 sRGB",
            Self::Etc2RgbUnorm => "ETC2 RGB",
            Self::Etc2RgbSrgb => "ETC2 RGB sRGB",
            Self::Etc2RgbA1Unorm => "ETC2 RGB+A1",
            Self::Etc2RgbA1Srgb => "ETC2 RGB+A1 sRGB",
            Self::Etc2RgbA8Unorm => "ETC2 RGBA8",
            Self::Etc2RgbA8Srgb => "ETC2 RGBA8 sRGB",
            Self::EacR11Unorm => "EAC R11",
            Self::EacR11G11Unorm => "EAC R11G11",
            Self::Astc4x4Unorm => "ASTC 4×4",
            Self::Astc4x4Srgb => "ASTC 4×4 sRGB",
            Self::Astc5x4Unorm => "ASTC 5×4",
            Self::Astc5x4Srgb => "ASTC 5×4 sRGB",
            Self::Astc5x5Unorm => "ASTC 5×5",
            Self::Astc5x5Srgb => "ASTC 5×5 sRGB",
            Self::Astc6x5Unorm => "ASTC 6×5",
            Self::Astc6x5Srgb => "ASTC 6×5 sRGB",
            Self::Astc6x6Unorm => "ASTC 6×6",
            Self::Astc6x6Srgb => "ASTC 6×6 sRGB",
            Self::Astc8x5Unorm => "ASTC 8×5",
            Self::Astc8x5Srgb => "ASTC 8×5 sRGB",
            Self::Astc8x6Unorm => "ASTC 8×6",
            Self::Astc8x6Srgb => "ASTC 8×6 sRGB",
            Self::Astc8x8Unorm => "ASTC 8×8",
            Self::Astc8x8Srgb => "ASTC 8×8 sRGB",
            Self::Astc10x5Unorm => "ASTC 10×5",
            Self::Astc10x5Srgb => "ASTC 10×5 sRGB",
            Self::Astc10x6Unorm => "ASTC 10×6",
            Self::Astc10x6Srgb => "ASTC 10×6 sRGB",
            Self::Astc10x8Unorm => "ASTC 10×8",
            Self::Astc10x8Srgb => "ASTC 10×8 sRGB",
            Self::Astc10x10Unorm => "ASTC 10×10",
            Self::Astc10x10Srgb => "ASTC 10×10 sRGB",
            Self::Astc12x10Unorm => "ASTC 12×10",
            Self::Astc12x10Srgb => "ASTC 12×10 sRGB",
            Self::Astc12x12Unorm => "ASTC 12×12",
            Self::Astc12x12Srgb => "ASTC 12×12 sRGB",
            Self::AstcHdr(..) => unreachable!("ASTC SFLOAT 已在函数入口返回"),
        }
    }

    /// 块宽（像素）。
    pub fn block_width(self) -> u32 {
        match self {
            Self::R8Unorm
            | Self::R8Srgb
            | Self::R8G8Unorm
            | Self::R8G8Srgb
            | Self::R8G8B8Unorm
            | Self::R8G8B8Srgb
            | Self::B8G8R8Unorm
            | Self::B8G8R8Srgb
            | Self::R8G8B8A8Unorm
            | Self::R8G8B8A8Srgb
            | Self::B8G8R8A8Unorm
            | Self::B8G8R8A8Srgb => 1,
            Self::Astc4x4Unorm | Self::Astc4x4Srgb => 4,
            Self::Astc5x4Unorm | Self::Astc5x4Srgb => 5,
            Self::Astc5x5Unorm | Self::Astc5x5Srgb => 5,
            Self::Astc6x5Unorm | Self::Astc6x5Srgb => 6,
            Self::Astc6x6Unorm | Self::Astc6x6Srgb => 6,
            Self::Astc8x5Unorm | Self::Astc8x5Srgb => 8,
            Self::Astc8x6Unorm | Self::Astc8x6Srgb => 8,
            Self::Astc8x8Unorm | Self::Astc8x8Srgb => 8,
            Self::Astc10x5Unorm | Self::Astc10x5Srgb => 10,
            Self::Astc10x6Unorm | Self::Astc10x6Srgb => 10,
            Self::Astc10x8Unorm | Self::Astc10x8Srgb => 10,
            Self::Astc10x10Unorm | Self::Astc10x10Srgb => 10,
            Self::Astc12x10Unorm | Self::Astc12x10Srgb => 12,
            Self::Astc12x12Unorm | Self::Astc12x12Srgb => 12,
            Self::AstcHdr(bw, _) => bw as u32,
            _ => 4,
        }
    }

    /// 块高（像素）。
    pub fn block_height(self) -> u32 {
        match self {
            Self::Astc4x4Unorm | Self::Astc4x4Srgb => 4,
            Self::Astc5x4Unorm | Self::Astc5x4Srgb => 4,
            Self::Astc5x5Unorm | Self::Astc5x5Srgb => 5,
            Self::Astc6x5Unorm | Self::Astc6x5Srgb => 5,
            Self::Astc6x6Unorm | Self::Astc6x6Srgb => 6,
            Self::Astc8x5Unorm | Self::Astc8x5Srgb => 5,
            Self::Astc8x6Unorm | Self::Astc8x6Srgb => 6,
            Self::Astc8x8Unorm | Self::Astc8x8Srgb => 8,
            Self::Astc10x5Unorm | Self::Astc10x5Srgb => 5,
            Self::Astc10x6Unorm | Self::Astc10x6Srgb => 6,
            Self::Astc10x8Unorm | Self::Astc10x8Srgb => 8,
            Self::Astc10x10Unorm | Self::Astc10x10Srgb => 10,
            Self::Astc12x10Unorm | Self::Astc12x10Srgb => 10,
            Self::Astc12x12Unorm | Self::Astc12x12Srgb => 12,
            Self::AstcHdr(_, bh) => bh as u32,
            _ => self.block_width(),
        }
    }

    /// 单块字节数。
    pub fn block_bytes(self) -> usize {
        match self {
            Self::R8Unorm | Self::R8Srgb => 1,
            Self::R8G8Unorm | Self::R8G8Srgb => 2,
            Self::R8G8B8Unorm | Self::R8G8B8Srgb | Self::B8G8R8Unorm | Self::B8G8R8Srgb => 3,
            Self::R8G8B8A8Unorm | Self::R8G8B8A8Srgb | Self::B8G8R8A8Unorm | Self::B8G8R8A8Srgb => {
                4
            }
            Self::Bc1RgbUnorm
            | Self::Bc1RgbSrgb
            | Self::Bc1RgbaUnorm
            | Self::Bc1RgbaSrgb
            | Self::Bc4Unorm
            | Self::Etc2RgbUnorm
            | Self::Etc2RgbSrgb
            | Self::Etc2RgbA1Unorm
            | Self::Etc2RgbA1Srgb
            | Self::EacR11Unorm => 8,
            Self::Bc2Unorm
            | Self::Bc2Srgb
            | Self::Bc3Unorm
            | Self::Bc3Srgb
            | Self::Bc5Unorm
            | Self::Bc6hUfloat
            | Self::Bc6hSfloat
            | Self::Bc7Unorm
            | Self::Bc7Srgb
            | Self::Etc2RgbA8Unorm
            | Self::Etc2RgbA8Srgb
            | Self::EacR11G11Unorm
            | Self::Astc4x4Unorm
            | Self::Astc4x4Srgb
            | Self::Astc5x4Unorm
            | Self::Astc5x4Srgb
            | Self::Astc5x5Unorm
            | Self::Astc5x5Srgb
            | Self::Astc6x5Unorm
            | Self::Astc6x5Srgb
            | Self::Astc6x6Unorm
            | Self::Astc6x6Srgb
            | Self::Astc8x5Unorm
            | Self::Astc8x5Srgb
            | Self::Astc8x6Unorm
            | Self::Astc8x6Srgb
            | Self::Astc8x8Unorm
            | Self::Astc8x8Srgb
            | Self::Astc10x5Unorm
            | Self::Astc10x5Srgb
            | Self::Astc10x6Unorm
            | Self::Astc10x6Srgb
            | Self::Astc10x8Unorm
            | Self::Astc10x8Srgb
            | Self::Astc10x10Unorm
            | Self::Astc10x10Srgb
            | Self::Astc12x10Unorm
            | Self::Astc12x10Srgb
            | Self::Astc12x12Unorm
            | Self::Astc12x12Srgb
            | Self::AstcHdr(..) => 16,
        }
    }

    /// 是否使用 sRGB 传递函数。
    pub fn is_srgb(self) -> bool {
        matches!(
            self,
            Self::R8Srgb
                | Self::R8G8Srgb
                | Self::R8G8B8Srgb
                | Self::B8G8R8Srgb
                | Self::R8G8B8A8Srgb
                | Self::B8G8R8A8Srgb
                | Self::Bc1RgbSrgb
                | Self::Bc1RgbaSrgb
                | Self::Bc2Srgb
                | Self::Bc3Srgb
                | Self::Bc7Srgb
                | Self::Etc2RgbSrgb
                | Self::Etc2RgbA1Srgb
                | Self::Etc2RgbA8Srgb
                | Self::Astc4x4Srgb
                | Self::Astc5x4Srgb
                | Self::Astc5x5Srgb
                | Self::Astc6x5Srgb
                | Self::Astc6x6Srgb
                | Self::Astc8x5Srgb
                | Self::Astc8x6Srgb
                | Self::Astc8x8Srgb
                | Self::Astc10x5Srgb
                | Self::Astc10x6Srgb
                | Self::Astc10x8Srgb
                | Self::Astc10x10Srgb
                | Self::Astc12x10Srgb
                | Self::Astc12x12Srgb
        )
    }

    /// 是否为 ASTC 2D 块压缩格式（14 种块尺寸 × UNORM/sRGB）。
    pub fn is_astc(self) -> bool {
        matches!(
            self,
            Self::Astc4x4Unorm
                | Self::Astc4x4Srgb
                | Self::Astc5x4Unorm
                | Self::Astc5x4Srgb
                | Self::Astc5x5Unorm
                | Self::Astc5x5Srgb
                | Self::Astc6x5Unorm
                | Self::Astc6x5Srgb
                | Self::Astc6x6Unorm
                | Self::Astc6x6Srgb
                | Self::Astc8x5Unorm
                | Self::Astc8x5Srgb
                | Self::Astc8x6Unorm
                | Self::Astc8x6Srgb
                | Self::Astc8x8Unorm
                | Self::Astc8x8Srgb
                | Self::Astc10x5Unorm
                | Self::Astc10x5Srgb
                | Self::Astc10x6Unorm
                | Self::Astc10x6Srgb
                | Self::Astc10x8Unorm
                | Self::Astc10x8Srgb
                | Self::Astc10x10Unorm
                | Self::Astc10x10Srgb
                | Self::Astc12x10Unorm
                | Self::Astc12x10Srgb
                | Self::Astc12x12Unorm
                | Self::Astc12x12Srgb
                | Self::AstcHdr(..)
        )
    }

    /// 期望的 DFD 颜色模型（用于交叉校验头与 DFD）。
    fn dfd_color_model(self) -> Option<ColorModel> {
        if self.is_astc() {
            return Some(ColorModel::ASTC);
        }
        if matches!(
            self,
            Self::Etc2RgbUnorm
                | Self::Etc2RgbSrgb
                | Self::Etc2RgbA1Unorm
                | Self::Etc2RgbA1Srgb
                | Self::Etc2RgbA8Unorm
                | Self::Etc2RgbA8Srgb
                | Self::EacR11Unorm
                | Self::EacR11G11Unorm
        ) {
            Some(ColorModel::ETC2)
        } else {
            Some(ColorModel::RGBSDA)
        }
    }
}

/// 解码后的 RGBA8 图像（行优先，未预乘）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ktx2Image {
    /// 像素宽度。
    pub width: u32,
    /// 像素高度。
    pub height: u32,
    /// 长度为 `width * height * 4` 的 RGBA8 缓冲。
    pub rgba: Vec<u8>,
}

/// KTX2 容器摘要（确定性、可直接显示于 HUD / CLI）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ktx2Info {
    /// 支持的格式；不支持时为 `None`。
    pub format: Option<Ktx2Format>,
    /// 原始 vkFormat 数值。
    pub vk_format: u32,
    /// 0 级宽。
    pub width: u32,
    /// 0 级高。
    pub height: u32,
    /// mip 级数（至少 1）。
    pub levels: u32,
    /// 数组层数。
    pub layers: u32,
    /// 面数（1 或 6）。
    pub faces: u32,
    /// 超压缩方案。
    pub supercompression: Ktx2Supercompression,
    /// 首块 DFD 的颜色模型名。
    pub color_model: Option<String>,
    /// 键值元数据（按 key 升序）。
    pub key_values: BTreeMap<String, Vec<u8>>,
    /// 文件字节数。
    pub bytes: usize,
}

impl Ktx2Info {
    /// 生成多行中文摘要。
    pub fn lines(&self) -> Vec<String> {
        let format = self
            .format
            .map(|f| f.label().to_owned())
            .unwrap_or_else(|| format!("vkFormat {}", self.vk_format));
        let mut lines = vec![
            format!(
                "KTX2 纹理 · {format} · {}×{} · {} mip · {} 层 · {} 面 · {} B",
                self.width, self.height, self.levels, self.layers, self.faces, self.bytes
            ),
            format!(
                "超压缩 {} · DFD {} · KVD {} 项",
                self.supercompression.label(),
                self.color_model.as_deref().unwrap_or("未知"),
                self.key_values.len()
            ),
        ];
        for (key, value) in &self.key_values {
            let text = String::from_utf8_lossy(value);
            let preview: String = text.chars().take(64).collect();
            lines.push(format!("  {key} = {preview}"));
        }
        lines
    }
}

/// KTX2 确定性容器写入器：把已编码的各 mip 级字节组装为标准 KTX2 文件。
///
/// 写出内容与输入顺序一一对应，不引入系统时钟或随机数；所有头部、DFD、KVD 与
/// mip 数据段均按 KTX2 规范 4 字节对齐，可直接由 [`Ktx2Reader`] 读回。
#[derive(Clone, Debug)]
pub struct Ktx2Writer {
    format: Ktx2Format,
    width: u32,
    height: u32,
    layers: u32,
    faces: u32,
    supercompression: Ktx2Supercompression,
    kvd: BTreeMap<String, Vec<u8>>,
    levels: Vec<Vec<u8>>,
    dfd_color_model: Option<u8>,
}

impl Ktx2Writer {
    /// 创建指定格式与 0 级尺寸的写入器（默认单层、单面、无超压缩、单 mip）。
    pub fn new(format: Ktx2Format, width: u32, height: u32) -> Self {
        Self {
            format,
            width,
            height,
            layers: 1,
            faces: 1,
            supercompression: Ktx2Supercompression::None,
            kvd: BTreeMap::new(),
            levels: Vec::new(),
            dfd_color_model: None,
        }
    }

    /// 设置数组层数（至少 1）。
    pub fn layers(mut self, layers: u32) -> Self {
        self.layers = layers;
        self
    }

    /// 设置面数（1 或 6）。
    pub fn faces(mut self, faces: u32) -> Self {
        self.faces = faces;
        self
    }

    /// 设置超压缩方案（写入器不自动压缩，需由调用方压缩各级数据）。
    pub fn supercompression(mut self, scheme: Ktx2Supercompression) -> Self {
        self.supercompression = scheme;
        self
    }

    /// 增加一项键值元数据（按 key 升序写出，保证确定性）。
    pub fn add_kv(mut self, key: impl Into<String>, value: impl Into<Vec<u8>>) -> Self {
        self.kvd.insert(key.into(), value.into());
        self
    }

    /// 设置各 mip 级字节（从 0 级到最小级，长度须与格式和尺寸匹配）。
    pub fn levels(mut self, levels: Vec<Vec<u8>>) -> Self {
        self.levels = levels;
        self
    }

    /// 覆盖 DFD 颜色模型编号（仅用于校验边界测试，常规使用由格式自动推导）。
    #[cfg(test)]
    pub(crate) fn dfd_color_model(mut self, model: u8) -> Self {
        self.dfd_color_model = Some(model);
        self
    }

    /// 生成规范对齐的 KTX2 字节，并校验每级长度与总大小上限。
    pub fn finish(self) -> Result<Vec<u8>, Ktx2Error> {
        let options = Ktx2Options::default();
        if self.width == 0
            || self.height == 0
            || self.width > options.max_dimension
            || self.height > options.max_dimension
        {
            return Err(Ktx2Error::LimitExceeded(format!(
                "纹理尺寸 {}×{} 超出范围 1..={}",
                self.width, self.height, options.max_dimension
            )));
        }
        if self.layers == 0 {
            return Err(Ktx2Error::Malformed("layerCount 至少为 1".into()));
        }
        if self.faces != 1 && self.faces != 6 {
            return Err(Ktx2Error::Malformed(format!(
                "faceCount 必须为 1 或 6，实际 {}",
                self.faces
            )));
        }
        if self.levels.is_empty() || self.levels.len() > 32 {
            return Err(Ktx2Error::LimitExceeded(format!(
                "mip 级数 {} 超出范围 1..=32",
                self.levels.len()
            )));
        }

        let level_count = self.levels.len() as u32;
        let compressed = self.supercompression != Ktx2Supercompression::None;
        let level_index_end = 80 + level_count as usize * 24;

        // DFD：4 字节总长 + 8 字节 DfdHeader + 16 字节基础头 + 4×16 字节 sample。
        let dfd_color_model = self.dfd_color_model.unwrap_or_else(|| {
            if matches!(self.format, Ktx2Format::AstcHdr(_, _)) || self.format.is_astc() {
                162
            } else if self.format.dfd_color_model() == Some(ColorModel::ETC2) {
                161
            } else {
                1
            }
        });
        let mut dfd = Vec::new();
        let block_size = 8 + 16 + 4 * 16;
        dfd.extend_from_slice(&(4u32 + block_size).to_le_bytes());
        dfd.extend_from_slice(&0u32.to_le_bytes()); // vendorId | descriptorType
        dfd.extend_from_slice(&2u16.to_le_bytes()); // versionNumber
        dfd.extend_from_slice(&(block_size as u16).to_le_bytes());
        dfd.push(dfd_color_model);
        dfd.push(1); // BT709
        dfd.push(if self.format.is_srgb() { 2 } else { 1 });
        dfd.push(0); // flags
        dfd.push(self.format.block_width() as u8 - 1);
        dfd.push(self.format.block_height() as u8 - 1);
        dfd.push(0);
        dfd.push(0);
        dfd.extend_from_slice(&[self.format.block_bytes() as u8, 0, 0, 0, 0, 0, 0, 0]);
        for i in 0..4u16 {
            dfd.extend_from_slice(&(i * 8).to_le_bytes()); // bitOffset
            dfd.push(7); // bitLength - 1
            dfd.push(i as u8); // channelType R/G/B/A
            dfd.extend_from_slice(&[0, 0, 0, 0]); // samplePositions
            dfd.extend_from_slice(&0u32.to_le_bytes()); // lower
            dfd.extend_from_slice(&255u32.to_le_bytes()); // upper
        }
        let dfd_offset = level_index_end as u32;
        let dfd_length = dfd.len() as u32;

        // KVD：每项 4 字节长度 + key\0 + value + 4 字节对齐。
        let mut kvd = Vec::new();
        for (key, value) in &self.kvd {
            if key.is_empty() || key.contains('\0') {
                return Err(Ktx2Error::Malformed(format!("非法 KVD 键名：{key:?}")));
            }
            let mut item = Vec::new();
            item.extend_from_slice(key.as_bytes());
            item.push(0);
            item.extend_from_slice(value);
            kvd.extend_from_slice(&(item.len() as u32).to_le_bytes());
            kvd.extend_from_slice(&item);
            while kvd.len() % 4 != 0 {
                kvd.push(0);
            }
        }
        let kvd_offset = dfd_offset + dfd_length;
        let kvd_length = kvd.len() as u32;

        let mut out = Vec::new();
        out.extend_from_slice(&KTX2_MAGIC);
        out.extend_from_slice(&self.format.vk_format().to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes()); // typeSize
        out.extend_from_slice(&self.width.to_le_bytes());
        out.extend_from_slice(&self.height.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // pixelDepth
        out.extend_from_slice(&self.layers.to_le_bytes());
        out.extend_from_slice(&self.faces.to_le_bytes());
        out.extend_from_slice(&level_count.to_le_bytes());
        out.extend_from_slice(
            &match self.supercompression {
                Ktx2Supercompression::None => 0u32,
                Ktx2Supercompression::Zstandard => 2,
                Ktx2Supercompression::Zlib => 3,
            }
            .to_le_bytes(),
        );
        out.extend_from_slice(&dfd_offset.to_le_bytes());
        out.extend_from_slice(&dfd_length.to_le_bytes());
        out.extend_from_slice(&kvd_offset.to_le_bytes());
        out.extend_from_slice(&kvd_length.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes()); // sgdByteOffset
        out.extend_from_slice(&0u64.to_le_bytes()); // sgdByteLength
        debug_assert_eq!(out.len(), 80);

        let mut data_offset = (kvd_offset + kvd_length) as u64;
        let first_data_offset = data_offset;
        for level in 0..level_count {
            let (w, h) = (
                mip_dimension(self.width, level),
                mip_dimension(self.height, level),
            );
            let expected = blocks(w, self.format.block_width())
                * blocks(h, self.format.block_height())
                * self.format.block_bytes()
                * self.layers as usize
                * self.faces as usize;
            let payload = &self.levels[level as usize];
            if !compressed && payload.len() != expected {
                return Err(Ktx2Error::Malformed(format!(
                    "mip {level} 数据长度 {} 与期望 {expected} 不符",
                    payload.len()
                )));
            }
            if payload.len() > options.max_uncompressed {
                return Err(Ktx2Error::LimitExceeded(format!(
                    "mip {level} 数据 {} B 超过上限",
                    payload.len()
                )));
            }
            let uncompressed = if compressed { expected as u64 } else { 0 };
            out.extend_from_slice(&data_offset.to_le_bytes());
            out.extend_from_slice(&(payload.len() as u64).to_le_bytes());
            out.extend_from_slice(&uncompressed.to_le_bytes());
            data_offset += payload.len() as u64;
            if !data_offset.is_multiple_of(4) {
                data_offset += 4 - data_offset % 4;
            }
        }
        debug_assert_eq!(out.len(), level_index_end);
        out.extend_from_slice(&dfd);
        out.extend_from_slice(&kvd);
        let mut write_offset = first_data_offset;
        for payload in &self.levels {
            while out.len() % 4 != 0 {
                out.push(0);
            }
            debug_assert_eq!(out.len() as u64, write_offset);
            out.extend_from_slice(payload);
            write_offset += payload.len() as u64;
            if !write_offset.is_multiple_of(4) {
                write_offset += 4 - write_offset % 4;
            }
        }
        Ok(out)
    }

    /// 生成并写出 KTX2 文件，返回文件字节数。
    pub fn write_to(self, path: &Path) -> Result<usize, Ktx2Error> {
        let bytes = self.finish()?;
        fs::write(path, &bytes).map_err(|err| Ktx2Error::Io(err.to_string()))?;
        Ok(bytes.len())
    }
}

/// KTX2 纹理读取器：解析容器、按需解压与解码指定 mip/layer/face。
pub struct Ktx2Reader {
    reader: ktx2::Reader<Vec<u8>>,
    header: Header,
    format: Ktx2Format,
    options: Ktx2Options,
    info: Ktx2Info,
}

impl Ktx2Reader {
    /// 从内存字节解析 KTX2 纹理（使用默认上限）。
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, Ktx2Error> {
        Self::with_options(bytes, Ktx2Options::default())
    }

    /// 从磁盘读取并解析 KTX2 纹理。
    pub fn open(path: &Path) -> Result<Self, Ktx2Error> {
        let bytes = fs::read(path).map_err(|err| Ktx2Error::Io(err.to_string()))?;
        Self::from_bytes(bytes)
    }

    /// 按上限配置解析 KTX2 纹理。
    pub fn with_options(bytes: Vec<u8>, options: Ktx2Options) -> Result<Self, Ktx2Error> {
        if bytes.len() < 12 || !bytes.starts_with(&KTX2_MAGIC) {
            return Err(Ktx2Error::InvalidMagic);
        }
        let reader = ktx2::Reader::new(bytes).map_err(|err| match err {
            ktx2::ParseError::BadMagic => Ktx2Error::InvalidMagic,
            other => Ktx2Error::Malformed(format!("{other:?}")),
        })?;
        let header = reader.header();
        if header.pixel_width > options.max_dimension || header.pixel_height > options.max_dimension
        {
            return Err(Ktx2Error::LimitExceeded(format!(
                "纹理 {}×{} 超过上限 {}",
                header.pixel_width, header.pixel_height, options.max_dimension
            )));
        }
        if header.pixel_depth != 0 && header.pixel_depth != 1 {
            return Err(Ktx2Error::UnsupportedFormat("暂不支持 3D 纹理".into()));
        }
        if header.face_count != 1 && header.face_count != 6 {
            return Err(Ktx2Error::Malformed(format!(
                "faceCount 必须为 1 或 6，实际 {}",
                header.face_count
            )));
        }
        if header.level_count > 32 {
            return Err(Ktx2Error::LimitExceeded(format!(
                "mip 级数 {} 超过上限 32",
                header.level_count
            )));
        }
        if header.type_size != 1 {
            return Err(Ktx2Error::Malformed(format!(
                "typeSize 必须为 1，实际 {}",
                header.type_size
            )));
        }

        let vk_format = header.format.map(|f| f.value()).unwrap_or(0);
        let format = Ktx2Format::from_vk_format(vk_format).ok_or_else(|| {
            Ktx2Error::UnsupportedFormat(format!("vkFormat {vk_format} 暂不支持 CPU 解码"))
        })?;
        let supercompression = match header.supercompression_scheme {
            None => Ktx2Supercompression::None,
            Some(SupercompressionScheme::Zstandard) => Ktx2Supercompression::Zstandard,
            Some(SupercompressionScheme::ZLIB) => Ktx2Supercompression::Zlib,
            Some(SupercompressionScheme::BasisLZ) => {
                return Err(Ktx2Error::UnsupportedSupercompression(
                    "BasisLZ 需要外部转码器（basis-universal）".into(),
                ));
            }
            Some(other) => {
                return Err(Ktx2Error::UnsupportedSupercompression(format!("{other:?}")));
            }
        };

        // 校验 DFD 与头声明的块尺寸 / 颜色模型是否一致。
        let mut color_model = None;
        for (index, block) in reader.dfd_blocks().enumerate() {
            let basic = DfdBlockBasic::parse(block.data)
                .map_err(|err| Ktx2Error::Malformed(format!("DFD 块 {index} 解析失败：{err:?}")))?;
            if index == 0 {
                color_model = basic.header.color_model.map(|m| format!("{m:?}"));
                if let Some(expected) = format.dfd_color_model() {
                    if basic.header.color_model != Some(expected) {
                        return Err(Ktx2Error::Malformed(format!(
                            "DFD 颜色模型 {:?} 与 vkFormat {vk_format} 不符",
                            basic.header.color_model
                        )));
                    }
                }
                if basic.header.texel_block_dimensions[0].get() != format.block_width() as u8
                    || basic.header.texel_block_dimensions[1].get() != format.block_height() as u8
                {
                    return Err(Ktx2Error::Malformed(format!(
                        "DFD 块尺寸 {}×{} 与 vkFormat {vk_format} 不符",
                        basic.header.texel_block_dimensions[0].get(),
                        basic.header.texel_block_dimensions[1].get()
                    )));
                }
            }
        }

        // 校验 index 与 level 数据 4 字节对齐、各级长度不越界。
        let index = header.index;
        if index.dfd_byte_offset % 4 != 0 || index.dfd_byte_length % 4 != 0 {
            return Err(Ktx2Error::Malformed("DFD 段未 4 字节对齐".into()));
        }
        if index.kvd_byte_offset % 4 != 0 || index.kvd_byte_length % 4 != 0 {
            return Err(Ktx2Error::Malformed("KVD 段未 4 字节对齐".into()));
        }
        let level_count = header.level_count.max(1);
        let mut key_values = BTreeMap::new();
        for (key, value) in reader.key_value_data() {
            key_values.insert(key.to_owned(), value.to_vec());
        }
        let info = Ktx2Info {
            format: Some(format),
            vk_format,
            width: header.pixel_width,
            height: header.pixel_height,
            levels: level_count,
            layers: header.layer_count.max(1),
            faces: header.face_count,
            supercompression,
            color_model,
            key_values,
            bytes: reader.data().len(),
        };
        let out = Self {
            reader,
            header,
            format,
            options,
            info,
        };
        for level in 0..level_count {
            let stored = out.level_raw_bytes(level)?;
            let expected = out.expected_level_bytes(level)?;
            if out.header.supercompression_scheme.is_none() {
                let declared = out
                    .reader
                    .levels()
                    .nth(level as usize)
                    .unwrap()
                    .uncompressed_byte_length;
                if declared != 0 {
                    return Err(Ktx2Error::Malformed(format!(
                        "mip {level} 无超压缩时 uncompressedByteLength 应为 0，实际 {declared}"
                    )));
                }
                if stored.len() != expected {
                    return Err(Ktx2Error::Malformed(format!(
                        "mip {level} 数据长度 {} 与期望 {expected} 不符",
                        stored.len()
                    )));
                }
            } else if stored.len() > options.max_uncompressed {
                return Err(Ktx2Error::LimitExceeded(format!(
                    "mip {level} 压缩数据 {} B 超过上限",
                    stored.len()
                )));
            }
        }
        Ok(out)
    }

    /// 容器摘要。
    pub fn info(&self) -> &Ktx2Info {
        &self.info
    }

    /// 摘要行（供 HUD / CLI 展示）。
    pub fn summary_lines(&self) -> Vec<String> {
        self.info.lines()
    }

    /// 支持的解码格式。
    pub fn format(&self) -> Ktx2Format {
        self.format
    }

    /// 0 级宽度。
    pub fn width(&self) -> u32 {
        self.header.pixel_width
    }

    /// 0 级高度。
    pub fn height(&self) -> u32 {
        self.header.pixel_height
    }

    /// mip 级数（至少 1）。
    pub fn level_count(&self) -> u32 {
        self.info.levels
    }

    /// 原始容器字节。
    pub fn as_bytes(&self) -> &[u8] {
        self.reader.data()
    }

    /// 指定 mip 级的像素尺寸。
    pub fn level_dimensions(&self, level: u32) -> Result<(u32, u32), Ktx2Error> {
        if level >= self.info.levels {
            return Err(Ktx2Error::Malformed(format!("mip 级 {level} 越界")));
        }
        Ok((
            mip_dimension(self.header.pixel_width, level),
            mip_dimension(self.header.pixel_height, level),
        ))
    }

    /// 解压指定 mip 级，返回该级全部 layer×face 的原始块数据。
    pub fn level_data(&self, level: u32) -> Result<Vec<u8>, Ktx2Error> {
        if level >= self.info.levels {
            return Err(Ktx2Error::Malformed(format!("mip 级 {level} 越界")));
        }
        let raw = self.level_raw_bytes(level)?;
        match self.info.supercompression {
            Ktx2Supercompression::None => Ok(raw),
            Ktx2Supercompression::Zlib => {
                let mut decoder = ZlibDecoder::new(raw.as_slice());
                let mut out = Vec::new();
                decoder
                    .read_to_end(&mut out)
                    .map_err(|err| Ktx2Error::Decompress(err.to_string()))?;
                self.check_uncompressed(level, out)
            }
            Ktx2Supercompression::Zstandard => {
                let out = zstd_decode(raw.as_slice()).map_err(Ktx2Error::Decompress)?;
                self.check_uncompressed(level, out)
            }
        }
    }

    /// 解码指定 mip / layer / face 为 RGBA8 图像。
    pub fn decode_rgba8(&self, level: u32, layer: u32, face: u32) -> Result<Ktx2Image, Ktx2Error> {
        let (width, height) = self.level_dimensions(level)?;
        if layer >= self.info.layers {
            return Err(Ktx2Error::Malformed(format!("数组层 {layer} 越界")));
        }
        if face >= self.info.faces {
            return Err(Ktx2Error::Malformed(format!("立方体面 {face} 越界")));
        }
        let data = self.level_data(level)?;
        let image_bytes = blocks(width, self.format.block_width())
            * blocks(height, self.format.block_height())
            * self.format.block_bytes();
        let start = (layer as usize * self.info.faces as usize + face as usize) * image_bytes;
        let end = start + image_bytes;
        let slice = data.get(start..end).ok_or_else(|| {
            Ktx2Error::Malformed(format!("mip {level} layer {layer} face {face} 数据不足"))
        })?;
        let rgba = decode_block_image(self.format, width, height, slice)?;
        Ok(Ktx2Image {
            width,
            height,
            rgba,
        })
    }

    /// 解码 0 级首张图像（预览用途）。
    pub fn rgba8_preview(&self) -> Result<Ktx2Image, Ktx2Error> {
        self.decode_rgba8(0, 0, 0)
    }

    /// 返回某 mip 级在文件中的原始字节切片。
    fn level_raw_bytes(&self, level: u32) -> Result<Vec<u8>, Ktx2Error> {
        let entry = self
            .reader
            .levels()
            .nth(level as usize)
            .ok_or_else(|| Ktx2Error::Malformed(format!("mip 索引 {level} 缺失")))?;
        let offset = entry.data.as_ptr() as usize - self.reader.data().as_ptr() as usize;
        if !offset.is_multiple_of(4) {
            return Err(Ktx2Error::Malformed(format!(
                "mip {level} 偏移未 4 字节对齐"
            )));
        }
        Ok(entry.data.to_vec())
    }

    /// 校验解压长度与声明长度 / 上限一致。
    fn check_uncompressed(&self, level: u32, bytes: Vec<u8>) -> Result<Vec<u8>, Ktx2Error> {
        let expected = self.expected_level_bytes(level)?;
        if bytes.len() != expected {
            return Err(Ktx2Error::Malformed(format!(
                "mip {level} 解压长度 {} 与声明 {expected} 不符",
                bytes.len()
            )));
        }
        if bytes.len() > self.options.max_uncompressed {
            return Err(Ktx2Error::LimitExceeded(format!(
                "mip {level} 解压长度 {expected} B 超过上限",
            )));
        }
        Ok(bytes)
    }

    /// 期望的 mip 级总字节数（全部 layer × face）。
    fn expected_level_bytes(&self, level: u32) -> Result<usize, Ktx2Error> {
        let (width, height) = self.level_dimensions(level)?;
        let image = blocks(width, self.format.block_width())
            * blocks(height, self.format.block_height())
            * self.format.block_bytes();
        let total = image
            .checked_mul(self.info.layers as usize)
            .and_then(|v| v.checked_mul(self.info.faces as usize))
            .ok_or_else(|| Ktx2Error::LimitExceeded("mip 级字节数溢出".into()))?;
        if total > self.options.max_uncompressed {
            return Err(Ktx2Error::LimitExceeded(format!(
                "mip {level} 期望长度 {total} B 超过上限",
            )));
        }
        Ok(total)
    }
}

/// mip 级尺寸（每级减半，最小 1）。
pub(super) fn mip_dimension(base: u32, level: u32) -> u32 {
    base.saturating_div(1u32 << level.min(31)).max(1)
}

/// 解码 Zstandard 超压缩字节（原生平台用 C 实现的 zstd）。
#[cfg(not(target_family = "wasm"))]
fn zstd_decode(raw: &[u8]) -> Result<Vec<u8>, String> {
    zstd::stream::decode_all(raw).map_err(|err| err.to_string())
}

/// 解码 Zstandard 超压缩字节（wasm 上走纯 Rust 的 ruzstd，避免 zstd-sys 的 C 构建）。
#[cfg(target_family = "wasm")]
fn zstd_decode(raw: &[u8]) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    let mut decoder =
        ruzstd::decoding::StreamingDecoder::new(raw).map_err(|err| err.to_string())?;
    let mut out = Vec::new();
    decoder
        .read_to_end(&mut out)
        .map_err(|err| err.to_string())?;
    Ok(out)
}

/// 按块大小向上取整的块数。
pub(super) fn blocks(dim: u32, block: u32) -> usize {
    (dim.div_ceil(block)) as usize
}

/// 将一级的一张图像解码为行优先 RGBA8。
fn decode_block_image(
    format: Ktx2Format,
    width: u32,
    height: u32,
    data: &[u8],
) -> Result<Vec<u8>, Ktx2Error> {
    let bw = format.block_width();
    let bh = format.block_height();
    let stride = blocks(width, bw) * format.block_bytes();
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    for by in 0..blocks(height, bh) {
        for bx in 0..blocks(width, bw) {
            let off = by * stride + bx * format.block_bytes();
            let block = data
                .get(off..off + format.block_bytes())
                .ok_or_else(|| Ktx2Error::Malformed(format!("块 ({bx},{by}) 数据越界")))?;
            let mut tile = vec![0u8; (bw * bh * 4).max(64) as usize];
            decode_block(format, block, &mut tile, bw, bh);
            for y in 0..bh as usize {
                for x in 0..bw as usize {
                    let px = bx * bw as usize + x;
                    let py = by * bh as usize + y;
                    if px >= width as usize || py >= height as usize {
                        continue;
                    }
                    let src = (y * bw as usize + x) * 4;
                    let dst = (py * width as usize + px) * 4;
                    rgba[dst..dst + 4].copy_from_slice(&tile[src..src + 4]);
                }
            }
        }
    }
    Ok(rgba)
}

/// 解码单个块到行优先 tile（ASTC 支持 4×4 至 12×12，其余按 4×4/1×1 处理）。
fn decode_block(format: Ktx2Format, block: &[u8], out: &mut [u8], bw: u32, bh: u32) {
    if format.is_astc() {
        super::astc::decode_astc_block(block, out, bw, bh, format.is_astc_hdr());
        return;
    }
    let out: &mut [u8; 64] = (&mut out[..64]).try_into().unwrap();
    match format {
        Ktx2Format::R8Unorm | Ktx2Format::R8Srgb => {
            out[0..4].copy_from_slice(&[block[0], 0, 0, 255]);
        }
        Ktx2Format::R8G8Unorm | Ktx2Format::R8G8Srgb => {
            out[0..4].copy_from_slice(&[block[0], block[1], 0, 255]);
        }
        Ktx2Format::R8G8B8Unorm | Ktx2Format::R8G8B8Srgb => {
            out[0..4].copy_from_slice(&[block[0], block[1], block[2], 255]);
        }
        Ktx2Format::B8G8R8Unorm | Ktx2Format::B8G8R8Srgb => {
            out[0..4].copy_from_slice(&[block[2], block[1], block[0], 255]);
        }
        Ktx2Format::R8G8B8A8Unorm | Ktx2Format::R8G8B8A8Srgb => {
            out[0..4].copy_from_slice(&block[0..4]);
        }
        Ktx2Format::B8G8R8A8Unorm | Ktx2Format::B8G8R8A8Srgb => {
            out[0..4].copy_from_slice(&[block[2], block[1], block[0], block[3]]);
        }
        Ktx2Format::Bc1RgbUnorm
        | Ktx2Format::Bc1RgbSrgb
        | Ktx2Format::Bc1RgbaUnorm
        | Ktx2Format::Bc1RgbaSrgb => decode_bc1(
            block,
            out,
            !matches!(format, Ktx2Format::Bc1RgbUnorm | Ktx2Format::Bc1RgbSrgb),
        ),
        Ktx2Format::Bc6hUfloat => super::bc6h::decode_bc6h_block(block, out, false),
        Ktx2Format::Bc6hSfloat => super::bc6h::decode_bc6h_block(block, out, true),
        Ktx2Format::Bc7Unorm | Ktx2Format::Bc7Srgb => super::bc7::decode_bc7_block(block, out),
        Ktx2Format::Bc2Unorm | Ktx2Format::Bc2Srgb => decode_bc2(block, out),
        Ktx2Format::Bc3Unorm | Ktx2Format::Bc3Srgb => decode_bc3(block, out),
        Ktx2Format::Bc4Unorm => {
            let mut alpha = [0u8; 16];
            decode_bc4_alpha(block, &mut alpha, true);
            for i in 0..16 {
                out[i * 4..i * 4 + 4].copy_from_slice(&[alpha[i], 0, 0, 255]);
            }
        }
        Ktx2Format::Bc5Unorm => {
            let mut r = [0u8; 16];
            let mut g = [0u8; 16];
            decode_bc4_alpha(&block[0..8], &mut r, false);
            decode_bc4_alpha(&block[8..16], &mut g, false);
            for i in 0..16 {
                out[i * 4..i * 4 + 4].copy_from_slice(&[r[i], g[i], 0, 255]);
            }
        }
        Ktx2Format::Etc2RgbUnorm | Ktx2Format::Etc2RgbSrgb => decode_etc2_rgb(block, out, false),
        Ktx2Format::Etc2RgbA1Unorm | Ktx2Format::Etc2RgbA1Srgb => decode_etc2_rgb(block, out, true),
        Ktx2Format::Etc2RgbA8Unorm | Ktx2Format::Etc2RgbA8Srgb => decode_etc2_rgba8(block, out),
        Ktx2Format::EacR11Unorm => {
            let mut a = [0u8; 16];
            decode_eac(block, &mut a);
            for i in 0..16 {
                out[i * 4..i * 4 + 4].copy_from_slice(&[a[i], 0, 0, 255]);
            }
        }
        Ktx2Format::EacR11G11Unorm => {
            let mut r = [0u8; 16];
            let mut g = [0u8; 16];
            decode_eac(&block[0..8], &mut r);
            decode_eac(&block[8..16], &mut g);
            for i in 0..16 {
                out[i * 4..i * 4 + 4].copy_from_slice(&[r[i], g[i], 0, 255]);
            }
        }
        Ktx2Format::Astc4x4Unorm
        | Ktx2Format::Astc4x4Srgb
        | Ktx2Format::Astc5x4Unorm
        | Ktx2Format::Astc5x4Srgb
        | Ktx2Format::Astc5x5Unorm
        | Ktx2Format::Astc5x5Srgb
        | Ktx2Format::Astc6x5Unorm
        | Ktx2Format::Astc6x5Srgb
        | Ktx2Format::Astc6x6Unorm
        | Ktx2Format::Astc6x6Srgb
        | Ktx2Format::Astc8x5Unorm
        | Ktx2Format::Astc8x5Srgb
        | Ktx2Format::Astc8x6Unorm
        | Ktx2Format::Astc8x6Srgb
        | Ktx2Format::Astc8x8Unorm
        | Ktx2Format::Astc8x8Srgb
        | Ktx2Format::Astc10x5Unorm
        | Ktx2Format::Astc10x5Srgb
        | Ktx2Format::Astc10x6Unorm
        | Ktx2Format::Astc10x6Srgb
        | Ktx2Format::Astc10x8Unorm
        | Ktx2Format::Astc10x8Srgb
        | Ktx2Format::Astc10x10Unorm
        | Ktx2Format::Astc10x10Srgb
        | Ktx2Format::Astc12x10Unorm
        | Ktx2Format::Astc12x10Srgb
        | Ktx2Format::Astc12x12Unorm
        | Ktx2Format::Astc12x12Srgb
        | Ktx2Format::AstcHdr(..) => unreachable!("ASTC 块已在函数入口解码"),
    }
}

/// RGB565 转 RGB888 的 5 位分量扩展。
pub(super) fn expand5(v: u32) -> u8 {
    ((v * 255 + 15) / 31) as u8
}

/// RGB565 转 RGB888 的 6 位分量扩展。
pub(super) fn expand6(v: u32) -> u8 {
    ((v * 255 + 31) / 63) as u8
}

/// 解包 BC1 颜色端点（16 位小端 RGB565）。
pub(super) fn rgb565(word: u16) -> [u8; 3] {
    [
        expand5(((word >> 11) & 0x1f) as u32),
        expand6(((word >> 5) & 0x3f) as u32),
        expand5((word & 0x1f) as u32),
    ]
}

/// 三份插值得到的中间色（2/3 与 1/3）。
pub(super) fn bc_interpolate(a: [u8; 3], b: [u8; 3], wa: u32, wb: u32) -> [u8; 3] {
    let sum = wa + wb;
    std::array::from_fn(|i| ((a[i] as u32 * wa + b[i] as u32 * wb + sum / 2) / sum) as u8)
}

/// 将 4 色调色板按 2bit 索引写入 4×4 行优先块。
fn bc_write_palette(palette: [[u8; 4]; 4], indices: u32, out: &mut [u8; 64]) {
    for i in 0..16 {
        let color = palette[((indices >> (2 * i)) & 3) as usize];
        out[i * 4..i * 4 + 4].copy_from_slice(&color);
    }
}

/// 解码 BC1 颜色块（8 字节）；`allow_transparent` 对应 BC1_RGBA 的 3 色 + 透明模式。
fn decode_bc1(block: &[u8], out: &mut [u8; 64], allow_transparent: bool) {
    let c0 = u16::from_le_bytes([block[0], block[1]]);
    let c1 = u16::from_le_bytes([block[2], block[3]]);
    let indices = u32::from_le_bytes([block[4], block[5], block[6], block[7]]);
    let a = rgb565(c0);
    let b = rgb565(c1);
    let palette = if c0 > c1 || !allow_transparent {
        [
            [a[0], a[1], a[2], 255],
            [b[0], b[1], b[2], 255],
            [
                bc_interpolate(a, b, 2, 1)[0],
                bc_interpolate(a, b, 2, 1)[1],
                bc_interpolate(a, b, 2, 1)[2],
                255,
            ],
            [
                bc_interpolate(a, b, 1, 2)[0],
                bc_interpolate(a, b, 1, 2)[1],
                bc_interpolate(a, b, 1, 2)[2],
                255,
            ],
        ]
    } else {
        let mid = bc_interpolate(a, b, 1, 1);
        [
            [a[0], a[1], a[2], 255],
            [b[0], b[1], b[2], 255],
            [mid[0], mid[1], mid[2], 255],
            [0, 0, 0, 0],
        ]
    };
    bc_write_palette(palette, indices, out);
}

/// 解码 BC2 块（16 字节：4bit alpha + BC1 不透明 4 色）。
fn decode_bc2(block: &[u8], out: &mut [u8; 64]) {
    decode_bc1(&block[8..16], out, false);
    for i in 0..8 {
        let byte = block[i];
        for j in 0..2 {
            let nibble = if j == 0 { byte & 0x0f } else { byte >> 4 };
            let pixel = i * 2 + j;
            out[pixel * 4 + 3] = nibble * 17;
        }
    }
}

/// BC3/BC4 的 8 级或 6 级 alpha 插值。
pub(super) fn bc4_palette(a0: u8, a1: u8, opaque: bool) -> [u8; 8] {
    if a0 > a1 {
        std::array::from_fn(|i| ((a0 as u32 * (7 - i) as u32 + a1 as u32 * i as u32 + 3) / 7) as u8)
    } else if opaque {
        let mut p = [0u8; 8];
        for i in 0..6 {
            p[i] = ((a0 as u32 * (5 - i) as u32 + a1 as u32 * i as u32 + 2) / 5) as u8;
        }
        p[6] = 0;
        p[7] = 255;
        p
    } else {
        std::array::from_fn(|i| ((a0 as u32 * (7 - i) as u32 + a1 as u32 * i as u32 + 3) / 7) as u8)
    }
}

/// 解码 BC4 的 8 字节 alpha 块为 16 个单通道值。
fn decode_bc4_alpha(block: &[u8], out: &mut [u8; 16], six_level: bool) {
    let a0 = block[0];
    let a1 = block[1];
    let mut bits = 0u64;
    for i in 0..6 {
        bits |= (block[2 + i] as u64) << (8 * i);
    }
    let palette = bc4_palette(a0, a1, six_level);
    for i in 0..16 {
        // 3bit 索引按行优先像素序（i = y * 4 + x）排列。
        out[i] = palette[((bits >> (3 * i)) & 7) as usize];
    }
}

/// 解码 BC3 块（16 字节：alpha 块 + BC1 不透明 4 色）。
fn decode_bc3(block: &[u8], out: &mut [u8; 64]) {
    let mut alpha = [0u8; 16];
    decode_bc4_alpha(&block[0..8], &mut alpha, true);
    decode_bc1(&block[8..16], out, false);
    for i in 0..16 {
        out[i * 4 + 3] = alpha[i];
    }
}

/// ETC1/ETC2 8 组亮度修饰表 `[a, b]`（对应 `+a, +b, -a, -b`）。
pub(super) const ETC_MODIFIERS: [[i32; 2]; 8] = [
    [2, 8],
    [5, 17],
    [9, 29],
    [13, 42],
    [18, 60],
    [24, 80],
    [33, 106],
    [47, 183],
];

/// ETC2 T / H 补种模式的 8 个距离。
pub(super) const ETC_DISTANCES: [i32; 8] = [3, 6, 11, 16, 23, 32, 41, 64];

/// EAC 16 组调制表。
pub(super) const EAC_MODIFIERS: [[i32; 8]; 16] = [
    [-3, -6, -9, -15, 2, 5, 8, 14],
    [-3, -7, -10, -13, 2, 6, 9, 12],
    [-2, -5, -8, -13, 1, 4, 7, 12],
    [-2, -4, -6, -13, 1, 3, 5, 12],
    [-3, -6, -8, -12, 2, 5, 7, 11],
    [-3, -7, -9, -11, 2, 6, 8, 10],
    [-4, -7, -8, -11, 3, 6, 7, 10],
    [-3, -5, -8, -11, 2, 4, 7, 10],
    [-2, -6, -8, -10, 1, 5, 7, 9],
    [-2, -5, -8, -10, 1, 4, 7, 9],
    [-2, -4, -8, -10, 1, 3, 7, 9],
    [-2, -5, -7, -10, 1, 4, 6, 9],
    [-3, -4, -7, -10, 2, 3, 6, 9],
    [-1, -2, -3, -10, 0, 1, 2, 9],
    [-4, -6, -8, -9, 3, 5, 7, 8],
    [-3, -5, -7, -9, 2, 4, 6, 8],
];

/// 取大端 64 位 ETC 块中的位段。
pub(super) fn etc_bits(w: u64, lo: u32, n: u32) -> u64 {
    (w >> lo) & ((1u64 << n) - 1)
}

/// ETC 4 位颜色扩展到 8 位。
pub(super) fn etc_ext4(v: u64) -> i32 {
    let v = (v & 0xf) as i32;
    (v << 4) | v
}

/// ETC 5 位颜色扩展到 8 位。
fn etc_ext5(v: i32) -> i32 {
    (v << 3) | (v >> 2)
}

/// ETC 像素的 2 位选择器（索引沿列增长：`x * 4 + y`）。
pub(super) fn etc_index(w: u64, x: usize, y: usize) -> usize {
    let i = (x * 4 + y) as u32;
    (((etc_bits(w, 16 + i, 1)) << 1) | etc_bits(w, i, 1)) as usize
}

/// ETC 3 位有符号差值。
fn etc_signed3(v: u64) -> i32 {
    ((v as i32) << 29) >> 29
}

/// 写 ETC 像素并裁剪至 0..255。
fn etc_put(out: &mut [u8; 64], x: usize, y: usize, color: [i32; 3], alpha: u8) {
    let off = (y * 4 + x) * 4;
    out[off] = color[0].clamp(0, 255) as u8;
    out[off + 1] = color[1].clamp(0, 255) as u8;
    out[off + 2] = color[2].clamp(0, 255) as u8;
    out[off + 3] = alpha;
}

/// ETC1 双 2×4 / 4×2 子块（Individual 与 Differential 模式共用）。
fn etc_subblocks(
    w: u64,
    flip: bool,
    base: [[i32; 3]; 2],
    table: [usize; 2],
    out: &mut [u8; 64],
    a1: bool,
) {
    for y in 0..4 {
        for x in 0..4 {
            let sub = if flip {
                (y >= 2) as usize
            } else {
                (x >= 2) as usize
            };
            let [a, b] = ETC_MODIFIERS[table[sub]];
            let idx = etc_index(w, x, y);
            let m = [a, b, -a, -b][idx];
            // ETC2 RGBA1 仅 Individual 模式的选择器 2 表示透明。
            let alpha = if a1 && idx == 2 { 0 } else { 255 };
            etc_put(
                out,
                x,
                y,
                [base[sub][0] + m, base[sub][1] + m, base[sub][2] + m],
                alpha,
            );
        }
    }
}

/// 解码 ETC2 RGB / RGB+A1 块（8 字节）。
fn decode_etc2_rgb(block: &[u8], out: &mut [u8; 64], a1: bool) {
    let w = u64::from_be_bytes(block[0..8].try_into().unwrap());
    let diff = etc_bits(w, 33, 1) == 1;
    let flip = etc_bits(w, 32, 1) == 1;

    if !diff {
        // Individual：两个 4 位 RGB444 基色。
        let c1 = [etc_ext4(w >> 60), etc_ext4(w >> 52), etc_ext4(w >> 44)];
        let c2 = [etc_ext4(w >> 56), etc_ext4(w >> 48), etc_ext4(w >> 40)];
        let t1 = etc_bits(w, 37, 3) as usize;
        let t2 = etc_bits(w, 34, 3) as usize;
        etc_subblocks(w, flip, [c1, c2], [t1, t2], out, a1);
        return;
    }

    let r = etc_bits(w, 59, 5) as i32;
    let g = etc_bits(w, 51, 5) as i32;
    let b = etc_bits(w, 43, 5) as i32;
    let dr = etc_signed3(etc_bits(w, 56, 3));
    let dg = etc_signed3(etc_bits(w, 48, 3));
    let db = etc_signed3(etc_bits(w, 40, 3));
    let (r2, g2, b2) = (r + dr, g + dg, b + db);

    if !(0..=31).contains(&r2) {
        // T 模式。
        let r1 = (etc_bits(w, 59, 2) << 2) | etc_bits(w, 56, 2);
        let c1 = [etc_ext4(r1), etc_ext4(w >> 52), etc_ext4(w >> 48)];
        let c2 = [etc_ext4(w >> 44), etc_ext4(w >> 40), etc_ext4(w >> 36)];
        let d = ETC_DISTANCES[((etc_bits(w, 34, 2) << 1) | etc_bits(w, 32, 1)) as usize];
        let pal = [c1, c2.map(|v| v + d), c2, c2.map(|v| v - d)];
        for y in 0..4 {
            for x in 0..4 {
                etc_put(out, x, y, pal[etc_index(w, x, y)], 255);
            }
        }
    } else if !(0..=31).contains(&g2) {
        // H 模式。
        let g1 = (etc_bits(w, 56, 3) << 1) | etc_bits(w, 52, 1);
        let b1 = (etc_bits(w, 51, 1) << 3) | etc_bits(w, 47, 3);
        let c1 = [etc_ext4(w >> 59), etc_ext4(g1), etc_ext4(b1)];
        let c2 = [etc_ext4(w >> 43), etc_ext4(w >> 39), etc_ext4(w >> 35)];
        let key = |c: [i32; 3]| (c[0] << 16) | (c[1] << 8) | c[2];
        let d_idx =
            (etc_bits(w, 34, 1) << 2) | (etc_bits(w, 32, 1) << 1) | (key(c1) >= key(c2)) as u64;
        let d = ETC_DISTANCES[d_idx as usize];
        let pal = [
            c1.map(|v| v + d),
            c1.map(|v| v - d),
            c2.map(|v| v + d),
            c2.map(|v| v - d),
        ];
        for y in 0..4 {
            for x in 0..4 {
                etc_put(out, x, y, pal[etc_index(w, x, y)], 255);
            }
        }
    } else if !(0..=31).contains(&b2) {
        // Planar 模式：三角色平面插值。
        let e6 = |v: u64| ((v << 2) | (v >> 4)) as i32;
        let e7 = |v: u64| ((v << 1) | (v >> 6)) as i32;
        let ro = e6(etc_bits(w, 57, 6));
        let go = e7((etc_bits(w, 56, 1) << 6) | etc_bits(w, 49, 6));
        let bo = e6((etc_bits(w, 48, 1) << 5) | (etc_bits(w, 43, 2) << 3) | etc_bits(w, 39, 3));
        let rh = e6((etc_bits(w, 34, 5) << 1) | etc_bits(w, 32, 1));
        let gh = e7(etc_bits(w, 25, 7));
        let bh = e6(etc_bits(w, 19, 6));
        let rv = e6(etc_bits(w, 13, 6));
        let gv = e7(etc_bits(w, 6, 7));
        let bv = e6(etc_bits(w, 0, 6));
        for y in 0..4i32 {
            for x in 0..4i32 {
                let interp = |o: i32, h: i32, v: i32| (x * (h - o) + y * (v - o) + 4 * o + 2) >> 2;
                etc_put(
                    out,
                    x as usize,
                    y as usize,
                    [interp(ro, rh, rv), interp(go, gh, gv), interp(bo, bh, bv)],
                    255,
                );
            }
        }
    } else {
        // Differential：RGB555 基色 + RGB333 有符号差值。
        let c1 = [etc_ext5(r), etc_ext5(g), etc_ext5(b)];
        let c2 = [etc_ext5(r2), etc_ext5(g2), etc_ext5(b2)];
        let t1 = etc_bits(w, 37, 3) as usize;
        let t2 = etc_bits(w, 34, 3) as usize;
        etc_subblocks(w, flip, [c1, c2], [t1, t2], out, false);
    }
}

/// 解码 EAC 单通道块（8 字节）为 16 个 8 位值。
fn decode_eac(block: &[u8], out: &mut [u8; 16]) {
    let w = u64::from_be_bytes(block[0..8].try_into().unwrap());
    let base = etc_bits(w, 56, 8) as i32;
    let mult = etc_bits(w, 52, 4) as i32;
    let table = &EAC_MODIFIERS[etc_bits(w, 48, 4) as usize];
    for y in 0..4 {
        for x in 0..4 {
            let i = (x * 4 + y) as u32;
            let idx = etc_bits(w, 45 - 3 * i, 3) as usize;
            out[y * 4 + x] = (base + table[idx] * mult).clamp(0, 255) as u8;
        }
    }
}

/// 解码 ETC2 RGBA8 块（16 字节：EAC alpha + ETC2 RGB）。
fn decode_etc2_rgba8(block: &[u8], out: &mut [u8; 64]) {
    decode_etc2_rgb(&block[8..16], out, false);
    let mut alpha = [0u8; 16];
    decode_eac(&block[0..8], &mut alpha);
    for i in 0..16 {
        out[i * 4 + 3] = alpha[i];
    }
}

impl fmt::Debug for Ktx2Reader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ktx2Reader")
            .field("info", &self.info)
            .field("options", &self.options)
            .finish()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 测试用 KTX2 构造器：输出规范对齐的容器字节。
    struct TestKtx2 {
        format: Ktx2Format,
        width: u32,
        height: u32,
        supercompression: Ktx2Supercompression,
        kvd: Vec<(String, Vec<u8>)>,
        levels: Vec<Vec<u8>>,
        dfd_color_model: Option<u8>,
    }

    impl TestKtx2 {
        fn new(format: Ktx2Format, width: u32, height: u32) -> Self {
            Self {
                format,
                width,
                height,
                supercompression: Ktx2Supercompression::None,
                kvd: Vec::new(),
                levels: Vec::new(),
                dfd_color_model: None,
            }
        }

        fn with_kvd(mut self, key: &str, value: &str) -> Self {
            self.kvd.push((key.to_owned(), value.as_bytes().to_vec()));
            self
        }

        fn with_supercompression(mut self, scheme: Ktx2Supercompression) -> Self {
            self.supercompression = scheme;
            self
        }

        fn with_levels(mut self, levels: Vec<Vec<u8>>) -> Self {
            self.levels = levels;
            self
        }

        fn finish(self) -> Vec<u8> {
            self.finish_with_layout(1, 1)
        }

        fn finish_with_layout(self, layers: u32, faces: u32) -> Vec<u8> {
            let mut writer = Ktx2Writer::new(self.format, self.width, self.height)
                .layers(layers)
                .faces(faces)
                .supercompression(self.supercompression)
                .levels(self.levels);
            for (key, value) in self.kvd {
                writer = writer.add_kv(key, value);
            }
            if let Some(model) = self.dfd_color_model {
                writer = writer.dfd_color_model(model);
            }
            writer.finish().unwrap()
        }
    }

    /// 构造 RGBA8 未压缩 KTX2 字节，供其它模块测试复用。
    pub(crate) fn rgba8_ktx2(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
        assert_eq!(rgba.len(), width as usize * height as usize * 4);
        TestKtx2::new(Ktx2Format::R8G8B8A8Unorm, width, height)
            .with_levels(vec![rgba.to_vec()])
            .finish()
    }

    /// 构造 4×4 BC7 mode 6 纯白单块 KTX2，供跨模块预览测试复用。
    pub(crate) fn bc7_white_ktx2(format: Ktx2Format) -> Vec<u8> {
        // 位 6..=64 全 1（mode 标志、7 位端点 127×8、两个 P 位），索引全 0。
        let bits = ((1u128 << 65) - 1) ^ ((1u128 << 6) - 1);
        TestKtx2::new(format, 4, 4)
            .with_levels(vec![bits.to_le_bytes().to_vec()])
            .finish()
    }

    /// 构造 4×4 BC6H mode 10 纯白单块 KTX2，供跨模块预览测试复用。
    pub(crate) fn bc6h_white_ktx2(format: Ktx2Format) -> Vec<u8> {
        let mut bits = 0u128;
        let mut pos = 0u32;
        let mut put = |value: u32, width: u32| {
            bits |= (value as u128) << pos;
            pos += width;
        };
        put(0b00011, 5);
        for _ in 0..3 {
            put(0, 10);
        }
        // 有符号格式 10 位最大正值为 511，无符号为 1023。
        let high = if format == Ktx2Format::Bc6hSfloat {
            511
        } else {
            1023
        };
        for _ in 0..3 {
            put(high, 10);
        }
        put(0, 3);
        for _ in 1..16 {
            put(15, 4);
        }
        assert_eq!(pos, 128);
        TestKtx2::new(format, 4, 4)
            .with_levels(vec![bits.to_le_bytes().to_vec()])
            .finish()
    }

    /// 构造 ASTC 常量色块（RGBA = [0x12, 0x56, 0x9a, 0xcd]）的 KTX2，供跨模块预览测试复用。
    pub(crate) fn astc_solid_ktx2(format: Ktx2Format) -> Vec<u8> {
        let mut block = [0u8; 16];
        block[0] = 0xfc;
        block[1] = 0x0d; // bit9=0（UNORM16），bit10..11=3（2D void-extent 保留位）
        block[3] = 0x02; // vx_high_s = 1 > vx_low_s = 0
        block[6] = 0x08; // vx_high_t = 1 > vx_low_t = 0
        block[8..16].copy_from_slice(&[0x34, 0x12, 0x78, 0x56, 0xbc, 0x9a, 0xef, 0xcd]);
        TestKtx2::new(format, format.block_width(), format.block_height())
            .with_levels(vec![block.to_vec()])
            .finish()
    }

    /// 构造 ASTC HDR F16 常量色块（RGBA = [0.5, 0.25, 1.0, 0.75]）的 KTX2。
    pub(crate) fn astc_hdr_solid_ktx2(format: Ktx2Format) -> Vec<u8> {
        let mut block = [0xffu8; 16];
        block[0] = 0xfc; // bit9=1（FLOAT16），bit10..11=3
        block[8..16].copy_from_slice(&[0x00, 0x38, 0x00, 0x34, 0x00, 0x3c, 0x00, 0x3a]);
        TestKtx2::new(format, format.block_width(), format.block_height())
            .with_levels(vec![block.to_vec()])
            .finish()
    }

    fn zlib_compress(bytes: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(bytes).unwrap();
        enc.finish().unwrap()
    }

    fn zstd_compress(bytes: &[u8]) -> Vec<u8> {
        zstd::stream::encode_all(bytes, 0).unwrap()
    }

    fn set_etc(w: &mut u64, lo: u32, n: u32, value: u64) {
        assert!(n <= 64 && lo + n <= 64);
        let mask = if n == 64 { u64::MAX } else { (1u64 << n) - 1 };
        *w = (*w & !(mask << lo)) | ((value & mask) << lo);
    }

    #[test]
    fn rgba8_uncompressed_roundtrip_and_metadata() {
        let pixels: Vec<u8> = (0..4 * 3 * 4).map(|i| (i * 17) as u8).collect();
        let bytes = TestKtx2::new(Ktx2Format::R8G8B8A8Unorm, 4, 3)
            .with_kvd("KTXwriter", "rgpui-test")
            .with_levels(vec![pixels.clone()])
            .finish();
        let tex = Ktx2Reader::from_bytes(bytes).unwrap();
        assert_eq!(tex.width(), 4);
        assert_eq!(tex.height(), 3);
        assert_eq!(tex.level_count(), 1);
        assert_eq!(tex.format(), Ktx2Format::R8G8B8A8Unorm);
        assert_eq!(tex.info().supercompression, Ktx2Supercompression::None);
        assert_eq!(
            tex.info().key_values.get("KTXwriter").unwrap(),
            b"rgpui-test"
        );
        assert_eq!(tex.rgba8_preview().unwrap().rgba, pixels);
        assert!(tex.summary_lines()[0].contains("4×3"));
        assert!(tex.summary_lines()[1].contains("KVD 1 项"));
    }

    #[test]
    fn supercompression_zlib_and_zstd_roundtrip() {
        let pixels: Vec<u8> = (0..8 * 8 * 4).map(|i| (i % 251) as u8).collect();
        for scheme in [Ktx2Supercompression::Zlib, Ktx2Supercompression::Zstandard] {
            let payload = match scheme {
                Ktx2Supercompression::Zlib => zlib_compress(&pixels),
                Ktx2Supercompression::Zstandard => zstd_compress(&pixels),
                Ktx2Supercompression::None => unreachable!(),
            };
            let bytes = TestKtx2::new(Ktx2Format::R8G8B8A8Srgb, 8, 8)
                .with_supercompression(scheme)
                .with_levels(vec![payload])
                .finish();
            let tex = Ktx2Reader::from_bytes(bytes).unwrap();
            assert_eq!(tex.info().supercompression, scheme);
            assert_eq!(tex.rgba8_preview().unwrap().rgba, pixels);
        }
    }

    #[test]
    fn mip_layers_and_faces_offsets_are_exact() {
        // R8 2×2 = 4 字节/张，1×1 = 1 字节/张；2 mip × 2 layers × 6 faces。
        let mut level0 = Vec::new();
        for i in 0..(2 * 6) {
            level0.extend_from_slice(&[i as u8; 4]);
        }
        let mut level1 = Vec::new();
        for i in 0..(2 * 6) {
            level1.push(100 + i as u8);
        }
        let bytes = TestKtx2::new(Ktx2Format::R8Unorm, 2, 2)
            .with_levels(vec![level0, level1])
            .finish_with_layout(2, 6);
        let tex = Ktx2Reader::from_bytes(bytes).unwrap();
        assert_eq!(tex.level_dimensions(0).unwrap(), (2, 2));
        assert_eq!(tex.level_dimensions(1).unwrap(), (1, 1));
        assert_eq!(tex.info().layers, 2);
        assert_eq!(tex.info().faces, 6);
        for level in 0..2 {
            for layer in 0..2 {
                for face in 0..6 {
                    let img = tex.decode_rgba8(level, layer, face).unwrap();
                    let marker = level * 100 + layer * 6 + face;
                    assert_eq!(img.rgba[0], marker as u8);
                }
            }
        }
    }

    #[test]
    fn bc1_opaque_and_transparent_modes() {
        // 不透明：c0 纯红、c1 纯蓝，四个索引 = 0,1,2,3 分布在首行。
        let mut block = Vec::new();
        block.extend_from_slice(&0xF800u16.to_le_bytes());
        block.extend_from_slice(&0x001Fu16.to_le_bytes());
        block.extend_from_slice(&0x0000_00E4u32.to_le_bytes()); // 索引 0,1,2,3
        let img = decode_single(Ktx2Format::Bc1RgbUnorm, &block);
        assert_eq!(&img.rgba[0..4], &[255, 0, 0, 255]);
        assert_eq!(&img.rgba[4..8], &[0, 0, 255, 255]);
        assert_eq!(&img.rgba[8..12], &[170, 0, 85, 255]);
        assert_eq!(&img.rgba[12..16], &[85, 0, 170, 255]);

        // 透明模式：c0 < c1 → 索引 3 为全透明，索引 2 为中点。
        let mut transparent = Vec::new();
        transparent.extend_from_slice(&0x001Fu16.to_le_bytes());
        transparent.extend_from_slice(&0xF800u16.to_le_bytes());
        transparent.extend_from_slice(&0x0000_00E4u32.to_le_bytes());
        let img = decode_single(Ktx2Format::Bc1RgbaSrgb, &transparent);
        assert_eq!(&img.rgba[8..12], &[128, 0, 128, 255]);
        assert_eq!(&img.rgba[12..16], &[0, 0, 0, 0]);
    }

    #[test]
    fn bc2_bc3_bc4_bc5_decode_alpha_and_channels() {
        let mut bc2 = vec![0u8; 16];
        bc2[0] = 0x0F; // 像素 0 alpha = 15*17 = 255
        bc2[8..10].copy_from_slice(&0xF800u16.to_le_bytes());
        bc2[10..12].copy_from_slice(&0x001Fu16.to_le_bytes());
        let img = decode_single(Ktx2Format::Bc2Unorm, &bc2);
        assert_eq!(&img.rgba[0..4], &[255, 0, 0, 255]);
        assert_eq!(img.rgba[7], 0); // 像素 1 alpha = 0

        let mut bc3 = vec![0u8; 16];
        bc3[0] = 0;
        bc3[1] = 255;
        // alpha 索引 0..7 顺序为低 3 位起（按像素 x*4+y 序）
        let mut a_bits = 0u64;
        for i in 0..8u64 {
            a_bits |= i << (3 * i);
        }
        bc3[2..8].copy_from_slice(&a_bits.to_le_bytes()[0..6]);
        bc3[8..10].copy_from_slice(&0x001Fu16.to_le_bytes());
        bc3[10..12].copy_from_slice(&0xF800u16.to_le_bytes());
        let img = decode_single(Ktx2Format::Bc3Unorm, &bc3);
        let expected_alpha = [0, 51, 102, 153, 204, 255, 0, 255];
        for (i, a) in expected_alpha.iter().enumerate() {
            assert_eq!(img.rgba[i * 4 + 3], *a, "BC3 像素 {i} alpha");
        }

        let mut bc4 = vec![0u8; 8];
        bc4[0] = 255;
        bc4[1] = 0;
        let mut a_bits = 0u64;
        for i in 0..16u64 {
            a_bits |= (i % 8) << (3 * i);
        }
        bc4[2..8].copy_from_slice(&a_bits.to_le_bytes()[0..6]);
        let img = decode_single(Ktx2Format::Bc4Unorm, &bc4);
        assert_eq!(img.rgba[0], 255);
        assert_eq!(img.rgba[4], 219);
        assert_eq!(img.rgba[28], 0);

        let mut bc5 = vec![0u8; 16];
        bc5[0..8].copy_from_slice(&bc4);
        bc5[8] = 128;
        bc5[9] = 128;
        let img = decode_single(Ktx2Format::Bc5Unorm, &bc5);
        assert_eq!(img.rgba[0..4], [255, 128, 0, 255]);
    }

    #[test]
    fn bc7_container_end_to_end_and_srgb_metadata() {
        assert_eq!(Ktx2Format::Bc7Unorm.vk_format(), 145);
        assert_eq!(Ktx2Format::Bc7Srgb.vk_format(), 146);
        assert_eq!(Ktx2Format::from_vk_format(145), Some(Ktx2Format::Bc7Unorm));
        assert_eq!(Ktx2Format::from_vk_format(146), Some(Ktx2Format::Bc7Srgb));
        assert_eq!(Ktx2Format::Bc7Unorm.block_bytes(), 16);
        assert!(!Ktx2Format::Bc7Unorm.is_srgb());
        assert!(Ktx2Format::Bc7Srgb.is_srgb());
        assert_eq!(Ktx2Format::Bc7Srgb.label(), "BC7 sRGB");

        for format in [Ktx2Format::Bc7Unorm, Ktx2Format::Bc7Srgb] {
            let bytes = bc7_white_ktx2(format);
            let reader = Ktx2Reader::from_bytes(bytes).unwrap();
            assert_eq!(reader.info().format, Some(format));
            assert_eq!(reader.info().vk_format, format.vk_format());
            assert_eq!(reader.rgba8_preview().unwrap().rgba, vec![255u8; 64]);
        }
    }

    #[test]
    fn bc6h_container_end_to_end_uf16_and_sf16() {
        assert_eq!(Ktx2Format::Bc6hUfloat.vk_format(), 143);
        assert_eq!(Ktx2Format::Bc6hSfloat.vk_format(), 144);
        assert_eq!(
            Ktx2Format::from_vk_format(143),
            Some(Ktx2Format::Bc6hUfloat)
        );
        assert_eq!(
            Ktx2Format::from_vk_format(144),
            Some(Ktx2Format::Bc6hSfloat)
        );
        assert_eq!(Ktx2Format::Bc6hUfloat.label(), "BC6H UF16");
        assert_eq!(Ktx2Format::Bc6hSfloat.label(), "BC6H SF16");
        assert_eq!(Ktx2Format::Bc6hUfloat.block_bytes(), 16);
        assert!(!Ktx2Format::Bc6hUfloat.is_srgb());
        assert!(!Ktx2Format::Bc6hSfloat.is_srgb());

        // 模式 10（前缀 00011）：w=(0,0,0)，x=(128,128,128)，索引全 15 取第二端点。
        let mut bits = 0u128;
        let mut pos = 0u32;
        let mut put = |value: u32, width: u32| {
            bits |= ((value as u128) & ((1u128 << width) - 1)) << pos;
            pos += width;
        };
        put(0b00011, 5);
        for _ in 0..3 {
            put(0, 10);
        }
        for _ in 0..3 {
            put(128, 10);
        }
        put(0, 3); // 纹素 0 锚点少存 1 位
        for _ in 1..16 {
            put(15, 4);
        }
        assert_eq!(pos, 128);
        let block = bits.to_le_bytes().to_vec();

        for (format, second) in [
            (Ktx2Format::Bc6hUfloat, [0u8, 0, 0, 255]),
            (Ktx2Format::Bc6hSfloat, [2u8, 2, 2, 255]),
        ] {
            let bytes = TestKtx2::new(format, 4, 4)
                .with_levels(vec![block.clone()])
                .finish();
            let reader = Ktx2Reader::from_bytes(bytes).unwrap();
            assert_eq!(reader.info().format, Some(format));
            let mut expected = vec![0u8, 0, 0, 255];
            expected.extend_from_slice(&second.repeat(15));
            assert_eq!(reader.rgba8_preview().unwrap().rgba, expected);
        }
    }

    #[test]
    fn astc_container_end_to_end_all_14_sizes() {
        // VK_FORMAT_ASTC_4x4_UNORM_BLOCK ..= ASTC_12x12_SRGB_BLOCK 共 28 个变体。
        for vk in 157..=184 {
            let format = Ktx2Format::from_vk_format(vk).unwrap();
            assert_eq!(format.vk_format(), vk);
            assert_eq!(format.block_bytes(), 16);
            assert_eq!(format.is_srgb(), vk % 2 == 0);
            assert!(format.label().starts_with("ASTC "));
            assert_eq!(format.dfd_color_model(), Some(ColorModel::ASTC));
            let reader = Ktx2Reader::from_bytes(astc_solid_ktx2(format)).unwrap();
            assert_eq!(reader.info().format, Some(format));
            assert_eq!(reader.info().vk_format, vk);
            assert_eq!(
                (reader.width(), reader.height()),
                (format.block_width(), format.block_height())
            );
            let expected = [0x12u8, 0x56, 0x9a, 0xcd];
            let rgba = reader.rgba8_preview().unwrap().rgba;
            assert_eq!(
                rgba.len() as u32,
                format.block_width() * format.block_height() * 4
            );
            assert!(
                rgba.chunks_exact(4).all(|px| px == expected),
                "vkFormat {vk}"
            );
        }
    }

    #[test]
    fn astc_reference_vectors_with_supercompression() {
        let cases: [(Ktx2Format, &str, u64, Ktx2Supercompression); 2] = [
            (
                Ktx2Format::Astc4x4Unorm,
                "528481a3317748ebeeb91293c1ef553e",
                0x2e3770d9_151712f3,
                Ktx2Supercompression::Zlib,
            ),
            (
                Ktx2Format::Astc8x8Srgb,
                "448d2465ddeab18370a04480a89366cc",
                0x00b44c64_7b9744b7,
                Ktx2Supercompression::Zstandard,
            ),
        ];
        for (format, hex, checksum, scheme) in cases {
            let mut block = [0u8; 16];
            for (i, byte) in block.iter_mut().enumerate() {
                *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap();
            }
            let payload = match scheme {
                Ktx2Supercompression::Zlib => zlib_compress(&block),
                Ktx2Supercompression::Zstandard => zstd_compress(&block),
                Ktx2Supercompression::None => unreachable!(),
            };
            let bytes = TestKtx2::new(format, format.block_width(), format.block_height())
                .with_supercompression(scheme)
                .with_levels(vec![payload])
                .finish();
            let reader = Ktx2Reader::from_bytes(bytes).unwrap();
            assert_eq!(reader.info().supercompression, scheme);
            let rgba = reader.rgba8_preview().unwrap().rgba;
            let mut hash = 0xcbf29ce4_8422_2325u64;
            for byte in &rgba {
                hash = (hash ^ *byte as u64).wrapping_mul(0x100_0000_01b3);
            }
            assert_eq!(hash, checksum, "ASTC {} 容器解码校验", format.label());
        }
    }

    #[test]
    fn astc_hdr_container_end_to_end_all_14_sizes() {
        // VK_FORMAT_ASTC_4x4_SFLOAT_BLOCK ..= ASTC_12x12_SFLOAT_BLOCK 共 14 个变体。
        for (index, &(bw, bh)) in ASTC_HDR_DIMS.iter().enumerate() {
            let vk = 1000066000 + index as u32;
            let format = Ktx2Format::from_vk_format(vk).unwrap();
            assert_eq!(format.vk_format(), vk);
            assert!(format.is_astc_hdr());
            assert!(!format.is_srgb());
            assert_eq!(format.label(), ASTC_HDR_LABELS[index]);
            assert_eq!(format.block_bytes(), 16);
            assert_eq!(
                (format.block_width(), format.block_height()),
                (bw as u32, bh as u32)
            );
            assert_eq!(format.dfd_color_model(), Some(ColorModel::ASTC));
            let reader = Ktx2Reader::from_bytes(astc_hdr_solid_ktx2(format)).unwrap();
            assert_eq!(reader.info().format, Some(format));
            assert_eq!(reader.info().vk_format, vk);
            let rgba = reader.rgba8_preview().unwrap().rgba;
            assert_eq!(rgba.len(), bw as usize * bh as usize * 4);
            assert!(
                rgba.chunks_exact(4).all(|px| px == [128, 64, 255, 191]),
                "vkFormat {vk}"
            );
        }
    }

    #[test]
    fn astc_hdr_reference_vector_with_zstd_supercompression() {
        let format = Ktx2Format::AstcHdr(4, 4);
        let block = bytes_from_hex("316c88a7c14ad4ada3b8da61c424d8b4");
        let bytes = TestKtx2::new(format, 4, 4)
            .with_supercompression(Ktx2Supercompression::Zstandard)
            .with_levels(vec![zstd_compress(&block)])
            .finish();
        let reader = Ktx2Reader::from_bytes(bytes).unwrap();
        assert_eq!(
            reader.info().supercompression,
            Ktx2Supercompression::Zstandard
        );
        let rgba = reader.rgba8_preview().unwrap().rgba;
        assert_eq!(&rgba[0..4], &[177, 205, 255, 98]);
        assert_eq!(&rgba[60..64], &[255, 255, 255, 255]);
        let mut hash = 0xcbf29ce4_8422_2325u64;
        for byte in &rgba {
            hash = (hash ^ *byte as u64).wrapping_mul(0x100_0000_01b3);
        }
        assert_eq!(hash, 0x825961af_9e61eec6);
    }

    fn bytes_from_hex(hex: &str) -> Vec<u8> {
        (0..hex.len() / 2)
            .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn etc2_individual_differential_t_h_planar_and_eac() {
        // Individual：两个 RGB444 基色 + 修饰 +2。
        let mut w = 0u64;
        set_etc(&mut w, 60, 4, 0xF); // R1
        set_etc(&mut w, 48, 4, 0xF); // G2
        let mut individual = [0u8; 8];
        individual.copy_from_slice(&w.to_be_bytes());
        let img = decode_single(Ktx2Format::Etc2RgbUnorm, &individual);
        assert_eq!(&img.rgba[0..4], &[255, 2, 2, 255]); // 子块 0
        assert_eq!(&img.rgba[12..16], &[2, 255, 2, 255]); // 子块 1

        // Differential：RGB555 (16,16,16) → ext5 = 132，修饰 +2 → 134。
        let mut w = 0u64;
        set_etc(&mut w, 59, 5, 16);
        set_etc(&mut w, 55, 3, 0);
        set_etc(&mut w, 51, 5, 16);
        set_etc(&mut w, 47, 3, 0);
        set_etc(&mut w, 43, 5, 16);
        set_etc(&mut w, 39, 3, 0);
        set_etc(&mut w, 33, 1, 1); // diff
        let mut differential = [0u8; 8];
        differential.copy_from_slice(&w.to_be_bytes());
        let img = decode_single(Ktx2Format::Etc2RgbUnorm, &differential);
        assert_eq!(&img.rgba[0..4], &[134, 134, 134, 255]);

        // T 模式：r2 = 0 + (-4) < 0，selector 全 1 → c2 + d = (3,3,3)。
        let mut w = 0u64;
        set_etc(&mut w, 33, 1, 1); // diff
        set_etc(&mut w, 56, 3, 0b100); // dr = -4 → r2 越界
        set_etc(&mut w, 34, 2, 0);
        set_etc(&mut w, 32, 1, 0); // d = DISTANCES[0] = 3
        for y in 0..4 {
            for x in 0..4 {
                let i = (x * 4 + y) as u32;
                set_etc(&mut w, 16 + i, 1, 0); // selector MSB = 0
                set_etc(&mut w, i, 1, 1); // selector LSB = 1 → index 1
            }
        }
        let mut t_mode = [0u8; 8];
        t_mode.copy_from_slice(&w.to_be_bytes());
        let img = decode_single(Ktx2Format::Etc2RgbUnorm, &t_mode);
        assert_eq!(&img.rgba[0..4], &[3, 3, 3, 255]);

        // H 模式：r2/g2 均在范围而 b2 越界。
        let mut w = 0u64;
        set_etc(&mut w, 59, 5, 16);
        set_etc(&mut w, 56, 3, 0);
        set_etc(&mut w, 51, 5, 16);
        set_etc(&mut w, 48, 3, 0);
        set_etc(&mut w, 43, 5, 0);
        set_etc(&mut w, 40, 3, 0b100); // db = -4 → b2 越界
        set_etc(&mut w, 33, 1, 1); // diff
        let mut h_mode = [0u8; 8];
        h_mode.copy_from_slice(&w.to_be_bytes());
        let img = decode_single(Ktx2Format::Etc2RgbUnorm, &h_mode);
        assert_eq!(img.rgba.len(), 64);
        assert_eq!(img.rgba[3], 255);

        // Planar 模式：按 Khronos 规范公式独立计算首/末像素参考值。
        let mut w = 0u64;
        set_etc(&mut w, 33, 1, 1); // diff
        set_etc(&mut w, 59, 5, 16);
        set_etc(&mut w, 56, 3, 0);
        set_etc(&mut w, 51, 5, 16);
        set_etc(&mut w, 48, 3, 0);
        set_etc(&mut w, 43, 5, 0);
        set_etc(&mut w, 40, 3, 0b100); // db = -4 → b2 越界
        // 让 g2 也越界以进入 Planar 分支。
        set_etc(&mut w, 48, 3, 0b100);
        let mut planar = [0u8; 8];
        planar.copy_from_slice(&w.to_be_bytes());
        let img = decode_single(Ktx2Format::Etc2RgbUnorm, &planar);
        assert_eq!(&img.rgba[0..4], &[0, 4, 0, 255]);
        assert_eq!(&img.rgba[60..64], &[0, 0, 0, 255]);

        // EAC：base 128 + (-3) * 15 = 83。
        let mut w = 0u64;
        set_etc(&mut w, 56, 8, 128);
        set_etc(&mut w, 52, 4, 15);
        let mut eac = [0u8; 8];
        eac.copy_from_slice(&w.to_be_bytes());
        let mut out = [0u8; 16];
        decode_eac(&eac, &mut out);
        assert!(out.iter().all(|&v| v == 83));

        // ETC2 RGBA8：EAC alpha 块 + ETC2 RGB 块。
        let mut rgba8 = [0u8; 16];
        rgba8[0..8].copy_from_slice(&eac);
        rgba8[8..16].copy_from_slice(&individual);
        let img = decode_single(Ktx2Format::Etc2RgbA8Srgb, &rgba8);
        assert_eq!(&img.rgba[0..4], &[255, 2, 2, 83]);
    }

    #[test]
    fn non_multiple_dimensions_crop_excess_texels() {
        let mut data = Vec::new();
        data.extend_from_slice(&0xF800u16.to_le_bytes());
        data.extend_from_slice(&0x001Fu16.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        let bytes = TestKtx2::new(Ktx2Format::Bc1RgbUnorm, 3, 3)
            .with_levels(vec![data])
            .finish();
        let tex = Ktx2Reader::from_bytes(bytes).unwrap();
        let img = tex.rgba8_preview().unwrap();
        assert_eq!((img.width, img.height), (3, 3));
        assert_eq!(img.rgba.len(), 3 * 3 * 4);
        assert_eq!(&img.rgba[0..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn rejects_invalid_magic_basislz_bounds_and_limits() {
        assert_eq!(
            Ktx2Reader::from_bytes(b"not a ktx2 file at all".to_vec()).unwrap_err(),
            Ktx2Error::InvalidMagic
        );
        let pixels = vec![0u8; 4 * 4 * 4];
        let bytes = TestKtx2::new(Ktx2Format::R8G8B8A8Unorm, 4, 4)
            .with_levels(vec![pixels])
            .finish();
        assert!(matches!(
            Ktx2Reader::with_options(bytes.clone(), Ktx2Options::default().max_uncompressed(16)),
            Err(Ktx2Error::LimitExceeded(_))
        ));
        assert!(matches!(
            Ktx2Reader::with_options(bytes.clone(), Ktx2Options::default().max_dimension(2)),
            Err(Ktx2Error::LimitExceeded(_))
        ));
        // 篡改一个 level 字节长度让容器不一致。
        let mut corrupt = bytes.clone();
        let level0_len_offset = 80 + 8;
        corrupt[level0_len_offset..level0_len_offset + 8].copy_from_slice(&999u64.to_le_bytes());
        assert!(matches!(
            Ktx2Reader::from_bytes(corrupt),
            Err(Ktx2Error::Malformed(_)) | Err(Ktx2Error::InvalidMagic)
        ));
        // BasisLZ 必须明确拒绝。
        let mut basis = bytes;
        basis[44..48].copy_from_slice(&1u32.to_le_bytes());
        assert!(matches!(
            Ktx2Reader::from_bytes(basis),
            Err(Ktx2Error::UnsupportedSupercompression(_))
        ));
    }

    #[test]
    fn decoding_is_deterministic() {
        let pixels: Vec<u8> = (0..4 * 4 * 4).map(|i| (i * 31) as u8).collect();
        let payload = zlib_compress(&pixels);
        let bytes = TestKtx2::new(Ktx2Format::R8G8B8A8Unorm, 4, 4)
            .with_supercompression(Ktx2Supercompression::Zlib)
            .with_levels(vec![payload])
            .finish();
        let a = Ktx2Reader::from_bytes(bytes.clone())
            .unwrap()
            .rgba8_preview()
            .unwrap();
        let b = Ktx2Reader::from_bytes(bytes)
            .unwrap()
            .rgba8_preview()
            .unwrap();
        assert_eq!(a, b);
    }

    fn decode_single(format: Ktx2Format, block: &[u8]) -> Ktx2Image {
        let mut all = vec![0u8; 16 * format.block_bytes()];
        all[..block.len()].copy_from_slice(block);
        Ktx2Image {
            width: 4,
            height: 4,
            rgba: decode_block_image(format, 4, 4, &all).unwrap(),
        }
    }
}
