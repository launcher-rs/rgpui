use crate::{
    AnyElement, AnyImageCache, App, Asset, AssetLogger, Bounds, DefiniteLength, Element, ElementId,
    Entity, GlobalElementId, Hitbox, Image, ImageCache, ImageId, InspectorElementId,
    InteractiveElement, Interactivity, IntoElement, LayoutId, Length, ObjectFit, Pixels,
    RenderImage, Resource, SharedString, SharedUri, StyleRefinement, Styled, Task, Window, px,
};
use anyhow::Result;

use crate::rgpui_util::ResultExt;
use crate::scheduler::Instant;
use futures::Future;
use image::{
    AnimationDecoder, DynamicImage, Frame, ImageError, ImageFormat, Rgba,
    codecs::{gif::GifDecoder, webp::WebPDecoder},
};
use smallvec::SmallVec;
use std::{
    fs,
    io::{self, Cursor},
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
    str::FromStr,
    sync::Arc,
    time::Duration,
};
use thiserror::Error;

use super::{Stateful, StatefulInteractiveElement};

/// 显示加载状态前的延迟。
pub const LOADING_DELAY: Duration = Duration::from_millis(200);

#[cfg(feature = "dom-backend")]
fn dom_mime_for_path(path: &str) -> &'static str {
    let ext = path
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        _ => "application/octet-stream",
    }
}

#[cfg(feature = "dom-backend")]
fn dom_source_uri(source: &ImageSource, cx: &App) -> Option<String> {
    match source {
        ImageSource::Resource(Resource::Uri(uri)) => Some(uri.to_string()),
        ImageSource::Resource(Resource::Path(path)) => Some(path.to_string_lossy().into_owned()),
        ImageSource::Resource(Resource::Embedded(path)) => {
            let bytes = cx.asset_source().load(path.as_ref()).ok().flatten()?;
            Some(crate::components::dom_svg::bytes_data_uri(
                dom_mime_for_path(path.as_ref()),
                &bytes,
            ))
        }
        // Render/Image/Custom 只保存解码后的像素，没有可供浏览器加载的原始 URL。
        _ => None,
    }
}

/// `img()` 元素使用的资源加载器的类型别名。
///
/// 注意：这仅适用于资源，如 URL 或文件路径。
/// 自定义加载器或外部图像不会使用此资源加载器
pub type ImgResourceLoader = AssetLogger<ImageAssetLoader>;

/// 图像内容的来源。
#[derive(Clone)]
pub enum ImageSource {
    /// 图像内容将从某个资源位置加载
    Resource(Resource),
    /// 缓存的图像数据
    Render(Arc<RenderImage>),
    /// 缓存的图像数据
    Image(Arc<Image>),
    /// 要使用的自定义加载函数
    Custom(Arc<dyn Fn(&mut Window, &mut App) -> Option<Result<Arc<RenderImage>, ImageCacheError>>>),
}

fn is_uri(uri: &str) -> bool {
    url::Url::from_str(uri).is_ok()
}

impl From<SharedUri> for ImageSource {
    fn from(value: SharedUri) -> Self {
        Self::Resource(Resource::Uri(value))
    }
}

impl<'a> From<&'a str> for ImageSource {
    fn from(s: &'a str) -> Self {
        if is_uri(s) {
            Self::Resource(Resource::Uri(s.to_string().into()))
        } else {
            Self::Resource(Resource::Embedded(s.to_string().into()))
        }
    }
}

impl From<String> for ImageSource {
    fn from(s: String) -> Self {
        if is_uri(&s) {
            Self::Resource(Resource::Uri(s.into()))
        } else {
            Self::Resource(Resource::Embedded(s.into()))
        }
    }
}

impl From<SharedString> for ImageSource {
    fn from(s: SharedString) -> Self {
        s.as_ref().into()
    }
}

impl From<&Path> for ImageSource {
    fn from(value: &Path) -> Self {
        Self::Resource(value.to_path_buf().into())
    }
}

impl From<Arc<Path>> for ImageSource {
    fn from(value: Arc<Path>) -> Self {
        Self::Resource(value.into())
    }
}

impl From<PathBuf> for ImageSource {
    fn from(value: PathBuf) -> Self {
        Self::Resource(value.into())
    }
}

impl From<Arc<RenderImage>> for ImageSource {
    fn from(value: Arc<RenderImage>) -> Self {
        Self::Render(value)
    }
}

impl From<Arc<Image>> for ImageSource {
    fn from(value: Arc<Image>) -> Self {
        Self::Image(value)
    }
}

impl<F> From<F> for ImageSource
where
    F: Fn(&mut Window, &mut App) -> Option<Result<Arc<RenderImage>, ImageCacheError>> + 'static,
{
    fn from(value: F) -> Self {
        Self::Custom(Arc::new(value))
    }
}

/// 图像元素的样式。
pub struct ImageStyle {
    grayscale: bool,
    /// 反色滤镜。渲染器 shader 未覆盖此效果，因此在 CPU 侧变换像素。
    invert: bool,
    /// 怀旧色调滤镜，用于护眼/纸质阅读模式。
    sepia: bool,
    object_fit: ObjectFit,
    loading: Option<Box<dyn Fn() -> AnyElement>>,
    fallback: Option<Box<dyn Fn() -> AnyElement>>,
}

impl Default for ImageStyle {
    fn default() -> Self {
        Self {
            grayscale: false,
            invert: false,
            sepia: false,
            object_fit: ObjectFit::Contain,
            loading: None,
            fallback: None,
        }
    }
}

/// 设置图像元素的样式。
pub trait StyledImage: Sized {
    /// 从元素获取可变的 [ImageStyle]。
    fn image_style(&mut self) -> &mut ImageStyle;

    /// 设置图像以灰度显示。
    fn grayscale(mut self, grayscale: bool) -> Self {
        self.image_style().grayscale = grayscale;
        self
    }

    /// 设置图像以反色（底片）显示。
    fn invert(mut self, invert: bool) -> Self {
        self.image_style().invert = invert;
        self
    }

    /// 设置图像以怀旧色调（棕褐）显示。
    fn sepia(mut self, sepia: bool) -> Self {
        self.image_style().sepia = sepia;
        self
    }

    /// 设置图像的对象适配方式。
    fn object_fit(mut self, object_fit: ObjectFit) -> Self {
        self.image_style().object_fit = object_fit;
        self
    }

    /// 设置回退函数，当图像加载失败时调用以渲染错误视图。
    fn with_fallback(mut self, fallback: impl Fn() -> AnyElement + 'static) -> Self {
        self.image_style().fallback = Some(Box::new(fallback));
        self
    }

    /// 设置回退函数，在图像仍在加载时调用以渲染加载视图。
    fn with_loading(mut self, loading: impl Fn() -> AnyElement + 'static) -> Self {
        self.image_style().loading = Some(Box::new(loading));
        self
    }
}

impl StyledImage for Img {
    fn image_style(&mut self) -> &mut ImageStyle {
        &mut self.style
    }
}

impl StyledImage for Stateful<Img> {
    fn image_style(&mut self) -> &mut ImageStyle {
        &mut self.element.style
    }
}

/// 一个图像元素。
pub struct Img {
    interactivity: Interactivity,
    source: ImageSource,
    style: ImageStyle,
    image_cache: Option<AnyImageCache>,
}

/// 创建一个新的图像元素。
#[track_caller]
pub fn img(source: impl Into<ImageSource>) -> Img {
    Img {
        interactivity: Interactivity::new(),
        source: source.into(),
        style: ImageStyle::default(),
        image_cache: None,
    }
}

impl Img {
    /// 此 img 元素当前支持的所有格式扩展名列表
    ///
    /// 注意：`avif`/`dds`/`exr`/`ff`/`hdr`/`tga`/`tiff`/`qoi` 解码默认关闭以减体积，
    /// 需要时开启 `rgpui` 的 `image-avif`/`image-dds`/`image-exr`/`image-ff`/
    /// `image-hdr`/`image-tga`/`image-tiff`/`image-qoi` 特性按需加回。
    pub fn extensions() -> &'static [&'static str] {
        // This is the list in [image::ImageFormat::from_extension] + `svg`
        #[allow(unused_mut)]
        let mut exts = vec![
            "jpg", "jpeg", "png", "gif", "webp", "bmp", "ico", "pbm", "pam", "ppm", "pgm", "svg",
        ];
        #[cfg(feature = "image-avif")]
        exts.push("avif");
        #[cfg(feature = "image-dds")]
        exts.push("dds");
        #[cfg(feature = "image-exr")]
        exts.push("exr");
        #[cfg(feature = "image-ff")]
        exts.extend_from_slice(&["ff", "farbfeld"]);
        #[cfg(feature = "image-hdr")]
        exts.push("hdr");
        #[cfg(feature = "image-tga")]
        exts.push("tga");
        #[cfg(feature = "image-tiff")]
        exts.extend_from_slice(&["tif", "tiff"]);
        #[cfg(feature = "image-qoi")]
        exts.push("qoi");
        // Box::leak 把 Vec 泄漏为 &'static，后续调用零开销
        Box::leak(exts.into_boxed_slice())
    }

    /// 设置当前节点的图像缓存。
    ///
    /// 如果未显式提供 `image_cache`，函数将按以下方式确定图像缓存：
    ///
    /// 1. 检查当前节点的任何祖先节点是否包含 `ImageCacheElement`，如果存在则使用该祖先指定的图像缓存。
    /// 2. 如果没有祖先节点包含 `ImageCacheElement`，则使用全局图像缓存作为回退。
    ///
    /// 此机制提供了灵活的图像缓存管理方式，允许在需要时精确控制，
    /// 同时在未显式指定缓存时确保默认行为。
    #[inline]
    pub fn image_cache<I: ImageCache>(self, image_cache: &Entity<I>) -> Self {
        Self {
            image_cache: Some(image_cache.clone().into()),
            ..self
        }
    }
}

impl Deref for Stateful<Img> {
    type Target = Img;

    fn deref(&self) -> &Self::Target {
        &self.element
    }
}

impl DerefMut for Stateful<Img> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.element
    }
}

/// 帧之间的图像状态
struct ImgState {
    frame_index: usize,
    last_frame_time: Option<Instant>,
    started_loading: Option<(Instant, Task<()>)>,
    /// 反色/怀旧色调滤镜的缓存。键相同则复用同一 RenderImage，
    /// 避免每帧生成新 ImageId 导致 sprite atlas 反复上传纹理。
    filtered: Option<(ImageId, usize, bool, bool, Arc<RenderImage>)>,
}

/// 帧之间的图像布局状态
pub struct ImgLayoutState {
    frame_index: usize,
    replacement: Option<AnyElement>,
    /// 当前帧经过滤镜处理后的图像，绘制时优先使用。
    filtered_image: Option<Arc<RenderImage>>,
}

/// 在 CPU 侧应用反色/怀旧色调滤镜。
///
/// RenderImage 内部像素为 BGRA 字节序，因此按 B/G/R/A 顺序处理。
fn apply_pixel_filters(
    data: &RenderImage,
    frame_index: usize,
    invert: bool,
    sepia: bool,
) -> Option<Arc<RenderImage>> {
    if !invert && !sepia {
        return None;
    }
    let bytes = data.as_bytes(frame_index)?;
    let size = data.size(frame_index);
    let mut pixels = bytes.to_vec();
    for chunk in pixels.chunks_exact_mut(4) {
        // BGRA 字节序：chunk[0]=B, chunk[1]=G, chunk[2]=R, chunk[3]=A
        let (mut b, mut g, mut r) = (chunk[0] as f32, chunk[1] as f32, chunk[2] as f32);
        if invert {
            r = 255.0 - r;
            g = 255.0 - g;
            b = 255.0 - b;
        }
        if sepia {
            // 保留亮度的暖色映射：白底变为米黄（护眼纸色），黑字仍为深色。
            // 经典 sepia 矩阵会把白色钳到纯白，起不到护眼作用，故不用它。
            let lum = 0.299 * r + 0.587 * g + 0.114 * b;
            r = (lum * 1.07).min(255.0);
            g = (lum * 0.98).min(255.0);
            b = (lum * 0.81).min(255.0);
        }
        chunk[0] = b as u8;
        chunk[1] = g as u8;
        chunk[2] = r as u8;
    }
    let buffer = image::ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(
        size.width.0 as u32,
        size.height.0 as u32,
        pixels,
    )?;
    Some(Arc::new(RenderImage::new(SmallVec::from_elem(
        Frame::new(buffer),
        1,
    ))))
}

impl Element for Img {
    type RequestLayoutState = ImgLayoutState;
    type PrepaintState = Option<Hitbox>;

    fn id(&self) -> Option<ElementId> {
        self.interactivity.element_id.clone()
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        self.interactivity.source_location()
    }

    /// Web DOM 后端：把图片登记为 `<img>`，让浏览器负责绘制。
    ///
    /// 嵌入资源在 canvas 模式下由 AssetSource 解码，浏览器无法直接按同一路径加载，
    /// 因此这里把资源字节编码成 data URI。
    #[cfg(feature = "dom-backend")]
    fn dom(
        &self,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<crate::DomNode> {
        let src = dom_source_uri(&self.source, cx)?;
        if bounds.size.width <= px(0.0) || bounds.size.height <= px(0.0) {
            return None;
        }
        let object_fit = match self.style.object_fit {
            ObjectFit::Fill => crate::DomObjectFit::Fill,
            ObjectFit::Contain => crate::DomObjectFit::Contain,
            ObjectFit::Cover => crate::DomObjectFit::Cover,
            ObjectFit::ScaleDown => crate::DomObjectFit::ScaleDown,
            ObjectFit::None => crate::DomObjectFit::None,
        };
        let mut style = crate::DomStyle::from_bounds(bounds);
        style.object_fit = Some(object_fit);
        Some(crate::DomNode {
            kind: crate::DomNodeKind::Element {
                tag: "img",
                attrs: vec![("src".into(), src), ("draggable".into(), "false".into())],
                children: Vec::new(),
            },
            style,
            scroll_handle: None,
        })
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut layout_state = ImgLayoutState {
            frame_index: 0,
            replacement: None,
            filtered_image: None,
        };

        window.with_optional_element_state(global_id, |state, window| {
            let mut state = state.map(|state| {
                state.unwrap_or(ImgState {
                    frame_index: 0,
                    last_frame_time: None,
                    started_loading: None,
                    filtered: None,
                })
            });

            let mut frame_index = state.as_ref().map(|state| state.frame_index).unwrap_or(0);

            let layout_id = self.interactivity.request_layout(
                global_id,
                inspector_id,
                window,
                cx,
                |mut style, window, cx| {
                    let mut replacement_id = None;

                    match self.source.use_data(
                        self.image_cache
                            .clone()
                            .or_else(|| window.image_cache_stack.last().cloned()),
                        window,
                        cx,
                    ) {
                        Some(Ok(data)) => {
                            let frame_count = data.frame_count();
                            let max_frame_index = frame_count.saturating_sub(1);

                            if let Some(state) = &mut state {
                                state.frame_index = state.frame_index.min(max_frame_index);
                                if frame_count > 1 && !cx.reduce_motion() {
                                    if window.is_window_active() {
                                        let current_time = Instant::now();
                                        if let Some(last_frame_time) = state.last_frame_time {
                                            let elapsed = current_time - last_frame_time;
                                            let frame_duration =
                                                Duration::from(data.delay(state.frame_index));

                                            if elapsed >= frame_duration {
                                                state.frame_index =
                                                    (state.frame_index + 1) % frame_count;
                                                state.last_frame_time =
                                                    Some(current_time - (elapsed - frame_duration));
                                            }
                                        } else {
                                            state.last_frame_time = Some(current_time);
                                        }
                                    } else {
                                        state.last_frame_time = None;
                                    }
                                } else {
                                    state.last_frame_time = None;
                                }
                                state.started_loading = None;
                                frame_index = state.frame_index;
                            }

                            // CPU 滤镜结果缓存到跨帧状态：键相同则复用同一 RenderImage，
                            // 否则每帧生成新 ImageId 会让 sprite atlas 反复上传纹理。
                            if self.style.invert || self.style.sepia {
                                let key =
                                    (data.id, frame_index, self.style.invert, self.style.sepia);
                                let cached = state
                                    .as_ref()
                                    .and_then(|state| state.filtered.as_ref())
                                    .filter(|(id, fi, inv, sep, _)| {
                                        *id == key.0
                                            && *fi == key.1
                                            && *inv == key.2
                                            && *sep == key.3
                                    })
                                    .map(|(_, _, _, _, image)| image.clone());
                                let image = match cached {
                                    Some(image) => image,
                                    None => {
                                        let image = apply_pixel_filters(
                                            &data,
                                            frame_index,
                                            self.style.invert,
                                            self.style.sepia,
                                        )
                                        .unwrap_or_else(|| data.clone());
                                        if let Some(state) = state.as_mut() {
                                            state.filtered =
                                                Some((key.0, key.1, key.2, key.3, image.clone()));
                                        }
                                        image
                                    }
                                };
                                layout_state.filtered_image = Some(image);
                            }

                            let image_size = data.render_size(frame_index);
                            style.aspect_ratio = Some(image_size.width / image_size.height);

                            if let Length::Auto = style.size.width {
                                style.size.width = match style.size.height {
                                    Length::Definite(DefiniteLength::Absolute(abs_length)) => {
                                        let height_px = abs_length.to_pixels(window.rem_size());
                                        Length::Definite(
                                            px(image_size.width.0 * height_px.0
                                                / image_size.height.0)
                                            .into(),
                                        )
                                    }
                                    _ => Length::Definite(image_size.width.into()),
                                };
                            }

                            if let Length::Auto = style.size.height {
                                style.size.height = match style.size.width {
                                    Length::Definite(DefiniteLength::Absolute(abs_length)) => {
                                        let width_px = abs_length.to_pixels(window.rem_size());
                                        Length::Definite(
                                            px(image_size.height.0 * width_px.0
                                                / image_size.width.0)
                                            .into(),
                                        )
                                    }
                                    _ => Length::Definite(image_size.height.into()),
                                };
                            }

                            if global_id.is_some()
                                && data.frame_count() > 1
                                && window.is_window_active()
                                && !cx.reduce_motion()
                            {
                                window.request_animation_frame();
                            }
                        }
                        Some(_err) => {
                            if let Some(fallback) = self.style.fallback.as_ref() {
                                let mut element = fallback();
                                replacement_id = Some(element.request_layout(window, cx));
                                layout_state.replacement = Some(element);
                            }
                            if let Some(state) = &mut state {
                                state.started_loading = None;
                            }
                        }
                        None => {
                            if let Some(state) = &mut state {
                                if let Some((started_loading, _)) = state.started_loading {
                                    if started_loading.elapsed() > LOADING_DELAY
                                        && let Some(loading) = self.style.loading.as_ref()
                                    {
                                        let mut element = loading();
                                        replacement_id = Some(element.request_layout(window, cx));
                                        layout_state.replacement = Some(element);
                                    }
                                } else {
                                    let current_view = window.current_view();
                                    let task = window.spawn(cx, async move |cx| {
                                        cx.background_executor().timer(LOADING_DELAY).await;
                                        cx.update(move |_, cx| {
                                            cx.notify(current_view);
                                        })
                                        .ok();
                                    });
                                    state.started_loading = Some((Instant::now(), task));
                                }
                            }
                        }
                    }

                    window.request_layout(style, replacement_id, cx)
                },
            );

            layout_state.frame_index = frame_index;

            ((layout_id, layout_state), state)
        })
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.interactivity.prepaint(
            global_id,
            inspector_id,
            bounds,
            bounds.size,
            window,
            cx,
            |_, _, hitbox, window, cx| {
                if let Some(replacement) = &mut request_layout.replacement {
                    replacement.prepaint(window, cx);
                }

                hitbox
            },
        )
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout_state: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let source = self.source.clone();
        self.interactivity.paint(
            global_id,
            inspector_id,
            bounds,
            hitbox.as_ref(),
            window,
            cx,
            |style, window, cx| {
                if let Some(Ok(data)) = source.use_data(
                    self.image_cache
                        .clone()
                        .or_else(|| window.image_cache_stack.last().cloned()),
                    window,
                    cx,
                ) {
                    if data.frame_count() == 0 {
                        return;
                    }
                    // 滤镜后的图像尺寸与原图一致，仅像素不同；优先绘制滤镜结果。
                    let data = layout_state.filtered_image.clone().unwrap_or(data);
                    let new_bounds = self
                        .style
                        .object_fit
                        .get_bounds(bounds, data.size(layout_state.frame_index));
                    let corner_radii = style
                        .corner_radii
                        .to_pixels(window.rem_size())
                        .clamp_radii_for_quad_size(new_bounds.size);
                    window
                        .paint_image(
                            new_bounds,
                            corner_radii,
                            data,
                            layout_state.frame_index,
                            self.style.grayscale,
                        )
                        .log_err();
                } else if let Some(replacement) = &mut layout_state.replacement {
                    replacement.paint(window, cx);
                }
            },
        )
    }
}

impl Styled for Img {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.interactivity.base_style
    }
}

impl InteractiveElement for Img {
    fn interactivity(&mut self) -> &mut Interactivity {
        &mut self.interactivity
    }
}

impl IntoElement for Img {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl StatefulInteractiveElement for Img {}

impl ImageSource {
    pub(crate) fn use_data(
        &self,
        cache: Option<AnyImageCache>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        match self {
            ImageSource::Resource(resource) => {
                if let Some(cache) = cache {
                    cache.load(resource, window, cx)
                } else {
                    window.use_asset::<ImgResourceLoader>(resource, cx)
                }
            }
            ImageSource::Custom(loading_fn) => loading_fn(window, cx),
            ImageSource::Render(data) => Some(Ok(data.to_owned())),
            ImageSource::Image(data) => window.use_asset::<AssetLogger<ImageDecoder>>(data, cx),
        }
    }

    pub(crate) fn get_data(
        &self,
        cache: Option<AnyImageCache>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        match self {
            ImageSource::Resource(resource) => {
                if let Some(cache) = cache {
                    cache.load(resource, window, cx)
                } else {
                    window.get_asset::<ImgResourceLoader>(resource, cx)
                }
            }
            ImageSource::Custom(loading_fn) => loading_fn(window, cx),
            ImageSource::Render(data) => Some(Ok(data.to_owned())),
            ImageSource::Image(data) => window.get_asset::<AssetLogger<ImageDecoder>>(data, cx),
        }
    }

    /// 从资源系统中移除此图像源
    pub fn remove_asset(&self, cx: &mut App) {
        match self {
            ImageSource::Resource(resource) => {
                cx.remove_asset::<ImgResourceLoader>(resource);
            }
            ImageSource::Custom(_) | ImageSource::Render(_) => {}
            ImageSource::Image(data) => cx.remove_asset::<AssetLogger<ImageDecoder>>(data),
        }
    }
}

#[derive(Clone)]
enum ImageDecoder {}

impl Asset for ImageDecoder {
    type Source = Arc<Image>;
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        source: Self::Source,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move { source.to_image_data(renderer).map_err(Into::into) }
    }
}

/// RGPUI 资源系统的图像加载器
#[derive(Clone)]
pub enum ImageAssetLoader {}

impl Asset for ImageAssetLoader {
    type Source = Resource;
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        source: Self::Source,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let client = cx.http_client();
        // 这里**拿不到**窗口缩放因子：资源加载器没有 window，`Asset::load` 只给 `&mut App`，
        // 而 `App` 侧没有 scale_factor（`PlatformDisplay` 也没暴露），且同一份资源在
        // 缓存里跨窗口共享 —— 按某个窗口的 DPI 光栅化会让另一个窗口尺寸失真。
        // 实际做法是固定 2× 超采样（`SMOOTH_SVG_SCALE_FACTOR`），对 ≤2× 的屏幕都是清晰的；
        // 真正按设备像素精确缩放的路子留给渲染器采样，而不是这里。
        let svg_renderer = cx.svg_renderer();
        let asset_source = cx.asset_source().clone();
        async move {
            let bytes = match source.clone() {
                Resource::Path(uri) => fs::read(uri.as_ref())?,
                Resource::Uri(uri) => {
                    use anyhow::Context as _;
                    use futures::AsyncReadExt as _;

                    let mut response = client
                        .get(uri.as_ref(), ().into(), true)
                        .await
                        .with_context(|| format!("loading image asset from {uri:?}"))?;
                    let mut body = Vec::new();
                    response.body_mut().read_to_end(&mut body).await?;
                    if !response.status().is_success() {
                        let mut body = String::from_utf8_lossy(&body).into_owned();
                        let first_line = body.lines().next().unwrap_or("").trim_end();
                        body.truncate(first_line.len());
                        return Err(ImageCacheError::BadStatus {
                            uri,
                            status: response.status(),
                            body,
                        });
                    }
                    body
                }
                Resource::Embedded(path) => {
                    let data = asset_source.load(&path).ok().flatten();
                    if let Some(data) = data {
                        data.to_vec()
                    } else {
                        return Err(ImageCacheError::Asset(
                            format!("Embedded resource not found: {}", path).into(),
                        ));
                    }
                }
            };

            if let Ok(format) = image::guess_format(&bytes) {
                let data = match format {
                    ImageFormat::Gif => {
                        let decoder = GifDecoder::new(Cursor::new(&bytes))?;
                        let mut frames = SmallVec::new();

                        for frame in decoder.into_frames() {
                            match frame {
                                Ok(mut frame) => {
                                    // Convert from RGBA to BGRA.
                                    for pixel in frame.buffer_mut().chunks_exact_mut(4) {
                                        pixel.swap(0, 2);
                                    }
                                    frames.push(frame);
                                }
                                Err(err) => {
                                    log::debug!(
                                        "Skipping GIF frame in {source:?} due to decode error: {err}"
                                    );
                                }
                            }
                        }

                        if frames.is_empty() {
                            return Err(ImageCacheError::Other(Arc::new(anyhow::anyhow!(
                                "GIF could not be decoded: all frames failed ({source:?})"
                            ))));
                        }

                        frames
                    }
                    ImageFormat::WebP => {
                        let mut decoder = WebPDecoder::new(Cursor::new(&bytes))?;

                        if decoder.has_animation() {
                            let _ = decoder.set_background_color(Rgba([0, 0, 0, 0]));
                            let mut frames = SmallVec::new();

                            for frame in decoder.into_frames() {
                                match frame {
                                    Ok(mut frame) => {
                                        // Convert from RGBA to BGRA.
                                        for pixel in frame.buffer_mut().chunks_exact_mut(4) {
                                            pixel.swap(0, 2);
                                        }
                                        frames.push(frame);
                                    }
                                    Err(err) => {
                                        log::debug!(
                                            "Skipping WebP frame in {source:?} due to decode error: {err}"
                                        );
                                    }
                                }
                            }

                            if frames.is_empty() {
                                return Err(ImageCacheError::Other(Arc::new(anyhow::anyhow!(
                                    "WebP could not be decoded: all frames failed ({source:?})"
                                ))));
                            }

                            frames
                        } else {
                            let mut data = DynamicImage::from_decoder(decoder)?.into_rgba8();

                            // Convert from RGBA to BGRA.
                            for pixel in data.chunks_exact_mut(4) {
                                pixel.swap(0, 2);
                            }

                            SmallVec::from_elem(Frame::new(data), 1)
                        }
                    }
                    ImageFormat::Png => {
                        if let Some(frames) = crate::image_frames::decode_apng_frames(&bytes)? {
                            if frames.is_empty() {
                                return Err(ImageCacheError::Other(Arc::new(anyhow::anyhow!(
                                    "APNG could not be decoded: all frames failed ({source:?})"
                                ))));
                            }
                            frames
                        } else {
                            let mut data =
                                image::load_from_memory_with_format(&bytes, format)?.into_rgba8();

                            // Convert from RGBA to BGRA.
                            for pixel in data.chunks_exact_mut(4) {
                                pixel.swap(0, 2);
                            }

                            SmallVec::from_elem(Frame::new(data), 1)
                        }
                    }
                    _ => {
                        let mut data =
                            image::load_from_memory_with_format(&bytes, format)?.into_rgba8();

                        // Convert from RGBA to BGRA.
                        for pixel in data.chunks_exact_mut(4) {
                            pixel.swap(0, 2);
                        }

                        SmallVec::from_elem(Frame::new(data), 1)
                    }
                };

                Ok(Arc::new(RenderImage::new(data)))
            } else {
                svg_renderer
                    .render_single_frame(&bytes, 1.0)
                    .map_err(Into::into)
            }
        }
    }
}

/// 与图像缓存交互时可能发生的错误。
#[derive(Debug, Error, Clone)]
pub enum ImageCacheError {
    /// 发生了其他类型的错误
    #[error("error: {0}")]
    Other(#[from] Arc<anyhow::Error>),
    /// 从磁盘读取图像时发生的错误。
    #[error("IO error: {0}")]
    Io(Arc<std::io::Error>),
    /// 处理图像时发生的错误。
    #[error("unexpected http status for {uri}: {status}, body: {body}")]
    BadStatus {
        /// 图像的 URI。
        uri: SharedUri,
        /// HTTP 状态码。
        status: crate::http_client::StatusCode,
        /// HTTP 响应体。
        body: String,
    },
    /// 处理资源时发生的错误。
    #[error("asset error: {0}")]
    Asset(SharedString),
    /// 处理图像时发生的错误。
    #[error("image error: {0}")]
    Image(Arc<ImageError>),
    /// 处理 SVG 时发生的错误。
    #[cfg(feature = "svg")]
    #[error("svg error: {0}")]
    Usvg(Arc<usvg::Error>),
}

impl From<anyhow::Error> for ImageCacheError {
    fn from(value: anyhow::Error) -> Self {
        Self::Other(Arc::new(value))
    }
}

impl From<io::Error> for ImageCacheError {
    fn from(value: io::Error) -> Self {
        Self::Io(Arc::new(value))
    }
}

#[cfg(feature = "svg")]
impl From<usvg::Error> for ImageCacheError {
    fn from(value: usvg::Error) -> Self {
        Self::Usvg(Arc::new(value))
    }
}

impl From<image::ImageError> for ImageCacheError {
    fn from(value: image::ImageError) -> Self {
        Self::Image(Arc::new(value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ParentElement as _, TestAppContext, canvas, div, point, px, size};
    use image::{Frame, ImageBuffer, Rgba};

    const TEST_IMG_ID: &str = "test-img";

    fn test_image(frame_count: usize) -> Arc<RenderImage> {
        let frame = Frame::new(ImageBuffer::from_pixel(1, 1, Rgba([0, 0, 0, 0])));
        Arc::new(RenderImage::new(SmallVec::from_iter(
            (0..frame_count).map(|_| frame.clone()),
        )))
    }

    /// 在绘制期间覆盖兄弟 `img` 的缓存 `frame_index`。
    fn seed_frame_index(frame_index: usize) -> impl IntoElement {
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                window.with_global_id(TEST_IMG_ID.into(), |id, window| {
                    window.with_element_state::<ImgState, _>(id, |state, _| {
                        let mut state = state.expect("img state should be initialized");
                        state.frame_index = frame_index;
                        ((), state)
                    });
                });
            },
        )
    }

    #[test]
    fn pixel_filters_invert_and_sepia_bgra() {
        // 一个 1x1 的纯白像素，BGRA 字节序。
        let white = ImageBuffer::from_pixel(1, 1, Rgba([255, 255, 255, 255]));
        let image = RenderImage::new(SmallVec::from_elem(Frame::new(white), 1));

        let inverted = apply_pixel_filters(&image, 0, true, false).unwrap();
        let bytes = inverted.as_bytes(0).unwrap();
        assert_eq!(&bytes[..3], &[0, 0, 0]);
        assert_eq!(bytes[3], 255);

        let sepia = apply_pixel_filters(&image, 0, false, true).unwrap();
        let bytes = sepia.as_bytes(0).unwrap();
        // 白色经护眼映射后变为米黄底：BGRA 顺序下 R 钳到 255，G/B 依次降低，alpha 不变。
        assert_eq!(bytes[2], 255);
        assert!(bytes[0] < bytes[1] && bytes[1] < bytes[2]);
        assert_eq!(bytes[3], 255);

        // 未启用任何滤镜时返回 None，绘制侧直接使用原图。
        assert!(apply_pixel_filters(&image, 0, false, false).is_none());
    }

    #[rgpui::test]
    fn zero_frame_image_does_not_panic_on_paint(cx: &mut TestAppContext) {
        cx.add_empty_window()
            .draw(point(px(0.), px(0.)), size(px(100.), px(100.)), |_, _| {
                img(ImageSource::Render(test_image(0))).into_any_element()
            });
    }

    #[rgpui::test]
    fn stale_frame_index_is_clamped_when_image_changes(cx: &mut TestAppContext) {
        let window = cx.add_empty_window();

        // Assert that a cached frame_index from a previous multi-frame image
        // does not cause an out-of-bounds panic when the image is replaced
        // with one that has fewer frames.
        window.draw(point(px(0.), px(0.)), size(px(100.), px(100.)), |_, _| {
            div()
                .child(img(ImageSource::Render(test_image(5))).id(TEST_IMG_ID))
                .child(seed_frame_index(4))
                .into_any_element()
        });
        window.draw(point(px(0.), px(0.)), size(px(100.), px(100.)), |_, _| {
            img(ImageSource::Render(test_image(1)))
                .id(TEST_IMG_ID)
                .into_any_element()
        });
    }
}
