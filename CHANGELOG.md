# Changelog

本项目遵循 [语义化版本控制](https://semver.org/lang/zh-CN/)。

## [未发布]

### 新增

- **`rgpui-android` 启动页主题底色 API**：新增 `rgpui_android::set_splash_background(0xRRGGBB)`，随应用主题把背景色写入并持久化到应用侧，下次冷启动沿用；启动页文字与加载动画按底色明暗自动取色，未设置时回退资源 `@color/splash_background`。主机平台为空操作。

### 修复

- **`rgpui-cli` Android 冷启动白闪 / 黑屏**：模板 `RgpuiSplash` 改为主题化启动页（应用图标、名称、状态文字与加载动画，深色底自动切浅色前景），只在首帧真正 present 前显示、首帧就绪后 180ms 淡出，去掉 800ms 强制最短停留；首帧已呈现时跳过弹出。窗口底色与 Android 12+ 系统启动画面改为引用 `@color/splash_background`（可用 `values-night` 覆写），新工程与 `android init/sync` 补齐 `values-v31/styles.xml`（已有自定义时不覆盖）；模板 `RgpuiInputActivity` 在 `onStop` / `onDestroy` 按 Activity 撤下启动页，避免切走时浮层残留。

## [1.9.6] - 2026-12-31

分批独立补丁发布：`rgpui` 升 `1.9.5`、`rgpui-tui` 升 `1.9.6`、`rgpui-linux` 升 `1.9.3`、`rgpui-3d` 升 `1.9.4`、`rgpui-cli` 升 `1.9.4`、`rgpui-macos` 升 `1.9.4`、`rgpui-windows` 升 `1.9.3`，其余 crate 维持原版本不重发；发布顺序为先 `rgpui` 再消费方。

### 修复

- **`rgpui-linux` Wayland 坏 keymap 不再 panic**：`wl_keyboard` 的 keymap 事件原先在 `xkb::Keymap::new_from_fd` 失败时 `.expect()`，compositor 送来的 keymap 无法编译会让事件循环随应用一起退出；现拆出 `keymap_from_fd` 返回 `Option`，解析失败记录错误并提前返回、保留原 `keymap_state`，新增坏 keymap 与空 keymap 两项回归单测。
- **`rgpui-windows` 非 ASCII 布局键名未小写**：`MapVirtualKeyW` 返回的字符改用完整 Unicode 小写化，西里尔、希腊等布局的字母键名不再是大写；新增 `key_char_lowercasing_handles_non_ascii_layouts` 单测。
- **`rgpui-windows` 托盘右键菜单 RefCell 重入 panic**：`WM_RBUTTONUP` 原先在持有 `state.tray.borrow_mut()` 期间调用模态 `TrackPopupMenu`，菜单弹出期间任何托盘图标 / tooltip 更新或菜单命令派发都会二次借用而崩溃（`RefCell already borrowed`）。现将 `show_context_menu` 拆为 `build_popup_menu()` 与 `run_popup_menu()`，由 `show_tray_context_menu()` 在短借用内构建 `HMENU` 并刷新命令 ID 映射，释放借用后再弹出菜单；新增 `test_tray_context_menu_allows_reentrant_updates` 回归测试，通过真实 `WM_RBUTTONUP` 事件序列覆盖菜单弹出期间重入 `set_tray_tooltip`、`set_tray_icon` 与 `handle_tray_menu_command`。
- **`rgpui-3d` 零尺寸渲染目标导致 wgpu 校验 panic**：窗口最小化或布局尺寸为 0 时，`new_inner` / `resize` 现把宽高钳到至少 1×1 再重建纹理，等下一帧拿到真实尺寸后恢复；新增 `zero_render_size_is_clamped_to_one_pixel` 单测。
- **`rgpui-tui` 亚格控件被吸附成空区间而消失**：`snapped_cell_range` 对小于半格（或两端吸附到同一边界）的控件回退到 `cell_range` 保守口径，避免 12px 进度条、8px 滚动条、18px 按钮在特定相位被吸附成空区间；新增相位覆盖与整格吸附两项单测。
- **`rgpui` TUI 字符格尺寸跟随终端 resize**：`TUI_CELL_SIZE` 从 `OnceLock` 改为可覆盖的原子值，`set_tui_cell_size` 可在终端换字体 / 字号后重新注入新尺寸，补 `reset_tui_cell_size` 测试钩子与打包单测；`Button` 在 TUI 下统一用 `cell_h`（1px 边框已量化成 0 格，不再重复扣 2px）。`rgpui-tui` 在终端 resize 重新探测到字符格尺寸后同步再次注入核心布局。
- **`rgpui-macos` 通知引用计数泄漏**：`show_notification` 释放 `title_str` / `body_str` / `content` 的 +1 引用，去掉 completion handler 的 `mem::forget` 与 `request` 的多余 `retain`，每次通知不再泄漏请求与回调 block。
- **`rgpui-cli` 控制台终端特性**：工作区 `rgpui-tui` 依赖补 `default-features = false`（与其它平台 crate 一致），`rgpui-cli` 显式开启 `kgp` / `iterm2` / `sixel` 保持 CLI 控制台行为。

## [1.9.5] - 2026-12-30

分批独立补丁发布：`rgpui` 升 `1.9.4`、`rgpui-tui` 升 `1.9.5`，其余 crate 维持原版本不重发；发布顺序为先 `rgpui` 再消费方 `rgpui-tui`。本批集中修复 TUI 终端下按钮、菜单栏、子菜单与提示弹窗的显示布局错位。

### 新增

- **`rgpui` TUI 字符格尺寸注入**：新增 `set_tui_cell_size(cell_w, cell_h)` 与 `tui_cell_size()`（`app.rs:9`/`app.rs:14`），由 `rgpui-tui` 启动探测到终端字符格像素尺寸后注入，供核心布局与控件按整字符格对齐；桌面端恒为 `None`，原有像素布局完全不受影响。
- **TUI 控件对齐验证示例**：新增 `examples/tui_widgets_lab`，集中验证按钮、菜单栏、子菜单、分隔线与提示弹窗的悬停高亮及文本落格，支持 `RGPUI_TUI_MODE=text` 与 `sixel-hybrid` 两种模式。

### 修复

- **TUI 亚格布局跨格错位**：Taffy 转换层在字符格模式下把亚格 margin / padding / gap / border 量化到最近整格，`Button` 高度对齐一格 `cell_h`（带上下边框时扣 2px 让「内容 + 边框」正好一格），`PopupMenu` 的菜单项高度、分隔线、弹窗边框与亚格 padding/gap 同步按整格落位；解决菜单项与按钮的悬停高亮跨两格盖住相邻控件、文字基线漂移、1px 边框吸附成整格压住文字的问题。
- **`rgpui-tui` 字符层落格与遮挡吸附**：`collect_occluders` / `rasterize_text_with_image_mode` 将矩形两端先吸附到最近字符格边界再换算格范围；字形按 `y / cell_h` 分组而非「基线差 < 半格」聚类，避免主菜单与子菜单基线相差数像素时相邻两行字形被并到同一行、上一行文字写到下一行覆盖内容。新增 `glyphs_on_adjacent_rows_do_not_collapse_into_one_line` 回归测试。
- **`rgpui-tui` SixelHybrid 浮层遮挡**：`image_sprite_rects` 先按 `occluders` 排除被更晚绘制的不透明浮层（菜单、弹窗等）盖住的字符格，再逐行合并连续可见格，避免用包围盒把被遮挡的格子重新圈入；解决含图片时「导出」子菜单下半截被 Sixel 位图刷掉的问题。新增 `image_sprite_rects_excludes_cells_occluded_by_overlay` 回归测试。

## [1.9.4] - 2026-12-29

单独补丁发布 `rgpui-tui`，其余 crate 维持原版本不重发。

### 修复

- **`rgpui-tui` SixelHybrid 浮层被图片位图覆盖**：原先每帧先输出字符层、最后输出 Sixel 位图，菜单子菜单、路径输入浮层与提示弹窗一旦与图片矩形重叠，文字就会被图片的白色背景盖住（表现为空白菜单或被裁切的弹窗）。改为先把图片格在字符层基线中置为空格、输出 Sixel 位图后再输出字符层差异格，使浮层文字始终位于位图之上；尺寸变化时的全屏清屏提前到 Sixel 之前，避免清掉刚输出的位图，静止图片仍走像素 diff 零重编码。

## [1.9.3] - 2026-12-28

分批独立补丁发布：`rgpui-3d` 于 2026-12-26 单独发布，本批 `rgpui`、`rgpui-macos`、`rgpui-android`、`rgpui-tui`、`rgpui-cli` 随后发布；其余 crate 维持 `1.9.2` 不重发，避免未修改 crate 的重复发布。发布顺序为先 `rgpui` 再消费方。

### 新增

- **`rgpui-tui` Text 模式图片显示**：用 ▀ 双色半块字符显示位图与 SVG 精灵，半块采样改为区域平均消除彩色噪点，Braille 点阵输出改为可选；文字保持终端原生字形、可选中复制。
- **`rgpui-tui` 终端能力主动探测与 Sixel Hybrid**：启动期在 raw mode 下向 stdio 发送 Kitty graphics 查询、DA1、`CSI 16 t` 与 DSR（150ms 超时，`RGPUI_TUI_PROBE=0` 可关闭），按真实应答自动选择 Hybrid / SixelHybrid 与字符格像素尺寸，使 Windows Terminal 1.22+ 的 Sixel 无需手设 `RGPUI_TUI_MODE` 即可启用；新增 `sixel-hybrid` 模式——正文/菜单/状态栏走终端真字符，仅位图精灵覆盖的字符格矩形裁剪成紧凑 RGBA 后以 Sixel 输出，配合图元签名缓存与像素 diff 跳过静止图片的重复光栅化/编码；`Framebuffer` 支持裁剪紧凑缓冲，避免每帧全屏混合。同步补 CJK 回退字体（`RGPUI_TUI_CJK_FONT` 可指定，像素模式中文不再成方框）、主循环输入事件合批（每帧最多 64 个）与 `RGPUI_TUI_PROFILE` / `RGPUI_TUI_DEBUG` / `RGPUI_TUI_MOUSE_DEBUG` 诊断开关；新增裁剪缓冲、图片区域识别合并及 DA1/字体尺寸解析单测。
- **命令引用与统一状态**（`970805cd`）：新增 `CommandRef{id, params}` 与 `CommandStatus{enabled, checked, disabled_reason}`，`CommandRegistry` 支持进程级 `CommandStatusProvider` 并经 `status(id)` 统一评估；`App::dispatch_command_ref` 先校验状态再透传参数，`CommandPalette` 条目继承状态与默认参数、展示勾选态/禁用原因并拒绝执行禁用命令。
- **Ribbon 上下文回落与交互回调**（`f37c0cdd`）：`RibbonState::sync_tabs` 按标签 id 追踪常驻页签，上下文页签消失后回落到此前选中的常驻页签；`Ribbon::on_item_context_menu` 挂载宿主右键菜单，`RibbonGalleryItem::on_hover` 提供库项悬停回调。

### 修复

- **`rgpui-3d` 回读通道顺序（2026-12-26 单独发布）**：移除 1.9.2 发布包中 `RenderResult::into_render_image` 多余的 BGRA→RGBA 通道交换（核心 `RenderImage` 期望 BGRA 字节，图集上传时按目标纹理格式换序），修复 1.glb 等场景画面红蓝颠倒；同步移除 `into_rgba()` 并回退示例直接消费 `result.data`，新增回归测试。
- **macOS WSM 真机验证发现的 6 处缺陷**（PR #108 与 `bb58600f`）：`tray_icon_bounds()` 误向 NSButton 发 NSWindow 的 `convertRectToScreen:` 导致 SIGSEGV；`set_position()` 漏了左上原点→Cocoa 左下原点翻转；`NSUserNotificationCenter` 在 macOS 26 返回 nil 触发 panic，迁移到 `UNUserNotificationCenter` 并补空值保护；`close_window` 在 AppKit 回调内同步触发 `close_callback` 造成重入崩溃，改为推迟到前台执行器且核心 `on_window_should_close` 默认 fail-closed；`focused_window.rs` / `keyboard.rs` 对 `nil` NSString 直接发 `UTF8String` 崩溃，统一判空并补回归测试；arm64 `BOOL` 为 `bool` 导致 `== 0` 编译失败，改为 `== NO`。
- **Android 系统字体发现与 Emoji 兜底**：解析 `/system/etc/fonts.xml`（含 system_ext / product / vendor 分区）发现 UI 族与 CJK 字体，替代原先硬编码的十几个字体路径；按字体表过滤当前渲染栈（swash 0.2）无法渲染的纯 COLR v1 彩色 Emoji 字体，避免其抢占码点后 Emoji 静默空白；系统没有可渲染的 Emoji 字体时继续回退 APK `assets/fonts/NotoColorEmoji.ttf`（CBDT 位图）。新增 `fonts` 模块与主机单测覆盖 fonts.xml 解析、去重与字体表可渲染性判断。
- **自绘提示（prompt）异步弹出不出帧**：`Window::build_custom_prompt` 登记提示后主动调用 `request_frame()`，修复后台任务完成后弹提示在 Android 等按需帧源上一直不显示的问题；新增 `prompt_requests_a_frame` 回归测试。
- **Android 软键盘高度竞态**：模板 `RgpuiInputActivity.hideKeyboard` 不再立即回传高度 0，改由 `OnGlobalLayoutListener` 按真实布局变化回传，避免连续切焦点时 hide/show 与高度清零竞态导致界面误判键盘已收起；同步更新示例工程。
- **触摸拖动输入模型修复**：单指拖动在派发合成 `ScrollWheelEvent` 的同时派发带 `dragging()` 的 `MouseMoveEvent`（拖拽控件/滑块/分栏可用），释放仍以 `click_count=0` 结束且不触发点击；`TouchPhase::Cancelled` 会补发拖动释放让应用层收起拖拽状态；连续轻点会按 400ms / 16px 合成 `click_count`（双击/三击组件在触摸端可用）。拖动期间仍保持 hover 计数清零，避免滚动时内容行误高亮。
- **多指触摸隔离与双指捏合**：核心按 `TouchId` 只让主触摸驱动鼠标/滚动，第二指落下转入双指捏合并派发 `PinchEvent`（Started / Moved / Ended / Cancelled，增量按间距比折算），捏合期间抑制滚动，结束后剩余手指重新累计拖动阈值，避免多指串扰导致滚动跳变；移除 `rgpui-android` 中依赖旧识别器的 `FlingGuard` 合成触摸（核心没有该识别器时它会给滑动后的首次触摸多插一次无配对的 MouseDown），并过滤静止指针重复的 Move 事件。

## [1.9.2] - 2026-12-25

本版补齐 TUI 后端的菜单栏、字符格尺寸与鼠标命中修复，并统一 3D 渲染的 wgpu 版本、修复 WebGPU 绑定组与离屏回读通道。

### 修复

- **`rgpui-3d` 升级 scenekit 0.2.2 / wgpu 31 与 WebGPU 绑定组修复**：scenekit 0.2.2 与核心窗口统一 wgpu 31，恢复 `shared-wgpu` 默认启用（wasm 下按目标拆分依赖），`rgpui_story` 的「glTF 场景（scenekit）」在桌面与 Web 两端均为实际渲染；蒙皮骨骼/morph storage 与 object uniform 合并为 `@group(1)`，所有管线只用 4 个绑定组（适配 WebGPU 默认 `maxBindGroups = 4`），修复蒙皮模型创建管线时校验失败；公开 `clip_duration(clip_index)`。
- **`rgpui-3d` 回读通道顺序（后续修正）**：离屏 `Bgra8UnormSrgb` 回读字节本身即 BGRA，核心 `RenderImage` 图集上传时会按目标纹理格式换序，因此移除 `into_render_image` 中多余的 BGRA→RGBA 交换，修复画面红蓝颠倒；`viewer3d` / `scenekit_skin` 示例直接使用 `result.data` 与核心字节序保持一致；Web 端故事改为单次排帧驱动。
- **TUI 菜单栏**：`rgpui-tui` 保存 `set_menus` 传入的菜单并实现 `get_menus`，修复终端下标题栏菜单栏不显示、菜单项无法展开的问题。
- **TUI 字符格尺寸**：新增 `rgpui_platform::tui::cell_pixels()`，暴露终端字符格的像素尺寸，供应用按整格对齐布局与自绘浮层。
- **TUI 鼠标命中**：将终端鼠标坐标按字符格中心换算，修复按钮、标签关闭等控件点击命中偏移。
- **TUI 文本网格**：合并相邻同色边框接缝，消除终端字符块之间的绘制缝隙。

## [1.9.1] - 2026-12-25

本版是 1.9.0 之后的增强与修复版本：新增独立高级渲染扩展 `rgpui-render`（矢量特效、RTT
后处理、精灵批、粒子、Lottie、SDF 文本、2D 游戏运行时与纹理/资产工具链），核心补齐 GPU
实例化精灵/粒子绘制能力，`rgpui-3d` 接入 WebGPU 异步回读，`rgpui-story` 新增渲染与 3D
示例并部署到 GitHub Pages；同时修复 WebGPU 精灵实例化内存布局、wasm 下 Lottie 播放与
CLI/TUI 控制台的已知问题。

### 新增

- **`rgpui-render` 高级渲染扩展**：
  - 矢量与特效：`SvgPath` / 静态与动画 SVG 元素、路径 LRU 缓存、发光质量档位、径向/锥形/多段渐变、`anim` 关键帧时间轴与缓动/弹簧；`effects` 离屏 RTT 后处理链（盒式近似高斯模糊、Bloom、色差、曝光/对比度/饱和度、确定性噪点、溶解、暗角、Reinhard/Filmic/ACES 色调映射、W3C 16 种混合模式、锐化、斜向扫光）；`gpu::GpuContext` 借窗口设备创建离屏纹理并经 `surface()` 呈现，无设备平台安全降级。
  - 精灵与粒子：`sprite` 的 `Atlas` / `SpriteSheet` / `SpriteBatch` / `Camera2D` / `paint_batch`（图集打包、网格帧、平移/旋转/缩放、tint/UV 翻转、z 排序、裁剪、GPU 实例化合批与 CPU 光栅双路径）；`particle` 发射器（Disk/Ring）、重力/阻尼/径向/涡旋力场、生命周期颜色与尺寸渐变、确定性固定步长 `GameLoop`、`ParticleSurface::paint_instanced_all`。
  - Lottie 子集管线（`lottie`）：Phase 1/2/3 解析求值（预合成、图片/文本层、蒙版、模糊/投影/填充效果、混合模式、渐变、修剪路径、虚线、重复器、圆角、分离维度、路径/属性表达式子集与空间切线），`LottiePlayer` / `LottieView` 与可选 `lottie-raster` 光栅合成。
  - 文本与字体：`text` 的 SDF/伪 MSDF 字形图集与 `paint_spans` 合批；`text::subset::subset_font` 按字符集裁剪 TrueType 字体（复合字形闭包、gid/cmap/hmtx/glyf/loca 重建、校验和）及 `rgpui assets subset`。
  - 2D 游戏运行时（`play`）：固定步长主循环与帧遥测、确定性随机、2D 碰撞与刚体冲量动力学（多点接触流形）、平台角色物理（单向斜坡/梯子/移动平台）、Tiled 瓦片地图（TMX/TSX/TMJ，正交/等距/六边形网格、无限 chunks、地形集 Wang sets、图层组、图像层/图像集合、zlib/gzip/zstd 压缩数据）、帧动画状态机、九宫格、虚拟触屏控件与多指动作、轻量组件表、场景转场、版本化存档（RON/postcard）、输入映射、相机控制、性能 HUD 与确定性回放调试器。
  - 资产与工具链（`asset` / `texture`）：RGPK 归档与标准 ZIP 双向读写、`AssetServer` 异步加载/版本缓存、`AssetWatcher`/`AutoWatcher` 热重载、Lottie/图集/Tiled/SDF 资源预览；KTX2 容器与 CPU 编解码覆盖全部 LDR/HDR 格式（R8/RG8/RGB8/BGR8/RGBA8/BGRA8、BC1–BC5/BC7、BC6H UF16/SF16、ETC2/EAC、ASTC 2D 全 14 种块尺寸及 1–4 分区、HDR SFLOAT）、盒式 mip 链与 ZLIB/Zstandard 超压缩；`rgpui assets pack|atlas-pack|ktx2|zip|subset|preview` 命令行闭环；`gamepad` 统一手柄输入抽象；`shader-lab` 用 `naga` 验证 WGSL→HLSL/MSL/SPIR-V 交叉编译。
  - Web 宿主：`examples/web_render` 提供 trunk Web 宿主，Chrome WebGPU 实机验证 `GpuContext`、RTT 后处理与 `SpriteBatch` 三种模式。
- **核心 GPU 实例化绘制**：`Window::paint_atlas_sprites` / `paint_instanced_all`、`AtlasSprite` 与 `PolychromeSprite` 逐实例 tint，供精灵批与粒子共用核心 GPU 管线。
- **`rgpui-3d` WebGPU 兼容与异步回读**：`Scenix3D::new().await` + `render_async().await` 等待浏览器 WebGPU 映射回调（同步 `render` 在 wasm 返回 `Unsupported`）；设备 `max_bind_groups` 调整为 4 兼容 WebGPU 默认上限；`smol` 仅作为桌面依赖；补充 `rgpui-3d` 的 README 与 `rgpui_story` 桌面端 glTF 渲染示例。
- **`rgpui-story` 渲染与 3D 示例**：新增「高级渲染（rgpui-render）」分组（RTT 后处理特效、GPU 精灵批、粒子系统、Lottie 动画）与「3D 渲染（rgpui-3d）」分组；支持 `?demo=<标题>` / `RGPUI_STORY_TITLE` 深链；桌面/Web 依赖按目标拆分，wasm 下关闭纯 DOM 后端统一走 canvas，release 构建约 19MB；GitHub Pages 新增 `/rgpui/story/` 部署，文档站顶栏新增「组件示例」入口（桌面版在浏览器打开 Pages 链接）。
- **CLI 与 TUI 控制台**：`rgpui` 无参数 / `rgpui tui` 进入交互式控制台（平台选择、doctor、新建项目向导、Android/桌面热更新、APK 构建、场景自检、Android 工程维护、日志选区复制、目标进程指标监控、workspace 目标选择）；新增 `rgpui tui dev|run|build|doctor` 操作终端后端（`term` 保留兼容），`--profile` 全平台透传与进程树清理；新增 `rgpui assets` 工具链命令。
- **`rgpui-character`**：帧精灵图集区域与渲染命令对齐 `sprite::Sprite`。

### 变更

- **Web/WASM**：`rgpui-render` 在 `wasm32-unknown-unknown` 编译通过（zstd 按平台拆分，wasm 走纯 Rust `ruzstd`）；`rgpui-web` 实现 `with_render_device` 借出 `WgpuRenderDevice`；`rgpui-wgpu` 的 `WgpuTexture` 采样分支覆盖 wasm，`WgpuTextureFrame` 句柄在 wasm 上放宽为 `Arc<dyn Any>`。
- **公共结构体兼容性**：`rgpui::scene::PolychromeSprite` 新增 `tint_padding: [u32; 2]` 以匹配 WGSL/HLSL/MSL 的 16 字节对齐（总长 144 字节）；手动构造该结构体的下游代码需补该字段（通常填 `[0; 2]`）。
- **Lottie 时钟**：`rgpui-render` 引入 `web-time` 作为播放计时（wasm 上 `std::time::Instant::now()` 会 panic，浏览器改走 `performance.now`）。
- **文档站**：补充 `rgpui-render` 路线图/Web DOM 后端说明、`rgpui-story` 部署说明，并同步 CJK 字体子集与 `docs/rgpui-docs/Cargo.lock`（移除已下线的 `android_logger`）。
- 除上述 `PolychromeSprite` 字段补充外，公开 API 保持向后兼容；工具链新增能力与 CLI 行为变更见 `docs/cli.md` 与 `docs/rgpui-render-roadmap.md`。

### 修复

- **WebGPU/三端精灵实例化布局**：`PolychromeSprite` 的 `tint` 原落在偏移 120，WGSL/MSL 按 `vec4`/`float4` 16 字节对齐要求偏移 128；补 `tint_padding: [u32; 2]` 后布局为 144 字节，并新增 `test_polychrome_sprite_gpu_layout_matches_shader` 回归测试，修复 WebGPU 存储缓冲绑定尺寸不足与着色错位；同步 `rgpui-windows` DX11 HLSL 结构（显式 `uint2 tint_padding`，避免 StructuredBuffer 紧排后把 tint 读成黑色）、`rgpui-tui` 光栅与各端测试构造。
- **旋转精灵批坐标偏移**：`paint_batch` 反解核心 `AtlasSprite` 时，平移抵消窗口原点分量，修复非零 `bounds.origin` 下旋转精灵被额外平移 `(I - R) * origin` 的问题，并补非零原点回归测试。
- **Chrome/Tint uniformity 校验**：`fs_quad` 的 `dpdx`/`dpdy` 提前到所有早退之前，`fs_surface_rgba` 先 `textureSample` 再裁剪早退；`rgpui-wgpu` 错误捕获只保留首条未捕获根因，避免被派生 `Invalid CommandBuffer` 覆盖。
- **Lottie 播放与 Web 支持**：`LottiePlayer::advance_realtime` 把计时器保存在播放器内并限制单帧步长 ≤0.1s，修复上层视图每帧重建 `LottieView` 时动画停在首帧；修正内置示例背景层顺序（Lottie 图层数组首项最靠前，背景放末位避免遮盖其他图形）。
- **CLI/TUI 控制台**：修复任务完成后 `busy` 释放晚于结束事件的竞态、日志选区列/高与高亮错位、不透明实心 Quad 压住字形导致右键菜单透出底层日志、热更新面板返回再进端口占用、Linux 下的未使用导入/死代码告警以及 wasm 下 `runtime_stats` 的 `libc` 门控。
- **其他**：修复 `rgpui-core` 通用 z-index 层级、子树旋转/缩放裁剪与 Metal 旋转抗锯齿、SDF 抗锯齿；修复发布版 CLI 依赖与帮助中文化、Android 图标与热更新开发流若干问题。

## [1.9.0] - 2026-12-20

本版主线三条：① 把热更新从「三个互不相干的原型」收敛成一条框架级通道（subsecond 补丁 dylib +
dev server 推送 + 自动重绘），并下沉到叶子 `render`、补齐 Android 与 Linux 端到端链路；
② 打通外部 surface 与视频互操作，补齐多端自适应组件；③ 新增不依赖 GPU 的终端渲染后端 `rgpui-tui`。
同时把检查器元素树补到「能读出页面上写了什么」，让无头导出取代截图；其余为编辑器长行、AI 编码护栏、
平台与上游修复、性能专项。含 12-06 定版后继续整合的移动端、surface、TUI 等能力（截至 2026-12-20）。
库的公开 API 向后兼容；工具链侧编辑守卫统一收进 `rgpui dev`，原独立 bin 与 dx 启动器移除。

### 新增

- **`rgpui web` 平台**：`doctor` / `build` / `run` 接入 trunk，`--release` / `--profile` / `--features` 映射到 `trunk build`；doctor 检查 wasm target、trunk、`index.html` 的 `data-trunk rel="rust"`，并提前拦截 `[lib].name` 与 bin 同名的 trunk artifact 冲突。`rgpui new` 生成的 `[lib].name` 改为 `<包名>_lib`，桌面 / Web 入口按 lib 名引用 crate（修复带连字符项目名生成非法 Rust 路径），并补齐 `index.html` / `trunk.toml` Web 脚手架。
- **`rgpui doctor plugin`**：组件平台声明的机器校验器，读取 `[package.metadata.rgpui]`（schema=1）校验等级合法、metadata / crate 文档 / README 三处平台矩阵一致、`full` 有 evidence 且文件存在、源码有正向 cfg、CI 有 target triple 或 runner 标签；新增 `--strict` 让校验失败返回非零退出码，可作 CI 门禁（默认仍仅诊断）。
- **`rgpui android build/run --profile <NAME>`**：支持任意 Cargo profile 名（如 `size` / `dev` / 自定义档），透传给 `cargo ndk build`；也可用 `rgpui.toml` 的 `[android] profile = "size"` 固化。优先级 CLI > 配置 > `--release`，自定义档按 release 打包、`dev` 档按 debug 打包。桌面平台 `build/run` 同样支持 `--profile`。
- **移动端工具栏保持输入法**：`InteractiveElement::keep_soft_keyboard()` 让按钮/快捷栏的触摸不再抢焦点或收起软键盘；`SavePath::with_target()` / `target()` 把 Android SAF 目标标识带回保存结果，便于宿主后续直接覆盖写回原文档；`with_display_name()` / `display_name()` 回传用户在系统另存框里改过的真实文件名，宿主据此更新标题与私有副本名。
- **Android 渲染设备借出与 `WgpuTexture` 采样**：`PlatformWindow::with_render_device` 在 Android 借出 wgpu 设备与队列（`try_lock` 取设备后立即放锁，回调期间不持锁；设备忙/surface 未就绪/设备丢失返回可恢复错误）；`draw_surfaces` 的 `WgpuTexture` 分支与 `draw_surface_texture` 扩展到 `any(linux, android)`，修复视频帧进场景却不出画面。
- **热更新边界下沉到叶子 `render`**：`AnyView::render` 保持直调，叶子视图经
  `render_view::<V>()` / `render_once_view::<T>()` 用 `subsecond::HotFn::current` 取补丁函数。
  修复「补丁已装载但界面不动」——此前边界埋在 `AnyView::render`，补丁 so 会经主镜像旧函数指针
  跳回旧代码；真机连续修改常量和字符串均即时生效，点击状态保留。
- **Android 移动端能力闭环**：Android 无障碍在 API 30+ 可用、API 28 优雅降级；触摸按 44pt、
  无 hover 与移动端滚动条策略适配；`PlatformView` 采用独立 `PopupWindow` 承载原生 View，
  `NativeActivity` 的 `takeSurface()` 导致普通 decorView 不可见的问题已绕开；通知、SAF 目录选择与
  `ACTION_CREATE_DOCUMENT` 保存链路完成真机验收；`frame_pacer` 按需唤醒、空场景跳帧与
  分屏 resize 均已在真机验证。
- **Linux 桌面热更新链路补齐**：`LinuxCommon::new` 注册 calloop 重绘钩子，X11/Wayland 主循环
  收到补丁事件后强制窗口 `request_frame(force_render: true)`；`rgpui dev serve` 在 Linux 自动走
  ELF 链路（基线 exe 导出 `main`、patch `.so` 哨兵、`.symtab` 跳板表、WebSocket 下发），
  不依赖 Windows 垫片 / PDB。已在 Xorg/xrdp 虚拟机（X11 + llvmpipe Vulkan）端到端验证：
  无输入自动刷新、连续补丁生效、进程不重启。
- **外部 surface 与视频互操作**（S1–S10）：核心新增 `SurfaceSource` 的 Linux dma-buf /
  Windows D3D12 共享纹理变体、3 槽帧池 `SurfaceFramePool` 与 present 延迟归还、生产者 seam
  （`SurfaceProducer` / `StaticSurfaceProducer`）、墙钟节拍器 `PlaybackClock`、输入映射
  `SurfaceInputMapper`、逐帧色彩语义入口（`format_kind` / `color_space` / `to_rgb`）；
  Windows 接通 DXGI 共享纹理导入 + 同设备快路径 + D3D12 fence 跨 API 同步 + NV12/P010
  GPU 转色全链路（`surface_yuv` 着色器），Linux 接通 wgpu 同设备纹理与单平面 dma-buf
  零拷贝导入；`rgpui scene` 无头截图链路实测可用。需真机验证的跨端缺口（多平面 dmabuf、
  macOS/Web/Android 设备借出、macOS 设备身份、guest 模式）经评估判定不做。
- **多端自适应组件**（M1–M10）：布局断点改按窗口可用宽度（compact < 600 / medium /
  expanded）而非设备类型，运行时输入形态（touch/mouse/keyboard）与 44pt 命中区；
  新增 `AppShell` / `AppBar` / `NavRail` / `NavDrawer` / 自适应浮层与共享 `NavDestination`，
  Material / Cupertino 两套 token 由主题与平台选择；`mobile_lab` 一份源码跨端运行。
- **编辑器长行与新宿主钩子**（1.9.0 gaps）：无软换行等宽长行只 shape 可见横向窗口
  （`LongLineIndex` + 缓存，回退规则覆盖 tab/宽字符/RTL/比例字体/软换行）；新增按字节范围读
  style runs、可见行样式提供者、宿主搜索匹配器与补全插入处理器、固定行 sticky scroll、
  缩进引导线、hover 开关、离屏编辑入口、`surround_selection` 与配对规则探针。
- **终端渲染后端 `rgpui-tui`**：新增不依赖 GPU 的跨平台 TUI 后端，六种渲染模式
  （Kitty / iTerm2 / Sixel / hybrid / ANSI / 字符），审计出的 15 项能力缺口全部闭环
  （焦点事件链、稳定 GlyphId、等像素 resize、键位映射、光标生命周期、备用屏与 panic 恢复、
  OSC 52 剪贴板、多窗口、字体契约、鼠标状态等）；resize 时同步字符格尺寸避免行列反推错位，
  定时器统一单 worker 支持取消与退出清理，渲染与主线程 stdout 写入串行化避免控制序列交错花屏。
  不支持的能力按终端边界明确降级而非静默假装成功。
- **纯 TUI 构建与依赖裁剪**：`rgpui-platform` 新增默认开启的 `desktop` feature，桌面后端依赖改为可选，`--no-default-features --features tui` 不再拉起 wgpu / X11 / Wayland；新增 `tui-text`（纯文本，无图形协议）入口，`rgpui-tui` 的 KGP / iTerm2 / Sixel 改为默认开启的可选 feature；`rgpui` 新增默认开启的 `svg` feature，关闭后去掉 resvg / usvg / ttf-parser / icu_properties 光栅化栈（`SvgRenderer` 保留 stub API）；`rgpui-cli` 的 `tui build/run` 支持 `--no-default-features`、转发 `--features`，并默认隔离构建目录 `target/tui`。
- **`SheetDelegate::sort_indicator`**：电子表格列头排序标记，返回 `Option<(usize, bool)>`（优先级 + 是否升序），多关键字时带序号绘制；控件只画箭头，排序仍由应用层完成。
- **图片反色与护眼滤镜**：`StyledImage::invert` / `sepia` 在 CPU 侧变换 BGRA 像素，结果按 ImageId + 帧号 + 滤镜参数缓存到元素状态，避免每帧生成新 ImageId 导致 atlas 反复上传；护眼采用保留亮度的暖色映射，供上层实现 PDF 深色 / 护眼阅读主题。
- **AI 编码护栏**（A1–A6）：`scripts/agent-audit.py` 即时反模式扫描、`scripts/verify-receipt.py`
  验证收据（严格区分 verified/degraded/skipped 并做 base/head 回归拦截）、`AGENTS.md`
  证据链闭环与锁定口径表、`scripts/project-health.py` 按需工程体检。
- **框架级热更新（`hot-reload` feature，仅调试构建生效）**：`AnyView::render` 加 subsecond 边界，
  由 dx 的 devserver 推送补丁 dylib、`apply_patch` 就地替换函数体。应用侧两条
  （依赖/自 crate 开 feature + `rgpui::hot_reload::connect()`），`scripts/rgpui-dev.sh` 封装
  `dx serve --hot-patch`。实测改函数体 **28s**（showcase）/ **6s**（小型 bin）生效，
  进程不重启、`Entity` 状态与输入内容全保留。新增 `docs/hot-reload.md`
  （用法、实测数据、硬边界、P1–P11 已知问题、按收益排序的优化候选）。
- **保存即自动重绘**：`hot_reload::set_redraw_hook` / `request_redraw`。Windows 平台注册钩子，
  向每个窗口投递 `WM_GPUI_FORCE_UPDATE_WINDOW`，补丁装载后不必动鼠标就能看到新界面。
- **检查器元素树带出可见文本**：新增 `Element::inspector_text()`（`Text` / `&'static str` /
  `SharedString` 三处实现），没有独立节点的文本上提到最近的已记录祖先；`SnapshotNode` 增加
  `text` 字段（`None` 不序列化），`inspector_tree_text` 每行附 `= "内容"`。
  `rgpui-tooling --tree` 导出前调用 `Window::force_a11y_active_for_test`，无头下 `a11y` 不再恒为 `null`。
- **`skills/rgpui/references/tooling.md`**：无头场景 + 同一渲染器的结构化导出（`--tree` / `--snap` /
  `--script` / `--trace`），以及 AI 读页面的正确顺序与当前拿不到什么。

### 变更

- **编辑守卫彻底并入统一 CLI**：判定本体（syn 双指纹）从 `rgpui-hot-guard` 搬进
  `crates/rgpui-cli/src/dev/fingerprint.rs`，独立 crate 删除、workspace 少一个成员；
  原独立 bin 的盯目录能力收为 `rgpui dev watch`，dx 时代的一体启动器随自研 CLI 收敛移除。
  `rgpui dev serve` 与 `dev watch` 共用这套指纹做补丁/重建判定。
- **Android 热更新阶段 0（接线与编译）**：`hot-reload` feature 在 `aarch64-linux-android`
  编译通过；`hello_mobile` 新增 `hot-reload` feature 转发，`android_main` 调 `connect()` 并
  注册跨线程重绘钩子（`rgpui_android::request_frame_from_any_thread`，走 `ALooper_wake` +
  `schedule_frame`），Manifest 开启 INTERNET 权限。iOS 明确不支持。支持矩阵见 `docs/hot-reload.md` §2.1。
- **Android 热更新阶段 1（ASLR 锚点 + ELF 跳板表）**：新增 `rgpui_android::aslr_anchor`，在
  cdylib 导出 C ABI 的 `main` 哨兵，并在 `connect()` 前用 `dladdr` + `dlopen(RTLD_GLOBAL)`
  把 so 符号表提升进全局作用域，解决 `subsecond::aslr_reference()` 在 Android 上恒为 0 的问题；
  `connect_once` 打印锚点值便于 logcat 诊断。CLI 新增 ELF 跳板表路径：`symbols::load_elf`
  读 `.symtab`（跳过 undefined）、`jump::native` 按符号名 join、`main_elf_address` 取 main
  的 `st_value` 当锚点，`rgpui dev jump --elf` 可离线验证。
- **Android 热更新阶段 1（CLI 下发，全链路接通）**：新增 `rgpui android dev`，照桌面
  `dev serve` 的链路把补丁送到真机——`cargo ndk` 重编 patch .so（带 hot-reload、不 strip）→
  `adb push` 到 `/data/local/tmp/rgpui/patch.so` → 把 `jump_table.lib` 改成设备路径 →
  WebSocket 下发；`adb reverse` 转发 devserver 端口，地址 push 到 `/data/local/tmp/rgpui/devserver.addr`
  供 app 侧 `endpoint_from_env()` 读取（Android 进程拿不到 CLI 环境变量）。补丁用完整重编
  而非 thin 增量（subsecond 只要自包含 so 按名字能取到函数地址）。支持矩阵见 `docs/hot-reload.md` §2.1，
  真机已端到端验收：改 `BUILD_STAMP` 常量和字符串字面量后界面即时变化，点击计数等实体状态保留。
- **无头自检并入统一 CLI**：新增 `rgpui scene`，把 `--scene/--snap/--tree/--script/--trace`
  原样转发给场景工具，默认指向 `rgpui-tooling` 的 demo bin。场景注册表仍由应用自己提供，
  `rgpui-tooling` 保留为库，CLI 不引入 `rgpui`/`rgpui-wgpu` 图形栈。转发目标可用
  `rgpui.toml` 的 `[scene]` 段（`bin_path` / `package` / `bin`）或 `--exe/--package/--bin` 指定。
- **旧热更新三原型下线**：`examples/hot_reload`（移动端数据帧）、`hot_reload_abi`（换库）、
  `hot_reload_view`（热替换视图模块）及其文档一并移除，框架级方案成为唯一实现。
- **文档站清理**：删除 `docs/1.1.0` ~ `docs/1.5.0` 的历史归档（过期的开发计划与设计稿），
  文档构建改用 `cargo-binstall` 安装 trunk。
- **README 精简**：去掉检查器整节与版本标注，文档清单改为按价值列举（教程 11 章、热更新、
  保留模式、编辑器输入、UTF-8 安全、旧包迁移、任务状态板等）。

### 修复

- **Android release 构建与退出链路**：`rgpui android build/run --release` 未指定 profile 时向 cargo 传 `--release`，修复按 dev 编译导致的包体膨胀；仅 dev 构建注入 `CARGO_PROFILE_DEV_DEBUG=0`；模板补 `[profile.release]` / `[profile.size]`、默认 `profile = "size"` 与退出按钮示例；`quit_platform` 只置标记，事件循环退出后统一 finish Activity 并派发 `on_quit`，消除借用冲突 panic；`App::active_window()` 在平台未上报时回退到最近激活且仍存活的窗口，避免 Android 单窗口下产生幽灵窗口。
- **TUI 输入与交互修复**：平台按键补齐 `key_char`，未消费且仅 shift 修饰的可打印文本派发给 `PlatformInputHandler`；Ctrl+C 仅在未消费时兜底退出；滚轮方向统一为向上/向左为正，Shift+竖滚轮转横向；字符层按 content_mask 裁剪蒙版外字形，小圆点/方框/圆角复选框近似为 `•` / `▪` / `◦` / `☐` / `☑` 并兼容填充/边框拆分 Quad；主屏退出清屏并归位光标，避免残影与提示符重叠。
- **代码审查 P1/P2 修复**：`rgpui-wgpu` 加 `GPU_INIT_LOCK` 串行化适配器初始化、`rgpui_atlas` 测试辅助接入同一把锁、surface 快路径测试补 Linux/Android cfg 门控，修复无 GPU 环境 5 个 GPU 测试挂起（全量测试 1866 passed）；Linux Wayland/X11 `with_render_device` 裸 `borrow()` 改 `try_borrow()` 返回可恢复错误，与 Windows/Android 契约对齐；`rgpui doctor plugin` 加 `--strict` 并过滤 CI 证据里的整行 YAML 注释避免假阳性；删除未使用依赖 `android_logger`。
- **CI 回归**：`showcase` 与 `webview_example` 显式启用 `rgpui-platform` 的 `desktop` feature，修复单独 `-p` 编译时 `application()` 被 cfg 掉导致的 unresolved import。
- **Web 事件闭包重入**：DOM 事件监听器改为 `Fn` 闭包 + `Rc<RefCell>`，重入时 `try_borrow_mut` 失败跳过本次事件；contextmenu 与 ResizeObserver 回调补重入守卫，避免 wasm-bindgen "closure invoked recursively" panic。
- **Windows 自绘标题栏关闭按钮首次点击偶发无响应**：关闭按钮没有 `on_click` 兜底，完全依赖
  `WM_NCHITTEST` 命中测试；原实现读滞后的 `window.mouse_hit_test`（只随鼠标事件与帧渲染更新），
  且 App 借用时回调被 `skip_if_app_borrowed` 跳过，两者都会让点击退化为 `HTCLIENT` 被吞，表现为
  首次点击无反应、再点才关闭。改为用实时光标坐标重做命中测试消除一帧滞后，闭包内缓存上次控件
  区域供借用期间兜底，回退分支留默认静默的 `log::debug!` 诊断日志。排查与再入手手册见
  `docs/window-close-first-click.md`。
- **平台与组件缺口**（C1–C17）：X11 `window_min_size` 转 device pixels、Windows 真实 frame
  offset 定位、Wayland layer-shell 零尺寸按轴解析、Android system chrome 切 UI 线程 + retry/resume
  与无障碍加固、`cmd/ctrl` 不切换输入模态、点击/释放局部重绘不整窗刷新、headless 截图后
  显式释放 GPU context、DirectWrite 启动跳过字体同步刷新、自定义标题栏 caption button 优先、
  `request_attention` 三端对齐、Windows 子进程用 Job Object 替代进程组清理整树；补
  Stepper / LiveRegion / Settings / Speech / TouchSelection / Sortable / LevelMeter / Knob /
  Fader / Mixer / Blocks 组件与受控排序。
- **上游修复核对**（P0-1..7、U1–U13）：Windows sRGB 转换方向、连字保留、精灵排序键、
  `uniform_list` f64 精度、换行器池引用环、`element_arena` 别名 UB、`WM_USER` 校验；
  图集纹理释放、命中测试越界、Unicode 分隔符、副屏 DPI、COLR emoji、合成 `WM_MOUSEMOVE`、
  修饰键超时、鼠标离开事件、自绘标题栏 UIA、taffy 缓存合并、emoji `icu_properties` 判定、
  字体名回退。
- **retained 嵌套视图状态读取**：嵌套视图重建时，仅在 gap 中被读取的滚动/列表状态取本帧值
  （P2a 保守重建 + 回归测试 `nested_rebuild_state_read_keeps_this_frames_version`）；
  stretch splice（P2b）性能优化评估后判定不做。
- **CI**：macOS `SurfaceSource` 新增变体后 metal renderer 不可反驳绑定改为 `let-else` 安全跳过；
  Linux DRM 测试在 sysfs 身份不可读时改为可观测跳过；非 Linux 平台 surface 快路径死代码
  以 `cfg_attr` 豁免，恢复全平台 clippy `-D warnings` 全绿。
- **Windows x64 补丁后必崩的栈探测崩溃**：subsecond 跳板是 `movabs rax, <addr>; jmp rax`，
  而栈帧 >4KB 的函数序言为 `mov eax, <size>; call __chkstk`，探测长度就放在 `rax` 里——
  跳板先吃掉 `rax`，长度变成函数地址，`__chkstk` 一路踩到 guard page。跳板地址正确也照样崩。
  改为原地 16 字节 `jmp qword ptr [rip+2]` + 保留原 imm64 数据槽，不触碰任何通用寄存器；
  去重键从「立即数」改为「跳板位置」后，实际改写 29 处。
- **补丁装载瞬间递归连接**：补丁 dylib 里也链接了 `rgpui`，被 `libloading` 加载时会重跑 `#[ctor]`，
  在 `apply_patch` 的调用栈中再次连 devserver，表现为装载即栈溢出。移除 `auto_connect`，
  改为入口显式 `connect()`。
- **SVG 未指定 `text_color` 时文字不可见**：回退到当前文字颜色 (#101)。
- **无头导出缺文本**：见「新增」第三条 —— 此前树里只有 label/source/bounds，页面内容只能靠截图。

### 性能

- **终端 `layout_grid`**（T13）去整屏克隆 + 背景合并线性化：12,000 格整屏布局
  817 → 628 µs，逐格交错底色 241 ms → 1.85 ms；DirectWrite `IDWriteTextFormat1` 缓存约 −16%、
  `paint_line` 行级/字形级裁剪约 −4%；新增仓库内 `text_shaping` / `scene_build` 基准。
- **Markdown 增量**：`MarkdownState` 流式防抖解析 + 容量 8 LRU 缓存（T6）、文档级选区与复制（T7）。
- **release 产物里的死钩子**：平台构造无条件注册重绘钩子，而 release 下 `connect()` 是空实现，
  钩子永不触发，却把闭包与 `PostMessageW` 投递代码编进发布产物（实测 +19968 B / +0.15%）。
  按 `debug_assertions` 门控后降到 **+512 B（+0.004%）**；同时确认 `subsecond` /
  `dioxus-devtools` 在 release 下完全不进产物，开启该 feature 无发布代价、也无收益。

## [1.8.6] - 2026-12-04

本版为维护版，所有发布 crate 统一到 1.8.6。主线是修复 retained 复用下的命中框编号
撞号（子树看得见却点不动、光标样式不更新、点 A 触发 B），同时累积 dev 分支上的组件、
输入与文档站更新。

### 新增

- **WASM 交互文档站 `rgpui-docs`**：桌面与浏览器共用同一 crate，左侧目录 + 正文 +
  实时组件预览 + 可复制代码片段；默认启用 DOM 覆盖层让正文可选中，`?canvas=1`
  切回纯 canvas。71 页示例覆盖基础 / 扩展组件、常用功能、框架指南与技能索引。
- **rgpui-book mdBook + GitHub Pages 双版本发布**：main 稳定版 / dev 预览版，
  同时发布 WASM 画廊；新增按意图找组件的「组件速查」章节（写 UI 前先查已有组件）。
- **EditorInput**：统一 Word / Markdown / Excel 的内联编辑输入框度量
  （`EditorMetrics`：字号、行高、光标宽度、折行、内边距），带去重避免 notify 循环；
  修 Markdown 漏设字号导致的点击抖动与 Excel 编辑态下沉。
- **输入增强**：`InputEvent::SelectionChanged`（仅选区跨非空边界通知）；
  `MiniToolbar` 支持多行、任意元素与窗口坐标锚点，表格提供选区矩形；
  `InputState::set_cursor_width_override`、`set_wrap_width`、行高 / 折行右侧内边距
  与外部行数覆盖接口；`ScrollHandle::request_offset` 在 prepaint 阶段落地偏移，
  键盘跟随光标 / 程序化翻页当帧可见。
- **逐片段字号**：文本 run / 高亮 / DirectWrite / CoreText 全链路支持按 span 指定字号，
  草稿与折行按最大字号留空间。
- **sheet-grid**：左上角交叉方块全选工作表，整行 / 整列选中反馈（`table_active`
  背景 + 强调色文字），单元格右键按下处理（选区外单选、选区内保留多选）。
- **Ribbon**：下拉项支持 JSON 参数与勾选态，小控件紧凑排列。
- **Slider**：`focusable(false)` 让辅助滑杆不进焦点链，`is_dragging()` 区分真实拖动与
  程序同步。

### 修复

- **命中框编号在 retained 复用下撞号**：`HitboxId` 原先每帧从 0 递增、只保证帧内唯一，
  而 `reuse_prepaint` 把上一帧子树搬进新帧时不重新分配编号、也不推进计数器，复用行的
  旧编号于是被本帧新元素重复占用；`hit_test` 只按编号认人，表现为「子树看得见却点不动」
  「鼠标停在行上仍是文本光标」「点 A 元素触发 B 元素」。编号改为由元素 id 路径哈希 +
  同路径出现序号派生，跨帧、跨复用稳定，`capture_pointer` 也随之更可靠；拿不到元素路径时
  仍退化回帧内序号。新增回归用例 `hitbox_ids_stay_unique_when_a_subtree_is_reused`。
- **文档站中文字体子集残缺**：原子集仅 120 个字形 / 8 个汉字，导致标题里部分汉字
  回退系统字体、字形不一致，且 canvas 测宽与浏览器实际绘制宽度不符、按钮文字被裁切；
  重新生成覆盖源码中全部 1477 个汉字，新增 `tools/gen_font_subset.py` 与
  `tests/font_coverage.rs` 守卫并接入 Pages CI。
- **图片查看器按钮无反应**：浮层实体原先在 `render()` 里每次新建，切图 `notify()`
  触发整页重绘后状态回到第 1 张；实体改为在 `DocsApp::new()` 创建一次并跨帧复用，
  左右切换、缩略图、缩放与关闭全部恢复。
- **Spotlight 光斑不可见**：`event.position` 是窗口绝对坐标，被当作容器内的
  `left/top` 后落到容器外并被 `overflow_hidden` 裁掉；改为 `on_prepaint` 记住容器
  边界，鼠标事件里换算成容器内坐标。
- **外部排版场景行高 / 行数跳变**：行高对齐设备像素网格（`Window::pixel_snap`），
  字体与折行变化后同帧 auto-grow，`request_layout` 优先使用外部行数。
- **CI / 构建**：GPU-less runner 处理；dom-backend 编译与格式检查修复；TextRun
  补齐 `font_size` 字段；Pages 过渡页脚本缩进与 tooling 输入边界、部署安全加固。
- 依赖：wry 0.57.3 → 0.58.2、muda 0.21.2 → 0.22.0（解决 GTK 链接冲突）。

### 性能

- WASM 画廊：页面视图改为首次打开时创建 + `wasm` profile（`opt-level="z"` / LTO /
  单 codegen unit）+ 固定 wasm-opt 版本，降低启动开销与包体积。

### 其他

- 文档：组件速查、Input / EditorInput 使用指南、showcase 侧栏与布局示例扩充。
- 测试：单实例激活用例在 macOS 上偶发「投递延迟超过 2 秒」导致 CI 失败，改为按间隔
  补发激活信号并只断言「至少唤醒一次」。

## [1.8.5] - 2026-11-27

本版为维护版，所有发布 crate 统一到 1.8.5。核心公开 API 未新增或删除，主线是
Linux / macOS 平台 API 契约对等性修复与示例整理。

### 修复

- **Linux / macOS 平台能力与实际行为对齐**（#97）：按第二轮审计清单逐项收口，
  不再有「注册成功但回调永不触发」「能力声明为真却只返回错误」这类静默失效。
  - Linux：后端不可用时逐级回退（Wayland → X11/XWayland → 无头）并消除启动期
    panic；Wayland 初始化失败改为可回退错误；窗口能力标志在 X11 写入
    `_MOTIF_WM_HINTS`、在 Wayland 与合成器能力取交集，`is_resizable: false`
    通过 `WM_SIZE_HINTS` min=max 真正禁止缩放；装饰回退由 info 提为 warn，
    客户端装饰时补画默认标题栏；URL scheme 回调在启动时从 argv 提取并派发；
    托盘 `visible`、无头帧回调、剪贴板交接失败、SNI 注册兜底与滚动条自动隐藏
    跟随 GNOME `overlay-scrolling` 等落地；屏幕捕获能力声明改为如实返回
    （X11 为真、Wayland 与无头为假）。
  - macOS：默认启用 font-kit，避免文字系统静默退化为 Noop；托盘聚合入口
    `set_tray`、`request_attention`、按钮布局、窗口定位/隐藏、托盘边界、
    鼠标穿透与输入监控权限等能力落地；修正重开回调 ABI、最大化状态保存、
    嵌套关闭询问误放行、自动启动 plist 转义与通知类缺失 panic。
  - 文档：平台契约、审计清单、技能索引与入门教程批量更新，逐项标注各 API
    在各平台的落地程度与替代做法。

### 其他

- **示例整理**（#98）：5 个小示例 crate 合并进 showcase，showcase 收敛为
  8 个 gallery bin；示例改为单文件 + 内联 demo 模块，`rgpui_story` 汇总
  showcase 示例并按组件分类重排；移除未使用依赖，修复 cargo-machete 检查。

## [1.8.4] - 2026-11-25

本版为维护版，所有发布 crate 统一到 1.8.4。

### 修复

- **Linux X11 中文输入导致崩溃**：更新 XIM 输入法组件，修复中文输入时因字符编码解码失败而退出的问题。

### 其他

- **CI 构建提速（不改变对外行为）**：示例 bin 由 116 个精简合并到 77 个（小示例合并为
  带子命令的 gallery，无真实测试的 bin 设 `test = false`），删除零调用点的复现示例
  `shadow_repro` 与死代码 `TempTree`（连带移除 vendored libgit2 的 C 编译）；CI 删除
  冗余重复步骤、合并 feature 检查命令、把平台无关的 fmt 移到单次 hygiene job、
  webview 改为可选 feature，并为 rust-cache 开启 `cache-on-failure`。
  **TLS provider 保持默认**：曾尝试把 reqwest/rustls 从 `aws-lc-rs` 切到 `ring` 以省去
  CMake 编译，但该方案要求任何直接使用 `reqwest::Client` 的调用方先安装 crypto
  provider，是一种隐性行为变更；当前版本不引入该变更，待需要发布大版本时再作为
  有意变更（配套迁移说明）评估。

## [1.8.3] - 2026-11-24

本版为维护版，所有发布 crate 统一到 1.8.3。

### 修复

- **圆角阴影 diagonal 灰块与竖线与弹窗多重阴影环带**：修复右键菜单、下拉菜单、
  通知和对话框共用 `BoxShadow` 管线中的阴影渲染异常。场景排序与图层裁剪现在覆盖
  完整的 3σ 高斯扩散范围；SDF 使用独立形状边界，多个外阴影统一裁剪到元素边框盒
  外侧（与 CSS `box-shadow` 一致），既不会污染自身内部，也不会把双层阴影切成
  两圈分离的环带。Direct3D、wgpu 与 Metal 三后端同步更新。弹窗样式仅保留单层
  主题边框，不再叠加外阴影，避免灰底上出现第二层轮廓。新增 `shadow_repro`
  独立复现示例及 CPU、GPU 像素回归测试。
- **弹窗被下层文字盖住**：修复 `Scene::push_layer` 用 `Bounds::default()`（原点
  0,0）作为图层并集起点的问题。此前每个文本行图层的边界都从窗口左上角开始，
  图层之间被误判为互相相交、绘制顺序被抬高；右键菜单/下拉菜单与下层文字重叠时，
  文字会穿透菜单。图层边界现在从首个图元的真实边界开始，并新增顺序回归测试。
- **Web DOM 后端悬停后内容消失**：DOM 树在 prepaint 阶段收集，视图复用会整棵跳过
  该阶段并交付不完整树，导致未重绘子树被差异更新误删。启用 DOM 后端时禁用视图
  prepaint 复用，保证每帧生成完整树；原生画布路径的保留渲染不受影响，并新增回归测试。
- **终端拖动滚动条出界松手后卡死**（#93）：释放捕获时正确结束解析循环，避免解析线程
  持续运行导致 Ctrl+C 看似失效。

### 其他

- 清理未使用的工作区依赖与包字段，所有示例统一继承工作区 lint，并修复因此暴露的
  冗余克隆；`cargo run` 与工作区检查不再输出对应清单警告。

## [1.8.2] - 2026-11-23

本版为维护版，所有发布 crate 统一到 1.8.2。

### 修复

- **Linux/Wayland 托盘恢复窗口**（issue #89，#91/#92）：实现 StatusNotifierItem
  的 `ProvideXdgActivationToken`，接收 Plasma/KWin 在点击托盘菜单时下发的有效
  xdg-activation 令牌，令牌随托盘事件投递并在本次激活后清空，避免应用自造令牌
  因 serial 过期被合成器拒绝。隐藏到托盘改为真正 `unmap`（`attach(NULL)` 配合
  `wl_display.sync` 与窗口映射状态机），窗口不再残留于任务切换器；恢复时重置
  首次 configure 标志（#92），避免 remap 后首帧不绘制导致窗口卡死。
- Linux 托盘菜单注册时序（#92）：延迟 300ms 启动 SNI 服务，避免主机在图标/菜单
  就绪前拉取到空菜单导致菜单永久打不开；延迟注册成功后补发状态信号。
- **终端长历史日志拖动滚动条卡顿**（#90）：消除 `rgpui-term` 滚动时的重复布局计算。
- CI：固定 Ubuntu runner 到 24.04，规避 `ubuntu-latest` 滚动到 26.04 后的 apt 源故障。

### 其他

- `examples/tray` 完善窗口内按钮（隐藏到托盘 / 激活窗口 / 退出）与自绘标题栏，
  左键不抢焦点以免顶掉主机托盘菜单，并补充 Wayland 隐藏说明与菜单回归步骤，
  便于验证托盘恢复流程。
- README 与仓库 About 调整 macOS 表述：平台代码保留，但暂无 macOS 设备做真机验证，
  暂不承诺 macOS 支持。

## [1.8.1] - 2026-11-22

本版为依赖升级维护版，rgpui 自身公开 API 未新增或删除；所有发布 crate 统一到 1.8.1。

### 变更

- 依赖升级到最新稳定版：taffy 0.15.1（适配 LayoutInput/compute_leaf_layout 与非 Option 对齐）、
  bindgen 0.73.2（prettyplease 0.3 / syn 3）、x11rb 0.14.0、wgpu 30.0.2、
  tree-sitter 0.27.2、AccessKit 0.25 系列、core-video 0.6.1（显式启用 `metal`
  feature，适配 `create_texture_from_image` 的 `&CVImageBuffer` 签名）等。
- zed git 源改为自有发布：`rgpui-font-kit 0.14.2`、`rgpui-wasm-thread 0.3.3`、
  `rgpui-xim 0.4.1`（后者适配 x11rb 0.14，保留 `reset_ic`）。
- 注意：本版更新了 taffy / AccessKit 等被 re-export 的依赖大版本；直接依赖这些
  re-export 类型的下游代码需确认与之兼容。

## [1.8.0] - 2026-11-21

本版所有发布 crate 统一到 1.8.0。主线是上游借鉴批次 A–D 的渲染管线升级
（路径 / 深度缓冲 / 批处理 / 部分重绘）与文本系统升级（UAX #14、大文档）。

### 新增

- **环绕数路径渲染**（对齐 zed `ffe0fa29e4`）：`Path` 从 CPU 镶嵌三角形改为
  Slug 式 GPU 逐像素环绕数填充（CPU 分桶瓦片 + backdrop），不再需要 4x MSAA
  与中间纹理。上游实测 GPU 时间 −79%～−81%（rgpui 未复测）。
- **深度缓冲 anti-overdraw**（对齐 zed `be07e43ea0`）：不透明矩形从前到后绘制 +
  逐实例深度，混合通道深度剔除被遮挡图元。三后端（wgpu/DX/Metal）。
- **Windows 软适配器部分重绘**（D4a–D4c，对齐 gpui-fast `3268abe`）：双 canvas
  交替 + damage 矩形 scissor 重画 + 滚动块搬移，逐像素对拍验收后默认开启；
  `RGPUI_PARTIAL_REDRAW=0` 可关闭。
- **SVG 场景层变换动画**（对齐 zed `aff99ecc32`）：`Svg::with_timed_transformation`
  + `TimedTransformation`，动画只推进场景矩阵与 alpha，不重绘视图；
  `reduce_motion` 开启时静态绘制。
- **UAX #14 软换行**（对齐 zed `f0210f1621`）：软换行候选断点改为 `icu_segmenter`
  分段器口径（连字符后/URL 可断、emoji 序列不拆、禁则由 LB13 涵盖）。
- **GutterStyle**：行号沟槽样式可配（宽度/颜色/字号/右边距）。
- **大文档三件套**：软换行增量重换（`set_wrap_width` 只重换受影响行）、
  f64 行顶累加（`RowTopY`，百万行不漂移）、9 位行号自适应。
- **帧间隔可配置**：`WindowOptions::inactive_frame_interval` /
  `thermal_frame_interval`（失焦 ≈30fps / 温控 ≈60fps，默认与旧硬编码一致）。
- **借用诊断**：App 借用冲突 panic 带「尝试位置 + 已存在借用组起点」；
  `AppContext::update_window` 全链路 `#[track_caller]`。
- **sheet-grid**：合并单元格、列宽/行高拖拽、单元格内编辑、`ResetRowHeight`。
- **输入**：公开折叠 API（`fold_all`/`unfold_all`/`fold_at_level`）、
  IME 失焦结束组合、`GutterStyle`。

### 变更

- **`Path` 去泛型**：`Path<Pixels>` → `Path`（= `Arc<[PathCurve]>`），只能由
  `PathBuilder` 构建；`Path::new`/`push_triangle`/`scale`/`build_path` 删除。
- **`paint_layer(bounds, ...)` → `paint_layer(...)`**：边界由场景按图层内容
  自动计算；`Scene::push_layer` 同步去 bounds 参数。
- **`MonochromeSprite.pad` → `animation` 字段**（`SpriteAnimationId`）。
- **依赖**：`lyon` → `lyon_path`（tessellation 不再使用）；新增
  `tiny-skia-path`（描边/虚线展开为闭合轮廓）。
- **软换行位置变化**：UAX #14 口径与旧 `is_word_char` 不同（连字符后/URL 可断
  等）；软换行 CPU 变慢（本机基准：拉丁 3.6× / CJK 2.4×，`segment_str`
  0.66 µs/行，上游自述同口径取舍）；C2 增量重换部分抵消。

### 修复

- 拖动让锁窗口覆盖一个 UI 帧周期（rgpui-term 刷屏时 UI 帧率错拍 ~27% → 恢复）。
- Metal shader 的 `clip_distance` 聚合赋值与 `stage_in` 兼容性（macOS CI）。
- Markdown 解析 panic 降级为纯文本段落（外部来源防御兜底）。
- sheet-grid「键入即编辑」保留首字符：同一单元格绑定输入框时不再清空 `typed_char`，
  仅在切换或退出编辑时清空。
- SVG 场景层动画帧纳入三档帧节流；节流早退改用一次性 timer 延迟续帧，避免动画卡死。
- opaque quad 与非 quad 图元的 z-order：三后端引入视口深度游标，非 quad 批按深度
  测试剔除被不透明矩形遮挡的片元。

## [1.7.0] - 2026-11-06

本版所有发布 crate 统一到 1.7.0（`rgpui-3d` 此前单独发过 1.6.1，本版起与其他 crate 同步）。

### 新增（`rgpui-3d`）

- **半透明与双面材质**：`AlphaMode::Mask(cutoff)` 在片元着色器按 `params.x` 裁剪
  （`discard`），`AlphaMode::Blend` 输出实时采样 alpha（`params.y = -1` 哨兵）并走
  `ALPHA_BLENDING` 管线——保留深度测试、关闭深度写入，在不透明绘制之后按
  back-to-front 单独提交；`double_sided` 材质切换 `cull_mode: None` 管线。普通/蒙皮 ×
  单双面 × 不透明/混合共 8 条管线由 `create_render_pipeline` 统一构造，渲染循环按
  连续同值只切一次管线。
- **静态 glTF 资产注册**：`register_static_gltf` 把 `GltfAsset` 的 mesh / material /
  texture 按传入偏移量重映射 ID 后注册，并把资产场景克隆到指定父节点（跳过无 GPU
  资源的光源/相机节点）。
- **动画剪辑过滤**：`retain_animations` 只保留许可片段并重置播放状态，调用方按名称
  重新解析索引。
- **动画基底自省**：`joint_animated_local_trs` 返回手动覆盖之前的纯动画姿态，供应用层
  在动画之上叠加增量。

### 新增（组件）

- **`Questionnaire` 向导式表单**：`QuestionnaireState` + `Questionnaire` 元素，把多步问答
  收进一条流程——顶部步骤条 + 当前步内容 + 底部导航（上一步 / 下一步 / 提交），并按步接收
  调用方的校验结果，未通过的步不放行前进、仍可后退。答值不进组件模型，由调用方持有（与
  `Form` / `Field` 组合使用）。事件 `QuestionnaireEvent::{StepChanged, Submit}`。
  内容页数与步骤数不一致时页码钳制、导航仍以步骤模型为准；空向导不渲染导航。
  用例：`cargo run -p showcase --bin questionnaire`。
- **`DiffView` 差异查看器**（`diff` feature）：`DiffState` + `DiffView` 元素，基于 `similar`
  crate 计算行级差异，以统一视图形式展示——新增行绿色背景、删除行红色背景、未变更行默认背景，
  可选显示行号。行内容去掉行尾换行与 CRLF 的 `\r`；行列表走 `uniform_list` 虚拟化，
  长行不折行、可横向滚动。提供 `added_count/removed_count/unchanged_count` 统计方法。
  用例：`cargo run -p showcase --bin diff --features rgpui/diff`。

### 修复（滚动）

- **`Both` 轴经 `Scrollable` 的越界回弹不生效**：`Scrollable`（`Both`）的内容层是行向
  flex 容器的唯一子项，垂直方向即交叉轴，默认 `align-items: stretch` 把它压成视口高度，
  `max_offset.y = 0` —— 纵向既滚不动，回弹也因 `max <= 0` 从不触发。内容层改用
  `self_start()`（交叉轴尺寸由内容驱动）并保留 `min_size_full()`（不满一屏仍撑满）。
  回归测试：`overflow_scrollbar_scrolls_vertically`、`overscroll_both_axis_vertical_pull`。
- **到边后首个滚轮事件被吞**：`Overscroll` 的「上次逻辑位」原先只在滚轮路径更新，
  滚条拖动、`ScrollHandle::set_offset` / `scroll_to_bottom`、内容变矮后的 prepaint
  钳制都会让它与真实逻辑位脱节，下一次滚轮被误判成「逻辑位动了」从而吞掉增量。
  现在每次 `render` 按钳制口径同步一次。回归测试：
  `overscroll_first_wheel_after_programmatic_scroll`。

## [1.6.1] - 2026-10-27

**本版仅 `rgpui-3d` 发布 1.6.1，其余 crate 保持 1.6.0。**

### 3D（`rgpui-3d`）：morph target + 多层动画 + 关节自省

按动捕可行性报告（`ru_pet/docs/mocap-feasibility-research.md` §5.2 / §5.3）补齐 P0
引擎侧能力，scenekit 同步到 0.2：

- **Morph target**：`load_gltf_skins` 读取 `primitive.morph_targets()` 并按 `MeshId`
  保存增量（位置 + 法线），GPU 侧在 `@group(4) @binding(1..2)` 挂 morph 增量 / 权重
  两个 storage buffer，避开 `max_bind_groups = 5` 的上限；`vs_skin` 在蒙皮循环前
  先做 morph 混合，且放宽了 `mesh() && skin()` 门——**只有 morph 没有蒙皮的网格**
  （VRM 表情）现在也能渲染。新增 `morph_mesh_ids` / `morph_mesh_count` /
  `morph_target_names` / `morph_weights` / `set_morph_weight` /
  `set_morph_weight_by_name` / `clear_morph_weights`，`mesh.extras().targetNames`
  可读（VRM 0.x 无该字段时回退 `morph-N`）
- **多层动画与 cross-fade**：`add_animation_layer` / `add_additive_animation_layer` /
  `set_animation_layer_{weight,time,speed,additive,joint_mask}` /
  `remove_animation_layer` / `clear_animation_layers` / `fade_to` / `is_cross_fading`；
  每层独立采样，additive 层以静止姿态为基准叠加增量，cross-fade 用 smoothstep
  淡出旧剪辑，morph 权重同样参与混合
- **修 sampler 全局/局部索引 bug**：此前通道记录的是 glTF 全局 sampler 索引，
  却按动画内局部数组取值，跨动画时错位；现在每个剪辑建立全局 → 局部的映射
- **关节自省与手动摆姿**：`joint_names` / `joint_name` / `joint_index_by_name` /
  `joint_rest_trs` / `joint_local_trs`、`set_joint_{translation,rotation,scale,trs}_override` /
  `clear_joint_override(s)` / `joint_override_count`；覆盖在最后应用，**暂停或没有
  动画剪辑时依然生效**（移除了 `advance_animation` 的早退）
- glTF `extras` 与 `serde_json` 依赖随 morph 目标名解析启用

已知未做（报告 §5.2 的 #4 / #5，与应用层无关）：非阻塞双缓冲回读（需 rgpui 侧
atlas 提供 `upload_texture` 钩子）、透明 pass 的真 alpha 混合。

## [1.6.0] - 2026-10-25

### 终端（`rgpui-term`）：外接 IO 后端 + 内容搜索 + OSC 8 超链接

- **外接 IO 后端**：`TerminalBuilder::new_external` 建出不依赖本地 PTY 的终端，
  `take_external_handles()` 交出 `ExternalHandles::{feed, rx}`——下行由传输层注入
  远端字节，上行以 `PtyBoundMessage::{Input, Resize}` 回吐按键与缩放。SSH / 串口 /
  远程开发这类「字节来自别处」的场景不用再 fork 一份终端实现。真实调用点：
  `cargo run -p rgpui_term_basic --bin external_io`（内置模拟远端，回显输入并应答
  `help` / `date` / `echo` / `exit`）
- **内容搜索**：`Terminal::search`（正则）/ `search_literal`（字面量）/
  `search_next` / `search_previous` / `clear_search`，`TerminalView` 侧同名方法 +
  `SearchNext` / `SearchPrevious` / `ClearSearch` 三个 action
- **搜索状态不再静默**：非法正则此前只 `log::warn`、按下一处无匹配时界面无反馈，
  现在统一经 `Event::SearchUpdated(SearchStatus)` 回传 `Idle` / `Invalid` /
  `NotFound` / `Matched`，搜索条可以直接把结论显示给用户
- **命中区间随输出重定位**：此前高亮存的是过期的网格坐标，新行压进 scrollback 或
  窗口缩放后就飘到别的内容上；现在按 `output_revision` 在 `sync()` 里重新定位
- `search_literal` 自带元字符转义（`escape_literal`），不为此引入 `regex` 依赖
- **OSC 8 超链接**：`Terminal::hyperlink_at(point)` 取出单元格链接，点击发
  `Event::HyperlinkClick(uri)`；元素层给带链接的单元格加下划线与主题色
- 演示：`term_basic` 的搜索条默认按字面量匹配，`Alt+R` 切字面/正则，`Esc` 关闭

### 应用套件基座（`ribbon` / `viewport` / `spreadsheet` / `document` / `control-channel`）

为文档 / 表格 / 演示类应用补齐的套件基座，均由 feature 门控、不进根 glob，按
`rgpui::<模块>::*` 使用；`commands`（命令注册表）为核心，不随 feature 开关。

- **命令注册表**（`commands.rs`）：`CommandDescriptor` / `CommandRegistry` /
  `register_command!` / `App::dispatch_command`，UI 元数据与派发同源；
  `CommandRegistry::validate()` 作为「声明了却没接线」的 CI gate
- **Ribbon 功能区**（`ribbon.rs`）：`Ribbon` / `RibbonState` / `RibbonTab` /
  `RibbonGroup` / `RibbonItem`（按钮、开关、下拉、拆分按钮、画廊、组合框）
- **按键提示 KeyTip**（`keytips.rs`）：`Alt` / `F10` 逐层键盘导航，
  `derive_keytip` 从标签自动取键、`resolve_key` 解析匹配
- **快速访问工具栏**（`qat.rs`）与**迷你工具栏**（`mini_toolbar.rs`）：后者是选中后
  就近浮出的临时条；**不自动绑定编辑器选区**，由宿主自行挂接
- **Backstage**（`backstage.rs`）：覆盖整窗的应用菜单 / 文件面板
- **视口**（`viewport.rs`）：屏幕 ↔ 文档坐标映射与缩放平移
- **标尺与参考线**（`guides.rs`）：`ruler_ticks` / `nice_step` / `Guide` /
  `GuideAxis` / `Anchor` / `SnapResult` / `align`
- **对象操作**（`object_toolkit.rs`）：8 向 `ResizeHandle`（含旋转态）、框选
  `marquee_bounds` / `marquee_hits`、对齐分布 `align` / `distribute`、
  `SelectionHandles`
- **电子表格 UI**（`spreadsheet`：`formula_bar.rs` + `sheet_grid.rs`）：
  `SheetGrid` / `SheetGridState` / `SheetDelegate` / `CellRef` / `CellRange` /
  `column_label` + `FormulaBar`。**口径说明：这一批只做 UI 基座与单元格模型，
  仓库内没有公式求值引擎**——公式的解析与计算由宿主实现 `SheetDelegate` 提供；
  无障碍侧根为 `Role::Grid`、单元格带行列索引
- **分页文档**（`document`：`page_view.rs`）：`PageView` / `PageLayout` /
  `PageSetup` / `PageSize` / `PageMargins` / `PageArrangement` / `PageLabels`，
  多页排布 + 内容参考线
- **控制通道与 MCP**（`control-channel`：`control_channel.rs` + `mcp.rs`）：
  `App::start_control_channel` 起一个 JSON-RPC 服务，把命令注册表暴露给外部自动化 /
  MCP 客户端；Web 端无 `net` 能力，随 feature 排除
- 整合示例 `cargo run -p showcase --bin app_suite`（六大区域可切换）与
  `--bin automation`（控制通道）

### 富文本 / Markdown / 编辑器

- **富文本**（`rich_text.rs`）：撤销重做（`RichTextHistory`）、批注（`Annotation`，
  区间随编辑平移）、脚注、表格 `RichTable`、节 `RichSection`（分栏 + 标题）、
  修订标记（`mark_inserted` / `mark_deleted` / `effective_text`）、查找替换、
  段落样式（标题级别 1–6、行高、段前距、引用块）、行内代码；HTML 双向与
  `to_markdown` 导出补齐表格与节
- **Markdown**（`rgpui-markdown`）：`latex` feature（ratex → SVG → 光栅化，行内
  `$...$` 与展示 `$$...$$`，失败降级为源码）、`mermaid` feature（围栏代码自动成图，
  配色跟随主题深浅）、文档大纲 `extract_headings`、脚注引用按链接色渲染、任务列表
  渲染真复选框
- **代码高亮**：tree-sitter 多语言包 16 个 feature（Rust/JSON/TOML/js/ts/python/
  bash/go/c/cpp/c#/java/ruby/php/css/html/yaml），编辑器 `set_language` 走注册表
- **编辑器**：LSP 语义高亮接线（provider + 载荷解码 + 高亮器装配）；
  `highlighter_language` 访问器随 `editor` feature 门控修正

### 组件与无障碍

- **屏幕取色**（`screen-capture`）：`open_eyedropper` 全屏冻结 + 十字线 + 放大镜，
  `ColorPickerState::begin_eyedropper` 接线
- **画布语义**（`canvas_a11y.rs`）：`CanvasSemantics` 把 canvas 绘制内容暴露为语义
  节点（阅读顺序、命中测试、ActionKit 桥）；Ink / Sparkline / Waveform / 各类图表
  接入摘要节点
- **表格结构化语义**：`DataTable` 与 `SheetGrid` 的 `Role` 与 `aria_row_index` /
  `aria_column_index`
- **任务窗格**：多窗格垂直堆叠与分隔条拖拽（`TaskPaneStack`）
- **动画时间线**：值曲线（`curve_points`）与关键帧改值、框选多选、缓动插值
- **缩略图排序器**：拖拽时按指针位置画半透明预览副本
- **色板**（`ColorPalette`）：主题语义色 / 命名色阶 / 最近颜色

### 工程质量

- `unwrap` / `expect` / `panic!` 迁移共 17 批：`rgpui` 核心 crate 全量以
  `#![deny]` 封死，`rgpui-term` / `rgpui-3d` / `rgpui-platform` 补上同一条 crate 根
  deny，三个 `build.rs` 也纳入体系
- CI 的 clippy 抬到 `--workspace --all-targets -- -D warnings`（旧口径 `--lib --bins`
  看不见 `#[cfg(test)]` 与库内 `examples/` 目标）；Windows 端全绿
- 完整性检查清单新增：套件基座模块齐全 + 五个 feature 开关两侧可编译 +
  `CommandRegistry::validate()` 为空

### AI 编码技能（`skills/rgpui`）

- 新增 9 篇参考：**terminal**（终端 crate 全貌：两种字节来源、搜索、OSC 8、IME、
  中间件/主题/代码块）、**rich-text**、**ink**、**sorter**、**anim-timeline**、
  **mdi**、**task-pane**、**canvas-a11y**、**text-direction**（RTL 基准方向 + 中文断行
  禁则）；`SKILL.md` 路由表与 `description` 同步扩面（45 篇 → 54 篇）
- `markdown.md` 补 `latex` / `mermaid` / `extract_headings`；`components.md` 的取色器
  条目重写为真实类型 `ColorPickerState`（旧文档写的 `ColorPicker` **在代码里不存在**），
  并补 `ColorPalette` 与屏幕取色；`feature-components.md` 补 `screen-capture` 一节、
  删掉「`scap` 编译失败」的过期结论、修正 `treemap::{TreeMap, TreeMapNode}` 类型名
- 技能此前**不会被任何 AI 工具加载**：仓库根 `skills/` 不是 CLI 的扫描路径。现在补
  `.qoder-plugin/plugin.json`（`"skills": "./skills/"`），`qodercli plugins validate .`
  零告警通过，按 `qodercli plugins install <仓库路径>` 装起来用；AGENTS.md 新增
  「AI 编码技能」一节记录发现路径、刷新方式与口径规则（**改公开 API 必须同步改
  references**，技能里的每个符号都要能在源码 grep 到）
- `examples/rgpui_term_basic/README.md` 的「不含真实 shell，仅做界面还原」是错的
  （`--bin basic` 走 `TerminalBuilder::new` 起真实 shell），改写为两个 bin 的真实行为，
  并补上 `cargo run -p rgpui_term_basic` 现在必须带 `--bin` 的说明
- `ink.rs` 模块头的「本版暂缓：橡皮的局部切割」过期（`erase_local` 已实现且示例在用）、
  `anim_timeline.rs` 模块头的「线性 / 保持 / 平滑」少列三个缓动变体，两处按实现更正
- `rich_text` 的 HTML **解析侧**不认 `text-align:start|end`（一律降级成 `left`），与
  序列化侧写出的值不对称：现在保留逻辑对齐，新增
  `html_logical_alignment_round_trip` 回归

### 本次发布前的审查修复

- `showcase` 的 `app_suite` bin 缺 `viewport` required-feature（`document` 传递启用
  才没炸，显式声明才对）；`page_view` bin 同类问题一并补
- `app_suite` 缩放四个命令声明了 `ctrl-up` / `ctrl-down` / `ctrl-0` /
  `ctrl-shift-f` 却没进 `bind_keys`，注释还写着「与描述符同源」——补齐绑定
- `app_suite` 的「标尺 / 参考线」区域声称用 `ruler_ticks` / `align`，实际画的是
  `PageView::content_guide`——文案改回真实来源
- `rgpui-term` 公开文档注释里泄露了内部项目名，改为「由应用侧的传输层持有」
- `crates/rgpui-term` 补齐 crates.io 元数据（readme / keywords / categories，
  description 不再只是「终端模拟器组件」）
- 文档口径校正：`readme.md` 的套件基座章节此前只列了 ribbon / viewport，现在五个
  feature 与全部模块都在，并新增终端章节
- 组件索引里的 `ColorPicker` / `Combobox` / `DatePicker` / `Upload` / `SearchPanel`
  都是**不存在的类型名**（实现是 `*State` 自渲染实体），`readme.md` 与 `AGENTS.md`
  一并改为真实符号

## [1.5.0] - 2026-10-16

### 示例目录重构：核心示例按功能独立成 bin

- 删除按版本号组织的 `v1_1_features` / `v1_1_showcase` / `v1_2_showcase` /
  `v1_3_showcase`；新增 `examples/showcase` 单一包：**一个功能一个 bin**
  （`cargo run -p showcase --bin <名称>`）。高频能力（i18n、editor、markdown、
  tabs、tree、chat、dock、keymap、status_bar、fps_hud、component_gallery 等）
  都有独立命名、便于检索的示例，不再埋在版本导航里。
- 顶层 `examples/` 由 49 个 crate 精简为 17 个；重依赖/平台相关示例（webview、
- 新增 `examples/README.md` 作为示例索引（分类 + 一句话说明 + 运行命令）；带
  feature 的 bin（charts/effects/qr-code/input-latency/editor）用 `required-features`
  门控，CI 增加 `cargo check -p showcase --all-features` 覆盖。

### 保留式布局：修复同键重复请求导致的偶发错位与 panic

- 症状（下游 rucode 报回，1.4.0／1.5.0 均中）：保留模式默认开启时，界面某块内容整体
  上移、盖住标题栏，随后偶发 `invalid SlotMap key used` panic，栈顶为
  `TaffyLayoutEngine::end_frame` ← `Window::draw`。
- 根因：同一帧里两处元素路径相同时（同一 `ElementId` 在同一父节点下出现两次，最常见
  来源是默认 id 取自调用点的组件被放进循环却没显式传 id），旧实现把第二次请求做成
  「临时节点」并与第一次共享子节点。`taffy::new_with_children` 只把子节点的 parent
  指针改指到新节点、**不**把它从旧父节点的 `children` 列表里摘掉，于是留下「旧父节点
  仍列着这个子节点」的残留：`layout_bounds` 先把该子节点当成根节点（子树整体错位），
  之后清理节点时在 `TaffyTree::remove` 的 `parents[child] = None` 处索引到已失效的
  Key 而 panic（顺序取决于哈希遍历次序，故表现为偶发）。
- 修法：路径键升级为**路径槽位**（`fast::layout_key::LayoutSlot` = 路径键 + 本帧出现
  序号）。同键多次请求各占一个槽位、各持一个 Taffy 节点，互不复用、互不共享子节点，
  且**各自跨帧复用**（旧实现的临时节点每帧重开重删，纯属浪费）。删除 `claimed` /
  `transient` 临时节点机制。
- 同时加固三处：① 新建节点挂子节点前先按 taffy 口径把已挂父的子节点摘除
  （把「不留双父残留」从“依赖调用方不漏”变成结构保证）；② 帧末 sweep 改为按认领节点
  先子后父删除，清理顺序不再取决于哈希遍历次序；③ 布局键栈按帧复位
  （`Window::begin_layout_frame`）——根种子帧的同级序号此前跨帧累加，导致根级无 id
  元素的键每帧都变、保留永远命中不上。
- 同键重复请求属应用侧 id 撞车（也意味着 keyed state／命中测试会取错实例），但布局
  不再因此损坏：`RUST_LOG=debug` 会点出重复的槽位，便于定位调用点。
- 回归：新增 `taffy::tests::duplicated_layout_key_uses_its_own_slot`（引擎级：两次请求
  两个节点、父指针不丢、四槽位跨帧复用、消失后先子后父清理不 panic）与
  `fast::tests::duplicate_key`（元素级：两处同 id 兄弟连绘三帧，场景逐帧一致、子元素
  不错位、静止帧零新分配）。两条用例在旧实现下均失败。

### 无障碍：尊重系统「减少动态效果」设置

- `Platform` 新增 `reduce_motion_enabled()`，四平台各自读取系统设置：Windows
  `SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION)`（对应「设置 → 辅助功能 →
  视觉效果 → 动画效果」）、macOS `NSWorkspace.accessibilityDisplayShouldReduceMotion`、
  Linux 经 XDG 桌面门户读 `org.freedesktop.appearance` 的 `reduced-motion`（`u`，
  1 表示减少），
  桌面环境未实现该键时回退 GNOME `org.gnome.desktop.interface` 的 `enable-animations`
  （语义相反）并取反、Web `prefers-reduced-motion: reduce`
- 此前 `App::reduce_motion` 只有 `elements/animation.rs` 与 `elements/img.rs` 在读，
  `set_reduce_motion` 全仓仅测试调用 —— 即系统设置从来没人写进核心层。现在每次创建
  窗口都会同步一次平台值，这是平台值进入核心层的唯一路径
- 新增 `App::set_reduce_motion` 的覆盖语义：应用一旦显式设置过，后续创建窗口不再被
  系统值改写（`App::reduce_motion_override`）；不加这层锁，应用的手动选择会被每个新
  窗口冲掉，`test_reduce_motion_renders_single_static_frame` 正是如此失败的
- 如实标注限制：Linux 门户值是异步送达的，若首个窗口创建早于门户回包，本窗口按默认
  （动画开启）渲染，后续窗口才跟随系统；Windows/macOS 的实时切换需重开窗口生效

### 编辑器：接通 Code Action（快速修复）

- 新增 `input_ui::editor::code_actions`：`CodeActionProvider` trait（默认空实现）+
  `EditorState` 侧 `set_code_action_provider` / `request_code_actions` /
  `toggle_code_actions` / `accept_code_action` / `dismiss_code_actions` /
  `select_next_code_action` / `select_previous_code_action` / `code_action_menu_active`
- 此前 `LspClient::code_actions` 与 stdio 传输都在，全仓零调用点 —— 补的是编辑器侧
  接线，不是新传输能力；修复菜单浮层由 `Editor` 自带渲染，应用注入 provider 即可用
- 键位：新增 `ToggleCodeActions` 动作绑 `Alt+Enter`；菜单激活时 ↑↓ 改选、Enter 应用、
  Esc 收起（与补全菜单共用捕获通道，补全优先）；文本变更即收起，不留僵尸菜单
- 编辑应用只认**当前文档**：按起始偏移倒序落笔，LSP 行列按 UTF-8 字节列换算，
  应用后光标回原位；多文件 `documentChanges` 中别家文件、文件创建/重命名/删除操作、
  命令型动作（只有 `command` 没有 `edit`）均不执行，v1 边界已在模块头注明
- 程序化写入同样发 `Change`：应用时逐段抑制一次自动补全（`accept_completion`
  同款），避免插入文本刚好命中触发条件就在写入处弹出补全菜单
- 新增 `EditorState::document_uri()` 访问器（修复应用按 URI 挑本文档的编辑）
- 调用点：`examples/v1_2_showcase/src/bin/editor.rs` 的 `DemoCodeActionProvider`
  （行首加注释 / 选区替换 / 有诊断时首选标注）；`cargo test -p rgpui --lib`
  全绿（含 4 条 code_action 用例），`cargo check --workspace` 与改动包
  clippy 全绿，验证细节见 1.4.2 借用计划 §四

### 无障碍：基础组件标注补齐

- `Checkbox` 报 `CheckBox` + 切换态 + 标签，`Radio` 报 `RadioButton` +
  切换态 + 选中态 + 标签，`RadioGroup` 容器报 `RadioGroup` + 布局方向，
  `Slider` 报 `Slider` + 数值/范围/步长/方向 + 递增递减动作，禁用态不挂增减
  （辅助技术拿不到改值入口，与 checkbox/radio 同款口径，照抄参考实现）。
- 新增 `SliderState::min_value/max_value/step_value` 取值器；渲染树零变化。
- `Switch` 本来就有，`Toggle` 经 `Button` 间接继承，都不动。

### 滚动：越界回弹接进滚动层

- 新增 `elements/scroll::Overscroll` 包装器 + `Scrollable::overscroll(bool)`
  （默认关）：逻辑位保持钳制，只做视觉位移；物理直接用既有 `ScrollPhysics`
  （每轴一个，边界 `[0, 0]`），该模块至此有了生产调用点。
- 触摸与滚轮走同一条 `ScrollWheelEvent` 路径；`reduce_motion` 下自动退化。
- 调用点：`examples/gradient` 开了一处；v1 边界见模块头注释。

### CI 卫生与死代码清理

- CI 新增 hygiene job（ubuntu 单跑）：`typos`（根 `_typos.toml`）、
  `cargo machete`、`check_platform_calls.py`；矩阵 job 加 feature 组合检查
  （`editor,tokio,charts,effects,qr-code,dom-backend,tree-sitter*` 三平台 +
  `webview` 仅 Linux）与 `cargo test -p rgpui-dom`。
- `.rustfmt.toml` 故意不加（等于全仓重排），逐包 `fmt --check` 已够。
- 删掉 13 个无调用点的 `Platform`/`PlatformWindow` 死方法及 5 个连带孤儿类型
  （麦克风/生物识别特例、媒体键、网络回调、注意力、Dock 徽章、原生弹窗、
  扩展样式、`a11y_update_window_bounds`），以及 `cargo-machete` 报的 13 个死依赖；
  `get_raw_handle` 核实为后端内部正当调用后保留。AGENTS.md 平台清单同步更新。
- 另修无头 Windows 上 `rgpui-wgpu` 测试进程崩溃：Intel Vulkan 驱动在
  `request_device` 里段错误，测试 helper 在 Windows 改走 DX12（同块卡正常，
  无头时 WARP 兜底），Linux/macOS 不动；`RGPUI_TEST_BACKENDS` 可强制后端。

### 审查修正（1.4.2 合入后的回归排查）

- **Linux「减少动态效果」此前读的门户键名不存在**：代码读的是
  `org.freedesktop.appearance`/`animations-disabled`（`bool`），门户规范里只有
  `reduced-motion`（`u`，0/1）。KDE/Sway 等只实现门户的桌面因此完全读不到，
  只有 GNOME 回退生效。读取与变更订阅一并改成 `reduced-motion`
- **Windows 读取失败被反向判定**：`SPI_GETCLIENTAREAANIMATION` 调用失败时被当成
  「用户要求减少动画」，全站动画被静默关闭（与函数注释相反）。改为失败即保持动画
- **编辑器 Code Action 僵尸菜单**：`dismiss_code_actions` 在菜单不可见时早退、
  跳过 epoch 作废，而请求在途期正是该状态；打字后旧请求回来仍会弹出用旧文本算出的
  菜单。改为无条件作废在途请求
- **Slider 无障碍增减不发事件**：a11y `Increment`/`Decrement` 只调 `set_value`，
  漏发 `SliderEvent::Change`，订阅方（如 color_picker 的颜色预览）不跟随更新；
  与拖动路径对齐补发
- **越界回弹两轴互相清拉伸**：`Both` 轴下两轴共用「逻辑位是否动了」判定，一轴逻辑
  滚动会清掉另一轴已拉出的视觉位移。改为按轴独立判定；`Cancelled`/`reduce_motion`
  清零位移后按需补一次重绘

### 主题：自定义主题目录加载与热重载

- `ThemeRegistry` 此前有 `themes_dir` 字段（默认 `./themes`）但**存了从不读**。
  现在 `theme::init` 在目录存在时启动即加载其中所有 `*.json`（`ThemeSet` 同形），
  并启动轮询监视（700ms，`mtime`/大小变化即重载）；重载经 `set_global` 触发全局
  观察者，重新应用当前主题并刷新所有窗口
- 新增公开 API：`ThemeRegistry::{themes_dir, set_themes_dir, load_themes_from_dir,
  reload_themes_from_dir, watch_themes_dir}`；目录内同名主题以文件内容覆盖内置主题，
  单个文件解析失败只跳过该文件并 `tracing::warn`，不影响其余文件
- 目录扫描在后台执行器、重载在前台切换，不阻塞 UI；Web 平台无文件系统，自动跳过

### 小组件补齐：GroupBox / DescriptionList / Clipboard

- 新增 `GroupBox`（`GroupBoxVariant` + `GroupBoxVariants`）：带可选标题与页脚的
  内容分组容器，`Normal`/`Fill`/`Outline` 三态；主题令牌 `tokens.group_box`、
  `group_box_foreground`、`muted_foreground`、`border` 此前已定义却无用武之地
- 新增 `DescriptionList` / `DescriptionItem` / `DescriptionText`：水平（默认 3 列，
  可设标签宽与列跨度）与垂直两种布局的「标签/值」列表；令牌
  `tokens.description_list_label`、`description_list_label_foreground` 落地
- 新增 `Clipboard`：一键复制图标按钮，点击经 `App::write_to_clipboard` 写入系统
  剪贴板，2 秒内显示对勾后自动恢复；支持 `value` / `value_fn` / `on_copied` /
  `tooltip` / `aria_label` 与尺寸
- `Button` 新增 `aria_label`：图标按钮没有可见标签，此前无障碍名只能由 `label`
  派生，纯图标按钮因此无名；现在可显式提供，未设置时仍回退 `label`

### 主题：JSON Schema 生成

- 新增 `theme::theme_json_schema()`（`ThemeSet` 的 JSON Schema 字符串）与
  `theme::write_theme_json_schema(path)`，供编辑器与主题作者生成
  `.theme-schema.json` 做补全、校验；`ThemeSet`/`ThemeConfig` 等此前已派生
  `JsonSchema`，缺的只是生成入口

### 组件：FPS 监控 HUD 自带采样

- `FpsHudState` 从「数据全靠调用方手填」变为自带采样：新增 `record_frame(now)`
  按相邻帧 `Instant` 间隔算瞬时帧率，经指数移动平均（系数 0.1）平滑后写入，
  并维护最近 60 条历史（`average_fps()` 可取均值）；首帧只记时间戳
- 新增 `FpsHudState::new()`、`reset_sampling()`；`toggle()` 隐藏时同时重置计时，
  避免重新显示时把隐藏期间算成一帧超长间隔
- `FpsHud` 新增 `position(Point)`（默认贴右上角）、`show_cpu` / `show_memory`、
  `continuous(bool)`（默认开：每帧请求下一帧以保证读数实时跳动；关掉则只在应用
  自然重绘时采样）
- 面板改用主题令牌（`popover` / `popover_foreground` / `muted_foreground` /
  `border` / `radius`）配色，浅色主题下同样可读
- **如实标注限制**：rgpui 不内置按平台采集 CPU/GPU/内存，CPU/内存两行默认关闭，
  需调用方经 `update_cpu` / `update_memory` 喂值后再 `show_cpu(true)` /
  `show_memory(true)`（参考实现 `crates/fps` 的按平台采集属独立特性，本次未移植）

### 调试：帧覆盖层（`debug_overlay`）

- 新增 `debug_overlay` 模块（移植自上游 `gpui`）：把帧耗时读数**直接写进 `Scene`**，
  绕过布局、文本与失效机制 —— 不参与元素树、不产生文本图元，因此常驻显示也
  不会自我驱动成新的绘制来源（这正是它不会引起无限帧循环的原因）
- 读数用一套 5x7 点阵字形绘制（把每行连续点亮的单元格合并成单个四边形），面板
  固定在右上角；显示模式为「隐藏 → 最小（最近一帧耗时）→ 完整（CUR / 1% / 10% /
  MAX / FRAMES）」三级
- `Window` 新增 `debug_overlay_mode()` / `set_debug_overlay_mode()` /
  `cycle_debug_overlay()` / `reset_debug_overlay_stats()` /
  `is_debug_overlay_enabled()`；未启用时 `draw()` 内零开销（不取时间戳、不画图元）
- 图元只在本帧 `swap` 之后追加进 `rendered_frame.scene`：若画进 `next_frame`，会被
  `reuse_paint` 的区间重放复制到下一帧，导致重复与索引错位（已在代码注释注明）
- 调用点：`examples/inspector` 绑定 F11 循环切换（与检查器解耦，release 也保留）
- 迁移了上游全部 6 条用例 + 1 条「只插四边形、不产生文本精灵」的落地校验；
  `cargo test -p rgpui --lib` / `cargo test -p inspector` 全绿

## [1.4.2] - 2026-10-09

> 本次只发布 `rgpui-linux` 一个 crate：X11 后端修复全部落在该 crate 内，其余 crate 的源码与
> 已发布的 1.4.1 逐字节一致，重新发版没有意义。因此 `crates/rgpui-linux/Cargo.toml` 暂时写死
> `version = "1.4.2"`，跳出了「全 workspace 版本统一」的约定，**下次发版需改回
> `version.workspace = true`**。下游按 `cargo update -p rgpui-linux` 单独取用即可。

### Linux / X11：窗口可见性与启动行为（Rupix 反馈）

- **不透明窗口不再被强制走 32 位 ARGB visual**：visual 选择改成三条与 —— 请求的背景非
  `Opaque`、X 服务器存在 32 位 visual、且合成管理器在场；任一不满足即回退不透明 visual。
  `WindowKind::Overlay` 不再单独等同于 ARGB（此前 Rupix 的全屏选区浮层在 Linux 上整层不可见
  即由此而来）
- 新增 `compositing_manager_running()`：按 EWMH 查 `_NET_WM_CM_S<screen>` selection 有没有主人，
  无合成器的会话下窗口级 alpha 没有意义，不再选 ARGB
- 窗口实际没有 alpha visual 时，运行时 `set_background_appearance` 的「透明」请求一并降级为
  `Opaque`，避免交换链 alpha 模式与真实 visual 不一致；初始 surface 配置的 `transparent`
  由硬编码 `false` 改为跟随 `needs_alpha`
- **启动黑闪改为主题底色**：`win_aux` 补 `background_pixel`（透明窗口 → 0，浅色外观 →
  `0x00FFFFFF`，深色外观 → `black_pixel`），首帧之前的暴露区不再由 X server 填纯黑。
  A/B 同一 binary 实测：窗口可见时缓冲由 `black 99.3%` 变成 `white 100%`。
  如实标注：消除的是「黑」，**「窗口已可见但还没内容」的空窗期本身没动** —— 那需要把
  `map_window()` 推迟到首帧提交之后（全平台共用路径，另案评估）
- **尊重 `WindowOptions::show == false`**：X11 `map_window()` 吞掉核心创建流程那一次无条件映射
  （`starts_hidden` 用 `take` 读走，只影响创建期），「启动即隐藏到托盘」在 X11 生效；
  托盘「显示窗口」走的 `activate()` 自带 `xcb.map_window`，不受影响
- **EWMH 帧同步握手补完**：`WM_PROTOCOLS` 改挂协议原子 `_NET_WM_SYNC_REQUEST_PROTOCOL`
  （原先只挂了作为 client message 的 `_NET_WM_SYNC_REQUEST`，严格按 EWMH 判读的合成器不认），
  并把 SYNC counter 的回写从「只在 `set_bounds()`」扩展到「每次 `draw()` 提交后」
  （`ignore_error()` + `xcb_flush`，不增加每帧同步往返）—— 固定尺寸、不发 resize 事件的窗口
  也能完成握手
- 新增探针 `examples/window_showcase/src/bin/overlay_probe.rs`：Overlay/普通窗口 ×
  透明/不透明背景 × `show` 的可见性回归判据（纯色满屏 + 方块，`xwd`/`GetImage` 直接统计）

> 已知环境限制：本机 xrdp Xorg + 软件 Vulkan（无 DRI3）会话下，**32 位窗口收不到任何呈现**，
> 真正需要逐像素 alpha 的窗口在该机上仍不可见；本次修复保证不透明窗口不再陪葬。

## [1.4.1] - 2026-10-08

### Linux 平台能力补齐

- 系统托盘：StatusNotifierItem + dbusmenu 实现，应用菜单回调与旧 `set_tray` 的菜单动作
  接回派发；修复关闭主窗口后托盘「显示窗口」无响应
- 窗口：X11 用 Motif 装饰位实现 `set_titlebar_visible`；X11 EWMH strut 与 Wayland 运行时
  exclusive zone 实现独占区域；X11 鼠标穿透与输入区域（Wayland 补齐
  `set_mouse_passthrough`）；修复 X11 窗口内容完全不上屏
- `Platform` 能力：`network_status`、`os_info`、`system_idle_time`、X11
  `request_attention`、全局热键真正注册到显示服务器、电源事件与休眠/息屏抑制接回 `App`
- 权限查询改为如实探测 AT-SPI 与门户能力；`keep_alive_without_windows` 的状态收回核心层
- 离屏 wgpu 渲染器打通截图与视觉测试链路（按能否回读选适配器）

### 核心

- 新增 `rgpui::init_logging()` 日志入口
- 权限与系统信息能力补上应用层调用点（此前实现了但 `App` 侧一行都调不到）

### Windows

- 原生通知改用 WinRT toast：原 `Shell_NotifyIconW(NIM_MODIFY)` 未先 `NIM_ADD` 托盘图标，
  调用必然失败；应用名必须写在 AUMID 键的 `DisplayName` 值里，写在默认值上时通知会落库
  但不渲染横幅
- 平台回调重入（Windows 在窗口过程里嵌套泵消息，`RefCell<App>` 还在借用期内）降级为
  debug 日志并跳过本次回调，不再刷 `RefCell already borrowed`

## [1.4.0] - 2026-10-05

### 保留模式（Retained Mode）

- 干净子树默认复用上帧输出（无需逐个标注 `cached`），60 面板 × 64 标签仪表盘
  headless release 基准提升约六成；Taffy 布局节点跨帧保留＋文本测量 carry
- `Window::request_measured_layout` 新增文本指纹／状态交还参数，不需要文本复用的
  调用方走新增的 `Window::request_measured_layout_simple`（旧签名）
- 详见 `docs/retained-mode.md`（行为变化、应用层契约、开关与验证方法）

### 版本统一

- 全 workspace crate（含 `rgpui-wgpu`，原 `1.3.1`）统一继承 workspace 版本 `1.4.0`

## [1.3.0] - 2026-09-20

### 检查器完善（Inspector）

- **I1 树节点 ↔ 界面双向映射**：`Inspector::select` 公开 +
  `select_ancestor(levels_up)`（全局路径前缀反查 + hitbox 包含消歧）+
  `Window::select_inspector_ancestor`；打开期间常驻 hitbox，选中区橙框常驻高亮
- **I2 完整元素树 + 逐节点折叠**：prepaint 嵌套记录 parent→children
  （`Frame` 存树，面板自举暂停，关闭零开销）；`is_inspector_open` 门控视图缓存
  与全量 Div hitbox；公开 `roots/children/parent` + `select_inspector_element` +
  `InspectorElementId::{short_label, source_label, tree_key}`
- **I3 检查面板内置化**：新增 `rgpui::inspector_panel` +
  `App::enable_default_inspector()`（两行出完整面板）；
  `examples/inspector/` 瘦身为纯默认面板演示；新增 `examples/inspector_custom/`
 （全自写面板 + 覆盖 Div 展示的 living recipe，两示例演示内容各自独立）；
  选中 Div 卡新增盒模型示意图 + 已指定样式列表（颜色 hex 可读，
  未指定显示 `—`）；值统一点击复制 + 打钩反馈；面板左缘拖拽调宽
  （绝对定位浮层 + 指针捕获 + `HitboxId` 每帧重置保证跨帧有效）；
  完整树卡新增“复制树文本” + `Window::inspector_tree_text`（AI 可读导出）；
  面板底部新增运行卡（帧率/CPU/内存/GPU，仅打开时采样，
  GPU 由 `WgpuContext` 构造期注册）与报错卡（`App::report_error` 错误环，
  两示例各加“模拟上报错误”演示按钮）；
  崩溃快照（`InspectorSnapshot` + `last.json` 滚动落盘 + panic 日志钩子）；
  祖先链面板移除（完整树唯一）+ 顶栏固定 + 删调试按钮只留 F12 +
  F12 全局绑定修复 + release 自动剥离（示例默认不开 feature）
- **I4 自定义接口文档化**：`docs/rgpui-book/09-inspector.md` 检查器章节
  （启用/分工表/双 recipe/树与选中 API）

### 回调签名统一（C1，breaking）

- 纯点击一律 `on_click: Fn(&ClickEvent, &mut Window, &mut App)`（`BreadcrumbItem` 补事件参数）；
  值变更一律 `on_change: Fn(Value, …)` 按值传递；存储统一 `Arc + Send + Sync`
- 改名：`Checkbox` / `Switch` / `Radio` / `RadioGroup` / `TabBar` 的 `on_click`→`on_change`；
  `Sidebar` / `Upload` / `NavigationMenu` 的 `on_select`→`on_change`
- 传导：`dialog` / `alert_dialog` / `empty_state` / `notification_center` / `search_panel`
- 新增 `Context::listener_value`（按值版 `listener`）；book 回调章节更新

### 应用实战回流（G）

- **G1**：`Root::open_dialog` 返回 `DialogId` + `close_dialog_by(id)` 按标识关闭
- **G2**：book 落 App 回调回实体 recipe（直挂/Root 穿透两段式）
- **G3**：`TreeEvent::Confirmed(id)`（Enter 文件行触发）
- **G4**：新增值驱动 `rgpui::tabs::{Tabs, TabsItem}`（无实体静态页签）
- **G5**：菜单位置约束记入 book（光标直接取，锚点前置计算，不硬上 API）
- **G6**：`impl Global for I18nManager` + `load_locale_dir` + `I18nSnapshot` 快照回退
- **G7**：`Dialog::overlay_visible(bool)` setter（裸挂出变暗背景）

### 移除

- **Z1**：删除 `chat_ui` deprecated 别名（1.2.0 迁移到 `chat`，按计划 1.3.0 删除）

### 第二批加菜（H，breaking 一次收完）

- **H1 回调残留统一（C2）**：`InteractiveText::on_click`→`on_change`（范围索引按值）；
  `CompletionPopup::on_select`→`on_change`（补全索引按值）；
  `Link::on_click` / `StatusBarItem::on_click` 补 `&ClickEvent`；
  `HotkeyInput::on_change` 由 `Option<&HotkeyValue>` 改按值 `Option<HotkeyValue>`，
  `HotkeyListInput::on_change` 由 `&[HotkeyValue]` 改按值 `Vec<HotkeyValue>`；
  `OTPInput::on_change` / `on_complete` 补 `&mut Window`
  （订阅常在按键分发中触发、同步拿不到窗口，故经 `spawn` 延后分发，
  无活动窗口时跳过；回调不再与触发同步，见迁移指南第七节）；
  `PopupMenuItem::on_click` / `Notification::on_click` / `on_close` /
  `ListItem::on_click` / `SegmentedNav::on_change` / `Command::on_select` /
  `CommandPalette::on_close` 由 `Rc` / `Box` 转 `Arc + Send + Sync`
  （`Command` 执行语义保留原名）；book 回调章节同步
- **H2 全局动作 helper**：`App::on_global_action(action, keystroke, handler)`
 （全局绑定 + 打活动窗口 + spawn 延后更新三件套，F12 沉淀；`handler` 只要求
  `'static`）；两检查器示例改吃 helper，book 同步
- **H3 i18n 小补强**：`I18nText::translate_global(cx)`（读全局管理器，未设置回退 key）
- **H4**：`rgpui_story` tabs 页加静态 `Tabs` 演示
- **H5 面板插槽化**：`InspectorPanelSlots::{header, section}` +
  `App::set_inspector_panel_slots`（默认外皮 `default_inspector_header` /
  `default_inspector_section` 可复用包裹；注册表状态展示不经过 section 插槽）+
  回归测试 + book recipe
- **H6**：新增 `examples/v1_3_showcase`（1.3 新 API 集中演示二进制）

## [1.2.2] - 2026-09-15

### 修复

- **Checkbox / Radio 选中对勾缺失**（`elements/checkbox.rs`）：对勾图标此前仅设路径、
  运行时依赖宿主 `AssetSource` 解析，未配置资源的窗口中画不出，只剩纯色底（黑框）；
  现附带编译期嵌入字节，不依赖宿主资源；`Radio` 复用同一绘制，一并修复

### 新增

- **Select 下拉跟随触发器宽度**：`Popover::match_trigger_width`（默认关闭）+
  `DropdownMenuPopover` 透传 + `PopupMenu` 菜单实体 min/max 宽度同步；
  `Select` 默认开启，弹层卡片与选项高亮均与触发器等宽，普通操作菜单保持内容宽度
- **form / inspector 示例**：表单组件示例（垂直/水平/网格表单、提交校验）；
  元素检查器示例（开关面板、拾取、祖先链树、布局边界展示）
- **window_showcase 自定义标题栏示例**（PR #20）

## [1.2.1] - 2026-09-14

### 修复

- **Sidebar 选中态用错 token**（`components/sidebar.rs`，PR #18）：选中底/文字/hover/角标改用
  `sidebar_accent` 系列（浅色 `#e5e5e5` 底 + `#171717` 字，深色配套值），浅色主题选中行恢复可读

### 新增

- **SidebarItem 自定义选中颜色**：`with_selected_background` / `with_selected_foreground`
  （条目级覆盖，仅作用于本条目；未设置回退主题 token）
- **sidebar 示例**：亮色/暗色切换 + `sidebar_accent` vs `accent` 色板 + 角标与自定义颜色演示

## [1.2.0] - 2026-09-14

### 新增组件

- **Sidebar**：导航侧边栏（条目/选中/折叠图标栏）
- **Select / Combobox / DatePicker / ColorPicker**：下拉选择、可搜索下拉、日历、颜色选择
- **Avatar / Alert / Breadcrumb / Card / Typography / Toggle(+Group)**：基础元素
- **Pagination / Steps / Timeline / Rate / Popconfirm**：导航反馈件
- **AI-chat**（对标 AntDX，`chat/`）：`Prompts`、`Suggestion`、`ThoughtChain`、
  `Attachments` + `FileCard`、`Sources`、`Actions`、`Sender`；
  新增 `Bubble`（左右气泡）、`MessageScroller`（吸底 + 新消息浮标）、`Marker`（时间/未读分隔线）
- **Dock 布局**（`components/dock.rs`）：左/右/底部/中央四区域标签页，标签拖拽跨区、
  关闭/显隐、布局 JSON 持久化
- **Upload**：选择区 + 文件列表 + 进度条，对接平台原生文件对话框（Web 降级）
- **Carousel**：索引切换 + 自动播放 + 循环 + 指示器 + 滑动手势
- **MermaidDiagram**：`flowchart` 子集（LR/TB/RL/BT，矩形/圆角/菱形/圆形/直线箭头/边标签）转 SVG
- **Sidebar 增强**：`SidebarSection` 分组 + 可折叠 + 条目 `badge` 角标
- **Tree**：无需新写（`TreeItem`/`TreeState`/`Tree` 已存在），随 `dialog`/`sidebar` 示例验证可用

### 编辑器与输入

- **编辑器分拆结算**（`input_ui/input/` 表单 + `input_ui/editor/` 编辑器 + `TextCore` 共享核）：
  `EditorState`（包 `Entity<InputState>` 编排外壳 + 大纲缓存）+ `Editor` 组件（复用 `Input` +
  状态行）；`InputMode::CodeEditor` 删除，`TextArea` 补为表单多行；差集透传
  `set_value`/`reveal_*`/`set_read_only`/`set_line_comment_prefix`/`set_highlighter`/
  `goto_symbol`（高亮/写入补刷大纲）；`input/state.rs` 新功能冻结
- **LSP 编辑器侧接线**（`editor/lsp_attach.rs`，拉模型）：`set_completion/diagnostics/hover_provider`
  注入（传输层由应用实现后注入）+ epoch 防抖触发 + 补全弹窗状态同步（`CompletionPopup::on_select`
  点击确认）+   诊断下划线装饰（错误波浪红/警告直线黄）；`editor` 演示页接假 provider 可点；
  `editor` feature 蕴含 `lsp`
- **snippets 最小版**（`editor/snippets.rs`）：`$1`/`${1:缺省}`/`$0` 子集 +
  `Tab`/`Shift-Tab` 跳转 + 补全联动（`insertTextFormat == Snippet` 即展开）；
  占位经隐形装饰集合跟踪（`adjust_for_edit` 保留塌缩点）；`editor` 演示页可点
- **inlay hints**（`editor/inlay_hints.rs`）：`InlayProvider`（默认空）+ 防抖请求 +
  paint 阶段 overlay 灰字绘制（三不：不占布局/不进 Rope/不碰选区，只画可见行）；
  `editor` 演示页可点
- **sticky scroll**（`editor/sticky_scroll.rs`）：大纲范围包含推导嵌套栈 +
  `Editor` 顶栏面包屑（点击走 `goto_symbol`，无大纲不显示）；`Editor::new`
  改接 `EditorState` 实体（大纲/光标/开关一次读齐，不在 `InputState` 上冗余数据）
- **多语言注册表**（`highlight`）：`register_highlighter`/`highlighter_for`
 （注册表优先 → Rust 内置 → 静默降级）+ `EditorState::set_language`（高亮/大纲联动）；
  加新语言三步文档；Rust 之外 grammar 不进；`editor` 演示页可切语言验证降级
- **快捷键用户层**（`keymap/file.rs`）：`load_keymap_json`（注释/尾逗号可写；
  `null` = `NoAction`；未知动作/非法按键/非法谓词报错）+ 设置页 recipe 落地
  （`v1_2_showcase --bin keymap`：JSON 加载应用 + `HotkeyInput` 录制绑定 +
  `bindings_for_action` 回显 + 同键异动作冲突提示）

- **stdio LSP 传输**（`lsp/stdio.rs`）：子进程 spawn + JSON-RPC Content-Length 收发 +
  请求 id 路由 + 通知分发 + `StdioLspClient: LspClient` + stderr 日志透出；
  进程异常退出在途请求全失败、不守护重启；内存 duplex 假服务端单测
- **Minimap**（`editor/minimap.rs`）：缩略文本块 + 可视区高亮 + 点击/拖动跳转 +
  开关（默认关）；纯 overlay 三不；大文档抽样渲染；渲染冒烟单测
- **Vim 模式**（`editor/vim.rs`）：normal/insert/visual 三态 + hjkl/wb/0/$/gg/G 移动 +
  i/a/o/x/dd/yy/p/u 编辑 + vim_mode 上下文谓词 + 状态行指示；默认关；
  模式切换与核心操作单测
- **CodeLens**（`editor/codelens.rs`）：`CodeLensProvider` trait + 行上透镜行 +
  点击回调；overlay 层不挤占滚动；假 provider 演示 + 单测
- **标尺 + 括号彩虹**（`editor/state.rs`）：标尺指定列竖线（可配列数/颜色，默认关）；
  括号彩虹嵌套层级按调色轮着色（默认关，与匹配高亮共存）；各单测
- **JSON + TOML grammar**（`tree_sitter.rs`）：按 M6 三步机制加 JSON + TOML
  （各独立 feature 门）+ 高亮 query + document_symbols + 注册；大纲非空单测
- **extensions + on_edit 表**（`editor/extensions.rs`）：扩展注册表 + 文本变更订阅表；
  注册+触发单测

- **StickyPosition**（`editor/sticky_scroll.rs`）：`StickyPosition::Top`/`Status` 枚举 +
  `set_sticky_position`；面包屑可定位到状态行
- **搜索弹窗**（`components/search_panel.rs`）：`Ctrl+F`/`Ctrl+R` 切换显示，左上浮动定位 +
  `set_show_replace` API
- **Gutter 菜单化**（`editor/gutter.rs`）：单 `menu` provider，右键弹出菜单
  （断点/书签/运行），`capture_any_mouse_down` + `stop_propagation` 抑制编辑器右键菜单
- **布局调试标尺**（`editor/state.rs`）：`chrome_geometry()` 暴露四边界 x
  （gutter/行号/折叠/文本起始），演示页四色竖线浮层辅助定位

- **`cx.debounce` 方法版**：`App` 全局防抖注册表 + key 隔离（`Debouncer` 结构版保留）
- **tree-sitter 后端**（`--features tree-sitter`，默认关，wasm 禁用）：Rust 单语言
  `Highlighter` 实现 + fold 数据源；`InputState::set_highlighter` 接入，
  编辑自动刷新高亮装饰与折叠候选
- **SearchPanel 老版删除**：RenderOnce 版删除约 370 行，`SearchPanelState` 补 `on_close` + `Styled`
- **Input 右键菜单**（`input_ui/context_menu.rs`）：默认菜单（剪切/复制/粘贴/全选/撤销/重做按状态自动禁用）+
  三档定制（总开关/追加保留默认/接管可拼回）+ `InputState` 层同名 builder/`set_*`；
  `editor` 演示页右键开箱即用
- **行操作命令**（`input_ui/line_ops.rs`）：复制/删除/上移下移/注释切换/合并行 6 命令 + 默认键位 +
  `line_comment_prefix` 可配；6 单测
- **键入体验**：自动闭合（环绕/跳过/补对/成对退格，多行默认开）+ 只读模式（用户动作拦截、API 照常写）+
  电缩进（`{` 加级/`{}` 拆行）+ 括号匹配高亮（accent 底色）；各单测
- **导航阅读**：当前行高亮（独立装饰集合，仅多行默认开）+ 符号大纲
  （`Highlighter::document_symbols`，Rust 实现函数/结构体/枚举/Trait/impl/模块/常量/静态）+
  查找接线（`SearchPanelState::attach_editor` 文本同步/自动标黄/默认跳转 + `SearchHighlight` 三色预设）
- **多光标多选区**：`extra_selections`（主选区不动）+ `AddCursorAbove/Below` +
  键入/删除/粘贴/回车扇出编辑 + 并组撤销；选区 path 向量化 + 额外光标 quad
- **撤销语义**：回车打断撤销分组 + 初始内容不进撤销栈
- **补全体验**：光标锚定 + 主题色 + 自动开关 + 键盘接管 + 前缀替换
- **Editor 字号覆盖**：`Editor`/`EditorState` 级别字号设置（builder 直透传 render）
- **搜索实战补齐**（#14）：`TextDecoration` + `TextDecorationCollection` 公开导出（多区间高亮/标黄）+
  `InputState::reveal_offset`/`reveal_range` 只读滚动（不改光标选区）
- **Markdown 扩展**（`rgpui-markdown`）：Callout/脚注定义 + `CodeBlockRenderer` hook +
  块级源码区间（WYSIWYG 定位拼回）+ 解析缓存（Arc 共享，高频重渲染命中）

### 示例

- 新增 `dialog` 示例（Dialog/AlertDialog/焦点陷阱）、`sidebar` 示例
- 新增 `v1_2_showcase` 示例（Dock/组件/chat/Editor/搜索 5 个演示 bin）
- `editor` 演示迁移到 `EditorState`/`Editor`（右键菜单/查找面板/行操作/多光标键位可点；
  原 `search`/`context_menu` 独立演示页并入）

### 修复

- **活动行号背景溢出**（`element.rs`）：活动行的行号背景矩形宽度未减去 gutter 列宽，
  导致右缘越过文本起点遮挡行首 1-2 个字符（宽度 `line_number_width - MARGIN`，
  起点从 `gutter_width` 开始，溢出 `gutter_width - MARGIN` 像素）；修复：宽度减去
  `gutter_width`
- **Popover 未初始化即 panic**：`menu::GlobalState` 读写改懒创建（未调 `menu::init`
  也能开合；键盘绑定仍需 init）；`components` 演示补 `init_all`
- **Combobox 打不开/丢焦点**：聚焦即展开；选中（点击/回车）后回焦输入框；
  打字/退格/聚焦链路 3 单测
- **默认构建门控遗漏**（CI）：`rulers` 布局、`Hsla` 导入、`vim` 上下文变量补
  feature 门；`test-support` 下 `OsStr` 缺 import
- **RenderOnce 组件 id 每帧都变**：`Select`/`Alert`/`Popconfirm`/`Pagination`/
  `Rate`/`Link` 默认 ID 改取调用点（`#[track_caller]`，跨帧稳定，下拉/弹层
  状态存得住；循环内多实例必须显式 `.id()`，`Popconfirm`/`Alert` 等补 `.id()`）
- **Select 选项点不动**：下拉项误用非交互 `Label` 变体（`on_click` 被静默丢弃），
  改 `PopupMenuItem::new`（可交互 `Item`）
- **自定义 gutter 列**（`editor/gutter.rs`）：行号左侧第三列，具名 provider
  注册/开关（`add/remove/set_gutter_provider_enabled` + 列总开关，默认关）+
  paint overlay 固定格绘制；`editor` 演示页 run/断点/书签三 provider 可点
- **中文字符边界 panic 收敛**：全 workspace `SafeStrSlice` 统一收敛 + markdown 代码块 CJK 切片 +
  IME 路径高亮刷新与装饰吸附字符边界
- **自定义标题栏 8 方向拖拽**：边缘/边角拖拽调整窗口大小
- **折叠崩溃与滚动空白**：折叠展开崩溃修复 + 滚动后长文本空白修复
- **Mermaid 走线**：div 全彩渲染（替代单色 SVG 管道）+ 按入边轴走线 + 箭头回偏不压边 + 边标签前景色
- **搜索弹窗标黄不清**：关闭后标黄残留清理
- **Minimap 增强**：还原文形状 + 整条可点拖 + 防穿透误触（仍纯 overlay，默认关）
- **设置页与展示页**：settings 崩溃修复 + 字号缩放行高 + gutter 折叠图标
- **chat 发送者名对齐**：按气泡方向对齐到头像正下方

### 布局整理

- `system/` 子系统目录；15 个公模块同名进目录（路径不变）；
  `chat_ui` → `chat`（`chat_ui` 弃用别名，1.3.0 删除）；`rgpui.rs` 三段式分组注释

## [1.1.1] - 2026-09-06

### 修复

- **WebView 空白**：DComp `CreateTargetForHwnd(hwnd, true)` 把视觉树渲染在所有子 HWND 之上，
  WebView2 从第一天起就被遮挡；改为 `false`（`rgpui-windows/src/directx_renderer.rs`），子 HWND 自然透出
- **WebView 示例**：补 `cx.notify()`（原生窗口否则保持 0×0）、修布局链零高、加百度入口
- **animation 示例坏导入**：`use mestd::time::Duration`（不存在的 crate）→ `std::time::Duration`
- **跨 crate 资产引用失效**：`animation`、`desktop_pet_3d`、`image_loading` 改指 `image_showcase/assets/`

### 变更

- **发布流程除环**：删 `rgpui-macros → rgpui` 测试期 dev 依赖（3 个集成测试搬到 `rgpui/tests/`，
  消费方已有正向依赖）、删 `rgpui → rgpui-web` 未使用的 wasm dev 依赖；
  此后发版无需临时注释 dev 依赖，按拓扑顺序 publish 即可
- **WebView 后端**：停更的 `lb-wry` fork → 上游 `wry 0.56.1`（API 兼容，零代码改动）
- **示例合并**：62 → 45 个 crate（`image_showcase` / `window_showcase` / `text_showcase` /
  `list_showcase` / `overlay_showcase` / `tray` 双 binary，一 crate 多 binary，行为零变化）
- **示例文档**：全部 45 个示例补 `README.md`（演示说明 + 运行命令）
- **CI**：`concurrency` group，同一分支 push + PR 只跑一次

## [1.1.0] - 2026-09-04

### 新增

#### v1.1.0-alpha — API 增强
- **push_notification**：App 级通知便捷 API
- **init_all**：统一初始化所有子系统
- **minimize_to_tray**：隐藏所有窗口到托盘
- **全局窗口管理**：show_all_windows / hide_all_windows / minimize_all_windows
- **SearchPanel**：搜索替换面板组件
- **rgpui-webview**：WebView 已并入核心（feature `webview` 门控）

#### v1.1.0-beta — 编辑器核心能力
- **LSP 核心 trait**：LspClient trait（15 个方法）+ 补全/悬停/定义/诊断/语义高亮子系统
- **语法高亮 trait**：Highlighter trait + HighlightStyleResolver
- **StatusBar 组件**：状态栏组件
- **AsyncFileLoader**：大文件异步加载（流式进度 + 取消支持）
- **CompletionPopup**：LSP 补全弹窗 UI
- **DiagnosticMarkers**：LSP 诊断标记组件

#### v1.1.0-rc — 桌面应用增强
- **FileWatcher**：文件监视 API（FileWatcher/FileEvent/FileWatcherConfig）
- **ConfigStore**：配置持久化 API（ConfigStore/加载/保存/监听）
- **Chat UI**：聊天消息组件（ChatView/Message/MessageGroup）
- **FPS HUD**：性能监控浮层（FpsHud/FpsHudState/CPU/内存监控）

#### v1.1.0 — 高级功能
- **Tab 拖拽排序**：TabDragDrop/TabDragState/TabDragEvent
- **国际化支持**：I18nManager/I18nText/PluralRule
- **主题热重载**：ThemeWatcher/ThemeEvent/ThemeManager
- **块级渲染**：BlockRenderer/BlockElement/BlockType
- **虚拟滚动**：VirtualScroll/VirtualScrollList/VirtualScrollConfig
- **源码映射**：SourceMap/BidirectionalSourceMap/SourceLocation
- **Markdown 插件**：MarkdownPlugin/PluginManager/MarkdownRenderer

## [1.0.2] - 2026-09-03

### 修复

- **修复 debug 模式 STATUS_ACCESS_VIOLATION 崩溃**：还原 `D3D_COMPILE_STANDARD_FILE_INCLUDE` 的 `transmute_copy` 为 `transmute`，修复 D3DCompileFromFile include handler 指针错误导致的崩溃（regression from `f6646c6`）
- **禁用 debug 模式 D3D11 调试层**：避免调试层初始化失败导致的栈溢出

### 变更

- **wgpu 29 → 30 升级**：适配 `present()` → `drop(frame)`、`VertexState::buffers` 包装、`color_space` 等 breaking changes
- **scenekit 集成**：rgpui-3d 从 scenix 迁移到 scenekit（已发布 crates.io 0.1.0）
- **examples 合并入根 workspace**：消除嵌套 workspace，统一依赖管理

## [1.0.1] - 2026-08-31

### 新增

#### 核心框架
- GPU 加速渲染引擎（wgpu 后端），支持 Direct3D 12、Metal、Vulkan、WebGPU
- 跨平台窗口管理（Windows、macOS、Linux X11/Wayland、Web/WASM）
- 响应式元素系统（Entity-Component 架构，支持状态管理和动画）
- 文本渲染系统（HarfBuzz 排版 + GPU 渲染，支持亚像素渲染）
- 焦点管理、键盘快捷键绑定系统

#### 组件库
- 基础组件：Button、Checkbox、Radio、Switch、Slider、Spinner、Badge、Tag、Separator、Tooltip、Icon
- 表单组件：Form、Field、FieldBuilder、Input、MaskedInput、NumberInput、PasswordInput、TextArea
- 菜单组件：PopupMenu、ContextMenu、DropdownMenu、Menu、MenuBar、MenuItem、HoverCard、Notification、Toast
- 对话框组件：Dialog、AlertDialog、FocusTrapElement
- 列表组件：List、VirtualList
- 表格组件：Table、DataTable
- 标签页组件：Tab、TabBar、Accordion、Collapsible
- 标题栏组件：TitleBar、WindowBorder
- 滚动组件：Scrollable、Scrollbar、ScrollHandle
- 动画系统：13 种动画组件、Spring、KeyframeAnimation
- 手势检测：TapGesture、LongPressGesture、PanGesture、SwipeGesture
- 滚动物理引擎

#### 系统集成
- 系统托盘（图标、右键菜单、窗口隐藏/恢复）
- 全局系统快捷键
- 开机自启动
- 系统通知
- 剪贴板（含 Linux Primary Selection、macOS Find Pasteboard）
- 凭据管理（系统密钥链集成）
- 屏幕捕获（feature-gated: `scap`/`screen-capture`）
- 电源管理（休眠阻止、系统唤醒、空闲时间检测）
- 网络状态监控
- 媒体键事件
- 生物识别（指纹/面容 ID）
- 辅助功能（accesskit 集成）

#### Windows 特有
- Mica/Acrylic 毛玻璃材质
- 鼠标穿透（NCHITTEST 实现）
- 自动启动（注册表）
- 窗口扩展样式管理

#### macOS 特有
- 标签页管理（窗口标签页分组）
- 红绿灯按钮位置自定义
- Dock 徽标
- 系统字符面板

#### Linux 特有
- X11/Wayland 双后端
- CSD（客户端装饰）
- Wayland layer-shell（独占区域、输入区域）
- 主选择区剪贴板

#### Web/WASM
- 纯 Canvas 渲染后端
- DOM 覆盖层（feature-gated: `dom-backend`），支持文本选择/复制
- Trunk 开发服务器集成

#### 扩展库
- Markdown 渲染（`rgpui-markdown`，基于 pulldown-cmark）
- 3D 渲染支持（`rgpui-3d`，OpenGL/wgpu）
- 终端组件（`rgpui-term`）
- 图表组件（feature-gated: `charts`）
- 特效组件（feature-gated: `effects`）
- 二维码生成（feature-gated: `qr-code`）
- Tokio 异步运行时集成（feature-gated: `tokio`）

#### 开发工具
- 过程宏（`#[derive(Render, Context)]`）
- 测试框架（`test` 模块，支持渲染快照测试）
- 8 章教程文档（`docs/rgpui-book/`）
- 组件整合指南和迁移文档
