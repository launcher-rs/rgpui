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
//! # 还没做的（下一步）
//!
//! - 判定「结构改动 → 重启」：现在任何改动都尝试打补丁，链接/装载失败会打印出来但不重启。
//!   收编 `rgpui-hot-guard` 的指纹判定后，改签名/字段会走「杀进程重起」，而不是送到
//!   应用里在 `view type must match` 上 abort。

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::devserver::{ClientInfo, Server};
use crate::jump;
use crate::shim;
use crate::symbols;
use crate::thin;
use crate::watch::{self, Watcher};

pub struct Options {
    pub package: Option<String>,
    pub bin: Option<String>,
    pub profile: String,
    pub features: String,
    pub port: u16,
    pub src: Vec<PathBuf>,
    pub interval: Duration,
    /// 直接用这个 exe 当基线（跳过首次胖构建），仍然会在改动时重新构建补丁。
    pub exe: Option<PathBuf>,
    /// 不启动应用（手动跑一个已配置好 `RGPUI_DEVSERVER_ADDR` 的进程）。
    pub no_spawn: bool,
}

pub fn run(opts: Options) -> Result<()> {
    let root = std::env::current_dir().context("读不到当前目录")?;
    let state = root.join(".rgpui");
    std::fs::create_dir_all(&state).with_context(|| format!("建不了 {}", state.display()))?;

    // 先起服务再起应用：应用的 connect() 只探测一次，服务没起来就直接放弃了。
    let bind: SocketAddr = SocketAddr::from(([127, 0, 0, 1], opts.port));
    let server = Server::start(bind)?;
    println!("[serve] devserver 监听 ws://{}/_dioxus", server.addr());

    let (baseline_exe, _) = prepare_baseline(&opts, &state)?;
    println!("[serve] 基线：{}", baseline_exe.display());

    let mut app = if opts.no_spawn {
        None
    } else {
        Some(spawn_app(&baseline_exe, &server, &root)?)
    };

    println!("[serve] 等应用连接（它需要调 rgpui::hot_reload::connect()）……");
    let client = wait_for_client(&server, &mut app, Duration::from_secs(120));
    match client {
        Some(client) => println!("[serve] 已接上：{}", client.summary()),
        None => eprintln!(
            "[serve] 还没等到应用（120 秒）。补丁会在它连上后照常下发；\
             检查应用是否调了 connect()、以及 RGPUI_DEVSERVER_ADDR 是否被覆盖。"
        ),
    }

    let dirs = if opts.src.is_empty() {
        watch::default_dirs(&root)
    } else {
        opts.src.clone()
    };
    let mut watcher = Watcher::new(dirs.clone())?;
    println!(
        "[serve] 盯 {} 个目录：{}",
        dirs.len(),
        dirs.iter()
            .map(|dir| dir.display().to_string())
            .collect::<Vec<_>>()
            .join("、")
    );
    println!("[serve] 保存源码即打补丁。Ctrl+C 退出（应用进程需要手动关）。");

    loop {
        std::thread::sleep(opts.interval);

        if let Some(child) = app.as_mut() {
            if let Some(status) = child.try_wait().context("查询应用进程状态失败")? {
                eprintln!("[serve] 应用已退出（{status}），停止监听");
                return Ok(());
            }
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

        println!("\n[serve] 检测到改动：{}", watch::describe(&changed));
        let Some(client) = server.patchable() else {
            eprintln!("[serve] 跳过：没有可补丁的应用（未连接，或 aslr_reference 为 0）");
            continue;
        };
        match rebuild_and_send(&opts, &state, &server, client) {
            Ok(()) => {}
            Err(error) => eprintln!("[serve] 补丁失败：{error:#}"),
        }
    }
}

/// 把「运行中的那份 exe/pdb」定下来。
///
/// 给了 `--exe` 就直接复制它；否则先跑一次胖构建。
fn prepare_baseline(opts: &Options, state: &Path) -> Result<(PathBuf, PathBuf)> {
    let source = match &opts.exe {
        Some(exe) => exe.clone(),
        None => {
            println!("[serve] 首次胖构建（抓链接参数，之后复用）……");
            let probe = shim::probe(&probe_options(opts))?;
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
    Ok((exe, pdb))
}

fn spawn_app(exe: &Path, server: &Server, root: &Path) -> Result<Child> {
    Command::new(exe)
        .current_dir(root)
        .env("RGPUI_DEVSERVER_ADDR", server.endpoint())
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .with_context(|| format!("起不了 {}", exe.display()))
}

/// 轮询等第一个「有 aslr_reference 的客户端」；应用中途退出了就不再等。
fn wait_for_client(
    server: &Server,
    app: &mut Option<Child>,
    timeout: Duration,
) -> Option<ClientInfo> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(client) = server.patchable() {
            return Some(client);
        }
        if let Some(child) = app.as_mut()
            && child.try_wait().ok().flatten().is_some()
        {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

fn probe_options(opts: &Options) -> shim::ProbeOptions {
    shim::ProbeOptions {
        package: opts.package.clone(),
        bin: opts.bin.clone(),
        profile: opts.profile.clone(),
        features: opts.features.clone(),
        real_linker: None,
        keep_objects: true,
    }
}

/// 一次完整补丁：编译 → thin 链接 → 跳板表 → 下发。
fn rebuild_and_send(
    opts: &Options,
    state: &Path,
    server: &Server,
    client: ClientInfo,
) -> Result<()> {
    let aslr = client
        .aslr_reference
        .filter(|value| *value > 0)
        .context("客户端上报的 aslr_reference 是 0（exe 没导出 main？）")?;

    let probe = shim::probe(&probe_options(opts))?;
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
    )?;
    if !outcome.success {
        bail!(
            "thin 链接失败（tip 对象 {} 个，缺失符号 {} 个）",
            outcome.tip_objects,
            outcome.missing
        );
    }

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
    println!(
        "[serve] 补丁已下发：跳板 {} 条 · dll {} KB · {} 字节 · {} 个连接",
        table.map.len(),
        std::fs::metadata(&dll).map(|m| m.len() / 1024).unwrap_or(0),
        text.len(),
        sent
    );
    if sent == 0 {
        bail!("没有一个连接收到补丁（应用刚断开？）");
    }
    Ok(())
}

/// `{"HotReload":{…}}`：字段与 `dioxus_devtools_types::HotReloadMsg` 一一对应。
fn payload(table: &jump::JumpTable, pid: Option<u32>) -> serde_json::Value {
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
    use super::payload;
    use crate::jump::JumpTable;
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
}
