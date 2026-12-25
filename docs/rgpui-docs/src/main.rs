//! rgpui 文档站（WASM 原型）。
//!
//! 目标不是替代 mdBook，而是验证「可交互组件文档」的可行性：
//! 左侧目录、右侧正文 + 实时组件预览 + 可复制代码片段。
//!
//! 本地运行：
//!
//! ```text
//! trunk serve
//! ```
//!
//! WASM 默认启用 rgpui-dom 纯 DOM 模式，正文文本可直接拖选复制。
//! 该模式仍受 DOM 后端 v1 的元素覆盖范围限制；桌面版不受影响。

#[cfg(target_family = "wasm")]
use std::borrow::Cow;
#[cfg(target_family = "wasm")]
use std::cell::RefCell;

use rgpui::components::{StatusBar, StatusBarItem};
use rgpui::prelude::FluentBuilder as _;
use rgpui::tabs::{Tab, TabBar, TabVariant};
use rgpui::{
    ActiveTheme, AnyView, App, AppContext as _, Breadcrumb, BreadcrumbItem, Button, ButtonVariants,
    Context, Entity, InteractiveElement, IntoElement, ParentElement, Render, ScrollHandle, Sizable,
    StatefulInteractiveElement, Styled, Theme, ThemeMode, TitlebarOptions, Window, WindowOptions,
    div, h_flex, img, px, size, v_flex,
};

mod demo_assets;
mod docs;
mod docs_theme;

use docs::{Section, registry};

/// 顶层导航 tab。每个 tab 关联若干分类，侧栏只显示当前 tab 下的分类。
/// 扩展文档时：在 `registry()` 里加分类，再在这里加一行即可。
struct TopTab {
    title: &'static str,
    sections: &'static [&'static str],
}

const TOP_TABS: &[TopTab] = &[
    TopTab {
        title: "文档",
        sections: &["开始", "1.9.0 新特性", "框架指南", "参考"],
    },
    TopTab {
        title: "基础组件",
        sections: &["基础组件", "输入与导航", "数据与输入", "布局与内容"],
    },
    TopTab {
        title: "扩展组件",
        sections: &["更多组件", "进阶组件"],
    },
    TopTab {
        title: "常用功能",
        sections: &["常用功能"],
    },
    TopTab {
        title: "技能索引",
        sections: &["技能参考"],
    },
];

#[cfg(target_family = "wasm")]
thread_local! {
    /// Web 平台 `run_embedded` 返回后立即返回，句柄必须保活，否则事件闭包会被回收。
    static APPLICATION: RefCell<Option<rgpui::ApplicationHandle>> = const { RefCell::new(None) };
}

/// 全屏浮层（BottomSheet / ImageViewer）必须挂在根视图层，
/// 否则其 absolute inset_0 会相对滚动内容区定位而错位。
/// 页面只切换这里的标志，真正的浮层由 DocsApp 根视图渲染。
pub(crate) mod overlays {
    use rgpui::{App, AppContext as _, Entity, Global};

    #[derive(Default)]
    pub(crate) struct OverlayFlags {
        pub(crate) sheet: bool,
        pub(crate) image_viewer: bool,
    }

    /// 全局持有一个实体句柄，供页面与根视图共享。
    #[derive(Clone)]
    pub(crate) struct OverlayHandle(pub(crate) Entity<OverlayFlags>);

    impl Global for OverlayHandle {}

    /// 应用启动时注册一次。
    pub(crate) fn init(cx: &mut App) {
        let entity = cx.new(|_| OverlayFlags::default());
        cx.set_global(OverlayHandle(entity));
    }

    pub(crate) fn handle(cx: &App) -> Entity<OverlayFlags> {
        cx.global::<OverlayHandle>().0.clone()
    }

    /// 供页面更新标志。
    pub(crate) fn set(cx: &mut App, which: Which, value: bool) {
        let flags = handle(cx);
        flags.update(cx, |state, cx| {
            match which {
                Which::Sheet => state.sheet = value,
                Which::ImageViewer => state.image_viewer = value,
            }
            cx.notify();
        });
    }

    pub(crate) enum Which {
        Sheet,
        ImageViewer,
    }
}

/// 文档站根视图。
struct DocsApp {
    sections: Vec<Section>,
    /// 当前顶层 tab 索引。
    active_tab: usize,
    /// 侧栏滚动位置，切换 tab 时回到顶部。
    nav_scroll: ScrollHandle,
    /// 当前页面（分类索引, 页面索引）。
    active: (usize, usize),
    /// 页面视图首次打开时创建，之后保留，避免启动时初始化所有页面。
    views: Vec<Option<AnyView>>,
    /// 图片查看器视图实体：必须在 new() 里创建一次并跨帧复用。
    /// 若在 render() 里每次新建，切换图片时 notify 会触发整页重绘并重置到第 1 张。
    image_viewer: Entity<rgpui::components::ImageViewer>,
    /// 移动端窄屏下是否展开目录面板。
    nav_open: bool,
}

/// 验证入口：桌面用 RGPUI_DOCS_PAGE=<页面标题>，浏览器用 ?page=<页面标题>，
/// 便于自动化测试逐页打开并抓取 console 错误。
#[cfg(not(target_family = "wasm"))]
fn debug_initial_page(sections: &[Section]) -> (usize, usize) {
    let Ok(title) = std::env::var("RGPUI_DOCS_PAGE") else {
        return (0, 0);
    };
    for (section_ix, section) in sections.iter().enumerate() {
        for (page_ix, page) in section.pages.iter().enumerate() {
            if page.title == title {
                return (section_ix, page_ix);
            }
        }
    }
    (0, 0)
}

/// 诊断开关：`?canvas=1` 关闭 DOM 层，回到纯 canvas 渲染。
///
/// 用于区分「DOM 覆盖层引入的问题」与「两种模式都有的问题」。
#[cfg(target_family = "wasm")]
fn canvas_requested() -> bool {
    use web_sys::UrlSearchParams;

    let Some(window) = web_sys::window() else {
        return false;
    };
    let Ok(search) = window.location().search() else {
        return false;
    };
    let Ok(params) = UrlSearchParams::new_with_str(&search) else {
        return false;
    };
    matches!(
        params.get("canvas").as_deref(),
        Some("1" | "true" | "on" | "yes")
    )
}

#[cfg(target_family = "wasm")]
fn debug_initial_page(sections: &[Section]) -> (usize, usize) {
    use web_sys::UrlSearchParams;

    let Some(window) = web_sys::window() else {
        return (0, 0);
    };
    let Ok(search) = window.location().search() else {
        return (0, 0);
    };
    let Ok(params) = UrlSearchParams::new_with_str(&search) else {
        return (0, 0);
    };
    let Some(title) = params.get("page") else {
        return (0, 0);
    };
    for (section_ix, section) in sections.iter().enumerate() {
        for (page_ix, page) in section.pages.iter().enumerate() {
            if page.title == title {
                return (section_ix, page_ix);
            }
        }
    }
    (0, 0)
}

impl DocsApp {
    fn new(cx: &mut Context<Self>) -> Self {
        use rgpui::components::{ImageItem, ImageViewer, ImageViewerState};

        let sections = registry();
        let page_count = sections.iter().map(|section| section.pages.len()).sum();
        let views = std::iter::repeat_with(|| None).take(page_count).collect();
        let active = debug_initial_page(&sections);
        let active_tab = TOP_TABS
            .iter()
            .position(|tab| tab.sections.contains(&sections[active.0].title))
            .unwrap_or(0);

        // 图片查看器的实体只创建一次；切换图片只改状态并 notify，视图实体复用。
        let image_viewer_state = cx.new(|_cx| {
            ImageViewerState::new(vec![
                ImageItem::new("images/demo-1.svg")
                    .alt("渐变演示")
                    .caption("第 1 张 / 共 3 张 · 1200×800 渐变图"),
                ImageItem::new("images/demo-2.svg")
                    .alt("竖版演示")
                    .caption("第 2 张 / 共 3 张 · 900×1200 竖版图"),
                ImageItem::new("images/demo-3.svg")
                    .alt("网格演示")
                    .caption("第 3 张 / 共 3 张 · 1000×700 网格图"),
            ])
        });
        let image_viewer = cx.new(|cx| {
            let viewer = ImageViewer::new(image_viewer_state.clone(), cx);
            viewer.on_close(|_, cx| overlays::set(cx, overlays::Which::ImageViewer, false))
        });

        Self {
            sections,
            active_tab,
            nav_scroll: ScrollHandle::new(),
            active,
            views,
            image_viewer,
            nav_open: false,
        }
    }

    fn active_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyView> {
        let (section_ix, page_ix) = self.active;
        let flat = self
            .sections
            .iter()
            .take(section_ix)
            .map(|section| section.pages.len())
            .sum::<usize>()
            + page_ix;
        let build = self.sections.get(section_ix)?.pages.get(page_ix)?.build;
        let view = self.views.get_mut(flat)?;
        if view.is_none() {
            *view = Some(build(window, cx));
        }
        view.clone()
    }

    fn active_title(&self) -> &'static str {
        self.sections
            .get(self.active.0)
            .and_then(|section| section.pages.get(self.active.1))
            .map(|page| page.title)
            .unwrap_or("文档")
    }
}

impl Render for DocsApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = self.active_view(window, cx);
        let active = self.active;
        let active_title = self.active_title();
        let dialog_layer = rgpui::Root::render_dialog_layer(window, cx);
        let (show_sheet, show_image_viewer) = {
            let flags = overlays::handle(cx);
            let state = flags.read(cx);
            (state.sheet, state.image_viewer)
        };
        let overlay_layer = root_overlay_layer(
            show_sheet,
            show_image_viewer,
            &self.image_viewer,
            window,
            cx,
        );
        #[cfg(target_family = "wasm")]
        let render_mode = if canvas_requested() {
            "WASM canvas 模式"
        } else {
            "DOM 可选文本"
        };
        #[cfg(not(target_family = "wasm"))]
        let render_mode = "桌面文档原型";

        let is_narrow = window.viewport_size().width < px(860.0);
        docs::set_narrow_layout(is_narrow);
        let nav_open = self.nav_open && is_narrow;

        let body = div()
            .id("rgpui-docs-body")
            .flex_1()
            .min_h_0()
            .relative()
            .flex()
            .items_stretch()
            .when(!is_narrow, |this| {
                this.child(sidebar_nav(self, false, window, cx))
            })
            .child(content_area(
                content,
                active_title,
                active,
                self.active_tab,
                is_narrow,
                cx,
            ))
            .when(nav_open, |this| {
                let border = cx.theme().border;
                let bg = cx.theme().background;
                this.child(
                    div()
                        .id("docs-mobile-nav-backdrop")
                        .absolute()
                        .inset_0()
                        .bg(rgpui::black().opacity(0.35))
                        .on_mouse_down(
                            rgpui::MouseButton::Left,
                            cx.listener(|this: &mut DocsApp, _, _, cx| {
                                this.nav_open = false;
                                cx.notify();
                            }),
                        ),
                )
                .child(
                    div()
                        .id("docs-mobile-nav-panel")
                        .absolute()
                        .top_0()
                        .left_0()
                        .bottom_0()
                        .w(px(300.0))
                        .max_w(window.viewport_size().width - px(48.0))
                        .bg(bg)
                        .border_r(px(1.0))
                        .border_color(border)
                        .occlude()
                        .child(sidebar_nav(self, true, window, cx)),
                )
            });

        div()
            .id("rgpui-docs-app")
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(header(self.nav_open, is_narrow, window, cx))
            .child(top_tabs(self, is_narrow, cx))
            .child(body)
            .child(
                StatusBar::new()
                    .left(vec![StatusBarItem::new(render_mode).id("mode")])
                    .right(vec![StatusBarItem::new("rgpui").id("brand").muted(true)]),
            )
            .when_some(dialog_layer, |this, layer| this.child(layer))
            .child(overlay_layer)
    }
}

/// 在根视图层渲染全屏浮层：父容器是 size_full 的无滚动根节点，
/// BottomSheet / ImageViewer 的 absolute inset_0 才能覆盖整个窗口。
fn root_overlay_layer(
    show_sheet: bool,
    show_image_viewer: bool,
    image_viewer: &Entity<rgpui::components::ImageViewer>,
    window: &mut Window,
    cx: &mut Context<DocsApp>,
) -> rgpui::AnyElement {
    use rgpui::components::{BottomSheet, BottomSheetSize};
    use rgpui::{Anchor, anchored, deferred, div};

    let theme = cx.theme().clone();
    let viewport = window.viewport_size();
    let mut layer = div().id("docs-root-overlays");

    if show_sheet {
        let sheet = anchored().anchor(Anchor::TopLeft).snap_to_window().child(
            div()
                .id("docs-sheet-overlay")
                .relative()
                .w(viewport.width)
                .h(viewport.height)
                .bg(rgpui::black().opacity(0.5))
                .child(
                    BottomSheet::new()
                        .title("详情")
                        .description("这是一个从底部滑入的面板")
                        .size(BottomSheetSize::Md)
                        .content(
                            rgpui::v_flex()
                                .gap(px(8.0))
                                .child("抽屉里可以放任意元素")
                                .child("点击遮罩即可关闭"),
                        )
                        .on_close(|_, cx| overlays::set(cx, overlays::Which::Sheet, false)),
                ),
        );
        layer = layer.child(sheet);
    }

    if show_image_viewer {
        layer = layer.child(
            deferred(
                anchored().anchor(Anchor::TopLeft).snap_to_window().child(
                    div()
                        .id("docs-imageviewer-overlay")
                        .w(viewport.width)
                        .h(viewport.height)
                        .child(image_viewer.clone()),
                ),
            )
            .with_priority(2),
        );
    }

    let _ = theme;
    layer.into_any_element()
}

/// 顶栏：品牌、原型标记、主题切换。
fn header(
    nav_open: bool,
    is_narrow: bool,
    _window: &mut Window,
    cx: &mut Context<DocsApp>,
) -> impl IntoElement {
    let theme = cx.theme().clone();
    let border = theme.border;
    let is_dark = theme.is_dark();
    let actions = h_flex().items_center().gap(px(8.0));
    // 顶栏「rgpui-story 示例组件」入口：WASM 在新标签页打开同源部署的 rgpui-story；
    // 桌面版没有站内路径，改为在系统浏览器打开 GitHub Pages 上的 rgpui-story。
    let actions = actions.child(
        Button::new("docs-storybook")
            .ghost()
            .small()
            .label(if is_narrow {
                "Story"
            } else {
                "rgpui-story 示例组件"
            })
            .on_click(cx.listener(|_, _, _, _cx| {
                #[cfg(target_family = "wasm")]
                {
                    if let Some(window) = web_sys::window() {
                        let _ = window.open_with_url_and_target("/rgpui/story/", "_blank");
                    }
                }
                #[cfg(not(target_family = "wasm"))]
                {
                    _cx.open_url("https://launcher-rs.github.io/rgpui/story/");
                }
            })),
    );
    #[cfg(target_family = "wasm")]
    let actions = actions.child(
        Button::new("docs-markdown-book")
            .ghost()
            .small()
            .label(if is_narrow { "MD" } else { "Markdown 文档" })
            .on_click(cx.listener(|_, _, _, _| {
                if let Some(window) = web_sys::window() {
                    let _ = window.open_with_url_and_target("/rgpui/book/", "_blank");
                }
            })),
    );
    let actions = actions.child(
        Button::new("docs-theme-toggle")
            .ghost()
            .small()
            .label(if is_dark { "浅色" } else { "深色" })
            .on_click(cx.listener(|_, _, window, cx| {
                let next = if cx.theme().is_dark() {
                    ThemeMode::Light
                } else {
                    ThemeMode::Dark
                };
                Theme::change(next, Some(window), cx);
            })),
    );

    let mut left = h_flex().items_center().gap(px(10.0));
    if is_narrow {
        left = left.child(
            Button::new("docs-nav-toggle")
                .ghost()
                .small()
                .label(if nav_open { "关闭" } else { "目录" })
                .on_click(cx.listener(|this: &mut DocsApp, _, _, cx| {
                    this.nav_open = !this.nav_open;
                    cx.notify();
                })),
        );
    }
    left = left.child(
        h_flex()
            .items_center()
            .gap(px(8.0))
            .child(
                // 顶栏品牌标：去背景的渐变 R（logo-mark.svg），桌面走 svg 特性，WASM 走 data URI。
                img("images/logo-mark.svg").w(px(26.0)).h(px(24.0)),
            )
            .child(
                div()
                    .text_size(px(18.0))
                    .text_color(theme.foreground)
                    .child("rgpui docs"),
            ),
    );
    if !is_narrow {
        left = left.child(
            div()
                .px(px(7.0))
                .py(px(2.0))
                .rounded_full()
                .bg(theme.accent)
                .text_size(px(11.0))
                .text_color(theme.accent_foreground)
                .child("WASM 原型"),
        );
    }

    h_flex()
        .id("rgpui-docs-header")
        .h(px(56.0))
        .px(if is_narrow { px(12.0) } else { px(18.0) })
        .items_center()
        .justify_between()
        .border_b(px(1.0))
        .border_color(border)
        .child(left)
        .child(actions)
}

/// 顶层横向 tab：文档 / 基础组件 / 扩展组件 / 常用功能。
/// 用 rgpui 自己的 TabBar 渲染，既是导航也是组件示例。
fn top_tabs(this: &mut DocsApp, is_narrow: bool, cx: &mut Context<DocsApp>) -> impl IntoElement {
    let mut bar = TabBar::new("docs-top-tabs")
        .selected_index(this.active_tab)
        .with_variant(TabVariant::Underline)
        .on_change(
            cx.listener_value(|this: &mut DocsApp, ix: usize, _window, cx| {
                let Some(first) = TOP_TABS.get(ix).and_then(|tab| tab.sections.first()) else {
                    return;
                };
                if let Some(section_ix) = this.sections.iter().position(|s| s.title == *first) {
                    this.active_tab = ix;
                    this.active = (section_ix, 0);
                    this.nav_scroll.scroll_to_item(0);
                    cx.notify();
                }
            }),
        );
    for tab in TOP_TABS {
        bar = bar.child(Tab::new().label(tab.title));
    }

    div()
        .id("rgpui-docs-top-tabs-wrap")
        .px(if is_narrow { px(8.0) } else { px(18.0) })
        .border_b(px(1.0))
        .border_color(cx.theme().border)
        .overflow_x_scroll()
        .child(bar)
}

/// 左侧目录：只显示当前顶层 tab 关联的分类与页面。
fn sidebar_nav(
    this: &mut DocsApp,
    is_narrow: bool,
    _window: &mut Window,
    cx: &mut Context<DocsApp>,
) -> impl IntoElement {
    let active = this.active;
    let theme = cx.theme().clone();
    let border = theme.border;
    let muted_foreground = theme.muted_foreground;
    let visible = TOP_TABS
        .get(this.active_tab)
        .map(|tab| tab.sections)
        .unwrap_or(&[]);

    let mut nav = v_flex()
        .id("rgpui-docs-nav")
        .w(if is_narrow { px(300.0) } else { px(250.0) })
        .max_w_full()
        .flex_shrink_0()
        .when(!is_narrow, |this| {
            this.border_r(px(1.0)).border_color(border)
        })
        .p(px(10.0))
        .gap(px(2.0))
        .track_scroll(&this.nav_scroll)
        .overflow_y_scroll();

    for (section_ix, section) in this.sections.iter().enumerate() {
        if !visible.contains(&section.title) {
            continue;
        }

        nav = nav.child(
            h_flex()
                .items_center()
                .gap(px(6.0))
                .px(px(10.0))
                .pt(px(14.0))
                .pb(px(4.0))
                .child(
                    div()
                        .w(px(3.0))
                        .h(px(11.0))
                        .rounded(px(2.0))
                        .bg(theme.primary),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(muted_foreground)
                        .child(section.title),
                ),
        );

        for (page_ix, page) in section.pages.iter().enumerate() {
            let selected = active == (section_ix, page_ix);
            let title = page.title;
            let on_click = cx.listener(
                move |this: &mut DocsApp, _: &rgpui::ClickEvent, window, cx| {
                    this.active = (section_ix, page_ix);
                    this.nav_open = false;
                    window.refresh();
                    cx.notify();
                },
            );

            nav = nav.child(
                div()
                    .id(rgpui::ElementId::Name(
                        format!("docs-nav-{section_ix}-{page_ix}-{title}").into(),
                    ))
                    .w_full()
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(6.0))
                    .text_size(px(13.0))
                    .when(selected, |this| {
                        this.bg(theme.accent)
                            .text_color(theme.accent_foreground)
                            .border_l(px(2.0))
                            .border_color(theme.primary)
                    })
                    .when(!selected, |this| this.hover(|this| this.bg(theme.muted)))
                    .on_click(on_click)
                    .child(title),
            );
        }
    }

    nav
}

/// 右侧内容区：面包屑 + 当前页面。
fn content_area(
    content: Option<AnyView>,
    active_title: &'static str,
    active: (usize, usize),
    active_tab: usize,
    is_narrow: bool,
    cx: &mut Context<DocsApp>,
) -> impl IntoElement {
    let border = cx.theme().border;
    let tab_title = TOP_TABS
        .get(active_tab)
        .map(|tab| tab.title)
        .unwrap_or("文档");

    v_flex()
        .id("rgpui-docs-content")
        .flex_1()
        .min_w_0()
        .min_h_0()
        .overflow_y_scroll()
        .p(if is_narrow { px(12.0) } else { px(24.0) })
        .gap(px(16.0))
        .child(
            div()
                .pb(px(4.0))
                .border_b(px(1.0))
                .border_color(border)
                .child(Breadcrumb::new(vec![
                    BreadcrumbItem::new(tab_title),
                    BreadcrumbItem::new(active_title),
                ])),
        )
        .when_some(content, |this, view| {
            let (section_ix, page_ix) = active;
            this.child(
                div()
                    .id(format!("rgpui-docs-view-{section_ix}-{page_ix}"))
                    .min_w_0()
                    .child(view),
            )
        })
}

fn main() {
    #[cfg(target_family = "wasm")]
    rgpui_platform::web_init();

    // WASM 默认启用 rgpui-dom，让浏览器原生选择/复制正文文本。
    // `?canvas=1` 可切回纯 canvas 渲染，用于对比问题归属。
    #[cfg(target_family = "wasm")]
    rgpui::set_dom_layer_enabled(!canvas_requested());

    let app = {
        #[cfg(target_family = "wasm")]
        {
            rgpui_platform::single_threaded_web()
        }
        #[cfg(not(target_family = "wasm"))]
        {
            rgpui_platform::application()
        }
    };

    let app = demo_assets::register(app);

    let launch = move |cx: &mut App| {
        // 必须先注册 Theme 全局状态；WASM 分支下面要改 theme.font_family，
        // 若放在后面会 panic「no state of type rgpui::theme::Theme exists」。
        rgpui::theme::init(cx);
        // 用文档站品牌色板覆盖默认的黑白灰主题；切换浅色/深色时仍保持同一套色板。
        docs_theme::init(cx);

        #[cfg(target_family = "wasm")]
        {
            let ui_font =
                Cow::Borrowed(include_bytes!("../assets/fonts/Inter-Regular.ttf").as_slice());
            let mono_font = Cow::Borrowed(
                include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf").as_slice(),
            );
            let emoji_font =
                Cow::Borrowed(include_bytes!("../assets/fonts/NotoEmoji-Regular.ttf").as_slice());
            let cjk_font = Cow::Borrowed(
                include_bytes!("../assets/fonts/NotoSansSC-Regular-subset.ttf").as_slice(),
            );
            cx.text_system()
                .add_fonts(vec![ui_font, mono_font, emoji_font, cjk_font])
                .expect("字体加载失败");

            // DOM 后端由浏览器绘制文本，需注册与应用同名字面，避免字体回退。
            rgpui::set_dom_font_face(
                "Inter Variable",
                include_bytes!("../assets/fonts/Inter-Regular.ttf").as_slice(),
            );
            rgpui::set_dom_font_face(
                "JetBrains Mono",
                include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf").as_slice(),
            );

            let theme = cx.global_mut::<Theme>();
            theme.font_family = "Inter Variable".into();
            theme.mono_font_family = "JetBrains Mono".into();
        }

        rgpui::input_ui::init(cx);
        rgpui::menu::init(cx);
        rgpui::list::init(cx);
        rgpui::table::init(cx);
        rgpui::components::init(cx);
        overlays::init(cx);

        let options = WindowOptions {
            window_bounds: Some(rgpui::WindowBounds::centered(
                size(px(1200.0), px(820.0)),
                cx,
            )),
            titlebar: Some(TitlebarOptions {
                title: Some("rgpui docs".into()),
                ..Default::default()
            }),
            ..Default::default()
        };

        let _ = cx.open_window(options, |_window, cx| cx.new(DocsApp::new));
    };

    #[cfg(target_family = "wasm")]
    APPLICATION.with(|application| {
        *application.borrow_mut() = Some(app.run_embedded(launch));
    });
    #[cfg(not(target_family = "wasm"))]
    app.run(launch);
}
