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
        crate::build::run(
            opts.release,
            &cfg,
            opts.features.as_deref(),
            opts.profile.as_deref(),
        )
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
                        .help("Android 应用包名/applicationId（用于 am start，默认读 Gradle debug 包名）"),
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
                        .help("Android API level（传给 cargo ndk -P，默认取配置 [android] platform_api）"),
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
                )
                .arg(
                    Arg::new("no-install")
                        .long("no-install")
                        .help("跳过自动构建/安装 debug APK（复用设备上已装的包）")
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
            Command::new("keystore")
                .about("生成 Android release 签名证书并写入 android/keystore.properties")
                .long_about(
                    "调用 JDK 自带 keytool 生成 PKCS12 release 证书（默认 RSA 2048、有效期 9125 天），\n\
                     并把 storeFile / storePassword / keyAlias / keyPassword 写入\n\
                     android/keystore.properties（已被 .gitignore 忽略）。\n\
                     未指定 --password 时自动生成随机口令并打印一次，请务必连同证书文件一起备份；\n\
                     证书或口令丢失后无法再为已发布应用升级。",
                )
                .arg(
                    Arg::new("alias")
                        .long("alias")
                        .value_name("ALIAS")
                        .help("证书别名（默认取 Cargo.toml 的 lib 名）"),
                )
                .arg(
                    Arg::new("validity")
                        .long("validity")
                        .value_name("DAYS")
                        .help("有效期天数（默认 9125，即 25 年）"),
                )
                .arg(
                    Arg::new("password")
                        .long("password")
                        .value_name("PASSWORD")
                        .help("指定证书口令（默认自动生成随机口令）"),
                )
                .arg(
                    Arg::new("force")
                        .long("force")
                        .help("覆盖已有证书与配置（已发布应用切勿重建证书）")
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
                let app_id = matches.get_one::<String>("app-id").cloned().or_else(|| {
                    // 热更新只支持 debug 构建（debug_assertions），默认按 Gradle debug 包名启动
                    // （模板带 applicationIdSuffix = ".debug"）；读不到时回退 crate 名。
                    crate::install::package_name(&cfg, false).ok()
                });
                crate::dev::android_serve::run(crate::dev::android_serve::Options {
                    package: matches.get_one::<String>("package").cloned(),
                    app_id,
                    abi: matches
                        .get_one::<String>("abi")
                        .cloned()
                        .unwrap_or(default_abi),
                    api: matches
                        .get_one::<String>("api")
                        .map(|value| value.parse())
                        .transpose()
                        .context("--api 必须是合法整数")?
                        .unwrap_or_else(|| cfg.platform_api()),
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
                    no_install: matches.get_flag("no-install"),
                    debug_symbols: cfg.debug_symbols(),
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
            "keystore" => crate::keystore::run(crate::keystore::KeystoreOptions {
                alias: matches.get_one::<String>("alias").cloned(),
                validity_days: matches
                    .get_one::<String>("validity")
                    .map(|value| value.parse())
                    .transpose()
                    .context("--validity 必须是正整数（天数）")?
                    .unwrap_or(9125),
                password: matches.get_one::<String>("password").cloned(),
                force: matches.get_flag("force"),
            }),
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
    let release =
        crate::build::resolve_profile(opts.release, opts.profile.as_deref(), cfg.profile())
            .release_like;
    launch(release, cfg)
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

    /// `android keystore` 必须暴露别名、有效期、口令与覆盖开关。
    #[test]
    fn keystore_exposes_signing_options() {
        let cmd = Android
            .extra_commands()
            .into_iter()
            .find(|cmd| cmd.get_name() == "keystore")
            .expect("缺少 android keystore 子命令");
        for id in ["alias", "validity", "password", "force"] {
            assert!(
                cmd.get_arguments().any(|a| a.get_id() == id),
                "android keystore 缺少 --{id}"
            );
        }
    }

    /// `run` 必须先按同一个 opts（含 release/features）构建，再安装启动。
    #[test]
    fn run_builds_before_install_and_start() {
        let opts = BuildOpts {
            release: true,
            profile: None,
            target: Some("arm64-v8a".into()),
            bin: None,
            package: None,
            example: None,
            features: Some("hot-reload".into()),
            no_default_features: false,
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
