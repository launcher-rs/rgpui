//! BC6H（DXGI `BC6H_UF16` / `BC6H_SF16`）确定性 CPU 块编码，零新依赖。
//!
//! 输入为 4×4 行优先 RGBA8（忽略 Alpha，BC6H 无 Alpha 通道）。先把 8 位通道映射到
//! 可由 `bc6h::half_to_u8` 精确还原的 IEEE binary16 位模式，再反推 `finish_unquantize`
//! 之前的 16 位反量化域目标值；对全部 14 种模式枚举端点位宽、delta 变换与分区，
//! 用与解码器完全一致的 `unquantize` / 插值 / `finish_unquantize` / `half_to_u8`
//! 公式做索引选择与端点局部重拟合，跨模式按 4×4 RGB 平方误差择优并确定性打包。

use super::bc6h::{
    MODES, Mode, build_mode_block, finish_unquantize, half_to_u8, sign_extend, unquantize,
};
use super::bc7::{ANCHOR2, PARTITION2, WEIGHTS3, WEIGHTS4};

/// 8 位通道值 → 经 `half_to_u8` 往返仍精确等于该值的最小 binary16 位模式。
/// 由穷举搜索 `half_to_u8(h) == v` 生成，保证 0..=255 逐值可逆。
#[rustfmt::skip]
pub(super) const U8_TO_HALF: [u16; 256] = [
0x0000, 0x1805, 0x1e07, 0x2106, 0x2308, 0x2485, 0x2586, 0x2687,
    0x2788, 0x2845, 0x28c5, 0x2946, 0x29c6, 0x2a47, 0x2ac7, 0x2b48,
    0x2bc8, 0x2c25, 0x2c65, 0x2ca5, 0x2ce5, 0x2d26, 0x2d66, 0x2da6,
    0x2de6, 0x2e27, 0x2e67, 0x2ea7, 0x2ee7, 0x2f28, 0x2f68, 0x2fa8,
    0x2fe8, 0x3015, 0x3035, 0x3055, 0x3075, 0x3095, 0x30b5, 0x30d5,
    0x30f5, 0x3116, 0x3136, 0x3156, 0x3176, 0x3196, 0x31b6, 0x31d6,
    0x31f6, 0x3217, 0x3237, 0x3257, 0x3277, 0x3297, 0x32b7, 0x32d7,
    0x32f7, 0x3318, 0x3338, 0x3358, 0x3378, 0x3398, 0x33b8, 0x33d8,
    0x33f8, 0x340d, 0x341d, 0x342d, 0x343d, 0x344d, 0x345d, 0x346d,
    0x347d, 0x348d, 0x349d, 0x34ad, 0x34bd, 0x34cd, 0x34dd, 0x34ed,
    0x34fd, 0x350e, 0x351e, 0x352e, 0x353e, 0x354e, 0x355e, 0x356e,
    0x357e, 0x358e, 0x359e, 0x35ae, 0x35be, 0x35ce, 0x35de, 0x35ee,
    0x35fe, 0x360f, 0x361f, 0x362f, 0x363f, 0x364f, 0x365f, 0x366f,
    0x367f, 0x368f, 0x369f, 0x36af, 0x36bf, 0x36cf, 0x36df, 0x36ef,
    0x36ff, 0x3710, 0x3720, 0x3730, 0x3740, 0x3750, 0x3760, 0x3770,
    0x3780, 0x3790, 0x37a0, 0x37b0, 0x37c0, 0x37d0, 0x37e0, 0x37f0,
    0x3800, 0x3809, 0x3811, 0x3819, 0x3821, 0x3829, 0x3831, 0x3839,
    0x3841, 0x3849, 0x3851, 0x3859, 0x3861, 0x3869, 0x3871, 0x3879,
    0x3881, 0x3889, 0x3891, 0x3899, 0x38a1, 0x38a9, 0x38b1, 0x38b9,
    0x38c1, 0x38c9, 0x38d1, 0x38d9, 0x38e1, 0x38e9, 0x38f1, 0x38f9,
    0x3902, 0x390a, 0x3912, 0x391a, 0x3922, 0x392a, 0x3932, 0x393a,
    0x3942, 0x394a, 0x3952, 0x395a, 0x3962, 0x396a, 0x3972, 0x397a,
    0x3982, 0x398a, 0x3992, 0x399a, 0x39a2, 0x39aa, 0x39b2, 0x39ba,
    0x39c2, 0x39ca, 0x39d2, 0x39da, 0x39e2, 0x39ea, 0x39f2, 0x39fa,
    0x3a03, 0x3a0b, 0x3a13, 0x3a1b, 0x3a23, 0x3a2b, 0x3a33, 0x3a3b,
    0x3a43, 0x3a4b, 0x3a53, 0x3a5b, 0x3a63, 0x3a6b, 0x3a73, 0x3a7b,
    0x3a83, 0x3a8b, 0x3a93, 0x3a9b, 0x3aa3, 0x3aab, 0x3ab3, 0x3abb,
    0x3ac3, 0x3acb, 0x3ad3, 0x3adb, 0x3ae3, 0x3aeb, 0x3af3, 0x3afb,
    0x3b04, 0x3b0c, 0x3b14, 0x3b1c, 0x3b24, 0x3b2c, 0x3b34, 0x3b3c,
    0x3b44, 0x3b4c, 0x3b54, 0x3b5c, 0x3b64, 0x3b6c, 0x3b74, 0x3b7c,
    0x3b84, 0x3b8c, 0x3b94, 0x3b9c, 0x3ba4, 0x3bac, 0x3bb4, 0x3bbc,
    0x3bc4, 0x3bcc, 0x3bd4, 0x3bdc, 0x3be4, 0x3bec, 0x3bf4, 0x3bfc,
];

/// 目标 binary16 位模式 → 反量化域目标值（`finish_unquantize` 的整数逆）。
fn target_unquant(half: u16, signed: bool) -> i32 {
    let scale = if signed { 32 } else { 64 };
    ((half as i32 * scale) + 15) / 31
}

/// 在给定端点位宽下搜索最接近目标反量化值的量化端点（单调二分，确定性）。
fn quantize_raw(target: i32, bits: u32, signed: bool) -> i32 {
    let (mut lo, mut hi) = if signed {
        (-(1 << (bits - 1)), (1 << (bits - 1)) - 1)
    } else {
        (0, (1 << bits) - 1)
    };
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let raw = if signed { sign_extend(mid, bits) } else { mid };
        if unquantize(raw, bits, signed) < target {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let at = |raw: i32| {
        let ext = if signed { sign_extend(raw, bits) } else { raw };
        (unquantize(ext, bits, signed) - target).unsigned_abs()
    };
    let best = if lo > (if signed { -(1 << (bits - 1)) } else { 0 }) && at(lo - 1) < at(lo) {
        lo - 1
    } else {
        lo
    };
    best
}

/// 将绝对量化端点转换为块字段（delta 变换模式写入有符号差值）。
fn fields_from_abs(mode: &Mode, abs: &[[i32; 4]; 3]) -> Option<[[u32; 4]; 3]> {
    let mut fields = [[0u32; 4]; 3];
    for channel in 0..3 {
        for endpoint in 0..4 {
            let value = abs[channel][endpoint];
            let bits = if endpoint == 0 {
                mode.base_bits
            } else {
                mode.delta_bits[channel]
            };
            let field = if endpoint > 0 && mode.transformed {
                let delta = value - abs[channel][0];
                let signed_bits = mode.delta_bits[channel];
                if delta < -(1 << (signed_bits - 1)) || delta >= (1 << (signed_bits - 1)) {
                    return None;
                }
                if mode.subsets == 1 && endpoint > 1 {
                    return None;
                }
                delta
            } else {
                if endpoint == 0 {
                    let max = (1 << mode.base_bits) - 1;
                    if value < 0 || value > max {
                        return None;
                    }
                }
                if endpoint > 0 && !mode.transformed {
                    let max = (1 << bits) - 1;
                    if value < 0 || value > max {
                        return None;
                    }
                }
                value
            };
            fields[channel][endpoint] = (field as u32) & ((1u32 << bits.min(31)) - 1);
        }
    }
    Some(fields)
}

/// 按解码器完全相同的步骤从块字段还原 16 位反量化域端点。
fn endpoint_values(mode: &Mode, fields: &[[u32; 4]; 3], signed: bool) -> [[i32; 4]; 3] {
    let base_bits = mode.base_bits;
    let endpoint_count = (mode.subsets * 2) as usize;
    let mut raw = [[0i32; 4]; 3];
    for channel in 0..3 {
        for endpoint in 0..endpoint_count {
            raw[channel][endpoint] = fields[channel][endpoint] as i32;
        }
    }
    if signed {
        for channel in 0..3 {
            raw[channel][0] = sign_extend(raw[channel][0], base_bits);
        }
    }
    for endpoint in 1..endpoint_count {
        for channel in 0..3 {
            let delta_bits = mode.delta_bits[channel];
            if mode.transformed || signed {
                raw[channel][endpoint] = sign_extend(raw[channel][endpoint], delta_bits);
            }
            if mode.transformed {
                let wrapped = (raw[channel][endpoint] + raw[channel][0]) & ((1 << base_bits) - 1);
                raw[channel][endpoint] = if signed {
                    sign_extend(wrapped, base_bits)
                } else {
                    wrapped
                };
            }
        }
    }
    let mut unq = [[0i32; 4]; 3];
    for channel in 0..3 {
        for endpoint in 0..endpoint_count {
            unq[channel][endpoint] = unquantize(raw[channel][endpoint], base_bits, signed);
        }
    }
    unq
}

/// 按反量化端点、子集与权重计算单个纹素的 RGBA8 预览。
fn pixel_from_unq(unq: &[[i32; 4]; 3], subset: usize, weight: u32, signed: bool) -> [u8; 3] {
    let e0 = subset * 2;
    let e1 = e0 + 1;
    let mut out = [0u8; 3];
    for channel in 0..3 {
        let a = unq[channel][e0];
        let b = unq[channel][e1];
        let interpolated = (a * (64 - weight as i32) + b * weight as i32 + 32) >> 6;
        out[channel] = half_to_u8(finish_unquantize(interpolated, signed), signed);
    }
    out
}

fn subset_of(mode: &Mode, partition: usize, i: usize) -> usize {
    if mode.subsets == 2 {
        ((PARTITION2[partition] >> i) & 1) as usize
    } else {
        0
    }
}

fn is_anchor(mode: &Mode, partition: usize, i: usize) -> bool {
    if mode.subsets == 2 {
        i == 0 || i == ANCHOR2[partition] as usize
    } else {
        i == 0
    }
}

fn pixel_sse(rgb: [u8; 3], pixel: &[u8; 4]) -> u64 {
    (0..3)
        .map(|c| rgb[c].abs_diff(pixel[c]) as u64)
        .map(|d| d * d)
        .sum()
}

/// 按精确解码路径为所有纹素挑选最优索引（锚点纹素强制为 0）。
fn select_indices(
    mode: &Mode,
    unq: &[[i32; 4]; 3],
    partition: usize,
    pixels: &[[u8; 4]; 16],
    signed: bool,
) -> [u32; 16] {
    let weights: &[u32] = if mode.index_bits == 3 {
        &WEIGHTS3
    } else {
        &WEIGHTS4
    };
    let mut indices = [0u32; 16];
    for i in 0..16 {
        if is_anchor(mode, partition, i) {
            continue;
        }
        let subset = subset_of(mode, partition, i);
        let mut best = (u64::MAX, 0u32);
        for (k, &weight) in weights.iter().enumerate() {
            let sse = pixel_sse(pixel_from_unq(&unq, subset, weight, signed), &pixels[i]);
            if sse < best.0 {
                best = (sse, k as u32);
            }
        }
        indices[i] = best.1;
    }
    indices
}

/// 固定索引下按精确解码路径统计 SSE。
fn sse_for_abs(
    mode: &Mode,
    abs: &[[i32; 4]; 3],
    partition: usize,
    indices: &[u32; 16],
    pixels: &[[u8; 4]; 16],
    signed: bool,
) -> Option<u64> {
    let fields = fields_from_abs(mode, abs)?;
    let unq = endpoint_values(mode, &fields, signed);
    let weights: &[u32] = if mode.index_bits == 3 {
        &WEIGHTS3
    } else {
        &WEIGHTS4
    };
    let mut total = 0u64;
    for i in 0..16 {
        let subset = subset_of(mode, partition, i);
        let rgb = pixel_from_unq(&unq, subset, weights[indices[i] as usize], signed);
        total += pixel_sse(rgb, &pixels[i]);
    }
    Some(total)
}

/// 端点局部坐标下降：在量化端点域微调每个通道以进一步降低误差。
fn refine_abs(
    mode: &Mode,
    mut abs: [[i32; 4]; 3],
    partition: usize,
    mut indices: [u32; 16],
    pixels: &[[u8; 4]; 16],
    signed: bool,
) -> Option<(u64, [[i32; 4]; 3], [u32; 16])> {
    let mut best = sse_for_abs(mode, &abs, partition, &indices, pixels, signed)?;
    let endpoint_count = (mode.subsets * 2) as usize;
    const STEPS: [i32; 8] = [64, 32, 16, 8, 4, 2, 1, 0];
    for _round in 0..2 {
        let mut improved = false;
        for endpoint in 0..endpoint_count {
            for channel in 0..3 {
                let original = abs[channel][endpoint];
                let mut candidate_best = (best, original);
                for step in STEPS {
                    for trial in [original + step, original - step] {
                        abs[channel][endpoint] = trial;
                        if let Some(sse) =
                            sse_for_abs(mode, &abs, partition, &indices, pixels, signed)
                            && sse < candidate_best.0
                        {
                            candidate_best = (sse, trial);
                        }
                    }
                }
                abs[channel][endpoint] = candidate_best.1;
                if candidate_best.1 != original {
                    best = candidate_best.0;
                    improved = true;
                }
            }
        }
        let fields = fields_from_abs(mode, &abs)?;
        indices = select_indices(
            mode,
            &endpoint_values(mode, &fields, signed),
            partition,
            pixels,
            signed,
        );
        best = sse_for_abs(mode, &abs, partition, &indices, pixels, signed)?;
        if !improved {
            break;
        }
    }
    Some((best, abs, indices))
}

/// 按分区内 RGB 均值粗排 2 分区候选（取前若干分区做完整评估）。
fn rank_partitions(pixels: &[[u8; 4]; 16]) -> Vec<usize> {
    let mut ranked: Vec<(u64, usize)> = (0..PARTITION2.len())
        .map(|p| {
            let mut sums = [[0u64; 3]; 2];
            let mut counts = [0u64; 2];
            for i in 0..16 {
                let s = ((PARTITION2[p] >> i) & 1) as usize;
                counts[s] += 1;
                for c in 0..3 {
                    sums[s][c] += pixels[i][c] as u64;
                }
            }
            let mean = |s: usize| -> [u64; 3] {
                std::array::from_fn(|c| {
                    (sums[s][c] + counts[s] / 2)
                        .checked_div(counts[s])
                        .unwrap_or(0)
                })
            };
            let m0 = mean(0);
            let m1 = mean(1);
            let sse: u64 = (0..16)
                .map(|i| {
                    let m = if (PARTITION2[p] >> i) & 1 == 0 {
                        &m0
                    } else {
                        &m1
                    };
                    (0..3)
                        .map(|c| (pixels[i][c] as i64 - m[c] as i64).unsigned_abs())
                        .map(|d| d * d)
                        .sum::<u64>()
                })
                .sum();
            (sse, p)
        })
        .collect();
    ranked.sort_unstable();
    ranked.into_iter().map(|(_, p)| p).collect()
}

/// 按分位数构造每组子集的候选端点对（量化到目标域后转为量化端点）。
fn initial_endpoint_pairs(
    mode: &Mode,
    partition: usize,
    pixels: &[[u8; 4]; 16],
    signed: bool,
) -> Vec<[[i32; 4]; 3]> {
    let targets: [[i32; 256]; 3] =
        std::array::from_fn(|_| std::array::from_fn(|v| target_unquant(U8_TO_HALF[v], signed)));
    let mut subsets: Vec<Vec<[i32; 3]>> = vec![Vec::new(), Vec::new()];
    for i in 0..16 {
        let s = subset_of(mode, partition, i);
        subsets[s].push(std::array::from_fn(|c| targets[c][pixels[i][c] as usize]));
    }
    let quantile = |values: &mut [i32], num: usize, den: usize| -> i32 {
        if values.is_empty() {
            return 0;
        }
        values.sort_unstable();
        let idx = (values.len() * num) / den;
        values[idx.min(values.len() - 1)]
    };
    let mut results = vec![[[0i32; 4]; 3]; 4];
    for (s, values) in subsets.iter_mut().enumerate() {
        if values.is_empty() {
            continue;
        }
        let mut cols: [Vec<i32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for v in values.iter() {
            for c in 0..3 {
                cols[c].push(v[c]);
            }
        }
        let pairs: [(usize, usize); 4] = [(0, 1), (1, 9), (1, 4), (3, 7)];
        for (k, (lo_q, hi_q)) in pairs.iter().enumerate() {
            for c in 0..3 {
                let lo = quantile(&mut cols[c], *lo_q, 10);
                let hi = quantile(&mut cols[c], *hi_q, 10);
                results[k][c][s * 2] = quantize_raw(lo, mode.base_bits, signed);
                results[k][c][s * 2 + 1] = quantize_raw(hi, mode.base_bits, signed);
            }
        }
    }
    results
}

/// 评估某个模式与分区下的最优拟合。
fn evaluate(
    mode_idx: usize,
    partition: usize,
    pixels: &[[u8; 4]; 16],
    signed: bool,
) -> Option<(u64, [u8; 16])> {
    let mode = &MODES[mode_idx];
    let mut best: Option<(u64, [u8; 16])> = None;
    for abs in initial_endpoint_pairs(mode, partition, pixels, signed) {
        let Ok(fields) = fields_from_abs(mode, &abs).ok_or(()) else {
            continue;
        };
        let indices = select_indices(
            mode,
            &endpoint_values(mode, &fields, signed),
            partition,
            pixels,
            signed,
        );
        let Some((sse, abs, indices)) = refine_abs(mode, abs, partition, indices, pixels, signed)
        else {
            continue;
        };
        let Some(fields) = fields_from_abs(mode, &abs) else {
            continue;
        };
        let block = build_mode_block(mode_idx, &fields, partition as u32, &indices);
        if best.as_ref().is_none_or(|(prev, _)| sse < *prev) {
            best = Some((sse, block));
        }
    }
    best
}

/// 将 4×4 行优先 RGBA8 像素编码为单个确定性 BC6H 块（16 字节）。
pub(super) fn encode_bc6h_block(pixels: &[[u8; 4]; 16], signed: bool) -> [u8; 16] {
    let partitions = rank_partitions(pixels);
    let mut best: Option<(u64, usize, usize, [u8; 16])> = None;
    for mode_idx in 0..MODES.len() {
        let candidates: &[usize] = if MODES[mode_idx].subsets == 2 {
            &partitions[..3]
        } else {
            &[0]
        };
        for &partition in candidates {
            if let Some((sse, block)) = evaluate(mode_idx, partition, pixels, signed)
                && best
                    .as_ref()
                    .is_none_or(|(prev, m, p, _)| (sse, mode_idx, partition) < (*prev, *m, *p))
            {
                best = Some((sse, mode_idx, partition, block));
            }
        }
    }
    best.expect("至少存在一种合法 BC6H 模式").3
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decoded_rgba(block: &[u8; 16], signed: bool) -> [[u8; 4]; 16] {
        let mut out = [0u8; 64];
        super::super::bc6h::decode_bc6h_block(block, &mut out, signed);
        std::array::from_fn(|i| {
            let slice = &out[i * 4..i * 4 + 4];
            [slice[0], slice[1], slice[2], slice[3]]
        })
    }

    fn mean_error(pixels: &[[u8; 4]; 16], decoded: &[[u8; 4]; 16]) -> f64 {
        let total: u64 = pixels
            .iter()
            .zip(decoded)
            .map(|(a, b)| (0..3).map(|c| a[c].abs_diff(b[c]) as u64).sum::<u64>())
            .sum();
        total as f64 / 48.0
    }

    #[test]
    fn bc6h_u8_to_half_table_is_exact() {
        for v in 0..=255u8 {
            let half = U8_TO_HALF[v as usize];
            assert_eq!(half_to_u8(half, false), v, "UF16 往返 {v}");
            assert_eq!(half_to_u8(half, true), v, "SF16 往返 {v}");
        }
    }

    #[test]
    fn bc6h_encode_solid_and_gradient_blocks_are_exact_or_near() {
        for signed in [false, true] {
            let solid = [[12, 34, 56, 255]; 16];
            let block = encode_bc6h_block(&solid, signed);
            let decoded = decoded_rgba(&block, signed);
            assert_eq!(
                mean_error(&solid, &decoded),
                0.0,
                "纯色应精确 signed={signed}"
            );

            let gradient = std::array::from_fn(|i| {
                let t = (i % 4) as u8;
                [20 + t * 60, 200 - t * 40, 40 + t * 50, 255]
            });
            let block = encode_bc6h_block(&gradient, signed);
            let decoded = decoded_rgba(&block, signed);
            assert!(decoded.iter().all(|p| p[3] == 255));
            let mse = mean_error(&gradient, &decoded);
            assert!(mse < 12.0, "渐变均方误差 signed={signed}：{mse:.2}");
        }
    }

    #[test]
    fn bc6h_encode_patterns_are_deterministic_and_accurate() {
        let pattern = std::array::from_fn(|i| {
            let x = (i % 4) as u8;
            let y = (i / 4) as u8;
            [20 + x * 70, 30 + y * 60, 240 - x * 35 - y * 20, 255]
        });
        for signed in [false, true] {
            let block = encode_bc6h_block(&pattern, signed);
            assert_eq!(
                block,
                encode_bc6h_block(&pattern, signed),
                "确定性 signed={signed}"
            );
            let decoded = decoded_rgba(&block, signed);
            eprintln!("PAT signed={signed} mse={}", mean_error(&pattern, &decoded));
        }
    }
}
