//! 相机控制：死区跟随、指数平滑、视口边界钳制、确定性震屏与视差层。
//!
//! 与 [`crate::sprite::Camera2D`] 正交变换和 [`crate::rng::DeterministicRng`] 配合：
//! 在固定步长模拟中调用 [`CameraController::update`]，渲染时读取 [`CameraController::camera`]
//! 或 [`CameraController::parallax_camera`]，不引入帧率相关的随机性。

use crate::rng::DeterministicRng;
use crate::sprite::Camera2D;

/// 震屏状态（衰减中的确定性随机偏移）。
#[derive(Clone, Copy, Debug, PartialEq)]
struct ShakeState {
    amplitude: f32,
    remaining: f32,
    total: f32,
    offset: [f32; 2],
}

/// 二维相机控制器。
#[derive(Clone, Debug, PartialEq)]
pub struct CameraController {
    camera: Camera2D,
    target: [f32; 2],
    deadzone: [f32; 2],
    smoothing: f32,
    zoom_target: f32,
    zoom_smoothing: f32,
    bounds: Option<[f32; 4]>,
    viewport: [f32; 2],
    shake: Option<ShakeState>,
}

impl CameraController {
    /// 以给定正交相机创建控制器。
    pub fn new(camera: Camera2D) -> Self {
        let zoom = camera.zoom;
        Self {
            camera,
            target: camera.center,
            deadzone: [0.0, 0.0],
            smoothing: 0.0,
            zoom_target: zoom,
            zoom_smoothing: 0.0,
            bounds: None,
            viewport: [0.0, 0.0],
            shake: None,
        }
    }

    /// 设置跟随目标（世界坐标）。
    pub fn with_target(mut self, target: [f32; 2]) -> Self {
        self.target = target;
        self
    }

    /// 设置跟随死区半宽高（像素）：目标在死区内时相机保持不动。
    pub fn with_deadzone(mut self, half_x: f32, half_y: f32) -> Self {
        self.deadzone = [half_x.abs(), half_y.abs()];
        self
    }

    /// 设置位置平滑系数（每秒指数收敛速率；0 表示瞬时跟随）。
    pub fn with_smoothing(mut self, smoothing: f32) -> Self {
        self.smoothing = smoothing.max(0.0);
        self
    }

    /// 设置目标缩放与缩放平滑系数（每秒指数收敛速率；0 表示瞬时切换）。
    pub fn with_zoom(mut self, zoom: f32, smoothing: f32) -> Self {
        self.zoom_target = zoom.clamp(0.01, 100.0);
        self.zoom_smoothing = smoothing.max(0.0);
        self
    }

    /// 设置相机中心允许活动的世界范围 `[min_x, min_y, max_x, max_y]`。
    pub fn with_bounds(mut self, bounds: [f32; 4]) -> Self {
        self.bounds = Some(bounds);
        self
    }

    /// 设置渲染视口尺寸，用于把相机中心钳制在边界内。
    pub fn with_viewport(mut self, width: f32, height: f32) -> Self {
        self.viewport = [width.max(0.0), height.max(0.0)];
        self
    }

    /// 当前基础相机（不含震屏偏移）。
    pub fn base_camera(&self) -> Camera2D {
        self.camera
    }

    /// 渲染用相机（含震屏偏移）。
    pub fn camera(&self) -> Camera2D {
        let offset = self.shake.map_or([0.0, 0.0], |shake| shake.offset);
        Camera2D {
            center: [
                self.camera.center[0] + offset[0],
                self.camera.center[1] + offset[1],
            ],
            zoom: self.camera.zoom,
            rotation: self.camera.rotation,
        }
    }

    /// 视差层相机：`factor = 0` 固定世界原点（远景），`1` 与主相机一致。
    pub fn parallax_camera(&self, factor: f32) -> Camera2D {
        let base = self.camera();
        Camera2D {
            center: [base.center[0] * factor, base.center[1] * factor],
            zoom: base.zoom,
            rotation: base.rotation,
        }
    }

    /// 当前跟随目标。
    pub fn target(&self) -> [f32; 2] {
        self.target
    }

    /// 是否正在震屏。
    pub fn is_shaking(&self) -> bool {
        self.shake.is_some()
    }

    /// 触发一次确定性震屏：`amplitude` 为初始最大像素偏移，`duration` 为秒。
    pub fn shake(&mut self, amplitude: f32, duration: f32) {
        let amplitude = amplitude.abs();
        let duration = duration.max(0.0);
        if amplitude <= 0.0 || duration <= 0.0 {
            self.shake = None;
            return;
        }
        self.shake = Some(ShakeState {
            amplitude,
            remaining: duration,
            total: duration,
            offset: [0.0, 0.0],
        });
    }

    /// 立即停止震屏。
    pub fn stop_shake(&mut self) {
        self.shake = None;
    }

    /// 推进一步固定步长模拟：死区跟随、平滑、缩放与震屏衰减。
    pub fn update(&mut self, dt: f32, rng: &mut DeterministicRng) {
        let dt = if dt.is_finite() && dt > 0.0 { dt } else { 0.0 };
        let factor = if self.smoothing <= 0.0 || dt <= 0.0 {
            1.0
        } else {
            1.0 - (-self.smoothing * dt).exp()
        };
        let desired = self.desired_center();
        self.camera.center = [
            self.camera.center[0] + (desired[0] - self.camera.center[0]) * factor,
            self.camera.center[1] + (desired[1] - self.camera.center[1]) * factor,
        ];
        self.clamp_center();

        let zoom_factor = if self.zoom_smoothing <= 0.0 || dt <= 0.0 {
            1.0
        } else {
            1.0 - (-self.zoom_smoothing * dt).exp()
        };
        self.camera.zoom = (self.camera.zoom + (self.zoom_target - self.camera.zoom) * zoom_factor)
            .clamp(0.01, 100.0);

        if let Some(shake) = &mut self.shake {
            shake.remaining -= dt;
            if shake.remaining <= 0.0 {
                self.shake = None;
            } else {
                let decay = shake.remaining / shake.total.max(1e-6);
                let amplitude = shake.amplitude * decay;
                shake.offset = [
                    rng.range(-amplitude, amplitude),
                    rng.range(-amplitude, amplitude),
                ];
            }
        }
    }

    /// 按死区规则计算期望中心。
    fn desired_center(&self) -> [f32; 2] {
        let dx = self.target[0] - self.camera.center[0];
        let dy = self.target[1] - self.camera.center[1];
        let x = if dx > self.deadzone[0] {
            self.target[0] - self.deadzone[0]
        } else if dx < -self.deadzone[0] {
            self.target[0] + self.deadzone[0]
        } else {
            self.camera.center[0]
        };
        let y = if dy > self.deadzone[1] {
            self.target[1] - self.deadzone[1]
        } else if dy < -self.deadzone[1] {
            self.target[1] + self.deadzone[1]
        } else {
            self.camera.center[1]
        };
        [x, y]
    }

    /// 将相机中心钳制在边界内，保证视口不越界（地图小于视口时居中）。
    fn clamp_center(&mut self) {
        let Some([min_x, min_y, max_x, max_y]) = self.bounds else {
            return;
        };
        if self.viewport[0] <= 0.0 || self.viewport[1] <= 0.0 {
            return;
        }
        let half_w = self.viewport[0] / (2.0 * self.camera.zoom);
        let half_h = self.viewport[1] / (2.0 * self.camera.zoom);
        let lo_x = min_x + half_w;
        let hi_x = max_x - half_w;
        let lo_y = min_y + half_h;
        let hi_y = max_y - half_h;
        self.camera.center[0] = if lo_x <= hi_x {
            self.camera.center[0].clamp(lo_x, hi_x)
        } else {
            (min_x + max_x) * 0.5
        };
        self.camera.center[1] = if lo_y <= hi_y {
            self.camera.center[1].clamp(lo_y, hi_y)
        } else {
            (min_y + max_y) * 0.5
        };
    }

    /// 当前相机视野覆盖的世界 AABB `[min_x, min_y, max_x, max_y]`（忽略旋转）。
    pub fn view_bounds(&self, viewport: [f32; 2]) -> [f32; 4] {
        let camera = self.camera();
        let half_w = viewport[0] / (2.0 * camera.zoom);
        let half_h = viewport[1] / (2.0 * camera.zoom);
        [
            camera.center[0] - half_w,
            camera.center[1] - half_h,
            camera.center[0] + half_w,
            camera.center[1] + half_h,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadzone_keeps_camera_still_until_target_exits() {
        let mut camera = CameraController::new(Camera2D::default()).with_deadzone(10.0, 5.0);
        let mut rng = DeterministicRng::new(1);
        camera.update(1.0 / 60.0, &mut rng);
        assert_eq!(camera.camera().center, [0.0, 0.0]);

        camera = camera.with_target([8.0, 4.0]);
        camera.update(1.0 / 60.0, &mut rng);
        assert_eq!(camera.camera().center, [0.0, 0.0]);

        camera = camera.with_target([30.0, 0.0]);
        camera.update(1.0 / 60.0, &mut rng);
        assert_eq!(camera.camera().center, [20.0, 0.0]);
    }

    #[test]
    fn smoothing_converges_and_bounds_clamp_center() {
        let mut camera = CameraController::new(Camera2D::default())
            .with_target([100.0, 100.0])
            .with_smoothing(10.0)
            .with_bounds([0.0, 0.0, 200.0, 200.0])
            .with_viewport(100.0, 100.0);
        let mut rng = DeterministicRng::new(2);
        camera.update(0.1, &mut rng);
        let first = camera.camera().center[0];
        assert!(first > 0.0 && first < 100.0);
        for _ in 0..80 {
            camera.update(0.1, &mut rng);
        }
        assert!((camera.camera().center[0] - 100.0).abs() < 1e-3);
        assert_eq!(
            camera.view_bounds([100.0, 100.0]),
            [50.0, 50.0, 150.0, 150.0]
        );

        // 目标越界时中心被钳制到 [50, 150]，视口不会露出地图外区域。
        camera = camera.with_target([300.0, -50.0]);
        for _ in 0..80 {
            camera.update(0.1, &mut rng);
        }
        assert_eq!(camera.camera().center, [150.0, 50.0]);
    }

    #[test]
    fn shake_is_deterministic_and_decays_to_zero() {
        let mut a = CameraController::new(Camera2D::default());
        let mut b = CameraController::new(Camera2D::default());
        a.shake(10.0, 0.5);
        b.shake(10.0, 0.5);
        let mut rng_a = DeterministicRng::new(99);
        let mut rng_b = DeterministicRng::new(99);
        let mut samples = Vec::new();
        for _ in 0..40 {
            a.update(1.0 / 60.0, &mut rng_a);
            b.update(1.0 / 60.0, &mut rng_b);
            assert_eq!(a.camera(), b.camera());
            samples.push(a.camera().center);
        }
        assert!(samples.iter().any(|p| p[0].abs() > 0.1 || p[1].abs() > 0.1));
        assert!(!a.is_shaking());
        assert_eq!(a.camera().center, [0.0, 0.0]);
    }

    #[test]
    fn zoom_and_parallax_layers_are_independent() {
        let mut camera = CameraController::new(Camera2D::default())
            .with_target([80.0, 40.0])
            .with_zoom(2.0, 0.0);
        let mut rng = DeterministicRng::new(3);
        camera.update(1.0 / 60.0, &mut rng);
        assert_eq!(camera.camera().zoom, 2.0);
        assert_eq!(camera.parallax_camera(0.0).center, [0.0, 0.0]);
        assert_eq!(camera.parallax_camera(0.5).center, [40.0, 20.0]);
        assert_eq!(camera.parallax_camera(1.0).center, [80.0, 40.0]);
        assert_eq!(
            camera.view_bounds([200.0, 100.0]),
            [30.0, 15.0, 130.0, 65.0]
        );
    }
}
