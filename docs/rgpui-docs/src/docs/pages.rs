//! 文档页面实现。
//!
//! 页面结构统一为：标题 → 说明 → 样式页签 → 实时预览 → 当前样式的用法代码。
//! 点击上方样式页签时，下面的预览和代码一起切换。

use rgpui::components::{
    Clipboard, Pagination, Select as UiSelect, Sidebar, SidebarItem, SidebarSection, StatusBar,
    StatusBarItem, StepItem, Steps,
};
use rgpui::input_ui::{Input, InputContentType, InputState, NumberInput, TextArea};
use rgpui::menu::Popover;
use rgpui::prelude::*;
use rgpui::tabs::{Accordion, Tab, TabBar, TabVariant, Tabs, TabsItem};
use rgpui::{
    ActiveTheme, Alert, AlertVariant, AnyElement, Avatar, AvatarStatus, Badge, Breadcrumb,
    BreadcrumbItem, Button, ButtonVariants, Card, Checkbox, Context, Dialog, Disableable,
    ElementSize, Entity, Icon, IconName, InteractiveElement, IntoElement, Kbd, ListState,
    ParentElement, Pixels, Radio, RadioGroup, Render, ScrollableElement, Separator, SharedString,
    Sizable, Skeleton, Slider, SliderState, Spinner, Styled, Switch, Tag, Theme, Window, div,
    h_flex, px, v_flex,
};

// ---------------------------------------------------------------------------
// 页面骨架
// ---------------------------------------------------------------------------

pub(super) trait VariantState {
    fn set_variant(&mut self, variant: usize);
}

macro_rules! impl_variant_state {
    ($page:ty) => {
        impl VariantState for $page {
            fn set_variant(&mut self, variant: usize) {
                self.variant = variant;
            }
        }
    };
}

pub(super) fn variant_selector<C>(
    cx: &mut Context<C>,
    id: &'static str,
    labels: &'static [&'static str],
    selected: usize,
) -> AnyElement
where
    C: VariantState + 'static,
{
    let mut bar = TabBar::new(id)
        .selected_index(selected)
        .on_change(cx.listener_value(|this: &mut C, ix: usize, _, cx| {
            this.set_variant(ix);
            cx.notify();
        }));
    if super::is_narrow_layout() {
        // 窄屏下用紧凑尺寸，让尽可能多的页签完整显示；仍保留横向滚动兜底。
        bar = bar.with_size(ElementSize::XSmall);
    }
    for label in labels {
        bar = bar.child(Tab::new().label(*label));
    }
    // 窄屏下页签数量多时会超出卡片宽度；让这一行可横向滚动，避免标签被裁切。
    div()
        .w_full()
        .min_w_0()
        .overflow_x_scrollbar()
        .child(bar)
        .into_any_element()
}

pub(super) fn doc_page(
    theme: &Theme,
    title: &'static str,
    summary: &'static str,
    code: &'static str,
    demo: AnyElement,
) -> AnyElement {
    v_flex()
        .id(title)
        .w_full()
        .min_w_0()
        .gap(px(18.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(
                    div()
                        .w(px(4.0))
                        .h(px(28.0))
                        .rounded(px(3.0))
                        .bg(theme.primary),
                )
                .child(
                    div()
                        .text_size(px(28.0))
                        .text_color(theme.foreground)
                        .child(title),
                ),
        )
        .child(
            div()
                .pl(px(16.0))
                .text_size(px(15.0))
                .text_color(theme.muted_foreground)
                .child(summary),
        )
        .child(section_card(theme, "实时预览", demo))
        .child(section_card(
            theme,
            "用法",
            v_flex()
                .gap(px(8.0))
                .child(code_block(theme, title, code))
                .child(hint(
                    theme,
                    "部分组件需要先全局注册：见「技能索引 → 初始化与注册」。",
                ))
                .into_any_element(),
        ))
        .into_any_element()
}

pub(super) fn variant_doc_page(
    theme: &Theme,
    title: &'static str,
    summary: &'static str,
    selector: AnyElement,
    code: &'static str,
    demo: AnyElement,
) -> AnyElement {
    let preview = v_flex()
        .gap(px(14.0))
        .child(selector)
        .child(demo)
        .into_any_element();
    doc_page(theme, title, summary, code, preview)
}

fn section_card(theme: &Theme, title: &'static str, content: AnyElement) -> AnyElement {
    v_flex()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .w(px(6.0))
                        .h(px(6.0))
                        .rounded_full()
                        .bg(theme.primary),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme.muted_foreground)
                        .child(title),
                ),
        )
        .child(Card::new().child(div().w_full().min_w_0().child(content)))
        .into_any_element()
}

pub(super) fn code_block(theme: &Theme, title: &'static str, code: &'static str) -> AnyElement {
    h_flex()
        .w_full()
        .min_w_0()
        .items_start()
        .gap(px(10.0))
        .p(px(14.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(theme.border)
        .border_l(px(3.0))
        .border_color(theme.primary)
        .bg(theme.muted)
        .child(
            // 代码允许折行：窄屏下横向滚动容器会多插一层装饰 DIV 盖住文本 span，
            // 导致手动拖选复制失效。折行后文本始终可直接选中，复制按钮仍可用。
            div()
                .flex_1()
                .min_w_0()
                .whitespace_normal()
                .font_family(theme.mono_font_family.clone())
                .text_size(px(12.5))
                .text_color(theme.foreground)
                .child(code),
        )
        .child(
            Clipboard::new(format!("docs-copy-{title}"))
                .value(code)
                .tooltip("复制代码")
                .aria_label("复制代码"),
        )
        .into_any_element()
}

fn hint(theme: &Theme, text: impl Into<SharedString>) -> AnyElement {
    let text: SharedString = text.into();
    div()
        .text_size(px(13.0))
        .text_color(theme.muted_foreground)
        .child(text)
        .into_any_element()
}

// ---------------------------------------------------------------------------
// 开始
// ---------------------------------------------------------------------------

pub struct OverviewPage;

impl Render for OverviewPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let demo = v_flex()
            .gap(px(12.0))
            .child(
                Alert::new("这是一个可交互的文档原型")
                    .body("左侧目录、实时组件预览、可复制代码片段都跑在同一个 rgpui 应用里。")
                    .variant(AlertVariant::Info),
            )
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .gap(px(8.0))
                    .items_center()
                    .child(Tag::primary().child("WASM"))
                    .child(Tag::success().child("单线程"))
                    .child(Tag::warning().child("WebGPU"))
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(13.0))
                            .child("同一个 crate，桌面和浏览器共用一套组件。"),
                    ),
            )
            .into_any_element();

        doc_page(
            &theme,
            "概览",
            "这是 rgpui 的 WASM 文档原型：用框架自身渲染文档，把「说明 + 示例 + 代码」放在同一页。",
            OVERVIEW_CODE,
            demo,
        )
    }
}

pub struct GettingStartedPage;

impl Render for GettingStartedPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let demo = v_flex()
            .gap(px(10.0))
            .child(div().text_size(px(14.0)).child("本地运行只需要三步："))
            .child(
                v_flex()
                    .gap(px(6.0))
                    .text_size(px(13.0))
                    .child("1. rustup target add wasm32-unknown-unknown --toolchain nightly")
                    .child("2. cargo install trunk")
                    .child("3. cd docs/rgpui-docs && trunk serve"),
            )
            .child(
                h_flex()
                    .gap(px(8.0))
                    .child(Button::new("docs-run").label("trunk serve").primary())
                    .child(
                        Button::new("docs-build")
                            .label("trunk build --release")
                            .ghost(),
                    ),
            )
            .into_any_element();

        doc_page(
            &theme,
            "快速开始",
            "文档站本身就是一个 rgpui 应用。浏览器端使用单线程 Web 平台，不需要 SharedArrayBuffer。",
            GETTING_STARTED_CODE,
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// 基础组件
// ---------------------------------------------------------------------------

pub struct ButtonPage {
    variant: usize,
    clicks: usize,
}

impl_variant_state!(ButtonPage);

impl ButtonPage {
    pub fn new() -> Self {
        Self {
            variant: 0,
            clicks: 0,
        }
    }
}

impl Render for ButtonPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let selector = variant_selector::<Self>(
            cx,
            "docs-button-variants",
            &["主要", "次要", "幽灵", "危险", "图标", "状态"],
            self.variant,
        );
        let clicks = self.clicks;
        let click_button = Button::new("docs-btn-primary")
            .label("主要按钮")
            .primary()
            .on_click(cx.listener(|this, _, _, cx| {
                this.clicks += 1;
                cx.notify();
            }));

        let demo = match self.variant {
            0 => h_flex().gap(px(8.0)).child(click_button).into_any_element(),
            1 => h_flex()
                .gap(px(8.0))
                .child(
                    Button::new("docs-btn-secondary")
                        .label("次要按钮")
                        .secondary(),
                )
                .child(Button::new("docs-btn-outline").label("描边按钮").outline())
                .into_any_element(),
            2 => h_flex()
                .gap(px(8.0))
                .child(Button::new("docs-btn-ghost").label("幽灵按钮").ghost())
                .child(Button::new("docs-btn-link").label("链接按钮").link())
                .into_any_element(),
            3 => h_flex()
                .gap(px(8.0))
                .child(Button::new("docs-btn-danger").label("危险按钮").danger())
                .child(Button::new("docs-btn-warning").label("警告按钮").warning())
                .child(Button::new("docs-btn-success").label("成功按钮").success())
                .into_any_element(),
            4 => h_flex()
                .gap(px(8.0))
                .child(
                    Button::new("docs-btn-icon")
                        .icon(IconName::Search)
                        .label("搜索"),
                )
                .child(Icon::new(IconName::Settings).size(px(24.0)))
                .into_any_element(),
            _ => v_flex()
                .gap(px(12.0))
                .child(
                    h_flex()
                        .gap(px(8.0))
                        .child(
                            Button::new("docs-btn-loading")
                                .label("加载中")
                                .loading(true),
                        )
                        .child(
                            Button::new("docs-btn-disabled")
                                .label("禁用")
                                .disabled(true),
                        )
                        .child(
                            Button::new("docs-btn-tooltip")
                                .label("悬停提示")
                                .tooltip("Tooltip 也是内置组件"),
                        ),
                )
                .child(hint(&theme, "主要按钮点击次数会在真实点击时累加。"))
                .into_any_element(),
        };

        let demo = v_flex()
            .gap(px(10.0))
            .child(demo)
            .child(hint(
                &theme,
                format!("当前样式：{} · 点击次数：{}", self.variant, clicks),
            ))
            .into_any_element();

        variant_doc_page(
            &theme,
            "按钮 Button",
            "点击上方样式页签，下面的预览和代码会一起切换。按钮的变体、图标、加载态和 Tooltip 都由 Button 承担。",
            selector,
            BUTTON_CODES[self.variant],
            demo,
        )
    }
}

pub struct SelectionPage {
    variant: usize,
    check: bool,
    switch: bool,
    radio: Option<usize>,
}

impl_variant_state!(SelectionPage);

impl SelectionPage {
    pub fn new() -> Self {
        Self {
            variant: 0,
            check: true,
            switch: true,
            radio: Some(0),
        }
    }
}

impl Render for SelectionPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let selector = variant_selector::<Self>(
            cx,
            "docs-selection-variants",
            &["Checkbox", "Switch", "Radio"],
            self.variant,
        );
        let check_entity = cx.entity();
        let switch_entity = cx.entity();
        let radio_entity = cx.entity();

        let demo = match self.variant {
            0 => Checkbox::new("docs-check")
                .label("接收更新通知")
                .checked(self.check)
                .on_change(move |checked, _, cx| {
                    check_entity.update(cx, |this, cx| {
                        this.check = checked;
                        cx.notify();
                    });
                })
                .into_any_element(),
            1 => Switch::new("docs-switch")
                .label("实时预览")
                .checked(self.switch)
                .on_change(move |checked, _, cx| {
                    switch_entity.update(cx, |this, cx| {
                        this.switch = checked;
                        cx.notify();
                    });
                })
                .into_any_element(),
            _ => RadioGroup::horizontal("docs-radio")
                .child(Radio::new("docs-r1").label("舒适"))
                .child(Radio::new("docs-r2").label("紧凑"))
                .child(Radio::new("docs-r3").label("宽松"))
                .selected_index(self.radio)
                .on_change(move |ix, _, cx| {
                    radio_entity.update(cx, |this, cx| {
                        this.radio = Some(ix);
                        cx.notify();
                    });
                })
                .into_any_element(),
        };

        variant_doc_page(
            &theme,
            "选择控件",
            "二选一用 Checkbox / Switch，多选一用 RadioGroup。不要用两个 Button 手搓开关。",
            selector,
            SELECTION_CODES[self.variant],
            demo,
        )
    }
}

pub struct SliderPage {
    variant: usize,
    state: Entity<SliderState>,
}

impl_variant_state!(SliderPage);

impl SliderPage {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(100.0)
                .step(1.0)
                .default_value(40.0)
        });
        Self { variant: 0, state }
    }
}

impl Render for SliderPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let selector =
            variant_selector::<Self>(cx, "docs-slider-variants", &["水平", "垂直"], self.variant);
        let demo = if self.variant == 0 {
            v_flex()
                .w_full()
                .max_w(px(360.0))
                .child(Slider::new(&self.state).horizontal())
                .into_any_element()
        } else {
            div()
                .h(px(180.0))
                .child(Slider::new(&self.state).vertical())
                .into_any_element()
        };

        variant_doc_page(
            &theme,
            "滑块 Slider",
            "Slider 由 SliderState 驱动，支持水平/垂直、范围和步长。",
            selector,
            SLIDER_CODES[self.variant],
            demo,
        )
    }
}

pub struct LoadingPage {
    variant: usize,
}

impl_variant_state!(LoadingPage);

impl LoadingPage {
    pub fn new() -> Self {
        Self { variant: 0 }
    }
}

impl Render for LoadingPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let selector = variant_selector::<Self>(
            cx,
            "docs-loading-variants",
            &["Spinner", "Skeleton", "Tag"],
            self.variant,
        );
        let demo = match self.variant {
            0 => h_flex()
                .gap(px(20.0))
                .items_center()
                .child(Spinner::new())
                .child(Spinner::new().small())
                .child(Spinner::new().large())
                .into_any_element(),
            1 => v_flex()
                .gap(px(8.0))
                .w_full()
                .max_w(px(320.0))
                .child(Skeleton::new())
                .child(Skeleton::new().h(px(16.0)))
                .child(Skeleton::new().h(px(16.0)).w(px(220.0)))
                .into_any_element(),
            _ => h_flex()
                .gap(px(8.0))
                .child(Tag::primary().child("Primary"))
                .child(Tag::success().child("Success"))
                .child(Tag::warning().child("Warning"))
                .child(Tag::danger().child("Danger"))
                .into_any_element(),
        };

        variant_doc_page(
            &theme,
            "加载与占位",
            "Spinner 表示正在加载，Skeleton 表示内容占位，Tag 表示状态标签。",
            selector,
            LOADING_CODES[self.variant],
            demo,
        )
    }
}

pub struct BadgeAvatarPage {
    variant: usize,
}

impl_variant_state!(BadgeAvatarPage);

impl BadgeAvatarPage {
    pub fn new() -> Self {
        Self { variant: 0 }
    }
}

impl Render for BadgeAvatarPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let selector = variant_selector::<Self>(
            cx,
            "docs-badge-avatar-variants",
            &["Badge", "Avatar", "Kbd / Separator"],
            self.variant,
        );
        let demo = match self.variant {
            0 => h_flex()
                .gap(px(18.0))
                .items_center()
                .child(Badge::new().count(3))
                .child(Badge::new().count(128).max(99))
                .child(Badge::new().dot())
                .into_any_element(),
            1 => h_flex()
                .gap(px(14.0))
                .items_center()
                .child(Avatar::new("R").size(px(36.0)).status(AvatarStatus::Online))
                .child(Avatar::new("L").size(px(48.0)).status(AvatarStatus::Busy))
                .child(Avatar::new("Z").size(px(64.0)).status(AvatarStatus::Away))
                .into_any_element(),
            _ => v_flex()
                .gap(px(14.0))
                .child(
                    h_flex()
                        .gap(px(8.0))
                        .child(Kbd::new(rgpui::Keystroke {
                            key: "s".into(),
                            modifiers: rgpui::Modifiers {
                                control: true,
                                ..Default::default()
                            },
                            key_char: None,
                        }))
                        .child(Kbd::new(rgpui::Keystroke {
                            key: "Enter".into(),
                            modifiers: rgpui::Modifiers::default(),
                            key_char: None,
                        }))
                        .child(
                            Kbd::new(rgpui::Keystroke {
                                key: "k".into(),
                                modifiers: rgpui::Modifiers {
                                    platform: true,
                                    ..Default::default()
                                },
                                key_char: None,
                            })
                            .outline(),
                        ),
                )
                .child(Separator::horizontal().label("或"))
                .child(Separator::horizontal_dashed())
                .into_any_element(),
        };

        variant_doc_page(
            &theme,
            "徽标头像与分隔",
            "角标用 Badge，用户头像用 Avatar，快捷键用 Kbd，内容分区用 Separator。",
            selector,
            BADGE_AVATAR_CODES[self.variant],
            demo,
        )
    }
}

pub struct CardAlertPage {
    variant: usize,
}

impl_variant_state!(CardAlertPage);

impl CardAlertPage {
    pub fn new() -> Self {
        Self { variant: 0 }
    }
}

impl Render for CardAlertPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let selector = variant_selector::<Self>(
            cx,
            "docs-card-alert-variants",
            &["Card", "Info", "Success", "Warning", "Danger"],
            self.variant,
        );
        let demo = match self.variant {
            0 => Card::new()
                .title("卡片标题")
                .child(
                    div()
                        .text_size(px(13.0))
                        .child("Card 是带边框和标题头的内容容器。"),
                )
                .into_any_element(),
            1 => Alert::new("信息提示")
                .body("用于展示不阻塞交互的行内消息。")
                .variant(AlertVariant::Info)
                .into_any_element(),
            2 => Alert::new("成功提示")
                .body("保存成功。")
                .variant(AlertVariant::Success)
                .into_any_element(),
            3 => Alert::new("警告提示")
                .body("这个操作可能影响现有数据。")
                .variant(AlertVariant::Warning)
                .into_any_element(),
            _ => Alert::new("错误提示")
                .body("操作失败，请稍后重试。")
                .variant(AlertVariant::Danger)
                .into_any_element(),
        };

        variant_doc_page(
            &theme,
            "卡片与提示",
            "Card 承载分组内容，Alert 承载行内反馈。点击 Info / Success / Warning / Danger 看不同变体。",
            selector,
            CARD_ALERT_CODES[self.variant],
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// 输入与导航
// ---------------------------------------------------------------------------

pub struct InputPage {
    variant: usize,
    single: Entity<InputState>,
    number: Entity<InputState>,
    area: Entity<InputState>,
    password: Entity<InputState>,
    selected: Option<usize>,
}

impl_variant_state!(InputPage);

impl InputPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let single = cx.new(|cx| InputState::new(window, cx).placeholder("请输入内容"));
        let number = cx.new(|cx| InputState::new(window, cx).placeholder("0"));
        let area = cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line(true)
                .placeholder("请输入多行内容")
        });
        let password = cx.new(|cx| InputState::new(window, cx).placeholder("请输入密码"));
        Self {
            variant: 0,
            single,
            number,
            area,
            password,
            selected: None,
        }
    }
}

impl Render for InputPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let selector = variant_selector::<Self>(
            cx,
            "docs-input-variants",
            &["Input", "Number", "TextArea", "Password", "Select"],
            self.variant,
        );
        let selected_entity = cx.entity();
        let cities: Vec<SharedString> =
            vec!["北京".into(), "上海".into(), "广州".into(), "深圳".into()];

        let demo = match self.variant {
            0 => v_flex()
                .gap(px(8.0))
                .w_full()
                .max_w(px(360.0))
                .child(Input::new(&self.single).cleanable(true))
                .into_any_element(),
            1 => v_flex()
                .gap(px(8.0))
                .w_full()
                .max_w(px(360.0))
                .child(NumberInput::new(&self.number))
                .into_any_element(),
            2 => v_flex()
                .gap(px(8.0))
                .w_full()
                .max_w(px(420.0))
                .child(TextArea::new(&self.area).rows(4))
                .into_any_element(),
            3 => v_flex()
                .gap(px(8.0))
                .w_full()
                .max_w(px(360.0))
                .child(
                    Input::new(&self.password)
                        .content_type(InputContentType::Password)
                        .mask_toggle(),
                )
                .into_any_element(),
            _ => v_flex()
                .gap(px(8.0))
                .w_full()
                .max_w(px(260.0))
                .child(
                    UiSelect::new(cities)
                        .placeholder("请选择城市")
                        .selected(self.selected)
                        .on_change(move |ix, _, _, cx| {
                            selected_entity.update(cx, |this, cx| {
                                this.selected = Some(ix);
                                cx.notify();
                            });
                        }),
                )
                .into_any_element(),
        };

        variant_doc_page(
            &theme,
            "输入与选择",
            "单行、数字、多行、密码、下拉选择各有专用组件。点击页签会切换预览和对应代码。",
            selector,
            INPUT_CODES[self.variant],
            demo,
        )
    }
}

pub struct TabsPage {
    variant: usize,
    selected: usize,
    active: Option<SharedString>,
    open: [bool; 3],
}

impl_variant_state!(TabsPage);

impl TabsPage {
    pub fn new() -> Self {
        Self {
            variant: 0,
            selected: 0,
            active: Some("home".into()),
            open: [false, true, false],
        }
    }
}

impl Render for TabsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let selector = variant_selector::<Self>(
            cx,
            "docs-tabs-variants",
            &["TabBar", "Pill", "静态 Tabs", "Accordion"],
            self.variant,
        );
        let selected = self.selected;
        let active = self.active.clone();
        let open = self.open;

        let demo = match self.variant {
            0 => TabBar::new("docs-tabbar")
                .selected_index(selected)
                .on_change(cx.listener_value(|this, ix: usize, _, cx| {
                    this.selected = ix;
                    cx.notify();
                }))
                .child(Tab::new().label("预览"))
                .child(Tab::new().label("代码"))
                .child(Tab::new().label("设置"))
                .into_any_element(),
            1 => TabBar::new("docs-tabbar-pill")
                .selected_index(selected)
                .with_variant(TabVariant::Pill)
                .on_change(cx.listener_value(|this, ix: usize, _, cx| {
                    this.selected = ix;
                    cx.notify();
                }))
                .child(Tab::new().label("编辑"))
                .child(Tab::new().label("导出"))
                .into_any_element(),
            2 => Tabs::new(vec![
                TabsItem::new("home", "首页"),
                TabsItem::new("settings", "设置"),
                TabsItem::new("export", "导出").disabled(true),
            ])
            .active(active)
            .on_change(cx.listener_value(|this, id: SharedString, _, cx| {
                this.active = Some(id);
                cx.notify();
            }))
            .into_any_element(),
            _ => Accordion::new("docs-accordion")
                .multiple(true)
                .on_toggle_click(cx.listener(|this, open_ixs: &[usize], _, cx| {
                    for (ix, item_open) in this.open.iter_mut().enumerate() {
                        *item_open = open_ixs.contains(&ix);
                    }
                    cx.notify();
                }))
                .item(|item| {
                    item.open(open[0])
                        .title("第一节")
                        .child(div().p(px(12.0)).child("这里是第一节的内容"))
                })
                .item(|item| {
                    item.open(open[1])
                        .title("第二节")
                        .child(div().p(px(12.0)).child("这里是第二节的内容"))
                })
                .item(|item| {
                    item.open(open[2])
                        .title("第三节")
                        .child(div().p(px(12.0)).child("这里是第三节的内容"))
                })
                .into_any_element(),
        };

        variant_doc_page(
            &theme,
            "标签与折叠",
            "页签用 TabBar / Tabs，工具条式切换可用 Pill 变体，纵向分组用 Accordion。",
            selector,
            TABS_CODES[self.variant],
            demo,
        )
    }
}

pub struct NavigationPage {
    variant: usize,
    sidebar_selected: SharedString,
    sidebar_collapsed: bool,
    sidebar_projects_collapsed: bool,
    step: usize,
    page: usize,
}

impl_variant_state!(NavigationPage);

impl NavigationPage {
    pub fn new() -> Self {
        Self {
            variant: 0,
            sidebar_selected: "overview".into(),
            sidebar_collapsed: false,
            sidebar_projects_collapsed: false,
            step: 1,
            page: 2,
        }
    }
}

impl Render for NavigationPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let selector = variant_selector::<Self>(
            cx,
            "docs-navigation-variants",
            &["Sidebar", "Breadcrumb", "StatusBar", "Steps", "Pagination"],
            self.variant,
        );
        let sidebar_entity = cx.entity();
        let sidebar_collapse_entity = cx.entity();
        let sidebar_section_entity = cx.entity();
        let page_entity = cx.entity();
        let step_entity = cx.entity();

        let demo = match self.variant {
            0 => div()
                .h(px(280.0))
                .w_full()
                .flex()
                .border_1()
                .border_color(theme.border)
                .rounded(px(8.0))
                .overflow_hidden()
                .child(
                    Sidebar::new()
                        .collapsible(true)
                        .collapsed(self.sidebar_collapsed)
                        .item(
                            SidebarItem::new("overview", "概览")
                                .with_icon(IconName::LayoutDashboard),
                        )
                        .item(
                            SidebarItem::new("sessions", "会话")
                                .with_icon(IconName::Network)
                                .with_badge("4"),
                        )
                        .section(
                            SidebarSection::new(
                                "工作区",
                                vec![
                                    SidebarItem::new("files", "文件").with_icon(IconName::Folder),
                                    SidebarItem::new("components", "组件")
                                        .with_icon(IconName::LayoutDashboard),
                                ],
                            )
                            .collapsed(self.sidebar_projects_collapsed),
                        )
                        .item(SidebarItem::new("settings", "设置").with_icon(IconName::Settings))
                        .selected(self.sidebar_selected.clone())
                        .on_change(move |id, _, cx| {
                            sidebar_entity.update(cx, |this, cx| {
                                this.sidebar_selected = id;
                                cx.notify();
                            });
                        })
                        .on_toggle_collapsed(move |collapsed, _, cx| {
                            sidebar_collapse_entity.update(cx, |this, cx| {
                                this.sidebar_collapsed = collapsed;
                                cx.notify();
                            });
                        })
                        .on_toggle_section(move |title, collapsed, _, cx| {
                            if title.as_ref() == "工作区" {
                                sidebar_section_entity.update(cx, |this, cx| {
                                    this.sidebar_projects_collapsed = collapsed;
                                    cx.notify();
                                });
                            }
                        }),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(10.0))
                        .p(px(16.0))
                        .bg(theme.background)
                        .child(
                            div()
                                .text_lg()
                                .text_color(theme.foreground)
                                .child(format!("当前页面：{}", self.sidebar_selected)),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child("可切换条目、折叠工作区分组，或将侧栏收起为图标栏。"),
                        ),
                )
                .into_any_element(),
            1 => Breadcrumb::new(vec![
                BreadcrumbItem::new("文档"),
                BreadcrumbItem::new("导航组件"),
                BreadcrumbItem::new("Breadcrumb"),
            ])
            .into_any_element(),
            2 => div()
                .w_full()
                .max_w(px(460.0))
                .child(
                    StatusBar::new()
                        .left(vec![StatusBarItem::new("main").id("branch")])
                        .right(vec![StatusBarItem::new("Ln 42, Col 15").muted(true)]),
                )
                .into_any_element(),
            3 => v_flex()
                .gap(px(10.0))
                .child(Steps::new(
                    vec![
                        StepItem::new("选择").description("选择配置"),
                        StepItem::new("确认").description("确认信息"),
                        StepItem::new("完成").description("写入结果"),
                    ],
                    self.step,
                ))
                .child(
                    h_flex()
                        .gap(px(8.0))
                        .child(
                            Button::new("docs-step-prev")
                                .label("上一步")
                                .ghost()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.step = this.step.saturating_sub(1);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("docs-step-next")
                                .label("下一步")
                                .primary()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.step = (this.step + 1).min(2);
                                    cx.notify();
                                })),
                        ),
                )
                .into_any_element(),
            _ => v_flex()
                .gap(px(10.0))
                .child(
                    Pagination::new(self.page, 10)
                        .id("docs-pagination")
                        .on_change(move |page, window, cx| {
                            page_entity.update(cx, |this, _| {
                                this.page = page;
                            });
                            window.refresh();
                            step_entity.update(cx, |_, _| {});
                        }),
                )
                .child(hint(&theme, format!("当前第 {} 页", self.page)))
                .into_any_element(),
        };

        variant_doc_page(
            &theme,
            "导航组件",
            "应用级左导航用 Sidebar，路径用 Breadcrumb，底部状态用 StatusBar，流程和分页用 Steps / Pagination。",
            selector,
            NAVIGATION_CODES[self.variant],
            demo,
        )
    }
}

pub struct LayoutPatternsPage {
    variant: usize,
}

impl_variant_state!(LayoutPatternsPage);

impl LayoutPatternsPage {
    pub fn new() -> Self {
        Self { variant: 0 }
    }
}

fn layout_panel(theme: &Theme, title: &'static str, width: Option<Pixels>) -> AnyElement {
    let panel = v_flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .gap(px(8.0))
        .p(px(10.0))
        .bg(theme.muted)
        .border_1()
        .border_color(theme.border)
        .rounded(px(6.0))
        .child(div().text_xs().text_color(theme.foreground).child(title))
        .child(
            div()
                .flex_1()
                .min_h(px(54.0))
                .rounded(px(4.0))
                .bg(theme.background),
        );
    match width {
        Some(width) => panel.w(width).flex_none().into_any_element(),
        None => panel.into_any_element(),
    }
}

impl Render for LayoutPatternsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let is_narrow = window.viewport_size().width < px(860.0);
        let selector = variant_selector::<Self>(
            cx,
            "docs-layout-patterns",
            &["双侧栏终端", "IDE 三栏", "主从详情", "应用工作台"],
            self.variant,
        );
        let chrome = |label: &'static str, width| {
            div()
                .flex()
                .items_center()
                .justify_center()
                .when(is_narrow, |this| this.h(px(36.0)).w_full().flex_none())
                .when(!is_narrow, |this| this.h_full())
                .bg(theme.secondary)
                .border_1()
                .border_color(theme.border)
                .text_xs()
                .text_color(theme.foreground)
                .when_some(width, |this, width| this.w(width).flex_none())
                .child(label)
        };
        // 窄屏下把多栏骨架改为纵向堆叠：固定宽度的侧栏在手机上只会把主区域
        // 挤成竖排文字；堆叠后每个面板仍保留标题与占位区，语义不变。
        let narrow_panel = |title: &'static str, h: f32| {
            v_flex()
                .w_full()
                .h(px(h))
                .flex_none()
                .gap(px(4.0))
                .p(px(8.0))
                .bg(theme.muted)
                .border_1()
                .border_color(theme.border)
                .rounded(px(6.0))
                .child(div().text_xs().text_color(theme.foreground).child(title))
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .rounded(px(4.0))
                        .bg(theme.background),
                )
                .into_any_element()
        };

        let preview = if is_narrow {
            match self.variant {
                0 => v_flex()
                    .w_full()
                    .gap(px(4.0))
                    .child(narrow_panel("图标栏 / 会话列表", 48.0))
                    .child(narrow_panel("主工作区", 96.0))
                    .child(narrow_panel("属性面板", 48.0))
                    .into_any_element(),
                1 => v_flex()
                    .w_full()
                    .gap(px(4.0))
                    .child(narrow_panel("项目导航 / 文件树", 48.0))
                    .child(narrow_panel("编辑器 / 主视图", 96.0))
                    .child(narrow_panel("检查器", 48.0))
                    .into_any_element(),
                2 => v_flex()
                    .w_full()
                    .gap(px(4.0))
                    .child(narrow_panel("项目 / 会话列表", 52.0))
                    .child(narrow_panel("选中项详情", 96.0))
                    .into_any_element(),
                _ => v_flex()
                    .w_full()
                    .gap(px(4.0))
                    .child(chrome("顶部工具栏 / 全局导航", None))
                    .child(narrow_panel("主导航", 48.0))
                    .child(narrow_panel("工作区 / 卡片网格", 96.0))
                    .child(chrome("状态栏", None))
                    .into_any_element(),
            }
        } else {
            match self.variant {
                0 => h_flex()
                    .h(px(250.0))
                    .w_full()
                    .gap(px(4.0))
                    .child(chrome("图标栏", Some(px(42.0))))
                    .child(layout_panel(&theme, "会话列表", Some(px(150.0))))
                    .child(layout_panel(&theme, "主工作区", None))
                    .child(layout_panel(&theme, "属性面板", Some(px(130.0))))
                    .into_any_element(),
                1 => h_flex()
                    .h(px(250.0))
                    .w_full()
                    .gap(px(4.0))
                    .child(layout_panel(&theme, "项目导航", Some(px(150.0))))
                    .child(layout_panel(&theme, "文件树", Some(px(170.0))))
                    .child(layout_panel(&theme, "编辑器 / 主视图", None))
                    .child(layout_panel(&theme, "检查器", Some(px(150.0))))
                    .into_any_element(),
                2 => h_flex()
                    .h(px(250.0))
                    .w_full()
                    .gap(px(4.0))
                    .child(layout_panel(&theme, "项目 / 会话列表", Some(px(220.0))))
                    .child(layout_panel(&theme, "选中项详情", None))
                    .into_any_element(),
                _ => v_flex()
                    .h(px(250.0))
                    .w_full()
                    .gap(px(4.0))
                    .child(chrome("顶部工具栏 / 全局导航", None))
                    .child(
                        h_flex()
                            .flex_1()
                            .gap(px(4.0))
                            .child(layout_panel(&theme, "主导航", Some(px(150.0))))
                            .child(layout_panel(&theme, "工作区 / 卡片网格", None)),
                    )
                    .child(chrome("状态栏", None))
                    .into_any_element(),
            }
        };

        variant_doc_page(
            &theme,
            "常用界面布局",
            "按应用类型选择骨架：终端常用双侧栏，IDE 常用三栏，数据管理常用主从详情，业务应用常用导航加工作台。面板可由 Sidebar、TaskPane、SplitPane 等组件组合。",
            selector,
            LAYOUT_CODES[self.variant],
            preview,
        )
    }
}

pub struct DialogPage {
    variant: usize,
}

impl_variant_state!(DialogPage);

impl DialogPage {
    pub fn new() -> Self {
        Self { variant: 0 }
    }
}

impl Render for DialogPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let selector =
            variant_selector::<Self>(cx, "docs-dialog-variants", &["基础", "确认"], self.variant);
        let app = &mut **cx;
        let demo = if self.variant == 0 {
            Dialog::new(app)
                .trigger(
                    Button::new("docs-dialog-trigger")
                        .label("打开对话框")
                        .primary(),
                )
                .title("示例对话框")
                .content(|content, _, _| {
                    content.child(div().child("这是对话框的内容区域，可以放表单、说明或确认信息。"))
                })
                .footer(
                    h_flex()
                        .gap(px(8.0))
                        .child(Button::new("docs-dialog-cancel").label("取消").ghost())
                        .child(Button::new("docs-dialog-ok").label("确定").primary()),
                )
                .into_any_element()
        } else {
            Dialog::new(app)
                .trigger(
                    Button::new("docs-alert-dialog-trigger")
                        .label("删除项目")
                        .danger(),
                )
                .title("删除确认")
                .content(|content, _, _| {
                    content.child(div().child("删除后无法恢复，请确认是否继续。"))
                })
                .on_ok(|_, _, _| true)
                .on_cancel(|_, _, _| true)
                .into_any_element()
        };

        variant_doc_page(
            &theme,
            "对话框 Dialog",
            "普通信息用基础对话框，危险确认用危险触发按钮。Dialog 由触发器和内容区组成。",
            selector,
            DIALOG_CODES[self.variant],
            demo,
        )
    }
}

pub struct ListsPage {
    variant: usize,
}

impl_variant_state!(ListsPage);

impl ListsPage {
    pub fn new(_window: &mut Window, _cx: &mut Context<Self>) -> Self {
        Self { variant: 0 }
    }
}

impl Render for ListsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let selector = variant_selector::<Self>(
            cx,
            "docs-list-variants",
            &["List", "VirtualList"],
            self.variant,
        );
        let demo = if self.variant == 0 {
            let state = ListState::new(60, rgpui::ListAlignment::Top, px(8.0));
            v_flex()
                .w_full()
                .max_w(px(420.0))
                .h(px(240.0))
                .child(
                    rgpui::list(state, |ix, _, _| {
                        div()
                            .id(rgpui::ElementId::Name(format!("docs-list-{ix}").into()))
                            .h(px(30.0))
                            .flex()
                            .items_center()
                            .px(px(12.0))
                            .child(format!("列表项 {ix}"))
                            .into_any_element()
                    })
                    .w_full()
                    .h_full(),
                )
                .into_any_element()
        } else {
            let sizes = std::rc::Rc::new(vec![rgpui::size(px(420.0), px(32.0)); 2000]);
            v_flex()
                .w_full()
                .max_w(px(420.0))
                .h(px(240.0))
                .child(rgpui::v_virtual_list(
                    cx.entity(),
                    "docs-virtual-list",
                    sizes,
                    |_, range, _, _| {
                        range
                            .map(|ix| {
                                div()
                                    .id(rgpui::ElementId::Name(format!("docs-vlist-{ix}").into()))
                                    .h(px(32.0))
                                    .flex()
                                    .items_center()
                                    .px(px(12.0))
                                    .child(format!("虚拟列表项 {ix}"))
                                    .into_any_element()
                            })
                            .collect()
                    },
                ))
                .into_any_element()
        };
        let _ = window;

        variant_doc_page(
            &theme,
            "列表与虚拟列表",
            "短列表用 List，大量等高行用 VirtualList。虚拟列表只渲染可视区域。",
            selector,
            LIST_CODES[self.variant],
            demo,
        )
    }
}

pub struct OverlayPage {
    variant: usize,
}

impl_variant_state!(OverlayPage);

impl OverlayPage {
    pub fn new() -> Self {
        Self { variant: 0 }
    }
}

impl Render for OverlayPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let selector = variant_selector::<Self>(
            cx,
            "docs-overlay-variants",
            &["Tooltip", "Popover"],
            self.variant,
        );
        let demo = if self.variant == 0 {
            h_flex()
                .gap(px(10.0))
                .child(
                    Button::new("docs-tooltip-button")
                        .label("悬停我")
                        .tooltip("Tooltip 是内置组件"),
                )
                .child(
                    Button::new("docs-tooltip-question")
                        .label("这是什么？")
                        .tooltip("不需要自己拼接绝对定位层"),
                )
                .into_any_element()
        } else {
            Popover::new("docs-popover")
                .trigger(Button::new("docs-popover-trigger").label("打开 Popover"))
                .content(|_, _, _| {
                    v_flex()
                        .gap(px(8.0))
                        .p(px(12.0))
                        .child(div().text_size(px(14.0)).child("Popover 内容"))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .child("可放菜单、表单或任意组件。"),
                        )
                })
                .into_any_element()
        };

        variant_doc_page(
            &theme,
            "浮层提示",
            "简短说明用 Tooltip，需要承载交互内容用 Popover。两者都不要自己用绝对定位 div 手搓。",
            selector,
            OVERLAY_CODES[self.variant],
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// 参考
// ---------------------------------------------------------------------------

pub struct CatalogPage;

impl Render for CatalogPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let demo = v_flex()
            .gap(px(12.0))
            .child(catalog_group(
                &theme,
                "基础",
                "Button / Checkbox / Radio / RadioGroup / Switch / Slider / Spinner / Skeleton",
            ))
            .child(catalog_group(
                &theme,
                "状态与容器",
                "Badge / Tag / Avatar / Card / Alert / Separator / Kbd / Skeleton",
            ))
            .child(catalog_group(
                &theme,
                "输入与表单",
                "Input / TextArea / NumberInput / PasswordInput / Select / Combobox / OtpInput / TagInput / HotkeyInput / DatePicker / ColorPicker / SearchPanel",
            ))
            .child(catalog_group(
                &theme,
                "导航",
                "Sidebar / TabBar / Tabs / Accordion / Breadcrumb / StatusBar / Steps / Pagination",
            ))
            .child(catalog_group(
                &theme,
                "浮层与反馈",
                "Tooltip / Popover / Dialog / Toast / Notification / Drawer / BottomSheet",
            ))
            .child(catalog_group(
                &theme,
                "列表与数据",
                "List / VirtualList / Table / DataTable / Spreadsheet / DiffView / Timeline / DescriptionList",
            ))
            .child(catalog_group(
                &theme,
                "扩展",
                "Charts / QRCode / Markdown / Mermaid / CommandPalette / ImageViewer / SplitPane / EmptyState",
            ))
            .into_any_element();

        doc_page(
            &theme,
            "组件索引",
            "这张索引按「你想做什么」分组。写 UI 前先扫一眼，能避免用 div 或 Button 手搓已有组件。",
            CATALOG_CODE,
            demo,
        )
    }
}

fn catalog_group(theme: &Theme, title: &'static str, items: &'static str) -> AnyElement {
    v_flex()
        .gap(px(4.0))
        .child(
            div()
                .text_size(px(12.0))
                .text_color(theme.muted_foreground)
                .child(title),
        )
        .child(div().text_size(px(13.0)).child(items))
        .into_any_element()
}

// ---------------------------------------------------------------------------
// 代码片段
// ---------------------------------------------------------------------------

const OVERVIEW_CODE: &str = r#"// 文档站本身就是一个 rgpui 应用
let app = rgpui_platform::single_threaded_web();
app.run_embedded(|cx| {
    rgpui::theme::init(cx);
    cx.open_window(options, |window, cx| {
        cx.new(|cx| DocsApp::new(window, cx))
    });
});"#;

const GETTING_STARTED_CODE: &str = r#"rustup target add wasm32-unknown-unknown --toolchain nightly
cargo install trunk
cd docs/rgpui-docs
trunk serve"#;

const BUTTON_CODES: &[&str] = &[
    r#"Button::new("save").label("保存").primary();"#,
    r#"Button::new("secondary").label("次要").secondary();
Button::new("outline").label("描边").outline();"#,
    r#"Button::new("ghost").label("幽灵").ghost();
Button::new("link").label("链接").link();"#,
    r#"Button::new("delete").label("删除").danger();
Button::new("warn").label("警告").warning();"#,
    r#"Button::new("search").icon(IconName::Search).label("搜索");"#,
    r#"Button::new("loading").label("加载中").loading(true);
Button::new("disabled").label("禁用").disabled(true);
Button::new("tip").label("悬停提示").tooltip("说明文本");"#,
];

const SELECTION_CODES: &[&str] = &[
    r#"Checkbox::new("notify")
    .label("接收更新通知")
    .checked(self.check)
    .on_change(...);"#,
    r#"Switch::new("live")
    .label("实时预览")
    .checked(self.live)
    .on_change(...);"#,
    r#"RadioGroup::horizontal("density")
    .child(Radio::new("comfortable").label("舒适"))
    .child(Radio::new("compact").label("紧凑"))
    .selected_index(self.density);"#,
];

const SLIDER_CODES: &[&str] = &[
    r#"let state = cx.new(|_| {
    SliderState::new().min(0.0).max(100.0).step(1.0)
});
Slider::new(&state).horizontal();"#,
    r#"Slider::new(&state).vertical();"#,
];

const LOADING_CODES: &[&str] = &[
    r#"Spinner::new();
Spinner::new().small();
Spinner::new().large();"#,
    r#"Skeleton::new();
Skeleton::new().h(px(16.0)).w(px(220.0));"#,
    r#"Tag::primary().child("Primary");
Tag::success().child("Success");
Tag::warning().child("Warning");"#,
];

const BADGE_AVATAR_CODES: &[&str] = &[
    r#"Badge::new().count(3);
Badge::new().count(128).max(99);
Badge::new().dot();"#,
    r#"Avatar::new("R").size(px(36.0)).status(AvatarStatus::Online);"#,
    r#"Kbd::new(keystroke).outline();
Separator::horizontal().label("或");
Separator::horizontal_dashed();"#,
];

const CARD_ALERT_CODES: &[&str] = &[
    r#"Card::new().title("卡片标题").child("卡片内容");"#,
    r#"Alert::new("信息提示").body("说明文本").variant(AlertVariant::Info);"#,
    r#"Alert::new("成功提示").body("保存成功").variant(AlertVariant::Success);"#,
    r#"Alert::new("警告提示").body("请确认").variant(AlertVariant::Warning);"#,
    r#"Alert::new("错误提示").body("操作失败").variant(AlertVariant::Danger);"#,
];

const INPUT_CODES: &[&str] = &[
    r#"let state = cx.new(|cx| InputState::new(window, cx));
Input::new(&state).cleanable(true);"#,
    r#"let state = cx.new(|cx| InputState::new(window, cx));
NumberInput::new(&state);"#,
    r#"let state = cx.new(|cx| {
    InputState::new(window, cx).multi_line(true)
});
TextArea::new(&state).rows(4);"#,
    r#"Input::new(&password_state)
    .content_type(InputContentType::Password)
    .mask_toggle();"#,
    r#"Select::new(cities)
    .placeholder("请选择")
    .selected(self.selected)
    .on_change(...);"#,
];

const TABS_CODES: &[&str] = &[
    r#"TabBar::new("tabs")
    .selected_index(self.selected)
    .child(Tab::new().label("预览"))
    .child(Tab::new().label("代码"));"#,
    r#"TabBar::new("tabs")
    .with_variant(TabVariant::Pill)
    .selected_index(self.selected);"#,
    r#"Tabs::new(vec![TabsItem::new("home", "首页")])
    .active(self.active)
    .on_change(...);"#,
    r#"Accordion::new("faq")
    .multiple(true)
    .item(|item| item.title("第一节").child(...));"#,
];

const NAVIGATION_CODES: &[&str] = &[
    r#"Sidebar::new()
    .collapsible(true)
    .collapsed(collapsed)
    .item(SidebarItem::new("overview", "概览")
        .with_icon(IconName::LayoutDashboard))
    .section(SidebarSection::new("工作区", vec![
        SidebarItem::new("files", "文件").with_icon(IconName::Folder),
        SidebarItem::new("components", "组件")
            .with_icon(IconName::LayoutDashboard),
    ]).collapsed(projects_collapsed))
    .selected(selected_id)
    .on_change(|id, _, cx| { /* 更新选中项 */ })
    .on_toggle_collapsed(|collapsed, _, cx| { /* 保存折叠状态 */ })
    .on_toggle_section(|title, collapsed, _, cx| { /* 保存分组状态 */ });"#,
    r#"Breadcrumb::new(vec![
    BreadcrumbItem::new("文档"),
    BreadcrumbItem::new("导航组件"),
]);"#,
    r#"StatusBar::new()
    .left(vec![StatusBarItem::new("main")])
    .right(vec![StatusBarItem::new("Ln 42, Col 15").muted(true)]);"#,
    r#"Steps::new(vec![
    StepItem::new("选择"),
    StepItem::new("确认"),
    StepItem::new("完成"),
], current);"#,
    r#"Pagination::new(current, total).on_change(|page, window, cx| {
    // 更新当前页并 window.refresh()
});"#,
];

const LAYOUT_CODES: &[&str] = &[
    r#"// 终端 / 会话管理器：图标导航 + 会话列表 + 工作区 + 属性面板
h_flex()
    .child(Sidebar::new().items(nav_items))
    .child(session_list)
    .child(main_terminal.flex_1())
    .child(TaskPane::new(&properties).title("属性"));"#,
    r#"// IDE：项目导航 + 文件树 + 编辑区 + 检查器
h_flex()
    .child(Sidebar::new().items(project_nav))
    .child(file_tree)
    .child(editor.flex_1())
    .child(TaskPane::new(&inspector).title("检查器"));"#,
    r#"// 主从详情：左侧选择对象，右侧显示详情
h_flex()
    .child(master_list.w(px(240.0)))
    .child(detail_view.flex_1());"#,
    r#"// 应用工作台：顶部工具栏 + 左导航 + 主工作区 + 状态栏
v_flex()
    .child(top_toolbar)
    .child(h_flex()
        .child(Sidebar::new().items(app_nav))
        .child(workspace.flex_1()))
    .child(status_bar);"#,
];

const DIALOG_CODES: &[&str] = &[
    r#"Dialog::new(app)
    .trigger(Button::new("open").label("打开对话框"))
    .title("示例对话框")
    .content(|content, _, _| content.child("内容"));"#,
    r#"Dialog::new(app)
    .trigger(Button::new("delete").label("删除").danger())
    .title("删除确认")
    .content(|content, _, _| content.child("删除后无法恢复"))
    .on_ok(|_, _, _| true);"#,
];

const LIST_CODES: &[&str] = &[
    r#"let state = ListState::new(60, ListAlignment::Top, px(8.0));
list(state, |ix, _, _| {
    div().h(px(30.0)).child(format!("列表项 {ix}"))
});"#,
    r#"let sizes = Rc::new(vec![size(px(420.0), px(32.0)); 2000]);
v_virtual_list(cx.entity(), "docs-virtual-list", sizes, |_, range, _, _| {
    range.map(|ix| render_item(ix)).collect()
});"#,
];

const OVERLAY_CODES: &[&str] = &[
    r#"Button::new("tip").label("悬停我").tooltip("说明文本");"#,
    r#"Popover::new("popover")
    .trigger(Button::new("open").label("打开"))
    .content(|_, _, _| div().child("Popover 内容"));"#,
];

const CATALOG_CODE: &str = r#"// 先查组件，再写 UI
// 开关 -> Switch
// 页签 -> TabBar / Tabs
// 左导航 -> Sidebar
// 底部状态 -> StatusBar
// 长列表 -> VirtualList
// 浮层 -> Tooltip / Popover"#;
