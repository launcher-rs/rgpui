//! RGBA8 → KTX2 确定性 CPU 编码：通道重排、BC1/BC3/BC4/BC5、ETC2/EAC、BC7 与 ASTC 4×4 块编码、mipmap 生成。
//!
//! 与 [`super::ktx2`] 的解码器共用 RGB565、BC 插值、BC4 调色板与 ETC/EAC 修饰表公式，
//! 保证「RGBA8 → 编码 → KTX2 → 解码 → RGBA8」闭环无系统时钟、逐字节可复现。
//! 块编码采用精选候选端点 + 最近索引搜索，追求确定性而非有损压缩率最优。

use std::io::Write;

use super::ktx2::{
    EAC_MODIFIERS, ETC_MODIFIERS, Ktx2Error, Ktx2Format, Ktx2Image, Ktx2Supercompression,
    Ktx2Writer, bc_interpolate, bc4_palette, blocks, mip_dimension, rgb565,
};

/// 可编码的目标格式（CPU 侧只生成这些格式，其余格式仍可由 [`Ktx2Writer`] 写入预编码块）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ktx2EncodeFormat {
    /// VK_FORMAT_R8_UNORM (9)（仅 R 通道）。
    R8,
    /// VK_FORMAT_R8_SRGB (10)（仅 R 通道）。
    R8Srgb,
    /// VK_FORMAT_R8G8_UNORM (16)（仅 R/G 通道）。
    R8G8,
    /// VK_FORMAT_R8G8_SRGB (17)（仅 R/G 通道）。
    R8G8Srgb,
    /// VK_FORMAT_R8G8B8_UNORM (23)（丢弃 Alpha）。
    R8G8B8,
    /// VK_FORMAT_R8G8B8_SRGB (24)（丢弃 Alpha）。
    R8G8B8Srgb,
    /// VK_FORMAT_B8G8R8_UNORM (30)（丢弃 Alpha）。
    B8G8R8,
    /// VK_FORMAT_B8G8R8_SRGB (31)（丢弃 Alpha）。
    B8G8R8Srgb,
    /// VK_FORMAT_R8G8B8A8_UNORM (37)。
    Rgba8,
    /// VK_FORMAT_R8G8B8A8_SRGB (43)。
    Rgba8Srgb,
    /// VK_FORMAT_B8G8R8A8_UNORM (44)。
    Bgra8,
    /// VK_FORMAT_B8G8R8A8_SRGB (50)。
    Bgra8Srgb,
    /// VK_FORMAT_BC1_RGB_UNORM_BLOCK (131)。
    Bc1Rgb,
    /// VK_FORMAT_BC1_RGB_SRGB_BLOCK (132)。
    Bc1RgbSrgb,
    /// VK_FORMAT_BC1_RGBA_UNORM_BLOCK (133)（1 位透明）。
    Bc1Rgba,
    /// VK_FORMAT_BC1_RGBA_SRGB_BLOCK (134)（1 位透明）。
    Bc1RgbaSrgb,
    /// VK_FORMAT_BC2_UNORM_BLOCK (135)（BC1 色块 + 4 位 Alpha）。
    Bc2,
    /// VK_FORMAT_BC2_SRGB_BLOCK (136)（BC1 色块 + 4 位 Alpha）。
    Bc2Srgb,
    /// VK_FORMAT_BC3_UNORM_BLOCK (137)。
    Bc3,
    /// VK_FORMAT_BC3_SRGB_BLOCK (138)。
    Bc3Srgb,
    /// VK_FORMAT_BC4_UNORM_BLOCK (139)（仅 R 通道）。
    Bc4,
    /// VK_FORMAT_BC5_UNORM_BLOCK (141)（仅 R/G 通道）。
    Bc5,
    /// VK_FORMAT_ETC2_R8G8B8_UNORM_BLOCK (147)。
    Etc2Rgb,
    /// VK_FORMAT_ETC2_R8G8B8_SRGB_BLOCK (148)。
    Etc2RgbSrgb,
    /// VK_FORMAT_ETC2_R8G8B8A1_UNORM_BLOCK (149)（1 位透明）。
    Etc2RgbA1,
    /// VK_FORMAT_ETC2_R8G8B8A1_SRGB_BLOCK (150)（1 位透明）。
    Etc2RgbA1Srgb,
    /// VK_FORMAT_ETC2_R8G8B8A8_UNORM_BLOCK (151)。
    Etc2RgbA8,
    /// VK_FORMAT_ETC2_R8G8B8A8_SRGB_BLOCK (152)。
    Etc2RgbA8Srgb,
    /// VK_FORMAT_EAC_R11_UNORM_BLOCK (153)（仅 R 通道）。
    EacR11,
    /// VK_FORMAT_EAC_R11G11_UNORM_BLOCK (155)（仅 R/G 通道）。
    EacR11G11,
    /// VK_FORMAT_BC7_UNORM_BLOCK (145)。
    Bc7,
    /// VK_FORMAT_BC7_SRGB_BLOCK (146)。
    Bc7Srgb,
    /// VK_FORMAT_BC6H_UFLOAT_BLOCK (143)。
    Bc6hUfloat,
    /// VK_FORMAT_BC6H_SFLOAT_BLOCK (144)。
    Bc6hSfloat,
    /// VK_FORMAT_ASTC_4x4_UNORM_BLOCK (157)。
    Astc4x4,
    /// VK_FORMAT_ASTC_4x4_SRGB_BLOCK (158)。
    Astc4x4Srgb,
    /// VK_FORMAT_ASTC_5x4_UNORM_BLOCK (159)。
    Astc5x4,
    /// VK_FORMAT_ASTC_5x4_SRGB_BLOCK (160)。
    Astc5x4Srgb,
    /// VK_FORMAT_ASTC_5x5_UNORM_BLOCK (161)。
    Astc5x5,
    /// VK_FORMAT_ASTC_5x5_SRGB_BLOCK (162)。
    Astc5x5Srgb,
    /// VK_FORMAT_ASTC_6x5_UNORM_BLOCK (163)。
    Astc6x5,
    /// VK_FORMAT_ASTC_6x5_SRGB_BLOCK (164)。
    Astc6x5Srgb,
    /// VK_FORMAT_ASTC_6x6_UNORM_BLOCK (165)。
    Astc6x6,
    /// VK_FORMAT_ASTC_6x6_SRGB_BLOCK (166)。
    Astc6x6Srgb,
    /// VK_FORMAT_ASTC_8x5_UNORM_BLOCK (167)。
    Astc8x5,
    /// VK_FORMAT_ASTC_8x5_SRGB_BLOCK (168)。
    Astc8x5Srgb,
    /// VK_FORMAT_ASTC_8x6_UNORM_BLOCK (169)。
    Astc8x6,
    /// VK_FORMAT_ASTC_8x6_SRGB_BLOCK (170)。
    Astc8x6Srgb,
    /// VK_FORMAT_ASTC_8x8_UNORM_BLOCK (171)。
    Astc8x8,
    /// VK_FORMAT_ASTC_8x8_SRGB_BLOCK (172)。
    Astc8x8Srgb,
    /// VK_FORMAT_ASTC_10x5_UNORM_BLOCK (173)。
    Astc10x5,
    /// VK_FORMAT_ASTC_10x5_SRGB_BLOCK (174)。
    Astc10x5Srgb,
    /// VK_FORMAT_ASTC_10x6_UNORM_BLOCK (175)。
    Astc10x6,
    /// VK_FORMAT_ASTC_10x6_SRGB_BLOCK (176)。
    Astc10x6Srgb,
    /// VK_FORMAT_ASTC_10x8_UNORM_BLOCK (177)。
    Astc10x8,
    /// VK_FORMAT_ASTC_10x8_SRGB_BLOCK (178)。
    Astc10x8Srgb,
    /// VK_FORMAT_ASTC_10x10_UNORM_BLOCK (179)。
    Astc10x10,
    /// VK_FORMAT_ASTC_10x10_SRGB_BLOCK (180)。
    Astc10x10Srgb,
    /// VK_FORMAT_ASTC_12x10_UNORM_BLOCK (181)。
    Astc12x10,
    /// VK_FORMAT_ASTC_12x10_SRGB_BLOCK (182)。
    Astc12x10Srgb,
    /// VK_FORMAT_ASTC_12x12_UNORM_BLOCK (183)。
    Astc12x12,
    /// VK_FORMAT_ASTC_12x12_SRGB_BLOCK (184)。
    Astc12x12Srgb,
    /// VK_FORMAT_ASTC_4x4_SFLOAT_BLOCK (HDR)。
    AstcHdr4x4,
    /// VK_FORMAT_ASTC_5x4_SFLOAT_BLOCK (HDR)。
    AstcHdr5x4,
    /// VK_FORMAT_ASTC_5x5_SFLOAT_BLOCK (HDR)。
    AstcHdr5x5,
    /// VK_FORMAT_ASTC_6x5_SFLOAT_BLOCK (HDR)。
    AstcHdr6x5,
    /// VK_FORMAT_ASTC_6x6_SFLOAT_BLOCK (HDR)。
    AstcHdr6x6,
    /// VK_FORMAT_ASTC_8x5_SFLOAT_BLOCK (HDR)。
    AstcHdr8x5,
    /// VK_FORMAT_ASTC_8x6_SFLOAT_BLOCK (HDR)。
    AstcHdr8x6,
    /// VK_FORMAT_ASTC_8x8_SFLOAT_BLOCK (HDR)。
    AstcHdr8x8,
    /// VK_FORMAT_ASTC_10x5_SFLOAT_BLOCK (HDR)。
    AstcHdr10x5,
    /// VK_FORMAT_ASTC_10x6_SFLOAT_BLOCK (HDR)。
    AstcHdr10x6,
    /// VK_FORMAT_ASTC_10x8_SFLOAT_BLOCK (HDR)。
    AstcHdr10x8,
    /// VK_FORMAT_ASTC_10x10_SFLOAT_BLOCK (HDR)。
    AstcHdr10x10,
    /// VK_FORMAT_ASTC_12x10_SFLOAT_BLOCK (HDR)。
    AstcHdr12x10,
    /// VK_FORMAT_ASTC_12x12_SFLOAT_BLOCK (HDR)。
    AstcHdr12x12,
}

impl Ktx2EncodeFormat {
    /// 对应的 KTX2 vkFormat 枚举。
    pub fn format(self) -> Ktx2Format {
        match self {
            Self::R8 => Ktx2Format::R8Unorm,
            Self::R8Srgb => Ktx2Format::R8Srgb,
            Self::R8G8 => Ktx2Format::R8G8Unorm,
            Self::R8G8Srgb => Ktx2Format::R8G8Srgb,
            Self::R8G8B8 => Ktx2Format::R8G8B8Unorm,
            Self::R8G8B8Srgb => Ktx2Format::R8G8B8Srgb,
            Self::B8G8R8 => Ktx2Format::B8G8R8Unorm,
            Self::B8G8R8Srgb => Ktx2Format::B8G8R8Srgb,
            Self::Rgba8 => Ktx2Format::R8G8B8A8Unorm,
            Self::Rgba8Srgb => Ktx2Format::R8G8B8A8Srgb,
            Self::Bgra8 => Ktx2Format::B8G8R8A8Unorm,
            Self::Bgra8Srgb => Ktx2Format::B8G8R8A8Srgb,
            Self::Bc1Rgb => Ktx2Format::Bc1RgbUnorm,
            Self::Bc1RgbSrgb => Ktx2Format::Bc1RgbSrgb,
            Self::Bc1Rgba => Ktx2Format::Bc1RgbaUnorm,
            Self::Bc1RgbaSrgb => Ktx2Format::Bc1RgbaSrgb,
            Self::Bc2 => Ktx2Format::Bc2Unorm,
            Self::Bc2Srgb => Ktx2Format::Bc2Srgb,
            Self::Bc3 => Ktx2Format::Bc3Unorm,
            Self::Bc3Srgb => Ktx2Format::Bc3Srgb,
            Self::Bc4 => Ktx2Format::Bc4Unorm,
            Self::Bc5 => Ktx2Format::Bc5Unorm,
            Self::Etc2Rgb => Ktx2Format::Etc2RgbUnorm,
            Self::Etc2RgbSrgb => Ktx2Format::Etc2RgbSrgb,
            Self::Etc2RgbA1 => Ktx2Format::Etc2RgbA1Unorm,
            Self::Etc2RgbA1Srgb => Ktx2Format::Etc2RgbA1Srgb,
            Self::Etc2RgbA8 => Ktx2Format::Etc2RgbA8Unorm,
            Self::Etc2RgbA8Srgb => Ktx2Format::Etc2RgbA8Srgb,
            Self::EacR11 => Ktx2Format::EacR11Unorm,
            Self::EacR11G11 => Ktx2Format::EacR11G11Unorm,
            Self::Bc7 => Ktx2Format::Bc7Unorm,
            Self::Bc7Srgb => Ktx2Format::Bc7Srgb,
            Self::Bc6hUfloat => Ktx2Format::Bc6hUfloat,
            Self::Bc6hSfloat => Ktx2Format::Bc6hSfloat,
            Self::Astc4x4 => Ktx2Format::Astc4x4Unorm,
            Self::Astc4x4Srgb => Ktx2Format::Astc4x4Srgb,
            Self::Astc5x4 => Ktx2Format::Astc5x4Unorm,
            Self::Astc5x4Srgb => Ktx2Format::Astc5x4Srgb,
            Self::Astc5x5 => Ktx2Format::Astc5x5Unorm,
            Self::Astc5x5Srgb => Ktx2Format::Astc5x5Srgb,
            Self::Astc6x5 => Ktx2Format::Astc6x5Unorm,
            Self::Astc6x5Srgb => Ktx2Format::Astc6x5Srgb,
            Self::Astc6x6 => Ktx2Format::Astc6x6Unorm,
            Self::Astc6x6Srgb => Ktx2Format::Astc6x6Srgb,
            Self::Astc8x5 => Ktx2Format::Astc8x5Unorm,
            Self::Astc8x5Srgb => Ktx2Format::Astc8x5Srgb,
            Self::Astc8x6 => Ktx2Format::Astc8x6Unorm,
            Self::Astc8x6Srgb => Ktx2Format::Astc8x6Srgb,
            Self::Astc8x8 => Ktx2Format::Astc8x8Unorm,
            Self::Astc8x8Srgb => Ktx2Format::Astc8x8Srgb,
            Self::Astc10x5 => Ktx2Format::Astc10x5Unorm,
            Self::Astc10x5Srgb => Ktx2Format::Astc10x5Srgb,
            Self::Astc10x6 => Ktx2Format::Astc10x6Unorm,
            Self::Astc10x6Srgb => Ktx2Format::Astc10x6Srgb,
            Self::Astc10x8 => Ktx2Format::Astc10x8Unorm,
            Self::Astc10x8Srgb => Ktx2Format::Astc10x8Srgb,
            Self::Astc10x10 => Ktx2Format::Astc10x10Unorm,
            Self::Astc10x10Srgb => Ktx2Format::Astc10x10Srgb,
            Self::Astc12x10 => Ktx2Format::Astc12x10Unorm,
            Self::Astc12x10Srgb => Ktx2Format::Astc12x10Srgb,
            Self::Astc12x12 => Ktx2Format::Astc12x12Unorm,
            Self::Astc12x12Srgb => Ktx2Format::Astc12x12Srgb,
            Self::AstcHdr4x4 => Ktx2Format::AstcHdr(4, 4),
            Self::AstcHdr5x4 => Ktx2Format::AstcHdr(5, 4),
            Self::AstcHdr5x5 => Ktx2Format::AstcHdr(5, 5),
            Self::AstcHdr6x5 => Ktx2Format::AstcHdr(6, 5),
            Self::AstcHdr6x6 => Ktx2Format::AstcHdr(6, 6),
            Self::AstcHdr8x5 => Ktx2Format::AstcHdr(8, 5),
            Self::AstcHdr8x6 => Ktx2Format::AstcHdr(8, 6),
            Self::AstcHdr8x8 => Ktx2Format::AstcHdr(8, 8),
            Self::AstcHdr10x5 => Ktx2Format::AstcHdr(10, 5),
            Self::AstcHdr10x6 => Ktx2Format::AstcHdr(10, 6),
            Self::AstcHdr10x8 => Ktx2Format::AstcHdr(10, 8),
            Self::AstcHdr10x10 => Ktx2Format::AstcHdr(10, 10),
            Self::AstcHdr12x10 => Ktx2Format::AstcHdr(12, 10),
            Self::AstcHdr12x12 => Ktx2Format::AstcHdr(12, 12),
        }
    }

    /// 展示名（用于 CLI 参数与摘要）。
    pub fn label(self) -> &'static str {
        match self {
            Self::R8 => "R8",
            Self::R8Srgb => "R8 sRGB",
            Self::R8G8 => "R8G8",
            Self::R8G8Srgb => "R8G8 sRGB",
            Self::R8G8B8 => "RGB8",
            Self::R8G8B8Srgb => "RGB8 sRGB",
            Self::B8G8R8 => "BGR8",
            Self::B8G8R8Srgb => "BGR8 sRGB",
            Self::Rgba8 => "RGBA8",
            Self::Rgba8Srgb => "RGBA8 sRGB",
            Self::Bgra8 => "BGRA8",
            Self::Bgra8Srgb => "BGRA8 sRGB",
            Self::Bc1Rgb => "BC1 RGB",
            Self::Bc1RgbSrgb => "BC1 RGB sRGB",
            Self::Bc1Rgba => "BC1 RGBA",
            Self::Bc1RgbaSrgb => "BC1 RGBA sRGB",
            Self::Bc2 => "BC2",
            Self::Bc2Srgb => "BC2 sRGB",
            Self::Bc3 => "BC3",
            Self::Bc3Srgb => "BC3 sRGB",
            Self::Bc4 => "BC4",
            Self::Bc5 => "BC5",
            Self::Etc2Rgb => "ETC2 RGB",
            Self::Etc2RgbSrgb => "ETC2 RGB sRGB",
            Self::Etc2RgbA1 => "ETC2 RGB+A1",
            Self::Etc2RgbA1Srgb => "ETC2 RGB+A1 sRGB",
            Self::Etc2RgbA8 => "ETC2 RGBA8",
            Self::Etc2RgbA8Srgb => "ETC2 RGBA8 sRGB",
            Self::EacR11 => "EAC R11",
            Self::EacR11G11 => "EAC R11G11",
            Self::Bc7 => "BC7",
            Self::Bc7Srgb => "BC7 sRGB",
            Self::Bc6hUfloat => "BC6H UF16",
            Self::Bc6hSfloat => "BC6H SF16",
            Self::Astc4x4 => "ASTC 4×4",
            Self::Astc4x4Srgb => "ASTC 4×4 sRGB",
            Self::Astc5x4 => "ASTC 5×4",
            Self::Astc5x4Srgb => "ASTC 5×4 sRGB",
            Self::Astc5x5 => "ASTC 5×5",
            Self::Astc5x5Srgb => "ASTC 5×5 sRGB",
            Self::Astc6x5 => "ASTC 6×5",
            Self::Astc6x5Srgb => "ASTC 6×5 sRGB",
            Self::Astc6x6 => "ASTC 6×6",
            Self::Astc6x6Srgb => "ASTC 6×6 sRGB",
            Self::Astc8x5 => "ASTC 8×5",
            Self::Astc8x5Srgb => "ASTC 8×5 sRGB",
            Self::Astc8x6 => "ASTC 8×6",
            Self::Astc8x6Srgb => "ASTC 8×6 sRGB",
            Self::Astc8x8 => "ASTC 8×8",
            Self::Astc8x8Srgb => "ASTC 8×8 sRGB",
            Self::Astc10x5 => "ASTC 10×5",
            Self::Astc10x5Srgb => "ASTC 10×5 sRGB",
            Self::Astc10x6 => "ASTC 10×6",
            Self::Astc10x6Srgb => "ASTC 10×6 sRGB",
            Self::Astc10x8 => "ASTC 10×8",
            Self::Astc10x8Srgb => "ASTC 10×8 sRGB",
            Self::Astc10x10 => "ASTC 10×10",
            Self::Astc10x10Srgb => "ASTC 10×10 sRGB",
            Self::Astc12x10 => "ASTC 12×10",
            Self::Astc12x10Srgb => "ASTC 12×10 sRGB",
            Self::Astc12x12 => "ASTC 12×12",
            Self::Astc12x12Srgb => "ASTC 12×12 sRGB",
            Self::AstcHdr4x4 => "ASTC 4×4 HDR",
            Self::AstcHdr5x4 => "ASTC 5×4 HDR",
            Self::AstcHdr5x5 => "ASTC 5×5 HDR",
            Self::AstcHdr6x5 => "ASTC 6×5 HDR",
            Self::AstcHdr6x6 => "ASTC 6×6 HDR",
            Self::AstcHdr8x5 => "ASTC 8×5 HDR",
            Self::AstcHdr8x6 => "ASTC 8×6 HDR",
            Self::AstcHdr8x8 => "ASTC 8×8 HDR",
            Self::AstcHdr10x5 => "ASTC 10×5 HDR",
            Self::AstcHdr10x6 => "ASTC 10×6 HDR",
            Self::AstcHdr10x8 => "ASTC 10×8 HDR",
            Self::AstcHdr10x10 => "ASTC 10×10 HDR",
            Self::AstcHdr12x10 => "ASTC 12×10 HDR",
            Self::AstcHdr12x12 => "ASTC 12×12 HDR",
        }
    }

    /// 按稳定名称解析编码格式（CLI 与配置文件共用）。
    pub fn from_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "r8" => Some(Self::R8),
            "r8-srgb" => Some(Self::R8Srgb),
            "r8g8" => Some(Self::R8G8),
            "r8g8-srgb" => Some(Self::R8G8Srgb),
            "rgb8" => Some(Self::R8G8B8),
            "rgb8-srgb" => Some(Self::R8G8B8Srgb),
            "bgr8" => Some(Self::B8G8R8),
            "bgr8-srgb" => Some(Self::B8G8R8Srgb),
            "rgba8" => Some(Self::Rgba8),
            "rgba8-srgb" => Some(Self::Rgba8Srgb),
            "bgra8" => Some(Self::Bgra8),
            "bgra8-srgb" => Some(Self::Bgra8Srgb),
            "bc1-rgb" => Some(Self::Bc1Rgb),
            "bc1-rgb-srgb" => Some(Self::Bc1RgbSrgb),
            "bc1-rgba" => Some(Self::Bc1Rgba),
            "bc1-rgba-srgb" => Some(Self::Bc1RgbaSrgb),
            "bc2" => Some(Self::Bc2),
            "bc2-srgb" => Some(Self::Bc2Srgb),
            "bc3" => Some(Self::Bc3),
            "bc3-srgb" => Some(Self::Bc3Srgb),
            "bc4" => Some(Self::Bc4),
            "bc5" => Some(Self::Bc5),
            "etc2-rgb" => Some(Self::Etc2Rgb),
            "etc2-rgb-srgb" => Some(Self::Etc2RgbSrgb),
            "etc2-rgb-a1" => Some(Self::Etc2RgbA1),
            "etc2-rgb-a1-srgb" => Some(Self::Etc2RgbA1Srgb),
            "etc2-rgba8" => Some(Self::Etc2RgbA8),
            "etc2-rgba8-srgb" => Some(Self::Etc2RgbA8Srgb),
            "eac-r11" => Some(Self::EacR11),
            "eac-r11g11" => Some(Self::EacR11G11),
            "bc7" => Some(Self::Bc7),
            "bc7-srgb" => Some(Self::Bc7Srgb),
            "bc6h-uf16" => Some(Self::Bc6hUfloat),
            "bc6h-sf16" => Some(Self::Bc6hSfloat),
            "astc-4x4" => Some(Self::Astc4x4),
            "astc-4x4-srgb" => Some(Self::Astc4x4Srgb),
            "astc-5x4" => Some(Self::Astc5x4),
            "astc-5x4-srgb" => Some(Self::Astc5x4Srgb),
            "astc-5x5" => Some(Self::Astc5x5),
            "astc-5x5-srgb" => Some(Self::Astc5x5Srgb),
            "astc-6x5" => Some(Self::Astc6x5),
            "astc-6x5-srgb" => Some(Self::Astc6x5Srgb),
            "astc-6x6" => Some(Self::Astc6x6),
            "astc-6x6-srgb" => Some(Self::Astc6x6Srgb),
            "astc-8x5" => Some(Self::Astc8x5),
            "astc-8x5-srgb" => Some(Self::Astc8x5Srgb),
            "astc-8x6" => Some(Self::Astc8x6),
            "astc-8x6-srgb" => Some(Self::Astc8x6Srgb),
            "astc-8x8" => Some(Self::Astc8x8),
            "astc-8x8-srgb" => Some(Self::Astc8x8Srgb),
            "astc-10x5" => Some(Self::Astc10x5),
            "astc-10x5-srgb" => Some(Self::Astc10x5Srgb),
            "astc-10x6" => Some(Self::Astc10x6),
            "astc-10x6-srgb" => Some(Self::Astc10x6Srgb),
            "astc-10x8" => Some(Self::Astc10x8),
            "astc-10x8-srgb" => Some(Self::Astc10x8Srgb),
            "astc-10x10" => Some(Self::Astc10x10),
            "astc-10x10-srgb" => Some(Self::Astc10x10Srgb),
            "astc-12x10" => Some(Self::Astc12x10),
            "astc-12x10-srgb" => Some(Self::Astc12x10Srgb),
            "astc-12x12" => Some(Self::Astc12x12),
            "astc-12x12-srgb" => Some(Self::Astc12x12Srgb),
            "astc-4x4-hdr" => Some(Self::AstcHdr4x4),
            "astc-5x4-hdr" => Some(Self::AstcHdr5x4),
            "astc-5x5-hdr" => Some(Self::AstcHdr5x5),
            "astc-6x5-hdr" => Some(Self::AstcHdr6x5),
            "astc-6x6-hdr" => Some(Self::AstcHdr6x6),
            "astc-8x5-hdr" => Some(Self::AstcHdr8x5),
            "astc-8x6-hdr" => Some(Self::AstcHdr8x6),
            "astc-8x8-hdr" => Some(Self::AstcHdr8x8),
            "astc-10x5-hdr" => Some(Self::AstcHdr10x5),
            "astc-10x6-hdr" => Some(Self::AstcHdr10x6),
            "astc-10x8-hdr" => Some(Self::AstcHdr10x8),
            "astc-10x10-hdr" => Some(Self::AstcHdr10x10),
            "astc-12x10-hdr" => Some(Self::AstcHdr12x10),
            "astc-12x12-hdr" => Some(Self::AstcHdr12x12),
            _ => None,
        }
    }

    /// 是否为 ASTC 2D LDR 格式（vkFormat 157..=184）。
    pub fn is_astc(self) -> bool {
        (157..=184).contains(&self.format().vk_format())
    }
}

/// mip 级数策略。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ktx2MipLevels {
    /// 仅编码 0 级。
    Single,
    /// 逐级 2×2 盒式缩小直到 1×1（最多 32 级）。
    Full,
}

/// RGBA8 编码选项。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ktx2EncodeOptions {
    /// 是否生成完整 mip 链。
    pub levels: Ktx2MipLevels,
    /// 超压缩方案（None / Zlib / Zstandard）。
    pub supercompression: Ktx2Supercompression,
    /// 写入 `KTXwriter` 元数据的标识串。
    pub writer: &'static str,
}

impl Default for Ktx2EncodeOptions {
    fn default() -> Self {
        Self {
            levels: Ktx2MipLevels::Single,
            supercompression: Ktx2Supercompression::None,
            writer: "rgpui-render",
        }
    }
}

impl Ktx2EncodeOptions {
    /// 设置 mip 级数策略。
    pub fn levels(mut self, levels: Ktx2MipLevels) -> Self {
        self.levels = levels;
        self
    }

    /// 设置超压缩方案。
    pub fn supercompression(mut self, scheme: Ktx2Supercompression) -> Self {
        self.supercompression = scheme;
        self
    }
}

/// 将行优先 RGBA8 图像编码为确定性 KTX2 字节。
pub fn encode_rgba8(
    image: &Ktx2Image,
    format: Ktx2EncodeFormat,
    options: Ktx2EncodeOptions,
) -> Result<Vec<u8>, Ktx2Error> {
    if image.width == 0 || image.height == 0 {
        return Err(Ktx2Error::Malformed("纹理宽高不能为 0".into()));
    }
    let expected = image.width as usize * image.height as usize * 4;
    if image.rgba.len() != expected {
        return Err(Ktx2Error::Malformed(format!(
            "RGBA8 缓冲长度 {} 与 {}×{}×4 不符",
            image.rgba.len(),
            image.width,
            image.height
        )));
    }
    if image.width > super::ktx2::KTX2_DEFAULT_MAX_DIMENSION
        || image.height > super::ktx2::KTX2_DEFAULT_MAX_DIMENSION
    {
        return Err(Ktx2Error::LimitExceeded("纹理尺寸超过上限".into()));
    }

    let mut mips = vec![image.clone()];
    if options.levels == Ktx2MipLevels::Full {
        while mips.len() < 32 {
            let prev = mips.last().unwrap();
            if prev.width == 1 && prev.height == 1 {
                break;
            }
            mips.push(downsample_rgba8(prev));
        }
    }

    let mut payloads = Vec::with_capacity(mips.len());
    for mip in &mips {
        let raw = encode_level(mip, format);
        let payload = match options.supercompression {
            Ktx2Supercompression::None => raw,
            Ktx2Supercompression::Zlib => zlib_compress(&raw)?,
            Ktx2Supercompression::Zstandard => zstd_compress(&raw)?,
        };
        payloads.push(payload);
    }

    Ktx2Writer::new(format.format(), image.width, image.height)
        .supercompression(options.supercompression)
        .add_kv("KTXwriter", options.writer)
        .add_kv("KTXorientation", "rd")
        .levels(payloads)
        .finish()
}

/// 2×2 盒式滤波缩小一级（整数四舍五入，尺寸最小 1）。
fn downsample_rgba8(image: &Ktx2Image) -> Ktx2Image {
    let width = mip_dimension(image.width, 1);
    let height = mip_dimension(image.height, 1);
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    for y in 0..height as usize {
        for x in 0..width as usize {
            let mut sum = [0u32; 4];
            let mut count = 0u32;
            for dy in 0..2 {
                let sy = y * 2 + dy;
                if sy >= image.height as usize {
                    continue;
                }
                for dx in 0..2 {
                    let sx = x * 2 + dx;
                    if sx >= image.width as usize {
                        continue;
                    }
                    let src = (sy * image.width as usize + sx) * 4;
                    for c in 0..4 {
                        sum[c] += image.rgba[src + c] as u32;
                    }
                    count += 1;
                }
            }
            let dst = (y * width as usize + x) * 4;
            for c in 0..4 {
                rgba[dst + c] = ((sum[c] + count / 2) / count) as u8;
            }
        }
    }
    Ktx2Image {
        width,
        height,
        rgba,
    }
}

/// 编码单个 mip 级（未压缩通道重排或 4×4 块编码）。
fn encode_level(image: &Ktx2Image, format: Ktx2EncodeFormat) -> Vec<u8> {
    let target = format.format();
    let bw = target.block_width();
    let bh = target.block_height();
    let columns = blocks(image.width, bw);
    let rows = blocks(image.height, bh);
    let mut out = vec![0u8; columns * rows * target.block_bytes()];

    if bw == 1 && bh == 1 {
        let order: &[usize] = match format {
            Ktx2EncodeFormat::R8 | Ktx2EncodeFormat::R8Srgb => &[0],
            Ktx2EncodeFormat::R8G8 | Ktx2EncodeFormat::R8G8Srgb => &[0, 1],
            Ktx2EncodeFormat::R8G8B8 | Ktx2EncodeFormat::R8G8B8Srgb => &[0, 1, 2],
            Ktx2EncodeFormat::B8G8R8 | Ktx2EncodeFormat::B8G8R8Srgb => &[2, 1, 0],
            Ktx2EncodeFormat::Bgra8 | Ktx2EncodeFormat::Bgra8Srgb => &[2, 1, 0, 3],
            _ => &[0, 1, 2, 3],
        };
        let stride = target.block_bytes();
        for y in 0..image.height as usize {
            for x in 0..image.width as usize {
                let src = (y * image.width as usize + x) * 4;
                let dst = (y * columns + x) * stride;
                for (i, &c) in order.iter().enumerate() {
                    out[dst + i] = image.rgba[src + c];
                }
            }
        }
        return out;
    }

    let mut pixels = [[0u8; 4]; 16];
    for by in 0..rows {
        for bx in 0..columns {
            for i in 0..16 {
                let x = bx * bw as usize + (i % 4);
                let y = by * bh as usize + (i / 4);
                if x < image.width as usize && y < image.height as usize {
                    let src = (y * image.width as usize + x) * 4;
                    pixels[i].copy_from_slice(&image.rgba[src..src + 4]);
                } else {
                    pixels[i] = [0, 0, 0, 0];
                }
            }
            let off = (by * columns + bx) * target.block_bytes();
            let block = match format {
                Ktx2EncodeFormat::Bc1Rgb | Ktx2EncodeFormat::Bc1RgbSrgb => {
                    encode_bc1_block(&pixels, false).to_vec()
                }
                Ktx2EncodeFormat::Bc1Rgba | Ktx2EncodeFormat::Bc1RgbaSrgb => {
                    encode_bc1_block(&pixels, true).to_vec()
                }
                Ktx2EncodeFormat::Bc2 | Ktx2EncodeFormat::Bc2Srgb => {
                    encode_bc2_block(&pixels).to_vec()
                }
                Ktx2EncodeFormat::Bc3 | Ktx2EncodeFormat::Bc3Srgb => {
                    encode_bc3_block(&pixels).to_vec()
                }
                Ktx2EncodeFormat::Bc4 => {
                    let values = std::array::from_fn(|i| pixels[i][0]);
                    encode_bc4_block(&values, false).to_vec()
                }
                Ktx2EncodeFormat::Bc5 => {
                    let r = std::array::from_fn(|i| pixels[i][0]);
                    let g = std::array::from_fn(|i| pixels[i][1]);
                    let mut block = [0u8; 16];
                    block[..8].copy_from_slice(&encode_bc4_block(&r, false));
                    block[8..].copy_from_slice(&encode_bc4_block(&g, false));
                    block.to_vec()
                }
                Ktx2EncodeFormat::Etc2Rgb | Ktx2EncodeFormat::Etc2RgbSrgb => {
                    encode_etc2_rgb_block(&pixels, false).to_vec()
                }
                Ktx2EncodeFormat::Etc2RgbA1 | Ktx2EncodeFormat::Etc2RgbA1Srgb => {
                    encode_etc2_rgb_block(&pixels, true).to_vec()
                }
                Ktx2EncodeFormat::Etc2RgbA8 | Ktx2EncodeFormat::Etc2RgbA8Srgb => {
                    let alpha = std::array::from_fn(|i| pixels[i][3]);
                    let mut block = [0u8; 16];
                    block[..8].copy_from_slice(&encode_eac_block(&alpha));
                    block[8..].copy_from_slice(&encode_etc2_rgb_block(&pixels, false));
                    block.to_vec()
                }
                Ktx2EncodeFormat::EacR11 => {
                    let r = std::array::from_fn(|i| pixels[i][0]);
                    encode_eac_block(&r).to_vec()
                }
                Ktx2EncodeFormat::EacR11G11 => {
                    let r = std::array::from_fn(|i| pixels[i][0]);
                    let g = std::array::from_fn(|i| pixels[i][1]);
                    let mut block = [0u8; 16];
                    block[..8].copy_from_slice(&encode_eac_block(&r));
                    block[8..].copy_from_slice(&encode_eac_block(&g));
                    block.to_vec()
                }
                Ktx2EncodeFormat::Bc7 | Ktx2EncodeFormat::Bc7Srgb => {
                    super::bc7_encode::encode_bc7_block(&pixels).to_vec()
                }
                Ktx2EncodeFormat::Bc6hUfloat | Ktx2EncodeFormat::Bc6hSfloat => {
                    super::bc6h_encode::encode_bc6h_block(
                        &pixels,
                        matches!(format, Ktx2EncodeFormat::Bc6hSfloat),
                    )
                    .to_vec()
                }
                fmt if fmt.is_astc() || format.format().is_astc_hdr() => {
                    // ASTC 块尺寸可大于 4×4，按块实际宽高收集行优先纹素；
                    // 越界纹素用块内有效像素均值填充，避免把边界端点拉向黑色。
                    let mut astc_pixels = vec![[0u8; 4]; (bw * bh) as usize];
                    let mut sum = [0u64; 4];
                    let mut count = 0u64;
                    for i in 0..astc_pixels.len() {
                        let x = bx * bw as usize + (i % bw as usize);
                        let y = by * bh as usize + (i / bw as usize);
                        if x < image.width as usize && y < image.height as usize {
                            let src = (y * image.width as usize + x) * 4;
                            astc_pixels[i].copy_from_slice(&image.rgba[src..src + 4]);
                            for c in 0..4 {
                                sum[c] += image.rgba[src + c] as u64;
                            }
                            count += 1;
                        }
                    }
                    let mean = if count > 0 {
                        std::array::from_fn(|c| (sum[c] / count) as u8)
                    } else {
                        [0; 4]
                    };
                    for i in 0..astc_pixels.len() {
                        let x = bx * bw as usize + (i % bw as usize);
                        let y = by * bh as usize + (i / bw as usize);
                        if x >= image.width as usize || y >= image.height as usize {
                            astc_pixels[i] = mean;
                        }
                    }
                    if format.format().is_astc_hdr() {
                        super::astc_hdr_encode::encode_astc_hdr_block(&astc_pixels, bw, bh).to_vec()
                    } else {
                        super::astc_encode::encode_astc_block(&astc_pixels, bw, bh).to_vec()
                    }
                }
                _ => unreachable!("未压缩格式已在上方处理"),
            };
            out[off..off + block.len()].copy_from_slice(&block);
        }
    }
    out
}

/// RGB888 量化为 RGB565 端点字。
fn rgb565_word(rgb: [u8; 3]) -> u16 {
    let r = (rgb[0] as u32 * 31 + 127) / 255;
    let g = (rgb[1] as u32 * 63 + 127) / 255;
    let b = (rgb[2] as u32 * 31 + 127) / 255;
    ((r << 11) | (g << 5) | b) as u16
}

/// 计算两个 RGB888 像素的平方距离。
fn rgb_dist2(a: [u8; 3], b: [u8; 3]) -> u32 {
    let mut sum = 0;
    for i in 0..3 {
        let d = a[i] as i32 - b[i] as i32;
        sum += (d * d) as u32;
    }
    sum
}

/// 在调色板中查找最近色，平局取最小索引。
fn nearest_rgb(palette: &[[u8; 3]], target: [u8; 3]) -> (usize, u64) {
    let mut best = (0usize, u64::MAX);
    for (index, color) in palette.iter().enumerate() {
        let err = rgb_dist2(*color, target) as u64;
        if err < best.1 {
            best = (index, err);
        }
    }
    best
}

/// 生成 BC1 候选 RGB565 端点对：最远像素对、通道包围盒与亮度极值对。
fn bc1_candidates(pixels: &[[u8; 3]]) -> Vec<(u16, u16)> {
    if pixels.is_empty() {
        return vec![(0, 0x1f << 11 | 0x3f << 5 | 0x1f)];
    }
    let mut candidates = Vec::new();
    let mut push = |a: [u8; 3], b: [u8; 3]| {
        let (wa, wb) = (rgb565_word(a), rgb565_word(b));
        if !candidates.contains(&(wa, wb)) {
            candidates.push((wa, wb));
        }
        if !candidates.contains(&(wb, wa)) {
            candidates.push((wb, wa));
        }
    };

    // 最远像素对：覆盖块内最大色差方向。
    let mut best = (0usize, 0usize, 0u32);
    for i in 0..pixels.len() {
        for j in (i + 1)..pixels.len() {
            let d = rgb_dist2(pixels[i], pixels[j]);
            if d > best.2 {
                best = (i, j, d);
            }
        }
    }
    push(pixels[best.0], pixels[best.1]);

    // 通道包围盒端点。
    let lo = std::array::from_fn(|c| pixels.iter().map(|p| p[c]).min().unwrap());
    let hi = std::array::from_fn(|c| pixels.iter().map(|p| p[c]).max().unwrap());
    push(lo, hi);

    // 亮度极值像素（整数权重 77/150/29 ≈ 0.299/0.587/0.114）。
    let luma = |p: [u8; 3]| p[0] as u32 * 77 + p[1] as u32 * 150 + p[2] as u32 * 29;
    let min_i = (0..pixels.len()).min_by_key(|&i| luma(pixels[i])).unwrap();
    let max_i = (0..pixels.len()).max_by_key(|&i| luma(pixels[i])).unwrap();
    push(pixels[min_i], pixels[max_i]);
    candidates
}

/// 编码 BC1 颜色块（8 字节）；`transparent_mode` 为 true 时启用 3 色 + 1 位透明。
fn encode_bc1_block(pixels: &[[u8; 4]; 16], transparent_mode: bool) -> [u8; 8] {
    let opaque: Vec<[u8; 3]> = pixels
        .iter()
        .filter(|p| p[3] >= 128)
        .map(|p| [p[0], p[1], p[2]])
        .collect();
    let has_transparent = transparent_mode && opaque.len() < 16;
    let candidates = bc1_candidates(&opaque);

    let mut best: (u64, u16, u16, u32) = (u64::MAX, 0, 0, 0);
    for (a, b) in candidates {
        // 规范与解码器一致：c0 <= c1 为 3 色 + 透明，c0 > c1 为不透明 4 色。
        let (c0, c1) = if has_transparent {
            if a <= b { (a, b) } else { (b, a) }
        } else if a > b {
            (a, b)
        } else {
            (a, b.saturating_sub(1))
        };
        let p0 = rgb565(c0);
        let p1 = rgb565(c1);
        let palette = if has_transparent {
            [p0, p1, bc_interpolate(p0, p1, 1, 1), [0, 0, 0]]
        } else {
            [
                p0,
                p1,
                bc_interpolate(p0, p1, 2, 1),
                bc_interpolate(p0, p1, 1, 2),
            ]
        };
        let mut indices = 0u32;
        let mut err = 0u64;
        for i in 0..16 {
            if has_transparent && pixels[i][3] < 128 {
                indices |= 3u32 << (2 * i);
                continue;
            }
            let (idx, e) = nearest_rgb(
                &palette[..if has_transparent { 3 } else { 4 }],
                [pixels[i][0], pixels[i][1], pixels[i][2]],
            );
            indices |= (idx as u32) << (2 * i);
            err += e;
        }
        if err < best.0 {
            best = (err, c0, c1, indices);
        }
    }

    let mut block = [0u8; 8];
    block[..2].copy_from_slice(&best.1.to_le_bytes());
    block[2..4].copy_from_slice(&best.2.to_le_bytes());
    block[4..8].copy_from_slice(&best.3.to_le_bytes());
    block
}

/// 生成 BC4 的候选端点对（min/max、0/255 与端点混合）。
fn bc4_candidates(values: &[u8; 16]) -> Vec<(u8, u8)> {
    let min = *values.iter().min().unwrap();
    let max = *values.iter().max().unwrap();
    let mut candidates = vec![
        (min, max),
        (max, min),
        (0, 255),
        (255, 0),
        (min, 255),
        (0, max),
    ];
    candidates.dedup();
    candidates
}

/// 编码 BC2 块（16 字节）：低 8 字节为 16 个 4 位显式 Alpha，高 8 字节为 BC1 不透明色块。
fn encode_bc2_block(pixels: &[[u8; 4]; 16]) -> [u8; 16] {
    let mut block = [0u8; 16];
    block[8..16].copy_from_slice(&encode_bc1_block(pixels, false));
    for i in 0..8 {
        let lo = ((pixels[2 * i][3] as u32 * 15 + 127) / 255) as u8;
        let hi = ((pixels[2 * i + 1][3] as u32 * 15 + 127) / 255) as u8;
        block[i] = lo | (hi << 4);
    }
    block
}

/// 编码 BC4 单通道块（8 字节）；`six_level` 对应 BC3 的 6 级 + 0/255 模式。
fn encode_bc4_block(values: &[u8; 16], six_level: bool) -> [u8; 8] {
    let mut best: (u64, u8, u8, u64) = (u64::MAX, 0, 0, 0);
    for (a0, a1) in bc4_candidates(values) {
        let palette = bc4_palette(a0, a1, six_level);
        let mut bits = 0u64;
        let mut err = 0u64;
        for i in 0..16 {
            let mut chosen = 0usize;
            let mut lowest = u64::MAX;
            for (idx, &value) in palette.iter().enumerate() {
                let d = (value as i32 - values[i] as i32).unsigned_abs() as u64;
                if d < lowest {
                    lowest = d;
                    chosen = idx;
                }
            }
            bits |= (chosen as u64) << (3 * i);
            err += lowest * lowest;
        }
        if err < best.0 {
            best = (err, a0, a1, bits);
        }
    }
    let mut block = [0u8; 8];
    block[0] = best.1;
    block[1] = best.2;
    for i in 0..6 {
        block[2 + i] = (best.3 >> (8 * i)) as u8;
    }
    block
}

/// 编码 BC3 块（16 字节：BC3 alpha + BC1 不透明颜色）。
fn encode_bc3_block(pixels: &[[u8; 4]; 16]) -> [u8; 16] {
    let alpha = std::array::from_fn(|i| pixels[i][3]);
    let mut block = [0u8; 16];
    block[..8].copy_from_slice(&encode_bc4_block(&alpha, true));
    block[8..].copy_from_slice(&encode_bc1_block(pixels, false));
    block
}

/// 在 64 位 ETC/EAC 字的指定位置写入位段（高位在前）。
fn etc_set(w: &mut u64, lo: u32, n: u32, value: u64) {
    debug_assert!(n <= 64 && lo + n <= 64);
    let mask = if n == 64 { u64::MAX } else { (1u64 << n) - 1 };
    *w = (*w & !(mask << lo)) | ((value & mask) << lo);
}

/// 编码 ETC2 RGB / RGB+A1 块（8 字节，Individual 模式）。
///
/// 对两种子块划分（flip）与 RGB444 基色 / 8 张修饰表穷举最优组合，
/// 与 [`super::ktx2::decode_etc2_rgb`] 的位布局及整数扩展完全一致。
fn encode_etc2_rgb_block(pixels: &[[u8; 4]; 16], a1: bool) -> [u8; 8] {
    let mut best: (u64, u64) = (u64::MAX, 0);
    for flip in [false, true] {
        let mut w = 0u64;
        let mut total = 0u64;
        for sub in 0..2usize {
            let members: Vec<usize> = (0..16)
                .filter(|&i| {
                    let x = i % 4;
                    let y = i / 4;
                    let side = if flip {
                        (y >= 2) as usize
                    } else {
                        (x >= 2) as usize
                    };
                    side == sub
                })
                .collect();
            let lo = std::array::from_fn::<_, 3, _>(|c| {
                (members.iter().map(|&i| pixels[i][c]).min().unwrap() / 17) as i32
            });
            let hi = std::array::from_fn::<_, 3, _>(|c| {
                (members.iter().map(|&i| pixels[i][c]).max().unwrap() / 17) as i32
            });
            let mid = std::array::from_fn::<_, 3, _>(|c| (lo[c] + hi[c]) / 2);
            let mut candidates = vec![lo, hi, mid];
            candidates.dedup();

            let mut sub_best: (u64, [i32; 3], usize, [usize; 8]) = (u64::MAX, lo, 0, [0; 8]);
            for base444 in candidates {
                let base = std::array::from_fn::<_, 3, _>(|c| base444[c] * 17);
                for (table, &[a, b]) in ETC_MODIFIERS.iter().enumerate() {
                    let mut sel = [0usize; 8];
                    let mut err = 0u64;
                    for (k, &i) in members.iter().enumerate() {
                        let transparent = a1 && pixels[i][3] < 128;
                        let mut chosen = 0usize;
                        let mut lowest = u64::MAX;
                        for (s, m) in [a, b, -a, -b].iter().enumerate() {
                            if a1 && s == 2 {
                                if transparent {
                                    chosen = 2;
                                    lowest = 0;
                                    break;
                                }
                                continue;
                            }
                            let e: u64 = (0..3)
                                .map(|c| {
                                    let pred = (base[c] + m).clamp(0, 255);
                                    let d = pred - pixels[i][c] as i32;
                                    (d * d) as u64
                                })
                                .sum();
                            if e < lowest {
                                lowest = e;
                                chosen = s;
                            }
                        }
                        sel[k] = chosen;
                        err += lowest;
                    }
                    if err < sub_best.0 {
                        sub_best = (err, base444, table, sel);
                    }
                }
            }
            total += sub_best.0;

            for (c, shift) in [60, 52, 44].into_iter().enumerate() {
                etc_set(&mut w, shift - sub as u32 * 4, 4, sub_best.1[c] as u64);
            }
            etc_set(&mut w, 37 - sub as u32 * 3, 3, sub_best.2 as u64);
            for (k, &i) in members.iter().enumerate() {
                let pos = ((i % 4) * 4 + (i / 4)) as u32;
                etc_set(&mut w, pos, 1, (sub_best.3[k] & 1) as u64);
                etc_set(&mut w, 16 + pos, 1, ((sub_best.3[k] >> 1) & 1) as u64);
            }
        }
        // diff = 0（Individual），flip 按上方遍历值写入。
        etc_set(&mut w, 33, 1, 0);
        etc_set(&mut w, 32, 1, flip as u64);
        if total < best.0 {
            best = (total, w);
        }
    }
    best.1.to_be_bytes()
}

/// 编码 EAC 单通道块（8 字节：8 位基色 + 4 位乘数 + 4 位修饰表 + 16×3 位索引）。
///
/// 对修饰表与乘数候选做坐标下降求最优基色，与 [`super::ktx2::decode_eac`] 对称。
fn encode_eac_block(values: &[u8; 16]) -> [u8; 8] {
    let min = *values.iter().min().unwrap() as i32;
    let max = *values.iter().max().unwrap() as i32;
    let mut best: (u64, i32, i32, usize, [usize; 16]) = (u64::MAX, 0, 0, 0, [0; 16]);
    for (table, modifiers) in EAC_MODIFIERS.iter().enumerate() {
        let mod_min = modifiers.iter().copied().min().unwrap();
        let mod_max = modifiers.iter().copied().max().unwrap();
        for &mult in &[0i32, 1, 2, 3, 4, 6, 8, 11, 15] {
            let mut base = if mult == 0 {
                (min + max) / 2
            } else {
                ((min + max) / 2 - (mod_min + mod_max) * mult / 2).clamp(0, 255)
            };
            let mut sel = [0usize; 16];
            for _ in 0..3 {
                let mut sum = 0i64;
                for (i, &v) in values.iter().enumerate() {
                    let mut chosen = 0usize;
                    let mut lowest = u64::MAX;
                    for (s, &m) in modifiers.iter().enumerate() {
                        let pred = (base + m * mult).clamp(0, 255);
                        let d = (pred - v as i32).unsigned_abs() as u64;
                        if d < lowest {
                            lowest = d;
                            chosen = s;
                        }
                    }
                    sel[i] = chosen;
                    sum += v as i64 - modifiers[chosen] as i64 * mult as i64;
                }
                base = (sum / 16).clamp(0, 255) as i32;
            }
            let err: u64 = (0..16)
                .map(|i| {
                    let pred = (base + modifiers[sel[i]] * mult).clamp(0, 255);
                    let d = (pred - values[i] as i32).unsigned_abs() as u64;
                    d * d
                })
                .sum();
            if err < best.0 {
                best = (err, base, mult, table, sel);
            }
        }
    }
    let mut w = 0u64;
    etc_set(&mut w, 56, 8, best.1 as u64);
    etc_set(&mut w, 52, 4, best.2 as u64);
    etc_set(&mut w, 48, 4, best.3 as u64);
    for y in 0..4 {
        for x in 0..4 {
            let i = (x * 4 + y) as u32;
            etc_set(&mut w, 45 - 3 * i, 3, best.4[y * 4 + x] as u64);
        }
    }
    w.to_be_bytes()
}

/// 使用 ZLIB 压缩单个 mip 级。
fn zlib_compress(bytes: &[u8]) -> Result<Vec<u8>, Ktx2Error> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(6));
    encoder
        .write_all(bytes)
        .map_err(|err| Ktx2Error::Decompress(err.to_string()))?;
    encoder
        .finish()
        .map_err(|err| Ktx2Error::Decompress(err.to_string()))
}

/// 使用 Zstandard 压缩单个 mip 级。
#[cfg(not(target_family = "wasm"))]
fn zstd_compress(bytes: &[u8]) -> Result<Vec<u8>, Ktx2Error> {
    zstd::stream::encode_all(bytes, 0).map_err(|err| Ktx2Error::Decompress(err.to_string()))
}

/// 使用 Zstandard 压缩单个 mip 级（wasm 上走纯 Rust 的 ruzstd，避免 zstd-sys 的 C 构建）。
#[cfg(target_family = "wasm")]
fn zstd_compress(bytes: &[u8]) -> Result<Vec<u8>, Ktx2Error> {
    Ok(ruzstd::encoding::compress_to_vec(
        bytes,
        ruzstd::encoding::CompressionLevel::Fastest,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::texture::ktx2::Ktx2Reader;

    fn decode_image(bytes: Vec<u8>) -> Ktx2Image {
        Ktx2Reader::from_bytes(bytes)
            .unwrap()
            .rgba8_preview()
            .unwrap()
    }

    fn gradient(width: u32, height: u32, alpha: bool) -> Ktx2Image {
        let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
        for y in 0..height {
            for x in 0..width {
                rgba.push(((x * 17 + y * 7) % 256) as u8);
                rgba.push(((y * 23 + x * 3) % 256) as u8);
                rgba.push(((x * 11 + y * 13) % 256) as u8);
                rgba.push(if alpha {
                    if (x + y) % 5 == 0 { 0 } else { 255 }
                } else {
                    255
                });
            }
        }
        Ktx2Image {
            width,
            height,
            rgba,
        }
    }

    #[test]
    fn encode_uncompressed_formats_roundtrip_exact() {
        let src = gradient(5, 3, true);
        let cases = [
            (Ktx2EncodeFormat::R8, 1),
            (Ktx2EncodeFormat::R8Srgb, 1),
            (Ktx2EncodeFormat::R8G8, 2),
            (Ktx2EncodeFormat::R8G8Srgb, 2),
            (Ktx2EncodeFormat::R8G8B8, 3),
            (Ktx2EncodeFormat::R8G8B8Srgb, 3),
            (Ktx2EncodeFormat::B8G8R8, 3),
            (Ktx2EncodeFormat::B8G8R8Srgb, 3),
            (Ktx2EncodeFormat::Rgba8, 4),
            (Ktx2EncodeFormat::Rgba8Srgb, 4),
            (Ktx2EncodeFormat::Bgra8, 4),
            (Ktx2EncodeFormat::Bgra8Srgb, 4),
        ];
        for (format, channels) in cases {
            let bytes = encode_rgba8(&src, format, Ktx2EncodeOptions::default()).unwrap();
            let decoded = decode_image(bytes);
            for i in 0..15 {
                for c in 0..4 {
                    let expected = if c == 3 && channels < 4 {
                        255
                    } else if c >= channels {
                        0
                    } else {
                        src.rgba[i * 4 + c]
                    };
                    assert_eq!(
                        decoded.rgba[i * 4 + c],
                        expected,
                        "格式 {} 像素 {i} 通道 {c} 应逐通道一致",
                        format.label()
                    );
                }
            }
        }
    }

    #[test]
    fn encode_bc2_formats_roundtrip() {
        let mut rgba = Vec::new();
        for y in 0..8 {
            for x in 0..8 {
                rgba.extend_from_slice(&[
                    (20 + x * 28) as u8,
                    (230 - y * 26) as u8,
                    (40 + (x + y) * 12) as u8,
                    ((x * 4 + y) * 16) as u8,
                ]);
            }
        }
        let src = Ktx2Image {
            width: 8,
            height: 8,
            rgba,
        };
        for format in [Ktx2EncodeFormat::Bc2, Ktx2EncodeFormat::Bc2Srgb] {
            let a = encode_rgba8(&src, format, Ktx2EncodeOptions::default()).unwrap();
            let b = encode_rgba8(&src, format, Ktx2EncodeOptions::default()).unwrap();
            assert_eq!(a, b, "{} 编码应逐字节一致", format.label());
            let decoded = decode_image(a);
            let mut rgb_total = 0u64;
            for i in 0..64 {
                assert!(
                    src.rgba[i * 4 + 3].abs_diff(decoded.rgba[i * 4 + 3]) <= 8,
                    "{} 4 位 Alpha 量化误差应 <= 8",
                    format.label()
                );
                for c in 0..3 {
                    rgb_total += src.rgba[i * 4 + c].abs_diff(decoded.rgba[i * 4 + c]) as u64;
                }
            }
            assert!(
                rgb_total as f64 / 192.0 < 20.0,
                "{} RGB 平均通道误差应可控",
                format.label()
            );
        }
    }

    #[test]
    fn encode_mipmaps_and_supercompression_are_deterministic() {
        let src = gradient(7, 5, false);
        for scheme in [
            Ktx2Supercompression::None,
            Ktx2Supercompression::Zlib,
            Ktx2Supercompression::Zstandard,
        ] {
            let options = Ktx2EncodeOptions::default()
                .levels(Ktx2MipLevels::Full)
                .supercompression(scheme);
            let a = encode_rgba8(&src, Ktx2EncodeFormat::Rgba8, options).unwrap();
            let b = encode_rgba8(&src, Ktx2EncodeFormat::Rgba8, options).unwrap();
            assert_eq!(a, b, "方案 {} 输出应逐字节一致", scheme.label());
            let reader = Ktx2Reader::from_bytes(a).unwrap();
            assert_eq!(reader.level_count(), 3);
            assert_eq!((reader.width(), reader.height()), (7, 5));
            assert_eq!(reader.rgba8_preview().unwrap(), src);
            assert_eq!(reader.level_dimensions(2).unwrap(), (1, 1));
            assert_eq!(reader.decode_rgba8(2, 0, 0).unwrap().rgba.len(), 4);
        }
    }

    #[test]
    fn encode_bc1_opaque_and_transparent_roundtrip() {
        // 纯色块应精确还原；透明块 alpha 应为 0。
        let solid = Ktx2Image {
            width: 4,
            height: 4,
            rgba: [12, 34, 56, 255].repeat(16),
        };
        let bytes = encode_rgba8(
            &solid,
            Ktx2EncodeFormat::Bc1Rgb,
            Ktx2EncodeOptions::default(),
        )
        .unwrap();
        let decoded = decode_image(bytes);
        for pixel in decoded.rgba.chunks_exact(4) {
            assert!(
                pixel[0].abs_diff(12) <= 8
                    && pixel[1].abs_diff(34) <= 4
                    && pixel[2].abs_diff(56) <= 8
            );
            assert_eq!(pixel[3], 255);
        }

        let mut cutout = solid;
        for i in 0..8 {
            cutout.rgba[i * 4 + 3] = 0;
        }
        let bytes = encode_rgba8(
            &cutout,
            Ktx2EncodeFormat::Bc1Rgba,
            Ktx2EncodeOptions::default(),
        )
        .unwrap();
        let decoded = decode_image(bytes);
        for i in 0..16 {
            assert_eq!(decoded.rgba[i * 4 + 3], if i < 8 { 0 } else { 255 });
        }

        // 渐变块允许有损，但平均通道误差应远小于 256。
        let src = gradient(16, 16, false);
        let bytes =
            encode_rgba8(&src, Ktx2EncodeFormat::Bc1Rgb, Ktx2EncodeOptions::default()).unwrap();
        let decoded = decode_image(bytes);
        let mean: f64 = src
            .rgba
            .iter()
            .zip(&decoded.rgba)
            .map(|(a, b)| a.abs_diff(*b) as f64)
            .sum::<f64>()
            / src.rgba.len() as f64;
        assert!(mean < 24.0, "BC1 平均通道误差应可控，实际 {mean:.2}");
    }

    #[test]
    fn encode_bc3_bc4_bc5_roundtrip() {
        let src = gradient(8, 8, true);
        for format in [
            Ktx2EncodeFormat::Bc3,
            Ktx2EncodeFormat::Bc4,
            Ktx2EncodeFormat::Bc5,
        ] {
            let bytes = encode_rgba8(&src, format, Ktx2EncodeOptions::default()).unwrap();
            let _ = decode_image(bytes.clone());
            let reader = Ktx2Reader::from_bytes(bytes).unwrap();
            assert_eq!(reader.format(), format.format());
        }
        let bytes =
            encode_rgba8(&src, Ktx2EncodeFormat::Bc3, Ktx2EncodeOptions::default()).unwrap();
        let decoded = decode_image(bytes);
        for i in 0..64 {
            assert_eq!(decoded.rgba[i * 4 + 3], src.rgba[i * 4 + 3]);
        }
    }

    #[test]
    fn encode_etc2_and_eac_formats_roundtrip() {
        let src = gradient(8, 8, true);
        let formats = [
            Ktx2EncodeFormat::Etc2Rgb,
            Ktx2EncodeFormat::Etc2RgbSrgb,
            Ktx2EncodeFormat::Etc2RgbA1,
            Ktx2EncodeFormat::Etc2RgbA1Srgb,
            Ktx2EncodeFormat::Etc2RgbA8,
            Ktx2EncodeFormat::Etc2RgbA8Srgb,
            Ktx2EncodeFormat::EacR11,
            Ktx2EncodeFormat::EacR11G11,
        ];
        for format in formats {
            let a = encode_rgba8(&src, format, Ktx2EncodeOptions::default()).unwrap();
            let b = encode_rgba8(&src, format, Ktx2EncodeOptions::default()).unwrap();
            assert_eq!(a, b, "{} 编码应逐字节一致", format.label());
            let decoded = decode_image(a);
            // 单/双通道 EAC 格式只比较其携带的通道，其余通道由解码器固定为 0 / 255。
            let channels: &[usize] = match format {
                Ktx2EncodeFormat::Etc2Rgb
                | Ktx2EncodeFormat::Etc2RgbSrgb
                | Ktx2EncodeFormat::Etc2RgbA1
                | Ktx2EncodeFormat::Etc2RgbA1Srgb => &[0, 1, 2],
                Ktx2EncodeFormat::EacR11 => &[0],
                Ktx2EncodeFormat::EacR11G11 => &[0, 1],
                _ => &[0, 1, 2, 3],
            };
            let mut total = 0u64;
            for i in 0..64 {
                for &c in channels {
                    total += src.rgba[i * 4 + c].abs_diff(decoded.rgba[i * 4 + c]) as u64;
                }
            }
            let mean = total as f64 / (64 * channels.len()) as f64;
            assert!(
                mean < 40.0,
                "{} 平均通道误差应可控，实际 {mean:.2}",
                format.label()
            );
            if format == Ktx2EncodeFormat::EacR11 {
                assert!(
                    decoded
                        .rgba
                        .chunks_exact(4)
                        .all(|p| p[1] == 0 && p[2] == 0 && p[3] == 255)
                );
            }
            if format == Ktx2EncodeFormat::EacR11G11 {
                assert!(
                    decoded
                        .rgba
                        .chunks_exact(4)
                        .all(|p| p[2] == 0 && p[3] == 255)
                );
            }
        }

        // ETC2 RGB+A1 的 1 位透明精确；ETC2 RGBA8 的 alpha 由 EAC 编码，误差有界。
        let a1 = decode_image(
            encode_rgba8(
                &src,
                Ktx2EncodeFormat::Etc2RgbA1,
                Ktx2EncodeOptions::default(),
            )
            .unwrap(),
        );
        for i in 0..64 {
            assert_eq!(a1.rgba[i * 4 + 3], src.rgba[i * 4 + 3]);
        }
        let rgba8 = decode_image(
            encode_rgba8(
                &src,
                Ktx2EncodeFormat::Etc2RgbA8,
                Ktx2EncodeOptions::default(),
            )
            .unwrap(),
        );
        let alpha_mean: f64 = (0..64)
            .map(|i| src.rgba[i * 4 + 3].abs_diff(rgba8.rgba[i * 4 + 3]) as f64)
            .sum::<f64>()
            / 64.0;
        assert!(
            alpha_mean < 24.0,
            "EAC alpha 平均误差应可控，实际 {alpha_mean:.2}"
        );
    }

    #[test]
    fn encode_bc7_formats_roundtrip() {
        let src = gradient(8, 8, true);
        for format in [Ktx2EncodeFormat::Bc7, Ktx2EncodeFormat::Bc7Srgb] {
            let a = encode_rgba8(&src, format, Ktx2EncodeOptions::default()).unwrap();
            let b = encode_rgba8(&src, format, Ktx2EncodeOptions::default()).unwrap();
            assert_eq!(a, b, "{} 编码应逐字节一致", format.label());
            let decoded = decode_image(a);
            let total: u64 = (0..64)
                .map(|i| {
                    (0..4)
                        .map(|c| src.rgba[i * 4 + c].abs_diff(decoded.rgba[i * 4 + c]) as u64)
                        .sum::<u64>()
                })
                .sum();
            let mean = total as f64 / 256.0;
            assert!(
                mean < 24.0,
                "{} 平均通道误差应可控，实际 {mean:.2}",
                format.label()
            );
        }
    }

    #[test]
    fn encode_bc6h_formats_roundtrip() {
        let src = gradient(8, 8, true);
        for format in [Ktx2EncodeFormat::Bc6hUfloat, Ktx2EncodeFormat::Bc6hSfloat] {
            let a = encode_rgba8(&src, format, Ktx2EncodeOptions::default()).unwrap();
            let b = encode_rgba8(&src, format, Ktx2EncodeOptions::default()).unwrap();
            assert_eq!(a, b, "{} 编码应逐字节一致", format.label());
            let reader = Ktx2Reader::from_bytes(a.clone()).unwrap();
            assert_eq!(reader.info().format, Some(format.format()));
            let decoded = decode_image(a);
            let total: u64 = (0..64)
                .map(|i| {
                    (0..3)
                        .map(|c| src.rgba[i * 4 + c].abs_diff(decoded.rgba[i * 4 + c]) as u64)
                        .sum::<u64>()
                })
                .sum();
            let mean = total as f64 / 192.0;
            assert!(decoded.rgba.iter().skip(3).step_by(4).all(|&a| a == 255));
            assert!(
                mean < 16.0,
                "{} 平均通道误差应可控，实际 {mean:.2}",
                format.label()
            );
        }
    }

    #[test]
    fn encode_astc_all_block_sizes_roundtrip() {
        let (width, height) = (12u32, 12u32);
        let mut rgba = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let t = (x + y) as f64 / ((width + height - 2) as f64);
                rgba.extend_from_slice(&[
                    (20.0 + 180.0 * t) as u8,
                    (230.0 - 170.0 * t) as u8,
                    (40.0 + 120.0 * t) as u8,
                    (90.0 + 150.0 * t) as u8,
                ]);
            }
        }
        let src = Ktx2Image {
            width,
            height,
            rgba,
        };
        let names = [
            "astc-4x4",
            "astc-4x4-srgb",
            "astc-5x4",
            "astc-5x4-srgb",
            "astc-5x5",
            "astc-5x5-srgb",
            "astc-6x5",
            "astc-6x5-srgb",
            "astc-6x6",
            "astc-6x6-srgb",
            "astc-8x5",
            "astc-8x5-srgb",
            "astc-8x6",
            "astc-8x6-srgb",
            "astc-8x8",
            "astc-8x8-srgb",
            "astc-10x5",
            "astc-10x5-srgb",
            "astc-10x6",
            "astc-10x6-srgb",
            "astc-10x8",
            "astc-10x8-srgb",
            "astc-10x10",
            "astc-10x10-srgb",
            "astc-12x10",
            "astc-12x10-srgb",
            "astc-12x12",
            "astc-12x12-srgb",
        ];
        for name in names {
            let format = Ktx2EncodeFormat::from_name(name).expect("ASTC 名称应可解析");
            assert!(format.is_astc(), "{name} 应识别为 ASTC 格式");
            let a = encode_rgba8(&src, format, Ktx2EncodeOptions::default()).unwrap();
            let b = encode_rgba8(&src, format, Ktx2EncodeOptions::default()).unwrap();
            assert_eq!(a, b, "{} 编码应逐字节一致", format.label());
            let reader = Ktx2Reader::from_bytes(a).unwrap();
            assert_eq!(
                reader.info().format,
                Some(format.format()),
                "{name} vkFormat 一致"
            );
            let decoded = reader.rgba8_preview().unwrap();
            let total: u64 = (0..144)
                .map(|i| {
                    (0..4)
                        .map(|c| src.rgba[i * 4 + c].abs_diff(decoded.rgba[i * 4 + c]) as u64)
                        .sum::<u64>()
                })
                .sum();
            let mean = total as f64 / 576.0;
            assert!(
                mean < 12.0,
                "{} 平均通道误差应可控，实际 {mean:.2}",
                format.label()
            );
        }
    }

    #[test]
    fn encode_astc_hdr_all_block_sizes_roundtrip() {
        let (width, height) = (12u32, 12u32);
        let mut rgba = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let t = ((x + y) % 12) as u8;
                rgba.extend_from_slice(&[200 + t, 210 + t, 220 + t, 255]);
            }
        }
        let src = Ktx2Image {
            width,
            height,
            rgba,
        };
        let names = [
            "astc-4x4-hdr",
            "astc-5x4-hdr",
            "astc-5x5-hdr",
            "astc-6x5-hdr",
            "astc-6x6-hdr",
            "astc-8x5-hdr",
            "astc-8x6-hdr",
            "astc-8x8-hdr",
            "astc-10x5-hdr",
            "astc-10x6-hdr",
            "astc-10x8-hdr",
            "astc-10x10-hdr",
            "astc-12x10-hdr",
            "astc-12x12-hdr",
        ];
        for name in names {
            let format = Ktx2EncodeFormat::from_name(name).expect("ASTC HDR 名称应可解析");
            let a = encode_rgba8(&src, format, Ktx2EncodeOptions::default()).unwrap();
            let b = encode_rgba8(&src, format, Ktx2EncodeOptions::default()).unwrap();
            assert_eq!(a, b, "{} 编码应逐字节一致", format.label());
            let reader = Ktx2Reader::from_bytes(a).unwrap();
            assert_eq!(
                reader.info().format,
                Some(format.format()),
                "{name} vkFormat 一致"
            );
            let decoded = reader.rgba8_preview().unwrap();
            let total: u64 = (0..144)
                .map(|i| {
                    (0..4)
                        .map(|c| src.rgba[i * 4 + c].abs_diff(decoded.rgba[i * 4 + c]) as u64)
                        .sum::<u64>()
                })
                .sum();
            let mean = total as f64 / 576.0;
            assert!(mean < 16.0, "{} 平均通道误差 {mean:.2}", format.label());
        }
    }

    #[test]
    fn encode_format_covers_all_ktx2_vk_formats() {
        let mut expected = std::collections::HashSet::new();
        for vk in 1..=200u32 {
            if let Some(fmt) = Ktx2Format::from_vk_format(vk) {
                expected.insert(fmt.vk_format());
            }
        }
        for vk in 1000066000..=1000066013u32 {
            expected.insert(Ktx2Format::from_vk_format(vk).unwrap().vk_format());
        }
        let names = [
            "r8",
            "r8-srgb",
            "r8g8",
            "r8g8-srgb",
            "rgb8",
            "rgb8-srgb",
            "bgr8",
            "bgr8-srgb",
            "rgba8",
            "rgba8-srgb",
            "bgra8",
            "bgra8-srgb",
            "bc1-rgb",
            "bc1-rgb-srgb",
            "bc1-rgba",
            "bc1-rgba-srgb",
            "bc2",
            "bc2-srgb",
            "bc3",
            "bc3-srgb",
            "bc4",
            "bc5",
            "etc2-rgb",
            "etc2-rgb-srgb",
            "etc2-rgb-a1",
            "etc2-rgb-a1-srgb",
            "etc2-rgba8",
            "etc2-rgba8-srgb",
            "eac-r11",
            "eac-r11g11",
            "bc7",
            "bc7-srgb",
            "bc6h-uf16",
            "bc6h-sf16",
            "astc-4x4",
            "astc-4x4-srgb",
            "astc-5x4",
            "astc-5x4-srgb",
            "astc-5x5",
            "astc-5x5-srgb",
            "astc-6x5",
            "astc-6x5-srgb",
            "astc-6x6",
            "astc-6x6-srgb",
            "astc-8x5",
            "astc-8x5-srgb",
            "astc-8x6",
            "astc-8x6-srgb",
            "astc-8x8",
            "astc-8x8-srgb",
            "astc-10x5",
            "astc-10x5-srgb",
            "astc-10x6",
            "astc-10x6-srgb",
            "astc-10x8",
            "astc-10x8-srgb",
            "astc-10x10",
            "astc-10x10-srgb",
            "astc-12x10",
            "astc-12x10-srgb",
            "astc-12x12",
            "astc-12x12-srgb",
            "astc-4x4-hdr",
            "astc-5x4-hdr",
            "astc-5x5-hdr",
            "astc-6x5-hdr",
            "astc-6x6-hdr",
            "astc-8x5-hdr",
            "astc-8x6-hdr",
            "astc-8x8-hdr",
            "astc-10x5-hdr",
            "astc-10x6-hdr",
            "astc-10x8-hdr",
            "astc-10x10-hdr",
            "astc-12x10-hdr",
            "astc-12x12-hdr",
        ];
        let covered: std::collections::HashSet<u32> = names
            .iter()
            .map(|n| Ktx2EncodeFormat::from_name(n).unwrap().format().vk_format())
            .collect();
        assert_eq!(covered.len(), names.len(), "编码名称应唯一");
        assert_eq!(covered, expected, "Ktx2EncodeFormat 应覆盖全部 Ktx2Format");
    }

    #[test]
    fn encode_rejects_invalid_inputs() {
        let bad = Ktx2Image {
            width: 2,
            height: 2,
            rgba: vec![0; 8],
        };
        assert!(encode_rgba8(&bad, Ktx2EncodeFormat::Rgba8, Ktx2EncodeOptions::default()).is_err());
        let empty = Ktx2Image {
            width: 0,
            height: 4,
            rgba: Vec::new(),
        };
        assert!(
            encode_rgba8(
                &empty,
                Ktx2EncodeFormat::Rgba8,
                Ktx2EncodeOptions::default()
            )
            .is_err()
        );
    }
}
