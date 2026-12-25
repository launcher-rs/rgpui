# rgpui-render 生态调查与长期 TODO

> 调查时间：2026-12。范围：把 `rgpui-render` 从「矢量 SVG 特效层」推进为 rgpui 的 **2D 实时视觉与交互运行时**，重点服务动态 UI、桌宠/角色、数据可视化与 **2D 小游戏**。
>
> 约束：核心 `rgpui` 保持精简但**允许按需下沉通用 GPU 能力**（如 `Window::paint_atlas_sprites` / `AtlasSprite` / `PolychromeSprite.tint`），`rgpui-render` 与核心同仓迭代、不为「独立性」重复造轮子；CI 使用 `--offline`，新增依赖前必须确认本地缓存与 CI 均可拉取。既有技术路线评估见 [`rendering-effects-research.md`](rendering-effects-research.md)。

## 0. 北极星与三个赌注

**北极星**：让写一个可玩的 2D 场景，和写一个 rgpui 界面一样自然——同一个窗口、同一套事件与主题、同一个合成时钟，不需要另起一个游戏引擎项目。

三个大胆判断：

1. **不引入重型 C++ 渲染栈**（Skia / Rive Runtime / ThorVG），也不和 Bevy 拼 3D 编辑器。Rust + wgpu + 平台原生能力的组合已足够做 2D；`rgpui-render` 做「薄而完整」的运行时，把矢量、特效、动画、精灵、粒子、输入、游戏循环串成一套 API。
2. **GPU 自定义渲染今天就能以扩展库身份落地**：核心已公开 `Window::with_render_device`（借窗口 GPU 设备）与 `Window::paint_surface` / `SurfaceSource::WgpuTexture`（贴回自有纹理），`rgpui-wgpu::BorrowedWgpuTextureProducer` 已跑通「借设备 → 建纹理 → 贴进窗口」链路。这意味着 Sprite 批渲染、GPU 粒子、RTT 后处理、Lottie 光栅化都可以留在 `rgpui-render` 内，不必膨胀核心。
3. **小游戏是最佳试金石**：桌宠、小游戏、动态 Logo 共享同一批底层能力（精灵/图集、粒子、相机、时间轴、输入、音频、存档）。先把这批能力做成独立 crate，未来桌面应用的「可交互演示 / 引导 / 小组件」直接复用。

建议的 crate 家族（避免单体臃肿，可按需引入）：

```text
rgpui（界面/布局/事件/主题/基础图元）
  ├── rgpui-render   2D 渲染与视觉：SVG/矢量、特效、粒子、精灵批渲染、Shader、RTT、Lottie
  ├── rgpui-play     轻量 2D 小游戏运行时（暂名）：固定步长循环、场景栈、相机、碰撞、瓦片地图、输入映射、存档
  ├── rgpui-audio    音频（暂名）：BGM/SFX/混音/2D 声像
  └── rgpui-3d       三维世界（既有）
```

`rgpui-play` 与 `rgpui-audio` 依赖 `rgpui-render`/`rgpui`，**不反向依赖核心**；不需要游戏的桌面应用只引入 `rgpui-render` 即可。

## 1. 现有可复用资产盘点

### 1.1 核心公开图元（扩展库已在用/可直接用）

| 能力 | 公开入口 | 对游戏/特效的意义 |
|------|----------|-------------------|
| 自绘画布 | `canvas(prepaint, paint)`、`Canvas::with_dom`、`Canvas::a11y*` | 所有自定义渲染元素的载体 |
| GPU 路径 | `PathBuilder`、`PathStyle`、`Window::paint_path`、`Background`（纯色/4 停止点线性·径向·锥形渐变） | 矢量图形、发光描边、特效层基础 |
| 四边形/图片/字形 | `Window::paint_quad`、`Window::paint_atlas_sprites`、`AtlasSprite`、`paint_image`、`paint_emoji`、`paint_glyph`、`img()`、`RenderImage::new(Frame)` | 位图精灵、序列帧、图标、UI 内嵌；**共享图集 GPU 实例化批绘制**（UV 子区域/仿射/tint/裁剪） |
| 外部表面 | `Window::paint_surface`、`SurfaceSource`（`WgpuTexture`/CoreVideo/dma-buf）、`surface()`、`SurfaceProducer`、`PlaybackClock`、`FrameLease` | **自定义 GPU 渲染器呈现帧的现成通道** |
| 借设备 | `Window::with_render_device` → `rgpui_wgpu::WgpuRenderDevice`（Linux/Android）、`rgpui_windows::WindowsRenderDevice`（D3D11） | 同设备创建纹理/管线，避免跨设备拷贝 |
| 动画 | `Animation`、`AnimationExt::with_animation`、`repeat_synced()`、`with_max_fps()`、`App::reduce_motion()`、`animation::{Spring, easing}` | 驱动补间/呼吸/流光/游戏节拍；尊重减少动效与焦点节流 |
| 输入与手势 | `KeyDownEvent`、`MouseButton`、`TouchEvent`/`TouchPhase`、`GestureDetector`、`ScrollPhysics`、焦点/命中测试 | 键鼠与触屏已具备；手柄是空白 |
| 主题与无障碍 | `ActiveTheme`、`StyleRefinement`、accesskit 集成 | 游戏 UI 与桌面 UI 风格统一 |
| 离屏/测试 | `Window::render_to_image()`、headless app、视觉测试上下文、`guards` 守卫测试 | 渲染回归与截图验证基础 |

### 1.2 仓库内现成模块

- `rgpui-render::svg`：`SvgPath`、`AnimatedSvg`、`SvgGlow`、`GlowQuality`、`SvgPaint`、`LinearGradientSpec`、`RadialGradientSpec`、`ConicGradientSpec`（本分支新增：解析/路径几何跨帧与跨元素 LRU 缓存、发光质量档位、径向/锥形画刷与多停止点线性渐变分段绘制、`criterion` 基准）。`rgpui-render::gpu`：`GpuContext`、`GpuTexture`（借窗口 GPU 设备 + 同设备离屏纹理 + RGBA8 上传 + `surface()` 呈现；Windows D3D11 与 Linux/Android wgpu，其它平台降级）。`rgpui-render::anim`：`Timeline`/`Track`/`Tween`/`Easing`/`TimelinePlayer`/`TimelineBind`（复用核心缓动与 Spring，含事件、序列/并行与元素绑定）与 `SvgTransform`。`rgpui-render::effects`：`EffectChain`/`EffectSurface`/`Effect`/`BlurQuality`/`ToneMapCurve`/`BlendMode`/`EffectError`（离屏 RGBA8 缓冲池、可分离盒式近似高斯模糊、Bloom、色差、调色、色调映射、W3C 16 种混合模式、反锐化掩膜、噪点/溶解与暗角）。`rgpui-render::particle`：`EmitterShape`/`Force`/`WorldBounds`/`ColorRamp`/`ParticleConfig`/`ParticleSystem`/`ParticleInstance`/`ParticleSurface`（确定性 1/120s 固定步长模拟、重力/阻尼/径向/涡旋力场、边界反弹、生命周期颜色与尺寸渐变、多发射器合批单次上传；示例 `examples/particle_system.rs` 实机截图确认）。
- `rgpui-character`：桌宠/角色运行时雏形——`AnimationClip`/`AnimationPlayer`（序列帧）、`Behavior` 状态机、`PhysicsConfig`、`RenderCommand`、`AssetManager`、`CharacterRuntime`。可提炼为通用精灵动画与行为层。
- `rgpui-3d`：`Scenix3D` 离屏渲染到 `RenderImage`，与 `rgpui` 已有衔接；可与 2D 层组合（3D 背景 + 2D HUD）。
- 核心 `components/effects`：`aurora`、`confetti`、`particle_emitter`、`ripple`、`shimmer`、`marquee`、`pulse_indicator` 等轻量 CPU/渐变特效，可作为无 GPU 环境的降级方案；重特效应迁往 `rgpui-render` 的 GPU 实现。

### 1.3 缺口清单（按小游戏闭环排序）

1. ~~**GPU 批渲染/图集**~~（已补齐）：`Window::paint_atlas_sprites` + `AtlasSprite` 提供共享图集的 UV 子矩形/仿射变换/tint/裁剪逐精灵 GPU 实例化提交，三端复用 `PolychromeSprite` 管线；`rgpui-render::sprite::paint_batch` 与 `ParticleSurface::paint_instanced_all` 已接入；核心 `rgpui assets pack` 与 `atlas-pack` 共用 `PackCliOptions` / `pack_png_files` 打包核心，实机产物逐字节一致。
2. **跨后端自定义 GPU 渲染**：Windows 是 D3D11、macOS 是 Metal（且目前**未实现** `with_render_device`）、Linux/Android 是 wgpu；扩展库需要一个统一入口或明确的呈现路径。
3. **RTT 后处理**：Blur/Glow/Bloom、色调映射、混合模式、Shader 效果槽。
4. **游戏循环**：固定步长 + 插值 + 失焦暂停/后台降频 + 确定性随机。
5. **输入映射**：动作映射、手柄（`gilrs`）、虚拟摇杆/触屏按钮、重绑定、回放。
6. ~~**2D 碰撞/物理、瓦片地图、相机**~~（已补齐）：`play::collision` 提供 AABB/圆/OBB-SAT、多点接触流形（矩形面接触双点）、射线与空间网格宽相；`play::dynamics` 提供确定性刚体冲量解算（含双点接触流形）；`play::physics` 提供平台角色物理（分轴 AABB 解算、共面瓦片最大分离、贴地探测、确定性跳跃与边界钳制、单向平台与往返移动平台）；`play::tilemap` 解析 Tiled 正交 TMJ/TSJ 与 TMX/TSX（动画瓦片、视口剔除、对象层与瓦片碰撞导出）；`play::CameraController` 提供死区跟随、平滑、边界钳制、确定性震屏与视差。`rapier2d` 可选后端仍待补。
7. **音频**：无任何音频层（用户已决定 `rgpui-audio` 暂时靠后，优先推进其他能力）。
8. **资源管线**：图集打包（`rgpui assets pack` 已落地）、版本化存档（`play::save` 已落地）、异步加载/版本化缓存/显式热重载与四类资源预览（`rgpui_render::asset` 已落地）、确定性 RGPK 资源包与 `rgpui assets pak|preview` 工具链（`asset::pak` 已落地）、标准 ZIP 资源读取与确定性写入（`asset::zip` 已落地，Store/Deflate/Zip64/CRC-32/解压上限、固定时间戳与 RGPK 双向互转）、TrueType 字体子集（`text::subset` 已落地，按字符集重建 glyf/cmap/hmtx/校验和）、KTX2 压缩纹理（`texture::ktx2` / `texture::encode` 已落地，容器/DFD/KVD 读写 + ZLIB/Zstd 超压缩解压与压缩 + RGBA8·BC1–BC5·BC6H/BC7 BPTC·ETC2/EAC·ASTC 2D LDR/HDR 全 14 块尺寸解码，以及 RGBA8 → 全部 76 个 KTX2 格式（含 BC6H UF16/SF16 与 ASTC HDR SFLOAT）编码与 mip 链生成，`rgpui assets ktx2` 打通 PNG ↔ KTX2 编码/转码/解出闭环；BasisLZ/UASTC 转码待补）。
9. ~~**动画与骨骼**~~（部分补齐）：`anim` 时间轴与 `lottie` Phase 1/2/3 关键帧求值、预合成/重复器/圆角/文本/图片/遮罩/虚线/混合模式/效果已落地；骨骼动画（Spine/Rive）仍缺。
10. **动图格式**：`img()` 已支持 GIF / 动画 WebP / APNG（已接线 `ApngDecoder`）；`lottie` 自研 JSON 子集已落地（形状/纯色/预合成/图片/文本层、渐变、虚线与修剪路径、重复器、圆角、缓动、父子变换、矢量遮罩、混合模式、模糊/投影/填充效果与属性表达式子集：算术/条件/`Math.*`/`linear`/`ease`/`clamp`/`wiggle`/`loopOut`/`valueAtTime`/`thisComp.*` 及路径表达式 `createPath` / `value.vertices` 等，解析失败自动回退关键帧），Rive 仍缺。
11. **性能遥测**：`Telemetry` / `DebugHud` 已提供 FPS/P95/模拟耗时/帧时间迷你曲线 HUD 与确定性回放调试器；CPU 侧综合基准套件已落地于 `benches/render.rs`（RTT 后处理单项与整链、精灵合批/CPU 光栅化、粒子步进/实例、Lottie 求值/播放器推进、KTX2 BC1/ETC2/ASTC LDR/HDR 块编码，零外部资源、可直接 `cargo bench -p rgpui-render --bench render --offline`）；GPU 时间 HUD 仍待补。

## 2. 生态调查：值得集成或借鉴的项目

> 许可证来自本地缓存 `Cargo.toml` 或 crates.io 元数据。**本地缓存**列表示 `~/.cargo/registry` 已有对应版本，CI `--offline` 可直接使用（仍需同步 `Cargo.lock`）；未缓存的 crate 要走的路径是 `vendor/` 或 feature 门控 + CI 缓存确认。

### 2.1 GPU / 2D 渲染

| 项目 | 版本 / 许可证 | 本地缓存 | 可提供什么 | 代价与风险 | 建议 |
|------|---------------|----------|------------|------------|------|
| `wgpu` | 31（workspace 已锁）；MIT/Apache | 是（30/31） | 跨平台 GPU 设备、渲染/计算管线 | 核心 Windows/macOS 未走 wgpu；与 D3D11/Metal 设备互操作需共享纹理 | 作为 `rgpui-render` GPU 模块的统一后端（wgpu 后端平台原生可用），其它后端走 `SurfaceSource` 共享纹理 |
| `naga` | 31；MIT/Apache | 是 | WGSL 解析、校验、转 HLSL/MSL/SPIR-V | 仅着色器翻译，不含管线封装 | 用作未来「WGSL 写一次，三端跑」的跨编译层（见 §3.1） |
| `lyon` | 1.0.19；MIT/Apache | 是（核心已用） | 路径构建/描边展开（已通过 `PathBuilder` 暴露） | 描边展开在 CPU | 继续通过核心路径图元复用；无需新依赖 |
| `tiny-skia` / `resvg` / `usvg` | 0.12 / 0.50；BSD-3 / MIT·Apache | 是（核心已用） | 软件光栅化、SVG 解析渲染 | CPU 光栅化成本；单色 mask 丢失渐变 | 用作无 GPU 环境降级和静态 SVG 预处理 |
| `vello_cpu` / `vello_gpu` | 0.0.8 缓存；新版 0.3 未缓存；MIT/Apache | 部分 | Sparse Strips 的 CPU SIMD / GPU 2D 光栅器，支持模糊圆角矩形、混合、裁剪 | 2026 年 Vello 主线已从 compute 转向 sparse strips；API 仍在变；版本跨度大 | **中期评估**：可替代 Lottie/复杂矢量场景的 CPU 光栅后端，不替代自身轻量路径管线 |
| `kurbo` | 0.13；MIT/Apache | 是 | 2D 曲线/仿射/描边几何 | 与核心 `Point<Pixels>` 坐标系需转换 | 可选数学补充，用于贝塞尔求交/偏移/裁剪 |
| `skia-safe` | ——；BSD-3 | 否 | 工业级 2D（渐变、滤镜、文本） | 15–25MB 二进制膨胀、跨平台编译复杂、遮挡 GPU 管线 | **不采纳**；参考其 API 设计即可 |

### 2.2 动画 / 骨骼 / Lottie

| 项目 | 版本 / 许可证 | 本地缓存 | 可提供什么 | 代价与风险 | 建议 |
|------|---------------|----------|------------|------------|------|
| `velato` | 0.12；MIT/Apache | 否 | Lottie JSON 解析 + `RenderSink` trait（可接到自有渲染器） | 文本、图片嵌入、高级形状/效果尚不支持；依赖需 vendor | **P3 重点**：先用自研子集或引入 `velato` 解析器 + 自有 `RenderSink`（输出核心路径图元），不绑定 Vello |
| `rlottie` | 0.5；MIT（C++ 绑定） | 否 | 官方 Lottie 运行时封装 | C++ 构建、跨平台交叉编译 | 不优先；作为 `velato` 覆盖不足时的对照 |
| `rive-rs` / `rive-bevy` | 实验；C++ runtime 绑定 | 否 | Rive 状态机 + 矢量动画 | 需要 C++ `rive-runtime`、子模块与工具链；重 | 远期只做适配器评估，不进默认 feature |
| `spine2d` / `spine_runtime` | 0.6 / 0.2；MIT·Apache 或 Spine 专有许可 | 否 | 2D 骨骼动画运行时（网格蒙皮、IK、事件） | 非官方移植；**Spine 运行时有独立授权条款，必须法务确认** | 远期评估；优先自研轻量帧动画状态机（可基于 `rgpui-character`） |
| `rgpui` 自带 | `Spring`、easing、`Animation`、`with_animation` | 是 | 弹簧/缓动/全局锁相时钟 | 缺关键帧时间轴（多轨道、插值、事件） | 在 `rgpui-render::anim` 封装关键帧时间轴与 Tween，复用核心曲线与时钟 |

### 2.3 物理 / 输入 / 音频 / 地图 / ECS

| 领域 | 候选 | 版本 / 许可证 | 本地缓存 | 评估与建议 |
|------|------|---------------|----------|------------|
| 物理 | `rapier2d` | 0.36.1；Apache-2.0 | 否 | 工业级 2D 刚体/关节/射线；依赖 `parry2d`/`glam`/`nalgebra` 一批 crate。建议 `rgpui-play` 的 `physics-rapier` 可选 feature（vendor 后启用）；默认自带轻量 AABB/圆/SAT + 网格宽相，覆盖 80% 小游戏需求 |
| 输入 | `gilrs` | 0.11.2；MIT/Apache | 否 | 跨平台手柄事实标准；建议 `gamepad` feature，先做键盘/触屏 + 动作映射 |
| 音频 | `cpal` / `symphonia` / `kira` / `rodio` | cpal 0.18、symphonia 0.6 缓存；kira 0.12、rodio 0.23 未缓存 | 部分 | 建议独立 `rgpui-audio`：优先 `kira`（游戏向混音/音效池，MIT/Apache），解码用 `symphonia`（MPL-2.0，已缓存）或 `rodio`；先定义自己的 `AudioBackend` trait，避免 API 被单体库绑死 |
| 瓦片地图 | `tiled`（rs-tiled） | 0.16.1；MIT | 否 | 支持 TMX/TSX 与 JSON（TMJ/TSJ），`ResourceReader` 可嵌入资源；建议 vendor 后直接接入，或先用 `quick-xml`（已缓存）自研 TMX 子集 |
| ECS | `hecs` / `bevy_ecs` / `shipyard` | —— | 否 | **不内置完整 ECS**。`rgpui-play` 用 `slotmap`（已缓存）+ 组件表起步，保留 `ecs-hecs` 扩展口；避免把游戏架构强加给桌面 UI 应用 |
| 粒子 | `bevy_hanabi` | 0.20；MIT/Apache | 否 | 依赖 Bevy + wgpu 30 + naga_oil，不能直接用于纯 rgpui；**借鉴其 GPU 粒子设计**（表达式初始化/更新、Gradient over lifetime），自研实例化粒子 |
| 纹理压缩 | KTX2/Basis（`basis-universal` 等） | `ktx2 0.4.0` 已在 lock；`basis-universal` 否 | 部分 | KTX2 容器与 BC1–BC5/BC6H/BC7/ETC2/ASTC 2D LDR/HDR CPU 解码及 RGBA8→全部 76 个 KTX2 格式（未压缩通道/BC1–BC5/BC7/ETC2/EAC/ASTC 2D 全 14 种 LDR 块尺寸/BC6H UF16·SF16/ASTC 2D 全 14 种 HDR 块尺寸）编码已自研落地（`texture::ktx2` / `texture::bc6h` / `texture::bc7` / `texture::bc7_encode` / `texture::astc` / `texture::astc_encode` / `texture::encode`），BasisLZ/UASTC 转码仍需外部 `basis-universal` |

### 2.4 位图动图与资源格式

- **GIF / 动画 WebP**：`img()` 已解码为多帧 `RenderImage`（`gif` 0.14、`image-webp` 0.2 已缓存）。
- **APNG**：`png` 0.18 的 `ApngDecoder` 已在依赖树里，缺的是 `ImageFormat::Png` 分支接入 `into_frames()` 的接线与测试；**低成本、高收益**。
- **AVIF 序列**：默认未开启 `image` 的 avif 特性，解码慢、依赖重；不做默认支持。
- **框架序列/图集**：与 `rgpui-character::AnimationClip`、`RenderImage` 多帧模型天然兼容；由 `rgpui` CLI 打包 atlas + JSON 清单。
- **序列化/存档**：`serde`、`ron`、`postcard`、`bincode`、`serde_json`、`quick-xml` 均已缓存（注意 `bincode` 1.x MIT，`ron`/`postcard` MIT·Apache）。

## 3. 关键架构判断

### 3.1 跨后端 GPU 策略（最重要、也最容易被低估）

现状是**异构后端**：Linux/Android 用 `rgpui-wgpu`（wgpu 30/31），Windows 用 D3D11（HLSL），macOS 用 Metal（MSL；且 `with_render_device` 尚未实现），TUI 走 CPU，DOM 走浏览器。

- **已落地（本分支）**：`rgpui-render::gpu::{GpuContext, GpuTexture}`（默认 `gpu` feature）统一封装「借设备 → 离屏纹理 → 上传 RGBA8 → `surface()` 呈现」：Windows 借 `WindowsRenderDevice` 的 D3D11 设备创建同设备 `B8G8R8A8_UNORM` 纹理，走 `SharedTextureFrame::new_local_texture` 同设备 local 快路径（`examples/gpu_checkerboard` 实机截图验证）；Linux/Android 借 `WgpuRenderDevice` 创建 `Rgba8Unorm` 纹理走 `SurfaceSource::WgpuTexture`（端到端无头单测已写且 `aarch64-linux-android --tests` 交叉编译通过，未在本机运行，真机截图待补）；macOS / iOS / Web / TUI 明确返回 `None` 降级（macOS 仍缺核心 `with_render_device`）。
- **已落地（核心协同）**：核心新增 `Window::paint_atlas_sprites` / `AtlasSprite` 与 `PolychromeSprite.tint`，把共享图集的逐精灵 GPU 实例化绘制复用到 D3D11 / wgpu / Metal 三端既有管线；`rgpui-render` 的 `paint_batch` 与 `ParticleSurface::paint_instanced_all` 已切换，无需扩展库自维护第二套着色器。
- **中期（P2）**：在 `GpuContext` 之上继续扩展离屏渲染通道与 RTT 后处理；需要新的核心图元能力时按需下沉到核心并同步三端后端，不以「独立性」为由重复实现管线。
- **长期战略项**：若要让自定义 Shader 在 D3D11/Metal/wgpu 三端一致，可选两条路：
  1. 着色器以 WGSL 为唯一源码，构建期用 `naga` 交叉编译为 HLSL（SM5）与 MSL，再由各后端管线加载；
  2. 推动核心桌面后端统一到 wgpu（大工程，收益是公开 wgpu 设备/管线、减少三套着色器维护，需专门立项评估）。
- **降级原则**：任何 GPU 能力在 TUI / DOM / 无设备环境自动退回 CPU 光栅（`tiny-skia`/`vello_cpu`）或静态呈现，不 panic；遵循 `guards` 与跨后端记录要求。

### 3.2 游戏循环与生命周期

不侵入核心事件循环：`rgpui-play` 的 `GameView` 用 `with_animation` + `Animation::repeat_synced()`（必要时 `with_max_fps`）驱动节拍，内部维护固定步长累加器（默认 1/60s，上限补帧 5 次，`dt` 上限 250ms 防螺旋死亡），渲染相位做插值；失焦/不可见暂停累加器、`reduce_motion` 时降低非必要动效。状态用明确枚举而非布尔堆叠（`Running/Paused/Menu/Transition`）。

### 3.3 资源与工具链

`rgpui` CLI 的 `assets pack` 已落地（PNG 图集打包 + JSON 清单往返自检，与 `atlas-pack` 共用 `rgpui_render::sprite::pack_png_files`，CLI 只加 `atlas-cli` 工具链依赖、不带 GPU）；`play::save` 已提供带版本迁移与校验的本地存档。后续扩展 `pack` 的字体子集/音频转码/资源 pak、`preview`（本地预览 Lottie/图集/地图）与 `new --template game2d`。运行时 `asset::AssetServer` 已走 `BackgroundExecutor` 异步加载（前台线程只 `poll()`），支持内存/文件/覆盖/RGPK 四种 `ResourceReader` 与显式元数据变更热重载；`rgpui assets pak|preview` 已打通「打包 → 检视 → 预览」闭环，ZIP 归档通过 `asset::zip::ZipReader` 直接作为 `ResourceReader` 接入，对称的 `ZipWriter` 可从任意 `ResourceReader` 打包确定性标准 ZIP（支持 ZIP ↔ RGPK 双向互转、`--list` 校验与 `--extract` 安全解包）；`text::subset::subset_font` 与 `rgpui assets subset` 提供按字符集裁剪 TrueType 字体的运行时/命令行闭环（复合字形闭包、TTC face、cmap format 4/12、SFNT 校验和），输出可直接喂给 `SdfFont`；`AutoWatcher` 提供帧节拍驱动的后台自动文件监听（`BackgroundExecutor` 增量快照、非阻塞 `tick`/`poll`/`rescan`、扫描在途合并）。资源格式坚持开放：PNG/WebP、SVG、Lottie JSON、Tiled TMX/JSON、JSON 配置。

### 3.4 渲染分层

1. **静态/轻量 UI**：继续用核心元素与 `Svg`（CPU 一次光栅化 + Sprite）；不要用游戏渲染器画普通按钮。
2. **矢量特效**：`rgpui-render::svg`（当前）+ 径向/锥形/多段渐变 + 关键帧时间轴；大发光半径切 RTT Bloom。
3. **2D 场景/精灵**：自研 `SpriteBatch`（图集、实例化四边形、per-instance 变换/色 tint/UV 矩形、z 序、相机矩阵、裁剪矩形），经 `paint_batch` 提交核心 GPU 实例化管线；`SpriteSurface` 保留 CPU 光栅化 + 单次纹理上传路径；UI 叠加仍用 rgpui 元素。
4. **重度特效**：GPU 粒子、后处理链、可选自定义 Shader 槽。
5. **不做的**：完整 3D、通用游戏编辑器、多语言脚本运行时——分别留给 `rgpui-3d` 与第三方。

### 3.5 依赖与离线 CI 策略

- 已有缓存：`wgpu 31`、`naga 31`、`lyon 1.0.19`、`tiny-skia 0.12`、`resvg/usvg 0.50`、`image 0.25.10`、`gif 0.14`、`image-webp 0.2`、`png 0.18`、`criterion 0.8`、`kurbo 0.13`、`vello_cpu 0.0.8`、`cosmic-text 0.19`、`cpal 0.18`、`symphonia 0.6`、`slotmap`、`serde`、`ron`、`postcard`、`bincode`、`quick-xml` 等。
- **未缓存**：`rapier2d`、`gilrs`、`kira`、`rodio`、`velato`、`tiled`、`spine2d`、`hecs` 等。引入前必须先在目标 CI 环境验证拉取（vendor 或预置 registry 缓存），并放入非默认 feature。
- 首批新能力尽量零新依赖自研（动作映射、AABB 碰撞、TMX 子集、粒子/批渲染、时间轴），把外部库留给「自研性价比低」的模块（物理、音频解码、Lottie 解析）。

## 4. 大胆 TODO（按阶段）

### P0 — 当下（本次分支已完成 + 1–2 周内）

- [x] `rgpui-render::svg` 解析一次 + 路径几何跨帧缓存（`PathBuildCache`，布局变化才重建，动画帧只换画刷/透明度）。
- [x] `GlowQuality`（Low 4 / Medium 8 / High 12）+ `SvgGlow::with_layers(1..=16)`，透明度按层数归一化，脉冲动画不重建路径。
- [x] `criterion` 基准（依赖已缓存）：解析、`PathBuilder` 构建、缓存命中、逐帧绘制；产出基线数字并写入研究文档。
- [x] 静态 `SvgPath` 的跨元素解析/几何缓存（按 path 哈希 LRU），避免父组件重渲染时重复解析/构建。
- [x] `SvgPaint` 扩展径向/锥形渐变与 >4 停止点的分段渐变（复用核心着色器）。
- [x] APNG 接入 `img()` 多帧解码（`ApngDecoder` 已在依赖树），补测试与示例。
- [x] Windows `WindowsRenderDevice` 共享纹理导出路径验证：`cargo test -p rgpui-windows --features gpu-tests --offline` 54 项通过（含同设备 local 快路径、共享纹理导入与跨设备读回）。
- [ ] 核心平台补齐：macOS `with_render_device`（`MetalRenderDevice`）尚未实现；当前 `GpuContext::from_window` 在 macOS/iOS/TUI 明确返回 `None` 降级文案（已写入 `rgpui-render` README 平台表与模块文档）；Web 已接通 wgpu 后端并实机验证。
- [x] `rgpui-render::gpu::GpuContext` 探测与封装（借设备 + 离屏纹理 + 呈现）：`examples/gpu_checkerboard` 在 Windows D3D11 实机运行截图确认滚动棋盘格；wgpu 后端有端到端无头单测。
- [ ] Linux/Android `GpuContext` 真机运行与截图验证（当前仅有 Windows 设备；`aarch64-linux-android --lib/--tests` 交叉编译检查已通过，无头端到端单测待真机或 Linux 环境运行，并补截图）。

### P1 — 视觉特效与 2D 渲染核心（3–6 周）

- [x] **RTT 后处理管线**：`EffectChain` / `EffectSurface`（离屏 RGBA8 缓冲池、可分离盒式近似高斯模糊、Bloom、色调/对比度/饱和度、Reinhard/Filmic/ACES 色调映射、复用 Lottie 公式的 W3C 16 种混合模式叠加、3×3 反锐化掩膜、斜向扫光、色差、确定性噪点/溶解、暗角，经 `GpuContext` 上传呈现；示例 `examples/effects_showcase.rs` 实机截图确认；无 `gpu` feature 时 `EffectChain` 仍可独立用于 CPU 像素；TUI/macOS 降级，Web 已接通 wgpu 后端）。
- [ ] `SvgPath` 大半径发光自动切换 RTT（需核心提供离屏渲染目标 API，当前 `EffectChain` 仅处理调用方提供的 RGBA8 图像）。
- [x] **`SpriteBatch`**：`Atlas` / `SpriteSheet` 图集与网格切帧、`Sprite` 平移/旋转/缩放/tint/UV 翻转、`Camera2D` 正交变换、z 序与裁剪剔除、`SpriteQuad` 烘焙；**GPU 实例化已落地**：`paint_batch` 把四边形反解为核心 `AtlasSprite`（外接矩形 + 仿射矩阵 + tint/opacity + flip UV）经 `Window::paint_atlas_sprites` 由三端 `PolychromeSprite` 管线逐精灵绘制（核心同步扩展 `PolychromeSprite.tint` 与 WGSL/HLSL/MSL 着色器）；`SpriteSurface` 保留 CPU 光栅化 + 单次上传路径（示例 `examples/sprite_batch.rs`、`examples/atlas_packer.rs` 实机截图确认 `core-instanced · 49 / 24 quads`）。**`sprite::packer` 图集打包与 JSON 清单已落地（`pack_atlas` / `AtlasManifest` / `Atlas::from_manifest`）；可选 `atlas-cli` feature 的 `atlas-pack` 与核心 `rgpui assets pack` 共用 `PackCliOptions` / `pack_png_files` 打包核心，参数语义与产物逐字节一致**。
- [x] **粒子系统（CPU 确定性模拟 + GPU 实例化呈现）**：`EmitterShape`（点/圆盘/圆环/矩形/线段）、`Force`（重力/阻尼/径向/涡旋）、`WorldBounds` 反弹、`ColorRamp` 与尺寸曲线、1/120s 固定步长与确定性 RNG、统一 `ParticleInstance` 与 `ParticleSurface::paint_instanced_all` 多发射器合批实例化绘制（`ParticleSurface::new` 无需借设备；`render_all` 保留 CPU + 单次上传路径）；示例 `examples/particle_system.rs` 实机截图确认（`core-instanced · 371 particles` 动态变化）；与核心轻量 `particle_emitter` 的边界已写明。**compute 粒子迁移仍待补**。
- [x] **`anim` 时间轴模块**：关键帧轨道（位置/缩放/旋转/颜色/路径参数）、缓动曲线（复用核心 easing/Spring）、时间轴事件、Tween/序列/并行动画；驱动任意 `SvgPath`/`AnimatedSvg` 属性与普通 `IntoElement`（`TimelinePlayer` / `TimelineBind`，配合 `SvgPath::transform`；示例 `examples/anim_timeline.rs` 实机截图确认。不做 path 命令 morph，留给 P3 Lottie）。
- [x] **Shader 效果槽研究稿**：WGSL 唯一源码 + `naga 31` 交叉编译可行性已实测（`shader-lab` feature；`blur.wgsl` / `dissolve.wgsl` 在 `Capabilities::empty()` 下通过并产出 HLSL SM5.1 / MSL 2.0 / SPIR-V 1.0，59 项测试全绿），明确三端阻塞与接入路径见 [`docs/shader-effects-research.md`](shader-effects-research.md)；**三端原生着色器编译与管线接入（D3D11 DXBC、Metal MTLLibrary、wgpu WGSL 效果槽）仍待落地**。
- [x] **文本渲染增强**：`rgpui_render::text` 落地 `SdfFont` / `SdfAtlas` / `SdfText` / `TextSpan`（零新依赖，仅用已在 lock 的 `ttf-parser 0.25.1`）：统一解析 TrueType `glyf` 与 CFF 轮廓并缓存 em 命令流，4× 超采样扫描线按非零环绕求覆盖率，亚像素精确点到线段距离生成单通道 SDF 与 Y/C/M 三通道伪 MSDF（中值重建保留锐角，实测尖角三角形重建 MSE 较单通道 SDF 降低约 37%）；按基准字号 Shelf 装箱字形图集，运行时按 0.25px 量化字号与颜色缓存重建预乘 RGBA8 字形，经 `paint_spans` 一次合批走核心 `paint_atlas_sprites`，支持多行换行、字距、对齐与确定性 CPU 光栅化；示例 `examples/sdf_text` 演示呼吸缩放、循环变色与缓存命中统计。与核心 `TextSystem`（UI 正文、IME、复杂脚本整形、无障碍文本树）边界清晰；不含 HarfBuzz 整形与双向文字。
- [x] 示例：`examples/effects_showcase`（三张并排离屏画布：Bloom 光球 + 混合叠加/ACES 色调映射/色差/暗角、溶解转场 + 噪点/调色/锐化、斜向扫光按钮 + Bloom；由 `anim::Timeline` 驱动，无 GPU 设备时安全降级）。粒子烟花展示 `examples/fireworks` 已落地：固定步长主循环驱动自动表演与鼠标点击放烟花（牡丹/圆环/垂柳三样式、五套配色，失焦暂停与 P/R 控制），粒子经 `ParticleSurface` 光栅化后合成夜空背景，再由 `EffectSurface` 叠加 Bloom / ACES / 暗角；无借设备能力的平台回退核心 GPU 实例化路径，附确定性/点击寿命/暂停重开/合成单测。

### P2 — 小游戏运行时 `rgpui-play`（6–12 周）

- [x] `GameLoop`：`play::{GameLoop, GameLoopConfig, Time, LoopTick, PauseReason, BackgroundPolicy}` 固定步长 + 渲染插值、失焦/暂停、步数预算丢弃提示，配合 `rng::DeterministicRng`（粒子与游戏逻辑共用）；`set_focused` 区分 `PauseReason::{Manual, Unfocused}`（失焦自动暂停、重新聚焦只恢复自动暂停、手动暂停不被覆盖），`BackgroundPolicy::{Pause, Throttle(fps)}` 支持失焦按目标帧率合并帧时间降频并返回 `LoopTick::Throttled` 跳过渲染；`examples/tilemap_explorer` 已用 `cx.observe_window_activation` 接线并失焦清空输入；`examples/particle_system.rs` 已接入。
- [x] 轻量场景层：`play::{Scene, Node, NodeId, Transform2D, SceneStack}` 已落地（稳定 ID 节点树、层级仿射合成与逆变换、局部/世界坐标与包围盒、可见性/透明度继承、z 序遍历、场景栈）；与 `sprite::Camera2D` 配合。场景转场 `play::transition::{SceneTransition, TransitionKind, SlideDirection, TransitionPhase, TransitionFrame}` 已落地（Fade 与四向 Slide、Outgoing/Incoming 显式阶段、`switched`/`completed` 标记）；轻量组件表 `play::{ComponentTable, ComponentWorld}` 已落地（`NodeId` 键、`TypeId` 分表、`query2` 双组件交集、`remove_entity`/`retain` 清理，按 `NodeId` 升序确定性迭代）；**完整 ECS 系统调度与 `hecs` 可选扩展口仍留给外部**。
- [x] 相机控制：`play::CameraController` 已落地（死区跟随、指数位置/缩放平滑、视口边界钳制、确定性震屏与 `parallax_camera` 视差层）；`examples/tilemap_explorer` 实机串联。
- [x] 输入：`play::{ActionMap, ActionId, InputKey, ActionPhase, InputRecorder, InputReplay}` 已落地（对齐核心 `Keystroke`/`MouseButton`、手柄/虚拟按钮槽位、按动作边沿/轴、重绑定、确定性录制回放）；虚拟触屏控件 `play::touch` 已落地（`VirtualStick`/`VirtualButton`/`TouchControls`：死区重映射、多指捕获、按钮经 `InputKey::Gamepad` 注入 `ActionMap`，`knob_for`/`contains` 提供渲染几何）；`examples/tilemap_explorer` 已用 `paint_quad` 绘制摇杆/按钮 overlay 并把鼠标事件换算为触摸输入（含 `touch_controls_drive_stick_and_jump` 单测）；**手柄输入抽象已落地于 `play::gamepad`**（`GamepadButton` 语义按钮枚举稳定槽位、`GamepadAxis` 模拟轴、`GamepadSnapshot` 单设备状态、`GamepadDevice` 轮询 trait、`StubGamepad` 无设备降级、`GamepadManager` 多设备聚合/边沿同步/死区裁剪，零新依赖）；**真实手柄后端（`gilrs` 等）作为独立 feature 仍待补**。
- [x] 碰撞：`play::{Shape, Manifold, ContactManifold, ContactPoint, Collider, CollisionWorld, SpatialGrid, Ray, RayHit, contact_manifold, intersect, raycast}` 已落地（AABB/圆/OBB-SAT、矩形面接触双点流形（SAT + 参考面/入射面裁剪）、`CollisionWorld::contact_manifolds`、射线、分层掩码、均匀网格宽相，`SpatialGrid<Id = ColliderId>` 已泛化以复用给刚体动力学）；**`rapier2d` 可选 feature 仍待补**。
- [x] 刚体动力学（冲量解算）：`play::{DynamicsWorld, RigidBody, RigidBodyId, DynamicsOutcome}` 已落地（自动惯量、半隐式欧拉、宽相/多点窄相、顺序冲量迭代含法向弹性 + 库仑摩擦 + 角冲量、矩形面接触双点流形提供抗倾覆力矩、穿透位置修正按流形均分权重、世界边界钳制、层掩码与传感器、阻尼与重力缩放；`DynamicsOutcome` 回报 `contacts` 接触点数与 `manifolds` 接触对数；零新依赖、确定性可复现，单测覆盖动量守恒/非弹性/反弹/摩擦/偏心角冲量/掩码/边界/确定性/双点接触/倾斜放平/堆叠稳定；示例 `examples/dynamics_demo.rs` 串成可交互闭环）；**`rapier2d` 可选后端仍待补**。
- [x] 平台角色物理：`play::{PlatformPhysics, PlatformBody, PlatformInput, PlatformOutcome, Locomotion, SlopeDirection, MovingPlatform}` 已落地（水平/垂直分轴 AABB 解算、共面瓦片按轴最大分离、向下短射线贴地探测、确定性跳跃、世界边界钳制；`Collider::one_way` 单向平台只从上方阻挡；`Collider::slope` 单向线性斜坡按坡面高度吸附并支持上下坡连续行走；`Collider::ladder` 梯子区域配合 `Locomotion::{Normal, Climbing}` 显式状态机与 `PlatformInput::move_y` 攀爬，松开悬停、离开梯子/落地退出、跳跃起跳；`MovingPlatform` 匀速往返、越界镜像折返并 `carry` 站立角色；瓦片集 `slope`/`ladder` 属性由 `add_tile_colliders` 导出；`examples/tilemap_explorer` 已从手写解算切到该模块）。
- [x] 瓦片地图：`play::tilemap` 支持 Tiled 正交、等距、交错与六边形 TMJ/TSJ 与 TMX/TSX（`from_json*` / `from_tmx*`，`quick-xml` 仅用于 XML 解析，`flate2` 用于 zlib/gzip 解压、`zstd` 用于 zstd 解压；瓦片数据支持 CSV / `<tile gid>` / base64（无压缩、zlib、gzip、zstd，TMJ 字符串图层/分块与 TMX `<data>`/`<chunk>`），缺失 `columns`/`tilecount` 自动推导），覆盖瓦片层、对象层、自定义属性、GID 翻转标志、动画瓦片、图集切帧网格、视口剔除与分块裁剪（按图层只烘焙可见行列）、无限地图 chunks（`TileChunk`、`TileLayerData::{tile_at, set_tile_at, grid_bounds}`，支持负坐标分块、视口剔除与碰撞导出、`world_bounds` 合并）、等距地图（`TileOrientation::Isometric`、`TileMap::{tile_to_world, world_to_tile}` 菱形坐标换算与拾取、按菱形外接 AABB 精确剔除、碰撞按菱形外接 AABB 近似导出）、对象层与 `collision` 属性瓦片导出到 `CollisionWorld`；图像层（`Layer::Image` / `ImageLayer::{world_bounds, visible_image_sprites}`，TMJ `imagelayer` 与 TMX `<imagelayer><image>` 统一解析、视口剔除并输出精灵）；示例 `examples/tilemap_explorer` 实机确认。交错与六边形地图（`TileOrientation::{Staggered, Hexagonal}`、`StaggerAxis::{X, Y}`、`StaggerIndex::{Odd, Even}`、`hex_side_length`，按 Tiled 几何求瓦片位置与精确外接矩形、最近中心拾取、视口剔除与碰撞导出）；地形集（Wang sets：`WangId`/`WangColor`/`WangTile`/`WangSet`/`Tileset::wang_set`，TMJ `wangsets` 与 TMX/TSX `<wangsets>` 统一解析，支持按 8 方向地形索引查瓦片与颜色）；图层组（`Layer::Group` / `GroupLayer`，TMJ `group` 与 TMX `<group>` 统一递归解析、最大嵌套 32 层，渲染/视口剔除/碰撞导出沿组递归合成偏移、不透明度、可见性、着色 `tintcolor` 与 z 基址，`tile_layer` / `object_layer` 按名称递归查找子图层）；图像集合 tileset（`TileImage` / `TileDef::image` / `Tileset::{is_image_collection, tile_image}` / `TileMap::gid_image`，TMJ `tiles[].image` 与 TMX `<tile><image>` 统一解析，瓦片对象碰撞按独立图片尺寸导出）。
- [x] 精灵与动画：`sprite::{AnimationMachine, AnimationController, AnimationFrame, AnimationState, AnimationEvent, Transition, ControllerEffect, NineSlice}` 已落地（固定步长确定性的帧序列播放、事件与自动转移、`Once`/`Repeat`/`PingPong`、倍速/暂停/恢复、`SpriteSheet` 与命名区域两种精灵生成、3×3 九宫格拉伸）；`examples/sprite_animation.rs` 已串成可交互闭环。九宫格边缘抗锯齿已落地于 `NineSlice::rasterize`（CPU/离屏整块连续切片映射 + 预乘双线性采样 + 目标外沿像素覆盖面积抗锯齿，避免 9 块独立采样接缝与重影）；**与 `rgpui-character` 的整合已落地**：`AnimationClip.frames` 升级为 `Vec<FrameSprite>`（含图集区域 `[u32;4]`、水平翻转、颜色乘算 `[u8;4]`），`RenderCommand::DrawSprite` 输出字段布局与 `sprite::Sprite` 一一对应，宿主应用可直接翻译喂给 `paint_batch`，`rgpui-character` 保持零 GPU 依赖；骨骼动画仍待补。
- [x] **音频 `rgpui-audio`**（已迁移至独立仓库 `rgpui-media`，主仓不引入音频栈）：`crates/rgpui-audio` 骨架已落地（零外部依赖的纯逻辑调度核心：`AudioBackend` trait + `SilentBackend` 无设备降级、`MixBus`/`Mixer` 命名总线与音量平方曲线、`SfxPool` 并发池、`BgmPlayer` 状态机、`Spatial2D` equal-power 声像，25 项单测 + 文档测试）；真实输出后端（cpal + `ruzora-audio` 输出栈）与示例在该仓库内继续推进，设计见 `rgpui-media/docs/audio-design.md`。
- [x] 存档：`play::save::{SaveManager, SaveBackend, MemoryBackend, FileBackend, Migration, SaveFormat}` 落地（魔数 + FNV-1a 校验和、逐级版本迁移、临时文件 + `sync_all` + `rename` 原子写入、槽名路径逃逸防护；`SaveFormat::{Json, Ron, Postcard}` 三种编码，`with_format` 设置写入格式、读取按字节前缀自动识别，postcard 经显式值树编码，迁移对三种编码一致生效）；`ResourceReader` 集成待核心资源系统提供后接入。
- [x] 帧遥测与回放调试器：`play::telemetry::{Telemetry, FrameStats}` 落地（FPS、平滑帧时间、P95、模拟耗时、draw call/精灵计数；确定性输入、无系统时钟）；`play::debug::{DebugHud, HudConfig, HudMetric, ReplayDebugger, ReplayState, ReplayStep}` 落地（帧时间/模拟耗时历史与 Unicode 迷你曲线、多行 HUD 文本、录制/回放/逐帧步进/倍速/循环/精确跳帧重建与状态校验和对比；`examples/dynamics_demo` 已接入并附逐 bit 复现单测）。
- [x] 示例：`examples/breakout`（弹球）已落地：把 `GameLoop` + `Scene` + `ActionMap` + `CollisionWorld` + `paint_batch` 串成完整可玩闭环，Windows 实机截图确认挡板/45 块砖/球与光晕渲染及碰撞击碎（分数 120、剩余 33 块砖、39 quads），附 3 项确定性/暂停/重开单测；`examples/dynamics_demo`（刚体双点接触流形、堆叠、倾斜落平与圆盘滚动）已落地，附 3 项确定性/双点接触/暂停重开单测；`rgpui new --template game2d` 脚手架已落地；`examples/lottie_player` 演示 Lottie 子集管线 Phase 1/2/3（渐变旋转星、修剪路径圆环、空间切线轨道圆点、预合成、重复器、圆角、文本与遮罩，含解析/确定性/几何有界性单测）；`examples/lottie_raster` 演示内嵌 PNG 图片层、动态虚线、滤色混合、模糊/投影与矢量遮罩光栅合成（`lottie-raster` feature）。属性表达式子集已落地于 `lottie::expr`（`LottieEvalContext`、`LottieProperty::{sample_with_context, expression}`：算术/幂/比较/逻辑/三元/数组下标/`var`、`Math.*`、`clamp`/`linear`/`ease`/角度换算/`valueAtTime`/`loopOut`/确定性 `wiggle`，以及路径表达式 `createPath(vertices, inTangents?, outTangents?, isClosed?)`、二维点数组字面量与下标/`length`、基准路径只读成员 `value.vertices`/`inTangents`/`outTangents`/`isClosed`，按合成帧率/尺寸与预合成内层上下文求值，带解析与求值上限并在失败时回退关键帧）；分离维度位置 `{s: true, x, y}` 的 x/y 独立属性（各自动画/表达式）经 `LottieTransform::sample_position` 按帧合成；文本层 `t.d` 的 `x` 表达式按帧生成源文本。

### P3 — 长期与平台级能力（3–6 个月）

- [x] **Lottie 管线 Phase 1/2/3**：`rgpui_render::lottie::{LottieComposition, LottieProperty, LottieFrame, LottieShape, LottieBezierPath, LottiePlayer, LottieView}` 默认零新依赖落地（形状层/纯色层/空层与父子变换、贝塞尔路径与椭圆/矩形/星形、纯色与线性/径向渐变描边填充、按弧长 de Casteljau 精确修剪路径、三次贝塞尔缓动/hold/空间切线/路径形变、核心 `paint_path` 与 `SvgPath` 输出、确定性播放器与 `examples/lottie_player`）；Phase 2 补齐预合成层（`assets`/`ty=0`/`sr` 时间映射与递归保护）、图片层（`ty=2` + 内嵌 PNG 头解析与 `LottieImageResolver`）、文本层（`ty=5` 源文本关键帧 + 核心文本系统排版）、重复器（`rp`）、折线圆角（`rd`）、图层遮罩（`masksProperties` 解析与求值）；Phase 3 补齐描边虚线与动态偏移（`d` 数组按弧长切分保留三次曲线）、16 种 W3C 混合模式（`bm`）、图层效果（`ef`：高斯模糊 / 投影 / 填充，纯 CPU `fx` 模块）、顶点数不一致路径的中点确定性切帧回退；可选 `lottie-raster` feature 以 `tiny-skia`（已在 lock）按图层离屏绘制并合成遮罩/效果/混合模式并解码内嵌图片（`examples/lottie_raster`）；路径表达式（`createPath`、`value.vertices`/`inTangents`/`outTangents`/`isClosed` 只读成员）、分离维度位置表达式与文本层源文本 `t.d` 表达式已落地；**`velato` 解析器评估仍待补**。
- [ ] **骨骼动画适配器**：Spine（许可审查后，非默认 feature）/ Rive（仅接口评估）；保持与 `rgpui-render::anim` 共用时间轴。
- [ ] **GPU 计算能力**：compute 粒子、GPU 碰撞宽相、纹理图集烘焙；移动端带宽与省电策略。
- [ ] **统一 Shader 能力**（视战略决策）：WGSL→HLSL/MSL 交叉编译落地，或推动桌面后端统一 wgpu。
- [x] **资产与工具链（预览器 / 热重载 / RGPK 归档）**：`rgpui_render::asset` 落地 `ResourceReader`（`MemoryReader` / `FileReader` 路径逃逸防护与前缀限定 / `OverlayReader` 覆盖与回落 / `PakReader` RGPK 归档）、`AssetServer`（`BackgroundExecutor` 异步加载、共享完成槽、版本化缓存与 `AssetEvent`、前台非阻塞 `poll`）、`AssetWatcher`（显式元数据快照 `Added`/`Modified`/`Removed` 检测与 `apply_changes` 自动重载）、`AssetKind`/`AssetValue`/`AssetSummary`（Lottie / 图集清单 / Tiled TMJ·TMX / SDF 字体统一解析与 HUD 摘要）与 `PakWriter`/`PakReader`（确定性 RGPK 打包、键名/数据/整包 FNV-1a 校验、逐项范围验证），默认零新依赖、无系统时钟；示例 `examples/asset_preview` 演示四类资源预览与磁盘热重载，`rgpui assets pak|preview` 提供打包、检视与摘要 CLI，并支持标准 ZIP（`asset::zip` 零新依赖实现 Store/Deflate/Zip64/CRC-32/解压上限与确定性 `ZipWriter`，与 RGPK 一样可接入 `OverlayReader` 与 `AssetServer`，CLI 可直接预览、解包或双向互转）；`text::subset::subset_font` 与 `rgpui assets subset` 落地 TrueType 字体子集（按字符集闭包复合字形并重建 gid/cmap/hmtx/glyf/loca/校验和，示例 `examples/font_subset` 串联 SDF 图集）；`asset::auto_watch::AutoWatcher` 落地帧节拍驱动的后台自动文件监听（`BackgroundExecutor` 元数据快照、显式 `AutoWatchPhase::{Idle, Scanning}` 状态机、非阻塞 `tick`/`poll`/`rescan`/`apply_to`，`examples/asset_preview` 按 A 开关、按 R 立即扫描）。**BC7/BPTC 全 8 模式 CPU 解码已落地于 `texture::bc7`（vkFormat 145/146）、BC6H/BPTC HDR 全 14 模式 CPU 解码已落地于 `texture::bc6h`（vkFormat 143/144，UF16/SF16 钳制到 RGBA8）、ASTC 2D LDR/HDR 全 14 种块尺寸 CPU 解码已落地于 `texture::astc`（vkFormat 157–184 与 1000066000–1000066013，与 ARM 官方 LDR/HDR 参考逐像素一致）；确定性 `Ktx2Writer` 与 RGBA8 → 全部 LDR 格式（R8/R8G8/RGB8/BGR8/RGBA8/BGRA8、BC1–BC5/BC7、ETC2/EAC、ASTC 2D 全 14 种块尺寸与 1–4 分区（格式 12 / 格式 6，与 ARM 官方 LDR 参考逐像素校验）及 BC6H UF16/SF16、ASTC 2D HDR SFLOAT 全 14 种块尺寸（HDR profile 下 HDR 格式 14 / 线性 LDR 格式 12 双端点域择优，误差较高时再尝试 2 分区格式 6 RGB Scale，与 ARM 官方 HDR 参考逐像素校验）CPU 编码、盒式 mip 链与 ZLIB/Zstandard 超压缩写入已落地于 `texture::encode`，ASTC LDR/HDR 编码器均完成查表量化、按块尺寸缓存的候选计划/反采样系数/分区种子归属表、增量权重网格下降与无分配定长缓冲优化（HDR 另有 64K LNS/UNORM 端点查表与位域内联重建），`rgpui assets ktx2` 打通 PNG ↔ KTX2 编码/转码/检视/解出闭环；BasisLZ/UASTC 转码与 GPU 时间 HUD 仍待补**（CPU 侧 FPS/帧时间/draw call HUD 与确定性回放调试器已落地于 `play::debug`）。
- [ ] **平台覆盖**：Web（WASM/WebGPU 降级链）—— `rgpui-render` 在 `wasm32-unknown-unknown` 编译通过（zstd 按平台拆分，wasm 走纯 Rust `ruzstd`）；GPU 呈现后端已接通并**在浏览器实机验证**：`rgpui-web` 实现 `with_render_device` 借出 `WgpuRenderDevice`、`rgpui-render` 的 wgpu 后端与 `rgpui-wgpu` 的 `WgpuTexture` 采样分支覆盖 wasm、核心 `WgpuTextureFrame` 句柄在 wasm 上放宽为 `Arc<dyn Any>`；独立 Web 宿主子 crate `examples/web_render`（`trunk serve --release`，debug wasm 约 340MB 浏览器无法加载；支持 `?mode=gpu|rtt|sprite`）在 Chrome WebGPU 实机确认三种模式且无 console error：`GpuContext::from_window → create_texture → upload_rgba → GpuTexture::paint` 呈现滚动棋盘格；`EffectSurface` RTT 后处理链（Bloom / Screen 混合 / ACES / 色差 / 暗角）呈现；`SpriteBatch → paint_batch` 呈现 47–49 个旋转动画精灵。实机暴露并修复：① Chrome/Tint uniformity 校验——`fs_quad` 的 `dpdx`/`dpdy` 提到所有提前返回之前，`fs_surface_rgba` 先 `textureSample` 再裁剪早退；`rgpui-wgpu` 未捕获错误只保留首条根因，避免被派生 `Invalid CommandBuffer` 覆盖；② `PolychromeSprite` GPU 布局——Rust `tint` 原在偏移 120 而三端着色器按 16 字节对齐要求 128，补 `tint_padding: [u32; 2]` 后总长 144 并加布局回归测试；③ `paint_batch` 旋转精灵在非零 `bounds.origin` 下被额外平移 `(I - R) * origin`，平移改为抵消绝对坐标并加非零原点回归测试；④ wasm 首帧视口 0×0 时画布早退不报错、画布常驻只附加错误提示。**examples 受 dev-deps（`proptest` → `wait-timeout` 不支持 wasm）阻塞无法直接 wasm 编译，Web 验证走 `examples/web_render` 与 `examples/rgpui_story`（已部署 GitHub Pages `/rgpui/story/`，新增 RTT 后处理 / GPU 精灵批 / 粒子 / Lottie 四个故事，关闭纯 DOM 后端统一走 canvas 渲染；`LottiePlayer::advance_realtime` 修复上层视图每帧重建元素时动画停在首帧，计时改用 `web-time` 兼容 wasm）**。Android/iOS 触控与安全区、手柄与震动。
- [ ] **生态与文档**：`rgpui-render` / `rgpui-play` 独立版本节奏、API 参考、迁移指南、第三方增强库清单（延续 [`extension-crates-guide.md`](extension-crates-guide.md)）。

## 5. 验收指标（KPI）

- **帧预算**：1080p、1000 个动画精灵（同图集）或 10,000 粒子，CPU 场景准备 < 4ms、稳定 60fps（Linux/Android wgpu 后端为基线；Windows 另行记录）。
- **SVG 特效**：单个 `AnimatedSvg`（8 层发光）动画帧零解析、零 `PathBuilder` 重建；`GlowQuality::Low` 相比 `High` GPU 绘制层数减半/三分之二。
- **二进制与依赖**：`rgpui` 核心不新增任何依赖；`rgpui-render` 默认 feature 不引入解码器/游戏运行时；新增依赖必须记录体积与许可证。
- **可访问性与降级**：所有动画遵循 `reduce_motion`；TUI/DOM/无 GPU 设备可降级或静态呈现，不 panic；跨后端支持矩阵写入 README。
- **工程门禁**：`cargo fmt --check`、`cargo clippy --workspace --all-targets --offline -- -D warnings`、`guards` 测试、关键路径单测与示例截图回归；CPU 侧基准回归入口为 `cargo bench -p rgpui-render --bench render --offline`（基线数字见 [`rendering-effects-research.md`](rendering-effects-research.md) §5.5）。

## 6. 待拍板的问题

1. 是否接受为 `rapier2d` / `gilrs` / `kira` / `tiled` / `velato` 建立仓库内 `vendor/`（或 CI 依赖缓存）？这决定小游戏能力是「可选 feature 真接入」还是「先自研薄实现」。
2. 小游戏运行时做成独立 `rgpui-play` crate，还是先作为 `rgpui-render::play` 模块孵化再拆出？（建议独立 crate，避免依赖与版本耦合。）
3. Shader 长期路线：接受「WGSL + naga 交叉编译」，还是评估把 Windows/macOS 桌面渲染统一到 wgpu？（后者是平台级重构，需要单独立项。）
4. Lottie 先做自研子集，还是直接 vendor `velato`（覆盖更全，但需适配其 `RenderSink` 与缺失特性）？

## 7. 相关文件

- [`docs/rendering-effects-research.md`](rendering-effects-research.md)：SVG 链路对比、特效/动图技术评估与性能模型。
- [`docs/extension-crates-guide.md`](extension-crates-guide.md)：增强库编写边界与最小骨架。
- [`crates/rgpui-render/README.md`](../crates/rgpui-render/README.md)：当前能力、示例与 API 一览。
- [`crates/rgpui/src/window.rs`](../crates/rgpui/src/window.rs)：`paint_*`、`with_render_device`、`paint_surface`。
- [`crates/rgpui/src/elements/surface/mod.rs`](../crates/rgpui/src/elements/surface/mod.rs)：外部表面与 `SurfaceProducer`/`PlaybackClock`。
- [`crates/rgpui-wgpu/src/surface_producer.rs`](../crates/rgpui-wgpu/src/surface_producer.rs)：借设备生成 wgpu 纹理帧的参考实现。
- [`crates/rgpui-character/src/`](../crates/rgpui-character/src/)：角色/精灵动画雏形。
