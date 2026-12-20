//! macOS 平台：Xcode 命令行工具检查 + 通用构建/运行。

use anyhow::Result;

use crate::platform::{Check, Platform, desktop};

pub struct Macos;

impl Platform for Macos {
    fn name(&self) -> &'static str {
        "macos"
    }

    fn about(&self) -> &'static str {
        "macOS 平台（Xcode 工具链、原生构建与运行）"
    }

    fn doctor(&self) -> Result<Vec<Check>> {
        let checks = vec![
            desktop::check_rust_target(
                "aarch64-apple-darwin",
                "rustup target add aarch64-apple-darwin",
            ),
            check_xcode_clt(),
            desktop::check_command(
                "clang",
                &["--version"],
                "安装 Xcode Command Line Tools（xcode-select --install）",
            ),
        ];
        Ok(checks)
    }
}

fn check_xcode_clt() -> Check {
    use crate::proc::output_with_timeout;
    match output_with_timeout("xcode-select", &["-p"], std::time::Duration::from_secs(5)) {
        Some(out) if out.success() => Check::ok(
            "Xcode Command Line Tools",
            String::from_utf8_lossy(&out.stdout).trim(),
        ),
        _ => Check::fail(
            "Xcode Command Line Tools",
            "未安装",
            "xcode-select --install",
        ),
    }
}
