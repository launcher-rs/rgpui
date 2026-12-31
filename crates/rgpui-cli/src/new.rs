use anyhow::Result;
use console::style;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::config::Config;
use crate::output::{LogLevel, Output};

/// 新建工程的目标平台：决定生成哪些骨架文件。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectKind {
    /// 完整工程：Rust 源码 + Web 入口 + `android/` 工程骨架。
    Android,
    /// 桌面工程：Rust 源码 + `rgpui.toml`，不含 Android / Web 资源。
    Desktop,
    /// Web 工程：Rust 源码 + `index.html` + `trunk.toml`，不含 `android/`。
    Web,
    /// 终端工程：Rust 源码 + `rgpui.toml`，不含 Android / Web 资源。
    Tui,
}

impl ProjectKind {
    /// 是否生成 `android/` 工程骨架（Gradle / Manifest / Java 胶水）。
    fn android(self) -> bool {
        matches!(self, Self::Android)
    }

    /// 是否生成 Web/WASM 入口资源（`index.html` / `trunk.toml`）。
    fn web(self) -> bool {
        matches!(self, Self::Android | Self::Web)
    }
}

/// 新建工程的应用模板：决定 `src/lib.rs` 的业务骨架与依赖。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemplateKind {
    /// 常规 rgpui 界面应用（默认）。
    Default,
    /// 基于 `rgpui-render` 的 2D 小游戏骨架（主循环 + 动作映射 + 平台物理 + 遥测）。
    Game2d,
}

/// `rgpui new <name>` — 按目标平台创建新的 rgpui 工程（默认 UI 模板）。
///
/// 输出统一走 [`Output`]：行式 CLI 照旧打印，TUI 向导捕获成日志事件。
pub fn run(name: &str, cfg: &Config, out: &Arc<dyn Output>, kind: ProjectKind) -> Result<()> {
    run_with_template(name, cfg, out, kind, TemplateKind::Default)
}

/// `rgpui new <name> --template game2d` — 带应用模板的项目创建入口。
pub fn run_with_template(
    name: &str,
    cfg: &Config,
    out: &Arc<dyn Output>,
    kind: ProjectKind,
    template: TemplateKind,
) -> Result<()> {
    // 校验项目名
    if !is_valid_crate_name(name) {
        anyhow::bail!(
            "项目名 '{}' 不合法（只允许小写字母、数字、下划线、连字符）",
            name
        );
    }

    let project_dir = PathBuf::from(name);
    if project_dir.exists() {
        anyhow::bail!("目录 '{}' 已存在，请换个名字或先删除", name);
    }

    // 当前目录是 workspace 根时，新项目作为成员加入：清单不声明独立 [workspace]，
    // 并在生成成功后把相对路径登记到根的 members，直接能被 cargo metadata 发现。
    let cwd = std::env::current_dir()?;
    let in_workspace = detect_workspace_root(&cwd);

    // lib 名与 bin 名错开：trunk 按 target.name 选 wasm artifact，同名会在
    // `trunk build` 时报「found more than one target artifact」。Android 的
    // .so 名、Manifest lib_name、Java loadLibrary 都统一读这个字段。
    let lib_name = format!("{}_lib", name.replace('-', "_"));

    out.log(
        "",
        LogLevel::Info,
        &format!("{} 创建项目 {} ...", style("📦").cyan(), style(name).bold()),
    );

    // 创建目录结构：src 是所有平台共用的；android/ 只在需要工程骨架时生成。
    let mut dirs = vec!["src"];
    if kind.android() {
        dirs.extend([
            "android/app/src/main/res/values",
            "android/app/src/main/res/drawable",
            "android/app/src/main/res/xml",
            "android/app/src/main/res/mipmap-anydpi-v26",
            "android/gradle/wrapper",
        ]);
    }
    for d in &dirs {
        fs::create_dir_all(project_dir.join(d))?;
    }

    // 通用文件：所有平台都要 Rust 工程清单、视图代码与桌面 / Web 入口。
    write_file(
        &project_dir.join("Cargo.toml"),
        &cargo_toml_with_template(name, cfg, !in_workspace, template),
    )?;
    let lib_source = match template {
        TemplateKind::Default => lib_rs(name, &lib_name),
        TemplateKind::Game2d => game2d_lib_rs(name, &lib_name),
    };
    write_file(&project_dir.join("src/lib.rs"), &lib_source)?;
    write_file(&project_dir.join("src/main.rs"), &main_rs(&lib_name))?;
    write_file(&project_dir.join(".gitignore"), PROJECT_GITIGNORE)?;

    // Web/WASM 入口：只有需要浏览器产物的平台才生成 trunk 配置与 index.html。
    if kind.web() {
        write_file(&project_dir.join("index.html"), &index_html(name))?;
        write_file(&project_dir.join("trunk.toml"), TRUNK_TOML)?;
    }

    // Android 工程骨架：Gradle / Manifest / 资源 / Java 胶水 / wrapper。
    // 桌面 / Web / TUI 工程不需要 android/，不生成这些文件，也不跑 Android 校验。
    if kind.android() {
        let package_id = format!("{}{}", cfg.package_prefix(), name.replace('-', "_"));
        write_file(
            &project_dir.join("android/build.gradle.kts"),
            &root_build_gradle(),
        )?;
        write_file(
            &project_dir.join("android/settings.gradle.kts"),
            &settings_gradle(name),
        )?;
        write_file(
            &project_dir.join("android/app/build.gradle.kts"),
            &app_build_gradle(&package_id, name, cfg),
        )?;
        write_file(
            &project_dir.join("android/app/src/main/AndroidManifest.xml"),
            &android_manifest(&lib_name),
        )?;
        write_file(
            &project_dir.join("android/app/src/main/res/values/colors.xml"),
            COLORS_XML,
        )?;
        write_file(
            &project_dir.join("android/app/src/main/res/values/styles.xml"),
            STYLES_XML,
        )?;
        write_file(
            &project_dir.join("android/app/src/main/res/values-v31/styles.xml"),
            STYLES_XML_V31,
        )?;
        write_file(
            &project_dir.join("android/app/src/main/res/drawable/rgpui_splash_window.xml"),
            SPLASH_WINDOW_XML,
        )?;
        write_file(
            &project_dir.join("android/app/src/main/res/drawable/ic_launcher_background.xml"),
            IC_LAUNCHER_BACKGROUND_XML,
        )?;
        write_file(
            &project_dir.join("android/app/src/main/res/drawable/ic_launcher_foreground.xml"),
            IC_LAUNCHER_FOREGROUND_XML,
        )?;
        // FileProvider 路径配置：RgpuiImagePicker 拍照与 open_with_system 依赖它。
        write_file(
            &project_dir.join("android/app/src/main/res/xml/file_paths.xml"),
            FILE_PATHS_XML,
        )?;
        write_file(
            &project_dir.join("android/app/src/main/res/mipmap-anydpi-v26/ic_launcher.xml"),
            IC_LAUNCHER_XML,
        )?;
        write_file(
            &project_dir.join("android/app/src/main/res/mipmap-anydpi-v26/ic_launcher_round.xml"),
            IC_LAUNCHER_ROUND_XML,
        )?;
        write_file(
            &project_dir.join("android/gradle/wrapper/gradle-wrapper.properties"),
            GRADLE_WRAPPER_PROPERTIES,
        )?;
        // gradle.properties 必不能少：缺 android.useAndroidX 时 AGP 8.x 会直接
        // `checkDebugAarMetadata` 失败；JVM 参数也在这里统一给。
        write_file(
            &project_dir.join("android/gradle.properties"),
            GRADLE_PROPERTIES,
        )?;
        write_file(&project_dir.join("android/.gitignore"), ANDROID_GITIGNORE)?;
        write_file(
            &project_dir.join("android/keystore.properties.example"),
            KEYSTORE_PROPERTIES_EXAMPLE,
        )?;
    }

    // 生成项目级 rgpui.toml（把本次生效配置固化下来，便于后续自定义）。
    let project_cfg = Config {
        project: crate::config::ProjectConfig {
            version: Some(cfg.version().to_string()),
            package_prefix: Some(cfg.package_prefix().to_string()),
            edition: Some(cfg.edition().to_string()),
        },
        android: crate::config::AndroidConfig {
            abis: Some(cfg.abis()),
            min_sdk: Some(cfg.min_sdk()),
            compile_sdk: Some(cfg.compile_sdk()),
            target_sdk: Some(cfg.target_sdk()),
            platform_api: Some(cfg.platform_api()),
            strip: Some(cfg.strip()),
            splash: Some(cfg.splash()),
            // 新项目默认用 size 档：模板 Cargo.toml 自带 [profile.size]，
            // `rgpui android build` 开箱即按体积优先的 release 档打包。
            profile: Some(cfg.profile().unwrap_or("size").to_owned()),
            debug_symbols: Some(cfg.debug_symbols()),
        },
        scene: crate::config::SceneConfig {
            bin_path: cfg.scene_bin_path().map(str::to_owned),
            package: Some(cfg.scene_package().to_string()),
            bin: Some(cfg.scene_bin().to_string()),
        },
    };
    write_file(
        &project_dir.join(crate::config::PROJECT_CONFIG_FILE),
        &toml::to_string_pretty(&project_cfg).expect("配置序列化不可能失败"),
    )?;

    // Android 二进制模板与 Java 胶水：只在生成 android/ 工程时复制。
    if kind.android() {
        let package_id = format!("{}{}", cfg.package_prefix(), name.replace('-', "_"));
        let template_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/templates/android");
        copy_file(
            &template_dir.join("gradlew"),
            &project_dir.join("android/gradlew"),
        )?;
        // gradlew 必须可执行：模板在 git 里是 644（Windows 无 +x 概念），
        // 不显式 chmod 的话生成工程在 Linux/macOS 下 `./android/gradlew` 会 Permission denied。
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
        // 框架胶水 Java（含输入法、通知、权限、选择器等）
        crate::android::copy_glue_java(&project_dir, &lib_name, false, false, cfg.splash(), out)?;

        // 防错校验：lib_name / packageId / minSdk / abiFilters / 输入法 Activity。
        validate_project(&project_dir, name, &lib_name, &package_id, cfg, out)?;
    } else {
        // 非 Android 工程只校验 Rust 侧不变量：lib/bin 名不能撞车（trunk 靠它选 wasm artifact）。
        validate_rust_targets(&project_dir, name, &lib_name, out)?;
    }

    // 登记到 workspace：成员路径用相对根目录的 name（项目就建在 cwd/name）。
    // 若根 Cargo.toml 写入失败，项目文件已生成但不进 workspace，明确报错让用户补登记。
    if in_workspace {
        let added = register_workspace_member(&cwd.join("Cargo.toml"), name)?;
        out.log(
            "",
            LogLevel::Info,
            &format!(
                "  {} {}",
                style("✓").green(),
                if added {
                    format!("已登记到 workspace：members += \"{name}\"")
                } else {
                    format!("已在 workspace.members 中（{name}），跳过重复登记")
                }
            ),
        );
    }

    out.log(
        "",
        LogLevel::Ok,
        &format!(
            "\n{} 项目 {} 已创建！\n",
            style("✅").green(),
            style(name).bold().green()
        ),
    );
    out.log("", LogLevel::Info, "下一步：");
    out.log(
        "",
        LogLevel::Info,
        &format!("  {} cd {}", style("1.").bold(), name),
    );
    // 下一步命令按平台给：桌面 / TUI 用 cargo，Web 用 trunk/Android 用 rgpui android。
    let next = match kind {
        ProjectKind::Android => ["rgpui android build", "rgpui android run"],
        ProjectKind::Desktop => ["cargo run", "rgpui doctor"],
        ProjectKind::Web => ["trunk build", "trunk serve"],
        ProjectKind::Tui => ["cargo run", "rgpui term examples"],
    };
    for (index, command) in next.iter().enumerate() {
        out.log(
            "",
            LogLevel::Info,
            &format!("  {} {command}", style(format!("{}.", index + 2)).bold()),
        );
    }

    Ok(())
}

/// 非 Android 工程的最小校验：Cargo.toml 的 [lib] 名要与约定一致，且不能与 bin 名撞车。
/// 这两条对所有平台都成立（trunk 按 target.name 选 wasm artifact），但不依赖 android/ 文件。
fn validate_rust_targets(
    dir: &Path,
    name: &str,
    lib_name: &str,
    out: &Arc<dyn Output>,
) -> Result<()> {
    let cargo = fs::read_to_string(dir.join("Cargo.toml"))?;
    let mut errors = Vec::new();
    if !cargo.contains(&format!("name = \"{}\"", lib_name)) {
        errors.push(format!("Cargo.toml [lib] 缺少 name = \"{}\"", lib_name));
    }
    if lib_name == name.replace('-', "_") {
        errors.push(format!(
            "[lib].name 不能与 bin 名 `{name}` 相同，否则 trunk build 无法区分产物"
        ));
    }
    if errors.is_empty() {
        out.log(
            "",
            LogLevel::Info,
            &format!(
                "  {} 防错校验通过（lib_name / bin 名错开）",
                style("✓").green()
            ),
        );
        Ok(())
    } else {
        for error in &errors {
            out.log(
                "",
                LogLevel::Info,
                &format!("  {} {}", style("✗").red(), error),
            );
        }
        anyhow::bail!("项目校验失败，{} 个问题", errors.len())
    }
}

pub(crate) fn write_file(path: &Path, content: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, content)?;
    Ok(())
}

pub(crate) fn copy_file(src: &Path, dst: &Path) -> Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(src, dst)?;
    Ok(())
}

/// 当前目录是否是一个 workspace 根（Cargo.toml 含 `[workspace]`）。
/// 只读检测，供 `run` 决定新项目是独立工程还是 workspace 成员。
pub(crate) fn detect_workspace_root(dir: &Path) -> bool {
    fs::read_to_string(dir.join("Cargo.toml"))
        .map(|text| text.contains("[workspace]"))
        .unwrap_or(false)
}

/// 把相对路径 `member` 登记到 workspace 根 Cargo.toml 的 `members` 数组。
/// 用 toml 解析改写而非正则，避免破坏注释与其它字段；已存在则不重复添加。
/// 返回是否真的写入了改动。
pub(crate) fn register_workspace_member(root_manifest: &Path, member: &str) -> Result<bool> {
    let text = fs::read_to_string(root_manifest)?;
    let mut doc: toml::Value = toml::from_str(&text)?;
    let table = doc
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("workspace Cargo.toml 顶层不是 table"))?;
    let workspace = table
        .entry("workspace")
        .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
    let ws_table = workspace
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("[workspace] 不是 table"))?;
    let members = ws_table
        .entry("members")
        .or_insert_with(|| toml::Value::Array(Vec::new()));
    let list = members
        .as_array_mut()
        .ok_or_else(|| anyhow::anyhow!("workspace.members 不是数组"))?;
    if list.iter().any(|value| value.as_str() == Some(member)) {
        return Ok(false);
    }
    list.push(toml::Value::String(member.to_string()));
    fs::write(root_manifest, toml::to_string_pretty(&doc)?)?;
    Ok(true)
}

pub(crate) fn is_valid_crate_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// 校验关键不变量
fn validate_project(
    dir: &Path,
    name: &str,
    lib_name: &str,
    package_id: &str,
    cfg: &Config,
    out: &Arc<dyn Output>,
) -> Result<()> {
    let mut errors = Vec::new();

    // 1. lib_name 必须一致，且不能与 bin 名撞车（trunk 无法区分同名 wasm artifact）
    let cargo = fs::read_to_string(dir.join("Cargo.toml"))?;
    if !cargo.contains(&format!("name = \"{}\"", lib_name)) {
        errors.push(format!("Cargo.toml [lib] 缺少 name = \"{}\"", lib_name));
    }
    if lib_name == name.replace('-', "_") {
        errors.push(format!(
            "[lib].name 不能与 bin 名 `{name}` 相同，否则 trunk build 无法区分产物"
        ));
    }

    // 2. AndroidManifest lib_name 必须一致，且 Activity 必须是输入法子类
    let manifest = fs::read_to_string(dir.join("android/app/src/main/AndroidManifest.xml"))?;
    if !manifest.contains(&format!("android:value=\"{}\"", lib_name)) {
        errors.push(format!(
            "AndroidManifest.xml lib_name '{}' 与 Cargo.toml crate name 不匹配",
            lib_name
        ));
    }
    if !manifest.contains("android:name=\"launcher.rgpui.RgpuiInputActivity\"") {
        errors.push(
            "AndroidManifest.xml 必须用 launcher.rgpui.RgpuiInputActivity（含 InputConnection）"
                .into(),
        );
    }
    for java in [
        "android/app/src/main/java/launcher/rgpui/RgpuiInputActivity.java",
        "android/app/src/main/java/launcher/rgpui/RgpuiInputView.java",
        "android/app/src/main/java/launcher/rgpui/RgpuiInputConnection.java",
        "android/app/src/main/java/launcher/rgpui/RgpuiPathPicker.java",
        "android/app/src/main/java/launcher/rgpui/RgpuiPermissions.java",
        "android/app/src/main/java/launcher/rgpui/RgpuiPermissionActivity.java",
        "android/app/src/main/java/launcher/rgpui/RgpuiNotifications.java",
        "android/app/src/main/java/launcher/rgpui/RgpuiPlatformViews.java",
    ] {
        if !dir.join(java).exists() {
            errors.push(format!("缺 Java 桥接文件：{java}"));
        }
    }

    // 3. namespace == applicationId
    let app_gradle = fs::read_to_string(dir.join("android/app/build.gradle.kts"))?;
    if !app_gradle.contains(&format!("namespace = \"{}\"", package_id)) {
        errors.push(format!(
            "build.gradle.kts namespace '{}' 与 applicationId 不匹配",
            package_id
        ));
    }

    // 4. minSdk >= 26（配置允许覆盖，但下限不变）
    if cfg.min_sdk() < 26 {
        errors.push("min_sdk 必须 >= 26（rgpui-android 要求）".into());
    }
    if !app_gradle.contains(&format!("minSdk = {}", cfg.min_sdk())) {
        errors.push(format!(
            "build.gradle.kts minSdk 与配置 {} 不匹配",
            cfg.min_sdk()
        ));
    }

    // 5. abiFilters 必须包含配置的主 ABI
    let primary = cfg.primary_abi();
    if !app_gradle.contains(&primary) {
        errors.push(format!("abiFilters 必须包含 {}", primary));
    }

    if errors.is_empty() {
        out.log(
            "",
            LogLevel::Info,
            &format!(
                "  {} 防错校验通过（lib_name / packageId / minSdk / abiFilters / 输入法 Activity）",
                style("✓").green()
            ),
        );
        Ok(())
    } else {
        for e in &errors {
            out.log("", LogLevel::Info, &format!("  {} {}", style("✗").red(), e));
        }
        anyhow::bail!("项目校验失败，{} 个问题", errors.len());
    }
}

// ── 模板内容 ────────────────────────────────────────────────────────────────

/// `standalone` 为 true 时生成独立工程（自带 `[workspace]`），false 时作为
/// workspace 成员（不声明 `[workspace]`，由外层 Cargo.toml 接管）——嵌套 workspace
/// 在未声明 `workspace.exclude` 时会报「package is a member of wrong workspace」。
#[cfg(test)]
fn cargo_toml(name: &str, cfg: &Config, standalone: bool) -> String {
    cargo_toml_with_template(name, cfg, standalone, TemplateKind::Default)
}

fn cargo_toml_with_template(
    name: &str,
    cfg: &Config,
    standalone: bool,
    template: TemplateKind,
) -> String {
    let dep = cfg.dependency_spec();
    let edition = cfg.edition();
    let render_dep = match template {
        TemplateKind::Game2d => {
            format!("rgpui-render = {{ version = {dep}, features = [\"gpu\"] }}\n")
        }
        TemplateKind::Default => String::new(),
    };
    // Cargo 的 [lib] 目标名不能带连字符，且必须与 bin 名错开（trunk 按 target.name
    // 区分 wasm artifact）：`demo-app` 的 cdylib 是 libdemo_app_lib.so。
    // AndroidManifest 的 lib_name 与 RgpuiInputActivity 的 loadLibrary 都按这个口径。
    let lib_name = format!("{}_lib", name.replace('-', "_"));
    let workspace_line = if standalone {
        "# 独立工程：即使生成在另一个 workspace 目录内也不被外层 Cargo.toml 接管。\n[workspace]\n\n"
    } else {
        ""
    };
    format!(
        r#"{workspace_line}[package]
name = "{name}"
version = "0.1.0"
edition = "{edition}"
publish = false

[lib]
name = "{lib_name}"
crate-type = ["cdylib", "staticlib", "rlib"]
path = "src/lib.rs"

[[bin]]
name = "{name}"
path = "src/main.rs"

[dependencies]
rgpui = {dep}
rgpui-platform = {dep}
{render_dep}log = "0.4"

[target.'cfg(target_os = "android")'.dependencies]
rgpui-android = {dep}
android-activity = {{ version = "0.6", features = ["native-activity"] }}
android_logger = "0.15"

[features]
# 热更新：转发到 rgpui 的补丁通道（`rgpui android dev` / `rgpui dev serve`）。
# 未开启或 release 构建下 connect() 是空实现，正常打包不受影响。
hot-reload = ["rgpui/hot-reload"]

# 装机包体积优先：LTO + 单 codegen unit + strip。
# 新项目 rgpui.toml 默认 `[android] profile = "size"`，`rgpui android build` 直接走 size 档。
[profile.release]
lto = "thin"
codegen-units = 1
strip = true

[profile.size]
inherits = "release"
opt-level = "z"
lto = "fat"
"#
    )
}

fn lib_rs(name: &str, lib_name: &str) -> String {
    let display_name = name
        .split('_')
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                None => String::new(),
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ");

    format!(
        r#"//! `{name}` — rgpui 移动端应用。
//!
//! 桌面 / Android / iOS 共用同一套视图代码，平台差异收敛在入口函数。

use rgpui::{{App, Context, Window, div, prelude::*, rgb}};

/// 应用主视图。
pub struct AppView;

impl Render for AppView {{
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {{
        div()
            .flex()
            .flex_col()
            .gap_4()
            .items_center()
            .justify_center()
            .size_full()
            .bg(rgb(0x1a1a2e))
            .text_color(rgb(0xffffff))
            .child(div().text_3xl().child("{display_name}"))
            .child(div().text_lg().child("Hello from rgpui!"))
            // 退出入口示例：桌面结束应用，Android 经框架结束 Activity 并移出最近任务。
            .child(
                rgpui::Button::new("quit")
                    .label("退出应用")
                    .on_click(|_, _, cx| cx.quit()),
            )
    }}
}}

/// 打开主窗口（桌面与移动端共用）。
pub fn open_main_window(cx: &mut App) {{
    cx.open_window(rgpui::WindowOptions::default(), |_, cx| {{
        cx.new(|_| AppView)
    }})
    .expect("打开主窗口失败");
    cx.activate(true);
}}

// ── Android 入口 ─────────────────────────────────────────────────────────────

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: android_activity::AndroidApp) {{
    use rgpui::Application;
    use rgpui_android::bridge::{{init_platform, install_panic_hook, shared_platform}};

    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("{lib_name}"),
    );
    install_panic_hook();
    log::info!("{name}: android_main entered");

    // 热更新接入：补丁在 devserver 回调线程装载，注册跨线程帧请求让下一帧可见。
    // 未开 hot-reload feature / release 构建下这些 API 是空实现，不影响正常打包。
    #[cfg(debug_assertions)]
    rgpui::hot_reload::set_redraw_hook(rgpui_android::request_frame_from_any_thread);

    // ASLR 锚点必须先于 connect() 就位：握手时 devtools 会读取 aslr_reference。
    #[cfg(debug_assertions)]
    {{
        let anchor = rgpui_android::aslr_anchor::ensure_aslr_anchor();
        if anchor == 0 {{
            log::warn!("{name}: ASLR 锚点为 0，热补丁会被 devserver 拒绝");
        }}
    }}

    let _platform = init_platform(&app);
    let shared = match shared_platform() {{
        Some(shared) => shared,
        None => return,
    }};
    Application::with_platform(shared.into_rc()).run(|cx| {{
        // 连接 devserver（无 devserver 地址时为空操作，可长期保留）。
        rgpui::hot_reload::connect();
        open_main_window(cx);
    }});
}}

// ── iOS 入口（M4 占位） ──────────────────────────────────────────────────────

#[cfg(target_os = "ios")]
#[unsafe(no_mangle)]
pub extern "C" fn rgpui_ios_register_app() {{
    log::info!("{name}: iOS 入口占位");
}}
"#
    )
}

/// 2D 小游戏模板：`GameLoop` + `ActionMap` + `PlatformPhysics` + `Telemetry` 闭环。
fn game2d_lib_rs(name: &str, lib_name: &str) -> String {
    format!(
        r#"//! `{name}` — 基于 rgpui-render 的 2D 小游戏骨架。
//!
//! 已接入 `GameLoop`（固定步长 1/120s）、`ActionMap`（键鼠动作映射）、
//! `PlatformPhysics`（按轴最大分离 + 贴地探测）与 `Telemetry`（帧遥测）。
//! 操作：←/→ 或 A/D 移动，空格跳跃，P 暂停/继续，R 重开。
//!
//! 下一步可接入 `TileMap` 瓦片地图、`CameraController` 相机与 `SaveManager` 存档。

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use rgpui::prelude::*;
use rgpui::{{
    App, Bounds, Context, FocusHandle, KeyDownEvent, KeyUpEvent, Keystroke, MouseButton,
    MouseDownEvent, Render, SharedString, Window, WindowOptions, canvas, div, fill, point, px,
    rgb, size,
}};
use rgpui_render::{{
    ActionId, ActionMap, Collider, ColliderId, CollisionWorld, GameLoop, GameLoopConfig, InputKey,
    LoopTick, PlatformBody, PlatformInput, PlatformPhysics, Shape, Telemetry, TelemetryConfig,
}};

const VIEW_W: f32 = 480.0;
const VIEW_H: f32 = 320.0;
const GROUND_Y: f32 = 264.0;
const PLAYER_HW: f32 = 8.0;
const PLAYER_HH: f32 = 12.0;
const MOVE_SPEED: f32 = 150.0;

const LEFT: ActionId = ActionId(1);
const RIGHT: ActionId = ActionId(2);
const JUMP: ActionId = ActionId(3);

/// 把动作键名解析为核心按键（忽略 Windows 空格附带的 key_char）。
fn key(name: &str) -> Keystroke {{
    Keystroke::parse(name).unwrap()
}}

/// 小游戏状态：固定步长模拟与确定性物理。
struct GameState {{
    game: GameLoop,
    actions: ActionMap,
    collision: CollisionWorld,
    body: PlatformBody,
    player: ColliderId,
    physics: PlatformPhysics,
    telemetry: Telemetry,
    last: Option<Instant>,
}}

impl GameState {{
    fn new() -> Self {{
        let physics = PlatformPhysics::default().with_bounds([0.0, 0.0, VIEW_W, VIEW_H]);
        let mut collision = CollisionWorld::new(32.0);
        collision.insert(Collider::new(
            Shape::aabb([VIEW_W / 2.0, GROUND_Y + 16.0], [VIEW_W / 2.0, 16.0]),
            physics.solid_layer,
            u32::MAX,
        ));
        let body = PlatformBody::new([VIEW_W / 2.0, GROUND_Y - PLAYER_HH], [PLAYER_HW, PLAYER_HH]);
        let player = collision.insert(body.collider(physics.body_layer, physics.body_mask));
        let mut actions = ActionMap::new();
        actions.bind(LEFT, [InputKey::key(key("left")), InputKey::key(key("a"))]);
        actions.bind(RIGHT, [InputKey::key(key("right")), InputKey::key(key("d"))]);
        actions.bind(JUMP, [InputKey::key(key("space"))]);
        Self {{
            game: GameLoop::new(GameLoopConfig::default().fixed_step(1.0 / 120.0)).unwrap(),
            actions,
            collision,
            body,
            player,
            physics,
            telemetry: Telemetry::new(TelemetryConfig::default().window(60)),
            last: None,
        }}
    }}

    fn on_key(&mut self, key: InputKey, pressed: bool) {{
        if pressed {{
            if key.matches(&InputKey::key(key("p"))) {{
                if self.game.is_paused() {{
                    self.game.resume();
                }} else {{
                    self.game.pause();
                }}
            }}
            if key.matches(&InputKey::key(key("r"))) {{
                self.reset();
            }}
            self.actions.press(key);
        }} else {{
            self.actions.release(key);
        }}
    }}

    fn reset(&mut self) {{
        self.game.reset();
        self.actions.clear();
        self.body = PlatformBody::new([VIEW_W / 2.0, GROUND_Y - PLAYER_HH], [PLAYER_HW, PLAYER_HH]);
        self.collision.update(
            self.player,
            self.body.collider(self.physics.body_layer, self.physics.body_mask),
        );
    }}

    fn step(&mut self, frame_dt: f32) {{
        let sim_start = Instant::now();
        self.game.push_frame(frame_dt);
        let mut dropped = 0.0;
        let mut paused = false;
        loop {{
            match self.game.step() {{
                LoopTick::FixedUpdate {{ .. }} => {{
                    let dt = self.game.config().fixed_step;
                    let input = PlatformInput {{
                        move_x: self.actions.axis(LEFT, RIGHT) * MOVE_SPEED,
                        jump: self.actions.just_pressed(JUMP),
                    }};
                    let _ = self.physics.step(
                        dt,
                        &mut self.body,
                        input,
                        &mut self.collision,
                        self.player,
                    );
                }}
                LoopTick::Render {{ dropped: d, .. }} => {{
                    dropped = d;
                    break;
                }}
                LoopTick::Paused {{ .. }} => {{
                    paused = true;
                    break;
                }}
            }}
        }}
        // 输入边沿按帧消费一次，同一帧内所有固定步共享同一次 JustPressed/Held。
        self.actions.step();
        let sim_ms = sim_start.elapsed().as_secs_f32() * 1000.0;
        self.telemetry
            .record(if paused {{ 0.0 }} else {{ frame_dt }}, sim_ms, 1, 2, dropped);
    }}
}}

/// 应用主视图：键盘焦点与 HUD。
pub struct AppView {{
    state: Rc<RefCell<GameState>>,
    focus: FocusHandle,
}}

impl Render for AppView {{
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {{
        window.request_animation_frame();
        let (summary, paused, x, y) = {{
            let state = self.state.borrow();
            (
                state.telemetry.stats().summary_line(),
                state.game.is_paused(),
                state.body.position[0],
                state.body.position[1],
            )
        }};
        let title: SharedString = format!(
            "{name} · 2D 小游戏 · x={{x:.0}} y={{y:.0}} · {{}}",
            if paused {{ "已暂停" }} else {{ "运行中" }}
        )
        .into();
        let state = Rc::clone(&self.state);
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .p_4()
            .bg(rgb(0x0b1226))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {{
                this.state
                    .borrow_mut()
                    .on_key(InputKey::key(event.keystroke.clone()), true);
                cx.stop_propagation();
            }}))
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, _window, cx| {{
                this.state
                    .borrow_mut()
                    .on_key(InputKey::key(event.keystroke.clone()), false);
                cx.stop_propagation();
            }}))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseDownEvent, window, cx| {{
                    window.focus(&this.focus, cx);
                }}),
            )
            .child(div().text_lg().text_color(rgb(0xf4f6ff)).child(title))
            .child(
                canvas(
                    move |_, _, _| {{}},
                    move |bounds, _, window, _| {{
                        window.request_animation_frame();
                        let now = Instant::now();
                        let mut state = state.borrow_mut();
                        let dt = state
                            .last
                            .map(|last| (now - last).as_secs_f32())
                            .unwrap_or(0.0);
                        state.last = Some(now);
                        state.step(dt);
                        let ox = bounds.origin.x;
                        let oy = bounds.origin.y;
                        window.paint_quad(fill(
                            Bounds {{
                                origin: point(ox, oy + px(GROUND_Y)),
                                size: size(px(VIEW_W), px(VIEW_H - GROUND_Y)),
                            }},
                            rgb(0x34487e),
                        ));
                        window.paint_quad(fill(
                            Bounds {{
                                origin: point(
                                    ox + px(state.body.position[0] - PLAYER_HW),
                                    oy + px(state.body.position[1] - PLAYER_HH),
                                ),
                                size: size(px(PLAYER_HW * 2.0), px(PLAYER_HH * 2.0)),
                            }},
                            rgb(0x6fe0c8),
                        ));
                    }},
                )
                .w(px(VIEW_W))
                .h(px(VIEW_H))
                .rounded(px(10.0))
                .overflow_hidden(),
            )
            .child(div().text_xs().text_color(rgb(0x6fe0c8)).child(summary))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0x9aa4bf))
                    .child("←/→ 或 A/D：移动 · 空格：跳跃 · P：暂停 · R：重开"),
            )
    }}
}}

/// 打开主窗口（桌面与移动端共用）。
pub fn open_main_window(cx: &mut App) {{
    cx.open_window(WindowOptions::default(), |window, cx| {{
        cx.new(|cx| {{
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            AppView {{
                state: Rc::new(RefCell::new(GameState::new())),
                focus,
            }}
        }})
    }})
    .expect("打开主窗口失败");
    cx.activate(true);
}}

// ── Android 入口 ─────────────────────────────────────────────────────────────

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: android_activity::AndroidApp) {{
    use rgpui::Application;
    use rgpui_android::bridge::{{init_platform, install_panic_hook, shared_platform}};

    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("{lib_name}"),
    );
    install_panic_hook();
    log::info!("{name}: android_main entered");
    #[cfg(debug_assertions)]
    rgpui::hot_reload::set_redraw_hook(rgpui_android::request_frame_from_any_thread);
    let _platform = init_platform(&app);
    let Some(shared) = shared_platform() else {{ return }};
    Application::with_platform(shared.into_rc()).run(|cx| {{
        rgpui::hot_reload::connect();
        open_main_window(cx);
    }});
}}

// ── iOS 入口（M4 占位） ──────────────────────────────────────────────────────

#[cfg(target_os = "ios")]
#[unsafe(no_mangle)]
pub extern "C" fn rgpui_ios_register_app() {{
    log::info!("{name}: iOS 入口占位");
}}
"#
    )
}

/// 桌面 / Web 共用入口：wasm 下走 rgpui-platform 的 WebPlatform 并初始化 panic hook。
fn main_rs(lib_name: &str) -> String {
    format!(
        r#"//! 桌面 / Web 入口。

fn main() {{
    #[cfg(target_family = "wasm")]
    rgpui_platform::web_init();

    rgpui_platform::application().run(|cx: &mut rgpui::App| {{
        // 热更新接入：桌面 `rgpui dev serve` / `rgpui android dev` 靠它连上 devserver；
        // 未开 hot-reload feature / release 构建下为空操作。
        rgpui::hot_reload::connect();
        {lib_name}::open_main_window(cx);
    }});
}}
"#
    )
}

/// trunk 从 index.html 的 data-bin 选 bin target；lib 名刻意与 bin 错开（见 cargo_toml）。
fn index_html(name: &str) -> String {
    format!(
        r#"<!doctype html>
<html lang="zh-CN">
    <head>
        <meta charset="utf-8" />
        <meta name="viewport" content="width=device-width, height=device-height, initial-scale=1.0, user-scalable=0" />
        <title>{name}</title>
        <link data-trunk rel="rust" data-bin="{name}" data-bindgen-target="web" data-wasm-opt="0" />
        <style>
            html, body {{ margin: 0; height: 100%; }}
            canvas {{ display: block; width: 100%; height: 100%; touch-action: none; outline: none; }}
        </style>
    </head>
    <body></body>
</html>
"#
    )
}

const TRUNK_TOML: &str = r#"[build]
target = "index.html"

[watch]
watch = ["src", "index.html", "Cargo.toml"]

[serve]
addresses = ["127.0.0.1"]
port = 8080
open = false
# WebGPU / SharedArrayBuffer 所需的跨源隔离响应头
headers = { "Cross-Origin-Embedder-Policy" = "require-corp", "Cross-Origin-Opener-Policy" = "same-origin" }
"#;

pub(crate) fn root_build_gradle() -> String {
    r#"plugins {
    id("com.android.application") version "8.5.2" apply false
}

// 构建产物统一放到仓库根 target/android（与 Rust 的 target/ 合并管理，cargo clean 可一并清理）：
// 根工程 → target/android/root，app → target/android/app（APK 在 app/outputs/apk/...）。
allprojects {
    val moduleDir = if (path == ":") "root" else name
    layout.buildDirectory.set(rootDir.resolve("../target/android/$moduleDir"))
}
"#
    .to_string()
}

pub(crate) fn settings_gradle(name: &str) -> String {
    format!(
        r#"pluginManagement {{
    repositories {{
        // 国内镜像优先（可在 gradle.properties 设 rgpui.cnMirror=false 关闭），
        // 依赖下载慢多为访问 google()/mavenCentral() 太慢；镜像缺失的依赖会自动回退官方源。
        if (providers.gradleProperty("rgpui.cnMirror").orNull != "false") {{
            maven {{ url = uri("https://maven.aliyun.com/repository/google") }}
            maven {{ url = uri("https://maven.aliyun.com/repository/gradle-plugin") }}
            maven {{ url = uri("https://maven.aliyun.com/repository/public") }}
        }}
        google()
        mavenCentral()
        gradlePluginPortal()
    }}
}}

dependencyResolutionManagement {{
    repositoriesMode.set(RepositoriesMode.PREFER_SETTINGS)
    repositories {{
        if (providers.gradleProperty("rgpui.cnMirror").orNull != "false") {{
            maven {{ url = uri("https://maven.aliyun.com/repository/google") }}
            maven {{ url = uri("https://maven.aliyun.com/repository/public") }}
        }}
        google()
        mavenCentral()
    }}
}}

rootProject.name = "{name}"
include(":app")
"#
    )
}

pub(crate) fn app_build_gradle(package_id: &str, display_name: &str, cfg: &Config) -> String {
    let abis = cfg
        .abis()
        .iter()
        .map(|a| format!("\"{}\"", a))
        .collect::<Vec<_>>()
        .join(", ");
    let min_sdk = cfg.min_sdk();
    let compile_sdk = cfg.compile_sdk();
    let target_sdk = cfg.target_sdk();
    format!(
        r#"import java.util.Properties

plugins {{
    id("com.android.application")
}}

val keystorePropsFile = rootProject.file("keystore.properties")
val keystoreProps = Properties()
if (keystorePropsFile.exists()) {{
    keystorePropsFile.inputStream().use {{ keystoreProps.load(it) }}
}}
val hasReleaseKey = keystoreProps.containsKey("storeFile")

android {{
    namespace = "{package_id}"
    compileSdk = {compile_sdk}

    defaultConfig {{
        applicationId = "{package_id}"
        minSdk = {min_sdk}
        targetSdk = {target_sdk}
        versionCode = 1
        versionName = "0.1.0"
        // 桌面名称走 placeholder：release 用原名，debug 加「Debug」后缀便于区分。
        manifestPlaceholders["appLabel"] = "{display_name}"

        ndk {{
            abiFilters += listOf({abis})
        }}
    }}

    signingConfigs {{
        create("release") {{
            if (hasReleaseKey) {{
                storeFile = rootProject.file(keystoreProps.getProperty("storeFile"))
                storePassword = keystoreProps.getProperty("storePassword")
                keyAlias = keystoreProps.getProperty("keyAlias")
                keyPassword = keystoreProps.getProperty("keyPassword")
            }}
        }}
    }}

    buildTypes {{
        debug {{
            applicationIdSuffix = ".debug"
            manifestPlaceholders["appLabel"] = "Debug {display_name}"
        }}
        release {{
            signingConfig = signingConfigs.getByName(
                if (hasReleaseKey) "release" else "debug"
            )
            isMinifyEnabled = false
            isShrinkResources = false
        }}
    }}

    sourceSets {{
        getByName("main") {{
            // cargo-ndk 输出的 .so 也统一放在仓库根 target/android 下。
            jniLibs.srcDirs("../../target/android/jniLibs")
        }}
    }}
}}

// AndroidX 依赖链同时带入 kotlin-stdlib 1.8.22 与旧的 jdk7/jdk8 1.6.21，
// 1.8 起 jdk7/jdk8 类已并入 kotlin-stdlib，不统一会在 dex 阶段 Duplicate class。
configurations.all {{
    resolutionStrategy {{
        force("org.jetbrains.kotlin:kotlin-stdlib-jdk7:1.8.22")
        force("org.jetbrains.kotlin:kotlin-stdlib-jdk8:1.8.22")
    }}
}}

dependencies {{
    // 框架胶水 Java 所需依赖：
    // core（FileProvider 等）、fragment + biometric（RgpuiAuthActivity）、
    // media（RgpuiMediaSession 媒体通知与按键）
    implementation("androidx.core:core:1.13.1")
    implementation("androidx.fragment:fragment:1.5.4")
    implementation("androidx.biometric:biometric:1.1.0")
    implementation("androidx.media:media:1.7.0")
}}
"#
    )
}

pub(crate) fn android_manifest(lib_name: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android">
    <!-- 局域网分享 HTTP 服务与 LLM 远程调用需要网络权限，缺它 socket() 直接 EACCES。 -->
    <uses-permission android:name="android.permission.INTERNET" />
    <!-- 振动器（普通权限，声明即授）：cx.vibrate 用 -->
    <uses-permission android:name="android.permission.VIBRATE" />
    <!-- Android 13+ 通知权限（cx.show_notification 触发） -->
    <uses-permission android:name="android.permission.POST_NOTIFICATIONS" />
    <!-- 相机委托系统相机拍摄，不声明 CAMERA 权限（见 RgpuiImagePicker）。 -->
    <uses-feature android:name="android.hardware.camera" android:required="false" />
    <application
        android:label="${{appLabel}}"
        android:icon="@mipmap/ic_launcher"
        android:roundIcon="@mipmap/ic_launcher_round"
        android:theme="@style/RgpuiTheme"
        android:allowBackup="false"
        android:supportsRtl="true"
        android:resizeableActivity="true">
        <activity
            android:name="launcher.rgpui.RgpuiInputActivity"
            android:exported="true"
            android:launchMode="singleTask"
            android:configChanges="orientation|screenSize|screenLayout|smallestScreenSize|keyboardHidden|keyboard|navigation|uiMode|density"
            android:screenOrientation="unspecified">
            <meta-data
                android:name="android.app.lib_name"
                android:value="{lib_name}" />
            <intent-filter>
                <action android:name="android.intent.action.MAIN" />
                <category android:name="android.intent.category.LAUNCHER" />
            </intent-filter>
        </activity>
        <!-- SAF 文件选择器：导入 content:// 文档到缓存目录（cx.prompt_for_paths） -->
        <activity
            android:name="launcher.rgpui.RgpuiPathPicker"
            android:exported="false"
            android:theme="@android:style/Theme.Translucent.NoTitleBar"
            android:configChanges="orientation|screenSize|screenLayout|smallestScreenSize|keyboardHidden|keyboard|navigation|uiMode|density"
        />
        <!-- 运行时权限代收（NativeActivity 收不到 onRequestPermissionsResult） -->
        <activity
            android:name="launcher.rgpui.RgpuiPermissionActivity"
            android:exported="false"
            android:theme="@android:style/Theme.Translucent.NoTitleBar"
        />
        <!-- 图片/相册选择代理（cx.prompt_for_images） -->
        <activity
            android:name="launcher.rgpui.RgpuiPickerActivity"
            android:exported="false"
            android:theme="@android:style/Theme.Translucent.NoTitleBar"
            android:configChanges="orientation|screenSize|screenLayout|smallestScreenSize|keyboardHidden|keyboard|navigation|uiMode|density"
        />
        <!-- FileProvider：open_with_system / reveal_path 分享本地文件时使用 -->
        <provider
            android:name="androidx.core.content.FileProvider"
            android:authorities="${{applicationId}}.fileprovider"
            android:exported="false"
            android:grantUriPermissions="true">
            <meta-data
                android:name="android.support.FILE_PROVIDER_PATHS"
                android:resource="@xml/file_paths" />
        </provider>
    </application>
</manifest>
"#
    )
}

pub(crate) const COLORS_XML: &str = r##"<?xml version="1.0" encoding="utf-8"?>
<resources>
    <color name="ic_launcher_background">#101418</color>
    <!-- 冷启动底色：windowBackground、Android 12+ 系统启动画面与 RgpuiSplash 共用。
         应用可在 values-night/colors.xml 覆写深色值，或在 Rust 侧调用
         rgpui_android::set_splash_background() 随主题动态更新。 -->
    <color name="splash_background">#FFFFFF</color>
</resources>
"##;

/// 冷启动主题：系统窗口阶段就铺 `splash_background`，不等 NativeActivity 的 surface。
pub(crate) const STYLES_XML: &str = r##"<?xml version="1.0" encoding="utf-8"?>
<resources>
    <style name="RgpuiTheme" parent="@android:style/Theme.DeviceDefault.NoActionBar">
        <item name="android:windowBackground">@drawable/rgpui_splash_window</item>
    </style>
</resources>
"##;

/// Android 12+ 系统启动画面：底色与 `splash_background` 一致，避免系统按主题默认色铺白。
/// 已有工程可能自定义过该文件，init/sync 只在缺失时补齐，不覆盖。
pub(crate) const STYLES_XML_V31: &str = r##"<?xml version="1.0" encoding="utf-8"?>
<resources>
    <style name="RgpuiTheme" parent="@android:style/Theme.DeviceDefault.NoActionBar">
        <item name="android:windowBackground">@drawable/rgpui_splash_window</item>
        <item name="android:windowSplashScreenBackground">@color/splash_background</item>
    </style>
</resources>
"##;

/// 启动窗口背景：铺当前 `splash_background`，覆盖系统建窗到首帧之间的空隙。
/// 图标/文字统一由 RgpuiSplash 显示；这里若再画图标会出现「两个启动页」。
pub(crate) const SPLASH_WINDOW_XML: &str = r##"<?xml version="1.0" encoding="utf-8"?>
<shape xmlns:android="http://schemas.android.com/apk/res/android">
    <solid android:color="@color/splash_background" />
</shape>
"##;

/// FileProvider 可分享目录：RgpuiImagePicker 拍照输出与 open_with_system 依赖。
pub(crate) const FILE_PATHS_XML: &str = r##"<?xml version="1.0" encoding="utf-8"?>
<paths>
    <files-path name="files" path="." />
    <cache-path name="cache" path="." />
    <external-files-path name="external_files" path="." />
    <external-cache-path name="external_cache" path="." />
    <external-path name="external" path="." />
</paths>
"##;

/// 自适应图标背景：青蓝 → 蓝 → 紫线性渐变。
///
/// 用 `<shape>` 的 gradient 而非 `<vector>` 的 `<gradient>`：部分厂商启动器
/// （如三星 One UI 在 API 28）不渲染 vector 内嵌渐变，会把背景压成黑色。
pub(crate) const IC_LAUNCHER_BACKGROUND_XML: &str = r##"<?xml version="1.0" encoding="utf-8"?>
<!-- rgpui 自适应图标背景：青蓝 → 蓝 → 紫线性渐变。
     用 <shape> 的 gradient 而非 <vector> 的 <gradient>：部分厂商启动器（如三星 One UI
     在 API 28）不渲染 vector 里的 gradient，会把背景压成黑色；shape gradient 兼容性
     更好。渐变端点与配色照搬官方 logo（unlimited-svg.svg）。 -->
<shape xmlns:android="http://schemas.android.com/apk/res/android"
    android:shape="rectangle">
    <gradient
        android:type="linear"
        android:angle="315"
        android:startColor="#00A5F8"
        android:centerColor="#4914FF"
        android:endColor="#9010F5" />
</shape>"##;

/// 自适应图标前景：官方 logo 的白色连笔 R（右下腿卷出 u 环），1024 视口。
pub(crate) const IC_LAUNCHER_FOREGROUND_XML: &str = r##"<?xml version="1.0" encoding="utf-8"?>
<!-- rgpui 默认 logo：白色连笔 R（右下腿卷出 u 环），直接取自官方 logo SVG 的 lettermark。
     自适应图标前景，视口与源 SVG 一致（1024），图形位于中心安全区内，不自带底框。 -->
<vector xmlns:android="http://schemas.android.com/apk/res/android"
    android:width="108dp"
    android:height="108dp"
    android:viewportWidth="1024"
    android:viewportHeight="1024">
    <path
        android:fillColor="#FFFFFF"
        android:pathData="M362 343H598C670 343 725 390 729 455 732 527 672 591 598 591H543L642 689C661 708 684 718 706 716 722 715 729 706 725 693 722 682 713 673 708 664 701 653 703 641 711 632 721 621 737 618 751 626 776 640 791 666 788 696 784 747 739 778 674 778 618 778 577 761 540 722L450 631C439 620 431 615 422 615L399 727C393 759 376 775 344 775H295L327 614C337 557 383 514 444 514H575C605 514 626 498 626 475C626 452 607 436 579 436H444C404 436 369 443 339 457L357 351C358 346 359 343 362 343Z" />
</vector>"##;

/// 自适应图标组装：渐变背景 + R 前景，monochrome 复用前景供 Android 12+ 主题图标着色。
pub(crate) const IC_LAUNCHER_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">
    <background android:drawable="@drawable/ic_launcher_background" />
    <foreground android:drawable="@drawable/ic_launcher_foreground" />
    <monochrome android:drawable="@drawable/ic_launcher_foreground" />
</adaptive-icon>
"#;

pub(crate) const IC_LAUNCHER_ROUND_XML: &str = IC_LAUNCHER_XML;

pub(crate) const GRADLE_PROPERTIES: &str = r#"# 由 rgpui CLI 生成
# AGP 8.x 强制要求：胶水 Java 依赖 androidx.core/fragment/biometric/media。
android.useAndroidX=true
android.enableJetifier=true
# 大工程 dex / 资源合并较吃内存，默认 2G。
org.gradle.jvmargs=-Xmx2048m -Dfile.encoding=UTF-8
org.gradle.parallel=true
# 项目级 Gradle 缓存也统一放到仓库根 target/android，避免 android/.gradle 残留。
org.gradle.projectcachedir=../target/android/.gradle
"#;

pub(crate) const GRADLE_WRAPPER_PROPERTIES: &str = r#"distributionBase=GRADLE_USER_HOME
distributionPath=wrapper/dists
distributionUrl=https\://services.gradle.org/distributions/gradle-8.7-bin.zip
networkTimeout=10000
validateDistributionUrl=true
zipStoreBase=GRADLE_USER_HOME
zipStorePath=wrapper/dists
"#;

pub(crate) const ANDROID_GITIGNORE: &str = r#"# 构建产物统一在仓库根 target/（由根 .gitignore 忽略）；以下为旧布局兼容项。
app/src/main/jniLibs/
*.keystore
keystore.properties
local.properties
.gradle/
build/
app/build/
"#;

/// 新项目根目录 .gitignore：构建产物全部落在仓库根 target/。
pub(crate) const PROJECT_GITIGNORE: &str = r#"/target/
"#;

pub(crate) const KEYSTORE_PROPERTIES_EXAMPLE: &str = r#"# 复制为 android/keystore.properties 并填写真实值；
# 或直接运行 `rgpui android keystore` 自动生成证书并写好本配置。
# 本文件与 *.keystore 已被 .gitignore 忽略，切勿提交；CI 用 secrets 另写一份。
storeFile=your-keystore.jks
storePassword=your-store-password
keyAlias=your-key-alias
keyPassword=your-key-password
"#;

/// 模板中的 Android 目录。
pub(crate) fn template_android_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/templates/android")
}

/// 框架管理的 Java 胶水文件（相对于 android/app/src/main/java/）。
pub(crate) const GLUE_JAVA_FILES: &[&str] = &[
    "launcher/rgpui/RgpuiAudio.java",
    "launcher/rgpui/RgpuiAuthActivity.java",
    "launcher/rgpui/RgpuiCalendar.java",
    "launcher/rgpui/RgpuiClipboard.java",
    "launcher/rgpui/RgpuiContacts.java",
    "launcher/rgpui/RgpuiDeepLink.java",
    "launcher/rgpui/RgpuiFilePicker.java",
    "launcher/rgpui/RgpuiImagePicker.java",
    "launcher/rgpui/RgpuiInAppReview.java",
    "launcher/rgpui/RgpuiInputActivity.java",
    "launcher/rgpui/RgpuiInputConnection.java",
    "launcher/rgpui/RgpuiInputView.java",
    "launcher/rgpui/RgpuiLocalAuth.java",
    "launcher/rgpui/RgpuiLocation.java",
    "launcher/rgpui/RgpuiMapsLauncher.java",
    "launcher/rgpui/RgpuiMediaSession.java",
    "launcher/rgpui/RgpuiMicrophone.java",
    "launcher/rgpui/RgpuiNotifications.java",
    "launcher/rgpui/RgpuiPlatformViews.java",
    "launcher/rgpui/RgpuiPathPicker.java",
    "launcher/rgpui/RgpuiPermissionActivity.java",
    "launcher/rgpui/RgpuiPermissions.java",
    "launcher/rgpui/RgpuiPickerActivity.java",
    "launcher/rgpui/RgpuiSplash.java",
];

#[cfg(test)]
mod tests {
    /// 工程骨架生成会切换当前目录，用进程内互斥锁串行化这类用例。
    static CWD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// 在独立临时目录里按平台跑 `run`，返回生成目录供断言。
    fn generate_in_temp(name: &str, kind: ProjectKind) -> std::path::PathBuf {
        let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "rgpui-new-kind-{}-{}-{}",
            std::process::id(),
            kind_name(kind),
            seq
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("建临时目录");
        let cwd = std::env::current_dir().expect("当前目录");
        std::env::set_current_dir(&root).expect("切到临时目录");
        let out = crate::output::plain();
        let result = super::run(name, &Config::default(), &out, kind);
        std::env::set_current_dir(&cwd).expect("恢复当前目录");
        result.expect("生成工程应成功");
        root.join(name)
    }

    fn generate_with_template(
        name: &str,
        kind: ProjectKind,
        template: super::TemplateKind,
    ) -> std::path::PathBuf {
        let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "rgpui-new-template-{}-{}-{}",
            std::process::id(),
            template_name(template),
            seq
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("建临时目录");
        let cwd = std::env::current_dir().expect("当前目录");
        std::env::set_current_dir(&root).expect("切到临时目录");
        let out = crate::output::plain();
        let result = super::run_with_template(name, &Config::default(), &out, kind, template);
        std::env::set_current_dir(&cwd).expect("恢复当前目录");
        result.expect("生成工程应成功");
        root.join(name)
    }

    fn template_name(template: super::TemplateKind) -> &'static str {
        match template {
            super::TemplateKind::Default => "default",
            super::TemplateKind::Game2d => "game2d",
        }
    }

    fn kind_name(kind: ProjectKind) -> &'static str {
        match kind {
            ProjectKind::Android => "android",
            ProjectKind::Desktop => "desktop",
            ProjectKind::Web => "web",
            ProjectKind::Tui => "tui",
        }
    }

    use super::{
        FILE_PATHS_XML, GRADLE_PROPERTIES, IC_LAUNCHER_BACKGROUND_XML, IC_LAUNCHER_FOREGROUND_XML,
        IC_LAUNCHER_ROUND_XML, IC_LAUNCHER_XML, PROJECT_GITIGNORE, ProjectKind, STYLES_XML,
        TRUNK_TOML, android_manifest, app_build_gradle, cargo_toml, detect_workspace_root,
        index_html, lib_rs, main_rs, register_workspace_member, root_build_gradle, settings_gradle,
    };
    use crate::config::Config;
    use std::fs;

    /// Android 构建产物统一到仓库根 target/android，与 Rust 的 target/ 合并管理。
    #[test]
    fn generated_gradle_builds_into_target() {
        let root = root_build_gradle();
        assert!(
            root.contains("layout.buildDirectory.set") && root.contains("../target/android/"),
            "根 build.gradle.kts 应把 Gradle 构建目录重定向到 target/android"
        );
        assert!(
            GRADLE_PROPERTIES.contains("org.gradle.projectcachedir=../target/android/.gradle"),
            "项目级 Gradle 缓存也应放到 target/android"
        );
        let app = app_build_gradle("com.example.demo", "Demo", &Config::default());
        assert!(
            app.contains("target/android/jniLibs"),
            "cargo-ndk 产出的 .so 应指向 target/android/jniLibs"
        );
        assert!(
            PROJECT_GITIGNORE.contains("/target/"),
            "新项目根 .gitignore 应忽略 target/"
        );
    }

    /// AGP 8.x 缺 android.useAndroidX 会 checkDebugAarMetadata 失败，模板必须自带。
    #[test]
    fn generated_gradle_properties_enables_androidx() {
        assert!(
            GRADLE_PROPERTIES.contains("android.useAndroidX=true"),
            "gradle.properties 必须启用 AndroidX"
        );
        assert!(
            GRADLE_PROPERTIES.contains("org.gradle.jvmargs"),
            "应给出 JVM 堆参数避免大工程 OOM"
        );
    }

    /// settings.gradle.kts 默认走国内镜像加速依赖下载，且可关闭。
    #[test]
    fn generated_settings_include_mirrors_with_switch() {
        let settings = settings_gradle("demo");
        assert!(
            settings.contains("maven.aliyun.com"),
            "应内置国内镜像源加速依赖下载"
        );
        assert!(
            settings.contains("rgpui.cnMirror") && settings.contains("google()"),
            "镜像应可关闭且保留官方源兜底"
        );
    }

    /// 新项目模板自带 release/size profile，避免装机包停留在默认 release
    /// （无 LTO、16 codegen units、不 strip）导致 APK 偏大。
    #[test]
    fn generated_cargo_has_release_and_size_profiles() {
        let manifest = cargo_toml("demo", &Config::default(), true);
        assert!(
            manifest.contains("[profile.release]") && manifest.contains("[profile.size]"),
            "模板应带 release 与 size 两档 profile"
        );
        assert!(
            manifest.contains("inherits = \"release\"") && manifest.contains("strip = true"),
            "size 档应继承 release 且 release 开启 strip"
        );
    }

    /// 模板自带可见退出入口，Android 上走框架的 finish Activity 路径。
    #[test]
    fn generated_lib_has_quit_action() {
        let lib = lib_rs("demo", "demo_lib");
        assert!(
            lib.contains("cx.quit()") && lib.contains("Button::new(\"quit\")"),
            "模板应展示一个调用 cx.quit() 的退出按钮"
        );
    }

    #[test]
    fn generated_manifest_does_not_depend_on_ios_placeholder() {
        let manifest = cargo_toml("demo", &Config::default(), true);
        assert!(
            !manifest.contains("rgpui-ios"),
            "iOS 占位 crate 不应进入生成项目的依赖图"
        );
        assert!(manifest.contains("rgpui-platform"));
        assert!(manifest.contains("rgpui-android"));
    }

    #[test]
    fn generated_android_manifest_shows_system_status_bar() {
        let manifest = android_manifest("demo");
        assert!(
            !manifest.contains("Fullscreen"),
            "全屏主题会隐藏系统状态栏，生成的项目应显示状态栏"
        );
        assert!(
            manifest.contains("android:theme=\"@style/RgpuiTheme\""),
            "应使用带冷启动背景的 RgpuiTheme"
        );
        assert!(
            STYLES_XML.contains("Theme.DeviceDefault.NoActionBar"),
            "RgpuiTheme 仍应继承非全屏主题，保留系统状态栏"
        );
        assert!(
            STYLES_XML.contains("android:windowBackground"),
            "启动主题必须设 windowBackground，避免冷启动黑屏"
        );
    }

    /// 带连字符的包名：Cargo [lib] 目标名转成下划线并加 `_lib` 后缀，
    /// 既与 Android lib_name 对齐，也避开 trunk 的 lib/bin 同名 artifact 冲突。
    #[test]
    fn generated_cargo_lib_name_normalizes_hyphens() {
        let manifest = cargo_toml("demo-app", &Config::default(), true);
        assert!(
            manifest.contains("[lib]\nname = \"demo_app_lib\""),
            "带连字符的包名应生成下划线 + _lib 的 lib name"
        );
        assert!(manifest.contains("name = \"demo-app\""));
        assert!(
            !manifest.contains("[lib]\nname = \"demo_app\""),
            "lib 名不能与 bin 名一致，否则 trunk build 找不到唯一 wasm artifact"
        );
        assert!(
            manifest.starts_with("# 独立工程") && manifest.contains("[workspace]\n"),
            "生成工程必须自带 [workspace]，否则放进别的 workspace 目录后 cargo metadata 会失败"
        );
    }

    /// 桌面 / Web 入口必须引用 Rust crate 名（下划线 + _lib），不能用带连字符的 package 名。
    #[test]
    fn generated_main_rs_references_lib_crate() {
        let main = main_rs("demo_app_lib");
        assert!(
            main.contains("demo_app_lib::open_main_window"),
            "入口应按 Cargo [lib].name 引用 crate"
        );
        assert!(
            !main.contains("demo-app::"),
            "带连字符的 package 名不是合法 Rust crate 路径"
        );
        assert!(
            main.contains("rgpui_platform::web_init()")
                && main.contains("rgpui_platform::application()"),
            "wasm 分支必须初始化 Web 平台，否则 trunk 构建出的页面跑不起来"
        );
        assert!(
            main.contains("rgpui_platform::application().run"),
            "桌面与 Web 应共用平台入口，App::default() 在当前 rgpui 已不存在"
        );
        assert!(
            !main.contains("App::default()"),
            "生成工程不能再引用已删除的 App::default()"
        );
    }

    /// 生成工程自带 trunk 入口，rgpui web doctor/build 开箱可用。
    #[test]
    fn generated_index_html_points_to_bin_target() {
        let html = index_html("demo-app");
        assert!(
            html.contains("data-trunk rel=\"rust\"") && html.contains("data-bin=\"demo-app\""),
            "index.html 应通过 data-bin 指向 bin target（lib 名已刻意错开）"
        );
        assert!(
            TRUNK_TOML.contains("Cross-Origin-Embedder-Policy"),
            "trunk serve 需带跨源隔离头，否则 WebGPU/SharedArrayBuffer 不可用"
        );
    }

    /// 图片选择/相机与系统分享依赖的组件、权限、FileProvider 路径必须随模板生成，
    /// 否则 rgpui new 出来的项目运行期会直接失败。
    #[test]
    fn generated_manifest_declares_picker_and_file_provider() {
        let manifest = android_manifest("demo");
        for needle in [
            "android.permission.INTERNET",
            "android.hardware.camera",
            "launcher.rgpui.RgpuiPickerActivity",
            "androidx.core.content.FileProvider",
            "${applicationId}.fileprovider",
            "@xml/file_paths",
        ] {
            assert!(manifest.contains(needle), "生成的 manifest 缺少 {needle}");
        }
        assert!(
            FILE_PATHS_XML.contains("cache-path") && FILE_PATHS_XML.contains("external-files-path"),
            "file_paths.xml 必须覆盖拍照与外置缓存目录"
        );
    }

    /// 主 Activity 必须自己吃下分屏引起的 smallestScreenSize 变化，
    /// 否则系统销毁重建 Activity，Rust 原生窗口与页面状态全丢。
    #[test]
    fn generated_manifest_keeps_activity_across_multi_window_changes() {
        let manifest = android_manifest("demo");
        let main = manifest
            .split("android:name=\"launcher.rgpui.RgpuiInputActivity\"")
            .nth(1)
            .expect("主 Activity")
            .split("/>")
            .next()
            .expect("声明结束");
        let config = main
            .lines()
            .find(|line| line.contains("android:configChanges="))
            .expect("configChanges 属性");
        for flag in ["smallestScreenSize", "keyboard", "navigation"] {
            assert!(
                config.contains(flag),
                "主 Activity configChanges 缺少 {flag}：{config}"
            );
        }
    }

    /// debug/release 用同一份 manifest，靠 placeholder 区分桌面名称：
    /// release 原名、debug 加「Debug」前缀，避免手机上两个包分不清。
    #[test]
    fn generated_gradle_distinguishes_debug_display_name() {
        let manifest = android_manifest("demo");
        assert!(
            manifest.contains("android:label=\"${appLabel}\""),
            "manifest 名称应走 appLabel placeholder，才能按构建类型区分"
        );
        let gradle = app_build_gradle("com.example.demo", "Demo", &Config::default());
        assert!(
            gradle.contains("manifestPlaceholders[\"appLabel\"] = \"Demo\""),
            "defaultConfig 应提供 release 原名，找到: {gradle}"
        );
        assert!(
            gradle.contains("manifestPlaceholders[\"appLabel\"] = \"Debug Demo\""),
            "debug 应加 Debug 前缀以区分，找到: {gradle}"
        );
        assert!(
            gradle.contains("applicationIdSuffix = \".debug\""),
            "debug 仍应保留包名后缀"
        );
    }

    /// 默认生成工程应依赖 crates.io 发布版本，不包含 git 依赖。
    #[test]
    fn generated_cargo_defaults_to_released_version() {
        let cfg = Config::default();
        let manifest = cargo_toml("demo", &cfg, true);
        let version = crate::config::DEFAULT_VERSION;
        for line in [
            format!("rgpui = \"{version}\""),
            format!("rgpui-platform = \"{version}\""),
            format!("rgpui-android = \"{version}\""),
        ] {
            assert!(
                manifest.contains(&line),
                "默认模板应使用发布版本依赖（缺少 {line}）：\n{manifest}"
            );
        }
        assert!(
            !manifest.contains("git = "),
            "默认模板不应再写 git 依赖：\n{manifest}"
        );
    }

    /// 显式指定 version 时覆盖默认发布版本号。
    #[test]
    fn generated_cargo_can_override_release_version() {
        let mut cfg = Config::default();
        cfg.project.version = Some("1.8.6".into());
        let manifest = cargo_toml("demo", &cfg, true);
        assert!(manifest.contains("rgpui = \"1.8.6\""));
        assert!(manifest.contains("rgpui-android = \"1.8.6\""));
    }

    /// 新项目模板必须自带热更新接线：feature 转发 + connect() + Android 锚点/重绘钩子。
    #[test]
    fn generated_project_wires_hot_reload() {
        let cfg = Config::default();
        let manifest = cargo_toml("demo", &cfg, true);
        assert!(
            manifest.contains("hot-reload = [\"rgpui/hot-reload\"]"),
            "Cargo.toml 应转发 hot-reload feature：\n{manifest}"
        );
        let lib = lib_rs("demo", "demo_lib");
        for needle in [
            "rgpui::hot_reload::connect()",
            "set_redraw_hook(rgpui_android::request_frame_from_any_thread)",
            "ensure_aslr_anchor()",
        ] {
            assert!(
                lib.contains(needle),
                "lib.rs 模板缺少热更新接线 {needle}：\n{lib}"
            );
        }
        let main = main_rs("demo_lib");
        assert!(
            main.contains("rgpui::hot_reload::connect()"),
            "main.rs 桌面入口应调用 connect()：\n{main}"
        );
    }

    /// 默认 Android 图标必须是设计好的渐变底 + 白色 R 前景，不能退回占位菱形。
    #[test]
    fn generated_android_icon_uses_designed_r_logo() {
        assert!(
            IC_LAUNCHER_BACKGROUND_XML.contains("<shape"),
            "背景应为 shape gradient（避免厂商启动器不渲染 vector 渐变）"
        );
        assert!(IC_LAUNCHER_BACKGROUND_XML.contains("#00A5F8"));
        assert!(IC_LAUNCHER_BACKGROUND_XML.contains("#9010F5"));
        assert!(
            IC_LAUNCHER_FOREGROUND_XML.contains("M362 343H598")
                && IC_LAUNCHER_FOREGROUND_XML.contains("#FFFFFF"),
            "前景应为设计的白色 R 字标路径"
        );
        assert!(
            !IC_LAUNCHER_FOREGROUND_XML.contains("M30,54 L54,30"),
            "不应再是占位菱形"
        );
        for icon in [IC_LAUNCHER_XML, IC_LAUNCHER_ROUND_XML] {
            assert!(icon.contains("@drawable/ic_launcher_background"));
            assert!(icon.contains("@drawable/ic_launcher_foreground"));
            assert!(icon.contains("<monochrome"));
        }
    }

    /// 所有平台都生成 Rust 工程清单、源码与 rgpui.toml。
    #[test]
    fn every_platform_has_rust_project() {
        for kind in [
            ProjectKind::Android,
            ProjectKind::Desktop,
            ProjectKind::Web,
            ProjectKind::Tui,
        ] {
            let dir = generate_in_temp("demo", kind);
            for rel in [
                "Cargo.toml",
                "src/lib.rs",
                "src/main.rs",
                "rgpui.toml",
                ".gitignore",
            ] {
                assert!(dir.join(rel).is_file(), "{kind:?} 应生成 {rel}");
            }
        }
    }

    /// Android 才生成 android/ 工程骨架；桌面 / Web / TUI 不生成，也不生成 Java 胶水。
    #[test]
    fn only_android_has_android_skeleton() {
        let android = generate_in_temp("demo", ProjectKind::Android);
        assert!(
            android.join("android/app/build.gradle.kts").is_file(),
            "Android 应生成完整 android/ 工程"
        );
        assert!(android.join("android/gradlew").is_file());

        for kind in [ProjectKind::Desktop, ProjectKind::Web, ProjectKind::Tui] {
            let dir = generate_in_temp("demo", kind);
            assert!(!dir.join("android").exists(), "{kind:?} 不应生成 android/");
        }
    }

    /// workspace 成员清单不声明独立 [workspace]（否则嵌套 workspace 报错）；
    /// 独立工程仍自带 [workspace]，放进别的目录也不被外层接管。
    #[test]
    fn workspace_member_manifest_has_no_own_workspace() {
        let member = cargo_toml("demo", &Config::default(), false);
        assert!(
            !member.contains("[workspace]"),
            "成员清单不应声明独立 workspace"
        );
        assert!(member.starts_with("[package]"));
        let standalone = cargo_toml("demo", &Config::default(), true);
        assert!(standalone.starts_with("# 独立工程") && standalone.contains("[workspace]"));
    }

    /// workspace 根检测：Cargo.toml 含 [workspace] 即为根；普通项目与非项目返回 false。
    #[test]
    fn workspace_root_detection() {
        let base = std::env::temp_dir().join(format!("rgpui-new-ws-detect-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        assert!(!detect_workspace_root(&base), "空目录不是 workspace");
        fs::write(base.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
        assert!(
            !detect_workspace_root(&base),
            "普通 package 不是 workspace 根"
        );
        fs::write(
            base.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\n",
        )
        .unwrap();
        assert!(
            detect_workspace_root(&base),
            "含 [workspace] 即为 workspace 根"
        );
        let _ = fs::remove_dir_all(&base);
    }

    /// 追加成员到 workspace.members：新成员写入、重复成员不重复、其它字段保留。
    #[test]
    fn register_member_appends_and_dedups() {
        let base = std::env::temp_dir().join(format!("rgpui-new-ws-member-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let manifest = base.join("Cargo.toml");
        fs::write(
            &manifest,
            "[workspace]\nresolver = \"2\"\nmembers = [\"crates/app_a\"]\n\n[profile.release]\nlto = true\n",
        )
        .unwrap();

        assert!(
            register_workspace_member(&manifest, "demo").unwrap(),
            "首次应写入"
        );
        let text = fs::read_to_string(&manifest).unwrap();
        assert!(
            text.contains("demo") && text.contains("crates/app_a"),
            "新旧成员都要在：{text}"
        );
        assert!(
            text.contains("resolver") && text.contains("lto"),
            "其它字段应保留：{text}"
        );

        assert!(
            !register_workspace_member(&manifest, "demo").unwrap(),
            "重复登记应跳过"
        );
        let text2 = fs::read_to_string(&manifest).unwrap();
        assert_eq!(
            text2.matches("\"demo\"").count(),
            1,
            "demo 不应重复：{text2}"
        );
        let _ = fs::remove_dir_all(&base);
    }

    /// Web 与 Android 带 trunk 入口；桌面 / TUI 不带（它们不产出 wasm）。
    #[test]
    fn web_entry_only_for_web_platforms() {
        for kind in [ProjectKind::Android, ProjectKind::Web] {
            let dir = generate_in_temp("demo", kind);
            assert!(
                dir.join("index.html").is_file(),
                "{kind:?} 应生成 index.html"
            );
            assert!(
                dir.join("trunk.toml").is_file(),
                "{kind:?} 应生成 trunk.toml"
            );
        }
        for kind in [ProjectKind::Desktop, ProjectKind::Tui] {
            let dir = generate_in_temp("demo", kind);
            assert!(
                !dir.join("index.html").exists(),
                "{kind:?} 不应生成 index.html"
            );
            assert!(
                !dir.join("trunk.toml").exists(),
                "{kind:?} 不应生成 trunk.toml"
            );
        }
    }

    #[test]
    fn game2d_template_wires_render_play_skeleton() {
        let dir = generate_with_template(
            "mini-game",
            ProjectKind::Desktop,
            super::TemplateKind::Game2d,
        );
        let manifest = fs::read_to_string(dir.join("Cargo.toml")).unwrap();
        let lib = fs::read_to_string(dir.join("src/lib.rs")).unwrap();
        assert!(
            manifest.contains("rgpui-render"),
            "应加入 rgpui-render 依赖"
        );
        assert!(manifest.contains("features = [\"gpu\"]"));
        for symbol in [
            "GameLoop",
            "ActionMap",
            "PlatformPhysics",
            "PlatformInput",
            "Telemetry",
            "track_focus",
            "canvas(",
            "Keystroke::parse",
        ] {
            assert!(lib.contains(symbol), "模板缺少 {symbol}");
        }
        assert!(!lib.contains("Hello from rgpui!"));
    }

    #[test]
    fn default_template_keeps_plain_ui_skeleton() {
        let dir = generate_with_template(
            "plain-app",
            ProjectKind::Desktop,
            super::TemplateKind::Default,
        );
        let manifest = fs::read_to_string(dir.join("Cargo.toml")).unwrap();
        let lib = fs::read_to_string(dir.join("src/lib.rs")).unwrap();
        assert!(!manifest.contains("rgpui-render"));
        assert!(lib.contains("Hello from rgpui!"));
    }
}
