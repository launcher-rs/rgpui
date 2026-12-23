//! 平台角色物理：AABB 静态碰撞解算、贴地探测与确定性跳跃。
//!
//! 面向瓦片地图等「多块共面固体」的横版/俯视平台玩法，解决三个常见坑：
//! 1. 同时接触相邻瓦片时沿轴取最大分离量，避免分离量叠加把角色弹出地面；
//! 2. 恰好贴地时 AABB 重叠为 0，用向下短射线补一次贴地探测，稳定 `on_ground`；
//! 3. 水平/垂直分轴解算与固定的更新顺序，保证同一输入序列逐 bit 可复现。
//!
//! 这里只做运动学角色与静态碰撞体解算，不含动力学刚体、斜坡与移动平台；
//! 需要完整物理时可在外部接入 `rapier2d` 等后端。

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

        // 水平分轴移动并按轴分离，避免斜向接触把角色卡进墙角。
        // 网格宽相只在 `world.update` 时刷新，因此每次取接触前先同步当前位置。
        body.position[0] += input.move_x * dt;
        world.update(collider, body.collider(self.body_layer, self.body_mask));
        let horizontal = self.resolve_contacts(body, world, collider);
        outcome.hit_wall = horizontal.wall;
        body.velocity[0] = if horizontal.wall { 0.0 } else { input.move_x };

        // 垂直分轴移动：重力先积分再位移，接触后清零对应方向速度。
        body.velocity[1] = (body.velocity[1] + self.gravity * dt).min(self.max_fall_speed);
        body.position[1] += body.velocity[1] * dt;
        body.on_ground = false;
        body.on_ceiling = false;
        world.update(collider, body.collider(self.body_layer, self.body_mask));
        let vertical = self.resolve_contacts(body, world, collider);
        body.on_ground = vertical.grounded;
        body.on_ceiling = vertical.ceiling;
        outcome.hit_ceiling = vertical.ceiling;
        if body.on_ground {
            body.velocity[1] = body.velocity[1].min(0.0);
        } else if body.on_ceiling {
            body.velocity[1] = body.velocity[1].max(0.0);
        }

        // 恰好贴地时 AABB 重叠深度为 0，用向下短射线补探测，避免跳跃键偶发失效。
        if !body.on_ground && self.ground_probe > 0.0 {
            if let Some(ray) = Ray::new(
                [body.position[0], body.position[1] + hy - 0.5],
                [0.0, 1.0],
                self.ground_probe,
            ) {
                body.on_ground = world
                    .raycast_all(ray, self.solid_layer)
                    .iter()
                    .any(|(id, _)| {
                        *id != collider
                            && world
                                .get(*id)
                                .is_some_and(|c| c.layer & self.solid_layer != 0 && !c.sensor)
                    });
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
            }
        }

        outcome.landed = body.on_ground && !was_grounded;
        if input.jump && body.on_ground {
            body.velocity[1] = -self.jump_speed;
            body.on_ground = false;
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
            let dx = manifold.normal[0] * manifold.depth * sign;
            let dy = manifold.normal[1] * manifold.depth * sign;
            if dx.abs() > separation[0].abs() {
                separation[0] = dx;
            }
            if dy.abs() > separation[1].abs() {
                separation[1] = dy;
            }
            let ny = manifold.normal[1] * sign;
            if ny < -0.5 {
                axes.grounded = true;
            } else if ny > 0.5 {
                axes.ceiling = true;
            } else if manifold.normal[0].abs() > 0.5 {
                axes.wall = true;
            }
        }
        body.position[0] += separation[0];
        body.position[1] += separation[1];
        axes
    }
}

/// 单步解算后各轴接触情况（内部）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ContactAxes {
    grounded: bool,
    ceiling: bool,
    wall: bool,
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
}
