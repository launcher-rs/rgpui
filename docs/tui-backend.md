# 终端渲染后端 rgpui-tui

> 面向：想让同一套 rgpui 元素/布局/事件代码直接跑在终端里的开发者。
> 相关 crate：`crates/rgpui-tui`（README、DESIGN.md、REPLICATION.md）、`crates/rgpui-platform`（`tui` / `tui-text` feature）。
> 演示：`crates/rgpui-tui/examples/` 下的 11 个示例，以及 `rgpui-platform` 的 `platform_switch` 示例。
> CLI 入口：`rgpui term doctor / mode / examples / example <name> / run`（见 `docs/cli.md` §4.4）。

## 1. 它是什么

`rgpui-tui` 是 rgpui 的**终端平台后端**，实现了 `Platform` / `PlatformWindow` / `PlatformDispatcher` /
`PlatformTextSystem` / `PlatformAtlas`。它的路线不是“用字符模拟 GUI”，而是**把终端当帧缓冲用**：

- 把 `Scene` 图元在 CPU 上光栅化成 RGBA 帧；
- 经终端图形协议（Kitty graphics / iTerm2 OSC 1337 / Sixel）推送到终端；
- 不支持图形协议时降级为真字符 + SGR 颜色（Text 模式），或显式选择 ANSI 半块字符模式；
- 输入侧把 crossterm 事件转成 `PlatformInput`，走完整 rgpui 事件通路（`KeyDownEvent` / `MouseDownEvent` /
  `ScrollWheelEvent` → `InteractiveElement`）。

因为上层仍是同一套 `Element` / `Scene` / `Render`，业务代码不需要为终端特判。

## 2. 默认状态：默认关闭

- `rgpui-tui` 是独立 crate，不被任何默认 feature 依赖。
- `rgpui-platform` 通过可选 feature `tui`（完整图形协议）或 `tui-text`（纯文本）暴露
  `tui_application()` / `tui_platform()`，**默认构建不引入终端依赖**。
- `rgpui-tui` 自身有 `kgp` / `iterm2` / `sixel` 三个 feature，默认全开；用
  `default-features = false` 可去掉 KGP / iTerm2 / Sixel 依赖，只保留 Text 与 ANSI 输出。
- TUI 是运行时输出模式而非 OS 平台，框架**不会按 `target_os` 自动替换默认 GUI 平台**；必须显式选择
  `tui_application()` / `tui_platform()` 或 `Application::with_platform(Rc<dyn Platform>)`。

## 3. 好处

- **一份代码多端运行**：同一份 `run(|cx| ...)` 业务代码可在桌面窗口与终端之间切换，只换注入的 `Platform` 实现。
- **不需要 GPU**：CPU 光栅化，适合 SSH、远程服务器、容器、CI 等没有图形环境或 GPU 的场景。
- **多种输出模式按终端能力降级**：高保真像素、可选中真字符、或二者同屏叠加的 Hybrid。
- **终端原生可用性**：Text / Hybrid 模式下文字可选中复制；支持鼠标、滚轮、焦点事件、bracketed paste、
  OSC 52 剪贴板写入、双击/三击计数、修饰键状态。
- **传输有增量优化**：KGP 模式支持脏矩形 tile 缓存与虚拟图像复用，静态帧零输出，局部变化只传变化 tile。
- **终端生命周期处理完整**：raw mode、备用屏可配置、panic hook 恢复终端、退出复位 SGR 与光标形状；
  多窗口不支持但会保持单活动窗口语义。

## 4. 代价与已知局限

- **图形协议能力取决于终端**：KGP / iTerm2 / Sixel 各有差异；`tmux` / `screen` / Windows Terminal 默认走 Text（真字符，无图形层）。
- **字符格尺寸探测不可靠**：多数终端不填 `TIOCGWINSZ` 的像素字段，默认按 10×20 保守值；建议用 `RGPUI_TUI_CELL=WxH` 指定。
- **iTerm2 / Sixel 无 z-order**：无法做 KGP 那种脏矩形 overlay，只能整屏重画。
- **Ansi 半块模式较粗**：每格只有上下两个采样点，细笔画明显变粗，只作为显式降级手段。
- **Text 模式无像素精度**：非整格行高 / 窄列换行按字符格取整，边框用 box-drawing 字符近似，阴影按格中心采样。
- **功能边界**：`Scene::Surfaces` 尚未光栅化；OSC 52 读取查询与 IME 未实现；没有原生鼠标指针（`set_cursor_style` 近似映射为 DECSCUSR）；
  终端只有一块屏幕，多窗口无法同屏；没有窗口关闭按钮，`on_close` / `on_should_close` 无触发源；
  字体未命中时回落系统等宽字体，不合成伪粗斜体；Caps Lock 状态无法查询。
- **图片类 Polychrome 精灵在 Text 模式不可见**；彩色 emoji 在 Text/Hybrid 字符层只能输出对应字符，颜色由终端字体决定。
- **Hybrid 暂不自动探测**：需要图形协议能力，必须用 `RGPUI_TUI_MODE=hybrid` 显式开启。
- **平台边界要自己守住**：TUI 不支持的能力按终端边界明确降级，不会静默假装成功，应用需要接受这些降级。

## 5. 如何使用

### 5.1 直接运行示例

用统一 CLI（需先 `cargo install --path crates/rgpui-cli`，在仓库内运行）：

```bash
rgpui term doctor                               # 检查终端 TTY / TERM / 输出模式 / 字符格 / 字体
rgpui term mode                                 # 打印探测到的输出模式与原因
rgpui term examples                             # 列出全部 11 个示例
rgpui term example showcase                     # 运行示例（转发 cargo run -p rgpui-tui --example）
rgpui term example showcase --mode hybrid --cell 10x20 --auto-quit-ms 1200
rgpui term run --package rgpui-tui --example hello   # 等价写法
```

也可以直接用 cargo：

```bash
cargo run -p rgpui-tui --example hello        # 最小 hello world 帧
cargo run -p rgpui-tui --example showcase     # 综合演示：交互 + 动画 + 图形/文本（推荐 Hybrid）
cargo run -p rgpui-tui --example input        # 输入验收：输入框 + 粘贴 + 焦点 + 光标
cargo run -p rgpui-tui --example todo         # 复刻 ratatui todo-list
cargo run -p rgpui-tui --example table        # 复刻 ratatui table
cargo run -p rgpui-tui --example charts       # 复刻 ratatui chart
cargo run -p rgpui-tui --example components   # rgpui 内建 List / DataTable 兼容性
cargo run -p rgpui-tui --example effects      # 阴影与 emoji 彩色精灵
cargo run -p rgpui-tui --example pulse        # 小区域周期变色，观察增量传输
cargo run -p rgpui-tui --example text_style   # 粗体/斜体/下划线
cargo run -p rgpui-tui --example native_chart # 原生 rgpui charts（paint_path）
```

### 5.2 在自己的应用里接入

方式一：通过 `rgpui-platform` 的 `tui` feature（推荐，应用只需换入口）：

```toml
[dependencies]
rgpui = { path = "…/crates/rgpui" }
rgpui-platform = { path = "…/crates/rgpui-platform", features = ["tui"] }
```

只需真字符/半块字符、想去掉 KGP / iTerm2 / Sixel 依赖时用 `tui-text`：

```toml
[dependencies]
rgpui-platform = { path = "…/crates/rgpui-platform", default-features = false, features = ["tui-text"] }
```

```rust
fn main() {
    rgpui_platform::tui_application().run(|cx: &mut rgpui::App| {
        rgpui::theme::init(cx);
        // 与桌面端完全相同的 open_window / Render 代码
        cx.open_window(Default::default(), |window, cx| {
            cx.new(|cx| HelloView::new(window, cx))
        })
        .unwrap();
    });
}
```

方式二：直接依赖 `rgpui-tui`：

```rust
rgpui_tui::application().run(|cx| { /* … */ });

// 指定终端尺寸（测试 / 嵌入场景）
let platform = rgpui_tui::tui_platform_with_size(120, 40);
let app = rgpui::Application::with_platform(platform);
```

`rgpui-platform` 自带的 `platform_switch` 示例演示同一份业务代码按环境变量选后端：

```bash
RGPUI_BACKEND=tui cargo run -p rgpui-platform --features tui --example platform_switch
RGPUI_BACKEND=gui cargo run -p rgpui-platform --features tui --example platform_switch
```

### 5.3 输出模式

| 模式 | `RGPUI_TUI_MODE` | 特点 | 适用 |
|------|------------------|------|------|
| Kitty graphics（KGP） | `kitty`（别名 `kgp` / `pixel`） | 原始 RGBA 像素直推，视觉≈GUI；文字是图片不可选中 | 支持 KGP 的终端 |
| Hybrid（推荐） | `hybrid` | KGP 像素层（`z=-1`）+ 终端真字符文本层同屏叠加，文字可选中、图形保真 | 支持 KGP 的终端，需显式指定 |
| iTerm2 | `iterm2`（别名 `iterm` / `osc1337`） | OSC 1337 内联 PNG，整帧去重 | 旧版 iTerm2（< 3.6.9） |
| Sixel | `sixel`（别名 `six`） | DCS 像素帧，≤256 色量化 + 抖动，整帧去重 | mlterm / foot / Contour 等 |
| Text | `text`（别名 `chars`） | 真字符 + SGR，可选中复制，无图形层 | tmux / screen / Windows Terminal / 默认兜底 |
| ANSI | `ansi`（别名 `halfblock`） | 真彩色半块字符，每格上下两个采样点 | 显式降级，文字较粗 |

前三种图形模式分别需要 `kgp` / `iterm2` / `sixel` feature；未编入时自动探测或显式
`RGPUI_TUI_MODE` 都会退化为 Text / ANSI，不会把未编译的像素路径选出来。

自动探测规则：显式 `RGPUI_TUI_MODE` 优先；`TMUX` / `STY` / `WT_SESSION` 强制 Text；
iTerm2 按 `TERM_PROGRAM_VERSION` 在 KGP（≥ 3.6.9）与 OSC 1337 间选择；
其他终端按 `TERM` / `TERM_PROGRAM` / `KITTY_WINDOW_ID` / `WEZTERM_PANE` / `GHOSTTY_RESOURCES_DIR` / `KONSOLE_VERSION` 判定 KGP；
`TERM` 含 `sixel` 或 mlterm / foot / contour / ctx 等走 Sixel；其余一律 Text。
程序内可调用 `rgpui_tui::detected_render_mode()` 查询实际模式。

### 5.4 环境变量

| 变量 | 作用 |
|------|------|
| `RGPUI_TUI_MODE` | 强制输出模式：`kitty` / `hybrid` / `iterm2` / `sixel` / `text` / `ansi` |
| `RGPUI_TUI_CELL` | 指定字符格物理像素，如 `10x20`（ioctl 拿不到时的兜底） |
| `RGPUI_TUI_FONT` | 指定 TTF 字体路径 |
| `RGPUI_TUI_SUBPIXEL` | `1`/`rgb` 开启 LCD 亚像素，`bgr` 交换子像素，`0`/`false`/`off` 关闭（默认灰度） |
| `RGPUI_TUI_DEBUG` | 打印字体来源、帧 diff 等诊断信息 |
| `RGPUI_TUI_ALTERNATE` | `1` 进入备用屏（默认主屏，保留回滚与文本选中） |
| `RGPUI_TUI_AUTO_QUIT_MS` | 指定毫秒后自动退出（自动化验收） |

### 5.5 终端行为约定

- 启动时自动开启 raw mode + 鼠标捕获 + bracketed paste，退出时按相反顺序还原（RAII 守卫，panic 也不残留）。
- 非 TTY 环境（重定向输出）会静默跳过 raw mode，画面照常输出。
- Ctrl+C 先分发给应用再触发平台退出兜底；`EnableFocusChange` 让焦点事件真正到达。
- 滚轮映射为 `ScrollDelta::Lines(±3)`，向下为正；bracketed paste 文本写入平台剪贴板并合成 `ctrl-v`。
- 终端行列变化同步布局、帧缓冲与 display 尺寸；等像素数 resize 也会重绘。

## 6. 如何关闭

- 不启用 `rgpui-platform` 的 `tui` / `tui-text` feature 即可，默认构建完全不引入终端依赖。
- 只想去掉图形协议依赖时，用 `tui-text`（或直接 `rgpui-tui` 的 `default-features = false`），Text / ANSI 仍可用。
- 想进一步去掉核心的 SVG 光栅化栈（resvg / usvg / ttf-parser / icu_properties 及 fontdb、tiny-skia 等传递依赖）时，对 `rgpui` 使用 `default-features = false`（不启用 `svg` feature）。此时 `SvgRenderer` 仍在 API 中，但 `render_single_frame` 返回错误、`render_alpha_mask` 返回空，图标/图形不显示；TUI 的 Text 模式本就不依赖 SVG。`rumark` 的纯 TUI 别名（`cargo tui`）已按此配置。
- 不使用 `tui_application()` / `tui_platform()` / `Application::with_platform(tui_platform())`，应用仍走桌面默认后端。
- 运行时可用 `RGPUI_TUI_MODE=text` 强制纯字符模式，或 `RGPUI_TUI_ALTERNATE=0` 留在主屏；没有“关闭整个 TUI”的运行时开关，后端选择在启动时确定。
- 若同时提供 GUI 与 TUI 两个入口，建议像 `platform_switch` 示例一样用环境变量/命令行参数显式选择，而不是按 `target_os` 自动切换。

## 7. 演示与验收

- `crates/rgpui-tui/examples/` 的 11 个示例覆盖最小帧、交互、输入、列表/表格、图表、阴影/emoji、增量传输、文本样式与原生图表。
- CLI 的 `rgpui term` 提供同一套入口：`doctor` / `mode` / `examples` / `example` / `build` / `run`，不会改变应用后端选择（详见 [`docs/cli.md`](cli.md) §4.4）。
- `rgpui-platform` 的 `platform_switch` 验证同一份业务代码在 GUI / TUI 后端之间切换。
- `crates/rgpui-tui/README.md` 记录每项能力的完成状态、探测规则与已知限制；`REPLICATION.md` 记录 ratatui 复刻结论与能力边界。

## 8. 源码位置与延伸阅读

| 内容 | 位置 |
|------|------|
| crate 入口与 `tui_platform` / `application` | `crates/rgpui-tui/src/lib.rs` |
| 平台实现、窗口、事件循环 | `crates/rgpui-tui/src/platform.rs`、`window.rs`、`dispatcher.rs` |
| 终端输出模式与协议 | `crates/rgpui-tui/src/terminal.rs` |
| CPU 光栅化、图集、文本系统 | `crates/rgpui-tui/src/raster.rs`、`atlas.rs`、`text_system.rs`、`text_grid.rs` |
| 详细文档 | `crates/rgpui-tui/README.md`、`DESIGN.md`、`REPLICATION.md` |
| 平台入口 | `crates/rgpui-platform/src/rgpui_platform.rs`（`tui_application` / `tui_platform`） |
