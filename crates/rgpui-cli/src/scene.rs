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

use anyhow::{Context, Result};

use crate::config;

/// 主 CLI 的 `rgpui scene` 子命令把原样参数透传进来（`scene` 本身已被 clap 吃掉）。
pub fn run(args: Vec<String>) -> Result<()> {
    let forward = Forward::parse(args)?;
    if forward.help {
        print_help();
        return Ok(());
    }

    let (cfg, _) = config::load(Path::new("."))?;
    let bin_path = forward.exe.or_else(|| cfg.scene_bin_path().map(str::to_owned));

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
    let status = command
        .status()
        .with_context(|| format!("启动场景工具失败：{label}"))?;
    if !status.success() {
        // 透传子进程的退出码，脚本/CI 才能正确判断自检是否失败。
        std::process::exit(status.code().unwrap_or(1));
    }
    Ok(())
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
    it.next()
        .with_context(|| format!("{flag} 缺少参数"))
}

fn print_help() {
    println!(
        "\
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
  rgpui scene --package my-app --bin scene_tool -- --scene form --tree out.json"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn forwards_unknown_flags_verbatim() {
        let forward = Forward::parse(args(&[
            "--scene",
            "hello",
            "--snap",
            "out.png",
            "--list",
        ]))
        .expect("参数应合法");
        assert_eq!(forward.passthrough, args(&["--scene", "hello", "--snap", "out.png", "--list"]));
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
}
