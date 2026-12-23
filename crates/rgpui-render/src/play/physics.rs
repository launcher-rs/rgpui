//! 平台角色物理：AABB 静态碰撞解算、贴地探测与确定性跳跃。
//!
//! 面向瓦片地图等「多块共面固体」的横版/俯视平台玩法，解决三个常见坑：
//! 1. 同时接触相邻瓦片时沿轴取最大分离量，避免分离量叠加把角色弹出地面；
//! 2. 恰好贴地时 AABB 重叠为 0，用向下短射线补一次贴地探测，稳定 `on_ground`；
//! 3. 水平/垂直分轴解算与固定的更新顺序，保证同一输入序列逐 bit 可复现。
//!
//! 这里只做运动学角色与静态/移动碰撞体解算：支持单向平台（[`Collider::one_way`]，
//! 只从上方阻挡下落角色）与往返移动平台（[`MovingPlatform`]，确定性推进并携带站立
//! 角色）；不含动力学刚体与斜坡，需要完整物理时可在外部接入 `rapier2d` 等后端。

use crate::play::collision::{Collider, ColliderId, CollisionWorld, Ray, Shape};

/// 平台角色物理参数（像素与秒为单位，y 轴向下）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlatformPhysics {
    /// 重力加速度（像素/秒²）。
    pub gravity: f32,
    /// 最大下落速度（像素/秒）。
    pub max_fall_speed: f32,
    /// 起跳初速度（像素/秒，向上为正数）。
    pub jump_speed: f32,
    /// 贴地探测射线长度（像素，从角色底边内侧 0.5px 起算）。
    pub ground_probe: f32,
    /// 固体层位标志（用于贴地射线筛选）。
    pub solid_layer: u32,
    /// 角色碰撞体所在层。
    pub body_layer: u32,
    /// 角色碰撞体可碰撞的层掩码。
    pub body_mask: u32,
    /// 世界边界 `[min_x, min_y, max_x, max_y]`，`None` 表示不钳制。
    pub bounds: Option<[f32; 4]>,
}

impl Default for PlatformPhysics {
    fn default() -> Self {
        Self {
            gravity: 980.0,
            max_fall_speed: 520.0,
            jump_speed: 540.0,
            ground_probe: 1.5,
            solid_layer: 1,
            body_layer: 2,
            body_mask: 1,
            bounds: None,
        }
    }
}

impl PlatformPhysics {
    /// 设置世界边界（角色中心被钳制在边界内，留出半尺寸）。
    pub fn with_bounds(mut self, bounds: [f32; 4]) -> Self {
        self.bounds = Some(bounds);
        self
    }

    /// 设置固体层与角色层/掩码。
    pub fn with_layers(mut self, solid_layer: u32, body_layer: u32, body_mask: u32) -> Self {
        self.solid_layer = solid_layer;
        self.body_layer = body_layer;
        self.body_mask = body_mask;
        self
    }

    /// 推进一个固定步：水平移动 → 重力与垂直移动 → 贴地探测 → 跳跃 → 同步碰撞体。
    ///
    /// `collider` 必须是已在 `world` 中注册、对应 `body` 的角色碰撞体；
    /// 传感器碰撞体不参与分离，但仍保留在 `world` 中供上层做拾取/伤害判定。
    pub fn step(
        &self,
        dt: f32,
        body: &mut PlatformBody,
        input: PlatformInput,
        world: &mut CollisionWorld,
        collider: ColliderId,
    ) -> PlatformOutcome {
        let mut outcome = PlatformOutcome::default();
        let was_grounded = body.on_ground;
        let hx = body.half_extents[0];
        let hy = body.half_extents[1];

        // 水平分轴移动并按轴分离，避免斜向接触把角色卡进墙角；单向平台不参与水平阻挡。
        // 网格宽相只在 `world.update` 时刷新，因此每次取接触前先同步当前位置。
        body.position[0] += input.move_x * dt;
        world.update(collider, body.collider(self.body_layer, self.body_mask));
        let horizontal = self.resolve_contacts(body, world, collider, ContactPass::Horizontal);
        outcome.hit_wall = horizontal.wall;
        body.velocity[0] = if horizontal.wall { 0.0 } else { input.move_x };

        // 垂直分轴移动：记录移动前底边供单向平台判定「是否从上方落下」，
        // 重力先积分再位移，接触后清零对应方向速度。
        let previous_bottom = body.position[1] + hy;
        body.velocity[1] = (body.velocity[1] + self.gravity * dt).min(self.max_fall_speed);
        body.position[1] += body.velocity[1] * dt;
        body.on_ground = false;
        body.on_ceiling = false;
        world.update(collider, body.collider(self.body_layer, self.body_mask));
        let vertical = self.resolve_contacts(
            body,
            world,
            collider,
            ContactPass::Vertical {
                previous_bottom,
                moving_up: body.velocity[1] < 0.0,
            },
        );
        body.on_ground = vertical.grounded;
        body.on_ceiling = vertical.ceiling;
        body.ground = vertical.ground;
        outcome.hit_ceiling = vertical.ceiling;
        if body.on_ground {
            body.velocity[1] = body.velocity[1].min(0.0);
        } else if body.on_ceiling {
            body.velocity[1] = body.velocity[1].max(0.0);
        }

        // 恰好贴地时 AABB 重叠深度为 0，用向下短射线补探测，避免跳跃键偶发失效；
        // 单向平台只有在其顶面位于射线起点下方时才算地面，避免从下方穿过时被误判贴地。
        if !body.on_ground && self.ground_probe > 0.0 {
            let origin_y = body.position[1] + hy - 0.5;
            if let Some(ray) = Ray::new([body.position[0], origin_y], [0.0, 1.0], self.ground_probe)
            {
                for (id, _) in world.raycast_all(ray, self.solid_layer) {
                    if id == collider {
                        continue;
                    }
                    let Some(c) = world.get(id) else { continue };
                    if c.sensor || c.layer & self.solid_layer == 0 {
                        continue;
                    }
                    if c.one_way && !one_way_allows_ground(c, origin_y, body.velocity[1]) {
                        continue;
                    }
                    body.on_ground = true;
                    body.ground = Some(id);
                    break;
                }
            }
        }

        if let Some([min_x, min_y, max_x, max_y]) = self.bounds {
            let lo_x = min_x + hx;
            let hi_x = (max_x - hx).max(lo_x);
            let lo_y = min_y + hy;
            let hi_y = (max_y - hy).max(lo_y);
            if body.position[0] < lo_x || body.position[0] > hi_x {
                body.position[0] = body.position[0].clamp(lo_x, hi_x);
                body.velocity[0] = 0.0;
                outcome.hit_wall = true;
            }
            if body.position[1] < lo_y {
                body.position[1] = lo_y;
                body.velocity[1] = body.velocity[1].max(0.0);
                body.on_ceiling = true;
                outcome.hit_ceiling = true;
            } else if body.position[1] > hi_y {
                body.position[1] = hi_y;
                body.velocity[1] = body.velocity[1].min(0.0);
                body.on_ground = true;
                body.ground = None;
            }
        }

        outcome.landed = body.on_ground && !was_grounded;
        if input.jump && body.on_ground {
            body.velocity[1] = -self.jump_speed;
            body.on_ground = false;
            body.ground = None;
            outcome.jumped = true;
        }

        world.update(collider, body.collider(self.body_layer, self.body_mask));
        outcome
    }

    /// 按轴取最大分离量解算角色与静态非传感器碰撞体的重叠。
    fn resolve_contacts(
        &self,
        body: &mut PlatformBody,
        world: &CollisionWorld,
        collider: ColliderId,
        pass: ContactPass,
    ) -> ContactAxes {
        let mut axes = ContactAxes::default();
        let mut separation = [0.0f32; 2];
        for (a, b, manifold) in world.contacts() {
            if !((a == collider) ^ (b == collider)) {
                continue;
            }
            let other = if a == collider { b } else { a };
            let Some(c) = world.get(other) else { continue };
            if c.sensor || c.layer & self.solid_layer == 0 {
                continue;
            }
            // 法线由 a 指向 b；沿角色移动方向取符号，得到需要施加到角色的位移。
            let sign = if a == collider { -1.0 } else { 1.0 };
            let nx = manifold.normal[0] * sign;
            let ny = manifold.normal[1] * sign;
            // 单向平台（仅 AABB）：水平阶段忽略；垂直阶段仅在角色未上升、从上方落下
            // 且接触面为顶面时阻挡，其余情况穿透。
            if c.one_way
                && let Some(top) = aabb_top(c.shape)
            {
                match pass {
                    ContactPass::Horizontal => continue,
                    ContactPass::Vertical {
                        previous_bottom,
                        moving_up,
                    } => {
                        if moving_up || ny >= -0.5 || previous_bottom > top + ONE_WAY_TOLERANCE {
                            continue;
                        }
                    }
                }
            }
            let dx = nx * manifold.depth;
            let dy = ny * manifold.depth;
            if dx.abs() > separation[0].abs() {
                separation[0] = dx;
            }
            if dy.abs() > separation[1].abs() {
                separation[1] = dy;
            }
            if ny < -0.5 {
                axes.grounded = true;
                let depth = dy.abs();
                if axes.ground.is_none() || depth > axes.ground_depth {
                    axes.ground = Some(other);
                    axes.ground_depth = depth;
                }
            } else if ny > 0.5 {
                axes.ceiling = true;
            } else if nx.abs() > 0.5 {
                axes.wall = true;
            }
        }
        body.position[0] += separation[0];
        body.position[1] += separation[1];
        axes
    }
}

/// 单向平台判定容差（像素）：贴地静止时底边与顶面几乎重合，留少量浮点余量。
const ONE_WAY_TOLERANCE: f32 = 0.1;

/// 接触解算所处的轴阶段。
#[derive(Clone, Copy, Debug)]
enum ContactPass {
    /// 水平分轴：单向平台不阻挡。
    Horizontal,
    /// 垂直分轴：记录移动前底边与是否上升，用于判定单向平台是否阻挡。
    Vertical {
        previous_bottom: f32,
        moving_up: bool,
    },
}

/// 取 AABB 顶面 y；非 AABB 返回 `None`（单向平台标记只对 AABB 生效）。
fn aabb_top(shape: Shape) -> Option<f32> {
    match shape {
        Shape::Aabb {
            center,
            half_extents,
        } => Some(center[1] - half_extents[1]),
        _ => None,
    }
}

/// 贴地探测时判断单向平台能否算作地面：角色不在上升，且射线起点不低于平台顶面。
fn one_way_allows_ground(collider: &Collider, origin_y: f32, velocity_y: f32) -> bool {
    if velocity_y < 0.0 {
        return false;
    }
    match aabb_top(collider.shape) {
        Some(top) => origin_y <= top + ONE_WAY_TOLERANCE,
        None => true,
    }
}

/// 单步解算后各轴接触情况（内部）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct ContactAxes {
    grounded: bool,
    ceiling: bool,
    wall: bool,
    ground: Option<ColliderId>,
    ground_depth: f32,
}

/// 平台角色刚体：轴对齐包围盒，以中心坐标表示位置。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlatformBody {
    /// 角色中心坐标。
    pub position: [f32; 2],
    /// 半宽与半高。
    pub half_extents: [f32; 2],
    /// 当前速度（像素/秒）。
    pub velocity: [f32; 2],
    /// 本步是否站在固体上。
    pub on_ground: bool,
    /// 本步是否顶到天花板。
    pub on_ceiling: bool,
    /// 本步站立的碰撞体（贴地接触或射线探测命中；腾空时为 `None`），
    /// 供 [`MovingPlatform::carry`] 判断是否载人。
    pub ground: Option<ColliderId>,
}

impl PlatformBody {
    /// 创建静止在指定中心的角色。
    pub fn new(position: [f32; 2], half_extents: [f32; 2]) -> Self {
        Self {
            position,
            half_extents,
            velocity: [0.0, 0.0],
            on_ground: false,
            on_ceiling: false,
            ground: None,
        }
    }

    /// 当前 AABB 形状。
    pub fn shape(&self) -> Shape {
        Shape::aabb(self.position, self.half_extents)
    }

    /// 构造用于注册到 [`CollisionWorld`] 的碰撞体。
    pub fn collider(&self, layer: u32, mask: u32) -> Collider {
        Collider::new(self.shape(), layer, mask)
    }
}

/// 单步控制输入。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlatformInput {
    /// 期望水平速度（像素/秒）。
    pub move_x: f32,
    /// 本步是否请求跳跃（调用方负责边沿触发）。
    pub jump: bool,
}

/// 单步解算结果，供上层触发音效、粒子或状态机转移。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlatformOutcome {
    /// 本步是否起跳。
    pub jumped: bool,
    /// 本步是否从空中落地。
    pub landed: bool,
    /// 本步是否顶到天花板。
    pub hit_ceiling: bool,
    /// 本步是否撞到侧墙或世界边界。
    pub hit_wall: bool,
}

/// 往返移动平台：在 `from` 与 `to` 两个端点之间以恒定速度往返，确定性推进并携带站立角色。
///
/// 典型调用顺序（每个固定步）：先 [`MovingPlatform::step`] 推进平台并同步碰撞体，
/// 再 [`MovingPlatform::carry`] 把站在平台上的角色带走，最后 [`PlatformPhysics::step`]
/// 解算重力、单向平台与其它接触。越界按镜像反射折返，同一输入序列逐 bit 可复现。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MovingPlatform {
    collider: ColliderId,
    from: [f32; 2],
    to: [f32; 2],
    half_extents: [f32; 2],
    speed: f32,
    layer: u32,
    mask: u32,
    progress: f32,
    direction: f32,
    delta: [f32; 2],
}

impl MovingPlatform {
    /// 创建平台并把碰撞体注册到 `world`，初始位置在 `from` 端。
    pub fn spawn(
        world: &mut CollisionWorld,
        from: [f32; 2],
        to: [f32; 2],
        half_extents: [f32; 2],
        speed: f32,
        layer: u32,
        mask: u32,
    ) -> Self {
        let collider = world.insert(Collider::new(Shape::aabb(from, half_extents), layer, mask));
        Self {
            collider,
            from,
            to,
            half_extents,
            speed: speed.max(0.0),
            layer,
            mask,
            progress: 0.0,
            direction: 1.0,
            delta: [0.0, 0.0],
        }
    }

    /// 设置初始相位（`0..=1`，沿 `from → to` 的路径比例）并立即同步碰撞体位置。
    pub fn with_phase(mut self, phase: f32, world: &mut CollisionWorld) -> Self {
        self.progress = phase.clamp(0.0, 1.0) * self.path_length();
        self.direction = 1.0;
        self.sync_collider(world);
        self
    }

    /// 平台碰撞体 ID。
    pub fn collider(&self) -> ColliderId {
        self.collider
    }

    /// 平台当前中心位置。
    pub fn position(&self) -> [f32; 2] {
        self.lerp()
    }

    /// 平台上一步位移（像素）。
    pub fn delta(&self) -> [f32; 2] {
        self.delta
    }

    /// 两端点之间的路径长度。
    pub fn path_length(&self) -> f32 {
        (self.to[0] - self.from[0]).hypot(self.to[1] - self.from[1])
    }

    /// 推进一个固定步：沿路径往返（越界镜像反射折返），同步碰撞体并记录位移。
    pub fn step(&mut self, dt: f32, world: &mut CollisionWorld) {
        let previous = self.lerp();
        let distance = self.path_length();
        if distance <= f32::EPSILON || self.speed <= 0.0 || !dt.is_finite() || dt <= 0.0 {
            self.delta = [0.0, 0.0];
            return;
        }
        let period = distance * 2.0;
        // 把当前位置映射到 [0, 2d) 的往返周期坐标：前进段为 progress，回程段为 2d - progress。
        let cycle = if self.direction >= 0.0 {
            self.progress
        } else {
            period - self.progress
        };
        let mut next = (cycle + self.speed * dt) % period;
        if next < 0.0 {
            next += period;
        }
        let (progress, direction) = if next <= distance {
            (next, 1.0)
        } else {
            (period - next, -1.0)
        };
        self.progress = progress;
        self.direction = direction;
        let current = self.lerp();
        self.delta = [current[0] - previous[0], current[1] - previous[1]];
        self.sync_collider(world);
    }

    /// 若角色本步正站在本平台上，把平台位移施加给角色并返回 `true`。
    pub fn carry(&self, body: &mut PlatformBody) -> bool {
        if body.on_ground && body.ground == Some(self.collider) {
            body.position[0] += self.delta[0];
            body.position[1] += self.delta[1];
            true
        } else {
            false
        }
    }

    /// 按当前路径进度求中心位置。
    fn lerp(&self) -> [f32; 2] {
        let distance = self.path_length();
        if distance <= f32::EPSILON {
            return self.from;
        }
        let t = (self.progress / distance).clamp(0.0, 1.0);
        [
            self.from[0] + (self.to[0] - self.from[0]) * t,
            self.from[1] + (self.to[1] - self.from[1]) * t,
        ]
    }

    /// 把当前中心位置同步到碰撞体。
    fn sync_collider(&self, world: &mut CollisionWorld) {
        world.update(
            self.collider,
            Collider::new(
                Shape::aabb(self.lerp(), self.half_extents),
                self.layer,
                self.mask,
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (PlatformPhysics, CollisionWorld, PlatformBody, ColliderId) {
        let physics = PlatformPhysics::default();
        let mut world = CollisionWorld::new(32.0);
        // 两块共面地面瓦片，顶部 y = 100。
        world.insert(Collider::new(
            Shape::aabb([0.0, 108.0], [16.0, 8.0]),
            physics.solid_layer,
            u32::MAX,
        ));
        world.insert(Collider::new(
            Shape::aabb([32.0, 108.0], [16.0, 8.0]),
            physics.solid_layer,
            u32::MAX,
        ));
        let body = PlatformBody::new([8.0, 89.0], [7.0, 11.0]);
        let id = world.insert(body.collider(physics.body_layer, physics.body_mask));
        (physics, world, body, id)
    }

    #[test]
    fn coplanar_tiles_do_not_stack_separation() {
        let (physics, mut world, body, id) = fixture();
        // 角色跨越两块瓦片，底部 100，下移 2px 应恰好被推回 100 而非 98。
        let mut body = body;
        body.position = [16.0, 91.0];
        world.update(id, body.collider(physics.body_layer, physics.body_mask));
        let outcome = physics.step(
            1.0 / 120.0,
            &mut body,
            PlatformInput::default(),
            &mut world,
            id,
        );
        assert!(body.on_ground || body.velocity[1] <= 0.0);
        assert!(
            body.position[1] <= 89.0 + 1e-3,
            "不能被重复分离弹出地面：{}",
            body.position[1]
        );
        assert!(outcome.landed || body.on_ground);
    }

    #[test]
    fn ground_probe_stabilizes_on_ground_when_resting() {
        let (physics, mut world, mut body, id) = fixture();
        // 精确贴地：中心 y = 100 - 11 = 89。
        body.position = [8.0, 89.0];
        body.velocity = [0.0, 0.0];
        world.update(id, body.collider(physics.body_layer, physics.body_mask));
        let outcome = physics.step(
            1.0 / 120.0,
            &mut body,
            PlatformInput::default(),
            &mut world,
            id,
        );
        assert!(body.on_ground, "贴地时射线探测应保持 on_ground");
        assert!((body.position[1] - 89.0).abs() < 1e-3);
        assert!(!outcome.jumped);

        let jump = physics.step(
            1.0 / 120.0,
            &mut body,
            PlatformInput {
                move_x: 0.0,
                jump: true,
            },
            &mut world,
            id,
        );
        assert!(jump.jumped);
        assert_eq!(body.velocity[1], -physics.jump_speed);
        assert!(!body.on_ground);
    }

    #[test]
    fn jump_ignored_in_midair_and_ceiling_stops_velocity() {
        let (physics, mut world, mut body, id) = fixture();
        body.position = [8.0, 40.0];
        body.velocity = [0.0, -200.0];
        world.update(id, body.collider(physics.body_layer, physics.body_mask));
        let outcome = physics.step(
            1.0 / 120.0,
            &mut body,
            PlatformInput {
                move_x: 0.0,
                jump: true,
            },
            &mut world,
            id,
        );
        assert!(!outcome.jumped);

        // 天花板占 y=44..60，角色顶边从 59.5 上移约 1.67px 后应被挡住。
        world.insert(Collider::new(
            Shape::aabb([8.0, 52.0], [32.0, 8.0]),
            physics.solid_layer,
            u32::MAX,
        ));
        body.position = [8.0, 70.5];
        body.velocity = [0.0, -200.0];
        world.update(id, body.collider(physics.body_layer, physics.body_mask));
        let outcome = physics.step(
            1.0 / 120.0,
            &mut body,
            PlatformInput::default(),
            &mut world,
            id,
        );
        assert!(outcome.hit_ceiling || body.on_ceiling);
        assert!(body.velocity[1] >= 0.0);
    }

    #[test]
    fn wall_and_sensor_and_bounds() {
        let (physics, mut world, mut body, id) = fixture();
        body.position = [12.0, 60.0];
        body.velocity = [0.0, 0.0];
        world.update(id, body.collider(physics.body_layer, physics.body_mask));
        world.insert(
            Collider::new(
                Shape::aabb([24.0, 60.0], [4.0, 20.0]),
                physics.solid_layer,
                u32::MAX,
            )
            .sensor(true),
        );
        let outcome = physics.step(
            1.0 / 120.0,
            &mut body,
            PlatformInput {
                move_x: 200.0,
                jump: false,
            },
            &mut world,
            id,
        );
        assert!(!outcome.hit_wall, "传感器不应阻挡");
        assert!(body.position[0] > 12.0);

        world.insert(Collider::new(
            Shape::aabb([24.0, 60.0], [4.0, 20.0]),
            physics.solid_layer,
            u32::MAX,
        ));
        let outcome = physics.step(
            1.0 / 120.0,
            &mut body,
            PlatformInput {
                move_x: 200.0,
                jump: false,
            },
            &mut world,
            id,
        );
        assert!(outcome.hit_wall, "固体墙应阻挡");
        assert_eq!(body.velocity[0], 0.0);

        let bounded = physics.with_bounds([0.0, 0.0, 10.0, 100.0]);
        let outcome = bounded.step(
            1.0 / 120.0,
            &mut body,
            PlatformInput::default(),
            &mut world,
            id,
        );
        assert!(outcome.hit_wall);
        assert!(
            (body.position[0] - 7.0).abs() < 1e-3,
            "应钳制到 min_x + 半宽"
        );
    }

    #[test]
    fn identical_inputs_produce_identical_trajectory() {
        let run = || {
            let (physics, mut world, mut body, id) = fixture();
            let mut positions = Vec::new();
            for tick in 0..120 {
                let input = PlatformInput {
                    move_x: 100.0,
                    jump: tick == 30,
                };
                physics.step(1.0 / 120.0, &mut body, input, &mut world, id);
                positions.push(body.position);
            }
            positions
        };
        assert_eq!(run(), run());
    }

    #[test]
    fn one_way_platform_blocks_from_above_and_passes_from_below() {
        let physics = PlatformPhysics::default();
        let mut world = CollisionWorld::new(32.0);
        // 单向平台占 x∈[-16,16]、y∈[100,116]。
        world.insert(
            Collider::new(
                Shape::aabb([0.0, 108.0], [16.0, 8.0]),
                physics.solid_layer,
                u32::MAX,
            )
            .one_way(true),
        );
        let dt = 1.0 / 120.0;

        // 从上方下落：应站在顶面（中心 y = 100 - 11 = 89）并记录地面碰撞体。
        let mut body = PlatformBody::new([0.0, 60.0], [7.0, 11.0]);
        let id = world.insert(body.collider(physics.body_layer, physics.body_mask));
        let mut landed = false;
        for _ in 0..240 {
            let outcome = physics.step(dt, &mut body, PlatformInput::default(), &mut world, id);
            landed |= outcome.landed;
            if body.on_ground {
                break;
            }
        }
        assert!(body.on_ground && landed);
        assert!(
            (body.position[1] - 89.0).abs() < 0.2,
            "应停在平台顶面: {}",
            body.position[1]
        );
        assert!(body.ground.is_some());

        // 从下方上升：穿过平台，不应被当作天花板挡住。
        let mut rising = PlatformBody::new([0.0, 140.0], [7.0, 11.0]);
        rising.velocity = [0.0, -400.0];
        let rising_id = world.insert(rising.collider(physics.body_layer, physics.body_mask));
        let mut saw_ceiling = false;
        for _ in 0..60 {
            let outcome = physics.step(
                dt,
                &mut rising,
                PlatformInput::default(),
                &mut world,
                rising_id,
            );
            saw_ceiling |= outcome.hit_ceiling || rising.on_ceiling;
        }
        assert!(!saw_ceiling, "从下方穿过单向平台不应顶到天花板");
        assert!(
            rising.position[1] < 80.0,
            "应升到平台上方: {}",
            rising.position[1]
        );

        // 水平穿过平台侧面：不被墙阻挡。
        let mut side = PlatformBody::new([0.0, 105.0], [7.0, 11.0]);
        let side_id = world.insert(side.collider(physics.body_layer, physics.body_mask));
        let outcome = physics.step(
            dt,
            &mut side,
            PlatformInput {
                move_x: 300.0,
                jump: false,
            },
            &mut world,
            side_id,
        );
        assert!(!outcome.hit_wall, "单向平台不应在水平阶段阻挡");
        assert!(side.position[0] > 2.0);
    }

    #[test]
    fn moving_platform_ping_pongs_and_carries_standing_body() {
        let physics = PlatformPhysics::default();
        let mut world = CollisionWorld::new(32.0);
        // 平台顶部 y = 96（中心 100、半高 4），从 x=0 往返 x=40，速度 20px/s。
        let mut platform = MovingPlatform::spawn(
            &mut world,
            [0.0, 100.0],
            [40.0, 100.0],
            [16.0, 4.0],
            20.0,
            physics.solid_layer,
            u32::MAX,
        );
        let mut body = PlatformBody::new([0.0, 85.0], [7.0, 11.0]);
        let id = world.insert(body.collider(physics.body_layer, physics.body_mask));
        let dt = 1.0 / 120.0;

        // 先落稳到平台上。
        for _ in 0..30 {
            platform.step(dt, &mut world);
            platform.carry(&mut body);
            physics.step(dt, &mut body, PlatformInput::default(), &mut world, id);
        }
        assert!(body.on_ground);
        assert_eq!(body.ground, Some(platform.collider()));
        let offset = body.position[0] - platform.position()[0];

        // 再推进 1 秒：累计 1.25 秒，平台到 x≈25，角色保持相对偏移并站在顶面。
        for _ in 0..120 {
            platform.step(dt, &mut world);
            platform.carry(&mut body);
            physics.step(dt, &mut body, PlatformInput::default(), &mut world, id);
        }
        assert!(
            (platform.position()[0] - 25.0).abs() < 0.5,
            "平台应走到中点: {}",
            platform.position()[0]
        );
        assert!(body.on_ground);
        assert!(
            (body.position[0] - platform.position()[0] - offset).abs() < 1.5,
            "角色应随平台移动: body={} platform={}",
            body.position[0],
            platform.position()[0]
        );
        assert!(
            (body.position[1] - 85.0).abs() < 0.3,
            "角色应站在平台顶面: {}",
            body.position[1]
        );

        // 继续推进：到端点后折返，不越界，碰撞体与位置同步。
        for _ in 0..180 {
            platform.step(dt, &mut world);
            platform.carry(&mut body);
            physics.step(dt, &mut body, PlatformInput::default(), &mut world, id);
        }
        let x = platform.position()[0];
        assert!((0.0..=40.0).contains(&x), "往返不应越界: {x}");
        assert!(body.on_ground);
        assert_eq!(
            world.get(platform.collider()).unwrap().shape,
            Shape::aabb(platform.position(), [16.0, 4.0])
        );
    }
}
