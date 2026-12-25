//! 通用元素子树旋转 / 缩放交互测试台。
//!
//! 运行：`cargo run -p rotate_demo`
//!
//! 验证要点：
//! - 拖动「角度」滑块（0–360°）实时旋转中间的红色 div 及其整棵子树；
//! - 拖动「缩放」滑块观察缩放与旋转的组合；
//! - 切换变换原点（中心 / 左上角 / 右下角）观察旋转支点变化；
//! - 拖动「层级 z-index」滑块（0 ~ 5）控制红色卡片与相邻参照 div 重叠时谁覆盖谁
//!   （左右参照块固定 z-index=2：红卡低于 2 时被盖住，高于 2 时盖住参照块）；
//! - 左右两侧蓝色 / 绿色 div 是固定参照：旋转**不参与布局**，它们的位置与
//!   尺寸始终不变；角度增大时旋转块的视觉边角可能探出原本占位并覆盖相邻块，
//!   而鼠标命中跟随旋转后的真实矩形（把鼠标移到外接框空白角即可验证）。

#![cfg_attr(target_family = "wasm", no_main)]

use rgpui::{
    App, Bounds, Context, Div, Entity, IntoElement, ParentElement, Render, Rgba, SharedString,
    Slider, SliderEvent, SliderState, StatefulInteractiveElement, Styled, Window, WindowBounds,
    WindowOptions, div, h_flex, hsla, prelude::*, px, rgb, size, v_flex,
};
use rgpui_platform::application;

#[derive(Clone, Copy, PartialEq, Eq)]
enum OriginPreset {
    Center,
    TopLeft,
    BottomRight,
}

struct RotateDemo {
    angle: Entity<SliderState>,
    zoom: Entity<SliderState>,
    z_index: Entity<SliderState>,
    origin: OriginPreset,
}

impl RotateDemo {
    fn new(cx: &mut Context<Self>) -> Self {
        let angle = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(360.0)
                .step(1.0)
                .default_value(45.0)
        });
        let zoom = cx.new(|_| {
            SliderState::new()
                .min(50.0)
                .max(200.0)
                .step(5.0)
                .default_value(100.0)
        });
        let z_index = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(5.0)
                .step(1.0)
                .default_value(4.0)
        });
        // 滑块数值变化驱动本视图重绘，读取最新角度 / 缩放 / 层级。
        for slider in [&angle, &zoom, &z_index] {
            cx.subscribe(slider, |_, _, event, cx| {
                if matches!(event, SliderEvent::Change(_) | SliderEvent::Release(_)) {
                    cx.notify();
                }
            })
            .detach();
        }
        Self {
            angle,
            zoom,
            z_index,
            origin: OriginPreset::Center,
        }
    }

    fn angle_value(&self, cx: &App) -> f32 {
        self.angle.read(cx).value().start()
    }

    fn zoom_value(&self, cx: &App) -> f32 {
        self.zoom.read(cx).value().start() / 100.0
    }

    fn z_index_value(&self, cx: &App) -> i32 {
        self.z_index.read(cx).value().start().round() as i32
    }
}

impl Render for RotateDemo {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let angle = self.angle_value(cx);
        let zoom = self.zoom_value(cx);
        let z_index = self.z_index_value(cx);

        let mut target = rotating_card().rotate(angle).scale(zoom).z_index(z_index);
        match self.origin {
            OriginPreset::Center => {}
            OriginPreset::TopLeft => target = target.transform_origin(0.0, 0.0),
            OriginPreset::BottomRight => target = target.transform_origin(1.0, 1.0),
        }

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(0xf4f6fa))
            .p(px(24.0))
            .gap(px(18.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_lg()
                            .font_semibold()
                            .text_color(rgb(0x1e293b))
                            .child(SharedString::from("通用元素旋转 / 缩放测试台")),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(hsla(0.0, 0.0, 0.45, 1.0))
                            .child(SharedString::from(
                                "拖动滑块调整角度与缩放，观察旋转 div 及其子树，以及它对相邻 div 的影响",
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .p(px(16.0))
                    .rounded_md()
                    .bg(rgb(0xffffff))
                    .border_1()
                    .border_color(rgb(0xd0d7e2))
                    .child(slider_row(
                        SharedString::from(format!("角度  {angle:.0}°")),
                        &self.angle,
                    ))
                    .child(slider_row(
                        SharedString::from(format!("缩放  {zoom:.2}x")),
                        &self.zoom,
                    ))
                    .child(slider_row(
                        SharedString::from(format!("层级  z-index: {z_index}")),
                        &self.z_index,
                    ))
                    .child(
                        h_flex()
                            .gap(px(8.0))
                            .items_center()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(hsla(0.0, 0.0, 0.5, 1.0))
                                    .child(SharedString::from("变换原点：")),
                            )
                            .child(
                                origin_button_style(
                                    "中心 (0.5, 0.5)",
                                    self.origin == OriginPreset::Center,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.origin = OriginPreset::Center;
                                    cx.notify();
                                })),
                            )
                            .child(
                                origin_button_style(
                                    "左上角 (0, 0)",
                                    self.origin == OriginPreset::TopLeft,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.origin = OriginPreset::TopLeft;
                                    cx.notify();
                                })),
                            )
                            .child(
                                origin_button_style(
                                    "右下角 (1, 1)",
                                    self.origin == OriginPreset::BottomRight,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.origin = OriginPreset::BottomRight;
                                    cx.notify();
                                })),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_sm()
                            .text_color(hsla(0.0, 0.0, 0.5, 1.0))
                            .child(SharedString::from(
                                "主展示区：红色卡片随滑块旋转（左右蓝色 / 绿色为固定参照，z-index=2；布局位置不变）",
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(24.0))
                            .w_full()
                            .h(px(340.0))
                            .rounded_md()
                            .bg(rgb(0xffffff))
                            .border_1()
                            .border_color(rgb(0xd0d7e2))
                            .child(reference_card("固定参照 A", rgb(0x3b82f6)))
                            .child(target)
                            .child(reference_card("固定参照 B", rgb(0x10b981))),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(hsla(0.0, 0.0, 0.45, 1.0))
                            .child(SharedString::from(
                                "z-index 高于 2 时红卡盖住参照块，低于 2 时被参照块盖住；命中测试亦按 z-index 与旋转后的真实矩形判定。",
                            )),
                    ),
            )
    }
}

fn slider_row(label: SharedString, state: &Entity<SliderState>) -> Div {
    h_flex()
        .gap(px(12.0))
        .items_center()
        .child(
            div()
                .w(px(140.0))
                .text_sm()
                .text_color(rgb(0x334155))
                .child(label),
        )
        .child(div().w(px(420.0)).child(Slider::new(state).horizontal()))
}

fn origin_button_style(label: &'static str, active: bool) -> rgpui::Stateful<Div> {
    div()
        .id(label)
        .px_3()
        .py_1()
        .rounded_md()
        .bg(if active { rgb(0x2563eb) } else { rgb(0xe2e8f0) })
        .text_color(if active { rgb(0xffffff) } else { rgb(0x334155) })
        .text_sm()
        .child(SharedString::from(label))
}

fn reference_card(label: &'static str, color: Rgba) -> Div {
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .w(px(140.0))
        .h(px(140.0))
        .rounded_md()
        .bg(color)
        .z_index(2)
        .text_color(rgb(0xffffff))
        .gap(px(6.0))
        .hover(move |style| style.bg(color.opacity(0.85)))
        .child(SharedString::from(label))
        .child(
            div()
                .text_xs()
                .child(SharedString::from("布局固定，不随旋转移动")),
        )
}

/// 旋转目标：包含嵌套子元素的整棵子树，一起参与旋转 / 缩放。
fn rotating_card() -> Div {
    div()
        .flex()
        .flex_col()
        .w(px(160.0))
        .h(px(160.0))
        .rounded_md()
        .bg(rgb(0xef4444))
        .border_2()
        .border_color(rgb(0x991b1b))
        .text_color(rgb(0xffffff))
        .hover(|style| style.bg(rgb(0xdc2626)))
        .child(
            div()
                .w_full()
                .px_2()
                .py_1()
                .bg(rgb(0xb91c1c))
                .text_xs()
                .child(SharedString::from("旋转子树")),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .flex_1()
                .gap(px(8.0))
                .child(
                    div()
                        .text_base()
                        .font_semibold()
                        .child(SharedString::from("DIV.rotate()")),
                )
                .child(
                    h_flex()
                        .gap(px(6.0))
                        .child(div().w(px(24.0)).h(px(24.0)).rounded_sm().bg(rgb(0xfca5a5)))
                        .child(div().w(px(24.0)).h(px(24.0)).rounded_sm().bg(rgb(0xfde68a)))
                        .child(div().w(px(24.0)).h(px(24.0)).rounded_sm().bg(rgb(0xbfdbfe))),
                ),
        )
}

fn run_demo() {
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(960.0), px(720.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, cx| cx.new(RotateDemo::new),
        )
        .unwrap();
        cx.activate(true);
    });
}

#[cfg(not(target_family = "wasm"))]
fn main() {
    run_demo();
}

#[cfg(target_family = "wasm")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    rgpui_platform::web_init();
    run_demo();
}
