//! 补充组件文档页：表格、输入增强、日期颜色、内容展示、布局、通知、图表等。
//!
//! 这里复用 `pages.rs` 的通用页面骨架，保证所有页面都有一致的
//! 「样式页签 → 实时预览 → 可复制代码」结构。

use rgpui::components::charts::{
    BarChart, BarChartData, LineChart, LineChartPoint, LineChartSeries, PieChart, PieChartSegment,
};
use rgpui::components::{
    ColorPickerState, DatePickerState, DescriptionList, EmptyState, HotkeyInput, HotkeyInputState,
    MermaidDiagram, OTPInput, OTPInputSize, OTPState, QRCodeComponent, SearchPanelState, SplitPane,
    SplitPaneState, TagInput, TagInputState, Timeline, TimelineItem,
};
use rgpui::menu::{Notification, NotificationList};
use rgpui::prelude::*;
use rgpui::table::{Table, TableBody, TableCell, TableHead, TableHeader, TableRow};
use rgpui::{
    Button, ButtonVariants, Context, Entity, IconName, IntoElement, ParentElement, Render, Toast,
    ToastStack, Window, div, hsla, px, v_flex,
};

use super::pages::{VariantState, doc_page, variant_doc_page, variant_selector};

// ---------------------------------------------------------------------------
// 表格
// ---------------------------------------------------------------------------

pub(super) struct TablePage;

impl Render for TablePage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let demo = Table::new()
            .child(
                TableHeader::new().child(
                    TableRow::new()
                        .child(TableHead::new().child("姓名"))
                        .child(TableHead::new().child("年龄"))
                        .child(TableHead::new().child("城市")),
                ),
            )
            .child(
                TableBody::new()
                    .child(
                        TableRow::new()
                            .child(TableCell::new().child("张三"))
                            .child(TableCell::new().child("28"))
                            .child(TableCell::new().child("北京")),
                    )
                    .child(
                        TableRow::new()
                            .child(TableCell::new().child("李四"))
                            .child(TableCell::new().child("34"))
                            .child(TableCell::new().child("上海")),
                    )
                    .child(
                        TableRow::new()
                            .child(TableCell::new().child("王五"))
                            .child(TableCell::new().child("45"))
                            .child(TableCell::new().child("深圳")),
                    ),
            )
            .into_any_element();

        doc_page(
            &theme,
            "表格 Table",
            "静态表格用 Table / TableHeader / TableBody 组合；排序、列宽、虚拟滚动的 DataTable 需要 TableDelegate。",
            TABLE_CODE,
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// 输入增强
// ---------------------------------------------------------------------------

pub(super) struct EnhancedInputPage {
    variant: usize,
    otp: Entity<OTPState>,
    tags: Entity<TagInputState>,
    hotkey: Entity<HotkeyInputState>,
}

impl VariantState for EnhancedInputPage {
    fn set_variant(&mut self, variant: usize) {
        self.variant = variant;
    }
}

impl EnhancedInputPage {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            variant: 0,
            otp: cx.new(|cx| OTPState::new(cx, 6)),
            tags: cx.new(|cx| TagInputState::with_tags(window, cx, vec!["rgpui", "组件", "示例"])),
            hotkey: cx.new(HotkeyInputState::new),
        }
    }
}

impl Render for EnhancedInputPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selector = variant_selector::<Self>(
            cx,
            "docs-enhanced-input-variants",
            &["OTP", "TagInput", "HotkeyInput"],
            self.variant,
        );
        let theme = cx.theme().clone();

        let demo = match self.variant {
            0 => v_flex()
                .w_full()
                .max_w(px(360.0))
                .child(OTPInput::new(&self.otp).size(OTPInputSize::Md))
                .into_any_element(),
            1 => v_flex()
                .w_full()
                .max_w(px(420.0))
                .child(
                    TagInput::new(self.tags.clone())
                        .suggestions(vec!["动画", "图表", "手势", "特效"]),
                )
                .into_any_element(),
            _ => v_flex()
                .w_full()
                .max_w(px(280.0))
                .child(HotkeyInput::new(self.hotkey.clone()))
                .into_any_element(),
        };

        variant_doc_page(
            &theme,
            "输入增强",
            "验证码、输入标签、热键录制都有专用组件，不要用普通 Input 拼装。",
            selector,
            ENHANCED_INPUT_CODES[self.variant],
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// 日期与颜色
// ---------------------------------------------------------------------------

pub(super) struct DateColorPage {
    variant: usize,
    date: Entity<DatePickerState>,
    color: Entity<ColorPickerState>,
}

impl VariantState for DateColorPage {
    fn set_variant(&mut self, variant: usize) {
        self.variant = variant;
    }
}

impl DateColorPage {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            variant: 0,
            date: cx.new(DatePickerState::new),
            color: cx.new(|cx| {
                ColorPickerState::new(window, cx).color(hsla(210.0 / 360.0, 0.6, 0.5, 1.0))
            }),
        }
    }
}

impl Render for DateColorPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selector = variant_selector::<Self>(
            cx,
            "docs-date-color-variants",
            &["DatePicker", "ColorPicker"],
            self.variant,
        );
        let theme = cx.theme().clone();
        let selected = self.date.read_with(cx, |state, _| {
            state
                .selected()
                .map(|date| date.to_string())
                .unwrap_or_else(|| "未选择".to_string())
        });

        let demo = if self.variant == 0 {
            v_flex()
                .gap(px(8.0))
                .child(self.date.clone())
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(theme.muted_foreground)
                        .child(format!("当前选择：{selected}")),
                )
                .into_any_element()
        } else {
            v_flex()
                .w_full()
                .max_w(px(300.0))
                .child(self.color.clone())
                .into_any_element()
        };

        variant_doc_page(
            &theme,
            "日期与颜色",
            "日期选择用 DatePickerState，颜色选择用 ColorPickerState；两者都是可嵌入视图。",
            selector,
            DATE_COLOR_CODES[self.variant],
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// 搜索面板
// ---------------------------------------------------------------------------

pub(super) struct SearchPage {
    search: Entity<SearchPanelState>,
}

impl SearchPage {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| SearchPanelState::search_only(window, cx));
        search.update(cx, |panel, cx| {
            panel.set_source(
                "rgpui 是一个 GPU 加速的跨平台 UI 框架。\n组件库包含按钮、输入、表格和图表。\n文档站支持 mdBook 与 WASM 交互画廊共存。"
                    .into(),
                cx,
            );
        });
        Self { search }
    }
}

impl Render for SearchPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let demo = v_flex()
            .w_full()
            .max_w(px(520.0))
            .gap(px(8.0))
            .child(self.search.clone())
            .into_any_element();

        doc_page(
            &theme,
            "搜索面板 SearchPanel",
            "SearchPanelState::search_only() 可以在不接编辑器的情况下做文本搜索；attach_editor() 可进一步接编辑器并高亮匹配。",
            SEARCH_CODE,
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// 内容展示
// ---------------------------------------------------------------------------

pub(super) struct ContentPage {
    variant: usize,
}

impl VariantState for ContentPage {
    fn set_variant(&mut self, variant: usize) {
        self.variant = variant;
    }
}

impl ContentPage {
    pub(super) fn new() -> Self {
        Self { variant: 0 }
    }
}

impl Render for ContentPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selector = variant_selector::<Self>(
            cx,
            "docs-content-variants",
            &["Timeline", "DescriptionList", "EmptyState", "Mermaid"],
            self.variant,
        );
        let theme = cx.theme().clone();

        let demo = match self.variant {
            0 => Timeline::new(vec![
                TimelineItem::new("10:24", "需求评审").content("范围已确认"),
                TimelineItem::new("11:02", "方案确定").content("采用共存方案"),
                TimelineItem::new("14:40", "开始实现").content("补充交互文档"),
            ])
            .into_any_element(),
            1 => DescriptionList::new()
                .columns(2)
                .item("框架", "rgpui", 1)
                .item("版本", "1.8.5", 1)
                .item("渲染", "wgpu / WebGPU", 1)
                .item("文档", "mdBook + WASM", 1)
                .into_any_element(),
            2 => EmptyState::new("docs-empty", "暂无数据")
                .icon(IconName::Search)
                .description("换个关键词，或者创建一条新记录")
                .action("新建", |_, _| {})
                .into_any_element(),
            _ => MermaidDiagram::new(
                "flowchart LR\nA[需求] --> B{方案}\nB --> C[实现]\nC --> D[文档]",
            )
            .into_any_element(),
        };

        variant_doc_page(
            &theme,
            "内容展示",
            "时间线、描述列表、空状态、Mermaid 图都有现成组件，不需要自己拼绝对定位元素。",
            selector,
            CONTENT_CODES[self.variant],
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// 布局分栏
// ---------------------------------------------------------------------------

pub(super) struct LayoutPage {
    state: Entity<SplitPaneState>,
}

impl LayoutPage {
    pub(super) fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            state: cx.new(SplitPaneState::new),
        }
    }
}

impl Render for LayoutPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let demo = SplitPane::horizontal(self.state.clone())
            .show_collapse_buttons(true)
            .first(
                div()
                    .p(px(16.0))
                    .bg(theme.muted)
                    .child("左侧面板")
                    .child(div().text_size(px(12.0)).child("可拖拽中间分隔条")),
            )
            .second(
                div()
                    .p(px(16.0))
                    .bg(theme.muted)
                    .child("右侧面板")
                    .child(div().text_size(px(12.0)).child("支持折叠按钮")),
            )
            .h(px(220.0))
            .into_any_element();

        doc_page(
            &theme,
            "布局分栏 SplitPane",
            "SplitPane 提供可拖拽分隔与折叠按钮；DockArea 适合完整 IDE 式停靠布局，见 examples/showcase。",
            LAYOUT_CODE,
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// 通知与吐司
// ---------------------------------------------------------------------------

pub(super) struct FeedbackPage {
    variant: usize,
    toasts: Entity<ToastStack>,
    notifications: Entity<NotificationList>,
}

impl VariantState for FeedbackPage {
    fn set_variant(&mut self, variant: usize) {
        self.variant = variant;
    }
}

impl FeedbackPage {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            variant: 0,
            toasts: cx.new(|_| ToastStack::new()),
            notifications: cx.new(|cx| NotificationList::new(window, cx)),
        }
    }
}

impl Render for FeedbackPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selector = variant_selector::<Self>(
            cx,
            "docs-feedback-variants",
            &["Toast", "Notification"],
            self.variant,
        );
        let theme = cx.theme().clone();
        let toasts = self.toasts.clone();
        let notifications = self.notifications.clone();

        let demo = if self.variant == 0 {
            v_flex()
                .gap(px(10.0))
                .child(
                    Button::new("docs-toast-push")
                        .label("弹出 Toast")
                        .primary()
                        .on_click(move |_, window, cx| {
                            toasts.update(cx, |stack, cx| {
                                stack.push(
                                    Toast::new("保存成功").body("3 个文件已写入"),
                                    window,
                                    cx,
                                );
                            });
                        }),
                )
                .child(div().relative().h(px(160.0)).child(self.toasts.clone()))
                .into_any_element()
        } else {
            v_flex()
                .relative()
                .gap(px(10.0))
                .child(
                    Button::new("docs-notification-push")
                        .label("弹出通知")
                        .primary()
                        .on_click(move |_, window, cx| {
                            notifications.update(cx, |list, cx| {
                                list.push(Notification::new().message("文档已更新"), window, cx);
                            });
                        }),
                )
                .child(div().h(px(160.0)).child(self.notifications.clone()))
                .into_any_element()
        };

        variant_doc_page(
            &theme,
            "通知与吐司",
            "轻量即时反馈用 Toast，可堆叠、可持续查看的消息用 NotificationList。",
            selector,
            FEEDBACK_CODES[self.variant],
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// 图表与二维码
// ---------------------------------------------------------------------------

pub(super) struct DataVizPage {
    variant: usize,
}

impl VariantState for DataVizPage {
    fn set_variant(&mut self, variant: usize) {
        self.variant = variant;
    }
}

impl DataVizPage {
    pub(super) fn new() -> Self {
        Self { variant: 0 }
    }
}

impl Render for DataVizPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selector = variant_selector::<Self>(
            cx,
            "docs-dataviz-variants",
            &["BarChart", "LineChart", "PieChart", "QRCode"],
            self.variant,
        );
        let theme = cx.theme().clone();

        let demo = match self.variant {
            0 => BarChart::new(vec![
                BarChartData::new("一月", 30.0),
                BarChartData::new("二月", 55.0),
                BarChartData::new("三月", 42.0),
                BarChartData::new("四月", 78.0),
            ])
            .chart_height(px(200.0))
            .show_values(true)
            .into_any_element(),
            1 => LineChart::new(vec![
                LineChartSeries::new(
                    "访问量",
                    vec![
                        LineChartPoint::new(0.0, 10.0),
                        LineChartPoint::new(1.0, 18.0),
                        LineChartPoint::new(2.0, 12.0),
                        LineChartPoint::new(3.0, 30.0),
                    ],
                )
                .show_points(true),
            ])
            .show_grid(true)
            .into_any_element(),
            2 => PieChart::pie(vec![
                PieChartSegment::new("Chrome", 45.0),
                PieChartSegment::new("Safari", 25.0),
                PieChartSegment::new("其他", 30.0),
            ])
            .size_px(200)
            .show_percentages(true)
            .into_any_element(),
            _ => QRCodeComponent::new("https://github.com/launcher-rs/rgpui")
                .size(px(150.0))
                .into_any_element(),
        };

        variant_doc_page(
            &theme,
            "图表与二维码",
            "charts 与 qr-code 是可选 feature；开启后 Chart / QRCode 可像普通元素一样嵌入布局。",
            selector,
            DATAVIZ_CODES[self.variant],
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// 代码片段
// ---------------------------------------------------------------------------

const TABLE_CODE: &str = r#"Table::new()
    .child(TableHeader::new().child(
        TableRow::new()
            .child(TableHead::new().child("姓名"))
            .child(TableHead::new().child("城市")),
    ))
    .child(TableBody::new().child(
        TableRow::new()
            .child(TableCell::new().child("张三"))
            .child(TableCell::new().child("北京")),
    ));"#;

const ENHANCED_INPUT_CODES: &[&str] = &[
    r#"let state = cx.new(|cx| OTPState::new(cx, 6));
OTPInput::new(&state).size(OTPInputSize::Md);"#,
    r#"let state = cx.new(|cx| {
    TagInputState::with_tags(window, cx, vec!["rgpui", "组件"])
});
TagInput::new(state).suggestions(vec!["动画", "图表"]);"#,
    r#"let state = cx.new(|cx| HotkeyInputState::new(cx));
HotkeyInput::new(state);"#,
];

const DATE_COLOR_CODES: &[&str] = &[
    r#"let date = cx.new(DatePickerState::new);
// render: v_flex().child(date.clone())"#,
    r#"let color = cx.new(|cx| {
    ColorPickerState::new(window, cx).color(hsla(210.0/360.0, 0.6, 0.5, 1.0))
});
// render: v_flex().w(px(300.0)).child(color.clone())"#,
];

const SEARCH_CODE: &str = r#"let search = cx.new(|cx| SearchPanelState::search_only(window, cx));
search.update(cx, |panel, cx| {
    panel.set_source("要搜索的文本".into(), cx);
});
// render: div().child(search.clone())"#;

const CONTENT_CODES: &[&str] = &[
    r#"Timeline::new(vec![
    TimelineItem::new("10:24", "需求评审").content("范围已确认"),
    TimelineItem::new("14:40", "开始实现"),
]);"#,
    r#"DescriptionList::new()
    .columns(2)
    .item("框架", "rgpui", 1)
    .item("版本", "1.8.5", 1);"#,
    r#"EmptyState::new("empty", "暂无数据")
    .icon(IconName::Search)
    .description("换个关键词")
    .action("新建", |_, _| {});"#,
    r#"MermaidDiagram::new(
    "flowchart LR\nA[需求] --> B{方案}\nB --> C[实现]"
);"#,
];

const LAYOUT_CODE: &str = r#"let state = cx.new(|cx| SplitPaneState::new(cx));
SplitPane::horizontal(state)
    .show_collapse_buttons(true)
    .first(div().child("左侧面板"))
    .second(div().child("右侧面板"))
    .h(px(220.0));"#;

const FEEDBACK_CODES: &[&str] = &[
    r#"let toasts = cx.new(|_| ToastStack::new());
toasts.update(cx, |stack, cx| {
    stack.push(Toast::new("保存成功").body("3 个文件"), window, cx);
});
// render: div().relative().child(toasts.clone())"#,
    r#"let list = cx.new(|cx| NotificationList::new(window, cx));
list.update(cx, |list, cx| {
    list.push(Notification::new().message("文档已更新"), window, cx);
});
// render: div().relative().child(list.clone())"#,
];

const DATAVIZ_CODES: &[&str] = &[
    r#"BarChart::new(vec![
    BarChartData::new("一月", 30.0),
    BarChartData::new("二月", 55.0),
])
.chart_height(px(200.0))
.show_values(true);"#,
    r#"LineChart::new(vec![
    LineChartSeries::new("访问量", vec![
        LineChartPoint::new(0.0, 10.0),
        LineChartPoint::new(1.0, 18.0),
    ]).show_points(true),
])
.show_grid(true);"#,
    r#"PieChart::pie(vec![
    PieChartSegment::new("Chrome", 45.0),
    PieChartSegment::new("Safari", 25.0),
])
.size_px(200)
.show_percentages(true);"#,
    r#"QRCodeComponent::new("https://github.com/launcher-rs/rgpui")
    .size(px(150.0));"#,
];
