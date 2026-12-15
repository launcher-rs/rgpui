//! LSP 编辑器侧接线（M2，`editor` feature 门控）。
//!
//! 拉模型：应用实现 provider trait（[`CompletionProvider`] /
//! [`DiagnosticsProvider`] / [`HoverProvider`]，传输层自理）后注入
//! `EditorState`；触发经 epoch 防抖（`cx.spawn_in` + 后台 timer，tooltip 同款，
//! 旧请求自动作废）；诊断经内部输入的独立装饰集合下划线渲染；补全状态同步到
//! `CompletionPopupState`（应用渲染 `CompletionPopup`，`on_change` 回写确认）。
//!
//! 边界（文档注明即契约）：推送模型不接（`on_diagnostics` 回调无 cx，进不了 UI
//! 线程，provider 侧需自行缓存、由拉模型取走）；LSP 行列按 UTF-8 字节列换算
//! （与 `Editor` 状态行一致，CJK 以字节计）；补全确认只做纯文本插入，snippet
//! 展开是 M3 的事；悬停浮层的位置锚定（鼠标/光标像素坐标）不做，状态 + 应用层
//! 渲染闭环，见 `editor` 演示页。

use std::rc::Rc;
use std::time::Duration;

use crate::lsp::{
    CompletionPopupState, CompletionProvider, CompletionState, DefinitionProvider, DefinitionState,
    DiagnosticEntry, DiagnosticsProvider, FormattingProvider, HoverProvider, HoverState,
    PositionMapping, RenameProvider, SemanticTokenTypeMap, SemanticTokensHighlighter,
    SemanticTokensPayload, SemanticTokensProvider, SignatureHelpProvider, SignatureHelpState,
};
use crate::prelude::ActiveTheme as _;
use crate::{
    App, Context, Entity, HighlightStyle, Hsla, SharedString, Task, UnderlineStyle, Window, px,
};
use lsp_types::{
    CompletionContext, CompletionResponse, CompletionTriggerKind, DiagnosticSeverity,
    InsertTextFormat, PositionEncodingKind, TextEdit, Uri,
};
use std::ops::Range;

use super::super::decorations::{TextDecoration, normalize};
use super::state::EditorState;
use crate::input_ui::TextDecorationCollection;

/// 补全请求防抖（输入后等用户停手再问 provider）。
const COMPLETION_DEBOUNCE: Duration = Duration::from_millis(150);
/// 诊断请求防抖（比补全慢一拍，server 侧多为全量计算）。
const DIAGNOSTICS_DEBOUNCE: Duration = Duration::from_millis(500);
/// 悬停请求防抖（鼠标划过连续触发时只算最后一次）。
const HOVER_DEBOUNCE: Duration = Duration::from_millis(200);

/// 宿主补全插入处理器：宿主可自行展开接受的补全项（文本 + 选区），作为一次撤销单元。
pub type CompletionInsertHandler =
    Rc<dyn Fn(&crate::lsp::Completion, &mut EditorState, &mut Window, &mut Context<EditorState>)>;

/// LSP 接入状态（`EditorState` 内嵌小字段，不另起 Entity）。
pub(super) struct LspAttach {
    /// 补全 provider（应用注入，传输自理）。
    completion_provider: Option<Rc<dyn CompletionProvider>>,
    /// 宿主补全插入处理器；设置后 `accept_completion` 交给宿主展开。
    completion_insert_handler: Option<CompletionInsertHandler>,
    /// 诊断 provider（应用注入，传输自理）。
    diagnostics_provider: Option<Rc<dyn DiagnosticsProvider>>,
    /// 悬停 provider（应用注入，传输自理）。
    hover_provider: Option<Rc<dyn HoverProvider>>,
    /// 宿主管理工具提示的总开关（默认开；关后 `request_hover` 不请求并立即收起已有提示）。
    hover_enabled: bool,
    /// 格式化 provider（应用注入，传输自理）。
    formatting_provider: Option<Rc<dyn FormattingProvider>>,
    /// 重命名 provider（应用注入，传输自理）。
    rename_provider: Option<Rc<dyn RenameProvider>>,
    /// 定义 / 引用 provider（应用注入，传输自理）。
    definition_provider: Option<Rc<dyn DefinitionProvider>>,
    /// 定义 / 引用跳转结果（最近一次请求）。
    definition: DefinitionState,
    /// 签名提示 provider（应用注入，传输自理）。
    signature_help_provider: Option<Rc<dyn SignatureHelpProvider>>,
    /// 签名提示状态（最近一次请求；应用层渲染浮层）。
    signature_help: SignatureHelpState,
    /// 同符号高亮（最近一次请求；渲染为背景装饰）。
    document_highlights: Vec<crate::lsp::DocumentHighlight>,
    /// 同符号高亮装饰集合（内部输入上独立一层）。
    highlights_collection: Option<TextDecorationCollection>,
    /// 当前文档 URI（诊断请求按 URI 取数，未设置时不请求）。
    document_uri: Option<Uri>,
    /// LSP 列号单位（服务器 `initialize` 结果里的 `positionEncoding`；缺省 UTF-16）。
    position_encoding: PositionEncodingKind,
    /// 补全状态（选中/可见/列表）。
    completion: CompletionState,
    /// 补全弹窗状态（应用渲染 `CompletionPopup` 用，与 `completion` 同步）。
    popup: Entity<CompletionPopupState>,
    /// 当前文档诊断（装饰集合的渲染源）。
    diagnostics: Vec<DiagnosticEntry>,
    /// 诊断下划线装饰集合（内部输入上独立一层，见 [`TextDecorationCollection`]）。
    diagnostics_collection: Option<TextDecorationCollection>,
    /// 悬停状态。
    hover: HoverState,
    /// 输入时自动请求补全（默认关；开后文本变更触发，见 `maybe_auto_complete`）。
    auto_completion: bool,
    /// 自动补全的单词前缀最小长度（默认 2；触发字符不受此限制）。
    auto_min_prefix_len: usize,
    /// 确认补全后的写入会触发一次 `Change`，此标记将其消费掉，避免弹窗刚收起又弹出。
    auto_suppress_once: bool,
    /// 请求 epoch（防抖作废旧请求用，tooltip 同款）。
    epoch: u64,
    /// 在途请求任务（持有防取消，tooltip 同款；新请求覆盖即取消旧请求）。
    _lsp_task: Option<Task<()>>,
}

impl LspAttach {
    /// 创建接入状态（补全弹窗状态需 cx 建实体）。
    pub(super) fn new(popup: Entity<CompletionPopupState>) -> Self {
        Self {
            completion_provider: None,
            completion_insert_handler: None,
            diagnostics_provider: None,
            hover_provider: None,
            hover_enabled: true,
            formatting_provider: None,
            rename_provider: None,
            definition_provider: None,
            definition: DefinitionState::default(),
            signature_help_provider: None,
            signature_help: SignatureHelpState::default(),
            document_highlights: Vec::new(),
            highlights_collection: None,
            document_uri: None,
            position_encoding: PositionEncodingKind::UTF16,
            completion: CompletionState::default(),
            popup,
            diagnostics: Vec::new(),
            diagnostics_collection: None,
            hover: HoverState::default(),
            auto_completion: false,
            auto_min_prefix_len: 2,
            auto_suppress_once: false,
            epoch: 0,
            _lsp_task: None,
        }
    }

    /// 下一请求 epoch（旧请求看到 epoch 不一致即作废）。
    fn next_epoch(&mut self) -> u64 {
        self.epoch = self.epoch.wrapping_add(1);
        self.epoch
    }
}

/// 补全单词字符（光标前后扫描与确认替换共用；`.`/`:` 是触发字符，不算词内）。
fn is_completion_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// 光标前连续单词的起始字节偏移（确认替换与自动触发的前缀长度共用）。
fn word_start_before(text: &ropey::Rope, cursor: usize) -> usize {
    let mut start = 0;
    let mut off = 0;
    for ch in text.slice(..cursor).chars() {
        off += ch.len_utf8();
        if !is_completion_word_char(ch) {
            start = off;
        }
    }
    start
}

/// 光标处单词的字节范围（确认补全时整体替换，避免 `pr` + `print` 叠成 `prprint`）。
///
/// 后半词一并吃掉（`print|ln` 确认后不留 `ln` 尾巴，与 VSCode 默认一致）；
/// `obj.pr` 只换 `pr`（`.` 不算词内）。
fn word_range_at(text: &ropey::Rope, cursor: usize) -> std::ops::Range<usize> {
    let len = text.len();
    let cursor = cursor.min(len);
    // 前半：最后一个非词字符之后的位置。
    let start = word_start_before(text, cursor);
    // 后半：遇到非词字符即停。
    let mut end = cursor;
    for ch in text.slice(cursor..).chars() {
        if !is_completion_word_char(ch) {
            break;
        }
        end += ch.len_utf8();
    }
    start..end
}

/// 诊断严重程度 → 下划线颜色。
fn diagnostic_color(severity: DiagnosticSeverity) -> Hsla {
    match severity {
        DiagnosticSeverity::ERROR => crate::red_400(),
        DiagnosticSeverity::WARNING => crate::yellow_400(),
        _ => crate::gray_400(),
    }
}

/// 诊断严重程度 → 下划线形状（错误波浪，警告直线，其余点状）。
fn diagnostic_wavy(severity: DiagnosticSeverity) -> bool {
    severity == DiagnosticSeverity::ERROR
}

/// 把 LSP 编辑列表换算成字节区间，并按「倒序应用」排好序。
///
/// 倒序是为了让靠前编辑的字节位置不受后面写入影响。同一位置有多条编辑时
/// 先应用范围更长的那条（短插入点落在替换区间之外，不会被吃掉）；范围
/// 完全相同的按服务端顺序倒着写 —— 连续多次插入拼出的文本才与服务端一致。
pub(crate) fn positioned_offsets(
    text: &ropey::Rope,
    edits: &[TextEdit],
    encoding: &PositionEncodingKind,
) -> Vec<(Range<usize>, SharedString)> {
    let mut offsets: Vec<(Range<usize>, SharedString)> = edits
        .iter()
        .map(|edit| {
            (
                PositionMapping::position_to_offset_with(text, edit.range.start, encoding.clone())
                    ..PositionMapping::position_to_offset_with(
                        text,
                        edit.range.end,
                        encoding.clone(),
                    ),
                SharedString::from(edit.new_text.clone()),
            )
        })
        .collect();
    offsets.reverse();
    offsets.sort_by(|a, b| b.0.start.cmp(&a.0.start).then(b.0.end.cmp(&a.0.end)));
    offsets
}

impl EditorState {
    /// 设置补全 provider（应用实现传输后注入；传 `None` 断开）。
    pub fn set_completion_provider(
        &mut self,
        provider: Option<Rc<dyn CompletionProvider>>,
        cx: &mut Context<Self>,
    ) {
        self.lsp.completion_provider = provider;
        if self.lsp.completion_provider.is_none() {
            self.dismiss_completion(cx);
        }
    }

    /// 设置宿主补全插入处理器。设置后 `accept_completion` 交给宿主展开补全项。
    pub fn set_completion_insert_handler(
        &mut self,
        handler: Option<CompletionInsertHandler>,
        cx: &mut Context<Self>,
    ) {
        self.lsp.completion_insert_handler = handler;
        cx.notify();
    }

    /// 设置输入时是否自动请求补全（默认关；开后文本变更触发，防抖沿用补全通道）。
    ///
    /// 关开关时若弹窗正开着会一并收起；打开仅影响后续输入，不立即请求一次。
    pub fn set_auto_completion_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.lsp.auto_completion = enabled;
        if !enabled {
            self.dismiss_completion(cx);
        } else {
            cx.notify();
        }
    }

    /// 输入时是否自动请求补全。
    pub fn auto_completion_enabled(&self) -> bool {
        self.lsp.auto_completion
    }

    /// 设置自动补全的单词前缀最小长度（默认 2；触发字符不受此限制）。
    ///
    /// 键入第 1 个字母不弹、凑够长度才弹；设为 1 即恢复“任何单词输入都弹”。
    pub fn set_auto_completion_min_prefix_len(&mut self, len: usize, cx: &mut Context<Self>) {
        self.lsp.auto_min_prefix_len = len;
        cx.notify();
    }

    /// 自动补全的单词前缀最小长度。
    pub fn auto_completion_min_prefix_len(&self) -> usize {
        self.lsp.auto_min_prefix_len
    }

    /// 文本变更后的自动补全钩子（`EditorState::new` 经 `subscribe_in` 接线，有 window）。
    ///
    /// 触发条件（需开关开 + 有 provider）：
    /// - 触发字符：光标前是 `.`/`:` 或 provider 的 `trigger_characters`，立即请求；
    /// - 单词字符：光标前连续单词长度达到最小前缀长度才请求（默认 2，单个字母不弹）。
    /// 空格/换行等落到 else 分支：弹窗开着就收起。
    /// 确认补全刚写入的一次变更会被 `auto_suppress_once` 吃掉，避免刚收起又弹出。
    pub(crate) fn maybe_auto_complete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(provider) = self.lsp.completion_provider.clone() else {
            return;
        };
        if !self.lsp.auto_completion {
            return;
        }
        if self.lsp.auto_suppress_once {
            self.lsp.auto_suppress_once = false;
            return;
        }
        let (last_char, prefix_len) = self.input.read_with(cx, |state, _| {
            // 光标是 UTF-8 字节偏移（库内 `slice` 均按字节，随 `auto_close` 同款写法）。
            let cursor = state.cursor().min(state.text().len());
            let text = state.text();
            let last = text.slice(..cursor).chars().last();
            let prefix_len = cursor - word_start_before(text, cursor);
            (last, prefix_len)
        });
        let is_trigger_char = last_char.is_some_and(|c| {
            c == '.'
                || c == ':'
                || provider
                    .trigger_characters()
                    .iter()
                    .any(|t| *t == c.to_string())
        });
        let long_enough_word = last_char.is_some_and(is_completion_word_char)
            && prefix_len >= self.lsp.auto_min_prefix_len;
        if is_trigger_char || long_enough_word {
            self.request_completions(window, cx);
        } else if self.lsp.completion.visible {
            self.dismiss_completion(cx);
        }
    }

    /// 标记「紧随其后的一次文本变更不要触发自动补全」。
    ///
    /// 与 [`EditorState::accept_completion`] 同款：程序化写入（如应用 Code Action）
    /// 也会发 `Change`，不抑制的话，若写入文本刚好命中触发条件（末字符是单词且
    /// 前缀够长、或触发字符），会在写入处立刻弹出补全。多段编辑应每段写入前各调一次。
    pub(super) fn suppress_auto_complete_once(&mut self) {
        self.lsp.auto_suppress_once = true;
    }

    /// 设置诊断 provider（应用实现传输后注入；传 `None` 断开并清空诊断）。
    pub fn set_diagnostics_provider(
        &mut self,
        provider: Option<Rc<dyn DiagnosticsProvider>>,
        cx: &mut Context<Self>,
    ) {
        self.lsp.diagnostics_provider = provider;
        if self.lsp.diagnostics_provider.is_none() {
            self.lsp.next_epoch();
            self.lsp.diagnostics.clear();
            self.refresh_diagnostic_decorations(cx);
        }
    }

    /// 设置悬停 provider（应用实现传输后注入；传 `None` 断开并清空悬停）。
    pub fn set_hover_provider(
        &mut self,
        provider: Option<Rc<dyn HoverProvider>>,
        cx: &mut Context<Self>,
    ) {
        self.lsp.hover_provider = provider;
        if self.lsp.hover_provider.is_none() {
            self.lsp.next_epoch();
            self.lsp.hover.clear();
            cx.notify();
        }
    }

    /// 设置宿主管理工具提示的总开关（默认开）。
    ///
    /// 关闭会作废在途悬停请求并立即收起已显示的提示；再次打开只影响后续请求，
    /// 不主动发一次。状态变化时只 `cx.notify()` 做局部失效，不调 `window.refresh()`
    /// ——宿主的开关按钮按下与释放都不必重绘整个窗口（对齐 `fast::press` 约定）。
    pub fn set_hover_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.lsp.hover_enabled == enabled {
            return;
        }
        self.lsp.hover_enabled = enabled;
        if !enabled {
            self.lsp.next_epoch();
            self.lsp.hover.clear();
        }
        cx.notify();
    }

    /// 设置格式化 provider（应用实现传输后注入；传 `None` 断开）。
    pub fn set_formatting_provider(
        &mut self,
        provider: Option<Rc<dyn FormattingProvider>>,
        cx: &mut Context<Self>,
    ) {
        self.lsp.formatting_provider = provider;
        if self.lsp.formatting_provider.is_none() {
            self.lsp.next_epoch();
            cx.notify();
        }
    }

    /// 设置签名提示 provider（应用实现传输后注入；传 `None` 断开）。
    pub fn set_signature_help_provider(
        &mut self,
        provider: Option<Rc<dyn SignatureHelpProvider>>,
        cx: &mut Context<Self>,
    ) {
        self.lsp.signature_help_provider = provider;
        if self.lsp.signature_help_provider.is_none() {
            self.lsp.next_epoch();
            self.lsp.signature_help.clear();
            cx.notify();
        }
    }

    /// 签名提示状态（最近一次请求；应用层渲染浮层）。
    pub fn signature_help_state(&self) -> &SignatureHelpState {
        &self.lsp.signature_help
    }

    /// 请求同符号高亮（服务端返回的相同符号范围渲染为背景装饰）。
    ///
    /// 高亮走 `DefinitionProvider::document_highlights`（默认不支持时为空）。
    pub fn request_document_highlights(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(provider) = self.lsp.definition_provider.clone() else {
            return;
        };
        let epoch = self.lsp.next_epoch();
        let text = self.input.read_with(cx, |state, _| state.text().clone());
        let offset = self.input.read_with(cx, |state, _| state.cursor());
        self.lsp._lsp_task = Some(cx.spawn_in(window, async move |this, cx| {
            let task = this
                .update_in(cx, |this, window, cx| {
                    if this.lsp.epoch != epoch {
                        return None;
                    }
                    Some(provider.document_highlights(&text, offset, window, cx))
                })
                .ok()
                .flatten();
            let Some(task) = task else { return };
            let response = task.await;
            let _ = this.update_in(cx, |this, _window, cx| {
                if this.lsp.epoch != epoch {
                    return;
                }
                let Ok(highlights) = response else { return };
                this.lsp.document_highlights = highlights;
                this.refresh_highlight_decorations(cx);
                cx.notify();
            });
        }));
    }

    /// 同符号高亮刷到装饰集合（背景色；与诊断层分开）。
    fn refresh_highlight_decorations(&mut self, cx: &mut Context<Self>) {
        // 同符号高亮背景色（主题主色的浅底）。
        let background = cx.theme().tokens.primary.color.opacity(0.18);
        let highlights = self.lsp.document_highlights.clone();
        let encoding = self.lsp.position_encoding.clone();
        let existing = self.lsp.highlights_collection.clone();
        let mut created = None;
        self.input.update(cx, |state, cx| {
            let text = state.text().clone();
            let decorations: Vec<TextDecoration> = highlights
                .iter()
                .map(|highlight| {
                    let range = PositionMapping::position_to_offset_with(
                        &text,
                        highlight.range.start,
                        encoding.clone(),
                    )
                        ..PositionMapping::position_to_offset_with(
                            &text,
                            highlight.range.end,
                            encoding.clone(),
                        );
                    TextDecoration::new(
                        range,
                        HighlightStyle {
                            background_color: Some(background),
                            ..Default::default()
                        },
                    )
                })
                .collect();
            if let Some(collection) = existing {
                let decorations = normalize(&text, decorations);
                if collection.set_in_place(&mut state.core.decorations, decorations) {
                    cx.notify();
                }
            } else if !decorations.is_empty() {
                created = Some(state.create_decorations_collection(decorations, cx));
            }
        });
        if let Some(collection) = created {
            self.lsp.highlights_collection = Some(collection);
        }
    }

    /// 设置语义高亮 provider（应用注入；传 `None` 断开）。
    ///
    /// 断开时高亮器不会被自动清掉（清高亮需要窗口上下文），应用可自行
    /// `set_highlighter(None, window, cx)`。
    pub fn set_semantic_tokens_provider(
        &mut self,
        provider: Option<Rc<dyn SemanticTokensProvider>>,
        language: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        self.semantic.provider = provider;
        self.semantic.language = language.into();
        cx.notify();
    }

    /// 设置语义高亮的类型映射表（LSP 类型名 → 主题 token 名）。
    pub fn set_semantic_token_type_map(&mut self, map: SemanticTokenTypeMap) {
        self.semantic.type_map = map;
    }

    /// 请求语义高亮：结果解码后作为高亮器装进内部输入。
    ///
    /// token 的列与长度按当前 `position_encoding` 计（缺省 UTF-16）；类型名经
    /// 类型映射表落到主题 token 名，未映射的类型不高亮。
    pub fn request_semantic_tokens(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(provider) = self.semantic.provider.clone() else {
            return;
        };
        let Some(uri) = self.lsp.document_uri.clone() else {
            return;
        };
        let epoch = self.lsp.next_epoch();
        let language = self.semantic.language.clone();
        let type_map = self.semantic.type_map.clone();
        self.lsp._lsp_task = Some(cx.spawn_in(window, async move |this, cx| {
            let task = this
                .update_in(cx, |this, window, cx| {
                    if this.lsp.epoch != epoch {
                        return None;
                    }
                    Some(provider.semantic_tokens_full_with_legend(&uri, window, cx))
                })
                .ok()
                .flatten();
            let Some(task) = task else { return };
            let response = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.lsp.epoch != epoch {
                    return;
                }
                let Ok(Some(payload)) = response else { return };
                this.apply_semantic_tokens(&payload, &type_map, &language, window, cx);
            });
        }));
    }

    /// 应用语义高亮：解码 token → 生成高亮器 → 装进内部输入。
    fn apply_semantic_tokens(
        &mut self,
        payload: &SemanticTokensPayload,
        type_map: &SemanticTokenTypeMap,
        language: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = self
            .input
            .read_with(cx, |state, _| state.text().to_string());
        let runs = SemanticTokensHighlighter::decode_runs_with(
            &text,
            payload,
            type_map,
            &self.lsp.position_encoding,
        );
        let highlighter = SemanticTokensHighlighter::new(language.to_string(), runs);
        self.set_highlighter(Some(Box::new(highlighter)), window, cx);
    }
    /// 请求签名提示（结果写入状态，浮层由应用渲染）。
    pub fn request_signature_help(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(provider) = self.lsp.signature_help_provider.clone() else {
            return;
        };
        let epoch = self.lsp.next_epoch();
        let text = self.input.read_with(cx, |state, _| state.text().clone());
        let offset = self.input.read_with(cx, |state, _| state.cursor());
        self.lsp._lsp_task = Some(cx.spawn_in(window, async move |this, cx| {
            let task = this
                .update_in(cx, |this, window, cx| {
                    if this.lsp.epoch != epoch {
                        return None;
                    }
                    Some(provider.signature_help(&text, offset, window, cx))
                })
                .ok()
                .flatten();
            let Some(task) = task else { return };
            let response = task.await;
            let _ = this.update_in(cx, |this, _window, cx| {
                if this.lsp.epoch != epoch {
                    return;
                }
                match response {
                    Ok(Some(response)) => {
                        this.lsp.signature_help.response = Some(response);
                        this.lsp.signature_help.active_signature = None;
                        this.lsp.signature_help.active_parameter = None;
                        this.lsp.signature_help.visible = true;
                        cx.notify();
                    }
                    Ok(None) => {
                        this.lsp.signature_help.clear();
                        cx.notify();
                    }
                    Err(_) => {}
                }
            });
        }));
    }

    /// 设置定义 / 引用 provider（应用实现传输后注入；传 `None` 断开）。
    pub fn set_definition_provider(
        &mut self,
        provider: Option<Rc<dyn DefinitionProvider>>,
        cx: &mut Context<Self>,
    ) {
        self.lsp.definition_provider = provider;
        if self.lsp.definition_provider.is_none() {
            self.lsp.next_epoch();
            self.lsp.definition.clear();
            cx.notify();
        }
    }

    /// 定义 / 引用跳转结果（最近一次请求；应用层可渲染列表）。
    pub fn definition_locations(&self) -> &[crate::lsp::DefinitionLocation] {
        &self.lsp.definition.locations
    }

    /// 跳转到定义：命中位置在当前文档时直接移动光标。
    pub fn goto_definition(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(provider) = self.lsp.definition_provider.clone() else {
            return;
        };
        let epoch = self.lsp.next_epoch();
        let text = self.input.read_with(cx, |state, _| state.text().clone());
        let offset = self.input.read_with(cx, |state, _| state.cursor());
        self.lsp._lsp_task = Some(cx.spawn_in(window, async move |this, cx| {
            let task = this
                .update_in(cx, |this, window, cx| {
                    if this.lsp.epoch != epoch {
                        return None;
                    }
                    Some(provider.definition(&text, offset, window, cx))
                })
                .ok()
                .flatten();
            let Some(task) = task else { return };
            let response = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.lsp.epoch != epoch {
                    return;
                }
                let Ok(locations) = response else { return };
                this.apply_definition_locations(locations, window, cx);
            });
        }));
    }

    /// 查找引用：结果写入定义状态（应用层渲染列表）。
    pub fn find_references(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(provider) = self.lsp.definition_provider.clone() else {
            return;
        };
        let epoch = self.lsp.next_epoch();
        let text = self.input.read_with(cx, |state, _| state.text().clone());
        let offset = self.input.read_with(cx, |state, _| state.cursor());
        self.lsp._lsp_task = Some(cx.spawn_in(window, async move |this, cx| {
            let task = this
                .update_in(cx, |this, window, cx| {
                    if this.lsp.epoch != epoch {
                        return None;
                    }
                    Some(provider.references(&text, offset, true, window, cx))
                })
                .ok()
                .flatten();
            let Some(task) = task else { return };
            let response = task.await;
            let _ = this.update_in(cx, |this, _window, cx| {
                if this.lsp.epoch != epoch {
                    return;
                }
                let Ok(locations) = response else { return };
                this.lsp.definition.locations = locations;
                this.lsp.definition.visible = !this.lsp.definition.locations.is_empty();
                cx.notify();
            });
        }));
    }

    /// 应用定义跳转结果：当前文档内的命中点直接移动光标。
    fn apply_definition_locations(
        &mut self,
        locations: Vec<crate::lsp::DefinitionLocation>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.lsp.definition.locations = locations;
        self.lsp.definition.visible = !self.lsp.definition.locations.is_empty();
        // 当前文档内的首个命中点：移动光标过去。
        let current_uri = self.lsp.document_uri.clone();
        let encoding = self.lsp.position_encoding.clone();
        let text = self.input.read_with(cx, |state, _| state.text().clone());
        let target = current_uri.and_then(|uri| {
            self.lsp
                .definition
                .locations
                .iter()
                .find(|location| location.uri == uri)
                .map(|location| {
                    PositionMapping::position_to_offset_with(
                        &text,
                        location.range.start,
                        encoding.clone(),
                    )
                })
        });
        if let Some(target) = target {
            self.input
                .update(cx, |state, cx| state.set_selected_range(target..target, cx));
        }
        cx.notify();
    }

    /// 设置重命名 provider（应用实现传输后注入；传 `None` 断开）。
    pub fn set_rename_provider(
        &mut self,
        provider: Option<Rc<dyn RenameProvider>>,
        cx: &mut Context<Self>,
    ) {
        self.lsp.rename_provider = provider;
        if self.lsp.rename_provider.is_none() {
            self.lsp.next_epoch();
            cx.notify();
        }
    }

    /// 请求重命名光标处符号为 `new_name`（服务端返回的工作区编辑会被应用）。
    ///
    /// 与格式化同款 epoch 防抖：请求发出后文档再变，本次结果作废。
    pub fn request_rename(&mut self, new_name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(provider) = self.lsp.rename_provider.clone() else {
            return;
        };
        let epoch = self.lsp.next_epoch();
        let text = self.input.read_with(cx, |state, _| state.text().clone());
        let offset = self.input.read_with(cx, |state, _| state.cursor());
        let new_name = new_name.to_string();
        self.lsp._lsp_task = Some(cx.spawn_in(window, async move |this, cx| {
            let task = this
                .update_in(cx, |this, window, cx| {
                    if this.lsp.epoch != epoch {
                        return None;
                    }
                    Some(provider.rename(&text, offset, &new_name, window, cx))
                })
                .ok()
                .flatten();
            let Some(task) = task else { return };
            let response = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.lsp.epoch != epoch {
                    return;
                }
                let Ok(Some(edit)) = response else { return };
                // 只应用属于当前文档的编辑（跨文件重命名由应用层处理）。
                let edits = super::code_actions::edits_for_workspace_edit(
                    &edit,
                    this.lsp.document_uri.as_ref(),
                );
                this.apply_lsp_text_edits(&edits, window, cx);
            });
        }));
    }

    /// 请求整篇格式化（应用返回的文本编辑会被应用；无 provider 时不做任何事）。
    ///
    /// 与补全 / 悬停同款 epoch 防抖：请求发出后若文档再变，本次结果作废。
    pub fn request_formatting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(provider) = self.lsp.formatting_provider.clone() else {
            return;
        };
        let epoch = self.lsp.next_epoch();
        let text = self.input.read_with(cx, |state, _| state.text().clone());
        self.lsp._lsp_task = Some(cx.spawn_in(window, async move |this, cx| {
            let task = this
                .update_in(cx, |this, window, cx| {
                    if this.lsp.epoch != epoch {
                        return None;
                    }
                    Some(provider.formatting(&text, window, cx))
                })
                .ok()
                .flatten();
            let Some(task) = task else { return };
            let response = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.lsp.epoch != epoch {
                    return;
                }
                if let Ok(edits) = response {
                    this.apply_lsp_text_edits(&edits, window, cx);
                }
            });
        }));
    }

    /// 应用 LSP 文本编辑（按字节偏移倒序应用，靠前编辑的位置不受后面改动影响）。
    fn apply_lsp_text_edits(
        &mut self,
        edits: &[TextEdit],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if edits.is_empty() {
            return;
        }
        let caret = self.input.read_with(cx, |state, _| state.cursor());
        let encoding = self.lsp.position_encoding.clone();
        let offsets: Vec<(Range<usize>, SharedString)> = self.input.read_with(cx, |state, _| {
            positioned_offsets(state.text(), edits, &encoding)
        });
        for (range, new_text) in offsets {
            self.suppress_auto_complete_once();
            self.input.update(cx, |state, cx| {
                state.set_selected_range(range, cx);
                state.replace(new_text, window, cx);
            });
        }
        let caret = caret.min(self.input.read_with(cx, |state, _| state.text().len()));
        self.input
            .update(cx, |state, cx| state.set_selected_range(caret..caret, cx));
    }

    /// 当前文档 URI（诊断请求按 URI 取数）。
    pub fn set_document_uri(&mut self, uri: Option<Uri>, cx: &mut Context<Self>) {
        self.lsp.document_uri = uri;
        cx.notify();
    }

    /// 当前文档 URI（修复应用按 URI 挑属于本文档的编辑）。
    pub fn document_uri(&self) -> Option<&Uri> {
        self.lsp.document_uri.as_ref()
    }

    /// 设置 LSP 列号单位（照抄服务器 `InitializeResult.capabilities.position_encoding`）。
    ///
    /// 缺省 UTF-16（协议缺省）；服务器声明 UTF-8 / UTF-32 时必须同步设置，
    /// 否则诊断下划线、编辑应用、语义高亮在含中文/emoji 的行上会错位。
    ///
    /// ```rust,ignore
    /// let encoding = result.capabilities.position_encoding
    ///     .unwrap_or(lsp_types::PositionEncodingKind::UTF16);
    /// editor.update(cx, |state, cx| state.set_position_encoding(encoding, cx));
    /// ```
    pub fn set_position_encoding(
        &mut self,
        encoding: PositionEncodingKind,
        cx: &mut Context<Self>,
    ) {
        self.lsp.position_encoding = encoding;
        cx.notify();
    }

    /// 当前 LSP 列号单位。
    pub fn position_encoding(&self) -> &PositionEncodingKind {
        &self.lsp.position_encoding
    }

    /// 当前补全状态（列表/选中/可见，应用层按需读取）。
    pub fn completion_state(&self) -> &CompletionState {
        &self.lsp.completion
    }

    /// 补全弹窗状态实体（应用渲染 `CompletionPopup::new` 用）。
    pub fn completion_popup(&self) -> &Entity<CompletionPopupState> {
        &self.lsp.popup
    }

    /// 当前文档诊断（装饰集合的渲染源，应用层可喂 `DiagnosticMarkersState`）。
    pub fn diagnostics(&self) -> &[DiagnosticEntry] {
        &self.lsp.diagnostics
    }

    /// 当前悬停状态（应用层渲染浮层用）。
    pub fn hover_state(&self) -> &HoverState {
        &self.lsp.hover
    }

    /// 宿主管理工具提示的总开关是否开启（默认开）。
    pub fn hover_enabled(&self) -> bool {
        self.lsp.hover_enabled
    }

    /// 请求补全（防抖内置：150ms 内重复调用只算最后一次）。
    ///
    /// 应用在有 window 的位置调用（如按键处理/订阅回调经 `spawn_in` 转交；
    /// `InputEvent::Change` 订阅无 window，调不动——这是 provider trait 要
    /// window 的代价，文档注明）。
    pub fn request_completions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(provider) = self.lsp.completion_provider.clone() else {
            return;
        };
        let epoch = self.lsp.next_epoch();
        let (text, offset) = self
            .input
            .read_with(cx, |state, _| (state.text().clone(), state.cursor()));
        // provider 要 `&Rope`：`text()` 返回 `&Rope`，`clone` 只是 Arc 递增，便宜。
        let trigger = CompletionContext {
            trigger_kind: CompletionTriggerKind::INVOKED,
            trigger_character: None,
        };
        self.lsp._lsp_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(COMPLETION_DEBOUNCE).await;
            let task = this
                .update_in(cx, |this, window, cx| {
                    if this.lsp.epoch != epoch {
                        return None;
                    }
                    Some(provider.completions(&text, offset, trigger, window, cx))
                })
                .ok()
                .flatten();
            let Some(task) = task else { return };
            let response = task.await;
            let _ = this.update_in(cx, |this, _, cx| {
                if this.lsp.epoch != epoch {
                    return;
                }
                match response {
                    Ok(response) => this.apply_completion_response(response, cx),
                    Err(_) => this.dismiss_completion(cx),
                }
            });
        }));
    }

    /// 应用补全响应（空列表即收起）。
    fn apply_completion_response(&mut self, response: CompletionResponse, cx: &mut Context<Self>) {
        let max_items = self
            .lsp
            .completion_provider
            .as_ref()
            .map(|p| p.menu_options().max_visible_items)
            .unwrap_or(15);
        let items = CompletionState::from_response(response, max_items);
        self.lsp.completion.completions = items;
        self.lsp.completion.selected_index = 0;
        self.lsp.completion.visible = !self.lsp.completion.completions.is_empty();
        self.sync_completion_popup(cx);
        cx.notify();
    }

    /// 补全状态同步到弹窗状态（选中/可见/列表/选项全量同步 + 光标锚点）。
    ///
    /// 锚点取光标处渲染边界左下角（窗口坐标，供 `CompletionPopup` 经
    /// `deferred` + `anchored` 定位）；布局未就绪时保留上次位置，避免闪到左上角。
    fn sync_completion_popup(&self, cx: &mut App) {
        let popup = self.lsp.popup.clone();
        let anchor = self.input.read(cx).cursor();
        let anchor = self
            .input
            .read(cx)
            .range_to_bounds(&(anchor..anchor))
            .map(|bounds| bounds.bottom_left());
        let completion = &self.lsp.completion;
        let _ = popup.update(cx, |popup, cx| {
            popup.update_from_state(completion);
            if let Some(anchor) = anchor {
                popup.position = anchor;
            }
            cx.notify();
        });
    }

    /// 确认补全（默认当前选中）。
    ///
    /// 设置了宿主插入处理器时交给宿主展开（宿主负责把编辑组织成一次撤销单元）；
    /// 否则 `insertTextFormat == Snippet` 的条目走 `expand_snippet`（M3 联动），
    /// 其余把光标处单词整体替换为插入文本（`pr` 确认 `print` 得 `print` 而非 `prprint`）。
    pub fn accept_completion(
        &mut self,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let index = index.unwrap_or(self.lsp.completion.selected_index);
        let Some(item) = self.lsp.completion.completions.get(index).cloned() else {
            return;
        };
        // 确认写入会触发 `Change`，先标记抑制一次，免得弹窗刚收起又被自动补全唤起。
        self.lsp.auto_suppress_once = true;
        if let Some(handler) = self.lsp.completion_insert_handler.clone() {
            handler(&item, self, window, cx);
            self.dismiss_completion(cx);
            return;
        }
        if item.lsp_item.insert_text_format == Some(InsertTextFormat::SNIPPET) {
            self.expand_snippet(item.insert_text.as_str(), window, cx);
            self.dismiss_completion(cx);
            return;
        }
        let insert_text = item.insert_text.clone();
        let word_range = self
            .input
            .read_with(cx, |state, _| word_range_at(state.text(), state.cursor()));
        self.input.update(cx, |state, cx| {
            state.set_selected_range(word_range, cx);
            state.replace(insert_text.as_str(), window, cx);
        });
        self.dismiss_completion(cx);
    }

    /// 收起补全（清空列表 + 同步弹窗）。
    pub fn dismiss_completion(&mut self, cx: &mut Context<Self>) {
        self.lsp.completion.clear();
        self.sync_completion_popup(cx);
        cx.notify();
    }

    /// 补全菜单是否处于可交互状态（可见且有选中项，键盘接管的判断依据）。
    ///
    /// 可见性蕴含非空（`apply_completion_response` 保证），再判选中是防越界吞键。
    pub fn completion_menu_active(&self) -> bool {
        self.lsp.completion.visible && self.lsp.completion.selected().is_some()
    }

    /// 补全选中下一项（弹窗隐藏时无操作，供键盘上下键调用）。
    pub fn select_next_completion(&mut self, cx: &mut Context<Self>) {
        if !self.lsp.completion.visible {
            return;
        }
        self.lsp.completion.select_next();
        self.sync_completion_popup(cx);
        cx.notify();
    }

    /// 补全选中上一项（弹窗隐藏时无操作，供键盘上下键调用）。
    pub fn select_previous_completion(&mut self, cx: &mut Context<Self>) {
        if !self.lsp.completion.visible {
            return;
        }
        self.lsp.completion.select_previous();
        self.sync_completion_popup(cx);
        cx.notify();
    }

    /// 请求诊断（防抖内置 500ms；无 URI 或无 provider 时直接返回）。
    pub fn request_diagnostics(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(provider) = self.lsp.diagnostics_provider.clone() else {
            return;
        };
        let Some(uri) = self.lsp.document_uri.clone() else {
            return;
        };
        let epoch = self.lsp.next_epoch();
        self.lsp._lsp_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(DIAGNOSTICS_DEBOUNCE).await;
            let task = this
                .update_in(cx, |this, window, cx| {
                    if this.lsp.epoch != epoch {
                        return None;
                    }
                    Some(provider.diagnostics(&uri, window, cx))
                })
                .ok()
                .flatten();
            let Some(task) = task else { return };
            let response = task.await;
            let _ = this.update_in(cx, |this, _, cx| {
                if this.lsp.epoch != epoch {
                    return;
                }
                if let Ok(entries) = response {
                    this.lsp.diagnostics = entries;
                    this.refresh_diagnostic_decorations(cx);
                }
            });
        }));
    }

    /// 诊断刷到内部输入的独立装饰集合（下划线；借用内原地写，bracket 同款）。
    ///
    /// 空诊断时清空集合（保留句柄供复用）；集合按创建顺序分层，诊断层后于
    /// 标黄/括号匹配创建，见 [`TextDecorationCollection`] 层级规则。
    fn refresh_diagnostic_decorations(&mut self, cx: &mut Context<Self>) {
        let diagnostics = self.lsp.diagnostics.clone();
        let encoding = self.lsp.position_encoding.clone();
        let existing = self.lsp.diagnostics_collection.clone();
        let mut created = None;
        self.input.update(cx, |state, cx| {
            let text = state.text().clone();
            // 服务端报文按协商编码计列（缺省 UTF-16），这里换算成字节偏移再画下划线。
            let decorations: Vec<TextDecoration> = diagnostics
                .iter()
                .map(|entry| {
                    let range = PositionMapping::position_to_offset_with(
                        &text,
                        entry.range.start,
                        encoding.clone(),
                    )
                        ..PositionMapping::position_to_offset_with(
                            &text,
                            entry.range.end,
                            encoding.clone(),
                        );
                    TextDecoration::new(
                        range,
                        HighlightStyle {
                            underline: Some(UnderlineStyle {
                                thickness: px(1.),
                                color: Some(diagnostic_color(entry.severity)),
                                wavy: diagnostic_wavy(entry.severity),
                            }),
                            ..Default::default()
                        },
                    )
                })
                .collect();
            if let Some(collection) = existing {
                let decorations = normalize(&text, decorations);
                if collection.set_in_place(&mut state.core.decorations, decorations) {
                    cx.notify();
                }
            } else if !decorations.is_empty() {
                created = Some(state.create_decorations_collection(decorations, cx));
            }
        });
        if let Some(collection) = created {
            self.lsp.diagnostics_collection = Some(collection);
        }
    }

    /// 请求悬停（默认防抖 200ms；provider 声明 `immediate()` 时跳过延时）。
    ///
    /// 浮层位置锚定不做（鼠标/光标像素坐标需布局命中测试，v1 边界）；
    /// 应用读 [`hover_state`](Self::hover_state) 自行渲染，见 `editor` 演示页。
    ///
    /// 宿主把 [`hover_enabled`](Self::hover_enabled) 关掉后本方法是 no-op；
    /// 关闭会 bump epoch，因此在途请求回来后也不会重新点亮提示。
    pub fn request_hover(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.lsp.hover_enabled {
            return;
        }
        let Some(provider) = self.lsp.hover_provider.clone() else {
            return;
        };
        let epoch = self.lsp.next_epoch();
        let immediate = provider.immediate();
        let text = self.input.read_with(cx, |state, _| state.text().clone());
        self.lsp._lsp_task = Some(cx.spawn_in(window, async move |this, cx| {
            if !immediate {
                cx.background_executor().timer(HOVER_DEBOUNCE).await;
            }
            let task = this
                .update_in(cx, |this, window, cx| {
                    if this.lsp.epoch != epoch {
                        return None;
                    }
                    Some(provider.hover(&text, offset, window, cx))
                })
                .ok()
                .flatten();
            let Some(task) = task else { return };
            let response = task.await;
            let _ = this.update_in(cx, |this, _, cx| {
                if this.lsp.epoch != epoch {
                    return;
                }
                match response {
                    Ok(response) => {
                        let immediate = response.as_ref().is_some_and(|r| r.immediate);
                        this.lsp.hover.immediate = immediate;
                        this.lsp.hover.response = response;
                        this.lsp.hover.offset = Some(offset);
                        this.lsp.hover.visible = this.lsp.hover.response.is_some();
                        cx.notify();
                    }
                    Err(_) => this.lsp.hover.clear(),
                }
            });
        }));
    }

    /// 清空悬停（鼠标移出等场景应用层调用）。
    pub fn dismiss_hover(&mut self, cx: &mut Context<Self>) {
        self.lsp.hover.clear();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AppContext as _;
    use crate::Render;

    /// 持有编辑器状态的测试宿主视图。
    struct Probe {
        state: Entity<EditorState>,
    }

    impl Render for Probe {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) -> impl crate::IntoElement {
            crate::div()
        }
    }

    /// 假格式化 provider：把整篇文本替换为小写（验证编辑能被应用）。
    struct FakeFormattingProvider;

    impl FormattingProvider for FakeFormattingProvider {
        fn formatting(
            &self,
            text: &ropey::Rope,
            _window: &mut Window,
            _cx: &mut App,
        ) -> Task<anyhow::Result<Vec<TextEdit>>> {
            let original = text.to_string();
            let lowered = original.to_lowercase();
            let lines: Vec<&str> = original.split('\n').collect();
            let last = lines.len().saturating_sub(1);
            Task::ready(Ok(vec![TextEdit {
                range: lsp_types::Range {
                    start: lsp_types::Position::new(0, 0),
                    end: lsp_types::Position::new(last as u32, lines[last].len() as u32),
                },
                new_text: lowered,
            }]))
        }
    }

    /// 格式化请求：provider 返回的编辑被应用到文档。
    #[rgpui::test]
    fn request_formatting_applies_edits(cx: &mut crate::TestAppContext) {
        let (probe, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| EditorState::new(window, cx, "ABC\n"));
            Probe { state: editor }
        });
        let editor = probe.read_with(cx, |probe, _| probe.state.clone());
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_formatting_provider(Some(std::rc::Rc::new(FakeFormattingProvider)), cx);
                state.request_formatting(window, cx);
            });
        });
        // 格式化任务经后台执行器返回，文本在下一轮更新后生效。
        cx.run_until_parked();
        let text = editor.read_with(cx, |state, cx| state.text(cx));
        assert_eq!(text, "abc\n");
    }
    /// 假重命名 provider：把整篇文本替换为新名字。
    struct FakeRenameProvider;

    impl RenameProvider for FakeRenameProvider {
        fn rename(
            &self,
            text: &ropey::Rope,
            _offset: usize,
            new_name: &str,
            _window: &mut Window,
            _cx: &mut App,
        ) -> Task<anyhow::Result<Option<lsp_types::WorkspaceEdit>>> {
            let original = text.to_string();
            let lines: Vec<&str> = original.split('\n').collect();
            let last = lines.len().saturating_sub(1);
            let uri: lsp_types::Uri = "file:///rename-test.rs".parse().expect("URI");
            Task::ready(Ok(Some(lsp_types::WorkspaceEdit {
                changes: Some(std::collections::HashMap::from([(
                    uri,
                    vec![TextEdit {
                        range: lsp_types::Range {
                            start: lsp_types::Position::new(0, 0),
                            end: lsp_types::Position::new(last as u32, lines[last].len() as u32),
                        },
                        new_text: new_name.to_string(),
                    }],
                )])),
                document_changes: None,
                change_annotations: None,
            })))
        }
    }

    /// 重命名请求：服务端返回的工作区编辑被应用到当前文档。
    #[rgpui::test]
    fn request_rename_applies_workspace_edit(cx: &mut crate::TestAppContext) {
        let (probe, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| EditorState::new(window, cx, "old name\n"));
            Probe { state: editor }
        });
        let editor = probe.read_with(cx, |probe, _| probe.state.clone());
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_document_uri(Some("file:///rename-test.rs".parse().unwrap()), cx);
                state.set_rename_provider(Some(std::rc::Rc::new(FakeRenameProvider)), cx);
                state.request_rename("new name", window, cx);
            });
        });
        cx.run_until_parked();
        let text = editor.read_with(cx, |state, cx| state.text(cx));
        assert_eq!(text, "new name");
    }
    /// 假定义 provider：返回当前文档内的一个位置（偏移 2）。
    struct FakeDefinitionProvider;

    impl DefinitionProvider for FakeDefinitionProvider {
        fn definition(
            &self,
            _text: &ropey::Rope,
            _offset: usize,
            _window: &mut Window,
            _cx: &mut App,
        ) -> Task<anyhow::Result<Vec<crate::lsp::DefinitionLocation>>> {
            Task::ready(Ok(vec![crate::lsp::DefinitionLocation {
                uri: "file:///def-test.rs".parse().expect("URI"),
                range: lsp_types::Range {
                    start: lsp_types::Position::new(0, 2),
                    end: lsp_types::Position::new(0, 5),
                },
                display_name: None,
            }]))
        }

        fn references(
            &self,
            _text: &ropey::Rope,
            _offset: usize,
            _include_declarations: bool,
            _window: &mut Window,
            _cx: &mut App,
        ) -> Task<anyhow::Result<Vec<crate::lsp::DefinitionLocation>>> {
            Task::ready(Ok(Vec::new()))
        }

        fn document_highlights(
            &self,
            _text: &ropey::Rope,
            _offset: usize,
            _window: &mut Window,
            _cx: &mut App,
        ) -> Task<anyhow::Result<Vec<crate::lsp::DocumentHighlight>>> {
            Task::ready(Ok(vec![crate::lsp::DocumentHighlight {
                range: lsp_types::Range {
                    start: lsp_types::Position::new(0, 0),
                    end: lsp_types::Position::new(0, 3),
                },
                kind: Some(crate::lsp::DocumentHighlightKind::Text),
            }]))
        }
    }

    /// 定义跳转：命中位置在当前文档时，光标移到目标偏移。
    #[rgpui::test]
    fn goto_definition_moves_cursor(cx: &mut crate::TestAppContext) {
        let (probe, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| EditorState::new(window, cx, "fn main() {}\n"));
            Probe { state: editor }
        });
        let editor = probe.read_with(cx, |probe, _| probe.state.clone());
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_document_uri(Some("file:///def-test.rs".parse().unwrap()), cx);
                state.set_definition_provider(Some(std::rc::Rc::new(FakeDefinitionProvider)), cx);
                state.goto_definition(window, cx);
            });
        });
        cx.run_until_parked();
        let cursor = editor.read_with(cx, |state, cx| state.cursor(cx));
        assert_eq!(cursor, 2);
        // 结果同时保留给应用层渲染。
        let locations = editor.read_with(cx, |state, _| state.definition_locations().len());
        assert_eq!(locations, 1);
    }
    /// 同符号高亮：请求后装饰集合带上高亮范围。
    #[rgpui::test]
    fn request_document_highlights_creates_decorations(cx: &mut crate::TestAppContext) {
        let (probe, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| EditorState::new(window, cx, "fn main() {}\n"));
            Probe { state: editor }
        });
        let editor = probe.read_with(cx, |probe, _| probe.state.clone());
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_definition_provider(Some(std::rc::Rc::new(FakeDefinitionProvider)), cx);
                state.request_document_highlights(window, cx);
            });
        });
        cx.run_until_parked();
        let ranges = editor.read_with(cx, |state, cx| {
            state
                .lsp
                .highlights_collection
                .as_ref()
                .map(|collection| collection.get_ranges(cx))
                .unwrap_or_default()
        });
        assert_eq!(ranges, vec![0..3]);
    }
    /// 假签名提示 provider：返回一个固定签名。
    struct FakeSignatureHelpProvider;

    impl SignatureHelpProvider for FakeSignatureHelpProvider {
        fn signature_help(
            &self,
            _text: &ropey::Rope,
            _offset: usize,
            _window: &mut Window,
            _cx: &mut App,
        ) -> Task<anyhow::Result<Option<lsp_types::SignatureHelp>>> {
            Task::ready(Ok(Some(lsp_types::SignatureHelp {
                signatures: vec![lsp_types::SignatureInformation {
                    label: "fn add(a: i32, b: i32) -> i32".to_string(),
                    documentation: None,
                    parameters: None,
                    active_parameter: None,
                }],
                active_signature: Some(0),
                active_parameter: None,
            })))
        }
    }

    /// 签名提示请求：结果写入状态（应用层渲染浮层）。
    #[rgpui::test]
    fn request_signature_help_fills_state(cx: &mut crate::TestAppContext) {
        let (probe, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| EditorState::new(window, cx, "add(1, 2)\n"));
            Probe { state: editor }
        });
        let editor = probe.read_with(cx, |probe, _| probe.state.clone());
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_signature_help_provider(
                    Some(std::rc::Rc::new(FakeSignatureHelpProvider)),
                    cx,
                );
                state.request_signature_help(window, cx);
            });
        });
        cx.run_until_parked();
        let state = editor.read_with(cx, |state, _| state.signature_help_state().clone());
        assert!(state.visible);
        let response = state.response.expect("签名提示");
        assert_eq!(response.signatures.len(), 1);
    }
    /// 假补全 provider（固定返回 `println` / `print` 两个条目）。
    struct FakeCompletionProvider;
    impl CompletionProvider for FakeCompletionProvider {
        fn completions(
            &self,
            _text: &ropey::Rope,
            _offset: usize,
            _trigger: CompletionContext,
            _window: &mut Window,
            _cx: &mut App,
        ) -> Task<anyhow::Result<CompletionResponse>> {
            Task::ready(Ok(CompletionResponse::Array(vec![
                lsp_types::CompletionItem {
                    label: "println".to_string(),
                    ..Default::default()
                },
                lsp_types::CompletionItem {
                    label: "print".to_string(),
                    ..Default::default()
                },
            ])))
        }
    }

    /// 假诊断 provider（首行 0..5 一个 error）。
    struct FakeDiagnosticsProvider;

    impl DiagnosticsProvider for FakeDiagnosticsProvider {
        fn diagnostics(
            &self,
            _uri: &Uri,
            _window: &mut Window,
            _cx: &mut App,
        ) -> Task<anyhow::Result<Vec<DiagnosticEntry>>> {
            use lsp_types::{Diagnostic, DiagnosticSeverity, Position, Range};
            Task::ready(Ok(vec![DiagnosticEntry::from_diagnostic(Diagnostic {
                range: Range {
                    start: Position::new(0, 0),
                    end: Position::new(0, 5),
                },
                severity: Some(DiagnosticSeverity::ERROR),
                message: "fake error".to_string(),
                ..Default::default()
            })]))
        }
    }

    /// 假悬停 provider（固定返回一段文本）。
    struct FakeHoverProvider;

    impl HoverProvider for FakeHoverProvider {
        fn hover(
            &self,
            _text: &ropey::Rope,
            offset: usize,
            _window: &mut Window,
            _cx: &mut App,
        ) -> Task<anyhow::Result<Option<crate::lsp::HoverResponse>>> {
            Task::ready(Ok(Some(crate::lsp::HoverResponse {
                range: offset..offset,
                contents: vec![crate::lsp::HoverContent::Text("fn main".to_string())],
                summary: None,
                link: None,
                immediate: false,
            })))
        }
    }

    /// 泵：虚拟时钟快进 + 前后台执行器跑空（防抖 timer 全为虚拟时间）。
    fn pump(cx: &mut crate::TestAppContext) {
        cx.dispatcher.advance_clock(Duration::from_millis(2000));
        cx.run_until_parked();
        cx.background_executor.run_until_parked();
        cx.run_until_parked();
    }

    fn test_uri() -> Uri {
        "file:///test.rs".parse().unwrap()
    }

    /// 补全请求填入弹窗状态（防抖后可见 + 两条目 + 选项同步）。
    #[rgpui::test]
    fn completion_request_fills_popup(cx: &mut crate::TestAppContext) {
        let (probe, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| EditorState::new(window, cx, "fn main() {}\n"));
            Probe { state: editor }
        });
        let editor = probe.read_with(cx, |probe, _| probe.state.clone());
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_completion_provider(Some(Rc::new(FakeCompletionProvider)), cx);
                state.request_completions(window, cx);
            });
        });
        pump(cx);
        let visible = editor.read_with(cx, |state, _| state.completion_state().visible);
        assert!(visible);
        let labels: Vec<String> = editor.read_with(cx, |state, _| {
            state
                .completion_state()
                .completions
                .iter()
                .map(|c| c.label.clone())
                .collect()
        });
        assert_eq!(labels, vec!["println".to_string(), "print".to_string()]);
        // 弹窗状态同步（应用渲染 CompletionPopup 用）。
        let popup_visible =
            editor.read_with(cx, |state, cx| state.completion_popup().read(cx).visible);
        assert!(popup_visible);
    }

    /// 确认补全插入文本并收起（纯文本插入，M3 前无 snippet 展开）。
    #[rgpui::test]
    fn accept_completion_inserts_text(cx: &mut crate::TestAppContext) {
        let (probe, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| EditorState::new(window, cx, "fn "));
            Probe { state: editor }
        });
        let editor = probe.read_with(cx, |probe, _| probe.state.clone());
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_completion_provider(Some(Rc::new(FakeCompletionProvider)), cx);
                state.request_completions(window, cx);
            });
        });
        pump(cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.accept_completion(None, window, cx);
            });
        });
        assert_eq!(
            editor.read_with(cx, |state, cx| state.text(cx)),
            "fn println"
        );
        assert!(!editor.read_with(cx, |state, _| state.completion_state().visible));
    }

    /// 诊断请求落库 + 下划线装饰集合创建（错误波浪线）。
    #[rgpui::test]
    fn diagnostics_request_renders_underline(cx: &mut crate::TestAppContext) {
        let (probe, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| EditorState::new(window, cx, "fn main() {}\n"));
            Probe { state: editor }
        });
        let editor = probe.read_with(cx, |probe, _| probe.state.clone());
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_diagnostics_provider(Some(Rc::new(FakeDiagnosticsProvider)), cx);
                state.set_document_uri(Some(test_uri()), cx);
                state.request_diagnostics(window, cx);
            });
        });
        pump(cx);
        let count = editor.read_with(cx, |state, _| state.diagnostics().len());
        assert_eq!(count, 1);
        assert_eq!(
            editor.read_with(cx, |state, _| state.diagnostics()[0].message.clone()),
            "fake error"
        );
        // 装饰集合已创建（下划线渲染源就绪）。
        assert!(editor.read_with(cx, |state, _| state.lsp.diagnostics_collection.is_some()));
    }

    /// 悬停请求填入状态（可见 + 内容）。
    #[rgpui::test]
    fn hover_request_fills_state(cx: &mut crate::TestAppContext) {
        let (probe, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| EditorState::new(window, cx, "fn main() {}\n"));
            Probe { state: editor }
        });
        let editor = probe.read_with(cx, |probe, _| probe.state.clone());
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_hover_provider(Some(Rc::new(FakeHoverProvider)), cx);
                state.request_hover(0, window, cx);
            });
        });
        pump(cx);
        let (visible, text) = editor.read_with(cx, |state, _| {
            let hover = state.hover_state();
            let text = hover
                .response
                .as_ref()
                .map(|r| format!("{:?}", r.contents))
                .unwrap_or_default();
            (hover.visible, text)
        });
        assert!(visible);
        assert!(text.contains("fn main"));
    }

    /// 宿主把工具提示开关关掉后，`request_hover` 是 no-op，不产出可见提示。
    #[rgpui::test]
    fn hover_disabled_ignores_requests(cx: &mut crate::TestAppContext) {
        let (probe, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| EditorState::new(window, cx, "fn main() {}\n"));
            Probe { state: editor }
        });
        let editor = probe.read_with(cx, |probe, _| probe.state.clone());
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_hover_provider(Some(Rc::new(FakeHoverProvider)), cx);
                state.set_hover_enabled(false, cx);
                state.request_hover(0, window, cx);
            });
        });
        pump(cx);
        assert!(
            !editor.read_with(cx, |state, _| state.hover_state().visible),
            "开关关闭时不应产生可见提示"
        );
        assert!(!editor.read_with(cx, |state, _| state.hover_enabled()));
    }

    /// 关闭开关会作废在途请求、立即收起已显示的提示；重新打开只影响后续请求。
    #[rgpui::test]
    fn disabling_hover_clears_visible_and_cancels_inflight(cx: &mut crate::TestAppContext) {
        let (probe, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| EditorState::new(window, cx, "fn main() {}\n"));
            Probe { state: editor }
        });
        let editor = probe.read_with(cx, |probe, _| probe.state.clone());
        // 先请求一次并等到可见。
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_hover_provider(Some(Rc::new(FakeHoverProvider)), cx);
                state.request_hover(0, window, cx);
            });
        });
        pump(cx);
        assert!(editor.read_with(cx, |state, _| state.hover_state().visible));

        // 关闭：立即清空，且在途/后续响应因 epoch 作废不会重新点亮。
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| state.set_hover_enabled(false, cx));
        });
        pump(cx);
        assert!(!editor.read_with(cx, |state, _| state.hover_state().visible));

        // 重新打开后只影响后续请求：没有新请求就仍不可见。
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| state.set_hover_enabled(true, cx));
        });
        pump(cx);
        assert!(!editor.read_with(cx, |state, _| state.hover_state().visible));
    }

    /// 宿主开关视图：一个点击块接到 `set_hover_enabled`，验证切换只做局部重绘。
    struct HoverToggleProbe {
        editor: Entity<EditorState>,
    }

    impl Render for HoverToggleProbe {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) -> impl crate::IntoElement {
            use crate::prelude::*;
            let editor = self.editor.clone();
            crate::div()
                .size(px(20.))
                .id("hover-toggle")
                .on_click(move |_, _, cx| {
                    editor.update(cx, |state, cx| {
                        let enabled = state.hover_enabled();
                        state.set_hover_enabled(!enabled, cx);
                    });
                })
        }
    }

    /// 切换宿主工具提示开关的按下与释放都不置整窗重绘旗（对齐 C7 `press.rs`）。
    #[rgpui::test]
    fn hover_toggle_press_release_does_not_full_refresh(cx: &mut crate::TestAppContext) {
        use crate::InputEvent as _;

        let window = cx.add_window(|window, cx| {
            let editor = cx.new(|cx| EditorState::new(window, cx, "fn main() {}\n"));
            HoverToggleProbe { editor }
        });
        let root = window.root(cx).unwrap();
        let editor = root.read_with(cx, |probe: &HoverToggleProbe, _| probe.editor.clone());
        let any_window: crate::AnyWindowHandle = window.into();

        // 绘制两次让 hitbox 稳定（与 press.rs 同口径）。
        for _ in 0..2 {
            cx.update_window(any_window, |_, window, cx| {
                window.draw(cx).clear(cx);
            })
            .unwrap();
        }

        let pos = crate::point(px(10.), px(10.));
        let refreshing = cx
            .update_window(any_window, |_, window, cx| {
                window.simulate_mouse_move(pos, cx);
                window.dispatch_event(
                    crate::MouseDownEvent {
                        position: pos,
                        button: crate::MouseButton::Left,
                        modifiers: Default::default(),
                        click_count: 1,
                        first_mouse: false,
                    }
                    .to_platform_input(),
                    cx,
                );
                window.dispatch_event(
                    crate::MouseUpEvent {
                        position: pos,
                        button: crate::MouseButton::Left,
                        modifiers: Default::default(),
                        click_count: 1,
                    }
                    .to_platform_input(),
                    cx,
                );
                window.refreshing
            })
            .unwrap();

        assert!(
            !refreshing,
            "开关按下与释放不应置 refreshing 旗（旧实现会因 refresh() 置位而全窗重建）"
        );
        assert!(
            !editor.read_with(cx, |state, _| state.hover_enabled()),
            "点击应把开关从默认开切到关"
        );
    }

    /// 在内部输入上模拟一次键入（走真实 `Change` 事件，自动补全经订阅触发）。
    fn type_text(editor: &Entity<EditorState>, text: &str, cx: &mut crate::VisualTestContext) {
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                let input = state.input().clone();
                input.update(cx, |state, cx| {
                    crate::EntityInputHandler::replace_text_in_range(state, None, text, window, cx);
                });
            });
        });
    }

    fn completion_visible(editor: &Entity<EditorState>, cx: &mut crate::VisualTestContext) -> bool {
        editor.read_with(cx, |state, _| state.completion_state().visible)
    }

    fn selected_index(editor: &Entity<EditorState>, cx: &mut crate::VisualTestContext) -> usize {
        editor.read_with(cx, |state, _| state.completion_state().selected_index)
    }

    /// 开关默认关：键入不触发补全。
    #[rgpui::test]
    fn auto_completion_off_by_default(cx: &mut crate::TestAppContext) {
        let (probe, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| EditorState::new(window, cx, "fn "));
            Probe { state: editor }
        });
        let editor = probe.read_with(cx, |probe, _| probe.state.clone());
        assert!(!editor.read_with(cx, |state, _| state.auto_completion_enabled()));
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| {
                state.set_completion_provider(Some(Rc::new(FakeCompletionProvider)), cx);
            });
        });
        type_text(&editor, "p", cx);
        pump(cx);
        assert!(!completion_visible(&editor, cx));
    }

    /// 开关开时键入单词字符自动弹出，空格收起。
    #[rgpui::test]
    fn auto_completion_triggers_on_word_input(cx: &mut crate::TestAppContext) {
        let (probe, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| EditorState::new(window, cx, "fn "));
            Probe { state: editor }
        });
        let editor = probe.read_with(cx, |probe, _| probe.state.clone());
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| {
                state.set_completion_provider(Some(Rc::new(FakeCompletionProvider)), cx);
                state.set_auto_completion_enabled(true, cx);
            });
        });
        assert!(editor.read_with(cx, |state, _| state.auto_completion_enabled()));
        // 单个字母不够最小前缀长度（默认 2）：不弹。
        type_text(&editor, "p", cx);
        pump(cx);
        assert!(!completion_visible(&editor, cx));
        // 凑够 `pr` 才弹。
        type_text(&editor, "r", cx);
        pump(cx);
        assert!(completion_visible(&editor, cx));
        // 空格不是单词字符：弹窗收起。
        type_text(&editor, " ", cx);
        pump(cx);
        assert!(!completion_visible(&editor, cx));
    }

    /// 触发字符不受最小前缀长度限制（`fn ` 后键入 `.` 即弹）。
    #[rgpui::test]
    fn auto_completion_trigger_char_ignores_threshold(cx: &mut crate::TestAppContext) {
        let (probe, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| EditorState::new(window, cx, "fn "));
            Probe { state: editor }
        });
        let editor = probe.read_with(cx, |probe, _| probe.state.clone());
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| {
                state.set_completion_provider(Some(Rc::new(FakeCompletionProvider)), cx);
                state.set_auto_completion_enabled(true, cx);
            });
        });
        type_text(&editor, ".", cx);
        pump(cx);
        assert!(completion_visible(&editor, cx));
    }

    /// 最小前缀长度可配：设为 1 即恢复“任何单词输入都弹”。
    #[rgpui::test]
    fn auto_completion_min_prefix_len_configurable(cx: &mut crate::TestAppContext) {
        let (probe, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| EditorState::new(window, cx, "fn "));
            Probe { state: editor }
        });
        let editor = probe.read_with(cx, |probe, _| probe.state.clone());
        assert_eq!(
            editor.read_with(cx, |state, _| state.auto_completion_min_prefix_len()),
            2
        );
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| {
                state.set_completion_provider(Some(Rc::new(FakeCompletionProvider)), cx);
                state.set_auto_completion_enabled(true, cx);
                state.set_auto_completion_min_prefix_len(1, cx);
            });
        });
        type_text(&editor, "p", cx);
        pump(cx);
        assert!(completion_visible(&editor, cx));
    }

    /// 确认补全后的写入不立即重弹（抑制一次），之后键入恢复正常触发。
    #[rgpui::test]
    fn accept_completion_suppresses_auto_retrigger(cx: &mut crate::TestAppContext) {
        let (probe, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| EditorState::new(window, cx, "fn "));
            Probe { state: editor }
        });
        let editor = probe.read_with(cx, |probe, _| probe.state.clone());
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| {
                state.set_completion_provider(Some(Rc::new(FakeCompletionProvider)), cx);
                state.set_auto_completion_enabled(true, cx);
            });
        });
        type_text(&editor, "pr", cx);
        pump(cx);
        assert!(completion_visible(&editor, cx));
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.accept_completion(None, window, cx);
            });
        });
        pump(cx);
        assert!(!completion_visible(&editor, cx));
        // 抑制标记已消费：继续键入重新触发。
        type_text(&editor, "x", cx);
        pump(cx);
        assert!(completion_visible(&editor, cx));
    }

    /// 关开关时正在展示的弹窗一并收起。
    #[rgpui::test]
    fn disabling_auto_completion_dismisses_popup(cx: &mut crate::TestAppContext) {
        let (probe, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| EditorState::new(window, cx, "fn "));
            Probe { state: editor }
        });
        let editor = probe.read_with(cx, |probe, _| probe.state.clone());
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_completion_provider(Some(Rc::new(FakeCompletionProvider)), cx);
                state.request_completions(window, cx);
            });
        });
        pump(cx);
        assert!(completion_visible(&editor, cx));
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| {
                state.set_auto_completion_enabled(false, cx);
            });
        });
        assert!(!completion_visible(&editor, cx));
    }

    /// 确认补全替换光标处单词前缀（`pr` 确认 `print` 得 `print` 而非 `prprint`）。
    #[rgpui::test]
    fn accept_completion_replaces_word_prefix(cx: &mut crate::TestAppContext) {
        let (probe, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| EditorState::new(window, cx, "fn pr"));
            Probe { state: editor }
        });
        let editor = probe.read_with(cx, |probe, _| probe.state.clone());
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_completion_provider(Some(Rc::new(FakeCompletionProvider)), cx);
                state.request_completions(window, cx);
            });
        });
        pump(cx);
        assert!(completion_visible(&editor, cx));
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                // 首项即 `println`。
                state.accept_completion(Some(0), window, cx);
            });
        });
        assert_eq!(
            editor.read_with(cx, |state, cx| state.text(cx)),
            "fn println"
        );
        assert!(!completion_visible(&editor, cx));
    }

    /// 确认补全连后半词一起吃掉（`pr|ln` 确认 `println` 不留 `ln` 尾巴）。
    #[rgpui::test]
    fn accept_completion_replaces_word_suffix(cx: &mut crate::TestAppContext) {
        let (probe, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| EditorState::new(window, cx, "prln"));
            Probe { state: editor }
        });
        let editor = probe.read_with(cx, |probe, _| probe.state.clone());
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_completion_provider(Some(Rc::new(FakeCompletionProvider)), cx);
                state.request_completions(window, cx);
            });
        });
        pump(cx);
        // 光标移到 `pr` 之后。
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| {
                state.set_selected_range(2..2, cx);
            });
        });
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.accept_completion(Some(0), window, cx);
            });
        });
        assert_eq!(editor.read_with(cx, |state, cx| state.text(cx)), "println");
    }

    /// 补全选区上下移动（含首尾回绕；隐藏时无操作）。
    #[rgpui::test]
    fn completion_selection_moves_and_wraps(cx: &mut crate::TestAppContext) {
        let (probe, cx) = cx.add_window_view(|window, cx| {
            let editor = cx.new(|cx| EditorState::new(window, cx, "fn "));
            Probe { state: editor }
        });
        let editor = probe.read_with(cx, |probe, _| probe.state.clone());
        // 隐藏时移动无操作、不 panic。
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| {
                state.select_next_completion(cx);
                state.select_previous_completion(cx);
            });
        });
        assert!(!completion_visible(&editor, cx));
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| {
                state.set_completion_provider(Some(Rc::new(FakeCompletionProvider)), cx);
                state.request_completions(window, cx);
            });
        });
        pump(cx);
        assert!(editor.read_with(cx, |state, _| state.completion_menu_active()));
        assert_eq!(selected_index(&editor, cx), 0);
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| {
                state.select_next_completion(cx);
            });
        });
        assert_eq!(selected_index(&editor, cx), 1);
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| {
                state.select_next_completion(cx);
            });
        });
        // 两项回绕到 0。
        assert_eq!(selected_index(&editor, cx), 0);
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| {
                state.select_previous_completion(cx);
            });
        });
        // 0 处上移回绕到末项。
        assert_eq!(selected_index(&editor, cx), 1);
    }
}

#[cfg(test)]
mod position_tests {
    use super::positioned_offsets;
    use lsp_types::{Position, PositionEncodingKind, Range as LspRange, TextEdit};

    /// 同一位置的编辑：范围长的先写，连续插入保持服务端顺序。
    ///
    /// 回归测试：原实现只按起点倒序（稳定排序），两条 0..0 插入会按服务端顺序
    /// 正着写，后一条落在前面 —— 拼出来的文本与服务器给的相反。
    #[test]
    fn same_start_edits_apply_in_stable_order() {
        let rope = ropey::Rope::from("abc\n");
        let edit = |start: u32, end: u32, new_text: &str| TextEdit {
            range: LspRange::new(Position::new(0, start), Position::new(0, end)),
            new_text: new_text.to_string(),
        };
        let edits = vec![edit(0, 0, "x"), edit(0, 3, "y"), edit(0, 0, "z")];
        let offsets = positioned_offsets(&rope, &edits, &PositionEncodingKind::UTF16);
        assert_eq!(
            offsets
                .iter()
                .map(|(range, _)| range.clone())
                .collect::<Vec<_>>(),
            vec![0..3, 0..0, 0..0]
        );
        let mut applied = rope.to_string();
        for (range, new_text) in &offsets {
            applied.replace_range(range.clone(), new_text);
        }
        // 替换先落位，两次插入 x、z 仍按服务端顺序拼在它前面。
        assert_eq!(applied, "xzy\n");
    }

    /// 编辑区间按协商编码解码：UTF-8 与 UTF-16 对含中文的行给出不同字节位置。
    #[test]
    fn offsets_follow_position_encoding() {
        let rope = ropey::Rope::from("中a\n");
        let edit = |start: u32, end: u32| TextEdit {
            range: LspRange::new(Position::new(0, start), Position::new(0, end)),
            new_text: "x".into(),
        };
        // UTF-16：`中` 占 1 列，第 1..2 列是 `a`。
        let utf16 = positioned_offsets(
            &rope,
            std::slice::from_ref(&edit(1, 2)),
            &PositionEncodingKind::UTF16,
        );
        assert_eq!(utf16[0].0, 3..4);
        // UTF-8：列即字节，第 3..4 列才是 `a`。
        let utf8 = positioned_offsets(
            &rope,
            std::slice::from_ref(&edit(3, 4)),
            &PositionEncodingKind::UTF8,
        );
        assert_eq!(utf8[0].0, 3..4);
        // 声称 UTF-8 却给了非字符边界：向下取整到「中」的起点，不切半个字符。
        let mid = positioned_offsets(
            &rope,
            std::slice::from_ref(&edit(1, 2)),
            &PositionEncodingKind::UTF8,
        );
        assert_eq!(mid[0].0, 0..0);
    }
}
