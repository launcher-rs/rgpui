//! `serve`：一条命令跑完「胖构建 → 起应用 → 盯源码 → 编补丁 → 下发」。
//!
//! 这是 `dx serve --hot-patch` 的替代链路的收口（`docs/own-cli.md` §4 的 S4/S5）：
//!
//! ```text
//! cargo build（垫片 fat 模式，抓链接参数 + 留 .o）
//!   → 复制 exe/pdb 成「基线」（运行中的进程就是这份文件的副本，布局不会变）
//!     → 起 devserver，用 RGPUI_DEVSERVER_ADDR 把应用叫上来（它会上报 aslr_reference/pid）
//!       → 轮询源码；有改动就重新 cargo build（得到新的 tip .rcgu.o）
//!         → thin 补丁（tip 对象 + stub.o，stub 用客户端上报的 aslr_reference 算绝对地址）
//!           → 跳板表（基线 pdb × 补丁 pdb 按符号名 join）→ WebSocket 下发
//! ```
//!
//! # 为什么应用要从副本启动
//!
//! 每次编译补丁都要让 cargo 重新链接一次 exe——Windows 不允许覆盖正在运行的可执行文件。
//! 所以第一次构建完就把 `exe` / `pdb` 复制到 `.rgpui/`，应用从副本启动、符号表用副本的
//! PDB；cargo 之后怎么重写 `target/` 里的 exe 都跟运行中的进程无关。副作用是基线布局
//! 从此固定，跳板表里的旧 RVA 一直有效——这正是我们想要的。
//!
//! # 结构改动怎么办
//!
//! 保存时用 [`fingerprint`] 的 syn 双指纹判定：只有函数体/常量值变化才出补丁；
//! 新增/删除条目、改签名/字段/`static` 走「杀进程树 → 重新胖构建 → 起新基线」。
//! 这样不会把结构改动送进应用、在 `view type must match` 上 abort（P6）。

use std::collections::HashMap;
#[cfg(not(target_os = "linux"))]
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(not(target_os = "linux"))]
use anyhow::bail;
use anyhow::{Context, Result};

use crate::dev::DevCommand;
use crate::dev::devserver::{ClientInfo, Server};
#[cfg(not(target_os = "linux"))]
use crate::dev::fingerprint::diff;
use crate::dev::fingerprint::{Analysis, Report, analyze};
use crate::dev::jump;
#[cfg(not(target_os = "linux"))]
use crate::dev::shim;
#[cfg(not(target_os = "linux"))]
use crate::dev::symbols;
#[cfg(not(target_os = "linux"))]
use crate::dev::thin;
use crate::dev::watch;
#[cfg(not(target_os = "linux"))]
use crate::dev::watch::Watcher;
use crate::output::Output;
#[cfg(not(target_os = "linux"))]
use crate::output::Stage;
#[cfg(not(target_os = "linux"))]
use crate::output::{LogLevel, TargetKind};

/// 日志来源前缀（行式输出显示为 `[serve] ...`）。
const SOURCE: &str = "serve";

pub struct Options {
    pub package: Option<String>,
    pub bin: Option<String>,
    pub profile: String,
    pub features: String,
    /// 显式指定 cargo 的 target 目录（等价 `--target-dir`）。
    pub target_dir: Option<PathBuf>,
    pub port: u16,
    pub src: Vec<PathBuf>,
    pub interval: Duration,
    /// 直接用这个 exe 当基线（跳过首次胖构建），仍然会在改动时重新构建补丁。
    pub exe: Option<PathBuf>,
    /// 不启动应用（手动跑一个已配置好 `RGPUI_DEVSERVER_ADDR` 的进程）。
    pub no_spawn: bool,
}

impl Default for Options {
    /// 桌面 `dev serve` 的默认参数（与 CLI `cmd_serve` 的初始值一致）。
    fn default() -> Self {
        Self {
            package: None,
            bin: None,
            profile: "rgpui-hot".into(),
            features: "hot-reload".into(),
            target_dir: None,
            port: 9898,
            src: Vec::new(),
            interval: Duration::from_millis(400),
            exe: None,
            no_spawn: false,
        }
    }
}

/// 行式入口（`rgpui dev serve`）：事件直接打印，不响应交互指令。
pub fn run(opts: Options) -> Result<()> {
    run_with(opts, &crate::output::plain(), || None)
}

/// 内核入口：所有事件与日志写入 `out`；循环与等待期间轮询 `control` 取指令。
///
/// Linux 桌面走 ELF .so 补丁链路（[`crate::dev::linux_serve`]），Windows 走
/// MSVC 垫片 + thin 补丁；命令形状与交互语义（`r` 立即补丁 / `R` 重启 / `q` 退出）
/// 完全一致。
pub fn run_with(
    opts: Options,
    out: &Arc<dyn Output>,
    mut control: impl FnMut() -> Option<DevCommand>,
) -> Result<()> {
    // Linux 桌面走 ELF .so 补丁链路（plain cargo + 完整重编），不走 MSVC 的
    // 链接垫片 / thin 补丁；命令形状与 Windows 完全一致，调用方无需感知。
    #[cfg(target_os = "linux")]
    {
        return crate::dev::linux_serve::run_with(opts, out, &mut control);
    }

    #[cfg(not(target_os = "linux"))]
    {
        let root = std::env::current_dir().context("读不到当前目录")?;
        let state = root.join(".rgpui");
        std::fs::create_dir_all(&state).with_context(|| format!("建不了 {}", state.display()))?;

        out.stage(Stage::Preflight);
        preflight(&opts, &root, out);

        // 先起服务再起应用：应用的 connect() 只探测一次，服务没起来就直接放弃了。
        out.stage(Stage::StartingServer);
        let bind: SocketAddr = SocketAddr::from(([127, 0, 0, 1], opts.port));
        let server = Server::start(bind)?;
        out.log(
            SOURCE,
            LogLevel::Info,
            &format!("devserver 监听 ws://{}/_dioxus", server.addr()),
        );

        out.stage(Stage::BuildingBaseline);
        let (baseline_exe, _) = prepare_baseline(&opts, &state, false, out)?;
        out.log(
            SOURCE,
            LogLevel::Info,
            &format!("基线：{}", baseline_exe.display()),
        );

        let mut app = if opts.no_spawn {
            None
        } else {
            out.stage(Stage::StartingApp);
            Some(spawn_app(&baseline_exe, &server, &root)?)
        };

        out.stage(Stage::WaitingApp);
        out.log(
            SOURCE,
            LogLevel::Info,
            "等应用连接（它需要调 rgpui::hot_reload::connect()）……",
        );
        let client = match wait_for_client_until(
            &server,
            &mut app,
            Duration::from_secs(120),
            None,
            &mut control,
        ) {
            WaitOutcome::Quit => {
                stop_app(&mut app);
                out.stage(Stage::Stopped);
                return Ok(());
            }
            WaitOutcome::Client(client) => client,
        };
        match client {
            Some(client) => {
                out.connected(&client.summary());
                if let Some(pid) = client.pid {
                    out.target_process(pid, TargetKind::Local);
                }
                out.log(
                    SOURCE,
                    LogLevel::Ok,
                    &format!("已接上：{}", client.summary()),
                );
            }
            None => out.log(
                SOURCE,
                LogLevel::Warn,
                "还没等到应用（120 秒）。补丁会在它连上后照常下发；\
                 检查应用是否调了 connect()、以及 RGPUI_DEVSERVER_ADDR 是否被覆盖。",
            ),
        }

        let dirs = if opts.src.is_empty() {
            watch::default_dirs(&root)
        } else {
            opts.src.clone()
        };
        let mut watcher = Watcher::new(dirs.clone())?;
        let mut fingerprints = fingerprint_baseline(&dirs);
        out.log(
            SOURCE,
            LogLevel::Info,
            &format!(
                "盯 {} 个目录（{} 个源码文件）：{}",
                dirs.len(),
                fingerprints.len(),
                dirs.iter()
                    .map(|dir| dir.display().to_string())
                    .collect::<Vec<_>>()
                    .join("、")
            ),
        );
        out.log(
            SOURCE,
            LogLevel::Info,
            "保存源码即打补丁（r 立即补丁 / R 重启应用 / q 退出）。",
        );
        out.stage(Stage::Watching);

        loop {
            // 间隔内每 25ms 看一眼指令：r/R/q 必须即时响应，不能等满整个轮询间隔。
            let deadline = Instant::now() + opts.interval;
            let mut pending = None;
            while Instant::now() < deadline {
                if let Some(command) = control() {
                    pending = Some(command);
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }

            if let Some(child) = app.as_mut()
                && let Some(status) = child.try_wait().context("查询应用进程状态失败")?
            {
                out.log(
                    SOURCE,
                    LogLevel::Warn,
                    &format!("应用已退出（{status}），停止监听"),
                );
                return Ok(());
            }

            match pending {
                Some(DevCommand::Quit) => {
                    stop_app(&mut app);
                    out.stage(Stage::Stopped);
                    return Ok(());
                }
                Some(DevCommand::Reload) => {
                    manual_reload(&opts, &state, &server, out);
                    out.stage(Stage::Watching);
                    continue;
                }
                Some(DevCommand::Restart) => {
                    match restart_app(&opts, &state, &server, &root, &mut app, out, &mut control) {
                        Ok(true) => out.stage(Stage::Watching),
                        Ok(false) => {
                            out.stage(Stage::Stopped);
                            return Ok(());
                        }
                        Err(error) => out.log(
                            SOURCE,
                            LogLevel::Error,
                            &format!("重启失败：{error:#}（下次保存会重试）"),
                        ),
                    }
                    continue;
                }
                None => {}
            }

            let changed = watcher.tick();
            if changed.is_empty() {
                continue;
            }
            // 去抖：编辑器一次保存常常产生一串 mtime，等它安静下来再动手。
            let mut changed = changed;
            loop {
                std::thread::sleep(Duration::from_millis(300));
                let more = watcher.tick();
                if more.is_empty() {
                    break;
                }
                changed.extend(more);
            }

            out.log(
                SOURCE,
                LogLevel::Info,
                &format!("检测到改动：{}", watch::describe(&changed)),
            );
            let mut report = Report::default();
            // 指纹先算不提交：链接/下发失败时保留旧指纹，下一次保存才能重试同一次改动。
            let mut updates = Vec::new();
            for path in &changed {
                if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                    continue;
                }
                let Ok(source) = std::fs::read_to_string(path) else {
                    continue; // 编辑器写到一半，下次 tick 再看
                };
                let Ok(new) = analyze(&source) else {
                    continue; // 语法中间态（比如刚打了半个括号）
                };
                let old = fingerprints
                    .entry(path.clone())
                    .or_insert_with(|| analyze("").expect("空源码可解析"));
                merge_report(&mut report, diff(old, &new));
                updates.push((path.clone(), new));
            }
            if report.needs_restart() {
                for change in &report.structural {
                    out.log(
                        SOURCE,
                        LogLevel::Info,
                        &format!(
                            "  ↻ {}：{}（要重建，实体状态会丢）",
                            change.slot.display(),
                            change.verb
                        ),
                    );
                }
                match restart_app(&opts, &state, &server, &root, &mut app, out, &mut control) {
                    Ok(true) => {
                        commit_fingerprints(&mut fingerprints, updates);
                        out.stage(Stage::Watching);
                    }
                    Ok(false) => {
                        out.stage(Stage::Stopped);
                        return Ok(());
                    }
                    Err(error) => out.log(
                        SOURCE,
                        LogLevel::Error,
                        &format!("重启失败：{error:#}（指纹保留，下次保存会重试）"),
                    ),
                }
                continue;
            }
            if report.is_silent() {
                out.log(
                    SOURCE,
                    LogLevel::Info,
                    "内容没变，跳过（多半是编辑器保存时的临时写入）",
                );
                continue;
            }
            let Some(client) = server.patchable() else {
                out.log(
                    SOURCE,
                    LogLevel::Warn,
                    "跳过：没有可补丁的应用（未连接，或 aslr_reference 为 0）",
                );
                continue;
            };
            match rebuild_and_send(&opts, &state, &server, client, out) {
                Ok(()) => {
                    commit_fingerprints(&mut fingerprints, updates);
                    out.stage(Stage::Watching);
                }
                Err(error) => {
                    out.log(
                        SOURCE,
                        LogLevel::Error,
                        &format!("补丁失败：{error:#}（指纹保留，下次保存会重试）"),
                    );
                    out.stage(Stage::Watching);
                }
            }
        }
    }
}

/// 手动触发一次补丁（不依赖源码改动，TUI 的 `r`）。失败只记日志，不中断监视循环。
#[cfg(not(target_os = "linux"))]
fn manual_reload(opts: &Options, state: &Path, server: &Server, out: &Arc<dyn Output>) {
    let Some(client) = server.patchable() else {
        out.log(
            SOURCE,
            LogLevel::Warn,
            "没有可补丁的应用（未连接 / aslr 为 0），等应用连上再试",
        );
        return;
    };
    out.log(SOURCE, LogLevel::Info, "手动触发：重编译并热更新");
    if let Err(error) = rebuild_and_send(opts, state, server, client, out) {
        out.log(
            SOURCE,
            LogLevel::Error,
            &format!("补丁失败：{error:#}（下次保存会重试）"),
        );
    }
}

/// 只有真的生效（补丁下发 / 结构重启）才推进指纹。
pub(crate) fn commit_fingerprints(
    fingerprints: &mut HashMap<PathBuf, Analysis>,
    updates: Vec<(PathBuf, Analysis)>,
) {
    for (path, analysis) in updates {
        fingerprints.insert(path, analysis);
    }
}

/// 把「运行中的那份 exe/pdb」定下来。
///
/// 给了 `--exe` 就直接复制它；否则先跑一次胖构建。
#[cfg(not(target_os = "linux"))]
fn prepare_baseline(
    opts: &Options,
    state: &Path,
    force_build: bool,
    out: &Arc<dyn Output>,
) -> Result<(PathBuf, PathBuf)> {
    let source = match &opts.exe {
        Some(exe) if !force_build => exe.clone(),
        _ => {
            out.log(
                SOURCE,
                LogLevel::Info,
                &format!(
                    "{}胖构建（抓链接参数，之后复用）……",
                    if force_build { "重新" } else { "首次" }
                ),
            );
            let probe = shim::probe(&probe_options(opts), out)?;
            let main = probe
                .main_link(opts.bin.as_deref())
                .context("没有抓到应用 exe 的链接命令")?;
            main.output.clone()
        }
    };
    let source_pdb = source.with_extension("pdb");
    if !source.is_file() {
        bail!("{} 不存在（先构建一次？）", source.display());
    }
    if !source_pdb.is_file() {
        bail!(
            "{} 旁边没有 PDB；没有符号表就算不出跳板表（profile 要开 /DEBUG）",
            source.display()
        );
    }

    let exe = state.join("app.exe");
    let pdb = state.join("app.pdb");
    std::fs::copy(&source, &exe).with_context(|| format!("复制不了 {}", source.display()))?;
    std::fs::copy(&source_pdb, &pdb)
        .with_context(|| format!("复制不了 {}", source_pdb.display()))?;
    // 早失败胜过干等 120 秒：客户端靠导出表里的 `main` 取 ASLR 基准，缺了它
    // 上报的 aslr_reference 就是 0，补丁链路从根上断掉。
    jump::main_export_rva(&exe)
        .with_context(|| format!("基线 {} 不能当热更新基线", exe.display()))?;
    Ok((exe, pdb))
}

pub(crate) fn spawn_app(exe: &Path, server: &Server, root: &Path) -> Result<Child> {
    Command::new(exe)
        .current_dir(root)
        .env("RGPUI_DEVSERVER_ADDR", server.endpoint())
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .with_context(|| format!("起不了 {}", exe.display()))
}

/// 等待应用连接的结果：正常拿到（可能超时 `None`）或收到退出指令。
pub(crate) enum WaitOutcome {
    /// 拿到结果（`Some` 为已连接客户端，`None` 为超时/应用退出）。
    Client(Option<ClientInfo>),
    /// 等待期间收到 `Quit`，调用方应尽快收尾退出。
    Quit,
}

/// 轮询等第一个「有 aslr_reference 的客户端」；应用中途退出了就不再等。
///
/// 等待期间轮询 `control`：`Quit` 立即返回 [`WaitOutcome::Quit`]，
/// 不会让界面返回首页后还卡满 120 秒超时。
pub(crate) fn wait_for_client_until(
    server: &Server,
    app: &mut Option<Child>,
    timeout: Duration,
    exclude_pid: Option<u32>,
    control: &mut dyn FnMut() -> Option<DevCommand>,
) -> WaitOutcome {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(client) = server
            .patchable()
            .filter(|client| client.pid != exclude_pid)
        {
            return WaitOutcome::Client(Some(client));
        }
        while let Some(command) = control() {
            if command == DevCommand::Quit {
                return WaitOutcome::Quit;
            }
        }
        if let Some(child) = app.as_mut()
            && child.try_wait().ok().flatten().is_some()
        {
            return WaitOutcome::Client(None);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    WaitOutcome::Client(None)
}

/// 启动前给几句人话预检。只警告不拦：有些项目故意不用标准 profile 名。
pub(crate) fn preflight(opts: &Options, root: &Path, out: &Arc<dyn Output>) {
    // profile 只在 workspace 根定义，feature 转发在应用 crate 里——从示例目录
    // 启动时 root 是应用 crate，向上找各自的清单，别再报「inherits = None」的假警。
    let profile_manifest = nearest_manifest(root, |table| {
        table
            .get("profile")
            .and_then(|profiles| profiles.get(&opts.profile))
            .is_some()
    });
    if let Some(manifest) = profile_manifest {
        if let Ok(text) = std::fs::read_to_string(&manifest)
            && let Ok(toml::Value::Table(table)) = toml::from_str::<toml::Value>(&text)
        {
            let inherits = table
                .get("profile")
                .and_then(|profiles| profiles.get(&opts.profile))
                .and_then(|profile| profile.get("inherits"))
                .and_then(toml::Value::as_str);
            if inherits != Some("dev") {
                out.log(
                    "preflight",
                    LogLevel::Warn,
                    &format!(
                        "{} 的 [profile.{}] inherits = {inherits:?}，不是 dev；\n\
                         \x20 热补丁埋点依赖 debug_assertions，构建出来可能收不到补丁",
                        manifest.display(),
                        opts.profile
                    ),
                );
            }
        }
    } else {
        out.log(
            "preflight",
            LogLevel::Warn,
            &format!(
                "{} 及其上级都没有 [profile.{}]，热补丁埋点可能失效",
                root.display(),
                opts.profile
            ),
        );
    }

    let feature_manifest = nearest_manifest(root, |table| {
        table
            .get("features")
            .and_then(|features| features.get("hot-reload"))
            .is_some()
    });
    let forwarded = feature_manifest
        .as_ref()
        .and_then(|manifest| std::fs::read_to_string(manifest).ok())
        .and_then(|text| toml::from_str::<toml::Value>(&text).ok())
        .and_then(|value| {
            value
                .get("features")
                .and_then(|f| f.get("hot-reload"))
                .cloned()
        })
        .and_then(|feature| {
            feature.as_array().map(|items| {
                items
                    .iter()
                    .filter_map(toml::Value::as_str)
                    .any(|item| item == "rgpui/hot-reload" || item.ends_with("/hot-reload"))
            })
        })
        .unwrap_or(false);
    if !forwarded {
        out.log(
            "preflight",
            LogLevel::Warn,
            "[features] hot-reload 没转发给 rgpui；\n\
             \x20 应用里 #![cfg(feature = \"hot-reload\")] 的埋点全部是空实现",
        );
    }

    // exe 导出 main 是 subsecond 的运行时基准，早发现胜过等应用连上来才发现。
    if let Some(exe) = &opts.exe {
        let result = if cfg!(target_os = "windows") {
            jump::main_export_rva(exe).map(|_| ())
        } else {
            jump::main_elf_address(exe).map(|_| ())
        };
        if let Err(error) = result {
            out.log(
                "preflight",
                LogLevel::Warn,
                &format!("{}: {error}", exe.display()),
            );
        }
    }
}

/// 从当前目录向上找第一份满足条件的 Cargo.toml（workspace 根 / 应用 crate 各找各的）。
fn nearest_manifest(root: &Path, matches: impl Fn(&toml::Value) -> bool) -> Option<PathBuf> {
    let mut dir = Some(root);
    while let Some(current) = dir {
        let manifest = current.join("Cargo.toml");
        if let Ok(text) = std::fs::read_to_string(&manifest)
            && let Ok(value) = toml::from_str::<toml::Value>(&text)
            && matches(&value)
        {
            return Some(manifest);
        }
        dir = current.parent();
    }
    None
}

/// 建一份「当前源码的结构指纹」，之后每次改动只跟它比增量。
pub(crate) fn fingerprint_baseline(dirs: &[PathBuf]) -> HashMap<PathBuf, Analysis> {
    watch::rust_files(dirs)
        .into_iter()
        .filter_map(|path| {
            let source = std::fs::read_to_string(&path).ok()?;
            let analysis = analyze(&source).ok()?;
            Some((path, analysis))
        })
        .collect()
}

pub(crate) fn merge_report(into: &mut Report, more: Report) {
    into.structural.extend(more.structural);
    into.bodies.extend(more.bodies);
}

/// 结束由本进程启动的应用（Windows 用 `taskkill /T` 收掉整棵进程树）。
pub(crate) fn stop_app(app: &mut Option<Child>) {
    if let Some(mut child) = app.take() {
        if cfg!(windows) {
            let _ = Command::new("taskkill")
                .args(["/F", "/T", "/PID", &child.id().to_string()])
                .output();
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// 结构改动：杀掉进程树 → 重新胖构建新基线 → 起新应用 → 等它连上来。
///
/// 不能只发补丁：新增/删除条目和改签名会改内存布局，应用侧在
/// `view type must match` 上 panic（P6）；也不能原地覆盖运行中的 exe（Windows 锁文件）。
/// 返回 `false` 表示等待期间收到 `Quit`（应用已停掉，调用方应结束会话）。
#[cfg(not(target_os = "linux"))]
fn restart_app(
    opts: &Options,
    state: &Path,
    server: &Server,
    root: &Path,
    app: &mut Option<Child>,
    out: &Arc<dyn Output>,
    control: &mut dyn FnMut() -> Option<DevCommand>,
) -> Result<bool> {
    // `--no-spawn` 时没有子进程可查，但外部应用仍可能连着旧基线；
    // 这里把它的 pid 也记下来，重启后等连接时排除掉。
    let old_pid = app
        .as_ref()
        .map(|child| child.id())
        .or_else(|| server.patchable().and_then(|client| client.pid));
    stop_app(app);
    if let Some(pid) = old_pid {
        server.forget(pid);
    }

    out.stage(Stage::Restarting);
    let (exe, _) = prepare_baseline(opts, state, true, out)?;
    out.log(
        SOURCE,
        LogLevel::Info,
        &format!("新基线：{}", exe.display()),
    );
    if opts.no_spawn {
        out.log(
            SOURCE,
            LogLevel::Info,
            "--no-spawn：不代管应用；请手动重启应用以接上新基线",
        );
    } else {
        *app = Some(spawn_app(&exe, server, root)?);
    }
    match wait_for_client_until(server, app, Duration::from_secs(120), old_pid, control) {
        WaitOutcome::Client(Some(client)) => {
            out.connected(&client.summary());
            if let Some(pid) = client.pid {
                out.target_process(pid, TargetKind::Local);
            }
            out.log(
                SOURCE,
                LogLevel::Ok,
                &format!("已重启并接上：{}", client.summary()),
            );
            Ok(true)
        }
        WaitOutcome::Client(None) => {
            out.log(SOURCE, LogLevel::Warn, "重启后 120 秒没等到应用连接");
            Ok(true)
        }
        WaitOutcome::Quit => {
            stop_app(app);
            Ok(false)
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn probe_options(opts: &Options) -> shim::ProbeOptions {
    shim::ProbeOptions {
        package: opts.package.clone(),
        bin: opts.bin.clone(),
        profile: opts.profile.clone(),
        features: opts.features.clone(),
        target_dir: opts.target_dir.clone(),
        real_linker: None,
        keep_objects: true,
    }
}

/// 一次完整补丁：编译 → thin 链接 → 跳板表 → 下发。
#[cfg(not(target_os = "linux"))]
fn rebuild_and_send(
    opts: &Options,
    state: &Path,
    server: &Server,
    client: ClientInfo,
    out: &Arc<dyn Output>,
) -> Result<()> {
    let aslr = client
        .aslr_reference
        .filter(|value| *value > 0)
        .context("客户端上报的 aslr_reference 是 0（exe 没导出 main？）")?;

    out.stage(Stage::Rebuilding);
    let probe = shim::probe(&probe_options(opts), out)?;
    let main = probe
        .main_link(opts.bin.as_deref())
        .context("没有抓到应用 exe 的链接命令")?;

    let dll = state.join("patch.dll");
    let outcome = thin::run(
        &probe,
        main,
        &thin::Options {
            dll: dll.clone(),
            exe: Some(state.join("app.exe")),
            aslr_reference: Some(aslr),
        },
        out,
    )?;
    if !outcome.success {
        bail!(
            "thin 链接失败（tip 对象 {} 个，缺失符号 {} 个）",
            outcome.tip_objects,
            outcome.missing
        );
    }

    out.stage(Stage::Patching);
    // 跳板表：旧符号取基线 PDB（运行中的就是这份），新符号取补丁 PDB。
    let old = symbols::load(&state.join("app.pdb"))?;
    let new = symbols::load_publics(&dll.with_extension("pdb"))?;
    let exe = state.join("app.exe");
    // 锚点必须是导出地址：客户端 GetProcAddress 拿到的是它，加载补丁后 lib.get("main")
    // 拿到的也是它。PDB 里的 main 可能是另一个函数（link.exe 会生成导出跳板）。
    let aslr_reference = jump::main_export_rva(&exe)?;
    let new_base_address = jump::main_export_rva(&dll)?;
    let table = jump::windows(&dll, &old, &new, aslr_reference, new_base_address)?;

    let text = serde_json::to_string(&payload(&table, client.pid))?;
    // 留一份，方便事后核对「发下去的到底是什么」。
    let _ = std::fs::write(state.join("last-jump.json"), &text);

    let sent = server.send_to(client.pid, &text);
    out.log(
        SOURCE,
        LogLevel::Ok,
        &format!(
            "补丁已下发：跳板 {} 条 · dll {} KB · {} 字节 · {} 个连接",
            table.map.len(),
            std::fs::metadata(&dll).map(|m| m.len() / 1024).unwrap_or(0),
            text.len(),
            sent
        ),
    );
    if sent == 0 {
        bail!("没有一个连接收到补丁（应用刚断开？）");
    }
    Ok(())
}

/// `{"HotReload":{…}}`：字段与 `dioxus_devtools_types::HotReloadMsg` 一一对应。
///
/// 桌面与 Android 共用（Android 只是把 `table.lib` 换成了设备路径，消息形状不变）。
pub(crate) fn payload(table: &jump::JumpTable, pid: Option<u32>) -> serde_json::Value {
    serde_json::json!({
        "HotReload": {
            // 模板/资源是 dx 的 wasm 侧热更新用的；桌面端函数级补丁用不到，给空数组。
            "templates": [],
            "assets": [],
            "ms_elapsed": 0,
            "jump_table": table,
            "for_build_id": serde_json::Value::Null,
            "for_pid": pid,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{commit_fingerprints, payload};
    use crate::dev::fingerprint::{analyze, diff};
    use crate::dev::jump::JumpTable;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    /// 形状必须和 `HotReloadMsg` 对得上：少了字段应用侧会整条消息解析失败（静默）。
    #[test]
    fn payload_matches_devtools_shape() {
        let table = JumpTable {
            lib: PathBuf::from("C:/x/patch.dll"),
            map: BTreeMap::from([(0x1000u64, 0x2000u64)]),
            aslr_reference: 0x1000,
            new_base_address: 0x2000,
            ifunc_count: 0,
        };
        let value = payload(&table, Some(42));
        let body = &value["HotReload"];
        assert_eq!(body["for_pid"], 42);
        assert_eq!(body["ms_elapsed"], 0);
        assert!(body["templates"].as_array().expect("数组").is_empty());
        assert_eq!(body["jump_table"]["lib"], "C:/x/patch.dll");
        assert_eq!(body["jump_table"]["aslr_reference"], 0x1000);
        assert_eq!(body["jump_table"]["map"]["4096"], 0x2000);
    }

    /// 回归：补丁/重启失败后指纹不能推进，否则同一份改动再保存会被当成「没变化」。
    #[test]
    fn failed_patch_keeps_fingerprint_for_retry() {
        let path = PathBuf::from("src/main.rs");
        let old = analyze("const VERSION: u32 = 13;\nfn main() {}\n").expect("旧源码可解析");
        let new = analyze("const VERSION: u32 = 14;\nfn main() {}\n").expect("新源码可解析");
        let mut fingerprints = std::collections::HashMap::from([(path.clone(), old)]);

        // 第一次尝试失败：不提交。
        assert!(!diff(&fingerprints[&path], &new).is_silent());
        // 下一次保存仍然看得出改动。
        assert!(!diff(&fingerprints[&path], &new).is_silent());

        // 成功后提交，再比才是「没变化」。
        commit_fingerprints(&mut fingerprints, vec![(path.clone(), new.clone())]);
        assert!(diff(&fingerprints[&path], &new).is_silent());
    }
}
