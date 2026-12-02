//! 把 `rgpui-book` 的概念章节与 `skills/rgpui/references` 的主题参考搬进交互文档。
//!
//! 这些页面以「读」为主：标题 → 说明 → 若干要点 → 可复制代码 → 源文件路径。
//! 不追求替代 Markdown，只让 AI / 开发者在组件画廊里也能查到「为什么这么写」。

use rgpui::prelude::*;
use rgpui::{ActiveTheme, Context, Render, Window, div, px, v_flex};

use super::pages::code_block;
use super::{Page, Section};

#[derive(Clone)]
pub(super) struct GuideBlock {
    heading: &'static str,
    body: &'static str,
    code: Option<&'static str>,
}

fn block(heading: &'static str, body: &'static str) -> GuideBlock {
    GuideBlock {
        heading,
        body,
        code: None,
    }
}

fn code(heading: &'static str, body: &'static str, snippet: &'static str) -> GuideBlock {
    GuideBlock {
        heading,
        body,
        code: Some(snippet),
    }
}

pub(super) struct GuidePage {
    title: &'static str,
    summary: &'static str,
    source: &'static str,
    blocks: Vec<GuideBlock>,
}

impl GuidePage {
    pub(super) fn new(
        title: &'static str,
        summary: &'static str,
        source: &'static str,
        blocks: &[GuideBlock],
    ) -> Self {
        Self {
            title,
            summary,
            source,
            blocks: blocks.to_vec(),
        }
    }
}

impl Render for GuidePage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mut page = v_flex()
            .id(self.title)
            .w_full()
            .min_w_0()
            .gap(px(18.0))
            .child(
                div()
                    .text_size(px(28.0))
                    .text_color(theme.foreground)
                    .child(self.title),
            )
            .child(
                div()
                    .text_size(px(15.0))
                    .text_color(theme.muted_foreground)
                    .child(self.summary),
            );

        for item in &self.blocks {
            let mut card = v_flex()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(17.0))
                        .text_color(theme.foreground)
                        .child(item.heading),
                )
                .child(
                    div()
                        .text_size(px(13.5))
                        .text_color(theme.muted_foreground)
                        .child(item.body),
                );
            if let Some(snippet) = item.code {
                card = card.child(code_block(&theme, self.title, snippet));
            }
            page = page.child(card);
        }

        page.child(
            div()
                .text_size(px(12.0))
                .text_color(theme.muted_foreground)
                .child(format!("源文件：{}", self.source)),
        )
        .into_any_element()
    }
}

/// 用字面量生成无捕获闭包，才能赋给 `Page::build` 这个函数指针。
macro_rules! guide {
    ($title:expr, $summary:expr, $source:expr, $blocks:expr) => {
        Page {
            title: $title,
            build: |_, cx| {
                cx.new(|_| GuidePage::new($title, $summary, $source, $blocks))
                    .into()
            },
        }
    };
}

/// 来自 `docs/rgpui-book` 的概念章节。
pub(super) fn guide_sections() -> Vec<Section> {
    vec![Section {
        title: "框架指南",
        pages: vec![
            guide!(
                "实体系统",
                "对应 rgpui-book 第 2 章：Entity<T> 是 rgpui 的状态与身份单位。",
                "docs/rgpui-book/02-entity-system.md",
                &[
                    code(
                        "创建与更新",
                        "cx.new 创建实体并拿到 Entity<T>；通过 update 在持有者的 Context 里改状态，修改后 notify。实体可以在视图之间传递，句柄是克隆语义。",
                        "let counter = cx.new(|_| Counter { value: 0 });\n\ncounter.update(cx, |this, cx| {\n    this.value += 1;\n    cx.notify();\n});\n\nlet value = counter.read(cx).value;",
                    ),
                    block(
                        "什么时候用实体",
                        "跨视图共享、需要事件订阅、需要稳定 ElementId 的状态都应该是实体。纯展示的临时值留在 render 的局部变量即可。",
                    ),
                    block(
                        "WeakEntity",
                        "长期存活的回调里保存 weak 句柄，升级失败就说明实体已释放，避免强引用环。",
                    ),
                ]
            ),
            guide!(
                "订阅系统",
                "对应 rgpui-book 第 3 章：事件向上，观察向下。",
                "docs/rgpui-book/03-subscription.md",
                &[
                    code(
                        "三种常用订阅",
                        "emit/subscribe 处理子视图事件，observe 关注实体状态变化，on_action 处理全局动作。订阅随订阅者释放而自动取消。",
                        "impl EventEmitter<ChildEvent> for Child {}\n\n// 在父视图构造时订阅一次\ncx.subscribe(&child, |this, _, event, cx| {\n    this.handle(event, cx);\n});\n\ncx.observe(&model, |this, model, cx| {\n    this.refresh(model.read(cx), cx);\n});",
                    ),
                    block(
                        "避免过度订阅",
                        "不要在 render 里订阅。render 每帧都可能执行，重复订阅会叠加回调；订阅放在 new / mount 阶段。",
                    ),
                ]
            ),
            guide!(
                "快捷键系统",
                "对应 rgpui-book 第 4 章：Action → bind_keys → on_action 三段式。",
                "docs/rgpui-book/04-keymap.md",
                &[
                    code(
                        "定义与监听",
                        "快捷键绑定到一个 Action，视图在元素上用 on_action 监听；同一动作也能由按钮通过 dispatch_action 触发，保证键盘和鼠标走同一条逻辑。",
                        "#[derive(Action, Clone, PartialEq, Eq)]\nstruct Save;\n\ncx.bind_keys([KeyBinding::new(\"cmd-s\", Save, None)]);\n\n// 在 render 返回的元素上监听\ndiv()\n    .key_context(\"Editor\")\n    .on_action(cx.listener(|this, _: &Save, _, cx| {\n        this.save(cx);\n    }))",
                    ),
                    block(
                        "常见坑",
                        "在 new 里调用 cx.on_action 会触发「只能在绘制阶段调用」的 panic；监听要挂在 render 的元素上，并配合 FocusHandle / track_focus / key_context。",
                    ),
                ]
            ),
            guide!(
                "异步任务",
                "对应 rgpui-book 第 5 章：spawn 出来的未来如何安全回到 UI 线程。",
                "docs/rgpui-book/05-async-tasks.md",
                &[
                    code(
                        "后台到前台",
                        "cx.spawn 拿到的闭包在后台执行，结果通过 weak 句柄 update 回实体；不要在异步闭包里直接持有 &mut self。",
                        "cx.spawn(|this, mut cx| async move {\n    let data = fetch_data().await?;\n    this.update(&mut cx, |this, cx| {\n        this.data = data;\n        cx.notify();\n    })\n});",
                    ),
                    block(
                        "取消与生命周期",
                        "Task 被 drop 即取消。长任务要检查取消信号，避免已经无用的结果继续占用资源。",
                    ),
                ]
            ),
            guide!(
                "元素系统",
                "对应 rgpui-book 第 6 章：先用组合元素，再考虑自定义 Element。",
                "docs/rgpui-book/06-elements.md",
                &[
                    block(
                        "优先复用",
                        "div / h_flex / v_flex 配合 Styled、ParentElement、InteractiveElement 已能覆盖绝大多数布局与交互。自定义 Element 只在需要完全控制布局与绘制时使用。",
                    ),
                    block(
                        "ElementId 要稳定",
                        "有状态元素（滚动、输入、焦点）必须给稳定的 id，否则每帧重建会导致滚动位置丢失或焦点跳变。id 里带上实体 ID 可避免多实例互相串状态。",
                    ),
                    block(
                        "底层三阶段",
                        "自定义元素按 request_layout → prepaint → paint 执行；命中区域在 prepaint 注册，paint 只负责绘制。",
                    ),
                ]
            ),
            guide!(
                "窗口管理",
                "对应 rgpui-book 第 7 章：窗口选项、标题栏与多窗口。",
                "docs/rgpui-book/07-window-management.md",
                &[
                    code(
                        "打开窗口",
                        "WindowOptions 控制尺寸、位置和标题栏；cx.open_window 的闭包里创建根视图。多窗口时每个窗口维护自己的根实体。",
                        "let options = WindowOptions {\n    window_bounds: Some(WindowBounds::centered(\n        size(px(900.0), px(600.0)), cx,\n    )),\n    titlebar: Some(TitlebarOptions {\n        title: Some(\"标题\".into()),\n        ..Default::default()\n    }),\n    ..Default::default()\n};\ncx.open_window(options, |window, cx| {\n    cx.new(|cx| Root::new(window, cx))\n});",
                    ),
                    block(
                        "主题要跟着窗口走",
                        "Theme::change 传入 Some(window) 可以刷新窗口外观；WASM 下只有一个窗口，传 None 也能工作。",
                    ),
                ]
            ),
            guide!(
                "元素检查器",
                "对应 rgpui-book 第 9 章：调试布局与定位元素。",
                "docs/rgpui-book/09-inspector.md",
                &[
                    block(
                        "打开方式",
                        "启用默认检查器后可以通过调试快捷键查看元素树、尺寸与样式；崩溃时还能导出快照，便于复现布局问题。",
                    ),
                    block(
                        "适用场景",
                        "元素被裁剪、命中区域不对、滚动容器高度异常时，用检查器看实际 bounds 比猜样式更快。",
                    ),
                ]
            ),
        ],
    }]
}

/// 来自 `skills/rgpui/SKILL.md` 的路由主题。
pub(super) fn skill_sections() -> Vec<Section> {
    vec![Section {
        title: "技能参考",
        pages: vec![
            guide!(
                "初始化与注册",
                "很多组件不是 new 出来就能用：全局动作、焦点上下文和主题都需要先注册。漏掉时通常表现为快捷键无效或组件不响应。",
                "docs/rgpui-docs/src/main.rs（main 中的 init 调用）",
                &[
                    code(
                        "在打开窗口之前调用一次",
                        "这些函数注册全局动作 / KeyContext / 全局状态，必须早于任何窗口与视图创建。重复调用会覆盖绑定，通常只在 main 里调一次。",
                        "rgpui::theme::init(cx);       // 主题注册 + 默认 Light + 滚动条外观\nrgpui::input_ui::init(cx);    // 输入框动作、编辑器 vim 键位\nrgpui::menu::init(cx);        // PopupMenu / AppMenuBar / Popover 全局状态\nrgpui::list::init(cx);        // List 的 Esc/Enter/上下键绑定\nrgpui::table::init(cx);       // DataTable 全局注册\nrgpui::components::init(cx);  // inline_edit / OTP / ImageViewer / Tree",
                    ),
                    block(
                        "谁需要哪个 init",
                        "用输入框、TextArea、NumberInput、Editor → input_ui::init；用 List、VirtualList、DataTable → list::init 与 table::init；用 PopupMenu、ContextMenu、DropdownMenu、Popover、AppMenuBar → menu::init；用 InlineEdit、OTPInput、ImageViewer、Tree → components::init；任何组件读 cx.theme() → theme::init。",
                    ),
                    block(
                        "feature 不是 init",
                        "charts / qr-code / diff / effects / dom-backend 这些是 Cargo feature，开启后即可用，不需要运行时注册；但图表、二维码依赖渲染后端能力，WASM 下要确认 WebGPU 可用。",
                    ),
                    block(
                        "症状对照",
                        "快捷键没反应：漏了 list::init 或 menu::init，或者监听没挂在 render 的元素上；输入框不响应：漏了 input_ui::init；Tree / OTP 不工作：漏了 components::init；颜色全默认：漏了 theme::init。",
                    ),
                ]
            ),
            guide!(
                "输入与表单",
                "对应 input.md / form.md / editor.md：从 InputState 到表单布局。",
                "skills/rgpui/references/input.md、form.md、editor.md",
                &[
                    block(
                        "状态与视图分离",
                        "InputState 是实体，Input 只是它的渲染视图；把 InputState 存在页面结构体里，才能读取值、设置值和跨帧保持光标位置。",
                    ),
                    block(
                        "表单布局",
                        "Form / Field 提供标签宽度与对齐；字段校验失败时用 Field 的错误态，不要自己拼一个红色文本。",
                    ),
                ]
            ),
            guide!(
                "列表、表格与标签页",
                "对应 list-table-tabs.md：大数据量默认虚拟化。",
                "skills/rgpui/references/list-table-tabs.md",
                &[
                    block(
                        "虚拟化是默认选择",
                        "长列表用 VirtualList / uniform_list，DataTable 走表格自身的虚拟化路径；逐行 v_flex 全量渲染在几百行时就会卡顿。固定行高能让虚拟列表更稳。",
                    ),
                    block(
                        "页签",
                        "TabBar 用于页面级切换，Tabs 用于静态内容，Accordion 用于纵向分组；工具条式切换可用 TabVariant::Pill 或 Segmented。",
                    ),
                ]
            ),
            guide!(
                "菜单、对话框与浮层",
                "对应 menu.md / dialog.md：弹出层与焦点陷阱。",
                "skills/rgpui/references/menu.md、dialog.md",
                &[
                    block(
                        "先注册再使用",
                        "PopupMenu、ContextMenu、DropdownMenu、Popover 依赖 menu::init 注册的全局状态；漏掉时点击没有反应且通常没有报错。",
                    ),
                    block(
                        "焦点与关闭",
                        "Dialog 有焦点陷阱，Esc 关闭由 KeyContext 里的动作处理；浮层定位要传 anchor 和窗口，不要自己算屏幕坐标。",
                    ),
                ]
            ),
            guide!(
                "滚动与长列表",
                "对应 scroll.md：ScrollHandle、滚动事件与虚拟化。",
                "skills/rgpui/references/scroll.md",
                &[
                    block(
                        "拿句柄而不是猜坐标",
                        "需要「回到顶部 / 跳到某行」时用 ScrollHandle，容器 track_scroll(&handle)，再 scroll_to_item(index)。",
                    ),
                    block(
                        "容器高度",
                        "滚动容器必须有确定高度，通常配 flex_1 + min_h_0；否则内容会撑开外层，滚动条永远不出现。",
                    ),
                ]
            ),
            guide!(
                "动画与手势",
                "对应 animation.md / anim-timeline.md：Animation、Spring、GestureDetector。",
                "skills/rgpui/references/animation.md、anim-timeline.md",
                &[
                    block(
                        "声明式动画",
                        "Animation / Transition 描述状态变化，Spring 用于物理感较强的位移；动画只改视觉属性，不替代状态管理。",
                    ),
                    block(
                        "手势",
                        "GestureDetector 识别点击与拖动；拖动阈值与取消要自己定义，避免和滚动容器的手势抢占。",
                    ),
                ]
            ),
            guide!(
                "测试与检查器",
                "对应 test.md / inspector.md：逻辑测试与视觉回归。",
                "skills/rgpui/references/test.md、inspector.md",
                &[
                    block(
                        "两层验证",
                        "#[rgpui::test] + TestAppContext 验证状态与事件；VisualTestContext 做截图对比。逻辑测试不要依赖真实字体与 GPU。",
                    ),
                    block(
                        "文档站也是测试",
                        "交互文档里每个页面都会被真实渲染，新增组件页等价于一次最小冒烟测试；WASM release 构建能顺带验证子路径资源。",
                    ),
                ]
            ),
            guide!(
                "平台与功能开关",
                "对应 platform.md / feature-components.md / windows.md。",
                "skills/rgpui/references/platform.md、feature-components.md、windows.md",
                &[
                    block(
                        "能力差异",
                        "托盘、鼠标穿透、Mica 等是平台专属能力；Linux 部分 API 是 no-op，跨平台代码要允许静默降级。",
                    ),
                    block(
                        "feature 清单",
                        "charts、qr-code、diff、effects、webview、dom-backend 按需开启。WASM 构建时要检查 feature 组合，避免引入不可用后端。",
                    ),
                ]
            ),
            guide!(
                "完整技能索引",
                "skills/rgpui/SKILL.md 是路由表：按主题指向 references 下的 54 篇文档。",
                "skills/rgpui/SKILL.md",
                &[
                    block(
                        "基础概念",
                        "action、async、context、entity、event、focus-handle、global、keymap、layout-style、element-id、element 系列、widgets、theme、i18n、test。",
                    ),
                    block(
                        "组件与场景",
                        "input、form、editor、menu、dialog、list-table-tabs、components、feature-components、chat、markdown、terminal、rich-text、ink、sorter、anim-timeline、mdi、task-pane、commands-ribbon-viewport。",
                    ),
                    block(
                        "平台与质量",
                        "platform、windows、tray、title-bar、inspector、fps-hud、canvas-a11y、text-direction、scroll、diff、test-examples、test-reference。",
                    ),
                    block(
                        "怎么查",
                        "实现具体功能前先在 SKILL.md 表里按关键词找到 reference，再按 reference 里的模式写代码；本交互文档只做摘要，细节以 reference 和源码为准。",
                    ),
                ]
            ),
        ],
    }]
}
