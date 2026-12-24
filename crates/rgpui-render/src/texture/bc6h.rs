//! BC6H（DXGI `BC6H_UF16` / `BC6H_SF16`，OpenGL `EXT_texture_compression_bptc` HDR）确定性 CPU 块解码。
//!
//! 按 Microsoft Direct3D 11 BC6H 规范实现全部 14 种块模式：2/5 位模式前缀、
//! 32 张两分区表与锚点（复用 BC7 前 32 张）、逐模式端点位交错（含高位反序读取）、
//! 符号扩展、逆 delta 变换、16 位反量化/插值/最终缩放，以及保留模式透明黑。
//! 输出为 RGBA8 预览：BC6H 无 Alpha 通道，Alpha 恒 255；HDR 半浮点按无符号/有符号
//! 语义整数钳制到 0..=255，全程纯整数运算，无系统时钟与浮点误差。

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

/// 端点字段的一段连续位。
#[derive(Clone, Copy)]
struct Run {
    /// 高 2 位通道（0=R,1=G,2=B）、中 2 位端点（0=w,1=x,2=y,3=z）、低 4 位起始目标位。
    field: u8,
    /// 低 7 位为连续位数；最高位 0x80 表示目标位按降序写入（反序高位读取）。
    count: u8,
}

/// 构造升序端点字段段。
const fn r(channel: u8, endpoint: u8, bit: u8, count: u8) -> Run {
    Run {
        field: (channel << 6) | (endpoint << 4) | bit,
        count,
    }
}

/// 构造降序端点字段段（`bit` 为最高目标位，码流首位置于该位）。
const fn rr(channel: u8, endpoint: u8, bit: u8, count: u8) -> Run {
    Run {
        field: (channel << 6) | (endpoint << 4) | bit,
        count: count | 0x80,
    }
}

/// 单个 BC6H 模式的字段与端点布局。
#[derive(Clone, Copy)]
struct Mode {
    /// 2 位或 5 位模式前缀的值（低位在前）。
    prefix: u8,
    /// 模式前缀位数。
    prefix_bits: u32,
    /// 子集数（1 或 2）。
    subsets: u32,
    /// 基准端点 A0 的位宽 W。
    base_bits: u32,
    /// 其余端点的位宽（按 R/G/B）。
    delta_bits: [u32; 3],
    /// 每纹素主索引位数。
    index_bits: u32,
    /// 是否使用 delta 逆变换（模式 9/10 直接存绝对端点）。
    transformed: bool,
    /// 端点字段位段序列（顺序即码流顺序）。
    runs: &'static [Run],
}

/// 按 Microsoft BC6H 规范逐模式列出端点位交错布局。
#[rustfmt::skip]
const MODES: [Mode; 14] = [
    Mode { prefix: 0b00000, prefix_bits: 2, subsets: 2, base_bits: 10, delta_bits: [5, 5, 5], index_bits: 3, transformed: true, runs: &[
        r(1,2,4,1), r(2,2,4,1), r(2,3,4,1),
        r(0,0,0,10), r(1,0,0,10), r(2,0,0,10),
        r(0,1,0,5), r(1,3,4,1), r(1,2,0,4), r(1,1,0,5), r(2,3,0,1), r(1,3,0,4),
        r(2,1,0,5), r(2,3,1,1), r(2,2,0,4), r(0,2,0,5), r(2,3,2,1), r(0,3,0,5), r(2,3,3,1),
    ]},
    Mode { prefix: 0b00001, prefix_bits: 2, subsets: 2, base_bits: 7, delta_bits: [6, 6, 6], index_bits: 3, transformed: true, runs: &[
        r(1,2,5,1), r(1,3,4,2), r(0,0,0,7), r(2,3,0,2), r(2,2,4,1), r(1,0,0,7),
        r(2,2,5,1), r(2,3,2,1), r(1,2,4,1), r(2,0,0,7), r(2,3,3,1), r(2,3,5,1),
        r(2,3,4,1), r(0,1,0,6), r(1,2,0,4), r(1,1,0,6), r(1,3,0,4), r(2,1,0,6),
        r(2,2,0,4), r(0,2,0,6), r(0,3,0,6),
    ]},
    Mode { prefix: 0b00010, prefix_bits: 5, subsets: 2, base_bits: 11, delta_bits: [5, 4, 4], index_bits: 3, transformed: true, runs: &[
        r(0,0,0,10), r(1,0,0,10), r(2,0,0,10), r(0,1,0,5), r(0,0,10,1),
        r(1,2,0,4), r(1,1,0,4), r(1,0,10,1), r(2,3,0,1), r(1,3,0,4), r(2,1,0,4),
        r(2,0,10,1), r(2,3,1,1), r(2,2,0,4), r(0,2,0,5), r(2,3,2,1), r(0,3,0,5), r(2,3,3,1),
    ]},
    Mode { prefix: 0b00110, prefix_bits: 5, subsets: 2, base_bits: 11, delta_bits: [4, 5, 4], index_bits: 3, transformed: true, runs: &[
        r(0,0,0,10), r(1,0,0,10), r(2,0,0,10), r(0,1,0,4), r(0,0,10,1),
        r(1,3,4,1), r(1,2,0,4), r(1,1,0,5), r(1,0,10,1), r(1,3,0,4), r(2,1,0,4),
        r(2,0,10,1), r(2,3,1,1), r(2,2,0,4), r(0,2,0,4), r(2,3,0,1), r(2,3,2,1),
        r(0,3,0,4), r(1,2,4,1), r(2,3,3,1),
    ]},
    Mode { prefix: 0b01010, prefix_bits: 5, subsets: 2, base_bits: 11, delta_bits: [4, 4, 5], index_bits: 3, transformed: true, runs: &[
        r(0,0,0,10), r(1,0,0,10), r(2,0,0,10), r(0,1,0,4), r(0,0,10,1),
        r(2,2,4,1), r(1,2,0,4), r(1,1,0,4), r(1,0,10,1), r(2,3,0,1), r(1,3,0,4),
        r(2,1,0,5), r(2,0,10,1), r(2,2,0,4), r(0,2,0,4), r(2,3,1,1), r(2,3,2,1),
        r(0,3,0,4), r(2,3,4,1), r(2,3,3,1),
    ]},
    Mode { prefix: 0b01110, prefix_bits: 5, subsets: 2, base_bits: 9, delta_bits: [5, 5, 5], index_bits: 3, transformed: true, runs: &[
        r(0,0,0,9), r(2,2,4,1), r(1,0,0,9), r(1,2,4,1), r(2,0,0,9), r(2,3,4,1),
        r(0,1,0,5), r(1,3,4,1), r(1,2,0,4), r(1,1,0,5), r(2,3,0,1), r(1,3,0,4),
        r(2,1,0,5), r(2,3,1,1), r(2,2,0,4), r(0,2,0,5), r(2,3,2,1), r(0,3,0,5), r(2,3,3,1),
    ]},
    Mode { prefix: 0b10010, prefix_bits: 5, subsets: 2, base_bits: 8, delta_bits: [6, 5, 5], index_bits: 3, transformed: true, runs: &[
        r(0,0,0,8), r(1,3,4,1), r(2,2,4,1), r(1,0,0,8), r(2,3,2,1), r(1,2,4,1),
        r(2,0,0,8), r(2,3,3,1), r(2,3,4,1), r(0,1,0,6), r(1,2,0,4), r(1,1,0,5),
        r(2,3,0,1), r(1,3,0,4), r(2,1,0,5), r(2,3,1,1), r(2,2,0,4), r(0,2,0,6), r(0,3,0,6),
    ]},
    Mode { prefix: 0b10110, prefix_bits: 5, subsets: 2, base_bits: 8, delta_bits: [5, 6, 5], index_bits: 3, transformed: true, runs: &[
        r(0,0,0,8), r(2,3,0,1), r(2,2,4,1), r(1,0,0,8), r(1,2,5,1), r(1,2,4,1),
        r(2,0,0,8), r(1,3,5,1), r(2,3,4,1), r(0,1,0,5), r(1,3,4,1), r(1,2,0,4),
        r(1,1,0,6), r(1,3,0,4), r(2,1,0,5), r(2,3,1,1), r(2,2,0,4), r(0,2,0,5),
        r(2,3,2,1), r(0,3,0,5), r(2,3,3,1),
    ]},
    Mode { prefix: 0b11010, prefix_bits: 5, subsets: 2, base_bits: 8, delta_bits: [5, 5, 6], index_bits: 3, transformed: true, runs: &[
        r(0,0,0,8), r(2,3,1,1), r(2,2,4,1), r(1,0,0,8), r(2,2,5,1), r(1,2,4,1),
        r(2,0,0,8), r(2,3,5,1), r(2,3,4,1), r(0,1,0,5), r(1,3,4,1), r(1,2,0,4),
        r(1,1,0,5), r(2,3,0,1), r(1,3,0,4), r(2,1,0,6), r(2,2,0,4), r(0,2,0,5),
        r(2,3,2,1), r(0,3,0,5), r(2,3,3,1),
    ]},
    Mode { prefix: 0b11110, prefix_bits: 5, subsets: 2, base_bits: 6, delta_bits: [6, 6, 6], index_bits: 3, transformed: false, runs: &[
        r(0,0,0,6), r(1,3,4,1), r(2,3,0,2), r(2,2,4,1), r(1,0,0,6), r(1,2,5,1),
        r(2,2,5,1), r(2,3,2,1), r(1,2,4,1), r(2,0,0,6), r(1,3,5,1), r(2,3,3,1),
        r(2,3,5,1), r(2,3,4,1), r(0,1,0,6), r(1,2,0,4), r(1,1,0,6), r(1,3,0,4),
        r(2,1,0,6), r(2,2,0,4), r(0,2,0,6), r(0,3,0,6),
    ]},
    Mode { prefix: 0b00011, prefix_bits: 5, subsets: 1, base_bits: 10, delta_bits: [10, 10, 10], index_bits: 4, transformed: false, runs: &[
        r(0,0,0,10), r(1,0,0,10), r(2,0,0,10), r(0,1,0,10), r(1,1,0,10), r(2,1,0,10),
    ]},
    Mode { prefix: 0b00111, prefix_bits: 5, subsets: 1, base_bits: 11, delta_bits: [9, 9, 9], index_bits: 4, transformed: true, runs: &[
        r(0,0,0,10), r(1,0,0,10), r(2,0,0,10), r(0,1,0,9), r(0,0,10,1),
        r(1,1,0,9), r(1,0,10,1), r(2,1,0,9), r(2,0,10,1),
    ]},
    Mode { prefix: 0b01011, prefix_bits: 5, subsets: 1, base_bits: 12, delta_bits: [8, 8, 8], index_bits: 4, transformed: true, runs: &[
        r(0,0,0,10), r(1,0,0,10), r(2,0,0,10), r(0,1,0,8), rr(0,0,11,2),
        r(1,1,0,8), rr(1,0,11,2), r(2,1,0,8), rr(2,0,11,2),
    ]},
    Mode { prefix: 0b01111, prefix_bits: 5, subsets: 1, base_bits: 16, delta_bits: [4, 4, 4], index_bits: 4, transformed: true, runs: &[
        r(0,0,0,10), r(1,0,0,10), r(2,0,0,10), r(0,1,0,4), rr(0,0,15,6),
        r(1,1,0,4), rr(1,0,15,6), r(2,1,0,4), rr(2,0,15,6),
    ]},
];

/// 解析 2/5 位模式前缀，保留前缀返回 `None`。
fn decode_mode(bits: &mut Bits) -> Option<(usize, u32)> {
    let lo2 = bits.read(2);
    if lo2 <= 1 {
        return Some((lo2 as usize, 2));
    }
    let prefix5 = lo2 | (bits.read(3) << 2);
    let index = MODES
        .iter()
        .position(|m| m.prefix_bits == 5 && m.prefix as u32 == prefix5)?;
    Some((index, 5))
}

/// 按有符号位宽做符号扩展。
fn sign_extend(value: i32, bits: u32) -> i32 {
    (value << (32 - bits)) >> (32 - bits)
}

/// 按端点位段序列读取原始端点值 `[通道][端点]`。
fn read_endpoints(bits: &mut Bits, runs: &[Run]) -> [[i32; 4]; 3] {
    let mut raw = [[0i32; 4]; 3];
    for run in runs {
        let channel = (run.field >> 6) as usize;
        let endpoint = ((run.field >> 4) & 3) as usize;
        let start = (run.field & 15) as u32;
        let count = run.count & 0x7f;
        let value = bits.read(count as u32);
        if run.count & 0x80 == 0 {
            raw[channel][endpoint] |= (value as i32) << start;
        } else {
            // 反序高位读取：码流首位置于最高目标位，依次递减。
            for i in 0..count as u32 {
                let bit = (value >> i) & 1;
                raw[channel][endpoint] |= (bit as i32) << (start - i);
            }
        }
    }
    raw
}

/// 反量化：将量化端点提升到 16 位半浮点位模式域。
fn unquantize(component: i32, bits: u32, signed: bool) -> i32 {
    if !signed {
        if bits >= 15 {
            component
        } else if component == 0 {
            0
        } else if component == (1 << bits) - 1 {
            0xffff
        } else {
            ((component << 16) + 0x8000) >> bits
        }
    } else if bits >= 16 {
        component
    } else {
        let (negative, magnitude) = if component < 0 {
            (true, -component)
        } else {
            (false, component)
        };
        let unq = if magnitude == 0 {
            0
        } else if magnitude >= (1 << (bits - 1)) - 1 {
            0x7fff
        } else {
            ((magnitude << 15) + 0x4000) >> (bits - 1)
        };
        if negative { -unq } else { unq }
    }
}

/// 最终缩放：把插值结果转成半浮点位模式。
fn finish_unquantize(component: i32, signed: bool) -> u16 {
    if !signed {
        ((component * 31) >> 6) as u16
    } else {
        let scaled = if component < 0 {
            -(((-component) * 31) >> 5)
        } else {
            (component * 31) >> 5
        };
        if scaled < 0 {
            0x8000 | ((-scaled) as u16)
        } else {
            scaled as u16
        }
    }
}

/// 将 IEEE 754 binary16 位模式钳制到 RGBA8 预览通道（HDR > 1 截断为 255，负值截断为 0）。
pub(super) fn half_to_u8(half: u16, signed: bool) -> u8 {
    if signed && (half & 0x8000) != 0 {
        return 0;
    }
    let exponent = (half >> 10) & 0x1f;
    let mantissa = half & 0x3ff;
    // 次正规数最大仅 2^-24 量级，缩放到 8 位必为 0；指数 >= 15 则 >= 1.0，截断为 255。
    if exponent == 0 {
        return 0;
    }
    if exponent >= 15 {
        return 255;
    }
    let numerator = (1024 + mantissa as u32) * 255;
    let shift = 25 - exponent;
    ((numerator + (1 << (shift - 1))) >> shift) as u8
}

/// 解码单个 16 字节 BC6H 块到 4×4 行优先 RGBA8（64 字节）。
pub(super) fn decode_bc6h_block(block: &[u8], out: &mut [u8; 64], signed: bool) {
    let mut bits = Bits::new(block);
    let Some((index, _)) = decode_mode(&mut bits) else {
        for pixel in out.chunks_exact_mut(4) {
            pixel.copy_from_slice(&[0, 0, 0, 255]);
        }
        return;
    };
    let mode = &MODES[index];
    let mut raw = read_endpoints(&mut bits, mode.runs);
    let base_bits = mode.base_bits;
    let endpoint_count = (mode.subsets * 2) as usize;

    // 基准端点仅在有符号格式下符号扩展；其余端点在有符号或 delta 变换下扩展。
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

    let partition = if mode.subsets == 2 {
        bits.read(5) as usize
    } else {
        0
    };
    let weights: &[u32] = if mode.index_bits == 3 {
        &super::bc7::WEIGHTS3
    } else {
        &super::bc7::WEIGHTS4
    };
    for i in 0..16 {
        let (subset, anchor) = if mode.subsets == 2 {
            let mask = super::bc7::PARTITION2[partition];
            let anchor = i == 0 || i == super::bc7::ANCHOR2[partition] as usize;
            (((mask >> i) & 1) as usize, anchor)
        } else {
            (0, i == 0)
        };
        let index_value = bits.read(mode.index_bits - anchor as u32) as usize;
        let weight = weights[index_value];
        let e0 = subset * 2;
        let e1 = e0 + 1;
        let pixel = &mut out[i * 4..i * 4 + 4];
        for channel in 0..3 {
            let a = unq[channel][e0];
            let b = unq[channel][e1];
            let interpolated = (a * (64 - weight as i32) + b * weight as i32 + 32) >> 6;
            let half = finish_unquantize(interpolated, signed);
            pixel[channel] = half_to_u8(half, signed);
        }
        pixel[3] = 255;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 小端位写入器，按规范字段顺序构造精确 BC6H 块。
    struct BitWriter {
        value: u128,
        pos: u32,
    }

    impl BitWriter {
        fn new() -> Self {
            Self { value: 0, pos: 0 }
        }

        fn put(&mut self, value: u32, width: u32) {
            assert!(width <= 32);
            let mask = if width == 32 {
                u32::MAX
            } else {
                (1u32 << width) - 1
            };
            self.value |= ((value & mask) as u128) << self.pos;
            self.pos += width;
        }

        fn put_fields(&mut self, runs: &[Run], fields: &[[u32; 4]; 3]) {
            for run in runs {
                let channel = (run.field >> 6) as usize;
                let endpoint = ((run.field >> 4) & 3) as usize;
                let start = (run.field & 15) as u32;
                let count = run.count & 0x7f;
                if run.count & 0x80 == 0 {
                    self.put(
                        (fields[channel][endpoint] >> start) & ((1 << count) - 1),
                        count as u32,
                    );
                } else {
                    for i in 0..count as u32 {
                        let bit = (fields[channel][endpoint] >> (start - i)) & 1;
                        self.put(bit, 1);
                    }
                }
            }
        }

        fn finish(self) -> [u8; 16] {
            assert_eq!(self.pos, 128, "一个 BC6H 块必须恰好 128 位");
            self.value.to_le_bytes()
        }
    }

    /// 按给定模式构造块：先写模式前缀与端点字段，再写分区与索引。
    fn build_mode_block(
        index: usize,
        fields: &[[u32; 4]; 3],
        partition: u32,
        indices: &[u32; 16],
    ) -> [u8; 16] {
        let mode = &MODES[index];
        let mut writer = BitWriter::new();
        writer.put(mode.prefix as u32, mode.prefix_bits);
        writer.put_fields(mode.runs, fields);
        if mode.subsets == 2 {
            writer.put(partition, 5);
        }
        for (i, value) in indices.iter().enumerate() {
            let anchor = if mode.subsets == 2 {
                i == 0 || i == super::super::bc7::ANCHOR2[partition as usize] as usize
            } else {
                i == 0
            };
            writer.put(*value, mode.index_bits - anchor as u32);
        }
        writer.finish()
    }

    #[test]
    fn bc6h_mode_tables_cover_exact_bit_budgets() {
        for (index, mode) in MODES.iter().enumerate() {
            let endpoint_bits: u32 = mode.runs.iter().map(|run| (run.count & 0x7f) as u32).sum();
            let expected_endpoint = if mode.subsets == 2 {
                3 * (mode.base_bits + mode.delta_bits.iter().sum::<u32>())
            } else {
                3 * (mode.base_bits + mode.delta_bits[0])
            };
            assert_eq!(
                endpoint_bits, expected_endpoint,
                "模式 {index} 端点位数不符"
            );
            let partition_bits = (mode.subsets - 1) * 5;
            let index_bits = 16 * mode.index_bits - mode.subsets;
            assert_eq!(
                mode.prefix_bits + endpoint_bits + partition_bits + index_bits,
                128,
                "模式 {index} 总位数不符"
            );
        }
    }

    #[test]
    fn bc6h_reserved_modes_emit_opaque_black() {
        for prefix in [0b10011u32, 0b10111, 0b11011, 0b11111] {
            for signed in [false, true] {
                let mut block = [0u8; 16];
                block[0] = prefix as u8;
                let mut out = [0u8; 64];
                decode_bc6h_block(&block, &mut out, signed);
                assert!(out.chunks_exact(4).all(|p| p == [0, 0, 0, 255]));
            }
        }
    }

    #[test]
    fn bc6h_mode10_dense_endpoints_decode_exact_half_values() {
        // 模式 10（10.10，无 delta）：rw=(2,4,8) gw=(16,32,64) bw=(128,256,512)
        // 第二端点全 1023（未量化为 0xFFFF → UF16 截断 255）。
        let mut fields = [[0u32; 4]; 3];
        fields[0][0] = 2 | (4 << 1) | (8 << 2);
        fields[1][0] = 16 | (32 << 1) | (64 << 2);
        fields[2][0] = 128 | (256 << 1) | (512 << 2);
        for channel in 0..3 {
            fields[channel][1] = 1023;
        }
        let block = build_mode_block(10, &fields, 0, &[15; 16]);
        let mut out = [0u8; 64];
        decode_bc6h_block(&block, &mut out, false);
        assert!(out.chunks_exact(4).all(|p| p == [255, 255, 255, 255]));
    }

    #[test]
    fn bc6h_half_to_u8_binary16_vectors() {
        assert_eq!(half_to_u8(0x0000, false), 0);
        assert_eq!(half_to_u8(0x3400, false), 64); // 0.25
        assert_eq!(half_to_u8(0x3800, false), 128); // 0.5
        assert_eq!(half_to_u8(0x3c00, false), 255); // 1.0
        assert_eq!(half_to_u8(0x7bff, false), 255); // 65504
        assert_eq!(half_to_u8(0xbc00, true), 0); // -1.0
        assert_eq!(half_to_u8(0x8000, true), 0); // -0.0
    }

    #[test]
    fn bc6h_mode10_unsigned_gradients_match_integer_reference() {
        // rw=1、rx=512、gw=16、gx=1023、bw=bx=0；索引 0/8/15 对应权重 0/34/64。
        let mut fields = [[0u32; 4]; 3];
        fields[0][0] = 1;
        fields[1][0] = 16;
        fields[2][0] = 0;
        fields[0][1] = 512;
        fields[1][1] = 1023;
        fields[2][1] = 0;
        let indices = [0, 8, 15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let block = build_mode_block(10, &fields, 0, &indices);
        let mut out = [0u8; 64];
        decode_bc6h_block(&block, &mut out, false);
        let ends = [[1u32, 512], [16, 1023], [0, 0]];
        for (pixel, index) in indices.iter().enumerate().take(3) {
            let weight = super::super::bc7::WEIGHTS4[*index as usize] as i32;
            let mut expected = [0u8; 4];
            for channel in 0..3 {
                let a = unquantize(ends[channel][0] as i32, 10, false);
                let b = unquantize(ends[channel][1] as i32, 10, false);
                let half = finish_unquantize((a * (64 - weight) + b * weight + 32) >> 6, false);
                expected[channel] = half_to_u8(half, false);
            }
            expected[3] = 255;
            assert_eq!(&out[pixel * 4..pixel * 4 + 4], &expected);
        }
        assert_eq!(&out[0..4], &[0, 0, 0, 255]);
    }

    #[test]
    fn bc6h_mode13_signed_negative_values_clamp_to_zero() {
        // 模式 13（16.4，有符号）：基准全为有符号 -1（0xFFFF），delta 全 0 → 每通道保持 -1。
        let mut fields = [[0u32; 4]; 3];
        for channel in 0..3 {
            fields[channel][0] = 0xffff;
            fields[channel][1] = 0;
        }
        let block = build_mode_block(13, &fields, 0, &[15; 16]);
        let mut out = [0u8; 64];
        decode_bc6h_block(&block, &mut out, true);
        assert!(out.chunks_exact(4).all(|p| p == [0, 0, 0, 255]));
    }

    #[test]
    fn bc6h_mode0_transformed_two_subsets_and_partition() {
        // 模式 0（10.555）：基准 (2,4,8)，全部 delta 为 0 → 逆变换后四个端点均为基准。
        let mut fields = [[0u32; 4]; 3];
        fields[0][0] = 2;
        fields[1][0] = 4;
        fields[2][0] = 8;
        let indices = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 7];
        let block = build_mode_block(0, &fields, 17, &indices);
        let mut out = [0u8; 64];
        decode_bc6h_block(&block, &mut out, false);
        let base = [2, 4, 8];
        let mut expected = [0u8; 4];
        for channel in 0..3 {
            let half = finish_unquantize(unquantize(base[channel], 10, false), false);
            expected[channel] = half_to_u8(half, false);
        }
        expected[3] = 255;
        assert!(out.chunks_exact(4).all(|p| p == expected));
    }

    #[test]
    fn bc6h_mode11_signed_base_sign_extension() {
        // 模式 11（11.9，有符号）：11 位基准 0x7FF = -1，delta 为 0 → 负色钳制到 0。
        let mut fields = [[0u32; 4]; 3];
        for channel in 0..3 {
            fields[channel][0] = 0x7ff;
            fields[channel][1] = 0;
        }
        let block = build_mode_block(11, &fields, 0, &[0; 16]);
        let mut out = [0u8; 64];
        decode_bc6h_block(&block, &mut out, true);
        assert!(out.chunks_exact(4).all(|p| p == [0, 0, 0, 255]));
    }

    #[test]
    fn bc6h_endpoint_fields_match_bcdec_switch_all_modes() {
        // 独立按 bcdec.h switch(mode) 的逐条语句重建原始端点，交叉验证本实现的位交错表。
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for (index, mode) in MODES.iter().enumerate() {
            let mut block = [0u8; 16];
            for chunk in block.chunks_exact_mut(8) {
                chunk.copy_from_slice(&next().to_le_bytes());
            }
            // 固定模式前缀，避免随机高位与前 2 位 00/01 的短前缀模式冲突。
            let prefix_mask = (1u8 << mode.prefix_bits) - 1;
            block[0] = (block[0] & !prefix_mask) | mode.prefix;
            let mut bits = Bits::new(&block);
            let (decoded_index, _) = decode_mode(&mut bits).unwrap();
            assert_eq!(decoded_index, index);
            let actual = read_endpoints(&mut bits, mode.runs);
            // 复位到端点起点，独立重放 bcdec.h 的字段读取顺序。
            bits.pos = mode.prefix_bits;
            let mut expected = [[0i32; 4]; 3];
            let mut get = |n: u32, ch: usize, ep: usize, shift: u32, reverse: bool| {
                let value = bits.read(n);
                if reverse {
                    for i in 0..n {
                        expected[ch][ep] |= (((value >> i) & 1) as i32) << (shift + n - 1 - i);
                    }
                } else {
                    expected[ch][ep] |= (value as i32) << shift;
                }
            };
            match index {
                0 => {
                    get(1, 1, 2, 4, false);
                    get(1, 2, 2, 4, false);
                    get(1, 2, 3, 4, false);
                    get(10, 0, 0, 0, false);
                    get(10, 1, 0, 0, false);
                    get(10, 2, 0, 0, false);
                    get(5, 0, 1, 0, false);
                    get(1, 1, 3, 4, false);
                    get(4, 1, 2, 0, false);
                    get(5, 1, 1, 0, false);
                    get(1, 2, 3, 0, false);
                    get(4, 1, 3, 0, false);
                    get(5, 2, 1, 0, false);
                    get(1, 2, 3, 1, false);
                    get(4, 2, 2, 0, false);
                    get(5, 0, 2, 0, false);
                    get(1, 2, 3, 2, false);
                    get(5, 0, 3, 0, false);
                    get(1, 2, 3, 3, false);
                }
                1 => {
                    get(1, 1, 2, 5, false);
                    get(1, 1, 3, 4, false);
                    get(1, 1, 3, 5, false);
                    get(7, 0, 0, 0, false);
                    get(1, 2, 3, 0, false);
                    get(1, 2, 3, 1, false);
                    get(1, 2, 2, 4, false);
                    get(7, 1, 0, 0, false);
                    get(1, 2, 2, 5, false);
                    get(1, 2, 3, 2, false);
                    get(1, 1, 2, 4, false);
                    get(7, 2, 0, 0, false);
                    get(1, 2, 3, 3, false);
                    get(1, 2, 3, 5, false);
                    get(1, 2, 3, 4, false);
                    get(6, 0, 1, 0, false);
                    get(4, 1, 2, 0, false);
                    get(6, 1, 1, 0, false);
                    get(4, 1, 3, 0, false);
                    get(6, 2, 1, 0, false);
                    get(4, 2, 2, 0, false);
                    get(6, 0, 2, 0, false);
                    get(6, 0, 3, 0, false);
                }
                2 => {
                    get(10, 0, 0, 0, false);
                    get(10, 1, 0, 0, false);
                    get(10, 2, 0, 0, false);
                    get(5, 0, 1, 0, false);
                    get(1, 0, 0, 10, false);
                    get(4, 1, 2, 0, false);
                    get(4, 1, 1, 0, false);
                    get(1, 1, 0, 10, false);
                    get(1, 2, 3, 0, false);
                    get(4, 1, 3, 0, false);
                    get(4, 2, 1, 0, false);
                    get(1, 2, 0, 10, false);
                    get(1, 2, 3, 1, false);
                    get(4, 2, 2, 0, false);
                    get(5, 0, 2, 0, false);
                    get(1, 2, 3, 2, false);
                    get(5, 0, 3, 0, false);
                    get(1, 2, 3, 3, false);
                }
                3 => {
                    get(10, 0, 0, 0, false);
                    get(10, 1, 0, 0, false);
                    get(10, 2, 0, 0, false);
                    get(4, 0, 1, 0, false);
                    get(1, 0, 0, 10, false);
                    get(1, 1, 3, 4, false);
                    get(4, 1, 2, 0, false);
                    get(5, 1, 1, 0, false);
                    get(1, 1, 0, 10, false);
                    get(4, 1, 3, 0, false);
                    get(4, 2, 1, 0, false);
                    get(1, 2, 0, 10, false);
                    get(1, 2, 3, 1, false);
                    get(4, 2, 2, 0, false);
                    get(4, 0, 2, 0, false);
                    get(1, 2, 3, 0, false);
                    get(1, 2, 3, 2, false);
                    get(4, 0, 3, 0, false);
                    get(1, 1, 2, 4, false);
                    get(1, 2, 3, 3, false);
                }
                4 => {
                    get(10, 0, 0, 0, false);
                    get(10, 1, 0, 0, false);
                    get(10, 2, 0, 0, false);
                    get(4, 0, 1, 0, false);
                    get(1, 0, 0, 10, false);
                    get(1, 2, 2, 4, false);
                    get(4, 1, 2, 0, false);
                    get(4, 1, 1, 0, false);
                    get(1, 1, 0, 10, false);
                    get(1, 2, 3, 0, false);
                    get(4, 1, 3, 0, false);
                    get(5, 2, 1, 0, false);
                    get(1, 2, 0, 10, false);
                    get(4, 2, 2, 0, false);
                    get(4, 0, 2, 0, false);
                    get(1, 2, 3, 1, false);
                    get(1, 2, 3, 2, false);
                    get(4, 0, 3, 0, false);
                    get(1, 2, 3, 4, false);
                    get(1, 2, 3, 3, false);
                }
                5 => {
                    get(9, 0, 0, 0, false);
                    get(1, 2, 2, 4, false);
                    get(9, 1, 0, 0, false);
                    get(1, 1, 2, 4, false);
                    get(9, 2, 0, 0, false);
                    get(1, 2, 3, 4, false);
                    get(5, 0, 1, 0, false);
                    get(1, 1, 3, 4, false);
                    get(4, 1, 2, 0, false);
                    get(5, 1, 1, 0, false);
                    get(1, 2, 3, 0, false);
                    get(4, 1, 3, 0, false);
                    get(5, 2, 1, 0, false);
                    get(1, 2, 3, 1, false);
                    get(4, 2, 2, 0, false);
                    get(5, 0, 2, 0, false);
                    get(1, 2, 3, 2, false);
                    get(5, 0, 3, 0, false);
                    get(1, 2, 3, 3, false);
                }
                6 => {
                    get(8, 0, 0, 0, false);
                    get(1, 1, 3, 4, false);
                    get(1, 2, 2, 4, false);
                    get(8, 1, 0, 0, false);
                    get(1, 2, 3, 2, false);
                    get(1, 1, 2, 4, false);
                    get(8, 2, 0, 0, false);
                    get(1, 2, 3, 3, false);
                    get(1, 2, 3, 4, false);
                    get(6, 0, 1, 0, false);
                    get(4, 1, 2, 0, false);
                    get(5, 1, 1, 0, false);
                    get(1, 2, 3, 0, false);
                    get(4, 1, 3, 0, false);
                    get(5, 2, 1, 0, false);
                    get(1, 2, 3, 1, false);
                    get(4, 2, 2, 0, false);
                    get(6, 0, 2, 0, false);
                    get(6, 0, 3, 0, false);
                }
                7 => {
                    get(8, 0, 0, 0, false);
                    get(1, 2, 3, 0, false);
                    get(1, 2, 2, 4, false);
                    get(8, 1, 0, 0, false);
                    get(1, 1, 2, 5, false);
                    get(1, 1, 2, 4, false);
                    get(8, 2, 0, 0, false);
                    get(1, 1, 3, 5, false);
                    get(1, 2, 3, 4, false);
                    get(5, 0, 1, 0, false);
                    get(1, 1, 3, 4, false);
                    get(4, 1, 2, 0, false);
                    get(6, 1, 1, 0, false);
                    get(4, 1, 3, 0, false);
                    get(5, 2, 1, 0, false);
                    get(1, 2, 3, 1, false);
                    get(4, 2, 2, 0, false);
                    get(5, 0, 2, 0, false);
                    get(1, 2, 3, 2, false);
                    get(5, 0, 3, 0, false);
                    get(1, 2, 3, 3, false);
                }
                8 => {
                    get(8, 0, 0, 0, false);
                    get(1, 2, 3, 1, false);
                    get(1, 2, 2, 4, false);
                    get(8, 1, 0, 0, false);
                    get(1, 2, 2, 5, false);
                    get(1, 1, 2, 4, false);
                    get(8, 2, 0, 0, false);
                    get(1, 2, 3, 5, false);
                    get(1, 2, 3, 4, false);
                    get(5, 0, 1, 0, false);
                    get(1, 1, 3, 4, false);
                    get(4, 1, 2, 0, false);
                    get(5, 1, 1, 0, false);
                    get(1, 2, 3, 0, false);
                    get(4, 1, 3, 0, false);
                    get(6, 2, 1, 0, false);
                    get(4, 2, 2, 0, false);
                    get(5, 0, 2, 0, false);
                    get(1, 2, 3, 2, false);
                    get(5, 0, 3, 0, false);
                    get(1, 2, 3, 3, false);
                }
                9 => {
                    get(6, 0, 0, 0, false);
                    get(1, 1, 3, 4, false);
                    get(1, 2, 3, 0, false);
                    get(1, 2, 3, 1, false);
                    get(1, 2, 2, 4, false);
                    get(6, 1, 0, 0, false);
                    get(1, 1, 2, 5, false);
                    get(1, 2, 2, 5, false);
                    get(1, 2, 3, 2, false);
                    get(1, 1, 2, 4, false);
                    get(6, 2, 0, 0, false);
                    get(1, 1, 3, 5, false);
                    get(1, 2, 3, 3, false);
                    get(1, 2, 3, 5, false);
                    get(1, 2, 3, 4, false);
                    get(6, 0, 1, 0, false);
                    get(4, 1, 2, 0, false);
                    get(6, 1, 1, 0, false);
                    get(4, 1, 3, 0, false);
                    get(6, 2, 1, 0, false);
                    get(4, 2, 2, 0, false);
                    get(6, 0, 2, 0, false);
                    get(6, 0, 3, 0, false);
                }
                10 => {
                    get(10, 0, 0, 0, false);
                    get(10, 1, 0, 0, false);
                    get(10, 2, 0, 0, false);
                    get(10, 0, 1, 0, false);
                    get(10, 1, 1, 0, false);
                    get(10, 2, 1, 0, false);
                }
                11 => {
                    get(10, 0, 0, 0, false);
                    get(10, 1, 0, 0, false);
                    get(10, 2, 0, 0, false);
                    get(9, 0, 1, 0, false);
                    get(1, 0, 0, 10, false);
                    get(9, 1, 1, 0, false);
                    get(1, 1, 0, 10, false);
                    get(9, 2, 1, 0, false);
                    get(1, 2, 0, 10, false);
                }
                12 => {
                    get(10, 0, 0, 0, false);
                    get(10, 1, 0, 0, false);
                    get(10, 2, 0, 0, false);
                    get(8, 0, 1, 0, false);
                    get(2, 0, 0, 10, true);
                    get(8, 1, 1, 0, false);
                    get(2, 1, 0, 10, true);
                    get(8, 2, 1, 0, false);
                    get(2, 2, 0, 10, true);
                }
                13 => {
                    get(10, 0, 0, 0, false);
                    get(10, 1, 0, 0, false);
                    get(10, 2, 0, 0, false);
                    get(4, 0, 1, 0, false);
                    get(6, 0, 0, 10, true);
                    get(4, 1, 1, 0, false);
                    get(6, 1, 0, 10, true);
                    get(4, 2, 1, 0, false);
                    get(6, 2, 0, 10, true);
                }
                _ => unreachable!(),
            }
            assert_eq!(actual, expected, "模式 {index} 端点位交错与 bcdec 参考不符");
        }
    }
}
