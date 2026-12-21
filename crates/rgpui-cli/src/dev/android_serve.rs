//! `rgpui android dev`：把「代码改动 → patch .so → 下发到真机」串成一条命令。
//!
//! 与桌面 [`super::serve`] 的差异全在「补丁产物怎么送到应用手上」：
//!
//! ```text
//! 桌面：cargo build → thin 补丁 dll（本地路径）── WebSocket 下发 jump_table.lib = 本地 dll
//! Android：cargo ndk build → patch .so ── adb push 到设备 ── WebSocket 下发 lib = 设备路径
//! ```
//!
//! # 为什么必须 push 到设备
//!
//! `subsecond::apply_patch` 在 Android 上走 `android_memmap_dlopen(&table.lib)`：
//! 它 `std::fs::read(table.lib)` 读文件、写进 memfd 再 `android_dlopen_ext` 加载。
//! 这个 `read` 发生在**应用进程（设备上）**，所以 `jump_table.lib` 必须是设备上的路径，
//! push 过去是硬要求——不像桌面那样本机路径直接可用（dx 同样 push 到
//! `/data/local/tmp/dx/`，我们把前缀换成 `/data/local/tmp/rgpui/`）。
//!
//! # 为什么 patch 是完整重编而不是 thin 补丁
//!
//! 桌面的 thin 补丁靠 MSVC 链接器 + stub.o 只重链 tip crate；这套在 Android 的
//! clang/lld + ELF 上行不通（dx 的 native thin build 要 replay 整个 workspace，工程量大）。
//! 但 subsecond 加载的是**自包含 so**：它只需要新函数按符号名能取到地址，不关心补丁
//! 是不是「最小增量」。所以这里用完整的 `cargo ndk build` 重编 app so——慢几秒，语义正确。
//!
//! # devserver 地址怎么传给 app
//!
//! 桌面靠 `RGPUI_DEVSERVER_ADDR` 环境变量，Android app 进程拿不到 CLI 的环境。
//! 改为把地址写进 `/data/local/tmp/rgpui/devserver.addr` 再 push；app 侧的
//! `hot_reload::endpoint_from_env()` 在 Android 上读这个文件（见该模块）。配合
//! `adb reverse tcp:<port> tcp:<port>`，设备上的 `127.0.0.1:<port>` 就是主机 devserver。

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::adb;
use crate::dev::devserver::{ClientInfo, Server};
use crate::dev::fingerprint::{Analysis, Report, analyze, diff};
use crate::dev::jump;
use crate::dev::serve;
use crate::dev::symbols;
use crate::dev::watch::{self, Watcher};
use crate::install;

/// 设备和主机共用的一份约定：补丁 so 与地址文件的存放位置。
const DEVICE_DIR: &str = "/data/local/tmp/rgpui";
const DEVICE_PATCH: &str = "/data/local/tmp/rgpui/patch.so";
const DEVICE_ADDR: &str = "/data/local/tmp/rgpui/devserver.addr";

pub struct Options {
    /// cargo 的 `-p`（默认取当前目录的 crate 名）。
    pub package: Option<String>,
    /// Android 应用包名（用于 `am start/force-stop`），默认与 `package` 相同。
    pub app_id: Option<String>,
    /// 目标 ABI，如 `arm64-v8a`。
    pub abi: String,
    /// Android API level（传给 `cargo ndk -P`），默认 26。
    pub api: u32,
    /// 传给 `cargo ndk build` 的 features（默认 `hot-reload`）。
    pub features: String,
    pub port: u16,
    /// 盯哪些源码目录（空则默认 `./src`）。
    pub src: Vec<PathBuf>,
    pub interval: Duration,
    /// 只起服务、不自动 `am start`（手动起应用时用）。
    pub no_spawn: bool,
    /// 跳过开头的自动构建 + 安装 debug APK（复用设备上已装的包）。
    ///
    /// 默认每次启动都先跑一遍 `android build --profile dev --features <features>` + `install`，
    /// 保证设备里的 APK 与这次编译的基线 so 同源，改完代码直接重跑 `android dev` 也能热更新。
    pub no_install: bool,
    /// 是否保留 debug 调试符号（对应 `[android] debug_symbols`）。
    ///
    /// 默认 false 时与 `rgpui android build` 一致地传 `CARGO_PROFILE_DEV_DEBUG=0`，
    /// 保证基线 so 与已安装 APK 里的 so 代码布局完全一致（否则跳板表地址全错位）。
    pub debug_symbols: bool,
}

pub fn run(opts: Options) -> Result<()> {
    let root = std::env::current_dir().context("读不到当前目录")?;
    let state = root.join(".rgpui").join("android");
    std::fs::create_dir_all(&state).with_context(|| format!("建不了 {}", state.display()))?;

    preflight(&opts)?;

    // 先把设备里的 debug 包装成「当前源码」：热更新的跳板表地址来自这次编译的基线 so，
    // 若设备里装的 APK 来自旧源码，地址会整体错位（日志说装载成功但界面不变）。
    // 默认自动构建安装，等价于先跑 `android build --profile dev --features <features>` +
    // `android install`；只想秒起服务时用 `--no-install` 复用已装包。
    if !opts.no_install {
        let (mut cfg, _) = crate::config::load(&root)?;
        // 与后面基线 so 用同一组 ABI / platform_api：-P 不同会让 cargo 判成另一份产物，
        // 既多编一遍又可能让基线 so 与 APK 内的 so 代码布局不一致。
        cfg.android.abis = Some(vec![opts.abi.clone()]);
        cfg.android.platform_api = Some(opts.api);
        println!(
            "[android-dev] 构建并安装 debug APK（profile=dev, features={}）……",
            opts.features
        );
        crate::build::run(false, &cfg, Some(&opts.features), Some("dev"))
            .context("android dev 自动构建 debug APK 失败（可加 --no-install 复用已安装的包）")?;
        crate::install::run(false)
            .context("android dev 自动安装 debug APK 失败（可加 --no-install 复用已安装的包）")?;
    }

    // 先建设备目录、转发端口、写好地址文件，再起应用：应用只探测一次地址。
    if !adb::run_adb(&["shell", "mkdir", "-p", DEVICE_DIR])? {
        bail!("在设备上建 {DEVICE_DIR} 失败");
    }
    if !adb::run_adb(&[
        "reverse",
        &format!("tcp:{}", opts.port),
        &format!("tcp:{}", opts.port),
    ])? {
        bail!(
            "adb reverse tcp:{} 失败（设备连不上主机 devserver）",
            opts.port
        );
    }

    let bind = SocketAddr::from(([127, 0, 0, 1], opts.port));
    let server = Server::start(bind)?;
    println!(
        "[android-dev] devserver ws://{}（adb reverse 已转发）",
        server.addr()
    );

    let addr_file = state.join("devserver.addr");
    std::fs::write(&addr_file, format!("{}\n", server.endpoint()))
        .with_context(|| format!("写不了 {}", addr_file.display()))?;
    if !adb::run_adb(&["push", &addr_file.to_string_lossy(), DEVICE_ADDR])? {
        bail!("push 地址文件到 {DEVICE_ADDR} 失败");
    }
    println!(
        "[android-dev] 地址已推送：{} → {}",
        server.endpoint(),
        DEVICE_ADDR
    );

    // 首次构建基线 so：运行中的应用就是这套符号布局，跳板表的「旧地址」来自它。
    let baseline = build_so(&opts, &state, "baseline")?;
    let baseline_copy = state.join("app.so");
    std::fs::copy(&baseline, &baseline_copy).with_context(|| {
        format!(
            "复制 {} → {} 失败",
            baseline.display(),
            baseline_copy.display()
        )
    })?;
    let old = symbols::load_elf(&baseline_copy)?;
    jump::main_elf_address(&baseline_copy)
        .with_context(|| format!("基线 {} 不能当热更新基线", baseline_copy.display()))?;
    println!(
        "[android-dev] 基线：{} · {} 个符号",
        baseline_copy.display(),
        old.symbols.len()
    );

    let app_id = opts
        .app_id
        .clone()
        .or_else(|| opts.package.clone())
        .unwrap_or_else(|| install::crate_name().unwrap_or_default());
    if !opts.no_spawn && !app_id.is_empty() {
        start_app(&app_id)?;
    }

    println!("[android-dev] 等应用连接（需在 connect() 前调 ensure_aslr_anchor）……");
    let client = wait_for_client(&server, Duration::from_secs(120));
    match &client {
        Some(client) => println!("[android-dev] 已接上：{}", client.summary()),
        None => eprintln!(
            "[android-dev] 120 秒没等到应用。补丁会在它连上后照常下发；\
             检查应用是否带 hot-reload feature 打包、是否调了 connect()、logcat 里的 ASLR 锚点是否非零。"
        ),
    }

    let dirs = if opts.src.is_empty() {
        watch::default_dirs(&root)
    } else {
        opts.src.clone()
    };
    let mut watcher = Watcher::new(dirs.clone())?;
    let mut fingerprints = fingerprint_baseline(&dirs);
    println!(
        "[android-dev] 盯 {} 个源码文件，保存即打补丁（结构改动需重装 APK）。Ctrl+C 退出。",
        fingerprints.len()
    );

    loop {
        std::thread::sleep(opts.interval);

        let changed = watcher.tick();
        if changed.is_empty() {
            continue;
        }
        // 去抖：编辑器一次保存常产生一串 mtime，等安静下来再动手。
        loop {
            std::thread::sleep(Duration::from_millis(300));
            if watcher.tick().is_empty() {
                break;
            }
        }

        println!("\n[android-dev] 检测到改动：{}", watch::describe(&changed));
        let mut report = Report::default();
        let mut updates = Vec::new();
        for path in &changed {
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let Ok(source) = std::fs::read_to_string(path) else {
                continue;
            };
            let Ok(new) = analyze(&source) else {
                continue;
            };
            let entry = fingerprints
                .entry(path.clone())
                .or_insert_with(|| analyze("").expect("空源码可解析"));
            merge_report(&mut report, diff(entry, &new));
            updates.push((path.clone(), new));
        }
        if report.needs_restart() {
            for change in &report.structural {
                println!(
                    "  ↻ {}：{}（要重装 APK，实体状态会丢）",
                    change.slot.display(),
                    change.verb
                );
            }
            println!(
                "[android-dev] 结构改动不能热补丁：停止本命令后重新运行 `rgpui android dev` \
                 （会自动重装 debug APK 并重启应用）。"
            );
            continue;
        }
        if report.is_silent() {
            println!("[android-dev] 内容没变，跳过（多半是编辑器临时写入）");
            continue;
        }
        let Some(client) = server.patchable() else {
            eprintln!("[android-dev] 跳过：没有可补丁的应用（未连接 / aslr 为 0）");
            continue;
        };
        match rebuild_and_send(&opts, &state, &server, client, &old) {
            Ok(()) => commit_fingerprints(&mut fingerprints, updates),
            Err(error) => {
                eprintln!("[android-dev] 补丁失败：{error:#}（指纹保留，下次保存会重试）")
            }
        }
    }
}

/// 起应用：强制停旧实例再 start。Activity 与 `run` 命令一致。
fn start_app(package: &str) -> Result<()> {
    let activity = format!("{package}/launcher.rgpui.RgpuiInputActivity");
    let _ = adb::run_adb(&["shell", "am", "force-stop", package]);
    std::thread::sleep(Duration::from_millis(500));
    if !adb::run_adb(&["shell", "am", "start", "-n", &activity])? {
        bail!("adb shell am start {activity} 失败");
    }
    println!("[android-dev] 已启动 {activity}");
    Ok(())
}

/// 构建 app so（带 hot-reload feature，不 strip），返回产物路径。
///
/// `cargo ndk -t <abi> -o <state>/<tag> build -p <pkg>` 的产物在
/// `<state>/<tag>/<abi>/lib<pkg>.so`；用扫描代替拼名字，避免 `-`/`_` 差异。
fn build_so(opts: &Options, state: &Path, tag: &str) -> Result<PathBuf> {
    let out = state.join(tag);
    let args = build_so_args(opts, &out);

    // 与 `rgpui android build` 保持同一套 dev 编译参数：不生成 DWARF、只编 --lib，
    // 这样 cargo 会复用同一产物，基线 so 与已装 APK 内 so 的函数地址才对得上。
    let mut cmd = Command::new("cargo");
    cmd.args(&args);
    if !opts.debug_symbols {
        cmd.env("CARGO_PROFILE_DEV_DEBUG", "0");
    }
    let status = cmd
        .status()
        .context("cargo ndk 启动失败（需要安装 cargo-ndk）")?;
    if !status.success() {
        bail!("cargo ndk build 失败（tag={tag}）");
    }
    find_so_in(&out.join(&opts.abi))
        .with_context(|| format!("{} 下没找到 .so（cargo ndk 产物）", out.display()))
}

/// 组装 `cargo ndk build` 参数。
///
/// 必须带 `--lib`：Android 应用入口在 cdylib 的 `android_main`，而 bin target 的占位
/// `fn main` 会与 `rgpui-android` 导出的 ASLR 锚点 `main` 冲突导致链接失败（新模板
/// 同时生成 bin 与 lib，不带 `--lib` 必现）。
fn build_so_args(opts: &Options, out: &Path) -> Vec<String> {
    let mut args = vec![
        "ndk".to_string(),
        "-t".to_string(),
        opts.abi.clone(),
        "-P".to_string(),
        opts.api.to_string(),
        "-o".to_string(),
        out.to_string_lossy().to_string(),
        "build".to_string(),
        "--lib".to_string(),
    ];
    // 与 `android build --profile dev` 用同一个 -p（当前 crate），cargo 才会复用同一份产物。
    let package = opts
        .package
        .clone()
        .or_else(|| crate::install::crate_name().ok());
    if let Some(package) = package {
        args.push("-p".to_string());
        args.push(package);
    }
    args.push("--features".to_string());
    args.push(opts.features.clone());
    args
}

fn find_so_in(dir: &Path) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|e| e.to_str()) == Some("so"))
        .collect();
    found.sort();
    found.into_iter().next()
}

/// 一次完整补丁：重编 so → push 到设备 → 生成 ELF 跳板表 → 下发。
fn rebuild_and_send(
    opts: &Options,
    state: &Path,
    server: &Server,
    client: ClientInfo,
    old: &symbols::SymbolTable,
) -> Result<()> {
    let patch = build_so(opts, state, "patch")?;

    // 锚点必须三个字段同源：map 两侧的 st_value + 各自 so 里 main 的 st_value。
    let new = symbols::load_elf(&patch)?;
    let aslr_reference = jump::main_elf_address(&state.join("app.so"))?;
    let new_base_address = jump::main_elf_address(&patch)?;

    // 关键：push 到设备，且把 jump_table.lib 改写成设备路径。
    // subsecond 在应用进程里 read 这个路径，写主机路径必定失败。
    if !adb::run_adb(&["push", &patch.to_string_lossy(), DEVICE_PATCH])? {
        bail!("push {} 到 {DEVICE_PATCH} 失败", patch.display());
    }
    let table = jump::native(
        Path::new(DEVICE_PATCH),
        old,
        &new,
        aslr_reference,
        new_base_address,
    )?;

    let text = serde_json::to_string(&serve::payload(&table, client.pid))?;
    // 留一份本机副本便于核对；注意它记的是设备路径（subsecond 真正用的）。
    let _ = std::fs::write(state.join("last-jump.json"), &text);

    let sent = server.send_to(client.pid, &text);
    println!(
        "[android-dev] 补丁已下发：跳板 {} 条 · so {} KB · {} → {} · {sent} 个连接",
        table.map.len(),
        std::fs::metadata(&patch)
            .map(|m| m.len() / 1024)
            .unwrap_or(0),
        patch.file_name().unwrap_or_default().to_string_lossy(),
        DEVICE_PATCH,
    );
    if sent == 0 {
        bail!("没有一个连接收到补丁（应用刚断开？）");
    }
    Ok(())
}

/// 启动前的人话预检。缺工具早失败胜过等应用 120 秒。
fn preflight(opts: &Options) -> Result<()> {
    if adb::find_adb().is_none() {
        bail!("adb 未找到：装 platform-tools 或设置 ANDROID_HOME");
    }
    // `adb devices` 没有设备时也返回 exit 0（只打印 "List of devices attached"），
    // 必须看输出里有没有真正的 `device` 行，否则会拖到第一次 adb push 才失败。
    let devices = adb::adb_output(&["devices"]).unwrap_or_default();
    if !devices
        .lines()
        .skip(1)
        .any(|line| line.split_whitespace().nth(1) == Some("device"))
    {
        bail!("没有已连接的 Android 设备（adb devices 里没有 `device` 行）");
    }
    let status = Command::new("cargo")
        .args(["ndk", "--version"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    match status {
        Ok(status) if status.success() => {}
        _ => bail!("cargo ndk 不可用（cargo install cargo-ndk）"),
    }
    if opts.features.is_empty() {
        eprintln!("[preflight] features 为空：应用可能没开 hot-reload 埋点，补丁下发后会静默无效");
    }
    Ok(())
}

fn wait_for_client(server: &Server, timeout: Duration) -> Option<ClientInfo> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(client) = server.patchable() {
            return Some(client);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

fn fingerprint_baseline(dirs: &[PathBuf]) -> HashMap<PathBuf, Analysis> {
    watch::rust_files(dirs)
        .into_iter()
        .filter_map(|path| {
            let source = std::fs::read_to_string(&path).ok()?;
            let analysis = analyze(&source).ok()?;
            Some((path, analysis))
        })
        .collect()
}

fn merge_report(into: &mut Report, more: Report) {
    into.structural.extend(more.structural);
    into.bodies.extend(more.bodies);
}

fn commit_fingerprints(
    fingerprints: &mut HashMap<PathBuf, Analysis>,
    updates: Vec<(PathBuf, Analysis)>,
) {
    for (path, analysis) in updates {
        fingerprints.insert(path, analysis);
    }
}

#[cfg(test)]
mod tests {
    use super::{DEVICE_PATCH, Options, find_so_in};
    use crate::dev::jump;
    use crate::dev::serve::payload;
    use crate::dev::symbols::SymbolTable;
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    #[test]
    fn find_so_picks_the_only_shared_object() {
        let dir = std::env::temp_dir().join(format!("rgpui-android-so-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let expected = dir.join("libhello_mobile.so");
        let _ = std::fs::write(&expected, b"so");
        let _ = std::fs::write(dir.join("not-a-so.txt"), b"x");
        assert_eq!(find_so_in(&dir), Some(expected));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `android dev` 构建基线/patch so 必须只编 lib：带 bin 会与 ASLR 锚点 `main` 重复符号。
    #[test]
    fn build_so_args_only_build_lib() {
        let opts = Options {
            package: Some("demo".into()),
            app_id: None,
            abi: "arm64-v8a".into(),
            api: 26,
            features: "hot-reload".into(),
            port: 9898,
            src: Vec::new(),
            interval: Duration::from_millis(250),
            no_spawn: true,
            no_install: true,
            debug_symbols: false,
        };
        let args = super::build_so_args(&opts, Path::new("out"));
        assert!(
            args.windows(2).any(|w| w == ["build", "--lib"]),
            "cargo ndk 必须带 --lib：{args:?}"
        );
        assert!(args.windows(2).any(|w| w == ["-p", "demo"]));
        assert!(args.windows(2).any(|w| w == ["--features", "hot-reload"]));
    }

    /// 锁住整个下发链路最关键的一条契约：subsecond 在**设备上** read `table.lib`，
    /// 所以序列化下发后 `jump_table.lib` 必须是设备路径，绝不能是主机构建路径。
    #[test]
    fn payload_carries_device_path_not_host_path() {
        let old = SymbolTable {
            symbols: HashMap::from([("render".into(), 0x1000u64), ("main".into(), 0x2000)]),
            publics: 2,
            data: 0,
        };
        let new = SymbolTable {
            symbols: HashMap::from([("render".into(), 0x3000u64), ("main".into(), 0x4000)]),
            publics: 2,
            data: 0,
        };
        let table = jump::native(Path::new(DEVICE_PATCH), &old, &new, 0x2000, 0x4000)
            .expect("两个锚点非零，能建表");
        let json = payload(&table, Some(42));
        assert_eq!(
            json["HotReload"]["jump_table"]["lib"], DEVICE_PATCH,
            "下发的 lib 必须是设备路径，否则 subsecond 在设备上读不到补丁 so"
        );
        assert_eq!(
            json["HotReload"]["jump_table"]["map"]["4096"], 0x3000u64,
            "旧地址 0x1000 → 新地址 0x3000"
        );
        assert_eq!(json["HotReload"]["for_pid"], 42);
    }

    #[test]
    fn no_so_returns_none() {
        let dir = std::env::temp_dir().join(format!("rgpui-android-empty-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        assert_eq!(find_so_in(&PathBuf::from(&dir)), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
