//! 可拖拽排序列表：支持拖拽重排条目，也支持受控模式与键盘重排。

use crate::{prelude::FluentBuilder as _, *};
use std::rc::Rc;

/// 拖拽预览内容的构建器：接收被拖拽条目与其索引，返回要显示在光标处的元素。
///
/// 定位（相对光标的偏移）由框架负责，构建器只需返回预览内容本身。
pub type DragPreviewBuilder<T> = dyn Fn(&T, usize, &mut Window, &mut App) -> AnyElement + 'static;

/// 拖拽中的排序条目数据。
#[derive(Clone)]
pub struct SortableItemDrag {
    /// 被拖拽条目的索引。
    index: usize,
    /// 拖拽位置。
    position: Point<Pixels>,
    /// 可选的自定义预览构建器；为空时使用内置的 "Moving..." 预览。
    preview: Option<Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>>,
}

impl std::fmt::Debug for SortableItemDrag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SortableItemDrag")
            .field("index", &self.index)
            .field("custom_preview", &self.preview.is_some())
            .finish()
    }
}

impl Render for SortableItemDrag {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match &self.preview {
            Some(build) => build(window, cx),
            None => {
                let theme = cx.theme();
                div()
                    .px(px(12.0))
                    .py(px(8.0))
                    .bg(theme.tokens.popover.opacity(0.95))
                    .border_1()
                    .border_color(theme.tokens.primary)
                    .rounded(theme.radius)
                    .shadow(vec![BoxShadow {
                        color: hsla(0.0, 0.0, 0.0, 0.2),
                        offset: point(px(0.0), px(4.0)),
                        blur_radius: px(8.0),
                        spread_radius: px(0.0),
                        inset: false,
                    }])
                    .text_size(px(14.0))
                    .text_color(theme.tokens.foreground)
                    .font_family(theme.font_family.clone())
                    .child("Moving...")
                    .into_any_element()
            }
        };
        div().pl(self.position.x).pt(self.position.y).child(content)
    }
}

/// 可排序列表的状态：管理条目与拖拽索引。
pub struct SortableListState<T: Clone + 'static> {
    /// 条目列表。
    items: Vec<T>,
    /// 正在拖拽的条目索引。
    dragging_index: Option<usize>,
    /// 悬停的条目索引。
    hover_index: Option<usize>,
    /// 受控模式：重排只发请求，由父组件决定是否更新 `items`。
    controlled: bool,
}

impl<T: Clone + 'static> SortableListState<T> {
    /// 创建状态。
    pub fn new(items: Vec<T>) -> Self {
        Self {
            items,
            dragging_index: None,
            hover_index: None,
            controlled: false,
        }
    }

    /// 开启受控模式：拖拽/键盘重排只触发 `on_move_request`，不直接改 `items`。
    pub fn controlled(mut self, controlled: bool) -> Self {
        self.controlled = controlled;
        self
    }

    /// 是否处于受控模式。
    pub fn is_controlled(&self) -> bool {
        self.controlled
    }

    /// 获取条目列表。
    pub fn items(&self) -> &[T] {
        &self.items
    }

    /// 设置条目列表。
    pub fn set_items(&mut self, items: Vec<T>) {
        self.items = items;
    }

    /// 获取正在拖拽的条目索引。
    pub fn dragging_index(&self) -> Option<usize> {
        self.dragging_index
    }

    /// 获取悬停的条目索引。
    pub fn hover_index(&self) -> Option<usize> {
        self.hover_index
    }
}

/// 可拖拽排序列表组件。
#[derive(IntoElement)]
pub struct SortableList<T: Clone + 'static> {
    /// 绑定状态实体。
    state: Entity<SortableListState<T>>,
    /// 条目渲染器（条目、索引、是否正在拖拽）。
    item_renderer: Rc<dyn Fn(&T, usize, bool) -> AnyElement>,
    /// 自定义拖拽预览构建器；为空时使用内置预览。
    drag_preview: Option<Rc<DragPreviewBuilder<T>>>,
    /// 重排完成回调（非受控模式）。
    on_reorder: Option<Rc<dyn Fn(Vec<T>, &mut Window, &mut App)>>,
    /// 重排请求回调（受控模式与键盘重排）：只给出 from/to，父组件决定是否应用。
    on_move_request: Option<Rc<dyn Fn(usize, usize, &mut Window, &mut App)>>,
    /// 是否允许 Alt+方向键重排。
    keyboard_reorder: bool,
    /// 条目的无障碍标签构建器。
    item_label: Option<Rc<dyn Fn(&T, usize) -> SharedString>>,
    /// 排列方向。
    direction: Axis,
    /// 条目间距。
    gap: Pixels,
    /// 用户样式。
    style: StyleRefinement,
}

impl<T: Clone + 'static> SortableList<T> {
    /// 创建可排序列表。
    pub fn new(
        state: Entity<SortableListState<T>>,
        renderer: impl Fn(&T, usize, bool) -> AnyElement + 'static,
    ) -> Self {
        Self {
            state,
            item_renderer: Rc::new(renderer),
            drag_preview: None,
            on_reorder: None,
            on_move_request: None,
            keyboard_reorder: false,
            item_label: None,
            direction: Axis::Vertical,
            gap: px(4.0),
            style: StyleRefinement::default(),
        }
    }

    /// 设置自定义拖拽预览。
    ///
    /// 回调接收被拖拽的条目与索引，返回显示在光标处的元素；定位由框架负责。
    /// 不调用时保留内置的 "Moving..." 预览。
    pub fn drag_preview(
        mut self,
        build: impl Fn(&T, usize, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        self.drag_preview = Some(Rc::new(build));
        self
    }

    /// 设置重排完成回调。
    pub fn on_reorder(
        mut self,
        callback: impl Fn(Vec<T>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_reorder = Some(Rc::new(callback));
        self
    }

    /// 设置重排请求回调。受控模式下拖拽结束与键盘重排都只发 `from/to`，
    /// 组件不改 `items`；非受控模式下键盘重排也走这里。
    pub fn on_move_request(
        mut self,
        callback: impl Fn(usize, usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_move_request = Some(Rc::new(callback));
        self
    }

    /// 是否允许 Alt+方向键重排（默认关闭；开启后每个条目都是 Tab 停靠点）。
    pub fn keyboard_reorder(mut self, enabled: bool) -> Self {
        self.keyboard_reorder = enabled;
        self
    }

    /// 设置条目的无障碍标签（键盘重排时会被读出）。
    pub fn item_label(mut self, label: impl Fn(&T, usize) -> SharedString + 'static) -> Self {
        self.item_label = Some(Rc::new(label));
        self
    }

    /// 设置排列方向。
    pub fn direction(mut self, direction: Axis) -> Self {
        self.direction = direction;
        self
    }

    /// 设置条目间距。
    pub fn gap(mut self, gap: impl Into<Pixels>) -> Self {
        self.gap = gap.into();
        self
    }
}

impl<T: Clone + 'static> Styled for SortableList<T> {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

/// 拖拽与键盘共用的重排路径：受控模式只发请求，非受控模式原地改数据后发完成回调。
fn request_reorder<T: Clone + 'static>(
    state: &Entity<SortableListState<T>>,
    on_reorder: &Option<Rc<dyn Fn(Vec<T>, &mut Window, &mut App)>>,
    on_move_request: &Option<Rc<dyn Fn(usize, usize, &mut Window, &mut App)>>,
    from: usize,
    to: usize,
    window: &mut Window,
    cx: &mut App,
) {
    let controlled = state.read(cx).is_controlled();
    state.update(cx, |state, cx| {
        state.dragging_index = None;
        state.hover_index = None;
        if !controlled && from != to && from < state.items.len() {
            let mut items = state.items.clone();
            let moved = items.remove(from);
            items.insert(to.min(items.len()), moved);
            state.items = items;
        }
        cx.notify();
    });

    if from == to {
        return;
    }
    if controlled || on_reorder.is_none() {
        if let Some(callback) = on_move_request {
            callback(from, to, window, cx);
        }
    } else if let Some(callback) = on_reorder {
        callback(state.read(cx).items.clone(), window, cx);
    }
}

impl<T: Clone + 'static> RenderOnce for SortableList<T> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let user_style = self.style;
        let items = self.state.read(cx).items.clone();
        let dragging_index = self.state.read(cx).dragging_index;
        let drag_over_bg = theme.tokens.primary.opacity(0.1);
        let indicator_color = theme.tokens.primary;

        let mut container = div()
            .flex()
            .when(self.direction == Axis::Vertical, |d| d.flex_col())
            .gap(self.gap);

        for (idx, item) in items.iter().enumerate() {
            let is_dragging = dragging_index == Some(idx);
            let rendered = (self.item_renderer)(item, idx, is_dragging);

            let state_drop = self.state.clone();
            let on_reorder_drop = self.on_reorder.clone();
            let on_move_drop = self.on_move_request.clone();
            let state_drag = self.state.clone();

            // 捕获当前条目与索引，生成只依赖 Window/App 的预览构建器。
            let preview = self.drag_preview.clone().map(|build| {
                let item = item.clone();
                Rc::new(move |window: &mut Window, cx: &mut App| build(&item, idx, window, cx))
                    as Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>
            });

            // 焦点句柄必须跨帧稳定：用状态实体 ID 派生，不能用每次 render 都新建的组件实例。
            let focus_key = format!("sortable-{:?}-item-{idx}", self.state.entity_id());
            let focus_handle = window
                .use_keyed_state(focus_key, cx, |_, cx| cx.focus_handle())
                .read(cx)
                .clone();
            let is_focused = focus_handle.is_focused(window);
            let label = self.item_label.as_ref().map(|build| build(item, idx));
            let state_key = self.state.clone();
            let on_reorder_key = self.on_reorder.clone();
            let on_move_key = self.on_move_request.clone();
            let direction = self.direction;
            let item_count = items.len();

            let mut item_el = div()
                .id(ElementId::Name(format!("sortable-item-{}", idx).into()))
                .debug_selector(move || format!("sortable-item-{idx}"))
                .role(Role::ListItem)
                .when_some(label, |this, label| this.aria_label(label))
                .child(rendered)
                .on_drag(
                    SortableItemDrag {
                        index: idx,
                        position: Point::default(),
                        preview: preview.clone(),
                    },
                    move |data: &SortableItemDrag, pos, _window, cx| {
                        state_drag.update(cx, |s, _| {
                            s.dragging_index = Some(data.index);
                        });
                        cx.new(|_| SortableItemDrag {
                            index: data.index,
                            position: pos,
                            preview: data.preview.clone(),
                        })
                    },
                )
                .drag_over::<SortableItemDrag>(move |style, _, _, _| {
                    style
                        .bg(drag_over_bg)
                        .border_t(px(2.0))
                        .border_color(indicator_color)
                })
                .on_drop(move |dragged: &SortableItemDrag, window, cx| {
                    request_reorder(
                        &state_drop,
                        &on_reorder_drop,
                        &on_move_drop,
                        dragged.index,
                        idx,
                        window,
                        cx,
                    );
                })
                .when(is_dragging, |d| d.opacity(0.5));

            if self.keyboard_reorder {
                item_el = item_el
                    .track_focus(&focus_handle.tab_index(0).tab_stop(true))
                    .focus_ring(is_focused, px(2.), window, cx)
                    .on_key_down(move |event, window, cx| {
                        if !event.keystroke.modifiers.alt {
                            return;
                        }
                        let key = event.keystroke.key.as_str();
                        let target = if direction == Axis::Vertical {
                            if key.eq_ignore_ascii_case("up") {
                                idx.checked_sub(1)
                            } else if key.eq_ignore_ascii_case("down") {
                                Some(idx + 1).filter(|next| *next < item_count)
                            } else {
                                None
                            }
                        } else if key.eq_ignore_ascii_case("left") {
                            idx.checked_sub(1)
                        } else if key.eq_ignore_ascii_case("right") {
                            Some(idx + 1).filter(|next| *next < item_count)
                        } else {
                            None
                        };
                        if let Some(to) = target {
                            request_reorder(
                                &state_key,
                                &on_reorder_key,
                                &on_move_key,
                                idx,
                                to,
                                window,
                                cx,
                            );
                            cx.stop_propagation();
                        }
                    });
            }

            container = container.child(item_el);
        }

        container.map(|mut this| {
            this.style().refine(&user_style);
            this
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{SortableItemDrag, SortableList, SortableListState};
    use crate::{
        AppContext, Context, Entity, IntoElement, ParentElement, Render, TestAppContext,
        VisualTestContext, Window, div,
    };
    use std::sync::{Arc, Mutex};

    struct Host {
        state: Entity<SortableListState<&'static str>>,
        requests: Arc<Mutex<Vec<(usize, usize)>>>,
        reorders: Arc<Mutex<Vec<Vec<&'static str>>>>,
    }

    impl Render for Host {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let requests = self.requests.clone();
            let reorders = self.reorders.clone();
            div().child(
                SortableList::new(self.state.clone(), |item: &&str, _, _| {
                    div().child(*item).into_any_element()
                })
                .keyboard_reorder(true)
                .item_label(|item: &&str, _| (*item).into())
                .on_move_request(move |from, to, _, _| {
                    requests.lock().unwrap().push((from, to));
                })
                .on_reorder(move |items, _, _| {
                    reorders.lock().unwrap().push(items);
                }),
            )
        }
    }

    fn setup(
        cx: &mut TestAppContext,
        controlled: bool,
    ) -> (
        Entity<SortableListState<&'static str>>,
        Arc<Mutex<Vec<(usize, usize)>>>,
        Arc<Mutex<Vec<Vec<&'static str>>>>,
        &mut VisualTestContext,
    ) {
        cx.update(crate::theme::init);
        let state = cx.update(|cx| {
            cx.new(|_| SortableListState::new(vec!["a", "b", "c"]).controlled(controlled))
        });
        let requests: Arc<Mutex<Vec<(usize, usize)>>> = Arc::default();
        let reorders: Arc<Mutex<Vec<Vec<&'static str>>>> = Arc::default();
        let request_sink = requests.clone();
        let reorder_sink = reorders.clone();
        let state_probe = state.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Host {
            state: state_probe,
            requests: request_sink,
            reorders: reorder_sink,
        });
        draw(cx);
        (state, requests, reorders, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
    }

    /// Tab 两次落到第二个条目（第一次落在第一个条目上）。
    fn focus_second_item(cx: &mut VisualTestContext) {
        assert!(
            cx.debug_bounds("sortable-item-1").is_some(),
            "第二个条目应完成绘制"
        );
        cx.update(|window, cx| {
            window.focus_next(cx);
            window.focus_next(cx);
            assert!(window.focused(cx).is_some(), "Tab 应落到可排序条目上");
        });
        draw(cx);
    }

    #[rgpui::test]
    fn drag_preview_can_be_customized(cx: &mut TestAppContext) {
        let state = cx.new(|_| SortableListState::new(vec!["a", "b"]));
        let list = SortableList::new(state.clone(), |item: &&str, _, _| {
            div().child(*item).into_any_element()
        });
        assert!(list.drag_preview.is_none(), "默认无自定义预览");

        let list = list.drag_preview(|item: &&str, _, _, _| {
            div().child(format!("Dragging {item}")).into_any_element()
        });
        assert!(list.drag_preview.is_some(), "设置后应保存预览构建器");
    }

    #[rgpui::test]
    fn default_drag_payload_has_no_custom_preview(_cx: &mut TestAppContext) {
        let drag = SortableItemDrag {
            index: 0,
            position: crate::Point::default(),
            preview: None,
        };
        assert!(!format!("{drag:?}").contains("custom_preview: true"));
    }

    #[rgpui::test]
    fn controlled_keyboard_reorder_only_requests_a_move(cx: &mut TestAppContext) {
        let (state, requests, reorders, cx) = setup(cx, true);
        focus_second_item(cx);

        cx.simulate_keystrokes("alt-up");
        draw(cx);

        assert_eq!(*requests.lock().unwrap(), vec![(1, 0)]);
        assert!(reorders.lock().unwrap().is_empty(), "受控模式不发完成回调");
        assert_eq!(
            state.read_with(cx, |state, _| state.items().to_vec()),
            vec!["a", "b", "c"],
            "受控模式不应自行改动父组件持有的顺序"
        );
    }

    #[rgpui::test]
    fn keyboard_reorder_at_boundary_does_nothing(cx: &mut TestAppContext) {
        let (state, requests, _, cx) = setup(cx, true);
        cx.update(|window, cx| {
            window.focus_next(cx);
            assert!(window.focused(cx).is_some());
        });
        draw(cx);

        cx.simulate_keystrokes("alt-up");
        draw(cx);

        assert!(requests.lock().unwrap().is_empty(), "首项不能再向上移动");
        assert_eq!(
            state.read_with(cx, |state, _| state.items().to_vec()),
            vec!["a", "b", "c"]
        );
    }

    #[rgpui::test]
    fn uncontrolled_keyboard_reorder_updates_items(cx: &mut TestAppContext) {
        let (state, requests, reorders, cx) = setup(cx, false);
        focus_second_item(cx);

        cx.simulate_keystrokes("alt-up");
        draw(cx);

        assert!(
            requests.lock().unwrap().is_empty(),
            "非受控模式不发移动请求"
        );
        assert_eq!(reorders.lock().unwrap().as_slice(), &[vec!["b", "a", "c"]]);
        assert_eq!(
            state.read_with(cx, |state, _| state.items().to_vec()),
            vec!["b", "a", "c"]
        );
    }
}
