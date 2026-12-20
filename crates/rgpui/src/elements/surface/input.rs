//! 外部视口的输入网关：把窗口坐标里的指针事件翻译成「表面局部物理像素」。
//!
//! 生产者（视频、3D、远端桌面、WebGL）只关心自己那块画面里的坐标：
//! - 局部坐标用**物理像素**，因为解码器 / GL 视口按物理尺寸算；
//! - 拖拽离开表面后仍要持续上报（`outside = true`），否则拖动旋转会在边界卡住；
//! - 单击 / 双击靠 `click_count` 表达，不要靠时间差自己猜；
//! - 滚轮统一成像素增量，行 / 页在这里归一，生产者不用记平台的单位差异。

use crate::{Bounds, DevicePixels, Pixels, Point, Size};

/// 指针事件的阶段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfacePointerPhase {
    /// 指针进入表面。
    Entered,
    /// 指针在表面内移动。
    Moved,
    /// 指针离开表面。
    Exited,
    /// 按下。
    Pressed,
    /// 抬起。
    Released,
    /// 滚轮。
    Wheel,
}

/// 表面内的一次指针事件。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfacePointerEvent {
    /// 表面局部坐标（物理像素），越界拖拽时可能为负或超过表面尺寸。
    pub position: Point<DevicePixels>,
    /// 事件阶段。
    pub phase: SurfacePointerPhase,
    /// 按键：0 左键 / 1 右键 / 2 中键；移动与滚轮为 `None`。
    pub button: Option<u8>,
    /// 连续点击次数：双击为 2，由窗口层给出，不在这里按时间差推断。
    pub click_count: u8,
    /// 滚轮增量（物理像素，正数向右 / 向下）。非滚轮事件为 0。
    pub scroll: Point<f32>,
    /// 指针是否已越出表面边界。
    pub outside: bool,
}

/// 窗口坐标 → 表面局部坐标。
#[derive(Clone, Copy, Debug)]
pub struct SurfaceInputMapper {
    bounds: Bounds<Pixels>,
    scale: f32,
}

impl SurfaceInputMapper {
    /// `bounds` 是元素在窗口里的边界（逻辑像素），`scale` 是窗口缩放因子。
    pub fn new(bounds: Bounds<Pixels>, scale: f32) -> Self {
        Self {
            bounds,
            scale: if scale > 0.0 { scale } else { 1.0 },
        }
    }

    /// 表面尺寸（物理像素）。
    pub fn local_size(&self) -> Size<DevicePixels> {
        Size::new(
            DevicePixels((self.bounds.size.width.as_f32() * self.scale).round() as i32),
            DevicePixels((self.bounds.size.height.as_f32() * self.scale).round() as i32),
        )
    }

    /// 窗口坐标 → 表面局部物理像素。不做裁剪：越界值原样保留。
    pub fn map(&self, window_position: Point<Pixels>) -> Point<DevicePixels> {
        let dx = window_position.x.as_f32() - self.bounds.origin.x.as_f32();
        let dy = window_position.y.as_f32() - self.bounds.origin.y.as_f32();
        Point::new(
            DevicePixels((dx * self.scale).round() as i32),
            DevicePixels((dy * self.scale).round() as i32),
        )
    }

    /// 指针是否落在表面内。
    pub fn contains(&self, window_position: Point<Pixels>) -> bool {
        let local = self.map(window_position);
        let size = self.local_size();
        local.x.0 >= 0 && local.y.0 >= 0 && local.x.0 < size.width.0 && local.y.0 < size.height.0
    }

    /// 组装一次事件。
    pub fn event(
        &self,
        phase: SurfacePointerPhase,
        window_position: Point<Pixels>,
        button: Option<u8>,
        click_count: u8,
        scroll: Point<f32>,
    ) -> SurfacePointerEvent {
        SurfacePointerEvent {
            position: self.map(window_position),
            phase,
            button,
            click_count,
            scroll,
            outside: !self.contains(window_position),
        }
    }
}

/// 滚轮增量的单位。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceScrollUnit {
    /// 已经是像素。
    Pixel,
    /// 行：按行高折算。
    Line,
    /// 页：按可视高度折算。
    Page,
}

impl SurfaceScrollUnit {
    /// 归一成像素增量。`line_height` / `page_height` 用逻辑像素，结果按 `scale` 放大。
    pub fn to_pixels(
        self,
        delta: Point<f32>,
        line_height: Pixels,
        page_height: Pixels,
        scale: f32,
    ) -> Point<f32> {
        let scale = if scale > 0.0 { scale } else { 1.0 };
        let factor = match self {
            SurfaceScrollUnit::Pixel => 1.0,
            SurfaceScrollUnit::Line => line_height.as_f32() * scale,
            SurfaceScrollUnit::Page => page_height.as_f32() * scale,
        };
        Point::new(delta.x * factor, delta.y * factor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bounds, px};

    fn mapper() -> SurfaceInputMapper {
        SurfaceInputMapper::new(
            bounds(
                Point::new(px(100.0), px(50.0)),
                Size::new(px(200.0), px(100.0)),
            ),
            2.0,
        )
    }

    #[test]
    fn maps_window_coords_to_local_device_pixels() {
        let mapper = mapper();
        let origin = mapper.map(Point::new(px(100.0), px(50.0)));
        assert_eq!(origin, Point::new(DevicePixels(0), DevicePixels(0)));

        let inside = mapper.map(Point::new(px(110.0), px(60.0)));
        assert_eq!(inside, Point::new(DevicePixels(20), DevicePixels(20)));
        assert_eq!(
            mapper.local_size(),
            Size::new(DevicePixels(400), DevicePixels(200))
        );
    }

    #[test]
    fn drag_outside_keeps_raw_coordinates() {
        let mapper = mapper();
        // 拖到表面左上角外面：坐标是负的，但必须原样上报，否则拖动会在边界卡住。
        let event = mapper.event(
            SurfacePointerPhase::Moved,
            Point::new(px(95.0), px(45.0)),
            Some(0),
            0,
            Point::new(0.0, 0.0),
        );
        assert!(event.outside);
        assert_eq!(
            event.position,
            Point::new(DevicePixels(-10), DevicePixels(-10))
        );

        let inside = mapper.event(
            SurfacePointerPhase::Moved,
            Point::new(px(100.0), px(50.0)),
            Some(0),
            0,
            Point::new(0.0, 0.0),
        );
        assert!(!inside.outside);
    }

    #[test]
    fn wheel_units_normalize_to_pixels() {
        let delta = Point::new(1.0, -3.0);
        let pixels = SurfaceScrollUnit::Pixel.to_pixels(delta, px(20.0), px(100.0), 2.0);
        assert_eq!(pixels, delta);

        let lines = SurfaceScrollUnit::Line.to_pixels(delta, px(20.0), px(100.0), 2.0);
        assert_eq!(lines, Point::new(40.0, -120.0));

        let pages = SurfaceScrollUnit::Page.to_pixels(delta, px(20.0), px(100.0), 1.0);
        assert_eq!(pages, Point::new(100.0, -300.0));
    }

    #[test]
    fn zero_scale_falls_back_to_one() {
        let mapper = SurfaceInputMapper::new(
            bounds(Point::new(px(0.0), px(0.0)), Size::new(px(10.0), px(10.0))),
            0.0,
        );
        assert_eq!(
            mapper.local_size(),
            Size::new(DevicePixels(10), DevicePixels(10))
        );
    }
}
