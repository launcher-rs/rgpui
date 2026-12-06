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
//! 然后用 `dx` 以热补丁模式启动（见仓库根目录 `scripts/rgpui-dev.sh`）：
//!
//! ```bash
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
//!
//! # 实现说明
//!
//! 连接逻辑由应用在启动时显式调用一次 [`connect`]：读取 dx 注入的
//! `DIOXUS_DEVSERVER_IP` / `DIOXUS_DEVSERVER_PORT` 环境变量，连上 devserver
//! 后过滤出发给本进程的补丁并装载。普通 `cargo run`（无 devserver）下这些
//! 环境变量不存在，连接逻辑静默跳过，不影响正常运行。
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

/// 连接 dx devserver 并接收热补丁。
///
/// 应用在启动时显式调用一次即可（内部带一次性保护，重复调用无副作用）。
/// 在非调试构建或未启用 `hot-reload` feature 时是空操作。
pub fn connect() {
    #[cfg(all(feature = "hot-reload", debug_assertions, not(target_family = "wasm")))]
    imp::connect_once();
    #[cfg(not(all(feature = "hot-reload", debug_assertions, not(target_family = "wasm"))))]
    {
        // 空实现：发布构建或未开启 feature 时不做任何连接。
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
    use std::net::SocketAddr;
    use std::sync::Once;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    /// devserver 是否连上（供 `is_connected` 查询）。
    pub(super) static CONNECTED: AtomicBool = AtomicBool::new(false);
    static CONNECT_ONCE: Once = Once::new();

    /// 进程启动时连接 devserver。dx 注入的环境变量不存在时静默跳过。
    ///
    /// 注意：**不要**用 `#[ctor]` 自动执行。补丁 dylib 里也链接了本 crate，
    /// dylib 被 `libloading` 加载时会把 ctor 一并执行，导致在 `apply_patch`
    /// 的调用栈里再次连接 devserver 并触发递归，表现为补丁装载瞬间栈溢出。
    /// 因此改由应用在启动时显式调用一次 [`crate::hot_reload::connect`]。
    pub(super) fn connect_once() {
        CONNECT_ONCE.call_once(|| {
            let Some(addr) = devserver_addr() else {
                return;
            };
            if std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(3)).is_err() {
                eprintln!(
                    "[rgpui-hot] devserver {addr} 不可达，编辑不会触发热补丁（普通 cargo run 可忽略）"
                );
                return;
            }
            let pid = std::process::id();
            // SAFETY: dx 的补丁是针对本进程 ASLR 基址链接的；rune 的做法是
            // 靠语法守卫只放行函数体改动，我们沿用同样的边界约束（见模块文档）。
            dioxus_devtools::connect(move |msg| {
                if let dioxus_devtools::DevserverMsg::HotReload(msg) = msg
                    && let Some(table) = msg.jump_table
                    && msg.for_pid == Some(pid)
                {
                    match unsafe { subsecond::apply_patch(table) } {
                        Ok(()) => {
                            eprintln!("[rgpui-hot] 热补丁已装载");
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

    fn devserver_addr() -> Option<SocketAddr> {
        let ip = std::env::var("DIOXUS_DEVSERVER_IP").ok()?;
        let port = std::env::var("DIOXUS_DEVSERVER_PORT").ok()?;
        format!("{ip}:{port}").parse::<SocketAddr>().ok()
    }
}
