# rgpui-tui 设计：把终端当帧缓冲用

## 一、为什么不是「ratatui 式的字符后端」

最初的想法是复刻 ratatui：`Scene → Buffer<Cell>`，逐格 diff 输出 ANSI。这条路可行，但有一个根本瓶颈——

rgpui 的文本在 `paint_glyph` 时就把 `char → GlyphId → 位图 → AtlasTile` 降格了，`Scene` 里**没有字符语义**。要做字符输出，得写 `GlyphId → char` 反查或旁路通道，还要重新量化连续坐标到字符格，中文/emoji 的单元格宽度、亚像素、渐变、圆角全部丢失。这是拿 rgpui 的短板去比 ratatui 的长板。

**换个思路**：现代终端已经是 GPU 加速的帧缓冲。

## 二、前沿判断：终端图形协议已经成熟（2026）

| 协议 | 传输 | 能力 | 终端支持 |
|---|---|---|---|
| Kitty graphics | base64/共享内存传 RGBA/PNG/直接像素 | z-order、动画、虚拟图像复用、Unicode 占位符、像素级定位 | Kitty、WezTerm、Ghostty、Konsole 23.04+、foot、iTerm2 3.6.9+、Warp |
| iTerm2 inline images | OSC 1337 + base64 PNG | 单图显示，无 z-order/复用 | iTerm2、WezTerm |
| Sixel | 6 像素带 + 颜色量化 | 索引色、无透明通道 | WezTerm、mlterm、部分 Konsole |

关键事实：
- 已有实测 256×192 RGBA @ 24 FPS 跑在终端里（Kitty 协议）。
- `kitty-graphics-protocol` crate（2026-02）完整实现协议，类型安全 builder，RGB/RGBA/PNG、分块、动画。
- `ratatui-image` 12.x（月下载 38 万）已经解决三协议统一、终端能力探测、字体像素尺寸查询、halfblock 降级。
- Kitty 协议允许「传一次图像、多次放置」——极适合 rgpui 的 `AtlasTile` 缓存模型。

## 三、新架构：一套 Scene，六种终端输出模式

```
                    ┌──────────────────────────────┐
                    │  rgpui 应用（零改动）         │
                    │  Element → 布局 → Scene       │
                    └──────────────┬───────────────┘
                                   │ PlatformWindow::draw(&Scene)
              ┌────────────────────┼───────────────────┐
              ▼                    ▼                   ▼
     ┌────────────────┐  ┌──────────────────┐  ┌────────────────┐
     │ Pixel 模式      │  │ Hybrid 模式       │  │ Text 模式       │
     │ (激进/前沿)     │  │ (推荐默认)        │  │ (兼容/兜底)     │
     ├────────────────┤  ├──────────────────┤  ├────────────────┤
     │ Scene → RGBA    │  │ 文本→Cell 网格    │  │ Scene→Buffer   │
     │ → KGP/iTerm2/   │  │ 图形区→像素协议   │  │ →ANSI (ratatui)│
     │   Sixel 推送    │  │ (同屏叠加)        │  │                │
     ├────────────────┤  ├──────────────────┤  ├────────────────┤
     │ 视觉≈GUI       │  │ 视觉最佳          │  │ 全终端兼容      │
     │ 无字符语义问题  │  │ 文本仍可选可搜索  │  │ 文本语义需反查  │
     └────────────────┘  └──────────────────┘  └────────────────┘
```

### 模式 1：Pixel（纯像素）
把 `Scene` 光栅化成整屏 RGBA 帧，通过图形协议推送。这是最激进也最忠实的模式——圆角、渐变、阴影、亚像素文本全部保留，因为 GUI 后端本来就把这些画成了位图。需要解决的问题：
- **RGBA 帧来源**：复用 `PlatformHeadlessRenderer::render_scene_to_image`（test-support 门控），或引入 `rgpui-wgpu` 在无窗口模式下的离屏渲染。POC 阶段先用更轻的"CPU 光栅化器"：只画 `Quad` 和 `MonochromeSprite` 的位图，满足 hello world。
- **字体像素尺寸查询**：通过终端控制序列问终端要 cell 的像素宽高（`ratatui-image` 的 Picker 已解决），把 `Pixels` 映射到真实像素。
- **脏矩形**：只重传变化的区域，而不是整屏。KGP 的虚拟图像 + 多次放置天然支持。

### 模式 2：Hybrid（推荐默认）
文字走 Cell 网格（可选中、可复制、可被 tmux 回滚），图形/图片/图表区走像素协议叠加。这是"鱼与熊掌兼得"的形态，也是 rgpui 相对 ratatui 的差异化——ratatui 做不到同屏混排高保真图形。

### 模式 3：Text（兜底）
纯 ANSI 字符输出，面向不支持图形协议的终端（windows terminal、VS Code 内置终端、tmux 嵌套等）。文本语义问题通过 `GlyphId → char` 反查或旁路通道解决。

## 四、POC 范围（已全部完成）

骨架 + Pixel 模式最小闭环：
1. [x] `TuiPlatform` / `TuiWindow` / `TuiDispatcher` / `TuiTextSystem` / `TuiAtlas`：`Platform` 契约的最小实现。
2. [x] `Scene → RGBA` 的 CPU 光栅化器：`Quad` 背景色 + `Underline` + `MonochromeSprite` 字形位图（alpha 混合）。
3. [x] Kitty 协议推送：`kitty-graphics-protocol` 0.1.3，固定 `image_id`/`placement_id` 覆盖更新；不支持时降级 ANSI 半块字符。
4. [x] crossterm 事件循环 + resize + 按键/鼠标 → `PlatformInput`；resize 后帧尺寸同步。

### 实测验证（2026-11-28）

| 模式 | 证据 |
|---|---|
| Ansi | `RGPUI_TUI_MODE=ansi` 捕获到 3600 个 `▀` + 258 个 ANSI 序列；前景色含标题绿 `126,231,135` 与副标题灰 `139,148,158`，背景 `16,18,24`，零 stderr 错误 |
| Kitty | `RGPUI_TUI_MODE=kitty` 捕获到 10 个 APC 帧（单帧 3072 字节 base64 分 10 块），控制头 `a=T,f=32,s=120,v=60,i=1,p=1,q=2,c=120,r=30,z=0,C=1,m=1`；解码 payload 首像素精确为 `[16,18,24,255]` |

注：`a=T` + 固定 `p=1` 是该实现的关键——KGP 规定重复传输同一 ID 替换图像数据、相同 placement 被更新，因此每帧覆盖既不闪烁也不累积 placement。

### 第二阶段：物理像素 1:1 + 真实字体（已完成，2026-11-28）

KGP 的 `get_window_size()` 在 Windows 直接返回 Err，`query_window_size()` 会阻塞读 stdin 且靠 `stty` 子进程——都不适合主循环。最终方案：

- `TerminalMetrics` 三级探测：`RGPUI_TUI_CELL=WxH` 显式值 > Unix `TIOCGWINSZ`（非阻塞，像素字段合理才采信）> 保守默认 10×20。ANSI 模式当时固定 1×2（第十二阶段已改为共用物理像素坐标）。
- 逻辑坐标系 = 物理像素：帧缓冲 `cols×cell_w × rows×cell_h`，KGP 的 `s/v` 是物理尺寸、`c/r` 是字符格，终端 1:1 呈现。
- **关键洞察**：单纯提高 framebuffer 分辨率不会改善观感——瓶颈在字形源分辨率。5×7 点阵放大到物理像素仍是块。因此引入 `ab_glyph` 栅格化系统 TTF（Consolas / DejaVu Sans Mono / Menlo），点阵仅作 fallback。
- 文本系统在 `layout_line` 里把应用字号乘 `cell_h/2` 放大到物理像素，并把放大后的 `font_size` 回传给 `rasterize_glyph`。应用用 `text_xl()` 时两种模式视觉比例一致，零改动。

实测：ANSI 模式同一帧的前景色种类从点阵字体的 **3 种跃升到 219 种**（TTF 抗锯齿中间色），`font source = system TTF`；KGP 模式 cell=6×12 时控制头 `s=720,v=360,c=120,r=30`，338 个 APC 分块，零 stderr 错误。

### 第三阶段：Text / Hybrid 真字符模式（已完成，2026-11-28）

Pixel 模式的根本痛点是「终端里是图片，文字不可选中」。第三阶段把它解决了一半：

- **字符语义反查链**：`TuiAtlas` 在 `get_or_insert_with` 时从 `AtlasKey::Glyph(params)` 记录 `tile_id → GlyphId`；`TuiTextSystem` 统一记录 `GlyphId → char`（TTF 路径之前只存了 ab_glyph ID，补上 char）。于是 Scene 的 `MonochromeSprite.tile` 能一路反查回原始字符——这正是第一阶段「字符反查做起来麻烦」的那条路，现在因为有了图集侧元数据而变简单了。
- **坐标映射**：最初用「行内众数间隔」从像素坐标反推列号（字形 advance≈7px 小于 cell_w≈10px，直接量化会挤格）。第十阶段改为源头网格对齐——Text/Hybrid 模式的字符 advance 直接锁成 cell_w 整数倍，列号 `x / cell_w` 精确成立，众数推导与冲突顺延一并删除；详见文末。
- **字号缩放修正**：物理像素模式下逻辑坐标已是物理像素，旧的 `font_scale = cell_h/2` 是「逻辑坐标=字符格」时代的遗留，会让字号重复放大。改为 1.0，与 KGP 共用坐标系。
- **输出**：`FrameMsg` 枚举化（Rgba / Chars），Text 渲染线程逐格写真字符 + ANSI 颜色，带脏格 diff 增量。

实测：`RGPUI_TUI_MODE=text` 捕获到真实字符 `Hello from rgpui-tui` 与 `Scene -> RGBA -> terminal framebuffer`，零个半块字符，零 stderr。三种模式互不退化（ANSI 3600 半块 / KGP 938 APC 包 / Text 真字符）。

### 第四阶段：Hybrid 完整形态（已完成，2026-11-28）

第三阶段的 Text 模式与 KGP 像素模式是两条互斥路径。这一阶段把它们合成一层：

- **拆分 Scene**：`rasterize_graphics` 跳过所有能反查成字符的字形 sprite（由 `atlas.glyph_for_tile` 判定），只画 Quad / 下划线 / 非字形精灵；`rasterize_text` 同时生成真字符网格。无法反查成字符的精灵仍留在像素层，避免图标丢失。
- **z-order 合成**：查证 KGP 规范后确认 `z<0` 把图片画在终端文字下方，且只有 `z < INT32_MIN/2` 才会被「非默认背景 cell」遮挡。因此图形层用 `z=-1`，文字层显式 `SetBackgroundColor(Color::Reset)`，让像素从文字背后透出。文字层仍走脏格 diff，只写变化的格子。
- **帧协议**：`FrameMsg::Hybrid` 同时携带 RGBA 图形帧与字符帧；`hybrid_loop` 先清屏（尺寸变化时）再传 KGP，最后写真字符——顺序不能反，否则 `Clear` 会抹掉刚上传的图形。

实测（`RGPUI_TUI_MODE=hybrid`，120×30 字符格 / cell 10×20）：

- KGP 控制头 `a=T,f=32,s=1200,v=600,i=1,p=1,q=2,c=120,r=30,z=-1,C=1,m=1`，首帧 RGBA 首像素 `[16,18,24,255]`。
- 同一输出流里出现真实 `Hello from rgpui-tui`（前景 `126,231,135`，背景 `49` = Reset），零 `▀` 半块字符。
- 四模式互不退化：Kitty 938 APC、ANSI 3600 半块、Text 真字符、Hybrid 双层；零 stderr。

### 第五阶段：脏矩形增量传输（已完成，2026-11-28）

先纠正一个误判：此前把「4 秒输出 3.8MB」当成多帧重传，实际 hello 应用只画了一帧——3.8MB 是**单帧** 1200×600 RGBA 经 3072 字节分块后的 938 个 APC 包。于是新增 `pulse` 示例（小色块每 120ms 变色）制造真实多帧场景。

- **帧 diff**：`diff_frames` 逐像素比较前后帧，返回 `Clean` / `Partial(bbox)` / `Full`；变化超过 1/4 像素直接全量，避免 overlay 过密且底图持续 stale。
- **cell 对齐 overlay**：bbox 对齐到字符格后作为独立 image（`i=2+slot`）用 `a=t` 上传、`a=p` 放置。KGP 规范给出两个关键依据：`X/Y` 只是 cell 内像素偏移，跨 cell 定位靠 `MoveTo` + `C=1`；同 z 时 image ID 大者层级更高，所以 overlay 天然盖住底图（且都在 z=-1，仍在终端文字下方）。
- **slot 复用**：同区域再变化就按原 slot 尺寸重传当前像素（KGP 同 ID 重传会删除旧 placement，因此每次都要重新 place）；新区域分配新 slot，上限 16，超出退回全量。全量帧清掉所有 slot；静止帧零输出。增量失败自动全量兜底。
- **顺手修**：`text_grid` 行内列号碰撞时顺延一列，避免字距抖动导致字符丢失（此前 `demo` 会变成 `deo`）。

实测（`pulse`，kitty + hybrid）：首帧 `full`，后续 `partial`；局部帧控制头 `a=t,f=32,s=10,v=20,i=2,q=2,m=0` + `a=p,i=2,p=2,q=2,c=1,r=1,z=-1,C=1`，解码出红/绿像素各 72 个。ANSI 模式也加了帧级去重。四模式回归正常，Hybrid 真字符 `dirty rect demo` 完整。

### 第六阶段：iTerm2 inline images 降级（已完成，2026-11-29）

iTerm2 是 KGP 生态里的重要一环，但 3.6.9 之前只认自己的 OSC 1337。查证官方协议后确认：`ESC ] 1337 ; File=inline=1;width=N;height=M;preserveAspectRatio=0:base64 ^G` 可以直接把 PNG 内联显示，`width`/`height` 用字符格数，BEL 结尾。于是新增 `RenderMode::Iterm2`：

- **一条光栅化链，两种编码**：与 Kitty 共用 `FrameMsg::Rgba` 和 CPU 光栅化器，只是把 RGBA 交给 `png` crate 编码，再用 base64 塞进 OSC 1337；KGP 路径继续走 APC + 原始 RGBA 分块。
- **自动选择**：`TERM_PROGRAM=iTerm.app` / `ITERM_SESSION_ID` 命中 iTerm2；`TERM_PROGRAM_VERSION >= 3.6.9` 走 KGP，否则走 OSC 1337。显式 `RGPUI_TUI_MODE=iterm2` 可强制。版本号缺失按旧版处理，宁可走保守通道也不向未知终端喷 APC。
- **取舍坦诚**：OSC 1337 没有 z-order、虚拟图像复用和脏矩形叠加能力，因此这一路只做帧级去重（静止帧零输出，变化帧移动光标后重画整屏 PNG），不伪装成 KGP 增量。

### 第七阶段：Sixel 像素降级（已完成，2026-11-29）

KGP / OSC 1337 覆盖现代终端，但 mlterm、foot、Contour 等仍以 Sixel 为最可靠的像素通道。这一阶段把最后一条主流图形协议补齐：

- **不重复造轮子**：引入 `icy_sixel` 0.7，用 Wu 量化 + Floyd–Steinberg 抖动把 RGBA 压到 ≤256 色，输出带 DCS/ST 的完整 Sixel 字符串。与 KGP/iTerm2 共用同一张 RGBA 帧，只是第三个消费端。
- **探测保守**：显式 `RGPUI_TUI_MODE=sixel|six` 优先；`TERM` 含 `sixel`、`TERM_PROGRAM` 为 mlterm/foot/contour/ctx、`SIXEL` 或 `MLTERM_VERSION` 存在时自动选择。KGP 终端在上面已优先返回，不会被 Sixel 抢走；Windows Terminal 版本无法可靠探测，仍默认 Ansi。
- **诚实取舍**：Sixel 没有 z-order / 虚拟图像复用 / 脏矩形叠加，所以与 iTerm2 一样只做帧级去重，变化帧整屏重画。

### 第八阶段：虚拟图像 tile 缓存（已完成，2026-11-29）

第五阶段的单 bbox overlay 有个结构性缺陷：两处相距很远的小变化会把脏矩形撑成几乎整屏，反而退化成全量重传。这一阶段把它换成固定 cell 对齐的 tile 网格：

- **tile 网格**：默认每块 4×2 字符格，`TileGrid` 按帧像素尺寸和 cell 尺寸算出 `cols×rows`，边缘 tile 裁剪到帧内。首帧/尺寸变化传一张全量底图（ID=1），之后逐 tile diff。
- **稳定 ID 映射**：`image_id = 2 + tile_index`。变化 tile 用 `a=t` 重传像素到自己的 ID，再 `a=p` 放回固定 cell 位置。KGP 同 ID 重传会清除旧 placement，所以每次都重新 place；tile ID 不再动态分配/复用，而是与网格位置一一绑定，终端侧真正缓存住这些虚拟图像。
- **退化保护**：变化 tile 超过总数一半或超过 2048 个上限时退回全量底图；resize / 首次渲染强制全量并删掉已缓存的 tile。只删除 `live_tiles` 里实际用过的 ID，不盲删整个 ID 段。
- **实测**：`diff_tiles` 单测验证左右角落两处独立变化只报 2 个 tile（旧 bbox 会横跨整帧）；静止帧零输出；`pulse`/`hello` 的全量帧与增量帧字节流均正常。

### 第九阶段：LCD 亚像素字体渲染（已完成，2026-11-29）

灰度抗锯齿把水平/垂直分辨率都限制在 1 物理像素。LCD 亚像素渲染利用屏幕 RGB 条纹，让水平方向的有效采样密度提升 3 倍。这一阶段把整条链路打通：

- **开关与定位**：`RGPUI_TUI_SUBPIXEL` 取 `1` / `rgb` / `bgr` 时 `TuiTextSystem` 的 `recommended_rendering_mode` 返回 `Subpixel`，窗口 `is_subpixel_rendering_supported` 返回 true，于是 rgpui core 生成 `SubpixelSprite` 而非 `MonochromeSprite`。字形原点按 `subpixel_variant.x / SUBPIXEL_VARIANTS_X`（=4）偏移，与 wgpu/windows 后端一致。`0` / `false` / `off` 显式关闭。
- **3× 超采样**：ab_glyph 只给灰度 coverage，没有内置 subpixel。这里把水平 scale 设为 3 倍、垂直不变，栅格化成 3W×H 灰度图，每 3 列合成一个像素的 R/G/B 覆盖率（W×H×3）。`bgr` / `bgrx` 交换首尾通道，适配 BGR 物理条纹的显示器。
- **图集与混合**：`atlas` 按 `key.texture_kind()` 区分——单通道 alpha 展开成白色 RGBA，三通道 coverage 直接存进 RGB（alpha=255）；tile 的 `AtlasTextureId.kind` 也如实记录 `Subpixel`。光栅化器新增 `blend_subpixel`，让 R/G/B 三个通道各自按对应子像素覆盖率做前景/背景插值。
- **真字符层不退化**：`text_grid` 同时收集 `MonochromeSprites` 和 `SubpixelSprites` 并反查字符；`rasterize_graphics` 也跳过两类可反查字形。开启 subpixel 后 Hybrid 仍能输出可选中的真字符。
- **保守默认**：默认灰度，因为终端对物理 RGB 条纹的呈现依赖具体终端/显示器，subpixel 不保证处处更清晰；5×7 fallback 无 subpixel 能力。

### 第十阶段：网格对齐布局（已完成，2026-11-29）

前九阶段的 Text/Hybrid 模式从 Scene 像素坐标**反推**字符格：按 y 聚类成行、按行内 x 间隔众数推导列号、冲突时顺延。这套启发式在 `text_sm≈7px < cell_w≈10px` 下能工作，但天然带 1 格近似误差，CJK/emoji 宽度会丢失。这一阶段把问题在源头解决——**不再反推，让布局一开始就落在网格上**。

- **双轨 advance**：`TuiTextSystem` 新增 `grid_cell: Option<usize>`。Text/Hybrid 模式传 `Some(cell_w)`，`advance_at` 直接返回 `cell_w × char_cells(ch)`，与字体无关；像素模式（Kitty/iTerm2/Sixel/ANSI）传 `None`，保留真实 TTF advance。因为 `advance()`、`typographic_bounds()`、`layout_line()` 都走 `advance_at`，一处改动让布局测量与实际字形坐标同时对齐。
- **wcwidth 简化版**：`char_cells` 把 combining mark 判 0 格（与前一字符叠加，不从独立格输出）、CJK/全角/emoji 判 2 格、其余 1 格。`text_grid` 对 2 格字符额外清空紧邻的下一格，符合终端 `wcwidth=2` 的语义。
- **删掉启发式**：`text_grid` 移除众数分桶、最小间隔、冲突顺延整套逻辑，列号直接 `x / cell_w`，行号仍按 y 聚类（y 方向无 advance 可锁，保留聚类）。代码从约 40 行启发式缩到 12 行确定性映射。
- **实测**：重建终端字符网格，`Hello from rgpui-tui` 从 col 50 起连续 21 字符无缺失，`Scene -> RGBA -> terminal framebuffer` 从 col 41 起连续 40 字符；六模式回归无退化，像素模式字节数不受影响。单测验证网格步进 `[0,10,30]`（A中B）、宽字符判定与像素模式真实字距。

### 第十一阶段：终端交互语义补全（已完成，2026-11-29）

网格对齐解决了"字符画在哪"，这一阶段解决"用户怎么操作"——把终端输入完整桥接到 rgpui 的事件模型。

- **输入模式 RAII**：`TerminalInput::enable()` 开启 raw mode + mouse capture + bracketed paste，`Drop` 时按相反顺序还原并恢复光标。此前从未启用这些模式，真实终端里按键明细、鼠标点击/滚动根本到不了 crossterm（`q` 退出只在行缓冲碰巧生效）。非 TTY 下 enable 失败被静默忽略，重定向输出仍可截帧。
- **鼠标事件全覆盖**：`map_mouse_event` 纯函数把 crossterm 的 `Down`/`Up`/`Drag`/`Moved`/`ScrollUp`/`Down`/`Left`/`Right` 映射到 `MouseDownEvent` / `MouseUpEvent` / `MouseMoveEvent`（`pressed_button` 区分拖拽与悬停）/ `ScrollWheelEvent`（`ScrollDelta::Lines(±3)`，向下为正）。位置按 `cell_w/cell_h` 换算成物理像素，修饰键透传。
- **键盘修饰键**：按键的 ctrl/alt/shift/super 经 `to_modifiers` 填入 `Keystroke.modifiers`；`Repeat` 与 `Press` 都走 `KeyDown`，`is_held` 正确区分。
- **示例验收**：`showcase` 新增滚轮切换与卡片悬停高亮，方向键/点击/滚轮三种输入都能改变状态栏，走完整 `PlatformInput → InteractiveElement` 通路；焦点链仍是 `window.focus()` + `track_focus()` + `on_key_down()`。
- **测试**：新增 3 个映射单测（物理像素坐标、Up/Drag/Move 区分、滚轮方向与修饰键），总数 15；`cargo test --all-targets` 15/15、`cargo clippy --all-targets -- -D warnings` 全绿。非 TTY 三模式实测零 stderr、画面无退化。

### 第十二阶段：真实终端布局修复（已完成，2026-11-29）

真实 Windows Terminal 跑 `showcase` 的截图暴露了两个此前非 TTY 截帧测试看不见的问题：

1. **窗口尺寸错配**：`TuiPlatform::open_window` 把调用方传入的 `WindowParams.bounds` 原样交给 `TuiWindow`，示例里是 `Default::default()`（1024×768），而帧缓冲按 `cols × cell_w / rows × cell_h` 分配（典型 800×480）。布局按 1024×768 排版、帧缓冲只有 800×480，右侧与下侧被裁掉；同时 Ansi 模式把逻辑像素设成 `1×2`，20px 的字被终端放大成十几行色块。修复是两条：`open_window` 用终端实际像素尺寸覆盖 bounds；Ansi 与其它模式统一走物理像素 cell 探测。
2. **默认模式选错**：Windows Terminal / tmux / screen 此前强制降级 Ansi，而 Ansi 每格只有上下两个采样点，文字必然粗大模糊。现在这些场景以及未知终端默认走 `Text`——真字符 + SGR 颜色不需要任何图形协议 passthrough，文字是终端原生字形且可选中。Ansi 只在显式 `RGPUI_TUI_MODE=ansi` 时启用，并把半块采样从单点/纯平均改成「离区域平均色最远的像素」，避免细笔画被抹平。

验证：`RGPUI_TUI_MODE=text` 截帧还原字符网格，标题在第 1 行、四张卡片在 2–4 行、状态栏在第 6 行，无溢出裁切；`RGPUI_TUI_MODE=ansi` 截帧的绿色前景只出现在标题/卡片/状态栏各 1 行，不再放大成十几行。新增 2 个单测（区域采样保细笔画、Ansi 与 Text 共用坐标系），`cargo test --all-targets` 17/17、`cargo clippy --all-targets -- -D warnings` 全绿。

### 第十三阶段：真实运行自验收（已完成，2026-11-29）

把终端控制序列还原成画面逐帧看，而不只看字节数，又抓到两个只在真实运行里暴露的问题：

1. **Quad 背景格子取整错误**：`text_grid` 填充 Quad 时终点按 `x / cell` 向下取整，任何高度小于 `cell_h` 的 Quad 都被整个跳过——12px 进度条在 20px 字符格里完全消失；卡片底行文字也落在没有背景的格子上，选中态的深字深底看不见。抽出 `cell_range()`，终点改 `div_ceil`：终端一格不可再分，Quad 碰到就整格染色。单测覆盖 12px 矮条、`f32::NAN`、越界夹取。
2. **没有系统帧源，动画永远停在首帧**：Windows 靠 `WM_PAINT`、Wayland 靠 frame callback 驱动帧；终端两者都没有。`cx.notify()` 只把窗口 invalidator 标脏，不会主动 `request_frame()`，TUI 主循环里 `pump_frame()` 每秒空转上万次而 `pending_frame` 始终为空——`showcase` 的 tick 在涨、画面却不动。修复是在主循环按 30fps 主动 `schedule_frame()`，由 rgpui 自己的 invalidator 决定是否重绘；终端渲染线程的帧级 diff 保证静止帧零 I/O。实测 2.5 秒进度条从 18px 增长到 36px，行重写 18 次。

自验收同时给 `showcase` 加了 `RGPUI_TUI_AUTO_QUIT_MS` 钩子，在无 TTY 环境里覆盖 `run → quit → TerminalInput::drop` 全流程：退出码 0、stderr 为空，此前截图里的 exit 101 未复现。

测试 18/18、clippy 全绿；Text/Ansi/KGP 画面逐格还原后布局、文字、进度条、状态栏全部正常。

### 第十四阶段：Unicode 字素簇与宽字符网格（已完成，2026-12-03）

第十阶段的 `char_cells` 是手写简化 wcwidth：组合符按码点判 0 格、CJK/emoji 按固定区段判 2 格。ASCII/CJK 混排够用，但拆不开 `é`（e + U+0301 组合重音）、`👩‍💻`（ZWJ）、`🇨🇳`（区域指示符）这类「一个视觉字素 = 多个码点」的情形：按码点反查时组合符会丢进独立格，ZWJ emoji 会裂成几个孤立字符。参考 ratatui 的 `Buffer<Cell>`——一个 `Cell` 存整个 grapheme cluster，`BufferDiff` 显式处理多宽字符尾格——这一阶段把真字符网格升级到字素簇语义。

- **切分与宽度**：新增 `unicode-segmentation` / `unicode-width`。`layout_line` 用 `graphemes(true)` 切分，同一字素的所有码点共享同一个网格原点；网格模式的 advance 按整个字素的 `UnicodeWidthStr::width` 锁格，像素模式仍保留真实 TTF advance。
- **字素单元格**：`CellChar` 从单个 `char` 变成 `ch + trailing`，一格存完整字素，超出的列标记为 continuation。`CharGrid::put_text` 写入前清掉覆盖范围外的旧尾格——窄字符覆盖宽字符、宽字符再覆盖另一个宽字符时都不会留下孤儿空格；跨右边界直接裁剪，不让终端自动换行。
- **统一帧 diff**：`render_char_frame` 合并 Hybrid/Text 两套脏格输出，按字素宽度推进列号，脏游程连续写出；尾格变化时补空格清掉旧背景色，静止帧零 I/O。尺寸变化（包括 cols/rows 互换但格数相同）仍整屏清空。
- **验证**：单测覆盖组合重音、ZWJ emoji、旗标宽度、覆盖/裁剪/孤儿尾格、脏游程列号保持与静止帧零输出；`cargo test --all-targets` 26/26、`cargo clippy --all-targets -- -D warnings` 全绿。

### 第十五阶段：视口与输入语义补强（已完成，2026-12-03）

继续对照 ratatui 的 `inline-resizable` / `user-input` 示例，补齐两个「看起来有、实际断链」的能力：

1. **Resize 全链路**：此前 crossterm `Event::Resize` 只改了窗口 bounds，`FrameSink.pixel_width/height`、`TuiDisplay.bounds` 与 `TuiWindowState.pixel_size` 仍是旧值——布局按新尺寸算、帧缓冲按旧尺寸发，右边和下边被裁掉。现在 `FrameSink` 用 `Cell` 持有尺寸并提供 `resize()`；事件到达后重新探测字符格、同步 display / 窗口 / rgpui 回调并主动请求重绘。纯函数 `terminal_size()` 供窗口创建与 resize 共用。
2. **Bracketed paste**：raw mode 已开启 bracketed paste，但 `Event::Paste` 此前落到 `_ => None`。现在粘贴文本写入平台剪贴板，再合成一次 `ctrl-v` 按键触发 rgpui 输入框的 `Paste` action——rgpui 没有独立的 `PlatformInput::Paste`，输入框本来就通过 `ctrl-v` 读剪贴板。多行粘贴因此不依赖逐字符键事件。

验证：单测覆盖 FrameSink resize、display bounds 跟随、行列换算与 paste 合成键；`cargo test --all-targets` 30/30、`cargo clippy --all-targets -- -D warnings` 全绿。

### 第十六阶段：窗口语义补强（已完成，2026-12-03）

ratatui 的 `minimal` / `panic` 示例把 Ctrl+C 当退出兜底，并保证退出时恢复终端；对齐这套语义时发现后端还有两个死角：

1. **Ctrl+C 兜底**：raw mode 下 Ctrl+C 只是普通 `KeyEvent`，平台没有自动退出路径，应用若没绑定 `q` / `Esc` 就只能强杀进程，终端可能残留 raw mode。现在只在 Press 时先把按键分发给应用、再置平台 quit；Release 不触发，应用仍可自己绑定 `ctrl-c` action。
2. **焦点状态**：`on_active_status_change` 回调此前只存不调用，`TuiWindow::is_active()` 恒为 true。`FocusGained` / `FocusLost` 现在同步窗口 `active`、触发回调并请求重绘，rgpui 侧可以据此暂停/恢复 focus 相关的交互。

验证：单测覆盖 Ctrl+C 只认 Press、焦点事件映射；`cargo test --all-targets` 32/32、`cargo clippy --all-targets -- -D warnings` 全绿。

### 第十七阶段：平台契约审计与断链补齐（已完成，2026-12-03）

对照 rgpui 的 `Platform` / `PlatformWindow` / `PlatformTextSystem` 契约与 ratatui 示例做了一次系统审计，缺口按 P0/P1/P2 三档全部处理完（清单见 `CHANGELOG.md` `[Unreleased]` 段）：

- **断链修复**：`EnableFocusChange` 让焦点事件真正到达；`GlyphId` 按 `(font_id, char)` 稳定映射，阻止图集与反查表逐帧膨胀；iTerm2/Sixel/ANSI 把 `(cols, rows)` 纳入帧级去重键，等像素数 resize 不再残留；`Home/End/PageUp/PageDown/Insert/BackTab` 补齐到 `Keystroke`。
- **终端生命周期**：六路渲染统一 Hide/Show；`set_cursor_style` 映射 DECSCUSR 形状，指针隐藏由鼠标移动复位；备用屏默认关闭以保留回滚与选中，`RGPUI_TUI_ALTERNATE=1` 显式开启，panic hook 先于栈展开恢复终端。
- **能力补全**：OSC 52 剪贴板写入、应用级退出回调、content_mask 裁剪、Text 模式 SGR 4 下划线、字体注册与稳定 ID、负 bearing 字形原点、5×7 小写字母、tile 网格 2048 硬上限、双击/三击与真实鼠标状态查询、OSC 标题。
- **诚实降级**：终端无原生鼠标指针（光标样式只能近似）、无多窗口同屏与窗口关闭事件、OSC 52 读取查询与 IME 未实现、部分 Scene 图元未光栅化——这些写进 README 已知限制，不假装支持。新增 `input` 示例覆盖文本输入/粘贴/焦点链路；注册字体后续已在第二十五阶段接入真实栅格化。

验证：`cargo test --all-targets` 45/45、`cargo clippy --all-targets -- -D warnings` 全绿，`showcase` 与 `input` 均可自动退出验收。

路线图（含第十六阶段之前的全部能力与第十七阶段的契约补强）已完成；遗留降级项见 [`README.md`](README.md)「已知限制」段。

### 第十八阶段：文本样式的 SGR 表达（已完成，2026-12-04）

复刻 ratatui 富文本时发现 `FontWeight::BOLD` / italic 在 Text 模式被丢弃：`layout_line` 此前忽略 `FontRun`、所有字形硬编码 `FontId(1)`，字符层没有样式位可输出。补齐完整链路：

- **run 分段**：`layout_line` 按 `FontRun.len`（UTF-8 字节数）给每个字素匹配 `font_id`。`font_id()` 本就按 `Font` 描述符（含 weight/style）分配 ID，因此不同样式自然落到不同 glyph，无需改上游。runs 为空时回退默认 `FontId(1)`，保持直接调用兼容。
- **样式反查**：新增 `font_id → GlyphStyle` 与 `GlyphId → GlyphStyle` 两张表。SEMIBOLD(600) 及以上算粗体，Italic/Oblique 算斜体。`glyph_for_char` 的缓存键从 `(font_id, char)` 扩为 `(font_id, char, bold, italic)`，避免同字符的粗/常规 ID 串味导致图集污染。
- **字符层输出**：`CellChar` 带 `bold` / `italic` 位，`rasterize_text` 从字形反查填入。字符帧渲染输出 SGR 1（粗体）/ 3（斜体），连续段遇样式变化即断开并写回 `NormalIntensity`(22) / `NoItalic`(23)，帧末统一复位 22/23/24，避免跨帧串味。

能力边界：终端栅格化仍用系统等宽字体，不切换粗/斜字形文件；忠实表达是把样式位交给终端，由它用自己的粗体/斜体字形渲染。终端忽略某属性时按其自身行为降级。验收用 `examples/text_style.rs` 与三个单测（样式反查、run 字节分段、SGR 输出与复位）。

### 第十九阶段：CPU 路径光栅化（已完成，2026-12-15）

复刻复盘的首要能力缺口是 `raster.rs` 忽略 `PrimitiveBatch::Paths`，导致 rgpui 原生 `components::charts` 在像素路径空白。这一阶段把 WGSL 的路径填充算法搬到 CPU：

- **算法移植**：按 `PathTile` 分桶逐像素计算覆盖度——y 单调二次贝塞尔的横向/纵向 winding、`weight` 插值、endpoint 修正与 even-odd/nonzero 规则，完全对齐 `shaders.wgsl` 的 `fs_path_tile`；像素中心采样得到解析抗锯齿。
- **裁剪与混合**：tile 矩形与 `PathPaint.content_mask` 求交，再与帧缓冲边界取交集；覆盖度乘 `Background` 的 alpha 后走既有 `Framebuffer::blend`。纯色路径支持填充与描边（lyon 已把描边展开为闭合轮廓）。
- **验证**：单测覆盖矩形填充与 `content_mask` 裁剪、水平描边显影；打开 `rgpui/charts` feature 新增 `examples/native_chart.rs`，Hybrid 模式解码 KGP 帧确认折线/网格真实着色（292 色、2984 个系列色像素），exit 0、stderr 空；Text 模式仍按预期只输出字符层。

**能力边界**：渐变 `Background` 路径尚未支持（跳过），Surfaces 仍未光栅化；Text 模式不渲染图形层，因此原生图表仅在 Pixel/Hybrid/ANSI 路径可见。

### 第二十阶段：阴影与多色精灵光栅化（已完成，2026-12-15）

`Scene` 的另两类常用图元此前被忽略：`PrimitiveBatch::Shadows` 与 `PrimitiveBatch::PolychromeSprites`（图片、彩色 emoji）。这一阶段在 CPU 光栅化器补齐：

- **阴影**：移植 WGSL 阴影着色器的圆角矩形 SDF、erf 近似与高斯模糊（x 向解析积分、y 向 4 采样），支持外阴影按 `element_bounds` 裁切、内阴影取补、圆角半径按象限选取；`shadow.bounds` 与 `content_mask` 求交后逐像素混合颜色 alpha。
- **多色精灵**：修正 `TuiAtlas` 对 `AtlasTextureKind::Polychrome` 的误处理——此前把所有位图按单通道 alpha 展开为白色，图片与 emoji 的像素全部丢失；现在按 BGRA 输入转换为 RGBA 存储（也兼容既有图像/emoji 数据源）。光栅化器按最近邻采样目标像素、支持 `grayscale` 亮度因子、`opacity` 与圆角覆盖率裁剪，并与 `content_mask` 求交。
- **验证**：新增三个单测覆盖阴影外/内裁切、模糊渐隐、BGRA 解码/半透明混合与遮罩裁剪；`cargo test --all-targets -j 1` 57/57 通过，`cargo clippy --all-targets -- -D warnings` 全绿。

**能力边界**：`PolychromeSprite.transformation` 矩阵（旋转/缩放）暂未应用；四字节纹理字节序按上游 atlas 约定为 BGRA；`Surfaces` 与 Quad 渐变/连续圆角/虚线边框仍待后续阶段。

### 第二十一阶段：Quad 圆角、边框与变换（已完成，2026-12-15）

此前 `Quads` 只取 `background.as_solid()` 后 `fill_rect`，圆角、边框、transform 与背景透明度全部丢弃。这一阶段移植 WGSL `fs_quad`：

- **SDF 抗锯齿**：按象限取圆角半径，计算外边界 SDF 覆盖率；支持边框环（直边/椭圆内边、按最近边取左右/上下宽度）以及 `over` 混合后按内边界插值；背景与边框 alpha 都走标准混合，修正半透明 Quad 被当作不透明填充的问题。
- **变换与裁剪**：非单位 `TransformationMatrix` 先求 2×2 线性逆，再按变换后包围盒遍历像素并反算局部坐标；`content_mask` 在屏幕空间按像素中心裁剪；无圆角/无边框/单位变换的矩形保留原快路径。
- **验证**：新增四个单测（圆角角落抗锯齿、边框环与遮罩裁剪、缩放+平移变换、50% 透明背景混合）；`effects` 示例改为圆角+描边+阴影卡片，Hybrid 解码确认描边像素与圆角过渡；`cargo test --all-targets -j 1` 61/61 通过，clippy 全绿。

**能力边界**：`continuous_corners`（连续圆角）未实现，`blend_mode` 仅按 Normal 混合；Quad/路径渐变背景仍需上游暴露 `Background` 字段后支持；`BorderStyle::Dashed` 已在第二十三阶段补齐。

### 第二十二阶段：波浪下划线与精灵裁剪/变换（已完成，2026-12-15）

补齐文字装饰与精灵图元的剩余字段：

- **下划线**：新增 `draw_underline`，纯色下划线按 `color.a` 混合（此前忽略 alpha 整块不透明填充）；`wavy` 标记按 WGSL `fs_underline` 算法以 `thickness` 与正弦振幅/斜率计算距离场，逐像素抗锯齿混合。
- **精灵裁剪与变换**：`MonochromeSprite` / `SubpixelSprite` / `PolychromeSprite` 都接入 `content_mask` 像素中心裁剪与 `transformation`（求线性逆后按变换包围盒反算局部坐标采样）；多色精灵的圆角 SDF 与最近邻采样在局部坐标中完成；单色/亚像素精灵按 `color.a` 缩放覆盖率，修正半透明文字被当作不透明的问题。
- **验证**：新增 `underlines_support_solid_wavy_and_alpha` 与 `monochrome_sprites_clip_and_blend_color_alpha`，多色单测扩展变换矩阵断言；`cargo test --all-targets -j 1` 63/63 通过，clippy 全绿。

**能力边界**：精灵 `animation` 表不由此光栅化器逐帧插值；上游 `Window::advance_scene_animations` 在 `draw` 前推进 Scene 动画状态，帧进入光栅化器时已带变换/alpha；波形下划线只在像素层生效，Text 模式仍以 SGR 4 直线下划线表达；精灵旋转采用最近邻采样，无插值抗锯齿。

### 第二十三阶段：Quad 虚线边框（已完成，2026-12-15）

`BorderStyle::Dashed` 此前退化为实线绘制。这一阶段移植 WGSL `fs_quad` 的周长参数化虚线算法：

- **直边路径**：无圆角 Quad 按水平/垂直边选最近边宽，以 `dash_velocity = (1/3)/border_width` 把像素位置映射到虚线空间；每段虚线长度 = 2/3（周期 3 倍边框宽），按可用长度均分整段均匀周期，避免首尾半截虚线。
- **圆角路径**：将四个直边段与四段四分之一圆弧依次累积为周长参数 `t`，圆角速度取相邻边速度的较小值（单边为 0 时取另一边），圆弧内按 `atan2 * radius * velocity` 映射；`dash_alpha` 用居中取模求有符号距离，并按 `dash_velocity` 做 1px 抗锯齿，结果乘入边框 alpha 后再走 `over` 混合。
- **验证**：新增 `quads_dashed_border_alternates_dash_and_gap`（直边红/蓝交替）与 `quads_dashed_rounded_border_follows_perimeter`（圆角跟随周长且有弧段虚线）；`cargo test --all-targets -j 1` 65/65 通过，clippy 全绿。

**能力边界**：虚线相位从路径起点固定，不支持自定义 dash pattern 或偏移；`continuous_corners` 与渐变背景仍待支持。

### 第二十四阶段：Quad 混合模式（已完成，2026-12-15）

`Quad.blend_mode`（Multiply / Screen / Overlay / SoftLight / Difference）此前一律按 Normal 源覆盖混合：

- **混合公式**：在 `Framebuffer::blend_with_mode` 中按 W3C 合成语义实现五种可分离混合（含 SoftLight 的分段公式），再把结果按源 alpha 与目标像素插值；Normal 仍走原快速路径，非 Normal 时关闭纯色矩形快路径以免跳过混合。
- **验证**：新增 `quads_blend_modes_combine_with_destination` 覆盖五种模式对固定底色的结果，以及半透明源按 alpha 插值；`cargo test --all-targets -j 1` 66/66 通过，clippy 全绿。

**能力边界**：仅 Quad 支持 `blend_mode`；上游 wgpu 着色器目前尚未消费该字段，因此 GUI 后端的混合模式行为仍以 Normal 为主，TUI 后端率先按字段语义实现。混合在直通色空间近似计算，未做线性光转换。

### 第二十五阶段：注册字体真正参与栅格化（已完成，2026-12-15）

`add_fonts` 此前只把字体字节存进注册表并伪造 `TuiRegisteredN` 名字，`glyph_for_char` / 栅格化 / advance 全部固定走系统等宽字体。这一阶段接通真实字体选择：

- **字体元数据**：引入 `ttf-parser` 解析注册字体的 typographic family / family name（优先 Windows 英文名）、OS/2 权重与斜体标记；`all_font_names` 返回真实家族名（无名字时回退 `TuiRegisteredN` 别名）。
- **描述符匹配**：`font_id()` 按 `Font.family` 忽略大小写匹配注册家族，并在同家族多个 face 中按斜体一致优先、权重最接近择优；FontId → 注册字体下标记入 `font_faces`。
- **字形与栅格化**：`glyph_for_char` 优先用所选注册字体的 glyph；该字缺失时回落系统等宽字体；每个 GlyphId 记录实际使用的字体下标（`glyph_fonts`），`raster_for` / `glyph_raster_bounds` / `advance_at` 全部按字形实际字体工作，亚像素栅格化同样生效。
- **验证**：新增 `registered_fonts_select_by_family_and_rasterize_outlines`（清空系统字体后注册真实字体，验证家族名枚举、描述符选中、轮廓输出不同于 5×7 点阵、粗斜体描述符匹配同家族、未知家族不命中）；`cargo test --all-targets -j 1` 67/67 通过，clippy 全绿。

**能力边界**：不做伪粗体/伪斜体合成，缺少对应粗斜体 face 时按同家族最近权重退化；可变字体轴、字体回退链与 TTC 集合多 face 选择未实现。

### 第二十六阶段：Text/Hybrid 字符层 Quad 裁剪与透明混合（已完成，2026-12-15）

`rasterize_text` 此前把 Quad 背景直接覆盖到覆盖到的格子，忽略 `content_mask` 与 alpha——半透明 hover 蒙层在字符层变成不透明色块，被遮罩裁掉的区域仍会染色：

- **裁剪**：先按 `quad.content_mask.bounds`（零尺寸视为未设置）裁剪像素矩形，再换算格子范围；完全在遮罩外的 Quad 直接跳过。
- **混合**：非不透明背景按 alpha 与格子现有底色混合；空白格（`fg == 旧 bg`）同步更新前景色，已有文字格保持原文字前景色。
- **验证**：新增 `quads_in_text_grid_blend_alpha_and_respect_content_mask` 覆盖 50% 红叠加默认底色、遮罩裁掉的象限及空白格前景色同步；`cargo test --all-targets -j 1` 68/68 通过，clippy 全绿。

**能力边界**：字符层没有像素精度，圆角/变换/虚线/blend_mode 仍无法在字符层精确表达；文本行聚类撕裂已在第二十八阶段通过 raster origin 还原基线修复。

### 第二十七阶段：渐变/图案背景、连续圆角与动画说明修正（已完成，2026-12-15）

补齐非纯色 `Background` 与 `continuous_corners`，并核实修正精灵动画的过时限制说明：

- **背景解析**：`Background` 字段是 `pub(crate)`，新增 `background::PaintBackground` 通过公开的 `Serialize` 契约读取 tag、颜色（`#rrggbbaa`）、stop 与几何参数；纯色仍走 `as_solid().to_rgb()` 精确路径，非纯色颜色经十六进制编码有 8-bit 量化。支持 `LinearGradient` / `RadialGradient` / `ConicGradient` / `Checkerboard` / `PatternSlash`。
- **WGSL 采样保真**：逐行移植 `prepare_gradient_color` / `gradient_color`——含 sRGB 分支把 stop 当线性值编码后再解码的原始语义（黑白中点 0.214）、Oklab 分支（中点 0.125）、2/3/4 stop 分段、线性角度与方向长度归一、径向/锥形中心相对 bounds 中心偏移以及锥形渐变不消费角度偏移；斜纹矩阵按 WGSL 列主序展开 `rotated_x = cos*x + sin*y`，棋盘格与条纹非法尺寸时 alpha 归零。
- **Quad / Paths**：Quad 逐像素采样背景并保留快速纯色路径；`continuous_corners` 用指数 5 超椭圆角 SDF 近似 Apple 风格连续圆角（上游 WGSL/HLSL/Metal shader 尚未消费该字段，TUI 率先实现）；Paths 填充/描边接入渐变颜色采样，`content_mask` 与 blend_mode 语义保持。
- **字符层背景**：Text/Hybrid 的 Quad 非纯色背景按每个格子中心 `((col+0.5)*cell_w, (row+0.5)*cell_h)` 采样后沿用 alpha 混合与空白格前景色同步。
- **动画说明修正**：核查上游 `Window::advance_scene_animations` 在 `draw` 前调用 `Scene::advance_animations`，精灵动画状态已烘焙进 Scene，CPU 光栅化器支持精灵变换与 alpha，无需独立动画表播放器；同步移除 README/TODO 中「精灵动画表未播放」的过时表述。
- **验证**：新增 `linear_gradient_matches_wgsl_color_space_pipeline`、`multi_stop_linear_gradient_breaks_at_interior_stops`、`radial_and_conic_gradients_sample_position_from_bounds`、`checkerboard_and_pattern_slash_toggle_alpha`、`quads_render_gradient_and_checkerboard_backgrounds`、`quads_continuous_corners_fill_squircle_corner_region`、`paths_render_gradient_background`、`quads_in_text_grid_sample_gradient_per_cell_center`；`cargo test --all-targets -j 1` 76/76 通过，clippy 全绿，`effects` 示例 Hybrid 自动退出冒烟通过。

**能力边界**：Surfaces 是平台 GPU 句柄（CoreVideo / DmaBuf / D3D 共享纹理），无法在便携终端后端着色，仍未光栅化；字符层渐变按格中心采样，无像素精度；连续圆角是超椭圆近似，上游 GPU 后端尚未消费该字段；文本行聚类撕裂已在第二十八阶段修复。

### 第二十八阶段：字符层基线还原修复文本撕裂（已完成，2026-12-15）

`text_grid` 直接把精灵 `bounds.origin` 当字形顶部坐标聚类行，但 rgpui `Window::paint_glyph` 的精灵原点实际是 `基线笔位 + glyph_raster_bounds.origin`；不同字形的 bearing / ascent raster origin 不同，导致同一视觉行内顶部 y 抖动 10~20px、跨过 `cell_h/2` 阈值而撕裂（REPLICATION.md 第 3 节）。

- **记录 raster origin**：`TuiAtlas` 为每个字形 tile 保存 `RenderGlyphParams`（`params_for_tile`）；`TuiTextSystem::rasterize_glyph` 把传入的 `raster_bounds.origin` 按渲染参数记入 `raster_origins`，并提供 `raster_origin_for` 查询。
- **还原笔位/基线**：`text_grid` 通过 `pen_origin` 用 `sprite.bounds.origin - raster_origin` 得到基线笔位，再按基线 y 聚类、按笔位 x 落列；灰度和亚像素精灵共用。
- **验证**：新增 `glyph_sprites_use_raster_adjusted_baseline_origin`（构造不同 bearing/raster origin 的同基线字形，断言还原后落到同一行正确列）；Text 模式实测 `table` 主数据行与 `components` 的 List 项不再撕裂；`cargo test --all-targets -j 1` 77/77 通过，clippy 全绿。

**能力边界**：字符层仍无像素精度，非整格行高/内边距按最近格取整，Text 模式网格 advance 锁 `cell_w` 使窄列长文本换行位置与 GUI 不同；Surfaces 仍无法便携解码。

### 第二十九阶段：Text 模式 Quad 边框字符化（已完成，2026-12-15）

Text 模式没有像素层，Quad 的 `border_widths` / `border_color` / `border_style` 此前完全丢弃，`input` 示例的输入框边框在字符层不可见。这一阶段把边框近似映射到字符格：

- **box-drawing 映射**：按四边宽度与 bounds 计算字符格范围，用上下左右连接方向位合并角落与交叉，输出 `┌─┐│└┘├┤┬┴┼`；`BorderStyle::Dashed` 的直线段用 `┄`/`┆` 近似，alpha 与格底色混合，透明边框跳过。
- **mask 拆分片段**：上游圆角边框会拆成多个同 bounds、不同 `content_mask` 的 Quad；连接方向按整框格范围计算，mask 只裁剪可见输出格，避免把窄片段误判成额外 `├/┤` 竖臂。Hybrid 模式由图形层绘制真实像素边框，`include_borders` 仅在 Text 模式启用。
- **验证**：新增边框字符 / 透明 / mask / Hybrid 关闭 / 虚线单测；Text 模式实测 `input` 输入框恢复完整 `┌─┐└─┘` 方框，`showcase` / `table` / `components` 自动退出正常；`cargo test --all-targets -j 1` 79/79 通过，clippy 全绿。

**能力边界**：字符层边框是单格近似，圆角/变换矩阵/blend_mode 未在字符层表达；虚线只对直线段使用虚线连接符，角部仍为实线角；宽度不足一格的边框按整格显示。

### 第三十阶段：Text 模式阴影字符化（已完成，2026-12-15）

Text 模式没有图形层，`PrimitiveBatch::Shadows` 此前完全丢弃，`effects` 示例的阴影卡片在字符层没有深度表现。这一阶段复用像素光栅化器的阴影数学做格级近似：

- **复用 `shadow_alpha`**：将 `raster::shadow_alpha` 提升为 `pub(crate)`，继续使用同一套圆角 SDF、无模糊覆盖率、四点高斯积分、外/内阴影 element 裁剪公式。
- **字符层采样**：`text_grid` 在背景之后、边框/字形之前遍历 `Shadows`，按 `bounds ∩ content_mask` 求可见像素矩形与格范围，在格中心采样阴影 alpha、乘以阴影颜色 alpha 后与当前格底色混合；透明阴影跳过。`include_shadows` 仅 Text 模式启用，Hybrid 由图形层画真实阴影。
- **验证**：新增外阴影外/内侧区分、content_mask 裁剪、透明阴影与 Hybrid 关闭单测；Text 模式实测 `effects` 卡片边框与 emoji 正常、自动退出 exit 0 / stderr 空；`cargo test --all-targets -j 1` 81/81 通过，clippy 全绿。

**能力边界**：字符层阴影是单格采样，高斯模糊的边缘渐变会量化成格级明暗台阶，没有像素级柔和过渡；阴影与背景仍按格范围相交判定可见性。

### 第三十一阶段：Text/Hybrid 字符层多色字形反查（已完成，2026-12-15）

`Window::paint_emoji` / `ShapedLine` 的 emoji 分支会把 `RenderGlyphParams { is_emoji: true }` 光栅化为 `AtlasKey::Glyph` 的 Polychrome 纹理并发出 `PolychromeSprite`。此前的链路存在断点：Hybrid 图形层遇到 `atlas.glyph_for_tile(...).is_some()` 的 PolychromeSprite 会跳过（预期由字符层显示），而 `text_grid` 只收集 `MonochromeSprites` / `SubpixelSprites`，导致直接 `paint_emoji` 在 Text/Hybrid 都缺失。

- **字符层收集 PolychromeSprites**：`text_grid` 新增分支，跳过 `opacity <= 0` 或与 `content_mask` 不相交的精灵；对属于 `AtlasKey::Glyph` 且 `char_for_glyph` 可反查的精灵，复用 `pen_origin`（减去 raster origin 还原基线笔位）按基线聚类落格，前景用白色、样式取 `style_for_glyph`，由终端自身字体绘制 emoji。
- **图片精灵隔离**：`AtlasKey::Image` 的 tile 没有 glyph 映射，`glyph_for_tile` 返回 None，保持不在字符层输出，Text 模式仍不显示图片类 Polychrome。
- **验证**：新增 emoji PolychromeSprite 基线还原 / 宽字符占格 / content_mask 裁剪单测；`cargo test --all-targets -j 1` 82/82 通过，clippy 全绿。

**能力边界**：字符层只能输出 emoji 对应字符，无法复现像素光栅化后的彩色位图、灰度、透明度、圆角裁剪与精灵变换，终端字体决定最终字形与颜色；图片类 Polychrome 精灵仍需 Pixel/Hybrid 图形层。

### 第三十二阶段：键盘/鼠标修饰键变更事件（已完成，2026-12-15）

crossterm 没有独立的修饰键事件，此前只有鼠标事件会刷新窗口的 `modifiers()`，键盘按下/释放 Ctrl/Shift 不会更新窗口状态，也不会触发 rgpui 的 `on_modifiers_changed` 监听器。

- **派生 `ModifiersChanged`**：`TuiPlatform` 记录上次报告的修饰键集合；键盘 Press/Repeat/Release 与鼠标事件进入分发前，用事件携带的 `modifiers`（含 `BackTab` 的显式 shift）与上次值比较，变化时同步 `TuiWindow::modifiers()` 并派发 `PlatformInput::ModifiersChanged`，集合不变时不重复派发。
- **事件顺序**：修饰键变更先于本次 KeyDown/KeyUp/Mouse 事件派发，使监听器与后续事件看到一致的修饰键状态；`Capslock` 无终端查询来源，保持默认值。
- **验证**：新增变更/未变/释放 Ctrl 的纯函数单测；`cargo test --all-targets -j 1` 83/83 通过，clippy 全绿。

**能力边界**：修饰键状态只能从终端送达的键盘/鼠标事件派生，终端不单独上报的修饰键（如仅按 Shift 未触发其他键）与 Caps Lock 状态无法感知。

### 第三十三阶段：初始窗口标题与 get_title 查询（已完成，2026-12-15）

rgpui 在 `open_window` 时把 `WindowOptions.titlebar.title` 放进 `WindowParams.titlebar` 交给平台，但 TUI 平台此前忽略了这个字段，终端标题要等应用显式调用 `set_window_title` 才会更新；同时 `PlatformWindow::get_title()` 未覆写，始终返回空串。

- **初始标题下发**：`open_window` 从 `params.titlebar` 提取标题，窗口构造后立即调用 `set_title` 写入 OSC 0 序列并更新窗口状态，后续 `set_window_title` 仍可覆盖。
- **标题查询**：覆写 `PlatformWindow::get_title()` 返回窗口状态中最近一次设置的标题。
- **验证**：新增标题提取（有/无标题栏/无 title）、空标题与 `get_title()` 往返单测；`cargo test --all-targets -j 1` 84/84 通过，clippy 全绿。

**能力边界**：终端标题栏由终端自身管理，OSC 0 只影响支持该序列的终端；标题中的控制字符会被过滤以防破坏控制序列。

### 第三十四阶段：超大终端 KGP tile 合并覆盖修复（已完成，2026-12-15）

KGP 虚拟图像网格有 `MAX_VIRTUAL_TILES = 2048` 硬上限。为满足上限，`TileGrid::new` 会把 `cols` / `rows` 折半合并，但 `rect()` 仍按固定的 `TILE_CELL_COLS × TILE_CELL_ROWS`（4×2 格）步长计算像素矩形：行列数减半后，后面的 tile 不存在了，画面右侧或下方区域没有任何 tile 覆盖。约 240×80 以上的终端就会触发，右侧大片像素在 KGP/Hybrid 中缺失。

- **同步扩大 tile 格跨度**：`TileGrid` 增加 `tile_cols` / `tile_rows`，每次把 cols 或 rows 折半时对应跨度翻倍；`rect()` 用当前跨度计算 x0/x1/y0/y1，边缘 tile 仍裁剪到帧尺寸。网格比较包含跨度，resize/尺寸变化仍正确全量重建。
- **验证**：超大单测补充整帧面积守恒（`covered == width * height`）、最后一块右/下边界到达帧尺寸、非整除像素尺寸无尾部缝隙断言，常规终端仍保持 4×2 格粒度；`cargo test --all-targets -j 1` 84/84 通过，clippy 全绿。

**能力边界**：tile 合并只影响超大终端的传输粒度（单块更大），不改变 KGP 协议语义；所有像素仍被恰好一块 tile 覆盖。

### 第三十五阶段：退出/panic 终端样式与光标形状复位（已完成，2026-12-15）

ANSI 半块模式逐格设置前景/背景色且帧末不复位，`set_cursor_style` 也会把终端光标改成 DECSCUSR 非默认形状；退出与 panic 恢复序列此前只恢复光标可见性、鼠标/粘贴/焦点与备用屏，残留的颜色/样式和光标形状会污染后续 shell 提示符。

- **统一清理**：`write_input_disable_commands` 在 Show 后追加 `SetCursorStyle::DefaultUserShape`（`CSI 0 q`）与 `SetAttribute(Attribute::Reset)`（`CSI 0m`），正常退出与 panic hook 共用同一序列，一并清除前景/背景色、粗斜体/下划线等全部 SGR 状态。
- **验证**：生命周期序列单测断言 `[0 q` 与 `[0m` 存在，顺序仍在各 disable 命令之前；`cargo test --all-targets -j 1` 84/84 通过，clippy 全绿。

**能力边界**：仅复位终端可逆状态（模式、颜色/属性、光标形状/可见性）；退出后终端光标位置仍停在最后一帧写入处，由 shell 自行处理换行。

### 第三十六阶段：鼠标释放携带按下点击计数（已完成，2026-12-15）

平台此前只在 `MouseDown` 上填入派生的双击/三击计数，`MouseUp` 的 `click_count` 恒为 1；但 rgpui 的 `ClickEvent::click_count()` 读取的是 `event.up.click_count`，导致元素 `on_click` 永远拿到 1，输入框三击选段、表格双击等全部失效。

- **释放计数配对**：`TuiPlatform` 新增 `pending_click_count`，`MouseDown` 派生计数后记录 `(按键, 计数)`；对应 `MouseUp` 取出并带到 `MouseUpEvent.click_count`，无匹配按下或按键不同时退回 1 且不吞掉其他按键的待处理计数。
- **验证**：新增 `take_pending_click_count` 匹配/不匹配/重复释放单测，以及 `map_mouse_event` 的 `MouseUp.click_count == 2` 断言；`cargo test --all-targets -j 1` 85/85 通过，clippy 全绿。

**能力边界**：`click_count` 仍由 crossterm 的连续 `Down` 时序按同键、同格 ±1、500ms 窗口派生；终端无子格精度，快速拖动后释放仍沿用该次按下计数，是否构成点击由 rgpui 的命中区逻辑决定。

## 五、为什么这条路线是前沿的

- 它重新定义了 TUI 的可能性边界：不是"用字符模拟 GUI"，而是"用 GIF/PNG 帧缓冲跑一个真正的 GUI 框架"。
- 同屏混合文本与像素，是 2026 年终端 UI 的未解决问题；rgpui 的 Scene 恰好同时持有文本位图和几何图元，是做这件事的理想中间层。
- 终端图形协议的 Rust 生态刚成熟（2026 年），在这个时间点把它和 rgpui 接起来，是踩在窗口期上。

## 六、风险

- **终端覆盖率**：KGP 在 Kitty/WezTerm/Ghostty/iTerm2/Warp 可用，但 Windows Terminal、VS Code 内置终端不支持；必须有 Text 模式兜底。
- **tmux/screen 嵌套**：图形协议在多路复用器里通常失效，需要检测 `$TMUX` 降级。
- **像素帧的性能**：整屏 RGBA 每帧重传在 80×24 的小窗口没问题，全屏 4K 需要脏矩形优化。
- **文本可选中**：Pixel 模式下终端里的文字是图片，不可选中复制；Hybrid 模式是答案，但实现复杂度高。

## 七、GUI / TUI 后端切换：统一注入点与渐进集成

rgpui 核心提供了唯一的后端注入点 `Application::with_platform(Rc<dyn Platform>)`：`Application::run` 只依赖 `Platform::run`，不关心平台实现。GUI 门面 `rgpui-platform::application()` 与 TUI 门面 `rgpui_tui::application()` 返回的都是同一个 `rgpui::Application`，因此同一份 `run(|cx| ...)` 闭包（Render 树、事件、窗口）天然可复用。

`rgpui-platform/examples/platform_switch.rs` 是这个性质的手动示例：`RGPUI_BACKEND=gui|tui` 只决定注入哪个 `Platform`（`rgpui_platform::current_platform(false)` 或 `rgpui_platform::tui_platform()`），业务代码零改动。工作区内只有一个 `rgpui 1.9.0` 实例，两个门面共享同一 `Platform` trait，`Rc<dyn Platform>` 类型一致——这是切换成立的前提。

集成已完成：`rgpui-tui` 迁入工作区 `crates/rgpui-tui`，`rgpui-platform` 通过可选 feature `tui` 转发依赖并暴露 `tui_platform()` / `tui_application()` / `detected_render_mode()`。TUI 依赖 crossterm，不能编到 wasm，因此保持显式 feature 而非默认开启；TUI 是运行时输出模式，不按 `target_os` 自动替换 GUI 平台。示例放在 `rgpui-platform`，不再需要 `rgpui-tui -> rgpui-platform` 的反向依赖。

