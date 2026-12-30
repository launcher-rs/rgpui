//! TUI 控件对齐实验室：集中验证按钮、菜单栏、子菜单与提示弹窗的
//! 悬停/激活高亮是否按字符格对齐、文字是否居中、是否覆盖相邻控件。
//!
//! 运行：
//!   RGPUI_TUI_MODE=text cargo run -p tui_widgets_lab
//!   RGPUI_TUI_MODE=sixel-hybrid cargo run -p tui_widgets_lab
//!
//! 交互：点击「文件」展开菜单并悬停各项；把鼠标移到按钮上观察高亮；
//! 点击「打开弹窗」查看默认提示弹窗的「取消 / 确定」按钮。

use rgpui::prelude::FluentBuilder as _;
use rgpui::*;

struct Lab {
    menu_popup: Option<Entity<PopupMenu>>,
    menu_open: Option<usize>,
    status: SharedString,
    _dismiss_subscription: Option<Subscription>,
}

impl Lab {
    fn new(_window: &mut Window, _cx: &mut Context<Self>) -> Self {
        Self {
            menu_popup: None,
            menu_open: None,
            status: "把鼠标移到按钮或菜单项上观察高亮".into(),
            _dismiss_subscription: None,
        }
    }

    fn close_menu(&mut self, cx: &mut Context<Self>) {
        self.menu_popup = None;
        self.menu_open = None;
        self._dismiss_subscription = None;
        cx.notify();
    }

    fn open_menu(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu_open == Some(index) {
            self.close_menu(cx);
            return;
        }
        self.menu_popup = None;
        self._dismiss_subscription = None;
        let status = self.status.clone();
        let popup = PopupMenu::build(window, cx, move |menu, window, cx| {
            let menu = menu
                .item(PopupMenuItem::new("新建文档").on_click(move |_, _, _| {
                    eprintln!("clicked 新建文档");
                }))
                .item(PopupMenuItem::new("新建窗口"))
                .item(PopupMenuItem::new("打开文件"))
                .separator()
                .submenu("导出", window, cx, |menu, _window, _cx| {
                    menu.item(PopupMenuItem::new("HTML"))
                        .item(PopupMenuItem::new("PDF"))
                        .item(PopupMenuItem::new("Word（DOCX）"))
                        .item(PopupMenuItem::new("EPUB 电子书"))
                })
                .separator()
                .item(PopupMenuItem::new("退出"));
            let _ = (status, cx);
            menu
        });
        self._dismiss_subscription = Some(cx.subscribe_in(
            &popup,
            window,
            |this, _: &Entity<PopupMenu>, _: &DismissEvent, _window, cx| {
                this.close_menu(cx);
            },
        ));
        popup.focus_handle(cx).focus(window, cx);
        self.menu_popup = Some(popup);
        self.menu_open = Some(index);
        cx.notify();
    }
}

impl Render for Lab {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let cell_h = crate::tui_cell_size()
            .map(|(_, h)| h as f32)
            .unwrap_or(21.0);

        let menu_bar = h_flex()
            .h(px(cell_h))
            .items_center()
            .gap_2()
            .child(
                div()
                    .id("lab-menu-file")
                    .h(px(cell_h))
                    .px_1()
                    .flex()
                    .items_center()
                    .hover(|this| this.bg(theme.accent))
                    .when(self.menu_open == Some(0), |this| this.bg(theme.accent))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_menu(0, window, cx);
                        }),
                    )
                    .child("文件"),
            )
            .child(
                div()
                    .id("lab-menu-edit")
                    .h(px(cell_h))
                    .px_1()
                    .flex()
                    .items_center()
                    .hover(|this| this.bg(theme.accent))
                    .when(self.menu_open == Some(1), |this| this.bg(theme.accent))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_menu(1, window, cx);
                        }),
                    )
                    .child("编辑"),
            );

        let menu_layer = self.menu_popup.clone().map(|popup| {
            deferred(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .snap_to_window_with_margin(px(8.0))
                    .child(div().size_full().occlude().top(px(cell_h)).child(popup)),
            )
        });

        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(menu_bar)
            .child(
                h_flex()
                    .gap_2()
                    .p_1()
                    .child(
                        Button::new("lab-primary")
                            .with_variant(ButtonVariant::Primary)
                            .child("确定"),
                    )
                    .child(
                        Button::new("lab-secondary")
                            .with_variant(ButtonVariant::Secondary)
                            .child("取消"),
                    )
                    .child(Button::new("lab-small").with_size(ElementSize::Small).child("小按钮"))
                    .child(
                        Button::new("lab-prompt")
                            .on_click(cx.listener(|_this, _, window, cx| {
                                let _rx = window.prompt(
                                    PromptLevel::Info,
                                    "导出失败",
                                    Some("这是一个用于测试弹窗按钮对齐的详细信息。"),
                                    &["取消", "确定"],
                                    cx,
                                );
                            }))
                            .child("打开弹窗"),
                    ),
            )
            .child(div().px_1().child(self.status.clone()))
            // margin / padding / gap 生效性对照：每块之间用不同的亚格与整格间距，
            // 观察 TUI 字符格下哪些间距会被吞掉、哪些真正留出空行。
            .child(
                v_flex()
                    .mt_2()
                    .mb_2()
                    .p_1()
                    .gap_1()
                    .child(div().bg(theme.accent.opacity(0.25)).child("块 A：mt_2 / mb_2 / p_1 / gap_1"))
                    .child(div().bg(theme.accent.opacity(0.25)).child("块 B：上一个 gap_1"))
                    .child(div().mt(px(cell_h)).bg(theme.accent.opacity(0.25)).child("块 C：mt(cell_h)"))
                    .child(div().pt(px(cell_h)).bg(theme.accent.opacity(0.25)).child("块 D：pt(cell_h)")),
            )
            .child(
                div()
                    .flex_1()
                    .px_1()
                    .child("点击「文件」→「导出」查看子菜单；悬停菜单项与按钮检查高亮是否只占一格、文字是否居中。"),
            )
            .when_some(menu_layer, |this, layer| this.child(layer))
    }
}

fn main() {
    rgpui_platform::tui_application().run(|cx: &mut App| {
        theme::init(cx);
        menu::init(cx);
        input_ui::init(cx);
        cx.open_window(WindowOptions::default(), |window, cx| {
            cx.new(|cx| Lab::new(window, cx))
        })
        .unwrap();
        cx.activate(true);
    });
}
