//! RGBA8 → ASTC 2D LDR 确定性 CPU 块编码（全 14 种块尺寸、1–4 分区、格式 12 RGBA 直接端点）。
//!
//! 与 [`super::astc`] 的解码器共用块模式解析、分区哈希、权重反采样、BISE 整数序列、
//! 权重/端点反量化表与插值公式，保证「RGBA8 → 编码 → KTX2 → 解码 → RGBA8」闭环
//! 无系统时钟、逐字节可复现。
//!
//! 算法：枚举该块尺寸下所有合法的 11 位块模式（单平面、权重量化等级 1/2/4/5/7/8/10/11、
//! 端点颜色量化等级合法且非 quint），交替执行「每纹素连续权重 → 双线性反投影到权重网格 →
//! 量化 BISE 索引 → 端点最小二乘重拟合」，跨配置按 4 通道 SSE 择优；1 分区误差较大时
//! 逐级以分区内方差粗排分区种子评估 2/3/4 分区（共享权重网格、独立端点对）。

use std::sync::OnceLock;

use super::astc::{
    BTQ_BITS, BTQ_QUINTS, BTQ_TRITS, COLOR_SCRAMBLED_OFFSETS, COLOR_SCRAMBLED_TO_UQUANT,
    ISE_DIVISOR, ISE_SCALE, QUANT_MODE_TABLE, TRITS_OF_INTEGER, WEIGHT_UNSCRAMBLE_UNQUANT,
    decimate_weights, decode_block_mode_2d, ise_bitcount, lerp32, select_partition,
};

/// ASTC 2D 块尺寸上限对应的纹素数（12×12）。
pub(super) const MAX_TEXELS: usize = 144;
/// 权重网格单元数上限（不超过块纹素数）。
const MAX_GRID: usize = MAX_TEXELS;
/// 端点颜色字符索引上限（4 分区 × 8 字节）。
const MAX_COLOR_INDICES: usize = 32;

/// 某颜色量化等级的快速查表：8 位目标值 → 最近字符索引与反量化端点值。
#[derive(Clone, Copy)]
struct ColorLut {
    /// `target` → 颜色表中最接近的字符索引（同误差按表中靠前者）。
    index: [u8; 256],
    /// `target` → 对应字符的反量化端点值。
    value: [u8; 256],
}

/// 某权重量化等级的快速查表：连续权重 0..=64 → 最近权重字符索引。
#[derive(Clone, Copy)]
pub(super) struct WeightLut {
    /// 连续权重 `0..=64` → 权重表中的字符索引。
    index: [u8; 65],
}

impl WeightLut {
    /// 连续权重（`0..=64`）→ 最近权重字符索引。
    pub(super) fn quantize(&self, continuous: u8) -> u8 {
        self.index[continuous.min(64) as usize]
    }
}

/// 一组确定性 ASTC 块编码配置。
#[derive(Clone, Copy, Debug)]
struct Config {
    block_mode: u32,
    weights_x: u32,
    weights_y: u32,
    weight_quant: usize,
    color_quant: usize,
    /// 端点格式：1/2 分区用格式 12（RGBA 直接，8 字节/分区），3/4 分区用格式 6（RGB Scale，4 字节/分区）。
    format: u32,
    /// 每分区颜色整数字节数。
    color_bytes: usize,
    partitions: u32,
    partition_index: u32,
}

/// 单个配置下的最优拟合结果。
struct Fit {
    sse: u64,
    /// 端点颜色 ISE 字符索引（前 `color_len` 项有效，长度 8 * 分区数）。
    color_indices: [u8; MAX_COLOR_INDICES],
    /// 有效端点颜色索引长度。
    color_len: usize,
    /// 权重网格的 ISE 字符索引（前 `grid_len` 项有效）。
    grid_indices: [u8; MAX_GRID],
    /// 有效权重网格长度 `weights_x * weights_y`。
    grid_len: usize,
}

/// 取指定量化等级下的权重反量化表（支持纯位与 bits+trit，不含 quint）。
pub(super) fn weight_table(quant: usize) -> &'static [u8] {
    debug_assert_eq!(BTQ_QUINTS[quant], 0);
    let count = if BTQ_TRITS[quant] > 0 {
        3usize << BTQ_BITS[quant]
    } else {
        1usize << BTQ_BITS[quant]
    };
    &WEIGHT_UNSCRAMBLE_UNQUANT[quant * 32..quant * 32 + count]
}

/// 取指定量化等级下的端点颜色表切片与条目数。
fn color_table(quant: usize) -> (&'static [u8], usize) {
    let start = COLOR_SCRAMBLED_OFFSETS[quant - 4] as usize;
    let count = if BTQ_TRITS[quant] > 0 {
        3usize << BTQ_BITS[quant]
    } else if BTQ_QUINTS[quant] > 0 {
        5usize << BTQ_BITS[quant]
    } else {
        1usize << BTQ_BITS[quant]
    };
    (&COLOR_SCRAMBLED_TO_UQUANT[start..start + count], count)
}

/// 将 8 位端点值量化为颜色表中最接近的 ISE 索引。
fn quantize_color(target: u32, table: &[u8]) -> u8 {
    let mut best = 0u8;
    let mut best_err = i32::MAX;
    for (i, &v) in table.iter().enumerate() {
        let err = (v as i32 - target as i32).abs();
        if err < best_err {
            best_err = err;
            best = i as u8;
        }
    }
    best
}

/// 全部量化等级的颜色量化查表（首次使用时按与线性扫描完全一致的规则构建）。
fn color_luts() -> &'static [ColorLut] {
    static LUTS: OnceLock<Vec<ColorLut>> = OnceLock::new();
    LUTS.get_or_init(|| {
        (0..=20)
            .map(|quant| {
                let mut lut = ColorLut {
                    index: [0; 256],
                    value: [0; 256],
                };
                if quant >= 4 {
                    let (table, _) = color_table(quant);
                    for target in 0..=255u32 {
                        let index = quantize_color(target, table);
                        lut.index[target as usize] = index;
                        lut.value[target as usize] = table[index as usize];
                    }
                }
                lut
            })
            .collect()
    })
}

/// 取指定颜色量化等级的查表。
fn color_lut(quant: usize) -> &'static ColorLut {
    &color_luts()[quant]
}

/// 全部量化等级的权重最近索引查表。
fn weight_luts() -> &'static [WeightLut] {
    static LUTS: OnceLock<Vec<WeightLut>> = OnceLock::new();
    LUTS.get_or_init(|| {
        (0..=20)
            .map(|quant| {
                let mut lut = WeightLut { index: [0; 65] };
                // 权重表仅覆盖量化等级 0..=11（更高等级属于颜色表域）。
                if quant <= 11 && BTQ_QUINTS[quant] == 0 {
                    let table = weight_table(quant);
                    for cont in 0..=64u8 {
                        let mut best = 0u8;
                        let mut best_err = i32::MAX;
                        for (k, &v) in table.iter().enumerate() {
                            let err = (v as i32 - cont as i32).abs();
                            if err < best_err {
                                best_err = err;
                                best = k as u8;
                            }
                        }
                        lut.index[cont as usize] = best;
                    }
                }
                lut
            })
            .collect()
    })
}

/// 取指定权重量化等级的查表。
pub(super) fn weight_lut(quant: usize) -> &'static WeightLut {
    &weight_luts()[quant]
}

/// 单个分区量化后的颜色字节与对应解码端点。
#[derive(Clone, Copy)]
struct QuantizedEndpoints {
    bytes: [u8; 8],
    ep: [[u8; 4]; 2],
}

/// 按配置把连续端点打包为颜色整数字节，再经指定颜色量化表求真实解码端点。
fn quantize_region(cont: &[[u32; 4]; 2], config: Config) -> QuantizedEndpoints {
    let lut = color_lut(config.color_quant);
    let q = |v: u32| lut.value[v as usize];
    if config.format == 12 {
        let mut ep = [[0u8; 4]; 2];
        for c in 0..4 {
            ep[0][c] = q(cont[0][c]);
            ep[1][c] = q(cont[1][c]);
        }
        let sum0 = ep[0][0] as u32 + ep[0][1] as u32 + ep[0][2] as u32;
        let sum1 = ep[1][0] as u32 + ep[1][1] as u32 + ep[1][2] as u32;
        if sum0 > sum1 {
            ep.swap(0, 1);
        }
        let bytes = [
            ep[0][0], ep[1][0], ep[0][1], ep[1][1], ep[0][2], ep[1][2], ep[0][3], ep[1][3],
        ];
        return QuantizedEndpoints { bytes, ep };
    }

    // 格式 6（RGB Scale）：e1 = base，e0 = (base * scale) >> 8，alpha 恒 255。
    let scale_candidates: [u8; 4] = [q(cont[1][0]), q(cont[1][1]), q(cont[1][2]), 255];
    let mut best: Option<(u64, [u8; 4], [[u8; 4]; 2])> = None;
    for flip in [false, true] {
        let base_cont = if flip { cont[0] } else { cont[1] };
        let scaled_cont = if flip { cont[1] } else { cont[0] };
        let base = [
            q(base_cont[0]),
            q(base_cont[1]),
            q(base_cont[2]),
            scale_candidates[3],
        ];
        for scale_raw in 0..=255u32 {
            let scale = q(scale_raw);
            let scaled = [
                (base[0] as u32 * scale as u32) >> 8,
                (base[1] as u32 * scale as u32) >> 8,
                (base[2] as u32 * scale as u32) >> 8,
                255,
            ];
            let mut sse = 0u64;
            for c in 0..3 {
                let d0 = scaled[c] as i64 - scaled_cont[c] as i64;
                let d1 = base[c] as i64 - base_cont[c] as i64;
                sse += (d0 * d0 + d1 * d1) as u64;
            }
            if best.as_ref().is_none_or(|(prev, _, _)| sse < *prev) {
                let scaled_u8 = [scaled[0] as u8, scaled[1] as u8, scaled[2] as u8, 255];
                let ep = if flip {
                    [scaled_u8, base]
                } else {
                    [base, scaled_u8]
                };
                best = Some((sse, [base[0], base[1], base[2], scale], ep));
            }
        }
    }
    let (_, bytes4, ep) = best.expect("RGB Scale 端点必有合法候选");
    let mut bytes = [0u8; 8];
    bytes[..4].copy_from_slice(&bytes4);
    QuantizedEndpoints { bytes, ep }
}

/// 将 5 个 trit 值反查为 8 位 BISE 分组值（与 [`TRITS_OF_INTEGER`] 对称）。
fn trit_tuple_to_tq(trits: [u8; 5]) -> u8 {
    for tq in 0..=255usize {
        let base = tq * 5;
        if (0..5).all(|j| TRITS_OF_INTEGER[base + j] == trits[j]) {
            return tq as u8;
        }
    }
    unreachable!("3^5 = 243 种 trit 组合均在 0..=255 内");
}

/// 将整数序列按 BISE 规则编码为低位优先比特流（仅支持纯位与 bits+trit）。
pub(super) fn encode_ise(values: &[u8], quant_level: usize) -> (u128, u32) {
    const BITS_TO_READ: [u32; 5] = [2, 2, 1, 2, 1];
    const BLOCK_SHIFT: [u32; 5] = [0, 2, 4, 5, 7];

    let bits = BTQ_BITS[quant_level] as u32;
    let trits = BTQ_TRITS[quant_level] as usize;
    debug_assert_eq!(BTQ_QUINTS[quant_level], 0);
    let bit_mask = (1u32 << bits) - 1;
    let mut stream = 0u128;
    let mut pos = 0u32;
    let mut tq = 0u8;
    for (i, &value) in values.iter().enumerate() {
        let lc = i % 5;
        if trits > 0 && lc == 0 {
            let mut group = [0u8; 5];
            for (j, slot) in group.iter_mut().enumerate() {
                *slot = values.get(i + j).map_or(0, |&v| ((v as u32) >> bits) as u8);
            }
            tq = trit_tuple_to_tq(group);
        }
        stream |= ((value as u32 & bit_mask) as u128) << pos;
        pos += bits;
        if trits > 0 {
            let n = BITS_TO_READ[lc];
            let part = ((tq >> BLOCK_SHIFT[lc]) as u32) & ((1u32 << n) - 1);
            stream |= (part as u128) << pos;
            pos += n;
        }
    }
    (stream, pos)
}

/// 按量化等级计算理论上应占用的 BISE 位数（交叉校验编码结果）。
pub(super) fn expected_ise_bits(character_count: u32, quant_level: usize) -> u32 {
    let divisor = ISE_DIVISOR[quant_level] as u32 * 2 + 1;
    (ISE_SCALE[quant_level] as u32 * character_count).div_ceil(divisor)
}

/// 向 16 字节块的小端位流写入 `n` 位。
pub(super) fn write_bits(pcb: &mut [u8; 16], pos: u32, n: u32, value: u128) {
    debug_assert!(pos + n <= 128);
    for i in 0..n {
        let bit = (value >> i) & 1;
        let p = pos + i;
        pcb[(p / 8) as usize] |= (bit as u8) << (p % 8);
    }
}

/// 枚举指定块尺寸下全部合法的 1/2 分区编码配置（按块模式升序，确定性）。
fn candidate_modes(block_x: u32, block_y: u32) -> Vec<Config> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for block_mode in 0..2048u32 {
        let Some(mode) = decode_block_mode_2d(block_mode) else {
            continue;
        };
        if mode.is_dual_plane || !matches!(mode.quant_mode, 1 | 2 | 4 | 5 | 7 | 8 | 10 | 11) {
            continue;
        }
        if mode.weights_x > block_x || mode.weights_y > block_y {
            continue;
        }
        // 权重网格至少覆盖块尺寸的一半，避免过稀导致细节丢失。
        if mode.weights_x < block_x.div_ceil(2) || mode.weights_y < block_y.div_ceil(2) {
            continue;
        }
        if !seen.insert((mode.weights_x, mode.weights_y, mode.quant_mode)) {
            continue;
        }
        let weight_bits = ise_bitcount(mode.weights_x * mode.weights_y, mode.quant_mode);
        for partitions in 1..=4u32 {
            // 1/2 分区用格式 12（8 字节/分区，matched CEM 无 highpart 位）；
            // 3/4 分区端点预算不足以容纳 24/32 字节，改用格式 6（4 字节/分区 + highpart 位）。
            let (format, color_bytes, highpart_size) = match partitions {
                1 | 2 => (12u32, 8usize, 0i32),
                _ => (6u32, 4usize, (3 * partitions - 4) as i32),
            };
            let header_bits = if partitions == 1 { 17i32 } else { 29 };
            let color_bits = 128 - header_bits - weight_bits as i32 - highpart_size;
            if color_bits < 0 {
                continue;
            }
            let row = (color_bytes * partitions as usize / 2).min(9) * 128
                + (color_bits as usize).min(127);
            let color_quant = QUANT_MODE_TABLE[row] as usize;
            if color_quant < 4 || BTQ_QUINTS[color_quant] != 0 {
                continue;
            }
            if expected_ise_bits((color_bytes * partitions as usize) as u32, color_quant) as i32
                > color_bits
            {
                continue;
            }
            out.push(Config {
                block_mode,
                weights_x: mode.weights_x,
                weights_y: mode.weights_y,
                weight_quant: mode.quant_mode,
                color_quant,
                format,
                color_bytes,
                partitions,
                partition_index: 0,
            });
        }
    }
    out
}

/// 单个分区的纹素下标集合（栈上定长，避免每次评估配置时分配）。
#[derive(Clone, Copy)]
pub(super) struct MemberList {
    items: [usize; MAX_TEXELS],
    len: usize,
}

impl MemberList {
    /// 空集合。
    fn new() -> Self {
        Self {
            items: [0; MAX_TEXELS],
            len: 0,
        }
    }

    /// 追加一个纹素下标。
    fn push(&mut self, index: usize) {
        debug_assert!(self.len < MAX_TEXELS);
        self.items[self.len] = index;
        self.len += 1;
    }

    /// 已追加的纹素下标切片。
    pub(super) fn as_slice(&self) -> &[usize] {
        &self.items[..self.len]
    }

    /// 是否为空分区。
    pub(super) fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// 预计算的分区布局：各分区成员与每个纹素归属（同一分区种子下跨配置复用）。
#[derive(Clone, Copy)]
pub(super) struct PartitionLayout {
    pub(super) members: [MemberList; 4],
    pub(super) part_of: [usize; MAX_TEXELS],
}

/// 按分区种子构建分区布局。
pub(super) fn partition_layout(
    seed: u32,
    partitions: u32,
    block_x: u32,
    block_y: u32,
) -> PartitionLayout {
    let texels = (block_x * block_y) as usize;
    debug_assert!(texels <= MAX_TEXELS);
    let small_block = texels < 32;
    let mut layout = PartitionLayout {
        members: [MemberList::new(); 4],
        part_of: [0; MAX_TEXELS],
    };
    for y in 0..block_y {
        for x in 0..block_x {
            let p = select_partition(seed, x, y, partitions, small_block) as usize;
            let t = (y * block_x + x) as usize;
            layout.part_of[t] = p;
            layout.members[p].push(t);
        }
    }
    layout
}

/// 生成通道 min/max 与最远像素对两组初始连续端点。
fn initial_endpoints(pixels: &[[u8; 4]]) -> [[[u32; 4]; 2]; 2] {
    if pixels.is_empty() {
        return [[[0u32; 4]; 2]; 2];
    }
    let mut lo = [255u32; 4];
    let mut hi = [0u32; 4];
    for p in pixels {
        for c in 0..4 {
            lo[c] = lo[c].min(p[c] as u32);
            hi[c] = hi[c].max(p[c] as u32);
        }
    }
    let (mut best_i, mut best_j, mut best_dist) = (0usize, 0usize, -1i64);
    for i in 0..pixels.len() {
        for j in 0..pixels.len() {
            let mut dist = 0i64;
            for c in 0..4 {
                let diff = pixels[i][c] as i64 - pixels[j][c] as i64;
                dist += diff * diff;
            }
            if dist > best_dist {
                best_dist = dist;
                best_i = i;
                best_j = j;
            }
        }
    }
    let mut farthest = [[0u32; 4]; 2];
    for c in 0..4 {
        farthest[0][c] = pixels[best_i][c] as u32;
        farthest[1][c] = pixels[best_j][c] as u32;
    }
    [[lo, hi], farthest]
}

/// 对分区成员子集计算两组初始端点（避免为每次配置评估复制像素 `Vec`）。
fn initial_endpoints_subset(pixels: &[[u8; 4]], members: &[usize]) -> [[[u32; 4]; 2]; 2] {
    let mut subset = [[0u8; 4]; MAX_TEXELS];
    let len = members.len().min(MAX_TEXELS);
    for (slot, &index) in subset.iter_mut().zip(members.iter().take(len)) {
        *slot = pixels[index];
    }
    initial_endpoints(&subset[..len])
}

/// 给定量化端点与像素，求 0..=64 范围内 4 通道 SSE 最小的连续权重。
fn best_texel_weight(e0: &[u8; 4], e1: &[u8; 4], pixel: &[u8; 4]) -> i32 {
    let mut num = 0i64;
    let mut den = 0i64;
    for c in 0..4 {
        let d = e1[c] as i64 - e0[c] as i64;
        num += (pixel[c] as i64 - e0[c] as i64) * d;
        den += d * d;
    }
    if den == 0 {
        return 0;
    }
    ((64 * num + den / 2) / den).clamp(0, 64) as i32
}

/// 将纹素级连续权重（0..=64）按双线性反采样系数投影回权重网格并量化为 ISE 索引。
fn project_weights(
    target: &[i32],
    weights_x: u32,
    weights_y: u32,
    block_x: u32,
    block_y: u32,
    lut: &WeightLut,
    indices: &mut [u8],
) {
    let grid_len = (weights_x * weights_y) as usize;
    debug_assert!(target.len() >= (block_x * block_y) as usize);
    debug_assert!(indices.len() >= grid_len);
    let mut acc = [0i64; MAX_GRID];
    let mut sum = [0i64; MAX_GRID];
    let x_step = ((1024 + block_x / 2) / (block_x - 1)) * (weights_x - 1);
    let y_step = ((1024 + block_y / 2) / (block_y - 1)) * (weights_y - 1);
    for y in 0..block_y {
        let yw = (y_step * y + 32) >> 6;
        let yf = yw & 0xF;
        let yi = yw >> 4;
        for x in 0..block_x {
            let xw = (x_step * x + 32) >> 6;
            let xf = xw & 0xF;
            let xi = xw >> 4;
            let w3 = (xf * yf + 8) >> 4;
            let w1 = xf - w3;
            let w2 = yf - w3;
            let w0 = 16 + w3 - xf - yf;
            let t = (y * block_x + x) as usize;
            for (cx, cy, cw) in [
                (xi, yi, w0),
                (xi + 1, yi, w1),
                (xi, yi + 1, w2),
                (xi + 1, yi + 1, w3),
            ] {
                if cw == 0 || cx >= weights_x || cy >= weights_y {
                    continue;
                }
                let idx = (cy * weights_x + cx) as usize;
                acc[idx] += cw as i64 * target[t] as i64;
                sum[idx] += cw as i64;
            }
        }
    }
    for g in 0..grid_len {
        let cont = if sum[g] > 0 {
            ((acc[g] + sum[g] / 2) / sum[g]).clamp(0, 64) as u8
        } else {
            32
        };
        indices[g] = lut.index[cont as usize];
    }
}

/// 按分区端点与纹素权重计算真实解码 4 通道 SSE。
fn score(
    endpoints: &[[[u8; 4]; 2]; 4],
    layout: &PartitionLayout,
    texel_weights: &[u8],
    pixels: &[[u8; 4]],
    partitions: usize,
) -> u64 {
    let mut sse = 0u64;
    for p in 0..partitions {
        let [e0, e1] = endpoints[p];
        for &t in layout.members[p].as_slice() {
            let w = texel_weights[t];
            for c in 0..4 {
                let v = lerp32(e0[c] as i32, e1[c] as i32, w);
                let diff = v - pixels[t][c] as i32;
                sse += (diff * diff) as u64;
            }
        }
    }
    sse
}

/// 对指定分区的纹素做最小二乘连续端点重拟合。
fn refit_region(members: &[usize], texel_weights: &[u8], pixels: &[[u8; 4]]) -> [[u32; 4]; 2] {
    let mut cont = [[0u32; 4]; 2];
    if members.is_empty() {
        return cont;
    }
    let n = members.len() as i64;
    for c in 0..4 {
        let mut saa = 0i64;
        let mut sbb = 0i64;
        let mut sab = 0i64;
        let mut sa = 0i64;
        let mut sb = 0i64;
        for &i in members {
            let w = texel_weights[i] as i64;
            let a = 64 - w;
            let b = w;
            let p = pixels[i][c] as i64;
            saa += a * a;
            sbb += b * b;
            sab += a * b;
            sa += a * p;
            sb += b * p;
        }
        let det = saa * sbb - sab * sab;
        if det == 0 {
            let mean = ((sa + sb) / n).clamp(0, 255) as u32;
            cont[0][c] = mean;
            cont[1][c] = mean;
        } else {
            cont[0][c] = ((sa * sbb - sb * sab) / det).clamp(0, 255) as u32;
            cont[1][c] = ((sb * saa - sa * sab) / det).clamp(0, 255) as u32;
        }
    }
    cont
}

/// 在单档配置下交替优化权重网格与各分区端点。
fn evaluate_config(
    config: Config,
    block_x: u32,
    block_y: u32,
    pixels: &[[u8; 4]],
    initial: &[[[u32; 4]; 2]; 4],
    layout: &PartitionLayout,
) -> Fit {
    let texels = (block_x * block_y) as usize;
    debug_assert!(texels <= MAX_TEXELS);
    let grid_len = (config.weights_x * config.weights_y) as usize;
    debug_assert!(grid_len <= MAX_GRID);
    let partitions = config.partitions as usize;
    let table = weight_table(config.weight_quant);
    let wlut = weight_lut(config.weight_quant);
    let clut = color_lut(config.color_quant);
    let color_len = config.color_bytes * partitions;
    debug_assert!(color_len <= MAX_COLOR_INDICES);
    let mut endpoints = [[[0u8; 4]; 2]; 4];
    let mut quantized = [QuantizedEndpoints {
        bytes: [0u8; 8],
        ep: [[0u8; 4]; 2],
    }; 4];
    for p in 0..partitions {
        quantized[p] = quantize_region(&initial[p], config);
        endpoints[p] = quantized[p].ep;
    }
    let mut grid_weights = [0u8; MAX_GRID];
    let mut texel_weights = [0u8; MAX_TEXELS];
    let mut target = [0i32; MAX_TEXELS];
    let mut grid_indices = [0u8; MAX_GRID];
    let mut best: Option<Fit> = None;
    for _ in 0..3 {
        for (t, slot) in target.iter_mut().enumerate().take(texels) {
            let ep = endpoints[layout.part_of[t]];
            *slot = best_texel_weight(&ep[0], &ep[1], &pixels[t]);
        }
        project_weights(
            &target[..texels],
            config.weights_x,
            config.weights_y,
            block_x,
            block_y,
            wlut,
            &mut grid_indices[..grid_len],
        );
        for g in 0..grid_len {
            grid_weights[g] = table[grid_indices[g] as usize];
        }
        decimate_weights(
            block_x,
            block_y,
            config.weights_x,
            config.weights_y,
            &grid_weights[..grid_len],
            &mut texel_weights[..texels],
            0,
        );
        let sse = score(
            &endpoints,
            layout,
            &texel_weights[..texels],
            pixels,
            partitions,
        );
        let mut color_indices = [0u8; MAX_COLOR_INDICES];
        let mut cursor = 0usize;
        for p in 0..partitions {
            for &v in &quantized[p].bytes[..config.color_bytes] {
                color_indices[cursor] = clut.index[v as usize];
                cursor += 1;
            }
        }
        if best.as_ref().is_none_or(|prev| sse < prev.sse) {
            best = Some(Fit {
                sse,
                color_indices,
                color_len,
                grid_indices,
                grid_len,
            });
        }
        for p in 0..partitions {
            let refined = refit_region(
                layout.members[p].as_slice(),
                &texel_weights[..texels],
                pixels,
            );
            quantized[p] = quantize_region(&refined, config);
            endpoints[p] = quantized[p].ep;
        }
    }
    best.expect("至少执行一轮优化")
}

/// 按分区内 4 通道像素到均值的方差和粗排前 `limit` 个 2/3/4 分区种子（种子 0..1024）。
fn rank_partition_seeds(
    pixels: &[[u8; 4]],
    block_x: u32,
    block_y: u32,
    partitions: u32,
    limit: usize,
) -> Vec<u32> {
    let small_block = ((block_x * block_y) as usize) < 32;
    let mut scores = Vec::new();
    for seed in 0..1024u32 {
        let mut sum = [[0i64; 4]; 4];
        let mut sum_sq = [[0i64; 4]; 4];
        let mut count = [0i64; 4];
        for y in 0..block_y {
            for x in 0..block_x {
                let p = select_partition(seed, x, y, partitions, small_block) as usize;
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
        for p in 0..partitions as usize {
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

/// 判断候选拟合是否优于当前结果（SSE 相同时偏好权重位数更少、端点更精确的配置）。
fn is_better(sse: u64, config: Config, best: &Option<(u64, Config, Fit)>) -> bool {
    best.as_ref().is_none_or(|(prev_sse, prev_cfg, _)| {
        let wb = ise_bitcount(config.weights_x * config.weights_y, config.weight_quant);
        let prev_wb = ise_bitcount(
            prev_cfg.weights_x * prev_cfg.weights_y,
            prev_cfg.weight_quant,
        );
        (sse, wb) < (*prev_sse, prev_wb)
    })
}

/// 按配置打包 16 字节 ASTC 块。
fn pack(config: Config, fit: &Fit) -> [u8; 16] {
    let mut pcb = [0u8; 16];
    write_bits(&mut pcb, 0, 11, config.block_mode as u128);
    write_bits(&mut pcb, 11, 2, (config.partitions - 1) as u128);
    let (stream, bits) = encode_ise(&fit.color_indices[..fit.color_len], config.color_quant);
    debug_assert_eq!(
        bits,
        expected_ise_bits(
            (config.color_bytes * config.partitions as usize) as u32,
            config.color_quant
        )
    );
    if config.partitions == 1 {
        write_bits(&mut pcb, 13, 4, config.format as u128);
        write_bits(&mut pcb, 17, bits, stream);
    } else {
        write_bits(&mut pcb, 13, 10, config.partition_index as u128);
        if config.format == 12 {
            // matched CEM：低 2 位为 0，所有分区共用 (encoded_type >> 2) & 0xf = 格式 12，不占 highpart 位。
            write_bits(&mut pcb, 23, 6, (config.format << 2) as u128);
        } else {
            // 非 matched CEM：低 2 位为 baseclass + 1 = class（格式 6 为 2），
            // 每分区 class 选择位为 0，随后每分区 2 位给出格式低 2 位（格式 6 为 2）。
            let mut encoded_type = (config.format >> 2) as u128 + 1;
            let mut bitpos = 2 + config.partitions;
            for _ in 0..config.partitions {
                encoded_type |= ((config.format & 3) as u128) << bitpos;
                bitpos += 2;
            }
            write_bits(&mut pcb, 23, 6, encoded_type & 0x3f);
            let weight_bits =
                ise_bitcount(config.weights_x * config.weights_y, config.weight_quant);
            let highpart_size = 3 * config.partitions - 4;
            let below_weights_pos = 128 - weight_bits - highpart_size;
            debug_assert!(29 + bits <= below_weights_pos);
            write_bits(
                &mut pcb,
                below_weights_pos,
                highpart_size,
                encoded_type >> 6,
            );
        }
        write_bits(&mut pcb, 29, bits, stream);
    }
    let (weight_stream, weight_bits) =
        encode_ise(&fit.grid_indices[..fit.grid_len], config.weight_quant);
    debug_assert_eq!(
        weight_bits,
        ise_bitcount(config.weights_x * config.weights_y, config.weight_quant)
    );
    // 解码器把 pcb 字节反序并逐字节位反转后读取权重，因此权重流落在 pcb 最高位端且按位逆序。
    for p in 0..weight_bits {
        let bit = ((weight_stream >> p) & 1) as u8;
        let target = 127 - p;
        pcb[(target / 8) as usize] |= bit << (target % 8);
    }
    pcb
}

/// 评估 3/4 分区的候选配置与分区种子，仅以最小/最大像素对作端点初值控制搜索成本。
fn try_multi_partition(
    candidates: &[Config],
    pixels: &[[u8; 4]],
    block_x: u32,
    block_y: u32,
    partitions: u32,
    seed_limit: usize,
    best: &mut Option<(u64, Config, Fit)>,
) {
    let seeds = rank_partition_seeds(pixels, block_x, block_y, partitions, seed_limit);
    // 分区布局与初始端点只依赖种子，跨配置复用，避免逐配置重复计算与分配。
    let mut prepared = Vec::with_capacity(seeds.len());
    for &seed in &seeds {
        let layout = partition_layout(seed, partitions, block_x, block_y);
        if layout.members[..partitions as usize]
            .iter()
            .any(|m| m.is_empty())
        {
            continue;
        }
        let mut initial = [[[0u32; 4]; 2]; 4];
        for p in 0..partitions as usize {
            initial[p] = initial_endpoints_subset(pixels, layout.members[p].as_slice())[0];
        }
        prepared.push((seed, layout, initial));
    }
    for config in candidates
        .iter()
        .copied()
        .filter(|c| c.partitions == partitions)
    {
        for &(seed, ref layout, ref initial) in &prepared {
            let mut cfg = config;
            cfg.partition_index = seed;
            let fit = evaluate_config(cfg, block_x, block_y, pixels, initial, layout);
            if is_better(fit.sse, cfg, best) {
                *best = Some((fit.sse, cfg, fit));
            }
        }
    }
}

/// 将行优先 RGBA8 像素编码为单个确定性 ASTC 2D LDR 块（16 字节）。
pub(super) fn encode_astc_block(pixels: &[[u8; 4]], block_x: u32, block_y: u32) -> [u8; 16] {
    let texels = (block_x * block_y) as usize;
    debug_assert_eq!(pixels.len(), texels);
    let candidates = candidate_modes(block_x, block_y);
    let mut best: Option<(u64, Config, Fit)> = None;
    let whole_init = initial_endpoints(pixels);
    let single_layout = partition_layout(0, 1, block_x, block_y);
    for config in candidates.iter().copied().filter(|c| c.partitions == 1) {
        for candidate in whole_init {
            let initial = [
                [candidate[0], candidate[1]],
                [[0; 4]; 2],
                [[0; 4]; 2],
                [[0; 4]; 2],
            ];
            let fit = evaluate_config(config, block_x, block_y, pixels, &initial, &single_layout);
            if is_better(fit.sse, config, &best) {
                best = Some((fit.sse, config, fit));
            }
        }
    }
    // 1 分区平均每通道均方误差 > 16 时才尝试 2 分区，纯色与简单渐变可提前结束。
    if best
        .as_ref()
        .is_none_or(|(sse, _, _)| *sse > texels as u64 * 64)
    {
        let seeds = rank_partition_seeds(pixels, block_x, block_y, 2, 3);
        // 预计算每种子的分区布局与两组初始端点，跨配置复用。
        let mut prepared = Vec::with_capacity(seeds.len());
        for &seed in &seeds {
            let layout = partition_layout(seed, 2, block_x, block_y);
            let init0 = initial_endpoints_subset(pixels, layout.members[0].as_slice());
            let init1 = initial_endpoints_subset(pixels, layout.members[1].as_slice());
            prepared.push((seed, layout, init0, init1));
        }
        for config in candidates.iter().copied().filter(|c| c.partitions == 2) {
            for &(seed, ref layout, ref init0, ref init1) in &prepared {
                let mut cfg = config;
                cfg.partition_index = seed;
                for a in 0..2 {
                    for b in 0..2 {
                        let initial = [
                            [init0[a][0], init0[a][1]],
                            [init1[b][0], init1[b][1]],
                            [[0; 4]; 2],
                            [[0; 4]; 2],
                        ];
                        let fit = evaluate_config(cfg, block_x, block_y, pixels, &initial, layout);
                        if is_better(fit.sse, cfg, &best) {
                            best = Some((fit.sse, cfg, fit));
                        }
                    }
                }
            }
        }
        // 3/4 分区按方差粗排种子，每分区以最小/最大像素对作初值逐级评估。
        if best
            .as_ref()
            .is_none_or(|(sse, _, _)| *sse > texels as u64 * 100)
        {
            try_multi_partition(&candidates, pixels, block_x, block_y, 3, 3, &mut best);
        }
        if best
            .as_ref()
            .is_none_or(|(sse, _, _)| *sse > texels as u64 * 144)
        {
            try_multi_partition(&candidates, pixels, block_x, block_y, 4, 2, &mut best);
        }
    }
    let (_, config, fit) = best.expect("每个块尺寸至少存在一档合法配置");
    pack(config, &fit)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZES: [(u32, u32); 14] = [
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

    /// 编码 → 解码闭环统计平均通道绝对误差。
    fn mean_error(pixels: &[[u8; 4]], block_x: u32, block_y: u32) -> f64 {
        debug_assert_eq!(pixels.len(), (block_x * block_y) as usize);
        let block = encode_astc_block(pixels, block_x, block_y);
        let mut decoded = vec![0u8; (block_x * block_y * 4) as usize];
        super::super::astc::decode_astc_block(&block, &mut decoded, block_x, block_y, false);
        let mut total = 0u64;
        for (i, p) in pixels.iter().enumerate() {
            for c in 0..4 {
                total += (p[c] as i32 - decoded[i * 4 + c] as i32).unsigned_abs() as u64;
            }
        }
        total as f64 / pixels.len() as f64 / 4.0
    }

    #[test]
    fn astc_ise_encoder_matches_decoder_for_all_used_levels() {
        for quant in [1, 2, 4, 5, 7, 8, 10, 11, 13, 19, 20] {
            let is_color = quant >= 13;
            let table_count = if is_color {
                color_table(quant).1
            } else {
                weight_table(quant).len()
            };
            let count = if is_color { 8 } else { 16 };
            let values: Vec<u8> = (0..count)
                .map(|i| ((i * table_count / count) % table_count) as u8)
                .collect();
            let (stream, bits) = encode_ise(&values, quant);
            assert_eq!(bits, expected_ise_bits(count as u32, quant));
            let mut pcb = [0u8; 16];
            if is_color {
                write_bits(&mut pcb, 17, bits, stream);
                let decoded = super::super::astc::decode_ise(&pcb, 17, count, quant);
                assert_eq!(&decoded[..count], values.as_slice(), "ISE 等级 {quant}");
            } else {
                let mut bswapped = [0u8; 16];
                write_bits(&mut bswapped, 0, bits, stream);
                let decoded = super::super::astc::decode_ise(&bswapped, 0, count, quant);
                assert_eq!(&decoded[..count], values.as_slice(), "ISE 等级 {quant}");
            }
        }
    }

    #[test]
    fn astc_4x4_solid_and_gradient_blocks_are_exact() {
        let solid = [[12, 34, 56, 255]; 16];
        assert_eq!(mean_error(&solid, 4, 4), 0.0);
        let wtable = weight_table(2);
        let gradient: [[u8; 4]; 16] = std::array::from_fn(|i| {
            let w = wtable[i % wtable.len()];
            [
                lerp32(12, 108, w) as u8,
                lerp32(240, 112, w) as u8,
                lerp32(30, 94, w) as u8,
                lerp32(100, 228, w) as u8,
            ]
        });
        assert_eq!(
            mean_error(&gradient, 4, 4),
            0.0,
            "2 位权重线性渐变可精确表示"
        );
    }

    #[test]
    fn astc_4x4_alpha_and_two_color_split_are_accurate() {
        let alpha: [[u8; 4]; 16] = std::array::from_fn(|i| [90, 120, 150, (i as u8) * 16]);
        assert!(mean_error(&alpha, 4, 4) < 4.0);
        let split: [[u8; 4]; 16] = std::array::from_fn(|i| {
            if i % 4 < 2 {
                [20, 40, 60, 200]
            } else {
                [210, 180, 150, 40]
            }
        });
        assert!(mean_error(&split, 4, 4) < 4.0);
    }

    #[test]
    fn astc_4x4_encode_is_deterministic() {
        let pixels: [[u8; 4]; 16] = std::array::from_fn(|i| {
            let x = (i % 4) as u8;
            let y = (i / 4) as u8;
            let w = 4 * x + y;
            let jitter = (i % 3) as u8;
            [
                20 + w * 9 + jitter,
                230 - w * 8 - jitter,
                40 + w * 6 + jitter,
                90 + w * 8 - jitter,
            ]
        });
        assert_eq!(
            encode_astc_block(&pixels, 4, 4),
            encode_astc_block(&pixels, 4, 4)
        );
        assert!(mean_error(&pixels, 4, 4) < 6.0);
    }

    #[test]
    fn astc_all_14_block_sizes_encode_accurately_and_deterministically() {
        for (bx, by) in SIZES {
            assert!(
                !candidate_modes(bx, by).is_empty(),
                "块尺寸 {bx}×{by} 至少有一档合法配置"
            );
            let solid = vec![[12, 34, 56, 255]; (bx * by) as usize];
            // 大块尺寸端点预算有限，颜色量化等级可能低于 8 位，允许 ≤ 1 的量化误差。
            assert!(mean_error(&solid, bx, by) <= 1.0, "纯色 {bx}×{by} 精确");

            let gradient: Vec<[u8; 4]> = (0..by)
                .flat_map(|y| {
                    (0..bx).map(move |x| {
                        let t = (x + y) as f64 / ((bx + by - 2).max(1) as f64);
                        [
                            (20.0 + 180.0 * t) as u8,
                            (230.0 - 170.0 * t) as u8,
                            (40.0 + 120.0 * t) as u8,
                            (90.0 + 150.0 * t) as u8,
                        ]
                    })
                })
                .collect();
            let block = encode_astc_block(&gradient, bx, by);
            assert_eq!(
                block,
                encode_astc_block(&gradient, bx, by),
                "{bx}×{by} 确定性"
            );
            // 大块尺寸受端点预算与 4 级权重限制，允许 ≤ 10 的渐变误差。
            let err = mean_error(&gradient, bx, by);
            assert!(err < 10.0, "渐变 {bx}×{by} 平均误差 {err}");
        }
    }

    #[test]
    fn astc_two_partition_encoder_handles_sharp_color_split() {
        let (bx, by) = (8, 8);
        let pixels: Vec<[u8; 4]> = (0..by)
            .flat_map(|_y| {
                (0..bx).map(move |x| {
                    if x < bx / 2 {
                        [20, 40, 60, 240]
                    } else {
                        [220, 190, 150, 30]
                    }
                })
            })
            .collect();
        let err = mean_error(&pixels, bx, by);
        assert!(err < 5.0, "2 分区锐利分界平均误差 {err}");
    }

    #[test]
    fn astc_three_and_four_partition_encoder_handles_multicolor_split() {
        let (bx, by) = (8, 8);
        let three: Vec<[u8; 4]> = (0..by)
            .flat_map(|y| {
                (0..bx).map(move |x| {
                    let band = (y * bx + x) / 16;
                    match band {
                        0 => [20, 40, 60, 240],
                        1 => [220, 190, 150, 30],
                        _ => [40, 210, 80, 180],
                    }
                })
            })
            .collect();
        let err3 = mean_error(&three, bx, by);
        assert!(err3 < 8.0, "3 色锐利分界平均误差 {err3}");

        let four: Vec<[u8; 4]> = (0..by)
            .flat_map(|y| {
                (0..bx).map(move |x| match (x < bx / 2, y < by / 2) {
                    (false, false) => [210, 30, 40, 255],
                    (true, false) => [30, 210, 40, 255],
                    (false, true) => [30, 40, 210, 255],
                    (true, true) => [220, 210, 30, 255],
                })
            })
            .collect();
        let err4 = mean_error(&four, bx, by);
        assert!(err4 < 10.0, "4 色锐利分界平均误差 {err4}");

        // 验证 3/4 分区配置确实参与竞争并产出合法块（非洋红错误色）。
        for partitions in [3u32, 4] {
            let cfg = candidate_modes(bx, by)
                .into_iter()
                .find(|c| c.partitions == partitions)
                .unwrap();
            assert_eq!(cfg.format, 6);
            let mut cfg = cfg;
            cfg.partition_index = 288;
            let layout = partition_layout(288, partitions, bx, by);
            let mut initial = [[[0u32; 4]; 2]; 4];
            for p in 0..partitions as usize {
                initial[p] = initial_endpoints_subset(&four, layout.members[p].as_slice())[0];
            }
            let fit = evaluate_config(cfg, bx, by, &four, &initial, &layout);
            let block = pack(cfg, &fit);
            let mut decoded = vec![0u8; (bx * by * 4) as usize];
            super::super::astc::decode_astc_block(&block, &mut decoded, bx, by, false);
            assert!(
                !decoded.chunks_exact(4).all(|px| px == &[255, 0, 255, 255]),
                "{partitions} 分区块不得为错误色"
            );
            let real_sse: u64 = four
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    (0..4)
                        .map(|c| (p[c] as i32 - decoded[i * 4 + c] as i32).unsigned_abs() as u64)
                        .map(|d| d * d)
                        .sum::<u64>()
                })
                .sum();
            assert!(
                real_sse < 2_000_000,
                "{partitions} 分区打包与拟合应一致：{real_sse}"
            );
        }
    }

    /// 颜色/权重快速查表必须与逐项线性扫描结果逐项一致（含同误差取靠前项）。
    #[test]
    fn astc_luts_match_linear_quantization() {
        for quant in 0..=20usize {
            if quant >= 4 {
                let (table, _) = color_table(quant);
                let lut = color_lut(quant);
                for target in 0..=255u32 {
                    let index = quantize_color(target, table);
                    assert_eq!(
                        lut.index[target as usize], index,
                        "颜色索引 LUT 不一致：quant {quant}, target {target}"
                    );
                    assert_eq!(
                        lut.value[target as usize], table[index as usize],
                        "颜色端点 LUT 不一致：quant {quant}, target {target}"
                    );
                }
            }
            if quant <= 11 && BTQ_QUINTS[quant] == 0 {
                let table = weight_table(quant);
                let lut = weight_lut(quant);
                for cont in 0..=64u8 {
                    let mut best = 0usize;
                    let mut best_err = i32::MAX;
                    for (k, &v) in table.iter().enumerate() {
                        let err = (v as i32 - cont as i32).abs();
                        if err < best_err {
                            best_err = err;
                            best = k;
                        }
                    }
                    assert_eq!(
                        lut.index[cont as usize], best as u8,
                        "权重 LUT 不一致：quant {quant}, cont {cont}"
                    );
                }
            }
        }
    }
}
