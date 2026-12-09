//! 常用功能页：不按组件名，而按「日常要做的那件事」组织。
//!
//! 主题、快捷键、通知、配置持久化、剪贴板、命令面板、手势都是应用里反复用到的能力，
//! 这里给出可直接复制的最小用法，并尽量配一个可交互预览。

use rgpui::components::{
    Clipboard, Command, NotificationBell, NotificationCenter, NotificationCenterState,
    NotificationItem, NotificationVariant,
};
use rgpui::config_store::ConfigStore;
use rgpui::input_ui::{Input, InputState};
use rgpui::mouse_gestures::GestureDetector;
use rgpui::prelude::*;
use rgpui::{
    Action, Button, ButtonVariants, Context, Entity, FocusHandle, Focusable, Icon, IconName,
    KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Render, Switch, Theme,
    ThemeMode, Window, div, h_flex, px, v_flex,
};
use serde::{Deserialize, Serialize};

use super::pages::doc_page;

// ---------------------------------------------------------------------------
// 主题切换
// ---------------------------------------------------------------------------

pub(super) struct ThemePage;

impl Render for ThemePage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let next = if theme.is_dark() {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };
        let swatches = [
            ("primary", theme.primary),
            ("background", theme.background),
            ("foreground", theme.foreground),
            ("muted", theme.muted),
            ("border", theme.border),
        ];
        let mut grid = h_flex().gap(px(10.0)).flex_wrap();
        for (label, color) in swatches {
            grid = grid.child(
                v_flex()
                    .w(px(96.0))
                    .gap(px(5.0))
                    .child(
                        div()
                            .h(px(38.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(theme.border)
                            .bg(color),
                    )
                    .child(div().text_size(px(11.0)).child(label)),
            );
        }
        let demo = v_flex()
            .gap(px(14.0))
            .child(
                Button::new("docs-feature-theme")
                    .label(format!(
                        "切换到{}",
                        if theme.is_dark() { "浅色" } else { "深色" }
                    ))
                    .primary()
                    .on_click(cx.listener(move |_, _, window, cx| {
                        Theme::change(next, Some(window), cx);
                    })),
            )
            .child(grid)
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.muted_foreground)
                    .child("组件都从 cx.theme() 取色，切换 ThemeMode 后整页一起变化。"),
            )
            .into_any_element();

        doc_page(
            &theme,
            "主题切换 Theme",
            "亮/暗模式用 Theme::change；自定义颜色读 cx.theme() 的字段与 tokens，不要在组件里写死颜色。",
            THEME_CODE,
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// 快捷键与动作
// ---------------------------------------------------------------------------

#[derive(Action, PartialEq, Eq, Clone, Copy)]
struct DocsShortcut;

pub(super) struct ShortcutPage {
    hits: usize,
    focus: FocusHandle,
}

impl ShortcutPage {
    pub(super) fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.bind_keys([KeyBinding::new("cmd-k", DocsShortcut, None)]);
        Self {
            hits: 0,
            focus: cx.focus_handle(),
        }
    }
}

impl Focusable for ShortcutPage {
    fn focus_handle(&self, _cx: &rgpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ShortcutPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let hits = self.hits;
        let panel = v_flex()
            .gap(px(12.0))
            .child(
                h_flex()
                    .gap(px(10.0))
                    .items_center()
                    .child(
                        Button::new("docs-feature-shortcut")
                            .label("模拟触发动作")
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.dispatch_action(&DocsShortcut);
                            })),
                    )
                    .child(Icon::new(IconName::Search).small())
                    .child(div().text_size(px(13.0)).child("快捷键：Cmd/Ctrl + K")),
            )
            .child(
                div()
                    .text_size(px(15.0))
                    .child(format!("动作触发次数：{hits}")),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.muted_foreground)
                    .child("点击这块区域获取焦点，然后用 Cmd/Ctrl+K 验证；浏览器中可能被占用。"),
            );
        let demo = div()
            .id("docs-shortcut-root")
            .track_focus(&self.focus)
            .key_context("DocsShortcut")
            .on_click(cx.listener(|_, _, window, cx| cx.focus_self(window)))
            .on_action(
                cx.listener(|this: &mut ShortcutPage, _: &DocsShortcut, _, cx| {
                    this.hits += 1;
                    cx.notify();
                }),
            )
            .child(panel)
            .into_any_element();

        doc_page(
            &theme,
            "快捷键与动作 Keymap",
            "快捷键不直接调函数：定义 Action → bind_keys 绑定 → 视图用 on_action 监听，按钮也能 dispatch 同一个 Action。",
            SHORTCUT_CODE,
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// 通知中心
// ---------------------------------------------------------------------------

pub(super) struct NotificationPage {
    state: Entity<NotificationCenterState>,
}

impl NotificationPage {
    pub(super) fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.new(NotificationCenterState::new);
        state.update(cx, |state, cx| {
            state.add(
                NotificationItem::new("docs-n1", "构建完成")
                    .message("全部页面编译通过")
                    .timestamp("刚刚")
                    .variant(NotificationVariant::Success),
                cx,
            );
            state.add(
                NotificationItem::new("docs-n2", "配置已同步")
                    .message("主题与布局已写入本地")
                    .timestamp("2 分钟前")
                    .variant(NotificationVariant::Info)
                    .read(true),
                cx,
            );
        });
        Self { state }
    }
}

impl Render for NotificationPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = self.state.clone();
        let unread = self.state.read_with(cx, |state, _| state.unread_count());
        let demo = v_flex()
            .gap(px(12.0))
            .child(
                h_flex()
                    .gap(px(12.0))
                    .items_center()
                    .child(NotificationBell::new(self.state.clone()).id("docs-feature-bell"))
                    .child(
                        Button::new("docs-feature-notify")
                            .label("添加一条通知")
                            .on_click(cx.listener(move |_, _, _, cx| {
                                state.update(cx, |state, cx| {
                                    state.add(
                                        NotificationItem::new(
                                            format!("docs-notify-{}", state.notifications().len()),
                                            "新消息",
                                        )
                                        .message("由文档页的按钮触发")
                                        .variant(NotificationVariant::Warning),
                                        cx,
                                    );
                                });
                            })),
                    )
                    .child(div().text_size(px(13.0)).child(format!("未读：{unread}"))),
            )
            .child(
                div()
                    .w_full()
                    .max_w(px(520.0))
                    .h(px(220.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        NotificationCenter::new(self.state.clone())
                            .max_visible(4)
                            .show_timestamps(true)
                            .p(px(8.0)),
                    ),
            )
            .into_any_element();

        doc_page(
            &theme,
            "通知中心 Notification",
            "应用内消息用 NotificationCenterState 管理；轻量吐司用 Toast，系统级提示用 menu::Notification。",
            NOTIFICATION_CODE,
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// 配置持久化
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Default, Clone)]
struct DemoConfig {
    nickname: String,
    compact: bool,
}

pub(super) struct ConfigPage {
    store: ConfigStore,
    config: DemoConfig,
    input: Entity<InputState>,
    status: String,
}

impl ConfigPage {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // 文档站写入系统临时目录，避免污染真实应用配置。
        // WASM 下 std::env::temp_dir() 会 panic（no filesystem on this platform），
        // 用相对路径占位：load/save 会失败并显示错误，但页面能正常渲染。
        #[cfg(target_family = "wasm")]
        let config_path = std::path::PathBuf::from("rgpui-docs-demo.json");
        #[cfg(not(target_family = "wasm"))]
        let config_path = std::env::temp_dir().join("rgpui-docs-demo.json");
        let mut store = ConfigStore::with_path(config_path);
        let config = store.load::<DemoConfig>().unwrap_or_default();
        let path = store.config_file().display().to_string();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("输入昵称"));
        input.update(cx, |input, cx| {
            input.set_value(config.nickname.clone(), window, cx);
        });
        Self {
            store,
            config,
            input,
            status: format!("配置文件：{path}"),
        }
    }
}

impl Render for ConfigPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let compact = self.config.compact;
        let state = self.input.clone();
        let status = self.status.clone();
        let demo = v_flex()
            .gap(px(12.0))
            .w_full()
            .max_w(px(420.0))
            .child(Input::new(&self.input))
            .child(
                Switch::new("docs-feature-compact")
                    .label("紧凑模式")
                    .checked(compact)
                    .on_change(
                        cx.listener_value(|this: &mut ConfigPage, checked: bool, _, cx| {
                            this.config.compact = checked;
                            this.save(cx);
                        }),
                    ),
            )
            .child(
                Button::new("docs-feature-save")
                    .label("保存到本地")
                    .primary()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let nickname = state.read(cx).text().to_string();
                        this.config.nickname = nickname;
                        this.save(cx);
                    })),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.muted_foreground)
                    .child(status),
            )
            .into_any_element();

        doc_page(
            &theme,
            "配置持久化 ConfigStore",
            "设置项用 ConfigStore 的 load/save，配置类型是 serde 结构体；on_change 可以在写入后同步其它视图。",
            CONFIG_CODE,
            demo,
        )
    }
}

impl ConfigPage {
    fn save(&mut self, cx: &mut Context<Self>) {
        let path = self.store.config_file().display().to_string();
        self.status = match self.store.save(&self.config) {
            Ok(()) => format!("已保存：{path}"),
            Err(error) => format!("保存失败：{error}"),
        };
        cx.notify();
    }
}

// ---------------------------------------------------------------------------
// 剪贴板
// ---------------------------------------------------------------------------

pub(super) struct ClipboardPage;

impl Render for ClipboardPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let code = "Switch::new(\"live\").checked(true)";
        let demo = v_flex()
            .gap(px(10.0))
            .child(
                h_flex()
                    .gap(px(10.0))
                    .items_center()
                    .child(
                        div()
                            .px(px(12.0))
                            .py(px(8.0))
                            .rounded(px(6.0))
                            .bg(theme.muted)
                            .font_family(theme.mono_font_family.clone())
                            .child(code),
                    )
                    .child(
                        Clipboard::new("docs-feature-copy")
                            .value(code)
                            .tooltip("复制代码")
                            .aria_label("复制代码"),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.muted_foreground)
                    .child("点击图标写入系统剪贴板，成功后短暂显示对勾；文档站所有代码块都用它。"),
            )
            .into_any_element();

        doc_page(
            &theme,
            "一键复制 Clipboard",
            "复制按钮用 components::Clipboard；value 固定时用 .value()，运行时计算用 .value_fn()。",
            CLIPBOARD_CODE,
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// 命令面板
// ---------------------------------------------------------------------------

pub(super) struct CommandPage;

impl Render for CommandPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let commands = [
            Command::new("docs.new", "新建文档")
                .description("创建一个空白文档")
                .shortcut("Cmd-N"),
            Command::new("docs.search", "搜索组件")
                .description("按名称或意图查找组件")
                .shortcut("Cmd-P"),
            Command::new("docs.theme", "切换主题")
                .description("在亮色与暗色之间切换")
                .shortcut("Cmd-Shift-L"),
        ];
        let mut list = v_flex().gap(px(4.0)).w_full().max_w(px(460.0));
        for command in commands {
            list = list.child(
                h_flex()
                    .gap(px(10.0))
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(6.0))
                    .bg(theme.muted)
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(13.0))
                            .child(command.name.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.muted_foreground)
                            .child(command.shortcut.clone().unwrap_or_default()),
                    ),
            );
        }
        let demo = v_flex()
            .gap(px(10.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.muted_foreground)
                    .child("下面是命令条目的数据形态；完整面板由 CommandPalette 承载并负责搜索、排序与键盘导航。"),
            )
            .child(list)
            .into_any_element();

        doc_page(
            &theme,
            "命令面板 Command",
            "命令条目用 Command（名称/描述/图标/快捷键/on_select），面板用 CommandPalette 承载；搜索面板另见 SearchPanel。",
            COMMAND_CODE,
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// 手势识别
// ---------------------------------------------------------------------------

pub(super) struct GesturePage {
    detector: GestureDetector,
    log: String,
}

impl GesturePage {
    pub(super) fn new() -> Self {
        Self {
            detector: GestureDetector::new(),
            log: "按下、移动或抬起来看手势事件".to_string(),
        }
    }
}

impl Render for GesturePage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let log = self.log.clone();
        let demo = v_flex()
            .gap(px(10.0))
            .child(
                div()
                    .id("docs-gesture-area")
                    .h(px(160.0))
                    .w_full()
                    .max_w(px(460.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.muted)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this: &mut GesturePage, event: &MouseDownEvent, _, cx| {
                            let events = this.detector.on_mouse_down(event.position);
                            this.log = format!("{events:?}");
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(
                        |this: &mut GesturePage, event: &MouseMoveEvent, _, cx| {
                            let events = this.detector.on_mouse_move(event.position);
                            if !events.is_empty() {
                                this.log = format!("{events:?}");
                                cx.notify();
                            }
                        },
                    ))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this: &mut GesturePage, event: &MouseUpEvent, _, cx| {
                            let events = this.detector.on_mouse_up(event.position);
                            this.log = format!("{events:?}");
                            cx.notify();
                        }),
                    )
                    .child("在这里点击或拖动"),
            )
            .child(div().text_size(px(12.0)).child(log))
            .into_any_element();

        doc_page(
            &theme,
            "手势识别 Gesture",
            "轻点、双击、长按、滑动、拖动交给 GestureDetector 状态机，别在视图里自己记按下时间和位移。",
            GESTURE_CODE,
            demo,
        )
    }
}

// ---------------------------------------------------------------------------
// 可复制代码片段
// ---------------------------------------------------------------------------

const THEME_CODE: &str = r#"use rgpui::{Theme, ThemeMode};

// 亮暗切换（window 可为 Some(window)，用于刷新窗口）
Theme::change(ThemeMode::Dark, Some(window), cx);

// 组件颜色统一从主题取
let primary = cx.theme().primary;
let bg = cx.theme().background;"#;

const SHORTCUT_CODE: &str = r#"use rgpui::{Action, KeyBinding};

#[derive(Action, PartialEq, Eq, Clone, Copy)]
struct DocsShortcut;

// 构造页面时注册一次键绑定
cx.bind_keys([KeyBinding::new("cmd-k", DocsShortcut, None)]);

// 监听放在 render 的元素上，别在构造函数里调 cx.on_action：
div()
    .id("shortcut-root")
    .track_focus(&self.focus)
    .on_action(cx.listener(|this: &mut MyView, _: &DocsShortcut, _, cx| {
        this.hits += 1;
        cx.notify();
    }))

// 按钮也能派发同一个动作
cx.dispatch_action(&DocsShortcut);"#;

const NOTIFICATION_CODE: &str = r#"use rgpui::components::{
    NotificationBell, NotificationCenter, NotificationCenterState,
    NotificationItem, NotificationVariant,
};

let state = cx.new(NotificationCenterState::new);
state.update(cx, |state, cx| {
    state.add(
        NotificationItem::new("build", "构建完成")
            .message("全部页面编译通过")
            .variant(NotificationVariant::Success),
        cx,
    );
});

NotificationBell::new(state.clone());
NotificationCenter::new(state).max_visible(4)"#;

const CONFIG_CODE: &str = r#"use rgpui::config_store::ConfigStore;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Default, Clone)]
struct Settings {
    nickname: String,
    compact: bool,
}

let mut store = ConfigStore::new("my-app");
let settings: Settings = store.load().unwrap_or_default();

store.save(&settings)?;
let path = store.config_file().display().to_string();"#;

const CLIPBOARD_CODE: &str = r#"use rgpui::components::Clipboard;

Clipboard::new("copy-snippet")
    .value("Switch::new(\"live\").checked(true)")
    .tooltip("复制代码")
    .aria_label("复制代码")

// 值要运行时计算时用 .value_fn(|window, cx| ...)"#;

const COMMAND_CODE: &str = r#"use rgpui::components::{Command, CommandPalette};

let commands = vec![
    Command::new("docs.new", "新建文档")
        .description("创建一个空白文档")
        .shortcut("Cmd-N")
        .icon(IconName::File)
        .on_select(|_, cx| { /* 执行命令 */ }),
];

let palette = cx.new(|cx| CommandPalette::new(window, cx, commands));
// 在需要的地方渲染 palette；CommandPalette 自带搜索、排序和键盘导航。"#;

const GESTURE_CODE: &str = r#"use rgpui::mouse_gestures::GestureDetector;

let mut detector = GestureDetector::new();
// 在元素的鼠标事件里把位置交给同一份状态机：
let events = detector.on_mouse_down(event.position);
let events = detector.on_mouse_move(event.position);
let events = detector.on_mouse_up(event.position);
// events: Vec<GestureEvent>，包含 Tap / LongPress / Swipe / Pan 等。"#;
