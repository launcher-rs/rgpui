# rgpui-3d

rgpui 的 3D 渲染支持模块：基于 scenekit + wgpu 的离屏 3D 渲染，输出 `RenderImage` 供
rgpui 元素树以 `img()` 呈现。

## 功能

- `Scenix3D`：独立的 wgpu 设备/管线/离屏目标，glTF/GLB 资产经 `register_gltf_asset` 注册到 GPU 场景；
- `PerspectiveCamera` 透视相机与 `SceneGraph` 场景图；
- 每帧同步/异步回读 BGRA8 像素并封装为 `RenderImage`（核心图集按目标纹理格式换序，不再重复交换通道）；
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

Web 端不引入 `smol` 等原生同步依赖。scenekit 0.2.2 与核心窗口统一使用 wgpu 31，
桌面端通过 `shared-wgpu` 默认复用同一设备；Web 端因 `rgpui-wgpu` 的共享上下文不导出到 wasm，
使用同版本 wgpu 31 的独立设备，不会再触发 wasm-bindgen 重复导出；
`rgpui_story` 的「glTF 场景（scenekit）」在两端都是实际渲染。

## 依赖

- `scenekit` 0.2.2（`renderer` / `loader` features：场景图、PBR 渲染、glTF 加载）
- `wgpu` 31（与核心窗口 `rgpui-wgpu` 同版本；默认通过 `shared-wgpu` 共享设备）
- `image`（资产贴图解码）
