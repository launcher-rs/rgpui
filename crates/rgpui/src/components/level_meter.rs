//! 音频电平表。
//!
//! 分段显示当前电平，并保留一个缓慢回落的峰值标记；输入超过 1.0 视为削波，
//! 直到显式清除。状态由 [`LevelMeterState`] 持有，渲染只读取，不自行计时。

use crate::{prelude::*, *};
use std::time::Duration;

/// 电平表方向。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LevelMeterOrientation {
    /// 自下而上（默认）。
    #[default]
    Vertical,
    /// 自左而右。
    Horizontal,
}

/// 电平表状态。
pub struct LevelMeterState {
    level: f32,
    peak: f32,
    peak_hold: Duration,
    peak_hold_remaining: Duration,
    peak_decay_per_sec: f32,
    clipping: bool,
}

impl LevelMeterState {
    /// 创建电平表：峰值保持 1.2 秒，之后以每秒 0.6 回落。
    pub fn new() -> Self {
        Self {
            level: 0.0,
            peak: 0.0,
            peak_hold: Duration::from_millis(1200),
            peak_hold_remaining: Duration::ZERO,
            peak_decay_per_sec: 0.6,
            clipping: false,
        }
    }

    /// 更新电平。显示值钳制到 `[0, 1]`；原始值 >= 1.0 时置削波标志。
    pub fn set_level(&mut self, level: f32, cx: &mut Context<Self>) {
        let next = level.clamp(0.0, 1.0);
        if next > self.peak {
            self.peak = next;
            self.peak_hold_remaining = self.peak_hold;
        }
        self.level = next;
        if level >= 1.0 {
            self.clipping = true;
        }
        cx.notify();
    }

    /// 设置峰值保持时长。
    pub fn peak_hold(mut self, duration: Duration) -> Self {
        self.peak_hold = duration;
        self
    }

    /// 设置峰值保持结束后的回落速度（每秒下降的比例）。
    pub fn peak_decay(mut self, per_sec: f32) -> Self {
        self.peak_decay_per_sec = per_sec.abs();
        self
    }

    /// 推进峰值回落。宿主按帧调用；保持期内不回落。
    /// 当前电平仍等于峰值时不回落（信号还在满幅）。
    pub fn decay(&mut self, elapsed: Duration, cx: &mut Context<Self>) {
        if self.peak <= self.level {
            self.peak = self.level;
            return;
        }
        let mut elapsed = elapsed;
        if self.peak_hold_remaining > Duration::ZERO {
            let held = elapsed.min(self.peak_hold_remaining);
            self.peak_hold_remaining -= held;
            elapsed -= held;
            if elapsed.is_zero() {
                return;
            }
        }
        let next = (self.peak - self.peak_decay_per_sec * elapsed.as_secs_f32()).max(self.level);
        if (next - self.peak).abs() > f32::EPSILON {
            self.peak = next;
            cx.notify();
        }
    }

    /// 清除削波标志。
    pub fn clear_clip(&mut self, cx: &mut Context<Self>) {
        self.clipping = false;
        cx.notify();
    }

    /// 当前显示电平（已钳制）。
    pub fn level(&self) -> f32 {
        self.level
    }

    /// 当前峰值标记位置（已钳制）。
    pub fn peak(&self) -> f32 {
        self.peak
    }

    /// 是否处于削波状态。
    pub fn is_clipping(&self) -> bool {
        self.clipping
    }
}

impl Default for LevelMeterState {
    fn default() -> Self {
        Self::new()
    }
}

/// 电平表视图（挂载一个 [`LevelMeterState`]）。
#[derive(IntoElement)]
pub struct LevelMeter {
    state: Entity<LevelMeterState>,
    orientation: LevelMeterOrientation,
    segments: usize,
    width: Pixels,
    height: Pixels,
    label: SharedString,
    show_peak: bool,
    show_clip: bool,
    style: StyleRefinement,
}

impl LevelMeter {
    /// 创建电平表，默认 16 段、12×120、竖向、带峰值与削波指示。
    pub fn new(state: Entity<LevelMeterState>) -> Self {
        Self {
            state,
            orientation: LevelMeterOrientation::default(),
            segments: 16,
            width: px(12.),
            height: px(120.),
            label: "Level".into(),
            show_peak: true,
            show_clip: true,
            style: StyleRefinement::default(),
        }
    }

    /// 设置方向。
    pub fn orientation(mut self, orientation: LevelMeterOrientation) -> Self {
        self.orientation = orientation;
        self
    }

    /// 设置分段数量（至少 1 段）。
    pub fn segments(mut self, segments: usize) -> Self {
        self.segments = segments.max(1);
        self
    }

    /// 设置尺寸。
    pub fn size(mut self, width: Pixels, height: Pixels) -> Self {
        self.width = width;
        self.height = height;
        self
    }

    /// 设置无障碍标签。
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = label.into();
        self
    }

    /// 是否显示峰值标记。
    pub fn show_peak(mut self, show: bool) -> Self {
        self.show_peak = show;
        self
    }

    /// 是否显示削波指示点。
    pub fn show_clip(mut self, show: bool) -> Self {
        self.show_clip = show;
        self
    }
}

impl Styled for LevelMeter {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for LevelMeter {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let state = self.state.read(cx);
        let level = state.level();
        let peak = state.peak();
        let vertical = self.orientation == LevelMeterOrientation::Vertical;
        let track = theme.tokens.muted.color.opacity(0.25);
        let low = theme.tokens.success.color;
        let mid = theme.tokens.warning.color;
        let high = theme.tokens.danger.color;
        let foreground = theme.tokens.foreground.color;

        let mut bar = div()
            .relative()
            .w(self.width)
            .h(self.height)
            .flex()
            .gap(px(1.))
            .when(vertical, |this| this.flex_col_reverse());

        for index in 0..self.segments {
            let threshold = index as f32 / self.segments as f32;
            let color = if threshold >= 0.9 {
                high
            } else if threshold >= 0.7 {
                mid
            } else {
                low
            };
            bar = bar.child(div().flex_1().rounded(px(1.)).bg(if level > threshold {
                color
            } else {
                track
            }));
        }

        if self.show_peak {
            let span = if vertical { self.height } else { self.width };
            let offset = span * peak - px(1.);
            bar = bar.child(
                div()
                    .absolute()
                    .when(vertical, |this| {
                        this.bottom(offset).left(px(0.)).w_full().h(px(2.))
                    })
                    .when(!vertical, |this| {
                        this.top(px(0.)).left(offset).w(px(2.)).h_full()
                    })
                    .bg(foreground),
            );
        }

        let mut root = div()
            .id(SharedString::from("level-meter"))
            .debug_selector(|| "level-meter".to_string())
            .role(Role::Meter)
            .aria_label(self.label.clone())
            .aria_value(SharedString::from(format!("{:.0}%", level * 100.0)))
            .aria_orientation(if vertical {
                accesskit::Orientation::Vertical
            } else {
                accesskit::Orientation::Horizontal
            })
            .flex()
            .when(vertical, |this| this.flex_col().items_center())
            .gap(px(2.))
            .child(bar);

        if self.show_clip {
            root = root.child(
                div()
                    .id(SharedString::from("level-meter-clip"))
                    .debug_selector(|| "level-meter-clip".to_string())
                    .size(px(6.))
                    .rounded_full()
                    .bg(if state.is_clipping() { high } else { track }),
            );
        }

        root.map(|mut this| {
            this.style().refine(&self.style);
            this
        })
    }
}

#[cfg(test)]
mod tests {
    // 不能 `use super::*`：本模块的 glob 会把 `crate::test` 带进来遮蔽内置 `#[test]`。
    use super::{LevelMeter, LevelMeterOrientation, LevelMeterState};
    use crate::{
        AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, TestAppContext,
        VisualTestContext, Window, div,
    };
    use serde_json::Value;
    use std::time::Duration;

    struct Host {
        meter: Entity<LevelMeterState>,
    }

    impl Render for Host {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().child(LevelMeter::new(self.meter.clone()).label("主输出"))
        }
    }

    fn setup(cx: &mut TestAppContext) -> (Entity<LevelMeterState>, &mut VisualTestContext) {
        cx.update(crate::theme::init);
        let meter = cx.update(|cx| cx.new(|_| LevelMeterState::new()));
        let probe = meter.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Host { meter: probe });
        (meter, cx)
    }

    fn a11y_nodes(cx: &mut VisualTestContext) -> Vec<Value> {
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
    fn level_is_clamped_and_clip_is_sticky(cx: &mut TestAppContext) {
        let meter = cx.update(|cx| cx.new(|_| LevelMeterState::new()));
        meter.update(cx, |state, cx| state.set_level(1.4, cx));
        assert_eq!(meter.read_with(cx, |state, _| state.level()), 1.0);
        assert_eq!(meter.read_with(cx, |state, _| state.peak()), 1.0);
        assert!(meter.read_with(cx, |state, _| state.is_clipping()));

        meter.update(cx, |state, cx| state.set_level(0.3, cx));
        assert_eq!(meter.read_with(cx, |state, _| state.level()), 0.3);
        assert!(
            meter.read_with(cx, |state, _| state.is_clipping()),
            "削波标志需显式清除"
        );

        meter.update(cx, |state, cx| state.clear_clip(cx));
        assert!(!meter.read_with(cx, |state, _| state.is_clipping()));
    }

    #[rgpui::test]
    fn peak_holds_then_decays(cx: &mut TestAppContext) {
        let meter = cx.update(|cx| {
            cx.new(|_| {
                LevelMeterState::new()
                    .peak_hold(Duration::from_millis(500))
                    .peak_decay(0.5)
            })
        });
        meter.update(cx, |state, cx| state.set_level(0.8, cx));
        // 电平回落后峰值才需要保持与回落；持续满幅时峰值应等于当前电平。
        meter.update(cx, |state, cx| state.set_level(0.2, cx));
        meter.update(cx, |state, cx| {
            state.decay(Duration::from_millis(200), cx);
        });
        assert_eq!(
            meter.read_with(cx, |state, _| state.peak()),
            0.8,
            "保持期内峰值不回落"
        );

        meter.update(cx, |state, cx| {
            state.decay(Duration::from_millis(500), cx);
        });
        let peak = meter.read_with(cx, |state, _| state.peak());
        assert!(
            (peak - 0.7).abs() < 0.001,
            "保持结束后按速度回落，实际 {peak}"
        );
    }

    #[rgpui::test]
    fn meter_is_exposed_with_level_and_orientation(cx: &mut TestAppContext) {
        let (meter, cx) = setup(cx);
        meter.update(cx, |state, cx| state.set_level(0.5, cx));

        let nodes = a11y_nodes(cx);
        let node = nodes
            .iter()
            .find(|node| node["aria"]["role"] == "Meter")
            .expect("电平表必须以 Meter 角色出现在无障碍树里");
        assert_eq!(node["aria"]["label"], "主输出");
        assert_eq!(node["aria"]["value"], "50%");
        assert_eq!(node["aria"]["orientation"], "Vertical");
    }

    #[rgpui::test]
    fn horizontal_meter_reports_horizontal_orientation(cx: &mut TestAppContext) {
        cx.update(crate::theme::init);
        let probe = cx.update(|cx| cx.new(|_| LevelMeterState::new()));
        let (_, cx) = cx.add_window_view(move |_, _| {
            struct HorizontalHost {
                meter: Entity<LevelMeterState>,
            }
            impl Render for HorizontalHost {
                fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                    div().child(
                        LevelMeter::new(self.meter.clone())
                            .orientation(LevelMeterOrientation::Horizontal),
                    )
                }
            }
            HorizontalHost { meter: probe }
        });

        let nodes = a11y_nodes(cx);
        let node = nodes
            .iter()
            .find(|node| node["aria"]["role"] == "Meter")
            .expect("电平表必须以 Meter 角色出现在无障碍树里");
        assert_eq!(node["aria"]["orientation"], "Horizontal");
    }
}
