//! clap 命令树：顶层公共命令 + 从平台注册表动态生成的 `<platform>` 子命令。

use clap::{Arg, ArgAction, ArgMatches, Command};

use crate::platform::{BuildOpts, Platform};

/// 构建完整命令树。平台子命令由注册表生成，新增平台无需改这里。
pub fn build(platforms: &[Box<dyn Platform>]) -> Command {
    let mut cmd = Command::new("rgpui")
        .version(env!("CARGO_PKG_VERSION"))
        .about("rgpui 统一开发 CLI：多平台构建/部署 + 热更新")
        .long_about(
            "一站式工具：\n  \
              · 公共命令：doctor（全平台环境检查）/ new / config\n  \
              · 平台命令：android / ios / windows / linux / macos（doctor / build / run 等）\n  \
              · 热更新：dev serve / patch / symbols ...\n  \
              · 无头自检：scene（转发到应用的场景工具，出 PNG / 元素树 / 时间线）",
        )
        .subcommand(
            Command::new("doctor").about("检查所有平台的环境").arg(
                Arg::new("platform")
                    .value_name("PLATFORM")
                    .help("只检查指定平台（默认全部）"),
            ),
        )
        .subcommand(
            Command::new("new")
                .about("创建新的 rgpui 项目")
                .arg(Arg::new("name").required(true).help("项目名（kebab-case）"))
                .arg(
                    Arg::new("package-prefix")
                        .long("package-prefix")
                        .value_name("P")
                        .help("包名前缀"),
                )
                .arg(
                    Arg::new("branch")
                        .long("branch")
                        .value_name("B")
                        .help("rgpui git 分支"),
                ),
        )
        .subcommand(
            Command::new("config")
                .about("配置管理")
                .subcommand_required(true)
                .subcommand(Command::new("show").about("显示生效配置"))
                .subcommand(Command::new("init").about("生成默认 rgpui.toml")),
        )
        // 热更新：dev 子命令原样透传给 dev::run
        .subcommand(
            Command::new("dev")
                .about("桌面热更新（自建 devserver，替代 dx）")
                .arg(
                    Arg::new("args")
                        .help("dev 子命令及参数，如 `serve --bin app --port 9913`")
                        .trailing_var_arg(true)
                        .allow_hyphen_values(true)
                        .num_args(0..)
                        .action(ArgAction::Append),
                ),
        )
        // 无头自检：scene 子命令原样透传给场景工具（默认 rgpui-tooling 的 demo）
        .subcommand(
            Command::new("scene")
                .about("无头场景自检（转发到应用的 scene bin）")
                // --help 由 scene::run 自己处理，显示完整参数（含场景工具参数）
                .disable_help_flag(true)
                .long_about(
                    "把参数转发给场景工具，出 PNG / 元素树 / 时间线。\n\
                     默认 cargo run -p rgpui-tooling --bin scene_tool_demo；\n\
                     用 --exe 或 rgpui.toml 的 [scene] 段指向应用自己的场景工具。\n\
                     用 `rgpui scene --help` 查看完整参数。",
                )
                .arg(
                    Arg::new("args")
                        .help("转发选项与场景工具参数，如 `--scene form --tree out.json`")
                        .trailing_var_arg(true)
                        .allow_hyphen_values(true)
                        .num_args(0..)
                        .action(ArgAction::Append),
                ),
        );

    for platform in platforms {
        let mut sub = Command::new(platform.name())
            .about(platform.about())
            .subcommand(Command::new("doctor").about(format!("检查 {} 平台环境", platform.name())))
            .subcommand(build_command("build", platform.name()))
            .subcommand(build_command("run", platform.name()));

        for extra in platform.extra_commands() {
            sub = sub.subcommand(extra);
        }
        cmd = cmd.subcommand(sub);
    }

    cmd
}

/// build / run 共用的参数（release / target / bin / no-strip）。
fn build_command(name: &'static str, platform: &str) -> Command {
    Command::new(name)
        .about(format!("{name}（{platform} 平台）"))
        .arg(
            Arg::new("release")
                .long("release")
                .help("release 模式")
                .action(ArgAction::SetTrue),
        )
        .arg(
            Arg::new("target")
                .long("target")
                .value_name("T")
                .help("目标 triple / ABI"),
        )
        .arg(
            Arg::new("bin")
                .long("bin")
                .value_name("BIN")
                .help("指定 bin"),
        )
        .arg(
            Arg::new("no-strip")
                .long("no-strip")
                .help("跳过 strip（Android）")
                .action(ArgAction::SetTrue),
        )
}

fn opts_from(matches: &ArgMatches) -> BuildOpts {
    BuildOpts {
        release: matches.get_flag("release"),
        target: matches.get_one::<String>("target").cloned(),
        bin: matches.get_one::<String>("bin").cloned(),
        no_strip: matches.get_flag("no-strip"),
    }
}

/// 分发解析后的命令。
pub fn dispatch(matches: &ArgMatches, platforms: &[Box<dyn Platform>]) -> anyhow::Result<()> {
    match matches.subcommand() {
        Some(("doctor", m)) => {
            let only = m.get_one::<String>("platform").map(String::as_str);
            crate::render::doctor_all(platforms, only)
        }
        Some(("new", m)) => {
            let name = m.get_one::<String>("name").expect("required");
            let (mut cfg, _) = crate::config::load(std::path::Path::new("."))?;
            if let Some(p) = m.get_one::<String>("package-prefix") {
                cfg.project.package_prefix = Some(p.clone());
            }
            if let Some(b) = m.get_one::<String>("branch") {
                cfg.project.branch = Some(b.clone());
            }
            crate::new::run(name, &cfg)
        }
        Some(("config", m)) => match m.subcommand() {
            Some(("show", _)) => {
                let (cfg, sources) = crate::config::load(std::path::Path::new("."))?;
                cfg.print_effective(&sources);
                Ok(())
            }
            Some(("init", _)) => {
                let path = std::path::Path::new(crate::config::PROJECT_CONFIG_FILE);
                if path.exists() {
                    anyhow::bail!("{} 已存在，拒绝覆盖", crate::config::PROJECT_CONFIG_FILE);
                }
                std::fs::write(path, crate::config::default_config_toml())?;
                println!("已生成 {}", crate::config::PROJECT_CONFIG_FILE);
                Ok(())
            }
            _ => unreachable!("subcommand_required"),
        },
        Some(("dev", m)) => {
            let args: Vec<String> = m
                .get_many::<String>("args")
                .map(|v| v.cloned().collect())
                .unwrap_or_default();
            crate::dev::run(args)
        }
        Some(("scene", m)) => {
            let args: Vec<String> = m
                .get_many::<String>("args")
                .map(|v| v.cloned().collect())
                .unwrap_or_default();
            crate::scene::run(args)
        }
        Some((platform_name, m)) => {
            let platform = platforms
                .iter()
                .find(|p| p.name() == platform_name)
                .ok_or_else(|| anyhow::anyhow!("未知平台 {platform_name}"))?;
            match m.subcommand() {
                Some(("doctor", _)) => crate::render::doctor_one(platform.as_ref()),
                Some(("build", sub)) => platform.build(&opts_from(sub)),
                Some(("run", sub)) => platform.run(&opts_from(sub)),
                Some((extra, sub)) => platform.handle_extra(extra, sub),
                None => {
                    crate::render::doctor_one(platform.as_ref())?;
                    Ok(())
                }
            }
        }
        None => {
            build(platforms).print_help()?;
            Ok(())
        }
    }
}
