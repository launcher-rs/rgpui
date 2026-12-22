# rgpui-render

rgpui-render 是 rgpui 生态中的**独立高级渲染扩展库**，提供基于 GPU 加速的 2D / 视觉渲染能力。它扩展了 rgpui 默认的 UI 渲染能力，支持矢量图形、动画、视觉特效以及未来的实时渲染能力。

依赖方向只有 `应用 → rgpui-render → rgpui`：本库只使用 `rgpui` 公开的图元与扩展点（`canvas`、`PathBuilder`、`Window::paint_path`、`Background`、`with_animation` 等），**不向核心添加任何组件或 API**。核心保持精简，其他团队也可以按同样的边界平行编写更多增强库（指南见仓库 `docs/extension-crates-guide.md`）。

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
   rgpui-render       │  SVG · Animation · Effects · Shader          │
   动态视觉层          │  矢量图形、时间轴动画、发光渐变、粒子（规划）    │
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
| SVG / Vector 图形渲染 | 已落地 | `rgpui_render::svg::SvgPath` 自有路径解析与画刷模型：渐变填充/描边、单路径合并、轮廓发光；绘制走 `rgpui` 公开的 GPU 路径图元 |
| 高级 SVG 动画支持 | 已落地 | `rgpui_render::svg::AnimatedSvg`：流光、呼吸、高光扫过，统一周期与全局时钟锁相 |
| 图形变换与时间轴动画 | 基础能力已具备 | 复用 `rgpui` 的 `with_animation` / `Animation` 与 `Svg` 的定时变换 |
| Glow / Blur / Gradient 视觉效果 | 部分落地 | `SvgGlow` 多层描边发光与 `LinearGradientSpec` 渐变已可用；GPU 级模糊与泛光计划中 |
| Shader 特效支持 | 计划 | 复用 wgpu / Metal / D3D11 管线，自定义后处理与材质着色器 |
| Particle 粒子系统 | 计划 | 批量实例化粒子与发射器，面向桌宠、庆祝动效与轻量游戏 |
| Lottie 等动画资源支持 | 计划 | Lottie / 序列帧 / 多帧位图解码与播放 |
| 面向小游戏的实时渲染 | 计划 | 精灵批处理、输入与固定步长循环，与 `rgpui` 共用窗口与事件 |

## 当前已落地：矢量 SVG 特效层

特效实现全部留在 `rgpui-render` 内：路径解析、单路径构建、发光分层、画刷模型与 DOM 回退都由本 crate 负责，只调用 `rgpui` 公开的路径图元。不是位图序列帧：任意缩放保持锐利，动画每帧只重算路径参数与渐变停止点，不触发 CPU 光栅化。

**静态特效**（`SvgPath`）：

```rust
use rgpui::prelude::*;
use rgpui::{hsla, px};
use rgpui_render::{LinearGradientSpec, SvgPath};

SvgPath::new(LOGO_R_PATH)
    .view_box(287.0, 330.0, 512.0, 461.0)
    .fill(LinearGradientSpec::brand())      // 纯色 / 线性渐变（≤4 停止点）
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

- **静态渐变**：`.fill(LinearGradientSpec::brand())` 或 `.gradient(...)`，最多 4 个停止点；
- **流光**：`.flow()` 让渐变方向在每个周期内旋转 360°；
- **发光呼吸**：`.glow(color, radius).pulse()`；
- **高光扫过**：`.fill(base).sheen(highlight)`，沿 `.sheen_angle()` 方向扫过一道高光带；
- **描边光晕**：`.no_fill().stroke(color).stroke_width(w).glow(...)`；
- 尊重系统「减少动态效果」：开启时静态呈现，不请求动画帧；未启用任何动态效果时不注册动画。

### 性能与质量档位

- **解析一次 + 几何缓存**：`AnimatedSvg` 在渲染时解析 path 一次；首次绘制按布局尺寸预构建填充、描边与各发光层轮廓，之后动画帧只更新渐变角度、画刷与透明度，**不重复解析或展开描边**（布局变化才重建）。缓存按 `AnimatedSvg` 实例隔离，静态 `SvgPath` 无额外共享状态。
- **发光质量档位**：`SvgGlow` 支持 `with_quality(GlowQuality::{Low, Medium, High})`（4 / 8 / 12 层）或 `with_layers(1..=16)`；每层透明度按总层数自动归一化，降档后整体亮度基本不变、开销显著降低。
  ```rust
  use rgpui_render::{GlowQuality, SvgGlow};
  SvgPath::new(LOGO_R_PATH)
      .glow_style(SvgGlow::new(hsla(0.62, 1.0, 0.62, 0.8), px(10.0)).with_quality(GlowQuality::Low))
  ```

公开 API 一览：`SvgPath`、`AnimatedSvg`、`SvgGlow`、`GlowQuality`、`SvgPaint`、`LinearGradientSpec`（均可从 crate 根或 `rgpui_render::svg` 导入）。各平台渲染管线的能力差异（例如 macOS Metal 后端目前只取前两个渐变停止点）属于 `rgpui` 路径着色器的既有行为。

### 独立扩展，不侵入核心

| 层 | 职责 | 依赖方向 |
|----|------|----------|
| `rgpui` | 界面、布局、事件、主题、GPU 路径/精灵/动画时钟等**基础图元** | 不依赖任何增强库 |
| `rgpui-render` | 矢量 SVG 特效与动画（未来：Shader、粒子、Lottie） | 只依赖 `rgpui` 公开 API |
| 第三方 `rgpui-*` | 各自领域的增强库（图表、粒子、视频、动效等） | 同样只依赖 `rgpui` 公开 API |

- 应用按需引入 `rgpui-render`，不使用的应用不增加任何编译/运行成本；
- 核心 `rgpui` 中的 `SVGRenderer` 保持原有纯色实现，不被本 crate 的特效 API 污染；
- 可选 `dom-backend` feature：开启后（需同步开启 `rgpui/dom-backend`）输出等价 SVG `<img>` 回退。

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
```

技术路线与性能评估（Glow / Blur / Shader / 粒子 / Lottie 等 SVG 之外的图片动画技术对比）见仓库 `docs/rendering-effects-research.md`；第三方增强库编写指南见 `docs/extension-crates-guide.md`；**生态调查、小游戏支持与长期 TODO** 见 [`docs/rgpui-render-roadmap.md`](../../docs/rgpui-render-roadmap.md)。

## License

Apache-2.0
