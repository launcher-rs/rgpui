# 框架级热更新（实验性）

> 分支：`research/hot-reload` ｜ 状态：可用，但**只覆盖一类改动**（函数体），且局限在 tip crate
> 本文汇总用法、实测数据、优势、边界、已知问题与优化候选，是这条线的唯一权威文档。

## 1. 它是什么

基于 `dx`（dioxus-cli）的 devserver + `subsecond` 的**函数级机器码补丁**：保存源码后，
dx 增量编译出一个只含改动函数的 dylib，进程把它加载进来，把旧函数的入口重定向到新函数体。

进程不重启、实体（Entity）不重建、窗口不关闭，所以**界面状态、滚动位置、输入框内容、计数全保留**。

这与此前被移除的三个原型方案不是一回事，别混：

| 方案 | 做法 | 结局 |
|---|---|---|
| 数据帧热更新 | 只换渲染数据，代码不变 | 改逻辑要重启，价值低 |
| ABI 换库 | 编译新 dylib 替换旧库 | 类型一变就崩 |
| 热替换视图模块 | 用动态模块换整个视图 | 边界太窄、状态易丢 |
| **本文这套** | subsecond 函数级补丁 + 框架边界埋点 | 保留 |

## 2. 四块拼图（谁在做什么）

| 组件 | 位置 | 职责 |
|---|---|---|
| 边界埋点 | `crates/rgpui/src/view.rs` `AnyView::render` | 把视图 render 的调用点交给 `subsecond::HotFn::current(..).call(..)`，让跳板表能重定向到补丁函数；`not(hot-reload)` 或发布构建直接调用原函数，零开销 |
| 连接器 | `crates/rgpui/src/hot_reload.rs` | 读 `DIOXUS_DEVSERVER_IP/PORT`，连 devserver，过滤 `for_pid == 本进程` 的补丁，`apply_patch` |
| 栈探测修复 | `crates/rgpui/src/view.rs` `repair_stack_probe_thunks()` | Windows 专属：改写补丁 dylib 里的 `__chkstk` 跳板（根因见 §6 P1） |
| 自动重绘 | `hot_reload.rs` `request_redraw` + `crates/rgpui-windows/src/platform.rs` | 补丁在 devserver 线程装载，那里拿不到 `&mut App`，改用平台注册的「任意线程可调用」钩子，向每个窗口 `PostMessageW(WM_GPUI_FORCE_UPDATE_WINDOW)` |

装载顺序是固定的，不能换：

```
apply_patch  →  repair_stack_probe_thunks  →  request_redraw
```

少了第二步，栈帧 > 4KB 的补丁函数在下次 render 的序言就崩；少了第三步，界面停在旧画面上，
非要动一下鼠标才刷新。

## 3. 怎么用

### 3.1 应用侧（最小改动，两条）

```toml
[dependencies]
rgpui = { path = "…/crates/rgpui", default-features = false }
```

```rust
application().run(|cx: &mut App| {
    rgpui::theme::init(cx);              // 你的现有初始化
    rgpui::hot_reload::connect();        // ← 必须显式调用，且在 open_window 之前
    cx.open_window(…);
});
```

`connect()` 在非调试构建、未开 feature、无 devserver 环境变量时都是**空操作**，可以长期留在代码里。

> **踩坑提醒**：不要在 `[dependencies]` 里直接写 `features = ["hot-reload"]`。那样 rgpui
> 会**永远**带这个 feature，`cargo build --release` 也甩不掉，开关等于失效。
> 开关只走下面 `[features]` 的转发，默认关闭。（这条是实测踩出来的，见 §4.2。）

### 3.2 换掉 dx 的地址来源（自有 CLI / 自建 server）

`connect()` 的地址默认取自 dx 注入的环境变量。要让自家 CLI 接管，有两条路，
不必再伪装成 `DIOXUS_DEVSERVER_IP` / `DIOXUS_DEVSERVER_PORT`：

```rust
// 方式一：代码里直接给地址。三种写法都接受，内部归一化成
// ws://host:port/_dioxus（aslr_reference / build_id / pid 这串 query 由 devtools 自己拼）。
rgpui::hot_reload::connect_at("127.0.0.1:9911");
```

```bash
# 方式二：环境变量。优先级高于 dx 的两个变量。
RGPUI_DEVSERVER_ADDR=127.0.0.1:9911 ./my_app
```

`connect_at` 返回 `bool`，含义是**地址是否可解析**，不代表已经连上——真实连通性是
异步的（内部另起线程），要确认请看 `is_connected()`。它与 `connect()` 共用一次性保护，
先调用者生效。`RGPUI_DEVSERVER_ADDR` 设了但写错时**不会**静默回退到 dx，
会在 stderr 打一行 `无法解析`——显式配置错了应该看得见。

服务端侧只要满足两条契约，应用侧一行都不用改：

| 要求 | 值 |
|---|---|
| 端点 | WebSocket，路径 `/_dioxus`（query 随意，客户端会带 `aslr_reference` / `build_id` / `pid`） |
| 消息 | 文本帧 JSON：`{"HotReload":{"jump_table":{…},"for_pid":<目标 pid>}}` |

`jump_table` 就是 `subsecond` 的 `JumpTable` 的 JSON 形式；`for_pid` 与本进程不符的消息
会被应用直接丢弃。换句话说，**这套客户端不认 dx，只认这个协议**——`dx serve` 与自建
server 在这一层完全等价。

> **但别急着自建补丁编译器**：把 `dx tools hotpatch` 当成「外部可调的补丁编译器」这条路，
> 在 Windows 上实测走不通（`undefined symbol: main`，见 P12）。原因是补丁链接用的是
> msvc 参数（`/DLL /EXPORT:main`）配 lld-link，两者不兼容。眼下真正可用的组合仍是
> **`dx serve --hot-patch` 自己那一套**：自有 CLI 若想接管，桌面档就 spawn 它当子进程，
> 只做参数拼装、日志转发与端口管理，协议和补丁都交给它。`connect_at` 的价值在于
> 「哪天换成自己的 server，应用侧一行都不用改」，而不是现在就绕开 dx。

### 3.3 应用 crate 还要两处配置（独立项目尤其容易漏）

```toml
[features]
# dx 的 --features 作用于 --package（你的包），所以必须自己转发一次
hot-reload = ["rgpui/hot-reload"]

[profile.rgpui-hot]
inherits = "dev"    # 必须保住 debug_assertions：subsecond 只在调试构建下换补丁
debug = 0           # 砍掉完整调试信息，缩短补丁链接
incremental = true
```

自定义 profile 只能写在 **workspace 根**的 Cargo.toml（独立 crate 就是它自己）。

### 3.4 启动

```bash
dx serve --hot-patch --platform server --open false \
  --addr 127.0.0.1 --port 9911 \
  --package <包名> --bin <bin名> \
  --features hot-reload --profile rgpui-hot
```

仓库里已封好：`bash scripts/rgpui-dev.sh <bin> [port]`（默认包 `showcase`，用于本仓库示例）。
脱离本仓库的项目照抄 `run.sh`，改 `--package` / `--bin` 两个地方即可。
需要 `dioxus-cli`（本机实测 0.8.0-alpha.4 可用），**不需要 `Dioxus.toml`**。

### 3.5 判断是否通了

```
[rgpui-hot] 已连接 devserver 127.0.0.1:9911，编辑函数体保存即热更新
```

没有这一行 → feature 没转发、dx 没注入环境变量，或端口不通。

### 3.6 一条命令：预检 + dx + 编辑守卫

「这次保存到底能不能出补丁」不用猜，也别靠翻日志倒推。一条命令把三件事串起来：

```bash
# 应用 crate 目录里（rgpui 仓库根要加 --package / --bin）
cargo run -q -p rgpui-hot-guard -- dev --bin form_gallery --package showcase
# 只做预检、不启动：加 --dry-run
```

启动前的五项预检，命中的都是「白等一场构建」或「补丁根本收不到」：

| 检查 | 不过时的处理 |
|---|---|
| `dx` 能不能用（需 0.7.10+） | 报装法并退出 |
| 项目 `[features] hot-reload` 是否转发到 `rgpui/hot-reload` | 拒绝启动（dx 的 `--features` 作用在 `--package` 上，不转发等于没开） |
| `[profile.rgpui-hot]` 是否 `inherits = "dev"` | 拒绝启动（丢了 `debug_assertions`，埋点全被 cfg 掉） |
| 应用是否调用 `connect()` / `connect_at()` | 拒绝启动 |
| devserver 端口是否被残留 dx 占着 | 告警（换端口或先杀掉） |

起来以后守卫生效。它用 `syn` 解析保存前后的 AST，按条目名比对「结构指纹」（签名、字段、泛型、
属性、`static`）和「内容指纹」（函数体、`const` 的值、trait 默认实现）：

| 你改了什么 | 守卫输出 | 实际发生 |
|---|---|---|
| 函数体、`const` 的值 | `✅ 只改了函数体或常量值 → 会出热补丁` | 几秒后 `热补丁已装载`，实体状态不丢 |
| 签名、结构体字段、`static`、增删条目 | `⚠️ 这次改动不能热补丁` + 具体是哪一条 | `dev` 当场重启 dx 做干净重建（实测 27.7s 重起、应用自动回来）；不用 `dev` 时才是坏补丁 → panic 退出（见 P6） |
| 注释、空行、格式化 | 不打印 | 出补丁但界面无变化 |

同一条命令、同一个进程里的实测（`rgpui_ceshi`）：

```text
✅ src\main.rs — 只改了函数体或常量值（常量 VERSION）→ 会出热补丁
307.99s  INFO Hot-patching: src\main.rs took 15108ms
308.00s ERROR [rgpui-hot] 热补丁已装载
```

改结构体字段时，同一终端会先出 `⚠️ 改字段/变体：结构体 HotTest`，然后**当场重启 dx**：

```text
⚠️  src\main.rs → 这次改动不能热补丁（dx 照样会发补丁，但补丁和应用的内存布局对不上）：
     · 改字段/变体：结构体 HotTest
     → 由本进程重启 dx 做一次干净重建（实体状态会丢）…

→ 重启 dx：这些改动发成补丁会让应用 panic 退出（view type must match → abort）
→ dx 已重启（pid 18264），正在干净重建；窗口会重新起来，实体状态会丢

 30.93s  INFO Build completed successfully in 27.70s, launching app! 💫
 34.89s ERROR [rgpui-hot] 已连接 devserver 127.0.0.1:9913，编辑函数体保存即热更新
```

重启后的新会话照常能收补丁（继续把 `VERSION` 12 → 13：`took 7288ms` → `热补丁已装载`）。

拦补丁的窗口只有 6~15 秒，而「不发这次补丁」在 dx 外部没有任何开关可用，所以手段只能是
杀进程树再重起：`Output::wait()` 在 `--interactive false` 下直接 `pending()`，
dx 自己那个 `r` 键在这里**收不到**（`dioxus-cli` 只在交互分支里读键盘事件）。

也可以只跑守卫、和已经在跑的 `dx serve` 并排（`watch` 是默认模式）：

```bash
cargo run -q -p rgpui-hot-guard -- watch --src examples/showcase/src
```

`const` 的**值**算内容而不是结构，是刻意的：`const VERSION: u32 = 6` 改成 7 会被内联进函数体，
这是目前最可靠的补丁自检方式；把它算成结构，守卫就会对唯一可靠的验证路径天天误报。

判定是启发式的，最终以 dx 日志里的 `热补丁已装载` 为准。`--once` 只做一次基线扫描并打印
「几个文件、几个条目」，用来确认目录盯对了（`examples/showcase/src` 是 8 个文件 / 1633 个条目）。

### 3.7 不依赖 dx：`rgpui dev serve`（S4，2026-12-07 实测通过）

自研 CLI 已经能把整条链路接起来，不需要 `dx serve --hot-patch`：

```bash
cargo build -p rgpui-cli
cd <你的应用目录>
../rgpui/target/debug/rgpui.exe dev serve --bin <应用 bin> --port 9913 \
  --target-dir ../rgpui/target
```

`--target-dir` 等价 `CARGO_TARGET_DIR`，所有会构建的子命令（`build` / `link-probe` /
`link-dll` / `patch` / `serve`）都支持。`--no-spawn` 则不代管应用进程：结构改动时
只重建基线并等手动重启的应用重新连接，不会擅自替你起一个。

它做四件事：胖构建（垫片抓链接参数并留 `.o`）→ 复制 exe/pdb 成 `.rgpui/` 基线
并从副本启动应用 → 起最小 devserver（收 `?aslr_reference&pid`，按 pid 下发
`HotReload` 消息）→ 盯 `src/` 变化，`cargo` 增量重编后产出 thin 补丁 + 跳板表并下发。

实测：`VERSION 19 → 20` 保存后，窗口标题变为 `v20`、输入框内容与点击数保留、
进程未重启，日志依次出现 `热补丁已装载`、`栈探测跳板已改写 8 处`、
`已请求整窗重绘，保存即见`（完整数据与三个锚点坑见 `docs/own-cli.md` §3.2 / §4.3）。

结构改动（改签名/字段/`static`/新增条目）不用手工干预：`serve` 复用
`rgpui-hot-guard` 的 syn 双指纹，保存时打印判定，然后杀进程树、重新胖构建、
起新基线并重连（实测新增一个 `const` 后 pid `15328 → 10076`，随后补丁继续可用）。
重启会丢实体状态——这是布局变化的硬边界，不是故障。

## 4. 实测数据

### 4.1 开发期：热更新 vs 不热更新

| 场景 | 数据 |
|---|---|
| 无热更新：冷构建（showcase） | 6m16s；改一行增量重建 47s **且要重启，状态全丢** |
| 热更新：showcase 首次补丁 | 630.43s 装载，`Hot-patching took 30759ms`，跳板改写 **29 处**（映射条目 3059） |
| 热更新：showcase 第二次补丁 | 722.69s 装载，`took 28120ms`，仍 29 处，界面自动变（两个不同状态各一张截图） |
| 热更新：独立小项目（`rgpui_ceshi`，200 行 bin） | 补丁 `took 6189~7019ms`，**保存→装载 5.6s**，跳板 9 处（映射条目 700） |
| 独立项目首次全量编译 | 复用 rgpui `target` 时 243s；之后改 rustflags 全量重建 553s |
| 独立项目 bin 重建（非补丁） | 16s |

结论：**补丁耗时随 tip crate 体积线性涨**（小项目 6s，showcase 28s），不取决于依赖规模。
无热更新与热更新的边际差异，就是「47s + 重启丢状态」对「6~28s + 状态全留」。

调试构建里唯一被加进去的运行时成本，是 `AnyView::render` 每次多走一次
`subsecond::HotFn::current(..)`（跳板表查表 + 间接调用），release 与大函数体无此开销。

### 4.2 发布期：feature 开与不开

同一个项目（`rgpui_ceshi`）、同一台机器，`cargo build --release --target x86_64-pc-windows-msvc`：

| 配置 | 产物大小 | 说明 |
|---|---|---|
| 不开 `hot-reload` | 13,565,440 B | 基线 |
| 开 `hot-reload`（平台钩子按 `debug_assertions` 门控后） | 13,565,952 B | **+512 B（+0.004%）** |
| 开 `hot-reload`（门控之前） | 13,585,408 B | +19,968 B（+0.15%），多出来的是那个永远不会被调用的重绘钩子 |

- **`subsecond` / `dioxus-devtools` 不会被链接进发布产物**：release 下所有 `HotFn` 调用点都被
  `cfg(debug_assertions)` 换成直接调用，这两个 crate 只是被编译（占 target 空间），没有符号进 exe。
- **devserver 相关代码整体消失**：`hot_reload::imp`（连接、`apply_patch`、日志）整个模块
  是 `cfg(all(feature, debug_assertions, not(wasm)))`，`connect()` 在 release 就是个空函数。
- 因此 release 不是「优化了」，而是**功能直接不参与，代价趋近于零**。剩余 512 B 来自仍被编译的
  真实 `hot_reload` 模块本身（静态变量与几个空函数），属于噪声级。
- 反过来说：**release 里开这个 feature 没有任何收益**。要么不加，要么像本仓库一样由发布流水线
  决定——`hot-reload` 只在 dev 构建传 `--features hot-reload` 即可，不需要为发布单独维护清单。

## 5. 优势

- **状态零丢失**：进程、实体、窗口都不重建，改 render 的排版/文案/逻辑时不用重新点回现场。
- **改动生效范围不受限**：函数体里可以改布局、改颜色、改判断、改字符串、改数字，
  跳板表连 rodata 重定位一起处理（实测改中文字符串字面量也能生效）。
- **零发布风险**：`not(hot-reload)` 与发布构建下是直接函数调用，`subsecond` 不参与；
  实测 release 开启该 feature 仅比不开多 512 B（+0.004%，详见 §4.2），可以长期保留在代码里。
- **接入成本低**：应用侧两条（feature + `connect()`），框架侧不需要改业务代码。
- **不需要 `Dioxus.toml`、不需要改 crate 结构**，普通 `cargo` 工程直接 `dx serve --hot-patch`。

## 6. 已知问题（含根因与现状）

### P1 `__chkstk` 跳板吃掉 `rax`，补丁函数必崩 —— ✅ 已修（Windows）

dx 生成的补丁 dylib 把所有跨镜像调用写成 `48 b8 <imm64>; ff e0`（`movabs rax,<绝对地址>; jmp rax`）。
这个跳板的 8 字节立即数**不在 `.reloc` 表里**（实测 708 个跳板 0 个被覆盖），`apply_patch` 只平移
`JumpTable::map`，管不到它们。而 Windows x64 栈帧 > 4KB 的函数序言是

```
push rbp; mov eax, <帧大小>; call __chkstk; sub rsp, rax
```

`__chkstk` 的入参就在 `rax`——跳板先把它换成函数地址，探测长度变成 `0x7ff7…`，一路踩爆 guard page。
**跳板地址完全正确也照样崩**，问题不是地址，是寄存器被占用。

修法：扫 `.text` 里 `mov eax,<帧大小>; call <thunk>` 形态的栈探测点，把 thunk 原地改写成
`ff 25 02 00 00 00`（`jmp qword ptr [rip+2]`）+ 原立即数作为数据槽，不触碰任何通用寄存器；
必须在 `apply_patch` 之后、下次 `render` 之前做。栈帧 < 4KB 的函数不探测，不受影响，
所以「小函数能热更、大函数一改就崩」是这个问题最典型的表现。

### P2 用 `#[ctor]` 自动连接会递归爆栈 —— ✅ 已改为显式 `connect()`

补丁 dylib 里也链接了 `rgpui`，被 `libloading` 加载时会把 ctor 一并执行，于是在 `apply_patch`
的调用栈里再次连接 devserver 并递归。必须由应用在启动时显式调用一次。

### P3 事件驱动：补丁装好了界面不动 —— ✅ 已修

rgpui 只在有事件时重绘。补丁在 devserver 回调线程装载，那里既没有 `&mut App` 也投不了框架事件，
于是「代码是新的、画面是旧的，动一下鼠标才刷新」。现由平台注册可从任意线程调用的钩子，
装载成功后直接投递强制重绘消息。

### P4 跳板按立即数去重会漏改 —— ✅ 已修

早期按立即数值去重，同一目标地址的多处跳板只改一处（实测只改 3 处），仍然崩。
改为**按 thunk 位置去重**后一次改全 29 处。这条教训适用于任何「按值去重机器码」的补丁工具。

### P5 保存一次可能触发多轮补丁，看起来「迟几拍」 —— ❌ 未解

编辑器若在一次保存里写多次内容（先写 `main.rs.tmp-<pid>` 再改名、或保存后自动格式化再存一次），
dx 会把每次内容变化都当成一轮补丁，各 6~7s 且**串行**处理。日志里表现为连续多条
`Hot-patching: src\main.rs.tmp-xxxx took …`，用户观感就是「慢几个节拍」，中间还可能短暂闪回旧内容。

现状：dx 侧没有忽略规则可配；缓解手段只有关掉编辑器的 formatOnSave、避免连按保存。
dx 对「内容相同、只改 mtime」的写入会按内容判重跳过，`touch` 不会触发补丁。

### P6 改结构体会 panic 退出 —— ✅ 已解（编辑守卫 + 自动重启）

热补丁只能替换函数体。改签名、结构体字段、`static`、新增/删除条目时，dx **不会**退化成全量重建，
而是照旧把补丁发下来；补丁装载成功，紧接着应用在内置的类型断言上 panic：

```text
 67.83s  ERROR [rgpui-hot] 热补丁已装载
 67.83s  ERROR thread 'main' panicked at crates/rgpui/src/view.rs:22:19: view type must match
 67.95s  ERROR thread caused non-unwinding panic. aborting.
 68.26s  ERROR Application [server] exited with error: exit code: 0xc0000409
```

`dx serve` 自己还活着，只有应用死了。救它的办法是重建，但 `r` 只在 dx 的**交互模式**下有效；
`dev` 为了不让 dx 的全屏 TUI 盖掉守卫输出给 dx 传了 `--interactive false`，此时键盘事件一个都不读
（`dioxus-cli` 的非交互分支直接 `pending()`）。所以 `dev` 改由自己动手：判定为结构改动就杀进程树、
重起 dx，改走干净重建（§3.6）。

判定的价值不只是「提醒一句」，是**提前拦掉一次应用 abort**。实测对照（`rgpui_ceshi`，dx 0.8.0-alpha.4）：

| 保存内容 | 守卫 | dev 实际做的 |
|---|---|---|
| `const VERSION: u32` 11 → 12 | ✅ 会出热补丁 | `Hot-patching: src\main.rs took 7866ms` → `热补丁已装载` → `已请求整窗重绘` |
| `struct HotTest` 加 `touched: bool`（含初始化） | ⚠️ 改字段/变体：结构体 HotTest | 重启 dx → `Build completed in 27.70s` → 应用重新连上；日志里没有 `view type must match`、没有 `0xc0000409` |
| 重启后再改 `VERSION` 12 → 13 | ✅ 会出热补丁 | `took 7288ms` → `热补丁已装载`（新会话照常工作） |

对照：不经过 `dev` 直接让 dx 收这次结构改动，就是上面那段 `took 9498ms` → 装载 → abort 的日志。

一次改动拆成两次保存（先加字段、再补初始化）时，第二次的判定是「只改了 `HotTest::new` 的函数体 → 会出补丁」，
这句在语义上没错（重建后确实可补丁），但读者容易误会；守卫会在 20 秒内附一句
「N 秒前那次保存触发了重启，dx 可能还在重建」。

### P7 单轮补丁 6~7s 是 dx 侧固定成本 —— ❌ 未解

实测换链接器无效：

| 链接器 | 补丁耗时 |
|---|---|
| 默认 `link.exe` | 6523ms / 6198ms |
| `rust-lld` | 7019ms / 6189ms |

说明时间花在补丁产物构建 + 跳板表生成上，不是链接。应用层没有可调参数。

> 注意别把这条读成「那我把 lld 去掉」：`linker = "rust-lld"` 虽然不加速，却是 `dx serve`
> 在这台机器上能构建成功的前提（去掉后 Fat 构建的 proc-macro 链接报 `LNK1104`，而同样的代码
> `cargo build` 能过）。详见 P12 末尾。

### P8 非 Windows 平台未验证，且没有重绘钩子 —— ❌ 未解

`repair_stack_probe_thunks` 是 `target_os = "windows"` 专属；`set_redraw_hook` 只有
`crates/rgpui-windows` 注册。macOS / Linux 上补丁能装载，但 `request_redraw()` 返回 `false`，
日志会提示「平台未注册重绘钩子，需动一下窗口才会刷新界面」。macOS 还需单独确认
mach-o 侧是否存在类似 P1 的跳板寄存器问题。

### P9 只 patch tip crate —— 设计边界

dx 只对 `--bin` 所属的包打补丁。改 `rgpui`、`rgpui-markdown` 这些库里的代码**不生效**，
必须重启。反过来讲，这也是为什么框架侧的埋点必须放在库 crate 里而不能指望热更：
库代码本身是不可 patch 的，它的作用只是把「调用点」暴露给跳板表。

### P10 失败可观测性弱 —— 部分缓解

补丁失败、跳板改写 0 处、重绘钩子缺失，目前都是 `eprintln!("[rgpui-hot] …")` 打到 stderr
（dx 把它标成 ERROR 行）。没有结构化状态、没有 UI 提示，也没有「补丁版本号」可以确认当前跑的是哪一版。

### P11 release 里白编进一个永不调用的重绘钩子 —— ✅ 已修

平台构造时无条件注册 `set_redraw_hook`，release 下 `connect()` 是空实现，这个钩子永远不会被调用，
但它把闭包、`Arc`、`PostMessageW` 投递代码一起带进了发布产物：实测 **+19,968 B（+0.15%）**。
现按 `cfg(debug_assertions)` 门控，release 下不再注册，差距降到 **+512 B（+0.004%）**。

### P12 `dx tools hotpatch` 在 Windows 上跑不通 —— ❌ 未解（外部组件）

想绕开 `dx serve`、用 `dx tools hotpatch` 当「外部补丁编译器」时，实测直接失败：

```
12.75s ERROR Failed to generate patch: rust-lld: error: <root>: undefined symbol: main
```

接口本身是对的，问题在最后一步链接：

| 环节 | 实测 |
|---|---|
| `dx build --fat-binary --json-output` | stdout 是 JSONL 日志；`json` 字段里 `BuildsFinished.client` 才是 `StructuredBuildArtifacts`（`assets` / `cwd` / `exe` / `link_args` / `rustc_args` / `rustc_envs`，实测 153 KB、696 个 rustc_args、395 个 link_args） |
| `--aslr-reference` | 只吃**十进制**，写 `0x...` 报 `invalid digit found in string` |
| `dx tools hotpatch < artifacts.json` | 解析成功，随后在补丁链接阶段崩：`undefined symbol: main` |

根因是参数方言不匹配：`select_linker()` 在 msvc 下返回 rustup 的 `lld-link`，而
`thin_link_args` 的 msvc 分支传的是 link.exe 语法（`/DLL`、`/EXPORT:main`、`/PDBALTPATH:…`），
lld-link 找不到那个导出。用 `CARGO_TARGET_…_LINKER=link.exe` 覆盖只会更糟——dx 的
`use_dx_linker` 会把 linker 换成 `dx.exe` 自举，再踩 `/LIBPATH:C:\Program Files\…` 未加引号，
报 `LNK1104: cannot open file 'Files\Microsoft.obj'`。

**顺带一个反向的坑**：把项目 `.cargo/config.toml` 里的 `linker = "rust-lld"` 删掉（改用默认
`link.exe`）会让 `dx serve` 的 Fat 构建失败——proc-macro 的 cdylib 链接报 `LNK1104`，
而**同一份代码 `cargo build` 却能过**，说明是 dx 自举链接路径与 link.exe 的组合问题。
所以那个配置项别随手删（它确实不加速，但删了会坏构建）。

结论：补丁编译暂时只能由 `dx serve --hot-patch` 完成（spawn 它），或等 dx 修上游 msvc 补丁链接。

这条也说明：判断「release 有没有代价」不能只看 feature 名，要看**有没有未被 cfg 掉的注册点**。

## 7. 硬边界（不是 bug，是方案本身）

- 只有**函数体**和 `const` 的值能改。改签名 / 字段 / `static` / 增删条目必须整窗重建：
  `dev` 检测到这类改动会自己重启 dx（P6），绕过它直接收补丁会让应用 panic 退出。
- 只有**tip crate** 能改。
- 状态必须放 `Entity`，不能放 `static` 或自建缓存视图结构，否则补丁后内存布局对不上。
- 发布构建（`--release`）与未开 feature 的构建，整条链路是空实现（实测差异见 §4.2）。

## 8. 风险与回退

- 补丁机制失败时**不会损坏磁盘上的源码**，最坏情况是进程崩掉，重新 `run.sh` 即可。
- 崩溃现场可通过「改动是否包含 > 4KB 栈帧的函数」快速判断是否回到 P1 类问题。
- 出问题想彻底甩掉：去掉 `--features hot-reload` 就是普通 dev 构建，行为与没有这个 feature 一致。

## 9. 候选优化（按收益/成本排序）

1. ~~**编辑守卫**~~ —— ✅ 已实现：`crates/rgpui-hot-guard`（`syn` 解析 + 结构/内容双指纹，
   见 §3.6 与 P6），并已收成一体启动器 `rgpui-hot-guard dev`（预检 + dx + 判定）。
2. ~~**在补丁发出前拦住它**~~ —— ✅ 已实现：判定为结构改动时 `dev` 杀进程树并重起 dx，
   改走干净重建（§3.6 / P6，实测 27.7s 重起、无 abort）。唯一没解决的是「成分」——
   重启是整窗重建，不能只重建受影响的部分；连续保存会连续触发重启，目前靠
   `RESTART_REMINDER`（20s）给第二次保存加提示来缓解。
3. **补丁合并 / 去抖**：在 dx 之外加一层，把短时间内的多次内容变化合成一次补丁，
   直接消掉 P5 的多轮串行。若 dx 侧改动受限，可以在本地 wrapper 里做。
4. **macOS / Linux 的重绘钩子**：在 `rgpui-macos` / `rgpui-linux` 里照 `platform.rs` 的写法注册
   `set_redraw_hook`，并在 macOS 上确认是否存在同类跳板寄存器污染。这让 P8 从「不支持」变「支持」。
5. **补丁耗时剖析**：在 dx 的补丁管线里分段计时（cargo 增量编译 / 跳板表生成 / dylib 链接），
   确认 6s 的真正分布。现在只能确定「不是链接器」。
6. **可观测性**：把补丁编号、装载耗时、跳板改写数做成可查询状态（`hot_reload::status()`），
   并在调试窗口角标显示当前补丁号，解决 P10「不知道跑的是哪版」。
7. **跳板修复通用化**：把「扫描并改写不碰寄存器的间接跳转」抽成工具函数，
   顺带覆盖 `__chkstk` 之外的序言形态（如 `sub rsp` 前的其它寄存器依赖），减少未来踩坑。
8. **库级热更**（研究性）：把 render 的边界埋点扩展到库 crate 的公共入口，
   让「改 rgpui 内部实现」也有机会生效，越过 P9。成本高，需先解决跨 crate 的跳板表覆盖。
9. ~~**绕开 dx 的补丁通道**~~ —— ✅ 已实现：`rgpui dev serve`（§3.7）自己完成
   构建、stub、跳板表和下发，端到端窗口文字变更已实测。剩下的只是 S5：把编辑守卫的
   结构判定与自动重启从 dx 路径搬过来。

## 10. 排错速查

| 日志 | 含义 | 动作 |
|---|---|---|
| 无 `已连接 devserver` | 通道没建立 | 查 feature 转发、`connect()` 位置、端口 |
| `RGPUI_DEVSERVER_ADDR 无法解析` | 自建地址写错（显式配置不静默回退） | 改成 `host:port` 或 `ws://host:port/_dioxus` |
| `devserver … 不可达` | 环境变量在但连不上 | dx 没起来 / 端口被占 |
| `热补丁已装载` 但界面不变 | 平台没钩子，或改的是禁区 | 看下一行是否 `需动一下窗口`；查 P6 |
| `未发现需要修复的栈探测跳板` | 补丁函数栈帧都 < 4KB，正常 | 无需处理 |
| `栈探测跳板已改写 N 处` | 正常 | N 为 0 以外都说明有 >4KB 函数被补丁 |
| 补丁后立即崩溃（无 panic 文本） | 疑似 P1 类问题复发 | 检查是否新平台/新序言形态 |
| `panicked at … view type must match` | 改了类型/字段/`static`（P6） | 用 `dev` 跑，它会在保存时自动重启；绕过 `dev` 才需要手工重建 |
| `Application [server] exited … 0xc0000409` | 同上，panic 无法展开被 abort | 同上 |
| `→ 重启 dx：…` / `dx 已重启（pid …）` | 结构改动的正常收尾（不是故障） | 等一次重建（实测 27s 上下），窗口会重新起来 |
| `补丁装载失败：…` | `apply_patch` 返回错误 | 多为跳板表与当前进程不匹配，重启 |
| 连续多条 `took …ms` | 一次编辑触发多轮（P5） | 关 formatOnSave，别连按保存 |

## 11. 代码位置

| 内容 | 文件 |
|---|---|
| 连接、装载、重绘钩子 | `crates/rgpui/src/hot_reload.rs` |
| render 边界埋点、栈探测修复 | `crates/rgpui/src/view.rs` |
| 非 hot-reload 的空实现桩 | `crates/rgpui/src/rgpui.rs` |
| Windows 钩子注册与消息处理 | `crates/rgpui-windows/src/platform.rs`、`events.rs` |
| feature 定义 | `crates/rgpui/Cargo.toml`（`hot-reload = ["dep:subsecond", "dep:dioxus-devtools"]`） |
| 专用 profile | 根 `Cargo.toml`（`[profile.rgpui-hot]`） |
| 启动脚本（dx 路径） | `scripts/rgpui-dev.sh` |
| 自研 CLI（S1~S4） | `crates/rgpui-cli/src/dev/{mod,fat,symbols,shim,stub,thin,jump,devserver,watch,serve}.rs`；垫片 `src/bin/rgpui-linker.rs`（统一 CLI：bin `rgpui`，热更新走 `rgpui dev`） |
| 自研 CLI 蓝图与实测 | `docs/own-cli.md` |
| 编辑守卫 | `crates/rgpui-hot-guard/src/lib.rs`（结构/内容双指纹） |
| 守卫的两种模式 | `crates/rgpui-hot-guard/src/watch.rs`（盯目录 + `auto_restart` 判定）、`src/launch.rs`（预检 + 起 dx + `restart_dx` 干净重建）、`src/proc.rs`（带超时的探测命令、杀进程树） |
| 独立项目样板 | `E:\code\rgpui_code\rgpui_ceshi`（仓库外，含 `run.sh`、`.cargo/config.toml`） |
