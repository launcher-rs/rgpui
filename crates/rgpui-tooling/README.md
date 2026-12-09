# rgpui-tooling

rgpui 的**无头自检工具**：把「跑一个界面、点它、截图、导出元素树、看时间线」变成一条命令行。

它不参与 rgpui 的运行时，也不是给下游用户用的库（`publish = false`）。定位和 `tests/`、`xtask` 同级：给 agent 和 CI 一个**不写 Rust 测试代码**也能复现界面行为的手段。

## 为什么需要它

rgpui 原本只有 `VisualTestContext`：验证一次交互要写 Rust 测试、编译、跑。这个 crate 把同样的事变成 JSON 驱动：

- **场景**是注册好的具名界面
- **脚本**是 JSON 数组，描述点击、滚轮、拖拽、等待
- **输出**是 PNG、元素树 JSON、时间线 JSONL

agent 可以「看一眼、点一下、再截一张」，不需要改测试文件。

## 快速开始

统一入口是 `rgpui scene`（转发到场景工具 bin）：

```sh
# 列出内置场景
rgpui scene --list

# 渲染 hello 场景，同时导出元素树
rgpui scene --scene hello --snap out.png --tree out.json --width 480 --height 320

# 注入输入脚本后截图
rgpui scene --scene hello --script click.json --snap after-click.png --trace trace.jsonl
```

`rgpui scene` 默认转发到 `cargo run -p rgpui-tooling --bin scene_tool_demo`。等价的直接调用
（脱离 CLI 时）仍可用：

```sh
cargo run -p rgpui-tooling --bin scene_tool_demo -- --list
```

转发目标可在 `rgpui.toml` 配 `[scene]` 段，或用 `rgpui scene --package my-app --bin scene_tool -- ...`
/ `--exe <path>` 指向应用自己的场景工具。

`click.json`：

```json
[
  { "type": "click_key", "key": "increment" },
  { "type": "wait", "seconds": 0.2 }
]
```

## CLI 参数

| 参数 | 说明 |
|---|---|
| `--scene <name>` | 选择具名场景；注册表只有一个场景时可省略 |
| `--snap <path>` | 渲染 PNG 到指定路径 |
| `--tree <path>` | 导出 inspector 元素树与 a11y 树 JSON |
| `--script <path>` | 注入 JSON 输入脚本 |
| `--trace <path>` | 写出虚拟时钟时间锚点 JSONL |
| `--width <px>` | 逻辑窗口宽度，默认 800 |
| `--height <px>` | 逻辑窗口高度，默认 600 |
| `--at <seconds>` | 截图前推进调度器时间，默认 0（上限 60 秒） |
| `--list` | 列出全部场景 |
| `--help` | 显示帮助 |

**注意尺寸口径**：`--width/--height` 是逻辑像素，PNG 是固定 DPR 2 的 device 像素。`--width 480` 得到的图是 960 宽。脚本里的坐标也全部是逻辑像素。

## 内置场景

| 场景 | 用途 |
|---|---|
| `hello` | 文本 + 按钮，验证元素树里的稳定 key 与点击计数 |
| `palette` | 两块纯色板，像素基线用（无文字，跨机器稳定） |
| `drag` | 拖拽条，验证 `drag` / `drag_key` 手势 |
| `timer` | 300ms 定时器，验证 `wait` 时间锚点 |

## 注册自己的场景

场景必须显式注册。`build` 是**函数指针**（`fn`，不是闭包），所以不能捕获外部状态；需要状态时用 `use_state`。

```rust
use rgpui::{AnyElement, App, IntoElement, Window, div, prelude::*, px};
use rgpui_tooling::{Scene, SceneRegistry, cli_main};

fn hello(_window: &mut Window, _app: &mut App) -> AnyElement {
    div()
        .size_full()
        .p(px(16.0))
        .child("hello")
        .into_any_element()
}

fn main() -> anyhow::Result<()> {
    let mut registry = SceneRegistry::new();
    registry.register(Scene {
        name: "hello",
        description: "最小场景",
        build: hello,
    })?;
    cli_main(registry)
}
```

在 `Cargo.toml` 里需要 `rgpui`（`inspector` + `test-support`）、`rgpui-wgpu`（`test-support`）、`anyhow`。

## 输入脚本

脚本是一个 JSON 数组，按顺序派发。带 `_key` 后缀的事件用元素 `.id("...")` 的名字在元素树里查 bounds，取中心点操作——不用猜坐标。

| `type` | 字段 | 说明 |
|---|---|---|
| `click` | `x`, `y` | 在逻辑坐标点击（按下 + 释放） |
| `click_key` | `key` | 按元素 id 点击中心 |
| `move` | `x`, `y` | 移动指针 |
| `wait` | `seconds` | 原地推进虚拟时钟，用于验证定时器/动画中间态 |
| `wheel` | `x`, `y`, `dx`, `dy` | 以**像素**增量滚动 |
| `wheel_key` | `key`, `dx`, `dy` | 按元素 id 定位后滚动 |
| `drag` | `x`, `y`, `dx`, `dy`, `steps?`, `dur?` | 缓动拖拽；`steps` 默认 8，`dur` 默认 0.3 秒 |
| `drag_key` | `key`, `dx`, `dy`, `steps?`, `dur?` | 按元素 id 定位后拖拽 |
| `key` | `key` | 按下并释放一个键，用 rgpui 的 keystroke 语法（`Enter`、`cmd-s`） |
| `text` | `text` | 逐字符输入文本 |

完整示例：

```json
[
  { "type": "move", "x": 40, "y": 20 },
  { "type": "drag_key", "key": "slider", "dx": 60, "dy": 0, "steps": 12, "dur": 0.25 },
  { "type": "wheel_key", "key": "scroll-area", "dx": 0, "dy": -80 },
  { "type": "key", "key": "Enter" },
  { "type": "text", "text": "hello" },
  { "type": "wait", "seconds": 0.5 }
]
```

两个前提：

- `wheel_key` / `drag_key` 的目标必须有 hitbox（绑定了交互回调或 `track_focus` 之类的元素）。
- 滚动区要用 `overflow_y_scrollbar()`；`overflow_y_scroll()` 不消费滚轮事件。

## 输出格式

**PNG**：`--snap` 写出的 RGBA 图，DPR 2。

**元素树 JSON**（`--tree`）：序列化的 `RunOutput`。

```json
{
  "scene": "hello",
  "size": { "width": 480, "height": 320 },
  "image_size": { "width": 960, "height": 640 },
  "at_seconds": 0.0,
  "inspector": { "...": "元素树，含每个元素的 bounds" },
  "a11y": { "...": "无障碍树" },
  "trace": [ "...": "同 --trace" ]
}
```

**时间线 JSONL**（`--trace`）：每行一个锚点，帧号与虚拟时钟严格对应，不读墙钟。

```json
{"frame":0,"time_ms":0.0,"kind":"scene","scene":"hello","detail":{"width":480,"height":320}}
{"frame":0,"time_ms":0.0,"kind":"input","scene":"script","detail":{"type":"click_key","key":"increment","bounds":[24.0,106.5,432.0,32.0]}}
{"frame":1,"time_ms":16.667,"kind":"input","scene":"script","detail":{"type":"wait","seconds":0.2}}
{"frame":2,"time_ms":33.334,"kind":"tick","scene":"script","detail":{}}
{"frame":3,"time_ms":50.001,"kind":"tick","scene":"script","detail":{}}
```

`kind` 取值：`scene`（起点）、`tick`（`--at` 或 `wait` 推进一帧）、`input`（脚本事件）。

帧号规则：每个脚本事件记录在当前帧，处理完推进一帧（拖拽的每个分步各推进一帧）；`wait` 再按秒额外推进多帧。所以 `input` 可以和上一条锚点同帧。

## 像素回归

`tests/pixel_baseline.rs` 用 `palette` 场景和仓库里的 golden PNG 比对。首次生成或有意更新基线：

```sh
UPDATE_GOLDEN=1 cargo test -p rgpui-tooling --test pixel_baseline
```

失败时会把差异图写到系统临时目录的 `rgpui-pixel-diff.png`。

golden 刻意用**无文字**场景：字体、DPR、后端抗锯齿都可能跨机器不同，纯色矩形最稳。要加文字 golden，需要先决定按平台分目录还是放宽容差。

## 限制与约定

- **不发布**：`publish = false`。依赖 `test-support`，场景必须由宿主注册，对外没有独立价值。
- **确定性优先**：所有时间推进走虚拟时钟（固定 16.667ms/帧），不读 `Instant::now()`。同一脚本在同一机器上可重复。
- **无头文字**：Windows 的 `current_platform(true)` 在无头下不初始化 DirectWrite，文字会整段消失；这里统一用 `rgpui_wgpu::CosmicTextSystem`。
- **一次一个场景**：一次运行只构建一个场景，不共享状态。

## 帧预算门禁

`perf_budget` bin 跑一个固定场景（60 面板 × 64 标签，每帧变更 6 个面板），用无头
CPU 绘制的 p50 / p95 与阈值比较，越界就非零退出，可进 CI 当回归门禁：

```sh
cargo run -p rgpui-tooling --release --bin perf_budget -- \
    --warmup 10 --frames 60 --p50-ms 8 --p95-ms 16
```

输出单行 `BUDGET verdict=pass|fail p50=... p95=... frames=...`。不给阈值时只报告不失败。
测量口径是 `window.draw()` 的 CPU 段（布局 + 场景构建 + 文本排版），不含 GPU 提交；
绝对毫秒数随机器差异很大，阈值须按目标机器标定。与端到端 FPS 探针
（`docs/local-perf-baseline.md`）互补：门禁求稳、可复现，FPS 求真实体感。

无头假平台的文本图元边界为零，该场景的 `damage` 读数恒为 0，故门禁只判耗时；
脏区维度的判定能力保留在 `rgpui::FrameBudget`，供真实窗口调用方使用。

## 测试

```sh
cargo test -p rgpui-tooling
```

覆盖：场景注册表、参数解析、脚本解析、trace 虚拟时钟、像素基线、滚轮/拖拽/等待的端到端行为。
