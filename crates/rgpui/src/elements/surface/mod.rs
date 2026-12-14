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

/// 像素传输函数（采样值 → 光强的非线性变换）。
///
/// 默认 [`Self::Srgb`] 覆盖普通 UI 与 SDR 视频；HDR 流要由生产者显式声明
/// [`Self::Pq`] / [`Self::Hlg`]，否则渲染器按 SDR 处理会明显偏暗。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TransferFunction {
    /// sRGB / BT.1886，SDR 的默认口径。
    #[default]
    Srgb,
    /// SMPTE ST 2084，HDR10 常用的感知量化曲线。
    Pq,
    /// ITU-R BT.2100 混合对数伽马，HLG HDR 广播常用。
    Hlg,
    /// 线性光，诊断与离屏合成使用。
    Linear,
}

/// YUV → RGB 的矩阵系数（不含 range 缩放，那部分在 [`YuvRange`]）。
///
/// 默认 [`Self::Bt709`] 是 HD 及以上的通用口径；SD（≤576 行）要显式用
/// [`Self::Bt601`]，BT.2020 的 UHD/HDR 流同理。选错矩阵是最常见的「颜色偏青/偏橙」。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum YuvMatrix {
    /// BT.601（SDTV，480i/576i）。
    Bt601,
    /// BT.709（HDTV，默认）。
    #[default]
    Bt709,
    /// BT.2020（UHD / HDR）。
    Bt2020,
}

/// YUV 采样值的取值范围。
///
/// 视频解码器默认输出 limited（16–235），渲染器若按 full（0–255）解释会灰蒙蒙；
/// 桌面采集/截图多为 full，需生产者显式声明。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum YuvRange {
    /// 电视范围（limited / broadcast）：Y 16–235、UV 16–240。
    #[default]
    Limited,
    /// 全范围（full / PC）：Y、UV 均 0–255。
    Full,
}

/// 一帧的色彩语义：矩阵系数 + 取值范围 + 传输函数。
///
/// 随帧传递而非全局配置：一条流里切到 HDR 关键帧、或叠一帧 full-range 的截图时，
/// 只有逐帧携带才能正确转换。默认口径（BT.709 / limited / sRGB）覆盖绝大多数 SDR 视频。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct YuvColorSpace {
    /// YUV → RGB 的矩阵系数。
    pub matrix: YuvMatrix,
    /// YUV 采样值范围。
    pub range: YuvRange,
    /// RGB 之后的传输函数。
    pub transfer: TransferFunction,
}

impl YuvColorSpace {
    /// 常用组合的简写。
    pub const fn new(matrix: YuvMatrix, range: YuvRange, transfer: TransferFunction) -> Self {
        Self {
            matrix,
            range,
            transfer,
        }
    }

    /// BT.601 / limited / sRGB（SD 视频）。
    pub const fn bt601() -> Self {
        Self::new(YuvMatrix::Bt601, YuvRange::Limited, TransferFunction::Srgb)
    }

    /// BT.709 / limited / sRGB（HD 视频，等价于默认值）。
    pub const fn bt709() -> Self {
        Self::new(YuvMatrix::Bt709, YuvRange::Limited, TransferFunction::Srgb)
    }

    /// BT.2020 / limited / PQ（HDR10）。
    pub const fn bt2020_pq() -> Self {
        Self::new(YuvMatrix::Bt2020, YuvRange::Limited, TransferFunction::Pq)
    }
}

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
    /// 像素格式类别。缺省 `Unknown` 时渲染器按 `format`（DXGI_FORMAT）自行判断。
    pub format_kind: SurfaceFormatKind,
    /// 色彩语义。视频解码帧应显式声明，否则按 BT.709 / limited / sRGB 处理。
    pub color_space: YuvColorSpace,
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
            format_kind: SurfaceFormatKind::Unknown,
            color_space: YuvColorSpace::default(),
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
            format_kind: SurfaceFormatKind::Unknown,
            color_space: YuvColorSpace::default(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yuv_color_space_defaults_to_bt709_limited_srgb() {
        let space = YuvColorSpace::default();
        assert_eq!(space.matrix, YuvMatrix::Bt709);
        assert_eq!(space.range, YuvRange::Limited);
        assert_eq!(space.transfer, TransferFunction::Srgb);
        assert_eq!(space, YuvColorSpace::bt709());
    }

    #[test]
    fn yuv_color_space_common_combinations_are_distinct() {
        // SD / HD / HDR 三种口径必须互不相等，否则声明就是空操作。
        assert_ne!(YuvColorSpace::bt601(), YuvColorSpace::bt709());
        assert_ne!(YuvColorSpace::bt709(), YuvColorSpace::bt2020_pq());
        let hdr = YuvColorSpace::bt2020_pq();
        assert_eq!(hdr.matrix, YuvMatrix::Bt2020);
        assert_eq!(hdr.range, YuvRange::Limited);
        assert_eq!(hdr.transfer, TransferFunction::Pq);
    }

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
}
