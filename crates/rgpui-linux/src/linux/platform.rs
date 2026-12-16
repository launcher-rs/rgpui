#[cfg(any(feature = "wayland", feature = "x11"))]
use std::{
    collections::HashMap,
    ffi::OsString,
    fs::File,
    io::Read as _,
    os::fd::{AsFd, AsRawFd},
};
use std::{
    env,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context as _, anyhow};
use calloop::{LoopSignal, channel::Sender};
use futures::channel::oneshot;
use rgpui::{ResultExt as _, util::command::new_std_command};
#[cfg(any(feature = "wayland", feature = "x11"))]
use xkbcommon::xkb::{self, Keycode, Keysym, State};

use crate::linux::{LinuxDispatcher, PriorityQueueCalloopReceiver};
use crate::linux::{LinuxNotifications, LinuxPermissions};
#[cfg(any(feature = "wayland", feature = "x11"))]
use crate::linux::{
    SniShared, TrayEvent, TrayHandle, collect_tray_menu_actions, convert_menu_items_to_tray,
    icon_pixmap_from_bytes, pixmap_from_rgba_bytes, tray_sni,
};
#[cfg(any(feature = "wayland", feature = "x11"))]
use futures::channel::mpsc;
#[cfg(any(feature = "wayland", feature = "x11"))]
use parking_lot::Mutex;
use rgpui::{
    Action, AnyWindowHandle, BackgroundExecutor, BatteryStatus, ClipboardItem, CursorStyle,
    DisplayId, FocusedWindowInfo, ForegroundExecutor, Keymap, Keystroke, Menu, MenuItem,
    NetworkStatus, OsInfo, OwnedMenu, PathPromptOptions, PermissionStatus, PermissionType,
    Platform, PlatformDisplay, PlatformKeyboardLayout, PlatformKeyboardMapper, PlatformTextSystem,
    PlatformWindow, Result, RunnableVariant, SystemPowerEvent, Task, ThermalState,
    WindowAppearance, WindowButtonLayout, WindowParams,
};
#[cfg(any(feature = "wayland", feature = "x11"))]
use rgpui::{Pixels, Point, px};
#[cfg(any(feature = "wayland", feature = "x11"))]
use rgpui::{PowerSaveBlocker, PowerSaveBlockerKind};
#[cfg(any(feature = "wayland", feature = "x11"))]
use rgpui::{SharedString, Tray, TrayIconEvent, TrayMenuItem};

#[cfg(any(feature = "wayland", feature = "x11"))]
pub(crate) const SCROLL_LINES: f32 = 3.0;

// Values match the defaults on GTK.
// Taken from https://github.com/GNOME/gtk/blob/main/gtk/gtksettings.c#L320
#[cfg(any(feature = "wayland", feature = "x11"))]
pub(crate) const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(400);
#[cfg(any(feature = "wayland", feature = "x11"))]
pub(crate) const DOUBLE_CLICK_DISTANCE: Pixels = px(5.0);
pub(crate) const KEYRING_LABEL: &str = "rgpui-github-account";

#[cfg(any(feature = "wayland", feature = "x11"))]
const FILE_PICKER_PORTAL_MISSING: &str =
    "Couldn't open file picker due to missing xdg-desktop-portal implementation.";

pub(crate) trait LinuxClient {
    fn compositor_name(&self) -> &'static str;
    fn with_common<R>(&self, f: impl FnOnce(&mut LinuxCommon) -> R) -> R;
    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout>;
    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>>;
    #[allow(unused)]
    fn display(&self, id: DisplayId) -> Option<Rc<dyn PlatformDisplay>>;
    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>>;

    /// 能力声明必须与 `screen_capture_sources` 的实际能力一致。默认不宣称支持：
    /// 真正实现了捕获的后端（目前是 X11）显式覆盖为 `true`，Wayland 与无头后端
    /// 保持 `false`——否则 UI 会按 `true` 进入取色/截图流程，随后拿到一个 Err。
    #[cfg(feature = "screen-capture")]
    fn is_screen_capture_supported(&self) -> bool {
        false
    }

    #[cfg(feature = "screen-capture")]
    fn screen_capture_sources(
        &self,
    ) -> oneshot::Receiver<Result<Vec<Rc<dyn rgpui::ScreenCaptureSource>>>> {
        let (sources_tx, sources_rx) = oneshot::channel();
        sources_tx
            .send(Err(anyhow::anyhow!(
                "rgpui_linux was compiled without the screen-capture feature"
            )))
            .ok();
        sources_rx
    }

    fn is_wayland(&self) -> bool {
        false
    }

    fn keyboard_shortcuts_inhibit_available(&self) -> bool {
        false
    }

    fn set_keyboard_shortcuts_inhibited(&self, _inhibited: bool) -> bool {
        false
    }

    fn set_next_activation_token(&self, _token: String) {}

    fn open_window(
        &self,
        handle: AnyWindowHandle,
        options: WindowParams,
    ) -> anyhow::Result<Box<dyn PlatformWindow>>;
    fn set_cursor_style(&self, style: CursorStyle);
    fn hide_cursor_until_mouse_moves(&self) {}
    fn is_cursor_visible(&self) -> bool {
        true
    }
    fn open_uri(&self, uri: &str);
    fn reveal_path(&self, path: PathBuf);
    fn write_to_primary(&self, item: ClipboardItem);
    fn write_to_clipboard(&self, item: ClipboardItem);
    fn read_from_primary(&self) -> Option<ClipboardItem>;
    fn read_from_clipboard(&self) -> Option<ClipboardItem>;
    fn active_window(&self) -> Option<AnyWindowHandle>;
    fn window_stack(&self) -> Option<Vec<AnyWindowHandle>>;
    fn run(&self);

    /// 在系统范围注册热键，只有 X11 后端能真正做到（根窗口 GrabKey）
    fn register_global_hotkey(&self, _id: u32, _keystroke: &Keystroke) -> Result<()> {
        anyhow::bail!("当前 Linux 后端不支持注册全局热键")
    }

    /// 注销系统范围的热键
    fn unregister_global_hotkey(&self, _id: u32) {}

    /// 激活应用：把最近使用的窗口提到前台。
    ///
    /// X11 走 EWMH `_NET_ACTIVE_WINDOW`；Wayland 请求 xdg-activation 令牌，
    /// 合成器可以拒绝（Wayland 不允许应用强行抢焦点）。
    fn activate_app(&self) {}

    /// 隐藏应用的全部窗口。
    ///
    /// X11 取消映射（之后 `activate_app` 能把窗口重新 map 回来）；Wayland 只能最小化。
    fn hide_app(&self) {}

    /// 派发全局热键触发事件
    ///
    /// 回调里常会调用 `update_window`、`quit` 等再次借用客户端状态的 API，所以必须
    /// 先把回调取出并释放借用，执行完再放回。`with_common` 由调用方提供，
    /// 只允许短暂借用状态。
    #[cfg(feature = "x11")]
    fn dispatch_global_hotkey(&self, id: u32) {
        let mut callback = None;
        self.with_common(|common| {
            callback = common.callbacks.global_hotkey.take();
        });

        if let Some(callback) = callback.as_mut() {
            callback(id);
        }

        self.with_common(|common| {
            common.callbacks.global_hotkey = callback;
        });
    }

    #[cfg(any(feature = "wayland", feature = "x11"))]
    fn window_identifier(
        &self,
    ) -> impl Future<Output = Option<ashpd::WindowIdentifier>> + Send + 'static {
        std::future::ready::<Option<ashpd::WindowIdentifier>>(None)
    }
}

#[derive(Default)]
pub(crate) struct PlatformHandlers {
    pub(crate) open_urls: Option<Box<dyn FnMut(Vec<String>)>>,
    pub(crate) quit: Option<Box<dyn FnMut()>>,
    pub(crate) reopen: Option<Box<dyn FnMut()>>,
    pub(crate) app_menu_action: Option<Box<dyn FnMut(&dyn Action)>>,
    pub(crate) keyboard_layout_change: Option<Box<dyn FnMut()>>,
    pub(crate) system_wake: Option<Box<dyn FnMut()>>,
    /// 系统电源事件回调（即将睡眠 / 已唤醒），仅 login1 会话可派发
    #[cfg(any(feature = "wayland", feature = "x11"))]
    pub(crate) system_power_event: Option<Box<dyn FnMut(SystemPowerEvent)>>,
    /// 全局热键触发回调（仅 X11 后端会派发）
    #[cfg(feature = "x11")]
    pub(crate) global_hotkey: Option<Box<dyn FnMut(u32)>>,
    #[cfg(any(feature = "wayland", feature = "x11"))]
    pub(crate) tray_icon_event: Option<Box<dyn FnMut(TrayIconEvent)>>,
    #[cfg(any(feature = "wayland", feature = "x11"))]
    pub(crate) tray_menu_action: Option<Box<dyn FnMut(SharedString)>>,
}

pub(crate) struct LinuxCommon {
    /// 当前托盘回调携带的激活令牌；Wayland 窗口取走后立即失效。
    #[cfg(any(feature = "wayland", feature = "x11"))]
    pub(crate) tray_activation_token: Option<String>,
    /// 下一次窗口激活要消费的外部 activation token（一次性）。
    #[cfg(any(feature = "wayland", feature = "x11"))]
    pub(crate) pending_activation_token: Option<String>,
    pub(crate) background_executor: BackgroundExecutor,
    pub(crate) foreground_executor: ForegroundExecutor,
    pub(crate) text_system: Arc<dyn PlatformTextSystem>,
    pub(crate) appearance: WindowAppearance,
    /// 系统「减少动态效果」设置，由 XDG 桌面门户事件更新；默认 `false`（动画开启）
    pub(crate) reduce_motion: bool,
    pub(crate) auto_hide_scrollbars: bool,
    pub(crate) button_layout: WindowButtonLayout,
    pub(crate) callbacks: PlatformHandlers,
    pub(crate) signal: LoopSignal,
    pub(crate) menus: Vec<OwnedMenu>,
    /// 电源事件（即将睡眠 / 已唤醒）回主线程的发送端
    power_sender: Sender<SystemPowerEvent>,
    power_listener_started: bool,
    /// 托盘状态句柄，首次调用托盘 API 时惰性创建
    #[cfg(any(feature = "wayland", feature = "x11"))]
    tray: Option<TrayHandle>,
    /// 托盘事件回主线程的发送端
    #[cfg(any(feature = "wayland", feature = "x11"))]
    tray_events: Sender<TrayEvent>,
    /// 旧 `set_tray` API 随菜单项带过来的动作，按菜单项标识索引；
    /// 点击时经 `app_menu_action` 派发（与 Windows 的托盘菜单口径一致）
    #[cfg(any(feature = "wayland", feature = "x11"))]
    pub(crate) tray_menu_actions: HashMap<SharedString, Box<dyn Action>>,
    /// 托盘事件接收端，交由平台客户端注册进事件循环
    #[cfg(any(feature = "wayland", feature = "x11"))]
    tray_event_source: Option<calloop::channel::Channel<TrayEvent>>,
    /// 热更新补丁装载后的强制重绘接收端，由 X11 / Wayland 客户端注册进事件循环。
    ///
    /// devserver 回调线程拿不到 `&mut App`，只能投递一个轻量事件给主线程；
    /// 主循环收到后对所有窗口调用平台窗口的 `request_frame(force_render: true)`。
    /// 发送端由 `set_redraw_hook` 的闭包持有，不需要放进本结构。
    force_redraw_source: Option<calloop::channel::Channel<()>>,
    /// 建窗前的选卡策略（TODO S5）。窗口创建时把它传给 wgpu 适配器选择。
    pub(crate) gpu_selection: rgpui::GpuSelection,
}

impl LinuxCommon {
    pub fn new(
        signal: LoopSignal,
    ) -> (
        Self,
        PriorityQueueCalloopReceiver<RunnableVariant>,
        calloop::channel::Channel<SystemPowerEvent>,
    ) {
        Self::new_with_gpu_selection(signal, rgpui::GpuSelection::Default)
    }

    pub fn new_with_gpu_selection(
        signal: LoopSignal,
        gpu_selection: rgpui::GpuSelection,
    ) -> (
        Self,
        PriorityQueueCalloopReceiver<RunnableVariant>,
        calloop::channel::Channel<SystemPowerEvent>,
    ) {
        let (main_sender, main_receiver) = PriorityQueueCalloopReceiver::new();
        let (power_sender, power_receiver) = calloop::channel::channel();
        let (force_redraw_sender, force_redraw_source) = calloop::channel::channel::<()>();

        // 热更新补丁在 devserver 的回调线程上装载，那里拿不到 `&mut App`。
        // 只投递一个 `()`：主线程事件循环收到后强制所有窗口重绘一帧。
        // debug 限定，同 Windows / Android：release 下 connect() 本来就是空实现。
        #[cfg(debug_assertions)]
        {
            let sender = std::sync::Mutex::new(force_redraw_sender);
            rgpui::hot_reload::set_redraw_hook(move || {
                if let Ok(sender) = sender.lock() {
                    // 接收端已随平台销毁时投递会失败；此时应用也在退出，忽略即可。
                    if sender.send(()).is_ok() {
                        log::info!("热补丁重绘钩子：已投递强制重绘事件");
                    }
                }
            });
        }
        #[cfg(not(debug_assertions))]
        drop(force_redraw_sender);

        #[cfg(any(feature = "wayland", feature = "x11"))]
        let (tray_events, tray_event_source) = calloop::channel::channel();

        #[cfg(any(feature = "wayland", feature = "x11"))]
        let text_system = Arc::new(crate::linux::CosmicTextSystem::new("IBM Plex Sans"));
        #[cfg(not(any(feature = "wayland", feature = "x11")))]
        let text_system = Arc::new(rgpui::NoopTextSystem::new());

        let callbacks = PlatformHandlers::default();

        let dispatcher = Arc::new(LinuxDispatcher::new(main_sender));

        let background_executor = BackgroundExecutor::new(dispatcher.clone());

        let common = LinuxCommon {
            #[cfg(any(feature = "wayland", feature = "x11"))]
            tray_activation_token: None,
            #[cfg(any(feature = "wayland", feature = "x11"))]
            pending_activation_token: None,
            background_executor,
            foreground_executor: ForegroundExecutor::new(dispatcher),
            text_system,
            appearance: WindowAppearance::Light,
            reduce_motion: false,
            auto_hide_scrollbars: false,
            button_layout: WindowButtonLayout::linux_default(),
            callbacks,
            signal,
            menus: Vec::new(),
            power_sender,
            power_listener_started: false,
            #[cfg(any(feature = "wayland", feature = "x11"))]
            tray: None,
            #[cfg(any(feature = "wayland", feature = "x11"))]
            tray_menu_actions: HashMap::default(),
            #[cfg(any(feature = "wayland", feature = "x11"))]
            tray_events,
            #[cfg(any(feature = "wayland", feature = "x11"))]
            tray_event_source: Some(tray_event_source),
            force_redraw_source: Some(force_redraw_source),
            gpu_selection,
        };

        (common, main_receiver, power_receiver)
    }

    /// 启动 login1 电源事件监听；只启一次，睡眠与唤醒两类事件都走这一条通道。
    /// 失败时带退避重试（无 login1 / 权限不足等场景），不再永久静默。
    pub(crate) fn start_power_listener(&mut self) {
        if !self.power_listener_started {
            #[cfg(any(feature = "wayland", feature = "x11"))]
            smol::spawn({
                let power_sender = self.power_sender.clone();
                async move {
                    let mut delay = std::time::Duration::from_secs(2);
                    const MAX_DELAY: std::time::Duration = std::time::Duration::from_secs(60);
                    loop {
                        match crate::linux::power::listen_for_system_power(power_sender.clone())
                            .await
                        {
                            Ok(()) => return,
                            Err(error) => {
                                log::warn!("监听系统电源事件失败，{delay:?} 后重试: {error:#}");
                                smol::Timer::after(delay).await;
                                delay = delay.saturating_mul(2).min(MAX_DELAY);
                            }
                        }
                    }
                }
            })
            .detach();

            self.power_listener_started = true;
        }
    }

    /// 把电源事件派发给应用：`WakeUp` 同时触发 `on_system_wake` 的回调
    pub(crate) fn handle_system_power_event(&mut self, event: SystemPowerEvent) {
        #[cfg(any(feature = "wayland", feature = "x11"))]
        if let Some(mut callback) = self.callbacks.system_power_event.take() {
            callback(event);
            self.callbacks.system_power_event = Some(callback);
        }

        if event == SystemPowerEvent::WakeUp
            && let Some(mut callback) = self.callbacks.system_wake.take()
        {
            callback();
            self.callbacks.system_wake = Some(callback);
        }
    }

    /// 取走托盘事件接收端，供平台客户端注册进各自的事件循环
    #[cfg(any(feature = "wayland", feature = "x11"))]
    pub(crate) fn take_tray_event_source(
        &mut self,
    ) -> Option<calloop::channel::Channel<TrayEvent>> {
        self.tray_event_source.take()
    }

    /// 取走热更新重绘事件接收端（只有真实窗口后端会注册）。
    pub(crate) fn take_force_redraw_source(&mut self) -> Option<calloop::channel::Channel<()>> {
        self.force_redraw_source.take()
    }

    /// 惰性创建托盘共享状态，并在后台执行器上启动 DBus 服务
    #[cfg(any(feature = "wayland", feature = "x11"))]
    fn tray(&mut self) -> TrayHandle {
        if let Some(handle) = &self.tray {
            return handle.clone();
        }

        let (commands_tx, commands_rx) = mpsc::unbounded();
        let shared = Arc::new(Mutex::new(SniShared::new()));
        let handle = TrayHandle {
            shared: shared.clone(),
            commands: commands_tx,
        };

        // 注册前给主线程一个初始设置窗口。主机在 RegisterStatusNotifierItem 之后
        // 会立即拉取菜单；若此刻 set_tray_menu 尚未执行，GNOME 的 ubuntu-appindicators
        // 会缓存空菜单，而空菜单无法被打开（active 永不为 true），它收到 LayoutUpdated
        // 只置「待更新」标志、等菜单打开才重拉——菜单却因空着打不开，于是永久为空，
        // 左右键都只剩 Activate。稍候片刻让初始设置完成再启动服务注册，确保主机首次
        // 拉取即拿到完整菜单。
        let executor = self.background_executor.clone();
        let events = self.tray_events.clone();
        self.background_executor
            .spawn(async move {
                executor.timer(std::time::Duration::from_millis(300)).await;
                if let Err(err) = tray_sni::serve(shared, commands_rx, events).await {
                    log::error!("托盘 DBus 服务退出: {err:?}");
                }
            })
            .detach();

        self.tray = Some(handle.clone());
        handle
    }
}

/// 从命令行参数里挑出桌面环境通过 URL scheme 传入的 URL。
///
/// 注册的桌面入口用 `Exec=... %u`，桌面环境会把完整 URL（如 `myapp://open?x=1`）
/// 作为**单个**参数传给新启动的进程。这里只接受「scheme:」形式的参数，避免把
/// `--flag`、普通文件路径或 Windows 盘符误判成 URL。scheme 至少需要两个字符。
fn urls_from_args<I, S>(args: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    args.into_iter()
        .filter_map(|arg| {
            let url = arg.as_ref();
            let colon = url.find(':')?;
            let scheme = &url[..colon];
            let valid_scheme = scheme.len() >= 2
                && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
            // 绝对路径与点开头的相对路径不是 URL
            (valid_scheme && !url.starts_with(['/', '.'])).then(|| url.to_string())
        })
        .collect()
}

/// 本次启动由桌面环境传入的 URL（跳过 argv[0]）。
fn startup_urls() -> Vec<String> {
    urls_from_args(env::args().skip(1))
}

pub(crate) struct LinuxPlatform<P> {
    pub(crate) inner: P,
    pub(crate) notifications: LinuxNotifications,
    pub(crate) permissions: LinuxPermissions,
}

impl<P: LinuxClient + 'static> Platform for LinuxPlatform<P> {
    fn background_executor(&self) -> BackgroundExecutor {
        self.inner
            .with_common(|common| common.background_executor.clone())
    }

    fn foreground_executor(&self) -> ForegroundExecutor {
        self.inner
            .with_common(|common| common.foreground_executor.clone())
    }

    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        self.inner.with_common(|common| common.text_system.clone())
    }

    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        self.inner.keyboard_layout()
    }

    fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper> {
        Rc::new(rgpui::DummyKeyboardMapper)
    }

    fn on_keyboard_layout_change(&self, callback: Box<dyn FnMut()>) {
        self.inner
            .with_common(|common| common.callbacks.keyboard_layout_change = Some(callback));
    }

    /// 设置系统托盘图标与菜单（旧的 Tray API，图标已在上层渲染为原始 RGBA）
    #[cfg(any(feature = "wayland", feature = "x11"))]
    fn set_tray(&self, tray: Tray, menus: Option<Vec<MenuItem>>, _keymap: &Keymap) {
        self.inner.with_common(|common| {
            let handle = common.tray();
            if let Some(icon_data) = &tray.icon_data
                && let Some(pixmap) =
                    pixmap_from_rgba_bytes(&icon_data.data, icon_data.width, icon_data.height)
            {
                handle.set_icon_pixmap(pixmap);
            }
            if let Some(tooltip) = &tray.tooltip {
                handle.set_tooltip(tooltip);
            }
            // 旧 API 的 Tray::visible 此前三个平台都不读；Linux 用 SNI Status
            // （Active/Passive）如实落地，隐藏时主机不再显示图标
            handle.set_visible(tray.visible);
            let items = menus
                .as_ref()
                .map(|menus| convert_menu_items_to_tray(menus))
                .unwrap_or_default();
            // 旧 API 的菜单项自带 Action，记下「标识 → 动作」供点击时经 app_menu_action 派发；
            // 换成新 API（set_tray_menu）时这份表必须清空，否则会派发已不存在的项
            common.tray_menu_actions = menus
                .as_ref()
                .map(|menus| collect_tray_menu_actions(menus))
                .unwrap_or_default();
            handle.set_menu(&items);
        });
    }

    /// 设置托盘图标，接受 PNG/ICO 等字节；`None` 表示清空图标
    #[cfg(any(feature = "wayland", feature = "x11"))]
    fn set_tray_icon(&self, icon: Option<&[u8]>) {
        self.inner.with_common(|common| {
            let pixmap = icon.and_then(icon_pixmap_from_bytes).unwrap_or_default();
            common.tray().set_icon_pixmap(pixmap);
        });
    }

    /// 设置托盘右键菜单
    #[cfg(any(feature = "wayland", feature = "x11"))]
    fn set_tray_menu(&self, menu: Vec<TrayMenuItem>) {
        self.inner.with_common(|common| {
            common.tray_menu_actions.clear();
            common.tray().set_menu(&menu);
        });
    }

    /// 设置托盘工具提示
    #[cfg(any(feature = "wayland", feature = "x11"))]
    fn set_tray_tooltip(&self, tooltip: &str) {
        self.inner
            .with_common(|common| common.tray().set_tooltip(tooltip));
    }

    /// 设置面板模式：启用时左键直接触发图标事件而不是弹出菜单
    ///
    /// SNI 用 `ItemIsMenu` 表达相反语义；Ubuntu 的主机会忽略该属性，
    /// 始终在左键时弹出菜单。
    #[cfg(any(feature = "wayland", feature = "x11"))]
    fn set_tray_panel_mode(&self, enabled: bool) {
        self.inner
            .with_common(|common| common.tray().set_item_is_menu(!enabled));
    }

    /// 注册托盘图标事件回调
    #[cfg(any(feature = "wayland", feature = "x11"))]
    fn on_tray_icon_event(&self, callback: Box<dyn FnMut(TrayIconEvent)>) {
        self.inner
            .with_common(|common| common.callbacks.tray_icon_event = Some(callback));
    }

    /// 注册托盘菜单项点击回调
    #[cfg(any(feature = "wayland", feature = "x11"))]
    fn on_tray_menu_action(&self, callback: Box<dyn FnMut(SharedString)>) {
        self.inner
            .with_common(|common| common.callbacks.tray_menu_action = Some(callback));
    }

    fn on_thermal_state_change(&self, _callback: Box<dyn FnMut()>) {}

    fn thermal_state(&self) -> ThermalState {
        ThermalState::Nominal
    }

    fn run(&self, on_finish_launching: Box<dyn FnOnce()>) {
        on_finish_launching();

        LinuxClient::run(&self.inner);

        let quit = self
            .inner
            .with_common(|common| common.callbacks.quit.take());
        if let Some(mut fun) = quit {
            fun();
        }
    }

    fn quit(&self) {
        self.inner.with_common(|common| common.signal.stop());
    }

    fn compositor_name(&self) -> &'static str {
        self.inner.compositor_name()
    }

    fn restart(&self, binary_path: Option<PathBuf>) {
        use std::os::unix::process::CommandExt as _;

        // get the process id of the current process
        let app_pid = std::process::id().to_string();
        // get the path to the executable
        let app_path = if let Some(path) = binary_path {
            path
        } else {
            match self.app_path() {
                Ok(path) => path,
                Err(err) => {
                    log::error!("Failed to get app path: {:?}", err);
                    return;
                }
            }
        };

        log::info!("Restarting process, using app path: {:?}", app_path);

        // Script to wait for the current process to exit and then restart the app.
        // Pass dynamic values as positional parameters to avoid shell interpolation issues.
        let script = r#"
            while kill -0 "$0" 2>/dev/null; do
                sleep 0.1
            done

            "$1"
            "#;

        #[allow(
            clippy::disallowed_methods,
            reason = "We are restarting ourselves, using std command thus is fine"
        )]
        let restart_process = new_std_command("/usr/bin/env")
            .arg("bash")
            .arg("-c")
            .arg(script)
            .arg(&app_pid)
            .arg(&app_path)
            .process_group(0)
            .spawn();

        match restart_process {
            Ok(_) => self.quit(),
            Err(e) => log::error!("failed to spawn restart script: {:?}", e),
        }
    }

    fn activate(&self, _ignoring_other_apps: bool) {
        // Linux 没有「忽略其他应用」这个概念，参数忽略；
        // X11 发 _NET_ACTIVE_WINDOW，Wayland 请求激活令牌（可被合成器拒绝）
        self.inner.activate_app()
    }

    fn hide(&self) {
        // 隐藏本应用的全部窗口：X11 取消映射，Wayland 最小化
        self.inner.hide_app()
    }

    fn hide_other_apps(&self) {
        // X11 / Wayland 都没有「隐藏其他应用」的协议能力（macOS 的
        // NSApplication.hideOtherApplications 是独有 API），保留为空操作
    }

    fn unhide_other_apps(&self) {
        // 同上：没有隐藏过其他应用，也就无从恢复
    }

    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        self.inner.primary_display()
    }

    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        self.inner.displays()
    }

    fn available_gpus(&self) -> Vec<rgpui::GpuDeviceInfo> {
        rgpui_wgpu::enumerate_gpus()
    }

    #[cfg(feature = "screen-capture")]
    fn is_screen_capture_supported(&self) -> bool {
        self.inner.is_screen_capture_supported()
    }

    #[cfg(feature = "screen-capture")]
    fn screen_capture_sources(
        &self,
    ) -> oneshot::Receiver<Result<Vec<Rc<dyn rgpui::ScreenCaptureSource>>>> {
        self.inner.screen_capture_sources()
    }

    fn active_window(&self) -> Option<AnyWindowHandle> {
        self.inner.active_window()
    }

    fn window_stack(&self) -> Option<Vec<AnyWindowHandle>> {
        self.inner.window_stack()
    }

    fn open_window(
        &self,
        handle: AnyWindowHandle,
        options: WindowParams,
    ) -> anyhow::Result<Box<dyn PlatformWindow>> {
        self.inner.open_window(handle, options)
    }

    fn open_url(&self, url: &str) {
        self.inner.open_uri(url);
    }

    /// 触发振动（桌面端无操作）。
    fn vibrate(&self, _duration_ms: u64) {}

    /// 读取电池状态（桌面端恒为未知）。
    fn battery_status(&self) -> BatteryStatus {
        BatteryStatus::unknown()
    }

    fn on_open_urls(&self, callback: Box<dyn FnMut(Vec<String>)>) {
        let urls = startup_urls();
        self.inner
            .with_common(|common| common.callbacks.open_urls = Some(callback));
        if !urls.is_empty() {
            // 回调可能在里面访问平台状态（开窗、读文件等），必须先把回调从
            // with_common 的借用里取出来再调用，避免 RefCell 重入 panic。
            let mut callback = self
                .inner
                .with_common(|common| common.callbacks.open_urls.take())
                .unwrap_or_else(|| Box::new(|_| {}));
            callback(urls);
            self.inner
                .with_common(|common| common.callbacks.open_urls = Some(callback));
        }
    }

    fn prompt_for_paths(
        &self,
        options: PathPromptOptions,
    ) -> oneshot::Receiver<Result<Option<Vec<rgpui::PickedPath>>>> {
        let (done_tx, done_rx) = oneshot::channel();

        #[cfg(not(any(feature = "wayland", feature = "x11")))]
        let _ = (done_tx.send(Ok(None)), options);

        #[cfg(any(feature = "wayland", feature = "x11"))]
        let identifier = self.inner.window_identifier();

        #[cfg(any(feature = "wayland", feature = "x11"))]
        self.foreground_executor()
            .spawn(async move {
                let title = if options.directories {
                    "Open Folder"
                } else {
                    "Open File"
                };

                let request = match ashpd::desktop::file_chooser::OpenFileRequest::default()
                    .identifier(identifier.await)
                    .modal(true)
                    .title(title)
                    .accept_label(options.prompt.as_ref().map(rgpui::SharedString::as_str))
                    .multiple(options.multiple)
                    .directory(options.directories)
                    .send()
                    .await
                {
                    Ok(request) => request,
                    Err(err) => {
                        let result = match err {
                            ashpd::Error::PortalNotFound(_) => anyhow!(FILE_PICKER_PORTAL_MISSING),
                            err => err.into(),
                        };
                        let _ = done_tx.send(Err(result));
                        return;
                    }
                };

                let result = match request.response() {
                    Ok(response) => Ok(Some(
                        response
                            .uris()
                            .iter()
                            .filter_map(|uri: &ashpd::Uri| url::Url::parse(uri.as_str()).ok())
                            .filter_map(|uri: url::Url| uri.to_file_path().ok())
                            .collect::<Vec<_>>(),
                    )),
                    Err(ashpd::Error::Response(_)) => Ok(None),
                    Err(e) => Err(e.into()),
                };
                let _ = done_tx.send(result.map(|opt| {
                    opt.map(|ps| ps.into_iter().map(rgpui::PickedPath::local).collect())
                }));
            })
            .detach();
        done_rx
    }

    fn prompt_for_new_path(
        &self,
        directory: &Path,
        suggested_name: Option<&str>,
    ) -> oneshot::Receiver<Result<Option<rgpui::SavePath>>> {
        let (done_tx, done_rx) = oneshot::channel();

        #[cfg(not(any(feature = "wayland", feature = "x11")))]
        let _ = (done_tx.send(Ok(None)), directory, suggested_name);

        #[cfg(any(feature = "wayland", feature = "x11"))]
        let identifier = self.inner.window_identifier();

        #[cfg(any(feature = "wayland", feature = "x11"))]
        self.foreground_executor()
            .spawn({
                let directory = directory.to_owned();
                let suggested_name = suggested_name.map(|s| s.to_owned());

                async move {
                    let mut request_builder =
                        ashpd::desktop::file_chooser::SaveFileRequest::default()
                            .identifier(identifier.await)
                            .modal(true)
                            .title("Save File")
                            .current_folder(directory)
                            .expect("pathbuf should not be nul terminated");

                    if let Some(suggested_name) = suggested_name {
                        request_builder = request_builder.current_name(suggested_name.as_str());
                    }

                    let request = match request_builder.send().await {
                        Ok(request) => request,
                        Err(err) => {
                            let result = match err {
                                ashpd::Error::PortalNotFound(_) => {
                                    anyhow!(FILE_PICKER_PORTAL_MISSING)
                                }
                                err => err.into(),
                            };
                            let _ = done_tx.send(Err(result));
                            return;
                        }
                    };

                    let result = match request.response() {
                        Ok(response) => Ok(response
                            .uris()
                            .first()
                            .and_then(|uri: &ashpd::Uri| url::Url::parse(uri.as_str()).ok())
                            .and_then(|uri: url::Url| uri.to_file_path().ok())),
                        Err(ashpd::Error::Response(_)) => Ok(None),
                        Err(e) => Err(e.into()),
                    };
                    let _ = done_tx.send(result.map(|opt| opt.map(rgpui::SavePath::local)));
                }
            })
            .detach();

        done_rx
    }

    fn can_select_mixed_files_and_dirs(&self) -> bool {
        // org.freedesktop.portal.FileChooser only supports pick files and pick directories.
        false
    }

    fn reveal_path(&self, path: &Path) {
        self.inner.reveal_path(path.to_owned());
    }

    fn open_with_system(&self, path: &Path) {
        let path = path.to_owned();
        self.background_executor()
            .spawn(async move {
                #[allow(
                    clippy::disallowed_methods,
                    reason = "running on a background thread, so blocking is fine"
                )]
                new_std_command("xdg-open")
                    .arg(path)
                    .status()
                    .context("invoking xdg-open")
                    .log_err();
            })
            .detach();
    }

    fn list_directory(
        &self,
        path: &Path,
    ) -> oneshot::Receiver<anyhow::Result<Vec<rgpui::DirectoryEntry>>> {
        let (tx, rx) = oneshot::channel();
        let path = path.to_path_buf();
        self.background_executor()
            .spawn(async move {
                tx.send(rgpui::local_list_directory(&path)).ok();
            })
            .detach();
        rx
    }

    fn read_file(&self, path: &Path) -> oneshot::Receiver<anyhow::Result<Vec<u8>>> {
        let (tx, rx) = oneshot::channel();
        let path = path.to_path_buf();
        self.background_executor()
            .spawn(async move {
                tx.send(rgpui::local_read_file(&path)).ok();
            })
            .detach();
        rx
    }

    fn write_file(&self, path: &Path, contents: Vec<u8>) -> oneshot::Receiver<anyhow::Result<()>> {
        let (tx, rx) = oneshot::channel();
        let path = path.to_path_buf();
        self.background_executor()
            .spawn(async move {
                tx.send(rgpui::local_write_file(&path, &contents)).ok();
            })
            .detach();
        rx
    }

    fn on_quit(&self, callback: Box<dyn FnMut()>) {
        self.inner.with_common(|common| {
            common.callbacks.quit = Some(callback);
        });
    }

    fn on_reopen(&self, callback: Box<dyn FnMut()>) {
        self.inner.with_common(|common| {
            common.callbacks.reopen = Some(callback);
        });
    }

    fn on_system_wake(&self, callback: Box<dyn FnMut()>) {
        self.inner.with_common(|common| {
            common.callbacks.system_wake = Some(callback);
            common.start_power_listener();
        });
    }

    /// 注册系统电源事件回调：Linux 上的事件源是 login1 的 `PrepareForSleep` 信号，
    /// 信号参数为真是「即将睡眠」（还可以收尾），为假是「已唤醒」
    #[cfg(any(feature = "wayland", feature = "x11"))]
    fn on_system_power_event(&self, callback: Box<dyn FnMut(SystemPowerEvent)>) {
        self.inner.with_common(|common| {
            common.callbacks.system_power_event = Some(callback);
            common.start_power_listener();
        });
    }

    /// 阻止系统休眠/息屏：向 login1 `Inhibit` 申请抑制，把返回的 fifo fd
    /// 封成句柄交给调用方 —— fd 开着抑制就在，句柄 Drop 即恢复
    #[cfg(any(feature = "wayland", feature = "x11"))]
    fn start_power_save_blocker(
        &self,
        kind: PowerSaveBlockerKind,
    ) -> Option<Box<dyn PowerSaveBlocker>> {
        match crate::linux::power::inhibit(kind) {
            Ok(blocker) => Some(blocker),
            Err(error) => {
                // 抑制被拒（polkit、无 login1 等）只有调用方拿到 `None` 这一个信号，
                // 原因记在这里，否则排查时什么也看不见
                log::warn!("申请电源抑制失败，未阻止系统省电: {error:#}");
                None
            }
        }
    }

    /// 注册菜单命令回调：Linux 上的触发源是用旧 `set_tray` API 随菜单项带过来的
    /// `Action` 被点击（与 Windows 的托盘菜单口径一致）
    fn on_app_menu_action(&self, callback: Box<dyn FnMut(&dyn Action)>) {
        self.inner.with_common(|common| {
            common.callbacks.app_menu_action = Some(callback);
        });
    }

    /// Linux 没有「菜单即将打开」这一原生事件源：dbusmenu 只有整份布局重建
    /// （`set_tray_menu`）这种刷新方式，没有逐项校验，所以这两个回调无处触发。
    fn on_will_open_app_menu(&self, _callback: Box<dyn FnMut()>) {}

    fn on_validate_app_menu_command(&self, _callback: Box<dyn FnMut(&dyn Action) -> bool>) {}

    fn app_path(&self) -> Result<PathBuf> {
        // get the path of the executable of the current process
        let app_path = env::current_exe()?;
        Ok(app_path)
    }

    fn set_menus(&self, menus: Vec<Menu>, _keymap: &Keymap) {
        self.inner.with_common(|common| {
            common.menus = menus.into_iter().map(|menu| menu.owned()).collect();
        })
    }

    fn get_menus(&self) -> Option<Vec<OwnedMenu>> {
        self.inner.with_common(|common| Some(common.menus.clone()))
    }

    /// Linux 桌面没有「任务栏右键跳转列表」这类协议：GNOME/mutter 与 Wayland 合成器
    /// 都不暴露 dock 上下文菜单接口，KDE 的 Docklet/TaskRunner 只在其自家 shell 里可用。
    /// 与其收下菜单再假装会显示，不如如实为空 —— 需要这类菜单请用托盘菜单（§4.1）。
    fn set_dock_menu(&self, _menu: Vec<MenuItem>, _keymap: &Keymap) {}

    fn path_for_auxiliary_executable(&self, _name: &str) -> Result<PathBuf> {
        Err(anyhow::Error::msg(
            "Platform<LinuxPlatform>::path_for_auxiliary_executable is not implemented yet",
        ))
    }

    fn set_cursor_style(&self, style: CursorStyle) {
        self.inner.set_cursor_style(style)
    }

    fn hide_cursor_until_mouse_moves(&self) {
        self.inner.hide_cursor_until_mouse_moves()
    }

    fn is_cursor_visible(&self) -> bool {
        self.inner.is_cursor_visible()
    }

    fn should_auto_hide_scrollbars(&self) -> bool {
        self.inner.with_common(|common| common.auto_hide_scrollbars)
    }

    fn write_credentials(&self, url: &str, username: &str, password: &[u8]) -> Task<Result<()>> {
        let url = url.to_string();
        let username = username.to_string();
        let password = password.to_vec();
        self.background_executor().spawn(async move {
            let keyring = oo7::Keyring::new().await?;
            keyring.unlock().await?;
            keyring
                .create_item(
                    KEYRING_LABEL,
                    &vec![("url", &url), ("username", &username)],
                    password,
                    true,
                )
                .await?;
            Ok(())
        })
    }

    fn read_credentials(&self, url: &str) -> Task<Result<Option<(String, Vec<u8>)>>> {
        let url = url.to_string();
        self.background_executor().spawn(async move {
            let keyring = oo7::Keyring::new().await?;
            keyring.unlock().await?;

            let items = keyring.search_items(&vec![("url", &url)]).await?;

            for item in items.into_iter() {
                if item.label().await.is_ok_and(|label| label == KEYRING_LABEL) {
                    let attributes = item.attributes().await?;
                    let username = attributes
                        .get("username")
                        .context("Cannot find username in stored credentials")?;
                    item.unlock().await?;
                    let secret = item.secret().await?;

                    // we lose the zeroizing capabilities at this boundary,
                    // a current limitation RGPUI's credentials api
                    return Ok(Some((username.to_string(), secret.to_vec())));
                } else {
                    continue;
                }
            }
            Ok(None)
        })
    }

    fn delete_credentials(&self, url: &str) -> Task<Result<()>> {
        let url = url.to_string();
        self.background_executor().spawn(async move {
            let keyring = oo7::Keyring::new().await?;
            keyring.unlock().await?;

            let items = keyring.search_items(&vec![("url", &url)]).await?;

            for item in items.into_iter() {
                if item.label().await.is_ok_and(|label| label == KEYRING_LABEL) {
                    item.delete().await?;
                    return Ok(());
                }
            }

            Ok(())
        })
    }

    fn window_appearance(&self) -> WindowAppearance {
        self.inner.with_common(|common| common.appearance)
    }

    fn reduce_motion_enabled(&self) -> bool {
        self.inner.with_common(|common| common.reduce_motion)
    }

    fn button_layout(&self) -> Option<WindowButtonLayout> {
        Some(self.inner.with_common(|common| common.button_layout))
    }

    /// 把应用注册为 URL scheme 处理器（写用户级桌面入口 + `xdg-mime`）
    fn register_url_scheme(&self, url: &str) -> Task<anyhow::Result<()>> {
        let scheme = url.to_string();
        self.background_executor()
            .spawn(async move { crate::linux::url_scheme::register_url_scheme(&scheme) })
    }

    fn write_to_primary(&self, item: ClipboardItem) {
        self.inner.write_to_primary(item)
    }

    fn write_to_clipboard(&self, item: ClipboardItem) {
        self.inner.write_to_clipboard(item)
    }

    fn read_from_primary(&self) -> Option<ClipboardItem> {
        self.inner.read_from_primary()
    }

    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        self.inner.read_from_clipboard()
    }

    fn add_recent_document(&self, _path: &Path) {}

    fn register_global_hotkey(&self, id: u32, keystroke: &Keystroke) -> Result<()> {
        self.inner.register_global_hotkey(id, keystroke)
    }

    fn unregister_global_hotkey(&self, id: u32) {
        self.inner.unregister_global_hotkey(id);
    }

    /// 注册全局热键回调
    ///
    /// 只有 X11 后端能派发该事件，其余后端不安装回调（注册已经返回错误）。
    #[cfg(feature = "x11")]
    fn on_global_hotkey(&self, callback: Box<dyn FnMut(u32)>) {
        self.inner
            .with_common(|common| common.callbacks.global_hotkey = Some(callback));
    }

    fn show_notification(&self, title: &str, body: &str) -> Result<()> {
        self.notifications.show_notification(title, body, None)
    }

    /// 返回操作系统名称/版本与发行版标识
    fn os_info(&self) -> OsInfo {
        crate::linux::system_info::os_info()
    }

    /// 返回系统空闲时长：X11 走 screen saver 信息，Wayland 依次探 ScreenSaver 与 Mutter IdleMonitor
    fn system_idle_time(&self) -> Option<Duration> {
        crate::linux::system_info::system_idle_time()
    }

    /// 返回网络状态：门户 `NetworkMonitor` 优先，取不到时回落到 `/sys/class/net`
    fn network_status(&self) -> NetworkStatus {
        crate::linux::system_info::network_status()
    }

    /// 查询权限状态：辅助功能实测 AT-SPI 栈，屏幕录制/输入监控按显示服务器与门户能力判定
    fn check_permission(&self, kind: PermissionType) -> PermissionStatus {
        self.permissions.query_permission(kind)
    }

    /// 请求权限：Linux 没有系统授权弹窗，改为输出当前会话下可操作的引导
    fn request_permission(&self, kind: PermissionType) {
        LinuxPermissions::request_permission(kind);
    }

    fn is_wayland(&self) -> bool {
        self.inner.is_wayland()
    }

    fn keyboard_shortcuts_inhibit_available(&self) -> bool {
        self.inner.keyboard_shortcuts_inhibit_available()
    }

    fn set_keyboard_shortcuts_inhibited(&self, inhibited: bool) -> bool {
        self.inner.set_keyboard_shortcuts_inhibited(inhibited)
    }

    fn set_next_activation_token(&self, token: String) {
        self.inner.set_next_activation_token(token);
    }

    fn set_auto_launch(&self, app_id: &str, enabled: bool) -> Result<()> {
        let launcher = crate::linux::auto_launch::LinuxAutoLaunch::new();
        let path = std::env::current_exe()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        if enabled {
            launcher.enable(app_id, &path)
        } else {
            launcher.disable(app_id)
        }
    }

    fn is_auto_launch_enabled(&self, app_id: &str) -> bool {
        crate::linux::auto_launch::LinuxAutoLaunch::new().is_enabled(app_id)
    }

    fn focused_window_info(&self) -> Option<FocusedWindowInfo> {
        crate::linux::focused_window::get_focused_window_info()
    }
}

#[cfg(any(feature = "wayland", feature = "x11"))]
pub(super) fn open_uri_internal(
    executor: BackgroundExecutor,
    uri: &str,
    activation_token: Option<String>,
) {
    if let Some(uri) = ashpd::Uri::parse(uri).log_err() {
        executor
            .spawn(async move {
                let mut xdg_open_failed = false;
                for mut command in open::commands(uri.to_string()) {
                    if let Some(token) = activation_token.as_ref() {
                        command.env("XDG_ACTIVATION_TOKEN", token);
                    }
                    let program = format!("{:?}", command.get_program());
                    match smol::process::Command::from(command).spawn() {
                        Ok(mut cmd) => match cmd.status().await {
                            Ok(status) if status.success() => return,
                            Ok(status) => {
                                log::error!("Command {} exited with status: {}", program, status);
                                xdg_open_failed = true;
                            }
                            Err(e) => {
                                log::error!("Failed to get status from {}: {}", program, e);
                                xdg_open_failed = true;
                            }
                        },
                        Err(e) => {
                            log::error!("Failed to open with {}: {}", program, e);
                            xdg_open_failed = true;
                        }
                    }
                }

                if xdg_open_failed {
                    match ashpd::desktop::open_uri::OpenFileRequest::default()
                        .activation_token(activation_token.map(ashpd::ActivationToken::from))
                        .send_uri(&uri)
                        .await
                        .and_then(|e| e.response())
                    {
                        Ok(()) => {}
                        Err(ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled)) => {}
                        Err(e) => {
                            log::error!("Failed to open with dbus: {}", e);
                        }
                    }
                }
            })
            .detach();
    }
}

#[cfg(any(feature = "x11", feature = "wayland"))]
pub(super) fn reveal_path_internal(
    executor: BackgroundExecutor,
    path: PathBuf,
    activation_token: Option<String>,
) {
    executor
        .spawn(async move {
            if let Some(dir) = File::open(path.clone()).log_err() {
                match ashpd::desktop::open_uri::OpenDirectoryRequest::default()
                    .activation_token(activation_token.map(ashpd::ActivationToken::from))
                    .send(&dir.as_fd())
                    .await
                {
                    Ok(_) => return,
                    Err(e) => log::error!("Failed to open with dbus: {}", e),
                }
                if path.is_dir() {
                    open::that_detached(path).log_err();
                } else {
                    open::that_detached(path.parent().unwrap_or(Path::new(""))).log_err();
                }
            }
        })
        .detach();
}

#[cfg(any(feature = "wayland", feature = "x11"))]
pub(super) fn is_within_click_distance(a: Point<Pixels>, b: Point<Pixels>) -> bool {
    let diff = a - b;
    diff.x.abs() <= DOUBLE_CLICK_DISTANCE && diff.y.abs() <= DOUBLE_CLICK_DISTANCE
}

#[cfg(any(feature = "wayland", feature = "x11"))]
pub(super) fn get_xkb_compose_state(cx: &xkb::Context) -> Option<xkb::compose::State> {
    let mut locales = Vec::default();
    if let Some(locale) = env::var_os("LC_CTYPE") {
        locales.push(locale);
    }
    locales.push(OsString::from("C"));
    let mut state: Option<xkb::compose::State> = None;
    for locale in locales {
        if let Ok(table) =
            xkb::compose::Table::new_from_locale(cx, &locale, xkb::compose::COMPILE_NO_FLAGS)
        {
            state = Some(xkb::compose::State::new(
                &table,
                xkb::compose::STATE_NO_FLAGS,
            ));
            break;
        }
    }
    state
}

#[cfg(any(feature = "wayland", feature = "x11"))]
pub(super) const PIPE_READ_TIMEOUT: Duration = Duration::from_secs(4);

#[cfg(any(feature = "wayland", feature = "x11"))]
pub(super) fn read_fd_with_timeout(
    mut fd: filedescriptor::FileDescriptor,
    timeout: Duration,
) -> Result<Vec<u8>> {
    fd.set_non_blocking(true)?;
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let mut poll_fds = [filedescriptor::pollfd {
            fd: fd.as_raw_fd(),
            events: filedescriptor::POLLIN,
            revents: 0,
        }];
        let ready = match filedescriptor::poll(&mut poll_fds, Some(timeout)) {
            Ok(ready) => ready,
            Err(filedescriptor::Error::Poll(err))
                if err.kind() == std::io::ErrorKind::Interrupted =>
            {
                continue;
            }
            Err(err) => return Err(err.into()),
        };
        if ready == 0 {
            anyhow::bail!("timed out waiting for data on pipe after {timeout:?}");
        }
        match fd.read(&mut chunk) {
            Ok(0) => return Ok(buffer),
            Ok(len) => buffer.extend_from_slice(&chunk[..len]),
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err.into()),
        }
    }
}

#[cfg(any(feature = "wayland", feature = "x11"))]
pub(super) const DEFAULT_CURSOR_ICON_NAME: &str = "left_ptr";

#[cfg(any(feature = "wayland", feature = "x11"))]
pub(super) fn cursor_style_to_icon_names(style: CursorStyle) -> &'static [&'static str] {
    // Based on cursor names from chromium:
    // https://github.com/chromium/chromium/blob/d3069cf9c973dc3627fa75f64085c6a86c8f41bf/ui/base/cursor/cursor_factory.cc#L113
    match style {
        CursorStyle::Arrow => &[DEFAULT_CURSOR_ICON_NAME],
        CursorStyle::IBeam => &["text", "xterm"],
        CursorStyle::Crosshair => &["crosshair", "cross"],
        CursorStyle::ClosedHand => &["closedhand", "grabbing", "hand2"],
        CursorStyle::OpenHand => &["openhand", "grab", "hand1"],
        CursorStyle::PointingHand => &["pointer", "hand", "hand2"],
        CursorStyle::ResizeLeft => &["w-resize", "left_side"],
        CursorStyle::ResizeRight => &["e-resize", "right_side"],
        CursorStyle::ResizeLeftRight => &["ew-resize", "sb_h_double_arrow"],
        CursorStyle::ResizeUp => &["n-resize", "top_side"],
        CursorStyle::ResizeDown => &["s-resize", "bottom_side"],
        CursorStyle::ResizeUpDown => &["sb_v_double_arrow", "ns-resize"],
        CursorStyle::ResizeUpLeftDownRight => &["size_fdiag", "bd_double_arrow", "nwse-resize"],
        CursorStyle::ResizeUpRightDownLeft => &["size_bdiag", "nesw-resize", "fd_double_arrow"],
        CursorStyle::ResizeColumn => &["col-resize", "sb_h_double_arrow"],
        CursorStyle::ResizeRow => &["row-resize", "sb_v_double_arrow"],
        CursorStyle::IBeamCursorForVerticalLayout => &["vertical-text"],
        CursorStyle::OperationNotAllowed => &["not-allowed", "crossed_circle"],
        CursorStyle::DragLink => &["alias"],
        CursorStyle::DragCopy => &["copy"],
        CursorStyle::ContextualMenu => &["context-menu"],
    }
}

#[cfg(any(feature = "wayland", feature = "x11"))]
pub(super) fn log_cursor_icon_warning(message: impl std::fmt::Display) {
    if let Ok(xcursor_path) = env::var("XCURSOR_PATH") {
        log::warn!(
            "{:#}\ncursor icon loading may be failing if XCURSOR_PATH environment variable is invalid. \
                    XCURSOR_PATH overrides the default icon search. Its current value is '{}'",
            message,
            xcursor_path
        );
    } else {
        log::warn!("{:#}", message);
    }
}

#[cfg(any(feature = "wayland", feature = "x11"))]
fn guess_ascii(keycode: Keycode, shift: bool) -> Option<char> {
    let c = match (keycode.raw(), shift) {
        (24, _) => 'q',
        (25, _) => 'w',
        (26, _) => 'e',
        (27, _) => 'r',
        (28, _) => 't',
        (29, _) => 'y',
        (30, _) => 'u',
        (31, _) => 'i',
        (32, _) => 'o',
        (33, _) => 'p',
        (34, false) => '[',
        (34, true) => '{',
        (35, false) => ']',
        (35, true) => '}',
        (38, _) => 'a',
        (39, _) => 's',
        (40, _) => 'd',
        (41, _) => 'f',
        (42, _) => 'g',
        (43, _) => 'h',
        (44, _) => 'j',
        (45, _) => 'k',
        (46, _) => 'l',
        (47, false) => ';',
        (47, true) => ':',
        (48, false) => '\'',
        (48, true) => '"',
        (49, false) => '`',
        (49, true) => '~',
        (51, false) => '\\',
        (51, true) => '|',
        (52, _) => 'z',
        (53, _) => 'x',
        (54, _) => 'c',
        (55, _) => 'v',
        (56, _) => 'b',
        (57, _) => 'n',
        (58, _) => 'm',
        (59, false) => ',',
        (59, true) => '>',
        (60, false) => '.',
        (60, true) => '<',
        (61, false) => '/',
        (61, true) => '?',

        _ => return None,
    };

    Some(c)
}

#[cfg(any(feature = "wayland", feature = "x11"))]
pub(super) fn keystroke_from_xkb(
    state: &State,
    mut modifiers: rgpui::Modifiers,
    keycode: Keycode,
) -> rgpui::Keystroke {
    let key_utf32 = state.key_get_utf32(keycode);
    let key_utf8 = state.key_get_utf8(keycode);
    let key_sym = state.key_get_one_sym(keycode);

    let key = match key_sym {
        Keysym::Return => "enter".to_owned(),
        Keysym::Prior => "pageup".to_owned(),
        Keysym::Next => "pagedown".to_owned(),
        Keysym::ISO_Left_Tab => "tab".to_owned(),
        Keysym::KP_Prior => "pageup".to_owned(),
        Keysym::KP_Next => "pagedown".to_owned(),
        Keysym::XF86_Back => "back".to_owned(),
        Keysym::XF86_Forward => "forward".to_owned(),
        Keysym::XF86_Cut => "cut".to_owned(),
        Keysym::XF86_Copy => "copy".to_owned(),
        Keysym::XF86_Paste => "paste".to_owned(),
        Keysym::XF86_New => "new".to_owned(),
        Keysym::XF86_Open => "open".to_owned(),
        Keysym::XF86_Save => "save".to_owned(),

        Keysym::comma => ",".to_owned(),
        Keysym::period => ".".to_owned(),
        Keysym::less => "<".to_owned(),
        Keysym::greater => ">".to_owned(),
        Keysym::slash => "/".to_owned(),
        Keysym::question => "?".to_owned(),

        Keysym::semicolon => ";".to_owned(),
        Keysym::colon => ":".to_owned(),
        Keysym::apostrophe => "'".to_owned(),
        Keysym::quotedbl => '"'.to_string(),

        Keysym::bracketleft => "[".to_owned(),
        Keysym::braceleft => "{".to_owned(),
        Keysym::bracketright => "]".to_owned(),
        Keysym::braceright => "}".to_owned(),
        Keysym::backslash => "\\".to_owned(),
        Keysym::bar => "|".to_owned(),

        Keysym::grave => "`".to_owned(),
        Keysym::asciitilde => "~".to_owned(),
        Keysym::exclam => "!".to_owned(),
        Keysym::at => "@".to_owned(),
        Keysym::numbersign => "#".to_owned(),
        Keysym::dollar => "$".to_owned(),
        Keysym::percent => "%".to_owned(),
        Keysym::asciicircum => "^".to_owned(),
        Keysym::ampersand => "&".to_owned(),
        Keysym::asterisk => "*".to_owned(),
        Keysym::parenleft => "(".to_owned(),
        Keysym::parenright => ")".to_owned(),
        Keysym::minus => "-".to_owned(),
        Keysym::underscore => "_".to_owned(),
        Keysym::equal => "=".to_owned(),
        Keysym::plus => "+".to_owned(),
        Keysym::space => "space".to_owned(),
        Keysym::BackSpace => "backspace".to_owned(),
        Keysym::Tab => "tab".to_owned(),
        Keysym::Delete => "delete".to_owned(),
        Keysym::Escape => "escape".to_owned(),

        Keysym::Left => "left".to_owned(),
        Keysym::Right => "right".to_owned(),
        Keysym::Up => "up".to_owned(),
        Keysym::Down => "down".to_owned(),
        Keysym::Home => "home".to_owned(),
        Keysym::End => "end".to_owned(),
        Keysym::Insert => "insert".to_owned(),

        _ => {
            let name = xkb::keysym_get_name(key_sym).to_lowercase();
            if key_sym.is_keypad_key() {
                name.replace("kp_", "")
            } else if let Some(key) = key_utf8.chars().next()
                && key_utf8.len() == 1
                && key.is_ascii()
            {
                if key.is_ascii_graphic() {
                    key_utf8.to_lowercase()
                // map ctrl-a to `a`
                // ctrl-0..9 may emit control codes like ctrl-[, but
                // we don't want to map them to `[`
                } else if key_utf32 <= 0x1f
                    && !name.chars().next().is_some_and(|c| c.is_ascii_digit())
                {
                    ((key_utf32 as u8 + 0x40) as char)
                        .to_ascii_lowercase()
                        .to_string()
                } else {
                    name
                }
            } else if let Some(key_en) = guess_ascii(keycode, modifiers.shift) {
                String::from(key_en)
            } else {
                name
            }
        }
    };

    if modifiers.shift {
        // we only include the shift for upper-case letters by convention,
        // so don't include for numbers and symbols, but do include for
        // tab/enter, etc.
        if key.chars().count() == 1 && key.to_lowercase() == key.to_uppercase() {
            modifiers.shift = false;
        }
    }

    // Ignore control characters (and DEL) for the purposes of key_char
    let key_char =
        (key_utf32 >= 32 && key_utf32 != 127 && !key_utf8.is_empty()).then_some(key_utf8);

    rgpui::Keystroke {
        modifiers,
        key,
        key_char,
    }
}

/**
 * Returns which symbol the dead key represents
 * <https://developer.mozilla.org/en-US/docs/Web/API/UI_Events/Keyboard_event_key_values#dead_keycodes_for_linux>
 */
#[cfg(any(feature = "wayland", feature = "x11"))]
pub fn keystroke_underlying_dead_key(keysym: Keysym) -> Option<String> {
    match keysym {
        Keysym::dead_grave => Some("`".to_owned()),
        Keysym::dead_acute => Some("麓".to_owned()),
        Keysym::dead_circumflex => Some("^".to_owned()),
        Keysym::dead_tilde => Some("~".to_owned()),
        Keysym::dead_macron => Some("炉".to_owned()),
        Keysym::dead_breve => Some("藰".to_owned()),
        Keysym::dead_abovedot => Some("藱".to_owned()),
        Keysym::dead_diaeresis => Some("篓".to_owned()),
        Keysym::dead_abovering => Some("藲".to_owned()),
        Keysym::dead_doubleacute => Some("藵".to_owned()),
        Keysym::dead_caron => Some("藝".to_owned()),
        Keysym::dead_cedilla => Some("赂".to_owned()),
        Keysym::dead_ogonek => Some("藳".to_owned()),
        Keysym::dead_iota => Some("蛥".to_owned()),
        Keysym::dead_voiced_sound => Some("゙".to_owned()),
        Keysym::dead_semivoiced_sound => Some("゚".to_owned()),
        Keysym::dead_belowdot => Some("蹋蹋".to_owned()),
        Keysym::dead_hook => Some("獭".to_owned()),
        Keysym::dead_horn => Some("虥".to_owned()),
        Keysym::dead_stroke => Some("潭潭".to_owned()),
        Keysym::dead_abovecomma => Some("虛虛".to_owned()),
        Keysym::dead_abovereversedcomma => Some("式".to_owned()),
        Keysym::dead_doublegrave => Some("虖".to_owned()),
        Keysym::dead_belowring => Some("顺".to_owned()),
        Keysym::dead_belowmacron => Some("瘫".to_owned()),
        Keysym::dead_belowcircumflex => Some("ꞈ".to_owned()),
        Keysym::dead_belowtilde => Some("贪".to_owned()),
        Keysym::dead_belowbreve => Some("坍".to_owned()),
        Keysym::dead_belowdiaeresis => Some("踏".to_owned()),
        Keysym::dead_invertedbreve => Some("摊".to_owned()),
        Keysym::dead_belowcomma => Some("苔".to_owned()),
        Keysym::dead_currency => None,
        Keysym::dead_lowline => None,
        Keysym::dead_aboveverticalline => None,
        Keysym::dead_belowverticalline => None,
        Keysym::dead_longsolidusoverlay => None,
        Keysym::dead_a => None,
        Keysym::dead_A => None,
        Keysym::dead_e => None,
        Keysym::dead_E => None,
        Keysym::dead_i => None,
        Keysym::dead_I => None,
        Keysym::dead_o => None,
        Keysym::dead_O => None,
        Keysym::dead_u => None,
        Keysym::dead_U => None,
        Keysym::dead_small_schwa => Some("蓹".to_owned()),
        Keysym::dead_capital_schwa => Some("茝".to_owned()),
        Keysym::dead_greek => None,
        _ => None,
    }
}
#[cfg(any(feature = "wayland", feature = "x11"))]
pub(super) fn modifiers_from_xkb(keymap_state: &State) -> rgpui::Modifiers {
    let shift = keymap_state.mod_name_is_active(xkb::MOD_NAME_SHIFT, xkb::STATE_MODS_EFFECTIVE);
    let alt = keymap_state.mod_name_is_active(xkb::MOD_NAME_ALT, xkb::STATE_MODS_EFFECTIVE);
    let control = keymap_state.mod_name_is_active(xkb::MOD_NAME_CTRL, xkb::STATE_MODS_EFFECTIVE);
    let platform = keymap_state.mod_name_is_active(xkb::MOD_NAME_LOGO, xkb::STATE_MODS_EFFECTIVE);
    rgpui::Modifiers {
        shift,
        alt,
        control,
        platform,
        function: false,
    }
}

#[cfg(any(feature = "wayland", feature = "x11"))]
pub(super) fn capslock_from_xkb(keymap_state: &State) -> rgpui::Capslock {
    let on = keymap_state.mod_name_is_active(xkb::MOD_NAME_CAPS, xkb::STATE_MODS_EFFECTIVE);
    rgpui::Capslock { on }
}

/// Resolve a Linux `dev_t` to PCI vendor/device IDs via sysfs, returning a
/// [`CompositorGpuHint`] that the GPU adapter selection code can use to
/// prioritize the compositor's rendering device.
#[cfg(any(feature = "wayland", feature = "x11"))]
pub(super) fn compositor_gpu_hint_from_dev_t(dev: u64) -> Option<rgpui_wgpu::CompositorGpuHint> {
    fn dev_major(dev: u64) -> u32 {
        ((dev >> 8) & 0xfff) as u32 | (((dev >> 32) & !0xfff) as u32)
    }

    fn dev_minor(dev: u64) -> u32 {
        (dev & 0xff) as u32 | (((dev >> 12) & !0xff) as u32)
    }

    fn read_sysfs_hex_id(path: &str) -> Option<u32> {
        let content = std::fs::read_to_string(path).ok()?;
        let trimmed = content.trim();
        let trimmed = trimmed
            .strip_prefix('0')
            .and_then(|s| s.strip_prefix('x'))
            .unwrap_or(trimmed);
        u32::from_str_radix(trimmed, 16).ok()
    }

    let major = dev_major(dev);
    let minor = dev_minor(dev);

    let dev_path = format!("/sys/dev/char/{major}:{minor}");
    let vendor_path = format!("{dev_path}/device/{}", "vendor");
    let device_path = format!("{dev_path}/device/{}", "device");

    let vendor_id = read_sysfs_hex_id(&vendor_path)?;
    let device_id = read_sysfs_hex_id(&device_path)?;

    log::info!(
        "Compositor GPU hint: vendor={:#06x}, device={:#06x} (from dev {major}:{minor})",
        vendor_id,
        device_id,
    );

    Some(rgpui_wgpu::CompositorGpuHint {
        vendor_id,
        device_id,
    })
}

#[cfg(all(test, any(feature = "wayland", feature = "x11")))]
mod tests {
    use super::*;
    use rgpui::{Point, px};

    /// scheme URL 抽取：只认合法 scheme，排除开关、路径与盘符样式的参数。
    #[test]
    fn startup_urls_only_accepts_scheme_urls() {
        let args = [
            "/usr/bin/myapp",
            "--help",
            "myapp://open?doc=1",
            "mailto:user@example.com",
            "/tmp/report.txt",
            "./relative.txt",
            "C:\\Users\\x",
            "1bad://x",
            "my_app://x",
        ];
        assert_eq!(
            urls_from_args(args),
            vec!["myapp://open?doc=1", "mailto:user@example.com"]
        );
    }

    #[test]
    fn test_is_within_click_distance() {
        let zero = Point::new(px(0.0), px(0.0));
        assert!(is_within_click_distance(zero, Point::new(px(5.0), px(5.0))));
        assert!(is_within_click_distance(
            zero,
            Point::new(px(-4.9), px(5.0))
        ));
        assert!(is_within_click_distance(
            Point::new(px(3.0), px(2.0)),
            Point::new(px(-2.0), px(-2.0))
        ));
        assert!(!is_within_click_distance(
            zero,
            Point::new(px(5.0), px(5.1))
        ),);
    }

    /// 电源事件的派发口径：两类事件都送给 `on_system_power_event`，
    /// 只有「已唤醒」才额外触发 `on_system_wake`
    #[cfg(any(feature = "wayland", feature = "x11"))]
    #[test]
    fn power_events_route_to_power_and_wake_callbacks() {
        use std::cell::RefCell;
        use std::rc::Rc;

        let event_loop = calloop::EventLoop::<()>::try_new().unwrap();
        let (mut common, _main_events, _power_events) = LinuxCommon::new(event_loop.get_signal());

        let seen = Rc::new(RefCell::new(Vec::new()));
        let wake_count = Rc::new(RefCell::new(0));
        {
            let seen = seen.clone();
            common.callbacks.system_power_event = Some(Box::new(move |event| {
                seen.borrow_mut().push(event);
            }));
        }
        {
            let wake_count = wake_count.clone();
            common.callbacks.system_wake = Some(Box::new(move || {
                *wake_count.borrow_mut() += 1;
            }));
        }

        common.handle_system_power_event(SystemPowerEvent::Sleep);
        common.handle_system_power_event(SystemPowerEvent::WakeUp);

        assert_eq!(
            *seen.borrow(),
            vec![SystemPowerEvent::Sleep, SystemPowerEvent::WakeUp]
        );
        assert_eq!(*wake_count.borrow(), 1, "即将睡眠不该触发唤醒回调");
    }
}

#[cfg(all(test, any(feature = "wayland", feature = "x11")))]
mod read_fd_with_timeout {
    use super::{PIPE_READ_TIMEOUT, read_fd_with_timeout};
    use std::io::Write as _;
    use std::time::{Duration, Instant};

    #[test]
    fn reads_data_written_before_close() {
        let mut pipe = filedescriptor::Pipe::new().unwrap();
        let payload: Vec<u8> = vec![112, 97, 121, 108, 111, 97, 100];
        pipe.write.write_all(&payload).unwrap();
        drop(pipe.write);

        let bytes = read_fd_with_timeout(pipe.read, PIPE_READ_TIMEOUT).unwrap();
        assert_eq!(bytes, payload);
    }

    #[test]
    fn returns_empty_when_writer_closes_without_writing() {
        let pipe = filedescriptor::Pipe::new().unwrap();
        drop(pipe.write);

        let bytes = read_fd_with_timeout(pipe.read, PIPE_READ_TIMEOUT).unwrap();
        assert!(bytes.is_empty());
    }

    #[test]
    fn times_out_when_writer_never_writes() {
        let pipe = filedescriptor::Pipe::new().unwrap();
        let _open_writer = pipe.write;

        let timeout = Duration::from_millis(50);
        let started = Instant::now();
        let result = read_fd_with_timeout(pipe.read, timeout);
        let elapsed = started.elapsed();

        drop(result.unwrap_err());
        assert!(elapsed >= timeout);
    }

    #[test]
    fn times_out_when_writer_stalls_after_partial_write() {
        let mut pipe = filedescriptor::Pipe::new().unwrap();
        pipe.write
            .write_all(&[112, 97, 114, 116, 105, 97, 108])
            .unwrap();
        let _open_writer = pipe.write;

        drop(read_fd_with_timeout(pipe.read, Duration::from_millis(50)).unwrap_err());
    }

    #[test]
    fn slow_writer_resets_deadline_between_chunks() {
        let pipe = filedescriptor::Pipe::new().unwrap();
        let chunks = 12;
        let gap = Duration::from_millis(40);
        let timeout = Duration::from_millis(400);

        let writer = std::thread::spawn({
            let mut write = pipe.write;
            move || {
                for _ in 0..chunks {
                    std::thread::sleep(gap);
                    write.write_all(&[b'x'; 1000]).unwrap();
                }
            }
        });
        // The total transfer (~480ms) exceeds the timeout; this only
        // passes because the timeout is re-armed per chunk.
        let bytes = read_fd_with_timeout(pipe.read, timeout).unwrap();
        writer.join().unwrap();
        assert_eq!(bytes, vec![b'x'; 1000 * chunks]);
    }

    #[test]
    fn reads_payload_larger_than_pipe_capacity() {
        let pipe = filedescriptor::Pipe::new().unwrap();
        // Exceeds the 64 KiB pipe capacity, forcing the writer to block.
        let payload = vec![b'z'; 1024 * 1024];

        let writer = std::thread::spawn({
            let mut write = pipe.write;
            let payload = payload.clone();
            move || write.write_all(&payload).unwrap()
        });
        let bytes = read_fd_with_timeout(pipe.read, PIPE_READ_TIMEOUT).unwrap();
        writer.join().unwrap();
        assert_eq!(bytes, payload);
    }
}
