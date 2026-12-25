//! Lottie 关键帧时间缓动与空间插值。
//!
//! 复用 Lottie 的三次贝塞尔缓动模型 `(x1, y1, x2, y2)`：先以二分 + 牛顿法反解
//! `x(u) = t`，再求 `y(u)` 作为插值进度；位置关键帧带 `to`/`ti` 空间切线时，
//! 用该进度在三次空间贝塞尔上取点。全程不依赖系统时钟，同一帧号求值逐 bit 一致。

use super::expr::LottieEvalContext;
use super::model::{
    BezierEase, LottieKeyframe, LottiePathData, LottieProperty, LottieTransform, LottieValue,
};

impl LottieProperty {
    /// 在合成帧 `frame` 处求值；超出范围钳制到首尾关键帧。
    ///
    /// 表达式按默认 60fps、未知合成尺寸的上下文执行；合成内部求值走
    /// [`sample_with_context`](Self::sample_with_context) 以获得正确帧率与 `thisComp.*`。
    pub fn sample(&self, frame: f32) -> LottieValue {
        self.sample_with_context(frame, &LottieEvalContext::default())
    }

    /// 在指定合成上下文下求值：先按关键帧采样基准值，再执行属性表达式（含路径表达式）。
    ///
    /// 表达式求值失败（不支持的语法/函数、非有限结果、类型不兼容）时回退到关键帧值。
    pub fn sample_with_context(&self, frame: f32, context: &LottieEvalContext) -> LottieValue {
        let base = self.sample_keyframes(frame);
        if let Some(expression) = self.expression_node() {
            if let Some(value) = expression.evaluate(frame, context, &base, self) {
                return value;
            }
        }
        base
    }

    /// 仅按关键帧采样，不执行表达式（供表达式内建 `loopOut` / `valueAtTime` 与解析期回退）。
    pub(crate) fn sample_keyframes(&self, frame: f32) -> LottieValue {
        let keys = self.keyframes();
        if keys.is_empty() {
            return LottieValue::Scalar(0.0);
        }
        if keys.len() == 1 || frame <= keys[0].time {
            return keys[0].value.clone();
        }
        let last = keys.last().expect("已确认非空");
        if frame >= last.time {
            return last.end_value.clone().unwrap_or_else(|| last.value.clone());
        }
        let index = keys
            .partition_point(|key| key.time <= frame)
            .saturating_sub(1);
        let start = &keys[index];
        let end = &keys[index + 1];
        interpolate(start, end, frame)
    }
}

impl LottieTransform {
    /// 按帧与合成上下文采样位置：分离维度 `{s: true, x, y}` 分别求值 x/y 标量属性，
    /// 否则走组合的 [`position`](Self::position) 属性。
    pub fn sample_position(&self, frame: f32, context: &LottieEvalContext) -> [f32; 2] {
        match &self.separated_position {
            Some([x, y]) => [
                x.sample_with_context(frame, context).as_scalar(),
                y.sample_with_context(frame, context).as_scalar(),
            ],
            None => self
                .position
                .sample_with_context(frame, context)
                .as_vec2([0.0, 0.0]),
        }
    }
}

/// 在两个相邻关键帧之间插值。
fn interpolate(start: &LottieKeyframe, end: &LottieKeyframe, frame: f32) -> LottieValue {
    let span = end.time - start.time;
    if start.hold || span <= 0.0 {
        return start.value.clone();
    }
    let t = ((frame - start.time) / span).clamp(0.0, 1.0);
    let eased = cubic_bezier_ease(start.ease, t);
    let from = start.end_value.as_ref().unwrap_or(&start.value);
    let to = &end.value;

    // 位置关键帧的空间切线：`to` 为起点出切线，`ti` 为终点入切线（均相对端点）。
    if let (Some(to_tangent), Some(ti_tangent)) = (start.spatial_out, end.spatial_in) {
        if let (LottieValue::Vec(a), LottieValue::Vec(b)) = (from, to) {
            if a.len() >= 2 && b.len() >= 2 {
                let mut value = sample_spatial_bezier(
                    [a[0], a[1]],
                    [a[0] + to_tangent[0], a[1] + to_tangent[1]],
                    [b[0] + ti_tangent[0], b[1] + ti_tangent[1]],
                    [b[0], b[1]],
                    eased,
                );
                for index in 2..a.len().max(b.len()) {
                    value.push(lerp(
                        a.get(index).copied().unwrap_or(0.0),
                        b.get(index).copied().unwrap_or(0.0),
                        eased,
                    ));
                }
                return LottieValue::Vec(value);
            }
        }
    }

    match (from, to) {
        (LottieValue::Scalar(a), LottieValue::Scalar(b)) => {
            LottieValue::Scalar(lerp(*a, *b, eased))
        }
        (LottieValue::Vec(a), LottieValue::Vec(b)) => LottieValue::Vec(
            (0..a.len().max(b.len()))
                .map(|index| {
                    lerp(
                        a.get(index).copied().unwrap_or(0.0),
                        b.get(index).copied().unwrap_or(0.0),
                        eased,
                    )
                })
                .collect(),
        ),
        (LottieValue::Path(a), LottieValue::Path(b))
            if a.vertices.len() == b.vertices.len()
                && a.in_tangents.len() == b.in_tangents.len()
                && a.out_tangents.len() == b.out_tangents.len() =>
        {
            LottieValue::Path(LottiePathData {
                vertices: lerp_point_pairs(&a.vertices, &b.vertices, eased),
                in_tangents: lerp_point_pairs(&a.in_tangents, &b.in_tangents, eased),
                out_tangents: lerp_point_pairs(&a.out_tangents, &b.out_tangents, eased),
                closed: a.closed,
            })
        }
        // 顶点数不一致时无法逐点形变，按缓动进度在中点做确定性切帧回退。
        (LottieValue::Path(_), LottieValue::Path(_)) => {
            if eased < 0.5 {
                from.clone()
            } else {
                to.clone()
            }
        }
        _ => from.clone(),
    }
}

/// 线性插值。
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// 二维点集逐分量插值。
fn lerp_point_pairs(a: &[[f32; 2]], b: &[[f32; 2]], t: f32) -> Vec<[f32; 2]> {
    a.iter()
        .zip(b.iter())
        .map(|(p, q)| [lerp(p[0], q[0], t), lerp(p[1], q[1], t)])
        .collect()
}

/// 三次贝塞尔坐标分量。
fn cubic_component(p0: f32, p1: f32, p2: f32, p3: f32, t: f32) -> f32 {
    let u = 1.0 - t;
    u * u * u * p0 + 3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t * t * t * p3
}

/// 求解 Lottie 时间缓动：给定时间比例 `x`，返回进度 `y`。
///
/// 先做 8 次牛顿迭代（导数接近零时跳过），再用二分法收敛到 1e-5 精度，
/// 保证控制点 X 超出单调区时也不会发散。
pub fn cubic_bezier_ease(ease: BezierEase, x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let mut u = x;
    let mut converged = false;
    for _ in 0..8 {
        let current = cubic_component(0.0, ease.x1, ease.x2, 1.0, u) - x;
        if current.abs() < 1e-6 {
            converged = true;
            break;
        }
        let du = 3.0 * (1.0 - u) * (1.0 - u) * ease.x1
            + 6.0 * (1.0 - u) * u * (ease.x2 - ease.x1)
            + 3.0 * u * u * (1.0 - ease.x2);
        if du.abs() < 1e-6 {
            break;
        }
        u = (u - current / du).clamp(0.0, 1.0);
    }
    // 牛顿未收敛时用二分法兜底（x(t) 在 0..=1 上单调）。
    if !converged {
        let mut lo = 0.0_f32;
        let mut hi = 1.0_f32;
        u = x;
        for _ in 0..24 {
            let mid = (lo + hi) * 0.5;
            let value = cubic_component(0.0, ease.x1, ease.x2, 1.0, mid);
            u = mid;
            if (value - x).abs() < 1e-6 {
                break;
            }
            if value < x {
                lo = mid;
            } else {
                hi = mid;
            }
        }
    }
    cubic_component(0.0, ease.y1, ease.y2, 1.0, u)
}

/// 在二维三次空间贝塞尔上取点。
fn sample_spatial_bezier(
    p0: [f32; 2],
    c1: [f32; 2],
    c2: [f32; 2],
    p3: [f32; 2],
    t: f32,
) -> Vec<f32> {
    vec![
        cubic_component(p0[0], c1[0], c2[0], p3[0], t),
        cubic_component(p0[1], c1[1], c2[1], p3[1], t),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lottie::model::LottieKeyframe;

    /// 线性缓动在关键帧中点给出精确中值。
    #[test]
    fn linear_easing_interpolates_midpoint() {
        let keys = vec![
            LottieKeyframe {
                time: 0.0,
                value: LottieValue::Scalar(0.0),
                end_value: None,
                ease: BezierEase::default(),
                hold: false,
                spatial_out: None,
                spatial_in: None,
            },
            LottieKeyframe {
                time: 10.0,
                value: LottieValue::Scalar(100.0),
                end_value: None,
                ease: BezierEase::default(),
                hold: false,
                spatial_out: None,
                spatial_in: None,
            },
        ];
        let prop = LottieProperty::animated(keys).unwrap();
        assert_eq!(prop.sample(-5.0), LottieValue::Scalar(0.0));
        assert_eq!(prop.sample(5.0), LottieValue::Scalar(50.0));
        assert_eq!(prop.sample(99.0), LottieValue::Scalar(100.0));
    }

    /// 贝塞尔缓动 `ease-in-out` 在中点精确为 0.5，在四分之一处小于线性值。
    #[test]
    fn cubic_bezier_ease_in_out() {
        let ease = BezierEase {
            x1: 0.42,
            y1: 0.0,
            x2: 0.58,
            y2: 1.0,
        };
        assert!((cubic_bezier_ease(ease, 0.5) - 0.5).abs() < 1e-4);
        assert!(cubic_bezier_ease(ease, 0.25) < 0.25);
        assert!(cubic_bezier_ease(ease, 0.75) > 0.75);
    }

    /// 保持关键帧在区间内保持起点值，不插值。
    #[test]
    fn hold_keyframe_steps_value() {
        let keys = vec![
            LottieKeyframe {
                time: 0.0,
                value: LottieValue::Vec(vec![10.0, 20.0]),
                end_value: None,
                ease: BezierEase::default(),
                hold: true,
                spatial_out: None,
                spatial_in: None,
            },
            LottieKeyframe {
                time: 10.0,
                value: LottieValue::Vec(vec![90.0, 80.0]),
                end_value: None,
                ease: BezierEase::default(),
                hold: false,
                spatial_out: None,
                spatial_in: None,
            },
        ];
        let prop = LottieProperty::animated(keys).unwrap();
        assert_eq!(prop.sample(5.0), LottieValue::Vec(vec![10.0, 20.0]));
        assert_eq!(prop.sample(10.0), LottieValue::Vec(vec![90.0, 80.0]));
    }

    /// 空间切线使位置沿曲线而非直线移动。
    #[test]
    fn spatial_tangent_curves_position() {
        let keys = vec![
            LottieKeyframe {
                time: 0.0,
                value: LottieValue::Vec(vec![0.0, 0.0]),
                end_value: None,
                ease: BezierEase::default(),
                hold: false,
                spatial_out: Some([0.0, -100.0]),
                spatial_in: None,
            },
            LottieKeyframe {
                time: 10.0,
                value: LottieValue::Vec(vec![100.0, 0.0]),
                end_value: None,
                ease: BezierEase::default(),
                hold: false,
                spatial_out: None,
                spatial_in: Some([0.0, -100.0]),
            },
        ];
        let prop = LottieProperty::animated(keys).unwrap();
        let LottieValue::Vec(mid) = prop.sample(5.0) else {
            panic!("应为向量");
        };
        assert!((mid[0] - 50.0).abs() < 1e-4);
        assert!(mid[1] < -30.0, "空间曲线中点应向上拱起，实际 y={}", mid[1]);
    }

    /// 顶点数不一致的路径形变按缓动进度确定性切帧回退。
    #[test]
    fn mismatched_path_vertex_counts_step_at_midpoint() {
        let triangle = LottiePathData {
            vertices: vec![[0.0, 0.0], [10.0, 0.0], [5.0, 10.0]],
            in_tangents: vec![[0.0, 0.0]; 3],
            out_tangents: vec![[0.0, 0.0]; 3],
            closed: true,
        };
        let square = LottiePathData {
            vertices: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]],
            in_tangents: vec![[0.0, 0.0]; 4],
            out_tangents: vec![[0.0, 0.0]; 4],
            closed: true,
        };
        let keys = vec![
            LottieKeyframe {
                time: 0.0,
                value: LottieValue::Path(triangle.clone()),
                end_value: None,
                ease: BezierEase::default(),
                hold: false,
                spatial_out: None,
                spatial_in: None,
            },
            LottieKeyframe {
                time: 10.0,
                value: LottieValue::Path(square.clone()),
                end_value: None,
                ease: BezierEase::default(),
                hold: false,
                spatial_out: None,
                spatial_in: None,
            },
        ];
        let prop = LottieProperty::animated(keys).unwrap();
        assert_eq!(prop.sample(4.9), LottieValue::Path(triangle));
        assert_eq!(prop.sample(5.1), LottieValue::Path(square));
        assert_eq!(prop.sample(2.0), prop.sample(2.0));
    }
}
