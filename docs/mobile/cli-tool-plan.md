# `cargo rgpui` CLI 工具（实现状态与规划）

> 本文记录 CLI 的**当前实现状态**和**下一阶段规划**。面向使用者的命令参数与示例见
> [`cli-guide.md`](cli-guide.md)。

## 目标

为 rgpui 提供**统一的一站式 CLI**：多平台（Android / iOS / Windows / Linux / macOS）环境检查、
构建与部署，以及桌面热更新；将 NDK/SDK 的多步配置自动化为单命令操作，同时管理框架胶水文件
的生成与同步，避免应用项目手工复制漂移。

> **2026-12-07 架构调整**：原 `rgpui-cli`（移动端）与 `rgpui-dev`（热更新）已合并为单一 crate
> `crates/rgpui-cli`，统一 bin `rgpui`。命令按平台分组，热更新收进 `rgpui dev`。
> 平台通过 `Platform` trait 接入（`src/platform.rs`），注册表在 `src/platforms/mod.rs`——
> **新增平台 = 加一个模块 + 注册一行**，命令树由 clap builder 动态生成。

## 子命令

### 顶层公共命令

```bash
rgpui doctor [platform]              # 环境检查；不指定平台则检查全部（android/ios/windows/linux/macos）
rgpui new <name> [--package-prefix P] [--version V]  # 创建项目
rgpui config show                    # 显示生效配置
rgpui config init                    # 生成 rgpui.toml
rgpui dev <子命令>                   # 桌面热更新（serve / patch / symbols / jump ...，见 docs/own-cli.md）
```

### 平台命令（按平台分组）

```bash
rgpui android doctor | build [--release] [--target ABI] | run | install | init | sync
rgpui ios     doctor | build | run          # build/run 规划中，doctor 已可用
rgpui windows doctor | build [--release] [--target triple] | run
rgpui linux   doctor | build [--release] [--target triple] | run
rgpui macos   doctor | build [--release] [--target triple] | run
```

> 兼容说明：旧文档里的 `cargo rgpui build/install/run`（不带平台）统一改为
> `cargo rgpui android build/install/run`。

### 已实现（基础）

```bash
cargo rgpui android init [--force]               # 已有项目补 Android 目标
cargo rgpui android sync [--dry-run] [--migrate-package]  # 同步框架胶水 Java 文件
```

### 规划中

```bash
cargo rgpui ios init                             # 预留
cargo rgpui ios sync [--dry-run]                 # 预留
```

## 1. `doctor`（已实现）

逐项检查并输出状态，失败项给出修复建议。当前检查 7 项：JDK、Android SDK、Android NDK、Rust target、cargo-ndk、llvm-strip、设备连接。详见 [`cli-guide.md`](cli-guide.md)。

## 2. `new`（已实现）

生成独立 rgpui 移动端项目骨架，模板源在 `crates/rgpui-cli/src/templates/android/`（`include_dir!` 内嵌）。

生成内容包括：
- Rust 入口：`Cargo.toml` / `src/lib.rs` / `src/main.rs`
- Gradle 工程：`build.gradle.kts` / `settings.gradle.kts` / `gradlew` / wrapper
- Manifest 与框架胶水 Java：`RgpuiInputActivity`、`RgpuiInputView`、`RgpuiInputConnection`、`RgpuiPermissions`、`RgpuiPermissionActivity`、`RgpuiPathPicker`、`RgpuiNotifications`

关键防错：`lib_name` 与 Manifest `android:value` 一致；`namespace == applicationId`；`abiFilters` 与配置一致；`minSdk` 与配置一致；模板文件存在性校验。

> 已知注意点：框架胶水 Java 文件属于 rgpui 管理的快照。应用升级 rgpui 版本后，当前需要手动同步或重新对照模板；P2 将提供 `android sync`。

## 3. `config show/init`（已实现）

三层配置，优先级 `CLI 参数 > 项目 ./rgpui.toml > 全局 <config-dir>/rgpui/config.toml > 内置默认`。字段与默认值见 [`cli-guide.md`](cli-guide.md)。

## 4. `build/install/run`（已实现）

- `build`：`cargo ndk` → `llvm-strip`（可关）→ `gradlew assembleDebug/Release`
- `install`：build + `adb install -r -d`
- `run`：install + force-stop + `am start` + `logcat -s <crate>`

包名从 `android/app/build.gradle.kts` 的 `applicationId` 读取，debug 追加 `applicationIdSuffix`。

## 5. P2：现有项目接入与胶水同步（已实现基础）

### 问题

- `new` 只适合新项目；已有项目（如 rukit-gpui）接入 Android 需要手工复制模板、改包名/lib name、对齐 manifest。
- rgpui 升级后，框架胶水 Java（`launcher.rgpui.*`）可能变化；当前只能手工复制，容易漏文件或与模板漂移。
- 应用自定义代码和框架胶水混在同一 `android/` 目录，升级时需要明确边界。

### 计划

| 命令 | 说明 |
|---|---|
| `cargo rgpui android init` | 在已有 Rust 项目中生成 Android 目标目录；检测 Cargo.toml/lib name/applicationId；生成或补齐 Gradle、Manifest、胶水 Java。 |
| `cargo rgpui android sync` | 同步框架管理的胶水文件和约定片段；默认显示 diff，`--dry-run` 只预览，`--force` 才覆盖已修改胶水（需谨慎）。 |

### 胶水边界

框架管理（可同步）：
- `android/app/src/main/java/launcher/rgpui/Rgpui*.java`
- Manifest 中 rgpui 必需组件声明（由 CLI 检查/提示）
- Gradle/wrapper 基础约定片段

应用管理（不同步覆盖）：
- applicationId/签名/图标/应用名
- 应用自己的 Java/Kotlin、权限、Service/Receiver、第三方 SDK
- 业务 Rust 代码

## 6. P3：胶水分发与多平台（规划）

- **AAR 化**：将 `launcher.rgpui.*` Java 胶水发布为 Android AAR/Gradle 依赖，减少应用仓库中的复制源码；模板只保留最小壳工程。
- **iOS init/sync**：提供 iOS 目标初始化与胶水同步，形式视 iOS 平台实现成熟度而定（Swift Package / xcframework / 模板）。
- **鸿蒙预留**：遵循同样的 init/sync/胶水边界模型。

## 7. 插件系统（后置）

暂不做 Flutter 式完整插件系统（插件注册、平台通道、打包协议、生态分发）。原因：rgpui 平台能力仍在快速演进，过早引入插件基础设施成本高且 API 易反复。

当前替代路径：
1. 通用能力进入 `Platform` trait / `App` API。
2. 应用私有原生能力走“自定义原生扩展”模式（应用自己的 Java/Kotlin/ObjC/Swift + JNI/FFI + Rust），见 [`android-guide.md`](android-guide.md)。
3. 框架胶水通过 CLI sync/AAR 分发，避免复制漂移。

待核心能力、胶水分发、init/sync 稳定后，再评估是否需要插件系统。

## 技术实现

### crate 结构

```text
crates/rgpui-cli/
├── Cargo.toml                 # bin: rgpui
├── src/
│   ├── main.rs                # clap 入口 + 子命令分发
│   ├── adb.rs                 # adb 查找与执行封装
│   ├── config.rs              # 三层配置加载、合并、默认值、config show/init
│   ├── doctor.rs              # 环境检查
│   ├── new.rs                 # 项目生成（模板 + 防错校验）
│   ├── build.rs               # cargo ndk + strip + gradlew 编排
│   ├── install.rs             # adb install + 包名解析
│   ├── run.rs                 # am start + logcat
│   └── templates/android/     # 内嵌模板（Rust / Gradle / Java）
```

### 实现优先级

| 阶段 | 子命令/能力 | 状态 |
|------|-------------|------|
| P0 | `doctor` | ✅ |
| P0 | `new` | ✅ |
| P0 | `build` | ✅ |
| P1 | `install` | ✅ |
| P1 | `run` | ✅ |
| P1 | `config show/init` | ✅ |
| P2 | `android init` | ✅（基础） |
| P2 | `android sync` | ✅（基础，含 --migrate-package） |
| P3 | AAR 化胶水分发 | 规划 |
| P3 | `ios init/sync` | 规划 |
| 后置 | 插件系统 | 后置评估 |

## 测试

1. `cargo rgpui doctor` 本机跑通（7 项全绿）。
2. `cargo rgpui new <tmp>` 生成项目，`build` 构建成功。
3. `install` / `run` 在真机/模拟器完成安装、启动、logcat。
4. 主机单测：包名解析（`extract_gradle_string`）、配置合并、模板校验。
5. P2 落地后补充：`android init` 在已有项目生成、`android sync --dry-run` diff、胶水覆盖保护。