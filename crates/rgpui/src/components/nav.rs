//! 导航目标共享模型。
//!
//! 底部导航、侧边 rail、抽屉导航和 `Sidebar` 都消费同一个 `NavDestination`，
//! 应用只维护一份目的地列表，平台切换时只换呈现，不复制状态。

use crate::{IconName, SharedString};

/// 一个可导航的目的地。
#[derive(Clone)]
pub struct NavDestination {
    /// 稳定标识，切换选中的依据。
    pub id: SharedString,
    /// 图标。
    pub icon: IconName,
    /// 文本标签。
    pub label: SharedString,
    /// 可选角标文本。
    pub badge: Option<SharedString>,
    /// 是否可点击。
    pub enabled: bool,
}

impl NavDestination {
    /// 创建导航目的地，默认可点击且无角标。
    #[must_use]
    pub fn new(
        id: impl Into<SharedString>,
        icon: IconName,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            icon,
            label: label.into(),
            badge: None,
            enabled: true,
        }
    }

    /// 设置角标文本。
    #[must_use]
    pub fn badge(mut self, badge: impl Into<SharedString>) -> Self {
        self.badge = Some(badge.into());
        self
    }

    /// 设置是否可点击。
    #[must_use]
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_destination_is_enabled_without_badge() {
        let destination = NavDestination::new("home", IconName::Check, "首页");
        assert!(destination.enabled);
        assert!(destination.badge.is_none());
        assert_eq!(destination.id.as_ref(), "home");
        assert_eq!(destination.label.as_ref(), "首页");
    }

    #[test]
    fn builders_apply_badge_and_enabled() {
        let destination = NavDestination::new("mail", IconName::Info, "邮件")
            .badge("3")
            .enabled(false);
        assert!(!destination.enabled);
        assert_eq!(
            destination
                .badge
                .as_ref()
                .map_or("", |badge| badge.as_ref()),
            "3"
        );
    }
}
