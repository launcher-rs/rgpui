//! TUI 平台实现：把 crossterm 事件桥接到 rgpui，驱动主循环与帧交付。
//! 大量平台能力（托盘、密钥链、原生菜单等）在终端里无意义，按 TestPlatform
//! 的做法给最小可用实现。

use crate::{
    atlas::TuiAtlas,
    dispatcher::TuiDispatcher,
    terminal::FrameSink,
    text_system::TuiTextSystem,
    window::{TerminalContext, TuiWindow},
};
use base64::Engine;
use crossterm::cursor::SetCursorStyle;
use crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
    MouseButton, MouseEvent, MouseEventKind,
};
use crossterm::style::{Attribute, SetAttribute};
use rgpui::{
    AnyWindowHandle, BackgroundExecutor, BatteryStatus, Bounds, ClipboardEntry, ClipboardItem,
    CursorStyle, DirectoryEntry, DisplayId, DummyKeyboardMapper, ForegroundExecutor, Keymap,
    Keystroke, Menu, MenuItem, OwnedMenu, PathPromptOptions, PickedPath, Platform, PlatformDisplay,
    PlatformKeyboardLayout, PlatformKeyboardMapper, PlatformTextSystem, PlatformWindow, Point,
    Result, SavePath, ScrollDelta, Size, Task, ThermalState, TouchPhase, WindowAppearance,
    WindowParams, size,
};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, mpsc},
    time::Duration,
};
use uuid::Uuid;

type Runnable = (rgpui::Priority, rgpui::RunnableVariant);
/// 最近一次按下：(按键, 列, 行, 时间, 连击计数)。
type LastClick = (rgpui::MouseButton, u16, u16, std::time::Instant, usize);

pub(crate) struct TuiPlatform {
    /// 终端 raw mode / 鼠标捕获的 RAII 守卫。必须在 `FrameSink::spawn` 之前开启：
    /// 能力探测在 spawn 内发送终端查询并读取应答，若此时仍是 cooked 模式，
    /// Windows 控制台会等待 Enter，表现为「启动后要回车一下才进 TUI」。
    _input: TerminalInput,
    background_executor: BackgroundExecutor,
    foreground_executor: ForegroundExecutor,
    foreground_rx: RefCell<mpsc::Receiver<Runnable>>,
    display: Rc<TuiDisplay>,
    text_system: Arc<TuiTextSystem>,
    atlas: Arc<TuiAtlas>,
    frame_sink: FrameSink,
    active_window: RefCell<Option<TuiWindow>>,
    quit: RefCell<bool>,
    clipboard: RefCell<Option<ClipboardItem>>,
    /// 终端没有系统鼠标指针；这里记录 rgpui 的「指针隐藏」请求，鼠标移动后恢复。
    cursor_hidden: Cell<bool>,
    /// 应用级退出回调。Ctrl+C 兜底与显式 `quit()` 都会通知，且只通知一次。
    on_quit_callback: RefCell<Option<Box<dyn FnMut()>>>,
    /// 待执行的退出回调。rgpui 的 on_quit 会 `borrow_mut()` App，而 `quit()` 常在
    /// `cx.update()` 持有 App 可变借用时被调用，必须延迟到主循环退出后再执行。
    pending_quit_callback: RefCell<Option<Box<dyn FnMut()>>>,
    /// 最近一次按下：用于派生双击/三击计数（crossterm 不提供 click_count）。
    last_click: RefCell<Option<LastClick>>,
    /// 当前按下对应的点击计数：rgpui 的 `ClickEvent::click_count()` 读取 MouseUp，
    /// 释放时必须带回按下时算出的计数。
    pending_click_count: RefCell<Option<(rgpui::MouseButton, usize)>>,
    /// 最近一次向 rgpui 报告的修饰键状态。crossterm 没有独立的修饰键事件，
    /// 需要从键盘/鼠标事件携带的 modifiers 派生 `ModifiersChanged`。
    modifiers: Cell<rgpui::Modifiers>,
    /// 应用菜单栏。终端没有系统菜单栏，由应用层（标题栏组件）经 `get_menus`
    /// 取走后自行渲染，因此这里只负责保存 `set_menus` 写入的副本。
    menus: RefCell<Vec<OwnedMenu>>,
}

impl TuiPlatform {
    pub(crate) fn new(cols: u16, rows: u16) -> Rc<Self> {
        install_panic_hook();
        let _input = TerminalInput::enable();
        let (fg_tx, fg_rx) = mpsc::channel();
        let (bg_tx, bg_rx): (mpsc::Sender<Runnable>, mpsc::Receiver<Runnable>) = mpsc::channel();

        // 后台工作线程：消费 dispatcher 投递的后台任务。
        std::thread::Builder::new()
            .name("tui-worker".into())
            .spawn(move || {
                for (_priority, runnable) in bg_rx {
                    runnable.run();
                }
            })
            .ok();

        let dispatcher = TuiDispatcher::new(fg_tx, bg_tx);
        let background_executor = BackgroundExecutor::new(dispatcher.clone());
        let foreground_executor = ForegroundExecutor::new(dispatcher);

        let frame_sink = FrameSink::spawn(cols, rows);
        let metrics = frame_sink.metrics.get();
        let pixel_size = size(
            rgpui::px(frame_sink.pixel_width.get() as f32),
            rgpui::px(frame_sink.pixel_height.get() as f32),
        );
        log::debug!(
            "[rgpui-tui] render mode = {}, cell = {}x{}, frame = {}x{}",
            frame_sink.mode.name(),
            metrics.cell_w,
            metrics.cell_h,
            pixel_size.width.as_f32() as usize,
            pixel_size.height.as_f32() as usize
        );
        // 让 UI 控件（菜单项、按钮等）按整字符格布局，避免高亮背景跨格覆盖相邻项。
        rgpui::set_tui_cell_size(metrics.cell_w, metrics.cell_h);

        Rc::new(Self {
            _input,
            background_executor,
            foreground_executor,
            foreground_rx: RefCell::new(fg_rx),
            // 逻辑像素 = 物理像素（scale_factor=1.0）：帧缓冲按终端字符格的
            // 真实物理尺寸分配，Scene 的 ScaledPixels 坐标直接对应，无需换算。
            // KGP 把整帧放到 cols×rows 字符格时正好 1:1，字形不再被放大成块。
            display: Rc::new(TuiDisplay::new(pixel_size)),
            // 逻辑像素已经是物理像素（display bounds = cols*cell_w × rows*cell_h），
            // 字号无需再缩放：text_xl()=20px 在 20px 高的 cell 里正好一行。
            // 字符类模式（Text/Hybrid）锁定网格步进，字形坐标天然等于格子坐标；
            // 像素模式保持真实字体 advance，KGP 的优势正是突破字符格。
            text_system: Arc::new(TuiTextSystem::new(
                1.0,
                matches!(
                    frame_sink.mode,
                    crate::terminal::RenderMode::Text
                        | crate::terminal::RenderMode::Hybrid
                        | crate::terminal::RenderMode::SixelHybrid
                )
                .then_some(metrics.cell_w),
            )),
            atlas: TuiAtlas::new(),
            frame_sink,
            active_window: RefCell::new(None),
            quit: RefCell::new(false),
            clipboard: RefCell::new(None),
            cursor_hidden: Cell::new(false),
            on_quit_callback: RefCell::new(None),
            pending_quit_callback: RefCell::new(None),
            last_click: RefCell::new(None),
            pending_click_count: RefCell::new(None),
            modifiers: Cell::new(rgpui::Modifiers::default()),
            menus: RefCell::new(Vec::new()),
        })
    }

    /// 主循环退出后执行应用级退出回调，此时 App 借用已经释放。
    pub(crate) fn drain_quit_callback(&self) {
        let mut callback = self.pending_quit_callback.borrow_mut().take();
        if let Some(callback) = callback.as_mut() {
            callback();
        }
    }

    /// 修饰键集合变化时同步窗口状态并派发 `ModifiersChanged`。
    fn sync_modifiers(&self, window: &TuiWindow, modifiers: rgpui::Modifiers) {
        let previous = self.modifiers.replace(modifiers);
        if let Some(event) = modifiers_changed_event(previous, modifiers) {
            window.set_modifiers(modifiers);
            window.dispatch_input(rgpui::PlatformInput::ModifiersChanged(event));
        }
    }

    fn pump_foreground(&self) {
        let runnables: Vec<_> = self
            .foreground_rx
            .borrow()
            .try_iter()
            .map(|(_, runnable)| runnable)
            .collect();
        for runnable in runnables {
            runnable.run();
        }
    }

    fn dispatch_crossterm_event(&self, event: Event) {
        let Some(window) = self.active_window.borrow().clone() else {
            return;
        };
        // bracketed paste 已开启，但 rgpui 没有独立的 PlatformInput::Paste：
        // 输入框通过 ctrl-v 触发 Paste action，并从平台剪贴板读取文本。
        // 所以这里先把粘贴内容落到剪贴板，再合成一次 ctrl-v 按键。
        if let Event::Paste(text) = event {
            self.write_to_clipboard(ClipboardItem::new_string(text));
            let keystroke = paste_keystroke();
            window.dispatch_input(rgpui::PlatformInput::KeyDown(rgpui::KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            }));
            window.dispatch_input(rgpui::PlatformInput::KeyUp(rgpui::KeyUpEvent { keystroke }));
            window.schedule_frame();
            return;
        }
        // 焦点事件不是 rgpui 的 PlatformInput，而是窗口自身的 active 状态。
        if let Some(active) = focus_active(&event) {
            window.set_active(active);
            window.schedule_frame();
            return;
        }
        // Ctrl+C 兜底退出：只在应用没有绑定/消费该按键（事件继续冒泡）时才退出。
        // 否则编辑器绑定到 ctrl-c 的「复制」等操作会被平台强行打断。
        let ctrl_c = matches!(&event, Event::Key(key) if is_ctrl_c(key));
        let event = match event {
            Event::Key(key)
                if key.kind == KeyEventKind::Press || key.kind == KeyEventKind::Repeat =>
            {
                let modifiers = key_modifiers(&key);
                self.sync_modifiers(&window, modifiers);
                let keystroke = keystroke_from_key_event(&key);
                Some(rgpui::PlatformInput::KeyDown(rgpui::KeyDownEvent {
                    keystroke,
                    is_held: key.kind == KeyEventKind::Repeat,
                    prefer_character_input: false,
                }))
            }
            Event::Key(key) if key.kind == KeyEventKind::Release => {
                let modifiers = key_modifiers(&key);
                self.sync_modifiers(&window, modifiers);
                let keystroke = keystroke_from_key_event(&key);
                Some(rgpui::PlatformInput::KeyUp(rgpui::KeyUpEvent { keystroke }))
            }
            Event::Mouse(mouse) => {
                if std::env::var_os("RGPUI_TUI_MOUSE_DEBUG").is_some() {
                    eprintln!(
                        "[tui-mouse] {:?} col={} row={}",
                        mouse.kind, mouse.column, mouse.row
                    );
                }
                // `hide_cursor_until_mouse_moves()` 的语义：任何指针移动都恢复。
                if matches!(
                    mouse.kind,
                    MouseEventKind::Moved
                        | MouseEventKind::Drag(_)
                        | MouseEventKind::ScrollUp
                        | MouseEventKind::ScrollDown
                        | MouseEventKind::ScrollLeft
                        | MouseEventKind::ScrollRight
                ) {
                    self.cursor_hidden.set(false);
                }
                let metrics = self.frame_sink.metrics.get();
                let position =
                    mouse_cell_position(mouse.column, mouse.row, metrics.cell_w, metrics.cell_h);
                let modifiers = to_modifiers(mouse.modifiers);
                self.sync_modifiers(&window, modifiers);
                let bounds = window.bounds();
                let hovered = position.x >= bounds.origin.x
                    && position.y >= bounds.origin.y
                    && position.x <= bounds.origin.x + bounds.size.width
                    && position.y <= bounds.origin.y + bounds.size.height;
                window.update_mouse_state(position, modifiers, hovered);

                let click_count = match mouse.kind {
                    MouseEventKind::Down(button) => {
                        let button = to_mouse_button(button);
                        let now = std::time::Instant::now();
                        let count = next_click_count(
                            *self.last_click.borrow(),
                            button,
                            mouse.column,
                            mouse.row,
                            now,
                        );
                        *self.last_click.borrow_mut() =
                            Some((button, mouse.column, mouse.row, now, count));
                        *self.pending_click_count.borrow_mut() = Some((button, count));
                        count
                    }
                    MouseEventKind::Up(button) => take_pending_click_count(
                        &mut self.pending_click_count.borrow_mut(),
                        to_mouse_button(button),
                    ),
                    _ => 1,
                };
                map_mouse_event(mouse, metrics.cell_w, metrics.cell_h, click_count)
            }
            Event::Resize(cols, rows) => {
                // ratatui 的 Terminal::draw 会自动 autoresize；终端后端没有这层，
                // 必须手动把行列变化同步到帧源、display、窗口和 rgpui 回调，
                // 否则布局用了新尺寸而帧缓冲仍是旧尺寸，右边/下边会被裁掉。
                self.frame_sink.resize(cols, rows);
                let metrics = self.frame_sink.metrics.get();
                let new_size = terminal_size(cols, rows, metrics.cell_w, metrics.cell_h);
                self.display.set_bounds(new_size);
                // 像素尺寸与新探测的 cell 尺寸必须同步写入窗口；裸 resize 会
                // 沿用启动时的 cell_size，使 draw 反推的 cols/rows 与真实网格错位。
                window.apply_terminal_resize(new_size, metrics.cell_w, metrics.cell_h);
                // 换字体/字号会改变字符格尺寸：核心布局量化要跟着换，否则按钮、
                // 菜单项与字符层用的不是同一套格尺寸。
                rgpui::set_tui_cell_size(metrics.cell_w, metrics.cell_h);
                window.dispatch_resize(new_size, 1.0);
                window.schedule_frame();
                None
            }
            _ => None,
        };

        if let Some(input) = event {
            let result = window.dispatch_input(input);
            if ctrl_c && result.propagate {
                self.quit();
            }
            window.schedule_frame();
        }
    }
}

/// `RGPUI_TUI_ALTERNATE=1|true|on` 时进入备用屏。默认留在主屏：本项目的真字符层
/// 依赖终端回滚与选中复制，而备用屏会清空历史。ratatui 默认进备用屏，这里按
/// 本项目定位选择相反的默认，但保留显式开启的能力。
fn use_alternate_screen(setting: Option<&str>) -> bool {
    matches!(
        setting
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("1" | "true" | "on")
    )
}

/// 终端输入模式的 RAII 守卫。构造时开启 raw mode / 鼠标捕获 / bracketed paste /
/// 焦点事件报告，Drop 时按相反顺序还原——即便 panic 或提前 return 也不会把终端
/// 留在 raw mode。焦点事件必须显式开启（`CSI ?1004h`），否则 crossterm 永远收不到
/// `FocusGained` / `FocusLost`，窗口 active 状态与回调链形同虚设。
struct TerminalInput {
    alternate: bool,
}

/// 把开启命令写入任意 writer，便于单测断言实际发出的控制序列。
fn write_input_enable_commands(
    out: &mut impl std::io::Write,
    alternate: bool,
) -> std::io::Result<()> {
    if alternate {
        crossterm::queue!(out, crossterm::terminal::EnterAlternateScreen)?;
    }
    crossterm::queue!(
        out,
        EnableMouseCapture,
        EnableBracketedPaste,
        EnableFocusChange,
        crossterm::cursor::Hide
    )
}

/// 恢复命令顺序与开启时严格相反。
fn write_input_disable_commands(
    out: &mut impl std::io::Write,
    alternate: bool,
) -> std::io::Result<()> {
    crossterm::queue!(
        out,
        crossterm::cursor::Show,
        SetCursorStyle::DefaultUserShape,
        SetAttribute(Attribute::Reset),
        DisableFocusChange,
        DisableBracketedPaste,
        DisableMouseCapture
    )?;
    if alternate {
        crossterm::queue!(out, crossterm::terminal::LeaveAlternateScreen)?;
    } else {
        // 主屏模式退出时清掉整屏 TUI 并回到左上角：否则应用结束后画面残留在
        // 终端里，shell 提示符会直接叠在最后一帧上（备用屏由 Leave 自动恢复原屏）。
        crossterm::queue!(
            out,
            crossterm::terminal::Clear(crossterm::terminal::ClearType::All),
            crossterm::cursor::MoveTo(0, 0)
        )?;
    }
    Ok(())
}

impl TerminalInput {
    fn enable() -> Self {
        let alternate = use_alternate_screen(std::env::var("RGPUI_TUI_ALTERNATE").ok().as_deref());
        let _ = crossterm::terminal::enable_raw_mode();
        crate::terminal::with_stdout_lock(|| {
            let mut stdout = std::io::stdout();
            let _ = write_input_enable_commands(&mut stdout, alternate);
            let _ = std::io::Write::flush(&mut stdout);
        });
        Self { alternate }
    }
}

impl Drop for TerminalInput {
    fn drop(&mut self) {
        crate::terminal::with_stdout_lock(|| {
            let mut stdout = std::io::stdout();
            let _ = write_input_disable_commands(&mut stdout, self.alternate);
            let _ = std::io::Write::flush(&mut stdout);
        });
        let _ = crossterm::terminal::disable_raw_mode();
    }
}

/// 兜底恢复终端：panic 发生时栈展开会走 `TerminalInput::drop`，但 panic hook 先于
/// 栈展开执行，这里无条件发一遍恢复序列（备用屏在未进入时 Leave 也是无害的），
/// 保证异常路径不会被残留的 raw mode / 隐藏光标卡住。
fn install_panic_hook() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            // 刻意不取 stdout 锁：panic 可能正发生在渲染线程持有锁的输出段中，
            // 同步等锁会死锁。异常恢复序列宁可与帧数据交错，也不能卡死进程。
            let mut stdout = std::io::stdout();
            let _ = write_input_disable_commands(&mut stdout, true);
            let _ = std::io::Write::flush(&mut stdout);
            let _ = crossterm::terminal::disable_raw_mode();
            previous(info);
        }));
    });
}

#[derive(Debug)]
struct TuiDisplay {
    bounds: Cell<Bounds<rgpui::Pixels>>,
}

impl TuiDisplay {
    fn new(size: Size<rgpui::Pixels>) -> Self {
        Self {
            bounds: Cell::new(Bounds::from_corners(
                Point::default(),
                Point::new(size.width, size.height),
            )),
        }
    }

    fn set_bounds(&self, size: Size<rgpui::Pixels>) {
        self.bounds.set(Bounds::from_corners(
            Point::default(),
            Point::new(size.width, size.height),
        ));
    }
}

impl PlatformDisplay for TuiDisplay {
    fn id(&self) -> DisplayId {
        DisplayId::new(0)
    }

    fn uuid(&self) -> Result<Uuid> {
        Ok(Uuid::nil())
    }

    fn bounds(&self) -> Bounds<rgpui::Pixels> {
        self.bounds.get()
    }
}

struct TuiKeyboardLayout;

impl PlatformKeyboardLayout for TuiKeyboardLayout {
    fn id(&self) -> &str {
        "tui.keyboard"
    }

    fn name(&self) -> &str {
        "TUI"
    }
}

impl Platform for TuiPlatform {
    fn background_executor(&self) -> BackgroundExecutor {
        self.background_executor.clone()
    }

    fn foreground_executor(&self) -> ForegroundExecutor {
        self.foreground_executor.clone()
    }

    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        self.text_system.clone()
    }

    fn run(&self, on_finish_launching: Box<dyn 'static + FnOnce()>) {
        // raw mode / 鼠标捕获 / bracketed paste 已在 `TuiPlatform::new` 中开启
        // 并由 `_input` 字段持有到进程退出，保证启动期主动探测也在 raw mode 下运行。
        on_finish_launching();
        // 终端没有 WM_PAINT / Wayland frame callback 这类系统帧源，`cx.notify()`
        // 只能把窗口 invalidator 标脏，不会主动请求一帧。平台必须在主循环里
        // 按固定节奏主动 schedule_frame，rgpui 的 frame callback 才会检查
        // invalidator 并重绘。否则动画/定时更新永远停在首帧。
        //
        // 30fps 足够终端交互；终端渲染线程有帧级 diff，静止帧零输出，
        // 所以这里请求帧不会产生实际终端 I/O。
        const FRAME_INTERVAL: Duration = Duration::from_millis(33);
        const MAX_EVENTS_PER_FRAME: usize = 64;
        let mut last_frame = std::time::Instant::now();
        let mut events = Vec::with_capacity(MAX_EVENTS_PER_FRAME);
        while !*self.quit.borrow() {
            // 先排空已到达的输入：连续按键/鼠标移动合并到同一帧，避免每个事件
            // 都触发一次完整 Scene 重建与终端输出，显著降低快速输入时的卡顿。
            events.clear();
            if crossterm::event::poll(Duration::from_millis(8)).unwrap_or(false)
                && let Ok(event) = crossterm::event::read()
            {
                events.push(event);
                while events.len() < MAX_EVENTS_PER_FRAME
                    && crossterm::event::poll(Duration::from_millis(0)).unwrap_or(false)
                    && let Ok(event) = crossterm::event::read()
                {
                    events.push(event);
                }
            }
            for event in events.drain(..) {
                self.dispatch_crossterm_event(event);
            }
            self.pump_foreground();
            let now = std::time::Instant::now();
            if now.duration_since(last_frame) >= FRAME_INTERVAL {
                last_frame = now;
                if let Some(window) = self.active_window.borrow().clone() {
                    window.schedule_frame();
                }
            }
            if !*self.quit.borrow()
                && let Some(window) = self.active_window.borrow().clone()
            {
                window.pump_frame();
            }
        }
        self.drain_quit_callback();
    }

    fn quit(&self) {
        if *self.quit.borrow() {
            return;
        }
        *self.quit.borrow_mut() = true;
        // 只搬运、不在这里调用：上层 `cx.update(|app| app.quit())` 仍持有 App 的
        // 可变借用，同步执行 on_quit 会让 rgpui 的 shutdown 二次借用而 panic。
        if let Some(callback) = self.on_quit_callback.borrow_mut().take() {
            *self.pending_quit_callback.borrow_mut() = Some(callback);
        }
    }

    fn restart(&self, _binary_path: Option<PathBuf>) {}

    fn activate(&self, _ignoring_other_apps: bool) {}

    fn hide(&self) {}

    fn hide_other_apps(&self) {}

    fn unhide_other_apps(&self) {}

    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        vec![self.display.clone()]
    }

    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(self.display.clone())
    }

    fn active_window(&self) -> Option<AnyWindowHandle> {
        self.active_window
            .borrow()
            .as_ref()
            .and_then(|w| w.state().borrow().handle)
    }

    fn open_window(
        &self,
        handle: AnyWindowHandle,
        mut params: WindowParams,
    ) -> Result<Box<dyn rgpui::PlatformWindow>> {
        // 终端窗口尺寸只能由终端行列 × cell 物理尺寸决定。调用方常用
        // `Default::default()`（1024×768），若照搬会让布局超出帧缓冲被裁掉，
        // 表现为标题巨大、卡片只剩一角——这是坐标系错配，不是字体问题。
        params.bounds.origin = Point::default();
        let initial_title = crate::window::initial_window_title(params.titlebar.as_ref());
        let metrics = self.frame_sink.metrics.get();
        let pixel_width = self.frame_sink.pixel_width.get();
        let pixel_height = self.frame_sink.pixel_height.get();
        params.bounds.size = size(
            rgpui::px(pixel_width as f32),
            rgpui::px(pixel_height as f32),
        );
        let terminal = TerminalContext {
            mode: self.frame_sink.mode,
            tx: self.frame_sink.tx.clone(),
            pixel_size: (pixel_width, pixel_height),
            cell_size: (metrics.cell_w, metrics.cell_h),
        };
        let mut window = TuiWindow::new(
            handle,
            params,
            self.display.clone(),
            self.atlas.clone(),
            self.text_system.clone(),
            terminal,
        );
        // 初始标题随窗口打开立即写入终端；后续 set_window_title 会再次更新。
        if let Some(title) = initial_title {
            window.set_title(&title);
        }
        *self.active_window.borrow_mut() = Some(window.clone());
        window.schedule_frame();
        Ok(Box::new(window))
    }

    fn window_appearance(&self) -> WindowAppearance {
        WindowAppearance::Dark
    }

    fn open_url(&self, _url: &str) {}

    fn vibrate(&self, _duration_ms: u64) {}

    fn battery_status(&self) -> BatteryStatus {
        BatteryStatus::unknown()
    }

    fn on_open_urls(&self, _callback: Box<dyn FnMut(Vec<String>)>) {}

    fn register_url_scheme(&self, _url: &str) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }

    fn prompt_for_paths(
        &self,
        _options: PathPromptOptions,
    ) -> futures::channel::oneshot::Receiver<Result<Option<Vec<PickedPath>>>> {
        let (tx, rx) = futures::channel::oneshot::channel();
        tx.send(Ok(None)).ok();
        rx
    }

    fn prompt_for_new_path(
        &self,
        _directory: &Path,
        _suggested_name: Option<&str>,
    ) -> futures::channel::oneshot::Receiver<Result<Option<SavePath>>> {
        let (tx, rx) = futures::channel::oneshot::channel();
        tx.send(Ok(None)).ok();
        rx
    }

    fn can_select_mixed_files_and_dirs(&self) -> bool {
        false
    }

    fn reveal_path(&self, _path: &Path) {}

    fn open_with_system(&self, _path: &Path) {}

    fn list_directory(
        &self,
        path: &Path,
    ) -> futures::channel::oneshot::Receiver<Result<Vec<DirectoryEntry>>> {
        let (tx, rx) = futures::channel::oneshot::channel();
        tx.send(rgpui::local_list_directory(path)).ok();
        rx
    }

    fn read_file(&self, path: &Path) -> futures::channel::oneshot::Receiver<Result<Vec<u8>>> {
        let (tx, rx) = futures::channel::oneshot::channel();
        tx.send(rgpui::local_read_file(path)).ok();
        rx
    }

    fn write_file(
        &self,
        path: &Path,
        contents: Vec<u8>,
    ) -> futures::channel::oneshot::Receiver<Result<()>> {
        let (tx, rx) = futures::channel::oneshot::channel();
        tx.send(rgpui::local_write_file(path, &contents)).ok();
        rx
    }

    fn on_quit(&self, callback: Box<dyn FnMut()>) {
        *self.on_quit_callback.borrow_mut() = Some(callback);
    }

    fn on_reopen(&self, _callback: Box<dyn FnMut()>) {}

    fn set_menus(&self, menus: Vec<Menu>, _keymap: &Keymap) {
        // 终端没有系统菜单栏：存下副本，供应用层标题栏（如 rumark 的 TitleBar）
        // 经 `get_menus` 取走后在窗内渲染。
        *self.menus.borrow_mut() = menus.into_iter().map(|menu| menu.owned()).collect();
    }

    fn get_menus(&self) -> Option<Vec<OwnedMenu>> {
        let menus = self.menus.borrow();
        (!menus.is_empty()).then(|| menus.clone())
    }

    fn set_dock_menu(&self, _menu: Vec<MenuItem>, _keymap: &Keymap) {}

    fn on_app_menu_action(&self, _callback: Box<dyn FnMut(&dyn rgpui::Action)>) {}

    fn on_will_open_app_menu(&self, _callback: Box<dyn FnMut()>) {}

    fn on_validate_app_menu_command(&self, _callback: Box<dyn FnMut(&dyn rgpui::Action) -> bool>) {}

    fn thermal_state(&self) -> ThermalState {
        ThermalState::Nominal
    }

    fn on_thermal_state_change(&self, _callback: Box<dyn FnMut()>) {}

    fn app_path(&self) -> Result<PathBuf> {
        Ok(std::env::current_exe()?)
    }

    fn path_for_auxiliary_executable(&self, _name: &str) -> Result<PathBuf> {
        Ok(std::env::current_exe()?)
    }

    fn set_cursor_style(&self, style: CursorStyle) {
        // 终端没有系统鼠标指针，但 rgpui 会通过这个函数表达「当前在文本输入区」。
        // 映射成 DECSCUSR 文本光标形状：渲染线程平时 Hide，形状在 Show 时生效。
        crate::terminal::with_stdout_lock(|| {
            let _ = crossterm::execute!(std::io::stdout(), cursor_style_sequence(style));
        });
    }

    fn hide_cursor_until_mouse_moves(&self) {
        self.cursor_hidden.set(true);
    }

    fn is_cursor_visible(&self) -> bool {
        !self.cursor_hidden.get()
    }

    fn should_auto_hide_scrollbars(&self) -> bool {
        false
    }

    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        self.clipboard.borrow().clone()
    }

    fn write_to_clipboard(&self, item: ClipboardItem) {
        // 进程内缓存仍供 ctrl-v 合成与 read_from_clipboard 使用；同时通过 OSC 52
        // 写到系统剪贴板，让同一终端里的其它程序也能粘贴。读取方向不支持查询：
        // OSC 52 读取要向终端发查询并等待响应，而 crossterm 的 stdin 轮询已由
        // 主循环占用，外部复制的内容由 bracketed paste 事件回填缓存。
        if let Some(text) = item.entries.iter().find_map(|entry| match entry {
            ClipboardEntry::String(string) => Some(string.text.as_str()),
            _ => None,
        }) {
            let sequence = osc52_sequence(text);
            crate::terminal::with_stdout_lock(|| {
                let mut stdout = std::io::stdout();
                let _ = std::io::Write::write_all(&mut stdout, sequence.as_bytes());
                let _ = std::io::Write::flush(&mut stdout);
            });
        }
        *self.clipboard.borrow_mut() = Some(item);
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn read_from_primary(&self) -> Option<ClipboardItem> {
        None
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn write_to_primary(&self, _item: ClipboardItem) {}

    /// 从 macOS 查找粘贴板读取：终端没有系统查找粘贴板，恒返回 `None`。
    /// 与 iOS / Android 的宿主机桩同一口径；TUI 的 OSC 52 只覆盖普通剪贴板。
    #[cfg(target_os = "macos")]
    fn read_from_find_pasteboard(&self) -> Option<ClipboardItem> {
        None
    }

    /// 写入 macOS 查找粘贴板：终端没有系统查找粘贴板，空操作。
    #[cfg(target_os = "macos")]
    fn write_to_find_pasteboard(&self, _item: ClipboardItem) {}

    fn write_credentials(&self, _url: &str, _username: &str, _password: &[u8]) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }

    fn read_credentials(&self, _url: &str) -> Task<Result<Option<(String, Vec<u8>)>>> {
        Task::ready(Ok(None))
    }

    fn delete_credentials(&self, _url: &str) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }

    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        Box::new(TuiKeyboardLayout)
    }

    fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper> {
        Rc::new(DummyKeyboardMapper)
    }

    fn on_keyboard_layout_change(&self, _callback: Box<dyn FnMut()>) {}
}

/// 从键盘/鼠标事件派生修饰键变更事件；集合未变化时返回 None。
fn modifiers_changed_event(
    previous: rgpui::Modifiers,
    modifiers: rgpui::Modifiers,
) -> Option<rgpui::ModifiersChangedEvent> {
    (previous != modifiers).then(|| rgpui::ModifiersChangedEvent {
        modifiers,
        capslock: rgpui::Capslock::default(),
    })
}

/// 终端焦点事件 → 窗口 active 状态。
fn focus_active(event: &Event) -> Option<bool> {
    match event {
        Event::FocusGained => Some(true),
        Event::FocusLost => Some(false),
        _ => None,
    }
}

/// Ctrl+C：TUI 的通用退出兜底。只认 Press，避免 Release 也触发一次。
fn is_ctrl_c(key: &KeyEvent) -> bool {
    key.kind == KeyEventKind::Press
        && key.code == KeyCode::Char('c')
        && key.modifiers.contains(KeyModifiers::CONTROL)
}

/// 粘贴用的合成按键：rgpui 输入框把 ctrl-v 绑定到 Paste action。
fn paste_keystroke() -> Keystroke {
    Keystroke::parse("ctrl-v").unwrap_or_else(|_| Keystroke {
        key: "v".into(),
        modifiers: rgpui::Modifiers {
            control: true,
            ..Default::default()
        },
        ..Default::default()
    })
}

/// OSC 52 剪贴板写入序列：`ESC ] 52 ; c ; <base64> BEL`。
///
/// 终端对长文本的支持不一，但短文本（ rgpui 输入框的典型粘贴内容）覆盖良好。
/// 抽成纯函数便于断言编码与边界字符。
fn osc52_sequence(text: &str) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
    format!("\x1b]52;c;{encoded}\x07")
}

/// rgpui 鼠标光标样式 → 终端 DECSCUSR 文本光标形状。
///
/// 终端不支持位图鼠标指针，只能近似映射到文本光标形状：`IBeam`（文本输入）
/// 对应竖条，手型/十字对应方块，缩放类对应下划线，其余恢复默认形状。
fn cursor_style_sequence(style: CursorStyle) -> SetCursorStyle {
    match style {
        CursorStyle::IBeam
        | CursorStyle::IBeamCursorForVerticalLayout
        | CursorStyle::DragLink
        | CursorStyle::DragCopy => SetCursorStyle::BlinkingBar,
        CursorStyle::Crosshair
        | CursorStyle::ClosedHand
        | CursorStyle::OpenHand
        | CursorStyle::PointingHand
        | CursorStyle::ContextualMenu
        | CursorStyle::OperationNotAllowed => SetCursorStyle::BlinkingBlock,
        CursorStyle::ResizeLeft
        | CursorStyle::ResizeRight
        | CursorStyle::ResizeLeftRight
        | CursorStyle::ResizeUp
        | CursorStyle::ResizeDown
        | CursorStyle::ResizeUpDown
        | CursorStyle::ResizeUpLeftDownRight
        | CursorStyle::ResizeUpRightDownLeft
        | CursorStyle::ResizeColumn
        | CursorStyle::ResizeRow => SetCursorStyle::BlinkingUnderScore,
        CursorStyle::Arrow => SetCursorStyle::DefaultUserShape,
    }
}

/// 终端行列 × 字符格像素尺寸 → rgpui 逻辑尺寸。
///
/// 提取成纯函数，让 resize 事件与窗口创建共用同一套换算，便于单测。
fn terminal_size(cols: u16, rows: u16, cell_w: usize, cell_h: usize) -> Size<rgpui::Pixels> {
    size(
        rgpui::px(cols as f32 * cell_w.max(1) as f32),
        rgpui::px(rows as f32 * cell_h.max(1) as f32),
    )
}

/// crossterm 修饰键 → rgpui `Modifiers`。按键与鼠标共用。
fn to_modifiers(mods: KeyModifiers) -> rgpui::Modifiers {
    rgpui::Modifiers {
        control: mods.contains(KeyModifiers::CONTROL),
        alt: mods.contains(KeyModifiers::ALT),
        shift: mods.contains(KeyModifiers::SHIFT),
        platform: mods.contains(KeyModifiers::SUPER),
        function: false,
    }
}

fn to_mouse_button(button: MouseButton) -> rgpui::MouseButton {
    match button {
        MouseButton::Left => rgpui::MouseButton::Left,
        MouseButton::Right => rgpui::MouseButton::Right,
        MouseButton::Middle => rgpui::MouseButton::Middle,
    }
}

/// crossterm 不提供 `click_count`，按「同一按键、同一格附近、500ms 内」派生
/// 双击/三击。终端没有子格精度，位置容差取 1 字符格。
fn next_click_count(
    previous: Option<LastClick>,
    button: rgpui::MouseButton,
    col: u16,
    row: u16,
    now: std::time::Instant,
) -> usize {
    match previous {
        Some((prev_button, prev_col, prev_row, at, count))
            if prev_button == button
                && prev_col.abs_diff(col) <= 1
                && prev_row.abs_diff(row) <= 1
                && now.duration_since(at) <= Duration::from_millis(500) =>
        {
            count.saturating_add(1).min(3)
        }
        _ => 1,
    }
}

/// 取出与本次释放匹配的按下点击计数；没有对应按下或按键不同时退回 1。
fn take_pending_click_count(
    pending: &mut Option<(rgpui::MouseButton, usize)>,
    button: rgpui::MouseButton,
) -> usize {
    match pending {
        Some((pending_button, count)) if *pending_button == button => {
            let count = *count;
            *pending = None;
            count
        }
        _ => 1,
    }
}

/// 终端鼠标事件只给字符格坐标；映射到该格中心，命中的才是屏幕上看到的
/// 那个字符/控件。取格左上角会让宽高不足一格的控件（如标签关闭按钮、对话框
/// 按钮）在格边缘处漏点。
fn mouse_cell_position(
    column: u16,
    row: u16,
    cell_w: usize,
    cell_h: usize,
) -> Point<rgpui::Pixels> {
    let cell_w = cell_w.max(1) as f32;
    let cell_h = cell_h.max(1) as f32;
    Point::new(
        rgpui::px((column as f32 + 0.5) * cell_w),
        rgpui::px((row as f32 + 0.5) * cell_h),
    )
}

/// 把 crossterm 鼠标事件映射为 rgpui `PlatformInput`。
///
/// 纯函数：坐标换算只依赖 cell 尺寸，便于单测；返回 None 表示终端修饰键组合
/// 无法映射到 rgpui（如仅 SUPER 的拖拽，rgpui 不关心）。
fn map_mouse_event(
    mouse: MouseEvent,
    cell_w: usize,
    cell_h: usize,
    click_count: usize,
) -> Option<rgpui::PlatformInput> {
    use rgpui::PlatformInput;

    let position = mouse_cell_position(mouse.column, mouse.row, cell_w, cell_h);
    let modifiers = to_modifiers(mouse.modifiers);
    // 滚轮方向与桌面平台/Viewport 一致：向上、向左为正（滚动内容向下/向右）。
    // Shift + 竖向滚轮转成横向滚动，对齐 X11 `make_scroll_wheel_event` 与 Windows 的处理。
    let scroll = |x: f32, y: f32| {
        let (dx, dy) = if modifiers.shift && y != 0.0 {
            (y, 0.0)
        } else {
            (x, y)
        };
        Some(PlatformInput::ScrollWheel(rgpui::ScrollWheelEvent {
            position,
            delta: ScrollDelta::Lines(Point::new(dx, dy)),
            modifiers,
            touch_phase: TouchPhase::default(),
        }))
    };

    match mouse.kind {
        MouseEventKind::Down(b) => Some(PlatformInput::MouseDown(rgpui::MouseDownEvent {
            button: to_mouse_button(b),
            position,
            modifiers,
            click_count,
            first_mouse: false,
        })),
        MouseEventKind::Up(b) => Some(PlatformInput::MouseUp(rgpui::MouseUpEvent {
            button: to_mouse_button(b),
            position,
            modifiers,
            click_count,
        })),
        MouseEventKind::Drag(b) => Some(PlatformInput::MouseMove(rgpui::MouseMoveEvent {
            position,
            pressed_button: Some(to_mouse_button(b)),
            modifiers,
        })),
        MouseEventKind::Moved => Some(PlatformInput::MouseMove(rgpui::MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers,
        })),
        MouseEventKind::ScrollUp => scroll(0.0, 3.0),
        MouseEventKind::ScrollDown => scroll(0.0, -3.0),
        MouseEventKind::ScrollLeft => scroll(3.0, 0.0),
        MouseEventKind::ScrollRight => scroll(-3.0, 0.0),
    }
}

/// `BackTab`（Shift+Tab）在 crossterm 里是独立 KeyCode，但 rgpui 用 `shift-tab`
/// 表达；修饰键也要显式补 shift，否则 parse 出的 shift 会被 `to_modifiers` 覆盖。
fn key_modifiers(key: &KeyEvent) -> rgpui::Modifiers {
    let mut modifiers = to_modifiers(key.modifiers);
    if key.code == KeyCode::BackTab {
        modifiers.shift = true;
    }
    modifiers
}

/// crossterm 按键 → `Keystroke::parse` 可识别的字符串。空串表示终端没有对应
/// 的 rgpui 按键语义（如媒体键、锁键），上层会跳过。
/// 由 crossterm 按键构造 Keystroke，并按核心 `dispatch_keystroke` 的口径补齐 `key_char`。
///
/// 文本输入由平台窗口在按键未被绑定消费后交给输入处理器（见
/// [`crate::window::TuiWindow::dispatch_input`]）；`Keystroke::parse` 本身只填 key 与
/// modifiers，不填 key_char，漏掉这步会导致所有可打印按键都不产生文本。
fn keystroke_from_key_event(key: &KeyEvent) -> Keystroke {
    let key_str = key_event_to_str(key);
    let mut keystroke = Keystroke::parse(&key_str).unwrap_or_else(|_| Keystroke {
        key: key_str,
        ..Default::default()
    });
    // parse 已解析 ctrl-/alt-/shift- 前缀，这里覆盖确保 SUPER 等也带上。
    keystroke.modifiers = key_modifiers(key);
    keystroke.with_simulated_ime()
}

fn key_event_to_str(key: &KeyEvent) -> String {
    let mut mods = String::new();
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        mods.push_str("ctrl-");
    }
    if key.modifiers.contains(KeyModifiers::ALT) {
        mods.push_str("alt-");
    }
    if key.modifiers.contains(KeyModifiers::SHIFT) || key.code == KeyCode::BackTab {
        mods.push_str("shift-");
    }
    let base = match key.code {
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Enter => "enter".into(),
        KeyCode::Backspace => "backspace".into(),
        KeyCode::Esc => "escape".into(),
        KeyCode::Tab | KeyCode::BackTab => "tab".into(),
        KeyCode::Left => "left".into(),
        KeyCode::Right => "right".into(),
        KeyCode::Up => "up".into(),
        KeyCode::Down => "down".into(),
        KeyCode::Home => "home".into(),
        KeyCode::End => "end".into(),
        KeyCode::PageUp => "pageup".into(),
        KeyCode::PageDown => "pagedown".into(),
        KeyCode::Insert => "insert".into(),
        KeyCode::Delete => "delete".into(),
        KeyCode::F(n) => format!("f{n}"),
        // 锁键 / 媒体键 / 组合键在 rgpui Keystroke 中没有对应语义。
        _ => String::new(),
    };
    if base.is_empty() {
        base
    } else {
        format!("{mods}{base}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rgpui::PlatformInput;

    fn mouse(kind: MouseEventKind, col: u16, row: u16, mods: KeyModifiers) -> MouseEvent {
        MouseEvent {
            kind,
            column: col,
            row,
            modifiers: mods,
        }
    }

    #[test]
    fn mouse_position_uses_physical_cell_size() {
        let input = map_mouse_event(
            mouse(
                MouseEventKind::Down(MouseButton::Left),
                7,
                3,
                KeyModifiers::NONE,
            ),
            10,
            20,
            1,
        );
        let Some(PlatformInput::MouseDown(event)) = input else {
            panic!("应为 MouseDown");
        };
        // 取所在字符格中心，避免格左上角落在控件命中区之外。
        assert_eq!(event.position.x.as_f32(), 75.0);
        assert_eq!(event.position.y.as_f32(), 70.0);
        assert_eq!(event.button, rgpui::MouseButton::Left);
        assert_eq!(event.click_count, 1);
    }

    #[test]
    fn mouse_up_drag_and_move_are_distinguishable() {
        let up = map_mouse_event(
            mouse(
                MouseEventKind::Up(MouseButton::Left),
                1,
                1,
                KeyModifiers::NONE,
            ),
            10,
            20,
            1,
        );
        assert!(matches!(up, Some(PlatformInput::MouseUp(_))));

        let drag = map_mouse_event(
            mouse(
                MouseEventKind::Drag(MouseButton::Left),
                2,
                2,
                KeyModifiers::NONE,
            ),
            10,
            20,
            1,
        );
        let Some(PlatformInput::MouseMove(event)) = drag else {
            panic!("拖拽应为 MouseMove");
        };
        assert_eq!(event.pressed_button, Some(rgpui::MouseButton::Left));

        let moved = map_mouse_event(
            mouse(MouseEventKind::Moved, 3, 3, KeyModifiers::NONE),
            10,
            20,
            1,
        );
        let Some(PlatformInput::MouseMove(event)) = moved else {
            panic!("移动应为 MouseMove");
        };
        assert_eq!(event.pressed_button, None);
    }

    #[test]
    fn scroll_direction_and_modifiers_map_correctly() {
        // 向上/向左为正，与桌面平台（X11/Windows）和 Viewport 的约定一致。
        let down = map_mouse_event(
            mouse(MouseEventKind::ScrollDown, 0, 0, KeyModifiers::NONE),
            10,
            20,
            1,
        );
        let Some(PlatformInput::ScrollWheel(event)) = down else {
            panic!("应为 ScrollWheel");
        };
        assert!(matches!(event.delta, ScrollDelta::Lines(p) if p.y == -3.0));

        let up = map_mouse_event(
            mouse(MouseEventKind::ScrollUp, 0, 0, KeyModifiers::NONE),
            10,
            20,
            1,
        );
        assert!(
            matches!(up, Some(PlatformInput::ScrollWheel(e)) if matches!(e.delta, ScrollDelta::Lines(p) if p.y == 3.0))
        );

        // Shift + 竖向滚轮转成横向滚动，与 X11/Windows 平台一致。
        let shift_up = map_mouse_event(
            mouse(MouseEventKind::ScrollUp, 0, 0, KeyModifiers::SHIFT),
            10,
            20,
            1,
        );
        let Some(PlatformInput::ScrollWheel(event)) = shift_up else {
            panic!("应为 ScrollWheel");
        };
        assert!(event.modifiers.shift);
        assert!(matches!(event.delta, ScrollDelta::Lines(p) if p.x == 3.0 && p.y == 0.0));

        let left = map_mouse_event(
            mouse(MouseEventKind::ScrollLeft, 0, 0, KeyModifiers::NONE),
            10,
            20,
            1,
        );
        assert!(
            matches!(left, Some(PlatformInput::ScrollWheel(e)) if matches!(e.delta, ScrollDelta::Lines(p) if p.x == 3.0))
        );
    }

    #[test]
    fn ctrl_c_only_quits_on_press() {
        let press = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(is_ctrl_c(&press));

        let plain = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE);
        assert!(!is_ctrl_c(&plain));

        let mut release = press;
        release.kind = KeyEventKind::Release;
        assert!(!is_ctrl_c(&release));
    }

    /// 可打印按键必须带 key_char，平台窗口才能把文本送进输入处理器；
    /// 带 ctrl/alt 等修饰键的快捷键不得产生文本。
    #[test]
    fn printable_key_events_populate_key_char() {
        let letter =
            keystroke_from_key_event(&KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        assert_eq!(letter.key, "a");
        assert_eq!(letter.key_char.as_deref(), Some("a"));

        let upper =
            keystroke_from_key_event(&KeyEvent::new(KeyCode::Char('A'), KeyModifiers::SHIFT));
        assert_eq!(upper.key_char.as_deref(), Some("A"));

        let space =
            keystroke_from_key_event(&KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
        assert_eq!(space.key_char.as_deref(), Some(" "));

        let cjk = keystroke_from_key_event(&KeyEvent::new(KeyCode::Char('中'), KeyModifiers::NONE));
        assert_eq!(cjk.key_char.as_deref(), Some("中"));

        let ctrl =
            keystroke_from_key_event(&KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert!(ctrl.key_char.is_none());
    }

    #[test]
    fn focus_events_map_to_window_active_state() {
        assert_eq!(focus_active(&Event::FocusGained), Some(true));
        assert_eq!(focus_active(&Event::FocusLost), Some(false));
        assert_eq!(focus_active(&Event::Resize(80, 24)), None);
    }

    #[test]
    fn paste_keystroke_is_ctrl_v() {
        let keystroke = paste_keystroke();
        assert_eq!(keystroke.key, "v");
        assert!(keystroke.modifiers.control);
        assert!(!keystroke.modifiers.alt);
    }

    #[test]
    fn terminal_size_tracks_columns_and_rows() {
        let initial = terminal_size(80, 24, 10, 20);
        assert_eq!(initial.width.as_f32(), 800.0);
        assert_eq!(initial.height.as_f32(), 480.0);

        let resized = terminal_size(120, 40, 10, 20);
        assert_eq!(resized.width.as_f32(), 1200.0);
        assert_eq!(resized.height.as_f32(), 800.0);
    }

    #[test]
    fn display_bounds_follow_terminal_resize() {
        let display = TuiDisplay::new(terminal_size(80, 24, 10, 20));
        assert_eq!(display.bounds().size.width.as_f32(), 800.0);

        display.set_bounds(terminal_size(100, 30, 10, 20));
        assert_eq!(display.bounds().size.width.as_f32(), 1000.0);
        assert_eq!(display.bounds().size.height.as_f32(), 600.0);
        assert_eq!(display.bounds().origin, Point::default());
    }

    #[test]
    fn input_modes_are_enabled_and_restored_symmetrically() {
        let mut enabled = Vec::new();
        write_input_enable_commands(&mut enabled, false).unwrap();
        let enabled = String::from_utf8(enabled).unwrap();
        assert!(enabled.contains("\x1b[?1004h"), "必须开启焦点事件报告");
        assert!(enabled.contains("\x1b[?2004h"), "必须开启 bracketed paste");
        // crossterm 在 Windows 上用 Win32 控制台 API 处理鼠标/光标，不写 ANSI 序列。
        #[cfg(not(windows))]
        {
            assert!(enabled.contains("\x1b[?1000h"), "必须开启鼠标捕获");
            assert!(enabled.contains("\x1b[?25l"), "必须隐藏终端光标");
        }

        let mut disabled = Vec::new();
        write_input_disable_commands(&mut disabled, false).unwrap();
        let disabled = String::from_utf8(disabled).unwrap();
        assert!(disabled.contains("\x1b[?1004l"), "必须关闭焦点事件报告");
        assert!(disabled.contains("\x1b[?2004l"));
        assert!(disabled.contains("\x1b[0 q"), "退出必须恢复默认光标形状");
        assert!(disabled.contains("\x1b[0m"), "退出必须复位 SGR 颜色与样式");
        #[cfg(not(windows))]
        {
            assert!(disabled.contains("\x1b[?1000l"));
            assert!(disabled.contains("\x1b[?25h"), "退出必须恢复光标");

            // 恢复顺序与开启顺序相反：Show 先于其它 disable 命令。
            let show = disabled.find("\x1b[?25h").unwrap();
            let focus_off = disabled.find("\x1b[?1004l").unwrap();
            assert!(show < focus_off);
            // 主屏退出必须清屏并把光标移回左上角，避免残影与 shell 提示符重叠。
            assert!(disabled.contains("\x1b[2J"), "主屏退出必须清屏");
            assert!(disabled.contains("\x1b[1;1H"), "主屏退出必须光标归位");
        }
    }

    #[test]
    fn mouse_up_carries_down_click_count() {
        let mut pending = Some((rgpui::MouseButton::Left, 2));
        assert_eq!(
            take_pending_click_count(&mut pending, rgpui::MouseButton::Right),
            1
        );
        assert_eq!(pending, Some((rgpui::MouseButton::Left, 2)));
        assert_eq!(
            take_pending_click_count(&mut pending, rgpui::MouseButton::Left),
            2
        );
        assert_eq!(pending, None);
        assert_eq!(
            take_pending_click_count(&mut pending, rgpui::MouseButton::Left),
            1
        );

        let up = map_mouse_event(
            mouse(
                MouseEventKind::Up(MouseButton::Left),
                5,
                5,
                KeyModifiers::NONE,
            ),
            10,
            20,
            2,
        );
        assert!(
            matches!(up, Some(PlatformInput::MouseUp(event)) if event.click_count == 2),
            "MouseUp 必须携带按下时的双击计数"
        );
    }

    #[test]
    fn click_count_tracks_double_and_triple_clicks() {
        let now = std::time::Instant::now();
        let first = next_click_count(None, rgpui::MouseButton::Left, 5, 5, now);
        assert_eq!(first, 1);
        let second = next_click_count(
            Some((rgpui::MouseButton::Left, 5, 5, now, first)),
            rgpui::MouseButton::Left,
            5,
            5,
            now + Duration::from_millis(120),
        );
        assert_eq!(second, 2);
        let third = next_click_count(
            Some((rgpui::MouseButton::Left, 5, 5, now, second)),
            rgpui::MouseButton::Left,
            6,
            5,
            now + Duration::from_millis(240),
        );
        assert_eq!(third, 3);
        assert_eq!(
            next_click_count(
                Some((rgpui::MouseButton::Left, 5, 5, now, third)),
                rgpui::MouseButton::Left,
                5,
                5,
                now + Duration::from_millis(360),
            ),
            3,
            "三击后保持上限"
        );
        assert_eq!(
            next_click_count(
                Some((rgpui::MouseButton::Left, 5, 5, now, first)),
                rgpui::MouseButton::Right,
                5,
                5,
                now + Duration::from_millis(100),
            ),
            1,
            "换键重置"
        );
        assert_eq!(
            next_click_count(
                Some((rgpui::MouseButton::Left, 5, 5, now, first)),
                rgpui::MouseButton::Left,
                5,
                5,
                now + Duration::from_millis(600),
            ),
            1,
            "超时重置"
        );
    }

    #[test]
    fn quit_notifies_application_exactly_once() {
        use std::cell::Cell;
        let platform = TuiPlatform::new(80, 24);
        let count = Rc::new(Cell::new(0));
        let observed = count.clone();
        platform.on_quit(Box::new(move || observed.set(observed.get() + 1)));
        platform.quit();
        platform.quit();
        assert_eq!(count.get(), 0, "回调必须延迟到主循环退出后");
        platform.drain_quit_callback();
        platform.drain_quit_callback();
        assert_eq!(count.get(), 1);
    }

    #[test]
    fn window_title_sequence_filters_control_characters() {
        assert_eq!(
            crate::window::osc_title_sequence("rgpui-tui"),
            "\x1b]0;rgpui-tui\x07"
        );
        assert_eq!(
            crate::window::osc_title_sequence("a\x07b\nc"),
            "\x1b]0;abc\x07"
        );
    }

    #[test]
    fn osc52_encodes_clipboard_text() {
        assert_eq!(osc52_sequence("hello"), "\x1b]52;c;aGVsbG8=\x07");
        assert_eq!(osc52_sequence("中"), "\x1b]52;c;5Lit\x07");
        assert_eq!(osc52_sequence(""), "\x1b]52;c;\x07");
    }

    #[test]
    fn alternate_screen_is_opt_in_and_restored() {
        assert!(use_alternate_screen(Some("1")));
        assert!(use_alternate_screen(Some(" TRUE ")));
        assert!(use_alternate_screen(Some("on")));
        assert!(!use_alternate_screen(None));
        assert!(!use_alternate_screen(Some("0")));

        let mut enabled = Vec::new();
        write_input_enable_commands(&mut enabled, true).unwrap();
        let mut disabled = Vec::new();
        write_input_disable_commands(&mut disabled, true).unwrap();
        // Windows 上 crossterm 用 Win32 控制台 API 切换缓冲，不写 ANSI 序列。
        #[cfg(not(windows))]
        {
            assert!(String::from_utf8_lossy(&enabled).contains("\x1b[?1049h"));
            assert!(String::from_utf8_lossy(&disabled).contains("\x1b[?1049l"));
            // 备用屏离开时会恢复原主屏，不能再清屏。
            assert!(
                !String::from_utf8_lossy(&disabled).contains("\x1b[2J"),
                "备用屏退出不应清掉恢复后的主屏"
            );
        }
    }

    #[test]
    fn cursor_styles_map_to_terminal_shapes() {
        assert_eq!(
            cursor_style_sequence(CursorStyle::Arrow).to_string(),
            "\x1b[0 q"
        );
        assert_eq!(
            cursor_style_sequence(CursorStyle::IBeam).to_string(),
            "\x1b[5 q"
        );
        assert_eq!(
            cursor_style_sequence(CursorStyle::PointingHand).to_string(),
            "\x1b[1 q"
        );
        assert_eq!(
            cursor_style_sequence(CursorStyle::ResizeLeft).to_string(),
            "\x1b[3 q"
        );
    }

    #[test]
    fn special_keys_are_mapped_to_rgpui_keystrokes() {
        for (code, expected) in [
            (KeyCode::Home, "home"),
            (KeyCode::End, "end"),
            (KeyCode::PageUp, "pageup"),
            (KeyCode::PageDown, "pagedown"),
            (KeyCode::Insert, "insert"),
        ] {
            let key = KeyEvent::new(code, KeyModifiers::NONE);
            assert_eq!(key_event_to_str(&key), expected);
            assert!(Keystroke::parse(expected).is_ok());
        }

        let backtab = KeyEvent::new(KeyCode::BackTab, KeyModifiers::NONE);
        assert_eq!(key_event_to_str(&backtab), "shift-tab");
        assert!(key_modifiers(&backtab).shift);

        let unsupported = KeyEvent::new(KeyCode::CapsLock, KeyModifiers::NONE);
        assert_eq!(key_event_to_str(&unsupported), "");
    }

    #[test]
    fn modifier_changes_emit_single_event_with_new_state() {
        let none = rgpui::Modifiers::default();
        assert!(modifiers_changed_event(none, none).is_none());

        let ctrl = rgpui::Modifiers {
            control: true,
            ..Default::default()
        };
        let event = modifiers_changed_event(none, ctrl).expect("应按变化产生事件");
        assert!(event.modifiers.control);
        assert!(!event.modifiers.shift);
        assert_eq!(event.capslock, rgpui::Capslock::default());

        let event = modifiers_changed_event(ctrl, none).expect("释放 Ctrl 也应产生事件");
        assert!(!event.modifiers.control);
    }
}
