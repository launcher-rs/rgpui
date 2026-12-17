# rgpui-tui 后续缺口与实施清单

> 审计基线：commit `fafc265`（`cargo test --all-targets` 32/32、`clippy -D warnings` 全绿）。
> 审计依据：`src/` 全部源码、上游 rgpui 的 `Platform` / `PlatformWindow` / `PlatformTextSystem` 契约、`temp/ratatui/examples/apps` 示例。
> 原则：**终端能做到的必须做对；终端做不到的明确降级或报错，不静默假装成功。** 每项完成后勾选并补回归测试。

## P0 · 正确性与断链（优先）

- [x] **1. 焦点事件链未真正接通**
  现状：`TerminalInput::enable()` 只发 `EnableMouseCapture` / `EnableBracketedPaste`，没有 `EnableFocusChange`（`CSI ?1004h`），因此 `Event::FocusGained/FocusLost` 在真实终端永不到达；第十六阶段的 `set_active()` / `on_active_status_change` 实际上无法被触发。
  证据：`src/platform.rs:216-242`。
  方案：RAII 守卫对称开启/关闭 `EnableFocusChange` / `DisableFocusChange`。
  验收：命令序列单测 + 真实终端切焦点触发回调。
  完成：开启/恢复命令抽成 `write_input_enable_commands` / `write_input_disable_commands`，对称加入 `?1004h/l`，单测断言序列。

- [x] **2. `GlyphId` 不稳定导致图集无限膨胀**
  现状：`glyph_for_char` 每次 `fetch_add` 生成新 ID，而图集以 `AtlasKey::Glyph(params)`（含 `glyph_id`）为键缓存，同一字符每帧都会插入新 tile / 新像素，`char_map` / `glyph_map` 同步膨胀。
  证据：`src/text_system.rs:417-429`、`src/atlas.rs:47-106`；对比上游 `TestPlatform` 按 `char` 返回稳定 ID。
  方案：用 `(font_id, ch) → GlyphId` 缓存，重复字符返回同一 ID。
  验收：连续调用 `layout_line` 后 atlas tile 数不增长。
  完成：新增 `char_to_glyph: Mutex<HashMap<(usize, char), GlyphId>>`，重复字符复用同一 ID；单测覆盖 100 次重复、跨字体、跨字符。

- [x] **3. 等像素数的 resize 被帧级去重吞掉**
  现状：iTerm2/Sixel/ANSI 的 `prev == rgba` 早退发生在 `prev_size != (cols, rows)` 判断之前；当 `80×24 → 96×20` 这类变化使像素总数相同（且内容未变）时不清屏也不重绘，留下残影。Kitty 的 `KgpRenderer` 用 `TileGrid` 变化检测，本身已正确处理。
  证据：`src/terminal.rs` iTerm2 / Sixel / ANSI 循环。
  方案：把 `(cols, rows)` 纳入帧级去重键。
  验收：模拟同像素数 resize 的纯函数断言。
  完成：抽 `frame_unchanged()`，三处去重统一调用；ANSI 循环补 `prev_size`。

- [x] **4. 键位映射缺口**
  现状：`key_event_to_str` 只映射 10 类按键；`Home` / `End` / `PageUp` / `PageDown` / `Insert` / `BackTab` 返回空串，落到 `Keystroke::default()`。
  方案：补全映射；`BackTab` 映射为 `shift-tab` 并显式补 shift 修饰（`to_modifiers` 会覆盖 parse 结果）。
  验收：纯函数单测覆盖新增按键。
  完成：`key_event_to_str` 补 5 类按键与 BackTab，新增 `key_modifiers()`；单测断言映射与 `Keystroke::parse` 可识别。

- [x] **5. 终端光标生命周期与样式 API**
  现状：ANSI/Text 循环从不 `Hide` / `Show`（其它四路有）；`set_cursor_style` 空实现、`is_cursor_visible()` 恒 true、`hide_cursor_until_mouse_moves()` 空实现。注意 rgpui 输入框**自己绘制文本光标**，终端层不应再 Show 出第二个光标。
  方案：六路统一 Hide/Show 生命周期；`set_cursor_style` 映射 DECSCUSR 形状；指针隐藏请求由平台记录、鼠标移动后恢复；保留终端文本光标隐藏以免双光标。
  验收：样式映射与模式开关单测。
  完成：`cursor_style_sequence()` 映射四类形状；ANSI/Text 补 Hide/Show；`cursor_hidden` 状态由鼠标移动复位。

- [x] **6. 备用屏与 panic 恢复策略**
  现状：始终在主屏绘制，退出后画面残留；ratatui 默认进备用屏，但本项目依赖回滚与选中，默认主屏更合适。
  方案：默认主屏，`RGPUI_TUI_ALTERNATE=1|true|on` 显式进备用屏；RAII 对称进出；panic hook 先于栈展开无条件恢复终端。
  验收：开关纯函数与恢复序列单测。
  完成：`use_alternate_screen()` + `install_panic_hook()`；开启/恢复命令带 alternate 参数；单测断言 `?1049h/l`（非 Windows）。

## P1 · 能力补全

- [x] **7. 剪贴板仅进程内有效**
  现状：`read/write_to_clipboard` 只操作 `Option<ClipboardItem>`，外部复制/粘贴无法互通；bracketed paste 依赖写入这个内部缓存再合成 ctrl-v。
  证据：`src/platform.rs:125-139,484-490`。
  方案：写入时额外输出 OSC 52（`ESC ] 52 ; c ; <base64> BEL`）；读取优先内部缓存、终端不支持 OSC 52 读取时明确降级。
  验收：base64 编码与序列单测。

- [x] **8. 多窗口、关闭与退出回调**
  现状：`open_window` 每次覆盖 `active_window` 单槽；`on_close` / `on_should_close` / `on_quit` 只存不触发；关闭窗口与 quit 流程断链。
  证据：`src/platform.rs:341-343,400,444`、`src/window.rs:290-296`。
  方案：维护窗口表 + active 切换；`PlatformWindow::close()` 触发 should_close → close 回调；`quit()` 触发 on_quit。
  验收：双窗口切换、关闭拦截、退出回调各触发一次的单测。

- [x] **9. 图元与文本边界丢失**
  现状：`rasterize_inner` 忽略 `Shadows` / `Paths` / `PolychromeSprites` / `Surfaces`；Quad 只用 `background.as_solid()`，忽略 `content_mask` / `corner_radii` / `border` / `transform`。Text/Hybrid 的 `text_grid` 漏 `Underlines`，字形反查失败时静默丢弃字符。
  证据：`src/raster.rs:109-155`、`src/text_grid.rs:343-375`；`DESIGN.md` 第九阶段声称「下划线继续走像素层」，但 Text 模式没有像素层。
  方案：优先补 `content_mask` 裁剪与 `Underlines` 字符层输出；其余图元按能力实现，确实不支持的写进 README 已知限制。
  验收：像素/网格断言 + 截图对照。

- [x] **10. 字体契约不完整**
  现状：`add_fonts` 空实现、`font_id` 恒 1、`layout_line` 忽略 `runs` / `is_emoji`、`font_metrics` 硬编码、`raster_ttf` 未使用 `raster_bounds.origin` 导致负 bearing 字形被裁。
  证据：`src/text_system.rs:180-240,365-382,442-499`。
  方案：字体注册表与 run 分派；按 `raster_bounds.origin` 偏移采样；补 5×7 fallback 小写字母。
  验收：自定义字体、负 bearing、fallback 字形单测。

- [x] **11. tile 网格无硬上限**
  现状：`MAX_VIRTUAL_TILES` 只用于 diff 退化判断，`TileGrid::new` 仍会为超大终端分配超过 2048 个 ID。
  证据：`src/terminal.rs:230-267,318`。
  方案：构造时裁剪网格或合并边缘 tile。
  验收：超大 cols/rows 的纯函数单测。

- [x] **12. 鼠标状态简化**
  现状：`click_count` 恒 1、`is_hovered()` 恒 true、`mouse_position()` 恒默认、`modifiers()` 恒默认；无 `MouseExited` / `ModifiersChanged` 事件。
  证据：`src/platform.rs:576-644`、`src/window.rs:206-244`。
  方案：平台记录最近鼠标位置/修饰键与点击时序，派生双击/三击计数；`Moved` 越界时发 `MouseExited` 语义。
  验收：点击计数与 hover 单测。

## P2 · 打磨与验收

- [x] **13. 示例覆盖不足**
  现状：仅 `hello` / `pulse` / `showcase`，没有输入框、焦点、剪贴板、多窗口、图片的验收路径；单测多为纯函数，无帧序列/集成测试。
  方案：新增 `input` 示例（文本输入 + paste + 焦点 + 光标），补帧序列快照测试。
  验收：`cargo run --example input` 可脚本化验收。

- [x] **14. 窗口标题与外观**
  现状：`set_title` 只写字段、不向终端发 OSC 0/2；`window_appearance()` 恒 Dark；悬停/移动/外观回调空实现。
  方案：实现 OSC 标题序列；无终端语义的回调保留空实现但在 README 注明。
  验收：标题序列单测。

- [x] **15. 文档同步**
  每项完成后同步 `README.md` 已知限制与 `DESIGN.md` 阶段记录；最终全量跑 `cargo fmt` / `test --all-targets` / `clippy --all-targets -- -D warnings` 与 showcase 自动退出验收。

## 集成后补充修复

- [x] **16. resize 后 `cell_size` 未同步导致行列反推错位**（2026-12-16）
  现状：`FrameSink::resize()` 会重新探测字符格像素（`RGPUI_TUI_CELL` 覆盖值或终端
  上报变化），但平台 resize 路径只调 `window.resize(new_size)`，只更新 `pixel_size`
  与 bounds，`TuiWindow.cell_size` 停留在启动时的值。`draw()` 用
  `pixel_size / cell_size` 反推 cols/rows，cell 尺寸变化后会算成错误网格，帧缓冲
  按错误行列数栅格化、与终端字符格错位。
  方案：新增 `TuiWindow::apply_terminal_resize(size, cell_w, cell_h)` 在同一次借用里
  原子更新 bounds / pixel_size / cell_size；平台 resize 路径改走该入口；抽出纯函数
  `grid_dimensions()` 供 draw 与单测共用；`PlatformWindow::resize` 降级路径沿用当前
  cell 尺寸。
  验收：3 条单测（纯函数行列反推与零尺寸兜底、新入口同步 cell 尺寸、trait resize
  保留当前 cell）。负向验证：删掉 `apply_terminal_resize` 里的 cell_size 赋值后，
  回归测试精确失败（`left: (10, 20)` / `right: (8, 16)`），恢复后通过。

- [x] **17. `dispatch_after` 每定时器一线程、退出无法取消**（2026-12-17）
  现状：平台 `dispatch_after` 为每个定时器 spawn 一个 `tui-timer` 线程 `sleep(duration)`，
  线程数随定时器数线性膨胀；平台退出时无力唤醒睡眠线程，只能等其自然到点后 send 失败、
  `mem::forget` runnable，无法即时取消 pending 任务。
  方案：改为单个 timer worker + `BinaryHeap`（按 due/seq 最小堆）+ `Condvar`；到点才把
  runnable 送回前台队列；`TuiDispatcher::drop` 与显式 `shutdown()` 唤醒 worker，清理并
  forget 所有未触发任务；shutdown 后新建的定时器就地 forget。参照上游 `ThreadedDispatcher`。
  验收：4 条单测（到期顺序、shutdown 即时唤醒且不触发 pending、shutdown 后不入队、drop 退出）。
  负向验证：反转堆比较后顺序测试精确失败（`[1,3,2]` vs `[2,3,1]`），恢复后通过。

- [x] **18. 渲染线程与主线程多写 stdout 无统一锁**（2026-12-17）
  现状：`io::stdout()` 的内部锁只保证单次 `write` 原子；渲染线程一帧里
  `execute!` + `write_all` + `flush` 是多步序列，主线程并发写 OSC 标题、OSC 52
  剪贴板、DECSCUSR 光标形状与输入开启/恢复序列，两者可能互相插入，被终端当作
  控制指令解析造成花屏。
  方案：`terminal.rs` 新增进程级 `STDOUT_LOCK` 与 `stdout_guard()` /
  `with_stdout_lock()`；六个渲染循环的 Hide/Show/cleanup 与每帧输出段各自持锁，
  主线程四个写点经同一把锁；panic hook 刻意不取锁，避免 panic 发生在持锁输出段时
  同步等锁死锁。
  验收：1 条单测（持锁期间同线程不可重入、其它线程也拿不到锁，全程持锁不依赖
  全局锁空闲状态）。负向验证：去掉 `with_stdout_lock` 的 guard 后测试精确失败
  （`输出段内同一线程不应再次获取 stdout 锁`），恢复后通过。

## 完成情况与降级说明

15 项均已完成并勾选。其中以下项按「终端能力边界」做了明确降级，而非假装支持：

- **8**：终端只有一块屏幕，保持单活动窗口语义；`on_close` / `on_should_close` 无触发源。可触发的 `on_quit` 已补全并保证只通知一次。
- **9**：补了 `content_mask` 裁剪与 Text 模式 SGR 4 下划线；纯色/线性/径向/锥形渐变、棋盘格、斜纹背景在 Quad/Paths 已按 WGSL 采样光栅化，Text/Hybrid 字符层按格中心近似采样背景；Shadows、PolychromeSprites、Quad 圆角/边框/变换/虚线边框/混合模式/连续圆角近似（超椭圆指数 5）、波浪下划线与精灵裁剪/变换已光栅化；精灵动画由上游在 draw 前推进 Scene 状态后进入光栅化器。仍不支持：Surfaces（平台 GPU 纹理句柄无法便携解码）；文本行聚类撕裂已通过记录 raster origin 还原基线修复，剩余仅字符格取整限制；Text 模式 Quad 边框已用 box-drawing 字符近似（实线/虚线、content_mask、alpha），Hybrid/Pixel 仍走像素边框，圆角/变换/blend 在字符层降级；Text 模式 Shadows 也已按格中心采样 SDF/高斯模糊覆盖率混入格底色（格级近似）；`PolychromeSprites` 中可反查的 `AtlasKey::Glyph`（如 `paint_emoji`）在 Text/Hybrid 字符层按基线还原输出对应字符，图片类 Polychrome 仍需像素层，均已写入 README 已知限制。
- **10**：`add_fonts` 注册字体并分配稳定 ID，后续阶段已接入真实家族名匹配与 TTF 轮廓栅格化（缺字/未命中回落系统等宽字体，不合成伪粗斜体）；补了负 bearing 原点与 5×7 小写字母。
- **5**：rgpui 输入框自己绘制闪烁光标，终端文本光标保持隐藏以避免双光标；`set_cursor_style` 映射为 DECSCUSR 形状作为近似。

## 实施顺序

P0-1 → P0-2 → P0-3 → P0-4 → P0-5 → P0-6 → P1-7 → P1-8 → P1-9 → P1-10 → P1-11 → P1-12 → P2-13 → P2-14 → P2-15。

每完成一项：更新本文件勾选 → 跑相关单测 → 追加工作记录。
