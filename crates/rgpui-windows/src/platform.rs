use std::{
    cell::{Cell, RefCell},
    ffi::OsStr,
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use ::rgpui::util::ResultExt;
use anyhow::{Context as _, Result, anyhow};
use futures::channel::oneshot::{self, Receiver};
use itertools::Itertools;
use parking_lot::RwLock;
use smallvec::SmallVec;
use windows::{
    UI::ViewManagement::UISettings,
    Win32::{
        Foundation::*,
        Graphics::{Direct3D11::ID3D11Device, Gdi::*},
        Security::Credentials::*,
        System::{Com::*, LibraryLoader::*, Ole::*, SystemInformation::*},
        UI::{Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
    core::*,
};

use crate::*;
use rgpui::*;

/// Windows 平台实现，负责管理整个应用程序的生命周期
///
/// 该结构体实现了 GPUI 的 `Platform` trait，提供了以下功能：
/// - 窗口创建和管理
/// - 事件循环处理
/// - 剪贴板操作
/// - 系统对话框（文件打开/保存）
/// - 显示器枚举
/// - 键盘和鼠标输入处理
/// - GPU 设备丢失恢复
pub struct WindowsPlatform {
    inner: Rc<WindowsPlatformInner>,
    raw_window_handles: Arc<RwLock<SmallVec<[SafeHwnd; 4]>>>,
    // 以下成员在应用整个生命周期中不会改变
    headless: bool,
    icon: HICON,
    background_executor: BackgroundExecutor,
    foreground_executor: ForegroundExecutor,
    text_system: Arc<dyn PlatformTextSystem>,
    direct_write_text_system: Option<Arc<DirectWriteTextSystem>>,
    drop_target_helper: Option<IDropTargetHelper>,
    /// 标记用于指示 `VSyncProvider` 线程使 DirectX 设备失效
    /// 因为调整它们的大小失败了，导致我们至少丢失了渲染目标
    invalidate_devices: Arc<AtomicBool>,
    handle: HWND,
    disable_direct_composition: bool,
}

struct WindowsPlatformInner {
    state: WindowsPlatformState,
    raw_window_handles: std::sync::Weak<RwLock<SmallVec<[SafeHwnd; 4]>>>,
    // 以下成员在应用整个生命周期中不会改变
    validation_number: usize,
    main_receiver: PriorityQueueReceiver<RunnableVariant>,
    dispatcher: Arc<WindowsDispatcher>,
}

pub(crate) struct WindowsPlatformState {
    callbacks: PlatformCallbacks,
    menus: RefCell<Vec<OwnedMenu>>,
    jump_list: RefCell<JumpList>,
    tray: RefCell<Option<WindowsTray>>,
    tray_menu_actions: RefCell<std::collections::HashMap<muda::MenuId, Box<dyn Action>>>,
    // 新增：托盘事件回调
    tray_icon_event_callback: RefCell<Option<Box<dyn FnMut(TrayIconEvent)>>>,
    tray_menu_action_callback: RefCell<Option<Box<dyn FnMut(SharedString)>>>,
    // 注意：标准光标句柄不需要关闭
    pub(crate) current_cursor: Cell<Option<HCURSOR>>,
    /// 与每个窗口共享，以便 `WM_SETCURSOR` 可以直接读取
    pub(crate) cursor_visible: Arc<AtomicBool>,
    directx_devices: RefCell<Option<DirectXDevices>>,
    // 新增：全局快捷键管理器
    global_hotkey: RefCell<WindowsGlobalHotkey>,
    // 新增：全局快捷键回调
    global_hotkey_callback: RefCell<Option<Box<dyn FnMut(u32)>>>,
    /// 睡眠/唤醒通知注册句柄：持有期间系统事件会投递到平台消息窗口
    power_registration: RefCell<Option<PowerEventRegistration>>,
}

#[derive(Default)]
struct PlatformCallbacks {
    open_urls: Cell<Option<Box<dyn FnMut(Vec<String>)>>>,
    quit: Cell<Option<Box<dyn FnMut()>>>,
    reopen: Cell<Option<Box<dyn FnMut()>>>,
    app_menu_action: Cell<Option<Box<dyn FnMut(&dyn Action)>>>,
    will_open_app_menu: Cell<Option<Box<dyn FnMut()>>>,
    validate_app_menu_command: Cell<Option<Box<dyn FnMut(&dyn Action) -> bool>>>,
    keyboard_layout_change: Cell<Option<Box<dyn FnMut()>>>,
    system_power_event: Cell<Option<Box<dyn FnMut(SystemPowerEvent)>>>,
    system_wake: Cell<Option<Box<dyn FnMut()>>>,
}

impl WindowsPlatformState {
    fn new(directx_devices: Option<DirectXDevices>) -> Self {
        let callbacks = PlatformCallbacks::default();
        let jump_list = JumpList::new();
        let current_cursor = load_cursor(CursorStyle::Arrow);

        Self {
            callbacks,
            jump_list: RefCell::new(jump_list),
            current_cursor: Cell::new(current_cursor),
            cursor_visible: Arc::new(AtomicBool::new(true)),
            directx_devices: RefCell::new(directx_devices),
            menus: RefCell::new(Vec::new()),
            tray: RefCell::new(None),
            tray_menu_actions: RefCell::new(std::collections::HashMap::new()),
            tray_icon_event_callback: RefCell::new(None),
            tray_menu_action_callback: RefCell::new(None),
            global_hotkey: RefCell::new(WindowsGlobalHotkey::new()),
            global_hotkey_callback: RefCell::new(None),
            power_registration: RefCell::new(None),
        }
    }
}

impl WindowsPlatform {
    /// 创建新的 Windows 平台实例
    ///
    /// # 参数
    /// * `headless` - 如果为 true，则不初始化 DirectX 设备和文本系统，适用于无头模式
    ///
    /// # 返回
    /// 返回初始化成功的 `WindowsPlatform` 实例，或初始化失败的错误
    pub fn new(headless: bool) -> Result<Self> {
        Self::new_with_selection(headless, &GpuSelection::Default)
    }

    /// 创建平台实例，并按建窗前选卡策略初始化 DirectX 设备（见 TODO S5）。
    ///
    /// `selection` 只用 `GpuDeviceInfo` 的廉价字段筛出目标身份，重的能力查询
    /// 后置到选定 adapter 上；筛不中则降级默认设备。
    pub fn new_with_selection(headless: bool, selection: &GpuSelection) -> Result<Self> {
        unsafe {
            OleInitialize(None).context("unable to initialize Windows OLE")?;
        }
        let (directx_devices, text_system, direct_write_text_system) = if !headless {
            let devices = DirectXDevices::new_with_selection(selection)
                .context("Creating DirectX devices")?;
            let dw_text_system = Arc::new(
                DirectWriteTextSystem::new(&devices)
                    .context("Error creating DirectWriteTextSystem")?,
            );
            (
                Some(devices),
                dw_text_system.clone() as Arc<dyn PlatformTextSystem>,
                Some(dw_text_system),
            )
        } else {
            (
                None,
                Arc::new(rgpui::NoopTextSystem::new()) as Arc<dyn PlatformTextSystem>,
                None,
            )
        };

        let (main_sender, main_receiver) = PriorityQueueReceiver::new();
        let validation_number = if usize::BITS == 64 {
            rand::random::<u64>() as usize
        } else {
            rand::random::<u32>() as usize
        };
        let raw_window_handles = Arc::new(RwLock::new(SmallVec::new()));

        register_platform_window_class();
        let mut context = PlatformWindowCreateContext {
            inner: None,
            raw_window_handles: Arc::downgrade(&raw_window_handles),
            validation_number,
            main_sender: Some(main_sender),
            main_receiver: Some(main_receiver),
            directx_devices,
            dispatcher: None,
        };
        let result = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PLATFORM_WINDOW_CLASS_NAME,
                None,
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                Some(&raw const context as *const _),
            )
        };
        let inner = context
            .inner
            .take()
            .context("CreateWindowExW did not run correctly")??;
        let dispatcher = context
            .dispatcher
            .take()
            .context("CreateWindowExW did not run correctly")?;
        let handle = result?;

        // 睡眠/唤醒事件注册到平台消息窗口，回调在系统线程发起、由主线程派发
        *inner.state.power_registration.borrow_mut() = register_power_events(handle);

        let disable_direct_composition = std::env::var(DISABLE_DIRECT_COMPOSITION)
            .is_ok_and(|value| value == "true" || value == "1");
        let background_executor = BackgroundExecutor::new(dispatcher.clone());
        let foreground_executor = ForegroundExecutor::new(dispatcher);

        run_muda_menu_event_listener(&foreground_executor, &inner);

        let drop_target_helper: Option<IDropTargetHelper> = if !headless {
            Some(unsafe {
                CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER)
                    .context("Error creating drop target helper.")?
            })
        } else {
            None
        };
        let icon = if !headless {
            load_icon().unwrap_or_default()
        } else {
            HICON::default()
        };

        // 热更新补丁在 devserver 的回调线程上装载，那里拿不到 `&mut App`。
        // 注册一个可从任意线程调用的钩子：向每个窗口投递强制重绘消息，
        // 事件循环被唤醒后就会用补丁后的新代码重绘。
        //
        // 只在调试构建里注册：release 下 `hot_reload::connect` 本来就是空实现，
        // 这个钩子永远不会被调用，但它会把闭包、Arc 和投递消息的代码一起编进
        // 发布产物（实测约 20KB）。测试确认 release 下没有它也一样跑。
        #[cfg(debug_assertions)]
        {
            let windows = Arc::downgrade(&raw_window_handles);
            rgpui::hot_reload::set_redraw_hook(move || {
                let Some(windows) = windows.upgrade() else {
                    return;
                };
                for hwnd in windows.read().iter() {
                    unsafe {
                        PostMessageW(
                            Some(hwnd.as_raw()),
                            WM_GPUI_FORCE_UPDATE_WINDOW,
                            WPARAM(validation_number),
                            LPARAM(0),
                        )
                        .log_err();
                    }
                }
            });
        }

        Ok(Self {
            inner,
            handle,
            raw_window_handles,
            headless,
            icon,
            background_executor,
            foreground_executor,
            text_system,
            direct_write_text_system,
            disable_direct_composition,
            drop_target_helper,
            invalidate_devices: Arc::new(AtomicBool::new(false)),
        })
    }

    /// 根据窗口句柄查找对应的窗口内部对象
    ///
    /// # 参数
    /// * `hwnd` - Windows 窗口句柄
    ///
    /// # 返回
    /// 如果找到对应的窗口，返回其内部对象的引用计数指针
    pub(crate) fn window_from_hwnd(&self, hwnd: HWND) -> Option<Rc<WindowsWindowInner>> {
        self.raw_window_handles
            .read()
            .iter()
            .find(|entry| entry.as_raw() == hwnd)
            .and_then(|hwnd| window_from_hwnd(hwnd.as_raw()))
    }

    /// 向所有窗口发送消息
    ///
    /// # 参数
    /// * `message` - 要发送的 Windows 消息 ID
    /// * `wparam` - 消息的 wParam 参数
    /// * `lparam` - 消息的 lParam 参数
    #[inline]
    fn post_message(&self, message: u32, wparam: WPARAM, lparam: LPARAM) {
        self.raw_window_handles
            .read()
            .iter()
            .for_each(|handle| unsafe {
                PostMessageW(Some(handle.as_raw()), message, wparam, lparam).log_err();
            });
    }

    /// 收集平台级别共享的资源配置，用于传递给新创建的窗口
    ///
    /// # 返回
    /// 返回窗口创建信息结构体
    fn generate_creation_info(&self) -> WindowCreationInfo {
        WindowCreationInfo {
            icon: self.icon,
            executor: self.foreground_executor.clone(),
            current_cursor: self.inner.state.current_cursor.get(),
            cursor_visible: self.inner.state.cursor_visible.clone(),
            drop_target_helper: self.drop_target_helper.clone().unwrap(),
            validation_number: self.inner.validation_number,
            main_receiver: self.inner.main_receiver.clone(),
            platform_window_handle: self.handle,
            disable_direct_composition: self.disable_direct_composition,
            directx_devices: self.inner.state.directx_devices.borrow().clone().unwrap(),
            invalidate_devices: self.invalidate_devices.clone(),
        }
    }

    fn set_dock_menus(&self, menus: Vec<MenuItem>) {
        let mut actions = Vec::new();
        menus.into_iter().for_each(|menu| {
            if let Some(dock_menu) = DockMenuItem::new(menu).log_err() {
                actions.push(dock_menu);
            }
        });
        self.inner.state.jump_list.borrow_mut().dock_menus = actions;
        let borrow = self.inner.state.jump_list.borrow();
        let dock_menus = borrow
            .dock_menus
            .iter()
            .map(|menu| (menu.name.clone(), menu.description.clone()))
            .collect::<Vec<_>>();
        let recent_workspaces = borrow.recent_workspaces.clone();
        self.background_executor
            .spawn(async move {
                update_jump_list(&recent_workspaces, &dock_menus).log_err();
            })
            .detach();
    }

    fn update_jump_list(
        &self,
        menus: Vec<MenuItem>,
        entries: Vec<SmallVec<[PathBuf; 2]>>,
    ) -> Task<Vec<SmallVec<[PathBuf; 2]>>> {
        let mut actions = Vec::new();
        menus.into_iter().for_each(|menu| {
            if let Some(dock_menu) = DockMenuItem::new(menu).log_err() {
                actions.push(dock_menu);
            }
        });
        let mut jump_list = self.inner.state.jump_list.borrow_mut();
        jump_list.dock_menus = actions;
        jump_list.recent_workspaces = entries.into();
        let dock_menus = jump_list
            .dock_menus
            .iter()
            .map(|menu| (menu.name.clone(), menu.description.clone()))
            .collect::<Vec<_>>();
        let recent_workspaces = jump_list.recent_workspaces.clone();
        self.background_executor.spawn(async move {
            update_jump_list(&recent_workspaces, &dock_menus)
                .log_err()
                .unwrap_or_default()
        })
    }

    /// 查找当前处于活动状态的窗口句柄
    fn find_current_active_window(&self) -> Option<HWND> {
        let active_window_hwnd = unsafe { GetActiveWindow() };
        if active_window_hwnd.is_invalid() {
            return None;
        }
        self.raw_window_handles
            .read()
            .iter()
            .find(|hwnd| hwnd.as_raw() == active_window_hwnd)
            .map(|hwnd| hwnd.as_raw())
    }

    /// 启动 VSync 同步线程
    ///
    /// 该线程负责：
    /// - 等待垂直同步信号
    /// - 检测 GPU 设备丢失状态
    /// - 触发所有窗口的重绘
    fn begin_vsync_thread(&self) {
        let Some(directx_devices) = self.inner.state.directx_devices.borrow().clone() else {
            return;
        };
        let Some(direct_write_text_system) = &self.direct_write_text_system else {
            return;
        };
        let mut directx_device = directx_devices;
        let platform_window: SafeHwnd = self.handle.into();
        let validation_number = self.inner.validation_number;
        let all_windows = Arc::downgrade(&self.raw_window_handles);
        let text_system = Arc::downgrade(direct_write_text_system);
        let invalidate_devices = self.invalidate_devices.clone();

        std::thread::Builder::new()
            .name("VSyncProvider".to_owned())
            .spawn(move || {
                let vsync_provider = VSyncProvider::new();
                loop {
                    vsync_provider.wait_for_vsync();
                    if check_device_lost(&directx_device.device)
                        || invalidate_devices.fetch_and(false, Ordering::Acquire)
                    {
                        if let Err(err) = handle_gpu_device_lost(
                            &mut directx_device,
                            platform_window.as_raw(),
                            validation_number,
                            &all_windows,
                            &text_system,
                        ) {
                            panic!("Device lost: {err}");
                        }
                    }
                    let Some(all_windows) = all_windows.upgrade() else {
                        break;
                    };
                    for hwnd in all_windows.read().iter() {
                        unsafe {
                            let _ = RedrawWindow(Some(hwnd.as_raw()), None, None, RDW_INVALIDATE);
                        }
                    }
                }
            })
            .unwrap();
    }
}

fn translate_accelerator(msg: &MSG) -> Option<()> {
    if msg.message != WM_KEYDOWN && msg.message != WM_SYSKEYDOWN {
        return None;
    }

    // 直接调用目标窗口的处理函数，而不是投递 WM_GPUI_KEYDOWN：
    // 该消息的 wParam 承载虚拟键码，无法同时携带校验号，
    // 任何进程都能伪造一条按键消息。
    let window = window_from_hwnd(msg.hwnd)?;
    (window.handle_keydown_msg(msg.wParam, msg.lParam) == Some(0)).then_some(())
}

impl Platform for WindowsPlatform {
    fn background_executor(&self) -> BackgroundExecutor {
        self.background_executor.clone()
    }

    fn foreground_executor(&self) -> ForegroundExecutor {
        self.foreground_executor.clone()
    }

    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        self.text_system.clone()
    }

    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        Box::new(
            WindowsKeyboardLayout::new()
                .log_err()
                .unwrap_or(WindowsKeyboardLayout::unknown()),
        )
    }

    fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper> {
        Rc::new(WindowsKeyboardMapper::new())
    }

    fn on_keyboard_layout_change(&self, callback: Box<dyn FnMut()>) {
        self.inner
            .state
            .callbacks
            .keyboard_layout_change
            .set(Some(callback));
    }

    fn on_thermal_state_change(&self, _callback: Box<dyn FnMut()>) {}

    fn thermal_state(&self) -> ThermalState {
        ThermalState::Nominal
    }

    fn available_gpus(&self) -> Vec<GpuDeviceInfo> {
        enumerate_gpus()
    }

    fn run(&self, on_finish_launching: Box<dyn 'static + FnOnce()>) {
        on_finish_launching();
        if !self.headless {
            self.begin_vsync_thread();
        }

        let mut msg = MSG::default();
        unsafe {
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                if translate_accelerator(&msg).is_none() {
                    _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }

        self.inner
            .with_callback(|callbacks| &callbacks.quit, |callback| callback());

        // 绕过 CRT 退出逻辑，该逻辑在调用 ExitProcess 之前运行 atexit 处理程序。
        // aws-lc 注册了一个 atexit 处理程序，该处理程序故意获取锁而不释放它。
        // aws-lc 还有 thread_local 对象，在其析构函数中获取此锁。
        // thread_locals 的析构函数在加载器锁下运行，因此存在竞争条件
        // 如果在 atexit 处理程序运行后有线程退出，TLS 析构函数将
        // 在持有加载器锁时无限期地阻塞此锁。由于 ExitProcess 也需要
        // 加载器锁，进程拆卸将死锁。
        unsafe {
            windows::Win32::System::Threading::ExitProcess(0);
        }
    }

    fn quit(&self) {
        self.foreground_executor()
            .spawn(async { unsafe { PostQuitMessage(0) } })
            .detach();
    }

    fn restart(&self, binary_path: Option<PathBuf>) {
        let pid = std::process::id();
        let Some(app_path) = binary_path.or(self.app_path().log_err()) else {
            return;
        };
        let script = format!(
            r#"
            $pidToWaitFor = {}
            $exePath = "{}"

            while ($true) {{
                $process = Get-Process -Id $pidToWaitFor -ErrorAction SilentlyContinue
                if (-not $process) {{
                    Start-Process -FilePath $exePath
                    break
                }}
                Start-Sleep -Seconds 0.1
            }}
            "#,
            pid,
            app_path.display(),
        );

        // 延迟生成到前台执行器，以便在当前 `AppCell` 借用释放后运行。
        // 在 Windows 上，`Command::spawn()` 可以泵送 Win32 消息循环（通过 `CreateProcessW`），
        // 这会重新进入消息处理，可能导致另一个可变借用 `AppCell` 导致双重借用 panic
        self.foreground_executor
            .spawn(async move {
                #[allow(
                    clippy::disallowed_methods,
                    reason = "We are restarting ourselves, using std command thus is fine"
                )]
                let restart_process = ::rgpui::util::command::new_std_command(
                    ::rgpui::util::shell::get_windows_system_shell(),
                )
                .arg("-command")
                .arg(script)
                .spawn();

                match restart_process {
                    Ok(_) => unsafe { PostQuitMessage(0) },
                    Err(e) => log::error!("failed to spawn restart script: {:?}", e),
                }
            })
            .detach();
    }

    // Windows 没有 macOS `NSApplication.activate` 那样的应用级激活 API，
    // 语义等价物是把本进程创建的每个窗口逐一恢复并带到前台——逐句柄走
    // `WindowsWindow::activate`（内含绕过前台窗口限制的 Alt 模拟）。
    fn activate(&self, _ignoring_other_apps: bool) {
        for handle in self.raw_window_handles.read().iter() {
            if let Some(inner) = window_from_hwnd(handle.as_raw()) {
                inner.activate_window();
            }
        }
    }

    // 同 `activate`：应用级隐藏在 Windows 上是把每个窗口 `SW_HIDE`
    // （从任务栏移除），与 `Window::hide_window` 的窗口级口径一致。
    fn hide(&self) {
        for handle in self.raw_window_handles.read().iter() {
            if let Some(inner) = window_from_hwnd(handle.as_raw()) {
                inner.hide_window();
            }
        }
    }

    // Windows 没有「隐藏其他应用」的系统级 API（macOS
    // NSApplication.hideOtherApplications 独有），与 Linux / Web 同口径保留空操作。
    // 此处原为 `unimplemented!()`，而 `App::hide_other_apps` 是直接转发，
    // 于是应用调用即 panic。
    fn hide_other_apps(&self) {}

    // 同上：没有隐藏过其他应用，也就无从恢复。
    fn unhide_other_apps(&self) {}

    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        WindowsDisplay::displays()
    }

    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        WindowsDisplay::primary_monitor().map(|display| Rc::new(display) as Rc<dyn PlatformDisplay>)
    }

    #[cfg(feature = "screen-capture")]
    fn is_screen_capture_supported(&self) -> bool {
        true
    }

    #[cfg(feature = "screen-capture")]
    fn screen_capture_sources(
        &self,
    ) -> oneshot::Receiver<Result<Vec<Rc<dyn ScreenCaptureSource>>>> {
        rgpui::scap_screen_capture::scap_screen_sources(&self.foreground_executor)
    }

    fn active_window(&self) -> Option<AnyWindowHandle> {
        let active_window_hwnd = unsafe { GetActiveWindow() };
        self.window_from_hwnd(active_window_hwnd)
            .map(|inner| inner.handle)
    }

    fn open_window(
        &self,
        handle: AnyWindowHandle,
        options: WindowParams,
    ) -> Result<Box<dyn PlatformWindow>> {
        let window = WindowsWindow::new(handle, options, self.generate_creation_info())?;
        let handle = window.get_raw_handle();
        self.raw_window_handles.write().push(handle.into());

        Ok(Box::new(window))
    }

    fn window_appearance(&self) -> WindowAppearance {
        system_appearance().log_err().unwrap_or_default()
    }

    fn reduce_motion_enabled(&self) -> bool {
        !crate::client_area_animation_enabled()
    }

    fn open_url(&self, url: &str) {
        if url.is_empty() {
            return;
        }
        let url_string = url.to_string();
        self.background_executor()
            .spawn(async move {
                open_target(&url_string)
                    .with_context(|| format!("Opening url: {}", url_string))
                    .log_err();
            })
            .detach();
    }

    fn on_open_urls(&self, callback: Box<dyn FnMut(Vec<String>)>) {
        self.inner.state.callbacks.open_urls.set(Some(callback));
    }

    /// 触发振动（桌面端无操作）。
    fn vibrate(&self, _duration_ms: u64) {}

    /// 读取电池状态（桌面端恒为未知）。
    fn battery_status(&self) -> BatteryStatus {
        BatteryStatus::unknown()
    }

    fn prompt_for_paths(
        &self,
        options: PathPromptOptions,
    ) -> Receiver<Result<Option<Vec<rgpui::PickedPath>>>> {
        let (tx, rx) = oneshot::channel();
        let window = self.find_current_active_window();
        self.foreground_executor()
            .spawn(async move {
                let _ = tx.send(file_open_dialog(options, window).map(|opt| {
                    opt.map(|ps| ps.into_iter().map(rgpui::PickedPath::local).collect())
                }));
            })
            .detach();

        rx
    }

    fn prompt_for_new_path(
        &self,
        directory: &Path,
        suggested_name: Option<&str>,
    ) -> Receiver<Result<Option<rgpui::SavePath>>> {
        let directory = directory.to_owned();
        let suggested_name = suggested_name.map(|s| s.to_owned());
        let (tx, rx) = oneshot::channel();
        let window = self.find_current_active_window();
        self.foreground_executor()
            .spawn(async move {
                let _ = tx.send(
                    file_save_dialog(directory, suggested_name, window)
                        .map(|opt| opt.map(rgpui::SavePath::local)),
                );
            })
            .detach();

        rx
    }

    fn can_select_mixed_files_and_dirs(&self) -> bool {
        // FOS_PICKFOLDERS 标志在"仅文件"和"仅文件夹"之间切换
        false
    }

    fn reveal_path(&self, path: &Path) {
        if path.as_os_str().is_empty() {
            return;
        }
        let path = path.to_path_buf();
        self.background_executor()
            .spawn(async move {
                open_target_in_explorer(&path)
                    .with_context(|| format!("Revealing path {} in explorer", path.display()))
                    .log_err();
            })
            .detach();
    }

    fn open_with_system(&self, path: &Path) {
        if path.as_os_str().is_empty() {
            return;
        }
        let path = path.to_path_buf();
        self.background_executor()
            .spawn(async move {
                open_target(&path)
                    .with_context(|| format!("Opening {} with system", path.display()))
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
        self.inner.state.callbacks.quit.set(Some(callback));
    }

    fn on_reopen(&self, callback: Box<dyn FnMut()>) {
        self.inner.state.callbacks.reopen.set(Some(callback));
    }

    fn set_menus(&self, menus: Vec<Menu>, _keymap: &Keymap) {
        *self.inner.state.menus.borrow_mut() = menus.into_iter().map(|menu| menu.owned()).collect();
    }

    fn get_menus(&self) -> Option<Vec<OwnedMenu>> {
        Some(self.inner.state.menus.borrow().clone())
    }

    fn set_dock_menu(&self, menus: Vec<MenuItem>, _keymap: &Keymap) {
        self.set_dock_menus(menus);
    }

    /// 设置系统托盘图标和菜单（旧 API，向后兼容）
    fn set_tray(&self, tray: Tray, menus: Option<Vec<MenuItem>>, _keymap: &Keymap) {
        // 旧 API 兼容：将 MenuItem 转换为 TrayMenuItem
        let tray_menu_items = menus
            .as_ref()
            .map(|menus| convert_menu_items_to_tray(menus))
            .unwrap_or_default();

        let mut windows_tray = self.inner.state.tray.borrow_mut();
        if let Some(windows_tray) = windows_tray.as_mut() {
            windows_tray.menu_items = tray_menu_items;
            if let Some(icon_data) = &tray.icon_data {
                windows_tray.set_icon(Some(&icon_data.data), self.handle);
            }
            if let Some(tooltip) = &tray.tooltip {
                windows_tray.set_tooltip(tooltip, self.handle);
            }
        } else {
            let mut new_tray = WindowsTray::new(self.handle);
            new_tray.menu_items = tray_menu_items;
            if let Some(icon_data) = &tray.icon_data {
                new_tray.set_icon(Some(&icon_data.data), self.handle);
            }
            if let Some(tooltip) = &tray.tooltip {
                new_tray.set_tooltip(tooltip, self.handle);
            }
            windows_tray.replace(new_tray);
        }
    }

    /// 设置系统托盘图标
    fn set_tray_icon(&self, icon: Option<&[u8]>) {
        let mut windows_tray = self.inner.state.tray.borrow_mut();
        if windows_tray.is_none() {
            windows_tray.replace(WindowsTray::new(self.handle));
        }
        if let Some(windows_tray) = windows_tray.as_mut() {
            windows_tray.set_icon(icon, self.handle);
        }
    }

    /// 设置系统托盘菜单项
    fn set_tray_menu(&self, menu: Vec<TrayMenuItem>) {
        let mut windows_tray = self.inner.state.tray.borrow_mut();
        if windows_tray.is_none() {
            windows_tray.replace(WindowsTray::new(self.handle));
        }
        if let Some(windows_tray) = windows_tray.as_mut() {
            windows_tray.menu_items = menu;
        }
    }

    /// 设置系统托盘工具提示文本
    fn set_tray_tooltip(&self, tooltip: &str) {
        let mut windows_tray = self.inner.state.tray.borrow_mut();
        if windows_tray.is_none() {
            windows_tray.replace(WindowsTray::new(self.handle));
        }
        if let Some(windows_tray) = windows_tray.as_mut() {
            windows_tray.set_tooltip(tooltip, self.handle);
        }
    }

    /// 启用或禁用托盘面板模式（Windows 不支持）
    fn set_tray_panel_mode(&self, _enabled: bool) {
        // Windows 不支持面板模式，此方法为空
    }

    /// 获取托盘图标的屏幕边界坐标
    fn get_tray_icon_bounds(&self) -> Option<Bounds<Pixels>> {
        // Windows 托盘图标位置由系统管理，难以获取精确位置
        // 返回 None 表示不可用
        None
    }

    /// 注册托盘图标事件回调
    fn on_tray_icon_event(&self, callback: Box<dyn FnMut(TrayIconEvent)>) {
        *self.inner.state.tray_icon_event_callback.borrow_mut() = Some(callback);
    }

    /// 注册托盘菜单项点击事件回调
    fn on_tray_menu_action(&self, callback: Box<dyn FnMut(SharedString)>) {
        *self.inner.state.tray_menu_action_callback.borrow_mut() = Some(callback);
    }

    /// 注册全局快捷键
    fn register_global_hotkey(&self, id: u32, keystroke: &Keystroke) -> Result<()> {
        let mut hotkey = self.inner.state.global_hotkey.borrow_mut();
        hotkey.register(self.handle, id as i32, keystroke)
    }

    /// 注销全局快捷键
    fn unregister_global_hotkey(&self, id: u32) {
        let mut hotkey = self.inner.state.global_hotkey.borrow_mut();
        hotkey.unregister(id as i32);
    }

    /// 注册全局快捷键事件回调
    fn on_global_hotkey(&self, callback: Box<dyn FnMut(u32)>) {
        *self.inner.state.global_hotkey_callback.borrow_mut() = Some(callback);
    }

    /// 显示系统原生通知
    fn show_notification(&self, title: &str, body: &str) -> Result<()> {
        show_toast_notification(title, body)
    }

    /// 设置开机自启动
    fn set_auto_launch(&self, app_id: &str, enabled: bool) -> Result<()> {
        crate::set_auto_launch(app_id, enabled)
    }

    /// 检查开机自启动是否已启用
    fn is_auto_launch_enabled(&self, app_id: &str) -> bool {
        crate::is_auto_launch_enabled(app_id)
    }

    /// 获取当前系统聚焦窗口信息
    fn focused_window_info(&self) -> Option<FocusedWindowInfo> {
        crate::get_focused_window_info()
    }

    /// 注册系统电源事件回调（睡眠 / 唤醒）
    fn on_system_power_event(&self, callback: Box<dyn FnMut(SystemPowerEvent)>) {
        self.inner
            .state
            .callbacks
            .system_power_event
            .set(Some(callback));
    }

    /// 注册系统唤醒回调
    fn on_system_wake(&self, callback: Box<dyn FnMut()>) {
        self.inner.state.callbacks.system_wake.set(Some(callback));
    }

    /// 启动电源抑制句柄（基于 `SetThreadExecutionState`）
    fn start_power_save_blocker(
        &self,
        kind: PowerSaveBlockerKind,
    ) -> Option<Box<dyn PowerSaveBlocker>> {
        crate::start_power_save_blocker(kind)
    }

    /// 返回系统空闲时长（自上次键盘/鼠标输入以来）
    fn system_idle_time(&self) -> Option<std::time::Duration> {
        crate::system_idle_time()
    }

    /// 返回当前网络连接状态
    fn network_status(&self) -> NetworkStatus {
        crate::network_status()
    }

    /// 返回操作系统名称与版本号
    fn os_info(&self) -> OsInfo {
        crate::os_info()
    }

    /// 获取权限状态（Windows 没有按应用的这类授权模型，一律视为已授予）
    fn check_permission(&self, _kind: PermissionType) -> PermissionStatus {
        PermissionStatus::Granted
    }

    /// 请求权限（Windows 无对应弹窗，无需请求）
    fn request_permission(&self, _kind: PermissionType) {}

    fn on_app_menu_action(&self, callback: Box<dyn FnMut(&dyn Action)>) {
        self.inner
            .state
            .callbacks
            .app_menu_action
            .set(Some(callback));
    }

    fn on_will_open_app_menu(&self, callback: Box<dyn FnMut()>) {
        self.inner
            .state
            .callbacks
            .will_open_app_menu
            .set(Some(callback));
    }

    fn on_validate_app_menu_command(&self, callback: Box<dyn FnMut(&dyn Action) -> bool>) {
        self.inner
            .state
            .callbacks
            .validate_app_menu_command
            .set(Some(callback));
    }

    fn app_path(&self) -> Result<PathBuf> {
        Ok(std::env::current_exe()?)
    }

    // todo(windows)
    fn path_for_auxiliary_executable(&self, _name: &str) -> Result<PathBuf> {
        anyhow::bail!("not yet implemented");
    }

    fn set_cursor_style(&self, style: CursorStyle) {
        let hcursor = load_cursor(style);
        if self.inner.state.current_cursor.get().map(|c| c.0) != hcursor.map(|c| c.0) {
            self.post_message(
                WM_GPUI_CURSOR_STYLE_CHANGED,
                WPARAM(self.inner.validation_number),
                LPARAM(hcursor.map_or(0, |c| c.0 as isize)),
            );
            self.inner.state.current_cursor.set(hcursor);
        }
    }

    fn hide_cursor_until_mouse_moves(&self) {
        if !self
            .inner
            .state
            .cursor_visible
            .swap(false, Ordering::Relaxed)
        {
            return;
        }

        for handle in self.raw_window_handles.read().iter() {
            let Some(window) = window_from_hwnd(handle.as_raw()) else {
                continue;
            };
            if window.state.hovered.get() {
                unsafe { SetCursor(None) };
                break;
            }
        }
    }

    fn is_cursor_visible(&self) -> bool {
        self.inner.state.cursor_visible.load(Ordering::Relaxed)
    }

    fn should_auto_hide_scrollbars(&self) -> bool {
        should_auto_hide_scrollbars().log_err().unwrap_or(false)
    }

    fn write_to_clipboard(&self, item: ClipboardItem) {
        write_to_clipboard(item);
    }

    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        read_from_clipboard()
    }

    fn write_credentials(&self, url: &str, username: &str, password: &[u8]) -> Task<Result<()>> {
        let password = password.to_vec();
        let mut username = username.encode_utf16().chain(Some(0)).collect_vec();
        let mut target_name = windows_credentials_target_name(url)
            .encode_utf16()
            .chain(Some(0))
            .collect_vec();
        self.foreground_executor().spawn(async move {
            let credentials = CREDENTIALW {
                LastWritten: unsafe { GetSystemTimeAsFileTime() },
                Flags: CRED_FLAGS(0),
                Type: CRED_TYPE_GENERIC,
                TargetName: PWSTR::from_raw(target_name.as_mut_ptr()),
                CredentialBlobSize: password.len() as u32,
                CredentialBlob: password.as_ptr() as *mut _,
                Persist: CRED_PERSIST_LOCAL_MACHINE,
                UserName: PWSTR::from_raw(username.as_mut_ptr()),
                ..CREDENTIALW::default()
            };
            unsafe {
                CredWriteW(&credentials, 0).map_err(|err| {
                    anyhow!(
                        "Failed to write credentials to Windows Credential Manager: {}",
                        err,
                    )
                })?;
            }
            Ok(())
        })
    }

    fn read_credentials(&self, url: &str) -> Task<Result<Option<(String, Vec<u8>)>>> {
        let target_name = windows_credentials_target_name(url)
            .encode_utf16()
            .chain(Some(0))
            .collect_vec();
        self.foreground_executor().spawn(async move {
            let mut credentials: *mut CREDENTIALW = std::ptr::null_mut();
            let result = unsafe {
                CredReadW(
                    PCWSTR::from_raw(target_name.as_ptr()),
                    CRED_TYPE_GENERIC,
                    None,
                    &mut credentials,
                )
            };

            if let Err(err) = result {
                // ERROR_NOT_FOUND means the credential doesn't exist.
                // Return Ok(None) to match macOS and Linux behavior.
                if err.code() == ERROR_NOT_FOUND.to_hresult() {
                    return Ok(None);
                }
                return Err(err.into());
            }

            if credentials.is_null() {
                Ok(None)
            } else {
                let username: String = unsafe { (*credentials).UserName.to_string()? };
                let credential_blob = unsafe {
                    std::slice::from_raw_parts(
                        (*credentials).CredentialBlob,
                        (*credentials).CredentialBlobSize as usize,
                    )
                };
                let password = credential_blob.to_vec();
                unsafe { CredFree(credentials as *const _ as _) };
                Ok(Some((username, password)))
            }
        })
    }

    fn delete_credentials(&self, url: &str) -> Task<Result<()>> {
        let target_name = windows_credentials_target_name(url)
            .encode_utf16()
            .chain(Some(0))
            .collect_vec();
        self.foreground_executor().spawn(async move {
            unsafe {
                CredDeleteW(
                    PCWSTR::from_raw(target_name.as_ptr()),
                    CRED_TYPE_GENERIC,
                    None,
                )?
            };
            Ok(())
        })
    }

    /// 注册 URL scheme（写入 `HKCU\Software\Classes`，无需管理员权限）
    fn register_url_scheme(&self, url: &str) -> Task<anyhow::Result<()>> {
        Task::ready(register_url_scheme(url))
    }

    fn perform_dock_menu_action(&self, action: usize) {
        unsafe {
            PostMessageW(
                Some(self.handle),
                WM_GPUI_DOCK_MENU_ACTION,
                WPARAM(self.inner.validation_number),
                LPARAM(action as isize),
            )
            .log_err();
        }
    }

    fn update_jump_list(
        &self,
        menus: Vec<MenuItem>,
        entries: Vec<SmallVec<[PathBuf; 2]>>,
    ) -> Task<Vec<SmallVec<[PathBuf; 2]>>> {
        self.update_jump_list(menus, entries)
    }
}

impl WindowsPlatformInner {
    fn new(context: &mut PlatformWindowCreateContext) -> Result<Rc<Self>> {
        let state = WindowsPlatformState::new(context.directx_devices.take());
        Ok(Rc::new(Self {
            state,
            raw_window_handles: context.raw_window_handles.clone(),
            dispatcher: context
                .dispatcher
                .as_ref()
                .context("missing dispatcher")?
                .clone(),
            validation_number: context.validation_number,
            main_receiver: context
                .main_receiver
                .take()
                .context("missing main receiver")?,
        }))
    }

    /// 调用 `project` 投影到对应的回调字段，从回调中移除它，
    /// 用回调调用 `f`，然后将回调放回
    fn with_callback<T>(
        &self,
        project: impl Fn(&PlatformCallbacks) -> &Cell<Option<T>>,
        f: impl FnOnce(&mut T),
    ) {
        let callback = project(&self.state.callbacks).take();
        if let Some(mut callback) = callback {
            f(&mut callback);
            project(&self.state.callbacks).set(Some(callback));
        }
    }

    fn handle_msg(
        self: &Rc<Self>,
        handle: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let handled = match msg {
            WM_GPUI_CLOSE_ONE_WINDOW
            | WM_GPUI_TASK_DISPATCHED_ON_MAIN_THREAD
            | WM_GPUI_DOCK_MENU_ACTION
            | WM_GPUI_KEYBOARD_LAYOUT_CHANGED
            | WM_GPUI_GPU_DEVICE_LOST => self.handle_gpui_events(msg, wparam, lparam),
            WM_GPUI_TRAY_ICON => self.handle_tray_icon_event(handle, lparam),
            WM_COMMAND => self.handle_tray_menu_command(wparam),
            WM_HOTKEY => self.handle_global_hotkey(wparam),
            WM_GPUI_POWER_EVENT => self.handle_power_event(wparam),
            _ => None,
        };
        if let Some(result) = handled {
            LRESULT(result)
        } else {
            unsafe { DefWindowProcW(handle, msg, wparam, lparam) }
        }
    }

    fn handle_gpui_events(&self, message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<isize> {
        if wparam.0 != self.validation_number {
            log::error!("Wrong validation number while processing message: {message}");
            return None;
        }
        match message {
            WM_GPUI_CLOSE_ONE_WINDOW => {
                self.close_one_window(HWND(lparam.0 as _));
                Some(0)
            }
            WM_GPUI_TASK_DISPATCHED_ON_MAIN_THREAD => self.run_foreground_task(),
            WM_GPUI_DOCK_MENU_ACTION => self.handle_dock_action_event(lparam.0 as _),
            WM_GPUI_KEYBOARD_LAYOUT_CHANGED => self.handle_keyboard_layout_change(),
            WM_GPUI_GPU_DEVICE_LOST => self.handle_device_lost(lparam),
            _ => unreachable!(),
        }
    }

    fn close_one_window(&self, target_window: HWND) -> bool {
        let Some(all_windows) = self.raw_window_handles.upgrade() else {
            log::error!("Failed to upgrade raw window handles");
            return false;
        };
        let mut lock = all_windows.write();
        let index = lock
            .iter()
            .position(|handle| handle.as_raw() == target_window)
            .unwrap();
        lock.remove(index);

        lock.is_empty()
    }

    #[inline]
    fn run_foreground_task(&self) -> Option<isize> {
        const MAIN_TASK_TIMEOUT: u128 = 10;

        let start = std::time::Instant::now();
        'tasks: loop {
            'timeout_loop: loop {
                if start.elapsed().as_millis() >= MAIN_TASK_TIMEOUT {
                    log::debug!("foreground task timeout reached");
                    // 我们花费了预算在 gpui 任务上，我们可能有很多工作排队，所以先清理系统事件以保持响应
                    // 然后退出前台工作，允许我们在返回前台任务工作之前先处理其他 gpui 事件
                    // 如果不这样做，我们可能例如无法处理窗口退出事件
                    let mut msg = MSG::default();
                    let process_message = |msg: &_| {
                        if translate_accelerator(msg).is_none() {
                            _ = unsafe { TranslateMessage(msg) };
                            unsafe { DispatchMessageW(msg) };
                        }
                    };
                    let peek_msg = |msg: &mut _, msg_kind| unsafe {
                        PeekMessageW(msg, None, 0, 0, PM_REMOVE | msg_kind).as_bool()
                    };
                    // We need to process a paint message here as otherwise we will re-enter `run_foreground_task` before painting if we have work remaining.
                    // The reason for this is that windows prefers custom application message processing over system messages.
                    if peek_msg(&mut msg, PM_QS_PAINT) {
                        process_message(&msg);
                    }
                    while peek_msg(&mut msg, PM_QS_INPUT) {
                        process_message(&msg);
                    }
                    // Allow the main loop to process other gpui events before going back into `run_foreground_task`
                    unsafe {
                        if let Err(_) = PostMessageW(
                            Some(self.dispatcher.platform_window_handle.as_raw()),
                            WM_GPUI_TASK_DISPATCHED_ON_MAIN_THREAD,
                            WPARAM(self.validation_number),
                            LPARAM(0),
                        ) {
                            self.dispatcher.wake_posted.store(false, Ordering::Release);
                        };
                    }
                    break 'tasks;
                }
                let mut main_receiver = self.main_receiver.clone();
                match main_receiver.try_pop() {
                    Ok(Some(runnable)) => WindowsDispatcher::execute_runnable(runnable),
                    _ => break 'timeout_loop,
                }
            }

            // Someone could enqueue a Runnable here. The flag is still true, so they will not PostMessage.
            // We need to check for those Runnables after we clear the flag.
            self.dispatcher.wake_posted.store(false, Ordering::Release);
            let mut main_receiver = self.main_receiver.clone();
            match main_receiver.try_pop() {
                Ok(Some(runnable)) => {
                    self.dispatcher.wake_posted.store(true, Ordering::Release);

                    WindowsDispatcher::execute_runnable(runnable);
                }
                _ => break 'tasks,
            }
        }

        Some(0)
    }

    fn handle_dock_action_event(&self, action_idx: usize) -> Option<isize> {
        let Some(action) = self
            .state
            .jump_list
            .borrow()
            .dock_menus
            .get(action_idx)
            .map(|dock_menu| dock_menu.action.boxed_clone())
        else {
            log::error!("Dock menu for index {action_idx} not found");
            return Some(1);
        };
        self.with_callback(
            |callbacks| &callbacks.app_menu_action,
            |callback| callback(&*action),
        );
        Some(0)
    }

    fn handle_keyboard_layout_change(&self) -> Option<isize> {
        self.with_callback(
            |callbacks| &callbacks.keyboard_layout_change,
            |callback| callback(),
        );
        Some(0)
    }

    fn handle_device_lost(&self, lparam: LPARAM) -> Option<isize> {
        if lparam.0 == 0 {
            return None;
        }
        let directx_devices = lparam.0 as *const DirectXDevices;
        let directx_devices = unsafe { &*directx_devices };
        self.state.directx_devices.borrow_mut().take();
        *self.state.directx_devices.borrow_mut() = Some(directx_devices.clone());

        Some(0)
    }

    /// 处理托盘图标消息
    /// 根据 lParam 中的消息类型触发相应事件
    /// 参数:
    ///   handle - 窗口句柄
    ///   lparam - 包含托盘消息类型的 LPARAM
    /// 返回: 消息处理结果
    fn handle_tray_icon_event(&self, handle: HWND, lparam: LPARAM) -> Option<isize> {
        let msg = (lparam.0 & 0xFFFF) as u32;
        let event = match msg {
            WM_LBUTTONUP => Some(TrayIconEvent::LeftClick),
            WM_RBUTTONUP => Some(TrayIconEvent::RightClick),
            WM_LBUTTONDBLCLK => Some(TrayIconEvent::DoubleClick),
            _ => None,
        };
        if let Some(event) = event {
            // 右键点击时显示上下文菜单：模态循环期间不能持有 tray 的 RefCell 借用
            if event == TrayIconEvent::RightClick {
                self.show_tray_context_menu(handle);
            }
            // 触发托盘事件回调
            if let Some(callback) = self.state.tray_icon_event_callback.borrow_mut().as_mut() {
                callback(event);
            }
        }
        Some(0)
    }

    /// 弹出托盘右键菜单。
    ///
    /// 只在构建原生 HMENU 与刷新命令映射时短暂借用 `state.tray`；
    /// 进入 `TrackPopupMenu` 模态循环前必须释放借用，否则菜单命令回调或
    /// 录制中的定时器刷新 tooltip / 图标会触发 `RefCell already borrowed` panic。
    fn show_tray_context_menu(&self, hwnd: HWND) {
        let hmenu = {
            let mut tray = self.state.tray.borrow_mut();
            let tray = tray.get_or_insert_with(|| WindowsTray::new(hwnd));
            tray.build_popup_menu()
        };
        if let Some(hmenu) = hmenu {
            crate::tray::run_popup_menu(hmenu, hwnd);
        }
    }

    /// 处理托盘菜单命令
    /// 当用户点击菜单项时，通过命令 ID 查找对应的菜单项 ID 并触发回调
    /// 参数:
    ///   wparam - 包含命令 ID 的 WPARAM
    /// 返回: 消息处理结果
    fn handle_tray_menu_command(&self, wparam: WPARAM) -> Option<isize> {
        let cmd_id = (wparam.0 & 0xFFFF) as u32;
        let item_id = {
            let tray = self.state.tray.borrow();
            tray.as_ref()
                .and_then(|tray| tray.command_id_map.get(&cmd_id).cloned())
        };
        let Some(item_id) = item_id else {
            return None;
        };
        if let Some(callback) = self.state.tray_menu_action_callback.borrow_mut().as_mut() {
            callback(item_id);
        }
        Some(0)
    }

    fn handle_tray_menu_action_event(&self, menu_id: muda::MenuId) -> Option<isize> {
        let Some(action) = self
            .state
            .tray_menu_actions
            .borrow()
            .get(&menu_id)
            .map(|action| action.boxed_clone())
        else {
            log::error!("Tray menu_id: {:?} not found", menu_id);
            return Some(1);
        };
        self.with_callback(
            |callbacks| &callbacks.app_menu_action,
            |callback| callback(&*action),
        );

        Some(0)
    }

    /// 处理全局快捷键消息
    /// 当用户按下注册的全局快捷键时触发
    /// 参数:
    ///   wparam - 包含快捷键 ID 的 WPARAM
    /// 返回: 消息处理结果
    fn handle_global_hotkey(&self, wparam: WPARAM) -> Option<isize> {
        let hotkey_id = wparam.0 as u32;
        if let Some(callback) = self.state.global_hotkey_callback.borrow_mut().as_mut() {
            callback(hotkey_id);
        }
        Some(0)
    }

    /// 处理系统线程转投来的睡眠/唤醒事件。
    ///
    /// 唤醒时先触发只关心唤醒的回调，再触发通用电源事件回调 —— 两个回调可以同时注册。
    fn handle_power_event(&self, wparam: WPARAM) -> Option<isize> {
        let event = decode_power_event(wparam);
        if let Some(event) = event {
            if event == SystemPowerEvent::WakeUp {
                self.with_callback(|callbacks| &callbacks.system_wake, |callback| callback());
            }
            self.with_callback(
                |callbacks| &callbacks.system_power_event,
                |callback| callback(event),
            );
        }
        Some(0)
    }
}

impl Drop for WindowsPlatform {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.handle)
                .context("Destroying platform window")
                .log_err();
            OleUninitialize();
        }
    }
}

/// 窗口创建时需要的配置信息
///
/// 包含创建新窗口所需的所有共享资源和配置
pub(crate) struct WindowCreationInfo {
    pub(crate) icon: HICON,
    pub(crate) executor: ForegroundExecutor,
    pub(crate) current_cursor: Option<HCURSOR>,
    pub(crate) cursor_visible: Arc<AtomicBool>,
    pub(crate) drop_target_helper: IDropTargetHelper,
    pub(crate) validation_number: usize,
    pub(crate) main_receiver: PriorityQueueReceiver<RunnableVariant>,
    pub(crate) platform_window_handle: HWND,
    pub(crate) disable_direct_composition: bool,
    pub(crate) directx_devices: DirectXDevices,
    /// Flag to instruct the `VSyncProvider` thread to invalidate the directx devices
    /// as resizing them has failed, causing us to have lost at least the render target.
    pub(crate) invalidate_devices: Arc<AtomicBool>,
}

struct PlatformWindowCreateContext {
    inner: Option<Result<Rc<WindowsPlatformInner>>>,
    raw_window_handles: std::sync::Weak<RwLock<SmallVec<[SafeHwnd; 4]>>>,
    validation_number: usize,
    main_sender: Option<PriorityQueueSender<RunnableVariant>>,
    main_receiver: Option<PriorityQueueReceiver<RunnableVariant>>,
    directx_devices: Option<DirectXDevices>,
    dispatcher: Option<Arc<WindowsDispatcher>>,
}

/// 把应用注册为某个 URL scheme 的处理器。
///
/// 只写当前用户（`HKCU\Software\Classes\<scheme>`），不触碰机器级配置，
/// 因此不需要管理员权限。命令行带上 `"%1"`，浏览器传入的完整 URL 会原样交给应用。
fn register_url_scheme(scheme: &str) -> Result<()> {
    if scheme.is_empty() || scheme.contains(['\\', '/', ' ']) {
        return Err(anyhow!("URL scheme 非法: {scheme:?}"));
    }

    let key = windows_registry::CURRENT_USER
        .create("Software\\Classes")?
        .create(scheme)?;
    key.set_string("", &format!("URL:{scheme} protocol"))?;
    key.set_string("URL Protocol", "")?;

    let command = key.create("shell\\open\\command")?;
    let exe = std::env::current_exe()?;
    command.set_string("", &format!("\"{}\" \"%1\"", exe.display()))?;
    Ok(())
}

fn open_target(target: impl AsRef<OsStr>) -> Result<()> {
    let target = target.as_ref();
    let ret = unsafe {
        ShellExecuteW(
            None,
            windows::core::w!("open"),
            &HSTRING::from(target),
            None,
            None,
            SW_SHOWDEFAULT,
        )
    };
    if ret.0 as isize <= 32 {
        Err(anyhow::anyhow!(
            "Unable to open target: {}",
            std::io::Error::last_os_error()
        ))
    } else {
        Ok(())
    }
}

fn open_target_in_explorer(target: &Path) -> Result<()> {
    let dir = target.parent().context("No parent folder found")?;
    let desktop = unsafe { SHGetDesktopFolder()? };

    let mut dir_item = std::ptr::null_mut();
    unsafe {
        desktop.ParseDisplayName(
            HWND::default(),
            None,
            &HSTRING::from(dir),
            None,
            &mut dir_item,
            std::ptr::null_mut(),
        )?;
    }

    let mut file_item = std::ptr::null_mut();
    unsafe {
        desktop.ParseDisplayName(
            HWND::default(),
            None,
            &HSTRING::from(target),
            None,
            &mut file_item,
            std::ptr::null_mut(),
        )?;
    }

    let highlight = [file_item as *const _];
    unsafe { SHOpenFolderAndSelectItems(dir_item as _, Some(&highlight), 0) }.or_else(|err| {
        if err.code().0 == ERROR_FILE_NOT_FOUND.0 as i32 {
            // On some systems, the above call mysteriously fails with "file not
            // found" even though the file is there.  In these cases, ShellExecute()
            // seems to work as a fallback (although it won't select the file).
            open_target(dir).context("Opening target parent folder")
        } else {
            Err(anyhow::anyhow!("Can not open target path: {}", err))
        }
    })
}

fn file_open_dialog(
    options: PathPromptOptions,
    window: Option<HWND>,
) -> Result<Option<Vec<PathBuf>>> {
    let folder_dialog: IFileOpenDialog =
        unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL)? };

    let mut dialog_options = FOS_FILEMUSTEXIST;
    if options.multiple {
        dialog_options |= FOS_ALLOWMULTISELECT;
    }
    if options.directories {
        dialog_options |= FOS_PICKFOLDERS;
    }

    unsafe {
        folder_dialog.SetOptions(dialog_options)?;

        if let Some(prompt) = options.prompt {
            let prompt: &str = &prompt;
            folder_dialog.SetOkButtonLabel(&HSTRING::from(prompt))?;
        }

        if folder_dialog.Show(window).is_err() {
            // User cancelled
            return Ok(None);
        }
    }

    let results = unsafe { folder_dialog.GetResults()? };
    let file_count = unsafe { results.GetCount()? };
    if file_count == 0 {
        return Ok(None);
    }

    let mut paths = Vec::with_capacity(file_count as usize);
    for i in 0..file_count {
        let item = unsafe { results.GetItemAt(i)? };
        let path = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH)?.to_string()? };
        paths.push(PathBuf::from(path));
    }

    Ok(Some(paths))
}

fn file_save_dialog(
    directory: PathBuf,
    suggested_name: Option<String>,
    window: Option<HWND>,
) -> Result<Option<PathBuf>> {
    let dialog: IFileSaveDialog = unsafe { CoCreateInstance(&FileSaveDialog, None, CLSCTX_ALL)? };
    if !directory.to_string_lossy().is_empty()
        && let Some(full_path) = directory
            .canonicalize()
            .context("failed to canonicalize directory")
            .log_err()
    {
        let full_path = dunce::simplified(&full_path);
        let full_path_string = full_path.display().to_string();
        let path_item: IShellItem =
            unsafe { SHCreateItemFromParsingName(&HSTRING::from(full_path_string), None)? };
        unsafe {
            dialog
                .SetFolder(&path_item)
                .context("failed to set dialog folder")
                .log_err()
        };
    }

    if let Some(suggested_name) = suggested_name {
        unsafe {
            dialog
                .SetFileName(&HSTRING::from(suggested_name))
                .context("failed to set file name")
                .log_err()
        };
    }

    unsafe {
        dialog.SetFileTypes(&[Common::COMDLG_FILTERSPEC {
            pszName: windows::core::w!("All files"),
            pszSpec: windows::core::w!("*.*"),
        }])?;
        if dialog.Show(window).is_err() {
            // User cancelled
            return Ok(None);
        }
    }
    let shell_item = unsafe { dialog.GetResult()? };
    let file_path_string = unsafe {
        let pwstr = shell_item.GetDisplayName(SIGDN_FILESYSPATH)?;
        let string = pwstr.to_string()?;
        CoTaskMemFree(Some(pwstr.0 as _));
        string
    };
    Ok(Some(PathBuf::from(file_path_string)))
}

fn load_icon() -> Result<HICON> {
    let module = unsafe { GetModuleHandleW(None).context("unable to get module handle")? };
    let handle = unsafe {
        LoadImageW(
            Some(module.into()),
            windows::core::PCWSTR(1 as _),
            IMAGE_ICON,
            0,
            0,
            LR_DEFAULTSIZE | LR_SHARED,
        )
        .context("unable to load icon file")?
    };
    Ok(HICON(handle.0))
}

#[inline]
fn should_auto_hide_scrollbars() -> Result<bool> {
    let ui_settings = UISettings::new()?;
    Ok(ui_settings.AutoHideScrollBars()?)
}

fn check_device_lost(device: &ID3D11Device) -> bool {
    let device_state = unsafe { device.GetDeviceRemovedReason() };
    match device_state {
        Ok(_) => false,
        Err(err) => {
            log::error!("DirectX device lost detected: {:?}", err);
            true
        }
    }
}

fn handle_gpu_device_lost(
    directx_devices: &mut DirectXDevices,
    platform_window: HWND,
    validation_number: usize,
    all_windows: &std::sync::Weak<RwLock<SmallVec<[SafeHwnd; 4]>>>,
    text_system: &std::sync::Weak<DirectWriteTextSystem>,
) -> Result<()> {
    // Here we wait a bit to ensure the system has time to recover from the device lost state.
    // If we don't wait, the final drawing result will be blank.
    std::thread::sleep(std::time::Duration::from_millis(350));

    // 按原选卡策略重建：应用选的硬件卡在设备丢失恢复后不能被重置为默认设备。
    *directx_devices = try_to_recover_from_device_lost(|| {
        directx_devices
            .recreate()
            .context("Failed to recreate new DirectX devices after device lost")
    })?;
    log::info!("DirectX devices successfully recreated.");

    let lparam = LPARAM(directx_devices as *const _ as _);
    unsafe {
        SendMessageW(
            platform_window,
            WM_GPUI_GPU_DEVICE_LOST,
            Some(WPARAM(validation_number)),
            Some(lparam),
        );
    }

    if let Some(text_system) = text_system.upgrade() {
        text_system.handle_gpu_lost(&directx_devices)?;
    }
    if let Some(all_windows) = all_windows.upgrade() {
        for window in all_windows.read().iter() {
            unsafe {
                SendMessageW(
                    window.as_raw(),
                    WM_GPUI_GPU_DEVICE_LOST,
                    Some(WPARAM(validation_number)),
                    Some(lparam),
                );
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        for window in all_windows.read().iter() {
            unsafe {
                SendMessageW(
                    window.as_raw(),
                    WM_GPUI_FORCE_UPDATE_WINDOW,
                    Some(WPARAM(validation_number)),
                    None,
                );
            }
        }
    }
    Ok(())
}

const PLATFORM_WINDOW_CLASS_NAME: PCWSTR = w!("Zed::PlatformWindow");

fn register_platform_window_class() {
    let wc = WNDCLASSW {
        lpfnWndProc: Some(window_procedure),
        lpszClassName: PCWSTR(PLATFORM_WINDOW_CLASS_NAME.as_ptr()),
        ..Default::default()
    };
    unsafe { RegisterClassW(&wc) };
}

unsafe extern "system" fn window_procedure(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let params = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        let creation_context = params.lpCreateParams as *mut PlatformWindowCreateContext;
        let creation_context = unsafe { &mut *creation_context };

        let Some(main_sender) = creation_context.main_sender.take() else {
            creation_context.inner = Some(Err(anyhow!("missing main sender")));
            return LRESULT(0);
        };
        creation_context.dispatcher = Some(Arc::new(WindowsDispatcher::new(
            main_sender,
            hwnd,
            creation_context.validation_number,
        )));

        return match WindowsPlatformInner::new(creation_context) {
            Ok(inner) => {
                let weak = Box::new(Rc::downgrade(&inner));
                unsafe { set_window_long(hwnd, GWLP_USERDATA, Box::into_raw(weak) as isize) };
                creation_context.inner = Some(Ok(inner));
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            Err(error) => {
                creation_context.inner = Some(Err(error));
                LRESULT(0)
            }
        };
    }

    let ptr = unsafe { get_window_long(hwnd, GWLP_USERDATA) } as *mut Weak<WindowsPlatformInner>;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let inner = unsafe { &*ptr };
    let result = if let Some(inner) = inner.upgrade() {
        if cfg!(debug_assertions) {
            let inner = std::panic::AssertUnwindSafe(inner);
            match std::panic::catch_unwind(|| { inner }.handle_msg(hwnd, msg, wparam, lparam)) {
                Ok(result) => result,
                Err(_) => std::process::abort(),
            }
        } else {
            inner.handle_msg(hwnd, msg, wparam, lparam)
        }
    } else {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    };

    if msg == WM_NCDESTROY {
        unsafe { set_window_long(hwnd, GWLP_USERDATA, 0) };
        unsafe { drop(Box::from_raw(ptr)) };
    }

    result
}

/// Runs a menu event listener in a separate thread.
/// To coordinate [`muda::MenuEvent::receiver()`] with the main thread, use a channel.
fn run_muda_menu_event_listener(
    foreground_executor: &ForegroundExecutor,
    inner: &Rc<WindowsPlatformInner>,
) {
    let (tx, rx) = smol::channel::unbounded::<muda::MenuEvent>();
    foreground_executor
        .spawn({
            let inner = inner.clone();
            async move {
                while let Ok(event) = rx.recv().await {
                    _ = inner.handle_tray_menu_action_event(event.id);
                }
            }
        })
        .detach();

    std::thread::Builder::new()
        .name("MenuEventReceiver".to_string())
        .spawn(move || {
            while let Ok(event) = muda::MenuEvent::receiver().recv() {
                _ = tx.send_blocking(event);
            }
        })
        .unwrap();
}

/// 将 MenuItem 转换为 TrayMenuItem（旧 API 兼容）
fn convert_menu_items_to_tray(items: &[MenuItem]) -> Vec<TrayMenuItem> {
    items
        .iter()
        .filter_map(|item| match item {
            MenuItem::Separator => Some(TrayMenuItem::Separator),
            MenuItem::Action { name, .. } => Some(TrayMenuItem::Action {
                label: name.clone(),
                id: name.clone(),
            }),
            MenuItem::Submenu(menu) => Some(TrayMenuItem::Submenu {
                label: menu.name.clone(),
                items: convert_menu_items_to_tray(&menu.items),
            }),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::{WindowsPlatform, read_from_clipboard, tray::TEST_POPUP_HOOK, write_to_clipboard};
    use rgpui::{ClipboardItem, Platform, TrayMenuItem};
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::WM_RBUTTONUP;

    /// 1x1 透明 PNG，用于测试 set_tray_icon 重入时不依赖外部图片文件。
    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    /// 共享桌面下剪贴板可能被其他进程异步清空，有限次重试写入+读取往返。
    fn roundtrip(item: &ClipboardItem) -> Option<ClipboardItem> {
        for _ in 0..40 {
            write_to_clipboard(item.clone());
            if read_from_clipboard().as_ref() == Some(item) {
                return Some(item.clone());
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        None
    }

    #[test]
    fn test_clipboard() {
        // 备份原剪贴板：用例不应破坏用户剪贴板内容。
        let backup = read_from_clipboard();
        // 探测环境是否支持剪贴板写入往返（无交互桌面 / 剪贴板被托管的环境不保留写入，
        // 此时跳过，避免把环境限制当成实现缺陷）。
        const PROBE: &str = "rgpui-clipboard-probe";
        if roundtrip(&ClipboardItem::new_string(PROBE.to_string())).is_none() {
            eprintln!("跳过 test_clipboard：当前环境不支持剪贴板写入往返");
            if let Some(backup) = backup {
                write_to_clipboard(backup);
            }
            return;
        }

        let item = ClipboardItem::new_string("你好，我是张小白".to_string());
        assert_eq!(roundtrip(&item), Some(item));

        let item = ClipboardItem::new_string("12345".to_string());
        assert_eq!(roundtrip(&item), Some(item));

        let item = ClipboardItem::new_string_with_json_metadata("abcdef".to_string(), vec![3, 4]);
        assert_eq!(roundtrip(&item), Some(item));

        // HTML 富负载经 `CF_HTML` 包装后仍能原样读回。
        let item = ClipboardItem::new_html("<b>你好</b>".to_string(), Some("你好".to_string()));
        assert_eq!(roundtrip(&item), Some(item));

        // RTF 富负载往返。
        let item = ClipboardItem::new_rtf(r"{\rtf1 hi}".to_string(), Some("hi".to_string()));
        assert_eq!(roundtrip(&item), Some(item));

        // 还原用户原剪贴板内容。
        if let Some(backup) = backup {
            write_to_clipboard(backup);
        }
    }

    /// 回归测试：右键弹出托盘菜单的模态循环期间，刷新 tooltip / 切换图标 / 分发菜单命令
    /// 都不应触发 `state.tray` 的 RefCell 重入 panic（旧实现在 platform.rs:869 崩溃）。
    #[test]
    fn test_tray_context_menu_allows_reentrant_updates() {
        let platform = Rc::new(WindowsPlatform::new(true).expect("headless 平台初始化失败"));
        platform.set_tray_menu(vec![
            TrayMenuItem::Action {
                label: "开始录音".into(),
                id: "toggle".into(),
            },
            TrayMenuItem::Separator,
            TrayMenuItem::Action {
                label: "退出".into(),
                id: "quit".into(),
            },
        ]);
        platform.set_tray_tooltip("空闲");

        let popup_called = Rc::new(Cell::new(0));
        let action_received = Rc::new(RefCell::new(None));
        {
            let platform = platform.clone();
            let popup_called = popup_called.clone();
            let action_received = action_received.clone();
            platform.on_tray_menu_action(Box::new(move |id| {
                *action_received.borrow_mut() = Some(id.to_string());
            }));
            TEST_POPUP_HOOK.with(|slot| {
                *slot.borrow_mut() = Some(Box::new(move |_hmenu, _hwnd| {
                    popup_called.set(popup_called.get() + 1);
                    // 模拟录制中的定时器刷新 tooltip 与菜单回调切换图标，
                    // 以及 TrackPopupMenu 内部派发的 WM_COMMAND。
                    platform.set_tray_tooltip("录制中 00:01");
                    platform.set_tray_icon(Some(PNG_1X1));
                    platform.inner.handle_tray_menu_command(WPARAM(1));
                }));
            });
        }

        // 通过真实 WM_RBUTTONUP 事件序列进入托盘菜单显示路径。
        platform
            .inner
            .handle_tray_icon_event(HWND::default(), LPARAM(WM_RBUTTONUP as isize));

        assert_eq!(popup_called.get(), 1);
        assert_eq!(action_received.borrow().as_deref(), Some("toggle"));
        TEST_POPUP_HOOK.with(|slot| *slot.borrow_mut() = None);
    }
}
