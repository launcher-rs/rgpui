//! 外部表面元素：把不属于本进程渲染的帧贴进窗口。
//!
//! 平台句柄各不相同（macOS CoreVideo、Linux dma-buf、Windows D3D12 共享纹理），
//! 上层统一用 [`SurfaceSource`]；渲染器负责把句柄导入成纹理。
//! 帧什么时候可以复用由 [`SurfaceFramePool`] 的租约管理，生产者只需实现
//! [`SurfaceProducer`]，因此「只有帧、没有播放控制」的 3D 视口 / 截图也能复用同一套元素。

mod frame_pool;
mod input;
mod playback;
mod producer;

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
        }
    }

    /// 平面数量。
    pub fn plane_count(&self) -> usize {
        self.planes.len()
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
    pub fence_value: u64,
    /// `handle` 的解释方式：false = legacy DXGI 共享句柄（跨设备导入）；
    /// true = 纹理已在渲染器设备上，`handle` 是 `ID3D11Texture2D` 的
    /// IUnknown 指针（走同设备快路径，省掉 `OpenSharedResource`）。
    pub local_texture: bool,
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
            local_texture: false,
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
            local_texture: true,
        }
    }

    /// 这帧是否走同设备快路径（`handle` 为 IUnknown 指针而非共享句柄）。
    pub fn is_local_texture(&self) -> bool {
        self.local_texture
    }

    /// 加上显式同步的 fence 值。
    pub fn with_fence(mut self, fence_value: u64) -> Self {
        self.fence_value = fence_value;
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
            #[cfg(target_os = "windows")]
            SurfaceSource::SharedTexture(frame) => Some(frame.size),
            // 单变体平台（macOS）上这个兜底分支不可达，但三端要共用同一份 match。
            #[allow(unreachable_patterns)] // 平台变体数量随 cfg 变化，兜底分支只在部分目标不可达
            _ => None,
        }
    }

    /// 当前渲染后端是否已接入这条句柄路径。
    ///
    /// macOS（CoreVideo）与 Windows（D3D11 `OpenSharedResource`）已接入；
    /// Linux 的 dma-buf 导入路径还在接（见 TODO S3）。调用方可以据此决定
    /// 「没有画面时退回占位图」还是「继续显示上一帧」。
    pub fn is_renderable(&self) -> bool {
        match self {
            #[cfg(target_os = "macos")]
            SurfaceSource::CoreVideo(_) => true,
            #[cfg(target_os = "windows")]
            SurfaceSource::SharedTexture(_) => true,
            #[allow(unreachable_patterns)] // 平台变体数量随 cfg 变化，兜底分支只在部分目标不可达
            _ => false,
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
}

/// 创建一个新的 surface 元素。
pub fn surface(source: impl Into<SurfaceSource>) -> Surface {
    Surface {
        source: source.into(),
        object_fit: ObjectFit::Contain,
        style: Default::default(),
    }
}

impl Surface {
    /// 设置图像的对象适配方式。
    pub fn object_fit(mut self, object_fit: ObjectFit) -> Self {
        self.object_fit = object_fit;
        self
    }

    /// 由生产者直接构造：`None` 表示这一帧没有新画面，调用方沿用上一次的元素。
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
