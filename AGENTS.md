# AGENTS.md - rgpui 开发指南

本文件是仓库规则的唯一落点：记录过去改动踩过的坑和必须守住的约束，不重复框架原理。框架怎么工作读源码与 `docs/`；组件怎么选读 `docs/rgpui-book/10-component-picker.md` 与 `skills/rgpui/references/`；合并标准读 `CONTRIBUTING.md`。本机 Windows 控制台默认 GB2312：含中文输出的 PowerShell 命令先切 UTF-8；文本读取优先用 Read / Glob / Grep。

## 项目结构与分层

- `crates/rgpui`：核心框架——元素、输入、编辑器、动画、手势、滚动物理、可访问性等；charts、effects、qr-code、tokio、webview 等按 feature 门控。`Platform` / `PlatformWindow` trait 在 `crates/rgpui/src/platform.rs`。
- 平台后端：`rgpui-windows` / `rgpui-macos` / `rgpui-linux` / `rgpui-web`；`rgpui-platform` 按目标选择后端，示例经 `rgpui_platform::application()` 启动。
- 独立库：`rgpui-markdown`、`rgpui-term`、`rgpui-3d`、`rgpui-render`、`rgpui-dom`、`rgpui-character`；工具链：`rgpui-cli`（bin `rgpui`）、`rgpui-macros`、`rgpui-wgpu`。
- 增强库边界：`rgpui-render` 等增强 crate 只依赖 `rgpui` 公开 API，核心不依赖增强库、不为特效等增强能力新增核心组件/API；新增强优先做成独立 crate（写法见 `docs/extension-crates-guide.md`）。
- `examples/`：同根 workspace，showcase 一个功能一个 bin。`assets/`：字体与图标。
- 版本线：1.9.0 在 `feat/1.9.0` 上开发，移动端已并入，先不合 main。CI 用 `--offline`，新增依赖前确认本地缓存与 CI 都能拉到。

## 常用命令

```bash
cargo check -p <pkg>                                    # 日常：只查受影响 crate
cargo test -p <pkg> <test_name>                         # 日常：只跑相关用例
cargo fmt --all                                         # 提交前格式化
cargo clippy --workspace --all-targets --offline -- -D warnings   # 提交 / CI 门禁
cargo check --workspace                                 # 仅跨 crate 兼容性、提交门禁、CI
cargo test --workspace                                  # 仅合并前 / CI
cargo test -p rgpui --test guards                       # 改组件索引/示例/平台 trait 后必跑
python scripts/project-health.py deps                   # 按需体检，clean 默认只读
```

命令从窄到宽，能小不大；只改注释、文档、UI 样式不做无意义编译。工程体检 `deps` / `timings` / `clean` 按需跑，不进 CI。

Android 构建档位：`rgpui android build/run --profile <NAME>` 支持任意 Cargo profile 名，`crate::build::resolve_profile` 统一决定优先级（CLI > `[android] profile` > `--release`）与打包类型（`dev` → assembleDebug，其它档位 → assembleRelease）；自定义档传给 `cargo ndk --profile <name>`，不再叠加 `--release`。新增配置字段时必须同步 `AndroidConfig` 的 merge / print_effective / 默认模板与 `new.rs` 的初始化。

## 功能：组件库索引

写 UI 前先查组件速查表；表内已有控件必须用现成组件，禁止用 `div` / `Button` 手搓同类行为（开关 `Switch`、页签 `TabBar`/`ToggleGroup`、提示 `Tooltip`、弹窗 `Dialog`、卡片 `Card`、滚动 `Scrollable`、长列表 `VirtualList`、左导航 `Sidebar`、文件菜单 `Backstage`、可停靠面板 `TaskPane`）。下表第一列是子系统名，**必须与 `examples/showcase/coverage.toml` 的表键一致**（守卫校验，见文末结构完整性检查）；详细 API 见 `skills/rgpui/references/` 与源码。

| 子系统 | 模块 | 关键类型 |
|--------|------|----------|
| 滚动 | `elements/scroll/` | `Scrollable`、`Scrollbar`、`ScrollHandle` |
| 基础元素 | `elements/` | `Button`、`Checkbox`、`Radio`、`Switch`、`Slider`、`Spinner`、`Skeleton`、`Badge`、`Tag`、`Separator`、`Kbd`、`Tooltip`、`Icon`、`Avatar`、`Alert`、`Breadcrumb`、`Card`、`Typography`、`Toggle` |
| 表单 | `form/` | `Form`、`Field`、`Questionnaire`、`QuestionnaireState`、`QuestionStep`、`QuestionnaireEvent` |
| 差异查看器 | `components/diff.rs`（`diff` feature） | `DiffState`、`DiffView`、`DiffLine`、`DiffLineKind` |
| 输入 | `input_ui/` | `Input`、`MaskedInput`、`NumberInput`、`PasswordInput`、`TextArea`、`InputState` |
| 编辑器 | `input_ui/editor/`（`editor`，蕴含 `lsp`） | `EditorState`、`Editor`；行操作/多光标/括号匹配、LSP（诊断/格式化/重命名/跳转/签名/高亮/语义）、片段、行内提示、粘性顶栏、多语言注册表、gutter、Minimap、Vim、CodeLens |
| 菜单 | `menu/` | `PopupMenu`、`ContextMenu`、`DropdownMenu`、`Popconfirm`、`MenuBar`、`HoverCard`、`Notification`、`Toast`、`NativeMenu` |
| 对话框 | `dialog/` | `Dialog`、`AlertDialog`、`DialogHeader/Content/Footer`、`FocusTrapElement` |
| 列表/表格/标签页 | `list/`、`table/`、`tabs/` | `List`、`VirtualList`、`UniformList`、`DataTable`、`TabBar`、`Accordion` |
| 电子表格网格 | `sheet_grid.rs`（`spreadsheet`） | `SheetGrid`、`SheetGridState`、`SheetDelegate`、`CellRef`、`CellRange` |
| 标题栏/扩展 | `title_bar/`、`components/` | `TitleBar`、`SplitPane`、`CommandPalette`、`ImageViewer`、`Sidebar`、`Select`、`ComboboxState`、`DatePickerState`、`ColorPickerState`、`Pagination`、`Timeline`、`Carousel`、`DockArea` 等（`charts`/`effects`/`qr-code`） |
| 动画/手势/物理 | `animation/` | `Spring`、`GestureDetector`、`ScrollPhysics` |
| 对话 | `chat/` | `ChatView`、`Message`、`Prompts`、`Suggestion`、`ThoughtChain`、`Attachments`、`Sources`、`Sender`、`Bubble` |
| 剪贴板 | `platform.rs` | `ClipboardItem`、`ClipboardEntry`、`ClipboardString`、`ClipboardFormat`（HTML/RTF/CSV/自定义 MIME，`new_html`/`new_rtf`/`new_with_format`） |
| 富文本 | `rich_text.rs` | `RichTextDoc`、`Paragraph`、`Run`、`RichTextHistory`、`Annotation`、`Footnote`、`RichTable`、`RichSection`、`RichText` |
| Ink 笔迹 | `ink.rs` | `InkLayer`、`Stroke`、`InkPoint`、`InkStyle`、`InkTool`、`InkDocument`、`InkLayerElement` |
| 缩略图排序器 | `sorter.rs` | `Sorter`、`SorterState`、`SorterDelegate`、`SorterEvent` |
| 动画时间线 | `anim_timeline.rs` | `Timeline`、`Track`、`Keyframe`、`Interpolation`、`TimelineState`、`TimelineView` |
| 色板 | `components/color_palette.rs` | `ColorPalette`、`theme_palette`、`color_name_palette`、`ColorPickerState` |
| 屏幕取色 | `eyedropper.rs`（`screen-capture`） | `EyedropperResult`、`open_eyedropper` |
| 多文档界面 MDI | `mdi.rs` | `MdiState`、`MdiArea`、`MdiWindow`、`MdiFrame`、`MdiTab`、`MdiLayout` |
| 任务窗格 | `task_pane.rs` | `TaskPaneState`、`TaskPane`、`TaskPaneStack`、`TaskPaneStackState` |
| 画布语义 | `canvas_a11y.rs`（+ `elements/canvas.rs`） | `CanvasNode`、`CanvasSemantics`、`CanvasActionHandler`、元素 `.a11y` |
| 双向文字 bidi | `bidi.rs`（+ `style.rs`、`rgpui-dom`） | `TextDirection`、`TextAlign`、`resolve`、`for_locale` |
| 东亚断行禁则 | `line_break.rs` | `BreakClass`、`can_break_between`、行首/行末禁则 |
| 应用套件基座 | `commands.rs` + ribbon/qat/backstage/viewport/sheet_grid/page_view/control_channel/mcp 等 | `CommandRegistry`、`register_command!`、`Ribbon`、`KeyTip`、`QuickAccessToolbar`、`Backstage`、`Viewport`、`SheetGrid`、`PageView`、`ControlChannel`、`McpServer`（feature 门控，仓库内无公式求值引擎） |
| 国际化 i18n | `i18n/mod.rs` | `I18nManager`、`Locale`、`Translation`、`I18nSnapshot` |
| 终端 | `rgpui-term` 的 `terminal*.rs`、`external.rs` | `Terminal`、`TerminalView`（搜索、OSC 8、外接 IO、IME） |
| Markdown 渲染 | `rgpui-markdown/src/{markdown,rich_text,code_block,latex,mermaid,svg_image,toc}.rs` | `Markdown`、`RichBlock`、`RichInline`、`render_blocks*`、`CodeBlock`（`latex`/`mermaid` feature） |

`prelude` 含：`ActiveTheme`、`ElementExt`、`InteractiveElementExt`、`Selectable`、`Sizable`、`StyledExt`、`FluentBuilder`。

## 开发

- 先读代码、理清依赖与调用关系，相关改动一次改完；禁止「改一点就 check 一次」，禁止无意义重复构建（同一份代码连续多次 check、没改代码重复 build、没分析错误就换命令试）。
- 禁止无明确理由 `cargo clean` 或删除 `target/`；只有缓存损坏、产物与配置冲突、用户明确要求、或有证据表明清理能解决时才考虑，先说明原因、优先局部清理。
- 平台能力要么在所有后端实现，要么在 PR 里写明哪些后端没做、为什么，并列出未测试的平台；macOS 编译通过不代表 Linux / Windows 的对应代码被检查过，Linux 的 `x11` 与 `wayland` feature 要分别验证。
- **加 `Platform` / `PlatformWindow` 方法必须同时加 `App` 包装和一个真实调用点**——否则应用层一行都调不到（守卫校验）。权限统一走 `App::check_permission` / `request_permission`，不为单个类别加特例。平台专属辅助函数放平台 crate，不放核心。
- 各后端回调触发时机不同（如 Wayland 不是每次 configure 都发 resize），不要假定一个后端的顺序适用于另一个。
- 枚举匹配穷举框架自己定义的每个变体（事件、光标样式、窗口状态），`_` 会掩盖需要后端处理的新变体；整数、字符串、OS 常量和其他 crate 的枚举可以用通配符。手写 `PartialEq` / `Hash` / 缓存键时解构结构体，让新增字段直接编译失败，而不是留下过期缓存。
- 标识符和 key 用 newtype，不用裸 `String` / `SharedString`；调用点会读成 `foo(true, false)` 的布尔参数改成枚举。平台与 FFI 入参在边界解析成精确类型，不要校验完还把原值传下去。
- 不要信任 OS 的可空性标注：AppKit / Win32 文档写非空的 API 也会返回 null。`unsafe` 块逐个写 `// SAFETY:` 前置条件，不要只因函数体里有 `unsafe` 就把函数标成 `unsafe fn`。
- 不要在 OS 回调里同步更新 `App` 或窗口——Win32 / AppKit 会在 GPUI 正在更新时重入过程与代理，造成双重借用 panic 或死锁；把工作推迟到前台执行器。前台线程不做阻塞式 OS 调用（XPC、通知、模态对话框、凭据存储、字体刷新）。后台工作用 GPUI 执行器，确需独立线程时用 `BackgroundExecutor::dedicated()`，让测试调度器能驱动。
- 有模式或阶段的逻辑（拖拽、IME 组合、滚动模式、请求重试）写成显式状态机：一个 `enum State` 只携带该状态下有效的数据，一个 `step` 返回 effect 而不是直接执行；不要靠一堆布尔、`Option`、时间戳的组合编码状态。
- 所有函数中文注释（`///` 公开 API，`//` 内部逻辑）。改公开 API 同步改 `skills/rgpui/references/`（AI 唯一自动加载的 API 地图，每个符号都要能在源码里 grep 到）；`readme.md` 面向人类、本文件面向约束。

> `--workspace` clippy / check 是提交与 CI 门禁，提交节点跑一次即可，与日常针对性验证不矛盾。改到 feature 门控文件时至少跑一次全量，单包 `--lib` 会漏掉只在某 feature 下编译的代码。

## 测试

- 只跑受影响 crate 与直接相关用例；已通过且代码 / 条件没变的不重跑；只有确认跨 crate 兼容性或合并前才 `--workspace`。
- 修 bug 先写回归测试并确认它失败，再改代码并确认通过；要驱动真实事件序列，而不是直接调用被修的函数。新测试第一次通过还不能说明它在检查什么——手动破坏被测代码（反转条件、丢掉调用、提前返回），看测试是否失败，再还原。
- 不在测试里断言墙钟时长，不靠 `sleep` 等待、排序或让时间流逝；等 channel / barrier / task，或推进测试调度器的时钟。只有被测行为本身就是真实耗时（超时、性能采样）才允许 sleep，且只断言下界。
- `#[cfg(test)]` 模块放在文件末尾、所有非测试代码之后，不要夹在被测试项之间。测试专用 helper 用 `cfg(any(test, feature = "test-support"))` 门控，需要区分测试行为时用 `cx.is_test()`，不要用 `cfg(feature = "test-support")`——应用可能把它编译进生产包。
- 完成改动后：分析影响范围 → 选最小必要验证 → 一次性执行 → 按结果修复 → 汇报改动、已执行检查与未验证部分；没跑就如实说明，不得声称验证通过。

## 提交与推送

提交前 `cargo check --workspace` + `cargo fmt --all` + 相关包 clippy，无错误警告。合入 main 走 PR（分支 `feat` / `fix` / `refactor` / `chore` 加主题名，Squash，Conventional Commits 标题）；`main` 未开分支保护，靠自觉等 CI 全绿，`gh pr merge --squash` 别加 `--auto`（无保护时不等检查直接合）。版本分支（`feat/1.9.0`）直接提交并推送，不为合入版本分支开中间 PR；等 CI 时别反复 push 刷运行。CI（`.github/workflows/ci.yml`）：三平台矩阵跑 clippy + test，feature 组合单独 check，fmt 在 hygiene job，另有 wasm（nightly）与 android-apk job（ios 暂停）；同分支 push / PR 共用 concurrency 组。

仓库是公开的：不要提交密钥、凭据文件内容、家目录或临时路径、机器名、私有会话与聊天记录、内部文档原文、代理交接笔记和原始日志。提交前检查暂存区的敏感路径。

## 其他规范

### 结构完整性检查（重构/提交前）

只列结构性检查项；编译命令、测试范围、提交门禁见「开发」「测试」「提交与推送」。

1. 中文注释未删；无 `#[allow(dead_code)]`。
2. `Platform` / `PlatformWindow` 方法都在且有真实调用点；`mouse_passthrough` / `WindowKind::Overlay` / Mica / `tray.rs` / `single_instance` 都在。
3. `tray`、`desktop_pet`（`_3d`）、`hello_mobile` 示例可编译。
4. 应用套件模块齐全（`commands.rs` + ribbon/keytips/qat/mini_toolbar/backstage/viewport/guides/formula_bar/sheet_grid/page_view/object_toolkit/control_channel/mcp），`ribbon` / `viewport` / `spreadsheet` / `document` / `control-channel` feature 两侧可编译。
5. 旧 crate（`rgpui-ui` / `rgpui-tokio`）未复活；`rgpui-markdown` 在，`pulldown-cmark = "0.13"`。
6. feature 组合按需通过：`charts,effects,qr-code`、`tokio`、`control-channel`、`webview`、`screen-capture`、`dom-backend`、`bench`、`ribbon,viewport`、`spreadsheet`、`document`，以及 markdown 的 `latex` / `mermaid` / `syntax-highlight` / `tree-sitter-*`（16 语言）。
7. 发版：全部 `publish = true` 的 crate 各跑一次 `cargo publish --dry-run`（先 `rgpui` 后消费方）；无 dev 循环依赖（测试放消费方 `tests/`）。
8. 改控制通道 / MCP 后跑 `cargo test -p rgpui --features control-channel --lib` 与 `cargo test -p showcase --bin automation`、`--bin app_suite`（`CommandRegistry::validate()` 为空）。
9. 长列表（>100 行）用 `uniform_list`（等高，必须 `.h_full()` / `flex_grow()`）或 `v_virtual_list`（不等高），不得逐行 `div`；见 `skills/rgpui/references/scroll.md`。
10. 守卫 `cargo test -p rgpui --test guards`：文档围栏、组件索引 ↔ coverage.toml ↔ 模块/bin、bin `required-features`、图标清单、平台方法真实调用点、禁 `todo!/unimplemented!`、prelude 不遮蔽 crate 根；改组件索引/覆盖表/示例 bin/文档示例/平台 trait 后必须跑。
11. 移动端：`rgpui-android` 实际后端、`rgpui-ios` 占位（0.0.1，不参与解析）；`TargetPlatform` 分支齐全、`hello_mobile` 可 check；新平台照 `docs/mobile/mobile-dev-plan.md` §7.3 加 crate。

### 跨平台注意

Windows 本地 `cargo check` 不编译 macOS / Linux 的 `cfg` 代码，靠 CI 矩阵兜底。`cargo hack check --each-feature` 可用；`scap` / `screen-capture` 已可启用。Linux 缺 GTK 系系统库时 `cargo check --workspace` 会卡在 `glib-sys`：先 `sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libglib2.0-dev`；装不了就只能 `cargo check/clippy -p rgpui-linux --all-targets`（**不能替代 workspace**），`x11rb` 纯 Rust 不需 libx11-dev；诊断日志用 `rgpui::init_logging()` + `RUST_LOG`。

### Web/WASM 开发

nightly + `wasm32-unknown-unknown` + `rust-src` + `trunk`；Web 示例是独立子 crate（含 `trunk.toml`、`.cargo/config.toml`、`rust-toolchain.toml`），入口 `#![cfg_attr(target_family = "wasm", no_main)]` + `#[wasm_bindgen(start)]` 调 `rgpui_platform::web_init()`。限制：剪贴板 None、文件对话框/托盘/原生菜单不可用、tree-sitter 不可用、图标 CDN 下载；原生文本走 `dom-backend` + `set_dom_layer_enabled(true)`（见 `docs/web-dom-backend-usage.md`）。

CLI 入口：`rgpui web doctor / build / run`，`--release` / `--profile <NAME>` / `--features` 映射到 trunk（`--cargo-profile`），产物在 `dist/`。**`[lib].name` 必须与 bin 名不同**，否则 trunk 报 `found more than one target artifact`；`rgpui new` 默认生成 `<包名>_lib`，桌面 / Web 入口也按这个 crate 名引用（带连字符的 package 名不是合法 Rust 路径），并生成 `index.html` + `trunk.toml`，新增 Web 文件必须同步进 `new.rs` 模板。已有项目改名时须同步 Android `.so` 名、`AndroidManifest.xml` 的 `android.app.lib_name` 与 Java `loadLibrary`——CLI 读 `[lib].name`，不在文件名上猜。

### 编码技能

`skills/rgpui/SKILL.md` 是路由表（指向 `references/*.md`），仓库根 `skills/` 不是 CLI 扫描路径，本仓以 Qoder 插件暴露（`.qoder-plugin/plugin.json`）。自检 `qodercli plugins validate .`，安装 `qodercli plugins install <仓库路径> --scope user`（改技能后重跑同一命令刷新）；项目级发现可建联接 `.qoder\skills` → `skills`（但 `.gitignore` 忽略 `.qoder/`，要团队共享需豁免）。frontmatter 的 `description` 要覆盖全部任务面，路由表「何时加载」写具体类型名/命令；手动入口 `/rgpui`。
