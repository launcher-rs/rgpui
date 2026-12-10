//! 移动端共享 UI：`hello_mobile` 三端（桌面 / Android / iOS）共用同一套视图。
//!
//! 平台差异只收敛在入口函数（`main.rs` / `android_main` / iOS 导出函数），
//! 视图代码经 [`rgpui_platform::target_platform`] 做运行时分支，不写 `#[cfg]`。

use rgpui::input_ui::{Input, InputState};
use rgpui::{
    App, BatteryStatus, Context, Entity, PermissionStatus, PermissionType, Role, Window, div,
    prelude::*, px, rgb,
};
use rgpui_platform::target_platform;

/// PlatformView 句柄：真机是 Android 原生 View，桌面只留空占位保持同一套 UI。
#[cfg(target_os = "android")]
type NativeViewHandle = rgpui_android::platform_view::PlatformViewHandle;
#[cfg(not(target_os = "android"))]
type NativeViewHandle = ();

/// 移动端冒烟视图：展示当前平台 + 点按计数（顺带验证触摸→点击）+
/// 电池状态（M3-7 系统 API 示例：点击时短振并刷新电量）+
/// 输入框（M3-2 输入法 testbed：拼音组词真机可 typing）。
pub struct HelloMobile {
    /// 点按/触摸计数（验证点击是否送达）。
    taps: u32,
    /// 输入法 testbed 输入框。
    input: Entity<InputState>,
    /// PlatformView 句柄（drop 即移除原生 View）。
    native_view: Option<NativeViewHandle>,
}

/// 热更新自检标记：改这个常量再保存，界面上的数字应立即跟着变。
///
/// 刻意用 `const` 而不是 `static`/结构体字段——常量值会被内联进 `render` 的函数体，
/// 属于「内容改动」，编辑守卫判定为可出补丁；改结构则会要求重装 APK。
const BUILD_STAMP: u32 = 3;

/// Linux 桌面热补丁的 ASLR 哨兵（`subsecond::apply_patch` 从补丁 .so 里取 `main`）。
///
/// 只在 CLI 传入 `--cfg hot_reload_patch` 时编进 cdylib：基线 exe 用的是 std 生成的真实 `main`，
/// 两个同名符号同时进 exe 会冲突；补丁 .so 里没有真实 main，必须有这个哨兵，
/// 否则 subsecond 在 `lib.get(b"main").unwrap()` 处直接 panic。
/// Android 的哨兵在 `rgpui_android::aslr_anchor`，这里只管 Linux 桌面。
#[cfg(all(hot_reload_patch, target_os = "linux"))]
#[unsafe(no_mangle)]
pub extern "C" fn main() -> i32 {
    // 顺带引用保活静态，防止优化器把整段去掉。
    let _ = &KEEP_APP_CODE;
    0
}

/// 保活：cdylib 默认隐藏本 crate 的非 no_mangle 符号，没有任何引用时
/// 链接器会把 `HelloMobile::render` 等单态化实例整段 GC 掉，补丁 .so 里
/// 就只剩依赖库的代码——跳板表按符号名 join 时自然找不到渲染边界。
#[cfg(all(hot_reload_patch, target_os = "linux"))]
#[used]
static KEEP_APP_CODE: fn(&mut App) = open_main_window;

impl Render for HelloMobile {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let platform = target_platform();
        log::info!("hello_mobile: render 执行 BUILD_STAMP={BUILD_STAMP}");
        let taps = self.taps;
        let subtitle = if platform.is_mobile() {
            "触摸优先：热更新已生效"
        } else {
            "桌面预览：同一套代码，真机行为以 Android 为准"
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .items_center()
            .justify_center()
            .size_full()
            .bg(rgb(0x1a1a2e))
            .text_color(rgb(0xffffff))
            .child(div().text_3xl().child(format!("Hello, {platform}!")))
            .child(div().text_lg().child(subtitle))
            .child(
                div()
                    .text_sm()
                    .child(format!("热更新自检标记：{BUILD_STAMP}")),
            )
            .child(div().text_xl().child(format!("触摸 / 点击次数: {taps}")))
            .child(div().text_lg().child(battery_line(&cx.battery_status())))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .items_center()
                    // 根视图是白字，输入框底白：显式深色否则白字看不见。
                    .child(
                        div()
                            .w(px(220.0))
                            .child(Input::new(&self.input).text_color(rgb(0x111111))),
                    )
                    // 键盘按钮：输入框获焦后点此弹软键盘（桌面端为空操作）。
                    .child(
                        div()
                            .id("keyboard-button")
                            .role(Role::Button)
                            .aria_label("弹出软键盘")
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(64.0))
                            .h(px(48.0))
                            .rounded_lg()
                            .bg(rgb(0x10b981))
                            .text_color(rgb(0xffffff))
                            .child("⌨️")
                            .on_click(cx.listener(|_, _, _, _| {
                                show_keyboard();
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(
                        div()
                            .id("notification-permission-button")
                            .role(Role::Button)
                            .aria_label("请求通知权限")
                            .flex()
                            .items_center()
                            .justify_center()
                            .px(px(12.0))
                            .h(px(40.0))
                            .rounded_lg()
                            .bg(rgb(0xf59e0b))
                            .text_color(rgb(0xffffff))
                            .child("通知权限")
                            .on_click(cx.listener(|_, _, _, cx| {
                                let status = cx.check_permission(PermissionType::Notification);
                                log::info!("通知权限状态: {status:?}");
                                if status != PermissionStatus::Granted {
                                    cx.request_permission(PermissionType::Notification);
                                }
                            })),
                    )
                    .child(
                        div()
                            .id("notification-send-button")
                            .role(Role::Button)
                            .aria_label("发送测试通知")
                            .flex()
                            .items_center()
                            .justify_center()
                            .px(px(12.0))
                            .h(px(40.0))
                            .rounded_lg()
                            .bg(rgb(0x8b5cf6))
                            .text_color(rgb(0xffffff))
                            .child("发通知")
                            .on_click(cx.listener(|_, _, _, cx| {
                                if let Err(error) =
                                    cx.show_notification("Rgpui", "来自 hello_mobile 的测试通知")
                                {
                                    log::warn!("发送通知失败: {error}");
                                }
                            })),
                    ),
            )
            .child(
                div().flex().flex_row().gap_2().child(
                    div()
                        .id("list-dir-button")
                        .role(Role::Button)
                        .aria_label("列出当前目录")
                        .flex()
                        .items_center()
                        .justify_center()
                        .px(px(12.0))
                        .h(px(40.0))
                        .rounded_lg()
                        .bg(rgb(0x10b981))
                        .text_color(rgb(0xffffff))
                        .child("列目录")
                        .on_click(cx.listener(|_, _, _, cx| {
                            let rx = cx.list_directory(std::path::Path::new("."));
                            cx.spawn(|_this, cx: &mut rgpui::AsyncApp| {
                                let cx = cx.clone();
                                async move {
                                    match rx.await {
                                        Ok(Ok(entries)) => {
                                            log::info!("list_directory: {} entries", entries.len());
                                            for entry in entries.iter().take(20) {
                                                log::info!(
                                                    "  {}{}",
                                                    entry.name,
                                                    if entry.is_dir { "/" } else { "" }
                                                );
                                            }
                                            if let Some(file) = entries.iter().find(|e| !e.is_dir) {
                                                match cx.read_file(file.path.path()).await {
                                                    Ok(Ok(bytes)) => log::info!(
                                                        "read_file {}: {} bytes",
                                                        file.name,
                                                        bytes.len()
                                                    ),
                                                    Ok(Err(error)) => {
                                                        log::warn!(
                                                            "read_file {} 失败: {error}",
                                                            file.name
                                                        )
                                                    }
                                                    Err(error) => log::warn!(
                                                        "read_file {} 通道失败: {error}",
                                                        file.name
                                                    ),
                                                }
                                            }
                                            let probe =
                                                std::env::temp_dir().join("rgpui-mobile-probe.txt");
                                            match cx
                                                .write_file(
                                                    &probe,
                                                    b"rgpui mobile write_file probe".to_vec(),
                                                )
                                                .await
                                            {
                                                Ok(Ok(())) => log::info!(
                                                    "write_file 探针成功: {}",
                                                    probe.display()
                                                ),
                                                Ok(Err(error)) => {
                                                    log::warn!("write_file 探针失败: {error}")
                                                }
                                                Err(error) => {
                                                    log::warn!("write_file 探针通道失败: {error}")
                                                }
                                            }
                                        }
                                        Ok(Err(error)) => {
                                            log::warn!("list_directory 失败: {error}")
                                        }
                                        Err(error) => {
                                            log::warn!("list_directory 通道失败: {error}")
                                        }
                                    }
                                }
                            })
                            .detach();
                        })),
                ),
            )
            .child(
                div().flex().flex_row().gap_2().child(
                    div()
                        .id("save-file-button")
                        .role(Role::Button)
                        .aria_label("保存文件到本地")
                        .flex()
                        .items_center()
                        .justify_center()
                        .px(px(12.0))
                        .h(px(40.0))
                        .rounded_lg()
                        .bg(rgb(0x6366f1))
                        .text_color(rgb(0xffffff))
                        .child("存文件")
                        .on_click(cx.listener(|_, _, _, cx| {
                            // SAF 验收：Android 走 `ACTION_CREATE_DOCUMENT`，用户选位置后
                            // 由 `commit()` 把临时文件写进 `content://` URI；桌面走原生对话框。
                            let rx = cx.prompt_for_new_path(
                                &std::env::temp_dir(),
                                Some("rgpui-saf-probe.txt"),
                            );
                            cx.spawn(|_this, cx: &mut rgpui::AsyncApp| {
                                let cx = cx.clone();
                                async move {
                                    match rx.await {
                                        Ok(Ok(Some(target))) => {
                                            let body = b"rgpui mobile SAF probe\n".to_vec();
                                            let shown = target.path().display().to_string();
                                            match cx.write_file(target.path(), body).await {
                                                Ok(Ok(())) => match target.commit() {
                                                    Ok(()) => {
                                                        log::info!("SAF 保存成功: {shown}")
                                                    }
                                                    Err(error) => {
                                                        log::warn!("SAF commit 失败: {error}")
                                                    }
                                                },
                                                Ok(Err(error)) => {
                                                    log::warn!("SAF 写临时文件失败: {error}")
                                                }
                                                Err(error) => {
                                                    log::warn!("SAF 写文件通道失败: {error}")
                                                }
                                            }
                                        }
                                        Ok(Ok(None)) => log::info!("SAF 保存已取消"),
                                        Ok(Err(error)) => log::warn!("SAF 保存失败: {error}"),
                                        Err(error) => log::warn!("SAF 保存通道失败: {error}"),
                                    }
                                }
                            })
                            .detach();
                        })),
                ),
            )
            .child(
                div()
                    .id("platform-view-button")
                    .role(Role::Button)
                    .aria_label("挂载或移除原生 View")
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(12.0))
                    .h(px(40.0))
                    .rounded_lg()
                    .bg(rgb(0x0ea5e9))
                    .text_color(rgb(0xffffff))
                    .child(if self.native_view.is_some() {
                        "移除原生 View"
                    } else {
                        "挂载原生 View"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        toggle_native_view(this);
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("tap-target")
                    .role(Role::Button)
                    .aria_label("点我（计数并振动）")
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(200.0))
                    .h(px(80.0))
                    .rounded_lg()
                    .bg(rgb(0x3b82f6))
                    .text_color(rgb(0xffffff))
                    .text_lg()
                    .child("点我")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.taps += 1;
                        // M3-7 系统 API 实测：短振 30ms。
                        cx.vibrate(30);
                        log::info!(
                            "hello_mobile: tap count = {}, battery = {:?}, input = {:?}",
                            this.taps,
                            cx.battery_status(),
                            this.input.read(cx).value().to_string()
                        );
                        cx.notify();
                    })),
            )
    }
}

/// 电池状态展示行（未知时显示横线，桌面端恒为未知）。
fn battery_line(battery: &BatteryStatus) -> String {
    match battery.level_percent {
        Some(percent) => {
            let state = if battery.charging {
                "充电中"
            } else {
                "未充电"
            };
            format!("电池: {percent}%（{state}）")
        }
        None => "电池: --".to_string(),
    }
}

/// 打开主窗口（桌面与移动端共用；移动端全屏，窗口 bounds 传空）。
pub fn open_main_window(cx: &mut App) {
    cx.open_window(rgpui::WindowOptions::default(), |window, cx| {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("在此输入（拼音可组词）"));
        cx.new(|_cx| HelloMobile {
            taps: 0,
            input,
            native_view: None,
        })
    })
    .expect("打开主窗口失败");
    cx.activate(true);
}

/// 弹出软键盘（仅 Android 真机；桌面端为空操作）。
fn show_keyboard() {
    #[cfg(target_os = "android")]
    rgpui_android::show_keyboard();
}

/// 挂载 / 移除一个原生 TextView（A4 PlatformView 真机合成冒烟）。
///
/// 桌面端没有原生 View 宿主，只打日志，保持三端同一套 UI。
fn toggle_native_view(this: &mut HelloMobile) {
    #[cfg(target_os = "android")]
    {
        use rgpui_android::platform_view::{
            PlatformViewBounds, PlatformViewParams, PlatformViewRegistry,
        };
        if let Some(handle) = this.native_view.take() {
            log::info!("PlatformView 移除：{}", handle.id());
            handle.dispose();
            return;
        }
        let mut creation_params = std::collections::HashMap::new();
        creation_params.insert("text".to_string(), "原生 View 已挂载\n点我试试".to_string());
        match PlatformViewRegistry::global().create_view(
            "text_view",
            PlatformViewParams {
                bounds: PlatformViewBounds {
                    x: 20.0,
                    y: 56.0,
                    width: 170.0,
                    height: 80.0,
                },
                creation_params,
            },
        ) {
            Ok(handle) => {
                log::info!("PlatformView 挂载成功：{}", handle.id());
                this.native_view = Some(handle);
            }
            Err(error) => log::warn!("PlatformView 挂载失败：{error}"),
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = this;
        log::info!("PlatformView 仅 Android 真机可用（桌面空操作）");
    }
}

// ── Android 入口 ─────────────────────────────────────────────────────────────

/// `android-activity` 回调的原生入口：`.so` 被加载后在此线程常驻事件循环。
///
/// 全流程：日志 → panic hook → `init_platform`（存 `AndroidApp` + 建全局平台）→
/// `Application::with_platform`（共享同一平台实例）→ `run`（阻塞跑事件循环，
/// 首窗 surface 就绪后调启动回调挂视图）。详见 `docs/mobile/android-guide.md`。
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: android_activity::AndroidApp) {
    use rgpui::Application;
    use rgpui_android::bridge::{init_platform, install_panic_hook, shared_platform};

    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("hello_mobile"),
    );
    install_panic_hook();
    log::info!("hello_mobile: android_main entered");

    // 热更新接入：补丁在 devserver 回调线程装载，那里没有 `&mut App`。
    // 注册跨线程帧请求（ALooper_wake + schedule_frame），补丁装载后下一帧即可见；
    // 未开 hot-reload feature 时这些 API 是空实现，不影响正常构建。
    #[cfg(debug_assertions)]
    rgpui::hot_reload::set_redraw_hook(rgpui_android::request_frame_from_any_thread);

    // ASLR 锚点必须先就位再 connect()：dioxus-devtools 在握手时首次取
    // subsecond::aslr_reference() 并缓存，之后提升 so 作用域就来不及了。
    // 导出 main 哨兵 + RTLD_GLOBAL 提升都在 aslr_anchor 里，非 Android 是空操作。
    #[cfg(debug_assertions)]
    {
        let anchor = rgpui_android::aslr_anchor::ensure_aslr_anchor();
        if anchor == 0 {
            log::warn!("hello_mobile: ASLR 锚点为 0，热补丁会被 devserver 拒绝");
        }
    }

    let _platform = init_platform(&app);
    let shared = match shared_platform() {
        Some(shared) => shared,
        None => {
            log::error!("hello_mobile: 全局平台未就绪");
            return;
        }
    };
    log::info!("hello_mobile: entering Application::run");
    Application::with_platform(shared.into_rc()).run(|cx| {
        // 显式连接 devserver（地址来自 RGPUI_DEVSERVER_ADDR / dx 注入的环境变量，
        // 没有则静默跳过，普通打包运行不受影响）。
        rgpui::hot_reload::connect();
        open_main_window(cx);
    });
    log::info!("hello_mobile: Application::run returned");
}

// ── iOS 入口（M4 实现，M1 仅占位保证 check 通过） ─────────────────────────────

/// iOS 宿主经此符号注册应用回调（M4 接 `UIKit` 生命周期）。
#[cfg(target_os = "ios")]
#[unsafe(no_mangle)]
pub extern "C" fn rgpui_ios_register_app() {
    log::info!("hello_mobile: iOS 入口占位（M4 实现）");
}
