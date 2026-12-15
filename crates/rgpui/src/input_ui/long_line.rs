//! 长行等宽网格索引（`docs/TODO-1.9.0-gaps.md` 编辑器长行性能）。
//!
//! 无软换行、等宽、足够长的行不再整行进入 shaper：只按可见横向窗口切片塑形，
//! 窗口外部分用单 cell 宽度换算，光标定位 / 命中测试走本模块的
//! 列 ↔ 字节 ↔ x 索引。
//!
//! 资格判定保守：tab、控制字符、宽字符、组合字符、RTL/双向控制符、比例字体
//! （探针字宽不一致）、软换行、短行一律回退到完整塑形。所有实际用到的字形
//! 都经 `advance` 校验落在同一 cell 网格上。

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use crate::{Pixels, px};

/// 进入长行快路径的最小字节数（短行完整塑形更快，也避免缓存碎片）。
pub(crate) const MIN_LONG_LINE_BYTES: usize = 512;

/// 长行索引缓存的行文本总容量上限（按行文本字节数计）。
pub(crate) const LONG_LINE_CACHE_MAX_BYTES: usize = 4 * 1024 * 1024;

/// 校验等宽网格时最多检查的不同字符数；超过说明不是典型代码行，直接回退。
const MAX_VALIDATED_DISTINCT_CHARS: usize = 512;

/// 等宽网格探针：覆盖宽/窄字母、数字与常见标点，比例字体几乎必有一项不等宽。
const MONOSPACE_PROBE: &str = "MWmwilI10 .,;:-_|/\\()[]{}";

/// 单行长行的等宽网格索引。
///
/// 列以字符（cell）计，字节以 UTF-8 计；`x(col) = col * cell_width`。
#[derive(Clone)]
pub(crate) struct LongLineIndex {
    /// 单列宽度（一个等宽 cell 的 advance）。
    cell_width: Pixels,
    /// 列数（字符数）。
    cols: usize,
    /// 行总字节数。
    byte_len: usize,
    /// 纯 ASCII 行无需存列→字节表（字节号 == 列号）。
    ascii: bool,
    /// 非 ASCII 行的每列起始字节偏移（长度 `cols + 1`，末项为 `byte_len`）。
    col_to_byte: Vec<u32>,
}

impl LongLineIndex {
    /// 列数。
    #[cfg(test)]
    pub(crate) fn cols(&self) -> usize {
        self.cols
    }

    /// 行总字节数。
    pub(crate) fn byte_len(&self) -> usize {
        self.byte_len
    }

    /// 行总像素宽度。
    pub(crate) fn total_width(&self) -> Pixels {
        px(self.cell_width.0 * self.cols as f32)
    }

    /// 列号 → 行内字节偏移。
    pub(crate) fn byte_for_col(&self, col: usize) -> usize {
        if self.ascii {
            return col.min(self.byte_len);
        }
        let col = col.min(self.cols);
        self.col_to_byte[col] as usize
    }

    /// 行内字节偏移 → 列号（不在字符边界时归到所在字符的列）。
    pub(crate) fn col_for_byte(&self, byte: usize) -> usize {
        if self.ascii {
            return byte.min(self.byte_len);
        }
        let byte = byte.min(self.byte_len) as u32;
        // col_to_byte 单调递增：找最后一个 <= byte 的列。
        let idx = self.col_to_byte.partition_point(|&b| b <= byte);
        idx.saturating_sub(1).min(self.cols)
    }

    /// 列号 → 行内 x（相对行起点）。
    pub(crate) fn x_for_col(&self, col: usize) -> Pixels {
        px(self.cell_width.0 * col.min(self.cols) as f32)
    }

    /// 行内 x → 最近的列号（钳制在 `0..=cols`）。
    pub(crate) fn col_for_x(&self, x: Pixels) -> usize {
        if self.cell_width.0 <= 0.0 {
            return 0;
        }
        let col = (x.0 / self.cell_width.0).round();
        if col <= 0.0 {
            0
        } else {
            (col as usize).min(self.cols)
        }
    }
}

/// 判定字符是否属于必须回退完整塑形的类别（RTL、双向控制、组合/零宽、宽字符等）。
///
/// 实际是否等宽仍由 `advance` 校验兜底；这里只提前拦掉已知会让列模型失效的字符。
pub(crate) fn is_fallback_char(ch: char) -> bool {
    if ch == '\t' || ch.is_control() {
        return true;
    }
    let cp = ch as u32;
    // 组合字符 / 零宽 / 变体选择符 / 双向控制。
    matches!(
        cp,
        0x0300..=0x036F
            | 0x0483..=0x0489
            | 0x0591..=0x05BD
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0xFEFF
    ) || (0x0590..=0x08FF).contains(&cp) // 希伯来 / 阿拉伯 / 叙利亚等 RTL 区
        || (0xFB1D..=0xFDFF).contains(&cp) // RTL 表现形式
        || (0xFE70..=0xFEFF).contains(&cp) // 阿拉伯表现形式
        || (0x1100..=0x115F).contains(&cp) // 韩文字母
        || (0x2E80..=0x303E).contains(&cp) // CJK 部首 / 符号标点
        || (0x3041..=0x33FF).contains(&cp) // 假名 / 注音 / CJK 兼容
        || (0x3400..=0x4DBF).contains(&cp) // CJK 扩展 A
        || (0x4E00..=0x9FFF).contains(&cp) // CJK 统一表意
        || (0xA000..=0xA4CF).contains(&cp) // 彝文
        || (0xAC00..=0xD7AF).contains(&cp) // 韩文音节
        || (0xF900..=0xFAFF).contains(&cp) // CJK 兼容表意
        || (0xFF00..=0xFF60).contains(&cp) // 全角
        || (0xFFE0..=0xFFE6).contains(&cp) // 全角符号
        || (0x1F300..=0x1FAFF).contains(&cp) // emoji / 符号
        || (0x20000..=0x3FFFD).contains(&cp) // CJK 扩展 B+
}

/// 判断给定字符的 advance 是否落在等宽 cell 网格上（容忍浮点舍入）。
fn advance_matches_grid(advance: Pixels, cell_width: Pixels) -> bool {
    (advance.0 - cell_width.0).abs() <= 0.01
}

/// 用字体 advance 探测该字体是否提供等宽网格：探针字串每个字形都必须等宽。
///
/// `advance_of` 返回 `None` 表示字体缺该字形；缺字形视为不能走快路径。
pub(crate) fn detect_monospace_cell(
    mut advance_of: impl FnMut(char) -> Option<Pixels>,
) -> Option<Pixels> {
    let mut cell_width: Option<Pixels> = None;
    for ch in MONOSPACE_PROBE.chars() {
        let width = advance_of(ch)?;
        if width.0 <= 0.0 {
            return None;
        }
        match cell_width {
            None => cell_width = Some(width),
            Some(cell) if advance_matches_grid(width, cell) => {}
            Some(_) => return None,
        }
    }
    cell_width
}

/// 尝试为一行建立等宽网格索引。
///
/// 行内所有字符都必须是网格合法字符（无 tab/控制/宽字符/组合/RTL），且每个
/// 不同字符的 advance 都等于 `cell_width`；否则返回 `None` 回退完整塑形。
pub(crate) fn build_long_line_index(
    line: &str,
    cell_width: Pixels,
    mut advance_of: impl FnMut(char) -> Option<Pixels>,
) -> Option<LongLineIndex> {
    if cell_width.0 <= 0.0 {
        return None;
    }

    let mut ascii = true;
    let mut cols = 0usize;
    let mut col_to_byte: Vec<u32> = Vec::new();
    let mut distinct: Vec<char> = Vec::new();

    for (byte_idx, ch) in line.char_indices() {
        if is_fallback_char(ch) {
            return None;
        }
        if !ch.is_ascii() {
            ascii = false;
        }
        // 校验该字形在网格上（缺字形 / 宽窄不一都回退）。
        let advance = advance_of(ch)?;
        if !advance_matches_grid(advance, cell_width) {
            return None;
        }
        if !distinct.contains(&ch) {
            if distinct.len() >= MAX_VALIDATED_DISTINCT_CHARS {
                return None;
            }
            distinct.push(ch);
        }
        if !ascii || !ch.is_ascii() {
            // 进入/处于非 ASCII 模式后统一补表；ASCII 前缀的列字节偏移就是列号。
            if col_to_byte.is_empty() {
                col_to_byte.reserve(line.len() + 1);
                for col in 0..cols {
                    col_to_byte.push(col as u32);
                }
            }
            col_to_byte.push(byte_idx as u32);
        }
        cols += 1;
    }

    if !ascii {
        col_to_byte.push(line.len() as u32);
        debug_assert_eq!(col_to_byte.len(), cols + 1);
    }

    Some(LongLineIndex {
        cell_width,
        cols,
        byte_len: line.len(),
        ascii,
        col_to_byte,
    })
}

/// 计算长行当前需要塑形的列窗口（含两侧 margin；始终非空）。
///
/// `scroll_x` 为横向滚动偏移（内容坐标，向右滚动为负）；`viewport_width` 为
/// 编辑区可用宽度（不含行号区）。
pub(crate) fn visible_col_range(
    index: &LongLineIndex,
    scroll_x: Pixels,
    viewport_width: Pixels,
    margin_cols: usize,
) -> Range<usize> {
    if index.cols == 0 || index.cell_width.0 <= 0.0 {
        return 0..0;
    }
    let content_left = (-scroll_x).max(px(0.));
    let content_right = (-scroll_x + viewport_width).max(content_left);
    let cell = index.cell_width.0;
    let start = ((content_left.0 / cell).floor() as isize)
        .saturating_sub(margin_cols as isize)
        .max(0) as usize;
    let end = (content_right.0 / cell).ceil() as usize + 1 + margin_cols;
    let start = start.min(index.cols);
    let end = end.min(index.cols).max(start);
    start..end
}

/// 一次缓存查询的输入指纹。
struct CacheEntry {
    line_start: usize,
    line_len: usize,
    hash: u64,
    cell_width_bits: u32,
    last_used: u64,
    index: Rc<LongLineIndex>,
}

/// 长行索引缓存：按行文本容量设上限，跨帧与编辑复用未变化的行。
///
/// 键为缓冲区行号；每次查询用行内容指纹（起点、长度、FNV-1a 哈希、cell 宽度）
/// 校验，编辑后内容或位置变化的行自动重建，未变化的长行跨帧/跨编辑继续复用。
pub(crate) struct LongLineCache {
    entries: HashMap<usize, CacheEntry>,
    total_bytes: usize,
    max_bytes: usize,
    tick: u64,
}

impl Default for LongLineCache {
    fn default() -> Self {
        Self::new(LONG_LINE_CACHE_MAX_BYTES)
    }
}

impl LongLineCache {
    pub(crate) fn new(max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            total_bytes: 0,
            max_bytes,
            tick: 0,
        }
    }

    /// 当前缓存的行文本总字节数。
    #[cfg(test)]
    pub(crate) fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    /// 缓存条目数。
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    /// 获取或构建行索引；构建失败（不适合快路径）返回 `None`。
    pub(crate) fn get_or_build(
        &mut self,
        row: usize,
        line_start: usize,
        line_text: &str,
        cell_width: Pixels,
        build: impl FnOnce() -> Option<LongLineIndex>,
    ) -> Option<Rc<LongLineIndex>> {
        let hash = fnv1a(line_text.as_bytes());
        let cell_width_bits = cell_width.0.to_bits();
        self.tick = self.tick.wrapping_add(1);
        if let Some(entry) = self.entries.get_mut(&row) {
            if entry.line_start == line_start
                && entry.line_len == line_text.len()
                && entry.hash == hash
                && entry.cell_width_bits == cell_width_bits
            {
                entry.last_used = self.tick;
                return Some(entry.index.clone());
            }
        }

        let index = build()?;
        let index = Rc::new(index);
        let line_len = line_text.len();
        // 单行超过容量上限：不缓存也不淘汰既有条目，索引仍返回给本帧使用。
        if line_len > self.max_bytes {
            return Some(index);
        }
        if let Some(old) = self.entries.remove(&row) {
            self.total_bytes = self.total_bytes.saturating_sub(old.line_len);
        }
        // 按容量上限淘汰最久未用的条目，直到能放下当前行。
        while self.total_bytes + line_len > self.max_bytes {
            let Some((&victim_row, _)) =
                self.entries.iter().min_by_key(|(_, entry)| entry.last_used)
            else {
                break;
            };
            if let Some(removed) = self.entries.remove(&victim_row) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.line_len);
            }
        }
        self.total_bytes += line_len;
        self.entries.insert(
            row,
            CacheEntry {
                line_start,
                line_len,
                hash,
                cell_width_bits,
                last_used: self.tick,
                index: index.clone(),
            },
        );
        Some(index)
    }
}

/// FNV-1a 64 位内容指纹（只用于缓存命中判断，不做安全用途）。
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 10px 等宽字体：所有 ASCII 可打印字符等宽。
    fn mono_advance(ch: char) -> Option<Pixels> {
        if ch.is_ascii_graphic() || ch == ' ' {
            Some(px(10.))
        } else {
            None
        }
    }

    #[test]
    fn detect_monospace_cell_accepts_mono_and_rejects_proportional() {
        assert_eq!(detect_monospace_cell(mono_advance), Some(px(10.)));
        // 比例字体：'i' 只有 4px。
        assert_eq!(
            detect_monospace_cell(|ch| Some(if ch == 'i' { px(4.) } else { px(10.) })),
            None
        );
        // 缺字形。
        assert_eq!(detect_monospace_cell(|_| None), None);
    }

    #[test]
    fn ascii_index_maps_columns_bytes_and_x() {
        let line = "let x = 1;";
        let index = build_long_line_index(line, px(10.), mono_advance).expect("ASCII 行应建索引");
        assert!(index.ascii);
        assert_eq!(index.cols(), line.len());
        assert_eq!(index.byte_len(), line.len());
        for col in 0..=line.len() {
            assert_eq!(index.byte_for_col(col), col);
            assert_eq!(index.col_for_byte(col), col);
        }
        assert_eq!(index.x_for_col(3), px(30.));
        assert_eq!(index.total_width(), px(10. * line.len() as f32));
        assert_eq!(index.col_for_x(px(30.2)), 3);
        assert_eq!(index.col_for_x(px(9999.)), line.len());
        assert_eq!(index.col_for_x(px(-5.)), 0);
    }

    #[test]
    fn non_ascii_narrow_chars_build_byte_map() {
        // é 占 2 字节但只有 1 cell。
        let line = "café x";
        let advance = |ch: char| match ch {
            'é' => Some(px(10.)),
            ch if ch.is_ascii_graphic() || ch == ' ' => Some(px(10.)),
            _ => None,
        };
        let index = build_long_line_index(line, px(10.), advance).expect("窄非 ASCII 应可建索引");
        assert!(!index.ascii);
        assert_eq!(index.cols(), 6);
        assert_eq!(index.byte_len(), line.len());
        assert_eq!(index.byte_for_col(3), 3);
        assert_eq!(index.byte_for_col(4), 5); // é 之后
        assert_eq!(index.byte_for_col(5), 6);
        assert_eq!(index.col_for_byte(4), 3); // é 的第二个字节归到列 3
        assert_eq!(index.col_for_byte(5), 4);
        assert_eq!(index.col_for_byte(line.len()), 6);
    }

    #[test]
    fn fallback_cases_rejected() {
        // tab
        assert!(build_long_line_index("a\tb", px(10.), mono_advance).is_none());
        // 宽字符（CJK）
        assert!(build_long_line_index("a中b", px(10.), mono_advance).is_none());
        // 组合字符
        assert!(build_long_line_index("e\u{0301}", px(10.), mono_advance).is_none());
        // RTL（希伯来字母）
        assert!(build_long_line_index("abc\u{05D0}", px(10.), mono_advance).is_none());
        // 比例字体（'W' 变宽）
        assert!(
            build_long_line_index("aWa", px(10.), |ch| Some(if ch == 'W' {
                px(14.)
            } else {
                px(10.)
            }))
            .is_none()
        );
        // 缺字形
        assert!(
            build_long_line_index("a\u{00E9}", px(10.), |ch| {
                if ch == 'a' { Some(px(10.)) } else { None }
            })
            .is_none()
        );
    }

    #[test]
    fn visible_col_range_follows_scroll_and_clamps() {
        let line = "a".repeat(1000);
        let index = build_long_line_index(&line, px(10.), mono_advance).expect("长 ASCII 行");
        // 未滚动：从 0 开始，覆盖视口宽度 + margin。
        let range = visible_col_range(&index, px(0.), px(800.), 2);
        assert_eq!(range.start, 0);
        assert_eq!(range.end, 83); // 80 + 1 + 2
        // 向右滚动 500px：起点 ~50-2，终点 ~(50+80)+1+2。
        let range = visible_col_range(&index, px(-500.), px(800.), 2);
        assert_eq!(range.start, 48);
        assert_eq!(range.end, 133);
        // 滚过行尾：起点钳制到 cols，窗口为空。
        let range = visible_col_range(&index, px(-12000.), px(800.), 2);
        assert_eq!(range.start, 1000);
        assert_eq!(range.end, 1000);
        // 空行。
        let empty = build_long_line_index("", px(10.), mono_advance).expect("空行索引");
        assert_eq!(visible_col_range(&empty, px(0.), px(800.), 2), 0..0);
    }

    #[test]
    fn cache_reuses_and_invalidates_on_edit_and_evicts_over_capacity() {
        let line_a = "a".repeat(100);
        let line_b = "b".repeat(100);
        let mut cache = LongLineCache::new(150);
        let build = |text: &str| build_long_line_index(text, px(10.), mono_advance);

        let first = cache
            .get_or_build(0, 0, &line_a, px(10.), || build(&line_a))
            .expect("首次构建");
        // 同内容再查：复用同一份 Rc，不重新构建。
        let second = cache
            .get_or_build(0, 0, &line_a, px(10.), || panic!("命中缓存时不应重建"))
            .expect("命中缓存");
        assert!(Rc::ptr_eq(&first, &second));
        assert_eq!(cache.total_bytes(), 100);

        // 行内容变化（同长度）：哈希不同 → 重建。
        let edited = "c".repeat(100);
        let rebuilt = cache
            .get_or_build(0, 0, &edited, px(10.), || build(&edited))
            .expect("编辑后重建");
        assert!(!Rc::ptr_eq(&first, &rebuilt));
        assert_eq!(cache.total_bytes(), 100);

        // 第二行放不下：淘汰最久未用的第 0 行。
        let inserted_b = cache
            .get_or_build(1, 101, &line_b, px(10.), || build(&line_b))
            .expect("第二行");
        assert_eq!(cache.total_bytes(), 100);
        assert_eq!(cache.len(), 1);
        let _ = inserted_b;

        // 超过上限的单行不缓存，但索引仍可用。
        let huge = "d".repeat(200);
        let index = cache
            .get_or_build(2, 202, &huge, px(10.), || build(&huge))
            .expect("超限单行仍返回索引");
        assert_eq!(index.byte_len(), 200);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.total_bytes(), 100);
    }
}
