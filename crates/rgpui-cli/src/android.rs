use anyhow::{Context, Result};
use console::style;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::config::Config;
use crate::new::{
    ANDROID_GITIGNORE, COLORS_XML, FILE_PATHS_XML, GLUE_JAVA_FILES, GRADLE_PROPERTIES,
    GRADLE_WRAPPER_PROPERTIES, IC_LAUNCHER_BACKGROUND_XML, IC_LAUNCHER_FOREGROUND_XML,
    IC_LAUNCHER_ROUND_XML, IC_LAUNCHER_XML, KEYSTORE_PROPERTIES_EXAMPLE, SPLASH_WINDOW_XML,
    STYLES_XML, STYLES_XML_V31, android_manifest, app_build_gradle, copy_file, root_build_gradle,
    settings_gradle, template_android_dir, write_file,
};
use crate::output::{LogLevel, Output};

/// `rgpui android init` - 给已有项目补齐 Android 目标目录。
///
/// `splash` 由 `--no-splash` 覆盖 `[android] splash` 配置后传入。
/// `fix_cargo` 为已有代码项目补 `[lib]` cdylib 与 Android 目标依赖。
pub fn init(
    cfg: &Config,
    force: bool,
    splash: bool,
    fix_cargo: bool,
    out: &Arc<dyn Output>,
) -> Result<()> {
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

    // 已有代码项目：init 只负责 android/ 目录，Rust 侧是否就绪单独体检并提示。
    // --fix-cargo 会保守追加缺失的 [lib] 与 Android 目标依赖（不覆盖已有内容）。
    if fix_cargo {
        fix_cargo_for_android(&project_dir, &lib_name, cfg, out)?;
    }
    report_rust_readiness(&project_dir, out);

    let package_id = format!("{}{}", cfg.package_prefix(), package_name.replace('-', "_"));
    let display_name = display_name(&package_name);

    out.log(
        "",
        LogLevel::Info,
        &format!(
            "{} 初始化 Android 目标: {} ...",
            style("🔧").cyan(),
            style(&package_name).bold()
        ),
    );

    let dirs = [
        "android/app/src/main/res/values",
        "android/app/src/main/res/drawable",
        "android/app/src/main/res/xml",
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
        out,
    )?;
    write_file_if_missing(
        &project_dir.join("android/settings.gradle.kts"),
        &settings_gradle(&package_name),
        out,
    )?;
    write_file_if_missing(
        &project_dir.join("android/app/build.gradle.kts"),
        &app_build_gradle(&package_id, &display_name, cfg),
        out,
    )?;
    write_file_if_missing(
        &project_dir.join("android/app/src/main/AndroidManifest.xml"),
        &android_manifest(&lib_name),
        out,
    )?;
    write_file_if_missing(
        &project_dir.join("android/app/src/main/res/values/colors.xml"),
        COLORS_XML,
        out,
    )?;
    // FileProvider 路径由框架管理：图片选择拍照与系统分享依赖，缺失会运行期崩溃。
    write_file(
        &project_dir.join("android/app/src/main/res/xml/file_paths.xml"),
        FILE_PATHS_XML,
    )?;
    // 启动页资源由框架管理：init --force 时也覆盖，保证已有目标补齐后一定生效。
    write_file(
        &project_dir.join("android/app/src/main/res/values/styles.xml"),
        STYLES_XML,
    )?;
    // v31 系统启动画面样式只在缺失时补齐：已有工程可能自定义过深色启动底色。
    write_file_if_missing(
        &project_dir.join("android/app/src/main/res/values-v31/styles.xml"),
        STYLES_XML_V31,
        out,
    )?;
    write_file(
        &project_dir.join("android/app/src/main/res/drawable/rgpui_splash_window.xml"),
        SPLASH_WINDOW_XML,
    )?;
    write_file_if_missing(
        &project_dir.join("android/app/src/main/res/drawable/ic_launcher_background.xml"),
        IC_LAUNCHER_BACKGROUND_XML,
        out,
    )?;
    write_file_if_missing(
        &project_dir.join("android/app/src/main/res/drawable/ic_launcher_foreground.xml"),
        IC_LAUNCHER_FOREGROUND_XML,
        out,
    )?;
    write_file_if_missing(
        &project_dir.join("android/app/src/main/res/mipmap-anydpi-v26/ic_launcher.xml"),
        IC_LAUNCHER_XML,
        out,
    )?;
    write_file_if_missing(
        &project_dir.join("android/app/src/main/res/mipmap-anydpi-v26/ic_launcher_round.xml"),
        IC_LAUNCHER_ROUND_XML,
        out,
    )?;
    write_file(
        &project_dir.join("android/gradle/wrapper/gradle-wrapper.properties"),
        GRADLE_WRAPPER_PROPERTIES,
    )?;
    // gradle.properties：已有工程若缺，AGP 8.x 会在 checkDebugAarMetadata 失败。
    write_file_if_missing(
        &project_dir.join("android/gradle.properties"),
        GRADLE_PROPERTIES,
        out,
    )?;
    write_file_if_missing(
        &project_dir.join("android/.gitignore"),
        ANDROID_GITIGNORE,
        out,
    )?;
    write_file_if_missing(
        &project_dir.join("android/keystore.properties.example"),
        KEYSTORE_PROPERTIES_EXAMPLE,
        out,
    )?;

    copy_gradle_wrapper(&project_dir)?;
    copy_glue_java(&project_dir, &lib_name, false, false, splash, out)?;

    out.log(
        "",
        LogLevel::Ok,
        &format!("\n{} Android 目标已初始化\n", style("✅").green()),
    );
    out.log("", LogLevel::Info, "下一步：");
    out.log(
        "",
        LogLevel::Info,
        "  1. 检查 Cargo.toml 是否包含 cdylib/staticlib/rlib 以及 android 依赖",
    );
    out.log("", LogLevel::Info, "  2. rgpui android build");
    out.log("", LogLevel::Info, "  3. rgpui android run");
    Ok(())
}

/// `rgpui android sync` - 同步框架胶水 Java 与启动页资源。
///
/// `splash` 由 `--no-splash` 覆盖 `[android] splash` 配置后传入。
pub fn sync(
    dry_run: bool,
    migrate_package: bool,
    fix_manifest: bool,
    splash: bool,
    out: &Arc<dyn Output>,
) -> Result<()> {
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

    out.log(
        "",
        LogLevel::Info,
        &format!(
            "{} 同步框架胶水与资源{}",
            style("🔄").cyan(),
            if dry_run { "（dry-run）" } else { "" }
        ),
    );
    copy_glue_java(
        &project_dir,
        &lib_name,
        dry_run,
        migrate_package,
        splash,
        out,
    )?;
    sync_framework_resources(&project_dir, dry_run, out)?;
    // Android 12+ 系统启动画面样式：只在缺失时补，不覆盖应用自定义的 v31 主题。
    if !project_dir
        .join("android/app/src/main/res/values-v31/styles.xml")
        .exists()
    {
        if dry_run {
            out.log(
                "",
                LogLevel::Info,
                &format!(
                    "  {} {}",
                    style("~").yellow(),
                    "android/app/src/main/res/values-v31/styles.xml"
                ),
            );
        } else {
            write_file(
                &project_dir.join("android/app/src/main/res/values-v31/styles.xml"),
                STYLES_XML_V31,
            )?;
            out.log(
                "",
                LogLevel::Info,
                &format!(
                    "  {} {}",
                    style("+").green(),
                    "android/app/src/main/res/values-v31/styles.xml"
                ),
            );
        }
    }
    check_manifest(&project_dir, &lib_name, dry_run, fix_manifest, out);
    check_manifest_theme(&project_dir, dry_run, fix_manifest, out);
    check_gradle(&project_dir, out);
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
    splash: bool,
    out: &Arc<dyn Output>,
) -> Result<()> {
    let template_dir = template_android_dir();
    let java_base = project_dir.join("android/app/src/main/java");
    let old_base = java_base.join("rs/rgpui");
    let new_base = java_base.join("launcher/rgpui");

    if old_base.exists() {
        if migrate_package {
            migrate_old_glue(&old_base, dry_run, out)?;
        } else {
            out.log(
                "",
                LogLevel::Warn,
                &format!(
                    "  {} 检测到旧包名目录 rs/rgpui；同步会写入 launcher/rgpui。可加 --migrate-package 清理旧目录中的已知胶水文件。",
                    style("!").yellow()
                ),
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
        } else if rel.ends_with("RgpuiSplash.java") {
            if !content.contains("__RGPUI_SPLASH_ENABLED__") {
                anyhow::bail!("模板损坏：RgpuiSplash.java 缺少 __RGPUI_SPLASH_ENABLED__ 占位符");
            }
            content.replace(
                "__RGPUI_SPLASH_ENABLED__",
                if splash { "true" } else { "false" },
            )
        } else {
            content
        };

        let old = fs::read_to_string(&dst).ok();
        if old.as_deref() == Some(&content) {
            out.log(
                "",
                LogLevel::Info,
                &format!("  {} {}", style("=").dim(), rel),
            );
            continue;
        }
        changed += 1;
        if dry_run {
            out.log(
                "",
                LogLevel::Info,
                &format!("  {} {}", style("~").yellow(), rel),
            );
        } else {
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&dst, content)?;
            out.log(
                "",
                LogLevel::Info,
                &format!("  {} {}", style("+").green(), rel),
            );
        }
    }

    if changed == 0 {
        out.log(
            "",
            LogLevel::Ok,
            &format!("  {} 框架胶水已是最新", style("✅").green()),
        );
    } else if dry_run {
        out.log(
            "",
            LogLevel::Info,
            &format!(
                "  {} {changed} 个文件将更新（dry-run 未写入）",
                style("i").cyan()
            ),
        );
    } else {
        out.log(
            "",
            LogLevel::Ok,
            &format!("  {} 已更新 {changed} 个框架胶水文件", style("✅").green()),
        );
    }
    Ok(())
}

/// 将旧 `rs/rgpui` 目录中的已知框架胶水文件迁移清理。
fn migrate_old_glue(old_base: &Path, dry_run: bool, out: &Arc<dyn Output>) -> Result<()> {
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
            out.log(
                "",
                LogLevel::Info,
                &format!("  {} 删除旧胶水 rs/rgpui/{name}", style("-").yellow()),
            );
        } else {
            fs::remove_file(&path)
                .with_context(|| format!("删除旧胶水失败: {}", path.display()))?;
            out.log(
                "",
                LogLevel::Info,
                &format!("  {} 删除旧胶水 rs/rgpui/{name}", style("-").green()),
            );
        }
    }
    if !dry_run {
        remove_dir_if_empty(old_base)?;
        if let Some(rs_dir) = old_base.parent() {
            remove_dir_if_empty(rs_dir)?;
        }
    } else if !dir_is_empty_or_missing(old_base) {
        out.log(
            "",
            LogLevel::Warn,
            &format!(
                "  {} rs/rgpui 中还有非框架文件，需手动检查",
                style("!").yellow()
            ),
        );
    } else {
        out.log(
            "",
            LogLevel::Info,
            &format!("  {} 将清理空目录 rs/rgpui", style("-").yellow()),
        );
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

/// 同步框架管理的资源：启动页主题/背景与 FileProvider 路径。
fn sync_framework_resources(
    project_dir: &Path,
    dry_run: bool,
    out: &Arc<dyn Output>,
) -> Result<()> {
    let files = [
        ("android/app/src/main/res/values/styles.xml", STYLES_XML),
        (
            "android/app/src/main/res/drawable/rgpui_splash_window.xml",
            SPLASH_WINDOW_XML,
        ),
        (
            "android/app/src/main/res/xml/file_paths.xml",
            FILE_PATHS_XML,
        ),
    ];
    let mut changed = 0usize;
    for (rel, content) in files {
        let dst = project_dir.join(rel);
        let old = fs::read_to_string(&dst).ok();
        if old.as_deref() == Some(content) {
            out.log(
                "",
                LogLevel::Info,
                &format!("  {} {}", style("=").dim(), rel),
            );
            continue;
        }
        changed += 1;
        if dry_run {
            out.log(
                "",
                LogLevel::Info,
                &format!("  {} {}", style("~").yellow(), rel),
            );
        } else {
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&dst, content)?;
            out.log(
                "",
                LogLevel::Info,
                &format!("  {} {}", style("+").green(), rel),
            );
        }
    }
    if changed == 0 {
        out.log(
            "",
            LogLevel::Ok,
            &format!("  {} 框架资源已是最新", style("✅").green()),
        );
    } else if dry_run {
        out.log(
            "",
            LogLevel::Info,
            &format!(
                "  {} {changed} 个框架资源将更新（dry-run 未写入）",
                style("i").cyan()
            ),
        );
    } else {
        out.log(
            "",
            LogLevel::Info,
            &format!("  {} 已更新 {changed} 个框架资源", style("✅").green()),
        );
    }
    Ok(())
}

/// 把 `<application>` 标签的 android:theme 改为 RgpuiTheme；没有则插入。
fn apply_rgpui_theme(tag: &str) -> Option<String> {
    for (key, quote) in [("android:theme=\"", '"'), ("android:theme='", '\'')] {
        if let Some(pos) = tag.find(key) {
            let value_start = pos + key.len();
            let end = tag[value_start..].find(quote)?;
            let mut out = tag.to_string();
            out.replace_range(value_start..value_start + end, "@style/RgpuiTheme");
            return Some(out);
        }
    }
    Some(tag.replace(
        "<application",
        "<application\n        android:theme=\"@style/RgpuiTheme\"",
    ))
}

/// 检查主 application 是否使用带冷启动背景的 RgpuiTheme。
fn check_manifest_theme(
    project_dir: &Path,
    dry_run: bool,
    fix_manifest: bool,
    out: &Arc<dyn Output>,
) {
    let manifest = project_dir.join("android/app/src/main/AndroidManifest.xml");
    let Ok(text) = fs::read_to_string(&manifest) else {
        out.log(
            "",
            LogLevel::Warn,
            &format!(
                "  {} 未找到 AndroidManifest.xml，跳过启动主题检查",
                style("!").yellow()
            ),
        );
        return;
    };
    if text.contains("android:theme=\"@style/RgpuiTheme\"") {
        out.log(
            "",
            LogLevel::Ok,
            &format!("  {} AndroidManifest 启动主题检查通过", style("✅").green()),
        );
        return;
    }
    out.log(
        "",
        LogLevel::Warn,
        &format!(
            "  {} AndroidManifest 未使用 RgpuiTheme，冷启动仍会露黑底",
            style("!").yellow()
        ),
    );
    if !fix_manifest {
        out.log(
            "",
            LogLevel::Info,
            &format!(
                "  {} 可运行 rgpui android sync --fix-manifest 自动切换主题",
                style("i").cyan()
            ),
        );
        return;
    }
    let Some(start) = text.find("<application") else {
        out.log(
            "",
            LogLevel::Warn,
            &format!(
                "  {} 未找到 <application> 起始标签，无法自动切换主题",
                style("!").yellow()
            ),
        );
        return;
    };
    // 从 application 起始位置往后找它自己的 '>'，避免误用前面标签的结束符。
    let Some(offset) = text[start..].find('>') else {
        out.log(
            "",
            LogLevel::Warn,
            &format!(
                "  {} 未找到 <application> 结束标签，无法自动切换主题",
                style("!").yellow()
            ),
        );
        return;
    };
    let end = start + offset;
    let Some(new_tag) = apply_rgpui_theme(&text[start..end]) else {
        out.log(
            "",
            LogLevel::Warn,
            &format!(
                "  {} android:theme 格式无法解析，请手工改为 @style/RgpuiTheme",
                style("!").yellow()
            ),
        );
        return;
    };
    if dry_run {
        out.log(
            "",
            LogLevel::Info,
            &format!(
                "  {} 将把 application 主题切为 RgpuiTheme（dry-run 未写入）",
                style("i").cyan()
            ),
        );
        return;
    }
    let mut patched = text;
    patched.replace_range(start..end, &new_tag);
    match fs::write(&manifest, patched) {
        Ok(()) => out.log(
            "",
            LogLevel::Ok,
            &format!(
                "  {} 已把 application 主题切为 RgpuiTheme",
                style("✅").green()
            ),
        ),
        Err(err) => out.log(
            "",
            LogLevel::Warn,
            &format!("  {} 切换启动主题失败：{err}", style("!").yellow()),
        ),
    }
}

/// 检查 AndroidManifest 中框架胶水组件声明。
fn check_manifest(
    project_dir: &Path,
    lib_name: &str,
    dry_run: bool,
    fix_manifest: bool,
    out: &Arc<dyn Output>,
) {
    let manifest = project_dir.join("android/app/src/main/AndroidManifest.xml");
    let Ok(text) = fs::read_to_string(&manifest) else {
        out.log(
            "",
            LogLevel::Warn,
            &format!(
                "  {} 未找到 AndroidManifest.xml，跳过组件检查",
                style("!").yellow()
            ),
        );
        return;
    };
    let required = [
        "launcher.rgpui.RgpuiInputActivity",
        "launcher.rgpui.RgpuiPathPicker",
        "launcher.rgpui.RgpuiPermissionActivity",
        "launcher.rgpui.RgpuiPickerActivity",
        "androidx.core.content.FileProvider",
    ];
    let mut missing = Vec::new();
    for name in required {
        if !text.contains(name) {
            missing.push(name);
        }
    }
    if missing.is_empty() {
        out.log(
            "",
            LogLevel::Ok,
            &format!("  {} AndroidManifest 组件检查通过", style("✅").green()),
        );
    } else {
        out.log(
            "",
            LogLevel::Warn,
            &format!(
                "  {} AndroidManifest 缺少框架组件声明：{}",
                style("!").yellow(),
                missing.join(", ")
            ),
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
                "launcher.rgpui.RgpuiPickerActivity" => {
                    r#"        <activity
            android:name="launcher.rgpui.RgpuiPickerActivity"
            android:exported="false"
            android:theme="@android:style/Theme.Translucent.NoTitleBar"
            android:configChanges="orientation|screenSize|screenLayout|smallestScreenSize|keyboardHidden|keyboard|navigation|uiMode|density"
        />"#
                }
                "androidx.core.content.FileProvider" => {
                    r#"        <provider
            android:name="androidx.core.content.FileProvider"
            android:authorities="${applicationId}.fileprovider"
            android:exported="false"
            android:grantUriPermissions="true">
            <meta-data
                android:name="android.support.FILE_PROVIDER_PATHS"
                android:resource="@xml/file_paths" />
        </provider>"#
                }
                _ => "",
            };
            if !snippet.is_empty() {
                let snippet = snippet.replace("__RGPUI_LIB_NAME__", lib_name);
                out.log(
                    "",
                    LogLevel::Info,
                    &format!("  {} 建议补齐：\n{}", style("i").cyan(), snippet),
                );
                snippets.push(snippet);
            }
        }

        if fix_manifest {
            if let Some(pos) = text.rfind("</application>") {
                let mut patched = text.clone();
                let insert = format!("{}\n    ", snippets.join("\n"));
                patched.insert_str(pos, &insert);
                if dry_run {
                    out.log(
                        "",
                        LogLevel::Info,
                        &format!(
                            "  {} 将自动补齐 {} 个 manifest 组件（dry-run 未写入）",
                            style("i").cyan(),
                            snippets.len()
                        ),
                    );
                } else {
                    match fs::write(&manifest, patched) {
                        Ok(()) => out.log(
                            "",
                            LogLevel::Ok,
                            &format!(
                                "  {} 已自动补齐 {} 个 manifest 组件",
                                style("✅").green(),
                                snippets.len()
                            ),
                        ),
                        Err(err) => out.log(
                            "",
                            LogLevel::Warn,
                            &format!("  {} 自动补齐 manifest 失败：{err}", style("!").yellow()),
                        ),
                    }
                }
            } else {
                out.log(
                    "",
                    LogLevel::Warn,
                    &format!(
                        "  {} 未找到 </application>，无法自动补齐 manifest",
                        style("!").yellow()
                    ),
                );
            }
        } else {
            out.log(
                "",
                LogLevel::Info,
                &format!(
                    "  {} 可运行 rgpui android sync --fix-manifest 自动补齐，或 android init --force 重新生成框架管理文件",
                    style("i").cyan()
                ),
            );
        }
    }
    if text.contains("rs.rgpui.") {
        out.log(
            "",
            LogLevel::Warn,
            &format!(
                "  {} AndroidManifest 仍包含旧包名 rs.rgpui，请更新为 launcher.rgpui",
                style("!").yellow()
            ),
        );
    }

    // 检查 NativeActivity 的 lib_name 元数据是否与 Cargo lib 名一致
    let lib_name_meta = format!("android:value=\"{}\"", lib_name);
    if text.contains("android.app.lib_name") && !text.contains(&lib_name_meta) {
        out.log(
            "",
            LogLevel::Warn,
            &format!(
                "  {} AndroidManifest 的 android.app.lib_name 与 Cargo lib 名 `{}` 不一致，请检查 <meta-data android:name=\"android.app.lib_name\" android:value=\"...\" />",
                style("!").yellow(),
                lib_name
            ),
        );
    } else if !text.contains("android.app.lib_name") {
        out.log(
            "",
            LogLevel::Warn,
            &format!(
                "  {} AndroidManifest 缺少 android.app.lib_name meta-data（应为 `{}`）",
                style("!").yellow(),
                lib_name
            ),
        );
    }

    // 网络权限与相机特性：局域网分享 / LLM / 图片选择运行期依赖，缺了不会编译期报错。
    let mut manifest_hints = Vec::new();
    if !text.contains("android.permission.INTERNET") {
        manifest_hints.push("android.permission.INTERNET（局域网分享 / LLM 网络调用）");
    }
    if !text.contains("android.hardware.camera") {
        manifest_hints.push("uses-feature android.hardware.camera（相机拍照委托）");
    }
    if !manifest_hints.is_empty() {
        out.log(
            "",
            LogLevel::Warn,
            &format!(
                "  {} AndroidManifest 可补齐：{}",
                style("!").yellow(),
                manifest_hints.join("；")
            ),
        );
    }
}

/// 检查 app/build.gradle.kts 的关键配置（cargo-ndk jniLibs、ABI 过滤、namespace）。
fn check_gradle(project_dir: &Path, out: &Arc<dyn Output>) {
    // gradle.properties 缺失会让 AGP 8.x 在 checkDebugAarMetadata 阶段直接失败。
    if !project_dir.join("android/gradle.properties").exists() {
        out.log(
            "",
            LogLevel::Warn,
            &format!(
                "  {} 缺少 android/gradle.properties（需 android.useAndroidX=true）；请运行 rgpui android init --force 补齐",
                style("!").yellow()
            ),
        );
    }
    let mut warnings = Vec::new();
    if let Ok(root_gradle) = fs::read_to_string(project_dir.join("android/build.gradle.kts"))
        && !root_gradle.contains("target/android")
    {
        warnings.push(
            "android/build.gradle.kts 未把 Gradle 构建目录统一到 target/android（新模板用 layout.buildDirectory 重定向，旧项目可手动补或 rgpui android init --force）"
                .to_string(),
        );
    }
    if let Ok(props) = fs::read_to_string(project_dir.join("android/gradle.properties"))
        && !props.contains("org.gradle.projectcachedir")
    {
        warnings.push(
            "android/gradle.properties 缺少 org.gradle.projectcachedir=../target/android/.gradle，项目级缓存会留在 android/.gradle"
                .to_string(),
        );
    }
    let gradle = project_dir.join("android/app/build.gradle.kts");
    let Ok(text) = fs::read_to_string(&gradle) else {
        out.log(
            "",
            LogLevel::Warn,
            &format!(
                "  {} 未找到 android/app/build.gradle.kts，跳过 Gradle 检查",
                style("!").yellow()
            ),
        );
        return;
    };
    if !text.contains("src/main/jniLibs") && !text.contains("target/android/jniLibs") {
        warnings.push(
            "缺少 jniLibs.srcDirs（src/main/jniLibs 或 target/android/jniLibs），cargo-ndk 输出的 .so 可能不会被打包"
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
        out.log(
            "",
            LogLevel::Ok,
            &format!("  {} Gradle 关键配置检查通过", style("✅").green()),
        );
    } else {
        for w in warnings {
            out.log(
                "",
                LogLevel::Warn,
                &format!("  {} {w}", style("!").yellow()),
            );
        }
        out.log(
            "",
            LogLevel::Info,
            &format!(
                "  {} 可参考 rgpui new 生成的模板或 docs/mobile/android-guide.md",
                style("i").cyan()
            ),
        );
    }
}
/// 已有代码项目最常见的问题：只有 `[[bin]]` 没有 `[lib] cdylib`，cargo-ndk 产不出 .so。
/// `android init` 会体检这几项并给出可执行建议；不自动改 Cargo.toml（避免破坏 workspace 继承、
/// features、target 段），而是把需要粘贴的片段打印出来，由开发者按需合并。
fn report_rust_readiness(project_dir: &Path, out: &Arc<dyn Output>) {
    let cargo_path = project_dir.join("Cargo.toml");
    let Ok(text) = fs::read_to_string(&cargo_path) else {
        return;
    };
    let mut issues: Vec<&str> = Vec::new();
    if !has_lib_cdylib(&text) {
        issues.push("缺少 [lib] crate-type 含 cdylib（cargo-ndk 需要它产出 .so）");
    }
    if !text.contains("rgpui-android") {
        issues.push("缺少 Android 目标依赖 rgpui-android");
    }
    if !text.contains("android-activity") {
        issues.push("缺少 Android 目标依赖 android-activity");
    }
    if !has_android_main(project_dir) {
        issues.push("源码中没有 android_main 入口（NativeActivity 需要它）");
    }
    if issues.is_empty() {
        out.log(
            "",
            LogLevel::Ok,
            &format!("  {} Rust 侧 Android 就绪检查通过", style("✅").green()),
        );
        return;
    }
    out.log(
        "",
        LogLevel::Warn,
        &format!(
            "\n  {} 已有项目 Rust 侧还需补齐（android/ 已就绪，但 .so 需要这些）：",
            style("!").yellow()
        ),
    );
    for issue in &issues {
        out.log("", LogLevel::Warn, &format!("    - {issue}"));
    }
    out.log(
        "",
        LogLevel::Info,
        &format!(
            "  {} 可运行 `rgpui android init --fix-cargo` 自动补齐 [lib] 与 Android 目标依赖；",
            style("i").cyan()
        ),
    );
    out.log(
        "",
        LogLevel::Info,
        "     `android_main` 入口请参考 docs/mobile/android-guide.md 的「已有项目接入」一节。",
    );
}

/// 文本级判断 [lib].crate-type 是否含 cdylib（够用且避免引入 toml 编辑依赖）。
fn has_lib_cdylib(cargo_text: &str) -> bool {
    let Some(lib_pos) = cargo_text.find("[lib]") else {
        return false;
    };
    let rest = &cargo_text[lib_pos..];
    // 截到下一个 [section]，只看 [lib] 段落内。
    let end = rest[5..].find("\n[").map(|p| 5 + p).unwrap_or(rest.len());
    let section = &rest[..end];
    section.contains("cdylib")
}

/// 递归查 src/ 下是否有 android_main。
fn has_android_main(project_dir: &Path) -> bool {
    fn walk(dir: &Path, found: &mut bool) {
        if !dir.is_dir() {
            return;
        }
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, found);
                } else if path.extension().and_then(|e| e.to_str()) == Some("rs")
                    && fs::read_to_string(&path)
                        .map(|s| s.contains("android_main"))
                        .unwrap_or(false)
                {
                    *found = true;
                }
                if *found {
                    return;
                }
            }
        }
    }
    let mut found = false;
    walk(&project_dir.join("src"), &mut found);
    found
}

/// 保守地为已有项目追加 `[lib]` 与 Android 目标依赖；已存在则不改动。
fn fix_cargo_for_android(
    project_dir: &Path,
    lib_name: &str,
    cfg: &Config,
    out: &Arc<dyn Output>,
) -> Result<()> {
    let cargo_path = project_dir.join("Cargo.toml");
    let mut text = fs::read_to_string(&cargo_path).context("读取 Cargo.toml 失败")?;
    let mut changes = Vec::new();

    if !has_lib_cdylib(&text) {
        // 已有 [lib] 但缺 cdylib：不擅自改（可能是 rlib 专用），只报告。
        if text.contains("[lib]") {
            out.log(
                "",
                LogLevel::Warn,
                &format!(
                    "  {} 已有 [lib] 但未含 cdylib，请手工把 cdylib 加入 crate-type",
                    style("!").yellow()
                ),
            );
        } else {
            let block = format!(
                "\n[lib]\nname = \"{lib_name}\"\ncrate-type = [\"cdylib\", \"rlib\"]\npath = \"src/lib.rs\"\n"
            );
            text.push_str(&block);
            changes.push("[lib] cdylib");
        }
    }
    if !text.contains("rgpui-android") {
        let dep = format!(
            "\n[target.'cfg(target_os = \"android\")'.dependencies]\nrgpui-android = {}\nandroid-activity = {{ version = \"0.6\", features = [\"native-activity\"] }}\nandroid_logger = \"0.15\"\nlog = \"0.4\"\n",
            cfg.dependency_spec()
        );
        text.push_str(&dep);
        changes.push("Android 目标依赖");
    }

    if changes.is_empty() {
        out.log(
            "",
            LogLevel::Info,
            &format!("  {} Cargo.toml 无需改动", style("=").dim()),
        );
    } else {
        fs::write(&cargo_path, &text).context("写回 Cargo.toml 失败")?;
        out.log(
            "",
            LogLevel::Ok,
            &format!(
                "  {} 已补齐 {}（请检查路径/features 是否符合项目实际）",
                style("+").green(),
                changes.join("、")
            ),
        );
    }
    Ok(())
}

pub(crate) fn read_project_names(cargo_toml_path: &Path) -> Result<(String, String)> {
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

pub(crate) fn display_name(package_name: &str) -> String {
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
fn write_file_if_missing(path: &Path, content: &str, out: &Arc<dyn Output>) -> Result<()> {
    if path.exists() {
        out.log(
            "",
            LogLevel::Info,
            &format!("  {} {} (已存在，跳过)", style("=").dim(), path.display()),
        );
        return Ok(());
    }
    write_file(path, content)
}

#[cfg(test)]
mod tests {
    use super::{apply_rgpui_theme, copy_glue_java, has_lib_cdylib};
    use crate::config::Config;

    /// 启动页开关必须真正落到 framework 管理的 RgpuiSplash.java 里：
    /// 关闭时 ENABLED=false，show() 直接跳过。
    #[test]
    fn splash_token_replaced_in_glue_java() {
        let dir = std::env::temp_dir().join(format!("rgpui-splash-test-{}", std::process::id()));
        let java_base = dir.join("android/app/src/main/java");
        let _ = std::fs::remove_dir_all(&dir);

        copy_glue_java(&dir, "demo", false, false, false, &crate::output::plain())
            .expect("copy glue");
        let splash = std::fs::read_to_string(java_base.join("launcher/rgpui/RgpuiSplash.java"))
            .expect("read splash java");
        assert!(!splash.contains("__RGPUI_SPLASH_ENABLED__"), "占位符未替换");
        assert!(splash.contains("ENABLED = false"), "应为false: {splash}");
        assert!(splash.contains("if (!ENABLED)"), "show() 应跳过启动页");

        // 开启时注入 true。
        copy_glue_java(&dir, "demo", false, false, true, &crate::output::plain())
            .expect("copy glue on");
        let splash_on = std::fs::read_to_string(java_base.join("launcher/rgpui/RgpuiSplash.java"))
            .expect("read splash java on");
        assert!(
            splash_on.contains("ENABLED = true"),
            "应为true: {splash_on}"
        );
        assert!(
            splash_on.contains("setBackgroundColor"),
            "启动页支持主题背景色"
        );
        assert!(splash_on.contains("ProgressBar"), "启动页带加载动画");
        assert!(
            !splash_on.contains("MIN_SHOW_MS"),
            "首帧就绪即淡出，不再强制停留 800ms"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 启动页窗口底色、Android 12+ 系统启动画面都跟随 splash_background 资源。
    #[test]
    fn splash_resources_follow_splash_background() {
        use crate::new::{SPLASH_WINDOW_XML, STYLES_XML_V31};
        assert!(
            SPLASH_WINDOW_XML.contains("@color/splash_background"),
            "启动窗口底色应引用 splash_background"
        );
        assert!(
            STYLES_XML_V31.contains("windowSplashScreenBackground"),
            "Android 12+ 应显式设置系统启动画面底色"
        );
        assert!(STYLES_XML_V31.contains("@color/splash_background"));
    }

    #[test]
    fn config_splash_defaults_on() {
        assert!(Config::default().splash(), "未配置时默认显示启动页");
    }

    #[test]
    fn config_debug_symbols_defaults_off() {
        assert!(
            !Config::default().debug_symbols(),
            "debug 默认不生成 DWARF，避免 .so 膨胀与链接变慢"
        );
    }

    /// 已有项目体检：只有 [[bin]] 没有 [lib] cdylib 必须被判为未就绪。
    #[test]
    fn lib_cdylib_detection() {
        assert!(!has_lib_cdylib(
            "[package]\nname=\"app\"\n[[bin]]\nname=\"app\""
        ));
        assert!(has_lib_cdylib(
            "[lib]\nname=\"app\"\ncrate-type = [\"cdylib\", \"rlib\"]"
        ));
        // [lib] 段落之外的 cdylib 字样不应误判。
        assert!(!has_lib_cdylib(
            "[package]\nname=\"app\"\n# cdylib 注释\n[dependencies]\nx=\"1\""
        ));
    }

    #[test]
    fn theme_helper_replaces_existing_application_theme() {
        let tag = "<application android:label=\"Demo\" android:theme=\"@android:style/Theme.DeviceDefault.NoActionBar\">";
        let patched = apply_rgpui_theme(tag).expect("应能解析双引号主题");
        assert!(patched.contains("android:theme=\"@style/RgpuiTheme\""));
        assert!(!patched.contains("DeviceDefault.NoActionBar"));
    }

    #[test]
    fn theme_helper_inserts_theme_when_absent() {
        let tag = "<application android:label=\"Demo\">";
        let patched = apply_rgpui_theme(tag).expect("应能插入主题");
        assert!(patched.contains("android:theme=\"@style/RgpuiTheme\""));
        assert!(patched.contains("android:label=\"Demo\""));
    }
}
