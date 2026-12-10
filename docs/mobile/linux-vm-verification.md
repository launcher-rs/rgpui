# Linux 热更新重绘钩子：虚拟机验证手册

> 适用对象：Linux 虚拟机（有 X11 或 Wayland 图形会话）。
> 代码状态：钩子已实现并通过 rustfmt 解析检查；本开发机没有 Linux 桌面会话，
> **端到端验证需在虚拟机完成**。本文只描述 A8 的 Linux 部分，macOS 不在范围内。

## 1. 背景

热补丁在 devserver 的回调线程装载，那个线程没有 `&mut App`，也无法投递框架事件。
没有重绘钩子时，补丁虽已装载，界面要动一下鼠标/键盘才刷新。

Linux 钩子现在由 `crates/rgpui-linux/src/linux/platform.rs` 的 `LinuxCommon::new`
在 `cfg(debug_assertions)` 下注册：

- 闭包把一个 `()` 投进 calloop channel（发送端只由闭包持有，不进 `LinuxCommon`）；
- X11 / Wayland 客户端把接收端注册进主事件循环；
- 收到消息后遍历所有窗口，调 `request_frame(force_render: true)`，下一帧用补丁后的代码重绘；
- headless 后端没有窗口，钩子存在也没有可见效果。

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

## 3. 编译与启动

推荐用自研 `rgpui dev serve`，它自己完成胖构建、起 devserver、启动应用和补丁下发。

终端 A（仓库根目录）：

```bash
cargo build -p rgpui-cli
```

终端 B（进入示例目录）：

```bash
cd examples/hello_mobile
../../target/debug/rgpui dev serve \
  --bin hello_mobile \
  --port 9913 \
  --target-dir ../../target
```

说明：

- `--features hot-reload` 是默认值，不必显式传；
- `--target-dir` 指向仓库的 `target` 目录，等价于 `CARGO_TARGET_DIR`；
- `serve` 会代管应用进程；若想手动启动应用，加 `--no-spawn`，并自行设置
  `RGPUI_DEVSERVER_ADDR=127.0.0.1:9913`；
- 首次胖构建较慢，等终端出现 `[serve] 已接上：...` 再继续。

## 4. 验证步骤

1. 应用窗口出现后，**不要碰鼠标和键盘**，记下界面上的「热更新自检标记」当前值（初始为 `3`）。
2. 编辑 `examples/hello_mobile/src/lib.rs`，把：

   ```rust
   const BUILD_STAMP: u32 = 3;
   ```

   改成 `4`，保存。

3. 等补丁下发与装载（小项目通常数秒，首次可能更久）。终端 A 应依次出现：

   ```
   [serve] 补丁已下发
   ```

   应用 stdout 应出现（顺序可能略有不同）：

   ```
   热补丁已装载
   热补丁重绘钩子：已投递强制重绘事件
   热更新强制重绘：刷新 1 个窗口
   ```

4. **不输入任何事件**，观察界面「热更新自检标记」是否从 `3` 变成 `4`。
5. 再做一次 `4 → 5`，同时把副标题字符串改一下，确认补丁可以连续生效。
6. 点几下「点我」再加一次补丁，确认点击计数等实体状态保留（热更新边界正确性）。

## 5. 判定标准

全部满足才算 Linux 钩子通过：

- [ ] 补丁装载后，**没有任何鼠标/键盘输入**，界面自动变化；
- [ ] 应用日志出现 `热补丁重绘钩子：已投递强制重绘事件`；
- [ ] 应用日志出现 `热更新强制重绘：刷新 N 个窗口`（N ≥ 1）；
- [ ] 连续两次补丁都生效，实体状态不丢；
- [ ] `cargo test --workspace` 在该 Linux 环境下通过。

若界面变化但日志被过滤（例如应用日志没开 `info`），以「无输入自动刷新」为准。

## 6. 排查

| 现象 | 可能原因 | 处理 |
|---|---|---|
| `[serve] 还没等到应用` | 应用没调 `hot_reload::connect()`，或 devserver 地址被覆盖 | 确认用 `--features hot-reload` 构建；检查 `RGPUI_DEVSERVER_ADDR` |
| 有 `热补丁已装载` 但界面不动，也没有钩子日志 | 构建的是 release，或 Linux 平台没构造成功 | 必须用 debug 构建；确认窗口后端是 X11/Wayland 而非 headless |
| 有 `已投递` 但没有 `刷新 N 个窗口` | 接收端没注册进事件循环，或事件循环已停 | 检查后端初始化日志；确认窗口仍映射 |
| 有 `刷新 N 个窗口` 但界面仍不变 | `request_frame` 回调未注册，或补丁本身没改到 render | 确认 `Render::render` 里的内容有改动；查 `[rgpui-hot] 边界 … 已重定向` 诊断 |
| Wayland 下无窗口 | 合成器缺少 `wl_seat` 或协议不支持 | 换 X11 会话（`DISPLAY` 有效）重试 |
| 补丁下发失败 | ELF 跳板表 / `.symtab` 问题 | 参考 `docs/hot-reload.md` §P10 的跳板表诊断 |

## 7. 相关代码

- `crates/rgpui-linux/src/linux/platform.rs`：注册钩子、创建 calloop channel。
- `crates/rgpui-linux/src/linux/x11/client.rs`：X11 主循环插入接收端，强制 `window.refresh()`。
- `crates/rgpui-linux/src/linux/wayland/client.rs`：Wayland 主循环插入接收端。
- `crates/rgpui-linux/src/linux/wayland/window.rs`：`WaylandWindowStatePtr::request_force_redraw()`。
- `crates/rgpui/src/hot_reload.rs`：`set_redraw_hook` / `request_redraw` 的通用契约。
- `docs/hot-reload.md` §P8、§2.1：平台支持矩阵与已知问题。
