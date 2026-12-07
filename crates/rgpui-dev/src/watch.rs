//! 目录扫描：只回答「自上次 tick 之后哪些源码变了」。
//!
//! 不用系统级的文件通知（`ReadDirectoryChangesW`）：编辑器保存时常常先写临时文件再改名，
//! 同一秒能来一串事件，还得自己去抖。轮询内容指纹只有一个缺点——多等一个 `interval`，
//! 而补丁构建本身就要几秒，这点延迟无所谓；换来的是「重复保存不会重复触发」这条免费性质。
//! 不能只比 mtime：Windows 上同一毫秒内的两次写入可能拿到相同时间戳，CI 实测漏报过。
//!
//! 只盯 `.rs` 与 `.toml`：补丁只跟代码有关；`Cargo.toml` 变了要重启（见 `serve` 的判定），
//! 其它文件（图片、字体、README）改了不该触发一次编译。

use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use anyhow::Result;

/// 不算源码的目录：构建产物和热更新自己的状态目录。
const SKIP_DIRS: [&str; 3] = ["target", ".rgpui", ".git"];

/// 文件内容指纹。只看内容，不看 mtime：同内容重存不该触发构建，
/// 同 mtime 的修改也不能漏（Windows 上实测会撞）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fingerprint {
    len: u64,
    hash: u64,
}

pub struct Watcher {
    /// 要盯的目录（原始入参，不看单个文件所在的父目录——否则新建的目录会被漏掉）。
    dirs: Vec<PathBuf>,
    /// 文件 → 内容指纹。
    state: BTreeMap<PathBuf, Fingerprint>,
}

impl Watcher {
    /// 扫一遍当基线，之后 [`Watcher::tick`] 只报增量。
    pub fn new(dirs: Vec<PathBuf>) -> Result<Self> {
        for dir in &dirs {
            if !dir.is_dir() {
                anyhow::bail!("{} 不是目录", dir.display());
            }
        }
        Ok(Self {
            state: scan(&dirs),
            dirs,
        })
    }

    /// 与上次比较，返回新增/改动/删除的文件（路径已排序，便于稳定输出）。
    pub fn tick(&mut self) -> Vec<PathBuf> {
        let next = scan(&self.dirs);
        let mut changed = Vec::new();
        for (path, fingerprint) in &next {
            if self.state.get(path) != Some(fingerprint) {
                changed.push(path.clone());
            }
        }
        for path in self.state.keys() {
            if !next.contains_key(path) {
                changed.push(path.clone());
            }
        }
        self.state = next;
        changed.sort();
        changed
    }
}

/// 递归收集 `dirs` 下所有 `.rs` / `.toml` 的内容指纹。
fn scan(dirs: &[PathBuf]) -> BTreeMap<PathBuf, Fingerprint> {
    let mut out = BTreeMap::new();
    for dir in dirs {
        collect(dir, &mut out);
    }
    out
}

fn collect(dir: &Path, out: &mut BTreeMap<PathBuf, Fingerprint>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if SKIP_DIRS.iter().any(|skip| *skip == name) {
                continue;
            }
            collect(&path, out);
            continue;
        }
        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();
        if extension != "rs" && extension != "toml" {
            continue;
        }
        // 编辑中的文件可能暂时读不到：跳过这一轮，下次 tick 再收。
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let mut hasher = DefaultHasher::new();
        bytes.hash(&mut hasher);
        out.insert(
            path,
            Fingerprint {
                len: bytes.len() as u64,
                hash: hasher.finish(),
            },
        );
    }
}

/// 当前所有 `.rs` 文件（守卫建指纹基线用）。
pub fn rust_files(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = scan(dirs)
        .into_keys()
        .filter(|path| path.extension().and_then(|e| e.to_str()) == Some("rs"))
        .collect();
    files.sort();
    files
}

/// 给用户看的一句话：最多列 3 个文件名。
pub fn describe(changed: &[PathBuf]) -> String {
    let names: Vec<String> = changed
        .iter()
        .take(3)
        .map(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| path.display().to_string())
        })
        .collect();
    let more = changed.len().saturating_sub(names.len());
    if more > 0 {
        format!("{} 等 {} 个文件", names.join("、"), changed.len())
    } else {
        names.join("、")
    }
}

/// 默认源码目录：目标 crate 的 `src/`。
pub fn default_dirs(root: &Path) -> Vec<PathBuf> {
    vec![root.join("src")]
}

#[cfg(test)]
mod tests {
    use super::Watcher;

    /// 新建文件、改内容、删文件三种变化都能报出来；同内容重存与无关扩展名不算。
    #[test]
    fn reports_added_changed_removed() {
        let dir = std::env::temp_dir().join(format!("rgpui-watch-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建目录");
        let a = dir.join("a.rs");
        std::fs::write(&a, "fn a() {}").expect("写 a");
        let note = dir.join("README.md");
        std::fs::write(&note, "x").expect("写说明");

        let mut watcher = Watcher::new(vec![dir.clone()]).expect("基线");
        assert!(watcher.tick().is_empty(), "没改不该报");

        std::fs::write(&a, "fn a() { }").expect("改 a");
        let changed = watcher.tick();
        assert!(changed.contains(&a), "改过的文件要报：{changed:?}");

        std::fs::write(&a, "fn a() { }").expect("同内容重存");
        assert!(watcher.tick().is_empty(), "内容没变不该触发构建");

        std::fs::write(&note, "y").expect("改说明");
        assert!(watcher.tick().is_empty(), "非源码文件不该触发构建");

        let b = dir.join("b.rs");
        std::fs::write(&b, "fn b() {}").expect("写 b");
        assert!(watcher.tick().contains(&b), "新文件要报");

        std::fs::remove_file(&b).expect("删 b");
        assert!(
            watcher.tick().contains(&b),
            "删除也要报（否则补丁用的还是旧代码）"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
