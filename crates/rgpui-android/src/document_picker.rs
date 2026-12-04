//! Android Storage Access Framework 文件/目录选择桥接。

use anyhow::Result;
#[cfg(target_os = "android")]
use anyhow::anyhow;
use futures::channel::oneshot;
use rgpui::PathPromptOptions;
use std::path::PathBuf;

/// 打开文件/目录选择器，返回异步结果。
pub fn prompt(options: PathPromptOptions) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
    let (sender, receiver) = oneshot::channel();
    #[cfg(target_os = "android")]
    std::thread::spawn(move || {
        let result = if options.files && options.directories {
            Err(anyhow!("Android 文件选择暂不支持同时选择文件和目录"))
        } else if options.directories {
            pick_directory().map_err(anyhow::Error::msg)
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
        let class = super::bridge::find_app_class(env, "launcher.rgpui.GpuiPathPicker")?;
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
        let mut paths = Vec::with_capacity(len);
        for index in 0..len {
            let element: JObject = array
                .get_element(env, index)
                .map_err(|error| error.to_string())?;
            paths.push(PathBuf::from(super::bridge::get_string(env, &element)));
        }
        Ok((!paths.is_empty()).then_some(paths))
    })
}

#[cfg(target_os = "android")]
fn pick_directory() -> std::result::Result<Option<Vec<PathBuf>>, String> {
    use jni::objects::{JObject, JObjectArray, JValue};

    super::bridge::with_env(|env| {
        let activity = super::bridge::activity(env)?;
        let class = super::bridge::find_app_class(env, "launcher.rgpui.GpuiPathPicker")?;
        let result = env
            .call_static_method(
                &class,
                jni::jni_str!("openDirectory"),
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
        let array = unsafe { JObjectArray::<JObject>::from_raw(env, result.as_raw()) };
        let len = array.len(env).map_err(|error| error.to_string())?;
        let mut paths = Vec::with_capacity(len);
        for index in 0..len {
            let element: JObject = array
                .get_element(env, index)
                .map_err(|error| error.to_string())?;
            paths.push(PathBuf::from(super::bridge::get_string(env, &element)));
        }
        Ok((!paths.is_empty()).then_some(paths))
    })
}

/// 创建可写的“保存”路径（Android 无原生 PathBuf 语义的 ACTION_CREATE_DOCUMENT 直通）。
///
/// 返回应用外部文件目录下的路径，调用方可直接写入；如需导出到公共存储，
/// 后续可由应用再做分享/复制。
pub fn prompt_for_new_path(
    _directory: &std::path::Path,
    suggested_name: Option<&str>,
) -> oneshot::Receiver<Result<Option<PathBuf>>> {
    let (sender, receiver) = oneshot::channel();
    let suggested = suggested_name.unwrap_or("export.bin").to_string();
    #[cfg(target_os = "android")]
    std::thread::spawn(move || {
        let result = create_export_path(&suggested)
            .map(Some)
            .map_err(anyhow::Error::msg);
        let _ = sender.send(result);
    });
    #[cfg(not(target_os = "android"))]
    {
        let _ = suggested;
        let _ = sender.send(Ok(None));
    }
    receiver
}

#[cfg(target_os = "android")]
fn create_export_path(suggested_name: &str) -> std::result::Result<PathBuf, String> {
    use jni::objects::JValue;
    let safe = suggested_name.replace(['/', '\\', '\0'], "_");
    let safe = if safe.is_empty() || safe == "." || safe == ".." {
        "export.bin".to_string()
    } else {
        safe
    };
    super::bridge::with_env(|env| {
        let activity = super::bridge::activity(env)?;
        let dir_type = env.new_string("Documents").map_err(|e| e.to_string())?;
        let dir_obj = env
            .call_method(
                &activity,
                jni::jni_str!("getExternalFilesDir"),
                jni::jni_sig!("(Ljava/lang/String;)Ljava/io/File;"),
                &[JValue::Object(&dir_type)],
            )
            .and_then(|v| v.l())
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })?;
        let dir_obj = if dir_obj.is_null() {
            env.call_method(
                &activity,
                jni::jni_str!("getCacheDir"),
                jni::jni_sig!("()Ljava/io/File;"),
                &[],
            )
            .and_then(|v| v.l())
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })?
        } else {
            dir_obj
        };
        let path_obj = env
            .call_method(
                &dir_obj,
                jni::jni_str!("getAbsolutePath"),
                jni::jni_sig!("()Ljava/lang/String;"),
                &[],
            )
            .and_then(|v| v.l())
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })?;
        let base = super::bridge::get_string(env, &path_obj);
        let export_dir = PathBuf::from(base).join("exports");
        let _ = std::fs::create_dir_all(&export_dir);
        let mut path = export_dir.join(&safe);
        if path.exists() {
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("export")
                .to_string();
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| format!(".{s}"))
                .unwrap_or_default();
            for i in 1..1000u32 {
                let cand = export_dir.join(format!("{stem}-{i}{ext}"));
                if !cand.exists() {
                    path = cand;
                    break;
                }
            }
        }
        Ok(path)
    })
}
