# 无头自检工具（rgpui-tooling）

**目录：** [什么时候用](#什么时候用) · [它是什么](#它是什么) · [接入](#接入) · [CLI 与产物](#cli-与产物) · [真实产物示例](#真实产物示例) · [读页面的正确顺序](#读页面的正确顺序) · [现在拿不到什么](#现在拿不到什么) · [与 Inspector 的分工](#与-inspector-的分工) · [API 速查](#api-速查)

## 什么时候用

改完界面后要**确认「页面上到底有什么」**时，先跑这个，不要先截图。

- 想知道某个元素在哪、多大、源码哪一行 → 元素树。
- 想知道按钮/输入框叫什么、什么角色 → a11y 树。
- 想验证「点了之后状态变没变」→ 输入脚本 + 前后两次 dump。
- 想看视觉差异 → 再补 `--snap` 出 PNG。

截图只能看像素，读不出元素身份、源码位置、可访问名称；元素树能，且是纯文本，可直接 grep。

## 它是什么

`crates/rgpui-tooling`，借鉴 rune 的三个部分：**具名场景**（一个状态一个 `Scene`）、
**与真实窗口共用的无头渲染器**（`WgpuHeadlessRenderer`，同一条 Scene → GPU 路径）、
**结构化输出**（PNG + 元素树/a11y 树 JSON + 虚拟时钟 JSONL）。

依赖里已经带了 `rgpui` 的 `inspector` 与 `test-support` feature，所以走的是真实检查器树，
不是另写一套遍历。

## 接入

应用侧只有一个 `main` 和一个 `SceneRegistry`：

```rust
fn main() -> anyhow::Result<()> {
    let mut scenes = rgpui_tooling::SceneRegistry::new();
    scenes.register(rgpui_tooling::Scene {
        name: "form",
        description: "表单默认态",
        build: |_window, _app| form_root(),
    })?;
    rgpui_tooling::cli_main(scenes)
}
```

```toml
[dev-dependencies]        # 或 bin 专属依赖，别进发布产物
rgpui-tooling = { path = "…/crates/rgpui-tooling" }
```

`build` 返回 `AnyElement` 而不是 `AnyView`：多包一层 view 会让 `size_full()` 拿到 0 宽度，
文本被挤成竖排。

`Scene` 的 `build` 是 `fn` 指针，不能捕获环境；需要参数就用不同的场景名区分状态。

## CLI 与产物

统一入口是 `rgpui scene`，参数原样转发给应用的场景工具（`--scene/--tree/--snap/...`）。
默认指向 `rgpui-tooling` 的 demo bin；要跑应用自己的场景，配 `rgpui.toml` 的 `[scene]` 段
（`package`/`bin`/`bin_path`），或用 `--package/--bin/--exe` 指定：

```bash
rgpui scene --list
rgpui scene --package showcase --bin scene_tool -- --scene form --tree out/form.json \
    --snap out/form.png --script out/click.json --trace out/trace.jsonl --width 900 --height 700
# 等价于直接调用（脱离 CLI 时）：
cargo run -p showcase --bin scene_tool -- --list
```

| 参数 | 产物 |
|---|---|
| `--tree <path>` | JSON：`scene` / `size` / `image_size` / `inspector` / `a11y` / `trace` |
| `--snap <path>` | PNG，固定 DPR 2（800×600 逻辑 → 1600×1200 像素） |
| `--script <path>` | 输入事件 JSON，截图前注入 |
| `--trace <path>` | JSONL 时间锚点，按 `frame` 与截图对齐 |
| `--at <sec>` | 截图前推进虚拟时钟（固定 60fps 步长，上限 60s） |
| `--list` / `--help` | 场景列表 / 用法 |

脚本事件：`click` / `click_key` / `move` / `wait` / `wheel` / `wheel_key` / `drag` / `drag_key` / `key` / `text`。
`*_key` 变体按元素 `.id("…")` 查边界取中心，**优先用它们**，别硬编码坐标。

## 真实产物示例

`--scene hello` 的 `--tree` 输出（实测）：

```json
{
  "inspector": {
    "tree_total": 12,
    "viewport": [800.0, 600.0],
    "tree": [
      { "label": "root",      "source": "…/scene_tool_demo.rs:19",  "bounds": [0, 0, 320, 600] },
      { "label": "increment", "source": "…/elements/button.rs:258", "bounds": [24, 106.5, 752, 32] },
      { "label": "label",     "source": "…/elements/button.rs:677", "bounds": [124, 114.5, 72, 16],
        "text": "Increment" },
      { "label": "title",     "source": "…/scene_tool_demo.rs:28",  "bounds": [24, 24, 272, 32.5],
        "text": "rgpui 无头场景" },
      { "label": "value",     "source": "…/scene_tool_demo.rs:35",  "bounds": [24, 68.5, 272, 26],
        "text": "count = 0" }
    ]
  },
  "a11y": {
    "frame": { "node_count": 2, "viewport_size": { "width": 800.0, "height": 600.0 } },
    "nodes": {
      "a": { "element_id": "Name(\"increment\")", "aria": { "role": "Button", "label": "Increment" },
             "source_location": "…/elements/button.rs:258:19" },
      "b": { "aria": { "role": "Window" } }
    }
  }
}
```

`text` 字段就是「页面写了什么」：`--script` 点一次 `increment` 后同一个场景的 `value`
会从 `count = 0` 变成 `count = 1`（实测），全程没有截图。

两棵树的分工：`inspector` 给你**结构 + 位置 + 源码行 + 可见文本**（每个节点都有，包括纯布局 div）；
`a11y` 给你**角色 + 可访问名称**（只有带 role 的元素才有）。

## 读页面的正确顺序

1. `--list` 确认场景名，避免跑错场景还以为是界面有问题。
2. `--tree` 看结构：`tree_total` 与节点边界对不上，先怀疑布局。
3. 要交互就写 `--script`，用 `click_key` 而不是坐标；`wait` 用虚拟时钟，别指望真实时间。
4. 前后各 dump 一次（`--tree a.json` / 改脚本 / `--tree b.json`），diff 两棵树比看截图快。
5. 只在需要确认颜色/字体/遮挡时才加 `--snap`。

## 现在拿不到什么

这几条是当前实现的真实缺口，别当成自己写错了：

- **文本只上提到最近一个有节点的祖先**。文本元素本身没有源码位置、不成节点，
  `Element::inspector_text` 把内容挂到最近的已记录祖先；所以一个容器里有好几段文字时，
  `text` 只保留第一段（需要逐段定位就给那段文本加 `.id()`，它会独立成节点）。
- **文本元素要有 `.id()` 才进 a11y 树**（`elements/text.rs:224`：`self.id.is_some() → Role::Label`），
  匿名文本只在 inspector 树的 `text` 里，不在 `a11y.nodes` 里。
- **无头下 a11y 需要强制激活**才会产出树，否则 `a11y` 字段是 `null`
  （已在 `rgpui-tooling` 的 `--tree` 路径里调用 `Window::force_a11y_active_for_test`）。
- **检查器面板会把无头布局压窄**（实测 800 宽变成 320），所以 `bounds` 由工具链另录一份当帧边界覆盖，
  不要用面板里显示的宽度当真实宽度。
- **动画仍可能不可复现**：只有调度器时钟步进，直接读 `Instant::now()` 的动画逐像素不保证一致。

## 与 Inspector 的分工

| | Inspector（GUI 面板） | rgpui-tooling |
|---|---|---|
| 面向 | 人：点选、高亮、看盒模型 | 程序/AI：一次性 dump |
| 触发 | F12 / 面板按钮 / 剪贴板 | 一条命令 |
| 数据源 | 同一棵检查器树 | 同一棵检查器树 |
| 何时用 | 人在调样式 | AI 要确认界面结构、写回归 |

Inspector 的 `inspector_tree_text` / `capture_inspector_snapshot` 在**面板未打开时返回 `None`**，
所以命令行场景应该走 tooling，而不是想办法去开面板。

## API 速查

| 入口 | 说明 |
|---|---|
| `SceneRegistry::register(Scene { name, description, build })` | 注册具名场景，重名直接报错 |
| `cli_main(registry) -> anyhow::Result<()>` | 一句话 CLI 入口 |
| `RunOptions::parse(&args)` | 手写参数解析，未知参数报错 |
| `run(&registry, &options) -> (RunOutput, RgbaImage)` | 不开 CLI 直接跑，测试里可用 |
| `apply_script(&mut cx, handle, events, &bounds, &mut trace)` | 单独注入输入事件 |
| `compare_rgba(expected, actual, tolerance) -> PixelDiff` | 像素基线比对 |
| `diff_image(expected, actual, tolerance)` | 生成差异图（超差像素标红） |
| `TraceRecorder::entries()` | 虚拟时钟锚点（帧号决定时间戳，可复现） |

## 最佳实践

- 场景名用「状态」而不是「页面」：`form_empty` / `form_filled` / `form_error`，比一个大场景好断言。
- 断言用 `tree` 里的 `source` + `label`，别断言 `bounds` 绝对值——它随字体与 DPR 变。
- `run()` 可嵌进 `#[rgpui::test]`，比起窗口快；像素基线放 `tests/pixel_baseline.rs` 那种独立用例。
- 无头截图固定 DPR 2，比对基线时两端口径要一致。
