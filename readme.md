# rgpui

[![CI](https://github.com/launcher-rs/rgpui/actions/workflows/ci.yml/badge.svg)](https://github.com/launcher-rs/rgpui/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/rgpui)](https://crates.io/crates/rgpui)
[![Docs.rs](https://docs.rs/rgpui/badge.svg)](https://docs.rs/rgpui)
[![License](https://img.shields.io/crates/l/rgpui)](https://github.com/launcher-rs/rgpui/blob/main/LICENSE)

rgpui 是一个 GPU 加速跨平台 UI 框架，支持 Windows、Linux（X11/Wayland）、Web/WASM 与 Android 移动端，并提供不依赖 GPU 的终端渲染后端 `rgpui-tui`。macOS 平台代码保留在仓库中，但项目暂无 macOS 设备，未做真机验证，暂不承诺 macOS 支持。

## 功能特性

### 渲染引擎
- GPU 加速渲染（wgpu 后端，支持 Direct3D 12、Metal、Vulkan、WebGPU）
- 响应式元素系统（Entity-Component 架构）
- 文本渲染（HarfBuzz 排版 + GPU 渲染，亚像素渲染支持）
- 动画系统（Spring、Keyframe、13 种动画组件）
- 手势检测（Tap、LongPress、Pan、Swipe）
- 滚动物理引擎

### 组件库
- **基础**：Button、Checkbox、Radio、Switch、Toggle、Slider、Spinner、Badge、Tag、Separator、Tooltip、Icon、Avatar、Alert、Card、Typography
- **表单**：Form、Field、Input、EditorInput（配套 `EditorMetrics`，Word / Markdown / Excel 文档内联编辑，与静态排版对齐）、MaskedInput、NumberInput、PasswordInput、TextArea
- **菜单**：PopupMenu（含 danger 样式）、ContextMenu、DropdownMenu、MenuBar、HoverCard、Notification、Toast、Popconfirm、NativeMenu（OS 原生弹出菜单，Linux 自动回退自绘菜单）
- **对话框**：Dialog（按标识关闭 `DialogId`）、AlertDialog、遮罩可见性控制
- **列表/表格**：List、VirtualList、DataTable
- **标签页**：Tab、TabBar、无状态 Tabs（值驱动）、Accordion、TabDragDrop（拖拽排序）
- **滚动**：Scrollable、Scrollbar、ScrollHandle、VirtualScroll
- **状态栏**：StatusBar（数据驱动，纯值驱动无实体）
- **搜索**：SearchPanelState
- **聊天**：ChatView、Bubble、MessageScroller、Marker、Prompts、Suggestion、ThoughtChain
- **侧边栏**：Sidebar、SidebarSection
- **导航**：Breadcrumb、Steps、Timeline、Pagination
- **选择器**：Select、ComboboxState、DatePickerState、ColorPickerState、Rate
- **其他**：Carousel、UploadState、TagInput、Skeleton、Kbd

### 应用套件基座（`ribbon` / `viewport` / `spreadsheet` / `document` / `control-channel` feature，默认关闭）
- **命令注册表**（核心，不随 feature 开关）：`CommandDescriptor` / `CommandRegistry`（inventory 全局单例）/ `register_command!` / `App::dispatch_command` / `label_for`，命令面板已接入（`CommandPaletteState::from_registry`）；`validate()` 做命令清单体检
- **Ribbon 功能区**（`ribbon`）：数据驱动 选项卡/分组/大·小·切换·下拉按钮/上下文选项卡，命令按 id 绑定、点击统一派发
- **按键提示 KeyTips**（`ribbon`）：`Alt`/`F10` 逐层键盘导航（先选项卡、再命令），提示键与命令注册表同源
- **快速访问工具栏 QAT**（`ribbon`）：`QuickAccessToolbar` 一排紧凑图标按钮，按命令 id 派发，可置于标题栏/Ribbon 之上
- **迷你工具栏 MiniToolbar**（`ribbon`）：选中后就近浮出的紧凑命令条，与 QAT 共用 `QatItem`，支持绝对定位落点；**不自动绑定编辑器选区**，由应用把 `InputState` 的选区变化接到它（见 `showcase --bin ribbon_gallery --features ribbon -- mini_toolbar`）
- **应用菜单 Backstage**（`ribbon`）：覆盖整窗的文件面板，左导航 + 右内容，页面可为自定义内容或一条命令，`Esc` 关闭
- **视口**（`viewport`）：`Viewport` 屏幕↔文档坐标映射、锚点缩放、平移、`fit`/`center`、滚轮交互
- **标尺 + 对齐参考线/吸附**（`viewport`）：`ruler_ticks` 刻度与 `align` 六锚点吸附（产出参考线）；对象选择把手/缩放旋转/对齐分布见 `object_toolkit`（`SelectionHandles`/`ResizeHandle`）
- **电子表格基座**（`spreadsheet`）：`FormulaBar`（名称框 + `fx` + 公式输入）+ `SheetGrid`（行列头/双轴虚拟化/矩形选区/填充柄/`SheetDelegate`）。**只做 UI 基座与单元格模型，不含公式求值引擎** —— 计算由宿主实现 `SheetDelegate` 自行完成
- **文档基座**（`document`，蕴含 `viewport`）：`PageView` 分页画布 + 页眉页脚 + `PageSetup`/`PageSize`/`PageMargins`/`PageArrangement`/`PageLabels`
- **控制通道 + MCP**（`control-channel`，蕴含 `tokio`/`tokio/net`）：`ControlChannel` 本机 TCP 上的 JSON-RPC（密钥校验）与 `McpServer` stdio 工具面，外部脚本/AI 客户端调同一批命令；示例 `showcase --bin automation`

### 编辑器能力
- **编辑器核心**：EditorState + Editor 组件（右键菜单/查找/行操作/多光标可点）
- **LSP 接线**：补全/悬停/诊断注入 + 防抖触发 + 诊断下划线
- **语法高亮**：Highlighter trait + tree-sitter 后端（Rust/JSON/TOML）
- **片段**：`$1`/`${1:缺省}`/`$0` 子集 + Tab 跳转
- **行内提示**：InlayProvider + 防抖请求 + paint overlay
- **粘性滚动**：大纲范围推导 + 面包屑导航
- **Minimap**：缩略文本 + 可视区高亮 + 点击跳转
- **Vim 模式**：normal/insert/visual 三态
- **CodeLens**：行上透镜 + 点击回调
- **标尺 + 括号彩虹**、搜索弹窗、Gutter 菜单化
- **文档内联编辑**：`EditorInput` + `EditorMetrics`（`rgpui::input_ui::{EditorInput, EditorMetrics}`），把字号、行高、光标宽度、折行内边距、行数一次性写进 `InputState`，让编辑态与静态排版对齐，点击进入编辑不抖动

### 终端（rgpui-term）
- **仿真内核**：Alacritty `Term` + `vte` 状态机，VT100/xterm、256 色与 TrueColor、同步输出
- **两种字节来源**：本地 PTY（`TerminalBuilder::new`）与**外接 IO**（`TerminalBuilder::new_external`：SSH / Telnet / 串口等外部字节流接入，`FeedHandle::feed` 下行、`PtyBoundReceiver` 上行键入与 resize，无本地进程）
- **内容搜索**：`search`（正则）/ `search_literal`（字面量，元字符按原样）+ `search_next` / `search_previous`（覆盖滚动历史、自动回绕），`search_status` / `Event::SearchUpdated` 区分「正则非法 / 无匹配 / 命中」，新输出后按轮次重定位高亮
- **OSC 8 超链接**：链接单元格着色 + 下划线，`Ctrl`/`Cmd` + 点击发 `Event::HyperlinkClick`
- **中文/日文输入**：IME 组合预览留在终端内，确认后按 UTF-16 区间上屏给 PTY
- **其他**：代码块跟踪（`Block`）、输入中间件（`TerminalMiddleware`）、主题热切换、`TerminalElement` 低层渲染元素

### 系统集成
- 系统托盘（图标、右键菜单、窗口隐藏/恢复）
- 全局系统快捷键 + 全局动作 helper（`on_global_action`）
- 开机自启动、系统通知
- 剪贴板（含 Linux Primary Selection、macOS Find Pasteboard）
- 凭据管理（系统密钥链）
- 屏幕捕获（feature-gated）
- 电源管理、网络状态

### 桌面增强
- **国际化**：I18nManager（Global + `load_locale_dir` + 快照回退 + `translate_global`）
- **主题热重载**：ThemeWatcher / ThemeManager / `Theme::apply_named`
- **性能监控**：FPS HUD（帧率/CPU/内存实时监控）
- **Markdown 渲染**：rgpui-markdown（Callout/脚注/代码块 renderer hook）
- **高级渲染扩展**：[rgpui-render](https://github.com/launcher-rs/rgpui-render)（已拆分为独立 Git 仓库与独立发版、不改核心；矢量 SVG 渐变/发光/流光/扫光特效，GPU 路径绘制；借窗口设备 + 离屏纹理呈现的 `GpuContext`、关键帧时间轴 `anim`、RTT 后处理链 `effects`、2D 精灵批 `sprite`、确定性粒子系统 `particle`；规划 Shader、GPU 实例化与 Lottie）

### 平台特有
- **Windows**：Mica/Acrylic 毛玻璃、鼠标穿透（NCHITTEST）、自动启动、窗口扩展样式
- **macOS**（代码保留，暂无设备验证）：标签页管理、红绿灯按钮、Dock 徽标、系统字符面板
- **Linux**：X11/Wayland 双后端、CSD、layer-shell。下游应经 `rgpui_platform::application()` 启动（或显式开启 `rgpui` 的 `wayland`/`x11` feature），否则会静默退化成无头后端；构建需 `libwebkit2gtk-4.1-dev` / `libgtk-3-dev` / `libglib2.0-dev`（见 AGENTS.md）。
- **Android 移动端**（`rgpui-android` / `rgpui-ios`）：同一套 `Render` / 元素 / 状态代码构建 APK 跑真机，触摸优先适配（44pt 命中区、无 hover 替代通道、安全区）、无障碍 API 30+（API 28 优雅降级）、`PlatformView`、通知 / SAF 文件链路、热更新；宿主工程与 NDK 工具链由 `rgpui` CLI 管理（iOS 仅结构占位）
- **终端渲染后端 `rgpui-tui`**：不依赖 GPU，把 `Scene` 在 CPU 光栅化后经 Kitty / iTerm2 / Sixel / Hybrid / ANSI / 纯字符六种模式输出，同一套 rgpui 代码可跑在 SSH / 容器 / CI 中
- **Web/WASM**：Canvas 渲染、DOM 覆盖层（文本选择/复制）、tokio 集成

## 项目结构

```
crates/
├── rgpui/              # 核心 UI 框架（组件库、动画、手势、滚动物理、编辑器）
├── rgpui-3d/           # 3D 渲染支持
├── rgpui-android/      # Android 平台实现
├── rgpui-character/    # 字符/文本处理
├── rgpui-cli/          # 统一 CLI（doctor / new / config / dev / scene / 平台子命令）
├── rgpui-dom/          # Web DOM 后端
├── rgpui-ios/          # iOS 接线占位
├── rgpui-linux/        # Linux 平台实现（X11 / Wayland）
├── rgpui-macos/        # macOS 平台实现（代码保留，暂未验证）
├── rgpui-macros/       # 过程宏
├── rgpui-markdown/     # Markdown 渲染（pulldown-cmark）
├── rgpui-platform/     # 平台选择入口（桌面 / Android / TUI）
├── rgpui-term/         # 终端组件
├── rgpui-tooling/      # 无头场景导出与检查器工具库
├── rgpui-tui/          # 终端渲染后端（六种输出模式）
├── rgpui-web/          # Web/WASM 平台实现
├── rgpui-wgpu/         # wgpu 渲染后端
└── rgpui-windows/      # Windows 平台实现

examples/               # 示例（索引见 examples/README.md）
├── showcase/           # 核心示例集合：一个功能一个 bin
│                       #   i18n / editor / markdown / tabs / tree / chat
│                       #   / dock / keymap / form / input / dialog / ...
├── image_showcase/     # 图片加载/查看
├── list_showcase/      # 列表/虚拟列表
├── text_showcase/      # 文本/编辑
├── overlay_showcase/   # 浮层/Overlay
├── window_showcase/    # 窗口能力
├── rgpui_story/        # 组件 Storybook
├── desktop_pet/        # 桌面宠物（托盘、单实例）
├── tray/               # 系统托盘
├── webview/            # WebView 集成
├── ...                 # 更多见 examples/README.md
```

## 开发命令

```bash
cargo check --workspace            # 日常检查
cargo test --workspace             # 全量测试
cargo test -p rgpui                # 单包测试
cargo clippy -p <pkg> --all-targets -- -D warnings  # lint
cargo fmt --all                    # 格式化
cargo run -p showcase --bin <名称>   # 运行核心示例（见 examples/README.md）
```

## 文档

- [教程](docs/rgpui-book/)（18 章）：快速入门 → 实体系统 → 订阅 → 快捷键 → 异步任务 → 元素系统 → 窗口管理 → 组件库 → 元素检查器 → 组件速查 → 常用功能 → 触摸优先 → 控制通道/MCP → TUI → Android → 1.9.0 新特性 → CLI 使用指南 → 文档内联编辑 EditorInput
- [交互组件文档](docs/rgpui-docs/)：用 rgpui 自身渲染的在线画廊，支持桌面与 WASM，可点击预览并复制代码
- [组件速查](docs/rgpui-book/10-component-picker.md)：按意图找组件
- [1.9.0 新能力指南](docs/1.9.0-new-features.md)：默认状态、用法、演示与验收索引
- [1.8 → 1.9 迁移指南](docs/migration-guide-1.8-to-1.9.md)：feature 拆分、CLI/热更新收敛与 Android 宿主升级
- [MCP 与控制通道](docs/mcp.md)：好处、代价、启停方式、命令暴露级别与安全清单
- [rgpui CLI 使用指南](docs/cli.md)：安装、全部子命令、多平台构建、配置、热更新/无头入口、代价风险与卸载
- [终端渲染后端 rgpui-tui](docs/tui-backend.md)：六种输出模式、接入方式、环境变量与已知限制
- [Android 接入指南](docs/mobile/android-guide.md)：宿主工程、NDK 工具链、Gradle、签名、真机能力与边界
- [文档内联编辑 EditorInput](docs/rgpui-book/18-editor-input.md)：与 `Input` 的区别、`EditorMetrics` 度量字段、点击进入编辑与对齐要点（另见[编辑器输入指南](docs/editor-input-guide.md)）
- [渲染特效研究](docs/rendering-effects-research.md)：SVG 渐变/发光/流光实现、Glow/Blur/Shader/粒子/Lottie 路线与性能评估
- [rgpui-render 路线图与生态调查](https://github.com/launcher-rs/rgpui-render/blob/main/docs/roadmap.md)：2D 实时视觉/小游戏运行时 TODO、可集成 Rust 生态盘点与跨后端 GPU 策略（主仓快照见 [docs/rgpui-render-roadmap.md](docs/rgpui-render-roadmap.md)）
- [增强扩展库指南](docs/extension-crates-guide.md)：如何在不改核心的前提下编写第三方 `rgpui-*` 增强库
- [保留模式](docs/retained-mode.md)：行为变化、实测收益与应用层契约
- [框架级热更新](docs/hot-reload.md)：用法、实测数据、硬边界与已知问题
- [UTF-8 切片安全](docs/utf8-slice-safety.md)：中文输入导致的 panic 与规范
- [Web DOM 后端用法](docs/web-dom-backend-usage.md)
- [变更日志](CHANGELOG.md)：各版本已完成工作（原任务状态板已归档至此）
- [开发指南](AGENTS.md) · [贡献指南](CONTRIBUTING.md)

## 许可证

Apache-2.0
