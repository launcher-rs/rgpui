//! 可组合的关键帧时间轴：轨道、缓动、Tween、序列/并行与事件。
//!
//! 本模块建立在核心 `rgpui` 已有动画原语之上（`rgpui::Animation`、
//! `rgpui::animation::easings`、`rgpui::animation::Spring`），只补上
//! 「多条Typed轨道 + 时间轴事件 + 序列/并行组合」这一层，不重复实现物理或时钟。
//!
//! 时间轴本身是**纯数据**：求值只依赖显式传入的时间点，不读墙钟、不依赖窗口，
//! 因此可直接单测；驱动元素播放见 [`super::player`]。

use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use rgpui::animation::Spring;
use rgpui::{Hsla, Rgba};

/// 轨道标识符（调用方自建稳定编号，避免裸字符串键）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TrackId(pub u64);

/// 时间轴事件标识符。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EventId(pub u64);

/// 缓动曲线：可直接使用核心缓动函数或由核心 [`Spring`] 采样生成。
#[derive(Clone)]
pub struct Easing(Rc<dyn Fn(f32) -> f32>);

impl std::fmt::Debug for Easing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Easing(..)")
    }
}

impl Default for Easing {
    fn default() -> Self {
        Self::linear()
    }
}

impl Easing {
    /// 线性缓动（进度不失真，时间轴自身决定各段曲线）。
    pub fn linear() -> Self {
        Self(Rc::new(rgpui::linear))
    }

    /// 从闭包构造缓动曲线（输入与输出均为 0..=1）。
    pub fn new(f: impl Fn(f32) -> f32 + 'static) -> Self {
        Self(Rc::new(f))
    }

    /// 从核心缓动函数指针构造（如 `rgpui::ease_out_cubic`、
    /// `rgpui::animation::easings::ease_out_back`）。
    pub fn from_fn(f: fn(f32) -> f32) -> Self {
        Self(Rc::new(f))
    }

    /// 用核心 [`Spring`] 在给定时长内采样出归一化缓动曲线。
    ///
    /// 依旧复用核心弹簧的解析解，预采样 256 点后线性插值，保证任意帧率下
    /// 采样结果一致且时间轴可跨帧复用。
    pub fn spring(spring: Spring, duration: Duration) -> Self {
        const SAMPLES: usize = 256;
        let dt = duration.as_secs_f32() / SAMPLES as f32;
        let mut motion = spring.with_target(1.0);
        let mut curve = Vec::with_capacity(SAMPLES + 1);
        curve.push(motion.position);
        for _ in 0..SAMPLES {
            let _ = motion.tick(dt);
            curve.push(motion.position);
        }
        let last = curve[SAMPLES].max(1e-6);
        let points: Rc<[f32]> = curve
            .into_iter()
            .map(|value| (value / last).clamp(0.0, 1.0))
            .collect();
        Self(Rc::new(move |t| {
            let scaled = t.clamp(0.0, 1.0) * SAMPLES as f32;
            let index = (scaled.floor() as usize).min(SAMPLES - 1);
            let frac = scaled - index as f32;
            points[index] + (points[index + 1] - points[index]) * frac
        }))
    }

    /// 求值并把输入钳制到 0..=1。
    pub fn apply(&self, t: f32) -> f32 {
        (self.0)(t.clamp(0.0, 1.0))
    }
}

/// 关键帧值：覆盖位置/尺寸/缩放/旋转/路径参数（浮点）、颜色与二维位移。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value {
    /// 单个标量（透明度、缩放、旋转角、描边宽度、发光半径/强度、渐变角度等）。
    Float(f32),
    /// 二维偏移（逻辑单位，由绑定方决定像素或视口单位）。
    Point { x: f32, y: f32 },
    /// 颜色（在 RGBA 空间插值，避免色相环绕跳变）。
    Color(Hsla),
}

impl Value {
    /// 同类型值按 `t`（已缓动）插值；类型不同时保持 `self` 不变。
    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        match (self, other) {
            (Self::Float(a), Self::Float(b)) => Self::Float(a + (b - a) * t),
            (Self::Point { x: ax, y: ay }, Self::Point { x: bx, y: by }) => Self::Point {
                x: ax + (bx - ax) * t,
                y: ay + (by - ay) * t,
            },
            (Self::Color(a), Self::Color(b)) => {
                let ca = a.to_rgb();
                let cb = b.to_rgb();
                Self::Color(Hsla::from(Rgba {
                    r: ca.r + (cb.r - ca.r) * t,
                    g: ca.g + (cb.g - ca.g) * t,
                    b: ca.b + (cb.b - ca.b) * t,
                    a: ca.a + (cb.a - ca.a) * t,
                }))
            }
            (current, _) => current,
        }
    }
}

impl From<f32> for Value {
    fn from(value: f32) -> Self {
        Self::Float(value)
    }
}

impl From<Hsla> for Value {
    fn from(value: Hsla) -> Self {
        Self::Color(value)
    }
}

impl From<Rgba> for Value {
    fn from(value: Rgba) -> Self {
        Self::Color(Hsla::from(value))
    }
}

/// 单个关键帧：`time` 为从时间轴起点起算的非负时间。
#[derive(Clone, Debug)]
pub struct Keyframe {
    /// 关键帧时间（秒，非负）。
    pub time: f32,
    /// 关键帧目标值。
    pub value: Value,
    /// 从本关键帧到下一关键帧使用的缓动曲线。
    pub easing: Easing,
}

impl Keyframe {
    /// 创建关键帧，默认线性缓动。
    pub fn new(time: Duration, value: impl Into<Value>) -> Self {
        Self {
            time: time.as_secs_f32().max(0.0),
            value: value.into(),
            easing: Easing::linear(),
        }
    }

    /// 设置从本关键帧出发的缓动曲线。
    pub fn easing(mut self, easing: Easing) -> Self {
        self.easing = easing;
        self
    }
}

/// 一条命名轨道：相同时间重复的关键帧保留最后一个。
#[derive(Clone, Debug)]
pub struct Track {
    /// 轨道标识符。
    pub id: TrackId,
    /// 按时间升序排列的关键帧。
    pub keyframes: Vec<Keyframe>,
}

impl Track {
    /// 创建空轨道。
    pub fn new(id: TrackId) -> Self {
        Self {
            id,
            keyframes: Vec::new(),
        }
    }

    /// 用给定关键帧创建轨道（自动按时间排序并合并重复时间）。
    pub fn with_keyframes(id: TrackId, mut keyframes: Vec<Keyframe>) -> Self {
        Self::normalize(&mut keyframes);
        Self { id, keyframes }
    }

    /// 追加一个关键帧并规范化排序；重复时间保留后写入的帧。
    pub fn keyframe(mut self, time: Duration, value: impl Into<Value>) -> Self {
        self.keyframes.push(Keyframe::new(time, value));
        Self::normalize(&mut self.keyframes);
        self
    }

    /// 追加一个带缓动的关键帧。
    pub fn eased_keyframe(
        mut self,
        time: Duration,
        value: impl Into<Value>,
        easing: Easing,
    ) -> Self {
        let mut frame = Keyframe::new(time, value);
        frame.easing = easing;
        self.keyframes.push(frame);
        Self::normalize(&mut self.keyframes);
        self
    }

    fn normalize(keyframes: &mut Vec<Keyframe>) {
        keyframes.sort_by(|a, b| a.time.total_cmp(&b.time));
        // 从后往前去重，保证同一时间保留最后一个关键帧。
        for index in (1..keyframes.len()).rev() {
            if (keyframes[index].time - keyframes[index - 1].time).abs() <= f32::EPSILON {
                keyframes.remove(index - 1);
            }
        }
    }

    /// 按时间求值；起点前保持首帧、终点后保持末帧，空轨道返回 `None`。
    pub fn sample(&self, time: f32) -> Option<Value> {
        let first = self.keyframes.first()?;
        if time <= first.time {
            return Some(first.value);
        }
        let last = self.keyframes.last()?;
        if time >= last.time {
            return Some(last.value);
        }
        for pair in self.keyframes.windows(2) {
            let (from, to) = (&pair[0], &pair[1]);
            if time <= to.time {
                let span = to.time - from.time;
                if span <= f32::EPSILON {
                    return Some(to.value);
                }
                let local = ((time - from.time) / span).clamp(0.0, 1.0);
                return Some(from.value.lerp(to.value, from.easing.apply(local)));
            }
        }
        Some(last.value)
    }

    /// 把整个轨道按 `offset` 秒平移（序列组合使用）。
    pub fn shifted(&self, offset: f32) -> Self {
        let mut shifted = self.clone();
        for frame in &mut shifted.keyframes {
            frame.time += offset;
        }
        shifted
    }
}

/// 单段补间：由起止值与缓动生成一条两关键帧轨道。
#[derive(Clone, Debug)]
pub struct Tween {
    /// 目标轨道。
    pub id: TrackId,
    /// 起始值。
    pub from: Value,
    /// 结束值。
    pub to: Value,
    /// 补间时长。
    pub duration: Duration,
    /// 补间缓动曲线。
    pub easing: Easing,
}

impl Tween {
    /// 创建从 `from` 到 `to` 的线性补间。
    pub fn new(
        id: TrackId,
        from: impl Into<Value>,
        to: impl Into<Value>,
        duration: Duration,
    ) -> Self {
        Self {
            id,
            from: from.into(),
            to: to.into(),
            duration,
            easing: Easing::linear(),
        }
    }

    /// 设置补间缓动曲线。
    pub fn easing(mut self, easing: Easing) -> Self {
        self.easing = easing;
        self
    }

    /// 转成轨道（起点在 0 秒）。
    pub fn into_track(self) -> Track {
        Track::with_keyframes(
            self.id,
            vec![
                Keyframe {
                    time: 0.0,
                    value: self.from,
                    easing: self.easing.clone(),
                },
                Keyframe {
                    time: self.duration.as_secs_f32().max(0.0),
                    value: self.to,
                    easing: Easing::linear(),
                },
            ],
        )
    }

    /// 转成只包含该补间的时间轴。
    pub fn into_timeline(self) -> Timeline {
        let duration = self.duration;
        Timeline::new(duration).track(self.into_track())
    }
}

/// 时间轴事件（到达时由播放器回调一次）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimelineEvent {
    /// 事件标识符。
    pub id: EventId,
    /// 触发时间（秒，非负）。
    pub time: f32,
}

/// 时间轴重复方式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Repeat {
    /// 仅播放一次。
    #[default]
    Once,
    /// 播放指定次数（0 次按 1 次处理）。
    Count(u32),
    /// 无限循环，与核心全局时钟锁相。
    Infinite,
}

/// 一帧采样结果：当前时间、归一化进度与所有轨道的值。
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    /// 本帧时间。
    pub time: Duration,
    /// 本帧在当前时间轴内的归一化进度（0..=1）。
    pub progress: f32,
    /// 各轨道求值结果。
    pub values: BTreeMap<TrackId, Value>,
}

impl Frame {
    /// 读取任意轨道值。
    pub fn value(&self, id: TrackId) -> Option<Value> {
        self.values.get(&id).copied()
    }

    /// 读取浮点轨道值，缺失时返回 `default`。
    pub fn float(&self, id: TrackId, default: f32) -> f32 {
        match self.value(id) {
            Some(Value::Float(value)) => value,
            _ => default,
        }
    }

    /// 读取二维偏移轨道值，缺失时返回 `default`。
    pub fn point(&self, id: TrackId, default: (f32, f32)) -> (f32, f32) {
        match self.value(id) {
            Some(Value::Point { x, y }) => (x, y),
            _ => default,
        }
    }

    /// 读取颜色轨道值，缺失时返回 `default`。
    pub fn color(&self, id: TrackId, default: Hsla) -> Hsla {
        match self.value(id) {
            Some(Value::Color(color)) => color,
            _ => default,
        }
    }
}

/// 可组合的关键帧时间轴：多条轨道 + 事件 + 序列/并行/延迟。
#[derive(Clone, Debug)]
pub struct Timeline {
    /// 总时长（秒，非负）。
    duration: f32,
    /// 轨道列表（后续同 ID 轨道在采样时覆盖前者）。
    tracks: Vec<Track>,
    /// 事件列表。
    events: Vec<TimelineEvent>,
    /// 重复方式。
    repeat: Repeat,
}

impl Timeline {
    /// 创建指定时长的时间轴。
    pub fn new(duration: Duration) -> Self {
        Self {
            duration: duration.as_secs_f32().max(0.0),
            tracks: Vec::new(),
            events: Vec::new(),
            repeat: Repeat::Once,
        }
    }

    /// 添加一条轨道。
    pub fn track(mut self, track: Track) -> Self {
        self.tracks.push(track);
        self
    }

    /// 添加一个补间轨道。
    pub fn tween(self, tween: Tween) -> Self {
        self.track(tween.into_track())
    }

    /// 在指定时间注册事件。
    pub fn event(mut self, id: EventId, at: Duration) -> Self {
        self.events.push(TimelineEvent {
            id,
            time: at.as_secs_f32().max(0.0),
        });
        self.events.sort_by(|a, b| a.time.total_cmp(&b.time));
        self
    }

    /// 设置重复方式。
    pub fn repeat(mut self, repeat: Repeat) -> Self {
        self.repeat = repeat;
        self
    }

    /// 总时长。
    pub fn duration(&self) -> Duration {
        Duration::from_secs_f32(self.duration)
    }

    /// 重复方式。
    pub fn repeat_mode(&self) -> Repeat {
        self.repeat
    }

    /// 整条时间轴延后 `by` 秒播放（轨道与事件同步平移）。
    pub fn delay(mut self, by: Duration) -> Self {
        let offset = by.as_secs_f32().max(0.0);
        for track in &mut self.tracks {
            for frame in &mut track.keyframes {
                frame.time += offset;
            }
        }
        for event in &mut self.events {
            event.time += offset;
        }
        self.duration += offset;
        self
    }

    /// 串联两段动画：先播完 `self`，再播 `other`（重复方式取后者，若后者为一次则沿用前者）。
    pub fn then(mut self, other: Timeline) -> Self {
        let offset = self.duration;
        self.tracks
            .extend(other.tracks.into_iter().map(|track| track.shifted(offset)));
        self.events
            .extend(other.events.into_iter().map(|mut event| {
                event.time += offset;
                event
            }));
        self.duration += other.duration;
        self.repeat = if other.repeat == Repeat::Once {
            self.repeat
        } else {
            other.repeat
        };
        self.events.sort_by(|a, b| a.time.total_cmp(&b.time));
        self
    }

    /// 顺序拼接多段时间轴。
    pub fn sequence(timelines: impl IntoIterator<Item = Timeline>) -> Self {
        timelines
            .into_iter()
            .fold(Self::new(Duration::ZERO), |acc, next| acc.then(next))
    }

    /// 并行播放多段时间轴：总时长取最长者，轨道与事件在 0 点叠加。
    ///
    /// 不同时间轴若使用相同 [`TrackId`]，后加入者覆盖先加入者；建议并行时为
    /// 不同属性分配独立 ID。
    pub fn parallel(timelines: impl IntoIterator<Item = Timeline>) -> Self {
        let mut result = Self::new(Duration::ZERO);
        let mut repeat = Repeat::Once;
        for timeline in timelines {
            result.duration = result.duration.max(timeline.duration);
            result.tracks.extend(timeline.tracks);
            result.events.extend(timeline.events);
            if timeline.repeat != Repeat::Once && repeat == Repeat::Once {
                repeat = timeline.repeat;
            }
        }
        result.repeat = repeat;
        result.events.sort_by(|a, b| a.time.total_cmp(&b.time));
        result
    }

    /// 按时间求值：时间点会被钳制到 `0..=duration`。
    pub fn sample_at(&self, time: Duration) -> Frame {
        let time = time.as_secs_f32().clamp(0.0, self.duration);
        let progress = if self.duration <= f32::EPSILON {
            1.0
        } else {
            (time / self.duration).clamp(0.0, 1.0)
        };
        let mut values = BTreeMap::new();
        for track in &self.tracks {
            if let Some(value) = track.sample(time) {
                values.insert(track.id, value);
            }
        }
        Frame {
            time: Duration::from_secs_f32(time),
            progress,
            values,
        }
    }

    /// 返回 `(from, to]` 区间内触发的事件（按时间升序）。
    ///
    /// 若 `to < from`（循环回到起点），返回 `(from, duration]` 与 `[0, to]` 的并集。
    pub fn events_between(&self, from: Duration, to: Duration) -> Vec<EventId> {
        let start = from.as_secs_f32().max(0.0);
        let end = to.as_secs_f32().max(0.0);
        let mut crossed: Vec<(f32, EventId)> = self
            .events
            .iter()
            .filter(|event| {
                if end >= start {
                    event.time > start && event.time <= end
                } else {
                    event.time > start || event.time <= end
                }
            })
            .map(|event| (event.time, event.id))
            .collect();
        crossed.sort_by(|a, b| a.0.total_cmp(&b.0));
        crossed.into_iter().map(|(_, id)| id).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rgpui::{animation::easings::ease_out_back, ease_out_cubic, rgb};

    /// 关键帧插值：缓动作用于段内局部进度，端点外保持首/末值。
    #[test]
    fn track_samples_keyframes_with_segment_easing() {
        let track = Track::with_keyframes(
            TrackId(1),
            vec![
                Keyframe::new(Duration::ZERO, 0.0_f32).easing(Easing::from_fn(ease_out_cubic)),
                Keyframe::new(Duration::from_millis(1000), 100.0_f32),
            ],
        );
        assert_eq!(track.sample(-1.0), Some(Value::Float(0.0)));
        assert_eq!(track.sample(0.0), Some(Value::Float(0.0)));
        assert_eq!(track.sample(1.0), Some(Value::Float(100.0)));
        assert_eq!(track.sample(5.0), Some(Value::Float(100.0)));
        // ease_out_cubic(0.5) = 0.875
        let mid = track.sample(0.5);
        assert!(matches!(mid, Some(Value::Float(v)) if (v - 87.5).abs() < 0.01));
    }

    /// 同一时间重复关键帧时保留最后一个，且顺序稳定。
    #[test]
    fn track_normalizes_duplicate_times() {
        let track = Track::new(TrackId(2))
            .keyframe(Duration::from_millis(500), 10.0_f32)
            .keyframe(Duration::from_millis(500), 30.0_f32)
            .keyframe(Duration::ZERO, 0.0_f32);
        assert_eq!(track.keyframes.len(), 2);
        assert_eq!(track.sample(0.5), Some(Value::Float(30.0)));
    }

    /// 颜色与二维偏移插值在 RGBA 空间平滑过渡。
    #[test]
    fn value_lerps_color_and_point() {
        let a = Value::Color(rgb(0xff0000).into());
        let b = Value::Color(rgb(0x0000ff).into());
        let Some(Value::Color(mid)) = a.lerp(b, 0.5).into() else {
            panic!("同类型颜色应插值");
        };
        let rgb_mid = mid.to_rgb();
        assert!((rgb_mid.r - 0.5).abs() < 0.01);
        assert!((rgb_mid.b - 0.5).abs() < 0.01);

        let p = Value::Point { x: 0.0, y: 10.0 }.lerp(Value::Point { x: 20.0, y: 30.0 }, 0.25);
        assert_eq!(p, Value::Point { x: 5.0, y: 15.0 });
        assert_eq!(p.lerp(Value::Float(1.0), 0.5), p);
    }

    /// Spring 缓动从 0 单调起步并在终点收敛到 1。
    #[test]
    fn spring_easing_starts_at_zero_and_ends_at_one() {
        let easing = Easing::spring(Spring::snappy(), Duration::from_millis(600));
        assert!(easing.apply(0.0).abs() < 1e-3);
        assert!((easing.apply(1.0) - 1.0).abs() < 1e-3);
        assert!(easing.apply(0.2) > 0.0);
    }

    /// 序列与并行组合：时间平移、总时长与事件范围正确。
    #[test]
    fn sequence_and_parallel_compose_tracks_and_events() {
        let first = Tween::new(TrackId(1), 0.0_f32, 10.0_f32, Duration::from_millis(1000))
            .easing(Easing::from_fn(ease_out_back))
            .into_timeline()
            .event(EventId(1), Duration::from_millis(500));
        let second =
            Tween::new(TrackId(2), 0.0_f32, 1.0_f32, Duration::from_millis(500)).into_timeline();

        let seq = first.clone().then(second.clone());
        assert_eq!(seq.duration(), Duration::from_millis(1500));
        assert_eq!(seq.sample_at(Duration::ZERO).float(TrackId(1), -1.0), 0.0);
        assert_eq!(
            seq.sample_at(Duration::from_millis(1500))
                .float(TrackId(2), -1.0),
            1.0
        );
        assert_eq!(
            seq.events_between(Duration::ZERO, Duration::from_millis(1500)),
            vec![EventId(1)]
        );

        let par = Timeline::parallel([first, second]);
        assert_eq!(par.duration(), Duration::from_millis(1000));
        assert_eq!(
            par.sample_at(Duration::from_millis(1000))
                .float(TrackId(2), -1.0),
            1.0
        );
    }

    /// 延迟同步平移轨道与事件；重复播放跨越边界时事件不丢不重。
    #[test]
    fn delay_and_event_wrap_are_consistent() {
        let timeline = Tween::new(TrackId(1), 0.0_f32, 1.0_f32, Duration::from_millis(1000))
            .into_timeline()
            .event(EventId(7), Duration::from_millis(200))
            .event(EventId(8), Duration::from_millis(950))
            .delay(Duration::from_millis(500));
        assert_eq!(timeline.duration(), Duration::from_millis(1500));
        assert_eq!(
            timeline.events_between(Duration::ZERO, Duration::from_millis(1500)),
            vec![EventId(7), EventId(8)]
        );
        // 回绕时只补发 (1.4, 1.5] 与 [0, 0.1] 内的事件（1.2s 的事件已被跳过）。
        assert_eq!(
            timeline.events_between(Duration::from_millis(1400), Duration::from_millis(100)),
            vec![EventId(8)]
        );
        assert!(
            timeline
                .events_between(Duration::from_millis(800), Duration::from_millis(1000))
                .is_empty()
        );
    }
}
