//! 矢量 SVG 特效示例：品牌渐变、流光加热发光呼吸、扫光、描边发光与径向/锥形渐变。
//!
//! 运行：
//!
//! ```text
//! cargo run -p rgpui-render --example svg_effects
//! ```

#![cfg_attr(target_family = "wasm", no_main)]

use std::time::Duration;

use rgpui::prelude::*;
use rgpui::{
    AnyElement, App, Bounds, Context, Render, TitlebarOptions, Window, WindowBounds, WindowOptions,
    div, h_flex, hsla, linear_color_stop, px, rgb, rgba, size, v_flex,
};
use rgpui_render::{
    AnimatedSvg, ConicGradientSpec, LinearGradientSpec, RadialGradientSpec, SvgPath,
};

/// rgpui 品牌连笔 R 的 SVG path 数据（与 `assets/logo.svg` 同源）。
const LOGO_R: &str = "M362 343H598C670 343 725 390 729 455 732 527 672 591 598 591H543L642 689C661 708 684 718 706 716 722 715 729 706 725 693 722 682 713 673 708 664 701 653 703 641 711 632 721 621 737 618 751 626 776 640 791 666 788 696 784 747 739 778 674 778 618 778 577 761 540 722L450 631C439 620 431 615 422 615L399 727C393 759 376 775 344 775H295L327 614C337 557 383 514 444 514H575C605 514 626 498 626 475C626 452 607 436 579 436H444C404 436 369 443 339 457L357 351C358 346 359 343 362 343Z";

/// 品牌 logo 的视口范围（x, y, 宽, 高）。
const LOGO_VIEW_BOX: (f32, f32, f32, f32) = (287.0, 330.0, 512.0, 461.0);

/// 示例视图：六张卡片展示矢量特效与渐变组合。
struct SvgEffects;

impl Render for SvgEffects {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let card = |title: &'static str, hint: &'static str, art: AnyElement| {
            v_flex()
                .w(px(280.0))
                .h(px(264.0))
                .items_center()
                .justify_between()
                .p_4()
                .gap_2()
                .rounded(px(18.0))
                .bg(rgb(0x111633))
                .border_1()
                .border_color(rgba(0xffffff1f))
                .child(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(art),
                )
                .child(
                    v_flex()
                        .gap_1()
                        .items_center()
                        .child(div().text_sm().text_color(rgb(0xf4f6ff)).child(title))
                        .child(div().text_xs().text_color(rgba(0xffffff8c)).child(hint)),
                )
        };

        let logo = || {
            AnimatedSvg::new(LOGO_R)
                .view_box(
                    LOGO_VIEW_BOX.0,
                    LOGO_VIEW_BOX.1,
                    LOGO_VIEW_BOX.2,
                    LOGO_VIEW_BOX.3,
                )
                .w(px(190.0))
                .h(px(170.0))
        };

        let brand_gradient = logo()
            .gradient(LinearGradientSpec::brand())
            .glow(hsla(0.62, 1.0, 0.62, 0.8), px(10.0));

        let flow = logo()
            .gradient(LinearGradientSpec::brand())
            .glow(hsla(0.62, 1.0, 0.65, 1.0), px(20.0))
            .flow()
            .pulse()
            .cycle(Duration::from_secs(4));

        let sheen = logo()
            .fill(rgb(0x3a2bff))
            .sheen(rgb(0xffffff))
            .sheen_angle(35.0)
            .glow(hsla(0.66, 1.0, 0.6, 0.65), px(16.0))
            .cycle(Duration::from_secs(3));

        let outline = logo()
            .no_fill()
            .stroke(rgb(0x7dd3fc))
            .stroke_width(6.0)
            .glow(hsla(0.55, 1.0, 0.68, 1.0), px(22.0))
            .pulse()
            .cycle(Duration::from_secs(2));

        let radial = SvgPath::new(LOGO_R)
            .view_box(
                LOGO_VIEW_BOX.0,
                LOGO_VIEW_BOX.1,
                LOGO_VIEW_BOX.2,
                LOGO_VIEW_BOX.3,
            )
            .fill(RadialGradientSpec::new(
                0.35,
                0.3,
                0.85,
                [
                    linear_color_stop(rgb(0xfff1a8), 0.0),
                    linear_color_stop(rgb(0xff7a18), 0.35),
                    linear_color_stop(rgb(0x9b1cff), 1.0),
                ],
            ))
            .glow(hsla(0.08, 1.0, 0.6, 0.7), px(10.0))
            .w(px(190.0))
            .h(px(170.0));

        let conic = SvgPath::new(LOGO_R)
            .view_box(
                LOGO_VIEW_BOX.0,
                LOGO_VIEW_BOX.1,
                LOGO_VIEW_BOX.2,
                LOGO_VIEW_BOX.3,
            )
            .fill(ConicGradientSpec::new(
                0.5,
                0.5,
                0.0,
                [
                    linear_color_stop(rgb(0x00f5d4), 0.0),
                    linear_color_stop(rgb(0x00a5f8), 0.33),
                    linear_color_stop(rgb(0x9010f5), 0.66),
                    linear_color_stop(rgb(0x00f5d4), 1.0),
                ],
            ))
            .glow(hsla(0.5, 1.0, 0.6, 0.7), px(10.0))
            .w(px(190.0))
            .h(px(170.0));

        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .p_6()
            .bg(rgb(0x070a16))
            .child(
                h_flex()
                    .flex_wrap()
                    .justify_center()
                    .gap_4()
                    .child(card(
                        "品牌渐变 + 柔光",
                        "AnimatedSvg::gradient(brand) + glow",
                        brand_gradient.into_any_element(),
                    ))
                    .child(card(
                        "流光 + 发光呼吸",
                        "flow() + pulse() · 4s 周期",
                        flow.into_any_element(),
                    ))
                    .child(card(
                        "高光扫过",
                        "sheen(white) · 3s 周期",
                        sheen.into_any_element(),
                    ))
                    .child(card(
                        "描边光晕呼吸",
                        "no_fill() + stroke() + pulse()",
                        outline.into_any_element(),
                    ))
                    .child(card(
                        "径向渐变 + 柔光",
                        "RadialGradientSpec + SvgPath",
                        radial.into_any_element(),
                    ))
                    .child(card(
                        "锥形渐变 + 柔光",
                        "ConicGradientSpec + SvgPath",
                        conic.into_any_element(),
                    )),
            )
    }
}

/// 启动示例应用。
fn main() {
    rgpui_platform::application().run(|cx: &mut App| {
        rgpui::theme::init(cx);
        let bounds = Bounds::centered(None, size(px(960.0), px(690.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("rgpui-render · 矢量 SVG 特效".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| cx.new(|_| SvgEffects),
        )
        .unwrap();
        cx.activate(true);
    });
}
