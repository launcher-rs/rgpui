# rgpui CLI 使用指南

前面几章都在写应用代码；这一章讲配套的**开发命令行工具 `rgpui`**（crate `rgpui-cli`）。
它把环境检查、项目生成、桌面/Android 构建运行、终端（TUI）示例运行、热更新补丁服务和无头场景自检收在一个二进制里。
完整命令、参数与风险清单见 [`docs/cli.md`](../cli.md)，本章讲清楚默认状态、怎么用、什么时候别用。

## 17.1 默认状态：不安装就不存在

- `rgpui-cli` 是独立工具 crate，**不进入任何应用或框架 crate 的依赖图**；`cargo build` / `cargo run`
  不会构建它，运行时也不会加载任何 CLI 代码。
- 它没有守护进程、没有后台钩子；只有手动执行 `rgpui <子命令>` 时才运行。
- 安装方式（仓库根目录）：

```bash
cargo install --path crates/rgpui-cli   # 安装到 ~/.cargo/bin，得到 rgpui 与 rgpui-linker
rgpui --help
```

> **命令名注意**：安装出的主命令是 `rgpui`。仓库旧文档里的 `cargo rgpui ...` 是历史写法；
> Cargo 子命令要求可执行文件名为 `cargo-rgpui`，本 crate 不安装这个别名，请直接执行 `rgpui ...`。

## 17.2 好处与代价

**好处**

- 一个命令覆盖开发常用动作：无参数进 TUI 控制台（首页快捷动作、Android / 桌面热更新面板 `r` 热更新 / `shift+r` 两段确认重启 / 字符格级框选日志（中文/emoji 2 格、窗口坐标精确换算，热更新 / 构建任务 / 工程维护 / 场景自检面板通用，布局对齐字符格边界、选中底色精确贴合选中字符不溢格；首页当前项目路径同样可拖选 `c`/`Ctrl+C` 复制）`c`/`Ctrl+C` 复制并右上角 toast / 右键菜单复制所选·此行·全选·全部（菜单不透字） / `q` 返回保留会话 / `x` 退出释放端口、构建 Android APK 任务面板 `r` 重跑 / `t` 切换 Debug·Release、Android 工程维护面板 `↑↓` 选 `sync`/`init`/`install`/`keystore` 后 Enter 后台执行 / `r` 重跑、场景自检面板编辑 `scene` 参数后 Enter 运行 / `e` 改参数 / `r` 重跑、doctor 环境检查面板后台检查并滚动查看结果、配置屏查看生效配置并 `i` 生成默认 rgpui.toml、新建项目向导输入名称后台生成骨架、首页先选平台（Android / 桌面 / Web / TUI）再开发、桌面平台含 `cargo run` / `cargo build` 任务与热更新开发（未开启 `[features] hot-reload` 时询问是否自动配置热更新，不自动降级）、Web 平台含 trunk 构建/预览、TUI 平台含 cargo build 与示例列表、新建项目按所选平台裁剪骨架（Android 含 android/，桌面/TUI 只 Rust 工程，Web 含 trunk 入口）、热更新面板连上目标应用后底栏显示**目标应用** CPU/内存（Android 只显示内存，因空闲 app CPU 恒为 0；`F2` 切换）、多目标 workspace 未选具体 crate 时隐藏热更新/构建并引导先选目标（目标面板列出全部成员，未含 Android 工程的可选中后再进工程维护添加）、进入目标后隐藏「新建项目」、workspace 根新建自动登记 members、Android 平台「Android 环境 / 设备」面板检查 SDK/NDK/设备并 `c` 快捷配置 `ANDROID_HOME`、交互式 `Ctrl+C` 一律复制不退出（退出走 `q`/`x`），外部 SIGINT/SIGTERM 仍走正常退出码 0，均支持鼠标点击/滚轮）、`doctor` 体检并给修复建议、`new` 生成项目、`<platform> build/run` 构建运行、`term` 跑终端示例、
  `config` 管理分层配置、`dev` 做热更新、`scene` 做无头自检。
- 不侵入应用：不用就不装，卸载后生成的项目仍是普通 Cargo 工程，照常 `cargo build` / `cargo run`。
- 平台可扩展：平台能力抽象成 `Platform` trait 与注册表，新增平台只加一个模块和一行注册。
- 对 CI 友好：`scene` 透传子进程退出码并关闭 stdin；`doctor` 对失败项给出具体修复命令。

**代价与风险**

- **依赖外部工具链**：桌面需要 Rust 与系统工具链；Android 需要 JDK、SDK、NDK、`cargo-ndk`、`llvm-strip`、
  Gradle 与 adb，缺一项就会在对应步骤失败，先跑 `doctor`。
- **会修改文件**：`android init --force` 覆盖框架管理文件，`android sync` 覆盖框架胶水 Java，`new` 创建项目目录；
  业务逻辑不要写进 `launcher.rgpui.Rgpui*` 胶水类。
- **会拉起进程与网络**：`build` 调用 `cargo ndk` 与 `gradlew`（可能下载 Gradle 依赖），`install`/`run` 调 adb；
  `dev serve` 监听本地端口并启动/重启应用。
- **热更新有边界**：只 patch tip crate，结构改动需重建；Windows 依赖 PDB 与 PE 导出表，Linux/Android 走 ELF；
  macOS 重绘钩子未完成，iOS 不支持。
- **doctor 退出码恒为 0**：有失败项也返回成功，脚本不能只看 `$?`（`doctor plugin --strict` 例外，失败时返回非零）。
- **iOS 未闭环**：只有 `doctor`，`ios build` / `ios run` 直接报错。

## 17.3 命令总览

```text
rgpui                                无参数（交互终端）= TUI 控制台
├── tui                              显式进入交互控制台
├── doctor [PLATFORM]                检查全部或指定平台环境
├── doctor plugin [路径] [--strict]   校验组件平台声明（schema=1 门禁）
├── new <name>                       生成新项目骨架
├── config show | init               查看生效配置 / 生成 rgpui.toml
├── dev <子命令>                     桌面热更新与底层诊断
├── scene [选项] [--] [参数...]       无头场景自检转发入口
└── <platform>                       android | ios | windows | linux | macos | web | term
    ├── doctor                       平台环境检查（省略子命令时默认执行它）
    ├── build / run [通用参数]       构建 / 构建并运行
    ├── android 额外有 dev / install / init / sync
    ├── web 走 trunk（doctor 检查 wasm target / trunk / index.html）
    └── term 额外有 examples / example / mode（run 支持终端渲染输出开关）
```

通用参数：`--release`、`--target <triple|abi>`、`--bin <bin>`、`--no-strip`（Android 跳过 strip）；
`tui` 还支持 `--package` / `--example`，`tui run` 支持 `--mode` / `--cell` / `--alternate` / `--font` / `--auto-quit-ms`。

## 17.4 如何使用

### 桌面平台

```bash
rgpui doctor windows                # 也可写 rgpui windows doctor
rgpui windows build --release --bin hello
rgpui windows run --bin hello       # 构建后执行产物，阻塞到应用退出
```

`windows` / `linux` / `macos` 的 `build` 就是本机原生 `cargo build`；`run` 通过 `cargo metadata`
解析 bin 名并执行 `target/<profile>/<bin>`。`linux` / `macos` 的 `doctor` 会检查系统库或 Xcode 工具链。

### 终端（TUI）

```bash
rgpui term doctor                    # TTY / TERM / 输出模式 / 字符格 / 字体检查
rgpui term mode                      # 只打印探测到的输出模式与原因
rgpui term examples                  # 列出 11 个自带示例
rgpui term example showcase --mode hybrid --cell 10x20 --auto-quit-ms 1200
rgpui term run --package rgpui-tui --example hello
rgpui term run --bin my_tui_app      # 注入 RGPUI_BACKEND=tui 后 cargo run
```

`tui` 不是交叉编译目标：`build` / `run` 转发给 `cargo`，`run` 注入 `RGPUI_BACKEND=tui` 与对应的
`RGPUI_TUI_*` 环境变量。应用需在入口选择 `tui_application()` / `tui_platform()`（或读取 `RGPUI_BACKEND`），
CLI 不会把普通 GUI 应用自动变成 TUI；后端细节见第 14 章。

交互控制台（`rgpui` / `rgpui tui`）的端到端冒烟见仓库根 `python scripts/tui-smoke.py`：
用 `RGPUI_TUI_AUTO_KEYS` 按脚本经真实窗口派发注入按键与滚轮，在临时目录里跑首页/配置屏/场景自检/
Android 工程维护/新建项目/doctor/热更新失败态等场景。

### Android

```bash
rgpui doctor android                # JDK/SDK/NDK/target/cargo-ndk/llvm-strip/设备
rgpui new my_app                    # 生成 Cargo.toml + src + android/ + rgpui.toml
cd my_app
rgpui android build                 # cargo ndk → llvm-strip → gradlew assembleDebug
rgpui android install               # 安装已构建的 APK（adb install -r -d）
rgpui android run                   # build + install + 启动 Activity + logcat
rgpui android dev                   # 真机热更新下发
```

- `android install` **只安装已有 APK**，不会自动构建；APK 不存在时先 `android build` 或直接用 `android run`。
- `android init [--force]` 给已有项目补 `android/` 目录；`android sync [--dry-run] [--fix-manifest]`
  同步框架胶水 Java 并检查 Manifest/Gradle（会覆盖胶水文件，先 `--dry-run` 看差异）。
- 宿主工程、Manifest、Gradle、签名等细节见第 15 章与 [`docs/mobile/android-guide.md`](../mobile/android-guide.md)。

### 配置 `rgpui.toml`

```bash
rgpui config init                   # 当前目录生成带注释的默认模板（已存在则拒绝覆盖）
rgpui config show                   # 显示合并后的生效值、已加载来源与优先级
```

优先级：`CLI 参数 > 项目 ./rgpui.toml > 全局 <config-dir>/rgpui/config.toml > 内置默认`。
`[project]` 控制 `new` 生成的 rgpui 发布版本号/包名前缀/edition，`[android]` 控制 ABI 与 SDK 版本，
`[scene]` 指定 `rgpui scene` 转发到的场景工具（`bin_path` 或 `package` + `bin`）。完整字段与默认值见
[`docs/cli.md`](../cli.md) 第 3 节；旧版配置里的 `git` / `branch` 已废弃，解析时会被忽略，删除并改用 `version` 即可。

### 无头场景自检 `rgpui scene`

```bash
rgpui scene --list
rgpui scene --scene hello --snap out.png --tree out.json
rgpui scene --package my-app --bin scene_tool -- --scene form --tree out.json
rgpui scene --exe ./target/debug/scene_tool -- --list
```

CLI 只消费 `--exe/-e`、`--package/-p`、`--bin/-b` 与 `--`，其余参数原样转发给应用的场景工具
（默认仓库自带的 `rgpui-tooling` / `scene_tool_demo`）。子进程 stdin 为 null，退出码原样透传。
控制台「场景自检（scene）」面板走同一内核：输入参数（默认 `--list`）后 Enter 后台运行、`e` 改参数、`r` 重跑，
子进程输出按行进入可滚动日志区。

### 热更新 `rgpui dev` / `rgpui android dev`

```bash
rgpui dev serve --bin hello         # 胖构建 → devserver → 起应用 → 盯源码 → 编补丁 → 下发
rgpui dev watch --src src           # 只盯目录，打印「能补丁 / 需重建」判定
rgpui dev jump --patch patch.dll --exe app.exe --out jump.json
rgpui dev jump --patch patch.so --exe libapp.so --elf   # Linux / Android 走 ELF
rgpui android dev --abi arm64-v8a   # 构建 .so → adb push → WebSocket 下发跳板表
```

`dev` 还有底层诊断子命令：`build`（定位 exe/pdb）、`symbols`（解析 PDB 符号）、`link-probe`（抓链接命令）、
`link-dll`（对照用全量 DLL）、`patch`（只链 tip crate + stub.o）。`serve` 默认端口 `9898`，
Ctrl+C 停止服务但**不会结束应用进程**；应用需在 `open_window` 前调用 `rgpui::hot_reload::connect()`，
且 `[profile]` 继承 `dev`、`[features] hot-reload` 转发到 `rgpui/hot-reload`。
细节与边界见 [`docs/hot-reload.md`](../hot-reload.md) 与 [`docs/cli.md`](../cli.md)。

## 17.5 如何关闭 / 卸载

CLI 没有全局开关，关闭就是「不运行 / 不安装」：

```bash
cargo uninstall rgpui-cli           # 卸载 rgpui 与 rgpui-linker
```

- 不安装即完全不参与构建与运行；卸载后生成的项目仍可手动 `cargo build` / `cargo ndk` / `gradlew` / `adb`。
- 不再使用时删除项目根 `rgpui.toml`；全局配置在 `<config-dir>/rgpui/config.toml`（Windows `%APPDATA%`、
  Linux `~/.config`、macOS `~/Library/Application Support`）。
- 正在跑的 `dev serve` / `android dev` 用 Ctrl+C 停止；应用侧的 `connect()` 在没有 devserver 地址时是空操作，可长期保留。

## 17.6 常见问题与索引

- **`rgpui: command not found`**：确认已安装且 `~/.cargo/bin` 在 PATH，或用 `cargo run -p rgpui-cli -- <子命令>`。
- **`cargo rgpui` 报 no such command**：直接用 `rgpui`，或自建 `cargo-rgpui` 转发脚本。
- **`android install` 报 APK 不存在**：先 `rgpui android build`，或直接 `rgpui android run`。
- **`dev serve` 找不到 exe/pdb**：检查 profile 调试信息，用 `rgpui dev build` / `rgpui dev symbols` 定位。
- **`scene` 没反应**：先 `rgpui scene --list` 确认转发目标，必要时在 `[scene]` 或命令行指定工具。
- **`rgpui term run` 没进终端界面**：确认应用入口使用 `rgpui-platform` 的 `tui` feature + `tui_application()`，
  或读取 `RGPUI_BACKEND=tui`；用 `rgpui term doctor` / `rgpui term mode` 查看终端能力与输出模式。
- **`rgpui term example` 找不到包**：它从当前目录执行 `cargo run -p rgpui-tui --example ...`，需在 rgpui 仓库内运行。

| 内容 | 位置 |
|------|------|
| CLI 完整手册（全部子命令、参数、配置、风险与源码结构） | [`docs/cli.md`](../cli.md) |
| Android 专项 CLI 指南 | [`docs/mobile/cli-guide.md`](../mobile/cli-guide.md) |
| 热更新用法与边界 | [`docs/hot-reload.md`](../hot-reload.md)、[`docs/own-cli.md`](../own-cli.md) |
| 无头场景工具与元素树读取 | [`skills/rgpui/references/tooling.md`](../../skills/rgpui/references/tooling.md) |
| 1.9.0 新能力总览 | [`docs/1.9.0-new-features.md`](../1.9.0-new-features.md) |
