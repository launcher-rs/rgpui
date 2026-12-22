# 编写 rgpui 增强扩展库指南

> 面向希望在 `rgpui` 之上扩展视觉/交互能力、又不想修改或膨胀核心的开发者。参考实现：[`rgpui-render`](https://github.com/launcher-rs/rgpui-render)（已拆分为独立 Git 仓库，不再位于主仓 `crates/` 下）。

## 1. 分层原则

- `rgpui` 是地基：元素树、布局、事件、主题、窗口、平台后端，以及 GPU 路径/精灵/动画时钟等基础图元。核心保持精简稳定，**不感知任何增强库**。
- `rgpui-render`、`rgpui-3d`、`rgpui-markdown`、`rgpui-term` 等是独立 crate：各自版本节奏、各自 feature，通过依赖 `rgpui` 的公开 API 工作。
- 应用只引入需要的增强库；不用的库不会进入依赖树，核心也不为任何增强库付出编译或 API 稳定性成本。

依赖方向唯一：

```text
应用 / 产品
   ├── rgpui          （界面、布局、事件、主题；核心不含特效 API）
   ├── rgpui-render   （矢量特效、动画…）
   ├── rgpui-3d       （三维场景…）
   └── rgpui-xxx      （你的增强库）
```

核心永远不 `use rgpui_render`，也不为某个增强库增加专用入口；需要新能力时，优先评估能否用公开图元在扩展库里完成。只有「多个增强库都无法绕开、且对所有使用者都稳定泛用」的能力才考虑进核心，并在 PR 中说明理由。

## 2. 可用的扩展点

| 目标 | 公开接口 | 说明 |
|------|----------|------|
| 组合已有元素 | `#[derive(IntoElement)]` + `RenderOnce` + `Styled` | 包装布局元素、透传样式；`Render` 适合有状态的 entity |
| 自定义绘制 | `rgpui::canvas(prepaint, paint)` | `prepaint` 准备数据，`paint` 里拿到 `Bounds<Pixels>` 与 `&mut Window` 绘制 |
| 路径/矢量 | `PathBuilder`、`PathStyle`、`FillOptions`、`StrokeOptions`、`Window::paint_path(path, impl Into<Background>)` | GPU 路径管线，支持填充、描边、渐变与贝塞尔曲线 |
| 颜色与渐变 | `Hsla`、`Rgba`、`Background`、`linear_gradient`、`multi_stop_linear_gradient`、`radial_gradient`、`conic_gradient` | `paint_path` 直接接受 `Background` |
| 动画 | `AnimationExt::with_animation(id, Animation::new(d), \|el, delta\| ...)`、`Animation::repeat_synced()`、`with_max_fps` | 与全局合成时钟锁相；必须尊重 `App::reduce_motion()` |
| 主题 | `ActiveTheme`（`cx.theme()`、`cx.theme().tokens`） | 颜色/圆角/字体跟随主题，不硬编码主题色（品牌色除外） |
| DOM 回退（可选） | `Canvas::with_dom` + `rgpui::{DomNode, DomNodeKind, DomStyle}` | 仅在 `dom-backend` feature 下可用；`canvas` 自绘内容在纯 DOM 模式下不可见，需要输出等价 `<img>`/DOM 节点 |
| 无障碍 | `Canvas::a11y` / `a11y_label` / `on_canvas_a11y_action` | 自绘或其他可视化元素应提供语义节点；装饰图形至少标注名称 |

> 只使用公开 API。不要通过复制到核心或请求放宽 `pub(crate)` 来「绕过」边界；如果公开图元确实缺少某个通用能力，先按最小扩展点（例如一个通用 trait 或绘制接口）向核心提，而不是把整个特效塞进核心。

## 3. 最小 crate 骨架

```toml
[package]
name = "rgpui-glow"
version = "0.1.0"
edition = "2021"
license = "Apache-2.0"

[features]
default = []
dom-backend = ["rgpui/dom-backend"]

[dependencies]
rgpui = { version = "1.9", default-features = false }
```

```rust
//! rgpui-glow：示例增强库（只依赖 rgpui 公开 API）。

use rgpui::prelude::*;
use rgpui::{App, Hsla, IntoElement, RenderOnce, StyleRefinement, Styled, Window, div, px};

/// 发光色块。
#[derive(IntoElement)]
pub struct GlowChip {
    color: Hsla,
    style: StyleRefinement,
}

impl GlowChip {
    /// 创建发光色块。
    pub fn new(color: impl Into<Hsla>) -> Self {
        Self {
            color: color.into(),
            style: StyleRefinement::default(),
        }
    }
}

impl Styled for GlowChip {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for GlowChip {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let user_style = self.style;
        let mut root = div().p_4().rounded(px(18.0)).bg(self.color);
        root.style().refine(&user_style);
        root
    }
}
```

需要自绘时，在 `render` 里返回 `canvas(prepaint, paint).size_full()`，在 `paint` 回调中用 `PathBuilder` 构建路径并调用 `window.paint_path(path, background)`。完整可运行实现见 [`rgpui-render/src/svg/renderer.rs`](https://github.com/launcher-rs/rgpui-render/blob/main/src/svg/renderer.rs) 与 [`animated.rs`](https://github.com/launcher-rs/rgpui-render/blob/main/src/svg/animated.rs)，效果演示见 [`examples/svg_effects.rs`](https://github.com/launcher-rs/rgpui-render/blob/main/examples/svg_effects.rs)。

需要自定义 GPU 管线（离屏渲染、后处理、精灵批处理）时，在绘制阶段用 `Window::with_render_device` 借窗口设备（Windows `WindowsRenderDevice` / Linux·Android `WgpuRenderDevice`），在**同一设备**上创建纹理并渲染，再经 `Window::paint_surface(bounds, SurfaceSource::SharedTexture(..) / SurfaceSource::WgpuTexture(..))` 贴回窗口；已被采样或仍可能被 GPU 引用的资源用 `Window::release_surface_after_present` 登记保活。跨后端封装与降级参考 [`rgpui-render/src/gpu/mod.rs`](https://github.com/launcher-rs/rgpui-render/blob/main/src/gpu/mod.rs) 的 `GpuContext`、`examples/gpu_checkerboard.rs` 与 [`rgpui-windows/src/shared_texture_producer.rs`](../crates/rgpui-windows/src/shared_texture_producer.rs)；在其之上做逐帧后处理可参考 [`rgpui-render/src/effects/mod.rs`](https://github.com/launcher-rs/rgpui-render/blob/main/src/effects/mod.rs) 的 `EffectChain` / `EffectSurface` 与 `examples/effects_showcase.rs`（缓冲池复用、预乘 Alpha 采样、尺寸变化重建纹理）；做 2D 精灵批渲染可参考 [`rgpui-render/src/sprite/`](https://github.com/launcher-rs/rgpui-render/blob/main/src/sprite/mod.rs) 的 `SpriteBatch` / `SpriteSurface` 与 `examples/sprite_batch.rs`（图集 UV 限制在区域内防渗色、z 排序、裁剪、单次上传）；在其之上做确定性粒子模拟与多发射器合批可参考 [`rgpui-render/src/particle/`](https://github.com/launcher-rs/rgpui-render/blob/main/src/particle/mod.rs) 的 `ParticleSystem` / `ParticleSurface` 与 `examples/particle_system.rs`（1/120s 固定步长、力场与边界碰撞、统一 `ParticleInstance` 实例数据、单次上传）；macOS/iOS/Web 尚未提供 `with_render_device`，必须返回降级路径而不是假定可用。

## 4. 约定与检查清单

- **命名与版本**：crate 名 `rgpui-<domain>`（`rgpui-render`、`rgpui-3d` 等）；依赖 `rgpui = { path = "../rgpui", version = "1.9" }`，与大版本线同步；仓库内增强库加入根 workspace `members`。
- **feature 门控**：重依赖（解码器、shader、网络）放到非默认 feature；DOM 回退用独立 feature 转发 `rgpui/dom-backend`。
- **不反向依赖**：核心 Cargo.toml/源码不出现增强库名称；增强库不访问 `pub(crate)`。
- **性能**：解析/布局结果缓存，避免在每帧 `render` 中重复解析字符串；减少每帧临时分配；大半径 blur/glow 优先后处理而非无限堆叠层数。参考 `rgpui-render` 的 `SvgGeometry` + `PathBuildCache`（解析一次、按布局缓存路径、动画帧只换画刷）与 `GlowQuality` 档位设计。
- **跨后端**：Windows（HLSL/D3D11）、Linux（WGSL/wgpu）、macOS（Metal）、TUI、DOM 回退行为可能不同；新着色器必须三端实现或明确降级并写进文档（例如 Metal 目前只取前两个渐变停止点）。
- **动效可访问性**：遵循 `App::reduce_motion()`；避免闪烁/高频动画；装饰性元素提供 `a11y_label`。
- **测试**：解析、几何、状态机等纯逻辑写单测；回归测试走真实事件/渲染序列，不用墙钟 `sleep` 断言时长；跨 crate 行为用 workspace `cargo check` 验证。
- **文档**：公开 API 写中文 `///` 文档；README 写明定位、依赖方向、已落地/计划能力；示例放 `examples/<name>.rs` 并实机运行确认效果。

## 5. 可以做的增强库方向

- `rgpui-render`：矢量特效与关键帧时间轴（已落地）、`GpuContext` 借设备与离屏纹理（已落地）、`EffectChain` RTT 后处理（模糊/Bloom/色差/调色/噪点/溶解，已落地）、`SpriteBatch` 2D 精灵批（图集/相机/z 排序/裁剪，已落地）、`particle` 确定性粒子系统（力场/边界反弹/生命周期渐变，已落地）、自定义 Shader、GPU 实例化与 Lottie 子集；
- `rgpui-play` / `rgpui-audio`（规划）：轻量 2D 小游戏运行时、音频；完整生态调查与长期 TODO 见 [`rgpui-render-roadmap.md`](rgpui-render-roadmap.md)；
- 专业数据可视化：金融 K 线/热力图、地图叠加（核心 `charts` 之外的专用渲染）；
- 媒体与内容：数学公式/Markdown 增强、PDF/视频预览画布；
- 交互与游戏：虚拟摇杆、精灵动画编辑器、物理可视化；
- 桌面体验：桌宠、系统监控小组件、剪贴板历史面板。
