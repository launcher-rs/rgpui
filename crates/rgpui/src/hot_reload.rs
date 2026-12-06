//! 框架级热更新（实验性）—— 函数级机器码补丁的接入口。
//!
//! 本模块配合 [`crate::hot_reload`] feature 工作。启用后，框架的视图 render
//! 调度点会埋入 `subsecond` 补丁边界；本模块在进程启动时自动连接 `dx`
//! devserver，收到补丁后换入新版本的函数体。整个过程的**进程不重启、实体
//! 状态不重建**——改函数体保存后，下一帧即使用新代码渲染。
//!
//! # 用法
//!
//! 应用侧不需要写任何代码，只需在 `Cargo.toml` 打开 feature：
//!
//! ```toml
//! [dependencies]
//! rgpui = { version = "1.8.6", features = ["hot-reload"] }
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
//! 连接逻辑使用 `ctor` 在进程启动时自动运行：读取 dx 注入的
//! `DIOXUS_DEVSERVER_IP` / `DIOXUS_DEVSERVER_PORT` 环境变量，连上 devserver
//! 后过滤出发给本进程的补丁并装载。普通 `cargo run`（无 devserver）下这些
//! 环境变量不存在，连接逻辑静默跳过，不影响正常运行。

/// 连接 dx devserver 并接收热补丁。
///
/// 进程启动时由 `ctor` 自动调用一次；也允许应用显式调用（内部带一次性保护，
/// 重复调用无副作用）。在非调试构建或未启用 `hot-reload` feature 时是空操作。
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

    /// 进程启动时自动连接。dx 注入的环境变量不存在时静默跳过。
    #[ctor::ctor(unsafe)]
    fn auto_connect() {
        super::connect();
    }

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
                        Ok(()) => eprintln!("[rgpui-hot] 热补丁已装载"),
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
