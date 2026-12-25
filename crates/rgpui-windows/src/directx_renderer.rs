use std::{
    slice,
    sync::{Arc, OnceLock},
};

use anyhow::{Context, Result};
use rgpui::ResultExt;
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND},
        Graphics::{
            Direct3D::*,
            Direct3D11::*,
            DirectComposition::*,
            DirectWrite::*,
            Dxgi::{Common::*, *},
        },
    },
    core::Interface,
};

use crate::directx_renderer::shader_resources::{RawShaderBytes, ShaderModule, ShaderTarget};
use crate::*;
use rgpui::*;

/// 环境变量名，用于禁用 DirectComposition
pub(crate) const DISABLE_DIRECT_COMPOSITION: &str = "GPUI_DISABLE_DIRECT_COMPOSITION";
pub(crate) const RENDER_TARGET_FORMAT: DXGI_FORMAT = DXGI_FORMAT_B8G8R8A8_UNORM;

/// 字体渲染信息，包含伽马校正、对比度等参数
pub(crate) struct FontInfo {
    pub gamma_ratios: [f32; 4],
    pub grayscale_enhanced_contrast: f32,
    pub subpixel_enhanced_contrast: f32,
    pub is_bgr: bool,
}

/// DirectX 渲染器，负责将 GPUI 场景渲染到窗口
///
/// 使用 DirectX 11 API 进行 GPU 加速渲染，支持：
/// - 多种图元类型（阴影、矩形、路径、下划线、精灵）
/// - 纹理图集管理
/// - DirectComposition 窗口合成
/// - GPU 设备丢失检测和恢复
pub(crate) struct DirectXRenderer {
    hwnd: HWND,
    atlas: Arc<DirectXAtlas>,
    devices: Option<DirectXRendererDevices>,
    resources: Option<DirectXResources>,
    globals: DirectXGlobalElements,
    pipelines: DirectXRenderPipelines,
    direct_composition: Option<DirectComposition>,
    font_info: &'static FontInfo,

    width: u32,
    height: u32,

    /// Whether we want to skip drawing due to device lost events.
    ///
    /// In that case we want to discard the first frame that we draw as we got reset in the middle of a frame
    /// meaning we lost all the allocated gpu textures and scene resources.
    skip_draws: bool,

    /// D4 部分重绘状态（软件适配器默认开；RGPUI_PARTIAL_REDRAW=0/1 覆盖）。整帧路径不受影响。
    partial: crate::fast::partial::Partial,
}

/// Direct3D 设备对象
///
/// 包含 Direct3D 11 渲染所需的核心设备对象，这些对象在应用程序生命周期内保持不变
#[derive(Clone)]
pub(crate) struct DirectXRendererDevices {
    pub(crate) adapter: IDXGIAdapter1,
    pub(crate) dxgi_factory: IDXGIFactory6,
    pub(crate) device: ID3D11Device,
    pub(crate) device_context: ID3D11DeviceContext,
    dxgi_device: Option<IDXGIDevice>,
}

struct DirectXResources {
    // Direct3D rendering objects
    swap_chain: IDXGISwapChain1,
    pub(crate) render_target: Option<ID3D11Texture2D>,
    render_target_view: Option<ID3D11RenderTargetView>,

    // anti-overdraw 深度模板（D32_FLOAT，随渲染目标同尺寸）
    depth_stencil_view: Option<ID3D11DepthStencilView>,

    // Cached viewport
    viewport: D3D11_VIEWPORT,
}

struct DirectXRenderPipelines {
    shadow_pipeline: PipelineState<Shadow>,
    quad_pipeline: PipelineState<Quad>,
    /// 路径瓦片管线：着色器 + 瓦片实例缓冲。曲线与绘制参数在
    /// `path_curves` / `path_paints` 两个独立缓冲里，随瓦片批一并绑定。
    path_tile_pipeline: PipelineState<PathTile>,
    path_curves: InstanceBuffer<PathCurve>,
    path_paints: InstanceBuffer<PathPaint>,
    underline_pipeline: PipelineState<Underline>,
    mono_sprites: PipelineState<MonochromeSprite>,
    subpixel_sprites: PipelineState<SubpixelSprite>,
    poly_sprites: PipelineState<PolychromeSprite>,
    /// 外部共享纹理表面：复用多色精灵的采样着色器（`t_sprite` + `s_sprite`），
    /// 但用独立实例缓冲，避免与场景里的图集精灵混在同一批。
    surface_sprites: PipelineState<PolychromeSprite>,
    /// 双平面 YUV surface：Y/UV 两平面采样 + 逐帧矩阵转 RGB。
    /// 实例结构与多色精灵一致（bounds/corner SDF 复用），仅 fragment 不同。
    surface_yuv: PipelineState<PolychromeSprite>,
    /// anti-overdraw 不透明通道：着色器 + 无混合 + 写深度态。
    /// 实例数据直接读 `quad_pipeline` 的全量缓冲视图，不另设缓冲。
    opaque_quads: OpaqueQuadPipeline,
}

/// 只带结构化缓冲与视图的实例数据持有者（无着色器；由管线绑定为额外 SRV）。
struct InstanceBuffer<T> {
    label: &'static str,
    buffer: ID3D11Buffer,
    buffer_size: usize,
    view: Option<ID3D11ShaderResourceView>,
    _marker: std::marker::PhantomData<T>,
}

impl<T> InstanceBuffer<T> {
    fn new(device: &ID3D11Device, label: &'static str, buffer_size: usize) -> Result<Self> {
        let buffer = create_buffer(device, std::mem::size_of::<T>(), buffer_size)?;
        let view = create_buffer_view(device, &buffer)?;
        Ok(Self {
            label,
            buffer,
            buffer_size,
            view,
            _marker: std::marker::PhantomData,
        })
    }

    fn update_buffer(
        &mut self,
        device: &ID3D11Device,
        device_context: &ID3D11DeviceContext,
        data: &[T],
    ) -> Result<()> {
        if self.buffer_size < data.len() {
            let new_buffer_size = data.len().next_power_of_two();
            log::debug!(
                "Updating {} buffer size from {} to {}",
                self.label,
                self.buffer_size,
                new_buffer_size
            );
            let buffer = create_buffer(device, std::mem::size_of::<T>(), new_buffer_size)?;
            let view = create_buffer_view(device, &buffer)?;
            self.buffer = buffer;
            self.view = view;
            self.buffer_size = new_buffer_size;
        }
        update_buffer(device_context, &self.buffer, data)
    }
}

/// 不透明 quad 通道的着色器与状态（缓冲复用 quad 管线那份）。
struct OpaqueQuadPipeline {
    vertex: ID3D11VertexShader,
    fragment: ID3D11PixelShader,
    blend_state: ID3D11BlendState,
    depth_state: ID3D11DepthStencilState,
}

struct DirectXGlobalElements {
    global_params_buffer: Option<ID3D11Buffer>,
    /// YUV surface 的逐帧转换矩阵（b1）。单份复用：draw_surfaces 逐帧上传后绘制。
    yuv_to_rgb_buffer: Option<ID3D11Buffer>,
    sampler: Option<ID3D11SamplerState>,
}

struct DirectComposition {
    comp_device: IDCompositionDevice,
    comp_target: IDCompositionTarget,
    comp_visual: IDCompositionVisual,
}

impl DirectXRendererDevices {
    pub(crate) fn new(
        directx_devices: &DirectXDevices,
        disable_direct_composition: bool,
    ) -> Result<Self> {
        let DirectXDevices {
            adapter,
            dxgi_factory,
            device,
            device_context,
            ..
        } = directx_devices;
        let dxgi_device = if disable_direct_composition {
            None
        } else {
            Some(device.cast().context("Creating DXGI device")?)
        };

        Ok(Self {
            adapter: adapter.clone(),
            dxgi_factory: dxgi_factory.clone(),
            device: device.clone(),
            device_context: device_context.clone(),
            dxgi_device,
        })
    }
}

/// 把场景缓冲上传到 GPU（quad / 阴影 / 下划线 / 精灵；路径瓦片按批绘制时上传）。
fn upload_scene_buffers_into(
    device: &ID3D11Device,
    device_context: &ID3D11DeviceContext,
    pipelines: &mut DirectXRenderPipelines,
    scene: &Scene,
) -> Result<()> {
    if !scene.shadows.is_empty() {
        pipelines
            .shadow_pipeline
            .update_buffer(device, device_context, &scene.shadows)?;
    }

    if !scene.quads.is_empty() {
        pipelines
            .quad_pipeline
            .update_buffer(device, device_context, &scene.quads)?;
    }

    if !scene.underlines.is_empty() {
        pipelines
            .underline_pipeline
            .update_buffer(device, device_context, &scene.underlines)?;
    }

    if !scene.monochrome_sprites.is_empty() {
        pipelines
            .mono_sprites
            .update_buffer(device, device_context, &scene.monochrome_sprites)?;
    }

    if !scene.subpixel_sprites.is_empty() {
        pipelines.subpixel_sprites.update_buffer(
            device,
            device_context,
            &scene.subpixel_sprites,
        )?;
    }

    if !scene.polychrome_sprites.is_empty() {
        pipelines
            .poly_sprites
            .update_buffer(device, device_context, &scene.polychrome_sprites)?;
    }

    Ok(())
}

/// 在 D3D11 设备上打开 D3D12 共享 fence 并等待到 `value`。
///
/// 生产者在另一 API（通常是 D3D12 视频解码）写入纹理后对共享 fence `Signal(value)`，
/// D3D11 用 `ID3D11Device5::OpenSharedFence` 打开同一 NT 句柄，`ID3D11DeviceContext4::Wait`
/// 等待到值后再采样，避免读到写入中的纹理。任何一步失败都返回 `false`（安全降级），
/// 句柄由生产者持有、可能在等待前已失效，不能 panic 也不能让整帧渲染失败。
/// 抽成自由函数是为了脱离 `BatchRenderer` 的其余依赖做真机单测。
fn wait_on_shared_fence(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    fence_handle: isize,
    value: u64,
) -> bool {
    // D3D11.3（Windows 10+）才支持跨 API 共享 fence；老设备降级跳过。
    let Ok(device5) = device.cast::<ID3D11Device5>() else {
        log::debug!("skip surface: device does not support ID3D11Device5");
        return false;
    };
    let mut fence: Option<ID3D11Fence> = None;
    if let Err(error) = unsafe {
        device5.OpenSharedFence(HANDLE(fence_handle as *mut core::ffi::c_void), &mut fence)
    } {
        log::debug!("skip surface: OpenSharedFence failed: {error:?}");
        return false;
    }
    let Some(fence) = fence else {
        log::debug!("skip surface: OpenSharedFence returned null");
        return false;
    };
    let Ok(context4) = context.cast::<ID3D11DeviceContext4>() else {
        log::debug!("skip surface: device context does not support ID3D11DeviceContext4");
        return false;
    };
    if let Err(error) = unsafe { context4.Wait(&fence, value) } {
        log::debug!("skip surface: fence wait failed: {error:?}");
        return false;
    }
    true
}

/// 批绘制的依赖打包：渲染器与 D4c 像素对拍测试共用同一份绘制代码，
/// 避免测试侧复制实现造成漂移。
struct BatchRenderer<'a> {
    device: &'a ID3D11Device,
    context: &'a ID3D11DeviceContext,
    pipelines: &'a mut DirectXRenderPipelines,
    globals: &'a DirectXGlobalElements,
    /// 视口深度范围按批调整：非 quad 批钉在 quad 游标两侧的深度中点
    /// （见 [`rgpui::quad_depth_between`]）。
    viewport: D3D11_VIEWPORT,
    /// 图集纹理视图查询：返回 `None` 时跳过该批精灵（与现有行为一致）。
    atlas_views: &'a dyn Fn(AtlasTextureId) -> Option<[Option<ID3D11ShaderResourceView>; 1]>,
}

impl BatchRenderer<'_> {
    fn draw_scene(&mut self, scene: &Scene) -> Result<()> {
        // 不透明通道先画：从前往后、写深度，被遮住的后续片元在深度测试处失败。
        self.draw_opaque_quads(scene.quads.len())?;

        // 视口深度游标（对齐上游 D2）：Quad 批的顶点着色器逐实例算深度，视口深度
        // 保持 (0,1)；其余批把视口 MinDepth=MaxDepth 钉在「已画完的最后一个 quad」与
        // 「下一个 quad」深度之间的中点，于是落在已画的不透明矩形后面就在深度测试处
        // 被剔除，不会再浮在矩形之上；同时也不会和下一个 quad 撞成同一深度。
        let depth_scale = quad_depth_scale(scene.quads.len());
        let mut quad_cursor: u32 = 0;
        for batch in scene.batches() {
            let depth = if matches!(&batch, PrimitiveBatch::Quads(_)) {
                None
            } else {
                Some(quad_depth_between(quad_cursor, depth_scale))
            };
            if let Some(depth) = depth {
                self.viewport.MinDepth = depth;
                self.viewport.MaxDepth = depth;
            } else {
                self.viewport.MinDepth = 0.0;
                self.viewport.MaxDepth = 1.0;
            }
            match batch {
                PrimitiveBatch::Shadows(range) => self.draw_shadows(range.start, range.len()),
                PrimitiveBatch::Quads(range) => {
                    quad_cursor += range.len() as u32;
                    self.draw_quads(range.start, range.len())
                }
                PrimitiveBatch::Paths(range) => self.draw_path_tiles(&scene.paths[range]),
                PrimitiveBatch::Underlines(range) => {
                    self.draw_underlines(range.start, range.len())
                }
                PrimitiveBatch::MonochromeSprites { texture_id, range } => {
                    self.draw_monochrome_sprites(texture_id, range.start, range.len())
                }
                PrimitiveBatch::SubpixelSprites { texture_id, range } => {
                    self.draw_subpixel_sprites(texture_id, range.start, range.len())
                }
                PrimitiveBatch::PolychromeSprites { texture_id, range } => {
                    self.draw_polychrome_sprites(texture_id, range.start, range.len())
                }
                PrimitiveBatch::Surfaces(range) => self.draw_surfaces(&scene.surfaces[range]),
            }
            .context(format!(
                "scene too large:\
            {} paths, {} shadows, {} quads, {} underlines, {} mono, {} subpixel, {} poly, {} surfaces",
                scene.paths.len(),
                scene.shadows.len(),
                scene.quads.len(),
                scene.underlines.len(),
                scene.monochrome_sprites.len(),
                scene.subpixel_sprites.len(),
                scene.polychrome_sprites.len(),
                scene.surfaces.len(),
            ))?;
        }
        Ok(())
    }

    fn draw_shadows(&self, start: usize, len: usize) -> Result<()> {
        if len == 0 {
            return Ok(());
        }
        self.pipelines.shadow_pipeline.draw_range(
            self.device,
            self.context,
            slice::from_ref(&self.viewport),
            slice::from_ref(&self.globals.global_params_buffer),
            4,
            start as u32,
            len as u32,
        )
    }

    fn draw_quads(&self, start: usize, len: usize) -> Result<()> {
        if len == 0 {
            return Ok(());
        }
        self.pipelines.quad_pipeline.draw_range(
            self.device,
            self.context,
            slice::from_ref(&self.viewport),
            slice::from_ref(&self.globals.global_params_buffer),
            4,
            start as u32,
            len as u32,
        )
    }

    /// 不透明通道：用 quad 管线的全量缓冲视图 + 不透明着色器，从前往后
    /// 画一遍（非候选实例在顶点着色器里被裁掉），开深度写、无混合。
    fn draw_opaque_quads(&self, quad_count: usize) -> Result<()> {
        if quad_count == 0 {
            return Ok(());
        }
        let quad_pipeline = &self.pipelines.quad_pipeline;
        let opaque = &self.pipelines.opaque_quads;
        set_pipeline_state(
            self.context,
            slice::from_ref(&quad_pipeline.view),
            D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
            slice::from_ref(&self.viewport),
            &opaque.vertex,
            &opaque.fragment,
            slice::from_ref(&self.globals.global_params_buffer),
            &opaque.blend_state,
            &opaque.depth_state,
        );
        unsafe {
            self.context.DrawInstanced(4, quad_count as u32, 0, 0);
        }
        Ok(())
    }

    /// 路径瓦片批：把批内路径平铺成绘制参数 / 曲线 / 瓦片三条数组，瓦片视图
    /// 按批区间绑定（实例下标批内从 0 起），曲线与绘制参数绑全量视图
    /// （`tile.paint` / `tile.curve_start` 是全帧下标）。
    fn draw_path_tiles(&mut self, paths: &[PaintedPath]) -> Result<()> {
        let mut paints = Vec::new();
        let mut curves = Vec::new();
        let mut tiles = Vec::new();
        for path in paths {
            path.append_to(&mut paints, &mut curves, &mut tiles);
        }
        if tiles.is_empty() {
            return Ok(());
        }

        self.pipelines
            .path_paints
            .update_buffer(self.device, self.context, paints.as_slice())?;
        self.pipelines
            .path_curves
            .update_buffer(self.device, self.context, curves.as_slice())?;
        self.pipelines.path_tile_pipeline.update_buffer(
            self.device,
            self.context,
            tiles.as_slice(),
        )?;

        let tile_view = create_buffer_view_range(
            self.device,
            &self.pipelines.path_tile_pipeline.buffer,
            0,
            tiles.len() as u32,
        )?;
        if tile_view.is_none() {
            return Ok(());
        }
        let Some(paints_view) = self.pipelines.path_paints.view.clone() else {
            return Ok(());
        };
        let Some(curves_view) = self.pipelines.path_curves.view.clone() else {
            return Ok(());
        };

        set_pipeline_state(
            self.context,
            slice::from_ref(&tile_view),
            D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
            slice::from_ref(&self.viewport),
            &self.pipelines.path_tile_pipeline.vertex,
            &self.pipelines.path_tile_pipeline.fragment,
            slice::from_ref(&self.globals.global_params_buffer),
            &self.pipelines.path_tile_pipeline.blend_state,
            &self.pipelines.path_tile_pipeline.depth_state,
        );
        let paints_binding = [Some(paints_view)];
        let curves_binding = [Some(curves_view)];
        unsafe {
            // t2 = 曲线，t3 = 绘制参数（与 HLSL 寄存器一致）。
            self.context.VSSetShaderResources(2, Some(&curves_binding));
            self.context.PSSetShaderResources(2, Some(&curves_binding));
            self.context.VSSetShaderResources(3, Some(&paints_binding));
            self.context.PSSetShaderResources(3, Some(&paints_binding));
            self.context.DrawInstanced(4, tiles.len() as u32, 0, 0);
        }
        Ok(())
    }

    fn draw_underlines(&self, start: usize, len: usize) -> Result<()> {
        if len == 0 {
            return Ok(());
        }
        self.pipelines.underline_pipeline.draw_range(
            self.device,
            self.context,
            slice::from_ref(&self.viewport),
            slice::from_ref(&self.globals.global_params_buffer),
            4,
            start as u32,
            len as u32,
        )
    }

    fn draw_monochrome_sprites(
        &self,
        texture_id: AtlasTextureId,
        start: usize,
        len: usize,
    ) -> Result<()> {
        if len == 0 {
            return Ok(());
        }
        // 纹理可能在场景构建后被释放（缓存视图重放旧绘制），此时跳过这批精灵。
        let Some(texture_binding) = (self.atlas_views)(texture_id) else {
            return Ok(());
        };
        self.pipelines.mono_sprites.draw_range_with_texture(
            self.device,
            self.context,
            &texture_binding,
            slice::from_ref(&self.viewport),
            slice::from_ref(&self.globals.global_params_buffer),
            slice::from_ref(&self.globals.sampler),
            start as u32,
            len as u32,
        )
    }

    fn draw_subpixel_sprites(
        &self,
        texture_id: AtlasTextureId,
        start: usize,
        len: usize,
    ) -> Result<()> {
        if len == 0 {
            return Ok(());
        }
        // 纹理可能在场景构建后被释放（缓存视图重放旧绘制），此时跳过这批精灵。
        let Some(texture_binding) = (self.atlas_views)(texture_id) else {
            return Ok(());
        };
        self.pipelines.subpixel_sprites.draw_range_with_texture(
            self.device,
            self.context,
            &texture_binding,
            slice::from_ref(&self.viewport),
            slice::from_ref(&self.globals.global_params_buffer),
            slice::from_ref(&self.globals.sampler),
            start as u32,
            len as u32,
        )
    }

    fn draw_polychrome_sprites(
        &self,
        texture_id: AtlasTextureId,
        start: usize,
        len: usize,
    ) -> Result<()> {
        if len == 0 {
            return Ok(());
        }
        // 纹理可能在场景构建后被释放（缓存视图重放旧绘制），此时跳过这批精灵。
        let Some(texture_binding) = (self.atlas_views)(texture_id) else {
            return Ok(());
        };
        self.pipelines.poly_sprites.draw_range_with_texture(
            self.device,
            self.context,
            &texture_binding,
            slice::from_ref(&self.viewport),
            slice::from_ref(&self.globals.global_params_buffer),
            slice::from_ref(&self.globals.sampler),
            start as u32,
            len as u32,
        )
    }

    /// 在采样外部帧前等待显式跨 API fence。
    ///
    /// 生产者在另一 API（通常是 D3D12 视频解码）写入纹理后对共享 fence `Signal(value)`，
    /// 本渲染器是 D3D11，用 `ID3D11Device5::OpenSharedFence` 打开同一句柄、
    /// `ID3D11DeviceContext4::Wait(fence, value)` 等待到值后再采样，避免读到写入中的纹理。
    /// 任何一步失败都返回 `false`（安全跳过该帧）：句柄由生产者持有，可能在等待前已失效，
    /// 不能 panic 也不能让整帧渲染失败。`fence_value == 0` 表示生产者用隐式同步，直接通过。
    fn wait_for_fence(&self, frame: &rgpui::SharedTextureFrame) -> bool {
        if frame.fence_value == 0 {
            return true;
        }
        if frame.fence_handle == 0 {
            log::debug!(
                "skip surface: fence value {} has no shared handle",
                frame.fence_value
            );
            return false;
        }
        wait_on_shared_fence(
            self.device,
            self.context,
            frame.fence_handle,
            frame.fence_value,
        )
    }

    /// 导入一帧外部共享纹理，返回绑定了整幅纹理的精灵实例与 SRV。
    ///
    /// 失败时返回 `None` 并跳过这一帧：外部句柄由生产者持有，可能在渲染前已失效
    /// （播放结束、设备丢失、生产者销毁），此时不能 panic 也不能让整帧渲染失败。
    /// 把一个纹理句柄导入成可建 SRV 的 `ID3D11Texture2D`。
    ///
    /// - `local`：纹理已由生产者在渲染器同一设备上创建，handle 是 IUnknown 指针，
    ///   借用后立即 clone 成强引用，省掉跨设备 `OpenSharedResource`。
    /// - 非 local：legacy DXGI 共享句柄，走 `OpenSharedResource`。
    ///
    /// 借用是 unsafe：指针必须指向有效且 vtable 匹配的纹理；生产者违约时安全降级。
    fn import_texture(&self, handle: isize, local: bool) -> Option<ID3D11Texture2D> {
        if handle == 0 {
            return None;
        }
        if local {
            let raw = handle as *mut core::ffi::c_void;
            let borrowed = unsafe { ID3D11Texture2D::from_raw_borrowed(&raw) };
            let Some(borrowed) = borrowed else {
                log::debug!("skip surface: null local texture pointer");
                return None;
            };
            Some(borrowed.clone())
        } else {
            let mut imported: Option<ID3D11Texture2D> = None;
            let result = unsafe {
                self.device
                    .OpenSharedResource(HANDLE(handle as *mut core::ffi::c_void), &mut imported)
            };
            if let Err(error) = result {
                log::debug!("skip surface: OpenSharedResource failed: {error:?}");
                return None;
            }
            imported
        }
    }

    /// 从纹理建一个全幅 tile 的 SRV（单平面路径）。
    fn make_srv(&self, texture: &ID3D11Texture2D) -> Option<ID3D11ShaderResourceView> {
        let mut srv = None;
        if let Err(error) = unsafe {
            self.device
                .CreateShaderResourceView(texture, None, Some(&mut srv))
        } {
            log::debug!("skip surface: CreateShaderResourceView failed: {error:?}");
            return None;
        }
        srv
    }

    /// 构造把整张纹理当一块 tile 的精灵实例（bounds/corner SDF 走默认）。
    fn surface_sprite(&self, surface: &PaintSurface, size: Size<DevicePixels>) -> PolychromeSprite {
        PolychromeSprite {
            order: surface.order,
            pad: 0,
            grayscale: false,
            opacity: 1.0,
            bounds: surface.bounds,
            content_mask: surface.content_mask,
            corner_radii: Corners::default(),
            tile: AtlasTile {
                texture_id: AtlasTextureId {
                    index: 0,
                    kind: AtlasTextureKind::Polychrome,
                },
                tile_id: TileId(0),
                padding: 0,
                bounds: Bounds {
                    origin: point(DevicePixels(0), DevicePixels(0)),
                    size,
                },
            },
            transformation: TransformationMatrix::unit(),
            tint_padding: [0; 2],
            tint: [1.0; 4],
        }
    }

    fn import_surface(
        &self,
        surface: &PaintSurface,
    ) -> Option<(PolychromeSprite, ID3D11ShaderResourceView)> {
        // 非 SharedTexture（如 wgpu 同设备纹理）不走 D3D11 导入路径。
        let rgpui::SurfaceSource::SharedTexture(frame) = &surface.source else {
            return None;
        };
        if !self.wait_for_fence(frame) {
            return None;
        }
        let texture = self.import_texture(frame.handle, frame.is_local_texture())?;
        let srv = self.make_srv(&texture)?;
        Some((self.surface_sprite(surface, frame.size), srv))
    }

    fn draw_surfaces(&mut self, surfaces: &[PaintSurface]) -> Result<()> {
        if surfaces.is_empty() {
            return Ok(());
        }

        // 每个 surface 有自己的纹理句柄，SRV/矩阵一次只能绑一份，故逐个绘制
        // （surface 数量很少）。逐帧重新导入拿到 COM 强引用，帧末释放，不跨帧缓存——
        // 句柄所有权与生命周期始终在生产者手里（见 SharedTextureFrame）。
        for surface in surfaces {
            // 非 SharedTexture（如 wgpu 同设备纹理）不走 D3D11 导入路径。
            let rgpui::SurfaceSource::SharedTexture(frame) = &surface.source else {
                continue;
            };
            if !self.wait_for_fence(frame) {
                continue;
            }

            // 双平面 YUV：Y(t0) + UV(t2) 两平面，逐帧矩阵经 b1 上传。
            if frame.is_bi_planar()
                && matches!(
                    frame.format_kind,
                    SurfaceFormatKind::Nv12 | SurfaceFormatKind::P010
                )
            {
                // local=true 走同设备指针；false 走 OpenSharedResource（跨设备解码器）。
                let local = frame.is_local_texture();
                let Some(y_texture) = self.import_texture(frame.handle, local) else {
                    continue;
                };
                let Some(uv_texture) = self.import_texture(frame.uv_handle, local) else {
                    continue;
                };
                let (Some(srv_y), Some(srv_uv)) =
                    (self.make_srv(&y_texture), self.make_srv(&uv_texture))
                else {
                    continue;
                };
                let Some(yuv_to_rgb_buffer) = self.globals.yuv_to_rgb_buffer.as_ref() else {
                    log::warn!("skip YUV surface: yuv_to_rgb_buffer 未创建");
                    continue;
                };
                let sprite = self.surface_sprite(surface, frame.size);
                let params: YuvToRgbParams = frame.color_space.to_rgb().into();
                update_buffer(self.context, yuv_to_rgb_buffer, slice::from_ref(&params))?;
                self.pipelines.surface_yuv.update_buffer(
                    self.device,
                    self.context,
                    slice::from_ref(&sprite),
                )?;
                self.pipelines.surface_yuv.draw_range_with_yuv(
                    self.device,
                    self.context,
                    slice::from_ref(&Some(srv_y)),
                    slice::from_ref(&Some(srv_uv)),
                    slice::from_ref(&self.globals.yuv_to_rgb_buffer),
                    slice::from_ref(&self.viewport),
                    slice::from_ref(&self.globals.global_params_buffer),
                    slice::from_ref(&self.globals.sampler),
                    0,
                    1,
                )?;
                continue;
            }

            // 单平面 RGBA：复用多色精灵采样着色器，整张纹理当一块 tile，UV 覆盖 0..1。
            let Some((sprite, srv)) = self.import_surface(surface) else {
                continue;
            };
            self.pipelines.surface_sprites.update_buffer(
                self.device,
                self.context,
                slice::from_ref(&sprite),
            )?;
            self.pipelines.surface_sprites.draw_range_with_texture(
                self.device,
                self.context,
                slice::from_ref(&Some(srv)),
                slice::from_ref(&self.viewport),
                slice::from_ref(&self.globals.global_params_buffer),
                slice::from_ref(&self.globals.sampler),
                0,
                1,
            )?;
        }
        Ok(())
    }
}

impl DirectXRenderer {
    /// 创建新的 DirectX 渲染器
    ///
    /// # 参数
    /// * `hwnd` - 窗口句柄
    /// * `directx_devices` - DirectX 设备引用
    /// * `disable_direct_composition` - 是否禁用 DirectComposition
    pub(crate) fn new(
        hwnd: HWND,
        directx_devices: &DirectXDevices,
        disable_direct_composition: bool,
    ) -> Result<Self> {
        if disable_direct_composition {
            log::info!("Direct Composition is disabled.");
        }

        let devices = DirectXRendererDevices::new(directx_devices, disable_direct_composition)
            .context("Creating DirectX devices")?;
        let atlas = Arc::new(DirectXAtlas::new(&devices.device, &devices.device_context));

        let resources = DirectXResources::new(&devices, 1, 1, hwnd, disable_direct_composition)
            .context("Creating DirectX resources")?;
        let globals = DirectXGlobalElements::new(&devices.device)
            .context("Creating DirectX global elements")?;
        let pipelines = DirectXRenderPipelines::new(&devices.device)
            .context("Creating DirectX render pipelines")?;

        let direct_composition = if disable_direct_composition {
            None
        } else {
            let dxgi_device = devices
                .dxgi_device
                .as_ref()
                .context("DirectComposition 需要 DXGI 设备")?;
            let composition =
                DirectComposition::new(dxgi_device, hwnd).context("Creating DirectComposition")?;
            composition
                .set_swap_chain(&resources.swap_chain)
                .context("Setting swap chain for DirectComposition")?;
            Some(composition)
        };

        let partial = crate::fast::partial::Partial::for_adapter(&devices.adapter);

        Ok(DirectXRenderer {
            hwnd,
            atlas,
            devices: Some(devices),
            resources: Some(resources),
            globals,
            pipelines,
            direct_composition,
            font_info: Self::get_font_info(),
            width: 1,
            height: 1,
            skip_draws: false,
            partial,
        })
    }

    /// 获取纹理图集
    pub(crate) fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        self.atlas.clone()
    }

    /// 借出底层 D3D11 设备与即时上下文（类型擦除后交给外部渲染器）。
    ///
    /// `devices` 为 `None` 表示设备丢失或尚未初始化，返回可恢复错误；不 panic。
    /// COM 引用计数 clone 由调用方持有，窗口关闭后依然有效。
    pub(crate) fn borrowed_render_device(&self) -> Result<WindowsRenderDevice> {
        let devices = self
            .devices
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("D3D11 设备不可用（设备丢失或尚未初始化）"))?;
        Ok(WindowsRenderDevice {
            device: devices.device.clone(),
            device_context: devices.device_context.clone(),
        })
    }

    fn pre_draw(&self, clear_color: &[f32; 4], quad_count: usize) -> Result<()> {
        let resources = self.resources.as_ref().expect("resources missing");
        let device_context = &self
            .devices
            .as_ref()
            .expect("devices missing")
            .device_context;
        update_buffer(
            device_context,
            self.globals.global_params_buffer.as_ref().unwrap(),
            &[GlobalParams {
                gamma_ratios: self.font_info.gamma_ratios,
                viewport_size: [resources.viewport.Width, resources.viewport.Height],
                grayscale_enhanced_contrast: self.font_info.grayscale_enhanced_contrast,
                subpixel_enhanced_contrast: self.font_info.subpixel_enhanced_contrast,
                is_bgr: self.font_info.is_bgr as u32,
                quad_count: quad_count as u32,
                _pad: [0; 2],
            }],
        )?;
        unsafe {
            device_context.ClearRenderTargetView(
                resources
                    .render_target_view
                    .as_ref()
                    .context("missing render target view")?,
                clear_color,
            );
            // 深度从 0 开始（「越大越近」），与主渲染目标一并绑定。
            device_context.ClearDepthStencilView(
                resources
                    .depth_stencil_view
                    .as_ref()
                    .context("missing depth stencil view")?,
                D3D11_CLEAR_DEPTH.0,
                0.0,
                0,
            );
            device_context.OMSetRenderTargets(
                Some(slice::from_ref(&resources.render_target_view)),
                resources.depth_stencil_view.as_ref(),
            );
            device_context.RSSetViewports(Some(slice::from_ref(&resources.viewport)));
        }
        Ok(())
    }

    #[inline]
    fn present(&mut self) -> Result<()> {
        let result = unsafe {
            self.resources
                .as_ref()
                .expect("resources missing")
                .swap_chain
                .Present(0, DXGI_PRESENT(0))
        };
        result.ok().context("Presenting swap chain failed")
    }

    /// 处理 GPU 设备丢失事件
    ///
    /// 当 GPU 设备丢失时（如驱动更新、显示器切换），重新创建所有渲染资源
    pub(crate) fn handle_device_lost(&mut self, directx_devices: &DirectXDevices) -> Result<()> {
        try_to_recover_from_device_lost(|| {
            self.handle_device_lost_impl(directx_devices)
                .context("DirectXRenderer handling device lost")
        })
    }

    fn handle_device_lost_impl(&mut self, directx_devices: &DirectXDevices) -> Result<()> {
        let disable_direct_composition = self.direct_composition.is_none();

        unsafe {
            #[cfg(debug_assertions)]
            if let Some(devices) = &self.devices {
                report_live_objects(&devices.device)
                    .context("Failed to report live objects after device lost")
                    .log_err();
            }

            self.resources.take();
            if let Some(devices) = &self.devices {
                devices.device_context.OMSetRenderTargets(None, None);
                devices.device_context.ClearState();
                devices.device_context.Flush();
                #[cfg(debug_assertions)]
                report_live_objects(&devices.device)
                    .context("Failed to report live objects after device lost")
                    .log_err();
            }

            self.direct_composition.take();
            self.devices.take();
        }

        let devices = DirectXRendererDevices::new(directx_devices, disable_direct_composition)
            .context("Recreating DirectX devices")?;
        let resources = DirectXResources::new(
            &devices,
            self.width,
            self.height,
            self.hwnd,
            disable_direct_composition,
        )
        .context("Creating DirectX resources")?;
        let globals = DirectXGlobalElements::new(&devices.device)
            .context("Creating DirectXGlobalElements")?;
        let pipelines = DirectXRenderPipelines::new(&devices.device)
            .context("Creating DirectXRenderPipelines")?;

        let direct_composition = if disable_direct_composition {
            None
        } else {
            let dxgi_device = devices
                .dxgi_device
                .as_ref()
                .context("DirectComposition 需要 DXGI 设备")?;
            let composition = DirectComposition::new(dxgi_device, self.hwnd)?;
            composition.set_swap_chain(&resources.swap_chain)?;
            Some(composition)
        };

        self.atlas
            .handle_device_lost(&devices.device, &devices.device_context);

        unsafe {
            devices.device_context.OMSetRenderTargets(
                Some(slice::from_ref(&resources.render_target_view)),
                resources.depth_stencil_view.as_ref(),
            );
        }
        self.devices = Some(devices);
        self.resources = Some(resources);
        self.globals = globals;
        self.pipelines = pipelines;
        self.direct_composition = direct_composition;
        self.skip_draws = true;
        // 图集纹理随设备重建，旧签名与 canvas 已失效，下一帧必须整帧绘制。
        self.partial.reset();
        Ok(())
    }

    /// 渲染 GPUI 场景到窗口
    ///
    /// # 参数
    /// * `scene` - 要渲染的场景
    /// * `background_appearance` - 窗口背景外观
    pub(crate) fn draw(
        &mut self,
        scene: &Scene,
        background_appearance: WindowBackgroundAppearance,
    ) -> Result<()> {
        if self.draw_partial(scene, background_appearance)? {
            return Ok(());
        }
        self.draw_into(scene, background_appearance)?;
        self.present()
    }

    /// D4 部分重绘：软件适配器上从上一帧 canvas 造当前帧，拷回交换链并提交。
    /// 返回 `true` 表示本帧已完整处理（含 present）。整帧路径返回 `false`。
    fn draw_partial(
        &mut self,
        scene: &Scene,
        background_appearance: WindowBackgroundAppearance,
    ) -> Result<bool> {
        if self.skip_draws || !self.partial.is_on() {
            return Ok(false);
        }
        let clear = match background_appearance {
            WindowBackgroundAppearance::Opaque => [1.0f32; 4],
            _ => [0.0f32; 4],
        };
        let devices = self.devices.as_ref().context("devices missing")?;
        let (device, context) = (devices.device.clone(), devices.device_context.clone());
        let context1 = match context.cast::<ID3D11DeviceContext1>() {
            Ok(c) => c,
            Err(_) => {
                self.partial.reset();
                return Ok(false);
            }
        };
        let size = (self.width, self.height);
        let uploaded = self.atlas.take_uploads();
        let mut partial = std::mem::take(&mut self.partial);
        let result = (|| -> Result<bool> {
            let Some(uploaded) = uploaded else {
                partial.reset();
                return Ok(false);
            };
            let canvas = {
                let mut drawer = PartialDrawer {
                    renderer: self,
                    scene,
                    clear,
                    saved: None,
                };
                partial.frame(
                    &device,
                    &context,
                    &context1,
                    size,
                    scene,
                    &uploaded,
                    &mut drawer,
                )?
            };
            let Some(canvas) = canvas else {
                return Ok(false);
            };
            let resources = self.resources.as_ref().context("resources missing")?;
            let buffer = resources
                .render_target
                .as_ref()
                .context("render target missing")?;
            // SAFETY: 两张纹理同尺寸同格式，都是活的渲染目标。
            unsafe { context.CopyResource(buffer, &canvas) };
            Ok(true)
        })();
        self.partial = partial;
        match result {
            Ok(true) => {
                self.present()?;
                Ok(true)
            }
            Ok(false) => Ok(false),
            Err(e) => {
                self.partial.reset();
                Err(e)
            }
        }
    }

    /// 把场景画进当前绑定的渲染目标，但不提交（`Present`）。
    ///
    /// 上屏与离屏读回共用这一段：差别只在渲染目标是谁、以及最后要不要 `Present`。
    fn draw_into(
        &mut self,
        scene: &Scene,
        background_appearance: WindowBackgroundAppearance,
    ) -> Result<()> {
        if self.skip_draws {
            // skip drawing this frame, we just recovered from a device lost event
            // and so likely do not have the textures anymore that are required for drawing
            return Ok(());
        }
        self.pre_draw(
            &match background_appearance {
                WindowBackgroundAppearance::Opaque => [1.0f32; 4],
                _ => [0.0f32; 4],
            },
            scene.quads.len(),
        )?;

        self.upload_scene_buffers(scene)?;
        self.draw_batches(scene)
    }

    /// 把场景的所有批次画一遍（不透明通道 + 混合通道），不含清屏与上传。
    /// partial 路径在 damage 的 scissor 内复用本方法。
    fn draw_batches(&mut self, scene: &Scene) -> Result<()> {
        let devices = self.devices.as_ref().context("devices missing")?;
        let resources = self.resources.as_ref().context("resources missing")?;
        let atlas = &self.atlas;
        let mut batches = BatchRenderer {
            device: &devices.device,
            context: &devices.device_context,
            pipelines: &mut self.pipelines,
            globals: &self.globals,
            viewport: resources.viewport,
            atlas_views: &|id| atlas.get_texture_view(id),
        };
        batches.draw_scene(scene)
    }

    /// 把场景离屏渲染成 RGBA 像素（视觉测试 / 导出用）。
    ///
    /// 换一张与窗口同尺寸、同格式的离屏渲染目标，再走一遍 [`Self::draw_into`]，
    /// 因此**不会**把这一帧提交到屏幕，也不影响窗口当前显示的内容；读回后把窗口的
    /// 渲染目标原样换回去。顶点缓冲与字形图集仍复用窗口那份渲染器资源，
    /// 所以像素结果与上屏路径一致。
    #[cfg(feature = "test-support")]
    pub(crate) fn render_to_image(
        &mut self,
        scene: &Scene,
        background_appearance: WindowBackgroundAppearance,
    ) -> Result<image::RgbaImage> {
        if self.skip_draws {
            anyhow::bail!("渲染器刚从设备丢失中恢复，本次不能离屏渲染");
        }

        let width = self.width.max(1);
        let height = self.height.max(1);
        let devices = self.devices.clone().context("devices missing")?;

        let target = create_offscreen_render_target(&devices.device, width, height)?;
        let mut target_view = None;
        unsafe {
            devices
                .device
                .CreateRenderTargetView(&target, None, Some(&mut target_view))?
        };
        let target_view = target_view.context("创建离屏渲染目标视图失败")?;

        // 换成离屏目标：`draw_paths_from_intermediate` 恢复主目标时读的也是
        // `resources.render_target_view`，所以整条绘制链路（含路径的中间纹理回贴）
        // 都会落到离屏目标上。
        let (previous_target, previous_view) = {
            let resources = self.resources.as_mut().context("resources missing")?;
            (
                resources.render_target.replace(target.clone()),
                resources.render_target_view.replace(target_view),
            )
        };

        let result = self.draw_into(scene, background_appearance).and_then(|()| {
            read_render_target(
                &devices.device,
                &devices.device_context,
                &target,
                width,
                height,
            )
        });

        // 无论成功与否都把窗口的渲染目标换回去，别让后续正常绘制画到离屏纹理上。
        if let Some(resources) = self.resources.as_mut() {
            resources.render_target = previous_target;
            resources.render_target_view = previous_view;
        }

        result
    }

    /// 调整渲染器大小以匹配新的窗口尺寸
    ///
    /// # 参数
    /// * `new_size` - 新的窗口尺寸（设备像素）
    pub(crate) fn resize(&mut self, new_size: Size<DevicePixels>) -> Result<()> {
        let width = new_size.width.0.max(1) as u32;
        let height = new_size.height.0.max(1) as u32;
        if self.width == width && self.height == height {
            return Ok(());
        }
        self.width = width;
        self.height = height;

        // Clear the render target before resizing
        let devices = self.devices.as_ref().context("devices missing")?;
        unsafe { devices.device_context.OMSetRenderTargets(None, None) };
        let resources = self.resources.as_mut().context("resources missing")?;
        resources.render_target.take();
        resources.render_target_view.take();

        // Resizing the swap chain requires a call to the underlying DXGI adapter, which can return the device removed error.
        // The app might have moved to a monitor that's attached to a different graphics device.
        // When a graphics device is removed or reset, the desktop resolution often changes, resulting in a window size change.
        // But here we just return the error, because we are handling device lost scenarios elsewhere.
        unsafe {
            resources
                .swap_chain
                .ResizeBuffers(
                    BUFFER_COUNT as u32,
                    width,
                    height,
                    RENDER_TARGET_FORMAT,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )
                .context("Failed to resize swap chain")?;
        }

        resources.recreate_resources(devices, width, height)?;

        unsafe {
            devices.device_context.OMSetRenderTargets(
                Some(slice::from_ref(&resources.render_target_view)),
                resources.depth_stencil_view.as_ref(),
            );
        }

        Ok(())
    }

    fn upload_scene_buffers(&mut self, scene: &Scene) -> Result<()> {
        let DirectXRenderer {
            devices, pipelines, ..
        } = self;
        let devices = devices.as_ref().context("devices missing")?;
        upload_scene_buffers_into(&devices.device, &devices.device_context, pipelines, scene)
    }

    /// 获取 GPU 规格信息
    pub(crate) fn gpu_specs(&self) -> Result<GpuSpecs> {
        let devices = self.devices.as_ref().context("devices missing")?;
        let desc = unsafe { devices.adapter.GetDesc1() }?;
        let is_software_emulated = (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0;
        let device_name = String::from_utf16_lossy(&desc.Description)
            .trim_matches(char::from(0))
            .to_string();
        let driver_name = match desc.VendorId {
            0x10DE => "NVIDIA Corporation".to_string(),
            0x1002 => "AMD Corporation".to_string(),
            0x8086 => "Intel Corporation".to_string(),
            id => format!("Unknown Vendor (ID: {:#X})", id),
        };
        let driver_version = match desc.VendorId {
            0x10DE => nvidia::get_driver_version(),
            0x1002 => amd::get_driver_version(),
            // For Intel and other vendors, we use the DXGI API to get the driver version.
            _ => dxgi::get_driver_version(&devices.adapter),
        }
        .context("Failed to get gpu driver info")
        .log_err()
        .unwrap_or("Unknown Driver".to_string());
        // 稳定身份取 DXGI LUID，不用设备名字（同名 OEM 卡 / 改名都会让名字失准）。
        let adapter_luid = desc.AdapterLuid;
        Ok(GpuSpecs {
            device_id: GpuDeviceId::WindowsLuid {
                low: adapter_luid.LowPart,
                high: adapter_luid.HighPart,
            },
            is_software_emulated,
            device_name,
            driver_name,
            driver_info: driver_version,
        })
    }

    /// 获取字体渲染信息（缓存的静态实例）
    pub(crate) fn get_font_info() -> &'static FontInfo {
        static CACHED_FONT_INFO: OnceLock<FontInfo> = OnceLock::new();
        CACHED_FONT_INFO.get_or_init(|| {
            let factory: IDWriteFactory5 =
                unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }
                    .expect("创建 DWrite 工厂失败");
            let render_params: IDWriteRenderingParams1 = unsafe {
                factory
                    .CreateRenderingParams()
                    .expect("创建渲染参数失败")
                    .cast()
                    .expect("渲染参数类型转换失败")
            };
            FontInfo {
                gamma_ratios: rgpui::get_gamma_correction_ratios(unsafe {
                    render_params.GetGamma()
                }),
                grayscale_enhanced_contrast: unsafe {
                    render_params.GetGrayscaleEnhancedContrast()
                },
                subpixel_enhanced_contrast: unsafe { render_params.GetEnhancedContrast() },
                is_bgr: unsafe { render_params.GetPixelGeometry() } == DWRITE_PIXEL_GEOMETRY_BGR,
            }
        })
    }

    /// 标记渲染器为可绘制状态
    ///
    /// 在 GPU 设备丢失恢复后调用，允许下一帧正常渲染
    pub(crate) fn mark_drawable(&mut self) {
        self.skip_draws = false;
    }
}

impl DirectXResources {
    pub fn new(
        devices: &DirectXRendererDevices,
        width: u32,
        height: u32,
        hwnd: HWND,
        disable_direct_composition: bool,
    ) -> Result<Self> {
        let swap_chain = if disable_direct_composition {
            create_swap_chain(&devices.dxgi_factory, &devices.device, hwnd, width, height)?
        } else {
            create_swap_chain_for_composition(
                &devices.dxgi_factory,
                &devices.device,
                width,
                height,
            )?
        };

        let (render_target, render_target_view, depth_stencil_view, viewport) =
            create_resources(devices, &swap_chain, width, height)?;
        set_rasterizer_state(&devices.device, &devices.device_context)?;

        Ok(Self {
            swap_chain,
            render_target: Some(render_target),
            render_target_view,
            depth_stencil_view,
            viewport,
        })
    }

    #[inline]
    fn recreate_resources(
        &mut self,
        devices: &DirectXRendererDevices,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let (render_target, render_target_view, depth_stencil_view, viewport) =
            create_resources(devices, &self.swap_chain, width, height)?;
        self.render_target = Some(render_target);
        self.render_target_view = render_target_view;
        self.depth_stencil_view = depth_stencil_view;
        self.viewport = viewport;
        Ok(())
    }
}

impl DirectXRenderPipelines {
    pub fn new(device: &ID3D11Device) -> Result<Self> {
        // 深度态：混合 quad 与所有非 quad 图元都只测不写（Greater，「越大越近」）；
        // 不透明 quad 测试并写入。非 quad 每批的视口深度钉在 quad 游标两侧的中点，
        // 落在不透明矩形之后的片元在深度测试处失败。
        let quad_depth_state = create_depth_stencil_state(device, true, false)?;
        let non_quad_depth_state = quad_depth_state.clone();
        let opaque_depth_state = create_depth_stencil_state(device, true, true)?;

        let shadow_pipeline = PipelineState::new(
            device,
            "shadow_pipeline",
            ShaderModule::Shadow,
            4,
            create_blend_state(device)?,
            non_quad_depth_state.clone(),
        )?;
        let quad_pipeline = PipelineState::new(
            device,
            "quad_pipeline",
            ShaderModule::Quad,
            64,
            create_blend_state(device)?,
            quad_depth_state,
        )?;
        let opaque_quads = OpaqueQuadPipeline {
            vertex: {
                let raw_shader =
                    RawShaderBytes::new(ShaderModule::OpaqueQuad, ShaderTarget::Vertex)?;
                create_vertex_shader(device, raw_shader.as_bytes())?
            },
            fragment: {
                let raw_shader =
                    RawShaderBytes::new(ShaderModule::OpaqueQuad, ShaderTarget::Fragment)?;
                create_fragment_shader(device, raw_shader.as_bytes())?
            },
            blend_state: create_opaque_blend_state(device)?,
            depth_state: opaque_depth_state,
        };
        let path_tile_pipeline = PipelineState::new(
            device,
            "path_tile_pipeline",
            ShaderModule::PathTile,
            64,
            create_blend_state(device)?,
            non_quad_depth_state.clone(),
        )?;
        let path_curves = InstanceBuffer::new(device, "path_curves", 256)?;
        let path_paints = InstanceBuffer::new(device, "path_paints", 16)?;
        let underline_pipeline = PipelineState::new(
            device,
            "underline_pipeline",
            ShaderModule::Underline,
            4,
            create_blend_state(device)?,
            non_quad_depth_state.clone(),
        )?;
        let mono_sprites = PipelineState::new(
            device,
            "monochrome_sprite_pipeline",
            ShaderModule::MonochromeSprite,
            512,
            create_blend_state(device)?,
            non_quad_depth_state.clone(),
        )?;
        let subpixel_sprites = PipelineState::new(
            device,
            "subpixel_sprite_pipeline",
            ShaderModule::SubpixelSprite,
            512,
            create_blend_state_for_subpixel_rendering(device)?,
            non_quad_depth_state.clone(),
        )?;
        let poly_sprites = PipelineState::new(
            device,
            "polychrome_sprite_pipeline",
            ShaderModule::PolychromeSprite,
            16,
            create_blend_state(device)?,
            non_quad_depth_state.clone(),
        )?;
        let surface_sprites = PipelineState::new(
            device,
            "surface_sprite_pipeline",
            ShaderModule::PolychromeSprite,
            16,
            create_blend_state(device)?,
            non_quad_depth_state.clone(),
        )?;
        let surface_yuv = PipelineState::new(
            device,
            "surface_yuv_pipeline",
            ShaderModule::SurfaceYuv,
            16,
            create_blend_state(device)?,
            non_quad_depth_state,
        )?;

        Ok(Self {
            shadow_pipeline,
            quad_pipeline,
            path_tile_pipeline,
            path_curves,
            path_paints,
            underline_pipeline,
            mono_sprites,
            subpixel_sprites,
            poly_sprites,
            surface_sprites,
            surface_yuv,
            opaque_quads,
        })
    }
}

impl DirectComposition {
    pub fn new(dxgi_device: &IDXGIDevice, hwnd: HWND) -> Result<Self> {
        let comp_device = get_comp_device(dxgi_device)?;
        let comp_target = unsafe { comp_device.CreateTargetForHwnd(hwnd, false) }?;
        let comp_visual = unsafe { comp_device.CreateVisual() }?;

        Ok(Self {
            comp_device,
            comp_target,
            comp_visual,
        })
    }

    pub fn set_swap_chain(&self, swap_chain: &IDXGISwapChain1) -> Result<()> {
        unsafe {
            self.comp_visual.SetContent(swap_chain)?;
            self.comp_target.SetRoot(&self.comp_visual)?;
            self.comp_device.Commit()?;
        }
        Ok(())
    }
}

impl DirectXGlobalElements {
    pub fn new(device: &ID3D11Device) -> Result<Self> {
        let global_params_buffer = unsafe {
            let desc = D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<GlobalParams>() as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..Default::default()
            };
            let mut buffer = None;
            device.CreateBuffer(&desc, None, Some(&mut buffer))?;
            buffer
        };

        let yuv_to_rgb_buffer = unsafe {
            let desc = D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<YuvToRgbParams>() as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..Default::default()
            };
            let mut buffer = None;
            device.CreateBuffer(&desc, None, Some(&mut buffer))?;
            buffer
        };

        let sampler = unsafe {
            let desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_WRAP,
                AddressV: D3D11_TEXTURE_ADDRESS_WRAP,
                AddressW: D3D11_TEXTURE_ADDRESS_WRAP,
                MipLODBias: 0.0,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_ALWAYS,
                BorderColor: [0.0; 4],
                MinLOD: 0.0,
                MaxLOD: D3D11_FLOAT32_MAX,
            };
            let mut output = None;
            device.CreateSamplerState(&desc, Some(&mut output))?;
            output
        };

        Ok(Self {
            global_params_buffer,
            yuv_to_rgb_buffer,
            sampler,
        })
    }
}

#[derive(Debug, Default)]
#[repr(C)]
struct GlobalParams {
    gamma_ratios: [f32; 4],
    viewport_size: [f32; 2],
    grayscale_enhanced_contrast: f32,
    subpixel_enhanced_contrast: f32,
    is_bgr: u32,
    /// 不透明通道反向索引用的全局 quad 数。
    quad_count: u32,
    _pad: [u32; 2],
}

/// YUV → RGB 转换系数（HLSL `YuvToRgbParams` cbuffer 的逐字节镜像）。
///
/// 每行一个 float4：xyz 是该行的 3 个矩阵系数，w 是该通道 bias。
/// 由核心 [`rgpui::YuvToRgb`] 推导，逐帧上传（b1）。
#[derive(Debug, Default, Clone, Copy)]
#[repr(C)]
struct YuvToRgbParams {
    row0: [f32; 4],
    row1: [f32; 4],
    row2: [f32; 4],
}

impl From<rgpui::YuvToRgb> for YuvToRgbParams {
    fn from(value: rgpui::YuvToRgb) -> Self {
        let m = value.matrix;
        let b = value.bias;
        Self {
            row0: [m[0], m[1], m[2], b[0]],
            row1: [m[3], m[4], m[5], b[1]],
            row2: [m[6], m[7], m[8], b[2]],
        }
    }
}

struct PipelineState<T> {
    label: &'static str,
    vertex: ID3D11VertexShader,
    fragment: ID3D11PixelShader,
    buffer: ID3D11Buffer,
    buffer_size: usize,
    view: Option<ID3D11ShaderResourceView>,
    blend_state: ID3D11BlendState,
    depth_state: ID3D11DepthStencilState,
    _marker: std::marker::PhantomData<T>,
}

impl<T> PipelineState<T> {
    fn new(
        device: &ID3D11Device,
        label: &'static str,
        shader_module: ShaderModule,
        buffer_size: usize,
        blend_state: ID3D11BlendState,
        depth_state: ID3D11DepthStencilState,
    ) -> Result<Self> {
        let vertex = {
            let raw_shader = RawShaderBytes::new(shader_module, ShaderTarget::Vertex)?;
            create_vertex_shader(device, raw_shader.as_bytes())?
        };
        let fragment = {
            let raw_shader = RawShaderBytes::new(shader_module, ShaderTarget::Fragment)?;
            create_fragment_shader(device, raw_shader.as_bytes())?
        };
        let buffer = create_buffer(device, std::mem::size_of::<T>(), buffer_size)?;
        let view = create_buffer_view(device, &buffer)?;

        Ok(PipelineState {
            label,
            vertex,
            fragment,
            buffer,
            buffer_size,
            view,
            blend_state,
            depth_state,
            _marker: std::marker::PhantomData,
        })
    }

    fn update_buffer(
        &mut self,
        device: &ID3D11Device,
        device_context: &ID3D11DeviceContext,
        data: &[T],
    ) -> Result<()> {
        if self.buffer_size < data.len() {
            let new_buffer_size = data.len().next_power_of_two();
            log::debug!(
                "Updating {} buffer size from {} to {}",
                self.label,
                self.buffer_size,
                new_buffer_size
            );
            let buffer = create_buffer(device, std::mem::size_of::<T>(), new_buffer_size)?;
            let view = create_buffer_view(device, &buffer)?;
            self.buffer = buffer;
            self.view = view;
            self.buffer_size = new_buffer_size;
        }
        update_buffer(device_context, &self.buffer, data)
    }

    fn draw_range(
        &self,
        device: &ID3D11Device,
        device_context: &ID3D11DeviceContext,
        viewport: &[D3D11_VIEWPORT],
        global_params: &[Option<ID3D11Buffer>],
        vertex_count: u32,
        first_instance: u32,
        instance_count: u32,
    ) -> Result<()> {
        let view = create_buffer_view_range(device, &self.buffer, first_instance, instance_count)?;
        set_pipeline_state(
            device_context,
            slice::from_ref(&view),
            D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
            viewport,
            &self.vertex,
            &self.fragment,
            global_params,
            &self.blend_state,
            &self.depth_state,
        );
        unsafe {
            device_context.DrawInstanced(vertex_count, instance_count, 0, 0);
        }
        Ok(())
    }

    fn draw_range_with_texture(
        &self,
        device: &ID3D11Device,
        device_context: &ID3D11DeviceContext,
        texture: &[Option<ID3D11ShaderResourceView>],
        viewport: &[D3D11_VIEWPORT],
        global_params: &[Option<ID3D11Buffer>],
        sampler: &[Option<ID3D11SamplerState>],
        first_instance: u32,
        instance_count: u32,
    ) -> Result<()> {
        let view = create_buffer_view_range(device, &self.buffer, first_instance, instance_count)?;
        set_pipeline_state(
            device_context,
            slice::from_ref(&view),
            D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
            viewport,
            &self.vertex,
            &self.fragment,
            global_params,
            &self.blend_state,
            &self.depth_state,
        );
        unsafe {
            device_context.PSSetSamplers(0, Some(sampler));
            device_context.VSSetShaderResources(0, Some(texture));
            device_context.PSSetShaderResources(0, Some(texture));
            device_context.DrawInstanced(4, instance_count, 0, 0);
        }
        Ok(())
    }

    /// 绘制双平面 YUV surface：在 `set_pipeline_state` 之后绑定 Y(t0)/UV(t2)
    /// 两平面与转换矩阵(b1)，实例缓冲仍在 t1（由 `set_pipeline_state` 绑定）。
    #[allow(clippy::too_many_arguments)]
    fn draw_range_with_yuv(
        &self,
        device: &ID3D11Device,
        device_context: &ID3D11DeviceContext,
        y_texture: &[Option<ID3D11ShaderResourceView>],
        uv_texture: &[Option<ID3D11ShaderResourceView>],
        yuv_params: &[Option<ID3D11Buffer>],
        viewport: &[D3D11_VIEWPORT],
        global_params: &[Option<ID3D11Buffer>],
        sampler: &[Option<ID3D11SamplerState>],
        first_instance: u32,
        instance_count: u32,
    ) -> Result<()> {
        let view = create_buffer_view_range(device, &self.buffer, first_instance, instance_count)?;
        set_pipeline_state(
            device_context,
            slice::from_ref(&view),
            D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
            viewport,
            &self.vertex,
            &self.fragment,
            global_params,
            &self.blend_state,
            &self.depth_state,
        );
        unsafe {
            device_context.PSSetSamplers(0, Some(sampler));
            // to_tile_position 在顶点着色器里用 t_sprite.GetDimensions 归一化坐标，
            // 因此 VS 的 t0 也必须绑到 Y 纹理，否则取到未绑定尺寸会让画面平铺。
            device_context.VSSetShaderResources(0, Some(y_texture));
            // t0 = Y，t2 = UV；t1 已被 set_pipeline_state 绑为实例缓冲。
            device_context.PSSetShaderResources(0, Some(y_texture));
            device_context.PSSetShaderResources(2, Some(uv_texture));
            device_context.PSSetConstantBuffers(1, Some(yuv_params));
            device_context.DrawInstanced(4, instance_count, 0, 0);
        }
        Ok(())
    }
}

// 路径与瓦片/曲线/绘制参数的 GPU 布局与核心 scene.rs 的同名类型一致，
// 直接复用 `rgpui::{PathCurve, PathTile, PathPaint}`，避免两处维护。

/// 部分重绘时供 `fast::partial` 调用的绘制接口。
///
/// 持有渲染器可变借用；每次 `begin` 临时把 canvas 的颜色/深度视图换进
/// `resources`，`drop` 时恢复——路径栅格化完成后会读回 `render_target_view`。
struct PartialDrawer<'a> {
    renderer: &'a mut DirectXRenderer,
    scene: &'a Scene,
    clear: [f32; 4],
    /// begin 前的窗口渲染目标，drop 时恢复。
    saved: Option<(
        Option<ID3D11RenderTargetView>,
        Option<ID3D11DepthStencilView>,
    )>,
}

impl crate::fast::partial::Drawer for PartialDrawer<'_> {
    fn clear(&self) -> [f32; 4] {
        self.clear
    }

    fn prepare(&mut self) -> Result<()> {
        self.renderer.upload_scene_buffers(self.scene)
    }

    fn begin(
        &mut self,
        color: &Option<ID3D11RenderTargetView>,
        depth: &Option<ID3D11DepthStencilView>,
        clear: [f32; 4],
    ) -> Result<()> {
        let resources = self
            .renderer
            .resources
            .as_mut()
            .context("resources missing")?;
        // 只保存一次：整帧路径里 begin 可能被调用多轮（每个 damage 矩形）。
        if self.saved.is_none() {
            self.saved = Some((
                resources.render_target_view.clone(),
                resources.depth_stencil_view.clone(),
            ));
        }
        resources.render_target_view = color.clone();
        resources.depth_stencil_view = depth.clone();
        self.renderer.pre_draw(&clear, self.scene.quads.len())
    }

    fn draw(&mut self) -> Result<()> {
        self.renderer.draw_batches(self.scene)
    }
}

impl Drop for PartialDrawer<'_> {
    fn drop(&mut self) {
        if let (Some(saved), Some(resources)) =
            (self.saved.take(), self.renderer.resources.as_mut())
        {
            resources.render_target_view = saved.0;
            resources.depth_stencil_view = saved.1;
        }
    }
}

impl Drop for DirectXRenderer {
    fn drop(&mut self) {
        #[cfg(debug_assertions)]
        if let Some(devices) = &self.devices {
            report_live_objects(&devices.device).ok();
        }
    }
}

#[inline]
fn get_comp_device(dxgi_device: &IDXGIDevice) -> Result<IDCompositionDevice> {
    Ok(unsafe { DCompositionCreateDevice(dxgi_device)? })
}

fn create_swap_chain_for_composition(
    dxgi_factory: &IDXGIFactory6,
    device: &ID3D11Device,
    width: u32,
    height: u32,
) -> Result<IDXGISwapChain1> {
    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: width,
        Height: height,
        Format: RENDER_TARGET_FORMAT,
        Stereo: false.into(),
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: BUFFER_COUNT as u32,
        // Composition SwapChains only support the DXGI_SCALING_STRETCH Scaling.
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
        AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
        Flags: 0,
    };
    Ok(unsafe { dxgi_factory.CreateSwapChainForComposition(device, &desc, None)? })
}

fn create_swap_chain(
    dxgi_factory: &IDXGIFactory6,
    device: &ID3D11Device,
    hwnd: HWND,
    width: u32,
    height: u32,
) -> Result<IDXGISwapChain1> {
    use windows::Win32::Graphics::Dxgi::DXGI_MWA_NO_ALT_ENTER;

    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: width,
        Height: height,
        Format: RENDER_TARGET_FORMAT,
        Stereo: false.into(),
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: BUFFER_COUNT as u32,
        Scaling: DXGI_SCALING_NONE,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
        AlphaMode: DXGI_ALPHA_MODE_IGNORE,
        Flags: 0,
    };
    let swap_chain =
        unsafe { dxgi_factory.CreateSwapChainForHwnd(device, hwnd, &desc, None, None) }?;
    unsafe { dxgi_factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER) }?;
    Ok(swap_chain)
}

#[inline]
fn create_resources(
    devices: &DirectXRendererDevices,
    swap_chain: &IDXGISwapChain1,
    width: u32,
    height: u32,
) -> Result<(
    ID3D11Texture2D,
    Option<ID3D11RenderTargetView>,
    Option<ID3D11DepthStencilView>,
    D3D11_VIEWPORT,
)> {
    let (render_target, render_target_view) =
        create_render_target_and_its_view(swap_chain, &devices.device)?;
    let depth_stencil_view = create_depth_stencil_and_view(&devices.device, width, height)?;
    let viewport = set_viewport(&devices.device_context, width as f32, height as f32);
    Ok((
        render_target,
        render_target_view,
        depth_stencil_view,
        viewport,
    ))
}

/// anti-overdraw 深度纹理（D32_FLOAT）与其深度模板视图。
/// 只返回视图：D3D11 的 DSV 自持纹理引用，纹理随视图存活。
#[inline]
fn create_depth_stencil_and_view(
    device: &ID3D11Device,
    width: u32,
    height: u32,
) -> Result<Option<ID3D11DepthStencilView>> {
    let texture = unsafe {
        let mut output = None;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_D32_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_DEPTH_STENCIL.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        device.CreateTexture2D(&desc, None, Some(&mut output))?;
        output.context("创建深度纹理失败")?
    };
    let mut view = None;
    unsafe { device.CreateDepthStencilView(&texture, None, Some(&mut view))? };
    Ok(view)
}

#[inline]
fn create_render_target_and_its_view(
    swap_chain: &IDXGISwapChain1,
    device: &ID3D11Device,
) -> Result<(ID3D11Texture2D, Option<ID3D11RenderTargetView>)> {
    let render_target: ID3D11Texture2D = unsafe { swap_chain.GetBuffer(0) }?;
    let mut render_target_view = None;
    unsafe { device.CreateRenderTargetView(&render_target, None, Some(&mut render_target_view))? };
    Ok((render_target, render_target_view))
}

/// 创建离屏渲染目标（与交换链同格式，默认用途，可作渲染目标）。
#[cfg(any(feature = "test-support", all(test, feature = "gpu-tests")))]
#[inline]
fn create_offscreen_render_target(
    device: &ID3D11Device,
    width: u32,
    height: u32,
) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: RENDER_TARGET_FORMAT,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
    texture.context("创建离屏渲染目标纹理失败")
}

/// 把离屏渲染目标读回成 RGBA8 像素（源格式是 BGRA，这里交换 R / B 通道）。
///
/// 默认用途的纹理不能直接 `Map`：先 `CopyResource` 到
/// `D3D11_USAGE_STAGING` + `CPU_ACCESS_READ` 的副本，再按行（行跨度是 `RowPitch`，
/// 通常大于 `width * 4`）拷进紧密排布的像素缓冲。
#[cfg(any(feature = "test-support", all(test, feature = "gpu-tests")))]
fn read_render_target(
    device: &ID3D11Device,
    device_context: &ID3D11DeviceContext,
    render_target: &ID3D11Texture2D,
    width: u32,
    height: u32,
) -> Result<image::RgbaImage> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: RENDER_TARGET_FORMAT,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut staging = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut staging))? };
    let staging = staging.context("创建读回纹理失败")?;

    unsafe { device_context.CopyResource(&staging, render_target) };

    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe { device_context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))? };

    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    for row in 0..height as usize {
        let source_row = unsafe { (mapped.pData as *const u8).add(row * mapped.RowPitch as usize) };
        for column in 0..width as usize {
            let source = unsafe { source_row.add(column * 4) };
            let offset = (row * width as usize + column) * 4;
            unsafe {
                pixels[offset] = *source.add(2);
                pixels[offset + 1] = *source.add(1);
                pixels[offset + 2] = *source;
                pixels[offset + 3] = *source.add(3);
            }
        }
    }

    unsafe { device_context.Unmap(&staging, 0) };

    image::RgbaImage::from_raw(width, height, pixels).context("读回像素尺寸与图像不符")
}

#[inline]
fn set_viewport(device_context: &ID3D11DeviceContext, width: f32, height: f32) -> D3D11_VIEWPORT {
    let viewport = [D3D11_VIEWPORT {
        TopLeftX: 0.0,
        TopLeftY: 0.0,
        Width: width,
        Height: height,
        MinDepth: 0.0,
        MaxDepth: 1.0,
    }];
    unsafe { device_context.RSSetViewports(Some(&viewport)) };
    viewport[0]
}

#[inline]
fn set_rasterizer_state(device: &ID3D11Device, device_context: &ID3D11DeviceContext) -> Result<()> {
    let desc = D3D11_RASTERIZER_DESC {
        FillMode: D3D11_FILL_SOLID,
        CullMode: D3D11_CULL_NONE,
        FrontCounterClockwise: false.into(),
        DepthBias: 0,
        DepthBiasClamp: 0.0,
        SlopeScaledDepthBias: 0.0,
        DepthClipEnable: true.into(),
        ScissorEnable: false.into(),
        MultisampleEnable: true.into(),
        AntialiasedLineEnable: false.into(),
    };
    let rasterizer_state = unsafe {
        let mut state = None;
        device.CreateRasterizerState(&desc, Some(&mut state))?;
        state.unwrap()
    };
    unsafe { device_context.RSSetState(&rasterizer_state) };
    Ok(())
}

// 参见 https://learn.microsoft.com/en-us/windows/win32/api/d3d11/ns-d3d11-d3d11_blend_desc
#[inline]
fn create_blend_state(device: &ID3D11Device) -> Result<ID3D11BlendState> {
    let mut desc = D3D11_BLEND_DESC::default();
    desc.RenderTarget[0].BlendEnable = true.into();
    desc.RenderTarget[0].BlendOp = D3D11_BLEND_OP_ADD;
    desc.RenderTarget[0].BlendOpAlpha = D3D11_BLEND_OP_ADD;
    desc.RenderTarget[0].SrcBlend = D3D11_BLEND_SRC_ALPHA;
    desc.RenderTarget[0].SrcBlendAlpha = D3D11_BLEND_ONE;
    desc.RenderTarget[0].DestBlend = D3D11_BLEND_INV_SRC_ALPHA;
    desc.RenderTarget[0].DestBlendAlpha = D3D11_BLEND_ONE;
    desc.RenderTarget[0].RenderTargetWriteMask = D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8;
    unsafe {
        let mut state = None;
        device.CreateBlendState(&desc, Some(&mut state))?;
        Ok(state.unwrap())
    }
}

#[inline]
fn create_blend_state_for_subpixel_rendering(device: &ID3D11Device) -> Result<ID3D11BlendState> {
    let mut desc = D3D11_BLEND_DESC::default();
    desc.RenderTarget[0].BlendEnable = true.into();
    desc.RenderTarget[0].BlendOp = D3D11_BLEND_OP_ADD;
    desc.RenderTarget[0].BlendOpAlpha = D3D11_BLEND_OP_ADD;
    desc.RenderTarget[0].SrcBlend = D3D11_BLEND_SRC1_COLOR;
    desc.RenderTarget[0].DestBlend = D3D11_BLEND_INV_SRC1_COLOR;
    // It does not make sense to draw transparent subpixel-rendered text, since it cannot be meaningfully alpha-blended onto anything else.
    desc.RenderTarget[0].SrcBlendAlpha = D3D11_BLEND_ONE;
    desc.RenderTarget[0].DestBlendAlpha = D3D11_BLEND_ZERO;
    desc.RenderTarget[0].RenderTargetWriteMask =
        D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8 & !D3D11_COLOR_WRITE_ENABLE_ALPHA.0 as u8;

    unsafe {
        let mut state = None;
        device.CreateBlendState(&desc, Some(&mut state))?;
        Ok(state.unwrap())
    }
}

/// 深度模板状态：`enabled=false` 关闭深度测试（非 quad 图元）；
/// `write=true` 时写入深度。比较一律 Greater——深度「越大越近」，
/// 不透明通道从前往后画，更远的片元直接失败。
#[inline]
fn create_depth_stencil_state(
    device: &ID3D11Device,
    enabled: bool,
    write: bool,
) -> Result<ID3D11DepthStencilState> {
    let desc = D3D11_DEPTH_STENCIL_DESC {
        DepthEnable: enabled.into(),
        DepthWriteMask: if write {
            D3D11_DEPTH_WRITE_MASK_ALL
        } else {
            D3D11_DEPTH_WRITE_MASK_ZERO
        },
        DepthFunc: D3D11_COMPARISON_GREATER,
        ..Default::default()
    };
    unsafe {
        let mut state = None;
        device.CreateDepthStencilState(&desc, Some(&mut state))?;
        Ok(state.unwrap())
    }
}

/// 不透明通道的混合状态：完全关闭混合，颜色直写。
#[inline]
fn create_opaque_blend_state(device: &ID3D11Device) -> Result<ID3D11BlendState> {
    let desc = D3D11_BLEND_DESC {
        RenderTarget: [D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: false.into(),
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            ..Default::default()
        }; 8],
        ..Default::default()
    };
    unsafe {
        let mut state = None;
        device.CreateBlendState(&desc, Some(&mut state))?;
        Ok(state.unwrap())
    }
}

#[inline]
fn create_vertex_shader(device: &ID3D11Device, bytes: &[u8]) -> Result<ID3D11VertexShader> {
    unsafe {
        let mut shader = None;
        device.CreateVertexShader(bytes, None, Some(&mut shader))?;
        Ok(shader.unwrap())
    }
}

#[inline]
fn create_fragment_shader(device: &ID3D11Device, bytes: &[u8]) -> Result<ID3D11PixelShader> {
    unsafe {
        let mut shader = None;
        device.CreatePixelShader(bytes, None, Some(&mut shader))?;
        Ok(shader.unwrap())
    }
}

#[inline]
fn create_buffer(
    device: &ID3D11Device,
    element_size: usize,
    buffer_size: usize,
) -> Result<ID3D11Buffer> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: (element_size * buffer_size) as u32,
        Usage: D3D11_USAGE_DYNAMIC,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        MiscFlags: D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32,
        StructureByteStride: element_size as u32,
    };
    let mut buffer = None;
    unsafe { device.CreateBuffer(&desc, None, Some(&mut buffer)) }?;
    Ok(buffer.unwrap())
}

#[inline]
fn create_buffer_view(
    device: &ID3D11Device,
    buffer: &ID3D11Buffer,
) -> Result<Option<ID3D11ShaderResourceView>> {
    let mut view = None;
    unsafe { device.CreateShaderResourceView(buffer, None, Some(&mut view)) }?;
    Ok(view)
}

#[inline]
fn create_buffer_view_range(
    device: &ID3D11Device,
    buffer: &ID3D11Buffer,
    first_element: u32,
    num_elements: u32,
) -> Result<Option<ID3D11ShaderResourceView>> {
    let desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_UNKNOWN,
        ViewDimension: D3D11_SRV_DIMENSION_BUFFER,
        Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
            Buffer: D3D11_BUFFER_SRV {
                Anonymous1: D3D11_BUFFER_SRV_0 {
                    FirstElement: first_element,
                },
                Anonymous2: D3D11_BUFFER_SRV_1 {
                    NumElements: num_elements,
                },
            },
        },
    };
    let mut view = None;
    unsafe { device.CreateShaderResourceView(buffer, Some(&desc), Some(&mut view)) }?;
    Ok(view)
}

#[inline]
fn update_buffer<T>(
    device_context: &ID3D11DeviceContext,
    buffer: &ID3D11Buffer,
    data: &[T],
) -> Result<()> {
    unsafe {
        let mut dest = std::mem::zeroed();
        device_context.Map(buffer, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut dest))?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), dest.pData as _, data.len());
        device_context.Unmap(buffer, 0);
    }
    Ok(())
}

#[inline]
fn set_pipeline_state(
    device_context: &ID3D11DeviceContext,
    buffer_view: &[Option<ID3D11ShaderResourceView>],
    topology: D3D_PRIMITIVE_TOPOLOGY,
    viewport: &[D3D11_VIEWPORT],
    vertex_shader: &ID3D11VertexShader,
    fragment_shader: &ID3D11PixelShader,
    global_params: &[Option<ID3D11Buffer>],
    blend_state: &ID3D11BlendState,
    depth_state: &ID3D11DepthStencilState,
) {
    unsafe {
        device_context.VSSetShaderResources(1, Some(buffer_view));
        device_context.PSSetShaderResources(1, Some(buffer_view));
        device_context.IASetPrimitiveTopology(topology);
        device_context.RSSetViewports(Some(viewport));
        device_context.VSSetShader(vertex_shader, None);
        device_context.PSSetShader(fragment_shader, None);
        device_context.VSSetConstantBuffers(0, Some(global_params));
        device_context.PSSetConstantBuffers(0, Some(global_params));
        device_context.OMSetBlendState(blend_state, None, 0xFFFFFFFF);
        device_context.OMSetDepthStencilState(depth_state, 0);
    }
}

#[cfg(debug_assertions)]
fn report_live_objects(device: &ID3D11Device) -> Result<()> {
    let debug_device: ID3D11Debug = device.cast()?;
    unsafe {
        debug_device.ReportLiveDeviceObjects(D3D11_RLDO_DETAIL)?;
    }
    Ok(())
}

const BUFFER_COUNT: usize = 3;

pub(crate) mod shader_resources {
    use anyhow::Result;

    #[cfg(debug_assertions)]
    use windows::{
        Win32::Graphics::{
            Direct3D::{
                Fxc::{D3DCOMPILE_DEBUG, D3DCOMPILE_SKIP_OPTIMIZATION},
                ID3DBlob,
            },
            Hlsl::D3D_COMPILE_STANDARD_FILE_INCLUDE,
        },
        core::Interface,
    };

    // 直接绑定 `d3dcompiler_47.dll` 的 `D3DCompileFromFile`。
    //
    // windows-rs 的包装函数要求 `&ID3DInclude`，而标准 include handler 是哨兵地址 1，
    // 无法构造合法引用；这里按原始 ABI 传指针，避免为哨兵值创建非法引用（UB）。
    #[cfg(debug_assertions)]
    #[link(name = "d3dcompiler_47", kind = "raw-dylib")]
    unsafe extern "system" {
        fn D3DCompileFromFile(
            pszfilename: *const u16,
            pdefines: *const core::ffi::c_void,
            pinclude: *mut core::ffi::c_void,
            pentrypoint: *const u8,
            ptarget: *const u8,
            flags1: u32,
            flags2: u32,
            ppcode: *mut *mut core::ffi::c_void,
            pperrormsgs: *mut *mut core::ffi::c_void,
        ) -> i32;
    }

    #[derive(Copy, Clone, Debug, Eq, PartialEq)]
    pub(crate) enum ShaderModule {
        Quad,
        OpaqueQuad,
        Shadow,
        Underline,
        PathTile,
        MonochromeSprite,
        SubpixelSprite,
        PolychromeSprite,
        SurfaceYuv,
        EmojiRasterization,
    }

    #[derive(Copy, Clone, Debug, Eq, PartialEq)]
    pub(crate) enum ShaderTarget {
        Vertex,
        Fragment,
    }

    pub(crate) struct RawShaderBytes<'t> {
        inner: &'t [u8],

        #[cfg(debug_assertions)]
        _blob: ID3DBlob,
    }

    impl<'t> RawShaderBytes<'t> {
        pub(crate) fn new(module: ShaderModule, target: ShaderTarget) -> Result<Self> {
            #[cfg(not(debug_assertions))]
            {
                Ok(Self::from_bytes(module, target))
            }
            #[cfg(debug_assertions)]
            {
                let blob = build_shader_blob(module, target)?;
                let inner = unsafe {
                    std::slice::from_raw_parts(
                        blob.GetBufferPointer() as *const u8,
                        blob.GetBufferSize(),
                    )
                };
                Ok(Self { inner, _blob: blob })
            }
        }

        pub(crate) fn as_bytes(&'t self) -> &'t [u8] {
            self.inner
        }

        #[cfg(not(debug_assertions))]
        fn from_bytes(module: ShaderModule, target: ShaderTarget) -> Self {
            let bytes = match module {
                ShaderModule::Quad => match target {
                    ShaderTarget::Vertex => QUAD_VERTEX_BYTES,
                    ShaderTarget::Fragment => QUAD_FRAGMENT_BYTES,
                },
                ShaderModule::OpaqueQuad => match target {
                    ShaderTarget::Vertex => OPAQUE_QUAD_VERTEX_BYTES,
                    ShaderTarget::Fragment => OPAQUE_QUAD_FRAGMENT_BYTES,
                },
                ShaderModule::Shadow => match target {
                    ShaderTarget::Vertex => SHADOW_VERTEX_BYTES,
                    ShaderTarget::Fragment => SHADOW_FRAGMENT_BYTES,
                },
                ShaderModule::Underline => match target {
                    ShaderTarget::Vertex => UNDERLINE_VERTEX_BYTES,
                    ShaderTarget::Fragment => UNDERLINE_FRAGMENT_BYTES,
                },
                ShaderModule::PathTile => match target {
                    ShaderTarget::Vertex => PATH_TILE_VERTEX_BYTES,
                    ShaderTarget::Fragment => PATH_TILE_FRAGMENT_BYTES,
                },
                ShaderModule::MonochromeSprite => match target {
                    ShaderTarget::Vertex => MONOCHROME_SPRITE_VERTEX_BYTES,
                    ShaderTarget::Fragment => MONOCHROME_SPRITE_FRAGMENT_BYTES,
                },
                ShaderModule::SubpixelSprite => match target {
                    ShaderTarget::Vertex => SUBPIXEL_SPRITE_VERTEX_BYTES,
                    ShaderTarget::Fragment => SUBPIXEL_SPRITE_FRAGMENT_BYTES,
                },
                ShaderModule::PolychromeSprite => match target {
                    ShaderTarget::Vertex => POLYCHROME_SPRITE_VERTEX_BYTES,
                    ShaderTarget::Fragment => POLYCHROME_SPRITE_FRAGMENT_BYTES,
                },
                ShaderModule::SurfaceYuv => match target {
                    ShaderTarget::Vertex => SURFACE_YUV_VERTEX_BYTES,
                    ShaderTarget::Fragment => SURFACE_YUV_FRAGMENT_BYTES,
                },
                ShaderModule::EmojiRasterization => match target {
                    ShaderTarget::Vertex => EMOJI_RASTERIZATION_VERTEX_BYTES,
                    ShaderTarget::Fragment => EMOJI_RASTERIZATION_FRAGMENT_BYTES,
                },
            };
            Self { inner: bytes }
        }
    }

    #[cfg(debug_assertions)]
    pub(super) fn build_shader_blob(entry: ShaderModule, target: ShaderTarget) -> Result<ID3DBlob> {
        unsafe {
            let shader_name = if matches!(entry, ShaderModule::EmojiRasterization) {
                "color_text_raster.hlsl"
            } else {
                "shaders.hlsl"
            };

            let entry = format!(
                "{}_{}\0",
                entry.as_str(),
                match target {
                    ShaderTarget::Vertex => "vertex",
                    ShaderTarget::Fragment => "fragment",
                }
            );
            let target = match target {
                ShaderTarget::Vertex => "vs_4_1\0",
                ShaderTarget::Fragment => "ps_4_1\0",
            };

            let mut compile_blob: *mut core::ffi::c_void = std::ptr::null_mut();
            let mut error_blob: *mut core::ffi::c_void = std::ptr::null_mut();
            let shader_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join(&format!("src/{}", shader_name))
                .canonicalize()?;
            let wide_path: Vec<u16> = shader_path
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();

            // 标准 include handler 是哨兵地址 1（`D3D_COMPILE_STANDARD_FILE_INCLUDE`）。
            let ret = D3DCompileFromFile(
                wide_path.as_ptr(),
                std::ptr::null(),
                D3D_COMPILE_STANDARD_FILE_INCLUDE as usize as *mut core::ffi::c_void,
                entry.as_ptr(),
                target.as_ptr(),
                D3DCOMPILE_DEBUG | D3DCOMPILE_SKIP_OPTIMIZATION,
                0,
                &mut compile_blob,
                &mut error_blob,
            );
            if ret < 0 {
                let message = if error_blob.is_null() {
                    format!("D3DCompileFromFile failed: 0x{ret:08x}")
                } else {
                    let error_blob = ID3DBlob::from_raw(error_blob);
                    std::ffi::CStr::from_ptr(error_blob.GetBufferPointer() as *const i8)
                        .to_string_lossy()
                        .into_owned()
                };
                log::error!("Shader compile error: {message}");
                return Err(anyhow::anyhow!("Compile error: {message}"));
            }
            if compile_blob.is_null() {
                anyhow::bail!("D3DCompileFromFile succeeded but returned a null blob");
            }
            Ok(ID3DBlob::from_raw(compile_blob))
        }
    }

    #[cfg(not(debug_assertions))]
    include!(concat!(env!("OUT_DIR"), "/shaders_bytes.rs"));

    #[cfg(debug_assertions)]
    impl ShaderModule {
        pub fn as_str(self) -> &'static str {
            match self {
                ShaderModule::Quad => "quad",
                ShaderModule::OpaqueQuad => "opaque_quad",
                ShaderModule::Shadow => "shadow",
                ShaderModule::Underline => "underline",
                ShaderModule::PathTile => "path_tile",
                ShaderModule::MonochromeSprite => "monochrome_sprite",
                ShaderModule::SubpixelSprite => "subpixel_sprite",
                ShaderModule::PolychromeSprite => "polychrome_sprite",
                ShaderModule::SurfaceYuv => "surface_yuv",
                ShaderModule::EmojiRasterization => "emoji_rasterization",
            }
        }
    }
}

mod nvidia {
    //! DirectX 渲染器实现
    //!
    //! 本模块使用 DirectX 11 提供 GPU 加速的 2D 渲染功能，包括：
    //! - 阴影、矩形、路径、下划线渲染
    //! - 单色、亚像素、彩色精灵渲染
    //! - DirectComposition 窗口合成支持
    //! - GPU 设备丢失恢复

    use std::{
        ffi::CStr,
        os::raw::{c_char, c_int, c_uint},
    };

    use anyhow::Result;
    use windows::{Win32::System::LibraryLoader::GetProcAddress, core::s};

    use crate::with_dll_library;

    // https://github.com/NVIDIA/nvapi/blob/7cb76fce2f52de818b3da497af646af1ec16ce27/nvapi_lite_common.h#L180
    const NVAPI_SHORT_STRING_MAX: usize = 64;

    // https://github.com/NVIDIA/nvapi/blob/7cb76fce2f52de818b3da497af646af1ec16ce27/nvapi_lite_common.h#L235
    #[allow(non_camel_case_types)]
    type NvAPI_ShortString = [c_char; NVAPI_SHORT_STRING_MAX];

    // https://github.com/NVIDIA/nvapi/blob/7cb76fce2f52de818b3da497af646af1ec16ce27/nvapi_lite_common.h#L447
    #[allow(non_camel_case_types)]
    type NvAPI_SYS_GetDriverAndBranchVersion_t = unsafe extern "C" fn(
        driver_version: *mut c_uint,
        build_branch_string: *mut NvAPI_ShortString,
    ) -> c_int;

    pub(super) fn get_driver_version() -> Result<String> {
        #[cfg(target_pointer_width = "64")]
        let nvidia_dll_name = s!("nvapi64.dll");
        #[cfg(target_pointer_width = "32")]
        let nvidia_dll_name = s!("nvapi.dll");

        with_dll_library(nvidia_dll_name, |nvidia_dll| unsafe {
            let nvapi_query_addr = GetProcAddress(nvidia_dll, s!("nvapi_QueryInterface"))
                .ok_or_else(|| anyhow::anyhow!("Failed to get nvapi_QueryInterface address"))?;
            let nvapi_query: extern "C" fn(u32) -> *mut () = std::mem::transmute(nvapi_query_addr);

            // https://github.com/NVIDIA/nvapi/blob/7cb76fce2f52de818b3da497af646af1ec16ce27/nvapi_interface.h#L41
            let nvapi_get_driver_version_ptr = nvapi_query(0x2926aaad);
            if nvapi_get_driver_version_ptr.is_null() {
                anyhow::bail!("Failed to get NVIDIA driver version function pointer");
            }
            let nvapi_get_driver_version: NvAPI_SYS_GetDriverAndBranchVersion_t =
                std::mem::transmute(nvapi_get_driver_version_ptr);

            let mut driver_version: c_uint = 0;
            let mut build_branch_string: NvAPI_ShortString = [0; NVAPI_SHORT_STRING_MAX];
            let result = nvapi_get_driver_version(
                &mut driver_version as *mut c_uint,
                &mut build_branch_string as *mut NvAPI_ShortString,
            );

            if result != 0 {
                anyhow::bail!(
                    "Failed to get NVIDIA driver version, error code: {}",
                    result
                );
            }
            let major = driver_version / 100;
            let minor = driver_version % 100;
            let branch_string = CStr::from_ptr(build_branch_string.as_ptr());
            Ok(format!(
                "{}.{} {}",
                major,
                minor,
                branch_string.to_string_lossy()
            ))
        })
    }
}

mod amd {
    use std::os::raw::{c_char, c_int, c_void};

    use anyhow::Result;
    use windows::{Win32::System::LibraryLoader::GetProcAddress, core::s};

    use crate::with_dll_library;

    // https://github.com/GPUOpen-LibrariesAndSDKs/AGS_SDK/blob/5d8812d703d0335741b6f7ffc37838eeb8b967f7/ags_lib/inc/amd_ags.h#L145
    const AGS_CURRENT_VERSION: i32 = (6 << 22) | (3 << 12);

    // https://github.com/GPUOpen-LibrariesAndSDKs/AGS_SDK/blob/5d8812d703d0335741b6f7ffc37838eeb8b967f7/ags_lib/inc/amd_ags.h#L204
    // This is an opaque type, using struct to represent it properly for FFI
    #[repr(C)]
    struct AGSContext {
        _private: [u8; 0],
    }

    #[repr(C)]
    pub struct AGSGPUInfo {
        pub driver_version: *const c_char,
        pub radeon_software_version: *const c_char,
        pub num_devices: c_int,
        pub devices: *mut c_void,
    }

    // https://github.com/GPUOpen-LibrariesAndSDKs/AGS_SDK/blob/5d8812d703d0335741b6f7ffc37838eeb8b967f7/ags_lib/inc/amd_ags.h#L429
    #[allow(non_camel_case_types)]
    type agsInitialize_t = unsafe extern "C" fn(
        version: c_int,
        config: *const c_void,
        context: *mut *mut AGSContext,
        gpu_info: *mut AGSGPUInfo,
    ) -> c_int;

    // https://github.com/GPUOpen-LibrariesAndSDKs/AGS_SDK/blob/5d8812d703d0335741b6f7ffc37838eeb8b967f7/ags_lib/inc/amd_ags.h#L436
    #[allow(non_camel_case_types)]
    type agsDeInitialize_t = unsafe extern "C" fn(context: *mut AGSContext) -> c_int;

    pub(super) fn get_driver_version() -> Result<String> {
        #[cfg(target_pointer_width = "64")]
        let amd_dll_name = s!("amd_ags_x64.dll");
        #[cfg(target_pointer_width = "32")]
        let amd_dll_name = s!("amd_ags_x86.dll");

        with_dll_library(amd_dll_name, |amd_dll| unsafe {
            let ags_initialize_addr = GetProcAddress(amd_dll, s!("agsInitialize"))
                .ok_or_else(|| anyhow::anyhow!("Failed to get agsInitialize address"))?;
            let ags_deinitialize_addr = GetProcAddress(amd_dll, s!("agsDeInitialize"))
                .ok_or_else(|| anyhow::anyhow!("Failed to get agsDeInitialize address"))?;

            let ags_initialize: agsInitialize_t = std::mem::transmute(ags_initialize_addr);
            let ags_deinitialize: agsDeInitialize_t = std::mem::transmute(ags_deinitialize_addr);

            let mut context: *mut AGSContext = std::ptr::null_mut();
            let mut gpu_info: AGSGPUInfo = AGSGPUInfo {
                driver_version: std::ptr::null(),
                radeon_software_version: std::ptr::null(),
                num_devices: 0,
                devices: std::ptr::null_mut(),
            };

            let result = ags_initialize(
                AGS_CURRENT_VERSION,
                std::ptr::null(),
                &mut context,
                &mut gpu_info,
            );
            if result != 0 {
                anyhow::bail!("Failed to initialize AMD AGS, error code: {}", result);
            }

            // Vulkan actually returns this as the driver version
            let software_version = if !gpu_info.radeon_software_version.is_null() {
                std::ffi::CStr::from_ptr(gpu_info.radeon_software_version)
                    .to_string_lossy()
                    .into_owned()
            } else {
                "Unknown Radeon Software Version".to_string()
            };

            let driver_version = if !gpu_info.driver_version.is_null() {
                std::ffi::CStr::from_ptr(gpu_info.driver_version)
                    .to_string_lossy()
                    .into_owned()
            } else {
                "Unknown Radeon Driver Version".to_string()
            };

            ags_deinitialize(context);
            Ok(format!("{} ({})", software_version, driver_version))
        })
    }
}

mod dxgi {
    use windows::{
        Win32::Graphics::Dxgi::{IDXGIAdapter1, IDXGIDevice},
        core::Interface,
    };

    pub(super) fn get_driver_version(adapter: &IDXGIAdapter1) -> anyhow::Result<String> {
        let number = unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID as _) }?;
        Ok(format!(
            "{}.{}.{}.{}",
            number >> 48,
            (number >> 32) & 0xFFFF,
            (number >> 16) & 0xFFFF,
            number & 0xFFFF
        ))
    }
}

/// `SharedTextureFrame` 的标志语义是纯核心逻辑、不依赖 GPU，
/// 单独成模块以免随 `gpu-tests` feature 一起被门控掉（见 TODO S10）。
#[cfg(test)]
mod shared_texture_frame_flag_tests {
    /// 标志是显式选择的：默认构造保持 legacy 共享句柄语义，只有 new_local_texture 置位。
    /// 纯 core 逻辑、不需要 GPU，反证「改动破坏 legacy 默认路径」。
    #[test]
    fn shared_texture_frame_local_flag_is_explicit() {
        use rgpui::{DevicePixels, SharedTextureFrame, size};
        let sz = size(DevicePixels(4), DevicePixels(4));

        let legacy = SharedTextureFrame::new(123, sz, 42);
        assert!(
            !legacy.is_local_texture(),
            "new() 必须保持 legacy 共享句柄语义"
        );
        assert!(!legacy.local_texture);
        assert_eq!(legacy.handle, 123);
        assert_eq!(legacy.size, sz);
        assert_eq!(legacy.format, 42);
        assert_eq!(legacy.fence_value, 0);

        let local = SharedTextureFrame::new_local_texture(456, sz, 42);
        assert!(local.is_local_texture(), "new_local_texture() 必须置位");
        assert!(local.local_texture);
        assert_eq!(local.handle, 456);
        assert_eq!(local.size, sz);
        assert_eq!(local.format, 42);

        let fenced = local.with_fence(7);
        assert!(fenced.is_local_texture(), "with_fence 应保留 local 标志");
        assert_eq!(fenced.fence_value, 7);
    }
}

#[cfg(all(test, feature = "gpu-tests"))]
mod readback_tests {
    use super::{
        BatchRenderer, DirectXGlobalElements, DirectXRenderPipelines, GlobalParams,
        create_depth_stencil_and_view, create_offscreen_render_target, read_render_target,
        set_rasterizer_state, set_viewport, update_buffer, upload_scene_buffers_into,
        wait_on_shared_fence,
    };
    use crate::fast::partial::Drawer as _;
    use crate::gpu_test_support::warp_device_or_skip;
    use anyhow::Result;
    use rgpui::{PaintedPath, Quad, Scene, Underline};
    use std::slice;
    use windows::Win32::Foundation::{GENERIC_ALL, HMODULE};
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CLEAR_DEPTH, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice,
        ID3D11DepthStencilView, ID3D11Device, ID3D11DeviceContext, ID3D11RenderTargetView,
    };
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_FENCE_FLAG_SHARED, D3D12CreateDevice, ID3D12Device, ID3D12Fence,
    };
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIAdapter1, IDXGIFactory6,
    };
    use windows::core::Interface as _;

    /// 跨 API fence 等待：D3D12 生产者 signal 的共享 fence 能被 D3D11 渲染器等待。
    ///
    /// S3① 的真机机械验证。关键点：shared fence 的 NT 句柄**要求两端在同一 adapter**
    /// （诊断实测：D3D12 硬件 adapter + D3D11 WARP 时 `OpenSharedFence` 返回 E_INVALIDARG
    /// 0x80070057）。所以这里枚举 software adapter，D3D11 与 D3D12 都用同一个 adapter 建设备。
    /// 生产者在 D3D12 上建共享 fence → Signal(7) → 导出 NT 句柄，D3D11 侧
    /// `OpenSharedFence` + `Wait(7)` 立即通过（fence 已完成）。
    /// 负向：无效句柄返回 false（安全降级，不 panic）；值 0 由上层短路，这里不测。
    #[test]
    fn d3d12_shared_fence_is_waited_by_d3d11() {
        const TEST: &str = "d3d12_shared_fence_is_waited_by_d3d11";

        // 1) 找一个 software adapter（Microsoft Basic Render Driver）。
        let factory: IDXGIFactory6 = unsafe { CreateDXGIFactory1() }.unwrap_or_else(|e| {
            crate::gpu_test_support::report_skip(TEST, &format!("CreateDXGIFactory1 失败: {e:?}"));
            panic!("DXGI factory 应能创建");
        });
        let adapter = (0..8)
            .filter_map(|i| unsafe { factory.EnumAdapters1(i) }.ok())
            .find(|a| {
                unsafe { a.GetDesc1() }
                    .map(|d| d.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0)
                    .unwrap_or(false)
            });
        let Some(adapter): Option<IDXGIAdapter1> = adapter else {
            crate::gpu_test_support::report_skip(TEST, "找不到 software adapter");
            return;
        };

        // 2) 同一 adapter 上建 D3D11（D3D_DRIVER_TYPE_UNKNOWN + 显式 adapter）与 D3D12 设备。
        let mut d3d11: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        let created = unsafe {
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut d3d11),
                None,
                Some(&mut context),
            )
        };
        let (Ok(()), Some(device), Some(context)) = (created, d3d11, context) else {
            crate::gpu_test_support::report_skip(TEST, "software adapter 上建 D3D11 设备失败");
            return;
        };
        let mut d3d12: Option<ID3D12Device> = None;
        if unsafe { D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut d3d12) }.is_err() {
            crate::gpu_test_support::report_skip(TEST, "software adapter 上建 D3D12 设备失败");
            return;
        }
        let Some(d3d12) = d3d12 else {
            crate::gpu_test_support::report_skip(TEST, "D3D12CreateDevice 返回空设备");
            return;
        };

        // 3) D3D12 建共享 fence → Signal(7) → 导出 NT 句柄。
        let fence: ID3D12Fence = unsafe {
            d3d12
                .CreateFence(0, D3D12_FENCE_FLAG_SHARED)
                .expect("共享 fence 应能创建")
        };
        unsafe { fence.Signal(7) }.expect("fence signal 应成功");
        let handle = unsafe {
            d3d12
                .CreateSharedHandle(&fence, None, GENERIC_ALL.0, None)
                .expect("共享句柄应能导出")
        };

        // 4) D3D11 侧等待已完成的值：应立即通过（不阻塞）。
        assert!(
            wait_on_shared_fence(&device, &context, handle.0 as isize, 7),
            "同 adapter 上 D3D11 应能打开并等待 D3D12 signal 过的共享 fence"
        );

        // 5) 负向：无效句柄安全降级为 false，而不是 panic。
        assert!(
            !wait_on_shared_fence(&device, &context, 0, 7),
            "无效 fence 句柄应安全跳过"
        );
    }

    /// 离屏目标读回：通道顺序（BGRA -> RGBA）与尺寸都要对。
    ///
    /// 这条覆盖 `render_to_image` 的后半段（建离屏目标 -> 复制到 staging -> Map 读回），
    /// 用纯红做断言可以顺便验出「忘了交换 R / B」的错误 —— 绿色是对称的，测不出来。
    #[test]
    fn offscreen_target_reads_back_bgra_as_rgba() {
        let Some((device, device_context)) =
            warp_device_or_skip("offscreen_target_reads_back_bgra_as_rgba")
        else {
            return;
        };

        let target = create_offscreen_render_target(&device, 4, 3).expect("离屏渲染目标应能创建");
        let mut view = None;
        unsafe { device.CreateRenderTargetView(&target, None, Some(&mut view)) }
            .expect("渲染目标视图应能创建");
        let view = view.expect("渲染目标视图不能为空");
        unsafe { device_context.ClearRenderTargetView(&view, &[1.0, 0.0, 0.0, 1.0]) };

        let image = read_render_target(&device, &device_context, &target, 4, 3)
            .expect("离屏目标应能读回像素");

        assert_eq!(image.dimensions(), (4, 3));
        for pixel in image.pixels() {
            assert_eq!(pixel.0, [255, 0, 0, 255], "读回的像素应是红色且通道不串");
        }
    }

    /// anti-overdraw 端到端（WARP）：
    /// 1) 不透明通道从前往后画、写深度——近处绿块遮住远处红块；
    /// 2) 混合通道把「实心不透明矩形」整个裁掉——清空重画后像素保持清屏色。
    #[test]
    fn opaque_channel_occludes_and_blended_channel_culls_opaque_rects() {
        use super::{
            DirectXGlobalElements, DirectXRenderPipelines, GlobalParams,
            create_depth_stencil_and_view, set_pipeline_state, set_rasterizer_state, set_viewport,
            update_buffer,
        };
        use rgpui::{
            Bounds, ContentMask, Hsla, Quad, ScaledPixels, hsla, point, size, solid_background,
        };
        use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP;
        use windows::Win32::Graphics::Direct3D11::D3D11_CLEAR_DEPTH;

        let Some((device, device_context)) =
            warp_device_or_skip("opaque_channel_occludes_and_blended_channel_culls_opaque_rects")
        else {
            return;
        };

        let mut pipelines = DirectXRenderPipelines::new(&device).expect("管线应能创建");
        let globals = DirectXGlobalElements::new(&device).expect("全局参数应能创建");
        update_buffer(
            &device_context,
            globals.global_params_buffer.as_ref().unwrap(),
            &[GlobalParams {
                gamma_ratios: [1.0, 0.0, 0.0, 0.0],
                viewport_size: [8.0, 8.0],
                grayscale_enhanced_contrast: 0.0,
                subpixel_enhanced_contrast: 0.0,
                is_bgr: 0,
                quad_count: 2,
                _pad: [0; 2],
            }],
        )
        .expect("全局参数应能上传");

        let red = hsla(0.0, 1.0, 0.5, 1.0);
        let green = hsla(0.33, 1.0, 0.5, 1.0);
        let solid = |color: Hsla, depth: f32| -> Quad {
            let bounds = Bounds {
                origin: point(ScaledPixels(0.0), ScaledPixels(0.0)),
                size: size(ScaledPixels(8.0), ScaledPixels(8.0)),
            };
            Quad {
                bounds,
                content_mask: ContentMask { bounds },
                background: solid_background(color),
                border_color: color,
                depth,
                ..Quad::default()
            }
        };
        // 排序后的场景序：红远（先画）、绿近（后画），深度按「越大越近」。
        let quads = [solid(red, 0.4), solid(green, 0.8)];
        pipelines
            .quad_pipeline
            .update_buffer(&device, &device_context, &quads)
            .expect("quad 缓冲应能更新");

        let target = create_offscreen_render_target(&device, 8, 8).expect("离屏目标应能创建");
        let mut rtv_option = None;
        unsafe { device.CreateRenderTargetView(&target, None, Some(&mut rtv_option)) }
            .expect("渲染目标视图应能创建");
        let rtv = rtv_option.expect("渲染目标视图不能为空");
        let rtv_slot: Option<windows::Win32::Graphics::Direct3D11::ID3D11RenderTargetView> =
            Some(rtv);
        let dsv = create_depth_stencil_and_view(&device, 8, 8)
            .expect("深度视图应能创建")
            .expect("深度视图不能为空");
        let viewport = set_viewport(&device_context, 8.0, 8.0);
        set_rasterizer_state(&device, &device_context).expect("光栅化状态应能设置");

        let clear = |device_context: &ID3D11DeviceContext, color: [f32; 4]| unsafe {
            device_context.ClearRenderTargetView(rtv_slot.as_ref().unwrap(), &color);
            device_context.ClearDepthStencilView(&dsv, D3D11_CLEAR_DEPTH.0, 0.0, 0);
            device_context.OMSetRenderTargets(Some(std::slice::from_ref(&rtv_slot)), Some(&dsv));
        };

        // 第一段：不透明通道（反向索引：instance 0 → quad 1 绿，instance 1 → quad 0 红）。
        clear(&device_context, [1.0, 1.0, 1.0, 1.0]);
        set_pipeline_state(
            &device_context,
            std::slice::from_ref(&pipelines.quad_pipeline.view),
            D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
            std::slice::from_ref(&viewport),
            &pipelines.opaque_quads.vertex,
            &pipelines.opaque_quads.fragment,
            std::slice::from_ref(&globals.global_params_buffer),
            &pipelines.opaque_quads.blend_state,
            &pipelines.opaque_quads.depth_state,
        );
        unsafe { device_context.DrawInstanced(4, quads.len() as u32, 0, 0) };

        let image = read_render_target(&device, &device_context, &target, 8, 8)
            .expect("不透明通道后应能读回");
        for pixel in image.pixels() {
            assert!(
                (pixel.0[1] as i16 - 255).abs() <= 8 && pixel.0[0] < 40,
                "近处不透明绿应完全遮住远处红: {:?}",
                pixel.0
            );
        }

        // 第二段：只走混合通道——两个都是不透明矩形，应在顶点着色器被裁掉，
        // 深度缓冲里还留着绿写入的深度，但没有任何东西被重画。
        clear(&device_context, [0.0, 0.0, 1.0, 1.0]);
        set_pipeline_state(
            &device_context,
            std::slice::from_ref(&pipelines.quad_pipeline.view),
            D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
            std::slice::from_ref(&viewport),
            &pipelines.quad_pipeline.vertex,
            &pipelines.quad_pipeline.fragment,
            std::slice::from_ref(&globals.global_params_buffer),
            &pipelines.quad_pipeline.blend_state,
            &pipelines.quad_pipeline.depth_state,
        );
        unsafe { device_context.DrawInstanced(4, quads.len() as u32, 0, 0) };

        let image = read_render_target(&device, &device_context, &target, 8, 8)
            .expect("混合通道后应能读回");
        for pixel in image.pixels() {
            assert_eq!(
                pixel.0,
                [0, 0, 255, 255],
                "不透明矩形应被混合通道整个剔除: {:?}",
                pixel.0
            );
        }
    }

    /// 环绕数路径渲染端到端（WARP，D3）：
    /// `PathBuilder::fill` 产出三角形曲线 → CPU 分桶成瓦片 → path_tile 管线
    /// 逐像素算环绕数，内部实心、外部透明、边缘带部分覆盖。
    #[test]
    fn path_tile_pipeline_fills_triangle_with_winding() {
        use super::{
            DirectXGlobalElements, DirectXRenderPipelines, GlobalParams, create_buffer_view_range,
            set_pipeline_state, set_rasterizer_state, set_viewport, update_buffer,
        };
        use rgpui::{
            Bounds, ContentMask, PaintedPath, PathBuilder, hsla, point, px, size, solid_background,
        };
        use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP;

        let Some((device, device_context)) =
            warp_device_or_skip("path_tile_pipeline_fills_triangle_with_winding")
        else {
            return;
        };

        let mut pipelines = DirectXRenderPipelines::new(&device).expect("管线应能创建");
        let globals = DirectXGlobalElements::new(&device).expect("全局参数应能创建");
        update_buffer(
            &device_context,
            globals.global_params_buffer.as_ref().unwrap(),
            &[GlobalParams {
                gamma_ratios: [1.0, 0.0, 0.0, 0.0],
                viewport_size: [16.0, 16.0],
                grayscale_enhanced_contrast: 0.0,
                subpixel_enhanced_contrast: 0.0,
                is_bgr: 0,
                quad_count: 0,
                _pad: [0; 2],
            }],
        )
        .expect("全局参数应能上传");

        // 三角形 (2,2)-(14,2)-(8,14)，实心红，scale 1.0。
        let mut builder = PathBuilder::fill();
        builder.add_polygon(
            &[
                point(px(2.), px(2.)),
                point(px(14.), px(2.)),
                point(px(8.), px(14.)),
            ],
            true,
        );
        let path = builder.build().expect("三角形路径应能构建");
        let full = Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(16.), px(16.)),
        };
        let painted = PaintedPath::new(
            path,
            1.0,
            ContentMask { bounds: full },
            solid_background(hsla(0.0, 1.0, 0.5, 1.0)),
        );
        let mut paints: Vec<rgpui::PathPaint> = Vec::new();
        let mut curves: Vec<rgpui::PathCurve> = Vec::new();
        let mut tiles: Vec<rgpui::PathTile> = Vec::new();
        painted.append_to(&mut paints, &mut curves, &mut tiles);
        assert!(!tiles.is_empty(), "分桶应产出瓦片");

        pipelines
            .path_paints
            .update_buffer(&device, &device_context, paints.as_slice())
            .expect("绘制参数缓冲应能更新");
        pipelines
            .path_curves
            .update_buffer(&device, &device_context, curves.as_slice())
            .expect("曲线缓冲应能更新");
        pipelines
            .path_tile_pipeline
            .update_buffer(&device, &device_context, tiles.as_slice())
            .expect("瓦片缓冲应能更新");

        let target = create_offscreen_render_target(&device, 16, 16).expect("离屏目标应能创建");
        let mut rtv_option = None;
        unsafe { device.CreateRenderTargetView(&target, None, Some(&mut rtv_option)) }
            .expect("渲染目标视图应能创建");
        let rtv = rtv_option.as_ref().expect("渲染目标视图不能为空").clone();
        unsafe { device_context.ClearRenderTargetView(&rtv, &[0.0, 0.0, 0.0, 0.0]) };
        let viewport = set_viewport(&device_context, 16.0, 16.0);
        set_rasterizer_state(&device, &device_context).expect("光栅化状态应能设置");
        unsafe {
            device_context.OMSetRenderTargets(Some(std::slice::from_ref(&rtv_option)), None);
        }

        // 与 draw_path_tiles 相同的绑定口径：t1 = 本批瓦片区间视图，
        // t2 = 全量曲线，t3 = 全量绘制参数。
        let tile_view = create_buffer_view_range(
            &device,
            &pipelines.path_tile_pipeline.buffer,
            0,
            tiles.len() as u32,
        )
        .expect("瓦片区间视图应能创建");
        assert!(tile_view.is_some(), "瓦片区间视图不能为空");
        let paints_view = pipelines
            .path_paints
            .view
            .as_ref()
            .expect("绘制参数视图应存在")
            .clone();
        let curves_view = pipelines
            .path_curves
            .view
            .as_ref()
            .expect("曲线视图应存在")
            .clone();

        set_pipeline_state(
            &device_context,
            std::slice::from_ref(&tile_view),
            D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
            std::slice::from_ref(&viewport),
            &pipelines.path_tile_pipeline.vertex,
            &pipelines.path_tile_pipeline.fragment,
            std::slice::from_ref(&globals.global_params_buffer),
            &pipelines.path_tile_pipeline.blend_state,
            &pipelines.path_tile_pipeline.depth_state,
        );
        unsafe {
            // t2 = 曲线，t3 = 绘制参数（与 HLSL 寄存器一致）。
            device_context.VSSetShaderResources(2, Some(&[Some(curves_view.clone())]));
            device_context.PSSetShaderResources(2, Some(&[Some(curves_view)]));
            device_context.VSSetShaderResources(3, Some(&[Some(paints_view.clone())]));
            device_context.PSSetShaderResources(3, Some(&[Some(paints_view)]));
            device_context.DrawInstanced(4, tiles.len() as u32, 0, 0);
        }

        let image = read_render_target(&device, &device_context, &target, 16, 16)
            .expect("路径绘制后应能读回");
        let px = |x: u32, y: u32| image.get_pixel(x, y).0;
        // 内部点：红色不透明。
        let inside = px(8, 8);
        assert!(
            inside[0] >= 215 && inside[1] <= 40 && inside[2] <= 40 && inside[3] >= 215,
            "三角形内部应为红色不透明（读回 BGRA->RGBA），实际 {inside:?}"
        );
        // 外部点：透明。
        for (x, y) in [(0u32, 0u32), (15, 0), (0, 15), (1, 1)] {
            let outside = px(x, y);
            assert_eq!(
                outside[3], 0,
                "三角形外部 ({x},{y}) 应透明，实际 {outside:?}"
            );
        }
    }

    /// 真实渲染的对拍抽屉：在 WARP 设备上按 `draw_batches` / `draw_path_tiles`
    /// 的口径把场景画进「当前绑定的渲染目标」。像素对拍的两侧（partial
    /// canvas 与整帧参考）共用它，因此像素差异只可能来自 partial 机制本身
    /// （canvas 拷贝、`CopySubresourceRegion` 搬移、`ClearView`、scissor）。
    struct SceneDrawer {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        pipelines: DirectXRenderPipelines,
        globals: DirectXGlobalElements,
        scene: Scene,
        size: (f32, f32),
    }

    impl SceneDrawer {
        fn new(device: &ID3D11Device, context: &ID3D11DeviceContext, size: (f32, f32)) -> Self {
            let pipelines = DirectXRenderPipelines::new(device).expect("管线应能创建");
            let globals = DirectXGlobalElements::new(device).expect("全局参数应能创建");
            Self {
                device: device.clone(),
                context: context.clone(),
                pipelines,
                globals,
                scene: Scene::default(),
                size,
            }
        }

        /// 批绘制：与渲染器共用 [`BatchRenderer`]（含路径瓦片批）。
        fn batches(&mut self, scene: &Scene) -> Result<()> {
            let viewport = set_viewport(&self.context, self.size.0, self.size.1);
            let mut batches = BatchRenderer {
                device: &self.device,
                context: &self.context,
                pipelines: &mut self.pipelines,
                globals: &self.globals,
                viewport,
                atlas_views: &|_| None,
            };
            batches.draw_scene(scene)
        }

        /// 整帧参考：把 `scene` 画进离屏目标（含深度）并读回像素。
        fn render_full_frame(&mut self, scene: Scene) -> Result<image::RgbaImage> {
            let (width, height) = (self.size.0 as u32, self.size.1 as u32);
            let target = create_offscreen_render_target(&self.device, width, height)?;
            let mut view = None;
            unsafe {
                self.device
                    .CreateRenderTargetView(&target, None, Some(&mut view))
            }?;
            let view = view.expect("渲染目标视图应能创建");
            let depth = create_depth_stencil_and_view(&self.device, width, height)?
                .expect("深度视图应能创建");

            self.scene = scene;
            self.prepare()?;
            self.begin(&Some(view), &Some(depth), [0.0; 4])?;
            self.draw()?;
            read_render_target(&self.device, &self.context, &target, width, height)
        }
    }

    impl crate::fast::partial::Drawer for SceneDrawer {
        fn clear(&self) -> [f32; 4] {
            [0.0; 4]
        }

        fn prepare(&mut self) -> Result<()> {
            // 全局参数按帧上传：不透明通道的反向索引需要全局 quad 数
            // （与渲染器 pre_draw 同口径）。
            update_buffer(
                &self.context,
                self.globals.global_params_buffer.as_ref().unwrap(),
                &[GlobalParams {
                    gamma_ratios: [1.0, 0.0, 0.0, 0.0],
                    viewport_size: [self.size.0, self.size.1],
                    grayscale_enhanced_contrast: 0.0,
                    subpixel_enhanced_contrast: 0.0,
                    is_bgr: 0,
                    quad_count: self.scene.quads.len() as u32,
                    _pad: [0; 2],
                }],
            )?;
            // 场景缓冲与渲染器的 upload_scene_buffers 共用同一份上传代码。
            upload_scene_buffers_into(
                &self.device,
                &self.context,
                &mut self.pipelines,
                &self.scene,
            )
        }

        fn begin(
            &mut self,
            color: &Option<ID3D11RenderTargetView>,
            depth: &Option<ID3D11DepthStencilView>,
            clear: [f32; 4],
        ) -> Result<()> {
            unsafe {
                self.context
                    .OMSetRenderTargets(Some(slice::from_ref(color)), depth.as_ref());
                if let Some(view) = color {
                    self.context.ClearRenderTargetView(view, &clear);
                }
                if let Some(view) = depth {
                    self.context
                        .ClearDepthStencilView(view, D3D11_CLEAR_DEPTH.0, 0.0, 0);
                }
            }
            set_rasterizer_state(&self.device, &self.context)?;
            set_viewport(&self.context, self.size.0, self.size.1);
            Ok(())
        }

        fn draw(&mut self) -> Result<()> {
            // draw_path_tiles 需要 &mut self，先把场景取出来避开借用冲突。
            let scene = std::mem::take(&mut self.scene);
            let result = self.batches(&scene);
            self.scene = scene;
            result
        }
    }

    /// 对拍场景：不透明绿块（下层）+ 红色三角形路径 + 蓝色下划线。
    /// 视口深度游标（D2 backlog）：插入更晚的不透明矩形必须盖住先画的非 quad
    /// 图元。修复前非 quad 关闭深度测试，会浮在最先绘制的不透明通道之上。
    #[test]
    fn opaque_quad_occludes_earlier_underline() {
        use rgpui::{Bounds, ContentMask, ScaledPixels, hsla, point, size, solid_background};

        let Some((device, context)) = warp_device_or_skip("opaque_quad_occludes_earlier_underline")
        else {
            return;
        };
        let mut drawer = SceneDrawer::new(&device, &context, (16.0, 16.0));

        let bounds = Bounds {
            origin: point(ScaledPixels(0.0), ScaledPixels(0.0)),
            size: size(ScaledPixels(16.0), ScaledPixels(16.0)),
        };
        let mut scene = Scene::default();
        // 先插红下划线（非 quad），再插覆盖它的不透明绿矩形。
        scene.insert_primitive(Underline {
            order: 0,
            pad: 0,
            bounds,
            content_mask: ContentMask { bounds },
            color: hsla(0.0, 1.0, 0.5, 1.0),
            thickness: ScaledPixels(16.0),
            wavy: 0,
        });
        scene.insert_primitive(Quad {
            bounds,
            content_mask: ContentMask { bounds },
            background: solid_background(hsla(0.33, 1.0, 0.5, 1.0)),
            border_color: hsla(0.33, 1.0, 0.5, 1.0),
            ..Quad::default()
        });
        scene.finish();

        let image = drawer.render_full_frame(scene).expect("整帧应能渲染读回");
        let px = image.get_pixel(8, 8).0;
        assert!(
            px[1] >= 215 && px[0] <= 40 && px[2] <= 40 && px[3] >= 215,
            "后画的不透明绿矩形应盖住先画的红下划线，实际 {px:?}"
        );
    }

    /// 外阴影只在自身 shape bounds 外与先画方块重叠时，也必须按完整高斯尾部排序，
    /// 否则不透明 prepass 会把 halo 沿方块边缘裁成斜楔。
    #[test]
    fn shadow_halo_overlaps_earlier_opaque_quad_in_paint_order() {
        use rgpui::{
            Bounds, ContentMask, Corners, ScaledPixels, Shadow, hsla, point, size, solid_background,
        };

        let Some((device, context)) =
            warp_device_or_skip("shadow_halo_overlaps_earlier_opaque_quad_in_paint_order")
        else {
            return;
        };
        let mut drawer = SceneDrawer::new(&device, &context, (80.0, 64.0));
        let full = Bounds {
            origin: point(ScaledPixels(0.0), ScaledPixels(0.0)),
            size: size(ScaledPixels(80.0), ScaledPixels(64.0)),
        };
        let earlier = Bounds {
            origin: point(ScaledPixels(0.0), ScaledPixels(20.0)),
            size: size(ScaledPixels(24.0), ScaledPixels(24.0)),
        };
        let shape = Bounds {
            origin: point(ScaledPixels(32.0), ScaledPixels(20.0)),
            size: size(ScaledPixels(28.0), ScaledPixels(24.0)),
        };
        let blur_radius = ScaledPixels(12.0);
        let mut scene = Scene::default();
        scene.insert_primitive(Quad {
            bounds: earlier,
            content_mask: ContentMask { bounds: full },
            background: solid_background(hsla(0.33, 1.0, 0.5, 1.0)),
            border_color: hsla(0.33, 1.0, 0.5, 1.0),
            ..Quad::default()
        });
        scene.insert_primitive(Shadow {
            order: 0,
            blur_radius,
            bounds: shape.dilate(blur_radius * 3.0),
            shape_bounds: shape,
            corner_radii: Corners::default(),
            content_mask: ContentMask { bounds: full },
            color: hsla(0.0, 0.0, 0.0, 0.8),
            element_bounds: shape,
            element_corner_radii: Corners::default(),
            inset: 0,
            pad: 0,
        });
        scene.finish();
        assert!(
            scene.shadows[0].order > scene.quads[0].order,
            "halo 与先画方块重叠时，后画阴影必须排在方块之后"
        );

        let image = drawer.render_full_frame(scene).expect("整帧应能渲染读回");
        let pixel = image.get_pixel(16, 32).0;
        assert!(
            pixel[1] < 245 && pixel[0] < 40 && pixel[2] < 40 && pixel[3] >= 250,
            "先画绿色方块上的阴影 halo 应可见，实际 {pixel:?}"
        );
    }

    /// 外阴影晚于同形状不透明面板绘制时，也不能把模糊后的形状内部涂暗。
    #[test]
    fn drop_shadow_does_not_darken_its_shape_interior() {
        use rgpui::{
            Bounds, ContentMask, Corners, ScaledPixels, Shadow, hsla, point, size, solid_background,
        };

        let Some((device, context)) =
            warp_device_or_skip("drop_shadow_does_not_darken_its_shape_interior")
        else {
            return;
        };
        let mut drawer = SceneDrawer::new(&device, &context, (80.0, 64.0));
        let full = Bounds {
            origin: point(ScaledPixels(0.0), ScaledPixels(0.0)),
            size: size(ScaledPixels(80.0), ScaledPixels(64.0)),
        };
        let shape = Bounds {
            origin: point(ScaledPixels(24.0), ScaledPixels(20.0)),
            size: size(ScaledPixels(32.0), ScaledPixels(24.0)),
        };
        let blur_radius = ScaledPixels(12.0);
        let mut scene = Scene::default();
        scene.insert_primitive(Quad {
            bounds: shape,
            content_mask: ContentMask { bounds: full },
            background: solid_background(hsla(0.33, 1.0, 0.5, 1.0)),
            border_color: hsla(0.33, 1.0, 0.5, 1.0),
            ..Quad::default()
        });
        scene.insert_primitive(Shadow {
            order: 0,
            blur_radius,
            bounds: shape.dilate(blur_radius * 3.0),
            shape_bounds: shape,
            corner_radii: Corners::default(),
            content_mask: ContentMask { bounds: full },
            color: hsla(0.0, 0.0, 0.0, 0.8),
            element_bounds: shape,
            element_corner_radii: Corners::default(),
            inset: 0,
            pad: 0,
        });
        scene.finish();
        assert!(scene.shadows[0].order > scene.quads[0].order);

        let image = drawer.render_full_frame(scene).expect("整帧应能渲染读回");
        let center = image.get_pixel(40, 32).0;
        assert!(
            center[1] >= 245 && center[0] < 40 && center[2] < 40 && center[3] >= 250,
            "外阴影不应涂暗自身形状内部，实际 {center:?}"
        );
        let halo = image.get_pixel(70, 32).0;
        assert!(
            halo[3] > 0 && halo[3] < 250,
            "形状外侧仍应保留可见的阴影 halo，实际 {halo:?}"
        );
    }

    /// 多个外阴影必须共用元素边框盒作为裁剪边界，否则双层阴影会被切成两圈分离的环带。
    #[test]
    fn multiple_drop_shadows_share_element_clip() {
        use rgpui::{Bounds, ContentMask, Corners, ScaledPixels, Shadow, hsla, point, size};

        let Some((device, context)) =
            warp_device_or_skip("multiple_drop_shadows_share_element_clip")
        else {
            return;
        };
        let mut drawer = SceneDrawer::new(&device, &context, (80.0, 64.0));
        let full = Bounds {
            origin: point(ScaledPixels(0.0), ScaledPixels(0.0)),
            size: size(ScaledPixels(80.0), ScaledPixels(64.0)),
        };
        let element = Bounds {
            origin: point(ScaledPixels(20.0), ScaledPixels(20.0)),
            size: size(ScaledPixels(40.0), ScaledPixels(20.0)),
        };
        let shape_far = Bounds {
            origin: point(ScaledPixels(22.0), ScaledPixels(26.0)),
            size: size(ScaledPixels(36.0), ScaledPixels(20.0)),
        };
        let shape_near = Bounds {
            origin: point(ScaledPixels(21.0), ScaledPixels(21.0)),
            size: size(ScaledPixels(38.0), ScaledPixels(20.0)),
        };
        let shadow = |shape: Bounds<ScaledPixels>, blur_radius: ScaledPixels| Shadow {
            order: 0,
            blur_radius,
            bounds: shape.dilate(blur_radius * 3.0),
            shape_bounds: shape,
            corner_radii: Corners::default(),
            content_mask: ContentMask { bounds: full },
            color: hsla(0.0, 0.0, 0.0, 0.8),
            element_bounds: element,
            element_corner_radii: Corners::default(),
            inset: 0,
            pad: 0,
        };

        let mut scene = Scene::default();
        scene.insert_primitive(shadow(shape_far, ScaledPixels(12.0)));
        scene.insert_primitive(shadow(shape_near, ScaledPixels(6.0)));
        scene.finish();

        let image = drawer.render_full_frame(scene).expect("整帧应能渲染读回");
        let inside = image.get_pixel(21, 30).0;
        assert_eq!(inside[3], 0, "元素内部不应出现阴影环，实际 {inside:?}");
        let above = image.get_pixel(40, 40).0[3];
        let below = image.get_pixel(40, 41).0[3];
        assert!(
            above > 0 && below > 0,
            "元素下方应可见阴影: {above}/{below}"
        );
        assert!(
            (above as i16 - below as i16).abs() <= 24,
            "两层阴影不应在各自形状边界处突变: {above}/{below}"
        );
    }

    /// `translate` 把三角形整体平移，制造「其余不变、路径移动」的帧间变化。
    fn comparison_scene(translate: f32) -> Scene {
        use rgpui::{PathBuilder, ScaledPixels, hsla, point, px, size as gsize, solid_background};
        let mut scene = Scene::default();
        // 不透明绿块：(0,0)-(16,8)，走不透明通道并写深度。
        let quad_bounds = rgpui::Bounds {
            origin: point(ScaledPixels(0.0), ScaledPixels(0.0)),
            size: gsize(ScaledPixels(16.0), ScaledPixels(8.0)),
        };
        scene.insert_primitive(Quad {
            bounds: quad_bounds,
            content_mask: rgpui::ContentMask {
                bounds: quad_bounds,
            },
            background: solid_background(hsla(0.33, 1.0, 0.5, 1.0)),
            border_color: hsla(0.33, 1.0, 0.5, 1.0),
            ..Quad::default()
        });
        // 红色三角形路径（叠在绿块上，混合通道；深度口径与整帧一致）。
        let mut builder = PathBuilder::fill();
        builder.add_polygon(
            &[
                point(px(2.0 + translate), px(9.0)),
                point(px(14.0 + translate), px(9.0)),
                point(px(8.0 + translate), px(21.0)),
            ],
            true,
        );
        let path = builder.build().expect("三角形路径应能构建");
        let mask = rgpui::Bounds {
            origin: point(px(0.0), px(0.0)),
            size: gsize(px(32.0), px(32.0)),
        };
        scene.insert_primitive(PaintedPath::new(
            path,
            1.0,
            rgpui::ContentMask { bounds: mask },
            solid_background(hsla(0.0, 1.0, 0.5, 1.0)),
        ));
        // 蓝色下划线（两帧不变）。
        let underline_bounds = rgpui::Bounds {
            origin: point(ScaledPixels(1.0), ScaledPixels(26.0)),
            size: gsize(ScaledPixels(30.0), ScaledPixels(2.0)),
        };
        scene.insert_primitive(Underline {
            order: 0,
            pad: 0,
            bounds: underline_bounds,
            content_mask: rgpui::ContentMask {
                bounds: underline_bounds,
            },
            color: hsla(0.66, 1.0, 0.5, 1.0),
            thickness: ScaledPixels(2.0),
            wavy: 0,
        });
        scene.finish();
        scene
    }

    /// D4c 像素对拍（partial redraw 的验收门槛）：
    /// 同一串场景分别走 partial canvas 与整帧参考路径，逐字节比对。
    /// 帧 A 全量绘制、帧 B 只移动三角形——其余像素必须从 canvas 原样拷贝，
    /// damage 区重画必须与整帧逐像素一致。
    #[test]
    fn partial_redraw_reproduces_full_frame_pixels() {
        use crate::fast::partial::Partial;

        let Some((device, context)) =
            warp_device_or_skip("partial_redraw_reproduces_full_frame_pixels")
        else {
            return;
        };
        let context1 = context
            .cast::<windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext1>()
            .expect("WARP 设备应支持 ID3D11DeviceContext1");
        let size = (32u32, 32u32);
        let mut drawer = SceneDrawer::new(&device, &context, (32.0, 32.0));
        let mut partial = Partial::forced_on();
        let empty_uploads = std::collections::HashSet::new();

        let scene_a = comparison_scene(0.0);
        let scene_b = comparison_scene(3.0);

        // 帧 A：canvas 无上一帧 → 整帧绘制。抽屉先装上同一串场景
        // （comparison_scene 是确定性的，签名用与绘制用各持一份）。
        drawer.scene = comparison_scene(0.0);
        let canvas_a = partial
            .frame(
                &device,
                &context,
                &context1,
                size,
                &scene_a,
                &empty_uploads,
                &mut drawer,
            )
            .expect("帧 A 应能绘制")
            .expect("帧 A 应产出 canvas");
        let partial_a = read_render_target(&device, &context, &canvas_a, size.0, size.1)
            .expect("帧 A canvas 应能读回");
        let reference_a = drawer
            .render_full_frame(comparison_scene(0.0))
            .expect("帧 A 整帧参考应能渲染");
        assert_eq!(
            partial_a.as_raw(),
            reference_a.as_raw(),
            "帧 A：partial 整帧绘制与整帧参考应逐字节一致"
        );

        // 帧 B：只移动三角形，其余不变 → 应产生 damage 计划而非整帧回退。
        drawer.scene = comparison_scene(3.0);
        let canvas_b = partial
            .frame(
                &device,
                &context,
                &context1,
                size,
                &scene_b,
                &empty_uploads,
                &mut drawer,
            )
            .expect("帧 B 应能绘制")
            .expect("帧 B 应产出 canvas");
        let plan = partial.last_plan.expect("帧 B 应有部分重绘计划");
        assert!(
            !plan.damage.is_empty(),
            "移动三角形应产生非空 damage（否则本测试退化为整帧对拍，失去意义）"
        );

        let partial_b = read_render_target(&device, &context, &canvas_b, size.0, size.1)
            .expect("帧 B canvas 应能读回");
        let reference_b = drawer
            .render_full_frame(comparison_scene(3.0))
            .expect("帧 B 整帧参考应能渲染");

        // 找出第一处不一致的像素，给出可定位的失败信息。
        if partial_b.as_raw() != reference_b.as_raw() {
            for y in 0..size.1 {
                for x in 0..size.0 {
                    let i = ((y * size.0 + x) * 4) as usize;
                    if partial_b.as_raw()[i..i + 4] != reference_b.as_raw()[i..i + 4] {
                        panic!(
                            "帧 B 像素 ({x},{y}) 不一致：partial {:?} vs 整帧 {:?}（首处）",
                            &partial_b.as_raw()[i..i + 4],
                            &reference_b.as_raw()[i..i + 4],
                        );
                    }
                }
            }
            panic!("帧 B：partial 与整帧像素不一致（未定位到首处差异）");
        }
    }

    /// 外部共享纹理导入端到端（WARP）：
    /// 建一张带已知红色像素的 DXGI 共享纹理，走 `OpenSharedResource` 导入 + 精灵采样
    /// 绘到离屏目标，读回断言像素确实是红色。覆盖 S3 Windows 导入/采样的机械路径。
    /// 显式 fence 同步（fence_value > 0）尚未接入，不在本测试范围（见 TODO S5）。
    #[test]
    fn shared_texture_surface_imports_and_draws() {
        use rgpui::{
            Bounds, ContentMask, DevicePixels, PaintSurface, ScaledPixels, SharedTextureFrame,
            SurfaceSource, point, size,
        };
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ, D3D11_CPU_ACCESS_WRITE,
            D3D11_MAP_WRITE, D3D11_MAPPED_SUBRESOURCE, D3D11_RESOURCE_MISC_SHARED,
            D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
            ID3D11ShaderResourceView, ID3D11Texture2D,
        };
        use windows::Win32::Graphics::Dxgi::IDXGIResource;

        let Some((device, device_context)) =
            warp_device_or_skip("shared_texture_surface_imports_and_draws")
        else {
            return;
        };

        // 1) 建一张 4x4 的 BGRA 共享纹理，全部填成不透明红色。
        //    DEFAULT 用途的纹理不能直接 Map，先用 STAGING 写再 CopySubresourceRegion。
        let shared_desc = D3D11_TEXTURE2D_DESC {
            Width: 4,
            Height: 4,
            MipLevels: 1,
            ArraySize: 1,
            Format: super::RENDER_TARGET_FORMAT,
            SampleDesc: super::DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: D3D11_RESOURCE_MISC_SHARED.0 as u32,
        };
        let mut shared = None;
        unsafe { device.CreateTexture2D(&shared_desc, None, Some(&mut shared)) }
            .expect("共享纹理应能创建");
        let shared: ID3D11Texture2D = shared.expect("共享纹理不能为空");

        let staging_desc = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32 | D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
            ..shared_desc
        };
        let mut staging = None;
        unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut staging)) }
            .expect("staging 纹理应能创建");
        let staging: ID3D11Texture2D = staging.expect("staging 纹理不能为空");

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            device_context
                .Map(&staging, 0, D3D11_MAP_WRITE, 0, Some(&mut mapped))
                .expect("staging 应能 Map 写入");
        }
        for row in 0..4usize {
            let dest = unsafe { (mapped.pData as *mut u8).add(row * mapped.RowPitch as usize) };
            for col in 0..4usize {
                // BGRA: 源像素红色 = B0 G0 R255 A255。
                unsafe {
                    let px = dest.add(col * 4);
                    *px = 0;
                    *px.add(1) = 0;
                    *px.add(2) = 255;
                    *px.add(3) = 255;
                }
            }
        }
        unsafe {
            device_context.Unmap(&staging, 0);
            device_context.CopySubresourceRegion(&shared, 0, 0, 0, 0, &staging, 0, None);
        }

        // 2) 拿到 legacy DXGI 共享句柄，构造一帧 PaintSurface。
        let dxgi: IDXGIResource = shared.cast().expect("共享纹理应能转 IDXGIResource");
        let handle = unsafe { dxgi.GetSharedHandle().expect("应能拿到共享句柄") };
        let bounds = Bounds {
            origin: point(ScaledPixels(0.0), ScaledPixels(0.0)),
            size: size(ScaledPixels(4.0), ScaledPixels(4.0)),
        };
        let surface = PaintSurface {
            order: 0,
            bounds,
            content_mask: ContentMask { bounds },
            source: SurfaceSource::SharedTexture(SharedTextureFrame::new(
                handle.0 as isize,
                size(DevicePixels(4), DevicePixels(4)),
                super::RENDER_TARGET_FORMAT.0 as u32,
            )),
        };

        // 3) 走真实 BatchRenderer 导入 + 绘制到离屏目标。
        let mut pipelines = DirectXRenderPipelines::new(&device).expect("管线应能创建");
        let globals = DirectXGlobalElements::new(&device).expect("全局参数应能创建");
        update_buffer(
            &device_context,
            globals.global_params_buffer.as_ref().unwrap(),
            &[GlobalParams {
                gamma_ratios: [1.0, 0.0, 0.0, 0.0],
                viewport_size: [4.0, 4.0],
                grayscale_enhanced_contrast: 0.0,
                subpixel_enhanced_contrast: 0.0,
                is_bgr: 0,
                quad_count: 0,
                _pad: [0; 2],
            }],
        )
        .expect("全局参数应能上传");

        let target = create_offscreen_render_target(&device, 4, 4).expect("离屏目标应能创建");
        let mut view = None;
        unsafe { device.CreateRenderTargetView(&target, None, Some(&mut view)) }
            .expect("渲染目标视图应能创建");
        let view = view.expect("渲染目标视图不能为空");
        let dsv = create_depth_stencil_and_view(&device, 4, 4)
            .expect("深度视图应能创建")
            .expect("深度视图不能为空");
        let mut viewport = set_viewport(&device_context, 4.0, 4.0);
        // surface 走非 quad 深度态（Greater 测试）：深度钉在 quad 游标中点 0.5，
        // 大于清屏的 0.0 才能通过深度测试（与 draw_scene 的设法一致）。
        viewport.MinDepth = 0.5;
        viewport.MaxDepth = 0.5;
        let rtv_slot = Some(view.clone());
        unsafe {
            device_context.OMSetRenderTargets(Some(slice::from_ref(&rtv_slot)), Some(&dsv));
            device_context.ClearRenderTargetView(&view, &[0.0, 0.0, 0.0, 1.0]);
            device_context.ClearDepthStencilView(
                &dsv,
                windows::Win32::Graphics::Direct3D11::D3D11_CLEAR_DEPTH.0,
                0.0,
                0,
            );
        }
        set_rasterizer_state(&device, &device_context).expect("光栅化状态应能设置");

        let atlas_views = |_| -> Option<[Option<ID3D11ShaderResourceView>; 1]> { None };
        let mut renderer = BatchRenderer {
            device: &device,
            context: &device_context,
            pipelines: &mut pipelines,
            globals: &globals,
            viewport,
            atlas_views: &atlas_views,
        };
        renderer
            .draw_surfaces(slice::from_ref(&surface))
            .expect("surface 绘制应成功");

        // 4) 读回：像素应是从外部纹理采样出的红色，而非清屏的黑色。
        let image = read_render_target(&device, &device_context, &target, 4, 4)
            .expect("离屏目标应能读回像素");
        for pixel in image.pixels() {
            assert_eq!(pixel.0, [255, 0, 0, 255], "导入的外部纹理应采样成红色");
        }
    }

    /// 建一张 4x4 BGRA8 纹理并全部填成不透明红色。
    /// shared=true 带 MISC_SHARED（legacy 导入用）；false 是普通同设备纹理（快路径用）。
    fn create_red_texture(
        device: &ID3D11Device,
        device_context: &ID3D11DeviceContext,
        shared: bool,
    ) -> windows::Win32::Graphics::Direct3D11::ID3D11Texture2D {
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ, D3D11_CPU_ACCESS_WRITE,
            D3D11_MAP_WRITE, D3D11_MAPPED_SUBRESOURCE, D3D11_RESOURCE_MISC_SHARED,
            D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
        };
        let desc = D3D11_TEXTURE2D_DESC {
            Width: 4,
            Height: 4,
            MipLevels: 1,
            ArraySize: 1,
            Format: super::RENDER_TARGET_FORMAT,
            SampleDesc: super::DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: if shared {
                D3D11_RESOURCE_MISC_SHARED.0 as u32
            } else {
                0
            },
        };
        let mut texture = None;
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }
            .expect("红色纹理应能创建");
        let texture = texture.expect("纹理不能为空");

        let staging_desc = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32 | D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
            ..desc
        };
        let mut staging = None;
        unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut staging)) }
            .expect("staging 纹理应能创建");
        let staging = staging.expect("staging 纹理不能为空");

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            device_context
                .Map(&staging, 0, D3D11_MAP_WRITE, 0, Some(&mut mapped))
                .expect("staging 应能 Map 写入");
        }
        for row in 0..4usize {
            let dest = unsafe { (mapped.pData as *mut u8).add(row * mapped.RowPitch as usize) };
            for col in 0..4usize {
                // BGRA: B0 G0 R255 A255 = 不透明红。
                unsafe {
                    let px = dest.add(col * 4);
                    *px = 0;
                    *px.add(1) = 0;
                    *px.add(2) = 255;
                    *px.add(3) = 255;
                }
            }
        }
        unsafe {
            device_context.Unmap(&staging, 0);
            device_context.CopySubresourceRegion(&texture, 0, 0, 0, 0, &staging, 0, None);
            device_context.Flush();
        }
        texture
    }

    /// 建一张 4x4 单/双通道纹理，每个像素填 `bytes`（长度须等于通道数）。
    fn create_filled_texture(
        device: &ID3D11Device,
        device_context: &ID3D11DeviceContext,
        format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
        bytes: &[u8],
    ) -> windows::Win32::Graphics::Direct3D11::ID3D11Texture2D {
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_WRITE, D3D11_MAP_WRITE,
            D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
            D3D11_USAGE_STAGING,
        };
        let desc = D3D11_TEXTURE2D_DESC {
            Width: 4,
            Height: 4,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: super::DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture = None;
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }
            .expect("YUV 平面纹理应能创建");
        let texture = texture.expect("纹理不能为空");

        let staging_desc = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            MiscFlags: 0,
            ..desc
        };
        let mut staging = None;
        unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut staging)) }
            .expect("staging 应能创建");
        let staging = staging.expect("staging 不能为空");

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            device_context
                .Map(&staging, 0, D3D11_MAP_WRITE, 0, Some(&mut mapped))
                .expect("staging 应能 Map");
        }
        for row in 0..4usize {
            let dest = unsafe { (mapped.pData as *mut u8).add(row * mapped.RowPitch as usize) };
            for col in 0..4usize {
                for (ch, byte) in bytes.iter().enumerate() {
                    unsafe { *dest.add(col * bytes.len() + ch) = *byte };
                }
            }
        }
        unsafe {
            device_context.Unmap(&staging, 0);
            device_context.CopySubresourceRegion(&texture, 0, 0, 0, 0, &staging, 0, None);
            device_context.Flush();
        }
        texture
    }

    /// 把 surface 走真实 BatchRenderer 画到 4x4 离屏目标并读回像素。
    fn draw_surface_to_image(
        device: &ID3D11Device,
        device_context: &ID3D11DeviceContext,
        surface: &rgpui::PaintSurface,
    ) -> image::RgbaImage {
        use windows::Win32::Graphics::Direct3D11::ID3D11ShaderResourceView;

        let mut pipelines = DirectXRenderPipelines::new(device).expect("管线应能创建");
        let globals = DirectXGlobalElements::new(device).expect("全局参数应能创建");
        update_buffer(
            device_context,
            globals.global_params_buffer.as_ref().unwrap(),
            &[GlobalParams {
                gamma_ratios: [1.0, 0.0, 0.0, 0.0],
                viewport_size: [4.0, 4.0],
                grayscale_enhanced_contrast: 0.0,
                subpixel_enhanced_contrast: 0.0,
                is_bgr: 0,
                quad_count: 0,
                _pad: [0; 2],
            }],
        )
        .expect("全局参数应能上传");

        let target = create_offscreen_render_target(device, 4, 4).expect("离屏目标应能创建");
        let mut view = None;
        unsafe { device.CreateRenderTargetView(&target, None, Some(&mut view)) }
            .expect("渲染目标视图应能创建");
        let view = view.expect("渲染目标视图不能为空");
        let dsv = create_depth_stencil_and_view(device, 4, 4)
            .expect("深度视图应能创建")
            .expect("深度视图不能为空");
        let mut viewport = set_viewport(device_context, 4.0, 4.0);
        viewport.MinDepth = 0.5;
        viewport.MaxDepth = 0.5;
        let rtv_slot = Some(view.clone());
        unsafe {
            device_context.OMSetRenderTargets(Some(slice::from_ref(&rtv_slot)), Some(&dsv));
            device_context.ClearRenderTargetView(&view, &[0.0, 0.0, 0.0, 1.0]);
            device_context.ClearDepthStencilView(&dsv, D3D11_CLEAR_DEPTH.0, 0.0, 0);
        }
        set_rasterizer_state(device, device_context).expect("光栅化状态应能设置");

        let atlas_views = |_| -> Option<[Option<ID3D11ShaderResourceView>; 1]> { None };
        let mut renderer = BatchRenderer {
            device,
            context: device_context,
            pipelines: &mut pipelines,
            globals: &globals,
            viewport,
            atlas_views: &atlas_views,
        };
        renderer
            .draw_surfaces(slice::from_ref(surface))
            .expect("surface 绘制应成功");
        read_render_target(device, device_context, &target, 4, 4).expect("离屏目标应能读回像素")
    }

    /// 双平面 YUV surface 的端到端转色（WARP）：Y=128、UV=(128,128) 中性灰，
    /// full-range BT.601，读回应为中性灰（三通道相等且接近 0.5）。
    ///
    /// 强反证：若渲染器仍走单平面 RGBA 精灵采样，t0 会把 R8 当 BGRA 读、UV 不参与，
    /// 读回不会是中性灰；若矩阵没上传（b1 全 0）则输出全黑。两种都能让本测试失败。
    #[test]
    fn bi_planar_yuv_surface_converts_to_rgb() {
        use rgpui::{
            Bounds, ContentMask, DevicePixels, PaintSurface, ScaledPixels, SharedTextureFrame,
            SurfaceFormatKind, SurfaceSource, TransferFunction, YuvColorSpace, YuvMatrix, YuvRange,
            point, size,
        };
        use windows::Win32::Graphics::Dxgi::Common::{
            DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM,
        };

        let Some((device, device_context)) =
            warp_device_or_skip("bi_planar_yuv_surface_converts_to_rgb")
        else {
            return;
        };
        let y_texture =
            create_filled_texture(&device, &device_context, DXGI_FORMAT_R8_UNORM, &[128]);
        let uv_texture = create_filled_texture(
            &device,
            &device_context,
            DXGI_FORMAT_R8G8_UNORM,
            &[128, 128],
        );
        let frame = SharedTextureFrame::new_bi_planar(
            y_texture.as_raw() as isize,
            uv_texture.as_raw() as isize,
            size(DevicePixels(4), DevicePixels(4)),
            DXGI_FORMAT_R8_UNORM.0 as u32,
            DXGI_FORMAT_R8G8_UNORM.0 as u32,
        )
        .with_color_space(YuvColorSpace::new(
            YuvMatrix::Bt601,
            YuvRange::Full,
            TransferFunction::Srgb,
        ));
        assert_eq!(frame.format_kind, SurfaceFormatKind::Nv12);

        let bounds = Bounds {
            origin: point(ScaledPixels(0.0), ScaledPixels(0.0)),
            size: size(ScaledPixels(4.0), ScaledPixels(4.0)),
        };
        let surface = PaintSurface {
            order: 0,
            bounds,
            content_mask: ContentMask { bounds },
            source: SurfaceSource::SharedTexture(frame),
        };
        let image = draw_surface_to_image(&device, &device_context, &surface);
        let pixel = image.get_pixel(1, 1).0;
        // 中性灰：三通道接近且约 128（0.5 * 255），容差覆盖采样/量化误差。
        assert!(
            (pixel[0] as i32 - 128).abs() <= 24
                && (pixel[1] as i32 - 128).abs() <= 24
                && (pixel[2] as i32 - 128).abs() <= 24,
            "Y=128/UV 中性应转出中性灰，实际 {pixel:?}"
        );
    }

    /// S3② 同设备快路径：纹理**不带 MISC_SHARED**，标为 local 后必须能直接采样。
    /// 强反证：若实现仍走 OpenSharedResource，非共享纹理导入必然失败、读回清屏黑，
    /// 本测试就会失败——所以读回红色真正证明了快路径绕过了跨设备往返。
    #[test]
    fn same_device_texture_fastpath_draws_red() {
        use rgpui::{
            Bounds, ContentMask, DevicePixels, PaintSurface, ScaledPixels, SharedTextureFrame,
            SurfaceSource, point, size,
        };

        let Some((device, device_context)) =
            warp_device_or_skip("same_device_texture_fastpath_draws_red")
        else {
            return;
        };
        let texture = create_red_texture(&device, &device_context, false);
        let texture_ptr = texture.as_raw() as isize;
        let bounds = Bounds {
            origin: point(ScaledPixels(0.0), ScaledPixels(0.0)),
            size: size(ScaledPixels(4.0), ScaledPixels(4.0)),
        };
        let surface = PaintSurface {
            order: 0,
            bounds,
            content_mask: ContentMask { bounds },
            source: SurfaceSource::SharedTexture(SharedTextureFrame::new_local_texture(
                texture_ptr,
                size(DevicePixels(4), DevicePixels(4)),
                super::RENDER_TARGET_FORMAT.0 as u32,
            )),
        };

        let image = draw_surface_to_image(&device, &device_context, &surface);
        for pixel in image.pixels() {
            assert_eq!(pixel.0, [255, 0, 0, 255], "同设备快路径应采样出不透明红色");
        }
    }

    /// S2 生产者侧 + C18 渲染侧端到端：借用设备生产者写出的帧能被 `draw_surfaces`
    /// 真正采样。强反证：若把产出帧误当 legacy 句柄走 OpenSharedResource，普通纹理
    /// 没有共享句柄，导入失败后读回清屏黑，本测试即失败。
    #[test]
    fn borrowed_device_producer_frame_draws_through_local_fastpath() {
        use crate::{BorrowedTextureVideoProducer, WindowsRenderDevice};
        use rgpui::{
            Bounds, ContentMask, DevicePixels, PaintSurface, ScaledPixels, SurfaceProducer,
            SurfaceSource, point, size,
        };

        let Some((device, device_context)) =
            warp_device_or_skip("borrowed_device_producer_frame_draws_through_local_fastpath")
        else {
            return;
        };
        let mut producer =
            BorrowedTextureVideoProducer::new(16, 16, 30.0).expect("借用设备生产者应能构造");
        let mut handle = WindowsRenderDevice {
            device: device.clone(),
            device_context: device_context.clone(),
        };
        let erased: &mut dyn std::any::Any = &mut handle;
        let Some(SurfaceSource::SharedTexture(frame)) = producer.next_frame_with_device(erased)
        else {
            panic!("借到设备后应产出首帧");
        };
        assert!(frame.is_local_texture(), "产出帧必须携带 local 标志");
        assert_eq!(
            frame.size,
            size(DevicePixels(16), DevicePixels(16)),
            "帧的物理尺寸应与生产者配置一致"
        );

        let bounds = Bounds {
            origin: point(ScaledPixels(0.0), ScaledPixels(0.0)),
            size: size(ScaledPixels(4.0), ScaledPixels(4.0)),
        };
        let surface = PaintSurface {
            order: 0,
            bounds,
            content_mask: ContentMask { bounds },
            source: SurfaceSource::SharedTexture(frame),
        };
        let image = draw_surface_to_image(&device, &device_context, &surface);
        assert!(
            image.pixels().any(|pixel| pixel.0 != [0, 0, 0, 255]),
            "local 帧应被采样出真实彩条，而不是清屏黑"
        );
    }
}
