//! 关键帧时间轴示例：序列/并行轨道、事件回调与元素属性绑定。
//!
//! 运行：
//!
//! ```text
//! cargo run -p rgpui-render --example anim_timeline
//! ```

#![cfg_attr(target_family = "wasm", no_main)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use rgpui::animation::{Spring, easings::ease_out_back};
use rgpui::prelude::*;
use rgpui::{
    App, Bounds, Context, ElementId, Hsla, Render, SharedString, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, h_flex, px, rgb, rgba, size, v_flex,
};
use rgpui_render::anim::{self as anim, TimelineBind as _};
use rgpui_render::{GlowQuality, SvgGlow, SvgPath, SvgTransform};

/// rgpui 品牌连笔 R 的 SVG path 数据（与 `examples/svg_effects.rs` 同源）。
const LOGO_R: &str = "M362 343H598C670 343 725 390 729 455 732 527 672 591 598 591H543L642 689C661 708 684 718 706 716 722 715 729 706 725 693 722 682 713 673 708 664 701 653 703 641 711 632 721 621 737 618 751 626 776 640 791 666 788 696 784 747 739 778 674 778 618 778 577 761 540 722L450 631C439 620 431 615 422 615L399 727C393 759 376 775 344 775H295L327 614C337 557 383 514 444 514H575C605 514 626 498 626 475C626 452 607 436 579 436H444C404 436 369 443 339 457L357 351C358 346 359 343 362 343Z";

const SCALE: anim::TrackId = anim::TrackId(1);
const ROTATION: anim::TrackId = anim::TrackId(2);
const OFFSET: anim::TrackId = anim::TrackId(3);
const FILL: anim::TrackId = anim::TrackId(4);
const GLOW_INTENSITY: anim::TrackId = anim::TrackId(5);
const CARD_COLOR: anim::TrackId = anim::TrackId(6);
const CARD_WIDTH: anim::TrackId = anim::TrackId(7);
const PROGRESS: anim::TrackId = anim::TrackId(8);

const ENTERED: anim::EventId = anim::EventId(1);
const PEAK: anim::EventId = anim::EventId(2);

/// 品牌 R 的路径动画：前半段 Spring 弹入，后半段呼吸 + 变色，循环播放。
fn logo_timeline() -> anim::Timeline {
    let intro = anim::Timeline::new(Duration::from_millis(1600))
        .tween(
            anim::Tween::new(SCALE, 0.45_f32, 1.0_f32, Duration::from_millis(1600)).easing(
                anim::Easing::spring(Spring::wobbly(), Duration::from_millis(1600)),
            ),
        )
        .tween(
            anim::Tween::new(ROTATION, -30.0_f32, 0.0_f32, Duration::from_millis(1600))
                .easing(anim::Easing::from_fn(ease_out_back)),
        )
        .tween(anim::Tween::new(
            OFFSET,
            anim::Value::Point { x: -36.0, y: 12.0 },
            anim::Value::Point { x: 0.0, y: 0.0 },
            Duration::from_millis(1600),
        ))
        .tween(anim::Tween::new(
            FILL,
            rgb(0x00a5f8),
            rgb(0x7dd3fc),
            Duration::from_millis(1600),
        ))
        .tween(anim::Tween::new(
            GLOW_INTENSITY,
            0.2_f32,
            0.95_f32,
            Duration::from_millis(1600),
        ))
        .event(PEAK, Duration::from_millis(1600));

    let peak = anim::Timeline::new(Duration::from_millis(1600))
        .track(
            anim::Track::new(SCALE)
                .keyframe(Duration::ZERO, 1.0_f32)
                .keyframe(Duration::from_millis(800), 1.12_f32)
                .keyframe(Duration::from_millis(1600), 1.0_f32),
        )
        .track(
            anim::Track::new(ROTATION)
                .keyframe(Duration::ZERO, 0.0_f32)
                .keyframe(Duration::from_millis(800), 14.0_f32)
                .keyframe(Duration::from_millis(1600), 0.0_f32),
        )
        .tween(anim::Tween::new(
            FILL,
            rgb(0x7dd3fc),
            rgb(0xc026d3),
            Duration::from_millis(1600),
        ))
        .track(
            anim::Track::new(GLOW_INTENSITY)
                .keyframe(Duration::ZERO, 0.95_f32)
                .keyframe(Duration::from_millis(800), 0.35_f32)
                .keyframe(Duration::from_millis(1600), 0.2_f32),
        );

    intro.then(peak).repeat(anim::Repeat::Infinite)
}

/// 普通 `div` 卡片的并行时间轴：背景色、宽度与进度条同步变化。
fn card_timeline() -> anim::Timeline {
    anim::Timeline::parallel([
        anim::Tween::new(
            CARD_COLOR,
            rgb(0x13203d),
            rgb(0x2d1648),
            Duration::from_millis(3200),
        )
        .into_timeline(),
        anim::Timeline::new(Duration::from_millis(3200)).track(
            anim::Track::new(CARD_WIDTH)
                .keyframe(Duration::ZERO, 180.0_f32)
                .keyframe(Duration::from_millis(1600), 260.0_f32)
                .keyframe(Duration::from_millis(3200), 180.0_f32),
        ),
        anim::Tween::new(PROGRESS, 0.0_f32, 1.0_f32, Duration::from_millis(3200))
            .into_timeline()
            .event(ENTERED, Duration::ZERO),
    ])
    .repeat(anim::Repeat::Infinite)
}

/// 示例视图：左侧时间轴驱动矢量路径，右侧驱动普通元素树。
struct AnimTimelineDemo {
    status: Rc<RefCell<String>>,
}

impl Render for AnimTimelineDemo {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.status.clone();
        let logo = anim::TimelinePlayer::new(
            ElementId::Name("anim-logo".into()),
            logo_timeline(),
            move |frame| {
                let transform = SvgTransform::default()
                    .scale(frame.float(SCALE, 1.0))
                    .rotation(frame.float(ROTATION, 0.0))
                    .translation(
                        frame.point(OFFSET, (0.0, 0.0)).0,
                        frame.point(OFFSET, (0.0, 0.0)).1,
                    );
                let fill = frame.color(FILL, Hsla::from(rgb(0x00a5f8)));
                SvgPath::new(LOGO_R)
                    .view_box(287.0, 330.0, 512.0, 461.0)
                    .fill(fill)
                    .glow_style(
                        SvgGlow::new(fill, px(14.0))
                            .with_intensity(frame.float(GLOW_INTENSITY, 0.6))
                            .with_quality(GlowQuality::Low),
                    )
                    .transform(transform)
                    .w(px(190.0))
                    .h(px(170.0))
            },
        )
        .on_event(move |event| {
            let label = match event {
                PEAK => "事件 PEAK：进入呼吸变色阶段",
                ENTERED => "事件 ENTERED：新一轮卡片循环",
                _ => "事件触发",
            };
            *status.borrow_mut() = label.to_string();
        });

        let card = div()
            .w(px(280.0))
            .h(px(264.0))
            .p_4()
            .gap_3()
            .rounded(px(18.0))
            .border_1()
            .border_color(rgba(0xffffff1f))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0xf4f6ff))
                    .child("普通元素属性绑定（TimelineBind）"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size_full()
                    .child(
                        div()
                            .rounded(px(12.0))
                            .h(px(110.0))
                            .border_1()
                            .border_color(rgba(0xffffff26))
                            .bind_timeline(
                                ElementId::Name("anim-card".into()),
                                card_timeline(),
                                |element, frame| {
                                    element
                                        .w(px(frame.float(CARD_WIDTH, 200.0)))
                                        .bg(frame.color(CARD_COLOR, Hsla::from(rgb(0x13203d))))
                                },
                            ),
                    ),
            );

        let progress = div()
            .h(px(6.0))
            .w(px(240.0))
            .rounded(px(3.0))
            .bg(rgba(0xffffff1a))
            .child(
                div()
                    .h_full()
                    .rounded(px(3.0))
                    .bg(rgb(0x7dd3fc))
                    .bind_timeline(
                        ElementId::Name("anim-progress".into()),
                        anim::Tween::new(PROGRESS, 0.0_f32, 1.0_f32, Duration::from_millis(3200))
                            .into_timeline()
                            .repeat(anim::Repeat::Infinite),
                        |element, frame| element.w(px(240.0 * frame.float(PROGRESS, 0.0))),
                    ),
            );

        let event_text: SharedString = self.status.borrow().clone().into();
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_5()
            .p_6()
            .bg(rgb(0x070a16))
            .child(
                div()
                    .text_xl()
                    .text_color(rgb(0xf4f6ff))
                    .child("关键帧时间轴 · 轨道 / 事件 / 序列与并行"),
            )
            .child(
                h_flex().gap_5().items_center().child(
                    v_flex()
                        .w(px(280.0))
                        .h(px(264.0))
                        .items_center()
                        .justify_center()
                        .rounded(px(18.0))
                        .bg(rgb(0x111633))
                        .border_1()
                        .border_color(rgba(0xffffff1f))
                        .child(logo),
                )
                .child(card),
            )
            .child(progress)
            .child(div().text_sm().text_color(rgb(0x9aa4bf)).child(event_text))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0x6b7490))
                    .child("Easing(Spring / ease_out_back) · TrackId / EventId · TimelinePlayer / TimelineBind"),
            )
    }
}

/// 启动示例应用。
fn main() {
    rgpui_platform::application().run(|cx: &mut App| {
        rgpui::theme::init(cx);
        let bounds = Bounds::centered(None, size(px(700.0), px(520.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("rgpui-render · 关键帧时间轴".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| {
                cx.new(|_| AnimTimelineDemo {
                    status: Rc::new(RefCell::new("时间轴启动，等待事件…".to_string())),
                })
            },
        )
        .unwrap();
        cx.activate(true);
    });
}
