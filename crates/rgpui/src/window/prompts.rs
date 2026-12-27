use std::ops::Deref;

use futures::channel::oneshot;

use crate::{
    AnyView, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, ParentElement, PromptButton, PromptLevel, Render,
    StatefulInteractiveElement, Styled, div, opaque_grey, white,
};

use super::Window;

/// 选择提示选项时触发的事件。
/// usize 是所选选项的索引，来自传递给提示的动作
pub struct PromptResponse(pub usize);

/// 可在窗口中渲染的提示
pub trait Prompt: EventEmitter<PromptResponse> + Focusable {}

impl<V: EventEmitter<PromptResponse> + Focusable> Prompt for V {}

/// 可用于与提示交互的句柄
pub struct PromptHandle {
    sender: oneshot::Sender<usize>,
}

impl PromptHandle {
    pub(crate) fn new(sender: oneshot::Sender<usize>) -> Self {
        Self { sender }
    }

    /// 从适当类型的视图构建新的提示句柄
    pub fn with_view<V: Prompt + Render>(
        self,
        view: Entity<V>,
        window: &mut Window,
        cx: &mut App,
    ) -> RenderablePromptHandle {
        let mut sender = Some(self.sender);
        let previous_focus = window.focused(cx);
        let window_handle = window.window_handle();
        cx.subscribe(&view, move |_: Entity<V>, e: &PromptResponse, cx| {
            if let Some(sender) = sender.take() {
                sender.send(e.0).ok();
                window_handle
                    .update(cx, |_, window, cx| {
                        window.prompt.take();
                        if let Some(previous_focus) = &previous_focus {
                            window.focus(previous_focus, cx);
                        }
                    })
                    .ok();
            }
        })
        .detach();

        window.focus(&view.focus_handle(cx), cx);

        RenderablePromptHandle {
            view: Box::new(view),
        }
    }
}

/// 可在窗口中渲染的提示句柄
pub struct RenderablePromptHandle {
    pub(crate) view: Box<dyn PromptViewHandle>,
}

/// 使用此函数与 [App::set_prompt_builder] 结合，可强制
/// RGPUI 始终使用回退提示渲染器
pub fn fallback_prompt_renderer(
    level: PromptLevel,
    message: &str,
    detail: Option<&str>,
    actions: &[PromptButton],
    handle: PromptHandle,
    window: &mut Window,
    cx: &mut App,
) -> RenderablePromptHandle {
    let renderer = cx.new(|cx| FallbackPromptRenderer {
        _level: level,
        message: message.to_string(),
        detail: detail.map(ToString::to_string),
        actions: actions.to_vec(),
        focus: cx.focus_handle(),
    });

    handle.with_view(renderer, window, cx)
}

/// 默认的 RGPUI 回退提示渲染，当平台不支持时使用
pub struct FallbackPromptRenderer {
    _level: PromptLevel,
    message: String,
    detail: Option<String>,
    actions: Vec<PromptButton>,
    focus: FocusHandle,
}

impl Render for FallbackPromptRenderer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let prompt = div()
            .cursor_default()
            .track_focus(&self.focus)
            .w_72()
            .bg(white())
            .rounded_lg()
            .overflow_hidden()
            .p_3()
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .justify_around()
                    .child(div().overflow_hidden().child(self.message.clone())),
            )
            .children(self.detail.clone().map(|detail| {
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .justify_around()
                    .text_sm()
                    .mb_2()
                    .child(div().child(detail))
            }))
            .children(self.actions.iter().enumerate().map(|(ix, action)| {
                div()
                    .flex()
                    .flex_row()
                    .justify_around()
                    .border_1()
                    .border_color(opaque_grey(0.2, 0.5))
                    .mt_1()
                    .rounded_xs()
                    .cursor_pointer()
                    .text_sm()
                    .child(action.label().clone())
                    .id(ix)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(PromptResponse(ix));
                        cx.stop_propagation();
                    }))
            }));

        div()
            .size_full()
            .child(
                // 全窗遮罩必须 occlude：提示框在根视图之上绘制，但下层视图的
                // capture 鼠标监听仍可能被命中并抢焦点或拦截默认行为。
                div()
                    .size_full()
                    .occlude()
                    .bg(opaque_grey(0.5, 0.6))
                    .absolute()
                    .top_0()
                    .left_0(),
            )
            .child(
                div()
                    .size_full()
                    .absolute()
                    .top_0()
                    .left_0()
                    .flex()
                    .flex_col()
                    .justify_around()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .justify_around()
                            .child(prompt),
                    ),
            )
    }
}

impl EventEmitter<PromptResponse> for FallbackPromptRenderer {}

impl Focusable for FallbackPromptRenderer {
    fn focus_handle(&self, _: &crate::App) -> FocusHandle {
        self.focus.clone()
    }
}

pub(crate) trait PromptViewHandle {
    fn any_view(&self) -> AnyView;
}

impl<V: Prompt + Render> PromptViewHandle for Entity<V> {
    fn any_view(&self) -> AnyView {
        self.clone().into()
    }
}

pub(crate) enum PromptBuilder {
    Default,
    Custom(
        Box<
            dyn Fn(
                PromptLevel,
                &str,
                Option<&str>,
                &[PromptButton],
                PromptHandle,
                &mut Window,
                &mut App,
            ) -> RenderablePromptHandle,
        >,
    ),
}

impl Deref for PromptBuilder {
    type Target = dyn Fn(
        PromptLevel,
        &str,
        Option<&str>,
        &[PromptButton],
        PromptHandle,
        &mut Window,
        &mut App,
    ) -> RenderablePromptHandle;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Default => &fallback_prompt_renderer,
            Self::Custom(f) => f.as_ref(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Modifiers, TestAppContext, point, px, size};
    use std::cell::Cell;
    use std::rc::Rc;

    struct PromptOcclusionProbe {
        captured: Rc<Cell<usize>>,
        renderer: Option<Entity<FallbackPromptRenderer>>,
    }

    impl Render for PromptOcclusionProbe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let captured = self.captured.clone();
            div()
                .relative()
                .size_full()
                .child(
                    div()
                        .id("underlay")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .capture_any_mouse_down(move |_, _, _| captured.set(captured.get() + 1)),
                )
                .children(self.renderer.clone())
        }
    }

    /// 提示层全窗遮罩必须遮挡下层视图：点击提示外区域不应触发下层 capture 监听。
    #[rgpui::test]
    fn fallback_prompt_backdrop_blocks_underlying_view(cx: &mut TestAppContext) {
        let captured = Rc::new(Cell::new(0));
        let (view, cx) = cx.add_window_view({
            let captured = captured.clone();
            move |_window, cx| {
                let renderer = cx.new(|cx| FallbackPromptRenderer {
                    _level: PromptLevel::Info,
                    message: "提示".into(),
                    detail: None,
                    actions: Vec::new(),
                    focus: cx.focus_handle(),
                });
                PromptOcclusionProbe {
                    captured,
                    renderer: Some(renderer),
                }
            }
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
        let _ = view;

        cx.simulate_click(point(px(10.), px(10.)), Modifiers::default());
        cx.run_until_parked();
        assert_eq!(captured.get(), 0, "提示层遮罩应拦住下层视图的鼠标事件");
    }

    struct PromptHost;

    impl Render for PromptHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    /// 自绘提示创建后必须主动向平台续帧：异步回调里弹提示时不在绘制栈上，
    /// Android 这类按需帧源若收不到请求，提示永远不会显示。
    #[rgpui::test]
    fn prompt_requests_a_frame(cx: &mut TestAppContext) {
        let window = cx.open_window(size(px(200.), px(200.)), |_, _| PromptHost);
        cx.run_until_parked();
        cx.update(|cx| cx.set_prompt_builder(fallback_prompt_renderer));

        let before = cx.test_window(window.any_handle).frame_requests();
        window
            .update(cx, |_, window, cx| {
                let _ = window.prompt(
                    PromptLevel::Info,
                    "标题",
                    Some("详情"),
                    &[PromptButton::ok("确定")],
                    cx,
                );
            })
            .unwrap();

        assert!(
            cx.test_window(window.any_handle).frame_requests() > before,
            "自绘提示出现后必须请求平台续帧，否则按需帧源不会显示提示"
        );
        window
            .update(cx, |_, window, _| {
                assert!(window.has_active_prompt());
            })
            .unwrap();
    }
}
