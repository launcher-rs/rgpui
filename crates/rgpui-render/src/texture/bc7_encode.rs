//! RGBA8 → BC7/BPTC 确定性 CPU 块编码（模式 1 / 6 / 7）。
//!
//! 与 [`super::bc7`] 的解码器共用模式表、分区表、锚点规则与端点展开/插值公式，
//! 保证「RGBA8 → 编码 → KTX2 → 解码 → RGBA8」闭环无系统时钟、逐字节可复现。
//! 模式 6 提供 8 位端点精度与 4 位权重；模式 7 与模式 1 提供 2 子集分区，
//! 通过粗分区排序选出候选分区，再以最小二乘端点拟合 + 索引重分配迭代优化。

use super::bc7::{MODES, expand_endpoint, interpolate, is_anchor, subset, weights};

/// BC7 模式 1：2 子集 RGB，7 位端点（6 位 + 共享 P 位），3 位索引。
const MODE_RGB_2SUB: usize = 1;
/// BC7 模式 6：1 子集 RGBA，8 位端点（7 位 + 独立 P 位），4 位索引。
const MODE_RGBA_HIGH: usize = 6;
/// BC7 模式 7：2 子集 RGBA，6 位端点（5 位 + 独立 P 位），2 位索引。
const MODE_RGBA_2SUB: usize = 7;
/// 每个 2 子集模式参与完整优化的候选分区数。
const PARTITION_CANDIDATES: usize = 4;

/// 从最低位起写入小端位流。
struct BitWriter {
    value: u128,
    pos: u32,
}

impl BitWriter {
    fn new() -> Self {
        Self { value: 0, pos: 0 }
    }

    fn write(&mut self, value: u32, bits: u32) {
        debug_assert!(bits <= 32);
        if bits == 0 {
            return;
        }
        debug_assert!(bits == 32 || value < (1u32 << bits));
        self.value |= (value as u128) << self.pos;
        self.pos += bits;
    }

    fn finish(self) -> [u8; 16] {
        assert!(self.pos <= 128, "BC7 块位流不能超过 128 位");
        self.value.to_le_bytes()
    }
}

/// 单个模式 / 分区下的最优编码结果。
struct Fit {
    /// 量化后的端点原始位值（未含 P 位），按端点 R/G/B/A 排列。
    raw: [[u32; 4]; 6],
    /// 每个端点的 P 位（共享 P 位模式下同子集两个端点相同）。
    pbits: [u32; 6],
    /// 16 个纹素的最佳索引。
    indices: [u32; 16],
    /// 与原始 RGBA8 像素的平方误差和。
    sse: u64,
}

/// 活动通道数（模式 1 仅 RGB，解码器 Alpha 恒为 255）。
fn channels(mode: &super::bc7::Mode) -> usize {
    if mode.alpha_bits == 0 { 3 } else { 4 }
}

/// 将 8 位目标值量化为 `data_bits + 1` 位的端点值（最低位等于 `pbit`）。
fn quantize_channel(target: u32, data_bits: u32, pbit: u32) -> u32 {
    let width = data_bits + 1;
    let max_v = (1u32 << width) - 1;
    let ideal = ((target * max_v + 127) / 255).min(max_v);
    let mut best = (ideal & !1) | pbit;
    if best > max_v {
        best = best.saturating_sub(2);
    }
    let mut best_err = (expand_endpoint(best, width) as i32 - target as i32).abs();
    for delta in [-2i32, -1, 1, 2] {
        let v = best as i32 + delta;
        if v < 0 || v > max_v as i32 || (v as u32 & 1) != pbit {
            continue;
        }
        let err = (expand_endpoint(v as u32, width) as i32 - target as i32).abs();
        if err < best_err {
            best_err = err;
            best = v as u32;
        }
    }
    best
}

/// 端点分组的 P 位数量与所属端点下标。
fn pbit_groups(mode: &super::bc7::Mode) -> Vec<Vec<usize>> {
    let endpoint_count = (mode.subsets * 2) as usize;
    if mode.endpoint_pbits {
        (0..endpoint_count).map(|e| vec![e]).collect()
    } else if mode.shared_pbits {
        (0..mode.subsets as usize)
            .map(|s| vec![2 * s, 2 * s + 1])
            .collect()
    } else {
        Vec::new()
    }
}

/// 按当前连续端点为每个 P 位分组挑选使量化误差最小的 P 位。
fn initial_pbits(mode: &super::bc7::Mode, cont: &[[[u32; 4]; 2]; 2]) -> [u32; 6] {
    let mut pbits = [0u32; 6];
    let ch = channels(mode);
    let colour_width = mode.colour_bits + 1;
    let alpha_width = if mode.alpha_bits > 0 {
        mode.alpha_bits + 1
    } else {
        0
    };
    for group in pbit_groups(mode) {
        let mut best_p = 0u32;
        let mut best_err = i64::MAX;
        for p in 0..2 {
            let mut err = 0i64;
            for &e in &group {
                let s = e / 2;
                let half = e % 2;
                for c in 0..ch {
                    let w = if c < 3 { colour_width } else { alpha_width };
                    let target = cont[s][half][c];
                    let v = quantize_channel(target, w - 1, p);
                    err += (expand_endpoint(v, w) as i64 - target as i64).abs();
                }
            }
            if err < best_err {
                best_err = err;
                best_p = p;
            }
        }
        for e in group {
            pbits[e] = best_p;
        }
    }
    pbits
}

/// 量化端点、为每像素搜索最佳索引并计算 SSE。
fn evaluate(
    mode_idx: usize,
    partition: usize,
    cont: &[[[u32; 4]; 2]; 2],
    pbits: &[u32; 6],
    pixels: &[[u8; 4]; 16],
) -> Fit {
    let m = &MODES[mode_idx];
    let ch = channels(m);
    let colour_width = m.colour_bits + 1;
    let alpha_width = if m.alpha_bits > 0 {
        m.alpha_bits + 1
    } else {
        0
    };
    let mut raw = [[0u32; 4]; 6];
    let mut eff = [[255u32; 4]; 6];
    for s in 0..m.subsets as usize {
        for half in 0..2 {
            let e = 2 * s + half;
            let p = pbits[e];
            for c in 0..ch {
                let w = if c < 3 { colour_width } else { alpha_width };
                let v = quantize_channel(cont[s][half][c], w - 1, p);
                raw[e][c] = v >> 1;
                eff[e][c] = expand_endpoint(v, w);
            }
        }
    }

    let table = weights(m.index_bits);
    let mut indices = [0u32; 16];
    let mut sse = 0u64;
    for i in 0..16 {
        let s = subset(m.subsets, partition, i);
        let (e0, e1) = (eff[2 * s], eff[2 * s + 1]);
        let max_index = 1u32 << (m.index_bits - is_anchor(m.subsets, partition, i) as u32);
        let mut best_index = 0u32;
        let mut best_err = u64::MAX;
        for (k, &weight) in table.iter().enumerate() {
            if k as u32 >= max_index {
                break;
            }
            let mut err = 0u64;
            for c in 0..ch {
                let diff = interpolate(e0[c], e1[c], weight) as i32 - pixels[i][c] as i32;
                err += (diff * diff) as u64;
            }
            if err < best_err {
                best_err = err;
                best_index = k as u32;
            }
        }
        indices[i] = best_index;
        // 无 Alpha 通道的模式解码后 Alpha 恒为 255，将其误差计入总分以便跨模式公平比较。
        let alpha_err = if ch < 4 {
            let diff = 255 - pixels[i][3] as i32;
            (diff * diff) as u64
        } else {
            0
        };
        sse += best_err + alpha_err;
    }
    Fit {
        raw,
        pbits: *pbits,
        indices,
        sse,
    }
}

/// 最小二乘重拟合连续端点。
fn refit(
    mode_idx: usize,
    partition: usize,
    fit: &Fit,
    pixels: &[[u8; 4]; 16],
) -> [[[u32; 4]; 2]; 2] {
    let m = &MODES[mode_idx];
    let ch = channels(m);
    let table = weights(m.index_bits);
    let mut cont = [[[0u32; 4]; 2]; 2];
    for s in 0..m.subsets as usize {
        for c in 0..ch {
            let mut saa = 0i64;
            let mut sbb = 0i64;
            let mut sab = 0i64;
            let mut sa = 0i64;
            let mut sb = 0i64;
            for i in 0..16 {
                if subset(m.subsets, partition, i) != s {
                    continue;
                }
                let w = table[fit.indices[i] as usize] as i64;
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
                cont[s][0][c] = mean;
                cont[s][1][c] = mean;
            } else {
                cont[s][0][c] = ((sa * sbb - sb * sab) / det).clamp(0, 255) as u32;
                cont[s][1][c] = ((sb * saa - sa * sab) / det).clamp(0, 255) as u32;
            }
        }
        for c in ch..4 {
            cont[s][0][c] = 255;
            cont[s][1][c] = 255;
        }
    }
    cont
}

/// 从一组初始连续端点出发做量化 + 索引重分配 + 端点重拟合迭代。
fn optimize_candidate(
    mode_idx: usize,
    partition: usize,
    initial: [[[u32; 4]; 2]; 2],
    pixels: &[[u8; 4]; 16],
) -> Fit {
    let m = &MODES[mode_idx];
    let mut pbits = initial_pbits(m, &initial);
    let mut best = evaluate(mode_idx, partition, &initial, &pbits, pixels);
    let groups = pbit_groups(m);
    let mut cont = initial;
    for _ in 0..3 {
        let refined = refit(mode_idx, partition, &best, pixels);
        let candidate = evaluate(mode_idx, partition, &refined, &pbits, pixels);
        let mut improved = false;
        if candidate.sse < best.sse {
            best = candidate;
            cont = refined;
            improved = true;
        }
        // 尝试翻转每个独立（或共享）P 位分组，保留误差更低的选择。
        for group in &groups {
            let mut trial = pbits;
            for &e in group {
                trial[e] ^= 1;
            }
            let candidate = evaluate(mode_idx, partition, &cont, &trial, pixels);
            if candidate.sse < best.sse {
                best = candidate;
                pbits = trial;
                improved = true;
            }
        }
        if !improved {
            break;
        }
    }
    best
}

/// 生成每个子集的两组初始连续端点：通道 min/max 与最远像素对。
fn initial_endpoints(
    mode_idx: usize,
    partition: usize,
    pixels: &[[u8; 4]; 16],
) -> Vec<[[[u32; 4]; 2]; 2]> {
    let m = &MODES[mode_idx];
    let ch = channels(m);
    let mut min_max = [[[0u32; 4]; 2]; 2];
    let mut farthest = [[[0u32; 4]; 2]; 2];
    for s in 0..m.subsets as usize {
        let mut lo = [255u32; 4];
        let mut hi = [0u32; 4];
        let mut members = [0usize; 16];
        let mut count = 0usize;
        for i in 0..16 {
            if subset(m.subsets, partition, i) == s {
                members[count] = i;
                count += 1;
                for c in 0..ch {
                    lo[c] = lo[c].min(pixels[i][c] as u32);
                    hi[c] = hi[c].max(pixels[i][c] as u32);
                }
            }
        }
        min_max[s][0] = lo;
        min_max[s][1] = hi;
        let (mut best_i, mut best_j, mut best_dist) = (members[0], members[0], -1i64);
        for &i in &members[..count] {
            for &j in &members[..count] {
                let mut dist = 0i64;
                for c in 0..ch {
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
        for c in 0..ch {
            farthest[s][0][c] = pixels[best_i][c] as u32;
            farthest[s][1][c] = pixels[best_j][c] as u32;
        }
        for c in ch..4 {
            min_max[s][0][c] = 255;
            min_max[s][1][c] = 255;
            farthest[s][0][c] = 255;
            farthest[s][1][c] = 255;
        }
    }
    vec![min_max, farthest]
}

/// 2 子集模式的粗分区排序：按子集均值的 SSE 升序挑前若干候选分区。
fn rank_partitions(mode_idx: usize, pixels: &[[u8; 4]; 16]) -> Vec<usize> {
    let m = &MODES[mode_idx];
    let ch = channels(m);
    let mut ranked = Vec::with_capacity(64);
    for p in 0..64 {
        let mut sum = [[0i64; 4]; 2];
        let mut count = [0i64; 2];
        for i in 0..16 {
            let s = subset(2, p, i);
            count[s] += 1;
            for c in 0..ch {
                sum[s][c] += pixels[i][c] as i64;
            }
        }
        let mut sse = 0i64;
        for i in 0..16 {
            let s = subset(2, p, i);
            for c in 0..ch {
                let mean = sum[s][c] / count[s].max(1);
                let diff = pixels[i][c] as i64 - mean;
                sse += diff * diff;
            }
        }
        ranked.push((sse, p));
    }
    ranked.sort_unstable();
    ranked
        .into_iter()
        .take(PARTITION_CANDIDATES)
        .map(|(_, p)| p)
        .collect()
}

/// 按模式与分区的字段布局打包为 16 字节块。
fn pack(mode_idx: usize, partition: usize, fit: &Fit) -> [u8; 16] {
    let m = &MODES[mode_idx];
    let mut w = BitWriter::new();
    // 模式前缀为 mode 个 0 后跟一个 1（小端位流中 1 位于第 mode 位）。
    w.write(1 << mode_idx, mode_idx as u32 + 1);
    if m.partition_bits > 0 {
        w.write(partition as u32, m.partition_bits);
    }
    w.write(0, m.rotation_bits);
    w.write(0, m.index_select_bits);
    let count = (m.subsets * 2) as usize;
    for c in 0..3 {
        for e in 0..count {
            w.write(fit.raw[e][c], m.colour_bits);
        }
    }
    for e in 0..count {
        w.write(fit.raw[e][3], m.alpha_bits);
    }
    if m.endpoint_pbits {
        for e in 0..count {
            w.write(fit.pbits[e], 1);
        }
    } else if m.shared_pbits {
        for s in 0..m.subsets as usize {
            w.write(fit.pbits[2 * s], 1);
        }
    }
    for i in 0..16 {
        let bits = m.index_bits - is_anchor(m.subsets, partition, i) as u32;
        w.write(fit.indices[i], bits);
    }
    w.finish()
}

/// 将 4×4 行优先 RGBA8 像素编码为单个确定性 BC7 块（16 字节）。
pub(super) fn encode_bc7_block(pixels: &[[u8; 4]; 16]) -> [u8; 16] {
    let mut best: Option<(u64, usize, usize, [u8; 16])> = None;
    let mut consider = |mode_idx: usize, partition: usize, fit: Fit| {
        let block = pack(mode_idx, partition, &fit);
        let key = (fit.sse, mode_idx, partition);
        if best
            .as_ref()
            .is_none_or(|(sse, m, p, _)| key < (*sse, *m, *p))
        {
            best = Some((fit.sse, mode_idx, partition, block));
        }
    };
    // 模式 6 无分区，始终参与。
    for initial in initial_endpoints(MODE_RGBA_HIGH, 0, pixels) {
        let fit = optimize_candidate(MODE_RGBA_HIGH, 0, initial, pixels);
        consider(MODE_RGBA_HIGH, 0, fit);
    }
    // 模式 7（RGBA 2 子集）与模式 1（RGB 2 子集）各取粗排序靠前的分区。
    for mode_idx in [MODE_RGBA_2SUB, MODE_RGB_2SUB] {
        for partition in rank_partitions(mode_idx, pixels) {
            for initial in initial_endpoints(mode_idx, partition, pixels) {
                let fit = optimize_candidate(mode_idx, partition, initial, pixels);
                consider(mode_idx, partition, fit);
            }
        }
    }
    best.expect("至少会评估模式 6").3
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 按编码 → 解码闭环统计平均通道绝对误差。
    fn mean_error(pixels: &[[u8; 4]; 16], channels: usize) -> f64 {
        let block = encode_bc7_block(pixels);
        let mut decoded = [0u8; 64];
        super::super::bc7::decode_bc7_block(&block, &mut decoded);
        let mut total = 0u64;
        for i in 0..16 {
            for c in 0..channels {
                total += (pixels[i][c] as i32 - decoded[i * 4 + c] as i32).unsigned_abs() as u64;
            }
        }
        total as f64 / (16 * channels) as f64
    }

    #[test]
    fn bc7_encode_solid_and_gradient_blocks_are_exact() {
        let solid = [[12, 34, 56, 254]; 16];
        assert_eq!(mean_error(&solid, 4), 0.0);
        // 模式 6 单端点 P 位被 4 个通道共享：偶数 RGB + 不透明 Alpha 存在 1/255 的量化权衡。
        assert!(mean_error(&[[12, 34, 56, 255]; 16], 4) < 0.5);
        let lerp = |a: u32, b: u32, w: u32| (((64 - w) * a + w * b + 32) >> 6) as u8;
        let gradient = std::array::from_fn(|i| {
            let w = weights(4)[i];
            [
                lerp(12, 108, w),
                lerp(240, 112, w),
                lerp(30, 94, w),
                lerp(100, 228, w),
            ]
        });
        assert_eq!(mean_error(&gradient, 4), 0.0, "4 位权重线性渐变可精确表示");
    }

    #[test]
    fn bc7_encode_reproduces_alpha_and_two_subset_split() {
        let alpha = std::array::from_fn(|i| {
            let a = (i as u8) * 16;
            [90, 120, 150, a]
        });
        assert!(mean_error(&alpha, 4) < 2.0);
        let split = std::array::from_fn(|i| {
            if i % 4 < 2 {
                [20, 40, 60, 200]
            } else {
                [210, 180, 150, 40]
            }
        });
        assert!(mean_error(&split, 4) < 1.0);
    }

    #[test]
    fn bc7_encode_is_deterministic() {
        let pixels = std::array::from_fn(|i| {
            let w = weights(4)[i];
            let jitter = (i % 3) as u8;
            [
                (12 + w * 3 / 2) as u8 + jitter,
                (240 - w * 2) as u8 - jitter,
                (30 + w) as u8 + jitter,
                (100 + w * 2) as u8 - jitter,
            ]
        });
        assert_eq!(encode_bc7_block(&pixels), encode_bc7_block(&pixels));
        assert!(mean_error(&pixels, 4) < 3.0);
    }
}
