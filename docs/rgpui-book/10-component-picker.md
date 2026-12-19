# 组件速查：按意图找组件

这一章不是按模块罗列 API，而是按**你想做的事**找组件。写 UI 之前先扫一眼这张表：如果表里已经有现成组件，就用它，不要拿 `div` / 两个 `Button` 手搓同类行为。

> 这一章同时给人和 AI 用。AI 编程助手应先读本章再写代码；人翻目录或看截图时，也能靠"这个长什么样"快速想起组件名。

配套的可交互原型在 `docs/rgpui-docs/`：每个组件页都有样式页签，点击后预览和代码同步切换；
代码块右上角有复制按钮，可直接复制当前用法。本地用 `cargo +stable run` 或 `trunk serve` 启动。

![交互组件文档：点击样式页签后预览与代码同步切换](images/docs-component-variants.png)

## 选择类

| 你想做的事 | 用这个 | 不要这样写 |
|---|---|---|
| 开 / 关一个设置 | `Switch` | 两个 `Button` 切换文字 |
| 勾选一个选项 | `Checkbox` | `div` + 手写对勾 |
| 多选一 | `Radio` | 多个 `Button` 维护选中态 |
| 分段切换（日 / 周 / 月） | `ToggleGroup` | 一排 `Button` 自己管 index |
| 保持按下态的单个按钮 | `Toggle` | `Button` + 手动改样式 |
| 从下拉列表里选一个 | `Select` / `ComboboxState` | 自己画浮层 + 列表 |
| 输入验证码 / OTP | `OtpInput` | 多个 `Input` 手动拼接 |
| 输入标签并回显 | `TagInput` | `Input` + 自己画 chips |
| 数字增减（带边界/禁用态） | `Stepper` | 两个 `Button` 手动钳制数值 |
| 语音输入按钮 | `SpeechInput` / `SpeechState` | 自己画麦克风按钮 + 维护聆听状态 |

```rust
use rgpui::{Switch, prelude::*};

Switch::new("live")
    .checked(live)
    .on_change(|on, _, cx| {
        // on: bool，直接写回状态
    });
```

## 导航类

| 你想做的事 | 用这个 | 什么时候不用 |
|---|---|---|
| 左侧应用导航（图标 + 标签 + 选中态） | `Sidebar` / `SidebarItem` / `SidebarSection` | 文件菜单用 `Backstage`；可停靠面板用 `TaskPane` |
| 顶部标签页 | `TabBar` / `Tabs` | 只有两三个静态页签时也可以用 `ToggleGroup` |
| 面包屑层级 | `Breadcrumb` | — |
| 步骤条 | `Steps` | — |
| 时间线 | `Timeline` | — |
| 文件树 / 目录树 | `Tree` / `TreeState` / `TreeItem` | 自己递归 `div` 维护展开态 |
| 分页 | `Pagination` | — |
| 顶部/侧边菜单组 | `NavigationMenu` / `SegmentedNav` | 一排裸 `Button` |
| 全屏应用菜单（文件 / 打开 / 选项） | `Backstage` | 不是普通左侧导航 |
| 可停靠、可自动隐藏的工具面板 | `TaskPane` | — |

## 反馈与浮层

| 你想做的事 | 用这个 | 不要这样写 |
|---|---|---|
| 悬停提示 | `Tooltip` | `div` + `on_hover` 自己画气泡 |
| 确认弹窗 | `Dialog` / `AlertDialog` | 自己写遮罩 + 居中盒子 |
| 轻量通知 / 吐司 | `Notification` / `Toast` | — |
| 右键菜单 | `ContextMenu` | — |
| 下拉菜单 | `DropdownMenu` | — |
| 锚定浮层 / 弹出面板 | `Popover` | 自己算绝对定位 |
| 侧滑抽屉 / 底部抽屉 | `Drawer` / `BottomSheet` | 自己写遮罩 + 动画 |
| 状态徽标 / 计数 | `Badge` | — |
| 头像与在线状态 | `Avatar` / `AvatarStatus` | 自己拼圆形 `div` |

## 布局与容器

| 你想做的事 | 用这个 | 不要这样写 |
|---|---|---|
| 圆角 + 阴影卡片 | `Card` | `div().bg(...).rounded(...).shadow(...)` 到处复制 |
| 底部状态栏 | `StatusBar` / `StatusBarItem` | — |
| 顶部标题栏 | `TitleBar` | — |
| 可滚动区域 | `Scrollable` / `VirtualScroll` | 自己算高度裁剪 |
| 长列表只渲染可见行 | `VirtualList` / `uniform_list` | 把一万行全建出来 |
| 可拖拽分栏 | `SplitPane` / `DockArea` / `ResizablePanelGroup` | 自己算分割比例 |
| 卡片网格 | `grid()` / `grid_cols(n)` | 手写固定列宽 |
| 折叠面板 | `Accordion` / `Collapsible` | — |
| 空状态 | `EmptyState` | 一坨居中的文字和图标 |
| 分组框 | `GroupBox` / `DescriptionList` | `div` + 手写标题边框 |
| 页面标题 + 说明 + 动作区 | `PageHeader` | 手写标题行 + 绝对定位按钮 |
| 一套代码适配多端的应用骨架 | `AppShell`：按窗口宽度自动切底栏 / rail / 抽屉，统一吃安全区 | 移动端 / 桌面端各写一套 shell |
| 应用顶栏 | `AppBar`：leading / 标题 / 动作，自动内缩安全区；桌面可放进自绘 `TitleBar` | 自己拼标题行 + 手动躲状态栏 |
| 共享导航目的地 | `NavDestination`：底栏、rail、抽屉共用一份数据 | 每个平台复制一份菜单配置 |
| 侧边导航（图标 rail / 常驻抽屉） | `NavRail`；`NavRail::drawer(id)` 带文字标签，支持 hover、Tab 焦点、Enter / Space 激活 | 自己拼一列图标块 |
| 浮层（窄屏底部弹层 / 宽屏居中对话框） | `AdaptiveModal`：按窗口档位自动切换呈现，正文与动作只写一份 | 移动端、桌面端各写一套弹框 |
| 视觉风格（Material / Cupertino） | `Theme::style_family`：组件按风格族切圆角、顶栏高度、弹层宽度 | 复制第二套组件树 |
| 功能特性网格 | `FeatureGrid` / `FeatureItem` | 手写固定列宽的卡片网格 |
| 提示条 / 通知横幅 | `Callout`（四级严重度，可选 `aria-live` 播报） | `div` + 手动画左侧色条 |
| 设置页（分组 + 行 + 控件） | `SettingsList` / `SettingsSection` / `SettingsRow` | 自己拼标题/说明/分隔线 |
| 快捷键提示 | `Kbd` | 普通文字模拟按键 |

> 多端判定口径：布局档位看窗口宽度（`WindowSizeClass`，600 / 840 逻辑像素），
> 命中区看最近输入形态（`mobile::touch_target()`）。不要用编译期 `IS_MOBILE`
> 决定布局，也不要为移动端单独维护一套组件树。

## 输入与数据

| 你想做的事 | 用这个 |
|---|---|
| 单行 / 多行输入 | `Input` / `TextArea` |
| 文档内联编辑（Word / Markdown / Excel，需与静态排版严丝合缝） | `EditorInput` + `EditorMetrics`（`input_ui`）；普通表单与搜索框仍用 `Input` |
| 数字输入 | `NumberInput` |
| 密码输入（带显隐切换） | `Input` + `InputContentType::Password` |
| 掩码输入（日期 / 电话） | `MaskedInput` / `DatePicker` |
| 表格 | `DataTable` / `Table` |
| 搜索面板 | `SearchPanelState` |
| 表单标签与字段布局 | `Form` / `Field` |
| 拖拽排序的列表 | `SortableList` / `SortableListState` |
| 音量旋钮 / 推子 / 电平表 / 调音台 | `Knob` / `Fader` / `LevelMeter` / `Mixer` |
| 屏幕阅读器实时播报 | `LiveRegion` / `LiveRegionState` |
| 移动端文本选择手柄 + 操作菜单 | `TouchSelection` / `TouchSelectionState` |
| 数字滚动 / 打字机 / 倒计时 | `AnimatedCounter` / `TypeWriter` / `Countdown` |
| 聊天消息流 | `ChatView` / `Bubble` / `MessageScroller` |
| 二维码 | `QRCode` |
| 图表 | `Charts`（`charts` feature） |

## 更完整的清单

上面只列了最容易"手搓替代"的组件。全部组件见 [组件库](08-components.md) 一章，以及源码 `crates/rgpui/src/components/mod.rs` 的导出列表。API 细节以 [docs.rs](https://docs.rs/rgpui) 为准。主题、快捷键、通知、配置、复制、命令面板和手势这类跨组件功能，见 [常用功能](11-common-features.md)。

注意有些组件使用前必须先在 `main` 里调用 `rgpui::theme::init` / `input_ui::init` /
`menu::init` / `list::init` / `table::init` / `components::init`；漏掉时通常表现为按键无反应
或组件不渲染，见 [快速入门](01-getting-started.md) 的「注册模块」一节。
更细的概念在交互文档「文档 → 框架指南」，具体主题在「技能索引」tab，
摘要对应 `skills/rgpui/` 的 54 篇参考。

如果想看组件长什么样，打开线上[交互组件文档](docs/)，或运行 `docs/rgpui-docs/` 交互原型：
按「我想做 X」进入对应页面，点样式页签即可同时看到预览和代码。当前方案是 mdBook + WASM
画廊共存：mdBook 保留文本检索和 AI 索引，WASM 画廊负责视觉识别和交互演示。
