//! 多帧 PNG（APNG）解码辅助：把 APNG 解码为 BGRA 帧序列，供 `img()` 与剪贴板共用。

use std::io::Cursor;

use image::codecs::png::PngDecoder;
use image::{AnimationDecoder as _, Frame, ImageError};
use smallvec::SmallVec;

/// 解码 APNG 的全部帧（每帧 RGBA 转 BGRA，与 `RenderImage` 像素布局一致）。
///
/// - 返回 `Ok(None)` 表示输入不是 APNG（调用方按普通单帧 PNG 处理）；
/// - 返回 `Ok(Some(frames))` 表示输入是 APNG，个别损坏帧会被跳过，全部损坏时 `frames` 为空；
/// - 解析 PNG 头或动画控制块失败时返回错误。
pub(crate) fn decode_apng_frames(bytes: &[u8]) -> Result<Option<SmallVec<[Frame; 1]>>, ImageError> {
    let decoder = PngDecoder::new(Cursor::new(bytes))?;
    if !decoder.is_apng()? {
        return Ok(None);
    }
    let mut frames = SmallVec::new();
    for frame in decoder.apng()?.into_frames() {
        match frame {
            Ok(mut frame) => {
                // 与 GIF / WebP 多帧解码保持一致：RGBA -> BGRA。
                for pixel in frame.buffer_mut().chunks_exact_mut(4) {
                    pixel.swap(0, 2);
                }
                frames.push(frame);
            }
            Err(err) => {
                log::debug!("Skipping APNG frame due to decode error: {err}");
            }
        }
    }
    Ok(Some(frames))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::decode_apng_frames;
    use std::io::Cursor;

    /// 生成 2×1 两帧 APNG：第一帧红色、第二帧蓝色（RGBA 原始字节）。
    pub(crate) fn encode_test_apng() -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(Cursor::new(&mut bytes), 2, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_animated(2, 0).unwrap();
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_image_data(&[255, 0, 0, 255, 255, 0, 0, 255])
            .unwrap();
        writer.set_frame_delay(1, 10).unwrap();
        writer
            .write_image_data(&[0, 0, 255, 255, 0, 0, 255, 255])
            .unwrap();
        writer.finish().unwrap();
        bytes
    }

    /// 生成 2×1 普通 PNG（非 APNG），像素为绿色。
    pub(crate) fn encode_test_png() -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(Cursor::new(&mut bytes), 2, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_image_data(&[0, 255, 0, 255, 0, 255, 0, 255])
            .unwrap();
        writer.finish().unwrap();
        bytes
    }

    /// APNG 解码为全部帧并转为 BGRA；普通 PNG 返回 `None`。
    #[test]
    fn decodes_apng_frames_and_detects_plain_png() {
        let bytes = encode_test_apng();
        let frames = decode_apng_frames(&bytes)
            .unwrap()
            .expect("动画 PNG 应识别为 APNG");
        assert_eq!(frames.len(), 2);
        // 红色 RGBA [255,0,0,255] -> BGRA [0,0,255,255]。
        assert_eq!(
            frames[0].buffer().as_raw(),
            &[0, 0, 255, 255, 0, 0, 255, 255]
        );
        // 蓝色 RGBA [0,0,255,255] -> BGRA [255,0,0,255]。
        assert_eq!(
            frames[1].buffer().as_raw(),
            &[255, 0, 0, 255, 255, 0, 0, 255]
        );

        let plain = encode_test_png();
        assert!(decode_apng_frames(&plain).unwrap().is_none());
    }
}
