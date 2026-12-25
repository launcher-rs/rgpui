# rgpui-render

rgpui-render 是 rgpui 生态中的**独立高级渲染扩展库**，提供基于 GPU 加速的 2D / 视觉渲染能力。它扩展了 rgpui 默认的 UI 渲染能力，支持矢量图形、动画、视觉特效以及未来的实时渲染能力。

依赖方向只有 `应用 → rgpui-render → rgpui`：与核心协同，通用 GPU 实例化能力（`Window::paint_atlas_sprites` / `AtlasSprite` / `PolychromeSprite.tint`）已下沉到核心，本库复用三端既有 `PolychromeSprite` 管线，不为独立性重复维护第二套着色器；其他团队也可按同样方式平行编写增强库（指南见仓库 `docs/extension-crates-guide.md`）。

> rgpui-render is an advanced GPU-accelerated rendering extension for rgpui, providing vector graphics, SVG animation, visual effects, shaders, and real-time rendering capabilities for modern desktop applications and lightweight interactive experiences.

中文一句话定位：

> rgpui-render 是 rgpui 生态的 GPU 高级渲染层，让桌面应用具备动态 UI、矢量动画、视觉特效以及轻量游戏渲染能力。

## 在生态中的位置

三个名字对应清晰的层次：`rgpui` 管「界面」，`rgpui-render` 管「动态视觉」，`rgpui-3d` 管「三维世界」。

```text
                      ┌──────────────────────────────────────────────┐
   rgpui              │  UI Components · Layout · Events             │
   界面层              │  布局、交互、主题、无障碍、平台窗口             │
                      └──────────────────────┬───────────────────────┘
                                             │ 同一套元素 / 绘制管线
                      ┌──────────────────────▼───────────────────────┐
   rgpui-render       │  SVG · Animation · Effects · Sprite · Particle · Play│
   动态视觉层          │  矢量图形、时间轴动画、发光渐变、精灵/粒子/主循环  │
                      └──────────────────────┬───────────────────────┘
                                             │ 共享 GPU 设备与纹理
                      ┌──────────────────────▼───────────────────────┐
   rgpui-3d           │  Scenes · Cameras · Meshes · Lighting        │
   三维世界层          │  三维场景、模型、材质、相机                    │
                      └──────────────────────────────────────────────┘
```

设计目标：

- `rgpui` 负责应用界面、布局和交互；
- `rgpui-render` 负责更高级的视觉表现（树：`rgpui — UI Components / Layout / Events`；`rgpui-render — SVG / Animation / Effects / Shader / Particle`）；
- `rgpui-3d` 负责三维世界。

## 主要功能

| 能力 | 状态 | 说明 |
|------|------|------|
| SVG / Vector 图形渲染 | 已落地 | `rgpui_render::svg::SvgPath` 自有路径解析与画刷模型：纯色 / 线性 / 径向 / 锥形渐变填充与描边、单路径合并、轮廓发光；绘制走 `rgpui` 公开的 GPU 路径图元 |
| 高级 SVG 动画支持 | 已落地 | `rgpui_render::svg::AnimatedSvg`：流光、呼吸、高光扫过，统一周期与全局时钟锁相 |
| 图形变换与时间轴动画 | 已落地 | `rgpui_render::anim` 关键帧时间轴（轨道 / 缓动 / 事件 / 序列与并行 / 元素绑定）+ `SvgPath::transform`；底层复用核心 `Animation`、缓动与 `Spring` |
| Glow / Blur / Gradient 视觉效果 | 部分落地 | `SvgGlow` 多层描边发光与 `LinearGradientSpec` / `RadialGradientSpec` / `ConicGradientSpec` 渐变已可用；`SvgPath` 大半径发光自动切换 RTT 计划中 |
| RTT 后处理链 | 已落地 | `rgpui_render::effects::EffectChain` / `EffectSurface`：离屏 RGBA8 缓冲池、可分离盒式近似高斯模糊、Bloom、色差、调色、色调映射（Reinhard/Filmic/ACES）、W3C 16 种混合模式叠加、反锐化掩膜、斜向扫光、确定性噪点与溶解、暗角；经 `GpuContext` 上传呈现，无 GPU 设备时安全降级 |
| 窗口 GPU 上下文 | 已落地 | `rgpui_render::gpu::GpuContext`：绘制阶段借窗口渲染设备（Windows D3D11 / Linux·Android·Web wgpu）、创建同设备离屏纹理、上传 RGBA8、经 `surface()` 呈现；macOS / TUI 安全降级 |
| 2D 精灵批渲染 | 已落地 | `rgpui_render::sprite::{Atlas, SpriteSheet, SpriteBatch, SpriteSurface, paint_batch, pack_atlas}`：图集打包与 JSON 清单、网格帧、正交相机、平移/旋转/缩放、tint/UV 翻转、z 排序与裁剪；`paint_batch` 经核心 `Window::paint_atlas_sprites` 逐精灵 GPU 实例化绘制，另保留 CPU 光栅化 + 单次上传路径 |
| Shader 特效支持 | 可行性已验证 | `shader-lab` feature 用 `naga` 将一份 WGSL 交叉编译到 HLSL / MSL / SPIR-V（两份效果槽样例、59 项测试通过）；三端原生编译与管线接入待落地，见 [`docs/shader-effects-research.md`](../../docs/shader-effects-research.md) |
| Particle 粒子系统 | 已落地 | `rgpui_render::particle`：发射器形状、重力/阻尼/径向/涡旋力场、边界反弹、生命周期颜色与尺寸渐变、确定性固定步长模拟与统一实例数据，经 `paint_instanced_all` 核心 GPU 实例化绘制；compute 粒子迁移计划中 |
| 多帧位图动图（GIF / 动画 WebP / APNG） | 已由核心支持 | `rgpui` 的 `img()` 解码为多帧 `RenderImage`（APNG 复用 `png` / `image` 的 `ApngDecoder`） |
| Lottie 子集管线（Phase 1/2/3） | 已落地 | `rgpui_render::lottie`：自研 JSON 解析、关键帧三次贝塞尔缓动 / hold / 空间切线、预合成/图片/文本/形状/纯色/空层与父子变换、贝塞尔路径/椭圆/矩形/星形、纯色与线性/径向渐变填充描边、按弧长虚线与修剪路径、重复器、圆角、图层遮罩、16 种混合模式与模糊/投影/填充效果；输出核心 `paint_path` / `paint_image` / 排版文本与 `SvgPath` 画刷，附确定性播放器与示例；默认零新依赖，`lottie-raster` feature 启用 `tiny-skia` 整帧分层光栅合成与内嵌图片解码 |
| 游戏内 SDF / MSDF 文本 | 已落地 | `rgpui_render::text`：`ttf-parser` 解析 TTF/CFF 字形轮廓、超采样扫描线覆盖与亚像素精确距离场，生成 Y/C/M 伪 MSDF 字形图集；按目标字号与颜色重建预乘 RGBA8 字形并缓存到精灵图集，经 `paint_spans` 一次合批走核心 GPU 实例化管线；支持多行换行、字距、对齐与确定性 CPU 光栅化，默认零新依赖 |
| TrueType 字体子集 | 已落地 | `rgpui_render::text::subset_font`：按字符集裁剪 `glyf` 轮廓字体（支持 TTC face 索引、复合字形组件递归闭包与 gid 重映射），重建 `glyf` / `loca` / `hmtx` / `hhea` / `maxp` / `cmap`（format 4 + 12）/ `post` / `head` 与 SFNT 校验和，输出确定性最小 TTF；CFF/OTTO 明确报错；`rgpui assets subset` 提供命令行闭环，零新依赖 |
| 资源加载与热重载 | 已落地 | `rgpui_render::asset`：内存/文件/覆盖/ZIP/RGPK 读取器（路径逃逸防护与前缀限定、ZIP 支持 Store/Deflate/Zip64/CRC-32/解压上限）、确定性 `RGPK` 资源包（`PakWriter`/`PakReader`）与确定性 `ZIP` 写入器（`ZipWriter`，固定 DOS 时间戳、UTF-8 注释、Zip64、可从任意 `ResourceReader` 打包）、后台 `BackgroundExecutor` 异步加载、版本化缓存与事件、显式 `AssetWatcher` 与帧节拍驱动的后台 `AutoWatcher` 自动变更检测、Lottie/图集清单/Tiled 地图/SDF 字体统一解析与预览摘要；`rgpui assets pak|zip|preview|subset` 工具链闭环；前台只做非阻塞 `poll()`，无系统时钟，默认零新依赖 |
| KTX2 压缩纹理 | 已落地 | `rgpui_render::texture::{Ktx2Reader, Ktx2Writer, encode_rgba8}`：复用已在 lock 的 `ktx2` 解析/写出 KTX2 头 / mip 索引 / DFD / KVD，自研超压缩解压与压缩（None / ZLIB / Zstandard，复用 `flate2` / `zstd`）与 CPU 块解码（RGBA8·BGRA8·RGB8·RG8·R8、BC1–BC5、BC6H/BPTC HDR 全 14 模式、BC7/BPTC 全 8 模式、ETC2 RGB/A1/A8、EAC、ASTC 2D 全 14 种块尺寸（4×4 至 12×12，28 个 UNORM/sRGB 变体 + 14 个 SFLOAT HDR 变体）），以及 RGBA8 → 全部 76 种格式（R8/R8G8/RGB8/BGR8/RGBA8/BGRA8 通道重排、BC1–BC5、BC6H UF16/SF16、BC7、ETC2/EAC、ASTC 2D 全 14 种块尺寸（4×4 至 12×12，1/2 分区）与 14 种 ASTC HDR SFLOAT 变体）确定性编码与 mipmap 生成；支持 mip / layer / face 随机读取、上限防护、确定性 RGBA8 输出并可直连 `Atlas` / `SpriteBatch`；`rgpui assets ktx2|preview` 提供 PNG ↔ KTX2 编码/转码/解出/摘要闭环，BasisLZ/UASTC 给出明确诊断 |
| 固定步长主循环与确定性随机 | 已落地 | `rgpui_render::play::{GameLoop, Time, PauseReason}` 与 `DeterministicRng`：固定步长、渲染插值、失焦暂停（`set_focused` 区分 `PauseReason::{Manual, Unfocused}`，失焦自动暂停且不覆盖手动暂停；`BackgroundPolicy::{Pause, Throttle(fps)}` 支持失焦暂停或按目标帧率合并降频并返回 `LoopTick::Throttled` 跳过渲染，示例经 `observe_window_activation` 接线）、步数预算丢弃提示与可复现随机源 |
| 瓦片地图 · 相机 · 存档 · 遥测 · 回放调试 | 已落地 | `play::{TileMap, Tileset, CameraController, SaveManager, Telemetry, DebugHud, ReplayDebugger}`：Tiled TMJ/TSJ 与 TMX/TSX 子集（正交/等距/交错/六边形网格、CSV / XML / base64（含 zlib、gzip、zstd 压缩）瓦片数据、无限地图 chunks 与负坐标、动画瓦片、Wang sets 地形集、图像层与图层组、图像集合 tileset、视口剔除、对象层/瓦片碰撞导出）、死区跟随/边界钳制/确定性震屏/视差、版本化迁移（JSON / RON / postcard 编码自动识别）与原子写入、FPS/P95 帧遥测与迷你曲线 HUD、确定性输入录制/回放/逐帧步进/跳转与状态校验和；示例 `tilemap_explorer` / `dynamics_demo` 串成可玩闭环 |
| 平台角色物理 | 已落地 | `play::{PlatformPhysics, PlatformBody, PlatformInput, PlatformOutcome, Locomotion, SlopeDirection, MovingPlatform}`：水平/垂直分轴 AABB 解算、共面瓦片按轴最大分离、向下短射线贴地探测、确定性跳跃与世界边界钳制、单向平台（`Collider::one_way`）、单向斜坡（`Collider::slope`，上下坡贴面行走）、梯子（`Collider::ladder`，`Locomotion::Climbing` 显式攀爬状态）与往返移动平台（载人）；`tilemap_explorer` 已改用该模块 |
| 刚体动力学（冲量解算） | 已落地 | `play::{DynamicsWorld, RigidBody, RigidBodyId, DynamicsOutcome}`：半隐式欧拉积分、空间网格宽相 + `collision` 多点窄相、顺序冲量迭代（法向弹性 + 库仑摩擦 + 角冲量）、穿透位置修正与世界边界钳制；矩形面接触生成双点接触流形（抗倾覆、稳定堆叠），自动推导圆盘/矩形转动惯量、分层掩码与传感器、线性/角阻尼与重力缩放；零新依赖、确定性可复现，与碰撞检测和平台角色物理互补 |
| 面向小游戏的实时渲染 | 部分落地 | `play` 主循环、层级场景树、输入动作映射、虚拟触屏控件、AABB/圆/OBB 碰撞、平台角色物理、瓦片地图、相机、存档、`sprite` 精灵批与 `particle` 粒子系统已串成可玩闭环；音频（`rgpui-audio` 暂缓）与手柄归属后续模块，与 `rgpui` 共用窗口与事件 |

## 当前已落地：矢量 SVG 特效层

特效实现全部留在 `rgpui-render` 内：路径解析、单路径构建、发光分层、画刷模型与 DOM 回退都由本 crate 负责，只调用 `rgpui` 公开的路径图元。不是位图序列帧：任意缩放保持锐利，动画每帧只重算路径参数与渐变停止点，不触发 CPU 光栅化。

**静态特效**（`SvgPath`）：

```rust
use rgpui::prelude::*;
use rgpui::{hsla, px};
use rgpui_render::{LinearGradientSpec, SvgPath};

SvgPath::new(LOGO_R_PATH)
    .view_box(287.0, 330.0, 512.0, 461.0)
    .fill(LinearGradientSpec::brand())      // 纯色 / 线性 / 径向 / 锥形渐变
    .glow(hsla(0.62, 1.0, 0.62, 0.8), px(10.0))
    .w(px(180.0))
    .h(px(160.0))
```

**内置动画**（`AnimatedSvg`）：

```rust
use std::time::Duration;
use rgpui::prelude::*;
use rgpui::{hsla, px};
use rgpui_render::{AnimatedSvg, LinearGradientSpec};

AnimatedSvg::new(LOGO_R_PATH)
    .view_box(287.0, 330.0, 512.0, 461.0)
    .gradient(LinearGradientSpec::brand())  // #00A5F8 → #4914FF → #9010F5
    .glow(hsla(0.62, 1.0, 0.65, 1.0), px(18.0))
    .flow()                                 // 渐变角度随周期旋转（流光）
    .pulse()                                // 发光强度呼吸
    .cycle(Duration::from_secs(4))
    .w(px(180.0))
    .h(px(160.0))
```

- **纯色 / 渐变**：`.fill(...)` / `.stroke(...)` 接受 `Hsla`、`Rgba`、`LinearGradientSpec`、`RadialGradientSpec`、`ConicGradientSpec`（或任意 `Into<SvgPaint>`）；
- **线性渐变**：`.fill(LinearGradientSpec::brand())`，最多保留 16 个停止点；超过 GPU 单次 4 个停止点上限时按段拆分绘制（每段 ≤4 点，边界淡入淡出后段覆盖），位置重复（硬切换）时退化为单次 4 点；径向 / 锥形渐变与核心着色器一致取前 4 个停止点；
- **流光**：`.flow()` 让线性渐变角度（或锥形起始角）在每个周期内旋转 360°；
- **发光呼吸**：`.glow(color, radius).pulse()`；
- **高光扫过**：`.fill(base).sheen(highlight)`，沿 `.sheen_angle()` 方向扫过一道高光带；
- **描边光晕**：`.no_fill().stroke(color).stroke_width(w).glow(...)`；
- 尊重系统「减少动态效果」：开启时静态呈现，不请求动画帧；未启用任何动态效果时不注册动画。

### 性能与缓存

- **动画元素**：`AnimatedSvg` 在渲染时解析 path 一次；首次绘制按布局尺寸预构建填充、描边与各发光层轮廓，之后动画帧只更新渐变角度、画刷与透明度，**不重复解析或展开描边**（布局变化才重建）。跨帧缓存按 `AnimatedSvg` 实例隔离。
- **静态元素**：`SvgPath` 共享两级全局 LRU 缓存（容量各 64，`Arc` 共享）——解析结果按 `(path, view_box)` 缓存、预构建路径按 `(path, view_box, bounds, stroke_width, 发光半径/层数, 仿射变换, 填充/描边/发光位标记)` 缓存。父组件重渲染时不会重复解析或构建几何；`AnimatedSvg` 的首次解析也复用该解析缓存。
- **基准**：`criterion` 基准位于 `crates/rgpui-render/benches/svg.rs`，通过非稳定 feature `bench-internals` 暴露 `#[doc(hidden)]` 钩子：
  ```bash
  cargo bench -p rgpui-render --features bench-internals --bench svg --offline
  ```
  覆盖解析、解析缓存命中、路径构建（无发光 / 8 层 / 12 层）、构建缓存命中、静态 `SvgPath` 帧绘制与动画元素帧配置重建；基线数字记录在 [`docs/rendering-effects-research.md`](../../docs/rendering-effects-research.md) §5。
- **综合基准**：`cargo bench -p rgpui-render --bench render --offline` 覆盖 RTT 后处理单项与整链（256×192 渐变 + 高频条纹源）、1000 精灵合批与 640×360 CPU 光栅化、2000 粒子单步模拟与实例构建、Lottie 动画形状逐帧求值与播放器 60fps 推进、KTX2 BC1 / ETC2 编码（64×64 伪随机纹理）与 ASTC 4×4 LDR / HDR 单块编码；全部输入程序化生成、结果确定，不依赖窗口、GPU 设备或外部资源文件，适合纵向对比提交间 CPU 侧开销。
- **发光质量档位**：`SvgGlow` 支持 `with_quality(GlowQuality::{Low, Medium, High})`（4 / 8 / 12 层）或 `with_layers(1..=16)`；每层透明度按总层数自动归一化，降档后整体亮度基本不变、开销显著降低。
  ```rust
  use rgpui_render::{GlowQuality, SvgGlow};
  SvgPath::new(LOGO_R_PATH)
      .glow_style(SvgGlow::new(hsla(0.62, 1.0, 0.62, 0.8), px(10.0)).with_quality(GlowQuality::Low))
  ```

公开 API 一览：`SvgPath`、`AnimatedSvg`、`SvgGlow`、`GlowQuality`、`SvgPaint`、`LinearGradientSpec`、`RadialGradientSpec`、`ConicGradientSpec`、`SvgTransform`（均可从 crate 根或 `rgpui_render::svg` 导入）、`asset::{AssetChange, AssetChecksum, AssetEntry, AssetError, AssetEvent, AssetKey, AssetKind, AssetServer, AssetState, AssetSummary, AssetTicket, AssetValue, AssetVersion, AssetWatcher, AutoWatchConfig, AutoWatchPhase, AutoWatcher, DEFAULT_MAX_UNCOMPRESSED, FileReader, MemoryReader, OverlayReader, PakError, PakReader, PakWriter, ResourceMeta, ResourceReader, ZipError, ZipReader, crc32_ieee, fnv1a64, parse_asset, preview_entry}`、`anim::{Easing, EventId, Frame, Keyframe, Repeat, Timeline, TimelineBind, TimelineEvent, TimelinePlayer, Track, TrackId, Tween, Value}`、`effects::{BlendMode, BlurQuality, Effect, EffectChain, EffectError, EffectSurface, ToneMapCurve}`、`gpu::{GpuContext, GpuTexture}`、`sprite::{Atlas, AtlasManifest, AtlasRegion, Camera2D, ClipRect, OrthoTransform, PackOptions, PackedAtlas, PackerInput, Sprite, SpriteBatch, SpriteError, SpriteQuad, SpriteSheet, SpriteSurface, pack_atlas, paint_batch}`、`text::{FontMetrics, FontSubsetOptions, GlyphOutline, OutlineCmd, PlacedGlyph, SdfAtlas, SdfFont, SdfGlyph, SdfText, SubsetError, SubsetReport, TextAlign, TextError, TextLayout, TextSpan, layout_text, subset_font, tint_to_hsla}`、`texture::{KTX2_DEFAULT_MAX_DIMENSION, KTX2_DEFAULT_MAX_UNCOMPRESSED, Ktx2EncodeFormat, Ktx2EncodeOptions, Ktx2Error, Ktx2Format, Ktx2Image, Ktx2Info, Ktx2MipLevels, Ktx2Options, Ktx2Reader, Ktx2Supercompression, Ktx2Writer, encode_rgba8}`（crate 根同样导出）。各平台渲染管线的能力差异（例如 macOS Metal 后端目前只取前两个渐变停止点）属于 `rgpui` 路径着色器的既有行为。

### 关键帧时间轴（轨道 · 事件 · 序列/并行）

`anim` 模块建立在核心 `rgpui::Animation`、缓动与 `Spring` 之上，补上「多轨关键帧 + 事件 + 组合」这一层；它与 `AnimatedSvg` 的内置周期动画互补，适合带明确阶段、段级缓动与事件回调的场景：

```rust
use std::time::Duration;
use rgpui::prelude::*;
use rgpui_render::anim::{self as anim, TimelineBind as _};
use rgpui_render::{SvgPath, SvgTransform};

const SCALE: anim::TrackId = anim::TrackId(1);
const FILL: anim::TrackId = anim::TrackId(2);

let timeline = anim::Tween::new(SCALE, 0.5_f32, 1.0_f32, Duration::from_millis(800))
    .easing(anim::Easing::spring(rgpui::animation::Spring::wobbly(), Duration::from_millis(800)))
    .into_timeline()
    .then(
        anim::Tween::new(FILL, rgb(0x00a5f8), rgb(0xc026d3), Duration::from_millis(800))
            .into_timeline(),
    )
    .repeat(anim::Repeat::Infinite);

// 逐帧构建任意元素（支持事件回调与计数循环）
anim::TimelinePlayer::new(ElementId::Name("logo".into()), timeline, move |frame| {
    SvgPath::new(LOGO_R_PATH)
        .transform(SvgTransform::default().scale(frame.float(SCALE, 1.0)))
        .fill(frame.color(FILL, rgb(0x00a5f8).into()))
});

// 或直接在已有元素上逐帧改属性（不重建元素树）
div().bind_timeline(ElementId::Name("card".into()), timeline, |element, frame| {
    element.bg(frame.color(FILL, rgb(0x00a5f8).into()))
});
```

- **轨道值**：`Value::Float`（缩放/旋转/透明度/描边宽度/发光强度/渐变角度等路径参数）、`Value::Point`（二维位移）、`Value::Color`（RGBA 空间插值）；颜色与位移轨道分别由 `Frame::color` / `Frame::point` 读取。
- **段级缓动**：每个关键帧独立指定 `Easing`，支持核心全部缓动函数与 `Easing::spring(Spring, duration)`（预采样核心弹簧解析解，帧率无关）。
- **组合与边界**：`Timeline::then` / `sequence` 串联、`parallel` 并行、`delay` 平移、`event` 注册事件；`TimelinePlayer::on_event` 在到达时间点时回调每个循环一次。不做 SVG path 命令 morph（属 P3 Lottie 管线）。
- **降级**：驱动走核心 `AnimationExt::with_animation`，自动遵循 `App::reduce_motion()`；示例 `cargo run -p rgpui-render --example anim_timeline` 已实机运行截图确认。

### GPU 上下文（借设备 · 离屏纹理 · `surface()` 呈现）

`gpu` 模块（默认开启的 `gpu` feature；需要纯 SVG 依赖图时可用 `default-features = false` 关闭）为后续 RTT 后处理、精灵批渲染、GPU 粒子提供统一的最小 GPU 抽象：

```rust
use rgpui::prelude::*;
use rgpui_render::gpu::GpuContext;

// 只能在元素的绘制阶段（Element::paint）调用
fn paint_offscreen(window: &mut Window, bounds: Bounds<Pixels>, pixels_rgba: &[u8]) {
    let Some(gpu) = GpuContext::from_window(window) else {
        return; // macOS / TUI 或设备忙：降级显示占位图，不 panic
    };
    let texture = gpu.create_texture(320, 240).expect("创建离屏纹理");
    gpu.upload_rgba(&texture, pixels_rgba).expect("上传紧凑 RGBA8 像素");
    texture.paint(window, bounds); // 经 surface() 贴回窗口，自动保活纹理到呈现完成
}
```

| 平台 | 后端 | 设备与纹理 | 验证状态 |
|------|------|------------|----------|
| Windows | D3D11 | 借 `WindowsRenderDevice`，在窗口设备上建 `B8G8R8A8` 本地纹理（local 快路径，跳过共享句柄导入） | 单测 + 示例实机运行截图确认（滚动棋盘格） |
| Linux / Android | wgpu | 借 `WgpuRenderDevice`，建 `Rgba8Unorm` 纹理走 `SurfaceSource::WgpuTexture` | 已写无头渲染端到端单测（`aarch64-linux-android --tests` 交叉编译通过，未在本机运行）；真机运行与截图待补 |
| Web（wasm32） | wgpu | 同上，经 `rgpui-web` 借出设备 | Chrome WebGPU 实机验证（`examples/web_render` 三模式：离屏纹理滚动棋盘格、RTT 后处理 Bloom/ACES/色差/暗角、`SpriteBatch` 实例化旋转动画精灵；均无 console error） |
| macOS / iOS / TUI | 无 | `GpuContext::from_window` 返回 `None` | 明确降级，不 panic |

- **像素格式**：`upload_rgba` 统一接受紧凑 RGBA8（`width × height × 4`）；Windows 后端内部转换为 BGRA8 上传。
- **生命周期**：纹理必须存活到本帧 GPU 采样完成；`GpuTexture::paint` 通过 `Window::release_surface_after_present` 自动把 `Arc` 保活登记到呈现后队列。手工使用 `surface_source()` 时需自行保活。
- **线程与时序**：`with_render_device` / `paint_surface` 只允许在绘制阶段调用；借出的设备句柄只在窗口 UI 线程使用，`GpuContext` / `GpuTexture` 不应跨线程发送。
- **示例**：`cargo run -p rgpui-render --example gpu_checkerboard`，在窗口设备上创建 192×144 离屏纹理，持续上传滚动棋盘格与高亮竖条并贴回窗口。

### RTT 后处理链（离屏缓冲池 · 模糊 / Bloom / 色差 / 溶解）

`effects` 模块建立在 `gpu` 之上，对调用方提供的紧凑 RGBA8 帧依次应用多个效果并复用内部缓冲池；可在 `default-features = false` 下独立使用 `EffectChain`（无 GPU 依赖），开启 `gpu` feature 时用 `EffectSurface` 直接呈现：

```rust
use rgpui::prelude::*;
use rgpui_render::effects::{Effect, EffectSurface};

// 保存在视图状态中跨帧复用；在 Element::paint 中调用
fn paint_post(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    surface: &mut EffectSurface,
    source_rgba: &[u8],
    elapsed: std::time::Duration,
) {
    let bloom = 0.8 + 0.4 * (elapsed.as_secs_f32() * 2.0).sin();
    let _ = surface.render(window, bounds, source_rgba, &[
        Effect::Bloom { threshold: 0.4, intensity: bloom, radius: 6.0 },
        Effect::ChromaticAberration { offset: 1.5 },
        Effect::Vignette { strength: 0.35 },
    ]);
}
```

- **效果集**：`Blur { radius, quality }`（`BlurQuality::{Fast, Balanced, High}` 对应 1/2/3 次可分离滑动窗口盒式模糊，复杂度与半径无关，预乘 Alpha 空间避免黑边）、`Bloom`（阈值提取 + 模糊 + 叠加）、`ChromaticAberration`（红/蓝通道反向水平偏移）、`ColorGrade`（曝光/对比度/饱和度）、`Noise`（确定性种子噪点）、`Dissolve`（确定性阈值溶解与边缘发光带）、`Vignette`（径向暗角）。
- **缓冲池**：`EffectChain` 在尺寸不变时复用上一帧输出与暂存缓冲（池上限 8）；`EffectSurface::render` 检测到尺寸变化会重建同设备纹理；`EffectError` 明确报告长度不符、尺寸非法或无 GPU 设备。
- **与 `anim` 组合**：`Timeline::sample_at` 可直接驱动 `Bloom.intensity` / `Dissolve.progress` / `ChromaticAberration.offset` 等数值参数。
- **边界与降级**：当前处理调用方提供的 RGBA8 图像；`SvgPath` 大半径发光自动重定向到 RTT 需核心离屏渲染目标 API，暂未实现。不支持借设备的平台（macOS / iOS / TUI）`EffectSurface::from_window` 返回 `None`，调用方降级显示静态内容（Web 已接通 wgpu 后端）。
- **示例**：`cargo run -p rgpui-render --example effects_showcase`，三张并排画布由时间轴驱动光球 Bloom/混合叠加/ACES 色调映射/色差/暗角、面板溶解/噪点/调色/锐化与斜向扫光按钮，Windows 实机截图确认。

### 2D 精灵批渲染（图集 · 正交相机 · z 排序 · 裁剪）

`sprite` 模块提供轻量 2D 渲染原语：`pack_atlas` 把多张 RGBA8 精灵打包为图集并导出 JSON 清单（`Atlas::from_manifest` 在运行时还原），`Atlas` 保存 RGBA8 图集与命名区域，`SpriteSheet` 按均匀网格切分帧动画，`SpriteBatch` 累积精灵并烘焙为统一 [`SpriteQuad`] 几何；`paint_batch` 把这些四边形转为核心 `AtlasSprite` 提交给平台 GPU 实例化管线，`SpriteSurface` 保留 CPU 光栅化 + 单次上传路径。

```rust
use rgpui::prelude::*;
use rgpui_render::sprite::{Atlas, Camera2D, ClipRect, Sprite, SpriteBatch, paint_batch};

// 保存在视图状态中跨帧复用，在 Element::paint 中调用
fn paint_sprites(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    atlas: &Atlas,
    batch: &mut SpriteBatch,
) {
    batch.clear();
    batch.push(
        Sprite::new(atlas.region("hero").unwrap())
            .position(120.0, 90.0)
            .rotation(0.4)
            .scale_uniform(1.5)
            .tint([255, 230, 200, 255])
            .z(1.0),
    );
    let camera = Camera2D::new([120.0, 90.0], 1.0, 0.0);
    let clip = ClipRect { x: 8, y: 8, width: 224, height: 164 };
    let _ = paint_batch(window, bounds, atlas, batch, camera, Some(clip), None);
}
```

- **几何与排序**：`SpriteBatch::build(atlas, camera, clip)` 返回按 z 升序稳定排序的 `Vec<SpriteQuad>`（含目标像素坐标四角、图集 UV、tint），可做视口/裁剪包围盒剔除；`Camera2D::transform` 提供正交仿射矩阵（平移、缩放、旋转）。
- **GPU 实例化（推荐）**：`paint_batch` 把图集转换一次 BGRA8 后按内容哈希注册到核心精灵图集（跨帧复用），每个 `SpriteQuad` 反解为核心 `AtlasSprite`（外接矩形 + 仿射变换 + tint/opacity + flip UV），经 `Window::paint_atlas_sprites` 由 Windows D3D11 / Linux·Android wgpu / macOS Metal 既有 `PolychromeSprite` 实例化管线逐精灵绘制。不需要 `gpu` feature 或 `with_render_device`，不烘焙整帧像素、不上传整帧纹理。
- **CPU 光栅化（保留）**：`SpriteBatch::render_rgba` / `SpriteSurface::render_buffer` 采用预乘 Alpha 双线性采样并限制在图集区域内部防渗色，支持 src-over 混合、tint、UV 翻转与裁剪；`SpriteSurface` 借 `GpuContext` 单次上传呈现，适合像素回读与无窗口单测，在 macOS / iOS / Web / TUI 需要 `with_render_device` 时返回 `None` 降级。
- **示例**：`cargo run -p rgpui-render --example sprite_batch`，程序化生成 2×2 图集与 49 个精灵（旋转、呼吸缩放、帧动画、z 交错、裁剪），Windows 实机截图确认 `core-instanced · 49 quads`；Web 端在 `examples/web_render` 的 `?mode=sprite` 同样实机确认动画精灵渲染。
- **GPU 结构布局**：核心 `PolychromeSprite` 的 `tint` 在 WGSL/HLSL/MSL 中为 16 字节对齐（偏移 128），Rust 侧以 `tint_padding: [u32; 2]` 补齐（总长 144）并有布局回归测试；`paint_batch` 反解旋转精灵时平移已抵消窗口原点分量，避免非零 `bounds.origin` 下出现 `(I - R) * origin` 的整体偏移。
- **帧动画状态机**：`AnimationMachine` 定义命名状态（帧区域、时长、偏移、tint、循环方式 `Once`/`Repeat`/`PingPong`、帧事件）与自动转移（`Complete` / `Event`）；`AnimationController` 是显式「播放/暂停/结束」状态机，由 `GameLoop` 固定步长驱动，逐帧发出 `ControllerEffect::{Frame, Event, Transition, Loop, Finished}`，不直接执行用户副作用；`sprite` / `sprite_from_regions` 直接产出当前帧 `Sprite`。`NineSlice` 按 3×3 边距展开为 9 个精灵，四角不变形、四边与中心拉伸，可并入同一 `SpriteBatch` 一次提交；`NineSlice::rasterize` 提供 CPU/离屏整块光栅化：逐像素连续映射回源图后一次预乘双线性采样，消除分块独立采样的接缝与边缘重影，目标外沿按像素覆盖面积抗锯齿（支持非整数位置与尺寸），越界/长度不符安全报错。示例 `cargo run -p rgpui-render --example sprite_animation` 演示 idle/run/jump 状态机、脚步事件尘土与九宫格面板（←/→ 或 A/D 移动、空格跳跃、P 暂停、R 重开，Windows 实机截图确认 `jump · 跳跃 1`）。
- **图集打包与清单**：`pack_atlas(&[PackerInput], PackOptions)` 按高度降序 Shelf 装箱，四周留 `padding`、相邻留 `2 × padding` 防渗色，可选对齐 2 的幂；`PackedAtlas::to_json()` 输出稳定 JSON 清单（版本、尺寸、留白、命名区域），`AtlasManifest::from_json` + `Atlas::from_manifest` 校验并还原图集。示例 `cargo run -p rgpui-render --example atlas_packer` 演示「打包 → JSON 往返 → 还原 → 24 精灵批渲染」（Windows 实机截图确认 `core-instanced · 24 quads · 128×64 · 4 regions`）。
- **命令行工具 `atlas-pack` / `rgpui assets pack`**（可选 `atlas-cli` feature，仅工具链引入 `image` / `png`，默认依赖图不含解码器）：把 PNG 文件/目录打包为单张图集 PNG + JSON 清单，支持 `name=path.png` 命名、`--padding`、`--max-width/height`、`--power-of-two`、`--trim`（裁剪透明边）、`--recursive`（递归收集目录并以相对路径命名），写出后自动校验清单往返一致。两者共用 `sprite::PackCliOptions` / `pack_png_files`（参数语义与产物逐字节一致）：
  ```bash
  cargo run -p rgpui-render --features atlas-cli --bin atlas-pack -- \
    --out assets --name sprites --padding 3 --power-of-two --trim assets/raw
  rgpui assets pack --out assets --name sprites --padding 3 --power-of-two --trim assets/raw
  ```

### 2D 粒子系统（`particle`）

`rgpui_render::particle` 在 `SpriteBatch` 之上提供确定性粒子模拟，面向桌宠特效、庆祝动效与轻量 2D 场景：

- **发射器与力场**：`EmitterShape`（点/圆盘/圆环/矩形/线段）与 `Force`（重力、线性阻尼、径向吸引/排斥、涡旋切向力），`WorldBounds` 支持世界边界反弹；`ColorRamp` 与 `ParticleConfig::size_curve` 定义生命周期渐变。
- **确定性模拟**：`ParticleSystem::step(dt)` 以 1/120s 固定步长推进，单帧最多推进 0.25s 防止补帧螺旋；同一配置与种子在任意平台产出一致轨迹。`ParticleSystem::emit` 支持手动爆发，`capacity` 限制同时存活数量。
- **统一实例数据**：`ParticleSystem::instances` / `fill_batch` 导出与后端无关的 `ParticleInstance`（位置、尺寸、旋转、tint、z），既可转成 `Sprite` 交给 `SpriteBatch`，也可送入未来 compute 粒子缓冲。
- **呈现与降级**：`ParticleSurface::paint_instanced_all` 合并多个发射器到同一图集并经核心 GPU 实例化逐粒子绘制（`ParticleSurface::new` 即可构造，无需借设备）；`render_all` 保留 CPU 光栅化 + 单次同设备纹理上传，`render_buffer_all` 支持无窗口环境单测。核心轻量 `particle_emitter` 面向少量无碰撞 UI 装饰，本模块面向确定性模拟与图集批渲染的场景特效。
- **示例**：`cargo run -p rgpui-render --example particle_system`，喷泉（重力 + 阻尼 + 边界反弹）与旋涡（环发射 + 涡旋 + 径向吸引）共享同一图集，由 `GameLoop` 以 1/120s 固定步长驱动，Windows 实机截图确认 `core-instanced` 动态变化；`cargo run -p rgpui-render --example fireworks` 以固定步长主循环驱动自动烟花表演与鼠标点击放烟花（牡丹 / 圆环 / 垂柳三种爆开样式与五套配色），粒子光栅化后合成到夜空背景并经 `EffectSurface` 叠加 Bloom / ACES 色调映射 / 暗角，无借设备能力的平台自动回退核心 GPU 实例化路径。

### 固定步长主循环（`play` / `rng`）

`rgpui_render::play::{GameLoop, GameLoopConfig, Time, LoopTick}` 把真实帧时长量化为固定步长，供场景模拟与渲染插值解耦：

```rust
use rgpui_render::{GameLoop, GameLoopConfig, LoopTick};

let mut game = GameLoop::new(GameLoopConfig::default().fixed_step(1.0 / 120.0))?;
let end = game.advance(frame_dt, |time| {
    simulate(time.fixed_step); // 固定步长确定性模拟
});
// 渲染阶段按 time.alpha 在上一与当前固定步状态间插值：
let alpha = game.time().alpha;
if matches!(end, LoopTick::Render { dropped, .. }) && dropped > 0.0 {
    // 单帧步数预算耗尽，已丢弃过量累积时间（防死亡螺旋）
}
```

- **显式状态机**：`push_frame` + `step` 返回 `FixedUpdate` / `Render` / `Paused` effect，不直接执行用户逻辑；`pause()` / `resume()` 丢弃未消费累积时间，失焦恢复不补帧；`reset()` 同时重置时间、步数与随机源。
- **确定性随机**：`DeterministicRng`（xorshift64）由粒子系统与游戏逻辑共用，`next_f32` / `range` / `reseed` 支持回放与存档复现。

### 场景、输入与碰撞（`play`）

- **场景树**：`Scene` / `Node` / `NodeId` / `Transform2D` / `SceneStack` 用稳定 ID 索引节点，局部变换按「缩放 → 顺时针旋转 → 平移」合成世界矩阵（与 `sprite::OrthoTransform` 同约定），支持逆变换、局部/世界点与包围盒、可见性与透明度继承、按 `z` 序的确定性绘制顺序；`SceneStack` 管理菜单/暂停叠加。
- **组件表**：`play::{ComponentTable, ComponentWorld}` 以 `NodeId` 为键、按 `TypeId` 分表挂载任意 `'static` 组件，按 `NodeId` 升序确定性迭代，支持 `insert` / `remove` / `retain` / `iter_mut`、双组件 `query2` 交集查询与 `remove_entity` / `retain` 清理；不内置完整 ECS（系统调度、archetype），需要时可在外部接 `hecs`。
- **场景转场**：`SceneTransition` 显式状态机 `Idle → Outgoing → Incoming → Idle`，支持 `TransitionKind::Fade`（遮罩 `overlay_alpha` 0→1→0）与 `TransitionKind::Slide(SlideDirection::{Left,Right,Up,Down})`（`outgoing_offset` / `incoming_offset` 视口归一化偏移）；`step(dt)` 返回 `TransitionFrame`，`switched` 标记跨入 Incoming 的那一步（此时调用方切换 `SceneStack` 内容），`completed` 标记转场结束，单步大步长可直接完成。
- **输入映射**：`ActionMap` 把核心 `Keystroke` / `MouseButton` 与手柄/虚拟按钮槽位映射为 `ActionId`，提供 `JustPressed` / `Held` / `JustReleased` 边沿、二维轴、重绑定与失焦清键；`InputRecorder` / `InputReplay` 按固定步序号录制与回放输入。
- **手柄输入抽象**（`play::gamepad`，零新依赖）：`GamepadButton` 语义按钮枚举（South/East/West/North、肩键、扳机、DPad、Start/Select、摇杆按下，稳定槽位数值可持久化重绑定）与 `GamepadAxis` 模拟轴（左右摇杆 XY、扳机）解耦「语义」与「槽位」，调用方不再背裸 `u32`；`GamepadSnapshot` 是单设备状态（按钮 `BTreeSet` + 轴 `[f32;6]`），`GamepadDevice` trait 定义同步 `poll() -> Option<GamepadSnapshot>`（返回 `None` 即设备断开）；`StubGamepad` 无设备降级恒空快照；`GamepadManager` 聚合多设备（按钮取并集、轴取绝对值最大者），`poll_devices()` + `sync_actions(&mut ActionMap, &snapshot)` 在每帧开头把按下/释放边沿与键鼠/触屏在同一帧合并，死区裁剪由 `axis_value` 完成。真实后端（`gilrs` 等）作为独立 feature 由未来 crate 实现，不进默认编译、不塞 OS 原生绑定到本库。示例 `breakout`（DPad 移动 / A 发球）与 `tilemap_explorer`（DPad 移动 / A 跳跃，与虚拟触屏按钮共用 South 槽位）已接入。
- **虚拟触屏控件**：`play::touch` 提供 `VirtualStick`（中心/半径/死区，`axis_for` 死区外线性重映射并钳制到满量程、`knob_for` 旋钮偏移钳制）、`VirtualButton`（圆形命中区，对应 `InputKey::Gamepad(slot)` 槽位）与 `TouchControls`（`handle_touch(TouchId, TouchPhase, [x, y])` 多指捕获：按下即捕获、滑出按钮不误释放、抬起/取消才释放；`sync_actions` 把按下/释放边沿同步进 `ActionMap`，`clear` 在失焦/暂停时防粘键）。示例 `tilemap_explorer` 用 `paint_quad` 绘制左下摇杆与右下跳跃按钮 overlay（按下高亮），鼠标按下/拖动/抬起换算到画布坐标后复用同一套触控状态机。
- **碰撞**：`Shape::{Aabb, Circle, Obb}`、`intersect` 返回由 a 指向 b 的分离法线与穿透深度；`contact_manifold` / `ContactManifold` / `ContactPoint` 在矩形面接触时经 SAT + 参考面/入射面裁剪生成 1~2 个接触点（按切线升序，圆与角接触退化为单点），`CollisionWorld::contact_manifolds` 批量查询多点流形；`raycast` 支持三类形状；`CollisionWorld` 用 `SpatialGrid<Id = ColliderId>` 均匀网格做宽相，按 `layer` / `mask` 双向过滤后报告接触对，只负责窄相检测，不强制冲量解算。
- **刚体动力学**：`play::{DynamicsWorld, RigidBody, RigidBodyId, DynamicsOutcome}` 在 `collision` 多点窄相之上解算带质量与转动惯量的刚体响应：`RigidBody::new(shape, mass)` 自动推导圆盘 `0.5·m·r²` / 矩形 `m·(w²+h²)/12` 惯量，带 `position` / `angle` / `velocity` / `angular_velocity` 与恢复系数、摩擦、阻尼、重力缩放、层掩码和传感器标记；`world_shape()` 在非零角度下以 `Shape::Obb` 参与碰撞。`DynamicsWorld::step(dt)` 按「半隐式欧拉积分 → 宽相/窄相收集接触点 → 顺序冲量迭代（法向弹性 + 库仑摩擦，含角冲量；双点接触各自解算提供抗倾覆力矩）→ 穿透位置修正（同流形均分权重防过冲）→ 世界边界钳制」推进一个固定步，`DynamicsOutcome` 回报本步 `contacts`（接触点数）、`manifolds`（接触对数）与边界命中数供音效/粒子触发。`SpatialGrid` 泛化为 `SpatialGrid<Id>`，动力学以 `RigidBodyId` 复用同一宽相；零新依赖、无系统时钟，相同输入序列逐 bit 可复现（见 `play::dynamics` 单测）。
- **平台角色物理**：`PlatformPhysics::step` 把运动学角色与静态碰撞体的解算收敛成一个固定步接口：水平/垂直分轴移动并按轴取最大分离量（同时压在相邻瓦片上不会被重复弹出）、重力积分与最大下落速度、向下短射线贴地探测稳定 `on_ground`、仅落地时起跳，`PlatformOutcome` 回报 `jumped` / `landed` / `hit_ceiling` / `hit_wall` 供音效或粒子触发；`PlatformBody::collider` 同步角色碰撞体到 `CollisionWorld`，`PlatformBody::ground` 记录本步站立的碰撞体。`Collider::one_way(true)` 标记单向平台（仅 AABB，只从上方阻挡下落角色，可从下方跳穿或侧面穿过）；`Collider::slope(SlopeDirection::{RisingRight, RisingLeft})` 把 AABB 顶面解释为单向线性斜坡，角色从上方落下或沿坡行走时底边对齐到水平跨度内最高坡面（上下坡按水平位移与坡度比连续吸附，从下方/侧面穿过），`PlatformBody::ground` 记录斜坡碰撞体；`Collider::ladder(true)` 标记梯子区域（不参与实心分离，`CollisionWorld::query_bounds` 宽相粗筛 + 窄相相交检测），角色在梯子上有垂直输入时进入 `Locomotion::Climbing` 显式状态（不受重力、`PlatformInput::move_y` 驱动并钳制到 `climb_speed`，松开悬停、移出梯子或下爬落地自动退出、跳跃直接起跳），`PlatformBody::{mode, on_ladder}` 透出状态；瓦片集 `slope` / `ladder` 属性由 `add_tile_colliders` 自动导出；`MovingPlatform::spawn` 在两端点间匀速往返（越界镜像反射、确定性可复现），`step` 推进并同步碰撞体、`carry` 携带站立角色。不含动力学刚体。
- **示例**：`cargo run -p rgpui-render --example breakout`，用固定步长主循环、场景树、动作映射、分层碰撞与 `paint_batch` 实现完整弹球玩法（←/→ 或 A/D 移动挡板，空格/左键发球，P 暂停，R 重开），并附确定性回放单测；`cargo run -p rgpui-render --example dynamics_demo` 演示双点接触流形、箱子堆叠、倾斜箱子落平与圆盘滚动（左键投放刚体、空格投放一摞箱子、←/→ 或 A/D 水平推力、P 暂停、R 重开），HUD 实时显示 FPS/P95/帧时间迷你曲线与接触点数 / 流形数，T 结束录制并切入回放（逗号暂停、句点单步、[/] 跳转 10 帧），附确定性、暂停/重开与录制回放逐 bit 复现单测。

### 瓦片地图、相机、存档与遥测（`play`）

- **瓦片地图**：`TileMap::from_json` / `from_json_with_tilesets` 解析 Tiled 正交、等距、交错与六边形 TMJ 与内嵌/外部 TSJ，`TileMap::from_tmx` / `from_tmx_with_tilesets` 解析 Tiled XML（TMX / TSX），两条路径统一到同一 `TileMap`（瓦片层、对象层、自定义属性、GID 翻转标志、动画瓦片与瓦片集切帧网格）；XML 瓦片数据支持 CSV、`<tile gid>` 元素与 base64（无压缩、zlib、gzip、zstd），缺失的 `columns` / `tilecount` 按图集尺寸推导；无限地图 chunks（TMJ `chunks` / TMX `<chunk>`，含负坐标）由 `TileChunk` 与 `TileLayerData::{tile_at, set_tile_at, grid_bounds}` 读写，视口剔除只遍历可见分块、`world_bounds` 合并各分块范围。等距地图（`TileOrientation::Isometric`）由 `tile_to_world` / `world_to_tile` 做菱形坐标换算与拾取，视口剔除按菱形外接 AABB 精确裁剪，`world_bounds` 给出菱形网格外接矩形。`visible_sprites` / `visible_sprites_in_layer` 按相机逆变换做视口剔除并产出 `Sprite` 列表，`visible_image_sprites` 产出视口内可见的图像层精灵（`ImageLayer::{world_bounds, image, image_width, image_height}`），`add_object_colliders` / `add_tile_colliders` 把对象层与 `collision` 属性瓦片导出到 `CollisionWorld`（等距瓦片按菱形外接 AABB 导出）。交错与六边形地图（`TileOrientation::{Staggered, Hexagonal}`、`StaggerAxis::{X, Y}`、`StaggerIndex::{Odd, Even}`、`hex_side_length`）按 Tiled `tileToScreenCoords` 几何计算瓦片位置，提供 `world_to_tile` 最近中心拾取、`world_bounds` 精确外接矩形、视口剔除与外接 AABB 碰撞导出；地形集（Wang sets）：`WangId`（8 方向颜色索引）、`WangColor`、`WangTile`、`WangSet`（`wang_id` / `tile_for` / `color` 自动拼接查询）与 `Tileset::wang_set`，TMJ `wangsets` 与 TMX/TSX `<wangsets>` 统一解析。图层组（`Layer::Group` / `GroupLayer`、TMJ `group` 与 TMX `<group>` 统一递归解析，最大嵌套 32 层）：渲染、视口剔除与碰撞导出沿组层递归合成偏移（累加）、不透明度（相乘）、可见性（相与）、着色 `tintcolor`（逐通道相乘）与 z 基址（累加），`tile_layer` / `object_layer` 按名称递归查找子图层；图像集合 tileset（`TileImage` / `TileDef::image` / `Tileset::{is_image_collection, tile_image}` / `TileMap::gid_image`，TMJ `tiles[].image` 与 TMX `<tile><image>` 统一解析，瓦片对象按独立图片尺寸导出碰撞体）。其他未知压缩算法 / 图层类型明确报错或跳过，不 panic。
- **相机控制**：`CameraController` 提供死区跟随、指数平滑、缩放插值、视口边界钳制、基于 `DeterministicRng` 的确定性震屏与 `parallax_camera(factor)` 视差层（0 = 远景固定，1 = 主相机）。
- **版本化存档**：`SaveManager` + `SaveBackend`（`MemoryBackend` / `FileBackend`）写入带魔数与 FNV-1a 校验和的信封，`load_with_migrations` 按 `Migration` 逐级升级旧版数据；`SaveFormat::{Json, Ron, Postcard}` 支持 JSON（默认）、RON 文本与 postcard 紧凑二进制编码（`with_format` 设置写入格式，读取按字节前缀自动识别，校验和基于规范化 JSON 字节与格式无关）；`FileBackend` 使用「临时文件 + `sync_all` + `rename`」原子替换，槽名校验防止路径逃逸。
- **帧遥测与性能 HUD**：`Telemetry` / `FrameStats` 用固定容量环形缓冲统计 FPS、平滑帧时间、P95、模拟耗时与 draw call / 精灵计数，不依赖系统时钟，可直接用于回放对比；`DebugHud` 在遥测之上维护帧时间/模拟耗时历史，提供按帧预算归一化的 Unicode 迷你曲线（`HudMetric::{FrameTime, SimTime}`）与多行 HUD 文本。
- **确定性回放调试器**：`ReplayDebugger` 用显式状态机 `Recording → Playing → Paused / Finished` 管理输入录制与回放：按固定步序号采集 `InputEvent`，支持倍速（1..=8）、循环、逐帧步进（`step`）、按帧节奏注入（`apply_tick`）、从零重建 `ActionMap` 的精确跳帧（`seek`）与状态校验和对比（`push_snapshot` / `matches`）；`examples/dynamics_demo` 已接入，回放录制的按键序列可逐 bit 复现刚体世界。
- **示例**：`cargo run -p rgpui-render --example tilemap_explorer
cargo run -p rgpui-render --example dynamics_demo`，把 anim 水面瓦片、远景视差、水晶收集、尖刺震屏、自动存档与 HUD 遥测串成可玩闭环（←/→ 或 A/D 移动、空格跳跃、P 暂停、R 重开、S 存档、L 读档；左下虚拟摇杆 + 右下跳跃按钮支持触屏，也可用鼠标拖动模拟）。

### Lottie 子集管线（Phase 1/2/3，`lottie`）

默认零新依赖（复用 `serde_json` 与核心 `PathBuilder` / `Window::paint_path` / 文本系统）；可选 `lottie-raster` feature 用仓库已在 lock 中的 `tiny-skia` + `image` 合成图层矢量遮罩、效果与混合模式并解码内嵌图片：

- **解析与求值**：`LottieComposition::from_json` 解析合成元信息、资源表（`assets` 预合成与图片）、字体表、预合成层（`ty=0`，按 `sr` 映射时间并限制递归深度）、图片层（`ty=2`）、文本层（`ty=5`，源文本关键帧离散切换，`t.d` 的 `x` 表达式按帧生成文本）、形状层（`ty=4`）/ 纯色层（`ty=1`）/ 空层（`ty=3`）、形状组、图层遮罩（`masksProperties`）、混合模式（`bm`）与图层效果（`ef`：高斯模糊 / 投影 / 填充）、描边虚线数组（`d`）与父子链；`LottieProperty::sample(frame)` / `sample_with_context(frame, &LottieEvalContext)` 按三次贝塞尔缓动（`o`/`i` 控制点，牛顿 + 二分反解）、保持关键帧（`h`）、空间切线（`to`/`ti`）与路径顶点/切线插值求值；分离维度位置 `{s: true, x, y}` 保留两个独立标量属性（各自动画与表达式均可），经 `LottieTransform::sample_position` 合成按帧位置；顶点数不一致的路径按缓动进度在中点确定性切帧回退；未知形状/效果项静默跳过，不因导出工具附带额外字段中断。
- **属性表达式子集**：属性 JSON 的 `x` 字符串在解析期编译为表达式（`LottieProperty::expression()` 可读取源码；`sample_with_context` 按当前合成帧率与尺寸求值，预合成使用内层合成上下文）。支持 `time` / `frame` / `fps` / `value`、`thisComp.width` / `height` / `duration` / `frameDuration`、算术与幂 `^`、比较/逻辑/三元/数组下标、`var` 声明与赋值、`Math.*`、`clamp` / `linear` / `ease` / 角度换算、`valueAtTime`、`loopOut("cycle" | "pingpong" | "offset", n)` 与确定性 `wiggle`；路径属性支持 `createPath(vertices, inTangents?, outTangents?, isClosed?)`（点数组字面量 `[[x, y], ...]`、`pts[i][j]` 下标、`length`、`true`/`false`）与基准路径只读成员 `value.vertices` / `value.inTangents` / `value.outTangents` / `value.isClosed`；源码长度、Token、语句、递归深度与变量数量均有上限，无系统时钟与 `random()`；未知函数、非有限结果、类型不兼容或语法错误自动回退关键帧值，不阻断合成解析。
- **几何与画刷**：`LottieBezierPath` 统一表示 Lottie 路径、椭圆、圆角矩形与星形/多边形；`trim` 与 `dash` 先按自适应采样求弧长，再用 de Casteljau 精确切分三次曲线（支持起止百分比、偏移角、连续模式与虚线实线/间隔/动态相位，不把曲线退化为折线）；`round_corners` 对折线拐角做三次贝塞尔圆角；`rp` 重复器按仿射幂复制路径并逐份衰减不透明度。
- **绘制、效果与遮罩**：`LottieFrame` 按图层组织 `LottieLayerFrame`（形状 / 文本 / 图片 / 遮罩 / 混合模式 / 效果），`paint` / `paint_with_app` / `paint_with_images` 把形状等比映射到元素 bounds 并提交核心 `paint_path`（超过 4 个渐变停止点自动分段、虚线拆为独立开放子路径）、用核心文本系统排版文本、经 `LottieImageResolver` 贴回图片；`to_svg_paths` 输出 `SvgPath` 元素列表以复用既有发光能力。纯 CPU 模块 [`fx`](src/lottie/fx.rs) 提供 W3C 16 种混合模式、三次盒式近似高斯模糊、投影与填充（预乘 RGBA8，可直接单测）。开启 `lottie-raster` 后，`tiny-skia` 按图层离屏绘制并应用 Add / Subtract / Intersect / Inverted 遮罩、效果与混合模式合成整帧后贴回窗口，`decode_lottie_image` / `decode_embedded_base64` 负责内嵌 PNG 解码。
- **播放与集成**：`LottiePlayer` 提供无系统时钟的确定性播放状态（`advance(dt)` / `seek` / `seek_progress` / `play` / `pause` / `set_looping` / `set_speed`），并额外提供按真实时钟推进的 `advance_realtime()`（时间戳保存在播放器内，单次帧差钳制 ≤0.1s；`LottieView` 每帧调用，避免上层视图每帧重建元素时重置计时器导致停在首帧）；`LottieView` 借核心动画帧调度驱动共享播放器，可与外部控件共享同一个 `Rc<RefCell<LottiePlayer>>`，并用 `with_images` 绑定图片资源解析器。计时使用 `web-time`（wasm 上 `std::time::Instant::now()` 会 panic，浏览器走 `performance.now`）。示例 `cargo run -p rgpui-render --example lottie_player` 内置渐变旋转星、修剪路径圆环、空间切线轨道圆点、预合成、重复器、圆角、文本与遮罩；`cargo run -p rgpui-render --features lottie-raster --example lottie_raster` 演示内嵌 PNG 图片层、动态虚线、滤色混合、模糊/投影与矢量遮罩合成。
- **边界**：暂不支持顶点数变化路径的逐点形变（切帧回退）；路径表达式不支持 `pointsOnPath` / `getPointAtLength` 等路径方法，也暂不支持对点集做算术；文本表达式不支持 `text.sourceText` / `toUpperCase` 等文档属性与方法；光栅图层中的渐变退化为首停止点纯色，文本层在合成图后单独排版绘制、不参与遮罩/效果/混合。后续可评估 `velato` 解析器 + 自有 `RenderSink`。

### 游戏内 SDF / 伪 MSDF 文本（`text`）

面向游戏内大字号标题、伤害数字、计分板等需要频繁缩放/旋转/染色的文本；普通 UI 正文与 IME 仍走核心 `TextSystem`。零新依赖（仅用已在 lock 中的 `ttf-parser`）：

```rust
use std::rc::Rc;
use rgpui_render::{SdfAtlas, SdfFont, SdfText, TextAlign, TextSpan};

let font = Rc::new(SdfFont::from_bytes(font_bytes, 0)?);
let atlas = SdfAtlas::new(font, 64, 6, "GAME OVER · COMBO x12")?;
let mut text = SdfText::new(atlas);

// 在 Element::paint 中按目标字号与颜色一次合批提交多段文本
let spans = [
    TextSpan::new("GAME OVER", 0.0, 80.0, 72.0, [255, 210, 80, 255])
        .align(TextAlign::Center, Some(560.0)),
    TextSpan::new("COMBO x12", 0.0, 210.0, 22.0, [110, 232, 255, 255])
        .align(TextAlign::Center, Some(560.0)),
];
let _ = text.paint_spans(window, bounds, &spans, camera, clip);
```

- **轮廓与距离场**：`SdfFont` 统一解析 TrueType `glyf` 与 CFF 轮廓并缓存逐字符 em 命令流（附 `glyph_svg_path` 输出核心矢量路径）；`flatten_outline` 自适应细分二次/三次曲线，4× 超采样扫描线按非零环绕求覆盖率，再用亚像素精确点到线段距离生成单通道 SDF 与按法向 Y/C/M 染色的三通道伪 MSDF（RGB 中值重建保留锐角，Alpha 保留精确 SDF）。
- **任意缩放与缓存**：`SdfAtlas` 按基准字号 Shelf 装箱所有字形并支持 `extend` 增量追加；`SdfText` 按 0.25px 字号步长与颜色量化缓存重建的预乘 RGBA8 字形纹理，共享同一重建精灵图集，避免为每个字号重复光栅化字体。`paint` / `paint_spans` 经 `paint_atlas_sprites` GPU 实例化一次提交，`render_rgba` / `render_rgba_spans` 提供无窗口确定性 CPU 光栅化。
- **排版**：`layout_text` 支持换行符、按单词边界自动换行、左/中/右对齐、字距与行高；`TextSpan` 可分别指定字号、直通 sRGB 颜色、对齐与最大行宽。
- **边界**：纯文本按单字形顺序排布，不含复杂脚本整形（HarfBuzz）、双向文字与 emoji 彩色字形；不参与核心 IME 与无障碍文本树。示例 `cargo run -p rgpui-render --example sdf_text` 演示呼吸缩放、循环变色、多行换行与缓存命中统计。

### 字体子集（`text::subset`）

按屏幕实际文案裁剪 TTF，减小随包字体体积后再交给 `SdfFont` / `SdfAtlas`：

```rust
use rgpui_render::{FontSubsetOptions, SdfFont, subset_font};

let (subset_ttf, report) = subset_font(
    font_bytes,
    "GAME OVER / COMBO x12".chars(),
    FontSubsetOptions { keep_ascii: true, ..Default::default() },
)?;
let font = SdfFont::from_bytes(&subset_ttf, 0)?;
println!("{} B → {} B，字形 {}/{}", report.original_bytes, report.bytes, report.glyph_count, report.original_glyph_count);
```

- **范围与确定性**：仅支持 TrueType `glyf` 轮廓（含 TTC 集合按 `face_index` 选 face），CFF/OTTO 明确返回 `SubsetError::UnsupportedFormat`；输出按输入字节与字符集唯一确定，无系统时钟。
- **表重建**：从 `cmap` 收集字符到字形映射，递归加入复合字形组件并检测环，按升序重映射 gid 后重写 `glyf` / `loca`（long 格式、4 字节对齐）/ `hmtx` / `hhea` / `maxp` / `cmap`（BMP format 4 + 全 Unicode format 12）/ `post`（format 3.0）/ `head` 与 `OS/2`，最后按 SFNT 规范重算每张表与整包校验和；丢弃 `DSIG` 与依赖旧 gid 的布局表。
- **验证与 CLI**：单测逐命令比对子集前后轮廓/advance/包围盒、检查校验和与整包校验、覆盖真实复合字形与 TTC；命令行 `rgpui assets subset --out ui.ttf --chars "GAME OVER" font.ttf` 亦可从 UTF-8 文本文件读取字符集（`--text-file`），示例 `cargo run -p rgpui-render --example font_subset` 演示按文案实时子集化并构建 MSDF 图集。

### 资源加载与热重载（`asset`）

```rust
use rgpui_render::{AssetKey, AssetServer, AutoWatchConfig, AutoWatcher, FileReader, MemoryReader, OverlayReader, preview_entry};
use std::sync::Arc;

let bundled = MemoryReader::new();
bundled.insert("demo/badge.lottie.json", r#"{"v":"5.7.4","fr":30,"ip":0,"op":90,"w":320,"h":180,"layers":[]}"#);
let reader = OverlayReader::new(
    Box::new(FileReader::new("assets").scoped("demo/")),
    Box::new(bundled),
);
let executor = cx.background_executor(); // 在 rgpui 视图回调中取得
let mut watcher = AutoWatcher::with_config(
    Arc::new(reader),
    executor.clone(),
    AutoWatchConfig { interval_ticks: 30, scan_on_start: true },
);
let mut server = AssetServer::new(Arc::clone(watcher.reader()));
// 每帧调用一次：按间隔在后台采集元数据快照，前台非阻塞收取差异并重载。
let events = watcher.apply_to(&mut server, executor);
for event in events { /* AssetEvent::{Loaded, Reloaded, Failed, Removed} */ }
if let Some(entry) = server.get(&AssetKey::new("demo/badge.lottie.json")) {
    let (value, summary) = preview_entry(&AssetKey::new("demo/badge.lottie.json"), entry).unwrap();
}
```

- **读取器**：`ResourceReader` 统一 `read` / `metadata` / `keys`；`MemoryReader` 克隆共享同一资源池并显式递增 revision（供确定性测试），`FileReader` 拒绝绝对路径、`..`、盘符与反斜杠逃逸并支持 `scoped("demo/")` 前缀限定，元数据修订号由文件大小与修改时间决定，`OverlayReader` 让磁盘覆盖打包资源并在撤回覆盖时自动回落。
- **异步与缓存**：`AssetServer::load` / `reload` 接受 `Option<&BackgroundExecutor>`，后台读取经共享完成槽回传（同一键合并请求），前台只调用非阻塞 `poll()` 收取 `AssetEvent` 并分配全局单调 `AssetVersion`；失败时保留上一次成功版本，`AssetState::{Loading, Ready, Failed { message, previous }}` 明确表达状态。
- **热重载**：`AssetWatcher::check` 显式比较元数据快照产出 `AssetChange::{Added, Modified, Removed}`，`AssetServer::apply_changes` 自动失效并重载；`AutoWatcher` 在 `BackgroundExecutor` 上按帧节拍（`interval_ticks`）采集快照，前台仅 `tick()` / `poll()` / `rescan()`，状态机 `AutoWatchPhase::{Idle, Scanning}` 合并扫描在途请求，无系统时钟、无独立常驻监听线程。
- **预览**：`AssetKind::detect` 按扩展名与内容特征识别 Lottie / 图集清单 / Tiled TMJ·TMX / SDF 字体 / KTX2 纹理，`parse_asset` 产出的 `AssetValue` 与 `AssetSummary`（尺寸、帧率、图层/区域/瓦片/UPM 摘要与 FNV-1a 校验和）可直接用于开发者 HUD。示例 `cargo run -p rgpui-render --example asset_preview` 内置四类资源并支持 ←/→ 切换、A 自动监听开关、R 立即扫描、空格暂停。
- **ZIP 与 RGPK 资源包、CLI 闭环**：`ZipReader`（零新依赖，复用已在 lock 的 `flate2`）解析标准 ZIP 的 EOCD / Zip64 / 中心目录 / 本地文件头，支持 Store 与 Deflate、UTF-8 / Latin-1 文件名、CRC-32 校验与解压上限（默认 128 MiB，可 `with_limit` 调整），拒绝加密、路径逃逸、重复键与越界；对称的 `ZipWriter` 与 `ZipWriterOptions` 以固定 DOS 时间戳（1980-01-01 00:00:00）、UTF-8 标志与 CRC-32 产出逐字节一致的标准 ZIP，支持 Store / Deflate（0..=9）、归档注释、Zip64 扩展与 EOCD、`add_all(&impl ResourceReader)`，且可直接 `write_to` 落盘；`PakWriter` / `PakReader` 以 `28B 头部 + 按键升序条目表 + 数据区 + 8B FNV-1a 64 尾校验` 归档资源，读取时逐项验证键名、数据范围、键/数据校验和与整包校验和。两者均直接实现 `ResourceReader`，可叠加在 `OverlayReader` 之上做开发期磁盘热重载（`examples/asset_preview` 演示内置 ZIP 包 + 磁盘覆盖层）。命令行闭环：

```bash
rgpui assets zip --root assets --out dist/assets.zip assets/demo assets/ui  # 打包确定性 ZIP
rgpui assets zip --list dist/assets.zip                                    # 列出并逐项 CRC-32 校验
rgpui assets zip --extract dist/unpacked dist/assets.zip                   # 安全解包（拒绝路径逃逸）
rgpui assets pak --root assets --out dist/assets.pak assets/demo assets/ui
rgpui assets pak --out dist/assets.pak dist/assets.zip   # ZIP → RGPK
rgpui assets zip --out dist/assets.zip dist/assets.pak   # RGPK → ZIP
rgpui assets pak --list dist/assets.pak
rgpui assets preview assets/demo dist/assets.zip dist/assets.pak
```

### KTX2 压缩纹理（`texture`）

`Ktx2Reader` / `Ktx2Writer` 复用已在 `Cargo.lock` 中的 `ktx2`（容器 / DFD / KVD 解析，零新版本依赖），
本 crate 负责超压缩解压/压缩、块解码与 RGBA8 编码，输出行优先 RGBA8 缓冲；无需系统时钟，相同输入逐字节复现：

```rust
use rgpui_render::{Atlas, AtlasRegion, Ktx2Reader, Sprite, SpriteBatch};

let tex = Ktx2Reader::open("assets/hero.ktx2")?;
let image = tex.rgba8_preview()?; // Ktx2Image { width, height, rgba }
let atlas = Atlas::from_rgba(image.width, image.height, image.rgba)?;
let mut batch = SpriteBatch::new(640, 360);
batch.push(Sprite::new(AtlasRegion { x: 0, y: 0, width: image.width, height: image.height }));
```

- **容器与超压缩**：校验魔数、4 字节对齐、mip/level 索引与 DFD 块尺寸/颜色模型一致性；支持 None / ZLIB / Zstandard（复用 `flate2` / `zstd`），解压受 `Ktx2Options`（单级默认 128 MiB、0 级最大边长 16384）约束，BasisLZ 与 LZMA 明确报错。
- **块解码**：无压缩 RGBA8 / BGRA8 / RGB8 / RG8 / R8，桌面 BC1–BC5（含透明与 6/8 级 alpha 插值）、BC6H HDR（`texture::bc6h`，UF16/SF16 全 14 种块模式、逐模式端点位交错、符号扩展与逆 delta、binary16 反量化并钳制到 RGBA8、保留模式透明黑）与 BC7/BPTC（`texture::bc7`，全 8 种块模式、192 张分区表、锚点索引少存 1 位、P 位展开、模式 4/5 双索引集合与通道旋转、保留模式透明黑），移动端 ETC2 RGB / RGB+A1 / RGBA8 与 EAC R11 / R11G11，以及 ASTC 2D LDR / HDR（`texture::astc`，4×4 至 12×12 全 14 种块尺寸、28 个 UNORM/sRGB + 14 个 SFLOAT 变体，常量色/void-extent 块、1–4 分区 hash52 分区表、BISE/Trit/Quint 整数序列与权重反采样、单/双权重平面、10 种 LDR + 6 种 HDR 端点格式、蓝色反收缩与差分 bit-transfer、LNS→FP16 端点插值并钳制到 RGBA8，与 ARM `astc-encoder` 官方 LDR/HDR 参考实现逐像素一致）；非块倍数尺寸按右/下边界裁剪；sRGB 变体保留编码值供 GPU 采样或 PNG 输出，不在此处线性化。
- **编码与写入**：`Ktx2Writer` 从已编码的各 mip 级字节生成规范对齐的 KTX2 容器（含正确 DFD/KVD、4 字节对齐与各级长度校验）；`encode_rgba8` 把行优先 RGBA8 编码为全部 LDR 格式（R8 / R8G8 / RGB8 / BGR8 / RGBA8 / BGRA8、BC1 RGB(A) / BC2 / BC3 / BC4 / BC5 / ETC2 RGB·RGB+A1·RGBA8 / EAC R11·R11G11 / BC7 / ASTC 2D 全 14 种块尺寸，含各自 sRGB 变体）、BC6H UF16 / SF16 与 ASTC 2D HDR SFLOAT 全 14 种块尺寸（BC 块采用精选候选端点与最近索引搜索，ETC2 Individual 双划分与 EAC 修饰表坐标下降，BC7 采用模式 1/6/7 的最小二乘端点拟合、索引重分配与 P 位翻转，ASTC 2D LDR 采用 1–4 分区（1/2 分区用格式 12 matched CEM，3/4 分区用格式 6 + highpart 位）、11 位块模式枚举与权重量化等级 1/2/4/5/7/8/10/11、双线性权重反投影与最小二乘端点重拟合、BISE/Trit 整数序列与端点反量化闭环（与 ARM 官方 LDR 参考逐像素校验）；BC6H 采用 8 位→binary16 精确可逆映射、14 种模式全枚举、反量化域分位数初值与端点逐步二分坐标下降、按精确解码路径选择索引，透明模式与解码公式严格对称；ASTC HDR 采用 F16 常量色块，并在 HDR profile 的格式 14（RGB 12 位 LNS + 8 位 Alpha，经 `hdr_rgb_unpack` 解析逆映射）与线性 LDR 格式 12（RGBA 8 位直接端点，按 `*257` 展开 UNORM16）之间按精确解码 SSE 择优，误差较高时再尝试 HDR profile 下 2 分区格式 6（RGB Scale + matched CEM），配合 x 向斜坡权重初值、BISE 权重坐标下降与 ARM 官方参考逐像素校验；LDR/HDR 编码热路径共用查表量化、按块尺寸缓存的候选计划与分区种子归属表、增量权重网格下降与无分配定长缓冲，HDR 额外使用 64K LNS/UNORM 端点到 8 位查表与位域内联重建），可选 2×2 盒式 mip 链与 ZLIB / Zstandard 超压缩，输出确定性逐字节可复现。
- **资产与 CLI 闭环**：`AssetKind::Ktx2` / `AssetValue::Ktx2` 纳入 `AssetServer` 与 `preview_entry`，`rgpui assets ktx2 --format bc3 --mipmaps --zstd --out hero.ktx2 hero.png` 编码 PNG 并自检，`rgpui assets ktx2 --format etc2-rgba8 --out hero_mobile.ktx2 hero.ktx2` 在 KTX2 格式间转码（或显式 `--transcode`），`--list` 列出各级尺寸与字节，`--extract DIR [--mip N]` 解出 PNG，`rgpui assets preview hero.ktx2` 输出格式、尺寸、mip/层/面、超压缩与 KVD 摘要。示例 `cargo run -p rgpui-render --example ktx2_textures` 演示 RGBA8·ZLIB、BC1·Zstandard、ETC2 RGBA8、BC7·ZLIB、BC6H·Zstandard、ASTC·ZLIB、ASTC HDR·Zstandard（ARM 官方参考块）与现场 `encode_rgba8` 生成的 BC3·Zstandard、BC7·ZLIB、ASTC 4×4·Zstandard、ASTC 6×6·ZLIB、BC6H SF16·ZLIB、ASTC 6×6 HDR·ZLIB，解码后经 `Atlas` → `SpriteBatch` → `paint_batch` 呈现。
- **边界**：BasisLZ / UASTC 需外部 `basis-universal` 转码器，PVRTC、ASTC 3D 与 1D 纹理暂不支持，均返回 `Ktx2Error::UnsupportedFormat` / `UnsupportedSupercompression`，不静默输出错误像素。

### 与核心协同：通用能力下沉、视觉层独立演进

| 层 | 职责 | 依赖方向 |
|----|------|----------|
| `rgpui` | 界面、布局、事件、主题、GPU 路径/精灵/动画时钟等**基础图元**；按需提供通用 GPU 能力（如 `Window::paint_atlas_sprites`、`AtlasSprite`、`PolychromeSprite.tint`） | 不依赖任何增强库 |
| `rgpui-render` | 矢量 SVG 特效与动画、Lottie 子集管线、精灵批与粒子系统（未来：三端 Shader 效果槽） | 依赖 `rgpui` 公开 API（与核心同仓迭代，不为独立性重复造轮子） |
| 第三方 `rgpui-*` | 各自领域的增强库（图表、粒子、视频、动效等） | 同样只依赖 `rgpui` 公开 API |

- 应用按需引入 `rgpui-render`，不使用的应用不增加任何编译/运行成本；
- 核心 `rgpui` 中的 `SVGRenderer` 保持原有纯色实现，不被本 crate 的特效 API 污染；需要新 GPU 能力时在核心做通用扩展并同步三端后端，而不是在扩展库里维护第二套着色器；
- 可选 `dom-backend` feature：开启后（需同步开启 `rgpui/dom-backend`）输出等价 SVG `<img>` 回退——线性渐变输出 `<linearGradient>`（完整停止点列表）、径向输出 `<radialGradient>`、锥形退化为沿起始角度的线性渐变、发光输出 `<filter><feGaussianBlur>`。

## 特点

- 基于 Rust 与 wgpu 构建（Windows 走 D3D11/HLSL、macOS 走 Metal、Linux 走 wgpu/WGSL，TUI 另有 CPU 回退）；
- GPU 加速渲染，渐变与路径覆盖度在着色器中逐像素计算；
- 跨平台支持，与 `rgpui` 共享同一窗口、主题与事件循环；
- 与 `rgpui` 无缝集成：特效组件是普通 `IntoElement`，可直接放进布局；
- 支持从桌面 UI 到轻量 2D 应用 / 小游戏的扩展。

## 应用场景

- 动态 Logo 与标题栏效果
- AI 状态动画（思考中、生成中、完成）
- 高级 UI 特效（按钮流光、卡片光晕、加载指示）
- 桌宠与交互动画
- 2D 小游戏
- 实时数据可视化

## 示例与研究

### 视觉与渲染

```bash
cargo run -p rgpui-render --example svg_effects
cargo run -p rgpui-render --example gpu_checkerboard
cargo run -p rgpui-render --example anim_timeline
cargo run -p rgpui-render --example effects_showcase
cargo run -p rgpui-render --example fireworks
cargo run -p rgpui-render --example sprite_batch
cargo run -p rgpui-render --example atlas_packer
cargo run -p rgpui-render --example particle_system
cargo run -p rgpui-render --example lottie_player
cargo run -p rgpui-render --features lottie-raster --example lottie_raster
cargo run -p rgpui-render --example sdf_text
cargo run -p rgpui-render --example font_subset
cargo run -p rgpui-render --example ktx2_textures
cargo run -p rgpui-render --example asset_preview
cargo run -p rgpui-render --features atlas-cli --bin atlas-pack -- --help
cargo run -p rgpui-render --features shader-lab --example shader_cross_compile
```

### 小游戏运行时（`play`）

```bash
# 弹球：固定步长主循环 + 场景树 + 动作映射 + 分层碰撞 + GPU 实例化精灵批
# 键鼠：←/→ 或 A/D 移动挡板，空格/左键发球，P 暂停，R 重开
# 手柄：DPad ←/→ 移动，A（South）发球，X（West）暂停，B（East）重开
cargo run -p rgpui-render --example breakout

# 瓦片平台跳跃：Tiled 地图 + 平台物理 + 虚拟摇杆/触屏按钮 + 相机跟随 + 存档
# 键鼠：←/→ 或 A/D 移动，空格跳跃，P 暂停，R 重开，S 存档，L 读档
# 触屏：左下摇杆移动，右下按钮跳跃（鼠标按下/拖动复用同一触控状态机）
# 手柄：DPad ←/→ 移动，A（South）跳跃（与虚拟按钮共用槽位）
cargo run -p rgpui-render --example tilemap_explorer

# 刚体动力学：双点接触流形、箱子堆叠、倾斜落平、圆盘滚动 + 确定性回放调试器
cargo run -p rgpui-render --example dynamics_demo
```

### Web 宿主示例（`examples/web_render` / `examples/rgpui_story`）

`rgpui-render` 的 examples 带 `test-support` 开发依赖（`proptest` → `wait-timeout` 不支持 wasm），
无法直接编译到浏览器；Web 端验证使用独立宿主子 crate `examples/web_render`，与桌面共用同一份源码。
`examples/rgpui_story` 的「高级渲染（rgpui-render）」分组也收录了 RTT 后处理、GPU 精灵批、粒子系统与
Lottie 四个故事，原生与 Web 共用一套代码；GitHub Pages 部署在 `/rgpui/story/`：

```bash
# 浏览器（Chrome / Edge 支持 WebGPU）：在 examples/web_render 目录执行
# 必须用 release：debug 构建带完整调试信息，wasm 约 340MB，浏览器无法加载
trunk serve --release

# 桌面（同一份源码）
cargo run -p web_render
```

> **手柄接入说明**：以上游戏示例默认预置 `GamepadManager::with_stub()`——没有真实手柄时 stub 恒空快照，键鼠/触屏路径完全不受影响。要接真实手柄，未来由独立 feature crate 实现 `GamepadDevice` trait 后通过 `GamepadManager::add_device(Box::new(...))` 注入即可，示例游戏逻辑零改动。手柄抽象本身（`play::gamepad`）是纯逻辑、零依赖、与平台无关的，不引入 `gilrs` 或 OS 原生绑定。

### 平台支持矩阵

| 平台 | `rgpui-render` 库编译 | GPU 呈现（`GpuContext::from_window`） | play 示例运行 |
|------|----------------------|--------------------------------------|---------------|
| Windows | ✅ 完整 | ✅ D3D11（`rgpui-windows`） | ✅ 完整可玩 |
| Linux | ✅ 完整 | ✅ wgpu（`rgpui-wgpu`） | ✅ 完整可玩 |
| Android | ✅ 完整 | ✅ wgpu（`rgpui-wgpu`） | ⚠️ `examples/*.rs` 是桌面 bin，宿主需独立 NDK 子 crate |
| macOS | ✅ 完整 | ⚠️ 无后端 → 空后端，返回 `None` 降级 | ⚠️ 能编译，GPU 呈现降级为空画面 |
| wasm32 | ✅ 编译通过（含默认 `gpu`） | ✅ wgpu 后端，Chrome WebGPU 实机验证（`examples/web_render` 与 `examples/rgpui_story` 新故事） | ⚠️ 逻辑可编译；Web 宿主见 `examples/web_render` / `examples/rgpui_story` + trunk |

> **平台说明**：`play::gamepad` 等纯逻辑模块没有任何平台 `cfg`——纯逻辑、零依赖、不碰 GPU 也不碰 OS，全平台可编译。`gpu` feature 的平台后端覆盖 Windows（D3D11）与 Linux / Android / Web（wgpu），其余平台（macOS / iOS / TUI）落到 `gpu::backend` 的空后端（`GpuContext::from_window` 返回 `None`，调用方降级）。**wasm32 已接通并实机验证**：zstd 按平台拆分（原生 `zstd` / wasm 纯 Rust `ruzstd`，避免 `zstd-sys` 的 C 构建）；`rgpui-web` 实现 `with_render_device` 借出 `WgpuRenderDevice`；`rgpui-render` 的 wgpu 后端与 `rgpui-wgpu` 的 `WgpuTexture` 采样分支均覆盖 wasm；核心 `WgpuTextureFrame` 的句柄类型在 wasm 上放宽为 `Arc<dyn Any>`（浏览器 `wgpu::Texture` 不是 `Send + Sync`）。独立 Web 宿主子 crate `examples/web_render` 在 Chrome WebGPU 实机确认 `GpuContext::from_window → create_texture → upload_rgba → GpuTexture::paint` 呈现滚动棋盘格、控制台无 error；实机同时修复了 Chrome/Tint 的 uniformity 校验（`fs_quad` 的 `dpdx`/`dpdy` 提到提前返回之前、`fs_surface_rgba` 先 `textureSample` 再裁剪早退）。真实手柄后端（`gilrs` 等）作为独立 feature crate 按平台选择性编译（Windows XInput / Linux evdev / macOS GameController / Web Gamepad API / Android NDK），不进默认编译、不污染主库依赖。

WGSL 效果槽三端交叉编译验证与阻塞点见 [`docs/shader-effects-research.md`](../../docs/shader-effects-research.md)；技术路线与性能评估（Glow / Blur / Shader / 粒子 / Lottie 等 SVG 之外的图片动画技术对比）见仓库 `docs/rendering-effects-research.md`；第三方增强库编写指南见 `docs/extension-crates-guide.md`；**生态调查、小游戏支持与长期 TODO** 见 [`docs/rgpui-render-roadmap.md`](../../docs/rgpui-render-roadmap.md)。

## License

Apache-2.0
