//! 2D 粒子系统：确定性 CPU 模拟 + 统一实例数据 + 经精灵批的窗口呈现。
//!
//! 这一层构建在 [`crate::sprite`] 之上，不修改 `rgpui` 核心管线：
//! - [`EmitterShape`] 定义出生点分布，[`Force`] 定义重力/阻尼/径向/涡旋力场，
//!   [`ColorRamp`] 与 [`ParticleConfig::size_curve`] 定义生命周期渐变；
//! - [`ParticleSystem`] 用固定步长（1/120s）推进模拟，配合内部确定性 RNG，
//!   使同一配置与帧序列在任意平台产出完全一致的粒子轨迹；
//! - [`ParticleInstance`] 是与渲染后端无关的逐粒子实例数据（位置/尺寸/旋转/tint/z），
//!   既可直接转成 [`Sprite`] 交给 [`SpriteBatch`]，也为未来的 GPU 实例化/计算着色器
//!   预留统一格式；
//! - 开启 `gpu` feature（默认）后，[`ParticleSurface`] 借窗口设备把粒子批呈现到窗口；
//!   无 GPU 设备时仍可独立调用 [`ParticleSystem::fill_batch`] 与 [`SpriteBatch::render_rgba`]。
//!
//! # 当前实现与边界
//!
//! 模拟与光栅化在 CPU 侧完成，再由同设备纹理单次上传呈现；真正的 GPU 实例化四边形
//! 绘制与 compute 粒子尚未落地。发射器与核心轻量 `particle_emitter`（CPU 装饰特效）
//! 的边界：核心组件面向少量、无碰撞的 UI 装饰；本模块面向确定性模拟、力场、边界反弹
//! 与图集批渲染的 2D 场景/小游戏特效。
//!
//! # 示例（元素绘制阶段）
//!
//! ```text
//! use rgpui::prelude::*;
//! use rgpui_render::particle::{ParticleConfig, ParticleSurface, ParticleSystem};
//!
//! fn paint_particles(window: &mut Window, bounds: Bounds<Pixels>, atlas: &Atlas, region: AtlasRegion) {
//!     let Some(mut surface) = ParticleSurface::from_window(window, 320, 240, atlas.clone(), region)
//!     else {
//!         return; // 当前后端不支持：降级
//!     };
//!     // 实际用法把 surface 与 system 保存在视图状态中跨帧复用
//!     let mut system = ParticleSystem::new(ParticleConfig::default()).unwrap();
//!     let _ = surface.render(window, bounds, &system, Camera2D::default(), None, [9, 14, 30, 255]);
//! }
//! ```

use std::error::Error;
use std::fmt;

use crate::sprite::{AtlasRegion, Sprite, SpriteBatch, SpriteError};

#[cfg(feature = "gpu")]
mod surface;
#[cfg(feature = "gpu")]
pub use surface::ParticleSurface;

/// 固定模拟步长（秒）：与帧率解耦，保证相同 `dt` 序列的确定性。
const FIXED_STEP: f32 = 1.0 / 120.0;
/// 单帧最大推进时长（秒），防止长时间挂起后补帧螺旋。
const MAX_FRAME_DT: f32 = 0.25;
/// 单帧最多执行的固定步数。
const MAX_STEPS_PER_FRAME: usize = 32;

/// 粒子系统的错误类型。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParticleError {
    /// 配置项非法（负速率、零寿命、空渐变等）。
    InvalidConfig(&'static str),
    /// 目标缓冲尺寸非法（0 或溢出）。
    InvalidSize,
    /// 像素长度与宽高 × 4 不符。
    InvalidPixelLength {
        /// 期望的 RGBA8 字节数。
        expected: usize,
        /// 实际字节数。
        actual: usize,
    },
    /// 精灵批光栅化或几何错误。
    Sprite(SpriteError),
    /// 上传离屏纹理失败（需 `gpu` feature）。
    #[cfg(feature = "gpu")]
    Gpu(String),
}

impl fmt::Display for ParticleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(reason) => write!(f, "粒子配置非法：{reason}"),
            Self::InvalidSize => write!(f, "粒子目标缓冲尺寸非法"),
            Self::InvalidPixelLength { expected, actual } => {
                write!(f, "RGBA8 像素长度不符：期望 {expected}，实际 {actual}")
            }
            Self::Sprite(err) => write!(f, "粒子精灵批错误：{err}"),
            #[cfg(feature = "gpu")]
            Self::Gpu(message) => write!(f, "上传粒子离屏纹理失败：{message}"),
        }
    }
}

impl Error for ParticleError {}

impl From<SpriteError> for ParticleError {
    fn from(err: SpriteError) -> Self {
        Self::Sprite(err)
    }
}

/// 发射器出生点分布（相对 [`ParticleConfig::origin`] 的局部坐标）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum EmitterShape {
    /// 单点发射。
    #[default]
    Point,
    /// 圆盘内均匀发射。
    Disk {
        /// 圆盘半径（>= 0）。
        radius: f32,
    },
    /// 圆环上均匀发射（按面积加权）。
    Ring {
        /// 内半径（>= 0）。
        inner: f32,
        /// 外半径（>= `inner`）。
        outer: f32,
    },
    /// 矩形内均匀发射。
    Box {
        /// 宽度（>= 0）。
        width: f32,
        /// 高度（>= 0）。
        height: f32,
    },
    /// 水平线段上均匀发射（长度沿 x 轴）。
    Line {
        /// 线段长度（>= 0）。
        length: f32,
    },
}

impl EmitterShape {
    /// 用两个 `[0, 1)` 均匀随机数采样局部出生位置。
    ///
    /// 采样是纯函数，便于单测验证形状边界与可复现性。
    pub fn sample(&self, random: [f32; 2]) -> [f32; 2] {
        let u = random[0].clamp(0.0, 1.0);
        let v = random[1].clamp(0.0, 1.0);
        match *self {
            Self::Point => [0.0, 0.0],
            Self::Disk { radius } => {
                let angle = u * std::f32::consts::TAU;
                let r = radius * v.sqrt();
                [r * angle.cos(), r * angle.sin()]
            }
            Self::Ring { inner, outer } => {
                let angle = u * std::f32::consts::TAU;
                let r2 = inner * inner + (outer * outer - inner * inner) * v;
                let r = r2.max(0.0).sqrt();
                [r * angle.cos(), r * angle.sin()]
            }
            Self::Box { width, height } => [(u - 0.5) * width, (v - 0.5) * height],
            Self::Line { length } => [(u - 0.5) * length, 0.0],
        }
    }

    /// 校验几何参数是否有限且非负。
    fn validate(&self) -> Result<(), ParticleError> {
        let ok = match *self {
            Self::Point => true,
            Self::Disk { radius } => radius.is_finite() && radius >= 0.0,
            Self::Ring { inner, outer } => {
                inner.is_finite() && outer.is_finite() && inner >= 0.0 && outer >= inner
            }
            Self::Box { width, height } => {
                width.is_finite() && height.is_finite() && width >= 0.0 && height >= 0.0
            }
            Self::Line { length } => length.is_finite() && length >= 0.0,
        };
        if ok {
            Ok(())
        } else {
            Err(ParticleError::InvalidConfig("发射器形状参数非法"))
        }
    }
}

/// 作用于粒子的力场。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Force {
    /// 恒定加速度（屏幕坐标系，y 向下为正）。
    Gravity([f32; 2]),
    /// 与速度成正比的线性阻尼（系数单位 1/s，非负）。
    Drag(f32),
    /// 径向力：正为排斥、负为吸引，在 `radius` 内线性衰减至 0。
    Radial {
        /// 力场中心（世界坐标）。
        center: [f32; 2],
        /// 中心处加速度强度。
        strength: f32,
        /// 作用半径（> 0）。
        radius: f32,
    },
    /// 涡旋切向力：在 `radius` 内线性衰减至 0。
    Vortex {
        /// 涡旋中心（世界坐标）。
        center: [f32; 2],
        /// 中心处切向加速度强度（正为顺时针）。
        strength: f32,
        /// 作用半径（> 0）。
        radius: f32,
    },
}

impl Force {
    /// 计算该力场在给定位置与速度下产生的加速度。
    fn acceleration(&self, position: [f32; 2], velocity: [f32; 2]) -> [f32; 2] {
        match *self {
            Self::Gravity(g) => g,
            Self::Drag(k) => [-k * velocity[0], -k * velocity[1]],
            Self::Radial {
                center,
                strength,
                radius,
            } => {
                let dx = position[0] - center[0];
                let dy = position[1] - center[1];
                let dist = (dx * dx + dy * dy).sqrt();
                if dist < 1e-4 || dist >= radius {
                    return [0.0, 0.0];
                }
                let mag = strength * (1.0 - dist / radius);
                [dx / dist * mag, dy / dist * mag]
            }
            Self::Vortex {
                center,
                strength,
                radius,
            } => {
                let dx = position[0] - center[0];
                let dy = position[1] - center[1];
                let dist = (dx * dx + dy * dy).sqrt();
                if dist < 1e-4 || dist >= radius {
                    return [0.0, 0.0];
                }
                let mag = strength * (1.0 - dist / radius);
                [-dy / dist * mag, dx / dist * mag]
            }
        }
    }

    /// 校验力场参数是否有限且免于除零。
    fn validate(&self) -> Result<(), ParticleError> {
        let ok = match *self {
            Self::Gravity(g) => g[0].is_finite() && g[1].is_finite(),
            Self::Drag(k) => k.is_finite() && k >= 0.0,
            Self::Radial {
                center,
                strength,
                radius,
            }
            | Self::Vortex {
                center,
                strength,
                radius,
            } => {
                center[0].is_finite()
                    && center[1].is_finite()
                    && strength.is_finite()
                    && radius.is_finite()
                    && radius > 0.0
            }
        };
        if ok {
            Ok(())
        } else {
            Err(ParticleError::InvalidConfig("力场参数非法"))
        }
    }
}

/// 粒子世界空间边界与反弹系数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldBounds {
    /// 左上角（世界坐标）。
    pub min: [f32; 2],
    /// 右下角（世界坐标）。
    pub max: [f32; 2],
    /// 碰撞恢复系数 `0..=1`（1 为完全弹性，0 为完全吸收）。
    pub restitution: f32,
}

impl WorldBounds {
    /// 创建边界；要求 `min < max` 且恢复系数在 `0..=1`。
    pub fn new(min: [f32; 2], max: [f32; 2], restitution: f32) -> Result<Self, ParticleError> {
        if !min[0].is_finite()
            || !min[1].is_finite()
            || !max[0].is_finite()
            || !max[1].is_finite()
            || min[0] >= max[0]
            || min[1] >= max[1]
            || !restitution.is_finite()
            || !(0.0..=1.0).contains(&restitution)
        {
            return Err(ParticleError::InvalidConfig("世界边界参数非法"));
        }
        Ok(Self {
            min,
            max,
            restitution,
        })
    }
}

/// 按生命周期归一时间 `0..=1` 插值的 RGBA8 颜色渐变。
#[derive(Clone, Debug, PartialEq)]
pub struct ColorRamp {
    stops: Vec<(f32, [u8; 4])>,
}

impl Default for ColorRamp {
    fn default() -> Self {
        Self::two([255, 255, 255, 255], [255, 255, 255, 0])
    }
}

impl ColorRamp {
    /// 从若干 `(归一时间, RGBA8)` 停止点创建渐变；自动按时间升序排列。
    pub fn new(stops: impl IntoIterator<Item = (f32, [u8; 4])>) -> Result<Self, ParticleError> {
        let mut stops: Vec<(f32, [u8; 4])> = stops.into_iter().collect();
        if stops.is_empty() {
            return Err(ParticleError::InvalidConfig("颜色渐变至少需要 1 个停止点"));
        }
        if stops
            .iter()
            .any(|(t, _)| !t.is_finite() || !(0.0..=1.0).contains(t))
        {
            return Err(ParticleError::InvalidConfig("颜色渐变停止点超出 0..=1"));
        }
        stops.sort_by(|a, b| a.0.total_cmp(&b.0));
        Ok(Self { stops })
    }

    /// 从起点与终点颜色创建两段渐变（线性插值）。
    pub fn two(start: [u8; 4], end: [u8; 4]) -> Self {
        Self {
            stops: vec![(0.0, start), (1.0, end)],
        }
    }

    /// 采样归一时间 `t` 对应的 RGBA8 颜色。
    pub fn sample(&self, t: f32) -> [u8; 4] {
        let t = t.clamp(0.0, 1.0);
        if t <= self.stops[0].0 {
            return self.stops[0].1;
        }
        let last = self.stops.len() - 1;
        if t >= self.stops[last].0 {
            return self.stops[last].1;
        }
        for i in 0..last {
            let (t0, c0) = self.stops[i];
            let (t1, c1) = self.stops[i + 1];
            if t <= t1 {
                let span = t1 - t0;
                let f = if span > 1e-6 {
                    ((t - t0) / span).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                return std::array::from_fn(|c| {
                    (c0[c] as f32 + (c1[c] as f32 - c0[c] as f32) * f)
                        .round()
                        .clamp(0.0, 255.0) as u8
                });
            }
        }
        self.stops[last].1
    }
}

/// 发射器与粒子模拟参数。
///
/// 所有时间单位为秒、距离单位为世界像素、角度单位为弧度（屏幕坐标系顺时针为正）。
#[derive(Clone, Debug, PartialEq)]
pub struct ParticleConfig {
    /// 出生点分布。
    pub shape: EmitterShape,
    /// 发射器世界坐标原点。
    pub origin: [f32; 2],
    /// 连续发射速率（个/秒，0 表示仅手动触发）。
    pub rate: f32,
    /// 同时存活的粒子上限。
    pub capacity: usize,
    /// 粒子寿命范围 `(最小, 最大)`。
    pub lifetime: (f32, f32),
    /// 初速度大小范围 `(最小, 最大)`。
    pub speed: (f32, f32),
    /// 初速度方向范围 `(最小弧度, 最大弧度)`。
    pub direction: (f32, f32),
    /// 粒子基础尺寸范围 `(最小, 最大)`。
    pub size: (f32, f32),
    /// 生命周期内尺寸缩放 `(起始倍率, 结束倍率)`。
    pub size_curve: (f32, f32),
    /// 初始旋转弧度范围 `(最小, 最大)`。
    pub rotation: (f32, f32),
    /// 角速度弧度/秒范围 `(最小, 最大)`。
    pub spin: (f32, f32),
    /// 生命周期颜色渐变。
    pub color: ColorRamp,
    /// 按顺序叠加的力场。
    pub forces: Vec<Force>,
    /// 可选世界边界（碰撞后反弹）。
    pub bounds: Option<WorldBounds>,
    /// 确定性随机数种子。
    pub seed: u64,
}

impl Default for ParticleConfig {
    fn default() -> Self {
        Self {
            shape: EmitterShape::Point,
            origin: [0.0, 0.0],
            rate: 60.0,
            capacity: 1024,
            lifetime: (0.5, 1.2),
            speed: (40.0, 120.0),
            direction: (-std::f32::consts::PI, std::f32::consts::PI),
            size: (6.0, 12.0),
            size_curve: (1.0, 0.25),
            rotation: (0.0, std::f32::consts::TAU),
            spin: (-2.0, 2.0),
            color: ColorRamp::default(),
            forces: Vec::new(),
            bounds: None,
            seed: 0x5EED_1234,
        }
    }
}

impl ParticleConfig {
    /// 校验参数是否可安全用于模拟。
    pub fn validate(&self) -> Result<(), ParticleError> {
        self.shape.validate()?;
        for force in &self.forces {
            force.validate()?;
        }
        if let Some(bounds) = self.bounds {
            WorldBounds::new(bounds.min, bounds.max, bounds.restitution)?;
        }
        let finite_pair = |(a, b): (f32, f32)| a.is_finite() && b.is_finite();
        let ordered_positive = |(a, b): (f32, f32)| a > 0.0 && b >= a;
        if !self.rate.is_finite() || self.rate < 0.0 {
            return Err(ParticleError::InvalidConfig("发射速率非法"));
        }
        if self.capacity == 0 {
            return Err(ParticleError::InvalidConfig("粒子容量必须大于 0"));
        }
        if !finite_pair(self.lifetime) || !ordered_positive(self.lifetime) {
            return Err(ParticleError::InvalidConfig("寿命范围非法"));
        }
        if !finite_pair(self.speed) || self.speed.0 < 0.0 || self.speed.1 < self.speed.0 {
            return Err(ParticleError::InvalidConfig("初速度范围非法"));
        }
        if !finite_pair(self.direction) || self.direction.0 > self.direction.1 {
            return Err(ParticleError::InvalidConfig("方向范围非法"));
        }
        if !finite_pair(self.size) || !ordered_positive(self.size) {
            return Err(ParticleError::InvalidConfig("尺寸范围非法"));
        }
        if !finite_pair(self.size_curve) || self.size_curve.0 < 0.0 || self.size_curve.1 < 0.0 {
            return Err(ParticleError::InvalidConfig("尺寸曲线非法"));
        }
        if !finite_pair(self.rotation) || self.rotation.0 > self.rotation.1 {
            return Err(ParticleError::InvalidConfig("初始旋转范围非法"));
        }
        if !finite_pair(self.spin) || self.spin.0 > self.spin.1 {
            return Err(ParticleError::InvalidConfig("角速度范围非法"));
        }
        if !self.origin[0].is_finite() || !self.origin[1].is_finite() {
            return Err(ParticleError::InvalidConfig("发射器原点非法"));
        }
        Ok(())
    }

    /// 设置出生点分布。
    pub fn shape(mut self, shape: EmitterShape) -> Self {
        self.shape = shape;
        self
    }

    /// 设置发射器世界原点。
    pub fn origin(mut self, x: f32, y: f32) -> Self {
        self.origin = [x, y];
        self
    }

    /// 设置连续发射速率（个/秒）。
    pub fn rate(mut self, rate: f32) -> Self {
        self.rate = rate;
        self
    }

    /// 设置存活粒子上限。
    pub fn capacity(mut self, capacity: usize) -> Self {
        self.capacity = capacity;
        self
    }

    /// 设置寿命范围（秒）。
    pub fn lifetime(mut self, min: f32, max: f32) -> Self {
        self.lifetime = (min, max);
        self
    }

    /// 设置初速度范围（世界像素/秒）。
    pub fn speed(mut self, min: f32, max: f32) -> Self {
        self.speed = (min, max);
        self
    }

    /// 设置初速度方向范围（弧度）。
    pub fn direction(mut self, min: f32, max: f32) -> Self {
        self.direction = (min, max);
        self
    }

    /// 设置基础尺寸范围（世界像素）。
    pub fn size(mut self, min: f32, max: f32) -> Self {
        self.size = (min, max);
        self
    }

    /// 设置生命周期尺寸缩放 `(起始倍率, 结束倍率)`。
    pub fn size_curve(mut self, start: f32, end: f32) -> Self {
        self.size_curve = (start, end);
        self
    }

    /// 设置初始旋转范围（弧度）。
    pub fn rotation(mut self, min: f32, max: f32) -> Self {
        self.rotation = (min, max);
        self
    }

    /// 设置角速度范围（弧度/秒）。
    pub fn spin(mut self, min: f32, max: f32) -> Self {
        self.spin = (min, max);
        self
    }

    /// 设置颜色渐变。
    pub fn color(mut self, color: ColorRamp) -> Self {
        self.color = color;
        self
    }

    /// 追加一个力场。
    pub fn force(mut self, force: Force) -> Self {
        self.forces.push(force);
        self
    }

    /// 设置世界边界。
    pub fn bounds(mut self, bounds: WorldBounds) -> Self {
        self.bounds = Some(bounds);
        self
    }

    /// 设置随机数种子。
    pub fn seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }
}

/// 单个存活粒子的模拟状态。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Particle {
    /// 世界空间位置。
    pub position: [f32; 2],
    /// 世界空间速度（像素/秒）。
    pub velocity: [f32; 2],
    /// 已存活时长（秒）。
    pub age: f32,
    /// 总寿命（秒）。
    pub lifetime: f32,
    /// 基础尺寸（像素，渲染时再乘生命周期缩放）。
    pub size: f32,
    /// 当前旋转弧度。
    pub rotation: f32,
    /// 角速度（弧度/秒）。
    pub angular_velocity: f32,
}

impl Particle {
    /// 生命周期归一进度 `age / lifetime`（`0..=1`）。
    pub fn progress(&self) -> f32 {
        if self.lifetime > 0.0 {
            (self.age / self.lifetime).clamp(0.0, 1.0)
        } else {
            1.0
        }
    }

    /// 按力场与边界推进一个固定步长。
    fn integrate(&mut self, dt: f32, forces: &[Force], bounds: Option<WorldBounds>) {
        let mut ax = 0.0;
        let mut ay = 0.0;
        for force in forces {
            let a = force.acceleration(self.position, self.velocity);
            ax += a[0];
            ay += a[1];
        }
        self.velocity[0] += ax * dt;
        self.velocity[1] += ay * dt;
        self.position[0] += self.velocity[0] * dt;
        self.position[1] += self.velocity[1] * dt;
        if let Some(bounds) = bounds {
            if self.position[0] < bounds.min[0] {
                self.position[0] = bounds.min[0];
                self.velocity[0] = self.velocity[0].abs() * bounds.restitution;
            } else if self.position[0] > bounds.max[0] {
                self.position[0] = bounds.max[0];
                self.velocity[0] = -self.velocity[0].abs() * bounds.restitution;
            }
            if self.position[1] < bounds.min[1] {
                self.position[1] = bounds.min[1];
                self.velocity[1] = self.velocity[1].abs() * bounds.restitution;
            } else if self.position[1] > bounds.max[1] {
                self.position[1] = bounds.max[1];
                self.velocity[1] = -self.velocity[1].abs() * bounds.restitution;
            }
        }
        self.rotation += self.angular_velocity * dt;
        self.age += dt;
    }
}

/// 与渲染后端无关的逐粒子实例数据（可直接转换为 [`Sprite`] 或送入 GPU 实例缓冲）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParticleInstance {
    /// 世界空间中心坐标。
    pub position: [f32; 2],
    /// 生命周期缩放后的宽高。
    pub size: [f32; 2],
    /// 当前旋转弧度。
    pub rotation: f32,
    /// 生命周期渐变后的 RGBA8 tint。
    pub tint: [u8; 4],
    /// 绘制层级（按发射顺序递增，稳定排序）。
    pub z: f32,
}

impl ParticleInstance {
    /// 用图集区域生成对应的精灵。
    pub fn to_sprite(&self, region: AtlasRegion) -> Sprite {
        Sprite::new(region)
            .position(self.position[0], self.position[1])
            .size(self.size[0], self.size[1])
            .rotation(self.rotation)
            .tint(self.tint)
            .z(self.z)
    }
}

/// 确定性 xorshift64 伪随机数发生器（仅在粒子模块内部使用）。
#[derive(Clone, Debug)]
struct ParticleRng {
    state: u64,
}

impl ParticleRng {
    /// 用种子初始化；0 种子替换为固定非零常量。
    fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    /// 产生下一个 64 位随机值。
    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    /// 产生 `[0, 1)` 的 24 位精度浮点值。
    fn next_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u64 << 24) as f32)
    }

    /// 产生 `[min, max)` 内的均匀随机值。
    fn range(&mut self, min: f32, max: f32) -> f32 {
        min + (max - min) * self.next_f32()
    }
}

/// 粒子系统状态机：配置、存活粒子、发射累加器与确定性 RNG。
#[derive(Clone, Debug)]
pub struct ParticleSystem {
    config: ParticleConfig,
    particles: Vec<Particle>,
    emission: f32,
    accumulator: f32,
    rng: ParticleRng,
    /// 上一个固定步长内实际发射的粒子数，由 `step` 汇总。
    spawned_last_tick: usize,
}

impl ParticleSystem {
    /// 创建并校验粒子系统。
    pub fn new(config: ParticleConfig) -> Result<Self, ParticleError> {
        config.validate()?;
        let rng = ParticleRng::new(config.seed);
        Ok(Self {
            config,
            particles: Vec::new(),
            emission: 0.0,
            accumulator: 0.0,
            rng,
            spawned_last_tick: 0,
        })
    }

    /// 只读配置引用。
    pub fn config(&self) -> &ParticleConfig {
        &self.config
    }

    /// 当前存活粒子数。
    pub fn len(&self) -> usize {
        self.particles.len()
    }

    /// 是否没有存活粒子。
    pub fn is_empty(&self) -> bool {
        self.particles.is_empty()
    }

    /// 存活粒子的只读切片。
    pub fn particles(&self) -> &[Particle] {
        &self.particles
    }

    /// 清空粒子与模拟累加器，并按配置种子重置 RNG。
    pub fn reset(&mut self) {
        self.particles.clear();
        self.emission = 0.0;
        self.accumulator = 0.0;
        self.spawned_last_tick = 0;
        self.rng = ParticleRng::new(self.config.seed);
    }

    /// 立即发射 `count` 个粒子，返回实际发射数（受 `capacity` 限制）。
    pub fn emit(&mut self, count: usize) -> usize {
        let mut spawned = 0;
        for _ in 0..count {
            if !self.spawn_one() {
                break;
            }
            spawned += 1;
        }
        spawned
    }

    /// 推进模拟 `dt` 秒，返回本帧新发射的粒子数。
    ///
    /// 内部按 `FIXED_STEP` 固定步长执行，与帧率解耦；`dt` 超过 0.25s 时截断，
    /// 防止后台恢复后一次性补帧过多。
    pub fn step(&mut self, dt: f32) -> usize {
        if !dt.is_finite() || dt <= 0.0 {
            return 0;
        }
        self.accumulator += dt.min(MAX_FRAME_DT);
        let mut spawned = 0;
        let mut steps = 0;
        while self.accumulator >= FIXED_STEP && steps < MAX_STEPS_PER_FRAME {
            self.tick(FIXED_STEP);
            spawned += self.spawned_last_tick;
            self.accumulator -= FIXED_STEP;
            steps += 1;
        }
        if steps == MAX_STEPS_PER_FRAME {
            // 达到单帧步数上限时丢弃多余累加，避免下一帧继续积压。
            self.accumulator = 0.0;
        }
        spawned
    }

    /// 生成一个粒子实例（供 `step` 内部调用）。
    fn spawn_one(&mut self) -> bool {
        if self.particles.len() >= self.config.capacity {
            return false;
        }
        let cfg = &self.config;
        let offset = cfg.shape.sample([self.rng.next_f32(), self.rng.next_f32()]);
        let angle = self.rng.range(cfg.direction.0, cfg.direction.1);
        let speed = self.rng.range(cfg.speed.0, cfg.speed.1);
        let lifetime = self.rng.range(cfg.lifetime.0, cfg.lifetime.1);
        let size = self.rng.range(cfg.size.0, cfg.size.1);
        let rotation = self.rng.range(cfg.rotation.0, cfg.rotation.1);
        let spin = self.rng.range(cfg.spin.0, cfg.spin.1);
        self.particles.push(Particle {
            position: [cfg.origin[0] + offset[0], cfg.origin[1] + offset[1]],
            velocity: [angle.cos() * speed, angle.sin() * speed],
            age: 0.0,
            lifetime,
            size,
            rotation,
            angular_velocity: spin,
        });
        true
    }

    /// 执行一个固定步长：先按速率补充发射，再积分与回收死亡粒子。
    fn tick(&mut self, dt: f32) {
        self.spawned_last_tick = 0;
        self.emission += self.config.rate * dt;
        while self.emission >= 1.0 {
            self.emission -= 1.0;
            if self.spawn_one() {
                self.spawned_last_tick += 1;
            } else {
                // 达到容量上限后不再累积待发射额度。
                self.emission = 0.0;
                break;
            }
        }
        let forces = &self.config.forces;
        let bounds = self.config.bounds;
        self.particles.retain_mut(|particle| {
            particle.integrate(dt, forces, bounds);
            particle.age < particle.lifetime
        });
    }

    /// 导出所有存活粒子的统一实例数据（按发射顺序稳定排列）。
    pub fn instances(&self, z_base: f32) -> Vec<ParticleInstance> {
        let cfg = &self.config;
        self.particles
            .iter()
            .enumerate()
            .map(|(index, particle)| {
                let t = particle.progress();
                let scale = cfg.size_curve.0 + (cfg.size_curve.1 - cfg.size_curve.0) * t;
                let size = particle.size * scale;
                ParticleInstance {
                    position: particle.position,
                    size: [size, size],
                    rotation: particle.rotation,
                    tint: cfg.color.sample(t),
                    z: z_base + index as f32 * 0.01,
                }
            })
            .collect()
    }

    /// 将全部存活粒子转为精灵并追加到目标 [`SpriteBatch`]，返回追加数量。
    pub fn fill_batch(&self, region: &AtlasRegion, batch: &mut SpriteBatch, z_base: f32) -> usize {
        let instances = self.instances(z_base);
        let count = instances.len();
        batch.extend(instances.iter().map(|instance| instance.to_sprite(*region)));
        count
    }
}

// 单元测试集中在文件末尾，避免夹在被测实现之间。
#[cfg(test)]
mod tests {
    use super::*;

    /// 固定 0 初速度、无随机性的确定性测试配置。
    fn quiet_config() -> ParticleConfig {
        ParticleConfig::default()
            .rate(0.0)
            .speed(0.0, 0.0)
            .rotation(0.0, 0.0)
            .spin(0.0, 0.0)
            .size(10.0, 10.0)
            .lifetime(1.0, 1.0)
    }

    #[test]
    fn emitter_shapes_stay_within_bounds() {
        let disk = EmitterShape::Disk { radius: 5.0 };
        for i in 0..32 {
            let p = disk.sample([i as f32 / 32.0, 0.75]);
            assert!((p[0] * p[0] + p[1] * p[1]).sqrt() <= 5.0001);
        }
        let ring = EmitterShape::Ring {
            inner: 3.0,
            outer: 6.0,
        };
        for i in 0..32 {
            let p = ring.sample([i as f32 / 32.0, 0.4]);
            let dist = (p[0] * p[0] + p[1] * p[1]).sqrt();
            assert!((3.0..=6.0).contains(&dist), "环上半径越界：{dist}");
        }
        let box_shape = EmitterShape::Box {
            width: 4.0,
            height: 8.0,
        };
        let p = box_shape.sample([0.0, 1.0]);
        assert!((p[0] + 2.0).abs() < 1e-5 && (p[1] - 4.0).abs() < 1e-5);
        assert_eq!(
            EmitterShape::Line { length: 10.0 }.sample([0.25, 0.9]),
            [-2.5, 0.0]
        );
    }

    #[test]
    fn color_ramp_interpolates_and_sorts_stops() {
        let ramp = ColorRamp::new([
            (1.0, [0, 0, 0, 0]),
            (0.0, [255, 0, 0, 255]),
            (0.5, [0, 255, 0, 128]),
        ])
        .unwrap();
        assert_eq!(ramp.sample(0.0), [255, 0, 0, 255]);
        assert_eq!(ramp.sample(0.5), [0, 255, 0, 128]);
        assert_eq!(ramp.sample(1.0), [0, 0, 0, 0]);
        assert_eq!(ramp.sample(0.25), [128, 128, 0, 192]);
        assert_eq!(ramp.sample(-1.0), [255, 0, 0, 255]);
        assert_eq!(
            ColorRamp::new([]).unwrap_err(),
            ParticleError::InvalidConfig("颜色渐变至少需要 1 个停止点")
        );
    }

    #[test]
    fn config_rejects_invalid_parameters() {
        assert!(matches!(
            ParticleSystem::new(ParticleConfig::default().rate(-1.0)),
            Err(ParticleError::InvalidConfig(_))
        ));
        assert!(matches!(
            ParticleSystem::new(ParticleConfig::default().capacity(0)),
            Err(ParticleError::InvalidConfig(_))
        ));
        assert!(matches!(
            ParticleSystem::new(ParticleConfig::default().lifetime(1.0, 0.5)),
            Err(ParticleError::InvalidConfig(_))
        ));
        assert!(matches!(
            ParticleSystem::new(ParticleConfig::default().shape(EmitterShape::Ring {
                inner: 4.0,
                outer: 2.0,
            })),
            Err(ParticleError::InvalidConfig(_))
        ));
        assert!(matches!(
            ParticleSystem::new(ParticleConfig::default().force(Force::Drag(-0.5))),
            Err(ParticleError::InvalidConfig(_))
        ));
        assert!(WorldBounds::new([0.0, 0.0], [0.0, 10.0], 0.5).is_err());
    }

    #[test]
    fn gravity_drag_and_bounds_bounce_particle() {
        let bounds = WorldBounds::new([0.0, 0.0], [100.0, 100.0], 0.5).unwrap();
        let config = quiet_config()
            .lifetime(3.0, 3.0)
            .force(Force::Gravity([0.0, 200.0]))
            .bounds(bounds);
        let mut system = ParticleSystem::new(config).unwrap();
        assert_eq!(system.emit(1), 1);
        // 约 1.0 秒后下落到 y=100 边界并反弹，速度反向且按恢复系数衰减。
        // 单帧最多推进 0.25s，分多帧推进到 1.25s。
        for _ in 0..5 {
            system.step(0.25);
        }
        assert_eq!(system.len(), 1);
        let p = system.particles()[0];
        assert!(p.position[1] <= 100.0, "不得穿出下边界：{}", p.position[1]);
        assert!(p.velocity[1] < 0.0, "触底后应向上反弹：{}", p.velocity[1]);

        let mut drag_system = ParticleSystem::new(
            quiet_config()
                .speed(100.0, 100.0)
                .direction(0.0, 0.0)
                .force(Force::Drag(4.0)),
        )
        .unwrap();
        drag_system.emit(1);
        drag_system.step(0.1);
        let vx = drag_system.particles()[0].velocity[0];
        assert!(vx > 0.0 && vx < 100.0, "阻尼后应减速但保持正向：{vx}");
    }

    #[test]
    fn radial_and_vortex_forces_accelerate_expected_direction() {
        let radial = Force::Radial {
            center: [0.0, 0.0],
            strength: 100.0,
            radius: 50.0,
        };
        assert!(radial.acceleration([10.0, 0.0], [0.0, 0.0])[0] > 0.0);
        assert_eq!(radial.acceleration([60.0, 0.0], [0.0, 0.0]), [0.0, 0.0]);
        let vortex = Force::Vortex {
            center: [0.0, 0.0],
            strength: 100.0,
            radius: 50.0,
        };
        let a = vortex.acceleration([10.0, 0.0], [0.0, 0.0]);
        assert!(
            a[1] > 0.0 && a[0].abs() < 1e-5,
            "顺时针涡旋应产生 +y 切向力：{a:?}"
        );
    }

    #[test]
    fn fixed_step_simulation_is_deterministic_and_recycles_particles() {
        let config = ParticleConfig::default()
            .rate(80.0)
            .capacity(64)
            .lifetime(0.25, 0.35)
            .seed(42);
        let mut a = ParticleSystem::new(config.clone()).unwrap();
        let mut b = ParticleSystem::new(config).unwrap();
        // 不同帧切分方式应得到完全一致的固定步长模拟结果。
        for _ in 0..6 {
            a.step(1.0 / 60.0);
            b.step(0.5 / 60.0);
            b.step(0.5 / 60.0);
        }
        assert_eq!(a.particles(), b.particles());
        assert_eq!(a.instances(0.0), b.instances(0.0));
        assert!(a.len() <= 64);
        // 超过最大寿命 + 停止发射后应全部回收（单帧最多推进 0.25s，分两帧）。
        a.config.rate = 0.0;
        a.step(0.25);
        a.step(0.25);
        assert!(a.is_empty());
        a.reset();
        assert!(a.is_empty());
        assert_eq!(a.emit(100), 64, "手动发射同样受容量限制");
    }

    #[test]
    fn instances_apply_lifetime_curve_ramp_and_z_order() {
        let config = quiet_config()
            .size(20.0, 20.0)
            .size_curve(1.0, 0.0)
            .color(ColorRamp::two([200, 100, 50, 255], [0, 0, 0, 0]));
        let mut system = ParticleSystem::new(config).unwrap();
        system.emit(2);
        system.step(0.25);
        system.step(0.25);
        let instances = system.instances(3.0);
        assert_eq!(instances.len(), 2);
        // 固定步长推进 0.5 ± 1/120 秒，尺寸与颜色按生命周期线性插值。
        assert!(
            (instances[0].size[0] - 10.0).abs() < 1.0,
            "{:?}",
            instances[0].size
        );
        assert!(
            (instances[0].tint[0] as i32 - 100).abs() < 10,
            "{:?}",
            instances[0].tint
        );
        assert!(instances[0].z < instances[1].z);
        let sprite = instances[0].to_sprite(AtlasRegion {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
        });
        assert_eq!(sprite.size, instances[0].size);
        assert_eq!(sprite.tint, instances[0].tint);
        assert_eq!(sprite.z, instances[0].z);

        let mut batch = SpriteBatch::new(16, 16);
        assert_eq!(
            system.fill_batch(
                &AtlasRegion {
                    x: 0,
                    y: 0,
                    width: 8,
                    height: 8,
                },
                &mut batch,
                0.0,
            ),
            2
        );
        assert_eq!(batch.len(), 2);
    }
}
