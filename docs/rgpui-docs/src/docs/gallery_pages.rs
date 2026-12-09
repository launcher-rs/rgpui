//! 第二批组件页：gpui-kit 对照里缺失的 Tree / Form / Resizable / Scrollable /
//! Grid / Chat，以及 rgpui 特色的排序列表、动效数字和聚光灯。
//!
//! 所有页面沿用 `pages.rs` 的「样式页签 → 实时预览 → 可复制代码」结构。

use std::time::Duration;

use rgpui::components::{
    AnimatedCounter, AnimatedCounterState, Countdown, CountdownState, ResizableState, SortableList,
    SortableListState, Spotlight, SpotlightState, TypeWriter, TypeWriterState, h_resizable,
    resizable_panel,
};
use rgpui::input_ui::{Input, InputState};
use rgpui::prelude::*;
use rgpui::tree::{TreeItem, TreeState, tree};
use rgpui::{
    Avatar, Button, Context, Entity, Field, Form, Icon, IconName, IntoElement, ParentElement,
    Render, ScrollHandle, SharedString, Window, div, h_flex, px, v_flex,
};

use super::pages::{VariantState, doc_page, variant_doc_page, variant_selector};

macro_rules! impl_variant {
    ($page:ty) => {
        impl VariantState for $page {
            fn set_variant(&mut self, variant: usize) {
                self.variant = variant;
            }
        }
    };
}

// ---------------------------------------------------------------------------
// Tree
// ---------------------------------------------------------------------------

pub(super) struct TreePage {
    state: Entity<TreeState>,
}

impl TreePage {
    pub(super) fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        rgpui::tree::init(cx);
        let state = cx.new(|cx| {
            TreeState::new(cx).items(vec![
                TreeItem::new("src", "src")
                    .expanded(true)
                    .child(
                        TreeItem::new("src/components", "components")
                            .expanded(true)
                            .child(TreeItem::new("src/components/button.rs", "button.rs"))
                            .child(TreeItem::new("src/components/switch.rs", "switch.rs")),
                    )
                    .child(TreeItem::new("src/main.rs", "main.rs")),
                TreeItem::new("docs", "docs").child(TreeItem::new("docs/book.toml", "book.toml")),
                TreeItem::new("Cargo.toml", "Cargo.toml"),
            ])
        });
        Self { state }
    }
}

impl Render for TreePage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let demo = v_flex()
            .gap(px(8.0))
            .w_full()
            .max_w(px(420.0))
            .child(
                div()
                    .h(px(220.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(theme.border)
                    .child(tree(&self.state, |ix, entry, selected, _, _| {
                        let indent = px(14.0 * entry.depth() as f32);
                        let icon = if entry.is_folder() {
                            if entry.is_expanded() {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            }
                        } else {
                            IconName::File
                        };
                        rgpui::list::ListItem::new(("docs-tree", ix))
                            .pl(indent)
                            .child(Icon::new(icon).small())
                            .child(entry.item().label.clone())
                            .selected(selected)
                    })),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.muted_foreground)
                    .child("点击文件夹展开/折叠，点击文件选中；方向键可导航，回车确认。"),
            )
            .into_any_element();

        doc_page(
            &theme,
            "树 Tree",
            "层级数据（文件树、目录树）用 Tree + TreeState + TreeItem，不要自己递归 div 维护展开态。",
            TREE_CODE,
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// Form
// ---------------------------------------------------------------------------

pub(super) struct FormPage {
    name: Entity<InputState>,
    email: Entity<InputState>,
    note: Entity<InputState>,
}

impl FormPage {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            name: cx.new(|cx| InputState::new(window, cx).placeholder("请输入姓名")),
            email: cx.new(|cx| InputState::new(window, cx).placeholder("name@example.com")),
            note: cx.new(|cx| InputState::new(window, cx).placeholder("选填")),
        }
    }
}

impl Render for FormPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let demo = Form::vertical()
            .label_width(px(96.0))
            .child(
                Field::new()
                    .label("姓名")
                    .required(true)
                    .description("用于显示称呼")
                    .child(Input::new(&self.name)),
            )
            .child(
                Field::new()
                    .label("邮箱")
                    .required(true)
                    .description("只用于演示，不会发送")
                    .child(Input::new(&self.email)),
            )
            .child(Field::new().label("备注").child(Input::new(&self.note)))
            .into_any_element();

        doc_page(
            &theme,
            "表单 Form",
            "Form 负责统一标签宽度、列数、尺寸；字段用 Field 包住 Input / Switch 等控件。",
            FORM_CODE,
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// Resizable
// ---------------------------------------------------------------------------

pub(super) struct ResizablePage {
    state: Entity<ResizableState>,
}

impl ResizablePage {
    pub(super) fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = ResizableState::new(cx);
        state.update(cx, |state, cx| {
            state.insert_panel(Some(px(180.0)), None, cx);
            state.insert_panel(Some(px(240.0)), None, cx);
        });
        Self { state }
    }
}

impl Render for ResizablePage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let panel = |label: &'static str, color| {
            resizable_panel().min_size(px(120.0)).child(
                div()
                    .h(px(160.0))
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(8.0))
                    .bg(color)
                    .child(label),
            )
        };
        let demo = v_flex()
            .gap(px(8.0))
            .child(
                h_resizable("docs-resizable", self.state.clone()).children(vec![
                    panel("左侧面板 · 拖动分隔条", theme.muted),
                    panel("右侧面板", theme.background),
                ]),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.muted_foreground)
                    .child("手柄在两列之间，拖动即可改变宽度；状态由 ResizableState 管理。"),
            )
            .into_any_element();

        doc_page(
            &theme,
            "可调整分栏 Resizable",
            "拖拽调整面板宽度用 h_resizable / v_resizable + ResizableState；静态分栏用 SplitPane。",
            RESIZABLE_CODE,
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// Scrollable
// ---------------------------------------------------------------------------

enum ScrollTarget {
    Top,
    Bottom,
}

pub(super) struct ScrollablePage {
    handle: ScrollHandle,
    scroll_to: Option<ScrollTarget>,
}

impl ScrollablePage {
    pub(super) fn new() -> Self {
        Self {
            handle: ScrollHandle::new(),
            scroll_to: None,
        }
    }
}

impl Render for ScrollablePage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        // ScrollHandle 内部用 Rc，不能捕获进 Send + Sync 回调；在 render 里消费一次性指令。
        match self.scroll_to.take() {
            Some(ScrollTarget::Top) => self.handle.scroll_to_item(0),
            Some(ScrollTarget::Bottom) => self.handle.scroll_to_bottom(),
            None => {}
        }
        let mut rows = div().flex().flex_col().gap(px(6.0));
        for ix in 0..24 {
            rows = rows.child(
                div()
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .bg(theme.muted)
                    .child(format!("第 {ix} 行")),
            );
        }
        let demo = v_flex()
            .gap(px(8.0))
            .child(
                h_flex()
                    .gap(px(8.0))
                    .child(
                        Button::new("docs-scroll-top")
                            .label("回到顶部")
                            .small()
                            .on_click(cx.listener(|this: &mut ScrollablePage, _, _, cx| {
                                this.scroll_to = Some(ScrollTarget::Top);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("docs-scroll-bottom")
                            .label("滚到底部")
                            .small()
                            .on_click(cx.listener(|this: &mut ScrollablePage, _, _, cx| {
                                this.scroll_to = Some(ScrollTarget::Bottom);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .id("docs-scroll-area")
                    .h(px(180.0))
                    .w_full()
                    .max_w(px(360.0))
                    .overflow_y_scroll()
                    .track_scroll(&self.handle)
                    .child(rows),
            )
            .into_any_element();

        doc_page(
            &theme,
            "滚动容器 Scrollable",
            "普通滚动用 overflow_y_scroll() + ScrollHandle；超长列表用 uniform_list / VirtualList 做虚拟化。",
            SCROLLABLE_CODE,
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// GridLayout
// ---------------------------------------------------------------------------

pub(super) struct GridPage;

impl Render for GridPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mut grid = div().grid().grid_cols(3).gap(px(8.0));
        for ix in 0..6 {
            grid = grid.child(
                div()
                    .h(px(56.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(8.0))
                    .bg(theme.muted)
                    .child(format!("卡片 {ix}")),
            );
        }
        let demo = v_flex()
            .w_full().max_w(px(480.0))
            .gap(px(8.0))
            .child(grid)
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.muted_foreground)
                    .child("用 .grid() / .grid_cols(n) 做静态网格；rgpui 暂无可拖拽网格组件，仪表盘布局用 DockArea / SplitPane。"),
            )
            .into_any_element();

        doc_page(
            &theme,
            "网格布局 Grid",
            "简单卡片墙直接用样式原语 grid() / grid_cols()；可停靠面板用 DockArea。",
            GRID_CODE,
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// Chat
// ---------------------------------------------------------------------------

pub(super) struct ChatPage {
    scroller: Entity<rgpui::chat::MessageScrollerState>,
    count: usize,
}

impl ChatPage {
    pub(super) fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            scroller: cx.new(|_| rgpui::chat::MessageScrollerState::new()),
            count: 2,
        }
    }
}

impl Render for ChatPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let count = self.count;
        let mut demo = v_flex()
            .gap(px(8.0))
            .child(
                Button::new("docs-chat-add")
                    .label("追加一条消息")
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.count += 1;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .h(px(240.0))
                    .w_full()
                    .max_w(px(520.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        rgpui::chat::MessageScroller::new(self.scroller.clone())
                            .p(px(10.0))
                            .child(
                                rgpui::chat::Bubble::new()
                                    .avatar(Avatar::new("A").size(px(28.0)))
                                    .child("你好，这是助手消息。"),
                            )
                            .child(
                                rgpui::chat::Bubble::new()
                                    .side(rgpui::chat::BubbleSide::Right)
                                    .child("这是用户消息，靠右显示。"),
                            )
                            .when(count > 2, |this| {
                                let mut this = this;
                                for ix in 3..=count {
                                    this = this.child(
                                        rgpui::chat::Bubble::new()
                                            .avatar(Avatar::new("A").size(px(28.0)))
                                            .child(format!("新消息 {ix}")),
                                    );
                                }
                                this
                            }),
                    ),
            );
        demo = demo.child(
            div()
                .text_size(px(12.0))
                .text_color(theme.muted_foreground)
                .child("向上滚动后追加消息，MessageScroller 会显示未读浮标；在底部则自动吸底。"),
        );

        doc_page(
            &theme,
            "聊天消息 Chat",
            "聊天气泡用 Bubble，消息流用 MessageScroller；不要自己算 unread 和吸底。",
            CHAT_CODE,
            demo.into_any_element(),
        )
    }
}

// ---------------------------------------------------------------------------
// SortableList
// ---------------------------------------------------------------------------

pub(super) struct SortablePage {
    state: Entity<SortableListState<SharedString>>,
}

impl SortablePage {
    pub(super) fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.new(|_| {
            SortableListState::new(vec![
                "设计稿".into(),
                "接口定义".into(),
                "交互实现".into(),
                "回归测试".into(),
            ])
        });
        Self { state }
    }
}

impl Render for SortablePage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (muted, background, border) = (theme.muted, theme.background, theme.border);
        let state = self.state.clone();
        let demo = v_flex()
            .w_full()
            .max_w(px(360.0))
            .gap(px(6.0))
            .child(
                SortableList::new(self.state.clone(), move |item, ix, dragging| {
                    div()
                        .px(px(12.0))
                        .py(px(8.0))
                        .rounded(px(6.0))
                        .bg(if dragging { muted } else { background })
                        .border_1()
                        .border_color(border)
                        .child(format!("{}. {ix}", item))
                        .into_any_element()
                })
                .on_reorder(move |items, _, cx| {
                    state.update(cx, |state, cx| {
                        state.set_items(items);
                        cx.notify();
                    });
                }),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.muted_foreground)
                    .child("拖动条目即可重排；顺序变化由 on_reorder 回传，父组件负责持久化。"),
            )
            .into_any_element();

        doc_page(
            &theme,
            "可排序列表 SortableList",
            "拖拽排序用 SortableList + SortableListState，不用手写 mouse_down / mouse_move 交换下标。",
            SORTABLE_CODE,
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// 动效数字
// ---------------------------------------------------------------------------

pub(super) struct MotionPage {
    variant: usize,
    counter: Entity<AnimatedCounterState>,
    typer: Entity<TypeWriterState>,
    countdown: Entity<CountdownState>,
    /// 每个变体是否已经启动过动画，进入页面时按需启动，避免预构造时播完。
    played: Vec<bool>,
}

impl_variant!(MotionPage);

impl MotionPage {
    pub(super) fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let counter =
            cx.new(|_| AnimatedCounterState::new(0.0).with_duration(Duration::from_millis(800)));
        let typer = cx.new(|_| {
            TypeWriterState::new("rgpui 把预览和用法放在同一页")
                .with_speed(Duration::from_millis(45))
        });
        let countdown = cx.new(CountdownState::new);
        Self {
            variant: 0,
            counter,
            typer,
            countdown,
            played: Vec::new(),
        }
    }
}

impl Render for MotionPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 只在当前变体第一次进入渲染时启动动画：文档站预构造所有页面，
        // 若在 new 里启动，用户切到本页时动画早已播完，看起来像“没有动效”。
        while self.played.len() <= self.variant {
            self.played.push(false);
        }
        if !self.played[self.variant] {
            self.played[self.variant] = true;
            match self.variant {
                0 => self
                    .counter
                    .update(cx, |state, cx| state.set_value(256.0, cx)),
                1 => self.typer.update(cx, |state, cx| state.start(cx)),
                _ => self.countdown.update(cx, |state, cx| {
                    state.set_duration(Duration::from_secs(90), cx)
                }),
            }
        }

        let selector = variant_selector::<Self>(
            cx,
            "docs-motion-variants",
            &["数字滚动", "打字机", "倒计时"],
            self.variant,
        );
        let theme = cx.theme().clone();
        let demo = match self.variant {
            0 => {
                let state = self.counter.clone();
                v_flex()
                    .gap(px(10.0))
                    .child(div().text_size(px(34.0)).child(
                        AnimatedCounter::new("docs-counter", self.counter.clone()).suffix(" ms"),
                    ))
                    .child(
                        Button::new("docs-counter-reset")
                            .label("换一个目标值")
                            .small()
                            .on_click(move |_, _, cx| {
                                state.update(cx, |state, cx| {
                                    let next = if state.target_value() > 200.0 {
                                        96.0
                                    } else {
                                        256.0
                                    };
                                    state.set_value(next, cx);
                                });
                            }),
                    )
                    .into_any_element()
            }
            1 => {
                let state = self.typer.clone();
                v_flex()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(px(18.0))
                            .child(TypeWriter::new("docs-typer", self.typer.clone())),
                    )
                    .child(
                        Button::new("docs-typer-replay")
                            .label("重新播放")
                            .small()
                            .on_click(move |_, _, cx| {
                                state.update(cx, |state, cx| state.start(cx));
                            }),
                    )
                    .into_any_element()
            }
            _ => {
                let state = self.countdown.clone();
                v_flex()
                    .gap(px(10.0))
                    .child(div().text_size(px(28.0)).child(
                        Countdown::new("docs-countdown", self.countdown.clone()).show_days(false),
                    ))
                    .child(
                        Button::new("docs-countdown-restart")
                            .label("重新开始")
                            .small()
                            .on_click(move |_, _, cx| {
                                state.update(cx, |state, cx| {
                                    state.set_duration(Duration::from_secs(90), cx);
                                });
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.muted_foreground)
                            .child("倒计时由 CountdownState 驱动，到点后触发 on_complete。"),
                    )
                    .into_any_element()
            }
        };

        variant_doc_page(
            &theme,
            "动效数字 Motion",
            "数字滚动、打字机和倒计时都有专用组件与状态实体，别在 render 里手写计时器。",
            selector,
            MOTION_CODES[self.variant],
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// Spotlight
// ---------------------------------------------------------------------------

pub(super) struct SpotlightPage {
    state: Entity<SpotlightState>,
}

impl SpotlightPage {
    pub(super) fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            state: cx.new(|_| SpotlightState::new()),
        }
    }
}

impl Render for SpotlightPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let demo = Spotlight::new("docs-spotlight", self.state.clone())
            .color(theme.primary)
            .size(px(240.0))
            .intensity(0.55)
            .h(px(180.0))
            .w_full()
            .max_w(px(520.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(theme.border)
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.0))
                    .child("把鼠标移进这个区域，光斑会跟随指针")
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.muted_foreground)
                            .child("光斑只在 mousemove 时出现；静态截图看不到属正常现象"),
                    ),
            )
            .into_any_element();

        doc_page(
            &theme,
            "聚光灯 Spotlight",
            "跟随鼠标的高亮光斑用 Spotlight；纯装饰特效在 components 里，不需要自己算渐变位置。",
            SPOTLIGHT_CODE,
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// 可复制代码片段
// ---------------------------------------------------------------------------

const TREE_CODE: &str = r#"use rgpui::tree::{tree, TreeItem, TreeState};
use rgpui::list::ListItem;

// 启动时注册方向键绑定：rgpui::tree::init(cx);
let state = cx.new(|cx| {
    TreeState::new(cx).items(vec![
        TreeItem::new("src", "src")
            .child(TreeItem::new("src/main.rs", "main.rs")),
    ])
});

tree(&state, |ix, entry, selected, _, _| {
    ListItem::new(("files", ix))
        .child(entry.item().label.clone())
        .selected(selected)
})"#;

const FORM_CODE: &str = r#"use rgpui::form::{Field, Form};
use rgpui::input_ui::{Input, InputState};

let name = cx.new(|cx| InputState::new(window, cx));

Form::vertical()
    .label_width(px(96.0))
    .child(
        Field::new()
            .label("姓名")
            .required(true)
            .description("用于显示称呼")
            .child(Input::new(&name)),
    )"#;

const RESIZABLE_CODE: &str = r#"use rgpui::components::{h_resizable, resizable_panel, ResizableState};

let state = cx.new(ResizableState::new);
state.update(cx, |state, cx| {
    state.insert_panel(Some(px(180.0)), None, cx);
    state.insert_panel(Some(px(240.0)), None, cx);
});

h_resizable("layout", state)
    .child(resizable_panel().min_size(px(120.0)).child(left))
    .child(resizable_panel().min_size(px(120.0)).child(right))"#;

const SCROLLABLE_CODE: &str = r#"use rgpui::{ScrollHandle, px};

let handle = ScrollHandle::new();

div()
    .id("scroll-area")
    .h(px(180.0))
    .overflow_y_scroll()
    .track_scroll(&handle)
    .child(long_content)

handle.scroll_to_bottom(); // 按钮里调用"#;

const GRID_CODE: &str = r#"// 静态网格用样式原语，不需要额外组件。
let mut grid = div().grid().grid_cols(3).gap(px(8.0));
for ix in 0..6 {
    grid = grid.child(div().child(format!("卡片 {ix}")));
}
// 可停靠/可拖拽布局另见 DockArea、SplitPane。"#;

const CHAT_CODE: &str = r#"use rgpui::chat::{Bubble, BubbleSide, MessageScroller, MessageScrollerState};

let scroller = cx.new(|_| MessageScrollerState::new());

MessageScroller::new(scroller)
    .h(px(240.0))
    .child(Bubble::new().child("助手消息"))
    .child(Bubble::new().side(BubbleSide::Right).child("用户消息"))"#;

const SORTABLE_CODE: &str = r#"use rgpui::components::{SortableList, SortableListState};

let state = cx.new(|_| SortableListState::new(vec!["第一步".into(), "第二步".into()]));

SortableList::new(state.clone(), |item, ix, dragging| {
    div().child(format!("{ix}. {item}")).into_any_element()
})
.on_reorder(move |items, _, cx| {
    state.update(cx, |state, cx| {
        state.set_items(items);
        cx.notify();
    });
})"#;

const MOTION_CODES: &[&str] = &[
    r#"use rgpui::components::{AnimatedCounter, AnimatedCounterState};
use std::time::Duration;

let counter = cx.new(|_| {
    AnimatedCounterState::new(128.0).with_duration(Duration::from_millis(800))
});
AnimatedCounter::new("metric", counter).suffix(" ms")

// 更新目标值：counter.update(cx, |s, cx| s.set_value(256.0, cx));"#,
    r#"use rgpui::components::{TypeWriter, TypeWriterState};
use std::time::Duration;

let typer = cx.new(|cx| {
    let mut state = TypeWriterState::new("逐字显示的说明文字")
        .with_speed(Duration::from_millis(45));
    state.start(cx);
    state
});
TypeWriter::new("intro", typer)"#,
    r#"use rgpui::components::{Countdown, CountdownState};
use std::time::Duration;

let countdown = cx.new(|cx| {
    let mut state = CountdownState::new(cx);
    state.set_duration(Duration::from_secs(90), cx);
    state
});
Countdown::new("timer", countdown).show_days(false)"#,
];

const SPOTLIGHT_CODE: &str = r#"use rgpui::components::{Spotlight, SpotlightState};

let state = cx.new(|_| SpotlightState::new());

Spotlight::new("hero", state)
    .color(theme.primary)
    .size(px(220.0))
    .intensity(0.35)
    .child("把鼠标移进来")"#;
