# 1.9.0 待补目标

## 编辑器：长行性能

- [x] 为无软换行、等宽、足够长的行实现“只 shape 可见横向窗口”的排版路径。
- [x] 建立每行 列 ↔ 字节 ↔ x 的索引，并校验字形确实落在等宽 cell 网格上。
- [x] 为每个编辑器缓存长行索引，缓存按行文本容量设上限，跨帧与编辑复用。
- [x] 窗口外部分用 cell 宽度测量，不进入 shaper；窗口大小跟随可见横向范围。
- [x] 光标横向滚动越出窗口时，在同一帧内重新布局。
- [x] 横向滚动宽度不再通过 shape 最长行获得，改由 cell 索引测量。
- [x] 空白符标记只覆盖实际 shaped 的窗口。
- [x] 以下情况回退到完整 shape：tab、宽字符、组合字符、 RTL、比例字体、软换行、短行。

实现：`input_ui/long_line.rs`（`LongLineIndex` 列↔字节↔x 索引、`detect_monospace_cell` 探针字宽校验、
`build_long_line_index` 逐字符 advance 校验与回退判定、`visible_col_range` 可见列窗口、
`LongLineCache` 按行文本 4MiB 上限 + 内容指纹缓存）；`LineLayout` 增加 `LongLineWindow`，
位置/命中/尺寸/绘制按 cell 索引与窗口起始 x 处理；`element.rs` 在无软换行左对齐长行只塑形可见窗口，
`layout_cursor` 改滚动后同帧重算窗口，最长行滚动宽度走索引；空白符标记只覆盖已塑形窗口。

## 编辑器：可观察性与宿主钩子

- [x] 提供按字节范围读取高亮 style runs 的只读入口，供 minimap 等周边视图按语法着色。
- [x] 提供“可见行样式提供者”：应用只在布局期为可见行提供文本样式，叠加在语法与语义样式之上。
- [x] 提供宿主搜索匹配器：宿主可自定义搜索匹配结果，高亮与 minimap 使用同一份匹配；每个匹配可单独替换。
- [x] 折叠候选提供版本号，缓存据此判断是否需要刷新。
- [x] 提供宿主补全插入处理器：宿主可自行展开接受的补全项（文本 + 选区），作为一次撤销单元。
- [x] 提供立即 hover：provider 声明可立即显示的短提示与链接，不等鼠标延时。
- [x] 提供宿主管理工具提示的开关，按下与释放都不重渲染窗口。（`EditorState::set_hover_enabled(bool, cx)` / `hover_enabled()`，默认开；关闭作废在途请求并立即收起已有提示，`request_hover` 变 no-op。切换只 `cx.notify()` 局部失效、不调 `window.refresh()`，对齐 `fast::press` 的按下/释放局部重绘契约；回归测试含关闭忽略请求、关闭清空+作废在途、真实鼠标 down/up 不置 `refreshing` 旗。）
- [x] 公开对离屏/无焦点编辑器的编辑、撤销、重做入口。
- [x] 提供 `surround_selection` 开关；开启后用成对的开括号包住选区并保持内层选中，空光标仍自动闭合；一次撤销完成。
- [x] 提供在任意 offset 检查自动闭合配对规则的入口。

## 编辑器：交互细节

- [x] 固定行 sticky scroll：provider 从视口顶部选择固定行，编辑器带高亮样式绘制它们，点击固定行移动光标。（`StickyLineProvider` + `set_sticky_line_provider` / `sticky_lines` / `goto_sticky_line`；`Editor` 在编辑区顶部按语法高亮逐行绘制浮层，点击跳行首）
- [x] 提供 `sticky_line_at`：宿主可判断某个位置落在哪条固定行上。
- [x] 缩进引导线：当前光标所在块的引导线加强；空白行与折行延续引导线；引导线宽度可配置，未配置时回退到 tab 宽度；位置与颜色可配置。（`input_ui/indent.rs`：`collect_indent_guides` 纯几何计算；`indent_guide_width` 未配置回退 tab 宽度、`indent_guide_line_width` 线宽默认 1px、`indent_guide_offset` 水平位置偏移、`indent_guide_color`/`indent_guide_active_color`；`InputState` builder 与 `set_*` 对应）
- [x] gutter 右键保留当前选区，不移动光标；菜单仍可获知右键所在行。
- [x] macOS 窗口非激活时，modifier-hover / modifier-click 从系统读取当前修饰键，而不是依赖鼠标事件自带的 flags。（代码已改，需 macOS/CI 验证）
- [x] retained 模式：缓存视图中嵌套视图被重建时，仅在 gaps 中被读取的滚动/列表状态取本帧值。（正确性口径已落：本仓 retained 为 P2a 保守重建——`mark_view_dirty` 把被 notify 的嵌套视图的祖先一并置脏，父视图与嵌套视图同帧用新记录器重建，`note_state_read` 记下滚动/列表状态在本帧读到（递增后）的版本号，`end_dependency_recording` 将其并入父快照；回归测试 `nested_rebuild_state_read_keeps_this_frames_version` 锁定“本帧值 + 再变才过期”。对齐上游 `splice.rs` “The gaps' ... dependencies ... are this frame's” 的语义。P2b stretch splice（父视图原地复用、只在 gap 内重建子视图）已评估**判定不做**：headless 基准各档提升平坦在 61.5%–64.6%，主要收益来自 P3a 布局保留而非视图复用粒度，祖先链重建不是瓶颈；且 P3b（跳过 render）、P5（refresh 放开复用）两次同类优化均因副作用回退。除非有 profiling 证明该项成为热点，否则不启动这块独立大改造。）

## 平台

- [x] Wayland：支持 `zwp_keyboard_shortcuts_inhibit_manager_v1`，启用后为获得焦点的 surface 申请 inhibitor，关闭或销毁时释放，失焦不释放。（已做：manager 绑定/可用性查询、开关、关闭与销毁释放、focus enter 申请。2026-12-16 补上最后一个边角：`set_keyboard_shortcuts_inhibited(true)` 时若 surface 早已聚焦（focus-enter 已发生、不会再有 enter 事件），按当前键盘聚焦窗口立即补申请 inhibitor；抽具名结构 `ShortcutInhibitState::should_acquire()` + 单测。验证步骤见 `docs/linux-wayland-verification.md`；2026-12-16 已在 Ubuntu 24.04 + GNOME Shell 46 Wayland 虚拟机实测：单测（含负向验证）、编译门禁、程序化 inhibitor 申请/释放全部通过，见该文档 §5 收据；真实 Alt+Tab 拦截因无按键注入工具未测）
- [x] 提供该能力是否可用/是否 Wayland 的查询。
- [x] Wayland/X11：允许把另一个进程的 activation token 交给下一次激活，一次性消费；原有启动 token 行为不变。（Wayland：`window.rs::request_activation` 取 tray/pending token 一次性消费。X11：本轮补齐 `activate()` / `activate_app()` 的一次性消费——按 XDG activation 的 X11 互操作约定，`set_next_activation_token` 注入的 token 即 startup ID（`[unique]_TIME[timestamp]`），解析 `_TIME` 后缀作为 `_NET_ACTIVE_WINDOW` 的 `data.l[1]` 时间戳，让窗管放行焦点窃取防护；无 token / token 无该后缀回退 `CURRENT_TIME`（原行为）。纯函数 `activation_token_timestamp` + `consume_activation_token` 有单测；2026-12-16 Linux 实测时发现两个 `unwrap_or(xproto::Time::CURRENT_TIME)` 在 x11rb 0.14 类型不匹配导致 Linux 编译失败，已修复（`CURRENT_TIME.into()` 并去掉 `timestamp.into()`），`cargo check --workspace` / clippy / fmt 通过；CI 佐证与细节见 `docs/linux-wayland-verification.md` §6）
