//! 语音输入。
//!
//! 只负责「按钮 + 状态机 + 文本呈现」，真正的录音与识别由外部通过回调接入：
//! 点击按钮调用 `on_start` / `on_stop`，外部拿到结果后写回 [`SpeechState`]。
//! 这样 UI 层不依赖任何平台语音 API，状态流转完全可测。

use std::rc::Rc;

use crate::components::pulse_indicator::PulseIndicator;
use crate::{prelude::*, *};

/// 语音输入的四个阶段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeechPhase {
    /// 空闲。
    Idle,
    /// 正在聆听（麦克风开启）。
    Listening,
    /// 已停止，正在整理结果。
    Processing,
    /// 出错。
    Error,
}

/// 语音输入状态。
pub struct SpeechState {
    phase: SpeechPhase,
    transcript: SharedString,
    interim: SharedString,
    error: Option<SharedString>,
}

impl SpeechState {
    /// 创建处于空闲状态、无文本的输入。
    pub fn new() -> Self {
        Self {
            phase: SpeechPhase::Idle,
            transcript: "".into(),
            interim: "".into(),
            error: None,
        }
    }

    /// 当前阶段。
    pub fn phase(&self) -> SpeechPhase {
        self.phase
    }

    /// 是否正在聆听。
    pub fn is_listening(&self) -> bool {
        self.phase == SpeechPhase::Listening
    }

    /// 已确认的文本。
    pub fn transcript(&self) -> &SharedString {
        &self.transcript
    }

    /// 临时识别结果（还没确认）。
    pub fn interim(&self) -> &SharedString {
        &self.interim
    }

    /// 错误信息。
    pub fn error(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    /// 开始聆听：清空临时结果与错误。
    pub fn start(&mut self, cx: &mut Context<Self>) {
        self.phase = SpeechPhase::Listening;
        self.interim = "".into();
        self.error = None;
        cx.notify();
    }

    /// 更新临时结果（仅在聆听中生效）。
    pub fn set_interim(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        if self.phase != SpeechPhase::Listening {
            return;
        }
        let text = text.into();
        if text != self.interim {
            self.interim = text;
            cx.notify();
        }
    }

    /// 停止聆听，进入整理阶段。
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if self.phase == SpeechPhase::Listening {
            self.phase = SpeechPhase::Processing;
            cx.notify();
        }
    }

    /// 确认最终结果，回到空闲。
    pub fn commit(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.transcript = text.into();
        self.interim = "".into();
        self.error = None;
        self.phase = SpeechPhase::Idle;
        cx.notify();
    }

    /// 失败：保留已确认文本，记录错误并回到空闲。
    pub fn fail(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.error = Some(message.into());
        self.interim = "".into();
        self.phase = SpeechPhase::Error;
        cx.notify();
    }

    /// 取消本次聆听，不改变已确认文本。
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        self.phase = SpeechPhase::Idle;
        self.interim = "".into();
        self.error = None;
        cx.notify();
    }

    /// 清空全部（含已确认文本）。
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        *self = Self::new();
        cx.notify();
    }
}

impl Default for SpeechState {
    fn default() -> Self {
        Self::new()
    }
}

type SpeechCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// 语音输入按钮。
#[derive(IntoElement)]
pub struct SpeechInput {
    state: Entity<SpeechState>,
    label: SharedString,
    on_start: Option<SpeechCallback>,
    on_stop: Option<SpeechCallback>,
    on_cancel: Option<SpeechCallback>,
    style: StyleRefinement,
}

impl SpeechInput {
    /// 创建绑定到 [`SpeechState`] 的语音输入按钮。
    pub fn new(state: &Entity<SpeechState>) -> Self {
        Self {
            state: state.clone(),
            label: "语音输入".into(),
            on_start: None,
            on_stop: None,
            on_cancel: None,
            style: StyleRefinement::default(),
        }
    }

    /// 无障碍标签。
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = label.into();
        self
    }

    /// 开始聆听时调用（外部在此接入录音/识别）。
    pub fn on_start(mut self, callback: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_start = Some(Rc::new(callback));
        self
    }

    /// 停止聆听时调用。
    pub fn on_stop(mut self, callback: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_stop = Some(Rc::new(callback));
        self
    }

    /// 取消时调用（Esc 或再次点击以外的取消路径由外部触发）。
    pub fn on_cancel(mut self, callback: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_cancel = Some(Rc::new(callback));
        self
    }
}

impl Styled for SpeechInput {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for SpeechInput {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let entity_id = self.state.entity_id();
        let focus_handle = window
            .use_keyed_state(("speech-focus", entity_id), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let is_focused = focus_handle.is_focused(window);
        let state = self.state.read(cx);
        let phase = state.phase();
        let listening = state.is_listening();
        let transcript = state.transcript().clone();
        let interim = state.interim().clone();
        let error = state.error().cloned();
        let theme = cx.theme();
        let accent = theme.tokens.danger.color;
        let border = theme.tokens.border.color;
        let muted_foreground = theme.tokens.muted_foreground.color;
        let foreground = theme.tokens.foreground.color;

        let toggle_state = self.state.clone();
        let toggle_start = self.on_start.clone();
        let toggle_stop = self.on_stop.clone();
        let key_state = self.state.clone();
        let key_start = self.on_start.clone();
        let key_stop = self.on_stop.clone();
        let cancel_state = self.state.clone();
        let cancel_callback = self.on_cancel.clone();
        let listening_for_visual = listening;

        let status = match phase {
            SpeechPhase::Idle if !transcript.is_empty() => transcript,
            SpeechPhase::Idle => "点击麦克风开始".into(),
            SpeechPhase::Listening if !interim.is_empty() => interim,
            SpeechPhase::Listening => "正在聆听…".into(),
            SpeechPhase::Processing => "正在整理…".into(),
            SpeechPhase::Error => error.unwrap_or_else(|| "识别失败".into()),
        };
        let status_color = if phase == SpeechPhase::Error {
            accent
        } else {
            muted_foreground
        };

        h_flex()
            .id(("speech-input", entity_id))
            .debug_selector(|| "speech-input".to_string())
            .gap(px(8.))
            .items_center()
            .child(
                div()
                    .id(("speech-button", entity_id))
                    .debug_selector(|| "speech-button".to_string())
                    .role(Role::Button)
                    .aria_label(self.label.clone())
                    .aria_toggled(if listening {
                        accesskit::Toggled::True
                    } else {
                        accesskit::Toggled::False
                    })
                    .w(px(32.))
                    .h(px(32.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .border_1()
                    .border_color(if listening { accent } else { border })
                    .bg(if listening {
                        accent.opacity(0.15)
                    } else {
                        theme.tokens.background.color
                    })
                    .text_color(if listening { accent } else { foreground })
                    .cursor_pointer()
                    .track_focus(&focus_handle.tab_stop(true))
                    .focus_ring(is_focused, px(2.), window, cx)
                    .on_click(move |_, window, cx| {
                        let was_listening = toggle_state.read(cx).is_listening();
                        if was_listening {
                            toggle_state.update(cx, |state, cx| state.stop(cx));
                            if let Some(callback) = &toggle_stop {
                                callback(window, cx);
                            }
                        } else {
                            toggle_state.update(cx, |state, cx| state.start(cx));
                            if let Some(callback) = &toggle_start {
                                callback(window, cx);
                            }
                        }
                    })
                    .on_key_down(move |event, window, cx| {
                        let key = event.keystroke.key.as_str();
                        if key.eq_ignore_ascii_case("enter") || key.eq_ignore_ascii_case("space") {
                            let was_listening = key_state.read(cx).is_listening();
                            if was_listening {
                                key_state.update(cx, |state, cx| state.stop(cx));
                                if let Some(callback) = &key_stop {
                                    callback(window, cx);
                                }
                            } else {
                                key_state.update(cx, |state, cx| state.start(cx));
                                if let Some(callback) = &key_start {
                                    callback(window, cx);
                                }
                            }
                            cx.stop_propagation();
                        } else if key.eq_ignore_ascii_case("escape")
                            && cancel_state.read(cx).is_listening()
                        {
                            cancel_state.update(cx, |state, cx| state.cancel(cx));
                            if let Some(callback) = &cancel_callback {
                                callback(window, cx);
                            }
                            cx.stop_propagation();
                        }
                    })
                    .child(if listening { "■" } else { "🎤" })
                    .when(listening_for_visual, |this| {
                        this.child(
                            div().absolute().top(px(-2.)).right(px(-2.)).child(
                                PulseIndicator::new(("speech-pulse", entity_id)).size(px(6.)),
                            ),
                        )
                    })
                    .relative(),
            )
            .child(
                div()
                    .id(("speech-status", entity_id))
                    .debug_selector(|| "speech-status".to_string())
                    .aria_label(status.clone())
                    .text_sm()
                    .text_color(status_color)
                    .child(status),
            )
            .map(|mut this| {
                this.style().refine(&self.style);
                this
            })
    }
}

#[cfg(test)]
mod tests {
    // 不能 `use super::*`：本模块的 glob 会把 `crate::test` 带进来遮蔽内置 `#[test]`。
    use super::{SpeechInput, SpeechPhase, SpeechState};
    use crate::{
        AppContext as _, Context, Entity, IntoElement, Modifiers, ParentElement as _, Render,
        Styled as _, TestAppContext, VisualTestContext, Window, div, px,
    };
    use serde_json::Value;
    use std::cell::RefCell;
    use std::rc::Rc;

    struct Host {
        state: Entity<SpeechState>,
        events: Rc<RefCell<Vec<&'static str>>>,
    }

    impl Render for Host {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let start_events = self.events.clone();
            let stop_events = self.events.clone();
            div().w(px(320.)).child(
                SpeechInput::new(&self.state)
                    .on_start(move |_, _| start_events.borrow_mut().push("start"))
                    .on_stop(move |_, _| stop_events.borrow_mut().push("stop")),
            )
        }
    }

    fn setup(
        cx: &mut TestAppContext,
    ) -> (
        Entity<SpeechState>,
        Rc<RefCell<Vec<&'static str>>>,
        &mut VisualTestContext,
    ) {
        cx.update(crate::theme::init);
        let state = cx.update(|cx| cx.new(|_| SpeechState::new()));
        let probe = state.clone();
        let events: Rc<RefCell<Vec<&'static str>>> = Rc::default();
        let sink = events.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Host {
            state: probe,
            events: sink,
        });
        (state, events, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
    }

    fn a11y_tree(cx: &mut VisualTestContext) -> Value {
        draw(cx);
        cx.update(|window, cx| {
            window.force_a11y_active_for_test();
            _ = window.draw(cx);
        });
        let json = cx
            .update(|window, _| window.debug_a11y_tree_json())
            .expect("无障碍树未捕获");
        serde_json::from_str(&json).expect("树 JSON 必可解析")
    }

    #[rgpui::test]
    fn state_transitions_through_the_full_flow(cx: &mut TestAppContext) {
        let state = cx.update(|cx| cx.new(|_| SpeechState::new()));
        state.update(cx, |s, cx| s.start(cx));
        assert_eq!(
            state.read_with(cx, |s, _| s.phase()),
            SpeechPhase::Listening
        );
        state.update(cx, |s, cx| s.set_interim("你好", cx));
        assert_eq!(state.read_with(cx, |s, _| s.interim().to_string()), "你好");
        state.update(cx, |s, cx| s.stop(cx));
        assert_eq!(
            state.read_with(cx, |s, _| s.phase()),
            SpeechPhase::Processing
        );
        state.update(cx, |s, cx| s.commit("你好世界", cx));
        cx.update(|cx| {
            let s = state.read(cx);
            assert_eq!(s.phase(), SpeechPhase::Idle);
            assert_eq!(s.transcript().as_ref(), "你好世界");
            assert!(s.interim().is_empty());
        });
    }

    #[rgpui::test]
    fn interim_ignored_outside_listening(cx: &mut TestAppContext) {
        let state = cx.update(|cx| cx.new(|_| SpeechState::new()));
        state.update(cx, |s, cx| s.set_interim("不该出现", cx));
        assert!(state.read_with(cx, |s, _| s.interim().is_empty()));
    }

    #[rgpui::test]
    fn fail_keeps_transcript_and_cancel_resets_interim(cx: &mut TestAppContext) {
        let state = cx.update(|cx| cx.new(|_| SpeechState::new()));
        state.update(cx, |s, cx| s.commit("已确认", cx));
        state.update(cx, |s, cx| {
            s.start(cx);
            s.set_interim("临时", cx);
            s.fail("网络错误", cx);
        });
        cx.update(|cx| {
            let s = state.read(cx);
            assert_eq!(s.phase(), SpeechPhase::Error);
            assert_eq!(s.error().map(|e| e.as_ref()), Some("网络错误"));
            assert_eq!(s.transcript().as_ref(), "已确认");
        });
        state.update(cx, |s, cx| s.start(cx));
        state.update(cx, |s, cx| s.set_interim("再说", cx));
        state.update(cx, |s, cx| s.cancel(cx));
        cx.update(|cx| {
            let s = state.read(cx);
            assert_eq!(s.phase(), SpeechPhase::Idle);
            assert!(s.interim().is_empty());
            assert_eq!(s.transcript().as_ref(), "已确认");
        });
        state.update(cx, |s, cx| s.reset(cx));
        assert!(state.read_with(cx, |s, _| s.transcript().is_empty()));
    }

    #[rgpui::test]
    fn click_toggles_listening_and_fires_callbacks(cx: &mut TestAppContext) {
        let (state, events, cx) = setup(cx);
        draw(cx);
        let bounds = cx.debug_bounds("speech-button").expect("按钮边界");

        cx.simulate_click(bounds.center(), Modifiers::default());
        draw(cx);
        assert_eq!(
            state.read_with(cx, |s, _| s.phase()),
            SpeechPhase::Listening
        );
        assert_eq!(events.borrow().as_slice(), &["start"]);

        cx.simulate_click(bounds.center(), Modifiers::default());
        draw(cx);
        assert_eq!(
            state.read_with(cx, |s, _| s.phase()),
            SpeechPhase::Processing
        );
        assert_eq!(events.borrow().as_slice(), &["start", "stop"]);
    }

    #[rgpui::test]
    fn enter_key_toggles_listening(cx: &mut TestAppContext) {
        let (state, _, cx) = setup(cx);
        draw(cx);
        cx.update(|window, cx| {
            window.focus_next(cx);
            assert!(window.focused(cx).is_some(), "按钮应进入 Tab 顺序");
        });
        cx.simulate_keystrokes("enter");
        draw(cx);
        assert_eq!(
            state.read_with(cx, |s, _| s.phase()),
            SpeechPhase::Listening
        );
    }

    #[rgpui::test]
    fn listening_button_exposes_toggled_state(cx: &mut TestAppContext) {
        let (state, _, cx) = setup(cx);
        state.update(cx, |s, cx| s.start(cx));
        let tree = a11y_tree(cx);

        let button = tree["nodes"]
            .as_object()
            .expect("nodes 必为对象")
            .values()
            .find(|node| node["aria"]["role"] == "Button" && node["aria"]["label"] == "语音输入")
            .expect("语音按钮必须出现在无障碍树里");
        assert_eq!(button["aria"]["toggled"], "True");
    }
}
