//! workspace 目标发现：用 `cargo metadata` 枚举 workspace 里的全部成员 crate，
//! 供首页「选择目标」面板列出。选中目标后控制台把工作目录切到该 crate，
//! 让所有内核（构建 / 热更新 / 配置 / Android 工程维护）自动作用于它。
//! 不按当前平台预先过滤：尚未含 Android 工程的 crate 也应能被选中，再进
//! 「工程维护」添加 Android 工程。
//!
//! 只做只读发现，不改任何文件；`cargo` 不可用或不是 workspace 时返回空列表，
//! 控制台照常工作（此时首页不显示「选择目标」动作）。

use std::path::{Path, PathBuf};
use std::process::Command;

use super::console::HomePlatform;

/// metadata 解析出的一个可开发 / 可构建目标。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DevTarget {
    /// 包名（`cargo -p` / 展示用）。
    pub(super) package: String,
    /// 第一个 bin 名（有 bin 目标时）。
    pub(super) bin: Option<String>,
    /// crate 根目录（Cargo.toml 所在目录，绝对路径）。
    pub(super) dir: PathBuf,
    /// 具备完整 Android 工程（cdylib + android/ 目录）。
    pub(super) android: bool,
    /// 有 bin 目标（桌面 / TUI 可运行）。
    pub(super) bin_target: bool,
    /// 有 Web 入口（index.html / trunk.toml）。
    pub(super) web: bool,
}

impl DevTarget {
    /// 该目标是否支持给定平台（决定它在哪个平台的「选择目标」面板里出现）。
    pub(super) fn supports(&self, platform: HomePlatform) -> bool {
        match platform {
            HomePlatform::Android => self.android,
            HomePlatform::Desktop => self.bin_target,
            HomePlatform::Web => self.web,
            HomePlatform::Tui => self.bin_target,
        }
    }

    /// 展示副标题：平台能力标记。
    pub(super) fn capability_text(&self) -> String {
        let mut parts = Vec::new();
        if self.android {
            parts.push("Android");
        }
        if self.bin_target {
            parts.push("桌面/TUI");
        }
        if self.web {
            parts.push("Web");
        }
        if parts.is_empty() {
            parts.push("库");
        }
        parts.join(" · ")
    }

    /// 主运行目标名（bin 名优先，否则包名）。
    pub(super) fn run_label(&self) -> &str {
        self.bin.as_deref().unwrap_or(&self.package)
    }
}

/// 跑 `cargo metadata --offline --no-deps` 枚举 workspace 目标；失败返回空列表。
pub(super) fn discover_targets(root: &Path) -> Vec<DevTarget> {
    let output = Command::new("cargo")
        .args([
            "metadata",
            "--offline",
            "--no-deps",
            "--format-version",
            "1",
        ])
        .current_dir(root)
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let Ok(text) = String::from_utf8(output.stdout) else {
        return Vec::new();
    };
    parse_metadata(&text)
}

/// 解析 metadata JSON：保留 workspace 的全部成员包（含纯 lib），供目标面板选择。
///
/// 抽成纯函数便于单测喂固定 JSON；`cargo metadata` 的输出字段稳定，
/// 这里只取 id / name / manifest_path / targets 四个字段。
fn parse_metadata(json: &str) -> Vec<DevTarget> {
    let Ok(root) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    let Some(members) = root.get("workspace_members").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let Some(packages) = root.get("packages").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for pkg in packages {
        let id = pkg.get("id").and_then(|v| v.as_str()).unwrap_or("");
        if !members.iter().any(|m| m.as_str() == Some(id)) {
            continue;
        }
        let name = pkg.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let manifest = pkg
            .get("manifest_path")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if name.is_empty() || manifest.is_empty() {
            continue;
        }
        let dir = Path::new(manifest)
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();

        let mut bin = None;
        let mut bin_target = false;
        let mut cdylib = false;
        if let Some(targets) = pkg.get("targets").and_then(|v| v.as_array()) {
            for target in targets {
                let kinds = target.get("kind").and_then(|v| v.as_array());
                let is = |kind: &str| {
                    kinds.is_some_and(|ks| ks.iter().any(|k| k.as_str() == Some(kind)))
                };
                if is("bin") {
                    bin_target = true;
                    if bin.is_none() {
                        bin = target
                            .get("name")
                            .and_then(|v| v.as_str())
                            .map(str::to_string);
                    }
                }
                if is("cdylib") {
                    cdylib = true;
                }
            }
        }
        // 纯 lib / proc-macro crate 也列入：用户可能需要先选中它再添加 Android 工程。
        let android = cdylib && dir.join("android").is_dir();
        let web = dir.join("index.html").is_file() || dir.join("trunk.toml").is_file();
        out.push(DevTarget {
            package: name.to_string(),
            bin,
            dir,
            android,
            bin_target,
            web,
        });
    }
    out.sort_by(|a, b| a.package.cmp(&b.package));
    out
}

#[cfg(test)]
mod tests {
    use super::{DevTarget, parse_metadata};
    use crate::tui::console::HomePlatform;

    /// 固定的 metadata JSON：3 个 workspace 成员 + 1 个外部依赖。
    /// 只保留有 bin / cdylib 的成员；纯 lib 与外部依赖都要过滤掉。
    fn metadata_json() -> String {
        r#"{
            "workspace_members": ["app 0.1.0 (path+file:///w/app)", "mobile 0.1.0 (path+file:///w/mobile)", "lib 0.1.0 (path+file:///w/lib)"],
            "packages": [
                {
                    "id": "app 0.1.0 (path+file:///w/app)",
                    "name": "app",
                    "manifest_path": "C:/w/app/Cargo.toml",
                    "targets": [{"name": "app", "kind": ["bin"]}]
                },
                {
                    "id": "mobile 0.1.0 (path+file:///w/mobile)",
                    "name": "mobile",
                    "manifest_path": "C:/w/mobile/Cargo.toml",
                    "targets": [{"name": "mobile_lib", "kind": ["cdylib", "rlib"]}]
                },
                {
                    "id": "lib 0.1.0 (path+file:///w/lib)",
                    "name": "lib",
                    "manifest_path": "C:/w/lib/Cargo.toml",
                    "targets": [{"name": "lib", "kind": ["lib"]}]
                },
                {
                    "id": "dep 1.0.0 (registry+)",
                    "name": "dep",
                    "manifest_path": "C:/registry/dep/Cargo.toml",
                    "targets": [{"name": "dep", "kind": ["bin"]}]
                }
            ]
        }"#
        .to_string()
    }

    /// 保留 workspace 全部成员（含纯 lib），过滤外部依赖，按包名排序。
    #[test]
    fn parse_metadata_keeps_all_workspace_members() {
        let targets = parse_metadata(&metadata_json());
        assert_eq!(
            targets
                .iter()
                .map(|t| t.package.as_str())
                .collect::<Vec<_>>(),
            ["app", "lib", "mobile"],
            "workspace 成员全部保留（含纯 lib），外部依赖过滤"
        );
        assert_eq!(targets[0].bin.as_deref(), Some("app"));
        assert!(targets[0].bin_target);
        assert!(!targets[0].android, "没有 android/ 目录不算 Android 目标");
        assert_eq!(targets[2].bin.as_deref(), None, "cdylib 没有 bin");
        assert!(targets[2].run_label() == "mobile", "无 bin 时用包名");
        let lib = targets
            .iter()
            .find(|t| t.package == "lib")
            .expect("纯 lib 应保留");
        assert!(!lib.bin_target && !lib.android && !lib.web);
        assert_eq!(lib.capability_text(), "库");
    }

    /// 平台能力映射：Android 只认 cdylib + android/，桌面 / TUI 认 bin。
    #[test]
    fn target_supports_platforms_by_capability() {
        let app = DevTarget {
            package: "app".into(),
            bin: Some("app".into()),
            dir: "C:/w/app".into(),
            android: false,
            bin_target: true,
            web: false,
        };
        assert!(app.supports(HomePlatform::Desktop));
        assert!(app.supports(HomePlatform::Tui));
        assert!(!app.supports(HomePlatform::Android));
        assert!(!app.supports(HomePlatform::Web));

        let mobile = DevTarget {
            package: "mobile".into(),
            bin: None,
            dir: "C:/w/mobile".into(),
            android: true,
            bin_target: false,
            web: false,
        };
        assert!(mobile.supports(HomePlatform::Android));
        assert!(!mobile.supports(HomePlatform::Desktop));
    }

    /// metadata 字段缺失 / 非法 JSON 时返回空列表，不让控制台起不来。
    #[test]
    fn parse_metadata_bad_input_is_empty() {
        assert!(parse_metadata("not json").is_empty());
        assert!(parse_metadata("{}").is_empty());
        assert!(parse_metadata(r#"{"workspace_members":[]}"#).is_empty());
    }
}
