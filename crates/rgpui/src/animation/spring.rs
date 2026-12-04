use std::time::Duration;

/// 弹簧物理模拟（值驱动动画原语）。
///
/// 核心 `crate::Animation` 是时间驱动的（0~1 进度），而弹簧是**值驱动**的：
/// 通过刚度、阻尼、质量三参数模拟真实的回弹运动，适合按钮按压、面板展开、
/// 卡片拖拽等需要惯性回弹的手感。
///
/// 本类型为纯 Rust 实现、不依赖任何 UI 类型，必要时可自由抽出为独立库。
///
/// 推进使用阻尼振子的**解析解**而非逐帧欧拉积分：同一时刻的采样与帧率无关，
/// 迟到的帧是时间缺口而不是速度跳变；重定向目标时保留当前位置与速度，
/// 因此可以在动画中途打断而不出现突变（借鉴 rune-motion 的解析轨道设计）。
#[derive(Clone, Debug)]
pub struct Spring {
    /// 当前位置。
    pub position: f32,
    /// 当前速度。
    pub velocity: f32,
    /// 目标位置。
    pub target: f32,
    /// 刚度（越大回弹越快）。
    stiffness: f32,
    /// 阻尼（越大越不易振荡）。
    damping: f32,
    /// 质量（越大运动越迟滞）。
    mass: f32,
    /// 静止判定阈值，位移与速度均小于该值时视为到位。
    rest_threshold: f32,
}

impl Default for Spring {
    fn default() -> Self {
        Self::gentle()
    }
}

/// 阻尼振子 `y'' + 2ζω y' + ω² y = 0` 的闭式解。
///
/// `y0` / `v0` 是相对目标的位移与速度，`omega > 0`，`zeta >= 0`。
/// 三种阻尼状态分别求解；`zeta ≈ 1` 时走临界阻尼分支，避免欠阻尼分支里
/// 阻尼频率趋零带来的相消误差。
fn sample_damped_oscillator(y0: f32, v0: f32, omega: f32, zeta: f32, t: f32) -> (f32, f32) {
    if zeta < 1.0 - 1e-4 {
        let decay_rate = zeta * omega;
        let damped_omega = omega * (1.0 - zeta * zeta).sqrt();
        let decay = (-decay_rate * t).exp();
        let cos = (damped_omega * t).cos();
        let sin = (damped_omega * t).sin();
        let b = (v0 + decay_rate * y0) / damped_omega;
        let y = decay * (y0 * cos + b * sin);
        let v = decay * (v0 * cos - (decay_rate * v0 + omega * omega * y0) / damped_omega * sin);
        (y, v)
    } else if zeta > 1.0 + 1e-4 {
        let root = omega * (zeta * zeta - 1.0).sqrt();
        let fast = -zeta * omega + root;
        let slow = -zeta * omega - root;
        let c_fast = (v0 - slow * y0) / (fast - slow);
        let c_slow = (fast * y0 - v0) / (fast - slow);
        let e_fast = (fast * t).exp();
        let e_slow = (slow * t).exp();
        (
            c_fast * e_fast + c_slow * e_slow,
            fast * c_fast * e_fast + slow * c_slow * e_slow,
        )
    } else {
        let decay = (-omega * t).exp();
        let b = v0 + omega * y0;
        (decay * (y0 + b * t), decay * (v0 - omega * b * t))
    }
}

impl Spring {
    /// 以指定参数创建弹簧。
    ///
    /// - `stiffness`：刚度，会被钳制到至少 0.1。
    /// - `damping`：阻尼，会被钳制到非负。
    /// - `mass`：质量，会被钳制到至少 0.01。
    pub fn new(stiffness: f32, damping: f32, mass: f32) -> Self {
        Self {
            position: 0.0,
            velocity: 0.0,
            target: 0.0,
            stiffness: stiffness.max(0.1),
            damping: damping.max(0.0),
            mass: mass.max(0.01),
            rest_threshold: 0.001,
        }
    }

    /// 柔和预设（标准回弹）。
    pub fn gentle() -> Self {
        Self::new(120.0, 14.0, 1.0)
    }

    /// 晃动预设（较强回弹）。
    pub fn wobbly() -> Self {
        Self::new(180.0, 12.0, 1.0)
    }

    /// 硬朗预设（快速到位，轻微回弹）。
    pub fn stiff() -> Self {
        Self::new(210.0, 20.0, 1.0)
    }

    /// 缓慢预设（平稳无振荡）。
    pub fn slow() -> Self {
        Self::new(280.0, 60.0, 1.0)
    }

    /// 敏捷预设（快速响应）。
    pub fn snappy() -> Self {
        Self::new(400.0, 30.0, 1.0)
    }

    /// 设置初始位置。
    pub fn with_position(mut self, position: f32) -> Self {
        self.position = position;
        self
    }

    /// 设置目标位置。
    pub fn with_target(mut self, target: f32) -> Self {
        self.target = target;
        self
    }

    /// 设置初始速度。
    pub fn with_velocity(mut self, velocity: f32) -> Self {
        self.velocity = velocity;
        self
    }

    /// 设置静止判定阈值，至少为 0.0001。
    pub fn with_rest_threshold(mut self, threshold: f32) -> Self {
        self.rest_threshold = threshold.max(0.0001);
        self
    }

    /// 更新目标位置（`retarget`）：当前位置与速度原样保留，
    /// 下一次 [`Self::tick`] 会从当前运动状态解析地奔向新目标。
    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    /// 更新当前位置。
    pub fn set_position(&mut self, position: f32) {
        self.position = position;
    }

    /// 施加一个瞬时速度冲量。
    pub fn impulse(&mut self, velocity: f32) {
        self.velocity += velocity;
    }

    /// 按时间步长推进弹簧模拟，返回是否仍在运动中（未到静止）。
    ///
    /// 直接求 `t + dt` 时刻的闭式解，不做子步进：60fps 与 240fps 推进相同
    /// 总时长得到相同结果，一次 100ms 的迟到帧等价于 50 次 2ms 的正常帧。
    /// 解析解在大 `dt` 下也不会发散，因此不再钳制步长。
    pub fn tick(&mut self, dt: f32) -> bool {
        if !dt.is_finite() || dt <= 0.0 || self.is_at_rest() {
            return !self.is_at_rest();
        }

        let omega = (self.stiffness / self.mass).sqrt();
        let zeta = self.damping / (2.0 * (self.stiffness * self.mass).sqrt());
        let (offset, velocity) =
            sample_damped_oscillator(self.position - self.target, self.velocity, omega, zeta, dt);

        self.position = self.target + offset;
        self.velocity = velocity;

        if self.is_at_rest() {
            self.position = self.target;
            self.velocity = 0.0;
            return false;
        }

        true
    }

    /// 按 `Duration` 推进弹簧模拟（等价于 `tick(dt.as_secs_f32())`）。
    pub fn tick_duration(&mut self, duration: Duration) -> bool {
        self.tick(duration.as_secs_f32())
    }

    /// 判断弹簧是否已静止。
    ///
    /// 位移阈值是 `rest_threshold`，速度阈值放宽到它的 10 倍（与 rune 的
    /// `Eps { pos, vel: pos * 10 }` 同口径）：视觉上到位由位移决定；若速度
    /// 卡在更严的阈值上，大坐标下的 f32 舍入会让极小位移无法再表示，
    /// 解析轨道收敛到一个非零速度不动点而永不静止。
    pub fn is_at_rest(&self) -> bool {
        self.velocity.abs() <= self.rest_threshold * 10.0
            && (self.position - self.target).abs() <= self.rest_threshold
    }

    /// 计算动画进度（0~1.5），用于把弹簧位置映射为渲染进度。
    ///
    /// 目标为 0 时进度为 1.0；进度超过 1.0 表示越过目标（回弹阶段）。
    pub fn progress(&self) -> f32 {
        if (self.target - self.position).abs() < self.rest_threshold {
            return 1.0;
        }
        let start = 0.0_f32;
        let total = self.target - start;
        if total.abs() < f32::EPSILON {
            return 1.0;
        }
        ((self.position - start) / total).clamp(0.0, 1.5)
    }

    /// 重置到初始状态（位置、速度归零）。
    pub fn reset(&mut self) {
        self.position = 0.0;
        self.velocity = 0.0;
    }

    /// 直接吸附到目标位置（瞬间到位，无动画）。
    pub fn snap_to_target(&mut self) {
        self.position = self.target;
        self.velocity = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 验证弹簧最终会稳定收敛到目标位置。
    #[test]
    fn test_spring_reaches_target() {
        let mut spring = Spring::gentle().with_target(100.0);
        // 模拟 2 秒（超过单步钳制，按步推进）
        for _ in 0..1000 {
            spring.tick(0.002);
        }
        assert!(spring.is_at_rest());
        assert!((spring.position - 100.0).abs() < 0.01);
    }

    /// 验证冲量会产生越位回弹（进度超过 1.0）。
    #[test]
    fn test_spring_impulse_overshoots() {
        let mut spring = Spring::stiff().with_target(50.0);
        spring.impulse(400.0);
        let mut max_progress = 0.0_f32;
        for _ in 0..600 {
            spring.tick(0.002);
            max_progress = max_progress.max(spring.progress());
        }
        // 冲量足够大时应越过目标再回弹
        assert!(max_progress > 1.0, "max_progress = {max_progress}");
    }

    /// 验证快照直接到位。
    #[test]
    fn test_snap_to_target() {
        let mut spring = Spring::gentle().with_target(42.0);
        spring.snap_to_target();
        assert!(spring.is_at_rest());
        assert_eq!(spring.position, 42.0);
    }

    /// 同一时刻的采样必须与帧率无关：60fps 与 240fps 推进 1 秒结果一致。
    #[test]
    fn test_frame_rate_independent_sampling() {
        let mut at_60 = Spring::gentle().with_target(100.0);
        for _ in 0..60 {
            at_60.tick(1.0 / 60.0);
        }
        let mut at_240 = Spring::gentle().with_target(100.0);
        for _ in 0..240 {
            at_240.tick(1.0 / 240.0);
        }

        assert!(
            (at_60.position - at_240.position).abs() < 1e-3,
            "60fps={} 240fps={}",
            at_60.position,
            at_240.position
        );
        assert!(
            (at_60.velocity - at_240.velocity).abs() < 1e-2,
            "60fps={} 240fps={}",
            at_60.velocity,
            at_240.velocity
        );
    }

    /// 迟到的帧是时间缺口，不是速度跳变：一次 200ms 等价于 100 次 2ms。
    #[test]
    fn test_late_frame_is_a_time_gap() {
        let mut late = Spring::gentle().with_target(100.0);
        late.tick(0.2);
        let mut stepped = Spring::gentle().with_target(100.0);
        for _ in 0..100 {
            stepped.tick(0.002);
        }

        assert!((late.position - stepped.position).abs() < 1e-3);
        assert!((late.velocity - stepped.velocity).abs() < 1e-2);
    }

    /// 中途改目标（retarget）必须保留当前位置与速度，否则打断动画会跳变。
    #[test]
    fn test_retarget_preserves_position_and_velocity() {
        let mut spring = Spring::gentle().with_target(100.0);
        spring.tick(0.05);
        let position = spring.position;
        let velocity = spring.velocity;
        assert!(velocity != 0.0, "前置条件：弹簧应仍在运动");

        spring.set_target(-50.0);

        assert_eq!(spring.position, position);
        assert_eq!(spring.velocity, velocity);
        // 重定向后仍应收敛到新目标。
        for _ in 0..1500 {
            spring.tick(0.002);
        }
        assert!((spring.position + 50.0).abs() < 0.01);
    }

    /// 欠阻尼 / 临界阻尼 / 过阻尼三种状态都要能闭式收敛。
    #[test]
    fn test_all_damping_regimes_converge() {
        // ζ ≈ 0.64 / 1.0 / 2.0；过阻尼的慢极点最晚收敛，给足 20 秒。
        for (index, spring) in [
            Spring::gentle(),
            Spring::new(100.0, 20.0, 1.0),
            Spring::new(100.0, 40.0, 1.0),
        ]
        .into_iter()
        .enumerate()
        {
            let mut spring = spring.with_target(80.0);
            for _ in 0..10_000 {
                spring.tick(0.002);
            }
            assert!(
                spring.is_at_rest(),
                "第 {index} 个阻尼状态未静止：position={} velocity={}",
                spring.position,
                spring.velocity
            );
            assert!((spring.position - 80.0).abs() < 0.01);
        }
    }
}
