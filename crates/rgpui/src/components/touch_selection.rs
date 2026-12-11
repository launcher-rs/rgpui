//! 触摸文本选择手柄。
//!
//! 移动端长按文本后出现的「双游标 + 浮动操作菜单」。本组件只负责交互与呈现：
//! 手柄拖动时通过回调把新指针位置交给宿主（由宿主按文本布局换算成字符偏移写回状态），
//! 菜单动作同样通过回调上报。它不依赖 `input_ui` 的内部结构，可独立用于任意文本视图。

use std::rc::Rc;

use crate::{prelude::*, *};

/// 正在拖动哪一端。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionHandle {
    /// 选择起点。
    Start,
    /// 选择终点。
    End,
}

/// 浮动菜单里的动作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchSelectionAction {
    /// 复制。
    Copy,
    /// 剪切。
    Cut,
    /// 粘贴。
    Paste,
    /// 全选。
    SelectAll,
}

impl TouchSelectionAction {
    /// 无障碍标签。
    pub fn label(self) -> &'static str {
        match self {
            Self::Copy => "复制",
            Self::Cut => "剪切",
            Self::Paste => "粘贴",
            Self::SelectAll => "全选",
        }
    }
}

/// 拖动标识：同一选择框的两端要能区分。
#[derive(Clone)]
struct SelectionDrag(EntityId, SelectionHandle);

impl Render for SelectionDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        crate::Empty
    }
}

/// 文本选择状态（字符偏移，闭开区间 `[start, end)`）。
pub struct TouchSelectionState {
    start: usize,
    end: usize,
    dragging: Option<SelectionHandle>,
    /// 全选时的文本长度，用于 `select_all` 与菜单显隐判断。
    text_len: usize,
}

impl TouchSelectionState {
    /// 创建空选择。
    pub fn new() -> Self {
        Self {
            start: 0,
            end: 0,
            dragging: None,
            text_len: 0,
        }
    }

    /// 设置可选文本长度。
    pub fn set_text_len(&mut self, len: usize, cx: &mut Context<Self>) {
        if self.text_len != len {
            self.text_len = len;
            // 把已有选择钳制到新长度内。
            self.start = self.start.min(len);
            self.end = self.end.min(len);
            cx.notify();
        }
    }

    /// 当前文本长度。
    pub fn text_len(&self) -> usize {
        self.text_len
    }

    /// 选择起点。
    pub fn start(&self) -> usize {
        self.start
    }

    /// 选择终点。
    pub fn end(&self) -> usize {
        self.end
    }

    /// 是否有非空选择。
    pub fn has_selection(&self) -> bool {
        self.start < self.end
    }

    /// 规范化后的区间（起点不大于终点）。
    pub fn range(&self) -> (usize, usize) {
        (self.start.min(self.end), self.start.max(self.end))
    }

    /// 设置选择（自动规范化并钳制到文本长度）。
    pub fn select(&mut self, start: usize, end: usize, cx: &mut Context<Self>) {
        let a = start.min(self.text_len);
        let b = end.min(self.text_len);
        let (lo, hi) = (a.min(b), a.max(b));
        if lo != self.start || hi != self.end {
            self.start = lo;
            self.end = hi;
            cx.notify();
        }
    }

    /// 全选。
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.select(0, self.text_len, cx);
    }

    /// 清空选择。
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.select(0, 0, cx);
    }

    /// 开始拖动某一端。
    pub fn begin_drag(&mut self, handle: SelectionHandle, cx: &mut Context<Self>) {
        if self.dragging != Some(handle) {
            self.dragging = Some(handle);
            cx.notify();
        }
    }

    /// 结束拖动。
    pub fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.dragging.is_some() {
            self.dragging = None;
            cx.notify();
        }
    }

    /// 当前是否正在拖动指定端。
    pub fn is_dragging(&self, handle: SelectionHandle) -> bool {
        self.dragging == Some(handle)
    }
}

impl Default for TouchSelectionState {
    fn default() -> Self {
        Self::new()
    }
}

type HandleDragCallback = Rc<dyn Fn(SelectionHandle, Point<Pixels>, &mut Window, &mut App)>;
type ActionCallback = Rc<dyn Fn(TouchSelectionAction, &mut Window, &mut App)>;

/// 触摸文本选择视图。
#[derive(IntoElement)]
pub struct TouchSelection {
    state: Entity<TouchSelectionState>,
    start_at: Point<Pixels>,
    end_at: Point<Pixels>,
    menu_at: Point<Pixels>,
    show_menu: bool,
    on_handle_drag: Option<HandleDragCallback>,
    on_action: Option<ActionCallback>,
    style: StyleRefinement,
}

impl TouchSelection {
    /// 创建绑定到状态的选择视图。
    pub fn new(state: &Entity<TouchSelectionState>) -> Self {
        Self {
            state: state.clone(),
            start_at: point(px(0.), px(0.)),
            end_at: point(px(0.), px(0.)),
            menu_at: point(px(0.), px(0.)),
            show_menu: true,
            on_handle_drag: None,
            on_action: None,
            style: StyleRefinement::default(),
        }
    }

    /// 起点手柄的位置。
    pub fn start_at(mut self, position: Point<Pixels>) -> Self {
        self.start_at = position;
        self
    }

    /// 终点手柄的位置。
    pub fn end_at(mut self, position: Point<Pixels>) -> Self {
        self.end_at = position;
        self
    }

    /// 浮动菜单的位置。
    pub fn menu_at(mut self, position: Point<Pixels>) -> Self {
        self.menu_at = position;
        self
    }

    /// 是否显示操作菜单（默认显示）。
    pub fn show_menu(mut self, show: bool) -> Self {
        self.show_menu = show;
        self
    }

    /// 手柄拖动时调用，回调拿到「哪一端」和新的指针位置。
    pub fn on_handle_drag(
        mut self,
        callback: impl Fn(SelectionHandle, Point<Pixels>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_handle_drag = Some(Rc::new(callback));
        self
    }

    /// 菜单动作时调用。
    pub fn on_action(
        mut self,
        callback: impl Fn(TouchSelectionAction, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_action = Some(Rc::new(callback));
        self
    }
}

impl Styled for TouchSelection {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for TouchSelection {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let entity_id = self.state.entity_id();
        let has_selection = self.state.read(cx).has_selection();
        let theme = cx.theme();
        let accent = theme.tokens.primary.color;
        let border = theme.tokens.border.color;
        let foreground = theme.tokens.foreground.color;
        let surface = theme.tokens.background.color;

        let handle =
            |which: SelectionHandle, position: Point<Pixels>, window: &mut Window, cx: &mut App| {
                let owner = entity_id;
                let state = self.state.clone();
                let drag_callback = self.on_handle_drag.clone();
                let handle_key = which;
                let focus_key = format!("touch-selection-handle-{owner:?}-{handle_key:?}");
                let focus_handle = window
                    .use_keyed_state(SharedString::from(focus_key), cx, |_, cx| cx.focus_handle())
                    .read(cx)
                    .clone();
                let is_focused = focus_handle.is_focused(window);
                let selector = format!(
                    "touch-handle-{}",
                    match which {
                        SelectionHandle::Start => "start",
                        SelectionHandle::End => "end",
                    }
                );
                let label = if which == SelectionHandle::Start {
                    "选择起点"
                } else {
                    "选择终点"
                };

                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .role(Role::Slider)
                    .aria_label(SharedString::from(label))
                    .aria_orientation(accesskit::Orientation::Vertical)
                    .absolute()
                    .left(position.x - px(8.))
                    .top(position.y - px(10.))
                    .w(px(16.))
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(accent)
                    .bg(surface)
                    .cursor_pointer()
                    .track_focus(&focus_handle.tab_stop(true))
                    .focus_ring(is_focused, px(2.), window, cx)
                    .on_mouse_down(
                        MouseButton::Left,
                        window.listener_for(&state, move |state, _: &MouseDownEvent, _, cx| {
                            state.begin_drag(handle_key, cx);
                        }),
                    )
                    .on_drag(SelectionDrag(owner, handle_key), move |drag, _, _, cx| {
                        cx.new(|_| drag.clone())
                    })
                    .on_drag_move(window.listener_for(
                        &state,
                        move |_, e: &DragMoveEvent<SelectionDrag>, window, cx| {
                            let drag = e.drag(cx);
                            if drag.0 == owner {
                                if let Some(callback) = &drag_callback {
                                    callback(drag.1, e.event.position, window, cx);
                                }
                            }
                        },
                    ))
                    .on_mouse_up(
                        MouseButton::Left,
                        window.listener_for(&state, move |state, _, _, cx| state.end_drag(cx)),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        window.listener_for(&state, move |state, _, _, cx| state.end_drag(cx)),
                    )
                    .child(div().w(px(2.)).h(px(12.)).rounded_full().bg(accent))
            };

        let mut base = div()
            .id(("touch-selection", entity_id))
            .debug_selector(|| "touch-selection".to_string())
            .relative();

        if self.show_menu && has_selection {
            let menu_actions = [
                TouchSelectionAction::Copy,
                TouchSelectionAction::Cut,
                TouchSelectionAction::Paste,
                TouchSelectionAction::SelectAll,
            ];
            let menu = div()
                .id(("touch-selection-menu", entity_id))
                .debug_selector(|| "touch-selection-menu".to_string())
                .role(Role::Menu)
                .aria_label(SharedString::from("文本操作"))
                .absolute()
                .left(self.menu_at.x)
                .top(self.menu_at.y)
                .flex()
                .gap(px(2.))
                .p(px(4.))
                .rounded(px(6.))
                .border_1()
                .border_color(border)
                .bg(surface)
                .shadow_lg();

            let mut menu = menu;
            for action in menu_actions {
                let action_callback = self.on_action.clone();
                let selector = format!("touch-action-{}", action.label());
                let debug_selector = selector.clone();
                let label = action.label();
                menu = menu.child(
                    div()
                        .id(SharedString::from(selector))
                        .debug_selector(move || debug_selector)
                        .role(Role::MenuItem)
                        .aria_label(SharedString::from(label))
                        .px(px(6.))
                        .py(px(4.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_color(foreground)
                        .on_click(move |_, window, cx| {
                            if let Some(callback) = &action_callback {
                                callback(action, window, cx);
                            }
                        })
                        .child(label),
                );
            }
            base = base.child(menu);
        }

        base.child(handle(SelectionHandle::Start, self.start_at, window, cx))
            .child(handle(SelectionHandle::End, self.end_at, window, cx))
            .map(|mut this| {
                this.style().refine(&self.style);
                this
            })
    }
}

#[cfg(test)]
mod tests {
    // 不能 `use super::*`：本模块的 glob 会把 `crate::test` 带进来遮蔽内置 `#[test]`。
    use super::{SelectionHandle, TouchSelection, TouchSelectionAction, TouchSelectionState};
    use crate::{
        AppContext as _, Context, Entity, IntoElement, Modifiers, MouseButton, ParentElement as _,
        Render, Styled as _, TestAppContext, VisualTestContext, Window, div, point, px,
    };
    use serde_json::Value;
    use std::cell::RefCell;
    use std::rc::Rc;

    struct Host {
        state: Entity<TouchSelectionState>,
        drags: Rc<RefCell<Vec<(&'static str, f32)>>>,
        actions: Rc<RefCell<Vec<TouchSelectionAction>>>,
    }

    impl Render for Host {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let drags = self.drags.clone();
            let actions = self.actions.clone();
            div().w(px(400.)).child(
                TouchSelection::new(&self.state)
                    .start_at(point(px(20.), px(20.)))
                    .end_at(point(px(120.), px(20.)))
                    .menu_at(point(px(40.), px(40.)))
                    .on_handle_drag(move |handle, position, _, _| {
                        let which = if handle == SelectionHandle::Start {
                            "start"
                        } else {
                            "end"
                        };
                        drags.borrow_mut().push((which, position.y.0));
                    })
                    .on_action(move |action, _, _| actions.borrow_mut().push(action)),
            )
        }
    }

    fn setup(
        cx: &mut TestAppContext,
        with_selection: bool,
    ) -> (
        Entity<TouchSelectionState>,
        Rc<RefCell<Vec<(&'static str, f32)>>>,
        Rc<RefCell<Vec<TouchSelectionAction>>>,
        &mut VisualTestContext,
    ) {
        cx.update(crate::theme::init);
        let state = cx.update(|cx| {
            cx.new(|cx| {
                let mut state = TouchSelectionState::new();
                state.set_text_len(200, cx);
                if with_selection {
                    state.select(10, 40, cx);
                }
                state
            })
        });
        let probe = state.clone();
        let drags: Rc<RefCell<Vec<(&'static str, f32)>>> = Rc::default();
        let actions: Rc<RefCell<Vec<TouchSelectionAction>>> = Rc::default();
        let drag_sink = drags.clone();
        let action_sink = actions.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Host {
            state: probe,
            drags: drag_sink,
            actions: action_sink,
        });
        (state, drags, actions, cx)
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
    fn select_normalizes_and_clamps_to_text_len(cx: &mut TestAppContext) {
        let state = cx.update(|cx| {
            cx.new(|cx| {
                let mut state = TouchSelectionState::new();
                state.set_text_len(10, cx);
                state
            })
        });
        state.update(cx, |s, cx| s.select(8, 3, cx));
        assert_eq!(state.read_with(cx, |s, _| s.range()), (3, 8));
        state.update(cx, |s, cx| s.select(2, 999, cx));
        assert_eq!(state.read_with(cx, |s, _| s.range()), (2, 10));
        assert!(state.read_with(cx, |s, _| s.has_selection()));
        state.update(cx, |s, cx| s.clear(cx));
        assert!(!state.read_with(cx, |s, _| s.has_selection()));
    }

    #[rgpui::test]
    fn set_text_len_clamps_existing_selection(cx: &mut TestAppContext) {
        let state = cx.update(|cx| {
            cx.new(|cx| {
                let mut state = TouchSelectionState::new();
                state.set_text_len(100, cx);
                state.select(40, 80, cx);
                state
            })
        });
        state.update(cx, |s, cx| s.set_text_len(50, cx));
        assert_eq!(state.read_with(cx, |s, _| s.range()), (40, 50));
    }

    #[rgpui::test]
    fn select_all_covers_the_whole_text(cx: &mut TestAppContext) {
        let state = cx.update(|cx| {
            cx.new(|cx| {
                let mut state = TouchSelectionState::new();
                state.set_text_len(42, cx);
                state
            })
        });
        state.update(cx, |s, cx| s.select_all(cx));
        assert_eq!(state.read_with(cx, |s, _| s.range()), (0, 42));
    }

    #[rgpui::test]
    fn drag_state_tracks_which_handle(cx: &mut TestAppContext) {
        let state = cx.update(|cx| cx.new(|_| TouchSelectionState::new()));
        state.update(cx, |s, cx| s.begin_drag(SelectionHandle::Start, cx));
        assert!(state.read_with(cx, |s, _| s.is_dragging(SelectionHandle::Start)));
        assert!(!state.read_with(cx, |s, _| s.is_dragging(SelectionHandle::End)));
        state.update(cx, |s, cx| s.end_drag(cx));
        assert!(!state.read_with(cx, |s, _| s.is_dragging(SelectionHandle::Start)));
    }

    #[rgpui::test]
    fn action_labels_are_stable() {
        assert_eq!(TouchSelectionAction::Copy.label(), "复制");
        assert_eq!(TouchSelectionAction::Cut.label(), "剪切");
        assert_eq!(TouchSelectionAction::Paste.label(), "粘贴");
        assert_eq!(TouchSelectionAction::SelectAll.label(), "全选");
    }

    #[rgpui::test]
    fn menu_actions_fire_callbacks(cx: &mut TestAppContext) {
        let (_, _, actions, cx) = setup(cx, true);
        draw(cx);
        let bounds = cx.debug_bounds("touch-action-复制").expect("复制边界");
        cx.simulate_click(bounds.center(), Modifiers::default());
        draw(cx);
        assert_eq!(actions.borrow().as_slice(), &[TouchSelectionAction::Copy]);
    }

    #[rgpui::test]
    fn handles_and_menu_expose_a11y_roles(cx: &mut TestAppContext) {
        let (_, _, _, cx) = setup(cx, true);
        let tree = a11y_tree(cx);
        let nodes = tree["nodes"].as_object().expect("nodes 必为对象");
        let values: Vec<&Value> = nodes.values().collect();

        assert!(
            values
                .iter()
                .any(|n| n["aria"]["role"] == "Menu" && n["aria"]["label"] == "文本操作")
        );
        assert!(
            values
                .iter()
                .any(|n| n["aria"]["role"] == "MenuItem" && n["aria"]["label"] == "复制")
        );
        assert!(
            values
                .iter()
                .any(|n| n["aria"]["role"] == "Slider" && n["aria"]["label"] == "选择起点")
        );
        assert!(
            values
                .iter()
                .any(|n| n["aria"]["role"] == "Slider" && n["aria"]["label"] == "选择终点")
        );
    }

    #[rgpui::test]
    fn menu_hidden_without_selection(cx: &mut TestAppContext) {
        let (_, _, _, cx) = setup(cx, false);
        let tree = a11y_tree(cx);
        let nodes = tree["nodes"].as_object().expect("nodes 必为对象");
        assert!(!nodes.values().any(|n| n["aria"]["role"] == "Menu"));
    }

    #[rgpui::test]
    fn dragging_a_handle_reports_new_position(cx: &mut TestAppContext) {
        let (_, drags, _, cx) = setup(cx, true);
        draw(cx);
        let bounds = cx.debug_bounds("touch-handle-end").expect("终点手柄边界");
        let start = bounds.center();
        cx.simulate_mouse_move(start, None, Modifiers::default());
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        // GPUI 在越过 DRAG_THRESHOLD 的第一次 move 才启动拖拽。
        cx.simulate_mouse_move(
            point(start.x, start.y + px(10.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.simulate_mouse_move(
            point(start.x, start.y + px(45.)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
        cx.simulate_mouse_up(
            point(start.x, start.y + px(45.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        draw(cx);

        let drags = drags.borrow();
        assert!(!drags.is_empty(), "拖拽应上报位置");
        assert_eq!(drags[0].0, "end");
    }
}
