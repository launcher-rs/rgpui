# Input 与 EditorInput 使用指南

> 状态：现行文档。`EditorInput` 自 1.9.0 起内置在 `rgpui::input_ui`，服务于 Word / Markdown /
> Excel 这类"文档内可编辑文本"场景；`Input` 是框架原有的通用输入框。本文说明两者各自适合什么
> 场景、有什么区别、以及如何选用。教程版见 [`rgpui-book/18-editor-input.md`](rgpui-book/18-editor-input.md)，
> 可点击对比见交互文档「基础组件 → 编辑器输入 EditorInput」，可运行示例见
> `cargo run -p showcase --bin form_gallery`（「文档内联编辑 EditorInput」段）。

## 1. 一句话结论

- 普通的对话框、搜索框、表单、设置项 → 用 **`Input`**。
- 文档内可编辑文本，需要和外部静态排版（富文本、表格、PDF 页面）在字号、行高、位置
  上严丝合缝对齐 → 用 **`EditorInput`** + **`EditorMetrics`**。

`EditorInput` 不是替代 `Input`，而是包在 `Input` 外面的一层薄封装。它解决的是一个很
具体的问题：**点击进入编辑态时，文字不能抖**。

## 2. 背景：为什么需要第二个组件

`Input` 的度量（字号、行高、内边距、折行宽度、光标宽度等）分散在多条独立的调用链上：

- 一部分写在 widget 样式上，例如 `.text_size(...)`、`.py(...)`；
- 另一部分写进 `InputState`，通过 `set_font_size_override`、
  `set_line_height_override`、`set_wrap_width_inset` 等接口。

文档类应用有一个特殊难点：静态态用 `StyledText` 等元素按段落字号/行高排版，点击进入
编辑态后换成 `Input`。此时两处度量只要有一项不一致，文字就会跳动、下沉或变色。过去每个
编辑器各自调用上面那组接口，漏掉任何一项都会产生可见抖动。真实踩过的坑：

- Markdown 忘记设字号覆盖，点击标题后文字从 28px 缩回默认 14px；
- Excel 单元格进入编辑态时，输入框默认的纵向内边距让文字整体下沉；
- 行高按字号推导并取整后，与外部段落行高差零点几像素，字形光栅化后表现为上下移动 1px。

这些问题的共同根因是"**写状态**"和"**画 widget**"是两条独立的调用链，靠开发者记得两边
都改。任何一处遗漏都会导致不一致。

## 3. EditorInput 做了什么

核心思路：把度量收拢成**一个数据结构**，让写状态和画 widget 共用同一份。

### 3.1 EditorMetrics：度量的唯一来源

`EditorMetrics` 是一个 `Copy` 结构体，包含与静态排版对齐所需的全部度量：

| 字段 | 含义 |
|------|------|
| `font_size` | 编辑态字号，须与静态段落一致（必填） |
| `line_height` | 行高。`Some` 用固定像素值，`None` 按字号推导 |
| `cursor_width` | 光标宽度。`None` 用平台默认 |
| `wrap_width` | 折行宽度，用于消除切换段落首帧的行数跳变 |
| `wrap_inset` | 折行宽度右侧预留。外部排版器已按相同宽度折行时设为 0 |
| `padding_x` / `padding_y` | 输入框内边距。内联编辑器通常 `padding_y = 0` |
| `row_count` | 外部排版器算好的行数，绕过 auto-grow 的帧延迟 |

它的 `apply_to()` 方法一次性把所有字段写进 `InputState`，并且**带去重**：若状态里记录的
度量与本次完全相同则直接返回，不触发 `cx.notify()`。因此可以安全地在 render 中调用而不
形成重绘循环。

### 3.2 EditorInput：与度量绑定的 widget

`EditorInput` 内部仍然创建普通的 `Input`，但渲染前会用同一份 metrics 设置 widget 样式：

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

它实现了 `Styled`，所以 `.h_full()`、`.w_full()`、`.text_color()` 等样式照常可用；另提供
`show_context_menu(bool)` 控制右键菜单、`state()` 取底层状态（用于聚焦、设置文本）。

### 3.3 两者共享一份数据

`EditorMetrics::apply_to()` 把度量写进 `InputState.editor_metrics` 字段，`EditorInput::render()`
渲染时读回同一份。这样"写状态"和"画 widget"在结构上不可能不一致——这是它和旧做法最本质
的区别。

## 4. 两个组件的区别

| 维度 | `Input` | `EditorInput` |
|------|---------|---------------|
| 定位 | 通用输入框，适用于所有文本输入场景 | 专用于文档内联编辑，与外部静态排版对齐 |
| 度量来源 | 调用方分散调用多个 API，状态与样式各写一遍 | 一个 `EditorMetrics`，同一份既写状态又画 widget |
| 一致性 | 靠调用方保证，漏一项就出错 | 结构上保证一致 |
| 重复刷新 | 每次 `set_*` 都 `notify` | 度量相同时去重，不触发重绘 |
| 额外能力 | — | 折行宽度预置、外部行数覆盖、行高/光标宽度对齐 |
| 适用性 | 对话框、搜索框、表单、设置项 | Word / Markdown / Excel / PDF 等文档内编辑 |

一句话：**`EditorInput` = `Input` + 一份共享度量 + 去重**。通用输入框不必承担这套复杂度，
文档编辑器才需要。

## 5. 如何使用

### 5.1 文档编辑器：用 EditorInput

以 Markdown 为例，构造度量后用 `EditorInput` 渲染：

```rust
use rgpui::input_ui::{EditorInput, EditorMetrics};

let metrics = EditorMetrics {
    font_size: px(size),
    line_height: Some(px(size * ratio)), // 与静态段落行高比例一致
    padding_x: px(0.0),
    padding_y: px(0.0),
    ..Default::default()
};

EditorInput::new(&self.input, metrics)
    .show_context_menu(false)
    .text_color(color)
    .w_full()
```

Word 在段落字号/行高变化时调用 `metrics.apply_to(&self.input, window, cx)` 把新度量同步进
状态；Excel 在 `begin_edit` 时构造 `EditorMetrics` 并 `apply_to`，渲染侧由 `sheet_grid`
读取 `state.editor_metrics` 决定用 `EditorInput` 还是回退到普通 `Input`。

**关键约束**：`font_size` 和 `line_height` 必须与静态渲染使用的值来自同一处计算，否则
`EditorInput` 也只能保证"编辑态内部一致"，无法保证"编辑态与静态态一致"。

### 5.2 普通输入场景：继续用 Input

表单、搜索框等没有"静态态"对照的场景，保持原有写法即可，无需引入 `EditorMetrics`：

```rust
Input::new(&self.input)
    .placeholder("输入公式或值")
    .text_size(px(14.0))
```

### 5.3 兼容既有调用方

`EditorInput` 是薄封装，不改变 `Input` 的任何行为。`sheet_grid` 采用"有度量用
`EditorInput`、无度量回退普通 `Input`"的策略，因此没有接入 `EditorMetrics` 的调用方
行为保持不变。

## 6. 什么时候该用哪个（决策清单）

按下面的顺序判断：

1. 这个输入框**有没有一个静态显示态**需要点击进入编辑（如段落、单元格、PDF 文字）？
   - 没有 → `Input`。
   - 有 → 继续第 2 步。
2. 静态态和编辑态的字号/行高/位置是否必须精确一致（差 1px 就能看出来）？
   - 否 → `Input` 即可。
   - 是 → `EditorInput` + `EditorMetrics`。
3. 是否需要折行宽度预置、外部行数覆盖这类"跨帧对齐"能力（如切换段落时不跳行）？
   - 是 → `EditorInput`。

如果你拿不准，默认用 `Input`：`EditorInput` 是为解决具体抖动问题而生的，不必要的场景
引入它只会增加维护成本。

## 7. 相关 API 变更（合并到 main 时）

`EditorInput` 及配套能力引入了以下破坏性 API 变更，合并时需要 major 版本号与迁移说明：

1. `InputState::set_font_size_override`、`EditorState::set_font_size` 增加 `window` 参数，
   从 `(font_size, cx)` 变为 `(window, font_size, cx)`。
2. `TextRun`、`HighlightStyle`、`FontRun`、`ShapedRun` 四个公开结构体新增
   `pub font_size: Option<Pixels>` 字段。用 struct literal 完整枚举字段的代码需要补上该
   字段；使用 `..Default::default()` 的代码不受影响。

另外 `effective_line_height` 现在对所有 `Input` 统一走 `window.pixel_snap`，把行高对齐到
设备像素网格。这是改善性变化（避免与外部文本排版差零点几像素导致文字下沉），不设置任何
override 的普通 `Input` 无需改动。

## 8. 参考

- 组件源码：`crates/rgpui/src/input_ui/input/editor_input.rs`
- 底层度量接口：`crates/rgpui/src/input_ui/input/state.rs`
- 行高/折行的像素对齐实现：`crates/rgpui/src/input_ui/input/element.rs`
- 教程章节：[`rgpui-book/18-editor-input.md`](rgpui-book/18-editor-input.md)
- 交互对比：`docs/rgpui-docs/` 的「编辑器输入 EditorInput」页（点击静态段落进入编辑，对比 `EditorInput` 与 `Input`）
- 可运行示例：`cargo run -p showcase --bin form_gallery`（「文档内联编辑 EditorInput」段）
- 接入示例：`rujian` 项目的 word / markdown / sheet 编辑器
