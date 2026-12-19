//! 按 gpui-kit 组件目录补齐的独立组件页。
//!
//! 这里每个页面对应一个组件，便于和 gpui-kit 的目录一一对照；
//! 页面骨架复用 `pages.rs`，保持「样式页签 → 实时预览 → 可复制代码」。

use rgpui::components::{
    AnimatedProgress, AnimatedProgressSize, AnimatedProgressVariant, Carousel, CarouselState,
    GroupBox, GroupBoxVariants, Rate, Sparkline, Waveform,
};
use rgpui::prelude::*;
use rgpui::{
    Action, AnyElement, Button, Context, ContextMenuExt, DropdownMenu, ElementId, Entity, Icon,
    IconName, Label, PopupMenuItem, Render, Toggle, ToggleGroup, Window, div, h_flex, px, v_flex,
};

use super::pages::{VariantState, doc_page, variant_doc_page, variant_selector};
use crate::overlays;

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
// Icon
// ---------------------------------------------------------------------------

pub(super) struct IconPage;

impl Render for IconPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let icons = [
            ("Check", IconName::Check),
            ("Search", IconName::Search),
            ("Settings", IconName::Settings),
            ("ArrowLeft", IconName::ArrowLeft),
            ("Bell", IconName::Bell),
            ("Star", IconName::Star),
        ];
        let mut grid = h_flex().gap(px(18.0)).flex_wrap();
        for (name, icon) in icons {
            grid = grid.child(
                v_flex()
                    .w(px(96.0))
                    .items_center()
                    .gap(px(8.0))
                    .child(Icon::new(icon).size(px(26.0)))
                    .child(div().text_size(px(11.0)).child(name)),
            );
        }
        doc_page(
            &theme,
            "Icon 图标",
            "图标是编译期内嵌的矢量资源；不同尺寸用 .size() 或 .small()/.large()。",
            "use rgpui::{Icon, IconName, px};\n\nIcon::new(IconName::Check).size(px(24.0))\nIcon::new(IconName::Search).small()\nIcon::new(IconName::Settings).large()",
            grid.into_any_element(),
        )
    }
}

// ---------------------------------------------------------------------------
// Progress
// ---------------------------------------------------------------------------

pub(super) struct ProgressPage {
    variant: usize,
}

impl ProgressPage {
    pub(super) fn new() -> Self {
        Self { variant: 0 }
    }
}

impl_variant!(ProgressPage);

impl Render for ProgressPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selector = variant_selector::<Self>(
            cx,
            "docs-progress-variants",
            &["默认", "成功", "错误"],
            self.variant,
        );
        let theme = cx.theme().clone();
        let (variant, value) = match self.variant {
            0 => (AnimatedProgressVariant::Default, 0.42),
            1 => (AnimatedProgressVariant::Success, 0.78),
            _ => (AnimatedProgressVariant::Destructive, 0.35),
        };
        let demo = v_flex()
            .w_full()
            .max_w(px(420.0))
            .gap(px(14.0))
            .child(
                AnimatedProgress::new(ElementId::Name("docs-progress".into()))
                    .value(value)
                    .size(AnimatedProgressSize::Md)
                    .variant(variant)
                    .shimmer(true),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.muted_foreground)
                    .child(format!("value = {value}（0.0 ~ 1.0，不是 0 ~ 100）")),
            )
            .into_any_element();
        const CODES: [&str; 3] = [
            r#"use rgpui::components::{AnimatedProgress, AnimatedProgressVariant};
use rgpui::ElementId;

AnimatedProgress::new(ElementId::Name("download".into()))
    .value(0.42)
    .variant(AnimatedProgressVariant::Default)"#,
            r#"AnimatedProgress::new(ElementId::Name("upload".into()))
    .value(0.78)
    .variant(AnimatedProgressVariant::Success)
    .shimmer(true)"#,
            r#"AnimatedProgress::new(ElementId::Name("failed".into()))
    .value(0.35)
    .variant(AnimatedProgressVariant::Destructive)"#,
        ];
        variant_doc_page(
            &theme,
            "进度 Progress",
            "进度条用 AnimatedProgress，value 是 0.0~1.0；每个实例要有唯一 id 作为动画键。",
            selector,
            CODES[self.variant],
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// Rating
// ---------------------------------------------------------------------------

pub(super) struct RatingPage {
    value: Entity<f32>,
}

impl RatingPage {
    pub(super) fn new(cx: &mut rgpui::Context<Self>) -> Self {
        Self {
            value: cx.new(|_| 3.0),
        }
    }
}

impl Render for RatingPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let value = *self.value.read(cx);
        let state = self.value.clone();
        let demo = v_flex()
            .gap(px(10.0))
            .child(
                Rate::new()
                    .count(5)
                    .value(value)
                    .on_change(cx.listener_value(
                        move |_: &mut RatingPage, v: f32, _window, cx| {
                            state.update(cx, |cur, _| *cur = v);
                            cx.notify();
                        },
                    )),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.muted_foreground)
                    .child(format!("当前评分：{value}")),
            )
            .into_any_element();
        doc_page(
            &theme,
            "评分 Rating",
            "星级评分用 Rate；状态由父组件持有，回调拿到新的 f32 值。",
            r#"use rgpui::components::Rate;

Rate::new()
    .count(5)
    .value(self.rating)
    .on_change(cx.listener_value(|this, v: f32, _, cx| {
        this.rating = v;
        cx.notify();
    }))"#,
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// Toggle / Label
// ---------------------------------------------------------------------------

pub(super) struct TogglePage {
    variant: usize,
    pressed: Entity<bool>,
    day: Entity<usize>,
}

impl_variant!(TogglePage);

impl TogglePage {
    pub(super) fn new(cx: &mut rgpui::Context<Self>) -> Self {
        Self {
            variant: 0,
            pressed: cx.new(|_| false),
            day: cx.new(|_| 0),
        }
    }
}

impl Render for TogglePage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selector = variant_selector::<Self>(
            cx,
            "docs-toggle-variants",
            &["Toggle", "ToggleGroup", "Label"],
            self.variant,
        );
        let theme = cx.theme().clone();
        let demo = match self.variant {
            0 => {
                let pressed = *self.pressed.read(cx);
                let state = self.pressed.clone();
                Toggle::new("飞行模式")
                    .pressed(pressed)
                    .on_change(cx.listener_value(move |_, pressed: bool, _, cx| {
                        state.update(cx, |v, _| *v = pressed);
                        cx.notify();
                    }))
                    .into_any_element()
            }
            1 => {
                let day = *self.day.read(cx);
                let state = self.day.clone();
                ToggleGroup::new(vec!["日".into(), "周".into(), "月".into()])
                    .selected(Some(day))
                    .on_change(cx.listener_value(move |_, ix: usize, _, cx| {
                        state.update(cx, |v, _| *v = ix);
                        cx.notify();
                    }))
                    .into_any_element()
            }
            _ => v_flex()
                .gap(px(8.0))
                .child(Label::new("状态").secondary("在线").highlights("在线"))
                .child(Label::new("描述").secondary("这是一段次要文字"))
                .child(Label::new("掩码").secondary("1234 5678").masked(true))
                .into_any_element(),
        };
        const CODES: [&str; 3] = [
            r#"use rgpui::Toggle;

// 标签直接传给 Toggle::new，没有 .label() 方法。
Toggle::new("飞行模式")
    .pressed(self.pressed)
    .on_change(cx.listener_value(|this, pressed: bool, _, cx| {
        this.pressed = pressed;
        cx.notify();
    }))"#,
            r#"use rgpui::ToggleGroup;

ToggleGroup::new(vec!["日".into(), "周".into(), "月".into()])
    .selected(Some(self.day))
    .on_change(cx.listener_value(|this, ix: usize, _, cx| {
        this.day = ix;
        cx.notify();
    }))"#,
            "use rgpui::Label;\n\nLabel::new(\"状态\")\n    .secondary(\"在线\")\n    .highlights(\"在线\")\nLabel::new(\"掩码\").secondary(\"1234 5678\").masked(true)",
        ];
        variant_doc_page(
            &theme,
            "切换与标签",
            "Toggle 是单个开关状态，ToggleGroup 是互斥选择；Label 负责表单文字与高亮。",
            selector,
            CODES[self.variant],
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// GroupBox
// ---------------------------------------------------------------------------

pub(super) struct GroupBoxPage;

impl Render for GroupBoxPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let demo = h_flex()
            .gap(px(16.0))
            .child(
                GroupBox::new()
                    .title("基本信息")
                    .footer("选填")
                    .fill()
                    .child(
                        v_flex()
                            .gap(px(6.0))
                            .child("姓名：张三")
                            .child("城市：北京"),
                    ),
            )
            .child(
                GroupBox::new().title("通知设置").outline().child(
                    v_flex()
                        .gap(px(6.0))
                        .child("邮件通知：开启")
                        .child("桌面通知：关闭"),
                ),
            )
            .into_any_element();
        doc_page(
            &theme,
            "分组框 GroupBox",
            "带标题和页脚的分组容器；默认 Normal 样式没有边框，记得 .fill() 或 .outline()。",
            "use rgpui::components::{GroupBox, GroupBoxVariants};\n\nGroupBox::new()\n    .title(\"基本信息\")\n    .footer(\"选填\")\n    .fill()\n    .child(div().child(\"内容\"))",
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// BottomSheet
// ---------------------------------------------------------------------------

pub(super) struct SheetPage;

impl Render for SheetPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let demo = v_flex()
            .gap(px(12.0))
            .child(
                Button::new("docs-open-sheet")
                    .label("打开底部抽屉")
                    .on_click(|_, _, cx| {
                        overlays::set(cx, overlays::Which::Sheet, true);
                    }),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.muted_foreground)
                    .child("浮层挂在窗口根层，因此能正确覆盖整页；点击遮罩关闭。"),
            )
            .into_any_element();
        doc_page(
            &theme,
            "底部抽屉 Sheet",
            "BottomSheet 是从底部滑入的浮层。它的 absolute inset_0 需要窗口级父容器，所以本页把开关交给根视图渲染。",
            "use rgpui::components::{BottomSheet, BottomSheetSize};\nuse rgpui::{deferred, div};\n\n// 关键：浮层挂在窗口根层（size_full 且无滚动），\n// 而不是嵌在内容区的 overflow_y_scroll 里。\ndeferred(\n    div().absolute().inset_0().child(\n        BottomSheet::new()\n            .title(\"详情\")\n            .size(BottomSheetSize::Md)\n            .content(v_flex().child(\"内容\"))\n            .on_close(|_, cx| { /* 关闭标志置 false 并 cx.notify() */ }),\n    ),\n)\n.with_priority(1)",
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// Sparkline / Waveform
// ---------------------------------------------------------------------------

pub(super) struct SparklinePage {
    variant: usize,
}

impl SparklinePage {
    pub(super) fn new() -> Self {
        Self { variant: 0 }
    }
}

impl_variant!(SparklinePage);

impl Render for SparklinePage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selector = variant_selector::<Self>(
            cx,
            "docs-sparkline-variants",
            &["Sparkline", "Waveform"],
            self.variant,
        );
        let theme = cx.theme().clone();
        let demo: AnyElement = if self.variant == 0 {
            v_flex()
                .gap(px(12.0))
                .child(
                    Sparkline::line(vec![3.0, 7.0, 5.0, 9.0, 4.0, 8.0, 6.0])
                        .width(px(320.0))
                        .height(px(48.0))
                        .a11y("spark", "走势"),
                )
                .child(
                    Sparkline::bar(vec![2.0, 5.0, 3.0, 8.0, 6.0])
                        .width(px(320.0))
                        .height(px(48.0))
                        .a11y("spark-bar", "柱状走势"),
                )
                .into_any_element()
        } else {
            let data: Vec<f32> = (0..64).map(|i| (i as f32 / 8.0).sin() * 0.6).collect();
            Waveform::new()
                .data(&data)
                .playback_position(0.35)
                .a11y("wave", "波形")
                .into_any_element()
        };
        const CODES: [&str; 2] = [
            "use rgpui::components::Sparkline;\n\nSparkline::line(vec![3.0, 7.0, 5.0, 9.0])\n    .width(px(320.0))\n    .height(px(48.0))\n    .a11y(\"spark\", \"走势\")\nSparkline::bar(vec![2.0, 5.0, 3.0, 8.0])",
            "use rgpui::components::Waveform;\n\nlet data: Vec<f32> = vec![/* 采样值 */];\nWaveform::new()\n    .data(&data)\n    .playback_position(0.35)\n    .a11y(\"wave\", \"波形\")",
        ];
        variant_doc_page(
            &theme,
            "迷你图表",
            "Sparkline 和 Waveform 适合在卡片里展示一行趋势，不需要完整图表组件。",
            selector,
            CODES[self.variant],
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// Menu
// ---------------------------------------------------------------------------

#[derive(Action, PartialEq, Eq, Clone, Copy)]
struct DocsSave;

#[derive(Action, PartialEq, Eq, Clone, Copy)]
struct DocsCopy;

pub(super) struct MenuPage;

impl Render for MenuPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let demo = h_flex()
            .gap(px(12.0))
            .child(
                Button::new("docs-menu-dropdown")
                    .label("下拉菜单")
                    .dropdown_menu(|menu, _, _| {
                        menu.label("文件")
                            .menu("保存", Box::new(DocsSave))
                            .menu("复制", Box::new(DocsCopy))
                            .separator()
                            .item(PopupMenuItem::new("删除").danger(true))
                    }),
            )
            .child(
                div()
                    .id("docs-menu-target")
                    .p(px(16.0))
                    .bg(theme.muted)
                    .context_menu(|menu, _, _| {
                        menu.item(PopupMenuItem::new("复制"))
                            .item(PopupMenuItem::new("粘贴"))
                    })
                    .child("在文字上点右键"),
            )
            .into_any_element();
        doc_page(
            &theme,
            "菜单 Menu",
            "下拉菜单和右键菜单都用 PopupMenu；带命令的项需要 #[derive(Action)] 的结构体。",
            "use rgpui::{Action, Button, PopupMenuItem, prelude::*};\n\n#[derive(Action, PartialEq, Eq, Clone, Copy)]\nstruct SaveFile;\n\nButton::new(\"m\").label(\"菜单\")\n    .dropdown_menu(|menu, _, _| {\n        menu.menu(\"保存\", Box::new(SaveFile))\n            .item(PopupMenuItem::new(\"删除\").danger(true))\n    })",
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// Carousel
// ---------------------------------------------------------------------------

pub(super) struct CarouselPage {
    state: Entity<CarouselState>,
}

impl CarouselPage {
    pub(super) fn new(cx: &mut rgpui::Context<Self>) -> Self {
        Self {
            state: cx.new(|_| CarouselState::new()),
        }
    }
}

impl Render for CarouselPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let demo = Carousel::new(self.state.clone())
            .arrows(true)
            .dots(true)
            .child(
                div()
                    .h(px(120.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(theme.muted)
                    .child("第一页"),
            )
            .child(
                div()
                    .h(px(120.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(theme.background)
                    .child("第二页"),
            )
            .child(
                div()
                    .h(px(120.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(theme.muted)
                    .child("第三页"),
            )
            .into_any_element();
        doc_page(
            &theme,
            "轮播 Carousel",
            "Carousel 用子元素的数量决定页数，箭头和圆点由 arrows()/dots() 打开。",
            "use rgpui::components::{Carousel, CarouselState};\n\nlet state = cx.new(|_| CarouselState::new()\n    .autoplay(Duration::from_secs(3))\n    .looping(true));\nCarousel::new(state)\n    .arrows(true)\n    .dots(true)\n    .child(page1)\n    .child(page2)",
            demo,
        )
    }
}
