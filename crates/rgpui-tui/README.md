# rgpui-tui

rgpui 的终端（TUI）平台后端：让同一套 rgpui 元素/布局/事件代码在终端里跑。本 crate 位于 rgpui 工作区 `crates/rgpui-tui`，可通过 `rgpui-platform` 的 `tui`（完整图形协议）或 `tui-text`（纯文本）feature 使用统一入口 `rgpui_platform::tui_application()` / `tui_platform()`。crate 自身默认开启 `kgp` / `iterm2` / `sixel`；`default-features = false` 可裁掉全部图形协议依赖。

## 路线

不是「用字符模拟 GUI」，而是**把终端当帧缓冲用**。本后端实现 `Platform` / `PlatformWindow` / `PlatformDispatcher` / `PlatformTextSystem` / `PlatformAtlas`，把 crossterm 事件转成 `PlatformInput`，把 `Scene` 图元渲染成 RGBA 帧，经 Kitty graphics / iTerm2 / Sixel 协议推送到终端；不支持图形协议时默认输出**真字符 + SGR 颜色**（Text 模式），只有显式指定才用 ANSI 半块字符。详见 [DESIGN.md](DESIGN.md)。

## 状态

- [x] 仓库骨架 + 前沿设计文档
- [x] 最小 POC：平台后端 + hello world 帧（已验证终端真彩色输出）
- [x] `Scene → RGBA` CPU 光栅化器（Quad 背景色 + MonochromeSprite 字形位图）
- [x] 5×7 点阵字体系统 + CPU 字形图集（证明像素路径无需字符反查）
- [x] **Kitty graphics protocol 像素模式**（原始 RGBA 直推，固定 image/placement ID 覆盖更新）
- [x] 终端能力自动探测 + Text 真字符兜底（tmux / Windows Terminal 默认 Text；Ansi 需显式指定）
- [x] resize 后帧尺寸同步修复
- [x] **物理像素 1:1**：探测字符格物理尺寸（`RGPUI_TUI_CELL=WxH` / ioctl / 默认 10×20），帧缓冲按 `cols×cell_w × rows×cell_h` 分配，KGP 的 `c/r` 按字符格铺满，精确 1:1
- [x] **系统 TTF 字体**：ab_glyph 栅格化 Consolas / DejaVu Sans Mono / Menlo，字形平滑抗锯齿；5×7 点阵仅作 fallback
- [x] **Text 真字符模式**：`tile → GlyphId → char` 反查链，Scene 字形还原为终端真字符（可选中/复制），带脏格 diff 增量
- [x] **完整 Hybrid 叠加**：KGP 像素图形层（`z=-1`，在文字下方）+ 终端真字符文本层（背景 `Reset` 透出图形），同屏兼得保真与可选中
- [x] **脏矩形增量传输**：帧 diff + cell 对齐 overlay slot；静态帧零输出，局部变化只传一个小 image
- [x] **虚拟图像 tile 缓存**：固定 cell 对齐 tile 网格替代单 bbox overlay，每 tile 稳定 image ID；分散变化只重传各自 tile，不再被包围盒膨胀拖成全量
- [x] **iTerm2 OSC 1337 降级**：RGBA → PNG → base64 内联图像，按 `TERM_PROGRAM_VERSION` 在 KGP / OSC 1337 间自动选择
- [x] **Sixel 像素降级**：RGBA → 量化调色板 → DCS 序列，覆盖 mlterm / foot / Contour 等终端
- [x] **LCD 亚像素字体渲染**：水平 3× 超采样生成 R/G/B 三通道覆盖率 + 分通道混合；按 `subpixel_variant` 做亚像素定位，可通过 `RGPUI_TUI_SUBPIXEL=1` 开启
- [x] **窗口与输入语义补强**：焦点事件报告（`?1004h`）、Ctrl+C 兜底退出、窗口 active 回调、OSC 52 剪贴板写入、双击/三击计数、光标样式映射、修饰键状态变更派发（`ModifiersChanged`）、窗口初始标题下发与 `get_title()` 查询
- [x] **终端生命周期**：备用屏可配置（`RGPUI_TUI_ALTERNATE`）、panic hook 恢复终端、六模式统一光标 Hide/Show、退出/panic 复位 SGR 颜色样式与 DECSCUSR 光标形状
- [x] **渲染稳定性**：稳定 `GlyphId` 防止图集无限膨胀、tile 网格 2048 硬上限（超大终端合并 tile 时同步扩大格跨度，完整覆盖整帧）、content_mask 裁剪、Text 模式 SGR 下划线、等像素数 resize 重绘
- [x] **文本样式**：按 `FontRun` 分段传播粗体/斜体，Text 模式输出 SGR 1/3 并在帧末复位
- [x] **路径光栅化**：移植 rgpui WGSL 的 winding/coverage 算法，CPU 填充纯色 `PrimitiveBatch::Paths`（含 content_mask 裁剪与抗锯齿）；原生 `components::charts` 在 Pixel/Hybrid 可见
- [x] **阴影与多色精灵**：CPU 实现 `Shadows`（圆角 SDF + 高斯模糊、内外阴影、content_mask 裁剪）与 `PolychromeSprites`（BGRA 图集解码、最近邻采样、灰度/透明度/圆角覆盖率）
- [x] **Quad 圆角、边框、虚线与变换**：移植 WGSL Quad SDF 抗锯齿（圆角半径按象限选取、边框环/椭圆内边、直边/圆角虚线周长参数化、content_mask、2D 变换矩阵逆映射、半透明背景与五种混合模式）
- [x] **下划线与精灵补齐**：像素模式支持 SDF 波浪下划线与下划线颜色 alpha；单色/亚像素/多色精灵接入 content_mask、2D 变换逆映射，并正确混合文字颜色 alpha
- [x] **自定义字体**：`add_fonts` 用 ttf-parser 读取真实家族名/权重/斜体元数据，按 `Font.family` 就近匹配并走 ab_glyph 轮廓栅格化；缺字或未命中时回落系统等宽字体
- [x] **字符层 Quad 修正**：Text/Hybrid 模式背景填充遵守 content_mask，并按背景 alpha 与格底色混合（空白格同步前景色）
- [x] **渐变/图案背景与连续圆角**：移植 WGSL 采样实现线性/径向/锥形渐变（sRGB/Oklab，多 stop）、棋盘格与斜纹；Quad 路径圆角支持 `continuous_corners` 超椭圆近似；Paths 支持渐变颜色；Text/Hybrid 按格中心采样背景（8-bit 量化参数来自公开 serde 契约）
- [x] **字符层基线还原**：记录字形 raster bounds origin，从 Scene 精灵 bounds 还原笔位/基线后再按行聚类，修复 List/Table 等富文本的行内字符撕裂
- [x] **Text 模式边框字符化**：字符层用 box-drawing 字符近似 Quad 边框（实线/虚线、content_mask 裁剪、alpha 混合、掩码拆分片段按整框几何判断角落），Hybrid/Pixel 仍走图形层像素边框
- [x] **Text 模式阴影采样**：字符层复用像素光栅化器的阴影 SDF/高斯模糊公式，在格中心采样覆盖率并混入格底色，支持外/内阴影、圆角与 content_mask 裁剪；Hybrid/Pixel 保留像素阴影

## 运行

```bash
cargo run -p rgpui-tui --example hello      # 最小 hello world 帧
cargo run -p rgpui-tui --example showcase   # 综合演示：交互 + 动画 + 图形/文本（推荐 Hybrid）
cargo run -p rgpui-tui --example pulse      # 小区域周期变色，观察增量传输
cargo run -p rgpui-tui --example input      # 输入验收：真实输入框 + 粘贴 + 焦点 + 光标
cargo run -p rgpui-tui --example todo       # 复刻 ratatui todo-list：列表选择 + 状态切换 + 详情
cargo run -p rgpui-tui --example table      # 复刻 ratatui table：行列选择 + 滚动 + 配色
cargo run -p rgpui-tui --example charts     # 复刻 ratatui chart：动画折线 + 柱状 + 散点
cargo run -p rgpui-tui --example native_chart # 原生 rgpui charts（paint_path）在 Pixel/Hybrid 显影
cargo run -p rgpui-tui --example components # rgpui 内建 List / DataTable 在 TUI 上的兼容性
cargo run -p rgpui-tui --example text_style  # 粗体/斜体/下划线在 Text 模式的 SGR 表达
cargo run -p rgpui-tui --example effects    # 阴影（外/模糊/内）与 emoji 彩色精灵演示
```

## GUI / TUI 后端切换

`Application::with_platform(Rc<dyn Platform>)` 是 rgpui 核心提供的统一后端注入点。
`rgpui-platform` 通过可选 feature `tui` / `tui-text` 暴露 `tui_application()` / `tui_platform()`，默认构建不引入终端依赖；
`rgpui-platform` 的 `examples/platform_switch.rs` 演示同一份 `run(|cx| ...)` 业务代码，通过环境变量手动选择后端：

```bash
RGPUI_BACKEND=tui cargo run -p rgpui-platform --features tui --example platform_switch # 终端窗口
RGPUI_BACKEND=gui cargo run -p rgpui-platform --features tui --example platform_switch # 桌面窗口
```

两种后端都返回 `rgpui::Application`，`Render` 实现与 `open_window` 代码完全一致；
唯一的平台差异是注入哪个 `Platform` 实现。TUI 是运行时输出模式而非 OS 平台，因此不按 `target_os` 自动替换默认 GUI 平台。

## 输出模式

默认自动探测，可用环境变量强制：

```bash
RGPUI_TUI_MODE=kitty  cargo run -p rgpui-tui --example hello  # KGP 原始 RGBA 像素（视觉≈GUI）
RGPUI_TUI_MODE=hybrid cargo run -p rgpui-tui --example hello  # 图形像素层 + 真字符文本层同屏叠加（推荐）
RGPUI_TUI_MODE=iterm2 cargo run -p rgpui-tui --example hello  # iTerm2 OSC 1337 内联 PNG（旧版 iTerm2 像素降级）
RGPUI_TUI_MODE=sixel-hybrid cargo run -p rgpui-tui --example hello # Sixel Hybrid（真字符正文 + 仅图片区域 Sixel，推荐 Sixel 终端）
RGPUI_TUI_MODE=sixel cargo run -p rgpui-tui --example hello   # 整屏 Sixel DCS 像素帧（mlterm/foot/Contour 等）
RGPUI_TUI_MODE=text   cargo run -p rgpui-tui --example hello  # 纯真字符（可选中/复制，无图形层）
RGPUI_TUI_MODE=ansi   cargo run -p rgpui-tui --example hello  # ANSI 真彩色半块字符（显式启用，文字较粗）
RGPUI_TUI_CELL=10x20 cargo run -p rgpui-tui --example hello   # 显式指定字符格物理像素（ioctl 拿不到时）
RGPUI_TUI_FONT=/path/to/font.ttf cargo run -p rgpui-tui --example hello  # 指定 TTF 字体
RGPUI_TUI_SUBPIXEL=1   cargo run -p rgpui-tui --example hello  # LCD 亚像素渲染（RGB 条纹，默认灰度）
RGPUI_TUI_SUBPIXEL=bgr cargo run -p rgpui-tui --example hello  # BGR 条纹显示器（交换 R/B 子像素）
RGPUI_TUI_DEBUG=1 cargo run -p rgpui-tui --example hello      # 打印能力探测原始应答、字体来源、帧 diff 等诊断信息
RGPUI_TUI_PROBE=0 cargo run -p rgpui-tui --example hello      # 关闭启动期 stdio 能力主动探测（退回环境变量推断）
RGPUI_TUI_PROFILE=1 cargo run -p rgpui-tui --example hello    # 在 stderr 打印每帧 draw 耗时与图元数量
RGPUI_TUI_MOUSE_DEBUG=1 cargo run -p rgpui-tui --example hello # 打印鼠标事件类型与字符格坐标
RGPUI_TUI_CJK_FONT=/path/to/cjk.ttf cargo run -p rgpui-tui --example hello  # 像素模式中文回退字体
RGPUI_TUI_ALTERNATE=1 cargo run -p rgpui-tui --example showcase  # 显式进入备用屏（默认主屏，保留回滚与选中）
RGPUI_TUI_AUTO_QUIT_MS=2000 cargo run -p rgpui-tui --example showcase  # 2 秒后自动退出（自动化验收）
RGPUI_TUI_MODE=kitty cargo run -p rgpui-tui --example pulse   # 小区域周期变色，观察增量传输
RGPUI_TUI_MODE=hybrid cargo run -p rgpui-tui --example showcase # 综合演示，推荐 Hybrid
```

程序内可调用 `rgpui_tui::detected_render_mode()` 查询实际模式。`RGPUI_TUI_MODE` 支持 `kitty` / `hybrid` / `iterm2` / `sixel-hybrid` / `sixel` / `text` / `ansi`（另有别名 `kgp` / `pixel` / `iterm` / `osc1337` / `six` / `chars` / `halfblock`）。探测规则：显式值优先；非 tmux/screen 且 stdin/stdout 都是 TTY 时先主动查询 stdio（`capabilities.rs`：Kitty graphics + DA1 + `CSI 16 t` + DSR，150ms 超时，`RGPUI_TUI_PROBE=0` 可关闭），命中 KGP 选 Hybrid、命中 Sixel 选 SixelHybrid（真字符正文 + 仅图片区域 Sixel，编辑流畅）；`TMUX` / `STY` 强制走 Text；`TERM_PROGRAM=iTerm.app` 或 `ITERM_SESSION_ID` 命中 iTerm2 时，`TERM_PROGRAM_VERSION >= 3.6.9` 走 KGP，其余走 OSC 1337；其他终端按 `TERM` / `TERM_PROGRAM` / `KITTY_WINDOW_ID` / `WEZTERM_PANE` / `GHOSTTY_RESOURCES_DIR` / `KONSOLE_VERSION` 判定 Kitty；`TERM` 含 `sixel`、`TERM_PROGRAM` 为 `mlterm` / `foot` / `contour` / `ctx` 或 `SIXEL` / `MLTERM_VERSION` 存在时走 Sixel；其余一律 Text。主动探测只在非 tmux/screen 且 stdin/stdout 都是 TTY 时执行，总超时 150ms；设备以 `CSI 16 t` 应答的字符格像素尺寸为准，避免 `TIOCGWINSZ` 多数终端不填像素字段而退回 10×20 保守值。设置 `RGPUI_TUI_PROFILE=1` 可在 stderr 打印每帧 `draw` 耗时与图元数量，用于诊断输入卡顿；设置 `RGPUI_TUI_DEBUG=1` 可打印启动期终端能力探测的原始应答与结果，用于诊断为何未命中 Sixel/KGP；设置 `RGPUI_TUI_MOUSE_DEBUG=1` 可打印收到的鼠标事件类型与字符格坐标，用于诊断拖动交互。

**Hybrid 为什么是关键形态**：KGP 模式下文字是图片，不能选中复制；Text 模式文字是真字符，却没有图形细节。Hybrid 把 Scene 拆成两层——能反查成字符的字形从像素帧里跳过，交给终端字符层；Quad/下划线/图片等继续走 KGP 像素层，以 `z=-1` 放在文字下方，文字格背景用 `Color::Reset` 让图形透出。实测同一帧里同时出现 `z=-1` 的 KGP APC 序列与真实的 `Hello from rgpui-tui` 字符（绿色前景 + Reset 背景），零半块字符。`SixelHybrid` 是同一思路的 Sixel 版本：正文/菜单/状态栏全走真字符（编辑流畅、光标与鼠标命中准确），仅把位图精灵覆盖的字符格矩形裁剪成紧凑 RGBA 后用 Sixel 输出；静止图片按像素 diff 跳过重编码，编辑文字时也不会重画全屏图形层。

**iTerm2 为什么需要单独一路**：OSC 1337 是 iTerm2 的私有内联图像协议，覆盖 KGP 出现之前的版本；它把 PNG 的 base64 直接写在 `ESC ] 1337 ; File=… BEL` 里，`width`/`height` 用字符格数，`preserveAspectRatio=0` 保证物理像素帧精确铺满。它与 KGP 共用 RGBA 光栅化结果，只是消费端改成 `png` 编码。代价是没有 z-order / 虚拟图像复用，所以只做帧级去重：静止帧零输出，变化帧整屏重画。

**Sixel 为什么是最后一块拼图**：它不是终端图形协议的新贵，却是 mlterm、foot、Contour 等一批终端最可靠的像素通道。这里用 `icy_sixel` 做 Wu 量化 + Floyd–Steinberg 抖动，把同一张 RGBA 帧压成 ≤256 色调色板后编码为 `ESC P … ESC \`；不再自己维护调色板代码。与 iTerm2 一样只做帧级去重——Sixel 没有 z-order 和图片复用，脏矩形 overlay 无从谈起。

**网格对齐布局**：Text/Hybrid/SixelHybrid 模式下 `TuiTextSystem` 把字符 advance 锁成 `cell_w` 的整数倍（ASCII/西文 1 格、CJK/emoji 2 格、combining mark 0 格），字形物理坐标天然就是格子坐标，`text_grid` 的列号直接 `x / cell_w` 精确得出——不再从像素反推网格，也没有字距抖动与 1 格近似误差。像素模式（Kitty/iTerm2/Sixel）保持真实字体 advance，不受影响。

**中文回退字体**：系统等宽字体不含 CJK 时，像素模式（Kitty / iTerm2 / Sixel / SixelHybrid / Ansi）会自动加载系统 CJK 字体（Windows 微软雅黑/黑体、macOS 苹方/冬青黑、Linux Noto Sans CJK/文泉驿）并按 `GlyphId` 记录回退映射，避免中文显示成方框；可用 `RGPUI_TUI_CJK_FONT` 指定自定义 TTF/TTC 路径。Text/Hybrid/SixelHybrid 的真字符层仍由终端字体渲染中文。

**设计要点**：逻辑坐标系就是物理像素（`cell_w × cell_h`），字号不再二次缩放；`text_xl()`=20px 在 20px cell 里正好一行，应用代码无需为终端特判。平台打开窗口时会把调用方传入的 `WindowParams.bounds` 覆盖为终端实际像素尺寸——沿用默认的 1024×768 会让布局溢出帧缓冲，正是此前「标题巨大、卡片裁切」的根因。Ansi 模式也共用这套物理像素坐标系，只在输出时把每格压成上下两个采样点。

**增量传输与虚拟图像缓存**：首帧/尺寸变化传全量底图；后续帧把屏幕切成固定 cell 对齐的 tile 网格（默认 4×2 格/块），逐 tile diff，只把变化 tile 以 `a=t` 重传到稳定 image ID（`2 + tile_index`），再 `a=p` 放回原 cell 位置（同 z 时 tile ID 大者盖在底图上）。tile ID 固定映射让终端侧形成真正的虚拟图像缓存：同一区域反复变化只刷新对应 ID，不存在 slot 分配/复用与包围盒膨胀问题；变化 tile 超过总数一半（或超 2048 上限）才退回全量。完全静止的帧零输出。`pulse` 示例：全量帧约 3.8MB（938 个 KGP 分块），后续局部变化只传对应 tile。

**亚像素渲染**：默认灰度（兼容性优先）。`RGPUI_TUI_SUBPIXEL=1` 时窗口声明支持 subpixel，Scene 生成 `SubpixelSprite`；TTF 按 3× 水平分辨率栅格化，每 3 列合成 R/G/B 覆盖率，atlas 按 `AtlasTextureKind::Subpixel` 存三通道，光栅化器对三个颜色通道分别混合——相邻子像素独立调亮，等效 3 倍水平采样密度。亚像素定位用 `subpixel_variant.x / 4`（与 wgpu/windows 后端一致）。`RGPUI_TUI_SUBPIXEL=rgb`（或 `1`）用 RGB 条纹顺序，`bgr`（或 `bgrx`）交换首尾通道适配 BGR 条纹显示器；`0` / `false` / `off` 显式关闭。Hybrid/Text 的真字符层同时收集灰度与亚像素精灵，开启后文字仍可选中。注意：终端对物理子像素条纹的呈现取决于具体终端/显示器，亚像素模式不保证在所有环境更清晰，故默认关闭。

**ratatui 应用复刻**：`todo` / `table` / `charts` / `components` 四个示例以 ratatui 的同名应用为蓝本，用来暴露真实应用场景下的缺口与 bug；复刻结论与能力边界见 [REPLICATION.md](REPLICATION.md)。其中 `charts` 用背景色块手绘以覆盖 Text 等全部模式；原生 `rgpui::components::charts` 经 `paint_path` 落到 `PrimitiveBatch::Paths`，已由 CPU 路径光栅化支持并附 `native_chart` 示例（Text 模式无图形层，Pixel/Hybrid 可见）。

**示例 `showcase`**：一屏里同时放输出模式徽标、四张可选卡片、动画进度条和操作提示。方向键 / `h j k l` 切换选中卡片，`Enter` 确认，`q` / `Esc` 退出；鼠标左键点击选中、滚轮切换、悬停高亮。它走完整 rgpui 事件通路（`KeyDownEvent` / `MouseDownEvent` / `MouseMoveEvent` / `ScrollWheelEvent` → `PlatformInput` → `InteractiveElement`），可用来验收 TUI 后端的交互链路；Hybrid 模式下标题与状态栏是真字符，背景色块走 KGP 图形层。

**终端输入模式**：应用启动时自动开启 raw mode + 鼠标捕获 + bracketed paste，退出时按相反顺序还原（RAII 守卫，panic 也不残留）。没有 raw mode，crossterm 读不到按键明细和鼠标事件——旧版的 `q` 退出在非 TTY 管道里其实收不到。修饰键（ctrl/alt/shift/super）从按键与鼠标事件透传到 `Keystroke.modifiers` 与 `Modifiers`；由于 crossterm 没有独立修饰键事件，平台把键盘/鼠标事件携带的 `modifiers` 与上次状态比较，变化时同步窗口 `modifiers()` 并派发 `PlatformInput::ModifiersChanged`（触发 `on_modifiers_changed` 监听器）；滚轮映射为 `ScrollDelta::Lines(±3)`，方向遵循 rgpui 约定（向下为正）。bracketed paste 收到的文本会写入平台剪贴板并合成 `ctrl-v`，触发 rgpui 输入框的 Paste action，多行粘贴不会被拆成逐字符按键。终端行列变化会同步布局、帧缓冲与 display 尺寸，不会因窗口 resize 被裁掉。Ctrl+C 会先分发给应用再触发平台退出兜底（并通知应用级退出回调），避免强杀后终端残留 raw mode；`EnableFocusChange` 让 `FocusGained` / `FocusLost` 真的到达并驱动窗口 active 状态与回调。剪贴板写入同时走 OSC 52，进程外程序也能粘贴；读取方向只认 bracketed paste 回填的进程内缓存。macOS 的查找粘贴板（Find Pasteboard）在终端里没有对应物，`read_from_find_pasteboard` / `write_to_find_pasteboard` 按 iOS / Android 宿主机桩的口径返回 `None` / 空操作（不写 OSC 52）。鼠标点击按「同键、同格附近、500ms 内」派生双击/三击计数，并在对应释放事件上带回按下时算出的计数（rgpui 的 `ClickEvent::click_count()` 读取 `MouseUp`），`mouse_position()` / `modifiers()` / `is_hovered()` 返回真实最近状态。非 TTY 环境（重定向输出）会静默跳过 raw mode，画面照常输出。默认留在主屏以保留回滚与文本选中；`RGPUI_TUI_ALTERNATE=1` 可显式进入备用屏，panic hook 保证异常路径也恢复 raw mode / 鼠标 / 粘贴 / 焦点 / 光标。窗口打开时若 `WindowOptions` 指定了标题，平台会立即向终端写入 OSC 0 标题序列，`PlatformWindow::get_title()` 返回最近一次设置的标题。

**已知限制**：字符格尺寸优先取主动探测的 `CSI 16 t` 应答，探测不到时 KGP 的 `get_window_size()` 靠 `TIOCGWINSZ` 的 xpixel/ypixel 字段（多数终端不填），故仍默认走 10×20 保守值，建议用 `RGPUI_TUI_CELL` 精确指定；OSC 1337 与 Sixel 都没有 z-order，无法做 KGP 那种脏矩形 overlay，只能整屏重画。Windows Terminal 1.22+ 的 Sixel 由 stdio 主动探测命中并自动选 `SixelHybrid`，`RGPUI_TUI_MODE=sixel` 可强制整屏 Sixel。Ansi 半块每格只有两个采样点，细笔画会明显变粗，只作为显式降级手段。Text 模式的网格对齐依赖 `RGPUI_TUI_CELL` 准确（默认 10×20）；字符宽度按 Unicode 字素簇 + `unicode-width` 判定，组合重音、ZWJ emoji、区域指示符旗标都按终端 wcwidth 语义占格，极新码点仍可能受终端自身 Unicode 版本影响。5×7 点阵 fallback 不支持亚像素，即便开启也走灰度。终端没有原生鼠标指针：`set_cursor_style` 只能近似映射为 DECSCUSR 文本光标形状，而 rgpui 输入框自己绘制闪烁光标，因此渲染线程保持终端光标隐藏以免双光标。终端只有一块屏幕，多窗口无法同屏呈现，平台维持单活动窗口语义；没有窗口关闭按钮，`on_close` / `on_should_close` 无触发源。`Scene` 的 Surfaces 尚未光栅化（平台 GPU 纹理句柄无法在每个终端便携解码）；Quad 与 Paths 已支持纯色、线性/径向/锥形渐变、棋盘格与斜纹背景，采样公式照 WGSL 实现（非纯色背景参数经 serde 十六进制契约取得，颜色有 8-bit 量化；锥形渐变的起始角度上游 shader 未消费，这里保持一致）；Quad 的 `continuous_corners` 以指数 5 超椭圆近似（上游 GPU shader 目前尚未消费该字段），虚线边框已按 WGSL 算法支持，blend_mode 由 CPU 光栅化器按字段语义支持（Normal/Multiply/Screen/Overlay/SoftLight/Difference）；上游在 draw 前调用 `Scene::advance_animations`，精灵动画状态随帧进入 CPU 光栅化器（变换/alpha 支持），无需单独播放动画表，Shadows 支持外阴影/内阴影与模糊；Text 模式不绘制图形层，字符层背景（含渐变）按格中心采样、字形按 raster origin 还原基线后落格，无像素精度（非整格行高/窄列换行按字符格取整），Quad 边框用 box-drawing 字符近似表达（圆角/变换/blend_mode 按轴对齐边框降级、虚线用虚线连接符近似），Text 模式阴影按格中心采样覆盖率混入格底色（无像素级模糊精度、格状近似），波浪下划线只在 Pixel/Hybrid 像素层生效，Text 模式的下划线以 SGR 4 直线表达；`Window::paint_emoji` 等产生的彩色字形精灵（`AtlasKey::Glyph` 的 PolychromeSprite）在 Text/Hybrid 字符层通过 glyph 反查输出对应字符到格（仅表达字符本身，彩色/透明度/灰度由终端字体决定），图片类 Polychrome 精灵（`AtlasKey::Image`）在 Text 模式没有图形层仍不可见。字体注册（`add_fonts`）按真实 family 名与权重/斜体元数据匹配注册 TTF 并栅格化轮廓，但未命中家族/粗斜体专用面时回落系统等宽字体，不合成伪粗斜体；Text/Hybrid 字符层仍额外用 SGR 1/3 让终端字形表达粗斜体；OSC 52 读取查询与 IME 未实现；终端无法直接查询 Caps Lock 状态，`ModifiersChanged.capslock` 保持默认值。实现清单完成情况见 [`CHANGELOG.md`](../../CHANGELOG.md) `[Unreleased]` 段。
