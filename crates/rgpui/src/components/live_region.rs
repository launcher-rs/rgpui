//! 无障碍实时区域。
//!
//! 用于把「保存成功」「网络断开」这类没有用户操作伴随的状态变化读给辅助技术。
//! 区域节点 ID 稳定，消息变化原地更新；礼貌模式用 `Status`/`Polite`，
//! 紧急模式用 `Alert`/`Assertive`（会打断当前朗读，仅用于真正的紧急消息）。
//!
//! 默认视觉隐藏（1×1 透明节点），仍进入无障碍树；需要可见提示时调用
//! [`LiveRegion::visible`]。状态由 [`LiveRegionState`] 持有，宿主通过
//! [`LiveRegionState::announce`] 更新。

use crate::{prelude::*, *};
use std::sync::atomic::{AtomicU64, Ordering};

static LIVE_REGION_ID: AtomicU64 = AtomicU64::new(0);

/// 播报紧急程度。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LiveRegionMode {
    /// 不打断当前朗读（默认）。
    #[default]
    Polite,
    /// 立即打断当前朗读；仅用于错误、危险等紧急消息。
    Assertive,
}

/// 实时区域状态实体。
pub struct LiveRegionState {
    instance: u64,
    message: SharedString,
    mode: LiveRegionMode,
    revision: usize,
}

impl LiveRegionState {
    /// 创建空的礼貌实时区域。
    pub fn new() -> Self {
        Self {
            instance: LIVE_REGION_ID.fetch_add(1, Ordering::Relaxed),
            message: SharedString::default(),
            mode: LiveRegionMode::default(),
            revision: 0,
        }
    }

    /// 播报新消息。相同文本也递增 revision，方便宿主判断「又一次播报」。
    pub fn announce(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.message = message.into();
        self.revision = self.revision.wrapping_add(1);
        cx.notify();
    }

    /// 切换紧急程度；角色与 `aria-live` 会随之更新。
    pub fn set_mode(&mut self, mode: LiveRegionMode, cx: &mut Context<Self>) {
        if self.mode != mode {
            self.mode = mode;
            cx.notify();
        }
    }

    /// 清空消息（不移除区域节点，避免辅助技术丢失后续播报）。
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.message = SharedString::default();
        self.revision = self.revision.wrapping_add(1);
        cx.notify();
    }

    /// 当前消息。
    pub fn message(&self) -> &SharedString {
        &self.message
    }

    /// 当前紧急程度。
    pub fn mode(&self) -> LiveRegionMode {
        self.mode
    }

    /// 播报序号（每次 `announce` / `clear` 递增）。
    pub fn revision(&self) -> usize {
        self.revision
    }

    /// 区域的元素 ID，供宿主定位或测试。
    pub fn element_id(&self) -> ElementId {
        ElementId::Name(format!("live-region-{}", self.instance).into())
    }
}

impl Default for LiveRegionState {
    fn default() -> Self {
        Self::new()
    }
}

/// 实时区域视图（挂载一个 [`LiveRegionState`]）。
#[derive(IntoElement)]
pub struct LiveRegion {
    state: Entity<LiveRegionState>,
    visible: bool,
}

impl LiveRegion {
    /// 挂载给定状态实体。
    pub fn new(state: Entity<LiveRegionState>) -> Self {
        Self {
            state,
            visible: false,
        }
    }

    /// 是否把播报文本同时显示出来（默认隐藏，只进无障碍树）。
    pub fn visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }
}

impl RenderOnce for LiveRegion {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = self.state.read(cx);
        let assertive = state.mode() == LiveRegionMode::Assertive;
        let message = state.message().clone();
        let id = state.element_id();
        let selector = match &id {
            ElementId::Name(name) => name.to_string(),
            _ => "live-region".to_string(),
        };

        div()
            .id(id)
            .debug_selector(move || selector)
            .role(if assertive { Role::Alert } else { Role::Status })
            .aria_live(if assertive {
                accesskit::Live::Assertive
            } else {
                accesskit::Live::Polite
            })
            .aria_label(message.clone())
            .when(!self.visible, |this| {
                // 视觉隐藏但保留在无障碍树：不要用 display:none 或移除节点。
                this.absolute().w(px(1.)).h(px(1.)).opacity(0.)
            })
            .child(div().child(message))
    }
}

#[cfg(test)]
mod tests {
    // 不能 `use super::*`：本模块的 glob 会把 `crate::test` 带进来遮蔽内置 `#[test]`。
    use super::{LiveRegion, LiveRegionMode, LiveRegionState};
    use crate::{
        AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, TestAppContext,
        Window, div,
    };
    use serde_json::Value;

    struct Host {
        region: Entity<LiveRegionState>,
    }

    impl Render for Host {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().child(LiveRegion::new(self.region.clone()))
        }
    }

    fn setup(cx: &mut TestAppContext) -> (Entity<LiveRegionState>, &mut crate::VisualTestContext) {
        cx.update(crate::theme::init);
        let region = cx.update(|cx| cx.new(|_| LiveRegionState::new()));
        let probe = region.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Host { region: probe });
        (region, cx)
    }

    fn a11y_nodes(cx: &mut crate::VisualTestContext) -> Vec<Value> {
        cx.update(|window, cx| {
            window.force_a11y_active_for_test();
            let _ = window.draw(cx);
        });
        let json = cx
            .update(|window, _| window.debug_a11y_tree_json())
            .expect("无障碍树未捕获");
        let tree: Value = serde_json::from_str(&json).expect("树 JSON 必可解析");
        tree["nodes"]
            .as_object()
            .expect("nodes 必为对象")
            .values()
            .cloned()
            .collect()
    }

    #[rgpui::test]
    fn polite_announcement_is_a_status_live_region(cx: &mut TestAppContext) {
        let (region, cx) = setup(cx);
        region.update(cx, |state, cx| state.announce("已保存", cx));

        let nodes = a11y_nodes(cx);
        let node = nodes
            .iter()
            .find(|node| node["aria"]["role"] == "Status")
            .expect("礼貌播报必须以 Status 角色出现在无障碍树里");
        assert_eq!(node["aria"]["live"], "Polite");
        assert_eq!(node["aria"]["label"], "已保存");
        assert_eq!(region.read_with(cx, |state, _| state.revision()), 1);
    }

    #[rgpui::test]
    fn assertive_announcement_replaces_role_and_label(cx: &mut TestAppContext) {
        let (region, cx) = setup(cx);
        region.update(cx, |state, cx| {
            state.announce("已保存", cx);
            state.set_mode(LiveRegionMode::Assertive, cx);
            state.announce("网络断开", cx);
        });

        let nodes = a11y_nodes(cx);
        let node = nodes
            .iter()
            .find(|node| node["aria"]["role"] == "Alert")
            .expect("紧急播报必须以 Alert 角色出现在无障碍树里");
        assert_eq!(node["aria"]["live"], "Assertive");
        assert_eq!(node["aria"]["label"], "网络断开");
        assert!(
            !nodes.iter().any(|node| node["aria"]["role"] == "Status"),
            "模式切换后不应再留下旧的 Status 节点"
        );
    }
}
