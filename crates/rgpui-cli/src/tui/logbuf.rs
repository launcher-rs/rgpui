//! 可滚动日志缓冲：热更新面板与任务面板共用。
//!
//! 只做「追加 / 上限截断 / 上下翻」的纯数据逻辑；颜色、行高与渲染在控制台层决定。
//! 滚动语义：`scroll_back` 是距底部的行数，0 表示跟随最新，向上翻旧日志 = 增大。

use std::collections::VecDeque;
use std::sync::Arc;

use crate::output::LogLevel;

/// 日志最多保留的行数，超出丢最旧的（长跑会话不至于无限涨内存）。
pub(super) const MAX_LOG_LINES: usize = 4000;

/// 日志行来源：内核消息带级别，子进程输出（cargo/gradle/链接器）单列一类便于淡显。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LineKind {
    Level(LogLevel),
    Child,
}

/// 一条日志。
#[derive(Clone, Debug)]
pub(super) struct LogLine {
    pub(super) kind: LineKind,
    /// 用 Arc<str> 共享：渲染可见行时克隆只增引用计数，避免按帧复制日志文本。
    pub(super) text: Arc<str>,
}

/// 可滚动日志缓冲。
#[derive(Debug, Default)]
pub(super) struct LogBuffer {
    lines: VecDeque<LogLine>,
    /// 距底部的行数；0 表示跟随最新。
    scroll_back: usize,
}

impl LogBuffer {
    /// 追加一条日志（多行文本按行拆开；超上限丢最旧；去掉行尾 CR）。
    pub(super) fn push(&mut self, kind: LineKind, text: &str) {
        for line in text.split('\n') {
            if self.lines.len() >= MAX_LOG_LINES {
                self.lines.pop_front();
            }
            self.lines.push_back(LogLine {
                kind,
                text: Arc::from(line.trim_end_matches('\r')),
            });
        }
    }

    /// 追加一条带级别的日志。
    pub(super) fn push_level(&mut self, level: LogLevel, text: &str) {
        self.push(LineKind::Level(level), text);
    }

    /// 清空全部日志并回到跟随最新（任务重跑用）。
    pub(super) fn clear(&mut self) {
        self.lines.clear();
        self.scroll_back = 0;
    }

    /// 全部日志行（最旧的在前）。
    pub(super) fn lines(&self) -> &VecDeque<LogLine> {
        &self.lines
    }

    /// 距底部的行数（已夹在合法范围内）。
    pub(super) fn back(&self) -> usize {
        self.scroll_back.min(self.lines.len().saturating_sub(1))
    }

    /// 向上（正数）/ 向下（负数）滚动日志行，最大不超过已有行数。
    pub(super) fn scroll_by(&mut self, delta: isize) {
        let max = self.lines.len().saturating_sub(1);
        let next = self.scroll_back as isize + delta;
        self.scroll_back = next.clamp(0, max as isize) as usize;
    }

    /// 回到顶部（看最旧的行）。
    pub(super) fn scroll_to_top(&mut self) {
        self.scroll_back = self.lines.len().saturating_sub(1);
    }

    /// 回到底部（跟随最新）。
    pub(super) fn scroll_to_bottom(&mut self) {
        self.scroll_back = 0;
    }

    /// 当前视口应显示的行区间 `[start, end)`。
    pub(super) fn visible_range(&self, rows: usize) -> (usize, usize) {
        visible_range(self.lines.len(), rows, self.back())
    }
}

/// 计算日志区当前应显示的行区间 `[start, end)`。
///
/// `back` 是距底部的行数（0 = 跟随最新）；上翻超过总行数时夹到顶部。
pub(super) fn visible_range(total: usize, rows: usize, back: usize) -> (usize, usize) {
    let rows = rows.max(1);
    let back = back.min(total.saturating_sub(1));
    let end = total.saturating_sub(back);
    let start = end.saturating_sub(rows);
    (start, end)
}

#[cfg(test)]
mod tests {
    use super::{LineKind, LogBuffer, MAX_LOG_LINES, visible_range};
    use crate::output::LogLevel;

    /// 多行文本按行拆开、去掉行尾 CR；子进程输出独立标记类型。
    #[test]
    fn push_splits_lines_and_keeps_kind() {
        let mut logs = LogBuffer::default();
        logs.push_level(LogLevel::Ok, "第一行\r\n第二行");
        logs.push(LineKind::Child, "Compiling foo");
        assert_eq!(logs.lines().len(), 3);
        assert_eq!(&*logs.lines()[0].text, "第一行");
        assert_eq!(&*logs.lines()[1].text, "第二行");
        assert_eq!(logs.lines()[1].kind, LineKind::Level(LogLevel::Ok));
        assert_eq!(logs.lines()[2].kind, LineKind::Child);
    }

    /// 超过上限时丢最旧的行，保留最新的日志。
    #[test]
    fn push_trims_oldest_beyond_limit() {
        let mut logs = LogBuffer::default();
        for index in 0..MAX_LOG_LINES + 5 {
            logs.push_level(LogLevel::Info, &format!("line {index}"));
        }
        assert_eq!(logs.lines().len(), MAX_LOG_LINES);
        assert_eq!(&*logs.lines()[0].text, "line 5");
        assert_eq!(
            &*logs.lines().back().expect("非空").text,
            format!("line {}", MAX_LOG_LINES + 4)
        );
    }

    /// 滚动偏移夹在 `[0, 总行数 - 1]`，滚动窗口跟随底部、上翻露旧行。
    #[test]
    fn scroll_back_and_visible_range() {
        assert_eq!(visible_range(10, 4, 0), (6, 10));
        assert_eq!(visible_range(10, 4, 2), (4, 8));
        assert_eq!(visible_range(10, 4, 99), (0, 1));
        assert_eq!(visible_range(2, 4, 0), (0, 2));
        assert_eq!(visible_range(0, 4, 0), (0, 0));

        let mut logs = LogBuffer::default();
        for index in 0..5 {
            logs.push_level(LogLevel::Info, &format!("line {index}"));
        }
        logs.scroll_by(2);
        assert_eq!(logs.back(), 2);
        assert_eq!(logs.visible_range(2), (1, 3));
        logs.scroll_by(-10);
        assert_eq!(logs.back(), 0);
        logs.scroll_to_top();
        assert_eq!(logs.back(), 4);
        assert_eq!(logs.visible_range(2), (0, 1));
        logs.scroll_by(10);
        assert_eq!(logs.back(), 4);
        logs.scroll_to_bottom();
        assert_eq!(logs.back(), 0);
        logs.clear();
        assert_eq!(logs.lines().len(), 0);
        assert_eq!(logs.back(), 0);
        assert_eq!(logs.visible_range(3), (0, 0));
    }

    /// 上翻状态下继续追加日志不会越界（`back()` 自动夹紧）。
    #[test]
    fn back_is_clamped_after_buffer_is_trimmed() {
        let mut logs = LogBuffer::default();
        for index in 0..MAX_LOG_LINES {
            logs.push_level(LogLevel::Info, &format!("line {index}"));
        }
        logs.scroll_to_top();
        assert_eq!(logs.back(), MAX_LOG_LINES - 1);
        logs.push_level(LogLevel::Info, "new line");
        assert_eq!(logs.lines().len(), MAX_LOG_LINES);
        assert_eq!(logs.back(), MAX_LOG_LINES - 1);
    }
}
