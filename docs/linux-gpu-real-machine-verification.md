# Linux GPU / dmabuf 真实机器验证指南

适用场景：当前 VM 只能做降级/编译/单测验证，无法覆盖真实 Wayland/X11 GPU 窗口、真实 `renderD*` 节点、真实 dmabuf 生产者。本文件说明在真实 Linux 机器上如何验证 S2/S3③/S5/S10。

## 0. 先确认机器条件

建议准备：

- 一台真实 Linux 图形机（非纯 headless 虚拟机），有 Wayland 或 X11 会话。
- 至少一个可用 DRM render node：`/dev/dri/renderD128`（或类似）。
- GPU 驱动正常：Vulkan/GL 至少其一可用。
- 若验证多 GPU 选卡（S5），最好有双 GPU（集显 + 独显，或双独显）。
- 若验证 dmabuf（S3③），需要一个能产出 dmabuf 的生产者（VA-API 解码器、GStreamer `vaapidecodebin`/`dmabuf` 管线、或自写测试生产者）。

先收集环境信息：

```bash
uname -a
echo "XDG_SESSION_TYPE=$XDG_SESSION_TYPE WAYLAND_DISPLAY=$WAYLAND_DISPLAY DISPLAY=$DISPLAY"
ls -l /dev/dri/
for n in /dev/dri/card* /dev/dri/renderD*; do echo "== $n"; cat /sys/class/drm/$(basename $n)/device/vendor 2>/dev/null; cat /sys/class/drm/$(basename $n)/device/device 2>/dev/null; done
vulkaninfo --summary 2>/dev/null | head -n 60
eglinfo -B 2>/dev/null | head -n 60
```

判定：

- 若没有 `/dev/dri/renderD*`，S5 的 “LinuxRenderNode 身份”只能退回 card 或 Unknown（降级，不算完整实测）。
- 若没有 Vulkan/lavapipe/真实 Vulkan 驱动，S3③ 的 Vulkan HAL 导入无法验证。

## 1. 基础编译/测试（真实机也先跑）

在仓库根目录：

```bash
cargo check -p rgpui-linux --offline
cargo check -p rgpui-wgpu --offline
cargo test -p rgpui-wgpu --features test-support --offline --lib
cargo test -p rgpui-linux --offline --lib
```

期望：

- 全部通过。
- `wgpu_context::tests::linux_drm_node_id_zero_is_unknown_and_real_card_resolves` 通过。
- `wgpu_context::tests::headless_render_smoke_or_observable_skip` 要么实际执行通过，要么打印 `[gpu-test] SKIP ...`（可观测跳过，不得静默）。

记录：命令、通过/跳过数量、是否出现 SKIP。

## 2. S5：GPU 身份 / 枚举 / 选卡验证

### 2.1 枚举与身份

运行一个最小 probe（可临时用 `cargo test`/小程序）调用：

- `rgpui_platform::current_platform(true)` / `app.available_gpus()`
- 或直接调用 `rgpui_wgpu::enumerate_gpus()`

期望：

- 有真实 GPU 时返回非空列表。
- 软件渲染（llvmpipe/lavapipe）应标记 `is_software_emulated = true`。
- 有 `renderD*` 且能匹配 PCI vendor/device 时，`GpuDeviceId::LinuxRenderNode { major, minor }` 应为已知身份；`major/minor` 与 `stat -c '%t %T' /dev/dri/renderD128` 对应。
- 无 render node 时允许回退 card 或 Unknown，但要在记录里写明。

### 2.2 选卡策略

用 `rgpui_platform::application_with_gpu_selection(...)` 启动示例（建议 `examples/showcase` 或简单窗口示例），分别验证：

- `GpuSelection::Default`
- `GpuSelection::PreferHardware`
- `GpuSelection::PreferSoftware`
- `GpuSelection::Uuid(...)`（使用 2.1 里拿到的真实 `id`）

期望：

- 选到的 GPU 与策略一致（可通过日志/`gpu_specs()`/窗口信息确认）。
- 指定不存在的 id 时应安全回退默认设备（不 panic）。
- 机器只有一个 GPU 时，行为可退化但不能崩溃。

记录：每个策略选到的 `device_name/driver_name/is_software_emulated/device_id`。

## 3. S2：paint 期渲染设备借出验证

目标：确认 Linux 窗口能借出 wgpu `Device/Queue`，且生命周期/忙状态可恢复。

建议做法：

1. 在 Linux 示例里拿到窗口（`Window`/`PlatformWindow`），在 paint/render 回调外的合法时机调用 `with_render_device`。
2. downcast 到 `rgpui_wgpu::WgpuRenderDevice`。
3. 用借出的 `device/queue` 创建一个小纹理或提交一个空命令（不要求上屏）。

期望：

- downcast 成功，能拿到 `Arc<wgpu::Device>`/`Arc<wgpu::Queue>`。
- 设备未丢失时返回 `Ok(())`。
- 若在 renderer busy 的时机调用，返回可恢复错误（如“当前忙/尚未初始化”），不能 panic。
- 窗口关闭后若仍持有 Arc，不应导致 UB（Rust 侧由 Arc 保活；只验证不崩溃/不 panic）。

记录：调用时机、是否成功 downcast、是否能创建资源、失败时错误信息。

## 4. S3③：Linux dmabuf 导入验证

当前仓库状态：wgpu 路径对 Linux `DmaBuf` surface 已做**可观测降级跳过**（首次 warn + 计数），**真实 Vulkan HAL dmabuf 导入未接通**。

### 4.1 现状验证（应通过）

用一个能产出 `SurfaceSource::DmaBuf` 的测试路径/示例喂给窗口渲染：

期望：

- 不 panic，不拖垮整帧。
- 日志出现一次：`wgpu 渲染器尚未接通 Linux dma-buf 导入；...（可观测降级，不 panic）`。
- `skipped_dmabuf_surface_batches()` 计数增长（若能观测到）。

### 4.2 真实导入实现后的验收（未来）

实现 Vulkan HAL 导入后，至少验证：

- 单平面 RGBA/linear dmabuf 能显示。
- NV12（如 VA-API 输出）若声明支持，要验证颜色/stride/modifier 正确。
- modifier 不支持时可观测失败并跳过，不 panic。
- 跨 GPU（生产者与渲染器不同设备）要明确失败原因，不误显示。

建议最小生产者：

- GStreamer：`videotestsrc ! video/x-raw,format=NV12 ! ... dmabuf`（按实际管线调整）。
- 或用 VA-API 解码一个 H.264 文件输出 dmabuf。

记录：dmabuf fourcc/modifier/plane 数量、是否导入成功、截图/照片、日志。

## 5. S10：GPU 测试可观测跳过验证

在无 GPU / 仅 lavapipe / 真实 GPU 三种环境都应可观测：

```bash
cargo test -p rgpui-wgpu --features test-support --offline --lib -- --nocapture
```

期望：

- 有可用离屏渲染器：smoke 真执行通过。
- 无可用渲染器：打印 `[gpu-test] SKIP ...`，测试返回成功（不 silent return）。

## 6. 需要回填到仓库的内容

实测后更新：

- `CHANGELOG.md` `[Unreleased]`：surface / GPU 相关条目状态与证据（不要把“可观测跳过”写成“导入已支持”）。
- `docs/linux-wayland-verification.md`：补真实机结果（机器型号/GPU/会话/内核/驱动/命令/结论）。
- 如发现问题：先开 TODO/问题记录，再修复；提交前按 AGENTS 跑受影响 crate 的 check/test/clippy。
