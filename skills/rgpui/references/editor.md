# 编辑器（Editor）

**目录：** [概述](#概述) · [feature 门控](#feature-门控) · [快速入门](#快速入门) · [EditorState](#editorstate) · [Editor 组件](#editor-组件) · [行操作/多光标](#行操作多光标) · [LSP 接线](#lsp-接线) · [片段](#片段) · [行内提示/CodeLens](#行内提示codelens) · [粘性顶栏](#粘性顶栏) · [多语言高亮](#多语言高亮) · [自定义 gutter](#自定义-gutter) · [Minimap/Vim/标尺](#minimapvim标尺) · [扩展与 on_edit](#扩展与-on_edit) · [最佳实践](#最佳实践)

## 概述

代码编辑器位于 `crates/rgpui/src/input_ui/editor/`，由 `EditorState`（编排外壳，
内含 `Entity<InputState>` + 大纲缓存）与 `Editor`（消费 `EditorState` 实体 + 粘性
大纲顶栏 + 状态行）组成。许多特性挂在 `impl InputState`（行操作/多光标/自动闭合/
括号匹配/当前行）。

## feature 门控

整个 `editor` 模块 `#[cfg(feature = "editor")]`（`input_ui/mod.rs:26-27`，重导出
`:44-50`），`editor` 蕴含 `lsp`。启用后 `pub use input_ui::*`（`rgpui.rs:529`）
在根导出 `Editor`、`EditorState` 等。Vim 键位由 `input_ui::init`（`mod.rs:76`）经
`editor::vim::init(cx)` 注册（仅在 `editor` feature 下，`:79-80`）。

## 快速入门

```rust
// 需 cargo 依赖开启 rgpui 的 "editor" feature
use rgpui::{Editor, EditorState, prelude::*};

let editor = cx.new(|cx| EditorState::new(window, cx, "fn main() {}\n"));
editor.update(cx, |ed, cx| ed.set_language("rust", window, cx));

// 渲染
Editor::new(&editor)
```

示例：`cargo run -p showcase --bin tools_gallery`（需 `--features editor` 或
`cargo run -p showcase --all-features --bin tools_gallery`）。

## EditorState

`EditorState`（`editor/state.rs:22`）。`new(window, cx, initial: &str)`（`:55`）。
唯一真相源是内部 `Entity<InputState>`。

| 方法 | 位置 | 说明 |
|------|------|------|
| `input() -> &Entity<InputState>` | `:107` | 透传底层状态 |
| `text(cx) -> String` | `:112` | 全文 |
| `set_value(...)` | `:122` | 设置文本 |
| `set_selected_range(range, cx)` | `:135` | 选区 |
| `reveal_offset(offset, cx)` / `reveal_range(range, cx)` | `:144` / `:151` | 滚动可见 |
| `set_folding(bool, window, cx)` | `:158` | 折叠 |
| `set_read_only(bool, cx)` | `:167` | 只读 |
| `set_line_comment_prefix(prefix, cx)` | `:283` | 行注释前缀 |
| `cursor(cx) -> usize` | `:290` | 主光标字节偏移 |
| `set_highlighter(Option<Box<dyn Highlighter>>, window, cx)` | `:298` | 语法高亮 |
| `set_language(&str, window, cx)` | `:314` | 查注册表 + 联动大纲/高亮 |
| `language() -> Option<SharedString>` | `:325` | 当前语言 |
| `set_font_size(Option<Pixels>, cx)` / `font_size()` | `:355` / `:350` | 字号 |
| `outline() -> &[DocumentSymbol]` | `:363` | 大纲缓存 |
| `goto_symbol(&DocumentSymbol, cx)` | `:368` | 跳符号 |
| `syntax_styles(range, cx) -> Vec<(Range<usize>, HighlightStyle)>` | | 按字节范围只读高亮样式 |
| `fold_candidates_version(cx) -> u64` | | 折叠候选版本号（缓存失效判断） |
| `apply_edits(&[(Range<usize>, String)], window, cx)` | | 程序化批量编辑（一次撤销单元，可离屏） |
| `undo_edit(window, cx)` / `redo_edit(window, cx)` | | 公开撤销/重做（可离屏） |
| `set_vim_enabled(bool, cx)` / `vim_enabled(cx)` / `vim_mode(cx)` | `:218`/`:234`/`:239` | Vim |
| `set_rulers(Vec<usize>, cx)` / `set_ruler_color` | `:179` / `:186` | 标尺 |
| `set_gutter_style(GutterStyle, cx)` / `gutter_style(cx)` | `:194` / `:202` | 行号沟槽样式 |
| `set_bracket_rainbow_enabled(bool, cx)` | `:208` | 括号彩虹 |
| `chrome_geometry(cx) -> Option<ChromeGeometry>` | `:271` | gutter/行号几何 |

`ChromeGeometry`（`:247`）：`gutter_end`/`numbers_end`/`fold_end`/`text_start`。

`GutterStyle`（`input/state.rs`）：行号沟槽样式，对标 gpui-kit 的 editor
`GutterStyle`——`width`（数字区最小宽）/ `gap`（数字区与正文间距）/
`color`、`active_color`（普通/当前行行号颜色，覆盖高亮主题）/
`font_size`、`font_family`（行号字体，默认跟正文）；各字段 `None` 回落到
主题/测量默认。

## Editor 组件

`Editor`（`editor/editor_ui.rs:303`）：`new(&Entity<EditorState>)`（`:318`）、
`font_size(Pixels)`（`:366`）、`show_context_menu(bool)`（`:360`）、
`context_menu_extra`（`:330`）、`context_menu_override`（`:345`），`impl Styled`。
渲染含粘性大纲顶栏与状态行。

## 行操作/多光标

- **行操作**（`editor/line_ops.rs`，`impl InputState`）：`MoveLineUp/Down`、
  `CopyLine`、`DeleteLine`、`JoinLines` 等 action（`input_ui/mod.rs:55-58` 重导出，
  仅 `editor` feature）。
- **多光标**（`editor/multicursor.rs`）：`has_multiple_cursors()`（`:24`）、
  `extra_selections()`（`:29`）、`clear_extra_cursors(cx)`（`:34`）；
  action `AddCursorAbove`/`AddCursorBelow`。
- **自动闭合**：`auto_close.rs`；`InputState::auto_close_pairs(bool)` 开关；
  `surround_selection(bool)` / `set_surround_selection(enabled, cx)` / `surround_selection_enabled()`
  控制输入开括号时是否环绕选区；`auto_close_pair_at(offset, ch) -> bool` 在任意偏移检查配对规则。
- **括号匹配**：`bracket_match.rs`；`bracket_match(bool)`（`:772`）。
- **当前行**：`current_line.rs`；`current_line_highlight(bool)`（`:810`）。

## LSP 接线

`editor/lsp_attach.rs`（`impl EditorState`）：provider 注入 + 防抖 + 诊断下划线。

| 方法 | 位置 |
|------|------|
| `set_completion_provider(...)` | `:215` |
| `set_completion_insert_handler(Option<CompletionInsertHandler>, cx)` | | 宿主自行展开补全插入（单次撤销单元由宿主负责） |
| `set_diagnostics_provider(...)` | `:309` |
| `set_hover_provider(...)` | `:323` |
| `set_formatting_provider(...)` / `set_rename_provider(...)` | `:337` / `:683` |
| `set_definition_provider(...)` / `goto_definition(...)` / `find_references(...)` | `:568` / `:587` / `:617` |
| `set_semantic_tokens_provider(...)` / `request_semantic_tokens(...)` | `:452` / `:472` |
| `set_signature_help_provider(...)` / `request_signature_help(...)` | `:350` / `:526` |
| `request_document_highlights(...)` / `request_formatting(...)` / `request_rename(...)` | `:371` / `:736` / `:698` |
| `set_document_uri(Option<Uri>, cx)` / `document_uri()` | `:793` / `:799` |
| `set_position_encoding(PositionEncodingKind, cx)` / `position_encoding()` | `:813` / `:823` |
| `set_auto_completion_enabled(bool, cx)` / `auto_completion_enabled()` | `:229` / `:239` |
| `set_auto_completion_min_prefix_len(usize, cx)` | `:246` |
| `request_completions(window, cx)` / `accept_completion(...)` / `dismiss_completion(cx)` | `:852`/`:932`/`:961` |
| `completion_menu_active()` / `select_next_completion(cx)` / `select_previous_completion(cx)` | `:970`/`:975`/`:985` |
| `diagnostics() -> &[DiagnosticEntry]` | `:838` |
| `request_diagnostics(window, cx)` | `:995` |
| `request_hover(offset, window, cx)` / `dismiss_hover(cx)` / `hover_state()` | | `HoverProvider::immediate()` 可跳过延时；`HoverResponse.summary/link/immediate` 供宿主立即渲染 |
| `set_hover_enabled(bool, cx)` / `hover_enabled()` | | 宿主工具提示总开关（默认开）；关后 `request_hover` 为 no-op 且立即收起已有提示，切换只做局部失效不整窗重绘 |

悬停工具提示由宿主渲染：注入 `HoverProvider` 后在合适时机调 `request_hover`，
每帧从 `hover_state()` 读状态画浮层。宿主可用 `set_hover_enabled(false, cx)` 一键关闭
（如接到设置面板的 `Switch`）——关闭只 `cx.notify()` 做局部失效，按下与释放开关都不会
触发整窗重绘；在途请求会被作废，不会在关闭后重新点亮。

**位置编码必须照抄服务器的协商结果。** LSP 的 `Position.character` 单位由服务器
`initialize` 结果里的 `capabilities.position_encoding` 决定（缺省 **UTF-16 码元**），
既不是字节也不是码点 —— 按字节发/收，任何含中文（3 字节）或 emoji（代理对）的行都会错位。

```rust
let encoding = result.capabilities.position_encoding.clone()
    .unwrap_or(lsp_types::PositionEncodingKind::UTF16);
editor.update(cx, |state, cx| state.set_position_encoding(encoding, cx));
```

设置后诊断下划线、格式化/重命名/Code Action 的编辑应用、语义高亮解码全部按该编码换算。
公开换算入口：`lsp::PositionMapping::offset_to_position_with` /
`position_to_offset_with`（`lsp/types.rs`），语义高亮用
`SemanticTokensHighlighter::decode_runs_with`（`lsp/semantic_tokens.rs`）。
同一位置的多条编辑按「起点倒序 → 范围长者先 → 同范围按服务端顺序倒着写」应用
（`lsp_attach::positioned_offsets`），连续插入不会被后面的编辑吃掉或颠倒。

> `RopeExt::position_to_offset` / `offset_to_position` 是**码点**口径，服务于
> `InputState::cursor_position` 这类人读坐标，不要拿来换算 LSP 报文。
> stdio LSP 传输在 `lsp/stdio.rs`（子进程 + JSON-RPC）。

## 片段

`editor/snippets.rs`（`impl EditorState`）：`expand_snippet(template, window, cx)`（`:158`）、
`next_placeholder(cx)`（`:263`）、`prev_placeholder(cx)`（`:276`）、
`snippet_active()`（`:288`）、`exit_snippet(cx)`（`:293`）。

## 行内提示/CodeLens

- **行内提示**（`editor/inlay_hints.rs`，`impl EditorState`）：`set_inlay_provider(...)`（`:84`）、
  `set_inlay_hints_enabled(bool, cx)`（`:99`）、`inlay_hints_enabled(cx)`（`:110`）、
  `inlay_hint_list(cx)`（`:116`）、`request_inlay_hints(window, cx)`（`:125`）。
  类型 `InlayHint`/`InlayProvider`（`editor/mod.rs:42`）。
- **CodeLens**（`editor/codelens.rs`）：`set_codelens_provider(...)`（`:105`）、
  `codelenses()`（`:119`）、`request_codelenses(window, cx)`（`:127`）；
  `CodeLensOverlay::new(&Entity<EditorState>)`（`:199`）+ `on_lens(...)`（`:207`）。
  类型 `CodeLens/CodeLensOverlay/CodeLensProvider/ResolvedCodeLens`（`mod.rs:36`）。

## 长行性能

`input_ui/long_line.rs`：无软换行、左对齐、等宽网格校验通过的足够长行（`MIN_LONG_LINE_BYTES = 512`）
只塑形可见横向窗口，窗口外部分按 cell 宽度换算。`LongLineIndex` 提供列 ↔ 字节 ↔ x 索引；
`LongLineCache` 挂在 `InputState` 上，按行文本容量（4MiB）淘汰最久未用条目、内容指纹校验跨帧/编辑复用。
tab、控制字符、宽字符、组合字符、RTL/双向控制、比例字体（`detect_monospace_cell` 探针不等宽）、
软换行、短行一律回退完整塑形。光标/命中测试/滚动宽度都走索引，光标滚出窗口时 `prepaint` 同帧重算窗口。

## 粘性顶栏与固定行

`editor/sticky_scroll.rs`（`impl EditorState`）：`sticky_stack(cx)`（`:114`）、
`sticky_stack_for_offset(offset)` / `sticky_line_at(offset) -> Option<usize>`、
`set_sticky_scroll(bool, cx)`（`:145`）、`sticky_scroll_enabled()`（`:151`）、
`set_sticky_position(StickyPosition, cx)`（`:157`）、`sticky_position()`（`:163`）。
`StickyPosition`（`mod.rs:51`）。

- **固定行 sticky scroll**：`StickyLineProvider` trait（`:34`，`fn sticky_lines(&self, text, top_row) -> Vec<usize>`，
  也支持 `Fn(&Rope, usize) -> Vec<usize>` 闭包），经 `set_sticky_line_provider(Option<Rc<dyn ...>>, cx)`（`:168`）
  注入；`sticky_lines(cx)`（`:178`）按当前视口顶部行取结果并过滤越界行（开关关闭或无提供者返回空）；
  `goto_sticky_line(row, cx)`（`:198`）把光标移到该行行首并滚动可见。
  `Editor` 在编辑区顶部用绝对定位浮层逐行绘制这些固定行（按 `syntax_styles` 着色，空行也占位），
  点击浮层行即跳转；有固定行时顶栏不再显示光标大纲面包屑，无固定行回退原面包屑。

## 多语言高亮

注册表在 `crate::highlight`（`pub mod highlight;` `rgpui.rs:257`）：

- `highlight::register_highlighter(language: &'static str, factory)`（`highlight/mod.rs:208`）
- `highlight::highlighter_for(language: &str) -> Option<Box<dyn Highlighter>>`（`:218`）
- 内置：`highlight::rust_highlighter()`（需 `tree-sitter` feature）、
  `json_highlighter()` / `toml_highlighter()`（`highlight/mod.rs:31/34/36`）。

用法：`editor.update(cx, |ed, cx| ed.set_language("rust", window, cx))`；未注册语言
静默降级为纯文本。

## 自定义 gutter

`editor/gutter.rs`（`impl EditorState`）：`add_gutter_provider(...)`（`:50`）、
`remove_gutter_provider(id, cx)`（`:72`）、`set_gutter_provider_enabled(id, bool, cx)`（`:83`）、
`set_gutter_column_enabled(bool, cx)`（`:97`）、`gutter_column_enabled(cx)`（`:105`）、
`gutter_providers(cx)`（`:111`）。

## Minimap/Vim/标尺/搜索

- **Minimap**（`editor/minimap.rs`）：`set_minimap_enabled(bool, cx)`（`:118`）、
  `minimap_enabled()`（`:124`）。
- **搜索匹配器**（`editor/search.rs`）：`SearchMatch`/`SearchMatcher`/`FnSearchMatcher`；
  `EditorState::set_search_matcher`/`set_search_matches`/`search_matches`/
  `refresh_search_matches`/`replace_search_match`（匹配结果高亮与 minimap 共用同一份）。
- **Vim**（`editor/vim.rs`，三态）：`VimMode::{Normal, Insert, Visual}`（`:43`，
  默认 Normal）；`VimKey`（`mod.rs:46`）；`EditorState::set_vim_enabled` 等。
- **标尺 + 括号彩虹**：标尺在 `input_ui/indent.rs`；括号彩虹在 `editor/bracket_match.rs`；
  `EditorState::set_rulers`/`set_ruler_color`/`set_bracket_rainbow_enabled`。
- **缩进引导线**（`input_ui/indent.rs`，`InputState`）：`indent_guides(bool)`/`set_indent_guides(bool, window, cx)`
  开关（多行生效）；`indent_guide_width(Option<Pixels>)`/`set_indent_guide_width` 每个缩进级别宽度
  （`None` 回退到 tab 宽度）；`indent_guide_line_width`/`set_indent_guide_line_width` 线宽（`None` 默认 1px）；
  `indent_guide_offset`/`set_indent_guide_offset` 水平位置偏移；`set_indent_guide_color`/
  `set_indent_guide_active_color` 普通/当前块颜色。空白行与折行延续、当前块加强由
  `collect_indent_guides` 计算。

## 扩展与 on_edit

`editor/extensions.rs`：

- `EditorExtension` trait（`:30`）：`name()` + `on_edit(&EditEvent)`。
- `EditorExtensionFactory`（`:38`）：`Box<dyn Fn() -> Box<dyn EditorExtension> + Send + Sync>`。
- `EditEvent`（`:22`）：`{ cursor, text_len }`。
- `EditHandler`（`:44`）：`Rc<dyn Fn(&EditEvent, &mut Window, &mut Context<EditorState>)>`。
- `register_editor_extension(name, factory)`（`:51`）、`editor_extension(name)`（`:58`）。
  `EditorState` 侧按名挂载扩展（`attach_extension`），文本变更时逐个调 `on_edit`。

> **重入警告：** `EditHandler`/`on_edit` 回调内禁止直接改文本（会重入管线），
> 需 `cx.spawn`/`defer` 延后或只读。

## 最佳实践

- **启用 `editor` feature** 才能用 `Editor`/`EditorState`；内置 Rust 高亮还需
  `tree-sitter`（wasm 不可用）。
- **`EditorState` 是编排外壳**，需要底层能力时取 `ed.input()` 操作 `InputState`。
- **换语言用 `set_language`**（自动查注册表 + 刷新大纲），或 `set_highlighter` 直接注入。
- **LSP 能力一律通过 provider 注入**，核心不内置网络/子进程协议实现细节。
- **`on_edit` 回调只读**，编辑副作用一律延后到 `defer`/`spawn`。
