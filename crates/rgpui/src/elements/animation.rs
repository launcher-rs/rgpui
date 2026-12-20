//! 动画元素，提供基础动画框架，支持弹性动画、时间驱动和帧回调。

use crate::scheduler::Instant;
use std::{cell::Cell, rc::Rc, time::Duration};

use crate::{
    AnyElement, App, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    ParentElement, Window,
};

pub use easing::*;
use smallvec::SmallVec;

/// 内部不变量：值为 `None` 说明前提被破坏（元素 id 缺失、回调被重复取用等），必须立刻暴露。
///
/// 统一走这里而不是散落的 `unwrap`：语义与原先一致（同样 panic），但把「这是不变量
/// 断言」的意图写进调用点，模块级 `deny` 仍能拦住随手写的 unwrap。
#[inline]
#[allow(clippy::panic)] // 不变量断言：前提被破坏必须立刻暴露
fn invariant<T>(value: Option<T>, message: &str) -> T {
    match value {
        Some(value) => value,
        None => panic!("{message}"),
    }
}

/// 一个可以应用于元素的动画。
#[derive(Clone)]
pub struct Animation {
    /// 动画持续时间
    pub duration: Duration,
    /// 动画结束后是否循环
    pub oneshot: bool,
    /// 是否从共享时钟派生相位。参见 [`Animation::repeat_synced`]。
    pub synced: bool,
    /// 接受 0 到 1 之间的 delta 值，根据给定的缓动函数返回新的 delta 值。
    pub easing: Rc<dyn Fn(f32) -> f32>,
    /// 该动画每秒最多重新渲染的次数。
    /// 当为 `None` 时，动画会在每一帧重新渲染。
    pub max_fps: Option<f32>,
}

impl Animation {
    /// 创建一个具有指定持续时间的新动画。
    /// 默认情况下动画仅播放一次，并使用线性缓动函数。
    pub fn new(duration: Duration) -> Self {
        Self {
            duration,
            oneshot: true,
            synced: false,
            easing: Rc::new(linear),
            max_fps: None,
        }
    }

    /// 设置动画结束后循环播放。
    pub fn repeat(mut self) -> Self {
        self.oneshot = false;
        self
    }

    /// 设置动画结束后循环播放，并与整个 [`App`] 共享的时钟相位锁定。
    pub fn repeat_synced(mut self) -> Self {
        self.oneshot = false;
        self.synced = true;
        self
    }

    /// 设置此动画使用的缓动函数。
    /// 缓动函数接受 0 到 1 之间的时间 delta 值，返回新的 delta 值。
    pub fn with_easing(mut self, easing: impl Fn(f32) -> f32 + 'static) -> Self {
        self.easing = Rc::new(easing);
        self
    }

    /// 限制该动画的渲染频率。不再每帧重渲染，而是安排在当前帧之后
    /// `1 / max_fps` 秒再渲染。非有限或非正数的值会被忽略。
    pub fn with_max_fps(mut self, max_fps: f32) -> Self {
        self.max_fps = Some(max_fps);
        self
    }
}

/// 一个扩展 trait，用于为元素和组件添加动画包装器。
///
/// 通过此 trait 渲染的动画会自动遵守
/// [`App::reduce_motion`](crate::App::reduce_motion)：启用时，
/// 元素将以静态状态渲染（单次动画显示结束状态，循环动画显示起始状态），
/// 且不会调度动画帧。
pub trait AnimationExt {
    /// 使用动画渲染此组件或元素
    fn with_animation(
        self,
        id: impl Into<ElementId>,
        animation: Animation,
        animator: impl Fn(Self, f32) -> Self + 'static,
    ) -> AnimationElement<Self>
    where
        Self: Sized,
    {
        AnimationElement {
            id: id.into(),
            element: Some(self),
            animator: Box::new(move |this, _, value| animator(this, value)),
            animations: smallvec::smallvec![animation],
        }
    }

    /// 使用动画链渲染此组件或元素
    fn with_animations(
        self,
        id: impl Into<ElementId>,
        animations: Vec<Animation>,
        animator: impl Fn(Self, usize, f32) -> Self + 'static,
    ) -> AnimationElement<Self>
    where
        Self: Sized,
    {
        AnimationElement {
            id: id.into(),
            element: Some(self),
            animator: Box::new(animator),
            animations: animations.into(),
        }
    }
}

impl<E: IntoElement + 'static> AnimationExt for E {}

/// 一个将动画应用于另一个元素的 RGPUI 元素
pub struct AnimationElement<E> {
    id: ElementId,
    element: Option<E>,
    animations: SmallVec<[Animation; 1]>,
    animator: Box<dyn Fn(E, usize, f32) -> E + 'static>,
}

impl<E: ParentElement> ParentElement for AnimationElement<E> {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        let Some(element) = &mut self.element else {
            return;
        };

        element.extend(elements);
    }
}

impl<E> AnimationElement<E> {
    /// 对被动画的元素应用给定函数后，返回新的 [`AnimationElement<E>`]。
    pub fn map_element(mut self, f: impl FnOnce(E) -> E) -> AnimationElement<E> {
        self.element = self.element.map(f);
        self
    }
}

impl<E: IntoElement + 'static> IntoElement for AnimationElement<E> {
    type Element = AnimationElement<E>;

    fn into_element(self) -> Self::Element {
        self
    }
}

struct AnimationState {
    start: Instant,
    animation_ix: usize,
    /// 是否已安排了节流后的重渲染（参见 [`Animation::with_max_fps`]），
    /// 以避免重叠渲染叠加多余的定时器。
    delayed_frame_pending: Rc<Cell<bool>>,
}

impl<E: IntoElement + 'static> Element for AnimationElement<E> {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (crate::LayoutId, Self::RequestLayoutState) {
        // id() 恒返回 Some，框架必带元素 id
        window.with_element_state(
            invariant(global_id, "动画元素：元素必有 id"),
            |state, window| {
                let mut state = state.unwrap_or_else(|| AnimationState {
                    start: cx.background_executor().now(),
                    animation_ix: 0,
                    delayed_frame_pending: Rc::new(Cell::new(false)),
                });
                let (animation_ix, delta, done) = if cx.reduce_motion() {
                    let animation_ix = self.animations.len() - 1;
                    let delta = if self.animations[animation_ix].oneshot {
                        1.0
                    } else {
                        0.0
                    };
                    (animation_ix, delta, true)
                } else {
                    let animation_ix = state.animation_ix;
                    let duration = self.animations[animation_ix].duration;

                    let elapsed = if self.animations[animation_ix].synced && !duration.is_zero() {
                        let elapsed = cx.background_executor().now() - cx.synced_animation_epoch;
                        // Reduce modulo the duration before f32 conversion, which loses sub-second precision at scale.
                        Duration::from_nanos((elapsed.as_nanos() % duration.as_nanos()) as u64)
                    } else {
                        cx.background_executor().now() - state.start
                    };
                    let mut delta = elapsed.as_secs_f32() / duration.as_secs_f32();

                    let mut done = false;
                    if delta > 1.0 {
                        if self.animations[animation_ix].oneshot {
                            if animation_ix >= self.animations.len() - 1 {
                                done = true;
                            } else {
                                state.start = cx.background_executor().now();
                                state.animation_ix += 1;
                            }
                            delta = 1.0;
                        } else {
                            delta %= 1.0;
                        }
                    }
                    (animation_ix, delta, done)
                };
                let delta = (self.animations[animation_ix].easing)(delta);

                debug_assert!(
                    (0.0..=1.0).contains(&delta),
                    "delta should always be between 0 and 1"
                );

                // element 构造时必带，且每帧只取一次
                let element = invariant(self.element.take(), "动画元素：element 每帧只取一次");
                let mut element = (self.animator)(element, animation_ix, delta).into_any_element();

                if !done {
                    match self.animations[animation_ix].max_fps {
                        Some(max_fps) if max_fps.is_finite() && max_fps > 0.0 => {
                            if !state.delayed_frame_pending.get() {
                                state.delayed_frame_pending.set(true);
                                let delayed_frame_pending = state.delayed_frame_pending.clone();
                                let view = window.current_view();
                                let interval = Duration::from_secs_f32(1.0 / max_fps);
                                window
                                    .spawn(cx, async move |cx| {
                                        cx.background_executor().timer(interval).await;
                                        delayed_frame_pending.set(false);
                                        cx.update(move |_, cx| cx.notify(view)).ok();
                                    })
                                    .detach();
                            }
                        }
                        _ => window.request_animation_frame(),
                    }
                }

                ((element.request_layout(window, cx), element), state)
            },
        )
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: crate::Bounds<crate::Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: crate::Bounds<crate::Pixels>,
        element: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

mod easing {
    use std::f32::consts::PI;

    /// 线性缓动函数，即 delta 本身
    pub fn linear(delta: f32) -> f32 {
        delta
    }

    /// 二次缓动函数，delta * delta
    pub fn quadratic(delta: f32) -> f32 {
        delta * delta
    }

    /// 二次缓入缓出函数，起始和结束较慢，中间加速
    pub fn ease_in_out(delta: f32) -> f32 {
        if delta < 0.5 {
            2.0 * delta * delta
        } else {
            let x = -2.0 * delta + 2.0;
            1.0 - x * x / 2.0
        }
    }

    /// Quint 缓出函数，起始快速后减速至停止
    pub fn ease_out_quint() -> impl Fn(f32) -> f32 {
        move |delta| 1.0 - (1.0 - delta).powi(5)
    }

    /// 应用给定的缓动函数，先正向再反向
    pub fn bounce(easing: impl Fn(f32) -> f32) -> impl Fn(f32) -> f32 {
        move |delta| {
            if delta < 0.5 {
                easing(delta * 2.0)
            } else {
                easing((1.0 - delta) * 2.0)
            }
        }
    }

    /// 用于脉动 alpha 值的自定义缓动函数，在接近 0.1 时减速
    pub fn pulsating_between(min: f32, max: f32) -> impl Fn(f32) -> f32 {
        let range = max - min;

        move |delta| {
            // Use a combination of sine and cubic functions for a more natural breathing rhythm
            let t = (delta * 2.0 * PI).sin();
            let breath = (t * t * t + t) / 2.0;

            // Map the breath to our desired alpha range
            let normalized_alpha = (breath + 1.0) / 2.0;

            min + (normalized_alpha * range)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc, time::Duration};

    use crate::{
        Animation, Context, InteractiveElement, Render, TestAppContext, WindowHandle, div,
        prelude::*, px, size,
    };

    use super::*;

    struct AnimationTestView {
        rendered_deltas: Rc<RefCell<Vec<f32>>>,
        max_fps: Option<f32>,
    }

    struct SyncedAnimationTestView {
        show_second: bool,
        first_deltas: Rc<RefCell<Vec<f32>>>,
        second_deltas: Rc<RefCell<Vec<f32>>>,
    }

    impl Render for SyncedAnimationTestView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let record_deltas = |deltas: Rc<RefCell<Vec<f32>>>| {
                move |this, delta| {
                    deltas.borrow_mut().push(delta);
                    this
                }
            };
            div()
                .size_full()
                .child(div().with_animation(
                    "first-synced-animation",
                    Animation::new(Duration::from_secs(1)).repeat_synced(),
                    record_deltas(self.first_deltas.clone()),
                ))
                .when(self.show_second, |this| {
                    this.child(div().with_animation(
                        "second-synced-animation",
                        Animation::new(Duration::from_secs(1)).repeat_synced(),
                        record_deltas(self.second_deltas.clone()),
                    ))
                })
        }
    }

    impl Render for AnimationTestView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let rendered_deltas = self.rendered_deltas.clone();
            // 节流变体同步到共享时钟，因此 delta 跟随测试调度器的时钟
            // 而不是墙钟时间。
            let mut animation = Animation::new(Duration::from_secs(1));
            if let Some(max_fps) = self.max_fps {
                animation = animation.repeat_synced().with_max_fps(max_fps);
            } else {
                animation = animation.repeat();
            }
            div().size_full().child(div().with_animation(
                "repeating-animation",
                animation,
                move |this, delta| {
                    rendered_deltas.borrow_mut().push(delta);
                    this
                },
            ))
        }
    }

    fn open_test_window(
        cx: &mut TestAppContext,
    ) -> (Rc<RefCell<Vec<f32>>>, WindowHandle<AnimationTestView>) {
        open_test_window_with_max_fps(cx, None)
    }

    fn open_test_window_with_max_fps(
        cx: &mut TestAppContext,
        max_fps: Option<f32>,
    ) -> (Rc<RefCell<Vec<f32>>>, WindowHandle<AnimationTestView>) {
        let rendered_deltas = Rc::new(RefCell::new(Vec::new()));
        let window = cx.open_window(size(px(100.), px(100.)), {
            let rendered_deltas = rendered_deltas.clone();
            move |_, _| AnimationTestView {
                rendered_deltas,
                max_fps,
            }
        });
        cx.run_until_parked();
        (rendered_deltas, window)
    }

    fn simulate_next_frame<V: Render>(window: &WindowHandle<V>, cx: &mut TestAppContext) -> usize {
        let callback_count = window
            .update(cx, |_, window, cx| window.simulate_next_frame(cx))
            .unwrap();
        cx.run_until_parked();
        callback_count
    }
    // Before parent-animation-element, using .with_animation
    // would not allow chaining .parent after. This is just a
    // build check that we can call div().id().with_animation().child()
    #[test]
    fn test_animation_parent() {
        div()
            .id("id")
            //
            .with_animation(
                "animation",
                Animation::new(Duration::from_secs(1)),
                |el, _t| {
                    //
                    el
                },
            )
            .child(
                //
                div(),
            );
    }

    #[rgpui::test]
    fn test_repeating_animation_schedules_animation_frames(cx: &mut TestAppContext) {
        let (rendered_deltas, window) = open_test_window(cx);

        assert_eq!(rendered_deltas.borrow().len(), 1);

        for expected_frames in 2..=3 {
            assert_eq!(simulate_next_frame(&window, cx), 1);
            assert_eq!(rendered_deltas.borrow().len(), expected_frames);
        }
    }

    // 元素动画只登记「下一帧回调」还不够：Android 这类按需帧源必须同时
    // 请求平台续帧，否则输入结束后没有新的帧回调，动画停在第一帧。
    #[rgpui::test]
    fn test_animation_frame_request_reaches_platform(cx: &mut TestAppContext) {
        let (_, window) = open_test_window(cx);
        let before = cx.test_window(window.any_handle).frame_requests();

        // 交付一帧：回调把视图标脏并重绘，动画元素在 request_layout 中续帧。
        assert_eq!(simulate_next_frame(&window, cx), 1);

        assert!(
            cx.test_window(window.any_handle).frame_requests() > before,
            "动画续帧必须请求平台再出一帧，否则按需帧源会停住"
        );
    }

    #[rgpui::test]
    fn test_max_fps_schedules_timer_driven_frames(cx: &mut TestAppContext) {
        let (rendered_deltas, window) = open_test_window_with_max_fps(cx, Some(10.0));

        // 测试调度器的时钟在每次轮询时会轻微向前跳动，
        // 因此与预期值做宽松比较。
        let assert_deltas_approx_eq = |expected: &[f32]| {
            let actual = rendered_deltas.borrow();
            assert_eq!(actual.len(), expected.len(), "deltas: {actual:?}");
            for (actual, expected) in actual.iter().zip(expected) {
                assert!(
                    (actual - expected).abs() < 1e-2,
                    "expected {expected}, got {actual}"
                );
            }
        };

        assert_deltas_approx_eq(&[0.0]);

        // 不会调度每帧回调；重渲染由定时器驱动。
        assert_eq!(simulate_next_frame(&window, cx), 0);
        assert_deltas_approx_eq(&[0.0]);

        cx.executor().advance_clock(Duration::from_millis(105));
        cx.run_until_parked();
        assert_deltas_approx_eq(&[0.0, 0.105]);

        cx.executor().advance_clock(Duration::from_millis(105));
        cx.run_until_parked();
        assert_deltas_approx_eq(&[0.0, 0.105, 0.21]);
    }

    #[rgpui::test]
    fn test_synced_animations_share_phase_across_elements(cx: &mut TestAppContext) {
        let first_deltas = Rc::new(RefCell::new(Vec::new()));
        let second_deltas = Rc::new(RefCell::new(Vec::new()));
        let window = cx.open_window(size(px(100.), px(100.)), {
            let first_deltas = first_deltas.clone();
            let second_deltas = second_deltas.clone();
            move |_, _| SyncedAnimationTestView {
                show_second: false,
                first_deltas,
                second_deltas,
            }
        });
        cx.run_until_parked();

        assert_eq!(*first_deltas.borrow(), vec![0.0]);

        cx.executor().advance_clock(Duration::from_millis(250));
        simulate_next_frame(&window, cx);
        assert_eq!(*first_deltas.borrow(), vec![0.0, 0.25]);

        // The second element mounts a quarter through the cycle, yet renders
        // the shared phase rather than starting at zero.
        window
            .update(cx, |view, _, cx| {
                view.show_second = true;
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(250));
        simulate_next_frame(&window, cx);

        assert_eq!(*second_deltas.borrow().last().unwrap(), 0.5);
        assert_eq!(
            *first_deltas.borrow().last().unwrap(),
            *second_deltas.borrow().last().unwrap()
        );
        assert!(second_deltas.borrow().iter().all(|delta| *delta > 0.0));

        // The phase wraps around each full cycle.
        cx.executor().advance_clock(Duration::from_millis(2250));
        simulate_next_frame(&window, cx);
        assert_eq!(*first_deltas.borrow().last().unwrap(), 0.75);

        // Sub-second precision survives months of uptime: converting the raw
        // elapsed time to f32 would round 0.25 away entirely.
        cx.executor()
            .advance_clock(Duration::from_secs(300 * 24 * 60 * 60) + Duration::from_millis(500));
        simulate_next_frame(&window, cx);
        assert_eq!(*first_deltas.borrow().last().unwrap(), 0.25);
    }

    #[rgpui::test]
    fn test_reduce_motion_renders_single_static_frame(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_reduce_motion(true));
        let (rendered_deltas, window) = open_test_window(cx);

        assert_eq!(*rendered_deltas.borrow(), vec![0.0]);

        assert_eq!(simulate_next_frame(&window, cx), 0);
        assert_eq!(*rendered_deltas.borrow(), vec![0.0]);
    }
}
