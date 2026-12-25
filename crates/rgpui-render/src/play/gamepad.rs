//! 手柄输入抽象：设备快照、多设备聚合与边沿同步到 [`ActionMap`]。
//!
//! 纯逻辑、确定性、与平台无关：本模块**不引入任何手柄运行时依赖**（无 `gilrs`、
//! 无 OS 原生绑定），只定义「手柄状态长什么样」与「怎样把手柄按下/释放写进
//! [`ActionMap`]」。真实设备枚举（DInput / XInput / evdev / GameController）由未来
//! 的独立后端 crate 实现 [`GamepadDevice`] trait 后注入 [`GamepadManager`]。
//!
//! 分层理由：[`ActionMap`] 已预留 [`InputKey::Gamepad(u32)`] 槽位（按钮编号），
//! 但「手柄按钮」是有语义的（A=确认、B=返回、方向键），不应让调用方背裸 `u32` 数字。
//! 本模块把语义按钮（[`GamepadButton`]）映射到槽位编号，并管理多设备轮询、边沿检测
//! 与死区裁剪，上层只消费 [`ActionMap`]。
//!
//! 接线方式：每个固定步先 [`GamepadManager::poll_devices`] 拉取设备快照，再
//! [`GamepadManager::sync_actions`] 把按钮按下/释放写入 [`ActionMap`]（调用方用同一
//! `InputKey::Gamepad` 槽位绑定动作）；模拟轴值由 [`GamepadManager::axis`] 读取，
//! 经死区裁剪后交给 [`ActionMap::axis`] 风格的 ±1 合成。

use std::collections::BTreeSet;
use std::fmt;

use crate::play::action::{ActionMap, InputKey};

/// 标准手柄语义按钮（避免调用方背裸 `u32` 数字）。
///
/// 命名对齐 XInput / Web Gamepad 的通用布局：A/B/X/Y 是右侧动作键，
/// 左/右肩键与扳机，方向键（DPad），以及开始/选择/摇杆按下。摇杆本身的
/// 偏移走 [`GamepadAxis`]，不在按钮枚举里。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u32)]
pub enum GamepadButton {
    /// 下动作键（Xbox A / 确认）。
    South = 0,
    /// 右动作键（Xbox B / 返回）。
    East = 1,
    /// 左动作键（Xbox X）。
    West = 2,
    /// 上动作键（Xbox Y）。
    North = 3,
    /// 左肩键（L1）。
    LeftBumper = 4,
    /// 右肩键（R1）。
    RightBumper = 5,
    /// 左扳机（L2，按下视为数字按钮）。
    LeftTrigger = 6,
    /// 右扳机（R2）。
    RightTrigger = 7,
    /// 返回/选择（Back）。
    Select = 8,
    /// 开始/选项（Start）。
    Start = 9,
    /// 左摇杆按下（L3）。
    LeftStick = 10,
    /// 右摇杆按下（R3）。
    RightStick = 11,
    /// 方向键上。
    DpadUp = 12,
    /// 方向键下。
    DpadDown = 13,
    /// 方向键左。
    DpadLeft = 14,
    /// 方向键右。
    DpadRight = 15,
}

impl GamepadButton {
    /// 全部语义按钮（固定顺序，便于遍历与测试）。
    pub const ALL: [GamepadButton; 16] = [
        GamepadButton::South,
        GamepadButton::East,
        GamepadButton::West,
        GamepadButton::North,
        GamepadButton::LeftBumper,
        GamepadButton::RightBumper,
        GamepadButton::LeftTrigger,
        GamepadButton::RightTrigger,
        GamepadButton::Select,
        GamepadButton::Start,
        GamepadButton::LeftStick,
        GamepadButton::RightStick,
        GamepadButton::DpadUp,
        GamepadButton::DpadDown,
        GamepadButton::DpadLeft,
        GamepadButton::DpadRight,
    ];

    /// 转成 [`InputKey::Gamepad`] 槽位编号（trait 数值即槽位）。
    pub fn as_input_key(self) -> InputKey {
        InputKey::Gamepad(self as u32)
    }
}

/// 模拟轴（摇杆与扳机的连续偏移）。
///
/// 扳机在数字层面也会出现在 [`GamepadButton`]，但作为模拟轴读取时走
/// [`GamepadAxis`]；摇杆按下是按钮、摇杆偏移是轴，两者分开。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GamepadAxis {
    /// 左摇杆水平 `-1..=1`（右为正）。
    LeftStickX = 0,
    /// 左摇杆垂直 `-1..=1`（下为正，屏幕坐标约定）。
    LeftStickY = 1,
    /// 右摇杆水平。
    RightStickX = 2,
    /// 右摇杆垂直。
    RightStickY = 3,
    /// 左扳机 `0..=1`。
    LeftTrigger = 4,
    /// 右扳机 `0..=1`。
    RightTrigger = 5,
}

impl GamepadAxis {
    /// 全部模拟轴（固定顺序）。
    pub const ALL: [GamepadAxis; 6] = [
        GamepadAxis::LeftStickX,
        GamepadAxis::LeftStickY,
        GamepadAxis::RightStickX,
        GamepadAxis::RightStickY,
        GamepadAxis::LeftTrigger,
        GamepadAxis::RightTrigger,
    ];

    /// 槽位下标（用于快照的轴数组索引）。
    pub fn index(self) -> usize {
        self as usize
    }
}

/// 单个手柄某一时刻的状态快照。
///
/// 数字按钮用 [`BTreeSet`] 存按下集合（确定性迭代），模拟轴用固定长度数组按
/// [`GamepadAxis::index`] 取值。快照由 [`GamepadDevice::poll`] 产出，管理器据此
/// 与上一帧对比产生边沿。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GamepadSnapshot {
    /// 当前按下的数字按钮。
    pub buttons: BTreeSet<GamepadButton>,
    /// 模拟轴值：`[LeftStickX, LeftStickY, RightStickX, RightStickY,
    /// LeftTrigger, RightTrigger]`，摇杆在 `-1..=1`、扳机在 `0..=1`。
    pub axes: [f32; 6],
}

impl GamepadSnapshot {
    /// 空快照（无任何输入）。
    pub fn empty() -> Self {
        Self::default()
    }

    /// 某数字按钮是否按下。
    pub fn is_down(&self, button: GamepadButton) -> bool {
        self.buttons.contains(&button)
    }

    /// 读取某模拟轴的原始值（未做死区裁剪）。
    pub fn axis(&self, axis: GamepadAxis) -> f32 {
        self.axes[axis.index()]
    }
}

/// 手柄设备抽象：产出某一时刻的状态快照。
///
/// 真实后端（如未来的 `gilrs` 实现）负责设备枚举、连接/断开与原始轮询，
/// 并把平台原始状态翻译成本 crate 的语义按钮与归一化轴值。trait 故意保持
/// 同步 [`poll`](Self::poll)：轮询在固定步内完成，不引入异步或系统时钟，
/// 与 [`crate::play::game_loop`] 的确定性节拍对齐。
pub trait GamepadDevice {
    /// 设备可读名（调试与重绑定 UI 显示用）。
    fn name(&self) -> &str;

    /// 轮询当前状态；设备已断开时返回 `None`（管理器会把该设备从活跃集移除）。
    fn poll(&mut self) -> Option<GamepadSnapshot>;
}

/// 无设备降级手柄：永远产出空快照，名字固定。
///
/// 没有接入真实手柄时把它塞进 [`GamepadManager`]，既不 panic 也不产生任何输入，
/// 调用方的 `ActionMap` 完全不受影响——这正是「无设备降级静默」的口径。
#[derive(Clone, Copy, Debug)]
pub struct StubGamepad {
    name: &'static str,
}

impl StubGamepad {
    /// 创建一个命名的降级手柄（默认名 `"stub"`）。
    pub fn new(name: &'static str) -> Self {
        Self { name }
    }
}

impl Default for StubGamepad {
    fn default() -> Self {
        Self::new("stub")
    }
}

impl GamepadDevice for StubGamepad {
    fn name(&self) -> &str {
        self.name
    }

    fn poll(&mut self) -> Option<GamepadSnapshot> {
        Some(GamepadSnapshot::empty())
    }
}

/// 多手柄管理器：轮询全部设备、合并快照、把边沿同步进 [`ActionMap`]。
///
/// 设备列表按插入顺序（确定性）；每个固定步先 [`poll_devices`](Self::poll_devices)
/// 收集最新快照，再 [`sync_actions`](Self::sync_actions) 对比上一帧产生按下/释放
/// 边沿写入 [`ActionMap`]。轴值在 [`axis`](Self::axis) 处按配置死区裁剪后由调用方
/// 合成正负方向。
///
/// 管理器不持有 [`ActionMap`] 所有权——调用方在同一固定步内先 poll、再 sync，
/// 与键鼠/触屏的注入方式一致（见 [`crate::play::touch`]）。
///
/// **不实现 `Clone`**：内部持有 `Box<dyn GamepadDevice>`，设备是否可复制取决于
/// 具体后端（真实手柄设备通常不可复制），故不提供 `Clone`。调试打印只汇总设备数
/// 与死区参数，不打印具体设备内部状态。
pub struct GamepadManager {
    /// 活跃设备（按插入顺序）。
    devices: Vec<Box<dyn GamepadDevice>>,
    /// 上一帧每个设备的快照（用于边沿对比）。
    previous: Vec<GamepadSnapshot>,
    /// 摇杆死区 `0.0..=0.95`（死区内轴值归零）。
    stick_deadzone: f32,
    /// 扳机死区 `0.0..=0.95`（`0..=1` 量程）。
    trigger_deadzone: f32,
}

impl fmt::Debug for GamepadManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GamepadManager")
            .field("device_count", &self.devices.len())
            .field("stick_deadzone", &self.stick_deadzone)
            .field("trigger_deadzone", &self.trigger_deadzone)
            .finish()
    }
}

impl Default for GamepadManager {
    fn default() -> Self {
        Self {
            devices: Vec::new(),
            previous: Vec::new(),
            stick_deadzone: 0.15,
            trigger_deadzone: 0.10,
        }
    }
}

impl GamepadManager {
    /// 创建空管理器（无任何设备）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 创建并预置一个降级手柄的管理器（无设备时的默认形态）。
    pub fn with_stub() -> Self {
        let mut manager = Self::new();
        manager.add_device(Box::new(StubGamepad::default()));
        manager
    }

    /// 追加一个手柄设备（按插入顺序轮询）。
    pub fn add_device(&mut self, device: Box<dyn GamepadDevice>) {
        self.devices.push(device);
        self.previous.push(GamepadSnapshot::empty());
    }

    /// 设备数量。
    pub fn device_count(&self) -> usize {
        self.devices.len()
    }

    /// 设置摇杆死区（钳制到 `0.0..=0.95`）。
    pub fn with_stick_deadzone(mut self, deadzone: f32) -> Self {
        self.stick_deadzone = deadzone.clamp(0.0, 0.95);
        self
    }

    /// 设置扳机死区（钳制到 `0.0..=0.95`）。
    pub fn with_trigger_deadzone(mut self, deadzone: f32) -> Self {
        self.trigger_deadzone = deadzone.clamp(0.0, 0.95);
        self
    }

    /// 轮询全部设备，丢弃返回 `None`（已断开）的设备并返回本轮合并快照。
    ///
    /// 合并口径：任一设备按下某按钮即视为按下（确定性）；轴值取所有设备中
    /// 绝对值最大者（玩家握着的任意一个摇杆生效）。调用方在下一个固定步再调
    /// [`sync_actions`](Self::sync_actions) 才会产生边沿。
    pub fn poll_devices(&mut self) -> GamepadSnapshot {
        let mut merged = GamepadSnapshot::empty();
        let mut keep_devices = Vec::new();
        let mut keep_previous = Vec::new();

        for (index, mut device) in self.devices.drain(..).enumerate() {
            match device.poll() {
                Some(snapshot) => {
                    merge_snapshot(&mut merged, &snapshot);
                    keep_devices.push(device);
                    // 上一帧快照保留同设备索引（即便该设备本轮才接入）。
                    keep_previous.push(
                        self.previous
                            .get(index)
                            .cloned()
                            .unwrap_or_else(GamepadSnapshot::empty),
                    );
                }
                None => {
                    // 设备断开：丢弃设备与它的历史，不产生释放边沿（由调用方
                    // 在失焦时统一 clear，避免残留按下态）。
                }
            }
        }

        self.devices = keep_devices;
        self.previous = keep_previous;
        merged
    }

    /// 把本轮合并快照与上一帧对比，将按下/释放边沿写入 [`ActionMap`]。
    ///
    /// 边沿只在按钮集合差异上产生（模拟轴不进 ActionMap）。返回本轮新增按下的
    /// 按钮数量，便于调试/遥测。
    pub fn sync_actions(&mut self, map: &mut ActionMap, current: &GamepadSnapshot) -> usize {
        // 上一帧合并快照（所有设备）。
        let mut prev = GamepadSnapshot::empty();
        for p in &self.previous {
            merge_snapshot(&mut prev, p);
        }

        let mut pressed = 0;
        // 新按下的按钮。
        for &button in &GamepadButton::ALL {
            let now = current.is_down(button);
            let was = prev.is_down(button);
            if now && !was {
                map.press(button.as_input_key());
                pressed += 1;
            } else if !now && was {
                map.release(button.as_input_key());
            }
        }

        // 用本轮快照替换历史，供下一帧对比。
        for p in &mut self.previous {
            *p = GamepadSnapshot::empty();
        }
        if let Some(last) = self.previous.first_mut() {
            *last = current.clone();
        }
        pressed
    }

    /// 读取某模拟轴的当前合并值（经死区裁剪）。
    ///
    /// 摇杆按 [`stick_deadzone`](Self::with_stick_deadzone) 裁剪；扳机按
    /// [`trigger_deadzone`](Self::with_trigger_deadzone) 裁剪（`0..=1` 量程）。
    /// 合并快照需由调用方从 [`poll_devices`](Self::poll_devices) 取得后传入。
    pub fn axis_value(current: &GamepadSnapshot, axis: GamepadAxis, deadzone: f32) -> f32 {
        let raw = current.axis(axis);
        apply_deadzone(raw, deadzone)
    }
}

/// 把 `other` 合并进 `acc`：按钮取并集，轴值取绝对值更大者（保留原符号）。
fn merge_snapshot(acc: &mut GamepadSnapshot, other: &GamepadSnapshot) {
    for &button in &other.buttons {
        acc.buttons.insert(button);
    }
    for (index, &value) in other.axes.iter().enumerate() {
        if value.abs() > acc.axes[index].abs() {
            acc.axes[index] = value;
        }
    }
}

/// 死区裁剪：`|raw| <= deadzone` 返回 0，否则把死区外线性重映射回满量程并保留符号。
fn apply_deadzone(raw: f32, deadzone: f32) -> f32 {
    let dead = deadzone.clamp(0.0, 0.95);
    if raw.abs() <= dead {
        return 0.0;
    }
    let span = 1.0 - dead;
    if span <= f32::EPSILON {
        return 0.0;
    }
    (raw.signum() * (raw.abs() - dead)) / span
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::play::action::{ActionId, ActionPhase};

    /// 一个可脚本化的测试手柄：按预置快照轮询，可随时断开。
    struct FakePad {
        name: &'static str,
        snapshots: Vec<Option<GamepadSnapshot>>,
        cursor: usize,
    }

    impl FakePad {
        fn new(name: &'static str, snapshots: Vec<Option<GamepadSnapshot>>) -> Self {
            Self {
                name,
                snapshots,
                cursor: 0,
            }
        }
    }

    impl GamepadDevice for FakePad {
        fn name(&self) -> &str {
            self.name
        }

        fn poll(&mut self) -> Option<GamepadSnapshot> {
            // 越界或该轮预置 None（断开标记）都返回 None，由管理器丢弃设备。
            let snap = self.snapshots.get(self.cursor)?.clone();
            self.cursor += 1;
            snap
        }
    }

    fn snap_with(buttons: &[GamepadButton]) -> GamepadSnapshot {
        let mut s = GamepadSnapshot::empty();
        for &b in buttons {
            s.buttons.insert(b);
        }
        s
    }

    #[test]
    fn button_enum_is_exhaustive_and_stable() {
        // 槽位编号必须稳定（持久化重绑定依赖数值）。
        assert_eq!(GamepadButton::South as u32, 0);
        assert_eq!(GamepadButton::DpadRight as u32, 15);
        assert_eq!(GamepadButton::ALL.len(), 16);
        assert_eq!(GamepadButton::South.as_input_key(), InputKey::Gamepad(0));
    }

    #[test]
    fn stub_gamepad_never_fires() {
        let mut manager = GamepadManager::with_stub();
        const JUMP: ActionId = ActionId(1);
        let mut map = ActionMap::new();
        map.bind(JUMP, [GamepadButton::South.as_input_key()]);

        // 连续 poll + sync 多次，stub 恒空，不应产生任何边沿。
        for _ in 0..3 {
            let snap = manager.poll_devices();
            manager.sync_actions(&mut map, &snap);
            map.step();
        }
        assert_eq!(map.phase(JUMP), ActionPhase::Idle);
        assert!(manager.device_count() >= 1);
    }

    #[test]
    fn press_and_release_edges_sync_to_action_map() {
        // 帧1：按下 South；帧2：保持；帧3：释放。
        let pad = FakePad::new(
            "test",
            vec![
                Some(snap_with(&[GamepadButton::South])),
                Some(snap_with(&[GamepadButton::South])),
                Some(snap_with(&[])),
            ],
        );
        let mut manager = GamepadManager::new();
        manager.add_device(Box::new(pad));

        const JUMP: ActionId = ActionId(1);
        let mut map = ActionMap::new();
        map.bind(JUMP, [GamepadButton::South.as_input_key()]);

        // 帧 1：刚按下。
        let snap = manager.poll_devices();
        manager.sync_actions(&mut map, &snap);
        assert!(map.just_pressed(JUMP));
        map.step();
        assert_eq!(map.phase(JUMP), ActionPhase::Held);

        // 帧 2：保持，无边沿。
        let snap = manager.poll_devices();
        manager.sync_actions(&mut map, &snap);
        assert!(map.is_down(JUMP));
        map.step();

        // 帧 3：释放。
        let snap = manager.poll_devices();
        manager.sync_actions(&mut map, &snap);
        assert!(map.just_released(JUMP));
        map.step();
        assert_eq!(map.phase(JUMP), ActionPhase::Idle);
    }

    #[test]
    fn multiple_devices_union_buttons_and_max_abs_axis() {
        // 设备1 按 South；设备2 按 East 且左摇杆右推 0.8。
        let pad1 = FakePad::new("p1", vec![Some(snap_with(&[GamepadButton::South]))]);
        let mut s2 = snap_with(&[GamepadButton::East]);
        s2.axes[GamepadAxis::LeftStickX.index()] = 0.8;
        let pad2 = FakePad::new("p2", vec![Some(s2)]);

        let mut manager = GamepadManager::new();
        manager.add_device(Box::new(pad1));
        manager.add_device(Box::new(pad2));

        let merged = manager.poll_devices();
        assert!(merged.is_down(GamepadButton::South));
        assert!(merged.is_down(GamepadButton::East));
        assert_eq!(
            merged.axis(GamepadAxis::LeftStickX),
            0.8,
            "轴值取绝对值最大者"
        );
    }

    #[test]
    fn disconnected_device_is_dropped() {
        let pad = FakePad::new(
            "dying",
            vec![Some(snap_with(&[GamepadButton::South])), None],
        );
        let mut manager = GamepadManager::new();
        manager.add_device(Box::new(pad));
        assert_eq!(manager.device_count(), 1);

        let _ = manager.poll_devices(); // 帧1 正常
        assert_eq!(manager.device_count(), 1);

        let _ = manager.poll_devices(); // 帧2 返回 None，设备被丢弃
        assert_eq!(manager.device_count(), 0);
    }

    #[test]
    fn stick_deadzone_zeroes_tiny_input() {
        let manager = GamepadManager::new().with_stick_deadzone(0.2);
        let mut snap = GamepadSnapshot::empty();
        snap.axes[GamepadAxis::LeftStickX.index()] = 0.1; // 死区内
        assert_eq!(
            GamepadManager::axis_value(&snap, GamepadAxis::LeftStickX, manager.stick_deadzone),
            0.0
        );
        // 死区外线性重映射。
        snap.axes[GamepadAxis::LeftStickX.index()] = 1.0;
        assert_eq!(
            GamepadManager::axis_value(&snap, GamepadAxis::LeftStickX, manager.stick_deadzone),
            1.0
        );
        snap.axes[GamepadAxis::LeftStickX.index()] = 0.6;
        // (0.6 - 0.2) / (1.0 - 0.2) = 0.5（浮点近似）。
        let mapped =
            GamepadManager::axis_value(&snap, GamepadAxis::LeftStickX, manager.stick_deadzone);
        assert!((mapped - 0.5).abs() < 1e-6, "got {mapped}");
    }

    #[test]
    fn clear_map_prevents_stuck_after_disconnect() {
        // 设备断开后调用方 clear()，确认 ActionMap 能清掉残留按下态。
        let pad = FakePad::new("p", vec![Some(snap_with(&[GamepadButton::South])), None]);
        let mut manager = GamepadManager::new();
        manager.add_device(Box::new(pad));

        const JUMP: ActionId = ActionId(1);
        let mut map = ActionMap::new();
        map.bind(JUMP, [GamepadButton::South.as_input_key()]);

        let snap = manager.poll_devices();
        manager.sync_actions(&mut map, &snap);
        assert!(map.is_down(JUMP));

        manager.poll_devices(); // 设备断开
        map.clear(); // 失焦/断开统一清理
        assert!(map.just_released(JUMP));
        map.step();
        assert_eq!(map.phase(JUMP), ActionPhase::Idle);
    }
}
