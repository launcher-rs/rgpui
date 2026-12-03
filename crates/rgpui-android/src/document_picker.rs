//! Android Storage Access Framework 文件选择器桥接。
//!
//! 移植自 gpui-mobile 的 `src/android/document_picker.rs`，适配 rgpui 的
//! `PathPromptOptions`。SAF 返回的是 `content://` URI，不是可直接打开的文件
//! 路径；Java 侧 `GpuiPathPicker` 负责把选中的文档导入应用缓存目录并返回
//! 真实路径。等待 Activity 结果必须在工作线程上（原生事件线程等待会与
//! pause/resume 握手死锁）。

use anyhow::Result;
#[cfg(target_os = "android")]
use anyhow::anyhow;
use futures::channel::oneshot;
use rgpui::PathPromptOptions;
use std::path::PathBuf;

/// 发起文件选择，返回带结果的 oneshot 接收端。
pub fn prompt(options: PathPromptOptions) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
    let (sender, receiver) = oneshot::channel();
    #[cfg(target_os = "android")]
    std::thread::spawn(move || {
        let result = if !options.files || options.directories {
            Err(anyhow!(
                "Android 文件选择仅支持文件；目录 URI 不是文件系统路径"
            ))
        } else {
            pick_files(options.multiple).map_err(anyhow::Error::msg)
        };
        let _ = sender.send(result);
    });
    #[cfg(not(target_os = "android"))]
    {
        let _ = options;
        let _ = sender.send(Ok(None));
    }
    receiver
}

#[cfg(target_os = "android")]
fn pick_files(multiple: bool) -> std::result::Result<Option<Vec<PathBuf>>, String> {
    use jni::objects::{JObject, JObjectArray, JValue};

    super::bridge::with_env(|env| {
        let activity = super::bridge::activity(env)?;
        let class = super::bridge::find_app_class(env, "rs.rgpui.GpuiPathPicker")?;
        let result = env
            .call_static_method(
                &class,
                jni::jni_str!("openFiles"),
                jni::jni_sig!("(Landroid/app/Activity;Z)[Ljava/lang/String;"),
                &[JValue::Object(&activity), JValue::Bool(multiple)],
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
        let array = unsafe { JObjectArray::<JObject>::from_raw(env, result.as_raw()) };
        let len = array.len(env).map_err(|error| error.to_string())?;
        let mut paths = Vec::with_capacity(len as usize);
        for index in 0..len {
            let element: JObject = array
                .get_element(env, index)
                .map_err(|error| error.to_string())?;
            paths.push(PathBuf::from(super::bridge::get_string(env, &element)));
        }
        Ok((!paths.is_empty()).then_some(paths))
    })
}
