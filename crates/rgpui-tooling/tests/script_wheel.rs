//! 脚本滚轮事件：无头 CLI 的 `wheel` / `wheel_key` 必须真正驱动滚动，而不只是能解析 JSON。

use rgpui::{
    AnyElement, App, IntoElement, MouseButton, ScrollableElement, Window, div, prelude::*, px,
};
use rgpui_tooling::{RunOptions, Scene, SceneRegistry, WgpuHeadlessRenderer, run};
use serde_json::Value;
use std::fs;

fn scroll_scene(_window: &mut Window, _app: &mut App) -> AnyElement {
    div()
        .id("root")
        .size_full()
        .child(
            div().id("scroll-area").size_full().child(
                div()
                    .size_full()
                    .overflow_y_scrollbar()
                    .child(
                        div()
                            .id("anchor")
                            .w_full()
                            .h(px(100.0))
                            .flex_shrink_0()
                            // 有 hitbox，`wheel_key` 才能从边界记录里定位到它。
                            .on_mouse_down(MouseButton::Left, |_, _, _| {}),
                    )
                    .child(div().id("tall").w_full().h(px(400.0)).flex_shrink_0()),
            ),
        )
        .into_any_element()
}

fn registry() -> SceneRegistry {
    let mut registry = SceneRegistry::new();
    registry
        .register(Scene {
            name: "scroll",
            description: "可滚动区域，脚本滚轮事件用",
            build: scroll_scene,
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

/// 无 GPU 环境跳过；否则跑一段脚本并返回 inspector 树。
fn run_wheel_script(test_name: &str, script_json: &str) -> Option<Value> {
    let size = rgpui::size(px(200.0), px(120.0)).to_device_pixels(2.0);
    if WgpuHeadlessRenderer::new(size).is_err() {
        eprintln!("跳过：本机没有可用的离屏渲染器");
        return None;
    }

    let tag = format!("rgpui-tooling-{test_name}-{}", std::process::id());
    let script = std::env::temp_dir().join(format!("{tag}.json"));
    let tree = std::env::temp_dir().join(format!("{tag}.tree.json"));
    fs::write(&script, script_json).expect("写脚本应成功");

    let options = RunOptions {
        scene: "scroll".to_owned(),
        script: Some(script.clone()),
        tree: Some(tree.clone()),
        width: 200,
        height: 120,
        ..RunOptions::default()
    };
    let (output, _) = run(&registry(), &options).expect("无头渲染与脚本注入应成功");
    let _ = fs::remove_file(&script);
    let _ = fs::remove_file(&tree);
    Some(output.inspector.expect("导出树时应产出 inspector JSON"))
}

fn assert_scrolled(inspector: &Value) {
    let bounds = bounds_for_label(inspector, "anchor").expect("inspector 里应有滚动内容元素");
    assert!(
        bounds[1] < 0.0,
        "wheel 的负 dy 应让内容向上滚动（y={}）",
        bounds[1]
    );
}

#[test]
fn script_wheel_scrolls_headless_scene() {
    let Some(inspector) = run_wheel_script(
        "wheel",
        r#"[{"type":"wheel","x":100.0,"y":60.0,"dx":0.0,"dy":-40.0}]"#,
    ) else {
        return;
    };
    assert_scrolled(&inspector);
}

#[test]
fn script_wheel_key_scrolls_headless_scene() {
    let Some(inspector) = run_wheel_script(
        "wheel-key",
        r#"[{"type":"wheel_key","key":"anchor","dx":0.0,"dy":-40.0}]"#,
    ) else {
        return;
    };
    assert_scrolled(&inspector);
}
