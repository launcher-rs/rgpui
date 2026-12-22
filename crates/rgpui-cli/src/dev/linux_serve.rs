//! Linux 桌面的 `dev serve` 后端：plain cargo + 完整 ELF .so 补丁。
//!
//! 与 Windows 后端的差别全在「补丁产物怎么送进进程」：
//!
//! ```text
//! Windows：cargo build（垫片抓链接参数）→ thin 补丁 dll（stub.o + PDB）→ WebSocket
//! Linux：  cargo build（导出 main）→ 基线 exe（ELF .symtab）
//!          → cargo build --lib（hot-reload-patch 哨兵）→ patch-<n>.so
//!          → ELF .symtab 跳板表 → dlopen 路径 → WebSocket
//! ```
//!
//! 没有复用 MSVC 垫片 / thin 补丁：那套要 `link.exe` + PDB + `/EXPORT:main`，
//! Linux 上都不存在。`subsecond` 在 unix 上 dlopen 的是**自包含 .so**，不要求
//! 最小增量，所以照 Android 后端「完整重编」的口径即可（慢几秒，语义正确）。
//!
//! 三个 ASLR 锚点必须同源，否则补丁装载成功但下一帧直接跑飞：
//! - 基线 exe 的 `.symtab` 里 `main` 的 st_value（运行时 dlsym 的位置）；
//! - 补丁 .so 的 `.symtab` 里哨兵 `main` 的 st_value；
//! - 补丁 .so 的 `.dynsym` 里同名符号（lib.get(b"main") 取到的地址）。
//! 哨兵用 `#[no_mangle]` 导出，链接器给 symtab / dynsym 填同一个 st_value；
//! 基线 exe 则靠 `--export-dynamic` 把 std 生成的真实 main 放进 dynsym。

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};

use crate::dev::DevCommand;
use crate::dev::devserver::{ClientInfo, Server};
use crate::dev::fat::last_executable;
use crate::dev::fingerprint::{Report, analyze, diff};
use crate::dev::jump;
use crate::dev::serve::{self, Options, WaitOutcome};
use crate::dev::symbols::{self, SymbolTable};
use crate::dev::watch::{self, Watcher};
use crate::output::{LogLevel, Output, Stage, TargetKind};

/// 日志来源前缀（行式输出显示为 `[linux-dev] ...`）。
const SOURCE: &str = "linux-dev";

/// 行式入口（Linux 桌面 `rgpui dev serve`）：事件直接打印，不响应交互指令。
pub fn run(opts: Options) -> Result<()> {
    run_with(opts, &crate::output::plain(), || None)
}

/// 内核入口：事件写 `out`，等待与监视循环轮询 `control`（`r`/`R`/`q` 语义同 Windows）。
pub fn run_with(
    opts: Options,
    out: &Arc<dyn Output>,
    mut control: impl FnMut() -> Option<DevCommand>,
) -> Result<()> {
    let root = std::env::current_dir().context("读不到当前目录")?;
    let state = root.join(".rgpui").join("linux");
    std::fs::create_dir_all(&state).with_context(|| format!("建不了 {}", state.display()))?;

    out.stage(Stage::Preflight);
    serve::preflight(&opts, &root, out);

    // 先起服务再起应用：connect() 只探测一次，服务没起来就直接放弃。
    out.stage(Stage::StartingServer);
    let bind: SocketAddr = SocketAddr::from(([127, 0, 0, 1], opts.port));
    let server = Server::start(bind)?;
    out.log(
        SOURCE,
        LogLevel::Info,
        &format!("devserver 监听 ws://{}/_dioxus", server.addr()),
    );

    out.stage(Stage::BuildingBaseline);
    let baseline = build_baseline(&opts, &state, false, out)?;
    let old = symbols::load_elf(&baseline)?;
    jump::main_elf_address(&baseline)
        .with_context(|| format!("基线 {} 不能当热更新基线", baseline.display()))?;
    out.log(
        SOURCE,
        LogLevel::Info,
        &format!(
            "基线：{} · {} 个符号",
            baseline.display(),
            old.symbols.len()
        ),
    );

    let mut app = if opts.no_spawn {
        None
    } else {
        out.stage(Stage::StartingApp);
        Some(serve::spawn_app(&baseline, &server, &root)?)
    };

    out.stage(Stage::WaitingApp);
    out.log(
        SOURCE,
        LogLevel::Info,
        "等应用连接（桌面入口需调 hot_reload::connect()）……",
    );
    let client = match serve::wait_for_client_until(
        &server,
        &mut app,
        Duration::from_secs(120),
        None,
        &mut control,
    ) {
        WaitOutcome::Quit => {
            serve::stop_app(&mut app);
            out.stage(Stage::Stopped);
            return Ok(());
        }
        WaitOutcome::Client(client) => client,
    };
    match &client {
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
            "120 秒没等到应用。检查 main.rs 是否调了 connect()、\
             RGPUI_DEVSERVER_ADDR 是否被覆盖、基线 exe 是否导出 main。",
        ),
    }

    let dirs = if opts.src.is_empty() {
        watch::default_dirs(&root)
    } else {
        opts.src.clone()
    };
    let mut watcher = Watcher::new(dirs.clone())?;
    let mut fingerprints = serve::fingerprint_baseline(&dirs);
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
                serve::stop_app(&mut app);
                out.stage(Stage::Stopped);
                return Ok(());
            }
            Some(DevCommand::Reload) => {
                manual_reload(&opts, &state, &server, &old, out);
                out.stage(Stage::Watching);
                continue;
            }
            Some(DevCommand::Restart) => {
                match restart_app(&opts, &state, &server, &root, &mut app, out, &mut control) {
                    Ok(true) => {
                        // 重启后运行的是已重新构建的基线代码，指纹要回到基线才能把此前的改动重新算进去。
                        fingerprints = serve::fingerprint_baseline(&dirs);
                        out.stage(Stage::Watching);
                    }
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
        // 去抖：编辑器一次保存常产生一串 mtime，等安静下来再动手。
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
        let mut updates = Vec::new();
        for path in &changed {
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let Ok(source) = std::fs::read_to_string(path) else {
                continue; // 编辑器写到一半，下次 tick 再看
            };
            let Ok(new) = analyze(&source) else {
                continue; // 语法中间态
            };
            let entry = fingerprints
                .entry(path.clone())
                .or_insert_with(|| analyze("").expect("空源码可解析"));
            serve::merge_report(&mut report, diff(entry, &new));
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
                Ok(true) => serve::commit_fingerprints(&mut fingerprints, updates),
                Ok(false) => {
                    out.stage(Stage::Stopped);
                    return Ok(());
                }
                Err(error) => {
                    out.log(
                        SOURCE,
                        LogLevel::Error,
                        &format!("重启失败：{error:#}（指纹保留，下次保存会重试）"),
                    );
                }
            }
            continue;
        }
        if report.is_silent() {
            out.log(
                SOURCE,
                LogLevel::Info,
                "内容没变，跳过（多半是编辑器临时写入）",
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
        match rebuild_and_send(&opts, &state, &server, client, &old, out) {
            Ok(()) => {
                serve::commit_fingerprints(&mut fingerprints, updates);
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

/// 手动触发一次补丁（不依赖源码改动，TUI 的 `r`）。失败只记日志，不中断监视循环。
fn manual_reload(
    opts: &Options,
    state: &Path,
    server: &Server,
    old: &SymbolTable,
    out: &Arc<dyn Output>,
) {
    let Some(client) = server.patchable() else {
        out.log(
            SOURCE,
            LogLevel::Warn,
            "没有可补丁的应用（未连接 / aslr 为 0），等应用连上再试",
        );
        return;
    };
    out.log(SOURCE, LogLevel::Info, "手动触发：重编译并热更新");
    if let Err(error) = rebuild_and_send(opts, state, server, client, old, out) {
        out.log(
            SOURCE,
            LogLevel::Error,
            &format!("补丁失败：{error:#}（下次保存会重试）"),
        );
    }
}

/// 构建并固定基线 exe。
///
/// 必须用 `--export-dynamic` 把 `main` 放进 dynsym：`subsecond::aslr_reference()`
/// 只做 `dlsym(RTLD_DEFAULT, "main")`，PIE 默认只把 main 留在 `.symtab`，锚点会是 0。
fn build_baseline(
    opts: &Options,
    state: &Path,
    force_build: bool,
    out: &Arc<dyn Output>,
) -> Result<PathBuf> {
    if let Some(exe) = &opts.exe
        && !force_build
    {
        let baseline = state.join("app");
        std::fs::copy(exe, &baseline)
            .with_context(|| format!("复制 {} → {} 失败", exe.display(), baseline.display()))?;
        return Ok(baseline);
    }

    out.log(
        SOURCE,
        LogLevel::Info,
        &format!(
            "{}构建基线 exe（--export-dynamic）……",
            if force_build { "重新" } else { "首次" }
        ),
    );
    let mut cmd = Command::new("cargo");
    cmd.arg("build").arg("--message-format=json");
    if let Some(package) = &opts.package {
        cmd.args(["--package", package]);
    }
    if let Some(bin) = &opts.bin {
        cmd.args(["--bin", bin]);
    }
    cmd.args(["--profile", &opts.profile]);
    cmd.args(["--features", &opts.features]);
    if let Some(dir) = &opts.target_dir {
        cmd.arg("--target-dir").arg(dir);
    }
    cmd.env("CARGO_ENCODED_RUSTFLAGS", rustflags(false).join("\u{1f}"));
    cmd.env_remove("RUSTFLAGS");
    // `.output()` 把 stdout（JSON 流）与 stderr（编译错误）都收进内存：TUI 下不会冲毁整屏。
    let output = cmd
        .output()
        .context("启动 cargo 失败（PATH 里有 cargo 吗）")?;
    if !output.status.success() {
        bail!("基线构建失败（exit status: {}）", output.status);
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let exe =
        last_executable(&stdout).context("cargo 没产出可执行文件（JSON 里没有 executable）")?;

    let baseline = state.join("app");
    std::fs::copy(&exe, &baseline)
        .with_context(|| format!("复制 {} → {} 失败", exe.display(), baseline.display()))?;
    Ok(baseline)
}

/// 编出带 `main` 哨兵的补丁 cdylib。
///
/// 每次用带纳秒时间戳的新文件名：同一个路径反复 dlopen 会拿到第一次加载的
/// handle，连续打第二、第三个补丁就会「下发成功但界面不动」。
fn build_patch(opts: &Options, state: &Path) -> Result<PathBuf> {
    let mut cmd = Command::new("cargo");
    cmd.arg("build").arg("--lib").arg("--message-format=json");
    if let Some(package) = &opts.package {
        cmd.args(["--package", package]);
    }
    cmd.args(["--profile", &opts.profile]);
    cmd.args(["--features", &opts.features]);
    if let Some(dir) = &opts.target_dir {
        cmd.arg("--target-dir").arg(dir);
    }
    // 和基线保持同一份 crate 元数据：哨兵用 `--cfg hot_reload_patch` 而不是 Cargo
    // feature，否则 crate disambiguator 变化会让 mangled 符号名对不上基线 exe。
    cmd.env("CARGO_ENCODED_RUSTFLAGS", rustflags(true).join("\u{1f}"));
    cmd.env_remove("RUSTFLAGS");
    // 同 build_baseline：检查 stdout 的 JSON，stderr 一并在内存里（不泄漏到终端）。
    let output = cmd.output().context("启动 cargo 失败")?;
    if !output.status.success() {
        bail!("补丁 .so 构建失败（exit status: {}）", output.status);
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let built = find_shared_lib(&stdout, opts.package.as_deref())
        .context("cargo 没产出应用 cdylib（应用 crate 要声明 crate-type = [\"cdylib\"]）")?;

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let patch = state.join(format!("patch-{nanos}.so"));
    std::fs::copy(&built, &patch)
        .with_context(|| format!("复制 {} → {} 失败", built.display(), patch.display()))?;
    patch.canonicalize().context("补丁路径拿不到绝对路径")
}

/// 现有 RUSTFLAGS 之上追加 `--export-dynamic`；补丁构建再多带一个哨兵 cfg。
/// 用 `--cfg` 而不是 Cargo feature，保住 crate disambiguator 不变。
fn rustflags(patch_sentinel: bool) -> Vec<String> {
    let mut flags: Vec<String> = match std::env::var("CARGO_ENCODED_RUSTFLAGS") {
        Ok(encoded) if !encoded.is_empty() => encoded.split('\u{1f}').map(String::from).collect(),
        _ => std::env::var("RUSTFLAGS")
            .unwrap_or_default()
            .split_whitespace()
            .map(String::from)
            .collect(),
    };
    if patch_sentinel && !flags.iter().any(|flag| flag == "hot_reload_patch") {
        flags.extend(["--cfg".into(), "hot_reload_patch".into()]);
    }
    let needs = "-Wl,--export-dynamic";
    if !flags.iter().any(|flag| flag.contains(needs)) {
        flags.extend(["-C".into(), format!("link-arg={needs}")]);
    }
    flags
}

/// 从 `--message-format=json` 里找应用的 cdylib（它没有 executable 字段）。
///
/// 不能只挑第一个 `.so`：proc-macro 也产出 `.so`，而且排在应用产物前面。
/// 按 target.kind 过滤出 `cdylib`，再按包名核对（给了 --package 时）。
fn find_shared_lib(stdout: &str, package: Option<&str>) -> Option<PathBuf> {
    for line in stdout.lines() {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if value.get("reason").and_then(|r| r.as_str()) != Some("compiler-artifact") {
            continue;
        }
        let target = value.get("target");
        let is_cdylib = target
            .and_then(|t| t.get("kind"))
            .and_then(|k| k.as_array())
            .is_some_and(|kinds| kinds.iter().any(|kind| kind.as_str() == Some("cdylib")));
        if !is_cdylib {
            continue;
        }
        if let Some(package) = package
            && target.and_then(|t| t.get("name")).and_then(|n| n.as_str()) != Some(package)
        {
            continue;
        }
        let Some(filenames) = value.get("filenames").and_then(|f| f.as_array()) else {
            continue;
        };
        for name in filenames.iter().filter_map(|n| n.as_str()) {
            let path = PathBuf::from(name);
            if path.extension().and_then(|e| e.to_str()) == Some("so") {
                return Some(path);
            }
        }
    }
    None
}

/// 一次完整补丁：重编 .so → ELF 跳板表 → 下发。
fn rebuild_and_send(
    opts: &Options,
    state: &Path,
    server: &Server,
    client: ClientInfo,
    old: &SymbolTable,
    out: &Arc<dyn Output>,
) -> Result<()> {
    out.stage(Stage::Rebuilding);
    let patch = build_patch(opts, state)?;
    out.stage(Stage::Patching);
    let new = symbols::load_elf(&patch)?;
    let aslr_reference = jump::main_elf_address(&state.join("app"))?;
    let new_base_address = jump::main_elf_address(&patch)?;
    let table = jump::native(&patch, old, &new, aslr_reference, new_base_address)?;

    let text = serde_json::to_string(&serve::payload(&table, client.pid))?;
    let _ = std::fs::write(state.join("last-jump.json"), &text);

    let sent = server.send_to(client.pid, &text);
    out.log(
        SOURCE,
        LogLevel::Ok,
        &format!(
            "补丁已下发：跳板 {} 条 · so {} KB · {} · {} 个连接",
            table.map.len(),
            std::fs::metadata(&patch)
                .map(|m| m.len() / 1024)
                .unwrap_or(0),
            patch.file_name().unwrap_or_default().to_string_lossy(),
            sent
        ),
    );
    if sent == 0 {
        bail!("没有一个连接收到补丁（应用刚断开？）");
    }
    Ok(())
}

/// 结构改动：杀应用 → 重编基线 → 起新应用 → 等它连上来。
///
/// 返回 `false` 表示等待期间收到 `Quit`（应用已停掉，调用方应结束会话）。
fn restart_app(
    opts: &Options,
    state: &Path,
    server: &Server,
    root: &Path,
    app: &mut Option<std::process::Child>,
    out: &Arc<dyn Output>,
    control: &mut dyn FnMut() -> Option<DevCommand>,
) -> Result<bool> {
    let old_pid = app
        .as_ref()
        .map(|child| child.id())
        .or_else(|| server.patchable().and_then(|client| client.pid));
    serve::stop_app(app);
    if let Some(pid) = old_pid {
        server.forget(pid);
    }

    out.stage(Stage::Restarting);
    let baseline = build_baseline(opts, state, true, out)?;
    out.log(
        SOURCE,
        LogLevel::Info,
        &format!("新基线：{}", baseline.display()),
    );
    if opts.no_spawn {
        out.log(
            SOURCE,
            LogLevel::Info,
            "--no-spawn：请手动重启应用以接上新基线",
        );
    } else {
        *app = Some(serve::spawn_app(&baseline, server, root)?);
    }
    match serve::wait_for_client_until(server, app, Duration::from_secs(120), old_pid, control) {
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
            serve::stop_app(app);
            Ok(false)
        }
    }
}
