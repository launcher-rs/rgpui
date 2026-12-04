//! 聚光灯效果：跟随鼠标的高亮圆形光斑，用于突出鼠标位置。

use crate::{prelude::FluentBuilder as _, *};

/// 聚光灯状态：记录容器边界与鼠标位置（窗口绝对坐标）。
pub struct SpotlightState {
    /// 容器在窗口中的边界（由 `on_prepaint` 写入）。
    bounds: Bounds<Pixels>,
    /// 鼠标位置（窗口绝对坐标）。
    mouse_pos: Option<Point<Pixels>>,
}

impl SpotlightState {
    /// 创建状态。
    pub fn new() -> Self {
        Self {
            bounds: Bounds::default(),
            mouse_pos: None,
        }
    }
}

/// 聚光灯组件。
#[derive(IntoElement)]
pub struct Spotlight {
    /// 元素 ID。
    id: ElementId,
    /// 绑定状态实体。
    state: Entity<SpotlightState>,
    /// 光斑颜色。
    color: Option<Hsla>,
    /// 光斑直径。
    spot_size: Pixels,
    /// 光斑强度（透明度）。
    intensity: f32,
    /// 子元素列表。
    children: Vec<AnyElement>,
    /// 用户样式。
    style: StyleRefinement,
}

impl Spotlight {
    /// 创建聚光灯组件。
    pub fn new(id: impl Into<ElementId>, state: Entity<SpotlightState>) -> Self {
        Self {
            id: id.into(),
            state,
            color: None,
            spot_size: px(300.0),
            intensity: 0.15,
            children: Vec::new(),
            style: StyleRefinement::default(),
        }
    }

    /// 设置光斑颜色。
    pub fn color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }

    /// 设置光斑直径。
    pub fn size(mut self, size: Pixels) -> Self {
        self.spot_size = size;
        self
    }

    /// 设置光斑强度（0~1）。
    pub fn intensity(mut self, intensity: f32) -> Self {
        self.intensity = intensity.clamp(0.0, 1.0);
        self
    }
}

impl Styled for Spotlight {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for Spotlight {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Spotlight {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let spot_color = self.color.unwrap_or(hsla(0.6, 0.8, 0.7, 1.0));
        let spot_size = self.spot_size;
        let intensity = self.intensity;
        // 这里存的是容器内坐标；`on_mouse_move` 用容器边界把窗口坐标换算过来。
        let mouse_pos = self.state.read(cx).mouse_pos;
        let half_size = px(f32::from(spot_size) / 2.0);
        let user_style = self.style;

        let state_for_prepaint = self.state.clone();
        let state_for_move = self.state.clone();

        let mut container = div()
            .id(self.id)
            .relative()
            .overflow_hidden()
            // 记住容器边界，鼠标事件里才能把窗口坐标转成容器内坐标。
            .on_prepaint(move |bounds, _, cx| {
                state_for_prepaint.update(cx, |s, _| s.bounds = bounds);
            })
            .on_mouse_move(move |event: &MouseMoveEvent, _, cx| {
                let origin = state_for_move.read(cx).bounds.origin;
                let local = point(event.position.x - origin.x, event.position.y - origin.y);
                state_for_move.update(cx, |s, cx| {
                    s.mouse_pos = Some(local);
                    cx.notify();
                });
            })
            .map(|mut el| {
                el.style().refine(&user_style);
                el
            });

        for child in self.children {
            container = container.child(child);
        }

        if let Some(pos) = mouse_pos {
            let glow_color = Hsla {
                a: intensity,
                ..spot_color
            };

            // glow 是容器的绝对定位子元素，left/top 用容器内坐标。
            let glow = div()
                .absolute()
                .left(pos.x - half_size)
                .top(pos.y - half_size)
                .w(spot_size)
                .h(spot_size)
                .rounded(spot_size)
                .bg(glow_color);

            container = container.child(glow);
        }

        container
    }
}
