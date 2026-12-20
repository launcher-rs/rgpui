use anyhow::Result;

use crate::platform::Check;

/// Android 环境检查的所有项；由 `rgpui android doctor` 与顶层汇总共同调用。
pub fn checks() -> Result<Vec<Check>> {
    Ok(vec![
        check_jdk(),
        check_android_home(),
        check_ndk(),
        check_rust_target(),
        check_cargo_ndk(),
        check_llvm_strip(),
        check_device(),
    ])
}

/// 探测型命令的超时。环境检查里的命令都是「快进快出」的版本查询，
/// 正常几十毫秒就返回；卡住不返回时宁可报「未检测到」，也不能让 doctor 挂死。
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

fn run_cmd(cmd: &str, args: &[&str]) -> Option<String> {
    let out = crate::proc::output_with_timeout(cmd, args, PROBE_TIMEOUT)?;
    if out.success() {
        // 部分工具（如 `java -version`）把版本信息打到 stderr，一并合并后再判断。
        Some(out.merged())
    } else {
        None
    }
}

fn run_cmd_trim(cmd: &str, args: &[&str]) -> Option<String> {
    run_cmd(cmd, args).map(|s| s.trim().to_string())
}

fn check_jdk() -> Check {
    let name = "JDK";
    match run_cmd_trim("java", &["-version"]) {
        Some(out) => {
            // java -version 输出到 stderr，但有些版本输出到 stdout
            let ver = out.contains("17")
                || out.contains("21")
                || out.contains("22")
                || out.contains("23")
                || out.contains("24")
                || out.contains("25");
            if ver {
                Check::ok(name, extract_version(&out))
            } else {
                Check::fail(
                    name,
                    extract_version(&out),
                    "安装 JDK 17+: winget install Microsoft.OpenJDK.17",
                )
            }
        }
        None => Check::fail(
            name,
            "未找到",
            "安装 JDK 17+: winget install Microsoft.OpenJDK.17",
        ),
    }
}

fn extract_version(out: &str) -> String {
    for line in out.lines() {
        if line.contains("version") {
            return line.trim().to_string();
        }
    }
    out.lines().next().unwrap_or("unknown").to_string()
}

fn check_android_home() -> Check {
    let name = "Android SDK";
    match std::env::var("ANDROID_HOME").or_else(|_| std::env::var("ANDROID_SDK_ROOT")) {
        Ok(path) => {
            let p = std::path::Path::new(&path);
            if p.is_dir() {
                let has_platform_tools = p.join("platform-tools/adb.exe").exists()
                    || p.join("platform-tools/adb").exists();
                let has_platforms = p.join("platforms/android-34").is_dir();
                let has_build_tools =
                    p.join("build-tools/34.0.0").is_dir() || p.join("build-tools/34").is_dir();
                let mut missing = Vec::new();
                if !has_platform_tools {
                    missing.push("platform-tools");
                }
                if !has_platforms {
                    missing.push("platforms;android-34");
                }
                if !has_build_tools {
                    missing.push("build-tools;34.0.0");
                }
                if missing.is_empty() {
                    Check::ok(name, path)
                } else {
                    Check::fail(
                        name,
                        format!("{} (缺少: {})", path, missing.join(", ")),
                        format!("sdkmanager \"{}\"", missing.join("\" \"")),
                    )
                }
            } else {
                Check::fail(
                    name,
                    format!("{} (目录不存在)", path),
                    "安装 Android SDK 或设置正确的 ANDROID_HOME",
                )
            }
        }
        Err(_) => Check::fail(
            name,
            "未设置",
            "$env:ANDROID_HOME = \"C:\\Users\\<you>\\AppData\\Local\\Android\\Sdk\"",
        ),
    }
}

fn find_ndk_path() -> Option<String> {
    // 1. ANDROID_NDK_HOME
    if let Ok(p) = std::env::var("ANDROID_NDK_HOME")
        && std::path::Path::new(&p).is_dir()
    {
        return Some(p);
    }
    // 2. ANDROID_HOME/ndk/
    if let Ok(sdk) = std::env::var("ANDROID_HOME").or_else(|_| std::env::var("ANDROID_SDK_ROOT")) {
        let ndk_dir = std::path::Path::new(&sdk).join("ndk");
        if ndk_dir.is_dir() {
            // 找最新版本
            let mut versions: Vec<String> = std::fs::read_dir(&ndk_dir)
                .ok()
                .map(|entries| {
                    entries
                        .filter_map(|e| e.ok())
                        .filter(|e| e.path().is_dir())
                        .map(|e| e.file_name().to_string_lossy().to_string())
                        .collect()
                })
                .unwrap_or_default();
            versions.sort();
            if let Some(latest) = versions.last() {
                let p = ndk_dir.join(latest);
                if p.is_dir() {
                    return Some(p.to_string_lossy().to_string());
                }
            }
        }
    }
    None
}

fn check_ndk() -> Check {
    let name = "Android NDK";
    match find_ndk_path() {
        Some(path) => {
            let ver_file = std::path::Path::new(&path).join("source.properties");
            let version = std::fs::read_to_string(&ver_file)
                .ok()
                .and_then(|s| {
                    s.lines()
                        .find(|l| l.starts_with("Pkg.Revision"))
                        .and_then(|l| l.split('=').nth(1))
                        .map(|v| v.trim().to_string())
                })
                .unwrap_or_else(|| "unknown".into());
            Check::ok(name, format!("{} (v{})", path, version))
        }
        None => Check::fail(
            name,
            "未找到",
            "sdkmanager \"ndk;27.0.12077973\" 或设置 ANDROID_NDK_HOME",
        ),
    }
}

fn check_rust_target() -> Check {
    let name = "Rust target (aarch64-linux-android)";
    match run_cmd_trim("rustup", &["target", "list", "--installed"]) {
        Some(out) if out.contains("aarch64-linux-android") => Check::ok(name, "已安装"),
        _ => Check::fail(name, "未安装", "rustup target add aarch64-linux-android"),
    }
}

fn check_cargo_ndk() -> Check {
    let name = "cargo-ndk";
    match run_cmd_trim("cargo", &["ndk", "--version"]) {
        Some(out) => Check::ok(name, out),
        None => Check::fail(name, "未安装", "cargo install cargo-ndk"),
    }
}

fn check_llvm_strip() -> Check {
    let name = "llvm-strip (NDK)";
    match find_ndk_path() {
        Some(ndk) => {
            let strip = if cfg!(windows) {
                std::path::PathBuf::from(format!(
                    "{}/toolchains/llvm/prebuilt/windows-x86_64/bin/llvm-strip.exe",
                    ndk
                ))
            } else if cfg!(target_os = "macos") {
                std::path::PathBuf::from(format!(
                    "{}/toolchains/llvm/prebuilt/darwin-x86_64/bin/llvm-strip",
                    ndk
                ))
            } else {
                std::path::PathBuf::from(format!(
                    "{}/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-strip",
                    ndk
                ))
            };
            if strip.exists() {
                Check::ok(name, strip.to_string_lossy().to_string())
            } else {
                Check::fail(
                    name,
                    format!("{} (不存在)", strip.display()),
                    "更新 NDK 或检查安装完整性",
                )
            }
        }
        None => Check::fail(name, "依赖 NDK，NDK 未找到", "先安装 NDK"),
    }
}

fn check_device() -> Check {
    let name = "设备连接";
    let Some(_adb) = crate::adb::find_adb() else {
        return Check::fail(
            name,
            "adb 未找到",
            "安装 platform-tools 或设置 ANDROID_HOME",
        );
    };
    // find_adb 已经过了，这里拿不到输出就只可能是「命令跑了但不肯返回」。
    let Some(out) = crate::adb::adb_output(&["devices"]) else {
        return Check::fail(
            name,
            "adb 无响应（探测超时 5s）",
            "先 adb kill-server 再 adb devices 自查；设备 USB 半连接时拔插一次",
        );
    };
    let devices: Vec<&str> = out
        .lines()
        .skip(1)
        .filter(|l| l.contains('\t') && l.contains("device"))
        .collect();
    if devices.is_empty() {
        Check::fail(
            name,
            "无设备连接",
            "开启 USB 调试并连接设备，然后 adb devices 确认",
        )
    } else {
        let detail = devices
            .iter()
            .map(|l| l.split('\t').next().unwrap_or("?"))
            .collect::<Vec<_>>()
            .join(", ");
        Check::ok(name, detail)
    }
}
