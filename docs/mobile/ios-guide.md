# iOS 接入参考（M1 结构占位，真实现已移出当前版本范围）

> iOS 真实现已移出 1.9.0 待办：本机无设备、不承诺真机验收。
> `crates/rgpui-ios` 保留为独立占位 crate，不接入平台门面，也不参与
> 其他 crate 的依赖解析。本文档保留最小接线形状，供未来纳入范围时参考。

## M1 状态

- `crates/rgpui-ios`：`IosPlatform` 桩（窗口/显示器/文本系统空实现），
  版本 0.0.1，作为结构占位（已发布到 crates.io 占位名称，不随 workspace 版本号迭代）。
- `rgpui-platform`：已移除 iOS 目标依赖与 `current_platform()` 的 iOS 分支；
  iOS 目标会给出明确 `compile_error!`，避免误以为平台门面已支持 iOS。
- CLI 生成模板与移动示例不再声明 `rgpui-ios`，下游锁文件不会因占位 crate
  更新 Git 修订。
- `examples/hello_mobile`：iOS 真机入口符号 `rgpui_ios_register_app` 仍保留占位。
- CI：`mobile-ios` job 已暂停，当前版本不计划恢复。

```bash
# 仅占位 crate 自身可单独检查；平台门面在 iOS 目标会明确报错
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
cargo check -p rgpui-ios --target aarch64-apple-ios
```

## 未来接线清单（纳入范围时照此做）

1. **渲染**：`rgpui-wgpu` Metal 后端 + `CAMetalLayer`（参考
   `temp/gpui-mobile/src/ios/window.rs`），`IosPlatformWindow` 实现
   `PlatformWindow` 全量方法。
2. **文本**：CoreText 整形（`font-kit` 特性门，与 macOS 同栈）。
3. **Xcode 工程**：`xcodegen`（`project.yml`）或手动建 App Target，
   链接 `libhello_mobile.a`（staticlib），`main.m` 调注册符号后进 runloop。
4. **签名**：Apple Developer Team + Bundle ID（如 `com.example.hellomobile`），
   真机调试自动签名即可；上架走 Archive + App Store Connect。
5. **图标**：`Assets.xcassets` 的 AppIcon（1024 PNG 一张，Xcode 自动切尺寸）。
6. **输入**：UIKit 触摸 → 鼠标事件翻译 + 外接键盘 HID 映射（参考 `events.rs` /
   `text_input.rs`），键盘高度与安全区（`safeAreaInsets`）同 Android 语义对齐。
7. **示例**：`hello_mobile` 双端一致 + `migration-guide-1.3-to-1.4.md` 补 iOS 节。
