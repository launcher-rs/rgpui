# rgpui CLI 使用指南

> 面向使用者与 CI：`rgpui-cli` 是 rgpui 的独立开发工具，负责环境体检、项目生成、桌面/Web-WASM/Android 构建运行、
> 终端（TUI）示例运行、热更新补丁服务和「无头场景自检」入口。源码在 [`crates/rgpui-cli/`](../crates/rgpui-cli/)。
>
> 相关文档：Android 细节见 [`docs/mobile/cli-guide.md`](mobile/cli-guide.md)；热更新实现蓝图见
> [`docs/own-cli.md`](own-cli.md) 与 [`docs/hot-reload.md`](hot-reload.md)；无头场景工具见
> [`skills/rgpui/references/tooling.md`](../skills/rgpui/references/tooling.md)；MCP 见 [`docs/mcp.md`](mcp.md)。

## 0. 它是什么、默认是否启用

`rgpui` 是一个**命令行工具**（crate 名 `rgpui-cli`，二进制名 `rgpui`，另带一个内部链接垫片 `rgpui-linker`）。

- **入口只有两条**：不带任何参数且在交互终端里 → 进入 TUI 交互控制台（`rgpui tui` 可显式进入）；
  带任何参数 → 行式 CLI 子命令。无参数但非终端（管道 / CI / agent）打印帮助，绝不起全屏界面。
  交互按键（`r` 热更新 / `shift+r` 重启 / `q` 返回）只存在于控制台，`rgpui android dev` 等子命令永远是纯行式输出。
- **默认不启用、不安装**：它不进入任何应用或框架 crate 的依赖图，`cargo build` / `cargo run` 不会构建它，
  也不会在运行时加载任何 CLI 代码。不安装它，rgpui 应用照常开发运行。
- **没有守护进程**：只有你显式执行 `rgpui <子命令>` 时才运行；`dev serve` / `android dev` 这类长驻命令
  只在手动启动后占用本地端口并代管应用进程，Ctrl+C 即停。
- **只改显式目标**：`new` 生成新目录；`android init --force`、`android sync` 会写宿主工程文件（见 §7 风险）；
  其余构建/检查命令只读当前目录或调用外部工具链。

### 安装与调用名

已发布到 crates.io（crate 名 `rgpui-cli`，二进制名 `rgpui`）：

```bash
cargo install rgpui-cli                 # 从 crates.io 编译安装到 ~/.cargo/bin
cargo binstall rgpui-cli                # 有预编译 Release 资产时直接下载，否则回退源码编译
```

在仓库根目录开发时：

```bash
cargo install --path crates/rgpui-cli   # 安装到 ~/.cargo/bin
# 或只构建不安装：
cargo build -p rgpui-cli                # 产物 target/debug/rgpui(.exe)
```

> 预编译二进制随 GitHub Release 的 `v<版本>` tag 发布，资产命名为
> `rgpui-cli-<target>.tar.gz`（Windows 为 `.zip`），解压后顶层目录为 `rgpui-cli-<target>/`，
> 内含 `rgpui` 与 `rgpui-linker`；`cargo binstall rgpui-cli` 按此默认约定查找。

安装后直接执行 `rgpui <子命令>`（以及 `rgpui --help`、`rgpui <平台> --help`）。

> **关于 `cargo rgpui`**：仓库早期文档与部分提示语写作 `cargo rgpui ...`。Cargo 子命令约定要求可执行文件名为
> `cargo-rgpui`，而本 crate 安装的是 `rgpui` 与 `rgpui-linker`，所以 `cargo rgpui` 默认不可用；
> 请直接执行 `rgpui ...`。如果团队习惯 `cargo rgpui`，可自行在 PATH 放一个转发到 `rgpui` 的 `cargo-rgpui` 脚本。

## 1. 命令总览

命令树由平台注册表动态生成（`crates/rgpui-cli/src/cli.rs`）：

```text
rgpui                                无参数（交互终端）= 进入 TUI 控制台
├── tui                              显式进入同一个交互控制台（需要交互终端）
├── doctor [PLATFORM]                检查全部或指定平台环境
├── doctor plugin [路径] [--strict]   校验组件平台声明（schema=1 门禁，见 §3.1）
├── new <name> [--platform P]        生成新项目骨架（按平台裁剪：android 含 android/，其它只 Rust 工程）
├── config show | init               查看生效配置 / 生成默认 rgpui.toml
├── dev <子命令>                     桌面热更新与底层诊断（见 §5）
├── assets <子命令>                  资产工具：pack / pak / preview / subset（见 §2）
├── scene [选项] [--] [参数...]       无头场景自检入口（转发给应用的 scene bin）
└── <platform>                       android | ios | windows | linux | macos | web | term
    ├── doctor                       检查该平台环境（省略子命令时默认执行 doctor）
    ├── build [通用参数]             构建
    ├── run [通用参数]               构建并运行
    ├── android 额外提供 dev / install / init / sync
    ├── web 走 trunk，产物在 dist/；run 先 build 再 trunk serve
    └── term 额外提供 examples / example / mode，run 支持终端渲染输出开关
```

> 命名说明：`rgpui tui` 无子命令时进入交互控制台；`rgpui tui dev/run/build` 操作终端渲染后端。
> `rgpui term ...` 继续作为兼容入口，适合显式使用平台命令的脚本。

`build` / `run` 的通用参数：

| 参数 | 含义 |
|------|------|
| `--release` | release 模式（桌面透传 `cargo build --release`；Android 走 `assembleRelease`；Web 透传 `trunk build --release`） |
| `--profile <NAME>` | 任意 Cargo profile 名（桌面 / TUI 透传 `cargo --profile`；Android 透传 `cargo ndk --profile`；Web 透传 `trunk build --cargo-profile`）。优先于 `--release` 与 Android 配置的 profile |
| `--target <T>` | 桌面为目标 triple；Android 解释为 ABI（覆盖 `rgpui.toml` 的 `android.abis`） |
| `--bin <BIN>` | 指定二进制名（桌面多 bin 时用；Android 当前忽略） |
| `--no-strip` | Android 跳过 `llvm-strip`；其它平台忽略 |
| `--package <PKG>` / `--example <NAME>` | 仅 `term`：转发给 `cargo`，用于工作区多包与 `rgpui-tui` 示例 |
| `--no-default-features` | 转发 `cargo --no-default-features`；纯 TUI 构建用它裁掉 GUI 默认特性 |

## 2. 快速上手

### 资产工具（`rgpui assets`）

与 `rgpui_render::asset` / `text::subset` 共用同一套解析与校验规则，可在构建期把资源整理成确定性包：

```bash
rgpui assets pack --out dist --name ui --padding 1 assets/sprites   # PNG → 图集 + JSON 清单
rgpui assets subset --out dist/ui.ttf --text-file ui-copy.txt assets/fonts/ui.ttf
rgpui assets zip --root assets --out dist/assets.zip assets/demo assets/ui  # 确定性标准 ZIP
rgpui assets zip --list dist/assets.zip                            # 列出并逐项 CRC-32 校验
rgpui assets zip --extract dist/unpacked dist/assets.zip           # 安全解包（拒绝路径逃逸）
rgpui assets pak --root assets --out dist/assets.pak assets/demo assets/ui
rgpui assets pak --out dist/assets.pak dist/assets.zip              # ZIP → RGPK
rgpui assets zip --out dist/assets.zip dist/assets.pak             # RGPK → ZIP
rgpui assets pak --list dist/assets.pak                            # 列出并逐项校验
rgpui assets preview assets/demo dist/assets.zip dist/assets.pak   # 内容嗅探与摘要
rgpui assets preview assets/hero.ktx2                            # KTX2 纹理格式与尺寸摘要
rgpui assets ktx2 --format bc3 --mipmaps --zstd --out dist/hero.ktx2 assets/hero.png
rgpui assets ktx2 --format etc2-rgba8 --out dist/hero_mobile.ktx2 dist/hero.ktx2 # KTX2 格式间转码
rgpui assets ktx2 --list dist/hero.ktx2                          # 检视容器与各级 mip 字节数
rgpui assets ktx2 --extract dist/unpacked --mip 0 dist/hero.ktx2 # 解出指定 mip 为 PNG
```

`assets ktx2` 把 PNG 等位图编码为确定性 KTX2（`--format` 覆盖全部 LDR 格式：r8 / r8g8 / rgb8 / bgr8 / rgba8 / bgra8 /
bc1-rgb / bc1-rgba / bc2 / bc3 / bc4 / bc5 / etc2-rgb / etc2-rgb-a1 /
etc2-rgba8 / eac-r11 / eac-r11g11 / bc7 / bc6h-uf16 / bc6h-sf16 / astc-4x4-hdr / astc-5x4-hdr / astc-5x5-hdr / astc-6x5-hdr / astc-6x6-hdr / astc-8x5-hdr / astc-8x6-hdr / astc-8x8-hdr / astc-10x5-hdr / astc-10x6-hdr / astc-10x8-hdr / astc-10x10-hdr / astc-12x10-hdr / astc-12x12-hdr / astc-4x4 / astc-5x4 / astc-5x5 / astc-6x5 / astc-6x6 / astc-8x5 / astc-8x6 / astc-8x8 / astc-10x5 / astc-10x6 / astc-10x8 / astc-10x10 / astc-12x10 / astc-12x12，未压缩/BC1/BC2/BC3/BC7/ETC2/ASTC 支持 `-srgb` 变体，默认 rgba8），
输入为 `.ktx2` 或显式 `--transcode` 时先把已有 KTX2 解码为 RGBA8 再重编码，实现格式间转码；
`--mipmaps` 生成完整盒式 mip 链，`--zlib` / `--zstd` 二选一做超压缩，写出前用 `Ktx2Reader` 自检；
`--list` 与 `--extract` 进入检视模式，后者把指定 `--mip` 级解码为 RGBA8 PNG。

`assets subset` 仅支持 TrueType `glyf` 轮廓（含 TTC `--face`），可按 `--chars` 与 `--text-file` 合并字符集，
递归保留复合字形组件、重建 cmap（format 4 + 12）与整包校验和；`--keep-ascii` 额外保留可打印 ASCII，
`--no-hinting` 丢弃 `fpgm` / `prep` / `cvt ` 进一步缩小体积，缺字计入输出的「缺失字符」统计。

`assets zip` 与 `assets pak` 共用文件/目录/ZIP/RGPK 收集逻辑，写出固定 DOS 时间戳的确定性 ZIP：
`--store` 关闭 Deflate（默认级别 6，可用 `--level 0..=9` 调整）、`--comment` 写 UTF-8 归档注释、
`--zip64` 强制写 Zip64 扩展与 EOCD；`--root` 统一按相对目录命名，归档输入不能与 `--root` 同用；
`--list` 与 `--extract` 互斥，解包按 `AssetKey::validate` 与逐段检查拒绝绝对路径与 `..` 逃逸。

### 交互控制台（`rgpui` 无参数 / `rgpui tui`）

直接运行不带参数的 `rgpui`（或 `rgpui tui`）进入全屏控制台。控制台是跑在 `rgpui-tui` 上的普通 rgpui 应用，
只做两件事：把内核事件画出来，把按键/鼠标点击转成指令；业务逻辑都在后台线程的内核里。

- **首页：先选平台，再开发**。顶部「目标平台」一行四个标签：`Android`（设备 / 模拟器）、`桌面`（当前开发机 OS）、
  `Web`（浏览器 / WASM）、`TUI`（终端渲染后端）。`←` / `→` 或鼠标点击切换平台（切换后选中项归零），
  `↑↓` / `j k` / 滚轮在动作间选择，`Enter` 执行，`q` / `Esc` 退出；
  鼠标点击动作项直接执行，底栏的「q 退出」也可点击退出（与键盘 `q` 等价）。
  - Android 平台动作：热更新开发 / 普通运行（构建、安装、启动并查看日志）/ 构建 APK / Android 工程维护 / Android 环境与设备；
  - 桌面平台动作：热更新开发（dev serve）/ 运行桌面程序（cargo run）/ 构建可执行文件（cargo build）。
    项目未开启 `[features] hot-reload`（未转发给 `rgpui/hot-reload`）时，选择「热更新开发」会询问是否自动配置热更新
    （`y`/`Enter` 确认写入 `Cargo.toml` 的 feature 转发与常见模板入口的 `rgpui::hot_reload::connect()`；
    `n`/`Esc` 取消并留在首页，可改用 `cargo run`），不自动降级也不报 cargo 原生 feature 错误。
    桌面热更新跑的是**当前 OS**，补丁链路 Windows 走 MSVC thin dll、Linux 走 ELF .so，其它平台给出提示（不假装有支持）；
  - Web 平台动作：构建 WASM（trunk build）/ 本地预览（trunk serve，返回首页时自动停掉）；
  - TUI 平台动作：构建 TUI 应用（产物隔离到 `target/tui`）；要运行交互式 TUI 应用，先退出控制台再从 shell 执行 `rgpui tui run`，让应用直接接管终端；
  - 四个平台共有的通用动作：场景自检（scene）/ 环境检查（doctor）/ 配置 / 新建项目 / 退出控制台。
  - **新建项目按平台裁剪骨架**：Android 生成完整 `android/` 工程（Gradle / Manifest / Java 胶水 / trunk 入口），
    桌面 / TUI 只生成 Rust 工程（`Cargo.toml` / `src` / `rgpui.toml`），Web 额外生成 `index.html` + `trunk.toml`。
    命令行对应 `rgpui new <name> --platform <android|desktop|web|tui>`（默认 android）；TUI 向导按当前选中平台生成。
    在 workspace 根目录新建时，新项目**自动登记到根 `Cargo.toml` 的 `members`**，且清单不声明独立 `[workspace]`
    （避免嵌套 workspace 报错），生成后立即可被 `cargo metadata` 发现；在普通目录新建仍是独立工程。
    首页在「已进入具体目标 crate」时隐藏「新建项目」入口——该入口只在 workspace 根 / 非项目目录这类尚未进入某个目标的场景出现。
- **启动即检测工程上下文**：首页「当前项目」卡显示三类状态——`Cargo 项目`（当前目录有 `Cargo.toml`）、
  `Workspace 子目录`（祖先目录有声明 `[workspace]` 的 `Cargo.toml`）、`非项目目录`，
  卡上同时显示**当前目录的完整路径**。
  非项目目录下热更新 / 构建 / 工程维护 / 场景自检这些依赖工程的动作**不显示**，只保留环境检查 / 配置 / 新建项目 / 退出，
  并给出「未找到 Cargo.toml / workspace，先新建项目或 cd 到项目根目录」的引导——不会摆出点了必然失败的入口。
  切到 workspace 子目录再启动即可正常使用全部动作。终端太矮时动作列表随选中项滚动并提示上下剩余项数。
  首页垂直节奏按文本模式默认字符格（10×20px）的整数倍排版，选中态用整行背景高亮 + 加粗标题表示，
  不画像素边框——文本模式一格只能放一个字符，像素边框线会随元素所在字符行相位时有时无。
  日志行高与标题栏 / 底栏一样跟随当前字符格高度（`line_h() = cell_h`，默认 20px）；早先固定 18px 的行高与字符格差 2px，
  逐行累积后鼠标命中与屏幕文字错开，表现为「点一行却选中另一行 / 文字错乱」。若终端字符格不是默认 10×20，
  用 `rgpui term --cell WxH`（或 `RGPUI_TUI_CELL=WxH`）显式指定，布局与命中会随之对齐。
  标题栏与底栏各占 1 个字符行、都不描边；版本号是右上角普通小字，项目概览卡无边框、三行文本各占一个字符行。
- **workspace 多目标**：启动时用 `cargo metadata --offline --no-deps` 枚举 workspace 里的成员。
  当发现 2 个以上 workspace 成员 crate（含只有 lib 的成员）时，首页通用动作区会多出「选择目标 crate」。
  进入该面板列出工作区根目录 + **全部 workspace 成员**（不按当前平台预先过滤，外部依赖仍排除），
  当前平台可直接运行的成员排前面，其余成员标注「当前平台不可直接运行」；Android 平台下尚未含
  `android/` 工程的成员同样列出并提示「未含 Android 工程（可进工程维护添加）」，便于先选中该 crate
  再进「工程维护」补 Android 工程。每项标注包名与平台能力。
  `↑↓` / `j k` 选择、`Enter` 确认后，控制台把**工作目录切到该 crate**，首页提示「当前目标：xxx」；
  此后热更新 / 构建 / 工程维护等动作全部作用于这个 crate（内核读当前目录的 `Cargo.toml`）。
  **未选定具体 crate 时**（还在 workspace 根，virtual manifest 不能构建），首页不显示热更新 / 构建 / 工程维护这些依赖具体目标的动作，
  并把「选择目标 crate」置顶作引导，底栏常驻提示「先选目标 crate 再热更新 / 构建」；即使自动化路径绕过界面，
  内核入口也会拦下并给出同样提示。选「工作区根目录」可切回启动目录。单 crate 项目与非 workspace 目录不显示该动作，行为与以前一致。
- **目标应用指标**：进入热更新面板、应用连上后，底栏左侧显示**被开发应用**的
  `目标 CPU x.x% · 内存 xxMB · 绘制 x.xms`（内存超 1024MB 换算 GB；首次采样 CPU 显示 `—`）。
  这是**目标应用**的 CPU / 内存，不是控制台自己——首页等没有目标应用的面板不显示任何指标。
  `F2` 全局切换，`RGPUI_TUI_PERF=0|off|false|no` 让默认隐藏。首页底栏的 `F2 指标:开/关` 实时显示开关状态，
  按 `F2` 还会给出一行「运行指标已开启 / 已关闭」的提示——即使没有目标应用，按键也有可见反馈。
  - 桌面目标：内核把连接上的 PID 经 `DevEvent::TargetProcess` 发给 TUI，采样线程用框架
    `ProcessStats::for_pid(pid)` 按 1Hz 读本机进程（`GetProcessTimes` + `GetProcessMemoryInfo` / `/proc/<pid>`）；显示 CPU / 内存。
  - Android 目标：PID 是设备侧进程，采样线程走 `adb shell cat /proc/<pid>/stat|statm`，复用框架解析函数。
    **Android 不显示 CPU 百分比**：设备侧 app 空闲时 utime 增量恒为 0，长期显示 0.0% 没有意义，只显示内存与绘制耗时。
  - 绘制耗时是控制台 UI 自身的 `Window::frame_stats().avg_ms`（CPU 侧布局 + 场景构建，不含终端光栅化）。
  采样在后台线程，adb 调用不阻塞界面；目标 PID 变化（应用重启）会重建采样器。详见
  `skills/rgpui/references/fps-hud.md`。
- **热更新面板**（Android / 桌面共用）：状态条（阶段 + 设备连接摘要）、可滚动日志区（`↑↓` / `PgUp PgDn` / `g G` / 滚轮）、
  底部按键与按钮：
  - `r`（或点击按钮）：立刻重编译并热更新（不等保存）；
  - `shift+r`：重启应用，**两段确认**——首次按下只提示「再按一次确认」，其它任意键取消，再次按下才真正重启；
    避免与 `r` 只差一个 Shift 的误触丢掉应用状态；
  - `c` / `Ctrl+C`（或点击「复制所选」）：把鼠标选中的日志复制到剪贴板。`Ctrl+C` **一律当作复制，不终止程序**
    （退出只走 `q` / `x` / 首页 Quit）；复制后右上角弹出一次性 toast 确认（对标 opencode 的 Copied 提示），
    日志区不再重复打印「已复制」提示。
    日志区支持**字符格级选择**：按住鼠标左键在字符上拖动框选（松开后单纯移动鼠标不会再扩展选区），
    `Shift`+点击扩展选区，选中字符铺底色；按 Unicode 字素簇裁剪，中文 / emoji 占 2 格，组合字符占 0 格，
    不会截在 UTF-8 半字节上。选区底色用行内绝对定位块（`left = 文本起点 + 前面字符格总宽 × cell_w`，
    `width = 选中字符格数 × cell_w`，`height = line_h()`），严格贴合选中字符格，不会像 `StyledText` 高亮矩形那样
    溢出约 1px 被 TUI 网格取整到相邻行、造成「只点一格却整行/多行全蓝」的假象。
    字符级选择与复制在**热更新 / 构建任务 / Android 工程维护 / 场景自检**等所有带日志区面板通用；
    切换面板或重跑任务时清空选区。
    实现上整行用单个文本元素渲染；所有布局偏移都对齐到字符格整数倍（日志列表左右内边距 1 格、
    级别图标 1 格、图标与文本间距 1 格，文本起点 = 窗口 x 3 格 = 30px @10px 格；任务/维护/场景日志区
    顶部也不再加半格内边距），否则 TUI 文本层按 `x / cell_w` 向下取整落字、Quad 背景按
    `cell_range` **向外取整**，旧版 26px（2.6 格）起点会让字形落在第 2 格而高亮横跨 2 格，
    表现为选中错位/多染一格；务必保持布局落在字符格边界上。鼠标 `position` 是**窗口坐标**，
    先扣掉这 3 格再按 `cell_w` 与字素簇宽度换算成字符下标。
    早期逐字符拆元素的做法在文本模式下会因字形宽度与字符格不等而错位，已废弃。
    首页「当前项目」路径（项目名称）同样支持字符级拖选、`Shift` 扩选与右键菜单，`c` / `Ctrl+C`
    复制为 `已复制当前项目路径：<路径>` toast（选中内容即路径字符，可按需截取路径的一部分）。
  - **右键菜单**（或 `m` 键）：在日志行右键弹出菜单，提供「复制所选 / 复制此行 / 全选日志 / 复制全部」；
    菜单用深底亮边框 + 标题行，压得住底下的蓝色选中高亮；文本模式下上层不透明背景会屏蔽绘制序更早的
    下层字形（`rgpui-tui` 字符层按图元绘制序丢弃被遮挡的整格文字），菜单内部不会透出底层日志文字；
    可用鼠标点击或 `↑↓` + `Enter` 操作，`Esc` 关闭，每次复制都在右上角给 toast 反馈。
  - `q` / `Esc`：**返回**首页但**保留会话在后台**（内核继续跑、端口保留），再次进入同平台直接恢复、不重新编译；
  - `x`：**退出**并真正结束会话——发 Quit 让内核退出、`devserver` 释放监听端口（解决 `q` 返回再进入报「端口被占用」）；
    切换平台进入时也会先结束挂起的旧会话。
  - 桌面热更新内核就是 `rgpui dev serve`（Windows 走 MSVC 垫片 + thin 补丁，Linux 走 `cargo build --lib` + ELF `.so` 补丁），
    仅支持 Windows / Linux，其它平台给出提示；`x` 退出时结束本 CLI 启动的应用进程。
    前置条件是工程在 `Cargo.toml` 声明 `[features] hot-reload = ["rgpui/hot-reload"]` 并在入口调用
    `rgpui::hot_reload::connect()`；TUI 入口可确认自动配置，行式 `rgpui dev serve` 未开启时胖构建前置校验直接给出可读诊断
    （含开启方法与 `cargo run` 替代方案），不再抛 cargo 的 feature 错误。
- **构建 Android APK（一次性任务面板）**：后台线程跑与 `rgpui android build` 相同的内核（默认 Debug 档），
  日志区实时回显构建步骤与子进程输出（含 `BUILD SUCCESSFUL` / `构建成功！APK` 等），日志行支持字符级框选与
  `c`/`Ctrl+C`/右键菜单复制；状态条显示 `运行中 / 成功 / 失败`。`r` 重新构建（清空旧日志重跑），
  `t` 切换 Debug / Release 档位并重新开始构建（运行中不可切换，只提示），`q` / `Esc` 返回首页。
  任务面板按 `q` / `Esc` 返回首页并让长驻任务继续运行；首页显示任务名称，按 `b` 恢复日志面板，按 `x` 停止长驻任务并返回首页。
  构建等短任务完成前不能开启新的热更新 / 构建会话。任务面板底栏按钮与快捷键一一对应，不重复显示操作提示。
- **Android 工程维护面板**：把四个常用维护动作放进同一屏，`↑↓` / `j k` 或点击高亮动作，
  `Enter`（或点击动作行 / 「运行选中」按钮）在后台线程执行并把日志逐行回显到日志区，状态条显示
  `待运行 / 运行中 / 成功 / 失败`；日志行同样支持字符级框选与 `c`/`Ctrl+C`/右键菜单复制；
  `r` 重跑最近一次动作（清空旧日志，运行中拒绝并提示），`q` / `Esc` 返回首页。
  四个动作与 CLI 内核一一对应：`sync`（同步框架胶水与资源并检查 Manifest/Gradle，对应 `rgpui android sync`）、
  `init`（给已有 Rust 项目补齐 `android/`，目录已存在会拒绝，对应 `rgpui android init`）、
  `install`（安装已构建的 debug APK，对应 `rgpui android install`；Release 包用 CLI `--release`）、
  `keystore`（生成 release 签名证书并写入 `keystore.properties`，对应 `rgpui android keystore`；自动口令显示在日志区，
  两个产物已被 `.gitignore` 忽略）。日志滚动用 `PgUp PgDn` / `g G` / 滚轮（方向键留给动作选择）。
- **场景自检（scene）面板**：顶部参数输入卡（默认 `--list`，对应 `rgpui scene` 之后的部分；
  空格分隔、含空格用单/双引号包住、反斜杠原样保留）处于输入态时，键入字符 / `Backspace` 修改，
  `Enter` 在后台线程跑与 `rgpui scene` 相同的内核（子进程 stdout/stderr 逐行进入日志区，`--help` 帮助也按行回显），
  `Esc` 返回首页。运行或结束后 `e` 回到输入态改参数、`r` 用上次参数重跑（清空旧日志，运行中拒绝并提示）、
  `q` / `Esc` 返回；日志行同样支持字符级框选与 `c`/`Ctrl+C`/右键菜单复制；日志区滚动同任务面板（`↑↓` / `j k` / `PgUp PgDn` / `g G` / 滚轮），
  顶部状态条显示 `编辑参数 / 运行中 / 成功 / 失败`，子进程非零退出码以失败结束并显示在日志区。
- **配置屏**：展示当前目录生效的配置项（与 `rgpui config show` 同源，含 `已加载` 来源与优先级说明），
  顶部状态条区分「已读取 rgpui.toml」与「使用默认配置」；`i`（或点击按钮）生成默认 `rgpui.toml`
  （已存在则拒绝覆盖并在底栏提示），`r` 重新读取，`q` / `Esc` 返回；`↑↓` / `j k` / `PgUp PgDn` / `g G` / 滚轮滚动。
- **环境检查（doctor）面板**：后台线程按平台跑全部环境检查，列表按 `━━ 平台 ━━` 分组，
  通过项显示 `✓`，未通过项显示 `✗` 并附一行 `→ 修复：...`；顶部状态条显示进度/汇总，
  下方还有内容时提示剩余行数。`↑↓` / `j k` / `PgUp PgDn` / `g G` / 滚轮滚动，
  `r`（或点击按钮）重新检查，`q` / `Esc` 返回首页（后台检查随接收端丢弃自行停止）。
  检查不依赖当前目录是否有项目，首页直接可用。
- **Android 环境 / 设备面板**：Android 平台首页的「Android 环境 / 设备」动作进入 Android 专项检查
  （复用 doctor 内核，只跑 Android 平台），逐项显示 SDK（`ANDROID_HOME` / `ANDROID_SDK_ROOT`）、NDK、
  Rust target、`cargo-ndk`、`llvm-strip`、设备连接（`adb devices`）状态，未通过项附修复命令。
  面板标题为「Android 环境（SDK / NDK / 设备）」，`c`（或「快捷配置SDK」按钮）在常见位置探测 SDK
  （含 `platform-tools/adb` 的目录），未设置 `ANDROID_HOME` 时自动设置到当前进程（子进程继承），
  已设置但不生效时提示手动修正；`r` 重检、`q` 返回。与全平台 doctor 面板共用界面，重检范围按面板类型保持。
- **新建项目向导**：在输入框里键入项目名（只收字母/数字/`-`/`_`，大写自动转小写；
  Backspace 删除，Enter 创建，Esc 取消），后台线程调用与 `rgpui new` 相同的内核生成
  `Cargo.toml` + `src/` + `android/` 并逐行回显创建日志与防错校验结果；创建中忽略按键，
  结束后 Enter / q / Esc 返回首页（成功时首页底部提示 `cd <name>` 后的下一步）。
- **非终端行为**：无参数且 stdin/stdout 不是 TTY 时打印帮助；`rgpui tui` 显式调用且非终端时直接报错。
- **优雅退出**：`Ctrl+C`（SIGINT）与 SIGTERM 不会让进程被信号粗暴终止（终端留下 `0xffffffff` 退出码）；
  signal handler 只置原子标志，TUI 定时循环检测到后走正常 `app.quit()`，退出码为 0。面板内仍用 `q` / `Esc` 返回。
- **自动化钩子**：`RGPUI_TUI_AUTO_QUIT_MS=<ms>` 定时退出；`RGPUI_TUI_ALLOW_NON_TTY=1` 允许非 TTY 下
  跑出帧（跳过 raw mode，输出重定向即可验收）；`RGPUI_TUI_AUTO_DEV=1` 启动即进入热更新面板；
  `RGPUI_TUI_AUTO_BUILD=1` 启动即进入构建任务面板；`RGPUI_TUI_AUTO_ANDROID_TOOLS=1` 启动即进入 Android 工程维护面板；
  `RGPUI_TUI_AUTO_SCENE[=<参数>]` 启动即进入场景自检面板
  并按给定参数（空或 `1` 用默认 `--list`）立即运行；`RGPUI_TUI_AUTO_DOCTOR=1` 启动即进入 doctor 检查面板；
  `RGPUI_TUI_AUTO_CONFIG=1` 启动即进入配置屏；`RGPUI_TUI_AUTO_NEW=<name>` 启动即自动
  以 `<name>` 走新建项目流程（在空目录里跑可验收生成的项目骨架）；
  `RGPUI_TUI_PERF=0|off|false|no` 让运行指标状态栏默认隐藏（`F2` 仍可重新打开）；
  `RGPUI_TUI_AUTO_KEYS="<脚本>"` 在启动后按脚本顺序通过窗口派发注入真实按键 / 滚轮
  （空白分隔：单字符或 `f2` / `up` / `down` / `left` / `right` / `enter` / `escape` / `space` / `tab` /
  `backspace` / `home` / `end` / `pageup` / `pagedown`（`esc` / `pgup` / `pgdn` 为别名）、
  `wait:<ms>`、`type:<文本>`、`wheel-up` / `wheel-down`、`click:<x>,<y>`、`drag:<x1>,<y1>,<x2>,<y2>`、`key:<组合键>`），
  与上面的 `AUTO_*` 配合可自动走完「首页 → 面板 → 按键 / 鼠标 → 返回」。
  仓库脚本 `python scripts/tui-smoke.py` 用它在临时目录跑 28 个端到端场景
  （首页翻页退出、平台切换、首页不显示自身指标 + 环境变量隐藏、场景自检输入与滚动、
  配置屏生成/拒绝覆盖、Android 工程维护、新建项目、doctor、热更新失败态、日志/首页路径鼠标拖选复制）。

### 桌面平台（Windows / Linux / macOS）

```bash
rgpui doctor windows                # 或 rgpui windows doctor / rgpui windows
cd examples/hello
rgpui windows build --profile dev --bin hello
rgpui windows run --profile release --bin hello
rgpui windows run --bin hello       # cargo build 后直接执行产物，阻塞到应用退出
```

`windows` / `linux` / `macos` 的 `build` 就是本机原生 `cargo build`（可带 `--release` 或 `--profile <NAME>` / `--bin` / `--target`）；
`run` 先构建，再用 `cargo metadata` 解析 bin 名并执行 `target/<profile>/<bin>`（尊重 `CARGO_TARGET_DIR`），
不会把额外参数透传给应用。

### Android

```bash
rgpui doctor android                # 检查 JDK/SDK/NDK/target/cargo-ndk/llvm-strip/设备
rgpui new my_app --package-prefix com.example.
cd my_app
rgpui android build                 # cargo ndk → llvm-strip → gradlew assembleDebug
rgpui android install               # 安装已构建的 APK（adb install -r -d）
rgpui android run                   # build + install + force-stop + am start + logcat
rgpui android dev                   # 真机热更新下发（见 §5）
```

**冷启动页可选（默认开启）**：`RgpuiTheme` 的 `windowBackground` 铺 `@color/splash_background`
（覆盖系统建窗到首帧之间的空隙、避免黑屏，无额外等待），Android 12+ 的 `values-v31/styles.xml`
同步系统启动画面底色；图标/名称/加载动画的 `RgpuiSplash` PopupWindow 只在首帧 present 前显示，
首帧就绪即淡出，没有强制最短停留。底色可经 `rgpui_android::set_splash_background(0xRRGGBB)`
随应用主题持久化更新（未调用时用 `@color/splash_background`）。关闭它（例如改用应用自绘启动页）：

```bash
# 方式一：写进项目配置，之后所有 init/sync 都生效
#   rgpui.toml  →  [android]  →  splash = false
# 方式二：单次命令行覆盖（init/sync 均支持）
rgpui android sync --no-splash
rgpui android init --no-splash
```

关闭后 `RgpuiSplash.show()` 变成空操作、首帧直接呈现；`config show` 的 `android.splash`
可确认当前值。已有工程用 `rgpui android sync` 同步胶水与启动页资源并检查主题；加
`--fix-manifest` 可把旧的 application 主题自动切到 `@style/RgpuiTheme`。`android init --force`
也会补齐这些框架管理资源。

**已有代码项目接入**：在含 `[package]` 的目录运行（多 crate workspace 进应用 crate；单 crate 项目
即使根同时声明 `[workspace]` 也直接在根目录），`android init` 会体检 Rust 侧
是否具备 `[lib] cdylib`、Android 目标依赖与 `android_main` 入口并给出缺失清单：
`--fix-cargo` 会保守追加缺失的 `[lib]` 与 Android 目标依赖（不覆盖已有内容）；`android_main`
需按 docs/mobile/android-guide.md §10 的示例手工接入。`rgpui new` 生成的工程已含入口，无需此步。

### Web / WASM

```bash
rgpui web doctor                    # wasm target / trunk / index.html / lib-bin 同名检查
rgpui web build --release           # trunk build --release，产物在 dist/
rgpui web build --profile size      # 任意自定义 Cargo profile（trunk --cargo-profile）
rgpui web run                       # 先 build，再 trunk serve 本地预览
```

`rgpui new` 生成的项目已自带 `index.html` / `trunk.toml` 与 wasm 入口，可直接跑上面的命令。
已有工程根目录需有 `index.html` 且包含 `<link data-trunk rel="rust" ... />`；构建由 trunk 驱动，
CLI 不直接调 `cargo build`。若 `[package].name` 与 `[lib].name`（或 bin 名）相同，trunk 会报
`found more than one target artifact`；`rgpui web doctor` 会提前提示，把 `[lib].name` 改成
`<包名>_lib` 即可（`rgpui new` 生成的工程默认已这样命名）。桌面入口按 `[lib].name` 引用 crate，
不能写带连字符的 package 名。

### 终端（TUI）后端

```bash
rgpui tui doctor                    # 检查终端 TTY、TERM、输出模式、字符格与字体
rgpui tui mode                      # 只打印探测到的输出模式与原因
rgpui tui examples                  # 列出 rgpui-tui 自带的 11 个示例
rgpui tui example showcase --mode hybrid --cell 10x20 --auto-quit-ms 1200
rgpui tui dev --bin my_tui_app      # TUI 后端热更新开发（默认 dev profile）
rgpui tui run --package rgpui-tui --example hello
```

`tui dev` 启动 TUI 后端的热更新开发服务；CLI 会确保项目启用 `tui` 与 `hot-reload` feature，并尝试在常见应用入口接入 `connect()`。`tui run` 是不启动热更新服务的普通运行命令，应从 shell 直接运行，不能嵌在控制台任务面板里。
如果当前 crate 声明了 `tui` Cargo feature，CLI 会自动加上 `--no-default-features --features tui`，避免默认 GUI feature 把应用编译成桌面版。
`tui build` 直接转发给 `cargo build`。兼容命令 `term` 不是交叉编译目标：`build` / `run` 直接转发给 `cargo`，`run` 额外注入 `RGPUI_BACKEND=tui`
以及 `--mode` / `--cell` / `--alternate` / `--font` / `--auto-quit-ms` 对应的 `RGPUI_TUI_*` 环境变量。
CLI 在当前 crate 声明 `tui` feature 时会自动禁用默认 GUI features 并启用该 feature；应用本身需选择 `tui_application()` / `tui_platform()`（或像
`platform_switch` 那样读取 `RGPUI_BACKEND`）；CLI 不会把普通 GUI 应用自动变成 TUI 应用。

### 无头自检与热更新

```bash
rgpui scene --list                  # 转发给仓库自带 rgpui-tooling / scene_tool_demo
rgpui scene --scene hello --snap out.png --tree out.json
rgpui dev serve --bin hello         # 桌面热更新：构建、起服务、起应用、盯源码、编补丁、下发
rgpui dev watch --src src           # 只盯目录并打印「能补丁 / 需重建」判定
```

## 3. 顶层命令

### 3.1 `doctor` — 环境体检

```bash
rgpui doctor                        # 汇总检查全部平台
rgpui doctor android                # 只检查一个平台
rgpui android doctor                # 等价写法
```

逐项打印 `✅ / ❌`、探测结果与修复建议。各平台检查项：

| 平台 | 检查项 |
|------|--------|
| `android` | JDK 17+、Android SDK（`ANDROID_HOME`/`ANDROID_SDK_ROOT`，含 platform-tools、`platforms/android-34`、`build-tools 34.0.0/34`）、NDK（`ANDROID_NDK_HOME` 或 SDK 下最新 `ndk/`）、Rust target `aarch64-linux-android`、`cargo-ndk`、NDK 的 `llvm-strip`、设备连接（`adb devices`） |
| `windows` | Rust target `x86_64-pc-windows-msvc`、`link.exe`、Windows SDK |
| `linux` | Rust target `x86_64-unknown-linux-gnu`、`cc`、`pkg-config`、系统库 `fontconfig`、`xkbcommon` |
| `macos` | Rust target `aarch64-apple-darwin`、Xcode Command Line Tools、`clang` |
| `ios` | Rust target `aarch64-apple-ios`、`xcodebuild`（仅检查，构建/运行未接入） |
| `web` | Rust target `wasm32-unknown-unknown`、`trunk`、`index.html` 的 `data-trunk rel="rust"` 声明、`[lib].name` 与 bin 名冲突检测 |
| `term` | stdout 是否为交互式 TTY、`TERM` / `TERM_PROGRAM` / `WT_SESSION`、按 `RGPUI_TUI_MODE` 与终端环境探测的输出模式、`RGPUI_TUI_CELL` 格式、`RGPUI_TUI_FONT` 文件是否存在 |

注意：

- 探测命令有 5–10 秒超时，卡住的工具按「未检测到」处理，避免 doctor 挂死。
- **doctor 即使有失败项也返回退出码 0**（只打印红色汇总）；脚本/CI 需要解析输出或直接跑后续构建来判断。`doctor plugin --strict` 例外，失败时返回非零。
- 桌面平台的 target 检查写死了常见主机 triple（`x86_64-*` / `aarch64-apple-darwin`），
  在 ARM Linux 或 Intel Mac 上可能误报，可按实际环境判断。

#### `doctor plugin` — 组件平台声明校验

```bash
rgpui doctor plugin                      # 诊断当前仓库（路径可省略，默认当前目录）
rgpui doctor plugin ../rgpui-video       # 指定组件仓库
rgpui doctor plugin --strict && cargo build   # CI 门禁：有未通过项即返回非零
```

读取组件 `Cargo.toml` 的 `[package.metadata.rgpui]`（schema=1），校验等级合法、metadata / crate 文档 /
README 三处平台矩阵一致、`full` 必有 evidence 且文件存在、源码有正向 cfg、CI 有 target triple 或 runner 标签；
路径自动向上找 Git 根，兼容单 crate 与 workspace 子成员。默认仅诊断恒返回 0，`--strict` 在有失败项时返回非零。

### 3.2 `new` — 生成项目骨架

```bash
rgpui new my_app                       # 默认 android：完整骨架
rgpui new my_app --platform desktop    # 只生成 Rust 工程
rgpui new my_app --platform web        # Rust 工程 + trunk 入口
rgpui new my_app --platform tui        # 只生成 Rust 工程
rgpui new my_app --package-prefix com.mycompany.
rgpui new my_app --version 1.9.0
```

- `<name>` 只允许小写字母、数字、`_`、`-`；目标目录已存在则拒绝覆盖。
- `--platform` 决定生成哪些骨架（默认 `android`）：
  - `android`：`Cargo.toml` + `src` + `index.html` / `trunk.toml` + 完整 `android/` 宿主 + `rgpui.toml`；
  - `desktop` / `tui`：只生成 `Cargo.toml` + `src` + `rgpui.toml`（不需要 android/ 工程骨架）；
  - `web`：Rust 工程 + `index.html` + `trunk.toml`，不含 android/。
- `--package-prefix` 覆盖 `applicationId` 前缀（默认 `com.example.`）；`--version` 覆盖 rgpui 发布版本号
  （默认与当前 CLI 同版本，从 crates.io 拉取）。
- 所有平台共用 `Cargo.toml`（依赖 crates.io 上的 rgpui 发布版本）、`src/lib.rs`（共享 UI）、
  `src/main.rs`（桌面 / Web 入口）与 `rgpui.toml`（固化本次生效配置）。`[lib].name` 默认为 `<包名>_lib`，
  桌面 / Web 入口按该 crate 名引用，避免 trunk 同名 artifact 冲突。
- 生成后做不变量校验：所有平台检查 `lib_name` 与 bin 名不撞车；Android 额外校验 Manifest 一致、
  `namespace == applicationId`、`minSdk >= 26`、`abiFilters` 含主 ABI、使用 `RgpuiInputActivity` 等；
  校验失败会列出问题并报错。

### 3.3 `config` — 配置管理

```bash
rgpui config init                   # 在当前目录生成带注释的 rgpui.toml（已存在则拒绝覆盖）
rgpui config show                   # 打印合并后的生效值、已加载来源与优先级
```

优先级从高到低：

```text
CLI 参数  >  项目 ./rgpui.toml  >  全局 <config-dir>/rgpui/config.toml  >  内置默认
```

`<config-dir>` 来自 `dirs::config_dir()`：Windows 为 `%APPDATA%`，Linux 为 `$XDG_CONFIG_HOME` 或 `~/.config`，
macOS 为 `~/Library/Application Support`。

配置字段与默认值：

```toml
[project]
version = "1.9.0"               # rgpui 依赖版本（crates.io 发布版，默认与当前 CLI 同版本）
package_prefix = "com.example." # applicationId 前缀
edition = "2024"                # 生成项目的 Rust edition

[android]
abis = ["arm64-v8a"]   # 目标 ABI，第一个为主 ABI（控制 cargo-ndk -t 与 gradle abiFilters）
min_sdk = 26           # gradle minSdk（rgpui-android 要求 >= 26）
compile_sdk = 34       # gradle compileSdk
target_sdk = 34        # gradle targetSdk
platform_api = 31      # cargo-ndk 的 -P 参数
strip = true           # 打包前 llvm-strip --strip-debug
# profile = "size"     # cargo 构建档位名（任意自定义 profile）；CLI --profile 优先

[scene]
# bin_path 优先，填了就直接执行该可执行文件；否则用 cargo run -p <package> --bin <bin>
# bin_path = "target/debug/scene_tool"
package = "rgpui-tooling"
bin = "scene_tool_demo"
```

> 旧版 `rgpui.toml` 里的 `[project].git` / `[project].branch` 已废弃（新项目统一依赖 crates.io 发布版本）：
> 当前 CLI 解析时会忽略这两个字段，建议直接删除；如需固定版本写 `version = "1.9.0"`，不写则默认跟随当前 CLI 版本。

### 3.4 `scene` — 无头场景自检入口

`rgpui scene` 自身不链接 `rgpui` / `rgpui-wgpu` 图形栈，而是把参数转发给**应用自己的场景工具**：

```bash
rgpui scene --list
rgpui scene --scene hello --snap out.png --tree out.json
rgpui scene --package my-app --bin scene_tool -- --scene form --tree out.json
rgpui scene --exe ./target/debug/scene_tool -- --list
```

CLI 自己消费的转发选项：

| 选项 | 含义 |
|------|------|
| `--exe`, `-e <path>` | 直接执行指定可执行文件（优先于 `[scene].bin_path`） |
| `--package`, `-p <pkg>` | cargo 包名（默认取 `[scene].package`，否则 `rgpui-tooling`） |
| `--bin`, `-b <bin>` | cargo bin 名（默认取 `[scene].bin`，否则 `scene_tool_demo`） |
| `--` | 之后的参数全部原样透传（含 `--help`） |
| `--help`, `-h` | 打印转发入口帮助 |

其余参数原样交给场景工具，常见有 `--scene <name>`、`--snap <png>`、`--tree <json>`、
`--script <json>`、`--trace <jsonl>`、`--width/--height`、`--at <seconds>`、`--list`。
子进程的 stdin 被设为 null（避免无头/CI 卡在交互提示），**退出码原样透传**给调用方。
控制台里的「场景自检（scene）」面板走同一执行内核：参数输入后后台运行，子进程输出按行进入日志区，
失败以「场景工具退出码 N」显示在日志区（不终止控制台进程）。

## 4. 平台子命令

### 4.1 桌面：`windows` / `linux` / `macos`

- `doctor`：见 §3.1。
- `build`：`cargo build [--release] [--bin <bin>] [--target <triple>]`，输出在 `target/<profile>/`（或 `CARGO_TARGET_DIR`）。
- `run`：先执行同样的构建，再按 `cargo metadata --no-deps` 找到当前包的 bin（优先与包同名的 bin，否则第一个），
  拼接产物路径并执行。找不到产物时提示用 `--bin` 指定。

### 4.2 Android：`android`

```bash
rgpui android doctor
rgpui android build [--release] [--target <abi>] [--features <feat>] [--no-strip]
rgpui android run   [--release] [--target <abi>] [--features <feat>] [--no-strip]
rgpui android install [--release] [--abi <abi>]
rgpui android init [--force] [--no-splash] [--fix-cargo]
rgpui android sync [--dry-run] [--migrate-package] [--fix-manifest] [--no-splash]
rgpui android keystore [--alias <alias>] [--validity <days>] [--password <pwd>] [--force]
rgpui android dev [选项]
```

- **`build`** 三步：
  1. `cargo ndk -t <主 ABI> -P <platform_api> -o target/android/jniLibs build --lib [--release] -p <crate>`
     （只构建 `--lib`：Android NativeActivity 仅加载 cdylib；已有工程同时有 bin 时，可避开桌面
     `fn main` 与 rgpui-android ASLR 锚点 `main` 的重复符号冲突；旧布局项目仍沿用
     `android/app/src/main/jniLibs`）
  2. `llvm-strip --strip-debug target/android/jniLibs/<abi>/lib<crate>.so`（`strip = false` 或 `--no-strip` 时跳过；失败只告警）
  3. `gradlew -p android assembleDebug`（release 为 `assembleRelease`）

  产物：`target/android/app/outputs/apk/debug/app-debug.apk`（release 为 `.../release/app-release.apk`）；
  旧项目仍为 `android/app/build/outputs/apk/...`，CLI 自动识别两种布局。当前目录需有 `Cargo.toml` 与 `android/`。
  `rgpui new` / `android init` 生成的 `android/build.gradle.kts` 把 Gradle 构建目录统一到仓库根
  `target/android/`，`app/build.gradle.kts` 的 `jniLibs` 也指向 `target/android/jniLibs`，
  `android/gradle.properties` 设 `org.gradle.projectcachedir=../target/android/.gradle`，构建产物全部收进
  `target/`（与 Rust 的 `target/<triple>` 合并管理，`cargo clean` 可一并清理）。

  **依赖下载加速**：`rgpui new` / `android init` 生成的 `android/settings.gradle.kts` 默认把
  阿里云镜像放在 `google()` / `mavenCentral()` 之前（Android Gradle 插件、androidx 等），镜像
  缺失的依赖自动回退官方源；海外网络可在 `android/gradle.properties` 设 `rgpui.cnMirror=false`
  关闭。生成的 `android/gradle.properties` 含 `android.useAndroidX=true`（AGP 8.x 硬性要求，
  缺失会在 `checkDebugAarMetadata` 失败）与 `org.gradle.jvmargs=-Xmx2048m`。已有工程若报
  AndroidX 错误，运行 `rgpui android init --force` 补上该文件。
  Rust 侧首次交叉编译 tree-sitter / rustls / aws-lc 等原生依赖较慢，属一次性成本，后续增量很快。
  debug 构建默认设 `CARGO_PROFILE_DEV_DEBUG=0`（不生成最终会被 strip 的 DWARF），避免
  `target/<triple>/debug/librumark.so` 膨胀到 GB 级并拖慢链接；需要 ndk-gdb 时在
  `rgpui.toml` 设 `[android] debug_symbols = true`。构建前会自动清理 `jniLibs/<abi>` 中
  非目标 `.so`，防止旧布局残留（如 rumark 的 `libprintpdf.so`）被 gradle 打进 APK。

- **`install`**：只安装**已存在**的 APK（`adb install -r -d <apk>`），不会自动构建；APK 不存在时报错提示先
  `rgpui android build`。`--abi` 参数当前不参与安装路径选择（安装的是已构建产物）。
- **`run`**：执行 `build` → `install` → `adb shell am force-stop <package>` →
  `adb shell am start -n <package>/launcher.rgpui.RgpuiInputActivity` → `adb logcat -s <crate 名>`（Ctrl+C 退出）。
  包名优先从 `android/app/build.gradle.kts` 读取 `applicationId`（debug 追加 `applicationIdSuffix`），
  读不到时回退为「`package_prefix` + crate 名」。
- **`keystore`**：调用 JDK 自带 `keytool` 生成 release 签名证书（PKCS12，RSA 2048，默认有效期 9125 天），
  写入 `android/<lib>-release.keystore` 与 `android/keystore.properties`（均已被 `.gitignore` 忽略）。
  `--password` 不传时自动生成 24 位随机口令并打印一次；`--alias` 默认取 lib 名；已存在时拒绝覆盖，
  `--force` 才重建（已发布应用切勿重建）。`android build --release` 未找到 `keystore.properties`
  时会回退 debug 签名并打印警告，正式发布前务必配置证书。
- **`init`**：给已有 Rust 项目补齐 `android/` 目标目录；应用可定制文件（Gradle、Manifest、资源）只在缺失时创建，
  `--force` 才允许在 `android/` 已存在时覆盖框架管理文件。还会体检 Rust 侧 Android 就绪度（`[lib]` cdylib /
  Android 目标依赖 / `android_main`），`--fix-cargo` 保守追加缺失的前两项；`--no-splash` 关闭启动页。
- **`sync`**：把框架胶水 Java（`android/app/src/main/java/launcher/rgpui/Rgpui*.java`）同步到当前 rgpui 版本，
  并检查 Manifest/Gradle；`--dry-run` 只预览，`--migrate-package` 迁移旧胶水包名，`--fix-manifest` 补齐缺失组件。
  同时校验 `app/build.gradle.kts` 中胶水 Java 所需的 AndroidX 依赖（core / fragment / biometric / media），
  缺失时告警并列出应添加的 `implementation(...)`；新项目模板已内置这些依赖。
  **会覆盖胶水 Java 文件**，不要在这些类里写业务逻辑。
  框架管理的资源（`styles.xml`、`rgpui_splash_window.xml`、`res/xml/file_paths.xml`）也会同步覆盖，
  并检查 Manifest 是否声明了 `RgpuiInputActivity`/`RgpuiPathPicker`/`RgpuiPermissionActivity`/
  `RgpuiPickerActivity`/`FileProvider`，以及 `INTERNET` 权限与相机 feature。
- **`dev`**：真机热更新（见 §5.2）。

#### debug / release 包名与体积

**包名**：模板 `app/build.gradle.kts` 的 debug buildType 已设 `applicationIdSuffix = ".debug"`，
所以 debug 包名为 `<applicationId>.debug`、release 为 `<applicationId>`，两者可在同一设备共存，
不会互相覆盖数据。`android install/run --release` 会读 release 包名（不带后缀），
debug 读带后缀的包名；`android dev` 默认按 debug 包名启动，改过包名或用 `--no-spawn` 时可显式 `--app-id`。
一般**无需改包名策略**。

**桌面名称**：模板 manifest 用 `android:label="${appLabel}"`，gradle 的 `defaultConfig`
设为应用本名、debug buildType 覆盖为 `Debug <名称>`。这样同一设备上两个包在桌面/启动器里
一眼可区分（如 `RUKIT` 与 `Debug RUKIT`），无需改包名。老项目可在 manifest 把硬编码 label
换成 placeholder，并在 `app/build.gradle.kts` 的两个 buildType 里各设一个 `manifestPlaceholders["appLabel"]`。

**体积**：APK 体积几乎全由 `lib<crate>.so` 决定（原生渲染 + 全部依赖静态链接）。
debug 的 `.so` 带完整调试符号，release 经优化 + strip 后大幅缩小。实测（rukit-app，arm64-v8a）：

| 模式 | `.so`（strip 后） | APK | `panic` 策略 |
| --- | --- | --- | --- |
| debug | 151 MB | 293 MB | unwind |
| release（abort） | 28 MB | 31 MB | abort |
| release（unwind） | 151 MB | 154 MB | unwind |

**务必用 `panic = "unwind"`（默认），不要为了体积改成 `panic = "abort"`**：
rgpui-android 用 `catch_unwind` 兜底 JNI 层的可恢复 panic（典型：部分 Android 9 设备上
accesskit `Delegate` 加载失败会 `unwrap()` panic）。`panic=abort` 会让 `catch_unwind` 失效，
启动阶段直接 SIGABRT；`unwind` 则命中已有降级分支「已降级为无无障碍」，应用照常运行。
代价是 unwind 表增大 `.so`（本项目实测 +123MB）。若确实需要 abort 的小体积，须先消除
所有 `catch_unwind` 依赖的第三方 panic 源，否则会在真机崩溃。

进一步压缩优先级：

1. **发布一律用 `android build/run/install --release`**（比 debug 小得多，且保留容错）。
2. `.so` 是 uncompressed 存进 APK 以便 mmap 加载，zip 再压缩无效；体积取决于 `.so` 本身。
3. `[profile.release]` 用 `opt-level = "s"` / `lto = "thin"` / `codegen-units = 1` /
   `strip = "symbols"`；`panic` 保持 `unwind`（见上）。
4. 多 ABI 会线性增加体积；`abiFilters` 只保留目标架构（模板默认 arm64-v8a）。
5. `isMinifyEnabled` / `isShrinkResources` 只影响 dex 与资源（几 MB），对 `.so` 无效，收益有限。

> 本机构建 release 若遇 NDK clang 在 thin LTO 下崩溃，用
> `CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16` 覆盖即可出包。

### 4.3 iOS：`ios`

`rgpui ios doctor` 可检查 `aarch64-apple-ios` target 与 `xcodebuild`；`rgpui ios build` / `rgpui ios run`
当前直接报错「尚未接入 CLI」（结构预留，见 `docs/mobile/ios-guide.md`）。

### 4.4 Web/WASM：`web`

```bash
rgpui web doctor
rgpui web build [--release] [--profile <NAME>] [--features <feat>]
rgpui web run   [--release] [--profile <NAME>] [--features <feat>]
```

- **`doctor`**：检查 `wasm32-unknown-unknown` target、`trunk`、`index.html` 中的
  `<link data-trunk rel="rust" ... />`，以及 `[lib].name` 与 bin 名是否相同；同名会让 trunk
  报「found more than one target artifact」，需把 lib 名改成与 bin 不同的名字。
- **`build`**：`trunk build [--release | --cargo-profile <NAME>] [--features <feat>]`，产物在 `dist/`。
  `--profile` 与 `--release` 互斥，前者优先（与 Android / 桌面一致）。
- **`run`**：先执行 `build`，再 `trunk serve` 启动本地预览（阻塞到 Ctrl+C）。
  trunk 自身的 serve 参数（如 `--port`）目前需直接调用 `trunk serve` 传入。

Web 后端限制（剪贴板、文件对话框、原生菜单、tree-sitter 等）见
[`docs/web-dom-backend-usage.md`](web-dom-backend-usage.md) 与 AGENTS.md 的 Web/WASM 小节。

### 4.5 终端渲染后端：`term`（原 `tui`）

```bash
rgpui tui doctor
rgpui tui dev   [--profile <NAME>] [--package <pkg>] [--bin <bin>]
rgpui tui build [--release | --profile <NAME>] [--package <pkg>] [--example <name>] [--bin <bin>]
                [--features <feat>] [--no-default-features] [--target-dir <dir>]
rgpui tui run   [--release | --profile <NAME>] [--package <pkg>] [--example <name>] [--bin <bin>]
                [--features <feat>] [--no-default-features] [--target-dir <dir>]
                [--mode kitty|hybrid|iterm2|sixel|text|ansi] [--cell WxH]
                [--alternate] [--font <ttf>] [--auto-quit-ms <ms>]
rgpui tui examples
rgpui tui example <name> [--release] [--mode ...] [--cell WxH] [--alternate] [--font <ttf>] [--auto-quit-ms <ms>] [--target-dir <dir>]
rgpui tui mode
```

- **`dev`**：启动热更新开发服务，默认使用 dev profile，并启用 `tui,hot-reload`；必要时会修改 `Cargo.toml` 和常见的 `src/main.rs` 入口以接入热更新。
- **`run`**：通过 `cargo run` 普通运行当前 TUI 应用，注入 `RGPUI_BACKEND=tui`。当前 crate 需要声明 `tui` feature，CLI 会关闭默认 GUI features 后启用它，避免启动桌面版。
  `term run` 保持兼容。`--package` / `--example` 运行工作区包或示例，`--bin` 指定二进制，`--profile` 可指定 Cargo 档位。
- **`doctor`**：检查终端能力并给出探测到的输出模式；管道 / 重定向 / CI 下 stdout 不是 TTY 会标为失败项，
  但不影响在非 TTY 环境运行（后端会跳过 raw mode 并照常输出画面）。
- **`run`**：`cargo run` 转发；`--package` / `--example` 直接运行工作区包或示例，`--bin` 指定二进制，`--profile` 可指定任意 Cargo 档位（优先于 `--release`），
  `--features` 透传给 cargo；`--no-default-features` 用于构建不拉 GUI 默认特性的纯终端版。
  默认把 cargo target 目录隔离到 `target/tui`（与桌面 `target/debug`
  分开，避免互相覆盖产物和 feature 切换触发整轮重编）；可用 `--target-dir <dir>` 显式指定，或预先
  设置 `CARGO_TARGET_DIR`（例如 `target` 复用桌面目录）。
  同时注入 `RGPUI_BACKEND=tui`，并在给出对应开关时设置 `RGPUI_TUI_MODE` / `RGPUI_TUI_CELL` /
  `RGPUI_TUI_ALTERNATE` / `RGPUI_TUI_FONT` / `RGPUI_TUI_AUTO_QUIT_MS`。
- **`example` / `examples`**：直接运行或列出 `crates/rgpui-tui/examples/` 的 11 个示例（在仓库内可用）。
- **`mode`**：只打印当前终端探测到的输出模式与原因（`kitty` / `hybrid` / `iterm2` / `sixel` / `text` / `ansi`）。
- 输出模式、环境变量与已知限制详见 [`docs/tui-backend.md`](tui-backend.md)。

## 5. 热更新相关子命令

### 5.1 桌面 `rgpui dev`

```text
rgpui dev build       [--package P] [--bin B] [--profile rgpui-hot] [--features hot-reload] [--target-dir D] [-- <cargo 参数>]
rgpui dev symbols     --exe <exe> [--pdb <pdb>] [--filter <子串>] [--limit N]
rgpui dev link-probe  [--bin B] [--package P] [--profile ...] [--real-linker <link.exe>] [--dump]
rgpui dev link-dll    [--bin B] [--out patch.dll] [--extra <参数>]
rgpui dev patch       [--bin B] [--out patch.dll] [--exe <旧 exe>] [--aslr-reference N]
rgpui dev jump        --patch <patch.dll|patch.so> --exe <旧 exe|旧 so> [--elf] [--out jump.json]
rgpui dev serve       [--package P] [--bin B] [--profile ...] [--features ...] [--target-dir D]
                      [--port 9898] [--src <目录>]... [--exe <旧 exe>] [--interval <ms>] [--no-spawn]
rgpui dev watch       [--src <目录>]... [--interval <ms>] [--once]
```

| 子命令 | 作用 |
|--------|------|
| `build` | 用 `cargo` 构建并打印 exe / pdb 位置（靠 `--message-format=json` 定位，不猜目录） |
| `symbols` | 解析 PDB 的「符号名 → RVA」，打印总数、`main` 的 RVA 与匹配子串的符号 |
| `link-probe` | 用自带链接垫片抓一次完整链接命令并解析对象/库/库路径（`--dump` 看全部参数） |
| `link-dll` | 把抓到的命令原样重放成 DLL（会带第二份 std，仅作对照） |
| `patch` | 只链 tip crate 对象 + `stub.o`，产出可用补丁 DLL（`--aslr-reference` 供离线验证） |
| `jump` | 读旧模块与补丁符号表生成跳板表；默认 Windows（PDB + PE 导出表），`--elf` 走 Linux/Android（ELF `.symtab`） |
| `serve` | 一条命令跑完整链路：胖构建 → 起 devserver → 起应用 → 盯源码 → 编补丁 → 下发 |
| `watch` | 独立盯目录，只打印「能补丁 / 需重建」启发式判定，不启停进程（`--interval` 默认 300ms，最小 50） |

`serve` 默认端口 `9898`、轮询 `400ms`、盯 `./src`、构建 profile `rgpui-hot` + features `hot-reload`；
应用启动时读 `RGPUI_DEVSERVER_ADDR` 连接。前置条件：应用的 `[profile.<name>]` 需 `inherits = "dev"`
（保留 `debug_assertions`）、`[features] hot-reload` 需转发到 `rgpui/hot-reload`、应用需在 `open_window` 前调用
`rgpui::hot_reload::connect()`。Ctrl+C 退出后**不会带走应用进程**，需要手动关窗口。
完整边界（只 patch tip crate、结构改动触发重启、macOS 缺重绘钩子等）见 [`docs/hot-reload.md`](hot-reload.md)。

### 5.2 Android 真机热更新 `rgpui android dev`

```bash
rgpui android dev [--package P] [--app-id ID] [--abi arm64-v8a] [--api 26]
                  [--features hot-reload] [--port 9898] [--src <目录>]...
                  [--interval 250] [--no-spawn] [--no-install]
```

流程与桌面 `dev serve` 一致，但补丁产物是 Android `.so`：构建带 `hot-reload` 的 app so → `adb push` 到
`/data/local/tmp/rgpui/` → WebSocket 下发跳板表。改函数体/常量/字符串字面量即生效；结构改动需重装 APK。

前置：`cargo-ndk` 可用、设备已连接；应用已接入热更新（`[features] hot-reload = ["rgpui/hot-reload"]`、
`android_main` 的锚点/重绘钩子/`connect()`，`rgpui new` 模板已内置）。

**日常开发只需要一条命令**：`rgpui android dev` 开头会自动 `android build --profile dev --features <features>`
+ `android install` 装一遍 debug APK（保证设备里的 so 与本次基线同源），然后启动应用并盯源码；改完代码直接保存，
或停掉后重跑 `rgpui android dev` 即可，不必再手动 build / install。只想秒起服务、复用设备上已装包时加 `--no-install`：

```bash
rgpui android dev                 # 自动构建安装 debug 包 → 启动应用 → 盯源码热更新
rgpui android dev --no-install    # 跳过构建安装（应用与当前源码一致时用）
```

`--app-id` 默认从 `android/app/build.gradle.kts` 读取 debug 包名，读不到回退 `--package`/crate 名；
`--no-spawn` 不自动 `am start`。

## 6. 好处与代价

**好处**

- 一站式：环境体检、项目生成、桌面/Web-WASM/Android 构建运行、TUI 示例运行、配置管理、热更新、无头自检收在一个二进制里，
  不必记一堆分散脚本与 `cargo ndk` / `gradlew` / `adb` 参数。
- 不侵入应用：CLI 是独立 crate，不进入应用依赖图、不增加运行时开销；不用就不装。
- 平台可扩展：平台能力抽象为 `Platform` trait + `platforms/mod.rs` 注册表，新增平台只加模块和注册一行。
- 失败可操作：`doctor` 对每个失败项给出修复命令；`build`/`run` 失败保留子进程输出与退出码。
- 无头友好：`scene` 透传子进程退出码、关闭 stdin，适合 CI；热更新 `dev` 不依赖 `dx` 等外部启动器。
- 配置分层：全局/项目/CLI 三层覆盖，`config show` 能看清每个生效值与来源。

**代价与风险**

- **依赖外部工具链**：桌面依赖 Rust/MSVC 或 Xcode/clang 或 pkg-config 系统库；Android 还依赖 JDK、SDK、NDK、
  `cargo-ndk`、`llvm-strip`、Gradle、adb；Web 依赖 `wasm32-unknown-unknown` 与 `trunk`。缺任何一项都会在对应步骤失败，先用 `doctor` 排查。
- **会写文件**：`android init --force` 覆盖框架管理文件；`android sync` 覆盖框架胶水 Java 与启动页资源；
  `new` 会创建完整项目目录。执行前确认工作区状态，业务逻辑不要写进 `launcher.rgpui.Rgpui*`。
- **会拉起外部进程与网络**：`build` 调 `cargo ndk` 与 `gradlew`（可能下载 Gradle 依赖），`install`/`run` 调 adb，
  `dev serve` 在本机监听端口并启动/重启应用进程。
- **热更新有边界**：只 patch tip crate；结构体/布局改动会被守卫拦截并要求重建；Windows 依赖 PDB 与导出表，
  Linux/Android 走 ELF；macOS 重绘钩子未完成；iOS 明确不支持。`dev` 的符号探测是启发式的，以 `serve`
  的「补丁已下发」为准。
- **doctor 退出码恒为 0**：有失败项也返回成功，不能只靠 `$?` 判定 CI 是否通过（`doctor plugin --strict` 例外）。
- **默认发布版本跟随 CLI**：`new` 生成的工程默认依赖当前 CLI 同版本的 crates.io 发布版
  （可用 `--version` 或 `rgpui.toml` 的 `[project].version` 覆盖）；升级 CLI 后生成新工程即可自动对齐。
- **iOS 未闭环**：只有 `doctor`，`build`/`run` 直接报错。
- **TUI 不会自动切换后端**：`rgpui term run` 只注入环境变量并转发 `cargo run`；应用必须在代码里选择
  `tui_application()` / `tui_platform()` 或读取 `RGPUI_BACKEND`，否则仍按自身入口启动。
- **调用名易混**：安装出的命令是 `rgpui`，`cargo rgpui` 需要额外的 `cargo-rgpui` 可执行文件，当前不自动提供。

## 7. 如何关闭 / 卸载 / 清理

CLI 没有常驻服务，也没有全局开关，关闭就是「不运行 / 不安装」：

```bash
cargo uninstall rgpui-cli             # 卸载 rgpui 与 rgpui-linker
```

- 不安装即完全不参与：应用构建、运行、发布都不依赖 CLI。
- 项目里不再使用 CLI 时，可删除项目根的 `rgpui.toml`；全局配置在 `<config-dir>/rgpui/config.toml`，
  删除不影响任何已构建应用。
- 正在运行的 `dev serve` / `android dev`：Ctrl+C 停止服务（桌面应用进程不会被自动结束，需手动关窗口）；
  应用侧的 `hot_reload::connect()` 在没有 devserver 环境变量时是空操作，可以留在代码里。
- 用 CLI 生成的项目本身仍是普通 Cargo 工程，卸载 CLI 后照常 `cargo build` / `cargo run`；
  Android 仍可手动执行 `cargo ndk`、`llvm-strip`、`gradlew`、`adb`。

## 8. 源码结构与扩展

| 路径 | 职责 |
|------|------|
| `src/main.rs` | 入口：无参数 + 交互终端 → 控制台；带参数 → clap 分发；无参数非终端 → 帮助 |
| `src/cli.rs` | clap 命令树：顶层命令（含 `tui` 控制台与 `term` 终端后端）+ 按平台注册表动态生成的子命令 |
| `src/platform.rs` | `Platform` trait、`BuildOpts`、`Check`、桌面通用 `cargo build/run` |
| `src/platforms/{android,ios,windows,linux,macos,term}.rs` | 各平台 `doctor` 与特有子命令；`term.rs` 含终端探测与 `rgpui-tui` 示例入口 |
| `src/tui/` | 交互控制台（`rgpui` / `rgpui tui`）：`console.rs` 首页（动作列表小终端滚动）/热更新面板/任务面板/Android 工程维护面板/场景自检面板/doctor 面板/配置屏/新建向导布局与按键鼠标（含 `RGPUI_TUI_AUTO_KEYS` 按键脚本）；`auto_keys.rs` 自动化按键脚本解析（`wait:` / `type:` / 滚轮 / 单字符与命名键）；`logbuf.rs` 共用日志缓冲；`task.rs` 一次性任务屏后台线程；`android_tools.rs` Android 工程维护屏（sync / init / install / keystore 动作菜单 + 复用任务屏）；`scene.rs` 场景自检屏（参数编辑 + 拆分 + 复用任务屏）；`config_screen.rs` 配置屏读取与生成默认文件；`doctor.rs` 后台检查事件与行模型；`new_project.rs` 后台创建事件与输入状态；`widgets.rs` 共用标题栏/状态徽标/底栏/按钮组件；`theme.rs` 共用配色与行高 |
| `scripts/tui-smoke.py`（仓库根） | 控制台端到端冒烟：临时目录跑 `rgpui tui` + `RGPUI_TUI_AUTO_KEYS` 注入按键，断言渲染文案与落盘结果 |
| `src/output.rs` | 输出抽象：`Output` trait、行式 `PlainOutput`、事件通道 `ChannelOutput`、`DevEvent`/`Stage`、`run_command`、ANSI 清理 |
| `src/platforms/mod.rs` | `registry()`：顺序即帮助顺序；新增平台 = 加模块 + 注册一行 |
| `src/doctor.rs` / `src/render.rs` | Android 检查项与 doctor 输出渲染 |
| `src/new.rs` / `src/android.rs` | 项目骨架、`android init`、`android sync`、胶水 Java 列表（`init` / `sync` 经 `Output` 输出，CLI 与维护面板共用） |
| `src/build.rs` / `src/install.rs` / `src/run.rs` | Android 构建三步、安装、启动与 logcat |
| `src/keystore.rs` | `android keystore`：keytool 生成 release 证书与 `keystore.properties`（经 `Output` 输出） |
| `src/dev/` | 热更新：`serve`、`watch`、`guard`、`fat`、`thin`、`jump`、`shim`、`stub`、`android_serve` |
| `src/scene.rs` | `rgpui scene` 参数解析与转发（行式 `run` / 控制台 `run_with` 共用执行内核） |
| `src/config.rs` | 三层配置加载、合并与默认模板 |
| `src/templates/android/` | Android 宿主模板（`gradlew`、wrapper jar、胶水 Java） |

新增平台：复制 `platforms/windows.rs`，实现 `Platform`（至少 `name` / `about` / `doctor`），
在 `platforms/mod.rs` 的 `mod` 与 `registry()` 各加一行；命令树与 `rgpui doctor` 会自动包含它。

## 9. 常见问题

- **`rgpui: command not found`**：确认已 `cargo install rgpui-cli`（或仓库内 `cargo install --path crates/rgpui-cli`），且 `~/.cargo/bin` 在 PATH；
  或在仓库内用 `cargo run -p rgpui-cli -- <子命令>`。
- **`error: no such command: rgpui`（执行 `cargo rgpui` 时）**：见 §0，直接执行 `rgpui`，或自建 `cargo-rgpui` 转发脚本。
- **`rgpui android install` 报 APK 不存在**：它只安装已有 APK，先执行 `rgpui android build`（或直接 `rgpui android run`）。
- **`rgpui android run` 找不到包名/启动失败**：检查 `android/app/build.gradle.kts` 的 `applicationId`
  与 Manifest 中的 `RgpuiInputActivity`；`rgpui android sync --fix-manifest` 可补齐缺失组件。
- **`rgpui dev serve` 报没有 exe / 找不到 pdb**：确认 profile `inherits = "dev"` 且开启调试信息；
  `rgpui dev build` 看 exe/pdb 路径，`rgpui dev symbols --exe ...` 检查 `main` 符号是否存在。
- **`rgpui scene` 没有输出或场景报错**：先 `rgpui scene --list` 确认转发到哪个工具；
  应用自定义场景在 `rgpui.toml` 的 `[scene]` 配置 `package`/`bin` 或 `bin_path`，也可用 `--exe`/`--package`/`--bin` 临时覆盖。
- **`config` 改了不生效**：确认在项目根目录执行（项目配置是 `./rgpui.toml`），
  且 CLI 参数优先级最高；用 `rgpui config show` 看实际加载了哪些来源。
- **`rgpui` 无参数没进控制台 / `rgpui tui` 报需要交互终端**：确认 stdin 与 stdout 都是 TTY（在 CI、管道或重定向里会打印帮助或报错）。
- **控制台里 `r`/`shift+r` 没反应**：会话已结束（日志区会提示）时需先 `q` 返回首页重新进入；`rgpui android dev` / `rgpui dev serve` 子命令本身是纯行式输出，不响应交互按键（`r` 立即补丁 / `shift+r` 重启应用只在控制台面板里生效）。
- **`rgpui term run` 没有进入终端界面**：确认应用的入口使用 `rgpui-platform` 的 `tui` feature +
  `tui_application()`，或读取 `RGPUI_BACKEND=tui`；用 `rgpui term doctor` / `rgpui term mode` 查看终端能力与输出模式。
- **`rgpui term example` 找不到包**：`example` 从当前目录转发 `cargo run -p rgpui-tui --example ...`，
  需在 rgpui 仓库根目录或其子目录运行；在别的项目里请用 `rgpui term run --example <name>`（当前包示例）。

## 10. 相关文档

- Android 专项指南：[`docs/mobile/cli-guide.md`](mobile/cli-guide.md)、[`docs/mobile/android-guide.md`](mobile/android-guide.md)
- 热更新用法与边界：[`docs/hot-reload.md`](hot-reload.md)、[`docs/own-cli.md`](own-cli.md)
- 无头场景工具：[`skills/rgpui/references/tooling.md`](../skills/rgpui/references/tooling.md)
- 1.9.0 新能力总览：[`docs/1.9.0-new-features.md`](1.9.0-new-features.md)
- 教程章节：[`docs/rgpui-book/17-cli-guide.md`](rgpui-book/17-cli-guide.md)
