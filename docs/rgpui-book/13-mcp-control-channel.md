# 外部自动化：控制通道与 MCP

前 12 章都在应用内部写 UI；这一章讲怎么让**应用外部**的脚本、编辑器插件或 AI 客户端驱动同一个应用。
rgpui 提供两条共享同一张方法表的通道：

| 通道 | 传输 | 典型调用方 | 鉴权 |
|------|------|------------|------|
| 控制通道 `ControlChannel` | 本机回环 TCP + 换行分隔 JSON-RPC 2.0 | CLI、脚本、编辑器插件 | 每条请求带密钥（默认随机生成） |
| MCP 服务端 `McpServer` | MCP 标准 stdio（作为子进程被拉起） | Claude Desktop、Cursor 等 AI 客户端 | 由父进程控制 stdio |

两者都把请求经 `RpcDispatcher` 投递回主线程，再走 `App::dispatch_command`，与按钮、快捷键、命令面板
执行的是同一条命令逻辑。

## 13.1 默认状态：默认关闭

先记住三件事，避免“以为开了其实没开”：

1. **编译期**：`mcp` 与 `control_channel` 模块受 `control-channel` feature 门控，而核心 crate 的 `default`
   feature 不包含它。普通应用默认没有这两个模块。
2. **运行期**：没有自动启动。必须显式调用 `cx.start_control_channel(...)` 或 `McpServer::start_stdio(cx)`。
   仓库里唯一调用点是 `examples/showcase` 的 `suite_gallery` 自动化演示，且只有 `--mcp` 参数才启动 MCP。
3. **命令粒度**：命令默认 `RemoteExposure::Hidden`，不进入 `tools/list`，`tools/call` 也按未知工具拒绝。
   需要暴露的命令必须显式标 `Allowed` 或 `Confirm`。

## 13.2 好处与代价

**好处**

- 复用命令注册表：一条 `CommandDescriptor` 就是一个 MCP 工具，描述与参数 JSON Schema 自动从动作 Schema 生成。
- 默认安全：`Hidden` 默认不暴露；`Confirm` 需要显式 `"confirm": true`；控制通道只绑回环地址并强制密钥。
- 线程安全：请求回主线程执行，不会在后台线程直接改 `App` 或窗口状态。
- MCP 走 stdio，不开端口、不分发密钥，适合本地 AI 客户端接入。
- 同一套命令既能给 UI 用，也能给自动化测试和演示用。

**代价与风险**

- **stdout 被独占**：启用 MCP 后 stdout 只能输出 JSON-RPC，日志必须改到 stderr 或文件。
- **能力有限**：只有 `initialize` / `tools/list` / `tools/call`；没有 resources / prompts / `listChanged`，结果只有文本。
- **串行阻塞**：MCP 读线程逐行阻塞等待主线程；耗时命令会卡住整个会话和 UI。
- **`Confirm` 不是用户授权**：它只检查 `params.confirm == true`，被提示注入的客户端可以自己带上；破坏性命令不应暴露，
  或在动作内部做二次确认。
- **无审计**：任何能启动进程并控制 stdio 的本地程序都能调用暴露的命令。
- **增加依赖**：`control-channel` 隐含 `tokio`，增大二进制与依赖树。

## 13.3 如何使用

### 第一步：开 feature

```toml
[dependencies]
rgpui = { path = "…/crates/rgpui", default-features = false, features = ["control-channel"] }
```

### 第二步：启动服务端

```rust
use rgpui::mcp::McpServer;

application().run(|cx: &mut App| {
    rgpui::init_all(cx);

    // 必须持有句柄：drop 即停止泵送。必须在事件循环运行期间使用。
    let _mcp = McpServer::start_stdio(cx).expect("MCP 服务端启动失败");

    cx.open_window(WindowOptions::default(), |window, cx| {
        cx.new(|cx| RootView::new(window, cx))
    })
    .unwrap();
});
```

如果只需要 TCP 控制通道：

```rust
use rgpui::control_channel::ControlChannelOptions;

let channel = cx.start_control_channel(ControlChannelOptions::default())?;
println!("RGPUI_CONTROL_CHANNEL={}", channel.addr());
println!("RGPUI_CONTROL_KEY={}", channel.key());
```

### 第三步：声明命令暴露级别

```rust
CommandDescriptor::new("automation_demo::Increment", "增加")
    .with_description("把计数器加一")
    .with_remote_exposure(RemoteExposure::Allowed) // 直接放行
```

| 级别 | 是否进 `tools/list` | `tools/call` 行为 |
|------|---------------------|-------------------|
| `Hidden`（默认） | 否 | 按未知工具拒绝（`-32602`） |
| `Allowed` | 是 | 直接派发 |
| `Confirm` | 是（描述附确认提示） | 未带 `"confirm": true` 时返回 `isError` 与提示 |

`confirm` 放在 `params` 顶层，不是 `arguments` 里。

### 第四步：客户端接入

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

`args` 取决于应用自己的参数解析；`examples/showcase` 的演示需要 `--mcp`。

### 工具名规则

- 命令 id 中 `[A-Za-z0-9_-]` 之外的字符替换为 `_`，截断到 64 字符：`editor::Save` → `editor__Save`；
- 转义后撞名时按注册表顺序追加 `_2`、`_3`…，`tools/list` 与 `tools/call` 共用同一套消歧结果；
- `inputSchema` 取自动作 JSON Schema，无参数命令为 `{"type":"object"}`。

## 13.4 试一下演示

```bash
# 只启动 TCP 控制通道
cargo run -p showcase --bin suite_gallery -- automation

# 同时启动 MCP stdio 服务端（握手信息改打到 stderr）
cargo run -p showcase --bin suite_gallery -- automation --mcp
```

演示注册了 `automation_demo::Increment`、`Decrement`、`Reset` 三条 `Allowed` 命令，窗口里的计数器会随调用实时变化。
终端打印 `RGPUI_CONTROL_CHANNEL=...` 与 `RGPUI_CONTROL_KEY=...`；用 PowerShell 手动发一条：

```powershell
$client = [System.Net.Sockets.TcpClient]::new('127.0.0.1', 52341)
$stream = $client.GetStream()
$writer = [System.IO.StreamWriter]::new($stream)
$writer.WriteLine('{"jsonrpc":"2.0","id":1,"key":"<密钥>","method":"command.dispatch","params":{"id":"automation_demo::Increment"}}')
$writer.Flush()
[System.IO.StreamReader]::new($stream).ReadLine()
```

## 13.5 如何关闭或收窄

- **彻底不编译**：不启用 `control-channel` feature。
- **不启动 MCP**：不调用 `McpServer::start_stdio(cx)`；示例不传 `--mcp`（注意示例的 TCP 控制通道是无条件启动的）。
- **运行中停止**：drop 持有的 `McpServer` / `ControlChannel` 句柄；`McpServer` 丢弃后调度器停止泵送新请求，
  读线程通常要等客户端关闭 stdin 才退出。
- **只关部分命令**：保持默认 `Hidden`，只给必要命令标 `Allowed`；有破坏性的标 `Confirm` 或不暴露。
- **MCP 与 TCP 的边界**：目前两者共用 `control-channel` feature，没有单独的 `mcp` feature。

## 13.6 安全清单

- 启用 MCP 时，检查所有日志/输出是否走 stderr 或文件，stdout 只留 JSON-RPC。
- 不要给“删除/覆盖/支付/退出”类命令标 `Allowed`；`Confirm` 只能防误触，不能防恶意客户端。
- 控制通道保持默认回环地址；除非确有必要不要绑 `0.0.0.0`。
- 耗时命令只负责触发后台任务，不要在命令里同步做重活。
- 把自动化命令集中放在单独的模块/前缀（如 `automation_demo::*`），方便审计与关闭。

> 完整协议方法表、JSON-RPC 示例、常见问题与源码位置见 [`docs/mcp.md`](../mcp.md)。
