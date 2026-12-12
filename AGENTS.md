# AGENTS.md - rgpui 开发指南

## 项目概述

rgpui 是一个**独立演进**的 GPU 加速跨平台 UI 框架（历史合并 Zed 的 `gpui` +
`gpui-component`，现已与上游切分，不再跟随）。Rust workspace 架构，核心库
`rgpui` 通过 `Platform` trait 抽象各平台实现。

## 本机约定（Windows + PowerShell 7）

opencode 等工具按 UTF-8 解码 pwsh 输出，而本机控制台默认 GB2312 —— 任何含中文
输出的命令都先执行这四行：

```powershell
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
[Console]::InputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8
$PSStyle.OutputRendering = 'PlainText'
```

- 文本结果优先用专用工具（Read / Glob / Grep，不受代码页影响）。
- 程序化解析命令输出时尽量用英文输出或 `--no-ansi`。
- 读中文文件加 `-Encoding UTF8`。

## 架构与包边界

```
rgpui（核心：框架 + 基础组件 + 扩展组件/动画/手势/滚动物理，charts/effects/qr-code/tokio/webview feature 门控）
  ├── rgpui-markdown（独立 Markdown 库）└── rgpui-term / rgpui-3d（专业集成库）

crates/                 # 13 个库 crate（rgpui / rgpui-{3d,character,dom,linux,macos,macros,markdown,platform,term,web,wgpu,windows}）
examples/               # 17 个示例 crate（同根 workspace；showcase 为核心示例集合，一个功能一个 bin，见 examples/README.md）
```

- `rgpui/src/platform.rs` 定义 `Platform` / `PlatformWindow` trait；示例经
  `rgpui_platform::application()` 启动；平台特有代码在对应 `rgpui-<platform>/`。
- Tokio 已并入核心（`rgpui::tokio`，feature 门控），WebView 同理（`rgpui::webview`）。

## 开发命令

```bash
cargo check --workspace            # 日常检查（比 build 快）
cargo run -p <pkg>                 # 运行示例；showcase 加 --bin，如 -p image_showcase --bin image
cargo test --workspace             # 全量测试（CI/合并前按需跑）
cargo test -p rgpui                # 单包测试
cargo clippy -p <pkg> --all-targets -- -D warnings   # 提交前对改动包执行
cargo fmt --all                    # 提交前格式化
```

**测试范围原则**：开发/调试时只测受影响的 crate、模块或示例，不默认跑全量 `--workspace`。优先 `cargo test -p <pkg>`、`cargo test -p <pkg> <test_name>`、`cargo check -p <pkg> --target ...` 等精确命令；只有在改动跨 crate、合并前或 CI 需要时才扩大范围。Android/模拟器验证同理，优先构建和启动受影响的示例/应用，不重复全量构建无关目标。

## Agent 反模式扫描

`scripts/agent-audit.py` 不编译、只读 `git diff`，补 clippy 看不见的偷懒写法：

```bash
python scripts/agent-audit.py            # HEAD → 工作区，有 error 级发现即退出 1
python scripts/agent-audit.py --base origin/main
python scripts/agent-audit.py --all      # 全仓体检（默认不判失败）
```

检查项：`#[allow]` / `#[expect]` 没写理由、宽 lint 组抑制（`warnings` / `clippy::all`）、
`// SAFETY:` 空话、`let _ =` 吞掉可失败返回值、async 里阻塞调用、锁守卫跨 `.await`、
无界 channel、裸 bool 参数、`dbg!` / `todo!` / `unimplemented!` 残留、单文件 clone 密度。
它只是启发式：命中要人判断，别为了过脚本把代码写歪；确定性检查仍归 clippy 与编译器。

## 验证收据（verify-receipt）

`scripts/verify-receipt.py` 把「跑过哪些门禁、结果如何、当时什么环境」固化成
`receipt.json`（本地产物，已 gitignore），并做 base/head 回归阻断：

```bash
python scripts/verify-receipt.py selftest                    # 逻辑自测，不跑 cargo
python scripts/verify-receipt.py emit --profile quick        # 秒级：fmt + agent-audit + guards
python scripts/verify-receipt.py emit --profile full --strict  # 加 clippy + 核心三包测试
python scripts/verify-receipt.py emit --base old/receipt.json  # 对比，base 已验证项变差即失败
python scripts/verify-receipt.py compare --base a.json --head b.json
python scripts/verify-receipt.py check --receipt receipt.json --strict
```

收据含：git head/分支/脏工作区、rustc/cargo 版本、各 `Cargo.lock` 的 sha256、
逐项状态（verified / failed / degraded / skipped）、waivers、`unsafe`/FFI/`asm`
启发式计数。**状态语义严格区分**：`degraded`（退出 0 但覆盖不全，如 agent-audit
有 warn、输出含降级信号）绝不并入 `verified`，`--strict` 下 failed/degraded 都失败；
`skipped` 必须写理由。回归规则：base 里 verified 的检查在 head 里变成
failed / degraded / skipped 或消失即失败——「匹配行消失不等于修好」也适用于门禁本身。
waiver 只能豁免「新增且写理由」的降级，`scripts/receipt-waivers.json`（JSON 数组，
`[{"check":"名称","reason":"理由"}]`）持久化，临时豁免用 `--waiver 名称:理由`。
CI 的 hygiene job 跑 `selftest` + `emit --profile quick --strict` 并上传收据供对比
（quick 平台无关、无需系统库；full 的 clippy --workspace 依赖 webview/gtk，由 check job
三平台矩阵覆盖）；跨 event 的 base/head 对比刻意不放在 CI，避免依赖不稳定的 base 收据来源。

## 证据链闭环（诊断与修复 bug 的固定流程）

诊断类任务（尤其跨会话、现象复杂、要改多处的 bug）按这套流程走。它来自
`docs/linux-platform-audit.md` §3 的误诊复盘：当时证据链看起来完整、结论却是错的
（把「poll 超时」这个结果当成「present 走不通」的证据，因果倒置；`strings` 找到诊断串
只证明代码存在、不证明被执行；换 X server 现象一致只排除 WM，不证明是 X server 的锅）。
**核心原则：匹配行出现不等于执行，匹配行消失不等于修好。**

### 1. 锚定 finding

每个 finding 用两样东西锚定，缺一不可：

- `case_id`：稳定标识（如 `wgpu-present-2026-12-06`），跨会话复用、不随文件改名漂移。
- `source_hash`：锚点所在**源码内容**的 sha256（取诊断针对的函数/代码块，不是行号）。
  行号会随编辑漂移，内容哈希不会；verify 时先重算 hash，确认看的还是同一段代码。
  整文件锚点用 `git hash-object <file>`（git 自带 sha1，稳定且免额外工具）；若要纯 sha256
  对齐收据口径则 `sha256sum <file>`。代码块级锚点把该函数原文挑出来喂给同一个算法，
  两种方式二选一但要全程一致，且记在 `anchor.note` 里。

### 2. 诊断 JSON：事实与推断分离

复杂诊断写一份 JSON（模板见 `scripts/diagnosis-template.json`），字段语义固定：

| 字段 | 含义 | 硬要求 |
|---|---|---|
| `case_id` / `source_hash` | 上面两样锚点 | 必填 |
| `facts` | 直接观测到的事实 | 每条带 `evidence`（命令输出 / 日志 / 源码片段的可引用位置），不得夹带解释 |
| `inferences` | 由事实推出的判断 | 每条列 `from_facts`（引用 fact 下标）；推断不得写进 facts |
| `falsifier` | 反证：什么观察会推翻根因结论 | 必填，写具体可执行判据，不许「再看看」 |
| `reproduction` | 复现步骤 | 必填，别人照做应能重现现象 |
| `status` | `open` / `fixed` / `wontfix` | 关闭前必须通过第 4 步 verify |

**事实/推断分离是硬约束**：「DRI3 缺失」是 fact，「DRI3 缺失导致画面为空」是 inference。
上例里前者为真、后者为假——把推断冒充事实正是那次误诊的起点。inferences 必须能被
falsifier 证伪；写不出反证的根因等于没诊断完。

### 3. 人工批准 diff

AI 生成修复 diff 后**不自动应用、不自动提交**：先展示 diff + 对应诊断 JSON，等人工确认
「修复落到锚定的 case 上、且与 falsifier 不矛盾」再落地。诊断代码（插桩 DEBUG 日志等）
验证完必须回滚，不留生产代码里。

### 4. verify：case_gone 与 audit_rule_cleared 分开判

验证修复是否生效，必须同时报告两个独立信号，不许混为一谈：

- `audit_rule_cleared`：锚点源码仍在（`source_hash` 命中或已确认合法改写），审计规则 /
  复现步骤在**原样覆盖**下不再命中——这才是「修好」的证据。
- `case_gone`：case 的锚点或匹配行消失（文件删、代码重构、规则被删、hash 失配）。**这不等于修好**，
  只说明证据不见了，必须重新锚定后再判；拿 `case_gone` 冒充 `audit_rule_cleared` 是禁止的。

这与 A2 收据「检查消失不等于修好」是同一条哲学：verify 输出里两者都要有明确字段，
`case_gone` 不得计入修复通过数。

## 锁定口径（开工前先读，别每轮重新推导）

| 事项 | 口径 |
|---|---|
| 版本分支 | 1.9.0 在 `feat/1.9.0` 上开发，先不合 main；移动端已并入 |
| clippy | `cargo clippy --workspace --all-targets --offline -- -D warnings`；单包命令会漏 feature 门控代码 |
| 格式 | `cargo fmt --all`；CI 只跑一次 hygiene job |
| 核心 crate | 禁 `unwrap` / `expect` / `panic!`（crate 根 `#![deny]`）；unsafe 必须写 `// SAFETY:` 说明前置条件 |
| allow | 必须写具体理由；禁止宽 lint 组（`warnings` / `clippy::all` / `clippy::pedantic`） |
| 测试范围 | 默认只测改动 crate；只有跨 crate 或合并前才 `--workspace` |
| 依赖 | CI 用 `--offline`，新增依赖要先确认本地缓存与 CI 都能拉到 |
| 验证收据 | 改门禁脚本 / 提交前跑 `verify-receipt.py emit --strict`；degraded 不算通过，base 已验证项变差即回归 |
| 工程体检 | 按需跑 `python scripts/project-health.py deps\|timings\|clean`；deps 只报不阻塞（error 才退出 1），clean 默认只读、清理走 cargo clean；不进 CI |
| 提交 | 版本分支上直接提交推送；合 main 走 PR，等 CI 全绿，别用 `--auto` |

## Clippy 规则

workspace 级 `deny`：`dbg_macro`、`todo`、`declare_interior_mutable_const`、
`redundant_clone`、`disallowed_methods`；`style` 为 `allow`。

根目录 `clippy.toml` 允许测试代码用 `unwrap` / `expect` / `panic!`（断言失败就是要炸）。
**`rgpui` 核心 crate 已全量封死**（第十六批）：`rgpui.rs` 顶部一条
`#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]` 覆盖整个 crate，
原先散在 19 个文件里的 95 处模块级 `#[deny]` 已随之删除。新增代码在核心里用
`unwrap` / `expect` / `panic!` 直接编译失败；确要以 panic 作为契约的位置就近写
`#[allow(clippy::panic)] // 中文注释说明理由`（现存 149 处豁免里只有 9 处挂在模块声明上，
且都被 `cfg(test)` / `test-support` / `bench` 门控，生产侧没有整棵子树的豁免）。
这三个 lint **看不见** `unreachable!` / `unimplemented!`：核心 crate 里已无裸
`unreachable!()`（`grep -rn 'unreachable!()' crates/rgpui/src` 为空，全部带中文消息），
`unimplemented!` 只出现在 `platform/test/*` 的假平台桩、`#[cfg(test)]` 测试代码与
文档示例里。
三个 `build.rs`（`rgpui` / `rgpui-windows` /
`rgpui-macos`）也加了文件级 `#![deny]`，`main` 返回 `Result` 让 cargo 转成构建失败。
`rgpui-markdown` / `rgpui-character` 实测本就 0 站点，crate 根补同一条 `#![deny]`。
CI 的 clippy 自第十七批起跑 `--all-targets`（lib / bins / examples / tests / benches
全覆盖）—— 旧的 `--lib --bins` **看不见 `#[cfg(test)]` 与库内 `examples/` 目标**，
`redundant_clone` 对测试代码同样生效，第十六批把存量 15 处清零后就把口径抬上来了；
Windows 端 `--workspace --all-targets -- -D warnings` 全绿。
**剩余战场是兄弟 crate**（第十七批后一次 `--workspace --all-features -W` 度量、
按 `文件:行:列` 去重，共 92 处）：`rgpui-windows` 59（`directx_renderer` 24 / `direct_write` 11 /
`platform` 6 / `directx_atlas` 6 / `directx_devices` 3）、`rgpui-wgpu` 21
（`wgpu_renderer` 18 / `wgpu_atlas` 3）、`rgpui-macros` 12；`rgpui-term` / `rgpui-3d` /
`rgpui-platform` 已在 crate 根补 `#![deny]`（term 的 2 处、3d 的 2 处、platform 的 1 处
分别改成 `if let` / 记警告降级 / 就近 `#[allow]` 契约）；`rgpui-macos`（`metal_renderer` 为主）与
`rgpui-linux`（`wayland/client` 为主）本地编不到，靠 CI 矩阵度量。迁移口径见 docs §六十四，
核心终态与兄弟 crate 站点分布见 §七十九，第十七批收口见 §八十一。

## 托盘与窗口隐藏

- 类型：`TrayMenuItem` / `TrayIconEvent`（`rgpui::tray`）；App 方法：
  `set_tray_icon/menu/tooltip`、`on_tray_menu_action`、`on_tray_icon_event`。
- Windows 实现：`rgpui-windows/src/tray.rs`（`Shell_NotifyIconW`）+
  `platform.rs`（`WM_GPUI_TRAY_ICON` / `WM_COMMAND`）。
- macOS 实现：`rgpui-macos/src/tray.rs`（`NSStatusItem` + `NSMenu`，图标按 18×18 点）；
  菜单挂在状态栏按钮的 action 上而不是 `NSStatusItem.setMenu:`，这样点击事件与菜单
  能同时工作；只设菜单没设图标时用 SF Symbol 齿轮兜底。
- Linux 实现：`rgpui-linux/src/linux/tray.rs` + `tray_sni.rs`（StatusNotifierItem，
  X11 / Wayland 共用）。
- `hide_window()`（任务栏移除）vs `minimize_window()`（保留任务栏图标）；
  托盘恢复用 `activate_window()`。图标接受 PNG/ICO 字节（macOS 只认 NSImage 支持的
  格式，ICO 会记警告并留空）。
- Linux 的应用级 `Platform::activate/hide`：X11 发 EWMH `_NET_ACTIVE_WINDOW`
  （先 map 回被 `hide()` 撤下的窗口，否则窗管会忽略），Wayland 走 xdg-activation
  （合成器可拒绝）；`hide()` 在 X11 是 unmap、Wayland 普通窗口提交空 buffer 取消映射，
  `activate_window()` 等待新 configure 和首帧后激活；最小化仍保留任务栏入口。`hide_other_apps` /
  `unhide_other_apps` 在 Linux 没有对应协议能力，保留空实现。

## 提交与 PR 规范

- 提交前：`cargo check --workspace` + `cargo fmt --all` + 相关包 clippy，无错误警告。

**clippy 验证命令必须与 CI 一致**：CI 跑的是
`cargo clippy --workspace --all-targets -- -D warnings`（`--workspace` 会把各成员的
feature **统一**到一份并集，例如 `examples/image_showcase` 启用 `rgpui/reqwest`，
于是 `http_client/reqwest_client.rs` 也会被编译）。用 `cargo clippy -p rgpui --lib`
单包验证会漏掉只在某个 feature 下编译的代码 —— 第四批就因此在 CI 上翻车。
**结论：改到带 feature 门控的文件时，至少跑一次 `--workspace` 全量命令。**
- **禁止 `#[allow(dead_code)]`**，无用代码删除或重构。平台专属字段仅在部分目标上使用
  时，用 `#[cfg_attr(<目标>, allow(dead_code))]` 精确限定（只对不编译其用途的目标生效），
  不得整块放宽。
- 开发阶段废弃代码直接删除，不留 `#[deprecated]` 兼容（不为未发布的 API 做兼容）。
- **合入 main 的改动走 PR**（分支命名 `feat|fix|refactor|chore/xxx`，Squash 合并，
  标题 Conventional Commits）。`main` **未开** GitHub 分支保护（单人维护、主动去掉），
  所以规则靠自觉：**必须等 CI 全绿再合**。注意无保护时 `gh pr merge --squash --auto`
  不会等待检查、会立刻合并，别用 `--auto`。
  版本开发分支（如 `feat/1.2.0`）上直接提交推送，**不为合入版本分支开中间 PR**；
  版本分支完成后再开一个 PR 合入 main。
- `gh pr create / merge --squash`；CI 全绿再合并；等 CI 时不要反复 push 刷运行。
- CI（`.github/workflows/ci.yml`）：三平台矩阵，跑 clippy
  （`--workspace --all-targets -D warnings`）+ test；默认 feature 的 `cargo check`
  已被 clippy 覆盖，不同 feature 组合才单独 check；fmt 已移到平台无关的
  `hygiene` job 只跑一次；另有 `wasm`（nightly + wasm32 类型检查）与 `android-apk`
  （ubuntu，`cargo ndk build` + Gradle 组装，Android 编译检查由该 build 覆盖）；
  `mobile-ios` 已暂停（占位 crate，见下）；
  同分支 push/PR 共用 concurrency 组，后触发自动取消先触发的。

## 跨平台注意

- Windows 的 `cargo check` 不编译 macOS/Linux `cfg` 代码，跨平台改动靠 CI 矩阵验证。
- `cargo hack check --each-feature` 可用；`scap` / `screen-capture` feature 已可以启用
  （旧的「与 `windows-capture` API 不兼容」结论已过期），Windows 本地已验证编译，
  跨平台由 CI 矩阵兜底。

### Linux 端构建前置

`examples/webview` 启用 `rgpui/webview` → `wry` → `webkit2gtk` → `gtk` → `glib-sys`，
缺系统库时 `cargo check --workspace` 会卡在 `glib-sys` 的 build script
（`The system library 'glib-2.0' ... was not found`），连带 CI 用的
`cargo clippy --workspace --all-targets` 一起失败。先装齐：

```bash
sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libglib2.0-dev
```

装不了（无授权/无网络）时，Linux 端的实际可验证范围是
`cargo check/clippy -p rgpui-linux --all-targets -- -D warnings` + `cargo fmt -p rgpui-linux`，
**这不能替代 `cargo check --workspace`**，跨 crate 影响要靠 CI 矩阵兜住。
`x11rb` 是纯 Rust，不需要 `libx11-dev`。诊断日志用 `rgpui::init_logging()` + `RUST_LOG`。

## rgpui 独有功能（重构不得移除）

### 组件库索引

**写 UI 前先查 `docs/rgpui-book/10-component-picker.md`**（按"你想做的事"分组的组件速查，人和 AI 共用）。表里已有的控件必须用现成组件，禁止用 `div` / `Button` 手搓同类行为：开关用 `Switch`（不是两个 `Button`）、页签用 `TabBar` / `ToggleGroup`、提示用 `Tooltip`、弹窗用 `Dialog`、卡片用 `Card`、滚动用 `Scrollable`、长列表用 `VirtualList`、左导航用 `Sidebar`（文件菜单用 `Backstage`，可停靠面板用 `TaskPane`）。该速查章节由 `.github/workflows/docs.yml` 发布到 GitHub Pages，与其余 `rgpui-book` 章节一起构建。

下表按子系统列出关键类型（API 细节以速查章节和 docs.rs 为准）：

| 子系统 | 模块 | 关键类型 |
|--------|------|----------|
| 滚动 | `elements/scroll/` | `Scrollable`、`Scrollbar`、`ScrollHandle` |
| 基础元素 | `elements/` | `Button`、`Checkbox`、`Radio`、`Switch`、`Slider`、`Spinner`、`Skeleton`、`Badge`、`Tag`、`Separator`、`Kbd`、`Tooltip`、`Icon`、`Avatar`、`Alert`、`Breadcrumb`、`Card`、`Typography`、`Toggle` |
| 表单 | `form/` | `Form`、`Field`、`FieldBuilder`、`Questionnaire`、`QuestionnaireState`、`QuestionStep`、`QuestionnaireEvent` |
| 差异查看器 | `components/diff.rs`（`diff` feature） | `DiffState`、`DiffView`、`DiffLine`、`DiffLineKind` |
| 输入 | `input_ui/` | `Input`、`MaskedInput`、`NumberInput`、`PasswordInput`、`TextArea`；`InputState::reveal_offset/reveal_range`、`TextDecorationCollection`、`Debouncer` |
| 编辑器 | `input_ui/editor/`（`editor` feature 门控，蕴含 `lsp`） | `EditorState`（包 `Entity<InputState>` 编排外壳 + 大纲缓存；透传 `set_value`/`reveal_*`/`set_read_only`/`set_line_comment_prefix`/`set_highlighter`/`goto_symbol`）、`Editor`（消费 `EditorState` 实体 + 粘性大纲顶栏 + 状态行）；行操作/多光标/自动闭合/括号匹配/当前行（`impl InputState`）；LSP 接线（`lsp_attach.rs`：provider 注入 + 防抖 + 诊断下划线 + 格式化 `request_formatting` + 重命名 `request_rename` + 定义/引用 `goto_definition`/`find_references` + 签名提示 `request_signature_help` + 同符号高亮 `request_document_highlights` + 语义高亮 `request_semantic_tokens`）+ 片段（`snippets.rs`：子集解析 + 会话跳转）+ 行内提示（`inlay_hints.rs`：provider + 防抖 + paint overlay）+ 粘性顶栏（`sticky_scroll.rs`）+ 多语言注册表（`highlight::{register_highlighter,highlighter_for}` + `set_language`；内置语言包按 `tree-sitter-<语言>` feature 门控：Rust/JSON/TOML/javascript/typescript(+tsx)/python/bash/go/c/cpp/c_sharp/java/ruby/php/css/html/yaml）+ 自定义 gutter（`gutter.rs`：具名 provider 注册/开关 + overlay；stdio LSP 传输（`lsp/stdio.rs`：子进程 + JSON-RPC）、Minimap（`minimap.rs`：缩略+跳转）、Vim（`vim.rs`：三态）、CodeLens（`codelens.rs`：行上透镜）、标尺+括号彩虹（`rulers`/`bracket_rainbow`）、JSON+TOML grammar（`tree_sitter.rs`）、extensions+on_edit 表（`extensions.rs`） |
| 菜单 | `menu/` | `PopupMenu`、`ContextMenu`、`DropdownMenu`、`Popconfirm`、`MenuBar`、`HoverCard`、`Notification`、`Toast`、`NativeMenu`/`NativeMenuItem`（OS 原生弹出菜单，`Window::show_native_menu`） |
| 对话框 | `dialog/` | `Dialog`、`AlertDialog`、`DialogHeader/Content/Footer`、`FocusTrapElement` |
| 列表/表格/标签页 | `list/`、`table/`、`tabs/` | `List`、`VirtualList`、`UniformList`/`uniform_list`、`DataTable`（表格语义：根 `Role::Table`、行 `Role::Row`、单元格 `Role::Cell` + 行列索引 `aria_row_index`/`aria_column_index`）、`TabBar`、`Accordion` |
| 电子表格网格（`spreadsheet` feature 门控） | `sheet_grid.rs` | `SheetGrid`/`SheetGridState`/`SheetGridEvent`/`CellRef`/`CellRange`/`SheetDelegate`；无障碍语义：根 `Role::Grid`、单元格 `Role::Cell` + 行列索引、列头 `Role::ColumnHeader`、行头 `Role::RowHeader` |
| 标题栏/扩展 | `title_bar/`、`components/` | `TitleBar`、动画 13 组件、`SplitPane`、`CommandPalette`、`ImageViewer`、`SearchPanelState`、`Sidebar`/`SidebarSection`、`Select`、`ComboboxState`、`DatePickerState`、`ColorPickerState`、`Pagination`、`Steps`、`Timeline`、`Rate`、`UploadState`、`Carousel`、`MermaidDiagram`、`DockArea` 等（`charts`/`effects`/`qr-code` feature 门控） |
| 动画/手势/物理 | `animation/`（`spring.rs` / `easing.rs` / `mod.rs` 里的手势与物理） | `Spring`、`GestureDetector`、`ScrollPhysics` |
| 对话（AI-chat） | `chat/` | `Message`/`MessageGroup`/`ChatView`、`Prompts`、`Suggestion`、`ThoughtChain`、`Attachments`/`FileCard`、`Sources`、`Actions`、`Sender`、`Bubble`、`MessageScroller`、`Marker` |
| 剪贴板（核心，无 feature 门控） | `platform.rs`（`Platform::read/write_to_clipboard`，各平台 `clipboard.rs`/`pasteboard.rs`） | `ClipboardItem`/`ClipboardEntry`/`ClipboardString`/`ClipboardFormat`；富负载条目 `ClipboardEntry::Format`（HTML/RTF/CSV/自定义 MIME，MIME 常量见 `ClipboardFormat::{HTML,RTF,PLAIN_TEXT,CSV,TSV,MARKDOWN,URI_LIST}`），构造器 `new_html`/`new_rtf`/`new_with_format`/`with_string`/`with_format`，读取 `text`/`html`/`rtf`/`format`/`formats` |
| 富文本（核心，无 feature 门控） | `rich_text.rs` | 文档模型 `RichTextDoc`/`Paragraph`/`Run`/`RunProps`（含行内代码）/`ParagraphStyle`/`ListKind`/`RichTable`（表格，单元格复用段落）；字符坐标编辑 `insert_text`/`delete`/`split_paragraph`/`merge_paragraph`/`apply_props`/`normalize`/`locate`；查找替换 `find`/`replace_all`/`props_at`/`stats`（`DocStats`）；撤销重做 `RichTextHistory`（`edit`/`undo`/`redo`/`record`/`can_undo`/`can_redo`，快照式）；段落样式 `ParagraphStyle{align,indent,list,heading,line_height,space_before,quote}`（标题级别 1–6、行高倍数、段前距、引用块，HTML 往返保留）；纯文本 `plain_text`/`from_plain_text`，HTML 双向 `to_html`/`from_html`（含列表/对齐/颜色/批注 `<mark>`/脚注 `<sup>`/表格 `<table>`/节 `<section>`）、Markdown 导出 `to_markdown`；批注 `Annotation`（`add_annotation`/`annotation`/`annotation_mut`/`annotations_at`/`remove_annotation`，区间随编辑平移）、脚注 `Footnote`（`insert_footnote`/`footnote`/`remove_footnote`）、表格 `RichTable`（`add_table`/`table`，`TableAlign` 对齐）、节 `RichSection`（`add_section`/`section`，分栏 `columns` + 标题）；修订 `mark_inserted`/`mark_deleted`/`clear_revisions`/`effective_text`（`RunProps.inserted`/`deleted`，插入主色下划线、删除删除线变暗）；只读渲染元素 `RichText`（映射到 `StyledText`/`TextRun`，批注背景高亮 + 脚注标记着色 + 链接主色下划线 + 查找高亮 `highlight_ranges`，`on_annotation_click` 回调批注 id、`on_link_click` 回调链接地址） |
| Ink 笔迹（核心，无 feature 门控） | `ink.rs` | `InkLayer`/`Stroke`/`InkPoint`/`InkStyle`/`InkTool`（Pen/Highlighter/Eraser/Lasso）；`begin_stroke`/`begin_stroke_with_pressure`/`extend_stroke`/`extend_stroke_with_pressure`/`end_stroke`/`cancel_stroke`/`undo`/`clear`、`erase_at`/`erase_local`（局部切割：剪掉圆内采样点，笔画切成两段）/`hit_test`/`lasso`/`remove`/`simplify`/`bounds`/`semantics`；多图层 `InkDocument`/`InkDocumentLayer`（`layers`/`layer`/`visible_layers`/`active`/`set_active`/`add_layer`/`remove_layer`/`move_layer`/`set_visible`/`set_locked`/`set_opacity`/`is_editable`/`fade`，编辑落在激活层）；几何 `point_segment_distance`/`point_in_polygon`/`polygon_bounds`/`simplify_points`（Douglas–Peucker）/`stroke_path`/`pressure_width`/`stroke_paths`（逐段压感变宽）；曲线平滑 `catmull_rom_path`（三次贝塞尔拟合，穿过全部采样点）、压感整形 `smooth_pressure`（gamma 曲线）；绘制元素 `InkLayerElement`（`.highlight`/`.lasso`/`.opacity`/`.a11y`，笔画经画布语义暴露给辅助技术） |
| 缩略图排序器（核心，无 feature 门控） | `sorter.rs` | `Sorter`/`SorterState`/`SorterDelegate`/`SorterEvent`；`select`/`toggle`/`select_range`/`select_all`/`clear_selection`、`begin_drag`/`set_drop_slot`/`update_drag`/`drag_autoscroll`/`finish_drag`/`cancel_drag`（拖拽时按指针位置画半透明预览副本）、`set_zoom`/`zoom_by`/`scroll_to_item`；几何 `cell_size`/`grid_columns`/`drop_slot`/`move_dest`/`move_group_dest`/`autoscroll_velocity`/`clamp_zoom`/`normalize_aspect_ratio` |
| 动画时间线（核心，无 feature 门控） | `anim_timeline.rs` | 模型 `Timeline`/`Track`/`Keyframe`/`Interpolation`（`Linear`/`Hold`/`Smooth`/`EaseIn`/`EaseOut`/`EaseInOut`）；`normalize`/`set_keyframe`/`set_keyframe_value`/`remove_keyframe`/`keyframe_index_at`/`move_keyframe`/`duration`/`value_at`/`value_range`/`to_keyframe_animation`、`Track` 的 `collapsed`/`row_height`/`with_collapsed`/`set_collapsed`、`Timeline` 的 `add_track`/`remove_track`/`move_track`/`duration`/`values_at`；控件 `TimelineState`/`TimelineView`/`TimelineEvent`/`TimelineHit`（`set_time`/`advance`/`play`/`pause`/`toggle_play`/`set_looping`、`set_px_per_second`/`zoom_by`/`set_scroll`/`vscroll`/`set_vscroll`/`max_vscroll`/`scroll_to_track`/`tracks_height`/`track_top`/`set_fps`/`snapped`、`select_keyframe`/`toggle_keyframe_selection`/`selected_keyframe_indices`/`box_selecting`（框选）`remove_selected_keyframe(s)`/`move_track`/`toggle_track_collapsed`/`hit_test`）；几何 `time_to_x`/`x_to_time`/`snap_time`/`ruler_step`/`format_time`/`clamp_px_per_second`/`value_to_y`/`y_to_value`/`curve_points`（值曲线，关键帧水平改时间、垂直改值，`KeyframeMoved` 带 `value`；插值 `Interpolation`（线性/阶跃/平滑/缓入/缓出/缓入缓出）+ `set_track_interpolation`） |
| 色板（核心，无 feature 门控） | `components/color_palette.rs` | `ColorPalette`（`new`/`colors`/`selected`/`swatch_size`/`gap`/`on_select`/`on_select_arc`）；`theme_palette`（主题语义色）/`color_name_palette`（命名色阶）/`push_recent`（最近颜色去重置顶 + 截断）；`ColorPickerState` 增强：`show_palette`/`recent_limit`/`recents`/`push_recent`/`clear_recents`/`set_color`/`begin_eyedropper`（吸管） |
| 屏幕取色（`screen-capture` feature 门控） | `eyedropper.rs` | `EyedropperResult`（`Picked`/`Cancelled`/`Failed`）、`open_eyedropper`（推流取首帧全屏冻结 + 十字线 + 放大镜，`ColorPickerState::begin_eyedropper` 接线） |
| 多文档界面 MDI（核心，无 feature 门控） | `mdi.rs` | `MdiState`/`MdiArea`/`MdiEvent`/`MdiWindow`/`MdiFrame`/`MdiTab`/`MdiHit`/`MdiLayout`/`MdiWindowFlags`/`WindowState`/`WindowButton`/`ResizeEdge`；`open`/`open_with`/`close`/`close_active`/`close_all`/`activate`/`cycle`/`minimize`/`maximize`/`restore`/`toggle_maximize`/`move_by`/`snap_active`/`set_bounds`/`arrange`/`hit_test`/`is_tabbed`/`tabs`/`tab_bar_rect`/`tabbed_content_rect`；几何 `cascade_rects`/`tile_rects`/`tab_rects`/`tab_at`/`clamp_rect`/`snap_rect`/`icon_rect`/`title_button_rects`/`resize_edge_at`/`resize_edge_rects`/`resize_bounds`（`with_snap` 打开后 `on_pointer_up` 自动吸附；`MdiLayout::Tabbed` 页签式只渲染激活窗口） |
| 任务窗格（核心，无 feature 门控） | `task_pane.rs` | `TaskPaneState`/`TaskPane`/`TaskPaneEvent`/`TaskPaneHit`/`TaskPaneSide`；`show`/`hide`/`toggle`/`set_visible`/`set_side`/`set_width`/`set_closable`/`with_tabs`/`set_tabs`/`tabs`/`active_tab`/`active_tab_title`/`set_active_tab`/`cycle_tab`/`tab_rects`/`tab_at`/`float`/`dock`/`toggle_float`/`set_parent_bounds`（把手拖过父容器中线换边停靠）/`set_rect`/`set_auto_hide`/`set_collapsed`/`toggle_collapsed`/`set_hovered`/`effective_width`/`hit_test`/`on_pointer_*`/`on_key_down`（`Esc` 取消拖拽、`Ctrl+Tab` 切页签）；自动隐藏收起为 `RAIL_WIDTH` 竖排标题轨道、悬停展开；页签组（激活页签高亮下划线，`TaskPaneEvent::TabSelected`）；几何 `clamp_width`/`resize_width`/`grip_rect`/`close_button_rect`/`tab_rects`/`floating_default_bounds`（浮动态复用 `mdi` 的 `ResizeEdge`/`resize_bounds`/`resize_edge_rects`）；多窗格堆叠 `TaskPaneStack`/`TaskPaneStackState`（`with_weights`/`weights`/`weight`/`set_weights`/`set_weight`/`begin_drag`/`update_drag`/`end_drag`/`usable_height`、`resize_stack_weights`/`normalize_stack_weight`、`STACK_SEPARATOR_HEIGHT`/`MIN_STACK_WEIGHT`） |
| 画布语义（核心，无 feature 门控） | `canvas_a11y.rs`（+ `elements/canvas.rs` 接线） | `CanvasNodeId`/`CanvasNode`/`CanvasSemantics`/`CanvasActionHandler`；`CanvasNode::{new,with_value,with_description,with_bounds,disabled,selected,focused,with_action,with_actions,set_*}`、`CanvasSemantics::{new,push,extend,clear,get,get_mut,index_of,hit_test,reading_order,first_in_reading_order,next_in_reading_order,window_bounds,with_row_tolerance,fill_empty_bounds}`；几何 `reading_order_indices`/`node_at_point`/`next_in_order`/`window_bounds`；无障碍桥 `accesskit_node`/`push_canvas_a11y`/`register_canvas_a11y_actions`（框架侧 `A11ySubtreeBuilder::{push_child_with_bounds,scale_factor}`、`synthetic_child_node_id`）；元素 `Canvas::{id,a11y,a11y_label,on_canvas_a11y_action}`（零尺寸语义节点发布时按画布大小填充）；接线组件 `InkLayerElement::a11y`、`Sparkline::a11y`、`Waveform::a11y`、`PieChart::a11y`、`Gauge::a11y`、`RadarChart::a11y`、`TreeMap::a11y`、`LineChart::a11y`、`AreaChart::a11y`、`Chart::a11y`（后七个随 `charts` feature，整体摘要节点） |
| 双向文字 bidi（核心，无 feature 门控） | `bidi.rs`（+ `style.rs` 的 `TextAlign`、`text_system/line.rs` 绘制入口、`rgpui-dom` CSS 映射） | `TextDirection`（`Ltr`/`Rtl`）、`TextDirection::{resolve,is_rtl,for_locale}`（`resolve` 为 HTML `dir=auto` 口径：首个强方向字符，无强方向字符回退 LTR；`for_locale` 按语言标签给基准方向）、`primary_language`/`is_rtl_locale`（CLDR 常用 RTL 语言、主语言子标签、大小写不敏感）、`strong_direction`/`is_rtl_char`（UBA `L`/`R`/`AL`，基于 `unicode-bidi`）；`TextAlign::{Start,End}` + `TextAlign::resolve(TextDirection)`（按段落自身方向在绘制入口解析；`rich_text`/DOM 后端分别透传 `text-align:start\|end`） |
| 东亚断行禁则（核心，无 feature 门控） | `line_break.rs`（+ `text_system/line_wrapper.rs`、`text_system/line_layout.rs` 接线） | `BreakClass`/`break_class`、`is_ideographic`、`is_line_start_prohibited`（行首禁则）/`is_line_end_prohibited`（行末禁则）/`is_no_break`（胶连字符）/`can_break_between`；两条换行路径在候选断点处按禁则否决（不改半角 ASCII 标点行为） |
| 应用套件基座（`ribbon` / `viewport` / `spreadsheet` / `document` / `control-channel` feature；`commands.rs` 为核心，其余默认关闭） | `commands.rs`、`ribbon.rs`、`keytips.rs`、`qat.rs`、`mini_toolbar.rs`、`backstage.rs`、`viewport.rs`、`guides.rs`、`formula_bar.rs`、`sheet_grid.rs`、`page_view.rs`、`object_toolkit.rs`、`control_channel.rs`、`mcp.rs` | `CommandDescriptor`/`CommandRegistry`/`CommandRegistration`/`register_command!`/`App::dispatch_command`/`label_for`/`CommandRegistry::validate`、`Ribbon`/`RibbonState`/`RibbonContext`/`RibbonTab`/`RibbonGroup`/`RibbonItem`/`RibbonButton`/`RibbonToggle`/`RibbonDropdown`/`RibbonDropdownItem`/`RibbonSplitButton`/`RibbonGallery`/`RibbonGalleryItem`/`RibbonComboBox`/`RibbonComboBoxItem`、`KeyTip`/`KeyTipScope`/`KeyTipMatch`/`resolve_key`/`keytip_visible`/`derive_keytip`、`QuickAccessToolbar`/`QatItem`/`QatButton`、`MiniToolbar`（**未自动绑定编辑器选区**，由宿主自行挂接）、`Backstage`/`BackstageState`/`BackstageTab`、`Viewport`、`RulerTicks`/`ruler_ticks`/`nice_step`/`Guide`/`GuideAxis`/`Anchor`/`SnapResult`/`align`（`guides`）、`FormulaBar`/`FormulaBarState`/`FormulaBarEvent`（`spreadsheet`）、`SheetGrid`/`SheetGridState`/`SheetGridEvent`/`SheetDelegate`/`CellRef`/`CellRange`/`column_label`（`spreadsheet`；**只做 UI 基座与单元格模型，仓库内没有公式求值引擎**，计算由宿主实现 `SheetDelegate`）、`PageView`/`PageLayout`/`PageSetup`/`PageSize`/`PageMargins`/`PageArrangement`/`PageLabels`（`document`）、`ResizeHandle`/`SelectionHandles`/`AlignMode`/`handle_point`/`handle_point_rotated`/`hit_handle`/`hit_handle_rotated`/`marquee_bounds`/`marquee_hits`/`MarqueeMode`/`resize_bounds`/`rotate_point`/`angle_between`/`union_bounds`/`align`/`distribute`（`viewport`）、`ControlChannel`/`ControlChannelOptions`/`App::start_control_channel`/`McpServer`/`tool_name`（`control-channel`） |
| 国际化 i18n（核心，无 feature 门控） | `i18n/mod.rs`（+ `bidi.rs` 的语言方向查表） | `I18nManager`（`new`/`with_fallback`/`load_translations`/`load_translations_map`/`load_locale_dir`/`t`/`set_locale`/`available_locales`/`snapshot`/`restore`）、`Locale`/`Translation`/`I18nSnapshot`；`direction`/`is_rtl`（语言标签 → 基准方向，走 `TextDirection::for_locale`）、`validate`（目录审计：空目录 / 当前或回退语言未加载 / 逐语言缺 key）；`bidi::primary_language`/`is_rtl_locale` |
| 终端（`rgpui-term` 独立 crate） | `terminal.rs`、`terminal_element.rs`、`terminal_view.rs`、`external.rs` | `Terminal`/`TerminalView`；**内容搜索**：`Terminal::{search,search_literal,search_next,search_previous,clear_search,search_status,search_query,search_is_literal,search_current}`（`search_literal` 走 `escape_literal` 转义元字符，不需要额外 `regex` 依赖），状态经 `Event::SearchUpdated(SearchStatus)`（`Idle`/`Invalid`/`NotFound`/`Matched`）回传，非法正则与「按下一处没反应」都不再静默；命中区间按 `output_revision` 在新输出/缩放后重定位（`refresh_search`），高亮不随滚动漂移；`TerminalView` 侧对应 `search`/`search_literal`/`search_status` + `SearchNext`/`SearchPrevious`/`ClearSearch` action；**OSC 8 超链接**：`hyperlink_at(point)` + `Event::HyperlinkClick(uri)`，元素层给链接加下划线与主题色；**外接 IO 后端**：`TerminalBuilder::new_external` → `take_external_handles()` 取 `ExternalHandles::{feed,rx}`（下行注入远端字节、上行 `PtyBoundMessage::{Input,Resize}`），用于 SSH/串口等非 PTY 传输，真实调用点见 `cargo run -p rgpui_term_basic --bin external_io`；IME 中文/日文输入：组合文本存 `Terminal::ime_composition`（`set_ime_composition`/`ime_composition`），`TerminalInputHandler` 按 UTF-16 区间（`utf16_slice`）应答 `marked_text_range`/`text_for_range`，组合期间在光标处画下划线预览（`LayoutState::composition`），`replace_text_in_range` 上屏到 PTY；组合期间 `on_key_down` 不直送终端 |
| Markdown 渲染（`rgpui-markdown` 独立 crate；公式 / 图表随 feature 门控） | `crates/rgpui-markdown/src/{markdown,rich_text,code_block,latex,mermaid,svg_image,toc}.rs` | `Markdown`（解析 + 渲染）、`RichBlock`/`RichInline`（块模型，含 `Math` 变体）、`render_blocks`/`render_blocks_with`/`render_blocks_with_svg`、`CodeBlock`；文档大纲 `extract_headings`/`Heading`（级别 / 文本 / 源码区间 / 锚点 slug）；脚注引用 `RichInline::FootnoteRef`（`[^label]` 标记按链接色渲染）；公式管线 `render_latex_svg`/`latex_image`/`LatexImage`（`latex` feature：ratex 解析 → 排版 → SVG（字形转路径）→ usvg 光栅化；`$...$` 行内 / `$$...$$` 展示，失败降级为源码文本）；图表管线 `render_mermaid_svg`/`mermaid_image`/`is_mermaid_language`（`mermaid` feature：自维护的 `mermaid-renderer` → SVG → usvg；` ```mermaid ` 围栏自动成图，配色跟随主题深浅，失败降级为代码块）；任务列表渲染真复选框（勾选填充主色 + 文本删除线变暗） |

`prelude` 含：`ActiveTheme`、`ElementExt`、`InteractiveElementExt`、`Selectable`、
`Sizable`、`StyledExt`、`FluentBuilder`。

### 平台 trait 自有 API（platform.rs）

`PlatformWindow`：`hide`、`set_mouse_passthrough`、`set_position`、
`set_titlebar_visible`、`set_input_region`、`request_attention`、
`get_raw_handle`（仅 Windows，后端 `open_window` 登记 HWND 用）、
`show_native_menu`（OS 原生弹出菜单，`Window::show_native_menu` 包装；Windows 走
`TrackPopupMenuEx` + `TPM_RETURNCMD`，macOS 走 `NSMenu popUpMenuPositioningItem:`，
两者都在前台执行器任务里做模态循环、结果经 `oneshot::Receiver<SharedString>` 回传。
**trait 默认实现返回 `None`** —— Linux 没有能承载应用自定义项的原生弹出菜单协议
（托盘菜单是进程外 DBus `com.canonical.dbusmenu`，`show_window_menu` 带不了我们的菜单项），
调用方收到 `None` 应回退到框架自绘的 `PopupMenu` / `ContextMenu`）。
`Platform` 约 35+ 自有方法：托盘 8 件套、全局热键、通知、电源、权限（统一走
`check_permission` / `request_permission`，类别见 `PermissionType`）、
网络状态、系统信息、Dock 菜单、`reduce_motion_enabled`（系统「减少
动态效果」，四平台各自读取，核心层每次建窗同步一次）；
另 `WindowOptions.mouse_passthrough`、`WindowKind::Overlay`、Mica 材质、
`tray.rs` / `single_instance/mod.rs`。

**加 `Platform` 方法必须同时加 `App` 包装 + 一个真实调用点**（示例或核心逻辑）。
`App::platform` 是私有字段，没有 `App` 包装的能力应用层一行都调不到 ——
`set_keep_alive_without_windows`（存了没人读）与 `os_info`/权限查询（实现了没人调）
两起缺陷都是这一条没做到导致的。权限类能力统一走
`App::check_permission(PermissionType)` / `request_permission(kind)`，不要再为单个类别加特例方法。

### rgpui-windows 特有

托盘（`tray.rs`）、NCHITTEST 鼠标穿透（`events.rs`）、Mica（`window.rs`）、
自启动（`auto_launch.rs`）、焦点窗口查询、9 个 `WM_USER` 自定义消息。
DComp 以 `CreateTargetForHwnd(hwnd, false)` 创建，子 HWND（如 WebView2）显示在
DComp 内容之上——改回 `true` 会遮挡 WebView。

### 完整性检查清单（重构/提交前）

1. `cargo check --workspace` 通过
2. `mouse_passthrough`（`WindowOptions`/`WindowParams`）、`WindowKind::Overlay`、
   Mica 变体、`tray.rs` / `single_instance/mod.rs` 都在
3. `Platform` / `PlatformWindow` 自有方法都在（对照上表）
4. `tray`、`desktop_pet`（`_3d`）、`hello_mobile` 示例可编译
5. 中文注释未被删除；无 `#[allow(dead_code)]`
6. 组件子系统目录都在（`form input_ui menu dialog list table tabs title_bar elements/scroll`）
7. 应用套件基座模块都在（`commands.rs`（核心）/ `ribbon.rs` / `keytips.rs` / `qat.rs` /
   `mini_toolbar.rs` / `backstage.rs` / `viewport.rs` / `guides.rs` / `formula_bar.rs` /
   `sheet_grid.rs` / `page_view.rs` / `object_toolkit.rs` / `control_channel.rs` / `mcp.rs`），且
   `ribbon`、`viewport`、`spreadsheet`、`document`、`control-channel` feature 开关两侧都能编译
8. `crates/rgpui-ui`、`rgpui-tokio` 等旧 crate 未复活；`rgpui-markdown` 在，
   `pulldown-cmark = "0.13"`
9. feature 组合按需通过：`charts,effects,qr-code` / `tokio` / `control-channel` / `webview` /
   `screen-capture`（吸管，Windows 本地验证）/ `dom-backend`（+ `cargo test -p rgpui-dom`）/
   `bench`（`cargo check -p rgpui --features bench`，示例内已无 criterion 基准）/ `ribbon,viewport` /
   `spreadsheet` / `document` / `rgpui-markdown` 的 `latex`（公式）、
   `mermaid`（图表）、`syntax-highlight`（代码高亮）/ `tree-sitter-*`（`tree-sitter`
   地基自带 Rust grammar，另有 16 个语言 feature：json/toml/javascript/typescript/
   python/bash/go/c/cpp/c-sharp/java/ruby/php/css/html/yaml）
10. `cargo publish -p rgpui --dry-run --registry crates-io` 通过；发版前对**全部**
    `publish = true` 的 crate 各跑一次 dry-run（它按 registry 版本解析 path 依赖，
    能抓到 crate 之间的发布顺序问题，见 docs §八十）：先 `rgpui`、后消费方，
    反过来发会让上游编译不过、只能 yank 补救
11. 发布要求无 dev 循环依赖（测试放消费方 `tests/`，见 1.1.1 教训）
12. 命令清单 gate 通过（`CommandRegistry::validate()` 为空）；改控制通道 / MCP 后跑
    `cargo test -p rgpui --features control-channel --lib` 与
    `cargo test -p showcase --bin automation` 与 `--bin app_suite`（套件基座整合示例）
13. 长列表（>100 行）用 `uniform_list`（等高）或 `v_virtual_list`（不等高），
    不得逐行 `div` 全量渲染；`uniform_list` 必须 `.h_full()` / `flex_grow()` 撑满
    确定高度的父容器（否则整块不渲染）。实测与写法见
    `skills/rgpui/references/scroll.md`「长列表：虚拟化是默认选择」
14. 仓库级守卫通过：`cargo test -p rgpui --test guards`（`crates/rgpui/tests/guards.rs`）。
    它校验文档围栏（doctest 会跑的 crate 禁止 ` ```ignore ` / ` ```no_run `）、
    `AGENTS.md` 组件索引 ↔ `examples/showcase/coverage.toml` ↔ 实际模块与 bin、
    `examples/*/Cargo.toml` 的 `required-features`、内置图标清单，以及三条新增门禁：
    `Platform`/`PlatformWindow` 每个非测试方法都要有真实调用点（否则应用层调不到）、
    生产代码与示例禁止 `todo!`/`unimplemented!`、`prelude` 不得与 crate 根
    同名不同源地重导出（已知例外登记在守卫白名单里并写明理由）。改组件索引、覆盖表、
    示例 bin、文档示例或平台 trait 后必须跑。
15. 移动端：`rgpui-android` 为实际后端，`rgpui-ios` 仅为 0.0.1 占位 crate，
    不参与 `rgpui-platform` / CLI 生成模板 / 示例的依赖解析；`rgpui-platform::mobile`
    的 `TargetPlatform` 分支齐全，`hello_mobile` 可 check；
    扩展新平台照 `docs/mobile/mobile-dev-plan.md` §7.3 加 crate（不塞单 crate）

## Web/WASM 开发

前置：nightly 工具链 + `wasm32-unknown-unknown` + `rust-src` + `trunk`。
Web 示例是独立子 crate（含 `index.html`、`trunk.toml`、`.cargo/config.toml`、
`rust-toolchain.toml`），入口模式：`#![cfg_attr(target_family = "wasm", no_main)]` +
`#[wasm_bindgen(start)]` 中先调 `rgpui_platform::web_init()`。

限制：剪贴板 None、文件对话框/托盘/原生菜单不可用、tree-sitter 不可用、图标 CDN 下载。
原生文本能力：`dom-backend` feature + `set_dom_layer_enabled(true)`（见
`docs/web-dom-backend-usage.md`，`hello_web` 与 `rgpui_story` 已开启）。

## 代码规范

- 所有函数中文注释（`///` 公开 API，`//` 内部逻辑），不写英文注释。
- **改了公开 API 就同步改 `skills/rgpui/references/`**：技能是 AI 编码时唯一能被自动
  加载的 API 地图，`readme.md` 面向人类、`AGENTS.md` 面向约束，三者口径不一致时
  AI 会照着过期的签名写代码。技能里每个符号都要能在源码里 grep 到（1.6 审查就抓到
  `components.md` 把 `ColorPickerState` 写成不存在的 `ColorPicker`、
  `treemap::{Treemap, TreemapItem}` 之类的「宣称的类型」）。

## AI 编码技能（skills/rgpui）

`skills/rgpui/SKILL.md` 是路由表（按主题指向 `references/*.md`，1.6 从 45 篇扩到 54 篇）。
**仓库根的 `skills/` 本身不是 CLI 的扫描路径**，所以它不会被自动加载；本仓以
Qoder 插件形式暴露（清单 `.qoder-plugin/plugin.json`，`"skills": "./skills/"`，
插件名 `rgpui` 与目录名一致）：

```bash
# 先自检清单与技能目录（只读，不写用户配置）：
qodercli plugins validate .
# 安装（--scope 可选 user 全局 / project 随仓库共享 / local 个人不提交）：
qodercli plugins install C:\code\rgpui_workspace\rgpui --scope user
```

改过 `SKILL.md` 或 `references/*.md` 后，重跑同一条 `plugins install` 即为刷新
（本地目录安装不走 `plugins update`，那条是给 marketplace 源用的）。

想让某个项目走**项目级**发现，可建目录联接 `.qoder\skills` → `skills`
（`mklink /J` 即可，无需管理员权限）。注意 `.gitignore` 里现有 `.qoder/` 一条
会让 `--scope project` 的落地文件与联接都进不了仓库 —— 要团队共享技能就先把
需要提交的那部分从 `.qoder/` 整目录豁免出来。

调用口径：CLI 只把 frontmatter 的 `name` + `description`（≤1024 字符）常驻，
命中描述才展开 `SKILL.md`，`SKILL.md` 里的相对链接再按需展开单篇 reference
（渐进披露）；手动入口是 `/rgpui`。所以 **`description` 要覆盖全部任务面**，
路由表的「何时加载」列要写具体的类型名/命令，agent 是靠这些词决定读哪篇。
