<p align="center">
  <img src="images/logo.svg" alt="rgpui logo" width="96" height="96">
</p>

# rgpui-book

> rgpui GPU 加速 UI 框架学习指南

## 目录

1. [快速入门](./01-getting-started.md) - 环境搭建与第一个应用
2. [实体系统](./02-entity-system.md) - Entity、Context 与生命周期管理
3. [订阅系统](./03-subscription.md) - 观察者模式的事件订阅与通知
4. [快捷键系统](./04-keymap.md) - Action、Keymap 与键盘事件分发
5. [异步任务](./05-async-tasks.md) - 后台任务、前台执行器与定时器
6. [元素系统](./06-elements.md) - Element trait、布局与绘制管线
7. [窗口管理](./07-window-management.md) - 窗口创建、视图与焦点管理
8. [组件库](./08-components.md) - 内置 UI 组件库使用指南
9. [元素检查器](./09-inspector.md) - 检查器启用、默认面板与自定义 recipe
10. [组件速查：按意图找组件](./10-component-picker.md) - 按"你想做的事"查组件，避免手搓现成控件
11. [常用功能：不止是组件](./11-common-features.md) - 剪贴板、通知、拖放、深链等平台能力
12. [触摸优先约束](./12-touch-first.md) - 44pt 命中区、无 hover 的替代通道、窄屏布局
13. [外部自动化：控制通道与 MCP](./13-mcp-control-channel.md) - 默认关闭与启停、命令暴露级别、好处/代价与安全清单
14. [终端渲染后端 rgpui-tui](./14-tui-backend.md) - 终端当帧缓冲、六种输出模式、接入方式与已知限制
15. [Android 移动端接入](./15-mobile-android.md) - 宿主工程、`rgpui` CLI、真机能力与边界
16. [1.9.0 新特性速览](./16-release-1.9.0.md) - 热更新、自适应组件、Surface、编辑器长行、无头工具链与演示索引
17. [rgpui CLI 使用指南](./17-cli-guide.md) - 环境体检、项目生成、多平台构建运行、配置、热更新与无头场景入口
18. [文档内联编辑：EditorInput](./18-editor-input.md) - `EditorInput` / `EditorMetrics`：与 `Input` 的区别、度量字段、点击进入编辑与对齐要点

## 关于 rgpui

rgpui 是基于 Zed 编辑器的 `gpui` 框架的跨平台移植版本。它提供了一套完整的 GPU 加速 UI 系统，适用于构建高性能的桌面应用程序。

### 核心特性

- **实体系统**：基于 Arena 分配器的高效实体管理，支持强弱引用
- **响应式事件系统**：观察者模式的订阅和通知机制
- **键盘事件分发**：层级化的按键事件处理管线
- **布局引擎**：基于 Taffy 的 Flexbox 布局
- **文本渲染**：GPU 加速的文本排版和渲染
- **平台抽象层**：支持 Windows、Linux（X11 / Wayland）、Web/WASM、Android 移动端，并提供不依赖 GPU 的终端渲染后端 `rgpui-tui`（macOS 代码保留但暂未真机验证）

### 架构概览

```
crates/
├── rgpui/           # 核心 UI 框架，平台无关逻辑
├── rgpui-platform/  # 平台选择入口（桌面 / Android / TUI）
├── rgpui-windows/   # Windows 平台实现
├── rgpui-macos/     # macOS 平台实现（代码保留，暂未验证）
├── rgpui-linux/     # Linux 平台实现（X11 / Wayland）
├── rgpui-web/       # Web/WASM 平台实现
├── rgpui-android/   # Android 平台实现
├── rgpui-ios/       # iOS 接线占位
├── rgpui-tui/       # 终端渲染后端（六种输出模式）
├── rgpui-cli/       # 统一 CLI（doctor / new / dev / scene / 平台子命令）
├── rgpui-wgpu/      # wgpu 渲染后端
└── rgpui-macros/    # 过程宏
```

> 注：Tokio 异步运行时集成已并入 `rgpui` 核心（`rgpui::tokio` 模块，feature `tokio` 门控），不再作为独立 crate 存在。
