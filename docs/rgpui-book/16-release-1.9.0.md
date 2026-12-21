# 1.9.0 新特性速览

这一章把 1.9.0 其余值得上手的新能力串起来：它们多数是**默认关闭的 feature** 或**工具链能力**，
先说清默认状态与入口，再给最小用法和演示命令。逐项细节与完整索引见
[`docs/1.9.0-new-features.md`](../1.9.0-new-features.md)，发布内容以 [`CHANGELOG.md`](../../CHANGELOG.md) 为准。

## 16.1 默认状态一览

| 能力 | 默认状态 | 入口 |
|------|----------|------|
| 框架级热更新 | `hot-reload` feature 默认关闭，仅调试构建生效 | `rgpui::hot_reload::connect()`、`rgpui dev serve` |
| 控制通道 + MCP | `control-channel` feature 默认关闭；命令默认 `Hidden` | 第 13 章、[`docs/mcp.md`](../mcp.md) |
| 终端后端 `rgpui-tui` | `rgpui-platform` 的 `tui` feature 默认关闭 | 第 14 章、[`docs/tui-backend.md`](../tui-backend.md) |
| Android 移动端 | 按 `target_os` 编译，需要宿主工程与 NDK | 第 15 章、[`docs/mobile/android-guide.md`](../mobile/android-guide.md) |
| 自适应组件 `AppShell` 等 | 核心内置，默认可用 | 本节 §16.3、`examples/mobile_lab` |
| 外部 Surface / 视频 | 核心内置，平台相关 | 本节 §16.4、`media_gallery` |
| 编辑器长行与新宿主钩子 | 核心 `input_ui` 内置 | 本节 §16.5、`tools_gallery` |
| 无头工具链与 CLI | 工具链，不进入应用默认构建 | 第 17 章、[`docs/cli.md`](../cli.md)、`rgpui scene` / `rgpui dev` |

## 16.2 框架级热更新

把热更新收敛成一条框架级通道：subsecond 补丁 dylib + devserver 推送 + 自动重绘；边界下沉到叶子 `render`，
改函数体后进程不重启，`Entity` 状态与输入内容保留。Windows / Linux / Android 链路已打通，iOS 不支持。

应用侧只加两处：

```rust
application().run(|cx: &mut App| {
    rgpui::theme::init(cx);
    rgpui::hot_reload::connect(); // 显式调用，且在 open_window 之前
    cx.open_window(…);
});
```

```toml
[features]
hot-reload = ["rgpui/hot-reload"] # 不要写进 [dependencies]，否则 release 也甩不掉
```

`connect()` 在非调试构建、未开 feature、无 devserver 环境变量时是空操作，可以长期留在代码里。

```bash
bash scripts/rgpui-dev.sh <bin> [port]   # 仓库示例封装
rgpui dev serve                          # 不依赖 dx 的补丁服务
rgpui dev watch                          # 盯目录重建/补丁判定
rgpui android dev                        # 补丁下发到 Android 真机
```

**边界**：只 patch tip crate；结构体改动由编辑守卫拦截并自动重启；macOS 仍缺重绘钩子；P1–P13 已知问题见
[`docs/hot-reload.md`](../hot-reload.md)。

## 16.3 多端自适应组件

布局断点按**窗口可用宽度**（compact < 600 / medium 600–839 / expanded ≥ 840 逻辑像素）与运行时输入形态
（touch / mouse / keyboard）决定，不再看设备类型。新增组件共享同一套导航模型：

| 类型 | 作用 |
|------|------|
| `AppShell` | 按窗口档位自动切换底栏 / 图标 rail / 常驻抽屉 |
| `AppBar` | 统一顶栏：标题、副标题、动作、底部附加行、顶部安全区 |
| `NavRail` / `BottomNav` / `DrawerNavigation` | 三种导航呈现，消费同一个 `NavDestination` |
| `NavDestination`（别名 `BottomNavItem`） | id、图标、标签、角标、可用态 |
| `StyleFamily` | Material / Cupertino 两套度量与形状，`cx.theme().style_family` |

```rust
use rgpui::components::app_shell::AppShell;
use rgpui::components::bottom_nav::BottomNavItem;

AppShell::new("shell")
    .destinations([
        BottomNavItem::new("system", IconName::Info, "系统"),
        BottomNavItem::new("files", IconName::Folder, "文件"),
    ])
    .selected(selected)
    .on_select(on_select)
    .title("Mobile Lab")
    .content(content)
```

演示：`examples/mobile_lab`（一份源码跨桌面与 Android）。触摸目标、无 hover 替代通道、窄屏布局规则见
第 12 章「触摸优先约束」。

## 16.4 外部 Surface 与视频互操作

核心新增 `SurfaceSource` 的 Linux dma-buf / Windows D3D12 共享纹理变体、3 槽帧池 `SurfaceFramePool` 与
present 延迟归还、生产者 seam（`SurfaceProducer` / `StaticSurfaceProducer`）、`PlaybackClock`、
`SurfaceInputMapper`、逐帧色彩语义入口（`format_kind` / `color_space` / `to_rgb`）。

- Windows：DXGI 共享纹理导入 + 同设备快路径 + D3D12 fence 跨 API 同步 + NV12/P010 GPU 转色。
- Linux：wgpu 同设备纹理与单平面 dma-buf 零拷贝导入。
- 元素侧用 `window.paint_surface(bounds, source)` 把外部帧贴进窗口；帧何时复用由 `SurfaceFramePool` 租约管理。

演示：`cargo run -p showcase --bin media_gallery`（`video_texture` / `video_texture_borrowed` 页，合成彩条动画）。

**明确不做**：多平面 dmabuf、macOS / Web / Android 的设备借出、macOS 设备身份、guest 模式；TUI 后端尚未光栅化 `Scene::Surfaces`。

## 16.5 编辑器长行与新宿主钩子

- 无软换行等宽长行只 shape 可见横向窗口（`LongLineIndex` + 缓存），回退规则覆盖 tab / 宽字符 / RTL / 比例字体 / 软换行。
- 新增宿主钩子：按字节范围读 style runs、可见行样式提供者、宿主搜索匹配器与补全插入处理器、固定行 sticky scroll、
  缩进引导线、hover 开关、离屏编辑入口、`surround_selection` 与配对规则探针。

演示：`cargo run -p showcase --bin tools_gallery`（editor 页，含行操作、多光标、粘性顶栏、搜索面板、LSP 等）。
文档内联编辑用 `EditorInput` + `EditorMetrics`（`rgpui::input_ui::{EditorInput, EditorMetrics}`）：
把字号、行高、光标宽度、折行内边距一次性写进 `InputState`，让 Word / Markdown / Excel 的编辑态与
静态排版对齐，点击进入编辑不抖动。详见[第 18 章](18-editor-input.md)、
[`docs/editor-input-guide.md`](../editor-input-guide.md)；交互文档「基础组件 → 编辑器输入 EditorInput」
可点击对比，示例见 `cargo run -p showcase --bin form_gallery`。

## 16.6 无头工具链、CLI 与检查器文本

- **统一 CLI `rgpui`**：独立工具 crate，默认不安装；顶层 `doctor / new / config / dev / scene`，
  平台子命令 `android|ios|windows|linux|macos|web|term` 各有 `doctor/build/run`（`web` 走 trunk），Android 另有 `dev/install/init/sync`，
  `term` 另有 `examples/example/mode` 且 `run` 支持终端渲染输出开关；`doctor plugin --strict` 校验组件平台声明。
  完整用法、代价与卸载见第 17 章与 [`docs/cli.md`](../cli.md)。
- 编辑守卫并入统一 CLI `rgpui dev`（`serve` / `watch` / `jump`），原独立 `rgpui-hot-guard` 与 dx 启动器移除。
- 无头自检并入 `rgpui scene`：转发 `--scene/--snap/--tree/--script/--trace` 给 `rgpui-tooling`；
  场景注册表仍由应用自己提供，`rgpui-tooling` 保留为库。
- 检查器元素树带可见文本：`Element::inspector_text()`、`SnapshotNode.text`、`inspector_tree_text` 每行附 `= "内容"`；
  `rgpui-tooling --tree` 导出前调用 `Window::force_a11y_active_for_test`，无头下 `a11y` 不再恒为 `null`。

```bash
cargo install rgpui-cli                    # 安装 rgpui CLI（或 cargo binstall rgpui-cli）
rgpui scene --tree    # 无头元素树（含可见文本）
rgpui scene --snap    # 无头截图
rgpui dev serve       # 启动补丁服务
rgpui term doctor      # 终端能力与输出模式检查
rgpui term example showcase --mode hybrid   # 运行 TUI 示例
```

读页面的正确顺序、当前拿不到什么、与 Inspector 的分工见
[`skills/rgpui/references/tooling.md`](../../skills/rgpui/references/tooling.md)。

## 16.7 演示索引与“为什么有些只能看文档”

| 想验证什么 | 运行什么 |
|------------|----------|
| 热更新改函数体不重启 | `bash scripts/rgpui-dev.sh <bin>` / `rgpui dev serve` |
| MCP / 控制通道驱动 UI | `cargo run -p showcase --bin suite_gallery -- automation [--mcp]` |
| TUI 输出模式 | `rgpui term example showcase --mode hybrid` 或 `RGPUI_TUI_MODE=hybrid cargo run -p rgpui-tui --example showcase` |
| 自适应骨架 | `examples/mobile_lab` |
| Android 真机 | `examples/hello_mobile` + `docs/mobile/android-guide.md` |
| 视频纹理 / Surface | `cargo run -p showcase --bin media_gallery` |
| 编辑器 | `cargo run -p showcase --bin tools_gallery`（editor 页） |
| 文档内联编辑 | `cargo run -p showcase --bin form_gallery`（「文档内联编辑 EditorInput」段）或交互文档「编辑器输入 EditorInput」 |
| 无头元素树 / 截图 | `rgpui scene --tree` / `rgpui scene --snap` |
| CLI 环境体检 / 平台构建 | `rgpui doctor` / `rgpui android run` / `rgpui config show` |

MCP、Android、TUI、热更新、外部 Surface 依赖真实终端/设备/调试器或平台图形能力，无法在交互文档里点一下演示；
因此它们都以「专题文档 + 本地命令 + 示例工程」的形式提供，文档里写清了好处、代价、默认状态、启停方式与已知边界。
