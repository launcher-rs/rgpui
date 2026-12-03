# `cargo rgpui` CLI 工具（实现状态）

> 本文记录 CLI 的设计与**当前实现状态**。面向使用者的命令参数与示例见
> [`cli-guide.md`](cli-guide.md)。本文中的「计划」内容均已落地，仅保留作设计依据。

## 目标

为 rgpui 移动端开发提供一站式 CLI 工具，将 20+ 文件的手动配置和多步构建流程自动化为单命令操作。

## 子命令（已实现）

```bash
cargo rgpui doctor                              # 环境检查
cargo rgpui new <name> [--package-prefix P] [--branch B]  # 创建项目
cargo rgpui build [--release] [--abi ABI] [--no-strip]    # 构建
cargo rgpui install [--release] [--abi ABI] [--no-strip]  # 构建 + 安装
cargo rgpui run [--release] [--abi ABI] [--no-strip]      # 构建 + 安装 + 启动 + logcat
cargo rgpui config show                          # 显示生效配置
cargo rgpui config init                          # 生成 rgpui.toml
```

`--abi` 覆盖配置里的 `[android].abis`，`--no-strip` 覆盖 `strip = false`。
`new` 的 `--package-prefix` / `--branch` 覆盖配置对应字段。

## 1. `cargo rgpui doctor` — 环境检查

逐项检查并输出状态表。实际检查 7 项：

| # | 检查项 | 通过条件 |
|---|--------|---------|
| 1 | JDK | `java -version` 含 17/21/22/23/24/25 |
| 2 | Android SDK | `ANDROID_HOME`/`ANDROID_SDK_ROOT` 存在，含 `platform-tools/adb`、`platforms/android-34`、`build-tools/34.0.0`（或 `34`） |
| 3 | Android NDK | `ANDROID_NDK_HOME` 或 `$ANDROID_HOME/ndk/` 下有 NDK |
| 4 | Rust target | `rustup target list --installed` 含 `aarch64-linux-android` |
| 5 | cargo-ndk | `cargo ndk --version` 成功 |
| 6 | llvm-strip | NDK 的 `toolchains/llvm/prebuilt/<host>/bin/llvm-strip` 存在 |
| 7 | 设备连接 | `adb devices` 至少一台 `device` 在线 |

失败项标 ❌ 并给出修复建议命令。注：`run_cmd` 合并 stdout+stderr，修复过
`java -version` 只写 stderr 导致永远判空的问题。

## 2. `cargo rgpui new <name>` — 创建项目

### 输入
- 项目名（位置参数）
- `--package-prefix`：包名前缀（默认 `com.example.`）
- `--branch`：rgpui git 分支（默认 `feat/1.4.0`）

### 生成内容
模板源在 `crates/rgpui-cli/src/templates/android/`，通过 `include_dir!` 内嵌，
含 Rust 入口（`Cargo.toml` / `src/lib.rs` / `src/main.rs`）、Gradle 工程
（`build.gradle.kts` / `settings.gradle.kts` / `gradlew` / wrapper）、
Manifest 与 `java/rs/rgpui/` 下的自定义 Activity/视图/输入连接/权限/文件选择类：
`GpuiInputActivity`、`GpuiInputView`、`GpuiInputConnection`、
`GpuiPermissions`、`GpuiPermissionActivity`、`GpuiPathPicker`。

Manifest 已注册 `GpuiInputActivity`、`GpuiPathPicker`、`GpuiPermissionActivity`。

### Cargo.toml 模板（独立项目，git 依赖）
分支默认 `feat/1.4.0`（发布后改 `main`），由配置/参数覆盖：
```toml
[dependencies]
rgpui = { git = "https://github.com/launcher-rs/rgpui.git", branch = "feat/1.4.0" }
rgpui-platform = { git = "https://github.com/launcher-rs/rgpui.git", branch = "feat/1.4.0" }

[target.'cfg(target_os = "android")'.dependencies]
rgpui-android = { git = "https://github.com/launcher-rs/rgpui.git", branch = "feat/1.4.0" }
android-activity = { version = "0.6", features = ["native-activity"] }
android_logger = "0.15"
```

### 关键防错（生成时验证）
- `lib_name`（`Cargo.toml [lib] name`，`-` 转 `_`）== Manifest `android:value`
- `namespace` == `applicationId`
- `abiFilters` 与配置 `android.abis` 一致
- `minSdk` == 配置 `android.min_sdk`（默认 26）

## 3. 配置管理（`config show` / `config init`）

三层配置，优先级 `CLI 参数 > 项目 ./rgpui.toml > 全局 <config-dir>/rgpui/config.toml > 内置默认`。
字段与默认值见 [`cli-guide.md` §3](cli-guide.md)。`config init` 生成带注释的
`rgpui.toml`（已存在则拒绝覆盖），`config show` 打印生效值与来源。

## 4. `cargo rgpui build` — 构建

流程（3 步自动化）：
```
1. cargo ndk -t <abi> -P <platform_api> -o android/app/src/main/jniLibs build [--release] -p <name>
2. llvm-strip --strip-debug jniLibs/<abi>/lib<name>.so    # 可 --no-strip 关闭
3. ./android/gradlew -p android assembleDebug (或 assembleRelease)
```

- Strip：从 `ANDROID_NDK_HOME` 或 `$ANDROID_HOME/ndk/*/` 自动找 `llvm-strip`，
  按宿主平台选 `windows-x86_64` / `darwin-x86_64` / `linux-x86_64`。
  strip 失败只告警不中断（APK 偏大）。
- Release：`--release` 走 `assembleRelease`，输出 `app-release.apk`。
- 包名从当前目录 `Cargo.toml` 的 `[package] name` 读取（`-` 转 `_`）。

## 5. `cargo rgpui install` — 构建 + 安装

在 build 基础上：`adb install -r -d android/app/build/outputs/apk/debug/app-debug.apk`。

## 6. `cargo rgpui run` — 构建 + 安装 + 运行 + 日志

在 install 基础上：
```
adb shell am force-stop <package>
adb shell am start -n <package>/rs.rgpui.GpuiInputActivity
adb logcat -s <crate 名>     # 实时输出，Ctrl+C 停止
```
包名从 `android/app/build.gradle.kts` 的 `applicationId`（debug 加
`applicationIdSuffix`）读取，失败回退「配置前缀 + crate 名」。
注意启动的是自定义 `GpuiInputActivity`（含 InputConnection），非原生 `NativeActivity`。

## 技术实现

### crate 结构（实际）
```
crates/rgpui-cli/
├── Cargo.toml                 # bin: rgpui
├── src/
│   ├── main.rs                # clap 入口 + 子命令分发
│   ├── adb.rs                 # adb 查找（PATH / ANDROID_HOME）与执行封装
│   ├── config.rs              # 三层配置加载、合并、默认值、config show/init
│   ├── doctor.rs              # 7 项环境检查
│   ├── new.rs                 # 项目生成（模板 + 防错校验）
│   ├── build.rs               # cargo ndk + strip + gradlew 编排
│   ├── install.rs             # adb install + 包名解析
│   ├── run.rs                 # am start + logcat
│   └── templates/android/     # 内嵌模板（Rust / Gradle / Java）
```

### 依赖（实际）
```toml
[dependencies]
clap = { version = "4", features = ["derive"] }
anyhow = "1.0"
console = "0.15"
dialoguer = "0.11"
include_dir = "0.7"
serde = { version = "1.0", features = ["derive"] }
toml = "0.8"
dirs = "6.0"
```

### 注意事项
- `gradle-wrapper.jar` 二进制内嵌自 hello_mobile；`gradlew` 生成后设可执行位（Unix），
  否则 CI `./gradlew` 报 `Permission denied`。
- Windows 用 `gradlew.bat`，Unix 用 `./gradlew`，CLI 自动选。
- `run` 的 logcat tag 取 crate 名（android_logger 默认 tag）。

## 实现优先级（均已落地）

| 阶段 | 子命令 | 状态 |
|------|--------|------|
| P0 | `doctor` | ✅ |
| P0 | `new` | ✅ |
| P0 | `build` | ✅ |
| P1 | `install` | ✅ |
| P1 | `run` | ✅ |
| P1 | `config show/init` | ✅ |

## 测试

1. `cargo rgpui doctor` 本机跑通（7 项全绿）。
2. `cargo rgpui new <tmp>` 生成项目，`build` 构建成功。
3. `install` / `run` 在真机完成安装、启动、logcat。
4. 主机单测：包名解析（`extract_gradle_string`）、配置合并、模板校验。

## workspace 变更

- `crates/rgpui-cli` 在 `[workspace] members`；`Cargo.toml` 有 `[[bin]] name = "rgpui"`。
