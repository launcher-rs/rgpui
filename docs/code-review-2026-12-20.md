# rgpui 代码全面审查报告（2026-12-20）

审查对象：`feat/1.9.0` 分支，HEAD `86d7adb7`（已推送，与 origin 同步）。
代码规模：18 个 crate + 15 个 examples，771 个 `.rs` 文件，约 37.8 万行。
审查方式：全量编译/测试/clippy + Android target 单独 check + 静态模式扫描 + 关键路径人工走查。

---

## 一、验证结果总览

| 项目 | 命令 | 结果 |
|---|---|---|
| 全量编译 | `cargo check --workspace --all-targets` | ✅ 通过（0 错误） |
| 全量测试 | `cargo test --workspace` | ✅ 全部修复后 1866 passed / 0 failed、0 挂起（修复前 1806 passed、5 个 GPU 测试挂起，见 P1-1） |
| clippy 门禁 | `cargo clippy --workspace --all-targets -- -D warnings` | ✅ 通过（0 错误）；修复后 `cargo clippy -p rgpui-wgpu/-p rgpui-cli --all-targets ... -- -D warnings` 亦通过 |
| Android 编译 | `cargo check -p rgpui-android -p rgpui-wgpu --target aarch64-linux-android` | ✅ 通过（修复 P2-2 后 0 warning） |
| CLI 测试 | `cargo test -p rgpui-cli` | ✅ 86 passed / 0 failed（含 4 个新增 doctor 测试） |
| GitHub CI | PR #104（`feat/1.9.0`） | ✅ 6 个 job 全绿（android-apk / check×3 / wasm / hygiene），见「五、CI 回归修复」 |

初次审查未改动源码；审查用的临时 `target/android-audit`、`target/linux-audit`、`target/android-p2-check` 已清理。

> **修复记录（2026-12-20）**：P1-1、P1-2、P2-1、P2-2、P2-3 已修复并验证，详见各条目的「修复」段落；这批已提交（`109dbac1`）并推送。之后又修复了 CI 回归（`bfc27a20`，见第五节）并推送。只剩 P2-4（提交信息，需强推权衡）与 P3-1（长期项）。

## 五、CI 回归修复（2026-12-20）

推送审查修复后，GitHub CI 的三平台 `check` job 全部失败在同一步：`cargo check -p showcase --all-features`，报 `unresolved import rgpui_platform::application`。

- **根因**：这是 TUI feature 拆分的遗留。workspace 根把 `rgpui-platform` 设为 `default-features = false`，而 `application()` / `current_platform()` 被 `#[cfg(any(feature = "desktop", ...))]` 门控。showcase 与 webview_example 用 `rgpui-platform.workspace = true` 却没声明 `desktop`；平时 `--workspace` 全量构建靠 rgpui-3d 引入的 `desktop` feature 合并才通过，CI 单独 `-p` 编译时该 feature 缺席，`application()` 被 cfg 掉。
- **修复**：`examples/showcase/Cargo.toml` 与 `examples/webview/Cargo.toml` 显式声明 `rgpui-platform = { workspace = true, features = ["desktop"] }`。
- **验证**：本地 `cargo check -p showcase --all-features`、`cargo clippy -p webview_example --features webview -- -D warnings` 均通过；推送后 PR #104 的 6 个 job 全部通过（19m26s）。

> 另：`rgpui-video` 的 CI 从启用起（12-16）就全部失败在 checkout 阶段——`launcher-rs/ruzora` 是私有仓库，默认 `GITHUB_TOKEN` 无权跨仓库 checkout，仓库未配置任何 Actions secrets。此项经确认暂不处理；解决需配置有 repo 权限的 PAT secret 或 GitHub App token。

---

## 二、发现清单

### P1（应修）

#### P1-1　无 GPU 环境下 5 个 GPU 测试挂起，导致 `cargo test --workspace` 无法完成
- **位置**：`rgpui-wgpu` 的 `wgpu_atlas::tests::{before_frame_skips_uploads_for_removed_texture, remove_deallocates_tile_space_for_reuse}`、`wgpu_context::tests::headless_render_smoke_or_observable_skip`、`wgpu_headless::tests::destroy_gpu_context_is_idempotent_and_blocks_rendering`、`wgpu_renderer::tests::same_device_wgpu_texture_surface_renders_red_pixels`。
- **现象**：本机（Windows，无可用 GPU）这 5 个测试均 `has been running for over 60 seconds`，90 秒后仍无进展，全量测试被迫中止。其余 1806 个测试全通过。
- **根因**：测试通过 `headless_renderer_or_skip` → `WgpuRenderer::new_headless` → `WgpuContext::new_headless` 走 `select_adapter_and_device`，以 `Backends::VULKAN | GL` 枚举适配器并做实测表面配置。无 GPU 或软件适配器初始化慢时，`request_adapter` 没有超时保护，阻塞测试线程。
- **影响**：无 GPU 的开发机/CI 上 `cargo test --workspace` 会挂起；测试设计意图是"无 GPU 就跳过"，但实际卡住而非跳过。
- **建议**：给 adapter 选择加超时（如 `tokio::time::timeout` 包裹 `block_on` 的适配器请求），超时即按 skip 处理；或提供 `RGPU_SKIP_GPU_TESTS=1` 环境变量在测试入口直接短路。注意这与最近提交无关，是既有测试基建问题。
- **修复（已完成）**：深入定位后发现两个独立根因，均非单一超时问题：
  1. **并发 adapter 竞争**：5 个测试在同一测试二进制里并发调用 `request_adapter`/`request_device`，无独显/WARP 环境下互相竞争导致集体挂起。单线程跑（`--test-threads=1`）2 秒即完成，证实是并发而非死锁。修复：`wgpu_context.rs` 加全局 `GPU_INIT_LOCK`（`Mutex`）串行化适配器/设备初始化，抽出 `gpu_init_guard()` 供生产路径与测试辅助共用；`wgpu_atlas::test_device_and_queue()` 也接入同一把锁（它原本绕过 `WgpuContext` 直接请求适配器）。锁在拿到设备后立即释放。
  2. **测试平台假设错误**：`wgpu_renderer::tests::same_device_wgpu_texture_surface_renders_red_pixels` 测的是 Linux/Android 的 `WgpuTexture` surface 快路径（文档注释也这么写），但整个 `tests` 模块无 cfg 门控；Windows 上 `draw_surfaces` 跳过所有 surface，读回全透明导致必然失败。修复：整个 `tests` 模块加 `#[cfg(any(target_os = "linux", target_os = "android"))]` 门控。
- **验证**：`cargo test --workspace` 从 8 分钟仍挂起 → 1m51s 完成，1861 passed / 0 failed / 0 挂起；针对性 `cargo test -p rgpui-wgpu --lib --features test-support` 30 passed / 0 failed（1.22s）。

#### P1-2　Linux 平台 `with_render_device` 用裸 `borrow()`，paint 期重入会 panic
- **位置**：`crates/rgpui-linux/src/linux/wayland/window.rs:2096` 与 `crates/rgpui-linux/src/linux/x11/window.rs:2409`。
- **问题**：两处都用 `self.0.state.borrow()`（`RefCell::borrow()`），若同一窗口状态正被 `borrow_mut()`（绘制期常见）占用，会直接 panic。而该方法的调用时机恰恰是"paint 期借出设备"，存在重入路径。
- **对比**：Windows 的 `with_render_device`（`crates/rgpui-windows/src/window.rs:1186`）专门用 `try_borrow()` 并注释"渲染器可能已被 borrow（回调里再次触发借出），把设备忙转成可恢复错误，而不是 panic"。最近 Android 提交（`8d4782f7`）也用 `try_lock()` 并声明"对齐契约，绝不 panic"。
- **影响**：Linux 上视频等外部生产者若在绘制回调链里借设备，可能触发双重借用 panic；与 Windows/Android 的跨平台契约不一致。
- **建议**：Linux 两处改用 `try_borrow()` + `map_err` 返回可恢复错误，与 Windows/Android 对齐。
- **修复（已完成）**：Wayland、X11 两处 `with_render_device` 均改为 `try_borrow().map_err(|_| anyhow!("...设备忙..."))?`，把双重借用转成可恢复错误，与 Windows 的 `try_borrow`、Android 的 `try_lock` 契约对齐。
- **验证**：`self.0.state` 确为 `Rc<RefCell<...>>`（`WaylandWindow::borrow()` 即此路径），`anyhow!` 宏在该 crate 已有大量既有用法；改动文件通过 rustfmt。本机 Windows 无法交叉编译 Linux（`x86_64-linux-gnu-gcc` 缺失、WSL 不可用），该改动将由 CI 的 `ubuntu-24.04` job 验证。

### P2（建议修）

#### P2-1　`rgpui doctor plugin` 校验失败仍返回退出码 0，与"门禁"定位不符
- **位置**：`crates/rgpui-cli/src/render.rs:117` 的 `doctor_plugin`，无论 failed 多少都 `Ok(())`；`main.rs:28` 直接返回该结果。
- **问题**：规范 §9（`rgpui-video/docs/plugin-platform-spec.md:244`）称校验器是"防漂移的门禁"，但 CI 里 `rgpui doctor plugin ... && cargo build` 这类用法不会因校验失败而阻断。
- **建议**：增加 `--strict` 参数（或反过来 `--no-fail` 保留诊断用途），strict 下有失败返回非零退出码；规范里写清两种用法。
- **修复（已完成）**：`doctor plugin` 新增 `--strict` flag。`render::doctor_plugin(root, strict)` 在有未通过项且 strict 时 `anyhow::bail!`（`main` 返回 Result 自动转成非零退出码）；默认仍恒为 0、仅诊断。`cli.rs` 加两个单测锁 flag 解析与默认值；规范 §9（`rgpui-video/docs/plugin-platform-spec.md`）补 strict 用法与 CI 示例。
- **验证**：端到端用真实 CLI 跑组件——干净组件默认/strict 均退出 0；注入 README 矩阵漂移后默认退出 0（仅诊断）、strict 退出 1（门禁生效）。

#### P2-2　`rgpui-android` 存在未使用依赖 `android_logger`
- **位置**：`crates/rgpui-android/Cargo.toml:39`（`[target.'cfg(target_os = "android")'.dependencies]`）。
- **现象**：Android target check 报 `warning: unused dependency android_logger`，全 crate 无任何 `.rs` 引用它。
- **建议**：若日志初始化已改用 `android-activity` 自带能力，删除该依赖；若计划使用则在代码中接入。
- **修复（已完成）**：确认 `rgpui-android` crate 内无任何 `android_logger` 引用（只用 `log::` 宏；logger 后端由宿主 App 的 `android_logger::init_once` 初始化），从 `crates/rgpui-android/Cargo.toml` 删除该依赖，`Cargo.lock` 同步移除一行。
- **验证**：`cargo check -p rgpui-android --target aarch64-linux-android` 通过且 0 warning。

#### P2-3　doctor 校验器的 CI 证据检查是纯文本扫描，注释里的 target triple 会造成假阳性
- **位置**：`crates/rgpui-cli/src/doctor_spec.rs:367` 的 `ci_hints`，只要 `ci_text.contains(hint)` 就算通过。
- **现象**：`rgpui/.github/workflows/ci.yml:152` 的注释里有一行 `# cargo check ... --target aarch64-linux-android`，即使真正 job 的 `targets:` 被删掉，校验器仍会因注释里的 triple 判 Android CI 通过。
- **说明**：规范 §9 已声明 cfg 检查是粗粒度、evidence 只查文件存在，但 CI 这一项的"注释假阳性"未纳入已知边界。
- **建议**：至少跳过 YAML 注释行后再匹配（逐行 `trim_start().starts_with('#')` 过滤），降低假阳性。
- **修复（已完成）**：`doctor_spec.rs` 新增 `strip_yaml_comments()`，构建 `ci_text` 时过滤整行注释（行首空白后为 `#`），保留行内注释前的真实配置；加 2 个单测覆盖"注释 triple 被过滤"与"行内注释前配置保留"。
- **验证**：把组件 CI 里两处真实 android target 改成注释后，doctor 正确报 `❌ CI 背书 android 未见编译门禁`（修复前会因注释里的 triple 误判通过）。

#### P2-4　提交信息含字面 `\n\n`（已推送）
- **位置**：`86d7adb7` 的 commit body（`git log -1 --format=%B` 可见字面 `\n\n` 文本而非换行）。
- **原因**：提交时 PowerShell here-string 的转义未还原。
- **建议**：纯显示问题，不影响代码。因已推送，如需修正需 `commit --amend` + 强推，请自行权衡；后续提交用文件方式（`-F`）传 message 可避免。

### P3（长期改进）

#### P3-1　unsafe 块 SAFETY 注释覆盖率约 20%，与 AGENTS.md 明文约定不符
- **数据**：生产代码 1148 个 `unsafe {}` 块，仅 235 个（20%）在前 3 行内有 `SAFETY` 注释；缺口集中在平台后端（`rgpui-macos/src/window.rs` 124、`rgpui-windows/src/directx_renderer.rs` 110、`direct_write.rs` 94、`rgpui-windows/src/window.rs` 79）。
- **约定**：`AGENTS.md:77` 明确要求"`unsafe` 块逐个写 `// SAFETY:` 前置条件"。
- **说明**：平台后端大量是 objc/windows crate 的常规 FFI 调用，逐块写注释成本高；但既然是项目明文约定，建议按"高风险 unsafe（裸指针、生命周期延长、别名）优先，纯 FFI 调用批量豁免"的策略渐进补齐，并在 clippy 配置里对纯 FFI 路径放宽。
- **数据**：生产代码 unwrap 261 处、expect 175 处、`.ok()` 丢弃 175 处；`clippy.toml` 已允许测试代码用 unwrap/expect/panic，生产代码按模块渐进收紧（`rgpui.rs` 里带 `#[deny(clippy::unwrap_used)]` 的模块），属已知技术债，非本次回归。

---

## 三、做得好的地方

1. **安全**：归档解压（`crates/rgpui/src/util/archive.rs`）的路径穿越防护到位——`archive_path_is_normal` 只放行 Normal/CurDir 组件，拒绝 `..` 与绝对路径，且有逃逸测试覆盖；Unix 分支剥离 setuid/setgid/sticky 权限位。
2. **契约清晰**：`SurfaceProducer` trait 的 last-good 语义（`None` 表示本帧无新画面、沿用上一帧）文档完整，降级路径不 panic。
3. **错误处理**：`entity_map.rs` 的 11 处 panic 都是有意的契约/不变量断言，均带 `#[allow(clippy::panic)]` 与说明原因的注释，不是失控的 panic。
4. **跨平台接缝**：最近三个提交（Android `with_render_device`、`WgpuTexture` surface 采样、doctor 校验器）代码逻辑自洽，Android target 实编译通过，doctor 校验器单测覆盖充分。
5. **门禁完善**：CI 用 `clippy -D warnings` 全量门禁，测试代码与生产代码的 lint 策略分离，feature 组合也单独跑 clippy。

---

## 四、修复优先级建议

| 优先级 | 事项 | 影响面 | 状态 |
|---|---|---|---|
| 高 | P1-1 GPU 测试挂起 | 无 GPU 环境无法跑全量测试 | ✅ 已修复 |
| 高 | P1-2 Linux `with_render_device` panic 风险 | Linux 视频/外部纹理生产者 | ✅ 已修复 |
| 中 | P2-1 doctor 退出码 | 作为 CI 门禁时失效 | ✅ 已修复（--strict） |
| 中 | P2-2 未使用依赖 | Android CI warning | ✅ 已修复 |
| 中 | P2-3 CI 注释假阳性 | 校验器可信度 | ✅ 已修复 |
| 低 | P2-4 提交信息 | 仅显示 | 待权衡（已推送，需强推） |
| 低 | P3-1 SAFETY 注释 | 长期可维护性 | 长期项 |

P1 + P2-1~3 已按上表修复并验证，改动 10 个文件（均未提交）：

**P1 批次（5 文件）**
- `crates/rgpui-wgpu/src/wgpu_context.rs`：新增 `GPU_INIT_LOCK` + `gpu_init_guard()`，串行化适配器初始化
- `crates/rgpui-wgpu/src/wgpu_atlas.rs`：`test_device_and_queue()` 接入串行锁
- `crates/rgpui-wgpu/src/wgpu_renderer.rs`：surface 测试模块加 Linux/Android cfg 门控
- `crates/rgpui-linux/src/linux/wayland/window.rs`、`x11/window.rs`：裸 `borrow()` 改 `try_borrow()`

**P2 批次（5 文件）**
- `crates/rgpui-cli/src/cli.rs`：`doctor plugin --strict` flag + 2 个单测
- `crates/rgpui-cli/src/render.rs`：`doctor_plugin` strict 模式失败返回 Err
- `crates/rgpui-cli/src/doctor_spec.rs`：`strip_yaml_comments()` 过滤 CI 注释假阳性 + 2 个单测
- `crates/rgpui-android/Cargo.toml`：删除未使用 `android_logger` 依赖
- `Cargo.lock`：同步移除依赖；`rgpui-video/docs/plugin-platform-spec.md`（另一仓库）补 strict 用法文档
