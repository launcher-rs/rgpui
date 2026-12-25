# rgpui-3d

rgpui 的 3D 渲染支持模块：基于 scenekit + wgpu 的离屏 3D 渲染，输出 `RenderImage` 供
rgpui 元素树以 `img()` 呈现。

## 功能

- `Scenix3D`：独立的 wgpu 设备/管线/离屏目标，glTF/GLB 资产经 `register_gltf_asset` 注册到 GPU 场景；
- `PerspectiveCamera` 透视相机与 `SceneGraph` 场景图；
- 每帧同步/异步回读像素并转换为 `RenderImage`（BGRA8 → RGBA8）；
- 桌面：`blocking_new` 同步创建 + `render` 同步回读（示例用后台线程驱动）；
- Web（wasm32）：`new().await` 异步创建 + `render_async().await` 等待浏览器 WebGPU 映射回调，
  同步 `render` 在 wasm 上返回 `Unsupported` 错误（浏览器不能阻塞等待 GPU）。

## 示例

```rust
use rgpui_3d::Scenix3D;
use rgpui_3d::scenekit::{PerspectiveCamera, Vec3};

// 桌面
let mut ctx = Scenix3D::blocking_new(500, 400)?;
let loader = scenekit::GltfLoader::new();
let asset = loader.load_file("model.glb")?;
ctx.register_gltf_asset(&asset)?;
let camera = PerspectiveCamera::new(45.0, 500.0 / 400.0, 0.1, 100.0)
    .position(Vec3::new(0.0, 2.0, 12.0))
    .target(Vec3::ZERO);
let result = ctx.render(&mut asset.scene, &camera)?;
let image = result.into_render_image();

// wasm（在 rgpui 异步任务中）
let mut ctx = Scenix3D::new(500, 400).await?;
// ... 注册 glTF 资产 ...
let result = ctx.render_async(&mut asset.scene, &camera).await?;
```

Web 端不引入 `smol` 等原生同步依赖。`rgpui_story` 的「3D 渲染（rgpui-3d）」分组在桌面端
使用后台线程同步渲染；Web 端因核心窗口（wgpu 31）与本 crate 依赖的 scenekit（wgpu 30）同时
编入 wasm 会触发 wasm-bindgen 重复导出 WebGPU 绑定，暂以平台说明占位，`render_async` 已在
`wasm32-unknown-unknown` 通过编译检查。

## 依赖

- `scenekit`（`renderer` / `loader` features：场景图、PBR 渲染、glTF 加载）
- `wgpu` 30（独立于核心窗口的 `rgpui-wgpu` 31；Web 端使用浏览器 WebGPU）
- `image`（资产贴图解码）
