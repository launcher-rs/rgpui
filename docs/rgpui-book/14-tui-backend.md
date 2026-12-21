# 终端渲染后端 rgpui-tui

桌面和移动端之外，rgpui 还能把同一套元素/布局/事件代码跑在终端里。`rgpui-tui` 不是“用字符模拟 GUI”，
而是**把终端当帧缓冲用**：`Scene` 在 CPU 上光栅化成 RGBA，经终端图形协议推送；不支持图形协议时降级为真字符 + SGR。

## 14.1 默认状态：默认关闭

- `rgpui-tui` 是独立 crate，不被默认 feature 依赖。
- `rgpui-platform` 用可选 feature `tui`（完整图形协议）或 `tui-text`（纯文本）暴露
  `tui_application()` / `tui_platform()`，默认构建不引入终端依赖。
- TUI 是运行时输出模式，不是 OS 平台；框架**不会按 `target_os` 自动替换默认 GUI 后端**，必须显式选择。

## 14.2 好处与代价

**好处**

- 一份 `run(|cx| ...)` 代码同时跑桌面和终端，只换注入的 `Platform` 实现。
- 不需要 GPU，适合 SSH、容器、CI、远程服务器。
- 六种输出模式按终端能力降级：Kitty / Hybrid / iTerm2 / Sixel / Text / ANSI。
- Hybrid 模式把图形像素层与真字符文本层同屏叠加：既有视觉保真，文字又能选中复制。
- 终端原生可用性完整：鼠标、滚轮、焦点、bracketed paste、OSC 52 写入、双击/三击、修饰键状态；
  raw mode 与终端状态由 RAII 守卫恢复，panic 也不残留。
- KGP 模式有脏矩形 tile 缓存与虚拟图像复用，静态帧零输出。

**代价与局限**

- 图形协议取决于终端：`tmux` / `screen` / Windows Terminal 默认走 Text；Hybrid 需要显式开启。
- 字符格物理尺寸多数终端探测不到，默认 10×20，建议用 `RGPUI_TUI_CELL` 指定。
- iTerm2 / Sixel 无 z-order，只能整帧重画；Ansi 半块每格两个采样点，文字较粗。
- Text 模式无像素精度：行高/换行按格取整，边框用 box-drawing 字符近似。
- 未实现/不支持：`Scene::Surfaces` 光栅化、OSC 52 读取查询、IME、多窗口同屏、窗口关闭按钮；
  `set_cursor_style` 只能近似映射为 DECSCUSR；字体未命中回落系统等宽字体，不合成伪粗斜体。

## 14.3 如何使用

### 跑示例

用统一 CLI（在仓库内运行；安装见第 17 章）：

```bash
rgpui term doctor                               # 检查终端能力与输出模式
rgpui term examples                             # 列出 11 个示例
rgpui term example showcase --mode hybrid --cell 10x20 --auto-quit-ms 1200
rgpui term run --package rgpui-tui --example hello
```

也可以直接用 cargo：

```bash
cargo run -p rgpui-tui --example hello        # 最小 hello world 帧
cargo run -p rgpui-tui --example showcase     # 综合演示，推荐 Hybrid
cargo run -p rgpui-tui --example input        # 输入框 + 粘贴 + 焦点 + 光标
cargo run -p rgpui-tui --example todo         # 复刻 ratatui todo-list
cargo run -p rgpui-tui --example table        # 复刻 ratatui table
cargo run -p rgpui-tui --example charts       # 复刻 ratatui chart
RGPUI_TUI_MODE=hybrid cargo run -p rgpui-tui --example showcase
```

### 在自己的应用里接入

```toml
[dependencies]
rgpui = { path = "…/crates/rgpui" }
rgpui-platform = { path = "…/crates/rgpui-platform", features = ["tui"] }
```

只要 Text / ANSI、不要图形协议依赖时改用 `tui-text`：

```toml
rgpui-platform = { path = "…/crates/rgpui-platform", default-features = false, features = ["tui-text"] }
```

```rust
fn main() {
    rgpui_platform::tui_application().run(|cx: &mut rgpui::App| {
        rgpui::theme::init(cx);
        // 与桌面端相同的 open_window / Render 代码
    });
}
```

也可以直接依赖 `rgpui-tui`：`rgpui_tui::application()`；测试或嵌入时用
`rgpui_tui::tui_platform_with_size(cols, rows)` + `rgpui::Application::with_platform(...)`。

`rgpui-platform` 的 `platform_switch` 示例演示按环境变量选后端：

```bash
RGPUI_BACKEND=tui cargo run -p rgpui-platform --features tui --example platform_switch
RGPUI_BACKEND=gui cargo run -p rgpui-platform --features tui --example platform_switch
```

### 输出模式与环境变量

| 模式 | `RGPUI_TUI_MODE` | 说明 |
|------|------------------|------|
| Kitty graphics | `kitty` | 原始 RGBA 像素，视觉≈GUI；文字不可选中 |
| Hybrid（推荐） | `hybrid` | KGP 像素层 + 真字符文本层同屏，需显式指定 |
| iTerm2 | `iterm2` | OSC 1337 内联 PNG，整帧去重 |
| Sixel | `sixel` | DCS 像素帧，≤256 色 |
| Text | `text` | 真字符 + SGR，可选中复制，默认兜底 |
| ANSI | `ansi` | 真彩色半块字符，显式降级 |

Kitty / Hybrid / iTerm2 / Sixel 分别需要 `rgpui-tui` 的 `kgp` / `iterm2` / `sixel` feature；
未编入时会自动退化为 Text / ANSI。

常用环境变量：

| 变量 | 作用 |
|------|------|
| `RGPUI_TUI_MODE` | 强制输出模式 |
| `RGPUI_TUI_CELL` | 字符格物理像素，如 `10x20` |
| `RGPUI_TUI_FONT` | 指定 TTF 字体 |
| `RGPUI_TUI_SUBPIXEL` | `1`/`rgb`/`bgr` 开启 LCD 亚像素，默认灰度 |
| `RGPUI_TUI_DEBUG` | 打印字体来源、帧 diff 等诊断 |
| `RGPUI_TUI_ALTERNATE` | `1` 进入备用屏（默认主屏，保留回滚） |
| `RGPUI_TUI_AUTO_QUIT_MS` | 指定毫秒后自动退出（验收用） |

自动探测顺序：显式 `RGPUI_TUI_MODE` 优先 → `TMUX` / `STY` / `WT_SESSION` 强制 Text →
iTerm2 按版本选 KGP 或 OSC 1337 → 其他终端按 `TERM` / `TERM_PROGRAM` 等判定 KGP 或 Sixel → 兜底 Text。
程序内用 `rgpui_tui::detected_render_mode()` 查询实际模式。

## 14.4 如何关闭

- 不启用 `rgpui-platform` 的 `tui` / `tui-text` feature，默认构建就不会引入终端依赖。
- 只去掉图形协议依赖时用 `tui-text`，Text / ANSI 仍可用。
- 要连核心的 SVG 光栅化栈（resvg / usvg / ttf-parser / icu_properties）一起去掉，对 `rgpui` 用 `default-features = false`（不开 `svg`）；`SvgRenderer` 仍在 API 中但不能光栅化，TUI 的 Text 模式本就不需要 SVG。
- 不调用 `tui_application()` / `tui_platform()`，应用仍走桌面默认后端。
- 运行时可用 `RGPUI_TUI_MODE=text` 强制纯字符模式；没有“关闭整个 TUI”的运行时开关，后端在启动时确定。
- 同时提供 GUI 与 TUI 入口时，用环境变量/参数显式选择，不要按 `target_os` 自动切换。

> 六种模式细节、探测规则、终端行为约定与源码位置见 [`docs/tui-backend.md`](../tui-backend.md) 与
> [`crates/rgpui-tui/README.md`](../../crates/rgpui-tui/README.md)。
