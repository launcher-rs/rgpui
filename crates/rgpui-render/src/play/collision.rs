//! 2D 碰撞检测与空间网格宽相：AABB / 圆 / OBB-SAT、射线、分层掩码。
//!
//! 仅做窄相检测与接触法线（不负责冲量解算），面向弹球、平台跳跃、触发区等
//! 小游戏场景；宽相用均匀网格按包围盒筛除远距离配对，保持零新依赖与确定性。

use std::collections::{BTreeMap, BTreeSet};

/// 二维碰撞形状。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// 轴对齐矩形（中心 + 半宽高）。
    Aabb {
        /// 中心坐标。
        center: [f32; 2],
        /// 半宽与半高（必须非负）。
        half_extents: [f32; 2],
    },
    /// 圆（中心 + 半径）。
    Circle {
        /// 圆心坐标。
        center: [f32; 2],
        /// 半径（必须非负）。
        radius: f32,
    },
    /// 有向矩形（中心 + 半宽高 + 顺时针旋转弧度）。
    Obb {
        /// 中心坐标。
        center: [f32; 2],
        /// 局部半宽与半高（必须非负）。
        half_extents: [f32; 2],
        /// 顺时针旋转弧度。
        rotation: f32,
    },
}

impl Shape {
    /// 构造轴对齐矩形。
    pub fn aabb(center: [f32; 2], half_extents: [f32; 2]) -> Self {
        Self::Aabb {
            center,
            half_extents: [half_extents[0].abs(), half_extents[1].abs()],
        }
    }

    /// 构造圆。
    pub fn circle(center: [f32; 2], radius: f32) -> Self {
        Self::Circle {
            center,
            radius: radius.abs(),
        }
    }

    /// 构造有向矩形。
    pub fn obb(center: [f32; 2], half_extents: [f32; 2], rotation: f32) -> Self {
        Self::Obb {
            center,
            half_extents: [half_extents[0].abs(), half_extents[1].abs()],
            rotation,
        }
    }

    /// 形状中心。
    pub fn center(&self) -> [f32; 2] {
        match *self {
            Self::Aabb { center, .. } | Self::Circle { center, .. } | Self::Obb { center, .. } => {
                center
            }
        }
    }

    /// 世界空间轴对齐包围盒 `[min_x, min_y, max_x, max_y]`。
    pub fn aabb_bounds(&self) -> [f32; 4] {
        match *self {
            Self::Aabb {
                center,
                half_extents,
            } => [
                center[0] - half_extents[0],
                center[1] - half_extents[1],
                center[0] + half_extents[0],
                center[1] + half_extents[1],
            ],
            Self::Circle { center, radius } => [
                center[0] - radius,
                center[1] - radius,
                center[0] + radius,
                center[1] + radius,
            ],
            Self::Obb {
                center,
                half_extents,
                rotation,
            } => {
                let (sin, cos) = rotation.sin_cos();
                let ex = (cos * half_extents[0]).abs() + (sin * half_extents[1]).abs();
                let ey = (sin * half_extents[0]).abs() + (cos * half_extents[1]).abs();
                [
                    center[0] - ex,
                    center[1] - ey,
                    center[0] + ex,
                    center[1] + ey,
                ]
            }
        }
    }

    /// 是否包含指定世界点（含边界）。
    pub fn contains_point(&self, point: [f32; 2]) -> bool {
        match *self {
            Self::Aabb {
                center,
                half_extents,
            } => {
                (point[0] - center[0]).abs() <= half_extents[0]
                    && (point[1] - center[1]).abs() <= half_extents[1]
            }
            Self::Circle { center, radius } => {
                let dx = point[0] - center[0];
                let dy = point[1] - center[1];
                dx * dx + dy * dy <= radius * radius
            }
            Self::Obb {
                center,
                half_extents,
                rotation,
            } => {
                let local = to_obb_local(point, center, rotation);
                local[0].abs() <= half_extents[0] && local[1].abs() <= half_extents[1]
            }
        }
    }
}

/// 接触流形：法线由 `a` 指向 `b`，沿法线推动 `b` 距离 `depth` 可分离。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Manifold {
    /// 单位分离法线（从 a 指向 b）。
    pub normal: [f32; 2],
    /// 穿透深度（非负）。
    pub depth: f32,
}

/// 单个接触点：世界坐标与沿分离法线的穿透深度。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContactPoint {
    /// 世界空间接触点（取两表面之间）。
    pub point: [f32; 2],
    /// 沿分离法线的穿透深度（非负）。
    pub depth: f32,
}

/// 多点接触流形：法线由 `a` 指向 `b`，包含 1~2 个接触点。
///
/// 矩形面-面接触经参考面/入射面裁剪生成两个接触点，可提供抗倾覆力矩；
/// 圆与角-面接触退化为单点。`points` 按沿切线方向升序排列，保证确定性。
#[derive(Clone, Debug, PartialEq)]
pub struct ContactManifold {
    /// 单位分离法线（从 a 指向 b）。
    pub normal: [f32; 2],
    /// 接触点列表（1~2 个，按切线升序）。
    pub points: Vec<ContactPoint>,
}

/// 射线（起点 + 单位方向 + 最大距离）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ray {
    /// 射线起点。
    pub origin: [f32; 2],
    /// 射线方向（内部按单位向量使用）。
    pub direction: [f32; 2],
    /// 最大检测距离。
    pub max_distance: f32,
}

impl Ray {
    /// 构造射线，方向为零向量时返回 `None`。
    pub fn new(origin: [f32; 2], direction: [f32; 2], max_distance: f32) -> Option<Self> {
        let len = direction[0].hypot(direction[1]);
        if !len.is_finite() || len < 1e-8 || max_distance < 0.0 {
            return None;
        }
        Some(Self {
            origin,
            direction: [direction[0] / len, direction[1] / len],
            max_distance,
        })
    }
}

/// 射线命中信息。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayHit {
    /// 沿射线的命中距离。
    pub distance: f32,
    /// 命中处的外法线（指向射线来向）。
    pub normal: [f32; 2],
}

/// 检测两个形状是否相交，并返回接触法线与穿透深度。
pub fn intersect(a: Shape, b: Shape) -> Option<Manifold> {
    match (a, b) {
        (Shape::Aabb { .. }, Shape::Aabb { .. }) => aabb_aabb(a, b),
        (Shape::Circle { .. }, Shape::Circle { .. }) => circle_circle(a, b),
        (Shape::Aabb { .. }, Shape::Circle { .. }) => aabb_circle(a, b),
        (Shape::Circle { .. }, Shape::Aabb { .. }) => flip(aabb_circle(b, a)),
        (Shape::Obb { .. }, Shape::Circle { .. }) => obb_circle(a, b),
        (Shape::Circle { .. }, Shape::Obb { .. }) => flip(obb_circle(b, a)),
        (Shape::Obb { .. }, Shape::Obb { .. }) | (Shape::Aabb { .. }, Shape::Obb { .. }) => {
            obb_obb(a, b)
        }
        (Shape::Obb { .. }, Shape::Aabb { .. }) => flip(obb_obb(b, a)),
    }
}

/// 翻转法线方向（交换 a / b 时保持「法线由 a 指向 b」的约定）。
fn flip(manifold: Option<Manifold>) -> Option<Manifold> {
    manifold.map(|m| Manifold {
        normal: [-m.normal[0], -m.normal[1]],
        depth: m.depth,
    })
}

/// 规范化法线方向：确保法线与 `from -> to` 的中心差同向。
fn orient_normal(normal: [f32; 2], from: [f32; 2], to: [f32; 2]) -> [f32; 2] {
    let dx = to[0] - from[0];
    let dy = to[1] - from[1];
    if dx * normal[0] + dy * normal[1] < 0.0 {
        [-normal[0], -normal[1]]
    } else {
        normal
    }
}

/// AABB-AABB 相交。
fn aabb_aabb(a: Shape, b: Shape) -> Option<Manifold> {
    let ab = a.aabb_bounds();
    let bb = b.aabb_bounds();
    let ox = (ab[2].min(bb[2]) - ab[0].max(bb[0])).max(0.0);
    let oy = (ab[3].min(bb[3]) - ab[1].max(bb[1])).max(0.0);
    if ox <= 0.0 || oy <= 0.0 {
        return None;
    }
    let normal = if ox < oy {
        [
            if a.center()[0] <= b.center()[0] {
                1.0
            } else {
                -1.0
            },
            0.0,
        ]
    } else {
        [
            0.0,
            if a.center()[1] <= b.center()[1] {
                1.0
            } else {
                -1.0
            },
        ]
    };
    Some(Manifold {
        normal,
        depth: ox.min(oy),
    })
}

/// 圆-圆相交。
fn circle_circle(a: Shape, b: Shape) -> Option<Manifold> {
    let (
        Shape::Circle {
            center: ca,
            radius: ra,
        },
        Shape::Circle {
            center: cb,
            radius: rb,
        },
    ) = (a, b)
    else {
        return None;
    };
    let dx = cb[0] - ca[0];
    let dy = cb[1] - ca[1];
    let dist = dx.hypot(dy);
    let sum = ra + rb;
    if dist >= sum {
        return None;
    }
    let normal = if dist < 1e-8 {
        [0.0, -1.0]
    } else {
        [dx / dist, dy / dist]
    };
    Some(Manifold {
        normal,
        depth: sum - dist,
    })
}

/// AABB-圆相交（圆心在矩形内时亦给出最小穿透法线）。
fn aabb_circle(a: Shape, b: Shape) -> Option<Manifold> {
    let (
        Shape::Aabb {
            center: ca,
            half_extents: he,
        },
        Shape::Circle {
            center: cb,
            radius: r,
        },
    ) = (a, b)
    else {
        return None;
    };
    let min = [ca[0] - he[0], ca[1] - he[1]];
    let max = [ca[0] + he[0], ca[1] + he[1]];
    let closest = [cb[0].clamp(min[0], max[0]), cb[1].clamp(min[1], max[1])];
    let dx = cb[0] - closest[0];
    let dy = cb[1] - closest[1];
    let dist2 = dx * dx + dy * dy;
    if dist2 > r * r {
        return None;
    }
    if dist2 > 1e-12 {
        let dist = dist2.sqrt();
        return Some(Manifold {
            normal: [dx / dist, dy / dist],
            depth: r - dist,
        });
    }
    // 圆心在矩形内部：选择到最近边的方向推出。
    let left = cb[0] - min[0];
    let right = max[0] - cb[0];
    let top = cb[1] - min[1];
    let bottom = max[1] - cb[1];
    let m = left.min(right).min(top).min(bottom);
    let normal = if m == left {
        [-1.0, 0.0]
    } else if m == right {
        [1.0, 0.0]
    } else if m == top {
        [0.0, -1.0]
    } else {
        [0.0, 1.0]
    };
    Some(Manifold {
        normal,
        depth: m + r,
    })
}

/// 把世界点变换到 OBB 局部坐标（先平移再逆向旋转）。
fn to_obb_local(point: [f32; 2], center: [f32; 2], rotation: f32) -> [f32; 2] {
    let dx = point[0] - center[0];
    let dy = point[1] - center[1];
    let (sin, cos) = rotation.sin_cos();
    // 正向旋转矩阵为 [cos, sin, -sin, cos]，逆为 [cos, -sin, sin, cos]。
    [cos * dx + sin * dy, -sin * dx + cos * dy]
}

/// 把世界方向旋转到 OBB 局部方向（`to_obb_local` 的线性部分）。
fn to_obb_local_dir(dir: [f32; 2], rotation: f32) -> [f32; 2] {
    let (sin, cos) = rotation.sin_cos();
    [cos * dir[0] + sin * dir[1], -sin * dir[0] + cos * dir[1]]
}

/// 把 OBB 局部方向旋转回世界方向。
fn from_obb_local_dir(dir: [f32; 2], rotation: f32) -> [f32; 2] {
    let (sin, cos) = rotation.sin_cos();
    [cos * dir[0] - sin * dir[1], sin * dir[0] + cos * dir[1]]
}

/// OBB-圆相交：变换到 OBB 局部后按 AABB-圆精确求解。
fn obb_circle(a: Shape, b: Shape) -> Option<Manifold> {
    let (
        Shape::Obb {
            center: ca,
            half_extents,
            rotation,
        },
        Shape::Circle { center: cb, radius },
    ) = (a, b)
    else {
        return None;
    };
    let local_center = to_obb_local(cb, ca, rotation);
    let local_aabb = Shape::aabb([0.0, 0.0], half_extents);
    let local_circle = Shape::circle(local_center, radius);
    let mut m = aabb_circle(local_aabb, local_circle)?;
    m.normal = from_obb_local_dir(m.normal, rotation);
    Some(m)
}

/// 把形状转为 OBB（AABB 视为旋转角 0 的 OBB）。
fn as_obb(shape: Shape) -> Option<([f32; 2], [f32; 2], f32)> {
    match shape {
        Shape::Aabb {
            center,
            half_extents,
        } => Some((center, half_extents, 0.0)),
        Shape::Obb {
            center,
            half_extents,
            rotation,
        } => Some((center, half_extents, rotation)),
        Shape::Circle { .. } => None,
    }
}

/// OBB-OBB / OBB-AABB 分离轴定理（SAT）。
fn obb_obb(a: Shape, b: Shape) -> Option<Manifold> {
    let (ca, ha, ra) = as_obb(a)?;
    let (cb, hb, rb) = as_obb(b)?;
    let (sa, coa) = ra.sin_cos();
    let (sb, cob) = rb.sin_cos();
    let axes = [[coa, sa], [-sa, coa], [cob, sb], [-sb, cob]];
    let delta = [cb[0] - ca[0], cb[1] - ca[1]];
    let mut best: Option<Manifold> = None;
    for axis in axes {
        let ra_proj = ha[0] * (axis[0] * coa + axis[1] * sa).abs()
            + ha[1] * (-axis[0] * sa + axis[1] * coa).abs();
        let rb_proj = hb[0] * (axis[0] * cob + axis[1] * sb).abs()
            + hb[1] * (-axis[0] * sb + axis[1] * cob).abs();
        let dist = (delta[0] * axis[0] + delta[1] * axis[1]).abs();
        let overlap = ra_proj + rb_proj - dist;
        if overlap <= 0.0 {
            return None;
        }
        if best.is_none_or(|m| overlap < m.depth) {
            best = Some(Manifold {
                normal: orient_normal(axis, ca, cb),
                depth: overlap,
            });
        }
    }
    best
}

/// 方向符号：`>0` 取 1，`<0` 取 -1，`0` 取 0（用于矩形支撑点）。
fn sign(v: f32) -> f32 {
    if v > 0.0 {
        1.0
    } else if v < 0.0 {
        -1.0
    } else {
        0.0
    }
}

/// 形状沿单位方向 `dir` 的支撑点（投影最远点）。
fn support_point(shape: Shape, dir: [f32; 2]) -> [f32; 2] {
    match shape {
        Shape::Aabb {
            center,
            half_extents,
        } => [
            center[0] + sign(dir[0]) * half_extents[0],
            center[1] + sign(dir[1]) * half_extents[1],
        ],
        Shape::Circle { center, radius } => {
            [center[0] + dir[0] * radius, center[1] + dir[1] * radius]
        }
        Shape::Obb {
            center,
            half_extents,
            rotation,
        } => {
            let (sin, cos) = rotation.sin_cos();
            let lx = cos * dir[0] + sin * dir[1];
            let ly = -sin * dir[0] + cos * dir[1];
            let sx = sign(lx) * half_extents[0];
            let sy = sign(ly) * half_extents[1];
            [
                center[0] + cos * sx - sin * sy,
                center[1] + sin * sx + cos * sy,
            ]
        }
    }
}

/// 检测两形状并返回多点接触流形（矩形面接触 2 点，圆/角接触 1 点）。
///
/// 与 [`intersect`] 共享同一法线与 SAT 深度约定：法线由 `a` 指向 `b`，
/// 沿法线推动 `b` 可分离；多个接触点按沿切线方向升序排列，保证确定性。
pub fn contact_manifold(a: Shape, b: Shape) -> Option<ContactManifold> {
    if matches!(as_obb(a), Some(_)) && matches!(as_obb(b), Some(_)) {
        return obb_contact_manifold(a, b);
    }
    let m = intersect(a, b)?;
    Some(single_point_manifold(a, b, m.normal, m.depth))
}

/// 构造单点接触流形（接触点取两形状沿法线支撑点的中点）。
fn single_point_manifold(a: Shape, b: Shape, normal: [f32; 2], depth: f32) -> ContactManifold {
    let sa = support_point(a, normal);
    let sb = support_point(b, [-normal[0], -normal[1]]);
    ContactManifold {
        normal,
        points: vec![ContactPoint {
            point: [(sa[0] + sb[0]) * 0.5, (sa[1] + sb[1]) * 0.5],
            depth,
        }],
    }
}

/// 矩形（AABB/OBB）的四个世界顶点，顺序沿周向。
fn obb_vertices(shape: Shape) -> [[f32; 2]; 4] {
    let (center, he, rotation) = as_obb(shape).unwrap_or(([0.0, 0.0], [0.0, 0.0], 0.0));
    let (sin, cos) = rotation.sin_cos();
    let signs = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
    let mut out = [[0.0; 2]; 4];
    for (i, s) in signs.iter().enumerate() {
        out[i] = [
            center[0] + cos * he[0] * s[0] - sin * he[1] * s[1],
            center[1] + sin * he[0] * s[0] + cos * he[1] * s[1],
        ];
    }
    out
}

/// 把线段 `p0→p1` 沿切线 `tangent` 裁剪到区间 `[min, max]`。
fn clip_segment_to_interval(
    p0: [f32; 2],
    p1: [f32; 2],
    tangent: [f32; 2],
    min: f32,
    max: f32,
) -> Vec<[f32; 2]> {
    let s0 = p0[0] * tangent[0] + p0[1] * tangent[1];
    let s1 = p1[0] * tangent[0] + p1[1] * tangent[1];
    let ds = s1 - s0;
    let (mut u0, mut u1) = (0.0f32, 1.0f32);
    if ds.abs() < 1e-8 {
        if s0 < min || s0 > max {
            return Vec::new();
        }
    } else {
        let a = (min - s0) / ds;
        let b = (max - s0) / ds;
        u0 = u0.max(a.min(b));
        u1 = u1.min(a.max(b));
        if u0 > u1 {
            return Vec::new();
        }
    }
    let lerp = |u: f32| [p0[0] + (p1[0] - p0[0]) * u, p0[1] + (p1[1] - p0[1]) * u];
    let mut out = vec![lerp(u0)];
    if (u1 - u0).abs() > 1e-6 {
        out.push(lerp(u1));
    }
    out
}

/// 两矩形多点接触：SAT 求最小穿透轴，再沿参考面裁剪入射面边。
fn obb_contact_manifold(a: Shape, b: Shape) -> Option<ContactManifold> {
    let (ca, ha, ra) = as_obb(a)?;
    let (cb, hb, rb) = as_obb(b)?;
    let (sa, coa) = ra.sin_cos();
    let (sb, cob) = rb.sin_cos();
    let axes = [[coa, sa], [-sa, coa], [cob, sb], [-sb, cob]];
    let delta = [cb[0] - ca[0], cb[1] - ca[1]];
    let mut best: Option<(usize, f32)> = None;
    for (i, axis) in axes.iter().enumerate() {
        let ra_proj = ha[0] * (axis[0] * coa + axis[1] * sa).abs()
            + ha[1] * (-axis[0] * sa + axis[1] * coa).abs();
        let rb_proj = hb[0] * (axis[0] * cob + axis[1] * sb).abs()
            + hb[1] * (-axis[0] * sb + axis[1] * cob).abs();
        let dist = (delta[0] * axis[0] + delta[1] * axis[1]).abs();
        let overlap = ra_proj + rb_proj - dist;
        if overlap <= 0.0 {
            return None;
        }
        if best.is_none_or(|(_, d)| overlap < d) {
            best = Some((i, overlap));
        }
    }
    let (axis_idx, sat_depth) = best?;
    let normal = orient_normal(axes[axis_idx], ca, cb);
    // 最小穿透轴所属形状作为参考体，其外法线指向入射体。
    let (ref_shape, inc_shape, ref_n) = if axis_idx < 2 {
        (a, b, normal)
    } else {
        (b, a, [-normal[0], -normal[1]])
    };
    let tangent = [-ref_n[1], ref_n[0]];
    let proj_n = |p: [f32; 2]| p[0] * ref_n[0] + p[1] * ref_n[1];
    let proj_t = |p: [f32; 2]| p[0] * tangent[0] + p[1] * tangent[1];
    let mut ref_sorted = obb_vertices(ref_shape);
    ref_sorted.sort_by(|p, q| proj_n(*p).total_cmp(&proj_n(*q)));
    let mut inc_sorted = obb_vertices(inc_shape);
    inc_sorted.sort_by(|p, q| proj_n(*p).total_cmp(&proj_n(*q)));
    // 参考面为沿 ref_n 投影最大的两个顶点构成的边；入射面取投影最小的两个顶点。
    let r0 = ref_sorted[2];
    let r1 = ref_sorted[3];
    let i0 = inc_sorted[0];
    let i1 = inc_sorted[1];
    let clipped = clip_segment_to_interval(i0, i1, tangent, proj_t(r0), proj_t(r1));
    if clipped.is_empty() {
        return Some(single_point_manifold(a, b, normal, sat_depth));
    }
    let face_proj = proj_n(r0);
    // 容差 1px 内视为接触：微小倾斜的另一角也能及时获得第二接触点，提供抗倾覆力矩。
    let mut points: Vec<ContactPoint> = clipped
        .iter()
        .copied()
        .filter_map(|p| {
            let raw_depth = face_proj - proj_n(p);
            (raw_depth >= -1.0).then(|| {
                let depth = raw_depth.max(0.0);
                ContactPoint {
                    point: [p[0] + ref_n[0] * depth * 0.5, p[1] + ref_n[1] * depth * 0.5],
                    depth,
                }
            })
        })
        .collect();
    if points.is_empty() {
        // 入射边仅在切向投影重叠但法向仍远离：回退到最深点的单点流形。
        let p = clipped_deepest_point(&clipped, proj_n);
        let depth = sat_depth.max(0.0);
        return Some(ContactManifold {
            normal,
            points: vec![ContactPoint {
                point: [p[0] + ref_n[0] * depth * 0.5, p[1] + ref_n[1] * depth * 0.5],
                depth,
            }],
        });
    }
    points.sort_by(|p, q| proj_t(p.point).total_cmp(&proj_t(q.point)));
    points.dedup_by(|p, q| {
        (p.point[0] - q.point[0]).abs() < 1e-4 && (p.point[1] - q.point[1]).abs() < 1e-4
    });
    Some(ContactManifold { normal, points })
}

/// 在裁剪后的候选点中取沿参考法线投影最小的点（保留供极端倾斜退化使用）。
fn clipped_deepest_point<F: Fn([f32; 2]) -> f32>(points: &[[f32; 2]], proj_n: F) -> [f32; 2] {
    let mut best = points[0];
    let mut best_proj = proj_n(best);
    for &p in &points[1..] {
        let v = proj_n(p);
        if v < best_proj {
            best = p;
            best_proj = v;
        }
    }
    best
}

/// 射线与形状相交检测。
pub fn raycast(shape: Shape, ray: Ray) -> Option<RayHit> {
    match shape {
        Shape::Aabb {
            center,
            half_extents,
        } => {
            let min = [center[0] - half_extents[0], center[1] - half_extents[1]];
            let max = [center[0] + half_extents[0], center[1] + half_extents[1]];
            slab_ray(min, max, ray, [1.0, 0.0])
        }
        Shape::Circle { center, radius } => {
            let oc = [ray.origin[0] - center[0], ray.origin[1] - center[1]];
            let b = oc[0] * ray.direction[0] + oc[1] * ray.direction[1];
            let c = oc[0] * oc[0] + oc[1] * oc[1] - radius * radius;
            let disc = b * b - c;
            if disc < 0.0 {
                return None;
            }
            let sqrt = disc.sqrt();
            let t = (-b - sqrt).max(0.0);
            if t > ray.max_distance {
                return None;
            }
            let p = [
                ray.origin[0] + ray.direction[0] * t,
                ray.origin[1] + ray.direction[1] * t,
            ];
            let mut normal = [(p[0] - center[0]) / radius, (p[1] - center[1]) / radius];
            if normal[0] * ray.direction[0] + normal[1] * ray.direction[1] > 0.0 {
                normal = [-normal[0], -normal[1]];
            }
            Some(RayHit {
                distance: t,
                normal,
            })
        }
        Shape::Obb {
            center,
            half_extents,
            rotation,
        } => {
            let local_origin = to_obb_local(ray.origin, center, rotation);
            let local_dir = to_obb_local_dir(ray.direction, rotation);
            let local_ray = Ray {
                origin: local_origin,
                direction: local_dir,
                max_distance: ray.max_distance,
            };
            let mut hit = slab_ray(
                [-half_extents[0], -half_extents[1]],
                half_extents,
                local_ray,
                [1.0, 0.0],
            )?;
            hit.normal = from_obb_local_dir(hit.normal, rotation);
            Some(hit)
        }
    }
}

/// AABB slab 射线求交；`fallback_axis` 用于平行于某轴时的法线选择。
fn slab_ray(min: [f32; 2], max: [f32; 2], ray: Ray, fallback_axis: [f32; 2]) -> Option<RayHit> {
    let mut t_min = 0.0f32;
    let mut t_max = ray.max_distance;
    let mut normal = fallback_axis;
    for axis in 0..2 {
        let d = ray.direction[axis];
        if d.abs() < 1e-8 {
            if ray.origin[axis] < min[axis] || ray.origin[axis] > max[axis] {
                return None;
            }
            continue;
        }
        let inv = 1.0 / d;
        let mut t1 = (min[axis] - ray.origin[axis]) * inv;
        let mut t2 = (max[axis] - ray.origin[axis]) * inv;
        let mut sign = -1.0;
        if t1 > t2 {
            std::mem::swap(&mut t1, &mut t2);
            sign = 1.0;
        }
        if t1 > t_min {
            t_min = t1;
            normal = if axis == 0 { [sign, 0.0] } else { [0.0, sign] };
        }
        t_max = t_max.min(t2);
        if t_min > t_max {
            return None;
        }
    }
    if t_min > ray.max_distance {
        return None;
    }
    Some(RayHit {
        distance: t_min,
        normal,
    })
}

/// 碰撞体稳定标识符。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ColliderId(pub u32);

/// 碰撞体：形状 + 分层掩码 + 触发器标记。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Collider {
    /// 几何形状（世界空间）。
    pub shape: Shape,
    /// 自身所属层（位掩码）。
    pub layer: u32,
    /// 可与之碰撞的层（位掩码）。
    pub mask: u32,
    /// 触发器只报告接触，不参与物理响应。
    pub sensor: bool,
    /// 单向平台标记：仅 [`super::physics::PlatformPhysics`] 消费，只从上方阻挡下落角色，
    /// 角色可从下方跳穿或从侧面穿过；仅对 AABB 碰撞体生效，其它形状忽略该标记。
    pub one_way: bool,
    /// 斜坡标记：仅 [`super::physics::PlatformPhysics`] 消费，把 AABB 顶面解释为线性斜坡，
    /// 角色可从上方站立并沿坡面行走；`None` 表示普通碰撞体。
    pub slope: Option<super::physics::SlopeDirection>,
    /// 梯子标记：仅 [`super::physics::PlatformPhysics`] 消费，作为可攀爬区域，
    /// 不参与实心碰撞分离（无论是否同时标记 `sensor`）。
    pub ladder: bool,
}

impl Collider {
    /// 创建碰撞体。
    pub fn new(shape: Shape, layer: u32, mask: u32) -> Self {
        Self {
            shape,
            layer,
            mask,
            sensor: false,
            one_way: false,
            slope: None,
            ladder: false,
        }
    }

    /// 标记为触发器。
    pub fn sensor(mut self, sensor: bool) -> Self {
        self.sensor = sensor;
        self
    }

    /// 标记为单向平台（只从上方阻挡下落角色）。
    pub fn one_way(mut self, one_way: bool) -> Self {
        self.one_way = one_way;
        self
    }

    /// 标记为斜坡（AABB 顶面为线性坡面，方向由 `direction` 指定）。
    pub fn slope(mut self, direction: super::physics::SlopeDirection) -> Self {
        self.slope = Some(direction);
        self
    }

    /// 标记为梯子（可攀爬区域，不参与实心碰撞分离）。
    pub fn ladder(mut self, ladder: bool) -> Self {
        self.ladder = ladder;
        self
    }

    /// 是否与另一个碰撞体的分层掩码双向匹配。
    pub fn can_collide(&self, other: &Self) -> bool {
        self.layer & other.mask != 0 && other.layer & self.mask != 0
    }
}

/// 均匀空间网格宽相：按形状 AABB 索引到格子，快速筛出可能相交的碰撞体对。
///
/// 泛型 `Id` 默认 [`ColliderId`]，动力学世界可用 [`super::dynamics::RigidBodyId`] 实例化同一宽相。
#[derive(Clone, Debug)]
pub struct SpatialGrid<Id = ColliderId> {
    cell_size: f32,
    cells: BTreeMap<(i32, i32), BTreeSet<Id>>,
    item_cells: BTreeMap<Id, Vec<(i32, i32)>>,
}

impl<Id: Copy + Ord> SpatialGrid<Id> {
    /// 创建网格；`cell_size` 钳制到至少 1.0。
    pub fn new(cell_size: f32) -> Self {
        Self {
            cell_size: if cell_size.is_finite() {
                cell_size.max(1.0)
            } else {
                64.0
            },
            cells: BTreeMap::new(),
            item_cells: BTreeMap::new(),
        }
    }

    /// 插入或更新碰撞体的格子索引。
    pub fn insert(&mut self, id: Id, bounds: [f32; 4]) {
        self.remove(id);
        let cs = self.cell_size;
        let x0 = (bounds[0] / cs).floor() as i32;
        let y0 = (bounds[1] / cs).floor() as i32;
        let x1 = (bounds[2] / cs).floor() as i32;
        let y1 = (bounds[3] / cs).floor() as i32;
        let mut keys = Vec::new();
        for y in y0..=y1 {
            for x in x0..=x1 {
                let key = (x, y);
                self.cells.entry(key).or_default().insert(id);
                keys.push(key);
            }
        }
        self.item_cells.insert(id, keys);
    }

    /// 移除碰撞体索引。
    pub fn remove(&mut self, id: Id) {
        if let Some(keys) = self.item_cells.remove(&id) {
            for key in keys {
                if let Some(bucket) = self.cells.get_mut(&key) {
                    bucket.remove(&id);
                    if bucket.is_empty() {
                        self.cells.remove(&key);
                    }
                }
            }
        }
    }

    /// 查询与给定 AABB 共享格子的候选碰撞体（已去重）。
    pub fn candidates(&self, bounds: [f32; 4]) -> Vec<Id> {
        let cs = self.cell_size;
        let x0 = (bounds[0] / cs).floor() as i32;
        let y0 = (bounds[1] / cs).floor() as i32;
        let x1 = (bounds[2] / cs).floor() as i32;
        let y1 = (bounds[3] / cs).floor() as i32;
        let mut out = BTreeSet::new();
        for y in y0..=y1 {
            for x in x0..=x1 {
                if let Some(bucket) = self.cells.get(&(x, y)) {
                    out.extend(bucket.iter().copied());
                }
            }
        }
        out.into_iter().collect()
    }

    /// 枚举网格中所有可能相交的碰撞体对（去重，按 ID 升序）。
    pub fn pairs(&self) -> Vec<(Id, Id)> {
        let mut pairs = BTreeSet::new();
        for bucket in self.cells.values() {
            for &a in bucket {
                for &b in bucket {
                    if a < b {
                        pairs.insert((a, b));
                    }
                }
            }
        }
        pairs.into_iter().collect()
    }

    /// 当前索引的碰撞体数。
    pub fn len(&self) -> usize {
        self.item_cells.len()
    }

    /// 索引是否为空。
    pub fn is_empty(&self) -> bool {
        self.item_cells.is_empty()
    }
}

/// 碰撞世界：管理碰撞体与空间网格，提供分层宽相 + 窄相查询。
#[derive(Clone, Debug)]
pub struct CollisionWorld {
    colliders: Vec<Option<Collider>>,
    grid: SpatialGrid,
    next_id: u32,
}

impl CollisionWorld {
    /// 创建碰撞世界，指定宽相格子尺寸。
    pub fn new(cell_size: f32) -> Self {
        Self {
            colliders: Vec::new(),
            grid: SpatialGrid::new(cell_size),
            next_id: 0,
        }
    }

    /// 插入碰撞体并返回稳定 ID。
    pub fn insert(&mut self, collider: Collider) -> ColliderId {
        let id = ColliderId(self.next_id);
        self.next_id = self.next_id.wrapping_add(1);
        if self.colliders.len() <= id.0 as usize {
            self.colliders.resize(id.0 as usize + 1, None);
        }
        self.colliders[id.0 as usize] = Some(collider);
        self.grid.insert(id, collider.shape.aabb_bounds());
        id
    }

    /// 更新碰撞体形状或掩码，并同步宽相索引。
    pub fn update(&mut self, id: ColliderId, collider: Collider) -> bool {
        let Some(slot) = self.colliders.get_mut(id.0 as usize) else {
            return false;
        };
        if slot.is_none() {
            return false;
        }
        *slot = Some(collider);
        self.grid.insert(id, collider.shape.aabb_bounds());
        true
    }

    /// 移除碰撞体。
    pub fn remove(&mut self, id: ColliderId) -> Option<Collider> {
        let removed = self.colliders.get_mut(id.0 as usize)?.take()?;
        self.grid.remove(id);
        Some(removed)
    }

    /// 查询碰撞体 ID。
    pub fn get(&self, id: ColliderId) -> Option<&Collider> {
        self.colliders.get(id.0 as usize).and_then(Option::as_ref)
    }

    /// 按包围盒粗筛可能相交的碰撞体 ID（宽相候选，按 ID 升序，不做窄相与掩码判断）。
    pub fn query_bounds(&self, bounds: [f32; 4]) -> Vec<ColliderId> {
        self.grid.candidates(bounds)
    }

    /// 存活碰撞体数。
    pub fn len(&self) -> usize {
        self.colliders.iter().filter(|c| c.is_some()).count()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 查询所有分层掩码匹配且实际相交的碰撞体对。
    pub fn contacts(&self) -> Vec<(ColliderId, ColliderId, Manifold)> {
        let mut out = Vec::new();
        for (a, b) in self.grid.pairs() {
            let (Some(ca), Some(cb)) = (self.get(a), self.get(b)) else {
                continue;
            };
            if !ca.can_collide(cb) {
                continue;
            }
            if let Some(manifold) = intersect(ca.shape, cb.shape) {
                out.push((a, b, manifold));
            }
        }
        out
    }

    /// 查询所有分层掩码匹配且实际相交的多点接触流形（矩形面接触含 2 个接触点）。
    pub fn contact_manifolds(&self) -> Vec<(ColliderId, ColliderId, ContactManifold)> {
        let mut out = Vec::new();
        for (a, b) in self.grid.pairs() {
            let (Some(ca), Some(cb)) = (self.get(a), self.get(b)) else {
                continue;
            };
            if !ca.can_collide(cb) {
                continue;
            }
            if let Some(manifold) = contact_manifold(ca.shape, cb.shape) {
                out.push((a, b, manifold));
            }
        }
        out
    }

    /// 查询所有命中射线的碰撞体（按距离升序）。
    pub fn raycast_all(&self, ray: Ray, layer_mask: u32) -> Vec<(ColliderId, RayHit)> {
        let mut hits = Vec::new();
        for (slot, collider) in self.colliders.iter().enumerate() {
            let Some(c) = collider else { continue };
            if c.layer & layer_mask == 0 {
                continue;
            }
            if let Some(hit) = raycast(c.shape, ray) {
                hits.push((ColliderId(slot as u32), hit));
            }
        }
        hits.sort_by(|a, b| a.1.distance.total_cmp(&b.1.distance));
        hits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn aabb_circle_and_obb_intersections() {
        let box_a = Shape::aabb([0.0, 0.0], [10.0, 5.0]);
        let box_b = Shape::aabb([15.0, 0.0], [10.0, 5.0]);
        let m = intersect(box_a, box_b).unwrap();
        assert_eq!(m.normal, [1.0, 0.0]);
        assert!(approx(m.depth, 5.0));
        assert!(intersect(box_a, Shape::aabb([25.0, 0.0], [2.0, 2.0])).is_none());

        let c = Shape::circle([12.0, 0.0], 4.0);
        let m = intersect(box_a, c).unwrap();
        assert_eq!(m.normal, [1.0, 0.0]);
        assert!(approx(m.depth, 2.0));
        let flipped = intersect(c, box_a).unwrap();
        assert_eq!(flipped.normal, [-1.0, 0.0]);

        let rot = Shape::obb([0.0, 0.0], [10.0, 2.0], std::f32::consts::FRAC_PI_2);
        assert!(intersect(box_a, rot).is_some());
        assert!(intersect(Shape::aabb([30.0, 0.0], [2.0, 2.0]), rot).is_none());
    }

    #[test]
    fn obb_sat_separates_rotated_boxes() {
        let a = Shape::obb([0.0, 0.0], [10.0, 4.0], 0.4);
        let b = Shape::obb([22.0, 18.0], [10.0, 4.0], -0.3);
        assert!(intersect(a, b).is_none());
        let c = Shape::obb([4.0, 3.0], [10.0, 4.0], -0.3);
        let m = intersect(a, c).unwrap();
        assert!(m.depth > 0.0);
        assert!(approx(m.normal[0].hypot(m.normal[1]), 1.0));
    }

    #[test]
    fn raycasts_all_shapes() {
        let ray = Ray::new([-20.0, 0.0], [1.0, 0.0], 100.0).unwrap();
        let hit = raycast(Shape::aabb([0.0, 0.0], [5.0, 5.0]), ray).unwrap();
        assert!(approx(hit.distance, 15.0));
        assert_eq!(hit.normal, [-1.0, 0.0]);

        let hit = raycast(Shape::circle([0.0, 0.0], 5.0), ray).unwrap();
        assert!(approx(hit.distance, 15.0));
        assert_eq!(hit.normal, [-1.0, 0.0]);

        let hit = raycast(
            Shape::obb([0.0, 0.0], [5.0, 2.0], std::f32::consts::FRAC_PI_2),
            ray,
        )
        .unwrap();
        assert!(approx(hit.distance, 18.0));
        assert!(
            raycast(
                Shape::circle([0.0, 0.0], 5.0),
                Ray::new([0.0, 0.0], [1.0, 0.0], 100.0).unwrap()
            )
            .is_some()
        );
    }

    #[test]
    fn spatial_grid_and_world_filter_by_layer() {
        let mut world = CollisionWorld::new(32.0);
        let a = world.insert(Collider::new(
            Shape::aabb([0.0, 0.0], [4.0, 4.0]),
            0b001,
            0b010,
        ));
        let b = world.insert(Collider::new(
            Shape::aabb([5.0, 0.0], [4.0, 4.0]),
            0b010,
            0b001,
        ));
        let c = world.insert(Collider::new(
            Shape::aabb([200.0, 200.0], [4.0, 4.0]),
            0b001,
            0b111,
        ));
        let contacts = world.contacts();
        assert_eq!(contacts.len(), 1);
        assert_eq!((contacts[0].0, contacts[0].1), (a, b));
        assert!(
            world
                .grid
                .candidates([196.0, 196.0, 204.0, 204.0])
                .contains(&c)
        );
        assert!(world.update(
            a,
            Collider::new(Shape::aabb([300.0, 300.0], [4.0, 4.0]), 0b001, 0b010)
        ));
        assert!(world.contacts().is_empty());
        assert!(world.remove(b).is_some());
        assert_eq!(world.len(), 2);
    }

    #[test]
    fn raycast_all_sorted_by_distance() {
        let mut world = CollisionWorld::new(32.0);
        world.insert(Collider::new(
            Shape::aabb([20.0, 0.0], [3.0, 3.0]),
            0b001,
            0b001,
        ));
        world.insert(Collider::new(
            Shape::aabb([5.0, 0.0], [3.0, 3.0]),
            0b001,
            0b001,
        ));
        let hits = world.raycast_all(Ray::new([-10.0, 0.0], [1.0, 0.0], 100.0).unwrap(), 0b001);
        assert_eq!(hits.len(), 2);
        assert!(hits[0].1.distance < hits[1].1.distance);
    }

    #[test]
    fn contact_manifold_generates_two_points_for_face_contact() {
        let ground = Shape::aabb([0.0, 100.0], [200.0, 10.0]);
        let box_shape = Shape::aabb([3.0, 80.5], [20.0, 10.0]);
        let m = contact_manifold(ground, box_shape).unwrap();
        assert_eq!(m.normal, [0.0, -1.0]);
        assert_eq!(m.points.len(), 2, "面接触应生成两个接触点");
        assert!(approx(m.points[0].depth, 0.5));
        assert!(approx(m.points[1].depth, 0.5));
        assert!(
            m.points[0].point[0] < m.points[1].point[0],
            "接触点应按切线升序"
        );
        assert!(approx(m.points[0].point[0], -17.0));
        assert!(approx(m.points[1].point[0], 23.0));

        // 交换顺序时法线翻转、切线反向，接触点位置与深度集合保持一致。
        let flipped = contact_manifold(box_shape, ground).unwrap();
        assert_eq!(flipped.normal, [0.0, 1.0]);
        assert_eq!(flipped.points.len(), 2);
        assert_eq!(flipped.points[0], m.points[1]);
        assert_eq!(flipped.points[1], m.points[0]);
    }

    #[test]
    fn contact_manifold_handles_rotated_obb_and_corner_contact() {
        let ground = Shape::aabb([0.0, 100.0], [200.0, 10.0]);
        let tilted = Shape::obb([0.0, 78.5], [20.0, 10.0], 0.14);
        let m = contact_manifold(ground, tilted).unwrap();
        assert_eq!(m.normal, [0.0, -1.0]);
        assert!(m.points.len() <= 2);
        assert!(m.points.iter().all(|p| p.depth >= 0.0));

        // 平行旋转矩形之间的完整面接触仍为双点。
        let a = Shape::obb([0.0, 0.0], [20.0, 6.0], 0.3);
        let b = Shape::obb([1.0, 11.0], [30.0, 6.0], 0.3);
        let m = contact_manifold(a, b).unwrap();
        assert_eq!(m.points.len(), 2, "平行 OBB 面接触应生成双点流形");
    }

    #[test]
    fn contact_manifold_falls_back_to_single_point_for_circles() {
        let a = Shape::circle([0.0, 0.0], 10.0);
        let b = Shape::aabb([15.0, 0.0], [10.0, 10.0]);
        let m = contact_manifold(a, b).unwrap();
        assert_eq!(m.normal, [1.0, 0.0]);
        assert_eq!(m.points.len(), 1);
        assert!(approx(m.points[0].depth, 5.0));
        assert!(approx(m.points[0].point[0], 7.5));
    }
}
