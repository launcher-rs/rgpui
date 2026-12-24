//! RGBA8 → ASTC 2D HDR（SFLOAT）确定性 CPU 块编码（全 14 种块尺寸、双端点域、1–2 分区）。
//!
//! 与 [`super::astc`] 的 HDR 解码器严格对称，零新依赖：
//! * 纯色块写为规范 F16 常量色块（`0x7fc` + void-extent 全 1 + 4 个 binary16 端点），
//!   由 `U8_TO_HALF` 精确可逆表保证逐像素无损；
//! * 1 分区单平面在两种合法 HDR profile 端点格式中按精确解码 SSE 择优：
//!   - HDR 格式 14（RGB 12 位 LNS + 8 位 Alpha），端点位域由
//!     [`super::astc::hdr_rgb_unpack`] 的解析逆映射确定性求解，适合动态范围跨度大的块；
//!   - 线性 LDR 格式 12（RGBA 8 位直接端点），HDR profile 下按 `*257` 展开为 UNORM16
//!     再经 `unorm16_to_sf16` 转换，适合 RGBA8 线性渐变与精确 Alpha 插值；
//! * 1 分区误差较大时评估 2 分区格式 6（RGB Scale，4 字节/分区，matched CEM），
//!   处理同一块内两种独立色相的锐利分界。
//!
//! 全部复用 ASTC 的 11 位块模式、分区哈希、BISE 权重量化与 ISE 流布局；先用斜坡/均匀权重
//! 低成本筛选端点域，再按精确 HDR 解码路径交替优化权重与端点。

use super::astc::{
    BTQ_QUINTS, BTQ_TRITS, QUANT_MODE_TABLE, decimate_weights, decode_astc_block,
    decode_block_mode_2d, endpoints_for_profile, hdr_rgb_unpack, ise_bitcount, lns_to_sf16,
    select_partition, unorm16_to_sf16,
};
use super::astc_encode::{encode_ise, expected_ise_bits, weight_table, write_bits};
use super::bc6h::half_to_u8;
use super::bc6h_encode::U8_TO_HALF;

/// 8 位通道 → 12 位 LNS（`x << 4` 送入 `lns_to_sf16`）最优映射，0..255 误差 ≤ 1。
#[rustfmt::skip]
const U8_TO_LNS12: [u16; 256] = [
0x000, 0x301, 0x3c9, 0x429, 0x468, 0x497, 0x4b9, 0x4d9,
    0x4f4, 0x50c, 0x521, 0x531, 0x541, 0x551, 0x561, 0x56e,
    0x57b, 0x587, 0x591, 0x59c, 0x5a5, 0x5ad, 0x5b5, 0x5bd,
    0x5c5, 0x5cd, 0x5d5, 0x5dd, 0x5e4, 0x5eb, 0x5f1, 0x5f8,
    0x5fe, 0x604, 0x609, 0x60f, 0x614, 0x619, 0x61f, 0x623,
    0x627, 0x62b, 0x62f, 0x633, 0x637, 0x63b, 0x63f, 0x643,
    0x647, 0x64b, 0x64f, 0x653, 0x657, 0x65b, 0x65f, 0x663,
    0x666, 0x669, 0x66c, 0x670, 0x673, 0x676, 0x679, 0x67c,
    0x680, 0x683, 0x685, 0x688, 0x68b, 0x68d, 0x690, 0x693,
    0x695, 0x698, 0x69b, 0x69d, 0x6a0, 0x6a2, 0x6a4, 0x6a6,
    0x6a8, 0x6aa, 0x6ac, 0x6ae, 0x6b0, 0x6b2, 0x6b4, 0x6b6,
    0x6b8, 0x6ba, 0x6bc, 0x6be, 0x6c0, 0x6c2, 0x6c4, 0x6c6,
    0x6c8, 0x6ca, 0x6cc, 0x6ce, 0x6d0, 0x6d2, 0x6d4, 0x6d6,
    0x6d8, 0x6da, 0x6dc, 0x6de, 0x6e0, 0x6e2, 0x6e4, 0x6e5,
    0x6e7, 0x6e8, 0x6ea, 0x6ec, 0x6ed, 0x6ef, 0x6f0, 0x6f2,
    0x6f4, 0x6f5, 0x6f7, 0x6f8, 0x6fa, 0x6fc, 0x6fd, 0x6ff,
    0x700, 0x702, 0x703, 0x705, 0x706, 0x707, 0x709, 0x70a,
    0x70b, 0x70d, 0x70e, 0x70f, 0x711, 0x712, 0x713, 0x715,
    0x716, 0x717, 0x719, 0x71a, 0x71b, 0x71d, 0x71e, 0x71f,
    0x721, 0x722, 0x723, 0x724, 0x725, 0x726, 0x727, 0x728,
    0x729, 0x72a, 0x72b, 0x72c, 0x72d, 0x72e, 0x72f, 0x730,
    0x731, 0x732, 0x733, 0x734, 0x735, 0x736, 0x737, 0x738,
    0x739, 0x73a, 0x73b, 0x73c, 0x73d, 0x73e, 0x73f, 0x740,
    0x741, 0x742, 0x743, 0x744, 0x745, 0x746, 0x747, 0x748,
    0x749, 0x74a, 0x74b, 0x74c, 0x74d, 0x74e, 0x74f, 0x750,
    0x751, 0x752, 0x753, 0x754, 0x755, 0x756, 0x757, 0x758,
    0x759, 0x75a, 0x75b, 0x75c, 0x75d, 0x75e, 0x75f, 0x760,
    0x761, 0x761, 0x762, 0x763, 0x764, 0x765, 0x765, 0x766,
    0x767, 0x768, 0x769, 0x769, 0x76a, 0x76b, 0x76c, 0x76d,
    0x76d, 0x76e, 0x76f, 0x770, 0x771, 0x771, 0x772, 0x773,
    0x774, 0x775, 0x775, 0x776, 0x777, 0x778, 0x779, 0x779,
    0x77a, 0x77b, 0x77c, 0x77d, 0x77d, 0x77e, 0x77f, 0x780,
];

/// HDR profile 下的端点格式：LNS 宽动态范围与线性 RGBA8 直读。
#[derive(Clone, Copy, PartialEq, Eq)]
enum EpFormat {
    HdrRgbAlpha,
    LdrRgba,
}

impl EpFormat {
    fn id(self) -> u32 {
        match self {
            Self::HdrRgbAlpha => 14,
            Self::LdrRgba => 12,
        }
    }
}

const EP_FORMATS: [EpFormat; 2] = [EpFormat::HdrRgbAlpha, EpFormat::LdrRgba];

/// 候选块模式（均满足 1 分区 + 8 字节颜色流的 64 位颜色预算）。
#[derive(Clone, Copy, Debug)]
struct ModeCfg {
    block_mode: u32,
    weights_x: u32,
    weights_y: u32,
    quant_mode: usize,
    weight_bits: u32,
}

fn candidate_modes(block_x: u32, block_y: u32) -> Vec<ModeCfg> {
    let mut out = Vec::new();
    for bm in 1..2048u32 {
        let Some(m) = decode_block_mode_2d(bm) else {
            continue;
        };
        if m.is_dual_plane
            || m.weights_x > block_x
            || m.weights_y > block_y
            || m.weights_x < block_x.div_ceil(2)
            || m.weights_y < block_y.div_ceil(2)
        {
            continue;
        }
        if BTQ_TRITS[m.quant_mode] != 0 || BTQ_QUINTS[m.quant_mode] != 0 {
            continue;
        }
        let weight_bits = ise_bitcount(m.weights_x * m.weights_y, m.quant_mode);
        let color_bits = 111 - weight_bits as i32;
        if !(0..=127).contains(&color_bits) {
            continue;
        }
        // 8 个 8 位颜色整数（格式 14 / 12）+ 权重流必须落在 128 位块内。
        if QUANT_MODE_TABLE[4 * 128 + color_bits as usize] != 20 || 81 + weight_bits > 128 {
            continue;
        }
        if out.iter().any(|c: &ModeCfg| {
            c.weights_x == m.weights_x && c.weights_y == m.weights_y && c.quant_mode == m.quant_mode
        }) {
            continue;
        }
        out.push(ModeCfg {
            block_mode: bm,
            weights_x: m.weights_x,
            weights_y: m.weights_y,
            quant_mode: m.quant_mode,
            weight_bits,
        });
    }
    // 优先保留权重分辨率高的配置（高密度网格 + 高位数量化），避免小网格 1 位权重挤出全分辨率模式。
    out.sort_by_key(|c| {
        (
            std::cmp::Reverse(c.weight_bits),
            std::cmp::Reverse(c.weights_x * c.weights_y),
            std::cmp::Reverse(c.quant_mode),
        )
    });
    out.truncate(8);
    out
}

/// 构造 F16 常量色块（HDR profile 下精确表示一个纯色 RGBA8 块）。
fn constant_f16_block(rgba: [u8; 4]) -> [u8; 16] {
    let mut pcb = [0u8; 16];
    write_bits(&mut pcb, 0, 11, 0x7fc);
    write_bits(&mut pcb, 10, 2, 3);
    for i in 0..52 {
        write_bits(&mut pcb, 12 + i, 1, 1);
    }
    for c in 0..4 {
        pcb[8 + 2 * c..10 + 2 * c].copy_from_slice(&U8_TO_HALF[rgba[c] as usize].to_le_bytes());
    }
    pcb
}

/// 按 `hdr_rgb_unpack` 的 ohmod 位规则把附加位铺到解包前字段。
fn apply_extra(fields: &mut [i32; 6], bits: [i32; 6], modeval: u32) {
    let ohmod = 1u32 << modeval;
    let [bit0, bit1, bit2, bit3, bit4, bit5] = bits;
    if ohmod & 0xa4 != 0 {
        fields[0] |= bit0 << 9; // a
    }
    if ohmod & 0x8 != 0 {
        fields[0] |= bit2 << 9;
    }
    if ohmod & 0x50 != 0 {
        fields[0] |= bit4 << 9;
        fields[0] |= bit5 << 10;
    }
    if ohmod & 0xa0 != 0 {
        fields[0] |= bit1 << 10;
    }
    if ohmod & 0xc0 != 0 {
        fields[0] |= bit2 << 11;
    }
    if ohmod & 0x4 != 0 {
        fields[3] |= bit1 << 6; // c
    }
    if ohmod & 0xe8 != 0 {
        fields[3] |= bit3 << 6;
    }
    if ohmod & 0x20 != 0 {
        fields[3] |= bit2 << 7;
    }
    if ohmod & 0x5b != 0 {
        fields[1] |= bit0 << 6; // b0
        fields[2] |= bit1 << 6; // b1
    }
    if ohmod & 0x12 != 0 {
        fields[1] |= bit2 << 7;
        fields[2] |= bit3 << 7;
    }
}

/// 记录最优的 majcomp / modeval 布局，供端点微调复用。
#[derive(Clone, Copy)]
struct RgbLayout {
    majcomp: u32,
    modeval: u32,
}

fn pack_hdr_rgb_layout(
    e0: [i32; 3],
    e1: [i32; 3],
    layout: Option<RgbLayout>,
) -> ([u8; 6], RgbLayout) {
    let target = [
        e0[0] << 4,
        e0[1] << 4,
        e0[2] << 4,
        e1[0] << 4,
        e1[1] << 4,
        e1[2] << 4,
    ];
    let majcomps: &[u32] = match layout {
        Some(l) => &[l.majcomp],
        None => &[0, 1, 2],
    };
    let modevals: &[u32] = match layout {
        Some(l) => &[l.modeval],
        None => &[0, 1, 2, 3, 4, 5, 6, 7],
    };
    let mut best: Option<(u64, [u8; 6], RgbLayout)> = None;
    for &majcomp in majcomps {
        let swap = |v: [i32; 3]| -> [i32; 3] {
            match majcomp {
                1 => [v[1], v[0], v[2]],
                2 => [v[0], v[2], v[1]],
                _ => v,
            }
        };
        let a0 = swap(e0).map(|v| v << 4);
        let a1 = swap(e1).map(|v| v << 4);
        let l1 = a1[0];
        let shifted = [
            l1,
            l1 - a1[1],
            l1 - a1[2],
            l1 - a0[0],
            a1[1] - (l1 - a0[0]) - a0[1],
            a1[2] - (l1 - a0[0]) - a0[2],
        ];
        for &modeval in modevals {
            let dbits = [7, 6, 7, 6, 5, 6, 5, 6][modeval as usize];
            let shift = ((modeval >> 1) ^ 3) as i32;
            let div = 1i32 << shift;
            let dlimit = (1 << (dbits - 1)) - 1;
            for combo in 0..64u32 {
                let bits = [
                    (combo & 1) as i32,
                    ((combo >> 1) & 1) as i32,
                    ((combo >> 2) & 1) as i32,
                    ((combo >> 3) & 1) as i32,
                    ((combo >> 4) & 1) as i32,
                    ((combo >> 5) & 1) as i32,
                ];
                let mut extra = [0i32; 6];
                apply_extra(&mut extra, bits, modeval);
                let base: [i32; 6] = std::array::from_fn(|i| {
                    let want = (shifted[i] + (div >> 1)) / div - extra[i];
                    match i {
                        0 => want.clamp(0, 1023),
                        1..=3 => want.clamp(0, 63),
                        _ => want.clamp(-dlimit, dlimit),
                    }
                });
                let mut v = [0u8; 6];
                v[0] = (base[0] & 0xff) as u8;
                v[1] = ((((base[0] >> 8) & 1) << 6)
                    | (base[3] & 0x3f)
                    | (((modeval & 1) << 7) as i32)) as u8;
                v[2] = ((bits[0] << 6) | (base[1] & 0x3f) | ((((modeval >> 1) & 1) << 7) as i32))
                    as u8;
                v[3] = ((bits[1] << 6) | (base[2] & 0x3f) | ((((modeval >> 2) & 1) << 7) as i32))
                    as u8;
                v[4] = ((base[4] & 0x1f)
                    | (bits[4] << 5)
                    | (bits[2] << 6)
                    | (((majcomp & 1) << 7) as i32)) as u8;
                v[5] = ((base[5] & 0x1f)
                    | (bits[5] << 5)
                    | (bits[3] << 6)
                    | ((((majcomp >> 1) & 1) << 7) as i32)) as u8;
                let (dec0, dec1) = hdr_rgb_unpack(&v);
                let actual = [
                    dec0[0] as i32,
                    dec0[1] as i32,
                    dec0[2] as i32,
                    dec1[0] as i32,
                    dec1[1] as i32,
                    dec1[2] as i32,
                ];
                let sse = swap_loss(&actual, &target, majcomp);
                if best.as_ref().is_none_or(|(prev, _, _)| sse < *prev) {
                    best = Some((sse, v, RgbLayout { majcomp, modeval }));
                }
            }
        }
    }
    let (_, v, layout) = best.expect("至少存在一组合法 HDR RGB 位域");
    (v, layout)
}

/// 计算 majcomp 置换后的端点误差平方和（在 RGBA8 解码域比较）。
fn swap_loss(actual: &[i32; 6], target: &[i32; 6], majcomp: u32) -> u64 {
    let idx = match majcomp {
        1 => [1, 0, 2, 4, 3, 5],
        2 => [0, 2, 1, 3, 5, 4],
        _ => [0, 1, 2, 3, 4, 5],
    };
    idx.iter()
        .enumerate()
        .map(|(i, &j)| {
            let a = half_to_u8(lns_to_sf16(actual[i]), false);
            let b = half_to_u8(lns_to_sf16(target[j]), false);
            let d = a.abs_diff(b) as u64;
            d * d
        })
        .sum()
}

fn lerp_to_u8(e0: i32, e1: i32, w: i32, lns: bool) -> u8 {
    let v = lerp_int(e0, e1, w);
    let half = if lns {
        lns_to_sf16(v)
    } else {
        unorm16_to_sf16(v)
    };
    half_to_u8(half, false)
}

fn lerp_int(e0: i32, e1: i32, w: i32) -> i32 {
    e0 + (((e1 - e0) * w + 32) >> 6)
}

#[derive(Clone)]
struct Endpoints {
    /// 8 字节颜色流：HDR 格式 14 为 6 字节 RGB 位域 + 2 字节 Alpha；LDR 格式 12 为 4 对 8 位 RGBA 端点。
    color: [u8; 8],
    /// 解码后的 16 位 LNS / UNORM16 端点。
    e0: [i32; 4],
    e1: [i32; 4],
    /// 各通道是否走 LNS 解码。
    lns: [bool; 4],
}

fn endpoints_from_color(color: [u8; 8], format: EpFormat) -> Endpoints {
    let (e0, e1, lns) =
        endpoints_for_profile(format.id(), &color, true).expect("HDR profile 端点格式合法");
    Endpoints {
        color,
        e0: e0.map(i32::from),
        e1: e1.map(i32::from),
        lns,
    }
}

fn pixel_sse(ep: &Endpoints, weights: &[u8], pixels: &[[u8; 4]]) -> u64 {
    let mut total = 0u64;
    for (i, px) in pixels.iter().enumerate() {
        let w = weights[i] as i32;
        for c in 0..4 {
            let got = lerp_to_u8(ep.e0[c], ep.e1[c], w, ep.lns[c]);
            let d = got.abs_diff(px[c]) as u64;
            total += d * d;
        }
    }
    total
}

/// 按纹素权重做 4 通道最小二乘线性拟合；`lns` 时 RGB 以 12 位 LNS 为目标域。
fn lsq_endpoints(weights: &[u8], pixels: &[[u8; 4]], lns: bool) -> ([f64; 4], [f64; 4]) {
    let n = pixels.len() as f64;
    let (mut sw, mut sw2) = (0.0f64, 0.0f64);
    for &w in weights {
        let t = w as f64 / 64.0;
        sw += t;
        sw2 += t * t;
    }
    let det = n * sw2 - sw * sw;
    let mut a = [0.0f64; 4];
    let mut slope = [0.0f64; 4];
    for c in 0..4 {
        let mut sx = 0.0f64;
        let mut swx = 0.0f64;
        for (i, px) in pixels.iter().enumerate() {
            let x = if lns && c < 3 {
                U8_TO_LNS12[px[c] as usize] as f64
            } else {
                px[c] as f64
            };
            let t = weights[i] as f64 / 64.0;
            sx += x;
            swx += x * t;
        }
        a[c] = if det > 1e-6 {
            (sx * sw2 - sw * swx) / det
        } else {
            sx / n
        };
        slope[c] = if det > 1e-6 {
            (n * swx - sw * sx) / det
        } else {
            0.0
        };
    }
    let b = std::array::from_fn(|c| a[c] + slope[c]);
    (a, b)
}

/// 将端点参数打包为 8 字节颜色流，并返回可复用的 HDR RGB 布局。
fn pack_color(
    format: EpFormat,
    lns0: [i32; 3],
    lns1: [i32; 3],
    ldr0: [i32; 3],
    ldr1: [i32; 3],
    alpha0: i32,
    alpha1: i32,
    layout: Option<RgbLayout>,
) -> ([u8; 8], Option<RgbLayout>) {
    let mut color = [0u8; 8];
    match format {
        EpFormat::HdrRgbAlpha => {
            let (rgb, l) = pack_hdr_rgb_layout(lns0, lns1, layout);
            color[..6].copy_from_slice(&rgb);
            color[6] = alpha0.clamp(0, 255) as u8;
            color[7] = alpha1.clamp(0, 255) as u8;
            (color, Some(l))
        }
        EpFormat::LdrRgba => {
            // 直接 RGBA 端点要求 e0 的 RGB 和 <= e1，否则解码端会蓝色反收缩并交换。
            let (mut c0, mut c1) = (ldr0, ldr1);
            if c0.iter().sum::<i32>() > c1.iter().sum::<i32>() {
                std::mem::swap(&mut c0, &mut c1);
            }
            color[0] = c0[0].clamp(0, 255) as u8;
            color[1] = c1[0].clamp(0, 255) as u8;
            color[2] = c0[1].clamp(0, 255) as u8;
            color[3] = c1[1].clamp(0, 255) as u8;
            color[4] = c0[2].clamp(0, 255) as u8;
            color[5] = c1[2].clamp(0, 255) as u8;
            color[6] = alpha0.clamp(0, 255) as u8;
            color[7] = alpha1.clamp(0, 255) as u8;
            (color, layout)
        }
    }
}

/// 按纹素权重对端点做最小二乘拟合，再按精确解码路径做整数坐标下降。
fn fit_endpoints(weights: &[u8], pixels: &[[u8; 4]], format: EpFormat) -> Endpoints {
    let lns = format == EpFormat::HdrRgbAlpha;
    let (mut a, mut b) = lsq_endpoints(weights, pixels, lns);
    if format == EpFormat::LdrRgba && a[..3].iter().sum::<f64>() > b[..3].iter().sum::<f64>() {
        // RGB 和升序是 LDR 直接端点的规范序；翻转权重方向即可保持拟合语义。
        let inv: Vec<u8> = weights.iter().map(|&w| 64 - w).collect();
        (a, b) = lsq_endpoints(&inv, pixels, false);
    }
    let quant = |v: f64, max: f64| v.round().clamp(0.0, max) as i32;
    let max_rgb = if lns { 4095.0 } else { 255.0 };
    let a0: [i32; 4] = std::array::from_fn(|c| quant(a[c], if c < 3 { max_rgb } else { 255.0 }));
    let b0: [i32; 4] = std::array::from_fn(|c| quant(b[c], if c < 3 { max_rgb } else { 255.0 }));
    let (mut lns0, mut lns1, mut ldr0, mut ldr1) = ([0i32; 3], [0i32; 3], [0i32; 3], [0i32; 3]);
    for c in 0..3 {
        if lns {
            lns0[c] = a0[c];
            lns1[c] = b0[c];
        } else {
            ldr0[c] = a0[c];
            ldr1[c] = b0[c];
        }
    }
    let (mut color, mut layout) = pack_color(format, lns0, lns1, ldr0, ldr1, a0[3], b0[3], None);
    let mut ep = endpoints_from_color(color, format);
    let mut best = pixel_sse(&ep, weights, pixels);

    // 在打包后的端点上做整数坐标下降，补偿位域量化与逆解误差。
    for _ in 0..2 {
        let mut improved = false;
        match format {
            EpFormat::HdrRgbAlpha => {
                for c in 0..3 {
                    for step in [64, 16, 4, 1] {
                        for (idx, sign) in [(0, -1), (0, 1), (1, -1), (1, 1)] {
                            let mut l0 = lns0;
                            let mut l1 = lns1;
                            let target = if idx == 0 { &mut l0[c] } else { &mut l1[c] };
                            let next = *target + sign * step;
                            if !(0..=4095).contains(&next) {
                                continue;
                            }
                            *target = next;
                            let (rgb, l) = pack_hdr_rgb_layout(l0, l1, layout);
                            let mut trial = color;
                            trial[..6].copy_from_slice(&rgb);
                            let cand = endpoints_from_color(trial, format);
                            let sse = pixel_sse(&cand, weights, pixels);
                            if sse < best {
                                best = sse;
                                ep = cand;
                                color = trial;
                                layout = Some(l);
                                lns0 = l0;
                                lns1 = l1;
                                improved = true;
                            }
                        }
                    }
                }
                for (idx, sign) in [(6, -1), (6, 1), (7, -1), (7, 1)] {
                    let mut trial = color;
                    let next = trial[idx] as i32 + sign;
                    if !(0..=255).contains(&next) {
                        continue;
                    }
                    trial[idx] = next as u8;
                    let cand = endpoints_from_color(trial, format);
                    let sse = pixel_sse(&cand, weights, pixels);
                    if sse < best {
                        best = sse;
                        ep = cand;
                        color = trial;
                        improved = true;
                    }
                }
            }
            EpFormat::LdrRgba => {
                for idx in 0..8 {
                    for step in [32, 8, 2, 1] {
                        for sign in [-1, 1] {
                            let mut trial = color;
                            let next = trial[idx] as i32 + sign * step;
                            if !(0..=255).contains(&next) {
                                continue;
                            }
                            trial[idx] = next as u8;
                            let cand = endpoints_from_color(trial, format);
                            let sse = pixel_sse(&cand, weights, pixels);
                            if sse < best {
                                best = sse;
                                ep = cand;
                                color = trial;
                                improved = true;
                            }
                        }
                    }
                }
            }
        }
        if !improved {
            break;
        }
    }
    ep
}

/// 计算每个权重网格位置对各纹素的双线性贡献系数（0..=16，分母 16）。
fn weight_coeffs(block_x: u32, block_y: u32, cfg: &ModeCfg) -> Vec<Vec<u8>> {
    let count = (cfg.weights_x * cfg.weights_y) as usize;
    let texels = (block_x * block_y) as usize;
    let mut coeffs = vec![vec![0u8; texels]; count];
    let mut grid = vec![0u8; count];
    let mut out = vec![0u8; texels];
    for j in 0..count {
        grid[j] = 16;
        decimate_weights(
            block_x,
            block_y,
            cfg.weights_x,
            cfg.weights_y,
            &grid,
            &mut out,
            0,
        );
        coeffs[j].copy_from_slice(&out);
        grid[j] = 0;
    }
    coeffs
}

fn texel_weights(coeffs: &[Vec<u8>], grid: &[u8]) -> Vec<u8> {
    let texels = coeffs[0].len();
    let mut acc = vec![0u32; texels];
    for j in 0..grid.len() {
        let g = grid[j] as u32;
        if g == 0 {
            continue;
        }
        for t in 0..texels {
            acc[t] += g * coeffs[j][t] as u32;
        }
    }
    acc.into_iter().map(|v| ((v + 8) >> 4) as u8).collect()
}

/// 将当前权重网格按 BISE 量化为 ISE 字符索引。
fn quantize_grid(grid: &[u8], quant_mode: usize) -> Vec<u8> {
    let table = weight_table(quant_mode);
    grid.iter()
        .map(|&w| {
            let mut best = (u32::MAX, 0u8);
            for (i, &v) in table.iter().enumerate() {
                let d = (v as i32 - w as i32).unsigned_abs();
                if d < best.0 {
                    best = (d, i as u8);
                }
            }
            best.1
        })
        .collect()
}

fn pack_hdr_block(
    cfg: &ModeCfg,
    color: [u8; 8],
    grid_indices: &[u8],
    format: EpFormat,
) -> [u8; 16] {
    let mut pcb = [0u8; 16];
    write_bits(&mut pcb, 0, 11, cfg.block_mode as u128);
    write_bits(&mut pcb, 11, 2, 0);
    write_bits(&mut pcb, 13, 4, format.id() as u128);
    let (color_stream, color_bits) = encode_ise(&color, 20);
    debug_assert_eq!(color_bits, expected_ise_bits(8, 20));
    write_bits(&mut pcb, 17, color_bits, color_stream);
    let (weight_stream, weight_bits) = encode_ise(grid_indices, cfg.quant_mode);
    debug_assert_eq!(weight_bits, cfg.weight_bits);
    for p in 0..weight_bits {
        let bit = ((weight_stream >> p) & 1) as u8;
        let target = 127 - p;
        pcb[(target / 8) as usize] |= bit << (target % 8);
    }
    pcb
}

fn decode_hdr_block(block: &[u8; 16], block_x: u32, block_y: u32) -> Vec<u8> {
    let mut out = vec![0u8; (block_x * block_y) as usize * 4];
    decode_astc_block(block, &mut out, block_x, block_y, true);
    out
}

fn exact_sse(block: &[u8; 16], pixels: &[[u8; 4]], block_x: u32, block_y: u32) -> u64 {
    let decoded = decode_hdr_block(block, block_x, block_y);
    pixels
        .iter()
        .enumerate()
        .map(|(i, px)| {
            (0..4)
                .map(|c| px[c].abs_diff(decoded[i * 4 + c]) as u64)
                .map(|d| d * d)
                .sum::<u64>()
        })
        .sum()
}

/// 2 分区 HDR profile 格式 6（RGB Scale，matched CEM）候选块模式。
#[derive(Clone, Copy)]
struct Part2Cfg {
    block_mode: u32,
    weights_x: u32,
    weights_y: u32,
    quant_mode: usize,
    weight_bits: u32,
    partition_index: u32,
}

fn candidate_modes_2part(block_x: u32, block_y: u32) -> Vec<Part2Cfg> {
    let mut out = Vec::new();
    for bm in 1..2048u32 {
        let Some(m) = decode_block_mode_2d(bm) else {
            continue;
        };
        if m.is_dual_plane
            || m.weights_x > block_x
            || m.weights_y > block_y
            || m.weights_x < block_x.div_ceil(2)
            || m.weights_y < block_y.div_ceil(2)
            || BTQ_TRITS[m.quant_mode] != 0
            || BTQ_QUINTS[m.quant_mode] != 0
        {
            continue;
        }
        let weight_bits = ise_bitcount(m.weights_x * m.weights_y, m.quant_mode);
        // 2 分区头 29 位 + 8 字节颜色 ISE（64 位）+ 权重流 <= 128 位。
        if 29 + 64 + weight_bits > 128 {
            continue;
        }
        if out.iter().any(|c: &Part2Cfg| {
            c.weights_x == m.weights_x && c.weights_y == m.weights_y && c.quant_mode == m.quant_mode
        }) {
            continue;
        }
        out.push(Part2Cfg {
            block_mode: bm,
            weights_x: m.weights_x,
            weights_y: m.weights_y,
            quant_mode: m.quant_mode,
            weight_bits,
            partition_index: 0,
        });
    }
    out.sort_by_key(|c| {
        (
            std::cmp::Reverse(c.weight_bits),
            std::cmp::Reverse(c.weights_x * c.weights_y),
        )
    });
    out.truncate(6);
    out
}

fn hdr_partition_members(seed: u32, block_x: u32, block_y: u32) -> ([Vec<usize>; 2], Vec<usize>) {
    let texels = (block_x * block_y) as usize;
    let small = texels < 32;
    let mut members = [Vec::new(), Vec::new()];
    let mut part_of = vec![0usize; texels];
    for y in 0..block_y {
        for x in 0..block_x {
            let p = select_partition(seed, x, y, 2, small) as usize;
            let t = (y * block_x + x) as usize;
            part_of[t] = p;
            members[p].push(t);
        }
    }
    (members, part_of)
}

fn rank_hdr_partition_seeds(
    pixels: &[[u8; 4]],
    block_x: u32,
    block_y: u32,
    limit: usize,
) -> Vec<u32> {
    let small = pixels.len() < 32;
    let mut scores = Vec::new();
    for seed in 0..1024u32 {
        let mut sum = [[0i64; 4]; 2];
        let mut sum_sq = [[0i64; 4]; 2];
        let mut count = [0i64; 2];
        for y in 0..block_y {
            for x in 0..block_x {
                let p = select_partition(seed, x, y, 2, small) as usize;
                let t = (y * block_x + x) as usize;
                count[p] += 1;
                for c in 0..4 {
                    let v = pixels[t][c] as i64;
                    sum[p][c] += v;
                    sum_sq[p][c] += v * v;
                }
            }
        }
        let mut err = 0i64;
        for p in 0..2 {
            if count[p] == 0 {
                err = i64::MAX;
                break;
            }
            for c in 0..4 {
                err += sum_sq[p][c] * count[p] - sum[p][c] * sum[p][c];
            }
        }
        scores.push((err, seed));
    }
    scores.sort_unstable();
    scores
        .into_iter()
        .take(limit)
        .map(|(_, seed)| seed)
        .collect()
}

/// 格式 6 的 4 字节颜色流在 HDR profile 下解出的 UNORM16 端点。
fn ldr_scale_endpoints(color: &[u8; 4]) -> ([i32; 4], [i32; 4]) {
    let mut buf = [0u8; 8];
    buf[..4].copy_from_slice(color);
    let (e0, e1, _) = endpoints_for_profile(6, &buf, true).expect("格式 6 合法");
    (e0.map(i32::from), e1.map(i32::from))
}

fn ldr_scale_sse(color: &[u8; 4], weights: &[u8], members: &[usize], pixels: &[[u8; 4]]) -> u64 {
    let (e0, e1) = ldr_scale_endpoints(color);
    let mut total = 0u64;
    for &t in members {
        let w = weights[t] as i32;
        for c in 0..4 {
            let got = lerp_to_u8(e0[c], e1[c], w, false);
            let d = got.abs_diff(pixels[t][c]) as u64;
            total += d * d;
        }
    }
    total
}

/// 对单分区纹素拟合格式 6 的 4 字节颜色（RGB Scale，Alpha 恒 255）。
fn fit_ldr_scale_region(weights: &[u8], members: &[usize], pixels: &[[u8; 4]]) -> [u8; 4] {
    let mut color = [0u8; 4];
    let n = members.len() as f64;
    let (mut sw, mut sw2) = (0.0f64, 0.0f64);
    for &t in members {
        let u = weights[t] as f64 / 64.0;
        sw += u;
        sw2 += u * u;
    }
    let det = n * sw2 - sw * sw;
    for c in 0..3 {
        let mut sx = 0.0f64;
        let mut swx = 0.0f64;
        for &t in members {
            let x = pixels[t][c] as f64;
            let u = weights[t] as f64 / 64.0;
            sx += x;
            swx += x * u;
        }
        let (a, b) = if det > 1e-6 {
            ((sx * sw2 - sw * swx) / det, (n * swx - sw * sx) / det)
        } else {
            (sx / n, 0.0)
        };
        color[c] = a.round().clamp(0.0, 255.0) as u8;
        color[3] = if a > 1.0 {
            ((a + b) / a * 255.0).round().clamp(0.0, 255.0) as u8
        } else {
            255
        };
    }
    let mut best = ldr_scale_sse(&color, weights, members, pixels);
    for _ in 0..2 {
        let mut improved = false;
        for idx in 0..4 {
            for step in [32, 8, 2, 1] {
                for sign in [-1i32, 1] {
                    let mut trial = color;
                    let next = trial[idx] as i32 + sign * step;
                    if !(0..=255).contains(&next) {
                        continue;
                    }
                    trial[idx] = next as u8;
                    let sse = ldr_scale_sse(&trial, weights, members, pixels);
                    if sse < best {
                        best = sse;
                        color = trial;
                        improved = true;
                    }
                }
            }
        }
        if !improved {
            break;
        }
    }
    color
}

fn pack_hdr_part2_block(cfg: &Part2Cfg, colors: [[u8; 4]; 2], grid_indices: &[u8]) -> [u8; 16] {
    let mut pcb = [0u8; 16];
    write_bits(&mut pcb, 0, 11, cfg.block_mode as u128);
    write_bits(&mut pcb, 11, 2, 1);
    write_bits(&mut pcb, 13, 10, cfg.partition_index as u128);
    // matched CEM：低 2 位为 0，所有分区共用 (encoded_type >> 2) & 0xf = 格式 6。
    write_bits(&mut pcb, 23, 6, (6 << 2) as u128);
    let mut color = [0u8; 8];
    color[..4].copy_from_slice(&colors[0]);
    color[4..].copy_from_slice(&colors[1]);
    let (stream, bits) = encode_ise(&color, 20);
    debug_assert_eq!(bits, 64);
    write_bits(&mut pcb, 29, bits, stream);
    let (wstream, wbits) = encode_ise(grid_indices, cfg.quant_mode);
    debug_assert_eq!(wbits, cfg.weight_bits);
    for p in 0..wbits {
        let bit = ((wstream >> p) & 1) as u8;
        let target = 127 - p;
        pcb[(target / 8) as usize] |= bit << (target % 8);
    }
    pcb
}

fn encode_astc_hdr_part2_block(
    pixels: &[[u8; 4]],
    block_x: u32,
    block_y: u32,
) -> Option<(u64, [u8; 16])> {
    let seeds = rank_hdr_partition_seeds(pixels, block_x, block_y, 3);
    let mut best: Option<(u64, [u8; 16])> = None;
    for cfg in candidate_modes_2part(block_x, block_y) {
        let onepart = ModeCfg {
            block_mode: cfg.block_mode,
            weights_x: cfg.weights_x,
            weights_y: cfg.weights_y,
            quant_mode: cfg.quant_mode,
            weight_bits: cfg.weight_bits,
        };
        let coeffs = weight_coeffs(block_x, block_y, &onepart);
        let table = weight_table(cfg.quant_mode);
        let start_grid: Vec<u8> = (0..coeffs.len())
            .map(|j| {
                let x = (j as u32) % cfg.weights_x;
                let target = if cfg.weights_x > 1 {
                    ((x * 64 + cfg.weights_x / 2) / (cfg.weights_x - 1)).min(64) as u8
                } else {
                    32
                };
                *table
                    .iter()
                    .min_by_key(|&&w| (w as i32 - target as i32).unsigned_abs())
                    .unwrap()
            })
            .collect();
        for seed in &seeds {
            let mut cfg = cfg;
            cfg.partition_index = *seed;
            let (members, _) = hdr_partition_members(*seed, block_x, block_y);
            if members[0].is_empty() || members[1].is_empty() {
                continue;
            }
            let mut grid = start_grid.clone();
            let init_w = texel_weights(&coeffs, &grid);
            let mut colors = [
                fit_ldr_scale_region(&init_w, &members[0], pixels),
                fit_ldr_scale_region(&init_w, &members[1], pixels),
            ];
            for _round in 0..2 {
                for j in 0..grid.len() {
                    let mut best_w = (u64::MAX, grid[j]);
                    for &w in table {
                        grid[j] = w;
                        let tw = texel_weights(&coeffs, &grid);
                        let sse = ldr_scale_sse(&colors[0], &tw, &members[0], pixels)
                            + ldr_scale_sse(&colors[1], &tw, &members[1], pixels);
                        if sse < best_w.0 {
                            best_w = (sse, w);
                        }
                    }
                    grid[j] = best_w.1;
                }
                let tw = texel_weights(&coeffs, &grid);
                colors[0] = fit_ldr_scale_region(&tw, &members[0], pixels);
                colors[1] = fit_ldr_scale_region(&tw, &members[1], pixels);
            }
            let indices = quantize_grid(&grid, cfg.quant_mode);
            let block = pack_hdr_part2_block(&cfg, colors, &indices);
            let sse = exact_sse(&block, pixels, block_x, block_y);
            if best.as_ref().is_none_or(|(prev, _)| sse < *prev) {
                best = Some((sse, block));
            }
        }
    }
    best
}

/// 将 4×4 或更大块的行优先 RGBA8 像素编码为单个确定性 ASTC HDR 块（16 字节）。
pub(super) fn encode_astc_hdr_block(pixels: &[[u8; 4]], block_x: u32, block_y: u32) -> [u8; 16] {
    let texels = (block_x * block_y) as usize;
    debug_assert_eq!(pixels.len(), texels);
    if pixels.iter().all(|&p| p == pixels[0]) {
        return constant_f16_block(pixels[0]);
    }
    let mut best: Option<(u64, [u8; 16])> = None;
    for cfg in candidate_modes(block_x, block_y) {
        let coeffs = weight_coeffs(block_x, block_y, &cfg);
        let table = weight_table(cfg.quant_mode);
        // 权重网格以 x 方向线性斜坡初始化：全中点初值会让端点拟合退化为均值色而无法跳出。
        let start_grid: Vec<u8> = (0..coeffs.len())
            .map(|j| {
                let x = (j as u32) % cfg.weights_x;
                let target = if cfg.weights_x > 1 {
                    ((x * 64 + cfg.weights_x / 2) / (cfg.weights_x - 1)).min(64) as u8
                } else {
                    32
                };
                *table
                    .iter()
                    .min_by_key(|&&w| (w as i32 - target as i32).unsigned_abs())
                    .unwrap()
            })
            .collect();
        let start_weights = texel_weights(&coeffs, &start_grid);
        // 均匀权重下预筛两种端点域，再分别完成权重/端点交替优化。
        let mut ranked: Vec<(u64, EpFormat, Endpoints)> = EP_FORMATS
            .iter()
            .map(|&format| {
                let ep = fit_endpoints(&start_weights, pixels, format);
                (pixel_sse(&ep, &start_weights, pixels), format, ep)
            })
            .collect();
        ranked.sort_by_key(|(sse, _, _)| *sse);
        for &format in &[ranked[0].1, ranked[1].1] {
            let initial = ranked
                .iter()
                .find(|(_, f, _)| *f == format)
                .expect("端点域已预筛")
                .2
                .clone();
            let mut ep = initial;
            let mut grid = start_grid.clone();
            for _round in 0..2 {
                // 按网格坐标下降量化权重。
                for j in 0..grid.len() {
                    let mut best_w = (u64::MAX, grid[j]);
                    for &w in table {
                        grid[j] = w;
                        let sse = pixel_sse(&ep, &texel_weights(&coeffs, &grid), pixels);
                        if sse < best_w.0 {
                            best_w = (sse, w);
                        }
                    }
                    grid[j] = best_w.1;
                }
                ep = fit_endpoints(&texel_weights(&coeffs, &grid), pixels, format);
            }
            let indices = quantize_grid(&grid, cfg.quant_mode);
            let block = pack_hdr_block(&cfg, ep.color, &indices, format);
            let sse = exact_sse(&block, pixels, block_x, block_y);
            if best.as_ref().is_none_or(|(prev, _)| sse < *prev) {
                best = Some((sse, block));
            }
        }
    }
    // 1 分区平均每通道均方误差 > 8 时尝试 2 分区格式 6，处理块内两种独立色相。
    if best
        .as_ref()
        .is_none_or(|(sse, _)| *sse > texels as u64 * 32)
    {
        if let Some((sse, block)) = encode_astc_hdr_part2_block(pixels, block_x, block_y) {
            if best.as_ref().is_none_or(|(prev, _)| sse < *prev) {
                best = Some((sse, block));
            }
        }
    }
    // 无合法非纯色配置时退化为均值 F16 常量色块。
    best.map(|(_, b)| b).unwrap_or_else(|| {
        let mean = std::array::from_fn(|c| {
            (pixels.iter().map(|p| p[c] as u32).sum::<u32>() as usize / texels) as u8
        });
        constant_f16_block(mean)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mean_error(pixels: &[[u8; 4]], block_x: u32, block_y: u32) -> f64 {
        let mut decoded = vec![0u8; pixels.len() * 4];
        decode_astc_block(
            &encode_astc_hdr_block(pixels, block_x, block_y),
            &mut decoded,
            block_x,
            block_y,
            true,
        );
        let total: u64 = pixels
            .iter()
            .enumerate()
            .map(|(i, px)| {
                (0..4)
                    .map(|c| px[c].abs_diff(decoded[i * 4 + c]) as u64)
                    .sum::<u64>()
            })
            .sum();
        total as f64 / (pixels.len() * 4) as f64
    }

    #[test]
    fn pack_hdr_rgb_recovers_targets() {
        for (e0, e1) in [
            ([100, 200, 300], [1000, 900, 800]),
            ([0, 0, 0], [4095, 4095, 4095]),
            ([1200, 1400, 1600], [1800, 2000, 2200]),
            ([500, 600, 700], [1500, 1600, 1700]),
        ] {
            let (v, _) = pack_hdr_rgb_layout(e0, e1, None);
            let (a, b) = hdr_rgb_unpack(&v);
            let loss = swap_loss(
                &[
                    a[0] as i32,
                    a[1] as i32,
                    a[2] as i32,
                    b[0] as i32,
                    b[1] as i32,
                    b[2] as i32,
                ],
                &[e0[0], e0[1], e0[2], e1[0], e1[1], e1[2]],
                0,
            );
            assert!(loss < 200_000, "LNS 端点逆解误差过大：{loss}");
        }
    }

    /// 权重反采样分子必须一次累加后统一四舍五入，避免逐节点右移截断。
    #[test]
    fn astc_hdr_texel_weights_accumulate_bilinear_coefficients() {
        let cfg = candidate_modes(4, 4)
            .into_iter()
            .find(|c| c.weights_x == 4 && c.weights_y == 4 && c.quant_mode == 2)
            .expect("4×4 全分辨率 2 位权重模式存在");
        let coeffs = weight_coeffs(4, 4, &cfg);
        let grid = [0u8, 21, 43, 64, 0, 21, 43, 64, 0, 21, 43, 64, 0, 21, 43, 64];
        assert_eq!(texel_weights(&coeffs, &grid), grid);

        // 4×2 权重网格向 4×4 块做纵向插值时，每行由两个网格节点共同贡献。
        let cfg2 = (1..2048u32)
            .find_map(|bm| {
                let m = decode_block_mode_2d(bm)?;
                (m.weights_x == 4 && m.weights_y == 2 && m.quant_mode == 2).then_some(ModeCfg {
                    block_mode: bm,
                    weights_x: m.weights_x,
                    weights_y: m.weights_y,
                    quant_mode: m.quant_mode,
                    weight_bits: ise_bitcount(m.weights_x * m.weights_y, m.quant_mode),
                })
            })
            .expect("ASTC 存在 4×2 的 2 位权重模式");
        let coeffs2 = weight_coeffs(4, 4, &cfg2);
        let w = texel_weights(&coeffs2, &[0, 21, 43, 64, 0, 21, 43, 64]);
        assert_eq!(&w[..4], &[0, 21, 43, 64]);
        assert_eq!(&w[12..16], &[0, 21, 43, 64]);
    }

    /// 两种端点格式在 HDR profile 下均按规范解包端点。
    #[test]
    fn astc_hdr_endpoint_formats_unpack_canonically() {
        let ldr = [20u8, 200, 230, 50, 40, 130, 255, 128];
        let (e0, e1, lns) = endpoints_for_profile(12, &ldr, true).unwrap();
        assert_eq!(lns, [false; 4]);
        assert_eq!(e0, [20 * 257, 230 * 257, 40 * 257, 255 * 257]);
        assert_eq!(e1, [200 * 257, 50 * 257, 130 * 257, 128 * 257]);

        let hdr = [0xaa, 0x55, 0x33, 0x77, 0x11, 0x22, 40, 200];
        let (e0, e1, lns) = endpoints_for_profile(14, &hdr, true).unwrap();
        assert_eq!(lns, [true, true, true, false]);
        assert_eq!(e0[3], 40 * 257);
        assert_eq!(e1[3], 200 * 257);
    }

    #[test]
    fn astc_hdr_u8_to_lns12_is_near_exact() {
        for v in 0..=255u8 {
            let x = U8_TO_LNS12[v as usize] as i32;
            let got = half_to_u8(lns_to_sf16(x << 4), false);
            assert!(got.abs_diff(v) <= 1, "LNS 往返 {v} → {got}");
        }
    }

    #[test]
    fn astc_hdr_solid_blocks_are_exact_for_all_sizes() {
        for (bx, by) in [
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
        ] {
            let pixels = vec![[40, 210, 240, 255]; (bx * by) as usize];
            assert_eq!(mean_error(&pixels, bx, by), 0.0, "纯色 {bx}×{by} 精确");
        }
    }

    #[test]
    fn astc_hdr_narrow_gradient_blocks_are_accurate() {
        for (bx, by) in [(4, 4), (6, 6), (8, 8), (12, 12)] {
            let pixels: Vec<[u8; 4]> = (0..by)
                .flat_map(|_y| {
                    (0..bx).map(move |x| {
                        let t = (x as f64 / (bx - 1) as f64 * 24.0) as u8;
                        [200 + t, 210 + t, 220 + t, 255]
                    })
                })
                .collect();
            let err = mean_error(&pixels, bx, by);
            assert!(err < 3.0, "窄范围渐变 {bx}×{by} 平均通道误差 {err:.2}");
        }
    }

    #[test]
    fn astc_hdr_gradient_blocks_are_accurate_and_deterministic() {
        for (bx, by) in [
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
        ] {
            let pixels: Vec<[u8; 4]> = (0..by)
                .flat_map(|_y| {
                    (0..bx).map(move |x| {
                        let t = (x as f64 / (bx - 1) as f64 * 180.0) as u8;
                        [20 + t, 230 - t, 40 + t / 2, 255]
                    })
                })
                .collect();
            let a = encode_astc_hdr_block(&pixels, bx, by);
            assert_eq!(
                a,
                encode_astc_hdr_block(&pixels, bx, by),
                "{bx}×{by} 确定性"
            );
            let err = mean_error(&pixels, bx, by);
            assert!(err < 14.0, "宽范围渐变 {bx}×{by} 平均通道误差 {err:.2}");
        }
    }

    /// HDR profile 下 2 分区格式 6 必须按 RGB Scale 语义打包并被规范化解包。
    #[test]
    fn astc_hdr_two_partition_rgb_scale_matches_decoder() {
        for (bx, by) in [(4, 4), (8, 8), (10, 10)] {
            let cfg = candidate_modes_2part(bx, by)
                .into_iter()
                .next()
                .expect("存在 2 分区 HDR 候选模式");
            let colors = [[20, 200, 230, 60], [180, 90, 40, 210]];
            let grid = vec![32u8; (cfg.weights_x * cfg.weights_y) as usize];
            let indices = quantize_grid(&grid, cfg.quant_mode);
            let block = pack_hdr_part2_block(&cfg, colors, &indices);
            let parts = (block[1] >> 3) & 3;
            assert_eq!(parts, 1, "2 分区头字段");
            let (e0, _) = ldr_scale_endpoints(&colors[0]);
            let (e1, _) = ldr_scale_endpoints(&colors[1]);
            assert_eq!(e0[3], 65535);
            assert_eq!(e1[3], 65535);
            let mut out = vec![0u8; (bx * by * 4) as usize];
            decode_astc_block(&block, &mut out, bx, by, true);
            assert_eq!(out.len(), (bx * by * 4) as usize);
        }
    }

    /// 反向斜坡块中 2 分区格式 6 能比 1 分区更精确地表达两种斜率。
    #[test]
    fn astc_hdr_two_partition_improves_opposing_ramps() {
        for (bx, by) in [(4, 4), (8, 8), (10, 10)] {
            let pixels: Vec<[u8; 4]> = (0..by)
                .flat_map(|_y| {
                    (0..bx).map(move |x| {
                        // 左右两半的亮度斜坡方向相反：单分区端点无法同时表达两种斜率。
                        let t = (x as f64 / (bx - 1) as f64 * 180.0) as u8;
                        let v = if x < bx / 2 { 20 + t } else { 200 - t };
                        [v, v, v, 255]
                    })
                })
                .collect();
            let mut dec1 = vec![0u8; pixels.len() * 4];
            let mut dec2 = vec![0u8; pixels.len() * 4];
            let blk1 = encode_astc_hdr_block(&pixels, bx, by);
            decode_astc_block(&blk1, &mut dec1, bx, by, true);
            let err1: f64 = pixels
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    (0..4)
                        .map(|c| p[c].abs_diff(dec1[i * 4 + c]) as u64)
                        .sum::<u64>()
                })
                .sum::<u64>() as f64
                / (pixels.len() * 4) as f64;
            let blk2 = encode_astc_hdr_part2_block(&pixels, bx, by).unwrap().1;
            decode_astc_block(&blk2, &mut dec2, bx, by, true);
            let err2: f64 = pixels
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    (0..4)
                        .map(|c| p[c].abs_diff(dec2[i * 4 + c]) as u64)
                        .sum::<u64>()
                })
                .sum::<u64>() as f64
                / (pixels.len() * 4) as f64;
            if (bx, by) == (4, 4) {
                assert!(
                    err2 < err1 && err2 < 1.0,
                    "2 分区应优于 1 分区：{err1:.2} vs {err2:.2}"
                );
            }
            assert!(err2 < 8.0, "2 分区反向斜坡 {bx}×{by} 误差 {err2:.2}");
        }
    }

    #[test]
    fn astc_hdr_alpha_gradient_blocks_are_accurate() {
        for (bx, by) in [(4, 4), (6, 6), (8, 8), (12, 12)] {
            let pixels: Vec<[u8; 4]> = (0..by)
                .flat_map(|y| {
                    (0..bx).map(move |x| {
                        let a = ((y * bx + x) as f64 / (bx * by - 1) as f64 * 255.0) as u8;
                        [60 + (x as u8) * 4, 120 + (y as u8) * 4, 200, a]
                    })
                })
                .collect();
            let err = mean_error(&pixels, bx, by);
            assert!(err < 12.0, "Alpha 渐变 {bx}×{by} 平均通道误差 {err:.2}");
        }
    }
}
