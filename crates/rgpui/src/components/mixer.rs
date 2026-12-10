//! 调音台通道条。
//!
//! 一条通道由「名字 + 声像旋钮 + 增益推子 + 电平表 + 静音/独奏」组成，
//! 组合既有的 [`Fader`]、[`Knob`]、[`LevelMeter`] 三个组件，不重复实现它们的交互。
//!
//! [`MixerChannelState`] 持有三个子状态，并把增益、声像、电平的读写代理到子状态上；
//! [`Mixer`] 按「只要有通道独奏，其余通道压暗」的规则排版一组通道条。

use crate::components::{Fader, FaderState, Knob, KnobState, LevelMeter, LevelMeterState};
use crate::{prelude::*, *};

/// 单条通道的状态。
pub struct MixerChannelState {
    name: SharedString,
    fader: Entity<FaderState>,
    pan: Entity<KnobState>,
    meter: Entity<LevelMeterState>,
    muted: bool,
    soloed: bool,
}

impl MixerChannelState {
    /// 创建通道：增益 -60..=6 dB（步长 0.5，默认 0 dB）、声像 -100..=100（默认居中）。
    pub fn new(name: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        let fader = cx.new(|_| {
            FaderState::new()
                .min(-60.0)
                .max(6.0)
                .step(0.5)
                .default_value(0.0)
        });
        let pan = cx.new(|_| {
            KnobState::new()
                .min(-100.0)
                .max(100.0)
                .step(1.0)
                .default_value(0.0)
        });
        let meter = cx.new(|_| LevelMeterState::new());
        Self {
            name: name.into(),
            fader,
            pan,
            meter,
            muted: false,
            soloed: false,
        }
    }

    /// 通道名。
    pub fn name(&self) -> &SharedString {
        &self.name
    }

    /// 改名。
    pub fn set_name(&mut self, name: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.name = name.into();
        cx.notify();
    }

    /// 增益（dB）。
    pub fn gain_db(&self, cx: &App) -> f32 {
        self.fader.read(cx).value()
    }

    /// 设置增益（dB），越界由推子按步长量化并钳制。
    pub fn set_gain_db(&mut self, db: f32, cx: &mut Context<Self>) {
        self.fader.update(cx, |state, cx| state.set_value(db, cx));
    }

    /// 声像，`-100` 为最左、`0` 居中、`100` 为最右。
    pub fn pan(&self, cx: &App) -> f32 {
        self.pan.read(cx).value()
    }

    /// 设置声像。
    pub fn set_pan(&mut self, pan: f32, cx: &mut Context<Self>) {
        self.pan.update(cx, |state, cx| state.set_value(pan, cx));
    }

    /// 是否静音。
    pub fn is_muted(&self) -> bool {
        self.muted
    }

    /// 设置静音。
    pub fn set_muted(&mut self, muted: bool, cx: &mut Context<Self>) {
        if self.muted != muted {
            self.muted = muted;
            cx.notify();
        }
    }

    /// 切换静音。
    pub fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        self.set_muted(!self.muted, cx);
    }

    /// 是否独奏。
    pub fn is_soloed(&self) -> bool {
        self.soloed
    }

    /// 设置独奏。
    pub fn set_soloed(&mut self, soloed: bool, cx: &mut Context<Self>) {
        if self.soloed != soloed {
            self.soloed = soloed;
            cx.notify();
        }
    }

    /// 切换独奏。
    pub fn toggle_solo(&mut self, cx: &mut Context<Self>) {
        self.set_soloed(!self.soloed, cx);
    }

    /// 更新电平表读数。静音时表头仍照常显示输入电平，由宿主决定是否归零。
    pub fn set_level(&mut self, level: f32, cx: &mut Context<Self>) {
        self.meter
            .update(cx, |state, cx| state.set_level(level, cx));
    }

    /// 推子子状态（宿主可挂 `on_*` 之外的额外交互）。
    pub fn fader(&self) -> &Entity<FaderState> {
        &self.fader
    }

    /// 声像旋钮子状态。
    pub fn pan_control(&self) -> &Entity<KnobState> {
        &self.pan
    }

    /// 电平表子状态。
    pub fn meter(&self) -> &Entity<LevelMeterState> {
        &self.meter
    }
}

/// 独奏生效时，未独奏的通道要被压暗。
///
/// 单独抽出来是因为这条规则决定了整组通道的外观，值得脱离渲染单测。
fn dimmed_flags(soloed: &[bool]) -> Vec<bool> {
    let any_solo = soloed.iter().any(|soloed| *soloed);
    soloed.iter().map(|soloed| any_solo && !*soloed).collect()
}

/// 通道条视图。
#[derive(IntoElement)]
pub struct MixerChannel {
    state: Entity<MixerChannelState>,
    fader_length: Pixels,
    dimmed: bool,
    style: StyleRefinement,
}

impl MixerChannel {
    /// 创建绑定到 [`MixerChannelState`] 的通道条。
    pub fn new(state: &Entity<MixerChannelState>) -> Self {
        Self {
            state: state.clone(),
            fader_length: px(140.),
            dimmed: false,
            style: StyleRefinement::default(),
        }
    }

    /// 设置推子长度。
    pub fn fader_length(mut self, length: Pixels) -> Self {
        self.fader_length = length;
        self
    }

    /// 是否压暗（通常由 [`Mixer`] 在别的通道独奏时设置）。
    pub fn dimmed(mut self, dimmed: bool) -> Self {
        self.dimmed = dimmed;
        self
    }
}

impl Styled for MixerChannel {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for MixerChannel {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let entity_id = self.state.entity_id();
        let state = self.state.read(cx);
        let name = state.name.clone();
        let muted = state.is_muted();
        let soloed = state.is_soloed();
        let fader = state.fader.clone();
        let pan = state.pan_control().clone();
        let meter = state.meter().clone();
        let theme = cx.theme();
        let border = theme.tokens.border.color;
        let foreground = theme.tokens.foreground.color;
        let muted_foreground = theme.tokens.muted_foreground.color;
        let danger = theme.tokens.danger.color;
        let warning = theme.tokens.warning.color;

        let mut toggle = |kind: &'static str,
                          active: bool,
                          active_color: Hsla,
                          glyph: &'static str,
                          toggle_state: Entity<MixerChannelState>| {
            let focus_handle = window
                .use_keyed_state((kind, entity_id), cx, |_, cx| cx.focus_handle())
                .read(cx)
                .clone();
            let is_focused = focus_handle.is_focused(window);
            let selector = format!("mixer-{kind}");
            let debug_selector = selector.clone();
            let click_state = toggle_state.clone();
            let key_state = toggle_state;

            div()
                .id(SharedString::from(selector))
                .debug_selector(move || debug_selector)
                .role(Role::Button)
                .aria_label(SharedString::from(if kind == "mute" {
                    "静音"
                } else {
                    "独奏"
                }))
                .aria_toggled(if active {
                    accesskit::Toggled::True
                } else {
                    accesskit::Toggled::False
                })
                .w(px(26.))
                .h(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .border_1()
                .border_color(if active { active_color } else { border })
                .rounded(px(3.))
                .cursor_pointer()
                .text_color(if active {
                    active_color
                } else {
                    muted_foreground
                })
                .when(active, |this| this.bg(active_color.opacity(0.15)))
                .track_focus(&focus_handle.tab_index(0).tab_stop(true))
                .focus_ring(is_focused, px(2.), window, cx)
                .on_click(move |_, _, cx| {
                    click_state.update(cx, |state, cx| match kind {
                        "mute" => state.toggle_mute(cx),
                        _ => state.toggle_solo(cx),
                    });
                })
                .on_key_down(move |event, _, cx| {
                    let key = event.keystroke.key.as_str();
                    if key.eq_ignore_ascii_case("enter") || key.eq_ignore_ascii_case("space") {
                        key_state.update(cx, |state, cx| match kind {
                            "mute" => state.toggle_mute(cx),
                            _ => state.toggle_solo(cx),
                        });
                        cx.stop_propagation();
                    }
                })
                .child(glyph)
                .into_any_element()
        };

        let name_selector = format!("mixer-name-{entity_id:?}");

        v_flex()
            .id(("mixer-channel", entity_id))
            .debug_selector(|| "mixer-channel".to_string())
            .role(accesskit::Role::Group)
            .aria_label(name.clone())
            .gap(px(6.))
            .p(px(8.))
            .border_1()
            .border_color(border)
            .rounded(px(6.))
            .items_center()
            .when(self.dimmed, |this| this.opacity(0.4))
            .child(
                div()
                    .id(SharedString::from(name_selector.clone()))
                    .debug_selector(move || name_selector)
                    .role(Role::Label)
                    .text_sm()
                    .text_color(if muted { muted_foreground } else { foreground })
                    .child(name),
            )
            .child(Knob::new(&pan).label("声像").size(px(32.)))
            .child(
                h_flex()
                    .gap(px(8.))
                    .items_end()
                    .child(
                        Fader::new(&fader)
                            .label("增益")
                            .length(self.fader_length)
                            .disabled(muted),
                    )
                    .child(
                        LevelMeter::new(meter)
                            .label("电平")
                            .size(px(12.), self.fader_length),
                    ),
            )
            .child(
                h_flex()
                    .gap(px(6.))
                    .child(toggle("mute", muted, danger, "M", self.state.clone()))
                    .child(toggle("solo", soloed, warning, "S", self.state.clone())),
            )
            .map(|mut this| {
                this.style().refine(&self.style);
                this
            })
    }
}

/// 一组通道条。
#[derive(IntoElement)]
pub struct Mixer {
    channels: Vec<Entity<MixerChannelState>>,
    gap: Pixels,
    fader_length: Pixels,
    style: StyleRefinement,
}

impl Mixer {
    /// 创建空调音台。
    pub fn new() -> Self {
        Self {
            channels: Vec::new(),
            gap: px(10.),
            fader_length: px(140.),
            style: StyleRefinement::default(),
        }
    }

    /// 追加一条通道。
    pub fn channel(mut self, state: &Entity<MixerChannelState>) -> Self {
        self.channels.push(state.clone());
        self
    }

    /// 设置通道间距。
    pub fn gap(mut self, gap: Pixels) -> Self {
        self.gap = gap;
        self
    }

    /// 设置所有通道的推子长度。
    pub fn fader_length(mut self, length: Pixels) -> Self {
        self.fader_length = length;
        self
    }
}

impl Default for Mixer {
    fn default() -> Self {
        Self::new()
    }
}

impl Styled for Mixer {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Mixer {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let soloed: Vec<bool> = self
            .channels
            .iter()
            .map(|channel| channel.read(cx).is_soloed())
            .collect();
        let dimmed = dimmed_flags(&soloed);
        let fader_length = self.fader_length;

        h_flex()
            .gap(self.gap)
            .items_start()
            .children(self.channels.iter().zip(dimmed).map(|(channel, dimmed)| {
                MixerChannel::new(channel)
                    .fader_length(fader_length)
                    .dimmed(dimmed)
            }))
            .map(|mut this| {
                this.style().refine(&self.style);
                this
            })
    }
}

#[cfg(test)]
mod tests {
    // 不能 `use super::*`：本模块的 glob 会把 `crate::test` 带进来遮蔽内置 `#[test]`。
    use super::{MixerChannel, MixerChannelState, dimmed_flags};
    use crate::{
        AppContext as _, Context, Entity, IntoElement, Modifiers, ParentElement as _, Render,
        TestAppContext, VisualTestContext, Window, div,
    };
    use serde_json::Value;

    struct Host {
        channel: Entity<MixerChannelState>,
    }

    impl Render for Host {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().child(MixerChannel::new(&self.channel))
        }
    }

    fn setup(cx: &mut TestAppContext) -> (Entity<MixerChannelState>, &mut VisualTestContext) {
        cx.update(crate::theme::init);
        let channel = cx.update(|cx| cx.new(|cx| MixerChannelState::new("人声", cx)));
        let probe = channel.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Host { channel: probe });
        (channel, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
    }

    #[rgpui::test]
    fn channel_starts_at_unity_gain_and_centre_pan(cx: &mut TestAppContext) {
        let (channel, _) = setup(cx);
        cx.update(|cx| {
            let state = channel.read(cx);
            assert_eq!(state.gain_db(cx), 0.0);
            assert_eq!(state.pan(cx), 0.0);
            assert!(!state.is_muted());
            assert!(!state.is_soloed());
            assert_eq!(state.name().as_ref(), "人声");
        });
    }

    #[rgpui::test]
    fn gain_and_pan_are_clamped_to_their_ranges(cx: &mut TestAppContext) {
        let (channel, _) = setup(cx);
        channel.update(cx, |state, cx| {
            state.set_gain_db(999.0, cx);
            state.set_pan(-999.0, cx);
        });
        cx.update(|cx| {
            let state = channel.read(cx);
            assert_eq!(state.gain_db(cx), 6.0);
            assert_eq!(state.pan(cx), -100.0);
        });
    }

    #[rgpui::test]
    fn mute_and_solo_toggle_back(cx: &mut TestAppContext) {
        let (channel, _) = setup(cx);
        channel.update(cx, |state, cx| state.toggle_mute(cx));
        assert!(channel.read_with(cx, |state, _| state.is_muted()));
        channel.update(cx, |state, cx| state.toggle_mute(cx));
        assert!(!channel.read_with(cx, |state, _| state.is_muted()));

        channel.update(cx, |state, cx| state.set_soloed(true, cx));
        assert!(channel.read_with(cx, |state, _| state.is_soloed()));
        channel.update(cx, |state, cx| state.toggle_solo(cx));
        assert!(!channel.read_with(cx, |state, _| state.is_soloed()));
    }

    #[rgpui::test]
    fn solo_dims_every_channel_that_is_not_soloed() {
        assert_eq!(
            dimmed_flags(&[false, false, false]),
            vec![false, false, false]
        );
        assert_eq!(dimmed_flags(&[false, true, false]), vec![true, false, true]);
        assert_eq!(dimmed_flags(&[true, true]), vec![false, false]);
    }

    #[rgpui::test]
    fn clicking_mute_toggles_it_and_exposes_the_state(cx: &mut TestAppContext) {
        let (channel, cx) = setup(cx);
        draw(cx);

        let bounds = cx.debug_bounds("mixer-mute").expect("静音按钮边界");
        cx.simulate_click(bounds.center(), Modifiers::default());
        draw(cx);
        assert!(channel.read_with(cx, |state, _| state.is_muted()));

        cx.update(|window, cx| {
            window.force_a11y_active_for_test();
            _ = window.draw(cx);
        });
        let json = cx
            .update(|window, _| window.debug_a11y_tree_json())
            .expect("无障碍树未捕获");
        let tree: Value = serde_json::from_str(&json).expect("树 JSON 必可解析");
        let node = tree["nodes"]
            .as_object()
            .expect("nodes 必为对象")
            .values()
            .find(|node| node["aria"]["label"] == "静音")
            .expect("静音按钮必须出现在无障碍树里");
        assert_eq!(node["aria"]["role"], "Button");
        assert_eq!(node["aria"]["toggled"], "True");
    }

    #[rgpui::test]
    fn level_reaches_the_meter(cx: &mut TestAppContext) {
        let (channel, _) = setup(cx);
        let meter = cx.update(|cx| channel.read(cx).meter().clone());
        channel.update(cx, |state, cx| state.set_level(0.8, cx));
        assert!((meter.read_with(cx, |state, _| state.level()) - 0.8).abs() < 0.001);
    }
}
