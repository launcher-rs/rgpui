//! 点击不应走全窗重绘路径的回归（C7）。
//!
//! 历史实现在按下/释放时调用 `window.refresh()`，它会置 `refreshing` 旗，
//! 令本帧所有 view 跳过 retained 复用（`view.rs` 的复用门）。新实现改用
//! `cx.notify(view)` 做局部失效，点击路径不再置该旗。这里直接断言这一点——
//! 比 view 重建计数更精确、不依赖 retained 统计口径。

use crate::{
    AnyWindowHandle, AppContext, Context, Entity, InputEvent, IntoElement, ParentElement, Render,
    TestAppContext, Window, div, point, prelude::*, px,
};

/// 叶子视图：一个可点击块，带可选 active 样式。
struct Leaf {
    id: &'static str,
    clicks: std::rc::Rc<std::cell::Cell<usize>>,
    active: bool,
}

impl Render for Leaf {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let clicks = self.clicks.clone();
        let mut el = div()
            .id(self.id)
            .size(px(20.))
            .on_click(move |_, _, _| clicks.set(clicks.get() + 1));
        if self.active {
            el = el.active(|style| style.bg(crate::red()));
        }
        el
    }
}

/// 根视图：一行 12 个独立子 view。
struct Root {
    leaves: Vec<Entity<Leaf>>,
}

impl Render for Root {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .size_full()
            .children(self.leaves.iter().cloned())
    }
}

fn build(
    cx: &mut TestAppContext,
    active: bool,
) -> (AnyWindowHandle, std::rc::Rc<std::cell::Cell<usize>>) {
    const N: usize = 12;
    let clicks = std::rc::Rc::new(std::cell::Cell::new(0));
    let window = cx.add_window({
        let clicks = clicks.clone();
        move |_, cx| {
            let leaves = (0..N)
                .map(|i| {
                    cx.new(|_| Leaf {
                        id: Box::leak(format!("leaf-{i}").into_boxed_str()),
                        clicks: clicks.clone(),
                        active,
                    })
                })
                .collect();
            Root { leaves }
        }
    });
    (window.into(), clicks)
}

fn draw(cx: &mut TestAppContext, window: AnyWindowHandle) {
    cx.update_window(window, |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();
}

/// 分发一次点击（move → down → up），返回点击路径是否置了 `refreshing`。
///
/// 必须在这次 `update_window` 闭包内读取：`refreshing` 会被随后的 effect drain
/// （可能触发一次 draw）清掉，闭包外读到的是已复位的值。
fn click(cx: &mut TestAppContext, window: AnyWindowHandle) -> bool {
    let pos = point(px(10.), px(10.));
    cx.update_window(window, |_, window, cx| {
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
    .unwrap()
}

#[rgpui::test]
fn a_click_does_not_set_the_full_window_refresh_flag(cx: &mut TestAppContext) {
    let (window, clicks) = build(cx, false);
    draw(cx, window);
    draw(cx, window);

    let clicked_sets_refreshing = click(cx, window);
    assert_eq!(clicks.get(), 1, "点击回调应触发一次");
    assert!(
        !clicked_sets_refreshing,
        "点击不应置 refreshing 旗（旧实现会因 refresh() 置位而全窗重建）"
    );
}

#[rgpui::test]
fn clicking_an_active_styled_leaf_does_not_set_refresh_flag(cx: &mut TestAppContext) {
    let (window, clicks) = build(cx, true);
    draw(cx, window);
    draw(cx, window);

    let clicked_sets_refreshing = click(cx, window);
    assert_eq!(clicks.get(), 1, "点击回调应触发一次");
    assert!(
        !clicked_sets_refreshing,
        "带 active 样式的点击应走局部 notify，不置全窗 refreshing 旗"
    );
}
