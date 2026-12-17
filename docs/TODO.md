# rgpui 开发 TODO

更新：2026-12-12

状态图例：✅ 已完成 / — 不适用（已判定无需改动）。（🚧 进行中 / ⬜ 未开始的符号定义保留供历史记录参考；本文件当前无此类活动项。）
完成项直接给出落地文件与回归测试；本文件不引用仓库外的临时材料。截至 2026-12-17 全部待办已闭环或判定不做。

## 状态总览

### 性能与文本管线

| ID | 任务 | 优先级 | 状态 |
|---|---|---|---|
| T1 | 长列表虚拟化写成硬约定（文档 + 示例） | P0 | ✅ |
| T2 | 仓库内基准 `text_shaping` / `scene_build` | P6 | ✅ |
| T3 | DirectWrite `IDWriteTextFormat1` 缓存 | P1 | ✅ |
| T4 | `paint_line` 行级 + 字形级裁剪 | P2 | ✅ |
| T5 | 公开 `Window::frame_stats()` + HUD 接线 | P5 | ✅ |
| T12 | 纯 ASCII 单字体快路径 | 可选 | —（不实现：见下） |
| T13 | 终端 `layout_grid` 去整屏克隆 + 背景合并线性化 | 高 | ✅ |

### Markdown 与组件

| ID | 任务 | 优先级 | 状态 |
|---|---|---|---|
| T6 | Markdown 流式增量 | 高 | ✅ |
| T7 | Markdown 文档级选区 + 复制 | 高 | ✅ |
| T8 | guard 测试三件套 | 中 | ✅ |
| T9 | Calendar / DatePicker 键盘导航 | 中 | ✅ |
| T10 | SplitPane 键盘契约 | 中 | ✅ |
| T11 | 图标能力文档化 | 低 | ✅ |

### 上游修复 P0 批

| ID | 缺陷 | 状态 |
|---|---|---|
| P0-1 | Windows 着色器 sRGB 转换方向反了 | ✅ |
| P0-2 | 未配置 font features 时连字被关掉 | ✅ |
| P0-3 | 精灵排序键不是纹理索引，批次被切碎 | ✅ |
| P0-4 | `uniform_list` 深处 f32 精度错乱 | ✅ |
| P0-5 | 换行器池引用环泄漏 `TextSystem` | ✅ |
| P0-6 | `element_arena` 裸指针别名 UB | ✅ |
| P0-7 | 未校验来源的 `WM_USER` 消息 | ✅ |

### 上游修复核对批

| ID | 上游提交 | 缺陷 | 状态 |
|---|---|---|---|
| U1 | `96e95edac4` | 图集纹理已释放时精灵跳过而不是 panic | ✅ |
| U2 | `e71963a599` | 命中测试超过换行行宽时 panic | ✅ |
| U3 | `979cd3fdf0` | Windows 上 Unicode 分隔符被拆行 | ✅ |
| U4 | `5218009a2d` | Web IME 竞态 | —（我们的 Web 后端无该镜像层） |
| U5 | `1d7e5f1d01` | 副屏不同 DPI 时窗口定位错误 | ✅ |
| U6 | `7040aa5669` | 合成 COLR emoji 前未清空 render target | ✅ |
| U7 | `9cb5f90e3c` | 重绘期间未抑制合成的 `WM_MOUSEMOVE` | ✅ |
| U8 | `bc7041c600` | 独立修饰键序列超时后未 flush | ✅ |
| U9 | `b63557cb` | Windows 指针离开窗口不发 `MouseExited`，hover 浮层不收起 | ✅ |
| U10 | `fdaa1e11` | Windows 自绘标题栏时 UIA 树多出离屏原生 TitleBar | ✅ |
| U11 | `a9978fdb` | taffy 绝对 bounds / origin 两张缓存合并，去掉偶发 panic 的回查 | ✅ |
| U12 | `2ab305e8` | SVG emoji 判定用 `icu_properties` 替代 regex（减小体积、覆盖新码点） | ✅ |
| U13 | `a55e0b3c` | Windows 字体名在当前 locale 与 en-US 都找不到时回退到第一个名字 | ✅ |

## 落地记录（原未完成项，现已全部闭环或判定不做）

原有 TODO 轮次无未完成项；C1–C7、C9–C14 已完成（C11/C12 各留一个 native 真机子项），C15 的 Stepper / LiveRegion / Settings / Speech / TouchSelection 已落地，C16 的 controlled Sortable / LevelMeter / Knob / Fader / Mixer / Blocks 已落地，C8 已落地（headless 截图后显式释放 GPU context + trace 锚点）。

外部 surface 与视频互操作（S1–S10）的活动待办已清零：可本机落地的部分全部完成，剩余子项（S2/S3/S5/S9/S10 的跨端缺口）经评估判定不做，理由见「已判定不做」。以下各段保留当时的落地过程与验证收据，作为历史记录，不再表示待办。

### 外部 surface 与视频互操作（2026-12-12）

| ID | 事项 | 本地对应 | 优先级 | 状态 |
|---|---|---|---|---|
| S1 | `SurfaceSource` 增 Linux dma-buf（modifier / 平面布局 / acquire fence）与 Windows D3D12 共享纹理变体；`PaintSurface` 改持 `SurfaceSource`、`Window::paint_surface` 三端可用（渲染器导入路径另计 S3） | `elements/surface/mod.rs`、`scene.rs`、`window.rs`、三端 renderer | P0 | ✅ |
| S2 | paint 期借出渲染设备（对标 `gpu_canvas` / `attach`）；离屏或外部 renderer 返回可恢复错误，不 panic | `crates/rgpui/src/window.rs` + `platform.rs` + `rgpui-windows` | P0 | ✅（核心 + Windows + Linux 已落地；macOS/Web/Android 借出与真实解码器线程判定不做，见「已判定不做」） |
| S3 | 同设备快路径（渲染器设备直接采样 texture）与跨设备导入路径（`paint_surface`）分开 | 核心 + wgpu / DirectX renderer | P1 | ✅（Windows 跨设备 + 同设备快路径 + Linux 单平面已落地；NV12/多平面与真实 dmabuf 端到端验收判定不做，见「已判定不做」） |
| S4 | 帧生命周期契约：`SurfaceFramePool` 3 槽 ring + 一帧提前量 + 生成号防误放 + 250ms 超时兜底 + `stats().timed_out` 观测；未呈现帧同样走 `release` | `elements/surface/frame_pool.rs` | P0 | ✅（帧池契约 + present 延迟归还队列已落地，见下） |
| S5 | 设备身份与选卡：物理 GPU 匹配（Windows LUID / Linux render node，不用名字）；建窗前能力谓词选卡，能力查询后置 | `rgpui.rs` + 三端 | P1 | ✅（身份 + 枚举 + Windows/Linux 谓词选卡已落地；macOS registry ID / wgpu 跨后端身份与多 GPU 真机端到端判定不做，见「已判定不做」） |
| S6 | 生产者 seam：`SurfaceProducer` 单方法 trait（`None` = 沿用上一帧）+ `StaticSurfaceProducer`；`Player` 播放器与 transport 判定不做 | `elements/surface/producer.rs` | P2 | ✅ |
| S7 | 播放节拍：`PlaybackClock` 按墙钟推进、不可见不出帧、暂停后重新对齐不补播、seek 合并、迟到帧计数；专用解码线程与真实解码器判定不做 | `elements/surface/playback.rs` | P2 | ✅ |
| S8 | 外部视口输入网关：`SurfaceInputMapper` 窗口坐标 → 表面局部物理像素、越界拖拽保留原始坐标、`click_count` 透传、行/页滚轮归一为像素 | `elements/surface/input.rs` | P2 | ✅ |
| S9 | Guest/headless：宿主控帧，renderer 不跨线程，只把 shareable surface 句柄交给宿主；接 `rgpui scene` 截图 | headless 平台 + `rgpui-tooling` | P3 | ✅（`rgpui scene` 截图链路已实测可用；真正的 guest 模式判定不做，见「已判定不做」） |
| S10 | GPU 测试按 feature 门控 + 软件适配器（lavapipe / WARP）+ 无设备跳过；producer demo 拆独立 crate 避免 feature 统一反复重编 | CI + examples | P3 | ✅（Windows WARP + Linux/wgpu 离屏可观测跳过烟测 + gpu-tests 门控已落地；producer demo 拆 crate / lavapipe 辅助判定不做，见「已判定不做」） |

落地口径：只搬设计不搬代码；核心 crate 禁用 `unwrap` / `expect` / `panic!`，参考实现里这些用法要改写。

进度：S1（句柄层 + 场景层）、S4（帧池）、S6（生产者 seam）、S7（节拍器）、S8（输入网关）已落地并通过单测。

#### S4 present 延迟归还队列（2026-12-15，✅ 核心侧）
此前 `SurfaceFramePool` 的 `release` 只在单测里被调用——真实链路里没有「帧已交给 GPU、可以安全归还」的信号，
帧池实际处于孤立状态。本轮补上核心侧的归还时序（不碰三端 renderer，避免 GPU 提交完成回调的验证成本）：
- `frame_pool.rs` 新增 `PresentReleaseQueue<T>`：两槽错开一帧——`submit` 放进 staged，
  `finish_present` 归还上一批 in_flight、再把 staged 提升为在途。分离「交出」与「执行」，
  队列不解释 `T`、不碰池，因此可脱离 GPU 单测。
- `Window` 持有 `surface_release_queue`，新增 `release_surface_after_present(impl FnOnce() + 'static)`
  供元素在 paint 阶段登记归还动作；`present()` 在 `platform_window.draw` 提交场景后 flush 到期动作。
  归还总比提交晚一个呈现周期，生产者不会覆写 GPU 仍在采样的纹理。
- 验证（纯逻辑单测）：提交当帧不归还、下一帧按 FIFO 归还、`clear` 不误归还、租约隔一帧回到池可再次
  `acquire`。
- 边界：这是**核心时序**，不依赖 GPU fence；窗口销毁时未执行的动作被丢弃，租约靠帧池 250ms
  `sweep` 兜底。真实解码器/生产者在 paint 阶段调 `release_surface_after_present` 挂接即可，属调用方接入。

#### 视频接缝：SurfaceSource 帧元数据读取入口（2026-12-15）

`e1c8e67a` 给 `DmaBufFrame` / `SharedTextureFrame` 加了 `format_kind` / `color_space` 字段，
但外部 crate 与渲染器拿到的是平台枚举 `SurfaceSource`，不 `match` 到具体变体就读不到这份
逐帧色彩语义——字段只写不读。本轮补统一入口（纯核心、零平台渲染器改动）：
- `SurfaceSource::format_kind()` / `SurfaceSource::color_space()`：Linux / Windows 帧返回
  逐帧声明值，macOS `CVPixelBuffer` 自带像素格式、走默认口径（`Unknown` / BT.709-limited-sRGB）。
- match 穷举三端变体并带 unreachable 兜底（变体数随 cfg 变化），与既有 `physical_size()` /
  `is_renderable()` 同模式。
- 单测 `surface_source_exposes_frame_color_metadata`：默认口径 + builder 覆盖后逐帧值原样透出。
  负向验证：把 Windows 分支改成返回 `Unknown` 后测试如期失败（`right: Bgra8`），还原后通过。
- 这是后续三端渲染器消费色彩语义（YUV → RGB 矩阵选择）的前提；Windows 侧转色链路已落地（见下），其余平台判定不做。

#### 视频接缝：Surface 元素帧归还接入点 with_release（2026-12-15）

`c7b30249` 的 `Window::release_surface_after_present` 至今零调用方——外部 crate 接帧池
归还只能自己写自定义元素在 paint 期登记。本轮把它做成标准 `Surface` 元素的一等入口：
- `Surface::with_release(impl FnOnce() + 'static)`：把租约归还闭包存进元素；`paint` 在
  提交本帧前 `take()` 一次登记到 window（隔一呈现周期执行，GPU 不再采样后才归还）。
- `take()` 保证同一元素重放不重复登记，FnOnce 只执行一次；元素从未 paint 时闭包随元素
  丢弃，租约靠帧池 250ms `sweep` 兜底，不泄漏。`from_producer` 保持单方法 seam、不隐式
  接管归还（归还职责显式化）。
- 单测 `surface_release_is_registered_once`：builder 存入 + take 一次性语义；
  负向验证：builder 不存闭包后测试如期失败（`builder 应存入归还动作`），还原后通过。
- 边界：仍是调用方接入——真实生产者在 `next_frame` 取租约后需自行配对 `with_release`；
  showcase 的两个 Windows 生产者走固定槽轮转、未用帧池，故 demo 不接（见 S3 注释）。

#### 视频接缝：色彩语义 → YUV→RGB 转换系数（2026-12-15）

`YuvColorSpace` 的 matrix/range/transfer 三个枚举此前只被读取、从未转成渲染器能用的数值。
本轮把这段最易错的推导集中到核心 `elements/surface/color.rs`（原类型从 `mod.rs` 迁入，
`pub use color::*` 保持公开 API 不变）：

- `YuvColorSpace::to_rgb() -> YuvToRgb`：`YuvToRgb { matrix: [f32; 9], bias: [f32; 3] }`，
  输入归一化 `[0,1]` 的 `[Y,U,V]`，输出 `rgb[c] = Σ matrix[c*3+k]*yuv[k] + bias[c]`。
  BT.601/709/2020 各用自己 Kr/Kb；limited（Y 16–235、UV 16–240）/full 各用自己的
  缩放与黑电平；transfer（PQ/HLG）不混进线性矩阵，由调用方另做 OETF。
- 踩坑：G 行的 Cb 系数取 Kb、Cr 系数取 Kr（与 R/B 行交叉），初版写反导致 U/V 互换；
  BT.709 测试因期望值跟着错误实现一起写而「假通过」，是独立的 BT.601 标准值把它抓了出来。
  已修正，并以负向验证坐实（改回错误系数，两个矩阵测试都精准挂在 `matrix[4]`）。
- 边界：此时渲染器仍未消费；Windows 全链路在下一笔接上（见下）。

#### 视频接缝：Windows GPU 转色全链路（2026-12-15）

让色彩语义真正闭环：`to_rgb()` 的系数在 Windows 渲染器里被消费，播放器不再 CPU 转色。

- 主仓 `SharedTextureFrame`（windows cfg）加 `uv_handle` / `uv_format` + `new_bi_planar()`
  双平面帧表示；`is_bi_planar()` 判断。字段/方法/测试全在 windows cfg 内，macOS CI 零影响。
- `rgpui-windows`：新增 `surface_yuv` 着色器（Y `t0` + UV `t2` 两平面采样，b1 上传逐帧
  `YuvToRgbParams{row0,row1,row2}`，`rgb[c]=dot(row_c,yuv)+bias[c]`），`build.rs` modules 加
  `surface_yuv`（debug 运行时 fxc 编译 + release 预编译字节双路径均验证通过）；
  `draw_surfaces` 按 `format_kind` 分流 NV12/P010 → YUV 管线、其余 → 原 RGBA 精灵路径。
- 端到端读回测试 `bi_planar_yuv_surface_converts_to_rgb`（WARP）：Y=128/UV 中性转出中性灰；
  负向验证——禁用 YUV 分流后读回 `[128,0,0]`（R8 被当 BGRA），证明测试真在检查转色链路。
- 播放器库 `rgpui-video`：`YuvUploader` 把 ruzora 的 Yuv420p 紧凑三平面直接上传成
  Y(R8)/UV(R8G8) 双纹理（同设备指针快路径），UV 由 `interleave_uv()` 交错；非 Yuv420p
  退回 CPU 转 BGRA 降级。ruzora 解码器实测输出恒为 Yuv420p，故主路径走 GPU 转色。
- 验证：rgpui-windows 41 测试、rgpui-video 15 测试、surface 33 测试全过；fmt/clippy -D warnings/
  agent-audit 0/0；release 模式编译通过（预编译字节常量正确）。
- 边界：macOS/Linux 本机无法编译验证（缺 Apple SDK / C 交叉工具链），但改动全在 windows cfg，
  macOS CI 静态分析零影响；macOS shader 仍硬编码 BT.601 full、不消费 `color_space()`，属后续项。

##### 真实播放闭环：paint 期借渲染设备（2026-12-15）

WARP 端到端读回通过不等于 GUI 真能播。启动 `ruzora_player` 真实播放时先遇到 `0xC000041D`
崩溃：播放器用自建 WARP 设备建纹理，却把 `new_bi_planar()` 的 local IUnknown 指针交给另一台
D3D11 设备，跨设备借指针非法访问。改成共享句柄后窗口不崩，但画面空白——渲染器日志显示
`OpenSharedResource` 返回 `0x80070057`（E_INVALIDARG）：自建 WARP 与窗口硬件适配器之间
legacy DXGI shared handle 不可用（与 S3 双卡边界实测一致）。

最终方案走 S2 同设备快路径：

- `Player` 加 `surface_with_device(&mut dyn Any)`，默认退回 `surface()`；
  `video()` 的元素在 **paint 期**用 `Window::with_render_device` 借到窗口设备后调用它。
  注意 `with_render_device` 有 `debug_assert_paint()`，不能在 render 阶段调用，否则直接断言失败。
- `RuzoraPlayer` 覆写该入口：downcast 到 `WindowsRenderDevice`，在该设备上建 Y(R8)/UV(R8G8)
  三槽纹理，产出 `new_bi_planar()`（local=true）帧；`device_ptr` 变化时整批重建。
- `yuv_frame()` 显式声明 `SurfaceFormatKind::Nv12` + `YuvColorSpace::bt709()`。这一步不能省：
  双平面构造器虽默认 Nv12，但播放器若不声明，渲染器曾退回单平面 RGBA 路径导致整块空白。
- 实测：`ruzora_player` 窗口稳定存活，4 秒内心跳约 30 次、上传约 27 帧；截图确认 sample.mp4
  的蝴蝶/绿色背景正常显示，无红蓝互换或明显偏色。
- 非 Yuv420p 降级路径随后也迁到同一方案：`Uploader` 在借到的窗口设备上建 BGRA 纹理，
  产出 `new_local_texture()` 帧并声明 `Bgra8`；WARP 读回测试
  `bgra_fallback_uploads_to_borrowed_device_texture` 从产出帧的 local 指针读回 2x2
  红/绿/蓝/白像素，证明降级路径不再依赖跨适配器共享句柄。

#### S3 Windows 导入子集（2026-12-12；2026-12-13 补真机验证）

`DirectXRenderer::draw_surfaces` 原先是空跳过 stub。本轮接入 legacy DXGI 共享句柄的导入路径：
`SharedTextureFrame.handle` → `ID3D11Device::OpenSharedResource` → SRV → 复用多色精灵采样着色器绘到
`surface.bounds`。新增独立 `surface_sprites` 管线（避免与图集精灵混批），`is_renderable()` 在 Windows
上改为 true。导入失败 / 无效句柄 / `fence_value > 0` 都跳过该帧 surface 而非 panic 或让整帧失败
（外部句柄归生产者所有，播放结束或设备丢失时可能失效）。句柄按 **legacy DXGI shared handle**
（`IDXGIResource::GetSharedHandle` 返回值）解释，不是 D3D12 资源指针。

验证：`shared_texture_surface_imports_and_draws`（WARP）建一张填纯红的 4x4 共享纹理，走真实
`OpenSharedResource` → `BatchRenderer::draw_surfaces` → 离屏读回，断言像素为红色。这覆盖导入与采样的
机械路径，**不等于真机通过**。当时列的三项缺口——① D3D12 fence 显式跨 API 同步
（`fence_value > 0` 当前跳过，需 D3D12 fence 对象，与 S5 设备身份相关）；② 同设备快路径
（渲染器设备直接采样、不绕共享句柄）；③ Linux dma-buf import——①② 已在其后落地（见下），
③ 的多平面 / 真实 dmabuf 端到端验收判定不做（见「已判定不做」）。

2026-12-13 更正「本机只有 WARP」的误判并补真机验证：物理机是**双硬件 GPU**
（NVIDIA GTX 1050 Ti + Intel UHD 630，显示器跑在 Intel 上）+ WARP，`enumerate_gpus()`
实测枚举为 2 条 `software=false` + 1 条 `software=true`。新增三条真机测试：
- `hardware_gpu_selection_matches_enumerated_luid`：按硬件 LUID 在指定 adapter 建设备，
  反查 `IDXGIDevice::GetAdapter` 的 LUID 与枚举值一致、两卡身份不同——S5 选卡机制真机通过。
- `hardware_shared_texture_import_same_adapter`：同一硬件卡两个独立设备 + 写入端 `Flush()`，
  `OpenSharedResource` 导入读回红色 `(0,0,255,255)`——S3 跨设备链路在**硬件设备**上真机通过，
  不再只靠 WARP。不 `Flush` 时读回全 0（对照实验实测），与 producer 同款约束。
- `hardware_cross_adapter_legacy_shared_handle_behavior`：两块不同厂商卡之间 legacy
  DXGI shared handle 跨 adapter 导入返回 `0x80070057`（E_INVALIDARG），固化为可观测能力边界；
  属 WDDM 驱动层限制，框架的「跳过该帧 surface 而非 panic」处理正确。

当时的 ① D3D12 fence ② 同设备快路径 ③ Linux dma-buf 代码缺口中，① ② 已在其后落地（见下），③ 的多平面 / 真实 dmabuf 端到端验收判定不做（见「已判定不做」）。

2026-12-14 落地 ② 同设备快路径（C18，A3 诊断 `scripts/diagnosis-same-device-texture-fastpath.json`）：
当生产者用 S2 借到的窗口设备在同一 D3D11 设备上建纹理时，不必再绕 legacy 共享句柄 +
`OpenSharedResource`。`SharedTextureFrame` 加 `local_texture` 标志（保持 `Clone/Copy/Hash`）：
- `new()` 保持 legacy 语义不变（`handle` = DXGI shared handle），向后兼容；
- `new_local_texture(ptr, ...)` 标记 `handle` 为 `ID3D11Texture2D` 的 IUnknown 指针，由生产者在
  paint 期借设备创建并持有 COM 引用；`import_surface` 见标志后用 `from_raw_borrowed` 借出、立即
  `clone` 成强引用再建 SRV，省掉跨设备导入往返。

验证：`same_device_texture_fastpath_draws_red`（WARP）用一张**不带 MISC_SHARED** 的普通同设备
纹理标为 local，走 `draw_surfaces` 读回不透明红——强反证：若仍走 `OpenSharedResource`，非共享纹理
导入必然失败读回黑，测试即失败。`shared_texture_frame_local_flag_is_explicit` 纯逻辑断言 `new()`
默认 legacy、`new_local_texture()` 才置位、`with_fence` 保留标志。既有
`shared_texture_surface_imports_and_draws`（legacy 路径）必须继续通过，验证向后兼容。
边界：raw 指针有效性无法在渲染侧鉴别，生产者把跨设备/已释放纹理误标 local 属 unsafe 契约违约，
由 `new_local_texture` 文档约定；null 指针仍被 `handle==0` 检查挡住安全跳过。S3 的 ① D3D12 fence
与 ③ Linux dma-buf 曾是代码缺口；① 已于 2026-12-16 落地（见下），③ 的多平面 / 真实 dmabuf 端到端验收判定不做（见「已判定不做」）。

###### S3① D3D12 fence 跨 API 同步（2026-12-16，✅ Windows）

此前 `fence_value > 0` 的帧一律跳过（`import_surface` / `draw_surfaces` 两处），显式同步形同虚设。
本轮把它接成真实等待：

- 核心 `SharedTextureFrame` 加 `fence_handle: isize`（D3D12 `ID3D12Fence` 的 `GetSharedHandle` NT
  句柄，所有权在生产者、帧只借用）+ `with_fence_handle(handle, value)` builder（值与句柄配套）；
  `with_fence(value)` 保留兼容（只设值、无句柄时渲染器安全跳过）。`skills/rgpui/references/widgets.md`
  同步补 API 说明。
- `Cargo.toml` 的 windows 依赖加 `Win32_Graphics_Direct3D12` feature（同 crate 的 feature，无新依赖、
  lock 不变）。渲染器 `BatchRenderer::wait_for_fence`：`fence_value==0` 直接通过；有值无句柄 / 设备
  不支持 D3D11.3 / `OpenSharedFence` 失败 / `Wait` 失败都安全降级跳过该帧。可单测的自由函数
  `wait_on_shared_fence(device, context, handle, value)` 承载机械路径。
- **关键约束（真机诊断实测）**：shared fence 的 NT 句柄要求两端在**同一 adapter**——D3D12 硬件
  adapter + D3D11 WARP 时 `OpenSharedFence` 返回 `E_INVALIDARG 0x80070057`。测试枚举 software
  adapter，D3D11（`D3D_DRIVER_TYPE_UNKNOWN` + 显式 adapter）与 D3D12 都用同一 adapter 建设备。
- 真机测试 `d3d12_shared_fence_is_waited_by_d3d11`（gpu-tests）：D3D12 `CreateFence(SHARED)` →
  `Signal(7)` → `CreateSharedHandle` → D3D11 `Wait(7)` 立即通过；负向：无效句柄返回 false。
  负向验证——临时把 `wait_on_shared_fence` 改成无条件 `return true`，测试在"无效句柄应安全跳过"
  精确失败，还原通过。
- 边界：本仓无真实 D3D12 生产者（视频线走同设备 D3D11、`fence_value=0`），这是为外部 D3D12
  解码器预留的接缝；macOS/Linux 无对应实现（TODO S3）。CI 由 Windows job 的 `gpu-tests` 覆盖。

##### 真实生产者落地（2026-12-12，`rgpui-windows`）

`shared_texture_producer.rs` 的 `SharedTextureVideoProducer` 是 `SurfaceProducer` 的**首个真实实现者**
（此前只有单测手造帧）：独立 WARP D3D11 设备 → 3 张 `MISC_SHARED` BGRA8 纹理轮转 → CPU 写滚动彩条
（按 `PlaybackClock` 30fps 节拍，非白非黑的调色板）→ `GetSharedHandle` → `SharedTextureFrame`
（`fence_value=0`）。写入后必须 `Flush()`，否则跨设备导入读到全 0（A3 证据链实测抓到并修复）。
showcase 的 `media_gallery -- video_texture` 接它显示动画，其他平台给文字占位。

验证：`cross_device_readback_sees_producer_pixels` 用**第二个独立 WARP 设备** `OpenSharedResource`
导入生产者的 handle，读回 x=8,y=2 的像素断言等于同设备读回的 BGRA `(50,150,245,255)`——
既证伪了「全黑/全白填充」，也验证了 S3 的跨设备导入链路能拿到生产者真实像素。
边界：合成动画源不是解码器输出（ffmpeg/VAAPI 真实解码线程判定不做），真机跨硬件设备 + D3D12
fence 的进一步验收判定不做（见「已判定不做」）。

#### S2 paint 期借渲染设备（2026-12-12）

核心在 `PlatformWindow` 增 `with_render_device(&mut dyn FnMut(&mut dyn Any)) -> Result<()>`：
设备以类型擦除句柄交给外部渲染器复用同一 GPU 设备建纹理，免去共享句柄的跨设备拷贝。
默认实现无条件返回 `Err`——离屏 / 测试 / 尚未接入的平台据此降级，不 panic；
`Window::with_render_device` 在 paint 阶段加 `debug_assert_paint()` 后转发。

Windows：`WindowsWindow` 用 `try_borrow()` 取 `DirectXRenderer`（设备忙时返回 `Err` 而非重入
panic），导出可 downcast 的 `WindowsRenderDevice { device, device_context }`（COM 引用计数 clone，
窗口关闭后仍有效）。验证：`borrowed_handle_downcasts_and_device_is_usable` 在 WARP 设备上
借出句柄、downcast 回具体类型并用它建纹理——句柄是空壳则过不了；
`wrong_type_downcast_returns_none` 证明类型不匹配时安全返回 `None`。

2026-12-14：S3 第②项「同设备快路径」的**渲染侧**已落地（见 S3 段落 C18：
`SharedTextureFrame::new_local_texture` + `import_surface` 跳过 `OpenSharedResource`），S2 借设备机制
正是它的前提。

2026-12-14 接上**生产者侧**（A3 诊断 `scripts/diagnosis-s2-borrowed-device-producer.json`）：
核心 `SurfaceProducer` 增 `next_frame_with_device(&mut dyn Any)` 默认方法（退回 `next_frame`，
现有实现不受影响）；`rgpui-windows` 新增 `BorrowedTextureVideoProducer`——构造时不建设备，
只在 `Window::with_render_device` 回调里 downcast `WindowsRenderDevice`，用借到的 D3D11 设备
建 3 张普通（不带 `MISC_SHARED`）BGRA8 纹理轮转，CPU 写彩条像素后产出 `new_local_texture` 帧。
同设备同上下文命令有序，无需跨设备 `Flush()` / fence；按设备原始指针检测换卡并整批重建槽位，
类型不匹配 / 建纹理失败均返回 `None` 沿用上一帧，不 panic。
showcase `video_texture_borrowed` demo 用自定义元素在 paint 期借设备取帧并 `paint_surface`，
持续刷新由 `request_animation_frame` + `PlaybackClock` 墙钟节拍控制，不再依赖异步 tick。

验证：`cargo test -p rgpui-windows --lib --offline borrowed_device_producer -- --nocapture`
两条 WARP 测试真执行通过——`borrowed_device_producer_emits_local_texture_with_real_pixels`
断言 local 标志、非空指针、无设备 / 错误类型均返回 `None`，并从生产者纹理读回橙色 BGRA
`(50,150,245,255)`（不是黑 / 白填充）；`borrowed_device_producer_rebuilds_when_device_changes`
换第二设备后断言纹理指针变化、设备指针更新，并从**产出帧的 local 指针**读回同一橙色。
后者最初误读轮转前的槽 0 得到 `(0,0,0,0)` 而失败，改为按帧指针读回才通过——这恰好证明
帧描述里的指针指向刚写的那张纹理，而不是碰巧读到旧槽位。
`borrowed_device_producer_frame_draws_through_local_fastpath` 端到端通过：producer 产出的
local 帧交给 `draw_surfaces` 后读回非清屏黑（若误走 legacy `OpenSharedResource` 则必然读回黑）；
legacy `shared_texture_surface_imports_and_draws` 继续通过，向后兼容未破坏。

剩余缺口：macOS `MTLDevice` / Web / Android 的设备借出实现，以及真实解码器线程（S7），均判定不做（见「已判定不做」）；Linux wgpu device 借出已落地。

#### S5 设备身份与枚举（2026-12-12）

核心定义 `GpuDeviceId`（Windows LUID `(low, high)` / Linux DRM render node `(major, minor)` / `Unknown`），
刻意**不含名字**——同名 OEM 卡、驱动改名、多语言都会让名字失准。`GpuDeviceInfo` 只带身份 +
`is_software_emulated`（建窗前能力谓词的廉价字段），`GpuSpecs.device_id` 记录窗口实际用的卡身份。
`Platform::available_gpus()` 默认返回空列表：离屏 / 测试 / 未接入平台按「无候选、用默认设备」降级。

Windows：`enumerate_gpus()` 用 `DXGI_ADAPTER_DESC1::AdapterLuid` 取身份、`DXGI_ADAPTER_FLAG_SOFTWARE`
取软件标记；`WindowsPlatform::available_gpus()` 转发，`GpuSpecs.device_id` 填真实 LUID。
验证：`enumerated_gpu_ids_are_stable_and_known` 断言两次枚举身份与软件标记完全一致（强反证：用名字 /
不稳定值会失败），`software_adapters_are_marked` 断言 WARP 被标记为 software。

2026-12-13 真机补强：`hardware_gpu_selection_matches_enumerated_luid` 在双硬件 GPU
（NVIDIA 1050 Ti LUID 57821 + Intel UHD 630 LUID 56698）上按枚举 LUID 在指定 adapter
建 D3D11 设备，反查 `IDXGIDevice::GetAdapter` 身份与选中卡一致、两卡身份不同——证明
「按 `GpuDeviceId` 选卡」的底层机制在真机成立（此前只验枚举稳定性，未验按身份建设备）。

2026-12-14：建窗前谓词选卡已落地（API + Windows 实现）。

- 核心 `rgpui.rs` 新增 `GpuSelection`：`Default` / `PreferHardware` /
  `PreferSoftware` / `ById(GpuDeviceId)` / `Predicate(Arc<dyn Fn(&GpuDeviceInfo)->bool>)`，
  `select(&[GpuDeviceInfo]) -> Option<GpuDeviceId>` 是纯逻辑、只用廉价字段筛，
  筛不中返回 `None` 走默认设备（不阻断应用启动）。
- 入口：`rgpui_platform::application_with_gpu_selection(sel)` /
  `headless_with_gpu_selection(sel)`；非 Windows 平台忽略策略走默认降级。
- Windows：`WindowsPlatform::new_with_selection` → `DirectXDevices::new_with_selection`
  → `get_adapter(factory, debug, target)`。目标身份从 `enumerate_gpus()` 筛出，
  按 `LUID (low, high)` 匹配 adapter，匹配上才建设备（能力查询后置），
  建设备失败或筛不中则降级默认遍历。设备在建平台时确定（早于任何 `open_window`），
  所以策略必须在 `application` 构造时注入。选卡策略随 `DirectXDevices` 保存，
  设备丢失恢复走 `recreate()` 复用同一策略（谓词是只读廉价字段的纯函数），
  避免应用选的硬件卡被重置成默认设备。
- 验证：7 个纯逻辑单测（集成测试 `tests/gpu_selection.rs`）覆盖默认/硬件/软件/
  精确 id/自定义谓词/Unknown 跳过/Debug；`cargo clippy --workspace --all-targets -D warnings` 全绿。
  按 LUID 在指定 adapter 建设备的底层机制由 `hardware_gpu_selection_matches_enumerated_luid`
  真机覆盖（见上），本次谓词选卡与之同一条 `get_adapter` 路径。

剩余缺口：macOS registry ID / wgpu 跨后端身份（保持 `Unknown`，传策略无效果）；多 GPU 真机上按
`PreferHardware` / `ById` 端到端建窗——均判定不做（见「已判定不做」）；Linux render node 已落地。

#### S10 GPU 测试的 WARP 辅助与可观测跳过（2026-12-13）

Windows 侧三处依赖 WARP 的单测（`render_device` / `shared_texture_producer` / `directx_devices`）
过去各复制一份设备创建代码，且建不出 WARP 时静默 `return`——报告显示 pass 却什么都没验证，
正是 A2 收据「skipped 不得冒充 verified」要防的。本轮：
- 新增 `gpu_test_support`：WARP 创建统一复用生产函数 `create_warp_device`（唯一入口，消除重复
  D3D11 调用）；提供 `warp_device` / `warp_device_or_skip` / `skip_if_no_gpu` / `report_skip`。
- 三处测试的静默 `return` 全部改为带测试名的 `[gpu-test] SKIP <名字>: <理由>` 日志，`--nocapture`
  下可观测；`cross_device_readback` 第二设备的 `expect` 也改为可观测跳过。
- 验证：43 个 Windows 单测全过（本机 WARP 可用，跳过分支未触发，测试真正执行）。

2026-12-14（本地改动，部分）：开始做 Cargo feature 门控（Windows 侧）。
- `rgpui-windows` 新增 `gpu-tests` feature（默认不启用）；`gpu_test_support` 仅在 `test + gpu-tests` 下编译。
- 已门控：`directx_devices` 测试模块整体、`shared_texture_producer` 的 5 个 GPU 依赖测试（保留不依赖 GPU 的 `producer_rejects_zero_size`）、`render_device` 的 WARP 依赖测试。
- CI：Windows job 改为 `cargo test --workspace --features rgpui-windows/gpu-tests`；非 Windows 仍普通 `cargo test --workspace`。
- 本地验证：`cargo check -p rgpui-windows --lib --tests`（不带 feature）与 `--features gpu-tests` 均通过。
- 当时未收口：`directx_renderer`/`directx_atlas` 等静默 `return` 的 WARP/GPU 依赖测试未纳入 `gpu-tests`（其后已收口）；lavapipe 侧同类辅助、producer demo 拆独立 crate 判定不做（见「已判定不做」）。

2026-12-15：Windows 侧剩余的静默 `return` WARP 测试已全部收口进 `gpu-tests`：
- `directx_renderer::readback_tests` 整模块改为 `#[cfg(all(test, feature = "gpu-tests"))]`，
  删掉本地 `create_warp_device` 副本，12 条 GPU 测试统一走 `gpu_test_support::warp_device_or_skip("<测试名>")`；
  唯一不依赖 GPU 的 `shared_texture_frame_local_flag_is_explicit` 拆到独立 `#[cfg(test)]` 模块，默认配置下仍会跑。
- `directx_atlas::tests`、`fast::partial::tests::canvas_control_flow_whole_change_and_no_change` 同样门控并接
  `warp_device_or_skip`；随之只在 GPU 测试里用到的辅助（`create_offscreen_render_target` / `read_render_target` /
  `Partial::forced_on` / `CountingDrawer`）按 `feature = "gpu-tests"` 收窄 cfg，避免默认配置出现 dead_code 警告。
- 验证：`cargo clippy -p rgpui-windows --all-targets -- -D warnings` 在带与不带 `gpu-tests` 两种配置下均通过；
  默认配置 27 条测试通过（含纯逻辑的 local 标志测试）；`--features gpu-tests` 串行 52/52 通过（跳过环境相关的
  `test_clipboard`），`--nocapture` 确认 12 条 readback、atlas 与 partial 的 WARP 测试真实执行，仅两条需要双硬件 GPU 的
  真机测试按预期打印 `[gpu-test] SKIP`。
- 剩余项：Linux lavapipe 侧同类辅助、producer demo 拆独立 crate，均判定不做（见「已判定不做」）。

#### S2/S3③/S5/S10 Linux 补口（2026-12-16）

- S2（Linux）：`rgpui-wgpu` 新增 `WgpuRenderDevice`（`Arc<wgpu::Device>` + `Arc<wgpu::Queue>`）与 `WgpuRenderer::borrowed_render_device()`；X11/Wayland `PlatformWindow::with_render_device` 返回真实句柄（busy/未初始化时返回可恢复错误，不 panic）。本轮补上 **wgpu 同设备 surface 消费者与生产者 seam**：核心新增 `WgpuTextureFrame` / `SurfaceSource::WgpuTexture`（类型擦除 `Arc<dyn Any + Send + Sync>` 承载 `wgpu::Texture`，保持核心不依赖 wgpu；跨平台可用）；wgpu 渲染器新增 RGBA surface 着色器/管线与 `draw_surfaces`，真正采样同设备纹理（不再把 surfaces 全部跳过）；`rgpui-wgpu` 新增 Linux `BorrowedWgpuTextureProducer`（借 `WgpuRenderDevice` 在同设备建纹理、CPU 写滚动彩条、按 `PlaybackClock` 出帧，产出 `WgpuTextureFrame`）。端到端验证：`same_device_wgpu_texture_surface_renders_red_pixels`（同设备纹理→PaintSurface→读回红色）与 `borrowed_device_producer_*` 3 条（借设备产帧并渲染出定位色块、暂停不出帧、设备变化后重建槽位仍可渲染）均真实通过；若 surfaces 仍被跳过/链路未接通会读回透明/黑色。GUI demo 代码已落地：`cargo run -p showcase --bin media_gallery -- video_texture_borrowed` 在 Linux 走 `BorrowedWgpuTextureProducer`（paint 期借设备），Linux 编译通过；2026-12-16 本机（真机，X11 `DISPLAY=:12.0`）实跑截图冒烟：窗口存活、截图中出现彩条色块（红/绿色带像素）；间隔 2s 两次截图中间区域 54769/518400 像素变化（哈希不同），证明动画帧持续更新、借设备→WgpuTexture→wgpu 采样链路在真实窗口路径可见。Wayland 会话/其他 GPU 组合仍未实测（本机会话为 X11）。
- S3③（Linux dma-buf import）：wgpu 渲染器在 `Surfaces` 批次里对 Linux `DmaBuf` 尝试 Vulkan HAL 导入（`wgpu-hal` `texture_from_dmabuf_fd`，单平面 RGBA8/BGRA8，`dup(fd)` 保留生产者所有权，像素零拷贝）；不支持/失败时**可观测降级**（计数 + 首次 `log::warn`，不 panic、不拖垮整帧）。NV12/P010/I420 多平面导入、Linux NV12 YUV 绘制管线、真实 dmabuf（GBM/VA-API）端到端验收判定不做（见「已判定不做」）。
- S5（Linux）：`rgpui-wgpu::enumerate_gpus()` 枚举 wgpu Vulkan/GL 适配器并映射为 `GpuDeviceInfo`；Linux 通过 `/sys/class/drm` + `/dev/dri`（优先 `renderD*`，无则回退 `card*`）按 PCI vendor/device 推导 `GpuDeviceId::LinuxRenderNode`（无稳定身份则 `Unknown` 降级）。`rgpui-linux` 实现 `Platform::available_gpus()`，并把 `GpuSelection` 透传到 wgpu 选卡（身份精确匹配优先，Unknown 时按软件/硬件/谓词回退）。`WgpuContext`/`WgpuRenderer::gpu_specs()` 上报真实 `device_id`。
- S10（Linux）：新增 `rgpui-wgpu` `gpu_test_support::headless_renderer_or_skip`（失败打印 `[gpu-test] SKIP ...`，不静默 return）；新增 `enumerate_gpus_does_not_panic` 与 `headless_render_smoke_or_observable_skip`（`--features test-support`）。本机实测：`cargo test -p rgpui-wgpu --features test-support --offline --lib` 通过（smoke 实际执行通过）。
- 剩余项（判定不做，见「已判定不做」）：S3③ 多平面/NV12 dmabuf 导入与真实 dmabuf 端到端验收；无 `/dev/dri/renderD*` 机器的 render-node 身份覆盖；producer demo 拆分；Wayland/X11 真机 GPU 选卡/设备借出端到端实测。

S9 的「接 `rgpui scene` 截图」半边已落地并实测：`cargo run -p rgpui-tooling --bin
scene_tool_demo -- --scene hello --snap out.png --tree out.json` 跑通，PNG 解码后颜色与 demo
定义精确吻合（背景 `#f7f7f7`、标题 `#222`、正文 `#555`、按钮描边 `#e5e5e5`），证明
`WgpuHeadlessRenderer` → `PlatformHeadlessRenderer` → `capture_screenshot` 这条无头链路真正产出画面。
同时修掉截图链路里 `WgpuHeadlessRenderer::new(...).ok()` 吞错误的写法：无 GPU 时原先只报泛泛的
「no HeadlessRenderer configured」，现在带根因显式失败。

S9 剩余的一半——真正的 guest 模式（宿主控帧、renderer 不跨线程、只把 shareable surface
句柄交给宿主而不在框架内回读像素）——属平台侧，判定不做（见「已判定不做」）。

### AI 编码护栏（2026-12-12）

只取对「agent 写代码」有增量的部分，脚手架 / 非 Rust 迁移 / GPU GUI 模板不做。

| ID | 事项 | 本地对应 | 优先级 | 状态 |
|---|---|---|---|---|
| A1 | 即时反模式扫描（不编译、只看 git 改动）：`scripts/agent-audit.py` 覆盖无理由 `#[allow]` / 宽 lint 组、空话 `SAFETY`、`let _ =` 静默丢错、async 阻塞、锁跨 `.await`、无界 channel、裸 bool 参数、clone 密度、`dbg!` / `todo!` / `unimplemented!` 残留 | `scripts/agent-audit.py` + `AGENTS.md` | P1 | ✅ |
| A2 | 验证收据：本地门禁产出 `receipt.json`（git head / rustc / lock hash / verified / failed / degraded / skipped / waivers / unsafe+FFI+asm 计数），对比 base/head 回归即失败；degraded 不得冒充通过 | `scripts/verify-receipt.py` + `ci.yml` + `AGENTS.md` + `scripts/receipt-waivers.json` | P2 | ✅ |
| A3 | 证据链闭环：稳定 case_id + source_hash 锚定 finding；诊断 JSON 区分事实与推断，必带反证与复现；人工批准 diff；verify 分别看 `case_gone` 与 `audit_rule_cleared`——匹配行消失不等于修好 | `AGENTS.md` + `scripts/diagnosis-template.json` | P2 | ✅ |
| A4 | 机器可读的锁定决策：`AGENTS.md` 增「锁定口径」表（版本分支 / clippy 口径 / 格式 / 核心禁 panic / allow 规则 / 测试范围 / 离线依赖），开工直接照表 | `AGENTS.md` | P3 | ✅ |
| A6 | 工程体检按需接入：`deps` 查重复 crate / 未 pin git 依赖 / offline audit、`timings` 聚合 workspace 慢 crate、`clean` 管 `./target` 膨胀 | `scripts/project-health.py` | P3 | ✅ |

说明：生产代码禁 `unwrap` / `expect` / `panic!`、unsafe 写 `// SAFETY:`、allow 写理由、诚实报告验证结果这几条咱们 `AGENTS.md` 已有，不重复立项；A1 只补 clippy 目前看不见的 agent 行为模式。

#### A2 落地说明

`scripts/verify-receipt.py`（纯标准库，与 `agent-audit.py` 同风格）把真实门禁结果固化为
`receipt.json`（gitignore 的本地产物）：`emit --profile quick|full` 分别跑
fmt + agent-audit + guards 与再加 clippy + 核心三包测试；收据含 git head/分支/脏工作区、
rustc/cargo 版本、各 `Cargo.lock` sha256、逐项状态、`unsafe`/FFI/`asm` 启发式计数。
状态语义严格区分：`degraded`（退出 0 但覆盖不全，如 agent-audit 有 warn）绝不并入
`verified`，`--strict` 下 failed/degraded 都失败，`skipped` 必须写理由。
`emit --base <receipt>` / `compare` 做回归拦截：base 里 verified 的检查在 head 里变成
failed/degraded/skipped 或消失即失败——「这是一份门禁自身的证据链，匹配行消失不等于修好」。
waiver 只豁免「base 未豁免、head 新写理由」的降级，持久化在 `scripts/receipt-waivers.json`。
`selftest` 为不依赖 cargo 的纯逻辑自测（状态语义、回归、waiver、注释清除）。
fmt 检查逐 crate 跑并跳过 rgpui-linux，与 CI hygiene 口径一致（stable rustfmt 解析不了它的 2024 语法）。
CI 的 hygiene job 跑 `selftest` + `emit --profile quick --strict` 并把收据上传 artifact
（quick 平台无关、无需系统库；full 的 clippy `--workspace` 依赖 webview/gtk，由 check job 三平台矩阵覆盖），
供 PR 的 base 侧下载后比对；不在 CI 里做跨 event 的 base/head 对比（事件里没有稳定的 base 收据来源，硬接会脆）。

#### A3 落地说明

`AGENTS.md` 新增「证据链闭环」章节，落地为纯工作流约定 + 可复制的诊断 JSON 模板
（`scripts/diagnosis-template.json`，合法 JSON，`_usage` / `_status_values` 等下划线字段是填写提示）。
方法论文案取自 `docs/linux-platform-audit.md` §3 的误诊复盘（证据链完整但结论错：poll 超时是
结果被当证据、因果倒置；`strings` 命中只证明代码存在不证明执行；换 X server 一致只排除 WM），
核心原则「匹配行出现不等于执行，匹配行消失不等于修好」。
约定四步：① 每个 finding 用稳定 `case_id` + 源码内容 `source_hash`（非行号）锚定；
② 诊断 JSON 的 `facts`（带 evidence）与 `inferences`（带 `from_facts`）严格分离，`falsifier`
（反证判据）与 `reproduction` 必填，写不出反证的根因视为没诊断完；
③ AI 生成 diff 不自动应用/提交，人工确认后才落地，插桩诊断代码验证后回滚；
④ verify 分开报 `audit_rule_cleared`（锚点仍在、原样覆盖下规则不再命中）与
`case_gone`（锚点/匹配行消失——不等于修好，须重新锚定），后者不计入修复通过数。
与 A2 收据「检查消失不等于修好」同一哲学；纯文档项，不引入脚本/CI 依赖，避免 A2 那类环境脆弱性。

#### A6 落地说明

`scripts/project-health.py`（纯标准库，与 A1/A2 同风格，按需手动跑）：
- `deps`：用 `tomllib` 扫根 + 全部 workspace members 的 manifest，查① 未 pin 的 git 依赖
  （须 `rev`/`tag`，`branch` 不算）、② 绕过 `workspace.dependencies` 写死版本/来源、
  ③ 同一 crate 的版本漂移；再用 `cargo metadata --offline --locked --no-deps` 验证锁文件
  可离线解析，并核对 `Cargo.lock` 里 git 源 pin 到 40 位 commit。error 退出 1，warning 只提示，
  `--strict` 让任何 finding 都退出 1。当前仓库 0 error / 12 warning（CLI 与几个示例写死版本）。
- `timings`：聚合 `cargo build --timings` 的 `cargo-timing-*.json`，同名 crate 累加耗时排序，
  定位慢 crate；无数据时提示先生成。
- `clean`：只读报告 `./target` 各构建目录占用；真正清理须显式 `--apply`，且一律走
  `cargo clean`（`--package` / `--profile` / `--all`）或只删旧计时 JSON（保留最新一份），
  不直接递归删目录。
- `selftest`：不读仓库、不跑 cargo 的纯逻辑自测。

刻意不进 CI：A6 是「按需体检」，git 依赖/版本漂移是人工判断项，塞进 hygiene job 只会重蹈
A2 初版 full profile 那种环境脆弱性；需要时本地跑一次即可。

### 多端自适应组件（2026-12-12）

目标：一套组件、一份业务代码，按窗口尺寸 / 输入方式 / 平台风格做少量切换，覆盖移动端、桌面端、Web WASM；不另建移动端组件库。

| ID | 事项 | 本地对应 | 优先级 | 状态 |
|---|---|---|---|---|
| M1 | 运行时 `WindowSizeClass` / `FormFactor`：由 `window.viewport_size()`（逻辑像素）统一断点（compact < 600 / medium 600–839 / expanded ≥ 840），支持覆盖；替代组件里散落的 `IS_MOBILE` 布局判断 | `mobile.rs`、`window.rs`、新 `layout/size_class.rs` | P0 | ✅ |
| M2 | 共享 `NavDestination`（id / icon / label / badge / enabled）：底栏、rail、drawer、`Sidebar` 共用一份数据源，平台切换只换呈现不换状态 | `components/bottom_nav.rs`、新 `components/nav.rs` | P0 | ✅ |
| M3 | `AppShell` / `Scaffold` 应用壳：slots = 顶栏 + 导航 + 内容 + FAB + 浮层；compact 底栏 / medium rail / expanded drawer，内容区 `max_w` 限宽并吃安全区 | 新 `components/app_shell.rs`，复用 `bottom_nav` / `drawer_navigation` / `fab` | P0 | ✅ |
| M4 | 统一 `AppBar`：leading / title / actions / 可选 bottom bar，顶部安全区内缩；宽屏可与 `TitleBar` 合并（拖拽区 + 窗口按钮），移动端与 WASM 不画原生窗口控件 | 新 `components/app_bar.rs` + `title_bar/` | P0 | ✅ |
| M5 | 补 `NavRail` / 常驻 `NavDrawer`：与 `BottomNav` 同协议，支持 hover / 键盘焦点 / 选中态；medium 用 rail，expanded 用 drawer | 新 `components/nav_rail.rs` + `drawer_navigation.rs` | P1 | ✅ |
| M6 | 自适应浮层：compact 用 bottom sheet / action sheet，宽屏用居中 dialog；`Toast` / `SnackBar` 位置随尺寸与安全区变化，内容模型复用 | `dialog/`、`components/bottom_sheet.rs`、`elements/toast.rs` | P1 | ✅ |
| M7 | 视觉风格层：Material / Cupertino 两套 token 由主题 + 平台选择（iOS/macOS 默认 Cupertino，其余 Material，可显式覆盖），同组件不同度量与形状，不复制组件树 | `theme/`、`mobile.rs` 常量、`elements/{button,switch,slider}` | P1 | ✅ |
| M8 | 运行时输入形态 `InputModality`（touch / mouse / keyboard）：按最近事件更新；有触摸时即使编译目标非移动端也走 44pt 命中区，替掉编译期 `HAS_HOVER` 的布局含义 | `mobile.rs`、`window.rs`、`interactive.rs` | P1 | ✅ |
| M9 | Web WASM 壳适配：去掉原生窗口按钮 / 菜单假设，处理浏览器缩放、指针坐标、快捷键冲突；一个示例同一份源码跑 Android / iOS / 桌面 / wasm | `examples/` + `docs/rgpui-docs/` | P2 | ✅ |
| M10 | 文档口径更新：`10-component-picker.md` 增加「应用壳 / 导航 / 浮层」按意图选择；`12-touch-first.md` 从「移动端专属」改成「按尺寸与输入形态自适应」 | `docs/rgpui-book/` | P2 | ✅ |

落地口径：断点按**窗口可用宽度**而不是设备类型取（多窗口 / 浏览器缩放会改变宽度）；`IS_MOBILE` 只保留给确实与编译目标绑定的能力（如系统栏、平台 API），不再决定布局。M1–M10 全部落地：`layout/size_class.rs`（档位）、`components/{nav,nav_rail,app_bar,app_shell,adaptive_modal}.rs`（壳与导航）、`mobile.rs`（输入形态 + 命中区）、`theme/style_family.rs`（Material / Cupertino），示例 `examples/mobile_lab` 已用 `AppShell` 跑同一份源码。

### 新增候选（2026-12-10）

| ID | 事项 | 本地对应 | 优先级 | 状态 |
|---|---|---|---|---|
| C1 | X11 `window_min_size` 转 device pixels | `crates/rgpui-linux/src/linux/x11/window.rs` | P1 | ✅ |
| C2 | Windows 用真实 frame offset 定位窗口 | `crates/rgpui-windows/src/window.rs` | P1 | ✅ |
| C3 | Wayland layer-shell 零尺寸按轴独立解析 | `crates/rgpui-linux/src/linux/wayland/window.rs` | P2 | ✅ |
| C4 | Android system chrome 切 UI 线程 + retry/resume rearm | `crates/rgpui-android/src/bridge.rs` | P1 | ✅ |
| C5 | Android A11y 加固：root bounds / clients_changed / 异常详情 | `crates/rgpui-android/src/window.rs` | P2 | ✅ |
| C6 | `cmd/ctrl` 快捷键不切换键盘输入模态 | `crates/rgpui/src/window.rs` | P2 | ✅ |
| C7 | 点击/释放不重绘全窗 | `crates/rgpui/src/elements/div.rs` + `fast/press.rs` | P3 | ✅ |
| C8 | headless 时释放 GPU context | `rgpui scene` / GPU context 生命周期 | P3 | ✅（截图后显式释放 + trace 锚点，见下） |
| C9 | DirectWrite 启动跳过系统字体同步刷新 | `crates/rgpui-windows/src/direct_write.rs` | P1 | ✅ |
| C10 | 自定义标题栏 caption button 优先于顶部 resize band | `crates/rgpui-windows/src/events.rs` | P1 | ✅ |
| C11 | `ListState` 高度提示 + Android list scroll layers/texture strips | list / layers / wgpu | P3 | ✅* |
| C12 | cached view 的 a11y 丢失与 deferred 旧帧 range 复用 | cached view / a11y / Scene replay | P2 | ✅* |
| C13 | 嵌套滚动的 cross-axis delta / axis lock | `list` / `div` 滚动 | P2 | ✅ |
| C14 | `request_attention`（X11 urgency / Windows flash / macOS bounce） | Platform trait + 三端实现 | P3 | ✅ |
| C15 | 组件缺口：Stepper / LiveRegion / 通用 Settings / Speech / TouchSelection | `crates/rgpui/src/` | P3 | ✅（全部落地） |
| C16 | 组件候选：controlled Sortable / 音频组件 / Blocks 区块组合 | 组件库 | P3 | ✅（controlled Sortable / LevelMeter / Knob / Fader / Mixer / Blocks 全部落地） |
| C17 | Windows 子进程树清理 parity：`Child` 用 Job Object 替代进程组 | `crates/rgpui/src/util/process.rs` | P2 | ✅（Job Object + KILL_ON_JOB_CLOSE + 两条 Win32 单测，见下） |

说明：

- C1：X11 `WM_NORMAL_HINTS` 收 device pixels；已抽 `size_hint_pixels` 统一换算 min/max，补
  1/1.5/2 单测。本环境无 Linux 桌面 target，单测由 Linux CI 编译运行。
- C2：已用 `ClientToScreen(client_origin) - GetWindowRect` 记录真实左/上/右/下厚度，非对称偏移
  走 `calculate_window_rect` / `calculate_client_rect`；失败回退对半分。补 2 条 Windows 单测，
  本机 `cargo test -p rgpui-windows --lib window::tests` 通过；未做多 DPI 实机测量。
- C3：layer-shell 记录最近一次 `set_size` 请求，configure 时按轴解析：显式尺寸优先，0 取合成器
  建议，双方都为 0 保留当前尺寸；`resize` 更新请求后等 configure，不再直接改 drawable。补 3 条
  纯逻辑单测，由 Linux CI 编译运行。
- C4：`set_system_chrome` 已改为 `run_on_java_main_thread` 投递；引入 applied/pending/
  retry_on_resume 三态，最多 2 次延迟重试，resume 重排、TermWindow 重置。Android 目标交叉检查
  通过；待真机回归状态栏/导航栏表现。
- C5：无障碍根节点补窗口物理尺寸；Java 侧把 `AccessibilityManager` 连接状态转给 native，
  断开时停构建树、重连时恢复；初始化失败打印 pending 异常的 cause/suppressed。Android 目标
  交叉检查与 Java 编译通过；待真机回归 TalkBack/Appium。
- C6：抽 `input_modality_for`，`cmd/ctrl` 组合保持原模态，`shift/alt` 与 AltGr 仍按键盘输入；
  补 2 条单测，本机 core/Windows 测试通过。
- C7：点击/释放原先在 `div.rs` 三处调 `window.refresh()`，置 `refreshing` 旗令本帧所有 view
  跳过 retained 复用（`view.rs` 复用门）。本轮实现：新增 `fast/press.rs`——
  `ActiveRedraw` 仅对带 `active`/`group_active` 样式的元素用 `cx.notify(current_view)` 局部重绘
  （本地 `mark_view_dirty` 沿祖先链标记，等价于上游子树失效），无 active 样式的点击零重绘；
  `resync_hover_on_release` 在释放捕获阶段补一次 hover 通知，替代原先靠重绘恢复 hover 的副作用。
  没有引入上游那套 retained 基础设施，利用本地已有的 view 级 dirty 机制即可。
  回归：`fast/tests/press.rs` 两个测试断言点击路径不置 `refreshing` 旗（负向验证：加回 refresh
  即失败）；`div.rs` 的 `hover_resumes_after_release_without_a_full_window_redraw` 验证 hover 恢复。
- C8：此前只有 `WgpuRenderer::destroy()`（Android surface 销毁路径调用）与无 surface 的
  `wgpu_headless.rs`，但 headless 截图链路没有显式释放调用点——GPU context 只靠
  `cx drop → app.shutdown() → windows.clear()` 的隐式 drop 释放，无可观测时点。本轮补齐显式契约：
  `PlatformHeadlessRenderer::destroy_gpu_context()`（默认空实现，兼容其他实现）、
  `PlatformWindow::release_headless_renderer()`（仅测试/测试支持门控）、`Window` /
  `HeadlessAppContext::release_headless_renderer()` 转发，`rgpui-tooling::run()` 在拿到像素后调用，
  并在 trace 里写 `gpu_context_released` 锚点。wgpu 侧 `WgpuHeadlessRenderer` 覆写：
  `atlas.clear()` 清离屏纹理 + `WgpuRenderer::destroy()` take 掉 device/queue/pipelines；加
  `gpu_context_released` 标志，释放后再渲染返回可恢复错误而不是在已 take 的资源上 panic，
  释放方法幂等。单测 `destroy_gpu_context_is_idempotent_and_blocks_rendering` 覆盖；诊断 JSON
  见 `scripts/diagnosis-c8-headless-gpu-release.json`。图集自身持有的 device Arc 随窗口 drop 释放，
  属于已知边界，不属于「renderer 侧主动释放」范围。
- C9：启动改用 `GetSystemFontCollection(false, ..., false)`，避免 Font Cache 同步重扫；字体选择
  miss 后仍用 `true` 重试替换集合。冷启动收益未量化。
- C10：命中测试把 caption button 从 `drag_area` 中拆出并优先于 resize band，系统标题栏仍走原
  `control_area` 返回。待窗口实机回归顶部关闭/最大化按钮。
- C11：`ListState::with_uniform_item_height` / `reset_with_uniform_height` / `measure_all`
  已实现并有单测，核心高度提示完成（标记 ✅）。Android list scroll layers / texture strips
  仍未默认开启——低端 GLES 有收益但 Vulkan 有回退，需实测再定，保留为子项。
- C12：本轮核查确认本地已修复并回归。`deferred.rs` 有
  `test_nested_deferred_draws_with_reused_views`，专门覆盖「deferred 内 cached 子树复用旧帧
  prepaint/paint range 导致分发树 panic」（含二次复用与自身在复用帧中记录的 range）；
  `window.rs::reuse_subtree` 经 `refresh_node_id` 刷新复用子树的 dispatch/a11y 节点 id，
  cached view 的 a11y 子控件不会丢（标 ✅）。仅 native Android 侧 TalkBack 真机未单独回归（✅*）。
- C13：本轮核查确认本地已实现并有回归测试。`scrollable_mask.rs` 的滚轮监听在捕获阶段注册，
  先于祖先 `list` 的冒泡监听消费触控板手势；`ongoing_scroll.filter` 把手势锁定到起始轴；
  测试覆盖水平主导留在区域 / 垂直主导冒泡给 list / 滚动后覆盖视口 / 边缘陷阱
  （`horizontal_scroll_area_in_list_*`、`traps_wheel_at_edge`）。cross-axis delta 已正确处理（标 ✅）。
- C14：核心 `PlatformWindow::request_attention` / `Window::request_attention` 通用 API 已就位；
  X11（`WM_HINTS` urgency）、macOS（`NSApplication.requestUserAttention`）此前已实现，本轮补齐
  Windows（`FlashWindowEx` 闪烁一次，已激活时跳过）；Wayland 无对应协议走默认空操作。
- C15：`Stepper` 已实现：无状态值由父持有，`on_change` 回传按 `step` 增减并钳制到 `[min, max]`
  的结果；带 `SpinButton` 角色、`aria_label`、`aria_disabled`，两个按钮各自是 Tab 停靠点，
  可用 Enter/Space 激活，边界与禁用时点击/键盘均不触发回调。`components/stepper.rs` 5 条测试
  覆盖增减钳制、边界、禁用与键盘路径。`LiveRegion` 也已实现：`LiveRegionState` 持有消息与
  紧急程度，稳定节点 ID 原地上更新；礼貌模式为 `Status`/`Polite`，紧急模式为 `Alert`/`Assertive`，
  默认视觉隐藏但仍进无障碍树，`visible(true)` 可显示。2 条测试直接检查无障碍树里的角色、
  `aria-live` 与标签。`Settings` 骨架也已实现：`SettingsList`（竖排分区 + 可选 `max_width`）→
  `SettingsSection`（卡片：标题、说明、行、脚注，行间自动加 1px 分隔线，`Group` + 标题作
  `aria_label`）→ `SettingsRow`（左侧标题/说明 + 右侧控件；可整行点击的跳转类设置项会成为
  Tab 停靠点，支持 Enter/Space 与 `Click` 无障碍动作，禁用时变灰且不响应点击/键盘）。
  5 条测试覆盖无障碍标签与说明、控件排在标题右侧、点击与回车回调、禁用行不响应、`max_width` 生效。
  `SpeechInput` 也已实现：只做「按钮 + 状态机 + 文本呈现」，录音与识别由外部通过
  `on_start`/`on_stop` 回调接入、结果写回 `SpeechState`（`start → set_interim → stop → commit`，
  另有 `fail`/`cancel`/`reset`）；按钮带 `Role::Button` + `aria_toggled`，Enter/Space 切换、
  Esc 取消，聆听时挂 `PulseIndicator`。6 条测试覆盖状态流转、非法期临时结果忽略、
  失败保留已确认文本、点击与键盘切换、无障碍 `toggled`。
  独立 `TouchSelection` 也已实现：双游标手柄（`Role::Slider`，可拖动/可聚焦）+ 浮动操作菜单
  （`Role::Menu`，复制/剪切/粘贴/全选为 `MenuItem`），不耦合 `input_ui`；手柄拖动把新指针
  位置经 `on_handle_drag` 交给宿主按文本布局换算偏移，菜单动作经 `on_action` 上报。
  `TouchSelectionState` 的选择区间规范化并钳制到文本长度，全选/清空/拖动端状态都有覆盖。
  9 条测试覆盖钳制、长度收缩、全选、拖动端跟踪、菜单点击、角色、无选择不显菜单与真实拖拽。
- C16：controlled `Sortable` 已在 `SortableListState::controlled(true)` + `on_move_request` 落地：
  拖拽与 Alt+方向键只发 `from/to`，由父组件决定是否应用新顺序；非受控模式保持原语义。
  键盘重排通过 `keyboard_reorder(true)` 开启，条目是 Tab 停靠点并带 `ListItem` 角色与可配置
  `item_label`；3 条新测试覆盖受控请求、边界与非受控更新。
  `LevelMeter` 已实现：分段电平 + 峰值保持/回落 + 粘滞削波标志，`Role::Meter` 暴露百分比与方向，
  当前电平等于峰值时不回落；4 条测试覆盖钳制/削波、保持回落与无障碍树。
  `Knob` 已实现：垂直拖动（180px 覆盖全量程）与方向键/PageUp/PageDown/Home/End 改值，
  值按 `step` 量化并钳制；`Role::Slider` 暴露数值、范围与步长，带增减无障碍动作；
  4 条测试覆盖量化钳制、键盘、拖拽与无障碍树。
  `Fader` 已实现：竖向（向上增大）/ 横向（向右增大）两种方向，拖动按「轨道长度覆盖全量程」
  换算，长行程推子能做出比旋钮更细的调节；同样支持方向键/PageUp/PageDown/Home/End 与
  `Role::Slider`（含 `aria_orientation`）和增减无障碍动作，另提供 `set_fraction` 便于程序化赋值；
  5 条测试覆盖量化钳制、键盘、无障碍树与两个方向的拖拽换算。
  `Mixer` 已实现：一条通道 = 名字 + 声像旋钮 + 增益推子 + 电平表 + 静音/独奏，
  复用 `Knob` / `Fader` / `LevelMeter` 三个组件而不重写交互；`MixerChannelState` 把增益（-60..=6 dB，
  步长 0.5）、声像（-100..=100）、电平代理到子状态；`Mixer` 按「只要有通道独奏，其余通道压暗」
  排版（规则抽成 `dimmed_flags` 单独单测），静音时推子禁用、名字转灰；静音/独奏按钮带
  `aria_toggled` 与 Enter/Space 激活。  6 条测试覆盖默认值、钳制、切换、压暗规则、点击与无障碍树。
  `Blocks` 区块组合已实现：`PageHeader`（标题按 `Role::Heading` + `aria_level` 暴露，可配说明与
  右侧动作区）、`FeatureGrid` / `FeatureItem`（`grid_cols` 定列，项为 `Group` + 标题/说明）、
  `Callout`（Info/Success/Warning/Danger 四级，左侧色条 + 浅色底，默认不播报，
  `announce(true)` 才设 `aria-live`——Danger 用 Assertive、其余 Polite；无标题时用级别名兜底）。
  7 条测试覆盖标题层级与说明、动作区排布、网格换行、项的无障碍标签、提示条的标签/说明与播报开关。
  演示见 `cargo run -p showcase --bin media_gallery -- audio_console`（四条通道条 + 80ms 定时器
  驱动的模拟电平，可验证拖动、键盘、静音禁用与独奏压暗）与
  `cargo run -p showcase --bin media_gallery -- input_console`（语音按钮的聆听态切换 +
  拖动文本手柄改选区 + 浮动菜单动作）。
  C16 候选至此全部落地。
- C17：`util::process::Child` 的类型文档承诺「所有子进程在进程终止时被杀死」，但只有
  Unix 分支兑现（spawn 时 `setsid` 建新会话、kill 时 `killpg(SIGKILL)`），Windows 分支的
  `spawn` / `kill` 各留一条 `TODO(windows)`，只调 `process.kill()`——直接子进程被杀、
  孙进程残留（CLI 另写的 `taskkill /F /T` 印证此为真实痛点）。本轮用 Windows Job Object
  补齐 parity：`CreateJobObjectW` + `SetInformationJobObject(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)`
  + `OpenProcess(PROCESS_SET_QUOTA|PROCESS_TERMINATE)` + `AssignProcessToJobObject`，作业句柄用
  `OwnedHandle` RAII 持有，`kill` 用 `TerminateJobObject` 终止整棵树（含孙进程），`into_inner`
  交出所有权前先清 KILL_ON_JOB_CLOSE 避免误杀已交出的进程；错误全部走可恢复 `Result`，核心
  crate 无 `unwrap` / `expect`。两条 Win32 单测：`windows_spawn_assigns_process_to_job_object`
  验证直接子进程进入作业、`windows_kill_terminates_every_process_in_job` 枚举作业内 PID 逐个
  确认 kill 后全部退出。反证：临时把 `kill` 改回只调 `process.kill()`，后一条测试如期失败
  （孙进程 PID 仍存活），证明测试非假通过；修复后两条均通过。workspaces 的 windows feature
  白名单加 `Win32_System_JobObjects`。诊断 JSON 见 `scripts/diagnosis-win-child-tree-kill.json`。
  边界：spawn 与 assign 之间有数微秒窗口，窗口内派生的极短命孙进程可能不在作业内；对长驻
  服务进程不影响（派生即继承作业）。

本轮验证：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、
`cargo test -p rgpui --lib window::tests`、`cargo test -p rgpui --lib components::stepper`、`cargo test -p rgpui --lib components::live_region`、
`cargo test -p rgpui --lib components::sortable_list`、`cargo test -p rgpui --lib components::level_meter`、`cargo test -p rgpui --lib components::knob`、
`cargo test -p rgpui --lib components::fader`、`cargo test -p rgpui --lib components::mixer`、
`cargo test -p rgpui --lib components::settings`、
`cargo test -p rgpui --lib components::blocks`、`cargo test -p rgpui --lib components::speech`、
`cargo test -p rgpui --lib components::touch_selection`、
`cargo test -p rgpui-windows --lib -- --test-threads=1`、
`cargo test -p rgpui-android --lib`、`cargo ndk -t arm64-v8a -P 28 check -p rgpui-android`、
Android 示例 `compileDebugJavaWithJavac` 均通过。Windows 全量测试并行执行时，剪贴板用例偶发受
当前环境剪贴板归属影响；串行执行 31/31 通过。Linux 单测由 CI Ubuntu job 编译。

## 已判定不做

### T12 纯 ASCII 单字体快路径（不做）

- 复测：`text_shaping` 1000 行唯一 ASCII 为 1.36–1.44 ms（≈1.39 µs/行），与 T2 基线 1.35 µs/行一致；这是**缓存全 miss** 下的纯排版成本。`WindowTextSystem::shape_line` 按「文本 + 样式」缓存，终端每帧对未变化的行命中的是缓存，快路径的实际收益上限只是「每帧变化行数 × 30%」。
- 语义代价：绕过 `CreateTextLayout` 只能用 `GetDesignGlyphMetrics` 累加 advance，等于放弃 kerning 与连字（P0-2 刚把 DirectWrite 默认的 liga/clig/calt 恢复回来），同时要自行重建 fallback 与字形聚类。
- 验收要求「抽样 1000 行与完整 shaping 逐字节比对」依赖 GPU/COM 的 DirectWrite，CI 矩阵无法执行，只能本地人工比对，回归无保障。
- 结论：收益场景窄、语义风险与维护成本高，标记 —（不实现）。

### 终端与文本管线候选三项（2026-11-04 评估，不做）

1. **终端 prepaint 整屏重排缓存**：12,000 格（60×200）`layout_grid` 实测 0.63–0.69 ms/帧。核对重绘来源后确认收益场景过窄：本 crate 没有光标闪烁定时器（`CursorBlinkingChange` 只在应用切换该设置时发一次），空闲不重绘；`Wakeup`（新输出）与滚动分别改变 `output_revision` / `display_offset`，缓存必然 miss，真正命中的只有选区拖拽、搜索词输入、焦点切换这几类交互突发帧。实现上 `TerminalView::render` 每帧新建 `TerminalElement`，缓存得寄存在视图里跨帧共享，还要在 `set_theme` / `text_style_mut` / 字号变化时失效，并把缓存的 `Vec`（含每行 `String`）复制进元素——为不足 4% 的帧预算引入跨帧状态与失效风险不划算；若将来 profiling 显示拖选帧超预算再重启。
2. **`Terminal::make_content` 的整屏克隆**：每次同步克隆 12,000 个 `Cell` 实测 51 µs；复用 `Vec` 缓冲只省约 0.7 µs（分配占比 <2%），克隆本身才是成本。要真正消除得让渲染直接读网格，会把 alacritty 锁带进 prepaint，暂不划算。
3. **`shape_line_by_hash` 的按哈希缓存**：`try_layout_line_by_hash` / `layout_line_by_hash` 里按内容哈希查找本帧/上帧布局确实是 `iter().find` 的 O(n) 扫描（`FxHashMap` 的键是 `Arc<HashedCacheKey>`，按内容探测只能扫）。但 `crates/` 与 `examples/` 里只有 `shape_line_by_hash` 的定义、没有调用方，不构成热点；等有实际调用时把键换成可借用探测的 `HashedCacheKeyRef` 即可 O(1)。

### 外部 surface 与视频互操作的跨端缺口（2026-12-17 评估，不做）

S1–S10 的可本机落地部分全部完成；以下均为**需特定硬件/会话/上游补丁**的剩余缺口，本机无法闭环或验证，盲改风险高，判定不做。各项的详细背景与既有方案保留在上面的落地记录段落，若将来具备对应环境再据此接手。

- **S2 剩余**：macOS `MTLDevice` / Web / Android 的 paint 期借渲染设备；S7 的真实解码器线程。核心 + Windows + Linux 借出与生产者侧已闭环；三端空编译或需真机解码器。
- **S3 剩余**：NV12/P010/I420 多平面 dma-buf 导入、Linux NV12 YUV 绘制管线、真实 dmabuf（GBM/VA-API）端到端读回/上屏验收。需真实 dmabuf 与读回硬件；Windows 全链路已实测、Linux 单平面可观测降级。
- **S5 剩余**：macOS registry ID、wgpu 跨后端设备身份，及多 GPU 真机按 `PreferHardware` / `ById` 端到端建窗。需 macOS 多 GPU 真机；Windows LUID + Linux render node 已落地，单卡场景不受影响。
- **S9 剩余**：真正的 guest 模式（宿主控帧、renderer 不跨线程、只交 shareable surface 句柄）。属平台侧、需真机；`rgpui scene` 无头截图链路已实测可用。
- **S10 剩余**：producer demo 拆独立 crate、Linux lavapipe 侧同类辅助。收益仅为省 feature 反复重编的构建时间、不增功能，且 CI 刚全绿，改动有回归风险。

## 已完成记录

### 代码复查修正（2026-11-06，复查 #81 / #82）

- `crates/rgpui/src/components/diff.rs`
  - `DiffState::new` 之前只去掉行尾 `\n`：CRLF 文本会把 `\r` 留在行内容里（不可见回车、行号列被撑宽）。改为先剥 `\n` 再剥紧邻的 `\r`，新增 `diff_strips_carriage_return`。
  - `DiffView` 从逐行 `v_flex` 全量渲染改为 `uniform_list`：固定 `line_height` 行高、行内容 `whitespace_nowrap`、`ListHorizontalSizingBehavior::Unconstrained` 横向滚动，满足 AGENTS 检查清单第 13 条的长列表虚拟化约定；元素 ID 带上 `EntityId`，避免多实例共享滚动位置。补 `diff_view_draws_in_bounded_container`（200 行差异在定高父容器里完成布局与绘制）。`skills/rgpui/references/diff.md` 同步说明。
- `crates/rgpui/src/components/questionnaire.rs`
  - `reset()` 在「已停在第 0 步且已提交」时因 `set_current` 同值提前返回而不重绘，「已提交」标记会留在界面上。改为提交态有变化也 `cx.notify()`；新增 `reset_at_first_step_clears_submitted_marker`。
  - 内容页数与步骤数不一致时，渲染把当前页钳制到页数范围，但按钮点击走模型：页数偏少时末页显示的「提交」在模型里尚未到末步，点了没反应。改为「页码钳制、导航以步骤模型为准」，补 `fewer_pages_than_steps_still_reaches_submit`；空向导不再渲染导航按钮（此前空向导的提交按钮可点并会发出 `Submit`）。
  - 示例宣称按步校验，但第 0 步（姓名/邮箱必填）从未回写 `set_step_valid`，空表单也能一路走到提交；第 2 步的同意勾选也只在 `on_change` 回写，初始与「重新开始」后都残留为通过。改为：初始把第 0/2 步置为不通过、订阅两个 `InputEvent::Change` 回写第 0 步校验，「重新开始」清空输入并重置第 0/2 步校验。
- `crates/rgpui-term/src/terminal.rs`：`sync` 的非阻塞语义注释改为中文，并写清「解析线程释放数据锁后才发 `Wakeup`」的重绘保证；第 872 行 `count % 50 == 0` 改为 `is_multiple_of(50)`（与同文件另外两处一致）。

### 代码复查修正（2026-11-04）

- `crates/rgpui-term/src/terminal.rs`：`InternalEvent::Clear` 清屏会丢弃滚动历史并重排网格，但没有递增 `output_revision`，`refresh_search` 会误判「网格未变」而保留旧坐标，搜索高亮继续盖在已清空的格子上。补一次递增，复用既有的重定位路径。
- 验证：`cargo test -p rgpui-term --lib`（44 条）、`cargo clippy -p rgpui-term --all-targets -- -D warnings`、`cargo check --workspace`、`cargo fmt --all -- --check`、`cargo test -p rgpui --test guards`（9 条）均通过。

### T13 终端 `layout_grid` 去整屏克隆 + 背景合并线性化

- `crates/rgpui-term/src/terminal_element.rs`
  - `layout_grid` 改为借用 `&IndexedCell`（`impl Iterator<Item = &'a IndexedCell>`）：`prepaint` 不再 `cells.iter().cloned()` 造临时整屏副本，逐格克隆（含可选 `Arc` 扩展数据）随之消失。
  - 删掉从未启用的 `viewport_lines` 参数与 `Box<dyn Iterator>` 动态派发，行分组改为 `chunk_by(point.line)`（显示行号的归零见下方复查修正）。
  - `merge_background_regions` 从「两两比较、反复扫描到不动点」的 O(n²) 改为单趟线性：`layout_grid` 按行生成、行内已是最大同色跨度，只需沿「上一行同列跨度 + 同色」向下延伸；上一行映射用两张 `HashMap` 逐行滚动，避免拿旧实现的 `can_merge_with` / `merge_with`。
  - 新增空白格快速路径：默认底色、无装饰、无零宽附标的空格直接跳过颜色解析与三次形状匹配（这类格子不产生背景矩形、也进不了文本运行）。同进程 A/B 实测典型 shell 输出（约 6/7 为空格）整屏布局 619 µs → 512 µs（−17.3%），全文本行与带底色空格场景在噪声内（−1 ~ −2%）。
  - 回归测试：`test_background_region_merges_vertical_same_span`、`test_background_region_keeps_different_colors_separate`（改成直接验合并结果）、`test_background_region_merge_preserves_cell_coverage`（逐格交错底色，校验不重复覆盖、不漏覆盖、颜色一致）、`test_layout_grid_batches_text_and_merges_background`（文本运行被换行切断、相邻同色空格合并成一个矩形、制表框字符走块片段而非文本）。
  - 复查修正：行分组曾直接用 `point.line` 当绘制行号，但 alacritty 的网格坐标以回滚缓冲为基准，回滚时首行是 `-display_offset`，会导致整屏上移、底部留空。`layout_grid` 增加 `display_offset` 参数换算成 0 基显示行；新增 `test_layout_grid_normalizes_scrollback_line_numbers`（临时回退该行会得到 `-6` 并失败）。
- 实测（Windows / DirectWrite，release，60×200 = 12,000 格）：
  - 纯文本：旧（克隆 42.6 µs + 布局 774.6 µs）≈ 817 µs → 新 627.6 µs（约 −23%）。
  - 整行同底色：742.7 µs → 645.3 µs（约 −13%）。
  - 逐格交错底色：240.9 ms → 1.85 ms；单独测合并 12,000 个不可合并矩形 241.9 ms → 1.10 ms，60 行整行同色合并为 1 个矩形耗时 13.6 µs。旧实现在这类 TUI 配色下会直接掉帧。
- 验证：`cargo fmt -p rgpui-term`、`cargo clippy -p rgpui-term --all-targets -- -D warnings`、`cargo test -p rgpui-term`（最终 44 条通过）；`cargo clippy --workspace --all-targets -- -D warnings` 通过。实机运行 `external_io` 演示并注入蓝/红底色、反色、制表线与方块字符，截图确认背景矩形、块片段与文本运行渲染正确。

### T11 图标能力文档化

- `skills/rgpui/references/widgets.md`：Icon 小节补齐 `new` / `path` / `data` / `transform` / `rotate` / `empty` / `view` / `Sizable` / `Styled` 的源码行号与三种用法，并列出全部 `IconName` 变体（与 `crates/rgpui/assets/icons/*.svg` 一一对应）。
- `crates/rgpui/tests/guards.rs` 新增守卫四 `icon_catalog_matches_assets`：按 `icon_named!` 同款 PascalCase 规则从 `crates/rgpui/assets/icons/*.svg` 生成期望集合，与技能文档、`icons.rs` 中出现的 `IconName::Variant` 逐一比对，缺漏与多余都报错；发布包缺输入时跳过、CI 缺失时失败（与既有三条守卫同口径）。
- `widgets.md` 最佳实践里原有的 `IconName::Xxx` 占位写法改为真实变体 `IconName::Check`，避免被新守卫判为「引用了不存在的变体」。

### T10 SplitPane 键盘契约

- `crates/rgpui/src/components/split_pane.rs`：焦点句柄在 `new` 里 `tab_stop(true)`；分隔条 `track_focus` 可 Tab 聚焦，新增 `focus(window, cx)` 与 `on_key_down`：沿分隔方向的方向键按 1%（`Shift` 10%）调整、`Home` / `End` 到夹紧后的最小 / 最大比例、`Enter` / `Space` 折叠 / 展开第一个面板。
- 键盘与鼠标共用新增的 `apply_ratio`（`set_ratio` 夹紧后变化才派发 `SplitPaneEvent::Resized`），`update_from_position` 改走同一入口；元素侧键盘监听在比例变化后触发 `on_resize`，与拖拽回调一致。
- 折叠后分隔条消失，展开按钮以同一个焦点句柄 `track_focus` 并接管按键，`Enter` / `Space` 可继续展开，键盘焦点不中断。
- 无障碍：分隔条 `Role::Splitter` + `aria_label` + `aria_numeric_value`（百分比）/ `aria_min_numeric_value` / `aria_max_numeric_value` / `aria_numeric_value_step(1)` + `aria_orientation`（随分隔方向）。各实例的分隔条、折叠 / 展开按钮 ID 补上 `EntityId`，避免多实例冲突。
- 测试（`split_pane::tests`，5 条）：方向键 1% / `Shift` 10% 与水平分割忽略上下键、垂直分割用上下键、`Home` / `End` 夹紧、`Enter` / `Space` 折叠展开（折叠后键盘仍可展开）、无障碍树（`Splitter` 角色 + 数值 50 + 方向）。
- `skills/rgpui/references/components.md` 更新 SplitPane 键盘与无障碍契约。
- 验证（Windows，2026-11-01）：`cargo test -p rgpui --lib split_pane` 5 条全绿。

### T9 Calendar / DatePicker 键盘导航

- `crates/rgpui/src/components/date_picker.rs`：`DatePickerState` 新增 `focus_handle` / `active_day` / `on_close`；构造改为 `new(cx)`，新增 `focus(window, cx)`（弹窗打开后由父组件调用）、`active_day()`、`on_close`；`select` 同时把活动日移到该天，`pick` 聚焦面板并统一触发 `on_change`（鼠标与键盘共用一条路径）。
- 键盘：`←/→` ±1 天、`↑/↓` ±7 天（跨月时展示月份跟随）、`Home` / `End` 到本周一 / 周日、`PageUp` / `PageDown` 换月并按目标月份天数钳制（1 月 31 日 → 2 月 29 日）、`Enter` / `Space` 选中、`Esc` 触发 `on_close`。
- 无障碍：面板 `Role::Grid` + `key_context("DatePicker")` + `track_focus` + `on_key_down`；日期格 `Role::GridCell` + 完整日期 `aria_label` + `aria_selected`，活动日经 `aria_active_descendant` 报告；活动日描边、选中日填充可同时出现。导航按钮 ID 带上实例序号，避免同页多实例冲突。
- 测试钩子：`A11y::force_active_for_test`（`window/a11y.rs`，解除 `new_inaccessible` 的强制禁用并打开活跃标志）与 `Window::force_a11y_active_for_test`（`window.rs`，仅 `test` / `test-support` 编译），让测试平台也能用 `debug_a11y_tree_json` 断言树结构。
- 测试（`date_picker::tests`，8 条）：方向键 / Home / End、跨月移动、PageUp / PageDown、闰年钳制、Enter / Space 选中 + 回调、Esc 关闭、鼠标点击选中、无障碍树（`Grid` 根、`GridCell` + `selected`、`active_descendant_focus` 指向选中日）。
- 验证（Windows，2026-11-01）：`cargo test -p rgpui --lib date_picker` 8 条全绿；`cargo check -p rgpui --all-targets` 通过。

### T8 guard 测试三件套

- `crates/rgpui/tests/guards.rs`（新增）：三条仓库级守卫 + 围栏扫描器自测，`cargo test -p rgpui --test guards` 运行。仓库根按 `CARGO_MANIFEST_DIR` 的上两级定位；发布包里 `AGENTS.md` / `examples/` / `skills/` 不存在时跳过，`CI` 环境变量存在时改为失败，避免守卫静默失效。
- doctest fence：扫描 `crates/*/src/**/*.rs` 的 `///` / `//!` 文档注释与 `skills/**/*.md`，按 CommonMark 规则识别 ` ``` ` / `~~~` 围栏（支持嵌套与 `rust,ignore` 信息串），禁止 `ignore` / `no_run`。两个口径：doctest 真正会跑的 crate 逐条校验，现有 16 处片段无法独立编译（`rgpui-3d` 1、`rgpui-term` 3、`rgpui-macros` 12），登记在 `ALLOWED_FENCES`（按「文件 + 围栏首行」匹配，附理由，条目失效即报错）；`[lib] doctest = false` 的 crate（当前只有 `rgpui`）围栏本就不参与编译，改为整包登记 `NO_DOCTEST_CRATES` 并注明理由 —— 新关闭 doctest 且带围栏的 crate 会被拦下。
- showcase coverage：新增 `examples/showcase/coverage.toml`，把 `AGENTS.md`「组件库索引」28 个子系统逐个登记到源码模块（相对仓库根）与示例 bin（`<package>:<bin>`）。守卫解析 AGENTS.md 表格第一列（去括注），校验两侧一一对应、模块路径存在、bin 在对应示例包的清单或 `src/bin/<bin>.rs` 中存在；`rgpui-term` / `rgpui-markdown` 指向各自示例包。
- required-features：遍历 `examples/*/Cargo.toml`，校验 `[[bin]].required-features` 是本包声明的 feature、`[[bin]].path` 存在、所有 `rgpui/<f>`（含 feature 定义与静态依赖 features）都能在 `crates/rgpui/Cargo.toml` 的 `[features]` 里找到。
- 顺带补齐覆盖表里唯一没有示例的「屏幕取色」：`showcase` 新增 `screen-capture` feature（并入 `default`，保证 CI 的 `--all-targets` 会编译这条路径），`color_picker` 动作行在 feature 下多出「吸管取色」按钮，调 `ColorPickerState::begin_eyedropper`。
- `crates/rgpui/Cargo.toml`：`[dev-dependencies]` 加 `toml.workspace = true`（守卫解析清单与覆盖表）。
- 验证（Windows，2026-11-01）：`cargo test -p rgpui --test guards` 4 条全绿；故意在 `rgpui-3d/src/lib.rs` 新增 `ignore` 围栏 → 报 `crates/rgpui-3d/src/lib.rs:23`；把 coverage.toml 的 bin 改成 `showcase:not_a_bin` → 报 `coverage.toml:9`；把 `charts` 的 required-features 改成 `chartz` → 报 `examples/showcase/Cargo.toml:141`；三处均已还原。`cargo clippy -p rgpui --all-targets -- -D warnings` 与 `cargo clippy -p showcase --all-targets -- -D warnings` 通过。

### T2 仓库内基准：text_shaping / scene_build

- `crates/rgpui/Cargo.toml` 新增 `bench` feature（`dep:criterion` + `test-support` + `input-latency-histogram`）：`bench_context.rs` 与 `#[rgpui::bench]` 早已存在，但此前没有对应的 Cargo feature，消费方无法启用；criterion 从 dev-dependency 改为可选正常依赖（普通构建不编译）。
- `examples/list_showcase/Cargo.toml`：`[dev-dependencies]` 加 `criterion`、`rgpui`（`features = ["bench"]`）、`rgpui-platform`（`features = ["test-support"]`，宏生成的无头渲染器入口在该 feature 下），两个 `[[bench]]`（`harness = false`）。bench 不放 `crates/rgpui/benches/`：会形成发布禁止的 dev 循环依赖。
- `examples/list_showcase/benches/text_shaping.rs`：1000 行唯一 ASCII（约 90 字符/行），`#[rgpui::bench]` + `cx.bench_iter`；每次迭代新建 `WindowTextSystem`（行布局缓存为空）并逐行 `layout_line`，背后的字体表仍共享。
- `examples/list_showcase/benches/scene_build.rs`：`inputs = [Divs, Uniform]`，`Window::replace_root` 挂基准视图；bench 构建下 `cx.notify()` 的 effect flush 同步 `Window::draw` 但不 `present`，只覆盖 CPU 侧（布局 + shaping + 绘制 + 场景构建）。
- `examples/README.md` 新增「基准（list_showcase/benches）」章节，记录跑法与基线。
- 实测（Windows / DirectWrite，release，2026-11-01）：`text_shaping` 1.33–1.38 ms / 1000 行（约 1.35 µs/行）；`scene_build` 逐行 `div` 4.87 ms/帧、`uniform_list` 394 µs/帧（约 12×）。
- 验证：两条 `cargo bench -p list_showcase --bench ...` 可跑；`cargo clippy -p list_showcase --all-targets -- -D warnings` 通过。

### T7 Markdown 文档级选区 + 复制

- `crates/rgpui-markdown/src/selection.rs`（新增）：`SelectionPoint { leaf, byte }` / `MarkdownSelection` / `MarkdownSelectionState`，叶子以「全文顺序索引 + 叶内字节偏移」定位，`range_for_leaf` 端点按字符边界向下吸附；`selected_text()` 按叶子顺序拼接（叶子间 `\n`，列表项保留 `• ` / `1. ` 前缀）；`copy_to_clipboard()` 写 `ClipboardItem`；`select_all` / `clear` / `begin` / `extend` / `end` 完整拖选状态机。`SelectableText` 元素代理 `StyledText` 的布局与绘制，按 `TextLayout::index_for_position` 命中字节索引，按下置锚点、移动推进 head、抬起结束，未拖动的单击落在链接区间时打开链接；I 形光标在 paint 阶段设置。
- `crates/rgpui-markdown/src/rich_text.rs`：`render_blocks_selected` 把可选渲染上下文穿透到段落/标题/引用/列表/表格单元格；选区高亮按 `TextRun` 字节区间切分并替换背景色（`apply_selection_highlight`）；代码块整块作为叶子（按下置锚点，拖过时按方向扩到块首/块尾，整块选中时容器着色），表格单元格逐格命中。
- `crates/rgpui-markdown/src/markdown.rs`：`Markdown::selection(Entity<MarkdownSelectionState>)`；每帧清空并重建叶子登记表，根节点在叶子外抬起鼠标时结束拖选。
- `crates/rgpui-markdown/src/lib.rs` 导出 `MarkdownSelection` / `MarkdownSelectionState` / `SelectionPoint`。
- 文档：`skills/rgpui/references/markdown.md` 新增「文档级选区（MarkdownSelectionState）」章节。
- 验证：`selection::tests::{selected_text_spans_leaves_in_document_order,range_clamps_at_leaf_boundaries,range_snaps_to_char_boundaries}`；实机拖选跨「标题 + 段落 + 列表标题」，`Ctrl+C` 后剪贴板内容与文档一致；`Ctrl+A` 全选复制含列表标记、代码块与表格单元格（按阅读顺序），截图确认高亮与代码块整块着色。

### T6 Markdown 流式增量

- `crates/rgpui-markdown/src/state.rs` 新增 `MarkdownState`：`new` 同步完成首次解析（首帧即有内容）；`append` / `set_source` 只更新源码，按 16 ms 防抖在后台整篇重解析；解析期间 `parsed()` 继续返回上一版块列表；每次调度递增 `generation`，后台结果回来时比对丢弃过期结果，新调度丢弃旧 `Task` 即取消旧解析。
- `crates/rgpui-markdown/src/markdown.rs`：`ParsedMarkdown` 类型别名；全局单条缓存改为容量 8 的 LRU（`ParseCache`，命中提升为最近使用），静态 `Markdown::new` 不再因多文档轮流渲染互相踢缓存；新增 `Markdown::new_state(Entity<MarkdownState>)` 并订阅实体，解析完成自动重绘。
- `crates/rgpui-markdown/src/lib.rs` 导出 `MarkdownState` / `ParsedMarkdown` / `parse_markdown`。
- 文档：`skills/rgpui/references/markdown.md` 新增「流式增量（MarkdownState）」章节与最佳实践。
- 验证：`state::tests::append_debounces_then_publishes_parsed_blocks`（防抖窗口内保留旧块）、`independent_states_do_not_reparse_each_other`（两条流式消息互不影响）、`set_source_replaces_and_reparses`；`markdown::tests::parse_cache_is_bounded_lru`（容量与提升语义）。实机截图确认逐块渲染完成、HUD 与宽度约束正常。
- 实测（735 字节按 32 字节 / 50 ms 注入，输出完成后取 `FpsHud`）：release 构建 **FPS 59.7、DRAW 2.14 ms**（验收线 < 8 ms）；debug 构建 DRAW 约 31.7 ms，仅作开发观察。

### T1 长列表虚拟化写成硬约定

- `AGENTS.md`：组件索引补 `UniformList` / `uniform_list`；完整性检查清单第 13 条要求 >100 行必须用 `uniform_list` / `v_virtual_list`，且必须撑满确定高度的父容器。
- `skills/rgpui/references/scroll.md` 新增「长列表：虚拟化是默认选择」正反例；`list-table-tabs.md` 同步口径。
- 示例 `examples/list_showcase/src/bin/uniform_list.rs` 保持 `.h_full()` 写法。

### T3 DirectWrite `IDWriteTextFormat1` 缓存

- `DirectWriteState` 增加 `text_format_cache: HashMap<(FontId, u32), IDWriteTextFormat1>`；`layout_line` 命中复用，miss 时建好并 `SetFontFallback` 后插入；`CreateTextLayout` 仍每行创建。
- 实测 1000 行动态刷新：avg 46.3 ms/帧 → 38.5–38.9 ms/帧（约 −16%）。

### T4 `paint_line` 行级裁剪

- `crates/rgpui/src/text_system/line.rs`：`line_is_visible`（外扩 `max(line_height, font_size)` 后与 content mask 求交），`paint_line` / `paint_line_background` 早退。
- `window.rs`：`paint_glyph` / `paint_emoji` 在 `raster_bounds` 之后按真实边界早退。
- 静态帧 avg 7.7 → 7.42 ms（约 −4%）；已验证单字形 mask 原本就存在，剩余收益取决于每行绘制开销。

### T5 `Window::frame_stats()` + HUD

- `FrameStatsSnapshot` 公开 + `#[non_exhaustive]`，经 `rgpui::fast` 重导出；新增 `Window::frame_stats()`。
- `FpsHudState` 新增 `draw_ms` / `update_draw_ms`；`FpsHud` 未手动喂入时读取 `window.frame_stats().avg_ms`，新增 `DRAW` 行（≤8 ms 绿 / ≤16 ms 黄 / 更高红）。
- `skills/rgpui/references/fps-hud.md` 已同步。

### P0 上游修复七项

| ID | 落地位置 | 验证 |
|---|---|---|
| P0-1 | `crates/rgpui-windows/src/shaders.hlsl`（sRGB 转换方向） | sRGB 与 Oklab 渐变实机平滑无跳变 |
| P0-2 | `crates/rgpui-windows/src/direct_write.rs`（`apply_font_features` 保留默认 liga/clig/calt） | Cascadia Code 默认显示连字，`disable_ligatures()` 生效 |
| P0-3 | `crates/rgpui/src/scene.rs`（精灵排序键改为 `(order, texture_id.index)`） | `scene::tests::test_sprite_sort_keeps_texture_batches_contiguous`，回退旧键立即失败 |
| P0-4 | `crates/rgpui/src/elements/uniform_list.rs`（索引与偏移改 f64） | 900 万行处单测，回退 f32 立即失败 |
| P0-5 | `crates/rgpui/src/text_system/line_wrapper.rs`、`text_system.rs`（池只存字符宽度） | `test_wrapper_pool_does_not_retain_text_system` |
| P0-6 | `crates/rgpui/src/app.rs`、`window.rs`（`Rc<RefCell<Arena>>` 消除别名 UB） | `cargo test -p rgpui --lib` 通过 |
| P0-7 | `crates/rgpui-windows/src/events.rs`、`platform.rs`（`WM_USER` 消息统一 token 校验） | `cargo clippy --workspace --all-targets -- -D warnings` 通过 |

### U 上游修复核对八项

| ID | 落地位置 | 验证 |
|---|---|---|
| U1 | Windows `directx_atlas.rs` / `directx_renderer.rs`；WGPU `wgpu_atlas.rs` / `wgpu_renderer.rs`；macOS `metal_atlas.rs` / `metal_renderer.rs`：取纹理返回 `Option`，缺失时跳过该批精灵 | `cargo test -p rgpui-windows --lib`；macOS 由 CI 矩阵编译 |
| U2 | `crates/rgpui/src/text_system/line_layout.rs`：`index_for_x` 返回 `None` 时回退行尾索引 | `line_layout::tests::test_index_for_position_past_wrapped_line_width`，回退旧代码按预期 panic |
| U3 | `crates/rgpui-windows/src/direct_write.rs`：按 U+2028 / U+2029 分段排版再水平拼接；原实现改名 `layout_line_without_separators` | 两条 `unicode_*_separators_preserve_shaped_line` 测试，绕过分段时宽度比对失败 |
| U4 | 不改代码：`rgpui-web` 无隐藏 `ime_mirror` 元素与选择同步层，组合事件直连分发，竞态不存在 | `grep mirror/selectionchange` 为空 |
| U5 | `crates/rgpui-windows/src/display.rs` 新增 `WindowsDisplay::scale_factor()`；`window.rs::retrieve_window_placement` 用目标显示器 DPI 换算物理矩形 | 多显示器异构 DPI 无法单测，代码路径核对 + CI 编译 |
| U6 | `crates/rgpui-windows/src/direct_write.rs`：抽出 `composite_color_layers`，绑定后 `ClearRenderTargetView` | `color_emoji_composites_over_cleared_texture`，去掉 clear 读回 `[255,255,255,255]` |
| U7 | `crates/rgpui-windows/src/events.rs`：位置未变且无按键按下时忽略合成 `WM_MOUSEMOVE`；`window.rs` 记录最近真实位置 | 需真实窗口重绘复现，逻辑同上游客径 |
| U8 | `crates/rgpui/src/platform/keystroke.rs` 新增 `is_modifier_key`；`window.rs` 纯修饰键待定序列也置 `needs_timeout` | `key_dispatch.rs` 两条测试，回退 `window.rs` 改动后超时测试失败 |

### U 上游修复核对批 2（U9–U11）

- U9：Windows 此前只在 `WM_MOUSELEAVE` 时把 `hovered` 置 false 并回调，从不发
  `PlatformInput::MouseExited`；其它后端都发，因此 `on_hover` 打开的浮层在指针快速
  移出窗口时不会收起。`crates/rgpui-windows/src/events.rs::handle_mouse_leave_msg` 补发
  `MouseExited`（含位置 / 按键 / 修饰键），核心层 `window.rs` 已有对应分发。同时引入
  `mouse_tracking` 字段与 `hovered` 解耦：`WM_MOUSELEAVE` 在客户区/非客户区之间移动时
  也会触发，用 `WindowFromPoint` 确认指针确实离开本窗口才收起 hover，`start_tracking_mouse`
  改以 `mouse_tracking` 去重注册 `TrackMouseEvent`。验证：`cargo test -p rgpui-windows --lib`
  33/33 通过（含本轮新增 2 条 TitleBar 测试）。
- U10：自绘标题栏（`appears_transparent: true` / `titlebar: None`）时，Windows 仍保留
  `WS_SYSMENU` / `WS_MINIMIZEBOX` / `WS_MAXIMIZEBOX` 并用 `WM_NCCALCSIZE` 折叠顶部非客户区；
  `WM_GETOBJECT` 若对 `OBJID_TITLEBAR` 走默认处理，UIA 会实例化一个离屏原生 `TitleBar`
  （MenuBar + Minimize/Maximize/Close）与应用自绘标题按钮并存。`WindowsWindowInner` 存
  `hide_title_bar`，`handle_wm_getobject` 对它 + `OBJID_TITLEBAR` 返回 `E_NOINTERFACE`
  （按低 32 位比较，兼容有符号/无符号扩展）；`OBJID_CLIENT` / `UiaRootObjectId` 不受影响。
  新增纯逻辑测试 `events::tests::test_hidden_titlebar_*` 两条。
- U11：`crates/rgpui/src/taffy.rs` 原用 `absolute_layout_bounds` 与 `absolute_outer_origins`
  两张 map 分别缓存像素对齐 bounds 与未舍入 origin，子节点定位时先 `layout_bounds(parent)`
  再回查 origin map 的 `expect("parent absolute outer origin should be cached")`（真实环境
  偶发触发）。合并为单条 `AbsoluteLayout { bounds, origin }`，递归 `absolute_layout` 直接
  返回父 origin，去掉回查；cache miss 少一次查找与一次插入，布局结果不变。删掉随之无用的
  `invariant` 函数。验证：`cargo test -p rgpui --lib` 1068 passed / 1 ignored；
  `cargo clippy -p rgpui -p rgpui-windows --all-targets -- -D warnings` 通过。

### U 上游修复核对批 3（U12–U13）

- U12：`crates/rgpui/src/system/svg_renderer.rs::is_emoji_presentation` 原来为单个码点
  编译 `regex`（`\p{Emoji_Presentation}`），既增加体积又依赖偏旧的 Unicode 表。改用
  `icu_properties::CodePointSetData::new::<EmojiPresentation>().contains(c)`，在
  `crates/rgpui/Cargo.toml` 加 `icu_properties = 2.4.0`（`compiled_data`，lock 中已有该
  包，无新增传递依赖）。删除随之无用的 `invariant_result` 辅助函数（`util/mod.rs` 里的
  `EMOJI_REGEX` 语义不同——检测任意 emoji/ZWJ，保持不动）。测试补 6 个 Unicode 14–15
  新 emoji（🫠🫨🪿🩵🛜🫧）断言为 true，icu 表能识别而旧 regex 表可能漏掉。
- U13：`crates/rgpui-windows/src/direct_write.rs::get_name` 在 locale 找不到、再试
  `en-US` 也找不到时直接 `ensure!` 报错，导致只有制作语言名字的字体（例如仅有繁体
  中文名的中文字体）被 `get_font_names_from_collection` 整个跳过。改为第三个兜底：
  取 `IDWriteLocalizedStrings` 的第一个名字（count > 0 才回退）。移植上游的
  COM mock 测试 `font_names_fall_back_to_the_first_name`，覆盖「有 en-US 名时优先」
  「仅繁中名时取第一个」「无名字仍报错」三条。

## 收尾状态（2026-12-17）

全部 TODO 已闭环或判定不做，无剩余活动待办。

- 「外部 surface 与视频互操作」S1–S10：纯逻辑层（S1 句柄、S4 帧池、S6 生产者 seam、S7 节拍器、S8 输入网关）已落地；S2 的核心 API + Windows/Linux 借设备、S3 的同设备快路径 + Windows 跨设备导入 + Linux 单平面 dma-buf、S5 的设备身份 + Windows/Linux 选卡均已接。剩余跨端缺口（macOS/Web/Android 借出、多平面 dmabuf、macOS 设备身份、guest 模式、producer demo 拆 crate）判定不做，理由见「已判定不做」。
- 多端自适应组件 M1–M10、AI 编码护栏 A1–A6、新增候选 C1–C17 均全部落地。
- 终端与文本管线候选三项已在 2026-11-04 评估判定不做，retained P2b stretch splice 已在 2026-12-17 评估判定不做，理由均见「已判定不做」。

## 明确不做（本轮）

- **`SelectionModel` 抽象**：等 T7 实现选区后，把实际用到的 anchor/head/extend 逻辑沉淀出来，再决定是否抽公共模型；现在抽是凭空设计。
- **API 文档覆盖率门禁**：中文注释已覆盖，量化与门禁成本高、收益低；图标清单已在 T11 补齐并加了守卫，其余 API 按需增量更新。
- **把 `rgpui` 拆成更小的 crate 以“追上 gpuikit 速度”**：差距来自范围而非执行力，拆分不解决文本/布局/平台层的问题。

## 复测口径

```bash
# 日常门禁
cargo fmt --all -- --check
cargo check --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p rgpui --lib
cargo test -p rgpui-windows --lib
cargo test -p rgpui-markdown --lib
```

性能对比统一用：

```bash
cargo bench -p list_showcase --bench text_shaping
cargo bench -p list_showcase --bench scene_build
```

每次优化前后把 `results-*.json` 与帧耗时拆解写进 PR 描述，作为收益证据。

