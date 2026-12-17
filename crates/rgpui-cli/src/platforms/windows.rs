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
///
/// 普通终端里 PATH 往往没有 VS 开发者环境，但 cargo 仍能通过 VS 安装目录找到链接器；
/// 直接查 PATH 会误报。PATH 找不到时用 vswhere 定位 VS 安装目录再找 MSVC 工具链。
fn check_msvc_linker() -> Check {
    let fix = "安装 Visual Studio Build Tools（含 MSVC 与 Windows SDK）";
    let direct = desktop::check_command("link.exe", &["/?"], fix);
    if direct.ok {
        return direct;
    }
    if let Some(path) = find_msvc_linker() {
        return Check::ok("link.exe", path);
    }
    direct
}

/// 通过 vswhere 找到 Visual Studio 安装路径，再取最新 MSVC 工具链里的 link.exe。
fn find_msvc_linker() -> Option<String> {
    use crate::proc::output_with_timeout;
    use std::path::PathBuf;
    use std::time::Duration;

    let vswhere = [
        "C:\\Program Files (x86)\\Microsoft Visual Studio\\Installer\\vswhere.exe",
        "C:\\Program Files\\Microsoft Visual Studio\\Installer\\vswhere.exe",
    ]
    .into_iter()
    .find(|p| std::path::Path::new(p).is_file())?;
    let out = output_with_timeout(
        vswhere,
        &[
            "-latest",
            "-products",
            "*",
            "-requires",
            "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
            "-property",
            "installationPath",
        ],
        Duration::from_secs(5),
    )?;
    if !out.success() {
        return None;
    }
    let install = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if install.is_empty() {
        return None;
    }
    let msvc_root = PathBuf::from(install).join("VC/Tools/MSVC");
    let mut versions: Vec<PathBuf> = std::fs::read_dir(&msvc_root)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    versions.sort();
    for version in versions.iter().rev() {
        for host in ["Hostx64/x64", "Hostx86/x86", "Hostx64/x86"] {
            let candidate = version.join("bin").join(host).join("link.exe");
            if candidate.is_file() {
                return Some(candidate.to_string_lossy().to_string());
            }
        }
    }
    None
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
