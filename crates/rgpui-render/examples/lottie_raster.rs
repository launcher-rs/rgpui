//! Lottie 高级图层演示：内嵌 PNG 图片层、矢量遮罩、混合模式、图层效果与文本层。
//!
//! 需要 `--features lottie-raster`：
//!
//! ```text
//! cargo run -p rgpui-render --features lottie-raster --example lottie_raster
//! ```

#![cfg_attr(target_family = "wasm", no_main)]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use rgpui::prelude::*;
use rgpui::{
    App, Bounds, Context, FocusHandle, KeyDownEvent, Keystroke, Render, SharedString,
    TitlebarOptions, Window, WindowBounds, WindowOptions, div, px, rgb, size,
};
use rgpui_render::{LottieAsset, LottieComposition, LottiePlayer, LottieView, decode_lottie_image};

/// 内嵌 1×1 PNG（base64），用于演示 `assets` 中的图片资源解码。
const EMBEDDED_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

/// 内置 Lottie 合成：240×180、60 帧 @ 30fps。
fn advanced_lottie() -> String {
    r#"{
  "v": "5.7.4", "fr": 30, "ip": 0, "op": 60, "w": 240, "h": 180,
  "nm": "rgpui-render Lottie Advanced",
  "assets": [{
    "id": "img_0", "w": 1, "h": 1, "e": 1,
    "p": "data:image/png;base64,IMAGE_TOKEN"
  }],
  "layers": [
    {
      "ind": 1, "ty": 5, "nm": "Caption", "ip": 0, "op": 61,
      "ks": {"p": {"a": 0, "k": [120, 24, 0]}, "a": {"a": 0, "k": [0, 0, 0]},
             "s": {"a": 0, "k": [100, 100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}},
      "t": {"d": {"k": [{"t": 0, "s": {
        "t": "IMAGE + MASK + FX", "f": ".SystemUIFont", "s": 16, "j": 2, "lh": 20,
        "fc": [0.95, 0.96, 1.0, 1]
      }}]}}
    },
    {
      "ind": 2, "ty": 4, "nm": "Masked Ribbon", "ip": 0, "op": 61,
      "ks": {"p": {"a": 0, "k": [0, 0, 0]}, "a": {"a": 0, "k": [0, 0, 0]},
             "s": {"a": 0, "k": [100, 100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}},
      "hasMask": true,
      "masksProperties": [{
        "nm": "Ribbon Window", "inv": false, "mode": "i",
        "pt": {"a": 0, "k": {"v": [[30, 120], [210, 120], [210, 146], [30, 146]],
                              "i": [[0, 0], [0, 0], [0, 0], [0, 0]],
                              "o": [[0, 0], [0, 0], [0, 0], [0, 0]], "c": true}},
        "o": {"a": 0, "k": 100}, "x": {"a": 0, "k": 0}
      }],
      "shapes": [{
        "ty": "gr", "it": [
          {"ty": "rc", "p": {"a": 0, "k": [120, 133]}, "s": {"a": 0, "k": [190, 48]}, "r": {"a": 0, "k": 0}},
          {"ty": "fl", "c": {"a": 0, "k": [0.2, 0.85, 0.7, 1]}, "o": {"a": 0, "k": 100}},
          {"ty": "tr", "p": {"a": 0, "k": [0, 0]}, "a": {"a": 0, "k": [0, 0]},
           "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}}
        ]
      }]
    },
    {
      "ind": 3, "ty": 2, "nm": "Embedded Image", "refId": "img_0", "ip": 0, "op": 61,
      "ks": {
        "p": {"a": 1, "k": [{"t": 0, "s": [60, 80, 0], "o": {"x": 0.42, "y": 0}, "i": {"x": 0.58, "y": 1}},
                            {"t": 60, "s": [180, 80, 0]}]},
        "a": {"a": 0, "k": [0, 0, 0]}, "s": {"a": 0, "k": [6400, 6400, 100]},
        "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}
      }
    },
    {
      "ind": 4, "ty": 4, "nm": "Repeater Dots", "ip": 0, "op": 61,
      "ks": {"p": {"a": 0, "k": [0, 0, 0]}, "a": {"a": 0, "k": [0, 0, 0]},
             "s": {"a": 0, "k": [100, 100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}},
      "shapes": [{
        "ty": "gr", "it": [
          {"ty": "el", "p": {"a": 0, "k": [0, 0]}, "s": {"a": 0, "k": [10, 10]}},
          {"ty": "fl", "c": {"a": 0, "k": [1.0, 0.45, 0.55, 1]}, "o": {"a": 0, "k": 100}},
          {"ty": "rp", "c": {"a": 0, "k": 5}, "o": {"a": 0, "k": 0}, "m": 1,
           "tr": {"p": {"a": 0, "k": [22, 0]}, "a": {"a": 0, "k": [0, 0]},
                  "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0},
                  "so": {"a": 0, "k": 100}, "eo": {"a": 0, "k": 20}}},
          {"ty": "tr", "p": {"a": 0, "k": [76, 160]}, "a": {"a": 0, "k": [0, 0]},
           "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}}
        ]
      }]
    },
    {
      "ind": 5, "ty": 4, "nm": "Dashed Orbit", "bm": 2, "ip": 0, "op": 61,
      "ks": {"p": {"a": 0, "k": [0, 0, 0]}, "a": {"a": 0, "k": [0, 0, 0]},
             "s": {"a": 0, "k": [100, 100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}},
      "ef": [{"ty": 29, "en": 1, "nm": "Gaussian Blur",
              "ef": [{"ty": 0, "nm": "Blurriness", "v": {"a": 0, "k": 1.5}}]}],
      "shapes": [{
        "ty": "gr", "it": [
          {"ty": "el", "p": {"a": 0, "k": [120, 80]}, "s": {"a": 0, "k": [96, 96]}},
          {"ty": "st", "c": {"a": 0, "k": [0.4, 0.85, 1.0, 1]}, "o": {"a": 0, "k": 100},
           "w": {"a": 0, "k": 3}, "lc": 2, "lj": 2,
           "d": [{"n": "d", "v": {"a": 0, "k": 12}}, {"n": "g", "v": {"a": 0, "k": 8}},
                 {"n": "o", "v": {"a": 1, "k": [{"t": 0, "s": [0]}, {"t": 60, "s": [60]}]}}]},
          {"ty": "tr", "p": {"a": 0, "k": [0, 0]}, "a": {"a": 0, "k": [0, 0]},
           "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}}
        ]
      }]
    },
    {
      "ind": 6, "ty": 4, "nm": "Shadow Orb", "bm": 2, "ip": 0, "op": 61,
      "ks": {"p": {"a": 0, "k": [0, 0, 0]}, "a": {"a": 0, "k": [0, 0, 0]},
             "s": {"a": 0, "k": [100, 100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}},
      "ef": [{"ty": 25, "en": 1, "nm": "Drop Shadow", "ef": [
        {"ty": 2, "nm": "Shadow Color", "v": {"a": 0, "k": [1.0, 0.3, 0.6, 1]}},
        {"ty": 0, "nm": "Opacity", "v": {"a": 0, "k": 85}},
        {"ty": 0, "nm": "Direction", "v": {"a": 0, "k": 90}},
        {"ty": 0, "nm": "Distance", "v": {"a": 0, "k": 8}},
        {"ty": 0, "nm": "Softness", "v": {"a": 0, "k": 6}}
      ]}],
      "shapes": [{
        "ty": "gr", "it": [
          {"ty": "el", "p": {"a": 0, "k": [120, 80]}, "s": {"a": 0, "k": [34, 34]}},
          {"ty": "fl", "c": {"a": 0, "k": [1.0, 0.92, 0.55, 1]}, "o": {"a": 0, "k": 100}},
          {"ty": "tr", "p": {"a": 0, "k": [0, 0]}, "a": {"a": 0, "k": [0, 0]},
           "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}}
        ]
      }]
    },
    {
      "ind": 7, "ty": 1, "nm": "Background", "ip": 0, "op": 61,
      "sc": [0.04, 0.06, 0.12, 1], "sw": 240, "sh": 180,
      "ks": {"p": {"a": 0, "k": [120, 90, 0]}}
    }
  ]
}"#
    .replace("IMAGE_TOKEN", EMBEDDED_PNG)
}

/// 演示视图：共享播放器状态，绑定内嵌图片解码器。
struct RasterDemo {
    /// 共享 Lottie 播放器。
    player: Rc<RefCell<LottiePlayer>>,
    /// 当前合成的资产表（供图片层解析）。
    assets: Vec<LottieAsset>,
    /// 键盘焦点句柄。
    focus: FocusHandle,
}

impl RasterDemo {
    /// 处理播放器控制按键。
    fn on_key(&mut self, key: Keystroke) {
        let mut player = self.player.borrow_mut();
        match key.key.as_str() {
            "space" => player.toggle(),
            "left" => {
                let frame = player.frame();
                player.seek(frame - 5.0);
            }
            "right" => {
                let frame = player.frame();
                player.seek(frame + 5.0);
            }
            "r" => {
                player.seek(0.0);
                player.play();
            }
            _ => {}
        }
    }

    /// 按资源 ID 解码内嵌 PNG 为 `RenderImage`。
    fn resolve_image(assets: &[LottieAsset], asset_id: &str) -> Option<Arc<rgpui::RenderImage>> {
        assets
            .iter()
            .find(|asset| matches!(asset, LottieAsset::Image { id, .. } if id == asset_id))
            .and_then(decode_lottie_image)
    }
}

impl Render for RasterDemo {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();
        let (frame, playing, shapes, texts, images, masks, effects, blended) = {
            let player = self.player.borrow();
            let evaluated = player.evaluate();
            (
                player.frame(),
                player.is_playing(),
                evaluated.shapes.len(),
                evaluated.texts.len(),
                evaluated.images.len(),
                evaluated
                    .layers
                    .iter()
                    .map(|layer| layer.masks.len())
                    .sum::<usize>(),
                evaluated
                    .layers
                    .iter()
                    .map(|layer| layer.effects.len())
                    .sum::<usize>(),
                evaluated
                    .layers
                    .iter()
                    .filter(|layer| layer.blend_mode != rgpui_render::LottieBlendMode::Normal)
                    .count(),
            )
        };
        let status = if playing { "播放中" } else { "已暂停" };
        let title: SharedString =
            format!("Lottie 图片 + 遮罩 + 混合/效果 · 第 {frame:.1} 帧 · {status}").into();
        let assets = self.assets.clone();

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
                    .with_images(move |draw| Self::resolve_image(&assets, &draw.asset_id))
                    .w(px(240.0))
                    .h(px(180.0))
                    .rounded(px(12.0))
                    .overflow_hidden(),
            )
            .child(div().text_sm().text_color(rgb(0x9aa4bf)).child(format!(
                "路径 {shapes} · 文本 {texts} · 图片 {images} · 遮罩 {masks} · 效果 {effects} · 混合层 {blended}"
            )))
            .child(
                div().text_xs().text_color(rgb(0x6f7b9e)).child(
                    "空格：播放/暂停 · ←/→：逐 5 帧 · R：重开（需 --features lottie-raster）",
                ),
            )
    }
}

fn main() {
    rgpui_platform::application().run(|cx: &mut App| {
        rgpui::theme::init(cx);
        let bounds = Bounds::centered(None, size(px(380.0), px(360.0)), cx);
        let composition = LottieComposition::from_json(&advanced_lottie()).unwrap();
        let assets = composition.assets.clone();
        let player = Rc::new(RefCell::new(LottiePlayer::new(composition)));
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("rgpui-render · Lottie 高级图层".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| {
                cx.new(|cx| {
                    let focus = cx.focus_handle();
                    window.focus(&focus, cx);
                    RasterDemo {
                        player: Rc::clone(&player),
                        assets,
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

    /// 内嵌 PNG 资源可解码为 RenderImage，帧求值包含图片/文本/遮罩且确定性。
    #[test]
    fn advanced_composition_decodes_embedded_image_and_masks() {
        let composition = LottieComposition::from_json(&advanced_lottie()).unwrap();
        assert_eq!(composition.assets.len(), 1);
        let image = composition
            .assets
            .iter()
            .find_map(decode_lottie_image)
            .expect("内嵌 PNG 应成功解码");
        assert_eq!(
            image.size(0),
            rgpui::size(rgpui::DevicePixels(1), rgpui::DevicePixels(1))
        );
        assert!(rgpui_render::decode_embedded_base64(EMBEDDED_PNG).is_some());

        let frame = composition.evaluate(15.0);
        assert_eq!(frame.images.len(), 1);
        assert_eq!(frame.images[0].asset_id, "img_0");
        assert_eq!(frame.texts.len(), 1);
        assert_eq!(frame.texts[0].text, "IMAGE + MASK + FX");
        assert!(frame.layers.iter().any(|layer| !layer.masks.is_empty()));
        assert!(frame.shapes.len() > 8, "虚线描边应拆为多段路径");
        assert_eq!(
            frame
                .layers
                .iter()
                .map(|layer| layer.effects.len())
                .sum::<usize>(),
            2
        );
        assert_eq!(
            frame
                .layers
                .iter()
                .filter(|layer| layer.blend_mode != rgpui_render::LottieBlendMode::Normal)
                .count(),
            2
        );
        assert_eq!(frame, composition.evaluate(15.0));
    }
}
