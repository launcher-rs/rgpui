//! `rgpui`：统一开发 CLI —— 多平台（Android/iOS/Windows/Linux/macOS）构建部署 + 热更新。
//!
//! 平台通过 [`platform::Platform`] trait 接入，注册表在 [`platforms::registry`]；
//! 新增平台 = 加一个模块 + 注册一行。命令树由 [`cli`] 用 clap builder 动态生成。

mod adb;
mod android;
mod assets;
mod build;
mod cli;
mod config;
mod dev;
mod doctor;
mod doctor_spec;
mod install;
mod keystore;
mod new;
mod output;
mod platform;
mod platforms;
mod proc;
mod render;
mod run;
mod scene;
mod tui;

fn main() -> anyhow::Result<()> {
    let platforms = platforms::registry();
    let mut cmd = cli::build(&platforms);
    // 入口规则：无参数 + 交互终端 → TUI 控制台；带参数 → 行式 CLI；
    // 无参数但非终端（管道 / CI / agent）→ 打印帮助，绝不起全屏界面。
    if std::env::args_os().len() == 1 {
        use std::io::IsTerminal as _;
        if tui::bare_invocation_enters_console(
            std::io::stdin().is_terminal(),
            std::io::stdout().is_terminal(),
        ) {
            return tui::run();
        }
        cmd.print_help()?;
        return Ok(());
    }
    let matches = cmd.get_matches();
    cli::dispatch(&matches, &platforms)
}
