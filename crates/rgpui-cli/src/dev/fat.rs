//! 胖构建：用 cargo 产出可运行的 exe，并定位它和它的 PDB。
//!
//! 这是替代 dx 的第 1 步（见 `docs/own-cli.md` §1）。刻意**不复刻** dx 的
//! 构建参数推导：cargo 的增量、feature、profile 解析都照原样用，我们只关心
//! 「产物在哪」和「PDB 在哪」。
//!
//! 用 `--message-format=json` 而不是猜路径：target 目录、profile 名、自定义
//! `CARGO_TARGET_DIR` 都会影响布局，猜一次错一次。

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;

use anyhow::{Context, Result};

use crate::output::{LogLevel, Output};

pub struct Options {
    pub package: Option<String>,
    pub bin: Option<String>,
    pub profile: String,
    pub features: String,
    /// 显式指定 cargo 的 target 目录（等价 `--target-dir`）。
    pub target_dir: Option<PathBuf>,
    /// 额外透传给 cargo 的参数（比如 `--locked`）。
    pub passthrough: Vec<String>,
}

/// 构建产物：exe 与（若存在）PDB。
pub struct Artifact {
    pub exe: PathBuf,
    pub pdb: Option<PathBuf>,
}

pub fn build(opts: &Options, out: &Arc<dyn Output>) -> Result<Artifact> {
    let mut cmd = Command::new("cargo");
    cmd.arg("build").arg("--message-format=json");
    if let Some(package) = &opts.package {
        cmd.args(["--package", package]);
    }
    if let Some(bin) = &opts.bin {
        cmd.args(["--bin", bin]);
    }
    cmd.args(["--profile", &opts.profile]);
    cmd.args(["--features", &opts.features]);
    if let Some(dir) = &opts.target_dir {
        cmd.arg("--target-dir").arg(dir);
    }
    cmd.args(&opts.passthrough);
    // 只看 stdout（JSON），stderr 直接透出——编译错误要让人看见。
    cmd.stdout(Stdio::piped());

    out.log(
        "",
        LogLevel::Info,
        &format!(
            "$ cargo build --profile {} --features {}",
            opts.profile, opts.features
        ),
    );
    // `.output()` 会把 stdout（JSON 流）与 stderr 一起收进内存，TUI 下不会污染整屏。
    let output = cmd
        .output()
        .context("启动 cargo 失败（PATH 里有 cargo 吗）")?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let exe = last_executable(&stdout).with_context(|| {
        format!(
            "cargo 没有产出可执行文件（退出码 {:?}）",
            output.status.code()
        )
    })?;

    let pdb = find_pdb(&exe);
    Ok(Artifact { exe, pdb })
}

/// 从 cargo 的 JSON 流里挑出最后一个带 `executable` 的 compiler-artifact。
pub(crate) fn last_executable(stdout: &str) -> Option<PathBuf> {
    let mut found: Option<PathBuf> = None;
    for line in stdout.lines() {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if value.get("reason").and_then(|r| r.as_str()) != Some("compiler-artifact") {
            continue;
        }
        if let Some(exe) = value.get("executable").and_then(|e| e.as_str()) {
            found = Some(PathBuf::from(exe));
        }
    }
    found
}

/// PDB 就在 exe 旁边（msvc 默认），但换 profile / 交叉编译时名字可能带 hash，
/// 所以再按 `*.pdb` 兜一层。
fn find_pdb(exe: &std::path::Path) -> Option<PathBuf> {
    let sibling = exe.with_extension("pdb");
    if sibling.is_file() {
        return Some(sibling);
    }
    let dir = exe.parent()?;
    let stem = exe.file_stem()?.to_string_lossy().to_string();
    let mut candidates: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|e| e.to_str()) == Some("pdb"))
        .filter(|path| {
            path.file_stem()
                .map(|s| s.to_string_lossy().starts_with(&stem))
                .unwrap_or(false)
        })
        .collect();
    candidates.sort();
    candidates.pop()
}

#[cfg(test)]
mod tests {
    use super::last_executable;
    use std::path::PathBuf;

    /// cargo 的 JSON 流里除 compiler-artifact 之外还有很多行，只认带 executable 的那条。
    #[test]
    fn picks_the_executable_artifact() {
        let stream = concat!(
            r#"{"reason":"compiler-artifact","target":{"name":"dep"},"executable":null}"#,
            "\n",
            r#"{"reason":"build-script-executed","package_id":"x"}"#,
            "\n",
            "not json at all\n",
            r#"{"reason":"compiler-artifact","target":{"name":"app"},"executable":"C:/t/app.exe"}"#,
            "\n",
            r#"{"reason":"build-finished","success":true}"#,
        );
        assert_eq!(last_executable(stream), Some(PathBuf::from("C:/t/app.exe")));
    }

    #[test]
    fn returns_none_without_artifact() {
        assert_eq!(
            last_executable(r#"{"reason":"build-finished","success":false}"#),
            None
        );
    }
}
