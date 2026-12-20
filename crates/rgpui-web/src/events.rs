use std::cell::{Cell, RefCell};
use std::rc::Rc;

use rgpui::{
    Capslock, DispatchEventResult, ExternalPaths, FileDropEvent, KeyDownEvent, KeyUpEvent,
    Keystroke, Modifiers, ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseExitEvent,
    MouseMoveEvent, MouseUpEvent, NavigationDirection, Pixels, PlatformInput, Point, ScrollDelta,
    ScrollWheelEvent, TouchPhase, point, px,
};
use smallvec::smallvec;
use wasm_bindgen::prelude::*;

use crate::window::WebWindowInner;

/// Web 平台事件监听器集合，持有所有注册的 DOM 事件回调
pub struct WebEventListeners {
    /// 持有 Closure 对象的所有权，防止 JS 侧 drop 后触发 "closure invoked after being dropped" panic
    closures: Vec<Closure<dyn Fn(JsValue)>>,
}

impl Drop for WebEventListeners {
    fn drop(&mut self) {
        // 释放前显式清空，确保回调对象在 JS 侧仍存活时被有序回收。
        self.closures.clear();
    }
}

/// 包装 DOM 事件处理器，避免同一闭包重入时 wasm-bindgen 直接 panic。
///
/// wasm-bindgen 生成的 `FnMut` 闭包在回调栈内被同步再次触发时会直接 panic
/// （closure invoked recursively）。这里统一改成 `Fn` 闭包 + `RefCell`，
/// 重入时 `try_borrow_mut` 失败即跳过本次事件，由后续事件正常处理。
fn guarded_event_closure(handler: impl FnMut(JsValue) + 'static) -> Closure<dyn Fn(JsValue)> {
    let handler = Rc::new(RefCell::new(handler));
    Closure::<dyn Fn(JsValue)>::new(move |event: JsValue| {
        let Ok(mut handler) = handler.try_borrow_mut() else {
            return;
        };
        (&mut *handler)(event);
    })
}

/// 鼠标点击状态跟踪器，用于计算双击等多击事件
pub(crate) struct ClickState {
    last_position: Point<Pixels>,
    last_time: f64,
    current_count: usize,
}

impl Default for ClickState {
    fn default() -> Self {
        Self {
            last_position: Point::default(),
            last_time: 0.0,
            current_count: 0,
        }
    }
}

impl ClickState {
    /// 注册一次点击并返回当前点击计数
    ///
    /// # 参数
    /// * `position` - 点击位置
    /// * `time` - 点击时间戳
    fn register_click(&mut self, position: Point<Pixels>, time: f64) -> usize {
        let distance = ((f32::from(position.x) - f32::from(self.last_position.x)).powi(2)
            + (f32::from(position.y) - f32::from(self.last_position.y)).powi(2))
        .sqrt();

        if (time - self.last_time) < 400.0 && distance < 5.0 {
            self.current_count += 1;
        } else {
            self.current_count = 1;
        }

        self.last_position = position;
        self.last_time = time;
        self.current_count
    }
}

impl WebWindowInner {
    pub fn register_event_listeners(self: &Rc<Self>) -> WebEventListeners {
        let mut closures = vec![
            self.register_pointer_down(),
            self.register_pointer_up(),
            self.register_pointer_move(),
            self.register_pointer_leave(),
            self.register_wheel(),
            self.register_dragover(),
            self.register_drop(),
            self.register_dragleave(),
            self.register_key_down(),
            self.register_key_up(),
            self.register_composition_start(),
            self.register_composition_update(),
            self.register_composition_end(),
            self.register_paste(),
            self.register_focus(),
            self.register_blur(),
            self.register_pointer_enter(),
            self.register_pointer_leave_hover(),
        ];
        closures.extend(self.register_visibility_change());
        closures.extend(self.register_appearance_change());
        closures.extend(self.register_context_menu());

        WebEventListeners { closures }
    }

    fn listen(
        self: &Rc<Self>,
        event_name: &str,
        handler: impl FnMut(JsValue) + 'static,
    ) -> Closure<dyn Fn(JsValue)> {
        let closure = guarded_event_closure(handler);
        self.canvas
            .add_event_listener_with_callback(event_name, closure.as_ref().unchecked_ref())
            .ok();
        closure
    }

    fn listen_input(
        self: &Rc<Self>,
        event_name: &str,
        handler: impl FnMut(JsValue) + 'static,
    ) -> Closure<dyn Fn(JsValue)> {
        let closure = guarded_event_closure(handler);
        self.input_element
            .add_event_listener_with_callback(event_name, closure.as_ref().unchecked_ref())
            .ok();
        closure
    }

    /// 在 `window` 上注册监听。键盘事件挂到 window 而非隐藏 `input_element`，
    /// 因为 DOM 模式点击后浏览器默认会把焦点移到 body，导致挂在 `input_element`
    /// 上的 keydown 收不到；而按键最终由核心按当前聚焦的编辑器路由，与 DOM 焦点无关。
    fn listen_window(
        self: &Rc<Self>,
        event_name: &str,
        handler: impl FnMut(JsValue) + 'static,
    ) -> Closure<dyn Fn(JsValue)> {
        let closure = guarded_event_closure(handler);
        if let Some(window) = web_sys::window() {
            window
                .add_event_listener_with_callback(event_name, closure.as_ref().unchecked_ref())
                .ok();
        }
        closure
    }

    /// 注册一个带有 `{passive: false}` 的监听器，使 `preventDefault()` 能够正常工作。
    /// 对于 `wheel` 等在现代浏览器中默认为被动的事件是必需的。
    fn listen_non_passive(
        self: &Rc<Self>,
        event_name: &str,
        handler: impl FnMut(JsValue) + 'static,
    ) -> Closure<dyn Fn(JsValue)> {
        let closure = guarded_event_closure(handler);
        let canvas_js: &JsValue = self.canvas.as_ref();
        let callback_js: &JsValue = closure.as_ref();
        let options = js_sys::Object::new();
        js_sys::Reflect::set(&options, &"passive".into(), &false.into()).ok();
        if let Ok(add_fn_val) = js_sys::Reflect::get(canvas_js, &"addEventListener".into()) {
            if let Ok(add_fn) = add_fn_val.dyn_into::<js_sys::Function>() {
                add_fn
                    .call3(canvas_js, &event_name.into(), callback_js, &options)
                    .ok();
            }
        }
        closure
    }

    fn dispatch_input(&self, input: PlatformInput) -> Option<DispatchEventResult> {
        // 取出回调后释放借用再调用，避免 rgpui 输入回调内部再次借用 callbacks（如请求绘制）时重借。
        let mut callback = self.callbacks.borrow_mut().input.take();
        let result = callback.as_mut().map(|callback| callback(input));
        if let Some(callback) = callback {
            self.callbacks.borrow_mut().input = Some(callback);
        }
        result
    }

    /// 隐藏的 IME input 是否持有焦点，即当前是否正在编辑某个输入框。
    fn input_is_focused(&self) -> bool {
        let input_node: &web_sys::Node = self.input_element.as_ref();
        web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.active_element())
            .map(|el| el.is_same_node(Some(input_node)))
            .unwrap_or(false)
    }

    /// 把浏览器原生选区铺满当前输入框的显示文本（配合 Ctrl/Cmd+A）。
    ///
    /// DOM 模式下输入文字是一个文本节点，原生选区即用户看到的高亮；与框架内的
    /// `SelectAll` 同步后，接着输入字符才会替换掉整段内容。
    fn select_dom_input_text(&self) {
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            return;
        };
        let Ok(Some(host)) = document.query_selector("[data-gpui-input]") else {
            return;
        };
        let Some(text_node) = host
            .first_element_child()
            .and_then(|span| span.first_child())
        else {
            return;
        };
        let Some(selection) = document.get_selection().ok().flatten() else {
            return;
        };
        let len = text_node
            .text_content()
            .map(|text| text.encode_utf16().count() as u32)
            .unwrap_or(0);
        let _ = selection.set_base_and_extent(&text_node, 0, &text_node, len);
    }

    /// 用 `Range` 量出光标在该行文本中的字形位置，并把它摆到输入框容器里。
    ///
    /// 光标在 Rust 侧只有一个字节偏移，浏览器排版（尤其 CJK 回退字体）与 Rust
    /// 塑形的度量并不一致，按像素算必然偏；用 `Range` 让浏览器自己报位置，
    /// 光标与字形、选区三者才严格对齐。
    ///
    /// 每帧 DOM 更新后都会调用：`getBoundingClientRect` 会强制一次布局，
    /// 因此没有光标元素时（未聚焦/多行不显示光标）立刻返回。
    pub(crate) fn sync_dom_caret(&self) {
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            return;
        };
        // 存在原生选区时把自绘光标藏起来：拖选过程中框架内部的光标也在移动，
        // 若它继续显示，看起来就像「只是光标跟着鼠标跑、并没有选中内容」。
        if let Ok(Some(selection)) = document.get_selection() {
            if !selection.is_collapsed() {
                if let Ok(Some(caret)) = document.query_selector("[data-gpui-caret]") {
                    if let Ok(caret) = caret.dyn_into::<web_sys::HtmlElement>() {
                        let _ = caret.style().set_property("opacity", "0");
                    }
                }
                return;
            }
        }
        let Ok(Some(caret)) = document.query_selector("[data-gpui-caret]") else {
            return;
        };
        let Some(offset) = caret
            .get_attribute("data-gpui-caret-offset")
            .and_then(|value| value.parse::<u32>().ok())
        else {
            return;
        };
        let Ok(Some(host)) = document.query_selector("[data-gpui-input]") else {
            return;
        };
        // 文本是容器的第一个子元素（span），它的首个文本节点就是显示文本。
        let Some(text_span) = host.first_element_child() else {
            return;
        };
        let Some(text_node) = text_span.first_child() else {
            return;
        };
        let Ok(range) = document.create_range() else {
            return;
        };
        let text_len = text_node
            .text_content()
            .map(|text| text.encode_utf16().count() as u32)
            .unwrap_or(0);
        // 容器坐标：`left/top` 相对输入框自身，`getBoundingClientRect` 给视口坐标。
        let host_rect = host.get_bounding_client_rect();
        let span_rect = text_span.get_bounding_client_rect();
        let caret_x = if offset == 0 {
            span_rect.left()
        } else {
            let end = offset.min(text_len);
            if range.set_start(&text_node, 0).is_err() || range.set_end(&text_node, end).is_err() {
                return;
            }
            let prefix = range.get_bounding_client_rect();
            prefix.left() + prefix.width()
        };
        let Ok(caret) = caret.dyn_into::<web_sys::HtmlElement>() else {
            return;
        };
        let style = caret.style();
        let _ = style.set_property("left", &format!("{}px", caret_x - host_rect.left()));
        let _ = style.set_property("top", &format!("{}px", span_rect.top() - host_rect.top()));
        let _ = style.set_property("height", &format!("{}px", span_rect.height()));
    }

    /// 把隐藏的 IME input 移到真实光标旁，使候选词窗口紧贴光标。
    ///
    /// 浏览器只按这个 input 的位置摆放候选框，核心的 `update_ime_position` 回调
    /// 在这条链路上不会被触发，因此直接读 DOM 里已经摆好的 `[data-gpui-caret]`。
    pub(crate) fn sync_ime_position(&self) {
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            return;
        };
        let input_node: &web_sys::Node = self.input_element.as_ref();
        let focused = document
            .active_element()
            .map(|el| el.is_same_node(Some(input_node)))
            .unwrap_or(false);
        if !focused {
            return;
        }
        // 光标处于闪烁的隐藏半周时没有光标元素，此时**复用上一次的锚点**：
        // 若退到输入框起点，候选框会跟着闪烁来回跳（用户看到的就是光标不稳）。
        let caret = document.query_selector("[data-gpui-caret]").ok().flatten();
        let (x, y, height) = match caret {
            Some(el) => {
                let rect = el.get_bounding_client_rect();
                let anchor = (rect.left() as f32, rect.top() as f32, rect.height() as f32);
                // 输入法按隐藏 input 自身的行高摆放候选框，尺寸/字号跟文本行对齐
                // 才不会出现候选框离光标一条线的高差。
                if let Some(window) = web_sys::window() {
                    if let Ok(Some(computed)) = window.get_computed_style(&el) {
                        let style = self.input_element.style();
                        if let Ok(font_size) = computed.get_property_value("font-size") {
                            let _ = style.set_property("font-size", font_size.trim());
                        }
                        if let Ok(line_height) = computed.get_property_value("line-height") {
                            let _ = style.set_property("line-height", line_height.trim());
                        }
                    }
                }
                anchor
            }
            None => match self.ime_anchor.get() {
                Some(anchor) => anchor,
                // 首次聚焦、还没有任何锚点时，用输入框容器兜底。
                None => match document.query_selector("[data-gpui-input]").ok().flatten() {
                    Some(el) => {
                        let rect = el.get_bounding_client_rect();
                        (rect.left() as f32, rect.top() as f32, rect.height() as f32)
                    }
                    None => return,
                },
            },
        };
        self.ime_anchor.set(Some((x, y, height)));
        let style = self.input_element.style();
        let _ = style.set_property("left", &format!("{x}px"));
        let _ = style.set_property("top", &format!("{y}px"));
        let _ = style.set_property("height", &format!("{}px", height.max(1.0)));
    }

    /// 处理来自 DOM 覆盖层的委托事件（点击 DOM 元素时按 key 链回调）。
    ///
    /// 纯 DOM 模式下点击带 `data-gpui-id` 的元素会走到这里：把原始 DOM 事件转换
    /// 为 [`PlatformInput`]，连同反查出的 key 链一起交给核心按 key 命中
    /// （绕过坐标 hit-test）。位置用 client 坐标相对 canvas 计算，与 canvas
    /// 监听器使用的坐标空间一致。
    ///
    /// 指针事件不调用 `preventDefault`：保留浏览器原生行为（文本 span 的
    /// `user-select:text` 原生选择/复制）；wheel 仍要阻止默认滚动，避免与
    /// rgpui 自绘滚动双重滚动。
    pub(crate) fn dispatch_dom_event(
        &self,
        keys: Vec<rgpui::DomNodeKey>,
        event: web_sys::Event,
        layout_offset_x: f64,
        layout_offset_y: f64,
    ) {
        let event_type = event.type_();
        let input = match event_type.as_str() {
            "pointerdown" => {
                let event: &web_sys::PointerEvent = event.unchecked_ref();
                // 检测点击目标是否为可选中文本（user-select:text）。
                // 若是，跳过 prevent_default() 以保留浏览器原生文本选择能力；
                // 否则阻止默认行为，避免焦点离开隐藏的 IME 输入框。
                let mut target_is_selectable = event
                    .target()
                    .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
                    .and_then(|el| {
                        web_sys::window()
                            .and_then(|w| w.get_computed_style(&el).ok())
                            .flatten()
                            .map(|s| s.get_property_value("user-select").unwrap_or_default())
                    })
                    .map(|v| v == "text")
                    .unwrap_or(false);
                // 输入框文本同样带 user-select:text，但它需要隐藏 IME input 持有焦点
                // 才能收到 composition 事件（否则中文输入法完全打不进去）。输入框容器
                // 由 TextElement::dom 打上 data-gpui-input，点击其内部节点时单独识别。
                let mut target_is_input = event
                    .target()
                    .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
                    .and_then(|el| el.closest("[data-gpui-input]").ok().flatten())
                    .is_some();
                // DOM 层用绝对定位的元素节点画背景/边框，这些 DIV 盖在文本 span
                // 之上并抢到 pointerdown；只看 event.target 会把「点在正文上」
                // 误判成不可选。按坐标向下找同一点的全部元素，若其中存在
                // user-select:text 的文本 span，同样按原生选择处理。
                if !target_is_selectable || !target_is_input {
                    if let Some((window, document)) =
                        web_sys::window().and_then(|w| w.document().map(|d| (w, d)))
                    {
                        let nodes = document
                            .elements_from_point(event.client_x() as f32, event.client_y() as f32);
                        for el in (0..nodes.length())
                            .filter_map(|i| nodes.get(i).dyn_into::<web_sys::Element>().ok())
                        {
                            if let Some(style) = window.get_computed_style(&el).ok().flatten() {
                                target_is_selectable |=
                                    style.get_property_value("user-select").unwrap_or_default()
                                        == "text";
                            }
                            target_is_input |=
                                el.closest("[data-gpui-input]").ok().flatten().is_some();
                        }
                    }
                }
                // 左键在文本上、或在输入框内的任何位置都不阻止默认行为：浏览器原生
                // 拖选必须在 `pointerdown` 的默认行为里启动，一旦被 preventDefault，
                // 后续拖动只能看到框架自己的光标跟着鼠标跑（从右往左选时最容易撞上：
                // 起点落在文字右侧的空白处，按坐标找不到 text span 就误判成不可选）。
                // 右键仍需阻止，否则默认行为会清除已有选区。
                if (!target_is_selectable && !target_is_input) || event.button() == 2 {
                    event.prevent_default();
                }
                // 普通可选中文本上不做 focus：焦点转移到隐藏 IME input 会打断浏览器
                // 正在进行的原生拖选。输入框的焦点在 pointerup 时再补上（见下）。
                if !target_is_selectable && !target_is_input {
                    self.input_element.focus().ok();
                }
                let button = dom_mouse_button_to_gpui(event.button());
                let position = mouse_position_from_event(event.as_ref(), &self.canvas);
                let modifiers = modifiers_from_mouse_event(event, self.is_mac);
                let time = js_sys::Date::now();
                self.pressed_button.set(Some(button));
                let click_count = self.click_state.borrow_mut().register_click(position, time);
                {
                    let mut current_state = self.state.borrow_mut();
                    current_state.mouse_position = position;
                    current_state.modifiers = modifiers;
                }
                PlatformInput::MouseDown(MouseDownEvent {
                    button,
                    position,
                    modifiers,
                    click_count,
                    first_mouse: false,
                })
            }
            "pointerup" => {
                let event: &web_sys::PointerEvent = event.unchecked_ref();
                // 点击普通 UI（按钮、页签、目录项）时，浏览器会在被点的文本上留下一个
                // 折叠的原生选区，看起来就像「点按钮却插进了一个光标」；这里清掉它。
                // 拖选（非折叠选区）不受影响，输入框内也保留原生光标。
                if !event_target_is_input(event.as_ref()) {
                    if let Some(selection) = web_sys::window()
                        .and_then(|w| w.document())
                        .and_then(|d| d.get_selection().ok().flatten())
                    {
                        if selection.is_collapsed() {
                            selection.remove_all_ranges().ok();
                        }
                    }
                }
                // 拖选结束后把浏览器原生选区回写给框架：DOM 里的选区只存在于浏览器，
                // 不回写的话内部光标还停在拖拽起点，接着打字会插在别处。
                if event_target_is_input(event.as_ref()) {
                    if let Some((start, end)) = dom_input_selection_utf16() {
                        self.with_input_handler(|handler| {
                            handler.set_selected_text_range(start, end)
                        });
                    }
                }
                // 点击输入框时补回隐藏 IME input 的焦点：pointerdown 保留了浏览器默认
                // 行为以便拖选，默认焦点变化会把它移走，导致 composition 事件收不到。
                // 有选区时不抢焦点，避免打断原生拖选。
                if event_target_is_input(event.as_ref())
                    && web_sys::window()
                        .and_then(|w| w.document())
                        .and_then(|d| d.get_selection().ok().flatten())
                        .map(|s| s.is_collapsed())
                        .unwrap_or(true)
                {
                    self.input_element.focus().ok();
                    self.sync_ime_position();
                }
                let button = dom_mouse_button_to_gpui(event.button());
                let position = mouse_position_from_event(event.as_ref(), &self.canvas);
                let modifiers = modifiers_from_mouse_event(event, self.is_mac);
                self.pressed_button.set(None);
                let click_count = self.click_state.borrow().current_count;
                {
                    let mut current_state = self.state.borrow_mut();
                    current_state.mouse_position = position;
                    current_state.modifiers = modifiers;
                }
                PlatformInput::MouseUp(MouseUpEvent {
                    button,
                    position,
                    modifiers,
                    click_count,
                })
            }
            "pointermove" => {
                let event: &web_sys::PointerEvent = event.unchecked_ref();
                let position = mouse_position_from_event(event.as_ref(), &self.canvas);
                let modifiers = modifiers_from_mouse_event(event, self.is_mac);
                let current_pressed = self.pressed_button.get();
                {
                    let mut current_state = self.state.borrow_mut();
                    current_state.mouse_position = position;
                    current_state.modifiers = modifiers;
                }
                PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    pressed_button: current_pressed,
                    modifiers,
                })
            }
            "wheel" => {
                let event: &web_sys::WheelEvent = event.unchecked_ref();
                event.prevent_default();
                let position = mouse_position_from_event(event.as_ref(), &self.canvas);
                let modifiers = modifiers_from_wheel_event(event.as_ref(), self.is_mac);
                let delta_mode = event.delta_mode();
                let delta = if delta_mode == 1 {
                    ScrollDelta::Lines(point(-event.delta_x() as f32, -event.delta_y() as f32))
                } else {
                    ScrollDelta::Pixels(point(
                        px(-event.delta_x() as f32),
                        px(-event.delta_y() as f32),
                    ))
                };
                {
                    let mut current_state = self.state.borrow_mut();
                    current_state.modifiers = modifiers;
                }
                PlatformInput::ScrollWheel(ScrollWheelEvent {
                    position,
                    delta,
                    modifiers,
                    touch_phase: TouchPhase::Moved,
                })
            }
            _ => return,
        };

        // 取出回调后释放借用再调用，避免 rgpui 回调内部再次借用 callbacks 时重借。
        let callback = self.callbacks.borrow_mut().dom_event.take();
        if let Some(mut callback) = callback {
            callback(
                keys,
                input,
                Point::new(px(layout_offset_x as f32), px(layout_offset_y as f32)),
            );
            self.callbacks.borrow_mut().dom_event = Some(callback);
        }
    }

    /// 由 DOM 后端在可滚动容器发生原生滚动后回调：把 (key 链, scrollLeft, scrollTop)
    /// 交给核心，反查 `ScrollHandle` 并同步滚动偏移。
    #[cfg(feature = "dom-backend")]
    pub(crate) fn dispatch_dom_scroll(&self, keys: Vec<rgpui::DomNodeKey>, left: f64, top: f64) {
        // 取出回调后释放借用再调用，避免 rgpui 回调内部再次借用 callbacks 时重借。
        let callback = self.callbacks.borrow_mut().dom_scroll.take();
        if let Some(mut callback) = callback {
            callback(keys, left, top);
            self.callbacks.borrow_mut().dom_scroll = Some(callback);
        }
    }

    fn register_pointer_down(self: &Rc<Self>) -> Closure<dyn Fn(JsValue)> {
        let this = Rc::clone(self);
        self.listen("pointerdown", move |event: JsValue| {
            let event: web_sys::PointerEvent = event.unchecked_into();
            // 不阻止右键默认行为（右键菜单由 contextmenu 事件处理）
            if event.button() != 2 {
                event.prevent_default();
            }
            this.input_element.focus().ok();

            let button = dom_mouse_button_to_gpui(event.button());
            let position = pointer_position_in_element(&event);
            let modifiers = modifiers_from_mouse_event(&event, this.is_mac);
            let time = js_sys::Date::now();

            this.pressed_button.set(Some(button));
            let click_count = this.click_state.borrow_mut().register_click(position, time);

            {
                let mut current_state = this.state.borrow_mut();
                current_state.mouse_position = position;
                current_state.modifiers = modifiers;
            }

            this.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button,
                position,
                modifiers,
                click_count,
                first_mouse: false,
            }));
        })
    }

    fn register_pointer_up(self: &Rc<Self>) -> Closure<dyn Fn(JsValue)> {
        let this = Rc::clone(self);
        self.listen("pointerup", move |event: JsValue| {
            let event: web_sys::PointerEvent = event.unchecked_into();
            event.prevent_default();

            let button = dom_mouse_button_to_gpui(event.button());
            let position = pointer_position_in_element(&event);
            let modifiers = modifiers_from_mouse_event(&event, this.is_mac);

            this.pressed_button.set(None);
            let click_count = this.click_state.borrow().current_count;

            {
                let mut current_state = this.state.borrow_mut();
                current_state.mouse_position = position;
                current_state.modifiers = modifiers;
            }

            this.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button,
                position,
                modifiers,
                click_count,
            }));
        })
    }

    fn register_pointer_move(self: &Rc<Self>) -> Closure<dyn Fn(JsValue)> {
        let this = Rc::clone(self);
        self.listen("pointermove", move |event: JsValue| {
            let event: web_sys::PointerEvent = event.unchecked_into();
            event.prevent_default();

            let position = pointer_position_in_element(&event);
            let modifiers = modifiers_from_mouse_event(&event, this.is_mac);
            let current_pressed = this.pressed_button.get();

            {
                let mut current_state = this.state.borrow_mut();
                current_state.mouse_position = position;
                current_state.modifiers = modifiers;
            }

            this.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: current_pressed,
                modifiers,
            }));
        })
    }

    fn register_pointer_leave(self: &Rc<Self>) -> Closure<dyn Fn(JsValue)> {
        let this = Rc::clone(self);
        self.listen("pointerleave", move |event: JsValue| {
            let event: web_sys::PointerEvent = event.unchecked_into();

            let position = pointer_position_in_element(&event);
            let modifiers = modifiers_from_mouse_event(&event, this.is_mac);
            let current_pressed = this.pressed_button.get();

            {
                let mut current_state = this.state.borrow_mut();
                current_state.mouse_position = position;
                current_state.modifiers = modifiers;
            }

            this.dispatch_input(PlatformInput::MouseExited(MouseExitEvent {
                position,
                pressed_button: current_pressed,
                modifiers,
            }));
        })
    }

    fn register_wheel(self: &Rc<Self>) -> Closure<dyn Fn(JsValue)> {
        let this = Rc::clone(self);
        self.listen_non_passive("wheel", move |event: JsValue| {
            let event: web_sys::WheelEvent = event.unchecked_into();
            event.prevent_default();

            let mouse_event: &web_sys::MouseEvent = event.as_ref();
            let position = mouse_position_in_element(mouse_event);
            let modifiers = modifiers_from_wheel_event(mouse_event, this.is_mac);

            let delta_mode = event.delta_mode();
            let delta = if delta_mode == 1 {
                ScrollDelta::Lines(point(-event.delta_x() as f32, -event.delta_y() as f32))
            } else {
                ScrollDelta::Pixels(point(
                    px(-event.delta_x() as f32),
                    px(-event.delta_y() as f32),
                ))
            };

            {
                let mut current_state = this.state.borrow_mut();
                current_state.modifiers = modifiers;
            }

            this.dispatch_input(PlatformInput::ScrollWheel(ScrollWheelEvent {
                position,
                delta,
                modifiers,
                touch_phase: TouchPhase::Moved,
            }));
        })
    }

    fn register_context_menu(self: &Rc<Self>) -> Vec<Closure<dyn Fn(JsValue)>> {
        // 使用捕获阶段监听 contextmenu，在浏览器处理右键菜单之前拦截。
        // 用 Cell 守卫跳过同步重入，避免 wasm-bindgen 闭包重入 panic。
        let this = Rc::clone(self);
        let guard = Rc::new(Cell::new(false));
        let closure = Closure::<dyn Fn(JsValue)>::new(move |event: JsValue| {
            if guard.replace(true) {
                return;
            }
            let event: web_sys::Event = event.unchecked_into();
            event.prevent_default();
            event.stop_propagation();
            guard.set(false);
        });
        let canvas_js: &JsValue = this.canvas.as_ref();
        let callback_js: &JsValue = closure.as_ref();
        let options = js_sys::Object::new();
        js_sys::Reflect::set(&options, &"capture".into(), &true.into()).ok();
        js_sys::Reflect::set(&options, &"passive".into(), &false.into()).ok();
        if let Ok(add_fn_val) = js_sys::Reflect::get(canvas_js, &"addEventListener".into()) {
            if let Ok(add_fn) = add_fn_val.dyn_into::<js_sys::Function>() {
                add_fn
                    .call3(canvas_js, &"contextmenu".into(), callback_js, &options)
                    .ok();
            }
        }
        // 同时在文档级别阻止冒泡，防止 body/document 的默认右键菜单。
        // 注意：doc_closure 也必须随闭包集合一起保留，否则函数返回后被 drop，
        // 后续 contextmenu 事件会触发已释放的 wasm-bindgen 闭包（"closure invoked
        // recursively or after being dropped"），导致事件循环中断。
        if let Some(document) = this.browser_window.document() {
            let guard = Rc::new(Cell::new(false));
            let doc_closure = Closure::<dyn Fn(JsValue)>::new(move |event: JsValue| {
                if guard.replace(true) {
                    return;
                }
                let event: web_sys::Event = event.unchecked_into();
                // 若右键目标在 DOM 覆盖层（data-gpui-dom-layer）内，不阻止默认行为，
                // 让浏览器显示原生右键菜单，使文本选择后能右键复制。
                let in_dom_layer = event
                    .target()
                    .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
                    .map(|el| {
                        el.has_attribute("data-gpui-dom-layer")
                            || el.closest("[data-gpui-dom-layer]").ok().flatten().is_some()
                    })
                    .unwrap_or(false);
                if !in_dom_layer {
                    event.prevent_default();
                }
                guard.set(false);
            });
            let doc_js: &JsValue = document.as_ref();
            let doc_callback_js: &JsValue = doc_closure.as_ref();
            let doc_options = js_sys::Object::new();
            js_sys::Reflect::set(&doc_options, &"capture".into(), &true.into()).ok();
            if let Ok(add_fn_val) = js_sys::Reflect::get(doc_js, &"addEventListener".into()) {
                if let Ok(add_fn) = add_fn_val.dyn_into::<js_sys::Function>() {
                    add_fn
                        .call3(doc_js, &"contextmenu".into(), doc_callback_js, &doc_options)
                        .ok();
                }
            }
            return vec![closure, doc_closure];
        }
        vec![closure]
    }

    fn register_dragover(self: &Rc<Self>) -> Closure<dyn Fn(JsValue)> {
        let this = Rc::clone(self);
        self.listen("dragover", move |event: JsValue| {
            let event: web_sys::DragEvent = event.unchecked_into();
            event.prevent_default();

            let mouse_event: &web_sys::MouseEvent = event.as_ref();
            let position = mouse_position_in_element(mouse_event);

            {
                let mut current_state = this.state.borrow_mut();
                current_state.mouse_position = position;
            }

            this.dispatch_input(PlatformInput::FileDrop(FileDropEvent::Pending { position }));
        })
    }

    fn register_drop(self: &Rc<Self>) -> Closure<dyn Fn(JsValue)> {
        let this = Rc::clone(self);
        self.listen("drop", move |event: JsValue| {
            let event: web_sys::DragEvent = event.unchecked_into();
            event.prevent_default();

            let mouse_event: &web_sys::MouseEvent = event.as_ref();
            let position = mouse_position_in_element(mouse_event);

            {
                let mut current_state = this.state.borrow_mut();
                current_state.mouse_position = position;
            }

            let paths = extract_file_paths_from_drag(&event);

            this.dispatch_input(PlatformInput::FileDrop(FileDropEvent::Entered {
                position,
                paths: ExternalPaths(paths),
            }));

            this.dispatch_input(PlatformInput::FileDrop(FileDropEvent::Submit { position }));
        })
    }

    fn register_dragleave(self: &Rc<Self>) -> Closure<dyn Fn(JsValue)> {
        let this = Rc::clone(self);
        self.listen("dragleave", move |_event: JsValue| {
            this.dispatch_input(PlatformInput::FileDrop(FileDropEvent::Exited));
        })
    }

    fn register_key_down(self: &Rc<Self>) -> Closure<dyn Fn(JsValue)> {
        let this = Rc::clone(self);
        self.listen_window("keydown", move |event: JsValue| {
            let event: web_sys::KeyboardEvent = event.unchecked_into();

            let modifiers = modifiers_from_keyboard_event(&event, this.is_mac);
            let capslock = capslock_from_keyboard_event(&event);

            {
                let mut current_state = this.state.borrow_mut();
                current_state.modifiers = modifiers;
                current_state.capslock = capslock;
            }

            this.dispatch_input(PlatformInput::ModifiersChanged(ModifiersChangedEvent {
                modifiers,
                capslock,
            }));

            let key = dom_key_to_gpui_key(&event);

            // IME 组字期间的按键（包括启动组字的第一次按键：Chrome 下 keyCode=229，
            // key 也可能是 "Process"）必须完全交给浏览器：对它们调用 preventDefault
            // 会让 compositionstart 无法触发，中文等输入法就完全打不进去；同时这些
            // 按键也不应作为普通字符/pending 序列派发给框架，否则会与 composition
            // 事件重复插入组字内容。
            let is_ime_key = this.is_composing.get()
                || event.is_composing()
                || event.key_code() == 229
                || key == "process";
            if is_ime_key || is_modifier_only_key(&key) {
                return;
            }

            // 输入框聚焦时 Ctrl/Cmd+A 要全选「输入框内容」，而不是像 canvas 时代那样
            // 让浏览器把整页文本选中。框架自己处理 SelectAll（更新内部选区，后续输入
            // 才会替换选中内容），浏览器原生选区则铺到输入框文本上以显示高亮。
            let select_all_in_input =
                (modifiers.control || modifiers.platform) && key == "a" && this.input_is_focused();

            // 函数键（F1-F12）留给浏览器处理（F12 开发者工具等）；
            // 其余 Ctrl/Meta 组合键（Ctrl+C 等）也留给浏览器原生处理，
            // 使 DOM 覆盖层上的文本选择后能正常复制。
            if select_all_in_input
                || (!is_function_key(&key) && !modifiers.control && !modifiers.platform)
            {
                event.prevent_default();
            }

            let is_held = event.repeat();
            let key_char = compute_key_char(&event, &key, &modifiers);

            let keystroke = Keystroke {
                modifiers,
                key,
                key_char: key_char.clone(),
            };

            let result = this.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                keystroke,
                is_held,
                prefer_character_input: false,
            }));

            if select_all_in_input {
                this.select_dom_input_text();
            }

            if let Some(result) = result {
                if !result.propagate {
                    return;
                }
            }

            if modifiers.is_subset_of(&Modifiers::shift()) {
                if let Some(text) = key_char {
                    this.with_input_handler(|handler| {
                        handler.replace_text_in_range(None, &text);
                    });
                }
            }
        })
    }

    fn register_key_up(self: &Rc<Self>) -> Closure<dyn Fn(JsValue)> {
        let this = Rc::clone(self);
        self.listen_window("keyup", move |event: JsValue| {
            let event: web_sys::KeyboardEvent = event.unchecked_into();

            let modifiers = modifiers_from_keyboard_event(&event, this.is_mac);
            let capslock = capslock_from_keyboard_event(&event);

            {
                let mut current_state = this.state.borrow_mut();
                current_state.modifiers = modifiers;
                current_state.capslock = capslock;
            }

            this.dispatch_input(PlatformInput::ModifiersChanged(ModifiersChangedEvent {
                modifiers,
                capslock,
            }));

            let key = dom_key_to_gpui_key(&event);

            // 与 keydown 一致：IME 组字按键不拦截、不派发，避免打断组字。
            if this.is_composing.get()
                || event.is_composing()
                || event.key_code() == 229
                || key == "process"
                || is_modifier_only_key(&key)
            {
                return;
            }

            // 函数键（F1-F12）留给浏览器处理（F12 开发者工具等）；
            // Ctrl/Meta 组合键（Ctrl+C / Ctrl+A 等）也留给浏览器原生处理，
            // 使 DOM 覆盖层上的文本选择后能正常复制/全选。
            if !is_function_key(&key) && !modifiers.control && !modifiers.platform {
                event.prevent_default();
            }

            let key_char = compute_key_char(&event, &key, &modifiers);

            let keystroke = Keystroke {
                modifiers,
                key,
                key_char,
            };

            this.dispatch_input(PlatformInput::KeyUp(KeyUpEvent { keystroke }));
        })
    }

    fn register_composition_start(self: &Rc<Self>) -> Closure<dyn Fn(JsValue)> {
        let this = Rc::clone(self);
        self.listen_input("compositionstart", move |_event: JsValue| {
            this.is_composing.set(true);
            this.sync_ime_position();
        })
    }

    fn register_composition_update(self: &Rc<Self>) -> Closure<dyn Fn(JsValue)> {
        let this = Rc::clone(self);
        self.listen_input("compositionupdate", move |event: JsValue| {
            let event: web_sys::CompositionEvent = event.unchecked_into();
            let data = event.data().unwrap_or_default();
            this.is_composing.set(true);
            this.sync_ime_position();
            this.with_input_handler(|handler| {
                handler.replace_and_mark_text_in_range(None, &data, None);
            });
        })
    }

    fn register_composition_end(self: &Rc<Self>) -> Closure<dyn Fn(JsValue)> {
        let this = Rc::clone(self);
        self.listen_input("compositionend", move |event: JsValue| {
            let event: web_sys::CompositionEvent = event.unchecked_into();
            let data = event.data().unwrap_or_default();
            this.is_composing.set(false);
            this.with_input_handler(|handler| {
                handler.replace_text_in_range(None, &data);
                handler.unmark_text();
            });
            this.input_element.set_value("");
        })
    }

    /// 处理粘贴：浏览器会把 `paste` 事件派发到当前聚焦的元素（即隐藏的 IME 输入框）。
    ///
    /// Web 平台的 `cx.read_from_clipboard` 尚未实现（恒返回 `None`），原生的 cmd/ctrl-v
    /// 走 `Paste` 动作读取剪贴板会落空，因此这里直接从 `ClipboardEvent` 取出文本并
    /// 写入当前聚焦的编辑器，使纯 DOM 模式也能粘贴。
    fn register_paste(self: &Rc<Self>) -> Closure<dyn Fn(JsValue)> {
        let this = Rc::clone(self);
        self.listen_input("paste", move |event: JsValue| {
            let event: web_sys::ClipboardEvent = event.unchecked_into();
            event.prevent_default();
            let text = event
                .clipboard_data()
                .and_then(|data| data.get_data("text/plain").ok())
                .unwrap_or_default();
            if !text.is_empty() {
                this.with_input_handler(|handler| {
                    handler.replace_text_in_range(None, &text);
                });
            }
        })
    }

    fn register_focus(self: &Rc<Self>) -> Closure<dyn Fn(JsValue)> {
        let this = Rc::clone(self);
        self.listen_input("focus", move |_event: JsValue| {
            {
                let mut state = this.state.borrow_mut();
                state.is_active = true;
            }
            // 取出回调后释放借用再调用，避免 rgpui 回调内部再次借用 callbacks 时重借。
            let callback = this.callbacks.borrow_mut().active_status_change.take();
            if let Some(mut callback) = callback {
                callback(true);
                this.callbacks.borrow_mut().active_status_change = Some(callback);
            }
        })
    }

    fn register_blur(self: &Rc<Self>) -> Closure<dyn Fn(JsValue)> {
        let this = Rc::clone(self);
        self.listen_input("blur", move |_event: JsValue| {
            {
                let mut state = this.state.borrow_mut();
                state.is_active = false;
            }
            // 取出回调后释放借用再调用，避免 rgpui 回调内部再次借用 callbacks 时重借。
            let callback = this.callbacks.borrow_mut().active_status_change.take();
            if let Some(mut callback) = callback {
                callback(false);
                this.callbacks.borrow_mut().active_status_change = Some(callback);
            }
        })
    }

    fn register_pointer_enter(self: &Rc<Self>) -> Closure<dyn Fn(JsValue)> {
        let this = Rc::clone(self);
        self.listen("pointerenter", move |_event: JsValue| {
            {
                let mut state = this.state.borrow_mut();
                state.is_hovered = true;
            }
            // 取出回调后释放借用再调用，避免 rgpui 回调内部再次借用 callbacks 时重借。
            let callback = this.callbacks.borrow_mut().hover_status_change.take();
            if let Some(mut callback) = callback {
                callback(true);
                this.callbacks.borrow_mut().hover_status_change = Some(callback);
            }
        })
    }

    fn register_pointer_leave_hover(self: &Rc<Self>) -> Closure<dyn Fn(JsValue)> {
        let this = Rc::clone(self);
        self.listen("pointerleave", move |_event: JsValue| {
            {
                let mut state = this.state.borrow_mut();
                state.is_hovered = false;
            }
            // 取出回调后释放借用再调用，避免 rgpui 回调内部再次借用 callbacks 时重借。
            let callback = this.callbacks.borrow_mut().hover_status_change.take();
            if let Some(mut callback) = callback {
                callback(false);
                this.callbacks.borrow_mut().hover_status_change = Some(callback);
            }
        })
    }
}

fn dom_key_to_gpui_key(event: &web_sys::KeyboardEvent) -> String {
    let key = event.key();
    match key.as_str() {
        "Enter" => "enter".to_string(),
        "Backspace" => "backspace".to_string(),
        "Tab" => "tab".to_string(),
        "Escape" => "escape".to_string(),
        "Delete" => "delete".to_string(),
        " " => "space".to_string(),
        "ArrowLeft" => "left".to_string(),
        "ArrowRight" => "right".to_string(),
        "ArrowUp" => "up".to_string(),
        "ArrowDown" => "down".to_string(),
        "Home" => "home".to_string(),
        "End" => "end".to_string(),
        "PageUp" => "pageup".to_string(),
        "PageDown" => "pagedown".to_string(),
        "Insert" => "insert".to_string(),
        "Control" => "control".to_string(),
        "Alt" => "alt".to_string(),
        "Shift" => "shift".to_string(),
        "Meta" => "platform".to_string(),
        "CapsLock" => "capslock".to_string(),
        other => {
            if let Some(rest) = other.strip_prefix('F') {
                if let Ok(number) = rest.parse::<u8>() {
                    if (1..=35).contains(&number) {
                        return format!("f{number}");
                    }
                }
            }
            other.to_lowercase()
        }
    }
}

/// 事件目标（或其祖先）是否位于 DOM 输入框内。
fn event_target_is_input(event: &web_sys::Event) -> bool {
    event
        .target()
        .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        .and_then(|el| el.closest("[data-gpui-input]").ok().flatten())
        .is_some()
}

/// 读出输入框内浏览器原生选区的 UTF-16 偏移（相对输入框显示文本）。
///
/// 端点可能落在文本节点之外的容器/边框上（例如从文字右侧空白处起拖），这类端点
/// 折算成文本首/尾，避免把整段选区丢掉。
fn dom_input_selection_utf16() -> Option<(usize, usize)> {
    let document = web_sys::window()?.document()?;
    let selection = document.get_selection().ok()??;
    if selection.is_collapsed() {
        return None;
    }
    let host = document.query_selector("[data-gpui-input]").ok()??;
    let text_node = host.first_element_child()?.first_child()?;
    let total = text_node
        .text_content()
        .map(|text| text.encode_utf16().count())
        .unwrap_or(0);
    let offset_of = |node: Option<web_sys::Node>, offset: u32, fallback: usize| match node {
        Some(node) if node.is_same_node(Some(&text_node)) => (offset as usize).min(total),
        _ => fallback,
    };
    let anchor = offset_of(selection.anchor_node(), selection.anchor_offset(), 0);
    let focus = offset_of(selection.focus_node(), selection.focus_offset(), total);
    Some((anchor.min(focus), anchor.max(focus)))
}

fn dom_mouse_button_to_gpui(button: i16) -> MouseButton {
    match button {
        0 => MouseButton::Left,
        1 => MouseButton::Middle,
        2 => MouseButton::Right,
        3 => MouseButton::Navigate(NavigationDirection::Back),
        4 => MouseButton::Navigate(NavigationDirection::Forward),
        _ => MouseButton::Left,
    }
}

fn modifiers_from_keyboard_event(event: &web_sys::KeyboardEvent, _is_mac: bool) -> Modifiers {
    Modifiers {
        control: event.ctrl_key(),
        alt: event.alt_key(),
        shift: event.shift_key(),
        platform: event.meta_key(),
        function: false,
    }
}

fn modifiers_from_mouse_event(event: &web_sys::PointerEvent, _is_mac: bool) -> Modifiers {
    let mouse_event: &web_sys::MouseEvent = event.as_ref();
    Modifiers {
        control: mouse_event.ctrl_key(),
        alt: mouse_event.alt_key(),
        shift: mouse_event.shift_key(),
        platform: mouse_event.meta_key(),
        function: false,
    }
}

fn modifiers_from_wheel_event(event: &web_sys::MouseEvent, _is_mac: bool) -> Modifiers {
    Modifiers {
        control: event.ctrl_key(),
        alt: event.alt_key(),
        shift: event.shift_key(),
        platform: event.meta_key(),
        function: false,
    }
}

fn capslock_from_keyboard_event(event: &web_sys::KeyboardEvent) -> Capslock {
    Capslock {
        on: event.get_modifier_state("CapsLock"),
    }
}

pub(crate) fn is_mac_platform(browser_window: &web_sys::Window) -> bool {
    let navigator = browser_window.navigator();

    #[allow(deprecated)]
    // navigator.platform() 已弃用，但 navigator.userAgentData 尚未广泛可用
    if let Ok(platform) = navigator.platform() {
        if platform.contains("Mac") {
            return true;
        }
    }

    if let Ok(user_agent) = navigator.user_agent() {
        return user_agent.contains("Mac");
    }

    false
}

fn is_modifier_only_key(key: &str) -> bool {
    matches!(
        key,
        "control" | "alt" | "shift" | "platform" | "capslock" | "compose" | "process"
    )
}

/// 检查是否为函数键（F1-F12），这些键应留给浏览器默认行为
fn is_function_key(key: &str) -> bool {
    if let Some(rest) = key.strip_prefix('f') {
        if let Ok(number) = rest.parse::<u8>() {
            return (1..=12).contains(&number);
        }
    }
    false
}

fn compute_key_char(
    event: &web_sys::KeyboardEvent,
    gpui_key: &str,
    modifiers: &Modifiers,
) -> Option<String> {
    if modifiers.platform || modifiers.control {
        return None;
    }

    if is_modifier_only_key(gpui_key) {
        return None;
    }

    if gpui_key == "space" {
        return Some(" ".to_string());
    }

    let raw_key = event.key();

    if raw_key.len() == 1 {
        return Some(raw_key);
    }

    None
}

fn pointer_position_in_element(event: &web_sys::PointerEvent) -> Point<Pixels> {
    let mouse_event: &web_sys::MouseEvent = event.as_ref();
    mouse_position_in_element(mouse_event)
}

/// 从 DOM 事件计算窗口内坐标（相对 canvas 位置）。
///
/// 委托事件的 `offset_x/offset_y` 是相对点击目标元素（DOM 覆盖层节点）的，
/// 不能直接用作 canvas 命中坐标，故改用 client 坐标减去 canvas 的边界矩形。
fn mouse_position_from_event(
    event: &web_sys::MouseEvent,
    canvas: &web_sys::HtmlCanvasElement,
) -> Point<Pixels> {
    let rect = canvas.get_bounding_client_rect();
    point(
        px(event.client_x() as f32 - rect.left() as f32),
        px(event.client_y() as f32 - rect.top() as f32),
    )
}

fn mouse_position_in_element(event: &web_sys::MouseEvent) -> Point<Pixels> {
    // offset_x/offset_y give position relative to the target element's padding edge
    point(px(event.offset_x() as f32), px(event.offset_y() as f32))
}

fn extract_file_paths_from_drag(
    event: &web_sys::DragEvent,
) -> smallvec::SmallVec<[std::path::PathBuf; 2]> {
    let mut paths = smallvec![];
    let Some(data_transfer) = event.data_transfer() else {
        return paths;
    };
    let file_list = data_transfer.files();
    let Some(files) = file_list else {
        return paths;
    };
    for index in 0..files.length() {
        if let Some(file) = files.get(index) {
            paths.push(std::path::PathBuf::from(file.name()));
        }
    }
    paths
}
