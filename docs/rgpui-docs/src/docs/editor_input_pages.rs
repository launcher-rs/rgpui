//! 编辑器内联输入页：`EditorInput` / `EditorMetrics` 的交互演示与 `Input` 对比。
//!
//! 静态段落与编辑态共用同一份度量，点击进入编辑时文字位置不变；普通 `Input`
//! 使用默认度量，点击后会缩回字号并因内边距下沉。

use rgpui::input_ui::{EditorInput, EditorMetrics, Input, InputEvent, InputState};
use rgpui::prelude::*;
use rgpui::{
    ActiveTheme, Button, Context, Entity, IntoElement, ParentElement, Render, Window, div, h_flex,
    px, v_flex,
};

use super::pages::{VariantState, variant_doc_page, variant_selector};

/// 对齐演示的静态段落文本。
const SAMPLE_ALIGNED: &str = "点击这段文字进入编辑态。\n字号 20px、行高 32px，位置保持不变。";
/// 普通 Input 对比演示的静态段落文本。
const SAMPLE_PLAIN: &str = "点击这段文字进入编辑态。\n普通 Input 使用默认度量，文字会跳动。";

/// 对齐演示使用的度量：与静态段落共用。
fn demo_metrics() -> EditorMetrics {
    EditorMetrics {
        font_size: px(20.0),
        line_height: Some(px(32.0)),
        wrap_inset: px(0.0),
        padding_x: px(0.0),
        padding_y: px(0.0),
        ..Default::default()
    }
}

/// 度量字段说明表。
const METRIC_FIELDS: &[(&str, &str, &str)] = &[
    ("font_size", "Pixels", "编辑态字号，须与静态段落一致"),
    (
        "line_height",
        "Option",
        "Some 用固定像素行高；None 按字号推导",
    ),
    ("cursor_width", "Option", "光标宽度；None 用平台默认"),
    ("wrap_width", "Option", "预置折行宽度，避免切换段落首帧跳行"),
    (
        "wrap_inset",
        "Pixels",
        "折行宽度右侧预留；外部排版器已折行时设为 0",
    ),
    ("padding_x", "Pixels", "水平内边距"),
    ("padding_y", "Pixels", "垂直内边距；内联编辑通常为 0"),
    (
        "row_count",
        "Option",
        "外部排版器算好的行数，绕过 auto-grow 帧延迟",
    ),
];

/// 编辑器内联输入文档页。
pub(super) struct EditorInputPage {
    variant: usize,
    aligned: Entity<InputState>,
    plain: Entity<InputState>,
    editing_aligned: bool,
    editing_plain: bool,
}

impl VariantState for EditorInputPage {
    fn set_variant(&mut self, variant: usize) {
        self.variant = variant;
    }
}

impl EditorInputPage {
    /// 创建演示状态；失焦时自动退出编辑态。
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let aligned = cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line(true)
                .rows(2)
                .default_value(SAMPLE_ALIGNED)
        });
        let plain = cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line(true)
                .rows(2)
                .default_value(SAMPLE_PLAIN)
        });
        cx.subscribe(&aligned, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Blur) && this.editing_aligned {
                this.editing_aligned = false;
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(&plain, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Blur) && this.editing_plain {
                this.editing_plain = false;
                cx.notify();
            }
        })
        .detach();
        Self {
            variant: 0,
            aligned,
            plain,
            editing_aligned: false,
            editing_plain: false,
        }
    }

    /// 渲染对齐演示：静态段落点击后切换为 EditorInput。
    fn aligned_demo(&self, theme: &rgpui::Theme, cx: &mut Context<Self>) -> rgpui::AnyElement {
        let editing = self.editing_aligned;
        let text = self.aligned.read(cx).value().to_string();
        let paragraph = div()
            .id("docs-editor-input-aligned")
            .w_full()
            .min_h(px(88.0))
            .p(px(12.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(if editing { theme.primary } else { theme.border })
            .bg(theme.background)
            .when(!editing, |el| {
                el.cursor_text()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.editing_aligned = true;
                        this.aligned.update(cx, |state, cx| state.focus(window, cx));
                        cx.notify();
                    }))
            })
            .child(if editing {
                EditorInput::new(&self.aligned, demo_metrics())
                    .show_context_menu(false)
                    .w_full()
                    .text_color(theme.foreground)
                    .into_any_element()
            } else {
                div()
                    .text_size(px(20.0))
                    .line_height(px(32.0))
                    .text_color(theme.foreground)
                    .child(text)
                    .into_any_element()
            });

        v_flex()
            .w_full()
            .max_w(px(520.0))
            .gap(px(10.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(theme.muted_foreground)
                    .child("点击段落进入编辑态；失焦或点「完成编辑」退出。编辑态与静态态共用同一份 EditorMetrics。"),
            )
            .child(paragraph)
            .when(editing, |el| {
                el.child(h_flex().justify_end().child(
                    Button::new("docs-editor-input-done")
                        .label("完成编辑")
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.editing_aligned = false;
                            cx.notify();
                        })),
                ))
            })
            .into_any_element()
    }

    /// 渲染普通 Input 与 EditorInput 的并排对比。
    fn compare_demo(&self, theme: &rgpui::Theme, cx: &mut Context<Self>) -> rgpui::AnyElement {
        let plain_editing = self.editing_plain;
        let plain_text = self.plain.read(cx).value().to_string();
        let plain_box = div()
            .id("docs-editor-input-plain-box")
            .w_full()
            .min_h(px(88.0))
            .p(px(12.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(if plain_editing {
                theme.primary
            } else {
                theme.border
            })
            .when(!plain_editing, |el| {
                el.cursor_text()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.editing_plain = true;
                        this.plain.update(cx, |state, cx| state.focus(window, cx));
                        cx.notify();
                    }))
            })
            .child(if plain_editing {
                Input::new(&self.plain).w_full().into_any_element()
            } else {
                div()
                    .text_size(px(20.0))
                    .line_height(px(32.0))
                    .text_color(theme.foreground)
                    .child(plain_text)
                    .into_any_element()
            });
        let plain_col = v_flex()
            .flex_1()
            .min_w(px(220.0))
            .gap(px(6.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(theme.muted_foreground)
                    .child("普通 Input（默认字号与内边距）"),
            )
            .child(plain_box);

        let aligned_editing = self.editing_aligned;
        let aligned_text = self.aligned.read(cx).value().to_string();
        let aligned_box = div()
            .id("docs-editor-input-compare-box")
            .w_full()
            .min_h(px(88.0))
            .p(px(12.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(if aligned_editing {
                theme.primary
            } else {
                theme.border
            })
            .when(!aligned_editing, |el| {
                el.cursor_text()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.editing_aligned = true;
                        this.aligned.update(cx, |state, cx| state.focus(window, cx));
                        cx.notify();
                    }))
            })
            .child(if aligned_editing {
                EditorInput::new(&self.aligned, demo_metrics())
                    .show_context_menu(false)
                    .w_full()
                    .text_color(theme.foreground)
                    .into_any_element()
            } else {
                div()
                    .text_size(px(20.0))
                    .line_height(px(32.0))
                    .text_color(theme.foreground)
                    .child(aligned_text)
                    .into_any_element()
            });
        let aligned_col = v_flex()
            .flex_1()
            .min_w(px(220.0))
            .gap(px(6.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(theme.muted_foreground)
                    .child("EditorInput（共享 EditorMetrics）"),
            )
            .child(aligned_box);

        v_flex()
            .w_full()
            .gap(px(10.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(theme.muted_foreground)
                    .child(
                        "分别点击左右两段文字进入编辑态：左侧会缩回默认字号并下沉，右侧位置不变。",
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap(px(12.0))
                    .flex_wrap()
                    .child(plain_col)
                    .child(aligned_col),
            )
            .into_any_element()
    }

    /// 渲染度量字段说明表。
    fn metrics_demo(&self, theme: &rgpui::Theme) -> rgpui::AnyElement {
        let mut table = v_flex().w_full().gap(px(0.0));
        for (name, ty, desc) in METRIC_FIELDS {
            table = table.child(
                h_flex()
                    .w_full()
                    .gap(px(12.0))
                    .py(px(8.0))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .w(px(130.0))
                            .flex_shrink_0()
                            .font_family(theme.mono_font_family.clone())
                            .text_size(px(12.5))
                            .text_color(theme.primary)
                            .child(*name),
                    )
                    .child(
                        div()
                            .w(px(72.0))
                            .flex_shrink_0()
                            .text_size(px(12.0))
                            .text_color(theme.muted_foreground)
                            .child(*ty),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(13.0))
                            .text_color(theme.foreground)
                            .child(*desc),
                    ),
            );
        }
        v_flex()
            .w_full()
            .gap(px(10.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(theme.muted_foreground)
                    .child("EditorMetrics 是 Copy 结构体；apply_to 一次性写入 InputState 并去重，可在 render 中安全调用。"),
            )
            .child(table)
            .into_any_element()
    }
}

impl Render for EditorInputPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let selector = variant_selector::<Self>(
            cx,
            "docs-editor-input-variants",
            &["EditorInput 对齐", "普通 Input 对比", "度量字段"],
            self.variant,
        );
        let demo = match self.variant {
            0 => self.aligned_demo(&theme, cx),
            1 => self.compare_demo(&theme, cx),
            _ => self.metrics_demo(&theme),
        };

        variant_doc_page(
            &theme,
            "编辑器输入 EditorInput",
            "文档内联编辑专用：EditorMetrics 把字号、行高、折行与内边距收成一份，静态态与编辑态共用。普通表单与搜索框仍用 Input。",
            selector,
            EDITOR_INPUT_CODES[self.variant],
            demo,
        )
    }
}

const EDITOR_INPUT_CODES: &[&str] = &[
    r#"use rgpui::input_ui::{EditorInput, EditorMetrics};

let state = cx.new(|cx| {
    InputState::new(window, cx)
        .multi_line(true)
        .rows(2)
        .default_value("点击这段文字进入编辑态。")
});

let metrics = EditorMetrics {
    font_size: px(20.0),
    line_height: Some(px(32.0)),
    wrap_inset: px(0.0),
    ..Default::default()
};

// 静态态与编辑态使用同一组字号 / 行高 / 内边距
EditorInput::new(&state, metrics)
    .show_context_menu(false)
    .w_full()"#,
    r#"// 普通 Input：默认 14px 字号、8px 纵向内边距、带边框
Input::new(&plain_state).w_full()

// EditorInput：用 EditorMetrics 对齐静态排版，点击不跳动
EditorInput::new(&aligned_state, metrics).w_full()"#,
    r#"EditorMetrics {
    font_size: px(20.0),          // 必须与静态段落一致
    line_height: Some(px(32.0)),  // None = 按字号推导
    cursor_width: None,           // None = 平台默认
    wrap_width: Some(px(480.0)),  // 预置折行宽度，首帧不跳行
    wrap_inset: px(0.0),          // 外部排版器已折行时设 0
    padding_x: px(0.0),
    padding_y: px(0.0),           // 内联编辑通常为 0
    row_count: Some(2),           // 外部排版器算好的行数
}"#,
];
