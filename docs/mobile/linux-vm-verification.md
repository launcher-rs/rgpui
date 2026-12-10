# Linux 热更新重绘钩子：虚拟机验证手册

> 适用对象：Linux 虚拟机（有 X11 或 Wayland 图形会话）。
> 代码状态：钩子已实现并在 Xorg/xrdp 虚拟机（X11 + llvmpipe Vulkan）**端到端验证通过**；
> 本文记录 A8 的 Linux 部分，macOS 不在范围内。

## 1. 背景

热补丁在 devserver 的回调线程装载，那个线程没有 `&mut App`，也无法投递框架事件。
没有重绘钩子时，补丁虽已装载，界面要动一下鼠标/键盘才刷新。

Linux 钩子由 `crates/rgpui-linux/src/linux/platform.rs` 的 `LinuxCommon::new`
在 `cfg(debug_assertions)` 下注册：

- 闭包把一个 `()` 投进 calloop channel（发送端只由闭包持有，不进 `LinuxCommon`）；
- X11 / Wayland 客户端把接收端注册进主事件循环；
- 收到消息后遍历所有窗口，调 `request_frame(force_render: true)`，下一帧用补丁后的代码重绘；
- X11 侧**不按 `is_mapped` 过滤**：MapNotify 可能在事件循环接管前送达，内部标志会停在
  `false`，过滤掉就出现「有钩子日志但界面不动」；
- headless 后端没有窗口，钩子存在也没有可见效果。

桌面 `rgpui dev serve` 在 Linux 自动切换到 ELF 链路（`crates/rgpui-cli/src/dev/linux_serve.rs`）：
plain cargo 构建基线 exe（自动带 `-Wl,--export-dynamic` 让 `main` 进 dynsym），
`cargo build --lib --cfg hot_reload_patch` 编出带 `main` 哨兵 + `#[used]` 保活静态的
补丁 `.so`，按 `.symtab` 做跳板表后经 WebSocket 下发。不用 MSVC 垫片 / PDB。

## 2. 前置条件

Linux 虚拟机需要图形会话（`DISPLAY` 或 `WAYLAND_DISPLAY`）和这些系统库：

```bash
sudo apt-get update
sudo apt-get install -y \
  build-essential pkg-config clang \
  libfontconfig1-dev libglib2.0-dev libgtk-3-dev \
  libjavascriptcoregtk-4.1-dev libwebkit2gtk-4.1-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
  libx11-dev libx11-xcb-dev \
  libxcb1-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev
```

Rust stable（含 `clippy`）。把仓库拉到含 Linux 钩子的最新分支：

```bash
git fetch origin
git checkout feat/1.9.0
git pull --ff-only
```

确认图形会话：

```bash
echo "DISPLAY=$DISPLAY WAYLAND_DISPLAY=$WAYLAND_DISPLAY"
```

> 实测备注：`libxcb-shape0-dev` / `libxcb-xfixes0-dev` 的 pkg-config 文件缺失也不影响
> 本链路编译；`subsecond` 在虚拟机里选中 llvmpipe（Vulkan）软件适配器即可渲染。
> 若 X 服务器没有 XInput 指针设备（`Found no xinput mouse pointers`），第 6 步的
> 「点我」计数无法用合成点击验证——rgpui 的 X11 后端只处理 XI2 按钮事件。

## 3. 编译与启动

推荐用自研 `rgpui dev serve`，它自己完成基线构建、起 devserver、启动应用和补丁下发。

终端 A（仓库根目录）：

```bash
cargo build -p rgpui-cli
```

终端 B（进入示例目录）：

```bash
cd examples/hello_mobile
RUST_LOG=info ../../target/debug/rgpui dev serve \
  --bin hello_mobile \
  --port 9913 \
  --target-dir ../../target
```

说明：

- `RUST_LOG=info` 便于看到 render、钩子与 wgpu 适配器日志（应用入口已调
  `rgpui::init_logging()`）；不开也不影响补丁生效；
- `--features hot-reload` 是默认值，不必显式传；
- `--target-dir` 指向仓库的 `target` 目录，等价于 `CARGO_TARGET_DIR`；
- `serve` 会代管应用进程；若想手动启动应用，加 `--no-spawn`，并自行设置
  `RGPUI_DEVSERVER_ADDR=127.0.0.1:9913`；
- 首次基线构建较慢；等终端出现 `[linux-dev] 已接上：pid … · aslr_reference 0x…`
  再继续（锚点为 0 说明基线没导出 `main`，补丁不会下发）。

## 4. 验证步骤

1. 应用窗口出现后，**不要碰鼠标和键盘**，记下界面上的「热更新自检标记」当前值（初始为 `3`）。
2. 编辑 `examples/hello_mobile/src/lib.rs`，把：

   ```rust
   const BUILD_STAMP: u32 = 3;
   ```

   改成 `4`，保存。

3. 等补丁下发与装载（保存后约 1–2 分钟，主要是补丁 `.so` 的编译）。终端应依次出现：

   ```
   [linux-dev] 补丁已下发：跳板 N 条 · so … KB · patch-….so · 1 个连接
   [rgpui-hot] 热补丁已装载
   [rgpui-hot] 边界 hello_mobile::HelloMobile 已重定向：0x… → 0x…
   [rgpui_linux::linux::platform] 热补丁重绘钩子：已投递强制重绘事件
   [rgpui_linux::linux::x11::client] 热更新强制重绘：共 1 个窗口，映射状态 [false]
   [rgpui_linux::linux::x11::client] 热更新强制重绘：刷新 1 个窗口
   ```

4. **不输入任何事件**，观察界面「热更新自检标记」是否从 `3` 变成 `4`。
5. 再做一次 `4 → 5`，同时把副标题字符串改一下，确认补丁可以连续生效。
6. 点几下「点我」再加一次补丁，确认点击计数等实体状态保留（热更新边界正确性）。

## 5. 判定标准

实测结果（Xorg/xrdp 虚拟机，2026-12-10）：

- [x] 补丁装载后，**没有任何鼠标/键盘输入**，界面自动变化（`3 → 4`，截图确认）；
- [x] 应用日志出现 `热补丁重绘钩子：已投递强制重绘事件`；
- [x] 应用日志出现 `热更新强制重绘：刷新 N 个窗口`（N = 1）；
- [x] 连续两次补丁都生效（第二次同时改了常量与字符串，界面显示 `5` + 新副标题）；
- [ ] 实体状态不丢：应用进程在两次补丁前后始终是同一个 PID（`51253`），说明没有重启；
  但该 X 服务器没有 XInput 指针设备，合成点击无法送达「点我」，点击计数的增量未能实测。
- [ ] `cargo test --workspace` 在该 Linux 环境下通过：按仓库的测试范围原则，本次只跑了
  `cargo test -p rgpui-cli`、`cargo test -p rgpui --test guards` 与
  `cargo clippy -p hello_mobile --all-targets -- -D warnings`，均通过。

若界面变化但日志被过滤（例如应用日志没开 `info`），以「无输入自动刷新」为准。

## 6. 排查

| 现象 | 可能原因 | 处理 |
|---|---|---|
| `[serve] 还没等到应用` | 桌面入口没调 `hot_reload::connect()`，或 devserver 地址被覆盖 | `hello_mobile/src/main.rs` 已在 `application().run` 里调 `connect()`；检查 `RGPUI_DEVSERVER_ADDR` |
| 基线锚点为 0 | exe 的 `main` 只在 `.symtab`、不在 `.dynsym` | CLI 构建基线时自动加 `-Wl,--export-dynamic`，不要用手工 `cargo build` 的 exe 配 `--exe` |
| 有「补丁已下发」但「边界 … 不在跳板表」 | 补丁 `.so` 没编进应用代码，或符号名对不上 | 哨兵要带 `#[used]` 保活静态；哨兵用 `--cfg hot_reload_patch` 而不是 Cargo feature（feature 会改 crate disambiguator） |
| 有「已投递」但没有「刷新 N 个窗口」 | 接收端没注册进事件循环，或窗口全被 `is_mapped` 过滤掉 | X11 路径已去掉 `is_mapped` 过滤；确认窗口仍映射 |
| 有「刷新 N 个窗口」但界面仍不变 | `request_frame` 回调未注册，或补丁本身没改到 render | 确认 `Render::render` 里的内容有改动；查 `边界 … 已重定向` 诊断 |
| 窗口全白、看不到 UI | 软件渲染首帧尚未呈现 | 等一个刷新周期；确认 wgpu 选中了 llvmpipe 适配器；本虚拟机首次启动曾全白，补丁强制重绘后正常呈现 |
| 点击「点我」无计数 | X 服务器没有 XInput 指针设备，rgpui 只处理 XI2 按钮事件 | 换有 XI2 指针的会话重试；这不是热更新链路问题 |
| Wayland 下无窗口 | 合成器缺少 `wl_seat` 或协议不支持 | 换 X11 会话（`DISPLAY` 有效）重试 |
| 补丁下发失败 | ELF 跳板表 / `.symtab` 问题 | 参考 `docs/hot-reload.md` §P10 的跳板表诊断 |

## 7. 相关代码

- `crates/rgpui-cli/src/dev/linux_serve.rs`：Linux 基线构建 / 补丁 .so / ELF 跳板表 / 下发。
- `crates/rgpui-cli/src/dev/serve.rs`：Windows 后端与共享的 devserver / 指纹 / 预检逻辑。
- `crates/rgpui-cli/src/bin/rgpui-linker.rs`：垫片在非 Windows 上转发给 `cc`。
- `crates/rgpui-linux/src/linux/platform.rs`：注册钩子、创建 calloop channel。
- `crates/rgpui-linux/src/linux/x11/client.rs`：X11 主循环插入接收端，强制所有窗口 `request_frame(force_render: true)`。
- `crates/rgpui-linux/src/linux/wayland/client.rs`：Wayland 主循环插入接收端。
- `crates/rgpui-linux/src/linux/wayland/window.rs`：`WaylandWindowStatePtr::request_force_redraw()`。
- `examples/hello_mobile/src/main.rs`：桌面入口补上 `hot_reload::connect()`。
- `examples/hello_mobile/src/lib.rs`：`main` 哨兵 + `KEEP_APP_CODE` 保活静态 + `BUILD_STAMP`。
- `crates/rgpui/src/hot_reload.rs`：`set_redraw_hook` / `request_redraw` 的通用契约。
- `docs/hot-reload.md` §P8、§2.1：平台支持矩阵与已知问题。
