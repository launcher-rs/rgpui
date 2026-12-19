//! Android Storage Access Framework 文件/目录选择桥接。

use anyhow::Result;
#[cfg(target_os = "android")]
use anyhow::anyhow;
use futures::channel::oneshot;
use rgpui::{DirectoryEntry, PathPromptOptions};
#[cfg(target_os = "android")]
use std::path::PathBuf;

/// 打开文件/目录选择器，返回异步结果。
pub fn prompt(
    options: PathPromptOptions,
) -> oneshot::Receiver<Result<Option<Vec<rgpui::PickedPath>>>> {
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
fn pick_files(multiple: bool) -> std::result::Result<Option<Vec<rgpui::PickedPath>>, String> {
    use jni::objects::{JObject, JObjectArray, JValue};

    super::bridge::with_env(|env| {
        let activity = super::bridge::activity(env)?;
        let class = super::bridge::find_app_class(env, "launcher.rgpui.RgpuiPathPicker")?;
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
        // SAFETY: `result` 是刚由 Java 方法返回且已判非空的局部引用，类型与
        // `JObjectArray<JObject>` 一致；`from_raw` 不接管所有权，使用期间 `env` 有效。
        let array = unsafe { JObjectArray::<JObject>::from_raw(env, result.as_raw()) };
        let len = array.len(env).map_err(|error| error.to_string())?;
        let mut paths = Vec::with_capacity(len);
        for index in 0..len {
            let element: JObject = array
                .get_element(env, index)
                .map_err(|error| error.to_string())?;
            paths.push(rgpui::PickedPath::local(PathBuf::from(
                super::bridge::get_string(env, &element),
            )));
        }
        Ok((!paths.is_empty()).then_some(paths))
    })
}

#[cfg(target_os = "android")]
fn pick_directory() -> std::result::Result<Option<Vec<rgpui::PickedPath>>, String> {
    use jni::objects::{JObject, JObjectArray, JValue};

    super::bridge::with_env(|env| {
        let activity = super::bridge::activity(env)?;
        let class = super::bridge::find_app_class(env, "launcher.rgpui.RgpuiPathPicker")?;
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
        // SAFETY: `result` 是刚由 Java 方法返回且已判非空的局部引用，类型与
        // `JObjectArray<JObject>` 一致；`from_raw` 不接管所有权，使用期间 `env` 有效。
        let array = unsafe { JObjectArray::<JObject>::from_raw(env, result.as_raw()) };
        let len = array.len(env).map_err(|error| error.to_string())?;
        let mut paths = Vec::with_capacity(len);
        for index in 0..len {
            let element: JObject = array
                .get_element(env, index)
                .map_err(|error| error.to_string())?;
            paths.push(rgpui::PickedPath::local(PathBuf::from(
                super::bridge::get_string(env, &element),
            )));
        }
        Ok((!paths.is_empty()).then_some(paths))
    })
}

/// 打开“保存为”对话框，返回可写保存目标。
///
/// Android 优先使用 SAF `ACTION_CREATE_DOCUMENT`：调用方写入
/// [`rgpui::SavePath::path`] 指向的临时文件，完成后调用
/// [`rgpui::SavePath::commit`] 将内容导出到用户选择的 `content://` URI。
/// 若 SAF 不可用或失败，则回退到应用可写目录下的本地文件路径。
pub fn prompt_for_new_path(
    directory: &std::path::Path,
    suggested_name: Option<&str>,
) -> oneshot::Receiver<Result<Option<rgpui::SavePath>>> {
    let (sender, receiver) = oneshot::channel();
    let suggested = suggested_name.unwrap_or("export.bin").to_string();
    let directory = directory.to_path_buf();
    #[cfg(target_os = "android")]
    std::thread::spawn(move || {
        let result = create_save_target(&directory, &suggested).map_err(anyhow::Error::msg);
        let _ = sender.send(result);
    });
    #[cfg(not(target_os = "android"))]
    {
        let _ = (directory, suggested);
        let _ = sender.send(Ok(None));
    }
    receiver
}

#[cfg(target_os = "android")]
fn create_save_target(
    directory: &std::path::Path,
    suggested_name: &str,
) -> std::result::Result<Option<rgpui::SavePath>, String> {
    let safe = sanitize_file_name(suggested_name);
    match create_saf_document(&safe) {
        Ok(Some(uri)) => {
            let temp_path = create_temp_export_path(&safe)?;
            let commit_uri = uri.clone();
            let commit_path = temp_path.clone();
            // 用户在系统另存框里改过的名字才是文档真实文件名；拿不到时回退建议名。
            let display_name = query_display_name(&uri).unwrap_or_else(|| safe.clone());
            Ok(Some(
                rgpui::SavePath::with_commit(temp_path, move || {
                    write_uri(&commit_uri, &commit_path).map_err(anyhow::Error::msg)?;
                    let _ = std::fs::remove_file(&commit_path);
                    Ok(())
                })
                // 把 SAF URI 带回调用方：保存成功后记住该位置，后续保存直接写回。
                .with_target(uri)
                .with_display_name(display_name),
            ))
        }
        Ok(None) => Ok(None),
        Err(error) => {
            log::warn!("SAF ACTION_CREATE_DOCUMENT 失败，回退本地导出路径：{error}");
            create_local_export_path(directory, &safe)
                .map(|path| Some(rgpui::SavePath::local(path)))
        }
    }
}

/// 通过 ContentResolver 查询 SAF 文档显示名；provider 不支持时由 Java 侧从 URI 兜底。
#[cfg(target_os = "android")]
fn query_display_name(uri: &str) -> Option<String> {
    use jni::objects::JValue;

    super::bridge::with_env(|env| {
        let activity = super::bridge::activity(env)?;
        let class = super::bridge::find_app_class(env, "launcher.rgpui.RgpuiPathPicker")?;
        let uri_j = env.new_string(uri).map_err(|e| e.to_string())?;
        let result = env
            .call_static_method(
                &class,
                jni::jni_str!("displayName"),
                jni::jni_sig!("(Landroid/app/Activity;Ljava/lang/String;)Ljava/lang/String;"),
                &[JValue::Object(&activity), JValue::Object(&uri_j)],
            )
            .and_then(|v| v.l())
            .map_err(|e| {
                env.exception_describe();
                env.exception_clear();
                e.to_string()
            })?;
        if result.is_null() {
            return Ok(None);
        }
        Ok(Some(super::bridge::get_string(env, &result)))
    })
    .ok()
    .flatten()
}

#[cfg(target_os = "android")]
fn sanitize_file_name(name: &str) -> String {
    let safe = name.replace(['/', '\\', '\0'], "_");
    if safe.is_empty() || safe == "." || safe == ".." {
        "export.bin".to_string()
    } else {
        safe
    }
}

#[cfg(target_os = "android")]
fn guess_mime_type(name: &str) -> &'static str {
    let ext = std::path::Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "md" => "text/markdown",
        "json" => "application/json",
        "csv" => "text/csv",
        "xml" => "text/xml",
        "html" | "htm" => "text/html",
        "zip" => "application/zip",
        _ => "*/*",
    }
}

#[cfg(target_os = "android")]
fn create_saf_document(suggested_name: &str) -> std::result::Result<Option<String>, String> {
    use jni::objects::JValue;

    super::bridge::with_env(|env| {
        let activity = super::bridge::activity(env)?;
        let class = super::bridge::find_app_class(env, "launcher.rgpui.RgpuiPathPicker")?;
        let name = env
            .new_string(suggested_name)
            .map_err(|error| error.to_string())?;
        let mime = env
            .new_string(guess_mime_type(suggested_name))
            .map_err(|error| error.to_string())?;
        let result = env
            .call_static_method(
                &class,
                jni::jni_str!("createDocument"),
                jni::jni_sig!(
                    "(Landroid/app/Activity;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;"
                ),
                &[
                    JValue::Object(&activity),
                    JValue::Object(&name),
                    JValue::Object(&mime),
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
        Ok(Some(super::bridge::get_string(env, &result)))
    })
}

#[cfg(target_os = "android")]
fn write_uri(uri: &str, local_path: &std::path::Path) -> std::result::Result<(), String> {
    use jni::objects::JValue;

    super::bridge::with_env(|env| {
        let activity = super::bridge::activity(env)?;
        let class = super::bridge::find_app_class(env, "launcher.rgpui.RgpuiPathPicker")?;
        let uri = env.new_string(uri).map_err(|error| error.to_string())?;
        let path = env
            .new_string(local_path.to_string_lossy().as_ref())
            .map_err(|error| error.to_string())?;
        env.call_static_method(
            &class,
            jni::jni_str!("writeUri"),
            jni::jni_sig!("(Landroid/app/Activity;Ljava/lang/String;Ljava/lang/String;)V"),
            &[
                JValue::Object(&activity),
                JValue::Object(&uri),
                JValue::Object(&path),
            ],
        )
        .map_err(|error| {
            env.exception_describe();
            env.exception_clear();
            error.to_string()
        })?;
        Ok(())
    })
}

#[cfg(target_os = "android")]
fn create_temp_export_path(suggested_name: &str) -> std::result::Result<PathBuf, String> {
    let base = super::bridge::with_env(|env| {
        let activity = super::bridge::activity(env)?;
        let dir_obj = env
            .call_method(
                &activity,
                jni::jni_str!("getCacheDir"),
                jni::jni_sig!("()Ljava/io/File;"),
                &[],
            )
            .and_then(|v| v.l())
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })?;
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
        Ok(super::bridge::get_string(env, &path_obj))
    })?;
    let export_dir = PathBuf::from(base).join("rgpui-export-staging");
    std::fs::create_dir_all(&export_dir).map_err(|error| error.to_string())?;
    Ok(unique_path(&export_dir, suggested_name))
}

#[cfg(target_os = "android")]
fn create_local_export_path(
    directory: &std::path::Path,
    suggested_name: &str,
) -> std::result::Result<PathBuf, String> {
    use jni::objects::JValue;

    if directory.is_absolute() && !directory.as_os_str().is_empty() {
        if std::fs::create_dir_all(directory).is_ok() {
            let probe = directory.join(".rgpui-write-probe");
            let writable = std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&probe)
                .is_ok();
            let _ = std::fs::remove_file(&probe);
            if writable {
                return Ok(unique_path(directory, suggested_name));
            }
        }
    }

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
        Ok(unique_path(&export_dir, suggested_name))
    })
}

#[cfg(target_os = "android")]
fn unique_path(dir: &std::path::Path, safe_name: &str) -> PathBuf {
    let mut path = dir.join(safe_name);
    if !path.exists() {
        return path;
    }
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
        let cand = dir.join(format!("{stem}-{i}{ext}"));
        if !cand.exists() {
            path = cand;
            break;
        }
    }
    path
}

/// 列出目录条目。支持本地路径；Android 上支持 content:// tree/document URI。
pub fn list_directory(path: &std::path::Path) -> oneshot::Receiver<Result<Vec<DirectoryEntry>>> {
    let (sender, receiver) = oneshot::channel();
    let path_str = path.to_string_lossy().to_string();
    let path = path.to_path_buf();
    #[cfg(target_os = "android")]
    std::thread::spawn(move || {
        let result = if path_str.starts_with("content://") {
            list_content_uri_children(&path_str).map_err(anyhow::Error::msg)
        } else {
            rgpui::local_list_directory(&path).map_err(anyhow::Error::msg)
        };
        let _ = sender.send(result.map_err(anyhow::Error::msg));
    });
    #[cfg(not(target_os = "android"))]
    {
        let _ = path_str;
        let _ = sender.send(rgpui::local_list_directory(&path).map_err(anyhow::Error::msg));
    }
    receiver
}

#[cfg(target_os = "android")]
fn list_content_uri_children(uri: &str) -> std::result::Result<Vec<DirectoryEntry>, String> {
    use jni::objects::{JObject, JObjectArray, JValue};

    super::bridge::with_env(|env| {
        let activity = super::bridge::activity(env)?;
        let class = super::bridge::find_app_class(env, "launcher.rgpui.RgpuiPathPicker")?;
        let uri_j = env.new_string(uri).map_err(|e| e.to_string())?;
        let result = env
            .call_static_method(
                &class,
                jni::jni_str!("listChildren"),
                jni::jni_sig!("(Landroid/app/Activity;Ljava/lang/String;)[Ljava/lang/String;"),
                &[JValue::Object(&activity), JValue::Object(&uri_j)],
            )
            .and_then(|v| v.l())
            .map_err(|e| {
                env.exception_describe();
                env.exception_clear();
                e.to_string()
            })?;
        if result.is_null() {
            return Ok(Vec::new());
        }
        // SAFETY: `result` 是刚由 Java 方法返回且已判非空的局部引用，类型与
        // `JObjectArray<JObject>` 一致；`from_raw` 不接管所有权，使用期间 `env` 有效。
        let array = unsafe { JObjectArray::<JObject>::from_raw(env, result.as_raw()) };
        let len = array.len(env).map_err(|e| e.to_string())?;
        let mut entries = Vec::with_capacity(len);
        for i in 0..len {
            let element: JObject = array.get_element(env, i).map_err(|e| e.to_string())?;
            let line = super::bridge::get_string(env, &element);
            // 格式: name\tisDir\turi
            let mut parts = line.splitn(3, '\t');
            let name = parts.next().unwrap_or_default().to_string();
            let is_dir = parts.next().unwrap_or("false") == "true";
            let child_uri = parts.next().unwrap_or_default().to_string();
            if child_uri.is_empty() {
                continue;
            }
            entries.push(DirectoryEntry {
                path: rgpui::PickedPath::local(std::path::PathBuf::from(child_uri)),
                name,
                is_dir,
            });
        }
        entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
        Ok(entries)
    })
}

/// 读取文件字节。支持本地路径；Android 上支持 content:// URI。
pub fn read_file(path: &std::path::Path) -> oneshot::Receiver<Result<Vec<u8>>> {
    let (sender, receiver) = oneshot::channel();
    let path_str = path.to_string_lossy().to_string();
    let path = path.to_path_buf();
    #[cfg(target_os = "android")]
    std::thread::spawn(move || {
        let result = if path_str.starts_with("content://") {
            read_content_uri(&path_str).map_err(anyhow::Error::msg)
        } else {
            std::fs::read(&path).map_err(anyhow::Error::msg)
        };
        let _ = sender.send(result.map_err(anyhow::Error::msg));
    });
    #[cfg(not(target_os = "android"))]
    {
        let _ = path_str;
        let _ = sender.send(std::fs::read(&path).map_err(anyhow::Error::msg));
    }
    receiver
}

#[cfg(target_os = "android")]
fn read_content_uri(uri: &str) -> std::result::Result<Vec<u8>, String> {
    use jni::objects::JValue;

    super::bridge::with_env(|env| {
        let activity = super::bridge::activity(env)?;
        let class = super::bridge::find_app_class(env, "launcher.rgpui.RgpuiPathPicker")?;
        let uri_j = env.new_string(uri).map_err(|e| e.to_string())?;
        let result = env
            .call_static_method(
                &class,
                jni::jni_str!("readUri"),
                jni::jni_sig!("(Landroid/app/Activity;Ljava/lang/String;)[B"),
                &[JValue::Object(&activity), JValue::Object(&uri_j)],
            )
            .and_then(|v| v.l())
            .map_err(|e| {
                env.exception_describe();
                env.exception_clear();
                e.to_string()
            })?;
        if result.is_null() {
            return Ok(Vec::new());
        }
        // SAFETY: `result` 是 `readUriBytes` 返回且已判非空的 `byte[]` 局部引用；
        // `from_raw` 不接管所有权，使用期间 `env` 有效。
        let array = unsafe { jni::objects::JByteArray::from_raw(env, result.as_raw()) };
        env.convert_byte_array(&array).map_err(|e| e.to_string())
    })
}

/// 写入文件字节。支持本地路径；Android 上支持 content:// URI。
pub fn write_file(path: &std::path::Path, contents: Vec<u8>) -> oneshot::Receiver<Result<()>> {
    let (sender, receiver) = oneshot::channel();
    let path_str = path.to_string_lossy().to_string();
    let path = path.to_path_buf();
    #[cfg(target_os = "android")]
    std::thread::spawn(move || {
        let result = if path_str.starts_with("content://") {
            write_content_uri(&path_str, &contents).map_err(anyhow::Error::msg)
        } else {
            std::fs::write(&path, &contents).map_err(anyhow::Error::msg)
        };
        let _ = sender.send(result.map_err(anyhow::Error::msg));
    });
    #[cfg(not(target_os = "android"))]
    {
        let _ = path_str;
        let _ = sender.send(std::fs::write(&path, &contents).map_err(anyhow::Error::msg));
    }
    receiver
}

#[cfg(target_os = "android")]
fn write_content_uri(uri: &str, contents: &[u8]) -> std::result::Result<(), String> {
    use jni::objects::JValue;

    super::bridge::with_env(|env| {
        let activity = super::bridge::activity(env)?;
        let class = super::bridge::find_app_class(env, "launcher.rgpui.RgpuiPathPicker")?;
        let uri_j = env.new_string(uri).map_err(|e| e.to_string())?;
        let bytes = env
            .byte_array_from_slice(contents)
            .map_err(|e| e.to_string())?;
        // SAFETY: `bytes` 是刚创建的 `byte[]` 局部引用；`from_raw` 不接管所有权，
        // 调用期间 `env` 有效。
        let bytes_obj = unsafe { jni::objects::JObject::from_raw(env, bytes.as_raw()) };
        env.call_static_method(
            &class,
            jni::jni_str!("writeUriBytes"),
            jni::jni_sig!("(Landroid/app/Activity;Ljava/lang/String;[B)V"),
            &[
                JValue::Object(&activity),
                JValue::Object(&uri_j),
                JValue::Object(&bytes_obj),
            ],
        )
        .map_err(|e| {
            env.exception_describe();
            env.exception_clear();
            e.to_string()
        })?;
        Ok(())
    })
}
