# 文档内联编辑：EditorInput

`EditorInput` 与配套的 `EditorMetrics` 位于 `rgpui` 的 `input_ui` 模块：

```rust
use rgpui::input_ui::{EditorInput, EditorMetrics};
```

源码：`crates/rgpui/src/input_ui/input/editor_input.rs`。它服务于 Word / Markdown / Excel
这类「文档内可编辑文本」场景：静态态用段落、单元格排版，点击进入编辑态后换成输入框，
两者在字号、行高、内边距与位置上必须严丝合缝。普通表单、搜索框、对话框仍然使用 `Input`。

## 18.1 一句话选型

- 普通输入框（对话框、搜索框、表单、设置项）→ **`Input`**。
- 文档内可编辑文本，需要和外部静态排版（富文本、表格、PDF 页面）对齐 → **`EditorInput` + `EditorMetrics`**。

`EditorInput` 不是替代 `Input`，而是包在 `Input` 外面的一层薄封装。它解决的是一个很具体的
问题：**点击进入编辑态时，文字不能抖、不能缩、不能下沉**。

## 18.2 为什么需要第二个组件

`Input` 的度量（字号、行高、内边距、折行宽度、光标宽度等）分散在多条调用链上：

- 一部分写在 widget 样式上，例如 `.text_size(...)`、`.py(...)`；
- 另一部分写进 `InputState`，通过 `set_font_size_override`、`set_line_height_override`、
  `set_wrap_width_inset` 等接口。

文档应用进入编辑态时，两处度量只要有一项不一致，文字就会跳动、下沉或变色。真实踩过的坑：

- Markdown 忘记设字号覆盖，点击标题后文字从 28px 缩回默认 14px；
- Excel 单元格进入编辑态时，输入框默认的纵向内边距让文字整体下沉；
- 行高按字号推导并取整后，与外部段落行高差零点几像素，光栅化后表现为上下移动 1px。

共同根因是「写状态」和「画 widget」是两条独立的调用链，靠开发者记得两边都改，漏一处就出错。
`EditorInput` 把度量收拢成一份 `EditorMetrics`，写状态和画 widget 共用同一份数据。

## 18.3 EditorMetrics：度量的唯一来源

`EditorMetrics` 是 `Copy` 结构体，字段都是「与静态渲染对齐后的目标值」：

| 字段 | 类型 | 含义 |
|------|------|------|
| `font_size` | `Pixels` | 编辑态字号，须与静态段落一致（默认 14px） |
| `line_height` | `Option<Pixels>` | 行高。`Some` 用固定像素值，`None` 按字号推导 |
| `cursor_width` | `Option<Pixels>` | 光标宽度。`None` 用平台默认 |
| `wrap_width` | `Option<Pixels>` | 折行宽度，预置 display_map 与 auto-grow 行数，避免首帧跳行 |
| `wrap_inset` | `Pixels` | 折行宽度右侧预留。外部排版器已按相同宽度折行时设为 0 |
| `padding_x` | `Pixels` | 水平内边距（widget 的 `px`） |
| `padding_y` | `Pixels` | 垂直内边距（widget 的 `py`）。内联编辑器通常为 0 |
| `row_count` | `Option<usize>` | 外部排版器算好的行数，绕过 auto-grow 的帧延迟 |

`EditorMetrics::apply_to(&self, input, window, cx)` 一次性把所有字段写进 `InputState`，并且
**带去重**：状态里记录的度量与本次完全相同就直接返回，不触发 `cx.notify()`。因此可以安全地
在 `render` 中调用，不会形成重绘循环。

## 18.4 EditorInput：与度量绑定的 widget

`EditorInput::new(&state, metrics)` 内部仍然创建普通的 `Input`，但渲染前会调用
`metrics.apply_to(...)` 把同一份度量同步到状态，并用它设置 widget 样式：

```rust
let mut input = Input::new(&self.input)
    .appearance(false)
    .bordered(false)
    .focus_bordered(false)
    .p(px(0.0))
    .px(self.metrics.padding_x)
    .py(self.metrics.padding_y)
    .text_size(self.metrics.font_size);
```

它实现了 `Styled`，所以 `.w_full()`、`.h_full()`、`.text_color()` 等样式照常可用；另提供：

- `show_context_menu(bool)`：控制输入框自带的右键菜单；
- `state()`：取底层 `Entity<InputState>`，用于聚焦、设置文本等操作。

`EditorMetrics::apply_to()` 写进 `InputState` 的度量，`EditorInput::render()` 渲染时读回同一份。
这样「写状态」和「画 widget」在结构上不可能不一致——这是它和旧做法最本质的区别。

## 18.5 与 Input 对比

| 维度 | `Input` | `EditorInput` |
|------|---------|---------------|
| 定位 | 通用输入框，适用于所有文本输入场景 | 专用于文档内联编辑，与外部静态排版对齐 |
| 度量来源 | 调用方分散调用多个 API，状态与样式各写一遍 | 一个 `EditorMetrics`，同一份既写状态又画 widget |
| 一致性 | 靠调用方保证，漏一项就出错 | 结构上保证一致 |
| 重复刷新 | 每次 `set_*` 都 `notify` | 度量相同时去重，不触发重绘 |
| 额外能力 | — | 折行宽度预置、外部行数覆盖、行高 / 光标宽度对齐 |
| 适用场景 | 对话框、搜索框、表单、设置项 | Word / Markdown / Excel / PDF 等文档内编辑 |

一句话：**`EditorInput` = `Input` + 一份共享度量 + 去重**。通用输入框不必承担这套复杂度，
文档编辑器才需要。

## 18.6 如何使用

### 点击进入编辑的最小写法

以 Word / Markdown 段落为例：静态态用 `div` 按同一组字号、行高排版，点击后切到
`EditorInput`，两边共用一份 `EditorMetrics`。

```rust
use rgpui::input_ui::{EditorInput, EditorMetrics, InputEvent, InputState};

let metrics = EditorMetrics {
    font_size: px(20.0),
    line_height: Some(px(32.0)),
    wrap_inset: px(0.0),
    padding_x: px(0.0),
    padding_y: px(0.0),
    ..Default::default()
};

let state = cx.new(|cx| {
    InputState::new(window, cx)
        .multi_line(true)
        .rows(2)
        .default_value("点击这段文字进入编辑态。")
});

// 失焦时退出编辑态
cx.subscribe(&state, |this, _, event: &InputEvent, cx| {
    if matches!(event, InputEvent::Blur) && this.editing {
        this.editing = false;
        cx.notify();
    }
})
.detach();

// render：静态态与编辑态二选一
if self.editing {
    EditorInput::new(&state, metrics)
        .show_context_menu(false)
        .w_full()
        .text_color(color)
        .into_any_element()
} else {
    div()
        .text_size(px(20.0))
        .line_height(px(32.0))
        .text_color(color)
        .child(text)
        .cursor_text()
        .on_click(cx.listener(|this, _, window, cx| {
            this.editing = true;
            this.state.update(cx, |state, cx| state.focus(window, cx));
            cx.notify();
        }))
        .into_any_element()
}
```

**关键约束**：`font_size` 和 `line_height` 必须与静态渲染使用的值来自同一处计算，否则
`EditorInput` 也只能保证「编辑态内部一致」，无法保证「编辑态与静态态一致」。

### Word / Markdown

段落字号或行高变化时调用 `metrics.apply_to(&self.input, window, cx)` 把新度量同步进状态，
渲染时使用 `EditorInput`。标题、正文、代码块各自维护一组与静态排版同源的度量。

### Excel / SheetGrid

`sheet_grid` 采用「有度量用 `EditorInput`、无度量回退普通 `Input`」的策略：应用在
`begin_edit` 时构造 `EditorMetrics` 并写入 `InputState`，网格渲染侧读取
`state.editor_metrics` 决定用哪个组件。没有接入 `EditorMetrics` 的既有调用方行为保持不变。

### 普通输入场景：继续用 Input

表单、搜索框等没有「静态态」对照的场景，保持原有写法即可，无需引入 `EditorMetrics`：

```rust
Input::new(&self.input)
    .placeholder("输入公式或值")
    .text_size(px(14.0))
```

## 18.7 决策清单

按顺序判断：

1. 这个输入框**有没有静态显示态**需要点击进入编辑（段落、单元格、PDF 文字）？
   - 没有 → `Input`。
   - 有 → 继续第 2 步。
2. 静态态和编辑态的字号 / 行高 / 位置是否必须精确一致（差 1px 就能看出来）？
   - 否 → `Input` 即可。
   - 是 → `EditorInput` + `EditorMetrics`。
3. 是否需要折行宽度预置、外部行数覆盖这类「跨帧对齐」能力（如切换段落时不跳行）？
   - 是 → `EditorInput`。

拿不准时默认用 `Input`：`EditorInput` 是为解决具体抖动问题而生的，不必要的场景引入它
只会增加维护成本。

## 18.8 交互演示与示例

| 入口 | 内容 |
|------|------|
| 交互文档「基础组件 → 编辑器输入 EditorInput」 | 点击静态段落进入编辑态，对比 `EditorInput` 与普通 `Input`；含度量字段表与可复制代码 |
| `cargo run -p showcase --bin form_gallery` | 「文档内联编辑 EditorInput」段：左右并排点击对比 |
| `docs/editor-input-guide.md` | 使用指南：背景、区别、取舍与 API 变更说明 |
| `crates/rgpui/src/input_ui/input/editor_input.rs` | 组件源码与回归测试 |

## 18.9 兼容与迁移注意

`EditorInput` 及配套能力引入的破坏性 API 变更（合并到 main 时需要 major 版本号与迁移说明）：

1. `InputState::set_font_size_override`、`EditorState::set_font_size` 增加 `window` 参数，
   从 `(font_size, cx)` 变为 `(window, font_size, cx)`。
2. `TextRun`、`HighlightStyle`、`FontRun`、`ShapedRun` 四个公开结构体新增
   `pub font_size: Option<Pixels>` 字段。用 struct literal 完整枚举字段的代码需要补上该字段；
   使用 `..Default::default()` 的代码不受影响。

另外 `effective_line_height` 对所有 `Input` 统一走 `window.pixel_snap`，把行高对齐到设备像素
网格。这是改善性变化（避免与外部文本排版差零点几像素导致文字下沉），不设置任何 override
的普通 `Input` 无需改动。

## 18.10 参考

- 组件源码：`crates/rgpui/src/input_ui/input/editor_input.rs`
- 底层度量接口：`crates/rgpui/src/input_ui/input/state.rs`
- 行高 / 折行的像素对齐实现：`crates/rgpui/src/input_ui/input/element.rs`
- 使用指南：[`docs/editor-input-guide.md`](../editor-input-guide.md)
- 接入示例：`rujian` 项目的 word / markdown / sheet 编辑器
