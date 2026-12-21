//! 平台抽象层：统一的 CLI 通过 [`Platform`] trait 认识每个平台。
//!
//! 新增一个平台只需两步：
//! 1. 在 `src/platforms/` 下加一个模块，实现 [`Platform`]；
//! 2. 在 `src/platforms/mod.rs` 的 [`registry`](crate::platforms::registry) 里加一行 `Box::new(...)`。
//!
//! 子命令由 clap builder 从注册表动态生成，无需改动 `main.rs` 的命令树。

use anyhow::Result;
use clap::{ArgMatches, Command};

/// 环境检查的一项结果。
#[derive(Clone, Debug)]
pub struct Check {
    pub name: String,
    pub ok: bool,
    pub detail: String,
    pub fix: Option<String>,
}

impl Check {
    pub fn ok(name: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ok: true,
            detail: detail.into(),
            fix: None,
        }
    }

    pub fn fail(
        name: impl Into<String>,
        detail: impl Into<String>,
        fix: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            ok: false,
            detail: detail.into(),
            fix: Some(fix.into()),
        }
    }
}

/// 传给平台 `build` / `run` 的通用参数。
#[derive(Clone, Debug, Default)]
pub struct BuildOpts {
    pub release: bool,
    /// 目标 triple / ABI（平台自己解释，如 Android 的 `arm64-v8a`）。
    pub target: Option<String>,
    /// 指定 bin（桌面平台多 bin 时用）。
    pub bin: Option<String>,
    /// 指定 cargo 包（工作区多包 / 运行 rgpui-tui 示例时用）。
    pub package: Option<String>,
    /// 指定 cargo 示例名（`cargo run --example`）。
    pub example: Option<String>,
    /// 传给 cargo 的 features（如 `hot-reload`，多个用逗号分隔）。
    pub features: Option<String>,
    /// 是否禁用 cargo 默认 features（纯 TUI 构建需要）。
    pub no_default_features: bool,
    /// cargo profile 名（自定义档如 `size`；优先于 --release 与项目配置）。
    pub profile: Option<String>,
    /// 是否跳过 strip（仅 Android 有意义）。
    pub no_strip: bool,
    /// TUI 专用运行选项（其它平台忽略）。
    pub tui: TuiOpts,
}

/// 终端渲染后端运行选项（`rgpui term run` / `rgpui term example` 专用）。
#[derive(Clone, Debug, Default)]
pub struct TuiOpts {
    /// 强制输出模式（对应 `RGPUI_TUI_MODE`）。
    pub mode: Option<String>,
    /// 字符格物理像素 `WxH`（对应 `RGPUI_TUI_CELL`）。
    pub cell: Option<String>,
    /// 进入备用屏（对应 `RGPUI_TUI_ALTERNATE=1`）。
    pub alternate: bool,
    /// 指定 TTF 字体（对应 `RGPUI_TUI_FONT`）。
    pub font: Option<String>,
    /// 指定毫秒后自动退出（对应 `RGPUI_TUI_AUTO_QUIT_MS`，验收用）。
    pub auto_quit_ms: Option<u64>,
    /// 显式指定 cargo target 目录；未设置时 TUI 默认隔离到 `target/tui`，避免覆盖桌面构建产物。
    pub target_dir: Option<String>,
}

/// 平台能力：CLI 用它生成子命令并分发。
///
/// 所有平台都必须能 `doctor`；`build`/`run` 由默认实现提供通用的
/// `cargo build` + 直接执行二进制，移动端平台（Android/iOS）自行覆盖。
pub trait Platform: Send + Sync {
    /// 子命令名，如 `android` / `windows` / `linux` / `macos` / `ios`。
    fn name(&self) -> &'static str;

    /// 帮助里的一句话描述。
    fn about(&self) -> &'static str;

    /// 环境检查：逐项列出 [`Check`]。
    fn doctor(&self) -> Result<Vec<Check>>;

    /// 构建。默认：通用 `cargo build`（桌面平台够用）。
    fn build(&self, opts: &BuildOpts) -> Result<()> {
        desktop::cargo_build(self.name(), opts)
    }

    /// 构建并运行。默认：通用 `cargo build` + 执行产物。
    fn run(&self, opts: &BuildOpts) -> Result<()> {
        desktop::cargo_run(self.name(), opts)
    }

    /// 平台特有子命令（如 Android 的 install/init/sync）。
    /// 返回 `clap::Command`，由 CLI 挂到 `<platform>` 下。
    fn extra_commands(&self) -> Vec<Command> {
        Vec::new()
    }

    /// 处理 [`Platform::extra_commands`] 声明的子命令。
    /// 默认报错，有 extra 的平台必须覆盖。
    fn handle_extra(&self, name: &str, _matches: &ArgMatches) -> Result<()> {
        anyhow::bail!("平台 {} 不认识子命令 {name}", self.name())
    }
}

/// 桌面平台（Windows / Linux / macOS）的通用构建与运行。
pub mod desktop {
    use super::BuildOpts;
    use anyhow::{Context, Result};
    use console::style;
    use std::process::Command;

    /// 通用 `cargo build`：本平台原生 target，无需交叉编译。
    pub fn cargo_build(platform: &str, opts: &BuildOpts) -> Result<()> {
        let mut cmd = Command::new("cargo");
        cmd.arg("build");
        if let Some(profile) = &opts.profile {
            // 任意自定义档（含显式 release/dev）：与 --release 互斥，避免 clap 误用。
            cmd.args(["--profile", profile]);
        } else if opts.release {
            cmd.arg("--release");
        }
        if let Some(bin) = &opts.bin {
            cmd.args(["--bin", bin]);
        }
        if opts.no_default_features {
            cmd.arg("--no-default-features");
        }
        if let Some(features) = &opts.features {
            cmd.args(["--features", features]);
        }
        // 桌面平台允许 --target 覆盖（如 x86_64-pc-windows-msvc on Windows）。
        if let Some(target) = &opts.target {
            cmd.args(["--target", target]);
        }
        println!(
            "{} 构建 {} 平台{} ...",
            style("🔨").cyan(),
            style(platform).bold(),
            opts.profile
                .as_deref()
                .map(|p| format!(" (profile={p})"))
                .unwrap_or_else(|| {
                    if opts.release {
                        " (release)".to_string()
                    } else {
                        String::new()
                    }
                })
        );
        let status = cmd.status().context("cargo build 启动失败")?;
        if !status.success() {
            anyhow::bail!("{platform} 平台 cargo build 失败");
        }
        println!("{} 构建成功", style("✅").green());
        Ok(())
    }

    /// 通用运行：构建后执行产物。通过 `cargo metadata` 找 bin 名，避免猜路径。
    pub fn cargo_run(platform: &str, opts: &BuildOpts) -> Result<()> {
        cargo_build(platform, opts)?;
        let bin = resolve_bin(opts.bin.as_deref())?;
        // 自定义 profile 的产物目录名就是 profile 名（含 release/debug）。
        let profile =
            opts.profile
                .as_deref()
                .unwrap_or(if opts.release { "release" } else { "debug" });
        let target_dir = std::env::var("CARGO_TARGET_DIR").unwrap_or_else(|_| "target".into());
        let mut exe = std::path::PathBuf::from(&target_dir);
        if let Some(t) = &opts.target {
            exe.push(t);
        }
        exe.push(profile);
        exe.push(if cfg!(windows) {
            format!("{bin}.exe")
        } else {
            bin
        });
        if !exe.is_file() {
            anyhow::bail!(
                "找不到构建产物 {}（用 --bin 指定正确的二进制名）",
                exe.display()
            );
        }
        println!("{} 运行 {} ...", style("🚀").cyan(), exe.display());
        let status = Command::new(&exe)
            .status()
            .with_context(|| format!("启动 {} 失败", exe.display()))?;
        if !status.success() {
            anyhow::bail!("{} 退出码 {}", exe.display(), status);
        }
        Ok(())
    }

    /// 从 `cargo metadata --no-deps --format-version 1` 找当前包的第一个 bin target。
    fn resolve_bin(explicit: Option<&str>) -> Result<String> {
        if let Some(bin) = explicit {
            return Ok(bin.to_string());
        }
        let output = Command::new("cargo")
            .args(["metadata", "--no-deps", "--format-version", "1"])
            .output()
            .context("cargo metadata 启动失败")?;
        if !output.status.success() {
            anyhow::bail!("cargo metadata 失败");
        }
        let json: serde_json::Value =
            serde_json::from_slice(&output.stdout).context("解析 cargo metadata 失败")?;
        for package in json["packages"].as_array().into_iter().flatten() {
            if let Some(name) = package["name"].as_str() {
                // 优先取与包名相同的 bin，否则取第一个
                let targets = package["targets"].as_array();
                if let Some(targets) = targets {
                    let is_bin = |t: &serde_json::Value| {
                        t["kind"]
                            .as_array()
                            .and_then(|k| k.first())
                            .and_then(|k| k.as_str())
                            == Some("bin")
                    };
                    // 优先取与包名同名的 bin
                    if targets
                        .iter()
                        .any(|t| is_bin(t) && t["name"].as_str() == Some(name))
                    {
                        return Ok(name.to_string());
                    }
                    // 否则取第一个 bin
                    if let Some(t) = targets.iter().find(|t| is_bin(t)) {
                        if let Some(n) = t["name"].as_str() {
                            return Ok(n.to_string());
                        }
                    }
                }
            }
        }
        anyhow::bail!("当前包没有 bin target，请用 --bin 指定")
    }

    /// 公共检查：rustup 是否装了指定 target。
    pub fn check_rust_target(triple: &str, fix: &str) -> super::Check {
        let output = Command::new("rustup")
            .args(["target", "list", "--installed"])
            .output();
        match output {
            Ok(o) if o.status.success() => {
                let text = String::from_utf8_lossy(&o.stdout);
                if text.lines().any(|l| l.trim() == triple) {
                    super::Check::ok(format!("Rust target ({triple})"), "已安装")
                } else {
                    super::Check::fail(format!("Rust target ({triple})"), "未安装", fix)
                }
            }
            _ => super::Check::fail(
                format!("Rust target ({triple})"),
                "rustup 不可用",
                "先安装 rustup",
            ),
        }
    }

    /// 公共检查：某个命令是否可执行（带版本探测）。
    pub fn check_command(name: &str, args: &[&str], fix: &str) -> super::Check {
        use crate::proc::output_with_timeout;
        match output_with_timeout(name, args, std::time::Duration::from_secs(5)) {
            Some(out) if out.success() => {
                super::Check::ok(name, out.merged().trim().lines().next().unwrap_or("ok"))
            }
            _ => super::Check::fail(name, "未找到或无响应", fix),
        }
    }
}
