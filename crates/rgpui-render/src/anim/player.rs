//! 时间轴播放驱动：把核心 [`Animation`] 的进度接到任意 `IntoElement` 上。

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use rgpui::{
    Animation, AnimationElement, AnimationExt as _, App, ElementId, IntoElement,
    ParentElement as _, RenderOnce, Styled as _, Window, div,
};

use super::timeline::{EventId, Frame, Repeat, Timeline};

/// 把核心动画进度换算成本帧时间轴时间与新触发的事件。
///
/// `last` 为上一帧的时间轴时间；循环回到起点时 `current < last`，
/// [`Timeline::events_between`] 会把跨边界的事件一并补发。
fn sample_playback(timeline: &Timeline, delta: f32, last: Duration) -> (Duration, Vec<EventId>) {
    let factor = match timeline.repeat_mode() {
        Repeat::Once | Repeat::Infinite => 1.0,
        Repeat::Count(count) => count.max(1) as f32,
    };
    let raw = delta.clamp(0.0, 1.0) * factor;
    let duration = timeline.duration();
    let seconds = if raw >= factor {
        duration.as_secs_f32()
    } else {
        (raw.fract() * duration.as_secs_f32()).min(duration.as_secs_f32())
    };
    let current = Duration::from_secs_f32(seconds);
    let events = timeline.events_between(last, current);
    (current, events)
}

/// 时间轴对应的核心动画：强制线性缓动，让各段缓动完全由时间轴自己的关键帧决定。
fn timeline_animation(timeline: &Timeline) -> Animation {
    let duration = timeline.duration();
    match timeline.repeat_mode() {
        Repeat::Once => Animation::new(duration).with_easing(rgpui::linear),
        Repeat::Count(count) => Animation::new(duration * count.max(1)).with_easing(rgpui::linear),
        Repeat::Infinite => Animation::new(duration)
            .repeat_synced()
            .with_easing(rgpui::linear),
    }
}

/// 用时间轴逐帧构建任意元素，并在到达事件时间点时触发回调。
///
/// `render` 接收当前帧的 [`Frame`]，返回任意 `IntoElement`（例如 `SvgPath`、
/// `div` 或组合树）。驱动走核心 `AnimationExt::with_animation`，因此自动遵循
/// `App::reduce_motion()`：开启减少动态效果时静态呈现起始帧，不请求动画帧。
pub struct TimelinePlayer<E, F> {
    /// 动画状态键；同一父级下多个播放器应显式区分。
    id: ElementId,
    /// 被播放的时间轴。
    timeline: Timeline,
    /// 按帧构建元素的闭包。
    render: Rc<F>,
    /// 事件回调。
    on_event: Option<Rc<dyn Fn(EventId)>>,
    /// 上一帧的时间轴时间（用于事件去重与循环跨边界补发）。
    last_time: Rc<RefCell<Duration>>,
    /// 标记产出元素类型。
    marker: std::marker::PhantomData<fn() -> E>,
}

impl<E, F> TimelinePlayer<E, F>
where
    E: IntoElement + 'static,
    F: Fn(&Frame) -> E + 'static,
{
    /// 创建播放器；`render` 每帧按采样结果生成新元素。
    pub fn new(id: impl Into<ElementId>, timeline: Timeline, render: F) -> Self {
        Self {
            id: id.into(),
            timeline,
            render: Rc::new(render),
            on_event: None,
            last_time: Rc::new(RefCell::new(Duration::ZERO)),
            marker: std::marker::PhantomData,
        }
    }

    /// 注册时间轴事件回调（同一事件每轮播放只触发一次）。
    pub fn on_event(mut self, callback: impl Fn(EventId) + 'static) -> Self {
        self.on_event = Some(Rc::new(callback));
        self
    }
}

impl<E, F> IntoElement for TimelinePlayer<E, F>
where
    E: IntoElement + 'static,
    F: Fn(&Frame) -> E + 'static,
{
    type Element = rgpui::ViewElement<Self>;

    fn into_element(self) -> Self::Element {
        rgpui::ViewElement::new(self)
    }
}

impl<E, F> RenderOnce for TimelinePlayer<E, F>
where
    E: IntoElement + 'static,
    F: Fn(&Frame) -> E + 'static,
{
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let animation = timeline_animation(&self.timeline);
        let timeline = self.timeline;
        let render = self.render;
        let on_event = self.on_event;
        let last_time = self.last_time;
        let initial = render(&timeline.sample_at(Duration::ZERO));

        div().size_full().child(initial).with_animation(
            self.id,
            animation,
            move |_element, delta| {
                let previous = *last_time.borrow();
                let (current, events) = sample_playback(&timeline, delta, previous);
                *last_time.borrow_mut() = current;
                if let Some(callback) = on_event.as_ref() {
                    for event in events {
                        callback(event);
                    }
                }
                let frame = timeline.sample_at(current);
                div().size_full().child(render(&frame))
            },
        )
    }
}

/// 把时间轴绑定到已有元素的便捷 trait。
///
/// 与 [`TimelinePlayer`] 的区别：这里直接在元素自身上逐帧修改属性（如
/// `SvgPath::glow_style(...)` / `div().bg(...)`），不重建元素树；事件回调
/// 与计数循环请使用 [`TimelinePlayer`]。
pub trait TimelineBind: IntoElement + Sized + 'static {
    /// 用时间轴逐帧更新本元素属性。
    fn bind_timeline(
        self,
        id: impl Into<ElementId>,
        timeline: Timeline,
        bind: impl Fn(Self, &Frame) -> Self + 'static,
    ) -> AnimationElement<Self> {
        let animation = timeline_animation(&timeline);
        let last_time: Rc<RefCell<Duration>> = Rc::new(RefCell::new(Duration::ZERO));
        self.with_animation(id, animation, move |element, delta| {
            let previous = *last_time.borrow();
            let (current, _) = sample_playback(&timeline, delta, previous);
            *last_time.borrow_mut() = current;
            let frame = timeline.sample_at(current);
            bind(element, &frame)
        })
    }
}

impl<E: IntoElement + 'static> TimelineBind for E {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anim::timeline::{EventId, TrackId, Tween};

    /// 单次播放钳制在终点，事件在跨过时间点时只触发一次。
    #[test]
    fn once_playback_clamps_and_fires_events_once() {
        let timeline = Tween::new(TrackId(1), 0.0_f32, 1.0_f32, Duration::from_millis(1000))
            .into_timeline()
            .event(EventId(9), Duration::from_millis(400));
        let (t1, events1) = sample_playback(&timeline, 0.3, Duration::ZERO);
        assert!((t1.as_secs_f32() - 0.3).abs() < 1e-5);
        assert!(events1.is_empty());
        let (t2, events2) = sample_playback(&timeline, 0.5, t1);
        assert!((t2.as_secs_f32() - 0.5).abs() < 1e-5);
        assert_eq!(events2, vec![EventId(9)]);
        let (t3, events3) = sample_playback(&timeline, 1.0, t2);
        assert!((t3.as_secs_f32() - 1.0).abs() < 1e-5);
        assert!(events3.is_empty());
    }

    /// 计数循环在每轮边界回绕，并把跨边界事件补发一次。
    #[test]
    fn count_playback_wraps_and_reports_events() {
        let timeline = Tween::new(TrackId(1), 0.0_f32, 1.0_f32, Duration::from_millis(1000))
            .into_timeline()
            .event(EventId(3), Duration::from_millis(950))
            .repeat(Repeat::Count(2));
        let (t1, e1) = sample_playback(&timeline, 0.25, Duration::ZERO);
        assert!((t1.as_secs_f32() - 0.5).abs() < 1e-5);
        assert!(e1.is_empty());
        let (t2, e2) = sample_playback(&timeline, 0.55, t1);
        assert!((t2.as_secs_f32() - 0.1).abs() < 1e-5);
        assert_eq!(e2, vec![EventId(3)]);
        let (t3, e3) = sample_playback(&timeline, 1.0, t2);
        assert!((t3.as_secs_f32() - 1.0).abs() < 1e-5);
        assert_eq!(e3, vec![EventId(3)]);
    }
}
