# 移动端开发（Android 优先，iOS 预留）

> 开发文档：`mobile-dev-plan.md`（实现依据，每项完成后勾选）。

- 目标：同一套 `rgpui` 应用跑到 Android 真机；`rgpui-platform` 仍是唯一门面。
- 本机只有 Android 设备：真机验收以 Android 为准；iOS 只做结构预留 + CI `check`。
- 参考实现：`temp/gpui-mobile`（只借鉴架构，不合入 `gpui-pre` 快照代码）。
- 阶段：M1 骨架可编译 + CI 可验证 → M2 Android 真机点亮 → M3 体验对齐 → M4 发布收尾（iOS 真实现已移出范围）。

## 文档索引

- `mobile-dev-plan.md`：开发计划（含 §7 一平台一 crate 架构、平台扩展指南、应用侧胶水/扩展边界）。
- `android-guide.md`：Android 接入全指南（环境/依赖/编译/release/图标/证书/底层 API/胶水管理/自定义原生扩展/FAQ）。
- `ios-guide.md`：iOS 接线参考（结构占位；真实现已移出当前版本范围）。
- `linux-vm-verification.md`：Linux 热更新重绘钩子的虚拟机验证手册（Xorg/xrdp 虚拟机端到端验证通过）。
- `cli-guide.md`：移动端 CLI 使用指南（命令、参数、`rgpui.toml` 配置、框架胶水/同步/自定义扩展说明）。
- `cli-tool-plan.md`：CLI 实现状态与规划（已实现 P0/P1、规划 P2 init/sync、P3 AAR 化、插件系统后置）。
- 示例：`examples/hello_mobile/`（`README.md` 快速上手 + `android/` 最小宿主工程）。
- 发布内容以 [`CHANGELOG.md`](../../CHANGELOG.md) `[1.4.0]` 条目为准，
  保留模式的设计、收益、契约与证伪记录见 [`docs/retained-mode.md`](../retained-mode.md)。
