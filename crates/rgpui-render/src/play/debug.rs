//! 调试工具：性能 HUD 与确定性输入回放调试器（零新依赖、无系统时钟）。
//!
//! [`DebugHud`] 在 [`Telemetry`] 之上维护固定容量的帧时间/模拟耗时历史，输出
//! Unicode 迷你曲线与可直接放进 `div` 的多行文本；[`ReplayDebugger`] 在
//! [`InputRecorder`] / [`InputReplay`] 之上补齐显式状态机（录制 → 回放 →
//! 暂停/结束）、逐帧步进、倍速、跳帧重建与状态校验和对比，便于 bug 复现与
//! 确定性回归。

use std::collections::{BTreeMap, VecDeque};

use super::action::{ActionMap, InputEvent, InputKind, InputRecorder};
use super::telemetry::{FrameStats, Telemetry, TelemetryConfig};

/// 迷你曲线可选的指标。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudMetric {
    /// 真实帧时间（毫秒）。
    FrameTime,
    /// 模拟耗时（毫秒）。
    SimTime,
}

/// 性能 HUD 配置。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HudConfig {
    /// 迷你曲线保留的帧数（默认 60）。
    pub history: usize,
    /// 帧预算参考线（毫秒，默认 16.67 ≈ 60fps）。
    pub budget_ms: f32,
}

impl Default for HudConfig {
    fn default() -> Self {
        Self {
            history: 60,
            budget_ms: 1000.0 / 60.0,
        }
    }
}

impl HudConfig {
    /// 设置历史窗口长度。
    pub fn history(mut self, history: usize) -> Self {
        self.history = history.max(1);
        self
    }

    /// 设置帧预算参考线（毫秒）。
    pub fn budget_ms(mut self, budget_ms: f32) -> Self {
        self.budget_ms = budget_ms.max(0.0);
        self
    }
}

/// 性能 HUD：帧遥测 + 帧时间历史 + 文本化读数与迷你曲线。
#[derive(Clone, Debug)]
pub struct DebugHud {
    config: HudConfig,
    telemetry: Telemetry,
    frame_history: VecDeque<f32>,
    sim_history: VecDeque<f32>,
}

impl DebugHud {
    /// 用 HUD 配置与遥测配置创建采集器。
    pub fn new(config: HudConfig, telemetry: TelemetryConfig) -> Self {
        let history = config.history;
        Self {
            config,
            telemetry: Telemetry::new(telemetry),
            frame_history: VecDeque::with_capacity(history),
            sim_history: VecDeque::with_capacity(history),
        }
    }

    /// 当前 HUD 配置。
    pub fn config(&self) -> HudConfig {
        self.config
    }

    /// 记录一帧并更新历史窗口，返回最新遥测快照。
    pub fn record(
        &mut self,
        frame_dt: f32,
        sim_ms: f32,
        draw_calls: u32,
        sprites: u32,
        dropped: f32,
    ) -> FrameStats {
        let stats = self
            .telemetry
            .record(frame_dt, sim_ms, draw_calls, sprites, dropped);
        push_history(&mut self.frame_history, self.config.history, stats.frame_ms);
        push_history(&mut self.sim_history, self.config.history, stats.sim_ms);
        stats
    }

    /// 最近一次遥测快照。
    pub fn stats(&self) -> FrameStats {
        self.telemetry.stats()
    }

    /// 帧时间历史（毫秒，按时间升序）。
    pub fn frame_history(&self) -> &VecDeque<f32> {
        &self.frame_history
    }

    /// 模拟耗时历史（毫秒，按时间升序）。
    pub fn sim_history(&self) -> &VecDeque<f32> {
        &self.sim_history
    }

    /// 生成固定宽度的 Unicode 迷你曲线（右端为最新帧）。
    ///
    /// 纵轴上限取 `budget_ms` 与窗口最大值的较大者，因此超预算尖峰会顶格显示；
    /// 历史不足 `width` 帧时左侧用空格补齐。
    pub fn sparkline(&self, metric: HudMetric, width: usize) -> String {
        const BLOCKS: &[char] = &['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
        let values = match metric {
            HudMetric::FrameTime => &self.frame_history,
            HudMetric::SimTime => &self.sim_history,
        };
        let width = width.max(1);
        let max_value = values
            .iter()
            .copied()
            .fold(self.config.budget_ms, f32::max)
            .max(1e-3);
        let recent: Vec<f32> = values.iter().rev().take(width).copied().collect();
        let mut out = String::with_capacity(width * 3);
        for _ in recent.len()..width {
            out.push(' ');
        }
        for value in recent.iter().rev() {
            let level =
                ((value / max_value).clamp(0.0, 1.0) * (BLOCKS.len() - 1) as f32).round() as usize;
            out.push(BLOCKS[level.min(BLOCKS.len() - 1)]);
        }
        out
    }

    /// 生成多行 HUD 文本：统计行、帧时间曲线、模拟耗时曲线与可附加的自定义行。
    pub fn lines(&self, extra: &[String]) -> Vec<String> {
        let stats = self.stats();
        let mut lines = vec![
            stats.summary_line(),
            format!("frame {}", self.sparkline(HudMetric::FrameTime, 32)),
            format!("sim   {}", self.sparkline(HudMetric::SimTime, 32)),
        ];
        lines.extend(extra.iter().cloned());
        lines
    }

    /// 将多行文本合并为单个字符串，直接交给 `div` 显示（保留换行）。
    pub fn overlay_text(&self, extra: &[String]) -> String {
        self.lines(extra).join("\n")
    }

    /// 清空遥测与历史窗口。
    pub fn reset(&mut self) {
        self.telemetry.reset();
        self.frame_history.clear();
        self.sim_history.clear();
    }
}

/// 把新样本推入固定容量历史窗口。
fn push_history(history: &mut VecDeque<f32>, capacity: usize, value: f32) {
    if history.len() == capacity {
        history.pop_front();
    }
    history.push_back(value);
}

/// 回放调试器的显式状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReplayState {
    /// 正在采集实时输入事件。
    #[default]
    Recording,
    /// 按固定步回放已录制事件。
    Playing,
    /// 回放暂停（可单步推进）。
    Paused,
    /// 非循环回放到达末尾。
    Finished,
}

/// 回放调试器单步结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplayStep {
    /// 本步开始时的固定步序号。
    pub tick: u64,
    /// 本步注入的输入事件数。
    pub applied: usize,
    /// 推进后的状态。
    pub state: ReplayState,
}

/// 确定性输入回放调试器：录制、回放、逐帧步进、倍速、跳转与状态校验和。
#[derive(Clone, Debug, Default)]
pub struct ReplayDebugger {
    /// 按 `tick` 升序排列的录制事件。
    events: Vec<InputEvent>,
    /// 下一个待消费事件的下标。
    cursor: usize,
    /// 当前固定步序号。
    tick: u64,
    /// 每帧推进的固定步数（1..=8，用于倍速回放）。
    speed: u32,
    /// 回放是否循环。
    looping: bool,
    /// 显式状态。
    state: ReplayState,
    /// 录制器（仅在 `Recording` 状态下使用）。
    recorder: InputRecorder,
    /// 调用方在每步推入的世界状态校验和（按步序号索引）。
    snapshots: BTreeMap<u64, u64>,
    /// 录制期间记录的最大步序号，用于确定回放终点。
    last_recorded_tick: u64,
}

impl ReplayDebugger {
    /// 创建处于录制状态的调试器。
    pub fn new() -> Self {
        Self {
            speed: 1,
            ..Self::default()
        }
    }

    /// 直接用已有事件序列创建回放调试器。
    pub fn from_events(events: Vec<InputEvent>) -> Self {
        let mut events = events;
        events.sort_by_key(|event| event.tick);
        let last_recorded_tick = events.last().map(|event| event.tick).unwrap_or(0);
        Self {
            events,
            cursor: 0,
            tick: 0,
            speed: 1,
            looping: false,
            state: ReplayState::Playing,
            recorder: InputRecorder::new(),
            snapshots: BTreeMap::new(),
            last_recorded_tick,
        }
    }

    /// 当前状态。
    pub fn state(&self) -> ReplayState {
        self.state
    }

    /// 当前固定步序号。
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// 已录制的事件数。
    pub fn event_count(&self) -> usize {
        self.events.len()
    }

    /// 已录制的事件列表。
    pub fn events(&self) -> &[InputEvent] {
        &self.events
    }

    /// 当前倍速（1..=8）。
    pub fn speed(&self) -> u32 {
        self.speed
    }

    /// 设置倍速（钳制到 1..=8）。
    pub fn set_speed(&mut self, speed: u32) {
        self.speed = speed.clamp(1, 8);
    }

    /// 设置是否循环回放。
    pub fn set_looping(&mut self, looping: bool) {
        self.looping = looping;
    }

    /// 回放终点步序号（最后一个事件之后的一步）。
    pub fn end_tick(&self) -> u64 {
        self.last_recorded_tick.saturating_add(1)
    }

    /// 回放进度 `0..=1`。
    pub fn progress(&self) -> f32 {
        let end = self.end_tick().max(1);
        (self.tick as f32 / end as f32).clamp(0.0, 1.0)
    }

    /// 录制一个输入事件（仅在录制状态生效）。
    pub fn record(&mut self, event: InputEvent) {
        if self.state == ReplayState::Recording {
            self.last_recorded_tick = self.last_recorded_tick.max(event.tick);
            self.recorder.record(event);
        }
    }

    /// 结束录制并切入回放状态，返回按 `tick` 稳定排序的事件序列。
    pub fn finish_recording(&mut self) -> Vec<InputEvent> {
        let recorder = std::mem::take(&mut self.recorder);
        self.events = recorder.finish();
        self.cursor = 0;
        self.tick = 0;
        self.state = ReplayState::Playing;
        self.events.clone()
    }

    /// 暂停回放。
    pub fn pause(&mut self) {
        if matches!(self.state, ReplayState::Playing | ReplayState::Finished) {
            self.state = ReplayState::Paused;
        }
    }

    /// 继续回放（从结束态恢复时重建起点状态）。
    pub fn play(&mut self, map: &mut ActionMap) {
        if self.state == ReplayState::Finished {
            self.seek(map, 0);
        }
        if self.state != ReplayState::Recording {
            self.state = ReplayState::Playing;
        }
    }

    /// 暂停/继续切换。
    pub fn toggle(&mut self, map: &mut ActionMap) {
        if self.state == ReplayState::Playing {
            self.pause();
        } else {
            self.play(map);
        }
    }

    /// 推入当前固定步的世界状态校验和，用于对比两次回放是否一致。
    pub fn push_snapshot(&mut self, digest: u64) {
        self.snapshots.insert(self.tick, digest);
    }

    /// 查询某个固定步的状态校验和。
    pub fn snapshot_at(&self, tick: u64) -> Option<u64> {
        self.snapshots.get(&tick).copied()
    }

    /// 对比两次回放的事件与状态校验和是否逐项一致。
    pub fn matches(&self, other: &Self) -> bool {
        self.events == other.events && self.snapshots == other.snapshots
    }

    /// 推进一个真实渲染帧（按倍速执行 1..=8 个固定步），返回最后一步的结果。
    pub fn advance_frame(&mut self, map: &mut ActionMap) -> Option<ReplayStep> {
        if self.state != ReplayState::Playing {
            return None;
        }
        let mut step = None;
        for _ in 0..self.speed {
            step = Some(self.step(map));
            if self.state != ReplayState::Playing {
                break;
            }
        }
        step
    }

    /// 仅注入指定固定步的事件，不推进动作边沿。
    ///
    /// 供外部固定步长循环使用：调用方在每帧末尾自行调用 `ActionMap::step()`，
    /// 从而保证录制与回放的动作边沿保持同一节奏（包括一帧多个固定步的情况）。
    pub fn apply_tick(&mut self, map: &mut ActionMap, tick: u64) -> usize {
        if matches!(self.state, ReplayState::Recording | ReplayState::Finished) {
            return 0;
        }
        let applied = apply_events_at(&self.events, &mut self.cursor, map, tick);
        self.tick = tick + 1;
        if self.tick >= self.end_tick() {
            if self.looping {
                self.seek(map, 0);
                self.state = ReplayState::Playing;
            } else {
                self.state = ReplayState::Finished;
            }
        }
        applied
    }

    /// 推进单个固定步：注入本步事件 → 推进动作边沿 → 递增步序号。
    pub fn step(&mut self, map: &mut ActionMap) -> ReplayStep {
        if self.state == ReplayState::Recording {
            // 录制状态下只推进动作边沿，仍由调用方驱动模拟。
            map.step();
            let step = ReplayStep {
                tick: self.tick,
                applied: 0,
                state: self.state,
            };
            self.tick += 1;
            return step;
        }
        if self.state == ReplayState::Finished {
            return ReplayStep {
                tick: self.tick,
                applied: 0,
                state: self.state,
            };
        }
        let tick = self.tick;
        // 与 `InputReplay::apply_until` 一致：先让上一步的边沿收敛，再注入本步事件，
        // 使调用方在本步内仍能观察到 `JustPressed` / `JustReleased`。
        if tick > 0 {
            map.step();
        }
        let applied = apply_events_at(&self.events, &mut self.cursor, map, tick);
        self.tick = tick + 1;
        if self.tick >= self.end_tick() {
            if self.looping {
                self.seek(map, 0);
                self.state = ReplayState::Playing;
            } else {
                self.state = ReplayState::Finished;
            }
        }
        ReplayStep {
            tick,
            applied,
            state: self.state,
        }
    }

    /// 跳转到指定固定步，并从零重建 `ActionMap` 的动作状态。
    ///
    /// 重建方式为清空动作状态后逐帧重放 `0..target` 的全部事件并推进动作边沿，
    /// 因此无论之前处于哪个位置，跳到同一步得到的动作状态完全一致。
    pub fn seek(&mut self, map: &mut ActionMap, target: u64) {
        let target = target.min(self.end_tick().saturating_sub(1));
        self.tick = target;
        self.state = if self.state == ReplayState::Recording {
            ReplayState::Recording
        } else {
            ReplayState::Paused
        };
        self.rebuild_map_to(map, target);
    }

    /// 逐帧重放事件以重建目标步的动作状态（保留调用方的键位绑定）。
    fn rebuild_map_to(&mut self, map: &mut ActionMap, target: u64) {
        map.clear_state();
        let mut cursor = 0;
        for tick in 0..target {
            apply_events_at(&self.events, &mut cursor, map, tick);
            map.step();
        }
        self.cursor = cursor;
    }
}

/// 把 `tick` 时刻的全部事件注入动作映射。
fn apply_events_at(
    events: &[InputEvent],
    cursor: &mut usize,
    map: &mut ActionMap,
    tick: u64,
) -> usize {
    let mut applied = 0;
    while let Some(event) = events.get(*cursor) {
        if event.tick > tick {
            break;
        }
        apply_event(map, &event.kind);
        *cursor += 1;
        applied += 1;
    }
    applied
}

/// 注入单个输入边沿。
fn apply_event(map: &mut ActionMap, kind: &InputKind) {
    match kind {
        InputKind::Press(key) => map.press(key.clone()),
        InputKind::Release(key) => map.release(key.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rgpui::{Keystroke, MouseButton};

    use crate::play::action::{ActionId, InputKey};

    fn key(name: &str) -> InputKey {
        InputKey::key(Keystroke::parse(name).unwrap())
    }

    fn test_map() -> ActionMap {
        let mut map = ActionMap::new();
        map.bind(ActionId(1), [key("left"), key("a")]);
        map.bind(ActionId(2), [key("space")]);
        map.bind(ActionId(3), [InputKey::mouse(MouseButton::Left)]);
        map
    }

    /// HUD 统计窗口、曲线与自定义行确定性输出。
    #[test]
    fn hud_records_history_and_renders_sparkline() {
        let mut hud = DebugHud::new(
            HudConfig::default().history(4).budget_ms(20.0),
            TelemetryConfig::default().window(4).smoothing(1.0),
        );
        for dt in [0.01, 0.02, 0.04, 0.02] {
            hud.record(dt, 1.0, 2, 8, 0.0);
        }
        assert_eq!(hud.frame_history().len(), 4);
        assert_eq!(hud.sim_history().len(), 4);
        let spark = hud.sparkline(HudMetric::FrameTime, 8);
        assert_eq!(spark.chars().count(), 8);
        assert!(
            spark.starts_with("    "),
            "历史不足宽度时左侧补空格：{spark}"
        );
        assert!(spark.contains('█'), "40ms 尖峰应顶格显示：{spark}");
        assert!(spark.ends_with('▅'), "20ms 帧应落在预算线一半：{spark}");
        let text = hud.overlay_text(&["tick 42".to_owned()]);
        assert!(text.contains("FPS"));
        assert!(text.contains("tick 42"));
        assert_eq!(hud.overlay_text(&["tick 42".to_owned()]), text);
        hud.reset();
        assert!(hud.frame_history().is_empty());
        assert_eq!(hud.stats(), FrameStats::default());
    }

    /// 录制 → 回放与逐帧步进产生完全一致的动作序列。
    #[test]
    fn record_replay_and_step_produce_same_action_sequence() {
        let mut recorder = ReplayDebugger::new();
        recorder.record(InputEvent::press(0, key("left")));
        recorder.record(InputEvent::press(2, key("space")));
        recorder.record(InputEvent::release(3, key("left")));
        recorder.record(InputEvent::release(4, key("space")));
        let events = recorder.finish_recording();
        assert_eq!(events.len(), 4);
        assert_eq!(recorder.state(), ReplayState::Playing);

        let mut live = ReplayDebugger::from_events(events.clone());
        let mut map_live = test_map();
        let mut observed = Vec::new();
        for _ in 0..6 {
            live.step(&mut map_live);
            observed.push((
                map_live.just_pressed(ActionId(1)),
                map_live.is_down(ActionId(1)),
            ));
        }
        assert_eq!(
            observed,
            vec![
                (true, true),
                (false, true),
                (false, true),
                (false, false),
                (false, false),
                (false, false),
            ]
        );
        assert_eq!(live.state(), ReplayState::Finished);

        // 暂停后逐帧步进可精确停在任意一步。
        let mut stepping = ReplayDebugger::from_events(events);
        stepping.pause();
        let mut map_step = test_map();
        for _ in 0..3 {
            stepping.step(&mut map_step);
        }
        assert_eq!(stepping.tick(), 3);
        assert_eq!(
            map_step.phase(ActionId(1)),
            super::super::action::ActionPhase::Held
        );
        assert_eq!(stepping.advance_frame(&mut map_step), None);
        stepping.play(&mut map_step);
        assert_eq!(stepping.state(), ReplayState::Playing);
    }

    /// 跳转重建动作状态：从头逐帧推进与直接 jump 到同一步结果一致。
    #[test]
    fn seek_rebuilds_action_state_deterministically() {
        let events = vec![
            InputEvent::press(0, key("left")),
            InputEvent::press(1, InputKey::mouse(MouseButton::Left)),
            InputEvent::release(2, key("left")),
            InputEvent::press(4, key("a")),
            InputEvent::release(5, key("a")),
        ];
        let mut sequential = ReplayDebugger::from_events(events.clone());
        let mut map_seq = test_map();
        for _ in 0..4 {
            sequential.step(&mut map_seq);
        }
        assert_eq!(sequential.tick(), 4);

        let mut jumped = ReplayDebugger::from_events(events);
        let mut map_jump = test_map();
        jumped.seek(&mut map_jump, 4);
        assert_eq!(jumped.state(), ReplayState::Paused);
        assert_eq!(jumped.tick(), 4);
        assert_eq!(map_jump.is_down(ActionId(1)), map_seq.is_down(ActionId(1)));
        assert_eq!(
            map_jump.just_pressed(ActionId(1)),
            map_seq.just_pressed(ActionId(1))
        );
        assert_eq!(map_jump.is_down(ActionId(3)), map_seq.is_down(ActionId(3)));
    }

    /// `apply_tick` 与外部动作边沿节奏配合，录制与回放逐帧一致。
    #[test]
    fn apply_tick_matches_external_edge_cadence() {
        let events = vec![
            InputEvent::press(0, key("space")),
            InputEvent::release(2, key("space")),
        ];
        let mut debugger = ReplayDebugger::from_events(events);
        let mut map = test_map();
        let mut observed = Vec::new();
        for tick in 0..4u64 {
            debugger.apply_tick(&mut map, tick);
            observed.push((map.just_pressed(ActionId(2)), map.is_down(ActionId(2))));
            if tick % 2 == 1 {
                map.step();
            }
        }
        assert_eq!(
            observed,
            vec![(true, true), (true, true), (false, false), (false, false)]
        );
        assert_eq!(debugger.state(), ReplayState::Finished);
    }

    /// 倍速推进与循环回放、状态校验和对比。
    #[test]
    fn speed_loop_and_snapshot_comparison() {
        let events = vec![
            InputEvent::press(0, key("space")),
            InputEvent::release(1, key("space")),
        ];
        let mut fast = ReplayDebugger::from_events(events.clone());
        fast.set_speed(8);
        fast.set_looping(true);
        let mut map = test_map();
        let step = fast.advance_frame(&mut map);
        assert!(step.is_some());
        assert_eq!(fast.tick(), 0, "循环回放应回到起点");
        assert_eq!(fast.state(), ReplayState::Playing);

        let mut a = ReplayDebugger::from_events(events.clone());
        let mut b = ReplayDebugger::from_events(events);
        a.push_snapshot(0x1234);
        b.push_snapshot(0x1234);
        assert!(a.matches(&b));
        b.push_snapshot(0x5678);
        assert!(!a.matches(&b));
    }
}
