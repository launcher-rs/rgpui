//! Android 平台：复用现有 doctor / build / install / run / android init|sync，
//! 以及真机热更新开发服务 `android dev`。

use std::path::PathBuf;
use std::time::Duration;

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
        crate::build::run(opts.release, &cfg, opts.features.as_deref())
    }

    fn run(&self, opts: &BuildOpts) -> Result<()> {
        let cfg = load_cfg(Some(opts))?;
        run_flow(
            opts,
            &cfg,
            |given| self.build(given),
            |release, cfg| crate::run::run(release, cfg),
        )
    }

    fn extra_commands(&self) -> Vec<Command> {
        vec![
            Command::new("dev")
                .about("真机热更新开发服务（构建 patch .so → push 到设备 → 下发）")
                .long_about(
                    "照桌面 `dev serve` 的链路，但补丁产物是 Android .so：\n\
                     构建带 hot-reload 的 app so → adb push 到 /data/local/tmp/rgpui/ →\n\
                     WebSocket 下发跳板表。改函数体/常量值即生效；结构改动需重装 APK。\n\
                     前置：设备已装同版本 APK、cargo-ndk 可用、应用调了 connect()。",
                )
                .arg(
                    Arg::new("package")
                        .long("package")
                        .value_name("PKG")
                        .help("cargo 包名（默认取当前目录 crate）"),
                )
                .arg(
                    Arg::new("app-id")
                        .long("app-id")
                        .value_name("ID")
                        .help("Android 应用包名/applicationId（用于 am start，默认同 --package）"),
                )
                .arg(
                    Arg::new("abi")
                        .long("abi")
                        .value_name("ABI")
                        .help("目标 ABI（默认 arm64-v8a）"),
                )
                .arg(
                    Arg::new("api")
                        .long("api")
                        .value_name("API")
                        .help("Android API level（传给 cargo ndk -P，默认 26）"),
                )
                .arg(
                    Arg::new("features")
                        .long("features")
                        .value_name("FEAT")
                        .help("cargo features（默认 hot-reload）"),
                )
                .arg(
                    Arg::new("port")
                        .long("port")
                        .value_name("PORT")
                        .help("devserver 端口（默认 9898）"),
                )
                .arg(
                    Arg::new("src")
                        .long("src")
                        .value_name("DIR")
                        .action(clap::ArgAction::Append)
                        .help("要盯的源码目录，可多次指定（默认 ./src）"),
                )
                .arg(
                    Arg::new("interval")
                        .long("interval")
                        .value_name("MS")
                        .help("轮询间隔毫秒（默认 250）"),
                )
                .arg(
                    Arg::new("no-spawn")
                        .long("no-spawn")
                        .help("不自动 am start（手动起应用时用）")
                        .action(clap::ArgAction::SetTrue),
                ),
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
                )
                .arg(no_splash_arg())
                .arg(
                    Arg::new("fix-cargo")
                        .long("fix-cargo")
                        .help("已有代码项目：补齐 [lib] cdylib 与 Android 目标依赖")
                        .action(clap::ArgAction::SetTrue),
                ),
            Command::new("sync")
                .about("同步框架胶水 Java 文件")
                .arg(no_splash_arg())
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
        // 启动页开关：配置是基线，--no-splash 进一步强制关闭。
        // 只有 init/sync 定义了该 flag，其他子命令用 try_get_one 避免 panic。
        let no_splash = matches
            .try_get_one::<bool>("no-splash")
            .ok()
            .flatten()
            .copied()
            .unwrap_or(false);
        let splash = cfg.splash() && !no_splash;
        match name {
            "dev" => {
                let default_abi = cfg.primary_abi();
                let src: Vec<PathBuf> = matches
                    .get_many::<String>("src")
                    .map(|values| values.map(PathBuf::from).collect())
                    .unwrap_or_default();
                crate::dev::android_serve::run(crate::dev::android_serve::Options {
                    package: matches.get_one::<String>("package").cloned(),
                    app_id: matches.get_one::<String>("app-id").cloned(),
                    abi: matches
                        .get_one::<String>("abi")
                        .cloned()
                        .unwrap_or(default_abi),
                    api: matches
                        .get_one::<String>("api")
                        .map(|value| value.parse())
                        .transpose()
                        .context("--api 必须是合法整数")?
                        .unwrap_or(26),
                    features: matches
                        .get_one::<String>("features")
                        .cloned()
                        .unwrap_or_else(|| "hot-reload".into()),
                    port: matches
                        .get_one::<String>("port")
                        .map(|value| value.parse())
                        .transpose()
                        .context("--port 不是合法端口")?
                        .unwrap_or(9898),
                    src,
                    interval: Duration::from_millis(
                        matches
                            .get_one::<String>("interval")
                            .map(|value| value.parse())
                            .transpose()
                            .context("--interval 不是合法毫秒数")?
                            .unwrap_or(250),
                    ),
                    no_spawn: matches.get_flag("no-spawn"),
                })
            }
            "install" => {
                let release = matches.get_flag("release");
                if let Some(abi) = matches.get_one::<String>("abi") {
                    let mut cfg = cfg;
                    cfg.android.abis = Some(vec![abi.clone()]);
                    return crate::install::run(release);
                }
                crate::install::run(release)
            }
            "init" => crate::android::init(
                &cfg,
                matches.get_flag("force"),
                splash,
                matches.get_flag("fix-cargo"),
            ),
            "sync" => crate::android::sync(
                matches.get_flag("dry-run"),
                matches.get_flag("migrate-package"),
                matches.get_flag("fix-manifest"),
                splash,
            ),
            other => anyhow::bail!("android 不认识子命令 {other}"),
        }
    }
}

/// `--no-splash`：关闭冷启动页（图标/文字 PopupWindow）。默认沿用 rgpui.toml 的
/// `[android] splash`（未配置则开启）。白色 windowBackground 始终保留以防黑屏。
fn no_splash_arg() -> Arg {
    Arg::new("no-splash")
        .long("no-splash")
        .help("关闭冷启动页（启动更快；仍保留白色窗口底色防黑屏）")
        .action(clap::ArgAction::SetTrue)
}

/// `android run` 的完整流程（可注入步骤便于测试）：先按 opts 构建，再安装启动。
pub(crate) fn run_flow(
    opts: &BuildOpts,
    cfg: &Config,
    build: impl FnOnce(&BuildOpts) -> Result<()>,
    launch: impl FnOnce(bool, &Config) -> Result<()>,
) -> Result<()> {
    build(opts)?;
    launch(opts.release, cfg)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::TuiOpts;
    use std::cell::RefCell;

    /// `--no-splash` 必须挂在 init 与 sync 上，让冷启动页可关闭。
    #[test]
    fn init_and_sync_expose_no_splash_flag() {
        let android = Android;
        for cmd in android.extra_commands() {
            let id = cmd.get_name();
            if id == "init" || id == "sync" {
                assert!(
                    cmd.get_arguments().any(|a| a.get_id() == "no-splash"),
                    "{id} 缺少 --no-splash"
                );
            }
        }
    }

    /// `run` 必须先按同一个 opts（含 release/features）构建，再安装启动。
    #[test]
    fn run_builds_before_install_and_start() {
        let opts = BuildOpts {
            release: true,
            target: Some("arm64-v8a".into()),
            bin: None,
            package: None,
            example: None,
            features: Some("hot-reload".into()),
            no_strip: true,
            tui: TuiOpts::default(),
        };
        let cfg = Config::default();
        let steps = RefCell::new(Vec::new());
        run_flow(
            &opts,
            &cfg,
            |given| {
                steps.borrow_mut().push(format!(
                    "build:{}:{}:{:?}",
                    given.release,
                    given.features.as_deref().unwrap_or(""),
                    given.target.as_deref()
                ));
                Ok(())
            },
            |release, _| {
                steps.borrow_mut().push(format!("launch:{release}"));
                Ok(())
            },
        )
        .expect("run 流程");
        assert_eq!(
            steps.into_inner(),
            ["build:true:hot-reload:Some(\"arm64-v8a\")", "launch:true"]
        );
    }
}
