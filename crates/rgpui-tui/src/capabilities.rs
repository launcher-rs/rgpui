//! 终端图形能力与字符格尺寸的主动探测。
//!
//! 与 `ratatui-image` 的 `Picker::from_query_stdio` 同源思路：向终端发一组
//! 带超时的小查询，按终端真实应答决定输出模式，而不是只靠 `WT_SESSION` 等
//! 环境变量猜测。Windows Terminal 1.22+ 的 Sixel 支持没有可靠的环境变量，
//! 但会正确应答 DA1（`CSI c`）中的 `4`；主动探测后即可直接用像素图形输出
//! 真实位图，无需用户手设 `RGPUI_TUI_MODE=sixel`。
//!
//! 探测只在显式 `RGPUI_TUI_MODE` 未设置、非 tmux/screen、且 stdin/stdout 都是
//! 终端时才执行；总超时 150ms，拿不到应答就退回环境变量推断（Text 真字符）。

#[cfg(not(windows))]
use std::io::Read;
use std::{
    io::{self, IsTerminal, Write},
    sync::OnceLock,
    time::{Duration, Instant},
};

/// 探测到的终端能力。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TerminalCapabilities {
    /// DA1 应答包含 Sixel（参数 4）。
    pub(crate) sixel: bool,
    /// Kitty graphics 查询应答 `OK`。
    pub(crate) kitty: bool,
    /// `CSI 16 t` 应答的字符格像素尺寸 `(cell_w, cell_h)`。
    pub(crate) font_size: Option<(usize, usize)>,
}

/// 缓存探测结果：同一进程只查询一次（避免重复给终端喷转义序列）。
static PROBE_RESULT: OnceLock<Option<TerminalCapabilities>> = OnceLock::new();

/// 返回主动探测结果；不可探测或超时返回 `None`。
pub(crate) fn probe() -> Option<TerminalCapabilities> {
    PROBE_RESULT.get_or_init(probe_once).to_owned()
}

/// 供 `metrics::detect_cell_pixels` 读取探测到的字符格尺寸。
pub(crate) fn probed_font_size() -> Option<(usize, usize)> {
    probe().and_then(|caps| caps.font_size)
}

fn probe_once() -> Option<TerminalCapabilities> {
    if std::env::var_os("RGPUI_TUI_MODE").is_some()
        || std::env::var_os("TMUX").is_some()
        || std::env::var_os("STY").is_some()
        || matches!(
            std::env::var("RGPUI_TUI_PROBE").as_deref(),
            Ok("0" | "false" | "off")
        )
    {
        return None;
    }
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return None;
    }

    // 调用方 `TuiPlatform::new` 已开启 raw mode 并持久化到进程退出（RAII），
    // 这里不再来回切换终端模式：Windows 控制台反复 SetConsoleMode 容易与
    // crossterm 的事件读取状态错位，导致启动期卡在等待 Enter。
    let caps = query_capabilities();
    if std::env::var_os("RGPUI_TUI_DEBUG").is_some() {
        eprintln!("[rgpui-tui] capability probe = {caps:?}");
    }
    caps
}

fn query_capabilities() -> Option<TerminalCapabilities> {
    let query = concat!(
        "\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\", // Kitty graphics 查询
        "\x1b[c",                                     // DA1：Sixel 能力
        "\x1b[16t",                                   // 字符格像素尺寸
        "\x1b[5n",                                    // DSR：应答结束标记
    );
    {
        let _guard = crate::terminal::stdout_guard();
        let mut stdout = io::stdout();
        if stdout.write_all(query.as_bytes()).is_err() || stdout.flush().is_err() {
            return None;
        }
    }

    let deadline = Instant::now() + Duration::from_millis(150);
    let mut response = Vec::with_capacity(256);
    #[cfg(windows)]
    collect_response_windows(deadline, &mut response);
    #[cfg(not(windows))]
    collect_response_unix(deadline, &mut response);
    if std::env::var_os("RGPUI_TUI_DEBUG").is_some() {
        let escaped: String = response
            .iter()
            .take(160)
            .map(|b| match b {
                0x1b => "\\e".to_string(),
                0x20..=0x7e => (*b as char).to_string(),
                _ => format!("\\x{b:02x}"),
            })
            .collect();
        eprintln!("[rgpui-tui] probe response = {escaped}");
    }
    if response.is_empty() {
        return None;
    }
    let text = String::from_utf8_lossy(&response);
    Some(TerminalCapabilities {
        sixel: parse_sixel_da1(&text),
        kitty: text.contains("\x1b_Gi=31;OK") || text.contains("_Gi=31;OK"),
        font_size: parse_font_size(&text),
    })
}

/// Windows 上用 `PeekConsoleInputW` + `ReadConsoleInputW` 非阻塞读取终端查询应答：
/// ① 不能把 `crossterm::event::poll()` 与阻塞式 `io::stdin().read()` 混用——控制台
///    焦点/鼠标事件也会唤醒 poll，cooked 模式下 `read()` 会一直等到 Enter；
/// ② 也不能依赖 `crossterm::event::read()` 的按键解析——ConPTY 送达的 VT 转义序列
///    会被它按虚拟键码/键盘布局重新映射，ESC 等控制字节可能丢失，导致 DA1 应答
///    解析不到 Sixel 参数而退回半块字符画。直接取 `KEY_EVENT.uChar.UnicodeChar`
///    可原样还原应答字节，且完全不阻塞。
#[cfg(windows)]
fn collect_response_windows(deadline: Instant, response: &mut Vec<u8>) {
    use windows::Win32::System::Console::{
        GetStdHandle, INPUT_RECORD, KEY_EVENT, PeekConsoleInputW, ReadConsoleInputW,
        STD_INPUT_HANDLE,
    };

    let Ok(handle) = (unsafe { GetStdHandle(STD_INPUT_HANDLE) }) else {
        return;
    };
    while Instant::now() < deadline {
        let mut probe_record = [INPUT_RECORD::default()];
        let mut available = 0u32;
        if unsafe { PeekConsoleInputW(handle, &mut probe_record, &mut available) }.is_err()
            || available == 0
        {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        }
        let mut records = [INPUT_RECORD::default(); 64];
        let mut read = 0u32;
        if unsafe { ReadConsoleInputW(handle, &mut records, &mut read) }.is_err() || read == 0 {
            break;
        }
        for record in &records[..read as usize] {
            if record.EventType != KEY_EVENT as u16 {
                continue;
            }
            let key = unsafe { record.Event.KeyEvent };
            if key.bKeyDown.as_bool() {
                let unit = unsafe { key.uChar.UnicodeChar };
                if let Some(ch) = char::from_u32(unit as u32) {
                    let mut buf = [0u8; 4];
                    response.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
            }
        }
        if response.ends_with(b"\x1b[0n") {
            break;
        }
    }
}

#[cfg(not(windows))]
fn collect_response_unix(deadline: Instant, response: &mut Vec<u8>) {
    let mut buf = [0u8; 64];
    while Instant::now() < deadline {
        if !crossterm::event::poll(Duration::from_millis(15)).unwrap_or(false) {
            continue;
        }
        let Ok(read) = io::stdin().read(&mut buf) else {
            break;
        };
        if read == 0 {
            break;
        }
        response.extend_from_slice(&buf[..read]);
        if response.ends_with(b"\x1b[0n") {
            break;
        }
    }
}

/// 解析 DA1 应答中的 Sixel 参数 `4`（如 `ESC [ ? 62 ; 4 ; 22 c`）。
fn parse_sixel_da1(response: &str) -> bool {
    let Some(start) = response.find("\x1b[?") else {
        return false;
    };
    let rest = &response[start + 3..];
    let Some(end) = rest.find('c') else {
        return false;
    };
    rest[..end].split(';').any(|param| param.trim() == "4")
}

/// 解析 `CSI 16 ; t ; W ; H t` 或 `CSI 16 ; W ; H t` 的字体像素尺寸。
fn parse_font_size(response: &str) -> Option<(usize, usize)> {
    let start = response.find("\x1b[16;")? + 5;
    let rest = response[start..]
        .strip_prefix("t;")
        .unwrap_or(&response[start..]);
    let end = rest.find('t')?;
    let mut numbers: Vec<usize> = rest[..end]
        .split(';')
        .filter_map(|part| part.trim().parse().ok())
        .collect();
    if numbers.first() == Some(&0) {
        numbers.remove(0);
    }
    if numbers.len() < 2 {
        return None;
    }
    let (w, h) = (numbers[numbers.len() - 2], numbers[numbers.len() - 1]);
    ((4..=64).contains(&w) && (8..=128).contains(&h)).then_some((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sixel_da1_response() {
        assert!(parse_sixel_da1("\x1b[?62;4;22;28c"));
        assert!(!parse_sixel_da1("\x1b[?c")); // 空参数不应误判
        assert!(!parse_sixel_da1("\x1b[?62;22c"));
        assert!(!parse_sixel_da1("no response"));
    }

    #[test]
    fn parses_cell_font_size_response() {
        assert_eq!(parse_font_size("\x1b[16;t;9;18t"), Some((9, 18)));
        assert_eq!(parse_font_size("\x1b[16;10;20t"), Some((10, 20)));
        assert_eq!(parse_font_size("\x1b[16;t;0;0t"), None);
    }
}
