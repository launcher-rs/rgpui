//! 虚拟触屏控件：虚拟摇杆与触屏按钮的命中测试、多指捕获与动作映射接线。
//!
//! 纯逻辑、确定性、与平台无关：上层把核心 [`rgpui::TouchEvent`]（或桌面调试用的鼠标
//! 事件）转成 `(TouchId, TouchPhase, [x, y])` 调 [`TouchControls::handle_touch`]，
//! 每个固定步前调 [`TouchControls::sync_actions`] 把按钮按下/释放写入 [`ActionMap`]
//! （走 [`InputKey::Gamepad`] 槽位，调用方用同一槽位绑定动作），摇杆模拟轴值由
//! [`TouchControls::axis`] 读取。渲染由调用方完成：`VirtualStick::knob_for` 与
//! `VirtualButton::contains` 提供旋钮位置与命中区域。
//!
//! 显式多指状态：每个 `TouchId` 至多被一个控件捕获（摇杆或某个按钮），按下即捕获、
//! 抬起或取消才释放；手指滑出按钮区域不会误释放，符合触屏操作习惯。

use std::collections::{BTreeMap, BTreeSet};

use rgpui::{TouchId, TouchPhase};

use crate::play::action::{ActionMap, InputKey};

/// 虚拟摇杆：以中心、半径与死区定义的模拟输入区。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VirtualStick {
    /// 摇杆中心（逻辑坐标）。
    pub center: [f32; 2],
    /// 摇杆半径（逻辑像素），指针超出半径时轴值钳制到 1。
    pub radius: f32,
    /// 死区占半径的比例（`0.0..=0.95`），死区内轴值为 0。
    pub deadzone: f32,
    /// 捕获命中半径（逻辑像素），略大于 `radius` 便于拇指落点。
    pub hit_radius: f32,
}

impl VirtualStick {
    /// 创建摇杆：默认死区 0.15、命中半径为半径的 1.5 倍。
    pub fn new(center: [f32; 2], radius: f32) -> Self {
        let radius = radius.max(0.0);
        Self {
            center,
            radius,
            deadzone: 0.15,
            hit_radius: radius * 1.5,
        }
    }

    /// 设置死区比例（钳制到 `0.0..=0.95`）。
    pub fn with_deadzone(mut self, deadzone: f32) -> Self {
        self.deadzone = deadzone.clamp(0.0, 0.95);
        self
    }

    /// 设置捕获命中半径（不小于半径本身）。
    pub fn with_hit_radius(mut self, hit_radius: f32) -> Self {
        self.hit_radius = hit_radius.max(self.radius);
        self
    }

    /// 指针位置是否落在捕获命中区内。
    pub fn contains(&self, position: [f32; 2]) -> bool {
        let dx = position[0] - self.center[0];
        let dy = position[1] - self.center[1];
        dx * dx + dy * dy <= self.hit_radius * self.hit_radius
    }

    /// 计算指针位置对应的归一化轴值 `[-1, 1]`：死区内为 0，死区外线性重映射到满量程。
    pub fn axis_for(&self, position: [f32; 2]) -> [f32; 2] {
        if self.radius <= 0.0 {
            return [0.0, 0.0];
        }
        let dx = position[0] - self.center[0];
        let dy = position[1] - self.center[1];
        let distance = dx.hypot(dy);
        if distance <= f32::EPSILON {
            return [0.0, 0.0];
        }
        let dead = self.deadzone * self.radius;
        if distance <= dead {
            return [0.0, 0.0];
        }
        let span = (self.radius - dead).max(f32::EPSILON);
        let magnitude = ((distance - dead) / span).clamp(0.0, 1.0);
        [dx / distance * magnitude, dy / distance * magnitude]
    }

    /// 指针位置对应的旋钮中心（偏移钳制在半径内），用于绘制。
    pub fn knob_for(&self, position: [f32; 2]) -> [f32; 2] {
        let dx = position[0] - self.center[0];
        let dy = position[1] - self.center[1];
        let distance = dx.hypot(dy);
        if distance <= self.radius || distance <= f32::EPSILON {
            return [self.center[0] + dx, self.center[1] + dy];
        }
        let scale = self.radius / distance;
        [self.center[0] + dx * scale, self.center[1] + dy * scale]
    }
}

/// 触屏按钮：圆形命中区，按下时向 [`ActionMap`] 注入 `InputKey::Gamepad(slot)`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VirtualButton {
    /// 虚拟按键槽位（与 `InputKey::Gamepad(slot)` 对应）。
    pub slot: u32,
    /// 按钮中心（逻辑坐标）。
    pub center: [f32; 2],
    /// 按钮半径（逻辑像素）。
    pub radius: f32,
}

impl VirtualButton {
    /// 创建触屏按钮。
    pub fn new(slot: u32, center: [f32; 2], radius: f32) -> Self {
        Self {
            slot,
            center,
            radius: radius.max(0.0),
        }
    }

    /// 指针位置是否落在按钮内。
    pub fn contains(&self, position: [f32; 2]) -> bool {
        let dx = position[0] - self.center[0];
        let dy = position[1] - self.center[1];
        dx * dx + dy * dy <= self.radius * self.radius
    }

    /// 对应的输入源。
    pub fn key(&self) -> InputKey {
        InputKey::Gamepad(self.slot)
    }
}

/// 单次触摸事件的处理结果，供上层触发音效或高亮反馈。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TouchOutcome {
    /// 事件是否被某个虚拟控件捕获（未命中时调用方应忽略）。
    pub captured: bool,
    /// 本次事件按下的按钮槽位。
    pub pressed_button: Option<u32>,
    /// 本次事件释放的按钮槽位。
    pub released_button: Option<u32>,
    /// 摇杆轴值是否发生变化。
    pub stick_moved: bool,
}

/// 单指当前被哪个控件捕获。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PointerOwner {
    /// 被摇杆捕获。
    Stick,
    /// 被指定槽位的按钮捕获。
    Button(u32),
}

/// 虚拟触屏控件集合：一个可选摇杆 + 若干按钮，维护多指捕获与动作注入状态。
#[derive(Clone, Debug, Default)]
pub struct TouchControls {
    stick: Option<VirtualStick>,
    buttons: Vec<VirtualButton>,
    pointers: BTreeMap<u64, PointerOwner>,
    stick_pointer_position: Option<[f32; 2]>,
    axis: [f32; 2],
    synced_slots: BTreeSet<u32>,
}

impl TouchControls {
    /// 创建空控件集合。
    pub fn new() -> Self {
        Self::default()
    }

    /// 配置虚拟摇杆。
    pub fn with_stick(mut self, stick: VirtualStick) -> Self {
        self.stick = Some(stick);
        self
    }

    /// 追加一个触屏按钮（后添加的按钮优先命中，绘制时也应在更上层）。
    pub fn with_button(mut self, button: VirtualButton) -> Self {
        self.buttons.push(button);
        self
    }

    /// 摇杆配置。
    pub fn stick(&self) -> Option<&VirtualStick> {
        self.stick.as_ref()
    }

    /// 按钮列表。
    pub fn buttons(&self) -> &[VirtualButton] {
        &self.buttons
    }

    /// 当前摇杆轴值（未捕获摇杆时为 `[0, 0]`）。
    pub fn axis(&self) -> [f32; 2] {
        self.axis
    }

    /// 摇杆是否被某根手指捕获。
    pub fn stick_active(&self) -> bool {
        self.stick_pointer_position.is_some()
    }

    /// 当前旋钮中心：被捕获时跟随手指，空闲时回到摇杆中心。
    pub fn stick_knob(&self) -> Option<[f32; 2]> {
        let stick = self.stick?;
        Some(match self.stick_pointer_position {
            Some(position) => stick.knob_for(position),
            None => stick.center,
        })
    }

    /// 当前处于按下状态的按钮槽位（升序去重）。
    pub fn pressed_buttons(&self) -> Vec<u32> {
        let slots: BTreeSet<u32> = self
            .pointers
            .values()
            .filter_map(|owner| match owner {
                PointerOwner::Button(slot) => Some(*slot),
                PointerOwner::Stick => None,
            })
            .collect();
        slots.into_iter().collect()
    }

    /// 指定槽位的按钮当前是否被按住。
    pub fn is_button_down(&self, slot: u32) -> bool {
        self.pointers
            .values()
            .any(|owner| *owner == PointerOwner::Button(slot))
    }

    /// 处理一次触摸事件（按下 / 移动 / 抬起 / 取消）。
    pub fn handle_touch(
        &mut self,
        id: TouchId,
        phase: TouchPhase,
        position: [f32; 2],
    ) -> TouchOutcome {
        let key = id.0;
        let mut outcome = TouchOutcome::default();
        match phase {
            TouchPhase::Started => {
                if self.pointers.contains_key(&key) {
                    // 同一指重复 Started 视为移动，避免重复捕获。
                    return self.update_pointer(key, position);
                }
                if let Some(stick) = self.stick
                    && stick.contains(position)
                {
                    self.pointers.insert(key, PointerOwner::Stick);
                    self.stick_pointer_position = Some(position);
                    self.axis = stick.axis_for(position);
                    outcome.captured = true;
                    outcome.stick_moved = true;
                    return outcome;
                }
                if let Some(button) = self
                    .buttons
                    .iter()
                    .rev()
                    .find(|button| button.contains(position))
                    .copied()
                {
                    self.pointers.insert(key, PointerOwner::Button(button.slot));
                    outcome.captured = true;
                    outcome.pressed_button = Some(button.slot);
                }
            }
            TouchPhase::Moved => return self.update_pointer(key, position),
            TouchPhase::Ended | TouchPhase::Cancelled => {
                let Some(owner) = self.pointers.remove(&key) else {
                    return outcome;
                };
                outcome.captured = true;
                match owner {
                    PointerOwner::Stick => {
                        self.stick_pointer_position = None;
                        let was_moving = self.axis != [0.0, 0.0];
                        self.axis = [0.0, 0.0];
                        outcome.stick_moved = was_moving;
                    }
                    PointerOwner::Button(slot) => {
                        if !self.is_button_down(slot) {
                            outcome.released_button = Some(slot);
                        }
                    }
                }
            }
        }
        outcome
    }

    /// 更新已捕获指针的位置；未捕获指针的移动被忽略。
    fn update_pointer(&mut self, key: u64, position: [f32; 2]) -> TouchOutcome {
        let mut outcome = TouchOutcome::default();
        let Some(owner) = self.pointers.get(&key).copied() else {
            return outcome;
        };
        outcome.captured = true;
        if owner == PointerOwner::Stick {
            if let Some(stick) = self.stick {
                self.stick_pointer_position = Some(position);
                let next = stick.axis_for(position);
                outcome.stick_moved = next != self.axis;
                self.axis = next;
            }
        }
        outcome
    }

    /// 把当前按住的按钮同步到 [`ActionMap`]：新按下的注入 press，已松开的注入 release。
    ///
    /// 每个固定步前调用一次；`ActionMap::step` 会把边沿转为 Held / Idle。
    pub fn sync_actions(&mut self, actions: &mut ActionMap) {
        let current: BTreeSet<u32> = self.pressed_buttons().into_iter().collect();
        for slot in current.difference(&self.synced_slots) {
            actions.press(InputKey::Gamepad(*slot));
        }
        for slot in self.synced_slots.difference(&current) {
            actions.release(InputKey::Gamepad(*slot));
        }
        self.synced_slots = current;
    }

    /// 清空全部捕获与轴值（失焦、暂停或切场景时调用，避免粘键）。
    ///
    /// 下一次 [`TouchControls::sync_actions`] 会为已按住的按钮注入 release 边沿。
    pub fn clear(&mut self) {
        self.pointers.clear();
        self.stick_pointer_position = None;
        self.axis = [0.0, 0.0];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::play::action::{ActionId, ActionPhase};

    const STICK: VirtualStick = VirtualStick {
        center: [100.0, 100.0],
        radius: 50.0,
        deadzone: 0.2,
        hit_radius: 75.0,
    };

    fn fixture() -> TouchControls {
        TouchControls::new()
            .with_stick(STICK)
            .with_button(VirtualButton::new(1, [300.0, 100.0], 30.0))
            .with_button(VirtualButton::new(2, [240.0, 160.0], 30.0))
    }

    #[test]
    fn stick_deadzone_remap_and_clamp() {
        assert_eq!(STICK.axis_for([100.0, 100.0]), [0.0, 0.0]);
        // 死区 0.2 * 50 = 10px 内为 0。
        assert_eq!(STICK.axis_for([109.0, 100.0]), [0.0, 0.0]);
        // 死区边界外到满量程线性重映射：距中心 30px → (30-10)/(50-10) = 0.5。
        let half = STICK.axis_for([130.0, 100.0]);
        assert!((half[0] - 0.5).abs() < 1e-6);
        assert_eq!(half[1], 0.0);
        // 超出半径钳制到 1，且方向保持单位向量。
        let full = STICK.axis_for([200.0, 100.0]);
        assert_eq!(full, [1.0, 0.0]);
        let diagonal = STICK.axis_for([100.0 + 30.0, 100.0 + 30.0]);
        let magnitude = diagonal[0].hypot(diagonal[1]);
        let expected = (30.0 * std::f32::consts::SQRT_2 - 10.0) / 40.0;
        assert!((magnitude - expected).abs() < 1e-5);
        assert!((diagonal[0] - diagonal[1]).abs() < 1e-6);

        // 旋钮偏移钳制在半径内。
        assert_eq!(STICK.knob_for([110.0, 100.0]), [110.0, 100.0]);
        assert_eq!(STICK.knob_for([200.0, 100.0]), [150.0, 100.0]);
        assert!(STICK.contains([160.0, 100.0]));
        assert!(!STICK.contains([180.0, 100.0]));
    }

    #[test]
    fn multi_touch_stick_and_button_are_independent() {
        let mut controls = fixture();
        let mut actions = ActionMap::new();
        const JUMP: ActionId = ActionId(1);
        actions.bind(JUMP, [InputKey::Gamepad(1)]);

        let start = controls.handle_touch(TouchId(1), TouchPhase::Started, [100.0, 100.0]);
        assert!(start.captured && start.stick_moved);
        assert_eq!(controls.axis(), [0.0, 0.0]);
        let moved = controls.handle_touch(TouchId(1), TouchPhase::Moved, [100.0, 150.0]);
        assert!(moved.stick_moved);
        assert!((controls.axis()[1] - 1.0).abs() < 1e-6);
        assert_eq!(controls.stick_knob(), Some([100.0, 150.0]));

        // 第二根手指按按钮，不影响摇杆轴值。
        let press = controls.handle_touch(TouchId(2), TouchPhase::Started, [300.0, 100.0]);
        assert_eq!(press.pressed_button, Some(1));
        assert_eq!(controls.pressed_buttons(), vec![1]);
        assert!((controls.axis()[1] - 1.0).abs() < 1e-6);
        controls.sync_actions(&mut actions);
        assert!(actions.just_pressed(JUMP));

        // 抬起手指释放按钮，摇杆仍在工作。
        let release = controls.handle_touch(TouchId(2), TouchPhase::Ended, [300.0, 100.0]);
        assert_eq!(release.released_button, Some(1));
        controls.sync_actions(&mut actions);
        assert!(actions.just_released(JUMP));
        assert!((controls.axis()[1] - 1.0).abs() < 1e-6);

        // 摇杆手指抬起归零。
        let end = controls.handle_touch(TouchId(1), TouchPhase::Ended, [100.0, 150.0]);
        assert!(end.stick_moved && !controls.stick_active());
        assert_eq!(controls.axis(), [0.0, 0.0]);
        assert_eq!(controls.stick_knob(), Some([100.0, 100.0]));
    }

    #[test]
    fn button_captures_until_release_and_cancel() {
        let mut controls = fixture();
        let mut actions = ActionMap::new();
        const FIRE: ActionId = ActionId(2);
        actions.bind(FIRE, [InputKey::Gamepad(2)]);

        assert!(
            controls
                .handle_touch(TouchId(7), TouchPhase::Started, [240.0, 160.0])
                .captured
        );
        // 滑出按钮区域仍保持按下（捕获语义）。
        let drag = controls.handle_touch(TouchId(7), TouchPhase::Moved, [10.0, 10.0]);
        assert!(drag.captured);
        assert!(controls.is_button_down(2));
        controls.sync_actions(&mut actions);
        assert_eq!(actions.phase(FIRE), ActionPhase::JustPressed);

        // 取消同样释放。
        let cancel = controls.handle_touch(TouchId(7), TouchPhase::Cancelled, [10.0, 10.0]);
        assert_eq!(cancel.released_button, Some(2));
        assert!(controls.pressed_buttons().is_empty());
        controls.sync_actions(&mut actions);
        assert!(actions.just_released(FIRE));
        actions.step();
        assert_eq!(actions.phase(FIRE), ActionPhase::Idle);

        // 未命中的触摸不被捕获，也不产生边沿。
        let miss = controls.handle_touch(TouchId(8), TouchPhase::Started, [500.0, 500.0]);
        assert_eq!(miss, TouchOutcome::default());
        controls.sync_actions(&mut actions);
        assert_eq!(actions.phase(FIRE), ActionPhase::Idle);
    }

    #[test]
    fn overlapping_buttons_pick_topmost_and_two_fingers_keep_slot_down() {
        let mut controls = TouchControls::new()
            .with_button(VirtualButton::new(1, [100.0, 100.0], 40.0))
            .with_button(VirtualButton::new(2, [110.0, 100.0], 40.0));
        // 重叠区域命中后添加（更上层）的按钮。
        let top = controls.handle_touch(TouchId(3), TouchPhase::Started, [100.0, 100.0]);
        assert_eq!(top.pressed_button, Some(2), "后添加的按钮在上层");
        controls.handle_touch(TouchId(3), TouchPhase::Ended, [100.0, 100.0]);

        // 两根手指按住同一按钮，第一根抬起时槽位仍保持按下。
        let first = controls.handle_touch(TouchId(1), TouchPhase::Started, [105.0, 100.0]);
        assert_eq!(first.pressed_button, Some(2));
        let second = controls.handle_touch(TouchId(2), TouchPhase::Started, [120.0, 100.0]);
        assert_eq!(second.pressed_button, Some(2));
        let lift = controls.handle_touch(TouchId(1), TouchPhase::Ended, [105.0, 100.0]);
        assert_eq!(lift.released_button, None);
        assert_eq!(controls.pressed_buttons(), vec![2]);
        let last = controls.handle_touch(TouchId(2), TouchPhase::Ended, [120.0, 100.0]);
        assert_eq!(last.released_button, Some(2));
    }

    #[test]
    fn clear_releases_held_buttons_on_next_sync() {
        let mut controls = fixture();
        let mut actions = ActionMap::new();
        const JUMP: ActionId = ActionId(1);
        actions.bind(JUMP, [InputKey::Gamepad(1)]);
        controls.handle_touch(TouchId(1), TouchPhase::Started, [300.0, 100.0]);
        controls.handle_touch(TouchId(2), TouchPhase::Started, [100.0, 100.0]);
        controls.handle_touch(TouchId(2), TouchPhase::Moved, [100.0, 160.0]);
        controls.sync_actions(&mut actions);
        assert!(actions.is_down(JUMP));
        assert_ne!(controls.axis(), [0.0, 0.0]);

        controls.clear();
        assert_eq!(controls.axis(), [0.0, 0.0]);
        assert!(controls.pressed_buttons().is_empty());
        controls.sync_actions(&mut actions);
        assert!(actions.just_released(JUMP));
    }
}
