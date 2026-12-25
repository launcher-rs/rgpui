use anyhow::{Context, Result};
use itertools::Itertools;
use rgpui::util::ResultExt;
use rgpui::{GpuDeviceId, GpuDeviceInfo, GpuSelection};
use windows::Win32::{
    Foundation::HMODULE,
    Graphics::{
        Direct3D::{
            D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_1,
            D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
        },
        Direct3D11::{
            D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_DEBUG,
            D3D11_FEATURE_D3D10_X_HARDWARE_OPTIONS, D3D11_FEATURE_DATA_D3D10_X_HARDWARE_OPTIONS,
            D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
        },
        Dxgi::{
            CreateDXGIFactory2, DXGI_CREATE_FACTORY_DEBUG, DXGI_CREATE_FACTORY_FLAGS,
            IDXGIAdapter1, IDXGIFactory6,
        },
    },
};
use windows::core::Interface;

/// 尝试从设备丢失状态中恢复，最多重试 5 次
///
/// # 参数
/// * `f` - 需要执行的闭包，返回 Result<T>
///
/// # 返回
/// 成功时返回 Ok(T)，失败时返回错误
pub(crate) fn try_to_recover_from_device_lost<T>(mut f: impl FnMut() -> Result<T>) -> Result<T> {
    (0..5)
        .map(|i| {
            if i > 0 {
                // 重试前添加短暂延迟
                std::thread::sleep(std::time::Duration::from_millis(100 + i * 10));
            }
            f()
        })
        .find_or_last(Result::is_ok)
        .unwrap()
        .context("DirectXRenderer failed to recover from lost device after multiple attempts")
}

/// DirectX 设备集合
///
/// 封装了 Direct3D 11 和 DXGI 所需的核心设备对象
#[derive(Clone)]
pub(crate) struct DirectXDevices {
    /// DXGI 适配器
    pub(crate) adapter: IDXGIAdapter1,
    /// DXGI 工厂
    pub(crate) dxgi_factory: IDXGIFactory6,
    /// D3D11 设备
    pub(crate) device: ID3D11Device,
    /// D3D11 设备上下文
    pub(crate) device_context: ID3D11DeviceContext,
    /// 建平台时的选卡策略；设备丢失恢复时复用，避免应用选的卡被重置为默认。
    selection: GpuSelection,
}

impl DirectXDevices {
    /// 创建新的 DirectX 设备实例，使用平台默认适配器。
    ///
    /// 供测试使用；建平台时的选卡走 [`Self::new_with_selection`]。
    #[cfg(test)]
    pub(crate) fn new() -> Result<Self> {
        Self::new_with_selection(&GpuSelection::Default)
    }

    /// 设备丢失后按原选卡策略重建，避免应用选的卡被重置成默认设备。
    ///
    /// 设备丢失只影响 D3D11 device，选卡策略本身与设备无关，重跑一次
    /// （谓词是只读廉价字段的纯函数）即可拿到同一张卡。
    pub(crate) fn recreate(&self) -> Result<Self> {
        Self::new_with_selection(&self.selection)
    }

    /// 按建窗前选卡策略创建 DirectX 设备实例（见 TODO S5）。
    ///
    /// 谓词只用廉价字段（身份 + 软件标记）筛出目标；重的能力查询（建设备、
    /// feature level）由 `get_adapter` 后置到选中的候选上执行。筛不出候选时
    /// 走平台默认设备，应用照常启动。
    pub(crate) fn new_with_selection(selection: &GpuSelection) -> Result<Self> {
        let debug_layer_available = check_debug_layer_available();
        let dxgi_factory =
            get_dxgi_factory(debug_layer_available).context("Creating DXGI factory")?;
        let target = selection.select(&enumerate_gpus());
        let (adapter, device, device_context, feature_level) =
            get_adapter(&dxgi_factory, debug_layer_available, target)
                .context("Getting DXGI adapter")?;
        match feature_level {
            D3D_FEATURE_LEVEL_11_1 => {
                log::info!("创建了 Direct3D 11.1 特性级别的设备。")
            }
            D3D_FEATURE_LEVEL_11_0 => {
                log::info!("创建了 Direct3D 11.0 特性级别的设备。")
            }
            D3D_FEATURE_LEVEL_10_1 => {
                log::info!("创建了 Direct3D 10.1 特性级别的设备。")
            }
            _ => unreachable!(),
        }

        Ok(Self {
            adapter,
            dxgi_factory,
            device,
            device_context,
            selection: selection.clone(),
        })
    }
}

/// 枚举本机可渲染的 DXGI 适配器摘要（见 TODO S5）。
///
/// 身份取 `DXGI_ADAPTER_DESC1::AdapterLuid`——系统级稳定标识，不依赖设备名字；
/// 软件标记取 `DXGI_ADAPTER_FLAG_SOFTWARE`。工厂都建不起来时返回空列表，
/// 让调用方按「无候选」走默认设备，而不是把环境问题变成错误。
pub fn enumerate_gpus() -> Vec<GpuDeviceInfo> {
    let Ok(factory) = get_dxgi_factory(check_debug_layer_available()) else {
        return Vec::new();
    };
    let mut result = Vec::new();
    let mut index = 0u32;
    loop {
        // SAFETY: factory 是本函数刚成功创建的 IDXGIFactory；index 从 0 起单调递增，
        // EnumAdapters 对越界索引返回 DXGI_ERROR_NOT_FOUND 而非越界访问，返回的
        // IDXGIAdapter 指针由 Result 拥有，生命周期受 factory 约束。
        // 越过末尾即以 DXGI_ERROR_NOT_FOUND 收尾。
        let Ok(adapter) = (unsafe { factory.EnumAdapters(index) }) else {
            break;
        };
        let Ok(adapter) = adapter.cast::<windows::Win32::Graphics::Dxgi::IDXGIAdapter1>() else {
            index += 1;
            continue;
        };
        // SAFETY: adapter 是上方 EnumAdapters 成功返回的合法 IDXGIAdapter1，
        // 已 cast 成功；GetDesc1 只读取该适配器自身的描述符，输出由调用方持有。
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            index += 1;
            continue;
        };
        let luid = desc.AdapterLuid;
        result.push(GpuDeviceInfo {
            id: GpuDeviceId::WindowsLuid {
                low: luid.LowPart,
                high: luid.HighPart,
            },
            is_software_emulated: (desc.Flags
                & windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32)
                != 0,
            vendor_id: desc.VendorId,
        });
        index += 1;
    }
    result
}

/// 检查调试层是否可用（仅在 debug 模式下）
///
/// 注意：D3D11 调试层会在每次 API 调用时插入额外验证栈帧，
/// debug 模式下 async wgpu 初始化 + 调试层栈帧容易超过 1MB 默认栈限制，
/// 导致 STATUS_ACCESS_VIOLATION。因此即使调试层可用也默认禁用。
#[inline]
fn check_debug_layer_available() -> bool {
    #[cfg(debug_assertions)]
    {
        if std::env::var("RGPU_D3D11_DEBUG").is_ok() {
            use windows::Win32::Graphics::Dxgi::{DXGIGetDebugInterface1, IDXGIInfoQueue};
            unsafe { DXGIGetDebugInterface1::<IDXGIInfoQueue>(0) }
                .log_err()
                .is_some()
        } else {
            false
        }
    }
    #[cfg(not(debug_assertions))]
    {
        false
    }
}

/// 获取 DXGI 工厂实例
///
/// # 参数
/// * `debug_layer_available` - 调试层是否可用
///
/// # 返回
/// 返回 DXGI 工厂实例，或错误
#[inline]
fn get_dxgi_factory(debug_layer_available: bool) -> Result<IDXGIFactory6> {
    let factory_flag = if debug_layer_available {
        DXGI_CREATE_FACTORY_DEBUG
    } else {
        #[cfg(debug_assertions)]
        log::warn!("获取 DXGI 调试接口失败。DirectX 调试功能将被禁用。");
        DXGI_CREATE_FACTORY_FLAGS::default()
    };
    unsafe { Ok(CreateDXGIFactory2(factory_flag)?) }
}

/// 枚举并获取合适的 DXGI 适配器
///
/// 遍历所有适配器，找到支持 Direct3D 11 的设备并创建它。
///
/// # 参数
/// * `dxgi_factory` - DXGI 工厂实例
/// * `debug_layer_available` - 调试层是否可用
/// * `target` - 建窗前谓词选出的目标身份；只在该身份对应的 adapter 上建设备，
///   选不中或建设备失败时降级为「遍历默认」。这是 S5「能力查询后置」的落点：
///   谓词阶段只读 LUID / 软件标记，到这里才做建设备与 feature level 查询。
///
/// # 返回
/// 返回元组：(适配器, 设备, 设备上下文, 特性级别)
#[inline]
fn get_adapter(
    dxgi_factory: &IDXGIFactory6,
    debug_layer_available: bool,
    target: Option<GpuDeviceId>,
) -> Result<(
    IDXGIAdapter1,
    ID3D11Device,
    ID3D11DeviceContext,
    D3D_FEATURE_LEVEL,
)> {
    // 目标身份只在 Windows LUID 上可精确匹配；其他平台身份（或 None）走默认。
    let target_luid = match target {
        Some(GpuDeviceId::WindowsLuid { low, high }) => Some((low, high)),
        _ => None,
    };

    if let Some((want_low, want_high)) = target_luid {
        for adapter_index in 0.. {
            let Ok(adapter) = (unsafe { dxgi_factory.EnumAdapters(adapter_index) }) else {
                break;
            };
            let Ok(adapter) = adapter.cast::<IDXGIAdapter1>() else {
                continue;
            };
            let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
                continue;
            };
            // 身份匹配只看 LUID，不看名字（同名 OEM 卡 / 改名都会让名字失准）。
            if desc.AdapterLuid.LowPart != want_low || desc.AdapterLuid.HighPart != want_high {
                continue;
            }
            if let Some(result) = try_create_device(&adapter, debug_layer_available) {
                log::info!(
                    "按 GpuDeviceId 选卡成功：LUID=({}, {})",
                    want_low,
                    want_high
                );
                return Ok(result);
            }
            // 目标卡存在但建设备失败——不在此处返回错误，落到下方默认遍历降级。
            log::warn!(
                "目标 GPU LUID=({}, {}) 建设备失败，降级到默认适配器",
                want_low,
                want_high
            );
            break;
        }
    }

    // 默认遍历：取第一个能建 D3D11 设备的适配器（原有行为）。
    for adapter_index in 0.. {
        let adapter: IDXGIAdapter1 = unsafe { dxgi_factory.EnumAdapters(adapter_index)?.cast()? };
        if let Some(desc) = (unsafe { adapter.GetDesc1() }).ok() {
            let gpu_name = String::from_utf16_lossy(&desc.Description)
                .trim_matches(char::from(0))
                .to_string();
            log::info!("Using GPU: {}", gpu_name);
        }
        if let Some(result) = try_create_device(&adapter, debug_layer_available) {
            return Ok(result);
        }
    }

    unreachable!()
}

/// 在单个适配器上尝试建设备；失败返回 None（该适配器不支持 D3D11）。
#[inline]
fn try_create_device(
    adapter: &IDXGIAdapter1,
    debug_layer_available: bool,
) -> Option<(
    IDXGIAdapter1,
    ID3D11Device,
    ID3D11DeviceContext,
    D3D_FEATURE_LEVEL,
)> {
    let mut context: Option<ID3D11DeviceContext> = None;
    let mut feature_level = D3D_FEATURE_LEVEL::default();
    let device = get_device(
        adapter,
        Some(&mut context),
        Some(&mut feature_level),
        debug_layer_available,
    )
    .log_err()?;
    Some((adapter.clone(), device, context.unwrap(), feature_level))
}

/// 在指定适配器上创建 D3D11 设备
///
/// # 参数
/// * `adapter` - DXGI 适配器
/// * `context` - 用于接收设备上下文的可选指针
/// * `feature_level` - 用于接收特性级别的可选指针
/// * `debug_layer_available` - 调试层是否可用
///
/// # 返回
/// 返回创建的 ID3D11Device 实例，或错误
#[inline]
fn get_device(
    adapter: &IDXGIAdapter1,
    context: Option<*mut Option<ID3D11DeviceContext>>,
    feature_level: Option<*mut D3D_FEATURE_LEVEL>,
    debug_layer_available: bool,
) -> Result<ID3D11Device> {
    let mut device: Option<ID3D11Device> = None;
    let device_flags = if debug_layer_available {
        D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_DEBUG
    } else {
        D3D11_CREATE_DEVICE_BGRA_SUPPORT
    };
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            device_flags,
            // Direct3D 特性级别 10.1 或更高需要 4x MSAA 支持
            Some(&[
                D3D_FEATURE_LEVEL_11_1,
                D3D_FEATURE_LEVEL_11_0,
                D3D_FEATURE_LEVEL_10_1,
            ]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            feature_level,
            context,
        )?;
    }
    let device = device.unwrap();
    let mut data = D3D11_FEATURE_DATA_D3D10_X_HARDWARE_OPTIONS::default();
    unsafe {
        device
            .CheckFeatureSupport(
                D3D11_FEATURE_D3D10_X_HARDWARE_OPTIONS,
                &mut data as *mut _ as _,
                std::mem::size_of::<D3D11_FEATURE_DATA_D3D10_X_HARDWARE_OPTIONS>() as u32,
            )
            .context("Checking GPU device feature support")?;
    }
    if data
        .ComputeShaders_Plus_RawAndStructuredBuffers_Via_Shader_4_x
        .as_bool()
    {
        Ok(device)
    } else {
        Err(anyhow::anyhow!(
            "GPU/驱动程序不支持所需的 StructuredBuffer 特性"
        ))
    }
}

/// 本模块全部测试都依赖 DXGI 枚举或 WARP 建设备，统一收进 `gpu-tests` feature。
#[cfg(all(test, feature = "gpu-tests"))]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;

    /// 物理 GPU 身份必须稳定：同一进程两次枚举应得到完全相同的 LUID 序列。
    /// 若身份用了名字 / 枚举顺序以外的易变量，这条就会失败（强反证）。
    #[test]
    fn enumerated_gpu_ids_are_stable_and_known() {
        let first = enumerate_gpus();
        if first.is_empty() {
            crate::gpu_test_support::report_skip(
                "enumerated_gpu_ids_are_stable_and_known",
                "DXGI factory 无法创建，没有可枚举的适配器",
            );
            return;
        }
        assert!(
            first.iter().all(|info| info.id.is_known()),
            "枚举到的适配器都必须有稳定 LUID，不能是 Unknown"
        );
        let second = enumerate_gpus();
        assert_eq!(
            first, second,
            "同一物理 GPU 集合两次枚举的身份与软件标记应完全一致"
        );
    }

    /// S5 降级路径：目标 LUID 不存在时，`get_adapter` 必须降级到默认遍历并
    /// 成功建出设备（不能让应用启动失败）。给一个不可能匹配的 LUID 验证。
    #[test]
    fn unknown_target_luid_falls_back_to_default_adapter() {
        let Ok(factory) = get_dxgi_factory(false) else {
            crate::gpu_test_support::report_skip(
                "unknown_target_luid_falls_back_to_default_adapter",
                "DXGI factory 无法创建",
            );
            return;
        };
        // 全 1 的 LUID 不会对应任何真实适配器。
        let impossible = GpuDeviceId::WindowsLuid {
            low: u32::MAX,
            high: i32::MAX,
        };
        let result = get_adapter(&factory, false, Some(impossible));
        assert!(result.is_ok(), "目标卡不存在时应降级到默认适配器成功建设备");
    }

    /// 软件适配器必须被标记出来：建窗前能力谓词靠它筛掉 WARP。
    /// WARP 在所有 Windows 上都存在，枚举里应至少有一条 software 标记。
    #[test]
    fn software_adapters_are_marked() {
        let gpus = enumerate_gpus();
        if gpus.is_empty() {
            crate::gpu_test_support::report_skip(
                "software_adapters_are_marked",
                "DXGI factory 无法创建，没有可枚举的适配器",
            );
            return;
        }
        assert!(
            gpus.iter().any(|info| info.is_software_emulated),
            "WARP 软件适配器应出现在枚举中并被标记为 software"
        );
    }

    /// 收集非软件（硬件）adapter。真机选卡与跨卡纹理测试共用。
    /// 建不出 DXGI 工厂时返回空列表，调用方据此走可观测 SKIP。
    fn hardware_adapters() -> Vec<IDXGIAdapter1> {
        let Ok(factory) = get_dxgi_factory(false) else {
            return Vec::new();
        };
        let mut result = Vec::new();
        for index in 0u32.. {
            // SAFETY: factory 为刚成功创建的 IDXGIFactory；index 递增，EnumAdapters
            // 越界返回 DXGI_ERROR_NOT_FOUND 而非越界访问，返回句柄受 factory 约束。
            let Ok(adapter) = (unsafe { factory.EnumAdapters(index) }) else {
                break;
            };
            let Ok(adapter) = adapter.cast::<IDXGIAdapter1>() else {
                continue;
            };
            // SAFETY: adapter 是枚举成功返回的合法 IDXGIAdapter1，GetDesc1 只读自身描述符。
            let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
                continue;
            };
            if (desc.Flags & windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32)
                != 0
            {
                continue;
            }
            result.push(adapter);
        }
        result
    }

    /// S5 真机选卡：按枚举到的硬件 adapter 建 D3D11 设备，再从设备的
    /// `IDXGIDevice::GetAdapter` 反查其 LUID，断言与建设备时指定的卡一致；
    /// 两块不同硬件卡必须得到两个不同身份。
    ///
    /// 这是「建窗前按 GpuDeviceId 选卡」的底层机制验证：若选卡能力只认名字或
    /// 建设备时忽略传入 adapter（退回默认卡），这条就会失败。
    #[test]
    fn hardware_gpu_selection_matches_enumerated_luid() {
        use windows::Win32::Graphics::Dxgi::IDXGIDevice;

        let adapters = hardware_adapters();
        if adapters.len() < 2 {
            crate::gpu_test_support::report_skip(
                "hardware_gpu_selection_matches_enumerated_luid",
                &format!("需要至少两块硬件 GPU 验证选卡，实际 {} 块", adapters.len()),
            );
            return;
        }

        let mut seen = std::collections::HashSet::new();
        for adapter in adapters.iter().take(2) {
            // SAFETY: adapter 为本函数枚举到的合法 IDXGIAdapter1。
            let enum_luid = (unsafe { adapter.GetDesc1() })
                .map(|d| (d.AdapterLuid.LowPart, d.AdapterLuid.HighPart))
                .expect("硬件 adapter 应能读取描述符");

            let mut context: Option<ID3D11DeviceContext> = None;
            let device = get_device(adapter, Some(&mut context), None, false)
                .expect("硬件 adapter 应能创建 D3D11 设备");

            // SAFETY: device 为刚创建的合法设备，cast 到 IDXGIDevice 后 GetAdapter
            // 返回该设备实际绑定的 adapter；句柄生命周期受 device 约束。
            let dxgi_device: IDXGIDevice = device.cast().expect("设备应能转 IDXGIDevice");
            let actual = unsafe { dxgi_device.GetAdapter() }
                .and_then(|a| a.cast::<IDXGIAdapter1>())
                .and_then(|a| unsafe { a.GetDesc1() })
                .map(|d| (d.AdapterLuid.LowPart, d.AdapterLuid.HighPart))
                .expect("应能反查设备实际使用的 adapter LUID");

            assert_eq!(
                actual, enum_luid,
                "设备实际使用的卡应与建设备时指定的硬件 adapter 一致"
            );
            seen.insert(actual);
        }
        assert_eq!(seen.len(), 2, "两块不同硬件卡应得到两个不同的 LUID 身份");
    }

    /// 在指定设备上建一张 4x4 的全红 BGRA8 共享纹理，返回纹理与 legacy 共享句柄。
    fn write_red_shared_texture(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
    ) -> (ID3D11Texture2D, windows::Win32::Foundation::HANDLE) {
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_WRITE, D3D11_MAP_WRITE,
            D3D11_MAPPED_SUBRESOURCE, D3D11_RESOURCE_MISC_SHARED, D3D11_TEXTURE2D_DESC,
            D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
        };
        use windows::Win32::Graphics::Dxgi::{
            Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
            IDXGIResource,
        };

        let desc = D3D11_TEXTURE2D_DESC {
            Width: 4,
            Height: 4,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: D3D11_RESOURCE_MISC_SHARED.0 as u32,
        };
        let mut shared = None;
        // SAFETY: desc 描述合法的 4x4 BGRA8 纹理；device 有效。
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut shared)) }
            .expect("共享纹理应能创建");
        let shared: ID3D11Texture2D = shared.expect("共享纹理非空");

        let mut staging_desc = desc;
        staging_desc.Usage = D3D11_USAGE_STAGING;
        staging_desc.BindFlags = 0;
        staging_desc.CPUAccessFlags = D3D11_CPU_ACCESS_WRITE.0 as u32;
        staging_desc.MiscFlags = 0;
        let mut staging = None;
        // SAFETY: staging_desc 是合法的 CPU 可写纹理描述。
        unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut staging)) }
            .expect("staging 纹理应能创建");
        let staging: ID3D11Texture2D = staging.expect("staging 纹理非空");

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: staging 为 STAGING 且 CPU_ACCESS_WRITE，Map WRITE 合法；映射期只写本行内 4 像素。
        unsafe {
            context
                .Map(&staging, 0, D3D11_MAP_WRITE, 0, Some(&mut mapped))
                .expect("staging 应能 Map 写入")
        };
        for row in 0..4usize {
            let dest = unsafe { (mapped.pData as *mut u8).add(row * mapped.RowPitch as usize) };
            for col in 0..4usize {
                // BGRA 不透明红：B=0 G=0 R=255 A=255。
                let px = unsafe { dest.add(col * 4) };
                unsafe {
                    *px = 0;
                    *px.add(1) = 0;
                    *px.add(2) = 255;
                    *px.add(3) = 255;
                }
            }
        }
        // SAFETY: Unmap 后不再触碰映射指针；CopySubresourceRegion 源/目标同为 4x4 BGRA8。
        // Flush 提交拷贝命令——跨设备导入方 OpenSharedResource 后才能读到新像素；
        // 不 Flush 时导入方读到全 0（与生产者 SharedTextureVideoProducer 同一约束）。
        unsafe {
            context.Unmap(&staging, 0);
            context.CopySubresourceRegion(&shared, 0, 0, 0, 0, &staging, 0, None);
            context.Flush();
        }
        // 跨设备 legacy shared handle 不随 Flush 立即保证 GPU 拷贝已完成：CI 硬件卡上
        // 设备 B 可能在拷贝落地前读回全 0。插入事件查询并等待设备 A 执行到该点，
        // 把测试从「WDDM 调度竞态」变成确定性断言。
        wait_for_device_idle(device, context);
        let dxgi: IDXGIResource = shared.cast().expect("共享纹理应能转 IDXGIResource");
        // SAFETY: shared 持有 D3D11_RESOURCE_MISC_SHARED，GetSharedHandle 返回其 legacy 句柄。
        let handle = unsafe { dxgi.GetSharedHandle() }.expect("应能导出共享句柄");
        (shared, handle)
    }

    /// 等待设备已提交命令在 GPU 上执行完成（事件查询 + 自旋获取数据，不依赖墙钟睡眠）。
    fn wait_for_device_idle(device: &ID3D11Device, context: &ID3D11DeviceContext) {
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_QUERY_DESC, D3D11_QUERY_EVENT, ID3D11Asynchronous, ID3D11Query,
        };

        let desc = D3D11_QUERY_DESC {
            Query: D3D11_QUERY_EVENT,
            MiscFlags: 0,
        };
        let mut query: Option<ID3D11Query> = None;
        // SAFETY: desc 是合法的事件查询描述，query 输出参数由调用方持有。
        unsafe { device.CreateQuery(&desc, Some(&mut query)) }.expect("应能创建事件查询");
        let query: ID3D11Query = query.expect("事件查询非空");
        let async_query: ID3D11Asynchronous = query.cast().expect("查询应能转为异步接口");
        // SAFETY: End 提交事件标记；随后 Flush 将命令送入 GPU。
        unsafe {
            context.End(&async_query);
            context.Flush();
        }

        let mut completed = 0u32;
        loop {
            // SAFETY: completed 是 4 字节 BOOL 存储，GetData 在事件未完成时返回 S_FALSE
            // 且不写或写 0；只有 S_OK 时才是已完成标记。
            let result = unsafe {
                context.GetData(
                    &async_query,
                    Some((&mut completed as *mut u32).cast()),
                    std::mem::size_of::<u32>() as u32,
                    0,
                )
            };
            if result.is_ok() && completed != 0 {
                break;
            }
            std::thread::yield_now();
        }
    }

    /// 从纹理读回 (x, y) 处 BGRA 像素。
    fn readback_bgra(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        texture: &ID3D11Texture2D,
        x: usize,
        y: usize,
    ) -> (u8, u8, u8, u8) {
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC,
            D3D11_USAGE_STAGING,
        };
        use windows::Win32::Graphics::Dxgi::Common::{
            DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
        };

        let desc = D3D11_TEXTURE2D_DESC {
            Width: 4,
            Height: 4,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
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
        // SAFETY: desc 是合法的 CPU 可读 staging 纹理描述。
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut staging)) }
            .expect("读回 staging 应能创建");
        let staging: ID3D11Texture2D = staging.expect("读回 staging 非空");
        // SAFETY: 源纹理与 staging 同为 4x4 BGRA8，拷贝区域合法。
        unsafe { context.CopySubresourceRegion(&staging, 0, 0, 0, 0, texture, 0, None) };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: staging 为 STAGING 且 CPU_ACCESS_READ，Map READ 合法。
        unsafe {
            context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .expect("读回 staging 应能 Map")
        };
        let px = unsafe {
            let p = (mapped.pData as *const u8).add(y * mapped.RowPitch as usize + x * 4);
            (
                p.add(0).read(),
                p.add(1).read(),
                p.add(2).read(),
                p.add(3).read(),
            )
        };
        unsafe { context.Unmap(&staging, 0) };
        px
    }

    /// S3 真机跨设备导入（同一物理卡、两个独立设备）：卡 A 写入全红共享纹理，
    /// 卡 A 上另一个 D3D11 设备通过 legacy shared handle 导入并读回，断言红色。
    ///
    /// 与既有 WARP↔WARP 测试互补——那条只证机械链路，这条证**硬件设备**的
    /// CopySubresourceRegion + Flush + OpenSharedResource 真机路径。只需要一块硬件卡。
    /// 写入端 Flush 是硬约束：不 Flush 时导入方读到全 0（A3 已实测，见 producer 同款逻辑）。
    #[test]
    fn hardware_shared_texture_import_same_adapter() {
        use windows::Win32::Foundation::HANDLE;

        let adapters = hardware_adapters();
        let Some(adapter) = adapters.first() else {
            crate::gpu_test_support::report_skip(
                "hardware_shared_texture_import_same_adapter",
                "本机无硬件 GPU（仅有软件适配器），无法验证硬件跨设备导入",
            );
            return;
        };

        let mut context_a: Option<ID3D11DeviceContext> = None;
        let device_a =
            get_device(adapter, Some(&mut context_a), None, false).expect("硬件卡应能创建设备 A");
        let context_a = context_a.expect("设备 A 上下文非空");
        let (_keep_alive, handle) = write_red_shared_texture(&device_a, &context_a);

        // 同一 adapter 上再建一个独立设备：走真实跨设备共享句柄，而非同一设备内部引用。
        let mut context_b: Option<ID3D11DeviceContext> = None;
        let device_b =
            get_device(adapter, Some(&mut context_b), None, false).expect("硬件卡应能创建设备 B");
        let context_b = context_b.expect("设备 B 上下文非空");

        let mut imported: Option<ID3D11Texture2D> = None;
        // SAFETY: handle 来自仍在作用域内的共享纹理；同一 adapter 上 OpenSharedResource 受 WDDM 支持。
        unsafe { device_b.OpenSharedResource(HANDLE(handle.0), &mut imported) }
            .expect("同卡跨设备打开共享句柄应成功");
        let imported: ID3D11Texture2D = imported.expect("导入纹理非空");

        let px = readback_bgra(&device_b, &context_b, &imported, 2, 2);
        eprintln!("同卡跨设备导入读回 BGRA = {px:?}");
        assert_eq!(px, (0, 0, 255, 255), "设备 B 应读到设备 A 写入的不透明红色");
    }

    /// S3 真机能力边界记录：两块不同硬件卡之间，legacy DXGI shared handle
    /// （D3D11_RESOURCE_MISC_SHARED + GetSharedHandle）跨 adapter 导入的行为。
    ///
    /// 实测（NVIDIA GTX 1050 Ti ↔ Intel UHD 630，2026-12-13）：
    /// `OpenSharedResource` 返回 0x80070057（E_INVALIDARG），导入被 WDDM 拒绝——
    /// legacy shared handle 不保证跨不同物理 adapter 可用。这是 Windows 驱动层限制，
    /// 不是框架缺陷；框架对该错误的处理是跳过该帧 surface 而非 panic（见 draw_surfaces）。
    /// 本测试把「双卡存在 + 跨卡导入的实际结果」固化为可观测事实，供 A3 证据链引用；
    /// 无论导入成功与否都不判失败——它记录边界，不是断言某厂商组合必须支持。
    #[test]
    fn hardware_cross_adapter_legacy_shared_handle_behavior() {
        use windows::Win32::Foundation::HANDLE;

        let adapters = hardware_adapters();
        if adapters.len() < 2 {
            crate::gpu_test_support::report_skip(
                "hardware_cross_adapter_legacy_shared_handle_behavior",
                &format!("需要两块硬件 GPU 记录跨卡行为，实际 {} 块", adapters.len()),
            );
            return;
        }

        let name_of = |adapter: &IDXGIAdapter1| -> String {
            unsafe { adapter.GetDesc1() }
                .map(|d| {
                    String::from_utf16_lossy(&d.Description)
                        .trim_matches('\0')
                        .to_string()
                })
                .unwrap_or_default()
        };
        let luid_of = |adapter: &IDXGIAdapter1| -> (u32, i32) {
            unsafe { adapter.GetDesc1() }
                .map(|d| (d.AdapterLuid.LowPart, d.AdapterLuid.HighPart))
                .unwrap_or_default()
        };
        eprintln!(
            "[cross-adapter] A={:?} LUID={:?} / B={:?} LUID={:?}",
            name_of(&adapters[0]),
            luid_of(&adapters[0]),
            name_of(&adapters[1]),
            luid_of(&adapters[1])
        );

        let mut context_a: Option<ID3D11DeviceContext> = None;
        let device_a = get_device(&adapters[0], Some(&mut context_a), None, false)
            .expect("硬件卡 A 应能创建设备");
        let context_a = context_a.expect("设备 A 上下文非空");
        let (_keep_alive, handle) = write_red_shared_texture(&device_a, &context_a);

        let mut context_b: Option<ID3D11DeviceContext> = None;
        let device_b = get_device(&adapters[1], Some(&mut context_b), None, false)
            .expect("硬件卡 B 应能创建设备");
        let context_b = context_b.expect("设备 B 上下文非空");

        let mut imported: Option<ID3D11Texture2D> = None;
        // SAFETY: handle 有效；跨 adapter 是否成功由驱动决定，失败是可观测事实不作断言。
        let result = unsafe { device_b.OpenSharedResource(HANDLE(handle.0), &mut imported) };
        match result {
            Ok(()) => {
                let imported = imported.expect("导入纹理非空");
                let px = readback_bgra(&device_b, &context_b, &imported, 2, 2);
                eprintln!("[cross-adapter] OpenSharedResource 成功，读回 BGRA={px:?}");
            }
            Err(err) => {
                eprintln!(
                    "[cross-adapter] OpenSharedResource 被拒绝：{err}（legacy shared handle 跨 adapter 的能力边界）"
                );
            }
        }
        // 本测试只固化观测，不对厂商组合的跨卡能力下断言。
    }
}
