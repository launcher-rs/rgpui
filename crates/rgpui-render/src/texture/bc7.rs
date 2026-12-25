//! BC7 / BPTC（OpenGL `EXT_texture_compression_bptc`、D3D11 `BC7_UNORM`）确定性 CPU 块解码。
//!
//! 按 Khronos KHR_DF_MODEL_BC7 与 Microsoft BC7 格式规范实现全部 8 种块模式：
//! 1–3 个子集、192 张分区表（2 子集 64 张、3 子集 64 张，模式 0 只用前 16 张）、
//! 锚点索引省略 1 位、每端点或每子集共享 P 位、3/4/5/6/7 位端点扩展、
//! 2/3/4 位插值索引、模式 4/5 的独立颜色与 Alpha 索引及通道旋转。
//! 保留模式（最低字节全 0）按规范输出透明黑；解码为纯整数运算，无系统时钟与浮点误差。

/// 从块最低位起读取小端位流。
struct Bits {
    value: u128,
    pos: u32,
}

impl Bits {
    /// 从 16 字节块构造位读取器。
    fn new(block: &[u8]) -> Self {
        debug_assert_eq!(block.len(), 16);
        let mut raw = [0u8; 16];
        raw.copy_from_slice(&block[..16]);
        Self {
            value: u128::from_le_bytes(raw),
            pos: 0,
        }
    }

    /// 读取 `n` 位（0 位返回 0）。
    fn read(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        let value = ((self.value >> self.pos) & ((1u128 << n) - 1)) as u32;
        self.pos += n;
        value
    }
}

/// 2 子集分区表：第 `i` 位为 1 表示纹素 `i`（`x + 4y`）属于子集 1。
pub(super) const PARTITION2: [u16; 64] = [
    0xcccc, 0x8888, 0xeeee, 0xecc8, 0xc880, 0xfeec, 0xfec8, 0xec80, 0xc800, 0xffec, 0xfe80, 0xe800,
    0xffe8, 0xff00, 0xfff0, 0xf000, 0xf710, 0x008e, 0x7100, 0x08ce, 0x008c, 0x7310, 0x3100, 0x8cce,
    0x088c, 0x3110, 0x6666, 0x366c, 0x17e8, 0x0ff0, 0x718e, 0x399c, 0xaaaa, 0xf0f0, 0x5a5a, 0x33cc,
    0x3c3c, 0x55aa, 0x9696, 0xa55a, 0x73ce, 0x13c8, 0x324c, 0x3bdc, 0x6996, 0xc33c, 0x9966, 0x0660,
    0x0272, 0x04e4, 0x4e40, 0x2720, 0xc936, 0x936c, 0x39c6, 0x639c, 0x9336, 0x9cc6, 0x817e, 0xe718,
    0xccf0, 0x0fcc, 0x7744, 0xee22,
];

/// 3 子集分区表：每个纹素占 2 位，值为所属子集编号。
const PARTITION3: [u32; 64] = [
    0xaa685050, 0x6a5a5040, 0x5a5a4200, 0x5450a0a8, 0xa5a50000, 0xa0a05050, 0x5555a0a0, 0x5a5a5050,
    0xaa550000, 0xaa555500, 0xaaaa5500, 0x90909090, 0x94949494, 0xa4a4a4a4, 0xa9a59450, 0x2a0a4250,
    0xa5945040, 0x0a425054, 0xa5a5a500, 0x55a0a0a0, 0xa8a85454, 0x6a6a4040, 0xa4a45000, 0x1a1a0500,
    0x0050a4a4, 0xaaa59090, 0x14696914, 0x69691400, 0xa08585a0, 0xaa821414, 0x50a4a450, 0x6a5a0200,
    0xa9a58000, 0x5090a0a8, 0xa8a09050, 0x24242424, 0x00aa5500, 0x24924924, 0x24499224, 0x50a50a50,
    0x500aa550, 0xaaaa4444, 0x66660000, 0xa5a0a5a0, 0x50a050a0, 0x69286928, 0x44aaaa44, 0x66666600,
    0xaa444444, 0x54a854a8, 0x95809580, 0x96969600, 0xa85454a8, 0x80959580, 0xaa141414, 0x96960000,
    0xaaaa1414, 0xa05050a0, 0xa0a5a5a0, 0x96000000, 0x40804080, 0xa9a8a9a8, 0xaaaaaa44, 0x2a4a5254,
];

/// 2 子集分区中子集 1 的锚点纹素（子集 0 的锚点恒为 0）。
pub(super) const ANCHOR2: [u8; 64] = [
    15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 2, 8, 2, 2, 8, 8, 15, 2, 8,
    2, 2, 8, 8, 2, 2, 15, 15, 6, 8, 2, 8, 15, 15, 2, 8, 2, 2, 2, 15, 15, 6, 6, 2, 6, 8, 15, 15, 2,
    2, 15, 15, 15, 15, 15, 2, 2, 15,
];

/// 3 子集分区中子集 1 的锚点纹素。
const ANCHOR3A: [u8; 64] = [
    3, 3, 15, 15, 8, 3, 15, 15, 8, 8, 6, 6, 6, 5, 3, 3, 3, 3, 8, 15, 3, 3, 6, 10, 5, 8, 8, 6, 8, 5,
    15, 15, 8, 15, 3, 5, 6, 10, 8, 15, 15, 3, 15, 5, 15, 15, 15, 15, 3, 15, 5, 5, 5, 8, 5, 10, 5,
    10, 8, 13, 15, 12, 3, 3,
];

/// 3 子集分区中子集 2 的锚点纹素。
const ANCHOR3B: [u8; 64] = [
    15, 8, 8, 3, 15, 15, 3, 8, 15, 15, 15, 15, 15, 15, 15, 8, 15, 8, 15, 3, 15, 8, 15, 8, 3, 15, 6,
    10, 15, 15, 10, 8, 15, 3, 15, 10, 10, 8, 9, 10, 6, 15, 8, 15, 3, 6, 6, 8, 15, 3, 15, 15, 15,
    15, 15, 15, 15, 15, 15, 15, 3, 15, 15, 8,
];

/// 2 位索引的插值权重（0..=64）。
const WEIGHTS2: [u32; 4] = [0, 21, 43, 64];
/// 3 位索引的插值权重（0..=64）。
pub(super) const WEIGHTS3: [u32; 8] = [0, 9, 18, 27, 37, 46, 55, 64];
/// 4 位索引的插值权重（0..=64）。
pub(super) const WEIGHTS4: [u32; 16] =
    [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];

/// 按索引位宽取插值权重表。
pub(super) fn weights(bits: u32) -> &'static [u32] {
    match bits {
        2 => &WEIGHTS2,
        3 => &WEIGHTS3,
        _ => &WEIGHTS4,
    }
}

/// 单个 BC7 模式的字段布局。
#[derive(Clone, Copy, Debug)]
pub(super) struct Mode {
    pub(super) subsets: u32,
    pub(super) partition_bits: u32,
    pub(super) rotation_bits: u32,
    pub(super) index_select_bits: u32,
    pub(super) colour_bits: u32,
    pub(super) alpha_bits: u32,
    /// 每个端点各有独立 P 位。
    pub(super) endpoint_pbits: bool,
    /// 每个子集的两个端点共享一个 P 位。
    pub(super) shared_pbits: bool,
    pub(super) index_bits: u32,
    /// 模式 4/5 的第二个索引集合（颜色与 Alpha 分别索引）。
    pub(super) index2_bits: u32,
}

#[rustfmt::skip]
pub(super) const MODES: [Mode; 8] = [
    Mode { subsets: 3, partition_bits: 4, rotation_bits: 0, index_select_bits: 0, colour_bits: 4, alpha_bits: 0, endpoint_pbits: true,  shared_pbits: false, index_bits: 3, index2_bits: 0 },
    Mode { subsets: 2, partition_bits: 6, rotation_bits: 0, index_select_bits: 0, colour_bits: 6, alpha_bits: 0, endpoint_pbits: false, shared_pbits: true,  index_bits: 3, index2_bits: 0 },
    Mode { subsets: 3, partition_bits: 6, rotation_bits: 0, index_select_bits: 0, colour_bits: 5, alpha_bits: 0, endpoint_pbits: false, shared_pbits: false, index_bits: 2, index2_bits: 0 },
    Mode { subsets: 2, partition_bits: 6, rotation_bits: 0, index_select_bits: 0, colour_bits: 7, alpha_bits: 0, endpoint_pbits: true,  shared_pbits: false, index_bits: 2, index2_bits: 0 },
    Mode { subsets: 1, partition_bits: 0, rotation_bits: 2, index_select_bits: 1, colour_bits: 5, alpha_bits: 6, endpoint_pbits: false, shared_pbits: false, index_bits: 2, index2_bits: 3 },
    Mode { subsets: 1, partition_bits: 0, rotation_bits: 2, index_select_bits: 0, colour_bits: 7, alpha_bits: 8, endpoint_pbits: false, shared_pbits: false, index_bits: 2, index2_bits: 2 },
    Mode { subsets: 1, partition_bits: 0, rotation_bits: 0, index_select_bits: 0, colour_bits: 7, alpha_bits: 7, endpoint_pbits: true,  shared_pbits: false, index_bits: 4, index2_bits: 0 },
    Mode { subsets: 2, partition_bits: 6, rotation_bits: 0, index_select_bits: 0, colour_bits: 5, alpha_bits: 5, endpoint_pbits: true,  shared_pbits: false, index_bits: 2, index2_bits: 0 },
];

/// 纹素 `i` 在 `n` 子集分区 `p` 中所属的子集编号。
pub(super) fn subset(n: u32, p: usize, i: usize) -> usize {
    match n {
        1 => 0,
        2 => ((PARTITION2[p] >> i) & 1) as usize,
        _ => ((PARTITION3[p] >> (2 * i)) & 3) as usize,
    }
}

/// 纹素 `i` 是否为锚点（锚点索引少存 1 位，高位补 0）。
pub(super) fn is_anchor(n: u32, p: usize, i: usize) -> bool {
    i == 0
        || match n {
            2 => i == ANCHOR2[p] as usize,
            3 => i == ANCHOR3A[p] as usize || i == ANCHOR3B[p] as usize,
            _ => false,
        }
}

/// 将 `bits` 位端点值左对齐到 8 位，并用高位复制填充低位（BC7 端点展开规则）。
pub(super) fn expand_endpoint(value: u32, bits: u32) -> u32 {
    if bits >= 8 {
        value & 0xff
    } else {
        (value << (8 - bits)) | (value >> (2 * bits - 8))
    }
}

/// 按 0..=64 权重对两个 8 位端点做精确整数插值并四舍五入。
pub(super) fn interpolate(e0: u32, e1: u32, weight: u32) -> u8 {
    (((64 - weight) * e0 + weight * e1 + 32) >> 6) as u8
}

/// 按 BC7/BPTC 规范解码单个 16 字节块到 4×4 行优先 RGBA8（64 字节）。
pub(super) fn decode_bc7_block(block: &[u8], out: &mut [u8; 64]) {
    let mut bits = Bits::new(block);
    // 模式标志为最低位起连续 0 的个数；8 个 0（0x00）为保留模式。
    let mut mode = 0usize;
    while mode < 8 && bits.read(1) == 0 {
        mode += 1;
    }
    if mode == 8 {
        out.fill(0);
        return;
    }
    let m = &MODES[mode];
    let partition = bits.read(m.partition_bits) as usize;
    let rotation = bits.read(m.rotation_bits);
    let index_select = bits.read(m.index_select_bits);

    // 端点按 R、G、B、A 分量分组连续存储，每组内先存各子集的 e0 再存 e1。
    let endpoint_count = (m.subsets * 2) as usize;
    let mut endpoints = [[0u32; 4]; 6];
    for channel in 0..3 {
        for endpoint in endpoints.iter_mut().take(endpoint_count) {
            endpoint[channel] = bits.read(m.colour_bits);
        }
    }
    for endpoint in endpoints.iter_mut().take(endpoint_count) {
        endpoint[3] = bits.read(m.alpha_bits);
    }
    let mut pbits = [0u32; 6];
    if m.endpoint_pbits {
        for p in pbits.iter_mut().take(endpoint_count) {
            *p = bits.read(1);
        }
    } else if m.shared_pbits {
        for s in 0..m.subsets as usize {
            let p = bits.read(1);
            pbits[2 * s] = p;
            pbits[2 * s + 1] = p;
        }
    }
    let has_pbits = m.endpoint_pbits || m.shared_pbits;
    for (endpoint, p) in endpoints.iter_mut().take(endpoint_count).zip(pbits) {
        for (channel, value) in endpoint.iter_mut().enumerate() {
            let width = if channel < 3 {
                m.colour_bits
            } else {
                m.alpha_bits
            };
            if width == 0 {
                *value = 255;
                continue;
            }
            let (raw, width) = if has_pbits {
                ((*value << 1) | p, width + 1)
            } else {
                (*value, width)
            };
            *value = expand_endpoint(raw, width);
        }
    }

    // 主索引集合：每个锚点少存 1 位；模式 4/5 还有独立的第二索引集合。
    let mut indices = [0u32; 16];
    for (i, value) in indices.iter_mut().enumerate() {
        let anchor = is_anchor(m.subsets, partition, i) as u32;
        *value = bits.read(m.index_bits - anchor);
    }
    let mut indices2 = [0u32; 16];
    if m.index2_bits > 0 {
        for (i, value) in indices2.iter_mut().enumerate() {
            *value = bits.read(m.index2_bits - (i == 0) as u32);
        }
    }

    for i in 0..16 {
        let s = subset(m.subsets, partition, i);
        let (e0, e1) = (endpoints[2 * s], endpoints[2 * s + 1]);
        let mut pixel = [0u8; 4];
        if m.index2_bits > 0 {
            // 模式 4/5：颜色与 Alpha 使用不同索引集合，index_select 交换两者。
            let (color_index, color_bits, alpha_index, alpha_bits) = if index_select == 0 {
                (indices[i], m.index_bits, indices2[i], m.index2_bits)
            } else {
                (indices2[i], m.index2_bits, indices[i], m.index_bits)
            };
            let color_weight = weights(color_bits)[color_index as usize];
            let alpha_weight = weights(alpha_bits)[alpha_index as usize];
            for c in 0..3 {
                pixel[c] = interpolate(e0[c], e1[c], color_weight);
            }
            pixel[3] = interpolate(e0[3], e1[3], alpha_weight);
        } else {
            let weight = weights(m.index_bits)[indices[i] as usize];
            for c in 0..4 {
                pixel[c] = interpolate(e0[c], e1[c], weight);
            }
        }
        // 通道旋转：1 = R↔A，2 = G↔A，3 = B↔A。
        match rotation {
            1 => pixel.swap(0, 3),
            2 => pixel.swap(1, 3),
            3 => pixel.swap(2, 3),
            _ => {}
        }
        out[i * 4..i * 4 + 4].copy_from_slice(&pixel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 小端位写入器：用于按规范布局构造精确的 BC7 测试块。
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
            self.value |= (value as u128) << self.pos;
            self.pos += bits;
        }

        fn finish(self) -> [u8; 16] {
            assert_eq!(self.pos, 128, "一个 BC7 块必须恰好 128 位");
            self.value.to_le_bytes()
        }
    }

    #[test]
    fn bc7_partition_anchors_lie_in_their_own_subsets() {
        for p in 0..64 {
            assert_eq!(subset(2, p, ANCHOR2[p] as usize), 1, "2 子集分区 {p}");
            assert_eq!(subset(2, p, 0), 0, "2 子集分区 {p}");
            assert_eq!(subset(3, p, ANCHOR3A[p] as usize), 1, "3 子集分区 {p}");
            assert_eq!(subset(3, p, ANCHOR3B[p] as usize), 2, "3 子集分区 {p}");
            assert_eq!(subset(3, p, 0), 0, "3 子集分区 {p}");
        }
    }

    #[test]
    fn bc7_every_mode_consumes_exactly_128_bits() {
        for (mode, m) in MODES.iter().enumerate() {
            let endpoints = m.subsets * 2;
            let pbits = if m.endpoint_pbits {
                endpoints
            } else if m.shared_pbits {
                m.subsets
            } else {
                0
            };
            let bits = (mode as u32 + 1)
                + m.partition_bits
                + m.rotation_bits
                + m.index_select_bits
                + endpoints * (3 * m.colour_bits + m.alpha_bits)
                + pbits
                + 16 * m.index_bits
                - m.subsets
                + if m.index2_bits > 0 {
                    16 * m.index2_bits - 1
                } else {
                    0
                };
            assert_eq!(bits, 128, "模式 {mode}");
        }
    }

    #[test]
    fn bc7_reserved_mode_is_transparent_black() {
        let mut out = [0xffu8; 64];
        decode_bc7_block(&[0u8; 16], &mut out);
        assert!(out.iter().all(|&v| v == 0));
    }

    /// 构造单子集模式 6 的块：7 位端点 + 每端点 1 个 P 位 + 4 位索引。
    fn mode6_block(e0: [u32; 4], e1: [u32; 4], p0: u32, p1: u32, indices: [u32; 16]) -> [u8; 16] {
        let mut w = BitWriter::new();
        w.write(0b100_0000, 7); // mode 6（最低 6 位为 0，第 7 位为 1）
        for c in 0..4 {
            w.write(e0[c], 7);
            w.write(e1[c], 7);
        }
        w.write(p0, 1);
        w.write(p1, 1);
        // 索引 0 为锚点，只存 3 位。
        for (i, index) in indices.iter().enumerate() {
            w.write(*index, if i == 0 { 3 } else { 4 });
        }
        w.finish()
    }

    #[test]
    fn bc7_mode6_decodes_exact_endpoints_and_weights() {
        let e0 = [0u32, 8, 16, 24];
        let e1 = [31u32, 30, 29, 28];
        let (p0, p1) = (0u32, 1u32);
        let dec0 = e0.map(|v| (v << 1) | p0);
        let dec1 = e1.map(|v| (v << 1) | p1);
        let indices = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
        let mut out = [0u8; 64];
        decode_bc7_block(&mode6_block(e0, e1, p0, p1, indices), &mut out);
        for (i, &index) in indices.iter().enumerate() {
            let w = WEIGHTS4[index as usize];
            for c in 0..4 {
                assert_eq!(
                    out[i * 4 + c],
                    interpolate(dec0[c], dec1[c], w),
                    "纹素 {i} 通道 {c}"
                );
            }
        }
        assert_eq!(&out[0..4], &dec0.map(|v| v as u8));
        assert_eq!(&out[60..64], &dec1.map(|v| v as u8));
    }

    /// 构造模式 4 的块（单子集、独立颜色/Alpha 索引、通道旋转与索引选择）。
    fn mode4_block(
        rotation: u32,
        index_select: u32,
        rgb0: [u32; 3],
        rgb1: [u32; 3],
        a0: u32,
        a1: u32,
        color_indices: [u32; 16],
        alpha_indices: [u32; 16],
    ) -> [u8; 16] {
        let mut w = BitWriter::new();
        w.write(0b0001_0000, 5); // mode 4（最低 4 位为 0，第 5 位为 1）
        w.write(rotation, 2);
        w.write(index_select, 1);
        for c in 0..3 {
            w.write(rgb0[c], 5);
            w.write(rgb1[c], 5);
        }
        w.write(a0, 6);
        w.write(a1, 6);
        // 第一索引集合为 2 位，第二索引集合为 3 位，各自锚点少 1 位。
        for (i, &v) in color_indices.iter().enumerate() {
            w.write(v, if i == 0 { 1 } else { 2 });
        }
        for (i, &v) in alpha_indices.iter().enumerate() {
            w.write(v, if i == 0 { 2 } else { 3 });
        }
        w.finish()
    }

    fn expand5(v: u32) -> u32 {
        (v << 3) | (v >> 2)
    }

    fn expand6(v: u32) -> u32 {
        (v << 2) | (v >> 4)
    }

    #[test]
    fn bc7_mode4_index_select_and_channel_rotation() {
        // index_select = 0：颜色走 2 位索引，Alpha 走 3 位索引；rotation = 1 交换 R 与 A。
        let color_idx = [0u32; 16];
        let alpha_idx = [3u32; 16];
        let block = mode4_block(1, 0, [1, 2, 3], [30, 31, 0], 4, 60, color_idx, alpha_idx);
        let mut out = [0u8; 64];
        decode_bc7_block(&block, &mut out);
        let expected = [
            interpolate(expand6(4), expand6(60), WEIGHTS3[3]),
            interpolate(expand5(2), expand5(31), WEIGHTS2[0]),
            interpolate(expand5(3), expand5(0), WEIGHTS2[0]),
            interpolate(expand5(1), expand5(30), WEIGHTS2[0]),
        ];
        assert_eq!(&out[0..4], &expected);

        // index_select = 1 且 rotation = 0：颜色走 3 位索引，Alpha 走 2 位索引。
        let block = mode4_block(0, 1, [1, 2, 3], [30, 31, 0], 4, 60, [0; 16], [3; 16]);
        decode_bc7_block(&block, &mut out);
        let expected = [
            interpolate(expand5(1), expand5(30), WEIGHTS3[3]),
            interpolate(expand5(2), expand5(31), WEIGHTS3[3]),
            interpolate(expand5(3), expand5(0), WEIGHTS3[3]),
            interpolate(expand6(4), expand6(60), WEIGHTS2[0]),
        ];
        assert_eq!(&out[0..4], &expected);
    }

    #[test]
    fn bc7_mode1_shared_pbits_and_partition_anchor() {
        // mode 1：2 子集、6 位颜色 + 每子集共享 1 P 位、3 位索引、64 张分区表。
        let mut w = BitWriter::new();
        w.write(0b0000_010, 2); // mode 1（最低 1 位为 0，第 2 位为 1）
        w.write(1, 6); // partition 1 = 0x8888，子集 0 为偶数列，子集 1 为奇数列
        // 端点按通道分组：R(s0e0,s0e1,s1e0,s1e1)、G、B。
        for channel in 0..3 {
            for s in 0..2 {
                w.write((s * 20 + channel * 5) as u32, 6);
                w.write((s * 20 + channel * 5 + 10) as u32, 6);
            }
        }
        w.write(1, 1); // 子集 0 共享 P 位
        w.write(0, 1); // 子集 1 共享 P 位
        // 全 0 索引；锚点（0 与 15）各少 1 位。
        for i in 0..16 {
            w.write(0, if is_anchor(2, 1, i) { 2 } else { 3 });
        }
        let block = w.finish();
        let mut out = [0u8; 64];
        decode_bc7_block(&block, &mut out);
        // partition 1 = 0x8888：子集 1 为 x=3 的列（纹素 3、7、11、15）。
        assert_eq!(
            &out[0..4],
            &[
                expand_endpoint(1, 7) as u8,
                expand_endpoint(11, 7) as u8,
                expand_endpoint(21, 7) as u8,
                255,
            ]
        );
        assert_eq!(
            &out[12..16],
            &[
                expand_endpoint(40, 7) as u8,
                expand_endpoint(50, 7) as u8,
                expand_endpoint(60, 7) as u8,
                255,
            ]
        );
    }

    #[test]
    fn bc7_mode6_encoder_roundtrip_on_gradient() {
        // 独立的 mode 6 编码器：按 7 位 + P 位量化端点并选最近索引，用于验证解码位布局。
        let quantize = |v: u8| -> u32 { ((u32::from(v) + 1) >> 1).min(127) };
        let mut src = [0u8; 64];
        for y in 0..4 {
            for x in 0..4 {
                let p = (y * 4 + x) * 4;
                src[p] = (x as u8) * 60;
                src[p + 1] = (y as u8) * 60;
                src[p + 2] = ((x + y) as u8) * 30;
                src[p + 3] = 255;
            }
        }
        let e0 = [0, 0, 0, 255].map(quantize);
        let e1 = [180, 180, 180, 255].map(quantize);
        let mut indices = [0u32; 16];
        for i in 0..16 {
            let mut best = (0u32, u32::MAX);
            for (wi, &weight) in WEIGHTS4.iter().enumerate() {
                let mut err = 0u32;
                for c in 0..4 {
                    let dec = interpolate((e0[c] << 1) | 1, (e1[c] << 1) | 1, weight);
                    err += (dec as i32 - src[i * 4 + c] as i32).unsigned_abs();
                }
                if err < best.1 {
                    best = (wi as u32, err);
                }
            }
            indices[i] = best.0;
        }
        let block = mode6_block(e0, e1, 1, 1, indices);
        let mut out = [0u8; 64];
        decode_bc7_block(&block, &mut out);
        // 解码结果必须与编码器按所选索引重建的像素逐字节一致（位布局精确验证）。
        let mut expected = [0u8; 64];
        for (i, &index) in indices.iter().enumerate() {
            let w = WEIGHTS4[index as usize];
            for c in 0..4 {
                expected[i * 4 + c] = interpolate((e0[c] << 1) | 1, (e1[c] << 1) | 1, w);
            }
        }
        assert_eq!(out, expected);
    }

    /// 按规范位布局独立构造任一模式的块，用于验证 8 种模式的端点与索引读取顺序。
    #[allow(clippy::too_many_arguments)]
    fn any_mode_block(
        mode: usize,
        partition: u32,
        rotation: u32,
        index_select: u32,
        max_endpoint: bool,
        max_indices: bool,
    ) -> [u8; 16] {
        let m = &MODES[mode];
        let mut w = BitWriter::new();
        w.write(1 << mode, mode as u32 + 1);
        w.write(partition, m.partition_bits);
        w.write(rotation, m.rotation_bits);
        w.write(index_select, m.index_select_bits);
        let ne = m.subsets * 2;
        for _ in 0..3 {
            for e in 0..ne {
                let value = if max_endpoint && e % 2 == 1 {
                    (1 << m.colour_bits) - 1
                } else {
                    0
                };
                w.write(value, m.colour_bits);
            }
        }
        for e in 0..ne {
            let value = if max_endpoint && e % 2 == 1 && m.alpha_bits > 0 {
                (1 << m.alpha_bits) - 1
            } else {
                0
            };
            w.write(value, m.alpha_bits);
        }
        if m.endpoint_pbits {
            for _ in 0..ne {
                w.write(0, 1);
            }
        } else if m.shared_pbits {
            for _ in 0..m.subsets {
                w.write(0, 1);
            }
        }
        for i in 0..16 {
            let width = m.index_bits - is_anchor(m.subsets, partition as usize, i) as u32;
            let value = if max_indices { (1 << width) - 1 } else { 0 };
            w.write(value, width);
        }
        if m.index2_bits > 0 {
            for i in 0..16 {
                let width = m.index2_bits - (i == 0) as u32;
                let value = if max_indices { (1 << width) - 1 } else { 0 };
                w.write(value, width);
            }
        }
        w.finish()
    }

    #[test]
    fn bc7_mode6_exact_reference_block() {
        // 独立 Python 参考解码器验证过的 mode 6 棋盘块（MSB-first 位串见测试注释）。
        let block = [
            192, 63, 0, 0, 0, 252, 255, 255, 241, 240, 15, 15, 240, 240, 15, 15,
        ];
        let mut out = [0u8; 64];
        decode_bc7_block(&block, &mut out);
        let red = [255, 1, 1, 255];
        let blue = [1, 1, 255, 255];
        for y in 0..4 {
            for x in 0..4 {
                let expected = if (x + y) % 2 == 0 { red } else { blue };
                assert_eq!(
                    &out[(y * 4 + x) * 4..(y * 4 + x) * 4 + 4],
                    &expected,
                    "纹素 ({x},{y})"
                );
            }
        }
    }

    #[test]
    fn bc7_all_eight_modes_decode_zero_and_max_endpoints() {
        for mode in 0..8 {
            let m = &MODES[mode];
            let opaque = m.alpha_bits == 0;
            let mut out = [0xffu8; 64];
            decode_bc7_block(&any_mode_block(mode, 1, 0, 0, false, false), &mut out);
            let zero = [0, 0, 0, if opaque { 255 } else { 0 }];
            for i in 0..16 {
                assert_eq!(&out[i * 4..i * 4 + 4], &zero, "模式 {mode} 纹素 {i}");
            }
            let has_pbits = m.endpoint_pbits || m.shared_pbits;
            let expand_max = |bits: u32| -> u8 {
                let value = (1 << bits) - 1;
                if has_pbits {
                    expand_endpoint(value << 1, bits + 1) as u8
                } else {
                    expand_endpoint(value, bits) as u8
                }
            };
            let max_color = expand_max(m.colour_bits);
            let max_alpha = if opaque {
                255
            } else {
                expand_max(m.alpha_bits)
            };
            let full = [max_color, max_color, max_color, max_alpha];
            decode_bc7_block(&any_mode_block(mode, 1, 0, 0, true, true), &mut out);
            for i in 0..16 {
                if is_anchor(m.subsets, 1, i) {
                    // 锚点索引少存 1 位，最高位补 0，故权重小于 64。
                    continue;
                }
                assert_eq!(&out[i * 4..i * 4 + 4], &full, "模式 {mode} 非锚点纹素 {i}");
            }
        }
    }
}
