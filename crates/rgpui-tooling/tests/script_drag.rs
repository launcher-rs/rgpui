//! 脚本拖拽事件：无头 CLI 的 `drag` / `drag_key` 必须真正合成
//! move → down → 缓动 move → up，而不是只解析 JSON。

use rgpui::{AnyElement, App, IntoElement, MouseButton, Window, div, prelude::*, px, rgb};
use rgpui_tooling::{RunOptions, Scene, SceneRegistry, WgpuHeadlessRenderer, run};
use serde_json::Value;
use std::fs;

fn drag_scene(window: &mut Window, app: &mut App) -> AnyElement {
    let offset = window.use_state(app, |_, _| 0.0f32);
    let start_x = window.use_state(app, |_, _| 0.0f32);
    let offset_handle = offset.clone();
    let start_handle = start_x;
    let width = 20.0 + *offset.read(app);

    div()
        .id("root")
        .size_full()
        .bg(rgb(0xffffff))
        .p(px(12.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .id("indicator")
                .w(px(width))
                .h(px(20.0))
                .bg(rgb(0x2f80ed))
                // 注册 hitbox，才能在 inspector 边界记录里找到它。
                .on_mouse_down(MouseButton::Left, |_, _, _| {}),
        )
        .child(
            div()
                .id("drag-area")
                .w(px(160.0))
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

fn registry() -> SceneRegistry {
    let mut registry = SceneRegistry::new();
    registry
        .register(Scene {
            name: "drag",
            description: "拖拽块，脚本 drag/drag_key 事件用",
            build: drag_scene,
        })
        .expect("测试场景注册不应失败");
    registry
}

/// inspector 是递归 JSON；按 label 找到元素的 `[x, y, w, h]`。
fn bounds_for_label(node: &Value, label: &str) -> Option<[f32; 4]> {
    if node.get("label").and_then(Value::as_str) == Some(label) {
        let bounds = node.get("bounds")?.as_array()?;
        return Some([
            bounds.first()?.as_f64()? as f32,
            bounds.get(1)?.as_f64()? as f32,
            bounds.get(2)?.as_f64()? as f32,
            bounds.get(3)?.as_f64()? as f32,
        ]);
    }
    node.get("tree")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find_map(|child| bounds_for_label(child, label))
}

/// 无 GPU 环境跳过；否则跑一段脚本并返回 inspector 树与 trace 帧数。
fn run_drag_script(test_name: &str, script_json: &str) -> Option<(Value, usize)> {
    let size = rgpui::size(px(200.0), px(140.0)).to_device_pixels(2.0);
    if WgpuHeadlessRenderer::new(size).is_err() {
        eprintln!("跳过：本机没有可用的离屏渲染器");
        return None;
    }

    let tag = format!("rgpui-tooling-{test_name}-{}", std::process::id());
    let script = std::env::temp_dir().join(format!("{tag}.json"));
    let tree = std::env::temp_dir().join(format!("{tag}.tree.json"));
    fs::write(&script, script_json).expect("写脚本应成功");

    let options = RunOptions {
        scene: "drag".to_owned(),
        script: Some(script.clone()),
        tree: Some(tree.clone()),
        width: 200,
        height: 140,
        ..RunOptions::default()
    };
    let (output, _) = run(&registry(), &options).expect("无头渲染与脚本注入应成功");
    let _ = fs::remove_file(&script);
    let _ = fs::remove_file(&tree);
    Some((
        output.inspector.expect("导出树时应产出 inspector JSON"),
        output.trace.len(),
    ))
}

fn assert_dragged(inspector: &Value) {
    let bounds = bounds_for_label(inspector, "indicator").expect("inspector 里应有指示条");
    assert!(
        bounds[2] > 45.0,
        "向右拖 40px 后指示条应变宽，实际宽度 {}",
        bounds[2]
    );
}

#[test]
fn script_drag_uses_eased_steps_and_virtual_clock() {
    let Some((inspector, trace_len)) = run_drag_script(
        "drag",
        r#"[{"type":"drag","x":92.0,"y":80.0,"dx":40.0,"dy":0.0,"steps":4,"dur":0.2}]"#,
    ) else {
        return;
    };
    assert_dragged(&inspector);
    // scene 起点 1 条 + 脚本事件 1 条 + move/down + 4 步 move + up 共 7 条手势锚点
    // + 最终 capture 1 条 + C8 的 gpu_context_released 1 条。
    assert_eq!(trace_len, 11);
}

#[test]
fn script_drag_key_locates_element_by_key() {
    let Some((inspector, _)) = run_drag_script(
        "drag-key",
        r#"[{"type":"drag_key","key":"drag-area","dx":40.0,"dy":0.0,"steps":4,"dur":0.2}]"#,
    ) else {
        return;
    };
    assert_dragged(&inspector);
}
