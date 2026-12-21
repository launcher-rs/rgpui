use anyhow::{Context, Result};
use console::style;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use crate::config::Config;
use crate::output::{self, LogLevel, Output};

/// cargo profile 解析结果：显式档位名 + 是否按 release 打包（决定 assembleRelease）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedProfile {
    /// 传给 `cargo ndk build --profile <name>` 的档位；None 表示用 cargo 默认行为。
    pub name: Option<String>,
    /// 是否走 release 打包路径（签名 APK / apk_path(release)）。
    pub release_like: bool,
}

/// 解析构建档位：CLI `--profile` > `[android] profile` > `--release` > cargo 默认 dev。
///
/// 自定义档（如 `size`）按 release 打包；`dev` 档按 debug 打包。这样装机包用
/// `size` 档时仍能拿到正式签名 APK，而不必同时写 `--release`（两者语义冲突）。
/// 未显式给档位时 `name` 为 None，由 [`profile_args`] 按 `release_like` 决定
/// 透传 `--release` 还是留空走 cargo 默认 dev。
pub fn resolve_profile(
    release: bool,
    cli: Option<&str>,
    configured: Option<&str>,
) -> ResolvedProfile {
    match cli.or(configured) {
        Some(name) => ResolvedProfile {
            release_like: name != "dev",
            name: Some(name.to_string()),
        },
        None => ResolvedProfile {
            name: None,
            release_like: release,
        },
    }
}

/// 档位对应的 cargo ndk 参数：显式档位走 `--profile <name>`，无档位且按
/// release 打包必须显式传 `--release`——不传的话 cargo 会按默认 dev 编译，
/// `--release` 参数就白给了（产物仍是带调试信息的 dev `.so`）。
pub fn profile_args(profile: &ResolvedProfile) -> Vec<String> {
    match &profile.name {
        Some(name) => vec!["--profile".to_string(), name.clone()],
        None if profile.release_like => vec!["--release".to_string()],
        None => Vec::new(),
    }
}

/// `rgpui android build` — cargo ndk → llvm-strip → gradlew assembleDebug
///
/// `features`：透传给 cargo ndk build（如 `hot-reload` 构建可热补丁的调试包）。
/// `profile`：显式 cargo profile 名（任意自定义档，如 `size`）。
pub fn run(
    release: bool,
    cfg: &Config,
    features: Option<&str>,
    profile: Option<&str>,
    out: &Arc<dyn Output>,
) -> Result<()> {
    // 构建步骤日志统一走 Output：CLI 行式直接打印，TUI 会话转成日志事件。
    let log = |text: String| out.log("", LogLevel::Info, &text);
    // 与 `android init/sync` 共用同一套命名：优先取 [lib].name，缺省才是包名下划线化。
    // 两者不一致时（例如为 trunk 区分 lib/bin 而改名），.so 路径必须以真实 lib 名为准。
    let (name, lib_name) = crate::android::read_project_names(std::path::Path::new("Cargo.toml"))?;
    let abi = cfg.primary_abi();
    let platform_api = cfg.platform_api().to_string();
    let do_strip = cfg.strip();
    let profile = resolve_profile(release, profile, cfg.profile());
    let release = profile.release_like;
    let build_type = profile
        .name
        .clone()
        .unwrap_or_else(|| if release { "release" } else { "debug" }.to_string());
    let gradle_task = if release {
        "assembleRelease"
    } else {
        "assembleDebug"
    };

    log(format!(
        "{} 构建 {} (profile={}, abi={}, strip={})...",
        style("🔨").cyan(),
        style(&name).bold(),
        build_type,
        abi,
        do_strip
    ));

    // 清理 jniLibs/<abi> 中上一次构建遗留的 .so。
    // cargo ndk 只写出目标 lib，旧布局/旧 crate 名留下的 .so 会被 gradle 一起打进 APK
    // （rumark 曾因此多打包 459MB）， Android NativeActivity 也只会加载目标 lib。
    let jni_libs = jni_libs_dir();

    // Step 1: cargo ndk build
    log(format!("\n{} Step 1/3: cargo ndk build", style("▸").cyan()));
    let mut ndk_args = vec![
        "ndk".to_string(),
        "-t".to_string(),
        abi.clone(),
        "-P".to_string(),
        platform_api,
        "-o".to_string(),
        jni_libs.clone(),
        "build".to_string(),
    ];
    // 显式档位走 `--profile <name>`（含 `release` / `dev`）；只有 `--release`
    // 没配档位时补 `--release`，否则 cargo 会静默按 dev 编译。
    ndk_args.extend(profile_args(&profile));
    // Android NativeActivity 只加载 lib<name>.so（cdylib），不执行 bin target。
    // 只构建 --lib：避开桌面 bin 的 `fn main` 与 rgpui-android ASLR 锚点 `main` 的重复符号冲突
    // （已有 workspace 项目同时带 bin 与 lib 时必现），也省去无用链接。
    ndk_args.push("--lib".to_string());
    ndk_args.push("-p".to_string());
    ndk_args.push(name);
    if let Some(features) = features {
        ndk_args.push("--features".to_string());
        ndk_args.push(features.to_string());
    }

    let mut cmd = Command::new("cargo");
    cmd.args(&ndk_args);
    if !release && !cfg.debug_symbols() {
        // debug 的 DWARF 最终会被 strip 掉；不生成能让 target 里的 .so 小一个数量级，
        // 链接也明显更快。需要 ndk-gdb 时在 rgpui.toml 设 debug_symbols = true。
        cmd.env("CARGO_PROFILE_DEV_DEBUG", "0");
    }
    let status = output::run_command(&mut cmd, out)
        .context("cargo ndk 启动失败，请确认 cargo-ndk 已安装 (cargo install cargo-ndk)")?;
    if !status.success() {
        anyhow::bail!("cargo ndk build 失败");
    }
    // cargo ndk 也可能顺带写入依赖的 .so（如 printpdf / rust-fontconfig），
    // 清理必须放在 cargo ndk 之后、gradle 打包之前。
    clean_stale_libs(&jni_libs, &abi, &format!("lib{lib_name}.so"), out);

    // Step 2: strip debug symbols
    log(format!(
        "\n{} Step 2/3: strip debug symbols",
        style("▸").cyan()
    ));
    let so_path = format!("{}/{}/lib{}.so", jni_libs, abi, lib_name);

    if !do_strip {
        log(format!("  {} strip 已按配置关闭", style("→").dim()));
    } else if Path::new(&so_path).exists() {
        if let Some(strip_bin) = find_llvm_strip() {
            let mut strip_cmd = Command::new(&strip_bin);
            strip_cmd.args(["--strip-debug", &so_path]);
            match output::run_command(&mut strip_cmd, out) {
                Ok(s) if s.success() => {
                    let size = std::fs::metadata(&so_path).map(|m| m.len()).unwrap_or(0);
                    log(format!(
                        "  {} 已 strip ({:.1} MB)",
                        style("✓").green(),
                        size as f64 / 1_048_576.0
                    ));
                }
                _ => {
                    log(format!(
                        "  {} strip 失败，继续构建（APK 体积会偏大）",
                        style("⚠").yellow()
                    ));
                }
            }
        } else {
            log(format!(
                "  {} llvm-strip 未找到，跳过 strip",
                style("⚠").yellow()
            ));
        }
    } else {
        log(format!("  {} .so 不存在: {}", style("⚠").yellow(), so_path));
    }

    // Step 3: gradle build
    log(format!(
        "\n{} Step 3/3: gradlew {}",
        style("▸").cyan(),
        gradle_task
    ));
    if !Path::new("android").exists() {
        anyhow::bail!("当前目录下找不到 android/ 目录，请确认在 rgpui 项目根目录运行");
    }

    let gradlew = if cfg!(windows) {
        "android/gradlew.bat"
    } else {
        "./android/gradlew"
    };

    let mut gradle_cmd = Command::new(gradlew);
    gradle_cmd.args(["-p", "android", gradle_task]);
    let status = output::run_command(&mut gradle_cmd, out).context("gradlew 启动失败")?;
    if !status.success() {
        anyhow::bail!("gradlew {} 失败", gradle_task);
    }

    let apk_path = crate::install::apk_path(release);
    let apk_size = std::fs::metadata(&apk_path)
        .map(|m| format!("{:.1} MB", m.len() as f64 / 1_048_576.0))
        .unwrap_or_else(|_| "unknown".into());

    log(format!(
        "\n{} 构建成功！APK: {} ({})",
        style("✅").green(),
        apk_path,
        apk_size
    ));
    if release && !Path::new("android/keystore.properties").exists() {
        log(format!(
            "  {} 未找到 android/keystore.properties，当前 release 包使用 debug 证书签名，不能用于正式发布；\n    运行 `rgpui android keystore` 自动生成并配置 release 证书（或参考 docs/mobile/android-guide.md §7 手动配置）",
            style("⚠").yellow()
        ));
    }

    Ok(())
}

/// jniLibs 输出目录：项目把 Android 构建产物统一到 target 时（app/build.gradle.kts 引用
/// `target/android/jniLibs`），cargo-ndk 也直接写入 target；旧项目仍沿用源码树目录。
fn jni_libs_dir() -> String {
    let gradle = fs::read_to_string("android/app/build.gradle.kts").unwrap_or_default();
    if gradle.contains("target/android/jniLibs") {
        "target/android/jniLibs".into()
    } else {
        "android/app/src/main/jniLibs".into()
    }
}

/// 删除 jniLibs/<abi> 中除目标 lib 之外的 .so（仅限本 CLI 管理的构建输出目录）。
fn clean_stale_libs(jni_libs: &str, abi: &str, target_lib: &str, out: &Arc<dyn Output>) {
    let dir = Path::new(jni_libs).join(abi);
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.extension().and_then(|e| e.to_str()) == Some("so") && name != target_lib {
            let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            match fs::remove_file(&path) {
                Ok(()) => out.log(
                    "",
                    LogLevel::Info,
                    &format!(
                        "  {} 清理过期 .so: {} ({:.1} MB)",
                        style("→").dim(),
                        name,
                        size as f64 / 1_048_576.0
                    ),
                ),
                Err(err) => out.log(
                    "",
                    LogLevel::Warn,
                    &format!("  {} 无法清理 {}: {}", style("⚠").yellow(), name, err),
                ),
            }
        }
    }
}

fn find_llvm_strip() -> Option<String> {
    let ndk_dir = find_ndk_dir()?;
    let triple = if cfg!(windows) {
        "windows-x86_64"
    } else if cfg!(target_os = "macos") {
        "darwin-x86_64"
    } else {
        "linux-x86_64"
    };
    let ext = if cfg!(windows) { ".exe" } else { "" };
    let path = format!(
        "{}/toolchains/llvm/prebuilt/{}/bin/llvm-strip{}",
        ndk_dir, triple, ext
    );
    if std::path::Path::new(&path).exists() {
        Some(path)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{profile_args, resolve_profile};

    #[test]
    fn resolve_profile_prefers_cli_then_config_then_release() {
        // CLI 优先
        let p = resolve_profile(false, Some("size"), Some("profile-from-config"));
        assert_eq!(p.name.as_deref(), Some("size"));
        assert!(p.release_like);
        // 配置次之
        let p = resolve_profile(false, None, Some("size"));
        assert_eq!(p.name.as_deref(), Some("size"));
        assert!(p.release_like);
        // 都没配时仍是 --release / dev 的旧行为
        let p = resolve_profile(true, None, None);
        assert_eq!(p.name, None);
        assert!(p.release_like);
        let p = resolve_profile(false, None, None);
        assert_eq!(p.name, None);
        assert!(!p.release_like);
    }

    #[test]
    fn resolve_profile_dev_is_debug_packaging() {
        let p = resolve_profile(true, Some("dev"), None);
        assert_eq!(p.name.as_deref(), Some("dev"));
        assert!(!p.release_like);
    }

    /// 回归：`--release` 不带档位时必须给 cargo 传 `--release`，否则实际编成 dev。
    #[test]
    fn release_without_profile_passes_release_flag_to_cargo() {
        let p = resolve_profile(true, None, None);
        assert_eq!(profile_args(&p), vec!["--release".to_string()]);
        let p = resolve_profile(false, None, None);
        assert!(profile_args(&p).is_empty());
        let p = resolve_profile(true, Some("size"), None);
        assert_eq!(
            profile_args(&p),
            vec!["--profile".to_string(), "size".to_string()]
        );
    }
}

fn find_ndk_dir() -> Option<String> {
    if let Ok(p) = std::env::var("ANDROID_NDK_HOME")
        && std::path::Path::new(&p).is_dir()
    {
        return Some(p);
    }
    if let Ok(sdk) = std::env::var("ANDROID_HOME").or_else(|_| std::env::var("ANDROID_SDK_ROOT")) {
        let ndk_dir = std::path::PathBuf::from(sdk).join("ndk");
        if ndk_dir.is_dir() {
            let mut versions: Vec<String> = std::fs::read_dir(&ndk_dir)
                .ok()?
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect();
            versions.sort();
            return versions
                .last()
                .map(|v| ndk_dir.join(v).to_string_lossy().to_string());
        }
    }
    None
}
