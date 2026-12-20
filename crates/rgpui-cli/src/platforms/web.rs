//! Web/WASM 平台：用 trunk 构建 `index.html` + wasm-bindgen 产物，本地用 trunk serve 预览。
//!
//! 与桌面平台不同，WASM 产物由 trunk 从 `index.html` 的 `data-trunk rel="rust"` 链接驱动；
//! CLI 只负责把 `--release` / `--profile` / `--features` 映射到 trunk 参数。

use anyhow::{Context, Result};
use console::style;
use std::path::Path;
use std::process::Command;

use crate::platform::{Check, Platform, desktop};

pub struct Web;

impl Platform for Web {
    fn name(&self) -> &'static str {
        "web"
    }

    fn about(&self) -> &'static str {
        "Web/WASM 平台（trunk 构建与本地预览）"
    }

    fn doctor(&self) -> Result<Vec<Check>> {
        let mut checks = vec![
            desktop::check_rust_target(
                "wasm32-unknown-unknown",
                "rustup target add wasm32-unknown-unknown",
            ),
            desktop::check_command("trunk", &["--version"], "cargo install trunk"),
        ];
        if !Path::new("index.html").is_file() {
            checks.push(Check::fail(
                "index.html",
                "当前目录缺少 index.html",
                "Web 工程需要含 <link data-trunk rel=\"rust\" ... /> 的 index.html",
            ));
        } else {
            let html = std::fs::read_to_string("index.html").unwrap_or_default();
            if html.contains("data-trunk") && html.contains("rel=\"rust\"") {
                checks.push(Check::ok("index.html", "已声明 data-trunk rel=\"rust\""));
            } else {
                checks.push(Check::fail(
                    "index.html",
                    "未找到 data-trunk rel=\"rust\"",
                    "在 index.html 里加 <link data-trunk rel=\"rust\" data-bin=\"<包名>\" />",
                ));
            }
        }
        if let Some(hint) = lib_bin_name_collision() {
            checks.push(Check::fail(
                "cargo targets",
                hint,
                "[lib] name 改成与包名不同的名字（如 app_lib）",
            ));
        }
        Ok(checks)
    }

    fn build(&self, opts: &crate::platform::BuildOpts) -> Result<()> {
        let mut args = vec!["build".to_string()];
        if let Some(profile) = &opts.profile {
            args.push("--cargo-profile".to_string());
            args.push(profile.clone());
        } else if opts.release {
            args.push("--release".to_string());
        }
        if let Some(features) = &opts.features {
            args.push("--features".to_string());
            args.push(features.clone());
        }
        println!(
            "{} 构建 web (wasm32){} ...",
            style("🔨").cyan(),
            opts.profile
                .as_deref()
                .map(|p| format!(" (profile={p})"))
                .unwrap_or_else(|| {
                    if opts.release {
                        " (release)".to_string()
                    } else {
                        String::new()
                    }
                })
        );
        let status = Command::new("trunk")
            .args(&args)
            .status()
            .context("trunk 启动失败，请确认已安装 (cargo install trunk)")?;
        if !status.success() {
            anyhow::bail!("trunk build 失败");
        }
        println!("{} 构建成功，产物在 dist/", style("✅").green());
        Ok(())
    }

    fn run(&self, opts: &crate::platform::BuildOpts) -> Result<()> {
        self.build(opts)?;
        println!("{} 启动 trunk serve ...", style("🚀").cyan());
        let status = Command::new("trunk")
            .arg("serve")
            .status()
            .context("trunk serve 启动失败")?;
        if !status.success() {
            anyhow::bail!("trunk serve 退出码 {}", status);
        }
        Ok(())
    }
}

/// trunk 按 `target.name` 选产物：lib 与 bin 同名时 cargo 会同时产出两个同名 artifact，
/// trunk 无法区分并报「found more than one target artifact」。这里提前提示具体修法。
fn lib_bin_name_collision() -> Option<String> {
    let text = std::fs::read_to_string("Cargo.toml").ok()?;
    let manifest: toml::Value = toml::from_str(&text).ok()?;
    let package = manifest.get("package")?.get("name")?.as_str()?;
    let lib = manifest
        .get("lib")
        .and_then(|l| l.get("name"))
        .and_then(|n| n.as_str())
        .unwrap_or(package);
    if lib != package {
        return None;
    }
    if !Path::new("src/main.rs").is_file() {
        return None;
    }
    Some(format!(
        "[lib].name 与 bin 名都为 `{package}`，trunk 无法区分产物"
    ))
}

#[cfg(test)]
mod tests {
    use crate::platform::Platform as _;

    #[test]
    fn web_platform_name() {
        assert_eq!(super::Web.name(), "web");
    }
}
