# 组件库

> rgpui 核心自带的完整 UI 组件库（`rgpui-component` 已删除，基础组件全部并入核心）

## 概览

组件库已全部并入 `rgpui` 核心，无需额外依赖。按子系统划分：

| 子系统 | 模块 | 关键类型 |
|--------|------|----------|
| 滚动 | `elements/scroll/` | `Scrollable`、`Scrollbar`、`scrollable()`、`ScrollHandle` |
| 基础元素 | `elements/` | `Button`、`Checkbox`、`Radio`、`Switch`、`Slider`、`Spinner`、`Skeleton`、`Badge`、`Tag`、`Avatar`、`Separator`、`Kbd`、`Tooltip`、`Icon` |
| 状态与容器 | `elements/` / `components/` | `Card`、`Alert`、`EmptyState`、`Timeline`、`DescriptionList`、`GroupBox`、`ExpandableCard` |
| 表单 | `form/` | `Form`、`Field`、`FieldBuilder`、`v_form`/`h_form`/`field` |
| 输入 | `input_ui/` / `components/` | `Input`、`EditorInput`、`EditorMetrics`、`MaskedInput`、`NumberInput`、`PasswordInput`、`TextArea`、`Select`、`Combobox`、`OtpInput`、`TagInput`、`DatePicker` |
| 菜单 | `menu/` | `PopupMenu`、`ContextMenu`、`DropdownMenu`、`Popover`、`HoverCard`、`Notification`、`Toast` |
| 对话框与浮层 | `dialog/` / `components/` | `Dialog`、`AlertDialog`、`Drawer`、`BottomSheet`、`Spotlight`、`CommandPalette` |
| 列表 | `list/` / `elements/` | `List`、`VirtualList`、`UniformList`、`ListDelegate`、`ListState`、`SortableList` |
| 表格 | `table/` | `Table`、`DataTable`、`Column`、`TableState`、`TableHeader/Body/Footer/Row/Head/Cell/Caption` |
| 标签页 | `tabs/` | `Tab`、`TabBar`、`TabVariant`、`Tabs`、`Accordion`、`AccordionItem`、`Collapsible` |
| 导航 | `components/` | `Sidebar`、`Backstage`、`TaskPane`、`StatusBar`、`Breadcrumb`、`Steps`、`Pagination`、`SegmentedNav` |
| 标题栏 | `title_bar/` | `TitleBar`、`WindowBorder`、`window_paddings()` |
| 数据与扩展 | `components/` | `Charts`、`QRCode`、`Markdown`、`Mermaid`、`ColorPicker`、`ImageViewer`、`SplitPane`、`DockArea` |

## 交互组件文档原型

`docs/rgpui-docs/` 是一个独立 crate：它用 rgpui 自己渲染文档，左侧是目录，右侧是
「说明 + 实时预览 + 用法代码」。同一套代码可以跑桌面，也可以编译成 WASM 在浏览器运行。

![rgpui 交互文档原型](images/docs-overview.png)

每个组件页都有样式页签。点击不同样式，下面的预览和代码会一起切换；这比静态截图更容易
记住「这个组件有哪些变体、对应 API 怎么写」。用法代码块右上角有复制按钮，点击后写入
剪贴板并短暂显示对勾，不需要在 canvas 文本里手动选中。

![点击样式页签后，预览和代码同步切换](images/docs-component-variants.png)

线上入口：[交互组件文档](docs/)（与 mdBook 共存，部署在 `/docs/`）。本地运行：

```bash
cd docs/rgpui-docs
cargo +stable run     # 桌面
trunk serve           # 浏览器 / WASM
```

WASM 默认启用 `rgpui-dom` 纯 DOM 模式：由浏览器绘制文本，正文可以直接拖选复制，
不需要额外 URL 参数。桌面版仍走 canvas，不受影响；DOM 模式受后端 v1 的元素覆盖范围限制。

当前原型一共 70+ 个页面。顶部有五个横向 tab：**文档 / 基础组件 / 扩展组件 / 常用功能 / 技能索引**，
每个 tab 决定侧栏显示哪些分类：

| 顶层 tab | 侧栏分类 |
| --- | --- |
| 文档 | 开始、框架指南、参考 |
| 基础组件 | 基础组件、输入与导航、数据与输入、布局与内容 |
| 扩展组件 | gpui-kit 对照、进阶组件 |
| 常用功能 | 常用功能 |
| 技能索引 | 技能参考（初始化与注册 + 8 个专题，摘要对应 54 篇技能参考） |

这样目录不会随页面增长而无限拉长；新增一组文档只需在 `docs/rgpui-docs/src/main.rs`
的 `TOP_TABS` 加一行映射。除常用组件外，还包括 Icon、Progress、Rating、
GroupBox、BottomSheet、Menu、Carousel、Diff、Dock、Questionnaire、Upload、ImageViewer 等独立页面；
表格、OTP/TagInput/HotkeyInput、DatePicker/ColorPicker、SearchPanel、Timeline、
DescriptionList、EmptyState、Mermaid、SplitPane、Toast/Notification、Charts/QRCode 也都有演示。
进阶组件部分补齐了 Tree、Form、Resizable、Scrollable、Grid、Chat、SortableList、Motion
和 Spotlight，以及底层动画原语页「动画 Animation」（Animation / 预设缓动 / Transition /
Spring）。「常用功能」部分按任务组织主题切换、快捷键、通知中心、配置持久化、一键复制、
命令面板和手势识别，详见 [常用功能](11-common-features.md)。

**内置演示图片**：ImageViewer 页面配了 3 张 SVG 演示图（横版 1200×800、竖版 900×1200、
网格 1000×700），通过 `demo_assets.rs` 的 `include_bytes!` 编进程序并用 `with_assets`
注册，桌面和 WASM 都不依赖外网。用自己的图片时替换 `assets/images/` 下的文件并更新
`ImageItem::new("images/demo-N.svg")` 即可；控制条的前后按钮和底部缩略图可直接点击切换。

**浮层组件的布局要求**：BottomSheet 和 ImageViewer 内部用 `absolute + inset_0`，
必须挂在窗口根层（`size_full` 且无滚动的容器），不能嵌在侧栏的内容滚动区里——
否则会相对滚动容器定位，出现「只剩一条细线」或错位。交互原型把这类浮层统一放在
根视图层渲染，页面按钮只切换开关；可复制代码里保留了这个写法。

**预构造页面的动效**：文档站启动时一次性构造所有页面，打字机/倒计时若只在构造时
启动，用户切到该页时早已播完。Motion 页改为「首次渲染该页签时才启动动画」，并提供
重新播放按钮。Spotlight 的光斑只在 mousemove 时出现，静态截图看不到属正常现象。

**逐页验证入口**：桌面端用 `RGPUI_DOCS_PAGE="页面标题" cargo run`；浏览器用
`http://localhost:8081/?page=<页面标题>`（需 URL 编码）。自动化测试可用 Chrome CDP
逐页打开并抓 console：先确认没有 panic，再在有 GPU 的真实浏览器里验证渲染与交互。
本地预览流程：`trunk build --release --dist dist-local --public-url /` 后
`python -m http.server 8081 --bind 127.0.0.1 --directory dist-local`。
「扩展组件」tab 下的「gpui-kit 对照」分类，页面标题和 gpui-kit 官网的组件名保持一致，方便逐项查找。
它和本章的静态清单互为补充：静态清单适合搜索与 AI 索引，交互原型适合「看一眼想起来」。

## 与 gpui-kit 组件目录对照

[gpui-kit 的组件目录](https://gpui-kit.com/component/)按 Basic / Form / Layout / Advanced
四类组织。为了方便从 gpui-kit 迁移或对照，这里按同样的分类列出 rgpui 的对应组件；
「交互页」一列指在 `docs/rgpui-docs/` 中有独立或分组演示页的组件。

### Basic Components

| gpui-kit | rgpui 对应 | 交互页 |
|----------|------------|--------|
| Accordion / Collapsible | `Accordion` / `Collapsible` / `AnimatedCollapsible` | 标签与折叠 |
| Alert | `Alert` | 卡片与提示 |
| Attachment | `UploadState` | 上传 |
| Avatar | `Avatar` | 徽标头像与分隔 |
| Badge | `Badge` | 徽标头像与分隔 |
| Bubble / Message / MessageScroller | `Bubble` / `MessageScroller` / `ChatView` | 聊天消息 Chat |
| Button | `Button` | 按钮 |
| Checkbox | `Checkbox` | 选择控件 |
| DropdownButton | `Button::dropdown_menu` / `DropdownMenu` | 菜单 |
| Icon | `Icon` / `IconName` | Icon 图标 |
| Image | `img()` / `ImageViewer` | 图片查看器 |
| Kbd | `Kbd` | 徽标头像与分隔 |
| Label | `Label` | 切换与标签 |
| Marker | `chat::marker::Marker`（会话分隔） | — |
| Pagination | `Pagination` | 导航组件 |
| Progress | `AnimatedProgress` | 进度 Progress |
| Questionnaire | `Questionnaire` | 问卷 |
| Radio | `Radio` / `RadioGroup` | 选择控件 |
| Rating | `Rate` | 评分 Rating |
| Skeleton | `Skeleton` | 加载与占位 |
| Slider | `Slider` / `SliderState` | 滑块 Slider |
| Spinner | `Spinner` | 加载与占位 |
| Stepper | `Steps` | 导航组件 |
| Switch | `Switch` | 选择控件 |
| Tag | `Tag` | 徽标头像与分隔 |
| TextView | `Markdown` / `MermaidDiagram` | 内容展示 |
| Toggle | `Toggle` / `ToggleGroup` | 切换与标签 |
| Tooltip | `Tooltip` | 浮层提示 |

### Form Components

| gpui-kit | rgpui 对应 | 交互页 |
|----------|------------|--------|
| Input / Textarea | `Input` / `TextArea` | 输入框 Input |
| Editor | `input_ui::editor::Editor` / `EditorInput` | 编辑器输入 EditorInput |
| Select / Combobox | `Select` / `Combobox` | 输入框 Input |
| NumberInput | `NumberInput` | 输入框 Input |
| DatePicker | `DatePickerState` | 日期与颜色 |
| TimeField | —（可用 `Input` + 掩码自行组合） | — |
| OtpInput | `OTPInput` | 输入增强 |
| Speech | — | — |
| ColorPicker | `ColorPickerState` | 日期与颜色 |
| Form | `Form` / `Field` | 表单 Form |

### Layout Components

| gpui-kit | rgpui 对应 | 交互页 |
|----------|------------|--------|
| DescriptionList | `DescriptionList` | 内容展示 |
| GroupBox | `GroupBox` | 分组框 GroupBox |
| Root / Theme | `Theme::global_mut` / `init_all` | 快速开始 |
| Dialog | `Dialog` / `AlertDialog` | 对话框 Dialog |
| Notification | `Notification` / `Toast` | 通知与吐司 |
| Popover | `Popover` | 浮层提示 |
| Resizable | `ResizablePanelGroup` / `SplitPane` | 可调整分栏 Resizable、布局分栏 |
| Scrollable | `ScrollableElement` / `overflow_y_scroll()` | 滚动容器 Scrollable |
| Sheet | `BottomSheet` | 底部抽屉 Sheet |
| Sidebar | `Sidebar` | 导航组件 |
| StatusBar | `StatusBar` | 导航组件 |
| Toolbar | `MiniToolbar`（需 `ribbon` feature） | — |

### Advanced Components

| gpui-kit | rgpui 对应 | 交互页 |
|----------|------------|--------|
| Diff | `DiffView` / `DiffState`（需 `diff` feature） | 差异 Diff |
| Calendar | `DatePickerState` | 日期与颜色 |
| Carousel | `Carousel` / `CarouselState` | 轮播 Carousel |
| Command | `CommandPalette` | 搜索面板 |
| Chart | `components::charts` | 图表与二维码 |
| List / VirtualList | `List` / `VirtualList` | 列表与虚拟列表 |
| Menu | `PopupMenu` / `DropdownMenu` / `ContextMenu` | 菜单 Menu |
| DataTable | `DataTable` | 表格 Table |
| Dock | `DockArea` / `DockAreaState` | 停靠布局 Dock |
| GridLayout | `grid()` / `grid_cols()`（静态网格） | 网格布局 Grid |
| Tabs | `TabBar` / `Tabs` | 标签与折叠 |
| Tree | `Tree` / `TreeState` / `TreeItem` | 树 Tree |
| Settings | `Theme` / `ConfigStore`（无专用设置页组件） | — |

「—」表示 rgpui 当前没有直接对应实现，或交互原型暂未覆盖。例如 TimeField / Speech /
Settings 没有对应的独立组件；GridLayout 只提供静态网格原语，可拖拽网格请用 DockArea。这份表和组件速查章节
（`10-component-picker.md`）用途不同：这里按库对齐，速查章节按「我想做 X」组织。

## 预导入（prelude）

推荐通过 `rgpui::prelude::*` 引入组件扩展 trait，避免逐个导入：

```rust
use rgpui::prelude::*;
```

prelude 暴露的扩展 trait 包括：`ActiveTheme`（`cx.theme()` 主题访问）、`ElementExt`（`on_prepaint`）、`InteractiveElementExt`（`on_double_click`）、`Selectable`（`selected`/`is_selected`）、`Sizable`（`small`/`xsmall`/`with_size`）、`StyledExt`（`h_flex`/`v_flex`/`paddings`/`refine_style`）、`FluentBuilder`（`when`/`when_some`/`map`）。

## 基础元素

```rust
use rgpui::{Button, ButtonVariants as _, Sizable as _, prelude::*};

Button::new("提交")
    .primary()
    .small()
    .on_click(|_, window, cx| {
        // 处理点击
    });
```

- `Button` 支持 `primary`/`secondary`/`danger`/`warning`/`success`/`info`/`ghost`/`link`/`text` 等变体。
- `Checkbox`、`Radio`、`Switch` 实现 `Selectable`，通过 `selected(bool)` 控制状态。
- `Icon::new(IconName::ArrowRight)` 配合 `IconName` 枚举（由 `assets/icons` 自动生成）。

## 表单与输入

```rust
use rgpui::{Form, Field, FieldBuilder as _, v_form, field, prelude::*};
use rgpui::input_ui::Input;

let form = v_form().child(
    field("用户名").child(
        Input::new("name")
            .placeholder("请输入用户名"),
    ),
);
```

- `Input` 系列（`Input`/`MaskedInput`/`NumberInput`/`PasswordInput`/`TextArea`）位于 `input_ui` 模块。
- `EditorInput` + `EditorMetrics` 也位于 `input_ui`，用于 Word / Markdown / Excel 等文档内联编辑：
  把字号、行高、光标宽度、折行宽度与内边距收成一份度量，静态态与编辑态共用，点击进入编辑时
  文字不跳动。普通表单、搜索框仍用 `Input`；选型与完整用法见 [第 18 章](18-editor-input.md)，
  交互对比见文档站「基础组件 → 编辑器输入 EditorInput」，可运行示例见
  `cargo run -p showcase --bin form_gallery` 的「文档内联编辑 EditorInput」段。
- `Form` + `Field` 提供表单容器与字段标签、错误提示布局。

## 菜单与对话框

```rust
use rgpui::{Button, ButtonVariants as _, Dialog, DialogHeader, DialogTitle, prelude::*};

Dialog::new("dialog")
    .title("提示")
    .child(DialogHeader::new().child(DialogTitle::new("确认操作？")))
    .child("内容");
```

- 菜单系统位于 `menu/`：`PopupMenu`（弹出菜单）、`ContextMenu`（右键菜单）、`DropdownMenu`（下拉菜单，可挂在任意元素上）、`HoverCard`（悬浮卡片）。
- 通知：`Notification`/`NotificationList`、`Toast`。
- 弹出菜单构造期位置上下文（cookbook 约束，不硬上库 API）：
  `PopupMenu::submenu` 的 `window`/`cx` 透传省不掉（构造期即建子菜单实体并接
  父链与优先级）；需光标位置直接在构造器内调 `window.mouse_position()`；
  需锚点（父条目 bounds）只能前置计算——构造期布局尚未发生，任何构造器都拿不到，
  改两阶段定位得动 render 管线，代价过高。
- 对话框：`Dialog`/`AlertDialog` 及 `DialogHeader/Content/Footer/Title/Description` 组合子组件。
- Root 托管对话框：`window.open_dialog(cx, build)` 返回 `DialogId`，
  `window.close_dialog_by(cx, id)` 按标识关闭栈中任意位置（上层不受影响），
  另有 `close_dialog`（栈顶）/ `close_all_dialogs`（全部）。

### App 上下文回调回视图实体（recipe，可照抄）

`Dialog` 的 `content` / `footer` / `button_props` 回调只有
`(&mut Window, &mut App)`，回视图实体不用手写 downcast 样板，
照抄下面两段式（直挂与 Root 包装两种挂载都覆盖）：

```rust
use rgpui::{App, Entity, Root, Window};

// App 上下文回调里回到 MyView 实体并更新：
fn back_to_view(window: &mut Window, cx: &mut App) {
    // 直挂视图走 window.root；经 Root 托管的应用穿透 Root::view。
    let view: Option<Entity<MyView>> = window
        .root::<MyView>()
        .flatten()
        .or_else(|| {
            Root::read(window, cx)
                .view()
                .clone()
                .downcast::<MyView>()
                .ok()
        });
    if let Some(view) = view {
        view.update(cx, |this, cx| {
            // ……正常实体更新（notify 等）
        });
    }
}
```

暂不加便捷 API：两段式已覆盖全部挂载形态，若后续调用点仍嫌啰嗦再收敛。

## 列表与表格

```rust
use rgpui::{Table, TableHeader, TableBody, TableRow, TableHead, TableCell, prelude::*};

Table::new().header(TableHeader::new().child(TableRow::new().child("列A")))
    .body(TableBody::new().child(
        TableRow::new().child(TableCell::new().child("值A")),
    ));
```

- 列表：`List`/`VirtualList` 与 `ListDelegate`、`ListState` 用于虚拟化长列表。
- 表格：`Table` 可组合组件，或 `DataTable` + `TableState` + `Column` 实现完整数据表格（排序、列宽调整、拖拽列）。

## 标签页与手风琴

```rust
use rgpui::{TabBar, Tab, TabVariant as _, prelude::*};

TabBar::new("tabs")
    .segmented()
    .selected_index(0)
    .children(vec![Tab::new("概览"), Tab::new("详情")])
    .on_change(|ix, _, _| {
        // 处理标签切换（索引按值传递）
    });
```

- `TabBar` 支持 `Tab`/`Outline`/`Pill`/`Segmented`/`Underline` 五种变体，`Segmented`/`Pill`/`Underline` 带滑动指示器动画。
- `Accordion`/`AccordionItem`（手风琴）与 `Collapsible`（折叠面板）。

## 回调约定（命名 + 签名 + 线程界限）

三条规则（1.3.0 起全组件统一，breaking，直接改不留兼容）：

1. **纯点击一律 `on_click`**：`Fn(&ClickEvent, &mut Window, &mut App)`。
   `Button`、`Tab::on_click` 本就如此；`BreadcrumbItem::on_click` 补上了事件参数。
2. **值变更一律 `on_change`**：`Fn(Value, &mut Window, &mut App)`，值一律按值传递
   （`bool` / `usize` / `f32` / `Hsla` / `NaiveDate` / `SharedString` / `Vec<T>`；
   `SharedString` / `Vec` 均为 Arc-backed 廉价克隆，回调同步执行无生命周期问题）。
    注意改名项：`Checkbox` / `Switch` / `Radio` / `RadioGroup` / `TabBar` 的旧
    `on_click` 改为 `on_change`；`Sidebar` / `Upload` / `NavigationMenu` 的旧
    `on_select` 改为 `on_change`。`Carousel::on_change` 保留 `(旧下标, 新下标)` 双值。
    C2（同版本收尾）：`InteractiveText::on_click` 改为 `on_change`（范围索引按值）；
    `CompletionPopup::on_select` 改为 `on_change`（补全索引按值）。
    补参数项：`Link::on_click` / `StatusBarItem::on_click` 补上 `&ClickEvent`；
    `HotkeyInput::on_change` 由 `Option<&HotkeyValue>` 改按值 `Option<HotkeyValue>`，
    `HotkeyListInput::on_change` 由 `&[HotkeyValue]` 改按值 `Vec<HotkeyValue>`，
    `OTPInput::on_change` / `on_complete` 补上 `&mut Window`
    （经活动窗口分发，事件本就源于窗口按键）。
    存 `Arc` 项：`PopupMenuItem::on_click` / `Notification::on_click` /
    `Notification::on_close` / `ListItem::on_click` / `SegmentedNav::on_change` /
    `Command::on_select` / `CommandPalette::on_close` 由 `Rc` / `Box` 转 `Arc`
    （`Command` 的 `on_select` / `on_close` 是执行语义，保留原名）。
3. **存储统一 `Arc + Send + Sync + 'static`**（向严格方向统一，
   `Entity` 捕获不受影响）。

```rust
use rgpui::{Checkbox, prelude::*};

// 值回调：bool 按值；视图状态用 listener_value 接入（见下）。
Checkbox::new("notify").checked(true).on_change(cx.listener_value(
    |this: &mut SettingsView, checked: bool, _, cx| {
        this.notify = checked;
        cx.notify();
    },
));
```

### `listener` vs `listener_value`：看回调签名选

- `cx.listener(|this, e: &E, _, cx| …)`：**引用型事件**，配 `Fn(&E, …)` 回调
  （`Button::on_click` 的 `&ClickEvent`、Div 点击等纯点击类）。
- `cx.listener_value(|this, e: E, _, cx| …)`：**按值型事件**，配 `Fn(E, …)` 回调
  （上表所有 `on_change`）。C1 之前值回调全是 `&bool`/`&usize`/`&[…]`，
  `listener` 就够了；改按值后引用变不出 owned 值，才加了它。
  （`processor` 也是按值的，但会透出内部返回值类型，不适配返回 `()` 的
  `on_change`，别混用。）

## 标题栏与窗口边框

```rust
use rgpui::{TitleBar, WindowBorder, window_paddings, WindowOptions, prelude::*};

// 创建窗口时使用 TitleBar::window_options() 作为基础，
// 让标题栏自行处理拖拽与双击
let options = WindowOptions {
    window_min_size: None,
    ..TitleBar::window_options()
};

// 渲染时组合 TitleBar 与内容
fn render() -> impl IntoElement {
    v_flex()
        .child(TitleBar::new().child("应用标题"))
        .child(WindowBorder::new().child(/* 内容 */))
        .paddings(window_paddings(window))
}
```

- `TitleBar`：自定义标题栏，自动绘制最小化/最大化/关闭按钮（Windows 走系统点击区域，Linux 手动处理）。
- `WindowBorder`：Linux 客户端装饰窗口边框与阴影，支持边缘调整大小（`resize_hit_size` 命中带）。

## 主题访问

所有组件通过 `cx.theme()`（`ActiveTheme` trait）读取当前主题颜色与令牌，跟随亮/暗模式自动切换：

```rust
let color = cx.theme().primary;            // 主色
let bg = cx.theme().tokens.tab_bar;        // 令牌颜色
```

更多主题系统细节见后续章节。

## 扩展组件（并入核心的 rgpui-ui / rgpui-markdown）

原独立 `rgpui-ui` 已**并入 rgpui 核心**（2026-08-19），高价值组件迁入核心 `animation` / `components` / `mouse_gestures` / `scroll_physics` 子模块：

| 模块 | 内容 | 引入方式 |
|------|------|----------|
| `components`（默认） | 核心没有的功能性组件（动画 13 组件、显示、高级输入、布局、通知/命令、工具） | `use rgpui::components::*`（核心自带） |
| `components` `charts` feature | 图表（line/bar/area/pie/gauge/heatmap/radar/treemap/donut） | `rgpui = { features = ["charts"] }` |
| `components` `effects` feature | 纯装饰特效（aurora/confetti/particle_emitter/ripple/shimmer/marquee/pulse_indicator） | `rgpui = { features = ["effects"] }` |
| `components` `qr-code` feature | 二维码（qrcode 依赖） | `rgpui = { features = ["qr-code"] }` |
| `animation` / `mouse_gestures` / `scroll_physics` | 弹簧动画原语与 DSL、手势识别、滚动物理 | 核心自带 |
| `rgpui-markdown` | Markdown 渲染（`Markdown`/`CodeBlock`/`RichBlock`），基于 pulldown-cmark 0.12 | 普通依赖 |

- `components` 的部分组件（如 `otp_input`/`hotkey_input`/`image_viewer`）需要调用各自的 `init(cx)` 注册 `actions!` 快捷键。
- 组件迁移规则：**只收核心没有的组件**；与核心（或 `rgpui-markdown`）功能重叠的组件在迁移时直接放弃（如 `code_block`/`rich_text`、yororen keybinding）。
- 手势与滚动物理：`mouse_gestures`（GestureDetector）与 `scroll_physics`（ScrollPhysics）为核心子模块，非 `components/`。