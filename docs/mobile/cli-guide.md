# `cargo rgpui` CLI 使用指南

> 面向使用者：环境检查、项目创建、构建部署一步到位。实现状态与命令细节见
> [`cli-tool-plan.md`](cli-tool-plan.md)，平台环境配置见 [`android-guide.md`](android-guide.md)。
>
> 当前版本面向 **Android**（iOS 只做结构预留，CLI 暂不产出 iOS 包）。

## 安装 CLI

```bash
cargo install --path crates/rgpui-cli   # 仓库内安装
# 安装后即可以 `cargo rgpui <子命令>` 调用（二进制名 rgpui）
```

所有子命令都需在**项目根目录**（同时有 `Cargo.toml` 与 `android/` 的目录）运行，
只有 `doctor` 与 `config init` 例外。

## 命令一览

| 命令 | 作用 | 状态 |
|------|------|------|
| `cargo rgpui doctor` | 检查移动端开发环境（JDK / SDK / NDK / Rust target / cargo-ndk / strip / 设备） | 已实现 |
| `cargo rgpui new <name>` | 生成新的 rgpui 移动端项目骨架 | 已实现 |
| `cargo rgpui build` | `cargo ndk` → `llvm-strip` → `gradlew assembleDebug/Release` | 已实现 |
| `cargo rgpui install` | build + `adb install -r -d` 到设备 | 已实现 |
| `cargo rgpui run` | install + 强制停旧实例 + 启动 Activity + 实时 logcat | 已实现 |
| `cargo rgpui config show` | 显示合并后的生效配置及各来源 | 已实现 |
| `cargo rgpui config init` | 在当前目录生成 `rgpui.toml`（已存在则不覆盖） | 已实现 |
| `cargo rgpui android init [--force]` | 给已有项目补 Android 目标目录 | 已实现（基础） |
| `cargo rgpui android sync [--dry-run] [--migrate-package] [--fix-manifest]` | 同步框架胶水 Java 文件；检查 manifest/gradle；可清理旧 `rs/rgpui` 胶水并自动补齐缺失 manifest 组件 | 已实现（基础） |

## 1. `doctor` — 环境检查

```bash
cargo rgpui doctor
```

逐项检查并输出状态，失败项给出修复建议。共有 7 项：

| # | 检查项 | 通过条件 | 失败时建议 |
|---|--------|----------|-----------|
| 1 | JDK | 版本含 17/21/22/23/24/25 | 安装 JDK 17+ |
| 2 | Android SDK | `ANDROID_HOME`（或 `ANDROID_SDK_ROOT`）目录存在，且含 `platform-tools/adb`、`platforms/android-34`、`build-tools/34.0.0`（或 `34`） | 用 `sdkmanager` 补装缺失组件 |
| 3 | Android NDK | `ANDROID_NDK_HOME` 或 `$ANDROID_HOME/ndk/` 下有 NDK | 安装 NDK 或设置 `ANDROID_NDK_HOME` |
| 4 | Rust target | `rustup target list --installed` 含 `aarch64-linux-android` | `rustup target add aarch64-linux-android` |
| 5 | cargo-ndk | `cargo ndk --version` 成功 | `cargo install cargo-ndk` |
| 6 | llvm-strip | NDK 的 `toolchains/llvm/prebuilt/<host>/bin/llvm-strip` 存在 | 更新 NDK 或检查安装完整性 |
| 7 | 设备连接 | `adb devices` 至少一台 `device` 在线 | 开启 USB 调试并连接设备 |

示例输出：

```text
检查 rgpui 移动端开发环境...

  ✅ JDK openjdk version "17.0.2"
  ✅ Android SDK: C:\Users\xxx\AppData\Local\Android\Sdk
  ✅ Android NDK: ...\ndk\27.0.12077973 (v27.0.12077973)
  ✅ Rust target (aarch64-linux-android) 已安装
  ✅ cargo-ndk cargo-ndk 4.0.2
  ✅ llvm-strip (NDK) ...\llvm-strip.exe
  ✅ 设备连接 emulator-5554

全部通过！可以开始移动开发。
```

## 2. `new` — 创建项目

```bash
cargo rgpui new my_app
cargo rgpui new my_app --package-prefix com.mycompany.   # 覆盖包名前缀
cargo rgpui new my_app --branch main                       # 覆盖 rgpui git 分支
```

参数：

- `<name>`：项目名（建议 kebab-case，如 `my-app`）。
- `--package-prefix <P>`：生成项目的 `applicationId` 前缀，默认 `com.example.`。
- `--branch <B>`：生成项目依赖 rgpui 的 git 分支，默认 `feat/1.4.0`。

生成内容（模板随实现演进，以 `crates/rgpui-cli/src/templates/android/` 为准）：

```text
my_app/
├── Cargo.toml                       # rgpui + android 依赖（git 分支）
├── src/
│   ├── lib.rs                       # 共享 UI + android_main 入口
│   └── main.rs                      # 桌面入口
└── android/
    ├── build.gradle.kts             # namespace / applicationId / abiFilters
    ├── settings.gradle.kts
    ├── gradlew / gradlew.bat        # wrapper（自动设置可执行位）
    ├── gradle/wrapper/              # gradle-wrapper.jar + properties
    └── app/src/main/
        ├── AndroidManifest.xml      # 注册 RgpuiInputActivity / RgpuiPathPicker / RgpuiPermissionActivity
        └── java/launcher/rgpui/           # 框架胶水：RgpuiInputActivity / InputView / InputConnection
                                     # Permissions / PermissionActivity / PathPicker / Notifications
```

生成时会做防错校验：`lib_name`（`[lib] name`，`-` 转 `_`）与 Manifest 的
`android:value` 一致、`namespace` 与 `applicationId` 一致、`abiFilters` 与配置一致。

## 3. `config` — 配置管理

CLI 用 `rgpui.toml` 统一配置，优先级从高到低：

```
CLI 参数  >  项目 ./rgpui.toml  >  全局 <config-dir>/rgpui/config.toml  >  内置默认
```

`<config-dir>` 为 `dirs::config_dir()`（Windows 为 `%APPDATA%`，Linux 为
`$XDG_CONFIG_HOME` 或 `~/.config`，macOS 为 `~/Library/Application Support`）。

```bash
cargo rgpui config init    # 在当前目录生成带注释的 rgpui.toml（已存在则拒绝覆盖）
cargo rgpui config show    # 显示合并后的生效值、配置来源与优先级
```

配置段：

```toml
[project]
git = "https://github.com/launcher-rs/rgpui.git"  # 依赖仓库
branch = "feat/1.4.0"                              # 依赖分支/tag/commit
package_prefix = "com.example."                    # applicationId 前缀
edition = "2024"                                   # 生成项目的 Rust edition

[android]
abis = ["arm64-v8a"]   # 目标 ABI（第一个为主 ABI，控制 cargo-ndk -t）
min_sdk = 26           # gradle minSdk（rgpui-android 要求 >= 26）
compile_sdk = 34       # gradle compileSdk
target_sdk = 34        # gradle targetSdk
platform_api = 31      # cargo-ndk 的 -P 参数
strip = true           # 打包前 strip .so（显著减小 APK）
```

各字段缺省值即上表所示；`config show` 会标注哪些配置来源实际加载成功。

## 4. `build` — 构建

```bash
cargo rgpui build
cargo rgpui build --release
cargo rgpui build --abi x86_64     # 覆盖配置里的 ABI（模拟器常用）
cargo rgpui build --no-strip       # 跳过 strip
```

三个步骤：

1. `cargo ndk -t <abi> -P <platform_api> -o android/app/src/main/jniLibs build [--release] -p <name>`
2. `llvm-strip --strip-debug jniLibs/<abi>/lib<name>.so`（可关）
3. `gradlew -p android assembleDebug`（或 `assembleRelease`）

输出 APK：`android/app/build/outputs/apk/debug/app-debug.apk`（release 为
`.../release/app-release.apk`）。strip 失败只告警不中断，APK 会偏大。

## 5. `install` — 安装

```bash
cargo rgpui install [--release] [--abi <abi>] [--no-strip]
```

先执行与 `build` 相同的构建流程，再 `adb install -r -d <apk>`。
参数与 `build` 一致。

## 6. `run` — 构建 + 安装 + 启动 + 日志

```bash
cargo rgpui run [--release] [--abi <abi>] [--no-strip]
```

在 `install` 基础上：

1. `adb shell am force-stop <package>`
2. `adb shell am start -n <package>/launcher.rgpui.RgpuiInputActivity`
3. `adb logcat -s <crate 名>`（按 crate 名过滤，Ctrl+C 退出）

包名从 `android/app/build.gradle.kts` 的 `applicationId`（debug 追加
`applicationIdSuffix`）读取；读不到时回退为「配置前缀 + crate 名」。

## 典型工作流

```bash
# 首次：装工具链 → 检查环境 → 建项目
rustup target add aarch64-linux-android
cargo install cargo-ndk
cargo rgpui doctor
cargo rgpui new my_app && cd my_app
cargo rgpui config init     # 按需修改 rgpui.toml

# 日常：一键构建部署
cargo rgpui run             # 改代码后重复这一步

# 模拟器（x86_64 AVD）
cargo rgpui run --abi x86_64

# 排查构建问题
cargo rgpui build --no-strip
cargo rgpui config show
```

## 7. 框架胶水、同步与自定义扩展

### 框架胶水

`android/app/src/main/java/launcher/rgpui/Rgpui*.java` 是 rgpui 框架胶水，用于桥接 Android SDK 能力（IME、权限、文件选择、通知等）。这些文件应视为**框架管理**：

- 新项目：`cargo rgpui new` 生成。
- 已有项目：`cargo rgpui android init` 补齐 Android 目标目录（在包含 `[package]` 的 crate 目录运行）。
- rgpui 升级：`cargo rgpui android sync --dry-run` 预览差异，`cargo rgpui android sync` 同步框架胶水 Java；若缺少 manifest 组件可加 `--fix-manifest` 自动补齐。长期目标是 AAR 化，减少应用仓库中的复制源码。

不要把应用业务逻辑直接塞进 `launcher.rgpui.Rgpui*` 胶水类，否则升级同步会冲突。

### 应用自定义原生功能

当 rgpui 尚未提供某个通用能力时，应用可以添加自己的原生扩展：

1. **优先使用 rgpui 已有 API**：`Platform` trait / `App` 方法 / 现有桥接。
2. **通用能力**：考虑贡献到 rgpui（Platform/App API + `rgpui-android` + 模板）。
3. **应用私有能力**：在应用自己的包名下添加 Java/Kotlin 类（如 `com.example.myapp/MyBridge.java`），Rust 侧通过 JNI 调用；需要 Activity/权限/Manifest 声明时由应用维护。详见 [`android-guide.md`](android-guide.md) 的“应用自定义原生扩展”。

> 插件系统后置：当前不引入 Flutter 式完整插件生态，先把核心能力、胶水分发、init/sync 和自定义扩展模式做稳。

## 常见问题

- **必须在项目根目录运行**：`build`/`install`/`run` 依赖当前目录的 `Cargo.toml` 与 `android/`。
- **`cargo ndk` 报找不到包**：确认项目已加入 workspace members，或直接用 `--manifest-path` 无关；本 CLI 通过 `-p <name>` 指定包名。
- **设备离线**：`doctor` 第 7 项会提示；模拟器掉线时 `adb kill-server && adb start-server` 后重跑 `doctor`。
- **logcat 无输出**：过滤 tag 是 crate 名（小写），确认应用内 `android_logger` 初始化用的同一 tag。
