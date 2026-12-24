# rgpui-cli

`rgpui` 统一开发 CLI：**交互控制台**（无参数即进入）、环境检查、项目创建、多平台构建部署、终端渲染示例运行、热更新与无头场景自检。

> 入口规则：不带参数且在交互终端 → TUI 控制台（`rgpui tui` 可显式进入）；带参数 → 行式 CLI；无参数非终端 → 打印帮助。
> 平台支持：Android 完整（构建/安装/运行/热更新）；Windows / Linux / macOS 提供 `doctor` 与原生 `build`/`run`；
> `term` 提供终端渲染后端能力检查、输出模式探测、自带示例与运行；iOS 仅做环境检查与结构预留，暂不产出 iOS 包。

## 安装

已发布到 crates.io，可直接安装：

```bash
cargo install rgpui-cli        # 从 crates.io 编译安装到 ~/.cargo/bin
cargo binstall rgpui-cli       # 有预编译 GitHub Release 资产时直接下载，否则回退源码编译
```

在仓库内开发时：

```bash
cargo install --path crates/rgpui-cli
```

安装后得到命令 `rgpui`（以及内部链接垫片 `rgpui-linker`）。直接执行 `rgpui <子命令>`；
仓库早期文档里的 `cargo rgpui ...` 需要额外的 `cargo-rgpui` 可执行文件，本 crate 不自动安装该别名。

## 命令

| 命令 | 作用 |
|------|------|
| `rgpui`（无参数，TTY） / `rgpui tui` | 进入 TUI 交互控制台：首页 + Android 热更新 / 普通运行面板与桌面热更新面板（`r` 立即热更新 / `shift+r` 两段确认重启 / 字符格级框选日志（中文/emoji 按 2 格，窗口坐标精确换算）`c`/`Ctrl+C` 复制并右上角 toast / 右键菜单复制所选·此行·全选·全部（菜单底色不透明盖住下层日志，文本模式也不透字） / `q` 返回保留会话 / `x` 退出释放端口）+ 构建 Android APK 任务面板（后台 `android build`，`r` 重跑 / `t` 切换 Debug·Release）+ Android 工程维护面板（`sync` / `init` / `install` / `keystore` 动作菜单，↑↓ 选择 / Enter 运行 / `r` 重跑）+ 场景自检面板（编辑 `rgpui scene` 参数后 Enter 后台运行、`e` 改参数 / `r` 重跑 / `q` 返回，输出逐行回显）+ doctor 环境检查面板（后台检查、可滚动结果、`r` 重新检查）+ 配置屏（生效配置查看、`i` 生成默认 rgpui.toml）+ 新建项目向导（输入名称后台创建、回显日志），首页先选平台（Android / 桌面 / Web / TUI）再开发、桌面平台含 `cargo run` / `cargo build` 任务与热更新开发（未开启 `[features] hot-reload` 时询问是否自动配置热更新，不自动降级）、Web 平台含 trunk 构建/预览、Android 含普通运行（构建/安装/启动/日志），TUI 控制台提供应用构建；交互运行用 shell 命令 `rgpui tui run`、新建项目按所选平台裁剪骨架（Android 含 android/，桌面/TUI 只 Rust 工程，Web 含 trunk 入口），热更新面板连上目标应用后底栏显示**目标应用**的 CPU/内存（Android 因 app 空闲 CPU 恒为 0 只显示内存，`F2` 切换、`RGPUI_TUI_PERF=0` 默认隐藏），日志区支持字符格级鼠标框选与右键菜单复制（`Ctrl+C` 一律复制不退出，热更新 / 构建任务 / 工程维护 / 场景自检面板通用，布局全部对齐字符格边界，选中底色精确贴合选中字符不溢到相邻格/行；首页「当前项目」路径同样可拖选、`c`/`Ctrl+C` 复制），支持鼠标点击/滚轮；多目标 workspace 未选具体 crate 时隐藏热更新/构建并引导先选目标（目标面板列出全部成员，未含 Android 工程的可选中后再进工程维护添加）、进入目标后隐藏「新建项目」、workspace 根新建项目自动登记 members；Android 平台含「Android 环境 / 设备」面板（SDK/NDK/设备检查、`c` 快捷配置 `ANDROID_HOME`）；交互式 `Ctrl+C` 一律复制不退出（退出走 `q`/`x`），外部 SIGINT/SIGTERM 仍走正常退出码 0 |
| `rgpui doctor [PLATFORM]` | 检查全部或指定平台环境 |
| `rgpui new <name>` | 生成新的 rgpui 项目骨架（Cargo.toml + src + android/ + rgpui.toml） |
| `rgpui config show` / `config init` | 显示合并后的生效配置 / 在当前目录生成 `rgpui.toml` |
| `rgpui assets pack [选项] <输入...>` | 把 PNG 精灵/目录打包为图集 PNG + JSON 清单（与 `atlas-pack` 共用打包核心，支持 `--padding` / `--max-width` / `--max-height` / `--power-of-two` / `--trim` / `--recursive` 与 `name=path.png`） |
| `rgpui assets pak [--out FILE] [--root DIR] [--list] <输入...>` | 打包或检视确定性 RGPK 资源包，支持文件/目录/ZIP 输入与 `--list` 逐项校验 |
| `rgpui assets zip [--out FILE] [--root DIR] [--list] [--extract DIR] [--store] [--level N] [--comment TEXT] [--zip64] <输入...>` | 打包或检视确定性标准 ZIP（固定时间戳、UTF-8 键名、CRC-32、Zip64），支持文件/目录/RGPK/ZIP 互转、`--list` 逐项校验与安全 `--extract` 解包 |
| `rgpui assets preview <输入...>` | 嗅探并预览 Lottie / 图集清单 / Tiled 地图 / TTF 字体 / KTX2 纹理 / RGPK / ZIP 资源摘要 |
| `rgpui assets subset --out FILE [--chars TEXT] [--text-file FILE] [--face N] [--keep-ascii] [--no-hinting] <INPUT>` | 按字符集裁剪 TrueType 字体为最小 TTF（复合字形闭包、TTC face、cmap format 4/12、SFNT 校验和），输出体积与字形统计 |
| `rgpui assets ktx2 [--out FILE] [--format NAME] [--transcode] [--mipmaps] [--zlib\|--zstd] [--list] [--extract DIR] [--mip N] <INPUT>` | 编码 PNG 等位图为确定性 KTX2（全部 LDR 格式（R8/RG8/RGB8/BGR8/RGBA8/BGRA8、BC1–BC5、BC7、BC6H UF16/SF16、ETC2/EAC、ASTC 2D 全 14 种块尺寸与 14 种 ASTC HDR SFLOAT 变体，共 76 种格式）及 sRGB 变体、mip 链与超压缩，写出前自检）；输入 `.ktx2` 或 `--transcode` 时先解码为 RGBA8 再转码，`--list` 检视容器、`--extract` 解出 PNG |
| `rgpui <platform> doctor` | 检查平台环境（`android` / `ios` / `windows` / `linux` / `macos` / `term`；省略子命令时默认 doctor） |
| `rgpui <platform> build [--release] [--target T] [--bin B] [--no-strip]` | 构建（桌面透传 `cargo build`；Android 走 `cargo ndk → llvm-strip → gradlew`） |
| `rgpui <platform> run [通用参数]` | 构建并运行 |
| `rgpui android install [--release]` | 安装已构建的 APK（`adb install -r -d`） |
| `rgpui android init [--force]` | 给已有项目补齐 `android/` 目标目录 |
| `rgpui android sync [--dry-run] [--migrate-package] [--fix-manifest]` | 同步框架胶水 Java 并检查 Manifest/Gradle |
| `rgpui android dev [选项]` | Android 真机热更新下发 |
| `rgpui dev <build/symbols/link-probe/link-dll/patch/jump/serve/watch>` | 桌面热更新补丁服务与底层诊断 |
| `rgpui tui dev` / `tui run` / `tui build` | 启动 TUI 热更新开发服务 / 普通运行 / 构建 TUI 应用；`run` 自动选择项目声明的 `tui` feature |
| `rgpui tui doctor` / `tui mode` | 检查终端能力 / 打印探测到的输出模式与原因 |
| `rgpui tui examples` / `tui example <name>` | 列出 / 运行 rgpui-tui 自带的 11 个示例 |
| `rgpui term ...` | TUI 后端的兼容命令入口，参数与 `rgpui tui ...` 对应 |
| `rgpui scene [选项] [--] [参数...]` | 转发给应用的场景工具做无头自检（PNG / 元素树 / 时间线） |

## 典型流程

```bash
rgpui                       # 在项目根目录直接进入交互控制台（Android / 桌面热更新、其他动作）
# 或纯命令行：
rgpui doctor android
rgpui new my_app
cd my_app
rgpui android run
```

控制台端到端冒烟（非 TTY 文本模式 + `RGPUI_TUI_AUTO_KEYS` 注入真实按键，在临时目录跑）：

```bash
python scripts/tui-smoke.py           # 加 --no-build 复用已构建的 target/debug/rgpui
```

## 配置

CLI 使用 `rgpui.toml`，优先级从高到低：

```text
CLI 参数 > 项目 ./rgpui.toml > 全局 <config-dir>/rgpui/config.toml > 内置默认
```

`rgpui new` 默认依赖 crates.io 上与本 CLI 同版本的 rgpui 发布版（可用 `--version` 覆盖），并把本次生效配置写入新项目的 `rgpui.toml`；`rgpui config init` 在当前目录生成带注释的默认模板。

## 详细文档

- 完整 CLI 手册（全部子命令、配置、代价风险、卸载与扩展）：[`docs/cli.md`](../../docs/cli.md)
- Android 专项指南：[`docs/mobile/cli-guide.md`](../../docs/mobile/cli-guide.md)
- 热更新实现蓝图：[`docs/own-cli.md`](../../docs/own-cli.md)
- Android 环境配置：[`docs/mobile/android-guide.md`](../../docs/mobile/android-guide.md)
