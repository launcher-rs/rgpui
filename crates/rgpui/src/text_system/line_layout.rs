use crate::collections::{FxHashMap, FxHashSet};
use crate::{FontId, GlyphId, Pixels, PlatformTextSystem, Point, SharedString, Size, point, px};
use parking_lot::{Mutex, RwLock, RwLockUpgradableReadGuard};
use smallvec::SmallVec;
use std::{
    borrow::Borrow,
    hash::{Hash, Hasher},
    ops::Range,
    sync::Arc,
};

/// 内部不变量：值为 `None` 说明前提被破坏（字形索引不指向文本、坐标越界等），
/// 必须立刻暴露。
///
/// 已排版和样式化的文本行
#[derive(Default, Debug)]
pub struct LineLayout {
    /// 此行的字体大小
    pub font_size: Pixels,
    /// 行的宽度
    pub width: Pixels,
    /// 行的上升高度（基线到顶部的距离）
    pub ascent: Pixels,
    /// 行的下降高度（基线到底部的距离）
    pub descent: Pixels,
    /// 构成此行的已塑形文本段
    pub runs: Vec<ShapedRun>,
    /// 行的长度（UTF-8 字节数）
    pub len: usize,
}

/// 已塑形的文本段
#[derive(Debug, Clone)]
pub struct ShapedRun {
    /// 此文本段的字体 ID
    pub font_id: FontId,
    /// 此段的实际字号（可能与行基准字号不同）
    pub font_size: Pixels,
    /// 构成此文本段的字形
    pub glyphs: Vec<ShapedGlyph>,
}

/// 单个字形，准备绘制
#[derive(Clone, Debug)]
pub struct ShapedGlyph {
    /// 此字形的 ID，由文本系统确定
    pub id: GlyphId,

    /// 此字形在其所在行中的位置
    pub position: Point<Pixels>,

    /// 此字形在原始文本中的索引
    pub index: usize,

    /// 此字形是否为 emoji
    pub is_emoji: bool,
}

impl LineLayout {
    /// 获取给定 x 坐标处字符的索引
    pub fn index_for_x(&self, x: Pixels) -> Option<usize> {
        if x >= self.width {
            None
        } else {
            for run in self.runs.iter().rev() {
                for glyph in run.glyphs.iter().rev() {
                    if glyph.position.x <= x {
                        return Some(glyph.index);
                    }
                }
            }
            Some(0)
        }
    }

    /// closest_index_for_x 返回距离给定 x 坐标最近的字符边界
    /// （例如用于处理上下箭头键的对齐）
    pub fn closest_index_for_x(&self, x: Pixels) -> usize {
        let mut prev_index = 0;
        let mut prev_x = px(0.);

        for run in self.runs.iter() {
            for glyph in run.glyphs.iter() {
                if glyph.position.x >= x {
                    if glyph.position.x - x < x - prev_x {
                        return glyph.index;
                    } else {
                        return prev_index;
                    }
                }
                prev_index = glyph.index;
                prev_x = glyph.position.x;
            }
        }

        if self.len == 1 {
            if x > self.width / 2. {
                return 1;
            } else {
                return 0;
            }
        }

        self.len
    }

    /// 获取给定索引处字符的 x 位置
    pub fn x_for_index(&self, index: usize) -> Pixels {
        for run in &self.runs {
            for glyph in &run.glyphs {
                if glyph.index >= index {
                    return glyph.position.x;
                }
            }
        }
        self.width
    }

    /// 获取给定索引处对应的字体
    pub fn font_id_for_index(&self, index: usize) -> Option<FontId> {
        for run in &self.runs {
            for glyph in &run.glyphs {
                if glyph.index >= index {
                    return Some(run.font_id);
                }
            }
        }
        None
    }

    /// `break_indices` 由 [`LineLayoutCache`] 按文本内容缓存：UAX #14 断点只依赖
    /// 文本，不依赖宽度、字号或 shaping 结果，resize 时无需重算。
    fn compute_wrap_boundaries(
        &self,
        text: &str,
        wrap_width: Pixels,
        max_lines: Option<usize>,
        break_indices: &FxHashSet<usize>,
    ) -> SmallVec<[WrapBoundary; 1]> {
        let mut boundaries = SmallVec::new();
        let mut first_non_whitespace_ix = None;
        let mut last_candidate_ix = None;
        let mut last_candidate_x = px(0.);
        let mut last_boundary = WrapBoundary {
            run_ix: 0,
            glyph_ix: 0,
        };
        let mut last_boundary_x = px(0.);
        // 候选断点 = UAX #14 断点（分段器口径）∩ shaping 未拆开的字素内部
        // 排除项。shaping 可能跨断点机会合字（连字、组合标记），所以只保留
        // 「字形起点恰为断点」的位置（对齐上游 f0210f1621）。
        let mut glyphs = self
            .runs
            .iter()
            .enumerate()
            .flat_map(move |(run_ix, run)| {
                run.glyphs.iter().enumerate().map(move |(glyph_ix, glyph)| {
                    (
                        WrapBoundary { run_ix, glyph_ix },
                        glyph.index,
                        glyph.position.x,
                    )
                })
            })
            .peekable();

        while let Some((boundary, index, x)) = glyphs.next() {
            // 此处逻辑与 `LineWrapper::wrap_line` 非常相似，用于确定文本换行，
            // 但存在一些差异，因此必须在此处重复代码。
            let byte = text.as_bytes()[index];
            if byte == b'\n' {
                continue;
            }

            if byte != b' ' && first_non_whitespace_ix.is_some() && break_indices.contains(&index) {
                last_candidate_ix = Some(boundary);
                last_candidate_x = x;
            }

            if byte != b' ' && first_non_whitespace_ix.is_none() {
                first_non_whitespace_ix = Some(boundary);
            }

            let next_x = glyphs.peek().map_or(self.width, |(_, _, x)| *x);
            let width = next_x - last_boundary_x;

            if width > wrap_width && boundary > last_boundary {
                // 使用 line_clamp 时，应限制行数
                if let Some(max_lines) = max_lines
                    && boundaries.len() >= max_lines.saturating_sub(1)
                {
                    break;
                }

                if let Some(last_candidate_ix) = last_candidate_ix.take() {
                    last_boundary = last_candidate_ix;
                    last_boundary_x = last_candidate_x;
                } else {
                    last_boundary = boundary;
                    last_boundary_x = x;
                }
                boundaries.push(last_boundary);
            }
        }

        boundaries
    }
}

/// 已换行以适应给定宽度的文本行
#[derive(Default, Debug)]
pub struct WrappedLineLayout {
    /// 换行前的行布局
    pub unwrapped_layout: Arc<LineLayout>,

    /// 行被换行时的换行边界
    pub wrap_boundaries: SmallVec<[WrapBoundary; 1]>,

    /// 如果已换行，则为行的宽度
    pub wrap_width: Option<Pixels>,
}

/// 行被换行时的换行边界
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WrapBoundary {
    /// 换行前文本段的索引
    pub run_ix: usize,
    /// 换行前字形的索引
    pub glyph_ix: usize,
}

impl WrappedLineLayout {
    /// 底层文本的长度（UTF-8 字节数）
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.unwrapped_layout.len
    }

    /// 此行的宽度（像素），无论是否已换行
    pub fn width(&self) -> Pixels {
        self.wrap_width
            .unwrap_or(Pixels::MAX)
            .min(self.unwrapped_layout.width)
    }

    /// 整个换行文本的尺寸，根据给定的行高计算。
    /// 如果有多个换行边界，可能跨越多行。
    pub fn size(&self, line_height: Pixels) -> Size<Pixels> {
        Size {
            width: self.width(),
            height: line_height * (self.wrap_boundaries.len() + 1),
        }
    }

    /// 此布局中行的上升高度
    pub fn ascent(&self) -> Pixels {
        self.unwrapped_layout.ascent
    }

    /// 此布局中行的下降高度
    pub fn descent(&self) -> Pixels {
        self.unwrapped_layout.descent
    }

    /// 此布局中的换行边界
    pub fn wrap_boundaries(&self) -> &[WrapBoundary] {
        &self.wrap_boundaries
    }

    /// 此布局的字体大小
    pub fn font_size(&self) -> Pixels {
        self.unwrapped_layout.font_size
    }

    /// 此布局中的文本段，未换行
    pub fn runs(&self) -> &[ShapedRun] {
        &self.unwrapped_layout.runs
    }

    /// 返回给定位置在此布局中对应的索引（根据给定的行高）。
    ///
    /// 另见 [`Self::closest_index_for_position`]。
    pub fn index_for_position(
        &self,
        position: Point<Pixels>,
        line_height: Pixels,
    ) -> Result<usize, usize> {
        self._index_for_position(position, line_height, false)
    }

    /// 返回距离给定位置最近的索引（根据给定的行高）。
    ///
    /// 最近值意味着距离给定位置最近的字符边界。
    ///
    /// 另见 [`LineLayout::closest_index_for_x`]。
    pub fn closest_index_for_position(
        &self,
        position: Point<Pixels>,
        line_height: Pixels,
    ) -> Result<usize, usize> {
        self._index_for_position(position, line_height, true)
    }

    fn _index_for_position(
        &self,
        mut position: Point<Pixels>,
        line_height: Pixels,
        closest: bool,
    ) -> Result<usize, usize> {
        let wrapped_line_ix = (position.y / line_height) as usize;

        let wrapped_line_start_index;
        let wrapped_line_start_x;
        if wrapped_line_ix > 0 {
            let Some(line_start_boundary) = self.wrap_boundaries.get(wrapped_line_ix - 1) else {
                return Err(0);
            };
            let run = &self.unwrapped_layout.runs[line_start_boundary.run_ix];
            let glyph = &run.glyphs[line_start_boundary.glyph_ix];
            wrapped_line_start_index = glyph.index;
            wrapped_line_start_x = glyph.position.x;
        } else {
            wrapped_line_start_index = 0;
            wrapped_line_start_x = Pixels::ZERO;
        };

        let wrapped_line_end_index;
        let wrapped_line_end_x;
        if wrapped_line_ix < self.wrap_boundaries.len() {
            let next_wrap_boundary_ix = wrapped_line_ix;
            let next_wrap_boundary = self.wrap_boundaries[next_wrap_boundary_ix];
            let run = &self.unwrapped_layout.runs[next_wrap_boundary.run_ix];
            let glyph = &run.glyphs[next_wrap_boundary.glyph_ix];
            wrapped_line_end_index = glyph.index;
            wrapped_line_end_x = glyph.position.x;
        } else {
            wrapped_line_end_index = self.unwrapped_layout.len;
            wrapped_line_end_x = self.unwrapped_layout.width;
        };

        let mut position_in_unwrapped_line = position;
        position_in_unwrapped_line.x += wrapped_line_start_x;
        if position_in_unwrapped_line.x < wrapped_line_start_x {
            Err(wrapped_line_start_index)
        } else if position_in_unwrapped_line.x >= wrapped_line_end_x {
            Err(wrapped_line_end_index)
        } else {
            if closest {
                Ok(self
                    .unwrapped_layout
                    .closest_index_for_x(position_in_unwrapped_line.x))
            } else {
                // 排字器可能把行尾的零宽换行边界字形放到行宽之外，于是该行在
                // `index_for_x` 有字形的范围之外还多出一小条。命中这一小条时
                // 按「越过行尾」处理，返回行尾索引而不是 panic。
                self.unwrapped_layout
                    .index_for_x(position_in_unwrapped_line.x)
                    .ok_or(wrapped_line_end_index)
            }
        }
    }

    /// 返回给定字节索引的像素位置
    pub fn position_for_index(&self, index: usize, line_height: Pixels) -> Option<Point<Pixels>> {
        let mut line_start_ix = 0;
        let mut line_end_indices = self
            .wrap_boundaries
            .iter()
            .map(|wrap_boundary| {
                let run = &self.unwrapped_layout.runs[wrap_boundary.run_ix];
                let glyph = &run.glyphs[wrap_boundary.glyph_ix];
                glyph.index
            })
            .chain([self.len()])
            .enumerate();
        for (ix, line_end_ix) in line_end_indices {
            let line_y = ix as f32 * line_height;
            if index < line_start_ix {
                break;
            } else if index > line_end_ix {
                line_start_ix = line_end_ix;
                continue;
            } else {
                let line_start_x = self.unwrapped_layout.x_for_index(line_start_ix);
                let x = self.unwrapped_layout.x_for_index(index) - line_start_x;
                return Some(point(x, line_y));
            }
        }

        None
    }
}

/// 断点集只依赖文本内容（与宽度、字号、shaping 都无关），所以不随逐帧
/// 布局缓存轮换，按文本长期缓存。FIFO 上限避免编辑器逐字输入时无界增长。
const MAX_CACHED_BREAK_SETS: usize = 512;

#[derive(Default)]
struct BreakSetCache {
    entries: FxHashMap<SharedString, Arc<FxHashSet<usize>>>,
    insertion_order: Vec<SharedString>,
    next_evict: usize,
}

impl BreakSetCache {
    fn get_or_insert(&mut self, text: &SharedString) -> Arc<FxHashSet<usize>> {
        if let Some(breaks) = self.entries.get(text) {
            return breaks.clone();
        }

        let breaks = Arc::new(
            crate::line_break::uax14_break_indices(text.as_str()).collect::<FxHashSet<usize>>(),
        );
        if self.insertion_order.len() < MAX_CACHED_BREAK_SETS {
            self.insertion_order.push(text.clone());
        } else {
            let oldest = self.insertion_order[self.next_evict].clone();
            self.entries.remove(&oldest);
            self.insertion_order[self.next_evict] = text.clone();
            self.next_evict = (self.next_evict + 1) % MAX_CACHED_BREAK_SETS;
        }
        self.entries.insert(text.clone(), breaks.clone());
        breaks
    }
}

pub(crate) struct LineLayoutCache {
    previous_frame: Mutex<FrameCache>,
    current_frame: RwLock<FrameCache>,
    break_sets: Mutex<BreakSetCache>,
    platform_text_system: Arc<dyn PlatformTextSystem>,
}

/// 将复用区间钳位到实际长度（空帧后上帧日志可能更短甚至为空）。
fn clamped_len(len: usize, start: usize, end: usize) -> std::ops::Range<usize> {
    let start = start.min(len);
    start..end.clamp(start, len)
}

#[derive(Default)]
struct FrameCache {
    lines: FxHashMap<Arc<CacheKey>, Arc<LineLayout>>,
    wrapped_lines: FxHashMap<Arc<CacheKey>, Arc<WrappedLineLayout>>,
    used_lines: Vec<Arc<CacheKey>>,
    used_wrapped_lines: Vec<Arc<CacheKey>>,

    // Content-addressable caches keyed by caller-provided text hash + layout params.
    // These allow cache hits without materializing a contiguous `SharedString`.
    //
    // IMPORTANT: To support allocation-free lookups, we store these maps using a key type
    // (`HashedCacheKeyRef`) that can be computed without building a contiguous `&str`/`SharedString`.
    // On miss, we allocate once and store under an owned `HashedCacheKey`.
    lines_by_hash: FxHashMap<Arc<HashedCacheKey>, Arc<LineLayout>>,
    wrapped_lines_by_hash: FxHashMap<Arc<HashedCacheKey>, Arc<WrappedLineLayout>>,
    used_lines_by_hash: Vec<Arc<HashedCacheKey>>,
    used_wrapped_lines_by_hash: Vec<Arc<HashedCacheKey>>,
}

#[derive(Clone, Default)]
pub(crate) struct LineLayoutIndex {
    lines_index: usize,
    wrapped_lines_index: usize,
    lines_by_hash_index: usize,
    wrapped_lines_by_hash_index: usize,
}

impl LineLayoutCache {
    pub fn new(platform_text_system: Arc<dyn PlatformTextSystem>) -> Self {
        Self {
            previous_frame: Mutex::default(),
            current_frame: RwLock::default(),
            break_sets: Mutex::default(),
            platform_text_system,
        }
    }

    /// 取文本的 UAX #14 断点集。断点与宽度无关，resize 时命中缓存即可跳过
    /// 整趟分段器扫描和哈希集构建（长行上这是断行路径一半以上的耗时）。
    fn break_indices(&self, text: &SharedString) -> Arc<FxHashSet<usize>> {
        self.break_sets.lock().get_or_insert(text)
    }

    pub fn layout_index(&self) -> LineLayoutIndex {
        let frame = self.current_frame.read();
        LineLayoutIndex {
            lines_index: frame.used_lines.len(),
            wrapped_lines_index: frame.used_wrapped_lines.len(),
            lines_by_hash_index: frame.used_lines_by_hash.len(),
            wrapped_lines_by_hash_index: frame.used_wrapped_lines_by_hash.len(),
        }
    }

    pub fn reuse_layouts(&self, range: Range<LineLayoutIndex>) {
        let mut previous_frame = &mut *self.previous_frame.lock();
        let mut current_frame = &mut *self.current_frame.write();

        // 区间钳位：全空复用帧后上帧日志为空，非零起始区间会越界；
        // 缺失的布局由按键查找按需搬运（见 `layout_line` 的上帧回退），此处跳过即可。
        // 仅移动成功才记账：同一键在 prepaint／paint 被复用两次时不再重复压入，
        // 否则已用日志无界增长且区间持续漂移。
        let lines = clamped_len(
            previous_frame.used_lines.len(),
            range.start.lines_index,
            range.end.lines_index,
        );
        for index in lines {
            let key = previous_frame.used_lines[index].clone();
            if let Some((key, line)) = previous_frame.lines.remove_entry(&key) {
                current_frame.used_lines.push(key.clone());
                current_frame.lines.insert(key, line);
            }
        }

        let wrapped = clamped_len(
            previous_frame.used_wrapped_lines.len(),
            range.start.wrapped_lines_index,
            range.end.wrapped_lines_index,
        );
        for index in wrapped {
            let key = previous_frame.used_wrapped_lines[index].clone();
            if let Some((key, line)) = previous_frame.wrapped_lines.remove_entry(&key) {
                current_frame.used_wrapped_lines.push(key.clone());
                current_frame.wrapped_lines.insert(key, line);
            }
        }

        let by_hash = clamped_len(
            previous_frame.used_lines_by_hash.len(),
            range.start.lines_by_hash_index,
            range.end.lines_by_hash_index,
        );
        for index in by_hash {
            let key = previous_frame.used_lines_by_hash[index].clone();
            if let Some((key, line)) = previous_frame.lines_by_hash.remove_entry(&key) {
                current_frame.used_lines_by_hash.push(key.clone());
                current_frame.lines_by_hash.insert(key, line);
            }
        }

        let wrapped_hash = clamped_len(
            previous_frame.used_wrapped_lines_by_hash.len(),
            range.start.wrapped_lines_by_hash_index,
            range.end.wrapped_lines_by_hash_index,
        );
        for index in wrapped_hash {
            let key = previous_frame.used_wrapped_lines_by_hash[index].clone();
            if let Some((key, line)) = previous_frame.wrapped_lines_by_hash.remove_entry(&key) {
                current_frame.used_wrapped_lines_by_hash.push(key.clone());
                current_frame.wrapped_lines_by_hash.insert(key, line);
            }
        }
    }

    pub fn truncate_layouts(&self, index: LineLayoutIndex) {
        let mut current_frame = &mut *self.current_frame.write();
        current_frame.used_lines.truncate(index.lines_index);
        current_frame
            .used_wrapped_lines
            .truncate(index.wrapped_lines_index);
        current_frame
            .used_lines_by_hash
            .truncate(index.lines_by_hash_index);
        current_frame
            .used_wrapped_lines_by_hash
            .truncate(index.wrapped_lines_by_hash_index);
    }

    pub fn finish_frame(&self) {
        let mut prev_frame = self.previous_frame.lock();
        let mut curr_frame = self.current_frame.write();
        std::mem::swap(&mut *prev_frame, &mut *curr_frame);
        curr_frame.lines.clear();
        curr_frame.wrapped_lines.clear();
        curr_frame.used_lines.clear();
        curr_frame.used_wrapped_lines.clear();

        curr_frame.lines_by_hash.clear();
        curr_frame.wrapped_lines_by_hash.clear();
        curr_frame.used_lines_by_hash.clear();
        curr_frame.used_wrapped_lines_by_hash.clear();
    }

    pub fn layout_wrapped_line<Text>(
        &self,
        text: Text,
        font_size: Pixels,
        runs: &[FontRun],
        wrap_width: Option<Pixels>,
        max_lines: Option<usize>,
    ) -> Arc<WrappedLineLayout>
    where
        Text: AsRef<str>,
        SharedString: From<Text>,
    {
        let key = &CacheKeyRef {
            text: text.as_ref(),
            font_size,
            runs,
            wrap_width,
            force_width: None,
        } as &dyn AsCacheKeyRef;

        let current_frame = self.current_frame.upgradable_read();
        if let Some(layout) = current_frame.wrapped_lines.get(key) {
            return layout.clone();
        }

        let previous_frame_entry = self.previous_frame.lock().wrapped_lines.remove_entry(key);
        if let Some((key, layout)) = previous_frame_entry {
            let mut current_frame = RwLockUpgradableReadGuard::upgrade(current_frame);
            current_frame
                .wrapped_lines
                .insert(key.clone(), layout.clone());
            current_frame.used_wrapped_lines.push(key);
            layout
        } else {
            drop(current_frame);
            let text = SharedString::from(text);
            let unwrapped_layout = self.layout_line::<&SharedString>(&text, font_size, runs, None);
            // 整行放得下时不可能产生断点（`next_x <= self.width`），
            // 连断点集查找都省掉：窗口里绝大多数行都属于这一情况。
            let wrap_boundaries = if let Some(wrap_width) = wrap_width
                && unwrapped_layout.width > wrap_width
            {
                let break_indices = self.break_indices(&text);
                unwrapped_layout.compute_wrap_boundaries(
                    text.as_str(),
                    wrap_width,
                    max_lines,
                    &break_indices,
                )
            } else {
                SmallVec::new()
            };
            let layout = Arc::new(WrappedLineLayout {
                unwrapped_layout,
                wrap_boundaries,
                wrap_width,
            });
            let key = Arc::new(CacheKey {
                text,
                font_size,
                runs: SmallVec::from(runs),
                wrap_width,
                force_width: None,
            });

            let mut current_frame = self.current_frame.write();
            current_frame
                .wrapped_lines
                .insert(key.clone(), layout.clone());
            current_frame.used_wrapped_lines.push(key);

            layout
        }
    }

    pub fn layout_line<Text>(
        &self,
        text: Text,
        font_size: Pixels,
        runs: &[FontRun],
        force_width: Option<Pixels>,
    ) -> Arc<LineLayout>
    where
        Text: AsRef<str>,
        SharedString: From<Text>,
    {
        let key = &CacheKeyRef {
            text: text.as_ref(),
            font_size,
            runs,
            wrap_width: None,
            force_width,
        } as &dyn AsCacheKeyRef;

        let current_frame = self.current_frame.upgradable_read();
        if let Some(layout) = current_frame.lines.get(key) {
            return layout.clone();
        }

        let mut current_frame = RwLockUpgradableReadGuard::upgrade(current_frame);
        if let Some((key, layout)) = self.previous_frame.lock().lines.remove_entry(key) {
            current_frame.lines.insert(key.clone(), layout.clone());
            current_frame.used_lines.push(key);
            layout
        } else {
            let text = SharedString::from(text);
            let mut layout = self
                .platform_text_system
                .layout_line(&text, font_size, runs);

            if let Some(force_width) = force_width {
                apply_force_width_to_layout(&mut layout, force_width);
            }

            let key = Arc::new(CacheKey {
                text,
                font_size,
                runs: SmallVec::from(runs),
                wrap_width: None,
                force_width,
            });
            let layout = Arc::new(layout);
            current_frame.lines.insert(key.clone(), layout.clone());
            current_frame.used_lines.push(key);
            layout
        }
    }

    /// Try to retrieve a previously-shaped line layout using a caller-provided content hash.
    ///
    /// This is a *non-allocating* cache probe: it does not materialize any text. If the layout
    /// is not already cached in either the current frame or previous frame, returns `None`.
    ///
    /// Contract (caller enforced):
    /// - Same `text_hash` implies identical text content (collision risk accepted by caller).
    /// - `text_len` should be the UTF-8 byte length of the text (helps reduce accidental collisions).
    pub fn try_layout_line_by_hash(
        &self,
        text_hash: u64,
        text_len: usize,
        font_size: Pixels,
        runs: &[FontRun],
        force_width: Option<Pixels>,
    ) -> Option<Arc<LineLayout>> {
        let key_ref = HashedCacheKeyRef {
            text_hash,
            text_len,
            font_size,
            runs,
            wrap_width: None,
            force_width,
        };

        let current_frame = self.current_frame.read();
        if let Some((_, layout)) = current_frame.lines_by_hash.iter().find(|(key, _)| {
            HashedCacheKeyRef {
                text_hash: key.text_hash,
                text_len: key.text_len,
                font_size: key.font_size,
                runs: key.runs.as_slice(),
                wrap_width: key.wrap_width,
                force_width: key.force_width,
            } == key_ref
        }) {
            return Some(layout.clone());
        }

        let previous_frame = self.previous_frame.lock();
        if let Some((_, layout)) = previous_frame.lines_by_hash.iter().find(|(key, _)| {
            HashedCacheKeyRef {
                text_hash: key.text_hash,
                text_len: key.text_len,
                font_size: key.font_size,
                runs: key.runs.as_slice(),
                wrap_width: key.wrap_width,
                force_width: key.force_width,
            } == key_ref
        }) {
            return Some(layout.clone());
        }

        None
    }

    /// Layout a line of text using a caller-provided content hash as the cache key.
    ///
    /// This enables cache hits without materializing a contiguous `SharedString` for `text`.
    /// If the cache misses, `materialize_text` is invoked to produce the `SharedString` for shaping.
    ///
    /// Contract (caller enforced):
    /// - Same `text_hash` implies identical text content (collision risk accepted by caller).
    /// - `text_len` should be the UTF-8 byte length of the text (helps reduce accidental collisions).
    pub fn layout_line_by_hash(
        &self,
        text_hash: u64,
        text_len: usize,
        font_size: Pixels,
        runs: &[FontRun],
        force_width: Option<Pixels>,
        materialize_text: impl FnOnce() -> SharedString,
    ) -> Arc<LineLayout> {
        let key_ref = HashedCacheKeyRef {
            text_hash,
            text_len,
            font_size,
            runs,
            wrap_width: None,
            force_width,
        };

        // Fast path: already cached (no allocation).
        let current_frame = self.current_frame.upgradable_read();
        if let Some((_, layout)) = current_frame.lines_by_hash.iter().find(|(key, _)| {
            HashedCacheKeyRef {
                text_hash: key.text_hash,
                text_len: key.text_len,
                font_size: key.font_size,
                runs: key.runs.as_slice(),
                wrap_width: key.wrap_width,
                force_width: key.force_width,
            } == key_ref
        }) {
            return layout.clone();
        }

        let mut current_frame = RwLockUpgradableReadGuard::upgrade(current_frame);

        // Try to reuse from previous frame without allocating; do a linear scan to find a matching key.
        // (We avoid `drain()` here because it would eagerly move all entries.)
        let mut previous_frame = self.previous_frame.lock();
        if let Some(existing_key) = previous_frame
            .used_lines_by_hash
            .iter()
            .find(|key| {
                HashedCacheKeyRef {
                    text_hash: key.text_hash,
                    text_len: key.text_len,
                    font_size: key.font_size,
                    runs: key.runs.as_slice(),
                    wrap_width: key.wrap_width,
                    force_width: key.force_width,
                } == key_ref
            })
            .cloned()
        {
            if let Some((key, layout)) = previous_frame.lines_by_hash.remove_entry(&existing_key) {
                current_frame
                    .lines_by_hash
                    .insert(key.clone(), layout.clone());
                current_frame.used_lines_by_hash.push(key);
                return layout;
            }
        }

        let text = materialize_text();
        let mut layout = self
            .platform_text_system
            .layout_line(&text, font_size, runs);

        if let Some(force_width) = force_width {
            apply_force_width_to_layout(&mut layout, force_width);
        }

        let key = Arc::new(HashedCacheKey {
            text_hash,
            text_len,
            font_size,
            runs: SmallVec::from(runs),
            wrap_width: None,
            force_width,
        });
        let layout = Arc::new(layout);
        current_frame
            .lines_by_hash
            .insert(key.clone(), layout.clone());
        current_frame.used_lines_by_hash.push(key);
        layout
    }
}

// 组合标记（如泰语元音符号、阿拉伯语变音符号）由 HarfBuzz 在与基础字符相同的 x 位置进行塑形。
// 强制宽度循环不得为这些零前进字形推进单元格计数器，
// 否则它们会被位移到下一个单元格。我们通过检查塑形 x 是否已推进至少半个单元格来判断。
fn apply_force_width_to_layout(layout: &mut LineLayout, force_width: Pixels) {
    let mut glyph_pos: usize = 0;
    // NEG_INFINITY 确保第一个字形始终被分类为基础字符
    let mut last_base_shaped_x = px(f32::NEG_INFINITY);
    let mut last_base_actual_x = px(0.);

    for run in layout.runs.iter_mut() {
        for glyph in run.glyphs.iter_mut() {
            let shaped_x = glyph.position.x;

            if shaped_x > last_base_shaped_x + force_width * 0.5 {
                let forced_x = glyph_pos * force_width;
                if (shaped_x - forced_x).abs() > px(1.) {
                    glyph.position.x = forced_x;
                }
                last_base_shaped_x = shaped_x;
                last_base_actual_x = glyph.position.x;
                glyph_pos += 1;
            } else {
                glyph.position.x = last_base_actual_x + (shaped_x - last_base_shaped_x);
            }
        }
    }
}

/// 具有单一字体的文本段，记录该段使用的字体和字符数。
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct FontRun {
    /// 该字体运行的字符数。
    pub len: usize,
    /// 使用的字体 ID。
    pub font_id: FontId,
    /// 这一段的实际字号；同一行里不同段可以不同字号。
    pub font_size: Pixels,
}

trait AsCacheKeyRef {
    fn as_cache_key_ref(&self) -> CacheKeyRef<'_>;
}

#[derive(Clone, Debug, Eq)]
struct CacheKey {
    text: SharedString,
    font_size: Pixels,
    runs: SmallVec<[FontRun; 1]>,
    wrap_width: Option<Pixels>,
    force_width: Option<Pixels>,
}

#[derive(Copy, Clone, PartialEq, Eq, Hash)]
struct CacheKeyRef<'a> {
    text: &'a str,
    font_size: Pixels,
    runs: &'a [FontRun],
    wrap_width: Option<Pixels>,
    force_width: Option<Pixels>,
}

#[derive(Clone, Debug)]
struct HashedCacheKey {
    text_hash: u64,
    text_len: usize,
    font_size: Pixels,
    runs: SmallVec<[FontRun; 1]>,
    wrap_width: Option<Pixels>,
    force_width: Option<Pixels>,
}

#[derive(Copy, Clone)]
struct HashedCacheKeyRef<'a> {
    text_hash: u64,
    text_len: usize,
    font_size: Pixels,
    runs: &'a [FontRun],
    wrap_width: Option<Pixels>,
    force_width: Option<Pixels>,
}

impl PartialEq for dyn AsCacheKeyRef + '_ {
    fn eq(&self, other: &dyn AsCacheKeyRef) -> bool {
        self.as_cache_key_ref() == other.as_cache_key_ref()
    }
}

impl PartialEq for HashedCacheKey {
    fn eq(&self, other: &Self) -> bool {
        self.text_hash == other.text_hash
            && self.text_len == other.text_len
            && self.font_size == other.font_size
            && self.runs.as_slice() == other.runs.as_slice()
            && self.wrap_width == other.wrap_width
            && self.force_width == other.force_width
    }
}

impl Eq for HashedCacheKey {}

impl Hash for HashedCacheKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.text_hash.hash(state);
        self.text_len.hash(state);
        self.font_size.hash(state);
        self.runs.as_slice().hash(state);
        self.wrap_width.hash(state);
        self.force_width.hash(state);
    }
}

impl PartialEq for HashedCacheKeyRef<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.text_hash == other.text_hash
            && self.text_len == other.text_len
            && self.font_size == other.font_size
            && self.runs == other.runs
            && self.wrap_width == other.wrap_width
            && self.force_width == other.force_width
    }
}

impl Eq for HashedCacheKeyRef<'_> {}

impl Hash for HashedCacheKeyRef<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.text_hash.hash(state);
        self.text_len.hash(state);
        self.font_size.hash(state);
        self.runs.hash(state);
        self.wrap_width.hash(state);
        self.force_width.hash(state);
    }
}

impl Eq for dyn AsCacheKeyRef + '_ {}

impl Hash for dyn AsCacheKeyRef + '_ {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_cache_key_ref().hash(state)
    }
}

impl AsCacheKeyRef for CacheKey {
    fn as_cache_key_ref(&self) -> CacheKeyRef<'_> {
        CacheKeyRef {
            text: &self.text,
            font_size: self.font_size,
            runs: self.runs.as_slice(),
            wrap_width: self.wrap_width,
            force_width: self.force_width,
        }
    }
}

impl PartialEq for CacheKey {
    fn eq(&self, other: &Self) -> bool {
        self.as_cache_key_ref().eq(&other.as_cache_key_ref())
    }
}

impl Hash for CacheKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_cache_key_ref().hash(state);
    }
}

impl<'a> Borrow<dyn AsCacheKeyRef + 'a> for Arc<CacheKey> {
    fn borrow(&self) -> &(dyn AsCacheKeyRef + 'a) {
        self.as_ref() as &dyn AsCacheKeyRef
    }
}

impl AsCacheKeyRef for CacheKeyRef<'_> {
    fn as_cache_key_ref(&self) -> CacheKeyRef<'_> {
        *self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GlyphId;

    fn glyph_at(x: f32, index: usize) -> ShapedGlyph {
        ShapedGlyph {
            id: GlyphId(0),
            position: point(px(x), px(0.)),
            index,
            is_emoji: false,
        }
    }

    fn make_layout(glyphs: Vec<ShapedGlyph>) -> LineLayout {
        LineLayout {
            font_size: px(16.),
            width: px(100.),
            ascent: px(12.),
            descent: px(4.),
            runs: vec![ShapedRun {
                font_size: px(16.0),
                font_id: FontId(0),
                glyphs,
            }],
            len: 0,
        }
    }

    fn glyph_x_positions(layout: &LineLayout) -> Vec<f32> {
        layout.runs[0]
            .glyphs
            .iter()
            .map(|g| f32::from(g.position.x))
            .collect()
    }

    /// 行尾零宽字形被放在行宽之外时，命中那条窄缝不能 panic。
    #[test]
    fn test_index_for_position_past_wrapped_line_width() {
        // 行宽 10，换行边界字形落在 10.1：x ∈ [10, 10.1) 是 `index_for_x`
        // 没有字形的窄缝，但仍在行尾边界之内。
        let mut unwrapped = make_layout(vec![glyph_at(0., 0), glyph_at(10.1, 5)]);
        unwrapped.width = px(10.);
        unwrapped.len = 6;
        let mut wrap_boundaries = SmallVec::new();
        wrap_boundaries.push(WrapBoundary {
            run_ix: 0,
            glyph_ix: 1,
        });
        let layout = WrappedLineLayout {
            unwrapped_layout: Arc::new(unwrapped),
            wrap_boundaries,
            wrap_width: Some(px(10.)),
        };

        assert_eq!(
            layout.index_for_position(point(px(10.05), px(0.)), px(20.)),
            Err(5)
        );
        // 最近索引路径同样不应 panic。
        let _ = layout.closest_index_for_position(point(px(10.05), px(0.)), px(20.));
    }

    #[test]
    fn test_force_width_latin_unchanged() {
        let cell_width = px(8.);
        let mut layout = make_layout(vec![glyph_at(0., 0), glyph_at(8., 1), glyph_at(16., 2)]);

        apply_force_width_to_layout(&mut layout, cell_width);

        let positions = glyph_x_positions(&layout);
        assert_eq!(positions, vec![0., 8., 16.]);
    }

    #[test]
    fn test_force_width_combining_marks_not_advanced() {
        let cell_width = px(8.);
        // Simulates Thai "กี" — base consonant at x=0, combining vowel also at x=0
        let mut layout = make_layout(vec![
            glyph_at(0., 0), // ก (base)
            glyph_at(0., 3), // ี (combining mark, same x)
        ]);

        apply_force_width_to_layout(&mut layout, cell_width);

        let positions = glyph_x_positions(&layout);
        assert_eq!(positions, vec![0., 0.]);
    }

    #[test]
    fn test_force_width_base_after_combining_mark() {
        let cell_width = px(8.);
        let mut layout = make_layout(vec![glyph_at(0., 0), glyph_at(0., 3), glyph_at(8., 6)]);

        apply_force_width_to_layout(&mut layout, cell_width);

        let positions = glyph_x_positions(&layout);
        assert_eq!(positions, vec![0., 0., 8.]);
    }

    #[test]
    fn test_force_width_multiple_combining_marks() {
        let cell_width = px(8.);
        // Simulates "ก้" — base + vowel + tone mark (two combining marks stacked)
        let mut layout = make_layout(vec![
            glyph_at(0., 0), // ก (base)
            glyph_at(0., 3), // vowel (combining)
            glyph_at(0., 6), // tone mark (combining)
            glyph_at(8., 9), // next base
        ]);

        apply_force_width_to_layout(&mut layout, cell_width);

        let positions = glyph_x_positions(&layout);
        assert_eq!(positions, vec![0., 0., 0., 8.]);
    }

    #[test]
    fn test_force_width_corrects_drifted_base_positions() {
        let cell_width = px(8.);
        // Font metrics don't perfectly match cell grid — glyphs drift >1px from cell boundary
        let mut layout = make_layout(vec![
            glyph_at(0.5, 0),  // within 1px tolerance, kept as-is
            glyph_at(10.2, 1), // >1px off from 8.0, corrected
            glyph_at(19.8, 2), // >1px off from 16.0, corrected
        ]);

        apply_force_width_to_layout(&mut layout, cell_width);

        let positions = glyph_x_positions(&layout);
        assert_eq!(positions, vec![0.5, 8., 16.]);
    }

    #[test]
    fn test_force_width_combining_mark_after_within_tolerance_base() {
        let cell_width = px(8.);
        // Base glyph is within 1px of grid so it keeps its shaped position.
        // The combining mark must align to the base's actual position, not the grid slot.
        let mut layout = make_layout(vec![glyph_at(0.5, 0), glyph_at(0.5, 3)]);

        apply_force_width_to_layout(&mut layout, cell_width);

        let positions = glyph_x_positions(&layout);
        assert_eq!(positions, vec![0.5, 0.5]);
    }

    // ---- 断行 / shaping 缓存分离的守卫 ----
    //
    // `layout_wrapped_line` 的缓存键包含 `wrap_width`，所以 resize 必然 miss；
    // 但 shaping 结果由内层 `layout_line` 按 (text, font_size, runs) 单独缓存。
    // 这些测试锁住「宽度变化只重跑断行、不重新 shaping」这一前提，
    // 避免以后有人把 wrap_width 挪进 shaping 键（或反之）时静默劣化。

    fn wrap_runs(text: &str) -> [FontRun; 1] {
        [FontRun {
            font_size: px(16.),
            len: text.len(),
            font_id: FontId(1),
        }]
    }

    #[test]
    fn resize_rewraps_without_reshaping() {
        let cache = LineLayoutCache::new(Arc::new(crate::NoopTextSystem::new()));
        let text = "the quick brown fox jumps over the lazy dog";
        let runs = wrap_runs(text);

        let wide = cache.layout_wrapped_line(text, px(16.), &runs, Some(px(400.)), None);
        assert!(
            !wide.wrap_boundaries.is_empty(),
            "400px 放不下 43 个 9.6px 字形，应当有断行"
        );

        // 模拟帧边界：上一帧的缓存被换到 previous_frame。
        cache.finish_frame();

        let narrow = cache.layout_wrapped_line(text, px(16.), &runs, Some(px(160.)), None);
        assert!(
            narrow.wrap_boundaries.len() > wide.wrap_boundaries.len(),
            "宽度收窄应产生更多断行：wide={} narrow={}",
            wide.wrap_boundaries.len(),
            narrow.wrap_boundaries.len()
        );
        assert!(
            Arc::ptr_eq(&wide.unwrapped_layout, &narrow.unwrapped_layout),
            "宽度变化不应重新 shaping：应复用同一份 LineLayout"
        );
    }

    #[test]
    fn same_width_reuses_wrapped_layout() {
        let cache = LineLayoutCache::new(Arc::new(crate::NoopTextSystem::new()));
        let text = "the quick brown fox jumps over the lazy dog";
        let runs = wrap_runs(text);

        let first = cache.layout_wrapped_line(text, px(16.), &runs, Some(px(200.)), None);
        cache.finish_frame();
        let second = cache.layout_wrapped_line(text, px(16.), &runs, Some(px(200.)), None);

        assert!(
            Arc::ptr_eq(&first, &second),
            "同宽度同文本应整份命中 WrappedLineLayout"
        );
    }

    #[test]
    fn fitting_line_has_no_wrap_boundaries() {
        let cache = LineLayoutCache::new(Arc::new(crate::NoopTextSystem::new()));
        let text = "hello";
        let runs = wrap_runs(text);

        // 5 个字形 × 9.6px ≈ 48px，给 500px 应当完全不换行。
        let layout = cache.layout_wrapped_line(text, px(16.), &runs, Some(px(500.)), None);
        assert!(layout.wrap_boundaries.is_empty());
        assert_eq!(layout.width(), layout.unwrapped_layout.width);

        // max_lines 也不应凭空造出断点。
        cache.finish_frame();
        let clamped = cache.layout_wrapped_line(text, px(16.), &runs, Some(px(500.)), Some(1));
        assert!(clamped.wrap_boundaries.is_empty());
    }

    /// 缓存断点集必须和现算现用的结果逐点一致，否则 resize 后断行会悄悄变化。
    #[test]
    fn cached_break_indices_produce_identical_boundaries() {
        let cache = LineLayoutCache::new(Arc::new(crate::NoopTextSystem::new()));
        let text = SharedString::from("the quick brown fox jumps over the lazy dog");
        let runs = wrap_runs(text.as_str());

        // 用同一次 shaping，分别喂「现算断点集」与「缓存断点集」。
        let unwrapped = cache.layout_line::<&SharedString>(&text, px(16.), &runs, None);
        let fresh: FxHashSet<usize> =
            crate::line_break::uax14_break_indices(text.as_str()).collect();
        let expected = unwrapped.compute_wrap_boundaries(text.as_str(), px(160.), None, &fresh);

        let actual = cache.layout_wrapped_line(text.as_str(), px(16.), &runs, Some(px(160.)), None);
        assert_eq!(actual.wrap_boundaries.as_slice(), expected.as_slice());

        // 断点集按文本内容缓存：同一文本应命中同一个 Arc。
        let first = cache.break_indices(&text);
        let second = cache.break_indices(&SharedString::from(text.as_str()));
        assert!(Arc::ptr_eq(&first, &second));
    }
}
