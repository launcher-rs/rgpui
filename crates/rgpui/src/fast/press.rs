//! 按下与释放不必重绘整个窗口。
//!
//! 带 click 监听的元素被按下/释放、以及带 id 元素的按下态变化时，历史实现调用
//! `window.refresh()`。`refresh()` 会置 `refreshing` 旗，令本帧**所有** view 跳过
//! retained 复用而整窗重建（见 `view.rs` 的复用门）：窗口里任意位置点一下，都会
//! 把每个 view 重建两遍（按下、释放各一次）。
//!
//! 本模块把全窗重绘换成局部失效：
//!
//! - 按下态只通过 `active` / `group_active` 样式呈现，因此只有带这些样式的元素
//!   在按下态变化时需要重绘，且只重绘它所在的 view（[`ActiveRedraw`]）。`cx.notify`
//!   会把该 view 及其祖先标记为脏，其余 view 照常走 retained 复用。
//! - 按住期间鼠标移动会把 hover 报成 false；原先靠释放后的那次重绘恢复，
//!   现在由释放捕获阶段的监听显式通知 hover listener（[`resync_hover_on_release`]）。

use std::{cell::RefCell, rc::Rc};

use crate::{App, DispatchPhase, EntityId, Hitbox, MouseDownEvent, MouseUpEvent, Window};

/// 按下态变化时要重绘的目标：带 `active` 样式元素的 view，或不重绘。
#[derive(Clone, Copy)]
pub(crate) struct ActiveRedraw(Option<EntityId>);

impl ActiveRedraw {
    /// 记录 `has_active_style` 元素的当前 view；无 active 样式时不重绘任何东西。
    pub(crate) fn new(has_active_style: bool, window: &Window) -> Self {
        Self(has_active_style.then(|| window.current_view()))
    }

    /// 只重绘按下态元素的 view（及其脏祖先链），不打扰窗口内其他 view。
    pub(crate) fn redraw(this: &Self, cx: &mut App) {
        if let Some(view) = this.0 {
            cx.notify(view);
        }
    }
}

/// 释放时（pending press 已清空）告诉 hover listener 指针是否仍悬停在元素上。
///
/// 必须在 click listener 的捕获监听之后注册：捕获阶段先清空 pending press，
/// 这里再读到 `None`，才确认这是一次真正的释放而非取消。传入的 `update_hover`
/// 自带「状态未变则不回调」的守卫，因此无 press 的普通 MouseUp 也幂等。
pub(crate) fn resync_hover_on_release(
    window: &mut Window,
    pending_mouse_down: &Rc<RefCell<Option<MouseDownEvent>>>,
    hitbox: &Hitbox,
    update_hover: impl Fn(bool, &mut Window, &mut App) + 'static,
) {
    let pending_mouse_down = pending_mouse_down.clone();
    let hitbox = hitbox.clone();
    window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
        if phase == DispatchPhase::Capture && pending_mouse_down.borrow().is_none() {
            let is_hovered = !cx.has_active_drag() && hitbox.is_hovered(window);
            update_hover(is_hovered, window, cx);
        }
    });
}
