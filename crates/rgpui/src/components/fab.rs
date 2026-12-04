//! 悬浮操作按钮组件（Material 风格，适合移动端主操作）。

use crate::{prelude::FluentBuilder as _, *};
use std::sync::Arc;

/// 悬浮操作按钮尺寸。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FabSize {
    /// 小尺寸。
    Sm,
    /// 默认尺寸。
    #[default]
    Md,
    /// 大尺寸。
    Lg,
}

impl FabSize {
    /// 返回按钮边长。
    fn size(self) -> Pixels {
        match self {
            Self::Sm => px(40.0),
            Self::Md => px(56.0),
            Self::Lg => px(72.0),
        }
    }

    /// 返回图标尺寸。
    fn icon_size(self) -> Pixels {
        match self {
            Self::Sm => px(18.0),
            Self::Md => px(24.0),
            Self::Lg => px(30.0),
        }
    }
}

/// 悬浮操作按钮（Material 风格，适合移动端主操作）。
#[derive(IntoElement)]
pub struct Fab {
    /// 元素 ID。
    id: ElementId,
    /// 图标。
    icon: IconName,
    /// 可选文本标签（扩展 FAB）。
    label: Option<SharedString>,
    /// 尺寸。
    size: FabSize,
    /// 点击回调。
    on_click: Option<Arc<dyn Fn(&ClickEvent, &mut Window, &mut App) + Send + Sync>>,
    /// 用户样式。
    style: StyleRefinement,
}

impl Fab {
    /// 创建悬浮操作按钮。
    pub fn new(id: impl Into<ElementId>, icon: IconName) -> Self {
        Self {
            id: id.into(),
            icon,
            label: None,
            size: FabSize::default(),
            on_click: None,
            style: StyleRefinement::default(),
        }
    }

    /// 设置文本标签（扩展样式）。
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// 设置尺寸。
    pub fn size(mut self, size: FabSize) -> Self {
        self.size = size;
        self
    }

    /// 设置点击回调。
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + Send + Sync + 'static,
    ) -> Self {
        self.on_click = Some(Arc::new(handler));
        self
    }
}

impl Styled for Fab {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Fab {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let bg = theme.tokens.primary;
        let fg = theme.tokens.primary_foreground;
        let size = self.size.size();
        let icon_size = self.size.icon_size();
        let on_click = self.on_click;
        let user_style = self.style;
        let label = self.label;

        let mut root = div()
            .id(self.id)
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .bg(bg)
            .text_color(fg)
            .cursor_pointer()
            .shadow_md()
            .rounded_full()
            .child(Icon::new(self.icon).with_size(icon_size).text_color(fg));

        if let Some(label) = label {
            root = root.h(size).px(px(18.0)).child(
                div()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::MEDIUM)
                    .child(label),
            );
        } else {
            root = root.size(size);
        }

        root.map(|mut this| {
            this.style().refine(&user_style);
            this
        })
        .when_some(on_click, |d, on_click| {
            d.on_click(move |event, window, cx| {
                on_click(event, window, cx);
            })
        })
    }
}
