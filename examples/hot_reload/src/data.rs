//! 纯数据热更新通道：不加载任何原生代码，移动端与桌面都可用。
//!
//! 开发机把一份文本帧放到约定的位置（桌面在仓库内，移动端在应用沙箱工作目录），
//! 宿主轮询文件时间戳，解析后交给界面线程。因为只传数据，这条通道不受
//! iOS 代码签名/W^X 限制，也不需要 Android 的可调试动态库加载。

use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::{ReloadEvent, ViewData};

/// 解析 `key=value` 文本帧。空行与 `#` 开头的行忽略。
///
/// 支持的键：`generation`、`step`、`accent`（十六进制）、`title`、`hint`。
pub(crate) fn parse(text: &str) -> Result<ViewData, String> {
    let mut generation = 0u32;
    let mut step = 1i32;
    let mut accent = 0x2F6FEBu32;
    let mut title = String::new();
    let mut hint = String::new();

    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("第 {} 行缺少等号：{line}", index + 1));
        };
        let key = key.trim();
        let value = value.trim();
        match key {
            "generation" => {
                generation = value
                    .parse()
                    .map_err(|_| format!("第 {} 行 generation 不是整数：{value}", index + 1))?;
            }
            "step" => {
                step = value
                    .parse()
                    .map_err(|_| format!("第 {} 行 step 不是整数：{value}", index + 1))?;
            }
            "accent" => {
                let hex = value.strip_prefix("0x").unwrap_or(value);
                accent = u32::from_str_radix(hex, 16)
                    .map_err(|_| format!("第 {} 行 accent 不是十六进制：{value}", index + 1))?;
            }
            "title" => title = value.to_owned(),
            "hint" => hint = value.to_owned(),
            other => return Err(format!("第 {} 行未知字段：{other}", index + 1)),
        }
    }

    if title.is_empty() {
        return Err("数据帧缺少 title".to_owned());
    }
    if title.len() > hot_reload_abi_const::HOT_TEXT_CAP
        || hint.len() > hot_reload_abi_const::HOT_TEXT_CAP
    {
        return Err("数据帧文本超过 ABI 上限".to_owned());
    }
    Ok(ViewData {
        title,
        hint,
        accent,
        step,
        generation,
    })
}

// 数据通道在无原生模块的目标上也会编译，因此直接写常量，不依赖可选 ABI crate。
mod hot_reload_abi_const {
    pub(crate) const HOT_TEXT_CAP: usize = 128;
}

/// 轮询数据文件：变化后读取并解析，成功发送 `Frame`，失败发送 `Failed`。
/// 不触发编译，也不加载动态库，因此移动端可直接复用。
pub(crate) fn spawn_watcher(path: PathBuf, tx: Sender<ReloadEvent>) {
    eprintln!("[热更新] 数据通道监听：{}", path.display());
    std::thread::Builder::new()
        .name("rgpui-hot-data".to_owned())
        .spawn(move || {
            let mut last = SystemTime::UNIX_EPOCH;
            let mut first = true;
            loop {
                let stamp = path
                    .metadata()
                    .and_then(|meta| meta.modified())
                    .unwrap_or(UNIX_EPOCH);
                if first || stamp > last {
                    first = false;
                    // 避免编辑器分多次写盘时读到半截内容。
                    std::thread::sleep(Duration::from_millis(120));
                    let settled = path
                        .metadata()
                        .and_then(|meta| meta.modified())
                        .unwrap_or(stamp);
                    last = settled;
                    let event = match std::fs::read_to_string(&path) {
                        Ok(text) => match parse(&text) {
                            Ok(view) => {
                                eprintln!(
                                    "[热更新] 数据帧已更新：代号 v{}，步长 {}，标题「{}」",
                                    view.generation, view.step, view.title
                                );
                                ReloadEvent::Frame(view)
                            }
                            Err(error) => {
                                eprintln!("[热更新] 数据帧被拒绝：{error}");
                                ReloadEvent::Failed(error)
                            }
                        },
                        Err(error) => {
                            eprintln!("[热更新] 读取数据帧失败：{error}");
                            ReloadEvent::Failed(format!("读取数据帧失败：{error}"))
                        }
                    };
                    if tx.send(event).is_err() {
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(150));
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn parses_sample_frame() {
        let text = "generation=3\nstep=2\naccent=0xFF0088\ntitle=计数器 +2\nhint=来自数据通道\n";
        let view = parse(text).unwrap_or_else(|error| panic!("解析失败：{error}"));
        assert_eq!(view.generation, 3);
        assert_eq!(view.step, 2);
        assert_eq!(view.accent, 0xFF0088);
        assert_eq!(view.title, "计数器 +2");
    }

    #[test]
    fn rejects_unknown_field() {
        let text = "title=测试\nunknown=1\n";
        assert!(parse(text).is_err());
    }

    #[test]
    fn rejects_missing_title() {
        assert!(parse("step=2\n").is_err());
    }
}
