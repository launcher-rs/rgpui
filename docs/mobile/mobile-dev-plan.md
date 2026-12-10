# 移动端开发文档（Android 优先，iOS 预留）

> 实现依据本文档；每项完成后勾选。顺序：文档 → 骨架 → 真机点亮 → 体验对齐 → 发布。
> 库改动统一约定：中文文档注释、零 `#[allow(dead_code)]`、
> 公开 API 进 `prelude`（如适用）、改动包 clippy 干净。
> 本机只有 Android 设备：所有真机验收以 Android 为准；iOS 只做到
> “结构预留 + CI 可验证（`cargo check`）”，不做真机验收。

## 0. 背景与目标

- `rgpui` 目前只有桌面四后端（Windows / macOS / Linux / Web），
  统一入口是 `rgpui-platform::application()` / `current_platform()`。
- 用户只有 Android 设备，本项目的目标是在**不破坏桌面端**的前提下，
  让同一套 `rgpui` 应用能跑到 Android 真机上；iOS 结构同步预留。
- 参考实现为 `temp/gpui-mobile`（上游 `gpui-pre 0.3.5` + `wgpu 29` 的
  独立分支，不可直接合入；只借鉴架构）。
- 用户明确希望**好好利用 `rgpui-platform`**：移动端不另起门面，
  统一走 `rgpui-platform` 做 `#[cfg]` 分发。

### 本版本目标（DoD）

1. `docs/mobile/` 有完整开发文档（本文档 + README）。
2. 新增 `crates/rgpui-android`（Android 真机实现）与
   `crates/rgpui-ios`（结构预留，iOS 真机以后再验），
   均经 `rgpui-platform::current_platform()` 分发。
3. 新增 `TargetPlatform` / `is_mobile` 等运行时判断 API。
4. 新增 `examples/hello_mobile/`，桌面可 `cargo check`，
   Android 可 `cargo ndk` 出包并在真机点亮空白窗口。
5. CI 新增 Android（`aarch64-linux-android` check + 单测）与
   iOS（`aarch64-apple-ios` check）任务，本机只验 Android 真机。
6. `cargo check --workspace` / `cargo fmt --all` / 改动包 clippy /
   `cargo test --workspace` 全绿；AGENTS.md 完整性清单同步。

### 非目标

- 不做应用商店上架流程（签名、渠道包、各厂商推送）。
- 不做 `PlatformView`（原生 View 嵌入：地图/视频/相机预览）完整实现，
  只预留 trait/注册表位置（见 M3）。
- 不做移动端 IME 全量组合语义（先能弹出键盘 + 提交明文；组合串以后补）。
- 不做无障碍（TalkBack / VoiceOver）、应用内购、离线地图等 Tier 4/5 包。
- 不跟随上游 `gpui`，不合入 `temp/gpui-mobile` 的 `gpui-pre` 快照代码。

## 1. 参考实现调研结论（`temp/gpui-mobile`）

| 主题 | 参考实现做法 | 本项目取舍 |
|------|--------------|------------|
| 总入口 | `gpui_mobile::current_platform(headless)` 按 `target_os` 分发；iOS / Android 各一模块 | 照搬：`rgpui-platform::current_platform()` 增加 `android` / `ios` 分支 |
| Android 入口 | 双路径：`android-activity`（`android_main` 独占线程）+ `host`（Java Activity + `SurfaceView`，自有 render 线程，常驻跨重建） | M1 先 `android-activity` 单路径（简单）；`host` 路径记入 M3 候选 |
| 事件循环 | `poll_events(timeout)` + 延迟任务 `tick()` + vsync 门控 `frame_source`（只在 GPUI 请求帧时绘制） | 照搬三件套，但 `Platform::run` 语义按 `rgpui` 现状适配 |
| 渲染 | `gpui_wgpu::WgpuRenderer` + `CosmicTextSystem`；Android 偏好 Vulkan、回退 GLES；120Hz 按需 `dlsym` 查 `ANativeWindow_setFrameRate` | `rgpui-wgpu` 已是 `wgpu 30` + `cosmic-text 0.19`，直接复用；不锁 GLES 回退细节 |
| 窗口 | `AndroidWindow`（`ANativeWindow` + renderer `Mutex<Option<…>>`）+ `AndroidPlatformWindow: PlatformWindow`；`term_window` 只 `unconfigure_surface` 保图集 | 照搬生命周期语义（INIT/TERM/RESIZE 三态） |
| 输入 | NDK `MotionEvent` → 多点触摸扇出（`DOWN/UP` 只派受影响指针）；`KeyEvent` + JNI `getUnicodeChar` 回填 unicode | M2 落地；M1 先空实现可编译 |
| 键盘/IME | `RgpuiInputActivity`（`InputConnection` 多阶段组合）+ `show/hide_keyboard` + `keyboard_height` + `TEXT_INPUT_DIRTY` 强制帧 | M2 先明文提交；组合串/删除环绕记入 M3 |
| 安全区/深浅色 | `content_rect` 算 `SafeAreaInsets`；`Configuration.uiMode_night` 查深浅色；`SystemChromeStyle` 设状态栏/导航栏 | M2 落地安全区 + 深浅色；chrome 样式 M3 |
| 字体/Emoji | 显式加载 `/system/fonts/Roboto*` + `NotoSans*`；Emoji 检测 CBDT，有则用系统，否则读 APK `assets/fonts/NotoColorEmoji.ttf` | 照搬（`swash` 渲 CBDT，不啃 COLR v1） |
| 手势 | `ScrollPhysics::android()`（AOSP `OverScroller` 摩擦样条）+ 动量/惯性模块 | `rgpui` 已有 `scroll_physics.rs`，M3 对齐即可 |
| 运行时判断 | `TargetPlatform::{Android,IOS,MacOS,Linux,Windows,Web}` + `is_mobile()` | M1 落地（放 `rgpui-platform`，核心不膨胀） |
| 包生态 | `packages/*` 按 Flutter 插件逐个 feature 门控（url_launcher / sensors / …） | 本版本最多只做剪贴板/通知/文件选择最小集，其余记候选 |

### 与 `rgpui` 现状的关键差异（移植时注意）

- 参考实现基于 `gpui-pre 0.3.5`：`Platform::restart(binary, args)` 双参、
  `keyboard_mapper() -> Rc<…>` 等签名与 `rgpui 1.3` 不一致，
  **不可整文件复制，只能按 `rgpui::Platform` / `PlatformWindow` /
  `PlatformDisplay` / `PlatformDispatcher` 现行签名逐项实现**。
- `rgpui::Platform::restart` 为单参，`open_window(handle, options)` 语义不变，
  但 Android 原生窗口由系统创建（`INIT_WINDOW`），应用层不得在启动期直接 `open_window`。
- `rgpui-wgpu` 为 `wgpu 30`，参考实现为 `wgpu 29`：surface 配置
  （`WgpuSurfaceConfig` / `PresentMode`）以本仓为准。

## 2. 总体设计（充分利用 `rgpui-platform`）

```text
应用层
  └─ rgpui_platform::application()          # 唯一门面，不写 #[cfg]
       └─ current_platform(headless)
            ├─ windows / macos / linux / web   # 现状不动
            ├─ android → rgpui_android::AndroidPlatform::new()
            └─ ios     → rgpui_ios::IosPlatform::new()   # M1 仅预留

rgpui-android（新 crate）
  ├─ platform.rs    # AndroidPlatform: Platform（执行器/显示器/窗口表/剪贴板最小集）
  ├─ window.rs      # AndroidWindow + AndroidPlatformWindow: PlatformWindow
  ├─ display.rs     # AndroidDisplay: PlatformDisplay
  ├─ dispatcher.rs  # AndroidDispatcher: PlatformDispatcher（ALooper 主队列 + 线程池后台）
  ├─ keyboard.rs    # 键码映射 + 布局（M1 桩，M2 接 JNI）
  ├─ text_system.rs # 复用 rgpui-wgpu::CosmicTextSystem + 系统字体/Emoji 装载（M2）
  ├─ bridge.rs      # android-activity 入口、事件循环、frame_source（M2）
  └─ lib.rs         # current_platform() + TargetPlatform 重导出

rgpui-ios（新 crate，M1 仅桩）
  └─ lib.rs         # IosPlatform 桩：除 text_system 外全默认/host 报错，
                       # 保证 --target aarch64-apple-ios 可 check
```

- `TargetPlatform` / `is_mobile()` / `SystemChromeStyle` 等移动端公共类型
  放在 `rgpui-platform`（`mobile.rs`），`rgpui-android` / `rgpui-ios` 按需引用，
  桌面端零开销。
- 平台特有依赖一律 `target.'cfg(target_os = "...")'.dependencies` 门控，
  主机 `cargo check --workspace` 必须通过；真机依赖（`android-activity` /
  `ndk` / `jni`）只在 Android target 下编译。
- `rgpui` 核心不新增移动端分支（除非 `Platform` 缺可选中性证明必须加默认方法）。

## 3. 分阶段计划

### M1. 骨架可编译 + CI 可验证（本 PR 第一刀）

- [x] M1-1. 本开发文档 + `docs/mobile/README.md`。
- [x] M1-2. `TargetPlatform`（`Android/IOS/MacOS/Linux/Windows/Web` +
      `is_mobile/is_desktop/is_android/is_ios` + `target_platform()` +
      `DEFAULT_PLATFORM`）落 `rgpui-platform::mobile`，中文文档注释，
      host 单测覆盖全分支映射。
- [x] M1-3. 新 crate `rgpui-android`：`AndroidPlatform`（`Platform` 全量实现，
      渲染先空/`NoopTextSystem`，窗口先 1080×1920 逻辑桩 + 空图集），
      主机可 `check/test`，Android target 可 `check`。
- [x] M1-4. 新 crate `rgpui-ios`：`IosPlatform` 桩（同 M1-3 标准，
      保证 `--target aarch64-apple-ios check` 通过，真机实现记 M4）。
- [x] M1-5. `rgpui-platform` 接线：`current_platform()` 增加
      `android` / `ios` 分支 + `mobile` 模块重导出；
      `Cargo.toml` 增加两 crate 的 target 门控依赖。
- [x] M1-6. `examples/hello_mobile/`：三端共享视图 + `android_main` 入口 +
      `android/` 最小宿主工程（manifest/gradle/图标/签名配置），
      桌面可 `cargo check/run`，Android 可 `cargo ndk` 出包。
- [x] M1-7. CI：新增移动端双 job（`mobile-android` 在 ubuntu 跑
      `aarch64-linux-android` check + 移动端主机单测；`mobile-ios` 在 macOS
      跑 `aarch64-apple-ios` check——iOS 依赖链含 `psm`，其构建脚本依赖
      `xcrun`，只能在 macOS runner 上验证），`fmt` 循环加入两新 crate；
       AGENTS.md 完整性清单同步移动端条目。APK 组装已进 CI（`android-apk`，见 M2-6）。
- [x] M1-8. 收尾验证：`cargo check --workspace` / `cargo fmt --all` /
      改动包 clippy / `cargo test -p rgpui-platform -p rgpui-android -p rgpui-ios`。
      另本地实测：`--target aarch64-linux-android` 双 check 通过；
      iOS target 本地因 `psm` 构建脚本依赖 `xcrun` 过不了，已转 `mobile-ios`
     （macOS runner）覆盖，见 M1-7。

### M2. Android 真机点亮（代码已落地，真机验证见 M2-6）

- [x] M2-1. `bridge.rs`：`android_main` + `init_platform` +
      `run_event_loop`（`poll_events` + `tick` + vsync `frame_source`），
      `Platform::run` 阻塞语义打通（`finish_launching` 延后到 `INIT_WINDOW` 后）。
      另：核心无 `frame_waker`，帧需求改由“输入/主任务数/文本脏”补
      （见 `bridge.rs` 模块文档，不碰核心）。
- [x] M2-2. `window.rs` 真实现：`ANativeWindow` → `wgpu` surface
      （`raw-window-handle` + `rgpui-wgpu`，`Mailbox`），
      `INIT/TERM/RESIZE` 三态 + `unconfigure_surface` 保图集，
      同 `ANativeWindow` 重建走 `destroy` + `recover`（防 `IN_USE_KHR`）。
- [x] M2-3. 输入：`MotionEvent` 多点扇出（含 `PointerDown/Up` 单指过滤）+
      `TouchId` 单调 + `FlingGuard` + `KeyEvent` + JNI `getUnicodeChar`，
      触摸坐标按 `scale_factor` 转逻辑像素；软键盘明文经全局回调先行。
- [x] M2-4. 文本/字体：`CosmicTextSystem` + `/system/fonts` 装载 +
      CBDT Emoji 检测 + APK assets 兜底；`keyboard_height` + `TEXT_INPUT_DIRTY`。
      组合串/`InputConnection` 随自定义 Activity 记 M3（`NativeActivity`
      下只有按键明文，见 `bridge.rs` 软键盘节）。
- [x] M2-5. 显示/系统：`AndroidDisplay`（`content_rect` → 安全区，
      `density` → `scale_factor`）+ 深浅色（`uiMode_night`）+
      `request_high_frame_rate`（`dlsym`，低版本不炸）。
- [x] M2-6. 真机验证（需 Android 设备）：`hello_mobile` 出包 →
      首帧 + 触摸 + 键盘 + 深浅色 + `adb logcat` 无 panic；
      通过后把 APK 组装（`cargo-ndk` + `assembleDebug` + artifact 上传）
      接进 CI（`.github/workflows/ci.yml` 的 `android-apk` job，
      依赖 `mobile-android`，strip 后上传 debug APK artifact）。
      打包步骤见 `android-guide.md` §8。
      进展：`cargo ndk -t arm64-v8a -P 31 build -p hello_mobile`
      在开发机已通（NDK 27，`libhello_mobile.so` 链接成功，
      `ANativeActivity_onCreate` + `android_main` 符号确认导出）；
      注意 `cargo-ndk 4.x` 平台 flag 是大写 `-P`（小写 `-p` 会被当包名，
      报 `unknown package`，见指南 §8 注）；`./gradlew assembleDebug`
       已通（wrapper 已提交）；**真机验证完成**：Samsung Note8（API 28）
       安装启动、首帧渲染、触摸转鼠标、`logcat` 无 panic；返回键按消费
       状态放行系统默认（`bridge.rs` KeyEvent 分支，DOWN/UP 配对）。
       返回退出后同进程重进闪退已修：`PLATFORM`/`ANDROID_APP` 由
       `OnceLock` 改 `RwLock`（每次 `android_main` 重建平台，旧实例
       `Drop` 注销 looper）+ 分发器构造时 `ALooper_acquire`/
       析构时 `removeFd → close → release`（旧线程死后 looper 即析构，
       不持有会 `FORTIFY: pthread_mutex_lock called on a destroyed mutex`
       直接 SIGABRT，tombstone 实证）+ `frame_source::install()` 重置
       残留帧标志。真机验证：启动→返回→重进×2，同进程同 pid，
       前台渲染正常，全程无 panic/abort。

### M3. 体验对齐（设备无关部分已落地，真机/IME 待验证）

- [x] M3-1. 手势（设备无关部分）：触摸直达核心识别器 + `FlingGuard`
      防惯性轴锁定（M2 已有）；`gestures.rs` 新增 `android_gesture_tuning()`
      （`OverScroller` 手感：衰减 0.994/拍，单测锁定）。
      注：核心 `GestureTuning`/`PlatformGestures` 暂无消费方，
      平台注入等核心接线后再做；真机手感以 `adb` 实测为准。
- [x] M3-2. IME 组合（M3-2a 提交方向已通，查询方向记 M3-2b）：
      自定义 Activity（`launcher.rgpui.RgpuiInputActivity` + 1px
      `RgpuiInputView` + `RgpuiInputConnection`，包名固定与 JNI 对应；
      示例与 CLI 模板 + manifest + `new` 落盘/校验 + `run` 启动组件
      全同步）→ JNI 入队（`run_jni` 保 JVM）→ 主循环消化 →
      `PlatformInput::Ime`（core 新增 `ImeEvent` + 分发直调
      `PlatformInputHandler::apply_ime_event`，绕开 `update` 借用坑）→
      聚焦输入框。`KeyboardType` 经 `EditorInfo.inputType` 生效。
      真机实测（Note8 + 百度输入法）：弹键盘、拉丁提交可见、
      候选栏正常、电量广播实时刷新（`dumpsys battery set` 模拟拔线
      即变，关掉了用户报的“拔线不更新”）。
- [x] M3-2b. IME 查询快照 + 软键盘优先返回键：
      native 单向推送 `ImeSnapshot`（文本/选区/组合区）到 Java
      `RgpuiInputConnection` 本地 volatile 缓存，`getTextBefore/AfterCursor`、
      `getSelectedText`、`getExtractedText` 同步查缓存，绝不阻塞 UI 线程等 native；
      `setSelection` 经 `nativeSetSelection` → `ImeEvent::SetSelection` 回核心；
      `deleteSurroundingTextInCodePoints` 按 UTF-16 字符边界换算删除范围
      （不劈 emoji 代理对）；非 IME 路径改文本也经 `SNAPSHOT_DIRTY` 刷新快照。
      软键盘高度经 `ViewTreeObserver.OnGlobalLayoutListener` 回传 Rust
      `keyboard_height()`（dp，超 100px 才算展开），BACK 键在键盘展开时
      先收键盘并吞掉配对 DOWN/UP（`back_key_action` 纯函数 + 主机单测锁定），
      键盘收起且应用未消费才放行系统退出。主机单测 + 双 Android target
      check 已过；中文输入法/删除边界的真机联调待设备。
- [x] M3-3. 系统集成最小集：`SystemChromeStyle`
      （状态栏/导航栏底色 + 文字深浅，`dlsym` 式兼容写法，同值跳过 JNI）+
      剪贴板 JNI 实装（`ClipboardManager`，失败回退进程内缓存）+
      `open_url`（`ACTION_VIEW` Intent）；通知（`RgpuiNotifications` + `show_notification`）与
      SAF 文件选择已接：`ACTION_OPEN_DOCUMENT` 打开、`ACTION_OPEN_DOCUMENT_TREE` 目录选择
      （primary/home/raw 映射本地路径，其他 provider 回退 `content://` URI，由
      `PickedPath::is_content_uri()` 标识）、`ACTION_CREATE_DOCUMENT` 保存
      （`prompt_for_new_path` 返回 `SavePath`：先写临时文件，`commit()` 导出到用户选择的
      `content://` URI；SAF 失败回退本地导出路径）。
      真机验收：通知由系统侧确认 channel `rgpui_default`；保存文件正确落盘（23 字节，
      内容 `rgpui mobile SAF probe`），日志出现 `SAF 保存成功`。
- [x] M3-4. `PlatformView` 预留：`PlatformViewId/Bounds/Params/View/Factory/`
      `Registry/Handle` 全量落地（`platform_view.rs`，注册/命中/销毁 4 单测，
      命中测试串行化防全局单例串扰）。真机合成已补：因 `NativeActivity` 用
      `takeSurface()` 把窗口 surface 交给 native，普通 View 挂 decorView 不可见，
      改由独立 `PopupWindow` 承载（见 `1.9.0-todo.md` A4），`hello_mobile` 真机
      挂载/点击/移除已验证。
- [x] M3-5. 性能：`frame_pacer`（120Hz `dlsym`）、空场景跳帧、
      后台 `term_window` 停帧（M2 已有）；`rgpui_story` 移动端冒烟
      （真机验证，不要求全页适配）。
      **验收（2026-12-10，SM-N9500 / Android 9）**：
      - `frame_pacer` 9 个单测原先被 `#[cfg(target_os="android")]` 锁在真机 target，
        主机跑不到；模块本身平台无关（纯 `Cell`/`Instant`），已移出 cfg，主机
        `cargo test -p rgpui-android --lib frame_pacer` 9/9 通过。
      - 真机空闲跳帧：启动 2 帧后静止 5s 无新 draw，触摸后恰好 1 帧
        （logcat `draw：quads=45 ... present=true`），按需唤醒工作正常。
      - 空场景跳帧：`AndroidWindow::draw` 对 `scene_is_empty` 直接 return，
        避免上游清屏后 present 闪黑一帧。
      - `rgpui_story` 只有 trunk/web 工程、无 Android 宿主；移动端冒烟以
        `hello_mobile`（同为 rgpui 组件栈）真机验证替代，story 全页适配不在范围。
- [x] M3-6. CLI（`cargo rgpui`）真机 e2e：`doctor`（全绿；
      修过 `run_cmd` 只收 stdout 导致 `java -version` 永远判空，
      改合并 stderr）→ `new cli_test`（模板 + 防错校验通过）→
      `build`（74.6MB APK）→ `install`（`adb install` Success）→
      `run`（修过包名推导：从 crate 名拼改为读
      `app/build.gradle.kts` 的 `applicationId` + debug
      `applicationIdSuffix`，`install.rs` 单测锁定解析）→
      真机启动到前台。另修两处 `gradlew` 无 +x：
      `hello_mobile` 与 CLI 模板 `git update-index --chmod=+x`，
      且 `new` 在 Unix 下生成后显式 `0o755`（否则 CI `android-apk`
      `./gradlew` 报 `Permission denied` exit 126）。
- [x] M3-7. 手机系统 API 调用规范（`android-guide.md` §10.2 +
      本条验收）：JNI 小件统一走 `bridge.rs`（`with_env` +
      当前线程自动 attach/detach）+ `exception_clear` +
      失败回退（未知/空操作），绝不 panic；
      `Platform` trait 加方法 → 三端（windows/macos/linux 桩 +
      android 实装 + ios 桩）同步 + `test` 录制 + `visual_test` 透传。
      首批按此规范落地：振动器（`Vibrator` + `VibrationEffect`，
      需 `VIBRATE` 权限，示例与 CLI 模板 Manifest 已声明）+
      电量（粘性广播 `ACTION_BATTERY_CHANGED`，`BatteryStatus`）。
      真机实测（Note8）：点击短振 + 电量 `Some(100)/charging=true`，
      无警告无崩溃；返回→重进回归通过。主机单测锁定
      `AndroidPlatform` 回退路径 + CLI `extract_gradle_string` 解析。
- 其他示例（`rgpui_story` 全页、`image_showcase` 等）移动端适配
  全部暂缓：只保 `hello_mobile` 一个可跑示例，其余等 M3-7 之后
  按需单列，不在本版本展开。

### M4. iOS 跟进 + 发布（本机无设备，只保 CI + 文档）

- [ ] M4-1. `rgpui-ios` 真实现（`UIKit` + Metal via `rgpui-wgpu` +
      CoreText/系统字体），`--target aarch64-apple-ios(-sim)` check + 冒烟。
- [ ] M4-2. 双端 `hello_mobile` 一致 + `migration-guide-1.3-to-1.4.md`
      （新增平台分支、Android 打包、触摸优先约束）。
- [ ] M4-3. CHANGELOG 移动端节 + `cargo publish --dry-run`（新增两 crate）+
      AGENTS.md 索引/清单收尾 + single PR 合入 main（Squash）。

## 4. 触摸优先约束（应用层 cookbook，M3 前写入 `rgpui-book`）

- 移动端无悬停：`hover` 样式不可作为唯一信息通道。
- 点击目标 ≥ 44pt；`Input` 获焦即弹键盘，键盘高度经 `keyboard_height()` 避让。
- 手势与滚动冲突时，以平台 `ScrollPhysics` 为准，不在应用层重写摩擦系数。

## 5. 风险与对策

| 风险 | 对策 |
|------|------|
| `Platform` trait 签名与参考实现漂移 | 以本仓 `platform.rs` 为准逐项实现；编译器报错即文档 |
| NDK / `android-activity` 版本碎（r25+ / API 26+） | M1 只定 `android-activity 0.6` + `ndk 0.9` + `jni 0.22`；升级单列 PR |
| Vulkan 设备差异（Intel 本机崩溃先例） | 真机只认 `adb` 实测；CI 只做 `check` 不跑 GPU 单测 |
| `ANativeWindow` 重建黑屏/崩溃 | 照搬 `surface_window_addr` 比对 + `replace/recover` 双路径 |
| 主线程断言（`App` 必须建在 looper 线程） | 平台与 `App` 同线程构造；`host` 双路径记候选不并行开工 |
| iOS 无真机 | 只保 `check` + 文档，不承诺 M4 真机验收 |

## 6. 收尾验证（M1 / 总体验收各跑一次）

- `cargo check --workspace` / `cargo fmt --all` /
  `cargo clippy -p rgpui-platform -p rgpui-android -p rgpui-ios --all-targets -- -D warnings` /
  `cargo test -p rgpui-platform -p rgpui-android -p rgpui-ios`
- `cargo check -p rgpui-android --target aarch64-linux-android`（CI；本机有 NDK 可同跑）
- `cargo check -p rgpui-ios --target aarch64-apple-ios`（CI）
- Android 真机（M2 起）：`hello_mobile` 首帧 + 触摸 + 键盘 + 深浅色
- AGENTS.md 完整性清单全过；CHANGELOG 追加移动端节（M4）

## 7. 架构决策：一平台一 crate + 平台扩展指南

> 结论：不照搬 `temp/gpui-mobile` 的单 crate，沿用本仓“一 OS 一 crate、
> `rgpui-platform` 统一分发”的既定架构。本节记录决策依据，
> 并规定将来扩展新平台（鸿蒙等）时照同一套路加 crate 即可。

### 7.1 为什么不照搬单 crate

`temp/gpui-mobile` 把三层东西装进了一个 crate（实测行数）：

| 部分 | 规模 | 应属层级 |
|------|------|----------|
| `android/` | ~7.7k 行 | 平台实现 |
| `ios/` | ~4.2k 行 | 平台实现 |
| 根共享（`target_platform` / `momentum` / `frame_pacer` / `platform_view`） | ~2k 行 | 移动端公共 infra → 归 `rgpui-platform::mobile` |
| `components/`（glass / material UI 组件） | ~17k 行 | UI 组件 → 归 `rgpui` core，不进 platform 层 |
| `packages/`（url_launcher / sensors / …） | 30 个目录 | 插件生态 → 按需 feature 门控，后续再议 |

对照本仓现状：`rgpui-windows` 13k 行 / `rgpui-macos` 12.7k 行 /
`rgpui-linux` 13.3k 行 / `rgpui-web` 2.7k 行，`rgpui-platform` 仅 157 行纯分发。

决策理由：

1. **单 crate 是外部 fork 的无奈之举**：`gpui-mobile` 作为独立仓库必须发成一个
   `gpui-pre-mobile` 包供外部依赖，合在一起最省事。我们是 workspace monorepo，
   拆 crate 零成本，没必要吃这个亏。
2. **依赖隔离**：`ndk` / `jni` / `android-activity` 只进 `rgpui-android`，
   `objc2` 只进 `rgpui-ios`。单 crate 也能 `cfg` 门控，但 manifest 里多套
   target 依赖堆在一起，review 和排障都难受；每加一个平台就多一块 `cfg`。
3. **独立演进**：本机只有 Android 设备，android 会高频迭代而 ios 基本不动。
   分开后 `rgpui-android` 发版不用带上 `rgpui-ios`；单 crate 则版本号耦合。
4. **增量编译小**：改 Android 不重编 iOS（反之亦然）；CI 可按 target 独立 check。
5. **本版本背不动它的 `components/` + `packages/`**：17k 行 UI 组件与 30 个插件
   本来就不属于 platform 层，不随本次合入。

### 7.2 本版本范围：只做 Android + iOS

- Android：M1 骨架 → M2 真机点亮 → M3 体验对齐（本机可验，全量投入）。
- iOS：M1 结构桩（保证 `--target aarch64-apple-ios check` 通过）→ M4 真实现
  （无真机，只保 CI + 文档，不承诺真机验收）。
- 其他平台（鸿蒙等）：本版本不建 crate、不写实现，只按 §7.3 留好扩展位。

### 7.3 扩展新平台时照此办理（以鸿蒙为例）

1. 新建 `crates/rgpui-ohos`（`Cargo.toml` + `src/rgpui_ohos.rs`），
   实现 `Platform` / `PlatformWindow` / `PlatformDisplay` /
   `PlatformDispatcher`，平台特有依赖一律
   `target.'cfg(...)' .dependencies` 门控，保证主机 `cargo check --workspace` 通过。
2. `TargetPlatform` 加变体（如 `HarmonyOs`）+ `is_*()` 判断，
   `target_platform()` / `DEFAULT_PLATFORM` 跟进 `cfg` 分支。
3. `rgpui-platform` 的 `current_platform()` 加一个 `cfg` 分支；
   `Cargo.toml` 加对应 target 门控依赖。
4. CI 的 `mobile-check` job 加对应 target 的 `cargo check -p rgpui-ohos`。
5. 示例：`examples/hello_mobile/` 能在新平台点亮（或至少可 check），
   AGENTS.md 完整性清单同步新平台条目。

### 7.4 应用侧胶水、扩展与插件边界

平台 crate（`rgpui-android/ios/ohos`）负责 **Platform 实现**；应用侧 Android/iOS 工程里的少量 Java/Kotlin/ObjC/Swift 文件是**框架胶水**，用于桥接系统 SDK 能力（IME、权限、文件选择、通知等）。

- **胶水分发**：当前通过 CLI 模板/示例复制；规划 `cargo rgpui android init/sync`（iOS 同理）做生成与同步；长期目标是 AAR / Swift Package / xcframework 化，减少应用仓库复制源码。
- **自定义扩展**：应用私有原生能力放应用自己的包名/模块中，通过 JNI/FFI 调用，不修改 `launcher.rgpui.*` 框架胶水。通用能力再提升到 `Platform` trait / `App` API。
- **插件系统后置**：不提前做 Flutter 式完整插件生态。先稳定核心能力、胶水分发、init/sync 和自定义扩展约定；等第三方能力需求明确后再评估插件系统。
