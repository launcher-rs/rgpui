//! 2D 刚体动力学：确定性顺序冲量解算（法向弹性 + 库仑摩擦 + 角冲量 + 位置修正）。
//!
//! 与 [`super::collision`]（只做窄相检测）和 [`super::physics`]（运动学角色）互补：
//! 本模块在碰撞流形之上解算带质量与转动惯量的刚体响应，面向弹球、方块堆叠、可推动
//! 道具等需要动量交换的小游戏场景。零新依赖、无系统时钟，任意相同输入序列逐 bit 可复现。
//!
//! 约定与 [`super::collision`] 一致：y 轴向下、角度为顺时针弧度；接触法线由刚体 `a`
//! 指向 `b`，沿法线推动 `b` 可分离。矩形面接触经 [`super::collision::contact_manifold`]
//! 生成双点接触流形，两个接触点各自解算法向/切向冲量并提供抗倾覆力矩；圆与角接触为单点。

use super::collision::{Shape, SpatialGrid, contact_manifold};

/// 刚体稳定标识符。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RigidBodyId(pub u32);

/// 一个 2D 刚体：位置/速度/角度/角速度 + 质量属性与材质参数。
///
/// `shape` 只描述局部几何（其 `center` 被忽略，实际中心取 [`Self::position`]）；
/// 当 `angle` 非零时，AABB 会以旋转后的 [`Shape::Obb`] 参与碰撞。
#[derive(Clone, Debug, PartialEq)]
pub struct RigidBody {
    /// 局部形状（中心由 `position` 决定）。
    pub shape: Shape,
    /// 世界空间中心位置。
    pub position: [f32; 2],
    /// 顺时针旋转弧度。
    pub angle: f32,
    /// 线速度（像素/秒）。
    pub velocity: [f32; 2],
    /// 角速度（弧度/秒，顺时针为正）。
    pub angular_velocity: f32,
    /// 质量；`<= 0` 或非有限值视为静态体（逆质量与逆惯量为 0）。
    pub mass: f32,
    /// 绕质心的转动惯量；自动由 [`Self::new`] 推导，可手动覆盖。
    pub inertia: f32,
    /// 恢复系数 `0..=1`（1 为完全弹性）。
    pub restitution: f32,
    /// 库仑摩擦系数（>= 0）。
    pub friction: f32,
    /// 线性阻尼系数（>= 0，按 `1/(1+d*dt)` 衰减）。
    pub linear_damping: f32,
    /// 角阻尼系数（>= 0）。
    pub angular_damping: f32,
    /// 重力缩放（0 为不受重力）。
    pub gravity_scale: f32,
    /// 碰撞层位标志。
    pub layer: u32,
    /// 可碰撞的层掩码。
    pub mask: u32,
    /// 传感器只报告接触、不参与冲量解算。
    pub sensor: bool,
}

impl RigidBody {
    /// 以指定局部形状与质量构造刚体，自动推导转动惯量、默认层为 `1`、掩码为 `u32::MAX`。
    pub fn new(shape: Shape, mass: f32) -> Self {
        let inertia = moment_of_inertia(shape, mass);
        Self {
            shape,
            position: [0.0, 0.0],
            angle: 0.0,
            velocity: [0.0, 0.0],
            angular_velocity: 0.0,
            mass,
            inertia,
            restitution: 0.0,
            friction: 0.5,
            linear_damping: 0.0,
            angular_damping: 0.0,
            gravity_scale: 1.0,
            layer: 1,
            mask: u32::MAX,
            sensor: false,
        }
    }

    /// 设置初始位置。
    pub fn with_position(mut self, position: [f32; 2]) -> Self {
        self.position = position;
        self
    }

    /// 设置初始角度（顺时针弧度）。
    pub fn with_angle(mut self, angle: f32) -> Self {
        self.angle = angle;
        self
    }

    /// 设置初始线速度。
    pub fn with_velocity(mut self, velocity: [f32; 2]) -> Self {
        self.velocity = velocity;
        self
    }

    /// 设置初始角速度。
    pub fn with_angular_velocity(mut self, angular_velocity: f32) -> Self {
        self.angular_velocity = angular_velocity;
        self
    }

    /// 设置恢复系数。
    pub fn with_restitution(mut self, restitution: f32) -> Self {
        self.restitution = restitution.clamp(0.0, 1.0);
        self
    }

    /// 设置摩擦系数。
    pub fn with_friction(mut self, friction: f32) -> Self {
        self.friction = friction.max(0.0);
        self
    }

    /// 设置线性与角阻尼。
    pub fn with_damping(mut self, linear: f32, angular: f32) -> Self {
        self.linear_damping = linear.max(0.0);
        self.angular_damping = angular.max(0.0);
        self
    }

    /// 设置重力缩放。
    pub fn with_gravity_scale(mut self, scale: f32) -> Self {
        self.gravity_scale = scale;
        self
    }

    /// 设置碰撞层与掩码。
    pub fn with_layers(mut self, layer: u32, mask: u32) -> Self {
        self.layer = layer;
        self.mask = mask;
        self
    }

    /// 标记为传感器（只报告接触、不参与冲量解算）。
    pub fn with_sensor(mut self, sensor: bool) -> Self {
        self.sensor = sensor;
        self
    }

    /// 是否为静态体（逆质量为 0）。
    pub fn is_static(&self) -> bool {
        self.inv_mass() == 0.0
    }

    /// 逆质量（静态体为 0）。
    pub fn inv_mass(&self) -> f32 {
        if self.mass.is_finite() && self.mass > 0.0 {
            1.0 / self.mass
        } else {
            0.0
        }
    }

    /// 逆转动惯量（静态体或零惯量为 0）。
    pub fn inv_inertia(&self) -> f32 {
        if self.is_static() {
            return 0.0;
        }
        if self.inertia.is_finite() && self.inertia > 0.0 {
            1.0 / self.inertia
        } else {
            0.0
        }
    }

    /// 当前世界空间形状（按 `position` 与 `angle` 变换局部形状）。
    pub fn world_shape(&self) -> Shape {
        match self.shape {
            Shape::Aabb { half_extents, .. } => {
                if self.angle.abs() < 1e-6 {
                    Shape::aabb(self.position, half_extents)
                } else {
                    Shape::obb(self.position, half_extents, self.angle)
                }
            }
            Shape::Circle { radius, .. } => Shape::circle(self.position, radius),
            Shape::Obb {
                half_extents,
                rotation,
                ..
            } => Shape::obb(self.position, half_extents, self.angle + rotation),
        }
    }

    /// 两刚体是否允许碰撞（层掩码双向匹配，且非双方均为传感器）。
    pub fn can_collide(&self, other: &Self) -> bool {
        self.layer & other.mask != 0
            && other.layer & self.mask != 0
            && !(self.sensor && other.sensor)
    }
}

/// 由形状与质量推导绕质心的转动惯量（静态体为 0）。
///
/// 圆盘 `I = 0.5·m·r²`，矩形 `I = m·(w²+h²)/12`；旋转不改变矩形惯量。
fn moment_of_inertia(shape: Shape, mass: f32) -> f32 {
    if !mass.is_finite() || mass <= 0.0 {
        return 0.0;
    }
    match shape {
        Shape::Circle { radius, .. } => 0.5 * mass * radius * radius,
        Shape::Aabb { half_extents, .. } | Shape::Obb { half_extents, .. } => {
            let w = 2.0 * half_extents[0];
            let h = 2.0 * half_extents[1];
            mass * (w * w + h * h) / 12.0
        }
    }
}

/// 2D 标量叉乘 `a × b = a.x·b.y - a.y·b.x`。
fn cross(a: [f32; 2], b: [f32; 2]) -> f32 {
    a[0] * b[1] - a[1] * b[0]
}

/// 单个接触点的预计算几何，供迭代解算复用。
struct Contact {
    a: RigidBodyId,
    b: RigidBodyId,
    normal: [f32; 2],
    depth: f32,
    point: [f32; 2],
    /// 位置修正权重（同一流形内均分，避免双点重复修正过冲）。
    correction_scale: f32,
}

/// 一个固定步的动力学结果，供上层触发音效/粒子。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DynamicsOutcome {
    /// 本步参与冲量解算的接触点数（不含传感器；矩形面接触可产生 2 个点）。
    pub contacts: usize,
    /// 本步参与冲量解算的形状接触对数（不含传感器）。
    pub manifolds: usize,
    /// 本步触碰世界边界的次数。
    pub boundary_hits: usize,
}

/// 刚体动力学世界：管理刚体、宽相网格与确定性冲量解算。
#[derive(Clone, Debug)]
pub struct DynamicsWorld {
    bodies: Vec<Option<RigidBody>>,
    grid: SpatialGrid<RigidBodyId>,
    cell_size: f32,
    next_id: u32,
    /// 重力加速度（像素/秒²，y 向下）。
    pub gravity: [f32; 2],
    /// 顺序冲量迭代次数（默认 8）。
    pub iterations: usize,
    /// 允许穿透的松弛量（像素，默认 0.5）。
    pub slop: f32,
    /// 位置修正比例（默认 0.4）。
    pub correction_percent: f32,
    /// 低于该法向相对速度时置恢复系数为 0，抑制静止抖动（默认 50）。
    pub restitution_threshold: f32,
    /// 世界边界 `[min_x, min_y, max_x, max_y]`，动态体越界时钳制并反弹。
    pub bounds: Option<[f32; 4]>,
}

impl Default for DynamicsWorld {
    fn default() -> Self {
        Self::new()
    }
}

impl DynamicsWorld {
    /// 创建世界，默认格子 64px、重力 `[0, 980]`、迭代 8 次。
    pub fn new() -> Self {
        Self::with_cell_size(64.0)
    }

    /// 指定宽相格子尺寸创建世界。
    pub fn with_cell_size(cell_size: f32) -> Self {
        let cell_size = if cell_size.is_finite() {
            cell_size.max(1.0)
        } else {
            64.0
        };
        Self {
            bodies: Vec::new(),
            grid: SpatialGrid::new(cell_size),
            cell_size,
            next_id: 0,
            gravity: [0.0, 980.0],
            iterations: 8,
            slop: 0.5,
            correction_percent: 0.4,
            restitution_threshold: 50.0,
            bounds: None,
        }
    }

    /// 插入刚体并返回稳定 ID。
    pub fn insert(&mut self, body: RigidBody) -> RigidBodyId {
        let id = RigidBodyId(self.next_id);
        self.next_id = self.next_id.wrapping_add(1);
        if self.bodies.len() <= id.0 as usize {
            self.bodies.resize(id.0 as usize + 1, None);
        }
        self.bodies[id.0 as usize] = Some(body);
        id
    }

    /// 更新刚体状态并同步宽相索引；ID 不存在时返回 `false`。
    pub fn update(&mut self, id: RigidBodyId, body: RigidBody) -> bool {
        let Some(slot) = self.bodies.get_mut(id.0 as usize) else {
            return false;
        };
        if slot.is_none() {
            return false;
        }
        *slot = Some(body);
        true
    }

    /// 移除刚体。
    pub fn remove(&mut self, id: RigidBodyId) -> Option<RigidBody> {
        let removed = self.bodies.get_mut(id.0 as usize)?.take()?;
        self.grid.remove(id); // 格子在 step 时重建，这里仅清理残留
        Some(removed)
    }

    /// 查询刚体。
    pub fn get(&self, id: RigidBodyId) -> Option<&RigidBody> {
        self.bodies.get(id.0 as usize).and_then(Option::as_ref)
    }

    /// 可变查询刚体。
    pub fn get_mut(&mut self, id: RigidBodyId) -> Option<&mut RigidBody> {
        self.bodies.get_mut(id.0 as usize).and_then(Option::as_mut)
    }

    /// 存活刚体数。
    pub fn len(&self) -> usize {
        self.bodies.iter().filter(|b| b.is_some()).count()
    }

    /// 世界是否为空。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 重建宽相网格并收集所有参与冲量解算的接触点（按 ID 升序、切线升序，确定性）。
    fn collect_contacts(&mut self, manifolds: &mut usize) -> Vec<Contact> {
        self.grid = SpatialGrid::new(self.cell_size);
        for (i, slot) in self.bodies.iter().enumerate() {
            if let Some(body) = slot {
                self.grid
                    .insert(RigidBodyId(i as u32), body.world_shape().aabb_bounds());
            }
        }
        let mut contacts = Vec::new();
        for (a, b) in self.grid.pairs() {
            let (Some(ba), Some(bb)) = (self.get(a), self.get(b)) else {
                continue;
            };
            if ba.sensor || bb.sensor || !ba.can_collide(bb) {
                continue;
            }
            let sa = ba.world_shape();
            let sb = bb.world_shape();
            if let Some(manifold) = contact_manifold(sa, sb) {
                *manifolds += 1;
                let correction_scale = 1.0 / manifold.points.len().max(1) as f32;
                contacts.extend(manifold.points.into_iter().map(|point| Contact {
                    a,
                    b,
                    normal: manifold.normal,
                    depth: point.depth,
                    point: point.point,
                    correction_scale,
                }));
            }
        }
        contacts
    }

    /// 推进一个固定步：积分 → 宽相/窄相 → 顺序冲量迭代 → 位置修正 → 边界钳制。
    pub fn step(&mut self, dt: f32) -> DynamicsOutcome {
        let mut outcome = DynamicsOutcome::default();
        if !dt.is_finite() || dt <= 0.0 {
            return outcome;
        }

        // 1. 半隐式欧拉积分：先按重力/阻尼更新速度，再推进位置与角度。
        for slot in self.bodies.iter_mut().flatten() {
            if slot.is_static() {
                continue;
            }
            slot.velocity[0] += self.gravity[0] * slot.gravity_scale * dt;
            slot.velocity[1] += self.gravity[1] * slot.gravity_scale * dt;
            let ld = 1.0 / (1.0 + slot.linear_damping * dt);
            let ad = 1.0 / (1.0 + slot.angular_damping * dt);
            slot.velocity[0] *= ld;
            slot.velocity[1] *= ld;
            slot.angular_velocity *= ad;
            slot.position[0] += slot.velocity[0] * dt;
            slot.position[1] += slot.velocity[1] * dt;
            slot.angle += slot.angular_velocity * dt;
        }

        // 2. 宽相 + 窄相，收集多点接触几何。
        let contacts = self.collect_contacts(&mut outcome.manifolds);
        outcome.contacts = contacts.len();
        if contacts.is_empty() {
            self.clamp_bounds(&mut outcome);
            return outcome;
        }

        // 3. 顺序冲量迭代：法向弹性 + 库仑摩擦，均含角冲量。
        let iterations = self.iterations.max(1);
        let restitution_threshold = self.restitution_threshold;
        for _ in 0..iterations {
            for contact in &contacts {
                self.solve_contact(contact, restitution_threshold);
            }
        }

        // 4. 位置修正（Baumgarte 风格，仅平移，避免能量注入）。
        let slop = self.slop;
        let percent = self.correction_percent;
        for contact in &contacts {
            let (Some(ba), Some(bb)) = (self.get(contact.a), self.get(contact.b)) else {
                continue;
            };
            let im_a = ba.inv_mass();
            let im_b = bb.inv_mass();
            let im_sum = im_a + im_b;
            if im_sum == 0.0 {
                continue;
            }
            let penetration =
                (contact.depth - slop).max(0.0) * percent * contact.correction_scale / im_sum;
            let dx = contact.normal[0] * penetration;
            let dy = contact.normal[1] * penetration;
            if let Some(ba) = self.get_mut(contact.a) {
                ba.position[0] -= dx * im_a;
                ba.position[1] -= dy * im_a;
            }
            if let Some(bb) = self.get_mut(contact.b) {
                bb.position[0] += dx * im_b;
                bb.position[1] += dy * im_b;
            }
        }

        // 5. 世界边界钳制。
        self.clamp_bounds(&mut outcome);
        outcome
    }

    /// 解算单个接触的法向与切向冲量。
    fn solve_contact(&mut self, contact: &Contact, restitution_threshold: f32) {
        let (Some(ba), Some(bb)) = (self.get(contact.a), self.get(contact.b)) else {
            return;
        };
        let im_a = ba.inv_mass();
        let im_b = bb.inv_mass();
        if im_a + im_b == 0.0 {
            return;
        }
        let ii_a = ba.inv_inertia();
        let ii_b = bb.inv_inertia();
        let ra = [
            contact.point[0] - ba.position[0],
            contact.point[1] - ba.position[1],
        ];
        let rb = [
            contact.point[0] - bb.position[0],
            contact.point[1] - bb.position[1],
        ];
        let n = contact.normal;

        // v_rel = (v_b + ω_b × r_b) - (v_a + ω_a × r_a)，2D 中 ω × r = [-ω·r.y, ω·r.x]。
        let v_rel = [
            bb.velocity[0]
                - bb.angular_velocity * rb[1]
                - (ba.velocity[0] - ba.angular_velocity * ra[1]),
            bb.velocity[1] + bb.angular_velocity * rb[0]
                - (ba.velocity[1] + ba.angular_velocity * ra[0]),
        ];
        let vn = v_rel[0] * n[0] + v_rel[1] * n[1];
        let ra_cn = cross(ra, n);
        let rb_cn = cross(rb, n);
        let kn = im_a + im_b + ii_a * ra_cn * ra_cn + ii_b * rb_cn * rb_cn;
        if kn <= 0.0 {
            return;
        }
        if vn < 0.0 {
            let e = if -vn < restitution_threshold {
                0.0
            } else {
                ba.restitution.max(bb.restitution)
            };
            let j = -(1.0 + e) * vn / kn;
            let px = n[0] * j;
            let py = n[1] * j;
            self.apply_impulse(contact.a, contact.b, [px, py], ra, rb);

            // 库仑摩擦：切向冲量钳制在 ±μ·j 内。
            let t = [-n[1], n[0]];
            let ba = self.get(contact.a).unwrap();
            let bb = self.get(contact.b).unwrap();
            let vt_rel = [
                bb.velocity[0]
                    - bb.angular_velocity * rb[1]
                    - (ba.velocity[0] - ba.angular_velocity * ra[1]),
                bb.velocity[1] + bb.angular_velocity * rb[0]
                    - (ba.velocity[1] + ba.angular_velocity * ra[0]),
            ];
            let vt = vt_rel[0] * t[0] + vt_rel[1] * t[1];
            let ra_ct = cross(ra, t);
            let rb_ct = cross(rb, t);
            let kt = im_a + im_b + ii_a * ra_ct * ra_ct + ii_b * rb_ct * rb_ct;
            if kt > 0.0 {
                let mu = (ba.friction * bb.friction).sqrt();
                let jt = (-vt / kt).clamp(-mu * j, mu * j);
                self.apply_impulse(contact.a, contact.b, [t[0] * jt, t[1] * jt], ra, rb);
            }
        }
    }

    /// 对刚体 a 施加 `-P`、对 b 施加 `+P`，并同步角冲量。
    fn apply_impulse(
        &mut self,
        a: RigidBodyId,
        b: RigidBodyId,
        p: [f32; 2],
        ra: [f32; 2],
        rb: [f32; 2],
    ) {
        if let Some(ba) = self.get_mut(a) {
            let im = ba.inv_mass();
            let ii = ba.inv_inertia();
            ba.velocity[0] -= p[0] * im;
            ba.velocity[1] -= p[1] * im;
            ba.angular_velocity -= cross(ra, p) * ii;
        }
        if let Some(bb) = self.get_mut(b) {
            let im = bb.inv_mass();
            let ii = bb.inv_inertia();
            bb.velocity[0] += p[0] * im;
            bb.velocity[1] += p[1] * im;
            bb.angular_velocity += cross(rb, p) * ii;
        }
    }

    /// 世界边界钳制：动态体越界时把位置推回并反弹法向速度。
    fn clamp_bounds(&mut self, outcome: &mut DynamicsOutcome) {
        let Some(bounds) = self.bounds else {
            return;
        };
        for slot in self.bodies.iter_mut().flatten() {
            if slot.is_static() {
                continue;
            }
            let b = slot.world_shape().aabb_bounds();
            let e = slot.restitution;
            if b[0] < bounds[0] {
                slot.position[0] += bounds[0] - b[0];
                if slot.velocity[0] < 0.0 {
                    slot.velocity[0] *= -e;
                }
                outcome.boundary_hits += 1;
            }
            if b[2] > bounds[2] {
                slot.position[0] -= b[2] - bounds[2];
                if slot.velocity[0] > 0.0 {
                    slot.velocity[0] *= -e;
                }
                outcome.boundary_hits += 1;
            }
            if b[1] < bounds[1] {
                slot.position[1] += bounds[1] - b[1];
                if slot.velocity[1] < 0.0 {
                    slot.velocity[1] *= -e;
                }
                outcome.boundary_hits += 1;
            }
            if b[3] > bounds[3] {
                slot.position[1] -= b[3] - bounds[3];
                if slot.velocity[1] > 0.0 {
                    slot.velocity[1] *= -e;
                }
                outcome.boundary_hits += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moment_of_inertia_matches_analytic_formulas() {
        let circle = RigidBody::new(Shape::circle([0.0, 0.0], 2.0), 4.0);
        assert!((circle.inertia - 8.0).abs() < 1e-5, "0.5·4·2² = 8");
        let box_body = RigidBody::new(Shape::aabb([0.0, 0.0], [3.0, 1.0]), 2.0);
        // w=6, h=2 → 2·(36+4)/12 = 40/6 ≈ 6.6667
        assert!((box_body.inertia - 40.0 / 6.0).abs() < 1e-5);
        let static_body = RigidBody::new(Shape::circle([0.0, 0.0], 2.0), 0.0);
        assert!(static_body.is_static());
        assert_eq!(static_body.inv_mass(), 0.0);
        assert_eq!(static_body.inv_inertia(), 0.0);
    }

    #[test]
    fn equal_mass_elastic_circles_exchange_velocity() {
        let mut world = DynamicsWorld::new();
        world.gravity = [0.0, 0.0];
        world.iterations = 1;
        let a = world.insert(
            RigidBody::new(Shape::circle([0.0, 0.0], 10.0), 1.0)
                .with_position([0.0, 0.0])
                .with_velocity([100.0, 0.0])
                .with_restitution(1.0)
                .with_friction(0.0),
        );
        world.insert(
            RigidBody::new(Shape::circle([0.0, 0.0], 10.0), 1.0)
                .with_position([19.0, 0.0])
                .with_restitution(1.0)
                .with_friction(0.0),
        );
        let outcome = world.step(1.0 / 60.0);
        assert_eq!(outcome.contacts, 1);
        // 等质量完全弹性正碰：a 停下、b 获得 a 的速度（总动量守恒）。
        assert!(world.get(a).unwrap().velocity[0].abs() < 1e-2);
        let b = world.get(RigidBodyId(1)).unwrap();
        assert!((b.velocity[0] - 100.0).abs() < 1e-2, "{}", b.velocity[0]);
    }

    #[test]
    fn inelastic_collision_kills_normal_relative_velocity() {
        let mut world = DynamicsWorld::new();
        world.gravity = [0.0, 0.0];
        world.iterations = 4;
        world.insert(
            RigidBody::new(Shape::circle([0.0, 0.0], 10.0), 1.0)
                .with_position([0.0, 0.0])
                .with_velocity([200.0, 0.0])
                .with_restitution(0.0)
                .with_friction(0.0),
        );
        world.insert(
            RigidBody::new(Shape::circle([0.0, 0.0], 10.0), 1.0)
                .with_position([19.0, 0.0])
                .with_restitution(0.0)
                .with_friction(0.0),
        );
        world.step(1.0 / 60.0);
        let va = world.get(RigidBodyId(0)).unwrap().velocity[0];
        let vb = world.get(RigidBodyId(1)).unwrap().velocity[0];
        assert!((vb - va).abs() < 1e-2, "完全非弹性接触后法向相对速度应归零");
        assert!((va + vb - 200.0).abs() < 1e-2, "动量应守恒");
    }

    #[test]
    fn falling_circle_bounces_on_static_ground() {
        let mut world = DynamicsWorld::new();
        world.gravity = [0.0, 980.0];
        // 静态地面。
        world.insert(
            RigidBody::new(Shape::aabb([0.0, 0.0], [200.0, 10.0]), 0.0)
                .with_position([0.0, 100.0])
                .with_restitution(0.8),
        );
        world.insert(
            RigidBody::new(Shape::circle([0.0, 0.0], 10.0), 1.0)
                .with_position([0.0, 60.0])
                .with_restitution(0.8)
                .with_friction(0.0),
        );
        let mut bounced = false;
        for _ in 0..60 {
            let outcome = world.step(1.0 / 120.0);
            if outcome.contacts > 0 && world.get(RigidBodyId(1)).unwrap().velocity[1] < -10.0 {
                bounced = true;
                break;
            }
        }
        assert!(bounced, "下落小球应在静态地面上反弹向上");
    }

    #[test]
    fn friction_slows_sliding_body_on_static_ground() {
        let mut world = DynamicsWorld::new();
        world.gravity = [0.0, 980.0];
        world.insert(
            RigidBody::new(Shape::aabb([0.0, 0.0], [200.0, 10.0]), 0.0).with_position([0.0, 100.0]),
        );
        let b = world.insert(
            RigidBody::new(Shape::aabb([0.0, 0.0], [10.0, 10.0]), 1.0)
                .with_position([0.0, 79.0])
                .with_velocity([200.0, 0.0])
                .with_friction(1.0),
        );
        for _ in 0..30 {
            world.step(1.0 / 120.0);
        }
        let vx = world.get(b).unwrap().velocity[0];
        assert!(vx < 180.0 && vx >= 0.0, "摩擦应减速但不应反向: {vx}");
    }

    #[test]
    fn eccentric_impulse_induces_angular_velocity() {
        let mut world = DynamicsWorld::new();
        world.gravity = [0.0, 0.0];
        world.iterations = 1;
        // 静态物块 + 从上方偏右撞击的小球，接触点偏离质心产生力矩。
        world.insert(
            RigidBody::new(Shape::aabb([0.0, 0.0], [100.0, 10.0]), 0.0).with_position([0.0, 50.0]),
        );
        let box_id = world.insert(
            RigidBody::new(Shape::aabb([0.0, 0.0], [10.0, 10.0]), 1.0)
                .with_position([0.0, 0.0])
                .with_restitution(1.0),
        );
        world.insert(
            RigidBody::new(Shape::circle([0.0, 0.0], 5.0), 1.0)
                .with_position([6.0, -15.0])
                .with_velocity([0.0, 300.0])
                .with_restitution(1.0)
                .with_friction(0.0),
        );
        world.step(1.0 / 60.0);
        assert!(
            world.get(box_id).unwrap().angular_velocity.abs() > 1e-2,
            "偏心撞击应产生角速度"
        );
    }

    #[test]
    fn sensor_and_layer_mask_skip_impulse() {
        let mut world = DynamicsWorld::new();
        world.gravity = [0.0, 0.0];
        world.insert(
            RigidBody::new(Shape::circle([0.0, 0.0], 10.0), 1.0)
                .with_position([0.0, 0.0])
                .with_velocity([100.0, 0.0])
                .with_layers(1, 2),
        );
        world.insert(
            RigidBody::new(Shape::circle([0.0, 0.0], 10.0), 1.0)
                .with_position([15.0, 0.0])
                .with_layers(4, 8),
        );
        assert_eq!(world.step(1.0 / 60.0).contacts, 0);
        assert_eq!(world.get(RigidBodyId(0)).unwrap().velocity[0], 100.0);
    }

    #[test]
    fn world_bounds_clamp_and_bounce() {
        let mut world = DynamicsWorld::new();
        world.gravity = [0.0, 0.0];
        world.bounds = Some([-50.0, -50.0, 50.0, 50.0]);
        let b = world.insert(
            RigidBody::new(Shape::circle([0.0, 0.0], 5.0), 1.0)
                .with_position([46.0, 0.0])
                .with_velocity([500.0, 0.0])
                .with_restitution(0.5),
        );
        let outcome = world.step(1.0 / 60.0);
        assert!(outcome.boundary_hits > 0);
        let body = world.get(b).unwrap();
        assert!(body.position[0] <= 45.0 + 1e-3);
        assert!(body.velocity[0] < 0.0, "触右边界应反弹向左");
    }

    #[test]
    fn deterministic_across_runs() {
        fn run() -> Vec<[f32; 2]> {
            let mut world = DynamicsWorld::new();
            world.insert(
                RigidBody::new(Shape::aabb([0.0, 0.0], [100.0, 10.0]), 0.0)
                    .with_position([0.0, 150.0]),
            );
            for i in 0..4 {
                world.insert(
                    RigidBody::new(Shape::circle([0.0, 0.0], 8.0), 1.0)
                        .with_position([-30.0 + i as f32 * 20.0, 20.0 + i as f32 * 15.0])
                        .with_velocity([10.0 * i as f32, 0.0])
                        .with_restitution(0.4),
                );
            }
            for _ in 0..120 {
                world.step(1.0 / 120.0);
            }
            (1..=4)
                .map(|i| world.get(RigidBodyId(i)).unwrap().position)
                .collect()
        }
        assert_eq!(run(), run(), "相同输入序列必须逐 bit 一致");
    }

    /// 构造带静态地面与平放箱子的世界，供双点接触回归测试复用。
    fn ground_and_box(angle: f32, y: f32) -> (DynamicsWorld, RigidBodyId) {
        let mut world = DynamicsWorld::new();
        world.gravity = [0.0, 980.0];
        world.insert(
            RigidBody::new(Shape::aabb([0.0, 0.0], [200.0, 10.0]), 0.0)
                .with_position([0.0, 100.0])
                .with_restitution(0.0)
                .with_friction(0.8),
        );
        let box_id = world.insert(
            RigidBody::new(Shape::aabb([0.0, 0.0], [20.0, 10.0]), 1.0)
                .with_position([0.0, y])
                .with_angle(angle)
                .with_restitution(0.0)
                .with_friction(0.8),
        );
        (world, box_id)
    }

    #[test]
    fn box_ground_contact_generates_two_points() {
        let (mut world, _) = ground_and_box(0.0, 80.5);
        let outcome = world.step(1.0 / 120.0);
        assert_eq!(outcome.manifolds, 1, "箱-地面为一个形状接触对");
        assert_eq!(
            outcome.contacts, 2,
            "平放矩形与地面应形成双点接触流形，避免单点支撑导致虚假翻转"
        );
    }

    #[test]
    fn tilted_box_settles_flat_without_rocking() {
        let (mut world, box_id) = ground_and_box(0.14, 76.0);
        for _ in 0..240 {
            world.step(1.0 / 120.0);
        }
        let body = world.get(box_id).unwrap();
        assert!(
            body.angle.abs() < 0.06,
            "倾斜箱子应通过双点接触的恢复力矩放平，实际角度 {}",
            body.angle
        );
        assert!(
            body.angular_velocity.abs() < 0.4,
            "静止后角速度应收敛，实际 {}",
            body.angular_velocity
        );
    }

    #[test]
    fn stacked_boxes_remain_stable_with_two_point_contacts() {
        let mut world = DynamicsWorld::new();
        world.gravity = [0.0, 980.0];
        world.insert(
            RigidBody::new(Shape::aabb([0.0, 0.0], [200.0, 10.0]), 0.0)
                .with_position([0.0, 100.0])
                .with_restitution(0.0)
                .with_friction(0.8),
        );
        let bottom = world.insert(
            RigidBody::new(Shape::aabb([0.0, 0.0], [20.0, 10.0]), 2.0)
                .with_position([0.0, 80.5])
                .with_restitution(0.0)
                .with_friction(0.8),
        );
        let top = world.insert(
            RigidBody::new(Shape::aabb([0.0, 0.0], [18.0, 10.0]), 1.0)
                .with_position([0.0, 60.5])
                .with_angle(0.03)
                .with_restitution(0.0)
                .with_friction(0.8),
        );
        for _ in 0..360 {
            world.step(1.0 / 120.0);
        }
        let lower = world.get(bottom).unwrap();
        let upper = world.get(top).unwrap();
        assert!(
            lower.angle.abs() < 0.03,
            "底层箱子不应倾倒: {}",
            lower.angle
        );
        assert!(
            upper.angle.abs() < 0.05,
            "顶层箱子不应倾倒: {}",
            upper.angle
        );
        assert!(
            (upper.position[1] - 60.5).abs() < 2.0,
            "堆叠高度应稳定，实际 y={}",
            upper.position[1]
        );
        assert!(
            lower.velocity[1].abs() < 1.0 && upper.velocity[1].abs() < 1.0,
            "静止堆叠的垂直速度应收敛"
        );
    }

    #[test]
    fn damping_and_remove_update() {
        let mut world = DynamicsWorld::new();
        world.gravity = [0.0, 0.0];
        let b = world.insert(
            RigidBody::new(Shape::circle([0.0, 0.0], 5.0), 1.0)
                .with_velocity([100.0, 0.0])
                .with_damping(1.0, 0.0),
        );
        world.step(1.0 / 60.0);
        assert!(world.get(b).unwrap().velocity[0] < 100.0);
        let removed = world.remove(b).unwrap();
        assert!(world.is_empty());
        assert!(!world.update(b, removed.clone())); // 已移除的 ID 再 update 返回 false
        assert_eq!(world.get(b), None);
        assert_ne!(world.insert(removed), b); // 重新插入分配新 ID，旧 ID 仍指向空槽
    }
}
