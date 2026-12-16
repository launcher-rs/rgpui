# Wayland 键盘快捷键抑制：Linux/Wayland 虚拟机验证手册

> 适用对象：Linux 虚拟机，**Wayland 图形会话**（X11 不适用，该能力仅 Wayland 实现）。
> 代码状态：2026-12-16 已实现，开发机为 Windows，`rgpui-linux` 在 Windows 是
> `#![cfg(any(target_os = "linux", target_os = "freebsd"))]` 空编译，且缺 Linux 系统库
> （fontconfig / freetype 的 pkg-config），**本机无法编译或运行**。本文供Linux虚拟机实测。

## 1. 背景与改动

Wayland 下，应用可通过 `zwp_keyboard_shortcuts_inhibit_manager_v1` 为聚焦 surface 申请
inhibitor，让合成器把本应触发系统快捷键（如 `Alt+Tab`、`Super`）的按键交给应用。

核心 API（`crates/rgpui/src/app.rs`）：

```rust
App::keyboard_shortcuts_inhibit_available() -> bool;   // 合成器是否提供该协议
App::set_keyboard_shortcuts_inhibited(bool) -> bool;   // 开/关抑制，返回是否生效
App::is_wayland() -> bool;
```

实现位于 `crates/rgpui-linux/src/linux/wayland/client.rs`。生命周期原状：

- **启用后**：在 `wl_keyboard::Event::Enter`（焦点进入某 surface）时申请 inhibitor；
- **关闭时** / **窗口销毁时**：`destroy()` 释放；
- **失焦（Leave）**：**不释放**（有意如此，避免切走再切回时反复申请）。

本轮补的边角：此前**申请只发生在 focus-enter 事件里**。若应用在窗口已经聚焦之后才调用
`set_keyboard_shortcuts_inhibited(true)`（真实场景：用户进设置页打开开关、或事件循环起来后
再启用），focus-enter 早已发生、不会再有新的 enter 事件，于是 inhibitor 永远不会被申请，
抑制形同虚设。

修复：`set_keyboard_shortcuts_inhibited(true)` 时，若当前已有键盘聚焦窗口，按该窗口的
surface 立即补申请。抽出纯判定函数 `should_acquire_shortcuts_inhibitor` 并配单测。

## 2. 前置条件

Linux 虚拟机需要 Wayland 会话和一个支持 `zwp_keyboard_shortcuts_inhibit_manager_v1` 的
合成器。支持该协议的常见选择：**KDE Plasma（KWin）**、**Sway**、**Wayfire**。
GNOME 的 Mutter 长期不实现该协议（可用 `keyboard_shortcuts_inhibit_available()` 探测）。
本手册以 KDE Plasma 的 Wayland 会话为例（Xorg 会话不行，需注销后在登录界面选 Plasma Wayland）。

系统库（Debian/Ubuntu）：

```bash
sudo apt-get update
sudo apt-get install -y \
  build-essential pkg-config clang \
  libfontconfig1-dev libglib2.0-dev libgtk-3-dev \
  libjavascriptcoregtk-4.1-dev libwebkit2gtk-4.1-dev \
  libxkbcommon-dev libwayland-dev \
  libx11-dev libx11-xcb-dev \
  libxcb1-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev
```

确认 Wayland 会话与协议：

```bash
echo "WAYLAND_DISPLAY=$WAYLAND_DISPLAY"   # 应非空，如 wayland-0
echo "XDG_SESSION_TYPE=$XDG_SESSION_TYPE" # 应为 wayland
# 列出合成器提供的 global，确认有 keyboard shortcuts inhibit 协议
wayland-info 2>/dev/null | grep -i shortcuts_inhibit || \
  (sudo apt-get install -y wayland-utils && wayland-info | grep -i shortcuts_inhibit)
# 期望看到：zwp_keyboard_shortcuts_inhibit_manager_v1 (version 1)
```

## 3. 编译与单测

在虚拟机仓库根目录（本改动分支 `feat/1.9.0`）：

```bash
# 1) 纯逻辑单测（不依赖合成器，最先跑：本轮新增）
cargo test -p rgpui-linux --lib shortcut_inhibit_tests -- --nocapture
# 期望：shortcut_inhibitor_is_acquired_only_when_all_conditions_hold ... ok (1 passed)

# 2) 相关既有测试回归（该模块无其它测试，跑一遍 lib 即可）
cargo test -p rgpui-linux --lib

# 3) 编译门禁
cargo check -p rgpui-linux
cargo clippy -p rgpui-linux --all-targets -- -D warnings
cargo fmt --all -- --check
```

若 `shortcut_inhibit_tests` 编译失败（找不到符号），说明改动没合进来，先 `git pull`。

### 3.1 纯逻辑单测在检查什么

`should_acquire_shortcuts_inhibitor` 接收 `ShortcutInhibitState { inhibited, no_inhibitor,
manager_available }` 具名结构（不用三个裸 bool），仅当三个字段全为真才返回 true；单测覆盖：
三真→true，以及逐个翻转任一条件→false。

负向验证（证明测试有区分力，可在虚拟机临时改、验证后还原）：把函数体从
`state.inhibited && state.no_inhibitor && state.manager_available` 改成 `... || ... || ...`，
重跑单测，应看到三条 `assert!(!...)` 失败（`left: true`）；`git checkout -- <file>` 还原后通过。

## 4. 端到端验证（真机边角）

重点验证本轮修复的**「开关开启时 surface 已聚焦」**路径。需要一个能调用这些 API 的示例或
临时小程序。下面给出两种方式。

### 方式 A：用现有平台切换示例（若已暴露开关入口）

`crates/rgpui-platform/examples/platform_switch.rs` 可在 Wayland 后端启动。若其 UI 尚无
抑制开关，按方式 B 临时加一个按键触发。

### 方式 B：临时插桩（最小改动）

这三个方法是 `App` 的方法（`crates/rgpui/src/app.rs`）。拿到 `&mut App` 的地方可直接调用：
应用入口 `Application::with_platform(platform).run(|cx: &mut App| { ... })` 里的 `cx` 就是 `App`。

```rust
Application::with_platform(platform).run(|cx: &mut App| {
    let available = cx.keyboard_shortcuts_inhibit_available(); // 探测协议是否存在
    if available {
        cx.set_keyboard_shortcuts_inhibited(true);  // 开启抑制
        // cx.set_keyboard_shortcuts_inhibited(false); // 关闭抑制
    }
    // ... open_window ...
});
```

要绑定到按键（F9 开 / F10 关），需要把 `App` 句柄存进视图状态：在 `run` 闭包里
`let app = cx.clone();` 后随窗口状态一起传入，在 `Render` 的 `on_key_down` 回调里用 `app` 调用。
`Render::render` 的参数是 `&mut Window` / `&mut Context<Self>`，**没有** App，别在那里直接调。

### 验证步骤

1. 以 **Wayland** 会话启动示例（确认 `XDG_SESSION_TYPE=wayland`），窗口出现并**保持键盘焦点**。
   **关键**：先让窗口聚焦、稳定停留几秒（确保 focus-enter 早已发生），再进行下一步——这正是触发
   本轮边角的时序。
2. 不移动焦点、不切换窗口，直接按 `F9` 打开抑制（此时**不会有新的 focus-enter 事件**，旧实现在
   这条路径上不会申请 inhibitor）。
3. 按一个已被合成器绑定为系统快捷键的组合，例如 KDE 默认的 `Alt+Tab`（切换窗口）或
   `Super`（打开 Activities/应用启动器）：
   - **修复后**：按键被交给应用，合成器不执行系统动作——窗口不切换、Activities 不弹出；
   - **修复前（边角未补）**：合成器照常响应，`Alt+Tab` 切走窗口 / `Super` 弹出概览。
4. 按 `F10` 关闭抑制，再按 `Alt+Tab`：合成器应恢复正常响应（窗口切换）——证明 inhibitor
   被正确释放、没有泄漏。
5. 焦点切走到别的窗口再切回（触发 Leave + Enter），按 `Alt+Tab`：抑制应仍然有效——证明
   「失焦不释放、重新聚焦仍受抑制」的原语义未被破坏。

### 预期结果汇总

| 步骤 | 操作 | 预期 |
|---|---|---|
| 1–2 | 窗口聚焦后不切焦点，按 F9 开抑制 | 无报错；可用日志/调试确认已申请 inhibitor |
| 3 | 按 Alt+Tab / Super | 合成器不响应系统快捷键 |
| 4 | 按 F10 关抑制后再按 Alt+Tab | 合成器恢复正常响应 |
| 5 | 切走再切回焦点后按 Alt+Tab | 抑制仍有效 |

### 反证 / 排查

- 若 `keyboard_shortcuts_inhibit_available()` 返回 false：合成器不支持该协议（GNOME 常见），
  换 KDE Plasma / Sway 的 Wayland 会话再测；不是本改动的问题。
- 若步骤 3 系统快捷键仍响应：确认 `set_keyboard_shortcuts_inhibited(true)` 的返回值、确认
  按 F9 时窗口确实有键盘焦点（`keyboard_focused_window` 非空——本修复依赖它取 surface）。
  可用临时 `log::info!` 在 `acquire_shortcuts_inhibitor_for_focused_window` 打点确认是否走到
  申请分支。
- 若步骤 4 关不掉：确认 `inhibitor.destroy()` 被调用（关闭分支原有逻辑，未改动）。

## 5. 验证收据（在虚拟机填写）

```
机器 / 发行版：
合成器与会话：KDE Plasma Wayland / Sway Wayland（版本：____）
WAYLAND_DISPLAY=____  XDG_SESSION_TYPE=wayland
wayland-info 是否列出 zwp_keyboard_shortcuts_inhibit_manager_v1：是 / 否
cargo test -p rgpui-linux --lib shortcut_inhibit_tests：通过 / 失败（____）
cargo test -p rgpui-linux --lib：____ passed
cargo check / clippy -D warnings / fmt --check：通过 / 失败
端到端步骤 3（开抑制后系统快捷键被拦截）：通过 / 失败
端到端步骤 4（关抑制后系统快捷键恢复）：通过 / 失败
端到端步骤 5（失焦再聚焦仍受抑制）：通过 / 失败
负向验证（改成 || 后单测失败，还原后通过）：通过 / 失败
结论：通过 / 失败 / 部分通过（说明：____）
```
