//! 精灵帧动画状态机：基于 [`SpriteSheet`] 的确定性逐帧播放、事件与自动转移。
//!
//! 与 [`crate::anim`]（关键帧时间轴，面向 UI 元素属性）的分工：本模块面向图集帧序列，
//! 由 [`GameLoop`](crate::play::GameLoop) 的固定步长驱动，状态、帧序号与事件触发顺序
//! 完全确定，可用于回放、存档与小游戏逻辑同步；渲染时直接产出 [`Sprite`] 交给
//! [`SpriteBatch`] / [`paint_batch`](super::paint_batch) 走核心 GPU 实例化管线。
//!
//! # 显式状态与 effect
//!
//! [`AnimationController`] 只维护「播放 / 暂停 / 结束」与当前帧位置；[`step`](AnimationController::step)
//! 不直接执行用户逻辑，而是把 [`ControllerEffect`]（帧变化、事件、转移、结束）交给调用方，
//! 由调用方决定生成粒子、播放音效或切换游戏状态。

use std::collections::HashMap;

use super::{AtlasRegion, Sprite, SpriteSheet};

/// 动画状态标识符（状态机内唯一）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct AnimationId(pub u32);

/// 动画事件/触发条件标识符（状态机内唯一）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct TriggerId(pub u32);

/// 帧序列循环方式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum LoopMode {
    /// 播完最后一帧后停在末帧并发出结束 effect。
    Once,
    /// 播完最后一帧后回到首帧重复。
    #[default]
    Repeat,
    /// 到达末帧后倒放回首帧算一个完整循环。
    PingPong,
}

/// 单帧播放参数（引用 [`SpriteSheet`] 的帧索引）。
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AnimationFrame {
    /// 在 [`SpriteSheet`] 中的帧索引。
    pub region: usize,
    /// 本帧持续时长（秒，需大于 0；非法值按最小步长 1/120s 处理）。
    pub duration: f32,
    /// 相对锚点的像素偏移。
    pub offset: [f32; 2],
    /// 本帧颜色乘算（RGBA8）。
    pub tint: [u8; 4],
}

impl AnimationFrame {
    /// 用 [`SpriteSheet`] 帧索引与时长创建默认帧（无偏移、白色不透明）。
    pub fn new(region: usize, duration: f32) -> Self {
        Self {
            region,
            duration,
            offset: [0.0, 0.0],
            tint: [255, 255, 255, 255],
        }
    }

    /// 设置相对锚点的像素偏移。
    pub fn offset(mut self, x: f32, y: f32) -> Self {
        self.offset = [x, y];
        self
    }

    /// 设置本帧颜色乘算。
    pub fn tint(mut self, tint: [u8; 4]) -> Self {
        self.tint = tint;
        self
    }

    /// 有效帧时长（过滤非有限值与非正数，避免零时长死循环）。
    pub fn effective_duration(&self) -> f32 {
        if self.duration.is_finite() && self.duration > 0.0 {
            self.duration
        } else {
            1.0 / 120.0
        }
    }
}

/// 进入某帧时触发的动画事件（例如脚落地、挥剑判定点）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AnimationEvent {
    /// 触发事件的帧序号（从 0 开始）。
    pub frame: u32,
    /// 事件标识符。
    pub trigger: TriggerId,
}

/// 一个命名动画状态（帧序列、循环方式与帧事件）。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AnimationState {
    /// 状态名称（便于调试与按名查 ID）。
    pub name: String,
    /// 帧序列（不得为空；空状态被视为立即结束）。
    pub frames: Vec<AnimationFrame>,
    /// 循环方式。
    pub loop_mode: LoopMode,
    /// 进入帧时触发的事件。
    pub events: Vec<AnimationEvent>,
}

impl AnimationState {
    /// 创建动画状态。
    pub fn new(name: impl Into<String>, frames: Vec<AnimationFrame>) -> Self {
        Self {
            name: name.into(),
            frames,
            loop_mode: LoopMode::Repeat,
            events: Vec::new(),
        }
    }

    /// 设置循环方式。
    pub fn loop_mode(mut self, mode: LoopMode) -> Self {
        self.loop_mode = mode;
        self
    }

    /// 追加一个帧事件。
    pub fn event(mut self, frame: u32, trigger: TriggerId) -> Self {
        self.events.push(AnimationEvent { frame, trigger });
        self
    }
}

/// 状态转移的触发条件。
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TransitionTrigger {
    /// 当前状态播放结束（含 `Once` 完成或 `PingPong` 循环结束）。
    Complete,
    /// 收到指定事件（进入带有该事件的帧时触发）。
    Event(TriggerId),
}

/// 一条自动状态转移规则。
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Transition {
    /// 源状态。
    pub from: AnimationId,
    /// 目标状态。
    pub to: AnimationId,
    /// 触发条件。
    pub trigger: TransitionTrigger,
}

/// 帧动画状态机定义（不含播放进度，可由多个 [`AnimationController`] 共享）。
#[derive(Clone, Debug)]
pub struct AnimationMachine {
    states: Vec<AnimationState>,
    transitions: Vec<Transition>,
    initial: AnimationId,
    /// 名称 → 标识符映射，供脚本/配置按名查找，对外仍只暴露 newtype。
    state_names: HashMap<String, AnimationId>,
    trigger_names: HashMap<String, TriggerId>,
}

impl AnimationMachine {
    /// 用首个添加的状态作为初始状态创建状态机。
    pub fn new() -> Self {
        Self {
            states: Vec::new(),
            transitions: Vec::new(),
            initial: AnimationId(0),
            state_names: HashMap::new(),
            trigger_names: HashMap::new(),
        }
    }

    /// 注册状态并返回其 [`AnimationId`]；同名状态覆盖旧定义。
    pub fn add_state(&mut self, state: AnimationState) -> AnimationId {
        if let Some(&existing) = self.state_names.get(&state.name) {
            self.states[existing.0 as usize] = state;
            return existing;
        }
        let id = AnimationId(self.states.len() as u32);
        self.state_names.insert(state.name.clone(), id);
        self.states.push(state);
        id
    }

    /// 注册转移规则。
    pub fn add_transition(&mut self, transition: Transition) {
        self.transitions.push(transition);
    }

    /// 注册事件名并返回 [`TriggerId`]；同名事件复用同一 ID。
    pub fn register_trigger(&mut self, name: impl Into<String>) -> TriggerId {
        let name = name.into();
        if let Some(&existing) = self.trigger_names.get(&name) {
            return existing;
        }
        let id = TriggerId(self.trigger_names.len() as u32);
        self.trigger_names.insert(name, id);
        id
    }

    /// 设置初始状态（需在添加状态之后调用）。
    pub fn set_initial(&mut self, id: AnimationId) {
        self.initial = id;
    }

    /// 初始状态 ID。
    pub fn initial(&self) -> AnimationId {
        self.initial
    }

    /// 只读状态切片。
    pub fn states(&self) -> &[AnimationState] {
        &self.states
    }

    /// 只读转移规则切片。
    pub fn transitions(&self) -> &[Transition] {
        &self.transitions
    }

    /// 按名称查找状态 ID。
    pub fn state_id(&self, name: &str) -> Option<AnimationId> {
        self.state_names.get(name).copied()
    }

    /// 按名称查找事件 ID。
    pub fn trigger_id(&self, name: &str) -> Option<TriggerId> {
        self.trigger_names.get(name).copied()
    }

    /// 取状态定义。
    pub fn state(&self, id: AnimationId) -> Option<&AnimationState> {
        self.states.get(id.0 as usize)
    }

    /// 查找源状态在指定触发条件下的转移目标。
    pub fn transition(&self, from: AnimationId, trigger: TransitionTrigger) -> Option<AnimationId> {
        self.transitions
            .iter()
            .find(|t| t.from == from && t.trigger == trigger)
            .map(|t| t.to)
    }

    /// 校验所有状态/转移引用是否合法、帧索引是否在 [`SpriteSheet`] 范围内。
    pub fn validate(&self, sheet: &SpriteSheet) -> Result<(), AnimError> {
        if self.state(self.initial).is_none() {
            return Err(AnimError::InvalidState(self.initial));
        }
        for state in &self.states {
            for frame in &state.frames {
                if sheet.frame(frame.region).is_none() {
                    return Err(AnimError::InvalidRegion {
                        state: state.name.clone(),
                        frame: frame.region,
                    });
                }
            }
            for event in &state.events {
                if state.frames.is_empty() || event.frame as usize >= state.frames.len() {
                    return Err(AnimError::InvalidEvent {
                        state: state.name.clone(),
                        frame: event.frame,
                    });
                }
            }
        }
        for transition in &self.transitions {
            // 转移事件必须在源状态中真实存在，否则该规则永远不可达。
            if let TransitionTrigger::Event(trigger) = transition.trigger {
                let source = self
                    .state(transition.from)
                    .ok_or(AnimError::InvalidState(transition.from))?;
                if !source.events.iter().any(|e| e.trigger == trigger) {
                    return Err(AnimError::MissingEvent {
                        state: source.name.clone(),
                        trigger,
                    });
                }
            }
            if self.state(transition.to).is_none() {
                return Err(AnimError::InvalidState(transition.to));
            }
        }
        Ok(())
    }
}

impl Default for AnimationMachine {
    fn default() -> Self {
        Self::new()
    }
}

/// 帧动画定义或校验错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnimError {
    /// 引用了不存在的状态 ID。
    InvalidState(AnimationId),
    /// 帧索引超出精灵表范围。
    InvalidRegion {
        /// 状态名。
        state: String,
        /// 非法帧索引。
        frame: usize,
    },
    /// 事件指向不存在的帧。
    InvalidEvent {
        /// 状态名。
        state: String,
        /// 事件帧序号。
        frame: u32,
    },
    /// 转移依赖的事件在源状态中不存在。
    MissingEvent {
        /// 状态名。
        state: String,
        /// 事件 ID。
        trigger: TriggerId,
    },
}

impl std::fmt::Display for AnimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidState(id) => write!(f, "帧动画引用了不存在的状态：{:?}", id),
            Self::InvalidRegion { state, frame } => {
                write!(f, "动画状态「{state}」引用了越界的精灵帧：{frame}")
            }
            Self::InvalidEvent { state, frame } => {
                write!(f, "动画状态「{state}」的事件指向不存在的帧：{frame}")
            }
            Self::MissingEvent { state, trigger } => {
                write!(f, "动画状态「{state}」缺少转移所需事件：{trigger:?}")
            }
        }
    }
}

impl std::error::Error for AnimError {}

/// 控制器生命周期阶段。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ControllerState {
    /// 播放中。
    #[default]
    Playing,
    /// 暂停（保留当前帧与已消耗时间）。
    Paused,
    /// `Once` / `PingPong` 播放结束且无自动转移。
    Finished,
}

/// 控制器单步产出的 effect（由调用方执行副作用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControllerEffect {
    /// 进入了新的播放帧。
    Frame {
        /// 当前状态。
        state: AnimationId,
        /// 当前帧序号。
        frame: usize,
        /// 对应 [`SpriteSheet`] 区域索引。
        region: usize,
    },
    /// 进入帧时触发了事件。
    Event {
        /// 事件标识符。
        trigger: TriggerId,
    },
    /// 自动转移到了新状态。
    Transition {
        /// 原状态。
        from: AnimationId,
        /// 新状态。
        to: AnimationId,
    },
    /// 完成一个循环（`Repeat` 回到首帧 / `PingPong` 往返回到首帧）。
    Loop {
        /// 当前状态。
        state: AnimationId,
        /// 累计完成的循环数。
        loops: u32,
    },
    /// 当前状态播放结束且没有匹配转移。
    Finished {
        /// 结束的状态。
        state: AnimationId,
    },
}

/// 帧动画播放控制器（进度状态机，可被多个实例共享同一 [`AnimationMachine`]）。
#[derive(Clone, Debug)]
pub struct AnimationController {
    state: AnimationId,
    frame: usize,
    elapsed: f32,
    loops: u32,
    /// PingPong 播放方向：+1 前进，-1 倒放。
    direction: i8,
    phase: ControllerState,
    speed: f32,
    /// 尚未把初始帧的 Frame/Event effect 交给调用方。
    pending_enter: bool,
}

impl AnimationController {
    /// 从状态机初始状态创建控制器；首次 [`step`](Self::step) 会发出初始帧 effect。
    pub fn new(machine: &AnimationMachine) -> Self {
        Self {
            state: machine.initial(),
            frame: 0,
            elapsed: 0.0,
            loops: 0,
            direction: 1,
            phase: ControllerState::Playing,
            speed: 1.0,
            pending_enter: true,
        }
    }

    /// 当前状态 ID。
    pub fn state(&self) -> AnimationId {
        self.state
    }

    /// 当前帧序号。
    pub fn frame(&self) -> usize {
        self.frame
    }

    /// 当前帧已播放秒数。
    pub fn elapsed(&self) -> f32 {
        self.elapsed
    }

    /// 已完成的循环数。
    pub fn loops(&self) -> u32 {
        self.loops
    }

    /// 生命周期阶段。
    pub fn phase(&self) -> ControllerState {
        self.phase
    }

    /// 播放倍速（仅接受有限非负数；0 表示停帧）。
    pub fn set_speed(&mut self, speed: f32) {
        self.speed = if speed.is_finite() && speed >= 0.0 {
            speed
        } else {
            0.0
        };
    }

    /// 切到指定状态并重置帧进度；`emit` 接收进入首帧的 effect。
    pub fn play(
        &mut self,
        machine: &AnimationMachine,
        state: AnimationId,
        mut emit: impl FnMut(ControllerEffect),
    ) {
        self.state = state;
        self.frame = 0;
        self.elapsed = 0.0;
        self.loops = 0;
        self.direction = 1;
        self.pending_enter = false;
        self.phase = if machine.state(state).is_some() {
            ControllerState::Playing
        } else {
            ControllerState::Finished
        };
        self.emit_enter_frame(machine, &mut emit);
    }

    /// 暂停播放（保留帧进度）。
    pub fn pause(&mut self) {
        if self.phase == ControllerState::Playing {
            self.phase = ControllerState::Paused;
        }
    }

    /// 恢复播放。
    pub fn resume(&mut self) {
        if self.phase == ControllerState::Paused {
            self.phase = ControllerState::Playing;
        }
    }

    /// 当前帧在 [`SpriteSheet`] 中的区域索引。
    pub fn region_index(&self, machine: &AnimationMachine) -> Option<usize> {
        let state = machine.state(self.state)?;
        state.frames.get(self.frame).map(|f| f.region)
    }

    /// 当前帧在 [`SpriteSheet`] 中的像素区域。
    pub fn region(&self, machine: &AnimationMachine, sheet: &SpriteSheet) -> Option<AtlasRegion> {
        sheet.frame(self.region_index(machine)?)
    }

    /// 直接生成当前帧的 [`Sprite`]：`position` 为锚点，帧偏移与参数叠加其上。
    pub fn sprite(
        &self,
        machine: &AnimationMachine,
        sheet: &SpriteSheet,
        position: [f32; 2],
        z: f32,
    ) -> Option<Sprite> {
        let state = machine.state(self.state)?;
        let frame = state.frames.get(self.frame)?;
        let region = sheet.frame(frame.region)?;
        let (fw, fh) = sheet.frame_size();
        Some(
            Sprite::new(region)
                .position(position[0] + frame.offset[0], position[1] + frame.offset[1])
                .size(fw as f32, fh as f32)
                .tint(frame.tint)
                .z(z),
        )
    }

    /// 与 [`sprite`](Self::sprite) 相同，但帧索引直接查调用方提供的区域表（适合命名图集区域或动画瓦片）。
    pub fn sprite_from_regions(
        &self,
        machine: &AnimationMachine,
        regions: &[AtlasRegion],
        position: [f32; 2],
        z: f32,
    ) -> Option<Sprite> {
        let state = machine.state(self.state)?;
        let frame = state.frames.get(self.frame)?;
        let region = *regions.get(frame.region)?;
        Some(
            Sprite::new(region)
                .position(position[0] + frame.offset[0], position[1] + frame.offset[1])
                .size(region.width as f32, region.height as f32)
                .tint(frame.tint)
                .z(z),
        )
    }

    /// 用固定步长推进动画，依次发出帧、事件、转移与结束 effect。
    ///
    /// 同一 `dt` 序列在任意帧率下产生完全一致的帧与事件序列（逐帧消耗剩余时长，
    /// 不累积浮点误差）。转移链最多展开 64 次，防止事件环导致无限循环。
    pub fn step(
        &mut self,
        dt: f32,
        machine: &AnimationMachine,
        mut emit: impl FnMut(ControllerEffect),
    ) {
        if self.phase != ControllerState::Playing || !dt.is_finite() || dt <= 0.0 {
            return;
        }
        if self.pending_enter {
            self.pending_enter = false;
            self.emit_enter_frame(machine, &mut emit);
        }
        let mut remaining = dt * self.speed;
        if remaining <= 0.0 {
            return;
        }
        let mut guard = 0usize;
        while remaining > 0.0 && self.phase == ControllerState::Playing {
            guard += 1;
            if guard > 64 {
                break;
            }
            let Some(state) = machine.state(self.state) else {
                self.phase = ControllerState::Finished;
                emit(ControllerEffect::Finished { state: self.state });
                break;
            };
            if state.frames.is_empty() {
                self.finish_state(machine, &mut emit);
                break;
            }
            let frame = &state.frames[self.frame.min(state.frames.len() - 1)];
            let needed = frame.effective_duration() - self.elapsed;
            if remaining + 1e-6 < needed {
                self.elapsed += remaining;
                break;
            }
            remaining -= needed.max(0.0);
            self.elapsed = 0.0;
            if self.advance_frame(machine, state, &mut emit) {
                // 自动转移已切换到新状态，继续消费剩余 dt。
                continue;
            }
        }
    }

    /// 推进到下一帧，返回是否发生了自动转移。
    fn advance_frame(
        &mut self,
        machine: &AnimationMachine,
        state: &AnimationState,
        emit: &mut impl FnMut(ControllerEffect),
    ) -> bool {
        let count = state.frames.len();
        match state.loop_mode {
            LoopMode::Once => {
                if self.frame + 1 < count {
                    self.frame += 1;
                    self.emit_enter_frame(machine, emit);
                    false
                } else {
                    self.finish_state(machine, emit)
                }
            }
            LoopMode::Repeat => {
                self.frame = (self.frame + 1) % count;
                if self.frame == 0 {
                    self.loops = self.loops.saturating_add(1);
                    emit(ControllerEffect::Loop {
                        state: self.state,
                        loops: self.loops,
                    });
                }
                self.emit_enter_frame(machine, emit);
                false
            }
            LoopMode::PingPong => {
                if self.direction > 0 {
                    if self.frame + 1 < count {
                        self.frame += 1;
                    } else {
                        self.direction = -1;
                        if count > 1 {
                            self.frame -= 1;
                        } else {
                            self.loops = self.loops.saturating_add(1);
                            emit(ControllerEffect::Loop {
                                state: self.state,
                                loops: self.loops,
                            });
                        }
                    }
                } else if self.frame > 0 {
                    self.frame -= 1;
                } else {
                    self.direction = 1;
                    self.loops = self.loops.saturating_add(1);
                    emit(ControllerEffect::Loop {
                        state: self.state,
                        loops: self.loops,
                    });
                    // 掉头后立即进入下一帧，避免端点帧停留两个时长。
                    if count > 1 {
                        self.frame = 1;
                    }
                }
                self.emit_enter_frame(machine, emit);
                false
            }
        }
    }

    /// 状态结束：优先走 Complete 自动转移，否则进入 Finished 阶段。
    fn finish_state(
        &mut self,
        machine: &AnimationMachine,
        emit: &mut impl FnMut(ControllerEffect),
    ) -> bool {
        if let Some(target) = machine.transition(self.state, TransitionTrigger::Complete) {
            let from = self.state;
            self.enter_state(machine, target, emit);
            emit(ControllerEffect::Transition { from, to: target });
            return true;
        }
        self.phase = ControllerState::Finished;
        emit(ControllerEffect::Finished { state: self.state });
        false
    }

    /// 切换到新状态并发出首帧 effect（事件转移同时发出 Event effect）。
    fn enter_state(
        &mut self,
        machine: &AnimationMachine,
        target: AnimationId,
        emit: &mut impl FnMut(ControllerEffect),
    ) {
        self.state = target;
        self.frame = 0;
        self.elapsed = 0.0;
        self.loops = 0;
        self.direction = 1;
        self.pending_enter = false;
        self.phase = if machine.state(target).is_some() {
            ControllerState::Playing
        } else {
            ControllerState::Finished
        };
        self.emit_enter_frame(machine, emit);
    }

    /// 发出进入当前帧的 Frame 与 Event effect，并在有事件转移时立即切换状态。
    fn emit_enter_frame(
        &mut self,
        machine: &AnimationMachine,
        emit: &mut impl FnMut(ControllerEffect),
    ) {
        let Some(state) = machine.state(self.state) else {
            return;
        };
        let Some(frame) = state.frames.get(self.frame) else {
            return;
        };
        emit(ControllerEffect::Frame {
            state: self.state,
            frame: self.frame,
            region: frame.region,
        });
        let mut transition_to = None;
        for event in &state.events {
            if event.frame as usize != self.frame {
                continue;
            }
            emit(ControllerEffect::Event {
                trigger: event.trigger,
            });
            if transition_to.is_none() {
                transition_to =
                    machine.transition(self.state, TransitionTrigger::Event(event.trigger));
            }
        }
        if let Some(target) = transition_to {
            let from = self.state;
            self.enter_state(machine, target, emit);
            emit(ControllerEffect::Transition { from, to: target });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sprite::Atlas;

    /// 构造 4 帧精灵表用于状态机测试。
    fn sheet() -> SpriteSheet {
        SpriteSheet::new(
            Atlas::from_rgba(8, 8, vec![255; 8 * 8 * 4]).unwrap(),
            2,
            2,
            0,
        )
        .unwrap()
    }

    fn collect(
        controller: &mut AnimationController,
        dt: f32,
        machine: &AnimationMachine,
    ) -> Vec<ControllerEffect> {
        let mut effects = Vec::new();
        controller.step(dt, machine, |e| effects.push(e));
        effects
    }

    #[test]
    fn fixed_step_produces_deterministic_frames_and_events() {
        let mut machine = AnimationMachine::new();
        let land = machine.register_trigger("land");
        let idle = machine.add_state(
            AnimationState::new(
                "idle",
                vec![AnimationFrame::new(0, 0.25), AnimationFrame::new(1, 0.25)],
            )
            .loop_mode(LoopMode::Repeat)
            .event(1, land),
        );
        machine.set_initial(idle);
        let sheet = sheet();
        assert_eq!(machine.validate(&sheet), Ok(()));

        let mut a = AnimationController::new(&machine);
        let mut b = AnimationController::new(&machine);
        let effects_a = collect(&mut a, 1.0 / 60.0, &machine);
        let effects_b = collect(&mut b, 1.0 / 60.0, &machine);
        assert_eq!(effects_a, effects_b);
        assert_eq!(a.frame(), 0);

        let mut mid_effects = Vec::new();
        for _ in 0..15 {
            mid_effects.extend(collect(&mut a, 1.0 / 60.0, &machine));
            collect(&mut b, 1.0 / 60.0, &machine);
        }
        assert_eq!(a.frame(), 1);
        assert_eq!(b.frame(), 1);
        assert_eq!(a.region_index(&machine), Some(1));
        assert!(mid_effects.contains(&ControllerEffect::Event { trigger: land }));
        assert_eq!(a.loops(), 0);
        for _ in 0..15 {
            collect(&mut a, 1.0 / 60.0, &machine);
        }
        assert_eq!(a.frame(), 0);
        assert_eq!(a.loops(), 1);
    }

    #[test]
    fn once_completes_and_transitions_to_next_state() {
        let mut machine = AnimationMachine::new();
        let jump = machine.add_state(
            AnimationState::new(
                "jump",
                vec![AnimationFrame::new(0, 0.125), AnimationFrame::new(1, 0.125)],
            )
            .loop_mode(LoopMode::Once),
        );
        let idle = machine.add_state(
            AnimationState::new("idle", vec![AnimationFrame::new(2, 0.125)])
                .loop_mode(LoopMode::Repeat),
        );
        machine.add_transition(Transition {
            from: jump,
            to: idle,
            trigger: TransitionTrigger::Complete,
        });
        machine.set_initial(jump);
        let sheet = sheet();
        assert_eq!(machine.validate(&sheet), Ok(()));

        let mut controller = AnimationController::new(&machine);
        let effects = collect(&mut controller, 0.25, &machine);
        assert!(effects.contains(&ControllerEffect::Transition {
            from: jump,
            to: idle
        }));
        assert_eq!(controller.state(), idle);
        assert_eq!(controller.phase(), ControllerState::Playing);
        assert_eq!(controller.region_index(&machine), Some(2));
    }

    #[test]
    fn event_transition_fires_during_same_step() {
        let mut machine = AnimationMachine::new();
        let footstep = machine.register_trigger("footstep");
        let run = machine.add_state(
            AnimationState::new(
                "run",
                vec![AnimationFrame::new(0, 0.125), AnimationFrame::new(1, 0.125)],
            )
            .loop_mode(LoopMode::Repeat)
            .event(1, footstep),
        );
        let dust = machine.add_state(
            AnimationState::new("dust", vec![AnimationFrame::new(3, 0.5)])
                .loop_mode(LoopMode::Once),
        );
        machine.add_transition(Transition {
            from: run,
            to: dust,
            trigger: TransitionTrigger::Event(footstep),
        });
        machine.set_initial(run);
        let sheet = sheet();
        assert_eq!(machine.validate(&sheet), Ok(()));

        let mut controller = AnimationController::new(&machine);
        let effects = collect(&mut controller, 0.25, &machine);
        assert!(effects.contains(&ControllerEffect::Event { trigger: footstep }));
        assert!(effects.contains(&ControllerEffect::Transition {
            from: run,
            to: dust
        }));
        assert_eq!(controller.state(), dust);
        assert_eq!(controller.frame(), 0);
    }

    #[test]
    fn ping_pong_reverses_and_counts_full_cycle() {
        let mut machine = AnimationMachine::new();
        let id = machine.add_state(
            AnimationState::new(
                "pulse",
                vec![
                    AnimationFrame::new(0, 0.1),
                    AnimationFrame::new(1, 0.1),
                    AnimationFrame::new(2, 0.1),
                ],
            )
            .loop_mode(LoopMode::PingPong),
        );
        machine.set_initial(id);
        let mut controller = AnimationController::new(&machine);
        let mut sequence = vec![controller.frame()];
        for _ in 0..8 {
            collect(&mut controller, 0.1, &machine);
            sequence.push(controller.frame());
        }
        assert_eq!(sequence, vec![0, 1, 2, 1, 0, 1, 2, 1, 0]);
        assert_eq!(controller.loops(), 1);
        let mut effects = Vec::new();
        for _ in 0..3 {
            effects.extend(collect(&mut controller, 0.1, &machine));
        }
        assert_eq!(controller.loops(), 2);
        assert!(effects.contains(&ControllerEffect::Loop {
            state: id,
            loops: 2
        }));
    }

    #[test]
    fn pause_resume_speed_and_sprite_generation() {
        let mut machine = AnimationMachine::new();
        let id = machine.add_state(AnimationState::new(
            "idle",
            vec![AnimationFrame::new(1, 0.5).offset(3.0, -2.0)],
        ));
        machine.set_initial(id);
        let sheet = sheet();
        let mut controller = AnimationController::new(&machine);
        assert!(!collect(&mut controller, 1.0 / 120.0, &machine).is_empty());
        controller.pause();
        assert_eq!(controller.phase(), ControllerState::Paused);
        assert!(collect(&mut controller, 2.0, &machine).is_empty());
        controller.resume();
        controller.set_speed(0.0);
        assert!(collect(&mut controller, 2.0, &machine).is_empty());
        controller.set_speed(2.0);
        assert!(collect(&mut controller, 0.2, &machine).is_empty());
        let sprite = controller
            .sprite(&machine, &sheet, [10.0, 20.0], 4.0)
            .unwrap();
        assert_eq!(sprite.position, [13.0, 18.0]);
        assert_eq!(sprite.size, [4.0, 4.0]);
        assert_eq!(sprite.z, 4.0);
        let mut effects = Vec::new();
        controller.play(&machine, id, |e| effects.push(e));
        assert_eq!(
            effects,
            vec![ControllerEffect::Frame {
                state: id,
                frame: 0,
                region: 1
            }]
        );
    }

    #[test]
    fn validate_rejects_invalid_references() {
        let sheet = sheet();
        let mut machine = AnimationMachine::new();
        let st = machine.add_state(
            AnimationState::new("bad", vec![AnimationFrame::new(9, 0.1)]).event(0, TriggerId(0)),
        );
        machine.set_initial(st);
        assert!(matches!(
            machine.validate(&sheet),
            Err(AnimError::InvalidRegion { .. })
        ));

        let mut machine = AnimationMachine::new();
        let footstep = machine.register_trigger("footstep");
        let a = machine.add_state(AnimationState::new("a", vec![AnimationFrame::new(0, 0.1)]));
        let b = machine.add_state(AnimationState::new("b", vec![AnimationFrame::new(1, 0.1)]));
        machine.add_transition(Transition {
            from: a,
            to: b,
            trigger: TransitionTrigger::Event(footstep),
        });
        machine.set_initial(a);
        assert!(matches!(
            machine.validate(&sheet),
            Err(AnimError::MissingEvent { .. })
        ));
    }
}
