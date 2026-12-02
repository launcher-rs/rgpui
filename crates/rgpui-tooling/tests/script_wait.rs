//! 脚本 `wait` 事件：无头 CLI 必须能按固定帧步推进虚拟时钟，
//! 让定时器/动画的中间态可被 agent 复现，而不是依赖墙钟。

use rgpui::{AnyElement, App, IntoElement, MouseButton, Window, div, prelude::*, px, rgb};
use rgpui_tooling::{RunOptions, Scene, SceneRegistry, WgpuHeadlessRenderer, run};
use serde_json::Value;
use std::{fs, time::Duration};

fn timer_scene(window: &mut Window, app: &mut App) -> AnyElement {
    let ready = window.use_state(app, |_, _| false);
    // 未等到定时器的场景会在 App 退出时结束任务；用弱句柄避免持有 Entity 触发泄漏检查。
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
        .p(px(12.0))
        .child(
            div()
                .id("ready")
                .w(px(width))
                .h(px(20.0))
                .bg(rgb(0x2f80ed))
                // 注册 hitbox，才能在 inspector 边界记录里找到它。
                .on_mouse_down(MouseButton::Left, |_, _, _| {}),
        )
        .into_any_element()
}

fn registry() -> SceneRegistry {
    let mut registry = SceneRegistry::new();
    registry
        .register(Scene {
            name: "timer",
            description: "300ms 后变宽的指示条，验证 wait 时间锚点",
            build: timer_scene,
        })
        .expect("测试场景注册不应失败");
    registry
}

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

/// 无 GPU 环境跳过；否则跑脚本并返回指示条宽度。
fn run_wait_script(test_name: &str, script_json: &str) -> Option<f32> {
    let size = rgpui::size(px(200.0), px(80.0)).to_device_pixels(2.0);
    if WgpuHeadlessRenderer::new(size).is_err() {
        eprintln!("跳过：本机没有可用的离屏渲染器");
        return None;
    }

    let tag = format!("rgpui-tooling-{test_name}-{}", std::process::id());
    let script = std::env::temp_dir().join(format!("{tag}.json"));
    let tree = std::env::temp_dir().join(format!("{tag}.tree.json"));
    fs::write(&script, script_json).expect("写脚本应成功");

    let options = RunOptions {
        scene: "timer".to_owned(),
        script: Some(script.clone()),
        tree: Some(tree.clone()),
        width: 200,
        height: 80,
        ..RunOptions::default()
    };
    let (output, _) = run(&registry(), &options).expect("无头渲染与脚本注入应成功");
    let _ = fs::remove_file(&script);
    let _ = fs::remove_file(&tree);
    let inspector = output.inspector.expect("导出树时应产出 inspector JSON");
    let bounds = bounds_for_label(&inspector, "ready").expect("inspector 里应有指示条");
    Some(bounds[2])
}

#[test]
fn script_wait_advances_virtual_clock_for_timers() {
    let Some(width_before) = run_wait_script("no-wait", r#"[]"#) else {
        return;
    };
    let Some(width_after) = run_wait_script("wait", r#"[{"type":"wait","seconds":0.5}]"#) else {
        return;
    };
    assert_eq!(width_before, 20.0, "未推进时钟时定时器不应触发");
    assert_eq!(width_after, 80.0, "wait 推进虚拟时钟后定时器应触发");
}
