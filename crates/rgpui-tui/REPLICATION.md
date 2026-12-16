# ratatui 示例复刻复盘

用 rgpui-tui 复刻 ratatui 的四个代表性应用，目的是**通过真实应用场景找出后端与组件层的不足**，而不是单纯堆示例。每个示例都能用 `RGPUI_TUI_MODE=text|hybrid|kitty|...` 运行，并支持 `RGPUI_TUI_AUTO_QUIT_MS` 自动退出验收。

## 复刻对照表

| ratatui 示例 | 本项目示例 | 复刻内容 | 结果 |
| --- | --- | --- | --- |
| `apps/todo-list` | `examples/todo.rs` | 列表选择、边界/循环、状态切换、详情面板、键鼠/滚轮（已中文化并重新配色） | ✅ 完整复刻 |
| `apps/table` | `examples/table.rs` | 行列选择、滚动窗口、滚动条、配色切换 | ✅ 完整复刻（手绘，未用 DataTable） |
| `apps/chart` | `examples/charts.rs` | 动画折线、柱状、直线、散点四图 | ✅ 视觉复刻；原生 charts 组件已可用（`examples/native_chart.rs`，Pixel/Hybrid） |
| 内建组件兼容性 | `examples/components.rs` | 直接用 rgpui `List` / `DataTable` | ✅ 可运行，暴露并修复一个文本撕裂 bug |

## 发现的不足

### 1. rgpui `charts` 组件在 TUI 后端不可用（✅ 已修复：CPU 路径光栅化）

`rgpui::components::charts`（feature 默认关闭）的折线/柱状/散点图依赖 `canvas()` + `window.paint_path`（`components/charts/chart.rs:907`），最终落到 Scene 的 `PrimitiveBatch::Paths`。此前 `src/raster.rs` 忽略 Paths，图表在像素/Hybrid 模式下为空白。

修复：
- 打开依赖的 `charts` feature，`rasterize_inner` 接入 `PrimitiveBatch::Paths`。
- 移植 rgpui WGSL `fs_path_tile` 的解析抗锯齿算法（y 单调二次曲线 winding/weight、endpoint 修正、even-odd/nonzero 覆盖率），按 tile 矩形与 `content_mask` 相交后用像素中心求覆盖率，乘以颜色 alpha 混合到 RGBA 帧。支持纯色 `Background` 填充/描边（描边已由 PathBuilder 展开为闭合轮廓）。
- 新增单测覆盖纯色填充、content_mask 裁剪、描边可见；新增 `examples/native_chart.rs` 用 `LineChart` 验证端到端：Hybrid 帧解码出 292 种颜色、2984 个精确系列色像素，exit 0 / stderr 空。

**能力边界**：路径填充/描边已支持纯色与渐变/图案背景（按 WGSL 采样），但 Text 模式没有像素图形层，原生图表仍只在 Pixel/Hybrid/ANSI 路径可见；字符层 Quad 背景按格中心采样近似。`examples/charts.rs` 保留手绘色块以便在 Text 模式也能完整展示。

### 2. 字体样式无法表达（✅ 已修复：SGR 1/3）

`FontWeight::BOLD` / italic 此前在 Text 模式被丢弃——`layout_line` 忽略 `FontRun`、所有字形硬编码 `FontId(1)`，字符层只输出字素本身与 fg/bg/underline。

修复：
- `layout_line` 按 `FontRun.len`（UTF-8 字节数）分段，每段用对应 `font_id` 生成字形；`font_id()` 本就按 `Font` 描述符（含 weight/style）分配 ID，所以样式差异自然落到不同 glyph。
- 新增 `font_id → GlyphStyle` 与 `GlyphId → GlyphStyle` 两张反查表，样式位（SEMIBOLD 及以上算粗体、Italic/Oblique 算斜体）随字形传播到 `CellChar`。
- 字符帧渲染输出 SGR 1（粗体）/ 3（斜体），连续段遇样式变化即断开并写回 `NormalIntensity`(22) / `NoItalic`(23)，帧末统一复位，避免串味。
- 新增 `examples/text_style.rs` 展示普通/粗体/斜体/粗斜体/下划线组合，配套单测覆盖样式反查、run 分段与 SGR 输出。

**能力边界**：终端栅格化仍用系统等宽字体，不会真的切换粗/斜字形文件；这里的忠实表达是让终端自己用 SGR 选择它的粗体/斜体字形。若终端不支持某样式（如部分终端忽略 Italic），会按终端自身行为降级。

### 3. 文本行聚类撕裂（✅ 已修复：raster origin 还原基线）

实际启动示例、捕获 ANSI 并重建屏幕后发现：`examples/components.rs` 的内建 `List` 与 `examples/table.rs` 的表格存在**字符撕裂**：`List item 04` 变成 `Li t it 04` + 下一行 `s em — se ec a e + au o scro`，表格的 `Ada Lovelace` 变成 `eLovelace`。

早期把 `sprite.bounds.origin.y` 当行坐标，尝试过多种 y 聚类（首字形锚点 + `cell_h/2`、整行平均 + `0.75*cell_h`、相邻 y gap、`y/cell_h` 量化、每字素簇按自身 y 落格），均因同一视觉行内字形顶部 y 抖动与相邻行间距同量级而失败。

最终根因不是聚类算法，而是**输入坐标本身不是基线**：`Window::paint_glyph` 把精灵 `bounds.origin` 设为 `笔位（基线原点） + glyph_raster_bounds.origin`，不同字形的 `raster_bounds.origin`（左侧 bearing、顶部 ascent 偏移）各不相同，行内顶部 y 因此天然有 10~20px 抖动。修复：

- `TuiAtlas` 在字形 tile 上保存 `RenderGlyphParams`，`TuiTextSystem::rasterize_glyph` 记录每个渲染参数对应的 `raster_bounds.origin`。
- `text_grid` 收集精灵时用 `sprite.bounds.origin - raster_origin` 还原笔位/基线 `(x, y)`，再按基线 y 聚类、按笔位 x 落列；组合字素簇仍按同 x 合并。
- 实测 `table` 的 Name/Address/Email 列与 `components` 的 List 项恢复完整字符，不再撕裂；新增 `glyph_sprites_use_raster_adjusted_baseline_origin` 回归测试。

**剩余边界**：字符层没有像素精度，rgpui 组件按 px 布局的行高/内边距若不是 `cell_h` 整数倍，仍会按最近格取整（例如 `components` 的 DataTable 行会出现 1~2 行间隔）；Text 模式下字符 advance 锁成 `cell_w`，长文本在窄列里可能按字符格换行，与 GUI 的像素宽度不同。这两点是像素布局映射到字符网格的固有限制，不再是字形聚类撕裂。

### 4. 退出时 local task 跨线程 drop panic（✅ 已修复）

实际启动 `showcase` 时发现退出瞬间 panic：

```
thread 'tui-worker' panicked: local task dropped by a thread that didn't spawn it
  left: ThreadId(1)  right: ThreadId(2)
```

根因：`src/dispatcher.rs` 的 `dispatch()` / `dispatch_on_main_thread()` / `dispatch_after()` 在 channel 接收端已关闭（主循环退出）时，把 `RunnableVariant` 就地 drop。`cx.spawn` 的 local task 包装 `!Send` future，在定时器线程 drop 触发 rgpui 的线程归属断言。

修复：三处 send 失败时都 `std::mem::forget(runnable)`，与上游 `LinuxDispatcher` 的做法一致。连续 3 次运行 `showcase` 均 exit 0、stderr 空。

### 5. 按键回调中的 RefCell 重入 panic（✅ 已修复）

实际运行 `examples/todo.rs` 时，上下键移动选中项立刻崩溃：

```
thread 'main' panicked at src/window.rs:249:16:
RefCell already borrowed
```

根因：`TuiWindow::dispatch_input()` 持有 `state` 的 `borrow_mut()` 时调用 `input_callback`。rgpui 处理按键会回调 `take_input_handler()` / `set_input_handler()`（`rgpui/src/window.rs` 的 `dispatch_keystroke`，约 5680/6057 行），再次借用同一个 `RefCell`。方向键改变焦点时必走这条路径，所以「一动就崩」。

修复：`dispatch_input()` 改为先把回调 take 出来、释放借用、执行、再放回，与同文件 `pump_frame()` / `set_active()` 的既有模式一致。同类隐患的 resize 回调也统一走新增的 `dispatch_resize()`。为 `TuiWindowState.handle` 改为 `Option` 以便无窗口句柄场景下构造测试窗口，新增两个回归测试覆盖「回调内重入 `take_input_handler()` / `bounds()`」。`cargo check --tests` 通过。

### 6. 应用侧 API 摩擦（记录，非后端 bug）

编写示例时遇到几处上游 API 摩擦，值得后续封装改善：

- `rgb()` 返回 `Rgba` 且非 const，`const COLOR: Hsla = rgb(...)` 无法编译；示例只能用函数返回颜色。
- `FluentBuilder`（`.when()`）不在 `rgpui` 根导出，需 `use rgpui::prelude::FluentBuilder`。
- `Modifiers` 是结构体字段（`modifiers.shift`），不是 bitflags；与 rgpui 文档中的 `KeyModifiers::SHIFT` 写法不同。
- `DataTable` 没有 `flex_1()`，需要外层 div 承载布局。
- `TableState::new(delegate, window, cx)` 需要 `&mut Window`，而 `ListState::new` 也需要；在 `cx.new` 闭包里必须传 window，容易漏。

## 验收

六个示例实际启动并捕获 ANSI 帧，用 `tools/rebuild_screen.py` 重建屏幕检查画面：

- `hello` / `showcase` / `input` / `todo`：画面完整，文字与布局正确。
- `table` / `components`：字符行聚类撕裂已由第二十八阶段的 raster origin 基线还原修复；非整格行高/窄列换行仍按字符格取整（见第 3 节剩余边界）。
- 所有支持自动退出的示例：`RGPUI_TUI_MODE=text` 下 exit 0；修复 dispatcher 后 `showcase` 的 stderr 也为空。
- `cargo test --all-targets -j 1`：45/45 通过（Windows 并行链接偶发 LNK1104，串行规避）；`cargo clippy --all-targets -- -D warnings` 全绿。

复刻期间还修了 `examples/charts.rs` 自身的插值下溢 panic（`x1 - x0` 用 usize 相减，倒序坐标时溢出），改用 `isize` 差值。

### 实际画面片段

`todo`（Text 模式，ANSI 重建）：

```
Ratatui Todo List — rgpui-tui port
 >  ☐ Rewrite everything with Rust !       TODO Info
    ✓ Rewrite all of your tui apps with Ratatui
    ☐ Pet your cat
↓↑ move | ← unselect | →/Enter toggle | g/G top/bottom
t: clamp/wrap (clamp) | READY | mode=Text | q/Esc quit
```

`charts` 在 Text 模式下四张图用背景色块绘制，字符层只输出面板标题与状态栏——这是字符网格作为低分辨率帧缓冲的预期表现。
