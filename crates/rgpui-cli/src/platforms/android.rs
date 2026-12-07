//! Android 平台：复用现有 doctor / build / install / run / android init|sync。

use anyhow::{Context, Result};
use clap::{Arg, ArgMatches, Command};

use crate::config::Config;
use crate::platform::{BuildOpts, Check, Platform};

pub struct Android;

impl Platform for Android {
    fn name(&self) -> &'static str {
        "android"
    }

    fn about(&self) -> &'static str {
        "Android 平台（NDK/SDK、APK 构建与设备部署）"
    }

    fn doctor(&self) -> Result<Vec<Check>> {
        crate::doctor::checks()
    }

    fn build(&self, opts: &BuildOpts) -> Result<()> {
        let cfg = load_cfg(Some(opts))?;
        crate::build::run(opts.release, &cfg)
    }

    fn run(&self, opts: &BuildOpts) -> Result<()> {
        let cfg = load_cfg(Some(opts))?;
        crate::run::run(opts.release, &cfg)
    }

    fn extra_commands(&self) -> Vec<Command> {
        vec![
            Command::new("install")
                .about("构建 + 安装 APK 到设备")
                .arg(
                    Arg::new("release")
                        .long("release")
                        .help("构建 release 版本")
                        .action(clap::ArgAction::SetTrue),
                )
                .arg(
                    Arg::new("abi")
                        .long("abi")
                        .value_name("ABI")
                        .help("目标 ABI"),
                ),
            Command::new("init")
                .about("给已有项目补齐 Android 目标目录")
                .arg(
                    Arg::new("force")
                        .long("force")
                        .help("覆盖框架管理文件")
                        .action(clap::ArgAction::SetTrue),
                ),
            Command::new("sync")
                .about("同步框架胶水 Java 文件")
                .arg(
                    Arg::new("dry-run")
                        .long("dry-run")
                        .help("只预览")
                        .action(clap::ArgAction::SetTrue),
                )
                .arg(
                    Arg::new("migrate-package")
                        .long("migrate-package")
                        .help("迁移旧胶水包名")
                        .action(clap::ArgAction::SetTrue),
                )
                .arg(
                    Arg::new("fix-manifest")
                        .long("fix-manifest")
                        .help("补齐 Manifest 组件")
                        .action(clap::ArgAction::SetTrue),
                ),
        ]
    }

    fn handle_extra(&self, name: &str, matches: &ArgMatches) -> Result<()> {
        let (cfg, _) = crate::config::load(std::path::Path::new("."))?;
        match name {
            "install" => {
                let release = matches.get_flag("release");
                if let Some(abi) = matches.get_one::<String>("abi") {
                    let mut cfg = cfg;
                    cfg.android.abis = Some(vec![abi.clone()]);
                    return crate::install::run(release);
                }
                crate::install::run(release)
            }
            "init" => crate::android::init(&cfg, matches.get_flag("force")),
            "sync" => crate::android::sync(
                matches.get_flag("dry-run"),
                matches.get_flag("migrate-package"),
                matches.get_flag("fix-manifest"),
            ),
            other => anyhow::bail!("android 不认识子命令 {other}"),
        }
    }
}

/// 把通用 BuildOpts 映射到 Android 配置（abi / strip）。
fn load_cfg(opts: Option<&BuildOpts>) -> Result<Config> {
    let (mut cfg, _) = crate::config::load(std::path::Path::new("."))
        .context("当前目录找不到 rgpui.toml 或 Cargo.toml")?;
    if let Some(o) = opts {
        if let Some(target) = &o.target {
            cfg.android.abis = Some(vec![target.clone()]);
        }
        if o.no_strip {
            cfg.android.strip = Some(false);
        }
    }
    Ok(cfg)
}
