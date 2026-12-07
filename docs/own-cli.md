# 自研 CLI 替代 dx：实现蓝图

目标：把 `dx serve --hot-patch` 从依赖链里拿掉，用我们自己的 CLI 完成
「构建 → 起应用 → 监听 → 编译补丁 → 下发 → 生效」整条链路。

本文只讲**要做哪些事、每一件在 dx 里对应哪段代码、我们怎么验证**。
现状与用法见 `hot-reload.md`；本文是实施地图。

## 0. 结论先放这

- 整条链路可以自研，**没有必须依赖闭源/不可复现的环节**：dx 用到的 PDB 解析、
  跳板表生成、补丁下发，全部是公开 crate（`pdb`、`object`）能做的事。
- 真正的难点集中在**一个文件**：`create_undefined_symbol_stub`（dx 的 `build/patch.rs:852`，约 410 行）。
  它负责把「补丁 DLL 里引用、但补丁 DLL 不包含」的符号（std、平台库、未改动的 rgpui 代码）
  定义成**运行中进程里的绝对地址**。没有它，补丁要么链接失败，要么把 std / 平台静态量复制一份，
  于是渲染走不到真正的窗口。
- 因此实施顺序是「先易后难」，且每一步都能单独自证（见 §4）。

## 1. dx 到底做了五件事

| # | 环节 | dx 里的位置 | 我们复用什么 |
|---|---|---|---|
| 1 | **胖构建**：正常 `cargo build` 出 exe，并留下每个 crate 的 rustc/链接参数 | `build/request.rs::cargo_build`、`builder.rs` | 直接用 cargo，自研只需 `--message-format=json` 定位产物 |
| 2 | **符号表**：从 exe 的 PDB 取 `名字 → RVA` | `build/patch.rs:150` 起（`HotpatchModuleCache::create`） | `pdb` crate 自己解析，约 80 行 |
| 3 | **thin 构建**：重新编译 tip crate，取 `.rcgu.o` + 链接参数 | `build/link.rs::compile_workspace_hotpatch` | 关键技巧见 §2 |
| 4 | **stub.o**：把未定义符号定义成运行中地址（`aslr_reference + 旧 RVA`） | `build/patch.rs::create_undefined_symbol_stub` | **需要重写**，COFF 对象格式，约 400 行 |
| 5 | **补丁下发**：跳板表 + devserver | `build/patch.rs::create_windows_jump_table`、`serve/` | 跳板表 ~60 行；devserver 我们自己定协议 |

补丁在应用侧怎么被应用，`rgpui` 已经做完（`subsecond::apply_patch` + `connect_at` 解耦），
**这一半不用动**。

## 2. 关键技巧：让 rustc 自己把链接参数递给我们

dx 用一个 rustc wrapper 记录每个 crate 的 `-C link-arg`，再自己拼链接命令行。
稳定版 rustc 没有 `-Z print-link-args`（实测报错，提示已移除），所以**不要**走「解析 rustc 参数」这条路。

更省事的等价做法：**把自己塞成链接器**。

```text
RUSTFLAGS=-C linker=<我们的 shim>
cargo build --profile rgpui-hot --features hot-reload --bin <app>
```

rustc 会把**最终链接命令的全部参数**（所有 `.rcgu.o`、`.rlib`、`-L`、系统库、`/OUT:`）
原样交给 shim。shim 有两种模式：

| 模式 | 做什么 |
|---|---|
| `fat` | 记下参数（作为后续 thin 链接的基线），原样转给真正的 `link.exe` |
| `patch` | 把 `/OUT:a.exe` 换成 `/DLL /OUT:patch.dll`，追加 `stub.o`，转给 `link.exe` |

好处：cargo 的增量编译、依赖解析、`--extern` 全部保持原样，我们不重写任何 rustc 参数推导；
坏处：需要在 `RUSTFLAGS` 里塞路径（用 `--config` 或环境变量，不动用户仓库配置）。

### 2.1 三个「不做就抓不到」的实测细节

这三条都是踩出来的，代码在 `crates/rgpui-dev/src/bin/linker.rs`：

| 现象 | 根因 | 对策 |
|---|---|---|
| 重放链接报 `LNK1181: cannot open …rustcXXXX\symbols.o` | rustc 链接完就把 `build/<pkg>-<hash>/out/rustcXXXX/` 删了 | 垫片加 `RGPUI_SHIM_KEEP`：在**链接那一刻**把 `.o` 复制出来 |
| 重放链接报 `LNK1181: kernel32.lib` | 库路径不在 argv 里，靠 rustc 设的 `LIB` 环境变量 | 垫片把 `LIB`/`PATH` 一并记录，重放时补回 |
| 只抓到一行 `@C:\…\linker-arguments` | 参数多时 rustc 改用响应文件，**且是 UTF-16LE** | 识别 BOM/零字节分布后展开；转发超 30k 再自己写响应文件 |

第三条在 hello world 上就会触发，真实应用必然如此——忽略它等于整个方案失效。

## 3. 跳板表与下发

`subsecond_types::JumpTable` 只要四个字段：

```rust
lib: PathBuf,          // 补丁 DLL
map: AddressMap,       // 旧进程里的地址 → 新 DLL 里的 RVA
aslr_reference: u64,   // 旧 exe 的 main 地址
new_base_address: u64, // 新 DLL 的 main RVA
```

生成方式（Windows，照 `create_windows_jump_table`）：读两个 PDB（exe 的、patch 的），
按符号名 join，产 `map`。这一段是 dx 那 1655 行里最干净的部分，约 60 行可复现。

下发协议目前是我们自己的：`rgpui` 侧 `connect_at(endpoint)` 已支持任意 `host:port`，
所以可以**完全不用 dx 的 `/_dioxus` 协议**——自己定一个最简 JSON：

```json
{"type":"patch","lib":"C:/.../patch-123.dll","map":[[1234,5678],...],"aslr_reference":140700000,"new_base_address":8192}
```

应用侧收到后调 `subsecond::apply_patch`，再 `invalidate` 整窗重绘。

### 3.1 stub.o 的配方（S3 的核心，已按 dx 源码逐段确认）

`build/patch.rs::create_undefined_symbol_stub`（852 行起）做的事，归纳成四步：

1. 用 `object` crate 读 thin 构建产出的所有 `.o`，收集 undefined 与 defined 符号，**取差集**。
   差集就是「补丁引用、但补丁不打算包含」的东西：std、平台库、没改动的 rgpui 代码。
2. 从 exe 的 PDB 查每个未定义符号的 RVA，换算出运行时绝对地址：
   `abs = aslr_reference + (rva - main_rva)`。
   `aslr_reference` 是**运行时** main 的绝对地址，由客户端连 devserver 时放在 query 里
   （`?aslr_reference=…&build_id=…&pid=…`），服务端从连接参数读。
3. 按符号种类写进新的 COFF 对象：
   - `__imp_xxx` → `.data` 里放 8 字节绝对地址，定义成 Data 符号（link.exe 的 IAT 间接引用）
   - 代码符号 → `.text` 里放跳板。**Windows x64 就是 `48 B8 <imm64> FF E0`**
     （`movabs rax, addr; jmp rax`，14 字节），这是最需要照抄的一段。
4. 把 stub.o 与 thin 构建的 `.rcgu.o` 一起交给 `link.exe`，`/EXPORT:main` 保锚。

自证标准（比「能链接」严）：**补丁 DLL 里不该再出现 std 的符号**。
出现 `___rust_alloc` 之类的公开符号，就说明 stub 没生效、DLL 自带了一份 std——
那种补丁装载成功但界面不动（见 §5 第 3 条）。

## 4. 分阶段与验证方式

每一步都必须能自证，否则不做。

| 阶段 | 内容 | 自证方式 |
|---|---|---|
| **S1** ✅ | 胖构建 + PDB 符号表（`crates/rgpui-dev` 的 `build` / `symbols`） | 打印符号数、`main` 的 RVA、`Render::render` 这类热点函数能被找到 |
| **S2** ✅ | 链接 shim：fat 模式抓参数，patch 模式产出 DLL | 同一个 app 能产出 `.dll` + `.pdb`，符号可枚举 |
| **S3** ✅ | stub.o：未定义符号 → 绝对地址（`rgpui-dev patch`） | 补丁 DLL 能链出来，且不带第二份 std |
| **S4** | 跳板表 + 自建 devserver + 应用侧 apply | 改 `const VERSION` 保存 → 窗口文字变化，且日志无 panic |
| **S5** | 收编 `rgpui-hot-guard dev` 的预检/重启逻辑，删掉对 dx 的 spawn | 卸载 dx 后 `rgpui-dev` 仍能完成一次补丁 |

### 4.1 S2 实测：为什么会产出 28 MB 的「补丁」

在 `rgpui_ceshi`（真实 rgpui 应用）上跑 `link-dll`：

| 指标 | 应用 exe | 重放出来的「补丁」DLL |
|---|---|---|
| 文件大小 | 28110 KB | **28111 KB** |
| PDB 符号数 | 105226 | **105310** |
| `main` 的 RVA | `0x7dc0` | **`0x7dc0`** |

三个数字几乎完全一致，原因很直白：**重放用的就是构建 exe 时那批 obj + 全部 std rlib**，
所以补丁就是应用的一模一样副本（std 的 `___rust_alloc` 等符号全在里面）。

这证明了 S3 不是「优化项」而是**必需项**：不换成「只留 tip crate 的 `.rcgu.o` + stub.o」，
产出的东西既不会被调用（进程还在跑旧代码），又会把第二份 std 拖进进程。

顺带一个结论：抓参数这一环**在真实应用上可行**——75 次链接调用、主链接 56 个对象、
4 个库路径（含 rgpui 自己产出的 `gpui.lib`），全部拿到。

### 4.2 S3 实测：同一份工程，两种链法的差距

`rgpui-dev patch`（thin：只链 tip crate 的 55 个 `.rcgu.o` + stub.o 里的 256 条跳板）：

| 指标 | 有 stub.o（thin） | 无 stub.o（fat 重放） | 应用 exe |
|---|---|---|---|
| DLL 大小 | **123 KB** | 28111 KB | 28110 KB |
| PDB 大小 | **764 KB** | 31476 KB | — |
| PDB 符号数 | **654** | 105310 | 105340 |
| `main` RVA | **0xac60**（新布局） | 0x7dc0（与 exe 相同） | 0x7dc0 |

`main` 的 RVA 变了才是对的——补丁是独立布局，运行时靠跳板表把旧调用点接到新地址。
stub.o 里第一条跳板的实际字节：

```
48 b8 a0 ea 1f 40 01 00 00 00 ff e0     movabs rax, 0x1401feaa0 ; jmp rax
```

`0x1401feaa0` = PE 首选基址 `0x140000000` + (符号 RVA − `main` RVA)。真补丁要把
`aslr_reference` 换成客户端连 devserver 时上报的运行时 `main` 地址。

注意 self-check 的判据：**不能用「补丁里有没有 `___rust_alloc`」判断**。
stub 本身就给这个符号造了跳板，它出现在补丁 PDB 里是正确行为；要看的是
符号数量级（654 vs 105340）。

## 5. 已知坑（都是踩过的）

- **`dx tools hotpatch` 在 Windows 不可用**：它内部 `select_linker()` 在 msvc 下返回 rustup 的
  `lld-link`，却仍按 `link.exe` 语法传 `/DLL /EXPORT:main /PDBALTPATH:…`，报 `undefined symbol: main`。
  自研时**直接用 `link.exe`**，别用 lld-link。
- 删掉 `.cargo/config.toml` 里的 `linker = "rust-lld"` 会让 dx 的 Fat 构建 LNK1104 失败（cargo build 却能过）。
  自研 CLI 走 shim 后不再受这个配置影响。
- 补丁 DLL 加载后如果「界面不变但进程没崩」，多半是**符号绑定到了 DLL 自己的副本**而不是运行进程（S3 没做对）。
- `debug = 0` 的 profile 仍然产出 PDB（msvc 的 publics-only），否则 `pdb` 解析拿不到符号。
- 补丁只能改函数体和 `const` 的值；改结构必须重建（见 `hot-reload.md` P6）。

## 6. 不做的事

- 不复刻 dx 的 wasm / Android / iOS 分支——先在 Windows 桌面跑通。
- 不实现 hot-**reload**（CSS/asset 那种），只做 Rust 函数级 hot-patch。
- 不 vendor `dioxus-cli`（无 lib target，1655+2212+1409 行且强绑 dioxus 配置体系）。
