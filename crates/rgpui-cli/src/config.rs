use anyhow::{Context, Result};
use console::style;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// rgpui 发布版本默认值：与当前 CLI 同版本，从 crates.io 拉取。
///
/// 新项目统一依赖发布版本，不再支持 git / branch 依赖，保证生成工程可复现、下载更快。
pub const DEFAULT_VERSION: &str = env!("CARGO_PKG_VERSION");
/// 包名前缀默认值。
pub const DEFAULT_PACKAGE_PREFIX: &str = "com.example.";

/// 配置文件名（项目根目录）。
pub const PROJECT_CONFIG_FILE: &str = "rgpui.toml";

/// 配置三层结构：全局（`~/.config/rgpui/config.toml`）
/// < 项目（`./rgpui.toml`）< CLI 参数。后加载的覆盖先加载的。
#[derive(Debug, Default, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    /// 项目生成相关配置。
    pub project: ProjectConfig,
    /// Android 构建相关配置。
    pub android: AndroidConfig,
    /// 无头场景自检（rgpui scene）相关配置。
    pub scene: SceneConfig,
}

/// `[project]` 段：控制 `new` 生成的项目骨架。
#[derive(Debug, Default, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct ProjectConfig {
    /// rgpui 发布版本号（默认与当前 CLI 同版本，从 crates.io 拉取）。
    pub version: Option<String>,
    /// 生成项目的 applicationId 前缀，如 `com.example.`。
    pub package_prefix: Option<String>,
    /// 生成项目的 Rust edition。
    pub edition: Option<String>,
}

/// `[android]` 段：控制 Android 构建参数。
#[derive(Debug, Default, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct AndroidConfig {
    /// 目标 ABI 列表（cargo-ndk -t 与 gradle abiFilters 共用）。
    pub abis: Option<Vec<String>>,
    /// 最低支持 API（gradle minSdk）。
    pub min_sdk: Option<u32>,
    /// 编译 API（gradle compileSdk）。
    pub compile_sdk: Option<u32>,
    /// 目标 API（gradle targetSdk）。
    pub target_sdk: Option<u32>,
    /// cargo-ndk 平台 API（-P 参数）。
    pub platform_api: Option<u32>,
    /// 是否在打包前 strip .so（减小 APK 体积）。
    pub strip: Option<bool>,
    /// 是否显示冷启动页（图标/名称/加载动画 PopupWindow）。
    ///
    /// 启动页只在首帧真正呈现前显示，首帧就绪即淡出，没有强制最短停留；
    /// 关闭后首帧直接呈现（对齐 Flutter 原版无启动页的体验）。
    /// 注意：`windowBackground` 始终保留，它只是冷启动期间的窗口底色，
    /// 用于避免黑屏，与「启动页面」不是一回事，不受此项控制。
    pub splash: Option<bool>,
    /// cargo 构建档位名（自定义 profile，如 `size`）。
    ///
    /// 设置后 `rgpui android build` 以 `--profile <name>` 构建，CLI 的
    /// `--profile` 参数优先。未设置时沿用 `--release` 的 release/dev 行为。
    pub profile: Option<String>,
    /// debug 构建是否生成 DWARF 调试符号。
    ///
    /// 默认关闭：Android NativeActivity 的 .so 最终会被 strip，保留调试信息只会让
    /// target 目录膨胀数倍且拖慢链接；需要 ndk-gdb 调试时可设为 true。
    pub debug_symbols: Option<bool>,
}

/// `[scene]` 段：`rgpui scene` 把参数转发给「应用自己的 scene bin」。
///
/// 之所以是转发而不是把场景库搬进 CLI：`SceneRegistry::build` 是应用侧注册的，
/// 场景库本体依赖 `rgpui`/`rgpui-wgpu`；CLI 只需要一条命令入口，不该把这套
/// 图形栈和自己的热更新依赖耦合（见 `crates/rgpui-tooling/README.md`）。
#[derive(Debug, Default, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct SceneConfig {
    /// 场景工具的可执行文件路径（优先，直接 exec）。
    pub bin_path: Option<String>,
    /// cargo 包名（配合 `cargo run -p` 使用；默认 `rgpui-tooling`）。
    pub package: Option<String>,
    /// cargo bin 名（配合 `--bin` 使用；默认 `scene_tool_demo`）。
    pub bin: Option<String>,
}

impl Config {
    /// rgpui 发布版本号（`[project].version`，缺省为当前 CLI 版本）。
    pub fn version(&self) -> &str {
        self.project.version.as_deref().unwrap_or(DEFAULT_VERSION)
    }

    /// 生成 Cargo.toml 时使用的 rgpui 依赖值（等号右侧）：`"1.9.0"`。
    pub fn dependency_spec(&self) -> String {
        format!("\"{}\"", self.version())
    }

    /// 包名前缀。
    pub fn package_prefix(&self) -> &str {
        self.project
            .package_prefix
            .as_deref()
            .unwrap_or(DEFAULT_PACKAGE_PREFIX)
    }

    /// Rust edition。
    pub fn edition(&self) -> &str {
        self.project.edition.as_deref().unwrap_or("2024")
    }

    /// ABI 列表（配置为空时回落到默认 arm64-v8a）。
    pub fn abis(&self) -> Vec<String> {
        match &self.android.abis {
            Some(list) if !list.is_empty() => list.clone(),
            _ => vec!["arm64-v8a".to_string()],
        }
    }

    /// 主 ABI（cargo-ndk 第一个 -t）。
    pub fn primary_abi(&self) -> String {
        self.abis()
            .into_iter()
            .next()
            .unwrap_or_else(|| "arm64-v8a".into())
    }

    /// Android 构建档位名（无配置时由 CLI 的 --release 决定）。
    pub fn profile(&self) -> Option<&str> {
        self.android.profile.as_deref()
    }

    /// 最低 API。
    pub fn min_sdk(&self) -> u32 {
        self.android.min_sdk.unwrap_or(26)
    }

    /// 编译 API。
    pub fn compile_sdk(&self) -> u32 {
        self.android.compile_sdk.unwrap_or(34)
    }

    /// 目标 API。
    pub fn target_sdk(&self) -> u32 {
        self.android.target_sdk.unwrap_or(34)
    }

    /// cargo-ndk 平台 API。
    pub fn platform_api(&self) -> u32 {
        self.android.platform_api.unwrap_or(31)
    }

    /// 是否 strip。
    pub fn strip(&self) -> bool {
        self.android.strip.unwrap_or(true)
    }

    /// 是否显示冷启动页（图标/文字 PopupWindow）。默认开启，保持既有体验。
    /// 关闭后首帧直接呈现、启动更快；白色 windowBackground 仍保留以防黑屏。
    pub fn splash(&self) -> bool {
        self.android.splash.unwrap_or(true)
    }

    /// debug 构建是否保留 DWARF 调试符号（默认关闭，显著减小 .so 与链接耗时）。
    pub fn debug_symbols(&self) -> bool {
        self.android.debug_symbols.unwrap_or(false)
    }

    /// 场景工具可执行文件（命令行 --exe > 项目配置 > 全局配置）。
    pub fn scene_bin_path(&self) -> Option<&str> {
        self.scene.bin_path.as_deref()
    }

    /// 场景工具的 cargo 包名（默认 `rgpui-tooling`，即仓库自带的 demo 场景）。
    pub fn scene_package(&self) -> &str {
        self.scene.package.as_deref().unwrap_or("rgpui-tooling")
    }

    /// 场景工具的 cargo bin 名（默认 `scene_tool_demo`）。
    pub fn scene_bin(&self) -> &str {
        self.scene.bin.as_deref().unwrap_or("scene_tool_demo")
    }

    /// 生效配置的展示行（key / 生效值）；`config show` 与 TUI 配置屏共用同一份口径。
    ///
    /// `dir` 是计算项目配置路径（`<dir>/rgpui.toml`）用的目录，行式命令传当前目录。
    pub fn effective_rows(
        &self,
        dir: &Path,
        sources: &[(&'static str, bool)],
    ) -> Vec<(&'static str, String)> {
        vec![
            ("project.version", self.version().to_string()),
            ("project.package_prefix", self.package_prefix().to_string()),
            ("project.edition", self.edition().to_string()),
            ("android.abis", self.abis().join(", ")),
            ("android.min_sdk", self.min_sdk().to_string()),
            ("android.compile_sdk", self.compile_sdk().to_string()),
            ("android.target_sdk", self.target_sdk().to_string()),
            ("android.platform_api", self.platform_api().to_string()),
            ("android.strip", self.strip().to_string()),
            ("android.splash", self.splash().to_string()),
            (
                "android.profile",
                self.profile()
                    .map(str::to_owned)
                    .unwrap_or_else(|| "（默认：--release）".into()),
            ),
            ("android.debug_symbols", self.debug_symbols().to_string()),
            (
                "scene.bin_path",
                self.scene_bin_path()
                    .map(str::to_owned)
                    .unwrap_or_else(|| "（cargo run 转发）".into()),
            ),
            ("scene.package", self.scene_package().to_string()),
            ("scene.bin", self.scene_bin().to_string()),
            (
                "global",
                global_config_path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "未找到".into()),
            ),
            (
                "project",
                project_config_path(dir)
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "未找到".into()),
            ),
            (
                "已加载",
                sources
                    .iter()
                    .filter(|(_, loaded)| *loaded)
                    .map(|(n, _)| *n)
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
            (
                "— 来源优先级 —",
                "CLI 参数 > 项目 rgpui.toml > 全局 config > 内置默认".into(),
            ),
        ]
    }

    /// 展示生效配置（`config show` 子命令）。
    pub fn print_effective(&self, sources: &[(&'static str, bool)]) {
        println!("{}", style("生效配置：").bold().cyan());
        for (key, val) in self.effective_rows(Path::new("."), sources) {
            if key.starts_with('—') {
                println!();
            }
            println!("  {:<24} {}", style(key).dim(), val);
        }
    }

    /// 合并：`other` 中的 Some 字段覆盖 `self`。
    pub fn merge(&mut self, other: Config) {
        macro_rules! merge_opt {
            ($dst:expr, $src:expr) => {
                if $src.is_some() {
                    $dst = $src;
                }
            };
        }
        merge_opt!(self.project.version, other.project.version);
        merge_opt!(self.project.package_prefix, other.project.package_prefix);
        merge_opt!(self.project.edition, other.project.edition);
        merge_opt!(self.android.abis, other.android.abis);
        merge_opt!(self.android.min_sdk, other.android.min_sdk);
        merge_opt!(self.android.compile_sdk, other.android.compile_sdk);
        merge_opt!(self.android.target_sdk, other.android.target_sdk);
        merge_opt!(self.android.platform_api, other.android.platform_api);
        merge_opt!(self.android.strip, other.android.strip);
        merge_opt!(self.android.splash, other.android.splash);
        merge_opt!(self.android.profile, other.android.profile);
        merge_opt!(self.android.debug_symbols, other.android.debug_symbols);
        merge_opt!(self.scene.bin_path, other.scene.bin_path);
        merge_opt!(self.scene.package, other.scene.package);
        merge_opt!(self.scene.bin, other.scene.bin);
    }
}

/// 全局配置文件路径（`$XDG_CONFIG_HOME/rgpui/config.toml` 或平台等价路径）。
pub fn global_config_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("rgpui").join("config.toml"))
}

/// 项目配置文件路径（`<dir>/rgpui.toml`）。
pub fn project_config_path(dir: &Path) -> Option<PathBuf> {
    let p = dir.join(PROJECT_CONFIG_FILE);
    p.exists().then_some(p)
}

/// 按 全局 < 项目 顺序加载配置并合并。返回合并结果与已加载来源。
pub fn load(dir: &Path) -> Result<(Config, Vec<(&'static str, bool)>)> {
    let mut cfg = Config::default();
    let mut sources = vec![("global", false), ("project", false)];

    if let Some(path) = global_config_path()
        && path.exists()
    {
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("读取全局配置失败: {}", path.display()))?;
        let parsed: Config = toml::from_str(&text)
            .with_context(|| format!("解析全局配置失败: {}", path.display()))?;
        cfg.merge(parsed);
        sources[0].1 = true;
    }

    if let Some(path) = project_config_path(dir) {
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("读取项目配置失败: {}", path.display()))?;
        let parsed: Config = toml::from_str(&text)
            .with_context(|| format!("解析项目配置失败: {}", path.display()))?;
        cfg.merge(parsed);
        sources[1].1 = true;
    }

    Ok((cfg, sources))
}

/// 生成默认配置文件内容（`config init` 子命令）。写显式默认值而非序列化
/// 全 None 的 Config（后者会产出空表，对用户无参考价值）。
pub fn default_config_toml() -> String {
    format!(
        r##"# rgpui CLI 项目配置（`rgpui config init` 生成）
# 优先级：CLI 参数 > 本文件 > 全局 ~/.config/rgpui/config.toml > 内置默认

[project]
# rgpui 发布版本号（默认与当前 CLI 同版本，从 crates.io 拉取）
version = "{version}"
# 生成项目的 applicationId 前缀
package_prefix = "{prefix}"
# 生成项目的 Rust edition
edition = "2024"

[android]
# 目标 ABI（第一个为主 ABI，控制 cargo-ndk -t 与 gradle abiFilters）
abis = ["arm64-v8a"]
# 最低支持 API（rgpui-android 要求 >= 26）
min_sdk = 26
# 编译 / 目标 API
compile_sdk = 34
target_sdk = 34
# cargo-ndk 平台 API（-P 参数）
platform_api = 31
# 打包前 strip .so（显著减小 APK 体积）
strip = true
# 冷启动页（图标/名称/加载动画；首帧呈现即淡出，无强制停留）；设为 false 则首帧直接呈现。
# windowBackground 始终保留以避免冷启动黑屏，与本项无关。
splash = true
# cargo 构建档位名（任意自定义 profile，如 "size"；CLI --profile 优先）
# profile = "size"
# debug 构建是否生成 DWARF 调试符号（默认 false：.so 最终会被 strip，保留只会拖慢链接并膨胀 target）
debug_symbols = false

[scene]
# `rgpui scene` 转发到的场景工具。不填 bin_path 时用 cargo run：
#   rgpui scene --package <package> --bin <bin> -- <scene 参数>
# 填了 bin_path 则直接执行该可执行文件，参数原样透传。
# bin_path = "target/debug/scene_tool"
package = "rgpui-tooling"
bin = "scene_tool_demo"
"##,
        version = DEFAULT_VERSION,
        prefix = DEFAULT_PACKAGE_PREFIX,
    )
}

#[cfg(test)]
mod tests {
    use super::{Config, DEFAULT_VERSION};

    /// 默认配置模板必须走发布版本。
    #[test]
    fn default_config_uses_released_version() {
        let text = super::default_config_toml();
        let cfg: Config = toml::from_str(&text).expect("默认配置模板应可解析");
        assert_eq!(cfg.version(), DEFAULT_VERSION);
        assert_eq!(cfg.dependency_spec(), format!("\"{DEFAULT_VERSION}\""));
        assert!(
            !text.contains("git = "),
            "默认配置不应再出现 git 配置：\n{text}"
        );
    }

    /// 生效配置行（TUI 配置屏与 `config show` 共用）：包含默认值、已加载来源与优先级说明。
    #[test]
    fn effective_rows_include_defaults_and_loaded_sources() {
        let cfg = Config::default();
        let sources = [("global", false), ("project", true)];
        let rows = cfg.effective_rows(std::path::Path::new("."), &sources);
        assert!(
            rows.iter()
                .any(|(key, value)| *key == "project.version" && *value == DEFAULT_VERSION)
        );
        assert!(
            rows.iter()
                .any(|(key, value)| *key == "已加载" && value == "project")
        );
        assert!(rows.iter().any(|(key, _)| *key == "— 来源优先级 —"));
        assert_eq!(rows.len(), 19);
    }

    /// 配置 version 可覆盖默认发布版本号。
    #[test]
    fn release_version_can_be_overridden() {
        let mut cfg = Config::default();
        cfg.project.version = Some("1.8.6".into());
        assert_eq!(cfg.version(), "1.8.6");
        assert_eq!(cfg.dependency_spec(), "\"1.8.6\"");
    }
}
