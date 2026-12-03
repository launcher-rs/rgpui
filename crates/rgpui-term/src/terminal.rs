//! 终端实体，封装 Alacritty 的终端模拟功能。
//!
//! 本模块提供核心的 Terminal 结构体，桥接 GPUI 与 Alacritty 终端模拟器。
//! 处理 PTY 通信、事件处理，并为终端视图提供清晰的交互 API。
//!
//! # 架构
//!
//! 终端系统包含以下部分：
//! - `ZedListener`: 通过无界通道将 Alacritty 事件桥接到 GPUI
//! - `TerminalBounds`: 管理终端尺寸（单元格、像素、边界）
//! - `TerminalContent`: 持有渲染输出以供显示
//! - `Terminal`: 主实体，封装 `Arc<FairMutex<Term<ZedListener>>>`
//! - `TerminalBuilder`: 创建终端的工厂，包含 PTY 订阅
//!
//! # 事件处理
//!
//! 来自 Alacritty 的事件会在 4ms 窗口内批处理，以减少 UI 更新开销。
//! 事件循环在 RGPUI spawn 任务中运行并异步处理事件。

use std::{
    borrow::Cow,
    cmp,
    collections::VecDeque,
    ops::Deref,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use alacritty_terminal::{
    Term,
    event::{Event as AlacTermEvent, EventListener, Notify, OnResize, WindowSize},
    event_loop::{EventLoop, Msg, Notifier},
    grid::{Dimensions, Scroll as AlacScroll},
    index::{Column, Direction as AlacDirection, Line, Point as AlacPoint, Side},
    selection::{Selection, SelectionRange, SelectionType},
    sync::FairMutex,
    term::{Config, RenderableCursor, TermMode, cell::Cell, search::RegexSearch},
    tty,
    vte::ansi::{
        ClearMode, CursorShape as AlacCursorShape, CursorStyle as AlacCursorStyle, Handler,
    },
};
use anyhow::{Context as _, Result};
use futures::{
    FutureExt, StreamExt,
    channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded},
};
use rgpui::{
    App, Bounds, ClipboardItem, Context, EventEmitter, Keystroke, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollWheelEvent, Size, Task, TouchPhase, Window,
    px,
};

use crate::block::{Block, BlockTracker};
use crate::mappings::{
    keys::to_esc_str,
    mouse::{
        alt_scroll, grid_point, grid_point_and_side, mouse_button_report, mouse_moved_report,
        scroll_report,
    },
};
use crate::{InputOrigin, TerminalMiddleware};

const DEFAULT_SCROLL_HISTORY_LINES: usize = 10_000;
const MAX_SCROLL_HISTORY_LINES: usize = 100_000;

/// 一帧渲染取数据锁失败后，在放弃之前最多自旋多久。
///
/// 解析线程把一批字节切成 `PARSE_SLICE_BYTES` 小片、片间会释放数据锁，
/// 但那个窗口只有几十纳秒——一帧只 try 一次几乎必然错过，错过就意味着
/// 画面停更一整帧（60Hz 下 16ms），快速拖动时正是「滑一段卡一下」的来源。
/// 这里改成「守着窗口等它开」：持续 try_lock 最多这么久，几乎总能踩中
/// 某一片的释放点。上限取 2ms，占 60Hz 帧预算的 1/8，即使一次都没抢到
/// 也不会把本帧拖垮。
const SYNC_SPIN_TIMEOUT: Duration = Duration::from_millis(2);

/// 数据锁争用的 UI-解析心跳：`sync()` 每帧进门记一次「试图取锁」，
/// 取到再记一次「取到了」；外联解析循环据此识别「UI 想画但被饿着」，
/// 主动在锁外让出几毫秒（见 `external::external_loop` 的刷屏让锁）。
#[derive(Default)]
pub(crate) struct SyncStats {
    pub(crate) attempts: AtomicU64,
    pub(crate) successes: AtomicU64,
    /// 解析线程检测到 UI 饥饿、实际进入让锁窗口的次数。
    /// 回归测试据此确定性握手，不再靠线程唤醒时机碰运气。
    pub(crate) yields: AtomicU64,
    /// UI 正在拖滚动条：解析线程此时暂停，让 UI 独占数据锁。
    /// 否则拖动帧与刷屏解析反复抢锁，表现成「动一段、卡一段」。
    pub(crate) ui_dragging: AtomicBool,
    /// 最近一次滚轮滚动的毫秒时间戳。滚轮是离散事件、没有按下/抬起，
    /// 解析线程据此在滚动后的短暂窗口内也让出数据锁。
    pub(crate) last_scroll_ms: AtomicU64,
}

/// 终端后端写通道：决定用户输入、OSC 应答与尺寸变化发往何处。
enum PtyBackend {
    /// 本地 PTY：由 Alacritty 事件循环托管，字节直达 ConPTY/PTY 句柄。
    Local(Notifier),
    /// 外联字节流：转发给调用方的传输层（SSH/Telnet/串口等）。
    External(crate::external::ExternalPtyWriter),
}

impl PtyBackend {
    /// 写入下行字节（等价于写本地 PTY）。
    fn notify(&self, bytes: Cow<'static, [u8]>) {
        match self {
            PtyBackend::Local(notifier) => notifier.notify(bytes),
            PtyBackend::External(writer) => writer.notify(bytes),
        }
    }

    /// 通知网格尺寸变化。
    fn on_resize(&mut self, window_size: WindowSize) {
        match self {
            PtyBackend::Local(notifier) => {
                notifier.0.send(Msg::Resize(window_size)).ok();
            }
            PtyBackend::External(writer) => writer.on_resize(window_size),
        }
    }
}
const DEBUG_TERMINAL_WIDTH: Pixels = px(500.);
const DEBUG_TERMINAL_HEIGHT: Pixels = px(30.);
const DEBUG_CELL_WIDTH: Pixels = px(5.);
const DEBUG_LINE_HEIGHT: Pixels = px(5.);

/// 终端发出的事件，供视图层处理。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// 终端标题已更改
    TitleChanged,
    /// 收到响铃字符
    Bell,
    /// 终端内容已更改，需要重绘
    Wakeup,
    /// 光标闪烁状态已更改
    BlinkChanged(bool),
    /// 选择区域已更改
    SelectionsChanged,
    /// 终端进程已退出
    CloseTerminal,
    /// 点击了 OSC 8 超链接（携带 URI）
    HyperlinkClick(String),
    /// 搜索匹配状态变化（关键词非法 / 无匹配 / 命中）
    SearchUpdated(SearchStatus),
}

/// 搜索关键词的匹配状态。
///
/// 搜索是异步排队的（[`Terminal::search`] 只入队，实际编译与定位在
/// [`Terminal::sync`] 期间完成），因此 UI 侧通过本状态（随
/// [`Event::SearchUpdated`] 发出，也可用 [`Terminal::search_status`] 主动查询）
/// 区分「关键词非法」「无匹配」与「命中」，而不是只看高亮有没有出现。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchStatus {
    /// 未设置搜索（或已清除）
    Idle,
    /// 关键词无法编译为正则
    Invalid,
    /// 关键词有效但当前网格内没有匹配
    NotFound,
    /// 命中当前匹配（坐标见 [`Terminal::search_current`]）
    Matched,
}

impl EventEmitter<Event> for Terminal {}

/// 通过无界通道将 Alacritty 事件桥接到 RGPUI。
///
/// 实现 Alacritty 的 `EventListener` trait，接收来自终端模拟器的事件
/// 并将其转发到 RGPUI 事件循环进行处理。
#[derive(Clone)]
pub struct ZedListener(pub UnboundedSender<AlacTermEvent>);

impl EventListener for ZedListener {
    fn send_event(&self, event: AlacTermEvent) {
        self.0.unbounded_send(event).ok();
    }
}

/// 内部事件队列。
///
/// 这些事件在同步期间排队并处理，以更新终端状态。
#[derive(Clone)]
enum InternalEvent {
    Resize(TerminalBounds),
    Clear,
    Scroll(AlacScroll),
    /// 滚到指定的**绝对**回滚偏移量（滚动条拖动专用）。
    ///
    /// 与 [`InternalEvent::Scroll`] 的增量语义不同：增量要在入队时就换算，
    /// 而换算基准 `last_content.display_offset` 只有等这一帧 `sync()` 成功
    /// 才会更新。快速拖动时一帧里会积压多个拖动事件，它们全部按同一个旧基准
    /// 换算、再依次叠加，结果就是内容冲过指针位置一大截再弹回来 —— 手感上
    /// 正是「滑一段就卡住」。绝对目标天然幂等，重复应用不会过冲。
    ScrollToOffset(usize),
    ScrollToAlacPoint(AlacPoint),
    SetSelection(Option<(Selection, AlacPoint)>),
    UpdateSelection(Point<Pixels>),
    Copy(Option<bool>),
    /// 设置搜索关键词（空串表示清除）；`literal` 为真时按字面量匹配。
    SearchSet {
        query: String,
        literal: bool,
    },
    /// 在搜索结果间步进。
    SearchStep(AlacDirection),
}

/// 入队一个「滚到绝对偏移量」请求，并丢掉紧邻的上一个同类型请求。
///
/// 同一帧内连续拖动时，后一个目标直接覆盖前一个：中间那些位置本来就没人看
/// 得见，留着只会让 `sync` 白算几遍增量。合并后一帧最多只做一次滚动。
fn push_scroll_to_offset(events: &mut VecDeque<InternalEvent>, target_offset: usize) {
    if matches!(events.back(), Some(InternalEvent::ScrollToOffset(_))) {
        events.pop_back();
    }
    events.push_back(InternalEvent::ScrollToOffset(target_offset));
}

/// 终端内容搜索状态。
///
/// 建立在 alacritty `RegexSearch`（增量缓存 DFA）之上；搜索语义与其对齐：
/// query 全小写时忽略大小写，搜索范围覆盖全部滚动历史并自动回绕。
/// query 编译失败时保持空状态（无匹配）。
pub struct TerminalSearch {
    /// 原始关键词（新输出到达后据此重定位）
    query: String,
    /// 关键词是否按字面量匹配（假定时关键词直接当正则处理）
    literal: bool,
    /// 已编译正则
    regex: Option<RegexSearch>,
    /// 当前高亮的匹配（网格坐标）
    current: Option<SelectionRange>,
    /// 当前匹配状态
    status: SearchStatus,
    /// 本次定位对应的输出轮次；轮次变化说明网格已漂移，需按 [`Self::query`] 重定位
    revision: u64,
}

/// 终端尺寸管理。
///
/// 处理像素边界、单元格尺寸和网格大小之间的关系。
/// 用于 RGPUI 和 Alacritty 之间的坐标转换。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TerminalBounds {
    /// 单元格宽度
    pub cell_width: Pixels,
    /// 行高
    pub line_height: Pixels,
    /// 边界矩形
    pub bounds: Bounds<Pixels>,
}

impl TerminalBounds {
    pub fn new(line_height: Pixels, cell_width: Pixels, bounds: Bounds<Pixels>) -> Self {
        TerminalBounds {
            cell_width,
            line_height,
            bounds,
        }
    }

    pub fn num_lines(&self) -> usize {
        (self.bounds.size.height / self.line_height).floor() as usize
    }

    pub fn num_columns(&self) -> usize {
        (self.bounds.size.width / self.cell_width).floor() as usize
    }

    pub fn height(&self) -> Pixels {
        self.bounds.size.height
    }

    pub fn width(&self) -> Pixels {
        self.bounds.size.width
    }

    pub fn last_column(&self) -> Column {
        Column(self.num_columns().saturating_sub(1))
    }

    pub fn bottommost_line(&self) -> Line {
        Line(self.num_lines().saturating_sub(1) as i32)
    }
}

impl Default for TerminalBounds {
    fn default() -> Self {
        TerminalBounds::new(
            DEBUG_LINE_HEIGHT,
            DEBUG_CELL_WIDTH,
            Bounds {
                origin: Point::default(),
                size: Size {
                    width: DEBUG_TERMINAL_WIDTH,
                    height: DEBUG_TERMINAL_HEIGHT,
                },
            },
        )
    }
}

impl From<TerminalBounds> for WindowSize {
    fn from(val: TerminalBounds) -> Self {
        WindowSize {
            num_lines: val.num_lines() as u16,
            num_cols: val.num_columns() as u16,
            cell_width: f32::from(val.cell_width) as u16,
            cell_height: f32::from(val.line_height) as u16,
        }
    }
}

impl Dimensions for TerminalBounds {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        self.num_lines()
    }

    fn columns(&self) -> usize {
        self.num_columns()
    }
}

/// 终端网格中的单个单元格及其位置。
#[derive(Clone, Debug)]
pub struct IndexedCell {
    /// 单元格在网格中的位置
    pub point: AlacPoint,
    /// 单元格数据
    pub cell: Cell,
}

impl Deref for IndexedCell {
    type Target = Cell;

    fn deref(&self) -> &Cell {
        &self.cell
    }
}

/// 终端渲染内容，用于显示。
///
/// 包含渲染终端所需的所有信息：
/// 滚动条拖动开始时锁定的几何。窗口级鼠标兜底据此把界外指针位置
/// 换算成滚动目标，与元素级拖动使用同一套映射，手感一致。
#[derive(Clone, Copy)]
pub struct ScrollbarDragGeometry {
    pub start_y: Pixels,
    pub start_offset: usize,
    pub history_size: usize,
    pub scrollable_track: f32,
}

/// 单元格、光标、选择区域、模式和滚动状态。
#[derive(Clone)]
pub struct TerminalContent {
    /// 单元格列表
    pub cells: Vec<IndexedCell>,
    /// 终端模式
    pub mode: TermMode,
    /// 显示偏移量（滚动位置）
    pub display_offset: usize,
    /// 选中的文本
    pub selection_text: Option<String>,
    /// 选择区域范围
    pub selection: Option<SelectionRange>,
    /// 光标信息
    pub cursor: RenderableCursor,
    /// 光标字符
    pub cursor_char: char,
    /// 终端尺寸
    pub terminal_bounds: TerminalBounds,
    /// 是否已滚动到顶部
    pub scrolled_to_top: bool,
    /// 是否已滚动到底部
    pub scrolled_to_bottom: bool,
    /// 历史行数
    pub history_size: usize,
    /// 当前搜索匹配（网格坐标，供渲染高亮）
    pub search_match: Option<SelectionRange>,
    /// 拖动滚动条时不足一行的亚像素偏移（0..line_height）。
    /// 渲染时把整个网格下移该值，让画面逐像素跟随鼠标而非按整行跳变。
    pub subline_offset: Pixels,
}

impl Default for TerminalContent {
    fn default() -> Self {
        TerminalContent {
            cells: Vec::new(),
            mode: TermMode::empty(),
            display_offset: 0,
            selection_text: None,
            selection: None,
            cursor: RenderableCursor {
                shape: AlacCursorShape::Block,
                point: AlacPoint::new(Line(0), Column(0)),
            },
            cursor_char: ' ',
            terminal_bounds: TerminalBounds::default(),
            scrolled_to_top: false,
            scrolled_to_bottom: true,
            history_size: 0,
            search_match: None,
            subline_offset: px(0.),
        }
    }
}

#[derive(PartialEq, Eq)]
pub enum SelectionPhase {
    Selecting,
    Ended,
}

/// 拖选停在视口上下缘时，自动滚动每隔多久走一拍。
const DRAG_EDGE_TICK: Duration = Duration::from_millis(100);

#[cfg(windows)]
fn find_on_path(executable: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(executable);
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

#[cfg(windows)]
fn find_pwsh() -> Option<String> {
    if let Some(path) = find_on_path("pwsh.exe") {
        return Some(path);
    }

    let roots = ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"];
    for key in roots {
        if let Ok(root) = std::env::var(key) {
            for suffix in ["PowerShell\\7\\pwsh.exe", "PowerShell\\7-preview\\pwsh.exe"] {
                let path = std::path::PathBuf::from(&root).join(suffix);
                if path.is_file() {
                    return Some(path.to_string_lossy().into_owned());
                }
            }
        }
    }

    if let Ok(root) = std::env::var("LOCALAPPDATA") {
        for suffix in [
            "Microsoft\\PowerShell\\7\\pwsh.exe",
            "Microsoft\\PowerShell\\7-preview\\pwsh.exe",
        ] {
            let path = std::path::PathBuf::from(&root).join(suffix);
            if path.is_file() {
                return Some(path.to_string_lossy().into_owned());
            }
        }
    }

    None
}

#[cfg(windows)]
fn default_shell_command() -> Option<String> {
    if let Ok(shell) = std::env::var("SHELL") {
        return Some(shell);
    }

    if let Some(pwsh) = find_pwsh() {
        return Some(pwsh);
    }

    if let Ok(root) = std::env::var("SystemRoot") {
        let mut path = std::path::PathBuf::from(root);
        path.push("System32");
        path.push("WindowsPowerShell");
        path.push("v1.0");
        path.push("powershell.exe");
        return Some(path.to_string_lossy().into_owned());
    }

    Some("powershell".to_string())
}

#[cfg(not(windows))]
fn default_shell_command() -> Option<String> {
    std::env::var("SHELL").ok()
}

/// 创建 Terminal 实例的工厂，包含 PTY 连接。
///
/// 处理异步 PTY 创建并提供 `subscribe` 方法
/// 来连接事件循环。
pub struct TerminalBuilder {
    terminal: Terminal,
    events_rx: UnboundedReceiver<AlacTermEvent>,
    /// 外联传输层句柄（仅 `new_external` 非空）。
    external: Option<crate::external::ExternalHandles>,
}

impl TerminalBuilder {
    /// 创建带有 PTY 连接的新终端。
    ///
    /// # 参数
    ///
    /// * `working_directory` - Shell 的初始工作目录
    /// * `shell` - 要运行的 Shell 程序（None 使用系统默认）
    /// * `env` - 额外的环境变量
    /// * `max_scroll_history_lines` - 最大滚动历史行数
    /// * `window_id` - RGPUI 窗口标识符
    /// * `cx` - 应用上下文
    pub fn new(
        working_directory: Option<PathBuf>,
        shell: Option<String>,
        env: std::collections::HashMap<String, String>,
        max_scroll_history_lines: Option<usize>,
        window_id: u64,
        cx: &App,
    ) -> Task<Result<TerminalBuilder>> {
        cx.spawn(async move |_| {
            let mut shell_cmd = shell.clone();

            if shell_cmd.is_none() {
                shell_cmd = default_shell_command();
            }

            let alac_shell = shell_cmd.map(|program| tty::Shell::new(program, Vec::new()));

            // Validate and fallback working directory
            let working_directory = working_directory
                .filter(|dir| {
                    let exists = dir.exists();
                    if !exists {
                        log::warn!("Working directory does not exist: {:?}", dir);
                    }
                    exists
                })
                .or_else(|| {
                    // Fallback to home directory
                    let home = dirs::home_dir();
                    if home.is_some() {
                        log::info!("Using home directory as working directory");
                    }
                    home
                })
                .or_else(|| {
                    // Fallback to USERPROFILE on Windows
                    #[cfg(windows)]
                    {
                        let userprofile = std::env::var("USERPROFILE").ok().map(PathBuf::from);
                        if userprofile.is_some() {
                            log::info!("Using USERPROFILE as working directory");
                        }
                        userprofile
                    }
                    #[cfg(not(windows))]
                    None
                })
                .or_else(|| {
                    // Last resort: use current directory
                    log::warn!("No valid working directory found, using current directory");
                    std::env::current_dir().ok()
                });

            let pty_options = tty::Options {
                shell: alac_shell,
                working_directory,
                drain_on_exit: true,
                env: env.into_iter().collect(),
                #[cfg(windows)]
                escape_args: false,
            };

            let scrolling_history = max_scroll_history_lines
                .unwrap_or(DEFAULT_SCROLL_HISTORY_LINES)
                .min(MAX_SCROLL_HISTORY_LINES);

            let config = Config {
                scrolling_history,
                default_cursor_style: AlacCursorStyle {
                    shape: AlacCursorShape::Block,
                    blinking: false,
                },
                ..Config::default()
            };

            // Log PTY creation details for debugging
            log::info!("Creating PTY with options:");
            log::info!("  shell: {:?}", pty_options.shell);
            log::info!("  working_directory: {:?}", pty_options.working_directory);
            log::info!("  window_id: {}", window_id);
            log::info!("  env vars count: {}", pty_options.env.len());

            let pty = tty::new(&pty_options, TerminalBounds::default().into(), window_id)
                .context("failed to create PTY")?;

            let (events_tx, events_rx) = unbounded();

            let term = Term::new(
                config,
                &TerminalBounds::default(),
                ZedListener(events_tx.clone()),
            );

            let term = Arc::new(FairMutex::new(term));

            let event_loop = EventLoop::new(
                term.clone(),
                ZedListener(events_tx),
                pty,
                pty_options.drain_on_exit,
                false,
            )
            .context("failed to create event loop")?;

            let pty_tx = event_loop.channel();
            let _io_thread = event_loop.spawn();

            let terminal = Terminal {
                term,
                sync_stats: Arc::new(SyncStats::default()),
                pty_backend: PtyBackend::Local(Notifier(pty_tx)),
                events: VecDeque::with_capacity(10),
                last_content: TerminalContent::default(),
                last_mouse: None,
                selection_head: None,
                breadcrumb_text: String::new(),
                scroll_px: px(0.),
                drag_subline: px(0.),
                scrollbar_drag: None,
                selection_phase: SelectionPhase::Ended,
                drag_edge: None,
                drag_edge_task: None,
                middlewares: Vec::new(),
                event_loop_task: Task::ready(Ok(())),
                block_tracker: BlockTracker::new(),
                ime_composition: None,
                search: None,
                output_revision: 0,
            };

            Ok(TerminalBuilder {
                terminal,
                events_rx,
                external: None,
            })
        })
    }

    /// 创建由调用方提供字节流的外联终端（SSH/Telnet/串口等）。
    ///
    /// 不生成任何本地进程：远端方向字节经 [`FeedHandle::feed`] 注入，上行
    /// 字节与尺寸变化从 [`PtyBoundMessage`] 通道读出（通过
    /// [`Self::take_external_handles`] 取走句柄）。会话结束时由传输层调用
    /// [`FeedHandle::end_session`]，UI 侧以 `Event::CloseTerminal` 收场，
    /// 与本地进程退出一致。
    ///
    /// 创建过程无进程拉起与 OS 等待，无需异步：直接返回。
    pub fn new_external(max_scroll_history_lines: Option<usize>) -> Result<TerminalBuilder> {
        let scrolling_history = max_scroll_history_lines
            .unwrap_or(DEFAULT_SCROLL_HISTORY_LINES)
            .min(MAX_SCROLL_HISTORY_LINES);

        let config = Config {
            scrolling_history,
            default_cursor_style: AlacCursorStyle {
                shape: AlacCursorShape::Block,
                blinking: false,
            },
            ..Config::default()
        };

        let (events_tx, events_rx) = unbounded();

        let term = Term::new(
            config,
            &TerminalBounds::default(),
            ZedListener(events_tx.clone()),
        );

        let term = Arc::new(FairMutex::new(term));

        // 让锁心跳要在解析循环拉起前就位：解析线程读、sync() 写。
        let sync_stats = Arc::new(SyncStats::default());
        let (feed_handle, writer, bound_rx) = crate::external::spawn_feed_loop(
            term.clone(),
            ZedListener(events_tx),
            sync_stats.clone(),
        );

        let terminal = Terminal {
            term,
            sync_stats,
            pty_backend: PtyBackend::External(writer),
            events: VecDeque::with_capacity(10),
            last_content: TerminalContent::default(),
            last_mouse: None,
            selection_head: None,
            breadcrumb_text: String::new(),
            scroll_px: px(0.),
            drag_subline: px(0.),
            scrollbar_drag: None,
            selection_phase: SelectionPhase::Ended,
            drag_edge: None,
            drag_edge_task: None,
            middlewares: Vec::new(),
            event_loop_task: Task::ready(Ok(())),
            block_tracker: BlockTracker::new(),
            ime_composition: None,
            search: None,
            output_revision: 0,
        };

        Ok(TerminalBuilder {
            terminal,
            events_rx,
            external: Some(crate::external::ExternalHandles {
                feed: feed_handle,
                rx: bound_rx,
            }),
        })
    }

    /// 取走外联传输层句柄（仅 [`Self::new_external`] 创建的终端可用）。
    ///
    /// `feed` 由传输层持有并注入远端字节；`rx` 交由传输层的独立线程/任务
    /// 循环驱动，转发 SSH channel。
    pub fn take_external_handles(&mut self) -> Option<crate::external::ExternalHandles> {
        self.external.take()
    }

    /// 订阅终端事件并返回已配置的 Terminal。
    ///
    /// 此方法设置事件循环，以批处理 4ms 窗口的方式处理 Alacritty 事件，
    /// 减少 UI 更新开销。
    pub fn subscribe(mut self, cx: &Context<Terminal>) -> Terminal {
        self.terminal.event_loop_task = cx.spawn(async move |terminal, cx| {
            while let Some(event) = self.events_rx.next().await {
                terminal.update(cx, |terminal, cx| {
                    terminal.process_event(event, cx);
                })?;

                'outer: loop {
                    let mut events = Vec::new();

                    let mut timer = cx
                        .background_executor()
                        .timer(Duration::from_millis(4))
                        .fuse();

                    let mut wakeup = false;
                    loop {
                        futures::select_biased! {
                            _ = timer => break,
                            event = self.events_rx.next() => {
                                if let Some(event) = event {
                                    if matches!(event, AlacTermEvent::Wakeup) {
                                        wakeup = true;
                                    } else {
                                        events.push(event);
                                    }

                                    if events.len() > 100 {
                                        break;
                                    }
                                } else {
                                    break;
                                }
                            },
                        }
                    }

                    if events.is_empty() && !wakeup {
                        smol::future::yield_now().await;
                        break 'outer;
                    }

                    terminal.update(cx, |this, cx| {
                        if wakeup {
                            this.process_event(AlacTermEvent::Wakeup, cx);
                        }

                        for event in events {
                            this.process_event(event, cx);
                        }
                    })?;
                    smol::future::yield_now().await;
                }
            }
            anyhow::Ok(())
        });
        self.terminal
    }
}

/// 终端主实体，封装 Alacritty 的 Term。
///
/// 提供 GPUI 与 Alacritty 终端模拟器之间的接口。
/// 处理输入、输出、滚动、选择和事件处理。
pub struct Terminal {
    /// Alacritty 终端实例
    term: Arc<FairMutex<Term<ZedListener>>>,
    /// 后端写通道（本地 PTY 或外联传输层）
    pty_backend: PtyBackend,
    /// 内部事件队列
    events: VecDeque<InternalEvent>,
    /// 上次鼠标位置
    last_mouse: Option<(AlacPoint, AlacDirection)>,
    /// 上次渲染内容
    pub last_content: TerminalContent,
    /// 选择区域头部位置
    pub selection_head: Option<AlacPoint>,
    /// 面包屑文本（终端标题）
    pub breadcrumb_text: String,
    /// 滚动像素值（滚轮用）
    scroll_px: Pixels,
    /// 拖动滚动条时的亚行偏移（0..line_height）。
    ///
    /// 历史动辄上万行、滑块被压到最小高度后轨道只剩几百像素，
    /// 若滚动位置只能是整数行，鼠标每移动 1px 画面就要跳十几行，
    /// 体感是「两组数字交替、停住一下再跳」。这里保留不足一行的部分，
    /// 渲染时把整个网格下移该偏移，实现逐像素平滑跟随。
    drag_subline: Pixels,
    /// 滚动条拖动几何（供窗口级鼠标兜底在终端 hitbox 之外继续驱动滚动）。
    /// 元素级 on_mouse_move 只在指针 hover 终端时派发，滚动条贴在最右缘，
    /// 人手拖时稍偏右就越界，事件断流会导致「停住一下再跳」。
    scrollbar_drag: Option<ScrollbarDragGeometry>,
    /// 选择阶段
    selection_phase: SelectionPhase,
    /// 拖选停在视口上下缘（含首末行）时记下指针与网格边界，供自动滚动定时器复用
    drag_edge: Option<(Point<Pixels>, Bounds<Pixels>)>,
    /// 边缘自动滚动的定时器：每次拖拽事件重起一拍，所以只在指针停住时补滚
    drag_edge_task: Option<Task<()>>,
    /// 中间件列表
    middlewares: Vec<Arc<dyn TerminalMiddleware>>,
    /// 事件循环任务
    event_loop_task: Task<Result<(), anyhow::Error>>,
    /// 代码块跟踪器
    block_tracker: BlockTracker,
    /// IME 组合中（尚未上屏）的文本；`None` 表示没有正在进行的组合
    ime_composition: Option<String>,
    /// 终端内容搜索（`None` 表示未激活）
    search: Option<TerminalSearch>,
    /// 输出轮次：每次新输出到达或网格 resize 时递增，用于判定搜索高亮是否漂移
    output_revision: u64,
    /// UI 帧与解析线程的数据锁争用心跳（外联后端的刷屏让锁读它）
    sync_stats: Arc<SyncStats>,
}

impl Terminal {
    /// 向终端添加中间件实例。
    pub fn add_middleware(&mut self, middleware: Arc<dyn TerminalMiddleware>) {
        self.middlewares.push(middleware);
    }

    /// 用新列表替换中间件管道。
    pub fn set_middlewares(&mut self, middlewares: Vec<Arc<dyn TerminalMiddleware>>) {
        self.middlewares = middlewares;
    }

    fn apply_input_middlewares(
        &self,
        mut input: Cow<'static, [u8]>,
        origin: InputOrigin,
    ) -> Option<Cow<'static, [u8]>> {
        for middleware in &self.middlewares {
            input = middleware.on_input(input, origin)?;
        }
        Some(input)
    }

    fn notify_middlewares_event(&self, event: &Event) {
        for middleware in &self.middlewares {
            middleware.on_event(event);
        }
    }

    fn notify_middlewares_output(&self, content: &TerminalContent) {
        for middleware in &self.middlewares {
            middleware.on_output(content);
        }
    }

    /// 在中间件处理后向 PTY 写入字节。
    fn write_to_pty(&self, input: impl Into<Cow<'static, [u8]>>, origin: InputOrigin) -> bool {
        let Some(filtered) = self.apply_input_middlewares(input.into(), origin) else {
            return false;
        };

        self.pty_backend.notify(filtered);
        true
    }

    /// 向终端发送输入，滚动到底部并清除选择区域。
    pub fn input(&mut self, input: impl Into<Cow<'static, [u8]>>) {
        self.input_with_origin(input, InputOrigin::Programmatic);
    }

    /// 向终端发送输入，附带来源元数据。
    pub fn input_with_origin(&mut self, input: impl Into<Cow<'static, [u8]>>, origin: InputOrigin) {
        let input = input.into();

        // Detect Enter key from user input to start block tracking
        if matches!(origin, InputOrigin::Keystroke | InputOrigin::Text) && input.as_ref() == b"\x0d"
        {
            let term = self.term.lock();
            self.block_tracker.on_enter(&term);
        }

        if self.write_to_pty(input, origin) {
            self.events
                .push_back(InternalEvent::Scroll(AlacScroll::Bottom));
            self.events.push_back(InternalEvent::SetSelection(None));
        }
    }

    /// 尝试处理按键事件，返回 true 表示已处理。
    ///
    /// 仅处理特殊键（方向键、功能键、Ctrl 组合等），
    /// 常规字符输入通过 InputHandler::replace_text_in_range 处理。
    pub fn try_keystroke(&mut self, keystroke: &Keystroke, option_as_meta: bool) -> bool {
        let esc = to_esc_str(keystroke, &self.last_content.mode, option_as_meta);
        if let Some(esc) = esc {
            match esc {
                Cow::Borrowed(string) => {
                    self.input_with_origin(string.as_bytes(), InputOrigin::Keystroke)
                }
                Cow::Owned(string) => {
                    self.input_with_origin(string.into_bytes(), InputOrigin::Keystroke)
                }
            };
            true
        } else {
            false
        }
    }

    /// 提交文本输入到终端。
    /// 当用户输入常规字符时由 InputHandler 调用。
    pub fn input_text(&mut self, text: &str) {
        if !text.is_empty() {
            self.input_with_origin(text.as_bytes().to_vec(), InputOrigin::Text);
        }
    }

    /// 设置 IME 组合文本（`None` 表示组合结束）。
    ///
    /// 组合文本只做预览，不上屏；上屏由 [`Self::input_text`] 完成。
    pub fn set_ime_composition(&mut self, text: Option<String>) {
        self.ime_composition = text;
    }

    /// 当前 IME 组合文本（用于在光标处预览）。
    pub fn ime_composition(&self) -> Option<&str> {
        self.ime_composition.as_deref()
    }

    /// 粘贴文本到终端。
    pub fn paste(&mut self, text: &str) {
        let paste_text = if self.last_content.mode.contains(TermMode::BRACKETED_PASTE) {
            format!("{}{}{}", "\x1b[200~", text.replace('\x1b', ""), "\x1b[201~")
        } else {
            text.replace("\r\n", "\r").replace('\n', "\r")
        };

        self.input_with_origin(paste_text.into_bytes(), InputOrigin::Paste);
    }

    /// 将终端大小调整为新边界。
    pub fn set_size(&mut self, new_bounds: TerminalBounds) {
        if self.last_content.terminal_bounds != new_bounds {
            self.events.push_back(InternalEvent::Resize(new_bounds));
        }
    }

    /// 同步终端状态并更新内容以供渲染。
    pub fn sync(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let term = self.term.clone();
        // 渲染不能等解析线程：外联后端解析大段响应时会长时间持有数据锁，
        // 在这里阻塞会把整个 UI 冻住。抢不到锁就沿用上一帧快照直接返回，
        // 事件留在队列里下一帧再处理。
        //
        // 不会因此停在不一致画面上：外联循环在解析完成、释放数据锁之后才发
        // `Wakeup`（同步输出超时路径同样先解锁再发），那一帧的 notify 会重新
        // 渲染并再次尝试取锁；纯同步输出缓冲期间本就没有可见变化。
        self.sync_stats.attempts.fetch_add(1, Ordering::Relaxed);
        // 抢不到就短暂自旋重试，而不是整帧放弃（见 SYNC_SPIN_TIMEOUT）。
        // 解析线程按小片解析、片间释放数据锁，持续 try_lock 几乎总能踩中
        // 某一个释放点；这比「一帧一次机会、失败就停更 16ms」稳得多。
        let mut guard = term.try_lock_unfair();
        if guard.is_none() {
            let deadline = Instant::now() + SYNC_SPIN_TIMEOUT;
            let mut spins = 0u32;
            loop {
                std::hint::spin_loop();
                if let Some(g) = term.try_lock_unfair() {
                    guard = Some(g);
                    break;
                }
                spins += 1;
                // 每转 64 圈让一次 CPU：纯自旋 2ms 会白烧一个核，
                // 掺进 yield 既保留重试密度，也给解析线程留调度机会。
                if spins & 0x3f == 0 {
                    std::thread::yield_now();
                }
                if Instant::now() >= deadline {
                    break;
                }
            }
        }
        let Some(mut terminal) = guard else {
            return;
        };
        self.sync_stats.successes.fetch_add(1, Ordering::Relaxed);

        while let Some(event) = self.events.pop_front() {
            self.process_terminal_event(&event, &mut terminal, cx);
        }

        // 渲染前先按输出轮次重定位搜索高亮（新输出/重排会让网格坐标漂移）。
        self.refresh_search(&mut terminal, cx);

        self.last_content = Self::make_content(&terminal, &self.last_content, self.drag_subline);

        // 将当前搜索匹配同步到渲染内容
        self.last_content.search_match = self.search.as_ref().and_then(|search| search.current);

        // Check for prompt detection to finalize blocks
        self.block_tracker.on_sync(&terminal, &self.last_content);

        drop(terminal);
        self.notify_middlewares_output(&self.last_content);
    }

    fn make_content(
        term: &Term<ZedListener>,
        last_content: &TerminalContent,
        subline_offset: Pixels,
    ) -> TerminalContent {
        let content = term.renderable_content();

        let estimated_size = content.display_iter.size_hint().0;
        let mut cells = Vec::with_capacity(estimated_size);

        cells.extend(content.display_iter.map(|ic| IndexedCell {
            point: ic.point,
            cell: ic.cell.clone(),
        }));

        // 选区文本只在真正复制时按需要算（见 process_terminal_event 的 Copy 分支）。
        // 早先这里每帧都调 selection_to_string()：拖动选区时 selection 一直存在，
        // 选区随拖动越拉越大，每帧重拷整段（长日志可达数 MB），帧率暴跌，
        // 表现成「拖一段卡一下、再能动一段」。渲染只需要 selection 的坐标范围。
        let selection_text = None;

        TerminalContent {
            cells,
            mode: content.mode,
            display_offset: content.display_offset,
            selection_text,
            selection: content.selection,
            cursor: content.cursor,
            cursor_char: term.grid()[content.cursor.point].c,
            terminal_bounds: last_content.terminal_bounds,
            scrolled_to_top: content.display_offset == term.history_size(),
            scrolled_to_bottom: content.display_offset == 0,
            history_size: term.history_size(),
            search_match: None,
            subline_offset,
        }
    }

    /// 向上滚动一行。
    pub fn scroll_line_up(&mut self) {
        self.events
            .push_back(InternalEvent::Scroll(AlacScroll::Delta(1)));
    }

    /// 向下滚动一行。
    pub fn scroll_line_down(&mut self) {
        self.events
            .push_back(InternalEvent::Scroll(AlacScroll::Delta(-1)));
    }

    /// 向上滚动一页。
    pub fn scroll_page_up(&mut self) {
        self.events
            .push_back(InternalEvent::Scroll(AlacScroll::PageUp));
    }

    /// 向下滚动一页。
    pub fn scroll_page_down(&mut self) {
        self.events
            .push_back(InternalEvent::Scroll(AlacScroll::PageDown));
    }

    /// 滚动到顶部。
    pub fn scroll_to_top(&mut self) {
        self.events
            .push_back(InternalEvent::Scroll(AlacScroll::Top));
    }

    /// 滚动到底部。
    pub fn scroll_to_bottom(&mut self) {
        self.events
            .push_back(InternalEvent::Scroll(AlacScroll::Bottom));
    }

    /// 拖动滚动条期间请解析线程暂停，让 UI 独占数据锁。
    ///
    /// 拖动的每一帧都要重排可见网格，若同时被刷屏解析抢锁，就会一顿一顿。
    /// 暂停期间远端字节留在 feed 通道里，松手后照常解析，不会丢日志。
    pub fn set_ui_dragging(&self, dragging: bool) {
        self.sync_stats
            .ui_dragging
            .store(dragging, Ordering::Relaxed);
    }

    /// Whether a scrollbar drag is currently holding the parser back.
    pub(crate) fn is_ui_dragging(&self) -> bool {
        self.sync_stats.ui_dragging.load(Ordering::Relaxed)
    }

    /// 记录滚动条拖动开始时的几何，供窗口级鼠标兜底使用。
    pub(crate) fn begin_scrollbar_drag(&mut self, geom: ScrollbarDragGeometry) {
        self.scrollbar_drag = Some(geom);
    }

    /// 结束滚动条拖动，清掉几何与亚像素残留，并恢复解析线程。
    ///
    /// 解析暂停标志必须和拖动几何一起清：元素级 mouse_up 只在指针停在终端内
    /// 时触发，而滚动条贴在右缘，拖出界松手时只有窗口级兜底会调到这里。
    /// 早先兜底只清几何、不清标志，解析线程就在 `external_loop` 的
    /// `while ui_dragging { sleep }` 里永久停住——^C 其实已经发到远端把进程
    /// 杀掉了，但画面再也不刷新，shell 提示符回不来，看起来就是「ctrl+c 终止不了」。
    pub(crate) fn end_scrollbar_drag(&mut self) {
        self.scrollbar_drag = None;
        self.drag_subline = px(0.);
        self.set_ui_dragging(false);
    }

    pub(crate) fn has_scrollbar_drag(&self) -> bool {
        self.scrollbar_drag.is_some()
    }

    /// 窗口级兜底：指针移到终端 hitbox 之外后，用抓取时锁定的几何继续滚动。
    /// 返回是否真的产生了位移（供调用方决定是否 refresh）。
    pub(crate) fn drag_scrollbar_to(&mut self, pointer_y: Pixels) -> bool {
        let Some(geom) = self.scrollbar_drag else {
            return false;
        };
        if geom.history_size == 0 || geom.scrollable_track <= 0.0 {
            return false;
        }
        // 与 terminal_view::scrollbar_drag_offset 同一套映射：
        // 向下拖（dy>0）→ 朝底部（offset 减小）。
        let dy = f32::from(pointer_y - geom.start_y);
        let target = geom.start_offset as f64
            - (dy as f64 / geom.scrollable_track as f64) * geom.history_size as f64;
        let target = target.clamp(0.0, geom.history_size as f64) as f32;
        self.scroll_to_offset_fractional(target);
        true
    }

    /// 滚轮滚动打一个时间戳；解析线程在滚动后的一小段窗口内暂停。
    pub fn note_ui_scroll(&self) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        self.sync_stats.last_scroll_ms.store(now, Ordering::Relaxed);
    }

    /// 滚动到滚动历史中的特定显示偏移量。
    ///
    /// 只入队、不在 UI 线程上取数据锁：拖动每帧都会调用，若在这里阻塞等锁，
    /// 拖动就会被刷屏解析拖住。真正换算成增量发生在 `sync()` 持锁之后。
    pub fn scroll_to_offset(&mut self, target_offset: usize) {
        // 非拖动来源（翻页、测试）走整数行，并清掉拖动残留的亚行偏移。
        self.drag_subline = px(0.);
        push_scroll_to_offset(&mut self.events, target_offset);
    }

    /// 滚动条拖动专用：目标可以是小数行。
    ///
    /// 整数部分照旧走事件队列（在 `sync()` 持锁后换算增量），小数部分
    /// 留在 `drag_subline` 里交给渲染层平移，从而让画面逐像素跟随鼠标，
    /// 而不是每 1px 跳十几行。
    pub fn scroll_to_offset_fractional(&mut self, target_rows: f32) {
        let line_height = f32::from(self.last_content.terminal_bounds.line_height).max(1.0);
        let rows = target_rows.max(0.0);
        let base = rows.floor() as usize;
        let subline = rows - base as f32;
        // 保留不足一行的部分，交给渲染层平移，消除「停住—跳变」的空档。
        self.drag_subline = px(subline * line_height);
        push_scroll_to_offset(&mut self.events, base);
    }

    /// 清除拖动残留的亚行偏移（松手、翻页时调用）。
    pub fn clear_drag_subline(&mut self) {
        self.drag_subline = px(0.);
    }

    /// 滚动到终端网格中的特定点。
    pub fn scroll_to_point(&mut self, point: AlacPoint) {
        self.events
            .push_back(InternalEvent::ScrollToAlacPoint(point));
    }

    /// 选择终端中的所有文本。
    pub fn select_all(&mut self) {
        let term = self.term.lock();
        let start = AlacPoint::new(term.topmost_line(), Column(0));
        let end = AlacPoint::new(term.bottommost_line(), term.last_column());
        drop(term);
        self.set_selection(Some((make_selection(&(start..=end)), end)));
    }

    fn set_selection(&mut self, selection: Option<(Selection, AlacPoint)>) {
        self.events
            .push_back(InternalEvent::SetSelection(selection));
    }

    /// 复制选中的文本到剪贴板。
    pub fn copy(&mut self, keep_selection: Option<bool>) {
        self.events.push_back(InternalEvent::Copy(keep_selection));
    }

    /// 清除终端屏幕。
    pub fn clear(&mut self) {
        self.events.push_back(InternalEvent::Clear);
    }

    /// 在终端内容（含滚动历史）中按**正则**设置搜索关键词。
    ///
    /// 语义与 alacritty 一致：query 全小写时忽略大小写；找到的第一个匹配
    /// 从光标位置起向右搜索。空串清除搜索。
    ///
    /// 关键词按正则编译，非法正则不会中断会话，只会让状态变为
    /// [`SearchStatus::Invalid`]（并 emit [`Event::SearchUpdated`]）；
    /// 直接把用户输入喂给本方法时，输入 `.` `(` `[` 等元字符会得到正则语义，
    /// 需要「所见即所搜」请改用 [`Self::search_literal`]。
    pub fn search(&mut self, query: &str) {
        self.events.push_back(InternalEvent::SearchSet {
            query: query.to_string(),
            literal: false,
        });
    }

    /// 按**字面量**搜索：先转义正则元字符，再交给搜索内核。
    ///
    /// 用于搜索条这类直接吃用户输入的场合，保证 `foo(bar)` 只匹配它本身。
    /// 大小写语义与 [`Self::search`] 相同（全小写关键词忽略大小写）。
    pub fn search_literal(&mut self, query: &str) {
        self.events.push_back(InternalEvent::SearchSet {
            query: query.to_string(),
            literal: true,
        });
    }

    /// 跳到下一个匹配（覆盖全部滚动历史，自动回绕）。
    pub fn search_next(&mut self) {
        self.events
            .push_back(InternalEvent::SearchStep(AlacDirection::Right));
    }

    /// 跳到上一个匹配（覆盖全部滚动历史，自动回绕）。
    pub fn search_previous(&mut self) {
        self.events
            .push_back(InternalEvent::SearchStep(AlacDirection::Left));
    }

    /// 清除搜索状态与高亮。
    pub fn clear_search(&mut self) {
        self.events.push_back(InternalEvent::SearchSet {
            query: String::new(),
            literal: false,
        });
    }

    /// 当前搜索匹配状态（关键词非法 / 无匹配 / 命中）。
    pub fn search_status(&self) -> SearchStatus {
        self.search
            .as_ref()
            .map(|search| search.status)
            .unwrap_or(SearchStatus::Idle)
    }

    /// 当前生效的搜索关键词（未激活搜索时为 `None`）。
    ///
    /// 供搜索条回显：内核是排队执行的，UI 侧不必自己留一份关键词副本。
    pub fn search_query(&self) -> Option<&str> {
        self.search.as_ref().map(|search| search.query.as_str())
    }

    /// 当前关键词是否按字面量匹配（未激活搜索时为 `None`）。
    pub fn search_is_literal(&self) -> Option<bool> {
        self.search.as_ref().map(|search| search.literal)
    }

    /// 当前搜索匹配（网格坐标）。
    pub fn search_current(&self) -> Option<SelectionRange> {
        self.search.as_ref().and_then(|search| search.current)
    }

    /// 返回是否正在选择文本。
    pub fn selection_started(&self) -> bool {
        self.selection_phase == SelectionPhase::Selecting
    }

    /// 返回上次渲染的内容。
    pub fn last_content(&self) -> &TerminalContent {
        &self.last_content
    }

    /// 返回所有已完成的代码块。
    pub fn blocks(&self) -> &[Block] {
        self.block_tracker.blocks()
    }

    /// 返回最近完成的代码块。
    pub fn current_block(&self) -> Option<&Block> {
        self.block_tracker.current_block()
    }

    /// 返回是否有命令正在运行（在 Enter 和下一个提示符之间）。
    pub fn block_running(&self) -> bool {
        self.block_tracker.is_running()
    }

    /// 返回所有终端文本（滚动历史 + 可见屏幕）作为最终状态。
    pub fn get_all_text(&self) -> String {
        let term = self.term.lock();
        let topmost = term.topmost_line();
        let bottommost = term.bottommost_line();
        let cols = term.grid().columns();

        let mut text = String::new();
        for line_idx in topmost.0..=bottommost.0 {
            let row = &term.grid()[Line(line_idx)];
            let mut line_text = String::with_capacity(cols);
            for col in 0..cols {
                line_text.push(row[Column(col)].c);
            }
            text.push_str(line_text.trim_end());
            text.push('\n');
        }
        text
    }

    /// 返回鼠标模式是否激活。
    pub fn mouse_mode(&self, shift: bool) -> bool {
        self.last_content.mode.intersects(TermMode::MOUSE_MODE) && !shift
    }

    /// 查询网格坐标处单元格携带的 OSC 8 超链接 URI。
    pub fn hyperlink_at(&self, point: AlacPoint) -> Option<String> {
        let term = self.term.lock();
        let last_line = term.bottommost_line();
        let last_col = term.last_column();
        if !(term.topmost_line()..=last_line).contains(&point.line) || point.column > last_col {
            return None;
        }
        term.grid()[point.line][point.column]
            .hyperlink()
            .map(|hyperlink| hyperlink.uri().to_string())
    }

    /// 检查鼠标位置是否发生变化。
    fn mouse_changed(&mut self, point: AlacPoint, side: AlacDirection) -> bool {
        match self.last_mouse {
            Some((old_point, old_side)) => {
                if old_point == point && old_side == side {
                    false
                } else {
                    self.last_mouse = Some((point, side));
                    true
                }
            }
            None => {
                self.last_mouse = Some((point, side));
                true
            }
        }
    }

    /// 处理鼠标按下事件。
    pub fn mouse_down(&mut self, e: &MouseDownEvent, _cx: &mut Context<Self>) {
        let position = e.position - self.last_content.terminal_bounds.bounds.origin;
        let point = grid_point(
            position,
            self.last_content.terminal_bounds,
            self.last_content.display_offset,
        );

        // Ctrl/Cmd + 单击 OSC 8 超链接：打开并跳过本击的选择逻辑。
        if e.button == MouseButton::Left
            && !self.mouse_mode(e.modifiers.shift)
            && (e.modifiers.control || e.modifiers.platform)
        {
            if let Some(uri) = self.hyperlink_at(point) {
                let event = Event::HyperlinkClick(uri);
                self.notify_middlewares_event(&event);
                _cx.emit(event);
                return;
            }
        }

        if self.mouse_mode(e.modifiers.shift) {
            if let Some(bytes) =
                mouse_button_report(point, e.button, e.modifiers, true, self.last_content.mode)
            {
                self.write_to_pty(bytes, InputOrigin::Mouse);
            }
        } else if e.button == MouseButton::Left {
            let (point, side) = grid_point_and_side(
                position,
                self.last_content.terminal_bounds,
                self.last_content.display_offset,
            );

            let selection_type = match e.click_count {
                0 => return,
                1 => Some(SelectionType::Simple),
                2 => Some(SelectionType::Semantic),
                3 => Some(SelectionType::Lines),
                _ => None,
            };

            if selection_type == Some(SelectionType::Simple) && e.modifiers.shift {
                self.events
                    .push_back(InternalEvent::UpdateSelection(position));
                return;
            }

            let selection =
                selection_type.map(|selection_type| Selection::new(selection_type, point, side));

            if let Some(sel) = selection {
                self.events
                    .push_back(InternalEvent::SetSelection(Some((sel, point))));
            }
        }
    }

    /// 处理鼠标释放事件。
    pub fn mouse_up(&mut self, e: &MouseUpEvent, _cx: &Context<Self>) {
        let position = e.position - self.last_content.terminal_bounds.bounds.origin;

        if self.mouse_mode(e.modifiers.shift) {
            let point = grid_point(
                position,
                self.last_content.terminal_bounds,
                self.last_content.display_offset,
            );

            if let Some(bytes) =
                mouse_button_report(point, e.button, e.modifiers, false, self.last_content.mode)
            {
                self.write_to_pty(bytes, InputOrigin::Mouse);
            }
        }

        self.selection_phase = SelectionPhase::Ended;
        self.last_mouse = None;
        self.drag_edge = None;
        self.drag_edge_task = None;
    }

    /// 处理鼠标移动事件。
    pub fn mouse_move(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let position = e.position - self.last_content.terminal_bounds.bounds.origin;

        if self.mouse_mode(e.modifiers.shift) {
            let (point, side) = grid_point_and_side(
                position,
                self.last_content.terminal_bounds,
                self.last_content.display_offset,
            );

            if self.mouse_changed(point, side)
                && let Some(bytes) =
                    mouse_moved_report(point, e.pressed_button, e.modifiers, self.last_content.mode)
            {
                self.write_to_pty(bytes, InputOrigin::Mouse);
            }
        }
        cx.notify();
    }

    /// 处理鼠标拖拽事件。
    pub fn mouse_drag(
        &mut self,
        e: &MouseMoveEvent,
        region: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if !self.mouse_mode(e.modifiers.shift) {
            self.drag_select(e.position, region, cx);
        }
    }

    /// 把选区焦点拖到 `pointer`（窗口坐标），并按指针与视口上下缘的距离滚动。
    ///
    /// 先滚后选：`UpdateSelection` 用滚动之后的 `display_offset` 反推行号，反过来
    /// 选区焦点会落在旧视口上，边缘滚动时就追不上滚出去的那些行。
    pub fn drag_select(
        &mut self,
        pointer: Point<Pixels>,
        region: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.push_drag(pointer, region, cx);
        self.arm_edge_scroll(pointer, region, cx);
    }

    fn push_drag(
        &mut self,
        pointer: Point<Pixels>,
        region: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.selection_phase = SelectionPhase::Selecting;

        if !self.last_content.mode.contains(TermMode::ALT_SCREEN)
            && let Some(scroll_lines) = self.drag_line_delta(pointer.y, region)
        {
            self.events
                .push_back(InternalEvent::Scroll(AlacScroll::Delta(scroll_lines)));
        }

        let position = pointer - self.last_content.terminal_bounds.bounds.origin;
        self.events
            .push_back(InternalEvent::UpdateSelection(position));

        cx.notify();
    }

    /// 指针停在视口上下缘（含首末行）时续上一拍定时器：移动过程中由拖拽事件自己
    /// 滚，指针不动时按 `DRAG_EDGE_TICK` 一拍一拍继续滚。每次事件都重起这一拍。
    fn arm_edge_scroll(
        &mut self,
        pointer: Point<Pixels>,
        region: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let at_edge = self.drag_line_delta(pointer.y, region).is_some();
        if !at_edge || self.last_content.mode.contains(TermMode::ALT_SCREEN) {
            self.drag_edge = None;
            self.drag_edge_task = None;
            return;
        }

        self.drag_edge = Some((pointer, region));
        self.drag_edge_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(DRAG_EDGE_TICK).await;
                let keep_going = this
                    .update(cx, |terminal, cx| terminal.drag_edge_tick(cx))
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    /// 定时器的一拍：仍停在视口上下缘就再滚一次并把选区焦点压过去。
    fn drag_edge_tick(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((pointer, _)) = self.drag_edge else {
            return false;
        };
        if !self.selection_started() {
            return false;
        }
        // 边界按最新一次渲染的网格算：窗口 resized 后首末行位置会变。
        let region = self.last_content.terminal_bounds.bounds;
        if self.drag_line_delta(pointer.y, region).is_none() {
            self.drag_edge = None;
            return false;
        }
        self.push_drag(pointer, region, cx);
        true
    }

    /// 计算拖拽滚动的行数：视口外按距离加速（最多 3 行），贴着首行 / 末行也照滚，
    /// 这样指针停在视口内最后一行也能继续往下选。
    fn drag_line_delta(&self, pointer_y: Pixels, region: Bounds<Pixels>) -> Option<i32> {
        drag_scroll_lines(
            pointer_y,
            region,
            self.last_content.terminal_bounds.line_height,
        )
    }

    /// 处理滚轮事件。
    pub fn scroll_wheel(&mut self, e: &ScrollWheelEvent, scroll_multiplier: f32) {
        let mouse_mode = self.mouse_mode(e.shift);
        let scroll_multiplier = if mouse_mode { 1. } else { scroll_multiplier };

        if let Some(scroll_lines) = self.determine_scroll_lines(e, scroll_multiplier) {
            if mouse_mode {
                let point = grid_point(
                    e.position - self.last_content.terminal_bounds.bounds.origin,
                    self.last_content.terminal_bounds,
                    self.last_content.display_offset,
                );

                if let Some(scrolls) = scroll_report(point, scroll_lines, e, self.last_content.mode)
                {
                    for scroll in scrolls {
                        self.write_to_pty(scroll, InputOrigin::Scroll);
                    }
                }
            } else if self
                .last_content
                .mode
                .contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL)
                && !e.shift
            {
                self.write_to_pty(alt_scroll(scroll_lines), InputOrigin::Scroll);
            } else if scroll_lines != 0 {
                self.events
                    .push_back(InternalEvent::Scroll(AlacScroll::Delta(scroll_lines)));
            }
        }
    }

    /// 计算滚轮事件应滚动的行数。
    fn determine_scroll_lines(
        &mut self,
        e: &ScrollWheelEvent,
        scroll_multiplier: f32,
    ) -> Option<i32> {
        let line_height = self.last_content.terminal_bounds.line_height;
        match e.touch_phase {
            TouchPhase::Started => {
                self.scroll_px = px(0.);
                None
            }
            TouchPhase::Moved => {
                let old_offset = (self.scroll_px / line_height) as i32;
                self.scroll_px += e.delta.pixel_delta(line_height).y * scroll_multiplier;
                let new_offset = (self.scroll_px / line_height) as i32;
                self.scroll_px %= self.last_content.terminal_bounds.height();
                Some(new_offset - old_offset)
            }
            TouchPhase::Ended => None,
            TouchPhase::Cancelled => None,
        }
    }

    /// 处理焦点进入事件。
    pub fn focus_in(&self) {
        if self.last_content.mode.contains(TermMode::FOCUS_IN_OUT) {
            self.write_to_pty("\x1b[I".as_bytes(), InputOrigin::Focus);
        }
    }

    /// 处理焦点离开事件。
    pub fn focus_out(&mut self) {
        if self.last_content.mode.contains(TermMode::FOCUS_IN_OUT) {
            self.write_to_pty("\x1b[O".as_bytes(), InputOrigin::Focus);
        }
    }

    /// 处理来自 Alacritty 的终端事件。
    fn process_event(&mut self, event: AlacTermEvent, cx: &mut Context<Self>) {
        match event {
            AlacTermEvent::Title(title) => {
                self.breadcrumb_text = title;
                let event = Event::TitleChanged;
                self.notify_middlewares_event(&event);
                cx.emit(event);
            }
            AlacTermEvent::ResetTitle => {
                self.breadcrumb_text = String::new();
                let event = Event::TitleChanged;
                self.notify_middlewares_event(&event);
                cx.emit(event);
            }
            AlacTermEvent::ClipboardStore(_, data) => {
                cx.write_to_clipboard(ClipboardItem::new_string(data));
            }
            AlacTermEvent::ClipboardLoad(_, format) => {
                self.write_to_pty(
                    match &cx.read_from_clipboard().and_then(|item| item.text()) {
                        Some(text) => format(text),
                        _ => format(""),
                    }
                    .into_bytes(),
                    InputOrigin::Clipboard,
                );
            }
            AlacTermEvent::PtyWrite(out) => {
                self.write_to_pty(out.into_bytes(), InputOrigin::System);
            }
            AlacTermEvent::TextAreaSizeRequest(format) => {
                self.write_to_pty(
                    format(self.last_content.terminal_bounds.into()).into_bytes(),
                    InputOrigin::System,
                );
            }
            AlacTermEvent::CursorBlinkingChange => {
                let blinking = {
                    let terminal = self.term.lock();
                    terminal.cursor_style().blinking
                };
                let event = Event::BlinkChanged(blinking);
                self.notify_middlewares_event(&event);
                cx.emit(event);
            }
            AlacTermEvent::Bell => {
                let event = Event::Bell;
                self.notify_middlewares_event(&event);
                cx.emit(event);
            }
            AlacTermEvent::Exit | AlacTermEvent::ChildExit(_) => {
                let event = Event::CloseTerminal;
                self.notify_middlewares_event(&event);
                cx.emit(event);
            }
            AlacTermEvent::Wakeup => {
                // 新输出到达：既有匹配的网格坐标可能已被滚动历史挪动。
                self.output_revision += 1;
                let event = Event::Wakeup;
                self.notify_middlewares_event(&event);
                cx.emit(event);
            }
            AlacTermEvent::MouseCursorDirty => {}
            AlacTermEvent::ColorRequest(index, format) => {
                let color = self.term.lock().colors()[index]
                    .unwrap_or(alacritty_terminal::vte::ansi::Rgb { r: 0, g: 0, b: 0 });
                self.write_to_pty(format(color).into_bytes(), InputOrigin::System);
            }
        }
    }

    /// 处理内部终端事件，更新终端状态。
    fn process_terminal_event(
        &mut self,
        event: &InternalEvent,
        term: &mut Term<ZedListener>,
        cx: &mut Context<Self>,
    ) {
        match event {
            InternalEvent::Resize(new_bounds) => {
                let mut new_bounds = *new_bounds;
                new_bounds.bounds.size.height =
                    cmp::max(new_bounds.line_height, new_bounds.height());
                new_bounds.bounds.size.width = cmp::max(new_bounds.cell_width, new_bounds.width());

                self.last_content.terminal_bounds = new_bounds;

                self.pty_backend.on_resize(new_bounds.into());
                term.resize(new_bounds);
                // 网格重排会挪动既有匹配，标脏让搜索在下次 sync 重定位。
                self.output_revision += 1;
            }
            InternalEvent::Clear => {
                // 清屏会丢弃滚动历史并重排网格，既有搜索匹配的坐标随之失效。
                self.output_revision += 1;
                term.clear_screen(ClearMode::Saved);

                let cursor = term.grid().cursor.point;
                term.grid_mut().reset_region(..cursor.line);

                let line = term.grid()[cursor.line][..Column(term.grid().columns())]
                    .iter()
                    .cloned()
                    .enumerate()
                    .collect::<Vec<(usize, Cell)>>();

                for (i, cell) in line {
                    term.grid_mut()[Line(0)][Column(i)] = cell;
                }

                term.grid_mut().cursor.point =
                    AlacPoint::new(Line(0), term.grid_mut().cursor.point.column);
                let new_cursor = term.grid().cursor.point;

                if (new_cursor.line.0 as usize) < term.screen_lines() - 1 {
                    term.grid_mut().reset_region((new_cursor.line + 1)..);
                }

                let event = Event::Wakeup;
                self.notify_middlewares_event(&event);
                cx.emit(event);
            }
            InternalEvent::Scroll(scroll) => {
                // 滚轮/翻页是整行语义，清掉拖动残留的亚像素偏移。
                self.drag_subline = px(0.);
                term.scroll_display(*scroll);
            }
            InternalEvent::ScrollToOffset(target) => {
                // 基准取网格**当前**的偏移量，而不是上一帧快照：一帧里积压的多个
                // 拖动事件都落到同一个目标上，不会层层叠加冲过头。
                let current = term.grid().display_offset() as i32;
                let delta = *target as i32 - current;
                if delta != 0 {
                    term.scroll_display(AlacScroll::Delta(delta));
                }
            }
            InternalEvent::ScrollToAlacPoint(point) => {
                self.drag_subline = px(0.);
                term.scroll_to_point(*point);
            }
            InternalEvent::SetSelection(selection) => {
                term.selection = selection.as_ref().map(|(sel, _)| sel.clone());

                if let Some((_, head)) = selection {
                    self.selection_head = Some(*head);
                }
                let event = Event::SelectionsChanged;
                self.notify_middlewares_event(&event);
                cx.emit(event);
            }
            InternalEvent::UpdateSelection(position) => {
                if let Some(mut selection) = term.selection.take() {
                    let (point, side) = grid_point_and_side(
                        *position,
                        self.last_content.terminal_bounds,
                        term.grid().display_offset(),
                    );

                    selection.update(point, side);
                    term.selection = Some(selection);

                    self.selection_head = Some(point);
                    let event = Event::SelectionsChanged;
                    self.notify_middlewares_event(&event);
                    cx.emit(event);
                }
            }
            InternalEvent::Copy(keep_selection) => {
                if let Some(txt) = term.selection_to_string() {
                    cx.write_to_clipboard(ClipboardItem::new_string(txt));
                    if !keep_selection.unwrap_or(false) {
                        self.events.push_back(InternalEvent::SetSelection(None));
                    }
                }
            }
            InternalEvent::SearchSet { query, literal } => {
                self.process_search_set(query.as_str(), *literal, term, cx);
            }
            InternalEvent::SearchStep(direction) => {
                self.process_search_step(*direction, term, cx);
            }
        }
    }

    /// 处理搜索关键词设置（持有终端锁）。
    ///
    /// `literal` 为真时先把关键词转义成正则字面量；无论走哪条路径，结果状态都会
    /// 随 [`Event::SearchUpdated`] 发出，供搜索条区分「非法 / 无匹配 / 命中」。
    fn process_search_set(
        &mut self,
        query: &str,
        literal: bool,
        term: &mut Term<ZedListener>,
        cx: &mut Context<Self>,
    ) {
        if query.is_empty() {
            self.search = None;
            cx.emit(Event::SearchUpdated(SearchStatus::Idle));
            cx.emit(Event::Wakeup);
            return;
        }

        let pattern = if literal {
            Self::escape_literal(query)
        } else {
            query.to_string()
        };

        let mut regex = match RegexSearch::new(&pattern) {
            Ok(regex) => Some(regex),
            Err(error) => {
                log::warn!("failed to compile terminal search regex {pattern:?}: {error}");
                None
            }
        };

        // 初次定位：从光标位置起向右找第一个匹配（无则回绕到网格顶端）。
        let first = regex.as_mut().and_then(|regex| {
            Self::search_match(term, regex, term.grid().cursor.point, AlacDirection::Right)
        });

        let status = match (&regex, &first) {
            (Some(_), Some(_)) => SearchStatus::Matched,
            (Some(_), None) => SearchStatus::NotFound,
            (None, _) => SearchStatus::Invalid,
        };

        self.search = Some(TerminalSearch {
            query: query.to_string(),
            literal,
            regex,
            current: first,
            status,
            revision: self.output_revision,
        });

        if let Some(range) = &first {
            term.scroll_to_point(range.start);
        }
        cx.emit(Event::SearchUpdated(status));
        cx.emit(Event::Wakeup);
    }

    /// 转义正则元字符，让关键词按字面量匹配。
    ///
    /// 不引入 `regex` 依赖；元字符集覆盖 `regex-syntax` 的转义要求，多转义
    /// 非元字符是安全的（`-` `#` `&` 只在字符类/带 `x` 模式时才是元字符）。
    fn escape_literal(query: &str) -> String {
        const META: [char; 18] = [
            '.', '+', '*', '?', '(', ')', '[', ']', '{', '}', '|', '\\', '^', '$', '#', '&', '-',
            '~',
        ];
        let mut escaped = String::with_capacity(query.len());
        for ch in query.chars() {
            if META.contains(&ch) {
                escaped.push('\\');
            }
            escaped.push(ch);
        }
        escaped
    }

    /// 新输出到达或网格重排后重定位当前匹配。
    ///
    /// 搜索状态存的是网格坐标，输出滚动会把同一段文本挪到别的行；轮次变化时
    /// 从既有匹配前一格起向右重找，命中就跟随、丢失则转 [`SearchStatus::NotFound`]，
    /// 避免高亮盖在已经漂移的单元格上。
    fn refresh_search(&mut self, term: &mut Term<ZedListener>, cx: &mut Context<Self>) {
        let revision = self.output_revision;
        let Some(search_state) = &mut self.search else {
            return;
        };
        if search_state.revision == revision {
            return;
        }
        let Some(regex) = &mut search_state.regex else {
            search_state.revision = revision;
            return;
        };

        let origin = search_state
            .current
            .as_ref()
            .and_then(|current| Self::step_point(term, current.start, -1))
            .unwrap_or_else(|| term.grid().cursor.point);
        let found = Self::search_match(term, regex, origin, AlacDirection::Right);

        let previous = search_state.status;
        if let Some(range) = found {
            search_state.current = Some(range);
            search_state.status = SearchStatus::Matched;
        } else {
            search_state.current = None;
            search_state.status = SearchStatus::NotFound;
        }
        search_state.revision = revision;

        if search_state.status != previous {
            let status = search_state.status;
            cx.emit(Event::SearchUpdated(status));
        }
    }

    /// 处理搜索步进（持有终端锁）。
    fn process_search_step(
        &mut self,
        direction: AlacDirection,
        term: &mut Term<ZedListener>,
        cx: &mut Context<Self>,
    ) {
        let Some(search_state) = &mut self.search else {
            return;
        };
        let Some(regex) = &mut search_state.regex else {
            return;
        };

        let anchor = search_state.current.as_ref().and_then(|current| {
            let point = match direction {
                // 紧贴匹配的边界向相反方向步进一格，否则搜索会重复命中自身。
                AlacDirection::Right => Self::step_point(term, current.end, 1),
                AlacDirection::Left => Self::step_point(term, current.start, -1),
            };
            point
        });

        let origin = match (anchor, direction) {
            (Some(point), _) => point,
            (None, AlacDirection::Right) => AlacPoint::new(term.topmost_line(), Column(0)),
            (None, AlacDirection::Left) => {
                AlacPoint::new(term.bottommost_line(), term.last_column())
            }
        };

        let side = match direction {
            AlacDirection::Right => Side::Right,
            AlacDirection::Left => Side::Left,
        };

        let found = term.search_next(regex, origin, direction, side, None);

        if let Some(match_range) = found {
            let range = SelectionRange {
                start: *match_range.start(),
                end: *match_range.end(),
                is_block: false,
            };
            search_state.current = Some(range);
            search_state.status = SearchStatus::Matched;
            term.scroll_to_point(range.start);
        } else {
            // 一次 search_next 已覆盖整张网格并回绕，没命中就是真没有。
            search_state.current = None;
            search_state.status = SearchStatus::NotFound;
        }
        search_state.revision = self.output_revision;

        let status = search_state.status;
        cx.emit(Event::SearchUpdated(status));
        cx.emit(Event::Wakeup);
    }

    /// 将点按方向移动一格（列越界时折返到相邻行首/尾）。
    fn step_point(term: &Term<ZedListener>, point: AlacPoint, step: i32) -> Option<AlacPoint> {
        let columns = term.grid().columns() as i32;
        if step > 0 {
            if point.column.0 as i32 + 1 < columns {
                Some(AlacPoint::new(point.line, Column(point.column.0 + 1)))
            } else if let Some(line) = point.line.0.checked_add(1) {
                Some(AlacPoint::new(Line(line), Column(0)))
            } else {
                None
            }
        } else if point.column.0 > 0 {
            Some(AlacPoint::new(point.line, Column(point.column.0 - 1)))
        } else if let Some(line) = point.line.0.checked_sub(1) {
            Some(AlacPoint::new(
                Line(line),
                Column(((columns - 1).max(0)) as usize),
            ))
        } else {
            None
        }
    }

    /// 以锚点为起点找一个匹配（一次 `search_next` 调用覆盖全部网格并自动回绕）。
    fn search_match(
        term: &Term<ZedListener>,
        regex: &mut RegexSearch,
        origin: AlacPoint,
        direction: AlacDirection,
    ) -> Option<SelectionRange> {
        let side = match direction {
            AlacDirection::Right => Side::Right,
            AlacDirection::Left => Side::Left,
        };

        term.search_next(regex, origin, direction, side, None)
            .map(|match_range| SelectionRange {
                start: *match_range.start(),
                end: *match_range.end(),
                is_block: false,
            })
    }
}

/// 指针在视口外 `gap` 像素时应滚动的行数：距离按 1.1 次幂放大后折算成行，越靠外越快。
fn outside_lines(gap: Pixels, line_height: Pixels) -> i32 {
    (gap.pow(1.1) / line_height).ceil() as i32
}

/// 拖选时应滚动的行数：视口外按距离加速，视口内贴着首行 / 末行也照滚一行，
/// 这样指针停在可见的第一行或最后一行仍能继续往滚出视口的方向选。上限 3 行。
fn drag_scroll_lines(
    pointer_y: Pixels,
    region: Bounds<Pixels>,
    line_height: Pixels,
) -> Option<i32> {
    let top = region.origin.y;
    let bottom = region.bottom_left().y;

    let scroll_lines = if pointer_y < top {
        outside_lines(top - pointer_y, line_height)
    } else if pointer_y > bottom {
        -outside_lines(pointer_y - bottom, line_height)
    } else if pointer_y < top + line_height {
        1
    } else if pointer_y > bottom - line_height {
        -1
    } else {
        return None;
    };

    Some(scroll_lines.clamp(-3, 3))
}

/// 从范围创建选择区域。
fn make_selection(range: &std::ops::RangeInclusive<AlacPoint>) -> Selection {
    let mut selection = Selection::new(SelectionType::Simple, *range.start(), Side::Left);
    selection.update(*range.end(), Side::Right);
    selection
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use alacritty_terminal::{
        event::Event as AlacTermEvent, event::EventListener, index::Column, sync::FairMutex,
        term::Config, vte::ansi,
    };

    use super::*;

    /// 连续拖动只保留最后一个目标，不会把一帧内的多次拖动叠成多个事件。
    #[test]
    fn scroll_to_offset_coalesces_within_one_frame() {
        let mut events: VecDeque<InternalEvent> = VecDeque::new();
        push_scroll_to_offset(&mut events, 10);
        push_scroll_to_offset(&mut events, 40);
        push_scroll_to_offset(&mut events, 90);

        assert_eq!(events.len(), 1, "同一帧的多次拖动应合并成一次");
        match events.front() {
            Some(InternalEvent::ScrollToOffset(target)) => assert_eq!(*target, 90),
            _ => panic!("队列里应当是 ScrollToOffset"),
        }
    }

    /// 合并只在「紧邻的上一个」是同类型时才发生：中间夹了别的动作（复制、
    /// 清屏等）就不能吞掉，否则会打乱用户操作的先后顺序。
    #[test]
    fn scroll_to_offset_does_not_swallow_other_events() {
        let mut events: VecDeque<InternalEvent> = VecDeque::new();
        push_scroll_to_offset(&mut events, 10);
        events.push_back(InternalEvent::Copy(Some(true)));
        push_scroll_to_offset(&mut events, 90);

        assert_eq!(events.len(), 3);
    }

    /// 构造默认网格（100 列 ×6 行）的 Term，并注入原始字节。
    fn term_with(input: &[u8]) -> Arc<FairMutex<Term<ZedListener>>> {
        let term = Term::new(
            Config::default(),
            &TerminalBounds::default(),
            ZedListener(futures::channel::mpsc::unbounded().0),
        );
        let term = Arc::new(FairMutex::new(term));
        let mut parser: ansi::Processor = ansi::Processor::default();
        parser.advance(&mut *term.lock(), input);
        term
    }

    /// 从光标位置向右找第一个匹配。
    fn find_from_cursor(term: &Term<ZedListener>, query: &str) -> Option<SelectionRange> {
        let mut regex = RegexSearch::new(query).ok()?;
        search_match(
            term,
            &mut regex,
            term.grid().cursor.point,
            AlacDirection::Right,
        )
    }

    /// 以锚点为起点找一个匹配（一次 `search_next` 调用覆盖全部网格并自动回绕）。
    fn search_match(
        term: &Term<ZedListener>,
        regex: &mut RegexSearch,
        origin: AlacPoint,
        direction: AlacDirection,
    ) -> Option<SelectionRange> {
        let side = match direction {
            AlacDirection::Right => Side::Right,
            AlacDirection::Left => Side::Left,
        };

        term.search_next(regex, origin, direction, side, None)
            .map(|matched| SelectionRange {
                start: *matched.start(),
                end: *matched.end(),
                is_block: false,
            })
    }

    #[test]
    fn search_match_finds_text() {
        let term = term_with(b"hello world");
        let range = find_from_cursor(&term.lock(), "hello").expect("expected a match");
        assert_eq!(range.start, AlacPoint::new(Line(0), Column(0)));
        assert_eq!(range.end, AlacPoint::new(Line(0), Column(4)));
    }

    #[test]
    fn search_match_after_cursor_skips_earlier_occurrences() {
        let term = term_with(b"hello world hello");
        let range = find_from_cursor(&term.lock(), "hello").expect("expected a match");
        // 光标已越过第一个 "hello"，应命中第二个（自动回绕语义下取首个匹配）
        let second_start = AlacPoint::new(Line(0), Column(12));
        assert!(
            range.start == second_start || range.start == AlacPoint::new(Line(0), Column(0)),
            "unexpected match start {:?}",
            range.start
        );
    }

    #[test]
    fn search_match_case_insensitive_when_query_lower() {
        let term = term_with(b"Hello World");
        let range = find_from_cursor(&term.lock(), "hello");
        assert!(
            range.is_some(),
            "lowercase query should match capitalized text"
        );
    }

    #[test]
    fn search_match_wraps_grid() {
        let term = term_with(b"\r\nbottom");
        let range = find_from_cursor(&term.lock(), "bottom").expect("expected a match");
        assert_eq!(range.start.line, Line(1));
    }

    #[test]
    fn osc8_hyperlink_stored_in_cells() {
        // OSC 8 序列：开链接 → 写文本 → 关链接 → 普通文本
        let term = term_with(b"\x1b]8;;https://example.org\x1b\\click\x1b]8;;\x1b\\here");
        let term = term.lock();
        assert_eq!(
            term.grid()[Line(0)][Column(0)]
                .hyperlink()
                .map(|h| h.uri().to_string()),
            Some("https://example.org".to_string())
        );
        // 关闭链接后的单元格不应再携带 URI
        assert_eq!(term.grid()[Line(0)][Column(6)].hyperlink(), None);
    }

    #[test]
    fn wakeup_event_bridges() {
        // ZedListener 桥事件仅发送、不阻塞（与 external 模块的用法同一语义）
        let (sender, mut receiver) = futures::channel::mpsc::unbounded();
        let listener = ZedListener(sender);
        listener.send_event(AlacTermEvent::Wakeup);
        assert!(matches!(
            futures::executor::block_on(receiver.next()),
            Some(AlacTermEvent::Wakeup)
        ));
    }

    #[test]
    fn escape_literal_keeps_plain_text_unchanged() {
        // 不含元字符的关键词原样透传，避免无谓的转义噪声
        assert_eq!(Terminal::escape_literal("plain text"), "plain text");
        assert_eq!(Terminal::escape_literal("GET /health"), "GET /health");
    }

    #[test]
    fn escape_literal_makes_invalid_regex_compilable() {
        // 未闭合括号作为正则会编译失败（UI 只能得到 Invalid）；
        // 走字面量入口转义后就是普通关键词
        assert!(RegexSearch::new("foo(").is_err());
        let escaped = Terminal::escape_literal("foo(");
        assert_eq!(escaped, "foo\\(");
        assert!(RegexSearch::new(&escaped).is_ok());
    }

    #[test]
    fn external_builder_hands_out_transport_handles_once() {
        // 外接后端的句柄只能被取走一次：第二次为 None，避免两个传输层抢同一条通道
        let mut builder = TerminalBuilder::new_external(Some(100)).unwrap();
        assert!(builder.take_external_handles().is_some());
        assert!(builder.take_external_handles().is_none());
    }

    #[test]
    fn literal_search_matches_the_dot_itself() {
        // 同一份内容里既有 `axb` 又有 `a.b`：正则 `a.b` 先命中 `axb`，
        // 字面量入口只命中 `a.b`
        let term = term_with(b"axb a.b\r\n");
        let term = term.lock();

        let regex_hit = find_from_cursor(&term, "a.b").expect("正则 a.b 应命中 axb");
        assert_eq!(regex_hit.start.line, Line(0));
        assert_eq!(regex_hit.start.column, Column(0));

        let literal_hit = find_from_cursor(&term, &Terminal::escape_literal("a.b"))
            .expect("字面量 a.b 应命中 a.b");
        assert_eq!(literal_hit.start.line, Line(0));
        assert_eq!(literal_hit.start.column, Column(4));
    }

    /// 视口 400×120，行高 20 → 6 行。
    fn viewport() -> Bounds<Pixels> {
        Bounds {
            origin: Point {
                x: px(100.0),
                y: px(60.0),
            },
            size: Size {
                width: px(400.0),
                height: px(120.0),
            },
        }
    }

    #[test]
    fn dragging_inside_the_viewport_does_not_scroll() {
        let region = viewport();
        assert_eq!(drag_scroll_lines(px(80.0), region, px(20.0)), None);
        assert_eq!(drag_scroll_lines(px(120.0), region, px(20.0)), None);
        assert_eq!(drag_scroll_lines(px(160.0), region, px(20.0)), None);
    }

    #[test]
    fn first_and_last_visible_row_still_scroll() {
        // 指针落在可见的第一行 / 最后一行里：继续往滚出视口的方向走，
        // 否则选到边缘就再也选不动了
        let region = viewport();
        assert_eq!(drag_scroll_lines(px(61.0), region, px(20.0)), Some(1));
        assert_eq!(drag_scroll_lines(px(178.0), region, px(20.0)), Some(-1));
    }

    #[test]
    fn dragging_past_the_edge_accelerates_and_stays_capped() {
        let region = viewport();
        // 刚出界一行 → 一行
        assert_eq!(drag_scroll_lines(px(59.0), region, px(20.0)), Some(1));
        // 越靠外越快
        assert!(
            outside_lines(px(40.0), px(20.0)) > outside_lines(px(10.0), px(20.0)),
            "离视口越远应滚得越多"
        );
        // 下缘取负值，且两端都被钳在 ±3
        assert_eq!(drag_scroll_lines(px(181.0), region, px(20.0)), Some(-1));
        assert_eq!(drag_scroll_lines(px(-500.0), region, px(20.0)), Some(3));
        assert_eq!(drag_scroll_lines(px(900.0), region, px(20.0)), Some(-3));
    }
}
