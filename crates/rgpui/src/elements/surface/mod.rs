//! 外部表面元素：把不属于本进程渲染的帧贴进窗口。
//!
//! 平台句柄各不相同（macOS CoreVideo、Linux dma-buf、Windows D3D12 共享纹理），
//! 上层统一用 [`SurfaceSource`]；渲染器负责把句柄导入成纹理。
//! 帧什么时候可以复用由 [`SurfaceFramePool`] 的租约管理，生产者只需实现
//! [`SurfaceProducer`]，因此「只有帧、没有播放控制」的 3D 视口 / 截图也能复用同一套元素。

mod color;
mod frame_pool;
mod input;
mod playback;
mod producer;

pub use color::*;
pub use frame_pool::*;
pub use input::*;
pub use playback::*;
pub use producer::*;

use crate::refineable::Refineable;
use crate::{
    App, Bounds, DevicePixels, Element, ElementId, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, ObjectFit, Pixels, Size, Style, StyleRefinement, Styled, Window,
};
#[cfg(target_os = "macos")]
use core_video::pixel_buffer::CVPixelBuffer;
#[cfg(target_os = "linux")]
use std::os::fd::RawFd;

/// 帧的像素格式类别。
///
/// 只描述「采样如何摆布」，不绑定具体平台枚举：Linux 侧对应 DRM fourcc + modifier，
/// Windows 侧对应 DXGI_FORMAT。渲染器据此选采样/转换着色器；`Unknown`（缺省）表示
/// 不透明句柄、由平台自身的格式字段决定（见各平台帧结构）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SurfaceFormatKind {
    /// 未指定：退回平台帧自带的 fourcc / DXGI_FORMAT。
    #[default]
    Unknown,
    /// 8 位 RGBA。
    Rgba8,
    /// 8 位 BGRA（Windows D3D 最常见）。
    Bgra8,
    /// 半平面 8 位 YUV 4:2:0：Y 平面 + 交织 UV 平面。
    Nv12,
    /// 半平面 10 位 YUV 4:2:0。
    P010,
    /// 平面 8 位 YUV 4:2:0：独立的 Y / U / V 平面。
    I420,
}

/// dma-buf 单个平面的布局。
///
/// 多平面格式（NV12 的 `Y`/`UV`、P010 等）每个平面各有一条 stride / offset，
/// 只给一个 stride 会在奇数宽度或对齐要求不同的驱动上花屏。
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct DmaBufPlane {
    /// 平面首行相对 fd 起点的偏移（字节）。
    pub offset: u32,
    /// 行跨距（字节）。
    pub stride: u32,
}

/// Linux dma-buf 帧描述。
///
/// fd 的**所有权仍在生产者**：这里只借用，渲染器导入纹理期间保持有效，
/// 归还（[`FrameLease`] release）之后才由生产者关闭。因此本结构不实现 `Drop`。
#[cfg(target_os = "linux")]
#[derive(Clone, Debug, PartialEq)]
pub struct DmaBufFrame {
    /// dma-buf 文件描述符。
    pub fd: RawFd,
    /// 画面尺寸（物理像素）。
    pub size: Size<DevicePixels>,
    /// DRM fourcc，例如 `NV12` = `0x3231564E`。
    pub fourcc: u32,
    /// DRM modifier（tiling / compression 布局）。
    pub modifier: u64,
    /// 平面布局，平面数 1..=4。
    pub planes: Vec<DmaBufPlane>,
    /// 可选的 acquire fence fd（显式同步）。`None` 表示隐式同步。
    pub acquire_fence: Option<RawFd>,
    /// 像素格式类别。缺省 `Unknown` 时渲染器按 `fourcc` 自行判断。
    pub format_kind: SurfaceFormatKind,
    /// 色彩语义。视频解码帧应显式声明，否则按 BT.709 / limited / sRGB 处理。
    pub color_space: YuvColorSpace,
}

#[cfg(target_os = "linux")]
impl DmaBufFrame {
    /// 单平面静态帧的简写（最常见于线性布局的普通 buffer）。
    pub fn new(fd: RawFd, size: Size<DevicePixels>, fourcc: u32, stride: u32) -> Self {
        Self {
            fd,
            size,
            fourcc,
            modifier: 0,
            planes: vec![DmaBufPlane { offset: 0, stride }],
            acquire_fence: None,
            format_kind: SurfaceFormatKind::Unknown,
            color_space: YuvColorSpace::default(),
        }
    }

    /// 平面数量。
    pub fn plane_count(&self) -> usize {
        self.planes.len()
    }

    /// 声明像素格式类别（builder 风格，链在 `new` 之后）。
    pub fn with_format_kind(mut self, kind: SurfaceFormatKind) -> Self {
        self.format_kind = kind;
        self
    }

    /// 声明色彩语义（builder 风格）。
    pub fn with_color_space(mut self, space: YuvColorSpace) -> Self {
        self.color_space = space;
        self
    }
}

/// 类型擦除的 `wgpu::Texture` 句柄包装。
///
/// 原生平台要求 `Send + Sync`（渲染器可能跨线程使用）；wasm 上 `wgpu::Texture`
/// 基于浏览器对象、自身不是 `Send + Sync`，因此放宽为 `Arc<dyn Any>`。
#[cfg(not(target_family = "wasm"))]
pub type WgpuTextureHandle = std::sync::Arc<dyn std::any::Any + Send + Sync>;
/// 类型擦除的 `wgpu::Texture` 句柄包装（wasm 版本，见 [`WgpuTextureHandle`] 的平台说明）。
#[cfg(target_family = "wasm")]
pub type WgpuTextureHandle = std::sync::Arc<dyn std::any::Any>;

/// 同设备 wgpu 纹理帧（rgpui-wgpu 渲染器的 S2/S3 快路径）。
///
/// `texture` 是 `wgpu::Texture` 的类型擦除句柄：生产者在 paint 期借到
/// `rgpui_wgpu::WgpuRenderDevice`（`Window::with_render_device` downcast）后在同一设备上创建纹理，
/// 再包装成 `Arc<dyn Any + Send + Sync>` 放进这里。渲染器 downcast 回 `wgpu::Texture` 并直接采样，
/// 不走跨设备导入。句柄是 `Arc` 语义，克隆只增引用。
///
/// 为什么不用裸指针：`wgpu::Texture` 是安全的 Arc 包装，没有稳定的跨 crate 原始句柄 ABI；
/// 用类型擦除既保持核心 crate 不依赖 wgpu，也保留引用计数安全性。
#[derive(Clone)]
pub struct WgpuTextureFrame {
    /// 类型擦除的 `wgpu::Texture`（具体类型为 `wgpu::Texture`）。
    pub texture: WgpuTextureHandle,
    /// 画面尺寸（物理像素）。
    pub size: Size<DevicePixels>,
    /// 像素格式类别。默认 `Unknown` 按 RGBA8 直通处理。
    pub format_kind: SurfaceFormatKind,
    /// 色彩语义（YUV 帧需要；RGBA 帧按默认值即可）。
    pub color_space: YuvColorSpace,
}

impl std::fmt::Debug for WgpuTextureFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WgpuTextureFrame")
            .field("size", &self.size)
            .field("format_kind", &self.format_kind)
            .field("color_space", &self.color_space)
            .field("texture_ptr", &std::sync::Arc::as_ptr(&self.texture))
            .finish()
    }
}

impl PartialEq for WgpuTextureFrame {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.texture, &other.texture)
            && self.size == other.size
            && self.format_kind == other.format_kind
            && self.color_space == other.color_space
    }
}

impl WgpuTextureFrame {
    /// 构造一帧同设备 wgpu 纹理。`texture` 必须是 `wgpu::Texture`。
    pub fn new(texture: WgpuTextureHandle, size: Size<DevicePixels>) -> Self {
        Self {
            texture,
            size,
            format_kind: SurfaceFormatKind::Unknown,
            color_space: YuvColorSpace::default(),
        }
    }

    /// 声明像素格式类别（builder 风格）。
    pub fn with_format_kind(mut self, kind: SurfaceFormatKind) -> Self {
        self.format_kind = kind;
        self
    }

    /// 声明色彩语义（builder 风格）。
    pub fn with_color_space(mut self, space: YuvColorSpace) -> Self {
        self.color_space = space;
        self
    }
}

/// Windows D3D12 共享纹理帧描述。
///
/// `handle` 是 `ID3D12Resource*` 或 DXGI shared handle，所有权在生产者：
/// 本结构只携带描述，不负责 `AddRef` / `Release`，导入失败也不会释放它。
#[cfg(target_os = "windows")]
#[derive(Clone, Copy, Debug, PartialEq, Hash)]
pub struct SharedTextureFrame {
    /// 共享纹理句柄（`ID3D12Resource*` / `HANDLE`）。
    pub handle: isize,
    /// 画面尺寸（物理像素）。
    pub size: Size<DevicePixels>,
    /// DXGI 格式（`DXGI_FORMAT` 的数值）。
    pub format: u32,
    /// 显式同步的 fence 值：渲染前等待 `fence >= fence_value` 再采样。
    /// `0` 表示无显式 fence（生产者用隐式同步，如写入后 `Flush`）。
    pub fence_value: u64,
    /// 显式同步的 fence 共享句柄（Windows：D3D12 `ID3D12Fence` 的 `GetSharedHandle`）。
    ///
    /// 渲染器用 `ID3D11Device5::OpenSharedFence` 打开后在采样前 `Wait(handle >= fence_value)`。
    /// 所有权在生产者，帧只借用；`0` 表示无句柄，此时即便 `fence_value > 0` 也无法等待，
    /// 渲染器会安全跳过该帧。与 `fence_value` 必须同时设置（见 [`Self::with_fence_handle`]）。
    pub fence_handle: isize,
    /// `handle` 的解释方式：false = legacy DXGI 共享句柄（跨设备导入）；
    /// true = 纹理已在渲染器设备上，`handle` 是 `ID3D11Texture2D` 的
    /// IUnknown 指针（走同设备快路径，省掉 `OpenSharedResource`）。
    pub local_texture: bool,
    /// 像素格式类别。缺省 `Unknown` 时渲染器按 `format`（DXGI_FORMAT）自行判断。
    pub format_kind: SurfaceFormatKind,
    /// 色彩语义。视频解码帧应显式声明，否则按 BT.709 / limited / sRGB 处理。
    pub color_space: YuvColorSpace,
    /// 双平面 YUV 帧的色度平面句柄（NV12 的交错 UV：`R8G8_UNORM`）。
    ///
    /// `0` 表示单平面（普通 RGBA 纹理）；非 0 时 `handle` 是亮度平面（`R8_UNORM`），
    /// 本字段是色度平面，两者尺寸由 `size` 与 4:2:0 约定推导。所有权仍在生产者。
    pub uv_handle: isize,
    /// 色度平面的 DXGI_FORMAT 数值（`uv_handle != 0` 时有效）。
    pub uv_format: u32,
}

#[cfg(target_os = "windows")]
impl SharedTextureFrame {
    /// 构造一帧跨设备共享纹理描述；`handle` 由生产者保证在 release 前有效。
    pub fn new(handle: isize, size: Size<DevicePixels>, format: u32) -> Self {
        Self {
            handle,
            size,
            format,
            fence_value: 0,
            fence_handle: 0,
            local_texture: false,
            format_kind: SurfaceFormatKind::Unknown,
            color_space: YuvColorSpace::default(),
            uv_handle: 0,
            uv_format: 0,
        }
    }

    /// 构造一帧同设备纹理：`handle` 是 `ID3D11Texture2D` 的 IUnknown 指针
    /// （`as_raw()` 的数值），纹理必须用渲染器的设备创建、且生产者持有 COM
    /// 引用保证渲染期有效。渲染器会跳过 `OpenSharedResource` 直接建 SRV。
    pub fn new_local_texture(texture_ptr: isize, size: Size<DevicePixels>, format: u32) -> Self {
        Self {
            handle: texture_ptr,
            size,
            format,
            fence_value: 0,
            fence_handle: 0,
            local_texture: true,
            format_kind: SurfaceFormatKind::Unknown,
            color_space: YuvColorSpace::default(),
            uv_handle: 0,
            uv_format: 0,
        }
    }

    /// 构造一帧同设备的双平面 YUV 纹理（NV12 口径：Y + 交错 UV）。
    ///
    /// 两个 handle 都是 `ID3D11Texture2D` 的 IUnknown 指针，**必须在渲染器同一设备上创建**，
    /// 生产者持有 COM 引用保证渲染期有效。跨设备生产者请改用 [`Self::new_bi_planar_shared`]。
    pub fn new_bi_planar(
        y_ptr: isize,
        uv_ptr: isize,
        size: Size<DevicePixels>,
        y_format: u32,
        uv_format: u32,
    ) -> Self {
        Self::new_bi_planar_inner(y_ptr, uv_ptr, size, y_format, uv_format, true)
    }

    /// 构造一帧跨设备的双平面 YUV 纹理：两个 handle 都是 legacy DXGI 共享句柄，
    /// 渲染器用 `OpenSharedResource` 导入。独立解码器（不在渲染器设备上建纹理）用这个，
    /// 否则跨设备拿同设备指针会非法访问崩溃。
    pub fn new_bi_planar_shared(
        y_handle: isize,
        uv_handle: isize,
        size: Size<DevicePixels>,
        y_format: u32,
        uv_format: u32,
    ) -> Self {
        Self::new_bi_planar_inner(y_handle, uv_handle, size, y_format, uv_format, false)
    }

    fn new_bi_planar_inner(
        y_handle: isize,
        uv_handle: isize,
        size: Size<DevicePixels>,
        y_format: u32,
        uv_format: u32,
        local_texture: bool,
    ) -> Self {
        Self {
            handle: y_handle,
            uv_handle,
            uv_format,
            size,
            format: y_format,
            fence_value: 0,
            fence_handle: 0,
            local_texture,
            format_kind: SurfaceFormatKind::Nv12,
            color_space: YuvColorSpace::default(),
        }
    }

    /// 这帧是否是双平面 YUV（有独立色度平面）。
    pub fn is_bi_planar(&self) -> bool {
        self.uv_handle != 0
    }

    /// 这帧是否走同设备快路径（`handle` 为 IUnknown 指针而非共享句柄）。
    pub fn is_local_texture(&self) -> bool {
        self.local_texture
    }

    /// 加上显式同步的 fence 值（仅值，不设句柄）。
    ///
    /// 跨 API 等待还需要 [`Self::with_fence_handle`] 提供共享句柄；只设值时渲染器
    /// 无法打开 fence，会安全跳过该帧并留 debug 日志。保留此方法是为了兼容只记录
    /// fence 值、由调用方另走隐式同步的场景。
    pub fn with_fence(mut self, fence_value: u64) -> Self {
        self.fence_value = fence_value;
        self
    }

    /// 加上显式同步的 fence 共享句柄与目标值，两者配套。
    ///
    /// `fence_handle` 是 D3D12 `ID3D12Fence` 的 `GetSharedHandle` 返回值（NT HANDLE），
    /// 生产者在写入纹理完成后 `Signal(fence_value)`；渲染器在采样前等待
    /// `fence >= fence_value`。句柄所有权仍在生产者，帧只借用。
    pub fn with_fence_handle(mut self, fence_handle: isize, fence_value: u64) -> Self {
        self.fence_handle = fence_handle;
        self.fence_value = fence_value;
        self
    }

    /// 声明像素格式类别（builder 风格）。
    pub fn with_format_kind(mut self, kind: SurfaceFormatKind) -> Self {
        self.format_kind = kind;
        self
    }

    /// 声明色彩语义（builder 风格）。
    pub fn with_color_space(mut self, space: YuvColorSpace) -> Self {
        self.color_space = space;
        self
    }
}

/// surface 内容的来源。
///
/// 每个平台一个变体：不支持的平台上这个枚举没有变体，也就构造不出 surface 元素，
/// 编译期就把「这个目标没有接这条路」暴露出来。
#[derive(Clone, Debug, PartialEq)]
pub enum SurfaceSource {
    /// 来自 CoreVideo 的 macOS 图像缓冲区。
    #[cfg(target_os = "macos")]
    CoreVideo(CVPixelBuffer),
    /// Linux dma-buf（硬解、相机、录屏的零拷贝通道）。
    #[cfg(target_os = "linux")]
    DmaBuf(DmaBufFrame),
    /// 同设备 wgpu 纹理（wgpu 后端的 S2/S3 快路径）。
    WgpuTexture(WgpuTextureFrame),
    /// Windows D3D12 共享纹理。
    #[cfg(target_os = "windows")]
    SharedTexture(SharedTextureFrame),
}

impl SurfaceSource {
    /// 帧的物理像素尺寸，用于 `ObjectFit` 计算。
    pub fn physical_size(&self) -> Option<Size<DevicePixels>> {
        match self {
            #[cfg(target_os = "macos")]
            SurfaceSource::CoreVideo(buffer) => Some(Size::new(
                DevicePixels::from(buffer.get_width() as i32),
                DevicePixels::from(buffer.get_height() as i32),
            )),
            #[cfg(target_os = "linux")]
            SurfaceSource::DmaBuf(frame) => Some(frame.size),
            SurfaceSource::WgpuTexture(frame) => Some(frame.size),
            #[cfg(target_os = "windows")]
            SurfaceSource::SharedTexture(frame) => Some(frame.size),
            // 单变体平台（macOS）上这个兜底分支不可达，但三端要共用同一份 match。
            #[allow(unreachable_patterns)] // 平台变体数量随 cfg 变化，兜底分支只在部分目标不可达
            _ => None,
        }
    }

    /// 当前渲染后端是否已接入这条句柄路径。
    ///
    /// macOS（CoreVideo）、Windows（D3D11 `OpenSharedResource`）与 wgpu 同设备纹理已接入；
    /// Linux 的 dma-buf 导入路径还在接（见 TODO S3）。调用方可以据此决定
    /// 「没有画面时退回占位图」还是「继续显示上一帧」。
    pub fn is_renderable(&self) -> bool {
        match self {
            #[cfg(target_os = "macos")]
            SurfaceSource::CoreVideo(_) => true,
            SurfaceSource::WgpuTexture(_) => true,
            #[cfg(target_os = "windows")]
            SurfaceSource::SharedTexture(_) => true,
            #[allow(unreachable_patterns)] // 平台变体数量随 cfg 变化，兜底分支只在部分目标不可达
            _ => false,
        }
    }

    /// 帧的像素格式类别。
    ///
    /// 外部消费者（解码器接入层、渲染器）拿到 [`SurfaceSource`] 后可直接问格式，
    /// 不必自己 `match` 平台变体。Linux / Windows 帧返回逐帧声明的值；macOS 的
    /// `CVPixelBuffer` 自带像素格式类型，这里返回 [`SurfaceFormatKind::Unknown`]
    /// 表示由平台自身决定。
    pub fn format_kind(&self) -> SurfaceFormatKind {
        match self {
            #[cfg(target_os = "macos")]
            SurfaceSource::CoreVideo(_) => SurfaceFormatKind::Unknown,
            #[cfg(target_os = "linux")]
            SurfaceSource::DmaBuf(frame) => frame.format_kind,
            SurfaceSource::WgpuTexture(frame) => frame.format_kind,
            #[cfg(target_os = "windows")]
            SurfaceSource::SharedTexture(frame) => frame.format_kind,
            #[allow(unreachable_patterns)] // 平台变体数量随 cfg 变化，兜底分支只在部分目标不可达
            _ => SurfaceFormatKind::Unknown,
        }
    }

    /// 帧的色彩语义（矩阵系数 + 取值范围 + 传输函数）。
    ///
    /// 与 [`Self::format_kind`] 同口径：Linux / Windows 帧返回逐帧声明值，
    /// macOS 返回默认 [`YuvColorSpace`]（BT.709 / limited / sRGB）。渲染器据此选
    /// YUV → RGB 转换矩阵，选错会出现「颜色偏青/偏橙」或全画面发灰。
    pub fn color_space(&self) -> YuvColorSpace {
        match self {
            #[cfg(target_os = "macos")]
            SurfaceSource::CoreVideo(_) => YuvColorSpace::default(),
            #[cfg(target_os = "linux")]
            SurfaceSource::DmaBuf(frame) => frame.color_space,
            SurfaceSource::WgpuTexture(frame) => frame.color_space,
            #[cfg(target_os = "windows")]
            SurfaceSource::SharedTexture(frame) => frame.color_space,
            #[allow(unreachable_patterns)] // 平台变体数量随 cfg 变化，兜底分支只在部分目标不可达
            _ => YuvColorSpace::default(),
        }
    }
}

#[cfg(target_os = "macos")]
impl From<CVPixelBuffer> for SurfaceSource {
    fn from(value: CVPixelBuffer) -> Self {
        SurfaceSource::CoreVideo(value)
    }
}

#[cfg(target_os = "linux")]
impl From<DmaBufFrame> for SurfaceSource {
    fn from(value: DmaBufFrame) -> Self {
        SurfaceSource::DmaBuf(value)
    }
}

impl From<WgpuTextureFrame> for SurfaceSource {
    fn from(value: WgpuTextureFrame) -> Self {
        SurfaceSource::WgpuTexture(value)
    }
}

#[cfg(target_os = "windows")]
impl From<SharedTextureFrame> for SurfaceSource {
    fn from(value: SharedTextureFrame) -> Self {
        SurfaceSource::SharedTexture(value)
    }
}

/// 一个 surface 元素。
pub struct Surface {
    source: SurfaceSource,
    object_fit: ObjectFit,
    style: StyleRefinement,
    /// 帧归还动作：paint 提交本帧后登记，隔一个呈现周期执行（见 [`Self::with_release`]）。
    release: Option<Box<dyn FnOnce() + 'static>>,
}

/// 创建一个新的 surface 元素。
pub fn surface(source: impl Into<SurfaceSource>) -> Surface {
    Surface {
        source: source.into(),
        object_fit: ObjectFit::Contain,
        style: Default::default(),
        release: None,
    }
}

impl Surface {
    /// 设置图像的对象适配方式。
    pub fn object_fit(mut self, object_fit: ObjectFit) -> Self {
        self.object_fit = object_fit;
        self
    }

    /// 登记这一帧的归还动作，把 [`SurfaceFramePool`] 的租约接进呈现时序。
    ///
    /// 闭包在本帧 paint 时交给 [`crate::Window::release_surface_after_present`]，
    /// 隔一个呈现周期执行——保证 GPU 不再采样该帧后，生产者才复用/关闭它。
    /// 典型写法（池用 `Rc<RefCell<_>>` 共享，闭包捕获自己的 clone）：
    ///
    /// ```ignore
    /// let lease = pool.borrow_mut().acquire(now)?;
    /// let frame = /* 用 lease.slot() 对应的 buffer 填一帧 */;
    /// surface(frame).with_release(move || { pool.borrow_mut().release(lease); })
    /// ```
    ///
    /// 一个元素实例只登记一次：归还动作在首次 paint 时即被取走，后续同元素的 paint
    /// （场景重放）不会重复登记。元素若从未进入 paint（无物理尺寸 / 未布局），闭包随元素
    /// 丢弃，租约由帧池的超时 `sweep` 兜底回收，不会永久泄漏。
    pub fn with_release(mut self, release: impl FnOnce() + 'static) -> Self {
        self.release = Some(Box::new(release));
        self
    }

    /// 由生产者直接构造：`None` 表示这一帧没有新画面，调用方沿用上一次的元素。
    ///
    /// 需要接帧归还时用 [`Self::with_release`] 显式挂接——生产者的单方法 seam
    /// 不带归还信号，避免把生命周期职责偷偷塞进 trait。
    pub fn from_producer(producer: &mut impl SurfaceProducer) -> Option<Self> {
        producer.next_frame().map(surface)
    }
}

impl Element for Surface {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.refine(&self.style);
        let layout_id = window.request_layout(style, [], cx);
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        _: &mut App,
    ) {
        let Some(physical) = self.source.physical_size() else {
            return;
        };
        // 归还动作随本帧提交登记：队列隔一个呈现周期才执行，此刻 GPU 尚未采样完，
        // 顺序正好。`take()` 保证同一元素重放时不重复登记；FnOnce 只能执行一次。
        if let Some(release) = self.release.take() {
            window.release_surface_after_present(release);
        }
        // `ObjectFit` 要的是帧的物理尺寸：视频帧按物理像素采样，缩放交给渲染器。
        let new_bounds = self.object_fit.get_bounds(bounds, physical);
        window.paint_surface(new_bounds, self.source.clone());
    }
}

impl IntoElement for Surface {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Styled for Surface {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_kind_default_is_unknown() {
        assert_eq!(SurfaceFormatKind::default(), SurfaceFormatKind::Unknown);
    }

    /// 各平台造一帧，验证新建的帧带默认色彩元数据、builder 能覆盖。
    #[test]
    fn platform_frames_default_and_override_color_metadata() {
        #[cfg(target_os = "linux")]
        {
            let frame = DmaBufFrame::new(1, Size::new(DevicePixels(2), DevicePixels(2)), 0, 4);
            assert_eq!(frame.format_kind, SurfaceFormatKind::Unknown);
            assert_eq!(frame.color_space, YuvColorSpace::bt709());
            let frame = frame
                .with_format_kind(SurfaceFormatKind::Nv12)
                .with_color_space(YuvColorSpace::bt601());
            assert_eq!(frame.format_kind, SurfaceFormatKind::Nv12);
            assert_eq!(frame.color_space, YuvColorSpace::bt601());

            // 同设备 wgpu 纹理帧（类型擦除句柄，纯元数据）。
            let dummy: std::sync::Arc<dyn std::any::Any + Send + Sync> = std::sync::Arc::new(());
            let wgpu_frame =
                WgpuTextureFrame::new(dummy, Size::new(DevicePixels(2), DevicePixels(2)));
            assert_eq!(wgpu_frame.format_kind, SurfaceFormatKind::Unknown);
            assert_eq!(wgpu_frame.color_space, YuvColorSpace::bt709());
            let wgpu_frame = wgpu_frame
                .with_format_kind(SurfaceFormatKind::Bgra8)
                .with_color_space(YuvColorSpace::bt601());
            assert_eq!(wgpu_frame.format_kind, SurfaceFormatKind::Bgra8);
            assert_eq!(wgpu_frame.color_space, YuvColorSpace::bt601());
        }
        #[cfg(target_os = "windows")]
        {
            let frame = SharedTextureFrame::new(1, Size::new(DevicePixels(2), DevicePixels(2)), 0);
            assert_eq!(frame.format_kind, SurfaceFormatKind::Unknown);
            assert_eq!(frame.color_space, YuvColorSpace::bt709());
            let frame = frame
                .with_format_kind(SurfaceFormatKind::Bgra8)
                .with_color_space(YuvColorSpace::bt2020_pq());
            assert_eq!(frame.format_kind, SurfaceFormatKind::Bgra8);
            assert_eq!(frame.color_space, YuvColorSpace::bt2020_pq());
        }
    }

    /// 双平面帧：Y/UV 句柄与格式就位、format_kind 自动声明 NV12。
    #[cfg(target_os = "windows")]
    #[test]
    fn bi_planar_frame_carries_both_planes() {
        let frame = SharedTextureFrame::new_bi_planar(
            11,
            22,
            Size::new(DevicePixels(4), DevicePixels(4)),
            0x61, // DXGI_FORMAT_R8_UNORM
            0x49, // DXGI_FORMAT_R8G8_UNORM
        );
        assert!(frame.is_bi_planar());
        assert!(frame.is_local_texture());
        assert_eq!(frame.handle, 11);
        assert_eq!(frame.uv_handle, 22);
        assert_eq!(frame.uv_format, 0x49);
        assert_eq!(frame.format_kind, SurfaceFormatKind::Nv12);

        // 单平面帧不带色度句柄。
        let rgb = SharedTextureFrame::new(1, Size::new(DevicePixels(2), DevicePixels(2)), 0x57);
        assert!(!rgb.is_bi_planar());
        assert_eq!(rgb.uv_handle, 0);
    }

    /// 帧包进 `SurfaceSource` 后，色彩元数据必须能从统一入口读回——
    /// 这是外部 crate 不必 `match` 平台变体的前提。
    /// macOS 的 `CVPixelBuffer` 无法在无 CoreVideo 环境里构造，故只测有声明字段的两端。
    #[test]
    fn surface_source_exposes_frame_color_metadata() {
        #[cfg(target_os = "linux")]
        {
            let size = Size::new(DevicePixels(2), DevicePixels(2));
            // 未声明：读到默认口径。
            let source = SurfaceSource::DmaBuf(DmaBufFrame::new(1, size, 0x3231_564e, 4));
            assert_eq!(source.format_kind(), SurfaceFormatKind::Unknown);
            assert_eq!(source.color_space(), YuvColorSpace::bt709());
            // 声明后：逐帧值原样透出。
            let source = SurfaceSource::DmaBuf(
                DmaBufFrame::new(1, size, 0x3231_564e, 4)
                    .with_format_kind(SurfaceFormatKind::Nv12)
                    .with_color_space(YuvColorSpace::bt601()),
            );
            assert_eq!(source.format_kind(), SurfaceFormatKind::Nv12);
            assert_eq!(source.color_space(), YuvColorSpace::bt601());

            // 同设备 wgpu 纹理：可渲染、元数据透出。
            let dummy: std::sync::Arc<dyn std::any::Any + Send + Sync> = std::sync::Arc::new(());
            let source = SurfaceSource::WgpuTexture(
                WgpuTextureFrame::new(dummy, size)
                    .with_format_kind(SurfaceFormatKind::Bgra8)
                    .with_color_space(YuvColorSpace::bt709()),
            );
            assert_eq!(source.physical_size(), Some(size));
            assert!(source.is_renderable());
            assert_eq!(source.format_kind(), SurfaceFormatKind::Bgra8);
            assert_eq!(source.color_space(), YuvColorSpace::bt709());
        }
        #[cfg(target_os = "windows")]
        {
            let size = Size::new(DevicePixels(2), DevicePixels(2));
            let source = SurfaceSource::SharedTexture(SharedTextureFrame::new(1, size, 0));
            assert_eq!(source.format_kind(), SurfaceFormatKind::Unknown);
            assert_eq!(source.color_space(), YuvColorSpace::bt709());
            let source = SurfaceSource::SharedTexture(
                SharedTextureFrame::new(1, size, 0)
                    .with_format_kind(SurfaceFormatKind::Bgra8)
                    .with_color_space(YuvColorSpace::bt2020_pq()),
            );
            assert_eq!(source.format_kind(), SurfaceFormatKind::Bgra8);
            assert_eq!(source.color_space(), YuvColorSpace::bt2020_pq());
        }
    }

    /// 各平台造一帧供 release builder 测试；不支持的平台跳过。
    fn sample_source() -> Option<SurfaceSource> {
        #[cfg(target_os = "windows")]
        {
            Some(SurfaceSource::SharedTexture(SharedTextureFrame::new(
                1,
                Size::new(DevicePixels(2), DevicePixels(2)),
                0,
            )))
        }
        #[cfg(target_os = "linux")]
        {
            Some(SurfaceSource::DmaBuf(DmaBufFrame::new(
                1,
                Size::new(DevicePixels(2), DevicePixels(2)),
                0x3231_564e,
                4,
            )))
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            None
        }
    }

    /// `with_release` 把归还动作存进元素；`take` 只能取一次，
    /// 保证场景重放同一元素时不会重复归还租约（FnOnce 语义）。
    #[test]
    fn surface_release_is_registered_once() {
        use std::cell::Cell;
        use std::rc::Rc;

        let Some(source) = sample_source() else {
            return;
        };
        let fired = Rc::new(Cell::new(0));
        let fired_clone = Rc::clone(&fired);
        let mut element =
            surface(source).with_release(move || fired_clone.set(fired_clone.get() + 1));

        // 首次 take 拿到闭包并执行——模拟 paint 登记后 present 到期执行。
        let release = element.release.take().expect("builder 应存入归还动作");
        release();
        assert_eq!(fired.get(), 1);

        // 同元素重放：release 已被取走，不能再登记第二次。
        assert!(element.release.take().is_none());
        assert_eq!(fired.get(), 1, "归还动作不能被重复执行");
    }
}
