//! # rgpui-render
//!
//! rgpui 生态的**独立高级渲染扩展库**：在 `rgpui` 的界面、布局与事件之上，提供基于 GPU
//! 路径/着色器的高级视觉表现能力（矢量图形、SVG 特效、动画、视觉效果与未来的实时渲染）。
//!
//! 依赖方向只有 `应用 → rgpui-render → rgpui`：与核心协同，通用 GPU 实例化能力
//! （`Window::paint_atlas_sprites` / `AtlasSprite` / `PolychromeSprite.tint`）已下沉到
//! 核心，本 crate 复用三端既有 `PolychromeSprite` 管线，不为独立性重复维护第二套着色器；
//! 其他团队也可按同样方式平行编写增强库（见仓库 `docs/extension-crates-guide.md`）。
//!
//! 当前已落地：**矢量 SVG 特效层** [`svg`]（渐变填充/描边、轮廓发光、流光扫光与呼吸脉冲，
//! 全部走 rgpui 的 GPU 路径图元，任意分辨率保持锐利，不依赖 CPU 逐帧光栅化；动画路径只解析
//! 一次并按布局缓存几何轮廓，发光层数可按 [`GlowQuality`] 档位调节）、**关键帧时间轴**
//! [`anim`]（复用核心缓动与 Spring，提供轨道、事件、序列/并行与元素绑定）、**窗口 GPU 上下文**
//! [`gpu`]（借设备、离屏纹理与 `surface()` 呈现）、**RTT 后处理链** [`effects`]
//! （模糊、Bloom、色差、调色、噪点与溶解，经离屏纹理呈现）、**2D 精灵批渲染** [`sprite`]
//! （图集、精灵表、正交相机、z 排序与裁剪、图集打包与 JSON 清单、帧动画状态机与九宫格）、**2D 粒子系统** [`particle`]
//! （确定性固定步长模拟、力场/边界碰撞、生命周期渐变与统一实例数据）、**Lottie 子集管线**
//! [`lottie`]（自研 JSON 解析、关键帧缓动与空间切线、渐变/修剪路径/重复器/圆角、
//! 预合成/图片/文本层、矢量遮罩、核心 `paint_path` 与 `SvgPath` 输出、确定性播放器）、
//! **SDF / 伪 MSDF 字形图集** [`text`]（ttf-parser 轮廓解析、扫描线覆盖与精确距离场、
//! 任意字号/颜色重建并合批为精灵）、**资源加载与热重载** [`asset`]
//! （内存/文件/覆盖读取器、后台异步加载、版本化缓存、显式变更检测与四类资源预览摘要）
//! 与 **小游戏运行时基础** [`play`] / [`rng`]
//! （固定步长主循环、层级场景树、输入动作映射、AABB/圆/OBB 碰撞与确定性随机）。
//! 生态调查、长期 TODO 与后续模块见仓库 `docs/rgpui-render-roadmap.md`；
//! SVG 之外的技术路线评估见 `docs/rendering-effects-research.md`。

/// 关键帧动画时间轴：可组合轨道、事件与元素绑定。
pub mod anim;
/// 资源加载与热重载：统一读取器、后台异步加载、版本化缓存与预览解析。
pub mod asset;
/// 离屏 RTT 后处理链：模糊、Bloom、色差、调色、噪点与溶解。
pub mod effects;
/// 窗口 GPU 上下文：借设备、离屏纹理与 `surface()` 呈现（feature `gpu`，默认开启）。
#[cfg(feature = "gpu")]
pub mod gpu;
/// Lottie JSON 子集管线：解析、关键帧求值、核心路径绘制与 `SvgPath` 输出。
pub mod lottie;
/// 2D 粒子系统：确定性固定步长模拟、力场、生命周期渐变与统一实例数据。
pub mod particle;
/// 小游戏运行时基础：固定步长主循环、场景树、输入映射与 2D 碰撞。
pub mod play;
/// 确定性伪随机数发生器：粒子模拟与游戏逻辑共用。
pub mod rng;
/// WGSL 效果槽可行性验证：经 `naga` 交叉编译到 HLSL / MSL / SPIR-V（feature `shader-lab`）。
#[cfg(feature = "shader-lab")]
pub mod shader;
/// 2D 精灵批渲染：图集、精灵表、正交相机、四边形批处理与光栅化。
pub mod sprite;
/// 游戏内 SDF / 伪 MSDF 字形图集与任意缩放文本渲染。
pub mod text;
/// KTX2 压缩纹理容器解析与 CPU 解码。
pub mod texture;

pub mod svg;

pub use asset::{
    AssetChange, AssetChecksum, AssetEntry, AssetError, AssetEvent, AssetKey, AssetKind,
    AssetLoadOutcome, AssetServer, AssetState, AssetSummary, AssetTicket, AssetValue, AssetVersion,
    AssetWatcher, AutoWatchConfig, AutoWatchPhase, AutoWatcher, DEFAULT_MAX_UNCOMPRESSED,
    FileReader, MemoryReader, OverlayReader, ResourceMeta, ResourceReader, ZipError, ZipReader,
    crc32_ieee, parse_asset, preview_entry,
};
#[cfg(feature = "gpu")]
pub use effects::EffectSurface;
pub use effects::{BlurQuality, Effect, EffectChain, EffectError};
#[cfg(feature = "gpu")]
pub use gpu::{GpuContext, GpuTexture};
#[cfg(feature = "lottie-raster")]
pub use lottie::decode_lottie_image;
pub use lottie::{
    BezierEase, CubicSegment, LottieAffine, LottieAsset, LottieBezierPath, LottieBlendMode,
    LottieComposition, LottieDash, LottieEffect, LottieEffectDraw, LottieError, LottieEvalContext,
    LottieFont, LottieFrame, LottieGradient, LottieGradientStop, LottieImageDraw,
    LottieImageResolver, LottieKeyframe, LottieLayer, LottieLayerFrame, LottieLayerKind,
    LottieMask, LottieMaskDraw, LottieMaskMode, LottiePathData, LottiePlayer, LottieProperty,
    LottieShape, LottieShapeItem, LottieStrokeStyle, LottieSubpath, LottieTextDocument,
    LottieTextDraw, LottieTransform, LottieValue, LottieView, apply_effects, blend_straight,
    box_blur_rgba, composite_premultiplied, cubic_bezier_ease, decode_embedded_base64,
    drop_shadow_rgba, fill_rgba, premultiply, unpremultiply,
};
#[cfg(feature = "gpu")]
pub use particle::ParticleSurface;
pub use particle::{
    ColorRamp, EmitterShape, Force, Particle, ParticleConfig, ParticleError, ParticleInstance,
    ParticleSystem, WorldBounds,
};
pub use play::{
    ActionError, ActionId, ActionMap, ActionPhase, BackgroundPolicy, CameraController, Collider,
    ColliderId, CollisionWorld, ComponentTable, ComponentWorld, ContactManifold, ContactPoint,
    DebugHud, DynamicsOutcome, DynamicsWorld, FileBackend, FrameStats, GID_FLAGS, GID_FLIP_D,
    GID_FLIP_H, GID_FLIP_V, GameLoop, GameLoopConfig, GameLoopError, GamepadAxis, GamepadButton,
    GamepadDevice, GamepadManager, GamepadSnapshot, GidInfo, GroupLayer, HudConfig, HudMetric,
    ImageLayer, InputEvent, InputKey, InputKind, InputRecorder, InputReplay, Layer, Locomotion,
    LoopTick, Manifold, MapObject, MemoryBackend, Migration, MovingPlatform, Node, NodeId,
    ObjectLayer, ObjectShape, PauseReason, PlatformBody, PlatformInput, PlatformOutcome,
    PlatformPhysics, Ray, RayHit, ReplayDebugger, ReplayState, ReplayStep, RigidBody, RigidBodyId,
    SAVE_EXTENSION, SAVE_MAGIC, SaveBackend, SaveError, SaveFormat, SaveManager, Scene, SceneError,
    SceneStack, SceneTransition, Shape, SlideDirection, SlopeDirection, SpatialGrid, StaggerAxis,
    StaggerIndex, StubGamepad, Telemetry, TelemetryConfig, TileAnimationFrame, TileChunk, TileDef,
    TileImage, TileLayerData, TileMap, TileMapError, TileOrientation, TileProperty, Tileset, Time,
    TouchControls, TouchOutcome, Transform2D, TransitionFrame, TransitionKind, TransitionPhase,
    VirtualButton, VirtualStick, WangColor, WangId, WangSet, WangTile, checksum, contact_manifold,
    intersect, raycast, validate_slot,
};
pub use rng::DeterministicRng;
#[cfg(feature = "gpu")]
pub use sprite::SpriteSurface;
pub use sprite::{
    AnimError, AnimationController, AnimationEvent, AnimationFrame, AnimationId, AnimationMachine,
    AnimationState, Atlas, AtlasRegion, Camera2D, ClipRect, ControllerEffect, ControllerState,
    LoopMode, NineSlice, OrthoTransform, Sprite, SpriteBatch, SpriteError, SpriteQuad, SpriteSheet,
    Transition, TransitionTrigger, TriggerId, paint_batch,
};
pub use svg::{
    AnimatedSvg, ConicGradientSpec, GlowQuality, LinearGradientSpec, RadialGradientSpec, SvgGlow,
    SvgPaint, SvgPath, SvgTransform,
};
pub use text::{
    DEFAULT_SPREAD, FontMetrics, FontSubsetOptions, GlyphOutline, OutlineCmd, PlacedGlyph,
    SdfAtlas, SdfFont, SdfGlyph, SdfText, SubsetError, SubsetReport, TextAlign, TextError,
    TextLayout, TextSpan, layout_text, subset_font, tint_to_hsla,
};
pub use texture::{
    KTX2_DEFAULT_MAX_DIMENSION, KTX2_DEFAULT_MAX_UNCOMPRESSED, Ktx2EncodeFormat, Ktx2EncodeOptions,
    Ktx2Error, Ktx2Format, Ktx2Image, Ktx2Info, Ktx2MipLevels, Ktx2Options, Ktx2Reader,
    Ktx2Supercompression, Ktx2Writer, encode_rgba8,
};
