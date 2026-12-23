//! 输入动作映射：把键鼠/手柄/虚拟按键统一为动作，支持重绑定与确定性回放。
//!
//! 与核心 [`rgpui::interactive`] 事件对接：把 `KeyDownEvent` / `KeyUpEvent` 的
//! `keystroke` 转为 [`InputKey::Key`]，鼠标按键转为 [`InputKey::Mouse`]；手柄与
//! 触屏虚拟按钮统一走 [`InputKey::Gamepad`] 槽位，不引入 `gilrs` 依赖。

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;

use rgpui::{Keystroke, MouseButton};

/// 动作标识符（调用方用常量或枚举代号定义，不用裸字符串）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ActionId(pub u32);

/// 统一输入源。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum InputKey {
    /// 核心键盘按键（含修饰键）。
    Key(Keystroke),
    /// 核心鼠标按键。
    Mouse(MouseButton),
    /// 手柄或虚拟触屏按钮编号（由接入层自行分配，如 0=手柄 A、16=虚拟左键）。
    Gamepad(u32),
}

impl InputKey {
    /// 从核心按键事件构造。
    pub fn key(keystroke: Keystroke) -> Self {
        Self::Key(keystroke)
    }

    /// 从核心鼠标按键构造。
    pub fn mouse(button: MouseButton) -> Self {
        Self::Mouse(button)
    }

    /// 判断两次输入是否指向同一物理按键（忽略 `key_char`）。
    ///
    /// 核心 `Keystroke::should_match` 已指出：空格等按键在平台事件里同时携带 `key` 与
    /// `key_char`，而键位绑定通常只填 `key`；动作匹配应比较 `modifiers` + `key`，否则
    /// Windows 上的空格、字母等按键会因 `key_char` 差异全部无法触发动作。
    pub fn matches(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Key(a), Self::Key(b)) => a.modifiers == b.modifiers && a.key == b.key,
            (Self::Mouse(a), Self::Mouse(b)) => a == b,
            (Self::Gamepad(a), Self::Gamepad(b)) => a == b,
            _ => false,
        }
    }
}

/// 动作在固定步内的显式状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActionPhase {
    /// 未按下。
    #[default]
    Idle,
    /// 本固定步内刚按下（边沿触发）。
    JustPressed,
    /// 持续按住。
    Held,
    /// 本固定步内刚释放（边沿触发）。
    JustReleased,
}

impl ActionPhase {
    /// 是否处于按下状态（含刚按下与持续按住）。
    pub fn is_down(self) -> bool {
        matches!(self, Self::JustPressed | Self::Held)
    }

    /// 推进一个固定步：边沿状态转为稳定状态。
    pub fn advance(self) -> Self {
        match self {
            Self::JustPressed => Self::Held,
            Self::JustReleased => Self::Idle,
            other => other,
        }
    }
}

/// 动作映射操作错误。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionError {
    /// 动作尚未绑定任何输入源。
    UnknownAction(ActionId),
    /// 重绑定槽位越界。
    InvalidSlot {
        /// 目标动作。
        action: ActionId,
        /// 请求的槽位序号。
        slot: usize,
    },
}

impl fmt::Display for ActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownAction(id) => write!(f, "动作未绑定：{id:?}"),
            Self::InvalidSlot { action, slot } => {
                write!(f, "动作 {action:?} 不存在绑定槽位 {slot}")
            }
        }
    }
}

impl Error for ActionError {}

/// 输入动作映射：维护按键到动作的绑定、当前按下集合与边沿状态。
#[derive(Clone, Debug, Default)]
pub struct ActionMap {
    bindings: BTreeMap<ActionId, Vec<InputKey>>,
    states: BTreeMap<ActionId, ActionPhase>,
    pressed_keys: Vec<InputKey>,
}

impl ActionMap {
    /// 创建空映射。
    pub fn new() -> Self {
        Self::default()
    }

    /// 为动作绑定一组输入源（覆盖旧绑定）。
    pub fn bind(&mut self, action: ActionId, keys: impl IntoIterator<Item = InputKey>) {
        let keys: Vec<InputKey> = keys.into_iter().collect();
        self.bindings.insert(action, keys);
        self.states.remove(&action);
    }

    /// 重绑定动作的某个槽位，供设置界面的「重新绑定按键」使用。
    pub fn rebind(
        &mut self,
        action: ActionId,
        slot: usize,
        key: InputKey,
    ) -> Result<(), ActionError> {
        let keys = self
            .bindings
            .get_mut(&action)
            .ok_or(ActionError::UnknownAction(action))?;
        let existing = keys
            .get_mut(slot)
            .ok_or(ActionError::InvalidSlot { action, slot })?;
        *existing = key;
        self.states.remove(&action);
        Ok(())
    }

    /// 查询动作的绑定列表。
    pub fn bindings(&self, action: ActionId) -> Option<&[InputKey]> {
        self.bindings.get(&action).map(Vec::as_slice)
    }

    /// 注入按键/按钮按下事件；同一键重复按下保持幂等。
    pub fn press(&mut self, key: InputKey) {
        if self.pressed_keys.iter().any(|k| k.matches(&key)) {
            return;
        }
        let affected = self.actions_for(&key);
        self.pressed_keys.push(key);
        for action in affected {
            let state = self.states.entry(action).or_default();
            if !state.is_down() {
                *state = ActionPhase::JustPressed;
            }
        }
    }

    /// 注入按键/按钮释放事件；仅当动作所有绑定键都释放时才产生释放边沿。
    pub fn release(&mut self, key: InputKey) {
        if !self.pressed_keys.iter().any(|k| k.matches(&key)) {
            return;
        }
        self.pressed_keys.retain(|k| !k.matches(&key));
        let affected: Vec<ActionId> = self
            .bindings
            .iter()
            .filter(|(_, keys)| keys.iter().any(|k| k.matches(&key)))
            .map(|(action, _)| *action)
            .collect();
        for action in affected {
            let still_down = self.bindings(action).is_some_and(|keys| {
                keys.iter()
                    .any(|k| self.pressed_keys.iter().any(|p| p.matches(k)))
            });
            if !still_down {
                let state = self.states.entry(action).or_default();
                if state.is_down() {
                    *state = ActionPhase::JustReleased;
                }
            }
        }
    }

    /// 清空按下集合与动作边沿状态，保留全部绑定关系。
    ///
    /// 供回放调试器从零重建动作状态使用；与 [`Self::clear`] 不同，本方法不产生
    /// 释放边沿，重建后状态完全由重放的事件序列决定。
    pub fn clear_state(&mut self) {
        self.pressed_keys.clear();
        self.states.clear();
    }

    /// 失焦或暂停时清空所有按下状态，避免粘键；已产生的释放边沿保留到下一步消费。
    pub fn clear(&mut self) {
        let pressed = std::mem::take(&mut self.pressed_keys);
        let affected: BTreeSet<ActionId> = self
            .bindings
            .iter()
            .filter(|(_, keys)| keys.iter().any(|k| pressed.iter().any(|p| p.matches(k))))
            .map(|(action, _)| *action)
            .collect();
        for action in affected {
            let state = self.states.entry(action).or_default();
            if state.is_down() {
                *state = ActionPhase::JustReleased;
            }
        }
    }

    /// 推进一个固定步，把 `JustPressed` / `JustReleased` 转为稳定状态。
    pub fn step(&mut self) {
        for state in self.states.values_mut() {
            *state = state.advance();
        }
    }

    /// 查询动作当前状态（未绑定动作恒为 [`ActionPhase::Idle`]）。
    pub fn phase(&self, action: ActionId) -> ActionPhase {
        self.states.get(&action).copied().unwrap_or_default()
    }

    /// 是否处于按下状态。
    pub fn is_down(&self, action: ActionId) -> bool {
        self.phase(action).is_down()
    }

    /// 是否在本次固定步刚按下。
    pub fn just_pressed(&self, action: ActionId) -> bool {
        self.phase(action) == ActionPhase::JustPressed
    }

    /// 是否在本次固定步刚释放。
    pub fn just_released(&self, action: ActionId) -> bool {
        self.phase(action) == ActionPhase::JustReleased
    }

    /// 查询负/正方向动作组合成的轴值 `-1.0 / 0.0 / 1.0`（同时按下为 0）。
    pub fn axis(&self, negative: ActionId, positive: ActionId) -> f32 {
        let neg = self.is_down(negative) as i8;
        let pos = self.is_down(positive) as i8;
        (pos - neg) as f32
    }

    /// 当前处于按下状态的动作列表（按 `ActionId` 升序，确定性）。
    pub fn pressed_actions(&self) -> Vec<ActionId> {
        self.states
            .iter()
            .filter(|(_, phase)| phase.is_down())
            .map(|(action, _)| *action)
            .collect()
    }

    /// 查找绑定了指定输入源的所有动作。
    fn actions_for(&self, key: &InputKey) -> Vec<ActionId> {
        self.bindings
            .iter()
            .filter(|(_, keys)| keys.iter().any(|k| k.matches(key)))
            .map(|(action, _)| *action)
            .collect()
    }
}

/// 带固定步序号的输入事件，用于确定性录制与回放。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputEvent {
    /// 事件发生时的固定步序号（与 `GameLoop::time().tick` 对齐）。
    pub tick: u64,
    /// 输入边沿。
    pub kind: InputKind,
}

/// 输入边沿类型。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputKind {
    /// 按下。
    Press(InputKey),
    /// 释放。
    Release(InputKey),
}

impl InputEvent {
    /// 构造按下事件。
    pub fn press(tick: u64, key: InputKey) -> Self {
        Self {
            tick,
            kind: InputKind::Press(key),
        }
    }

    /// 构造释放事件。
    pub fn release(tick: u64, key: InputKey) -> Self {
        Self {
            tick,
            kind: InputKind::Release(key),
        }
    }
}

/// 输入录制器：按固定步收集输入事件，用于回放或bug复现。
#[derive(Clone, Debug, Default)]
pub struct InputRecorder {
    events: Vec<InputEvent>,
}

impl InputRecorder {
    /// 创建空录制。
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录一次输入边沿。
    pub fn record(&mut self, event: InputEvent) {
        self.events.push(event);
    }

    /// 结束录制并按 `tick` 稳定排序，转成可回放序列。
    pub fn finish(mut self) -> Vec<InputEvent> {
        self.events.sort_by_key(|e| e.tick);
        self.events
    }
}

/// 确定性输入回放：按 `tick` 把录制的事件重新注入 [`ActionMap`]。
#[derive(Clone, Debug, Default)]
pub struct InputReplay {
    events: Vec<InputEvent>,
    cursor: usize,
}

impl InputReplay {
    /// 从已排序的事件序列创建回放器。
    pub fn new(mut events: Vec<InputEvent>) -> Self {
        events.sort_by_key(|e| e.tick);
        Self { events, cursor: 0 }
    }

    /// 注入指定固定步及之前尚未消费的全部事件，并与录制时一致。
    pub fn apply_until(&mut self, map: &mut ActionMap, tick: u64) -> usize {
        let mut applied = 0;
        while let Some(event) = self.events.get(self.cursor) {
            if event.tick > tick {
                break;
            }
            match &event.kind {
                InputKind::Press(key) => map.press(key.clone()),
                InputKind::Release(key) => map.release(key.clone()),
            }
            self.cursor += 1;
            applied += 1;
        }
        applied
    }

    /// 是否还有未消费的事件。
    pub fn is_finished(&self) -> bool {
        self.cursor >= self.events.len()
    }

    /// 事件总数。
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// 是否为空回放。
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str) -> InputKey {
        InputKey::Key(Keystroke::parse(name).unwrap())
    }

    #[test]
    fn press_edge_held_and_release_edge() {
        const LEFT: ActionId = ActionId(1);
        let mut map = ActionMap::new();
        map.bind(LEFT, [key("left"), key("a")]);
        assert_eq!(map.phase(LEFT), ActionPhase::Idle);

        map.press(key("left"));
        assert!(map.just_pressed(LEFT));
        map.step();
        assert_eq!(map.phase(LEFT), ActionPhase::Held);
        assert!(map.is_down(LEFT));

        // 同一动作的第二个键释放不应产生释放边沿。
        map.press(key("a"));
        map.release(key("left"));
        assert!(map.is_down(LEFT));
        map.release(key("a"));
        assert!(map.just_released(LEFT));
        map.step();
        assert_eq!(map.phase(LEFT), ActionPhase::Idle);
    }

    #[test]
    fn axis_and_rebind() {
        const LEFT: ActionId = ActionId(1);
        const RIGHT: ActionId = ActionId(2);
        let mut map = ActionMap::new();
        map.bind(LEFT, [key("left")]);
        map.bind(RIGHT, [key("right")]);

        map.press(key("left"));
        assert_eq!(map.axis(LEFT, RIGHT), -1.0);
        map.press(key("right"));
        assert_eq!(map.axis(LEFT, RIGHT), 0.0);
        map.release(key("left"));
        assert_eq!(map.axis(LEFT, RIGHT), 1.0);

        assert_eq!(
            map.rebind(LEFT, 1, key("a")),
            Err(ActionError::InvalidSlot {
                action: LEFT,
                slot: 1
            })
        );
        assert_eq!(
            map.rebind(ActionId(99), 0, key("a")),
            Err(ActionError::UnknownAction(ActionId(99)))
        );
        assert_eq!(map.rebind(LEFT, 0, key("a")), Ok(()));
        assert_eq!(map.bindings(LEFT), Some(&[key("a")][..]));
    }

    #[test]
    fn mouse_and_gamepad_sources() {
        const FIRE: ActionId = ActionId(3);
        let mut map = ActionMap::new();
        map.bind(
            FIRE,
            [InputKey::mouse(MouseButton::Left), InputKey::Gamepad(0)],
        );
        map.press(InputKey::Gamepad(0));
        assert!(map.just_pressed(FIRE));
        map.step();
        map.press(InputKey::mouse(MouseButton::Left));
        map.release(InputKey::Gamepad(0));
        assert!(map.is_down(FIRE));
    }

    #[test]
    fn clear_prevents_stuck_keys() {
        const JUMP: ActionId = ActionId(4);
        let mut map = ActionMap::new();
        map.bind(JUMP, [key("space")]);
        map.press(key("space"));
        map.step();
        map.clear();
        assert!(map.just_released(JUMP));
        map.step();
        assert_eq!(map.phase(JUMP), ActionPhase::Idle);
        assert!(map.pressed_actions().is_empty());
    }

    #[test]
    fn record_and_replay_produce_same_action_sequence() {
        const LEFT: ActionId = ActionId(1);
        const JUMP: ActionId = ActionId(5);
        let mut recorder = InputRecorder::new();
        recorder.record(InputEvent::press(0, key("left")));
        recorder.record(InputEvent::press(2, key("space")));
        recorder.record(InputEvent::release(3, key("left")));
        recorder.record(InputEvent::release(4, key("space")));
        let events = recorder.finish();

        let mut replay = InputReplay::new(events);
        let mut map = ActionMap::new();
        map.bind(LEFT, [key("left")]);
        map.bind(JUMP, [key("space")]);
        let mut observed = Vec::new();
        for tick in 0..=5u64 {
            replay.apply_until(&mut map, tick);
            observed.push((
                map.just_pressed(LEFT),
                map.is_down(LEFT),
                map.just_pressed(JUMP),
            ));
            map.step();
        }
        assert_eq!(
            observed,
            vec![
                (true, true, false),
                (false, true, false),
                (false, true, true),
                (false, false, false),
                (false, false, false),
                (false, false, false),
            ]
        );
        assert!(replay.is_finished());
    }

    #[test]
    fn character_key_char_does_not_break_action_matching() {
        // Windows 平台为空格等可打印按键同时填入 key 与 key_char，
        // 绑定侧只填 key；动作匹配必须忽略 key_char（回归：跳跃完全无响应）。
        const JUMP: ActionId = ActionId(7);
        let mut map = ActionMap::new();
        map.bind(JUMP, [key("space")]);
        let InputKey::Key(mut printable) = key("space") else {
            unreachable!()
        };
        printable.key_char = Some(" ".to_string());
        map.press(InputKey::key(printable.clone()));
        assert!(map.just_pressed(JUMP));
        assert!(map.is_down(JUMP));
        map.step();
        assert!(map.is_down(JUMP));
        map.release(InputKey::key(printable));
        assert!(map.just_released(JUMP));
    }
}
