//! 文档页面注册表。
//!
//! 每个页面是一个独立视图；左侧目录按分类分组，右侧渲染当前页面。

mod advanced_pages;
mod animation_pages;
mod editor_input_pages;
mod extra_pages;
mod feature_pages;
mod gallery_pages;
mod guide_pages;
mod more_pages;
mod pages;

use rgpui::{AnyView, App, AppContext as _, Window};
use std::cell::Cell;

thread_local! {
    /// 当前帧是否为窄屏布局。由根视图每帧更新，供页面骨架收紧页签尺寸。
    /// 文档站只有一个渲染线程，按帧覆盖即可，不需要跨线程同步。
    static NARROW_LAYOUT: Cell<bool> = const { Cell::new(false) };
}

/// 根视图在渲染时更新窄屏标志。
pub fn set_narrow_layout(narrow: bool) {
    NARROW_LAYOUT.with(|cell| cell.set(narrow));
}

/// 页面骨架读取当前帧的窄屏标志。
pub(super) fn is_narrow_layout() -> bool {
    NARROW_LAYOUT.with(|cell| cell.get())
}

/// 单个文档页面。
pub struct Page {
    /// 页面标题（目录与面包屑使用）。
    pub title: &'static str,
    /// 构建页面视图。
    pub build: fn(&mut Window, &mut App) -> AnyView,
}

/// 文档分类。
pub struct Section {
    /// 分类标题。
    pub title: &'static str,
    /// 分类下的页面。
    pub pages: Vec<Page>,
}

/// 返回完整文档目录。
pub fn registry() -> Vec<Section> {
    let mut sections = vec![
        Section {
            title: "开始",
            pages: vec![
                Page {
                    title: "概览",
                    build: |_, cx| cx.new(|_| pages::OverviewPage).into(),
                },
                Page {
                    title: "快速开始",
                    build: |_, cx| cx.new(|_| pages::GettingStartedPage).into(),
                },
            ],
        },
        Section {
            title: "基础组件",
            pages: vec![
                Page {
                    title: "按钮 Button",
                    build: |_, cx| cx.new(|_| pages::ButtonPage::new()).into(),
                },
                Page {
                    title: "选择控件",
                    build: |_, cx| cx.new(|_| pages::SelectionPage::new()).into(),
                },
                Page {
                    title: "滑块 Slider",
                    build: |window, cx| cx.new(|cx| pages::SliderPage::new(window, cx)).into(),
                },
                Page {
                    title: "加载与占位",
                    build: |_, cx| cx.new(|_| pages::LoadingPage::new()).into(),
                },
                Page {
                    title: "徽标头像与分隔",
                    build: |_, cx| cx.new(|_| pages::BadgeAvatarPage::new()).into(),
                },
                Page {
                    title: "卡片与提示",
                    build: |_, cx| cx.new(|_| pages::CardAlertPage::new()).into(),
                },
            ],
        },
        Section {
            title: "输入与导航",
            pages: vec![
                Page {
                    title: "输入框 Input",
                    build: |window, cx| cx.new(|cx| pages::InputPage::new(window, cx)).into(),
                },
                Page {
                    title: "编辑器输入 EditorInput",
                    build: |window, cx| {
                        cx.new(|cx| editor_input_pages::EditorInputPage::new(window, cx))
                            .into()
                    },
                },
                Page {
                    title: "标签与折叠",
                    build: |_, cx| cx.new(|_| pages::TabsPage::new()).into(),
                },
                Page {
                    title: "导航组件",
                    build: |_, cx| cx.new(|_| pages::NavigationPage::new()).into(),
                },
                Page {
                    title: "常用界面布局",
                    build: |_, cx| cx.new(|_| pages::LayoutPatternsPage::new()).into(),
                },
                Page {
                    title: "对话框 Dialog",
                    build: |_, cx| cx.new(|_| pages::DialogPage::new()).into(),
                },
                Page {
                    title: "浮层提示",
                    build: |_, cx| cx.new(|_| pages::OverlayPage::new()).into(),
                },
                Page {
                    title: "列表与虚拟列表",
                    build: |window, cx| cx.new(|cx| pages::ListsPage::new(window, cx)).into(),
                },
            ],
        },
        Section {
            title: "数据与输入",
            pages: vec![
                Page {
                    title: "表格 Table",
                    build: |_, cx| cx.new(|_| more_pages::TablePage).into(),
                },
                Page {
                    title: "输入增强",
                    build: |window, cx| {
                        cx.new(|cx| more_pages::EnhancedInputPage::new(window, cx))
                            .into()
                    },
                },
                Page {
                    title: "日期与颜色",
                    build: |window, cx| {
                        cx.new(|cx| more_pages::DateColorPage::new(window, cx))
                            .into()
                    },
                },
                Page {
                    title: "搜索面板",
                    build: |window, cx| cx.new(|cx| more_pages::SearchPage::new(window, cx)).into(),
                },
            ],
        },
        Section {
            title: "布局与内容",
            pages: vec![
                Page {
                    title: "内容展示",
                    build: |_, cx| cx.new(|_| more_pages::ContentPage::new()).into(),
                },
                Page {
                    title: "布局分栏",
                    build: |window, cx| cx.new(|cx| more_pages::LayoutPage::new(window, cx)).into(),
                },
                Page {
                    title: "通知与吐司",
                    build: |window, cx| {
                        cx.new(|cx| more_pages::FeedbackPage::new(window, cx))
                            .into()
                    },
                },
                Page {
                    title: "图表与二维码",
                    build: |_, cx| cx.new(|_| more_pages::DataVizPage::new()).into(),
                },
            ],
        },
        Section {
            title: "gpui-kit 对照",
            pages: vec![
                Page {
                    title: "Icon 图标",
                    build: |_, cx| cx.new(|_| extra_pages::IconPage).into(),
                },
                Page {
                    title: "进度 Progress",
                    build: |_, cx| cx.new(|_| extra_pages::ProgressPage::new()).into(),
                },
                Page {
                    title: "评分 Rating",
                    build: |_, cx| cx.new(extra_pages::RatingPage::new).into(),
                },
                Page {
                    title: "切换与标签",
                    build: |_, cx| cx.new(extra_pages::TogglePage::new).into(),
                },
                Page {
                    title: "分组框 GroupBox",
                    build: |_, cx| cx.new(|_| extra_pages::GroupBoxPage).into(),
                },
                Page {
                    title: "底部抽屉 Sheet",
                    build: |_, cx| cx.new(|_| extra_pages::SheetPage).into(),
                },
                Page {
                    title: "迷你图表",
                    build: |_, cx| cx.new(|_| extra_pages::SparklinePage::new()).into(),
                },
                Page {
                    title: "菜单 Menu",
                    build: |_, cx| cx.new(|_| extra_pages::MenuPage).into(),
                },
                Page {
                    title: "轮播 Carousel",
                    build: |_, cx| cx.new(extra_pages::CarouselPage::new).into(),
                },
                Page {
                    title: "差异对比 Diff",
                    build: |_, cx| cx.new(advanced_pages::DiffPage::new).into(),
                },
                Page {
                    title: "停靠布局 Dock",
                    build: |_, cx| cx.new(advanced_pages::DockPage::new).into(),
                },
                Page {
                    title: "问卷向导 Questionnaire",
                    build: |_, cx| cx.new(advanced_pages::QuestionnairePage::new).into(),
                },
                Page {
                    title: "文件上传 Upload",
                    build: |window, cx| {
                        cx.new(|cx| advanced_pages::UploadPage::new(window, cx))
                            .into()
                    },
                },
                Page {
                    title: "图片查看器 ImageViewer",
                    build: |_, cx| cx.new(|_| advanced_pages::ImageViewerPage).into(),
                },
            ],
        },
        Section {
            title: "进阶组件",
            pages: vec![
                Page {
                    title: "动画 Animation",
                    build: |_, cx| cx.new(animation_pages::AnimationPage::new).into(),
                },
                Page {
                    title: "树 Tree",
                    build: |window, cx| {
                        cx.new(|cx| gallery_pages::TreePage::new(window, cx)).into()
                    },
                },
                Page {
                    title: "表单 Form",
                    build: |window, cx| {
                        cx.new(|cx| gallery_pages::FormPage::new(window, cx)).into()
                    },
                },
                Page {
                    title: "可调整分栏 Resizable",
                    build: |window, cx| {
                        cx.new(|cx| gallery_pages::ResizablePage::new(window, cx))
                            .into()
                    },
                },
                Page {
                    title: "滚动容器 Scrollable",
                    build: |_, cx| cx.new(|_| gallery_pages::ScrollablePage::new()).into(),
                },
                Page {
                    title: "网格布局 Grid",
                    build: |_, cx| cx.new(|_| gallery_pages::GridPage).into(),
                },
                Page {
                    title: "聊天消息 Chat",
                    build: |window, cx| {
                        cx.new(|cx| gallery_pages::ChatPage::new(window, cx)).into()
                    },
                },
                Page {
                    title: "可排序列表 SortableList",
                    build: |window, cx| {
                        cx.new(|cx| gallery_pages::SortablePage::new(window, cx))
                            .into()
                    },
                },
                Page {
                    title: "动效数字 Motion",
                    build: |window, cx| {
                        cx.new(|cx| gallery_pages::MotionPage::new(window, cx))
                            .into()
                    },
                },
                Page {
                    title: "聚光灯 Spotlight",
                    build: |window, cx| {
                        cx.new(|cx| gallery_pages::SpotlightPage::new(window, cx))
                            .into()
                    },
                },
            ],
        },
        Section {
            title: "常用功能",
            pages: vec![
                Page {
                    title: "主题切换 Theme",
                    build: |_, cx| cx.new(|_| feature_pages::ThemePage).into(),
                },
                Page {
                    title: "快捷键与动作 Keymap",
                    build: |window, cx| {
                        cx.new(|cx| feature_pages::ShortcutPage::new(window, cx))
                            .into()
                    },
                },
                Page {
                    title: "通知中心 Notification",
                    build: |window, cx| {
                        cx.new(|cx| feature_pages::NotificationPage::new(window, cx))
                            .into()
                    },
                },
                Page {
                    title: "配置持久化 ConfigStore",
                    build: |window, cx| {
                        cx.new(|cx| feature_pages::ConfigPage::new(window, cx))
                            .into()
                    },
                },
                Page {
                    title: "一键复制 Clipboard",
                    build: |_, cx| cx.new(|_| feature_pages::ClipboardPage).into(),
                },
                Page {
                    title: "命令面板 Command",
                    build: |_, cx| cx.new(|_| feature_pages::CommandPage).into(),
                },
                Page {
                    title: "手势识别 Gesture",
                    build: |_, cx| cx.new(|_| feature_pages::GesturePage::new()).into(),
                },
            ],
        },
        Section {
            title: "参考",
            pages: vec![Page {
                title: "组件索引",
                build: |_, cx| cx.new(|_| pages::CatalogPage).into(),
            }],
        },
    ];

    sections.extend(guide_pages::release_sections());
    sections.extend(guide_pages::guide_sections());
    sections.extend(guide_pages::skill_sections());
    sections
}
