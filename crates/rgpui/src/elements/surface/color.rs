//! 色彩语义与 YUV → RGB 转换系数。
//!
//! 逐帧声明的 [`YuvColorSpace`] 决定矩阵系数（BT.601/709/2020）、采样范围
//! （limited/full）与传输函数（sRGB/PQ/HLG）。渲染器做 YUV → RGB 时最易错的
//! 就是这段系数推导：三个矩阵各有自己的 Kr/Kb，limited 与 full 的黑白电平和
//! 缩放也不同，写错就出现「偏青/偏橙」或整体发灰。
//!
//! 本模块把推导集中在一处并单测。三端渲染器拿到 [`YuvToRgb`] 后只需把
//! `matrix` / `bias` 上传为着色器 uniform，不必各自重算。

/// 像素传输函数（采样值 → 光强的非线性变换）。
///
/// 默认 [`Self::Srgb`] 覆盖普通 UI 与 SDR 视频；HDR 流要由生产者显式声明
/// [`Self::Pq`] / [`Self::Hlg`]，否则渲染器按 SDR 处理会明显偏暗。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TransferFunction {
    /// sRGB / BT.1886，SDR 的默认口径。
    #[default]
    Srgb,
    /// SMPTE ST 2084，HDR10 常用的感知量化曲线。
    Pq,
    /// ITU-R BT.2100 混合对数伽马，HLG HDR 广播常用。
    Hlg,
    /// 线性光，诊断与离屏合成使用。
    Linear,
}

/// YUV → RGB 的矩阵系数（不含 range 缩放，那部分在 [`YuvRange`]）。
///
/// 默认 [`Self::Bt709`] 是 HD 及以上的通用口径；SD（≤576 行）要显式用
/// [`Self::Bt601`]，BT.2020 的 UHD/HDR 流同理。选错矩阵是最常见的「颜色偏青/偏橙」。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum YuvMatrix {
    /// BT.601（SDTV，480i/576i）。
    Bt601,
    /// BT.709（HDTV，默认）。
    #[default]
    Bt709,
    /// BT.2020（UHD / HDR）。
    Bt2020,
}

/// YUV 采样值的取值范围。
///
/// 视频解码器默认输出 limited（16–235），渲染器若按 full（0–255）解释会灰蒙蒙；
/// 桌面采集/截图多为 full，需生产者显式声明。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum YuvRange {
    /// 电视范围（limited / broadcast）：Y 16–235、UV 16–240。
    #[default]
    Limited,
    /// 全范围（full / PC）：Y、UV 均 0–255。
    Full,
}

/// 一帧的色彩语义：矩阵系数 + 取值范围 + 传输函数。
///
/// 随帧传递而非全局配置：一条流里切到 HDR 关键帧、或叠一帧 full-range 的截图时，
/// 只有逐帧携带才能正确转换。默认口径（BT.709 / limited / sRGB）覆盖绝大多数 SDR 视频。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct YuvColorSpace {
    /// YUV → RGB 的矩阵系数。
    pub matrix: YuvMatrix,
    /// YUV 采样值范围。
    pub range: YuvRange,
    /// RGB 之后的传输函数。
    pub transfer: TransferFunction,
}

/// YUV → RGB 的线性转换系数。
///
/// 输入是归一化到 `[0,1]` 的原始采样 `[Y, U, V]`（8 位采样值 / 255），输出同尺度的
/// RGB：`rgb[c] = Σ_k matrix[c*3+k] * yuv[k] + bias[c]`。
///
/// 传输函数不在这段线性变换里：调用方读 [`YuvColorSpace::transfer`] 自行决定是否
/// 再做 PQ / HLG 的 OETF，避免把非线性混进矩阵。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct YuvToRgb {
    /// 行主序 3×3 矩阵，依次乘 `[Y, U, V]`。
    pub matrix: [f32; 9],
    /// RGB 各通道的加法偏移，已折入 limited/full 的电平平移。
    pub bias: [f32; 3],
}

impl YuvColorSpace {
    /// 常用组合的简写。
    pub const fn new(matrix: YuvMatrix, range: YuvRange, transfer: TransferFunction) -> Self {
        Self {
            matrix,
            range,
            transfer,
        }
    }

    /// BT.601 / limited / sRGB（SD 视频）。
    pub const fn bt601() -> Self {
        Self::new(YuvMatrix::Bt601, YuvRange::Limited, TransferFunction::Srgb)
    }

    /// BT.709 / limited / sRGB（HD 视频，等价于默认值）。
    pub const fn bt709() -> Self {
        Self::new(YuvMatrix::Bt709, YuvRange::Limited, TransferFunction::Srgb)
    }

    /// BT.2020 / limited / PQ（HDR10）。
    pub const fn bt2020_pq() -> Self {
        Self::new(YuvMatrix::Bt2020, YuvRange::Limited, TransferFunction::Pq)
    }

    /// 推导本色彩语义的 YUV → RGB 线性转换系数。
    ///
    /// 只依赖 [`Self::matrix`] 与 [`Self::range`]；[`Self::transfer`] 由调用方
    /// 另行处理（见 [`YuvToRgb`] 文档）。
    pub fn to_rgb(self) -> YuvToRgb {
        // 三个矩阵各自的 luma 系数（Kr + Kb + Kg = 1）。
        let (kr, kb) = match self.matrix {
            YuvMatrix::Bt601 => (0.299_f32, 0.114_f32),
            YuvMatrix::Bt709 => (0.2126_f32, 0.0722_f32),
            YuvMatrix::Bt2020 => (0.2627_f32, 0.0593_f32),
        };
        let kg = 1.0 - kr - kb;

        // 归一化采样（0..1）到「减去中性电平后的幅度」的缩放与偏移。
        // limited：Y 16..235（跨度 219），UV 16..240（跨度 224），黑电平 16、中性 128。
        // full：Y 0..255、UV 0..255，黑电平 0，中性仍是 128。
        let (y_scale, uv_scale, y_offset) = match self.range {
            YuvRange::Limited => (255.0 / 219.0, 255.0 / 224.0, 16.0 / 255.0),
            YuvRange::Full => (1.0, 1.0, 0.0),
        };
        let neutral = 128.0 / 255.0;

        // uv_scale 折进各色差系数，下面的 bias 直接用这些系数乘中性电平。
        // 注意 G 行：Cb 的系数取 Kb、Cr 的系数取 Kr（与 R/B 行用的系数交叉），
        // 写反会让 U/V 通道互换，表现为画面偏青或偏橙。
        let cr_r = 2.0 * (1.0 - kr) * uv_scale;
        let cb_b = 2.0 * (1.0 - kb) * uv_scale;
        let cb_g = -2.0 * kb * (1.0 - kb) / kg * uv_scale;
        let cr_g = -2.0 * kr * (1.0 - kr) / kg * uv_scale;

        YuvToRgb {
            matrix: [
                y_scale, 0.0, cr_r, // R
                y_scale, cb_g, cr_g, // G
                y_scale, cb_b, 0.0, // B
            ],
            bias: [
                -y_scale * y_offset - cr_r * neutral,
                -y_scale * y_offset - (cb_g + cr_g) * neutral,
                -y_scale * y_offset - cb_b * neutral,
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// f32 推导有舍入误差，1e-3 足够区分矩阵/范围差异（系数间差 0.1 以上）。
    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    fn assert_coefficients(space: YuvColorSpace, matrix: [f32; 9], bias: [f32; 3]) {
        let got = space.to_rgb();
        for (i, (a, b)) in got.matrix.iter().zip(matrix.iter()).enumerate() {
            assert!(close(*a, *b), "matrix[{i}]: 期望 {b}, 实际 {a}");
        }
        for (i, (a, b)) in got.bias.iter().zip(bias.iter()).enumerate() {
            assert!(close(*a, *b), "bias[{i}]: 期望 {b}, 实际 {a}");
        }
    }

    #[test]
    fn yuv_color_space_defaults_to_bt709_limited_srgb() {
        let space = YuvColorSpace::default();
        assert_eq!(space.matrix, YuvMatrix::Bt709);
        assert_eq!(space.range, YuvRange::Limited);
        assert_eq!(space.transfer, TransferFunction::Srgb);
        assert_eq!(space, YuvColorSpace::bt709());
    }

    #[test]
    fn yuv_color_space_common_combinations_are_distinct() {
        // SD / HD / HDR 三种口径必须互不相等，否则声明就是空操作。
        assert_ne!(YuvColorSpace::bt601(), YuvColorSpace::bt709());
        assert_ne!(YuvColorSpace::bt709(), YuvColorSpace::bt2020_pq());
        let hdr = YuvColorSpace::bt2020_pq();
        assert_eq!(hdr.matrix, YuvMatrix::Bt2020);
        assert_eq!(hdr.range, YuvRange::Limited);
        assert_eq!(hdr.transfer, TransferFunction::Pq);
    }

    #[test]
    fn bt709_limited_matches_standard_coefficients() {
        assert_coefficients(
            YuvColorSpace::bt709(),
            [
                1.16438, 0.0, 1.79272, // R = 1.164Y + 1.793Cr
                1.16438, -0.21326, -0.53286, // G = 1.164Y - 0.213Cb - 0.533Cr
                1.16438, 2.11237, 0.0, // B = 1.164Y + 2.112Cb
            ],
            [-0.97293, 0.30147, -1.13339],
        );
    }

    #[test]
    fn bt601_limited_matches_standard_coefficients() {
        assert_coefficients(
            YuvColorSpace::bt601(),
            [
                1.16438, 0.0, 1.59603, // R = 1.164Y + 1.596Cr
                1.16438, -0.39176, -0.81321, // G
                1.16438, 2.01723, 0.0, // B = 1.164Y + 2.017Cb
            ],
            [-0.87419, 0.53178, -1.08552],
        );
    }

    #[test]
    fn each_matrix_uses_its_own_luma_coefficients() {
        // BT.2020 的 Kr/Kb 与 601/709 都不同，Cr → R 的系数必须随之变化。
        let b601 = YuvColorSpace::bt601().to_rgb();
        let b709 = YuvColorSpace::bt709().to_rgb();
        let b2020 = YuvColorSpace::bt2020_pq().to_rgb(); // transfer 不参与矩阵推导
        assert!(!close(b601.matrix[2], b709.matrix[2]));
        assert!(!close(b709.matrix[2], b2020.matrix[2]));
    }

    #[test]
    fn full_range_uses_zero_black_level_and_unit_luma_scale() {
        let limited = YuvColorSpace::bt709().to_rgb();
        let full =
            YuvColorSpace::new(YuvMatrix::Bt709, YuvRange::Full, TransferFunction::Srgb).to_rgb();
        assert!(close(limited.matrix[0], 255.0 / 219.0));
        assert!(close(full.matrix[0], 1.0));
        assert!(close(full.bias[0], -full.matrix[2] * (128.0 / 255.0)));
    }

    #[test]
    fn black_stays_black_and_white_stays_white_for_every_range() {
        // 中性色差 + 黑/白 Y 必须映射到 RGB 的 0/1，否则画面会整体发灰或偏色。
        let neutral = 128.0 / 255.0;
        let spaces = [
            YuvColorSpace::bt601(),
            YuvColorSpace::bt709(),
            YuvColorSpace::bt2020_pq(),
            YuvColorSpace::new(YuvMatrix::Bt709, YuvRange::Full, TransferFunction::Srgb),
        ];
        for space in spaces {
            let c = space.to_rgb();
            let (y_black, y_white) = match space.range {
                YuvRange::Limited => (16.0 / 255.0, 235.0 / 255.0),
                YuvRange::Full => (0.0, 1.0),
            };
            let apply = |y: f32, u: f32, v: f32, row: usize| {
                c.matrix[row * 3] * y
                    + c.matrix[row * 3 + 1] * u
                    + c.matrix[row * 3 + 2] * v
                    + c.bias[row]
            };
            for row in 0..3 {
                assert!(
                    close(apply(y_black, neutral, neutral, row), 0.0),
                    "{:?} 黑电平 row{row} 应为 0",
                    space.range
                );
                assert!(
                    close(apply(y_white, neutral, neutral, row), 1.0),
                    "{:?} 白电平 row{row} 应为 1",
                    space.range
                );
            }
        }
    }

    #[test]
    fn transfer_function_does_not_change_linear_matrix() {
        // PQ / sRGB 只影响 RGB 之后的 OETF，不该改这段线性矩阵。
        let srgb = YuvColorSpace::new(YuvMatrix::Bt2020, YuvRange::Limited, TransferFunction::Srgb)
            .to_rgb();
        assert_eq!(srgb, YuvColorSpace::bt2020_pq().to_rgb());
    }
}
