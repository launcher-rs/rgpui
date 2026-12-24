//! `term` 平台：终端渲染后端 `rgpui-tui` 的环境检查、示例列表与运行入口。
//!
//! 终端渲染后端不是交叉编译目标，`build` / `run` 直接转发给 `cargo`，并在 `run` 时注入
//! `RGPUI_BACKEND=tui` 与 `RGPUI_TUI_*` 环境变量；`--example` / `--package` 方便
//! 直接运行仓库自带的 11 个 `rgpui-tui` 示例。输出模式探测逻辑与
//! `crates/rgpui-tui/src/terminal.rs` 保持一致（探测只依赖环境变量，不必编译进终端图形栈）。
//!
//! 名字从 `tui` 让给了交互控制台（`rgpui tui`），这里用 `term` 指代终端渲染后端。

use std::process::Command;

use anyhow::{Context, Result};
use clap::{Arg, ArgAction, ArgMatches, Command as ClapCommand};
use console::style;

use crate::platform::{BuildOpts, Check, Platform, TuiOpts};

/// 仓库自带的 `rgpui-tui` 示例（名称, 一句话说明）。
const EXAMPLES: &[(&str, &str)] = &[
    ("hello", "最小 hello world 帧"),
    (
        "showcase",
        "综合演示：交互 + 动画 + 图形/文本（推荐 Hybrid）",
    ),
    ("input", "输入验收：输入框 + 粘贴 + 焦点 + 光标"),
    ("todo", "复刻 ratatui todo-list：列表选择 + 状态切换 + 详情"),
    ("table", "复刻 ratatui table：行列选择 + 滚动 + 配色"),
    ("charts", "复刻 ratatui chart：动画折线 + 柱状 + 散点"),
    ("components", "rgpui 内建 List / DataTable 兼容性"),
    ("effects", "阴影（外/模糊/内）与 emoji 彩色精灵"),
    ("pulse", "小区域周期变色，观察增量传输"),
    ("text_style", "粗体/斜体/下划线在 Text 模式的 SGR 表达"),
    (
        "native_chart",
        "原生 rgpui charts（paint_path）在 Pixel/Hybrid 显影",
    ),
];

/// 合法的输出模式列表（错误提示用）。
const VALID_MODES: &str = "kitty / hybrid / iterm2 / sixel / text / ansi";

pub struct Term;

impl Platform for Term {
    fn name(&self) -> &'static str {
        "term"
    }

    fn about(&self) -> &'static str {
        "终端渲染后端 rgpui-tui（能力检查、示例与运行）"
    }

    fn doctor(&self) -> Result<Vec<Check>> {
        Ok(tui_doctor_checks())
    }

    fn build(&self, opts: &BuildOpts) -> Result<()> {
        let mut cmd = Command::new("cargo");
        cmd.arg("build");
        cmd.args(target_args(opts));
        apply_target_dir(&mut cmd, opts.tui.target_dir.as_deref());
        println!(
            "{} 构建 TUI 后端{} ...",
            style("🔨").cyan(),
            opts.profile
                .as_deref()
                .map(|p| format!(" (profile={p})"))
                .unwrap_or_else(|| if opts.release {
                    " (release)".into()
                } else {
                    String::new()
                })
        );
        let status = cmd.status().context("cargo build 启动失败")?;
        if !status.success() {
            anyhow::bail!("term 平台 cargo build 失败");
        }
        println!("{} 构建成功", style("✅").green());
        Ok(())
    }

    fn run(&self, opts: &BuildOpts) -> Result<()> {
        let mut cmd = Command::new("cargo");
        cmd.arg("run");
        cmd.args(target_args(opts));
        apply_target_dir(&mut cmd, opts.tui.target_dir.as_deref());
        apply_tui_env(&mut cmd, &opts.tui)?;

        let target = opts
            .example
            .as_deref()
            .map(|e| format!("示例 {e}"))
            .or_else(|| opts.bin.as_deref().map(|b| format!("bin {b}")))
            .unwrap_or_else(|| "当前项目".to_string());
        println!(
            "{} 运行 TUI {}{} ...",
            style("🚀").cyan(),
            style(target).bold(),
            opts.profile
                .as_deref()
                .map(|p| format!(" (profile={p})"))
                .unwrap_or_else(|| if opts.release {
                    " (release)".into()
                } else {
                    String::new()
                })
        );
        let status = cmd.status().context("cargo run 启动失败")?;
        if !status.success() {
            anyhow::bail!("TUI 程序退出码 {}", status);
        }
        Ok(())
    }

    fn extra_commands(&self) -> Vec<ClapCommand> {
        vec![
            ClapCommand::new("examples").about("列出 rgpui-tui 自带示例"),
            ClapCommand::new("example")
                .about("运行 rgpui-tui 自带示例（等价于 cargo run -p rgpui-tui --example）")
                .arg(
                    Arg::new("name")
                        .required(true)
                        .help("示例名（用 `rgpui term examples` 查看）"),
                )
                .arg(
                    Arg::new("release")
                        .long("release")
                        .help("release 模式")
                        .action(ArgAction::SetTrue),
                )
                .arg(
                    Arg::new("mode")
                        .long("mode")
                        .value_name("MODE")
                        .help("强制输出模式：kitty / hybrid / iterm2 / sixel / text / ansi"),
                )
                .arg(
                    Arg::new("cell")
                        .long("cell")
                        .value_name("WxH")
                        .help("字符格物理像素，如 10x20"),
                )
                .arg(
                    Arg::new("alternate")
                        .long("alternate")
                        .help("进入备用屏")
                        .action(ArgAction::SetTrue),
                )
                .arg(
                    Arg::new("font")
                        .long("font")
                        .value_name("PATH")
                        .help("指定 TTF 字体"),
                )
                .arg(
                    Arg::new("auto-quit-ms")
                        .long("auto-quit-ms")
                        .value_name("MS")
                        .value_parser(clap::value_parser!(u64))
                        .help("指定毫秒后自动退出（验收用）"),
                )
                .arg(
                    Arg::new("target-dir")
                        .long("target-dir")
                        .value_name("DIR")
                        .help("cargo target 目录（默认 target/tui）"),
                ),
            ClapCommand::new("mode").about("打印当前终端探测到的输出模式与原因"),
        ]
    }

    fn handle_extra(&self, name: &str, matches: &ArgMatches) -> Result<()> {
        match name {
            "examples" => {
                list_examples();
                Ok(())
            }
            "example" => {
                let example = matches.get_one::<String>("name").expect("required by clap");
                let opts = TuiOpts {
                    mode: opt_string(matches, "mode"),
                    cell: opt_string(matches, "cell"),
                    alternate: matches
                        .try_get_one::<bool>("alternate")
                        .ok()
                        .flatten()
                        .copied()
                        .unwrap_or(false),
                    font: opt_string(matches, "font"),
                    auto_quit_ms: matches
                        .try_get_one::<u64>("auto-quit-ms")
                        .ok()
                        .flatten()
                        .copied(),
                    target_dir: opt_string(matches, "target-dir"),
                };
                run_example(example, &opts, matches.get_flag("release"))
            }
            "mode" => {
                let (mode, reason) = detect_terminal_mode()?;
                println!("{mode}（{reason}）");
                Ok(())
            }
            other => anyhow::bail!("term 平台不认识子命令 {other}"),
        }
    }
}

/// 取可选字符串参数；参数 id 不存在（例如非 TUI 子命令）时返回 `None`。
fn opt_string(matches: &ArgMatches, id: &str) -> Option<String> {
    matches.try_get_one::<String>(id).ok().flatten().cloned()
}

/// TUI 默认的独立 cargo target 目录：与桌面构建（`target/debug`）隔离，避免互相覆盖产物
/// 以及 feature 集切换引起的整轮重编。
const DEFAULT_TUI_TARGET_DIR: &str = "target/tui";

/// 把通用 build/run 参数转成 cargo 参数。
pub(crate) fn target_args(opts: &BuildOpts) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(profile) = &opts.profile {
        args.extend(["--profile".to_string(), profile.clone()]);
    } else if opts.release {
        args.push("--release".to_string());
    }
    if let Some(package) = &opts.package {
        args.extend(["--package".to_string(), package.clone()]);
    }
    if let Some(example) = &opts.example {
        args.extend(["--example".to_string(), example.clone()]);
    }
    if let Some(bin) = &opts.bin {
        args.extend(["--bin".to_string(), bin.clone()]);
    }
    let add_tui_feature =
        opts.package.is_none() && opts.example.is_none() && manifest_has_feature("tui");
    if opts.no_default_features || add_tui_feature {
        args.push("--no-default-features".to_string());
    }
    let features = resolved_features(opts.features.as_deref(), add_tui_feature);
    if let Some(features) = features {
        args.extend(["--features".to_string(), features]);
    }
    if let Some(target) = &opts.target {
        args.extend(["--target".to_string(), target.clone()]);
    }
    args
}

/// 需要 TUI feature 时追加它，同时保留用户显式指定的其它 features。
fn resolved_features(features: Option<&str>, add_tui: bool) -> Option<String> {
    if !add_tui {
        return features.map(str::to_string);
    }
    Some(match features {
        Some(features) if !features.split(',').any(|feature| feature.trim() == "tui") => {
            format!("{features},tui")
        }
        Some(features) => features.to_string(),
        None => "tui".to_string(),
    })
}

/// 当前 Cargo manifest 是否声明了 `tui` feature。
pub(crate) fn manifest_has_feature(name: &str) -> bool {
    manifest_has_feature_at(std::path::Path::new("."), name)
}

/// 指定项目目录是否声明 Cargo feature。
pub(crate) fn manifest_has_feature_at(root: &std::path::Path, name: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(root.join("Cargo.toml")) else {
        return false;
    };
    let Ok(manifest) = toml::from_str::<toml::Value>(&text) else {
        return false;
    };
    manifest
        .get("features")
        .and_then(|features| features.get(name))
        .is_some()
}

/// 解析最终使用的 target 目录：显式 `--target-dir` > 外部 `CARGO_TARGET_DIR` > 默认隔离目录。
fn target_dir_env(explicit: Option<&str>, inherited: Option<String>) -> String {
    if let Some(dir) = explicit.map(str::trim).filter(|dir| !dir.is_empty()) {
        return dir.to_string();
    }
    inherited
        .filter(|dir| !dir.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_TUI_TARGET_DIR.to_string())
}

/// 为 TUI 的 cargo 命令注入隔离的 target 目录。
fn apply_target_dir(cmd: &mut Command, target_dir: Option<&str>) {
    let inherited = std::env::var("CARGO_TARGET_DIR").ok();
    cmd.env("CARGO_TARGET_DIR", target_dir_env(target_dir, inherited));
}

/// 校验并注入 TUI 相关环境变量。
fn apply_tui_env(cmd: &mut Command, opts: &TuiOpts) -> Result<()> {
    // 应用若按 RGPUI_BACKEND 选择后端（如 platform_switch），自动切到 TUI。
    cmd.env("RGPUI_BACKEND", "tui");
    if let Some(raw) = &opts.mode {
        let mode = normalize_mode(raw)
            .ok_or_else(|| anyhow::anyhow!("--mode {raw} 无效（可选：{VALID_MODES}）"))?;
        cmd.env("RGPUI_TUI_MODE", mode);
    }
    if let Some(spec) = &opts.cell {
        let (w, h) = parse_cell(spec).ok_or_else(|| {
            anyhow::anyhow!("--cell {spec} 无效（格式 WxH，W 1..=64、H 2..=128，如 10x20）")
        })?;
        cmd.env("RGPUI_TUI_CELL", format!("{w}x{h}"));
    }
    if opts.alternate {
        cmd.env("RGPUI_TUI_ALTERNATE", "1");
    }
    if let Some(font) = &opts.font {
        if !std::path::Path::new(font).is_file() {
            anyhow::bail!("字体文件不存在：{font}");
        }
        cmd.env("RGPUI_TUI_FONT", font);
    }
    if let Some(ms) = opts.auto_quit_ms {
        cmd.env("RGPUI_TUI_AUTO_QUIT_MS", ms.to_string());
    }
    Ok(())
}

/// 打印自带示例列表与运行方式。
fn list_examples() {
    println!("rgpui-tui 自带示例：");
    for (name, desc) in EXAMPLES {
        println!("  {:<14} {}", name, desc);
    }
    println!();
    println!("运行方式：");
    println!("  rgpui term example showcase");
    println!("  rgpui term example showcase --mode hybrid --cell 10x20");
    println!("  rgpui term run --package rgpui-tui --example showcase");
}

/// 运行仓库自带的 `rgpui-tui` 示例。
fn run_example(name: &str, opts: &TuiOpts, release: bool) -> Result<()> {
    if !EXAMPLES.iter().any(|(n, _)| *n == name) {
        let names = EXAMPLES
            .iter()
            .map(|(n, _)| *n)
            .collect::<Vec<_>>()
            .join(", ");
        anyhow::bail!("未知示例 {name}；可用：{names}");
    }
    let mut cmd = Command::new("cargo");
    cmd.args(["run", "-p", "rgpui-tui", "--example", name]);
    if release {
        cmd.arg("--release");
    }
    apply_target_dir(&mut cmd, opts.target_dir.as_deref());
    apply_tui_env(&mut cmd, opts)?;
    println!(
        "{} 运行 rgpui-tui 示例 {} ...",
        style("🚀").cyan(),
        style(name).bold()
    );
    let status = cmd.status().context("cargo run 启动失败")?;
    if !status.success() {
        anyhow::bail!("示例 {name} 退出码 {}", status);
    }
    Ok(())
}

/// 终端渲染后端（`term` 平台）环境检查。
fn tui_doctor_checks() -> Vec<Check> {
    let mut checks = Vec::new();

    // 1. stdout 是否为交互式终端。
    use std::io::IsTerminal as _;
    if std::io::stdout().is_terminal() {
        checks.push(Check::ok("终端", "stdout 是交互式 TTY"));
    } else {
        checks.push(Check::fail(
            "终端",
            "stdout 不是 TTY（管道 / 重定向 / CI）",
            "在真实终端中运行；管道场景请用 --mode 指定模式并接受非 TTY 降级",
        ));
    }

    // 2. 终端类型环境变量。
    let term = std::env::var("TERM").ok().filter(|s| !s.trim().is_empty());
    let prog = std::env::var("TERM_PROGRAM")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let wt = std::env::var_os("WT_SESSION").is_some();
    if term.is_some() || prog.is_some() || wt {
        let mut parts = Vec::new();
        if let Some(t) = &term {
            parts.push(format!("TERM={t}"));
        }
        if let Some(p) = &prog {
            parts.push(format!("TERM_PROGRAM={p}"));
        }
        if wt {
            parts.push("WT_SESSION".to_string());
        }
        checks.push(Check::ok("终端类型", parts.join("，")));
    } else {
        checks.push(Check::fail(
            "终端类型",
            "未检测到 TERM / TERM_PROGRAM / WT_SESSION",
            "在真实终端中运行，或设置 TERM=xterm-256color",
        ));
    }

    // 3. 输出模式探测。
    match detect_terminal_mode() {
        Ok((mode, reason)) => checks.push(Check::ok("输出模式", format!("{mode}（{reason}）"))),
        Err(error) => checks.push(Check::fail(
            "输出模式",
            error.to_string(),
            format!("设置合法的 RGPUI_TUI_MODE：{VALID_MODES}"),
        )),
    }

    // 4. 字符格物理尺寸。
    match std::env::var("RGPUI_TUI_CELL") {
        Ok(spec) if !spec.trim().is_empty() => match parse_cell(spec.trim()) {
            Some((w, h)) => checks.push(Check::ok("字符格尺寸", format!("RGPUI_TUI_CELL={w}x{h}"))),
            None => checks.push(Check::fail(
                "字符格尺寸",
                format!("RGPUI_TUI_CELL={spec} 无效"),
                "格式 WxH，W 1..=64、H 2..=128，如 10x20",
            )),
        },
        _ => checks.push(Check::ok(
            "字符格尺寸",
            "未设置，默认 10×20（多数终端探测不到物理尺寸）",
        )),
    }

    // 5. 指定字体文件。
    match std::env::var("RGPUI_TUI_FONT") {
        Ok(path) if !path.trim().is_empty() => {
            if std::path::Path::new(&path).is_file() {
                checks.push(Check::ok("字体", path));
            } else {
                checks.push(Check::fail(
                    "字体",
                    format!("{path} 不存在"),
                    "检查 RGPUI_TUI_FONT 路径，或取消该变量使用系统等宽字体",
                ));
            }
        }
        _ => checks.push(Check::ok("字体", "未设置，使用系统等宽字体")),
    }

    checks
}

/// 把输出模式别名归一化为规范名；未知值返回 `None`。
fn normalize_mode(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "kitty" | "kgp" | "pixel" => Some("kitty"),
        "hybrid" => Some("hybrid"),
        "iterm2" | "iterm" | "osc1337" => Some("iterm2"),
        "sixel" | "six" => Some("sixel"),
        "text" | "chars" => Some("text"),
        "ansi" | "halfblock" => Some("ansi"),
        _ => None,
    }
}

/// 解析 `RGPUI_TUI_CELL`：`WxH`，W 1..=64、H 2..=128（与 rgpui-tui 的约束一致）。
fn parse_cell(spec: &str) -> Option<(usize, usize)> {
    let parts: Vec<&str> = spec.trim().split(['x', 'X']).collect();
    if parts.len() != 2 {
        return None;
    }
    let w = parts[0].parse::<usize>().ok()?;
    let h = parts[1].parse::<usize>().ok()?;
    ((1..=64).contains(&w) && (2..=128).contains(&h)).then_some((w, h))
}

/// 按与 `rgpui-tui` 相同的规则探测输出模式，返回（规范模式名, 原因）。
fn detect_terminal_mode() -> Result<(&'static str, String)> {
    if let Ok(raw) = std::env::var("RGPUI_TUI_MODE") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return normalize_mode(trimmed)
                .map(|mode| (mode, format!("由 RGPUI_TUI_MODE={trimmed} 显式指定")))
                .ok_or_else(|| {
                    anyhow::anyhow!("RGPUI_TUI_MODE={trimmed} 无效（可选：{VALID_MODES}）")
                });
        }
    }

    if env_present("TMUX") || env_present("STY") || env_present("WT_SESSION") {
        return Ok((
            "text",
            "检测到 TMUX / STY / WT_SESSION，强制真字符模式".to_string(),
        ));
    }

    let term = std::env::var("TERM").unwrap_or_default();
    let prog = std::env::var("TERM_PROGRAM").unwrap_or_default();

    let is_iterm2 = prog.eq_ignore_ascii_case("iTerm.app") || env_present("ITERM_SESSION_ID");
    if is_iterm2 {
        return if iterm2_supports_kgp() {
            Ok((
                "kitty",
                "iTerm2 版本 >= 3.6.9，使用 Kitty 图形协议".to_string(),
            ))
        } else {
            Ok((
                "iterm2",
                "iTerm2 版本 < 3.6.9 或未知，使用 OSC 1337 内联 PNG".to_string(),
            ))
        };
    }

    let kitty = term.contains("kitty")
        || matches!(prog.as_str(), "kitty" | "WezTerm" | "Ghostty" | "Konsole")
        || env_present("KITTY_WINDOW_ID")
        || env_present("WEZTERM_PANE")
        || env_present("GHOSTTY_RESOURCES_DIR")
        || env_present("KONSOLE_VERSION");
    if kitty {
        return Ok(("kitty", format!("检测到 Kitty 兼容终端（TERM={term}）")));
    }

    let sixel = term.contains("sixel")
        || matches!(
            prog.as_str(),
            "mlterm" | "foot" | "contour" | "Contour" | "ctx"
        )
        || env_present("SIXEL")
        || env_present("MLTERM_VERSION");
    if sixel {
        return Ok(("sixel", format!("检测到 Sixel 终端（TERM={term}）")));
    }

    let term_display = if term.is_empty() {
        "未设置"
    } else {
        term.as_str()
    };
    Ok((
        "text",
        format!("未识别图形协议（TERM={term_display}），回退真字符模式"),
    ))
}

/// 环境变量是否存在且非空。
fn env_present(key: &str) -> bool {
    std::env::var_os(key).is_some_and(|v| !v.is_empty())
}

/// `TERM_PROGRAM_VERSION` 是否 >= 3.6.9（iTerm2 支持 KGP 的起始版本）。
fn iterm2_supports_kgp() -> bool {
    let version = std::env::var("TERM_PROGRAM_VERSION").unwrap_or_default();
    let mut parts = version.split('.');
    let number = |part: Option<&str>| {
        part.and_then(|s| {
            let digits: String = s.chars().take_while(char::is_ascii_digit).collect();
            digits.parse::<u32>().ok()
        })
        .unwrap_or(0)
    };
    let major = number(parts.next());
    let minor = number(parts.next());
    let patch = number(parts.next());
    (major, minor, patch) >= (3, 6, 9)
}

#[cfg(test)]
mod tests {
    use super::{
        EXAMPLES, normalize_mode, parse_cell, resolved_features, target_args, target_dir_env,
    };
    use crate::platform::BuildOpts;

    /// `--features` / `--bin` / `--release` 等参数必须真正转发给 cargo。
    #[test]
    fn target_args_forwards_features_and_bin() {
        let opts = BuildOpts {
            release: true,
            bin: Some("rumark".into()),
            features: Some("tui".into()),
            ..Default::default()
        };
        assert_eq!(
            target_args(&opts),
            vec!["--release", "--bin", "rumark", "--features", "tui"]
        );
    }

    /// 任意 cargo profile 优先于 release，并完整转发给 TUI cargo 命令。
    #[test]
    fn target_args_forwards_profile() {
        let opts = BuildOpts {
            release: true,
            profile: Some("bench-dev".into()),
            ..Default::default()
        };
        assert_eq!(target_args(&opts), vec!["--profile", "bench-dev"]);
    }

    /// TUI 工程自动启用 tui feature，保留用户 features 且避免重复追加。
    #[test]
    fn tui_feature_is_added_without_dropping_requested_features() {
        assert_eq!(resolved_features(None, true).as_deref(), Some("tui"));
        assert_eq!(
            resolved_features(Some("export-pdf,custom"), true).as_deref(),
            Some("export-pdf,custom,tui")
        );
        assert_eq!(
            resolved_features(Some("custom,tui"), true).as_deref(),
            Some("custom,tui")
        );
        assert_eq!(
            resolved_features(Some("custom"), false).as_deref(),
            Some("custom")
        );
    }

    /// `--no-default-features` 必须透传，纯 TUI 构建靠它裁掉 GUI 依赖。
    #[test]
    fn target_args_forwards_no_default_features() {
        let opts = BuildOpts {
            no_default_features: true,
            features: Some("tui".into()),
            ..Default::default()
        };
        assert_eq!(
            target_args(&opts),
            vec!["--no-default-features", "--features", "tui"]
        );
    }

    /// TUI 运行入口显式屏蔽默认 GUI feature，并保留用户指定的 feature。
    #[test]
    fn enabling_tui_feature_removes_gui_defaults_and_keeps_custom_features() {
        let mut opts = BuildOpts {
            features: Some("custom".into()),
            ..Default::default()
        };
        crate::platforms::enable_tui_feature(&mut opts);
        assert!(opts.no_default_features);
        assert_eq!(opts.features.as_deref(), Some("custom,tui"));
        let args = target_args(&opts);
        assert!(args.iter().any(|arg| arg == "--no-default-features"));
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "--features" && pair[1] == "custom,tui")
        );
    }

    /// TUI 默认使用独立 target 目录，显式参数与外部环境变量优先。
    #[test]
    fn target_dir_defaults_to_isolated_directory() {
        assert_eq!(target_dir_env(None, None), "target/tui");
        assert_eq!(target_dir_env(Some("  "), Some(" ".into())), "target/tui");
        assert_eq!(target_dir_env(None, Some("target".into())), "target");
        assert_eq!(
            target_dir_env(Some("target/shared"), Some("target".into())),
            "target/shared"
        );
    }

    /// 模式别名归一到规范名，未知值返回 None。
    #[test]
    fn normalizes_mode_aliases() {
        assert_eq!(normalize_mode("kgp"), Some("kitty"));
        assert_eq!(normalize_mode("HYBRID"), Some("hybrid"));
        assert_eq!(normalize_mode("osc1337"), Some("iterm2"));
        assert_eq!(normalize_mode("six"), Some("sixel"));
        assert_eq!(normalize_mode("chars"), Some("text"));
        assert_eq!(normalize_mode("halfblock"), Some("ansi"));
        assert_eq!(normalize_mode("nope"), None);
    }

    /// 字符格解析遵守 rgpui-tui 的尺寸边界。
    #[test]
    fn parses_cell_spec() {
        assert_eq!(parse_cell("10x20"), Some((10, 20)));
        assert_eq!(parse_cell("8X16"), Some((8, 16)));
        assert_eq!(parse_cell("0x20"), None);
        assert_eq!(parse_cell("65x20"), None);
        assert_eq!(parse_cell("10x129"), None);
        assert_eq!(parse_cell("10"), None);
        assert_eq!(parse_cell("axb"), None);
    }

    /// 示例名不重复，方便 `examples` 列表与错误提示。
    #[test]
    fn example_names_are_unique() {
        let mut names: Vec<&str> = EXAMPLES.iter().map(|(n, _)| *n).collect();
        let total = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), total);
    }
}
