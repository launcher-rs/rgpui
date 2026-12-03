//! 具名场景 CLI 的最小演示。
//!
//! ```sh
//! cargo run -p rgpui-tooling --bin scene_tool_demo -- --list
//! cargo run -p rgpui-tooling --bin scene_tool_demo -- \
//!     --scene hello --snap out/hello.png --tree out/hello.json
//! ```

use anyhow::Result;
use rgpui::{AnyElement, Button, IntoElement, MouseButton, SharedString, div, prelude::*, px, rgb};
use rgpui_tooling::{Scene, SceneRegistry, cli_main};
use std::time::Duration;

fn hello_scene(window: &mut rgpui::Window, app: &mut rgpui::App) -> AnyElement {
    let count = window.use_state(app, |_, _| 0usize);
    let value = count.read(app).to_string();
    let button_count = count;

    div()
        .id("root")
        .size_full()
        .bg(rgb(0xf7f7f7))
        .p(px(24.0))
        .gap(px(12.0))
        .flex()
        .flex_col()
        .child(
            div()
                .id("title")
                .text_xl()
                .text_color(rgb(0x222222))
                .child(SharedString::from("rgpui 无头场景")),
        )
        .child(
            div()
                .id("value")
                .text_color(rgb(0x555555))
                .child(SharedString::from(format!("count = {value}"))),
        )
        .child(
            Button::new("increment")
                .label("Increment")
                .on_click(move |_, _, app| {
                    button_count.update(app, |value, _| *value += 1);
                }),
        )
        .into_any_element()
}

fn drag_scene(window: &mut rgpui::Window, app: &mut rgpui::App) -> AnyElement {
    let offset = window.use_state(app, |_, _| 0.0f32);
    let start_x = window.use_state(app, |_, _| 0.0f32);
    let offset_handle = offset.clone();
    let start_handle = start_x;
    let width = 20.0 + *offset.read(app);

    div()
        .id("root")
        .size_full()
        .bg(rgb(0xffffff))
        .p(px(16.0))
        .gap(px(12.0))
        .flex()
        .flex_col()
        .child(
            div()
                .id("indicator")
                .w(px(width))
                .h(px(20.0))
                .bg(rgb(0x2f80ed))
                .on_mouse_down(MouseButton::Left, |_, _, _| {}),
        )
        .child(
            div()
                .id("drag-area")
                .w(px(200.0))
                .h(px(80.0))
                .bg(rgb(0xf0f0f0))
                .on_mouse_down(MouseButton::Left, {
                    let start_handle = start_handle.clone();
                    move |event, _, app| {
                        start_handle.update(app, |value, _| *value = event.position.x.as_f32());
                    }
                })
                .on_mouse_move(move |event, _, app| {
                    if event.dragging() {
                        let start = *start_handle.read(app);
                        let delta = (event.position.x.as_f32() - start).max(0.0);
                        offset_handle.update(app, |value, _| *value = delta);
                    }
                })
                .on_mouse_up(MouseButton::Left, |_, _, _| {}),
        )
        .into_any_element()
}

fn timer_scene(window: &mut rgpui::Window, app: &mut rgpui::App) -> AnyElement {
    let ready = window.use_state(app, |_, _| false);
    let weak = ready.downgrade();
    app.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(300))
            .await;
        let _ = weak.update(cx, |value, _| *value = true);
    })
    .detach();

    let width = if *ready.read(app) { 80.0 } else { 20.0 };
    div()
        .id("root")
        .size_full()
        .bg(rgb(0xffffff))
        .p(px(16.0))
        .child(
            div()
                .id("ready")
                .w(px(width))
                .h(px(20.0))
                .bg(rgb(0x2f80ed))
                .on_mouse_down(MouseButton::Left, |_, _, _| {}),
        )
        .into_any_element()
}

fn palette_scene(_window: &mut rgpui::Window, _app: &mut rgpui::App) -> AnyElement {
    div()
        .id("root")
        .size_full()
        .bg(rgb(0xffffff))
        .p(px(16.0))
        .gap(px(8.0))
        .flex()
        .flex_col()
        .child(div().id("swatch-red").size(px(64.0)).bg(rgb(0xe5484d)))
        .child(div().id("swatch-blue").size(px(64.0)).bg(rgb(0x2f80ed)))
        .into_any_element()
}

fn scenes() -> Result<SceneRegistry> {
    let mut registry = SceneRegistry::new();
    registry.register(Scene {
        name: "hello",
        description: "文本 + 按钮，验证元素树里的稳定 key",
        build: hello_scene,
    })?;
    registry.register(Scene {
        name: "palette",
        description: "两块色板，验证像素输出",
        build: palette_scene,
    })?;
    registry.register(Scene {
        name: "drag",
        description: "拖拽块，验证 drag/drag_key 脚本手势",
        build: drag_scene,
    })?;
    registry.register(Scene {
        name: "timer",
        description: "300ms 定时器，验证 wait 时间锚点",
        build: timer_scene,
    })?;
    Ok(registry)
}

fn main() -> Result<()> {
    cli_main(scenes()?)
}
