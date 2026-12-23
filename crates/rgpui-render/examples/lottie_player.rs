//! Lottie JSON 子集管线演示：解析、关键帧缓动、渐变、修剪路径、高级图层与确定性播放。
//!
//! 内置一份自研 Lottie 合成（零外部资源），覆盖：
//! - 纯色背景层与旋转五角星（线性渐变填充 + 描边 + ease-in-out 缓动）；
//! - 修剪路径动画圆环（渐变描边 + `tm` 起止百分比动画）；
//! - 贝塞尔空间切线驱动的轨道圆点（`to`/`ti`）；
//! - 缩放呼吸的圆角矩形与父子变换层；
//! - 预合成层（`ty:0` + `assets`）、重复器（`rp`）、圆角（`rd`）、
//!   文本层（`ty:5`）与图层遮罩（`masksProperties`，需 `lottie-raster` feature）。
//!
//! 操作：空格播放/暂停；L 切换循环；←/→ 逐 5 帧步进；1/2/3 切换 0.5×/1×/2× 倍速；R 重开。
//!
//! 运行：
//!
//! ```text
//! cargo run -p rgpui-render --example lottie_player
//! ```

#![cfg_attr(target_family = "wasm", no_main)]

use std::cell::RefCell;
use std::rc::Rc;

use rgpui::prelude::*;
use rgpui::{
    App, Bounds, Context, FocusHandle, KeyDownEvent, Keystroke, Render, SharedString,
    TitlebarOptions, Window, WindowBounds, WindowOptions, div, px, rgb, size,
};
use rgpui_render::{LottieComposition, LottiePlayer, LottieView};

/// 内置 Lottie 合成：300×240、60 帧 @ 30fps（2 秒一轮）。
const DEMO_LOTTIE: &str = r#"{
  "v": "5.7.4", "fr": 30, "ip": 0, "op": 60, "w": 300, "h": 240, "nm": "rgpui-render Lottie Demo",
  "assets": [
    {
      "id": "pre_orb", "w": 300, "h": 240, "ip": 0, "op": 60,
      "layers": [{
        "ind": 1, "ty": 4, "nm": "Precomp Orb", "ip": 0, "op": 61,
        "ks": {
          "p": {"a": 1, "k": [{"t": 0, "s": [0, 0]}, {"t": 60, "s": [0, -18]}]},
          "a": {"a": 0, "k": [0, 0]}, "s": {"a": 0, "k": [100, 100]},
          "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}
        },
        "shapes": [{
          "ty": "gr", "it": [
            {"ty": "el", "p": {"a": 0, "k": [150, 120]}, "s": {"a": 0, "k": [24, 24]}},
            {"ty": "fl", "c": {"a": 0, "k": [1.0, 0.75, 0.2, 1]}, "o": {"a": 0, "k": 100}},
            {"ty": "tr", "p": {"a": 0, "k": [0, 0]}, "a": {"a": 0, "k": [0, 0]},
             "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}}
          ]
        }]
      }]
    }
  ],
  "layers": [
    {
      "ind": 6, "ty": 5, "nm": "Phase 2 Title", "ip": 0, "op": 61,
      "ks": {"p": {"a": 0, "k": [150, 28, 0]}, "a": {"a": 0, "k": [0, 0, 0]},
             "s": {"a": 0, "k": [100, 100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}},
      "t": {"d": {"k": [{"t": 0, "s": {
        "t": "LOTTIE · PHASE 2", "f": ".SystemUIFont", "s": 16, "j": 2, "lh": 20,
        "fc": [0.86, 0.92, 1.0, 1]
      }}]}}
    },
    {
      "ind": 7, "ty": 0, "nm": "Precomp Layer", "refId": "pre_orb", "sr": 1, "ip": 0, "op": 61,
      "ks": {"p": {"a": 0, "k": [0, 0, 0]}, "a": {"a": 0, "k": [0, 0, 0]},
             "s": {"a": 0, "k": [100, 100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}}
    },
    {
      "ind": 8, "ty": 4, "nm": "Repeater Bars", "ip": 0, "op": 61,
      "ks": {"p": {"a": 0, "k": [0, 0, 0]}, "a": {"a": 0, "k": [0, 0, 0]},
             "s": {"a": 0, "k": [100, 100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}},
      "shapes": [{
        "ty": "gr", "it": [
          {"ty": "rc", "p": {"a": 0, "k": [0, 0]}, "s": {"a": 0, "k": [16, 16]}, "r": {"a": 0, "k": 0}},
          {"ty": "rd", "r": {"a": 0, "k": 5}},
          {"ty": "fl", "c": {"a": 0, "k": [0.35, 0.85, 0.95, 1]}, "o": {"a": 0, "k": 100}},
          {"ty": "rp", "c": {"a": 0, "k": 4}, "o": {"a": 0, "k": 0}, "m": 1,
           "tr": {"p": {"a": 0, "k": [26, 0]}, "a": {"a": 0, "k": [0, 0]},
                  "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0},
                  "so": {"a": 0, "k": 100}, "eo": {"a": 0, "k": 25}}},
          {"ty": "tr", "p": {"a": 0, "k": [58, 210]}, "a": {"a": 0, "k": [0, 0]},
           "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}}
        ]
      }]
    },
    {
      "ind": 9, "ty": 4, "nm": "Masked Band", "ip": 0, "op": 61,
      "ks": {"p": {"a": 0, "k": [0, 0, 0]}, "a": {"a": 0, "k": [0, 0, 0]},
             "s": {"a": 0, "k": [100, 100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}},
      "hasMask": true,
      "masksProperties": [{
        "nm": "Band Window", "inv": false, "mode": "i",
        "pt": {"a": 0, "k": {"v": [[40, 165], [260, 165], [260, 190], [40, 190]],
                              "i": [[0, 0], [0, 0], [0, 0], [0, 0]],
                              "o": [[0, 0], [0, 0], [0, 0], [0, 0]], "c": true}},
        "o": {"a": 0, "k": 100}, "x": {"a": 0, "k": 0}
      }],
      "shapes": [{
        "ty": "gr", "it": [
          {"ty": "rc", "p": {"a": 0, "k": [150, 178]}, "s": {"a": 0, "k": [220, 36]}, "r": {"a": 0, "k": 0}},
          {"ty": "fl", "c": {"a": 0, "k": [0.95, 0.4, 0.55, 1]}, "o": {"a": 0, "k": 75}},
          {"ty": "tr", "p": {"a": 0, "k": [0, 0]}, "a": {"a": 0, "k": [0, 0]},
           "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}}
        ]
      }]
    },
    {
      "ind": 1, "ty": 1, "nm": "Background", "ip": 0, "op": 61,
      "sc": [0.035, 0.055, 0.11, 1], "sw": 300, "sh": 240,
      "ks": {"p": {"a": 0, "k": [150, 120, 0]}}
    },
    {
      "ind": 2, "ty": 4, "nm": "Trim Ring", "ip": 0, "op": 61,
      "ks": {
        "p": {"a": 0, "k": [150, 120, 0]},
        "a": {"a": 0, "k": [0, 0, 0]},
        "s": {"a": 0, "k": [100, 100, 100]},
        "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}
      },
      "shapes": [{
        "ty": "gr", "it": [
          {"ty": "el", "p": {"a": 0, "k": [0, 0]}, "s": {"a": 0, "k": [156, 156]}},
          {"ty": "tm",
           "s": {"a": 1, "k": [{"t": 0, "s": [0], "o": {"x": 0.4, "y": 0}, "i": {"x": 0.6, "y": 1}},
                              {"t": 60, "s": [70]}]},
           "e": {"a": 1, "k": [{"t": 0, "s": [55], "o": {"x": 0.4, "y": 0}, "i": {"x": 0.6, "y": 1}},
                              {"t": 60, "s": [125]}]},
           "o": {"a": 0, "k": 0}, "m": 1},
          {"ty": "gs", "t": 1,
           "g": {"p": 3, "k": {"a": 0, "k": [0, 0.0, 0.82, 1.0, 0.5, 0.55, 0.25, 1.0, 1, 1.0, 0.25, 0.65]}},
           "s": {"a": 0, "k": [-78, -78]}, "e": {"a": 0, "k": [78, 78]},
           "w": {"a": 0, "k": 6}, "o": {"a": 0, "k": 100}, "lc": 2, "lj": 2, "ml": 4},
          {"ty": "tr", "p": {"a": 0, "k": [0, 0]}, "a": {"a": 0, "k": [0, 0]},
           "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}}
        ]
      }]
    },
    {
      "ind": 3, "ty": 4, "nm": "Gradient Star", "ip": 0, "op": 61, "parent": 5,
      "ks": {
        "p": {"a": 0, "k": [0, 0, 0]}, "a": {"a": 0, "k": [0, 0, 0]},
        "s": {"a": 1, "k": [{"t": 0, "s": [100, 100, 100], "o": {"x": 0.42, "y": 0}, "i": {"x": 0.58, "y": 1}},
                            {"t": 30, "s": [112, 112, 100], "o": {"x": 0.42, "y": 0}, "i": {"x": 0.58, "y": 1}},
                            {"t": 60, "s": [100, 100, 100]}]},
        "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}
      },
      "shapes": [{
        "ty": "gr", "it": [
          {"ty": "sr", "sy": 1, "pt": {"a": 0, "k": 5},
           "p": {"a": 0, "k": [0, 0]}, "r": {"a": 0, "k": 0},
           "or": {"a": 0, "k": 44}, "ir": {"a": 0, "k": 19},
           "os": {"a": 0, "k": 0}, "is": {"a": 0, "k": 0}},
          {"ty": "st", "c": {"a": 0, "k": [1, 1, 1, 1]}, "o": {"a": 0, "k": 85},
           "w": {"a": 0, "k": 2}, "lc": 2, "lj": 2, "ml": 4},
          {"ty": "gf", "t": 1,
           "g": {"p": 3, "k": {"a": 0, "k": [0, 0.05, 0.9, 0.95, 0.5, 0.45, 0.35, 1.0, 1, 0.98, 0.35, 0.6]}},
           "s": {"a": 0, "k": [-44, -44]}, "e": {"a": 0, "k": [44, 44]},
           "o": {"a": 0, "k": 100}, "r": 1},
          {"ty": "tr", "p": {"a": 0, "k": [0, 0]}, "a": {"a": 0, "k": [0, 0]},
           "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}}
        ]
      }]
    },
    {
      "ind": 4, "ty": 4, "nm": "Orbiting Dot", "ip": 0, "op": 61,
      "ks": {
        "p": {"a": 1, "k": [
          {"t": 0,  "s": [150, 42, 0],  "to": [50, 0, 0],   "ti": [-50, 0, 0]},
          {"t": 30, "s": [150, 198, 0], "to": [-50, 0, 0],  "ti": [50, 0, 0]},
          {"t": 60, "s": [150, 42, 0]}
        ]},
        "a": {"a": 0, "k": [0, 0, 0]}, "s": {"a": 0, "k": [100, 100, 100]},
        "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}
      },
      "shapes": [{
        "ty": "gr", "it": [
          {"ty": "el", "p": {"a": 0, "k": [0, 0]}, "s": {"a": 0, "k": [18, 18]}},
          {"ty": "fl", "c": {"a": 0, "k": [0.45, 1.0, 0.75, 1]}, "o": {"a": 0, "k": 100}},
          {"ty": "tr", "p": {"a": 0, "k": [0, 0]}, "a": {"a": 0, "k": [0, 0]},
           "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}}
        ]
      }]
    },
    {
      "ind": 5, "ty": 3, "nm": "Star Parent", "ip": 0, "op": 61,
      "ks": {
        "p": {"a": 0, "k": [150, 120, 0]}, "a": {"a": 0, "k": [0, 0, 0]},
        "s": {"a": 0, "k": [100, 100, 100]},
        "r": {"a": 1, "k": [{"t": 0, "s": [0], "o": {"x": 0.25, "y": 0.1}, "i": {"x": 0.75, "y": 0.9}},
                            {"t": 60, "s": [360]}]},
        "o": {"a": 0, "k": 100}
      }
    }
  ]
}"#;

/// 演示视图：共享播放器状态，键盘控件直接修改播放器。
struct LottieDemo {
    /// 共享 Lottie 播放器。
    player: Rc<RefCell<LottiePlayer>>,
    /// 键盘焦点句柄。
    focus: FocusHandle,
}

impl LottieDemo {
    /// 处理播放器控制按键。
    fn on_key(&mut self, key: Keystroke) {
        let mut player = self.player.borrow_mut();
        match key.key.as_str() {
            "space" => player.toggle(),
            "l" => {
                let looping = player.is_looping();
                player.set_looping(!looping);
            }
            "left" => {
                let frame = player.frame();
                player.seek(frame - 5.0);
            }
            "right" => {
                let frame = player.frame();
                player.seek(frame + 5.0);
            }
            "1" => player.set_speed(0.5),
            "2" => player.set_speed(1.0),
            "3" => player.set_speed(2.0),
            "r" => {
                player.seek(0.0);
                player.set_speed(1.0);
                player.play();
            }
            _ => {}
        }
    }
}

impl Render for LottieDemo {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();
        let (frame, playing, looping, speed, shapes, texts, layers, progress) = {
            let player = self.player.borrow();
            let evaluated = player.evaluate();
            (
                player.frame(),
                player.is_playing(),
                player.is_looping(),
                player.speed(),
                evaluated.shapes.len(),
                evaluated.texts.len(),
                evaluated.layers.len(),
                player.progress(),
            )
        };
        let status = if playing { "播放中" } else { "已暂停" };
        let loop_text = if looping { "循环" } else { "单次" };
        let title: SharedString = format!(
            "Lottie 子集管线 · 第 {frame:.1} 帧 · {shapes} 条路径 · {texts} 文本 · {layers} 图层"
        )
        .into();

        div()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .p_5()
            .bg(rgb(0x070a16))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {
                this.on_key(event.keystroke.clone());
                cx.stop_propagation();
            }))
            .child(div().text_lg().text_color(rgb(0xf4f6ff)).child(title))
            .child(
                LottieView::new(Rc::clone(&self.player))
                    .w(px(300.0))
                    .h(px(240.0))
                    .rounded(px(12.0))
                    .overflow_hidden(),
            )
            .child(div().text_sm().text_color(rgb(0x9aa4bf)).child(format!(
                "{status} · {loop_text} · {speed:.1}× · 进度 {:.0}%",
                progress * 100.0
            )))
            .child(
                div().text_xs().text_color(rgb(0x6f7b9e)).child(
                    "空格：播放/暂停 · L：循环 · ←/→：逐 5 帧 · 1/2/3：0.5×/1×/2× · R：重开",
                ),
            )
    }
}

fn main() {
    rgpui_platform::application().run(|cx: &mut App| {
        rgpui::theme::init(cx);
        let bounds = Bounds::centered(None, size(px(440.0), px(420.0)), cx);
        let composition = LottieComposition::from_json(DEMO_LOTTIE).unwrap();
        let player = Rc::new(RefCell::new(LottiePlayer::new(composition)));
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("rgpui-render · Lottie 播放器".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| {
                cx.new(|cx| {
                    let focus = cx.focus_handle();
                    window.focus(&focus, cx);
                    LottieDemo {
                        player: Rc::clone(&player),
                        focus,
                    }
                })
            },
        )
        .unwrap();
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 内置 Lottie 合成解析成功，并覆盖渐变、修剪路径、父子变换与 Phase 2 特性。
    #[test]
    fn demo_composition_parses_and_evaluates() {
        let composition = LottieComposition::from_json(DEMO_LOTTIE).unwrap();
        assert_eq!((composition.width, composition.height), (300.0, 240.0));
        assert_eq!(composition.duration_frames(), 60.0);
        assert_eq!(composition.assets.len(), 1);
        let frame = composition.evaluate(12.0);
        assert!(
            frame.shapes.len() >= 8,
            "实际形状数：{}",
            frame.shapes.len()
        );
        assert_eq!(frame.texts.len(), 1);
        assert_eq!(frame.texts[0].text, "LOTTIE · PHASE 2");
        assert!(frame.layers.iter().any(|layer| !layer.masks.is_empty()));
        assert_eq!(frame, composition.evaluate(12.0));
        // 全部路径坐标应有限且落在合成范围的合理邻域内，避免变换/切分产生 NaN。
        for shape in &frame.shapes {
            for subpath in &shape.path.subpaths {
                for segment in &subpath.segments {
                    for point in [segment.p0, segment.c1, segment.c2, segment.p3] {
                        assert!(point[0].is_finite() && point[1].is_finite());
                        assert!((-50.0..=350.0).contains(&point[0]));
                        assert!((-50.0..=290.0).contains(&point[1]));
                    }
                }
            }
        }
    }

    /// 播放器确定性推进，按键控制状态正确。
    #[test]
    fn player_controls_are_deterministic() {
        let composition = LottieComposition::from_json(DEMO_LOTTIE).unwrap();
        let mut player = LottiePlayer::new(composition);
        player.advance(0.25);
        assert!((player.frame() - 7.5).abs() < 1e-4);
        player.pause();
        let frozen = player.frame();
        player.advance(1.0);
        assert_eq!(player.frame(), frozen);
        player.seek(player.frame() + 5.0);
        assert!((player.frame() - 12.5).abs() < 1e-4);
    }
}
