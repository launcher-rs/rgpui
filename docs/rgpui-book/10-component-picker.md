# 组件速查：按意图找组件

这一章不是按模块罗列 API，而是按**你想做的事**找组件。写 UI 之前先扫一眼这张表：如果表里已经有现成组件，就用它，不要拿 `div` / 两个 `Button` 手搓同类行为。

> 这一章同时给人和 AI 用。AI 编程助手应先读本章再写代码；人翻目录或看截图时，也能靠"这个长什么样"快速想起组件名。

## 选择类

| 你想做的事 | 用这个 | 不要这样写 |
|---|---|---|
| 开 / 关一个设置 | `Switch` | 两个 `Button` 切换文字 |
| 勾选一个选项 | `Checkbox` | `div` + 手写对勾 |
| 多选一 | `Radio` | 多个 `Button` 维护选中态 |
| 分段切换（日 / 周 / 月） | `ToggleGroup` | 一排 `Button` 自己管 index |
| 保持按下态的单个按钮 | `Toggle` | `Button` + 手动改样式 |
| 从下拉列表里选一个 | `Select` / `ComboboxState` | 自己画浮层 + 列表 |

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
| 步骤条 / 时间线 | `Steps` / `Timeline` | — |
| 分页 | `Pagination` | — |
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
| 状态徽标 / 计数 | `Badge` | — |

## 布局与容器

| 你想做的事 | 用这个 | 不要这样写 |
|---|---|---|
| 圆角 + 阴影卡片 | `Card` | `div().bg(...).rounded(...).shadow(...)` 到处复制 |
| 底部状态栏 | `StatusBar` / `StatusBarItem` | — |
| 顶部标题栏 | `TitleBar` | — |
| 可滚动区域 | `Scrollable` / `VirtualScroll` | 自己算高度裁剪 |
| 长列表只渲染可见行 | `VirtualList` / `uniform_list` | 把一万行全建出来 |
| 可拖拽分栏 | `SplitPane` / `DockArea` | 自己算分割比例 |
| 折叠面板 | `Accordion` / `Collapsible` | — |

## 输入与数据

| 你想做的事 | 用这个 |
|---|---|
| 单行 / 多行输入 | `Input` / `TextArea` |
| 数字输入 | `NumberInput` |
| 掩码输入（日期 / 电话） | `MaskedInput` |
| 表格 | `DataTable` / `Table` |
| 搜索面板 | `SearchPanelState` |
| 聊天消息流 | `ChatView` / `Bubble` / `MessageScroller` |

## 更完整的清单

上面只列了最容易"手搓替代"的组件。全部组件见 [组件库](08-components.md) 一章，以及源码 `crates/rgpui/src/components/mod.rs` 的导出列表。API 细节以 [docs.rs](https://docs.rs/rgpui) 为准。
