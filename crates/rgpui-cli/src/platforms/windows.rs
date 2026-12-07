//! Windows 平台：原生 MSVC 工具链检查 + 通用构建/运行。

use anyhow::Result;

use crate::platform::{Check, Platform, desktop};

pub struct Windows;

impl Platform for Windows {
    fn name(&self) -> &'static str {
        "windows"
    }

    fn about(&self) -> &'static str {
        "Windows 平台（MSVC 工具链、原生构建与运行）"
    }

    fn doctor(&self) -> Result<Vec<Check>> {
        let checks = vec![
            desktop::check_rust_target(
                "x86_64-pc-windows-msvc",
                "rustup target add x86_64-pc-windows-msvc",
            ),
            check_msvc_linker(),
            check_windows_sdk(),
        ];
        Ok(checks)
    }
}

/// MSVC 链接器：link.exe 通常在 PATH（装了 VS Build Tools 后由 vcvarsall 注入）。
fn check_msvc_linker() -> Check {
    desktop::check_command(
        "link.exe",
        &["/?"],
        "安装 Visual Studio Build Tools（含 MSVC 与 Windows SDK）",
    )
}

/// Windows SDK：通过环境变量 WindowsSdkDir 或已知安装目录判断。
fn check_windows_sdk() -> Check {
    let has_env = std::env::var("WindowsSdkDir")
        .map(|p| !p.is_empty())
        .unwrap_or(false);
    let known = [
        "C:\\Program Files (x86)\\Windows Kits\\10",
        "C:\\Program Files\\Windows Kits\\10",
    ]
    .iter()
    .any(|p| std::path::Path::new(p).is_dir());
    if has_env || known {
        Check::ok("Windows SDK", "已安装")
    } else {
        Check::fail(
            "Windows SDK",
            "未检测到",
            "安装 Windows 10/11 SDK（Visual Studio Installer 里勾选）",
        )
    }
}
