//! 扩展组件库（核心没有的组件 + 动画组件/特效）。
//!
//! 原独立 `rgpui-ui` crate 并入核心后的子模块（2026-08-19），
//! 与 `menu`、`dialog` 等子系统并列。部分组件按 feature 门控：
//! - `charts`：图表组件（11 个，自成体系）
//! - `effects`：纯装饰特效（aurora/confetti/particle_emitter/ripple/shimmer/marquee/pulse_indicator）
//! - `qr-code`：二维码组件（引入 `qrcode` 依赖）
//! 其余约 30 个功能性组件默认启用。

use crate::App;

pub mod adaptive_modal;
pub mod animated_collapsible;
pub mod animated_counter;
pub mod animated_list;
pub mod animated_presence;
pub mod animated_progress;
pub mod animated_switch;
pub mod animated_text;
pub mod app_bar;
pub mod app_menu;
pub mod app_shell;
#[cfg(feature = "effects")]
pub mod aurora;
pub mod blocks;
pub mod bottom_nav;
pub mod bottom_sheet;
pub mod canvas_component;
pub mod carousel;
pub mod clipboard;
pub mod color_palette;
pub mod color_picker;
pub mod combobox;
pub mod command_palette;
#[cfg(feature = "effects")]
pub mod confetti;
pub mod countdown;
pub mod date_picker;
pub mod description_list;
#[cfg(feature = "diff")]
pub mod diff;
pub mod dock;
#[cfg(feature = "dom-backend")]
pub(crate) mod dom_svg;
pub mod drag_drop;
pub mod drawer_navigation;
pub mod empty_state;
pub mod expandable_card;
pub mod fab;
pub mod fader;
pub mod group_box;
pub mod hotkey_input;
pub mod hotkey_list_input;
pub mod image_viewer;
pub mod infinite_scroll;
pub mod inline_edit;
pub mod knob;
pub mod layout_transition;
pub mod level_meter;
pub mod list_tile;
pub mod live_region;
#[cfg(feature = "effects")]
pub mod marquee;
pub mod mermaid;
pub mod mixer;
pub mod nav;
pub mod nav_rail;
pub mod navigation_menu;
pub mod notification_center;
pub mod number_ticker;
pub mod otp_input;
pub mod pagination;
#[cfg(feature = "effects")]
pub mod particle_emitter;
pub mod pulse_indicator;
#[cfg(feature = "qr-code")]
pub mod qr_code;
pub mod questionnaire;
pub mod rate;
pub mod resizable;
#[cfg(feature = "effects")]
pub mod ripple;
pub mod search_panel;
pub mod segmented_nav;
pub mod select;
pub mod settings;
#[cfg(feature = "effects")]
pub mod shimmer;
pub mod sidebar;
pub mod sortable_list;
pub mod sparkline;
pub mod speech;
pub mod split_pane;
pub mod spotlight;
pub mod status_bar;
pub mod stepper;
pub mod steps;
pub mod svg_renderer;
pub mod tag_input;
pub mod text_reveal;
pub mod timeline;
pub mod touch_selection;
pub mod type_writer;
pub mod upload;
pub mod view_router;
pub mod waveform;

#[cfg(feature = "charts")]
pub mod charts;

pub use adaptive_modal::*;
pub use animated_collapsible::*;
pub use animated_counter::*;
pub use animated_list::*;
pub use animated_presence::*;
pub use animated_progress::*;
pub use animated_switch::*;
pub use animated_text::*;
pub use app_bar::*;
pub use app_menu::*;
pub use app_shell::*;
#[cfg(feature = "effects")]
pub use aurora::*;
pub use blocks::*;
pub use bottom_nav::*;
pub use bottom_sheet::*;
pub use canvas_component::*;
pub use carousel::*;
pub use clipboard::*;
pub use color_palette::*;
pub use color_picker::*;
pub use combobox::*;
pub use command_palette::*;
#[cfg(feature = "effects")]
pub use confetti::*;
pub use countdown::*;
pub use date_picker::*;
pub use description_list::*;
#[cfg(feature = "diff")]
pub use diff::*;
pub use dock::*;
pub use drag_drop::*;
pub use drawer_navigation::*;
pub use empty_state::*;
pub use expandable_card::*;
pub use fab::*;
pub use fader::*;
pub use group_box::*;
pub use hotkey_input::*;
pub use hotkey_list_input::*;
pub use image_viewer::*;
pub use infinite_scroll::*;
pub use inline_edit::{
    Cancel, InlineEdit, InlineEditBlurBehavior, InlineEditState, InlineEditTrigger, Save,
};
pub use knob::*;
pub use layout_transition::*;
pub use level_meter::*;
pub use list_tile::*;
pub use live_region::*;
#[cfg(feature = "effects")]
pub use marquee::*;
pub use mermaid::*;
pub use mixer::*;
pub use nav::*;
pub use nav_rail::*;
pub use navigation_menu::*;
pub use notification_center::*;
pub use number_ticker::*;
pub use otp_input::{
    OTPBackspace, OTPDelete, OTPEnd, OTPEscape, OTPHome, OTPInput, OTPInputEvent, OTPInputSize,
    OTPInputState, OTPLeft, OTPPaste, OTPRight, OTPState,
};
pub use pagination::*;
#[cfg(feature = "effects")]
pub use particle_emitter::*;
#[cfg(feature = "effects")]
pub use pulse_indicator::*;
#[cfg(feature = "qr-code")]
pub use qr_code::*;
pub use questionnaire::*;
pub use rate::*;
pub use resizable::*;
#[cfg(feature = "effects")]
pub use ripple::*;
pub use search_panel::*;
pub use segmented_nav::*;
pub use select::*;
pub use settings::*;
#[cfg(feature = "effects")]
pub use shimmer::*;
pub use sidebar::*;
pub use sortable_list::*;
pub use sparkline::*;
pub use speech::*;
pub use split_pane::*;
pub use spotlight::*;
pub use status_bar::*;
pub use stepper::*;
pub use steps::*;
pub use svg_renderer::*;
pub use tag_input::*;
pub use text_reveal::*;
pub use timeline::*;
pub use touch_selection::*;
pub use type_writer::*;
pub use upload::*;
pub use view_router::*;
pub use waveform::*;

#[cfg(feature = "charts")]
pub use charts::*;

/// 初始化需要注册快捷键绑定的组件（行内编辑、OTP 输入、图片查看器、树形组件）。
pub fn init(cx: &mut App) {
    inline_edit::init(cx);
    otp_input::init(cx);
    image_viewer::init_image_viewer(cx);
    crate::tree::init(cx);
}
