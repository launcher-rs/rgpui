use crate::{
    Bounds, Context, EntityInputHandler as _, Hsla, Path, PathBuilder, Pixels, SharedString,
    TextRun, TextStyle, Window, point, px,
};
use ropey::RopeSlice;

use super::{
    Indent, IndentInline, InputState, LastLayout, Outdent, OutdentInline, RopeExt as _,
    input::element::TextElement, input::mode::InputMode,
};

/// 内部不变量：结果为 `Err` 说明前提被破坏（路径构建失败等），必须立刻暴露。
///
/// 统一走这里而不是散落的 `unwrap`：语义与原先一致（同样 panic），但把「这是不变量
/// 断言」的意图写进调用点，模块级 `deny` 仍能拦住随手写的 unwrap。
#[inline]
#[allow(clippy::panic)] // 不变量断言：前提被破坏必须立刻暴露
fn invariant_result<T, E>(result: Result<T, E>, message: &str) -> T {
    match result {
        Ok(value) => value,
        Err(_) => panic!("{message}"),
    }
}

/// 制表符大小设置，用于缩进计算。
#[derive(Debug, Copy, Clone)]
pub struct TabSize {
    /// 默认是 2
    pub tab_size: usize,
    /// 设置为 true 时使用 `\t` 作为 tab 缩进，默认是 false
    pub hard_tabs: bool,
}

impl Default for TabSize {
    fn default() -> Self {
        Self {
            tab_size: 2,
            hard_tabs: false,
        }
    }
}

impl TabSize {
    pub(super) fn to_string(&self) -> SharedString {
        if self.hard_tabs {
            "\t".into()
        } else {
            " ".repeat(self.tab_size).into()
        }
    }

    /// 计算行的缩进大小（以空格计）。
    pub fn indent_count(&self, line: &RopeSlice) -> usize {
        let mut count = 0;
        for ch in line.chars() {
            match ch {
                '\t' => count += self.tab_size,
                ' ' => count += 1,
                _ => break,
            }
        }

        count
    }
}

impl InputMode {
    #[inline]
    pub(super) fn is_indentable(&self) -> bool {
        match self {
            InputMode::PlainText { multi_line, .. } => *multi_line,
            _ => false,
        }
    }
}

/// 参与缩进引导线计算的可见行输入。
#[derive(Debug, Clone, Copy)]
pub(super) struct IndentGuideLine {
    /// 该行在 buffer 中的行号（用于判断是否光标所在行）。
    pub(super) buffer_line: usize,
    /// 该行实际缩进字符数（空白行传 0，由延续逻辑沿用上一行）。
    pub(super) indent_count: usize,
    /// 该行是否为空行（长度为 0）。
    pub(super) blank: bool,
    /// 该行折行后的行数（至少 1），决定引导线纵向高度。
    pub(super) wrapped_rows: usize,
}

/// 缩进引导线的全局参数（同一帧内所有可见行共用）。
#[derive(Debug, Clone, Copy)]
pub(super) struct IndentGuideParams {
    /// 每个缩进级别对应的字符列数（tab 宽度，必须大于 0）。
    pub(super) tab_size: usize,
    /// 单行行高。
    pub(super) line_height: Pixels,
    /// 首条可见行顶部的 y 坐标（局部坐标）。
    pub(super) top: Pixels,
    /// 每个缩进级别的像素宽度（未配置时由调用方回退到 tab 宽度）。
    pub(super) step_width: Pixels,
    /// 引导线基准 x（行号宽度 + 位置偏移）。
    pub(super) base_x: Pixels,
    /// 光标所在 buffer 行。
    pub(super) cursor_line: usize,
    /// 光标所在行的缩进字符数。
    pub(super) cursor_indent: usize,
}

/// 一条缩进引导线段（局部坐标，尚未平移 `bounds.origin`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct IndentGuideSegment {
    /// 竖线 x 坐标。
    pub(super) x: Pixels,
    /// 竖线顶端 y 坐标。
    pub(super) top: Pixels,
    /// 竖线底端 y 坐标。
    pub(super) bottom: Pixels,
    /// 是否属于当前光标所在块（加强绘制）。
    pub(super) active: bool,
}

/// 解析缩进引导线每个级别的宽度：显式配置优先，未配置时回退到 tab 宽度。
pub(super) fn resolve_indent_guide_step(configured: Option<Pixels>, tab_width: Pixels) -> Pixels {
    configured.unwrap_or(tab_width)
}

/// 计算缩进引导线几何：当前块加强、空白行延续、折行贯穿、可配置列宽与位置偏移。
///
/// 纯几何计算，不接触 `InputState` 与 `Window`，便于单测覆盖回退与偏移语义。
pub(super) fn collect_indent_guides(
    lines: &[IndentGuideLine],
    params: &IndentGuideParams,
) -> Vec<IndentGuideSegment> {
    let tab_size = params.tab_size;
    let active_level = if tab_size > 0 && params.cursor_indent >= tab_size {
        ((params.cursor_indent / tab_size) - 1) * tab_size
    } else {
        usize::MAX
    };

    let mut segments = Vec::new();
    let mut offset_y = params.top;
    let mut last_indents: Vec<Pixels> = Vec::new();

    for line in lines {
        let mut current_indents = Vec::new();
        let row_h = params.line_height * line.wrapped_rows.max(1) as f32;
        let line_indent_count = if line.blank {
            // 空白行延续引导线：沿用上一行缩进。
            last_indents.len() * tab_size
        } else {
            line.indent_count
        };
        if line_indent_count > 0 && tab_size > 0 {
            for offset in (0..line_indent_count).step_by(tab_size) {
                let x = params.base_x + params.step_width * offset as f32 / tab_size as f32;
                let is_active = active_level != usize::MAX
                    && offset == active_level
                    && (line.buffer_line == params.cursor_line || line_indent_count > active_level);
                segments.push(IndentGuideSegment {
                    x,
                    top: offset_y,
                    bottom: offset_y + row_h,
                    active: is_active,
                });
                current_indents.push(x);
            }
        } else if !last_indents.is_empty() {
            for x in &last_indents {
                segments.push(IndentGuideSegment {
                    x: *x,
                    top: offset_y,
                    bottom: offset_y + row_h,
                    active: false,
                });
            }
            current_indents = last_indents.clone();
        }

        offset_y += row_h;
        last_indents = current_indents;
    }

    segments
}

impl TextElement {
    /// 测量给定列数在像素中的缩进宽度。
    fn measure_indent_width(&self, style: &TextStyle, column: usize, window: &Window) -> Pixels {
        let font_size = style.font_size.to_pixels(window.rem_size());
        let layout = window.text_system().shape_line(
            crate::SharedString::from(" ".repeat(column)),
            font_size,
            &[TextRun {
                font_size: None,
                len: column,
                font: style.font(),
                color: Hsla::default(),
                background_color: None,
                strikethrough: None,
                underline: None,
            }],
            None,
        );

        layout.width
    }

    /// 布局缩进参考线路径。
    pub(super) fn layout_indent_guides(
        &self,
        state: &InputState,
        bounds: &Bounds<Pixels>,
        last_layout: &LastLayout,
        text_style: &TextStyle,
        window: &mut Window,
    ) -> Option<(Path, Option<Path>)> {
        if !state.mode.has_indent_guides() {
            return None;
        }

        let tab_size = state.mode.tab_size();
        let tab_width = self.measure_indent_width(text_style, tab_size.tab_size, window);
        // 引导线列宽：显式配置优先，未配置时回退到 tab 宽度。
        let step_width = resolve_indent_guide_step(state.indent_guide_width, tab_width);
        let base_x = last_layout.line_number_width + state.indent_guide_offset.unwrap_or(px(0.));
        let stroke_width = state.indent_guide_line_width.unwrap_or(px(1.));
        let mut builder = PathBuilder::stroke(stroke_width);
        let mut active_builder = PathBuilder::stroke(stroke_width);

        let cursor_offset = state.cursor().min(state.core.text.len());
        let cursor_line = state.core.text.offset_to_point(cursor_offset).row;
        let cursor_indent = tab_size.indent_count(&state.core.text.slice_line(cursor_line));

        let lines: Vec<IndentGuideLine> = last_layout
            .visible_buffer_lines
            .iter()
            .zip(last_layout.lines.iter())
            .map(|(&buffer_line, line_layout)| {
                let line = state.core.text.slice_line(buffer_line);
                IndentGuideLine {
                    buffer_line,
                    indent_count: if line.len() > 0 {
                        tab_size.indent_count(&line)
                    } else {
                        0
                    },
                    blank: line.len() == 0,
                    wrapped_rows: line_layout.wrapped_lines.len().max(1),
                }
            })
            .collect();

        let segments = collect_indent_guides(
            &lines,
            &IndentGuideParams {
                tab_size: tab_size.tab_size,
                line_height: last_layout.line_height,
                top: last_layout.visible_top,
                step_width,
                base_x,
                cursor_line,
                cursor_indent,
            },
        );
        let mut has_active = false;
        for segment in segments {
            let top = point(segment.x, segment.top);
            let bottom = point(segment.x, segment.bottom);
            if segment.active {
                has_active = true;
                active_builder.move_to(top);
                active_builder.line_to(bottom);
            } else {
                builder.move_to(top);
                builder.line_to(bottom);
            }
        }

        builder.translate(bounds.origin);
        let normal = invariant_result(builder.build(), "缩进线：路径构建器必非空");
        let active = if has_active {
            active_builder.translate(bounds.origin);
            Some(invariant_result(
                active_builder.build(),
                "缩进线：路径构建器必非空",
            ))
        } else {
            None
        };
        Some((normal, active))
    }

    /// 布局标尺路径（O5）：每列一条贯穿可视高度的竖线。
    ///
    /// 列为字符数；x 按数字 advance 折算（等宽字体精确，变宽字体近似，文档注明）；
    /// 视口固定（不随横向滚动，v1 约束）；空列表返回 `None`。
    /// 颜色不在此解析（prepaint 持有 state 读锁，`cx` 可变借用冲突），paint 阶段读
    /// `ruler_color`（`None` 跟主题边框色）。
    /// `editor` feature 门控（读门控字段）。
    #[cfg(feature = "editor")]
    pub(super) fn layout_rulers(
        &self,
        state: &InputState,
        bounds: &Bounds<Pixels>,
        last_layout: &LastLayout,
        text_style: &TextStyle,
        window: &mut Window,
    ) -> Option<Path> {
        if state.rulers.is_empty() {
            return None;
        }
        // 数字 advance：塑形十个数字取均值（与缩进测量同款手法）。
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let digits = crate::SharedString::from("0123456789");
        let shaped = window.text_system().shape_line(
            digits,
            font_size,
            &[TextRun {
                font_size: None,
                len: 10,
                font: text_style.font(),
                color: Hsla::default(),
                background_color: None,
                strikethrough: None,
                underline: None,
            }],
            None,
        );
        let digit_advance = shaped.width() * 0.1;
        let mut builder = PathBuilder::stroke(px(1.));
        let height = bounds.size.height;
        for column in &state.rulers {
            let x = last_layout.line_number_width + digit_advance * (*column as f32);
            builder.move_to(point(x, px(0.)));
            builder.line_to(point(x, height));
        }
        builder.translate(bounds.origin);
        // 缩进引导线均已 move_to/line_to 过，路径必可构建
        let path = invariant_result(builder.build(), "缩进线：路径构建器必非空");
        Some(path)
    }
}

impl InputState {
    /// 设置多行模式是否显示缩进参考线，默认 false（编辑器显式打开）。
    ///
    /// 仅多行生效（单行忽略）。
    pub fn indent_guides(mut self, indent_guides: bool) -> Self {
        debug_assert!(self.mode.is_multi_line());
        if let InputMode::PlainText {
            indent_guides: l, ..
        } = &mut self.mode
        {
            *l = indent_guides;
        }
        self
    }

    /// 运行时设置是否显示缩进参考线，仅多行生效（单行忽略）。
    pub fn set_indent_guides(
        &mut self,
        indent_guides: bool,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        debug_assert!(self.mode.is_multi_line());
        if let InputMode::PlainText {
            indent_guides: l, ..
        } = &mut self.mode
        {
            *l = indent_guides;
        }
        cx.notify();
    }

    /// 设置缩进引导线颜色（`None` 跟主题边框色）。
    pub fn set_indent_guide_color(&mut self, color: Option<Hsla>, cx: &mut Context<Self>) {
        self.indent_guide_color = color;
        cx.notify();
    }

    /// 设置当前缩进块引导线颜色（`None` 使用更强主题边框色）。
    pub fn set_indent_guide_active_color(&mut self, color: Option<Hsla>, cx: &mut Context<Self>) {
        self.indent_guide_active_color = color;
        cx.notify();
    }

    /// 设置缩进引导线每个级别的宽度（builder 版，`None` 回退到 tab 宽度）。
    pub fn indent_guide_width(mut self, width: Option<Pixels>) -> Self {
        self.indent_guide_width = width;
        self
    }

    /// 设置缩进引导线每个级别的宽度（`None` 回退到 tab 宽度）。
    pub fn set_indent_guide_width(&mut self, width: Option<Pixels>, cx: &mut Context<Self>) {
        self.indent_guide_width = width;
        cx.notify();
    }

    /// 设置缩进引导线线宽（builder 版，`None` 默认 1px）。
    pub fn indent_guide_line_width(mut self, width: Option<Pixels>) -> Self {
        self.indent_guide_line_width = width;
        self
    }

    /// 设置缩进引导线线宽（`None` 默认 1px）。
    pub fn set_indent_guide_line_width(&mut self, width: Option<Pixels>, cx: &mut Context<Self>) {
        self.indent_guide_line_width = width;
        cx.notify();
    }

    /// 设置缩进引导线位置偏移（builder 版，`None` 为 0）。
    pub fn indent_guide_offset(mut self, offset: Option<Pixels>) -> Self {
        self.indent_guide_offset = offset;
        self
    }

    /// 设置缩进引导线位置偏移（相对默认位置的水平偏移，`None` 为 0）。
    pub fn set_indent_guide_offset(&mut self, offset: Option<Pixels>, cx: &mut Context<Self>) {
        self.indent_guide_offset = offset;
        cx.notify();
    }

    #[cfg(feature = "editor")]
    /// 设置标尺列（builder 版，字符数；空即关，O5）。
    ///
    /// 等宽字体精确（x 按数字 advance 折算），变宽字体近似；视口固定不随横向滚动。
    pub fn rulers(mut self, columns: Vec<usize>) -> Self {
        self.rulers = columns;
        self
    }

    #[cfg(feature = "editor")]
    /// 设置标尺列（创建后修改；空即关）。
    pub fn set_rulers(&mut self, columns: Vec<usize>, cx: &mut Context<Self>) {
        self.rulers = columns;
        cx.notify();
    }

    #[cfg(feature = "editor")]
    /// 设置标尺颜色（`None` 跟主题边框色）。
    pub fn set_ruler_color(&mut self, color: Option<Hsla>, cx: &mut Context<Self>) {
        self.ruler_color = color;
        cx.notify();
    }

    /// 设置输入框的制表符大小，仅多行生效（单行/自动增长忽略）。
    pub fn tab_size(mut self, tab: TabSize) -> Self {
        debug_assert!(self.mode.is_multi_line());
        match &mut self.mode {
            InputMode::PlainText { tab: t, .. } => *t = tab,
            _ => {}
        }
        self
    }

    /// 内联缩进（Tab 键），光标处插入缩进。
    pub(super) fn indent_inline(
        &mut self,
        _: &IndentInline,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.indent(false, window, cx);
    }

    /// 块级缩进（Cmd+]），为选区每行行首插入缩进。
    pub(super) fn indent_block(&mut self, _: &Indent, window: &mut Window, cx: &mut Context<Self>) {
        self.indent(true, window, cx);
    }

    /// 内联减少缩进（Shift+Tab），删除光标前一个缩进。
    pub(super) fn outdent_inline(
        &mut self,
        _: &OutdentInline,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.outdent(false, window, cx);
    }

    /// 块级减少缩进（Cmd+[），删除选区每行行首缩进。
    pub(super) fn outdent_block(
        &mut self,
        _: &Outdent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.outdent(true, window, cx);
    }

    /// 对选区执行缩进。`block` 为 true 时即使无选区也缩进整行。
    pub(super) fn indent(&mut self, block: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            cx.propagate();
            return;
        }
        if !self.mode.is_indentable() {
            cx.propagate();
            return;
        };

        let tab_indent = self.mode.tab_size().to_string();
        let selected_range = self.core.selected_range;
        let mut added_len = 0;
        let is_selected = !self.core.selected_range.is_empty();

        if is_selected || block {
            let start_offset = self.start_of_line_of_selection(window, cx);
            let mut offset = start_offset;

            let selected_text = self
                .text_for_range(
                    self.range_to_utf16(&(offset..selected_range.end)),
                    &mut None,
                    window,
                    cx,
                )
                .unwrap_or("".into());

            for line in selected_text.split('\n') {
                self.replace_text_in_range_silent(
                    Some(self.range_to_utf16(&(offset..offset))),
                    &tab_indent,
                    window,
                    cx,
                );
                added_len += tab_indent.len();
                // +1 为 "\n"，`\r` 已包含在 `line` 中。
                offset += line.len() + tab_indent.len() + 1;
            }

            if is_selected {
                self.core.selected_range = (start_offset..selected_range.end + added_len).into();
            } else {
                self.core.selected_range =
                    (selected_range.start + added_len..selected_range.end + added_len).into();
            }
        } else {
            // 无选区
            let offset = self.core.selected_range.start;
            self.replace_text_in_range_silent(
                Some(self.range_to_utf16(&(offset..offset))),
                &tab_indent,
                window,
                cx,
            );
            added_len = tab_indent.len();

            self.core.selected_range =
                (selected_range.start + added_len..selected_range.end + added_len).into();
        }
    }

    /// 对选区执行减少缩进。`block` 为 true 时即使无选区也减少整行缩进。
    pub(super) fn outdent(&mut self, block: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            cx.propagate();
            return;
        }
        if !self.mode.is_indentable() {
            cx.propagate();
            return;
        };

        let tab_indent = self.mode.tab_size().to_string();
        let selected_range = self.core.selected_range;
        let mut removed_len = 0;
        let is_selected = !self.core.selected_range.is_empty();

        if is_selected || block {
            let start_offset = self.start_of_line_of_selection(window, cx);
            let mut offset = start_offset;

            let selected_text = self
                .text_for_range(
                    self.range_to_utf16(&(offset..selected_range.end)),
                    &mut None,
                    window,
                    cx,
                )
                .unwrap_or("".into());

            for line in selected_text.split('\n') {
                if line.starts_with(tab_indent.as_ref()) {
                    self.replace_text_in_range_silent(
                        Some(self.range_to_utf16(&(offset..offset + tab_indent.len()))),
                        "",
                        window,
                        cx,
                    );
                    removed_len += tab_indent.len();

                    // +1 为 "\n"
                    offset += line.len().saturating_sub(tab_indent.len()) + 1;
                } else {
                    offset += line.len() + 1;
                }
            }

            if is_selected {
                self.core.selected_range =
                    (start_offset..selected_range.end.saturating_sub(removed_len)).into();
            } else {
                self.core.selected_range = (selected_range.start.saturating_sub(removed_len)
                    ..selected_range.end.saturating_sub(removed_len))
                    .into();
            }
        } else {
            // 无选区
            let start_offset = self.core.selected_range.start;
            let offset = self.start_of_line_of_selection(window, cx);
            let offset = self.offset_from_utf16(self.offset_to_utf16(offset));
            // FIXME: 提升性能
            if self
                .core
                .text
                .slice(offset..self.core.text.len())
                .to_string()
                .starts_with(tab_indent.as_ref())
            {
                self.replace_text_in_range_silent(
                    Some(self.range_to_utf16(&(offset..offset + tab_indent.len()))),
                    "",
                    window,
                    cx,
                );
                removed_len = tab_indent.len();
                let new_offset = start_offset.saturating_sub(removed_len);
                self.core.selected_range = (new_offset..new_offset).into();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ropey::RopeSlice;

    use super::{
        IndentGuideLine, IndentGuideParams, IndentGuideSegment, TabSize, collect_indent_guides,
        resolve_indent_guide_step,
    };
    use crate::px;

    /// 构造一份测试用的引导线参数（tab 4、行高 10、无偏移）。
    fn params(step_width: crate::Pixels, base_x: crate::Pixels) -> IndentGuideParams {
        IndentGuideParams {
            tab_size: 4,
            line_height: px(10.),
            top: px(0.),
            step_width,
            base_x,
            cursor_line: 0,
            cursor_indent: 0,
        }
    }

    /// 构造一条测试用的可见行输入。
    fn line(
        buffer_line: usize,
        indent_count: usize,
        blank: bool,
        wrapped_rows: usize,
    ) -> IndentGuideLine {
        IndentGuideLine {
            buffer_line,
            indent_count,
            blank,
            wrapped_rows,
        }
    }

    #[test]
    fn indent_guide_step_falls_back_to_tab_width() {
        // 未配置时回退到 tab 宽度；显式配置优先。
        assert_eq!(resolve_indent_guide_step(None, px(30.)), px(30.));
        assert_eq!(resolve_indent_guide_step(Some(px(48.)), px(30.)), px(48.));
    }

    #[test]
    fn indent_guides_fall_back_to_tab_width_and_continue_on_blank_lines() {
        let segments = collect_indent_guides(
            &[line(0, 8, false, 1), line(1, 0, true, 2)],
            &params(px(30.), px(12.)),
        );
        assert_eq!(
            segments,
            vec![
                IndentGuideSegment {
                    x: px(12.),
                    top: px(0.),
                    bottom: px(10.),
                    active: false,
                },
                IndentGuideSegment {
                    x: px(42.),
                    top: px(0.),
                    bottom: px(10.),
                    active: false,
                },
                // 空白行沿用上一行的缩进列，高度按折行数拉伸。
                IndentGuideSegment {
                    x: px(12.),
                    top: px(10.),
                    bottom: px(30.),
                    active: false,
                },
                IndentGuideSegment {
                    x: px(42.),
                    top: px(10.),
                    bottom: px(30.),
                    active: false,
                },
            ]
        );
    }

    #[test]
    fn indent_guides_apply_configured_step_width_and_offset() {
        // 列宽 50px、基准 x 含 20px 偏移：两级缩进落在 20 与 70。
        let segments = collect_indent_guides(&[line(0, 8, false, 1)], &params(px(50.), px(20.)));
        let xs: Vec<_> = segments.iter().map(|segment| segment.x).collect();
        assert_eq!(xs, vec![px(20.), px(70.)]);
    }

    #[test]
    fn indent_guides_mark_active_cursor_block() {
        // 光标行缩进 8（2 级），加强第 2 级（offset=4）；缩进 12 的行同样命中第 2 级。
        let mut guide_params = params(px(30.), px(0.));
        guide_params.cursor_line = 0;
        guide_params.cursor_indent = 8;
        let segments = collect_indent_guides(
            &[
                line(0, 8, false, 1),
                line(1, 12, false, 1),
                line(2, 4, false, 1),
            ],
            &guide_params,
        );
        let active: Vec<_> = segments
            .iter()
            .filter(|segment| segment.active)
            .map(|segment| segment.x)
            .collect();
        assert_eq!(active, vec![px(30.), px(30.)]);
        // 第 3 行只有第 1 级（offset=0），不命中 active_level=4。
        assert!(!segments.iter().skip(4).any(|segment| segment.active));
    }

    #[test]
    fn indent_guides_continue_on_unindented_lines() {
        // 非空白但无缩进的行沿用上一行引导线，且不参与当前块加强。
        let mut guide_params = params(px(30.), px(0.));
        guide_params.cursor_line = 0;
        guide_params.cursor_indent = 4;
        let segments =
            collect_indent_guides(&[line(0, 4, false, 1), line(1, 0, false, 1)], &guide_params);
        assert_eq!(segments.len(), 2);
        assert!(segments[0].active);
        assert_eq!(segments[1].x, segments[0].x);
        assert!(!segments[1].active);
        assert_eq!(segments[1].top, px(10.));
    }

    #[test]
    fn test_tab_size() {
        let tab = TabSize {
            tab_size: 2,
            hard_tabs: false,
        };
        assert_eq!(tab.to_string(), "  ");
        let tab = TabSize {
            tab_size: 4,
            hard_tabs: false,
        };
        assert_eq!(tab.to_string(), "    ");

        let tab = TabSize {
            tab_size: 2,
            hard_tabs: true,
        };
        assert_eq!(tab.to_string(), "\t");
        let tab = TabSize {
            tab_size: 4,
            hard_tabs: true,
        };
        assert_eq!(tab.to_string(), "\t");
    }

    #[test]
    fn test_tab_size_indent_count() {
        let tab = TabSize {
            tab_size: 4,
            hard_tabs: false,
        };
        assert_eq!(tab.indent_count(&RopeSlice::from("abc")), 0);
        assert_eq!(tab.indent_count(&RopeSlice::from("  abc")), 2);
        assert_eq!(tab.indent_count(&RopeSlice::from("    abc")), 4);
        assert_eq!(tab.indent_count(&RopeSlice::from("\tabc")), 4);
        assert_eq!(tab.indent_count(&RopeSlice::from("  \tabc")), 6);
        assert_eq!(tab.indent_count(&RopeSlice::from(" \t abc  ")), 6);
        assert_eq!(tab.indent_count(&RopeSlice::from("abc")), 0);
    }
}
