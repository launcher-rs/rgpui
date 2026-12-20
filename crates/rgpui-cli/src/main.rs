//! `rgpui`：统一开发 CLI —— 多平台（Android/iOS/Windows/Linux/macOS）构建部署 + 热更新。
//!
//! 平台通过 [`platform::Platform`] trait 接入，注册表在 [`platforms::registry`]；
//! 新增平台 = 加一个模块 + 注册一行。命令树由 [`cli`] 用 clap builder 动态生成。

mod adb;
mod android;
mod build;
mod cli;
mod config;
mod dev;
mod doctor;
mod doctor_spec;
mod install;
mod keystore;
mod new;
mod platform;
mod platforms;
mod proc;
mod render;
mod run;
mod scene;

fn main() -> anyhow::Result<()> {
    let platforms = platforms::registry();
    let cmd = cli::build(&platforms);
    let matches = cmd.get_matches();
    cli::dispatch(&matches, &platforms)
}
