use smallvec::SmallVec;
use std::ops::Range;
use std::rc::Rc;

#[cfg(feature = "dom-backend")]
use crate::WhiteSpace;
use crate::{
    AnyElement, App, Bounds, Corners, Edges, Element, ElementId, ElementInputHandler, Entity, Font,
    GlobalElementId, Half, HighlightStyle, Hsla, IntoElement, LayoutId, MouseButton,
    MouseExitEvent, MouseMoveEvent, MouseUpEvent, Path, PathBuilder, Pixels, Point, Position,
    ShapedLine, SharedString, Size, Style, TextAlign, TextRun, TextStyle, UnderlineStyle, Window,
    fill, point, px, relative, size,
};
use ropey::Rope;

use crate::Scrollbar;
use crate::theme::ActiveTheme as _;

#[cfg(feature = "dom-backend")]
use crate::{DomNode, DomNodeKind, DomPosition, DomStyle};

use super::super::{
    LastLayout, MASK_CHAR, RopeExt as _, RowTopY, TextDecoration, WhitespaceIndicators,
    display_map::LineLayout,
    long_line::{self, LongLineIndex, MIN_LONG_LINE_BYTES},
};
use super::{InputState, mode::InputMode};

/// 长行横向窗口布局上下文（仅多行、无软换行、左对齐、非掩码/非占位时提供）。
#[derive(Clone, Copy)]
struct LongLineContext {
    /// 单列宽度（等宽网格 cell）。
    cell_width: Pixels,
    /// 字体 id（校验行内字形 advance 用）。
    font_id: crate::text_system::FontId,
    /// 字号。
    font_size: Pixels,
    /// 当前横向滚动偏移（内容坐标，向右滚为负）。
    scroll_x: Pixels,
    /// 编辑区可用宽度（不含行号区）。
    viewport_width: Pixels,
}

/// 获取/构建某行的长行索引（缓存按行文本容量设上限，跨帧与编辑复用）。
fn long_line_index_for(
    state: &InputState,
    window: &Window,
    row: usize,
    line_start: usize,
    line_text: &str,
    ctx: &LongLineContext,
) -> Option<Rc<LongLineIndex>> {
    let font_id = ctx.font_id;
    let font_size = ctx.font_size;
    let cell_width = ctx.cell_width;
    let mut cache = state.long_line_cache.borrow_mut();
    cache.get_or_build(row, line_start, line_text, cell_width, || {
        let text_system = window.text_system();
        long_line::build_long_line_index(line_text, cell_width, |ch| {
            text_system
                .advance(font_id, font_size, ch)
                .ok()
                .map(|size| size.width)
        })
    })
}

/// 探测当前字体是否提供等宽网格；比例字体返回 `None`（长行全部回退完整塑形）。
fn detect_long_line_cell(window: &Window, font: &Font, font_size: Pixels) -> Option<Pixels> {
    let text_system = window.text_system();
    let font_id = text_system.resolve_font(font);
    long_line::detect_monospace_cell(|ch| {
        text_system
            .advance(font_id, font_size, ch)
            .ok()
            .map(|size| size.width)
    })
}

const BOTTOM_MARGIN_ROWS: usize = 3;
pub(super) const RIGHT_MARGIN: Pixels = px(10.);
pub(crate) const LINE_NUMBER_RIGHT_MARGIN: Pixels = px(10.);
pub(crate) const FOLD_ICON_HITBOX_WIDTH: Pixels = px(18.);

/// 内部不变量：值为 `None` 说明前提被破坏（索引不在行内、可见行缺失等），
/// 必须立刻暴露。
///
/// 统一走这里而不是散落的 `unwrap`：语义与原先一致（同样 panic），但把「这是不变量
/// 断言」的意图写进调用点，模块级 `deny` 仍能拦住随手写的 unwrap。
#[inline]
#[allow(clippy::panic)] // 不变量断言：前提被破坏必须立刻暴露
fn invariant<T>(value: Option<T>, message: &str) -> T {
    match value {
        Some(value) => value,
        None => panic!("{message}"),
    }
}

/// 计算输入框实际使用的行高：外部覆盖优先，否则沿用原先的按字号推导逻辑。
///
/// 结果统一对齐到设备像素网格（`Window::pixel_snap`），与 `TextLayout`（styled text）
/// 的行高处理保持完全一致。两者若差零点几像素，`paint_line` 计算出的基线
/// `(line_height - ascent - descent) / 2 + ascent` 就会偏移，字形光栅化后表现为
/// 文本整体上下移动 1 个像素——外部排版器把静态文字替换成 Input 时肉眼可见的“下沉”。
fn effective_line_height(state: &InputState, window: &Window) -> Pixels {
    let text_style = window.text_style();
    let raw = match state.line_height_override {
        Some(line_height) => line_height,
        None => match state.font_size_override {
            Some(font_size) => text_style
                .line_height
                .to_pixels(crate::AbsoluteLength::Pixels(font_size), window.rem_size()),
            None => window.line_height(),
        },
    };
    window.pixel_snap(raw)
}

/// 将文本装饰范围限制在可见范围内并合并样式。
fn compose_decorations(
    mut styles: Vec<(Range<usize>, HighlightStyle)>,
    decorations: impl IntoIterator<Item = (Range<usize>, HighlightStyle)>,
    visible_byte_range: Range<usize>,
) -> Option<Vec<(Range<usize>, HighlightStyle)>> {
    let mut visible_decorations = decorations
        .into_iter()
        .filter_map(|(range, style)| {
            let range =
                range.start.max(visible_byte_range.start)..range.end.min(visible_byte_range.end);
            (!range.is_empty()).then_some((range, style))
        })
        .peekable();

    if visible_decorations.peek().is_none() {
        return (!styles.is_empty()).then_some(styles);
    }
    if styles.is_empty() {
        styles.push((visible_byte_range.clone(), HighlightStyle::default()));
    }

    Some(crate::combine_highlights(visible_decorations, styles).collect())
}

/// 依次组合多个装饰集合，靠前的集合优先级更高。
fn compose_decoration_collections<'a>(
    mut styles: Vec<(Range<usize>, HighlightStyle)>,
    collections: impl IntoIterator<Item = &'a [TextDecoration]>,
    visible_byte_range: Range<usize>,
) -> Option<Vec<(Range<usize>, HighlightStyle)>> {
    for decorations in collections {
        styles = compose_decorations(
            styles,
            decorations
                .iter()
                .map(|decoration| (decoration.range.clone(), decoration.style)),
            visible_byte_range.clone(),
        )
        .unwrap_or_default();
    }

    (!styles.is_empty()).then_some(styles)
}

/// 编辑区滚动条布局信息。
#[derive(Clone, Copy, Debug, PartialEq)]
struct EditorScrollbarLayout {
    bounds: Bounds<Pixels>,
    scroll_size: Size<Pixels>,
}

/// 编辑区滚动条快照，用于在 paint 阶段重建滚动条。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct EditorScrollbarSnapshot {
    layout: EditorScrollbarLayout,
    cursor_scroll_offset: Point<Pixels>,
    soft_wrap: bool,
}

impl EditorScrollbarSnapshot {
    /// 从输入边界、布局与滚动尺寸创建快照。
    fn new(
        input_bounds: Bounds<Pixels>,
        last_layout: &LastLayout,
        scroll_size: Size<Pixels>,
        cursor_scroll_offset: Point<Pixels>,
        state: &InputState,
    ) -> Self {
        Self {
            layout: EditorScrollbarLayout::new(
                input_bounds,
                last_layout.line_number_width,
                scroll_size,
                state.editor_scrollbar_paddings.get(),
            ),
            cursor_scroll_offset,
            soft_wrap: state.soft_wrap,
        }
    }
}

impl EditorScrollbarLayout {
    /// 计算滚动条边界与内容尺寸。
    fn new(
        input_bounds: Bounds<Pixels>,
        line_number_width: Pixels,
        scroll_size: Size<Pixels>,
        paddings: Edges<Pixels>,
    ) -> Self {
        let left = if line_number_width == px(0.) {
            px(0.)
        } else {
            paddings.left + line_number_width - LINE_NUMBER_RIGHT_MARGIN
        };

        Self {
            bounds: Bounds::new(
                point(
                    input_bounds.origin.x + left,
                    input_bounds.origin.y - paddings.top,
                ),
                size(
                    input_bounds.size.width - left + paddings.right,
                    input_bounds.size.height + paddings.top + paddings.bottom,
                ),
            ),
            scroll_size: size(
                scroll_size.width - left + paddings.right + RIGHT_MARGIN,
                scroll_size.height,
            ),
        }
    }
}

/// 编辑区滚动条，渲染在输入框之上。
pub(super) struct EditorScrollbar {
    state: Entity<InputState>,
}

impl EditorScrollbar {
    /// 创建绑定到给定状态的滚动条。
    pub(super) fn new(state: Entity<InputState>) -> Self {
        Self { state }
    }
}

impl IntoElement for EditorScrollbar {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for EditorScrollbar {
    type RequestLayoutState = ();
    type PrepaintState = Option<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        Some("editor-scrollbar".into())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&crate::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.position = Position::Absolute;
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();

        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&crate::InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let state = self.state.read(cx);
        let Some(snapshot) = state.editor_scrollbar_snapshot.get() else {
            return None;
        };
        let scroll_handle = state.scroll_handle.clone();

        if scroll_handle.offset() != snapshot.cursor_scroll_offset {
            scroll_handle.set_offset(snapshot.cursor_scroll_offset);
        }

        let mut scrollbar = if !snapshot.soft_wrap {
            Scrollbar::new(&scroll_handle)
        } else {
            Scrollbar::vertical(&scroll_handle)
        }
        .scroll_size(snapshot.layout.scroll_size)
        .into_any_element();

        scrollbar.prepaint_as_root(
            snapshot.layout.bounds.origin,
            snapshot.layout.bounds.size.into(),
            window,
            cx,
        );
        Some(scrollbar)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&crate::InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(scrollbar) = prepaint.as_mut() {
            scrollbar.paint(window, cx);
        }
    }
}

/// 将自动增长模式的垂直滚动偏移钳制到视口范围内。
fn clamp_auto_grow_vertical_scroll_offset(
    mode: &InputMode,
    scroll_top: Pixels,
    scroll_height: Pixels,
    input_height: Pixels,
) -> Pixels {
    if mode.is_auto_grow() {
        scroll_top.clamp((input_height - scroll_height).min(px(0.)), px(0.))
    } else {
        scroll_top
    }
}

/// 将原文中的字节偏移转换为掩码显示串中的字节偏移。
///
/// 掩码串由每个字符重复一个 `MASK_CHAR` 组成。由于 `MASK_CHAR` 在 UTF-8 中
/// 可能占多个字节，掩码串中的字节偏移为 `char_index * MASK_CHAR.len_utf8()`。
fn masked_display_offset(text: &Rope, original_offset: usize) -> usize {
    text.offset_to_char_index(original_offset) * MASK_CHAR.len_utf8()
}

/// 将 IME 标记范围（基于原文）映射到显示文本坐标空间，
/// 使 run 边界不会落在多字节 `MASK_CHAR` 内部而引发塑形 panic。
fn ime_marked_display_range(
    text: &Rope,
    marked_range: Option<Range<usize>>,
    masked: bool,
) -> Option<Range<usize>> {
    let marked = marked_range?;
    if masked {
        Some(masked_display_offset(text, marked.start)..masked_display_offset(text, marked.end))
    } else {
        Some(marked)
    }
}

/// 光标应保持距视口顶/底边缘的最小像素填充，在自动滚动生效前使用。
/// 支撑 [`InputState::cursor_surrounding_lines`]。
///
/// 自动增长使用一行。否则 `None` 回退到历史启发式（`BOTTOM_MARGIN_ROWS` 行，
/// 或小视口时一行）；`Some(n)` 使用 `n` 行。结果会饱和到半视口，
/// 以免过大的覆盖值反转上下阈值导致滚动反馈循环。
pub(super) fn cursor_surrounding_padding(
    is_auto_grow: bool,
    override_lines: Option<usize>,
    visible_lines: usize,
    line_height: Pixels,
) -> Pixels {
    if is_auto_grow {
        return line_height;
    }
    let raw = match override_lines {
        Some(lines) => lines as f32 * line_height,
        None => {
            if visible_lines < BOTTOM_MARGIN_ROWS * 8 {
                line_height
            } else {
                BOTTOM_MARGIN_ROWS * line_height
            }
        }
    };
    // 饱和到半视口，使上下边距能够共存。
    let viewport_half = (visible_lines as f32 * line_height).half();
    raw.min(viewport_half)
}

/// 编辑区可滚动区域中最后一行下方的空余像素高度。支撑 [`InputState::scroll_beyond_last_line`]。
///
/// 无编辑器铬（行号/折叠）时为 `0`。内部 `None` 为半视口（下限 `BOTTOM_MARGIN_ROWS` 行高）；
/// `Some(n)` 精确为 `n` 个行高。
fn empty_bottom_height(
    editor_chrome: bool,
    override_rows: Option<usize>,
    viewport_height: Pixels,
    line_height: Pixels,
) -> Pixels {
    if !editor_chrome {
        return px(0.);
    }
    match override_rows {
        Some(rows) => rows as f32 * line_height,
        None => viewport_height.half().max(BOTTOM_MARGIN_ROWS * line_height),
    }
}

/// 行号位数：最大行号的十进制位数再加一列留白，按总行数自适应
/// （9 位行号——亿级行——天然覆盖，对标 gpui-kit `e028806a` 的 9 位行号）。
pub(crate) fn line_number_digits(total_lines: usize) -> usize {
    total_lines.max(1).ilog10() as usize + 2
}

/// 文本元素，负责渲染输入框中的文本、光标、选区、行号与折叠图标。
pub(crate) struct TextElement {
    pub(crate) state: Entity<InputState>,
    placeholder: SharedString,
}

impl TextElement {
    /// 创建绑定到给定状态的文本元素。
    pub(super) fn new(state: Entity<InputState>) -> Self {
        Self {
            state,
            placeholder: SharedString::default(),
        }
    }

    /// 设置输入框的占位文本。
    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// 注册拖拽移动与鼠标释放的监听器，用于选区拖拽与自动滚动。
    fn paint_mouse_listeners(&mut self, window: &mut Window, _: &mut App) {
        window.on_mouse_event({
            let state = self.state.clone();

            move |event: &MouseMoveEvent, phase, window, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    state.update(cx, |state, cx| {
                        state.on_drag_move(event, window, cx);
                    });
                } else if phase.capture() {
                    // 捕获阶段到来的移动事件（无按键拖拽中）说明合成器接管了
                    // 输入路由——拖选已失效，取消手势，避免选区被后续移动继续
                    // 拖走（对齐 gpui-kit 5bece8fc）。
                    state.update(cx, |state, cx| {
                        if state.selecting {
                            state.cancel_mouse_gesture(cx);
                        }
                    });
                }
            }
        });

        window.on_mouse_event({
            let state = self.state.clone();
            move |_: &MouseExitEvent, phase, _, cx| {
                if phase.capture() {
                    // 指针离开输入框时取消拖选（保留选区），防止在框外继续
                    // 改选区。
                    state.update(cx, |state, cx| {
                        if state.selecting {
                            state.cancel_mouse_gesture(cx);
                        }
                    });
                }
            }
        });

        window.on_mouse_event({
            let state = self.state.clone();
            move |_: &MouseUpEvent, phase, _, cx| {
                if !phase.bubble() {
                    return;
                }

                // 鼠标释放时停止自动滚动，同时停止选择。
                state.update(cx, |state, _| {
                    state.auto_scroll.stop();
                    state.selecting = false;
                });
            }
        });
    }

    /// 返回：
    ///
    /// - 光标边界
    /// - 滚动偏移
    /// - 当前行索引（所有行，不仅是可见行）
    ///
    /// 此方法也会更新滚动以跟踪光标。
    fn layout_cursor(
        &self,
        last_layout: &LastLayout,
        bounds: &mut Bounds<Pixels>,
        scroll_size: Size<Pixels>,
        _: &mut Window,
        cx: &mut App,
    ) -> (
        Option<Bounds<Pixels>>,
        Point<Pixels>,
        Option<usize>,
        Vec<Bounds<Pixels>>,
    ) {
        let state = self.state.read(cx);
        let cursor_width = state.cursor_width();

        let line_height = last_layout.line_height;
        let visible_range = &last_layout.visible_range;
        let lines = &last_layout.lines;
        let line_number_width = last_layout.line_number_width;

        let mut selected_range = state.core.selected_range;

        if let Some(ime_marked_range) = &state.core.ime_marked_range {
            selected_range = (ime_marked_range.end..ime_marked_range.end).into();
        }
        let is_selected_all = selected_range.len() == state.core.text.len();

        let mut cursor = state.cursor();
        // 原始（掩码前）偏移对应的 buffer 行，用于定位光标行。
        let cursor_row = state.core.text.offset_to_point(cursor).row;
        let sel_start_row = state.core.text.offset_to_point(selected_range.start).row;
        let sel_end_row = state.core.text.offset_to_point(selected_range.end).row;
        if state.masked {
            selected_range.start = masked_display_offset(&state.core.text, selected_range.start);
            selected_range.end = masked_display_offset(&state.core.text, selected_range.end);
            cursor = masked_display_offset(&state.core.text, cursor);
        }

        let mut scroll_offset = state.scroll_handle.offset();

        // 光标与视口顶/底边缘之间保留的填充，用于下面的自动滚入视图计算。
        let top_bottom_margin = cursor_surrounding_padding(
            state.mode.is_auto_grow(),
            state.cursor_surrounding_lines,
            visible_range.len(),
            line_height,
        );

        // 将光标或选区端点解析为内容空间中的位置。
        let visible_buffer_lines = &last_layout.visible_buffer_lines;
        let caret_for = |row: usize, offset: usize, affinity: bool| -> Point<Pixels> {
            // buffer 行 `row` 顶部在内容空间中的 y。
            let top = line_height * state.display_map.buffer_line_to_display_row(row);
            let line_origin = point(px(0.), top);

            if let Some(vi) = visible_buffer_lines.iter().position(|&bl| bl == row) {
                let line = &lines[vi];
                let line_start = last_layout.visible_line_byte_offsets[vi];
                // DOM 模式下 `dom()` 在 prepaint 阶段运行，而 `last_layout` 要到本帧 `paint`
                // 才会刷新，故输入过程中 `state.cursor()` 已超前于上一帧布局时，`offset` 可能
                // 超过本行的字节长度。此处把 `local` 钳制到行尾，避免 `position_for_index`
                // 返回 `None` 而回退到行首（x=0），表现为光标在一帧内跳到首位。
                let local = offset.saturating_sub(line_start).min(line.len());
                if let Some(pos) = line.position_for_index(local, last_layout, affinity) {
                    return line_origin + pos;
                }
            }
            line_origin
        };

        let current_row = Some(cursor_row);
        let cursor_pos = caret_for(cursor_row, cursor, state.cursor_line_end_affinity);
        let cursor_start = caret_for(sel_start_row, selected_range.start, false);
        let cursor_end = caret_for(sel_end_row, selected_range.end, false);

        // 光标尺寸与延迟滚动 x（主光标与额外光标共用）。
        let cursor_height = match state.size {
            crate::ElementSize::Large => 1.,
            crate::ElementSize::Small => 0.75,
            _ => 0.85,
        } * line_height;

        // 使光标匹配延迟滚动目标（下面应用），否则文本绘制在延迟偏移
        // 处而光标跟随光标滚动，在字段中间闪烁。
        let cursor_scroll_x = state
            .deferred_scroll_offset
            .map(|offset| offset.x)
            .unwrap_or(scroll_offset.x);

        let cursor_bounds = {
            let selection_changed = state.last_selected_range != Some(selected_range);
            let auto_scrolling = state.auto_scroll.is_active();
            if selection_changed && !is_selected_all {
                // 右对齐使用 0 边距：光标被单独钳制在边界内，
                // 因此我们从不针对边界光标滚动文本，避免首次点击跳变。
                let safety_margin = match last_layout.text_align {
                    // 输入框不做段落方向重排，`Start` / `End` 按 LTR 处理。
                    TextAlign::Left | TextAlign::Start => RIGHT_MARGIN,
                    TextAlign::Right | TextAlign::End => px(0.),
                    TextAlign::Center => cursor_width,
                };

                scroll_offset.x = if scroll_offset.x + cursor_pos.x
                    > (bounds.size.width - line_number_width - safety_margin)
                {
                    // 光标在右侧之外
                    bounds.size.width - line_number_width - safety_margin - cursor_pos.x
                } else if scroll_offset.x + cursor_pos.x < px(0.) {
                    // 光标在左侧之外
                    scroll_offset.x - cursor_pos.x
                } else {
                    scroll_offset.x
                };

                // 自动滚动接管 y 轴时抑制光标跟随，
                // 避免与后台滚动任务争抢。
                if !auto_scrolling {
                    // 若改变 scroll_offset.y，GPUI 将渲染并触发下一轮循环。
                    // 因此此处只按 `line_height` 调整偏移，使移动更平滑。
                    scroll_offset.y = if scroll_offset.y + cursor_pos.y
                        > bounds.size.height - top_bottom_margin
                    {
                        // 光标在底部之外
                        scroll_offset.y - line_height
                    } else if scroll_offset.y + cursor_pos.y < top_bottom_margin {
                        // 光标在顶部之外
                        (scroll_offset.y + line_height).min(px(0.))
                    } else {
                        scroll_offset.y
                    };
                }

                // 选区反向时跟随选区起点滚动
                if state.core.selection_reversed {
                    if scroll_offset.x + cursor_start.x < px(0.) {
                        // 选区起点在左侧之外
                        scroll_offset.x = -cursor_start.x;
                    }
                    if !auto_scrolling && scroll_offset.y + cursor_start.y < px(0.) {
                        // 选区起点在顶部之外
                        scroll_offset.y = -cursor_start.y;
                    }
                } else {
                    if scroll_offset.x + cursor_end.x <= px(0.) {
                        // 选区终点在左侧之外
                        scroll_offset.x = -cursor_end.x;
                    }
                    if !auto_scrolling && scroll_offset.y + cursor_end.y <= px(0.) {
                        // 选区终点在顶部之外
                        scroll_offset.y = -cursor_end.y;
                    }
                }
            }

            // 右对齐时，将光标钳制在 bounds 右边缘内，
            // 使其无需移动文本即可保持可见。
            let cursor_x = bounds.left() + cursor_pos.x + line_number_width + cursor_scroll_x;
            let cursor_x = if last_layout.text_align == TextAlign::Right {
                cursor_x.min(bounds.right() - cursor_width)
            } else {
                cursor_x
            };
            Some(Bounds::new(
                point(
                    cursor_x,
                    bounds.top() + cursor_pos.y + ((line_height - cursor_height) / 2.),
                ),
                size(cursor_width, cursor_height),
            ))
        };

        // 额外光标边界（多光标，与主光标同尺寸同滚动；`editor` feature 门控）。
        #[cfg(feature = "editor")]
        let extra_cursor_bounds = super::super::editor::editor_ui::extra_cursor_bounds(
            state,
            &caret_for,
            bounds,
            line_number_width,
            cursor_scroll_x,
            line_height,
            cursor_height,
            last_layout.text_align,
        );
        #[cfg(not(feature = "editor"))]
        let extra_cursor_bounds: Vec<Bounds<Pixels>> = Vec::new();

        if let Some(deferred_scroll_offset) = state.deferred_scroll_offset {
            scroll_offset = deferred_scroll_offset;
        }
        scroll_offset.y = clamp_auto_grow_vertical_scroll_offset(
            &state.mode,
            scroll_offset.y,
            scroll_size.height,
            bounds.size.height,
        );

        bounds.origin = bounds.origin + scroll_offset;

        (
            cursor_bounds,
            scroll_offset,
            current_row,
            extra_cursor_bounds,
        )
    }

    /// 将匹配范围布局为路径。
    pub(crate) fn layout_match_range(
        range: Range<usize>,
        last_layout: &LastLayout,
        bounds: &Bounds<Pixels>,
    ) -> Option<Path> {
        if range.is_empty() {
            return None;
        }

        if range.start < last_layout.visible_range_offset.start
            || range.end > last_layout.visible_range_offset.end
        {
            return None;
        }

        let line_height = last_layout.line_height;
        let visible_top = last_layout.visible_top;
        let lines = &last_layout.lines;
        let line_number_width = last_layout.line_number_width;

        let start_ix = range.start;
        let end_ix = range.end;

        // 从 visible_top 开始（已包含可见范围前所有行）；f64 累加防超长文档漂移
        let mut offset_y = RowTopY::new(visible_top);
        let mut line_corners = vec![];

        // 仅遍历可见（非隐藏）buffer 行
        for (prev_lines_offset, line) in last_layout
            .visible_line_byte_offsets
            .iter()
            .zip(lines.iter())
        {
            let prev_lines_offset = *prev_lines_offset;
            let line_size = line.size(line_height);
            let line_wrap_width = line_size.width;

            let line_origin = point(px(0.), offset_y.pixels());

            let line_cursor_start = line.position_for_index(
                start_ix.saturating_sub(prev_lines_offset),
                last_layout,
                false,
            );
            let line_cursor_end = line.position_for_index(
                end_ix.saturating_sub(prev_lines_offset),
                last_layout,
                false,
            );

            if line_cursor_start.is_some() || line_cursor_end.is_some() {
                // 行首/行尾索引必在行内，position_for_index 必有结果
                let start = line_cursor_start.unwrap_or_else(|| {
                    invariant(
                        line.position_for_index(0, last_layout, false),
                        "输入元素：行首索引必在行内",
                    )
                });

                let end = line_cursor_end.unwrap_or_else(|| {
                    invariant(
                        line.position_for_index(line.len(), last_layout, false),
                        "输入元素：行尾索引必在行内",
                    )
                });

                // 将选区拆分为多个片段
                let wrapped_lines =
                    (end.y / line_height).ceil() as usize - (start.y / line_height).ceil() as usize;

                let mut end_x = end.x;
                if wrapped_lines > 0 {
                    end_x = line_wrap_width;
                }

                // 空行选区至少保证 6px 宽度。
                end_x = end_x.max(start.x + px(6.));

                line_corners.push(Corners {
                    top_left: line_origin + point(start.x, start.y),
                    top_right: line_origin + point(end_x, start.y),
                    bottom_left: line_origin + point(start.x, start.y + line_height),
                    bottom_right: line_origin + point(end_x, start.y + line_height),
                });

                // 换行片段
                for i in 1..=wrapped_lines {
                    let indent = line.wrap_indent;
                    let start = point(indent, start.y + i as f32 * line_height);
                    let mut end = point(end.x, end.y + i as f32 * line_height);
                    if i < wrapped_lines {
                        end.x = line_size.width;
                    }

                    line_corners.push(Corners {
                        top_left: line_origin + point(start.x, start.y),
                        top_right: line_origin + point(end.x, start.y),
                        bottom_left: line_origin + point(start.x, start.y + line_height),
                        bottom_right: line_origin + point(end.x, start.y + line_height),
                    });
                }
            }

            if line_cursor_start.is_some() && line_cursor_end.is_some() {
                break;
            }

            offset_y.advance(line_size.height);
        }

        let mut points = vec![];
        if line_corners.is_empty() {
            return None;
        }

        // 修正角点，确保从左到右方向
        for corners in &mut line_corners {
            if corners.top_left.x > corners.top_right.x {
                std::mem::swap(&mut corners.top_left, &mut corners.top_right);
                std::mem::swap(&mut corners.bottom_left, &mut corners.bottom_right);
            }
        }

        for corners in &line_corners {
            points.push(corners.top_right);
            points.push(corners.bottom_right);
            points.push(corners.bottom_left);
        }

        let mut rev_line_corners = line_corners.iter().rev().peekable();
        while let Some(corners) = rev_line_corners.next() {
            points.push(corners.top_left);
            if let Some(next) = rev_line_corners.peek() {
                if next.top_left.x != corners.top_left.x {
                    points.push(point(next.top_left.x, corners.top_left.y));
                }
            }
        }

        let path_origin = bounds.origin + point(line_number_width, px(0.));
        // 上方已检查 line_corners 非空，每个角点必推入 3 个点
        let first_p = *invariant(points.first(), "输入元素：选区路径必有点");
        let mut builder = PathBuilder::fill();
        builder.move_to(path_origin + first_p);
        for p in points.iter().skip(1) {
            builder.line_to(path_origin + *p);
        }

        builder.build().ok()
    }

    /// 布局选区路径。
    fn layout_selections(
        &self,
        last_layout: &LastLayout,
        bounds: &mut Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<Path> {
        let state = self.state.read(cx);
        if !state.focus_handle.is_focused(window) {
            return Vec::new();
        }

        let mut selected_range = state.core.selected_range;
        if let Some(ime_marked_range) = &state.core.ime_marked_range {
            if !ime_marked_range.is_empty() {
                selected_range = (ime_marked_range.end..ime_marked_range.end).into();
            }
        }

        // 主选区 + 额外选区统一裁到可见范围，各自成 path。
        let mut ranges = Vec::new();
        if !selected_range.is_empty() {
            let mut range = selected_range;
            if state.masked {
                range.start = masked_display_offset(&state.core.text, range.start);
                range.end = masked_display_offset(&state.core.text, range.end);
            }
            let (start_ix, end_ix) = if range.start < range.end {
                (range.start, range.end)
            } else {
                (range.end, range.start)
            };
            ranges.push(start_ix..end_ix);
        }
        if !state.masked {
            for extra in &state.extra_selections {
                if extra.is_empty() {
                    continue;
                }
                let (start_ix, end_ix) = if extra.start < extra.end {
                    (extra.start, extra.end)
                } else {
                    (extra.end, extra.start)
                };
                ranges.push(start_ix..end_ix);
            }
        }

        ranges
            .into_iter()
            .filter_map(|range| {
                let clipped = range.start.max(last_layout.visible_range_offset.start)
                    ..range.end.min(last_layout.visible_range_offset.end);
                if clipped.is_empty() {
                    return None;
                }
                Self::layout_match_range(clipped, last_layout, bounds)
            })
            .collect()
    }

    /// 计算视口中的可见行范围。
    ///
    /// 返回
    ///
    /// - visible_range: 可见范围基于未换行行（0 起始）。
    /// - visible_buffer_lines: 可见范围内未隐藏的 buffer 行索引。
    /// - visible_top: 滚动视口中第一个可见行的顶部位置。
    fn calculate_visible_range(
        &self,
        state: &InputState,
        line_height: Pixels,
        input_height: Pixels,
    ) -> (Range<usize>, Vec<usize>, Pixels) {
        // 添加额外行，避免滚到底部时显示空白。
        let extra_rows = 1;
        if state.mode.is_single_line() {
            return (0..1, vec![0], px(0.));
        }

        let total_lines = state.display_map.wrap_row_count();
        let display_count = state.display_map.display_row_count();
        let buffer_line_count = state.display_map.buffer_line_count();
        if display_count == 0 || buffer_line_count == 0 {
            return (0..0, Vec::new(), px(0.));
        }

        let mut scroll_top = if let Some(deferred_scroll_offset) = state.deferred_scroll_offset {
            deferred_scroll_offset.y
        } else {
            state.scroll_handle.offset().y
        };
        scroll_top = clamp_auto_grow_vertical_scroll_offset(
            &state.mode,
            scroll_top,
            line_height * total_lines,
            input_height,
        );

        // 显示行均匀为 `line_height` 高，可见窗口直接映射为显示行范围。
        let viewport_top = (-scroll_top).max(px(0.));
        let viewport_bottom = viewport_top + input_height;
        let line_height_f = f32::from(line_height);
        let first_display =
            ((f32::from(viewport_top) / line_height_f).floor() as usize).min(display_count - 1);
        let last_display =
            ((f32::from(viewport_bottom) / line_height_f).ceil() as usize).min(display_count - 1);

        let start_line = state.display_map.display_row_to_buffer_line(first_display);
        let end_line = state.display_map.display_row_to_buffer_line(last_display);

        // 第一个可见 buffer 行顶部在内容空间中的 y。
        let visible_top = match state
            .display_map
            .buffer_line_to_display_row_range(start_line)
        {
            Some(range) => line_height * range.start,
            None => line_height * first_display,
        };

        let visible_range = start_line..(end_line + 1 + extra_rows).min(buffer_line_count);

        // 收集可见范围内的未隐藏 buffer 行
        let mut visible_buffer_lines = Vec::with_capacity(visible_range.len());
        for ix in visible_range.clone() {
            if state.display_map.visible_wrap_row_count_for_buffer_line(ix) > 0 {
                visible_buffer_lines.push(ix);
            }
        }

        (visible_range, visible_buffer_lines, visible_top)
    }

    /// 返回 (line_number_width, line_number_len)
    fn layout_line_numbers(
        state: &InputState,
        text: &Rope,
        font_size: Pixels,
        style: &TextStyle,
        window: &mut Window,
    ) -> (Pixels, usize) {
        let total_lines = text.lines_len();
        // 在最大行号之外再加一列，使右对齐数字与左边缘保持间距。
        let line_number_len = line_number_digits(total_lines);
        // 行号沟槽样式（宽度/间距/字体覆盖，`None` 跟默认；对标 gpui-kit GutterStyle）。
        let gutter = &state.gutter_style;

        let mut line_number_width = if state.mode.line_number() {
            let measure_size = gutter.font_size.unwrap_or(font_size);
            let measure_font = match &gutter.font_family {
                Some(family) => Font {
                    family: family.clone(),
                    ..style.font()
                },
                None => style.font(),
            };
            let empty_line_number = window.text_system().shape_line(
                "+".repeat(line_number_len).into(),
                measure_size,
                &[TextRun {
                    font_size: None,
                    len: line_number_len,
                    font: measure_font,
                    color: crate::black(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }],
                None,
            );

            let gap = gutter.gap.unwrap_or(LINE_NUMBER_RIGHT_MARGIN);
            let measured = empty_line_number.width + gap;
            // 最小宽度覆盖：实际宽度取测量宽与设定值的较大者。
            gutter.width.map(|w| measured.max(w)).unwrap_or(measured)
        } else if state.mode.is_multi_line() && state.mode.is_folding() {
            LINE_NUMBER_RIGHT_MARGIN
        } else {
            px(0.)
        };

        if state.mode.is_folding() {
            // 为折叠图标预留额外空间
            line_number_width += FOLD_ICON_HITBOX_WIDTH
        }

        // 自定义 gutter 列宽（有启用的 provider 才占宽；行号/文本/折叠自动右移）。
        #[cfg(feature = "editor")]
        {
            line_number_width += super::super::editor::gutter::gutter_column_width(state);
        }

        (line_number_width, line_number_len)
    }

    /// 为空白指示符（空格和制表符）布局塑形行。
    ///
    /// 返回 `WhitespaceIndicators`，包含空格和制表符字符的塑形行。
    fn layout_whitespace_indicators(
        state: &InputState,
        text_size: Pixels,
        style: &TextStyle,
        window: &mut Window,
        cx: &App,
    ) -> Option<WhitespaceIndicators> {
        if !state.show_whitespaces {
            return None;
        }

        let invisible_color = cx
            .theme()
            .highlight_theme
            .style
            .editor_invisible
            .unwrap_or(cx.theme().muted_foreground);

        let space_font_size = text_size.half();
        let tab_font_size = text_size;

        let space_text = SharedString::new_static("•");
        let space = window.text_system().shape_line(
            space_text.clone(),
            space_font_size,
            &[TextRun {
                font_size: None,
                len: space_text.len(),
                font: style.font(),
                color: invisible_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            }],
            None,
        );

        let tab_text = SharedString::new_static("→");
        let tab = window.text_system().shape_line(
            tab_text.clone(),
            tab_font_size,
            &[TextRun {
                font_size: None,
                len: tab_text.len(),
                font: style.font(),
                color: invisible_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            }],
            None,
        );

        Some(WhitespaceIndicators { space, tab })
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_lines(
        state: &InputState,
        display_text: &Rope,
        last_layout: &LastLayout,
        font_size: Pixels,
        runs: &[TextRun],
        bg_segments: &[(Range<usize>, Hsla)],
        whitespace_indicators: Option<WhitespaceIndicators>,
        long_line_ctx: Option<&LongLineContext>,
        window: &mut Window,
    ) -> Vec<LineLayout> {
        let is_single_line = state.mode.is_single_line();

        if is_single_line {
            let shaped_line = window.text_system().shape_line(
                display_text.to_string().into(),
                font_size,
                &runs,
                None,
            );

            let line_layout = LineLayout::new()
                .lines(smallvec::smallvec![shaped_line])
                .with_whitespaces(whitespace_indicators);
            return vec![line_layout];
        }

        // 空文本使用占位符，占位符不在 wrapper map 中。
        if state.core.text.len() == 0 {
            let placeholder_text = display_text.to_string();
            let mut placeholder_lines = SmallVec::new();

            for (line, line_runs) in placeholder_line_runs(&placeholder_text, runs) {
                let shaped_line = window.text_system().shape_line(
                    line.to_string().into(),
                    font_size,
                    &line_runs,
                    None,
                );
                placeholder_lines.push(shaped_line);
            }

            // 将占位符行保留在单个布局中，以与 visible_* 元数据保持平行。
            let line_layout = LineLayout::new()
                .lines(placeholder_lines)
                .with_whitespaces(whitespace_indicators);
            return vec![line_layout];
        }

        let mut lines = Vec::with_capacity(last_layout.visible_buffer_lines.len());

        for (vi, &buffer_line) in last_layout.visible_buffer_lines.iter().enumerate() {
            let line_text: String = display_text.slice_line(buffer_line).into();
            // 可见行索引来自 display_map 的快照，必能取到对应行
            let line_item = invariant(
                state.display_map.line(buffer_line),
                "输入元素：可见行必存在于 display_map",
            );

            debug_assert_eq!(line_item.len(), line_text.len());

            let mut wrapped_lines: SmallVec<[ShapedLine; 1]> = SmallVec::with_capacity(1);

            // 行全局字节偏移必须取布局快照中的真实偏移，不能按可视行累计
            // （折叠会隐藏中间行，累计值会小于真实偏移，导致 runs 切错位置，
            // 多字节字符时在 DirectWrite 按字节切片直接 panic）。
            let line_byte_offset = last_layout.visible_line_byte_offsets[vi];

            // 长行快路径：无软换行、足够长、等宽网格校验通过的整行只塑形可见横向窗口。
            if let Some(ctx) = long_line_ctx
                && line_item.wrapped_lines.len() == 1
                && line_item.wrapped_lines[0] == (0..line_text.len())
                && line_text.len() >= MIN_LONG_LINE_BYTES
                && let Some(index) = long_line_index_for(
                    state,
                    window,
                    buffer_line,
                    line_byte_offset,
                    &line_text,
                    ctx,
                )
            {
                let cols =
                    long_line::visible_col_range(&index, ctx.scroll_x, ctx.viewport_width, 2);
                let range = index.byte_for_col(cols.start)..index.byte_for_col(cols.end);
                let line_runs = runs_for_range(runs, line_byte_offset, &range);
                let line_runs = if bg_segments.is_empty() {
                    line_runs
                } else {
                    split_runs_by_bg_segments(
                        line_byte_offset + range.start,
                        &line_runs,
                        bg_segments,
                    )
                };
                let sub_line: SharedString = line_text[range].to_string().into();
                let shaped_line = window
                    .text_system()
                    .shape_line(sub_line, font_size, &line_runs, None);
                lines.push(LineLayout::long_line(
                    index,
                    cols.start,
                    shaped_line,
                    whitespace_indicators.clone(),
                ));
                continue;
            }

            for range in &line_item.wrapped_lines {
                let line_runs = runs_for_range(runs, line_byte_offset, &range);
                let line_runs = if bg_segments.is_empty() {
                    line_runs
                } else {
                    split_runs_by_bg_segments(
                        last_layout.visible_line_byte_offsets[vi] + (range.start),
                        &line_runs,
                        bg_segments,
                    )
                };

                let sub_line: SharedString = line_text[range.clone()].to_string().into();
                let shaped_line = window
                    .text_system()
                    .shape_line(sub_line, font_size, &line_runs, None);

                wrapped_lines.push(shaped_line);
            }

            // 使用第一个可视行的缩进宽度作为续行缩进。
            let wrap_indent = if line_item.indent > 0 && wrapped_lines.len() > 1 {
                let indent_byte_len = line_text
                    .char_indices()
                    .nth(line_item.indent as usize)
                    .map(|(ix, _)| ix)
                    .unwrap_or(line_text.len());
                wrapped_lines[0].x_for_index(indent_byte_len)
            } else {
                px(0.)
            };

            let line_layout = LineLayout::new()
                .lines(wrapped_lines)
                .wrap_indent(wrap_indent)
                .with_whitespaces(whitespace_indicators.clone());
            lines.push(line_layout);
        }

        lines
    }

    /// 计算文本装饰样式（含可见行样式提供者叠加）。
    fn highlight_lines(
        &self,
        visible_buffer_lines: &[usize],
        _visible_top: Pixels,
        visible_byte_range: Range<usize>,
        cx: &mut App,
    ) -> Option<Vec<(Range<usize>, HighlightStyle)>> {
        let state = self.state.read(cx);

        if state.masked {
            return None;
        }

        let mut base = compose_decoration_collections(
            Vec::new(),
            state.core.decorations.iter(),
            visible_byte_range,
        )
        .unwrap_or_default();

        if let Some(provider) = &state.visible_line_style_provider {
            for &line in visible_buffer_lines {
                let start = state.core.text.line_start_offset(line);
                let end = state.core.text.line_end_offset(line);
                let mut extra = provider(line, start..end);
                if !extra.is_empty() {
                    base.append(&mut extra);
                }
            }
            // 保持按起始位置有序，便于后续合并/绘制。
            base.sort_by_key(|(range, _)| (range.start, range.end));
        }

        if base.is_empty() { None } else { Some(base) }
    }
}

/// 文本元素的预绘制状态。
pub(crate) struct PrepaintState {
    /// 整个行的布局。
    last_layout: LastLayout,
    /// 仅包含视口中可见行的行号（基于 `visible_range`）。
    ///
    /// 子元素为软行。
    line_numbers: Option<Vec<SmallVec<[ShapedLine; 1]>>>,
    /// 整个行的可滚动区域大小。
    scroll_size: Size<Pixels>,
    cursor_bounds: Option<Bounds<Pixels>>,
    cursor_scroll_offset: Point<Pixels>,
    /// 额外光标边界（多光标，与主光标同滚动）。
    extra_cursor_bounds: Vec<Bounds<Pixels>>,
    /// 当前行索引（0 起始，无换行，与光标同行）。
    current_row: Option<usize>,
    /// 选区路径（主选区 + 额外选区）。
    selection_paths: Vec<Path>,
    indent_guides_path: Option<(Path, Option<Path>)>,
    /// 标尺路径（O5；`None` 即关闭；颜色 paint 阶段读 state）。
    #[cfg(feature = "editor")]
    rulers_path: Option<Path>,
    bounds: Bounds<Pixels>,
    /// 折叠图标布局数据（`editor` feature 门控，类型见 `editor_ui`）。
    #[cfg(feature = "editor")]
    fold_icon_layout: super::super::editor::editor_ui::FoldIconLayout,
    /// gutter 标记布局（`editor` feature 门控，类型见 `editor/gutter`）。
    #[cfg(feature = "editor")]
    gutter_markers: super::super::editor::gutter::GutterMarkersLayout,
    /// gutter 列宽（行号绘制 x 偏移用；关时 0）。
    #[cfg(feature = "editor")]
    gutter_width: Pixels,
}

impl PrepaintState {
    /// 返回考虑滚动偏移后的光标边界（若有）。
    fn cursor_bounds_with_scroll(&self) -> Option<Bounds<Pixels>> {
        self.cursor_bounds.map(|mut bounds| {
            bounds.origin.y += self.cursor_scroll_offset.y;
            bounds
        })
    }
}

impl IntoElement for TextElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    #[cfg(feature = "dom-backend")]
    fn dom(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) -> Option<DomNode> {
        let text_style = window.text_style();
        let rem_size = window.rem_size();
        let fg = text_style.color;
        let is_empty = self.state.read(cx).core.text.len() == 0;

        // DOM 模式下输入框文本需进入 DOM 树（canvas 不可见），否则输入内容无法显示。
        // 复用与 canvas 绘制一致的 display_text 计算（占位符 / 掩码 / 原文）。
        let (display, color) = {
            let state = self.state.read(cx);
            if is_empty {
                (
                    if self.placeholder.is_empty() {
                        SharedString::default()
                    } else {
                        self.placeholder.clone()
                    },
                    cx.theme().muted_foreground,
                )
            } else if state.masked {
                (
                    SharedString::from(
                        MASK_CHAR
                            .to_string()
                            .repeat(state.core.text.chars().count()),
                    ),
                    fg,
                )
            } else {
                (state.core.text.to_string().into(), fg)
            }
        };

        let font_size_override = self.state.read(cx).font_size_override;
        if display.is_empty() {
            return None;
        }

        // 先把需要的状态取出（释放对 cx 的不可变借用），再调用会可变借用 cx 的
        // `layout_cursor`，避免借用冲突。
        let (focused, blink_visible, disabled, single_line, last_layout, scroll_size) = {
            let state = self.state.read(cx);
            (
                state.focus_handle.is_focused(window),
                state.blink_cursor.read(cx).visible(),
                state.disabled,
                state.mode.is_single_line(),
                state.last_layout.clone(),
                state.scroll_size,
            )
        };
        let caret_visible = focused && blink_visible && !disabled;

        // 单行输入的光标不再插进文本流（那会把显示文本拆成两段 span，光标一动
        // 文本节点就被重建，浏览器原生选区随之失效、视觉上光标也会闪跳）。
        // 文本始终是容器的第一个子节点且内容稳定，光标是容器内的绝对定位元素，
        // 由 Web 平台用 Range 量出字形位置后摆放（见 `sync_dom_caret`）。
        let mut caret_offset_utf16 = None;
        if focused && !disabled && single_line {
            let state = self.state.read(cx);
            let offset = if is_empty {
                0
            } else if state.masked {
                masked_display_offset(&state.core.text, state.cursor())
            } else {
                state.cursor().min(state.core.text.len())
            }
            .min(display.len());
            let text = display.as_str();
            let mut offset = offset;
            while offset > 0 && !text.is_char_boundary(offset) {
                offset -= 1;
            }
            // 传给 Web 层的偏移用 UTF-16 码元（`Range` 的偏移单位），
            // 含代理对的字符（emoji 等）也能落准。
            caret_offset_utf16 = Some(text[..offset].encode_utf16().count());
        }

        // 多行仍用 canvas 同款的绝对定位光标（沿用上一帧文本布局）。
        let absolute_caret_bounds = if caret_visible && !single_line {
            last_layout.as_ref().and_then(|layout| {
                let mut cbounds = bounds;
                let (cb, _, _, _) =
                    self.layout_cursor(layout, &mut cbounds, scroll_size, window, cx);
                cb
            })
        } else {
            None
        };

        // 单行输入必须禁止折行并保留空白：DOM 模式下文本与行内光标由浏览器排布，
        // 一旦允许换行，长文本会折到第二行、光标跟着跳行；空白被折叠（默认
        // `pre-wrap` 之外的 `nowrap`）则字符数与光标偏移脱节。
        let white_space = if single_line {
            WhiteSpace::Pre
        } else {
            text_style.white_space
        };

        // 容器：输入框本身。文本与光标作为其内部子节点。
        let mut container_style = DomStyle::from_bounds(bounds);
        container_style.color = Some(color);
        container_style.font_size =
            Some(font_size_override.unwrap_or(text_style.font_size.to_pixels(rem_size)));
        container_style.font_family = Some(text_style.font_family.clone());
        container_style.font_weight = Some(text_style.font_weight);
        container_style.font_style = Some(text_style.font_style);
        container_style.line_height = Some(effective_line_height(&self.state.read(cx), window));
        container_style.white_space = Some(white_space);
        // 容器本身也要可选：用户从文字右侧空白起拖时，按压目标是容器而不是文本节点，
        // 容器不可选的话浏览器只放一个光标、拖不出选区（表现为「从后往前选不上」）。
        container_style.user_select = Some(true);

        // 文本子节点（`position:static` 随容器流动，不加绝对定位）：它是容器的
        // 第一个子节点且内容只在文本变化时更新，浏览器原生选区据此才稳定。
        let mut text_style2 = DomStyle::from_bounds(bounds);
        text_style2.position = DomPosition::Static;
        text_style2.color = Some(color);
        text_style2.font_size =
            Some(font_size_override.unwrap_or(text_style.font_size.to_pixels(rem_size)));
        text_style2.font_family = Some(text_style.font_family.clone());
        text_style2.font_weight = Some(text_style.font_weight);
        text_style2.font_style = Some(text_style.font_style);
        text_style2.line_height = Some(effective_line_height(&self.state.read(cx), window));
        text_style2.white_space = Some(white_space);

        let text_node = |text: SharedString| DomNode {
            kind: DomNodeKind::Text { text },
            style: text_style2.clone(),
            scroll_handle: None,
        };
        let mut children = vec![text_node(display)];
        if let Some(offset_utf16) = caret_offset_utf16 {
            let (cursor_width, caret_height) = {
                let state = self.state.read(cx);
                (state.cursor_width(), effective_line_height(state, window))
            };
            let mut caret_style = DomStyle::default();
            // 相对容器绝对定位：`left/top` 先给窗口坐标，`register` 会换算成相对
            // 容器原点的偏移；Web 平台每帧再用 Range 量到的字形位置覆盖。
            caret_style.position = DomPosition::Absolute;
            caret_style.left = bounds.origin.x;
            caret_style.top = bounds.origin.y;
            caret_style.width = cursor_width;
            caret_style.height = caret_height;
            caret_style.background_color = Some(cx.theme().caret);
            // 闪烁的隐藏半周用 opacity 隐藏而不是移除节点：节点结构保持不变，
            // 文本节点不会被重建，选区与光标位置都不会因闪烁被打断。
            caret_style.opacity = Some(if blink_visible { 1.0 } else { 0.0 });
            // 光标自身不参与原生选择：否则拖动经过它时选区锚点会落在空 div 上。
            caret_style.user_select = Some(false);
            let caret = DomNode {
                kind: DomNodeKind::Element {
                    tag: "div",
                    // Web 平台据此把光标摆到字形位置，并把隐藏 IME input 移过去，
                    // 使候选词窗口紧贴光标。
                    attrs: vec![
                        ("data-gpui-caret".to_string(), "1".to_string()),
                        (
                            "data-gpui-caret-offset".to_string(),
                            offset_utf16.to_string(),
                        ),
                    ],
                    children: Vec::new(),
                },
                style: caret_style,
                scroll_handle: None,
            };
            children.push(caret);
        }

        if let Some(cb) = absolute_caret_bounds {
            let mut caret_style = DomStyle::from_bounds(cb);
            caret_style.background_color = Some(cx.theme().caret);
            children.push(DomNode {
                kind: DomNodeKind::Element {
                    tag: "div",
                    attrs: vec![("data-gpui-caret".to_string(), "1".to_string())],
                    children: Vec::new(),
                },
                style: caret_style,
                scroll_handle: None,
            });
        }

        Some(DomNode {
            kind: DomNodeKind::Element {
                tag: "div",
                // 标记为输入框：DOM 层所有文本节点都带 `user-select:text`，事件层据此
                // 区分「点击正文需要保留原生选择」与「点击输入框需要聚焦隐藏 IME input」。
                attrs: vec![("data-gpui-input".to_string(), "1".to_string())],
                children,
            },
            style: container_style,
            scroll_handle: None,
        })
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _: Option<&crate::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let state = self.state.read(cx);
        let line_height = effective_line_height(state, window);

        let mut style = Style::default();
        style.size.width = relative(1.).into();
        if state.mode.is_multi_line() {
            style.flex_grow = 1.0;
            style.size.height = relative(1.).into();
            // 外部排版器给定行数时直接采用，避免 auto-grow 缓存造成首帧高度跳变。
            let rows = state
                .row_count_override
                .unwrap_or_else(|| {
                    if state.mode.is_auto_grow() {
                        state.mode.max_rows().min(state.mode.rows())
                    } else {
                        1
                    }
                })
                .max(1);
            style.min_size.height = (rows * line_height).into();
        } else {
            // 单行输入的最小高度应为行高。
            style.size.height = line_height.into();
        };

        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _: Option<&crate::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let style = window.text_style();
        let font = style.font();
        let font_size_override = self.state.read(cx).font_size_override;
        let text_size = font_size_override.unwrap_or(style.font_size.to_pixels(window.rem_size()));

        self.state.update(cx, |state, cx| {
            state.display_map.set_font(font, text_size, cx);
            state.display_map.ensure_text_prepared(&state.core.text, cx);
            // 字号变化会重算折行，但 auto-grow 的行数是缓存值。若不同步，切换段落后的
            // 首帧仍按旧行数布局，下一帧才跳到正确高度，表现为点击时行边界抖动。
            let rows_before = state.mode.rows();
            state.mode.update_auto_grow(&state.display_map);
            if state.mode.rows() != rows_before {
                cx.notify();
            }
        });

        let state = self.state.read(cx);
        let multi_line = state.mode.is_multi_line();
        let text = state.core.text.clone();
        let is_empty = text.len() == 0;
        let placeholder = self.placeholder.clone();

        let text_style = window.text_style();
        let disabled = state.disabled;
        let dim = |color: Hsla| if disabled { color.opacity(0.5) } else { color };
        // 编辑器正文色优先取高亮主题的 `editor.foreground`（主题可把正文压得比 UI 文字柔），
        // 普通输入框继续跟随容器的文本色。
        let editor_foreground = cx
            .theme()
            .highlight_theme
            .style
            .editor_foreground
            .filter(|_| state.mode.has_editor_chrome());
        let fg = dim(editor_foreground.unwrap_or(text_style.color));
        let (display_text, text_color) = if is_empty {
            (
                &Rope::from(placeholder.as_str()),
                dim(cx.theme().muted_foreground),
            )
        } else if state.masked {
            (
                &Rope::from(MASK_CHAR.to_string().repeat(text.chars().count())),
                fg,
            )
        } else {
            (&text, fg)
        };

        // 计算行号宽度
        let (line_number_width, line_number_len) =
            Self::layout_line_numbers(&state, &text, text_size, &text_style, window);

        let mut bounds = bounds;
        let wrap_width = if multi_line && state.soft_wrap {
            Some(bounds.size.width - line_number_width - state.wrap_width_inset)
        } else {
            None
        };

        let wrapping_indent = state.wrapping_indent;
        let wrap_width_changed = state
            .last_layout
            .as_ref()
            .map(|l| l.wrap_width != wrap_width)
            .unwrap_or(true);

        let wrapping_indent_changed = state
            .last_layout
            .as_ref()
            .map(|l| l.wrapping_indent != wrapping_indent)
            .unwrap_or(true);

        if wrap_width_changed || wrapping_indent_changed {
            self.state.update(cx, |state, cx| {
                state.display_map.on_layout_changed(wrap_width, cx);
                state.display_map.set_wrapping_indent(wrapping_indent, cx);
                // 折行变化同样会改变 auto-grow 的目标行数，立即同步，避免下一帧跳高。
                let rows_before = state.mode.rows();
                state.mode.update_auto_grow(&state.display_map);
                if state.mode.rows() != rows_before {
                    cx.notify();
                }
            });
        }

        let state = self.state.read(cx);
        let line_height = effective_line_height(state, window);

        // 长行横向窗口上下文：仅多行 + 无软换行 + 左对齐 + 非掩码/占位。
        let initial_scroll_x = state
            .deferred_scroll_offset
            .map(|offset| offset.x)
            .unwrap_or_else(|| state.scroll_handle.offset().x);
        let long_line_base = if multi_line
            && !state.soft_wrap
            && !state.masked
            && !is_empty
            && matches!(state.text_align, TextAlign::Left | TextAlign::Start)
        {
            detect_long_line_cell(window, &text_style.font(), text_size).map(|cell_width| {
                let text_system = window.text_system();
                LongLineContext {
                    cell_width,
                    font_id: text_system.resolve_font(&text_style.font()),
                    font_size: text_size,
                    scroll_x: initial_scroll_x,
                    viewport_width: (bounds.size.width - line_number_width).max(px(0.)),
                }
            })
        } else {
            None
        };

        let (visible_range, visible_buffer_lines, visible_top) =
            self.calculate_visible_range(&state, line_height, bounds.size.height);
        let visible_start_offset = state.core.text.line_start_offset(visible_range.start);
        let visible_end_offset = state
            .core
            .text
            .line_end_offset(visible_range.end.saturating_sub(1));

        let highlight_styles = self.highlight_lines(
            &visible_buffer_lines,
            visible_top,
            visible_start_offset..visible_end_offset,
            cx,
        );

        let state = self.state.read(cx);

        let visible_line_byte_offsets: Vec<usize> = visible_buffer_lines
            .iter()
            .map(|&bl| state.core.text.line_start_offset(bl))
            .collect();

        // 密码输入（masked: true）时，将字节偏移转换为掩码显示字节偏移，
        // 使 layout_match_range 和 position_for_index 在正确的坐标空间工作。
        let (visible_line_byte_offsets, visible_range_offset) = if state.masked {
            let offsets = visible_line_byte_offsets
                .iter()
                .map(|&o| masked_display_offset(&text, o))
                .collect();
            let range_offset = masked_display_offset(&text, visible_start_offset)
                ..masked_display_offset(&text, visible_end_offset);
            (offsets, range_offset)
        } else {
            (
                visible_line_byte_offsets,
                visible_start_offset..visible_end_offset,
            )
        };

        let mut last_layout = LastLayout {
            visible_range,
            visible_buffer_lines,
            visible_line_byte_offsets,
            visible_top,
            visible_range_offset,
            line_height,
            wrap_width,
            wrapping_indent,
            line_number_width,
            lines: Rc::new(vec![]),
            cursor_bounds: None,
            text_align: state.text_align,
            content_width: bounds.size.width,
        };

        let run = TextRun {
            font_size: None,
            len: display_text.len(),
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let marked_run = TextRun {
            font_size: None,
            len: 0,
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: Some(UnderlineStyle {
                thickness: px(1.),
                color: Some(text_color),
                wavy: false,
            }),
            strikethrough: None,
        };

        let ime_marked_range = ime_marked_display_range(
            &text,
            state.core.ime_marked_range.as_ref().map(|m| m.start..m.end),
            state.masked,
        );

        // 装饰背景色段（搜索标黄等）：highlight_styles 自带背景色，
        // 透传给布局绘制；为空时保持空切片快捷路径。
        let bg_segments: Vec<(Range<usize>, Hsla)> = highlight_styles
            .as_ref()
            .map(|styles| {
                styles
                    .iter()
                    .filter_map(|(range, style)| {
                        style.background_color.map(|color| (range.clone(), color))
                    })
                    .collect()
            })
            .unwrap_or_default();

        let runs = if let (false, Some(highlight_styles)) = (is_empty, highlight_styles) {
            let mut runs = Vec::with_capacity(highlight_styles.len() + 2);

            // 高亮只覆盖可视字节区间，但行裁剪（`runs_for_range`）按全文 0 起计算，
            // 必须用默认样式补齐可视区前后的缺口，否则滚动到底部后 runs 基址错位，
            // 行文本空白/错乱（多字节字符时直接 panic）。
            let visible_start = last_layout.visible_range_offset.start;
            let visible_end = last_layout.visible_range_offset.end;
            if visible_start > 0 {
                runs.extend(split_run_for_ime_underline(
                    TextRun {
                        len: visible_start,
                        ..run.clone()
                    },
                    0..visible_start,
                    ime_marked_range.clone(),
                    marked_run.underline,
                ));
            }
            for (range, style) in &highlight_styles {
                let mut run = text_style.clone().highlight(*style).to_run(range.len());
                // 装饰里带字号时逐片段生效（Word 那种一行内几个字放大），
                // 没有字号的片段继续用行基准字号。
                run.font_size = style.font_size;
                if disabled {
                    run.color = run.color.opacity(0.5);
                }

                runs.extend(split_run_for_ime_underline(
                    run,
                    range.clone(),
                    ime_marked_range.clone(),
                    marked_run.underline,
                ));
            }
            if visible_end < display_text.len() {
                runs.extend(split_run_for_ime_underline(
                    TextRun {
                        len: display_text.len() - visible_end,
                        ..run
                    },
                    visible_end..display_text.len(),
                    ime_marked_range,
                    marked_run.underline,
                ));
            }
            runs
        } else {
            split_run_for_ime_underline(
                run,
                0..display_text.len(),
                ime_marked_range,
                marked_run.underline,
            )
            .into_vec()
        };

        // 在布局前为空白指示符创建塑形行
        let whitespace_indicators =
            Self::layout_whitespace_indicators(&state, text_size, &text_style, window, cx);

        let lines = Self::layout_lines(
            &state,
            &display_text,
            &last_layout,
            text_size,
            &runs,
            &bg_segments,
            whitespace_indicators.clone(),
            long_line_base.as_ref(),
            window,
        );

        let mut longest_line_width = wrap_width.unwrap_or(px(0.));
        // 1. 单行
        // 2. 多行且未启用软换行。
        if state.mode.is_single_line() || !state.soft_wrap {
            let longest_row = state.display_map.longest_row();
            let longest_line: SharedString =
                state.core.text.slice_line(longest_row).to_string().into();
            // 长行：横向滚动宽度改由 cell 索引测量，不再整行 shape。
            let mut measured_by_index = false;
            if let Some(ctx) = long_line_base.as_ref()
                && longest_line.len() >= MIN_LONG_LINE_BYTES
            {
                let line_start = state.core.text.line_start_offset(longest_row);
                if let Some(index) =
                    long_line_index_for(&state, window, longest_row, line_start, &longest_line, ctx)
                {
                    longest_line_width = index.total_width();
                    measured_by_index = true;
                }
            }
            if !measured_by_index {
                longest_line_width = window
                    .text_system()
                    .shape_line(
                        longest_line.clone(),
                        text_size,
                        &[TextRun {
                            font_size: None,
                            len: longest_line.len(),
                            font: style.font(),
                            color: crate::black(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        }],
                        wrap_width,
                    )
                    .width;
            }
        }
        last_layout.lines = Rc::new(lines);

        let total_wrapped_lines = state.display_map.wrap_row_count();
        let empty_bottom_height = empty_bottom_height(
            state.mode.has_editor_chrome(),
            state.scroll_beyond_last_line,
            bounds.size.height,
            line_height,
        );

        let mut scroll_size = size(
            if longest_line_width + line_number_width + RIGHT_MARGIN > bounds.size.width {
                longest_line_width + line_number_width + RIGHT_MARGIN
            } else {
                longest_line_width
            },
            (total_wrapped_lines as f32 * line_height + empty_bottom_height)
                .max(bounds.size.height),
        );

        // TODO: 右侧应留出一些间距，便于聚焦到边界位置
        if last_layout.text_align == TextAlign::Right || last_layout.text_align == TextAlign::Center
        {
            scroll_size.width = longest_line_width + line_number_width;
        }

        // 计算保持光标在视图内的滚动偏移

        // 在 layout_cursor 用滚动偏移修改 bounds.origin 之前保存未滚动的 x。
        // 折叠图标及其命中框必须使用此值，使其在水平滚动时保持在沟槽中
        //（`editor` feature 门控，平时不用）。
        let input_bounds = bounds;
        #[cfg(feature = "editor")]
        let original_x = bounds.origin.x;

        let (cursor_bounds, cursor_scroll_offset, current_row, extra_cursor_bounds) =
            self.layout_cursor(&last_layout, &mut bounds, scroll_size, window, cx);
        last_layout.cursor_bounds = cursor_bounds;

        // 光标横向滚动越出已塑形窗口：同一帧内按新滚动偏移重算窗口并重新塑形
        //（长行光标定位走 cell 索引，不受窗口影响，因此光标边界无需重算）。
        if let Some(base) = long_line_base
            && cursor_scroll_offset.x != base.scroll_x
            && last_layout.lines.iter().any(|line| line.is_long_line())
        {
            let ctx = LongLineContext {
                scroll_x: cursor_scroll_offset.x,
                ..base
            };
            let state = self.state.read(cx);
            let relaid = Self::layout_lines(
                &state,
                &display_text,
                &last_layout,
                text_size,
                &runs,
                &bg_segments,
                whitespace_indicators,
                Some(&ctx),
                window,
            );
            last_layout.lines = Rc::new(relaid);
        }

        let selection_paths = self.layout_selections(&last_layout, &mut bounds, window, cx);

        let state = self.state.read(cx);
        let line_numbers = if state.mode.line_number() {
            // 行号颜色跟着高亮主题走，主题没写时退回弱化/正文前景色；
            // `GutterStyle.color/active_color` 优先于主题（对标 gpui-kit）。
            let gutter = &state.gutter_style;
            let line_number_color = gutter
                .color
                .or(cx.theme().highlight_theme.style.editor_line_number)
                .unwrap_or(cx.theme().muted_foreground);
            let active_line_number_color = gutter
                .active_color
                .or(cx.theme().highlight_theme.style.editor_active_line_number)
                .unwrap_or(cx.theme().foreground);
            let line_number_font = || match &gutter.font_family {
                Some(family) => Font {
                    family: family.clone(),
                    ..style.font()
                },
                None => style.font(),
            };
            let line_number_size = gutter.font_size.unwrap_or(text_size);
            let mut line_numbers = Vec::with_capacity(last_layout.visible_buffer_lines.len());
            let other_line_runs = vec![TextRun {
                font_size: None,
                len: line_number_len,
                font: line_number_font(),
                color: line_number_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            }];
            let current_line_runs = vec![TextRun {
                font_size: None,
                len: line_number_len,
                font: line_number_font(),
                color: active_line_number_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            }];

            // 构建行号
            for (line, &buffer_line) in last_layout
                .lines
                .iter()
                .zip(last_layout.visible_buffer_lines.iter())
            {
                let line_no: SharedString =
                    format!("{:>width$}", buffer_line + 1, width = line_number_len).into();

                let runs = if current_row == Some(buffer_line) {
                    &current_line_runs
                } else {
                    &other_line_runs
                };

                let mut sub_lines: SmallVec<[ShapedLine; 1]> = SmallVec::new();
                sub_lines.push(window.text_system().shape_line(
                    line_no,
                    line_number_size,
                    &runs,
                    None,
                ));
                for _ in 0..line.wrapped_lines.len().saturating_sub(1) {
                    sub_lines.push(ShapedLine::default());
                }
                line_numbers.push(sub_lines);
            }
            Some(line_numbers)
        } else {
            None
        };

        let indent_guides_path =
            self.layout_indent_guides(state, &bounds, &last_layout, &text_style, window);
        #[cfg(feature = "editor")]
        let rulers_path = self.layout_rulers(state, &bounds, &last_layout, &text_style, window);
        state
            .editor_scrollbar_snapshot
            .set(Some(EditorScrollbarSnapshot::new(
                input_bounds,
                &last_layout,
                scroll_size,
                cursor_scroll_offset,
                state,
            )));
        // 折叠图标布局（`editor` feature 门控）。
        #[cfg(feature = "editor")]
        let fold_icon_layout = super::super::editor::editor_ui::layout_fold_icons(
            &self.state,
            original_x,
            &bounds,
            &last_layout,
            window,
            cx,
        );

        // gutter 标记布局（`editor` feature 门控；行号区最左固定格）。
        #[cfg(feature = "editor")]
        let gutter_markers = super::super::editor::gutter::layout_gutter_markers(
            &self.state,
            bounds.origin,
            &last_layout,
            last_layout.line_height,
            window,
            cx,
        );
        #[cfg(feature = "editor")]
        let gutter_width = gutter_markers.width;

        PrepaintState {
            bounds,
            last_layout,
            scroll_size,
            line_numbers,
            cursor_bounds,
            cursor_scroll_offset,
            extra_cursor_bounds,
            current_row,
            selection_paths,
            indent_guides_path,
            #[cfg(feature = "editor")]
            rulers_path,
            #[cfg(feature = "editor")]
            fold_icon_layout,
            #[cfg(feature = "editor")]
            gutter_markers,
            #[cfg(feature = "editor")]
            gutter_width,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _: Option<&crate::InspectorElementId>,
        input_bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (focus_handle, show_cursor, disabled, selected_range) = {
            let state = self.state.read(cx);
            (
                state.focus_handle.clone(),
                state.show_cursor(window, cx),
                state.disabled,
                state.core.selected_range,
            )
        };
        let focused = focus_handle.is_focused(window);
        let bounds = prepaint.bounds;
        let text_align = prepaint.last_layout.text_align;

        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.state.clone()),
            cx,
        );

        // 绘制多行文本
        let line_height = prepaint.last_layout.line_height;
        let origin = bounds.origin;

        let invisible_top_padding = prepaint.last_layout.visible_top;
        let active_line_color = cx
            .theme()
            .highlight_theme
            .style
            .editor_active_line
            .map(|color| if disabled { color.opacity(0.5) } else { color });

        // 绘制活动行（行顶 f64 累加）
        let mut offset_y = RowTopY::new(px(0.));
        if let Some(line_numbers) = prepaint.line_numbers.as_ref() {
            offset_y.advance(invisible_top_padding);

            // 每项为普通行。
            for (lines, &buffer_line) in line_numbers
                .iter()
                .zip(prepaint.last_layout.visible_buffer_lines.iter())
            {
                let is_active = prepaint.current_row == Some(buffer_line);
                let p = point(input_bounds.origin.x, origin.y + offset_y.pixels());
                let height = line_height * lines.len() as f32;
                // 绘制当前行背景
                if is_active {
                    if let Some(bg_color) = active_line_color {
                        window.paint_quad(fill(
                            Bounds::new(p, size(bounds.size.width, height)),
                            bg_color,
                        ));
                    }
                }
                offset_y.advance_rows(lines.len(), line_height);
            }
        }

        // 绘制缩进参考线
        if let Some((normal, active)) = prepaint.indent_guides_path.take() {
            let (color, active_color) = {
                let state = self.state.read(cx);
                (
                    state
                        .indent_guide_color
                        .unwrap_or_else(|| cx.theme().border.opacity(0.85)),
                    state
                        .indent_guide_active_color
                        .unwrap_or_else(|| cx.theme().border.opacity(1.0)),
                )
            };
            window.paint_path(normal, color);
            if let Some(active) = active {
                window.paint_path(active, active_color);
            }
        }

        // 绘制标尺（O5；列竖线，颜色读 state，`None` 跟主题边框色）
        #[cfg(feature = "editor")]
        if let Some(path) = prepaint.rulers_path.take() {
            let color = self
                .state
                .read(cx)
                .ruler_color
                .unwrap_or_else(|| cx.theme().border);
            window.paint_path(path, color);
        }

        // 滚动条偏移始终为正，从左位置开始（装饰背景与文本共用）。
        let scroll_offset = if text_align == TextAlign::Right {
            (prepaint.scroll_size.width - prepaint.bounds.size.width).max(px(0.))
        } else if text_align == TextAlign::Center {
            (prepaint.scroll_size.width - prepaint.bounds.size.width)
                .half()
                .max(px(0.))
        } else {
            px(0.)
        };

        // 绘制装饰背景（搜索标黄/语法高亮块等），在选区之下、文本之下。
        {
            let mut bg_offset_y = RowTopY::new(invisible_top_padding);
            for line in prepaint.last_layout.lines.iter() {
                let p = point(
                    origin.x + prepaint.last_layout.line_number_width + (scroll_offset),
                    origin.y + bg_offset_y.pixels(),
                );
                let _ = line.paint_background(
                    p,
                    line_height,
                    text_align,
                    Some(prepaint.last_layout.content_width),
                    window,
                    cx,
                );
                bg_offset_y.advance(line.size(line_height).height);
            }
        }

        // 绘制选区（含额外选区）
        if window.is_window_active() {
            for path in prepaint.selection_paths.drain(..) {
                window.paint_path(path, cx.theme().selection);
            }
        }

        // 绘制文本（行顶 f64 累加，装饰背景同口径）
        let mut offset_y = RowTopY::new(invisible_top_padding);

        for (line, &buffer_line) in prepaint
            .last_layout
            .lines
            .iter()
            .zip(prepaint.last_layout.visible_buffer_lines.iter())
        {
            let _row = buffer_line;
            let line_y = origin.y + offset_y.pixels();
            let p = point(
                origin.x + prepaint.last_layout.line_number_width + (scroll_offset),
                line_y,
            );

            // 绘制实际行
            _ = line.paint(
                p,
                line_height,
                text_align,
                Some(prepaint.last_layout.content_width),
                window,
                cx,
            );
            offset_y.advance(line.size(line_height).height);
        }

        // 绘制闪烁光标（含额外光标，同闪烁）
        if focused && show_cursor {
            if let Some(cursor_bounds) = prepaint.cursor_bounds_with_scroll() {
                window.paint_quad(fill(cursor_bounds, cx.theme().caret));
            }
            for extra in &prepaint.extra_cursor_bounds {
                let mut extra = *extra;
                extra.origin.y += prepaint.cursor_scroll_offset.y;
                window.paint_quad(fill(extra, cx.theme().caret));
            }
        }

        // 绘制行号（行顶 f64 累加，与文本绘制同口径）
        let mut offset_y = RowTopY::new(px(0.));
        if let Some(line_numbers) = prepaint.line_numbers.as_ref() {
            offset_y.advance(invisible_top_padding);

            if let Some(gutter_bg) = cx.theme().highlight_theme.style.editor_gutter_background {
                window.paint_quad(fill(
                    Bounds {
                        origin: input_bounds.origin,
                        size: size(
                            prepaint.last_layout.line_number_width - LINE_NUMBER_RIGHT_MARGIN,
                            input_bounds.size.height,
                        ),
                    },
                    gutter_bg,
                ));
            }

            // 每项为普通行。
            for (lines, &buffer_line) in line_numbers
                .iter()
                .zip(prepaint.last_layout.visible_buffer_lines.iter())
            {
                // gutter 列开启时行号右移（文本/折叠经加宽自动右移）。
                #[cfg(feature = "editor")]
                let p = point(
                    input_bounds.origin.x + prepaint.gutter_width,
                    origin.y + offset_y.pixels(),
                );
                #[cfg(not(feature = "editor"))]
                let p = point(input_bounds.origin.x, origin.y + offset_y.pixels());
                let is_active = prepaint.current_row == Some(buffer_line);

                let height = line_height * lines.len() as f32;
                // 绘制活动行号背景
                if is_active {
                    if let Some(bg_color) = active_line_color {
                        #[cfg(feature = "editor")]
                        let bg_width = prepaint.last_layout.line_number_width
                            - LINE_NUMBER_RIGHT_MARGIN
                            - prepaint.gutter_width;
                        #[cfg(not(feature = "editor"))]
                        let bg_width =
                            prepaint.last_layout.line_number_width - LINE_NUMBER_RIGHT_MARGIN;
                        window.paint_quad(fill(Bounds::new(p, size(bg_width, height)), bg_color));
                    }
                }

                for line in lines {
                    _ = line.paint(p, line_height, TextAlign::Left, None, window, cx);
                    offset_y.advance(line_height);
                }
            }
        }

        // 绘制折叠图标（仅悬停或当前行可见；`editor` feature 门控）。
        #[cfg(feature = "editor")]
        super::super::editor::editor_ui::paint_fold_icons(
            &mut prepaint.fold_icon_layout,
            prepaint.current_row,
            window,
            cx,
        );

        // 绘制 gutter 标记（行号区最左；`editor` feature 门控）。
        #[cfg(feature = "editor")]
        super::super::editor::gutter::paint_gutter_markers(
            &mut prepaint.gutter_markers,
            window,
            cx,
        );

        // 绘制行内提示（文本流之外 overlay；`editor` feature 门控）。
        #[cfg(feature = "editor")]
        super::super::editor::editor_ui::paint_inlay_hints(
            &self.state,
            &prepaint.last_layout,
            point(
                origin.x + prepaint.last_layout.line_number_width + (scroll_offset),
                origin.y + invisible_top_padding,
            ),
            line_height,
            window,
            cx,
        );

        self.state.update(cx, |state, cx| {
            state.last_layout = Some(prepaint.last_layout.clone());
            state.last_bounds = Some(bounds);
            state.last_cursor = Some(state.cursor());
            state.set_input_bounds(input_bounds, cx);
            state.last_selected_range = Some(selected_range);
            state.scroll_size = prepaint.scroll_size;
            state.update_scroll_offset(Some(prepaint.cursor_scroll_offset), cx);
            state.deferred_scroll_offset = None;

            cx.notify();
        });

        self.paint_mouse_listeners(window, cx);
    }
}

/// 将占位文本拆分为显示行，并将 runs 裁剪到每行。
fn placeholder_line_runs<'a>(
    display_text: &'a str,
    runs: &[TextRun],
) -> Vec<(&'a str, Vec<TextRun>)> {
    let mut result = Vec::new();
    let mut line_offset = 0;

    for line in display_text.split('\n') {
        let line_runs = runs_for_range(runs, line_offset, &(0..line.len()));
        debug_assert_eq!(
            line_runs.iter().map(|run| run.len).sum::<usize>(),
            line.len()
        );
        result.push((line, line_runs));
        // 在整个占位符坐标空间中前进，包含分隔符。
        line_offset += line.len() + 1;
    }

    result
}

/// 获取给定范围的 runs。
///
/// 范围是换行行的字节范围。
pub(super) fn runs_for_range(
    runs: &[TextRun],
    line_offset: usize,
    range: &Range<usize>,
) -> Vec<TextRun> {
    let mut result = vec![];
    let range = (line_offset + range.start)..(line_offset + range.end);
    let mut cursor = 0;

    for run in runs {
        let run_start = cursor;
        let run_end = cursor + run.len;

        if run_end <= range.start {
            cursor = run_end;
            continue;
        }

        if run_start >= range.end {
            break;
        }

        let start = range.start.max(run_start) - run_start;
        let end = range.end.min(run_end) - run_start;
        let len = end - start;

        if len > 0 {
            result.push(TextRun { len, ..run.clone() });
        }

        cursor = run_end;
    }

    result
}

/// 拆分 run，使 IME 标记范围获得下划线样式。
fn split_run_for_ime_underline(
    run: TextRun,
    run_range: Range<usize>,
    marked_range: Option<Range<usize>>,
    marked_underline: Option<UnderlineStyle>,
) -> SmallVec<[TextRun; 3]> {
    if run.len == 0 {
        return SmallVec::new();
    }

    let Some(marked) = marked_range else {
        return [run].into_iter().collect();
    };

    let intersection_start = run_range.start.max(marked.start);
    let intersection_end = run_range.end.min(marked.end);
    if intersection_start >= intersection_end {
        return [run].into_iter().collect();
    }

    [
        TextRun {
            len: intersection_start - run_range.start,
            ..run.clone()
        },
        TextRun {
            len: intersection_end - intersection_start,
            underline: marked_underline,
            ..run.clone()
        },
        TextRun {
            len: run_range.end - intersection_end,
            ..run
        },
    ]
    .into_iter()
    .filter(|run| run.len > 0)
    .collect()
}

/// 按背景段拆分 runs，用于文档颜色高亮。
fn split_runs_by_bg_segments(
    start_offset: usize,
    runs: &[TextRun],
    bg_segments: &[(Range<usize>, Hsla)],
) -> Vec<TextRun> {
    let mut result = vec![];

    let mut cursor = start_offset;
    for run in runs {
        let mut run_start = cursor;
        let run_end = cursor + run.len;

        for (bg_range, bg_color) in bg_segments {
            if run_end <= bg_range.start || run_start >= bg_range.end {
                continue;
            }

            // 存在重叠
            if run_start < bg_range.start {
                // 添加背景范围之前的部分
                result.push(TextRun {
                    len: bg_range.start - run_start,
                    ..run.clone()
                });
            }

            // 添加带背景颜色的重叠部分
            let overlap_start = run_start.max(bg_range.start);
            let overlap_end = run_end.min(bg_range.end);
            let text_color = if bg_color.l >= 0.5 {
                crate::black()
            } else {
                crate::white()
            };

            let run_len = overlap_end.saturating_sub(overlap_start);
            if run_len > 0 {
                result.push(TextRun {
                    len: run_len,
                    color: text_color,
                    ..run.clone()
                });

                cursor = bg_range.end;
                run_start = cursor;
            }
        }

        if run_end > cursor {
            // 添加背景范围之后的部分
            result.push(TextRun {
                len: run_end - cursor,
                ..run.clone()
            });
        }

        cursor = run_end;
    }

    result
}

#[cfg(test)]
mod tests {
    use crate::geometry::{Bounds, Edges};
    use crate::{HighlightStyle, TextRun, black, blue, font, point, px, red, size};
    use ropey::Rope;

    use super::*;

    /// 行号位数按总行数自适应：9 位行号（亿级行）宽度 = 位数 + 一列留白
    /// （对标 gpui-kit `e028806a` 的 9 位行号）。
    #[test]
    fn test_line_number_digits_adaptive() {
        assert_eq!(line_number_digits(0), 2);
        assert_eq!(line_number_digits(1), 2);
        assert_eq!(line_number_digits(9), 2);
        assert_eq!(line_number_digits(10), 3);
        assert_eq!(line_number_digits(99_999_999), 9);
        // 9 位行号：最大行号 100,000,000 共 9 位，加留白列 = 10。
        assert_eq!(line_number_digits(100_000_000), 10);
        assert_eq!(line_number_digits(1_000_000_000), 11);
    }

    #[test]
    fn test_plain_text_decorations_include_unstyled_gaps() {
        let decoration = HighlightStyle {
            background_color: Some(red()),
            ..Default::default()
        };
        let styles = compose_decorations(Vec::new(), [(2..5, decoration)], 0..10).unwrap();

        assert_eq!(
            styles
                .iter()
                .map(|(range, _)| range.clone())
                .collect::<Vec<_>>(),
            vec![0..2, 2..5, 5..10]
        );
        assert_eq!(styles[0].1, HighlightStyle::default());
        assert_eq!(styles[1].1.background_color, Some(red()));
        assert_eq!(styles[2].1, HighlightStyle::default());
    }

    #[test]
    fn test_first_decoration_collection_has_precedence() {
        let first = [TextDecoration::new(
            0..4,
            HighlightStyle {
                background_color: Some(red()),
                ..Default::default()
            },
        )];
        let second = [TextDecoration::new(
            0..4,
            HighlightStyle {
                background_color: Some(blue()),
                ..Default::default()
            },
        )];

        let styles =
            compose_decoration_collections(Vec::new(), [&first[..], &second[..]], 0..4).unwrap();

        assert_eq!(styles.len(), 1);
        assert_eq!(styles[0].1.background_color, Some(red()));
    }

    #[test]
    fn test_editor_scrollbar_layout_uses_current_scroll_size() {
        let input_bounds = Bounds::new(point(px(10.), px(20.)), size(px(300.), px(80.)));
        let paddings = Edges {
            top: px(2.),
            right: px(3.),
            bottom: px(5.),
            left: px(7.),
        };

        let layout =
            EditorScrollbarLayout::new(input_bounds, px(40.), size(px(1000.), px(200.)), paddings);

        assert_eq!(
            layout.bounds,
            Bounds::new(point(px(47.), px(18.)), size(px(266.), px(87.)))
        );
        assert_eq!(layout.scroll_size, size(px(976.), px(200.)));

        let layout_without_gutter =
            EditorScrollbarLayout::new(input_bounds, px(0.), size(px(500.), px(120.)), paddings);

        assert_eq!(
            layout_without_gutter.bounds,
            Bounds::new(point(px(10.), px(18.)), size(px(303.), px(87.)))
        );
        assert_eq!(layout_without_gutter.scroll_size, size(px(513.), px(120.)));
    }

    #[test]
    fn test_auto_grow_scroll_offset_is_clamped_to_current_viewport() {
        let mode = InputMode::auto_grow(3, 8);

        assert_eq!(
            clamp_auto_grow_vertical_scroll_offset(&mode, px(-260.), px(340.), px(160.)),
            px(-180.)
        );
        assert_eq!(
            clamp_auto_grow_vertical_scroll_offset(&mode, px(-40.), px(340.), px(160.)),
            px(-40.)
        );
        assert_eq!(
            clamp_auto_grow_vertical_scroll_offset(&mode, px(20.), px(340.), px(160.)),
            px(0.)
        );

        let plain_text = InputMode::plain_text().multi_line(true);
        assert_eq!(
            clamp_auto_grow_vertical_scroll_offset(&plain_text, px(-260.), px(340.), px(160.)),
            px(-260.)
        );
    }

    #[test]
    fn test_runs_for_range() {
        let run = TextRun {
            font_size: None,
            len: 0,
            font: font(".SystemUIFont"),
            color: black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };

        // use hello this-is-test
        let runs = vec![
            // use
            TextRun {
                len: 3,
                ..run.clone()
            },
            // \s
            TextRun {
                len: 1,
                ..run.clone()
            },
            // hello
            TextRun {
                len: 5,
                ..run.clone()
            },
            // \s
            TextRun {
                len: 1,
                ..run.clone()
            },
            // this-is-test
            TextRun { len: 12, ..run },
        ];

        #[track_caller]
        fn assert_runs(actual: Vec<TextRun>, expected: &[usize]) {
            let left = actual.iter().map(|run| run.len).collect::<Vec<_>>();
            assert_eq!(left, expected);
        }

        assert_runs(runs_for_range(&runs, 0, &(0..0)), &[]);
        assert_runs(runs_for_range(&runs, 0, &(0..100)), &[3, 1, 5, 1, 12]);

        assert_runs(runs_for_range(&runs, 0, &(0..6)), &[3, 1, 2]);
        assert_runs(runs_for_range(&runs, 0, &(1..6)), &[2, 1, 2]);
        assert_runs(runs_for_range(&runs, 0, &(3..10)), &[1, 5, 1]);
        assert_runs(runs_for_range(&runs, 0, &(5..8)), &[3]);
        assert_runs(runs_for_range(&runs, 3, &(0..3)), &[1, 2]);
        assert_runs(runs_for_range(&runs, 3, &(2..10)), &[4, 1, 3]);
        assert_runs(runs_for_range(&runs, 9, &(0..8)), &[1, 7]);
    }

    #[test]
    fn test_split_runs_preserve_ime_underline_across_highlight_boundaries() {
        let underline = UnderlineStyle {
            thickness: px(1.),
            color: Some(black()),
            wavy: false,
        };

        let runs = [0..4, 4..10]
            .into_iter()
            .flat_map(|range| {
                split_run_for_ime_underline(
                    TextStyle::default().to_run(range.len()),
                    range,
                    Some(2..7),
                    Some(underline),
                )
            })
            .collect::<Vec<_>>();

        assert_eq!(
            runs.iter()
                .map(|run| (run.len, run.underline.is_some()))
                .collect::<Vec<_>>(),
            vec![(2, false), (2, true), (3, true), (3, false)]
        );
    }

    #[test]
    fn test_split_run_applies_ime_underline_without_highlighting() {
        let underline = UnderlineStyle {
            thickness: px(1.),
            color: Some(black()),
            wavy: false,
        };

        let runs = split_run_for_ime_underline(
            TextStyle::default().to_run(10),
            0..10,
            Some(2..7),
            Some(underline),
        );

        assert_eq!(
            runs.iter()
                .map(|run| (run.len, run.underline.is_some()))
                .collect::<Vec<_>>(),
            vec![(2, false), (5, true), (3, false)]
        );
        assert!(
            split_run_for_ime_underline(TextStyle::default().to_run(0), 0..0, None, None)
                .is_empty()
        );
    }

    #[test]
    fn test_masked_ime_underline_splits_on_mask_char_boundaries() {
        let underline = UnderlineStyle {
            thickness: px(1.),
            color: Some(black()),
            wavy: false,
        };
        let text = Rope::from("abcdef");
        let mask_len = MASK_CHAR.len_utf8();

        assert_eq!(
            ime_marked_display_range(&text, Some(4..6), false),
            Some(4..6)
        );
        assert_eq!(ime_marked_display_range(&text, None, true), None);
        assert_eq!(
            ime_marked_display_range(&text, Some(4..6), true),
            Some(4 * mask_len..6 * mask_len)
        );

        let display_text = MASK_CHAR.to_string().repeat(text.chars().count());
        let runs = split_run_for_ime_underline(
            TextStyle::default().to_run(display_text.len()),
            0..display_text.len(),
            ime_marked_display_range(&text, Some(4..6), true),
            Some(underline),
        );

        let mut offset = 0;
        for run in &runs {
            assert!(display_text.is_char_boundary(offset));
            offset += run.len;
        }
        assert_eq!(offset, display_text.len());
    }

    #[test]
    fn test_placeholder_line_runs() {
        let run = TextRun {
            font_size: None,
            len: 0,
            font: font(".SystemUIFont"),
            color: black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };

        let runs = vec![
            TextRun {
                len: 2,
                ..run.clone()
            },
            TextRun {
                len: 2,
                ..run.clone()
            },
            TextRun { len: 1, ..run },
        ];

        let placeholder_runs = placeholder_line_runs("ab\n\nc", &runs);

        let lines = placeholder_runs
            .iter()
            .map(|(line, _)| *line)
            .collect::<Vec<_>>();
        assert_eq!(lines, vec!["ab", "", "c"]);

        let run_lengths = placeholder_runs
            .iter()
            .map(|(_, line_runs)| line_runs.iter().map(|run| run.len).collect::<Vec<_>>())
            .collect::<Vec<_>>();
        assert_eq!(run_lengths, vec![vec![2], vec![], vec![1]]);
    }

    #[test]
    fn test_split_runs_by_bg_segments() {
        let run = TextRun {
            font_size: None,
            len: 0,
            font: font(".SystemUIFont"),
            color: blue(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };

        let runs = vec![
            TextRun {
                len: 5,
                ..run.clone()
            },
            TextRun {
                len: 7,
                ..run.clone()
            },
            TextRun { len: 24, ..run },
        ];

        let bg_segments = vec![(8..12, red()), (12..18, blue())];
        let result = split_runs_by_bg_segments(5, &runs, &bg_segments);
        assert_eq!(
            result.iter().map(|run| run.len).collect::<Vec<_>>(),
            vec![3, 2, 2, 5, 1, 23]
        );
        assert_eq!(result[0].color, blue());
        assert_eq!(result[1].color, black());
        assert_eq!(result[2].color, black());
        assert_eq!(result[3].color, black());
        assert_eq!(result[4].color, black());
        assert_eq!(result[5].color, blue());
    }

    #[test]
    fn test_empty_bottom_height_without_chrome() {
        // 单行 / 纯文本 / 自动增长模式从不预留底部空白，无论是否覆盖。
        for override_rows in [None, Some(0), Some(3), Some(99)] {
            assert_eq!(
                empty_bottom_height(false, override_rows, px(800.), px(20.)),
                px(0.),
            );
        }
    }

    #[test]
    fn test_empty_bottom_height_with_chrome() {
        // `None`：约半视口，下限 `BOTTOM_MARGIN_ROWS * line_height`，
        // 使小视口上的空白区域不会坍缩到"少于几行"。
        let line_height = px(20.);

        // 视口远高于下限 → 半视口生效。
        assert_eq!(
            empty_bottom_height(true, None, px(800.), line_height),
            px(400.),
        );

        // 视口短于 2 × 下限 → 下限生效。
        let floor = BOTTOM_MARGIN_ROWS * line_height;
        assert_eq!(empty_bottom_height(true, None, px(40.), line_height), floor);
    }

    #[test]
    fn test_empty_bottom_height_explicit_row_count() {
        // `Some(n)`：精确为 `n` 个行高。调用方完全控制尾部空白空间。
        let line_height = px(20.);

        for rows in [0_usize, 1, 3, 8, 64] {
            let expected = rows as f32 * line_height;
            assert_eq!(
                empty_bottom_height(true, Some(rows), px(800.), line_height),
                expected,
            );
            // 极小视口：仍精确为 `n × line_height`。
            assert_eq!(
                empty_bottom_height(true, Some(rows), px(20.), line_height),
                expected,
            );
        }
    }

    #[test]
    fn test_cursor_surrounding_padding_auto_grow() {
        // 自动增长输入始终按一行填充，无论是否覆盖或可见行数。
        let line_height = px(20.);
        for override_lines in [None, Some(0), Some(3), Some(99)] {
            for visible_lines in [0_usize, 1, 8, 64] {
                assert_eq!(
                    cursor_surrounding_padding(true, override_lines, visible_lines, line_height,),
                    line_height,
                );
            }
        }
    }

    #[test]
    fn test_cursor_surrounding_padding_default() {
        // `None`：历史启发式 —— 普通视口为 `BOTTOM_MARGIN_ROWS`，
        // 小视口（小于 `BOTTOM_MARGIN_ROWS × 8` 行高）回退到一行。
        let line_height = px(20.);

        // 小视口 → 一行回退。
        let small = BOTTOM_MARGIN_ROWS * 8 - 1;
        assert_eq!(
            cursor_surrounding_padding(false, None, small, line_height),
            line_height,
        );

        // `BOTTOM_MARGIN_ROWS × 8` 边界翻转为完整边距。
        let boundary = BOTTOM_MARGIN_ROWS * 8;
        assert_eq!(
            cursor_surrounding_padding(false, None, boundary, line_height),
            BOTTOM_MARGIN_ROWS * line_height,
        );

        // 足够大的视口。
        assert_eq!(
            cursor_surrounding_padding(false, None, 100, line_height),
            BOTTOM_MARGIN_ROWS * line_height,
        );
    }

    #[test]
    fn test_cursor_surrounding_padding_explicit() {
        // `Some(n)`：视口足够时精确为 `n × line_height`；
        // 不足时饱和到半视口。
        let line_height = px(20.);

        for lines in [0_usize, 1, 2, 5, 50] {
            let raw = lines as f32 * line_height;
            for visible_lines in [0_usize, 1, 8, 100] {
                let viewport_half = (visible_lines as f32 * line_height).half();
                assert_eq!(
                    cursor_surrounding_padding(false, Some(lines), visible_lines, line_height,),
                    raw.min(viewport_half),
                );
            }
        }
    }

    #[test]
    fn test_cursor_surrounding_padding_saturates_against_viewport() {
        // 小视口上的激进覆盖不得产生大于可见区域一半的填充——
        // 否则底部自动滚入阈值低于顶部阈值，逐帧滚动调整失去稳定不动点。
        let line_height = px(20.);

        // 覆盖远大于视口 → 钳制到一半。
        let visible_lines = 10;
        let viewport_half = (visible_lines as f32 * line_height).half();
        assert_eq!(
            cursor_surrounding_padding(false, Some(50), visible_lines, line_height),
            viewport_half,
        );

        // 覆盖在范围内 → 原样返回。
        let visible_lines = 40;
        assert_eq!(
            cursor_surrounding_padding(false, Some(3), visible_lines, line_height),
            3.0 * line_height,
        );
    }

    /// 长行快路径测试宿主：渲染真实 `Input` 元素触发布局。
    struct LongLineProbe {
        state: Entity<InputState>,
    }

    impl crate::Render for LongLineProbe {
        fn render(
            &mut self,
            window: &mut Window,
            cx: &mut crate::Context<Self>,
        ) -> impl crate::IntoElement {
            use crate::{IntoElement as _, ParentElement as _, RenderOnce as _, Styled as _};
            crate::div()
                .font_family("Consolas")
                .w(px(300.))
                .h(px(120.))
                .child(
                    crate::input_ui::Input::new(&self.state)
                        .render(window, cx)
                        .into_element(),
                )
        }
    }

    /// 建一个渲染长行的测试窗口并完成首次绘制，返回状态与可视测试上下文。
    fn long_line_window(
        cx: &mut crate::TestAppContext,
        text: String,
        soft_wrap: bool,
    ) -> (Entity<InputState>, &mut crate::VisualTestContext) {
        use crate::AppContext as _;
        cx.update(crate::input_ui::init);
        cx.update(crate::theme::init);
        let (probe, cx) = cx.add_window_view(move |window, cx| {
            let state = cx.new(|cx| {
                let mut state = InputState::new(window, cx)
                    .multi_line(true)
                    .soft_wrap(soft_wrap);
                state.set_value(&text, window, cx);
                state
            });
            LongLineProbe { state }
        });
        let state = probe.read_with(cx, |probe, _| probe.state.clone());
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        (state, cx)
    }

    /// 长行只塑形可见横向窗口，逻辑长度/滚动宽度仍按整行 cell 索引计算。
    #[rgpui::test]
    fn long_line_shapes_only_visible_window(cx: &mut crate::TestAppContext) {
        let (state, cx) = long_line_window(cx, "a".repeat(4000), false);
        let (is_long, wrapped_count, shaped_len, line_len, scroll_width) =
            state.read_with(cx, |state, _| {
                let layout = state.last_layout.as_ref().expect("应已完成布局");
                let line = &layout.lines[0];
                (
                    line.is_long_line(),
                    line.wrapped_lines.len(),
                    line.wrapped_lines[0].len,
                    line.len(),
                    state.scroll_size.width,
                )
            });
        assert!(is_long, "4000 列等宽 ASCII 长行应走横向窗口快路径");
        assert_eq!(wrapped_count, 1);
        assert!(
            shaped_len > 0 && shaped_len < 200,
            "只应塑形可见窗口（约视口 300px / cell 宽度），实际 {shaped_len} 字节"
        );
        assert_eq!(line_len, 4000, "行逻辑长度仍为整行字节数");
        assert!(
            scroll_width > px(30000.),
            "滚动宽度应由 cell 索引测出整行宽度，而不是只算塑形窗口，实际 {scroll_width:?}"
        );
    }

    /// 窗口外定位/命中测试走 cell 索引；光标滚动出窗口时同一帧重算窗口。
    #[rgpui::test]
    fn long_line_cursor_and_hit_test_use_cell_index(cx: &mut crate::TestAppContext) {
        let (state, cx) = long_line_window(cx, "a".repeat(4000), false);
        // 光标移到行尾：横向滚动应越出初始窗口，并在同一帧内重新塑形新窗口。
        cx.update(|_, cx| {
            state.update(cx, |state, cx| {
                state.set_selected_range(3999..3999, cx);
            });
        });
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let (start_col, cursor_x, closest, position_x, shaped_len) =
            state.read_with(cx, |state, _| {
                let layout = state.last_layout.as_ref().expect("应已完成布局");
                let line = &layout.lines[0];
                let cell = line.wrapped_lines[0].width / line.wrapped_lines[0].len as f32;
                (
                    line.long_line_start_col().expect("仍是长行窗口"),
                    layout.cursor_bounds.map(|bounds| bounds.origin.x),
                    line.closest_index_for_x(px(cell.0 * 10.0), layout),
                    line.position_for_index(3999, layout, false)
                        .map(|pos| pos.x),
                    line.wrapped_lines[0].len,
                )
            });
        assert!(
            start_col > 0,
            "光标滚到行尾后窗口应平移到行尾附近，实际 start_col={start_col}"
        );
        assert!(shaped_len < 200, "重算后仍只塑形可见窗口");
        assert!(cursor_x.is_some(), "行尾光标应有边界");
        assert_eq!(closest, 10, "窗口外命中测试按 cell 宽度换算列号");
        let position_x = position_x.expect("长行任意偏移都应能定位");
        assert!(
            position_x > px(30000.),
            "行尾定位走 cell 索引，不依赖已塑形窗口，实际 {position_x:?}"
        );
    }

    /// 回退条件：短行、tab、宽字符、软换行都不走长行快路径。
    #[rgpui::test]
    fn long_line_falls_back_for_short_tab_wide_and_wrap(cx: &mut crate::TestAppContext) {
        let cases: Vec<(&str, String, bool)> = vec![
            ("短行", "abc".to_string(), false),
            ("tab", format!("a\t{}", "b".repeat(1000)), false),
            ("宽字符", "中".repeat(1000), false),
            ("软换行", "a".repeat(2000), true),
        ];
        for (name, text, soft_wrap) in cases {
            let (state, cx) = long_line_window(cx, text, soft_wrap);
            let is_long = state.read_with(cx, |state, _| {
                state
                    .last_layout
                    .as_ref()
                    .map(|layout| layout.lines.iter().any(|line| line.is_long_line()))
                    .unwrap_or(false)
            });
            assert!(!is_long, "{name} 应回退完整塑形");
        }
    }
}
