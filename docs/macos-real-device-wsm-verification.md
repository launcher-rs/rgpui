# macOS 真机验证指南（WSM 本地方案）

适用场景：项目目前没有 macOS 真机、CI 的 macOS 矩阵不足以覆盖 AppKit / Metal / Core Text 的运行时行为。本文件记录在 **Windows 本机通过 WSM（Windows Subsystem for macOS）运行 macOS Tahoe 26**，手动编译、运行、测试 rgpui 并观察实际窗口效果的最简流程。

> 边界说明：WSM 跑的是 **x86_64 macOS Tahoe 26**（QEMU + WHPX 硬件虚拟化 + reims-vgpu 把 Metal 转到 Vulkan），不是 Apple Silicon 真机，也不是 Apple 官方硬件。它足以验证 AppKit 窗口生命周期、Metal 渲染、Core Text 字体、输入事件、菜单栏、剪贴板等**平台 API 真机行为**；不能替代 Apple Silicon / Metal 私有 GPU / TCC 权限在物理 Mac 上的验收。

> **下次直接复验（最快入口）**：宿主 PowerShell 7 执行 `.\tools\run-macos-wsm-tests.ps1 -SyncProbe -Screenshot`。一条命令完成 VM 就绪检查、关闭空闲自动关机、同步并编译探针、自动 M1–M22 断言、QMP 硬件键鼠驱动 M4/M6/M12、截图与报告，详见第 12 节。

## 0. 宿主条件与探测

最低要求（WSM 0.2.9）：

- Windows 10 21H2+ / Windows 11 x64，BIOS 开启虚拟化，`Windows Hypervisor Platform` 可用。
- 支持 Vulkan 1.3+ 的 GPU（GPU 加速走 reims-vgpu；不满足时自动回退 VMware SVGA 无加速）。
- 内存 ≥ 6 GB（建议 ≥ 16 GB；跑 Xcode / 模拟器建议 32 GB）。
- NTFS 磁盘，安装期约需 60 GB 可用空间，完成后约 20 GB。

拿到 WSM 后第一件事是运行宿主探测，必须全绿：

```powershell
$env:WSM_ROOT='C:\macos\WSM'
& 'C:\macos\WSM\bin\wsm.exe' doctor
```

关键字段：`whpx.partition_create_verified = true`、`gpu.vulkan_supported = true`、`gpu.ext_external_memory_win32 = true`、`gpu.ext_external_semaphore_win32 = true`；退出码 0 表示可装。

## 1. 安装 WSM（本文采用官方便携包）

只从官方 Releases 下载：`https://github.com/mxhm11cr/WSM/releases`。安装包未代码签名，SmartScreen / Defender 可能告警。

```bash
# 下载便携包与官方 sha256
curl -fLO https://github.com/mxhm11cr/WSM/releases/download/v0.2.9/WSM-0.2.9-win64.zip
curl -fLO https://github.com/mxhm11cr/WSM/releases/download/v0.2.9/WSM-0.2.9-win64.zip.sha256
sha256sum WSM-0.2.9-win64.zip    # 与 .sha256 比对
```

解压到约定目录（本文为 `C:\macos\WSM`，保持 `bin/`、`ui/`、`runtime/`、`src/` 同级）：

```
C:\macos\WSM\
├── bin\          wsm.exe / wsmd.exe / WsmManager.exe / wsmlaunch.exe
├── ui\           Manager 界面
├── runtime\      macOS 磁盘、installers、config
├── cache\        reims-ctl / reims-util、临时下载
├── logs\         wsm.log、provision.log、system.txt
└── src\          guest 侧脚本与 agent
```

`resolve_wsm_root()` 优先取环境变量 `WSM_ROOT`，其次 `%LOCALAPPDATA%\WSM\root.txt`，再按 exe 相对目录推断；便携包必须显式设置 `WSM_ROOT` 以免误写到 `%LOCALAPPDATA%\WSM`。

## 2. 启动 macOS runtime

两种方式，**推荐命令行**（无需点 GUI 向导）：

```bash
WSM_ROOT='C:\macos\WSM' /c/macos/WSM/bin/wsmd.exe
```

`wsmd` 监听 `127.0.0.1:17421`，通过本机 HTTP API 驱动安装：

```bash
curl http://127.0.0.1:17421/api/setup/plan
curl -X POST -H 'Content-Type: application/json' \
  -d '{"runtime":"wsm-default","license_accepted":true}' \
  http://127.0.0.1:17421/api/setup/begin
curl http://127.0.0.1:17421/api/setup/progress
```

也可启动 `WsmManager.exe` 走图形向导。安装阶段大致为：下载 Apple 官方离线镜像（约 19.7 GB，多步）→ 创建 VM → 启动 Recovery（42%）→ 安装 macOS → 首次启动与自动登录（75%+）→ 完成。SSD 约 40–75 分钟，HDD 预估 ~130 分钟。

日志：`C:\macos\WSM\logs\wsm.log`（主日志）、`provision.log`（安装阶段）、`system.txt`；诊断报告可用 `POST /api/diagnostics/export`。

**不要用第三方 macOS ISO 代替官方镜像**：WSM 只复用文件名含 `-offline-installer.img` 且 >10 GB 的镜像，且 OpenCore / reims-vgpu 配置针对 Tahoe 26 验证。例如 `macOS Sequoia 15.2_24C101.iso` 无法被 WSM setup 接受；直接走官方下载即可（本地代理/宽带通常很低耗时）。

## 3. 进入 macOS guest

安装完成并出现桌面后，从 `runtime\config\vm.toml` 读取实际 SSH 端口（默认 2222，端口被占用时会改）：

```bash
# Windows 侧（Git Bash 或 PowerShell）
ssh -i C:/macos/WSM/runtime/config/guest/id_ed25519 -p <ssh_port> wsm@127.0.0.1
```

- 用户 `wsm`，自动登录；管理员密码在 `runtime\config\guest\password` 或 WSM Manager 的 Settings > Runtime password。
- Windows 目录通过 SMB 映射到 guest 的 `/Volumes/WSM`（同时有 `~/WSM` 软链）；共享文件夹默认映射到 `/Volumes/WSM-Shared`。
- 常用宿主侧控制命令：

```bash
export WSM_ROOT='C:\macos\WSM'
/c/macos/WSM/bin/wsm.exe apps                    # 列出已注册 Mac 应用
/c/macos/WSM/bin/wsm.exe import <path>           # 导入 .app/.dmg/.pkg
/c/macos/WSM/bin/wsm.exe launch <bundle_id>      # 启动指定 Mac 应用
/c/macos/WSM/bin/wsm.exe qmp-dump <out.bmp>      # 抓 guest 屏幕（安装/Recovery 阶段也有用）
```

## 4. 在 guest 内手动编译 rgpui

源码有两种传法：

1. **共享目录**（最省事）：把 `C:\code\rgpui` 复制到 `C:\macos\WSM\runtime\shared\rgpui`（或 `/Volumes/WSM-Shared`），guest 内直接 `cd /Volumes/WSM-Shared/rgpui`。
2. **`scp` 同步**：Windows 侧 `scp -i <key> -P <ssh_port> -r C:/code/rgpui wsm@127.0.0.1:~/rgpui`。

安装工具链（guest 内）：

```bash
xcode-select --install                 # 或装完整 Xcode（含 macOS SDK / Metal 工具）
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source $HOME/.cargo/env
rustc --version
```

rgpui 在 macOS 上依赖 `rgpui-macos`（Metal/Core Text/AppKit，build.rs 用 bindgen 需要 Xcode SDK）。最小验证命令：

```bash
cd /Volumes/WSM-Shared/rgpui     # 或 ~/rgpui
cargo check -p rgpui-macos
cargo test -p rgpui-macos
cargo test -p rgpui --test guards
```

如果要编带 feature 的展示程序，按示例 README 加对应 feature；CI 门禁仍以仓库根目录 `AGENTS.md` 为准（`cargo clippy --workspace --all-targets --offline -- -D warnings`、`cargo check --workspace`）。

### 4.1 WSM guest 无完整 Xcode 时的 `runtime_shaders` 变通

`crates/rgpui-macos/build.rs` 默认调用 `xcrun metal` / `xcrun metallib` 预编译 `src/shaders.metal`；**Command Line Tools 不含 `metal` 编译器**，完整 Xcode 又需要 Apple ID，因此在 WSM guest 里默认构建会报：

```
Error: "Failed to compile Metal shader to AIR:
xcrun: error: unable to find utility \"metal\", not a developer tool or in PATH"
```

rgpui 已有 `runtime_shaders` 特性可绕开离线 metallib（由 Metal 在运行时用 `new_library_with_source` 编译源码）。仅在 **guest 内的临时副本**做如下本地变通（**不要改仓库提交的代码**）：

1. 把 `crates/rgpui-macos/build.rs` 中两段 `xcrun metal` / `xcrun metallib` 调用替换为：

```rust
std::fs::copy(&shader_src, out_path.join("stitched_shaders.metal"))?;
std::fs::write(&metallib_path, [])?;
Ok(())
```

2. 构建/运行示例时显式开启 `runtime_shaders` 与 `font-kit`：

```bash
cargo check -p rgpui-macos --features runtime_shaders
cargo test -p rgpui-macos --features runtime_shaders
cargo build -p showcase --bin core_gallery \
  --features rgpui-platform/font-kit,rgpui-platform/runtime_shaders
```

> **真机发现（对应 M1）**：从 workspace 根构建 `showcase` 时若只加 `runtime_shaders`，`rgpui-macos` 不会带上 `font-kit`，启动时日志明确告警 `gpui_macos was compiled without the 'font-kit' feature, so no text will be rendered.` —— 窗口与色块能画，但中文全空。必须同时加 `rgpui-platform/font-kit`。

如果 guest 里装了完整 Xcode，则无需上述变通，直接按仓库默认流程编译即可（且默认离线 metallib 启动更快）。

## 5. 找例子看效果（推荐顺序）

`examples/README.md` 里 8 个 gallery bin 是最直接的观察入口。按「先最小闭环、再平台细节」的顺序跑：

| 顺序 | 命令（WSM guest 需带 `font-kit` 与 `runtime_shaders`） | 观察点 |
|---|---|---|
| 1 | `cargo run -p showcase --bin core_gallery --features rgpui-platform/font-kit,rgpui-platform/runtime_shaders -- hello_world` | 500×500 居中窗口，标题「你好，世界 - rgpui」，灰底蓝边 +「你好，世界！」+ 红/绿/蓝/黄/黑/白圆角方块；验证 `NSWindow` 建立、Metal 首帧、Core Text 中文渲染 |
| 2 | `cargo run -p showcase --bin form_gallery --features rgpui-platform/font-kit,rgpui-platform/runtime_shaders` | Input / Form / Questionnaire，验证 NSEvent 键盘与 IME、焦点、对话框 |
| 3 | `cargo run -p showcase --bin creative_gallery --features rgpui-platform/font-kit,rgpui-platform/runtime_shaders -- native_menu` | 原生菜单栏、菜单项 Action，验证 AppKit 菜单与事件派发 |
| 4 | `cargo run -p showcase --bin media_gallery --features rgpui-platform/font-kit,rgpui-platform/runtime_shaders -- window` | 窗口外观、拖拽、圆角、resize，验证 `PlatformWindow` 行为 |

启动后 Mac 应用会以**独立 Windows 窗口**出现在桌面，与 Windows 程序并排；也可在 WSM Manager 的 **Settings > Mac mode** 打开完整 macOS 桌面（菜单栏 + Dock）观察整体效果。

截图留证两种方式：

- 宿主侧：`wsm.exe qmp-dump <out.bmp>` 抓取 guest 显示帧（安装/Recovery 及桌面均可用），再转成 PNG 存证；Mac 应用窗口由 WSM 串流到 Windows，也可用 Windows 截图工具。
- guest 内：`screencapture -x ~/shot.png`（未授予屏幕录制权限时会报 `could not create image from display`，此时改用上面的 `qmp-dump`）。

## 6. 重点验证清单

结合 `docs/linux-api-parity-audit.md` 中标记为「需 macOS 真机 / CI 验证」的条目，建议在 guest 内逐项观察：

- 文字渲染：`font-kit` 默认开启后中英文/Emoji 是否正常显示（M1）。
- 托盘聚合入口 `set_tray`、菜单 Action 与图标边界（M2、M20）。
- `applicationShouldHandleReopen` 返回值（Dock 重开，M3）、`focused_window_info().window_title`（AXUIElement，M4）。
- TCC 权限 preflight/request（InputMonitoring / 辅助功能，M5）。
- 窗口关闭询问嵌套、图层/全屏 `button_layout`、最大化状态还原、`NSPanel` 枚举（M7、M9、M11、M12、M13）。
- 通知（M14）、自启 plist（M15）、屏幕捕获窗口源枚举（M16）、`set_text_content_type` 跨线程（M17）、`gpu_specs()`（M18）、多显示器（M21）、`network_status()`（M22）。
- 已知待设计项：`start_window_move()` 同步 AppKit 模态拖拽循环（M6）在真机上的 borrowed 冲突风险。

## 7. 常见坑

- **别在 WSM 运行时直接强杀 `wsmd.exe`**：它派生的 `reims-util.exe` 可能卡死并握住 `runtime\reims-ctl\installers` 目录句柄，导致目录无法移动；正常退出用系统托盘或等下载阶段结束。
- **HDD 上首次安装很慢**：下载阶段可能只要几分钟，但 92% 的 macOS 安装步骤在机械盘上会明显拉长；`wsm doctor` / `/api/setup/plan` 会给出 `drive_kind` 与预估分钟数。装完后若嫌运行慢，可直接把整个 WSM 目录迁到 NVMe SSD（见 8.1）。
- **迁移 WSM 目录后必须改两处绝对路径**：`runtime\config\reims-ctl\vms.toml` 的 `dir` 和 `runtime\reims-ctl\vms\wsm-default\vm.toml` 的 `extra_args` QMP socket 路径都记录了旧根目录。先在托盘正常退出 `wsmd`，用 `robocopy <old> <new> /E /COPY:DAT` 复制，改完这两处路径、删掉 `qemu.pid.stale-*`，再用新的 `WSM_ROOT` 启动 `wsmd` 并 `POST /api/vm/start` 即可；旧目录先留作回退。
- **分辨率与缩放**：Mac mode 屏幕尺寸可在 Settings > Performance > Mac screen 调整（1280×720 ~ 3840×2400）；非美式键盘可在 Settings 调整输入映射。
- **架构限制**：本机是 x86_64 guest；Apple Silicon 专属行为（如 arm64 原生 Metal 特性、硬件 TCC 流程）无法覆盖。
- **权限与 GPU**：WSM 不装 Windows 服务/驱动，仅写 `HKCU`；遇到 GPU 被拒（42% 或黑屏）可在 Settings > Graphics 切回兼容图形（VMware SVGA）。
- **源码同步别把 `~/.cargo` 覆盖掉**：仓库根也有 `.cargo/config.toml`，若把源码包直接解压到 guest `$HOME` 再移动，会把 rustup 的 `~/.cargo/bin` 与 `env` 一起挪进项目目录；应直接解压到 `~/rgpui`，且保持 `~/.zshenv` 引用的 `$HOME/.cargo/env` 存在。
- **workspace 成员完整性**：`Cargo.toml` 显式列出 `examples/hello_mobile`、`examples/mobile_lab`、`examples/rgpui_story`，同步源码时至少带上这三个目录的 `Cargo.toml`（可不带体积庞大的 Android 构建产物），否则 `cargo check` 在解析 workspace 阶段就会失败。

## 8. 本机实测记录（2026-12-27）

| 项 | 值 |
|---|---|
| 宿主 | Windows 11 企业版 build 26300 / i7-11700 8c16t / 32 GB / RTX 4060 8 GB |
| 虚拟化 / GPU | WHPX `partition_create_verified=true`，Vulkan 1.4.341 + Win32 外部内存/信号量扩展 |
| WSM 版本 / 目录 | 0.2.9 官方便携包 / `C:\macos\WSM` |
| guest | macOS Tahoe 26.7.5 (25G450) x86_64，8 vCPU / 5 GB，`graphics = "reims-vgpu"`，SSH 端口 `52222` |
| 安装耗时 | 03:30 开始下载 → 04:40 `ready`（约 70 分钟，含 19.7 GB 下载与 HDD 安装） |
| guest 工具链 | Xcode CLT 26.5（`softwareupdate --install 'Command Line Tools for Xcode 26.5-26.5' --agree-to-license`）、Rust 1.101.0 |
| `cargo check -p rgpui-macos --features runtime_shaders` | ✅ 通过（10.9 s） |
| `cargo test -p rgpui-macos --features runtime_shaders` | ✅ 11 passed / 0 failed（0.41 s） |
| `cargo test -p rgpui --test guards` | ✅ 9 passed / 0 failed（2.14 s） |
| `cargo build -p showcase --bin core_gallery --features rgpui-platform/font-kit,rgpui-platform/runtime_shaders` | ✅ 通过 |
| 示例运行 | `core_gallery hello_world` 在 macOS 桌面真实开窗，Metal 渲染与 Core Text 中文均正常 |

![hello_world 在 WSM macOS 上的真机效果](macos-wsm-hello-world.png)

> 截图说明：标题栏与「你好，世界！」、六个圆角色块均由 guest 内 `core_gallery hello_world` 真实渲染，经 `wsm.exe qmp-dump` 抓取；画面中叠加的「Install Command Line Developer Tools」授权弹窗来自此前 `xcode-select --install` 的残留，与 rgpui 无关。

### 8.1 迁移到 SSD（2026-12-27 补充）

因 HDD 上 guest 运行偏慢，已将整套 WSM（58.63 GB）从 `D:\macos\WSM` 迁至 `C:\macos\WSM`（NVMe SSD）：

| 项 | 迁移前（D: HDD） | 迁移后（C: NVMe SSD） |
|---|---|---|
| `/api/system/storage` | `bus=hdd, spinning=true, slow=true` | `drive=C:, bus=nvme, spinning=false, slow=false` |
| VM 启动到 SSH 就绪 | 分钟级 | `POST /api/vm/start` 2.85 s，SSH 就绪约 5 s |
| guest 单测 | 11 passed / 0.41 s | `cargo test -p rgpui-macos --features runtime_shaders` 11 passed / 0.08 s |
| `wsm doctor` | 全绿 | 全绿（WHPX + RTX 4060 Vulkan 1.4.341） |

迁移步骤就是第 7 节的两处绝对路径修正 + 用 `WSM_ROOT='C:\macos\WSM'` 重启 `wsmd`；guest 内 `~/rgpui` 源码与工具链原样保留，SSH 端口仍为 `52222`。旧目录 `D:\macos\WSM` 暂留作回退，确认稳定后可自行删除。

## 9. 2026-12-28 新分支全量示例扫描（`test/macos-wsm`）

### 9.1 `rgpui_story` 启动崩溃：环境变通导致，非仓库缺陷

复现栈：`crates/rgpui-macos/src/metal_renderer.rs:231` — `error building metal library: "library: the device refused the library (status 5)"`。

原因链：guest 无完整 Xcode，4.1 节的本地 `build.rs` 变通写出**空** `shaders.metallib`；而直接 `cargo run` 未启用 `runtime_shaders`，MetalRenderer 走 `new_library_with_data(SHADERS_METALLIB)` 加载空库失败。用户手动跑的 `cargo run --example hello` 实际是 `rgpui-tui` 的终端示例，不建 `NSWindow`/Metal 渲染器，所以能启动。

**guest 环境修复（不改仓库代码）**：在 guest 本地副本的 `crates/rgpui-macos/Cargo.toml` 把 `runtime_shaders` 加入 `default`，并把根 `Cargo.toml` 的 `rgpui-macos` 依赖改为 `default-features = true`。此后默认 `cargo run -p rgpui_story` 不再需要额外 `--features`，真机截图见 `rgpui-story-macos.png`。

### 9.2 发现的仓库真实问题：示例缺少 `desktop` / `font-kit`

根 `Cargo.toml` 把 `rgpui-platform` 设为 `default-features = false`，而下列示例只写了 `rgpui-platform.workspace = true` 或 `features = ["desktop"]`，在 macOS 上独立构建：

- `tray` / `desktop_pet` / `desktop_pet_3d` / `view_example` / `rgpui_term_basic` / `rgpui_term_integration` / `tokio_example` / `hello_mobile` / `mobile_lab`：`cargo check -p <pkg>` 直接 `E0432: unresolved import rgpui_platform::application`（缺 `desktop` feature）。
- `showcase` / `rgpui_story` / `rotate_demo` / `web_render` / `webview_example` / `screen_capture`：只开 `desktop` 未开 `font-kit`，`rgpui-macos` 退化为 `NoopTextSystem`，窗口能开但**所有文字静默不渲染**（多数示例未初始化日志，看不到那条 warn）。

本分支已统一将 15 个示例的 `rgpui-platform` 依赖改为 `features = ["font-kit"]`（其蕴含 `desktop`）或 `features = ["desktop", "font-kit"]`。修复后在 macOS guest 逐个 `cargo check -p` 全部通过，`cargo tree -e features -p rgpui_story` 确认 `rgpui-macos feature "font-kit"` 已启用，`cargo test -p rgpui --test guards` 9/9 通过。

### 9.3 全量示例启动扫描

16 个 GUI 示例（`rgpui_story`、8 个 showcase gallery、`desktop_pet`、`desktop_pet_3d`、`rotate_demo`、`tray`、`view_example`、`web_render`、`rgpui_term_basic`）在 macOS 上均正常开窗、无 panic；`visual_gallery`/`tools_gallery`/`rgpui_term_basic` 无参数快速退出属预期。

### 9.4 WSM guest 环境坑

- `bluetoothd` 在 `pmap_page_protect()` 反复触发内核 panic（`Kernel-2026-12-28-111927.panic` / `113005.panic`），导致 guest 无预警重启；与 rgpui 无关，是 WHPX + reims-vgpu 虚拟化问题。
- 默认开启空闲自动关机（`GET /api/settings/idle-shutdown` 返回 `enabled: true`）；长时间测试前 `POST /api/settings/idle-shutdown` 传裸文本 `off` 关闭（`{"enabled":false}` 会返回 `{"ok":false}`）。
- `cargo test -p rgpui --test guards` 在 guest 内传 macOS 通过（9/9）。

![rgpui_story 在 WSM macOS 上的真机效果](rgpui-story-macos.png)

## 10. 运行时 API 探针（`tools/macos-probe`）

为了把 `docs/linux-api-parity-audit.md` 的 M1–M22 从「编译通过」推进到「真机行为可观测」，测试分支新增了独立探针包 `tools/macos-probe`（不在主 workspace 内，不影响守卫）。在 guest 内运行：

```bash
cd ~/rgpui-test/tools/macos-probe
CARGO_TARGET_DIR=$HOME/rgpui/target cargo run
```

### 10.1 探针抓到并修复的五个真实缺陷

1. **M20 `tray_icon_bounds()` SIGSEGV（退出码 139）**：`crates/rgpui-macos/src/tray.rs` 的 `icon_bounds()` 把 `convertRectToScreen:`（NSWindow 方法）直接发给 `NSButton`，x86_64 上结构体返回 ABI 崩溃。修复为先用 `convertRect:toView: nil` 转到窗口坐标，再由 `[button window]` 的 `convertRectToScreen:` 转屏幕坐标。修复后返回 `Some(Bounds { origin: (1618, 1054), size: 32×29 })`，进程正常退出（0）。
2. **M9 `set_position()` y 坐标翻转**：`crates/rgpui-macos/src/window.rs` 的 `set_position()` 把左上原点 y 直接传给 Cocoa 左下原点的 `setFrameTopLeftPoint:`，而建窗路径（890 行）做了翻转。实测请求移动到 `(770, 420)`，实际落到 `(770, 660)`（`1080 - 420`）。修复为按所在屏幕高度翻转 y 并加屏幕 origin；复验后精确落到 `(770, 420)`。
3. **M14 通知投递崩溃（退出码 134）**：`crates/rgpui-macos/src/notifications.rs` 原用已废弃的 `NSUserNotificationCenter`，macOS 26 上 `defaultUserNotificationCenter` 返回 nil，直接 `msg_send![center, deliverNotification:]` 触发 `null reference produced` panic。迁移到 `UNUserNotificationCenter`（显式 `#[link(name = "UserNotifications", kind = "framework")]`、校验中心/内容/请求对象非空、异步回调记录授权与投递错误）。**真相（2026-12-28 15:38 复现）**：WSM guest 的 UserNotifications 子系统并没有损坏；崩溃只发生在**未打包的命令行进程**（`/tmp/unc_test.m`、`/tmp/unc_diag.m` 均在 `[UNUserNotificationCenter currentNotificationCenter]` 处 SIGSEGV，即使 `dlopen` + `respondsToSelector` 全部成功）。同一份 ObjC 代码放进 `.app` bundle（带 `CFBundleIdentifier`）后 `currentNotificationCenter` 正常返回非空对象。因此 M14 可直接在 WSM guest 用 `.app` bundle 包装探针后实测，详见 §13.1。
4. **M7 关闭回调重入崩溃（退出码 134）**：`crates/rgpui-macos/src/window.rs` 的 `close_window` 在 AppKit 回调里同步调用 `close_callback`，当 App 正处于借用中（重入路径）会触发 `RefCell already borrowed` panic，且 `extern "C"` 不可 unwind 导致进程 abort。改为把回调推迟到前台执行器；核心 `crates/rgpui/src/window.rs` 的 `on_window_should_close` 由 `unwrap_or(true)` 改为 `unwrap_or(false)`（无法取得 App 借用时按「不允许关闭」处理）。复验：嵌套 `windowShouldClose:` 返回 `0`（NO），`performClose:` 后 `window_stack` 仍含该窗口，进程退出码 0。
5. **M4 点击窗口后聚焦信息崩溃（`focused_window.rs:39` `null reference produced`）**：交互模式人工点击探针窗口时，前台应用切换为独立的 `macos_probe` 命令行进程，其 `NSRunningApplication.bundleIdentifier` 为 `nil`（已用 ObjC 实测 `before bundleIdentifier=(null)`）。`crates/rgpui-macos/src/focused_window.rs` 直接向 `bundleIdentifier`（以及 `localizedName`）发 `UTF8String`，触发 objc 层不可 unwind 的 panic 并 abort。已抽出 `nsstring_to_string()` 统一判 `nil` 与空指针，并给 `keyboard.rs` 的 `TISGetInputSourceProperty` 两处同类调用补空值保护；新增回归单测 `nil_nsstring_returns_none_without_panic`，破坏 nil 判断后该单测以完全相同的 `null reference produced` 失败（已验证），还原后 12/12 通过。

### 10.2 其余可观测项实测值（macOS 26.7.5 / 1920×1080 / WSM）

| 项 | 实测结果 | 结论 |
|---|---|---|
| M1 文字渲染 | `font-kit` 特性已启用，`hello_world` / `rgpui_story` 中文正常显示 | ✅ |
| M2 `set_tray` | 调用成功，菜单栏出现状态项 | ✅ |
| M3 `applicationShouldHandleReopen` | 签名 `return=c arg3=Some(B) args=4`；经 ObjC 触发 `hasVisibleWindows=false` 后 `m3_reopen_callback=fired`、`m3_reopen_return=0`（NO） | ✅ |
| M4 `focused_window_info` | 授权辅助功能后点击/拖动探针窗口：`app_name: "macos_probe", window_title: "rgpui 手动验收", bundle_id: None, pid: Some(...)`（无 bundle 命令行进程 `bundle_id` 为 `None` 属正常） | ✅（已修 nil 崩溃 + 授权） |
| M5 权限查询 | 授权 `终端` 与 `sshd-keygen-wrapper` 辅助功能后：Accessibility `Granted`、InputMonitoring `Granted`、ScreenCapture `Denied`；三类独立返回，未互相借用状态 | ✅ |
| M7 关闭询问嵌套 | `m7_nested_should_close=0`、`m7_nested_calls=1`、`m7_window_still_open=true` | ✅（已修重入） |
| M8 `mouse_passthrough` | 建窗 `ignoresMouseEvents=true`；运行时 `set_mouse_passthrough(false)` → `false` | ✅ |
| M9 `hide` / `set_position` | 异步生效；修复 y 翻转后坐标精确 | ✅（已修） |
| M10 `request_attention` | 调用无崩溃 | ✅ |
| M11 `is_maximized` / `window_bounds` | 初始 `false`；`zoom_window()` 后 `is_maximized=true`、`Maximized(Bounds { origin: (0,31), size: 1920×959 })` | ✅ |
| M12 `button_layout` | `Some(left: [Close, Minimize, Maximize])`；人工点绿按钮进入全屏后 `bounds=Fullscreen(...)`、`is_maximized=false`、`button_layout` 仍为 `[Close, Minimize, Maximize]`（平台实现为静态列表） | ✅ 全屏切换生效；回调插桩已就绪，待 §13.2 核对 |
| M13 `window_stack` / `active_window` | 建窗回调内 `stack=1`、`active=false`；延迟 1.2 s 后 `active=true` | ✅ 时序差异，非缺陷 |
| M14 原生通知 | 崩溃根因是命令行进程无 bundle；bundle 内 `[UNUserNotificationCenter currentNotificationCenter]` 正常，待手动投递验收（§13.1） | ⏳ 待手动实测 |
| M15 `is_auto_launch_enabled` | `false` | ✅ |
| M16 屏幕捕获源 | 已改用 `getShareableContentWithCompletionHandler:` 同时枚举显示器与可见窗口，窗口源用 `SCContentFilter initWithDesktopIndependentWindow:`；单测在 TCC 拒绝时返回 `Screen share failed: "用户拒绝了应用程序、窗口、显示器捕捉的TCC"`，无崩溃/挂起 | ✅ 代码完成；feature 已启用，源列表/帧流待 §13.3 授权实测 |
| M17 `set_text_content_type` | 渲染 `InputContentType::Name` 输入框并移除窗口，`dealloc_view` 清理无崩溃 | ✅ 调用链通过 |
| M18 `gpu_specs` | `Some(AMD - GeForce RTX 4060, Metal)` | ✅ |
| M19 原生 tab | 同 `tabbing_identifier` 两窗 `tabbed_windows=None`，发送 `selectNextTab:` 无崩溃；原生 ObjC 同样不会自动成组（需用户合并窗口） | ✅ 非缺陷 |
| M20 `tray_icon_bounds` | `Some((1618, 1054) 32×29)` | ✅（已修 SIGSEGV） |
| M21 `displays` | 1 块，`DisplayId(836014528)`，1920×1080 | ✅ |
| M22 `network_status` | `Connected` | ✅ |

人工 / QMP 实测补充：

- 2026-12-28 14:40 人工拖动：**M6 标题栏拖动**通过，origin 从 `(770,420)` 依次变为 `(762,391)` → `(727,297)` → `(556,312)` → `(637,314)` → `(333,301)` → `(742,281)`，窗口跟随鼠标且中文渲染正常。
- 2026-12-28 14:55 单窗口交互模式 + QMP 硬件键鼠：`M6` 拖动 `(770,420)` → `(489,326)`；`M12` Alt+绿按钮最大化 `Maximized(origin (0,31), size 1920×959)` 且标题栏保留、Alt+绿按钮还原回 `Windowed(origin (489,326), size 420×312)`；直接点绿按钮进入全屏后 1.5 s 自动还原兜底生效；`M4` 授权后读到 `window_title: "rgpui 手动验收"`。详见第 11.6 节。
- 2026-12-28 15:20 一键自动回归（第 12 节）：自动探针 + QMP 交互共 **47 PASS / 0 FAIL / 1 WARN / 1 SKIP**，`M6` 拖动 `(770,420)` → `(649,360)`、`M12` 最大化/还原、`M4` 标题、`M5` Accessibility `Granted`、点红按钮正常退出（exit 0）。

未覆盖项（已备好探针插桩与手动步骤，见 §13）：M12 全屏切换时 `button_layout_changed` 回调是否按预期触发、M14 `.app` bundle 内通知投递、M16 屏幕录制授权后的显示器/窗口列表与窗口帧流。

## 11. 人工手动验收清单

VM 已恢复 `ready` 且已关闭空闲自动暂停（宿主侧 `POST /api/settings/idle-shutdown` 传裸文本 `off`）。打开 `C:/macos/WSM/bin/WsmManager.exe` 的 macOS 显示窗口即可看到 guest 桌面；下面命令都在 guest 终端里执行。

> 2026-12-28 14:33 人工点击探针窗口触发的 `focused_window.rs:39` 崩溃已修复并重新编译到 `$HOME/rgpui/target/debug/macos_probe`，可直接重新执行第一步。

### 11.1 交互模式探针（单窗口，覆盖 M4 / M6 / M12）

测试分支在 `tools/macos-probe` 增加了 `RGPUI_PROBE_INTERACTIVE=1`：**只开一个 420×312 窗口**（标题 `rgpui 手动验收`，不再开 M8 / M19 附属窗口，避免多窗口互相遮挡），常驻并每 0.5 秒仅在状态变化时向 `/tmp/rgpui-macos-probe.txt` 追加一行 `PROBE manual_state=...`（含 `bounds`、`maximized`、`button_layout`、`tabs`、`focused`）。M8 / M17 / M19 仍由自动模式（不带该环境变量）覆盖。

```bash
RGPUI_PROBE_INTERACTIVE=1 $HOME/rgpui/target/debug/macos_probe
```

按序操作：

1. **M6 标题栏拖动**：按住标题栏拖到别处 → `manual_state` 中 `bounds` 的 `origin` 应随鼠标变化，窗口跟随。
2. **M12 全屏 / 最大化切换**：macOS 绿按钮**直接点 = 进入原生全屏**（`bounds=Fullscreen(...)`，此时标题栏与菜单栏自动隐藏，不是 `maximized=true`）；**按住 Option 再点 = 窗口最大化**（`is_maximized=true`，底层调 `NSWindow.zoom_(nil)`，铺满 `visibleFrame` 即菜单栏下方到 Dock 上方，**标题栏与红黄绿按钮都保留**，不会消失）。WSM guest 中建议用 Option + 点绿按钮测最大化，避免进入退不出的全屏。
   - **WSM 已知限制**：guest 全屏时既收不到 `⌘ + Ctrl + F`（会被 Windows 宿主截获），鼠标移到顶边也不会唤出菜单栏，无法手动退出全屏。交互模式探针已加兜底：检测到 `bounds=Fullscreen` 后 1.5 秒自动调 `toggleFullScreen: nil` 还原并写 `manual_fullscreen_auto_exit=sent`；实在卡住可在 guest 执行 `pkill -TERM -f macos_probe` 结束探针。
3. **M4 窗口标题（需辅助功能授权）**：点击窗口使其成为前台，再读 `manual_state` 的 `focused=Some(FocusedWindowInfo { ... })`，`window_title` 应为 `"rgpui 手动验收"` 而不是空串。

关掉该窗口后探针自动退出，日志末尾出现 `interactive_mode=all_windows_closed`。

### 11.2 系统授权（覆盖 M5 / M4 / M16）

guest「系统设置 → 隐私与安全性」：

- **辅助功能**：勾选 `终端`（Terminal.app）**以及 `sshd-keygen-wrapper`**（SSH 会话的负责进程，不勾选会弹「sshd-keygen-wrapper 想要使用辅助功能来控制这台电脑」模态框，挡住所有 QMP 点击）→ 修改时需输入 guest 管理员密码（`C:\macos\WSM\runtime\config\guest\password`）→ 重跑 11.1，`m5_permission_Accessibility=Granted` 且 M4 能读到 `window_title`。
- **屏幕与系统录音（屏幕录制）**：勾选 `终端` → 执行 `/tmp/sc_test`，授权后预期输出 `displays=1 windows=N`（N>0，含可见窗口标题）；重跑自动探针 `$HOME/rgpui/target/debug/macos_probe` 可见 `m5_permission_ScreenCapture=Granted`。

> 注：探针未启用 `screen-capture` feature（guest 无 `scap` 离线缓存），其 `m16_screen_capture_sources` 会报 `compiled without the screen-capture feature`。用 `/tmp/sc_test` 验证 TCC 授权后系统侧的真实窗口源；rgpui 的 `screen_capture.rs` 代码路径已由单测与 TCC 拒绝路径验证。

### 11.3 GUI 示例视觉回归（M1 / M2 / M8 / M17）

guest 已编译好以下二进制，直接运行观察：

```bash
$HOME/rgpui/target/debug/rgpui_story              # 综合故事板：中文、卡片、交互控件
$HOME/rgpui/target/debug/core_gallery hello_world # 基础文字渲染
$HOME/rgpui/target/debug/tray                     # 菜单栏托盘图标与菜单
$HOME/rgpui/target/debug/desktop_pet              # 桌面透明宠物（鼠标穿透）
```

观察点：中文显示正常、托盘图标出现且可点、动画与拖动流畅、无白屏或崩溃。

### 11.4 M14 原生通知（需 `.app` bundle）

崩溃根因不是 WSM guest，而是**命令行进程没有 bundle**；把探针放进带 `CFBundleIdentifier` 的 `.app` bundle 后即可在 guest 实测，完整步骤见 §13.1。

### 11.5 结果回报

把以下两项发回即可核对并补进实测表：

1. `/tmp/rgpui-macos-probe.txt` 全文（若用第 12 节一键脚本，直接发 `tools/wsm-test-results/report.md` 即可）；
2. 关键画面截图（宿主侧：`WSM_ROOT='C:/macos/WSM' /c/macos/WSM/bin/wsm.exe qmp-dump C:/macos/shot.bmp`）。

### 11.6 QMP 硬件级键鼠驱动（可代替人工操作）

guest 内用 `CGEventPost` 合成键鼠会被 TCC（InputMonitoring=Denied）拦截，`osascript` 发按键也报 1002；但 WSM 暴露了 QEMU QMP Unix socket `C:\macos\WSM\runtime\reims-ctl\vms\wsm-default\qmp.sock`，可通过 `input-send-event` 直接向 `usb-tablet` / `usb-kbd` 注入硬件级事件，等价于真实键鼠，不受 macOS 授权限制。

测试分支提供 `tools/wsm-input.ps1`（PowerShell 7，需按宿主分辨率换算绝对坐标：`value = round(px * 32767 / 宽)` / `round(py * 32767 / 高)`，1920×1080 已内置）：

```powershell
# 拖动标题栏（M6）
.\tools\wsm-input.ps1 -Action drag -X 980 -Y 434 -X2 860 -Y2 374
# Alt + 点绿按钮最大化 / 还原（M12，altclick 已封装修饰键按下与抬起）
.\tools\wsm-input.ps1 -Action altclick -X 831 -Y 434
.\tools\wsm-input.ps1 -Action altclick -X 61 -Y 46
# 普通键组合（如 Cmd+W）
.\tools\wsm-input.ps1 -Action key -Qcode w -Mods meta_l
```

已用该通道在单窗口交互模式下完成真机实测：

| 操作 | QMP 输入 | 实测结果 |
|---|---|---|
| M4 窗口标题 | 点击标题栏 `(980,434)` | `focused=Some(FocusedWindowInfo { app_name: "macos_probe", window_title: "rgpui 手动验收", bundle_id: None, pid: Some(9612) })` ✅ |
| M6 标题栏拖动 | `(980,434)` → `(700,340)` | `origin` 从 `(770,420)` 跟到 `(489,326)`，增量与鼠标一致 ✅ |
| M12 Alt+绿按钮最大化 | Alt + 点 `(550,341)` | `bounds=Maximized(origin (0,31), size 1920×959)`、`maximized=true`，标题栏与红黄绿按钮保留 ✅ |
| M12 还原 | Alt + 点 `(61,46)` | 回到 `Windowed(origin (489,326), size 420×312)`、`maximized=false` ✅ |
| M12 全屏兜底 | 直接点绿按钮 `(550,341)` | 先 `bounds=Fullscreen(...)`，1.5 s 后 `manual_fullscreen_auto_exit=sent` 并回到 `Windowed(...)` ✅ |

> 注意：全屏自动还原后，WSM guest 的 `CGWindowList` 仍可能报告一条 1920×1080 的残留条目、合成器画面停在旧帧，此时后续鼠标输入不再送达该窗口，属 WSM guest 全屏合成限制。因此 M12 验收优先用 **Alt + 点绿按钮**（最大化 / 还原），不要依赖退出原生全屏。

## 12. 一键自动回归（下次复验入口）

测试分支新增宿主侧脚本 `tools/run-macos-wsm-tests.ps1`（PowerShell 7），把前面所有手工步骤串成一条命令，并输出可核对的 PASS/FAIL 报告。在宿主 `C:\code\rgpui-macos-test` 下执行：

```powershell
# 推荐：同步最新探针源码 + 全套自动/交互回归 + 截图
.\tools\run-macos-wsm-tests.ps1 -SyncProbe -Screenshot

# 常用变体
.\tools\run-macos-wsm-tests.ps1 -Mode auto                    # 只跑自动 M1-M22
.\tools\run-macos-wsm-tests.ps1 -Mode interactive             # 只跑 QMP 交互 M4/M6/M12
.\tools\run-macos-wsm-tests.ps1 -Mode check                   # 只解析上次保存的日志
.\tools\run-macos-wsm-tests.ps1 -SkipBuild                    # 跳过 guest 内 cargo build
```

常用参数：`-WsmRoot`（默认 `C:\macos\WSM`）、`-SshPort`（默认 `52222`）、`-SshKey`、`-GuestSource`（默认 `~/rgpui-test`）、`-OutputDir`（默认 `tools/wsm-test-results`）、`-StartTimeoutSec`（默认 90）。

脚本流程：

1. `GET /api/vm/status`，非 `ready` 时 `POST /api/vm/start` 并轮询；`POST /api/settings/idle-shutdown` 传裸文本 `off` 关闭空闲自动关机。
2. `-SyncProbe` 通过 SSH stdin 同步 `tools/macos-probe/{Cargo.toml,src/main.rs}`（统一 LF，避免 `scp` SFTP 挂起与 CRLF 差异）；guest 内 `CARGO_TARGET_DIR=$HOME/rgpui/target cargo build --offline`。
3. **自动探针**：清除 `RGPUI_PROBE_INTERACTIVE` 后运行 `macos_probe`，对 30+ 条 `PROBE key=value` 做断言（含 M3 签名 `return=c`、M7 重入、M9 y 未翻转、M11 最大化、M20 托盘边界、无 panic/SIGSEGV、退出码 0），日志存 `auto-probe.txt`。
4. **QMP 交互探针**：先 `pkill` 清理残留窗口与旧日志，再启动单窗口 `RGPUI_PROBE_INTERACTIVE=1`，从 `manual_state` 解析初始原点，按相对坐标驱动 `tools/wsm-input.ps1`：拖动标题栏（-120,-60 → M6）→ 读 `focused.window_title`（M4）→ `altclick` 绿按钮最大化/还原（M12）→ 点红按钮正常关闭（`interactive_mode=all_windows_closed`，exit 0）。日志存 `interactive-probe.txt`。
5. 可选 `-Screenshot` 调 `wsm.exe qmp-dump` 存 `screen.bmp`（960×540，可用 `ffmpeg -i screen.bmp screen.png` 转换）；汇总写入 `report.md`；有 FAIL 时脚本退出码 1。

配套改动：

- `tools/wsm-input.ps1` 新增 `-Action altclick`（默认按住 `alt`，可用 `-Mods` 覆盖），把修饰键按下/抬起封成一次操作。
- `tools/macos-probe/src/main.rs` 的 `RGPUI_PROBE_INTERACTIVE` / `RGPUI_PROBE_NOTIFICATION` 改用 `env_flag()`，仅 `1/true/yes` 视为开启；此前 `RGPUI_PROBE_INTERACTIVE=0` 因只判断变量是否存在会误入常驻交互模式。

**最近实测（2026-12-28 15:20，旧探针）**：`.\tools\run-macos-wsm-tests.ps1 -Mode all -Screenshot` → **PASS 47 / FAIL 0 / WARN 1 / SKIP 1**，退出码 0。WARN 为 M16 `compiled without the screen-capture feature`（当时 guest 缺 `scap` 离线缓存，现已补齐并启用 feature），SKIP 为 M14 原生通知（当时误判为 guest 不可用，现已定位为缺 `.app` bundle，见 §13.1）。

排障要点：

- 若交互阶段所有点击无效，先 `qmp-dump` 看是否有模态 TCC 弹窗（常见为 `sshd-keygen-wrapper` 请求辅助功能）；按 11.2 节授权后重跑。
- 若 `M4_focused_title` 失败，确认已在 guest「系统设置 → 辅助功能」勾选 `终端` 与 `sshd-keygen-wrapper`，且没有其他窗口遮挡探针。
- `M6` 拖动存在 QMP 绝对坐标 1 px 取整误差，脚本以实测原点作为后续按钮坐标，容差 ±4 px。

## 13. M12 / M14 / M16 手动专项验收步骤

**一键执行**：
- **在 macOS guest 内（推荐，无需 PowerShell）**：`bash ~/rgpui-test/tools/macos-wsm-manual-checks.sh`（可加 `m14` / `m16` / `m12`），M12 阶段提示你点绿按钮后按回车；结果存 `~/wsm-manual-checks.log`。
- **在 Windows 宿主侧（PowerShell 7）**：`.\tools\run-macos-wsm-manual-checks.ps1`（可加 `-Only M14|M16|M12`），全自动含 QMP 点绿按钮；结果存 `tools/wsm-test-results/manual-checks.log`。

探针本轮新增的可观测点：

- `m14_executable=...`：打印当前可执行文件完整路径，区分 bundle 与命令行进程。
- `m12_button_layout_observer=registered` 与 `m12_button_layout_changed count=N bounds=... maximized=... button_layout=...`：回调内主动读 `window_bounds()` / `is_maximized()` / `cx.button_layout()`，同时检验回调不会与窗口状态锁重入死锁。
- `m16_stream_result=started frames=N meta=...`：授权成功后选主显示器开 1.5 秒 `SCStream` 帧流并统计帧数；`rgpui-platform` 已启用 `screen-capture` feature，guest `scap-rs` 等离线缓存已补齐。

### 13.1 M14 原生通知（`.app` bundle 包装探针）

**关键结论**：WSM guest 的 `UNUserNotificationCenter` 并非不可用；未打包的命令行进程调用 `[UNUserNotificationCenter currentNotificationCenter]` 会 SIGSEGV，放进带 `CFBundleIdentifier` 的 `.app` bundle 后正常返回。guest 管理员密码见 `C:\macos\WSM\runtime\config\guest\password`。

1. 在 guest 打开「系统设置 → 通知」，确认总开关「允许通知」为开启（若为关，点开并输入管理员密码）。
2. 在 guest 终端制作探针 bundle：

```bash
mkdir -p ~/rgpui-probe.app/Contents/MacOS
cat > ~/rgpui-probe.app/Contents/Info.plist << 'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.rgpui.macos-probe</string>
<key>CFBundleExecutable</key><string>macos_probe</string>
<key>CFBundleName</key><string>rgpui-probe</string>
<key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>
EOF
cp $HOME/rgpui/target/debug/macos_probe ~/rgpui-probe.app/Contents/MacOS/macos_probe
open ~/rgpui-probe.app
```

3. 若弹出「允许通知」授权框，点**允许**；若没弹，在「系统设置 → 通知」应用列表中找到 `rgpui-probe` 并允许通知，然后重跑下一步。
4. 从 bundle 内运行探针：

```bash
RGPUI_PROBE_NOTIFICATION=1 ~/rgpui-probe.app/Contents/MacOS/macos_probe
```

5. 期待日志（`grep '^PROBE m14' /tmp/rgpui-macos-probe.txt`）：

```text
PROBE m14_executable="/Users/wsm/rgpui-probe.app/Contents/MacOS/macos_probe"
PROBE m14_show_notification=Ok(())
```

**2026-12-28 16:00 实测**：bundle 内 `m14_show_notification=Ok(())` 已达成，证实 `UNUserNotificationCenter` 调用链通；但 guest 中 `com.rgpui.macos-probe` 的 `authorizationStatus=0 (NotDetermined)`、系统弹不出授权框，且 `UNUserNotificationCenter` 在拒绝授权后释放请求时触发 `NSZombieEnabled` 报 `[UNNotificationRequest retain]: message sent to deallocated instance`（SIGSEGV）。已在 `crates/rgpui-macos/src/notifications.rs` 修复异步 block 提前释放与 `autoreleasepool` drain 问题；横幅显示仍需真实 Mac 授予通知权限后复验。

### 13.2 M12 全屏切换 `button_layout_changed` 回调

1. 启动单窗口交互探针（先清理旧日志）：

```bash
rm -f /tmp/rgpui-macos-probe.txt
RGPUI_PROBE_INTERACTIVE=1 $HOME/rgpui/target/debug/macos_probe
```

2. 用宿主 QMP 先拖动标题栏激活窗口（与 §11.6 相同），从 `manual_state` 记下窗口原点 `(x, y)`。
3. **直接点绿按钮**（不按 Option）坐标 `(x+61, y+15)` 进入原生全屏：

```powershell
.\tools\wsm-input.ps1 -Action click -X ($x + 61) -Y ($y + 15)
```

4. 观察日志应依次出现两条回调（进入 1 条、退出 1 条），约 1.5 秒后探针自动 `toggleFullScreen:` 还原：

```text
PROBE m12_button_layout_changed count=1 bounds=Fullscreen(...) maximized=false button_layout=Some(...)
PROBE manual_fullscreen_auto_exit=sent
PROBE m12_button_layout_changed count=2 bounds=Windowed(...) maximized=false button_layout=Some(...)
```

5. 再按既有流程做 Alt+绿按钮最大化/还原与点红按钮关闭，确认 `manual_state` 持续更新、末尾 `interactive_mode=all_windows_closed`、进程退出码 0。

> **判定死锁**：若点绿按钮后日志停在 `bounds=Fullscreen`，1.5 秒后既不出现 `manual_fullscreen_auto_exit=sent` 也不再输出 `manual_state`，且进程不退出，大概率是 `crates/rgpui-macos/src/window.rs` 的 `window_did_exit_fullscreen` 在持锁状态下调用回调（`window_will_enter_fullscreen` 已显式 `drop(lock)`），请把日志末尾发回，我据此修复。

### 13.3 M16 屏幕录制授权、窗口源列表与帧流

1. guest「系统设置 → 隐私与安全性 → 屏幕与系统音频录制」，点「+」添加 `终端`（Terminal.app）与 `sshd-keygen-wrapper`（SSH 会话负责进程），输入管理员密码。注意：只勾终端通常不够，负责进程未授权仍会 TCC 拒绝。
2. 系统侧自检（不依赖 rgpui）：

```bash
/tmp/sc_test
```

   期待 `displays=1 windows=N`（N>0，且无 `用户拒绝了应用程序、窗口、显示器捕捉的TCC`）。

3. 运行自动探针（约 6 秒退出）：

```bash
$HOME/rgpui/target/debug/macos_probe
```

4. 期待日志（`grep '^PROBE m1[56]' /tmp/rgpui-macos-probe.txt`）：

```text
PROBE m5_permission_ScreenCapture=Granted
PROBE m16_screen_capture_sources=ok count=N [0:...:1920x1080:main=Some(true), 1:...:...]
PROBE m16_stream_result=started frames=N meta=...:1920x1080
```

   `frames=N` 需 > 0（1.5 秒内应有数十帧）。

5. 若 `/tmp/sc_test` 正常但探针 `m16_stream_result=start_failed_or_timeout`，把 `m16_screen_capture_sources` 与 `m16_stream_result` 两行发回，继续排查 `SCStream` 启动配置。

**2026-12-28 16:00 实测**：已在 guest「屏幕与系统音频录制」把 `sshd-keygen-wrapper`、`终端` 加入允许列表（均显示开启），但新 SSH 会话里 `CGPreflightScreenCaptureAccess()` 仍为 0、`SCShareableContent` 仍返回 `用户拒绝了应用程序、窗口、显示器捕捉的TCC`。即 WSM guest 的 ScreenCapture TCC 授权未对 SSH 会话生效，属 guest 环境限制；探针侧 `screen-capture` feature、源枚举与帧流代码已就绪，待真实 Mac 或可授权的 guest 复验。

### 13.4 回报内容

1. `/tmp/rgpui-macos-probe.txt` 全文（或至少 `grep -E '^PROBE (m12|m14|m16|manual_|interactive_)'` 的输出）；
2. 关键画面截图（宿主侧 `WSM_ROOT='C:/macos/WSM' /c/macos/WSM/bin/wsm.exe qmp-dump C:/macos/shot.bmp`）；
3. 卡住/异常发生在第几步、是否有模态弹窗。
