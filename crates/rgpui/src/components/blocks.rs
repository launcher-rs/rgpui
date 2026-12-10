//! 区块组合（blocks）。
//!
//! 页面级可复用区块，只负责排版与语义，不引入新的交互模型：
//! [`PageHeader`] 页头（标题 + 说明 + 右侧动作区）、[`FeatureGrid`] 特性网格、
//! [`Callout`] 行内提示条。

use crate::{prelude::*, *};

/// 页头。
#[derive(IntoElement)]
pub struct PageHeader {
    id: SharedString,
    title: SharedString,
    description: Option<SharedString>,
    actions: Vec<AnyElement>,
    level: usize,
    style: StyleRefinement,
}

impl PageHeader {
    /// 创建页头，标题按二级标题暴露给无障碍。
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            description: None,
            actions: Vec::new(),
            level: 2,
            style: StyleRefinement::default(),
        }
    }

    /// 设置标题下方的说明。
    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// 追加一个右侧动作（按钮、下拉等）。
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }

    /// 设置标题层级（`aria_level`，默认 2）。
    pub fn level(mut self, level: usize) -> Self {
        self.level = level;
        self
    }
}

impl Styled for PageHeader {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for PageHeader {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let foreground = theme.tokens.foreground.color;
        let muted = theme.tokens.muted_foreground.color;
        let selector = format!("page-header-{}", self.id);
        let debug_selector = selector.clone();
        let title_selector = format!("page-header-{}-title", self.id);
        let title_debug_selector = title_selector.clone();
        let heading_selector = format!("page-header-{}-heading", self.id);
        let heading_label = self.title.clone();
        let level = self.level;

        h_flex()
            .id(SharedString::from(selector))
            .debug_selector(move || debug_selector)
            .role(accesskit::Role::Group)
            .aria_label(self.title.clone())
            .when_some(self.description.clone(), |this, description| {
                this.aria_description(description)
            })
            .w_full()
            .items_start()
            .justify_between()
            .gap(px(16.))
            .child(
                v_flex()
                    .id(SharedString::from(title_selector))
                    .debug_selector(move || title_debug_selector)
                    .flex_1()
                    .min_w(px(0.))
                    .gap(px(4.))
                    .child(
                        div()
                            .id(SharedString::from(heading_selector))
                            .role(Role::Heading)
                            .aria_label(heading_label)
                            .aria_level(level)
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(foreground)
                            .child(self.title),
                    )
                    .when_some(self.description, |this, description| {
                        this.child(div().text_sm().text_color(muted).child(description))
                    }),
            )
            .when(!self.actions.is_empty(), |this| {
                this.child(h_flex().flex_shrink_0().gap(px(8.)).children(self.actions))
            })
            .map(|mut this| {
                this.style().refine(&self.style);
                this
            })
    }
}

/// 网格里的一个特性项。
#[derive(IntoElement)]
pub struct FeatureItem {
    id: SharedString,
    title: SharedString,
    description: Option<SharedString>,
    icon: Option<IconName>,
    style: StyleRefinement,
}

impl FeatureItem {
    /// 创建特性项。
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            description: None,
            icon: None,
            style: StyleRefinement::default(),
        }
    }

    /// 设置说明。
    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// 设置图标。
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }
}

impl Styled for FeatureItem {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for FeatureItem {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let foreground = theme.tokens.foreground.color;
        let muted = theme.tokens.muted_foreground.color;
        let border = theme.tokens.border.color;
        let selector = format!("feature-item-{}", self.id);
        let debug_selector = selector.clone();

        v_flex()
            .id(SharedString::from(selector))
            .debug_selector(move || debug_selector)
            .role(accesskit::Role::Group)
            .aria_label(self.title.clone())
            .when_some(self.description.clone(), |this, description| {
                this.aria_description(description)
            })
            .gap(px(6.))
            .p(px(12.))
            .border_1()
            .border_color(border)
            .rounded(px(8.))
            .child(
                h_flex()
                    .gap(px(8.))
                    .items_center()
                    .when_some(self.icon, |this, icon| {
                        this.child(Icon::new(icon).with_size(px(18.)).text_color(muted))
                    })
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(foreground)
                            .child(self.title),
                    ),
            )
            .when_some(self.description, |this, description| {
                this.child(div().text_xs().text_color(muted).child(description))
            })
            .map(|mut this| {
                this.style().refine(&self.style);
                this
            })
    }
}

/// 特性网格。
#[derive(IntoElement)]
pub struct FeatureGrid {
    id: SharedString,
    items: Vec<AnyElement>,
    columns: usize,
    gap: Pixels,
    style: StyleRefinement,
}

impl FeatureGrid {
    /// 创建特性网格：默认两列、间距 12px。
    pub fn new(id: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            items: Vec::new(),
            columns: 2,
            gap: px(12.),
            style: StyleRefinement::default(),
        }
    }

    /// 追加一项。
    pub fn item(mut self, item: impl IntoElement) -> Self {
        self.items.push(item.into_any_element());
        self
    }

    /// 设置列数（至少 1 列）。
    pub fn columns(mut self, columns: usize) -> Self {
        self.columns = columns.max(1);
        self
    }

    /// 设置间距。
    pub fn gap(mut self, gap: Pixels) -> Self {
        self.gap = gap;
        self
    }
}

impl Styled for FeatureGrid {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for FeatureGrid {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let selector = format!("feature-grid-{}", self.id);
        let debug_selector = selector.clone();

        div()
            .id(SharedString::from(selector))
            .debug_selector(move || debug_selector)
            .role(accesskit::Role::List)
            .grid()
            .grid_cols(self.columns as u16)
            .gap(self.gap)
            .w_full()
            .children(self.items)
            .map(|mut this| {
                this.style().refine(&self.style);
                this
            })
    }
}

/// 提示条的语义级别。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CalloutSeverity {
    /// 普通提示。
    #[default]
    Info,
    /// 成功。
    Success,
    /// 警告。
    Warning,
    /// 错误。
    Danger,
}

impl CalloutSeverity {
    fn label(self) -> &'static str {
        match self {
            Self::Info => "提示",
            Self::Success => "成功",
            Self::Warning => "警告",
            Self::Danger => "错误",
        }
    }
}

/// 行内提示条。
#[derive(IntoElement)]
pub struct Callout {
    id: SharedString,
    severity: CalloutSeverity,
    title: Option<SharedString>,
    body: SharedString,
    action: Option<AnyElement>,
    announce: bool,
    style: StyleRefinement,
}

impl Callout {
    /// 创建提示条。
    pub fn new(id: impl Into<SharedString>, body: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            severity: CalloutSeverity::default(),
            title: None,
            body: body.into(),
            action: None,
            announce: false,
            style: StyleRefinement::default(),
        }
    }

    /// 设置级别。
    pub fn severity(mut self, severity: CalloutSeverity) -> Self {
        self.severity = severity;
        self
    }

    /// 设置标题（不设时用级别名作为无障碍标签）。
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// 追加右侧动作。
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.action = Some(action.into_any_element());
        self
    }

    /// 出现/内容变化时是否让屏幕阅读器播报（默认不播报，静态说明不该打断阅读）。
    pub fn announce(mut self, announce: bool) -> Self {
        self.announce = announce;
        self
    }
}

impl Styled for Callout {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Callout {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let foreground = theme.tokens.foreground.color;
        let muted = theme.tokens.muted_foreground.color;
        let accent = match self.severity {
            CalloutSeverity::Info => theme.tokens.primary.color,
            CalloutSeverity::Success => theme.tokens.success.color,
            CalloutSeverity::Warning => theme.tokens.warning.color,
            CalloutSeverity::Danger => theme.tokens.danger.color,
        };
        let selector = format!("callout-{}", self.id);
        let debug_selector = selector.clone();
        let body_selector = format!("callout-{}-body", self.id);
        let body_debug_selector = body_selector.clone();
        let label = self
            .title
            .clone()
            .unwrap_or_else(|| SharedString::from(self.severity.label()));
        let assertive = self.severity == CalloutSeverity::Danger;
        let announce = self.announce;

        h_flex()
            .id(SharedString::from(selector))
            .debug_selector(move || debug_selector)
            .role(accesskit::Role::Group)
            .aria_label(label)
            .aria_description(self.body.clone())
            .when(announce, |this| {
                this.aria_live(if assertive {
                    accesskit::Live::Assertive
                } else {
                    accesskit::Live::Polite
                })
            })
            .w_full()
            .items_start()
            .gap(px(10.))
            .p(px(10.))
            .rounded(px(6.))
            .bg(accent.opacity(0.12))
            .border_l(px(3.))
            .border_color(accent)
            .child(
                v_flex()
                    .flex_1()
                    .min_w(px(0.))
                    .gap(px(2.))
                    .when_some(self.title, |this, title| {
                        this.child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(foreground)
                                .child(title),
                        )
                    })
                    .child(
                        div()
                            .id(SharedString::from(body_selector))
                            .debug_selector(move || body_debug_selector)
                            .text_xs()
                            .text_color(muted)
                            .child(self.body),
                    ),
            )
            .when_some(self.action, |this, action| {
                this.child(div().flex_shrink_0().child(action))
            })
            .map(|mut this| {
                this.style().refine(&self.style);
                this
            })
    }
}

#[cfg(test)]
mod tests {
    // 不能 `use super::*`：本模块的 glob 会把 `crate::test` 带进来遮蔽内置 `#[test]`。
    use super::{Callout, CalloutSeverity, FeatureGrid, FeatureItem, PageHeader};
    use crate::{
        Context, InteractiveElement as _, IntoElement, ParentElement as _, Render, Styled as _,
        TestAppContext, VisualTestContext, Window, div, px,
    };
    use serde_json::Value;

    struct Host {
        announce: bool,
    }

    impl Render for Host {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .flex_col()
                .w(px(600.))
                .gap(px(12.))
                .child(
                    PageHeader::new("main", "会话")
                        .description("管理当前设备上的会话")
                        .action(
                            div()
                                .id("hdr-action")
                                .debug_selector(|| "hdr-action".to_string())
                                .child("新建"),
                        ),
                )
                .child(
                    FeatureGrid::new("features")
                        .columns(2)
                        .item(FeatureItem::new("a", "同步").description("多端一致"))
                        .item(FeatureItem::new("b", "加密").description("端到端"))
                        .item(FeatureItem::new("c", "离线").description("本地缓存")),
                )
                .child(
                    Callout::new("notice", "配置会在下次启动生效")
                        .severity(CalloutSeverity::Danger)
                        .title("需要重启")
                        .announce(self.announce),
                )
        }
    }

    fn setup(cx: &mut TestAppContext, announce: bool) -> &mut VisualTestContext {
        cx.update(crate::theme::init);
        let (_, cx) = cx.add_window_view(move |_, _| Host { announce });
        cx
    }

    /// 只放一个无标题提示条，用来验证标签回退。
    struct PlainHost;

    impl Render for PlainHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(400.))
                .child(Callout::new("plain", "没有标题").severity(CalloutSeverity::Warning))
        }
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

    fn find<'a>(tree: &'a Value, label: &str) -> &'a Value {
        tree["nodes"]
            .as_object()
            .expect("nodes 必为对象")
            .values()
            .find(|node| node["aria"]["label"] == label)
            .unwrap_or_else(|| panic!("无障碍树里找不到标签为 {label} 的节点"))
    }

    #[rgpui::test]
    fn page_header_exposes_a_heading_and_description(cx: &mut TestAppContext) {
        let cx = setup(cx, false);
        let tree = a11y_tree(cx);

        // 标题节点与页头分组共用同一个标签，这里按角色区分。
        let heading = tree["nodes"]
            .as_object()
            .expect("nodes 必为对象")
            .values()
            .find(|node| node["aria"]["role"] == "Heading")
            .expect("页头标题必须以 Heading 角色出现");
        assert_eq!(heading["aria"]["level"], 2);
        assert_eq!(heading["aria"]["label"], "会话");

        let group = tree["nodes"]
            .as_object()
            .expect("nodes 必为对象")
            .values()
            .find(|node| node["aria"]["role"] == "Group" && node["aria"]["label"] == "会话")
            .expect("页头必须以 Group 角色出现");
        assert_eq!(group["aria"]["description"], "管理当前设备上的会话");
    }

    #[rgpui::test]
    fn page_header_actions_sit_after_the_title_block(cx: &mut TestAppContext) {
        let cx = setup(cx, false);
        draw(cx);

        let title = cx.debug_bounds("page-header-main-title").expect("标题边界");
        let action = cx.debug_bounds("hdr-action").expect("动作边界");
        assert!(
            action.origin.x >= title.origin.x + title.size.width,
            "动作区应在标题块右侧，实际 title={:?} action={:?}",
            title,
            action
        );
    }

    #[rgpui::test]
    fn feature_grid_wraps_after_the_configured_columns(cx: &mut TestAppContext) {
        let cx = setup(cx, false);
        draw(cx);

        let a = cx.debug_bounds("feature-item-a").expect("第一项边界");
        let b = cx.debug_bounds("feature-item-b").expect("第二项边界");
        let c = cx.debug_bounds("feature-item-c").expect("第三项边界");

        assert_eq!(a.origin.y, b.origin.y, "两列时前两项应在同一行");
        assert!(b.origin.x > a.origin.x, "第二项应在第一项右侧");
        assert!(c.origin.y > a.origin.y, "第三项应换到下一行");
    }

    #[rgpui::test]
    fn feature_item_exposes_title_and_description(cx: &mut TestAppContext) {
        let cx = setup(cx, false);
        let tree = a11y_tree(cx);

        let item = find(&tree, "同步");
        assert_eq!(item["aria"]["role"], "Group");
        assert_eq!(item["aria"]["description"], "多端一致");
    }

    #[rgpui::test]
    fn callout_exposes_label_and_body(cx: &mut TestAppContext) {
        let cx = setup(cx, false);
        let tree = a11y_tree(cx);

        let callout = find(&tree, "需要重启");
        assert_eq!(callout["aria"]["role"], "Group");
        assert_eq!(callout["aria"]["description"], "配置会在下次启动生效");
        assert!(
            callout["aria"].get("live").is_none(),
            "默认不播报，静态说明不该打断阅读"
        );
    }

    #[rgpui::test]
    fn announcing_callout_uses_assertive_live_region(cx: &mut TestAppContext) {
        let cx = setup(cx, true);
        let tree = a11y_tree(cx);

        let callout = find(&tree, "需要重启");
        assert_eq!(callout["aria"]["live"], "Assertive");
    }

    #[rgpui::test]
    fn callout_without_title_falls_back_to_severity_label(cx: &mut TestAppContext) {
        cx.update(crate::theme::init);
        let (_, cx) = cx.add_window_view(|_, _| PlainHost);
        let tree = a11y_tree(cx);

        let callout = find(&tree, "警告");
        assert_eq!(callout["aria"]["description"], "没有标题");
    }
}
