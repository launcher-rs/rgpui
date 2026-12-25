//! Lottie 几何：二维仿射变换、三次贝塞尔路径、参数化图元与按弧长修剪。
//!
//! 所有路径统一表示为 [`LottieBezierPath`]（若干 [`LottieSubpath`]，每段为
//! [`CubicSegment`]），因此 Lottie 路径、椭圆/矩形/星形与修剪路径结果可以共享
//! 同一套变换与 SVG 序列化逻辑。修剪路径通过自适应采样求弧长 + de Casteljau
//! 精确切分三次曲线，不把曲线退化为折线。

use std::fmt::Write as _;

use super::model::LottiePathData;

/// 椭圆四段贝塞尔近似的控制点系数 `4/3 * (sqrt(2) - 1)`。
const KAPPA: f32 = 0.552_284_75;
/// 单段三次曲线的弧长采样数（修剪路径精度）。
const ARC_SAMPLES: usize = 20;

/// 二维仿射变换：`(x', y') = (a·x + c·y + e, b·x + d·y + f)`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LottieAffine {
    /// 水平缩放 / 旋转分量。
    pub a: f32,
    /// 垂直倾斜 / 旋转分量。
    pub b: f32,
    /// 水平倾斜 / 旋转分量。
    pub c: f32,
    /// 垂直缩放 / 旋转分量。
    pub d: f32,
    /// 水平平移。
    pub e: f32,
    /// 垂直平移。
    pub f: f32,
}

impl Default for LottieAffine {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl LottieAffine {
    /// 恒等变换。
    pub const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    /// 平移变换。
    pub fn translation(x: f32, y: f32) -> Self {
        Self {
            e: x,
            f: y,
            ..Self::IDENTITY
        }
    }

    /// 缩放变换。
    pub fn scale(sx: f32, sy: f32) -> Self {
        Self {
            a: sx,
            d: sy,
            ..Self::IDENTITY
        }
    }

    /// 顺时针旋转（度）。
    pub fn rotation(degrees: f32) -> Self {
        let radians = degrees.to_radians();
        let (sin, cos) = radians.sin_cos();
        Self {
            a: cos,
            b: sin,
            c: -sin,
            d: cos,
            e: 0.0,
            f: 0.0,
        }
    }

    /// 合成两个变换：先应用 `other`，再应用 `self`。
    pub fn multiply(self, other: Self) -> Self {
        Self {
            a: self.a * other.a + self.c * other.b,
            b: self.b * other.a + self.d * other.b,
            c: self.a * other.c + self.c * other.d,
            d: self.b * other.c + self.d * other.d,
            e: self.a * other.e + self.c * other.f + self.e,
            f: self.b * other.e + self.d * other.f + self.f,
        }
    }

    /// 变换一个二维点。
    pub fn apply(self, point: [f32; 2]) -> [f32; 2] {
        [
            self.a * point[0] + self.c * point[1] + self.e,
            self.b * point[0] + self.d * point[1] + self.f,
        ]
    }

    /// 由 Lottie 图层/组变换构造：`translate(p) · rotate(r) · scale(s) · translate(-a)`。
    pub fn from_parts(
        position: [f32; 2],
        anchor: [f32; 2],
        scale: [f32; 2],
        rotation_deg: f32,
    ) -> Self {
        Self::translation(position[0], position[1])
            .multiply(Self::rotation(rotation_deg))
            .multiply(Self::scale(scale[0], scale[1]))
            .multiply(Self::translation(-anchor[0], -anchor[1]))
    }
}

/// 一段三次贝塞尔曲线。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CubicSegment {
    /// 起点。
    pub p0: [f32; 2],
    /// 第一控制点。
    pub c1: [f32; 2],
    /// 第二控制点。
    pub c2: [f32; 2],
    /// 终点。
    pub p3: [f32; 2],
}

impl CubicSegment {
    /// 直线段（两个控制点落在三分点）。
    fn line(p0: [f32; 2], p3: [f32; 2]) -> Self {
        Self {
            p0,
            c1: [p0[0] + (p3[0] - p0[0]) / 3.0, p0[1] + (p3[1] - p0[1]) / 3.0],
            c2: [
                p0[0] + (p3[0] - p0[0]) * 2.0 / 3.0,
                p0[1] + (p3[1] - p0[1]) * 2.0 / 3.0,
            ],
            p3,
        }
    }

    /// 在参数 `t` 处取点。
    fn point_at(self, t: f32) -> [f32; 2] {
        let u = 1.0 - t;
        let w0 = u * u * u;
        let w1 = 3.0 * u * u * t;
        let w2 = 3.0 * u * t * t;
        let w3 = t * t * t;
        [
            w0 * self.p0[0] + w1 * self.c1[0] + w2 * self.c2[0] + w3 * self.p3[0],
            w0 * self.p0[1] + w1 * self.c1[1] + w2 * self.c2[1] + w3 * self.p3[1],
        ]
    }

    /// 用 de Casteljau 在 `t` 处切分为左右两段。
    fn split_at(self, t: f32) -> (Self, Self) {
        let mix = |a: [f32; 2], b: [f32; 2]| -> [f32; 2] {
            [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
        };
        let p01 = mix(self.p0, self.c1);
        let p12 = mix(self.c1, self.c2);
        let p23 = mix(self.c2, self.p3);
        let p012 = mix(p01, p12);
        let p123 = mix(p12, p23);
        let p0123 = mix(p012, p123);
        (
            Self {
                p0: self.p0,
                c1: p01,
                c2: p012,
                p3: p0123,
            },
            Self {
                p0: p0123,
                c1: p123,
                c2: p23,
                p3: self.p3,
            },
        )
    }

    /// 取 `t0..=t1` 子区间对应的精确三次曲线。
    fn subsegment(self, t0: f32, t1: f32) -> Self {
        let (_, right) = self.split_at(t0);
        let local = if (1.0 - t0).abs() > 1e-6 {
            ((t1 - t0) / (1.0 - t0)).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let (middle, _) = right.split_at(local);
        middle
    }

    /// 弧长采样表（含 `ARC_SAMPLES + 1` 个累计距离）。
    fn arc_lengths(self) -> Vec<f32> {
        let mut lengths = Vec::with_capacity(ARC_SAMPLES + 1);
        let mut total = 0.0;
        let mut previous = self.p0;
        lengths.push(0.0);
        for step in 1..=ARC_SAMPLES {
            let point = self.point_at(step as f32 / ARC_SAMPLES as f32);
            total += (point[0] - previous[0]).hypot(point[1] - previous[1]);
            lengths.push(total);
            previous = point;
        }
        lengths
    }

    /// 由累计弧长表反解参数 `t`。
    fn parameter_at_length(lengths: &[f32], target: f32) -> f32 {
        let total = lengths.last().copied().unwrap_or(0.0);
        if total <= 1e-6 {
            return 0.0;
        }
        let target = target.clamp(0.0, total);
        let mut lo = 0.0_f32;
        let mut hi = 1.0_f32;
        for _ in 0..18 {
            let mid = (lo + hi) * 0.5;
            let length = sample_arc_length(lengths, mid);
            if length < target {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        (lo + hi) * 0.5
    }

    /// 应用仿射变换。
    fn transformed(self, affine: LottieAffine) -> Self {
        Self {
            p0: affine.apply(self.p0),
            c1: affine.apply(self.c1),
            c2: affine.apply(self.c2),
            p3: affine.apply(self.p3),
        }
    }
}

/// 在采样弧长表上按参数线性插值累计长度。
fn sample_arc_length(lengths: &[f32], t: f32) -> f32 {
    let scaled = t.clamp(0.0, 1.0) * (lengths.len() - 1) as f32;
    let index = (scaled.floor() as usize).min(lengths.len() - 2);
    let fraction = scaled - index as f32;
    lengths[index] + (lengths[index + 1] - lengths[index]) * fraction
}

/// 判断一段三次曲线是否退化位于直线三分点（即可当作直线折线段）。
fn is_straight_segment(segment: CubicSegment) -> bool {
    let third = |a: [f32; 2], b: [f32; 2]| -> [f32; 2] {
        [a[0] + (b[0] - a[0]) / 3.0, a[1] + (b[1] - a[1]) / 3.0]
    };
    let two_third = |a: [f32; 2], b: [f32; 2]| -> [f32; 2] {
        [
            a[0] + (b[0] - a[0]) * 2.0 / 3.0,
            a[1] + (b[1] - a[1]) * 2.0 / 3.0,
        ]
    };
    let c1 = third(segment.p0, segment.p3);
    let c2 = two_third(segment.p0, segment.p3);
    (segment.c1[0] - c1[0]).abs() < 1e-3
        && (segment.c1[1] - c1[1]).abs() < 1e-3
        && (segment.c2[0] - c2[0]).abs() < 1e-3
        && (segment.c2[1] - c2[1]).abs() < 1e-3
}

/// 折线顶点的圆角几何：入切点、出切点与两个三次控制点。
#[derive(Clone, Copy)]
struct RoundedCorner {
    a: [f32; 2],
    b: [f32; 2],
    c1: [f32; 2],
    c2: [f32; 2],
}

/// 在 `vertex` 处按 `radius` 构造圆角；共线或边长过小返回 `None`。
fn corner_between(
    prev: [f32; 2],
    vertex: [f32; 2],
    next: [f32; 2],
    radius: f32,
) -> Option<RoundedCorner> {
    let in_vec = [vertex[0] - prev[0], vertex[1] - prev[1]];
    let out_vec = [next[0] - vertex[0], next[1] - vertex[1]];
    let in_len = in_vec[0].hypot(in_vec[1]);
    let out_len = out_vec[0].hypot(out_vec[1]);
    if in_len <= 1e-4 || out_len <= 1e-4 {
        return None;
    }
    let in_dir = [in_vec[0] / in_len, in_vec[1] / in_len];
    let out_dir = [out_vec[0] / out_len, out_vec[1] / out_len];
    if (in_dir[0] * out_dir[1] - in_dir[1] * out_dir[0]).abs() < 1e-4 {
        return None;
    }
    let d = radius.min(in_len * 0.5).min(out_len * 0.5);
    let a = [vertex[0] - in_dir[0] * d, vertex[1] - in_dir[1] * d];
    let b = [vertex[0] + out_dir[0] * d, vertex[1] + out_dir[1] * d];
    let k = d * KAPPA;
    Some(RoundedCorner {
        a,
        b,
        c1: [a[0] + in_dir[0] * k, a[1] + in_dir[1] * k],
        c2: [b[0] - out_dir[0] * k, b[1] - out_dir[1] * k],
    })
}

/// 对折线子路径应用圆角；含曲线段的子路径原样保留。
fn round_subpath(subpath: &LottieSubpath, radius: f32) -> LottieSubpath {
    if subpath.segments.len() < 2 || !subpath.segments.iter().copied().all(is_straight_segment) {
        return subpath.clone();
    }
    let vertices: Vec<[f32; 2]> = if subpath.closed {
        subpath.segments.iter().map(|segment| segment.p0).collect()
    } else {
        let mut list = Vec::with_capacity(subpath.segments.len() + 1);
        list.push(subpath.segments[0].p0);
        list.extend(subpath.segments.iter().map(|segment| segment.p3));
        list
    };
    let n = vertices.len();
    let mut segments = Vec::new();
    if subpath.closed {
        let corners = (0..n)
            .map(|i| {
                corner_between(
                    vertices[(i + n - 1) % n],
                    vertices[i],
                    vertices[(i + 1) % n],
                    radius,
                )
            })
            .collect::<Vec<_>>();
        for i in 0..n {
            let next_a = corners[(i + 1) % n].map_or(vertices[(i + 1) % n], |c| c.a);
            if let Some(corner) = corners[i] {
                segments.push(CubicSegment {
                    p0: corner.a,
                    c1: corner.c1,
                    c2: corner.c2,
                    p3: corner.b,
                });
                segments.push(CubicSegment::line(corner.b, next_a));
            } else {
                segments.push(CubicSegment::line(vertices[i], next_a));
            }
        }
    } else {
        let mut last = vertices[0];
        for i in 1..n - 1 {
            let Some(corner) =
                corner_between(vertices[i - 1], vertices[i], vertices[i + 1], radius)
            else {
                continue;
            };
            segments.push(CubicSegment::line(last, corner.a));
            segments.push(CubicSegment {
                p0: corner.a,
                c1: corner.c1,
                c2: corner.c2,
                p3: corner.b,
            });
            last = corner.b;
        }
        segments.push(CubicSegment::line(last, vertices[n - 1]));
    }
    LottieSubpath {
        segments,
        closed: subpath.closed,
    }
}

/// 一条子路径（若干首尾相连的三次曲线）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LottieSubpath {
    /// 曲线段。
    pub segments: Vec<CubicSegment>,
    /// 是否闭合。
    pub closed: bool,
}

/// 完整的 Lottie 贝塞尔路径。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LottieBezierPath {
    /// 子路径列表。
    pub subpaths: Vec<LottieSubpath>,
}

impl LottieBezierPath {
    /// 从 Lottie 路径数据构造（切线相对顶点）。
    pub fn from_lottie_path(data: &LottiePathData) -> Self {
        let count = data.vertices.len();
        if count < 2 {
            return Self::default();
        }
        let segments = count - 1 + usize::from(data.closed);
        let mut list = Vec::with_capacity(segments);
        for index in 0..segments {
            let next = (index + 1) % count;
            let p0 = data.vertices[index];
            let p3 = data.vertices[next];
            let c1 = [
                p0[0] + data.out_tangents[index][0],
                p0[1] + data.out_tangents[index][1],
            ];
            let c2 = [
                p3[0] + data.in_tangents[next][0],
                p3[1] + data.in_tangents[next][1],
            ];
            list.push(CubicSegment { p0, c1, c2, p3 });
        }
        Self {
            subpaths: vec![LottieSubpath {
                segments: list,
                closed: data.closed,
            }],
        }
    }

    /// 生成椭圆路径（中心 `center`，宽高 `size`）。
    pub fn ellipse(center: [f32; 2], size: [f32; 2]) -> Self {
        let rx = size[0].abs() * 0.5;
        let ry = size[1].abs() * 0.5;
        if rx <= 0.0 || ry <= 0.0 {
            return Self::default();
        }
        let kx = rx * KAPPA;
        let ky = ry * KAPPA;
        let (cx, cy) = (center[0], center[1]);
        let segments = vec![
            CubicSegment {
                p0: [cx, cy - ry],
                c1: [cx + kx, cy - ry],
                c2: [cx + rx, cy - ky],
                p3: [cx + rx, cy],
            },
            CubicSegment {
                p0: [cx + rx, cy],
                c1: [cx + rx, cy + ky],
                c2: [cx + kx, cy + ry],
                p3: [cx, cy + ry],
            },
            CubicSegment {
                p0: [cx, cy + ry],
                c1: [cx - kx, cy + ry],
                c2: [cx - rx, cy + ky],
                p3: [cx - rx, cy],
            },
            CubicSegment {
                p0: [cx - rx, cy],
                c1: [cx - rx, cy - ky],
                c2: [cx - kx, cy - ry],
                p3: [cx, cy - ry],
            },
        ];
        Self {
            subpaths: vec![LottieSubpath {
                segments,
                closed: true,
            }],
        }
    }

    /// 生成矩形 / 圆角矩形路径（中心 `center`，宽高 `size`，圆角 `radius`）。
    pub fn rounded_rect(center: [f32; 2], size: [f32; 2], radius: f32) -> Self {
        let w = size[0].abs();
        let h = size[1].abs();
        if w <= 0.0 || h <= 0.0 {
            return Self::default();
        }
        let r = radius.max(0.0).min(w * 0.5).min(h * 0.5);
        let left = center[0] - w * 0.5;
        let right = center[0] + w * 0.5;
        let top = center[1] - h * 0.5;
        let bottom = center[1] + h * 0.5;
        if r <= 0.0 {
            let segments = vec![
                CubicSegment::line([right, top], [right, bottom]),
                CubicSegment::line([right, bottom], [left, bottom]),
                CubicSegment::line([left, bottom], [left, top]),
                CubicSegment::line([left, top], [right, top]),
            ];
            return Self {
                subpaths: vec![LottieSubpath {
                    segments,
                    closed: true,
                }],
            };
        }
        let k = r * KAPPA;
        // 从右上圆角起点出发，依次绕 上边 → 左上 → 左边 → 左下 → 下边 → 右下 → 右边 → 右上。
        let segments = vec![
            CubicSegment::line([right - r, top], [left + r, top]),
            CubicSegment {
                p0: [left + r, top],
                c1: [left + r - k, top],
                c2: [left, top + r - k],
                p3: [left, top + r],
            },
            CubicSegment::line([left, top + r], [left, bottom - r]),
            CubicSegment {
                p0: [left, bottom - r],
                c1: [left, bottom - r + k],
                c2: [left + r - k, bottom],
                p3: [left + r, bottom],
            },
            CubicSegment::line([left + r, bottom], [right - r, bottom]),
            CubicSegment {
                p0: [right - r, bottom],
                c1: [right - r + k, bottom],
                c2: [right, bottom - r + k],
                p3: [right, bottom - r],
            },
            CubicSegment::line([right, bottom - r], [right, top + r]),
            CubicSegment {
                p0: [right, top + r],
                c1: [right, top + r - k],
                c2: [right - r + k, top],
                p3: [right - r, top],
            },
        ];
        Self {
            subpaths: vec![LottieSubpath {
                segments,
                closed: true,
            }],
        }
    }

    /// 生成星形或正多边形（`kind`: 1=星形，2=多边形）。
    pub fn polystar(
        center: [f32; 2],
        kind: u8,
        points: f32,
        rotation_deg: f32,
        outer_radius: f32,
        inner_radius: f32,
    ) -> Self {
        let count = points.round().max(3.0) as usize;
        let (outer, inner) = if kind == 1 {
            (outer_radius.max(0.0), inner_radius.max(0.0))
        } else {
            (outer_radius.max(0.0), outer_radius.max(0.0))
        };
        if outer <= 0.0 {
            return Self::default();
        }
        let total = if kind == 1 { count * 2 } else { count };
        let step = std::f32::consts::TAU / total as f32;
        let base = rotation_deg.to_radians() - std::f32::consts::FRAC_PI_2;
        let vertices: Vec<[f32; 2]> = (0..total)
            .map(|index| {
                let radius = if index % 2 == 0 { outer } else { inner };
                let angle = base + index as f32 * step;
                [
                    center[0] + angle.cos() * radius,
                    center[1] + angle.sin() * radius,
                ]
            })
            .collect();
        let segments = vertices
            .iter()
            .zip(vertices.iter().skip(1).chain(vertices.first()))
            .map(|(a, b)| CubicSegment::line(*a, *b))
            .collect();
        Self {
            subpaths: vec![LottieSubpath {
                segments,
                closed: true,
            }],
        }
    }

    /// 应用仿射变换。
    pub fn transformed(mut self, affine: LottieAffine) -> Self {
        for subpath in &mut self.subpaths {
            for segment in &mut subpath.segments {
                *segment = segment.transformed(affine);
            }
        }
        self
    }

    /// 对折线子路径的拐角做三次贝塞尔圆角化；曲线段原样保留。
    ///
    /// 圆角半径按相邻两边长度的一半钳制，避免相邻拐角互相穿过。
    pub fn round_corners(&self, radius: f32) -> Self {
        if radius <= 0.0 {
            return self.clone();
        }
        let subpaths = self
            .subpaths
            .iter()
            .map(|subpath| round_subpath(subpath, radius))
            .collect();
        Self { subpaths }
    }

    /// 是否包含可绘制曲线。
    pub fn is_empty(&self) -> bool {
        self.subpaths
            .iter()
            .all(|subpath| subpath.segments.is_empty())
    }

    /// 序列化为 SVG `path d` 数据。
    pub fn to_svg_data(&self) -> String {
        let mut out = String::new();
        for subpath in &self.subpaths {
            let Some(first) = subpath.segments.first() else {
                continue;
            };
            let _ = write!(out, "M{:.4} {:.4}", first.p0[0], first.p0[1]);
            for segment in &subpath.segments {
                let _ = write!(
                    out,
                    "C{:.4} {:.4} {:.4} {:.4} {:.4} {:.4}",
                    segment.c1[0],
                    segment.c1[1],
                    segment.c2[0],
                    segment.c2[1],
                    segment.p3[0],
                    segment.p3[1]
                );
            }
            if subpath.closed {
                out.push('Z');
            }
        }
        out
    }

    /// 按 Lottie 修剪路径参数裁剪：`start`/`end` 为百分比，`offset` 为度，
    /// `mode = 1` 对每个子路径独立作用，`mode = 2` 将所有子路径视为一条连续路径。
    pub fn trim(&self, start: f32, end: f32, offset: f32, mode: u8) -> Self {
        let start = (start / 100.0).clamp(0.0, 1.0);
        let end = (end / 100.0).clamp(0.0, 1.0);
        let span = end - start;
        if span >= 1.0 - 1e-6 {
            return self.clone();
        }
        if span <= 1e-6 {
            return Self::default();
        }
        let shift = (offset / 360.0).rem_euclid(1.0);
        let a = (start + shift).rem_euclid(1.0);
        let b = (end + shift).rem_euclid(1.0);
        // 把环绕区间拆为若干个不跨 0 的连续区间。
        let ranges: Vec<(f32, f32)> = if b >= a {
            vec![(a, b)]
        } else {
            vec![(a, 1.0), (0.0, b)]
        };
        let mut result = Self::default();
        if mode == 2 {
            let entries: Vec<(&CubicSegment, usize)> = self
                .subpaths
                .iter()
                .enumerate()
                .flat_map(|(index, subpath)| subpath.segments.iter().map(move |seg| (seg, index)))
                .collect();
            for (lo, hi) in ranges {
                trim_segments(&entries, lo, hi, &mut result.subpaths);
            }
        } else {
            for subpath in &self.subpaths {
                let entries: Vec<(&CubicSegment, usize)> =
                    subpath.segments.iter().map(|seg| (seg, 0)).collect();
                for (lo, hi) in &ranges {
                    trim_segments(&entries, *lo, *hi, &mut result.subpaths);
                }
            }
        }
        result
    }

    /// 按弧长把路径切为虚线段，保留三次曲线而非退化为折线。
    ///
    /// `pattern` 为交替的实线与间隔长度（Lottie 坐标系）；`offset` 为虚线相位偏移。
    /// 空 `pattern` 返回原路径，全零 `pattern` 返回空路径。
    pub fn dash(&self, pattern: &[f32], offset: f32) -> Self {
        if pattern.is_empty() || self.is_empty() {
            return self.clone();
        }
        let period: f32 = pattern.iter().copied().map(|v| v.max(0.0)).sum();
        if period <= 1e-6 {
            return Self::default();
        }
        let mut result = Self::default();
        for subpath in &self.subpaths {
            let entries: Vec<(&CubicSegment, usize)> =
                subpath.segments.iter().map(|seg| (seg, 0)).collect();
            let total: f32 = entries
                .iter()
                .map(|(seg, _)| seg.arc_lengths().last().copied().unwrap_or(0.0))
                .sum();
            if total <= 1e-6 {
                continue;
            }
            let shift = offset.rem_euclid(period);
            let mut cursor = -shift;
            let mut index = 0_usize;
            // 防御异常巨大的 pattern / 极小虚线导致的死循环。
            let mut guard = 0_usize;
            while cursor < total && guard < 4096 {
                let len = pattern[index % pattern.len()].max(0.0);
                let start = cursor.max(0.0);
                let end = (cursor + len).min(total);
                if index.is_multiple_of(2) && end - start > 1e-4 {
                    trim_segments(&entries, start / total, end / total, &mut result.subpaths);
                }
                cursor += len;
                index += 1;
                guard += 1;
            }
        }
        result
    }
}

/// 按累计弧长比例 `[lo, hi]` 从连续段列表中截取曲线，推入输出子路径。
fn trim_segments(
    entries: &[(&CubicSegment, usize)],
    lo: f32,
    hi: f32,
    out: &mut Vec<LottieSubpath>,
) {
    let lengths: Vec<Vec<f32>> = entries.iter().map(|(seg, _)| seg.arc_lengths()).collect();
    let total: f32 = lengths
        .iter()
        .map(|list| list.last().copied().unwrap_or(0.0))
        .sum();
    if total <= 1e-6 {
        return;
    }
    let target_lo = lo * total;
    let target_hi = hi * total;
    let mut offset = 0.0_f32;
    let mut current: Option<LottieSubpath> = None;
    let mut last_group: Option<usize> = None;

    for ((segment, group), arc) in entries.iter().zip(lengths.iter()) {
        let seg_len = arc.last().copied().unwrap_or(0.0);
        let seg_start = offset;
        let seg_end = offset + seg_len;
        offset = seg_end;
        if seg_end <= target_lo + 1e-6 || seg_start >= target_hi - 1e-6 || seg_len <= 1e-6 {
            continue;
        }
        let t0 = if target_lo > seg_start {
            CubicSegment::parameter_at_length(arc, target_lo - seg_start)
        } else {
            0.0
        };
        let t1 = if target_hi < seg_end {
            CubicSegment::parameter_at_length(arc, target_hi - seg_start)
        } else {
            1.0
        };
        if t1 <= t0 + 1e-5 {
            continue;
        }
        if current.is_none() || last_group != Some(*group) {
            if let Some(subpath) = current.take() {
                out.push(subpath);
            }
            current = Some(LottieSubpath {
                segments: Vec::new(),
                closed: false,
            });
            last_group = Some(*group);
        }
        if let Some(subpath) = current.as_mut() {
            subpath.segments.push(segment.subsegment(t0, t1));
        }
    }
    if let Some(subpath) = current {
        out.push(subpath);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 仿射变换按先旋转再平移的顺序合成。
    #[test]
    fn affine_composes_rotation_and_translation() {
        let transform =
            LottieAffine::translation(10.0, 20.0).multiply(LottieAffine::rotation(90.0));
        let point = transform.apply([1.0, 0.0]);
        assert!((point[0] - 10.0).abs() < 1e-5);
        assert!((point[1] - 21.0).abs() < 1e-5);
    }

    /// 椭圆与圆角矩形生成闭合的四段/八段贝塞尔路径。
    #[test]
    fn primitives_generate_closed_paths() {
        let ellipse = LottieBezierPath::ellipse([50.0, 50.0], [40.0, 20.0]);
        assert_eq!(ellipse.subpaths.len(), 1);
        assert_eq!(ellipse.subpaths[0].segments.len(), 4);
        assert!(ellipse.subpaths[0].closed);
        assert!(ellipse.to_svg_data().starts_with("M50.0000 40.0000C"));

        let rect = LottieBezierPath::rounded_rect([0.0, 0.0], [100.0, 50.0], 10.0);
        assert_eq!(rect.subpaths[0].segments.len(), 8);
        let sharp = LottieBezierPath::rounded_rect([0.0, 0.0], [100.0, 50.0], 0.0);
        assert_eq!(sharp.subpaths[0].segments.len(), 4);
    }

    /// 修剪路径保留弧长区间并打断闭合标记。
    #[test]
    fn trim_selects_arc_length_range() {
        let rect = LottieBezierPath::rounded_rect([0.0, 0.0], [100.0, 100.0], 0.0);
        let quarter = rect.trim(0.0, 25.0, 0.0, 1);
        assert!(!quarter.is_empty());
        assert!(!quarter.subpaths[0].closed);
        assert_eq!(quarter.subpaths[0].segments.len(), 1);
        let start = quarter.subpaths[0].segments[0].p0;
        let end = quarter.subpaths[0].segments[0].p3;
        assert!((start[0] - 50.0).abs() < 1e-3 && (start[1] + 50.0).abs() < 1e-3);
        assert!((end[0] - 50.0).abs() < 1e-3 && (end[1] - 50.0).abs() < 1e-3);
        assert_eq!(rect.trim(0.0, 0.0, 0.0, 1).subpaths.len(), 0);
        assert_eq!(rect.trim(0.0, 100.0, 0.0, 1), rect);
    }

    /// 带偏移的环绕区间拆成两段输出。
    #[test]
    fn trim_wraps_across_zero() {
        let rect = LottieBezierPath::rounded_rect([0.0, 0.0], [100.0, 100.0], 0.0);
        // 偏移 270° 后 0..40% 的区间跨过路径起点，拆成两段输出。
        let wrapped = rect.trim(0.0, 40.0, 270.0, 1);
        assert_eq!(wrapped.subpaths.len(), 2);
    }

    /// 虚线按弧长切分并保留曲线，偏移改变各段位置。
    #[test]
    fn dash_splits_path_by_arc_length() {
        let line = LottieBezierPath {
            subpaths: vec![LottieSubpath {
                segments: vec![CubicSegment::line([0.0, 0.0], [100.0, 0.0])],
                closed: false,
            }],
        };
        let dashed = line.dash(&[10.0, 10.0], 0.0);
        assert_eq!(dashed.subpaths.len(), 5);
        assert!((dashed.subpaths[0].segments[0].p0[0]).abs() < 1e-3);
        assert!((dashed.subpaths[0].segments[0].p3[0] - 10.0).abs() < 1e-3);
        assert!((dashed.subpaths[1].segments[0].p0[0] - 20.0).abs() < 1e-3);
        let shifted = line.dash(&[10.0, 10.0], 5.0);
        assert!((shifted.subpaths[0].segments[0].p0[0]).abs() < 1e-3);
        assert!((shifted.subpaths[0].segments[0].p3[0] - 5.0).abs() < 1e-3);
        assert_eq!(line.dash(&[0.0, 0.0], 0.0).subpaths.len(), 0);
    }
}
