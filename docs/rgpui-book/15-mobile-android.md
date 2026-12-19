# Android 移动端接入

1.9.0 把移动端能力并入了主线：同一套 rgpui 应用可以构建成 Android APK 跑在真机上，`rgpui-platform` 仍是唯一入口。
iOS 只做结构预留与 CI 检查，真实现不在当前版本范围内。

## 15.1 默认状态：按目标平台启用

- 桌面构建完全不受影响：移动端代码在 `rgpui-android` / `rgpui-ios` 等平台 crate 中，按 `target_os` 条件编译。
- Android 工程需要宿主工程（`android/` 目录：Manifest、Gradle、Activity/胶水 Java）与 NDK 工具链，
  不是打开桌面示例就能点出来的功能。
- iOS 只有接线参考，不产出可运行实现。

## 15.2 好处与代价

**好处**

- 一份 Rust 源码跨桌面与 Android，`Render` / 元素 / 状态管理不变。
- 触摸优先适配已内置：44pt 命中区、无 hover 的替代通道、移动端滚动条策略、安全区处理。
- 无障碍在 API 30+ 可用，API 28 优雅降级。
- `PlatformView` 用独立 `PopupWindow` 承载原生 View，绕开 `NativeActivity` 的 `takeSurface()` 导致普通 decorView 不可见的问题。
- 平台能力闭环：通知、剪贴板、`open_url`、SAF 打开/目录选择/保存（`ACTION_CREATE_DOCUMENT` + `SavePath::commit()`）已真机验收。
- `frame_pacer` 按需唤醒、空场景跳帧、分屏 resize 已在真机验证；热更新链路已接通（`rgpui android dev`）。

**代价与限制**

- 环境门槛高：JDK、Android SDK、NDK、Rust target、`cargo-ndk`、`llvm-strip`、真机/模拟器缺一不可，先用 `rgpui doctor android` 体检。
- 调试包 `.so` 体积大：debug 约 511 MB，需 `llvm-strip --strip-debug` 降到约 75 MB 再打包。
- 中文输入法组合串（预编辑/上屏、删除边界）仍需联调；拉丁提交已真机可见。
- 升级 rgpui 后框架胶水 Java 需同步：`rgpui android sync --dry-run` 预览差异，再 `rgpui android sync` 覆盖胶水文件；业务逻辑不要写进 `launcher.rgpui.Rgpui*`。
- 热更新不支持 iOS；Android 真机验收以本仓库测试设备为准，不同厂商 ROM 可能有差异。

## 15.3 如何使用

### 方式一：从示例开始

```bash
# 最小可安装工程：Cargo.toml 三段式 + android/ 最小宿主，可直接抄
cd examples/hello_mobile

# 移动端基础能力实验室：文件/网络/权限/剪贴板/链接/系统信息，桌面与 Android 共用一份源码
cargo run -p mobile_lab
```

### 方式二：用 `rgpui` CLI

```bash
cargo install --path crates/rgpui-cli   # 安装后命令名为 rgpui（完整手册见 docs/cli.md）

rgpui doctor android                    # 检查 JDK/SDK/NDK/target/cargo-ndk/strip/设备
rgpui new my_app                        # 生成移动端项目骨架（Cargo.toml + android/ + rgpui.toml）
rgpui android build                     # cargo ndk → llvm-strip → gradlew assembleDebug/Release
rgpui android install                   # 安装已构建的 APK（adb install -r -d）
rgpui android run                       # build + install + 停旧实例 + 启动 Activity + 实时 logcat
rgpui config init                       # 生成 rgpui.toml
rgpui android init --force              # 给已有项目补 Android 目标目录
rgpui android sync --dry-run            # 预览框架胶水差异；去掉 --dry-run 同步并检查 manifest/gradle
rgpui android dev                       # 真机热更新：构建 .so → adb push → WebSocket 下发
```

### 手动构建（以 `hello_mobile` 为例）

```bash
cargo ndk -t arm64-v8a -P 31 -o android/app/src/main/jniLibs build -p hello_mobile
llvm-strip --strip-debug android/app/src/main/jniLibs/arm64-v8a/libhello_mobile.so
adb logcat -s hello_mobile
```

Rust 入口是 `#[cfg(target_os = "android")] #[no_mangle] fn android_main(...)`，用
`rgpui_platform::application()` 启动；依赖配置见 `docs/mobile/android-guide.md` 的「Cargo.toml 三段式」
（`cdylib` 给系统 `dlopen`、`staticlib` 预留、`rlib` 供 bin 复用）。

### 自适应 UI

页面布局按 `WindowSizeClass`（< 600 / 600–839 / ≥ 840 逻辑像素）与输入形态（touch / mouse / keyboard）分支，
主导航直接用 `AppShell` / `AppBar` / `NavRail` / `BottomNav` / `DrawerNavigation`，一份 `NavDestination`
数据在窄屏、中等、宽屏自动切换呈现。详见第 12 章「触摸优先约束」与第 16 章。

## 15.4 如何关闭 / 不引入移动端

- 只构建桌面应用时不需要任何移动端依赖；桌面构建不会编译 Android 宿主代码。
- 不需要 CLI 时不安装 `rgpui`，不影响正常 `cargo run` / `cargo build`；卸载用 `cargo uninstall rgpui-cli`。
- 不启用 Android 目标即可：只有显式 `cargo ndk ... --target aarch64-linux-android` 或 `rgpui android build`
  才会产出移动端库与 APK。
- iOS 目录与 crate 是结构占位，桌面与 Android 构建都不会链接它。

## 15.5 文档与演示索引

| 内容 | 位置 |
|------|------|
| Android 接入全指南（环境、依赖、入口、Manifest、Gradle、图标、签名、编译、底层 API、FAQ） | [`docs/mobile/android-guide.md`](../mobile/android-guide.md) |
| CLI 完整手册（全部子命令、平台构建、配置、热更新与卸载） | [`docs/cli.md`](../cli.md)、第 17 章 |
| 移动端 CLI 命令、参数与 `rgpui.toml` 配置 | [`docs/mobile/cli-guide.md`](../mobile/cli-guide.md) |
| iOS 接线参考（结构占位） | [`docs/mobile/ios-guide.md`](../mobile/ios-guide.md) |
| 开发计划与框架胶水维护 | [`docs/mobile/mobile-dev-plan.md`](../mobile/mobile-dev-plan.md) |
| 最小示例工程 | `examples/hello_mobile/` |
| 跨端基础能力实验室 | `examples/mobile_lab/` |
| 触摸优先 UI 规则 | [`docs/rgpui-book/12-touch-first.md`](12-touch-first.md) |

> 移动端无法在文档站里直接演示，且真机行为受设备/ROM 影响；改动 Android 代码后应在真机上按
> `docs/mobile/android-guide.md` 的验收步骤确认，不要只依赖桌面 `cargo check`。
