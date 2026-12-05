//! 真正的热加载实现：仅在 `debug_assertions` 且启用 `hot-reload` feature 时编译。
//!
//! 后台线程监听热模块源码；变化时只编译那一个小 crate，把产物复制到带序号的
//! 影子文件，再加载、校验、通过通道交给 UI 线程。UI 线程只做一次 `Arc` 替换，
//! 任何旧模块都等到最后一个引用释放后才卸载。

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hot_reload_abi::{HOT_ABI_VERSION, HOT_OK, HOT_SCHEMA, HotFrame};
use libloading::Library;

use crate::{ReloadEvent, ViewData, decode_frame, workspace_root};

type BuildFn = unsafe extern "C" fn(*mut HotFrame) -> i32;
type ReduceFn = unsafe extern "C" fn(i32, u32) -> i32;
type VersionFn = unsafe extern "C" fn() -> u32;

/// 源码静默多久才触发编译。AI 连续保存时，静默期内每次新保存都会重新计时，
/// 把一串改动合并成一次编译。
const DEBOUNCE: Duration = Duration::from_millis(350);
/// 时间戳轮询间隔。
const POLL_INTERVAL: Duration = Duration::from_millis(100);
/// 影子动态库最多保留几代；更早的会在换入后尝试删除。
const SHADOW_KEEP: usize = 3;

/// 一次成功加载的热模块。`Library` 与函数指针同生共死：只要还有界面闭包
/// 持有这个 `Arc`，旧动态库就不会被卸载。
pub(crate) struct HotModule {
    _lib: Library,
    build: BuildFn,
    reduce: ReduceFn,
}

impl HotModule {
    /// 从影子副本加载：Windows 的加载器会缓存同名 DLL，直接覆盖原路径
    /// 往往拿到旧代码；每次换一个文件名可以同时绕开缓存和文件锁。
    fn load(path: &Path) -> Result<Self, String> {
        // SAFETY: 路径来自本 workspace 构建出的 cdylib；加载后立即校验 ABI
        // 与 schema，且所有导出函数都把 panic 挡在 C ABI 边界内。
        let lib = unsafe { Library::new(path) }
            .map_err(|error| format!("无法加载 {}: {error}", path.display()))?;
        let abi_fn = unsafe { read_symbol::<VersionFn>(&lib, b"rgpui_hot_abi_version\0")? };
        let schema_fn = unsafe { read_symbol::<VersionFn>(&lib, b"rgpui_hot_schema\0")? };
        let abi = unsafe { abi_fn() };
        let schema = unsafe { schema_fn() };
        if abi != HOT_ABI_VERSION {
            return Err(format!("ABI 版本不匹配：库 {abi}，宿主 {HOT_ABI_VERSION}"));
        }
        if schema != HOT_SCHEMA {
            return Err(format!("帧 schema 不匹配：库 {schema}，宿主 {HOT_SCHEMA}"));
        }
        let build = unsafe { read_symbol::<BuildFn>(&lib, b"rgpui_hot_build\0")? };
        let reduce = unsafe { read_symbol::<ReduceFn>(&lib, b"rgpui_hot_reduce\0")? };
        let module = Self {
            _lib: lib,
            build,
            reduce,
        };
        // 首次调用就做一次完整校验：坏模块绝不进入宿主。
        module.view_data()?;
        Ok(module)
    }

    pub(crate) fn view_data(&self) -> Result<ViewData, String> {
        let mut frame = HotFrame::EMPTY;
        let code = unsafe { (self.build)(&mut frame) };
        if code != HOT_OK {
            return Err(format!("热模块构建帧失败：返回码 {code}"));
        }
        decode_frame(&frame)
    }

    pub(crate) fn apply_action(&self, state: i32, action: u32) -> i32 {
        unsafe { (self.reduce)(state, action) }
    }
}

/// SAFETY: `libloading::Library` 自身就是 `Send + Sync`；两个函数指针是
/// 纯代码地址。所有调用都发生在 UI 线程，且 `Arc` 保证库不会提前卸载。
unsafe impl Send for HotModule {}
unsafe impl Sync for HotModule {}

unsafe fn read_symbol<T: Copy>(lib: &Library, name: &[u8]) -> Result<T, String> {
    let symbol = unsafe { lib.get::<T>(name) }
        .map_err(|error| format!("缺少导出符号 {}: {error}", String::from_utf8_lossy(name)))?;
    Ok(*symbol)
}

pub(crate) fn initial_module() -> Option<Arc<HotModule>> {
    None
}

pub(crate) fn initial_status() -> &'static str {
    "热更新已启用：正在编译热模块…"
}

/// 后台监听线程：源文件变化 → 只编译热模块 crate → 影子副本 → 校验 → 发送。
pub(crate) fn spawn_watcher(source: PathBuf, tx: Sender<ReloadEvent>) {
    let dll = library_path();
    eprintln!(
        "[热更新] 监听源码：{}；动态库：{}",
        source.display(),
        dll.display()
    );
    std::thread::Builder::new()
        .name("rgpui-hot-watch".to_owned())
        .spawn(move || {
            let mut last = SystemTime::UNIX_EPOCH;
            let mut first = true;
            let mut shadow_id = 0u64;
            let shadow_dir = dll
                .parent()
                .map(|parent| parent.join("hot_reload_shadow"))
                .unwrap_or_else(|| PathBuf::from("hot_reload_shadow"));
            loop {
                let stamp = source
                    .metadata()
                    .and_then(|meta| meta.modified())
                    .unwrap_or(UNIX_EPOCH);
                if first || stamp > last {
                    first = false;
                    // 等到源码真正静默：期间每次新保存都重新计时，避免编译中间态。
                    let settled = wait_until_quiet(&source, POLL_INTERVAL, DEBOUNCE);
                    last = settled;

                    shadow_id += 1;
                    let started = std::time::Instant::now();
                    let event = rebuild_and_load(&dll, shadow_id);
                    let elapsed = started.elapsed().as_millis();
                    // 无论换入、拒绝还是丢弃，都清掉过期影子，避免累积。
                    prune_shadows(&shadow_dir, SHADOW_KEEP);
                    let newest = source
                        .metadata()
                        .and_then(|meta| meta.modified())
                        .unwrap_or(UNIX_EPOCH);
                    // 编译耗时期间源码若又变化，丢弃这个中间版本：不发送给界面，
                    // 也不更新 last，让外层循环等源码安静后只编译最后一版。
                    if newest > settled {
                        eprintln!("[热更新] 第 {shadow_id} 代模块编译期间源码又变化，丢弃中间版本");
                        continue;
                    }
                    let event = match event {
                        Ok(module) => {
                            eprintln!("[热更新] 第 {shadow_id} 代模块已就绪，耗时 {elapsed} 毫秒");
                            ReloadEvent::Module(Arc::new(module))
                        }
                        Err(error) => {
                            eprintln!("[热更新] 第 {shadow_id} 代模块被拒绝：{error}");
                            ReloadEvent::Failed(error)
                        }
                    };
                    if tx.send(event).is_err() {
                        return;
                    }
                }
                std::thread::sleep(POLL_INTERVAL);
            }
        })
        .ok();
}

/// 轮询源码时间戳，直到连续一整段静默期内没有新保存，返回最终时间戳。
fn wait_until_quiet(source: &Path, poll: Duration, quiet_for: Duration) -> SystemTime {
    let mut last = source
        .metadata()
        .and_then(|meta| meta.modified())
        .unwrap_or(UNIX_EPOCH);
    let mut quiet = Duration::ZERO;
    loop {
        std::thread::sleep(poll);
        let stamp = source
            .metadata()
            .and_then(|meta| meta.modified())
            .unwrap_or(UNIX_EPOCH);
        if stamp > last {
            last = stamp;
            quiet = Duration::ZERO;
        } else {
            quiet += poll;
            if quiet >= quiet_for {
                return last;
            }
        }
    }
}

/// 删除更早的影子 DLL，只保留最近 `keep` 个。仍被旧模块占用的文件会删不掉，
/// 忽略即可，下一轮换入再试。
fn prune_shadows(dir: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut shadows: Vec<(SystemTime, PathBuf)> = entries
        .filter_map(|entry| entry.ok().map(|item| item.path()))
        .filter(|path| path.is_file())
        .filter_map(|path| {
            path.metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .map(|stamp| (stamp, path))
        })
        .collect();
    if shadows.len() <= keep {
        return;
    }
    // 按修改时间排序，避免文件名字典序把第 10 代排在第 2 代前面。
    shadows.sort_by_key(|(stamp, _)| *stamp);
    let stale = shadows.len() - keep;
    for (_, path) in shadows.into_iter().take(stale) {
        let _ = std::fs::remove_file(path);
    }
}

fn rebuild_and_load(dll: &Path, shadow_id: u64) -> Result<HotModule, String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
    let output = std::process::Command::new(cargo)
        .args(["build", "-p", "hot_reload_view", "--quiet"])
        // 热模块只有一个 tiny crate：省掉调试信息和增量元数据后链接更稳更快。
        // 这两个变量只作用于子进程，不影响正在运行的宿主。
        .env("CARGO_PROFILE_DEV_DEBUG", "0")
        .env("CARGO_PROFILE_DEV_INCREMENTAL", "false")
        .current_dir(workspace_root())
        .output()
        .map_err(|error| format!("无法启动 cargo：{error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(brief_error(&stderr));
    }

    let shadow_dir = dll
        .parent()
        .ok_or_else(|| "动态库路径没有父目录".to_owned())?
        .join("hot_reload_shadow");
    std::fs::create_dir_all(&shadow_dir).map_err(|error| format!("创建影子目录失败：{error}"))?;
    let extension = dll
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("dll");
    let shadow = shadow_dir.join(format!("hot_reload_view_{shadow_id}.{extension}"));
    std::fs::copy(dll, &shadow).map_err(|error| format!("复制动态库到影子路径失败：{error}"))?;
    HotModule::load(&shadow)
}

fn brief_error(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let head = lines
        .iter()
        .take(3)
        .copied()
        .collect::<Vec<_>>()
        .join(" | ");
    if head.is_empty() {
        "未知错误".to_owned()
    } else {
        head
    }
}

fn library_path() -> PathBuf {
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace_root().join("target"));
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    target
        .join(profile)
        .join(libloading::library_filename("hot_reload_view"))
}

/// 无界面自检：构建、加载、校验热模块，并调用一次导出函数。
///
/// 用法：`cargo run -p hot_reload --features hot-reload -- --verify`。
/// 这条路径不打开窗口，适合在没有桌面会话的环境里验证整条 ABI 链路。
pub(crate) fn verify_once() -> Result<(), String> {
    let source = workspace_root().join("examples/hot_reload_view/src/lib.rs");
    let stamp = source
        .metadata()
        .and_then(|meta| meta.modified())
        .map_err(|error| format!("无法读取热模块源码时间戳：{error}"))?;
    eprintln!("[热更新] 自检开始：{}", source.display());
    let started = std::time::Instant::now();
    let module = rebuild_and_load(&library_path(), 0)?;
    eprintln!(
        "[热更新] 自检加载成功，耗时 {} 毫秒（源码时间戳 {stamp:?}）",
        started.elapsed().as_millis()
    );
    let view = module.view_data()?;
    let added = module.apply_action(7, 1);
    let ignored = module.apply_action(7, 99);
    println!(
        "自检通过：标题「{}」；代号 v{}；声明步长 {}；颜色 #{:06X}",
        view.title, view.generation, view.step, view.accent
    );
    println!("行为校验：7 经动作 1 变为 {added}；未知动作保持 {ignored}");
    Ok(())
}
