# 窗口关闭按钮首次点击无响应：排查与修复记录

> **结论速览**：这是 rgpui 在 **Windows 自绘标题栏** 下的一条命中测试竞态/滞后缺陷，
> 不是 rucode / rumark 各自的应用逻辑错误。已在 `crates/rgpui/src/window.rs` 修复
> （实时坐标命中测试 + App 被借用时的缓存兜底 + 一条默认静默的诊断日志）。
> 现有应用基于旧版本开发，待切换到 1.9.0 后再实机验证；若问题仍然存在，
> 请直接看第 9 节「若问题仍存在：快速入手」，那里按链路给出了逐段定位方法和候选方案。

---

## 1. 问题现象

- 受影响应用：基于 rgpui 的复杂应用 `rucode`、`rumark`（Windows）。
- 表现：**偶尔**第一次点击标题栏关闭按钮没有反应，再点一次才关闭。
- 特征：
  - 简单示例几乎不复现；
  - 刚重启的一段时间内不易复现，跑一段时间后更容易出现；
  - 两个彼此独立的应用都出现过 → 指向框架共性，而非某个应用写错。

## 2. 背景：为什么 Windows 自绘标题栏特殊

`ControlIcon::render`（`crates/rgpui/src/title_bar/title_bar.rs:199-248`）按平台走不同分支：

- Windows：只调用 `window_control_area(...)`（`:224-226`），注册一个供系统命中测试查询的区域；
  **没有 `on_click` 回调**。
- Linux：走 `on_mouse_down` + `on_click`（`:227-246`），点击直接调用
  `window.remove_window()` / `minimize_window()` / `zoom_window()`。

所以 Windows 上关闭按钮**完全没有应用层的点击兜底**，点击能否生效，完全取决于
系统 `WM_NCHITTEST` 是否返回 `HTCLOSE`。一旦命中测试返回 `None`/`HTCLIENT`，
这次点击就退化成一次普通的客户区点击，没有任何代码会接住它 —— 表现就是"点了没反应"。

## 3. 完整点击链路（Windows）

```
鼠标点击关闭按钮
  └─ WM_NCHITTEST                         events.rs:94
      └─ handle_hit_test_msg              events.rs:970
          └─ callbacks.hit_test_window_control()   [core 注册于 window.rs:2090]
              └─ skip_if_app_borrowed(handle.update(...))   window.rs:325
                  └─ 查 window_control_hitboxes + 命中测试 → Some(area) / None
          ├─ Some(Close) → HTCLOSE         events.rs:985
          ├─ Some(Drag)  → HTCAPTION       events.rs:983
          └─ None        → HTCLIENT        events.rs:1090  ← 点击在此丢失
  └─ WM_NCLBUTTONDOWN                     events.rs:1116
      └─ 记录 nc_button_pressed = HTCLOSE events.rs:1129-1130
  └─ WM_NCLBUTTONUP                       events.rs:1165
      └─ (HTCLOSE, HTCLOSE) 匹配 → PostMessage(WM_CLOSE)  events.rs:1190-1195
  └─ WM_CLOSE                             events.rs:96
      └─ handle_close_msg → should_close 回调  events.rs:337
          └─ 应用决定：关闭 / 隐藏到托盘 / 弹脏文档确认框
```

## 4. 排查过程与已排除项

### 4.1 应用侧（已排除为主因）

两个应用都注册了 `on_window_should_close`，回调返回 `false` 会阻止关闭：

- `rucode`：`src/handlers/lifecycle.rs:113` 注册 → `src/handlers/events.rs:87`
  `handle_close_request()`：启用了托盘时会 `hide_window()` 并返回 `false`（`:95-100`）；
  有脏 tab 时弹确认框并返回 `false`（`:102-106`）。
- `rumark`：`src/editor/close.rs:66` `on_window_should_close()`：脏文档时弹确认框返回
  `false`（`:75-88`），干净时返回 `true`（`:71-73`）。

**为什么不符合现象**：这些分支在第一次点击时就会有可见反应（窗口消失/弹窗），
而用户描述的是"第一次完全没反应、第二次才关"。若是应用逻辑拦截，第二次点击同样会被拦截。
因此应用侧不是主因。

### 4.2 框架侧（主因）

命中测试回调（`window.rs:2090`）原先有两处脆弱点：

1. **命中状态滞后**：原实现读 `window.mouse_hit_test`。该字段只在鼠标事件派发
   （`window.rs:6120`）和帧渲染（`window.rs:3754`）时更新。而 `WM_NCHITTEST` 是系统在
   点击发生当时查询的，此时该字段可能还停留在上一帧的位置 —— 光标已经移到关闭按钮上，
   命中结果却还在旧位置，于是找不到控件 hitbox，返回 `None` → `HTCLIENT` → 点击被吞。
2. **App 借用导致回调被跳过**：回调被 `skip_if_app_borrowed`（`window.rs:325`）包裹。
   Windows 在嵌套消息泵期间 App 常处于借用态（同函数注释已承认这一点），此时
   `handle.update` 失败，回调直接返回 `None`，同样退化成 `HTCLIENT`。

复杂应用（LSP、文件监听、后台任务 → `run_foreground_task` 嵌套泵）恰好同时放大这两点；
简单示例几乎没有嵌套泵和重负载，所以不复现。重启后任务队列轻，借用窗口短，也不易复现。

## 5. 修复内容

改动仅 `crates/rgpui/src/window.rs:2090-2134`（31 插 4 删）：

1. **实时坐标**：用 `window.platform_window.mouse_position()` 取当前光标坐标，
   再调 `window.rendered_frame.hit_test(position)` 重新做命中测试，
   替代滞后的 `window.mouse_hit_test`。消除一帧滞后。
2. **缓存兜底**：闭包内用 `Cell<Option<WindowControlArea>>` 记录上一次成功的控件区域。
   - 命中控件 → 更新缓存并返回；
   - 未命中控件 → 清空缓存并返回 `None`（避免误用旧缓存造成误判）；
   - App 被借用、无法实时求值 → 回退到缓存。
3. **诊断日志**：回退分支留一条 `log::debug!`，默认静默。

**语义等价性**：`insert_window_control_hitbox` 的 hitbox 会被 clone 进
`rendered_frame.hitboxes`，因此实时 `hit_test` 查到的是同一批 hitbox，
判定规则（只有该 hitbox 是最上层时才认作控件区，防止标题栏 Drag 区吞掉按钮点击）
与原来完全一致，只是把坐标从滞后状态换成实时值，不会引入误关闭。

## 6. 诊断日志对 release 的影响

- 项目用 `log = "0.4.35"`，**未**配置 `release_max_level_*` 等编译期裁剪 feature，
  所以 `log::debug!` 在 release 里仍会编译进去。
- `log::debug!` 展开后先做静态级别检查（约一次原子读），**参数是 lazy 求值的** ——
  默认 `RUST_LOG` 不含 debug 时既不格式化也不输出，对 release 几乎零开销。
- 实现上刻意避免在参数里先 `format!` 再传入（那会在级别判断之外构造字符串）。
- **不需要事后删除**：它是一条永久性的低噪音诊断线，只在排查时用
  `RUST_LOG=debug` 打开，不像临时 `println!` 需要清理。

## 7. 验证结果

| 检查 | 结果 |
|---|---|
| `cargo check -p rgpui` | 通过 |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | 通过（CI 口径） |
| `cargo test -p rgpui --lib` | 1004 passed / 1 ignored |

无头测试覆盖不了 Windows 嵌套消息泵的真实时序，**最终实机验证需等应用切换到 1.9.0 后**
反复点击关闭按钮确认。

---

## 8. 若问题仍存在：快速入手

> 这一节是给"切换新版本后问题依旧"准备的。按顺序做，能最快定位到还剩下的那段链路。

### 8.1 第一步：看诊断日志

用 `RUST_LOG=debug` 启动应用，反复点击关闭按钮，记录失败那次点击的时间点：

- 失败时若出现 **`窗口控件命中测试未能实时求值，回退到上一次结果`**：
  → 确认撞上了 App borrow 重入。此时检查回退的缓存值：
  - 缓存是 `Some(Close)` 却仍然没关闭 → 问题不在命中测试，往 8.2 的 WM_CLOSE / should_close 走；
  - 缓存是 `None`（从未成功求值过）→ 命中测试从未拿到控件区域，往 8.2 的命中回调走。
- 失败时**没有**这条日志 → 不是 borrow 路径，实时命中测试本身返回了 `None`，
  直接看 8.2 第 1、2 项。

### 8.2 第二步：按链路逐段打点

| # | 环节 | 位置 | 打点内容 | 判断 |
|---|---|---|---|---|
| 1 | 命中回调 | `window.rs:2090-2134` | 打印 `hit_test.ids.first()` 与返回的 `area` | 失败时 `area` 是否为 `None` |
| 2 | NCHITTEST 结果 | `events.rs:970-991` | 打印 `drag_area`（`HTCLOSE`?） | 若这里就是 `None`，问题在回调，不在系统 |
| 3 | NC down | `events.rs:1116-1137` | 打印 `wparam`（是否 `HTCLOSE`）、`nc_button_pressed` 是否被设置 | down 若没带 `HTCLOSE`，说明系统没识别到按钮 |
| 4 | NC up | `events.rs:1165-1199` | 打印 `last_pressed` 与匹配结果 | `take()` 到 `None` → 中间被消费，或 down 未到达 |
| 5 | WM_CLOSE | `events.rs:337` | 打印 `should_close` 回调返回值 | `false` → 应用侧拦截，回看 4.1 |
| 6 | 应用回调 | rucode `events.rs:87` / rumark `close.rs:66` | 打印走的分支 | 确认是否命中托盘/脏文档分支 |

### 8.3 第三步：采集这些证据

- `RUST_LOG=debug` 的完整日志，并标注失败/成功点击的大致时间。
- 一次失败 + 一次成功的完整链路打点对照（上面 6 项）。
- 复现时的窗口状态：是否有模态框、焦点在哪个控件、后台任务是否繁忙、是否刚做过拖拽/缩放。
- 应用版本、rgpui 版本、Windows 版本与 DPI 缩放比例（125%/150% 等）。

### 8.4 复现方向（制造触发条件）

- 在后台任务繁忙时点关闭：大量 LSP 索引、文件监听风暴、批量文件操作时。
- 鼠标**快速**移到关闭按钮并立刻点击，不等下一帧渲染（放大命中滞后窗口）。
- 多窗口同时存在、频繁切换焦点。
- 不同 DPI 缩放下重复（`WM_NCHITTEST` 内部有边框厚度换算）。

### 8.5 候选修复方案（按定位结果选）

1. **确认是 App borrow 重入**：把 control hitbox 的判定结果做成平台侧无锁快照 ——
   渲染时把最近一帧的控件区域写入 `WindowsWindowState` 的 `Cell`，命中测试直接读快照，
   完全绕开 `App` 借用。这是最彻底的方案。
2. **确认是 down/up 状态机丢状态**：`handle_nc_mouse_down_msg` 在 `wparam` 不是 `HTCLOSE`
   但光标**视觉上**位于缓存的关闭按钮区域内时，也记录 `nc_button_pressed = HTCLOSE`
   作为兜底；up 时照常匹配。
3. **红线**：任何兜底都必须要求光标确实落在关闭按钮区域内，否则会引入"误关闭"。
   不要简单地把 `HTCLIENT` 一律当 `HTCLOSE`。

### 8.6 代码地图

| 位置 | 作用 |
|---|---|
| `crates/rgpui/src/window.rs:2090-2134` | 命中测试回调注册；实时坐标 + 缓存兜底 + 诊断日志（本次修复点） |
| `crates/rgpui/src/window.rs:325` | `skip_if_app_borrowed`：App 借用时跳过回调的根源 |
| `crates/rgpui/src/window.rs:3754,6120` | `mouse_hit_test` 的两处更新点（旧实现的滞后来源） |
| `crates/rgpui-windows/src/events.rs:970` | `handle_hit_test_msg`：`WM_NCHITTEST` 处理 |
| `crates/rgpui-windows/src/events.rs:1116,1165` | NC down/up 状态机；`WM_CLOSE` 投递 |
| `crates/rgpui-windows/src/events.rs:337` | `handle_close_msg` → `should_close` 回调 |
| `crates/rgpui/src/title_bar/title_bar.rs:199-248` | Windows/Linux 关闭按钮行为差异（Windows 无 on_click 兜底） |
| `rucode/src/handlers/events.rs:87` | rucode 的 `should_close` 逻辑 |
| `rumark/src/editor/close.rs:66` | rumark 的 `should_close` 逻辑 |
