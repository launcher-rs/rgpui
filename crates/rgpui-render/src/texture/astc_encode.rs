//! RGBA8 → ASTC 2D LDR 4×4 确定性 CPU 块编码（1 分区、格式 12 RGBA 直接端点）。
//!
//! 与 [`super::astc`] 的解码器共用块模式、BISE 整数序列、权重/端点反量化表与插值公式，
//! 保证「RGBA8 → 编码 → KTX2 → 解码 → RGBA8」闭环无系统时钟、逐字节可复现。
//! 在 2/3/4 位权重三档配置间按 4 通道 SSE 择优，端点以颜色量化表最近值 + 最小二乘重拟合迭代。

use super::astc::{
    BTQ_BITS, BTQ_QUINTS, BTQ_TRITS, COLOR_SCRAMBLED_OFFSETS, COLOR_SCRAMBLED_TO_UQUANT,
    ISE_DIVISOR, ISE_SCALE, QUANT_MODE_TABLE, TRITS_OF_INTEGER, WEIGHT_UNSCRAMBLE_UNQUANT,
    ise_bitcount, lerp32,
};

/// 一组 4×4 块模式配置：权重量化等级与端点颜色量化等级。
#[derive(Clone, Copy, Debug)]
struct Config {
    block_mode: u32,
    weight_quant: usize,
    color_quant: usize,
}

/// 4×4 权重、1 分区、RGBA 直接端点的三档合法配置。
///
/// 块模式按 `decode_block_mode_2d` 反推：weights_x = weights_y = 4，
/// 2/5/8 量化等级分别对应 2/3/4 位权重（表内权重关于 64 对称）。
const CONFIGS: [Config; 3] = [
    // quant_mode 2：h=0，base=4，32 位权重 + 64 位精确 8 位端点。
    Config {
        block_mode: 66,
        weight_quant: 2,
        color_quant: 20,
    },
    // quant_mode 5：h=0，base=7，48 位权重 + 61 位 192 级端点。
    Config {
        block_mode: 83,
        weight_quant: 5,
        color_quant: 19,
    },
    // quant_mode 8：h=1，base=4，64 位权重 + 45 位 48 级端点。
    Config {
        block_mode: 578,
        weight_quant: 8,
        color_quant: 13,
    },
];

/// 单档配置下的最优编码结果。
struct Fit {
    sse: u64,
    /// 量化后的 8 位端点（已按 RGB 和升序排列，避免蓝色反收缩）。
    e0: [u8; 4],
    e1: [u8; 4],
    /// 16 个纹素的权重索引（与已排序端点对应）。
    indices: [u8; 16],
}

/// 取指定量化等级下的权重反量化表（均为纯位编码、无 trit/quint）。
fn weight_table(quant: usize) -> &'static [u8] {
    debug_assert_eq!(BTQ_TRITS[quant], 0);
    debug_assert_eq!(BTQ_QUINTS[quant], 0);
    let count = 1usize << BTQ_BITS[quant];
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
fn encode_ise(values: &[u8], quant_level: usize) -> (u128, u32) {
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
fn expected_ise_bits(character_count: u32, quant_level: usize) -> u32 {
    let divisor = ISE_DIVISOR[quant_level] as u32 * 2 + 1;
    (ISE_SCALE[quant_level] as u32 * character_count).div_ceil(divisor)
}

/// 向 16 字节块的小端位流写入 `n` 位。
fn write_bits(pcb: &mut [u8; 16], pos: u32, n: u32, value: u128) {
    debug_assert!(pos + n <= 128);
    for i in 0..n {
        let bit = (value >> i) & 1;
        let p = pos + i;
        pcb[(p / 8) as usize] |= (bit as u8) << (p % 8);
    }
}

/// 最小二乘重拟合连续端点。
fn refit(indices: &[u8; 16], table: &[u8], pixels: &[[u8; 4]; 16]) -> [[u32; 4]; 2] {
    let mut cont = [[0u32; 4]; 2];
    for c in 0..4 {
        let mut saa = 0i64;
        let mut sbb = 0i64;
        let mut sab = 0i64;
        let mut sa = 0i64;
        let mut sb = 0i64;
        for i in 0..16 {
            let w = table[indices[i] as usize] as i64;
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
            let mean = ((sa + sb) / 16).clamp(0, 255) as u32;
            cont[0][c] = mean;
            cont[1][c] = mean;
        } else {
            cont[0][c] = ((sa * sbb - sb * sab) / det).clamp(0, 255) as u32;
            cont[1][c] = ((sb * saa - sa * sab) / det).clamp(0, 255) as u32;
        }
    }
    cont
}

/// 量化端点、约束端点顺序、为每像素搜索最佳权重索引并计算 SSE。
fn evaluate(config: Config, cont: &[[u32; 4]; 2], pixels: &[[u8; 4]; 16]) -> Fit {
    let table = weight_table(config.weight_quant);
    let (colors, _) = color_table(config.color_quant);
    let mut q0 = [0u8; 4];
    let mut q1 = [0u8; 4];
    for c in 0..4 {
        q0[c] = colors[quantize_color(cont[0][c], colors) as usize];
        q1[c] = colors[quantize_color(cont[1][c], colors) as usize];
    }
    // 直接端点格式在 c0 的 RGB 和大于 c1 时会启用蓝色反收缩，交换端点并反转索引即可规避。
    let sum0 = q0[0] as u32 + q0[1] as u32 + q0[2] as u32;
    let sum1 = q1[0] as u32 + q1[1] as u32 + q1[2] as u32;
    let swapped = sum0 > sum1;
    let (e0, e1) = if swapped { (q1, q0) } else { (q0, q1) };
    let max_k = table.len() - 1;
    let mut indices = [0u8; 16];
    let mut sse = 0u64;
    for i in 0..16 {
        let mut best_k = 0usize;
        let mut best_err = u64::MAX;
        for (k, &w) in table.iter().enumerate() {
            let mut err = 0u64;
            for c in 0..4 {
                let decoded = lerp32(q0[c] as i32, q1[c] as i32, w);
                let diff = decoded - pixels[i][c] as i32;
                err += (diff * diff) as u64;
            }
            if err < best_err {
                best_err = err;
                best_k = k;
            }
        }
        indices[i] = if swapped {
            (max_k - best_k) as u8
        } else {
            best_k as u8
        };
        sse += best_err;
    }
    Fit {
        sse,
        e0,
        e1,
        indices,
    }
}

/// 从一组初始连续端点出发做量化 + 索引重分配 + 端点重拟合迭代。
fn optimize(config: Config, initial: [[u32; 4]; 2], pixels: &[[u8; 4]; 16]) -> Fit {
    let table = weight_table(config.weight_quant);
    let mut best = evaluate(config, &initial, pixels);
    for _ in 0..3 {
        let refined = refit(&best.indices, table, pixels);
        let candidate = evaluate(config, &refined, pixels);
        if candidate.sse < best.sse {
            best = candidate;
        } else {
            break;
        }
    }
    best
}

/// 按配置打包 16 字节 ASTC 块。
fn pack(config: Config, fit: &Fit) -> [u8; 16] {
    let mut pcb = [0u8; 16];
    // 11 位块模式 + 2 位分区数（0 表示 1 分区）+ 4 位颜色格式 12（RGBA 直接 8 位）。
    write_bits(&mut pcb, 0, 11, config.block_mode as u128);
    write_bits(&mut pcb, 11, 2, 0);
    write_bits(&mut pcb, 13, 4, 12);

    let (colors, _) = color_table(config.color_quant);
    let c0 = quantize_color(fit.e0[0] as u32, colors);
    let c1 = quantize_color(fit.e1[0] as u32, colors);
    let c2 = quantize_color(fit.e0[1] as u32, colors);
    let c3 = quantize_color(fit.e1[1] as u32, colors);
    let c4 = quantize_color(fit.e0[2] as u32, colors);
    let c5 = quantize_color(fit.e1[2] as u32, colors);
    let c6 = quantize_color(fit.e0[3] as u32, colors);
    let c7 = quantize_color(fit.e1[3] as u32, colors);
    let color_indices = [c0, c1, c2, c3, c4, c5, c6, c7];
    let (color_stream, color_bits) = encode_ise(&color_indices, config.color_quant);
    debug_assert_eq!(color_bits, expected_ise_bits(8, config.color_quant));
    debug_assert_eq!(
        QUANT_MODE_TABLE[4 * 128 + (111 - ise_bitcount(16, config.weight_quant)) as usize] as usize,
        config.color_quant
    );
    write_bits(&mut pcb, 17, color_bits, color_stream);

    let (weight_stream, weight_bits) = encode_ise(&fit.indices, config.weight_quant);
    debug_assert_eq!(weight_bits, ise_bitcount(16, config.weight_quant));
    // 解码器把 pcb 字节反序并逐字节位反转后读取权重，因此权重流落在 pcb 最高位端且按位逆序。
    for p in 0..weight_bits {
        let bit = ((weight_stream >> p) & 1) as u8;
        let target = 127 - p;
        pcb[(target / 8) as usize] |= bit << (target % 8);
    }
    pcb
}

/// 生成通道 min/max 与最远像素对两组初始端点。
fn initial_endpoints(pixels: &[[u8; 4]; 16]) -> Vec<[[u32; 4]; 2]> {
    let mut lo = [255u32; 4];
    let mut hi = [0u32; 4];
    for p in pixels {
        for c in 0..4 {
            lo[c] = lo[c].min(p[c] as u32);
            hi[c] = hi[c].max(p[c] as u32);
        }
    }
    let (mut best_i, mut best_j, mut best_dist) = (0usize, 0usize, -1i64);
    for i in 0..16 {
        for j in 0..16 {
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
    vec![[lo, hi], farthest]
}

/// 将 4×4 行优先 RGBA8 像素编码为单个确定性 ASTC 4×4 LDR 块（16 字节）。
pub(super) fn encode_astc_4x4_block(pixels: &[[u8; 4]; 16]) -> [u8; 16] {
    let mut best: Option<(Fit, Config)> = None;
    for config in CONFIGS {
        let mut best_for_config = None;
        for initial in initial_endpoints(pixels) {
            let fit = optimize(config, initial, pixels);
            let better = best_for_config
                .as_ref()
                .is_none_or(|prev: &Fit| fit.sse < prev.sse);
            if better {
                best_for_config = Some(fit);
            }
        }
        let fit = best_for_config.expect("每组至少有一组初始端点");
        let better = best.as_ref().is_none_or(|(prev, prev_cfg)| {
            (fit.sse, config.weight_quant) < (prev.sse, prev_cfg.weight_quant)
        });
        if better {
            best = Some((fit, config));
        }
    }
    let (fit, config) = best.expect("至少会评估一档配置");
    pack(config, &fit)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 编码 → 解码闭环统计平均通道绝对误差。
    fn mean_error(pixels: &[[u8; 4]; 16]) -> f64 {
        let block = encode_astc_4x4_block(pixels);
        let mut decoded = [0u8; 64];
        super::super::astc::decode_astc_block(&block, &mut decoded, 4, 4, false);
        let mut total = 0u64;
        for i in 0..16 {
            for c in 0..4 {
                total += (pixels[i][c] as i32 - decoded[i * 4 + c] as i32).unsigned_abs() as u64;
            }
        }
        total as f64 / 64.0
    }

    #[test]
    fn astc_ise_encoder_matches_decoder_for_all_used_levels() {
        for quant in [2, 5, 8, 13, 19, 20] {
            let is_color = [13, 19, 20].contains(&quant);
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
        assert_eq!(mean_error(&solid), 0.0);
        let wtable = weight_table(2);
        let gradient = std::array::from_fn(|i| {
            let w = wtable[i % wtable.len()];
            [
                lerp32(12, 108, w) as u8,
                lerp32(240, 112, w) as u8,
                lerp32(30, 94, w) as u8,
                lerp32(100, 228, w) as u8,
            ]
        });
        assert_eq!(mean_error(&gradient), 0.0, "2 位权重线性渐变可精确表示");
    }

    #[test]
    fn astc_4x4_alpha_and_two_color_split_are_accurate() {
        let alpha = std::array::from_fn(|i| [90, 120, 150, (i as u8) * 16]);
        assert!(mean_error(&alpha) < 4.0);
        let split = std::array::from_fn(|i| {
            if i % 4 < 2 {
                [20, 40, 60, 200]
            } else {
                [210, 180, 150, 40]
            }
        });
        assert!(mean_error(&split) < 4.0);
    }

    #[test]
    fn astc_4x4_encode_is_deterministic() {
        // 沿同一权重方向变化的平滑渐变，并加入微小扰动。
        let pixels = std::array::from_fn(|i| {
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
            encode_astc_4x4_block(&pixels),
            encode_astc_4x4_block(&pixels)
        );
        assert!(mean_error(&pixels) < 6.0);
    }
}
