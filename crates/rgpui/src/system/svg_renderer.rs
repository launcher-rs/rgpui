//! SVG 渲染器：加载并光栅化 SVG 资源为位图。

use crate::{AssetSource, DevicePixels, RenderImage, Result, SharedString, Size};
#[cfg(feature = "svg")]
use crate::{IsZero, swap_rgba_pa_to_bgra};
#[cfg(feature = "svg")]
use icu_properties::{CodePointSetData, props::EmojiPresentation};
#[cfg(feature = "svg")]
use image::Frame;
#[cfg(feature = "svg")]
use resvg::tiny_skia::Pixmap;
#[cfg(feature = "svg")]
use smallvec::SmallVec;
#[cfg(feature = "svg")]
use std::sync::{LazyLock, OnceLock};
use std::{hash::Hash, sync::Arc};

/// 内部不变量：值为 `None` 说明前提被破坏（位图尺寸与缓冲长度一致），必须立刻暴露。
///
/// 统一走这里而不是散落的 `unwrap`：语义与原先一致（同样 panic），但把「这是不变量
/// 断言」的意图写进调用点，模块级 `deny` 仍能拦住随手写的 unwrap。
#[inline]
#[allow(clippy::panic)] // 不变量断言：前提被破坏必须立刻暴露
#[cfg(feature = "svg")]
fn invariant<T>(value: Option<T>, message: &str) -> T {
    match value {
        Some(value) => value,
        None => panic!("{message}"),
    }
}

#[cfg(all(feature = "svg", target_os = "macos"))]
const EMOJI_FONT_FAMILIES: &[&str] = &["Apple Color Emoji", ".AppleColorEmojiUI"];

#[cfg(all(feature = "svg", target_os = "windows"))]
const EMOJI_FONT_FAMILIES: &[&str] = &["Segoe UI Emoji", "Segoe UI Symbol"];

#[cfg(all(feature = "svg", any(target_os = "linux", target_os = "freebsd")))]
const EMOJI_FONT_FAMILIES: &[&str] = &[
    "Noto Color Emoji",
    "Emoji One",
    "Twitter Color Emoji",
    "JoyPixels",
];

#[cfg(all(
    feature = "svg",
    not(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "linux",
        target_os = "freebsd",
    ))
))]
const EMOJI_FONT_FAMILIES: &[&str] = &[];

#[cfg(feature = "svg")]
fn is_emoji_presentation(c: char) -> bool {
    // 用 Unicode Emoji_Presentation 属性直接查表：不再为单个码点编译正则，
    // 也覆盖 regex Unicode 表偏旧时漏掉的新 emoji。
    CodePointSetData::new::<EmojiPresentation>().contains(c)
}

#[cfg(feature = "svg")]
fn font_has_char(db: &usvg::fontdb::Database, id: usvg::fontdb::ID, ch: char) -> bool {
    db.with_face_data(id, |font_data, face_index| {
        ttf_parser::Face::parse(font_data, face_index)
            .ok()
            .and_then(|face| face.glyph_index(ch))
            .is_some()
    })
    .unwrap_or(false)
}

#[cfg(feature = "svg")]
fn select_emoji_font(
    ch: char,
    fonts: &[usvg::fontdb::ID],
    db: &usvg::fontdb::Database,
    families: &[&str],
) -> Option<usvg::fontdb::ID> {
    for family_name in families {
        let query = usvg::fontdb::Query {
            families: &[usvg::fontdb::Family::Name(family_name)],
            weight: usvg::fontdb::Weight(400),
            stretch: usvg::fontdb::Stretch::Normal,
            style: usvg::fontdb::Style::Normal,
        };

        let Some(id) = db.query(&query) else {
            continue;
        };

        if fonts.contains(&id) || !font_has_char(db, id, ch) {
            continue;
        }

        return Some(id);
    }

    None
}

/// 渲染 SVG 时，我们以两倍大小渲染以获得更高质量的结果。
pub const SMOOTH_SVG_SCALE_FACTOR: f32 = 2.;

/// SVG 渲染参数，用作精灵图集的缓存键。
#[derive(Clone, PartialEq, Hash, Eq)]
pub struct RenderSvgParams {
    /// SVG 资源路径。
    pub path: SharedString,
    /// 渲染目标尺寸（设备像素）。
    pub size: Size<DevicePixels>,
}

#[derive(Clone)]
/// 包含渲染 SVG 所需一切的结构体。
pub struct SvgRenderer {
    #[cfg(feature = "svg")]
    asset_source: Arc<dyn AssetSource>,
    #[cfg(feature = "svg")]
    usvg_options: Arc<usvg::Options<'static>>,
}

/// SVG 渲染错误类型。
///
/// 开启 `svg` 时是 `usvg::Error`；关闭时退化为 `std::io::Error`，这样调用方的
/// `map_err(Into::into)` 在两种 feature 下都能编译（两个错误类型都能转成
/// `ImageCacheError` 与 `anyhow::Error`），关闭时实际返回一个说明性的错误。
#[cfg(feature = "svg")]
pub type SvgRenderError = usvg::Error;
/// 关闭 `svg` 时的占位错误类型（见 `SvgRenderError` 的开启侧文档）。
#[cfg(not(feature = "svg"))]
pub type SvgRenderError = std::io::Error;

/// SVG 的渲染尺寸。
pub enum SvgSize {
    /// 以设备像素为单位的绝对尺寸。
    Size(Size<DevicePixels>),
    /// 应用于 SVG 提供尺寸的缩放因子。
    ScaleFactor(f32),
}

#[cfg(feature = "svg")]
impl SvgRenderer {
    /// 使用提供的资产源创建新的 SVG 渲染器。
    pub fn new(asset_source: Arc<dyn AssetSource>) -> Self {
        static SYSTEM_FONT_DB: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
            let mut db = usvg::fontdb::Database::new();
            db.load_system_fonts();
            Arc::new(db)
        });

        // Build the enriched font DB lazily on first SVG render rather than
        // eagerly at construction time. This avoids the expensive deep-clone
        // of the system font database for code paths that never render SVGs
        // (e.g. tests).
        let enriched_fontdb: Arc<OnceLock<Arc<usvg::fontdb::Database>>> = Arc::new(OnceLock::new());

        let default_font_resolver = usvg::FontResolver::default_font_selector();
        let font_resolver = Box::new({
            let asset_source = asset_source.clone();
            move |font: &usvg::Font, db: &mut Arc<usvg::fontdb::Database>| {
                if db.is_empty() {
                    let fontdb = enriched_fontdb.get_or_init(|| {
                        let mut db = (**SYSTEM_FONT_DB).clone();
                        load_bundled_fonts(&*asset_source, &mut db);
                        fix_generic_font_families(&mut db);
                        Arc::new(db)
                    });
                    *db = fontdb.clone();
                }
                if let Some(id) = default_font_resolver(font, db) {
                    return Some(id);
                }
                // fontdb doesn't recognize CSS system font keywords like "system-ui"
                // or "ui-sans-serif", so fall back to sans-serif before any face.
                let sans_query = usvg::fontdb::Query {
                    families: &[usvg::fontdb::Family::SansSerif],
                    ..Default::default()
                };
                db.query(&sans_query)
                    .or_else(|| db.faces().next().map(|f| f.id))
            }
        });
        let default_fallback_selection = usvg::FontResolver::default_fallback_selector();
        let fallback_selection = Box::new(
            move |ch: char, fonts: &[usvg::fontdb::ID], db: &mut Arc<usvg::fontdb::Database>| {
                if is_emoji_presentation(ch) {
                    if let Some(id) = select_emoji_font(ch, fonts, db.as_ref(), EMOJI_FONT_FAMILIES)
                    {
                        return Some(id);
                    }
                }

                default_fallback_selection(ch, fonts, db)
            },
        );
        let options = usvg::Options {
            font_resolver: usvg::FontResolver {
                select_font: font_resolver,
                select_fallback: fallback_selection,
            },
            ..Default::default()
        };
        Self {
            asset_source,
            usvg_options: Arc::new(options),
        }
    }

    /// 将给定的字节渲染到图像缓冲区。
    pub fn render_single_frame(
        &self,
        bytes: &[u8],
        scale_factor: f32,
    ) -> Result<Arc<RenderImage>, SvgRenderError> {
        self.render_pixmap(
            bytes,
            SvgSize::ScaleFactor(scale_factor * SMOOTH_SVG_SCALE_FACTOR),
        )
        .map(|pixmap| {
            // 位图尺寸与缓冲长度一致，from_raw 必成功
            let mut buffer = invariant(
                image::ImageBuffer::from_raw(pixmap.width(), pixmap.height(), pixmap.take()),
                "SVG 位图：尺寸与缓冲长度一致",
            );

            for pixel in buffer.chunks_exact_mut(4) {
                swap_rgba_pa_to_bgra(pixel);
            }

            let mut image = RenderImage::new(SmallVec::from_const([Frame::new(buffer)]));
            image.scale_factor = SMOOTH_SVG_SCALE_FACTOR;
            Arc::new(image)
        })
    }

    pub(crate) fn render_alpha_mask(
        &self,
        params: &RenderSvgParams,
        bytes: Option<&[u8]>,
    ) -> Result<Option<(Size<DevicePixels>, Vec<u8>)>> {
        anyhow::ensure!(!params.size.is_zero(), "can't render at a zero size");

        let render_pixmap = |bytes| {
            let pixmap = self.render_pixmap(bytes, SvgSize::Size(params.size))?;

            // Convert the pixmap's pixels into an alpha mask.
            let size = Size::new(
                DevicePixels(pixmap.width() as i32),
                DevicePixels(pixmap.height() as i32),
            );
            let alpha_mask = pixmap
                .pixels()
                .iter()
                .map(|p| p.alpha())
                .collect::<Vec<_>>();

            Ok(Some((size, alpha_mask)))
        };

        if let Some(bytes) = bytes {
            render_pixmap(bytes)
        } else if let Some(bytes) = self.asset_source.load(&params.path)? {
            render_pixmap(&bytes)
        } else {
            Ok(None)
        }
    }

    fn render_pixmap(&self, bytes: &[u8], size: SvgSize) -> Result<Pixmap, usvg::Error> {
        let tree = usvg::Tree::from_data(bytes, &self.usvg_options)?;
        let svg_size = tree.size();
        let scale = match size {
            SvgSize::Size(size) => size.width.0 as f32 / svg_size.width(),
            SvgSize::ScaleFactor(scale) => scale,
        };

        // Render the SVG to a pixmap with the specified width and height.
        let mut pixmap = resvg::tiny_skia::Pixmap::new(
            (svg_size.width() * scale) as u32,
            (svg_size.height() * scale) as u32,
        )
        .ok_or(usvg::Error::InvalidSize)?;

        let transform = resvg::tiny_skia::Transform::from_scale(scale, scale);

        resvg::render(&tree, transform, &mut pixmap.as_mut());

        Ok(pixmap)
    }
}

/// `svg` feature 关闭时的轻量替身：保留 API 形状，但不光栅化任何内容。
///
/// - `render_single_frame` 返回说明性错误，调用方 `.ok()` 或 `map_err(Into::into)` 均可照常工作；
/// - `render_alpha_mask` 返回 `Ok(None)`，窗口绘制路径会跳过该 sprite，不会 panic。
#[cfg(not(feature = "svg"))]
impl SvgRenderer {
    /// 使用提供的资产源创建渲染器（关闭 svg 时不保留任何状态）。
    pub fn new(_asset_source: Arc<dyn AssetSource>) -> Self {
        Self {}
    }

    /// 未启用 `svg` feature，无法渲染 SVG。
    pub fn render_single_frame(
        &self,
        _bytes: &[u8],
        _scale_factor: f32,
    ) -> Result<Arc<RenderImage>, SvgRenderError> {
        Err(std::io::Error::other(
            "SVG rendering is disabled: enable the `rgpui/svg` feature",
        ))
    }

    /// 未启用 `svg` feature，无可用的 alpha mask。
    pub(crate) fn render_alpha_mask(
        &self,
        _params: &RenderSvgParams,
        _bytes: Option<&[u8]>,
    ) -> Result<Option<(Size<DevicePixels>, Vec<u8>)>> {
        Ok(None)
    }
}

#[cfg(feature = "svg")]
fn load_bundled_fonts(asset_source: &dyn AssetSource, db: &mut usvg::fontdb::Database) {
    let font_paths = [
        "fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf",
        "fonts/lilex/Lilex-Regular.ttf",
    ];
    for path in font_paths {
        match asset_source.load(path) {
            Ok(Some(data)) => db.load_font_data(data.into_owned()),
            Ok(None) => log::warn!("Bundled font not found: {path}"),
            Err(error) => log::warn!("Failed to load bundled font {path}: {error}"),
        }
    }
}

// fontdb defaults generic families to Microsoft fonts ("Arial", "Times New Roman")
// which aren't installed on most Linux systems. fontconfig normally overrides these,
// but when it fails the defaults remain and all generic family queries return None.
#[cfg(feature = "svg")]
fn fix_generic_font_families(db: &mut usvg::fontdb::Database) {
    use usvg::fontdb::{Family, Query};

    let families_and_fallbacks: &[(Family<'_>, &str)] = &[
        (Family::SansSerif, "IBM Plex Sans"),
        // No serif font bundled; use sans-serif as best available fallback.
        (Family::Serif, "IBM Plex Sans"),
        (Family::Monospace, "Lilex"),
        (Family::Cursive, "IBM Plex Sans"),
        (Family::Fantasy, "IBM Plex Sans"),
    ];

    for (family, fallback_name) in families_and_fallbacks {
        let query = Query {
            families: &[*family],
            ..Default::default()
        };
        if db.query(&query).is_none() {
            match family {
                Family::SansSerif => db.set_sans_serif_family(*fallback_name),
                Family::Serif => db.set_serif_family(*fallback_name),
                Family::Monospace => db.set_monospace_family(*fallback_name),
                Family::Cursive => db.set_cursive_family(*fallback_name),
                Family::Fantasy => db.set_fantasy_family(*fallback_name),
                _ => {}
            }
        }
    }
}

#[cfg(all(test, feature = "svg"))]
mod tests {
    use super::*;
    use usvg::fontdb::{Database, Family, Query};

    const IBM_PLEX_REGULAR: &[u8] =
        include_bytes!("../../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf");
    const LILEX_REGULAR: &[u8] = include_bytes!("../../../../assets/fonts/lilex/Lilex-Regular.ttf");

    fn db_with_bundled_fonts() -> Database {
        let mut db = Database::new();
        db.load_font_data(IBM_PLEX_REGULAR.to_vec());
        db.load_font_data(LILEX_REGULAR.to_vec());
        db
    }

    #[test]
    fn test_is_emoji_presentation() {
        let cases = [
            ("a", false),
            ("Z", false),
            ("1", false),
            ("#", false),
            ("*", false),
            ("漢", false),
            ("中", false),
            ("カ", false),
            ("©", false),
            ("♥", false),
            ("😀", true),
            ("✅", true),
            ("🇺🇸", true),
            // Unicode 14–15 引入的新 emoji：icu 属性表能识别，旧的 regex
            // Unicode 表可能漏掉（见上游 icu_properties 替换 regex 的依据）。
            ("🫠", true), // U+1FAE0 melting face
            ("🫨", true), // U+1FAE8 shaking face
            ("🪿", true), // U+1FABF goose
            ("🩵", true), // U+1FA75 light blue heart
            ("🛜", true), // U+1F6DC wireless
            ("🫧", true), // U+1FAE7 bubbles
            // SVG fallback is not cluster-aware yet
            ("©️", false),
            ("♥️", false),
            ("1️⃣", false),
        ];
        for (s, expected) in cases {
            assert_eq!(
                is_emoji_presentation(s.chars().next().unwrap()),
                expected,
                "for char {:?}",
                s
            );
        }
    }

    #[test]
    fn fix_generic_font_families_sets_all_families() {
        let mut db = db_with_bundled_fonts();
        fix_generic_font_families(&mut db);

        let families = [
            Family::SansSerif,
            Family::Serif,
            Family::Monospace,
            Family::Cursive,
            Family::Fantasy,
        ];

        for family in families {
            let query = Query {
                families: &[family],
                ..Default::default()
            };
            assert!(
                db.query(&query).is_some(),
                "Expected generic family {family:?} to resolve after fix_generic_font_families"
            );
        }
    }

    #[test]
    fn test_select_emoji_font_skips_family_without_glyph() {
        let mut db = db_with_bundled_fonts();

        let ibm_plex_sans = db
            .query(&usvg::fontdb::Query {
                families: &[usvg::fontdb::Family::Name("IBM Plex Sans")],
                weight: usvg::fontdb::Weight(400),
                stretch: usvg::fontdb::Stretch::Normal,
                style: usvg::fontdb::Style::Normal,
            })
            .unwrap();
        let lilex = db
            .query(&usvg::fontdb::Query {
                families: &[usvg::fontdb::Family::Name("Lilex")],
                weight: usvg::fontdb::Weight(400),
                stretch: usvg::fontdb::Stretch::Normal,
                style: usvg::fontdb::Style::Normal,
            })
            .unwrap();
        let selected = select_emoji_font('│', &[], &db, &["IBM Plex Sans", "Lilex"]).unwrap();

        assert_eq!(selected, lilex);
        assert!(!font_has_char(&db, ibm_plex_sans, '│'));
        assert!(font_has_char(&db, selected, '│'));
    }

    #[test]
    fn fix_generic_font_families_monospace_resolves_to_lilex() {
        let mut db = db_with_bundled_fonts();
        fix_generic_font_families(&mut db);

        let query = Query {
            families: &[Family::Monospace],
            ..Default::default()
        };
        let id = db.query(&query).expect("Monospace should resolve");
        let face = db.face(id).expect("Face should exist");
        assert!(
            face.families.iter().any(|(name, _)| name.contains("Lilex")),
            "Monospace should map to Lilex, got {:?}",
            face.families
        );
    }
}
