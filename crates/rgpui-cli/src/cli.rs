//! clap 命令树：顶层公共命令 + 从平台注册表动态生成的 `<platform>` 子命令。

use clap::{Arg, ArgAction, ArgMatches, Command};

use crate::platform::{BuildOpts, Platform};

/// 构建完整命令树。平台子命令由注册表生成，新增平台无需改这里。
pub fn build(platforms: &[Box<dyn Platform>]) -> Command {
    let mut cmd = Command::new("rgpui")
        .bin_name("rgpui")
        .version(env!("CARGO_PKG_VERSION"))
        .about("rgpui 统一开发 CLI：多平台构建/部署 + 热更新")
        .long_about(
            "一站式工具：\n  \
              · 无参数 = 交互控制台（需要终端）；带参数 = 行式 CLI（脚本 / CI / agent）\n  \
              · 交互控制台：`rgpui tui` 显式进入；android dev 面板支持 r 热更新 / R 重启 / q 返回\n  \
              · 公共命令：doctor（全平台环境检查）/ new / config / assets pack|pak|zip|subset|ktx2|preview（图集/资源包/字体子集/KTX2 纹理/预览）\n  \
              · 平台命令：android / ios / windows / linux / macos / web；TUI 应用用 `tui dev|run|build`，`term` 作为兼容入口\n  \
              · 热更新：dev serve / patch / symbols ...\n  \
              · 无头自检：scene（转发到应用的场景工具，出 PNG / 元素树 / 时间线）",
        )
        // 交互控制台：无参数进入的同一入口，显式写成子命令便于发现与写进脚本/文档。
        .subcommand(tui_command(platforms))
        .subcommand(
            Command::new("doctor")
                .about("检查所有平台的环境")
                .arg(
                    Arg::new("platform")
                        .value_name("PLATFORM")
                        .help("只检查指定平台（默认全部）"),
                )
                .subcommand(
                    Command::new("plugin")
                        .about("校验第三方组件的平台声明是否自洽（元数据/文档/README/CI/cfg）")
                        .arg(
                            Arg::new("path")
                                .value_name("PATH")
                                .help("组件 crate 根目录（默认当前目录）"),
                        )
                        .arg(
                            Arg::new("strict")
                                .long("strict")
                                .help("有任一项未通过时返回非零退出码（CI 门禁用法；默认仅诊断，退出码恒为 0）")
                                .action(ArgAction::SetTrue),
                        ),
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
                    Arg::new("version")
                        .long("version")
                        .value_name("V")
                        .help("rgpui 发布版本号（默认与当前 CLI 同版本，从 crates.io 拉取）"),
                )
                .arg(
                    Arg::new("platform")
                        .long("platform")
                        .value_name("P")
                    .value_parser(["android", "desktop", "web", "tui"])
                    .default_value("android")
                    .help("生成哪个平台的工程骨架（默认 android，含 android/ 工程；其它平台只生成 Rust 工程）"),
                )
                .arg(
                    Arg::new("template")
                        .long("template")
                        .value_name("T")
                        .value_parser(["default", "game2d"])
                        .default_value("default")
                        .help("生成哪类工程骨架（default=常规 UI 应用；game2d=基于 rgpui-render 的 2D 小游戏骨架）"),
                ),
        )
        .subcommand(
            Command::new("config")
                .about("配置管理")
                .subcommand_required(true)
                .subcommand(Command::new("show").about("显示生效配置"))
                .subcommand(Command::new("init").about("生成默认 rgpui.toml")),
        )
        // 资产工具：与 atlas-pack 共用 PNG 图集打包核心
        .subcommand(crate::assets::command())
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

    localize(cmd)
}

/// TUI 命令组：无子命令进入交互控制台；带子命令时操作终端渲染后端。
fn tui_command(platforms: &[Box<dyn Platform>]) -> Command {
    let mut cmd = Command::new("tui")
        .about("进入交互控制台，或运行 / 热更新开发 TUI 应用")
        .long_about(
            "不带子命令时进入交互控制台。`rgpui tui dev` 启动 TUI 热更新开发服务；\n\
             `tui run` / `tui build` 分别普通运行与构建，命令参数与 `term` 平台一致。",
        )
        .subcommand(build_command("dev", "term").about("启动 TUI 热更新开发服务"))
        .subcommand(build_command("run", "term").about("运行 TUI 后端应用（cargo run）"))
        .subcommand(build_command("build", "term").about("构建 TUI 后端应用（cargo build）"))
        .subcommand(Command::new("doctor").about("检查终端渲染环境"));
    if let Some(term) = platforms.iter().find(|platform| platform.name() == "term") {
        for extra in term.extra_commands() {
            cmd = cmd.subcommand(extra);
        }
    }
    cmd
}

/// 将 clap 命令树的内置帮助文案本地化为中文。
///
/// clap 没有内置 i18n：`Usage:` / `Commands:` / `Arguments:` / `Options:`、
/// 内置 `-h/--help` / `-V/--version` 与 `help` 子命令的说明都是写死的英文。
/// 先 `build()` 让内置参数与 help 子树生成出来，再逐级改写文案与 help_template。
fn localize(mut cmd: Command) -> Command {
    cmd.build();
    localize_built(cmd)
}

fn localize_built(mut cmd: Command) -> Command {
    // 按 action 判定内置参数，避免误改业务自定义的同名参数（如 new --version <V>）。
    let help_ids: Vec<String> = cmd
        .get_arguments()
        .filter(|a| {
            matches!(
                a.get_action(),
                ArgAction::Help | ArgAction::HelpShort | ArgAction::HelpLong
            )
        })
        .map(|a| a.get_id().as_str().to_owned())
        .collect();
    if !cmd.is_disable_help_flag_set() {
        for id in help_ids {
            cmd = cmd.mut_arg(id, |a| {
                a.help("打印帮助信息（--help 查看完整说明）")
                    .long_help("打印帮助信息（-h 查看简要说明）")
            });
        }
    }
    let version_ids: Vec<String> = cmd
        .get_arguments()
        .filter(|a| matches!(a.get_action(), ArgAction::Version))
        .map(|a| a.get_id().as_str().to_owned())
        .collect();
    for id in version_ids {
        cmd = cmd.mut_arg(id, |a| a.help("显示版本号"));
    }

    // help 子命令的 about 与位置参数说明。
    if cmd.get_subcommands().any(|s| s.get_name() == "help") {
        cmd = cmd.mut_subcommand("help", |mut h| {
            h = h.about("打印本帮助或指定子命令的帮助");
            let sub_ids: Vec<String> = h
                .get_arguments()
                .filter(|a| matches!(a.get_action(), ArgAction::Append))
                .map(|a| a.get_id().as_str().to_owned())
                .collect();
            for id in sub_ids {
                h = h.mut_arg(id, |a| a.help("打印指定子命令的帮助信息"));
            }
            h
        });
    }

    // 不用 {all-args}（其区块标题写死英文），按实际存在的区块拼中文标题。
    let has_pos = cmd.get_positionals().next().is_some();
    let has_opts = cmd.get_arguments().any(|a| !a.is_positional());
    let has_subs = cmd.has_subcommands();
    let mut template = String::from("{before-help}{about-with-newline}\n用法：{usage}");
    if has_subs {
        template.push_str("\n\n命令：\n{subcommands}");
    }
    if has_pos {
        template.push_str("\n\n参数：\n{positionals}");
    }
    if has_opts {
        template.push_str("\n\n选项：\n{options}");
    }
    template.push_str("{after-help}");
    cmd = cmd.help_template(template);

    cmd.mut_subcommands(localize_built)
}

/// build / run 共用的参数（release / target / bin / no-strip）。
fn build_command(name: &'static str, platform: &str) -> Command {
    let mut cmd = Command::new(name).about(format!("{name}（{platform} 平台）"));
    if platform != "term" || name != "dev" {
        cmd = cmd.arg(
            Arg::new("release")
                .long("release")
                .help("release 模式")
                .action(ArgAction::SetTrue),
        );
    }
    cmd = cmd
        .arg(
            Arg::new("profile")
                .long("profile")
                .value_name("NAME")
                .help("cargo profile 名（如 dev / release / 自定义档）；优先于 --release"),
        )
        .arg(
            Arg::new("bin")
                .long("bin")
                .value_name("BIN")
                .help("指定 bin"),
        )
        .arg(
            Arg::new("features")
                .long("features")
                .value_name("FEAT")
                .help("cargo features，多个用逗号分隔（如 hot-reload）"),
        );

    if platform != "term" || name != "dev" {
        cmd = cmd.arg(
            Arg::new("target")
                .long("target")
                .value_name("T")
                .help("目标 triple / ABI"),
        );
    }

    if platform != "term" || name != "dev" {
        cmd = cmd.arg(
            Arg::new("no-default-features")
                .long("no-default-features")
                .help("禁用 cargo 默认 features")
                .action(ArgAction::SetTrue),
        );
    }

    // TUI 不是交叉编译目标，build/run 直接转发给 cargo，因此支持 --package / --example；
    // run 还支持把 TUI 环境变量做成命令行开关，避免用户手写一长串前缀。
    if platform == "term" {
        cmd = cmd
            .arg(
                Arg::new("package")
                    .long("package")
                    .value_name("PKG")
                    .help("指定 cargo 包（工作区多包，如 rgpui-tui）"),
            )
            .arg(
                Arg::new("target-dir")
                    .long("target-dir")
                    .value_name("DIR")
                    .help("cargo target 目录（默认 target/tui，避免覆盖桌面构建产物；传 target 复用默认目录）"),
            );
        if name != "dev" {
            cmd = cmd.arg(
                Arg::new("example")
                    .long("example")
                    .value_name("NAME")
                    .help("指定 cargo 示例名（如 showcase / hello）"),
            );
        }
        if name == "run" {
            cmd = cmd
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
                        .help("字符格物理像素，如 10x20（对应 RGPUI_TUI_CELL）"),
                )
                .arg(
                    Arg::new("alternate")
                        .long("alternate")
                        .help("进入备用屏（保留主屏回滚请勿开启）")
                        .action(ArgAction::SetTrue),
                )
                .arg(
                    Arg::new("font")
                        .long("font")
                        .value_name("PATH")
                        .help("指定 TTF 字体（对应 RGPUI_TUI_FONT）"),
                )
                .arg(
                    Arg::new("auto-quit-ms")
                        .long("auto-quit-ms")
                        .value_name("MS")
                        .value_parser(clap::value_parser!(u64))
                        .help("指定毫秒后自动退出（验收用，对应 RGPUI_TUI_AUTO_QUIT_MS）"),
                );
        }
    } else {
        cmd = cmd.arg(
            Arg::new("no-strip")
                .long("no-strip")
                .help("跳过 strip（Android）")
                .action(ArgAction::SetTrue),
        );
    }

    cmd
}

fn opts_from(matches: &ArgMatches) -> BuildOpts {
    let opt_str = |id: &str| matches.try_get_one::<String>(id).ok().flatten().cloned();
    BuildOpts {
        release: matches
            .try_get_one::<bool>("release")
            .ok()
            .flatten()
            .copied()
            .unwrap_or(false),
        target: opt_str("target"),
        bin: opt_str("bin"),
        package: opt_str("package"),
        example: opt_str("example"),
        features: opt_str("features"),
        no_default_features: matches
            .try_get_one::<bool>("no-default-features")
            .ok()
            .flatten()
            .copied()
            .unwrap_or(false),
        profile: opt_str("profile"),
        no_strip: matches
            .try_get_one::<bool>("no-strip")
            .ok()
            .flatten()
            .copied()
            .unwrap_or(false),
        tui: crate::platform::TuiOpts {
            mode: opt_str("mode"),
            cell: opt_str("cell"),
            alternate: matches
                .try_get_one::<bool>("alternate")
                .ok()
                .flatten()
                .copied()
                .unwrap_or(false),
            font: opt_str("font"),
            auto_quit_ms: matches
                .try_get_one::<u64>("auto-quit-ms")
                .ok()
                .flatten()
                .copied(),
            target_dir: opt_str("target-dir"),
        },
    }
}

/// 分发解析后的命令。
pub fn dispatch(matches: &ArgMatches, platforms: &[Box<dyn Platform>]) -> anyhow::Result<()> {
    match matches.subcommand() {
        Some(("doctor", m)) => match m.subcommand() {
            Some(("plugin", pm)) => {
                let path = pm
                    .get_one::<String>("path")
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(|| std::path::PathBuf::from("."));
                let strict = pm.get_flag("strict");
                crate::render::doctor_plugin(&path, strict)
            }
            _ => {
                let only = m.get_one::<String>("platform").map(String::as_str);
                crate::render::doctor_all(platforms, only)
            }
        },
        Some(("new", m)) => {
            let name = m.get_one::<String>("name").expect("required");
            let (mut cfg, _) = crate::config::load(std::path::Path::new("."))?;
            if let Some(p) = m.get_one::<String>("package-prefix") {
                cfg.project.package_prefix = Some(p.clone());
            }
            if let Some(v) = m.get_one::<String>("version") {
                cfg.project.version = Some(v.clone());
            }
            let kind = match m.get_one::<String>("platform").map(String::as_str) {
                Some("desktop") => crate::new::ProjectKind::Desktop,
                Some("web") => crate::new::ProjectKind::Web,
                Some("tui") => crate::new::ProjectKind::Tui,
                _ => crate::new::ProjectKind::Android,
            };
            let template = match m.get_one::<String>("template").map(String::as_str) {
                Some("game2d") => crate::new::TemplateKind::Game2d,
                _ => crate::new::TemplateKind::Default,
            };
            crate::new::run_with_template(name, &cfg, &crate::output::plain(), kind, template)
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
        Some(("assets", m)) => crate::assets::run(m),
        Some(("dev", m)) => {
            let args: Vec<String> = m
                .get_many::<String>("args")
                .map(|v| v.cloned().collect())
                .unwrap_or_default();
            crate::dev::run(args)
        }
        Some(("tui", m)) => match m.subcommand() {
            None => crate::tui::run(),
            Some(("run", sub)) => {
                let mut opts = opts_from(sub);
                if opts.package.is_none()
                    && opts.example.is_none()
                    && !crate::platforms::tui_feature_available()
                {
                    anyhow::bail!(
                        "当前 crate 未声明 `tui` feature；请在 Cargo.toml 中配置Tui后端后再运行 `rgpui tui run`，避免误启桌面版"
                    );
                }
                if opts.package.is_none() && opts.example.is_none() {
                    crate::platforms::enable_tui_feature(&mut opts);
                }
                let term = platforms
                    .iter()
                    .find(|platform| platform.name() == "term")
                    .ok_or_else(|| anyhow::anyhow!("TUI 后端平台未注册"))?;
                term.run(&opts)
            }
            Some(("dev", sub)) => {
                let opts = opts_from(sub);
                if !crate::platforms::tui_feature_available() {
                    anyhow::bail!("当前 crate 未声明 `tui` feature，无法构建 TUI 热更新版");
                }
                let setup = crate::dev::auto_configure_hot_reload(std::path::Path::new("."))?;
                for path in &setup.modified {
                    println!("已为 TUI 热更新配置：{}", path.display());
                }
                if let Some(notice) = setup.notices.first() {
                    anyhow::bail!("TUI 热更新入口未能自动接入：{notice}");
                }
                crate::dev::run(tui_dev_args(&opts))
            }
            Some(("build", sub)) => {
                let term = platforms
                    .iter()
                    .find(|platform| platform.name() == "term")
                    .ok_or_else(|| anyhow::anyhow!("TUI 后端平台未注册"))?;
                term.build(&opts_from(sub))
            }
            Some(("doctor", _)) => {
                let term = platforms
                    .iter()
                    .find(|platform| platform.name() == "term")
                    .ok_or_else(|| anyhow::anyhow!("TUI 后端平台未注册"))?;
                crate::render::doctor_one(term.as_ref())
            }
            Some((extra, sub)) => {
                let term = platforms
                    .iter()
                    .find(|platform| platform.name() == "term")
                    .ok_or_else(|| anyhow::anyhow!("TUI 后端平台未注册"))?;
                term.handle_extra(extra, sub)
            }
        },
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

/// 构造 `tui dev` 的热更新 serve 参数，并合并用户的 TUI 构建 feature。
fn tui_dev_args(opts: &BuildOpts) -> Vec<String> {
    let mut args = vec!["serve".to_string()];
    if let Some(package) = &opts.package {
        args.extend(["--package".to_string(), package.clone()]);
    }
    if let Some(bin) = &opts.bin {
        args.extend(["--bin".to_string(), bin.clone()]);
    }
    args.extend([
        "--profile".to_string(),
        opts.profile.clone().unwrap_or_else(|| "dev".to_string()),
    ]);
    let mut features = vec!["tui", "hot-reload"];
    if let Some(extra) = &opts.features {
        for feature in extra.split(',').map(str::trim).filter(|f| !f.is_empty()) {
            if !features.contains(&feature) {
                features.push(feature);
            }
        }
    }
    args.push("--features".into());
    args.push(features.join(","));
    if let Some(target_dir) = &opts.tui.target_dir {
        args.extend(["--target-dir".to_string(), target_dir.clone()]);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::{build, build_command, opts_from, tui_dev_args};
    use crate::platform::BuildOpts;

    /// 锁住 `--features` 到 BuildOpts 的透传：热更新 APK 依赖它把
    /// `hot-reload` 传给 cargo（CLI 之前不支持，导致无法构建可热补丁的包）。
    #[test]
    fn build_parses_features() {
        let cmd = build_command("build", "android");
        let matches = cmd.try_get_matches_from(["build", "--features", "hot-reload", "--no-strip"]);
        let matches = matches.expect("--features 是合法参数");
        let opts = opts_from(&matches);
        assert_eq!(opts.features.as_deref(), Some("hot-reload"));
        assert!(opts.no_strip);
    }

    #[test]
    fn build_parses_arbitrary_profile_name() {
        let cmd = build_command("build", "android");
        let matches = cmd
            .try_get_matches_from(["build", "--profile", "size"])
            .expect("--profile 是合法参数");
        let opts = opts_from(&matches);
        assert_eq!(opts.profile.as_deref(), Some("size"));
        assert!(!opts.release);
    }

    #[test]
    fn profile_flag_is_available_on_every_platform() {
        for platform in ["android", "windows", "linux", "macos", "web", "term"] {
            let cmd = build_command("build", platform);
            let matches = cmd
                .try_get_matches_from(["build", "--profile", "size"])
                .expect("所有平台都接受任意 cargo profile");
            assert_eq!(opts_from(&matches).profile.as_deref(), Some("size"));
        }
    }

    /// `rgpui tui` 保留控制台入口，同时 `tui dev` / `tui run` 成为Tui后端命令。
    #[test]
    fn tui_command_keeps_console_and_parses_app_commands() {
        let cmd = build(&[]);
        let console = cmd
            .clone()
            .try_get_matches_from(["rgpui", "tui"])
            .expect("无子命令的 tui 仍可进入控制台");
        let Some(("tui", tui)) = console.subcommand() else {
            panic!("应有 tui 命令");
        };
        assert!(tui.subcommand().is_none());

        let app = cmd
            .try_get_matches_from(["rgpui", "tui", "dev", "--profile", "dev", "--bin", "demo"])
            .expect("tui dev 应接受 profile 与 bin");
        let Some(("tui", tui)) = app.subcommand() else {
            panic!("应有 tui 命令");
        };
        let Some(("dev", dev)) = tui.subcommand() else {
            panic!("应有 tui dev 命令");
        };
        let opts = opts_from(dev);
        assert_eq!(opts.profile.as_deref(), Some("dev"));
        assert_eq!(opts.bin.as_deref(), Some("demo"));
    }

    /// TUI 热更新开发固定启用 tui + hot-reload，并默认使用 dev profile。
    #[test]
    fn tui_dev_uses_hot_reload_features_and_debug_profile() {
        let args = tui_dev_args(&BuildOpts {
            features: Some("custom,tui".into()),
            ..Default::default()
        });
        assert_eq!(args[0], "serve");
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "--profile" && pair[1] == "dev")
        );
        assert!(
            args.windows(2)
                .any(|pair| { pair[0] == "--features" && pair[1] == "tui,hot-reload,custom" })
        );
    }

    #[test]
    fn build_features_default_to_none() {
        let cmd = build_command("build", "android");
        let matches = cmd.try_get_matches_from(["build"]).expect("无参数也可解析");
        let opts = opts_from(&matches);
        assert_eq!(opts.features, None);
    }

    /// 锁住 `doctor plugin --strict`：CI 门禁依赖这个 flag 让校验失败转成非零退出码。
    #[test]
    fn doctor_plugin_parses_strict_flag() {
        let cmd = build(&[]);
        let matches = cmd
            .try_get_matches_from(["rgpui", "doctor", "plugin", "--strict", "some/path"])
            .expect("--strict 是合法参数");
        let Some(("doctor", doctor_m)) = matches.subcommand() else {
            panic!("应有 doctor 子命令");
        };
        let Some(("plugin", pm)) = doctor_m.subcommand() else {
            panic!("应有 plugin 子命令");
        };
        assert!(pm.get_flag("strict"));
        assert_eq!(
            pm.get_one::<String>("path").map(String::as_str),
            Some("some/path")
        );
    }

    #[test]
    fn doctor_plugin_strict_defaults_to_false() {
        let cmd = build(&[]);
        let matches = cmd
            .try_get_matches_from(["rgpui", "doctor", "plugin"])
            .expect("无参数也可解析");
        let Some(("doctor", doctor_m)) = matches.subcommand() else {
            panic!("应有 doctor 子命令");
        };
        let Some(("plugin", pm)) = doctor_m.subcommand() else {
            panic!("应有 plugin 子命令");
        };
        assert!(!pm.get_flag("strict"));
    }

    /// `new` 默认使用发布版本，`--version` 可覆盖版本号；不再暴露 git/branch 选项。
    #[test]
    fn new_parses_release_version_and_has_no_git_branch_options() {
        let cmd = build(&[]);
        let matches = cmd
            .clone()
            .try_get_matches_from(["rgpui", "new", "demo", "--version", "1.8.6"])
            .expect("--version 是合法参数");
        let Some(("new", m)) = matches.subcommand() else {
            panic!("应有 new 子命令");
        };
        assert_eq!(
            m.get_one::<String>("version").map(String::as_str),
            Some("1.8.6")
        );
        assert!(
            cmd.try_get_matches_from(["rgpui", "new", "demo", "--branch", "main"])
                .is_err(),
            "new 不应再接受 --branch"
        );
    }

    /// clap 内置提示语（Usage/Commands/Options/Arguments/Print help 等）必须全部中文化，
    /// 覆盖顶层命令与各类子命令的 `--help` 输出。
    #[test]
    fn help_output_is_localized_to_chinese() {
        let mut root = build(&crate::platforms::registry());
        let mut texts = vec![
            ("rgpui -h".to_string(), root.render_help().to_string()),
            (
                "rgpui --help".to_string(),
                root.render_long_help().to_string(),
            ),
        ];
        let paths: &[&[&str]] = &[
            &["new"],
            &["config"],
            &["doctor"],
            &["doctor", "plugin"],
            &["assets"],
            &["assets", "pack"],
            &["assets", "pak"],
            &["assets", "subset"],
            &["assets", "zip"],
            &["assets", "ktx2"],
            &["assets", "preview"],
            &["dev"],
            &["scene"],
            &["android"],
            &["android", "sync"],
            &["android", "dev"],
            &["tui"],
            &["term"],
            &["term", "example"],
            &["web"],
            &["ios"],
        ];
        for path in paths {
            let mut sub = root.clone();
            let mut target = &mut sub;
            for name in *path {
                target = target
                    .find_subcommand_mut(name)
                    .unwrap_or_else(|| panic!("缺少子命令 {}", path.join(" ")));
            }
            texts.push((
                format!("rgpui {} --help", path.join(" ")),
                target.render_long_help().to_string(),
            ));
        }
        for (label, text) in texts {
            for forbidden in [
                "Usage:",
                "Commands:",
                "Options:",
                "Arguments:",
                "Print help",
                "Print version",
                "Print this message",
                "Print help for",
            ] {
                assert!(
                    !text.contains(forbidden),
                    "{label} 仍含英文提示 {forbidden:?}:\n{text}"
                );
            }
            assert!(text.contains("用法："), "{label} 缺少中文用法标题:\n{text}");
        }
    }

    /// `tui` 是交互控制台入口，同时承载 `dev/run/build/doctor` 子命令；`term` 是终端渲染后端平台。
    #[test]
    fn tui_is_console_and_term_is_backend() {
        let cmd = build(&crate::platforms::registry());
        let term = cmd.find_subcommand("term").expect("应有 term 平台");
        assert!(term.find_subcommand("run").is_some(), "term 应有 run");
        assert!(
            term.find_subcommand("example").is_some(),
            "term 应有 example"
        );
        let tui = cmd.find_subcommand("tui").expect("应有 tui 控制台命令");
        assert!(tui.find_subcommand("dev").is_some(), "tui 应有 dev");
        assert!(tui.find_subcommand("run").is_some(), "tui 应有 run");
        assert!(tui.find_subcommand("build").is_some(), "tui 应有 build");
        assert!(tui.find_subcommand("doctor").is_some(), "tui 应有 doctor");
    }

    /// 只有「无参数 + stdin/stdout 都是终端」才进控制台；管道/CI 退回帮助。
    #[test]
    fn bare_invocation_only_enters_console_on_tty() {
        assert!(crate::tui::bare_invocation_enters_console(true, true));
        assert!(!crate::tui::bare_invocation_enters_console(true, false));
        assert!(!crate::tui::bare_invocation_enters_console(false, true));
        assert!(!crate::tui::bare_invocation_enters_console(false, false));
    }

    /// `scene` 自行接管 `--help`（disable_help_flag），本地化不应给它硬塞 clap 的 help 参数。
    #[test]
    fn scene_help_remains_self_managed() {
        let mut root = build(&crate::platforms::registry());
        let scene = root.find_subcommand_mut("scene").expect("应有 scene");
        assert!(scene.is_disable_help_flag_set());
        let matches = scene
            .clone()
            .try_get_matches_from(["scene", "--help"])
            .expect("--help 应被转发参数收集");
        let args: Vec<&String> = matches.get_many::<String>("args").unwrap().collect();
        assert_eq!(args, vec!["--help"]);
    }
}
