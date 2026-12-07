//! `dev` 模式：预检 + 起 dx + 边跑边判定。
//!
//! 之前是「终端 A 跑 dx、终端 B 跑守卫」两条命令，容易只开一条；现在合成一条：
//!
//! ```text
//! rgpui-hot-guard dev --package showcase --bin form_gallery
//! ```
//!
//! 起 dx 之前先做四项预检，命中的都是「白等一场构建」或「补丁根本收不到」的类型：
//!
//! 1. `dx` 能不能用（版本至少得 0.7.10，热补丁才有）；
//! 2. 项目 `[features] hot-reload` 有没有把开关转发给 `rgpui/hot-reload`
//!    （dx 的 `--features` 作用在 `--package` 上，不转发等于没开）；
//! 3. `[profile.rgpui-hot]` 有没有 `inherits = "dev"`（丢掉 `debug_assertions`，
//!    框架里所有补丁埋点会被 cfg 掉）；
//! 4. 应用有没有在启动时调用 `connect()` / `connect_at()`；
//! 5. devserver 端口有没有被残留的 dx 占着。
//!
//! 起来以后 `Watch` 在主循环里跟着跑，保存时直接给判定（见 [`crate::watch`]）。
//!
//! # 为什么本进程要替 dx 重建
//!
//! 判定为「不能热补丁」时，dx 仍会把补丁发下来，装载后应用在 `view type must match`
//! 上 panic 并 abort（实测 exit code `0xc0000409`）。dx 自己有个 `r` 键能做重建，
//! 但本进程给 dx 传了 `--interactive false`（否则 dx 的全屏 TUI 会盖掉这里的输出），
//! 而 `dioxus-cli` 在非交互分支里 `Output::wait()` 直接 `pending()`——键盘事件一个都不读。
//! 外面也没有开关能在构建途中撤销一次补丁，所以只能杀进程树再重起：见 [`restart_dx`]。
//!
//! # 为什么不自己编译补丁
//!
//! 补丁机器码由 dx 的补丁编译器产出（增量 cargo + 链接 dylib + 抽 jump table，
//! 逻辑在 `dioxus-cli` 内部且无 lib target）；`dx tools hotpatch` 在 Windows 上
//! 又因选错链接器跑不通。所以这里只负责「别让它白跑」和「说清楚发生了什么」。

use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use anyhow::Result;

use crate::proc::output_with_timeout;
use crate::watch::Watch;

pub struct Options {
    pub package: Option<String>,
    pub bin: Option<String>,
    pub port: u16,
    pub addr: String,
    pub profile: String,
    pub features: String,
    pub open: bool,
    pub dry_run: bool,
    pub passthrough: Vec<String>,
    /// 显式指定的源码目录；空则用目标 crate 的 `src/`。
    pub src: Vec<PathBuf>,
    pub interval: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Level {
    Ok,
    Warn,
    Fail,
}

struct Check {
    name: &'static str,
    level: Level,
    detail: String,
    fix: Option<String>,
}

impl Check {
    fn ok(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            level: Level::Ok,
            detail: detail.into(),
            fix: None,
        }
    }
    fn warn(name: &'static str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            name,
            level: Level::Warn,
            detail: detail.into(),
            fix: Some(fix.into()),
        }
    }
    fn fail(name: &'static str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            name,
            level: Level::Fail,
            detail: detail.into(),
            fix: Some(fix.into()),
        }
    }
}

/// 真正要跑的那个 crate。
struct Target {
    dir: PathBuf,
    name: String,
    manifest: toml::Value,
}

pub fn run(opts: Options) -> Result<()> {
    let project_dir = std::env::current_dir()?;
    let root_manifest = read_manifest(&project_dir.join("Cargo.toml"));
    let target = resolve_target(
        &project_dir,
        root_manifest.as_ref(),
        opts.package.as_deref(),
    )?;

    // 源码目录：显式给了就听显式的，否则盯目标 crate 的 src。
    let src_dirs = if opts.src.is_empty() {
        vec![target.dir.join("src")]
    } else {
        opts.src.clone()
    };

    let mut checks = vec![
        check_dx(),
        check_features(&target),
        check_profile(root_manifest.as_ref(), &target),
        check_connect_call(&target),
        check_port(&opts.addr, opts.port),
    ];
    checks.sort_by_key(|check| std::cmp::Reverse(check.level));

    let mut failed = false;
    println!("rgpui 热更新：预检");
    for check in &checks {
        let label = match check.level {
            Level::Ok => "✅",
            Level::Warn => "⚠️ ",
            Level::Fail => {
                failed = true;
                "❌"
            }
        };
        println!("{label} {} {}", check.name, check.detail);
        if let Some(fix) = &check.fix {
            println!("     → {fix}");
        }
    }
    println!();

    if failed {
        anyhow::bail!("预检未通过：先按上面的建议修，再启动 dx（省得白等一场构建）");
    }

    let args = dx_args(&target.name, &opts);
    println!("$ dx {}", args.join(" "));
    println!(
        "冷启动会全量编译（实测数分钟）；之后每次保存只增量编译 tip crate。\n\
         只改函数体或 const 的值才出补丁；改签名/字段/static/增删条目时会自动重启 dx 重建（窗口重起、实体状态会丢）。\n"
    );

    let mut watch = Watch::new(src_dirs, opts.interval)?;
    // dev 里没有人能按 r（dx 收到 --interactive false 后不读键盘），所以由本进程替它重建。
    watch.set_auto_restart(true);
    watch.print_baseline();
    println!("等待保存...（Ctrl+C 退出；判定为「不能补丁」时本进程会重启 dx 做干净重建）\n");

    if opts.dry_run {
        println!("--dry-run：只做预检与命令行解析，不启动 dx。");
        return Ok(());
    }

    let mut child = spawn_dx(&args)?;
    println!("dx 已启动（pid {}）\n", child.id());
    loop {
        if watch.tick()? {
            restart_dx(&mut child, &args, &opts.addr, opts.port)?;
            continue;
        }
        if let Some(status) = child.try_wait()? {
            println!("\ndx 已退出（{status}），热更新会话结束");
            break;
        }
        std::thread::sleep(watch.interval());
    }
    Ok(())
}

/// 检测到「不能补丁」的结构性改动时，杀掉 dx 并重起一次，改走干净重建。
///
/// 为什么不是「让 dx 别发这次补丁」：补丁的编译与下发全在 `dioxus-cli` 内部
/// （无 lib target，`dx tools hotpatch` 在 Windows 又选错链接器），外部没有任何
/// 开关能在构建途中取消一次补丁。杀进程树是唯一可靠的阻断方式——顺带杀掉它
/// 拉起的应用，于是重起的 dx 从零构建、不存在可补丁的对照镜像。
fn restart_dx(child: &mut Child, args: &[String], addr: &str, port: u16) -> Result<()> {
    println!("\n→ 重启 dx：这些改动发成补丁会让应用 panic 退出（view type must match → abort）");
    crate::proc::kill_tree(child);
    // 杀掉之后必须回收，否则句柄一直挂着。
    let _ = child.wait();

    if !wait_port_free(addr, port, Duration::from_secs(5)) {
        println!("  ⚠️  {addr}:{port} 仍被占用，新 dx 可能绑不上；必要时 taskkill /F /IM dx.exe");
    }

    let new = spawn_dx(args)?;
    println!(
        "→ dx 已重启（pid {}），正在干净重建；窗口会重新起来，实体状态会丢\n",
        new.id()
    );
    *child = new;
    Ok(())
}

/// 等 devserver 端口释放；等到返回 true，超时返回 false（不阻塞重启）。
fn wait_port_free(addr: &str, port: u16, timeout: Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        let socket = format!("{addr}:{port}")
            .to_socket_addrs()
            .ok()
            .and_then(|mut sockets| sockets.next());
        let Some(socket) = socket else {
            return true;
        };
        if TcpStream::connect_timeout(&socket, Duration::from_millis(200)).is_err() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

fn spawn_dx(args: &[String]) -> Result<Child> {
    // stdout/stderr 直通，本进程的判定也和 dx 日志打到同一屏。
    // stdin 保留继承只为 Ctrl+C；dx 收到 `--interactive false` 后不读键盘事件
    // （`Output::wait()` 直接 pending），所以这里没有「按 r 重建」这回事。
    Ok(Command::new("dx")
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()?)
}

fn dx_args(package: &str, opts: &Options) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "serve".into(),
        "--hot-patch".into(),
        "--platform".into(),
        "server".into(),
        "--interactive".into(),
        "false".into(),
        "--addr".into(),
        opts.addr.clone(),
        "--port".into(),
        opts.port.to_string(),
        "--package".into(),
        package.to_string(),
        "--features".into(),
        opts.features.clone(),
        "--profile".into(),
        opts.profile.clone(),
        "--open".into(),
        if opts.open { "true" } else { "false" }.into(),
    ];
    if let Some(bin) = &opts.bin {
        args.push("--bin".into());
        args.push(bin.clone());
    }
    args.extend(opts.passthrough.iter().cloned());
    args
}

fn check_dx() -> Check {
    match output_with_timeout("dx", &["--version"], Duration::from_secs(15)) {
        Some(out) if out.success() => {
            let version = out.merged();
            let version = version.lines().next().unwrap_or("").trim().to_string();
            Check::ok("dx", version)
        }
        Some(_) => Check::fail(
            "dx",
            "`dx --version` 返回非 0",
            "重装：cargo install dioxus-cli --locked（需 0.7.10+，本机实测 0.8.0-alpha.4 可用）",
        ),
        None => Check::fail(
            "dx",
            "找不到 dx 或 15 秒未响应",
            "安装：cargo install dioxus-cli --locked；装完 `dx --version` 自查",
        ),
    }
}

/// `hot-reload` 必须由项目自己的 `[features]` 转发给 rgpui。
///
/// 直接把 `features = ["hot-reload"]` 写到 rgpui 依赖行上也能跑，但那样 rgpui
/// 永远带这个 feature，release 也甩不掉。
fn check_features(target: &Target) -> Check {
    let features = target.manifest.get("features").and_then(|f| f.as_table());
    let forwards = features
        .and_then(|f| f.get("hot-reload"))
        .and_then(|v| v.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|item| item.as_str())
                .any(|item| item == "rgpui/hot-reload")
        });

    let inline = ["dependencies", "dev-dependencies"]
        .iter()
        .filter_map(|table| target.manifest.get(*table))
        .filter_map(|deps| deps.get("rgpui"))
        .filter_map(|dep| dep.get("features"))
        .filter_map(|f| f.as_array())
        .any(|list| {
            list.iter()
                .filter_map(|item| item.as_str())
                .any(|item| item == "hot-reload")
        });

    if inline {
        return Check::warn(
            "hot-reload feature",
            "rgpui 依赖行里内联了 features = [\"hot-reload\"]",
            "改成依赖行只留 default-features = false，开关走 [features] hot-reload = [\"rgpui/hot-reload\"]，否则 release 也带这个 feature",
        );
    }
    match forwards {
        Some(true) => Check::ok("hot-reload feature", "已转发到 rgpui/hot-reload"),
        Some(false) => Check::fail(
            "hot-reload feature",
            "[features] 里有 hot-reload 但没指向 rgpui/hot-reload",
            "改成：hot-reload = [\"rgpui/hot-reload\"]",
        ),
        None => Check::fail(
            "hot-reload feature",
            "清单里没有 [features] hot-reload",
            "加一段：\n       [features]\n       hot-reload = [\"rgpui/hot-reload\"]\n       （dx 的 --features 作用在 --package 上，必须由项目自己转发）",
        ),
    }
}

/// `[profile.rgpui-hot]` 必须 `inherits = "dev"`。
fn check_profile(root: Option<&toml::Value>, target: &Target) -> Check {
    let profile_of = |manifest: &toml::Value| {
        manifest
            .get("profile")
            .and_then(|p| p.get("rgpui-hot"))
            .cloned()
    };
    let Some(profile) = root
        .and_then(profile_of)
        .or_else(|| profile_of(&target.manifest))
    else {
        return Check::fail(
            "profile rgpui-hot",
            "没有 [profile.rgpui-hot]",
            "在工作区根 Cargo.toml 加：\n       [profile.rgpui-hot]\n       inherits = \"dev\"\n       debug = 0\n       incremental = true",
        );
    };
    let inherits = profile
        .get("inherits")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if inherits == "dev" {
        Check::ok(
            "profile rgpui-hot",
            "inherits = dev（保住 debug_assertions）",
        )
    } else {
        Check::fail(
            "profile rgpui-hot",
            format!("inherits = {inherits:?}，不是 dev"),
            "subsecond 只在调试构建下换补丁，profile 必须继承 dev",
        )
    }
}

/// 应用得在启动时调用一次 `connect()` / `connect_at()`，否则补丁没人接收。
fn check_connect_call(target: &Target) -> Check {
    let src = target.dir.join("src");
    match find_connect_call(&src) {
        Some(path) => {
            let shown = path.strip_prefix(&target.dir).unwrap_or(&path);
            Check::ok("接收端", format!("{} 里有 connect 调用", shown.display()))
        }
        None => Check::fail(
            "接收端",
            format!("{} 的 src 里没有 hot_reload::connect", target.name),
            "在 App 启动回调里调一次：rgpui::hot_reload::connect();（自建 devserver 用 connect_at）",
        ),
    }
}

fn find_connect_call(src: &Path) -> Option<PathBuf> {
    let mut stack = vec![src.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name != "target" && !name.starts_with('.') {
                    stack.push(path);
                }
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            if text.contains("hot_reload::connect") || text.contains("connect_at(") {
                return Some(path);
            }
        }
    }
    None
}

/// 端口被占多半是上一次的 dx 没退干净（实测残留进程会让新实例直接绑定失败）。
fn check_port(addr: &str, port: u16) -> Check {
    let socket = format!("{addr}:{port}")
        .to_socket_addrs()
        .ok()
        .and_then(|mut sockets| sockets.next());
    let Some(socket) = socket else {
        return Check::fail(
            "devserver 端口",
            format!("地址无法解析：{addr}:{port}"),
            "用 --addr 127.0.0.1",
        );
    };
    match TcpStream::connect_timeout(&socket, Duration::from_millis(300)) {
        Ok(_) => Check::warn(
            "devserver 端口",
            format!("{addr}:{port} 已被占用"),
            "多半是残留的 dx：Windows 上 taskkill /F /IM dx.exe；或换 --port",
        ),
        Err(_) => Check::ok("devserver 端口", format!("{addr}:{port} 空闲")),
    }
}

fn read_manifest(path: &Path) -> Option<toml::Value> {
    let text = std::fs::read_to_string(path).ok()?;
    toml::from_str(&text).ok()
}

/// 解析目标 crate：当前目录是 crate 就直接用；是 workspace 根就按 `--package`
/// 在 members 里找同名 crate（rgpui 仓库根就是这种，showcase 在 `examples/showcase`）。
fn resolve_target(
    project_dir: &Path,
    root: Option<&toml::Value>,
    wanted: Option<&str>,
) -> Result<Target> {
    let package_name = |manifest: &toml::Value| -> Option<String> {
        manifest
            .get("package")?
            .get("name")?
            .as_str()
            .map(str::to_string)
    };

    if let Some(manifest) = root
        && let Some(name) = package_name(manifest)
        && wanted.is_none_or(|want| want == name)
    {
        return Ok(Target {
            dir: project_dir.to_path_buf(),
            name,
            manifest: manifest.clone(),
        });
    }

    if let Some(manifest) = root
        && let Some(members) = manifest
            .get("workspace")
            .and_then(|w| w.get("members"))
            .and_then(|m| m.as_array())
    {
        let mut found: Vec<Target> = Vec::new();
        for member in members.iter().filter_map(|m| m.as_str()) {
            let dir = project_dir.join(member);
            let Some(member_manifest) = read_manifest(&dir.join("Cargo.toml")) else {
                continue;
            };
            let Some(name) = package_name(&member_manifest) else {
                continue;
            };
            if wanted.is_none_or(|want| want == name) {
                found.push(Target {
                    dir,
                    name,
                    manifest: member_manifest,
                });
            }
        }
        match (found.len(), wanted) {
            (1, _) => return Ok(found.remove(0)),
            (0, Some(want)) => {
                anyhow::bail!("workspace 里找不到 package `{want}`（检查 members 列表）")
            }
            (0, None) => anyhow::bail!(
                "当前是 workspace 根但没能确定目标 crate：用 --package 指定（如 --package showcase）"
            ),
            (_, Some(want)) => anyhow::bail!("package `{want}` 在 members 里重名"),
            (_, None) => anyhow::bail!(
                "workspace 里候选 crate 不止一个：用 --package 指定（如 --package showcase）"
            ),
        }
    }

    match wanted {
        Some(want) => anyhow::bail!("当前目录既不是 crate 也不含它：找不到 package `{want}`"),
        None => anyhow::bail!("当前目录没有 Cargo.toml，或清单里缺 [package]"),
    }
}

#[cfg(test)]
mod tests {
    use super::{Options, dx_args};
    use std::time::Duration;

    fn opts() -> Options {
        Options {
            package: None,
            bin: Some("form_gallery".into()),
            port: 9911,
            addr: "127.0.0.1".into(),
            profile: "rgpui-hot".into(),
            features: "hot-reload".into(),
            open: false,
            dry_run: true,
            passthrough: vec!["--verbose".into()],
            src: Vec::new(),
            interval: Duration::from_millis(300),
        }
    }

    #[test]
    fn builds_expected_dx_command() {
        assert_eq!(
            dx_args("showcase", &opts()).join(" "),
            "serve --hot-patch --platform server --interactive false --addr 127.0.0.1 --port 9911 \
             --package showcase --features hot-reload --profile rgpui-hot --open false \
             --bin form_gallery --verbose"
        );
    }
}
