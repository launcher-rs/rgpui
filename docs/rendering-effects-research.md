# rgpui 渲染特效增强研究与性能评估

> 对应分支：`feat/rgpui-render`。目标：在 `rgpui` 现有界面渲染能力之上，验证「矢量 SVG 特效」的工程可行性，并评估 Glow / Blur / Shader / 粒子 / Lottie / 动图位图等 SVG 之外的技术路线与性能代价，作为新 crate [`rgpui-render`](../crates/rgpui-render/README.md) 的设计依据。

## 1. 结论摘要

1. **不要把特效塞进现有 `Svg` 元素**。`rgpui::elements::svg::Svg` 走的是「CPU 解析 usvg → resvg 光栅化成单色 alpha mask → 放进 sprite atlas → GPU 用 `MonochromeSprite` 染色」的链路，天然只能单色，无法表现多色渐变、发光、流光；重绘还会触发 CPU 光栅化。
2. **特效层做成独立的 `rgpui-render` crate，建在 `rgpui` 公开的 GPU 路径图元上**：`PathBuilder`/`Path`/`Window::paint_path` 把路径瓦片与曲线上传 GPU，着色器逐像素计算覆盖度并按 `Background` 取色，已原生支持最多 4 个停止点的线性 / 径向 / 锥形渐变。`rgpui-render` 在自身内部实现了矢量路径元素 `SvgPath`（渐变填充与描边、单路径合并、轮廓发光）与动画构建器 `AnimatedSvg`（流光、呼吸、高光扫过），**不向核心添加任何组件或 API**；核心 `SVGRenderer` 保持原样，仅修复立方贝塞尔首控制点丢失。
3. **特效全部是矢量 / GPU 路径，不依赖序列帧**：缩放不失真；动画每帧只重算渐变停止点、角度与发光强度，不做 CPU 位图光栅化。
4. **SVG 之外的动图方案中，投入产出比最高的顺序是**：
   - 复用已有能力：`img()` 已经支持 GIF 与动画 WebP，本分支也已把 `png` / `image` 的 `ApngDecoder` 接入 `ImageFormat::Png` 分支（APNG 与 GIF / WebP 走同一多帧 `RenderImage` 模型，含坏帧跳过与全坏报错）。
   - 低风险增量：GPU 后处理 Glow / Blur、自定义 Shader 通道、实例化粒子。
   - 中期：基于自有路径渲染器实现 **Lottie 子集**（形状层 / 渐变 / 描边 / 修剪路径），或待依赖可离线拉取后接入完整 Lottie / Rive。
5. **性能结论（含 `criterion` 实测基线，见 §5.4）**：
   - 单色静态图标仍应优先用 `Svg`（CPU 只光栅化一次进 atlas，之后是 GPU 四边形）；渐变/多色/矢量特效用 `SvgPath` / `AnimatedSvg`。
   - 发光当前用多层圆角描边叠加近似，是主要 GPU overdraw 与每帧 CPU 路径构建来源；发光半径大、数量多时需降级到 RTT + 模糊后处理，或用 `GlowQuality` 降档。
   - 已完成 **P1 优化**：`AnimatedSvg` 渲染时解析一次，并按布局尺寸跨帧缓存预构建的填充/描边/发光层路径（布局变化才重建，动画帧零解析、零描边展开）；`SvgGlow` 新增 `layers`（1..=16）与 `GlowQuality::{Low, Medium, High}`（4/8/12 层），透明度按层数归一化。**P0 增量**：静态 `SvgPath` 有了跨元素两级 LRU 缓存、画刷模型补齐径向/锥形与 >4 停止点分段线性渐变、`criterion` 基准已落地。更长期的激进规划见 [`rgpui-render-roadmap.md`](rgpui-render-roadmap.md)。

## 2. 现状与问题拆解

### 2.1 既有两条 SVG 渲染链路

| 链路 | 入口 | 核心实现 | 着色能力 | 成本特征 |
|------|------|----------|----------|----------|
| 单色 alpha mask | `elements::svg::Svg`（`Icon` 等复用） | `usvg` 解析 → `resvg::render` 到 tiny-skia Pixmap → alpha mask 写入 `SpriteAtlas` → `MonochromeSprite` | 仅单色（`color: Hsla`） | CPU 光栅化一次（2× 超采样），按尺寸缓存；之后纯 GPU 精灵，`Transformation` / `TimedTransformation` 变换几乎零成本 |
| GPU 路径管线 | `rgpui-render::svg::SvgPath` → `Window::paint_path` | SVG path 子集解析 → `PathBuilder`（lyon）→ `Path` 分桶瓦片 → 场景 `PathPaint` / `PathCurve` / `PathTile` GPU 数组 → 片元着色器（Slug 风格逐像素环绕数） | 纯色或线性/径向/锥形渐变（≤4 停止点），支持描边 | GPU 逐像素计算覆盖度与渐变；CPU 每次绘制需路径构建与分桶，无位图重绘 |

结论很直接：**`Svg` 不适合表现渐变与发光**（颜色信息在光栅化阶段就丢了），而**路径管线本来就带渐变着色器**，只是此前没有把渐变、描边、发光的组件 API 和动画组合暴露出来。因此本次增强选择在路径管线上做加法——但把加法放在独立 crate `rgpui-render` 里，而不是继续膨胀核心 `SVGRenderer`，这样核心保持精简，也允许其他人按同样方式编写更多增强库（见 `docs/extension-crates-guide.md`）。

### 2.2 跨后端差异（必须如实说明）

- Windows（D3D11 / HLSL `shaders.hlsl`）、Linux（wgpu / WGSL `shaders.wgsl`）、TUI（`rgpui-tui/src/background.rs` CPU 采样，实际显示为文本/块）支持完整的 4 停止点线性 / 径向 / 锥形渐变。
- macOS Metal（`shaders.metal`）目前只取前两个停止点做线性渐变，不支持径向 / 锥形；品牌渐变（3 个停止点）在 macOS 上会表现为首尾两色的线性过渡。macOS 代码当前无真机验证，不在本次承诺范围，但 API 行为一致。
- DOM 后端回退（`rgpui-render` 的 `dom-backend` feature，需同步开启 `rgpui/dom-backend`）：`SvgPath` 用 `<img src="data:image/svg+xml;base64,...">` 输出等价 SVG，支持纯色 / `<linearGradient>`（完整停止点列表）/ `<radialGradient>` 与 `feGaussianBlur` 发光，锥形渐变退化为沿 `angle_offset` 的线性渐变；核心 `SVGRenderer` 仍有自己的纯色 DOM 回退。

## 3. 本分支落地内容

### 3.1 核心 `crates/rgpui/src/components/svg_renderer.rs`（保持精简）

- 不新增任何公开 API、不引入特效逻辑；只做一处正确性修复：`C` 命令此前丢弃了第一个控制点（误用 `curve_to` 二次曲线），改为 `cubic_bezier_to(end, cp1, cp2)`。
- 核心既有 `SVGRenderer`（纯色填充/描边）与 `Svg` 元素保持原有职责与实现，复杂度不增加。

### 3.2 独立增强库 `crates/rgpui-render`

定位为 **rgpui 的高级渲染扩展层**（与 `rgpui` 界面层、`rgpui-3d` 三维层并列），依赖方向只有 `应用 → rgpui-render → rgpui`，只用核心公开的 `canvas` / `PathBuilder` / `Window::paint_path` / `Background` / `with_animation` / 主题接口。模块结构：

- `svg/paint.rs`：`LinearGradientSpec`（保留角度与停止点，最多 16 个；`brand()` 即 `315° #00A5F8 → #4914FF → #9010F5`）、`RadialGradientSpec`（中心/半径归一化坐标 + ≤4 停止点）、`ConicGradientSpec`（中心 + 起始角 + ≤4 停止点）、`SvgPaint`（本 crate 自有的 `Solid / Linear / Radial / Conic` 画刷模型，便于动画重建与 DOM 序列化）。线性渐变超过单次着色器上限 4 个停止点且位置严格递增时，`linear_gradient_segments` 将其拆成每段 ≤4 点的多段绘制：中间段起点前透明淡入、终点后透明淡出（`delta = min_gap * 0.1`，钳制 `1e-4..=1e-2`），后一段按顺序覆盖前一段的淡出区；首段在起点前、末段在终点后保持不透明纯色。位置非严格递增（硬切换）时退化为单次 4 点绘制。
- `svg/renderer.rs`：
  - 自带 SVG path 子集解析（`M/L/H/V/C/Q/Z`）与单路径构建：多子路径合并为一条 `Path`（单次 `paint_path`）；填充自动闭合开放子路径，描边保留显式 `Z`；`H`/`V` 用 `NaN` 占位在构建时取当前坐标；各向同性缩放取 `min(scale_x, scale_y)` 并居中；
  - `SvgGlow { color, radius, intensity, layers }`：`glow_layer_specs` 生成 4/8/12 层（`GlowQuality::Low/Medium/High`，或 `with_layers(1..=16)` 自定义）由宽到窄的圆角描边（最宽 `2 × radius`，每层基础 alpha = `0.10 × 8 / layers`，绘制时再乘强度），由外向内叠加近似高斯衰减；渲染顺序为发光层 → 描边 → 填充；
  - 路径缓存：`SvgGeometry` 解析结果共享，填充/描边/描边画刷均按 `backgrounds()` 逐段绘制（描边同样支持多段线性渐变）；
  - `svg/cache.rs` 两级全局 LRU（容量各 64，命中复用 `Arc`）：解析缓存键 `(path, view_box)` → `SvgGeometry`；构建缓存键 `(path, view_box, bounds, stroke_width, 发光半径/层数, 填充/描边/发光位标记)` → `Arc<PreparedPaths>`。静态 `SvgPath` 未注入实例缓存时走全局缓存，父组件重渲染不重复解析/构建；`AnimatedSvg` 仍用自持 `PathBuildCache` 按实例布局缓存，但首次解析复用全局解析缓存；
  - `SvgPath`（`#[derive(IntoElement)]`）：`new(path_data)`、`view_box`、`fill(impl Into<SvgPaint>)`、`no_fill()`、`stroke(...)`、`stroke_width`、`glow`、`glow_style`、`glow_intensity`；DOM 回退输出等价 SVG（`<linearGradient>` / `<radialGradient>` + `feGaussianBlur`）。
- 动图格式接线（核心 `crates/rgpui`）：新增 `src/image_frames.rs`（`decode_apng_frames`：`PngDecoder::is_apng()` 判定，`apng()?.into_frames()` 逐帧 RGBA→BGRA，跳过坏帧；全部帧失败时报错）；`elements/img.rs` 的 `ImageFormat::Png` 分支与 `platform.rs` 的 `Image::to_image_data` 共用该入口，非 APNG 仍走原有单帧解码，多帧 APNG 与 GIF / 动画 WebP 一样得到多帧 `RenderImage`。
- `svg/animated.rs`：`AnimatedSvg` 流式动画构建器：
  - `gradient(spec)` / `fill(color)` / `no_fill()` / `stroke(color)` / `stroke_width(w)` / `glow(color, radius)` / `glow_style(...)`；
  - `.flow()`：周期内渐变角度旋转 360°（流光）；
  - `.pulse()`：发光强度在 `0.35 × intensity` 与 `intensity` 间余弦呼吸；
  - `.sheen(highlight)` + `.sheen_angle(deg)`：4 停止点线性渐变形成高光带，相位 0→1 从一端扫到另一端；
  - `.cycle(Duration)`：默认 4s，所有效果共用同一周期；`.id(SharedString)` 作为动画状态键，未指定时按配置哈希生成稳定 `ElementId`；
  - 动画接入：`Animation::new(cycle).repeat_synced()` + `with_animation` 与全局合成时钟锁相；`App::reduce_motion()` 开启时静态呈现，不请求动画帧；周期为 0 或未启用任何动态效果时直接静态输出，不注册动画。
  - 性能：`SvgFrameConfig` 持有跨帧 `SvgGeometry`（解析一次）与 `PathBuildCache`（按布局缓存填充/描边/各发光层轮廓）；每帧只重算渐变角度、高光停止点与发光强度；`SvgGlow::with_quality`/`with_layers` 可调层数（4/8/12 或 1..=16）。
- `gpu/{mod.rs, backend.rs}`（默认 `gpu` feature）：`GpuContext` / `GpuTexture` 统一 GPU 扩展入口。`GpuContext::from_window` 在绘制阶段经 `Window::with_render_device` 借到窗口设备并识别类型：Windows 从 `WindowsRenderDevice` 克隆 D3D11 设备/即时上下文，创建 `DXGI_FORMAT_B8G8R8A8_UNORM` 采样纹理 + CPU 可写 staging（`upload_rgba` 逐行 RGBA→BGRA 后 `CopySubresourceRegion`），帧以 `SharedTextureFrame::new_local_texture` 走同设备 local 快路径；Linux/Android 从 `WgpuRenderDevice` 克隆 `Arc<Device>/Arc<Queue>`，创建 `Rgba8Unorm` 纹理、`queue.write_texture` 写入并包装为 `WgpuTextureFrame`；其它平台 `from_window` 返回 `None`。`GpuTexture::paint` 先登记 `release_surface_after_present` 保活再 `paint_surface(bounds, surface_source())`，防帧在 GPU 采样完成前释放。示例：`cargo run -p rgpui-render --example gpu_checkerboard`（192×144 滚动棋盘格 + 高亮竖条，Windows 实机截图确认；wgpu 路径有无头端到端单测；macOS/iOS/Web/TUI 降级文案）。
- `anim/{timeline.rs, player.rs}`：关键帧时间轴运行时。`TrackId`/`EventId` newtype 键、`Easing`（复用核心 `rgpui::animation::easings`、`Easing::spring` 预采样核心 `Spring` 解析解）、`Value::{Float, Point, Color}`（RGBA 空间插值）、`Keyframe`/`Track`/`Tween`/`Timeline`（`then`/`sequence`/`parallel`/`delay`/`event`）、`Frame` 采样与 `events_between` 跨边界补发；`TimelinePlayer` 逐帧构建任意 `IntoElement` 并回调事件，`TimelineBind` 直接在既有元素上改属性，二者均走核心 `AnimationExt::with_animation` 以遵循 `reduce_motion()`。配套 `SvgPath::transform(SvgTransform)` 提供视口坐标系内的平移/缩放/旋转（归入全局与实例路径缓存键，DOM 回退输出 `<g transform>`）。示例 `cargo run -p rgpui-render --example anim_timeline` 已实机运行截图确认（品牌 R 的 Spring 弹入/旋转/变色 + 普通 `div` 卡片并行轨道与事件文本）。
- 示例：`cargo run -p rgpui-render --example svg_effects`，六张卡片分别演示品牌渐变 + 柔光、流光 + 发光呼吸、高光扫过、描边光晕呼吸、径向渐变 + 柔光与锥形渐变 + 柔光（已实机运行截图确认效果）。

**为什么单独成库**：特效的解析、画刷模型、发光分层、动画编排和 DOM 序列化都留在 `rgpui-render` 内；`rgpui` 核心不需要知道它的存在，应用按需引入依赖即可。其他团队可以照同样边界编写 `rgpui-*` 增强库，不会互相阻塞，也不把实验性 API 固化进核心。编写方法见 `docs/extension-crates-guide.md`。

## 4. SVG 之外的渲染 / 动画技术评估

### 4.1 视觉特效

| 技术 | 做法 | 优点 | 代价 / 风险 | 建议 |
|------|------|------|-------------|------|
| 多层描边近似发光（已落地） | 8 层同路径圆角描边叠加 | 不需要 RTT / 多 pass；跨后端一致；DOM 可回退 `feGaussianBlur` | 每层重新展开描边轮廓 → CPU 与 overdraw 线性增长；衰减是分段近似 | 作为默认轻量方案；提供层数/质量档位 |
| RTT + 高斯模糊（Glow / Blur） | 把元素（路径或文本）渲染到离屏纹理 → 可分离高斯 / Kawase 模糊 → 加色混合回主目标 | 真正的平滑高斯光晕；一次模糊可复用于多个图层；可做毛玻璃 | 需扩展渲染器离屏 target 管理与合成 pass；显存与带宽成本随半径增长；各后端 shader 都要实现 | **部分落地**：`effects::EffectChain` 已提供 RGBA8 缓冲池、盒式近似高斯模糊与 Bloom 并经 `GpuContext` 呈现；`SvgPath` 自动重定向 RTT 需核心离屏 target，待补 |
| 自定义 Shader 特效 | 暴露后处理/材质 WGSL/HLSL 入口，uniform 驱动 | 最自由：溶解、故障、噪声、热浪、霓虹等 | 平台 shader 需三端维护；API 稳定性与安全边界 | P2，先做片段着色器的“效果槽”而非任意管线 |
| 渐变扩展 | 核心路径着色器已支持 4 停止点线性/径向/锥形；`rgpui-render` 已暴露纯色/线性/径向/锥形画刷，线性 >4 停止点分段或退化处理 | 零额外 pass；逐像素精度 | Metal 仅 2 停止点；超过 4 停止点需分段（线性已分段）或 RTT；径向/锥形暂限 4 停止点 | 径向/锥形与多段线性已落地；P1 补齐 Metal 径向/锥形与径向多段（需先改核心 shader） |

### 4.2 动画与交互内容

| 方案 | 代表 | 体积 / 压缩 | 透明通道 | 矢量缩放 | 表达力 | 解码 / 运行时成本 | 现状与结论 |
|------|------|-------------|----------|----------|--------|-------------------|------------|
| 声明式 SVG + 路径特效 | 本分支 `rgpui-render::svg::AnimatedSvg` | 极小（纯路径字符串） | 任意 | 无损 | 渐变/描边/流光/发光/呼吸等 UI 动效 | 极低：GPU 路径绘制，无逐帧位图 | **已落地**；适合 Logo、状态指示、标题栏 |
| 光栅动图 GIF | `img()` 已支持 | 大（256 色、LZW） | 1-bit 抖动 | 差 | 逐帧位图 | 解码全帧到内存；GPU 精灵按帧切换 | 已可用但不推荐做主视觉；适合表情/小贴图 |
| 动画 WebP | `img()` 已支持 | 小 | 8-bit alpha | 差 | 逐帧位图 + 帧内混合 | 解码为多帧 `RenderImage`，显存 = 帧数 × 帧面积 | **推荐**作为现成位图动图格式 |
| APNG | 解码器已在依赖树（`png` / `image` 的 `ApngDecoder` 实现 `AnimationDecoder`） | 中 | 8-bit alpha | 差 | 逐帧位图 | 同上 | **已接入**：`ImageFormat::Png` 判定 `is_apng()` 后逐帧解码为多帧 `RenderImage`（坏帧跳过、全坏报错），与 GIF / WebP 同一模型；无需新依赖 |
| AVIF 序列 | `image` 默认未开 avif 特性 | 小 | 支持 | 差 | 逐帧位图 | 解码慢、依赖重（rav1e/dav1d 链） | 暂不默认开启 |
| 帧序列 / Sprite Sheet | `rgpui-character` + `RenderImage` 多帧 | 取决于编码 | 支持 | 差 | 任意 | 显存 = 总帧面积；可打包 atlas | 适合小游戏与角色动画；工具链需图集打包 |
| Lottie / dotLottie | 需新依赖（rlottie / velato / 自研子集） | 很小（JSON + 资源） | 支持 | 矢量 | 高：关键帧、形状层、遮罩、表达式 | CPU 解析 + 每帧重建路径/矩阵，需缓存；目前离线缓存无合适 crate | **P2 中期**：先做 shapes/stroke/gradient/trim 子集，复用本路径管线 |
| Rive | `.riv` + runtime | 小 | 支持 | 矢量 + 状态机 | 很高：交互状态机 | 需引入 runtime / 绑定；生态偏 C++ | 远期评估，不作为 v1 目标 |
| Spine | 2D 骨骼动画 | 中 | 支持 | 位图/网格变形 | 高（游戏向） | 需 runtime 与蒙皮网格渲染 | 与 `rgpui-3d`/小游戏方向协同，远期 |
| 视频（带 alpha） | VP9/AV1 alpha WebM | 大 | 支持（VP9 alpha） | 差 | 任意 | 解码器重、平台差异大 | 不推荐；仅大屏背景视频可考虑 |
| CSS / SMIL | —— | —— | —— | —— | 中 | 依赖浏览器 / DOM 后端，原生窗口不适用 | 仅 DOM 后端可借助，非跨平台方案 |

**评估结论**：

- 对 UI 动效（Logo、图标、状态、装饰），**矢量路径 + 程序化着色器**在体积、缩放与交互性上全面优于位图动图；Lottie 只是“设计师用 AE 产出矢量动画”的补充，不是替代。
- 对位图动图，现有 `img()` 的 GIF / WebP 已覆盖主要需求；APNG 本分支已接线（复用 `ApngDecoder`，无需新依赖）；不建议引入 AVIF 序列与视频。
- Lottie 的长期价值最高，但受离线依赖约束，短期应以“子集渲染器 + 复用现有路径管线”的方式推进。

## 5. 性能评估

### 5.1 成本模型（按阶段）

| 阶段 | 静态 `Svg`（单色） | `AnimatedSvg`（路径特效） |
|------|--------------------|---------------------------|
| 解析 | `usvg` 完整 SVG 解析（首次 / 缓存未命中） | `parse_svg_path` 轻量解析；**仅 `AnimatedSvg` 渲染时一次**，跨帧共享 |
| 几何构建 | `resvg` 光栅化（CPU，含抗锯齿、渐变、滤镜） | `build_svg_path`：每层发光 + 描边 + 填充各一次 `PathBuilder`；**按布局缓存**，仅首次/布局变化执行 |
| 分桶 | 无 | `PaintedPath::new` → `Path::bin(scale_factor)`，按瓦片裁剪曲线；仍每帧执行（核心侧，P2） |
| 上传 | 无（首次写入 atlas） | 每帧把 `PathPaint`/`PathCurve`/`PathTile` 写入场景数组并上传 GPU |
| GPU 绘制 | 1 个 `MonochromeSprite`（四边形，纹理采样） | 每条路径 1 次覆盖度着色器绘制：逐像素遍历所在瓦片的曲线计算环绕数，并求值渐变 |
| 每帧 CPU 重算 | 无（仅变换矩阵） | 渐变停止点、角度、发光强度、分桶（路径解析与描边轮廓已跨帧缓存） |
| 内存 | atlas 中一块 2× 尺寸 alpha 位图 | 曲线 / 瓦片数组（与路径复杂度成正比），无位图 |

**选型规则**：

1. 单色静态图标 / 简单 logo（可用 `Svg` 表达的）→ 继续用 `Svg` / `Icon`：CPU 光栅化一次、之后纯精灵绘制，成本最低。
2. 需要多色、渐变、发光、扫光、呼吸等效果 → `rgpui-render` 的 `SvgPath` / `AnimatedSvg`。其 GPU 成本随**屏幕面积 × 路径曲线数 × 绘制层数**增长，而非随位图分辨率增长；小尺寸 UI 元素（几十到几百像素）成本很低。
3. 大面积（接近全屏）且高曲线上限的路径 + 大半径发光 → 当前多层描边方案可能出现明显 overdraw，应等待 RTT 模糊或降低发光层数。

### 5.2 已识别的开销点与优化优先级

| 优先级 | 开销点 | 说明 | 优化方向 |
|--------|--------|------|----------|
| ~~P1~~ 已完 | `AnimatedSvg` 每帧重复解析与构建 | 解析与路径构建已跨帧缓存；`SvgFrameConfig` 持有 `SvgGeometry` + `PathBuildCache` | 已落地；后续可预建 `Background` 渐变、复用画刷对象 |
| ~~P1~~ 已完 | 发光层数固定 8 层 | 已支持 `GlowQuality`（4/8/12）与 `with_layers(1..=16)`，透明度按层数归一化 | 已落地；可由场景/半径自动选档 |
| P1 | 渐变每帧重新构造 `Background` | 流光每帧经 `SvgPaint::backgrounds()` 重建 `Vec<Background>`（线性 >4 停止点时每段多一次绘制）；成本低但可避免 | 缓存 `Background` 数组（按角度/相位槽位复用），多段渐变可合并到单次 shader 后消除 |
| P2 | `Path::bin` 每帧重做 | 动画里路径几何未变、仅样式/发光强度变化，但核心 `PaintedPath::new` 仍每帧分桶 | 若核心愿意暴露共享分桶结果（`PathTiles` 缓存）可消除；当前不改核心 |
| ~~P2~~ 已完 | 静态 `SvgPath` 重渲染时重复解析 | 父组件重渲染会重建元素并重新解析/构建（无 `WithAnimation` 持有时） | 已落地：全局两级 LRU（解析缓存 + 构建缓存，容量各 64，`Arc` 共享），`AnimatedSvg` 首次解析也复用解析缓存 |
| P2 | Metal 渐变能力不足 | 仅前 2 停止点线性 | 补齐径向 / 锥形 / 多停止点 shader |

> 其中「解析与路径构建缓存」「发光质量档位」已在本分支落地，并有单测验证缓存命中与层数归一化；第二轮补齐了 `criterion` 基准（§5.4）以及静态元素跨元素缓存、径向/锥形/多段渐变与 APNG 接线。更长期、更激进的 2D 运行时与小游戏支持规划见 [`rgpui-render-roadmap.md`](rgpui-render-roadmap.md)。

> 仍需真机 GPU 帧时间（`criterion` 目前只覆盖 CPU 侧解析/构建/缓存与无头窗口帧 CPU 开销），后续补：
> - 场景 A：单个 `AnimatedSvg`（品牌 R，190×170，8 层发光），静止 vs 动画；
> - 场景 B：同屏 20 个动画 Logo（压力）；
> - 场景 C：静态 `Svg` 对照；
> - 指标：帧 CPU 时间（`Scene` 构建 + 分桶）、GPU 帧时间、每帧绘制调用数、峰值内存；TUI 除外。

### 5.3 与位图动图的性能对比

- 位图动图（GIF / WebP / APNG）：解码后每帧都是 RGBA 纹理，显存 = 帧数 × 宽 × 高 × 4；播放几乎零 CPU/GPU 计算（一次纹理采样），但高分辨率、多帧时显存与解码时间显著，缩放会糊。
- 矢量特效：显存只有路径与瓦片数组，远小于多帧位图；CPU 每帧有路径构建与分桶成本，GPU 有覆盖度计算成本。对 100–300px 的 UI 元素，两者都能轻松跑满 60fps；对全屏内容，位图更省 GPU。
- 流光 / 扫光 / 发光呼吸这类“参数化动效”天然适合矢量；复杂逐帧手绘动画（角色、表情）适合位图或 Lottie。

### 5.4 基准实测基线（criterion）

运行方式：`cargo bench -p rgpui-render --features bench-internals --bench svg --offline`（`bench-internals` 为 `#[doc(hidden)]` 非稳定钩子，仅用于隔离测量内部函数）。环境：Windows x64、release profile、20 samples / 1s 测量，无头 `TestAppContext` 模拟窗口；**不包含真实 GPU 光栅化时间**。测量对象：品牌 R path（`assets/logo.svg` 同源，视口 512×461，元素 190×170）。

| 基准 | 实测 | 说明 |
|------|------|------|
| `svg/parse` | 5.17 µs | 原始 path 字符串解析为命令列表 |
| `svg/cache/parse_hit` | 99.2 ns | 全局解析缓存（LRU 64）命中，约比解析快 52× |
| `svg/build/fill+stroke` | 16.0 µs | 填充 + 描边路径构建（`PathBuilder`/lyon），无发光 |
| `svg/build/fill+stroke+glow8` | 151 µs | 8 层发光 + 填充 + 描边，约 9.4× 无发光 |
| `svg/build/fill+stroke+glow12` | 214 µs | 12 层发光，8→12 层约 +11.5 µs/层，近似线性 |
| `svg/cache/paths_hit` | 81.7 ns | 全局构建缓存（LRU 64）命中，约比重新构建快 1850× |
| `svg/frame/static_svgpath` | 268 µs | 无头窗口完整 CPU 帧：布局 + 元素构建 + `paint_path` + `Path::bin` 分桶 + 场景写入（品牌渐变 + 12 层发光） |
| `svg/frame/static_svgpath_warm` | 268 µs | 同上，纯描边 + 12 层发光热路径 |
| `svg/frame/animated_config` | 136 ns | 动画帧重建 `SvgFrameConfig`（旋转渐变画刷、脉冲强度、`SvgPath` 配置） |

读数结论：

1. 解析与几何构建在缓存命中后都降到百纳秒级（~80–100 ns），静态元素反复重渲染的解析/构建开销可忽略；带 8–12 层发光的冷构建也只有 ~0.15–0.21 ms。
2. 无头窗口一帧的 CPU 成本（~268 µs）已**完全落在核心侧 `paint_path` / 路径分桶与场景数组写入**，与是否命中本 crate 几何缓存无关——印证 §5.2 中「`Path::bin` 每帧重做」是下一个最值得改的核心侧开销点。
3. 发光层数是冷构建与 GPU overdraw 的主要线性因子，7 项里 `GlowQuality` 降档（12→4 层）可直接按比例省构建与填充率，适合小尺寸/批量元素。
4. 尚未覆盖：真实 GPU 帧时间、20 个同屏动画元素压力、静态 `Svg` 对照与 TUI，待后续补充。

### 5.5 `rgpui-render` 综合基准（`benches/render.rs`）

运行方式：`cargo bench -p rgpui-render --bench render --offline`。环境：Windows x64、release profile、短时测量（10 samples，数字仅用于提交间纵向对比，受短时采样抖动影响）；全部输入程序化生成、结果确定，不依赖窗口、GPU 设备或外部资源文件，**不包含真实 GPU 光栅化与呈现时间**。

| 基准 | 实测（约） | 说明 |
|------|-----------|------|
| `effects/blur/256x192` | 5.6 ms | 可分离盒式近似高斯，`BlurQuality::Balanced` |
| `effects/bloom/256x192` | 7.1 ms | 亮部提取 + 模糊 + 叠加 |
| `effects/dissolve/256x192` | 0.47 ms | 确定性噪点溶解转场 + 边缘发光带 |
| `effects/chain/bloom_grade_tonemap_vignette` | 19 ms | Bloom + 色差 + 调色 + 锐化 + ACES 色调映射 + 暗角整链 |
| `sprite/build/1000` | 82 µs | 1000 个旋转/缩放/着色精灵合批、剔除与 z 排序 |
| `sprite/rasterize/640x360_1000` | 41 ms | 同批精灵 CPU 逐像素光栅化到 640×360 RGBA8 |
| `particle/step/2000` | 0.10–0.23 ms | 2000 粒子单步 1/120s 模拟 |
| `particle/instances/2000` | 11 µs | 2000 粒子实例数组构建 |
| `lottie/evaluate/animated_shapes` | 36–41 µs | 路径形变 + 渐变描边 + 修剪 + 重复器 + 父层旋转 + 遮罩 + 纯色底逐帧求值 |
| `lottie/player/advance_60fps` | 36–41 µs | `LottiePlayer` 推进 1/60s 并求值当前帧 |
| `texture/encode/ktx2_bc1_64x64` | 0.36–0.44 ms | 64×64 伪随机纹理 BC1 RGB 编码并封装 KTX2 |
| `texture/encode/ktx2_etc2_64x64` | 1.73 ms | 64×64 伪随机纹理 ETC2 RGB 编码并封装 KTX2 |
| `texture/encode/ktx2_astc4x4_block` | 5.0–5.3 ms | 单个 4×4 块 ASTC LDR 编码（查表量化 + 定长缓冲 + 分区布局复用；优化前 ~29 ms，约 6× 提升） |
| `texture/encode/ktx2_astc4x4_hdr_block` | 5.7–6.1 ms | 单个 4×4 块 ASTC HDR（SFLOAT）编码（64K LNS/UNORM 查表 + 按块尺寸缓存的候选计划与 2 分区种子归属表 + 增量权重网格下降 + 位域内联重建；优化前 ~20.4 ms，约 3.5× 提升） |

读数结论：

1. `SpriteBatch::build` 的合批/剔除/排序在 1000 精灵规模只有 ~82 µs，瓶颈完全落在 CPU 光栅化（~41 ms）；实时场景应走 `paint_batch` 的 GPU 实例化路径，CPU 光栅化用于离线导出与确定性校验。
2. 256×192（约 5 万像素）下模糊类效果单次 5–7 ms、六效果整链约 19 ms，开销随像素数线性增长；后处理链在 1080p 全屏逐帧使用时必须控制效果数量与模糊半径，并印证大半径发光切换 GPU/RTT 与原生 Shader 效果槽的优先级。
3. 2000 粒子单步模拟 0.1–0.2 ms，10,000 粒子仍在单帧 CPU 预算内，`instances` 构建仅 ~11 µs；Lottie 复杂形状逐帧约 36–41 µs，60fps 下每帧开销可忽略。
4. ASTC CPU 编码经查表、定长栈缓冲、候选计划/反采样系数与分区布局跨配置复用、增量权重网格下降与位域内联重建后，单块 LDR 约 5.0–5.3 ms（优化前 ~29 ms，约 6×）、HDR 约 5.7–6.1 ms（优化前 ~20.4 ms，约 3.5×；64×64 按单块推算约 1.3–1.6 s），仍远慢于 BC1/ETC2，瓶颈在逐块穷举候选配置、双端点域与 1–2/3–4 分区搜索；适合离线资源管线（`rgpui assets ktx2`），不应进入运行时热路径，后续可继续做候选配置剪枝、按块并行与快速近似档位。
5. 仍待补：真实 GPU 帧时间 HUD、20 个同屏动画元素压力、静态 `Svg` 对照与 TUI；本套基准只刻画 CPU 侧代价。

## 6. 路线图建议

- **已完成（本分支）**：独立扩展库 `rgpui-render`：`svg::{SvgPath, SvgGlow, GlowQuality, SvgPaint, LinearGradientSpec, RadialGradientSpec, ConicGradientSpec, AnimatedSvg, SvgTransform}` 实现渐变（含 >4 停止点分段、径向、锥形）/ 描边 / 发光 / 单路径合并与流光 / 呼吸 / 扫光 / 仿射变换；静态元素跨元素 LRU 缓存；`criterion` 基准；APNG 接入核心 `img()`；`gpu::{GpuContext, GpuTexture}` 借窗口设备 + 离屏纹理 + `surface()` 呈现（Windows D3D11 实机示例、Linux/Android wgpu 实现与单测，Windows 共享纹理 `gpu-tests` 54 项通过）；`anim::{Timeline, Track, Tween, Easing, TimelinePlayer, TimelineBind}` 关键帧时间轴（含事件与序列/并行）；`effects::{EffectChain, EffectSurface, Effect, BlurQuality, EffectError}` 离屏 RTT 后处理链（缓冲池、可分离盒式近似高斯模糊、Bloom、色差、调色、噪点/溶解、暗角，示例 `examples/effects_showcase.rs` 实机截图确认）；`sprite::{Atlas, SpriteSheet, Camera2D, SpriteBatch, SpriteSurface, paint_batch}` 2D 精灵批渲染（图集、正交相机、z 排序/裁剪、核心 GPU 实例化 + CPU 光栅化双路径，示例 `examples/sprite_batch.rs` 实机截图确认）；核心新增 `Window::paint_atlas_sprites` / `AtlasSprite` 与 `PolychromeSprite.tint` 并同步三端着色器，另修复 `SVGRenderer` 立方贝塞尔首控制点；示例、扩展库编写指南与文档。
- **P1（近期）**：
  1. ~~`AnimatedSvg` 解析结果缓存、发光质量档位~~（已完成：解析一次 + 布局级 `PathBuildCache` + `GlowQuality`/`with_layers`）；
     - ~~`anim` 时间轴模块~~（已完成：关键帧轨道、核心缓动/Spring、事件、序列/并行与元素绑定，示例 `examples/anim_timeline.rs` 实机截图）；
  2. Metal 渐变补齐（核心 `shaders.metal`：径向/锥形/4 停止点）；
  3. ~~APNG 接入 `img()`~~（已完成：`decode_apng_frames`，与 GIF / WebP 同一多帧模型）；
  4. ~~路径特效基准测试~~（已完成 `criterion` 基准，基线见 §5.4）；下一步补真机 GPU 帧时间与 FPS HUD 联动。
  5. ~~`SpriteBatch` 精灵批与 `particle` 粒子系统~~（已完成：图集/相机/z 排序/裁剪 + 确定性固定步长模拟/力场/边界反弹/生命周期渐变，经核心 `Window::paint_atlas_sprites` GPU 实例化逐精灵/逐粒子绘制，保留 CPU + 单次上传路径；示例 `examples/sprite_batch.rs` 与 `examples/particle_system.rs` 实机截图）；完整激进路线（compute 粒子、`rgpui-play` 小游戏运行时、音频、瓦片地图、Lottie 等）见 [`rgpui-render-roadmap.md`](rgpui-render-roadmap.md)。
- **P2（中期）**：
  1. RTT + 模糊后的 Glow / Blur 视觉层；
  2. 自定义 Shader 效果槽（WGSL + `naga` 三端交叉编译可行性已验证，详见 [`shader-effects-research.md`](shader-effects-research.md)；原生编译与管线接入仍待落地）；
  3. 粒子与精灵的 compute 着色器迁移（当前 GPU 实例化四边形绘制已落地，CPU 固定步长模拟与光栅化路径保留）；
  4. Lottie 子集渲染器（形状 / 描边 / 渐变 / 修剪路径 / 关键帧），放在 `rgpui-render` 内复用自身的 `SvgPath` 路径管线。
- **P3（远期）**：完整 Lottie / Rive / Spine 接入评估；轻量 2D 小游戏精灵批处理与固定步长循环。

## 7. 风险与边界

- **依赖离线约束**：CI 使用 `--offline`，新增 Lottie / Rive 等 crate 前必须确认本地缓存与 CI 均可拉取；这也是当前优先自研子集而非直接引依赖的原因。
- **跨后端差异**：任何新 shader 都需要在 HLSL / WGSL / Metal 三端同时实现并验证（或明确降级），不能假定一个后端通过即可。
- **OS 回调与阻塞**：渲染特效不涉及平台 API；后续粒子/解码若引入后台任务，应走 `BackgroundExecutor`，不要阻塞前台线程。
- **可访问性**：动画遵循 `App::reduce_motion()`；装饰性特效不应替代语义文本/图标。

## 8. 相关文件

- `crates/rgpui/src/components/svg_renderer.rs`：核心原有的纯色 `SVGRenderer`（仅立方贝塞尔修复）。
- `crates/rgpui-render/src/svg/{mod.rs, paint.rs, renderer.rs, animated.rs, cache.rs}`：`SvgPath`、`SvgGlow`、`SvgPaint`、`LinearGradientSpec`、`RadialGradientSpec`、`ConicGradientSpec`、`AnimatedSvg` 与扫光 / 呼吸函数、两级 LRU 缓存。
- `crates/rgpui-render/benches/svg.rs`：`criterion` 基准（需 `--features bench-internals`）。
- `crates/rgpui-render/src/gpu/{mod.rs, backend.rs}`：`GpuContext` / `GpuTexture` 与 D3D11 / wgpu / 降级后端。
- `crates/rgpui-render/src/anim/{timeline.rs, player.rs}`：`Timeline` / `Track` / `Tween` / `Easing` / `TimelinePlayer` / `TimelineBind`。
- `crates/rgpui-render/src/effects/mod.rs`：`EffectChain` / `EffectSurface` / `Effect` / `BlurQuality` / `EffectError`——RGBA8 缓冲池、预乘 Alpha 空间可分离盒式模糊（1/2/3 次逼近高斯）、Bloom、色差、调色、确定性噪点/溶解与暗角；`EffectSurface` 经 `GpuContext` 上传到同设备纹理并 `paint_surface` 呈现。示例：`cargo run -p rgpui-render --example effects_showcase`（时间轴驱动两张画布，Windows 实机截图确认；33 项单测含 WARP 上传验证）。
- `crates/rgpui-render/src/play/{mod.rs, game_loop.rs, scene.rs, action.rs, collision.rs}` 与 `src/rng.rs`：`GameLoop` / `GameLoopConfig` / `Time` / `LoopTick` 固定步长主循环（显式运行/暂停状态机、渲染插值、步数预算丢弃）、`DeterministicRng`（xorshift64，粒子与游戏逻辑共用）、`Scene` / `Node` / `Transform2D` / `SceneStack` 层级场景树、`ActionMap` / `InputRecorder` / `InputReplay` 输入映射与回放、`CollisionWorld` / `SpatialGrid` / AABB·圆·OBB-SAT 碰撞与射线；`examples/particle_system.rs` 与 `examples/breakout.rs` 已接入。
- `crates/rgpui-render/src/sprite/{mod.rs, surface.rs}`：`Atlas` / `AtlasRegion` / `SpriteSheet` / `Sprite` / `Camera2D` / `OrthoTransform` / `ClipRect` / `SpriteBatch` / `SpriteQuad` / `SpriteSurface`——图集与网格帧切分、正交相机、z 升序稳定排序与视口剔除、预乘 Alpha 双线性采样光栅化（限制在图集区域内防渗色）、单次同设备纹理上传呈现。示例：`cargo run -p rgpui-render --example sprite_batch`（49 个精灵，Windows 实机截图确认；9 项单测含 WARP 上传验证）。`src/sprite/packer.rs` 提供 Shelf 装箱、防渗色留白与 JSON 清单（示例 `cargo run -p rgpui-render --example atlas_packer`，Windows 实机截图确认 24 quads / 4 regions）；`src/sprite/atlas_cli.rs`（可选 `atlas-cli` feature）提供 PNG 文件/目录 → 图集 PNG + JSON 清单的打包核心（`PackCliOptions` / `pack_png_files`），支持透明边裁剪、2 的幂对齐与清单往返自检；`src/bin/atlas-pack.rs` 与核心 `crates/rgpui-cli/src/assets.rs` 的 `rgpui assets pack` 均复用该核心，参数语义与输出格式一致（实机产物逐字节一致）；`src/sprite/instanced.rs` 的 `paint_batch` 把 `SpriteQuad` 反解为核心 `AtlasSprite` 走三端 GPU 实例化管线（核心 `crates/rgpui/src/window.rs` 的 `paint_atlas_sprites` + `scene.rs` 的 `PolychromeSprite.tint`）；`src/sprite/anim.rs` 与 `src/sprite/nine_slice.rs` 提供确定性帧动画状态机（事件/自动转移/循环）与 3×3 九宫格精灵，示例 `examples/sprite_animation.rs` 与 `GameLoop` / `ActionMap` 串成可交互闭环。
- `crates/rgpui-render/examples/gpu_checkerboard.rs`：GPU 离屏纹理棋盘格实机演示。
- `crates/rgpui-render/examples/anim_timeline.rs`：关键帧时间轴 / 事件 / 元素绑定实机演示。
- `docs/extension-crates-guide.md`：面向第三方的增强库编写指南。
- `crates/rgpui-render/examples/svg_effects.rs`：六种特效/渐变实机演示。
- `crates/rgpui/src/window.rs`：`paint_path` 与 `paint_animated_svg`。
- `crates/rgpui/src/scene.rs`：`PaintedPath` 与 GPU 数组追加。
- `crates/rgpui/src/elements/img.rs`、`crates/rgpui/src/image_frames.rs`、`crates/rgpui/src/platform.rs`：GIF / WebP / APNG 多帧解码入口。
- `crates/rgpui/src/elements/svg.rs`：`Svg` 单色精灵与 `TimedTransformation`。
