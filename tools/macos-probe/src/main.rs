//! macOS 真机平台 API 探针（仅用于 WSM guest 人工验收，不加入主 workspace）。
//!
//! 逐项调用 docs/linux-api-parity-audit.md 中 M1–M22 可在无人工交互下验证的运行时 API，
//! 以 `PROBE key=value` 形式同时输出到 stdout 与 /tmp/rgpui-macos-probe.txt。

use std::{io::Write, time::Duration};

use rgpui::{
    App, Bounds, Context, PermissionType, Render, SharedString, Tray, Window, WindowBounds,
    WindowOptions, div, prelude::*, px, size,
};
use rgpui_platform::application;

fn probe(msg: &str) {
    println!("PROBE {msg}");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("/tmp/rgpui-macos-probe.txt")
    {
        let _ = writeln!(f, "PROBE {msg}");
        let _ = f.flush();
    }
}

struct ProbeView {
    title: SharedString,
}

impl Render for ProbeView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .items_center()
            .justify_center()
            .text_xl()
            .child(self.title.clone())
    }
}

fn main() {
    rgpui::init_logging();
    let _ = std::fs::write("/tmp/rgpui-macos-probe.txt", "");
    probe("m1_text_system=font-kit-enabled");

    application().run(|cx: &mut App| {
        cx.set_keep_alive_without_windows(true);

        for kind in [
            PermissionType::Accessibility,
            PermissionType::ScreenCapture,
            PermissionType::InputMonitoring,
        ] {
            probe(&format!(
                "m5_permission_{kind:?}={:?}",
                cx.check_permission(kind)
            ));
        }

        probe(&format!(
            "m15_auto_launch={}",
            cx.is_auto_launch_enabled("rgpui.macos.probe")
        ));
        probe(&format!("m22_network_status={:?}", cx.network_status()));
        probe(&format!("m21_display_count={}", cx.displays().len()));
        for (i, display) in cx.displays().iter().enumerate() {
            probe(&format!(
                "m21_display_{i}={:?} bounds={:?}",
                display.id(),
                display.bounds()
            ));
        }
        probe(&format!("m4_focused_before={:?}", cx.focused_window_info()));

        let tray = Tray::new().tooltip("rgpui macOS probe");
        cx.set_tray(tray, None);
        probe("m2_set_tray=called");

        let bounds = Bounds::centered(None, size(px(420.), px(280.)), cx);
        let window_handle = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                |window, cx| {
                    probe(&format!("m18_gpu_specs={:?}", window.gpu_specs()));
                    probe(&format!("m9_bounds_initial={:?}", window.window_bounds()));
                    probe(&format!(
                        "m11_is_maximized_initial={}",
                        window.is_maximized()
                    ));
                    probe(&format!("m12_button_layout={:?}", cx.button_layout()));
                    probe(&format!(
                        "m13_window_stack_len={:?}",
                        cx.window_stack().map(|s| s.len())
                    ));
                    probe(&format!(
                        "m13_active_window={}",
                        cx.active_window().is_some()
                    ));
                    probe(&format!(
                        "m13_tabbed_windows={:?}",
                        window.tabbed_windows().map(|t| t.len())
                    ));

                    let mut moved = bounds;
                    moved.origin.x += px(20.);
                    moved.origin.y += px(20.);
                    window.set_position(moved.origin);
                    probe(&format!(
                        "m9_bounds_after_set_position={:?}",
                        window.window_bounds()
                    ));

                    window.request_attention();
                    probe("m10_request_attention=called");

                    cx.new(|_| ProbeView {
                        title: "macOS 真机探针 · 中文渲染".into(),
                    })
                },
            )
            .ok();

        cx.spawn(move |cx: &mut rgpui::AsyncApp| {
            let cx = cx.clone();
            async move {
                smol::Timer::after(Duration::from_millis(1200)).await;
                cx.update(|app: &mut App| {
                    if let Some(handle) = window_handle {
                        let _ = app.update_window(*handle, |_, window, cx| {
                            probe(&format!(
                                "m9_bounds_after_delay={:?}",
                                window.window_bounds()
                            ));
                            probe(&format!(
                                "m13_active_window_after={}",
                                cx.active_window().is_some()
                            ));
                        });
                    }
                    probe(&format!("m4_focused_after={:?}", app.focused_window_info()));
                    probe("m20_before_tray_icon_bounds");
                    probe(&format!(
                        "m20_tray_icon_bounds={:?}",
                        app.tray_icon_bounds()
                    ));
                    probe("m20_after_tray_icon_bounds");
                    probe("before_quit");
                    app.quit();
                    probe("after_quit");
                });
            }
        })
        .detach();
    });
}
