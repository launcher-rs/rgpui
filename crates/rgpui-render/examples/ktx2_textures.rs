//! KTX2 压缩纹理演示：内置构造 RGBA8 / BC1 / ETC2 RGBA8 / BC7 / BC6H / ASTC / ASTC HDR
//! 及现场 `encode_rgba8` 编码的 BC3 / BC7 / ASTC 4×4 共十种 KTX2 容器（含 ZLIB 与 Zstandard 超压缩）
//! → 解码为 RGBA8 → 转为 `Atlas` → `SpriteBatch` → 核心 GPU 实例化管线；
//! 同时用 SDF 文本显示格式、尺寸、超压缩与校验摘要。
//!
//! 交互：←/→ 切换纹理，空格暂停/恢复呼吸缩放，R 重置。
//!
//! 运行：
//!
//! ```text
//! cargo run -p rgpui-render --example ktx2_textures
//! ```

#![cfg_attr(target_family = "wasm", no_main)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use rgpui::prelude::*;
use rgpui::{
    App, Bounds, Context, Element, ElementId, FocusHandle, GlobalElementId, InspectorElementId,
    KeyDownEvent, LayoutId, Pixels, Render, SharedString, Style, StyleRefinement, Styled,
    TitlebarOptions, Window, WindowBounds, WindowOptions, div, px, rgb, rgba, size,
};
use rgpui_render::{
    Atlas, AtlasRegion, Camera2D, ClipRect, Ktx2EncodeFormat, Ktx2EncodeOptions, Ktx2Format,
    Ktx2Image, Ktx2Reader, Ktx2Supercompression, Ktx2Writer, SdfAtlas, SdfFont, SdfText, Sprite,
    SpriteBatch, TextAlign, TextSpan, encode_rgba8, paint_batch,
};

/// 画布宽度。
const CANVAS_WIDTH: u32 = 560;
/// 画布高度。
const CANVAS_HEIGHT: u32 = 340;
/// 内置字体（仓库自有，Apache-2.0 / OFL）。
const FONT_REGULAR: &[u8] =
    include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf");

/// 一组内置 KTX2 纹理样本。
struct Sample {
    /// 展示名。
    name: &'static str,
    /// 格式展示名。
    format: &'static str,
    /// 超压缩展示名。
    supercompression: &'static str,
    /// KTX2 容器字节。
    ktx2: Vec<u8>,
}

impl Sample {
    /// 生成 KTX2 并立即解码校验。
    fn new(
        name: &'static str,
        format: Ktx2Format,
        scheme: Ktx2Supercompression,
        block: &[u8],
        expected: Vec<u8>,
    ) -> Self {
        let ktx2 = build_ktx2(format, 8, 8, scheme, block);
        let tex = Ktx2Reader::from_bytes(ktx2.clone()).expect("解析内置 KTX2");
        let actual = tex.rgba8_preview().expect("解码内置 KTX2").rgba;
        let first_diff = actual.iter().zip(expected.iter()).position(|(a, b)| a != b);
        assert_eq!(
            actual,
            expected,
            "样本 {name} 解码结果应与期望一致（首个差异字节 {first_diff:?}，像素 {:?}）",
            first_diff.map(|p| p / 4)
        );
        Self {
            name,
            format: format.label(),
            supercompression: scheme.label(),
            ktx2,
        }
    }
}

/// 构造单 mip、单 layer、单 face 的规范 KTX2 容器（复用 `Ktx2Writer`）。
fn build_ktx2(
    format: Ktx2Format,
    width: u32,
    height: u32,
    scheme: Ktx2Supercompression,
    block: &[u8],
) -> Vec<u8> {
    let raw_len = width.div_ceil(format.block_width()) as usize
        * height.div_ceil(format.block_height()) as usize
        * format.block_bytes();
    assert_eq!(block.len(), raw_len, "示例纹理需覆盖全部块");
    let payload = match scheme {
        Ktx2Supercompression::None => block.to_vec(),
        Ktx2Supercompression::Zlib => {
            use std::io::Write;
            let mut enc =
                flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            enc.write_all(block).unwrap();
            enc.finish().unwrap()
        }
        Ktx2Supercompression::Zstandard => zstd::stream::encode_all(block, 0).unwrap(),
    };
    Ktx2Writer::new(format, width, height)
        .supercompression(scheme)
        .levels(vec![payload])
        .finish()
        .expect("构造内置 KTX2")
}

/// 构造 8×8 RGBA8 棋盘的原始像素与 BC1 块。
fn checkerboard_rgba() -> Vec<u8> {
    let mut rgba = Vec::new();
    for y in 0..8 {
        for x in 0..8 {
            let on = (x + y) % 2 == 0;
            rgba.extend_from_slice(if on {
                &[40, 210, 240, 255]
            } else {
                &[220, 60, 140, 255]
            });
        }
    }
    rgba
}

/// 构造 BC1 不透明块（c0 青、c1 品红、四色棋盘选择器）。
fn bc1_checker_block() -> Vec<u8> {
    let mut block = Vec::new();
    // 8×8 由 2×2 块组成，每块 8 字节（c0/c1 + 16 个 2bit 索引）。
    for by in 0..2 {
        for bx in 0..2 {
            block.extend_from_slice(&0x04E7u16.to_le_bytes()); // RGB565 青近似
            block.extend_from_slice(&0xD825u16.to_le_bytes()); // RGB565 品红近似
            let mut indices = 0u32;
            for y in 0..4 {
                for x in 0..4 {
                    let i = y * 4 + x;
                    let sel = if ((bx * 4 + x) + (by * 4 + y)) % 2 == 0 {
                        0
                    } else {
                        1
                    };
                    indices |= (sel as u32) << (2 * i);
                }
            }
            block.extend_from_slice(&indices.to_le_bytes());
        }
    }
    block
}

/// 按 BC1 块解码出期望的 8×8 RGBA8（独立计算，与库实现无关）。
fn bc1_expected_rgba() -> Vec<u8> {
    let expand5 = |v: u32| ((v * 255 + 15) / 31) as u8;
    let expand6 = |v: u32| ((v * 255 + 31) / 63) as u8;
    let rgb565 = |w: u16| {
        [
            expand5(((w >> 11) & 0x1f) as u32),
            expand6(((w >> 5) & 0x3f) as u32),
            expand5((w & 0x1f) as u32),
        ]
    };
    let c0 = rgb565(0x04E7);
    let c1 = rgb565(0xD825);
    let mut rgba = Vec::new();
    for y in 0..8 {
        for x in 0..8 {
            let color = if (x + y) % 2 == 0 { c0 } else { c1 };
            rgba.extend_from_slice(&[color[0], color[1], color[2], 255]);
        }
    }
    rgba
}

/// 构造 ETC2 RGBA8 块：EAC alpha 恒 128，ETC2 RGB Individual 基色红/绿。
fn etc2_rgba8_block() -> Vec<u8> {
    let mut block = [0u8; 16];
    // EAC：base=128, mult=0 → 全 128。
    block[0] = 128;
    // ETC2 RGB Individual：R1=0xF, G2=0xF，diff=0，selector 全 0（+2）。
    let w = (0xFu64 << 60) | (0xFu64 << 48);
    block[8..16].copy_from_slice(&w.to_be_bytes());
    block.to_vec().repeat(4)
}

/// 按 ETC2 RGBA8 块定义独立计算期望像素。
fn etc2_expected_rgba() -> Vec<u8> {
    let mut rgba = Vec::new();
    for _ in 0..8 {
        for x in 0..8 {
            rgba.extend_from_slice(if x % 4 < 2 {
                &[255, 2, 2, 128]
            } else {
                &[2, 255, 2, 128]
            });
        }
    }
    rgba
}

/// 构造 BC7 mode 6 的红蓝棋盘块（4×4，16 字节）。
fn bc7_checker_block(blue_first: bool) -> [u8; 16] {
    let mut value = 0u128;
    let mut pos = 0u32;
    let mut put = |bits_value: u32, width: u32| {
        let mask = (1u32 << width) - 1;
        value |= ((bits_value & mask) as u128) << pos;
        pos += width;
    };
    put(1 << 6, 7); // mode 6（低 6 位为 0，第 7 位为 1）
    let (first, second): ([u32; 4], [u32; 4]) = if blue_first {
        ([0, 0, 127, 127], [127, 0, 0, 127])
    } else {
        ([127, 0, 0, 127], [0, 0, 127, 127])
    };
    for c in 0..4 {
        put(first[c], 7);
        put(second[c], 7);
    }
    put(1, 1); // 端点 0 的 P 位
    put(1, 1); // 端点 1 的 P 位
    for y in 0..4 {
        for x in 0..4 {
            let i = y * 4 + x;
            let index = if (x + y) % 2 == 1 { 15 } else { 0 };
            put(index, if i == 0 { 3 } else { 4 });
        }
    }
    assert_eq!(pos, 128);
    value.to_le_bytes()
}

/// 8×8 的 BC7 块序列（4 个块按棋盘交替）。
fn bc7_checker_blocks() -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    for by in 0..2 {
        for bx in 0..2 {
            out.extend_from_slice(&bc7_checker_block((bx + by) % 2 != 0));
        }
    }
    out
}

/// 按 BC7 mode 6 端点与索引独立计算期望 RGBA8。
fn bc7_expected_rgba() -> Vec<u8> {
    let blue = [1u8, 1, 255, 255];
    let red = [255u8, 1, 1, 255];
    let mut rgba = Vec::new();
    // 行优先扫描 8×8：块 (bx,by) 的 blue_first = (bx+by)%2 != 0，
    // 块内 (x+y)%2==0 取端点 0、为 1 取端点 1，合并后为红当且仅当 (bx+by)%2 == (x+y)%2。
    for gy in 0..8 {
        for gx in 0..8 {
            let (bx, by) = (gx / 4, gy / 4);
            let (x, y) = (gx % 4, gy % 4);
            let color = if (bx + by) % 2 == (x + y) % 2 {
                red
            } else {
                blue
            };
            rgba.extend_from_slice(&color);
        }
    }
    rgba
}

/// 构造 BC6H mode 10（10.10，无 delta）的红蓝棋盘块（4×4，16 字节）。
fn bc6h_checker_block() -> [u8; 16] {
    let mut value = 0u128;
    let mut pos = 0u32;
    let mut put = |bits_value: u32, width: u32| {
        let mask = (1u32 << width) - 1;
        value |= ((bits_value & mask) as u128) << pos;
        pos += width;
    };
    put(0b00011, 5); // mode 10 前缀
    // 端点 0：蓝色 (0,0,1023)；端点 1：红色 (1023,0,0)。
    for channel in 0..3 {
        put([0, 0, 1023][channel], 10);
    }
    for channel in 0..3 {
        put([1023, 0, 0][channel], 10);
    }
    for i in 0..16 {
        let x = i % 4;
        let y = i / 4;
        let index = if (x + y) % 2 == 1 { 15 } else { 0 };
        put(index, if i == 0 { 3 } else { 4 });
    }
    assert_eq!(pos, 128);
    value.to_le_bytes()
}

/// 8×8 的 BC6H 块序列（4 个相同块平铺）。
fn bc6h_checker_blocks() -> Vec<u8> {
    bc6h_checker_block().repeat(4)
}

/// 按 BC6H mode 10 端点独立计算期望 RGBA8（HDR 钳制到 8 位）。
fn bc6h_expected_rgba() -> Vec<u8> {
    let mut rgba = Vec::new();
    for y in 0..8 {
        for x in 0..8 {
            rgba.extend_from_slice(if (x + y) % 2 == 0 {
                &[0, 0, 255, 255]
            } else {
                &[255, 0, 0, 255]
            });
        }
    }
    rgba
}

/// ARM astc-encoder 官方 8×8 sRGB 参考块（多分区 + 双权重/端点量化）。
const ASTC_REFERENCE_BLOCK_HEX: &str = "448d2465ddeab18370a04480a89366cc";

/// 官方参考解压器对该块的 RGBA8 输出（按 4 种颜色压缩为 64 个像素索引）。
const ASTC_REFERENCE_PIXELS: &str =
    "0011332210012331011022300101321101112211101120110101211123332222";

/// 解析官方参考块字节。
fn astc_reference_block() -> Vec<u8> {
    (0..16)
        .map(|i| u8::from_str_radix(&ASTC_REFERENCE_BLOCK_HEX[i * 2..i * 2 + 2], 16).unwrap())
        .collect()
}

/// 按官方参考输出还原 8×8 期望 RGBA8（与库实现无关）。
fn astc_reference_rgba() -> Vec<u8> {
    const PALETTE: [[u8; 4]; 4] = [
        [182, 182, 182, 109],
        [109, 109, 109, 109],
        [103, 124, 62, 182],
        [182, 219, 109, 109],
    ];
    assert_eq!(ASTC_REFERENCE_PIXELS.len(), 64);
    let mut rgba = Vec::with_capacity(256);
    for ch in ASTC_REFERENCE_PIXELS.bytes() {
        rgba.extend_from_slice(&PALETTE[(ch - b'0') as usize]);
    }
    rgba
}

/// ARM astc-encoder 官方 HDR 8×8 参考块（SFLOAT profile，HDR RGBA 端点格式 15）。
const ASTC_HDR_REFERENCE_BLOCK_HEX: &str = "44e3c13e1004bf5c11fb6ffe7fbfbf7f";

/// 官方 HDR 参考解压器对该块的 RGBA8 输出（按 6 种颜色压缩为 64 个像素索引）。
const ASTC_HDR_REFERENCE_PIXELS: &str =
    "0111111112111111101111113411111131111114111111152112111111111011";

/// 解析 HDR 参考块字节。
fn astc_hdr_reference_block() -> Vec<u8> {
    (0..16)
        .map(|i| u8::from_str_radix(&ASTC_HDR_REFERENCE_BLOCK_HEX[i * 2..i * 2 + 2], 16).unwrap())
        .collect()
}

/// 按官方 HDR 参考输出还原 8×8 期望 RGBA8（与库实现无关）。
fn astc_hdr_reference_rgba() -> Vec<u8> {
    const PALETTE: [[u8; 4]; 6] = [
        [255, 255, 44, 115],
        [255, 255, 255, 113],
        [255, 255, 60, 115],
        [255, 255, 132, 114],
        [255, 255, 185, 114],
        [255, 255, 83, 114],
    ];
    assert_eq!(ASTC_HDR_REFERENCE_PIXELS.len(), 64);
    let mut rgba = Vec::with_capacity(256);
    for ch in ASTC_HDR_REFERENCE_PIXELS.bytes() {
        rgba.extend_from_slice(&PALETTE[(ch - b'0') as usize]);
    }
    rgba
}

/// 内置十三款纹理样本（末六款由 `encode_rgba8` 现场编码）。
fn samples() -> Vec<Sample> {
    let rgba = checkerboard_rgba();
    let mut out = vec![
        Sample::new(
            "RGBA8 / ZLIB",
            Ktx2Format::R8G8B8A8Unorm,
            Ktx2Supercompression::Zlib,
            &rgba,
            rgba.clone(),
        ),
        Sample::new(
            "BC1 / ZSTD",
            Ktx2Format::Bc1RgbUnorm,
            Ktx2Supercompression::Zstandard,
            &bc1_checker_block(),
            bc1_expected_rgba(),
        ),
        Sample::new(
            "ETC2 RGBA8",
            Ktx2Format::Etc2RgbA8Unorm,
            Ktx2Supercompression::None,
            &etc2_rgba8_block(),
            etc2_expected_rgba(),
        ),
        Sample::new(
            "BC7 / ZLIB",
            Ktx2Format::Bc7Unorm,
            Ktx2Supercompression::Zlib,
            &bc7_checker_blocks(),
            bc7_expected_rgba(),
        ),
        Sample::new(
            "BC6H / ZSTD",
            Ktx2Format::Bc6hUfloat,
            Ktx2Supercompression::Zstandard,
            &bc6h_checker_blocks(),
            bc6h_expected_rgba(),
        ),
        Sample::new(
            "ASTC / ZLIB",
            Ktx2Format::Astc8x8Unorm,
            Ktx2Supercompression::Zlib,
            &astc_reference_block(),
            astc_reference_rgba(),
        ),
        Sample::new(
            "ASTC HDR / ZSTD",
            Ktx2Format::AstcHdr(8, 8),
            Ktx2Supercompression::Zstandard,
            &astc_hdr_reference_block(),
            astc_hdr_reference_rgba(),
        ),
    ];

    // 现场编码闭环：RGBA8 → BC3 + ZSTD → KTX2 → 解码校验后参与渲染。
    let encoded = encode_rgba8(
        &Ktx2Image {
            width: 8,
            height: 8,
            rgba: rgba.clone(),
        },
        Ktx2EncodeFormat::Bc3,
        Ktx2EncodeOptions::default().supercompression(Ktx2Supercompression::Zstandard),
    )
    .expect("编码内置 BC3 KTX2");
    let decoded = Ktx2Reader::from_bytes(encoded.clone())
        .expect("解析编码 KTX2")
        .rgba8_preview()
        .expect("解码编码 KTX2");
    assert_eq!(decoded.rgba.len(), rgba.len());
    for (a, b) in decoded.rgba.chunks_exact(4).zip(rgba.chunks_exact(4)) {
        assert_eq!(a[3], b[3], "BC3 alpha 应逐像素精确");
        for c in 0..3 {
            assert!(a[c].abs_diff(b[c]) <= 12, "BC3 色差应可控");
        }
    }
    out.push(Sample {
        name: "Encode→BC3 / ZSTD",
        format: Ktx2EncodeFormat::Bc3.label(),
        supercompression: Ktx2Supercompression::Zstandard.label(),
        ktx2: encoded,
    });

    // 现场编码 BC7：RGBA8 → BC7 + ZLIB → KTX2 → 解码校验（棋盘两色均应精确重建）。
    let bc7 = encode_rgba8(
        &Ktx2Image {
            width: 8,
            height: 8,
            rgba: rgba.clone(),
        },
        Ktx2EncodeFormat::Bc7,
        Ktx2EncodeOptions::default().supercompression(Ktx2Supercompression::Zlib),
    )
    .expect("编码 BC7");
    let bc7_decoded = Ktx2Reader::from_bytes(bc7.clone())
        .expect("解析 BC7 KTX2")
        .rgba8_preview()
        .expect("解码 BC7 KTX2");
    for (a, b) in bc7_decoded.rgba.chunks_exact(4).zip(rgba.chunks_exact(4)) {
        for c in 0..4 {
            assert!(a[c].abs_diff(b[c]) <= 2, "BC7 色差应可控");
        }
    }
    out.push(Sample {
        name: "Encode→BC7 / ZLIB",
        format: Ktx2EncodeFormat::Bc7.label(),
        supercompression: Ktx2Supercompression::Zlib.label(),
        ktx2: bc7,
    });

    // 现场编码 ASTC 4×4：RGBA8 → ASTC + ZSTD → KTX2 → 解码校验。
    let astc = encode_rgba8(
        &Ktx2Image {
            width: 8,
            height: 8,
            rgba: rgba.clone(),
        },
        Ktx2EncodeFormat::Astc4x4,
        Ktx2EncodeOptions::default().supercompression(Ktx2Supercompression::Zstandard),
    )
    .expect("编码 ASTC 4×4");
    let astc_decoded = Ktx2Reader::from_bytes(astc.clone())
        .expect("解析 ASTC KTX2")
        .rgba8_preview()
        .expect("解码 ASTC KTX2");
    for (a, b) in astc_decoded.rgba.chunks_exact(4).zip(rgba.chunks_exact(4)) {
        for c in 0..4 {
            assert!(a[c].abs_diff(b[c]) <= 2, "ASTC 4×4 色差应可控");
        }
    }
    out.push(Sample {
        name: "Encode→ASTC 4×4 / ZSTD",
        format: Ktx2EncodeFormat::Astc4x4.label(),
        supercompression: Ktx2Supercompression::Zstandard.label(),
        ktx2: astc,
    });

    // 现场编码非 4×4 的 ASTC 6×6：8×8 棋盘需按块宽高裁剪并对越界纹素做均值填充。
    let astc66 = encode_rgba8(
        &Ktx2Image {
            width: 8,
            height: 8,
            rgba: rgba.clone(),
        },
        Ktx2EncodeFormat::Astc6x6,
        Ktx2EncodeOptions::default().supercompression(Ktx2Supercompression::Zlib),
    )
    .expect("编码 ASTC 6×6");
    let astc66_decoded = Ktx2Reader::from_bytes(astc66.clone())
        .expect("解析 ASTC 6×6 KTX2")
        .rgba8_preview()
        .expect("解码 ASTC 6×6 KTX2");
    assert_eq!(astc66_decoded.rgba.len(), 8 * 8 * 4);
    assert!(astc66_decoded.rgba.chunks_exact(4).all(|p| p[3] == 255));
    out.push(Sample {
        name: "Encode→ASTC 6×6 / ZLIB",
        format: Ktx2EncodeFormat::Astc6x6.label(),
        supercompression: Ktx2Supercompression::Zlib.label(),
        ktx2: astc66,
    });

    // 现场编码 BC6H SF16：HDR 半浮点端点经整数反量化域拟合。
    let bc6h = encode_rgba8(
        &Ktx2Image {
            width: 8,
            height: 8,
            rgba: rgba.clone(),
        },
        Ktx2EncodeFormat::Bc6hSfloat,
        Ktx2EncodeOptions::default().supercompression(Ktx2Supercompression::Zlib),
    )
    .expect("编码 BC6H SF16");
    let bc6h_decoded = Ktx2Reader::from_bytes(bc6h.clone())
        .expect("解析 BC6H SF16 KTX2")
        .rgba8_preview()
        .expect("解码 BC6H SF16 KTX2");
    assert_eq!(bc6h_decoded.rgba.len(), 8 * 8 * 4);
    assert!(bc6h_decoded.rgba.chunks_exact(4).all(|p| p[3] == 255));
    out.push(Sample {
        name: "Encode→BC6H SF16 / ZLIB",
        format: Ktx2EncodeFormat::Bc6hSfloat.label(),
        supercompression: Ktx2Supercompression::Zlib.label(),
        ktx2: bc6h,
    });

    // 现场编码 ASTC 6×6 HDR：F16 常量色 / 格式 14 LNS 端点确定性写出。
    let astc_hdr = encode_rgba8(
        &Ktx2Image {
            width: 8,
            height: 8,
            rgba,
        },
        Ktx2EncodeFormat::AstcHdr6x6,
        Ktx2EncodeOptions::default().supercompression(Ktx2Supercompression::Zlib),
    )
    .expect("编码 ASTC 6×6 HDR");
    let astc_hdr_decoded = Ktx2Reader::from_bytes(astc_hdr.clone())
        .expect("解析 ASTC 6×6 HDR KTX2")
        .rgba8_preview()
        .expect("解码 ASTC 6×6 HDR KTX2");
    assert_eq!(astc_hdr_decoded.rgba.len(), 8 * 8 * 4);
    assert!(astc_hdr_decoded.rgba.chunks_exact(4).all(|p| p[3] == 255));
    out.push(Sample {
        name: "Encode→ASTC 6×6 HDR / ZLIB",
        format: Ktx2EncodeFormat::AstcHdr6x6.label(),
        supercompression: Ktx2Supercompression::Zlib.label(),
        ktx2: astc_hdr,
    });
    out
}

/// 示例共享状态。
struct DemoState {
    samples: Vec<Sample>,
    text: SdfText,
    selected: usize,
    started: Option<Instant>,
    frozen_t: f32,
    paused: bool,
    drawn: usize,
    /// 最近一次解码的像素，用于自检。
    last_rgba: Vec<u8>,
}

impl DemoState {
    fn new() -> Self {
        let font = Rc::new(SdfFont::from_bytes(FONT_REGULAR, 0).expect("解析内置字体"));
        let chars = "KTX2RGBABCSDEETCZLIBZSTDNONEUFH60123456789·×/-:()|. ";
        let atlas = SdfAtlas::new(font, 36, 6, chars).expect("构建预览字体图集");
        let mut state = Self {
            samples: samples(),
            text: SdfText::new(atlas),
            selected: 0,
            started: None,
            frozen_t: 0.0,
            paused: false,
            drawn: 0,
            last_rgba: Vec::new(),
        };
        state.decode_selected();
        state
    }

    /// 解码当前纹理并缓存像素。
    fn decode_selected(&mut self) {
        let tex = Ktx2Reader::from_bytes(self.samples[self.selected].ktx2.clone())
            .expect("解析内置 KTX2");
        self.last_rgba = tex.rgba8_preview().expect("解码内置 KTX2").rgba;
    }

    fn time(&mut self) -> f32 {
        if self.paused {
            return self.frozen_t;
        }
        let t = self.started.map_or(0.0, |s| s.elapsed().as_secs_f32());
        self.frozen_t = t;
        t
    }

    fn select(&mut self, index: usize) {
        self.selected = index;
        self.decode_selected();
    }

    /// 生成 HUD 文本段。
    fn spans(&mut self) -> Vec<TextSpan> {
        let t = self.time();
        let sample = &self.samples[self.selected];
        let headline = format!("KTX2 · {} / {}", sample.name, self.selected + 1);
        let detail = format!(
            "{} · {}x{} · {} B · SUPERCOMPRESSION {}",
            sample.format,
            8,
            8,
            sample.ktx2.len(),
            sample.supercompression
        );
        vec![
            TextSpan::new(
                "KTX2 COMPRESSED TEXTURE",
                0.0,
                12.0,
                14.0,
                [28, 42, 78, 255],
            )
            .align(TextAlign::Center, Some(CANVAS_WIDTH as f32)),
            TextSpan::new(&headline, 0.0, 28.0, 24.0, [240, 246, 255, 255])
                .align(TextAlign::Center, Some(CANVAS_WIDTH as f32)),
            TextSpan::new(&detail, 0.0, 56.0, 12.0, [110, 232, 255, 255])
                .align(TextAlign::Center, Some(CANVAS_WIDTH as f32)),
            TextSpan::new(
                "DECODED RGBA8 -> ATLAS -> SPRITEBATCH",
                0.0,
                262.0,
                12.0,
                [164, 178, 210, 255],
            )
            .align(TextAlign::Center, Some(CANVAS_WIDTH as f32)),
            TextSpan::new(
                &format!(
                    "SCALE {:.2} · SPRITES {}",
                    1.0 + 0.06 * (t * 1.4).sin(),
                    self.drawn
                ),
                0.0,
                284.0,
                11.0,
                [128, 146, 186, 255],
            )
            .align(TextAlign::Center, Some(CANVAS_WIDTH as f32)),
        ]
    }
}

/// 示例主视图。
struct Ktx2Demo {
    focus: FocusHandle,
    state: Rc<RefCell<DemoState>>,
}

impl Render for Ktx2Demo {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = SharedString::from("rgpui-render · KTX2 压缩纹理");
        let state = self.state.borrow();
        let selected = state.selected;
        let paused = state.paused;
        let total = state.samples.len();
        let rgba_len = state.last_rgba.len();
        drop(state);

        div()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .p_5()
            .bg(rgb(0x070a16))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {
                let key = event.keystroke.key.as_str();
                let mut state = this.state.borrow_mut();
                let count = state.samples.len();
                match key {
                    "right" => {
                        let next = (state.selected + 1) % count;
                        state.select(next);
                    }
                    "left" => {
                        let next = (state.selected + count - 1) % count;
                        state.select(next);
                    }
                    "space" => {
                        state.paused = !state.paused;
                        let _ = state.time();
                    }
                    "r" => {
                        state.paused = false;
                        state.started = Some(Instant::now());
                        state.select(0);
                    }
                    _ => {}
                }
                cx.notify();
                cx.stop_propagation();
            }))
            .child(
                div()
                    .text_lg()
                    .text_color(rgb(0xf4f6ff))
                    .child(title),
            )
            .child(
                Ktx2Canvas {
                    state: Rc::clone(&self.state),
                    style: StyleRefinement::default(),
                }
                .w(px(CANVAS_WIDTH as f32))
                .h(px(CANVAS_HEIGHT as f32))
                .rounded(px(12.0))
                .overflow_hidden(),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0x9aa4bf))
                    .child(format!(
                        "样本 {}/{} · {} · 解码 RGBA8 {} B · 纹理 8×8 放大显示",
                        selected + 1,
                        total,
                        if paused { "已暂停" } else { "播放中" },
                        rgba_len
                    )),
            )
            .child(
                div().text_xs().text_color(rgb(0x6d7a9c)).child(
                    "←/→ 切换纹理 · 空格 暂停 · R 重置 | RGBA8 编码 → KTX2 → ZLIB/ZSTD → BC1/BC3/BC6H/BC7/ETC2/ASTC/ASTC HDR 解码 → GPU 实例化",
                ),
            )
    }
}

/// 自定义画布：把 KTX2 解码 RGBA8 转为图集并提交精灵批，叠加 SDF 文本 HUD。
struct Ktx2Canvas {
    state: Rc<RefCell<DemoState>>,
    style: StyleRefinement,
}

impl Element for Ktx2Canvas {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.refine(&self.style);
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        _cx: &mut App,
    ) {
        let mut state = self.state.borrow_mut();
        if state.started.is_none() {
            state.started = Some(Instant::now());
        }
        let spans = state.spans();
        let t = state.time();
        let scale = 1.0 + 0.06 * (t * 1.4).sin();
        let atlas = Atlas::from_rgba(8, 8, state.last_rgba.clone()).expect("RGBA8 转图集");
        let mut batch = SpriteBatch::new(CANVAS_WIDTH, CANVAS_HEIGHT);
        let region = AtlasRegion {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
        };
        batch.push(
            Sprite::new(region)
                .position(CANVAS_WIDTH as f32 * 0.5, 158.0)
                .size(8.0, 8.0)
                .scale(24.0 * scale, 24.0 * scale),
        );
        let camera = Camera2D::new(
            [CANVAS_WIDTH as f32 * 0.5, CANVAS_HEIGHT as f32 * 0.5],
            1.0,
            0.0,
        );
        let clip = ClipRect {
            x: 0,
            y: 0,
            width: CANVAS_WIDTH,
            height: CANVAS_HEIGHT,
        };
        state.drawn = paint_batch(
            window,
            bounds,
            &atlas,
            &batch,
            camera,
            Some(clip),
            Some(rgpui::Hsla::from(rgba(0x090e1eff))),
        )
        .unwrap_or(0);
        let _ = state
            .text
            .paint_spans(window, bounds, &spans, camera, Some(clip));
        window.request_animation_frame();
    }
}

impl IntoElement for Ktx2Canvas {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Styled for Ktx2Canvas {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

fn main() {
    let state = Rc::new(RefCell::new(DemoState::new()));
    rgpui_platform::application().run(move |cx| {
        cx.open_window(
            WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some(SharedString::from("rgpui-render · KTX2 压缩纹理")),
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(760.0), px(620.0)),
                    cx,
                ))),
                ..Default::default()
            },
            |_window, cx| {
                cx.new(|cx| Ktx2Demo {
                    focus: cx.focus_handle(),
                    state: Rc::clone(&state),
                })
            },
        )
        .unwrap();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_samples_decode_deterministically() {
        let a = DemoState::new();
        let b = DemoState::new();
        assert_eq!(a.samples.len(), 13);
        assert_eq!(a.last_rgba, b.last_rgba);
        assert_eq!(a.last_rgba.len(), 8 * 8 * 4);
        for sample in &a.samples {
            let tex = Ktx2Reader::from_bytes(sample.ktx2.clone()).unwrap();
            assert_eq!(tex.info().width, 8);
            assert_eq!(tex.info().height, 8);
            assert_eq!(tex.rgba8_preview().unwrap().rgba.len(), 8 * 8 * 4);
            assert!(tex.summary_lines().len() >= 2);
        }
    }

    #[test]
    fn switching_samples_decodes_alpha_and_formats() {
        let mut state = DemoState::new();
        assert_eq!(state.last_rgba[3], 255); // RGBA8 / ZLIB
        state.select(1);
        assert_eq!(state.last_rgba[3], 255); // BC1 / ZSTD
        state.select(2);
        assert_eq!(state.last_rgba[3], 128); // ETC2 RGBA8 / EAC alpha
        assert_eq!(&state.last_rgba[0..4], &[255, 2, 2, 128]);
        assert_eq!(&state.last_rgba[2 * 4..2 * 4 + 4], &[2, 255, 2, 128]);
        state.select(3);
        assert_eq!(state.last_rgba[3], 255); // BC7 / ZLIB
        assert_eq!(&state.last_rgba[0..4], &[255, 1, 1, 255]);
        assert_eq!(&state.last_rgba[4..8], &[1, 1, 255, 255]);
        state.select(4);
        assert_eq!(state.last_rgba[3], 255); // BC6H / ZSTD
        assert_eq!(&state.last_rgba[0..4], &[0, 0, 255, 255]);
        assert_eq!(&state.last_rgba[4..8], &[255, 0, 0, 255]);
        state.select(5);
        assert_eq!(state.last_rgba[3], 109); // ASTC / ZLIB 官方参考块
        assert_eq!(&state.last_rgba[0..4], &[182, 182, 182, 109]);
        assert_eq!(&state.last_rgba[252..256], &[103, 124, 62, 182]);
        state.select(6);
        assert_eq!(state.last_rgba[3], 115); // ASTC HDR / ZSTD 官方参考块
        assert_eq!(&state.last_rgba[0..4], &[255, 255, 44, 115]);
        assert_eq!(&state.last_rgba[252..256], &[255, 255, 255, 113]);
        state.select(7);
        assert_eq!(state.last_rgba[3], 255); // Encode→BC3 / ZSTD
        assert!(state.last_rgba[0].abs_diff(40) <= 12);
        assert!(state.last_rgba[1].abs_diff(210) <= 12);
        assert!(state.last_rgba[2].abs_diff(240) <= 12);
        state.select(8);
        assert!(state.last_rgba[3] >= 254); // Encode→BC7 / ZLIB（P 位共享导致 1/255 权衡）
        assert!(state.last_rgba[0].abs_diff(40) <= 2);
        assert!(state.last_rgba[1].abs_diff(210) <= 2);
        assert!(state.last_rgba[2].abs_diff(240) <= 2);
        state.select(9);
        assert_eq!(state.last_rgba[3], 255); // Encode→ASTC 4×4 / ZSTD
        assert!(state.last_rgba[0].abs_diff(40) <= 2);
        assert!(state.last_rgba[1].abs_diff(210) <= 2);
        assert!(state.last_rgba[2].abs_diff(240) <= 2);
        state.select(10);
        assert_eq!(state.last_rgba[3], 255); // Encode→ASTC 6×6 / ZLIB
        state.select(11);
        assert_eq!(state.last_rgba[3], 255); // Encode→BC6H SF16 / ZLIB
        assert!(state.last_rgba[0].abs_diff(40) <= 12);
        assert!(state.last_rgba[1].abs_diff(210) <= 12);
        assert!(state.last_rgba[2].abs_diff(240) <= 12);
        state.select(12);
        assert_eq!(state.last_rgba[3], 255); // Encode→ASTC 6×6 HDR / ZLIB
    }
}
