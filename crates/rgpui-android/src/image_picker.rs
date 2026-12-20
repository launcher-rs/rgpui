//! Android 图片选择/拍照桥接（RgpuiImagePicker）。

use anyhow::Result;
use futures::channel::oneshot;
#[cfg(target_os = "android")]
use rgpui::ImagePickSource;
use rgpui::{ImagePickOptions, PickedPath};
#[cfg(target_os = "android")]
use std::path::PathBuf;

/// 打开图片选择器（相册/相机），返回异步结果。
pub fn prompt(options: ImagePickOptions) -> oneshot::Receiver<Result<Option<Vec<PickedPath>>>> {
    let (sender, receiver) = oneshot::channel();
    #[cfg(target_os = "android")]
    std::thread::spawn(move || {
        let result = pick_images(options).map_err(anyhow::Error::msg);
        let _ = sender.send(result);
    });
    #[cfg(not(target_os = "android"))]
    {
        let _ = options;
        let _ = sender.send(Err(anyhow::anyhow!("当前平台暂不支持图片选择")));
    }
    receiver
}

#[cfg(target_os = "android")]
fn pick_images(options: ImagePickOptions) -> std::result::Result<Option<Vec<PickedPath>>, String> {
    use jni::objects::{JObject, JObjectArray, JValue};

    super::bridge::with_env(|env| {
        let activity = super::bridge::activity(env)?;
        let class = super::bridge::find_app_class(env, "launcher.rgpui.RgpuiImagePicker")?;

        if options.multiple && matches!(options.source, ImagePickSource::Gallery) {
            let result = env
                .call_static_method(
                    &class,
                    jni::jni_str!("pickMultiImage"),
                    jni::jni_sig!("(Landroid/app/Activity;)[Ljava/lang/String;"),
                    &[JValue::Object(&activity)],
                )
                .and_then(|value| value.l())
                .map_err(|error| {
                    env.exception_describe();
                    env.exception_clear();
                    error.to_string()
                })?;
            if result.is_null() {
                return Ok(None);
            }
            // SAFETY: `result` 是刚由 Java 方法返回且已判非空的局部引用，类型与
            // `JObjectArray<JObject>` 一致；`from_raw` 不接管所有权，使用期间 `env` 有效。
            let array = unsafe { JObjectArray::<JObject>::from_raw(env, result.as_raw()) };
            let len = array.len(env).map_err(|error| error.to_string())?;
            let mut out = Vec::with_capacity(len);
            for index in 0..len {
                let element: JObject = array
                    .get_element(env, index)
                    .map_err(|error| error.to_string())?;
                let path = super::bridge::get_string(env, &element);
                if !path.is_empty() {
                    out.push(PickedPath::local(PathBuf::from(path)));
                }
            }
            return Ok((!out.is_empty()).then_some(out));
        }

        let source = match options.source {
            ImagePickSource::Gallery => 0i32,
            ImagePickSource::Camera => 1i32,
        };
        let facing = if options.front_camera { 1i32 } else { 0i32 };
        let result = env
            .call_static_method(
                &class,
                jni::jni_str!("pickImage"),
                jni::jni_sig!("(Landroid/app/Activity;II)Ljava/lang/String;"),
                &[
                    JValue::Object(&activity),
                    JValue::Int(source),
                    JValue::Int(facing),
                ],
            )
            .and_then(|value| value.l())
            .map_err(|error| {
                env.exception_describe();
                env.exception_clear();
                error.to_string()
            })?;
        if result.is_null() {
            return Ok(None);
        }
        let path = super::bridge::get_string(env, &result);
        if path.is_empty() {
            return Ok(None);
        }
        Ok(Some(vec![PickedPath::local(PathBuf::from(path))]))
    })
}
