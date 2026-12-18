use anyhow::{Context, Result};
use console::style;
use std::fs;
use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::new::{
    ANDROID_GITIGNORE, COLORS_XML, GLUE_JAVA_FILES, GRADLE_WRAPPER_PROPERTIES,
    IC_LAUNCHER_FOREGROUND_XML, IC_LAUNCHER_ROUND_XML, IC_LAUNCHER_XML,
    KEYSTORE_PROPERTIES_EXAMPLE, android_manifest, app_build_gradle, copy_file, root_build_gradle,
    settings_gradle, template_android_dir, write_file,
};

/// `rgpui android init` - 给已有项目补齐 Android 目标目录。
pub fn init(cfg: &Config, force: bool) -> Result<()> {
    let project_dir = PathBuf::from(".");
    let cargo_toml_path = project_dir.join("Cargo.toml");
    if !cargo_toml_path.exists() {
        anyhow::bail!("当前目录没有 Cargo.toml，请在 Rust 项目根目录运行");
    }

    let (package_name, lib_name) = read_project_names(&cargo_toml_path)?;
    let android_dir = project_dir.join("android");
    if android_dir.exists() && !force {
        anyhow::bail!("android/ 目录已存在；如需覆盖框架管理文件请使用 --force");
    }

    let package_id = format!("{}{}", cfg.package_prefix(), package_name.replace('-', "_"));
    let display_name = display_name(&package_name);

    println!(
        "{} 初始化 Android 目标: {} ...",
        style("🔧").cyan(),
        style(&package_name).bold()
    );

    let dirs = [
        "android/app/src/main/res/values",
        "android/app/src/main/res/drawable",
        "android/app/src/main/res/mipmap-anydpi-v26",
        "android/gradle/wrapper",
        "android/app/src/main/java/launcher/rgpui",
    ];
    for d in &dirs {
        fs::create_dir_all(project_dir.join(d))?;
    }

    // 应用可定制文件：仅在缺失时创建，避免覆盖用户修改
    write_file_if_missing(
        &project_dir.join("android/build.gradle.kts"),
        &root_build_gradle(),
    )?;
    write_file_if_missing(
        &project_dir.join("android/settings.gradle.kts"),
        &settings_gradle(&package_name),
    )?;
    write_file_if_missing(
        &project_dir.join("android/app/build.gradle.kts"),
        &app_build_gradle(&package_id, cfg),
    )?;
    write_file_if_missing(
        &project_dir.join("android/app/src/main/AndroidManifest.xml"),
        &android_manifest(&lib_name, &display_name),
    )?;
    write_file_if_missing(
        &project_dir.join("android/app/src/main/res/values/colors.xml"),
        COLORS_XML,
    )?;
    write_file_if_missing(
        &project_dir.join("android/app/src/main/res/drawable/ic_launcher_foreground.xml"),
        IC_LAUNCHER_FOREGROUND_XML,
    )?;
    write_file_if_missing(
        &project_dir.join("android/app/src/main/res/mipmap-anydpi-v26/ic_launcher.xml"),
        IC_LAUNCHER_XML,
    )?;
    write_file_if_missing(
        &project_dir.join("android/app/src/main/res/mipmap-anydpi-v26/ic_launcher_round.xml"),
        IC_LAUNCHER_ROUND_XML,
    )?;
    write_file(
        &project_dir.join("android/gradle/wrapper/gradle-wrapper.properties"),
        GRADLE_WRAPPER_PROPERTIES,
    )?;
    write_file_if_missing(&project_dir.join("android/.gitignore"), ANDROID_GITIGNORE)?;
    write_file_if_missing(
        &project_dir.join("android/keystore.properties.example"),
        KEYSTORE_PROPERTIES_EXAMPLE,
    )?;

    copy_gradle_wrapper(&project_dir)?;
    copy_glue_java(&project_dir, &lib_name, false, false)?;

    println!("\n{} Android 目标已初始化\n", style("✅").green(),);
    println!("下一步：");
    println!("  1. 检查 Cargo.toml 是否包含 cdylib/staticlib/rlib 以及 android 依赖");
    println!("  2. rgpui android build");
    println!("  3. rgpui android run");
    Ok(())
}

/// `rgpui android sync` - 同步框架胶水 Java 文件。
pub fn sync(dry_run: bool, migrate_package: bool, fix_manifest: bool) -> Result<()> {
    let project_dir = PathBuf::from(".");
    let cargo_toml_path = project_dir.join("Cargo.toml");
    if !cargo_toml_path.exists() {
        anyhow::bail!("当前目录没有 Cargo.toml，请在 Rust 项目根目录运行");
    }
    let (_package_name, lib_name) = read_project_names(&cargo_toml_path)?;
    let android_dir = project_dir.join("android");
    if !android_dir.exists() {
        anyhow::bail!("android/ 目录不存在，请先运行 rgpui android init");
    }

    println!(
        "{} 同步框架胶水 Java{}",
        style("🔄").cyan(),
        if dry_run { "（dry-run）" } else { "" }
    );
    copy_glue_java(&project_dir, &lib_name, dry_run, migrate_package)?;
    check_manifest(&project_dir, &lib_name, dry_run, fix_manifest);
    check_gradle(&project_dir);
    Ok(())
}

fn copy_gradle_wrapper(project_dir: &Path) -> Result<()> {
    let template_dir = template_android_dir();
    copy_file(
        &template_dir.join("gradlew"),
        &project_dir.join("android/gradlew"),
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(
            project_dir.join("android/gradlew"),
            std::fs::Permissions::from_mode(0o755),
        )?;
    }
    copy_file(
        &template_dir.join("gradlew.bat"),
        &project_dir.join("android/gradlew.bat"),
    )?;
    copy_file(
        &template_dir.join("gradle/wrapper/gradle-wrapper.jar"),
        &project_dir.join("android/gradle/wrapper/gradle-wrapper.jar"),
    )?;
    Ok(())
}

pub(crate) fn copy_glue_java(
    project_dir: &Path,
    lib_name: &str,
    dry_run: bool,
    migrate_package: bool,
) -> Result<()> {
    let template_dir = template_android_dir();
    let java_base = project_dir.join("android/app/src/main/java");
    let old_base = java_base.join("rs/rgpui");
    let new_base = java_base.join("launcher/rgpui");

    if old_base.exists() {
        if migrate_package {
            migrate_old_glue(&old_base, dry_run)?;
        } else {
            println!(
                "  {} 检测到旧包名目录 rs/rgpui；同步会写入 launcher/rgpui。可加 --migrate-package 清理旧目录中的已知胶水文件。",
                style("!").yellow()
            );
        }
    }

    fs::create_dir_all(&new_base)?;
    let mut changed = 0usize;
    for rel in GLUE_JAVA_FILES {
        let src = template_dir.join("app/src/main/java").join(rel);
        let dst = java_base.join(rel);
        let content =
            fs::read_to_string(&src).with_context(|| format!("读取模板失败: {}", src.display()))?;
        let content = if rel.ends_with("RgpuiInputActivity.java") {
            if !content.contains("__RGPUI_LIB_NAME__") {
                anyhow::bail!("模板损坏：RgpuiInputActivity.java 缺少 __RGPUI_LIB_NAME__ 占位符");
            }
            content.replace("__RGPUI_LIB_NAME__", lib_name)
        } else {
            content
        };

        let old = fs::read_to_string(&dst).ok();
        if old.as_deref() == Some(&content) {
            println!("  {} {}", style("=").dim(), rel);
            continue;
        }
        changed += 1;
        if dry_run {
            println!("  {} {}", style("~").yellow(), rel);
        } else {
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&dst, content)?;
            println!("  {} {}", style("+").green(), rel);
        }
    }

    if changed == 0 {
        println!("  {} 框架胶水已是最新", style("✅").green());
    } else if dry_run {
        println!(
            "  {} {changed} 个文件将更新（dry-run 未写入）",
            style("i").cyan()
        );
    } else {
        println!("  {} 已更新 {changed} 个框架胶水文件", style("✅").green());
    }
    Ok(())
}

/// 将旧 `rs/rgpui` 目录中的已知框架胶水文件迁移清理。
fn migrate_old_glue(old_base: &Path, dry_run: bool) -> Result<()> {
    let old_files = [
        // 旧命名（Gpui*）与新命名（Rgpui*）都清理，兼容升级路径
        "GpuiAudio.java",
        "GpuiAuthActivity.java",
        "GpuiCalendar.java",
        "GpuiClipboard.java",
        "GpuiContacts.java",
        "GpuiDeepLink.java",
        "GpuiFilePicker.java",
        "GpuiImagePicker.java",
        "GpuiInAppReview.java",
        "GpuiInputActivity.java",
        "GpuiInputConnection.java",
        "GpuiInputView.java",
        "GpuiLocalAuth.java",
        "GpuiLocation.java",
        "GpuiMapsLauncher.java",
        "GpuiMediaSession.java",
        "GpuiMicrophone.java",
        "GpuiNotifications.java",
        "GpuiPathPicker.java",
        "GpuiPermissionActivity.java",
        "GpuiPermissions.java",
        "GpuiPickerActivity.java",
        "RgpuiAudio.java",
        "RgpuiAuthActivity.java",
        "RgpuiCalendar.java",
        "RgpuiClipboard.java",
        "RgpuiContacts.java",
        "RgpuiDeepLink.java",
        "RgpuiFilePicker.java",
        "RgpuiImagePicker.java",
        "RgpuiInAppReview.java",
        "RgpuiInputActivity.java",
        "RgpuiInputConnection.java",
        "RgpuiInputView.java",
        "RgpuiLocalAuth.java",
        "RgpuiLocation.java",
        "RgpuiMapsLauncher.java",
        "RgpuiMediaSession.java",
        "RgpuiMicrophone.java",
        "RgpuiNotifications.java",
        "RgpuiPathPicker.java",
        "RgpuiPermissionActivity.java",
        "RgpuiPermissions.java",
        "RgpuiPickerActivity.java",
    ];
    for name in old_files {
        let path = old_base.join(name);
        if !path.exists() {
            continue;
        }
        if dry_run {
            println!("  {} 删除旧胶水 rs/rgpui/{name}", style("-").yellow());
        } else {
            fs::remove_file(&path)
                .with_context(|| format!("删除旧胶水失败: {}", path.display()))?;
            println!("  {} 删除旧胶水 rs/rgpui/{name}", style("-").green());
        }
    }
    if !dry_run {
        remove_dir_if_empty(old_base)?;
        if let Some(rs_dir) = old_base.parent() {
            remove_dir_if_empty(rs_dir)?;
        }
    } else if !dir_is_empty_or_missing(old_base) {
        println!(
            "  {} rs/rgpui 中还有非框架文件，需手动检查",
            style("!").yellow()
        );
    } else {
        println!("  {} 将清理空目录 rs/rgpui", style("-").yellow());
    }
    Ok(())
}

fn dir_is_empty_or_missing(path: &Path) -> bool {
    match fs::read_dir(path) {
        Ok(mut entries) => entries.next().is_none(),
        Err(_) => true,
    }
}

fn remove_dir_if_empty(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    if fs::read_dir(path)?.next().is_none() {
        fs::remove_dir(path)?;
    }
    Ok(())
}

/// 检查 AndroidManifest 中框架胶水组件声明。
fn check_manifest(project_dir: &Path, lib_name: &str, dry_run: bool, fix_manifest: bool) {
    let manifest = project_dir.join("android/app/src/main/AndroidManifest.xml");
    let Ok(text) = fs::read_to_string(&manifest) else {
        println!(
            "  {} 未找到 AndroidManifest.xml，跳过组件检查",
            style("!").yellow()
        );
        return;
    };
    let required = [
        "launcher.rgpui.RgpuiInputActivity",
        "launcher.rgpui.RgpuiPathPicker",
        "launcher.rgpui.RgpuiPermissionActivity",
    ];
    let mut missing = Vec::new();
    for name in required {
        if !text.contains(name) {
            missing.push(name);
        }
    }
    if missing.is_empty() {
        println!("  {} AndroidManifest 组件检查通过", style("✅").green());
    } else {
        println!(
            "  {} AndroidManifest 缺少框架组件声明：{}",
            style("!").yellow(),
            missing.join(", ")
        );
        let mut snippets = Vec::new();
        for name in &missing {
            let snippet = match *name {
                "launcher.rgpui.RgpuiInputActivity" => {
                    r#"        <activity
            android:name="launcher.rgpui.RgpuiInputActivity"
            android:exported="true"
            android:launchMode="singleTask"
            android:configChanges="orientation|screenSize|screenLayout|smallestScreenSize|keyboardHidden|keyboard|navigation|uiMode|density"
            android:screenOrientation="unspecified">
            <meta-data
                android:name="android.app.lib_name"
                android:value="__RGPUI_LIB_NAME__" />
            <intent-filter>
                <action android:name="android.intent.action.MAIN" />
                <category android:name="android.intent.category.LAUNCHER" />
            </intent-filter>
        </activity>"#
                }
                "launcher.rgpui.RgpuiPathPicker" => {
                    r#"        <activity
            android:name="launcher.rgpui.RgpuiPathPicker"
            android:exported="false"
            android:theme="@android:style/Theme.Translucent.NoTitleBar"
            android:configChanges="orientation|screenSize|screenLayout|smallestScreenSize|keyboardHidden|keyboard|navigation|uiMode|density"
        />"#
                }
                "launcher.rgpui.RgpuiPermissionActivity" => {
                    r#"        <activity
            android:name="launcher.rgpui.RgpuiPermissionActivity"
            android:exported="false"
            android:theme="@android:style/Theme.Translucent.NoTitleBar"
        />"#
                }
                _ => "",
            };
            if !snippet.is_empty() {
                let snippet = snippet.replace("__RGPUI_LIB_NAME__", lib_name);
                println!("  {} 建议补齐：\n{}", style("i").cyan(), snippet);
                snippets.push(snippet);
            }
        }

        if fix_manifest {
            if let Some(pos) = text.rfind("</application>") {
                let mut patched = text.clone();
                let insert = format!("{}\n    ", snippets.join("\n"));
                patched.insert_str(pos, &insert);
                if dry_run {
                    println!(
                        "  {} 将自动补齐 {} 个 manifest 组件（dry-run 未写入）",
                        style("i").cyan(),
                        snippets.len()
                    );
                } else {
                    match fs::write(&manifest, patched) {
                        Ok(()) => println!(
                            "  {} 已自动补齐 {} 个 manifest 组件",
                            style("✅").green(),
                            snippets.len()
                        ),
                        Err(err) => {
                            println!("  {} 自动补齐 manifest 失败：{err}", style("!").yellow())
                        }
                    }
                }
            } else {
                println!(
                    "  {} 未找到 </application>，无法自动补齐 manifest",
                    style("!").yellow()
                );
            }
        } else {
            println!(
                "  {} 可运行 rgpui android sync --fix-manifest 自动补齐，或 android init --force 重新生成框架管理文件",
                style("i").cyan()
            );
        }
    }
    if text.contains("rs.rgpui.") {
        println!(
            "  {} AndroidManifest 仍包含旧包名 rs.rgpui，请更新为 launcher.rgpui",
            style("!").yellow()
        );
    }

    // 检查 NativeActivity 的 lib_name 元数据是否与 Cargo lib 名一致
    let lib_name_meta = format!("android:value=\"{}\"", lib_name);
    if text.contains("android.app.lib_name") && !text.contains(&lib_name_meta) {
        println!(
            "  {} AndroidManifest 的 android.app.lib_name 与 Cargo lib 名 `{}` 不一致，请检查 <meta-data android:name=\"android.app.lib_name\" android:value=\"...\" />",
            style("!").yellow(),
            lib_name
        );
    } else if !text.contains("android.app.lib_name") {
        println!(
            "  {} AndroidManifest 缺少 android.app.lib_name meta-data（应为 `{}`）",
            style("!").yellow(),
            lib_name
        );
    }
}

/// 检查 app/build.gradle.kts 的关键配置（cargo-ndk jniLibs、ABI 过滤、namespace）。
fn check_gradle(project_dir: &Path) {
    let gradle = project_dir.join("android/app/build.gradle.kts");
    let Ok(text) = fs::read_to_string(&gradle) else {
        println!(
            "  {} 未找到 android/app/build.gradle.kts，跳过 Gradle 检查",
            style("!").yellow()
        );
        return;
    };
    let mut warnings = Vec::new();
    if !text.contains("src/main/jniLibs") {
        warnings.push(
            "缺少 jniLibs.srcDirs(\"src/main/jniLibs\")，cargo-ndk 输出的 .so 可能不会被打包"
                .to_string(),
        );
    }
    if !text.contains("abiFilters") {
        warnings.push(
            "缺少 ndk.abiFilters，可能导致打包所有 ABI 或与 cargo-ndk 目标不一致".to_string(),
        );
    }
    if !text.contains("namespace") {
        warnings.push("缺少 namespace 配置".to_string());
    }
    if !text.contains("applicationId") {
        warnings.push("缺少 applicationId 配置".to_string());
    }
    // 框架胶水 Java 依赖这些 AndroidX 包，缺任意一个都会在 compileDebugJavaWithJavac 失败。
    let required_deps = [
        (
            "androidx.core:core",
            "androidx.core:core:1.13.1（FileProvider 等）",
        ),
        (
            "androidx.fragment:fragment",
            "androidx.fragment:fragment:1.5.4（RgpuiAuthActivity）",
        ),
        (
            "androidx.biometric:biometric",
            "androidx.biometric:biometric:1.1.0（RgpuiAuthActivity）",
        ),
        (
            "androidx.media:media",
            "androidx.media:media:1.7.0（RgpuiMediaSession）",
        ),
    ];
    let missing_deps: Vec<&str> = required_deps
        .iter()
        .filter(|(dep, _)| !text.contains(dep))
        .map(|(_, hint)| *hint)
        .collect();
    if !missing_deps.is_empty() {
        warnings.push(format!(
            "Gradle 缺少胶水所需依赖（请在 dependencies {{ }} 中添加 implementation(...)）：{}",
            missing_deps.join("；")
        ));
    }

    if warnings.is_empty() {
        println!("  {} Gradle 关键配置检查通过", style("✅").green());
    } else {
        for w in warnings {
            println!("  {} {w}", style("!").yellow());
        }
        println!(
            "  {} 可参考 rgpui new 生成的模板或 docs/mobile/android-guide.md",
            style("i").cyan()
        );
    }
}
fn read_project_names(cargo_toml_path: &Path) -> Result<(String, String)> {
    let text = fs::read_to_string(cargo_toml_path)?;
    let value: toml::Value = toml::from_str(&text).context("解析 Cargo.toml 失败")?;
    let package_name = value
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(|n| n.as_str())
        .map(|s| s.to_string());
    let Some(package_name) = package_name else {
        if value.get("workspace").is_some() {
            anyhow::bail!(
                "当前目录是 Cargo workspace 根，请在包含 [package] 的应用 crate 目录运行（例如 crates/my-app）"
            );
        }
        anyhow::bail!("Cargo.toml 缺少 [package].name");
    };
    let lib_name = value
        .get("lib")
        .and_then(|l| l.get("name"))
        .and_then(|n| n.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| package_name.replace('-', "_"));
    Ok((package_name, lib_name))
}

fn display_name(package_name: &str) -> String {
    package_name
        .split(['-', '_'])
        .filter(|s| !s.is_empty())
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                None => String::new(),
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// 仅在文件不存在时写入，避免覆盖应用自定义文件。
fn write_file_if_missing(path: &Path, content: &str) -> Result<()> {
    if path.exists() {
        println!("  {} {} (已存在，跳过)", style("=").dim(), path.display());
        return Ok(());
    }
    write_file(path, content)
}
