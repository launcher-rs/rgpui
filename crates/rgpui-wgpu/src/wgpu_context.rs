#[cfg(not(target_family = "wasm"))]
use anyhow::Context as _;
#[cfg(not(target_family = "wasm"))]
use rgpui::ResultExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(target_family = "wasm"))]
use std::sync::{Mutex, MutexGuard};
use wgpu::TextureFormat;

/// 串行化 GPU 适配器/设备的初始化。
///
/// `wgpu::Instance::request_adapter` 与 `Adapter::request_device` 在无独显、仅有
/// 软件适配器（lavapipe/WARP）的环境下并发调用会互相竞争，表现为多个离屏渲染
/// 测试同时卡死（`has been running for over 60 seconds`）。上下文创建是一次性
/// 操作，串行化没有实际吞吐损失；`cargo test --workspace` 默认多线程并发跑测试，
/// 必须在源头把这段初始化临界区保护起来。
///
/// 锁中毒（持有线程 panic）时直接取回内部 `()` 继续——这里只用于串行，不保护数据。
#[cfg(not(target_family = "wasm"))]
static GPU_INIT_LOCK: Mutex<()> = Mutex::new(());

/// 获取 GPU 初始化串行锁；覆盖生产路径与测试辅助里所有 `request_adapter` 调用。
/// 持有期间完成 adapter/device 请求后立即释放，不覆盖后续渲染器装配。
#[cfg(not(target_family = "wasm"))]
pub(crate) fn gpu_init_guard() -> MutexGuard<'static, ()> {
    GPU_INIT_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// wgpu GPU 上下文，包含设备、队列和适配器等信息
pub struct WgpuContext {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: Arc<wgpu::Device>,
    pub queue: Arc<wgpu::Queue>,
    dual_source_blending: bool,
    color_texture_format: wgpu::TextureFormat,
    device_lost: Arc<AtomicBool>,
    device_id: rgpui::GpuDeviceId,
}

/// 合成器 GPU 提示，用于适配器选择
#[derive(Clone, Copy)]
pub struct CompositorGpuHint {
    pub vendor_id: u32,
    pub device_id: u32,
}

/// Linux DRM 节点的稳定身份（major, minor），用于把 wgpu 适配器映射到
/// [`rgpui::GpuDeviceId::LinuxRenderNode`]。
///
/// 优先匹配 `/dev/dri/renderD*`，没有时回退到 `/dev/dri/card*`（本机 Hyper-V
/// 虚拟机只有 card 节点）。匹配按 PCI vendor/device id 在 sysfs 里做，找不到或
/// 不唯一时返回 `None`，调用方退回 `GpuDeviceId::Unknown`。
#[cfg(target_os = "linux")]
fn linux_drm_node_id(vendor: u32, device: u32) -> Option<(u32, u32)> {
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;

    fn read_hex(path: &Path) -> Option<u32> {
        let text = fs::read_to_string(path).ok()?;
        u32::from_str_radix(text.trim().trim_start_matches("0x"), 16).ok()
    }

    fn scan(prefix: &str, vendor: u32, device: u32) -> Option<(u32, u32)> {
        let entries = fs::read_dir("/dev/dri").ok()?;
        let mut matched = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if !name.starts_with(prefix) {
                continue;
            }
            let sys = Path::new("/sys/class/drm").join(name).join("device");
            let Some(v) = read_hex(&sys.join("vendor")) else {
                continue;
            };
            let Some(d) = read_hex(&sys.join("device")) else {
                continue;
            };
            if v == vendor && d == device {
                let meta = fs::metadata(entry.path()).ok()?;
                let rdev = meta.rdev();
                // Linux 上 major/minor 编码在 dev_t 里；用 libc 宏语义的等价位运算。
                let major = ((rdev >> 8) & 0xfff) as u32;
                let minor = ((rdev & 0xff) | ((rdev >> 12) & 0xfffff00)) as u32;
                matched.push((major, minor));
            }
        }
        if matched.len() == 1 {
            matched.pop()
        } else {
            None
        }
    }

    if vendor == 0 && device == 0 {
        return None;
    }
    scan("renderD", vendor, device).or_else(|| scan("card", vendor, device))
}

/// 把 wgpu 适配器信息映射为 rgpui 的设备身份（见 TODO S5）。
#[cfg(not(target_family = "wasm"))]
fn adapter_device_id(info: &wgpu::AdapterInfo) -> rgpui::GpuDeviceId {
    #[cfg(target_os = "linux")]
    {
        if let Some((major, minor)) = linux_drm_node_id(info.vendor, info.device) {
            return rgpui::GpuDeviceId::LinuxRenderNode { major, minor };
        }
    }
    // macOS / Web / 无 DRM 节点 / 无 PCI id：暂无稳定身份。
    let _ = info;
    rgpui::GpuDeviceId::Unknown
}

/// 枚举本机可用于 wgpu 的 GPU 适配器摘要（见 TODO S5）。
///
/// 用与渲染相同的后端/标志创建实例并枚举适配器；只读廉价字段（身份、厂商、
/// 软件标记），不创建设备。失败或无适配器时返回空列表，让调用方降级默认设备。
#[cfg(not(target_family = "wasm"))]
pub fn enumerate_gpus() -> Vec<rgpui::GpuDeviceInfo> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN | wgpu::Backends::GL,
        flags: instance_flags(),
        backend_options: wgpu::BackendOptions::default(),
        memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
        display: None,
    });
    enumerate_gpus_with_instance(&instance)
}

/// 用给定实例枚举 GPU（便于测试与复用）。
#[cfg(not(target_family = "wasm"))]
pub fn enumerate_gpus_with_instance(instance: &wgpu::Instance) -> Vec<rgpui::GpuDeviceInfo> {
    let adapters =
        rgpui::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN | wgpu::Backends::GL));
    adapters
        .into_iter()
        .map(|adapter| {
            let info = adapter.get_info();
            rgpui::GpuDeviceInfo {
                id: adapter_device_id(&info),
                is_software_emulated: info.device_type == wgpu::DeviceType::Cpu,
                vendor_id: info.vendor,
            }
        })
        .collect()
}

/// 计算选卡策略命中的适配器索引（纯逻辑，便于测试）。
#[cfg(not(target_family = "wasm"))]
fn preferred_gpu_index(
    selection: &rgpui::GpuSelection,
    infos: &[rgpui::GpuDeviceInfo],
) -> Option<usize> {
    if matches!(selection, rgpui::GpuSelection::Default) {
        return None;
    }
    if let Some(picked) = selection.select(infos) {
        if let Some(pos) = infos.iter().position(|gi| gi.id == picked) {
            return Some(pos);
        }
    }
    match selection {
        rgpui::GpuSelection::PreferHardware => infos.iter().position(|gi| !gi.is_software_emulated),
        rgpui::GpuSelection::PreferSoftware => infos.iter().position(|gi| gi.is_software_emulated),
        rgpui::GpuSelection::Predicate(p) => infos.iter().position(|gi| p(gi)),
        _ => None,
    }
}
/// 实例标志：允许软件驱动，同时绕开 Android 模拟器 Vulkan 驱动的调试命名崩溃。
#[cfg(not(target_family = "wasm"))]
fn instance_flags() -> wgpu::InstanceFlags {
    let base =
        wgpu::InstanceFlags::default() | wgpu::InstanceFlags::ALLOW_UNDERLYING_NONCOMPLIANT_ADAPTER;
    #[cfg(target_os = "android")]
    {
        // Android 模拟器的 vulkan.ranchu 在 vk_common_SetDebugUtilsObjectNameEXT
        // 里 SIGSEGV；丢弃 HAL label 即可绕开，不影响绘制结果，也保留其余校验。
        let mut flags = base;
        flags.insert(wgpu::InstanceFlags::DISCARD_HAL_LABELS);
        flags
    }
    #[cfg(not(target_os = "android"))]
    base
}

impl WgpuContext {
    #[cfg(not(target_family = "wasm"))]
    pub fn new(
        instance: wgpu::Instance,
        surface: &wgpu::Surface<'_>,
        compositor_gpu: Option<CompositorGpuHint>,
    ) -> anyhow::Result<Self> {
        Self::new_with_selection(
            instance,
            surface,
            compositor_gpu,
            &rgpui::GpuSelection::Default,
        )
    }

    /// 与 [`Self::new`] 相同，但按建窗前选卡策略选择适配器（TODO S5）。
    #[cfg(not(target_family = "wasm"))]
    pub fn new_with_selection(
        instance: wgpu::Instance,
        surface: &wgpu::Surface<'_>,
        compositor_gpu: Option<CompositorGpuHint>,
        selection: &rgpui::GpuSelection,
    ) -> anyhow::Result<Self> {
        Self::new_with_options_and_selection(
            instance,
            Some(surface),
            compositor_gpu,
            false,
            selection,
        )
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn new_rejecting_software(
        instance: wgpu::Instance,
        surface: &wgpu::Surface<'_>,
        compositor_gpu: Option<CompositorGpuHint>,
    ) -> anyhow::Result<Self> {
        Self::new_with_options(instance, Some(surface), compositor_gpu, true)
    }

    /// 创建**没有 surface** 的离屏上下文，用于无头渲染与视觉测试。
    ///
    /// 窗口路径靠「实际配置一次 surface」来判定适配器兼容性，离屏没有显示器可问，
    /// 只能退到「能建出设备即可」；因此软件渲染（lavapipe/llvmpipe）在这里是保留的，
    /// 无头环境往往只有它。
    #[cfg(not(target_family = "wasm"))]
    pub fn new_headless() -> anyhow::Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN | wgpu::Backends::GL,
            // 与窗口路径同理：不开这个标志，Mesa 软件驱动会被直接过滤掉
            flags: instance_flags(),
            backend_options: wgpu::BackendOptions::default(),
            memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
            display: None,
        });
        Self::new_with_options(instance, None, None, false)
    }

    #[cfg(not(target_family = "wasm"))]
    fn new_with_options(
        instance: wgpu::Instance,
        surface: Option<&wgpu::Surface<'_>>,
        compositor_gpu: Option<CompositorGpuHint>,
        reject_software: bool,
    ) -> anyhow::Result<Self> {
        Self::new_with_options_and_selection(
            instance,
            surface,
            compositor_gpu,
            reject_software,
            &rgpui::GpuSelection::Default,
        )
    }

    #[cfg(not(target_family = "wasm"))]
    fn new_with_options_and_selection(
        instance: wgpu::Instance,
        surface: Option<&wgpu::Surface<'_>>,
        compositor_gpu: Option<CompositorGpuHint>,
        reject_software: bool,
        selection: &rgpui::GpuSelection,
    ) -> anyhow::Result<Self> {
        let device_id_filter = match std::env::var("ZED_DEVICE_ID") {
            Ok(val) => parse_pci_id(&val)
                .context("Failed to parse device ID from `ZED_DEVICE_ID` environment variable")
                .log_err(),
            Err(std::env::VarError::NotPresent) => None,
            err => {
                err.context("读取 `ZED_DEVICE_ID` 环境变量失败").log_err();
                None
            }
        };

        // 通过实际测试表面配置来选择适配器。
        // 这是在混合 GPU 系统上确定兼容性的唯一可靠方法。
        //
        // 串行化 request_adapter/request_device：无独显/软件适配器环境下并发初始化
        // 会互相竞争导致挂起。锁在拿到设备后立刻释放，不覆盖后续渲染器装配。
        let _gpu_init_guard = gpu_init_guard();
        let (adapter, device, queue, dual_source_blending, color_texture_format) =
            rgpui::block_on(Self::select_adapter_and_device(
                &instance,
                device_id_filter,
                surface,
                compositor_gpu.as_ref(),
                reject_software,
                selection,
            ))?;
        drop(_gpu_init_guard);
        let device_id = adapter_device_id(&adapter.get_info());

        let device_lost = Arc::new(AtomicBool::new(false));
        device.set_device_lost_callback({
            let device_lost = Arc::clone(&device_lost);
            move |reason, message| {
                log::error!("wgpu device lost: reason={reason:?}, message={message}");
                if reason != wgpu::DeviceLostReason::Destroyed {
                    device_lost.store(true, Ordering::Relaxed);
                }
            }
        });

        log::info!(
            "Selected GPU adapter: {:?} ({:?})",
            adapter.get_info().name,
            adapter.get_info().backend
        );
        // 同步注册到核心 GPU 信息表（Inspector“运行”卡片读取；重复调用保持首次值）。
        {
            let info = adapter.get_info();
            rgpui::set_gpu_info(info.name, format!("{:?}", info.backend));
        }

        let device = Arc::new(device);
        let queue = Arc::new(queue);

        // 注册到共享上下文，供 rgpui-3d 等第三方渲染器复用
        // 离屏上下文不注册：它随时可能随测试窗口一起销毁，不该被后续真实窗口捡走
        #[cfg(not(target_family = "wasm"))]
        if surface.is_some() {
            crate::shared_context::register(instance.clone(), device.clone(), queue.clone());
        }

        Ok(Self {
            instance,
            adapter,
            device,
            queue,
            dual_source_blending,
            color_texture_format,
            device_lost,
            device_id,
        })
    }

    #[cfg(target_family = "wasm")]
    /// 为 Web/WASM 平台创建 wgpu 上下文
    pub async fn new_web() -> anyhow::Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::BROWSER_WEBGPU | wgpu::Backends::GL,
            flags: wgpu::InstanceFlags::default(),
            backend_options: wgpu::BackendOptions::default(),
            memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
            display: None,
        });

        let adapter = match instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: None,
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
        {
            Ok(adapter) => adapter,
            Err(_) => {
                log::warn!("未找到高性能 GPU 适配器，尝试使用回退适配器（软件渲染）");
                instance
                    .request_adapter(&wgpu::RequestAdapterOptions {
                        power_preference: wgpu::PowerPreference::LowPower,
                        compatible_surface: None,
                        force_fallback_adapter: true,
                        apply_limit_buckets: false,
                    })
                    .await
                    .map_err(|e| anyhow::anyhow!("Failed to request GPU adapter: {e}"))?
            }
        };

        log::info!(
            "Selected GPU adapter: {:?} ({:?})",
            adapter.get_info().name,
            adapter.get_info().backend
        );
        // 同上：注册到核心 GPU 信息表（WASM 平台同样上报）。
        {
            let info = adapter.get_info();
            rgpui::set_gpu_info(info.name, format!("{:?}", info.backend));
        }

        let device_lost = Arc::new(AtomicBool::new(false));
        let (device, queue, dual_source_blending, color_texture_format) =
            Self::create_device(&adapter).await?;

        let device = Arc::new(device);
        let queue = Arc::new(queue);

        // WASM 平台不注册共享上下文（wgpu WebGPU 后端不满足 Send+Sync）

        Ok(Self {
            instance,
            adapter,
            device,
            queue,
            dual_source_blending,
            color_texture_format,
            device_lost,
            device_id: rgpui::GpuDeviceId::Unknown,
        })
    }

    /// 创建 wgpu 设备和队列
    async fn create_device(
        adapter: &wgpu::Adapter,
    ) -> anyhow::Result<(wgpu::Device, wgpu::Queue, bool, TextureFormat)> {
        let dual_source_blending = adapter
            .features()
            .contains(wgpu::Features::DUAL_SOURCE_BLENDING);

        let mut required_features = wgpu::Features::empty();
        if dual_source_blending {
            required_features |= wgpu::Features::DUAL_SOURCE_BLENDING;
        } else {
            log::warn!(
                "Dual-source blending not available on this GPU. \
                Subpixel text antialiasing will be disabled."
            );
        }

        let color_atlas_texture_format = Self::select_color_texture_format(adapter)?;

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("gpui_device"),
                required_features,
                required_limits: wgpu::Limits::downlevel_defaults()
                    .using_resolution(adapter.limits())
                    .using_alignment(adapter.limits()),
                default_queue: wgpu::QueueDescriptor::default(),
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                trace: wgpu::Trace::Off,
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
            })
            .await
            .map_err(|e| anyhow::anyhow!("Failed to create wgpu device: {e}"))?;

        Ok((
            device,
            queue,
            dual_source_blending,
            color_atlas_texture_format,
        ))
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn instance(display: Box<dyn wgpu::wgt::WgpuHasDisplayHandle>) -> wgpu::Instance {
        wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN | wgpu::Backends::GL,
            // 允许暴露未通过 Vulkan 一致性测试的驱动（如 Mesa lavapipe/llvmpipe 软件渲染），
            // 否则在无独立显卡的虚拟机上会枚举不到任何适配器
            flags: instance_flags(),
            backend_options: wgpu::BackendOptions::default(),
            memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
            display: Some(display),
        })
    }

    /// 检查适配器是否与表面兼容
    pub fn check_compatible_with_surface(&self, surface: &wgpu::Surface<'_>) -> anyhow::Result<()> {
        let caps = surface.get_capabilities(&self.adapter);
        if caps.formats.is_empty() {
            let info = self.adapter.get_info();
            anyhow::bail!(
                "Adapter {:?} (backend={:?}, device={:#06x}) is not compatible with the \
                 display surface for this window.",
                info.name,
                info.backend,
                info.device,
            );
        }
        Ok(())
    }

    /// 选择适配器并创建设备。
    ///
    /// 有 surface 时「实际配置一次」是判定兼容性的唯一可靠办法——适配器可能通过
    /// `get_capabilities()` 报告兼容，但真正 configure 时失败（例如 NVIDIA 报告支持
    /// Vulkan Wayland，而合成器跑在 Intel GPU 上）。没有 surface 时只能退到
    /// 「能建出设备即可」。
    #[cfg(not(target_family = "wasm"))]
    async fn select_adapter_and_device(
        instance: &wgpu::Instance,
        device_id_filter: Option<u32>,
        surface: Option<&wgpu::Surface<'_>>,
        compositor_gpu: Option<&CompositorGpuHint>,
        reject_software: bool,
        selection: &rgpui::GpuSelection,
    ) -> anyhow::Result<(
        wgpu::Adapter,
        wgpu::Device,
        wgpu::Queue,
        bool,
        TextureFormat,
    )> {
        let mut adapters: Vec<_> = instance.enumerate_adapters(wgpu::Backends::all()).await;

        if adapters.is_empty() {
            anyhow::bail!("No GPU adapters found");
        }

        if let Some(device_id) = device_id_filter {
            log::info!("ZED_DEVICE_ID filter: {:#06x}", device_id);
        }

        // 将适配器按单一优先级排序。层级（从高到低）：
        //
        // 1. ZED_DEVICE_ID 匹配 — 用户显式覆盖
        // 2. 合成器 GPU 匹配 — 显示服务器正在渲染的 GPU
        // 3. 设备类型（Discrete > Integrated > Other > Virtual > Cpu）。
        //    "Other" 排在 "Virtual" 之上，因为 OpenGL 似乎被归类为 "Other"。
        // 4. 后端 — 优先选择 Vulkan/Metal/Dx12 而非 GL 等。
        adapters.sort_by_key(|adapter| {
            let info = adapter.get_info();

            // OpenGL 等后端对所有适配器报告 device=0，
            // 因此基于设备的匹配仅在非零时有意义。
            let device_known = info.device != 0;

            let user_override: u8 = match device_id_filter {
                Some(id) if device_known && info.device == id => 0,
                _ => 1,
            };

            let compositor_match: u8 = match compositor_gpu {
                Some(hint)
                    if device_known
                        && info.vendor == hint.vendor_id
                        && info.device == hint.device_id =>
                {
                    0
                }
                _ => 1,
            };

            let type_priority: u8 = if info.device_type == wgpu::DeviceType::Cpu {
                4
            } else {
                match info.device_type {
                    wgpu::DeviceType::DiscreteGpu => 0,
                    wgpu::DeviceType::IntegratedGpu => 1,
                    wgpu::DeviceType::Other => 2,
                    wgpu::DeviceType::VirtualGpu => 3,
                    wgpu::DeviceType::Cpu => 4,
                }
            };

            let backend_priority: u8 = match info.backend {
                wgpu::Backend::Vulkan | wgpu::Backend::Metal | wgpu::Backend::Dx12 => 0,
                _ => 1,
            };

            (
                user_override,
                compositor_match,
                type_priority,
                backend_priority,
            )
        });

        // TODO S5：建窗前选卡策略。先按稳定身份精确匹配；身份未知（Linux 无 DRM 节点等）
        // 时退回按软件/硬件标记或谓词匹配，避免 Unknown 把 PreferHardware/PreferSoftware 吞掉。
        // 必须在默认排序之后应用，否则排序会把 Cpu/软件适配器压回末尾，导致 PreferSoftware 失效。
        // 当 ZED_DEVICE_ID 已显式命中首位时，不覆盖该调试覆盖。
        if !matches!(selection, rgpui::GpuSelection::Default) {
            let zed_override_active = device_id_filter.is_some_and(|id| {
                adapters.first().is_some_and(|a| {
                    let info = a.get_info();
                    info.device != 0 && info.device == id
                })
            });
            if !zed_override_active {
                let mut scored: Vec<_> = adapters
                    .into_iter()
                    .map(|adapter| {
                        let info = adapter.get_info();
                        let gi = rgpui::GpuDeviceInfo {
                            id: adapter_device_id(&info),
                            is_software_emulated: info.device_type == wgpu::DeviceType::Cpu,
                            vendor_id: info.vendor,
                        };
                        (adapter, gi)
                    })
                    .collect();
                let infos: Vec<_> = scored.iter().map(|(_, gi)| *gi).collect();
                if let Some(pos) = preferred_gpu_index(selection, &infos) {
                    let item = scored.remove(pos);
                    scored.insert(0, item);
                }
                adapters = scored.into_iter().map(|(a, _)| a).collect();
            }
        }

        // 记录所有可用的适配器（按排序顺序）
        log::info!("Found {} GPU adapter(s):", adapters.len());
        for adapter in &adapters {
            let info = adapter.get_info();
            log::info!(
                "  - {} (vendor={:#06x}, device={:#06x}, backend={:?}, type={:?})",
                info.name,
                info.vendor,
                info.device,
                info.backend,
                info.device_type,
            );
        }

        // 测试每个适配器，创建设备并配置表面
        for adapter in adapters {
            let info = adapter.get_info();

            if reject_software && info.device_type == wgpu::DeviceType::Cpu {
                log::info!(
                    "Skipping software renderer: {} ({:?})",
                    info.name,
                    info.backend
                );
                continue;
            }

            log::info!("Testing adapter: {} ({:?})...", info.name, info.backend);

            let attempt = match surface {
                Some(surface) => Self::try_adapter_with_surface(&adapter, surface).await,
                None => Self::try_adapter_offscreen(&adapter).await,
            };
            match attempt {
                Ok((device, queue, dual_source_blending, color_atlas_texture_format)) => {
                    log::info!(
                        "Selected GPU (passed configuration test): {} ({:?})",
                        info.name,
                        info.backend
                    );
                    return Ok((
                        adapter,
                        device,
                        queue,
                        dual_source_blending,
                        color_atlas_texture_format,
                    ));
                }
                Err(e) => {
                    log::info!(
                        "  Adapter {} ({:?}) failed: {}, trying next...",
                        info.name,
                        info.backend,
                        e
                    );
                }
            }
        }

        anyhow::bail!(
            "No GPU adapter found that can {}",
            if surface.is_some() {
                "configure the display surface"
            } else {
                "create an offscreen device"
            }
        )
    }

    /// 离屏（无表面）适配器的兼容性测试：先建设备，再真的渲染一帧并回读像素。
    ///
    /// 只验证「能否建设备」是不够的：本机实测 Mesa 的 lavapipe（Vulkan 软件实现）在
    /// `PollType::Wait{timeout}` 下提交围栏不会推进，而 GL 后端的 llvmpipe 正常。
    /// 这里用一次真实的回读把不支持同步回读的驱动筛掉，避免截图路径永久卡住。
    #[cfg(not(target_family = "wasm"))]
    async fn try_adapter_offscreen(
        adapter: &wgpu::Adapter,
    ) -> anyhow::Result<(wgpu::Device, wgpu::Queue, bool, TextureFormat)> {
        let (device, queue, dual_source_blending, color_texture_format) =
            Self::create_device(adapter).await?;
        Self::probe_offscreen_readback(&device, &queue)
            .map_err(|error| anyhow::anyhow!("离屏回读探测失败: {error:#}"))?;
        Ok((device, queue, dual_source_blending, color_texture_format))
    }

    /// 渲染一次 16×16 的清空并回读，验证这台驱动真的会退休 `MAP_READ` 提交。
    ///
    /// 等待只用 `PollType::Poll` 自旋：`Wait{timeout}` 在本机 lavapipe 上立即返回
    /// `Timeout` 且不推进围栏。
    #[cfg(not(target_family = "wasm"))]
    fn probe_offscreen_readback(device: &wgpu::Device, queue: &wgpu::Queue) -> anyhow::Result<()> {
        const SIZE: u32 = 16;
        let bytes_per_row: u32 = (SIZE * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let extent = wgpu::Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("readback_probe_target"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("readback_probe_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                ..Default::default()
            });
        }
        drop(view);
        queue.submit(std::iter::once(encoder.finish()));

        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback_probe_buffer"),
            size: u64::from(bytes_per_row) * SIZE as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfoBase {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: Some(SIZE),
                },
            },
            extent,
        );
        queue.submit(std::iter::once(encoder.finish()));

        let (sender, receiver) = std::sync::mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = sender.send(result);
            });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            match receiver.try_recv() {
                Ok(result) => {
                    result.map_err(|error| anyhow::anyhow!("映射探测缓冲失败: {error:?}"))?;
                    break;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    anyhow::bail!("回读回调没有触发");
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    if std::time::Instant::now() >= deadline {
                        anyhow::bail!("等待回读超时，这台驱动不支持同步回读");
                    }
                    device.poll(wgpu::PollType::Poll)?;
                }
            }
        }
        readback.unmap();
        Ok(())
    }

    /// 尝试使用适配器与表面，创建设备并测试配置。
    /// 成功时返回设备和队列，以便复用。
    #[cfg(not(target_family = "wasm"))]
    async fn try_adapter_with_surface(
        adapter: &wgpu::Adapter,
        surface: &wgpu::Surface<'_>,
    ) -> anyhow::Result<(wgpu::Device, wgpu::Queue, bool, TextureFormat)> {
        let caps = surface.get_capabilities(adapter);
        if caps.formats.is_empty() {
            anyhow::bail!("no compatible surface formats");
        }
        if caps.alpha_modes.is_empty() {
            anyhow::bail!("no compatible alpha modes");
        }

        let (device, queue, dual_source_blending, color_atlas_texture_format) =
            Self::create_device(adapter).await?;
        let error_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);

        let test_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: caps.formats[0],
            width: 64,
            height: 64,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };

        surface.configure(&device, &test_config);

        let error = error_scope.pop().await;
        if let Some(e) = error {
            anyhow::bail!("surface configuration failed: {e}");
        }

        Ok((
            device,
            queue,
            dual_source_blending,
            color_atlas_texture_format,
        ))
    }

    /// 选择适合的彩色纹理格式
    fn select_color_texture_format(adapter: &wgpu::Adapter) -> anyhow::Result<wgpu::TextureFormat> {
        let required_usages = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        let bgra_features = adapter.get_texture_format_features(wgpu::TextureFormat::Bgra8Unorm);
        if bgra_features.allowed_usages.contains(required_usages) {
            return Ok(wgpu::TextureFormat::Bgra8Unorm);
        }

        let rgba_features = adapter.get_texture_format_features(wgpu::TextureFormat::Rgba8Unorm);
        if rgba_features.allowed_usages.contains(required_usages) {
            let info = adapter.get_info();
            log::warn!(
                "Adapter {} ({:?}) does not support Bgra8Unorm atlas textures with usages {:?}; \
                 falling back to Rgba8Unorm atlas textures.",
                info.name,
                info.backend,
                required_usages,
            );
            return Ok(wgpu::TextureFormat::Rgba8Unorm);
        }

        let info = adapter.get_info();
        Err(anyhow::anyhow!(
            "Adapter {} ({:?}, device={:#06x}) does not support a usable color atlas texture \
             format with usages {:?}. Bgra8Unorm allowed usages: {:?}; \
             Rgba8Unorm allowed usages: {:?}.",
            info.name,
            info.backend,
            info.device,
            required_usages,
            bgra_features.allowed_usages,
            rgba_features.allowed_usages,
        ))
    }
    /// 检查是否支持双源混合
    pub fn supports_dual_source_blending(&self) -> bool {
        self.dual_source_blending
    }

    /// 获取彩色纹理格式
    pub fn color_texture_format(&self) -> wgpu::TextureFormat {
        self.color_texture_format
    }

    /// 适配器的稳定身份（TODO S5）。无稳定身份时为 `Unknown`。
    pub fn device_id(&self) -> rgpui::GpuDeviceId {
        self.device_id
    }

    /// 返回 GPU 设备是否丢失（例如由于驱动崩溃、挂起/恢复）。
    /// 当返回 true 时，需要重新创建上下文。
    pub fn device_lost(&self) -> bool {
        self.device_lost.load(Ordering::Relaxed)
    }

    /// 返回 device_lost 标志的克隆，用于与渲染器共享
    pub(crate) fn device_lost_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.device_lost)
    }
}

#[cfg(not(target_family = "wasm"))]
/// 解析 PCI 设备 ID 字符串为 u32
fn parse_pci_id(id: &str) -> anyhow::Result<u32> {
    let mut id = id.trim();

    if id.starts_with("0x") || id.starts_with("0X") {
        id = &id[2..];
    }
    let is_hex_string = id.chars().all(|c| c.is_ascii_hexdigit());
    let is_4_chars = id.len() == 4;
    anyhow::ensure!(
        is_4_chars && is_hex_string,
        "Expected a 4 digit PCI ID in hexadecimal format"
    );

    u32::from_str_radix(id, 16).context("parsing PCI ID as hex")
}

#[cfg(test)]
mod tests {
    use super::parse_pci_id;

    #[test]
    fn test_parse_device_id() {
        assert!(parse_pci_id("0xABCD").is_ok());
        assert!(parse_pci_id("ABCD").is_ok());
        assert!(parse_pci_id("abcd").is_ok());
        assert!(parse_pci_id("1234").is_ok());
        assert!(parse_pci_id("123").is_err());
        assert_eq!(
            parse_pci_id(&format!("{:x}", 0x1234)).unwrap(),
            parse_pci_id(&format!("{:X}", 0x1234)).unwrap(),
        );

        assert_eq!(
            parse_pci_id(&format!("{:#x}", 0x1234)).unwrap(),
            parse_pci_id(&format!("{:#X}", 0x1234)).unwrap(),
        );
    }

    /// 枚举不 panic；无 GPU/无 DRM 节点时返回空列表或 Unknown 身份都可接受。
    #[test]
    fn enumerate_gpus_does_not_panic() {
        let gpus = super::enumerate_gpus();
        for gpu in &gpus {
            // 软件适配器标记与身份可同时存在；Unknown 身份也合法（降级路径）。
            let _ = (gpu.is_software_emulated, gpu.id.is_known(), gpu.vendor_id);
        }
    }

    /// 选卡策略：Unknown 身份时 PreferHardware/PreferSoftware 仍能命中软件/硬件标记。
    #[test]
    fn preferred_gpu_index_falls_back_when_identity_unknown() {
        let infos = [
            rgpui::GpuDeviceInfo {
                id: rgpui::GpuDeviceId::Unknown,
                is_software_emulated: true,
                vendor_id: 0x1,
            },
            rgpui::GpuDeviceInfo {
                id: rgpui::GpuDeviceId::Unknown,
                is_software_emulated: false,
                vendor_id: 0x2,
            },
        ];
        assert_eq!(
            super::preferred_gpu_index(&rgpui::GpuSelection::PreferHardware, &infos),
            Some(1)
        );
        assert_eq!(
            super::preferred_gpu_index(&rgpui::GpuSelection::PreferSoftware, &infos),
            Some(0)
        );
        let by_vendor =
            rgpui::GpuSelection::Predicate(std::sync::Arc::new(|info: &rgpui::GpuDeviceInfo| {
                info.vendor_id == 0x1
            }));
        assert_eq!(super::preferred_gpu_index(&by_vendor, &infos), Some(0));
    }

    /// Linux DRM 节点身份解析：零 vendor/device 不误匹配；真实 DRM 节点可解析到稳定身份。
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_drm_node_id_zero_is_unknown_and_real_card_resolves() {
        use std::fs;
        use std::os::unix::fs::MetadataExt;
        use std::path::Path;

        assert!(super::linux_drm_node_id(0, 0).is_none());

        fn read_hex(path: &Path) -> Option<u32> {
            let text = fs::read_to_string(path).ok()?;
            u32::from_str_radix(text.trim().trim_start_matches("0x"), 16).ok()
        }
        fn rdev_to_major_minor(rdev: u64) -> (u32, u32) {
            let major = ((rdev >> 8) & 0xfff) as u32;
            let minor = ((rdev & 0xff) | ((rdev >> 12) & 0xfffff00)) as u32;
            (major, minor)
        }

        // 找一个本机真实存在的 DRM 节点（优先 renderD，其次 card），用它的 PCI 身份做正向断言。
        // 这样既覆盖 Hyper-V 只有 card 的 VM，也覆盖真实机器（多 GPU / 有 renderD）。
        let mut checked = false;
        for prefix in ["renderD", "card"] {
            let Ok(entries) = fs::read_dir("/dev/dri") else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                if !name.starts_with(prefix) {
                    continue;
                }
                let sys = Path::new("/sys/class/drm").join(name).join("device");
                let Some(vendor) = read_hex(&sys.join("vendor")) else {
                    continue;
                };
                let Some(device) = read_hex(&sys.join("device")) else {
                    continue;
                };
                let Some(got) = super::linux_drm_node_id(vendor, device) else {
                    // 同 vendor/device 有多个同类节点时函数返回 None（歧义），属于约定行为。
                    checked = true;
                    continue;
                };
                // 函数优先 renderD：若本机存在同 PCI 身份的 renderD，结果必须是那个 renderD；
                // 否则应落在同 PCI 身份的 card 节点上。
                assert!(got.0 > 0, "解析出的 DRM major 应为正数: {:?}", got);
                let mut render_matches = Vec::new();
                let mut card_matches = Vec::new();
                if let Ok(scan) = fs::read_dir("/dev/dri") {
                    for e in scan.flatten() {
                        let Some(n) = e.file_name().to_str().map(str::to_owned) else {
                            continue;
                        };
                        let is_render = n.starts_with("renderD");
                        let is_card = n.starts_with("card");
                        if !is_render && !is_card {
                            continue;
                        }
                        let s = Path::new("/sys/class/drm").join(&n).join("device");
                        if read_hex(&s.join("vendor")) == Some(vendor)
                            && read_hex(&s.join("device")) == Some(device)
                        {
                            if let Ok(m) = fs::metadata(e.path()) {
                                let id = rdev_to_major_minor(m.rdev());
                                if is_render {
                                    render_matches.push(id);
                                } else {
                                    card_matches.push(id);
                                }
                            }
                        }
                    }
                }
                if render_matches.len() == 1 {
                    assert_eq!(
                        got, render_matches[0],
                        "存在唯一 renderD 时应优先返回 renderD"
                    );
                } else if render_matches.is_empty() && card_matches.len() == 1 {
                    assert_eq!(got, card_matches[0], "无 renderD 时应回退到唯一 card 节点");
                }
                checked = true;
            }
        }
        // 环境里至少应有一个 sysfs 身份可读的 DRM 节点才要求正向断言。
        // CI 容器 / VM 常见 /dev/dri 有节点但 /sys/class/drm/*/device/{vendor,device}
        // 不可读（sysfs 未挂载或权限受限），此时无任何节点可解析，按项目「可观测跳过」
        // 约定打印 SKIP，而不是把环境差异判成测试失败。
        if !checked {
            let has_drm = fs::read_dir("/dev/dri").ok().into_iter().any(|it| {
                it.flatten().any(|e| {
                    e.file_name()
                        .to_str()
                        .is_some_and(|n| n.starts_with("card") || n.starts_with("renderD"))
                })
            });
            if has_drm {
                eprintln!(
                    "[gpu-test] SKIP linux_drm_node_id_zero_is_unknown_and_real_card_resolves: \
                     存在 DRM 节点但 sysfs 身份均不可读（容器/VM 常见），跳过正向解析断言"
                );
            }
        }
    }

    /// 离屏渲染器烟测：能建出则画一帧并回读；建不出（无 Vulkan/GL/lavapipe 回读）则可观测跳过。
    #[cfg(feature = "test-support")]
    #[test]
    fn headless_render_smoke_or_observable_skip() {
        use crate::gpu_test_support::headless_renderer_or_skip;
        let Some(mut renderer) = headless_renderer_or_skip(
            "wgpu_context::headless_render_smoke_or_observable_skip",
            16,
            16,
        ) else {
            return;
        };
        assert_eq!(renderer.skipped_dmabuf_surface_batches(), 0);
        let scene = rgpui::Scene::default();
        let size = rgpui::Size {
            width: rgpui::DevicePixels(16),
            height: rgpui::DevicePixels(16),
        };
        let (w, h, pixels) = renderer
            .render_to_pixels(&scene, size)
            .expect("离屏渲染回读失败");
        assert_eq!((w, h), (16, 16));
        assert_eq!(pixels.len(), 16 * 16 * 4);
        assert_eq!(renderer.skipped_dmabuf_surface_batches(), 0);
    }
}
