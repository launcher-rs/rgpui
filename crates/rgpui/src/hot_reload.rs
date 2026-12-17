//! 框架级热更新（实验性）—— 函数级机器码补丁的接入口。
//!
//! 本模块配合 `hot-reload` feature 工作。启用后，框架的视图 render 调度点会埋入
//! `subsecond` 补丁边界；本模块在进程启动时连接 `dx` devserver，收到补丁后换入
//! 新版本的函数体。整个过程的**进程不重启、实体状态不重建**——改函数体保存后，
//! 界面自己就会刷新。
//!
//! # 用法
//!
//! 应用侧只需两步：打开 feature，并在启动时调用一次 [`connect`]。
//!
//! ```toml
//! [dependencies]
//! rgpui = { version = "1.9.0", features = ["hot-reload"] }
//! ```
//!
//! ```ignore
//! application().run(|cx: &mut App| {
//!     rgpui::hot_reload::connect();
//!     // ... 打开窗口
//! });
//! ```
//!
//! 然后用下面任一方式启动（两条路线都实测过，见 `docs/hot-reload.md` §3.7）：
//!
//! ```bash
//! # 1) 自研 CLI（不依赖 dx）：构建 + 起应用 + 监听 + 下发一条龙
//! rgpui dev serve --bin your_app --port 9913
//!
//! # 2) dx 热补丁模式（旧路径，见仓库根目录 scripts/rgpui-dev.sh）
//! dx serve --hot-patch --platform server --package your_app \
//!   --features hot-reload --profile rgpui-hot
//! ```
//!
//! # 边界与约束
//!
//! - 只有**函数体**改动能被热补丁；改类型、函数签名、结构体字段、静态变量、
//!   跨 crate 调 `apply_patch` 都不可靠，需要重启。
//! - 只 patch tip crate（应用 bin）里定义的函数；库 crate 里的改动不会生效。
//! - 状态必须放在实体（[`crate::Entity`]）里，不能放在 `static` 或缓存的视图
//!   结构里，否则补丁后内存布局对不上。
//! - 发布构建（`--release`）中本模块是空实现，`subsecond` 也直接调用原函数，
//!   零额外开销。
//! - 平台支持矩阵见 `docs/hot-reload.md` §2.1：Windows 端到端可用；Android 的
//!   `aslr=0` 已解（`rgpui_android::aslr_anchor` 导出 main 哨兵 + `RTLD_GLOBAL` 提升），
//!   ELF `.symtab` 跳板表已实现（`rgpui dev jump --elf`），CLI 下发由 `rgpui android dev`
//!   收口（patch so push 到设备、改设备路径下发），待真机实测；iOS 因系统禁止运行时
//!   加载未签名 dylib 而不支持。
//!
//! # 实现说明
//!
//! 连接逻辑由应用在启动时显式调用一次 [`connect`]：读取 dx 注入的
//! `DIOXUS_DEVSERVER_IP` / `DIOXUS_DEVSERVER_PORT` 环境变量，连上 devserver
//! 后过滤出发给本进程的补丁并装载。普通 `cargo run`（无 devserver）下这些
//! 环境变量不存在，连接逻辑静默跳过，不影响正常运行。
//!
//! 不想依赖 dx 的变量名时，用 [`connect_at`] 直接给地址，或设
//! `RGPUI_DEVSERVER_ADDR`（优先级高于 dx 的两个变量）。自建 devserver 只要
//! 满足两条即可：路径为 `/_dioxus` 的 WebSocket，以及下发
//! `{"HotReload":{"jump_table":…,"for_pid":<目标进程>}}` 形状的消息。
//!
//! 不能用 `#[ctor]` 自动连接：补丁 dylib 里也链接了本 crate，dylib 被加载时
//! 会执行 ctor，在 `apply_patch` 的调用栈里再次连接并递归，表现为栈溢出。

use std::sync::{Arc, Mutex};

/// 平台注册的「唤醒并整窗重绘」钩子。
///
/// 热补丁是在 devserver 的回调线程上装载的：那个线程既拿不到 `&mut App`，
/// 也无法投递框架事件，而 rgpui 是事件驱动的——没有新事件就不会重绘，
/// 于是出现「补丁装好了、代码是新的，界面却还是旧的，要动一下鼠标才刷新」。
///
/// 解法是让平台注册一个**可从任意线程调用**的闭包（Windows 上是向所有窗口
/// 投递强制重绘消息），补丁装载成功后由本模块调用它。
static REDRAW_HOOK: Mutex<Option<Arc<dyn Fn() + Send + Sync>>> = Mutex::new(None);

/// 注册重绘钩子。由平台实现在构造时调用一次；后注册者覆盖先前的。
pub fn set_redraw_hook(hook: impl Fn() + Send + Sync + 'static) {
    if let Ok(mut slot) = REDRAW_HOOK.lock() {
        *slot = Some(Arc::new(hook));
    }
}

/// 从任意线程请求一次整窗重绘。
///
/// 返回是否真的投递成功；平台未注册钩子（例如无窗口的 headless 场景）时返回
/// `false`，此时调用方应提示需要一次真实输入事件才会刷新。
pub fn request_redraw() -> bool {
    let hook = REDRAW_HOOK.lock().ok().and_then(|slot| slot.clone());
    match hook {
        Some(hook) => {
            hook();
            true
        }
        None => false,
    }
}

/// 诊断：查询某个函数地址在跳板表里的**当前**目标地址。
///
/// 热更新能不能生效，取决于「被改的函数」是否在跳板表里——而跳板表只覆盖
/// **tip crate 里单态化**出来的符号。框架的 render 边界如果落在库 crate 内部
/// （例如直接在 `AnyView::render` 里调 `Render::render`），查表就会落空，表现为
/// 「补丁装载成功、界面一动不动」。这个函数就是用来一眼分辨这两种情况的。
///
/// - `Some(addr)`：在表里。`addr` 与传入地址不同说明已被补丁接管；
///   相同说明补丁里有同名符号但这次没改动它。
/// - `None`：不在表里，此调用点不会被补丁重定向。
///
/// 仅调试构建 + `hot-reload` feature 下有意义，其余情况恒 `None`。
pub fn jump_target(address: usize) -> Option<usize> {
    #[cfg(all(feature = "hot-reload", debug_assertions, not(target_family = "wasm")))]
    {
        // SAFETY: `get_jump_table` 只读取已提交的全局跳板表；未装载补丁时返回 `None`。
        unsafe { subsecond::get_jump_table() }.and_then(|table| {
            table
                .map
                .get(&(address as u64))
                .map(|target| *target as usize)
        })
    }
    #[cfg(not(all(feature = "hot-reload", debug_assertions, not(target_family = "wasm"))))]
    {
        let _ = address;
        None
    }
}

/// 跳板表是否已装载（即至少成功应用过一次补丁）。
///
/// 与 [`jump_target`] 配合使用：表还没装载时查任何地址都会落空，那不代表边界有问题，
/// 只是补丁还没到。诊断日志应该等这个返回 `true` 之后再打。
pub fn jump_table_ready() -> bool {
    #[cfg(all(feature = "hot-reload", debug_assertions, not(target_family = "wasm")))]
    {
        // SAFETY: `get_jump_table` 只读取已提交的全局跳板表。
        unsafe { subsecond::get_jump_table() }.is_some()
    }
    #[cfg(not(all(feature = "hot-reload", debug_assertions, not(target_family = "wasm"))))]
    {
        false
    }
}

/// 打印跳板表的重定位统计，用于诊断「补丁装载成功但函数没被换掉」。
///
/// 正常情况下，`目标地址 - 原地址` 对所有条目应该集中在**补丁 so 的加载基址**上：
/// 那正是 `apply_patch` 算出来的 `new_offset`。如果这个差值等于主 so 的加载基址，
/// 说明 `new_offset` 算错了（补丁 so 里的 `main` 被主 so 的同名符号抢占了），
/// 于是每条映射都指向原来的函数——补丁等于白装。
#[cfg(all(feature = "hot-reload", debug_assertions, not(target_family = "wasm")))]
fn log_jump_table_stats() {
    use std::collections::HashMap;
    // SAFETY: 只读取已提交的跳板表。
    let Some(table) = (unsafe { subsecond::get_jump_table() }) else {
        return;
    };
    let mut deltas: HashMap<i64, usize> = HashMap::new();
    for (old, new) in &table.map {
        *deltas.entry(*new as i64 - *old as i64).or_default() += 1;
    }
    let mut top: Vec<(i64, usize)> = deltas.into_iter().collect();
    top.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    let summary = top
        .iter()
        .take(3)
        .map(|(delta, count)| format!("{delta:+#x}×{count}"))
        .collect::<Vec<_>>()
        .join("，");
    eprintln!(
        "[rgpui-hot] 跳板表 {} 条 · aslr 链接基准 {:#x} · 运行时基准 {:#x} · 目标-原地址 Top3：{summary}",
        table.map.len(),
        table.aslr_reference,
        subsecond::aslr_reference()
    );
}

/// 连接 dx devserver 并接收热补丁。
///
/// 应用在启动时显式调用一次即可（内部带一次性保护，重复调用无副作用）。
/// 在非调试构建或未启用 `hot-reload` feature 时是空操作。
///
/// 地址来源按优先级：`RGPUI_DEVSERVER_ADDR` → dx 注入的
/// `DIOXUS_DEVSERVER_IP` / `DIOXUS_DEVSERVER_PORT`。两者都没有时静默跳过。
pub fn connect() {
    #[cfg(all(feature = "hot-reload", debug_assertions, not(target_family = "wasm")))]
    {
        if let Some((endpoint, addr)) = imp::endpoint_from_env() {
            imp::connect_once(endpoint, addr);
        }
    }
    #[cfg(not(all(feature = "hot-reload", debug_assertions, not(target_family = "wasm"))))]
    {
        // 空实现：发布构建或未开启 feature 时不做任何连接。
    }
}

/// 连接**指定地址**的 devserver，供自有 server 或非 dx 启动方式使用。
///
/// 接受三种写法，其余归一化成 devtools 期望的 `ws://host:port/_dioxus`：
///
/// ```text
/// connect_at("127.0.0.1:9911");                    // 只给 host:port
/// connect_at("ws://127.0.0.1:9911");               // 给 scheme，缺 path
/// connect_at("ws://127.0.0.1:9911/_dioxus");       // 完整
/// ```
///
/// 返回值表示**是否发起了连接**（地址可解析），不代表已经连上：
/// 真实连通性是异步的（内部另起线程），可用 [`is_connected`] 查询。
/// 未开启 `hot-reload` feature 或发布构建下恒为 `false`。
///
/// 与 [`connect`] 共用一次性保护：先调用者生效，后调用者被忽略。
pub fn connect_at(endpoint: impl AsRef<str>) -> bool {
    #[cfg(all(feature = "hot-reload", debug_assertions, not(target_family = "wasm")))]
    {
        let raw = endpoint.as_ref();
        match imp::normalize(raw) {
            Some((endpoint, addr)) => {
                imp::connect_once(endpoint, addr);
                true
            }
            None => {
                eprintln!(
                    "[rgpui-hot] 地址无法解析：{raw}（期望 host:port 或 ws://host:port/_dioxus）"
                );
                false
            }
        }
    }
    #[cfg(not(all(feature = "hot-reload", debug_assertions, not(target_family = "wasm"))))]
    {
        let _ = endpoint;
        false
    }
}

/// 当前进程是否已接上热补丁通道。
///
/// 调试构建且 devserver 可达时返回 `true`；否则（含发布构建）返回 `false`。
pub fn is_connected() -> bool {
    #[cfg(all(feature = "hot-reload", debug_assertions, not(target_family = "wasm")))]
    {
        imp::CONNECTED.load(std::sync::atomic::Ordering::Acquire)
    }
    #[cfg(not(all(feature = "hot-reload", debug_assertions, not(target_family = "wasm"))))]
    {
        false
    }
}

#[cfg(all(feature = "hot-reload", debug_assertions, not(target_family = "wasm")))]
mod imp {
    use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
    use std::sync::Once;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    /// devserver 是否连上（供 `is_connected` 查询）。
    pub(super) static CONNECTED: AtomicBool = AtomicBool::new(false);
    static CONNECT_ONCE: Once = Once::new();

    /// 连接指定 endpoint。只有拿到可解析的地址时才会消耗一次性保护，
    /// 因此「先 `connect()` 但因无环境变量跳过」不会挡住后续的 `connect_at()`。
    ///
    /// 注意：**不要**用 `#[ctor]` 自动执行。补丁 dylib 里也链接了本 crate，
    /// dylib 被 `libloading` 加载时会把 ctor 一并执行，导致在 `apply_patch`
    /// 的调用栈里再次连接 devserver 并触发递归，表现为补丁装载瞬间栈溢出。
    /// 因此改由应用在启动时显式调用一次 [`crate::hot_reload::connect`]。
    pub(super) fn connect_once(endpoint: String, addr: SocketAddr) {
        CONNECT_ONCE.call_once(|| {
            if TcpStream::connect_timeout(&addr, Duration::from_secs(3)).is_err() {
                eprintln!(
                    "[rgpui-hot] devserver {addr} 不可达，编辑不会触发热补丁（普通 cargo run 可忽略）"
                );
                return;
            }
            let pid = std::process::id();
            // 诊断：锚点为 0 时 devserver 会拒发补丁，真机上要把原因摆在日志里，
            // 而不是让人对着「没反应」猜。Android 需要在 connect() 前先提升 so 作用域
            // （rgpui_android::aslr_anchor::ensure_aslr_anchor），Windows 靠 /EXPORT:main。
            let aslr = subsecond::aslr_reference();
            if aslr == 0 {
                eprintln!(
                    "[rgpui-hot] ⚠️ aslr_reference = 0：本进程没导出 main 哨兵，补丁会被 devserver 拒绝。\
                     Android 须在 connect() 前调 ensure_aslr_anchor()；Windows 须 /EXPORT:main"
                );
            } else {
                eprintln!("[rgpui-hot] ASLR 基准 0x{aslr:x}（main 哨兵）");
            }
            // SAFETY: dx 的补丁是针对本进程 ASLR 基址链接的；rune 的做法是
            // 靠语法守卫只放行函数体改动，我们沿用同样的边界约束（见模块文档）。
            dioxus_devtools::connect_at(endpoint, move |msg| {
                if let dioxus_devtools::DevserverMsg::HotReload(msg) = msg
                    && let Some(table) = msg.jump_table
                    && msg.for_pid == Some(pid)
                {
                    // SAFETY: 补丁由 devserver 按本进程 ASLR 基址链接并校验 pid；
                    // 沿用 rune 的语法守卫边界（只放行函数体改动，见模块文档）。
                    match unsafe { subsecond::apply_patch(table) } {
                        Ok(()) => {
                            eprintln!("[rgpui-hot] 热补丁已装载");
                            super::log_jump_table_stats();
                            // 补丁 dylib 里 `__chkstk` 跳板会吃掉 `rax`（探测长度），
                            // 必须在下次 render 前改写成不碰寄存器的间接跳转，
                            // 否则栈帧 > 4KB 的补丁函数在序言就崩。
                            #[cfg(target_os = "windows")]
                            {
                                let fixed = crate::view::repair_stack_probe_thunks();
                                if fixed == 0 {
                                    eprintln!(
                                        "[rgpui-hot] 未发现需要修复的栈探测跳板（补丁函数可能栈帧很小）"
                                    );
                                }
                            }
                            // 补丁只在下一帧渲染时才可见。rgpui 是事件驱动的，
                            // 不主动唤醒事件循环的话窗口会一直停在旧画面上，
                            // 直到用户动一下鼠标。这里直接请求一次整窗重绘。
                            if crate::hot_reload::request_redraw() {
                                eprintln!("[rgpui-hot] 已请求整窗重绘，保存即见");
                            } else {
                                eprintln!(
                                    "[rgpui-hot] 平台未注册重绘钩子，需动一下窗口才会刷新界面"
                                );
                            }
                        }
                        Err(error) => eprintln!("[rgpui-hot] 补丁装载失败：{error}"),
                    }
                }
            });
            CONNECTED.store(true, Ordering::Release);
            eprintln!("[rgpui-hot] 已连接 devserver {addr}，编辑函数体保存即热更新");
        });
    }

    /// 从环境变量（Android 上还有设备文件）取 endpoint。
    /// 自有变量优先；`RGPUI_DEVSERVER_ADDR` 若设了但解析失败，直接放弃而不回退到
    /// dx/文件——显式配置写错时应该在日志里看得见。
    ///
    /// Android 的 app 进程拿不到 CLI 的环境变量，所以 `rgpui android dev` 会把
    /// devserver 地址 push 到下面这个文件（配合 `adb reverse`）。回退顺序是
    /// 环境变量 → dx 变量 → 文件；普通打包没有这个文件，行为与桌面完全一致。
    pub(super) fn endpoint_from_env() -> Option<(String, SocketAddr)> {
        if let Ok(raw) = std::env::var("RGPUI_DEVSERVER_ADDR") {
            if raw.trim().is_empty() {
                return None;
            }
            let parsed = normalize(&raw);
            if parsed.is_none() {
                eprintln!(
                    "[rgpui-hot] RGPUI_DEVSERVER_ADDR 无法解析：{raw}（期望 host:port 或 ws://host:port/_dioxus）"
                );
            }
            return parsed;
        }
        if let (Ok(ip), Ok(port)) = (
            std::env::var("DIOXUS_DEVSERVER_IP"),
            std::env::var("DIOXUS_DEVSERVER_PORT"),
        ) && let Some(parsed) = normalize(&format!("{ip}:{port}"))
        {
            return Some(parsed);
        }
        // 与 crates/rgpui-cli/src/dev/android_serve.rs 的 DEVICE_ADDR 保持一致。
        #[cfg(target_os = "android")]
        if let Ok(raw) = std::fs::read_to_string("/data/local/tmp/rgpui/devserver.addr")
            && let Some(parsed) = normalize(&raw)
        {
            return Some(parsed);
        }
        None
    }

    /// 归一化地址为 devtools 期望的 `ws://host:port/_dioxus`，并解析出探测用的 socket 地址。
    ///
    /// 用户随手写的查询串会被剥掉：devtools 自己会追加
    /// `?aslr_reference=…&build_id=…&pid=…`，两套 query 拼在一起会解析失败。
    pub(super) fn normalize(raw: &str) -> Option<(String, SocketAddr)> {
        let raw = raw.trim();
        let raw = raw.split_once('?').map_or(raw, |(head, _)| head);
        if raw.is_empty() {
            return None;
        }
        let (scheme, rest) = match raw.split_once("://") {
            Some((scheme, rest)) => (scheme, rest),
            None => ("ws", raw),
        };
        if scheme != "ws" && scheme != "wss" {
            return None;
        }
        let (authority, path) = match rest.split_once('/') {
            Some((authority, path)) => (authority, path),
            None => (rest, ""),
        };
        let addr = resolve(authority)?;
        let path = if path.is_empty() { "_dioxus" } else { path };
        Some((format!("{scheme}://{authority}/{path}"), addr))
    }

    /// 解析 `host:port`：先按字面量，再查 DNS（支持 `localhost`）。
    fn resolve(authority: &str) -> Option<SocketAddr> {
        if let Ok(addr) = authority.parse::<SocketAddr>() {
            return Some(addr);
        }
        authority.to_socket_addrs().ok()?.next()
    }

    #[cfg(test)]
    mod tests {
        use super::normalize;

        #[test]
        fn normalize_accepts_three_forms() {
            let want = "ws://127.0.0.1:9911/_dioxus";
            for raw in [
                "127.0.0.1:9911",
                "ws://127.0.0.1:9911",
                "ws://127.0.0.1:9911/",
                "ws://127.0.0.1:9911/_dioxus",
                "  127.0.0.1:9911  ",
            ] {
                let (endpoint, addr) = normalize(raw).expect(raw);
                assert_eq!(endpoint, want, "输入 {raw}");
                assert_eq!(addr.port(), 9911, "输入 {raw}");
            }
        }

        #[test]
        fn normalize_strips_query_and_keeps_path() {
            let (endpoint, _) = normalize("ws://127.0.0.1:9911/_dioxus?pid=1").expect("可解析");
            assert_eq!(endpoint, "ws://127.0.0.1:9911/_dioxus");

            let (endpoint, _) = normalize("127.0.0.1:9911/custom").expect("可解析");
            assert_eq!(endpoint, "ws://127.0.0.1:9911/custom");
        }

        #[test]
        fn normalize_rejects_invalid() {
            for raw in ["", "   ", "http://127.0.0.1:9911", "127.0.0.1", "ws:///x"] {
                assert!(normalize(raw).is_none(), "输入 {raw} 不该通过");
            }
        }
    }
}
