//! # rgpui-render
//!
//! rgpui 生态的**独立高级渲染扩展库**：在 `rgpui` 的界面、布局与事件之上，提供基于 GPU
//! 路径/着色器的高级视觉表现能力（矢量图形、SVG 特效、动画、视觉效果与未来的实时渲染）。
//!
//! 依赖方向只有 `应用 → rgpui-render → rgpui`：本 crate 只使用 `rgpui` 公开的图元与扩展点，
//! 不向核心添加任何组件或 API，因此不会增加 `rgpui` 的复杂度；其他团队也可以按同样的
//! 方式平行编写更多增强库（见仓库 `docs/extension-crates-guide.md`）。
//!
//! 当前已落地：**矢量 SVG 特效层** [`svg`]（渐变填充/描边、轮廓发光、流光扫光与呼吸脉冲，
//! 全部走 rgpui 的 GPU 路径图元，任意分辨率保持锐利，不依赖 CPU 逐帧光栅化；动画路径只解析
//! 一次并按布局缓存几何轮廓，发光层数可按 [`GlowQuality`] 档位调节）、**关键帧时间轴**
//! [`anim`]（复用核心缓动与 Spring，提供轨道、事件、序列/并行与元素绑定）、**窗口 GPU 上下文**
//! [`gpu`]（借设备、离屏纹理与 `surface()` 呈现）、**RTT 后处理链** [`effects`]
//! （模糊、Bloom、色差、调色、噪点与溶解，经离屏纹理呈现）、**2D 精灵批渲染** [`sprite`]
//! （图集、精灵表、正交相机、z 排序与裁剪）与 **2D 粒子系统** [`particle`]
//! （确定性固定步长模拟、力场/边界碰撞、生命周期渐变与统一实例数据）。
//! 生态调查、长期 TODO 与后续模块见仓库 `docs/rgpui-render-roadmap.md`；
//! SVG 之外的技术路线评估见 `docs/rendering-effects-research.md`。

/// 关键帧动画时间轴：可组合轨道、事件与元素绑定。
pub mod anim;
/// 离屏 RTT 后处理链：模糊、Bloom、色差、调色、噪点与溶解。
pub mod effects;
/// 窗口 GPU 上下文：借设备、离屏纹理与 `surface()` 呈现（feature `gpu`，默认开启）。
#[cfg(feature = "gpu")]
pub mod gpu;
/// 2D 粒子系统：确定性固定步长模拟、力场、生命周期渐变与统一实例数据。
pub mod particle;
/// WGSL 效果槽可行性验证：经 `naga` 交叉编译到 HLSL / MSL / SPIR-V（feature `shader-lab`）。
#[cfg(feature = "shader-lab")]
pub mod shader;
/// 2D 精灵批渲染：图集、精灵表、正交相机、四边形批处理与光栅化。
pub mod sprite;

pub mod svg;

#[cfg(feature = "gpu")]
pub use effects::EffectSurface;
pub use effects::{BlurQuality, Effect, EffectChain, EffectError};
#[cfg(feature = "gpu")]
pub use gpu::{GpuContext, GpuTexture};
#[cfg(feature = "gpu")]
pub use particle::ParticleSurface;
pub use particle::{
    ColorRamp, EmitterShape, Force, Particle, ParticleConfig, ParticleError, ParticleInstance,
    ParticleSystem, WorldBounds,
};
#[cfg(feature = "gpu")]
pub use sprite::SpriteSurface;
pub use sprite::{
    Atlas, AtlasRegion, Camera2D, ClipRect, OrthoTransform, Sprite, SpriteBatch, SpriteError,
    SpriteQuad, SpriteSheet, paint_batch,
};
pub use svg::{
    AnimatedSvg, ConicGradientSpec, GlowQuality, LinearGradientSpec, RadialGradientSpec, SvgGlow,
    SvgPaint, SvgPath, SvgTransform,
};
