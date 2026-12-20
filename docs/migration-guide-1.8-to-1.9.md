# 1.8 → 1.9 迁移指南（库 API 兼容，工具链与 feature 有调整）

1.9.0 的库公开 API 向后兼容，大多数应用**不需要改业务代码**。需要动手的是三类：
`rgpui-platform` / `rgpui` 的 feature 拆分、热更新与编辑守卫的工具链收敛、Android 宿主工程模板升级。
本指南按「必改 → 按需 → 新增能力 → 行为注记」组织，完整变更清单见 [`CHANGELOG.md`](../CHANGELOG.md)
的 `[1.9.0]` 段。

---

## 一、必须检查的 feature 变化

### 1. `rgpui-platform` 新增 `desktop` feature（默认开启）

默认依赖不变（`default` 仍含 `desktop`），所以普通 `rgpui-platform = "1.9.0"` 无需改动。
但如果你写过 `default-features = false` 或 `--no-default-features`，同时在桌面构建：

```toml
# 报错示例：cannot find function `application` in crate `rgpui_platform`
rgpui-platform = { version = "1.9.0", default-features = false }
```

需要显式开启 `desktop`（`showcase`、`webview_example`、`docs/rgpui-docs` 都已按此调整）：

```toml
# 桌面 / 非 wasm 目标
[target.'cfg(not(target_family = "wasm"))'.dependencies]
rgpui-platform = { version = "1.9.0", default-features = false, features = ["desktop"] }

# wasm 目标保持关闭桌面依赖
[target.'cfg(target_family = "wasm")'.dependencies]
rgpui-platform = { version = "1.9.0", default-features = false }
```

纯终端（TUI）构建用 `--no-default-features --features tui`（完整图形协议）或 `tui-text`
（仅真字符 / ANSI，不拉 KGP / iTerm2 / Sixel 依赖），不再拉起 wgpu / X11 / Wayland。

### 2. `rgpui` 新增 `svg` feature（默认开启）

默认行为不变；关闭默认特性后不再隐式携带 SVG 光栅化栈（resvg / usvg / ttf-parser /
icu_properties），`SvgRenderer` 变为 stub（返回错误 / 空 mask，API 形状不变）。
需要渲染 SVG 时显式开启：

```toml
rgpui = { version = "1.9.0", default-features = false, features = ["svg"] }
```

### 3. TUI feature 拆分

- `rgpui-tui` 的 `kgp` / `iterm2` / `sixel` 改为默认开启的可选 feature，默认全开保持兼容；
  `default-features = false` 可裁掉全部图形协议，自动降级到 Text / ANSI。
- `rgpui-platform` 的 `tui` feature 用法不变（仍包含全部图形协议）；新增 `tui-text` 纯文本入口。

---

## 二、工具链（CLI）变更（有破坏）

安装统一 CLI：`cargo install rgpui-cli`（或 `cargo binstall rgpui-cli`；仓库内开发用
`cargo install --path crates/rgpui-cli`），二进制名 `rgpui`。完整命令见
[`docs/cli.md`](cli.md) 与第 17 章 [`rgpui-book/17-cli-guide.md`](rgpui-book/17-cli-guide.md)。

### 1. 编辑守卫并入 `rgpui dev`

- 独立 crate / bin `rgpui-hot-guard` 已删除，原 `rgpui-hot-guard watch` / `dev` 能力收进
  `rgpui dev serve` / `rgpui dev watch` / `rgpui dev jump`。
- dx 时代的一体启动器已移除；热更新开发改用 `rgpui dev serve`，仓库示例封装为
  `bash scripts/rgpui-dev.sh <bin> [port]`。
- 迁移：脚本里的 `rgpui-hot-guard ...` 替换为对应的 `rgpui dev ...` 子命令。

### 2. 框架级热更新接线

`auto_connect` / `#[ctor]` 自动连接已移除（加载补丁时会递归重连导致栈溢出），改为入口显式连接：

```rust
application().run(|cx: &mut App| {
    rgpui::theme::init(cx);
    rgpui::hot_reload::connect(); // 显式调用，且在 open_window 之前
    cx.open_window(…);
});
```

```toml
[features]
hot-reload = ["rgpui/hot-reload"] # 不要写进 [dependencies]，否则 release 也甩不掉
```

`connect()` 在非调试构建、未开 feature、无 devserver 环境变量时是空操作，可以长期保留。
旧的三个原型示例 `examples/hot_reload`、`hot_reload_abi`、`hot_reload_view` 已删除，
框架级方案是唯一实现；用法与边界见 [`docs/hot-reload.md`](hot-reload.md)。

### 3. 无头自检改走 `rgpui scene`

`rgpui-tooling` 保留为库；命令行入口统一为 `rgpui scene --tree / --snap / --script / --trace`，
默认转发给应用自己的 scene bin（可在 `rgpui.toml` 的 `[scene]` 段或 `--exe/--package/--bin` 指定）。
原先直接调用 tooling 示例 bin 的脚本需改为 `rgpui scene`。

### 4. `rgpui doctor plugin` 与退出码

新增 `rgpui doctor plugin [路径] [--strict]` 校验组件平台声明（`[package.metadata.rgpui]` schema=1）。
默认仍只诊断、返回 0；CI 门禁需显式加 `--strict`（有未通过项返回非零）。
`doctor` 其它子命令仍恒返回 0，脚本不能只看 `$?`。

---

## 三、Android 宿主工程升级

已有 Android 工程建议先预览再同步：

```bash
rgpui android sync --dry-run   # 预览框架胶水 Java 差异
rgpui android sync             # 同步（会覆盖胶水文件，注意备份自定义改动）
```

1.9.0 的模板变化（`rgpui new` 已内置，旧工程按需对齐，详见
[`docs/mobile/android-guide.md`](mobile/android-guide.md)）：

- Gradle 的 buildDirectory / jniLibs / projectcachedir 统一到仓库根 `target/android/`
  （APK 输出在 `target/android/app/outputs/apk/...`），根 `.gitignore` 补 `/target/`。
- `[lib].name` 建议改为 `<包名>_lib`（连字符转下划线），桌面 / Web 入口按 lib 名引用 crate，
  避免带连字符项目名生成非法 Rust 路径与 trunk lib/bin 同名冲突。
- `rgpui.toml` 默认 `[android] profile = "size"`；`Cargo.toml` 补 `[profile.release]` / `[profile.size]`。
- 模板新增退出按钮示例与 Activity 的 `exitApp()` JNI 方法；release 证书用
  `rgpui android keystore` 生成（写入 `android/<lib>-release.keystore` 与 `keystore.properties`）。
- `rgpui android build/run --release` 现在会正确向 cargo 传 `--release`（此前未指定 profile 时
  按 dev 编译导致包体偏大）；仅 dev 构建注入 `CARGO_PROFILE_DEV_DEBUG=0`。
- `quit_platform` 只置标记，事件循环退出后统一 finish Activity 并派发 `on_quit`；
  `App::active_window()` 在平台未上报时回退到最近激活且存活的窗口，修复单窗口幽灵窗口。

库侧新增的可选能力（旧代码无需修改）：`SavePath::with_target()` / `target()` 回传 SAF 目标标识，
`with_display_name()` / `display_name()` 回传另存框真实文件名，`InteractiveElement::keep_soft_keyboard()`
让工具栏触摸不收起软键盘。

---

## 四、新增能力（无需迁移，按需采用）

- **Web 平台 CLI**：`rgpui web doctor/build/run` 接入 trunk；`rgpui new` 自动生成 `index.html` /
  `trunk.toml`，`[lib].name` 与 bin 名分离避免 trunk artifact 冲突。
- **自适应组件**：`AppShell`、`AppBar`、`NavRail`、`NavDrawer`、`BottomNav`、`NavDestination`、
  `StyleFamily`（Material / Cupertino），示例 `examples/mobile_lab`。
- **终端后端 `rgpui-tui`**：六种渲染模式与纯文本构建（见第一节 feature 变化）。
- **文档内联编辑**：`rgpui::input_ui::{EditorInput, EditorMetrics}`，详见
  [`docs/editor-input-guide.md`](editor-input-guide.md) 与第 18 章。
- **编辑器长行与新宿主钩子**：`LongLineIndex`、按字节范围读 style runs、可见行样式提供者、
  宿主搜索匹配器与补全插入处理器、固定行 sticky scroll、缩进引导线等。
- **组件 API**：`SheetDelegate::sort_indicator` 列头排序箭头、`StyledImage::invert` / `sepia`
  图片反色与护眼滤镜。
- **外部 Surface / 视频互操作**：`SurfaceSource`（Linux dma-buf / Windows D3D12 共享纹理）、
  `SurfaceFramePool`、`SurfaceProducer`、`PlaybackClock`、`SurfaceInputMapper` 等；
  支持矩阵与明确不做的项见 [`docs/rgpui-book/16-release-1.9.0.md`](rgpui-book/16-release-1.9.0.md)。
- **控制通道 + MCP**：`control-channel` feature 默认关闭，用法与边界见 [`docs/mcp.md`](mcp.md)。
- **AI 编码护栏**：`scripts/agent-audit.py`、`scripts/verify-receipt.py`、`scripts/project-health.py`，
  约定见 [`AGENTS.md`](../AGENTS.md)。

---

## 五、行为注记（不破坏 API 但可观察）

- **Web 事件闭包重入**：DOM 事件监听器改为 `Fn` 闭包 + `Rc<RefCell>`，重入事件会被跳过而不是
  触发 wasm-bindgen panic；contextmenu 与 ResizeObserver 回调补重入守卫。
- **TUI 输入与交互**：可打印按键补齐 `key_char` 并派发给输入处理器；Ctrl+C 仅在未消费时兜底退出；
  滚轮方向统一（向上 / 向左为正，Shift+竖滚轮转横向）；主屏退出清屏并归位光标。
- **Android release 包体**：修正为真正的 release 编译后包体明显变小，属预期变化。
- **Linux `with_render_device`**：Wayland / X11 在设备忙时返回可恢复错误而不是 panic。
- **文档站**：`docs/1.1.0` ~ `docs/1.5.0` 历史归档已清理，现行文档以 `CHANGELOG.md` 与
  `docs/rgpui-book/` 为准。

---

## 六、迁移检查清单

```bash
# 1. 编译与 lint（与 CI 同口径）
cargo check --workspace --all-targets
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --offline -- -D warnings
cargo test --workspace

# 2. CLI 环境与平台声明（首次使用先安装：cargo install rgpui-cli）
rgpui doctor
rgpui doctor plugin --strict   # 组件仓库（[package.metadata.rgpui] schema=1）

# 3. Android 宿主工程（如适用）
rgpui android sync --dry-run
```

常见报错对照：

| 报错 | 原因 | 修法 |
|------|------|------|
| `cannot find function application in crate rgpui_platform` | 关闭了 `rgpui-platform` 默认特性但未开 `desktop` | 按第一节显式加 `features = ["desktop"]` |
| `SvgRenderer` 返回错误 / 空白 | 关闭默认特性后未开 `svg` | 加 `features = ["svg"]` |
| `rgpui-hot-guard: command not found` | 独立 bin 已并入 CLI | 改用 `rgpui dev serve/watch/jump` |
| 热更新不生效 | 仍依赖旧 `auto_connect` 或未显式连接 | 入口调用 `rgpui::hot_reload::connect()` 并开启 `hot-reload` feature |
| Android 包体异常偏大 | 旧模板/旧 CLI 按 dev 编译 release | 升级 CLI 并用 `--release` 重新构建，或 `profile = "size"` |
