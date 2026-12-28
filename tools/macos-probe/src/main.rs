//! macOS 真机平台 API 探针（仅用于 WSM guest 人工验收，不加入主 workspace）。
//!
//! 逐项调用 docs/linux-api-parity-audit.md 中 M1–M22 可在无人工交互下验证的运行时 API，
//! 以 `PROBE key=value` 形式同时输出到 stdout 与 /tmp/rgpui-macos-probe.txt。

use std::{
    ffi::CStr,
    io::Write,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use cocoa::base::{BOOL, NO, YES, id, nil};
use objc::{
    msg_send,
    runtime::{Class, object_getClass},
    sel, sel_impl,
};
use rgpui::{
    App, Bounds, Context, Entity, PermissionType, Render, SharedString, Subscription,
    TitlebarOptions, Tray, Window, WindowBounds, WindowOptions, div,
    input_ui::{Input, InputContentType, InputState},
    prelude::*,
    px, size,
};
use rgpui_platform::application;

static M7_NESTED_CALLS: AtomicUsize = AtomicUsize::new(0);
static M12_BUTTON_LAYOUT_EVENTS: AtomicUsize = AtomicUsize::new(0);

/// 解析 0/1、false/true 开关环境变量；仅显式真值视为开启。
fn env_flag(name: &str) -> bool {
    match std::env::var(name) {
        Ok(v) => matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"),
        Err(_) => false,
    }
}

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

/// 按标题查找 NSWindow（仅用于触发 AppKit 原生关闭询问）。
unsafe fn ns_window_with_title(title: &str) -> Option<id> {
    let app: id = msg_send![Class::get("NSApplication")?, sharedApplication];
    let windows: id = msg_send![app, orderedWindows];
    if windows == nil {
        return None;
    }
    let count: usize = msg_send![windows, count];
    for i in 0..count {
        let window: id = msg_send![windows, objectAtIndex: i];
        let ns_title: id = msg_send![window, title];
        if ns_title == nil {
            continue;
        }
        let cstr: *const std::os::raw::c_char = msg_send![ns_title, UTF8String];
        if cstr.is_null() {
            continue;
        }
        if unsafe { CStr::from_ptr(cstr) }.to_string_lossy() == title {
            return Some(window);
        }
    }
    None
}

struct ProbeView {
    title: SharedString,
    /// 保活 M12 按钮布局变化订阅，避免注册后立即失效。
    _layout_subscription: Option<Subscription>,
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

/// M17：带语义内容类型的输入框，渲染时会调用 set_text_content_type。
struct ProbeInputView {
    input: Entity<InputState>,
}

impl Render for ProbeInputView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .items_center()
            .justify_center()
            .p_4()
            .child(Input::new(&self.input).content_type(InputContentType::Name))
    }
}

fn main() {
    rgpui::init_logging();
    let _ = std::fs::write("/tmp/rgpui-macos-probe.txt", "");
    probe("m1_text_system=font-kit-enabled");

    // RGPUI_PROBE_INTERACTIVE=1：只开一个窗口并常驻，记录人工键鼠操作引起的状态变化；
    // 自动模式仍开 3 个窗口以覆盖 M8 / M17 / M19。
    let interactive = env_flag("RGPUI_PROBE_INTERACTIVE");
    let main_title = if interactive {
        "rgpui 手动验收"
    } else {
        "rgpui M7 probe"
    };
    let app = application();
    app.on_reopen(|_| probe("m3_reopen_callback=fired"));
    app.run(move |cx: &mut App| {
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

        // M3：applicationShouldHandleReopen:hasVisibleWindows: 的 Objective-C 类型编码
        // 必须返回 BOOL（B）且带 BOOL 参数，否则 Dock 重开读到栈上垃圾值。
        unsafe {
            let app: id = msg_send![Class::get("NSApplication").unwrap(), sharedApplication];
            let delegate: id = msg_send![app, delegate];
            if delegate != nil {
                let cls = object_getClass(delegate);
                if let Some(method) = (*cls).instance_method(sel!(
                    applicationShouldHandleReopen:hasVisibleWindows:
                )) {
                    probe(&format!(
                        "m3_reopen_signature=return={:?} arg3={:?} args={}",
                        method.return_type(),
                        method.argument_type(3),
                        method.arguments_count()
                    ));
                } else {
                    probe("m3_reopen_signature=missing");
                }
            }
        }

        // M14：原生通知投递。
        // macOS 的 UNUserNotificationCenter 必须从 .app bundle 内调用；
        // 直接运行命令行二进制（如 /tmp/unc_test）会在 currentNotificationCenter 处 SIGSEGV。
        // 用 bundle 包装 macos_probe 后设 RGPUI_PROBE_NOTIFICATION=1 即可实测。
        probe(&format!(
            "m14_executable={:?}",
            std::env::current_exe().unwrap_or_default()
        ));
        if env_flag("RGPUI_PROBE_NOTIFICATION") {
            probe(&format!(
                "m14_show_notification={:?}",
                cx.show_notification("rgpui 真机探针", "M14 原生通知投递测试")
            ));
        } else {
            probe("m14_show_notification=skipped_env_not_set");
        }

        // M16：屏幕捕获源枚举（显示器 + 窗口）
        probe("m16_before_get_sources");
        let sources_rx = cx.screen_capture_sources();
        probe("m16_after_get_sources");

        let tray = Tray::new().tooltip("rgpui macOS probe");
        cx.set_tray(tray, None);
        probe("m2_set_tray=called");

        let bounds = Bounds::centered(None, size(px(420.), px(280.)), cx);
        let window_handle = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some(main_title.into()),
                        ..Default::default()
                    }),
                    tabbing_identifier: Some("rgpui.probe.tabs".into()),
                    ..Default::default()
                },
                |window, cx| {
                    probe(&format!("m18_gpu_specs={:?}", window.gpu_specs()));
                    probe(&format!("m9_bounds_initial={:?}", window.window_bounds()));
                    probe(&format!("m11_is_maximized_initial={}", window.is_maximized()));
                    probe(&format!("m12_button_layout={:?}", cx.button_layout()));
                    probe(&format!(
                        "m13_window_stack_len={:?}",
                        cx.window_stack().map(|s| s.len())
                    ));
                    probe(&format!("m13_active_window={}", cx.active_window().is_some()));
                    probe(&format!(
                        "m13_tabbed_windows={:?}",
                        window.tabbed_windows().map(|t| t.len())
                    ));

                    // M7：在 should_close 询问期间触发一次嵌套的 windowShouldClose:，
                    // 平台层必须返回 NO（禁止关闭），且不能吞掉/重入回调。
                    window.on_window_should_close(&*cx, move |_, _| {
                        if interactive {
                            // 手动验收时允许通过红按钮关闭窗口。
                            return true;
                        }
                        if M7_NESTED_CALLS.fetch_add(1, Ordering::SeqCst) == 0 {
                            unsafe {
                                if let Some(native) = ns_window_with_title(main_title) {
                                    let nested: BOOL = msg_send![native, windowShouldClose: nil];
                                    probe(&format!("m7_nested_should_close={nested}"));
                                } else {
                                    probe("m7_nested_should_close=no_native_window");
                                }
                            }
                        }
                        false
                    });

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

                    // M12：全屏切换时平台层会触发 button_layout_changed 回调；
                    // 回调里读 window_bounds / is_maximized 同时检验不会与窗口状态锁重入死锁。
                    let layout_subscription =
                        window.observe_button_layout_changed(move |window, cx| {
                            let count = M12_BUTTON_LAYOUT_EVENTS.fetch_add(1, Ordering::SeqCst) + 1;
                            probe(&format!(
                                "m12_button_layout_changed count={count} bounds={:?} maximized={} button_layout={:?}",
                                window.window_bounds(),
                                window.is_maximized(),
                                cx.button_layout()
                            ));
                        });
                    probe("m12_button_layout_observer=registered");

                    cx.new(|_| ProbeView {
                        title: "macOS 真机探针 · 中文渲染".into(),
                        _layout_subscription: Some(layout_subscription),
                    })
                },
            )
            .ok();

        // M8 / M17：mouse_passthrough 建窗字段 + set_mouse_passthrough 运行时切换，
        // 以及带 InputContentType 的输入框渲染（触发 set_text_content_type）。
        // 交互模式只保留一个窗口，避免多个窗口互相遮挡导致操作混淆。
        let passthrough_handle = if !interactive {
            let passthrough_bounds = Bounds::centered(None, size(px(300.), px(180.)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(passthrough_bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("rgpui M8 probe".into()),
                        ..Default::default()
                    }),
                    mouse_passthrough: true,
                    app_owns_titlebar_drag: true,
                    ..Default::default()
                },
                |window, cx| {
                    probe(&format!(
                        "m8_ignores_mouse_events_initial={}",
                        unsafe {
                            let native = ns_window_with_title("rgpui M8 probe");
                            match native {
                                Some(w) => {
                                    let v: BOOL = msg_send![w, ignoresMouseEvents];
                                    v == YES
                                }
                                None => false,
                            }
                        }
                    ));
                    window.set_mouse_passthrough(false);
                    probe(&format!(
                        "m8_ignores_mouse_events_after_false={}",
                        unsafe {
                            let native = ns_window_with_title("rgpui M8 probe");
                            match native {
                                Some(w) => {
                                    let v: BOOL = msg_send![w, ignoresMouseEvents];
                                    v == YES
                                }
                                None => true,
                            }
                        }
                    ));
                    let input = cx.new(|cx| InputState::new(window, cx));
                    cx.new(|_| ProbeInputView { input })
                },
            )
            .ok()
        } else {
            None
        };

        // M19：两个相同 tabbing_identifier 的窗口，验证原生标签页与 selectNextTab:。
        let tab_handle = if !interactive {
            let tab_bounds = Bounds::centered(None, size(px(320.), px(200.)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(tab_bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("rgpui M19 tab B".into()),
                        ..Default::default()
                    }),
                    tabbing_identifier: Some("rgpui.probe.tabs".into()),
                    ..Default::default()
                },
                |_window, cx| {
                    cx.new(|_| ProbeView {
                        title: "M19 tab B".into(),
                        _layout_subscription: None,
                    })
                },
            )
            .ok()
        } else {
            None
        };

        cx.spawn(move |cx: &mut rgpui::AsyncApp| {
            let cx = cx.clone();
            async move {
                // M16：等待 ScreenCapture 授权回调（最多 2 秒），授权成功后顺带验证帧流。
                let sources_result = smol::future::or(
                    async { Some(sources_rx.await) },
                    async {
                        smol::Timer::after(Duration::from_millis(2000)).await;
                        None
                    },
                )
                .await;
                let m16 = match sources_result {
                    Some(Ok(Ok(sources))) => {
                                let mut metas = Vec::new();
                                for (i, source) in sources.iter().enumerate() {
                                    match source.metadata() {
                                        Ok(meta) => metas.push(format!(
                                            "{i}:{}:{}x{}:main={:?}",
                                            meta.label.unwrap_or_default(),
                                            meta.resolution.width.0,
                                            meta.resolution.height.0,
                                            meta.is_main
                                        )),
                                        Err(e) => metas.push(format!("{i}:err:{e}")),
                                    }
                                }
                                let list = format!("ok count={} [{}]", metas.len(), metas.join(", "));

                                // 选主显示器（或首个源）开启 1.5 秒帧流，统计回调帧数后释放。
                                let picked = sources
                                    .iter()
                                    .find(|s| {
                                        s.metadata()
                                            .map(|m| m.is_main.unwrap_or(false))
                                            .unwrap_or(false)
                                    })
                                    .or_else(|| sources.first());
                                let stream_result = if let Some(source) = picked {
                                    let frames = Arc::new(AtomicUsize::new(0));
                                    let counter = frames.clone();
                                    let fg = cx.foreground_executor().clone();
                                    let stream_rx = source.stream(
                                        &fg,
                                        Box::new(move |_| {
                                            counter.fetch_add(1, Ordering::SeqCst);
                                        }),
                                    );
                                    let started = smol::future::or(
                                        async { stream_rx.await.ok().and_then(|r| r.ok()) },
                                        async {
                                            smol::Timer::after(Duration::from_millis(2000)).await;
                                            None
                                        },
                                    )
                                    .await;
                                    match started {
                                        Some(stream) => {
                                            smol::Timer::after(Duration::from_millis(1500)).await;
                                            let n = frames.load(Ordering::SeqCst);
                                            let meta = stream.metadata().ok().map(|m| {
                                                format!(
                                                    "{}:{}x{}",
                                                    m.label.unwrap_or_default(),
                                                    m.resolution.width.0,
                                                    m.resolution.height.0
                                                )
                                            }).unwrap_or_default();
                                            drop(stream);
                                            format!("started frames={n} meta={meta}")
                                        }
                                        None => "start_failed_or_timeout".to_string(),
                                    }
                                } else {
                                    "no_source".to_string()
                                };
                                probe(&format!("m16_stream_result={stream_result}"));
                                list
                    }
                    Some(Ok(Err(e))) => format!("error={e}"),
                    Some(Err(_)) => "channel_closed".to_string(),
                    None => "timeout".to_string(),
                };
                probe(&format!("m16_screen_capture_sources={m16}"));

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
                            probe(&format!(
                                "m19_tabbed_windows={:?}",
                                window.tabbed_windows().map(|t| t.len())
                            ));
                            if !interactive {
                                window.zoom_window();
                                probe("m11_zoom_requested=called");
                            }
                        });
                    }
                    if let Some(handle) = tab_handle {
                        let _ = app.update_window(*handle, |_, window, _| {
                            probe(&format!(
                                "m19_tab_b_tabbed_windows={:?}",
                                window.tabbed_windows().map(|t| t.len())
                            ));
                        });
                    }
                    probe(&format!("m4_focused_after={:?}", app.focused_window_info()));
                    probe("m20_before_tray_icon_bounds");
                    probe(&format!("m20_tray_icon_bounds={:?}", app.tray_icon_bounds()));
                    probe("m20_after_tray_icon_bounds");

                    // M17：关闭含 Input 的窗口，让 dealloc_view 清理 CONTENT_TYPES
                    if let Some(handle) = passthrough_handle {
                        let _ = app.update_window(*handle, |_, window, _| {
                            window.remove_window();
                        });
                        probe("m17_input_window_removed=called");
                    }
                });

                // M3：hasVisibleWindows = NO 时应触发 on_reopen 回调并返回 NO。
                // 必须在启动闭包释放 App 借用之后调用。
                unsafe {
                    let app: id = msg_send![Class::get("NSApplication").unwrap(), sharedApplication];
                    let delegate: id = msg_send![app, delegate];
                    let ret: BOOL = msg_send![delegate, applicationShouldHandleReopen: nil hasVisibleWindows: false];
                    probe(&format!("m3_reopen_return={ret}"));
                }

                if interactive {
                    probe("interactive_mode=ready");
                    probe("manual_hint=单窗口模式 | 拖动标题栏(M6) | Alt+点绿按钮最大化(M12) | 授权辅助功能(M4) | 点红按钮关闭窗口结束");
                    let mut last = String::new();
                    let mut fullscreen_since: Option<std::time::Instant> = None;
                    loop {
                        smol::Timer::after(Duration::from_millis(500)).await;
                        let state = cx.update(|app: &mut App| -> Option<String> {
                            if app.window_stack().unwrap_or_default().is_empty() {
                                return None;
                            }
                            let handle = window_handle?;
                            app.update_window(*handle, |_, window, cx| {
                                format!(
                                    "bounds={:?} maximized={} button_layout={:?} tabs={:?} focused={:?}",
                                    window.window_bounds(),
                                    window.is_maximized(),
                                    cx.button_layout(),
                                    window.tabbed_windows().map(|t| t.len()),
                                    cx.focused_window_info()
                                )
                            })
                            .ok()
                        });
                        match state {
                            Some(s) => {
                                if s != last {
                                    probe(&format!("manual_state={s}"));
                                    last = s.clone();
                                }
                                // WSM guest 全屏时无法接收 ⌘Ctrl+F 或唤出菜单栏，
                                // 进入全屏 1.5 秒后自动调 toggleFullScreen: 还原，避免卡死。
                                if s.contains("bounds=Fullscreen") {
                                    let entered = fullscreen_since.get_or_insert_with(std::time::Instant::now);
                                    if entered.elapsed() >= Duration::from_millis(1500) {
                                        unsafe {
                                            if let Some(native) = ns_window_with_title(main_title) {
                                                let _: () = msg_send![native, toggleFullScreen: nil];
                                                probe("manual_fullscreen_auto_exit=sent");
                                            }
                                        }
                                        fullscreen_since = None;
                                    }
                                } else {
                                    fullscreen_since = None;
                                }
                            }
                            None => {
                                probe("interactive_mode=all_windows_closed");
                                break;
                            }
                        }
                    }
                    cx.update(|app: &mut App| app.quit());
                    return;
                }

                // M11 / M19：等待 zoom 动画与原生标签页切换完成
                smol::Timer::after(Duration::from_millis(700)).await;
                cx.update(|app: &mut App| {
                    if let Some(handle) = window_handle {
                        let _ = app.update_window(*handle, |_, window, _| {
                            probe(&format!("m11_is_maximized_after_zoom={}", window.is_maximized()));
                            probe(&format!("m11_bounds_after_zoom={:?}", window.window_bounds()));
                        });
                    }
                });
                unsafe {
                    if let Some(native) = ns_window_with_title("rgpui M7 probe") {
                        let _: () = msg_send![native, selectNextTab: nil];
                        probe("m19_select_next_tab=sent");
                    } else {
                        probe("m19_select_next_tab=no_native_window");
                    }
                }
                smol::Timer::after(Duration::from_millis(200)).await;
                cx.update(|app: &mut App| {
                    probe(&format!("m19_active_window_after={:?}", app.active_window()));
                });

                // M7：performClose: 是同步 AppKit 调用，会在回调里重入 App，
                // 必须在 cx.update 释放 App 借用之后从前台执行器触发。
                smol::Timer::after(Duration::from_millis(100)).await;
                unsafe {
                    if let Some(native) = ns_window_with_title("rgpui M7 probe") {
                        let _: () = msg_send![native, performClose: nil];
                        probe("m7_perform_close=sent");
                    } else {
                        probe("m7_perform_close=no_native_window");
                    }
                }

                smol::Timer::after(Duration::from_millis(400)).await;
                cx.update(|app: &mut App| {
                    probe(&format!(
                        "m7_nested_calls={}",
                        M7_NESTED_CALLS.load(Ordering::SeqCst)
                    ));
                    let still_open = window_handle
                        .map(|h| app.window_stack().map(|s| s.contains(&h)).unwrap_or(false))
                        .unwrap_or(false);
                    probe(&format!("m7_window_still_open={still_open}"));
                    probe("before_quit");
                    app.quit();
                    probe("after_quit");
                });
            }
        })
        .detach();
    });
}
