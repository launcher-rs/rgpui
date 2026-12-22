//! `rgpui scene`：无头场景自检（PNG / 元素树 / 输入脚本 / 时间线）的统一入口。
//!
//! 场景注册表由**应用自己**提供（`SceneRegistry` + `cli_main`），所以这里只做命令入口：
//! 把参数原样转发给场景工具 bin。这样 CLI 不必依赖 `rgpui` / `rgpui-wgpu` 这套图形栈，
//! 应用也不必反过来依赖 CLI 的热更新依赖（方向见 `crates/rgpui-tooling/README.md`）。
//!
//! ```text
//! rgpui scene [--exe <path> | --package <pkg> --bin <bin>] [--] [--scene <name>] ...
//!
//! # 仓库内自带 demo（默认 target）：
//! rgpui scene --list
//! rgpui scene --scene hello --snap out.png --tree out.json
//!
//! # 转发到应用自己的 scene bin：
//! rgpui scene --package my-app --bin scene_tool -- --scene form --tree out.json
//! rgpui scene --exe ./target/debug/scene_tool -- --list
//! ```

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;

use anyhow::{Context, Result};

use crate::config;
use crate::output::{LogLevel, Output, plain};

/// 主 CLI 的 `rgpui scene` 子命令把原样参数透传进来（`scene` 本身已被 clap 吃掉）。
pub fn run(args: Vec<String>) -> Result<()> {
    let forward = Forward::parse(args)?;
    if forward.help {
        print_help();
        return Ok(());
    }
    // 行式入口沿用历史行为：子进程失败时透传其退出码，脚本/CI 才能正确判断自检结果。
    match execute(&forward, &plain())? {
        Some(code) => std::process::exit(code),
        None => Ok(()),
    }
}

/// TUI 控制台入口：与 [`run`] 共用参数解析与执行内核，输出走 [`Output`]，
/// 失败以错误返回（带子进程退出码）而不是终止进程——面板后台线程不能把控制台带走。
pub fn run_with(args: Vec<String>, out: &Arc<dyn Output>) -> Result<()> {
    let forward = Forward::parse(args)?;
    if forward.help {
        for line in HELP.lines() {
            out.log("", LogLevel::Info, line);
        }
        return Ok(());
    }
    match execute(&forward, out)? {
        Some(code) => anyhow::bail!("场景工具退出码 {code}"),
        None => Ok(()),
    }
}

/// 执行一次转发：成功返回 `Ok(None)`，子进程失败返回其退出码 `Ok(Some(code))`。
///
/// 行式输出直接继承终端；TUI（`out.capture_child()`）把子进程 stdout/stderr 按行
/// 转发进日志区，避免子进程输出冲毁整屏。
fn execute(forward: &Forward, out: &Arc<dyn Output>) -> Result<Option<i32>> {
    let (cfg, _) = config::load(Path::new("."))?;
    let bin_path = forward
        .exe
        .clone()
        .or_else(|| cfg.scene_bin_path().map(str::to_owned));

    let (mut command, label) = match bin_path {
        Some(exe) => {
            let label = exe.clone();
            let mut cmd = Command::new(&exe);
            cmd.args(&forward.passthrough);
            (cmd, label)
        }
        None => {
            let package = forward
                .package
                .as_deref()
                .unwrap_or_else(|| cfg.scene_package());
            let bin = forward.bin.as_deref().unwrap_or_else(|| cfg.scene_bin());
            let label = format!("cargo run -p {package} --bin {bin}");
            let mut cmd = Command::new("cargo");
            cmd.arg("run")
                .arg("-q")
                .arg("--package")
                .arg(package)
                .arg("--bin")
                .arg(bin);
            // 没有透传参数时不要加 `--`；tooling 的 cli_main 会把无参数当成
            // 「单场景自动运行 / 多场景报错」，由它自己给出更贴切的提示。
            if !forward.passthrough.is_empty() {
                cmd.arg("--").args(&forward.passthrough);
            }
            (cmd, label)
        }
    };

    // 场景工具常在无头/CI 下运行，不让它继承 stdin（否则可能卡在交互提示上）。
    command.stdin(Stdio::null());
    let status = if out.capture_child() {
        crate::output::run_command(&mut command, out)
            .with_context(|| format!("启动场景工具失败：{label}"))?
    } else {
        command
            .status()
            .with_context(|| format!("启动场景工具失败：{label}"))?
    };
    if status.success() {
        Ok(None)
    } else {
        Ok(Some(status.code().unwrap_or(1)))
    }
}

/// CLI 自己消费的参数 + 要原样透传的参数。
#[derive(Debug, Default, PartialEq, Eq)]
struct Forward {
    help: bool,
    exe: Option<String>,
    package: Option<String>,
    bin: Option<String>,
    passthrough: Vec<String>,
}

impl Forward {
    fn parse(args: Vec<String>) -> Result<Self> {
        let mut out = Self::default();
        let mut it = args.into_iter();
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "--help" | "-h" => out.help = true,
                "--exe" | "-e" => out.exe = Some(take_value(&mut it, "--exe")?),
                "--package" | "-p" => out.package = Some(take_value(&mut it, "--package")?),
                "--bin" | "-b" => out.bin = Some(take_value(&mut it, "--bin")?),
                "--" => {
                    out.passthrough.extend(it);
                    break;
                }
                other => out.passthrough.push(other.to_owned()),
            }
        }
        Ok(out)
    }
}

fn take_value(it: &mut impl Iterator<Item = String>, flag: &str) -> Result<String> {
    it.next().with_context(|| format!("{flag} 缺少参数"))
}

/// `rgpui scene` 帮助文案：行式入口直接打印，TUI 面板里按行写入日志区。
const HELP: &str = "\
用法: rgpui scene [转发选项] [--] [场景工具参数]

rgpui 统一入口，把参数转发给「场景工具」做具名场景的无头自检：
PNG 截图、元素树/a11y 树 JSON、输入脚本、虚拟时钟时间线。

转发选项（由本命令消费）：
  --exe, -e <path>        直接执行指定可执行文件
  --package, -p <pkg>     cargo 包名（默认 rgpui-tooling）
  --bin, -b <bin>         cargo bin 名（默认 scene_tool_demo）
  --                      之后的参数全部原样透传（含 --help）

场景工具参数（原样透传）：
  --scene <name>   选择具名场景（注册表只有一个场景时可省略）
  --snap <path>    渲染 PNG 到指定路径
  --tree <path>    导出元素树 + a11y 树 JSON
  --script <path>  注入 JSON 输入脚本
  --trace <path>   写出虚拟时钟时间锚点 JSONL
  --width <px>     逻辑窗口宽度，默认 800
  --height <px>    逻辑窗口高度，默认 600
  --at <seconds>   截图前推进调度器时间，默认 0
  --list           列出全部场景

示例:
  rgpui scene --list
  rgpui scene --scene hello --snap out.png --tree out.json
  rgpui scene --package my-app --bin scene_tool -- --scene form --tree out.json";

/// 打印帮助（复制 [`HELP`]，保持行式输出与历史一致）。
fn print_help() {
    println!("{HELP}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn forwards_unknown_flags_verbatim() {
        let forward = Forward::parse(args(&["--scene", "hello", "--snap", "out.png", "--list"]))
            .expect("参数应合法");
        assert_eq!(
            forward.passthrough,
            args(&["--scene", "hello", "--snap", "out.png", "--list"])
        );
        assert!(forward.exe.is_none());
    }

    #[test]
    fn consumes_cli_flags_and_separator() {
        let forward = Forward::parse(args(&[
            "--exe",
            "scene_tool",
            "--package",
            "my-app",
            "--bin",
            "scene_tool",
            "--",
            "--help",
        ]))
        .expect("参数应合法");
        assert_eq!(forward.exe.as_deref(), Some("scene_tool"));
        assert_eq!(forward.package.as_deref(), Some("my-app"));
        assert_eq!(forward.bin.as_deref(), Some("scene_tool"));
        assert_eq!(forward.passthrough, args(&["--help"]));
    }

    #[test]
    fn help_flag_is_consumed() {
        let forward = Forward::parse(args(&["--help"])).expect("参数应合法");
        assert!(forward.help);
        assert!(forward.passthrough.is_empty());
    }

    #[test]
    fn missing_value_is_rejected() {
        assert!(Forward::parse(args(&["--exe"])).is_err());
        assert!(Forward::parse(args(&["--package"])).is_err());
        assert!(Forward::parse(args(&["--bin"])).is_err());
    }

    /// TUI 入口：`--help` 不启动子进程，帮助文案按行写入日志（面板里可滚动查看）。
    #[test]
    fn run_with_logs_help_lines() {
        let (tx, rx) = std::sync::mpsc::channel();
        let out: std::sync::Arc<dyn Output> =
            std::sync::Arc::new(crate::output::ChannelOutput::new(tx));
        run_with(args(&["--help"]), &out).expect("帮助不应报错");
        let texts: Vec<String> = rx
            .try_iter()
            .filter_map(|event| match event {
                crate::output::DevEvent::Log { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|line| line.contains("用法: rgpui scene")),
            "帮助首行应进入日志：{texts:?}"
        );
        assert!(
            texts.iter().any(|line| line.contains("--scene <name>")),
            "场景参数说明应进入日志：{texts:?}"
        );
    }

    /// TUI 入口：失败不终止进程，而是返回带退出码的错误；子进程输出按行进日志。
    #[cfg(windows)]
    fn failing_and_echoing_args() -> (Vec<String>, Vec<String>) {
        (
            args(&["--exe", "cmd", "/C", "exit 3"]),
            args(&["--exe", "cmd", "/C", "echo alpha&& echo beta 1>&2"]),
        )
    }

    /// 非 Windows 的等价命令（sh）。
    #[cfg(not(windows))]
    fn failing_and_echoing_args() -> (Vec<String>, Vec<String>) {
        (
            args(&["--exe", "sh", "-c", "exit 3"]),
            args(&["--exe", "sh", "-c", "echo alpha; echo beta 1>&2"]),
        )
    }

    #[test]
    fn run_with_reports_exit_code_as_error() {
        let (failing, _) = failing_and_echoing_args();
        let (tx, _rx) = std::sync::mpsc::channel();
        let out: std::sync::Arc<dyn Output> =
            std::sync::Arc::new(crate::output::ChannelOutput::new(tx));
        let error = run_with(failing, &out).expect_err("非零退出码应返回错误");
        assert!(
            format!("{error:#}").contains('3'),
            "错误应带退出码：{error:#}"
        );
    }

    #[test]
    fn run_with_captures_child_output_line_by_line() {
        let (_, echoing) = failing_and_echoing_args();
        let (tx, rx) = std::sync::mpsc::channel();
        let out: std::sync::Arc<dyn Output> =
            std::sync::Arc::new(crate::output::ChannelOutput::new(tx));
        run_with(echoing, &out).expect("echo 命令应成功");
        let lines: Vec<String> = rx
            .try_iter()
            .filter_map(|event| match event {
                crate::output::DevEvent::Output(line) => Some(line),
                _ => None,
            })
            .collect();
        assert!(
            lines.iter().any(|line| line.trim() == "alpha"),
            "stdout 应转发：{lines:?}"
        );
        assert!(
            lines.iter().any(|line| line.trim() == "beta"),
            "stderr 应转发：{lines:?}"
        );
    }
}
