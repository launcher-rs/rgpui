//! 把 `rgpui-book` 的概念章节与 `skills/rgpui/references` 的主题参考搬进交互文档。
//!
//! 这些页面以「读」为主：标题 → 说明 → 若干要点 → 可复制代码 → 源文件路径。
//! 不追求替代 Markdown，只让 AI / 开发者在组件画廊里也能查到「为什么这么写」。

use rgpui::prelude::*;
use rgpui::{ActiveTheme, Context, Render, Window, div, px, v_flex};
use rgpui_markdown::Markdown;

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

/// 一份直接内嵌展示的技能参考文件。
pub(super) struct SkillFile {
    path: &'static str,
    content: &'static str,
}

/// 技能索引页：直接渲染 `skills/rgpui` 下的 Markdown 原文。
pub(super) struct SkillPage {
    title: &'static str,
    summary: &'static str,
    files: &'static [SkillFile],
}

impl SkillPage {
    pub(super) fn new(
        title: &'static str,
        summary: &'static str,
        files: &'static [SkillFile],
    ) -> Self {
        Self {
            title,
            summary,
            files,
        }
    }
}

/// 去掉 Markdown 开头的 YAML front matter，避免在正文里显示成多余段落。
fn strip_front_matter(source: &str) -> &str {
    let Some(rest) = source.strip_prefix("---\n") else {
        return source;
    };
    let Some(end) = rest.find("\n---\n") else {
        return source;
    };
    &rest[end + 5..]
}

impl Render for SkillPage {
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

        for file in self.files {
            page = page.child(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.muted_foreground)
                            .child(format!("源文件：{}", file.path)),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .min_w_0()
                            .p(px(16.0))
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.background)
                            .child(
                                Markdown::new(strip_front_matter(file.content))
                                    .base_font_size(px(14.0)),
                            ),
                    ),
            );
        }

        page.into_any_element()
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

/// 技能参考页：把 `skills/rgpui` 下的 Markdown 文件原文内嵌到二进制并直接渲染。
macro_rules! skill_page {
    ($title:expr, $summary:expr, [$($file:literal),* $(,)?] $(,)?) => {
        Page {
            title: $title,
            build: |_, cx| {
                static FILES: &[SkillFile] = &[
                    $(SkillFile {
                        path: concat!("skills/rgpui/", $file),
                        content: include_str!(concat!("../../../../skills/rgpui/", $file)),
                    }),*
                ];
                cx.new(|_| SkillPage::new($title, $summary, FILES)).into()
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
                "编辑器输入 EditorInput",
                "对应 rgpui-book 第 18 章：Word / Markdown / Excel 文档内联编辑专用，静态态与编辑态共用一份度量。",
                "docs/rgpui-book/18-editor-input.md、docs/editor-input-guide.md",
                &[
                    block(
                        "和 Input 的区别",
                        "Input 是通用输入框，度量由调用方在样式与 InputState 两条链上分别设置；EditorInput 把字号、行高、光标宽度、折行宽度、内边距与行数收进一个 EditorMetrics，渲染时同时写入状态与 widget，结构上保证一致，且度量相同时去重不触发重绘。",
                    ),
                    code(
                        "最小用法",
                        "静态段落与编辑态使用同一组 font_size / line_height / padding；点击进入编辑时由 EditorInput 渲染，位置不变。",
                        "use rgpui::input_ui::{EditorInput, EditorMetrics};\n\nlet metrics = EditorMetrics {\n    font_size: px(20.0),\n    line_height: Some(px(32.0)),\n    wrap_inset: px(0.0),\n    ..Default::default()\n};\n\n// 状态侧：一次性写入（去重）\nmetrics.apply_to(&state, window, cx);\n\n// 渲染侧：同一份度量画 widget\nEditorInput::new(&state, metrics)\n    .show_context_menu(false)\n    .w_full()",
                    ),
                    block(
                        "什么时候用",
                        "只有存在静态显示态、点击进入编辑且要求文字位置严丝合缝（段落、单元格、PDF 文字）时才用 EditorInput；普通表单、搜索框、对话框继续用 Input。font_size 与 line_height 必须和静态渲染来自同一处计算。",
                    ),
                    block(
                        "演示与示例",
                        "交互文档「基础组件 → 编辑器输入 EditorInput」可点击对比 EditorInput 与普通 Input；可运行示例见 showcase 的 form_gallery「文档内联编辑」段。",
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
            skill_page!(
                "输入与表单",
                "直接展示 input.md / form.md / editor.md 原文：从 InputState 到表单布局与编辑器。",
                [
                    "references/input.md",
                    "references/form.md",
                    "references/editor.md"
                ],
            ),
            skill_page!(
                "列表、表格与标签页",
                "直接展示 list-table-tabs.md 原文：List / VirtualList / DataTable / TabBar / Accordion。",
                ["references/list-table-tabs.md"],
            ),
            skill_page!(
                "菜单、对话框与浮层",
                "直接展示 menu.md / dialog.md 原文：弹出层、菜单与焦点陷阱。",
                ["references/menu.md", "references/dialog.md"],
            ),
            skill_page!(
                "滚动与长列表",
                "直接展示 scroll.md 原文：ScrollHandle、滚动事件与虚拟化。",
                ["references/scroll.md"],
            ),
            skill_page!(
                "动画与手势",
                "直接展示 animation.md / anim-timeline.md 原文：Animation、Spring、GestureDetector 与时间线。",
                ["references/animation.md", "references/anim-timeline.md"],
            ),
            skill_page!(
                "测试与检查器",
                "直接展示 test.md / inspector.md 原文：逻辑测试、视觉回归与元素检查器。",
                ["references/test.md", "references/inspector.md"],
            ),
            skill_page!(
                "平台与功能开关",
                "直接展示 platform.md / feature-components.md / windows.md 原文。",
                [
                    "references/platform.md",
                    "references/feature-components.md",
                    "references/windows.md",
                ],
            ),
            skill_page!(
                "基础概念与元素",
                "直接展示 action / async / context / entity / event / focus-handle / global / layout-style / element / element-id / widgets / keymap / theme / i18n 原文。",
                [
                    "references/action.md",
                    "references/async.md",
                    "references/context.md",
                    "references/entity.md",
                    "references/event.md",
                    "references/focus-handle.md",
                    "references/global.md",
                    "references/layout-style.md",
                    "references/element.md",
                    "references/element-id.md",
                    "references/widgets.md",
                    "references/keymap.md",
                    "references/theme.md",
                    "references/i18n.md",
                ],
            ),
            skill_page!(
                "元素与实体进阶",
                "直接展示 element 系列与 entity 系列的完整 API、模式、示例、最佳实践与进阶用法原文。",
                [
                    "references/element-api.md",
                    "references/element-patterns.md",
                    "references/element-examples.md",
                    "references/element-best-practices.md",
                    "references/element-advanced.md",
                    "references/entity-api.md",
                    "references/entity-patterns.md",
                    "references/entity-best-practices.md",
                    "references/entity-advanced.md",
                ],
            ),
            skill_page!(
                "组件与文档能力",
                "直接展示 components / commands-ribbon-viewport / rich-text / ink / sorter / mdi / task-pane / canvas-a11y / text-direction / title-bar / chat / fps-hud / markdown / terminal / diff 原文。",
                [
                    "references/components.md",
                    "references/commands-ribbon-viewport.md",
                    "references/rich-text.md",
                    "references/ink.md",
                    "references/sorter.md",
                    "references/mdi.md",
                    "references/task-pane.md",
                    "references/canvas-a11y.md",
                    "references/text-direction.md",
                    "references/title-bar.md",
                    "references/chat.md",
                    "references/fps-hud.md",
                    "references/markdown.md",
                    "references/terminal.md",
                    "references/diff.md",
                ],
            ),
            skill_page!(
                "测试与工具扩展",
                "直接展示 test-examples / test-reference / tooling / tray 原文。",
                [
                    "references/test-examples.md",
                    "references/test-reference.md",
                    "references/tooling.md",
                    "references/tray.md",
                ],
            ),
            skill_page!(
                "完整技能索引",
                "直接展示 skills/rgpui/SKILL.md 原文：按主题路由到 references 下的全部参考文档。",
                ["SKILL.md"],
            ),
        ],
    }]
}

/// 1.9.0 新能力：默认状态、用法、代价与演示入口。
///
/// MCP、Android、TUI、热更新、外部 Surface 依赖真实终端/设备/调试器，无法在文档站里
/// 点一下演示，因此以「专题文档 + 本地命令 + 示例工程」为主，这里给出摘要与入口。
pub(super) fn release_sections() -> Vec<Section> {
    vec![Section {
        title: "1.9.0 新特性",
        pages: vec![
            guide!(
                "MCP 与控制通道",
                "把命令注册表暴露给脚本、编辑器插件与 AI 客户端；默认关闭，命令默认不暴露。",
                "docs/mcp.md",
                &[
                    block(
                        "默认状态",
                        "mcp / control_channel 模块由 control-channel feature 门控，核心 crate 的 default 不包含它；运行期也没有自动启动，必须显式调用 start_control_channel 或 McpServer::start_stdio。命令默认 RemoteExposure::Hidden，不进 tools/list，tools/call 按未知工具拒绝；必须显式标 Allowed 或 Confirm 才暴露。",
                    ),
                    block(
                        "好处",
                        "复用命令注册表：一条 CommandDescriptor 就是一个 MCP 工具，描述与参数 Schema 自动生成；默认安全（Hidden 默认、Confirm 需显式确认、TCP 只绑回环并带密钥）；请求统一回主线程执行；MCP 走 stdio 不开端口、不分发密钥。",
                    ),
                    block(
                        "代价与风险",
                        "启用 MCP 后 stdout 只能输出 JSON-RPC，日志必须改走 stderr/文件；只实现 initialize / tools/list / tools/call 最小子集，结果只有文本；读线程逐行阻塞、一次一个请求，耗时命令会卡住会话与 UI；Confirm 只检查 params.confirm == true，不是用户授权，恶意客户端可以自己带上；没有审计；control-channel 隐含 tokio 依赖。",
                    ),
                    code(
                        "启动与暴露命令",
                        "启动 MCP 服务端并持有句柄；命令用 with_remote_exposure 声明级别。注意 confirm 放在 tools/call 的 params 顶层，不是 arguments 里。",
                        "use rgpui::mcp::McpServer;\n\nlet _mcp = McpServer::start_stdio(cx)?; // 持有句柄；stdout 只留 JSON-RPC\n\nCommandDescriptor::new(\"automation_demo::Increment\", \"增加\")\n    .with_description(\"把计数器加一\")\n    .with_remote_exposure(RemoteExposure::Allowed)",
                    ),
                    block(
                        "如何关闭 / 收窄",
                        "彻底不编译：不启用 control-channel feature；不启动：不调用 start_stdio（示例不传 --mcp）；运行中停止：drop 句柄，读线程通常要等客户端关闭 stdin 才退出；只关部分命令：保持默认 Hidden，只给必要命令标 Allowed，破坏性命令标 Confirm 或不暴露。",
                    ),
                    code(
                        "演示",
                        "suite_gallery 的 automation demo 注册了 Increment / Decrement / Reset 三条 Allowed 命令，窗口计数器随调用变化；终端打印控制通道地址与密钥。",
                        "cargo run -p showcase --bin suite_gallery -- automation\ncargo run -p showcase --bin suite_gallery -- automation --mcp",
                    ),
                ]
            ),
            guide!(
                "终端后端 rgpui-tui",
                "把终端当帧缓冲：Scene 在 CPU 光栅化成 RGBA，经图形协议或真字符输出，同一套 rgpui 代码跑在终端里。",
                "docs/tui-backend.md",
                &[
                    block(
                        "默认状态",
                        "rgpui-tui 是独立 crate；rgpui-platform 的 tui feature 默认关闭，默认构建不引入终端依赖；TUI 是运行时输出模式而非 OS 平台，框架不会按 target_os 自动替换 GUI 后端，必须显式选择 tui_application() / tui_platform()。",
                    ),
                    block(
                        "好处",
                        "一份代码多端运行；不需要 GPU，适合 SSH、容器、CI；六种输出模式按终端能力降级，Hybrid 把 KGP 像素层与真字符文本层同屏叠加，兼顾视觉与可选中复制；终端原生可用性完整（鼠标、焦点、bracketed paste、OSC 52 写入、panic 恢复）；KGP 模式有脏矩形 tile 缓存，静态帧零输出。",
                    ),
                    block(
                        "代价与局限",
                        "图形协议取决于终端：tmux / screen / Windows Terminal 默认 Text，Hybrid 需显式开启；字符格尺寸默认 10×20，建议用 RGPUI_TUI_CELL 指定；iTerm2 / Sixel 无 z-order 只能整帧重画；Text 模式无像素精度；多窗口同屏、Scene::Surfaces 光栅化、OSC 52 读取、IME 未实现；没有窗口关闭按钮。",
                    ),
                    code(
                        "接入",
                        "通过 rgpui-platform 的 tui feature 暴露 tui_application；open_window 与 Render 代码与桌面端完全一致。",
                        "rgpui_platform::tui_application().run(|cx: &mut rgpui::App| {\n    rgpui::theme::init(cx);\n    cx.open_window(Default::default(), |window, cx| {\n        cx.new(|cx| HelloView::new(window, cx))\n    })\n    .unwrap();\n});",
                    ),
                    block(
                        "模式与环境变量",
                        "RGPUI_TUI_MODE 可选 kitty / hybrid / iterm2 / sixel / text / ansi；RGPUI_TUI_CELL 指定字符格像素；RGPUI_TUI_FONT 指定字体；RGPUI_TUI_SUBPIXEL 开启亚像素；RGPUI_TUI_ALTERNATE=1 进入备用屏；RGPUI_TUI_AUTO_QUIT_MS 用于自动退出验收。程序内用 detected_render_mode() 查询实际模式。",
                    ),
                    code(
                        "演示与关闭",
                        "不启用 tui feature 即不引入终端依赖；不调用 tui_application 仍走桌面后端；运行时可用 RGPUI_TUI_MODE=text 强制纯字符。统一 CLI 的 rgpui term 提供 doctor / mode / examples / example / run，run 注入 RGPUI_BACKEND=tui 与 RGPUI_TUI_* 环境变量。",
                        "rgpui term doctor\nrgpui term mode\nrgpui term examples\nrgpui term example showcase --mode hybrid --cell 10x20 --auto-quit-ms 1200\nrgpui term run --package rgpui-tui --example hello",
                    ),
                ]
            ),
            guide!(
                "Android 移动端",
                "同一套 rgpui 应用构建成 Android APK 跑在真机；iOS 只做结构预留。",
                "docs/mobile/android-guide.md",
                &[
                    block(
                        "默认状态与好处",
                        "移动端代码在 rgpui-android / rgpui-ios 平台 crate 中，按 target_os 条件编译，桌面构建不受影响；Android 需要宿主工程与 NDK 工具链。触摸优先适配（44pt、无 hover、安全区）、无障碍 API 30+ / API 28 降级、PlatformView 独立 PopupWindow、通知 / SAF、frame_pacer 与热更新链路均已真机验收。",
                    ),
                    block(
                        "代价与边界",
                        "环境门槛高（JDK、SDK、NDK、target、cargo-ndk、llvm-strip、真机），先用 rgpui doctor android 体检；debug .so 约 511MB，需 llvm-strip --strip-debug 降到约 75MB；中文 IME 组合串与删除边界待联调；升级 rgpui 后用 rgpui android sync 同步框架胶水 Java（会覆盖胶水文件）；热更新不支持 iOS；不同厂商 ROM 可能有差异。",
                    ),
                    code(
                        "用 CLI 上手",
                        "rgpui 覆盖环境检查、生成骨架、构建、安装、运行与配置；项目根目录需同时有 Cargo.toml 与 android/。",
                        "cargo install --path crates/rgpui-cli\nrgpui doctor android\nrgpui new my_app\nrgpui android run\nrgpui android sync --dry-run",
                    ),
                    block(
                        "演示与关闭",
                        "最小工程 examples/hello_mobile；跨端基础能力实验室 examples/mobile_lab（桌面与 Android 共用一份源码）；只构建桌面时不安装 CLI、不启用 Android 目标即可，不会链接移动端代码。",
                    ),
                    block(
                        "详细文档",
                        "环境、Manifest、Gradle、签名、编译、底层 API、FAQ 见 docs/mobile/android-guide.md；CLI 命令与 rgpui.toml 见 docs/cli.md 与 docs/mobile/cli-guide.md；触摸 UI 规则见 rgpui-book 第 12 章。",
                    ),
                ]
            ),
            guide!(
                "热更新 Hot Reload",
                "框架级热更新：subsecond 补丁 dylib + devserver 推送 + 自动重绘，改函数体不重启且保留状态。",
                "docs/hot-reload.md",
                &[
                    block(
                        "默认状态",
                        "hot-reload feature 默认关闭，仅调试构建生效；非调试构建、未开 feature、无 devserver 环境变量时 connect() 是空操作，可以长期留在代码里。Windows / Linux / Android 链路已打通，iOS 明确不支持。",
                    ),
                    code(
                        "应用侧两处改动",
                        "connect() 必须在 open_window 之前显式调用；feature 只走 [features] 转发，不要直接写进 [dependencies]，否则 release 也甩不掉。",
                        "rgpui::hot_reload::connect(); // 在 open_window 之前\n\n[features]\nhot-reload = [\"rgpui/hot-reload\"]",
                    ),
                    block(
                        "启动方式",
                        "仓库示例用 scripts/rgpui-dev.sh <bin> [port]；不依赖 dx 时用 rgpui dev serve / rgpui dev watch；Android 真机下发用 rgpui android dev；自有 server 可用 connect_at 或 RGPUI_DEVSERVER_ADDR 指定地址。",
                    ),
                    block(
                        "边界",
                        "只 patch tip crate；结构体改动由编辑守卫拦截并自动重启；macOS 仍缺重绘钩子；已知问题 P1–P13（如补丁延迟、失败可观测性弱）与实测数据见 docs/hot-reload.md。",
                    ),
                ]
            ),
            guide!(
                "自适应应用骨架",
                "布局断点按窗口可用宽度与运行时输入形态决定，不按设备类型；一套导航数据自动切换底栏 / rail / 抽屉。",
                "examples/mobile_lab/src/lib.rs",
                &[
                    block(
                        "断点与输入形态",
                        "WindowSizeClass：compact < 600、medium 600–839、expanded ≥ 840 逻辑像素；InputModality：touch / mouse / keyboard，由窗口事件自动更新。触摸命中区 44pt、鼠标 32pt，用 mobile::touch_target() 读取；IS_MOBILE 只保留给系统栏/平台 API，不参与布局分支。",
                    ),
                    block(
                        "组件",
                        "AppShell 应用壳按档位切底栏 / 图标 rail / 常驻抽屉；AppBar 统一顶栏（标题、副标题、动作、底部附加行、顶部安全区）；NavRail / BottomNav / DrawerNavigation 消费同一个 NavDestination；StyleFamily 提供 Material / Cupertino 两套度量与形状，由主题与平台选择。",
                    ),
                    code(
                        "AppShell 最小用法",
                        "业务只声明目的地和页面内容，不需要维护两套组件树。",
                        "use rgpui::components::app_shell::AppShell;\nuse rgpui::components::bottom_nav::BottomNavItem;\n\nAppShell::new(\"shell\")\n    .destinations([\n        BottomNavItem::new(\"system\", IconName::Info, \"系统\"),\n        BottomNavItem::new(\"files\", IconName::Folder, \"文件\"),\n    ])\n    .selected(selected)\n    .on_select(on_select)\n    .title(\"Mobile Lab\")\n    .content(content)",
                    ),
                    block(
                        "规则与演示",
                        "触摸优先的完整规则（44pt 命中区、无 hover 替代通道、窄屏布局）见 rgpui-book 第 12 章；示例 examples/mobile_lab 用一份源码同时跑桌面与 Android。AppShell 负责主导航形态，页面内部布局仍需按 WindowSizeClass 自己分支。",
                    ),
                ]
            ),
            guide!(
                "外部 Surface 与视频",
                "把不属于本进程渲染的帧贴进窗口：Linux dma-buf、Windows D3D12 共享纹理、macOS CoreVideo 统一到 SurfaceSource。",
                "crates/rgpui/src/elements/surface/mod.rs",
                &[
                    block(
                        "组成",
                        "SurfaceSource 描述外部帧来源与格式类别（Rgba8 / Bgra8 / Nv12 / P010 / I420）；SurfaceFramePool 用租约管理 3 槽帧池与 present 延迟归还；SurfaceProducer / StaticSurfaceProducer 是生产者 seam；PlaybackClock 提供墙钟节拍；SurfaceInputMapper 映射输入；format_kind / color_space / to_rgb 表达逐帧色彩语义。",
                    ),
                    block(
                        "平台能力",
                        "Windows：DXGI 共享纹理导入 + 同设备快路径 + D3D12 fence 跨 API 同步 + NV12/P010 GPU 转色（surface_yuv 着色器）；Linux：wgpu 同设备纹理与单平面 dma-buf 零拷贝导入；元素侧用 window.paint_surface(bounds, source) 把帧贴进窗口。",
                    ),
                    code(
                        "演示",
                        "media_gallery 的 video_texture / video_texture_borrowed 页用 SurfaceProducer seam 跑合成彩条动画，演示跨设备导入与绘制。",
                        "cargo run -p showcase --bin media_gallery",
                    ),
                    block(
                        "边界",
                        "明确不做：多平面 dmabuf、macOS / Web / Android 的设备借出、macOS 设备身份、guest 模式；TUI 后端尚未光栅化 Scene::Surfaces。",
                    ),
                ]
            ),
            guide!(
                "编辑器长行与宿主钩子",
                "无软换行等宽长行只 shape 可见横向窗口，并为宿主提供更多编辑器接入点。",
                "docs/editor-input-guide.md",
                &[
                    block(
                        "长行优化",
                        "LongLineIndex + 缓存让无软换行等宽长行只 shape 可见横向窗口；tab、宽字符、RTL、比例字体、软换行按回退规则走常规排版，避免超长行拖慢整个文档。",
                    ),
                    block(
                        "新宿主钩子",
                        "按字节范围读 style runs、可见行样式提供者、宿主搜索匹配器与补全插入处理器、固定行 sticky scroll、缩进引导线、hover 开关、离屏编辑入口、surround_selection 与配对规则探针。",
                    ),
                    code(
                        "演示与选型",
                        "tools_gallery 的 editor 页展示行操作、多光标、粘性顶栏、搜索面板、LSP 等；EditorInput / EditorMetrics 用于 Word / Markdown / Excel 文档内联编辑，可点击对比见「基础组件 → 编辑器输入 EditorInput」，选型详见 docs/editor-input-guide.md 与 rgpui-book 第 18 章。",
                        "cargo run -p showcase --bin tools_gallery\ncargo run -p showcase --bin form_gallery",
                    ),
                ]
            ),
            guide!(
                "无头工具链与 CLI",
                "编辑守卫、无头自检并入统一 CLI；检查器元素树带出可见文本，无头导出可替代截图排查内容。",
                "skills/rgpui/references/tooling.md",
                &[
                    block(
                        "CLI 变化",
                        "编辑守卫并入 rgpui dev（serve / watch / jump），原独立 rgpui-hot-guard 与 dx 启动器移除；无头自检并入 rgpui scene，转发 --scene/--snap/--tree/--script/--trace 给 rgpui-tooling；场景注册表仍由应用自己提供，rgpui-tooling 保留为库。",
                    ),
                    code(
                        "常用命令",
                        "工具链不进入应用默认构建；先安装 rgpui CLI。",
                        "cargo install --path crates/rgpui-cli\nrgpui scene --tree\nrgpui scene --snap\nrgpui dev serve",
                    ),
                    block(
                        "检查器文本",
                        "新增 Element::inspector_text()（Text / &'static str / SharedString），没有独立节点的文本上提到最近的已记录祖先；SnapshotNode 增加 text 字段（None 不序列化），inspector_tree_text 每行附 = \"内容\"；rgpui-tooling --tree 导出前调用 Window::force_a11y_active_for_test，无头下 a11y 不再恒为 null。",
                    ),
                    block(
                        "怎么读页面",
                        "读页面的正确顺序、当前拿不到什么、与 Inspector 的分工见 skills/rgpui/references/tooling.md；inspector 在 debug_assertions 下启用。",
                    ),
                ]
            ),
            guide!(
                "rgpui CLI 使用指南",
                "独立开发工具：环境体检、项目生成、多平台构建运行、配置、热更新与无头场景入口；不安装就不参与。",
                "docs/cli.md",
                &[
                    block(
                        "默认状态与安装",
                        "rgpui-cli 是独立工具 crate，不进入应用依赖图，不安装就不存在；没有守护进程，只有手动执行才运行。安装：cargo install --path crates/rgpui-cli，产出命令 rgpui（另有内部链接垫片 rgpui-linker）。旧文档里的 cargo rgpui 需要额外的 cargo-rgpui 可执行文件，本 crate 不提供，请直接执行 rgpui。",
                    ),
                    block(
                        "好处",
                        "一个二进制覆盖 doctor / new / config / dev / scene 与平台子命令；失败项给出修复建议；平台能力用 Platform trait + 注册表扩展；scene 透传退出码并关闭 stdin，适合 CI；不侵入应用，卸载后项目仍是普通 Cargo 工程。",
                    ),
                    block(
                        "代价与风险",
                        "依赖外部工具链（Android 需 JDK/SDK/NDK/cargo-ndk/llvm-strip/Gradle/adb；桌面需 Rust 与系统工具链）；android init --force 与 android sync 会覆盖框架管理文件或胶水 Java；build 调 cargo ndk 与 gradlew 可能联网下载依赖，dev serve 监听本地端口并启停应用；热更新只 patch tip crate；doctor 有失败项也返回退出码 0；iOS 只有 doctor，build/run 报错。",
                    ),
                    code(
                        "命令总览与上手",
                        "顶层命令 + 平台子命令；Android install 只安装已构建 APK，run 才是构建+安装+启动+logcat。",
                        "cargo install --path crates/rgpui-cli\nrgpui doctor android\nrgpui new my_app && cd my_app\nrgpui android run\nrgpui config show\nrgpui scene --list\nrgpui dev serve --bin hello",
                    ),
                    block(
                        "配置与关闭",
                        "优先级：CLI 参数 > 项目 ./rgpui.toml > 全局 <config-dir>/rgpui/config.toml > 内置默认；配置分 [project] / [android] / [scene] 三段。关闭即不运行或不安装：cargo uninstall rgpui-cli，删除项目 rgpui.toml 与全局配置即可，不影响应用构建与运行。",
                    ),
                ]
            ),
        ],
    }]
}
