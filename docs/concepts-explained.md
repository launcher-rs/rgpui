# RGPUI 概念科普

本文收集 RGPUI 里那些名字听起来陌生、原理其实不复杂的概念，用尽量直白的方式解释清楚。
新增科普主题时，在文末追加一个 `## 主题名` 章节即可。

## 目录

- [谓词选卡](#谓词选卡让应用自己挑一张显卡) —— 建窗前如何用廉价谓词挑一张物理 GPU
- [上下文谓词](#上下文谓词快捷键在什么界面下生效) —— 快捷键绑定里的「在什么界面下按才算数」
- [cx 是什么](#cx-是什么) —— 每个函数签名里都有的 `cx` 到底是什么
- [实体系统](#实体系统) —— Entity、Arena 分配器与「一切皆实体」
- [保留模式](#保留模式) —— 为什么不再每帧重画整棵树
- [无头模式](#无头模式) —— 不开真实窗口也能跑 UI
- [WARP](#warp) —— 显卡列表里那个「软件适配器」
- [DPR](#dpr) —— 逻辑像素与物理像素
- [终端黑话：IME 与 OSC 8](#终端黑话ime-与-osc-8) —— 输入法组合与终端超链接
- [套件黑话：Ribbon、QAT、Backstage 与 KeyTip](#套件黑话ribbonqatbackstage-与-keytip) —— 办公套件风格的界面名词

---

## 谓词选卡：让应用自己挑一张显卡

> 状态：现行文档。设备身份与选卡的实现记录见 `CHANGELOG.md` `[Unreleased]` 段。
> Windows 与 Linux 消费选卡策略；macOS / Web / Android 走默认设备。

### 1. 一句话结论

**谓词选卡** = 在建窗口之前，用一个「返回真 / 假的小规则」（谓词）从本机显卡列表里挑出一张，
再把重活（真正建渲染设备、查 feature level）只留给这张卡。挑不中就降级到系统默认设备，
应用照常启动。

先澄清一个容易误会的地方：这里的「谓词」是逻辑学 / 编程里的 **predicate（判断条件）**，
跟 AI 没有什么关系。你只是恰好在 AI 辅助编程的场景里看到了它。

### 2. 拆词：什么叫「谓词」

谓词就是一个**问「是或否」的函数**：给它一条数据，它回答 `true` 或 `false`。

| 生活里的谓词 | 代码里的谓词 |
|---|---|
| 「这张卡不是软件模拟的」 | `|info| !info.is_software_emulated` |
| 「这张卡是 NVIDIA 的」 | `|info| info.vendor() == GpuVendor::Nvidia` |
| 「年龄 ≥ 18 且已登录」 | `|user| user.age >= 18 && user.logged_in` |

在 rgpui 里，谓词的具体类型是：

```rust
Arc<dyn Fn(&GpuDeviceInfo) -> bool + Send + Sync>
```

它只接收一张显卡的**廉价摘要**（`GpuDeviceInfo`），不接触平台 API，所以可以放心地反复执行。

### 3. 为什么需要它

#### 3.1 一台电脑常常不止一张显卡

- 独显 + 核显（笔记本上很常见）；
- 再加上软件模拟适配器：Windows 的 WARP、Linux 的 llvmpipe；
- 系统默认的「第一张卡」不一定是最合适的那张。

典型诉求：

- 做视频硬解，想指定 NVIDIA 那张卡；
- 做一致性测试，想强制用 WARP 这种软件卡；
- 开多个窗口，想让它们都跑在同一张物理 GPU 上。

#### 3.2 为什么不能按名字选

直觉上「找到名字里带 NVIDIA 的卡」最简单，但名字不可靠：

- 同一张卡不同 OEM 报不同名字；
- 驱动升级可能改名；
- 多语言系统下名字是本地化的。

所以 rgpui 刻意**不用名字当身份**，而是用系统级的稳定标识：

- Windows：DXGI 的 `LUID`（`low`, `high` 两个整数）；
- Linux：DRM render node 的 `(major, minor)` 设备号；
- 拿不到稳定身份的平台：记为 `Unknown`，不参与精确选卡。

#### 3.3 时机很关键

渲染设备是在**创建平台时**就定下来的，比任何 `open_window` 都早。
所以选卡策略必须在启动入口注入；程序已经跑起来之后再想换卡，就来不及了。

### 4. 四个核心类型

#### `GpuDeviceId` —— 显卡的身份证

```rust
pub enum GpuDeviceId {
    WindowsLuid { low: u32, high: i32 },        // Windows DXGI LUID
    LinuxRenderNode { major: u32, minor: u32 }, // Linux DRM render node
    Unknown,                                    // 没有稳定身份 / 尚未接入
}
```

`Unknown` 的条目会被选卡逻辑一律跳过——没有稳定身份就没法做精确匹配。

#### `GpuVendor` —— 厂商分类

由 PCI / DXGI vendor id 映射而来，跨平台通用：

| vendor id | 厂商 |
|---|---|
| `0x10DE` | Nvidia |
| `0x1002` | AMD |
| `0x8086` | Intel |
| `0x106B` | Apple |
| `0x5143` | Qualcomm / Adreno |
| `0` | Unknown |
| 其他 | `Other(u32)`（保留原值供谓词判断） |

注意：软件卡（如 WARP）也可能报一个看起来像硬件厂商的 id，
**判据应该是 `is_software_emulated`，不是 vendor id**。

#### `GpuDeviceInfo` —— 候选卡的廉价摘要

```rust
pub struct GpuDeviceInfo {
    pub id: GpuDeviceId,
    pub is_software_emulated: bool,
    pub vendor_id: u32,
}
```

刻意只有三个字段：身份、是否软件模拟、厂商 id。
名字、显存这类易变或需要额外查询的信息**故意不放进来**——保证谓词又便宜又纯。

#### `GpuSelection` —— 选卡策略

| 变体 | 它做什么 | 典型场景 |
|---|---|---|
| `Default` | 不干预，走平台默认设备 | 等同于老的 `application()` |
| `PreferHardware` | 取第一张非软件模拟的卡 | 大多数普通应用 |
| `PreferSoftware` | 取第一张软件模拟卡 | 调试、一致性测试 |
| `ById(id)` | 按稳定身份精确选卡 | 多卡机器固定某一张 |
| `Predicate(fn)` | 取第一个让谓词返回 `true` 的卡 | 自定义规则，如「优先 NVIDIA 独显」 |

真正做选择的是一个纯函数：

```rust
GpuSelection::select(&[GpuDeviceInfo]) -> Option<GpuDeviceId>
```

规则很简单：**取第一个满足条件的候选；没有就返回 `None`（= 降级默认设备）**。
另外两个细节：

- 所有变体都跳过 `Unknown` 身份；
- `Debug` 打印谓词时只显示 `Predicate(..)`，不泄漏闭包内部。

### 5. 从启动到画面：发生了什么

```
application_with_gpu_selection(策略)
        │  策略必须在建平台前注入
        ▼
WindowsPlatform::new_with_selection
        ▼
DirectXDevices::new_with_selection
        │
        ├─ ① enumerate_gpus()  ── 枚举 DXGI adapter
        │     只读 LUID + 软件标记 + vendor id（廉价，不建设备）
        ▼
        ├─ ② selection.select(&candidates) ── 谓词筛选（纯逻辑）
        │     得到 Option<GpuDeviceId>
        ▼
        └─ ③ get_adapter(factory, debug, target)
             只在那张卡上建 D3D11 设备、查 feature level
             选不中 / 建设备失败 → 降级默认遍历
```

这套顺序有个名字：**能力查询后置**。
谓词阶段只看最便宜的字段，把「真正建设备才能知道的能力」留到选定候选之后再做。

还有一个容易忽略的设计：策略会存进 `DirectXDevices.selection`。
设备丢失后 `recreate()` 会拿同一个策略重跑一遍——因为谓词是只读廉价字段的纯函数，
所以一定能拿回同一张卡，不会悄悄退化成默认设备。

### 6. 上手代码

#### 6.1 最省事：优先硬件卡

```rust
use rgpui::GpuSelection;

fn main() {
    // 换成 application() 就等于 GpuSelection::Default
    let app = rgpui_platform::application_with_gpu_selection(GpuSelection::PreferHardware);
    app.run(|cx| {
        // ...照常开窗口
    });
}
```

#### 6.2 自定义谓词：优先 NVIDIA 独显

```rust
use rgpui::{GpuSelection, GpuVendor};
use std::sync::Arc;

let prefer_nvidia = GpuSelection::Predicate(Arc::new(|info| {
    !info.is_software_emulated && info.vendor() == GpuVendor::Nvidia
}));

let app = rgpui_platform::application_with_gpu_selection(prefer_nvidia);
```

#### 6.3 精确按身份选卡

身份要先拿到手。Windows 上可以直接用 `rgpui_windows::enumerate_gpus()`：

```rust
use rgpui::{GpuSelection, GpuVendor};

let target = rgpui_windows::enumerate_gpus()
    .into_iter()
    .find(|gpu| !gpu.is_software_emulated && gpu.vendor() == GpuVendor::Nvidia)
    .map(|gpu| gpu.id);

if let Some(id) = target {
    let app = rgpui_platform::application_with_gpu_selection(GpuSelection::ById(id));
    // ...
}
```

运行时也可以观察候选与结果：

- `cx.available_gpus() -> Vec<GpuDeviceInfo>`：当前系统枚举到的候选；
- `window.gpu_specs() -> Option<GpuSpecs>`：`GpuSpecs.device_id` 就是这个窗口实际用的卡。

### 7. 几个设计取舍

| 取舍 | 原因 |
|---|---|
| 用身份，不用名字 | 名字会随 OEM / 驱动 / 语言变化 |
| 谓词只读廉价字段 | 保证纯、可重放、不依赖平台 API |
| 重能力查询后置 | 不为一堆候选付建设备的代价 |
| `Unknown` 永不入选 | 没有稳定身份就无法精确匹配 |
| 筛不中降级默认 | 选卡是增强，不能让应用启动失败 |
| 谓词 `Debug` 隐藏闭包 | 避免把闭包内部细节泄进日志 |

### 8. 常见问题

**Q：这是 AI 功能吗？**
不是。「谓词」是编程术语，指返回布尔值的判断函数。AI 生成的代码里出现它，只是因为这段文字
恰好由 AI 写出来的。

**Q：Linux / macOS 能用吗？**
暂时不能。这两端的稳定设备身份还没接入（Linux render node / macOS registry ID 待做），
传进去的策略会被忽略。Web / Android 同理。

**Q：选不中会报错吗？**
不会。返回 `None` 就走平台默认设备，应用照常启动。

**Q：运行中途能换卡吗？**
不能。设备在建平台时就定了；要换卡得重启应用并换一个策略。

**Q：能给不同窗口指定不同卡吗？**
当前策略是应用级的。设备身份机制的目标之一是多窗口共享同一张物理 GPU，
但「每窗不同卡」还没有做成 API。

**Q：为什么没有「按名字选」？**
故意的。名字不是身份，见第 3.2 节。

### 9. 怎么验证

- 纯逻辑单测（不需要真机 GPU）：

  ```bash
  cargo test -p rgpui --test gpu_selection
  ```

  覆盖默认 / 硬件 / 软件 / 精确 id / 自定义谓词 / `Unknown` 跳过 / `Debug` / 厂商映射。

- 真机机制验证（Windows，需要至少两块硬件 GPU）：

  `hardware_gpu_selection_matches_enumerated_luid` —— 按枚举到的 LUID 在指定 adapter 上建设备，
  反查 `IDXGIDevice::GetAdapter` 的 LUID 与枚举值一致。

### 10. 现状与边界

对应 `CHANGELOG.md` `[Unreleased]` 段的设备身份与选卡记录（已闭环，剩余缺口判定不做）：

- ✅ 核心类型与策略枚举；
- ✅ Windows：枚举 + 谓词筛选 + 按 LUID 建设备 + 设备丢失恢复复用策略；
- ✅ Linux：DRM render node 身份 + 选卡策略透传；
- ✅ 纯逻辑单测 + 真机底层机制验证；
- 判定不做（2026-12-17）：macOS registry ID / wgpu 跨后端身份，及多 GPU 真机上 `PreferHardware` / `ById` 端到端建窗（底层按 LUID 建设备已真机验证，需对应真机环境）。

---

## 上下文谓词：快捷键在什么界面下生效

> 状态：现行文档。这是另一个也叫「谓词」的概念，容易和上面的「谓词选卡」混淆。
> 详细 API 见 `skills/rgpui/references/keymap.md`。

### 1. 一句话结论

**上下文谓词**是一个描述「当前界面状态」的小条件串，挂在快捷键绑定上，用来决定这个快捷键
**此刻生不生效**。比如 `Editor && mode==full` 的意思是：只有在编辑器里、且处于 full 模式时，
这个键才触发对应动作。

### 2. 为什么需要它

同一个键在不同界面下应该干不同的事：

- `cmd-s`：在编辑器里是保存，在别的界面可能不想响应；
- `esc`：在弹窗里是关闭，在编辑器里可能是取消选择；
-  Vim 的 `i` / `a` / `x`：只在普通模式生效，插入模式里就是普通字符。

如果只写「按键 → 动作」，框架不知道当前该用哪条绑定。上下文谓词就是补上「在什么状态下」这半句。

### 3. 两边的类型

| 类型 | 角色 | 类比 |
|---|---|---|
| `KeyContext` | 分发时压入的**上下文栈元素**，描述当前状态，如 `Editor mode=full` | 一层层的「当前在哪个界面、什么模式」 |
| `KeyBindingContextPredicate` | 绑定上写的**条件**，判断当前上下文栈是否满足 | 「只有满足这个条件，这条键位才算数」 |

一个描述「现实」，一个描述「要求」，按键分发时把两者对上。

### 4. 条件串怎么写

谓词是个字符串，支持几种基本写法：

| 写法 | 含义 |
|---|---|
| `Editor` | 上下文里有标识符 `Editor` |
| `mode == full` | 存在键 `mode`，其值为 `full` |
| `Editor && mode == full` | 两者都满足 |
| `Editor > mode == full` | `Editor` 的子上下文里有 `mode=full`（`>` 表示层级在下） |
| `!something` | 反转某个谓词 |

代码里解析与求解：

```rust
use rgpui::{KeyBindingContextPredicate, KeyContext};

let ctx = KeyContext::parse("Editor mode=full")?;
let predicate = KeyBindingContextPredicate::parse("Editor && mode==full")?;

predicate.eval(&[ctx]);       // bool：当前上下文是否满足
predicate.depth_of(&[ctx]);   // Option<usize>：最深匹配层级，用于优先级排序
```

元素上用 `.key_context("Editor")` 把自己标成一个上下文；绑定时用
`KeyBinding::new("cmd-s", Save, Some("Editor"))` 把谓词挂上去。

### 5. 匹配优先级

按下键时可能有多条绑定都满足，框架按两条规则挑选：

1. **上下文更深者优先**：`Editor` 上的绑定胜过 `Pane` / `Workspace` 上的；
2. **同深度时后添加者优先**：所以用户改键（后装入）能覆盖内置键位。

来源也分等级：`User(0) > Vim(1) > Base(2) > Default(3)`，数字小的优先。

### 6. 常见坑

- **谓词原样透传，不校验拼写**：`keymap.json` 里写错 context 字符串不会报错，只是永远匹配不上，
  表现为「快捷键没反应」。
- **禁用用 `NoAction` 或 `Unbind`**：全局禁用写 `null`（JSON）/ `NoAction`；定向解除某条用
  `Unbind("namespace::Action")`。
- **和「谓词选卡」的区别**：一个是按键分发时判断「界面状态」，一个是启动时判断「显卡属性」；
  两者都是布尔判断，但用的类型、发生的时机完全不同。

### 7. 怎么验证

`cargo run -p showcase --bin form_gallery` 里有完整的键位绑定、改键与冲突检测演示。

---

## cx 是什么

> 状态：现行文档。详细 API 见 `skills/rgpui/references/context.md`。

### 1. 一句话结论

`cx` 就是 **context（上下文）** 的缩写。rgpui 里几乎所有函数签名都有它，是框架把
「当前这个应用 / 窗口 / 组件能做的事」打包成一个对象传给你。名字永远是 `cx`，
但它指向的类型会随场景变化。

### 2. 为什么满屏都是 cx

同一个名字，底下可能是不同类型：

| 写法 | 实际类型 | 你能用它做什么 |
|---|---|---|
| `fn render(&mut self, window: &mut Window, cx: &mut Context<Self>)` | `Context<Self>` | 组件自己的实体、通知重绘、订阅 |
| `fn new(window: &mut Window, cx: &mut App)` | `App` | 全局状态、创建实体 |
| `cx.spawn(async move \|this, cx: &mut AsyncApp\| {})` | `AsyncApp` | 异步任务里访问应用 |

框架刻意统一叫 `cx`，这样你写回调时不用记「这个参数是 app 还是 context」——
按 `cx.` 让编辑器补全就行。

### 3. 常见误解

- **`cx` 不是 window**：窗口单独作为参数 `window` 传进来；`cx` 管的是应用 / 实体那一侧。
- **不同场景的 `cx` 不能直接互换**：`&mut App` 和 `&mut Context<Self>` 是不同类型，
  需要在对应位置用对应的方法，不能随手传。
- **`cx.notify()` 不是「通知用户」**：它是告诉框架「这个实体脏了，下一帧重画我」，见实体系统一节。

---

## 实体系统

> 状态：现行文档。教程见 `docs/rgpui-book/02-entity-system.md`，
> API 见 `skills/rgpui/references/entity.md`。

### 1. 一句话结论

**实体（Entity）** 就是 rgpui 存放「有状态对象」的容器。你的视图、状态对象都作为实体
统一放进 App 的 **Arena 分配器**里，代码里拿到的 `Entity<T>` 只是指向它的**句柄**，
不是对象本身。

### 2. 几个听起来吓人的词

| 名词 | 大白话 |
|---|---|
| 实体 Entity\<T\> | 有状态的对象，被框架统一管理 |
| Arena 分配器 | 一大块连续内存，批量放同类型对象、整体回收；比逐个 `Box` 更省 |
| 句柄 Entity\<T\> | 一个「身份证号」，靠它去 Arena 里找到真正的对象 |
| WeakEntity\<T\> | 弱引用句柄：对象没了也不会报错，只是取不到 |
| 观察者 observe | 盯着一个实体，它变化时你的回调被触发 |
| `cx.notify()` | 给实体打「脏标记」，下一帧重新渲染它 |

### 3. 为什么这样设计

UI 里对象之间互相引用很常见（父视图持有子视图、状态被多处共享）。
直接用 `Rc<RefCell<T>>` 容易乱、也难做生命周期管理。实体系统把对象统一收进 Arena，
对外只发句柄，于是：

- 借用冲突由框架管，不需要到处 `RefCell::borrow_mut()`；
- 引用统一是 `Entity<T>`，可以按 id 派发事件、做脏标记、做订阅；
- 弱引用 `WeakEntity<T>` 打破循环引用。

### 4. 最小用法

```rust
let entity: Entity<MyView> = cx.new(|cx| MyView { count: 0 });

entity.update(cx, |view, cx| {
    view.count += 1;
    cx.notify();   // 标记脏，触发重绘
});

let count = entity.read(cx, |view, _cx| view.count);
```

### 5. 预留实体 ID

有些场景需要**在实体真正创建之前**就拿到它的 id（比如先让别处引用它）。
这时可以先「占个槽」：

```rust
let reservation = cx.reserve_entity::<MyView>();
let entity_id = reservation.entity_id();   // 先拿到 id
let entity = cx.insert_entity(reservation, |cx| MyView::new(cx));  // 稍后再填对象
```

所以「预留」是给你自己用的两步创建机制，不是框架内部占用了一段特殊 id。

---

## 保留模式

> 状态：已合入 `main`（PR #23）。详细行为变化与实测数据见 `docs/retained-mode.md`。

### 1. 一句话结论

**保留模式（Retained Mode）** = 画面没变的子树直接复用上一帧的渲染产物，
不再每帧把整棵 UI 树重算一遍。默认开启，可用 `RGPUI_VIEW_RETENTION=0` 关闭。

### 2. 与「立即模式」的区别

- **立即模式（合入前）**：每帧都走 `request_layout` → `prepaint` → `paint` 三阶段，
  即使只有一个标签的文字变了，整棵树也全量重跑。开销随场景规模线性增长。
- **保留模式（现在）**：框架追踪哪些实体 / 全局状态 / 共享状态变了，
  「干净」的子树直接重放上帧区间（命中区、监听器、场景、文本布局等）。

### 3. 为什么叫「保留」

immediate mode 是「画完就忘」，retained mode 是「记住上帧的画布」。
所以复用判定必须非常保守，只有全部条件都成立才敢复用：包围盒一致、内容一致、
不在脏集合里、焦点代际一致、区间确实来自上一帧、依赖快照新鲜、无障碍与检查器未激活等。
**宁可多重建，绝不复用过期帧。**

### 4. 应用层要注意

- 状态变化要通过实体 / 全局 / 共享状态的正常通道（`cx.notify()` 等），
  框架才能追踪到；绕过框架直接改内存，可能出现「状态变了但画面没更新」。
- `refresh()` 的语义就是强制全量重执行，调用它会跳过复用。
- 想对比开关前后的差异，用 `RGPUI_VIEW_RETENTION=0`。

---

## 无头模式

> 状态：现行文档。工具见 `skills/rgpui/references/tooling.md`。

### 1. 一句话结论

**无头（headless）** 就是不打开真实窗口，也让 UI 走完整的布局 + 渲染流程，
把结果导出成 PNG、元素树、a11y 树。用于自动化测试、截图比对和 CI。

### 2. 为什么有用

真实窗口依赖显示器、窗口管理器、GPU 驱动，在 CI 或服务器上跑不了。
无头模式把这些换成软件 / 离屏渲染，但**复用与真实窗口相同的那条 Scene → GPU 路径**
（`WgpuHeadlessRenderer`），所以看到的结果和真实运行一致。

### 3. 入口

- `rgpui_platform::headless()` —— 无头应用；
- `rgpui_tooling` —— 无头自检工具，注册「具名场景」后一个 `main` 就能导出产物：
  PNG + 元素树 / a11y 树 JSON + 虚拟时钟 JSONL；
- 无头截图固定 **DPR 2**（800×600 逻辑 → 1600×1200 像素），比对基线时口径要一致。

### 4. 常见坑

- 无头下无障碍树需要**强制激活**才会产出，否则 a11y 字段是 `null`；
- 检查器面板会把无头布局压窄（实测 800 宽变 320），所以 `bounds` 由工具链另录一份覆盖；
- 断言别写死 `bounds` 绝对值——它随字体与 DPR 变化。

---

## WARP

> 状态：现行文档。在 GPU 选卡、GPU 测试里频繁出现。

### 1. 一句话结论

**WARP** 是 Windows 自带的**软件显卡**：没有物理 GPU 参与，用 CPU 模拟 DirectX。
在 `enumerate_gpus()` 的结果里，它被标记为 `is_software_emulated = true`。

### 2. 为什么它到处都是

- **CI / 无显卡环境**：没有独显也能跑真实的 D3D11 渲染与读回测试；
- **对照基线**：软件实现稳定、可复现，适合验证「像素到底对不对」；
- **选卡测试的反例**：`PreferHardware` 必须跳过它，`PreferSoftware` 必须选中它。

### 3. 需要知道的边界

- WARP **不等于真机通过**：软件卡上能读回正确像素，只证明机械路径对；
  跨设备共享纹理、fence 同步等仍需硬件 GPU 真机验证。
- WARP 也可能报一个看起来像硬件厂商的 vendor id，
  **判断软件卡只看 `is_software_emulated`，不看厂商名**。
- 自己建的 WARP 设备与窗口的硬件适配器之间做 `OpenSharedResource` 会失败
  （`E_INVALIDARG`），这是历史上真实踩过的坑。

### 4. 相关测试辅助

`gpu_test_support::warp_device_or_skip("测试名")` —— 统一创建 WARP 设备；
建不出来时**可观测地跳过**并报告，而不是静默 `return` 让报告显示 pass 却什么都没验证。

---

## DPR

> 状态：现行文档。

### 1. 一句话结论

**DPR = Device Pixel Ratio（设备像素比）**，也就是 `scale_factor`：
一个**逻辑像素**对应几个**物理像素**。高分屏上通常是 2。

### 2. 为什么要区分

- 你写布局时用的是**逻辑像素**（如宽度 `800`），单位稳定、跨设备一致；
- 屏幕实际点亮的是**物理像素**：DPR 2 时，800 逻辑宽 = 1600 物理像素；
- 如果混用，界面在高分屏上会变小 / 模糊，或元素树坐标与截图对不上。

### 3. 在 rgpui 里

- `window.scale_factor()` 取当前缩放比；
- 逻辑坐标 → 物理像素按 `scale_factor` 缩放（如弹出菜单定位时再 `ClientToScreen`）；
- 无头截图固定 DPR 2，所以基线图片和元素树坐标都要按这个口径看；
- 测试里别断言绝对 `bounds`，它随字体和 DPR 变化。

---

## 终端黑话：IME 与 OSC 8

> 状态：现行文档。详细 API 见 `skills/rgpui/references/terminal.md`。

### 1. IME（输入法组合）

**IME = Input Method Editor**，中文 / 日文输入时，在真正上屏之前会有一段
**组合中（composition）**状态：拼音还没选字、候选框还在。

- rgpui 终端里，`ime_composition().is_some()` 为真时直接 return——
  **按键归输入法，不直送 PTY**，否则拼音字母会漏进终端；
- 编辑器组件同样要处理组合态，才能正常输入中文。

### 2. OSC 8（终端超链接）

**OSC 8** 是终端的一种控制序列协议，让输出的文字带超链接（点击打开 URL）。
名字来自 ANSI 转义序列里的 `OSC`（Operating System Command）编号 8。

- `Terminal::hyperlink_at(point)` 读取某个单元格携带的 URI；
- 触发条件：**左键 + `control` 或平台键**，且不在鼠标上报模式时；
- 命中发 `Event::HyperlinkClick(uri)`，并跳过本次选择逻辑；**打开方式由应用决定**；
- 渲染上给链接单元格着色（主题蓝）并强制下划线。

### 3. 一句话记忆

IME 管「字还没敲完」，OSC 8 管「字是个链接」。

---

## 套件黑话：Ribbon、QAT、Backstage 与 KeyTip

> 状态：现行文档。详细 API 见 `skills/rgpui/references/commands-ribbon-viewport.md`。
> 这些是 **Office 风格办公套件**的界面名词，由 feature 门控，普通应用默认不开启。

### 1. 名词对照

| 名词 | 全称 / 来源 | 大白话 |
|---|---|---|
| Ribbon | 功能区 | 顶部那一大条按「开始 / 插入 / 视图」分组的工具栏 |
| QAT | Quick Access Toolbar | 快速访问工具栏：标题栏上那几个固定的小图标（保存、撤销） |
| Backstage | 后台视图 | 点「文件」后覆盖整窗的面板：新建、打开、保存、设置 |
| KeyTip | 按键提示 | 按住 Alt 后出现在功能区上的小字母，按它直达对应按钮 |
| MiniToolbar | 迷你工具栏 | 选中文字后就近浮出的一小排格式按钮 |
| Command | 命令注册表 | 给动作附上 UI 元数据（名称、分类、图标、快捷键），供上面这些界面共用 |

### 2. 为什么单列一层 Command

直接把动作显示在界面上会重复：同一个「保存」要在 Ribbon、QAT、菜单、快捷键录制里各写一遍。
命令注册表把 **命令 id 直接设为动作名**（如 `"app::Open"`），
于是 UI 元数据和动作系统零冲突、零迁移，各处共用同一份。

### 3. 启用方式

这些模块都由 feature 门控（`ribbon` / `viewport` / `spreadsheet` / `document` / `control-channel`），
默认全关：

```toml
rgpui = { features = ["ribbon", "viewport", "spreadsheet"] }
```

演示：`cargo run -p showcase --bin suite_gallery --features ribbon -- ribbon`。
