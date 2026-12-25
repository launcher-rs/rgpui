# Shader 效果槽可行性与三端交叉编译验证

> 对应 roadmap P1「Shader 效果槽研究稿」。验证目标：以 **WGSL 为唯一源码**，用已缓存的 `naga 31.0.1` 交叉编译到 HLSL / MSL / SPIR-V，确认语法、能力集与资源绑定在 D3D11 / Metal / wgpu 三端的可行性与真实阻塞点。
>
> 代码位置：`crates/rgpui-render/src/shader/mod.rs`（`shader-lab` feature）、`crates/rgpui-render/shaders/{blur,dissolve}.wgsl`、`crates/rgpui-render/examples/shader_cross_compile.rs`。本模块只做**离线可行性验证**，尚未接入窗口渲染管线；当前运行时效果仍由 `effects::EffectChain` CPU 实现。

## 1. 结论

**WGSL + `naga` 交叉编译在语法与能力层可行，不构成阻塞；真正的成本在三端原生编译工具链、显式资源绑定与管线封装。**

- 两份效果槽样例（`blur.wgsl` 可分离高斯模糊、`dissolve.wgsl` 确定性噪点溶解）在 `ValidationFlags::all()` + **`Capabilities::empty()`（仅基础能力，无 f16 / storage buffer / subgroup / ray query）** 下通过解析与校验，并成功产出 HLSL（SM5.1）、MSL 2.0 与 SPIR-V 1.0。
- 因此「一份 WGSL 覆盖三端效果槽」在表达能力上成立；roadmap §6 的长期路线问题可收敛为「采用 WGSL + naga 交叉编译」，**不必**推动 `rgpui` 桌面后端全面统一到 wgpu。
- 但 naga 产出的是**源码或 SPIR-V 词序列**，不是 D3D11 / Metal 可直接加载的原生着色器对象；接入仍需逐端处理预编译与绑定约定（见 §3）。

## 2. 实测数据

复现命令：

```bash
cargo run -p rgpui-render --features shader-lab --example shader_cross_compile --offline -- --out /tmp/shaders
cargo test -p rgpui-render --features shader-lab --offline
```

| 样例 | WGSL | HLSL (SM5.1) | MSL 2.0 | SPIR-V 1.0 |
|------|------|--------------|---------|------------|
| `blur.wgsl` | 1,760 B | 2,960 B | 2,799 B | 4,176 B |
| `dissolve.wgsl` | 1,525 B | 2,389 B | 2,313 B | 3,640 B |

- 两份样例共用同一全屏三角形顶点入口 `vs_main` 与片元入口 `fs_main`，统一资源约定见 §3.1。
- 单元测试（4 项）覆盖：WGSL 基础能力校验、三端产物标记与 SPIR-V 魔数 `0x07230203`、非法 WGSL 拒绝、超出基础能力（`enable f16`）拒绝；连同库内其余 55 项共 59 项通过。
- 编译期依赖仅 `naga 31.0.1`（本地缓存已有，开启 `wgsl-in` / `hlsl-out` / `msl-out` / `spv-out`），由可选 `shader-lab` feature 门控，**默认依赖图不含 `naga`**。

## 3. 三端绑定约定与真实阻塞点

### 3.1 统一的 WGSL 资源约定

```wgsl
@group(0) @binding(0) var<uniform> params: Params;   // 效果参数
@group(0) @binding(1) var src: texture_2d<f32>;      // 输入纹理（预乘 Alpha RGBA8）
@group(0) @binding(2) var samp: sampler;             // 钳制采样器
```

naga 的默认 `fake_missing_bindings = true` 会生成 `[[user(fake0)]]` 或 sampler heap 间接索引，**不可直接用于真实管线**。`compile_wgsl` 显式提供绑定映射并关闭 fake bindings 后，实测产出：

| 后端 | uniform | 纹理 | 采样器 |
|------|---------|------|--------|
| HLSL | `cbuffer params : register(b0)` | `Texture2D<float4> src : register(t1)` | `SamplerState nagaSamplerHeap[2048] : register(s0, space0)` + `nagaGroup0SamplerIndexArray : register(t0, space255)` |
| MSL 2.0 | `constant Params& params [[buffer(0)]]` | `texture2d<float, access::sample> src [[texture(1)]]` | `sampler samp [[sampler(2)]]` |
| wgpu | 直接用 WGSL `@group(0)` | 同左 | 同左 |

**关键差异**：naga 的 HLSL 后端固定把采样器放入 sampler heap，需额外提供 group 0 的 sampler index buffer；而 MSL 与 wgpu 可以直接按槽绑定。D3D11 接入时必须按 `hlsl::Options::sampler_heap_target` 与 `sampler_buffer_binding_map` 的约定分配 `s0`/`t0, space255`。

### 3.2 逐端原生编译与设备接入

| 平台 | 缺失环节 | 处理方式与风险 |
|------|----------|----------------|
| Windows D3D11 | 不接收 HLSL 源码，需 DXBC bytecode；核心 `WindowsRenderDevice` 已通过 `with_render_device` 借出设备 | 构建期用 `fxc.exe`（SM5.1）/ `dxc.exe` 预编译为 `.cso` 并 `include_bytes!`，创建 `ID3D11VertexShader`/`ID3D11PixelShader` 与输入布局、常量缓冲、SRV、SamplerState、RTV；需确保 CI 具备 fxc/dxc 或将 bytecode 预生成入库 |
| Linux / Android wgpu | 无阻塞 | `wgpu` 31 直接接受 WGSL；`GpuContext` 已借出同设备 `Device`/`Queue`，可直接建 `ShaderModule` + `RenderPipeline` |
| macOS / iOS Metal | MSL 需编译为 `MTLLibrary`；且核心 macOS **尚未实现 `with_render_device`** | 短期可在构建期 `xcrun metal` 预编译 `.metallib`，或在 macOS 运行时 `MTLLibrary::newWithSource`；但必须先由核心补齐 `MetalRenderDevice` 借设备与表面导入通道 |
| TUI / DOM / 无设备 | 无 GPU 管线 | 继续走 `effects::EffectChain` CPU 结果或静态呈现，不 panic |

### 3.3 跨端一致的其它约束

- **Uniform 布局**：WGSL uniform address space 要求 16 字节对齐与显式填充（`Params` 中的 `_pad0..`），HLSL cbuffer 与 MSL `constant` 需保持同一布局；新增字段必须同步三端读取偏移，建议用固定 16 字节倍数的标量/向量参数块并由单元测试校验 `size_of`。
- **预乘 Alpha**：图集/离屏纹理上传时统一预乘 Alpha（与 `SpriteBatch` / `ParticleSurface` 一致），采样器 `clamp-to-edge`，避免边缘渗色与半透明叠加变暗。
- **能力边界**：`Capabilities::empty()` 作为效果槽基线，任何新 shader 若需要 storage buffer / f16 / subgroup，必须显式升级能力集并标注不支持的后端与降级路径。

## 4. 推荐落地路径

1. **保持现状**：运行时效果继续用 `EffectChain` CPU 实现，保证 TUI/DOM/无设备环境可用；`shader-lab` 仅保留为离线验证与回归门禁。
2. **第一端 wgpu**：在 `GpuContext` 之上为 Linux/Android 实现「全屏三角形 + 统一资源槽」的 WGSL 效果槽，先接入 `blur.wgsl` 与 `dissolve.wgsl`，与 `EffectChain` 输出做像素对照。
3. **第二端 D3D11**：把两份 WGSL 的 HLSL 产物预编译为 SM5.1 bytecode，接入 `WindowsRenderDevice` 借出的设备；同步实现 sampler heap 绑定约定。
4. **第三端 Metal**：等核心补齐 macOS `with_render_device` 后，复用 MSL 产物接入 `MTLLibrary`。
5. **逐步扩展**：同一管线约定可复用给 GPU 实例化精灵/粒子（替换顶点入口与实例缓冲），但需把 capability 基线提升到包含 vertex/instance 输入，不在效果槽阶段提前引入。

## 5. 相关文件

- [`crates/rgpui-render/src/shader/mod.rs`](../crates/rgpui-render/src/shader/mod.rs)：`ShaderBackend`、`compile_wgsl`、`validate_wgsl` 与内置样例清单。
- [`crates/rgpui-render/shaders/blur.wgsl`](../crates/rgpui-render/shaders/blur.wgsl) / [`dissolve.wgsl`](../crates/rgpui-render/shaders/dissolve.wgsl)：效果槽样例。
- [`crates/rgpui-render/examples/shader_cross_compile.rs`](../crates/rgpui-render/examples/shader_cross_compile.rs)：三端产物导出示例。
- [`rgpui-render-roadmap.md`](rgpui-render-roadmap.md) §3.1 / §4 P1；[`rendering-effects-research.md`](rendering-effects-research.md) 总体技术评估。
