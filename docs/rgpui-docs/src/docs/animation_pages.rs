//! 底层动画组件页：Animation / Transition / Spring / easing 预设。
//!
//! 与「动效数字 Motion」不同，这里演示的是通用动画原语：
//! 任何元素都能用 with_animation 包装，或用 Transition 声明属性过渡。

use std::time::Duration;

use rgpui::animation::easings::pulsating_between;
use rgpui::animation::{Spring, bounce_in, ease_out_back, fade_in, scale_in, slide_up};
use rgpui::prelude::*;
use rgpui::{
    Animation, AnimationExt as _, AnyElement, Button, ButtonVariants as _, Context, Entity,
    IntoElement, ParentElement, Render, Transition, Window, div, ease_out_cubic, h_flex, px,
    v_flex,
};

use super::pages::{VariantState, variant_doc_page, variant_selector};

/// 弹簧演示轨道的最大行程（像素）：目标值被钳制在这个范围内。
const SPRING_TRACK_MAX: f32 = 240.0;
/// 弹簧指示块的边长。
const SPRING_KNOB: f32 = 20.0;

/// 文档专用的弹性进度：核心各 elastic 缓动为保证输出落在 [0,1]，把负半周削平成
/// 0、正半周削平成 1，直接拿去驱动宽度会「长时间不动然后突然跳到终点」。
/// 这里在平滑上升曲线上叠加一个衰减振荡，既保持在 [0,1]，又真的看得出弹性。
fn elastic_progress(t: f32) -> f32 {
    if t >= 1.0 {
        return 1.0;
    }
    let base = t * t * (3.0 - 2.0 * t);
    let wobble = (1.0 - t) * (t * std::f32::consts::TAU * 2.5).sin() * 0.28;
    (base + wobble).clamp(0.0, 1.0)
}

/// 根据背景亮度选黑/白前景，保证动画卡片文字始终可读。
fn readable_on(background: rgpui::Hsla) -> rgpui::Hsla {
    let rgb = background.to_rgb();
    let luminance = 0.2126 * rgb.r + 0.7152 * rgb.g + 0.0722 * rgb.b;
    if luminance > 0.6 {
        rgpui::black()
    } else {
        rgpui::white()
    }
}

pub(super) struct AnimationPage {
    variant: usize,
    /// 每次 replay 自增，作为动画的新 ElementId，强制重播。
    tick: usize,
    spring: Entity<SpringState>,
}

pub(super) struct SpringState {
    spring: Spring,
    target: f32,
    /// 每次重新设目标自增；旧的逐帧推进循环据此退出，避免多个循环同时 tick。
    epoch: u64,
}

impl SpringState {
    /// 启动逐帧推进循环；重复调用时旧循环因 `epoch` 不匹配自动退出。
    fn start_ticking(&mut self, cx: &mut Context<Self>) {
        self.epoch += 1;
        let epoch = self.epoch;

        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let still_running = this.update(cx, |state, cx| {
                    if state.epoch != epoch {
                        return false;
                    }
                    let running = state.spring.tick(1.0 / 60.0);
                    cx.notify();
                    running
                });
                if !matches!(still_running, Ok(true)) {
                    break;
                }
            }
        })
        .detach();

        cx.notify();
    }

    /// 目标推进 `delta` 并开始运动。
    ///
    /// 弹簧是**值驱动**的：没有任何内置时钟，必须自己按帧调用 [`Spring::tick`]，
    /// 否则位置永远停在原地（只改 `target` 不会产生运动）。
    fn retarget(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.target = (self.target + delta).clamp(0.0, SPRING_TRACK_MAX);
        self.spring.set_target(self.target);
        self.start_ticking(cx);
    }

    /// 施加瞬时速度冲量：目标不变，弹簧被「踢」一下再回位。
    fn kick(&mut self, velocity: f32, cx: &mut Context<Self>) {
        self.spring.impulse(velocity);
        self.start_ticking(cx);
    }

    /// 重新播放：位置/速度归零后给一个新目标，让弹簧从头走一遍。
    ///
    /// Spring 是值驱动原语，单纯换 ElementId（其他变体的 replay 做法）不会
    /// 改变弹簧状态，必须显式归零并重新启动 tick 循环。
    fn replay(&mut self, cx: &mut Context<Self>) {
        self.epoch += 1; // 旧循环下一轮检测到 epoch 变化即退出
        self.spring.reset();
        self.target = 0.0;
        self.spring.set_target(0.0);
        self.retarget(SPRING_TRACK_MAX * 0.66, cx);
    }
}

impl VariantState for AnimationPage {
    fn set_variant(&mut self, variant: usize) {
        self.variant = variant;
        self.tick += 1;
    }
}

impl AnimationPage {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            variant: 0,
            tick: 0,
            spring: cx.new(|_| SpringState {
                spring: Spring::wobbly().with_position(0.0).with_target(0.0),
                target: 0.0,
                epoch: 0,
            }),
        }
    }
}

const ANIMATION_CODES: [&str; 4] = [
    r#"use rgpui::{Animation, AnimationExt as _, fade_in, bounce_in, ease_out_cubic};

// 预设只给时长与缓动曲线，具体效果写在 animator 里
div().id("fade-in").with_animation(
    ("fade", tick), fade_in().to_animation(),
    |el, delta| el.opacity(delta),
);
div().id("slide-up").with_animation(
    ("slide", tick), slide_up().to_animation(),
    |el, delta| el.top(px(24.0 * (1.0 - delta))),
);
div().id("scale-in").with_animation(
    ("scale", tick), scale_in().to_animation(),
    |el, delta| el.w(px(72.0 + 48.0 * delta)),
);

// 循环呼吸：缓动曲线两端都在中间值，循环时不跳变
Animation::new(Duration::from_millis(1200))
    .repeat()
    .with_easing(pulsating_between(0.35, 1.0))
    .with_max_fps(30.0)"#,
    r#"use rgpui::{Transition, px};

// 属性过渡：把位移 + 淡入组合到一个元素
Transition::new(Duration::from_millis(500))
    .slide_y(px(24.0), px(0.0))
    .fade(0.0, 1.0)
    .apply(div().id("toast").child("内容"), ("toast", tick))"#,
    r#"use rgpui::{Animation, AnimationExt as _, ease_out_back, ease_in_elastic};

// 回弹进入：ease_out_back 会先过冲再回落
Animation::new(Duration::from_millis(700))
    .with_easing(ease_out_back)
// 弹性：核心 elastic 系列钳制在 [0,1]，驱动宽度时前段会「贴底不动」，
// 演示里改用叠加衰减振荡的进度函数，才能看出弹性节奏
Animation::new(Duration::from_millis(900)).with_easing(elastic_progress)"#,
    r#"use rgpui::animation::{Spring, SpringBridge};
use std::time::Duration;

// 弹簧是值驱动（刚度/阻尼/质量），没有内置时钟：
// 只改 target 不会产生运动，必须自己按帧 tick。
let mut spring = Spring::wobbly().with_target(100.0);

// 在实体里起一个推进循环，直到静止（tick 返回 false）。
cx.spawn(async move |this, cx| {
    loop {
        cx.background_executor().timer(Duration::from_millis(16)).await;
        let running = this.update(cx, |state, cx| {
            let running = state.spring.tick(1.0 / 60.0);
            cx.notify(); // 不 notify 就不会重绘
            running
        });
        if !matches!(running, Ok(true)) { break; }
    }
}).detach();

// 与 Animation 桥接：把弹簧值当作时间驱动的进度使用。
let mut bridge = SpringBridge::from_animation(
    Spring::gentle().with_target(100.0),
    &animation,
);"#,
];

impl Render for AnimationPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let selector = variant_selector::<Self>(
            cx,
            "docs-animation-variants",
            &["预设动画", "属性过渡", "缓动函数", "弹簧 Spring"],
            self.variant,
        );
        let tick = self.tick;
        let replay = Button::new("docs-animation-replay")
            .label("重新播放")
            .small()
            .on_click(cx.listener(|this, _, _, cx| {
                this.tick += 1;
                if this.variant == 3 {
                    this.spring.update(cx, |state, cx| state.replay(cx));
                }
                cx.notify();
            }));

        let demo: AnyElement = match self.variant {
            0 => {
                // 预设只提供时长与缓动曲线，具体「变成什么」由 animator 决定。
                // 之前所有卡片都只改 opacity，slide-up / scale-in / bounce-in 的
                // 标签与实际效果不符（六张卡片看起来都只是淡入）。
                let card =
                    |id: &'static str, color: rgpui::Hsla, anim: Animation, effect: usize| {
                        div()
                            .id(id)
                            .w(px(120.0))
                            .h(px(48.0))
                            .rounded(px(8.0))
                            .bg(color)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.0))
                            .text_color(readable_on(color))
                            .child(id)
                            .with_animation((id, tick), anim, move |el, delta| {
                                let el = el.opacity(delta);
                                match effect {
                                    // 上滑进入
                                    1 => el.top(px(24.0 * (1.0 - delta))),
                                    // 缩放进入（DOM 模式没有 transform 合成，直接改布局尺寸）
                                    2 => el.w(px(72.0 + 48.0 * delta)).h(px(28.0 + 20.0 * delta)),
                                    // 回弹进入
                                    3 => el.top(px(-14.0 * (1.0 - delta))),
                                    _ => el,
                                }
                            })
                    };
                h_flex()
                    .gap(px(12.0))
                    .items_center()
                    .child(card("fade-in", theme.primary, fade_in().to_animation(), 0))
                    .child(card(
                        "slide-up",
                        theme.success,
                        slide_up().to_animation(),
                        1,
                    ))
                    .child(card(
                        "scale-in",
                        theme.warning,
                        scale_in().to_animation(),
                        2,
                    ))
                    .child(card(
                        "bounce-in",
                        theme.danger,
                        bounce_in().to_animation(),
                        3,
                    ))
                    .child(card(
                        "loop-pulse",
                        theme.primary,
                        Animation::new(Duration::from_millis(1200))
                            .repeat()
                            // 呼吸曲线在 0/1 两侧都是 0.5，循环接缝处不会从亮突跳到暗
                            .with_easing(pulsating_between(0.35, 1.0)),
                        0,
                    ))
                    .child(card(
                        "slow-ease",
                        theme.success,
                        Animation::new(Duration::from_millis(1200)).with_easing(ease_out_cubic),
                        0,
                    ))
                    .into_any_element()
            }
            1 => {
                let box_el = div()
                    .id("transition-box")
                    .w(px(220.0))
                    .h(px(64.0))
                    .rounded(px(8.0))
                    .bg(theme.primary)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.0))
                    .text_color(readable_on(theme.primary))
                    .child("slide_y + fade");
                v_flex()
                    .gap(px(10.0))
                    .child(
                        Transition::new(Duration::from_millis(600))
                            .slide_y(px(30.0), px(0.0))
                            .fade(0.0, 1.0)
                            .apply(box_el, ("docs-transition", tick)),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.muted_foreground)
                            .child("Transition 把多个属性变化组合成一次动画。"),
                    )
                    .into_any_element()
            }
            2 => {
                let stripe = |id: &'static str, color: rgpui::Hsla, ease: fn(f32) -> f32| {
                    div()
                        .id(id)
                        .w(px(200.0))
                        .h(px(14.0))
                        .rounded_full()
                        .bg(color)
                        .with_animation(
                            (id, tick),
                            Animation::new(Duration::from_millis(900)).with_easing(ease),
                            move |el, delta| el.w(px(40.0 + 160.0 * delta)),
                        )
                };
                v_flex()
                    .gap(px(10.0))
                    .child(stripe("ease_out_cubic", theme.primary, ease_out_cubic))
                    .child(stripe("ease_out_back", theme.success, ease_out_back))
                    .child(stripe("elastic", theme.warning, elastic_progress))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.muted_foreground)
                            .child("缓动函数决定 0→1 之间的节奏：过冲、弹性、指数等。"),
                    )
                    .into_any_element()
            }
            _ => {
                let state = self.spring.clone();
                let (position, target) = {
                    let s = state.read(cx);
                    (s.spring.position, s.target)
                };
                // 指示块按「当前位置 / 最大行程」定位：过冲阶段会短暂越过目标，
                // 负过冲（重置回 0 时）也不会跑出轨道。
                let usable = SPRING_TRACK_MAX - SPRING_KNOB;
                // 回弹过冲可达 ~20px，留足可见区间，否则重置时圆点会贴着轨道左端
                // 停住半秒，看起来像卡死。
                let knob_left = (position / SPRING_TRACK_MAX * usable).clamp(-20.0, usable + 20.0);
                v_flex()
                    .gap(px(12.0))
                    .child(
                        h_flex()
                            .gap(px(16.0))
                            .text_size(px(13.0))
                            .child(
                                div()
                                    .min_w(px(120.0))
                                    .child(format!("位置 {position:>6.1}")),
                            )
                            .child(
                                div()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("目标 {target:.0}")),
                            ),
                    )
                    .child(
                        // 轨道：底层是一条圆角细线，上层方块由弹簧位置驱动。
                        div()
                            .relative()
                            .w(px(SPRING_TRACK_MAX))
                            .h(px(SPRING_KNOB))
                            .child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .top(px(SPRING_KNOB / 2.0 - 3.0))
                                    .w_full()
                                    .h(px(6.0))
                                    .rounded_full()
                                    .bg(theme.muted),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .left(px(knob_left))
                                    .size(px(SPRING_KNOB))
                                    .rounded_full()
                                    .bg(theme.primary),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap(px(10.0))
                            .child(
                                Button::new("docs-spring-push")
                                    .label("+40")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.spring
                                            .update(cx, |state, cx| state.retarget(40.0, cx));
                                    })),
                            )
                            .child(
                                Button::new("docs-spring-reset")
                                    .label("重置")
                                    .ghost()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.spring.update(cx, |state, cx| {
                                            let back = -state.target;
                                            state.retarget(back, cx);
                                        });
                                    })),
                            )
                            .child(
                                Button::new("docs-spring-kick")
                                    .label("给个冲量")
                                    .ghost()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.spring
                                            .update(cx, |state, cx| state.kick(160.0, cx));
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.muted_foreground)
                            .child("Spring 是值驱动原语：刚度/阻尼/质量决定回弹手感；没有时钟，必须自己按帧 tick。用 SpringBridge 可接到 Animation。"),
                    )
                    .into_any_element()
            }
        };

        let preview = v_flex()
            .gap(px(14.0))
            .child(replay)
            .child(demo)
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.muted_foreground)
                    .child("组件内部已用动画：Switch / Checkbox / Dialog / TabBar / Spinner / Skeleton 等。"),
            )
            .into_any_element();

        variant_doc_page(
            &theme,
            "动画 Animation",
            "通用的动画原语：Animation 驱动元素重绘，Transition 做属性过渡，Spring 提供物理弹簧值。",
            v_flex().gap(px(8.0)).child(selector).into_any_element(),
            ANIMATION_CODES[self.variant],
            preview,
        )
    }
}
