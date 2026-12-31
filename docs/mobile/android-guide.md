# Android 接入指南（M1 起）

> 面向：第一次把 rgpui 应用装到 Android 真机的开发者。
> 前置：Windows + PowerShell 7（`AGENTS.md` 编码约定：中文命令先切 UTF-8）。
> 示例工程：`examples/hello_mobile/`（`android/` 子目录即最小宿主，可直接抄）。
> 本文档覆盖 M1 全部能力；标注 M2/M3 的能力会说明当前状态，不让读者踩空。

## 0. 版本状态（先说明能做什么）

| 能力 | 状态 |
|------|------|
| 出包 + 安装 + 启动不崩 + `logcat` 日志 | ✅ M1 已有 |
| 首帧渲染 / 触摸 / 按键明文 / 安全区 / 深浅色 | ✅ M2 代码已落地，✅ 已真机验证（Samsung Note8 API 28，返回键修复见 commit `58077ab`） |
| 状态栏样式 / 剪贴板 JNI / 通知 / 文件选框 | ✅ `SystemChromeStyle` + 剪贴板 + `open_url`；通知 `show_notification` 已真机验收（channel `rgpui_default`）；SAF 打开、目录选择（`ACTION_OPEN_DOCUMENT_TREE`）、保存（`ACTION_CREATE_DOCUMENT` + `SavePath::commit()`）已真机验收，见 §10.1.1 |
| IME 组合串（预编辑/上屏回调） | 主体已落地（M3-2a/b：自定义 Activity + `InputConnection` + 查询快照）；拉丁提交真机可见，中文输入法/删除边界待联调 |
| `cargo check --target aarch64-linux-android`（CI） | ✅ 由 `android-apk` 的 `cargo ndk build` 覆盖 |
| `cargo check --target ... --tests`（含真机模块单测编译检查） | ✅ 本地可跑 |
| APK 组装（cargo-ndk + Gradle + artifact 上传） | ✅ CI `android-apk` job |

## 1. 环境准备（一次配好）

| 组件 | 要求 | 说明 |
|------|------|------|
| JDK | 17 | AGP 8 要求；`java -version` 确认 |
| Android SDK | cmdline-tools + platform-tools + platforms;android-34 + build-tools;34 | 可用 Android Studio 代替手动装 |
| Android NDK | r25+（推荐 r26 LTS） | `rgpui-android` 按 NDK r25  API 行为编写 |
| Rust target | `aarch64-linux-android` | `rustup target add aarch64-linux-android` |
| cargo-ndk | 最新 | `cargo install cargo-ndk` |
| Gradle | 8.x（或 Android Studio 自带） | 示例按 AGP 8.5.2 编写 |
| 真机 | Android 8.0+（API 26+），arm64 | 开“开发者选项 → USB 调试” |

环境变量（Windows 示例，按实际路径改）：

```powershell
$env:ANDROID_HOME = "D:\Android\Sdk"
$env:ANDROID_NDK_HOME = "D:\Android\Sdk\ndk\26.1.10909125"
```

`cargo-ndk` 认 `ANDROID_NDK_HOME`；没有它会报 `NDK not found`。
本机如果装了 Android Studio，SDK 默认在 `%LOCALAPPDATA%\Android\Sdk`。

SDK 包（无 Android Studio 时手动装）：

```powershell
sdkmanager "platform-tools" "platforms;android-34" "build-tools;34.0.0" "ndk;26.1.10909125"
```

## 2. 依赖配置（Cargo.toml 三段式）

以 `examples/hello_mobile/Cargo.toml` 为准，抄三段：

```toml
[lib]
name = "hello_mobile"
# cdylib 给系统 dlopen，staticlib 给以后自写 Activity 静态链，rlib 供 bin 复用。
crate-type = ["cdylib", "staticlib", "rlib"]

[dependencies]
rgpui.workspace = true
rgpui-platform.workspace = true   # 唯一门面：application()/current_platform()
log.workspace = true

[target.'cfg(target_os = "android")'.dependencies]
rgpui-android.workspace = true
android-activity = { version = "0.6", features = ["native-activity"] }
android_logger = "0.15"
```

- `rgpui-platform` 是唯一对外门面，应用层不写 `#[cfg]`（除入口函数）。
- `android-activity` 的 `native-activity` 特性提供 `ANativeActivity_onCreate`
  胶水，负责调起下节的 `android_main`；M1 只用它做入口，M2 的事件循环也基于它。
- `android_logger` 把 `log::xxx!` 转到 `logcat`，`adb logcat -s <tag>` 可见。
- 版本钉死说明：`android-activity 0.6` + `ndk 0.9` + `jni 0.22`
  是互相兼容的一组（见开发文档 §5 风险表），升级要三个一起升，单列 PR。

## 3. Rust 入口（`android_main`）

```rust
#[cfg(target_os = "android")]
#[no_mangle]
fn android_main(app: android_activity::AndroidApp) {
    android_logger::init_once(...);      // ① 日志先行，否则崩了都看不见
    let platform = rgpui_android::current_platform(false);
    rgpui::Application::with_platform(platform).run(|cx| {
        open_main_window(cx);            // ② 建窗口/挂视图（与桌面同一套）
    });
}
```

三条铁律：

1. **日志与 panic hook 最先初始化**（`bridge::install_panic_hook`，
   崩了直接进 `logcat`，不再静默 abort）。
2. **`Application` 与平台同线程构造**：`android_main` 所在线程就是
   `ALooper` 线程，`AndroidDispatcher` 以它为“主线程”；换线程构造会触发
   `App` 的主线程断言（见开发文档 §5）。`shared_platform()` 拿的正是
   全局单例（`SharedPlatform` 转发），不是第二个实例。
3. **窗口由系统创建**：`Platform::run` 阻塞跑 `bridge::run_event_loop`，
   到 `INIT_WINDOW` 之后才调 `finish_launching` 回调并开窗；
   应用层不要在启动期假设窗口已存在。

模块位置（都在 `crates/rgpui-android/src/`）：`bridge.rs`（入口/循环/JNI）、
`window.rs`（surface 三态 + 输入桥）、`dispatcher.rs`（ALooper 双队列）、
`frame_source.rs` + `frame_pacer.rs`（vsync 按需帧）、`display.rs`、
`keyboard.rs`、`platform.rs`。

## 4. `AndroidManifest.xml` 全解

文件：`android/app/src/main/AndroidManifest.xml`。逐项说明：

- `android.app.NativeActivity`：系统直接加载 `.so`，**零 Java 代码**；
  `android.app.lib_name` 的值必须等于 lib 的 `name`（`hello_mobile`），
  对不上就是启动即崩（`Unable to load native library`）。
- `android:exported="true"` + `MAIN`/`LAUNCHER`：桌面图标入口，缺一不可。
- `configChanges="orientation|screenSize|screenLayout|smallestScreenSize|keyboardHidden|keyboard|navigation|uiMode|density"`：
  旋转/深浅色/分屏切换时不重建 Activity，由 Rust 侧 `handle_resize` 处理；
  缺 `smallestScreenSize` / `keyboard` / `navigation` 时进分屏会被系统重建，
  原生窗口与页面状态全丢。`rgpui android doctor` 会检查主 Activity 声明。
- `launchMode="singleTask"`：桌面图标二次点击复用实例，不起第二个进程。
- **单原生窗口语义**：Android 后端只有一个原生窗口，`Platform::open_window` 每次
  只是把同一主窗再包一层；应用层不要重复 `cx.open_window` 来开「第二个编辑器」，
  应在原窗口内切换文档/页面。好消息是 `App::active_window()` 在平台不上报活动
  窗口时会回退到最近创建/激活的存活窗口，菜单动作与焦点不会因返回 `None` 失效。
- `minSdk` 不在 manifest 写，在 `app/build.gradle.kts` 的 `minSdk = 26`。
- 权限按需加（`INTERNET` 等），M1 示例零权限；M3 包生态用到时再加，
  加一个权限就要在文档里写清用途（上架审核要求）。
- **相机拍照不要声明 `CAMERA` 权限**：`cx.prompt_for_images(ImagePickSource::Camera)`
  走系统相机（`ACTION_IMAGE_CAPTURE` 委托拍摄）。Android 9+ 上，一旦应用在
  manifest 声明了 `android.permission.CAMERA` 却没在运行时授予，系统会以
  `Permission Denial ... with revoked permission android.permission.CAMERA`
  直接拒绝拉起相机，表现为“点拍照没反应”。委托拍摄时权限由系统相机 App 自己处理，
  删掉该声明即可；确实要用 Camera2 直出时才声明并自行申请。
- `RgpuiPickerActivity` 启动选择器失败时会弹 Toast 说明原因，不再静默当作取消。
- **图片选择结果返回实路径，不是 `content://` URI**：相册选图经 `RgpuiImagePicker`
  给 Intent 打 `rgpui_import_to_cache` 标记，`RgpuiPickerActivity` 在后台线程用
  `ContentResolver` 把选中文档复制到 `cache/rgpui-image-*/`，保留 provider 报告的真实
  文件名（含扩展名），再返回文件系统实路径。这样调用方用 `std::fs::read` / `cx.read_file`
  都能直接读，也能靠扩展名识别图片类型（`content://` URI 末段是数字 ID、无扩展名，
  会被误判为“文件”）。文件名无扩展名时补 `.jpg`。
- **相机拍照用 `EXTRA_OUTPUT` 写全尺寸照片**：`RgpuiImagePicker` 在缓存目录创建
  `rgpui-camera/photo-*.jpg`，经 FileProvider（Manifest 已配 `file_paths.xml` 的 `cache-path`）
  作为 `MediaStore.EXTRA_OUTPUT` 传给系统相机，返回该文件实路径。部分 OEM 相机忽略
  `EXTRA_OUTPUT` 只在 `data` 回缩略图 Bitmap，`RgpuiPickerActivity` 会把 Bitmap 落盘到
  `cache/rgpui-image-*/camera-thumb.jpg` 兜底，避免结果丢失被误判为“用户取消”。
- 上述标记只加在图片选择 Intent 上；`RgpuiFilePicker` 的保存/目录选择仍返回原始 `content://`
  URI（`SavePath::commit` 写回、`list_directory` 遍历都依赖它），行为不受影响。

## 5. Gradle 工程全解

`android/` 下：`settings.gradle.kts`（仓库源 + `:app`）、`build.gradle.kts`
（AGP 版本集中管理）、`app/build.gradle.kts`（包名/ABI/签名）、宿主资源。
全套 Kotlin DSL（`.kts`）：注意 `java.util.Properties` 要写成顶部
`import`（`java` 是脚本保留接收器），AGP 8 已删 `jniDebuggable`。

`app/build.gradle.kts` 关键项：

- `namespace`/`applicationId = "com.example.hellomobile"`：自有应用改掉，
  与签名证书的归属一致（见 §7）。
- `minSdk = 26`：与 `rgpui-android` 最低要求对齐；`targetSdk = 34` 跟随当年
  Play 要求（每年 8 月会涨，按构建时最新改）。
- `abiFilters = ["arm64-v8a"]`：真机只打 arm64，包最小；要兼容老 32 位设备
  加 `armeabi-v7a`，要在模拟器跑加 `x86_64`（对应 `cargo ndk -t` 参数，见 §8）。
- `jniLibs.srcDirs("../../target/android/jniLibs")`：`cargo ndk -o` 输出目录，AGP 自动打包，
  不要手抄 `.so`。根 `android/build.gradle.kts` 把 Gradle 构建目录统一到仓库根
  `target/android/`（APK 在 `target/android/app/outputs/apk/...`），`android/gradle.properties`
  的 `org.gradle.projectcachedir=../target/android/.gradle` 把项目级 Gradle 缓存也收进 `target/`，
  与 Rust 的 `target/<triple>` 合并管理，`cargo clean` 可一并清理。
- `signingConfigs.release` 读 `keystore.properties`（见 §7），文件不存在时
  自动回退 debug 签名，保证 CI 也能出包。
- `dependencies { ... }`：框架胶水 Java（`Rgpui*.java`）需要的 AndroidX 依赖，
  由 `rgpui new` 生成的模板已包含；已有项目升级后若缺少，`rgpui android sync`
  会在 Gradle 检查中告警并列出所需依赖：
  - `androidx.core:core:1.13.1`（FileProvider 等）
  - `androidx.fragment:fragment:1.5.4` + `androidx.biometric:biometric:1.1.0`（`RgpuiAuthActivity` 生物识别）
  - `androidx.media:media:1.7.0`（`RgpuiMediaSession` 媒体通知/按键）
  - 同时用 `configurations.all { resolutionStrategy { force(kotlin-stdlib-jdk7/jdk8:1.8.22) } }`
    统一 Kotlin stdlib 版本，避免与传递依赖里的旧 `1.6.21` 在 dex 阶段报 Duplicate class。

Gradle Wrapper：`gradlew`/`gradlew.bat` + `gradle/wrapper/`（含 jar，
按惯例提交）已在仓库里，`./gradlew` 开箱即用；首次运行自动下载
Gradle 8.7 发行版（约 130MB，需联网）。本机另装了一份 Gradle
在 `D:\language\gradle`（仅用于生成 wrapper，日常用 wrapper 即可）。

## 6. 图标

![rgpui Android 默认图标](../../assets/logo.svg)

示例与 `rgpui new` / `rgpui android init` 生成的工程都内置**纯 XML 自适应图标**
（无 PNG，开箱即用），使用 rgpui 官方 logo（青蓝→蓝→紫渐变 + 白色连笔 R）。
上述预览 SVG 保存在 `assets/logo.svg`，与 `new.rs` 里的图标常量一致：

- `res/drawable/ic_launcher_background.xml`：全屏线性渐变背景（`<shape>` gradient，
  兼容不渲染 vector 渐变的厂商启动器）。
- `res/drawable/ic_launcher_foreground.xml`：白色 R 字标矢量前景（1024 视口，位于安全区）。
- `res/mipmap-anydpi-v26/ic_launcher.xml` / `ic_launcher_round.xml`：组装背景、前景与
  `monochrome` 层（Android 12+ 主题图标复用该前景着色）。
- manifest 里 `android:icon` + `android:roundIcon` 已引用。

> 如果你之前用旧版 CLI 生成过工程：旧模板是蓝色菱形占位 + 纯色 `#101418` 背景，且缺少
> `ic_launcher_background.xml`。`android init --force` 只补齐缺失文件、不覆盖已有图标；
> 请删掉工程里的 `res/drawable/ic_launcher_*.xml` 与 `mipmap-anydpi-v26/ic_launcher*.xml`
> 后重新运行 `rgpui android init --force`，或直接参照 `examples/hello_mobile/android/app/src/main/res/` 替换。

正式图标两条路：

1. **Android Studio 右键 `res` → New → Image Asset**：上传 512 PNG，
   自动生成 `mipmap-mdpi~xxxhdpi` 全套 PNG（含圆形），覆盖示例的 XML 即可。
2. **纯手工**：保留 adaptive-icon XML，只替换 foreground 矢量（需转成
   `vectorDrawable` 路径，SVG 可经 Studio 的 Vector Asset 导入）。

注意：`mipmap-anydpi-v26` 只在 API 26+ 生效，恰好等于我们的 `minSdk`，
所以不需要再补 `mipmap-*-v25` 兜底；如果将来降 `minSdk`，必须补 PNG 套。

## 7. 签名证书

### debug（开发期）

AGP 自动用 `~/.android/debug.keystore` 签名，`assembleDebug` 零配置。
卸载重装、换电脑（debug.keystore 变了）会报签名冲突，卸载重装即可。
**debug 包禁止上架**，Play 会直接拒收。

### release（发布）

推荐用 CLI 一键生成并配置（需要 JDK 自带的 `keytool`）：

```powershell
rgpui android keystore
# 可选：rgpui android keystore --alias <别名> --validity 9125 --password <口令>
```

命令生成 PKCS12 证书（默认 RSA 2048、有效期 9125 天），写到
`android/<lib>-release.keystore`，并写好 `android/keystore.properties`
（`storeFile` / `storePassword` / `keyAlias` / `keyPassword`）。未指定 `--password`
时会自动生成 24 位随机口令并打印一次，请连同证书文件一起备份到密码管理器或离线介质——
**证书或口令丢失后永远发不了更新包**。两个文件都已被 `.gitignore` 忽略，切勿提交；
已存在时默认拒绝覆盖，确需重建加 `--force`（已发布应用切勿重建）。

也可以手动配置（等价流程）：

1. 生成证书（一次，JDK 自带 `keytool`）：

```powershell
keytool -genkeypair -v -keystore hello_mobile-release.keystore `
  -alias hello_mobile -keyalg RSA -keysize 2048 -validity 9125
```

`-validity 9125`（25 年）：Play 要求新应用证书至少 2033 年后过期，
一次给够。口令记进密码管理器，**丢了就永远发不了更新包**。

2. 复制 `android/keystore.properties.example` 为 `android/keystore.properties`
   并填真实值（该文件已进 `.gitignore`，切勿提交；CI 用 secrets 另写一份）。

3. 打包验证：

```powershell
rgpui android build --release
apksigner verify --print-certs ../target/android/app/outputs/apk/release/app-release.apk
```

`assembleRelease`（以及 `rgpui android build --release`）在没有 `keystore.properties` 时自动用
debug 签名兜底（方便 CI 出包验证流程），CLI 会在构建结束时警告；这种包**不能上架**，
`apksigner` 会显示 `CN=Android Debug`，发布前务必确认是正式证书。

4. 上架说明：Play 要求 **AAB + 64 位 + App Signing**：
   `./gradlew bundleRelease` 出 `.aab`，上传后 Google 管签名密钥；
   本地 keystore 叫“上传密钥”，丢了可找 Google 重置（debug 可没这待遇）。

## 8. 编译（debug / release）

> `rgpui-platform` 按**编译目标**（`target_os`）选平台，不按宿主 OS 选。在 Windows 上直接
> `cargo build`，目标默认是 Windows host，会编译 Windows 后端；编译 Android 必须显式指定
> Android target。

前置（一次性）：

```powershell
rustup target add aarch64-linux-android
cargo install cargo-ndk
```

确保已设置 `ANDROID_HOME` / `ANDROID_NDK_HOME`（见 §1）。

```powershell
# Rust .so（debug，真机 arm64；cargo-ndk 4.x 平台 flag 是大写 -P，
# 小写 -p 会被当成 cargo 包名而报 unknown package）
cargo ndk -t arm64-v8a -P 31 -o target/android/jniLibs build -p hello_mobile

# strip debug 符号（debug .so 511 MB → 75 MB，不 strip 的 APK 会超 1 GB）
$ndk = "$env:LOCALAPPDATA\Android\Sdk\ndk\27.0.12077973"
& "$ndk\toolchains\llvm\prebuilt\windows-x86_64\bin\llvm-strip.exe" --strip-debug target/android/jniLibs/arm64-v8a/libhello_mobile.so

# 打包 + 安装 + 看日志
cd android; ./gradlew assembleDebug
adb install -r ../target/android/app/outputs/apk/debug/app-debug.apk
adb logcat -s hello_mobile
```

只做 Rust 编译检查（不打包 APK）时，可用：

```powershell
cargo check --target aarch64-linux-android -p hello_mobile
```

不建议裸用 `cargo build --target aarch64-linux-android` 产出 APK：Android NDK 的 linker/sysroot
需要正确配置，`cargo ndk` 会代为处理；裸 `cargo build/check --target ...` 仅适合在 NDK 工具链
已配置好时做编译检查。

- `-P 31` 是 NDK 平台 API（链接基线），不是 `minSdk`：参考实现血泪教训——
  直接链高版本符号（如 `ANativeWindow_setFrameRate`）会导致低版本系统
  `dlopen` 失败，所以 `rgpui-android` 对这类符号一律 `dlsym` 动态查
  （M2 照搬）。应用层自己加 NDK 调用时同理：高版本 API 先判 `android_get_device_api_level()`。
- 多 ABI：`cargo ndk -t arm64-v8a -t armeabi-v7a ...` 一次全出，
  与 `abiFilters` 保持一致，多出的 ABI 只增包体积。
### 自定义 cargo profile（`--profile <NAME>`）

`rgpui android build` 除 `--release` 外支持任意 Cargo profile 名，直接透传
`cargo ndk build --profile <NAME>`。例如项目在 `Cargo.toml` 定义了体积优先档：

```toml
[profile.size]
inherits = "release"
opt-level = "z"
lto = true
codegen-units = 1
strip = true
```

则可以用：

```bash
rgpui android build --profile size
```

规则：

- 优先级：CLI `--profile` > `rgpui.toml` 的 `[android] profile = "size"` > `--release` > cargo 默认 dev。
- 档位名任意（`size` / `min`、`fast` 等），只要 `Cargo.toml` 有对应 `[profile.<name>]`；
  显式 `dev` 档走 `assembleDebug`，其它自定义档（含 `size`）走 `assembleRelease`。
- 用自定义档时不要再叠加 `--release`，两者语义由 `--profile` 统一决定。
- `rgpui android run --profile size` 会按同一档位构建、安装并启动。

- release：Rust 侧在包的 `[profile.release]` 加
  `opt-level = "z" lto = true strip = true`（示例已可按需加），
  然后 `cargo ndk ... build --release -p hello_mobile` +
  `./gradlew assembleRelease`（`minifyEnabled=false`，Rust 符号不受 R8 影响，
  开了也减不了体积，反而可能误杀 NativeActivity 引用，保持关闭）。
- 自定义档位见上节；`rgpui.toml` 里写 `[android] profile = "size"` 可把体积档固化到工程，
  不必每次输 `--profile`。
- 体积预期：`rgpui android build` 的 debug 默认不生成 DWARF（`CARGO_PROFILE_DEV_DEBUG=0`），
  target 里的 .so 约为 strip 后的量级（不再出现 GB 级中间文件）；`strip` 后 .so 约几十 MB。
  需要 ndk-gdb 时在 `rgpui.toml` 设 `[android] debug_symbols = true`，中间文件会明显变大。
  release + `strip = true` + LTO 后回落到正常量级。构建前 CLI 会清理 `jniLibs/<abi>` 中
  非目标 `.so`，避免旧布局残留被打进 APK。

## 9. 安装运行与日志

CLI 一条命令完成「按 opts 构建 → 安装 → 强制停旧实例 → 启动 → 跟随 logcat」：

```powershell
rgpui android run                    # debug：cargo ndk build + Gradle + adb install + am start + logcat
rgpui android run --release          # release 版本，同样自动构建/安装/启动
rgpui android run --profile dev --features hot-reload   # debug 包，用于热更新调试
rgpui android build                  # 只构建，不安装
rgpui android install                # 只安装已构建的 APK
```

手动排查时才直接用 adb：

```powershell
adb devices                              # 确认真机在线
adb install -r <apk>                     # -r 覆盖安装保留数据
adb logcat -s hello_mobile               # 只看本应用 tag
adb logcat *:E                           # 全局错误兜底
adb shell am start -n com.example.hellomobile/.debug/android.app.NativeActivity  # 手动拉起（applicationIdSuffix 别漏）
```

崩溃三板斧：先看 `logcat` 的 `FATAL` + `backtrace` 行（M2 的 panic hook
会把 Rust panic 打出来）；`dlopen failed: library not found` 多半是
`lib_name` 与 crate 名对不上或 ABI 目录放错；`SIGSEGV` 看 `tombstone`
（`adb logcat -b crash`）。

## 10. 调用平台底层 API（给进阶开发者）

约束先行：**所有 GPUI 状态只碰 render 线程**（即 `android_main` 线程）；
Java UI 线程只做“收事件 → 进队列”，渲染线程 draining（双入口的
`host` 模式在 M3 候选，M1/M2 只有 `android-activity` 单路径）。

- 拿 `AndroidApp`：`bridge::android_app()`（`RwLock` 存一份，每次
  Activity 重建都更新，应用层不要自己再存——返回键退出后同进程重进
  会换新 `AndroidApp`，存旧的等于拿已销毁 Activity）。
  JVM/Activity 指针同理（`java_vm()` / `activity_as_ptr()`），
  `platform.rs` 的 JNI 调用都经这几个口。
- Rust 调 Java（JNI）：经 `bridge::with_env` 拿 `Env`，
  从 UI 线程调应用类必须走 `Activity.getClassLoader().loadClass()`
  （`FindClass` 用系统类加载器，找不到应用类，参考实现已踩坑）。
  光标锚点（`update_ime_position`）是现成的完整例子，直接看
  `window.rs` 的 `CursorAnchorInfo` 四步调用。
- 常用系统服务（M3 已落地）：剪贴板（`ClipboardManager`，见 §10.1）、
  打开链接（`ACTION_VIEW` Intent，见 §10.1）、通知与 SAF 文件选择/保存
  （见 §10.1.1；保存返回 `SavePath`，必须调 `commit()` 才真正导出到用户选择的 URI）。
- 主线程规则：`getWindow/setStatusBarColor` 这类 View 操作会跟 UI 线程抢锁，
  高频调用前先做“值未变跳过”缓存（参考 `LAST_CHROME_STYLE` 写法）。

### 10.0 冷启动页（避免黑屏）

`NativeActivity` 把 surface 直接交给原生渲染，窗口创建到首帧 present 之间不会自动显示
任何内容（surface 在首帧前是黑的）。CLI 模板与新工程默认内置两级启动页：

1. `RgpuiTheme` 用 `android:windowBackground` 铺 `@color/splash_background`，覆盖系统建窗阶段；
   Android 12+ 的 `values-v31/styles.xml` 同时把系统启动画面底色设为同一颜色；
2. `RgpuiSplash`（`launcher/rgpui/RgpuiSplash.java`）用独立 `PopupWindow` 盖住 surface，
   覆盖 `.so` 加载、字体预热与 GPU 渲染器初始化期，显示应用图标、名称、状态文字与加载动画。
   普通 View 挂 decorView 看不见，必须用 PopupWindow。

注意：`windowBackground` 里不要重复画应用图形，否则会先闪一个「只有图标」的页面，
再出现完整启动页，看起来像两个启动页。窗口底色与 PopupWindow 底色必须一致，过渡才连贯。

**主题配色**：启动页底色优先取 `rgpui_android::set_splash_background(0xRRGGBB)` 写入并持久化
的颜色，其次取资源 `@color/splash_background`（可在 `values-night/colors.xml` 覆写），
文字与加载动画按底色明暗自动切换。应用切换主题时同步调用：

```rust
rgpui_android::set_splash_background(0x0A0A0A); // 与当前主题背景同色
```

深色主题若要让 Android 12+ 系统启动画面也不闪白，还需按应用明暗模式同步系统夜间模式
（`UiModeManager.setApplicationNightMode`）或提供对应的 `values-night` 资源。

撤页时机是 **`renderer.draw(scene)` 真正 present 之后**：`window.rs` 调
`bridge::mark_first_frame_presented()` 置 `FIRST_FRAME_PRESENTED`，Java 轮询到即淡出（约
180ms），没有强制最短停留；如果首帧在 PopupWindow 弹出前就已呈现则直接跳过。空场景跳过
绘制时不会撤，避免露出黑 surface。Activity 重建时 Java 调 native `nativeSplashShown()`
重置标记，保证每轮冷启动都重新展示。

**关闭启动页（可选）**：第 1 级 `windowBackground` 不产生等待、始终保留以防黑屏，不受开关
影响。关闭第 2 级 PopupWindow 有三种方式（效果相同）：

- 项目 `rgpui.toml`：`[android]` 段写 `splash = false`（随工程固化）；
- `rgpui android init --no-splash` / `rgpui android sync --no-splash`：单次覆盖，命令行优先级最高；
- 关闭胶水已注入 `RgpuiSplash.ENABLED = false`，`show()` 变成空操作，首帧 present 直接呈现。

`rgpui config show` 里的 `android.splash` 显示当前生效值（默认 `true`）。`sync` 会在下次运行时
按配置/参数重写胶水 Java，因此切换后需重新构建 APK 才会生效。

### 10.1 开箱即用的三个调用（M3 前半已落地）

应用层（`target_os = "android"` 门控，桌面端同名调用为空操作）：

```rust
// 状态栏深底白字 + 导航栏深底（颜色 0xRRGGBB，None 表不动）
rgpui_android::set_system_chrome(&rgpui_android::SystemChromeStyle {
    status_bar_color: Some(0x101418),
    status_bar_style: rgpui_android::StatusBarContentStyle::Light,
    navigation_bar_color: Some(0x101418),
});

// 剪贴板走平台即可（真机经 JNI，桌面走各平台实现）
cx.write_to_clipboard(rgpui::ClipboardItem::new_string("hello".into()));

// 浏览器打开链接（真机 ACTION_VIEW，桌面默认浏览器）
cx.open_url("https://example.com");
```

注意：`set_system_chrome` 内部有同值跳过缓存，每帧调也无妨；
剪贴板读在真机失败时自动回退进程内缓存（读自己刚写的值一定命中）。

### 10.1.1 通知与 SAF 保存（M3-3，已真机验收）

通知与文件保存也走平台 API，不需要应用自己写 JNI：

```rust
let _ = cx.show_notification("rgpui", "热更新已连接");

let rx = cx.prompt_for_new_path(Path::new("/sdcard/Documents"), Some("note.txt"));
// 收到 Some(save) 后：写 save.path，再调用 save.commit() 导出到用户选择的 URI。
```

- 通知：`RgpuiNotifications` 负责渠道与显示，系统侧已确认 channel `rgpui_default`。
- 打开/目录：`ACTION_OPEN_DOCUMENT` / `ACTION_OPEN_DOCUMENT_TREE` 已接；
  仅 `com.android.externalstorage.documents` 的 primary/home/raw docId 且路径
  真实存在才映射本地路径，其他 provider 一律回退 `content://` URI，由
  `PickedPath::is_content_uri()` 标识。**第三方 provider 的 document id 是不透明
  的，绝不能当文件路径**——早期把以 `/` 开头的 docId 当绝对路径，会把整个文档树
  误映射到根目录 `/`（AND-003）。
- 通用 tree 导航：`list_directory` / `read_file` / `write_file` 支持 `content://`
  tree 与 document URI，可逐层深入任意 provider。胶水 `RgpuiPathPicker.listChildren`
  必须区分「根 tree URI」（`.../tree/<root>`，用 `getTreeDocumentId`）与「树内
  document URI」（`.../tree/<root>/document/<id>`，用 `getDocumentId`）；
  `DocumentsContract.isTreeUri()` 对两者都返回 true，不能用来判定，否则会在子目录
  抛 `IllegalArgumentException`。子 URI 形态须与父 URI 一致。
- 保存：`ACTION_CREATE_DOCUMENT` → `prompt_for_new_path()` 返回 `SavePath`；
  `SavePath::path` 是临时文件，写完必须 `SavePath::commit()` 才导出到用户选中的
  `content://` 目标。真机已验证文件落盘 23 字节，内容 `rgpui mobile SAF probe`，
  日志出现 `SAF 保存成功`。

### 10.2 系统 API 调用规范（M3-7，振动器/电量已落地）

新系统能力按四步接（以振动器为例，电量同理）：

1. **`bridge.rs` 加 JNI 小件**：经 `with_env`（当前线程自动
   attach/detach）→ `activity(env)` → `getSystemService("vibrator")` →
   按 `jni_sig!` 调方法；每次调用后 `exception_clear()`，出错回
   `Err(String)`，外层只记 `log::warn`，绝不 panic。
   服务对象为 `Vibrator`，`VibrationEffect.createOneShot(ms, amplitude)`
   需要 API 26+（minSdk 恰为 26）；普通权限 `VIBRATE` 声明即授，
   记得同时加到 `hello_mobile` 与 CLI 模板的 `AndroidManifest.xml`。
2. **`Platform` trait 加方法**（`platform.rs`）：如 `vibrate(&self, ms)` /
   `battery_status(&self) -> BatteryStatus`；类型（如 `BatteryStatus`）
   放 `platform.rs`，经 `pub use platform::*` 全 crate 可见。
3. **三端同步**：windows/macos/linux/web/ios 写桩
   （振动无操作、电量 `BatteryStatus::unknown()`）；android 的
   `SharedPlatform` 透传、`AndroidPlatform` 实装（真机走 JNI，
   主机 `#[cfg(not(target_os = "android"))]` 回退）；
   别漏 `test/platform.rs`（`vibrate` 录制时长向量，单测可断言）与
   `visual_test.rs`（透传）。
4. **应用层经 `cx` 调用**（`App::vibrate` / `App::battery_status`，
   照 `open_url` 模式）：`cx.vibrate(30)`；电量读一次存视图里，
   不要每帧 JNI（见 `hello_mobile` 的 `battery` 字段）。

```rust
cx.vibrate(30); // 短振 30ms（桌面端无操作）
let battery = cx.battery_status(); // level_percent: Option<u8>, charging: bool
```

### 10.3 输入法组合串（M3-2a，自定义 Activity）

`NativeActivity` 给不了 `InputConnection`（`onCreateInputConnection`
是 `View` 的方法，`Activity` 根本没有——javac 实证），中文拼音组词
必须自带 Activity + View，照 Godot/SDL 思路：

- `launcher.rgpui.RgpuiInputActivity(NativeActivity)`：挂 1px 的
  `RgpuiInputView`，`showKeyboard/hideKeyboard`（`runOnUiThread` 切线程），
  电池广播接收器也在此。包名固定与 `applicationId` 无关。
- `launcher.rgpui.RgpuiInputView(View)`：`onCheckIsTextEditor() == true`（绑定前提），
  `onCreateInputConnection` 填 `EditorInfo`（`inputType` 经 JNI 问 Rust
  的键盘类型）并返回 `RgpuiInputConnection`。
- `launcher.rgpui.RgpuiInputConnection(BaseInputConnection)`：提交方向全量透传
  JNI（组词/提交/删环绕/按键/动作）；查询方向现阶段回空（M3-2b 接快照）。
-manifest 的 activity 必须指 `launcher.rgpui.RgpuiInputActivity`
 （CLI 模板同改；`rgpui android run` 的启动组件也同步改了）。

Rust 侧三段式（线程规则见 `ime.rs` 模块头）：

1. JNI 入口（Java UI 线程）只入队（`IME_OPS`）+ 叫醒主循环，
   经 `bridge::run_jni`（异常转日志 + panic 截获，不 unwind 进 JVM）。
   注意：`.so` 是 framework 经 `loadNativeCode` 直载的，不走
   ClassLoader 登记，JNI 按名解析看不见符号——Activity 静态块里
   `System.loadLibrary("<lib名>")` 再登记一次（CLI 模板用
   `__RGPUI_LIB_NAME__` 占位符，`new` 时替换，缺失直接报错）。
2. 主循环 `drain_ime_ops` 取出，经 `AndroidWindow::handle_ime` →
   `input_callback` 合成 `PlatformInput::Ime` 交核心。
3. 核心 `Window::dispatch_ime_event` take/restore 输入处理器，
   经新增的 `PlatformInputHandler::apply_ime_event` 直调
   `InputHandler`（必须直调：便捷方法走 `AsyncWindowContext::update`，
   在 App 已借出时 `try_borrow` 失败会静默丢弃——联调血泪）。

联调教训（实现都对但屏上无字时查这两处）：白字白底——根视图
`.text_color(白)` 会继承进输入框，暗底白框必须给 `Input` 显式深色；
增量构建的旧 `.so` 曾多次污染验证（`NO_CERTIFICATES` / 符号缺失），
真机测试前认准 `mergeDebugNativeLibs` 重跑或直接 `clean`。

**硬件键 / 外接键盘**：软键盘字符由 `InputConnection` 上屏，而实体键盘与
`adb shell input text` 的可打印键走 `KeyDown`。`rgpui-android` 的应用若未消费
该按键（仅 shift 修饰），会把 `keystroke.key_char` 补发给当前聚焦的输入处理器。
所以输入框必须真正聚焦；自定义控件若要接收硬件键字符，需要注册
`PlatformInputHandler`，不能只画一个像输入框的元素。

**触屏焦点与系统返回键**：移动端触摸开始时会让当前输入框失焦、收软键盘，
但焦点会**降级到最外层可聚焦祖先**（通常是应用根容器）而不是清空。
按钮类控件会 `prevent_default()` 抑制自身聚焦，若窗口焦点被清成空，返回键
只剩合成根节点，应用根 div 的 `on_key_down` 收不到 Escape，系统会直接退出
应用。因此应用根节点要持久化一个 `FocusHandle`（构造时 `cx.focus_handle()`，
不要每帧新建），用 `.track_focus(&self.focus_handle)` 挂到根 div，并在
`on_key_down` 里对 Escape 调用 `cx.stop_propagation()` 再切页；页面切换后用
`window.focus(&handle, cx)` 主动恢复。详见 `skills/rgpui/references/focus-handle.md`。

**中文长句组合串（AND-001）**：`apply_ime_event` 的 `ImeEvent::SetComposing` 用
`ime_composing_caret(composing_len, cursor)` 计算光标，返回的是**相对新组合串**
的 UTF-16 偏移（`cursor>0` 相对末尾、`<=0` 相对开头并钳 0）。下游
`InputState::replace_and_mark_text_in_range` 会把 `new_selected_range_utf16` 再叠加
替换段起点，因此这里**绝不能混入文档的绝对偏移 `anchor`**——曾经把 `anchor` 加进
caret，单字/`newCursor=1` 时被钳制掩盖，长句游标记为 `0`（改拼音首字母）时光标
落到组合串末尾，逐词累积错位。判定组合串行为请写驱动真实 `apply_ime_event` 序列
的集成测试（含 `Snapshot` 读回光标），并做变异验证确认测试能捕获回退。

**权限提示**：新项目模板默认不声明 `INTERNET`。应用一旦启用局域网服务、
HTTP 客户端或 LLM 远程调用，必须在 `AndroidManifest.xml` 加
`<uses-permission android:name="android.permission.INTERNET" />`，否则 Android
上 `socket()` 直接 `EACCES`（表现为 `Permission denied (os error 13)`）。
同时胶水依赖 `androidx.core:core:1.13.1` / `androidx.fragment:fragment:1.5.4` /
`androidx.biometric:biometric:1.1.0` / `androidx.media:media:1.7.0`，并用
`resolutionStrategy.force` 把 `kotlin-stdlib-jdk7/jdk8` 统一到 1.8.22，否则
dex 报 `Duplicate class`。`rgpui android doctor` 会检查这些依赖并在缺失时告警。

### 10.4 退出应用（`cx.quit()` / 菜单退出 / 关闭最后窗口）

- **`cx.quit()` 在 Android 上就是退出应用**：框架先置退出标记让 `run_event_loop`
  退出，再经 `rgpui_android::bridge::finish_activity()` 调模板 Activity 的
  `exitApp()`（UI 线程 `finishAndRemoveTask()`），最后在主循环退出后触发
  `on_quit` → `App::shutdown`。应用层直接调 `cx.quit()` 即可，不需要自己写 JNI。
- **为什么必须 finish Activity**：`launchMode="singleTask"` 下按 Home 只是切后台；
  只跳出 native 循环不会销毁 Activity，用户再点桌面图标仍复用旧实例、停在上次
  页面、状态也不会重置。主动 `cx.quit()` 会把它从最近任务移除，下次打开是全新
  会话。老工程自定义 Activity 若没有 `exitApp()`，框架会回退直接调
  `Activity.finishAndRemoveTask()`（建议补上 `exitApp()` 保证切 UI 线程执行）。
- **退出确认放在应用层**：`App::quit()` 是同步请求，没有内置「有未保存修改先询问」；
  需要确认框的应用在菜单/返回键处理里先弹自己的确认，用户选「放弃并关闭 / 保存并
  关闭」后再调 `cx.quit()`。
- **在回调里调 `cx.quit()` 是安全的**：动作处理、窗口更新、`on_close` 回调中调用
  不会再触发 `RefCell already borrowed`——框架把真正的 `App::shutdown` 推迟到
  主循环退出后、无 `App` 借用时执行。
- **自定义 JNI 调用**：`rgpui_android::jni` 重导出了框架使用的 `jni` crate（版本
  自动对齐），应用侧无需在 `Cargo.toml` 另加依赖；调应用私有类仍须走
  `Activity.getClassLoader().loadClass()`。
- **关闭最后一个窗口**：Android 默认 `QuitMode::LastWindowClosed`，关掉最后一个
  窗口会触发 `cx.quit()` 并结束 Activity；需要后台驻留（托盘/服务型应用）时再设
  `cx.set_keep_alive_without_windows(true)`。

## 11. 移动端 UI 约束（cookbook，写应用前读一遍）

- 无悬停：`hover` 样式不能是唯一信息通道；点击目标 ≥ 44pt。
- 键盘：`Input` 获焦即弹键盘，用 `keyboard_height()` 给布局让位，
  不要写死底部边距。显隐 API（`show_keyboard` / `hide_keyboard`）M2 已有；
  获焦自动弹（焦点 hook）随自定义 Activity 记 M3，M2 由应用层按需调用。
- 安全区：状态栏/刘海/导航栏区域用 `AndroidWindow::safe_area_insets_logical()`
  避让，不要写死 dp；深浅色读 `window_appearance()`（`uiMode_night`），
  两者 M2 都有了。
- 滚动：以平台 `ScrollPhysics` 为准（M3 对齐 `ScrollPhysics::android`），
  应用层不重写摩擦系数；滚动条默认自动隐藏。
- 分屏密度：逻辑尺寸必须按 **Activity 配置密度** 换算（`AndroidApp::config().density()`），
  不要用 Application `AssetManager` 的基础密度；分屏/自由窗口会覆盖后者，
  用错会让 UI 整体缩小。框架已把密度放进共享 `AndroidDisplay`，变化时重发 resize。
- 横屏布局：`AppShell` 默认按窗口宽度切档，移动端想一直保留底部导航时传
  `AppShell::size_class(WindowSizeClass::Compact)`；网格可用「可用宽度 / 卡片最小宽度」
  算列数，注意 `flex_basis` 不含卡片 padding/border，需扣除后再布局。

## 12. FAQ

- **CI 能验什么？** `android-apk` job（ubuntu）用 `cargo ndk build` 编译
  `aarch64-linux-android`，这一步本身已完成类型检查，因此不再单独跑重复的
  `cargo check`；随后用 Gradle 组装 APK 并上传 artifact（`.github/workflows/ci.yml`）。
  软件渲染 runner 不跑真 GPU 单测（见 1.3.0 已知问题），本地真机验证
  （Samsung Note8 API 28）已通过。
- **Play 要求 64 位？** 2019 年起新应用必须含 64 位 `.so`，`arm64-v8a` 必打，
  只打 `armeabi-v7a` 会被拒。
- **`adb install` 报签名冲突？** 换了电脑/删了 debug.keystore，卸载重装。
- **Windows 长路径/空格？** 工程放短英文路径（如 `D:\work\rgpui`），
  Gradle 遇空格与超长路径会出玄学错误。
- **转屏黑屏？** 先确认 manifest 的 `configChanges` 含 `orientation|screenSize`；
  M1 无渲染所以是正常现象，M2 的 `TERM/INIT` 保图集逻辑落地后再验。

## 13. 开发提速与热更新

### 13.1 结论

- 常规改代码：仍要重编 `.so`、重新打包/安装 APK。
- rgpui 提供**实验性函数级热更新**（subsecond 机器码补丁）：只覆盖函数体、常量与字符串字面量等「内容改动」；改类型、结构体字段、函数签名、`static` 等结构改动仍需重装 APK。它依赖 debug 构建（`debug_assertions`），release / `size` 档下为空实现。
- 真机链路走 `rgpui android dev`，完整边界与原理见 [`docs/hot-reload.md`](../hot-reload.md)。

### 13.2 真机热更新工作流

新项目模板已内置热更新接线（`[features] hot-reload = ["rgpui/hot-reload"]`、`android_main` 的 ASLR 锚点/重绘钩子/`connect()`、桌面入口的 `connect()`）。已有旧项目需按 [`docs/hot-reload.md`](../hot-reload.md) §3 补齐。

```powershell
# 开发只需这一条：自动构建并安装带 hot-reload 的 debug 包 → 启动应用 → 盯源码
rgpui android dev
# 修改 src/lib.rs 里的字符串/常量并保存，界面下一帧自动更新（进程不重启、状态保留）
```

`android dev` 开头会自动执行 `android build --profile dev --features hot-reload` + `android install`
（固定用 dev 档，不受 `rgpui.toml` 默认 `profile=size` 影响），所以无需先手动 build / install；
改完代码直接保存，或停掉后重跑 `rgpui android dev` 会自动重装最新 debug 包。已有与当前源码一致的已装包时，
可加 `--no-install` 跳过开头的构建安装。`rgpui android run` 是构建+安装+启动的配置档打包流程，不是热更新。
`rgpui android dev` 默认从 `android/app/build.gradle.kts` 读取 debug 包名启动；如果手动起应用或改过包名，
用 `--no-spawn` / `--app-id` 指定。

### 13.3 可行的提速手段

| 手段 | 效果 | 说明 |
|------|------|------|
| 增量编译 | 大 | 不要 `clean`；只改应用 crate 时通常只重编少量 crate。 |
| 只构建目标 ABI | 大 | 模拟器用 `x86_64`，真机用 `arm64-v8a`；不要同时打多 ABI。 |
| 保持模拟器/设备常驻 | 中 | 省去启动模拟器和冷启动成本；`adb install -r` 替换安装。 |
| Gradle daemon/缓存 | 中 | 复用 `gradlew` 进程和构建缓存；避免频繁 `clean`。 |
| 只重装受影响 APK | 中 | 只构建/安装当前示例或应用，不重建无关示例。 |
| 缩小编译范围 | 中 | `cargo ndk ... build -p <app>`，避免 workspace 全量目标。 |
| 日志优先排查 | 中 | UI/布局问题先看 `adb logcat`、检查点日志、确定性复现，再决定是否重编。 |
| 发布/验证分离 | 小 | 日常用 debug；release 只在性能/体积/签名验证时做。 |

### 13.4 推荐开发循环

```powershell
# 1. 只构建受影响的 .so（示例：x86_64 模拟器）
cargo ndk -t x86_64 -P 31 -o crates/<app>/target/android/jniLibs build -p <app>

# 2. 增量打包并替换安装
cd crates/<app>/android
./gradlew.bat assembleDebug -Pemulator
adb install -r ../target/android/app/outputs/apk/debug/app-debug.apk

# 3. 只看相关日志
adb logcat -c
adb shell monkey -p <applicationId> -c android.intent.category.LAUNCHER 1
adb logcat -d | Select-String 'rukit|rgpui|FATAL|panic'
```

### 13.5 后续可研究方向

- **布局/资源热更新**：若未来把部分 UI 描述做成数据驱动（如 RON/JSON/脚本），可实现“资源级热更新”；但这不是 Rust 代码热更新。
- **桌面优先调 UI**：能在 Windows/Linux 桌面复现的布局问题，先桌面快速迭代，再到 Android 验证平台差异。
- **构建缓存**：团队环境可评估 `sccache`/共享 target dir；需注意 Android target 与宿主 target 分开。

## 14. 框架胶水与项目维护

### 14.1 什么是框架胶水

`android/app/src/main/java/launcher/rgpui/` 下的 Java 类是 rgpui 框架胶水，用于桥接 Android SDK 能力（NativeActivity 本身无法覆盖的部分）。当前包括：

| 文件 | 作用 |
|---|---|
| `RgpuiInputActivity.java` | 自定义 Activity，承载 IME/View/生命周期桥接 |
| `RgpuiInputView.java` | 输入视图，创建 `InputConnection` |
| `RgpuiInputConnection.java` | IME 提交/删除/组合文本桥接到 JNI |
| `RgpuiPermissions.java` | 权限查询/请求 JNI 桥接 |
| `RgpuiPermissionActivity.java` | 透明 Activity，接收权限回调 |
| `RgpuiPathPicker.java` | SAF 文档/目录选择 Activity |
| `RgpuiImagePicker.java` | 相册多选/拍照 JNI 桥接（`content://` 落盘到缓存） |
| `RgpuiPickerActivity.java` | 透明代理 Activity，转发 `startActivityForResult` 结果 |
| `RgpuiNotifications.java` | 通知渠道/显示 JNI 桥接 |

这些文件**由 rgpui 框架维护**，应用不应把业务逻辑写进去。

### 14.2 当前分发方式与限制

- `rgpui new` 会从 CLI 模板生成这些文件（快照）。
- `examples/hello_mobile`、CLI 模板、应用项目中的胶水需要保持一致。
- rgpui 升级后用 `rgpui android sync --dry-run` 预览差异、`rgpui android sync` 同步框架胶水 Java（会覆盖胶水文件）；长期目标是 AAR 化，让应用不再复制这些 Java 源码。

### 14.3 应用应自己维护的部分

- `applicationId` / 签名 / 图标 / 应用名 / 版本号
- 应用自己的 Java/Kotlin 代码（放应用包名下，不要放 `launcher.rgpui`）
- 应用特有权限、Service/Receiver、第三方 SDK、Manifest 配置
- Rust 业务代码

### 14.4 给已有代码项目接入 Android（已有工程，非 rgpui new 生成）

`rgpui android init` 不只服务新工程，也能给已有的纯 Rust 项目（如桌面 app）补出 Android
目标目录。流程和注意点：

1. **在含 `[package]` 的目录运行**：多 crate workspace 就进应用 crate（如 `crates/<app>`），
   生成 `crates/<app>/android/`；单 crate 项目（即使根 `Cargo.toml` 同时声明 `[workspace]`，
   如重构后的 rumark）直接在根目录运行，生成 `<root>/android/`。纯 workspace 根没有 package，
   CLI 会拒绝并提示进到应用 crate。
2. **生成模板**：`rgpui android init`。应用可定制文件（Gradle/Manifest/图标）只在缺失时创建，
   框架管理文件（胶水 Java、启动页资源、file_paths）每次覆盖；已有工程建议先看一遍 Manifest。
3. **Rust 侧就绪体检**：`init` 会打印缺失清单——`[lib] cdylib`、Android 目标依赖、
   `android_main` 入口。前两项用 `rgpui android init --fix-cargo` 自动补齐（保守追加，不覆盖
   已有 `[lib]` 的 features、workspace 继承）；第三项必须手工写，因为入口要调用应用自己的初始化。
4. **写 `android_main`**：新建 `src/lib.rs`，声明与应用入口相同的模块集合，导出入口。模板要点：

   ```rust
   #[unsafe(no_mangle)]
   fn android_main(app: android_activity::AndroidApp) {
       use rgpui::Application;
       use rgpui_android::bridge::{init_platform, install_panic_hook, shared_platform};
       android_logger::init_once(android_logger::Config::default().with_tag("myapp"));
       install_panic_hook();
       let _platform = init_platform(&app);
       let Some(shared) = shared_platform() else { return; };
       Application::with_platform(shared.into_rc()).run(|cx| {
           // 复用桌面入口的全局初始化，然后打开首个窗口
           open_main_window(cx);
       });
   }
   ```

   桌面 `main.rs` 与 `lib.rs` 若需共用窗口代码，把「打开主窗口」提到 `lib.rs` 里做成
   `pub fn`（桌面 `main.rs` 调用它），避免两处重复。参见 rukit-app / rumark 的落地实现。
5. **构建/安装/运行**：`rgpui android build [--release] [--features ...]` 等照常，仍从含 `[package]` 的目录运行。
   CLI 在 Android 上始终只构建 `--lib`（NativeActivity 仅加载 cdylib），因此桌面 `main.rs` 的
   `fn main` 不会与 rgpui-android 的 ASLR 锚点 `main` 冲突，无需给桌面入口加条件编译。
6. **关闭启动页**（可选）：在 `rgpui.toml` 写 `[android] splash = false`，或 `sync --no-splash`；
   详见 §10.0。

> 已有工程通常带较重的原生依赖（如 reqwest 的 native-tls、tree-sitter C 源码）。Android 交叉编译
> 若在这些第三方 crate 上失败，属于应用依赖链问题、不是 rgpui CLI 的问题：按需用 target cfg
> 收窄依赖或换纯 Rust 实现（如 rustls）后再构建。CLI 的体检只保证 rgpui 侧结构正确。

## 15. 应用自定义原生扩展

当应用需要 rgpui 尚未提供的 Android 能力时，优先按下面顺序选择：

1. **使用已有 rgpui API**：`App`/`Platform` 能力、现有 `rgpui-android` 桥接。
2. **通用能力回馈 rgpui**：如果多个应用都会用，优先加到 `Platform` trait / `App` 方法 / `rgpui-android`，并同步 CLI 模板。
3. **应用私有扩展**：仅当前应用需要时，在应用侧实现，不改框架胶水。

### 15.1 应用私有扩展最小模式

目录建议：

```text
android/app/src/main/java/com/example/myapp/
  MyNativeBridge.java        # 应用自己的 Java/Kotlin 桥接
src/android_ext.rs           # Rust 侧 JNI 调用封装
```

Java 侧（示例）：

```java
package com.example.myapp;

import android.content.Context;

public final class MyNativeBridge {
    public static String doSomething(Context ctx) {
        return "ok";
    }
}
```

Rust 侧（示例，应用 crate 内）：

```rust
#[cfg(target_os = "android")]
fn call_my_bridge() -> anyhow::Result<String> {
    let ctx = ndk_context::android_context();
    let vm = unsafe { jni::JavaVM::from_raw(ctx.vm().cast()) }?;
    let mut env = vm.attach_current_thread()?;
    let class = env.find_class("com/example/myapp/MyNativeBridge")?;
    let value = env.call_static_method(
        class,
        "doSomething",
        "(Landroid/content/Context;)Ljava/lang/String;",
        &[jni::objects::JValue::Object(&unsafe {
            jni::objects::JObject::from_raw(ctx.context().cast())
        })],
    )?.l()?;
    let s: String = env.get_string((&value).into())?.into();
    Ok(s)
}
```

> 说明：实际代码应按项目使用的 `jni` crate 版本调整 API；涉及 UI/Activity 的调用要在 Android 主线程执行。

### 15.2 约束

- **不要修改 `launcher.rgpui.Rgpui*`** 来承载业务逻辑；框架同步时会冲突或被覆盖。
- **不要把应用私有 SDK 绑进 rgpui core**；先在应用侧验证，通用后再抽象。
- **JNI/生命周期要保守**：UI 操作走主线程，避免持有跨线程无效的 `JNIEnv`/`JObject`，异常要转成日志或 Rust `Result`。
- **Manifest/Gradle 由应用维护**：新增权限、Activity、Service、Provider 时，在应用 `AndroidManifest.xml` 和 `build.gradle.kts` 中声明。
- **插件系统后置**：当前不引入 Flutter 式插件生态；先用 Platform API + 自定义扩展模式满足需求。
