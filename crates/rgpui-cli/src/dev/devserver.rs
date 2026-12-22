//! 最简 devserver：收 WebSocket 连接、记住客户端的 `aslr_reference` / `pid`、下发补丁。
//!
//! 只实现 `docs/own-cli.md` §3 里那两条最小契约（`rgpui` 侧 `connect_at` 已放开地址）：
//!
//! 1. 客户端连的是 `ws://host:port/_dioxus?aslr_reference=…&build_id=…&pid=…`
//!    （`dioxus_devtools::connect_at` 拼的，我们只读 query，不校验 path）；
//! 2. 服务端下发 `{"HotReload":{"templates":[],"assets":[],"ms_elapsed":0,
//!    "jump_table":{…},"for_build_id":null,"for_pid":<目标进程>}}`。
//!
//! # 为什么只写不读
//!
//! 客户端只会自发上报日志（`ClientMsg::Log`），而补丁链路完全用不到它。不读就不会碰到
//! 「带超时的 read 把帧读断」这类问题：每个连接一个线程，读端空转，写端只在有补丁时发一帧。
//! 连接断了就靠 `send` 失败来发现，顺手把客户端从注册表里摘掉。
//!
//! # 为什么 `aslr_reference` 必须来自客户端
//!
//! 它是**运行时** `main` 的绝对地址（`subsecond::aslr_reference()` 用
//! `GetProcAddress(GetModuleHandle(NULL), "main")` 取的）。补丁里 stub 的每个跳板都要写成
//! 「旧 RVA + ASLR 偏移」，偏移只有进程自己知道；编译期猜不了，基址重启后也会变。

use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use tungstenite::handshake::server::{Request, Response};

/// 一个连上来的应用进程。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientInfo {
    pub pid: Option<u32>,
    /// 运行时 `main` 的绝对地址；0 或缺失说明 exe 没导出 `main`，补丁没法定位。
    pub aslr_reference: Option<u64>,
}

impl ClientInfo {
    /// 能不能给这个客户端下发补丁。
    pub fn is_patchable(self) -> bool {
        self.pid.is_some() && self.aslr_reference.unwrap_or(0) > 0
    }

    /// 给人看的一行。
    pub fn summary(self) -> String {
        match (self.pid, self.aslr_reference) {
            (Some(pid), Some(aslr)) if aslr > 0 => {
                format!("pid {pid} · aslr_reference 0x{aslr:x}")
            }
            (Some(pid), _) => format!("pid {pid} · ⚠️ aslr_reference 为 0（exe 没导出 main）"),
            (None, _) => "pid 未知".to_string(),
        }
    }
}

struct Client {
    info: ClientInfo,
    tx: mpsc::Sender<String>,
}

pub struct Server {
    addr: SocketAddr,
    clients: Arc<Mutex<HashMap<u64, Client>>>,
    /// 停止标志：Drop 时置位，accept 线程退出并释放 listener（端口随之释放）。
    stop: Arc<AtomicBool>,
}

impl Server {
    /// 在 `bind` 上起服务；`port = 0` 时由系统分配（返回值里能读到实际端口）。
    pub fn start(bind: SocketAddr) -> Result<Self> {
        let listener = TcpListener::bind(bind)
            .with_context(|| format!("devserver 绑不上 {bind}（端口被占？）"))?;
        let addr = listener.local_addr().context("读不到本地端口")?;
        // 非阻塞 + 轮询停止标志：让 accept 线程能在 Server drop 后退出，
        // 否则线程永久持有 listener，热更新面板返回再进入会报端口被占。
        listener
            .set_nonblocking(true)
            .context("devserver listener 设非阻塞失败")?;
        let clients: Arc<Mutex<HashMap<u64, Client>>> = Arc::new(Mutex::new(HashMap::new()));
        let registry = clients.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);

        std::thread::Builder::new()
            .name("rgpui-devserver".into())
            .spawn(move || {
                let mut index = 0u64;
                while !thread_stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            index += 1;
                            let id = index;
                            let registry = registry.clone();
                            let spawned = std::thread::Builder::new()
                                .name(format!("rgpui-ws-{id}"))
                                .spawn(move || serve_client(id, stream, registry));
                            if let Err(error) = spawned {
                                eprintln!("[devserver] 起连接线程失败：{error}");
                            }
                        }
                        Err(error) if error.kind() == ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        Err(error) => {
                            eprintln!("[devserver] accept 失败，停止监听：{error}");
                            break;
                        }
                    }
                }
                // listener 在此处 drop，端口释放。
            })
            .context("起 devserver 线程失败")?;

        Ok(Self {
            addr,
            clients,
            stop,
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// 应用侧启动时用的地址（`RGPUI_DEVSERVER_ADDR` 接受 host:port 或 ws:// 两种写法）。
    pub fn endpoint(&self) -> String {
        format!("ws://{}", self.addr)
    }

    pub fn clients(&self) -> Vec<ClientInfo> {
        self.clients
            .lock()
            .map(|clients| clients.values().map(|client| client.info).collect())
            .unwrap_or_default()
    }

    /// 第一个「能收补丁」的客户端。
    pub fn patchable(&self) -> Option<ClientInfo> {
        self.clients()
            .into_iter()
            .find(|client| client.is_patchable())
    }

    /// 主动忘掉某个 pid 的连接（应用被杀后写线程可能还阻塞在 channel 上，
    /// 要等下一次 send 失败才会摘除；重启时不能等那一下）。
    pub fn forget(&self, pid: u32) -> usize {
        let Ok(mut clients) = self.clients.lock() else {
            return 0;
        };
        let before = clients.len();
        clients.retain(|_, client| client.info.pid != Some(pid));
        before - clients.len()
    }

    /// 给指定 pid 下发一段文本；`None` 表示发给所有已连接客户端。
    ///
    /// 返回真的写进去了几个连接。写的失败会在对应连接线程里触发摘除。
    pub fn send_to(&self, pid: Option<u32>, text: &str) -> usize {
        let Ok(clients) = self.clients.lock() else {
            return 0;
        };
        let mut sent = 0;
        for client in clients.values() {
            if pid.is_some() && client.info.pid != pid {
                continue;
            }
            if client.tx.send(text.to_string()).is_ok() {
                sent += 1;
            }
        }
        sent
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // 只置位、不 join：accept 线程最多 20ms 后醒来退出并释放 listener。
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// 一个连接的生命周期：握手 → 注册 → 只写不读的发送循环 → 摘除。
///
/// `accept_hdr` 的回调签名里 `Err = tungstenite::http::Response<Option<String>>`
/// 是个大结构（clippy 的 `result_large_err`）；这是上游 API 的形状，改不了。
#[allow(clippy::result_large_err)]
fn serve_client(id: u64, stream: TcpStream, registry: Arc<Mutex<HashMap<u64, Client>>>) {
    let mut info = ClientInfo {
        pid: None,
        aslr_reference: None,
    };
    let mut websocket =
        match tungstenite::accept_hdr(stream, |request: &Request, response: Response| {
            info = parse_query(request.uri().query().unwrap_or_default());
            Ok(response)
        }) {
            Ok(websocket) => websocket,
            Err(error) => {
                // `connect()` 会先做一次裸 TCP 探测再真正握手，那次必然报
                // "Handshake not finished"；不是故障，静默跳过即可。
                if !error.to_string().contains("Handshake not finished") {
                    eprintln!("[devserver] 握手失败（连接 {id}）：{error}");
                }
                return;
            }
        };

    // 客户端掉线时 send 会立刻报错；给个上限，避免半死连接把线程挂住。
    let _ = websocket
        .get_ref()
        .set_write_timeout(Some(Duration::from_secs(5)));

    let (tx, rx) = mpsc::channel::<String>();
    if let Ok(mut clients) = registry.lock() {
        clients.insert(id, Client { info, tx });
    }
    eprintln!("[devserver] 应用已连接：{}", info.summary());

    while let Ok(text) = rx.recv() {
        if websocket
            .send(tungstenite::Message::Text(text.into()))
            .is_err()
        {
            break;
        }
    }

    if let Ok(mut clients) = registry.lock() {
        clients.remove(&id);
    }
    eprintln!("[devserver] 应用断开：{}", info.summary());
}

/// 从 `aslr_reference=…&build_id=…&pid=…` 里取我们关心的两项。
fn parse_query(query: &str) -> ClientInfo {
    let mut info = ClientInfo {
        pid: None,
        aslr_reference: None,
    };
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        match key {
            "pid" => info.pid = value.parse().ok(),
            "aslr_reference" => info.aslr_reference = value.parse().ok(),
            _ => {}
        }
    }
    info
}

#[cfg(test)]
mod tests {
    use super::{Server, parse_query};
    use std::net::SocketAddr;
    use std::time::{Duration, Instant};

    /// Server drop 后必须释放监听端口：否则热更新面板 q 返回再进入会报「端口被占用」。
    /// 这里绑定系统分配的端口，drop 后反复尝试重绑同一地址直到成功（线程退出有轮询间隔）。
    #[test]
    fn dropping_server_releases_port() {
        let bind: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let server = Server::start(bind).expect("首次绑定应成功");
        let bound = server.addr();
        drop(server);
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match std::net::TcpListener::bind(bound) {
                Ok(_) => break,
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(error) => panic!("Server drop 后端口 {bound} 未释放：{error}"),
            }
        }
    }

    #[test]
    fn reads_aslr_and_pid_from_query() {
        let info = parse_query("aslr_reference=140699000000000&build_id=0&pid=4242");
        assert_eq!(info.pid, Some(4242));
        assert_eq!(info.aslr_reference, Some(140699000000000));
        assert!(info.is_patchable());
    }

    #[test]
    fn missing_aslr_is_not_patchable() {
        let info = parse_query("build_id=0&pid=4242");
        assert_eq!(info.pid, Some(4242));
        assert_eq!(info.aslr_reference, None);
        assert!(!info.is_patchable(), "没有 aslr 基准不能补丁");
    }

    #[test]
    fn garbage_query_is_tolerated() {
        let info = parse_query("");
        assert_eq!(info.pid, None);
        let info = parse_query("pid=abc&aslr_reference=");
        assert_eq!(info.pid, None);
        assert_eq!(info.aslr_reference, None);
    }
}
