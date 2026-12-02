//! 高级组件页：差异对比、停靠布局、问卷向导、上传、图片查看器。
//!
//! 这些组件需要额外状态或 feature，单独成页便于查找和复制代码。

use rgpui::ButtonVariants as _;
use rgpui::components::{
    DiffState, DiffView, DockArea, DockAreaState, DockPanel, DockPosition, QuestionStep,
    Questionnaire, QuestionnaireState, UploadState,
};
use rgpui::prelude::*;
use rgpui::{
    Button, Context, Entity, IntoElement, ParentElement, Render, Window, div, h_flex, px, v_flex,
};

use super::pages::doc_page;
use crate::overlays;

// ---------------------------------------------------------------------------
// Diff
// ---------------------------------------------------------------------------

pub(super) struct DiffPage {
    state: Entity<DiffState>,
}

impl DiffPage {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            state: cx.new(|_| {
                DiffState::new(
                    "fn greet(name: &str) {\n    println!(\"Hello, {}\", name);\n}\n",
                    "fn greet(name: &str) {\n    println!(\"你好，{}！\", name);\n    println!(\"欢迎使用 rgpui\");\n}\n",
                )
                .show_line_numbers(true)
            }),
        }
    }
}

impl Render for DiffPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let demo = div()
            .h(px(300.0))
            .min_w_0()
            .child(DiffView::new(&self.state))
            .into_any_element();
        doc_page(
            &theme,
            "差异对比 Diff",
            "代码差异用 DiffView；需要在 Cargo.toml 开启 rgpui 的 `diff` feature。",
            "# Cargo.toml\nrgpui = { features = [\"diff\"] }\n\nuse rgpui::components::{DiffState, DiffView};\n\nlet state = cx.new(|_| DiffState::new(old, new)\n    .show_line_numbers(true));\ndiv().h(px(300.0)).child(DiffView::new(&state))",
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// Dock
// ---------------------------------------------------------------------------

pub(super) struct DockPage {
    state: Entity<DockAreaState>,
}

impl DockPage {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        let state = cx.new(|_| DockAreaState::new());
        state.update(cx, |dock, cx| {
            dock.add_panel(
                DockPanel::new("files", "文件树", DockPosition::Left, |_, _| {
                    v_flex()
                        .p(px(10.0))
                        .gap(px(6.0))
                        .child("src/")
                        .child("  main.rs")
                        .child("  lib.rs")
                        .child("docs/")
                        .into_any_element()
                }),
                cx,
            );
            dock.add_panel(
                DockPanel::new("outline", "大纲", DockPosition::Right, |_, _| {
                    v_flex()
                        .p(px(10.0))
                        .gap(px(6.0))
                        .child("组件库")
                        .child("快速开始")
                        .into_any_element()
                }),
                cx,
            );
            dock.add_panel(
                DockPanel::new("output", "输出", DockPosition::Bottom, |_, _| {
                    div()
                        .p(px(10.0))
                        .child("编译完成：0 错误")
                        .into_any_element()
                }),
                cx,
            );
        });
        Self { state }
    }
}

impl Render for DockPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let demo = div()
            .h(px(340.0))
            .min_w_0()
            .child(DockArea::new(self.state.clone()))
            .into_any_element();
        doc_page(
            &theme,
            "停靠布局 Dock",
            "DockArea 提供左右侧栏、底部面板和中央区；布局可用 layout_json()/restore_layout() 持久化。",
            "use rgpui::components::{DockArea, DockAreaState, DockPanel, DockPosition};\n\nlet dock = cx.new(|_| DockAreaState::new());\ndock.update(cx, |d, cx| {\n    d.add_panel(\n        DockPanel::new(\"files\", \"文件树\", DockPosition::Left, |_, _| {\n            div().child(\"树\").into_any_element()\n        }),\n        cx,\n    );\n});\ndiv().h(px(340.0)).child(DockArea::new(dock))",
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// Questionnaire
// ---------------------------------------------------------------------------

pub(super) struct QuestionnairePage {
    state: Entity<QuestionnaireState>,
}

impl QuestionnairePage {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            state: cx.new(|cx| {
                let mut state = QuestionnaireState::new().with_steps(vec![
                    QuestionStep::new("基本信息").description("这一步收集姓名"),
                    QuestionStep::new("使用偏好").description("选择你常用的组件"),
                    QuestionStep::new("确认提交"),
                ]);
                state.set_step_valid(0, true, cx);
                state.set_step_valid(1, true, cx);
                state
            }),
        }
    }
}

impl Render for QuestionnairePage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let demo = div()
            .min_w_0()
            .child(
                Questionnaire::new(&self.state).child(
                    v_flex()
                        .gap(px(10.0))
                        .child("姓名：张三")
                        .child("邮箱：zhangsan@example.com"),
                ),
            )
            .into_any_element();
        doc_page(
            &theme,
            "问卷向导 Questionnaire",
            "多步表单用 Questionnaire；每一步的内容 .child() 数量要和 steps 数量一致。",
            "use rgpui::components::{QuestionStep, Questionnaire, QuestionnaireState};\n\nlet state = cx.new(|cx| {\n    let mut s = QuestionnaireState::new().with_steps(vec![\n        QuestionStep::new(\"基本信息\").description(\"请填写姓名\"),\n        QuestionStep::new(\"确认提交\"),\n    ]);\n    s.set_step_valid(0, true, cx);\n    s\n});\ndiv().child(Questionnaire::new(&state)\n    .child(v_form() /* 第 1 步 */)\n    .child(v_form() /* 第 2 步 */))",
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// Upload
// ---------------------------------------------------------------------------

pub(super) struct UploadPage {
    state: Entity<UploadState>,
}

impl UploadPage {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            state: cx.new(|cx| UploadState::new(window, cx)),
        }
    }
}

impl Render for UploadPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let demo = v_flex()
            .gap(px(12.0))
            .child(self.state.clone())
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.muted_foreground)
                    .child("点击上传区选择文件；Web 端受浏览器限制，无法使用系统文件对话框。"),
            )
            .into_any_element();
        doc_page(
            &theme,
            "文件上传 Upload",
            "文件选择用 UploadState，它本身就是可渲染的 Entity；on_change 收到 Vec<PathBuf>。",
            "use rgpui::components::UploadState;\n\nlet upload = cx.new(|cx| UploadState::new(window, cx))\n    .on_change(|files, _window, cx| {\n        // files: Vec<PathBuf>\n    });\ndiv().child(upload)",
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// ImageViewer
// ---------------------------------------------------------------------------

pub(super) struct ImageViewerPage;

impl Render for ImageViewerPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let demo = v_flex()
            .gap(px(10.0))
            .child(
                h_flex()
                    .gap(px(10.0))
                    .items_center()
                    .child(
                        Button::new("docs-imageviewer-open")
                            .label("打开图片查看器")
                            .primary()
                            .on_click(|_, _, cx| {
                                overlays::set(cx, overlays::Which::ImageViewer, true);
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(theme.muted_foreground)
                            .child("打开后：← → 切图，+/- 缩放，Esc 关闭"),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.muted_foreground)
                    .child("内置 3 张演示图（横版 / 竖版 / 网格），无需联网；← → 切换，+/- 缩放，Esc 关闭。"),
            )
            .into_any_element();

        doc_page(
            &theme,
            "图片查看器 ImageViewer",
            "ImageViewer 是全屏浮层，支持多图切换、缩放和平移。它和 BottomSheet 一样要挂在窗口根层。",
            "use rgpui::components::{ImageItem, ImageViewer, ImageViewerState};\nuse rgpui::{deferred, div};\n\n// 图片可来自 URL 或内置资源（通过 with_assets 注册）。\nlet state = cx.new(|_| {\n    ImageViewerState::new(vec![\n        ImageItem::new(\"images/demo-1.svg\").alt(\"横版\").caption(\"第 1 张\"),\n        ImageItem::new(\"images/demo-2.svg\").alt(\"竖版\").caption(\"第 2 张\"),\n        ImageItem::new(\"images/demo-3.svg\").alt(\"网格\").caption(\"第 3 张\"),\n    ])\n});\nlet viewer = cx.new(|cx| ImageViewer::new(state, cx));\n\n// 关键：浮层挂在窗口根层（size_full 且无滚动），\n// 而不是嵌在内容区的 overflow_y_scroll 里。\ndeferred(\n    div().absolute().inset_0().child(viewer),\n)\n.with_priority(2)",
            demo,
        )
    }
}
