//! 终端帧输出：把 Scene 画到终端，支持六种模式。
//!
//! - `Kitty`：通过 Kitty graphics protocol 推送原始 RGBA 像素（视觉≈GUI）。
//! - `Hybrid`：KGP 图形层（z=-1，在文字下方）+ ANSI 真字符文本层，两者同屏叠加。
//! - `Iterm2`：通过 OSC 1337 内联 PNG 推送像素帧，覆盖不支持 KGP 的 iTerm2 版本。
//! - `Sixel`：RGBA → 量化调色板 → Sixel DCS，覆盖 mlterm/foot/Contour 等终端。
//! - `Text`：纯 ANSI 真字符（可选中/复制），无像素图形层。
//! - `Ansi`：Unicode 半块字符（▀）+ 24-bit 真彩色降级，全终端可用。
//!
//! 模式由环境变量 / 终端环境自动探测，见 `detect_render_mode`。
//! 所有模式共用 `FrameSink` 通道，平台侧无需关心输出方式。

use crate::metrics::TerminalMetrics;
#[cfg(feature = "iterm2")]
use base64::Engine as _;
use crossterm::{
    cursor::{Hide, MoveTo, Show},
    execute, queue,
    style::{Attribute, Color, SetAttribute, SetBackgroundColor, SetForegroundColor},
    terminal::{Clear, ClearType},
};
#[cfg(feature = "sixel")]
use icy_sixel::SixelImage;
#[cfg(feature = "kgp")]
use kitty_graphics_protocol::{Action, Command, CommandBuilder, CursorPolicy, ImageFormat};
use std::{
    cell::Cell,
    io::{self, Write},
    sync::mpsc,
};

/// 全局 stdout 独占锁。
///
/// `io::stdout()` 的内部锁只保证单次 `write` 原子；`execute!` + `write_all` + `flush`
/// 这样的多步序列之间，渲染线程的帧数据与主线程的 OSC 标题 / OSC 52 剪贴板 /
/// DECSCUSR 光标序列可能互相插入，被终端当成控制指令解析而花屏。所有 stdout
/// 输出段都必须先持有本锁，整段序列写完才释放。
static STDOUT_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// 获取 stdout 独占锁；guard 存活期间本线程对 stdout 的写入不会被其它输出线程插入。
pub(crate) fn stdout_guard() -> parking_lot::MutexGuard<'static, ()> {
    STDOUT_LOCK.lock()
}

/// `stdout_guard` 的闭包便利封装，用于 loop 之外的一次性短序列。
pub(crate) fn with_stdout_lock<T>(f: impl FnOnce() -> T) -> T {
    let _guard = stdout_guard();
    f()
}

/// 终端输出模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderMode {
    /// Kitty 图形协议：原始 RGBA 像素直推。
    Kitty,
    /// 完整 Hybrid：KGP 像素图形层（z=-1）+ 终端真字符文本层（z=0 之上）。
    /// 图形保真与文本可选中兼得。
    Hybrid,
    /// iTerm2 OSC 1337：RGBA 帧编码为 PNG 后内联显示，旧版 iTerm2 的像素降级通道。
    Iterm2,
    /// Sixel：RGBA 帧量化为调色板后编码成 DCS 序列，兼容传统像素终端。
    Sixel,
    /// Sixel Hybrid：正文/菜单/状态栏走终端真字符（编辑流畅、光标与鼠标命中准确），
    /// 仅图片区域用 Sixel 像素输出，兼顾图片保真与编辑体验。
    SixelHybrid,
    /// 纯真字符模式：Scene 字形反查为终端真字符（可选中/复制），
    /// 背景色走 ANSI；没有像素图形层。
    Text,
    /// ANSI 半块字符降级：像素帧采样成 ▀，全终端兼容但文本不可选中。
    Ansi,
}

impl RenderMode {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Kitty => "kitty",
            Self::Hybrid => "hybrid",
            Self::Iterm2 => "iterm2",
            Self::Sixel => "sixel",
            Self::SixelHybrid => "sixel-hybrid",
            Self::Text => "text",
            Self::Ansi => "ansi",
        }
    }
}

/// 探测终端输出模式。
///
/// 优先级：显式环境变量 `RGPUI_TUI_MODE` > stdio 主动能力探测 > 终端环境推断。
/// 图形协议受编译期 feature 门控：未启用 `kgp` / `iterm2` / `sixel` 时，对应的
/// 探测结果会自动退化为 `Text` 真字符，不会把未编译的像素路径选出来。
///
/// 主动探测通过 DA1 / Kitty graphics 查询拿到终端真实应答（见 `capabilities`），
/// 使 Windows Terminal 1.22+ 的 Sixel 等无可靠环境变量的像素协议也能自动启用；
/// 命中 Sixel 时选 `SixelHybrid`（正文真字符 + 仅图片区域 Sixel），避免整屏像素化
/// 拖慢编辑、隐藏光标或让菜单/状态栏被终端缩放裁切；可用 `RGPUI_TUI_MODE=sixel`
/// 强制整屏 Sixel。探测不到应答（tmux、非 TTY、旧终端）时退回环境推断，默认 `Text` 真字符：
/// 它只用 SGR 颜色和普通字符，任何终端都能显示，文字还是终端原生字形，
/// 不会被半块采样放大成色块。Ansi 只在显式 `RGPUI_TUI_MODE=ansi` 时启用。
pub(crate) fn detect_render_mode() -> RenderMode {
    match std::env::var("RGPUI_TUI_MODE").as_deref() {
        Ok("kitty" | "kgp" | "pixel") if cfg!(feature = "kgp") => return RenderMode::Kitty,
        Ok("hybrid") if cfg!(feature = "kgp") => return RenderMode::Hybrid,
        Ok("iterm2" | "iterm" | "osc1337") if cfg!(feature = "iterm2") => {
            return RenderMode::Iterm2;
        }
        Ok("sixel" | "six") if cfg!(feature = "sixel") => return RenderMode::Sixel,
        Ok("sixel-hybrid" | "sixel_hybrid") if cfg!(feature = "sixel") => {
            return RenderMode::SixelHybrid;
        }
        Ok("text" | "chars") => return RenderMode::Text,
        Ok("ansi" | "halfblock") => return RenderMode::Ansi,
        _ => {}
    }

    // 主动能力探测优先于 WT_SESSION 等猜测：Windows Terminal 的 Sixel 应答可靠，
    // 而它不支持 KGP，因此不会误选图形层。
    #[cfg(any(feature = "kgp", feature = "sixel"))]
    if let Some(caps) = crate::capabilities::probe() {
        if caps.kitty && cfg!(feature = "kgp") {
            return RenderMode::Hybrid;
        }
        if caps.sixel && cfg!(feature = "sixel") {
            return RenderMode::SixelHybrid;
        }
    }

    // tmux / screen 的图形协议 passthrough 不通用；Windows Terminal 探测不到
    // 图形协议时走真字符：无需 passthrough，文字保持终端原生字形且可选中。
    if std::env::var_os("TMUX").is_some()
        || std::env::var_os("STY").is_some()
        || std::env::var_os("WT_SESSION").is_some()
    {
        return RenderMode::Text;
    }

    let term = std::env::var("TERM").unwrap_or_default();
    let prog = std::env::var("TERM_PROGRAM").unwrap_or_default();

    // iTerm2 从 3.6.9 起支持 KGP；老版本仍有可靠的 OSC 1337。
    // 版本号拿不到时按旧版处理，避免向未知版本喷 APC。
    let is_iterm2 =
        prog.eq_ignore_ascii_case("iTerm.app") || std::env::var_os("ITERM_SESSION_ID").is_some();
    if is_iterm2 {
        #[cfg(feature = "kgp")]
        if iterm2_supports_kgp() {
            return RenderMode::Kitty;
        }
        #[cfg(feature = "iterm2")]
        {
            return RenderMode::Iterm2;
        }
        #[cfg(not(feature = "iterm2"))]
        {
            return RenderMode::Text;
        }
    }

    let kitty = term.contains("kitty")
        || matches!(prog.as_str(), "kitty" | "WezTerm" | "Ghostty" | "Konsole")
        || std::env::var_os("KITTY_WINDOW_ID").is_some()
        || std::env::var_os("WEZTERM_PANE").is_some()
        || std::env::var_os("GHOSTTY_RESOURCES_DIR").is_some()
        || std::env::var_os("KONSOLE_VERSION").is_some();
    if kitty && cfg!(feature = "kgp") {
        return RenderMode::Kitty;
    }

    // 只认明确的 Sixel 终端；KGP 终端已在上面优先返回，不会被这里抢走。
    // Windows Terminal 的 Sixel 版本无法可靠探测，走 Text，可显式覆盖。
    let sixel = term.contains("sixel")
        || matches!(
            prog.as_str(),
            "mlterm" | "foot" | "contour" | "Contour" | "ctx"
        )
        || std::env::var_os("SIXEL").is_some()
        || std::env::var_os("MLTERM_VERSION").is_some();
    if sixel && cfg!(feature = "sixel") {
        RenderMode::Sixel
    } else {
        RenderMode::Text
    }
}

/// `TERM_PROGRAM_VERSION` 是否 ≥ 3.6.9（iTerm2 的 KGP 起始版本）。
/// 用前导数字解析，兼容 `3.6.9nightly` 之类的尾巴。
#[cfg(feature = "kgp")]
fn iterm2_supports_kgp() -> bool {
    let version = std::env::var("TERM_PROGRAM_VERSION").unwrap_or_default();
    let mut parts = version.split('.');
    let number = |part: Option<&str>| {
        part.and_then(|s| {
            let digits: String = s.chars().take_while(char::is_ascii_digit).collect();
            digits.parse::<u32>().ok()
        })
        .unwrap_or(0)
    };
    let major = number(parts.next());
    let minor = number(parts.next());
    let patch = number(parts.next());
    (major, minor, patch) >= (3, 6, 9)
}

use crate::text_grid::CellChar;

/// 一帧数据：携带 RGBA 或真字符网格，以及当前终端尺寸。
pub(crate) enum FrameMsg {
    /// 像素帧（Kitty / Sixel / iTerm2 / ANSI 半块字符模式共用）。
    Rgba {
        rgba: Vec<u8>,
        width: usize,
        height: usize,
        cols: u16,
        rows: u16,
    },
    /// 真字符帧（Text 模式）。
    Chars {
        cells: Vec<CellChar>,
        cols: u16,
        rows: u16,
    },
    /// 双层帧（Hybrid 模式）：图形层 RGBA + 真字符层，同屏叠加。
    Hybrid {
        rgba: Vec<u8>,
        width: usize,
        height: usize,
        cells: Vec<CellChar>,
        cols: u16,
        rows: u16,
    },
    /// Sixel Hybrid 帧：真字符层 + 仅图片区域的紧凑 RGBA 与字符格矩形。
    SixelHybrid {
        cells: Vec<CellChar>,
        /// 逻辑全屏尺寸（用于换算 cell 像素尺寸）。
        width: usize,
        height: usize,
        cols: u16,
        rows: u16,
        /// 图片区域紧凑 RGBA（逻辑原点 `clip_origin`，尺寸 `clip_size`）。
        image_rgba: std::sync::Arc<Vec<u8>>,
        clip_origin: (usize, usize),
        clip_size: (usize, usize),
        image_rects: Vec<ImageRect>,
    },
}

/// 以字符格为单位的图片区域 `(x0, y0, x1, y1)`，右/下开区间。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ImageRect {
    pub(crate) x0: u16,
    pub(crate) y0: u16,
    pub(crate) x1: u16,
    pub(crate) y1: u16,
}

/// 从平台主循环接收帧的通道。
pub(crate) struct FrameSink {
    pub(crate) tx: mpsc::Sender<FrameMsg>,
    /// 每帧的像素尺寸，窗口侧和这里必须一致。resize 时原地更新。
    pub(crate) pixel_width: Cell<usize>,
    pub(crate) pixel_height: Cell<usize>,
    pub(crate) mode: RenderMode,
    /// 字符格物理像素尺寸，供平台换算逻辑坐标与 resize。
    pub(crate) metrics: Cell<TerminalMetrics>,
}

impl FrameSink {
    /// 启动终端渲染线程；返回 sink 供平台发送帧。
    pub(crate) fn spawn(cols: u16, rows: u16) -> Self {
        let mode = detect_render_mode();
        let metrics = TerminalMetrics::detect(cols, rows, mode);
        let (tx, rx) = mpsc::channel::<FrameMsg>();
        std::thread::Builder::new()
            .name("tui-render".into())
            .spawn(move || match mode {
                #[cfg(feature = "kgp")]
                RenderMode::Kitty => kitty_loop(rx),
                #[cfg(not(feature = "kgp"))]
                RenderMode::Kitty => ansi_loop(rx),
                #[cfg(feature = "kgp")]
                RenderMode::Hybrid => hybrid_loop(rx),
                #[cfg(not(feature = "kgp"))]
                RenderMode::Hybrid => text_loop(rx),
                #[cfg(feature = "iterm2")]
                RenderMode::Iterm2 => iterm2_loop(rx),
                #[cfg(not(feature = "iterm2"))]
                RenderMode::Iterm2 => ansi_loop(rx),
                #[cfg(feature = "sixel")]
                RenderMode::Sixel => sixel_loop(rx),
                #[cfg(not(feature = "sixel"))]
                RenderMode::Sixel => ansi_loop(rx),
                #[cfg(feature = "sixel")]
                RenderMode::SixelHybrid => sixel_hybrid_loop(rx),
                #[cfg(not(feature = "sixel"))]
                RenderMode::SixelHybrid => text_loop(rx),
                RenderMode::Text => text_loop(rx),
                RenderMode::Ansi => ansi_loop(rx),
            })
            .ok();
        Self {
            pixel_width: Cell::new(metrics.pixel_width()),
            pixel_height: Cell::new(metrics.pixel_height()),
            metrics: Cell::new(metrics),
            tx,
            mode,
        }
    }

    /// 终端行列数变化后重新探测并同步像素尺寸。
    ///
    /// 渲染线程不需要单独通知：每帧 FrameMsg 都带 cols/rows 与真实 RGBA 宽高，
    /// 画完自然按新尺寸走；这里只修正平台侧产生帧的尺寸来源。
    pub(crate) fn resize(&self, cols: u16, rows: u16) {
        let metrics = TerminalMetrics::detect(cols, rows, self.mode);
        self.pixel_width.set(metrics.pixel_width());
        self.pixel_height.set(metrics.pixel_height());
        self.metrics.set(metrics);
    }
}

#[cfg(feature = "kgp")]
const BASE_IMAGE_ID: u32 = 1;
/// 虚拟图像 tile 的稳定 ID 起点：`id = OVERLAY_IMAGE_ID + tile_index`。
/// 固定映射让同一 tile 反复变化只需重传该 ID，不再受 slot 分配/复用上限约束。
#[cfg(feature = "kgp")]
const OVERLAY_IMAGE_ID: u32 = 2;
/// 每个 tile 占多少字符格；cell 对齐保证 KGP placement 精确铺满。
#[cfg(feature = "kgp")]
const TILE_CELL_COLS: usize = 4;
#[cfg(feature = "kgp")]
const TILE_CELL_ROWS: usize = 2;
/// 虚拟图像数量上限，防止超大终端耗尽 image ID / 终端侧资源。
#[cfg(feature = "kgp")]
const MAX_VIRTUAL_TILES: usize = 2048;

/// 像素矩形（右/下开区间）。
#[cfg(feature = "kgp")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DirtyRect {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

/// cell 对齐的虚拟图像网格：帧被切成固定 tile，每块独立缓存为一张 KGP image。
#[cfg(feature = "kgp")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TileGrid {
    cols: usize,
    rows: usize,
    /// 每个 tile 覆盖的字符格跨度；超大终端合并 tile 时按倍增长，保证覆盖整帧。
    tile_cols: usize,
    tile_rows: usize,
    cell_w: usize,
    cell_h: usize,
    width: usize,
    height: usize,
}

#[cfg(feature = "kgp")]
impl TileGrid {
    fn new(width: usize, height: usize, cell_w: usize, cell_h: usize) -> Self {
        let cw = cell_w.max(1);
        let ch = cell_h.max(1);
        let mut cols = (width / cw).div_ceil(TILE_CELL_COLS).max(1);
        let mut rows = (height / ch).div_ceil(TILE_CELL_ROWS).max(1);
        let mut tile_cols = TILE_CELL_COLS;
        let mut tile_rows = TILE_CELL_ROWS;
        // MAX_VIRTUAL_TILES 此前只用于 diff 退化判断，构造时仍可能分配上万个 ID。
        // 超大终端按较长边折半合并 tile，同时把 tile 的格跨度翻倍，避免只覆盖左上角。
        while cols.saturating_mul(rows) > MAX_VIRTUAL_TILES {
            if cols >= rows {
                cols = cols.div_ceil(2);
                tile_cols *= 2;
            } else {
                rows = rows.div_ceil(2);
                tile_rows *= 2;
            }
        }
        Self {
            cols,
            rows,
            tile_cols,
            tile_rows,
            cell_w: cw,
            cell_h: ch,
            width,
            height,
        }
    }

    fn len(self) -> usize {
        self.cols * self.rows
    }

    /// tile 的像素矩形，边缘 tile 会被裁剪到帧尺寸。
    fn rect(self, index: usize) -> DirtyRect {
        let tx = index % self.cols;
        let ty = index / self.cols;
        DirtyRect {
            x0: (tx * self.tile_cols * self.cell_w).min(self.width),
            y0: (ty * self.tile_rows * self.cell_h).min(self.height),
            x1: ((tx + 1) * self.tile_cols * self.cell_w).min(self.width),
            y1: ((ty + 1) * self.tile_rows * self.cell_h).min(self.height),
        }
    }
}

/// tile 差异：无变化 / 变化 tile 的 index 列表 / 需要全量重传。
#[cfg(feature = "kgp")]
#[derive(Debug)]
enum TileDiff {
    Clean,
    Changed(Vec<usize>),
    Full,
}

/// 逐 tile 比较两帧。变化 tile 超过总数一半（或超上限）就全量，
/// 避免零散变化导致大量小 image 反而比一张底图更贵。
#[cfg(feature = "kgp")]
fn diff_tiles(prev: &[u8], curr: &[u8], grid: TileGrid) -> TileDiff {
    if prev.len() != curr.len() || prev.is_empty() || grid.len() == 0 {
        return TileDiff::Full;
    }
    let mut changed = Vec::new();
    for index in 0..grid.len() {
        let rect = grid.rect(index);
        let mut dirty = false;
        for y in rect.y0..rect.y1 {
            let base = (y * grid.width + rect.x0) * 4;
            let end = base + (rect.x1 - rect.x0) * 4;
            if prev[base..end] != curr[base..end] {
                dirty = true;
                break;
            }
        }
        if dirty {
            changed.push(index);
        }
    }
    if changed.is_empty() {
        TileDiff::Clean
    } else if changed.len() > grid.len() / 2 || changed.len() > MAX_VIRTUAL_TILES {
        TileDiff::Full
    } else {
        TileDiff::Changed(changed)
    }
}

/// 旧的单 bbox diff，仅保留作对照测试；生产路径已改为 tile diff。
#[cfg(all(test, feature = "kgp"))]
#[derive(Debug)]
enum FrameDiff {
    Clean,
    Partial(DirtyRect),
    Full,
}

#[cfg(all(test, feature = "kgp"))]
fn diff_frames(prev: &[u8], curr: &[u8], width: usize) -> FrameDiff {
    if prev.len() != curr.len() || width == 0 || prev.is_empty() {
        return FrameDiff::Full;
    }
    let limit = prev.len() / 4 / 4;
    let mut changed = 0usize;
    let mut x0 = usize::MAX;
    let mut y0 = usize::MAX;
    let mut x1 = 0usize;
    let mut y1 = 0usize;
    for (i, (a, b)) in prev
        .as_chunks::<4>()
        .0
        .iter()
        .zip(curr.as_chunks::<4>().0.iter())
        .enumerate()
    {
        if a == b {
            continue;
        }
        changed += 1;
        if changed > limit {
            return FrameDiff::Full;
        }
        let x = i % width;
        let y = i / width;
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x + 1);
        y1 = y1.max(y + 1);
    }
    if x0 == usize::MAX {
        FrameDiff::Clean
    } else {
        FrameDiff::Partial(DirtyRect { x0, y0, x1, y1 })
    }
}

#[cfg(feature = "kgp")]
fn extract_rect(rgba: &[u8], width: usize, rect: DirtyRect) -> Vec<u8> {
    let rw = rect.x1 - rect.x0;
    let rh = rect.y1 - rect.y0;
    let mut out = vec![0u8; rw * rh * 4];
    for y in 0..rh {
        let src = ((rect.y0 + y) * width + rect.x0) * 4;
        let dst = y * rw * 4;
        out[dst..dst + rw * 4].copy_from_slice(&rgba[src..src + rw * 4]);
    }
    out
}

#[cfg(feature = "kgp")]
fn send_chunks(stdout: &mut io::Stdout, cmd: Command, data: &[u8]) -> bool {
    let chunks = match cmd.serialize_chunked(data) {
        Ok(chunks) => chunks,
        Err(_) => return false,
    };
    for chunk in chunks {
        if stdout.write_all(chunk.as_bytes()).is_err() {
            return false;
        }
    }
    true
}

/// KGP 会话状态：上一帧 + cell 对齐的 tile 虚拟图像网格。
///
/// KGP 语义依据（docs）：
/// - 同 ID 重传会删除该 image 的所有 placement，所以 tile 每次传完都要重新 place；
/// - 同 z 时 image ID 更大者层级更高，所以 tile ID(2+) 天然盖在底图 ID(1) 上；
/// - `X/Y` 是 cell 内像素偏移，跨 cell 定位靠光标 `MoveTo` + `C=1`。
///
/// 与旧的单 bbox overlay 相比，固定 tile 网格有两个优势：
/// 1. 多处分散变化只重传各自 tile，不受「包围盒膨胀 → 全量」退化影响；
/// 2. tile ID 固定映射，终端侧形成真正的虚拟图像缓存，重复区域无需重新分配 ID。
#[cfg(feature = "kgp")]
struct KgpRenderer {
    prev: Vec<u8>,
    z: i32,
    cell_w: usize,
    cell_h: usize,
    grid: Option<TileGrid>,
    /// 已经上传过的 tile index；resize / 全量时按此精确删除，避免盲删整个 ID 段。
    live_tiles: Vec<usize>,
    debug: bool,
}

#[cfg(feature = "kgp")]
impl KgpRenderer {
    fn new(z: i32, cell_w: usize, cell_h: usize) -> Self {
        Self {
            prev: Vec::new(),
            z,
            cell_w,
            cell_h,
            grid: None,
            live_tiles: Vec::new(),
            debug: std::env::var_os("RGPUI_TUI_DEBUG").is_some(),
        }
    }

    fn render(
        &mut self,
        stdout: &mut io::Stdout,
        rgba: Vec<u8>,
        width: usize,
        height: usize,
        cols: u16,
        rows: u16,
    ) {
        let expected = width * height * 4;
        if rgba.len() < expected || cols == 0 || rows == 0 {
            return;
        }
        let frame = &rgba[..expected];
        let grid = TileGrid::new(width, height, self.cell_w, self.cell_h);
        // 网格变化（resize / 首次）必须重建底图，旧 tile placement 已失效。
        let diff = if self.grid != Some(grid) {
            TileDiff::Full
        } else {
            diff_tiles(&self.prev, frame, grid)
        };
        if self.debug {
            eprintln!(
                "[kgp] diff={} grid={}x{} live_tiles={}",
                match &diff {
                    TileDiff::Clean => "clean",
                    TileDiff::Changed(_) => "tiles",
                    TileDiff::Full => "full",
                },
                grid.cols,
                grid.rows,
                self.live_tiles.len()
            );
        }
        let ok = match diff {
            TileDiff::Clean => true,
            TileDiff::Full => self.full(stdout, frame, grid),
            TileDiff::Changed(tiles) => {
                let mut ok = true;
                for index in tiles {
                    if !self.tile(stdout, frame, grid, index) {
                        ok = false;
                        break;
                    }
                }
                ok
            }
        };
        if !ok {
            // 增量失败就全量兜底，避免画面卡在旧状态。
            let _ = self.full(stdout, frame, grid);
        }
        let _ = stdout.flush();
        // 直接接管所有权，不拷贝整帧。
        self.prev = rgba;
    }

    /// 全量底图：删掉已缓存的 tile，再用 a=T 覆盖底图，重置网格。
    fn full(&mut self, stdout: &mut io::Stdout, frame: &[u8], grid: TileGrid) -> bool {
        for &index in &self.live_tiles {
            let id = OVERLAY_IMAGE_ID + index as u32;
            if let Ok(seq) = Command::delete_by_id(id).serialize(&[]) {
                let _ = stdout.write_all(seq.as_bytes());
            }
        }
        if let Ok(seq) = Command::delete_by_id(BASE_IMAGE_ID).serialize(&[]) {
            let _ = stdout.write_all(seq.as_bytes());
        }
        self.live_tiles.clear();
        self.grid = Some(grid);
        let cmd = CommandBuilder::new()
            .action(Action::TransmitAndDisplay)
            .format(ImageFormat::Rgba)
            .dimensions(grid.width as u32, grid.height as u32)
            .image_id(BASE_IMAGE_ID)
            .placement_id(BASE_IMAGE_ID)
            .display_area(
                (grid.width / grid.cell_w) as u32,
                (grid.height / grid.cell_h) as u32,
            )
            .quiet(2)
            .z_index(self.z)
            .cursor_policy(CursorPolicy::NoMove)
            .build();
        let _ = execute!(stdout, MoveTo(0, 0));
        send_chunks(stdout, cmd, frame)
    }

    /// 更新一个 tile：a=t 重传像素到稳定 ID，再 a=p 放回固定 cell 位置。
    fn tile(
        &mut self,
        stdout: &mut io::Stdout,
        frame: &[u8],
        grid: TileGrid,
        index: usize,
    ) -> bool {
        let id = OVERLAY_IMAGE_ID + index as u32;
        let rect = grid.rect(index);
        let sub = extract_rect(frame, grid.width, rect);
        let rw = rect.x1 - rect.x0;
        let rh = rect.y1 - rect.y0;
        let tx = CommandBuilder::new()
            .action(Action::Transmit)
            .format(ImageFormat::Rgba)
            .dimensions(rw as u32, rh as u32)
            .image_id(id)
            .quiet(2)
            .build();
        if !send_chunks(stdout, tx, &sub) {
            return false;
        }

        let place = CommandBuilder::new()
            .action(Action::Place)
            .image_id(id)
            .placement_id(id)
            .display_area((rw / grid.cell_w) as u32, (rh / grid.cell_h) as u32)
            .quiet(2)
            .z_index(self.z)
            .cursor_policy(CursorPolicy::NoMove)
            .build();
        let _ = execute!(
            stdout,
            MoveTo(
                (rect.x0 / grid.cell_w) as u16,
                (rect.y0 / grid.cell_h) as u16
            )
        );
        let Ok(seq) = place.serialize(&[]) else {
            return false;
        };
        if stdout.write_all(seq.as_bytes()).is_err() {
            return false;
        }
        if !self.live_tiles.contains(&index) {
            self.live_tiles.push(index);
        }
        true
    }

    fn cleanup(&self, stdout: &mut io::Stdout) {
        for &index in &self.live_tiles {
            let id = OVERLAY_IMAGE_ID + index as u32;
            if let Ok(seq) = Command::delete_by_id(id).serialize(&[]) {
                let _ = stdout.write_all(seq.as_bytes());
            }
        }
        if let Ok(seq) = Command::delete_by_id(BASE_IMAGE_ID).serialize(&[]) {
            let _ = stdout.write_all(seq.as_bytes());
        }
        let _ = stdout.flush();
    }
}

/// Kitty 图形协议模式：把每帧 RGBA 作为图像推到终端。
#[cfg(feature = "kgp")]
fn kitty_loop(rx: mpsc::Receiver<FrameMsg>) {
    let mut stdout = io::stdout();
    with_stdout_lock(|| {
        let _ = execute!(stdout, Hide);
    });
    let mut renderer = KgpRenderer::new(0, 10, 20);
    // Pixel 模式的 cell 尺寸由 metrics 探测，从首帧反推更准确。
    let mut cell = None;

    for msg in rx {
        let FrameMsg::Rgba {
            rgba,
            width,
            height,
            cols,
            rows,
        } = msg
        else {
            continue;
        };
        if cell.is_none() && cols > 0 && rows > 0 {
            cell = Some((width / cols as usize, height / rows as usize));
        }
        if let Some((cw, ch)) = cell {
            renderer.cell_w = cw.max(1);
            renderer.cell_h = ch.max(1);
        }
        let _guard = stdout_guard();
        renderer.render(&mut stdout, rgba, width, height, cols, rows);
    }

    with_stdout_lock(|| {
        let _ = execute!(stdout, Show);
        renderer.cleanup(&mut stdout);
    });
}

/// iTerm2 OSC 1337 模式：RGBA → PNG → base64 → 内联图像。
///
/// OSC 1337 没有 KGP 的 z-order / 虚拟图像复用，因此这里只做帧级去重：
/// 静态帧零输出，变化帧整屏重画。细节见 `build_iterm2_sequence`。
#[cfg(feature = "iterm2")]
fn iterm2_loop(rx: mpsc::Receiver<FrameMsg>) {
    let mut stdout = io::stdout();
    with_stdout_lock(|| {
        let _ = execute!(stdout, Hide);
    });
    let debug = std::env::var_os("RGPUI_TUI_DEBUG").is_some();
    let mut prev: Vec<u8> = Vec::new();
    let mut prev_size: Option<(u16, u16)> = None;

    for msg in rx {
        let FrameMsg::Rgba {
            rgba,
            width,
            height,
            cols,
            rows,
        } = msg
        else {
            continue;
        };
        let expected = width.saturating_mul(height).saturating_mul(4);
        if rgba.len() < expected || cols == 0 || rows == 0 {
            continue;
        }
        // 帧级去重：静止画面不再重传 PNG。尺寸变化必须优先于内容去重——
        // 80×24 → 96×20 可能像素总数相同，跳过会让旧画面残留在终端上。
        if frame_unchanged(&prev, prev_size, &rgba, cols, rows) {
            continue;
        }

        let png = match encode_png(&rgba[..expected], width as u32, height as u32) {
            Ok(png) => png,
            Err(error) => {
                if debug {
                    eprintln!("[iterm2] png encode failed: {error}");
                }
                continue;
            }
        };
        let seq = build_iterm2_sequence(&png, cols, rows);
        let _guard = stdout_guard();

        if prev_size != Some((cols, rows)) {
            let _ = execute!(stdout, MoveTo(0, 0), Clear(ClearType::FromCursorDown));
        } else {
            let _ = execute!(stdout, MoveTo(0, 0));
        }
        if stdout.write_all(&seq).is_err() && debug {
            eprintln!("[iterm2] write failed");
        }
        let _ = stdout.flush();

        if debug {
            eprintln!(
                "[iterm2] frame {}x{} -> {}x{} cells, png={}B, seq={}B",
                width,
                height,
                cols,
                rows,
                png.len(),
                seq.len()
            );
        }
        prev = rgba;
        prev_size = Some((cols, rows));
    }

    with_stdout_lock(|| {
        let _ = execute!(stdout, Show);
    });
}

/// RGBA 帧编码为 PNG。iTerm2 内联图像接受 PNG，避免把原始 RGBA 塞进 OSC。
#[cfg(feature = "iterm2")]
fn encode_png(rgba: &[u8], width: u32, height: u32) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder
            .write_header()
            .map_err(|e| io::Error::other(e.to_string()))?;
        writer
            .write_image_data(rgba)
            .map_err(|e| io::Error::other(e.to_string()))?;
    }
    Ok(out)
}

/// 构造 OSC 1337 内联图像序列。
///
/// 参数取自 iTerm2 官方协议：`width`/`height` 用字符格数，`preserveAspectRatio=0`
/// 让物理像素帧精确铺满 `cols×rows` 格；`inline=1` 表示直接显示而非下载。
/// 数据用标准 base64，BEL(0x07) 结尾；ST(`ESC \`) 也可，但 BEL 更省字节。
#[cfg(feature = "iterm2")]
fn build_iterm2_sequence(png: &[u8], cols: u16, rows: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(png.len() / 3 * 4 + 80);
    out.extend_from_slice(
        format!("\x1b]1337;File=inline=1;width={cols};height={rows};preserveAspectRatio=0:")
            .as_bytes(),
    );
    out.extend_from_slice(
        base64::engine::general_purpose::STANDARD
            .encode(png)
            .as_bytes(),
    );
    out.push(0x07);
    out
}

/// Sixel 模式：RGBA → 量化调色板 → Sixel DCS，兼容 mlterm/foot/Contour 等终端。
///
/// Sixel 没有 KGP 的 z-order / 图片复用，也不支持 OSC 1337 那种内联 PNG；
/// 这里与 iTerm2 路径一样只做帧级去重：静止帧零输出，变化帧移动光标后重画。
#[cfg(feature = "sixel")]
fn sixel_loop(rx: mpsc::Receiver<FrameMsg>) {
    let mut stdout = io::stdout();
    with_stdout_lock(|| {
        let _ = execute!(stdout, Hide);
    });
    let debug = std::env::var_os("RGPUI_TUI_DEBUG").is_some();
    let mut prev: Vec<u8> = Vec::new();
    let mut prev_size: Option<(u16, u16)> = None;

    for msg in rx {
        let FrameMsg::Rgba {
            rgba,
            width,
            height,
            cols,
            rows,
        } = msg
        else {
            continue;
        };
        let expected = width.saturating_mul(height).saturating_mul(4);
        if rgba.len() < expected || cols == 0 || rows == 0 {
            continue;
        }
        if frame_unchanged(&prev, prev_size, &rgba, cols, rows) {
            continue;
        }

        let image = SixelImage::from_rgba(rgba[..expected].to_vec(), width, height);
        let seq = match image.encode() {
            Ok(seq) => seq,
            Err(error) => {
                if debug {
                    eprintln!("[sixel] encode failed: {error}");
                }
                continue;
            }
        };
        let _guard = stdout_guard();

        if prev_size != Some((cols, rows)) {
            let _ = execute!(stdout, MoveTo(0, 0), Clear(ClearType::FromCursorDown));
        } else {
            let _ = execute!(stdout, MoveTo(0, 0));
        }
        if stdout.write_all(seq.as_bytes()).is_err() && debug {
            eprintln!("[sixel] write failed");
        }
        let _ = stdout.flush();

        if debug {
            eprintln!(
                "[sixel] frame {}x{} -> {}x{} cells, sixel={}B",
                width,
                height,
                cols,
                rows,
                seq.len()
            );
        }
        prev = rgba;
        prev_size = Some((cols, rows));
    }

    with_stdout_lock(|| {
        let _ = execute!(stdout, Show);
    });
}

/// Sixel Hybrid 模式：正文/菜单/状态栏由终端真字符输出（编辑流畅、文字清晰、
/// 鼠标命中准确），仅图片区域用 Sixel 描绘真实位图。
///
/// 每帧先用相邻背景色把图片格刷成空格（顺带擦掉旧 Sixel），再按脏格输出字符层；
/// 最后只重编码内容发生变化的图片矩形，静止图片零 Sixel 输出。
#[cfg(feature = "sixel")]
fn sixel_hybrid_loop(rx: mpsc::Receiver<FrameMsg>) {
    let mut stdout = io::stdout();
    with_stdout_lock(|| {
        let _ = execute!(stdout, Hide);
    });
    let debug = std::env::var_os("RGPUI_TUI_DEBUG").is_some();
    let mut char_state = CharFrameState::default();
    let mut prev_images: Vec<(ImageRect, Vec<u8>)> = Vec::new();

    for msg in rx {
        let FrameMsg::SixelHybrid {
            image_rgba,
            width,
            height,
            mut cells,
            cols,
            rows,
            clip_origin: (clip_x0, clip_y0),
            clip_size: (clip_w, clip_h),
            image_rects,
        } = msg
        else {
            continue;
        };
        let cols = cols as usize;
        let rows = rows as usize;
        if cols == 0 || rows == 0 || width == 0 || height == 0 || cells.len() < cols * rows {
            continue;
        }
        let cell_w = width / cols;
        let cell_h = height / rows;
        if cell_w == 0 || cell_h == 0 {
            continue;
        }
        if !image_rects.is_empty()
            && (clip_w == 0 || clip_h == 0 || image_rgba.len() < clip_w * clip_h * 4)
        {
            continue;
        }

        // 取最近的非图片格背景色，图片格刷空格以清掉旧 Sixel、露出底色。
        let bg = background_near_images(&cells, &image_rects, cols, rows);
        let blank = CellChar::with_background(bg);
        for rect in &image_rects {
            for y in rect.y0 as usize..(rect.y1 as usize).min(rows) {
                for x in rect.x0 as usize..(rect.x1 as usize).min(cols) {
                    cells[y * cols + x] = blank.clone();
                }
            }
        }

        let _guard = stdout_guard();
        // 尺寸变化时的全屏清屏必须在 Sixel 之前，否则会把刚画出的位图清掉。
        if char_state.size != Some((cols, rows)) {
            let _ = queue!(stdout, MoveTo(0, 0), Clear(ClearType::FromCursorDown));
            char_state.cells = vec![CellChar::default(); cols * rows];
            char_state.size = Some((cols, rows));
        }
        // 先把图片格在字符层基线中置为空格：紧随其后的 render_char_frame
        // 只会重绘真正有文字/浮层的格，从而让菜单、弹窗覆盖在 Sixel 位图之上。
        for rect in &image_rects {
            for y in rect.y0 as usize..(rect.y1 as usize).min(rows) {
                for x in rect.x0 as usize..(rect.x1 as usize).min(cols) {
                    char_state.cells[y * cols + x] = blank.clone();
                }
            }
        }

        let mut next_images = Vec::with_capacity(image_rects.len());
        for rect in image_rects {
            // 图片区域是紧凑裁剪缓冲，先把 cell 矩形换算到其中的像素坐标。
            let (gx0, gy0) = (rect.x0 as usize * cell_w, rect.y0 as usize * cell_h);
            let (gx1, gy1) = (
                (rect.x1 as usize * cell_w).min(width),
                (rect.y1 as usize * cell_h).min(height),
            );
            let x0 = gx0.saturating_sub(clip_x0).min(clip_w);
            let y0 = gy0.saturating_sub(clip_y0).min(clip_h);
            let x1 = gx1.saturating_sub(clip_x0).min(clip_w);
            let y1 = gy1.saturating_sub(clip_y0).min(clip_h);
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            let row_bytes = (x1 - x0) * 4;
            let mut pixels = Vec::with_capacity(row_bytes * (y1 - y0));
            for y in y0..y1 {
                let start = (y * clip_w + x0) * 4;
                pixels.extend_from_slice(&image_rgba[start..start + row_bytes]);
            }
            if !prev_images
                .iter()
                .any(|(prev_rect, prev_pixels)| *prev_rect == rect && *prev_pixels == pixels)
            {
                let image = SixelImage::from_rgba(pixels.clone(), x1 - x0, y1 - y0);
                match image.encode() {
                    Ok(seq) => {
                        let _ = queue!(stdout, MoveTo(rect.x0, rect.y0));
                        let _ = stdout.write_all(seq.as_bytes());
                    }
                    Err(error) if debug => eprintln!("[sixel-hybrid] encode failed: {error}"),
                    Err(_) => {}
                }
            }
            next_images.push((rect, pixels));
        }
        // 最后输出字符层：菜单、路径浮层与提示弹窗的文字在 Sixel 位图之上，
        // 不再被图片白色背景盖住；图片区域基线已置为空格，静止帧几乎零字符输出。
        let _ = render_char_frame(&mut stdout, &mut char_state, &cells, cols, rows, false);
        let _ = stdout.flush();
        prev_images = next_images;
    }

    with_stdout_lock(|| {
        let _ = execute!(stdout, Show);
    });
}

/// 找第一个不在图片矩形内的字符格背景色，作为图片格的底色。
#[cfg(feature = "sixel")]
fn background_near_images(
    cells: &[CellChar],
    rects: &[ImageRect],
    cols: usize,
    rows: usize,
) -> [u8; 3] {
    let covered = |x: usize, y: usize| {
        rects.iter().any(|r| {
            x >= r.x0 as usize && x < r.x1 as usize && y >= r.y0 as usize && y < r.y1 as usize
        })
    };
    for y in 0..rows {
        for x in 0..cols {
            if !covered(x, y) {
                return cells[y * cols + x].bg;
            }
        }
    }
    [255, 255, 255]
}

#[derive(Default)]
struct CharFrameState {
    cells: Vec<CellChar>,
    size: Option<(usize, usize)>,
}

fn render_char_frame<W: Write>(
    output: &mut W,
    state: &mut CharFrameState,
    cells: &[CellChar],
    cols: usize,
    rows: usize,
    hybrid: bool,
) -> io::Result<()> {
    if cols == 0 || rows == 0 || cells.len() < cols * rows {
        return Ok(());
    }
    if state.size != Some((cols, rows)) {
        queue!(output, MoveTo(0, 0), Clear(ClearType::FromCursorDown))?;
        state.cells = vec![CellChar::default(); cols * rows];
        state.size = Some((cols, rows));
    }

    let mut last_fg = None;
    let mut last_bg = None;
    let mut last_underline = None;
    let mut last_bold = None;
    let mut last_italic = None;
    let mut wrote_any = false;
    for row in 0..rows {
        let mut col = 0;
        while col < cols {
            let index = row * cols + col;
            let cell = &cells[index];
            if cell.is_continuation() {
                if cell != &state.cells[index] {
                    queue!(output, MoveTo(col as u16, row as u16))?;
                    let fg = to_color(cell.fg);
                    let bg = if hybrid {
                        Color::Reset
                    } else {
                        to_color(cell.bg)
                    };
                    if last_fg != Some(fg) {
                        queue!(output, SetForegroundColor(fg))?;
                        last_fg = Some(fg);
                    }
                    if last_bg != Some(bg) {
                        queue!(output, SetBackgroundColor(bg))?;
                        last_bg = Some(bg);
                    }
                    if last_underline != Some(cell.underline) {
                        let attribute = if cell.underline {
                            Attribute::Underlined
                        } else {
                            Attribute::NoUnderline
                        };
                        queue!(output, SetAttribute(attribute))?;
                        last_underline = Some(cell.underline);
                    }
                    // continuation 格的样式恒为默认，切换回来避免串味到下一格。
                    if last_bold != Some(false) {
                        queue!(output, SetAttribute(Attribute::NormalIntensity))?;
                        last_bold = Some(false);
                    }
                    if last_italic != Some(false) {
                        queue!(output, SetAttribute(Attribute::NoItalic))?;
                        last_italic = Some(false);
                    }
                    write!(output, " ")?;
                    wrote_any = true;
                }
                col += 1;
                continue;
            }
            if cell == &state.cells[index] {
                col += 1;
                continue;
            }

            queue!(output, MoveTo(col as u16, row as u16))?;
            let anchor = &cells[index];
            let (underline, bold, italic) = (anchor.underline, anchor.bold, anchor.italic);
            while col < cols {
                let index = row * cols + col;
                let cell = &cells[index];
                if cell.is_continuation()
                    || cell == &state.cells[index]
                    || cell.underline != underline
                    || cell.bold != bold
                    || cell.italic != italic
                {
                    break;
                }
                let fg = to_color(cell.fg);
                let bg = if hybrid {
                    Color::Reset
                } else {
                    to_color(cell.bg)
                };
                if last_fg != Some(fg) {
                    queue!(output, SetForegroundColor(fg))?;
                    last_fg = Some(fg);
                }
                if last_bg != Some(bg) {
                    queue!(output, SetBackgroundColor(bg))?;
                    last_bg = Some(bg);
                }
                if last_underline != Some(cell.underline) {
                    let attribute = if cell.underline {
                        Attribute::Underlined
                    } else {
                        Attribute::NoUnderline
                    };
                    queue!(output, SetAttribute(attribute))?;
                    last_underline = Some(cell.underline);
                }
                if last_bold != Some(cell.bold) {
                    let attribute = if cell.bold {
                        Attribute::Bold
                    } else {
                        Attribute::NormalIntensity
                    };
                    queue!(output, SetAttribute(attribute))?;
                    last_bold = Some(cell.bold);
                }
                if last_italic != Some(cell.italic) {
                    let attribute = if cell.italic {
                        Attribute::Italic
                    } else {
                        Attribute::NoItalic
                    };
                    queue!(output, SetAttribute(attribute))?;
                    last_italic = Some(cell.italic);
                }
                cell.write_text(output)?;
                wrote_any = true;
                col += cell.width();
            }
        }
    }
    if wrote_any {
        queue!(
            output,
            SetForegroundColor(Color::Reset),
            SetBackgroundColor(Color::Reset),
            SetAttribute(Attribute::NormalIntensity),
            SetAttribute(Attribute::NoItalic),
            SetAttribute(Attribute::NoUnderline)
        )?;
        output.flush()?;
    }
    state.cells = cells.to_vec();
    Ok(())
}

/// Hybrid 模式：KGP 图形层在文字下方（z=-1），终端真字符层在上方。
///
/// 文字层不设置背景色（`Color::Reset`），让像素图形从文字背后透出；
/// 只重写脏格，未变化的字符保持原样。这是「图形保真 + 文本可选中」的叠加形态。
#[cfg(feature = "kgp")]
fn hybrid_loop(rx: mpsc::Receiver<FrameMsg>) {
    let mut stdout = io::stdout();
    with_stdout_lock(|| {
        let _ = execute!(stdout, Hide);
    });
    let mut text_state = CharFrameState::default();
    let mut renderer = KgpRenderer::new(-1, 10, 20);

    for msg in rx {
        let FrameMsg::Hybrid {
            rgba,
            width,
            height,
            cells,
            cols,
            rows,
        } = msg
        else {
            continue;
        };
        if cols == 0 || rows == 0 || cells.len() < cols as usize * rows as usize {
            continue;
        }
        let cols = cols as usize;
        let rows = rows as usize;

        // 图形层：z=-1 → 画在终端文字下方，默认背景 cell 不会遮挡它。
        // 帧 diff 在这里完成：静态帧不产生任何 KGP 输出，局部变化只传脏矩形。
        renderer.cell_w = width.max(1) / cols.max(1);
        renderer.cell_h = height.max(1) / rows.max(1);
        let _guard = stdout_guard();
        renderer.render(&mut stdout, rgba, width, height, cols as u16, rows as u16);
        let _ = render_char_frame(&mut stdout, &mut text_state, &cells, cols, rows, true);
    }

    with_stdout_lock(|| {
        let _ = execute!(stdout, Show);
        renderer.cleanup(&mut stdout);
    });
}

/// ANSI 半块字符降级模式：每字符格取上下两个采样点。
fn ansi_loop(rx: mpsc::Receiver<FrameMsg>) {
    let mut stdout = io::stdout();
    with_stdout_lock(|| {
        let _ = execute!(stdout, Hide);
    });
    let mut prev: Vec<u8> = Vec::new();
    let mut prev_size: Option<(u16, u16)> = None;
    for msg in rx {
        let FrameMsg::Rgba {
            rgba,
            width,
            height,
            cols,
            rows,
        } = msg
        else {
            continue;
        };
        let expected = width * height * 4;
        if rgba.len() < expected || cols == 0 || rows == 0 {
            continue;
        }
        // 帧级去重：静态画面不再整屏重绘；尺寸变化优先，避免同像素数 resize 残留。
        if frame_unchanged(&prev, prev_size, &rgba, cols, rows) {
            continue;
        }
        let pw = width;
        let cell_w = pw / cols as usize;
        let cell_h = height / rows as usize;
        if cell_w == 0 || cell_h == 0 {
            continue;
        }
        let _guard = stdout_guard();
        let _ = execute!(stdout, MoveTo(0, 0), Clear(ClearType::FromCursorDown));
        let mut prev_bg: Option<Color> = None;
        let mut prev_fg: Option<Color> = None;
        for row in 0..rows as usize {
            let _ = execute!(stdout, MoveTo(0, row as u16));
            for col in 0..cols as usize {
                // 每半块取「最不像背景」的像素，而不是单点或纯平均：
                // 单点会漏掉细笔画，纯平均会把细笔画抹平。正好对应 ▀ 的 fg/bg。
                let x0 = col * cell_w;
                let y0 = row * cell_h;
                let mid = y0 + cell_h / 2;
                let ph = rgba.len() / 4 / pw.max(1);
                let top = sample_block(&rgba, pw, ph, x0, y0, x0 + cell_w, mid);
                let bottom = sample_block(&rgba, pw, ph, x0, mid, x0 + cell_w, y0 + cell_h);
                let fg = to_color(top);
                let bg = to_color(bottom);
                if prev_fg != Some(fg) {
                    let _ = execute!(stdout, SetForegroundColor(fg));
                    prev_fg = Some(fg);
                }
                if prev_bg != Some(bg) {
                    let _ = execute!(stdout, SetBackgroundColor(bg));
                    prev_bg = Some(bg);
                }
                let _ = write!(stdout, "▀");
            }
        }
        let _ = stdout.flush();
        prev = rgba;
        prev_size = Some((cols, rows));
    }
    with_stdout_lock(|| {
        let _ = execute!(stdout, Show);
    });
}

/// 帧级去重：只有内容与字符格尺寸都没变才跳过。
///
/// iTerm2 / Sixel / ANSI 都没有 KGP 的虚拟图像网格自动失效机制，必须显式把
/// `(cols, rows)` 纳入去重键——`80×24 → 96×20` 像素总数相同，但终端布局已变。
fn frame_unchanged(
    prev: &[u8],
    prev_size: Option<(u16, u16)>,
    rgba: &[u8],
    cols: u16,
    rows: u16,
) -> bool {
    prev == rgba && prev_size == Some((cols, rows))
}

/// Text 真字符模式：逐格输出真实字符（可选中/复制），带脏格 diff。
///
/// 与 ANSI 半块模式的区别：这里写的是 Scene 字形反查出的原始字符，
/// 而不是把像素采样成 ▀。背景色用格子的 rgb（由 Quad 提供）。
fn text_loop(rx: mpsc::Receiver<FrameMsg>) {
    let mut stdout = io::stdout();
    with_stdout_lock(|| {
        let _ = execute!(stdout, Hide);
    });
    let mut state = CharFrameState::default();

    for msg in rx {
        // 纯文本构建下 Hybrid 会回退到这里：只画字符层，忽略被裁掉的 KGP 像素层。
        let (cells, cols, rows) = match msg {
            FrameMsg::Chars { cells, cols, rows } => (cells, cols, rows),
            #[cfg(feature = "kgp")]
            FrameMsg::Hybrid {
                cells, cols, rows, ..
            } => (cells, cols, rows),
            #[cfg(not(feature = "kgp"))]
            FrameMsg::Hybrid {
                cells,
                cols,
                rows,
                rgba,
                width,
                height,
            } => {
                // 纯文本构建没有像素层，显式消费这些字段避免 dead_code 警告。
                let _ = (rgba, width, height);
                (cells, cols, rows)
            }
            #[cfg(not(feature = "sixel"))]
            FrameMsg::SixelHybrid {
                cells, cols, rows, ..
            } => (cells, cols, rows),
            _ => continue,
        };
        let _guard = stdout_guard();
        let _ = render_char_frame(
            &mut stdout,
            &mut state,
            &cells,
            cols as usize,
            rows as usize,
            false,
        );
    }
    with_stdout_lock(|| {
        let _ = execute!(stdout, Show);
    });
}

/// 从帧缓冲矩形里挑一个代表色：离区域平均色最远的像素。
///
/// 纯平均会把细笔画抹成背景色（一个 cell 只有上下两个采样点，20px 的字
/// 平均到 10×10 块后几乎看不出）；取「最不像背景」的像素能保住文字笔画，
/// 同时对纯色块仍返回块本身的色。越界部分自动裁掉。
fn sample_block(
    rgba: &[u8],
    width: usize,
    height: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
) -> [u8; 3] {
    let (x0, x1) = (x0.min(width), x1.min(width));
    let (y0, y1) = (y0.min(height), y1.min(height));
    let mut sum = [0u32; 3];
    let mut count = 0u32;
    for y in y0..y1 {
        for x in x0..x1 {
            let idx = (y * width + x) * 4;
            if idx + 2 >= rgba.len() {
                continue;
            }
            sum[0] += rgba[idx] as u32;
            sum[1] += rgba[idx + 1] as u32;
            sum[2] += rgba[idx + 2] as u32;
            count += 1;
        }
    }
    if count == 0 {
        return [0, 0, 0];
    }
    let avg = sum.map(|v| (v / count) as i32);
    let mut best = avg;
    let mut best_dist = -1i64;
    for y in y0..y1 {
        for x in x0..x1 {
            let idx = (y * width + x) * 4;
            if idx + 2 >= rgba.len() {
                continue;
            }
            let px = [rgba[idx] as i32, rgba[idx + 1] as i32, rgba[idx + 2] as i32];
            let dist = px
                .iter()
                .zip(avg.iter())
                .map(|(a, b)| {
                    let d = i64::from(*a - *b);
                    d * d
                })
                .sum::<i64>();
            if dist > best_dist {
                best_dist = dist;
                best = px;
            }
        }
    }
    best.map(|v| v.clamp(0, 255) as u8)
}

fn to_color(rgb: [u8; 3]) -> Color {
    Color::Rgb {
        r: rgb[0],
        g: rgb[1],
        b: rgb[2],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// stdout 输出段必须互斥：持锁期间同线程不可重入，其它线程也拿不到锁。
    /// 全程在测试线程持有锁，不依赖全局锁的空闲状态，避免与其它测试并行干扰。
    #[test]
    fn stdout_output_section_is_exclusive() {
        with_stdout_lock(|| {
            assert!(
                STDOUT_LOCK.try_lock().is_none(),
                "输出段内同一线程不应再次获取 stdout 锁"
            );
            let (tx, rx) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                tx.send(STDOUT_LOCK.try_lock().is_some())
                    .expect("应回传其它线程的加锁结果");
            });
            let other_acquired = rx.recv().expect("应等到其它线程尝试加锁");
            worker.join().expect("探测线程应正常退出");
            assert!(!other_acquired, "输出段内其它线程不应获取 stdout 锁");
        });
    }

    #[test]
    fn underline_cells_emit_sgr_attribute() {
        let white = [255, 255, 255];
        let mut cell = CellChar::with_text("A", white, [0, 0, 0]);
        cell.underline = true;
        let mut output = Vec::new();
        let mut state = CharFrameState::default();
        render_char_frame(&mut output, &mut state, &[cell], 1, 1, false).unwrap();
        let text = String::from_utf8_lossy(&output);
        assert!(text.contains("\x1b[4m"), "下划线格应输出 SGR 4");
        assert!(text.contains('A'));
    }

    #[test]
    fn bold_and_italic_cells_emit_sgr_and_reset_at_end() {
        let white = [255, 255, 255];
        let mut cell = CellChar::with_text("A", white, [0, 0, 0]);
        cell.bold = true;
        cell.italic = true;
        cell.underline = true;
        let mut output = Vec::new();
        let mut state = CharFrameState::default();
        render_char_frame(&mut output, &mut state, &[cell], 1, 1, false).unwrap();
        let text = String::from_utf8_lossy(&output);
        assert!(text.contains("\x1b[1m"), "粗体应输出 SGR 1");
        assert!(text.contains("\x1b[3m"), "斜体应输出 SGR 3");
        assert!(text.contains("\x1b[4m"), "下划线应输出 SGR 4");
        assert!(text.contains("\x1b[22m"), "收尾应复位粗体 SGR 22");
        assert!(text.contains("\x1b[23m"), "收尾应复位斜体 SGR 23");
        assert!(text.contains("\x1b[24m"), "收尾应复位下划线 SGR 24");
    }

    #[test]
    fn sgr_attributes_reset_when_next_cell_is_plain() {
        let white = [255, 255, 255];
        let mut styled = CellChar::with_text("A", white, [0, 0, 0]);
        styled.bold = true;
        let plain = CellChar::with_text("B", white, [0, 0, 0]);
        let mut output = Vec::new();
        let mut state = CharFrameState::default();
        render_char_frame(&mut output, &mut state, &[styled, plain], 2, 1, false).unwrap();
        let text = String::from_utf8_lossy(&output);
        // 新连续段的正常强度必须显式写回，否则粗体会串到 B。
        assert!(text.contains("\x1b[22m"), "普通格前应复位粗体");
        assert!(text.contains('A') && text.contains('B'));
    }

    #[cfg(feature = "kgp")]
    #[test]
    fn tile_grid_never_exceeds_virtual_image_limit() {
        let grid = TileGrid::new(100_000, 100_000, 1, 1);
        assert!(grid.len() <= MAX_VIRTUAL_TILES);
        assert!(grid.cols >= 1 && grid.rows >= 1);
        // 合并 tile 后所有 tile 仍必须完整覆盖整帧，不能只覆盖左上角。
        let covered: usize = (0..grid.len())
            .map(|index| {
                let rect = grid.rect(index);
                (rect.x1 - rect.x0) * (rect.y1 - rect.y0)
            })
            .sum();
        assert_eq!(covered, 100_000 * 100_000);
        let last = grid.rect(grid.len() - 1);
        assert_eq!((last.x1, last.y1), (100_000, 100_000));
        // 非整除尺寸也不能留下尾部缝隙。
        let odd = TileGrid::new(12_345, 6_789, 7, 13);
        assert!(odd.len() <= MAX_VIRTUAL_TILES);
        let covered: usize = (0..odd.len())
            .map(|index| {
                let rect = odd.rect(index);
                (rect.x1 - rect.x0) * (rect.y1 - rect.y0)
            })
            .sum();
        assert_eq!(covered, 12_345 * 6_789);
        // 常规终端保持原网格粒度。
        let normal = TileGrid::new(1200, 600, 10, 20);
        assert_eq!(normal.cols, 30);
        assert_eq!(normal.rows, 15);
    }

    #[test]
    fn frame_dedup_includes_terminal_dimensions() {
        let rgba = vec![7u8; 4];
        assert!(frame_unchanged(&rgba, Some((80, 24)), &rgba, 80, 24));
        assert!(!frame_unchanged(&rgba, None, &rgba, 80, 24));
        // 像素总数不变但行列变化：必须重绘，否则旧画面残留在终端。
        assert!(!frame_unchanged(&rgba, Some((80, 24)), &rgba, 96, 20));
        assert!(!frame_unchanged(&rgba, Some((80, 24)), &[9; 4], 80, 24));
    }

    /// 去掉 ANSI CSI 序列，只保留真正写到终端的字符。
    fn visible_text(bytes: &[u8]) -> String {
        let text = String::from_utf8_lossy(bytes);
        let mut chars = text.chars();
        let mut visible = String::new();
        while let Some(ch) = chars.next() {
            if ch == '\u{1b}' {
                // CSI 以 ESC [ 开头，以 0x40..=0x7E 的最后一个字节结束；
                // '[' 本身也落在这个区间，必须先单独吃掉。
                if chars.next() == Some('[') {
                    for code in chars.by_ref() {
                        if ('@'..='~').contains(&code) {
                            break;
                        }
                    }
                }
            } else {
                visible.push(ch);
            }
        }
        visible
    }

    #[test]
    fn frame_sink_resize_updates_pixel_dimensions() {
        let sink = FrameSink {
            tx: mpsc::channel::<FrameMsg>().0,
            pixel_width: Cell::new(800),
            pixel_height: Cell::new(480),
            mode: RenderMode::Text,
            metrics: Cell::new(TerminalMetrics::detect(80, 24, RenderMode::Text)),
        };
        sink.resize(120, 40);
        let metrics = sink.metrics.get();
        assert_eq!(metrics.cols, 120);
        assert_eq!(metrics.rows, 40);
        assert_eq!(sink.pixel_width.get(), 120 * metrics.cell_w);
        assert_eq!(sink.pixel_height.get(), 40 * metrics.cell_h);
    }

    #[test]
    fn dirty_character_runs_keep_their_terminal_columns() {
        let mut state = CharFrameState::default();
        let mut output = Vec::new();
        let white = [255, 255, 255];
        let first = vec![
            CellChar::with_text("A", white, [0, 0, 0]),
            CellChar::with_text("B", white, [0, 0, 0]),
            CellChar::with_text("C", white, [0, 0, 0]),
        ];
        render_char_frame(&mut output, &mut state, &first, 3, 1, false).unwrap();

        output.clear();
        let second = vec![
            CellChar::with_text("a", white, [0, 0, 0]),
            CellChar::with_text("B", white, [0, 0, 0]),
            CellChar::with_text("c", white, [0, 0, 0]),
        ];
        render_char_frame(&mut output, &mut state, &second, 3, 1, false).unwrap();
        let text = String::from_utf8(output.clone()).unwrap();
        assert!(text.contains("a\x1b[1;3Hc"), "第二个脏格必须从第 3 列开始");

        output.clear();
        render_char_frame(&mut output, &mut state, &second, 3, 1, false).unwrap();
        assert!(output.is_empty(), "静止帧不应产生输出");
    }

    #[test]
    fn graphemes_and_wide_cells_render_without_duplicate_tail_cells() {
        let mut state = CharFrameState::default();
        let mut output = Vec::new();
        let white = [255, 255, 255];
        let cells = vec![
            CellChar::with_text("e\u{301}", white, [0, 0, 0]),
            CellChar::with_text("👩‍💻", white, [0, 0, 0]),
            CellChar::continuation([0, 0, 0]),
            CellChar::default(),
        ];
        render_char_frame(&mut output, &mut state, &cells, 4, 1, false).unwrap();
        let visible = visible_text(&output);
        assert!(visible.contains("e\u{301}👩‍💻"));
        assert!(!visible.contains("👩‍💻 "), "宽字符尾格不应再输出一个空格");

        output.clear();
        let replaced = vec![
            cells[0].clone(),
            CellChar::with_text("X", white, [0, 0, 0]),
            CellChar::default(),
            CellChar::default(),
        ];
        render_char_frame(&mut output, &mut state, &replaced, 4, 1, false).unwrap();
        let visible = visible_text(&output);
        assert!(
            visible.ends_with("X "),
            "窄字符覆盖后应清理原宽字符尾格，实际输出：{visible:?}"
        );
    }

    #[test]
    fn same_cell_count_resize_still_clears_the_screen() {
        let mut state = CharFrameState::default();
        let mut output = Vec::new();
        let cells = vec![CellChar::default(); 6];
        render_char_frame(&mut output, &mut state, &cells, 3, 2, false).unwrap();
        output.clear();
        render_char_frame(&mut output, &mut state, &cells, 2, 3, false).unwrap();
        assert!(
            String::from_utf8(output.clone())
                .unwrap()
                .contains("\x1b[J")
        );
    }

    #[cfg(feature = "iterm2")]
    #[test]
    fn png_roundtrip_preserves_rgba() {
        let rgba = vec![
            16, 18, 24, 255, 126, 231, 135, 255, 139, 148, 158, 255, 0, 0, 0, 0,
        ];
        let png = encode_png(&rgba, 2, 2).expect("PNG 编码应成功");
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");

        let decoder = png::Decoder::new(std::io::Cursor::new(&png));
        let mut reader = decoder.read_info().expect("PNG 头应可解码");
        let mut decoded = vec![0u8; 64];
        let info = reader.next_frame(&mut decoded).expect("PNG 数据应可解码");
        assert_eq!(info.width, 2);
        assert_eq!(info.height, 2);
        assert_eq!(info.color_type, png::ColorType::Rgba);
        assert_eq!(&decoded[..rgba.len()], rgba.as_slice());
    }

    #[cfg(feature = "iterm2")]
    #[test]
    fn iterm2_sequence_has_expected_header_and_bel() {
        let payload = b"\x89PNG\r\n\x1a\n";
        let seq = build_iterm2_sequence(payload, 12, 34);
        let prefix = b"\x1b]1337;File=inline=1;width=12;height=34;preserveAspectRatio=0:";
        assert!(seq.starts_with(prefix), "序列头不符合 OSC 1337 协议");
        assert_eq!(seq.last(), Some(&0x07), "OSC 序列应以 BEL 结尾");
        let encoded = &seq[prefix.len()..seq.len() - 1];
        assert_eq!(
            encoded,
            base64::engine::general_purpose::STANDARD
                .encode(payload)
                .as_bytes()
        );
    }

    #[cfg(feature = "kgp")]
    #[test]
    fn frame_diff_detects_clean_partial_and_full() {
        let mut first = vec![0u8; 4 * 4 * 4];
        for (i, byte) in first.iter_mut().enumerate() {
            *byte = i as u8;
        }
        assert!(matches!(diff_frames(&first, &first, 4), FrameDiff::Clean));

        let mut partial = first.clone();
        partial[(2 * 4 + 3) * 4] ^= 0xff;
        match diff_frames(&first, &partial, 4) {
            FrameDiff::Partial(rect) => {
                assert_eq!((rect.x0, rect.y0, rect.x1, rect.y1), (3, 2, 4, 3));
            }
            other => panic!("期望局部脏矩形，得到 {other:?}"),
        }

        let full = vec![255u8; first.len()];
        assert!(matches!(diff_frames(&first, &full, 4), FrameDiff::Full));
    }

    #[cfg(feature = "kgp")]
    #[test]
    fn tile_grid_snaps_to_cells_and_clips_edges() {
        // 12 列 × 8 行字符格，tile = 4×2 格 → 3×4 = 12 个 tile。
        let grid = TileGrid::new(120, 160, 10, 20);
        assert_eq!((grid.cols, grid.rows), (3, 4));
        assert_eq!(grid.len(), 12);
        assert_eq!(
            grid.rect(0),
            DirtyRect {
                x0: 0,
                y0: 0,
                x1: 40,
                y1: 40
            }
        );
        assert_eq!(
            grid.rect(2),
            DirtyRect {
                x0: 80,
                y0: 0,
                x1: 120,
                y1: 40
            }
        );
        assert_eq!(
            grid.rect(11),
            DirtyRect {
                x0: 80,
                y0: 120,
                x1: 120,
                y1: 160
            }
        );
        // 尺寸不能被 cell 整除时，边缘 tile 仍被裁剪在帧内。
        let clipped = TileGrid::new(125, 165, 10, 20);
        let last = clipped.rect(clipped.len() - 1);
        assert!(last.x1 <= clipped.width && last.y1 <= clipped.height);
    }

    #[cfg(feature = "kgp")]
    #[test]
    fn diff_tiles_isolates_scattered_changes_without_bbox_bloat() {
        let width = 12;
        let height = 8;
        let grid = TileGrid::new(width, height, 1, 1);
        let mut first = vec![0u8; width * height * 4];
        for (i, byte) in first.iter_mut().enumerate() {
            *byte = i as u8;
        }
        assert!(matches!(diff_tiles(&first, &first, grid), TileDiff::Clean));

        // 两个分散在左右角落的单像素变化：旧 bbox 会横跨整帧，tile diff 只报 2 块。
        let mut scattered = first.clone();
        scattered[0] ^= 0xff;
        scattered[(7 * width + 11) * 4] ^= 0xff;
        match diff_tiles(&first, &scattered, grid) {
            TileDiff::Changed(tiles) => {
                assert_eq!(tiles, vec![0, grid.len() - 1]);
            }
            other => panic!("期望两个变化 tile，得到 {other:?}"),
        }

        // 超过一半 tile 变化时退回全量。
        let full = vec![255u8; first.len()];
        assert!(matches!(diff_tiles(&first, &full, grid), TileDiff::Full));
    }

    #[test]
    fn ansi_sampling_keeps_thin_ink_against_background() {
        let mut rgba = vec![0u8; 4 * 4 * 4];
        for px in rgba.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[16, 18, 24, 255]);
        }
        let ink = [126, 231, 135];
        let idx = 6 * 4;
        rgba[idx..idx + 3].copy_from_slice(&ink);

        assert_eq!(sample_block(&rgba, 4, 4, 0, 0, 4, 2), ink);
        assert_eq!(sample_block(&rgba, 4, 4, 0, 0, 1, 1), [16, 18, 24]);
    }

    #[cfg(feature = "sixel")]
    #[test]
    fn sixel_output_is_decodable() {
        let rgba = vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 16, 18, 24, 255,
        ];
        let image = SixelImage::from_rgba(rgba, 2, 2);
        let seq = image.encode().expect("Sixel 编码应成功");
        assert!(seq.starts_with("\x1bP"), "Sixel 应以 DCS 开头");
        assert!(seq.ends_with("\x1b\\"), "Sixel 应以 ST 结尾");

        let decoded = SixelImage::decode(seq.as_bytes()).expect("Sixel 应可解码");
        let (width, height) = decoded.dimensions();
        assert_eq!(width, 2);
        // Sixel 以 6 行为一个 band，解码高度会向上对齐到 6 的倍数。
        assert_eq!(height % 6, 0);
    }
}
