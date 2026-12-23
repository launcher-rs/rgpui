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
| RTT 后处理链 | 已落地 | `rgpui_render::effects::EffectChain` / `EffectSurface`：离屏 RGBA8 缓冲池、可分离盒式近似高斯模糊、Bloom、色差、调色、确定性噪点与溶解、暗角；经 `GpuContext` 上传呈现，无 GPU 设备时安全降级 |
| 窗口 GPU 上下文 | 已落地 | `rgpui_render::gpu::GpuContext`：绘制阶段借窗口渲染设备（Windows D3D11 / Linux·Android wgpu）、创建同设备离屏纹理、上传 RGBA8、经 `surface()` 呈现；macOS / Web / TUI 安全降级 |
| 2D 精灵批渲染 | 已落地 | `rgpui_render::sprite::{Atlas, SpriteSheet, SpriteBatch, SpriteSurface, paint_batch, pack_atlas}`：图集打包与 JSON 清单、网格帧、正交相机、平移/旋转/缩放、tint/UV 翻转、z 排序与裁剪；`paint_batch` 经核心 `Window::paint_atlas_sprites` 逐精灵 GPU 实例化绘制，另保留 CPU 光栅化 + 单次上传路径 |
| Shader 特效支持 | 可行性已验证 | `shader-lab` feature 用 `naga` 将一份 WGSL 交叉编译到 HLSL / MSL / SPIR-V（两份效果槽样例、59 项测试通过）；三端原生编译与管线接入待落地，见 [`docs/shader-effects-research.md`](../../docs/shader-effects-research.md) |
| Particle 粒子系统 | 已落地 | `rgpui_render::particle`：发射器形状、重力/阻尼/径向/涡旋力场、边界反弹、生命周期颜色与尺寸渐变、确定性固定步长模拟与统一实例数据，经 `paint_instanced_all` 核心 GPU 实例化绘制；compute 粒子迁移计划中 |
| 多帧位图动图（GIF / 动画 WebP / APNG） | 已由核心支持 | `rgpui` 的 `img()` 解码为多帧 `RenderImage`（APNG 复用 `png` / `image` 的 `ApngDecoder`）；Lottie 等矢量动画资源计划中 |
| 固定步长主循环与确定性随机 | 已落地 | `rgpui_render::play::{GameLoop, Time, PauseReason}` 与 `DeterministicRng`：固定步长、渲染插值、失焦暂停（`set_focused` 区分 `PauseReason::{Manual, Unfocused}`，失焦自动暂停且不覆盖手动暂停；`BackgroundPolicy::{Pause, Throttle(fps)}` 支持失焦暂停或按目标帧率合并降频并返回 `LoopTick::Throttled` 跳过渲染，示例经 `observe_window_activation` 接线）、步数预算丢弃提示与可复现随机源 |
| 瓦片地图 · 相机 · 存档 · 遥测 | 已落地 | `play::{TileMap, Tileset, CameraController, SaveManager, Telemetry}`：Tiled TMJ/TSJ 与 TMX/TSX 子集（正交/等距/交错/六边形网格、CSV / XML / base64（含 zlib、gzip、zstd 压缩）瓦片数据、无限地图 chunks 与负坐标、动画瓦片、Wang sets 地形集、图像层与图层组、图像集合 tileset、视口剔除、对象层/瓦片碰撞导出）、死区跟随/边界钳制/确定性震屏/视差、版本化迁移（JSON / RON / postcard 编码自动识别）与原子写入、FPS/P95 帧遥测；示例 `tilemap_explorer` 串成可玩闭环 |
| 平台角色物理 | 已落地 | `play::{PlatformPhysics, PlatformBody, PlatformInput, PlatformOutcome, Locomotion, SlopeDirection, MovingPlatform}`：水平/垂直分轴 AABB 解算、共面瓦片按轴最大分离、向下短射线贴地探测、确定性跳跃与世界边界钳制、单向平台（`Collider::one_way`）、单向斜坡（`Collider::slope`，上下坡贴面行走）、梯子（`Collider::ladder`，`Locomotion::Climbing` 显式攀爬状态）与往返移动平台（载人）；`tilemap_explorer` 已改用该模块 |
| 刚体动力学（冲量解算） | 已落地 | `play::{DynamicsWorld, RigidBody, RigidBodyId, DynamicsOutcome}`：半隐式欧拉积分、空间网格宽相 + `collision` 窄相、顺序冲量迭代（法向弹性 + 库仑摩擦 + 角冲量）、穿透位置修正与世界边界钳制；自动推导圆盘/矩形转动惯量、分层掩码与传感器、线性/角阻尼与重力缩放；零新依赖、确定性可复现，与碰撞检测和平台角色物理互补 |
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
- **发光质量档位**：`SvgGlow` 支持 `with_quality(GlowQuality::{Low, Medium, High})`（4 / 8 / 12 层）或 `with_layers(1..=16)`；每层透明度按总层数自动归一化，降档后整体亮度基本不变、开销显著降低。
  ```rust
  use rgpui_render::{GlowQuality, SvgGlow};
  SvgPath::new(LOGO_R_PATH)
      .glow_style(SvgGlow::new(hsla(0.62, 1.0, 0.62, 0.8), px(10.0)).with_quality(GlowQuality::Low))
  ```

公开 API 一览：`SvgPath`、`AnimatedSvg`、`SvgGlow`、`GlowQuality`、`SvgPaint`、`LinearGradientSpec`、`RadialGradientSpec`、`ConicGradientSpec`、`SvgTransform`（均可从 crate 根或 `rgpui_render::svg` 导入）、`anim::{Easing, EventId, Frame, Keyframe, Repeat, Timeline, TimelineBind, TimelineEvent, TimelinePlayer, Track, TrackId, Tween, Value}`、`effects::{BlurQuality, Effect, EffectChain, EffectError, EffectSurface}`、`gpu::{GpuContext, GpuTexture}`、`sprite::{Atlas, AtlasManifest, AtlasRegion, Camera2D, ClipRect, OrthoTransform, PackOptions, PackedAtlas, PackerInput, Sprite, SpriteBatch, SpriteError, SpriteQuad, SpriteSheet, SpriteSurface, pack_atlas, paint_batch}`（crate 根同样导出）。各平台渲染管线的能力差异（例如 macOS Metal 后端目前只取前两个渐变停止点）属于 `rgpui` 路径着色器的既有行为。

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
        return; // macOS / Web / TUI 或设备忙：降级显示占位图，不 panic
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
| macOS / iOS / Web / TUI | 无 | `GpuContext::from_window` 返回 `None` | 明确降级，不 panic |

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
- **边界与降级**：当前处理调用方提供的 RGBA8 图像；`SvgPath` 大半径发光自动重定向到 RTT 需核心离屏渲染目标 API，暂未实现。不支持借设备的平台（macOS / iOS / Web / TUI）`EffectSurface::from_window` 返回 `None`，调用方降级显示静态内容。
- **示例**：`cargo run -p rgpui-render --example effects_showcase`，两张并排画布由时间轴驱动 Bloom/色差/暗角与溶解/噪点/调色，Windows 实机截图确认。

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
- **示例**：`cargo run -p rgpui-render --example sprite_batch`，程序化生成 2×2 图集与 49 个精灵（旋转、呼吸缩放、帧动画、z 交错、裁剪），Windows 实机截图确认 `core-instanced · 49 quads`。
- **帧动画状态机**：`AnimationMachine` 定义命名状态（帧区域、时长、偏移、tint、循环方式 `Once`/`Repeat`/`PingPong`、帧事件）与自动转移（`Complete` / `Event`）；`AnimationController` 是显式「播放/暂停/结束」状态机，由 `GameLoop` 固定步长驱动，逐帧发出 `ControllerEffect::{Frame, Event, Transition, Loop, Finished}`，不直接执行用户副作用；`sprite` / `sprite_from_regions` 直接产出当前帧 `Sprite`。`NineSlice` 按 3×3 边距展开为 9 个精灵，四角不变形、四边与中心拉伸，可并入同一 `SpriteBatch` 一次提交。示例 `cargo run -p rgpui-render --example sprite_animation` 演示 idle/run/jump 状态机、脚步事件尘土与九宫格面板（←/→ 或 A/D 移动、空格跳跃、P 暂停、R 重开，Windows 实机截图确认 `jump · 跳跃 1`）。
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
- **示例**：`cargo run -p rgpui-render --example particle_system`，喷泉（重力 + 阻尼 + 边界反弹）与旋涡（环发射 + 涡旋 + 径向吸引）共享同一图集，由 `GameLoop` 以 1/120s 固定步长驱动，Windows 实机截图确认 `core-instanced` 动态变化。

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
- **虚拟触屏控件**：`play::touch` 提供 `VirtualStick`（中心/半径/死区，`axis_for` 死区外线性重映射并钳制到满量程、`knob_for` 旋钮偏移钳制）、`VirtualButton`（圆形命中区，对应 `InputKey::Gamepad(slot)` 槽位）与 `TouchControls`（`handle_touch(TouchId, TouchPhase, [x, y])` 多指捕获：按下即捕获、滑出按钮不误释放、抬起/取消才释放；`sync_actions` 把按下/释放边沿同步进 `ActionMap`，`clear` 在失焦/暂停时防粘键）。示例 `tilemap_explorer` 用 `paint_quad` 绘制左下摇杆与右下跳跃按钮 overlay（按下高亮），鼠标按下/拖动/抬起换算到画布坐标后复用同一套触控状态机。
- **碰撞**：`Shape::{Aabb, Circle, Obb}`、`intersect` 返回由 a 指向 b 的分离法线与穿透深度，`raycast` 支持三类形状；`CollisionWorld` 用 `SpatialGrid<Id = ColliderId>` 均匀网格做宽相，按 `layer` / `mask` 双向过滤后报告接触对，只负责窄相检测，不强制冲量解算。
- **刚体动力学**：`play::{DynamicsWorld, RigidBody, RigidBodyId, DynamicsOutcome}` 在 `collision` 窄相之上解算带质量与转动惯量的刚体响应：`RigidBody::new(shape, mass)` 自动推导圆盘 `0.5·m·r²` / 矩形 `m·(w²+h²)/12` 惯量，带 `position` / `angle` / `velocity` / `angular_velocity` 与恢复系数、摩擦、阻尼、重力缩放、层掩码和传感器标记；`world_shape()` 在非零角度下以 `Shape::Obb` 参与碰撞，接触点取两形状沿法线支撑点中点。`DynamicsWorld::step(dt)` 按「半隐式欧拉积分 → 宽相/窄相收集接触 → 顺序冲量迭代（法向弹性 + 库仑摩擦，含角冲量）→ 穿透位置修正 → 世界边界钳制」推进一个固定步，`DynamicsOutcome` 回报本步接触数与边界命中数供音效/粒子触发。`SpatialGrid` 泛化为 `SpatialGrid<Id>`，动力学以 `RigidBodyId` 复用同一宽相；零新依赖、无系统时钟，相同输入序列逐 bit 可复现（见 `play::dynamics` 单测）。
- **平台角色物理**：`PlatformPhysics::step` 把运动学角色与静态碰撞体的解算收敛成一个固定步接口：水平/垂直分轴移动并按轴取最大分离量（同时压在相邻瓦片上不会被重复弹出）、重力积分与最大下落速度、向下短射线贴地探测稳定 `on_ground`、仅落地时起跳，`PlatformOutcome` 回报 `jumped` / `landed` / `hit_ceiling` / `hit_wall` 供音效或粒子触发；`PlatformBody::collider` 同步角色碰撞体到 `CollisionWorld`，`PlatformBody::ground` 记录本步站立的碰撞体。`Collider::one_way(true)` 标记单向平台（仅 AABB，只从上方阻挡下落角色，可从下方跳穿或侧面穿过）；`Collider::slope(SlopeDirection::{RisingRight, RisingLeft})` 把 AABB 顶面解释为单向线性斜坡，角色从上方落下或沿坡行走时底边对齐到水平跨度内最高坡面（上下坡按水平位移与坡度比连续吸附，从下方/侧面穿过），`PlatformBody::ground` 记录斜坡碰撞体；`Collider::ladder(true)` 标记梯子区域（不参与实心分离，`CollisionWorld::query_bounds` 宽相粗筛 + 窄相相交检测），角色在梯子上有垂直输入时进入 `Locomotion::Climbing` 显式状态（不受重力、`PlatformInput::move_y` 驱动并钳制到 `climb_speed`，松开悬停、移出梯子或下爬落地自动退出、跳跃直接起跳），`PlatformBody::{mode, on_ladder}` 透出状态；瓦片集 `slope` / `ladder` 属性由 `add_tile_colliders` 自动导出；`MovingPlatform::spawn` 在两端点间匀速往返（越界镜像反射、确定性可复现），`step` 推进并同步碰撞体、`carry` 携带站立角色。不含动力学刚体。
- **示例**：`cargo run -p rgpui-render --example breakout`，用固定步长主循环、场景树、动作映射、分层碰撞与 `paint_batch` 实现完整弹球玩法（←/→ 或 A/D 移动挡板，空格/左键发球，P 暂停，R 重开），并附确定性回放单测。

### 瓦片地图、相机、存档与遥测（`play`）

- **瓦片地图**：`TileMap::from_json` / `from_json_with_tilesets` 解析 Tiled 正交、等距、交错与六边形 TMJ 与内嵌/外部 TSJ，`TileMap::from_tmx` / `from_tmx_with_tilesets` 解析 Tiled XML（TMX / TSX），两条路径统一到同一 `TileMap`（瓦片层、对象层、自定义属性、GID 翻转标志、动画瓦片与瓦片集切帧网格）；XML 瓦片数据支持 CSV、`<tile gid>` 元素与 base64（无压缩、zlib、gzip、zstd），缺失的 `columns` / `tilecount` 按图集尺寸推导；无限地图 chunks（TMJ `chunks` / TMX `<chunk>`，含负坐标）由 `TileChunk` 与 `TileLayerData::{tile_at, set_tile_at, grid_bounds}` 读写，视口剔除只遍历可见分块、`world_bounds` 合并各分块范围。等距地图（`TileOrientation::Isometric`）由 `tile_to_world` / `world_to_tile` 做菱形坐标换算与拾取，视口剔除按菱形外接 AABB 精确裁剪，`world_bounds` 给出菱形网格外接矩形。`visible_sprites` / `visible_sprites_in_layer` 按相机逆变换做视口剔除并产出 `Sprite` 列表，`visible_image_sprites` 产出视口内可见的图像层精灵（`ImageLayer::{world_bounds, image, image_width, image_height}`），`add_object_colliders` / `add_tile_colliders` 把对象层与 `collision` 属性瓦片导出到 `CollisionWorld`（等距瓦片按菱形外接 AABB 导出）。交错与六边形地图（`TileOrientation::{Staggered, Hexagonal}`、`StaggerAxis::{X, Y}`、`StaggerIndex::{Odd, Even}`、`hex_side_length`）按 Tiled `tileToScreenCoords` 几何计算瓦片位置，提供 `world_to_tile` 最近中心拾取、`world_bounds` 精确外接矩形、视口剔除与外接 AABB 碰撞导出；地形集（Wang sets）：`WangId`（8 方向颜色索引）、`WangColor`、`WangTile`、`WangSet`（`wang_id` / `tile_for` / `color` 自动拼接查询）与 `Tileset::wang_set`，TMJ `wangsets` 与 TMX/TSX `<wangsets>` 统一解析。图层组（`Layer::Group` / `GroupLayer`、TMJ `group` 与 TMX `<group>` 统一递归解析，最大嵌套 32 层）：渲染、视口剔除与碰撞导出沿组层递归合成偏移（累加）、不透明度（相乘）、可见性（相与）、着色 `tintcolor`（逐通道相乘）与 z 基址（累加），`tile_layer` / `object_layer` 按名称递归查找子图层；图像集合 tileset（`TileImage` / `TileDef::image` / `Tileset::{is_image_collection, tile_image}` / `TileMap::gid_image`，TMJ `tiles[].image` 与 TMX `<tile><image>` 统一解析，瓦片对象按独立图片尺寸导出碰撞体）。其他未知压缩算法 / 图层类型明确报错或跳过，不 panic。
- **相机控制**：`CameraController` 提供死区跟随、指数平滑、缩放插值、视口边界钳制、基于 `DeterministicRng` 的确定性震屏与 `parallax_camera(factor)` 视差层（0 = 远景固定，1 = 主相机）。
- **版本化存档**：`SaveManager` + `SaveBackend`（`MemoryBackend` / `FileBackend`）写入带魔数与 FNV-1a 校验和的信封，`load_with_migrations` 按 `Migration` 逐级升级旧版数据；`SaveFormat::{Json, Ron, Postcard}` 支持 JSON（默认）、RON 文本与 postcard 紧凑二进制编码（`with_format` 设置写入格式，读取按字节前缀自动识别，校验和基于规范化 JSON 字节与格式无关）；`FileBackend` 使用「临时文件 + `sync_all` + `rename`」原子替换，槽名校验防止路径逃逸。
- **帧遥测**：`Telemetry` / `FrameStats` 用固定容量环形缓冲统计 FPS、平滑帧时间、P95、模拟耗时与 draw call / 精灵计数，不依赖系统时钟，可直接用于回放对比。
- **示例**：`cargo run -p rgpui-render --example tilemap_explorer`，把 anim 水面瓦片、远景视差、水晶收集、尖刺震屏、自动存档与 HUD 遥测串成可玩闭环（←/→ 或 A/D 移动、空格跳跃、P 暂停、R 重开、S 存档、L 读档；左下虚拟摇杆 + 右下跳跃按钮支持触屏，也可用鼠标拖动模拟）。

### 与核心协同：通用能力下沉、视觉层独立演进

| 层 | 职责 | 依赖方向 |
|----|------|----------|
| `rgpui` | 界面、布局、事件、主题、GPU 路径/精灵/动画时钟等**基础图元**；按需提供通用 GPU 能力（如 `Window::paint_atlas_sprites`、`AtlasSprite`、`PolychromeSprite.tint`） | 不依赖任何增强库 |
| `rgpui-render` | 矢量 SVG 特效与动画、精灵批与粒子系统（未来：Shader、Lottie） | 依赖 `rgpui` 公开 API（与核心同仓迭代，不为独立性重复造轮子） |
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

```bash
cargo run -p rgpui-render --example svg_effects
cargo run -p rgpui-render --example gpu_checkerboard
cargo run -p rgpui-render --example anim_timeline
cargo run -p rgpui-render --example effects_showcase
cargo run -p rgpui-render --example sprite_batch
cargo run -p rgpui-render --example atlas_packer
cargo run -p rgpui-render --example particle_system
cargo run -p rgpui-render --features atlas-cli --bin atlas-pack -- --help
cargo run -p rgpui-render --features shader-lab --example shader_cross_compile
```

WGSL 效果槽三端交叉编译验证与阻塞点见 [`docs/shader-effects-research.md`](../../docs/shader-effects-research.md)；技术路线与性能评估（Glow / Blur / Shader / 粒子 / Lottie 等 SVG 之外的图片动画技术对比）见仓库 `docs/rendering-effects-research.md`；第三方增强库编写指南见 `docs/extension-crates-guide.md`；**生态调查、小游戏支持与长期 TODO** 见 [`docs/rgpui-render-roadmap.md`](../../docs/rgpui-render-roadmap.md)。

## License

Apache-2.0
