//! Linux 平台：系统依赖（fontconfig/xkbcommon 等）检查 + 通用构建/运行。

use anyhow::Result;

use crate::platform::{Check, Platform, desktop};

pub struct Linux;

impl Platform for Linux {
    fn name(&self) -> &'static str {
        "linux"
    }

    fn about(&self) -> &'static str {
        "Linux 平台（系统库依赖、原生构建与运行）"
    }

    fn doctor(&self) -> Result<Vec<Check>> {
        let checks = vec![
            desktop::check_rust_target(
                "x86_64-unknown-linux-gnu",
                "rustup target add x86_64-unknown-linux-gnu",
            ),
            desktop::check_command("cc", &["--version"], "安装 build-essential / gcc"),
            desktop::check_command("pkg-config", &["--version"], "安装 pkg-config"),
            check_pkg("fontconfig", "安装 libfontconfig1-dev"),
            check_pkg("xkbcommon", "安装 libxkbcommon-dev"),
        ];
        Ok(checks)
    }
}

/// 用 pkg-config 检查系统库是否存在。
fn check_pkg(lib: &str, fix: &str) -> Check {
    use crate::proc::output_with_timeout;
    match output_with_timeout(
        "pkg-config",
        &["--exists", lib],
        std::time::Duration::from_secs(5),
    ) {
        Some(out) if out.success() => Check::ok(format!("系统库 {lib}"), "已安装"),
        _ => Check::fail(format!("系统库 {lib}"), "缺失", fix),
    }
}
