# MCP 与控制通道：把应用命令暴露给 AI 与外部自动化

> 面向：希望用脚本、编辑器插件或 AI 客户端（Claude Desktop、Cursor 等）驱动 rgpui 应用的开发者。
> 相关源码：`crates/rgpui/src/mcp.rs`、`crates/rgpui/src/control_channel.rs`、`crates/rgpui/src/commands.rs`。
> 演示：`examples/showcase/src/bin/suite_gallery.rs` 的 `automation` demo。
> API 速查：[`skills/rgpui/references/commands-ribbon-viewport.md`](../skills/rgpui/references/commands-ribbon-viewport.md)。

## 1. 它是什么

rgpui 的命令注册表（`commands.rs`）统一了 UI、快捷键、命令面板的分发入口，但外部进程还缺一条稳定通道。
框架提供两条共享同一张方法表的通道：

| 通道 | 传输 | 面向 | 鉴权 |
|------|------|------|------|
| 控制通道 `ControlChannel` | 本机回环 TCP + 换行分隔的 JSON-RPC 2.0 | CLI、脚本、编辑器插件 | 每条请求带密钥（默认随机生成） |
| MCP 服务端 `McpServer` | 标准 MCP 的 stdio 传输（子进程 stdin/stdout） | AI 客户端 | 由父进程通过 stdio 控制，无独立密钥 |

两者最终都经 `RpcDispatcher` 把请求投递到主线程，由 `App::dispatch_command` 派发到动作，
因此不会在后台线程直接碰 `App` 或窗口状态。

`mcp.rs` 只实现 MCP 服务端的最小子集：`initialize`、`tools/list`、`tools/call`，以及握手后的 `notifications/*`。
**一个命令 = 一个工具**：

- 工具名：命令 id 中 `[A-Za-z0-9_-]` 之外的字符替换为 `_`，截断到 64 字符，例如 `editor::Save` → `editor__Save`；
  转义后撞名时按注册表顺序追加 `_2`、`_3`… 消歧，`tools/list` 与 `tools/call` 共用同一套结果。
- 工具描述：命令的 `description`，缺省回退为 `label`。
- `inputSchema`：动作的 JSON Schema（`App::action_schemas`），无参数动作为 `{"type":"object"}`。

## 2. 默认状态：默认关闭

**不会默认开启，有两层门控：**

1. **编译期**：`mcp` 与 `control_channel` 模块都受 `#[cfg(all(feature = "control-channel", not(target_family = "wasm")))]` 门控，
   而 `crates/rgpui/Cargo.toml` 的 `default` feature 不包含 `control-channel`。普通应用默认根本没有这两个模块。
2. **运行期**：即使启用了 feature，也没有任何自动启动逻辑。必须由应用代码显式调用
   `cx.start_control_channel(...)` 或 `McpServer::start_stdio(cx)`。
   全仓库唯一的 MCP 调用点在 `examples/showcase` 的 `suite_gallery` 自动化演示，且只有命令行带 `--mcp` 时才启动。

此外，**命令默认 `RemoteExposure::Hidden`**：不进入 `tools/list`，`tools/call` 也按未知工具拒绝。
必须由开发者显式声明 `Allowed` 或 `Confirm` 才会暴露。

> 注意：`examples/showcase` 的默认 features 包含 `control-channel` 只是为了让 workspace 的 check/test 覆盖到这些模块；
> 示例里的 TCP 控制通道会无条件启动（绑定 `127.0.0.1` 随机端口、带随机密钥），MCP 则需要 `--mcp`。

## 3. 好处

- **接入成本低**：直接对接 MCP 生态，不需要自己设计工具协议。
- **复用命令体系**：一条 `CommandDescriptor` 对应一个工具，描述与参数 Schema 自动从命令注册表和动作 Schema 生成，不用维护两份清单。
- **默认安全**：命令默认 `Hidden`；`Confirm` 命令必须显式传 `"confirm": true`，不会因为客户端列到工具就误触发。
- **不开网络端口**：MCP 走 stdio 子进程通信，攻击面比 TCP 控制通道小，也不需要密钥分发。
- **线程安全**：请求统一回到主线程执行，与 UI 状态、窗口生命周期一致。
- **适合自动化与演示**：AI 或脚本可以驱动按钮背后的同一条命令逻辑，也方便端到端测试。

## 4. 代价与风险

- **独占 stdin/stdout**：启用 MCP 后 stdout 只能输出 JSON-RPC，应用自身的日志与输出必须改到 stderr 或文件，
  否则会污染协议流。示例在 `--mcp` 模式下特意把连接信息改打到 stderr。
- **能力范围小**：只有 `tools` 能力，没有 resources / prompts / `listChanged`；工具结果只是文本（“已执行 xxx”或错误信息），没有结构化返回。
- **串行且阻塞**：读线程逐行读取并阻塞等待主线程处理，一次只能处理一个请求；耗时命令会卡住整个 MCP 会话与 UI。
- **`Confirm` 不是用户授权**：它只是要求客户端在 `params` 里传 `"confirm": true`。被提示注入或恶意的 AI 客户端可以自行带上该字段；
  真正敏感、破坏性的命令不应暴露，或在动作内部自己做二次确认。
- **没有审计与来源限制**：任何能启动该进程并控制其 stdio 的本地程序都可以调用暴露的命令。
- **增加依赖**：`control-channel` 隐含启用 `tokio`（`control-channel = ["tokio", "tokio/net"]`），增大二进制与依赖树。

## 5. 如何使用

### 5.1 开启 feature

在应用 crate 的 `Cargo.toml` 里显式开启（workspace 中 `rgpui` 通常是 `default-features = false`）：

```toml
[dependencies]
rgpui = { path = "…/crates/rgpui", default-features = false, features = ["control-channel"] }
```

### 5.2 启动 MCP 服务端

```rust
use rgpui::mcp::McpServer;

application().run(|cx: &mut App| {
    rgpui::init_all(cx);

    // 必须在 rgpui 事件循环运行期间调用，否则请求会一直排队。
    // 句柄要一直持有：drop 即停止泵送。
    let _mcp = McpServer::start_stdio(cx).expect("MCP 服务端启动失败");

    cx.open_window(WindowOptions::default(), |window, cx| {
        cx.new(|cx| RootView::new(window, cx))
    })
    .unwrap();
});
```

### 5.3 声明命令暴露级别

```rust
use rgpui::{CommandDescriptor, RemoteExposure, register_command};

fn cmd_increment() -> CommandDescriptor {
    CommandDescriptor::new("automation_demo::Increment", "增加")
        .with_description("把计数器加一")
        // 直接放行给 MCP / 控制通道
        .with_remote_exposure(RemoteExposure::Allowed)
}

fn cmd_delete() -> CommandDescriptor {
    CommandDescriptor::new("automation_demo::Delete", "删除")
        .with_description("删除当前文档")
        // 需要 tools/call 的 params 带 "confirm": true
        .with_remote_exposure(RemoteExposure::Confirm)
}

register_command!(cmd_increment);
register_command!(cmd_delete);
```

规则：

| 暴露级别 | `tools/list` 是否出现 | `tools/call` 行为 |
|----------|------------------------|-------------------|
| `Hidden`（默认） | 否 | 按未知工具拒绝（`-32602`），不泄露命令存在 |
| `Allowed` | 是 | 直接派发 |
| `Confirm` | 是，描述里附带确认提示 | 未带 `"confirm": true` 时不派发，返回 `isError` 与提示；带上才派发 |

`confirm` 是 `params` 顶层的布尔字段，不是 `arguments` 里的字段。

### 5.4 客户端配置

把应用配成 MCP 客户端拉起的子进程，例如 Claude Desktop：

```json
{
  "mcpServers": {
    "rgpui": {
      "command": "path/to/your/app",
      "args": ["--mcp"]
    }
  }
}
```

`args` 是否需要取决于应用自己如何解析启动参数；`examples/showcase` 的演示需要 `--mcp`。
启用 MCP 后，应用所有日志都必须走 stderr 或文件。

### 5.5 JSON-RPC 调用示例

```text
-> {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}
<- {"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{"listChanged":false}},"serverInfo":{"name":"rgpui","version":"1.9.0"}}}

-> {"jsonrpc":"2.0","id":2,"method":"tools/list"}
<- {"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"automation_demo__Increment","description":"把计数器加一","inputSchema":{"type":"object"}}]}}

-> {"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"automation_demo__Increment","arguments":{}}}
<- {"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"已执行 automation_demo::Increment"}],"isError":false}}
```

需要确认的命令：

```text
-> {"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"automation_demo__Delete","confirm":true,"arguments":{}}}
```

协议版本支持 `2024-11-05`、`2025-03-26`、`2025-06-18`；客户端请求不支持的版本时回退到最新版本。

### 5.6 控制通道（TCP）用法

```rust
use rgpui::control_channel::{ControlChannelOptions};

let channel = cx
    .start_control_channel(ControlChannelOptions::default())?;
println!("RGPUI_CONTROL_CHANNEL={}", channel.addr());
println!("RGPUI_CONTROL_KEY={}", channel.key());
// channel 句柄丢弃即关闭监听
```

`ControlChannelOptions` 默认值：

| 字段 | 默认 | 说明 |
|------|------|------|
| `bind_addr` | `127.0.0.1:0` | 仅本机回环 + 系统分配端口；绑 `0.0.0.0` 会让同网段可连 |
| `key` | `None` | 自动生成 32 位十六进制密钥 |
| `max_connections` | `4` | 最大并发连接数，超出的连接直接断开 |

方法表（MCP 方法也在同一张表里，由 `mcp::handle` 优先处理）：

| 方法 | 参数 | 说明 |
|------|------|------|
| `ping` | — | 连通性探测 |
| `app.info` | — | 版本、平台、命令数、窗口数 |
| `commands.list` | — | 全部命令元数据（含 `remoteExposure`） |
| `commands.get` | `{"id":"..."}` | 单条命令元数据 |
| `command.dispatch` | `{"id":"...","params":{...}}` | 按 id 派发动作，遵守同一套暴露策略 |
| `window.list` | — | 窗口 id 与焦点态 |
| `initialize` / `tools/list` / `tools/call` | 见上文 | MCP 方法 |

请求示例：

```text
-> {"jsonrpc":"2.0","id":1,"key":"<密钥>","method":"commands.list"}
<- {"jsonrpc":"2.0","id":1,"result":{"commands":[...]}}
```

PowerShell 手动试一条（地址与密钥用启动时打印的值）：

```powershell
$client = [System.Net.Sockets.TcpClient]::new('127.0.0.1', 52341)
$stream = $client.GetStream()
$writer = [System.IO.StreamWriter]::new($stream)
$writer.WriteLine('{"jsonrpc":"2.0","id":1,"key":"<密钥>","method":"commands.list"}')
$writer.Flush()
[System.IO.StreamReader]::new($stream).ReadLine()
```

健壮性细节：

- 密钥比较是逐字节常量时间实现；
- 请求队列有界（容量 256），持密钥客户端无法无限堆积任务；
- `accept()` 遇到 `ConnectionAborted` / `Interrupted` 等瞬时错误会继续监听；
- 单条请求最多并发连接数受 `max_connections` 限制。

## 6. 如何关闭 / 收窄暴露面

| 目标 | 做法 |
|------|------|
| 彻底不编译 | 不启用 `control-channel` feature；或从应用 `Cargo.toml` 移除该 feature |
| 不启动 MCP | 不调用 `McpServer::start_stdio(cx)`；示例中不传 `--mcp` |
| 运行中停止 | drop 持有的 `McpServer` / `ControlChannel` 句柄。`McpServer` 丢弃后调度器停止泵送新请求，读线程通常要等客户端关闭 stdin 才退出 |
| 不让某条命令被远程调用 | 保持默认 `RemoteExposure::Hidden`，不要标 `Allowed` / `Confirm` |
| 收窄到必要命令 | 只给确实需要自动化的命令标 `Allowed`；有破坏性的标 `Confirm` 或干脆不暴露 |
| 示例只关 MCP | 不带 `--mcp` 启动 `suite_gallery` 的 `automation` demo；注意该 demo 的 TCP 控制通道是无条件启动的，需要关闭时改示例代码或自己不要调用 `start_control_channel` |

> 目前 MCP 与控制通道共用 `control-channel` feature，没有单独的 `mcp` feature。

## 7. 演示

`examples/showcase` 的 `suite_gallery` 里有一个自动化演示：

```bash
# 只启动 TCP 控制通道
cargo run -p showcase --bin suite_gallery -- automation

# 同时启动 MCP stdio 服务端（握手信息改打到 stderr）
cargo run -p showcase --bin suite_gallery -- automation --mcp
```

演示注册了三条 `RemoteExposure::Allowed` 命令：`automation_demo::Increment`、`automation_demo::Decrement`、`automation_demo::Reset`，
分别对应窗口里的计数器加一、减一、归零。启动后终端会打印：

```text
RGPUI_CONTROL_CHANNEL=127.0.0.1:52341
RGPUI_CONTROL_KEY=0123456789abcdef0123456789abcdef
```

窗口里也会显示地址与密钥。可以用上面的 PowerShell 片段发 `command.dispatch`，或把应用配进 MCP 客户端发 `tools/call`，
窗口计数器会随调用实时变化。

## 8. 常见问题

- **请求发出去没有响应**：确认 rgpui 事件循环正在运行，且前台执行器在驱动；`McpServer::start_stdio` 只是把请求排队，需要主线程处理。
- **MCP 客户端报解析错误**：stdout 被日志或 `println!` 污染了，把日志改到 stderr。
- **`tools/call` 报未知工具**：命令是 `Hidden`（默认），或工具名转义不对（`::` 会变成 `__`），或撞名后带了 `_2` 后缀。
- **`Confirm` 命令总被拒**：`"confirm": true` 要放在 `params` 顶层，不是 `arguments` 里。
- **命令执行卡住界面**：派发在主线程同步执行，耗时逻辑应改为后台任务，命令只负责触发。
- **多个客户端同时调用**：MCP 读线程串行处理；控制通道受 `max_connections` 限制且队列有界，超限会等待或断开。

## 9. 源码位置

| 内容 | 位置 |
|------|------|
| MCP 服务端（initialize / tools/list / tools/call、工具名映射） | `crates/rgpui/src/mcp.rs` |
| 控制通道（TCP JSON-RPC、鉴权、队列、调度器） | `crates/rgpui/src/control_channel.rs` |
| 命令注册表与 `RemoteExposure` | `crates/rgpui/src/commands.rs` |
| 演示 | `examples/showcase/src/bin/suite_gallery.rs`（`mod automation`） |
| API 速查 | `skills/rgpui/references/commands-ribbon-viewport.md` |
