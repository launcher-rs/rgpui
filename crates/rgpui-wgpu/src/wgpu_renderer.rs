use crate::{CompositorGpuHint, WgpuAtlas, WgpuContext};
use bytemuck::{Pod, Zeroable};
use log::warn;
#[cfg(not(target_family = "wasm"))]
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use rgpui::{
    AtlasTextureId, Bounds, DevicePixels, GpuSpecs, MonochromeSprite, PaintedPath,
    PolychromeSprite, PrimitiveBatch, Quad, ScaledPixels, Scene, Shadow, Size, SubpixelSprite,
    Underline, get_gamma_correction_ratios, quad_depth_between, quad_depth_scale,
};
use std::cell::RefCell;
use std::num::NonZeroU64;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GlobalParams {
    viewport_size: [f32; 2],
    premultiplied_alpha: u32,
    quad_count: u32,
    pad: u32,
    pad2: u32,
}

/// 深度缓冲 anti-overdraw 用的深度纹理格式（与深度态一致）。
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// 外部 surface（RGBA 同设备纹理）实例，与 `shaders.wgsl` 的 `SurfaceRgba` 对齐。
///
/// 仅 Linux 的 surface 快路径（S2/S3）使用；其他平台保留定义以备后续接通，
/// 故在非 Linux 上豁免 dead_code——避免 `-D warnings` 把平台专属代码判为错误。
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct GpuSurfaceRgba {
    order: u32,
    pad: u32,
    bounds: Bounds<ScaledPixels>,
    content_mask: Bounds<ScaledPixels>,
}

struct DepthTexture {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

/// 增量呈现的常驻累积纹理及 blit 资源。
///
/// 颜色跨帧 `Load` 保留，因此交换链是几缓冲都无所谓——呈现目标每帧都从这张纹理
/// 全量 blit，实际缓冲年龄恒为 1，绕开了 wgpu 抽象层拿不到真实 buffer age 的限制。
struct AccumulationTarget {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    /// 逐像素复制累积纹理到交换链帧的管线。
    blit_pipeline: wgpu::RenderPipeline,
    /// 绑定累积纹理的 bind group（纹理 view 随尺寸变化重建）。
    blit_bind_group: wgpu::BindGroup,
    /// 上一帧是否成功写入了完整画面；为 false 时本帧必须全量重画。
    valid: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PodBounds {
    origin: [f32; 2],
    size: [f32; 2],
}

impl From<Bounds<ScaledPixels>> for PodBounds {
    fn from(bounds: Bounds<ScaledPixels>) -> Self {
        Self {
            origin: [bounds.origin.x.0, bounds.origin.y.0],
            size: [bounds.size.width.0, bounds.size.height.0],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SurfaceParams {
    bounds: PodBounds,
    content_mask: PodBounds,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GammaParams {
    gamma_ratios: [f32; 4],
    grayscale_enhanced_contrast: f32,
    subpixel_enhanced_contrast: f32,
    is_bgr: u32,
    _pad: u32,
}

pub struct WgpuSurfaceConfig {
    pub size: Size<DevicePixels>,
    pub transparent: bool,
    /// Preferred presentation mode. When `Some`, the renderer will use this
    /// mode if supported by the surface, falling back to `Fifo`.
    /// When `None`, defaults to `Fifo` (VSync).
    ///
    /// Mobile platforms may prefer `Mailbox` (triple-buffering) to avoid
    /// blocking in `get_current_texture()` during lifecycle transitions.
    pub preferred_present_mode: Option<wgpu::PresentMode>,
}

struct WgpuPipelines {
    quads: wgpu::RenderPipeline,
    opaque_quads: wgpu::RenderPipeline,
    shadows: wgpu::RenderPipeline,
    path_tiles: wgpu::RenderPipeline,
    underlines: wgpu::RenderPipeline,
    mono_sprites: wgpu::RenderPipeline,
    subpixel_sprites: Option<wgpu::RenderPipeline>,
    poly_sprites: wgpu::RenderPipeline,
    /// 同设备外部纹理（S2/S3 快路径，RGBA）。
    /// 管线在所有平台创建（shader 与布局的平台无关），但只在 Linux surface
    /// 快路径中采样；非 Linux 豁免 dead_code 以通过 `-D warnings`。
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    surfaces: wgpu::RenderPipeline,
}

struct WgpuBindGroupLayouts {
    globals: wgpu::BindGroupLayout,
    instances: wgpu::BindGroupLayout,
    /// 路径瓦片批的数据布局：瓦片、曲线、绘制参数三个只读存储缓冲。
    path_tiles: wgpu::BindGroupLayout,
    instances_with_texture: wgpu::BindGroupLayout,
}

/// Shared GPU context reference, used to coordinate device recovery across multiple windows.
pub type GpuContext = Rc<RefCell<Option<WgpuContext>>>;

/// GPU resources that must be dropped together during device recovery.
struct WgpuResources {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    /// 无头（离屏）渲染器没有 surface，只有窗口渲染器才有。
    surface: Option<wgpu::Surface<'static>>,
    pipelines: WgpuPipelines,
    bind_group_layouts: WgpuBindGroupLayouts,
    atlas_sampler: wgpu::Sampler,
    globals_buffer: wgpu::Buffer,
    globals_bind_group: wgpu::BindGroup,
    instance_buffer: wgpu::Buffer,
}

pub struct WgpuRenderer {
    /// Shared GPU context for device recovery coordination (unused on WASM).
    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    context: Option<GpuContext>,
    /// Compositor GPU hint for adapter selection (unused on WASM).
    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    compositor_gpu: Option<CompositorGpuHint>,
    resources: Option<WgpuResources>,
    surface_config: wgpu::SurfaceConfiguration,
    atlas: Arc<WgpuAtlas>,
    gamma_offset: u64,
    instance_buffer_capacity: u64,
    max_buffer_size: u64,
    storage_buffer_alignment: u64,
    rendering_params: RenderingParameters,
    is_bgr: bool,
    dual_source_blending: bool,
    adapter_info: wgpu::AdapterInfo,
    device_id: rgpui::GpuDeviceId,
    transparent_alpha_mode: wgpu::CompositeAlphaMode,
    opaque_alpha_mode: wgpu::CompositeAlphaMode,
    max_texture_size: u32,
    last_error: Arc<Mutex<Option<String>>>,
    failed_frame_count: u32,
    device_lost: std::sync::Arc<std::sync::atomic::AtomicBool>,
    surface_configured: bool,
    needs_redraw: bool,
    /// anti-overdraw 深度纹理（尺寸随视口变化重建，见 `ensure_depth_texture`）。
    depth_texture: Option<DepthTexture>,
    /// 增量呈现的常驻累积纹理。仅当 `incremental_present` 为真时创建。
    accumulation: Option<AccumulationTarget>,
    /// 是否启用增量呈现。由环境变量 `RGPUI_INCREMENTAL_PRESENT=1` 控制，默认关闭：
    /// 生产提交路径默认保持原样，只有显式开启才走累积纹理 + blit。
    incremental_present: bool,
    /// 已跳过的 Linux dmabuf surface 批次数（可观测降级计数，S3③）。
    skipped_dmabuf_surface_batches: u64,
}

impl WgpuRenderer {
    fn resources(&self) -> &WgpuResources {
        self.resources
            .as_ref()
            .expect("GPU resources not available")
    }

    fn resources_mut(&mut self) -> &mut WgpuResources {
        self.resources
            .as_mut()
            .expect("GPU resources not available")
    }

    /// Creates a new WgpuRenderer from raw window handles.
    ///
    /// The `gpu_context` is a shared reference that coordinates GPU context across
    /// multiple windows. The first window to create a renderer will initialize the
    /// context; subsequent windows will share it.
    ///
    /// # Safety
    /// The caller must ensure that the window handle remains valid for the lifetime
    /// of the returned renderer.
    #[cfg(not(target_family = "wasm"))]
    pub fn new<W>(
        gpu_context: GpuContext,
        window: &W,
        config: WgpuSurfaceConfig,
        compositor_gpu: Option<CompositorGpuHint>,
    ) -> anyhow::Result<Self>
    where
        W: HasWindowHandle + HasDisplayHandle + std::fmt::Debug + Send + Sync + Clone + 'static,
    {
        Self::new_with_gpu_selection(
            gpu_context,
            window,
            config,
            compositor_gpu,
            &rgpui::GpuSelection::Default,
        )
    }

    /// 与 [`Self::new`] 相同，但按建窗前选卡策略选择适配器（TODO S5）。
    #[cfg(not(target_family = "wasm"))]
    pub fn new_with_gpu_selection<W>(
        gpu_context: GpuContext,
        window: &W,
        config: WgpuSurfaceConfig,
        compositor_gpu: Option<CompositorGpuHint>,
        gpu_selection: &rgpui::GpuSelection,
    ) -> anyhow::Result<Self>
    where
        W: HasWindowHandle + HasDisplayHandle + std::fmt::Debug + Send + Sync + Clone + 'static,
    {
        let window_handle = window
            .window_handle()
            .map_err(|e| anyhow::anyhow!("Failed to get window handle: {e}"))?;

        let target = wgpu::SurfaceTargetUnsafe::RawHandle {
            // Fall back to the display handle already provided via InstanceDescriptor::display.
            raw_display_handle: None,
            raw_window_handle: window_handle.as_raw(),
        };

        // Use the existing context's instance if available, otherwise create a new one.
        // The surface must be created with the same instance that will be used for
        // adapter selection, otherwise wgpu will panic.
        let instance = gpu_context
            .borrow()
            .as_ref()
            .map(|ctx| ctx.instance.clone())
            .unwrap_or_else(|| WgpuContext::instance(Box::new(window.clone())));

        // SAFETY: 调用方保证窗口句柄在本渲染器存活期间有效；实际使用中 `RawWindow`
        // 由原生窗口句柄创建，且 surface 先于窗口释放。
        let surface = unsafe {
            instance
                .create_surface_unsafe(target)
                .map_err(|e| anyhow::anyhow!("Failed to create surface: {e}"))?
        };

        let mut ctx_ref = gpu_context.borrow_mut();
        let context = match ctx_ref.as_mut() {
            Some(context) => {
                context.check_compatible_with_surface(&surface)?;
                context
            }
            None => ctx_ref.insert(WgpuContext::new_with_selection(
                instance,
                &surface,
                compositor_gpu,
                gpu_selection,
            )?),
        };

        let atlas = Arc::new(WgpuAtlas::from_context(context));

        Self::new_internal(
            Some(Rc::clone(&gpu_context)),
            context,
            Some(surface),
            config,
            compositor_gpu,
            atlas,
        )
    }

    #[cfg(target_family = "wasm")]
    pub fn new_from_canvas(
        context: &WgpuContext,
        canvas: &web_sys::HtmlCanvasElement,
        config: WgpuSurfaceConfig,
    ) -> anyhow::Result<Self> {
        let surface = context
            .instance
            .create_surface(wgpu::SurfaceTarget::Canvas(canvas.clone()))
            .map_err(|e| anyhow::anyhow!("Failed to create surface: {e}"))?;

        let atlas = Arc::new(WgpuAtlas::from_context(context));

        Self::new_internal(None, context, Some(surface), config, None, atlas)
    }

    /// 创建**离屏**渲染器：目标不是窗口，而是一次次回读的纹理。
    ///
    /// 自己建一个没有 surface 的 [`WgpuContext`] 并托管在 `context` 字段里，
    /// 因此调用方不需要（也无法）让它在渲染器之外失效。没有 surface 意味着
    /// `draw`/`replace_surface` 这类要往屏幕上呈现的方法都不能用。
    #[cfg(not(target_family = "wasm"))]
    pub fn new_headless(size: Size<DevicePixels>, transparent: bool) -> anyhow::Result<Self> {
        let context = WgpuContext::new_headless()?;
        let atlas = Arc::new(WgpuAtlas::from_context(&context));
        let gpu_context: GpuContext = Rc::new(RefCell::new(Some(context)));
        let config = WgpuSurfaceConfig {
            size,
            transparent,
            preferred_present_mode: None,
        };
        let borrowed = gpu_context.borrow();
        let context = borrowed.as_ref().expect("无头上下文刚建好，一定在");
        Self::new_internal(
            Some(Rc::clone(&gpu_context)),
            context,
            None,
            config,
            None,
            atlas,
        )
    }

    fn new_internal(
        gpu_context: Option<GpuContext>,
        context: &WgpuContext,
        surface: Option<wgpu::Surface<'static>>,
        config: WgpuSurfaceConfig,
        compositor_gpu: Option<CompositorGpuHint>,
        atlas: Arc<WgpuAtlas>,
    ) -> anyhow::Result<Self> {
        let preferred_formats = [
            wgpu::TextureFormat::Bgra8Unorm,
            wgpu::TextureFormat::Rgba8Unorm,
        ];
        let pick_format = |available: &[wgpu::TextureFormat]| -> Option<wgpu::TextureFormat> {
            preferred_formats
                .iter()
                .find(|f| available.contains(f))
                .copied()
                .or_else(|| available.iter().find(|f| !f.has_srgb_suffix()).copied())
                .or_else(|| available.first().copied())
        };

        let (surface_format, transparent_alpha_mode, opaque_alpha_mode, present_mode) =
            match &surface {
                Some(surface) => {
                    let surface_caps = surface.get_capabilities(&context.adapter);
                    let surface_format = pick_format(&surface_caps.formats).ok_or_else(|| {
                        anyhow::anyhow!(
                            "Surface reports no supported texture formats for adapter {:?}",
                            context.adapter.get_info().name
                        )
                    })?;

                    let pick_alpha_mode =
                        |preferences: &[wgpu::CompositeAlphaMode]| -> anyhow::Result<
                            wgpu::CompositeAlphaMode,
                        > {
                            preferences
                                .iter()
                                .find(|p| surface_caps.alpha_modes.contains(p))
                                .copied()
                                .or_else(|| surface_caps.alpha_modes.first().copied())
                                .ok_or_else(|| {
                                    anyhow::anyhow!(
                                        "Surface reports no supported alpha modes for adapter {:?}",
                                        context.adapter.get_info().name
                                    )
                                })
                        };

                    (
                        surface_format,
                        pick_alpha_mode(&[
                            wgpu::CompositeAlphaMode::PreMultiplied,
                            wgpu::CompositeAlphaMode::Inherit,
                        ])?,
                        pick_alpha_mode(&[
                            wgpu::CompositeAlphaMode::Opaque,
                            wgpu::CompositeAlphaMode::Inherit,
                        ])?,
                        config
                            .preferred_present_mode
                            .filter(|mode| surface_caps.present_modes.contains(mode))
                            .unwrap_or(wgpu::PresentMode::Fifo),
                    )
                }
                // 离屏没有 surface 可问：按适配器能不能把该格式当渲染目标来选，
                // alpha 与呈现模式取窗口路径本来就会选到的那两个值
                None => {
                    let renderable = preferred_formats
                        .into_iter()
                        .find(|format| {
                            context
                                .adapter
                                .get_texture_format_features(*format)
                                .allowed_usages
                                .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
                        })
                        .unwrap_or_else(|| context.color_texture_format());
                    (
                        renderable,
                        wgpu::CompositeAlphaMode::PreMultiplied,
                        wgpu::CompositeAlphaMode::Opaque,
                        wgpu::PresentMode::Fifo,
                    )
                }
            };

        let alpha_mode = if config.transparent {
            transparent_alpha_mode
        } else {
            opaque_alpha_mode
        };

        let device = Arc::clone(&context.device);
        let max_texture_size = device.limits().max_texture_dimension_2d;

        let requested_width = config.size.width.0 as u32;
        let requested_height = config.size.height.0 as u32;
        let clamped_width = requested_width.min(max_texture_size);
        let clamped_height = requested_height.min(max_texture_size);

        if clamped_width != requested_width || clamped_height != requested_height {
            warn!(
                "Requested surface size ({}, {}) exceeds maximum texture dimension {}. \
                 Clamping to ({}, {}). Window content may not fill the entire window.",
                requested_width, requested_height, max_texture_size, clamped_width, clamped_height
            );
        }

        let surface_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: surface_format,
            width: clamped_width.max(1),
            height: clamped_height.max(1),
            present_mode,
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        // Configure the surface immediately. The adapter selection process already validated
        // that this adapter can successfully configure this surface.
        if let Some(surface) = &surface {
            surface.configure(&context.device, &surface_config);
        }

        let queue = Arc::clone(&context.queue);
        let dual_source_blending = context.supports_dual_source_blending();

        let rendering_params = RenderingParameters::new();
        let bind_group_layouts = Self::create_bind_group_layouts(&device);
        let pipelines = Self::create_pipelines(
            &device,
            &bind_group_layouts,
            surface_format,
            alpha_mode,
            dual_source_blending,
        );

        let atlas_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("atlas_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let uniform_alignment = device.limits().min_uniform_buffer_offset_alignment as u64;
        let globals_size = std::mem::size_of::<GlobalParams>() as u64;
        let gamma_size = std::mem::size_of::<GammaParams>() as u64;
        let gamma_offset = globals_size.next_multiple_of(uniform_alignment);

        let globals_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals_buffer"),
            size: gamma_offset + gamma_size,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let max_buffer_size = device.limits().max_buffer_size;
        let storage_buffer_alignment = device.limits().min_storage_buffer_offset_alignment as u64;
        let initial_instance_buffer_capacity = 2 * 1024 * 1024;
        let instance_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("instance_buffer"),
            size: initial_instance_buffer_capacity,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let globals_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("globals_bind_group"),
            layout: &bind_group_layouts.globals,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &globals_buffer,
                        offset: 0,
                        size: Some(NonZeroU64::new(globals_size).unwrap()),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &globals_buffer,
                        offset: gamma_offset,
                        size: Some(NonZeroU64::new(gamma_size).unwrap()),
                    }),
                },
            ],
        });

        let adapter_info = context.adapter.get_info();

        let last_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let last_error_clone = Arc::clone(&last_error);
        device.on_uncaptured_error(Arc::new(move |error| {
            let mut guard = last_error_clone
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            // 一帧内可能连续触发多条未捕获错误：编码期校验错误发生后，提交时还会
            // 追加「Invalid CommandBuffer」这类派生错误。只记录首条（根因），避免
            // 派生错误覆盖真正的校验信息，让 `draw` 的日志直接指向根因。
            if guard.is_none() {
                *guard = Some(error.to_string());
            }
        }));

        let resources = WgpuResources {
            device,
            queue,
            surface,
            pipelines,
            bind_group_layouts,
            atlas_sampler,
            globals_buffer,
            globals_bind_group,
            instance_buffer,
        };

        Ok(Self {
            context: gpu_context,
            compositor_gpu,
            resources: Some(resources),
            surface_config,
            atlas,
            gamma_offset,
            instance_buffer_capacity: initial_instance_buffer_capacity,
            max_buffer_size,
            storage_buffer_alignment,
            rendering_params,
            is_bgr: false,
            dual_source_blending,
            adapter_info,
            device_id: context.device_id(),
            transparent_alpha_mode,
            opaque_alpha_mode,
            max_texture_size,
            last_error,
            failed_frame_count: 0,
            device_lost: context.device_lost_flag(),
            surface_configured: true,
            needs_redraw: false,
            depth_texture: None,
            accumulation: None,
            skipped_dmabuf_surface_batches: 0,
            incremental_present: std::env::var_os("RGPUI_INCREMENTAL_PRESENT")
                .is_some_and(|value| value == "1"),
        })
    }

    fn create_bind_group_layouts(device: &wgpu::Device) -> WgpuBindGroupLayouts {
        let globals =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("globals_layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: NonZeroU64::new(
                                std::mem::size_of::<GlobalParams>() as u64
                            ),
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: NonZeroU64::new(
                                std::mem::size_of::<GammaParams>() as u64
                            ),
                        },
                        count: None,
                    },
                ],
            });

        let storage_buffer_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };

        let instances = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("instances_layout"),
            entries: &[storage_buffer_entry(0)],
        });

        // 路径瓦片批需要同时读三个数组：瓦片实例、曲线、绘制参数。
        let path_tiles = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("path_tiles_layout"),
            entries: &[
                storage_buffer_entry(0),
                storage_buffer_entry(1),
                storage_buffer_entry(2),
            ],
        });

        let instances_with_texture =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("instances_with_texture_layout"),
                entries: &[
                    storage_buffer_entry(0),
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });

        WgpuBindGroupLayouts {
            globals,
            instances,
            path_tiles,
            instances_with_texture,
        }
    }

    fn create_pipelines(
        device: &wgpu::Device,
        layouts: &WgpuBindGroupLayouts,
        surface_format: wgpu::TextureFormat,
        alpha_mode: wgpu::CompositeAlphaMode,
        dual_source_blending: bool,
    ) -> WgpuPipelines {
        // Diagnostic guard: verify the device actually has
        // DUAL_SOURCE_BLENDING. We have a crash report (ZED-5G1) where a
        // feature mismatch caused a wgpu-hal abort, but we haven't
        // identified the code path that produces the mismatch. This
        // guard prevents the crash and logs more evidence.
        // Remove this check once:
        // a) We find and fix the root cause, or
        // b) There are no reports of this warning appearing for some time.
        let device_has_feature = device
            .features()
            .contains(wgpu::Features::DUAL_SOURCE_BLENDING);
        if dual_source_blending && !device_has_feature {
            log::error!(
                "BUG: dual_source_blending flag is true but device does not \
                 have DUAL_SOURCE_BLENDING enabled (device features: {:?}). \
                 Falling back to mono text rendering. Please report this at \
                 https://github.com/zed-industries/zed/issues",
                device.features(),
            );
        }
        let dual_source_blending = dual_source_blending && device_has_feature;

        let base_shader_source = include_str!("shaders.wgsl");
        let shader_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gpui_shaders"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(base_shader_source)),
        });

        let subpixel_shader_source = include_str!("shaders_subpixel.wgsl");
        let subpixel_shader_module = if dual_source_blending {
            let combined = format!(
                "enable dual_source_blending;\n{base_shader_source}\n{subpixel_shader_source}"
            );
            Some(device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("gpui_subpixel_shaders"),
                source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Owned(combined)),
            }))
        } else {
            None
        };

        let blend_mode = match alpha_mode {
            wgpu::CompositeAlphaMode::PreMultiplied => {
                wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING
            }
            _ => wgpu::BlendState::ALPHA_BLENDING,
        };

        let color_target = wgpu::ColorTargetState {
            format: surface_format,
            blend: Some(blend_mode),
            write_mask: wgpu::ColorWrites::ALL,
        };

        let create_pipeline = |name: &str,
                               vs_entry: &str,
                               fs_entry: &str,
                               globals_layout: &wgpu::BindGroupLayout,
                               data_layout: &wgpu::BindGroupLayout,
                               topology: wgpu::PrimitiveTopology,
                               color_targets: &[Option<wgpu::ColorTargetState>],
                               sample_count: u32,
                               depth_stencil: Option<wgpu::DepthStencilState>,
                               module: &wgpu::ShaderModule| {
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(&format!("{name}_layout")),
                bind_group_layouts: &[Some(globals_layout), Some(data_layout)],
                immediate_size: 0,
            });

            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(name),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some(vs_entry),
                    buffers: &[],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(fs_entry),
                    targets: color_targets,
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology,
                    strip_index_format: None,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: None,
                    polygon_mode: wgpu::PolygonMode::Fill,
                    unclipped_depth: false,
                    conservative: false,
                },
                depth_stencil,
                multisample: wgpu::MultisampleState {
                    count: sample_count,
                    mask: !0,
                    alpha_to_coverage_enabled: false,
                },
                multiview_mask: None,
                cache: None,
            })
        };

        // quad 通道的深度态：比较 Greater（越大越近），不写深度；
        // 只有不透明通道写深度，落在不透明矩形后面的片元直接失败。
        let quad_depth_stencil = wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Greater),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        };

        // 非 quad 图元的深度态：Greater 且不写。渲染时每批把视口深度钉在 quad
        // 游标两侧的中点（见 draw 循环），于是落在不透明矩形之后的整片元在深度
        // 测试处失败，不会浮在矩形之上。渲染通道挂了深度附件（D2 anti-overdraw），
        // 管线必须声明兼容的深度态；`None` 会被验证拒绝、整批静默丢画。
        let non_quad_depth_stencil = wgpu::DepthStencilState {
            depth_compare: Some(wgpu::CompareFunction::Greater),
            ..quad_depth_stencil.clone()
        };

        let quads = create_pipeline(
            "quads",
            "vs_quad",
            "fs_quad",
            &layouts.globals,
            &layouts.instances,
            wgpu::PrimitiveTopology::TriangleStrip,
            &[Some(color_target.clone())],
            1,
            Some(quad_depth_stencil.clone()),
            &shader_module,
        );

        // 不透明矩形通道：先画、从前往后、无混合、开深度写。
        let opaque_quads = create_pipeline(
            "opaque_quads",
            "vs_opaque_quad",
            "fs_opaque_quad",
            &layouts.globals,
            &layouts.instances,
            wgpu::PrimitiveTopology::TriangleStrip,
            &[Some(wgpu::ColorTargetState {
                format: surface_format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            1,
            Some(wgpu::DepthStencilState {
                depth_write_enabled: Some(true),
                ..quad_depth_stencil
            }),
            &shader_module,
        );

        let shadows = create_pipeline(
            "shadows",
            "vs_shadow",
            "fs_shadow",
            &layouts.globals,
            &layouts.instances,
            wgpu::PrimitiveTopology::TriangleStrip,
            &[Some(color_target.clone())],
            1,
            Some(non_quad_depth_stencil.clone()),
            &shader_module,
        );

        let path_tiles = create_pipeline(
            "path_tiles",
            "vs_path_tile",
            "fs_path_tile",
            &layouts.globals,
            &layouts.path_tiles,
            wgpu::PrimitiveTopology::TriangleStrip,
            &[Some(color_target.clone())],
            1,
            Some(non_quad_depth_stencil.clone()),
            &shader_module,
        );

        let underlines = create_pipeline(
            "underlines",
            "vs_underline",
            "fs_underline",
            &layouts.globals,
            &layouts.instances,
            wgpu::PrimitiveTopology::TriangleStrip,
            &[Some(color_target.clone())],
            1,
            Some(non_quad_depth_stencil.clone()),
            &shader_module,
        );

        let mono_sprites = create_pipeline(
            "mono_sprites",
            "vs_mono_sprite",
            "fs_mono_sprite",
            &layouts.globals,
            &layouts.instances_with_texture,
            wgpu::PrimitiveTopology::TriangleStrip,
            &[Some(color_target.clone())],
            1,
            Some(non_quad_depth_stencil.clone()),
            &shader_module,
        );

        let subpixel_sprites = if let Some(subpixel_module) = &subpixel_shader_module {
            let subpixel_blend = wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Src1,
                    dst_factor: wgpu::BlendFactor::OneMinusSrc1,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                    operation: wgpu::BlendOperation::Add,
                },
            };

            Some(create_pipeline(
                "subpixel_sprites",
                "vs_subpixel_sprite",
                "fs_subpixel_sprite",
                &layouts.globals,
                &layouts.instances_with_texture,
                wgpu::PrimitiveTopology::TriangleStrip,
                &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: Some(subpixel_blend),
                    write_mask: wgpu::ColorWrites::COLOR,
                })],
                1,
                Some(non_quad_depth_stencil.clone()),
                subpixel_module,
            ))
        } else {
            None
        };

        let poly_sprites = create_pipeline(
            "poly_sprites",
            "vs_poly_sprite",
            "fs_poly_sprite",
            &layouts.globals,
            &layouts.instances_with_texture,
            wgpu::PrimitiveTopology::TriangleStrip,
            &[Some(color_target.clone())],
            1,
            Some(non_quad_depth_stencil.clone()),
            &shader_module,
        );

        // 同设备外部纹理（S2/S3 快路径）：RGBA 直通采样，复用 instances_with_texture 布局。
        let surfaces = create_pipeline(
            "surfaces_rgba",
            "vs_surface_rgba",
            "fs_surface_rgba",
            &layouts.globals,
            &layouts.instances_with_texture,
            wgpu::PrimitiveTopology::TriangleStrip,
            &[Some(color_target)],
            1,
            Some(non_quad_depth_stencil),
            &shader_module,
        );

        WgpuPipelines {
            quads,
            opaque_quads,
            shadows,
            path_tiles,
            underlines,
            mono_sprites,
            subpixel_sprites,
            poly_sprites,
            surfaces,
        }
    }

    pub fn update_drawable_size(&mut self, size: Size<DevicePixels>) {
        let width = size.width.0 as u32;
        let height = size.height.0 as u32;

        if width != self.surface_config.width || height != self.surface_config.height {
            let clamped_width = width.min(self.max_texture_size);
            let clamped_height = height.min(self.max_texture_size);

            if clamped_width != width || clamped_height != height {
                warn!(
                    "Requested surface size ({}, {}) exceeds maximum texture dimension {}. \
                     Clamping to ({}, {}). Window content may not fill the entire window.",
                    width, height, self.max_texture_size, clamped_width, clamped_height
                );
            }

            self.surface_config.width = clamped_width.max(1);
            self.surface_config.height = clamped_height.max(1);
            let surface_config = self.surface_config.clone();

            let Some(resources) = self.resources.as_mut() else {
                return;
            };

            // Wait for any in-flight GPU work to complete before reconfiguring
            if let Err(e) = resources.device.poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: None,
            }) {
                warn!("Failed to poll device during resize: {e:?}");
            }

            if let Some(surface) = resources.surface.as_ref() {
                surface.configure(&resources.device, &surface_config);
            }
        }
    }

    pub fn set_subpixel_layout(&mut self, is_bgr: bool) {
        self.is_bgr = is_bgr;
    }

    pub fn update_transparency(&mut self, transparent: bool) {
        let new_alpha_mode = if transparent {
            self.transparent_alpha_mode
        } else {
            self.opaque_alpha_mode
        };

        if new_alpha_mode != self.surface_config.alpha_mode {
            self.surface_config.alpha_mode = new_alpha_mode;
            let surface_config = self.surface_config.clone();
            let dual_source_blending = self.dual_source_blending;
            let Some(resources) = self.resources.as_mut() else {
                return;
            };
            if let Some(surface) = resources.surface.as_ref() {
                surface.configure(&resources.device, &surface_config);
            }
            resources.pipelines = Self::create_pipelines(
                &resources.device,
                &resources.bind_group_layouts,
                surface_config.format,
                surface_config.alpha_mode,
                dual_source_blending,
            );
        }
    }

    pub fn viewport_size(&self) -> Size<DevicePixels> {
        Size {
            width: DevicePixels(self.surface_config.width as i32),
            height: DevicePixels(self.surface_config.height as i32),
        }
    }

    pub fn sprite_atlas(&self) -> &Arc<WgpuAtlas> {
        &self.atlas
    }

    pub fn supports_dual_source_blending(&self) -> bool {
        self.dual_source_blending
    }

    pub fn gpu_specs(&self) -> GpuSpecs {
        GpuSpecs {
            device_id: self.device_id,
            is_software_emulated: self.adapter_info.device_type == wgpu::DeviceType::Cpu,
            device_name: self.adapter_info.name.clone(),
            driver_name: self.adapter_info.driver.clone(),
            driver_info: self.adapter_info.driver_info.clone(),
        }
    }

    /// 借出窗口当前使用的 wgpu 设备与队列，供外部渲染器复用同一 GPU 设备建纹理。
    ///
    /// 设备/队列以 `Arc` 克隆导出；设备已丢失或尚未初始化时返回可恢复错误，不 panic。
    pub fn borrowed_render_device(&self) -> anyhow::Result<crate::WgpuRenderDevice> {
        if self.device_lost() {
            anyhow::bail!("wgpu 渲染设备已丢失");
        }
        let resources = self
            .resources
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("wgpu 渲染设备尚未初始化"))?;
        Ok(crate::WgpuRenderDevice {
            device: resources.device.clone(),
            queue: resources.queue.clone(),
        })
    }

    pub fn max_texture_size(&self) -> u32 {
        self.max_texture_size
    }

    /// 已跳过的 Linux dmabuf surface 批次数（可观测降级计数，S3③）。
    pub fn skipped_dmabuf_surface_batches(&self) -> u64 {
        self.skipped_dmabuf_surface_batches
    }

    pub fn draw(&mut self, scene: &Scene) -> bool {
        // Bail out early if the surface has been unconfigured (e.g. during
        // Android background/rotation transitions).  Attempting to acquire
        // a texture from an unconfigured surface can block indefinitely on
        // some drivers (Adreno).
        if !self.surface_configured {
            return false;
        }

        let last_error = self
            .last_error
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        if let Some(error) = last_error {
            self.failed_frame_count += 1;
            log::error!(
                "GPU error during frame (failure {} of 10): {error}",
                self.failed_frame_count
            );

            // TBD. Does retrying more actually help?
            if self.failed_frame_count > 10 {
                panic!("Too many consecutive GPU errors. Last error: {error}");
            } else if self.failed_frame_count > 5 {
                self.atlas.clear();
                self.needs_redraw = true;
                self.failed_frame_count = 0;
                return false;
            }
        } else {
            self.failed_frame_count = 0;
        }

        self.atlas.before_frame();

        let frame = match self
            .resources()
            .surface
            .as_ref()
            .expect("无头渲染器没有呈现目标，只能走离屏路径")
            .get_current_texture()
        {
            wgpu::CurrentSurfaceTexture::Success(frame) => frame,
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                // Textures must be destroyed before the surface can be reconfigured.
                drop(frame);
                let surface_config = self.surface_config.clone();
                let resources = self.resources_mut();
                if let Some(surface) = resources.surface.as_ref() {
                    surface.configure(&resources.device, &surface_config);
                }
                return false;
            }
            wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated => {
                let surface_config = self.surface_config.clone();
                let resources = self.resources_mut();
                if let Some(surface) = resources.surface.as_ref() {
                    surface.configure(&resources.device, &surface_config);
                }
                return false;
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return false;
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                *self
                    .last_error
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) =
                    Some("Surface texture validation error".to_string());
                return false;
            }
        };

        // Now that we know the surface is healthy, grab the frame view.
        let frame_view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        // 增量呈现是 opt-in（默认关闭），且只在场景没有动画时启用：动画直接改精灵
        // 矩阵/alpha、不写脏区，若只重画脏区动画会卡住。其余情况一律走原全量路径，
        // 保证默认行为零回归。
        let use_incremental = self.incremental_present && !scene.is_animating();
        let submitted = if use_incremental {
            self.draw_incremental(scene, &frame.texture)
        } else {
            // 走全量路径时让累积纹理失效，避免下次切回增量时用到陈旧内容。
            if let Some(accumulation) = &mut self.accumulation {
                accumulation.valid = false;
            }
            self.render_scene_to_view(scene, &frame_view)
        };
        drop(frame_view);
        if submitted {
            // 必须显式 present：wgpu 30 起，未 present 就 drop 的交换链帧会触发
            // texture_discard 整帧作废（Linux 上表现为窗口完全没有内容）
            let resources = self.resources();
            resources.queue.present(frame);
        } else {
            drop(frame);
        }
        true
    }

    /// 增量呈现一帧：把场景按脏区重画到常驻累积纹理，再逐像素 blit 到交换链帧。
    ///
    /// 与直接局部提交到交换链不同，累积纹理的年龄恒为 1（内容始终由本渲染器跨帧
    /// 维护），因此不需要交换链的 buffer age——后者在 wgpu 抽象层拿不到。代价是每帧
    /// 多一道全屏 blit，但场景本身只需重画脏区。
    fn draw_incremental(&mut self, scene: &Scene, frame_texture: &wgpu::Texture) -> bool {
        self.ensure_accumulation();

        // 首帧、尺寸变化或上一帧走过全量路径：整帧重建累积纹理。
        let needs_full = !self
            .accumulation
            .as_ref()
            .is_some_and(|accumulation| accumulation.valid);
        if needs_full {
            let view = self.accumulation.as_ref().unwrap().view.clone();
            if !self.render_scene_to_view(scene, &view) {
                return false;
            }
        } else {
            // 按脏区逐块增量重画。每个矩形一次 render pass（颜色 Load + scissor），
            // 深度在各自脏区内重建，保证 anti-overdraw 与全量一致。
            for rect in Self::damage_rects(
                scene.damage(),
                self.surface_config.width,
                self.surface_config.height,
            ) {
                let view = self.accumulation.as_ref().unwrap().view.clone();
                if !self.render_scene_to_view_in(scene, &view, Some(rect)) {
                    self.accumulation.as_mut().unwrap().valid = false;
                    return false;
                }
            }
        }
        self.accumulation.as_mut().unwrap().valid = true;

        // 把累积纹理逐像素复制到交换链帧。
        self.blit_accumulation(frame_texture)
    }

    /// 把场景脏区（缩放物理像素）转成裁剪到视口内的 wgpu scissor 矩形。
    fn damage_rects(damage: &rgpui::DamageRegion, width: u32, height: u32) -> Vec<wgpu::Rect<u32>> {
        if width == 0 || height == 0 {
            return Vec::new();
        }
        let mut rects = Vec::with_capacity(damage.rect_count());
        for rect in damage.iter() {
            let x0 = rect.x0().max(0) as u32;
            let y0 = rect.y0().max(0) as u32;
            let x1 = (rect.x1().max(0) as u32).min(width);
            let y1 = (rect.y1().max(0) as u32).min(height);
            if x1 > x0 && y1 > y0 {
                rects.push(wgpu::Rect {
                    x: x0,
                    y: y0,
                    w: x1 - x0,
                    h: y1 - y0,
                });
            }
        }
        rects
    }

    /// 确保累积纹理尺寸与交换链一致；尺寸变化或设备恢复后重建。
    fn ensure_accumulation(&mut self) {
        let width = self.surface_config.width;
        let height = self.surface_config.height;
        let size_matches = self.accumulation.as_ref().is_some_and(|target| {
            target.texture.width() == width && target.texture.height() == height
        });
        if size_matches {
            return;
        }

        let resources = self.resources();
        let device = &resources.device;
        let format = self.surface_config.format;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("accumulation_texture"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

        // blit 管线：全屏三角形 + textureLoad，独立 bind group（只绑定累积纹理）。
        let blit_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blit_bind_group_layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let blit_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blit_bind_group"),
            layout: &blit_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            }],
        });
        let blit_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("blit_shader"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(include_str!("blit.wgsl"))),
        });
        let blit_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("blit_pipeline_layout"),
            bind_group_layouts: &[Some(&blit_layout)],
            immediate_size: 0,
        });
        let blit_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("blit_pipeline"),
            layout: Some(&blit_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &blit_shader,
                entry_point: Some("vs_blit"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_blit"),
                // 累积纹理里已是按 surface alpha 约定混合好的最终颜色，直接覆盖写入，
                // 不做二次混合。
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        self.accumulation = Some(AccumulationTarget {
            texture,
            view,
            blit_pipeline,
            blit_bind_group,
            valid: false,
        });
    }

    /// 把累积纹理逐像素 blit 到交换链帧并提交。
    fn blit_accumulation(&self, frame_texture: &wgpu::Texture) -> bool {
        let frame_view = frame_texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.blit_accumulation_to_view(&frame_view)
    }

    /// 把累积纹理 blit 到给定视图并提交。呈现路径与无头 oracle 共用这一条编码。
    fn blit_accumulation_to_view(&self, target_view: &wgpu::TextureView) -> bool {
        let Some(accumulation) = &self.accumulation else {
            return false;
        };
        let resources = self.resources();
        let mut encoder =
            resources
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("accumulation_blit_encoder"),
                });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("accumulation_blit_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        // 累积纹理覆盖整个视口，Clear 只作兜底。
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                ..Default::default()
            });
            pass.set_pipeline(&accumulation.blit_pipeline);
            pass.set_bind_group(0, &accumulation.blit_bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        resources.queue.submit(std::iter::once(encoder.finish()));
        true
    }

    /// 把场景编码进给定目标纹理视图并提交，**不**呈现。
    ///
    /// 屏幕帧与离屏回读共用这一条路径：全局参数、中间纹理、实例缓冲的溢出重试必须完全
    /// 一致，否则「截出来的图」和「屏上看到的」会对不上。返回 `false` 表示实例缓冲已经
    /// 长到上限、这一帧被放弃。
    fn render_scene_to_view(&mut self, scene: &Scene, target_view: &wgpu::TextureView) -> bool {
        self.render_scene_to_view_in(scene, target_view, None)
    }

    /// 带可选局部区域的场景编码。
    ///
    /// `Some(region)` 时颜色附件 `Load` 保留上一帧、深度附件 `Clear` 重建，并用 scissor
    /// 把写入限制在给定矩形内——这是增量重画：脏区外的颜色原样保留，脏区内按本帧的
    /// quad 排序重建深度（**不能** Load 旧深度：anti-overdraw 深度依赖当帧 quad 数量与
    /// 顺序，两帧 quad 数不同时旧深度会让新图元被误剔除）。
    /// `None` 时走原来的整帧 `Clear`，与既有行为完全一致。
    fn render_scene_to_view_in(
        &mut self,
        scene: &Scene,
        target_view: &wgpu::TextureView,
        region: Option<wgpu::Rect<u32>>,
    ) -> bool {
        let gamma_params = GammaParams {
            gamma_ratios: self.rendering_params.gamma_ratios,
            grayscale_enhanced_contrast: self.rendering_params.grayscale_enhanced_contrast,
            subpixel_enhanced_contrast: self.rendering_params.subpixel_enhanced_contrast,
            is_bgr: self.is_bgr as u32,
            _pad: 0,
        };

        let globals = GlobalParams {
            viewport_size: [
                self.surface_config.width as f32,
                self.surface_config.height as f32,
            ],
            premultiplied_alpha: if self.surface_config.alpha_mode
                == wgpu::CompositeAlphaMode::PreMultiplied
            {
                1
            } else {
                0
            },
            // 不透明通道的反向索引需要全局 quad 数。
            quad_count: scene.quads.len() as u32,
            pad: 0,
            pad2: 0,
        };

        {
            let resources = self.resources();
            resources.queue.write_buffer(
                &resources.globals_buffer,
                0,
                bytemuck::bytes_of(&globals),
            );
            resources.queue.write_buffer(
                &resources.globals_buffer,
                self.gamma_offset,
                bytemuck::bytes_of(&gamma_params),
            );
        }

        // anti-overdraw 深度纹理：尺寸取当前 surface 配置（离屏渲染路径已先经
        // update_drawable_size 把配置与目标纹理对齐）。
        let depth_view = self.ensure_depth_texture(wgpu::Extent3d {
            width: self.surface_config.width,
            height: self.surface_config.height,
            depth_or_array_layers: 1,
        });

        loop {
            let mut instance_offset: u64 = 0;
            // 首轮赋值发生在不透明通道处，这里不预设初值。
            let mut overflow;

            let mut encoder =
                self.resources()
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("main_encoder"),
                    });

            {
                let is_partial = region.is_some();
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("main_pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: target_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            // 增量重画保留上一帧颜色，只在 scissor 区域写入本帧。
                            load: if is_partial {
                                wgpu::LoadOp::Load
                            } else {
                                wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                            },
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    // 深度从 0 开始（「越大越近」），帧末丢弃不必存回。增量重画也在
                    // 脏区内清空重建：深度值依赖当帧 quad 排序，不能跨帧 Load。
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0.0),
                            store: wgpu::StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });

                if let Some(rect) = region {
                    pass.set_scissor_rect(rect.x, rect.y, rect.w, rect.h);
                }

                // 不透明通道：从前往后画不透明矩形并写深度，非候选实例在
                // 顶点着色器里退化为退化三角形。
                overflow = !self.draw_opaque_quads(&scene.quads, &mut instance_offset, &mut pass);
                if !overflow {
                    // 视口深度游标（对齐上游 D2）：Quad 批的顶点着色器逐实例算深度，
                    // 视口保持 (0,1)；其余批把深度钉在「已画完的最后一个 quad」与
                    // 「下一个 quad」之间的中点，落在已画的不透明矩形后面就在深度
                    // 测试处被剔除。否则非 quad 图元不测深度，会错误浮在插入更晚的
                    // 不透明矩形之上（z-order 反转）。
                    let depth_scale = quad_depth_scale(scene.quads.len());
                    let viewport_width = self.surface_config.width as f32;
                    let viewport_height = self.surface_config.height as f32;
                    let mut quad_cursor: u32 = 0;
                    for batch in scene.batches() {
                        let (min_depth, max_depth) = if matches!(&batch, PrimitiveBatch::Quads(_)) {
                            (0.0, 1.0)
                        } else {
                            let depth = quad_depth_between(quad_cursor, depth_scale);
                            (depth, depth)
                        };
                        pass.set_viewport(
                            0.0,
                            0.0,
                            viewport_width,
                            viewport_height,
                            min_depth,
                            max_depth,
                        );
                        let ok = match batch {
                            PrimitiveBatch::Quads(range) => {
                                quad_cursor += range.len() as u32;
                                self.draw_quads(
                                    &scene.quads[range],
                                    &mut instance_offset,
                                    &mut pass,
                                )
                            }
                            PrimitiveBatch::Shadows(range) => self.draw_shadows(
                                &scene.shadows[range],
                                &mut instance_offset,
                                &mut pass,
                            ),
                            PrimitiveBatch::Paths(range) => self.draw_path_tiles(
                                &scene.paths[range],
                                &mut instance_offset,
                                &mut pass,
                            ),
                            PrimitiveBatch::Underlines(range) => self.draw_underlines(
                                &scene.underlines[range],
                                &mut instance_offset,
                                &mut pass,
                            ),
                            PrimitiveBatch::MonochromeSprites { texture_id, range } => self
                                .draw_monochrome_sprites(
                                    &scene.monochrome_sprites[range],
                                    texture_id,
                                    &mut instance_offset,
                                    &mut pass,
                                ),
                            PrimitiveBatch::SubpixelSprites { texture_id, range } => self
                                .draw_subpixel_sprites(
                                    &scene.subpixel_sprites[range],
                                    texture_id,
                                    &mut instance_offset,
                                    &mut pass,
                                ),
                            PrimitiveBatch::PolychromeSprites { texture_id, range } => self
                                .draw_polychrome_sprites(
                                    &scene.polychrome_sprites[range],
                                    texture_id,
                                    &mut instance_offset,
                                    &mut pass,
                                ),
                            PrimitiveBatch::Surfaces(range) => self.draw_surfaces(
                                &scene.surfaces[range],
                                &mut instance_offset,
                                &mut pass,
                            ),
                        };
                        if !ok {
                            overflow = true;
                            break;
                        }
                    }
                }
            }

            if overflow {
                drop(encoder);
                if self.instance_buffer_capacity >= self.max_buffer_size {
                    log::error!(
                        "instance buffer size grew too large: {}",
                        self.instance_buffer_capacity
                    );
                    return false;
                }
                self.grow_instance_buffer();
                continue;
            }

            self.resources()
                .queue
                .submit(std::iter::once(encoder.finish()));
            return true;
        }
    }

    /// 把场景渲染到离屏纹理并回读像素，返回 `(宽, 高, RGBA8 像素)`，**不**呈现到屏幕。
    ///
    /// 目标尺寸取当前 surface 配置，也就是「屏幕上正在显示的这一帧」。
    /// 编码路径与 `draw` 完全相同（`render_scene_to_view`），只是目标换成带 `COPY_SRC`
    /// 的纹理，随后把这张纹理拷进 `MAP_READ` 缓冲并等待 GPU 完成。
    ///
    /// 注意：这是**活窗口**路径，本机只做过编译验证。它要求 GPU 队列能在调用者阻塞期间
    /// 退休提交，而主线程阻塞时交换链帧通常要等事件循环释放，所以同步调用可能等不到完成；
    /// 要稳定出图请用无头渲染器。
    pub fn render_scene_to_pixels(&mut self, scene: &Scene) -> anyhow::Result<(u32, u32, Vec<u8>)> {
        if !self.surface_configured {
            anyhow::bail!("surface 未配置，无法离屏渲染");
        }
        let size = Size {
            width: DevicePixels(self.surface_config.width as i32),
            height: DevicePixels(self.surface_config.height as i32),
        };
        self.render_scene_to_pixels_at(scene, size)
    }

    /// 按指定尺寸离屏渲染并回读像素，供无头渲染器使用。
    ///
    /// 尺寸与当前配置不同时，会走和窗口缩放一样的重建路径（销毁并延迟重建中间纹理），
    /// 保证全局参数里的视口尺寸与目标纹理一致。
    pub fn render_scene_to_pixels_at(
        &mut self,
        scene: &Scene,
        size: Size<DevicePixels>,
    ) -> anyhow::Result<(u32, u32, Vec<u8>)> {
        self.update_drawable_size(size);
        let width = self.surface_config.width;
        let height = self.surface_config.height;
        let format = self.surface_config.format;
        if width == 0 || height == 0 {
            anyhow::bail!("渲染目标尺寸为 0，无法回读像素");
        }

        // 与 draw 同口径：先把图集里待上传的条目刷进纹理，否则这一帧的图形是空的
        self.atlas.before_frame();

        // 后面要在 &mut self 之外等 GPU，先把 device/queue 的句柄取出来
        let (device, queue) = {
            let resources = self.resources();
            (resources.device.clone(), resources.queue.clone())
        };

        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("render_to_image_target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());
        if !self.render_scene_to_view(scene, &target_view) {
            anyhow::bail!("场景渲染被放弃（实例缓冲已达上限）");
        }
        drop(target_view);

        let pixels = self.read_texture_pixels(&device, &queue, &target, width, height, format)?;
        Ok((width, height, pixels))
    }

    /// 把一张 `RENDER_ATTACHMENT | COPY_SRC` 纹理回读成直序 RGBA8 像素。
    ///
    /// 整帧截图与增量 oracle 共用这一条回读路径，保证两者的字节口径一致；
    /// 每行按 `COPY_BYTES_PER_ROW_ALIGNMENT` 对齐，尾部填充字节跳过。
    fn read_texture_pixels(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
    ) -> anyhow::Result<Vec<u8>> {
        let bytes_per_row = width as usize * 4;
        let aligned_bytes_per_row =
            (bytes_per_row as u64).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as u64);
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("render_to_image_readback"),
            size: aligned_bytes_per_row * height as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("render_to_image_copy"),
        });
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfoBase {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(aligned_bytes_per_row as u32),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(std::iter::once(encoder.finish()));

        let (sender, receiver) = std::sync::mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = sender.send(result);
            });
        // 回读缓冲要等这笔拷贝跑完才有内容，而 map_async 的回调只在 poll 期间触发。
        // 用 `PollType::Poll` 自旋而不是 `Wait{timeout}`：本机实测 GL/llvmpipe 上 Poll 一次
        // 即退休；lavapipe（软件 Vulkan）上 `Wait` 会立刻返回 `Timeout` 且不推进围栏，
        // `Poll` 自旋 60 秒也收不上来 —— 这种驱动在离屏上下文创建时就被
        // `WgpuContext::probe_offscreen_readback` 筛掉了，这里的 deadline 只兜住之后的意外。
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            match receiver.try_recv() {
                Ok(result) => {
                    result.map_err(|error| anyhow::anyhow!("映射回读缓冲失败: {error:?}"))?;
                    break;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    anyhow::bail!("回读回调没有触发");
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    if std::time::Instant::now() >= deadline {
                        let last_error = self
                            .last_error
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .clone();
                        anyhow::bail!(
                            "等待回读超时（适配器 {:?} {:?}），GPU 错误: {last_error:?}",
                            self.adapter_info.name,
                            self.adapter_info.backend
                        );
                    }
                    device.poll(wgpu::PollType::Poll)?;
                }
            }
        }

        // Vulkan 的首选 surface 格式是 B8G8R8A8，而 RGBA8 像素要的是 R G B A，按实际格式换序
        let is_bgr = matches!(
            format,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
        );
        let mapped = readback
            .slice(..)
            .get_mapped_range()
            .map_err(|error| anyhow::anyhow!("读取回读缓冲失败: {error:?}"))?;
        let mut pixels = vec![0u8; bytes_per_row * height as usize];
        for row in 0..height as usize {
            let src = &mapped[row * aligned_bytes_per_row as usize..][..bytes_per_row];
            let dst = &mut pixels[row * bytes_per_row..][..bytes_per_row];
            if is_bgr {
                for (out, input) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                    out.copy_from_slice(&[input[2], input[1], input[0], input[3]]);
                }
            } else {
                dst.copy_from_slice(src);
            }
        }
        drop(mapped);
        readback.unmap();

        Ok(pixels)
    }

    /// 增量重画正确性 oracle：先在目标纹理上整帧画 `previous`（Clear + Store 深度），
    /// 再只提交 `current` 的脏区（Load + scissor），最后回读。
    ///
    /// 与 `render_scene_to_pixels_at(current)` 的全量结果逐像素比对，若相等则说明
    /// 「只重画脏区」没有丢失任何像素。这是 GPU 局部提交落地前最关键的一致性验证。
    pub fn render_delta_to_pixels(
        &mut self,
        previous: &Scene,
        current: &Scene,
        dirty: wgpu::Rect<u32>,
        size: Size<DevicePixels>,
    ) -> anyhow::Result<(u32, u32, Vec<u8>)> {
        self.update_drawable_size(size);
        let width = self.surface_config.width;
        let height = self.surface_config.height;
        let format = self.surface_config.format;
        if width == 0 || height == 0 {
            anyhow::bail!("渲染目标尺寸为 0，无法回读像素");
        }

        self.atlas.before_frame();
        let (device, queue) = {
            let resources = self.resources();
            (resources.device.clone(), resources.queue.clone())
        };

        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("delta_oracle_target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });

        // 第一遍：整帧画基准场景。
        {
            let view = target.create_view(&wgpu::TextureViewDescriptor::default());
            if !self.render_scene_to_view(previous, &view) {
                anyhow::bail!("基准场景渲染被放弃（实例缓冲已达上限）");
            }
        }
        // 第二遍：只在脏区画本帧，颜色基于第一遍 Load，深度在脏区内重建。
        {
            let view = target.create_view(&wgpu::TextureViewDescriptor::default());
            if !self.render_scene_to_view_in(current, &view, Some(dirty)) {
                anyhow::bail!("增量场景渲染被放弃（实例缓冲已达上限）");
            }
        }

        let pixels = self.read_texture_pixels(&device, &queue, &target, width, height, format)?;
        Ok((width, height, pixels))
    }

    /// 累积重画 oracle：在一张常驻纹理上按顺序重画多帧，模拟生产累积纹理的跨帧行为。
    ///
    /// `frames` 每项为 `(场景, 脏区)`：第 0 帧整帧画（忽略脏区），后续帧只提交脏区，
    /// 颜色从上一帧保留、深度在脏区内重建。每帧画完立即回读，返回逐帧像素序列，
    /// 供与「逐帧全量渲染」的结果逐像素比对——验证跨帧累积既不丢像素、也不留残影。
    ///
    /// 这是生产累积纹理（颜色 `Load` + scissor）核心机制的纯 GPU 验证；全部在离屏
    /// 纹理上完成，不依赖真实窗口呈现。
    pub fn render_accumulated_to_pixels(
        &mut self,
        frames: &[(&Scene, wgpu::Rect<u32>)],
        size: Size<DevicePixels>,
    ) -> anyhow::Result<Vec<Vec<u8>>> {
        if frames.is_empty() {
            return Ok(Vec::new());
        }
        self.update_drawable_size(size);
        let width = self.surface_config.width;
        let height = self.surface_config.height;
        let format = self.surface_config.format;
        if width == 0 || height == 0 {
            anyhow::bail!("渲染目标尺寸为 0，无法回读像素");
        }

        self.atlas.before_frame();
        let (device, queue) = {
            let resources = self.resources();
            (resources.device.clone(), resources.queue.clone())
        };

        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("accumulated_oracle_target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());

        let mut frames_pixels = Vec::with_capacity(frames.len());
        for (index, (scene, dirty)) in frames.iter().enumerate() {
            let submitted = if index == 0 {
                self.render_scene_to_view(scene, &view)
            } else {
                self.render_scene_to_view_in(scene, &view, Some(*dirty))
            };
            if !submitted {
                anyhow::bail!("第 {index} 帧渲染被放弃（实例缓冲已达上限）");
            }
            frames_pixels
                .push(self.read_texture_pixels(&device, &queue, &target, width, height, format)?);
        }
        Ok(frames_pixels)
    }

    /// 窗口 resize oracle：与 `render_accumulated_to_pixels` 不同，这里逐帧可带
    /// 不同尺寸，精确模拟生产 `draw_incremental` 中 `ensure_accumulation` 的
    /// 尺寸回退——尺寸变化时重建累积纹理并整帧重画，尺寸不变才按脏区增量。
    /// 每帧回读，供与「逐帧全量」比对，验证 resize 后既不缺块也不错位。
    pub fn render_resize_to_pixels(
        &mut self,
        frames: &[(&Scene, Size<DevicePixels>, wgpu::Rect<u32>)],
    ) -> anyhow::Result<Vec<(u32, u32, Vec<u8>)>> {
        if frames.is_empty() {
            return Ok(Vec::new());
        }

        let mut target: Option<wgpu::Texture> = None;
        let mut result = Vec::with_capacity(frames.len());

        for (scene, size, dirty) in frames {
            self.update_drawable_size(*size);
            let width = self.surface_config.width;
            let height = self.surface_config.height;
            let format = self.surface_config.format;
            if width == 0 || height == 0 {
                anyhow::bail!("渲染目标尺寸为 0，无法回读像素");
            }

            // 尺寸变化或首帧：重建离屏目标，等价于生产 ensure_accumulation
            // 发现尺寸不匹配 → 新纹理 valid=false → 本帧走全量重画。
            let size_matches = target
                .as_ref()
                .is_some_and(|t| t.width() == width && t.height() == height);
            if !size_matches {
                target = Some(
                    self.resources()
                        .device
                        .create_texture(&wgpu::TextureDescriptor {
                            label: Some("resize_oracle_target"),
                            size: wgpu::Extent3d {
                                width,
                                height,
                                depth_or_array_layers: 1,
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format,
                            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                                | wgpu::TextureUsages::COPY_SRC,
                            view_formats: &[],
                            texture_binding_view_dimension: None,
                        }),
                );
            }
            let view = target
                .as_ref()
                .unwrap()
                .create_view(&wgpu::TextureViewDescriptor::default());

            self.atlas.before_frame();
            let submitted = if size_matches {
                self.render_scene_to_view_in(scene, &view, Some(*dirty))
            } else {
                self.render_scene_to_view(scene, &view)
            };
            if !submitted {
                anyhow::bail!("第 {} 帧渲染被放弃", result.len());
            }

            let (device, queue) = {
                let resources = self.resources();
                (resources.device.clone(), resources.queue.clone())
            };
            let pixels = self.read_texture_pixels(
                &device,
                &queue,
                target.as_ref().unwrap(),
                width,
                height,
                format,
            )?;
            result.push((width, height, pixels));
        }
        Ok(result)
    }

    /// blit 链路 oracle：整帧画到累积纹理 → 经 blit 管线复制到目标纹理 → 回读。
    ///
    /// 与直接整帧画到目标纹理的结果逐像素比对，验证增量呈现最后一道 blit 既不改色、
    /// 也不翻转/错位。这是生产 `draw_incremental` 末尾 blit 步骤的无头等价验证。
    pub fn render_blit_to_pixels(
        &mut self,
        scene: &Scene,
        size: Size<DevicePixels>,
    ) -> anyhow::Result<(u32, u32, Vec<u8>)> {
        self.update_drawable_size(size);
        let width = self.surface_config.width;
        let height = self.surface_config.height;
        let format = self.surface_config.format;
        if width == 0 || height == 0 {
            anyhow::bail!("渲染目标尺寸为 0，无法回读像素");
        }

        self.atlas.before_frame();
        // 建好累积纹理并整帧写入（首帧语义）。
        self.ensure_accumulation();
        self.accumulation.as_mut().unwrap().valid = false;
        {
            let view = self.accumulation.as_ref().unwrap().view.clone();
            if !self.render_scene_to_view(scene, &view) {
                anyhow::bail!("累积纹理渲染被放弃");
            }
        }

        let (device, queue) = {
            let resources = self.resources();
            (resources.device.clone(), resources.queue.clone())
        };
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("blit_oracle_target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        if !self.blit_accumulation_to_view(&view) {
            anyhow::bail!("blit 未完成");
        }
        let pixels = self.read_texture_pixels(&device, &queue, &target, width, height, format)?;
        Ok((width, height, pixels))
    }

    fn draw_quads(
        &self,
        quads: &[Quad],
        instance_offset: &mut u64,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> bool {
        // SAFETY: 实例切片来自 `#[repr(C)]` 的 GPU 结构，只按字节拷贝进实例缓冲。
        let data = unsafe { Self::instance_bytes(quads) };
        self.draw_instances(
            data,
            quads.len() as u32,
            &self.resources().pipelines.quads,
            instance_offset,
            pass,
        )
    }

    /// 不透明通道：把全部 quad 实例一次性写入实例缓冲，顶点着色器按
    /// `quad_count - 1 - instance_id` 反向索引全局 quad 号（从前往后画），
    /// 非「实心不透明矩形」的实例退化为退化三角形。
    fn draw_opaque_quads(
        &self,
        quads: &[Quad],
        instance_offset: &mut u64,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> bool {
        // SAFETY: 实例切片来自 `#[repr(C)]` 的 GPU 结构，只按字节拷贝进实例缓冲。
        let data = unsafe { Self::instance_bytes(quads) };
        self.draw_instances(
            data,
            quads.len() as u32,
            &self.resources().pipelines.opaque_quads,
            instance_offset,
            pass,
        )
    }

    /// 确保深度纹理与目标尺寸一致（尺寸变化时重建），返回其视图。
    fn ensure_depth_texture(&mut self, size: wgpu::Extent3d) -> wgpu::TextureView {
        if let Some(depth) = &self.depth_texture {
            if depth.texture.width() == size.width && depth.texture.height() == size.height {
                return depth.view.clone();
            }
        }
        let texture = self
            .resources()
            .device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("depth_texture"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.depth_texture = Some(DepthTexture {
            texture,
            view: view.clone(),
        });
        view
    }

    fn draw_shadows(
        &self,
        shadows: &[Shadow],
        instance_offset: &mut u64,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> bool {
        // SAFETY: 实例切片来自 `#[repr(C)]` 的 GPU 结构，只按字节拷贝进实例缓冲。
        let data = unsafe { Self::instance_bytes(shadows) };
        self.draw_instances(
            data,
            shadows.len() as u32,
            &self.resources().pipelines.shadows,
            instance_offset,
            pass,
        )
    }

    fn draw_underlines(
        &self,
        underlines: &[Underline],
        instance_offset: &mut u64,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> bool {
        // SAFETY: 实例切片来自 `#[repr(C)]` 的 GPU 结构，只按字节拷贝进实例缓冲。
        let data = unsafe { Self::instance_bytes(underlines) };
        self.draw_instances(
            data,
            underlines.len() as u32,
            &self.resources().pipelines.underlines,
            instance_offset,
            pass,
        )
    }

    fn draw_monochrome_sprites(
        &self,
        sprites: &[MonochromeSprite],
        texture_id: AtlasTextureId,
        instance_offset: &mut u64,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> bool {
        // 纹理可能在场景构建后被释放（缓存视图重放旧绘制），跳过这批精灵即可。
        let Some(tex_info) = self.atlas.get_texture_info(texture_id) else {
            return true;
        };
        // SAFETY: 实例切片来自 `#[repr(C)]` 的 GPU 结构，只按字节拷贝进实例缓冲。
        let data = unsafe { Self::instance_bytes(sprites) };
        self.draw_instances_with_texture(
            data,
            sprites.len() as u32,
            &tex_info.view,
            &self.resources().pipelines.mono_sprites,
            instance_offset,
            pass,
        )
    }

    fn draw_subpixel_sprites(
        &self,
        sprites: &[SubpixelSprite],
        texture_id: AtlasTextureId,
        instance_offset: &mut u64,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> bool {
        // 纹理可能在场景构建后被释放（缓存视图重放旧绘制），跳过这批精灵即可。
        let Some(tex_info) = self.atlas.get_texture_info(texture_id) else {
            return true;
        };
        // SAFETY: 实例切片来自 `#[repr(C)]` 的 GPU 结构，只按字节拷贝进实例缓冲。
        let data = unsafe { Self::instance_bytes(sprites) };
        let resources = self.resources();
        let pipeline = resources
            .pipelines
            .subpixel_sprites
            .as_ref()
            .unwrap_or(&resources.pipelines.mono_sprites);
        self.draw_instances_with_texture(
            data,
            sprites.len() as u32,
            &tex_info.view,
            pipeline,
            instance_offset,
            pass,
        )
    }

    fn draw_polychrome_sprites(
        &self,
        sprites: &[PolychromeSprite],
        texture_id: AtlasTextureId,
        instance_offset: &mut u64,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> bool {
        // 纹理可能在场景构建后被释放（缓存视图重放旧绘制），跳过这批精灵即可。
        let Some(tex_info) = self.atlas.get_texture_info(texture_id) else {
            return true;
        };
        // SAFETY: 实例切片来自 `#[repr(C)]` 的 GPU 结构，只按字节拷贝进实例缓冲。
        let data = unsafe { Self::instance_bytes(sprites) };
        self.draw_instances_with_texture(
            data,
            sprites.len() as u32,
            &tex_info.view,
            &self.resources().pipelines.poly_sprites,
            instance_offset,
            pass,
        )
    }

    fn draw_instances(
        &self,
        data: &[u8],
        instance_count: u32,
        pipeline: &wgpu::RenderPipeline,
        instance_offset: &mut u64,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> bool {
        if instance_count == 0 {
            return true;
        }
        let Some((offset, size)) = self.write_to_instance_buffer(instance_offset, data) else {
            return false;
        };
        let resources = self.resources();
        let bind_group = resources
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &resources.bind_group_layouts.instances,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.instance_binding(offset, size),
                }],
            });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &resources.globals_bind_group, &[]);
        pass.set_bind_group(1, &bind_group, &[]);
        pass.draw(0..4, 0..instance_count);
        true
    }

    fn draw_instances_with_texture(
        &self,
        data: &[u8],
        instance_count: u32,
        texture_view: &wgpu::TextureView,
        pipeline: &wgpu::RenderPipeline,
        instance_offset: &mut u64,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> bool {
        if instance_count == 0 {
            return true;
        }
        let Some((offset, size)) = self.write_to_instance_buffer(instance_offset, data) else {
            return false;
        };
        let resources = self.resources();
        let bind_group = resources
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &resources.bind_group_layouts.instances_with_texture,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.instance_binding(offset, size),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(texture_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&resources.atlas_sampler),
                    },
                ],
            });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &resources.globals_bind_group, &[]);
        pass.set_bind_group(1, &bind_group, &[]);
        pass.draw(0..4, 0..instance_count);
        true
    }

    /// 绘制外部 surface（S2/S3）。
    ///
    /// - Linux / Android / Web `WgpuTexture`：同设备纹理直接采样（S2 快路径）。
    /// - Linux `DmaBuf`：通过 Vulkan HAL 导入为纹理后采样（S3 零拷贝）；不支持的
    ///   格式/后端/修饰符可观测降级跳过，不 panic。
    ///
    /// `instance_offset` / `pass` 只在 Linux 快路径分支用到；非 Linux 上函数体
    /// 只跳过 surface，豁免 unused_variables 以通过 `-D warnings`。
    #[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
    fn draw_surfaces(
        &mut self,
        surfaces: &[rgpui::PaintSurface],
        instance_offset: &mut u64,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> bool {
        for surface in surfaces {
            // Linux、Android 与 Web 都用 wgpu + 同设备 RGBA 纹理上传，共享 surface 采样路径。
            #[cfg(any(target_os = "linux", target_os = "android", target_family = "wasm"))]
            {
                match &surface.source {
                    rgpui::SurfaceSource::WgpuTexture(frame) => {
                        // 用 `&dyn Any` 的 downcast_ref 而不是 `Arc::downcast`：
                        // 原生平台句柄是 `Arc<dyn Any + Send + Sync>`、wasm 上是
                        // `Arc<dyn Any>`（浏览器 wgpu 纹理不是 Send+Sync），两者都能
                        // 先 coerce 成 `&dyn Any` 再取引用，`wgpu::Texture` 本身是 Clone 句柄。
                        let any: &dyn std::any::Any = frame.texture.as_ref();
                        let Some(texture) = any.downcast_ref::<wgpu::Texture>().cloned() else {
                            log::warn!("WgpuTexture 帧句柄类型不是 wgpu::Texture，已跳过");
                            continue;
                        };
                        if !self.draw_surface_texture(&texture, surface, instance_offset, pass) {
                            return false;
                        }
                        continue;
                    }
                    // dma-buf 是 Linux 专有句柄（Android 的 SurfaceSource 无此变体）。
                    #[cfg(target_os = "linux")]
                    rgpui::SurfaceSource::DmaBuf(frame) => {
                        let imported = {
                            let device = &self.resources().device;
                            crate::dmabuf_import::import_dmabuf_texture(device, frame)
                        };
                        match imported {
                            Ok(texture) => {
                                if !self.draw_surface_texture(
                                    &texture,
                                    surface,
                                    instance_offset,
                                    pass,
                                ) {
                                    return false;
                                }
                            }
                            Err(err) => {
                                self.skipped_dmabuf_surface_batches += 1;
                                static WARNED: std::sync::atomic::AtomicBool =
                                    std::sync::atomic::AtomicBool::new(false);
                                if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                                    log::warn!(
                                        "Linux dma-buf 导入失败，已降级跳过（可观测，不 panic）: {err}"
                                    );
                                }
                                continue;
                            }
                        }
                        continue;
                    }
                }
            }

            // 其他来源（当前后端未接通）安全跳过。
            #[cfg(not(any(target_os = "linux", target_os = "android", target_family = "wasm")))]
            let _ = surface;
        }
        true
    }

    /// 把一张已就绪的 RGBA 纹理按 surface bounds 画出来（Linux / Android / Web surface 快路径共用）。
    #[cfg(any(target_os = "linux", target_os = "android", target_family = "wasm"))]
    fn draw_surface_texture(
        &mut self,
        texture: &wgpu::Texture,
        surface: &rgpui::PaintSurface,
        instance_offset: &mut u64,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> bool {
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("external_surface_view"),
            ..Default::default()
        });
        let instance = GpuSurfaceRgba {
            order: 0,
            pad: 0,
            bounds: surface.bounds,
            content_mask: surface.content_mask.bounds,
        };
        // SAFETY: 实例切片来自 `#[repr(C)]` 的 GPU 结构，只按字节拷贝进实例缓冲。
        let data = unsafe { Self::instance_bytes(std::slice::from_ref(&instance)) };
        self.draw_instances_with_texture(
            data,
            1,
            &view,
            &self.resources().pipelines.surfaces,
            instance_offset,
            pass,
        )
    }

    /// 将实例切片视为原始字节切片；调用方只把结果拷贝进 GPU 缓冲。
    ///
    /// # Safety
    /// 调用方不得依赖返回字节中结构体填充字节的具体值。
    unsafe fn instance_bytes<T>(instances: &[T]) -> &[u8] {
        // SAFETY: `instances` 是有效切片，`size_of_val` 给出的字节范围不超出其分配；
        // 返回切片的生命周期与输入相同，且调用方只做内存拷贝。
        unsafe {
            std::slice::from_raw_parts(
                instances.as_ptr() as *const u8,
                std::mem::size_of_val(instances),
            )
        }
    }

    /// 路径瓦片批：把批内路径的三条 GPU 数组（绘制参数 / 曲线 / 瓦片）写入
    /// 实例缓冲并按瓦片实例数绘制。瓦片与曲线的下标按批内平铺结果取值，
    /// 无须全局基址。
    fn draw_path_tiles(
        &self,
        paths: &[PaintedPath],
        instance_offset: &mut u64,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> bool {
        let mut paint_data = Vec::new();
        let mut curve_data = Vec::new();
        let mut tile_data = Vec::new();
        for path in paths {
            path.append_to(&mut paint_data, &mut curve_data, &mut tile_data);
        }
        if tile_data.is_empty() {
            return true;
        }

        let Some((paint_offset, paint_size)) = self
            // SAFETY: 实例切片来自 `#[repr(C)]` 的 GPU 结构，只按字节拷贝进实例缓冲。
            .write_to_instance_buffer(instance_offset, unsafe {
                Self::instance_bytes(&paint_data)
            })
        else {
            return false;
        };
        let Some((curve_offset, curve_size)) = self
            // SAFETY: 实例切片来自 `#[repr(C)]` 的 GPU 结构，只按字节拷贝进实例缓冲。
            .write_to_instance_buffer(instance_offset, unsafe {
                Self::instance_bytes(&curve_data)
            })
        else {
            return false;
        };
        let Some((tile_offset, tile_size)) = self
            // SAFETY: 实例切片来自 `#[repr(C)]` 的 GPU 结构，只按字节拷贝进实例缓冲。
            .write_to_instance_buffer(instance_offset, unsafe { Self::instance_bytes(&tile_data) })
        else {
            return false;
        };

        let resources = self.resources();
        let bind_group = resources
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("path_tiles_bind_group"),
                layout: &resources.bind_group_layouts.path_tiles,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.instance_binding(tile_offset, tile_size),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: self.instance_binding(curve_offset, curve_size),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: self.instance_binding(paint_offset, paint_size),
                    },
                ],
            });

        pass.set_pipeline(&resources.pipelines.path_tiles);
        pass.set_bind_group(0, &resources.globals_bind_group, &[]);
        pass.set_bind_group(1, &bind_group, &[]);
        pass.draw(0..4, 0..tile_data.len() as u32);
        true
    }

    fn grow_instance_buffer(&mut self) {
        let new_capacity = (self.instance_buffer_capacity * 2).min(self.max_buffer_size);
        log::info!("increased instance buffer size to {}", new_capacity);
        let resources = self.resources_mut();
        resources.instance_buffer = resources.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("instance_buffer"),
            size: new_capacity,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.instance_buffer_capacity = new_capacity;
    }

    fn write_to_instance_buffer(
        &self,
        instance_offset: &mut u64,
        data: &[u8],
    ) -> Option<(u64, NonZeroU64)> {
        let offset = (*instance_offset).next_multiple_of(self.storage_buffer_alignment);
        let size = (data.len() as u64).max(16);
        if offset + size > self.instance_buffer_capacity {
            return None;
        }
        let resources = self.resources();
        resources
            .queue
            .write_buffer(&resources.instance_buffer, offset, data);
        *instance_offset = offset + size;
        Some((offset, NonZeroU64::new(size).expect("size is at least 16")))
    }

    fn instance_binding(&self, offset: u64, size: NonZeroU64) -> wgpu::BindingResource<'_> {
        wgpu::BindingResource::Buffer(wgpu::BufferBinding {
            buffer: &self.resources().instance_buffer,
            offset,
            size: Some(size),
        })
    }

    /// Mark the surface as unconfigured so rendering is skipped until a new
    /// surface is provided via [`replace_surface`](Self::replace_surface).
    ///
    /// This does **not** drop the renderer  — the device, queue, atlas, and
    /// pipelines stay alive.  Use this when the native window is destroyed
    /// (e.g. Android `TerminateWindow`) but you intend to re-create the
    /// surface later without losing cached atlas textures.
    pub fn unconfigure_surface(&mut self) {
        self.surface_configured = false;
    }

    /// Replace the wgpu surface with a new one (e.g. after Android destroys
    /// and recreates the native window).  Keeps the device, queue, atlas, and
    /// all pipelines intact so cached `AtlasTextureId`s remain valid.
    ///
    /// The `instance` **must** be the same [`wgpu::Instance`] that was used to
    /// create the adapter and device (i.e. from the [`WgpuContext`]).  Using a
    /// different instance will cause a "Device does not exist" panic because
    /// the wgpu device is bound to its originating instance.
    #[cfg(not(target_family = "wasm"))]
    pub fn replace_surface<W: HasWindowHandle>(
        &mut self,
        window: &W,
        config: WgpuSurfaceConfig,
        instance: &wgpu::Instance,
    ) -> anyhow::Result<()> {
        let window_handle = window
            .window_handle()
            .map_err(|e| anyhow::anyhow!("Failed to get window handle: {e}"))?;

        let surface = create_surface(instance, window_handle.as_raw())?;

        let width = (config.size.width.0 as u32).max(1);
        let height = (config.size.height.0 as u32).max(1);

        let alpha_mode = if config.transparent {
            self.transparent_alpha_mode
        } else {
            self.opaque_alpha_mode
        };

        self.surface_config.width = width;
        self.surface_config.height = height;
        self.surface_config.alpha_mode = alpha_mode;
        if let Some(mode) = config.preferred_present_mode {
            self.surface_config.present_mode = mode;
        }

        {
            let res = self
                .resources
                .as_mut()
                .expect("GPU resources not available");
            surface.configure(&res.device, &self.surface_config);
            res.surface = Some(surface);
        }

        self.surface_configured = true;

        Ok(())
    }

    pub fn destroy(&mut self) {
        // Release surface-bound GPU resources eagerly so the underlying native
        // window can be destroyed before the renderer itself is dropped.
        self.resources.take();
    }

    /// Returns true if the GPU device was lost and recovery is needed.
    pub fn device_lost(&self) -> bool {
        self.device_lost.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Returns true if a redraw is needed because GPU state was cleared.
    /// Calling this method clears the flag.
    pub fn needs_redraw(&mut self) -> bool {
        std::mem::take(&mut self.needs_redraw)
    }

    /// Recovers from a lost GPU device by recreating the renderer with a new context.
    ///
    /// Call this after detecting `device_lost()` returns true.
    ///
    /// This method coordinates recovery across multiple windows:
    /// - The first window to call this will recreate the shared context
    /// - Subsequent windows will adopt the already-recovered context
    #[cfg(not(target_family = "wasm"))]
    pub fn recover<W>(&mut self, window: &W) -> anyhow::Result<()>
    where
        W: HasWindowHandle + HasDisplayHandle + std::fmt::Debug + Send + Sync + Clone + 'static,
    {
        let gpu_context = self.context.as_ref().expect("recover requires gpu_context");

        // Check if another window already recovered the context
        let needs_new_context = gpu_context
            .borrow()
            .as_ref()
            .is_none_or(|ctx| ctx.device_lost());

        let window_handle = window
            .window_handle()
            .map_err(|e| anyhow::anyhow!("Failed to get window handle: {e}"))?;

        let surface = if needs_new_context {
            log::warn!("GPU device lost, recreating context...");

            // Drop old resources to release Arc<Device>/Arc<Queue> and GPU resources
            self.resources = None;
            *gpu_context.borrow_mut() = None;

            // Wait briefly for the GPU driver to stabilize, then try to
            // recreate the context without software renderers. If this fails
            // the caller should request another frame and retry  — the real GPU
            // may need more time to come back (e.g. after suspend/resume).
            std::thread::sleep(std::time::Duration::from_millis(350));

            let instance = WgpuContext::instance(Box::new(window.clone()));
            let surface = create_surface(&instance, window_handle.as_raw())?;
            let new_context =
                WgpuContext::new_rejecting_software(instance, &surface, self.compositor_gpu)?;
            *gpu_context.borrow_mut() = Some(new_context);
            surface
        } else {
            let ctx_ref = gpu_context.borrow();
            let instance = &ctx_ref.as_ref().unwrap().instance;
            create_surface(instance, window_handle.as_raw())?
        };

        let config = WgpuSurfaceConfig {
            size: rgpui::Size {
                width: rgpui::DevicePixels(self.surface_config.width as i32),
                height: rgpui::DevicePixels(self.surface_config.height as i32),
            },
            transparent: self.surface_config.alpha_mode != wgpu::CompositeAlphaMode::Opaque,
            preferred_present_mode: Some(self.surface_config.present_mode),
        };
        let gpu_context = Rc::clone(gpu_context);
        let ctx_ref = gpu_context.borrow();
        let context = ctx_ref.as_ref().expect("context should exist");

        self.resources = None;
        self.atlas.handle_device_lost(context);

        *self = Self::new_internal(
            Some(gpu_context.clone()),
            context,
            Some(surface),
            config,
            self.compositor_gpu,
            self.atlas.clone(),
        )?;

        log::info!("GPU recovery complete");
        Ok(())
    }
}

#[cfg(not(target_family = "wasm"))]
fn create_surface(
    instance: &wgpu::Instance,
    raw_window_handle: raw_window_handle::RawWindowHandle,
) -> anyhow::Result<wgpu::Surface<'static>> {
    // SAFETY: `raw_window_handle` 由调用方传入并保证在 surface 生命周期内有效，
    // 与 `create_surface_unsafe` 的前置条件一致。
    unsafe {
        instance
            .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                // Fall back to the display handle already provided via InstanceDescriptor::display.
                raw_display_handle: None,
                raw_window_handle,
            })
            .map_err(|e| anyhow::anyhow!("{e}"))
    }
}

struct RenderingParameters {
    gamma_ratios: [f32; 4],
    grayscale_enhanced_contrast: f32,
    subpixel_enhanced_contrast: f32,
}

impl RenderingParameters {
    fn new() -> Self {
        use std::env;

        let gamma = env::var("ZED_FONTS_GAMMA")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1.8_f32)
            .clamp(1.0, 2.2);
        let gamma_ratios = get_gamma_correction_ratios(gamma);

        let grayscale_enhanced_contrast = env::var("ZED_FONTS_GRAYSCALE_ENHANCED_CONTRAST")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1.0_f32)
            .max(0.0);

        let subpixel_enhanced_contrast = env::var("ZED_FONTS_SUBPIXEL_ENHANCED_CONTRAST")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0.5_f32)
            .max(0.0);

        Self {
            gamma_ratios,
            grayscale_enhanced_contrast,
            subpixel_enhanced_contrast,
        }
    }
}

// 本模块只测 S2/S3（Linux/Android wgpu 同设备快路径）。其他平台（如 Windows 走
// D3D12 shared texture）的 `draw_surfaces` 会跳过 WgpuTexture，测试必然得到全透明
// 而误报失败，因此整个模块按快路径平台门控。
#[cfg(all(
    test,
    not(target_family = "wasm"),
    any(target_os = "linux", target_os = "android")
))]
mod tests {
    use super::*;
    use rgpui::{
        Bounds, ContentMask, DevicePixels, PaintSurface, ScaledPixels, Scene, Size, SurfaceSource,
        WgpuTextureFrame, point, size,
    };

    /// S2/S3（Linux/Android wgpu 同设备快路径）：同设备 RGBA 纹理经 PaintSurface 采样后应原样出现在画面里。
    ///
    /// 若渲染器仍走旧的“Surfaces 全部跳过”分支，读回会是全透明/背景色而不是红色，本测试会失败。
    #[test]
    fn same_device_wgpu_texture_surface_renders_red_pixels() {
        let mut renderer = match WgpuRenderer::new_headless(
            size(DevicePixels(4), DevicePixels(4)),
            true,
        ) {
            Ok(r) => r,
            Err(error) => {
                eprintln!(
                    "[gpu-test] SKIP same_device_wgpu_texture_surface_renders_red_pixels: 无可用离屏 GPU 渲染器: {error:#}"
                );
                return;
            }
        };

        let (device, queue) = {
            let resources = renderer.resources();
            (resources.device.clone(), resources.queue.clone())
        };

        // 2x2 纯红 RGBA8 纹理（同设备创建，模拟 S2 借设备生产者）。
        let tex_size = wgpu::Extent3d {
            width: 2,
            height: 2,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test_surface_rgba"),
            size: tex_size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let red = [255u8, 0, 0, 255];
        let mut pixels = Vec::new();
        for _ in 0..4 {
            pixels.extend_from_slice(&red);
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(8),
                rows_per_image: Some(2),
            },
            tex_size,
        );

        let frame = WgpuTextureFrame::new(
            Arc::new(texture),
            Size::new(DevicePixels(2), DevicePixels(2)),
        );
        let mut scene = Scene::default();
        let bounds = Bounds {
            origin: point(ScaledPixels(0.0), ScaledPixels(0.0)),
            size: Size {
                width: ScaledPixels(4.0),
                height: ScaledPixels(4.0),
            },
        };
        scene.insert_primitive(PaintSurface {
            order: 0,
            bounds,
            content_mask: ContentMask { bounds },
            source: SurfaceSource::WgpuTexture(frame),
        });

        let (w, h, rgba) = renderer
            .render_scene_to_pixels_at(&scene, size(DevicePixels(4), DevicePixels(4)))
            .expect("render should succeed");
        assert_eq!((w, h), (4, 4));
        // 取中心像素；允许少量舍入余量。
        let idx = ((2 * w + 2) * 4) as usize;
        let p = &rgba[idx..idx + 4];
        assert!(
            p[0] > 200 && p[1] < 40 && p[2] < 40 && p[3] > 200,
            "同设备 surface 应被采样为红色；若得到非红色说明 surface 仍被跳过或采样错误: {:?}",
            p
        );
    }
}
