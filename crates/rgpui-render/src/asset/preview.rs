//! 按资源键与内容识别并解析资源，生成开发者预览摘要。
//!
//! 覆盖 Lottie JSON、图集清单、Tiled 地图（TMJ/TMX）与 SDF 字体（TTF/OTF），
//! 其余资源按原始字节保留；摘要行可直接用于 HUD 或资源预览器显示。

use crate::lottie::LottieComposition;
use crate::play::{TileMap, TileOrientation};
use crate::sprite::AtlasManifest;
use crate::text::SdfFont;
use crate::texture::Ktx2Reader;

use super::reader::{AssetChecksum, AssetError, AssetKey, AssetVersion};
use super::server::AssetEntry;

/// 资源种类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetKind {
    /// 未识别的原始字节。
    Raw,
    /// Lottie 动画合成。
    Lottie,
    /// 精灵图集清单 JSON。
    AtlasManifest,
    /// Tiled 瓦片地图（TMJ / TMX）。
    TileMap,
    /// TrueType / OpenType 字体。
    Font,
    /// KTX2 压缩纹理。
    Ktx2,
}

impl AssetKind {
    /// 根据资源键扩展名与内容嗅探资源种类。
    pub fn detect(key: &AssetKey, bytes: &[u8]) -> Self {
        if bytes.starts_with(&[
            0xAB, b'K', b'T', b'X', b' ', b'2', b'0', 0xBB, b'\r', b'\n', 0x1A, b'\n',
        ]) {
            return Self::Ktx2;
        }
        let ext = key.extension().unwrap_or("").to_ascii_lowercase();
        match ext.as_str() {
            "ktx2" => return Self::Ktx2,
            "ttf" | "otf" => return Self::Font,
            "tmx" => return Self::TileMap,
            "tmj" => return Self::TileMap,
            "lottie" => return Self::Lottie,
            "atlas" => return Self::AtlasManifest,
            _ => {}
        }
        let text = String::from_utf8_lossy(bytes);
        let trimmed = text.trim_start();
        if trimmed.starts_with("<map") || trimmed.starts_with("<?xml") && text.contains("<map") {
            return Self::TileMap;
        }
        if trimmed.starts_with('{') {
            // 三类 JSON 通过特征键区分，避免依赖文件命名约定。
            if text.contains("\"layers\"") && (text.contains("\"fr\"") || text.contains("\"ip\"")) {
                return Self::Lottie;
            }
            if text.contains("\"regions\"") && text.contains("\"width\"") {
                return Self::AtlasManifest;
            }
            if text.contains("\"tilesets\"") && text.contains("\"layers\"") {
                return Self::TileMap;
            }
        }
        Self::Raw
    }

    /// 种类的中文展示名。
    pub fn label(self) -> &'static str {
        match self {
            Self::Raw => "原始字节",
            Self::Lottie => "Lottie 动画",
            Self::AtlasManifest => "图集清单",
            Self::TileMap => "瓦片地图",
            Self::Font => "字体",
            Self::Ktx2 => "KTX2 纹理",
        }
    }
}

/// 解析后的资源值。
pub enum AssetValue {
    /// 原始字节。
    Raw(Vec<u8>),
    /// Lottie 合成。
    Lottie(LottieComposition),
    /// 图集清单。
    Atlas(AtlasManifest),
    /// Tiled 地图。
    TileMap(TileMap),
    /// SDF 字体。
    Font(SdfFont),
    /// KTX2 压缩纹理。
    Ktx2(Ktx2Reader),
}

impl AssetValue {
    /// 返回资源种类。
    pub fn kind(&self) -> AssetKind {
        match self {
            Self::Raw(_) => AssetKind::Raw,
            Self::Lottie(_) => AssetKind::Lottie,
            Self::Atlas(_) => AssetKind::AtlasManifest,
            Self::TileMap(_) => AssetKind::TileMap,
            Self::Font(_) => AssetKind::Font,
            Self::Ktx2(_) => AssetKind::Ktx2,
        }
    }
}

/// 资源预览摘要（确定性、可直接渲染到 HUD）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetSummary {
    /// 资源键。
    pub key: AssetKey,
    /// 资源种类。
    pub kind: AssetKind,
    /// 缓存版本号。
    pub version: AssetVersion,
    /// 内容校验和。
    pub checksum: AssetChecksum,
    /// 字节长度。
    pub bytes: usize,
    /// 摘要行（首行为种类与键名）。
    pub lines: Vec<String>,
}

/// 按种类解析资源字节。
pub fn parse_asset(key: &AssetKey, bytes: &[u8]) -> Result<AssetValue, AssetError> {
    match AssetKind::detect(key, bytes) {
        AssetKind::Raw => Ok(AssetValue::Raw(bytes.to_vec())),
        AssetKind::Lottie => {
            let text = std::str::from_utf8(bytes)
                .map_err(|err| AssetError::Parse(format!("Lottie 非 UTF-8：{err}")))?;
            LottieComposition::from_json(text)
                .map(AssetValue::Lottie)
                .map_err(|err| AssetError::Parse(format!("Lottie：{err}")))
        }
        AssetKind::AtlasManifest => {
            let text = std::str::from_utf8(bytes)
                .map_err(|err| AssetError::Parse(format!("图集清单非 UTF-8：{err}")))?;
            AtlasManifest::from_json(text)
                .map(AssetValue::Atlas)
                .map_err(|err| AssetError::Parse(format!("图集清单：{err}")))
        }
        AssetKind::TileMap => {
            let text = std::str::from_utf8(bytes)
                .map_err(|err| AssetError::Parse(format!("地图非 UTF-8：{err}")))?;
            let trimmed = text.trim_start();
            let map = if trimmed.starts_with('<') {
                TileMap::from_tmx(text)
            } else {
                TileMap::from_json(text)
            }
            .map_err(|err| AssetError::Parse(format!("Tiled 地图：{err}")))?;
            Ok(AssetValue::TileMap(map))
        }
        AssetKind::Font => SdfFont::from_bytes(bytes, 0)
            .map(AssetValue::Font)
            .map_err(|err| AssetError::Parse(format!("字体：{err}"))),
        AssetKind::Ktx2 => Ktx2Reader::from_bytes(bytes.to_vec())
            .map(AssetValue::Ktx2)
            .map_err(|err| AssetError::Parse(format!("KTX2：{err}"))),
    }
}

/// 由缓存条目生成解析值与预览摘要。
pub fn preview_entry(
    key: &AssetKey,
    entry: &AssetEntry,
) -> Result<(AssetValue, AssetSummary), AssetError> {
    let value = parse_asset(key, &entry.bytes)?;
    let lines = summary_lines(key, &value);
    let summary = AssetSummary {
        key: key.clone(),
        kind: value.kind(),
        version: entry.version,
        checksum: entry.checksum,
        bytes: entry.bytes.len(),
        lines,
    };
    Ok((value, summary))
}

/// 生成人类可读的摘要行。
fn summary_lines(key: &AssetKey, value: &AssetValue) -> Vec<String> {
    let mut lines = vec![format!("{} · {}", value.kind().label(), key.as_str())];
    match value {
        AssetValue::Raw(bytes) => {
            lines.push(format!(
                "字节 {} · 校验和 {:08X}",
                bytes.len(),
                AssetChecksum::of(bytes).0
            ));
        }
        AssetValue::Lottie(comp) => {
            lines.push(format!(
                "画布 {}×{} · {} fps · 帧 {:.0}..{:.0}",
                comp.width, comp.height, comp.frame_rate, comp.in_point, comp.out_point
            ));
            lines.push(format!(
                "图层 {} · 资源 {} · 字体 {}",
                comp.layers.len(),
                comp.assets.len(),
                comp.fonts.len()
            ));
        }
        AssetValue::Atlas(manifest) => {
            lines.push(format!(
                "图集 {}×{} · 留白 {}px",
                manifest.width, manifest.height, manifest.padding
            ));
            lines.push(format!(
                "区域 {} 个 · 版本 {}",
                manifest.regions.len(),
                manifest.version
            ));
        }
        AssetValue::TileMap(map) => {
            let orientation = match map.orientation {
                TileOrientation::Orthogonal => "正交",
                TileOrientation::Isometric => "等距",
                TileOrientation::Staggered => "交错",
                TileOrientation::Hexagonal => "六边形",
            };
            lines.push(format!(
                "{orientation} · {}×{} 瓦片 · {}×{} px",
                map.width, map.height, map.tile_width, map.tile_height
            ));
            lines.push(format!(
                "图层 {} · 图块集 {}",
                map.layers.len(),
                map.tilesets.len()
            ));
        }
        AssetValue::Font(font) => {
            let metrics = font.metrics();
            lines.push(format!(
                "UPM {} · 行高 {:.2} · 升部 {:.2} · 降部 {:.2}",
                metrics.units_per_em, metrics.line_height, metrics.ascender, metrics.descender
            ));
        }
        AssetValue::Ktx2(tex) => lines.extend(tex.summary_lines()),
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset::reader::{MemoryReader, ResourceReader};
    use crate::asset::server::AssetServer;
    use std::sync::Arc;

    #[test]
    fn detect_kinds_by_content() {
        let lottie = br#"{"v":"5.7","fr":30,"ip":0,"op":60,"w":100,"h":100,"layers":[]}"#;
        let atlas = br#"{"version":1,"width":256,"height":256,"padding":2,"regions":{}}"#;
        let tmj = br#"{"orientation":"orthogonal","width":4,"height":4,"tilewidth":16,"tileheight":16,"layers":[],"tilesets":[]}"#;
        let tmx = b"<?xml version=\"1.0\"?><map orientation=\"orthogonal\" width=\"2\" height=\"2\" tilewidth=\"16\" tileheight=\"16\"></map>";
        assert_eq!(
            AssetKind::detect(&AssetKey::new("a.json"), lottie),
            AssetKind::Lottie
        );
        assert_eq!(
            AssetKind::detect(&AssetKey::new("b.json"), atlas),
            AssetKind::AtlasManifest
        );
        assert_eq!(
            AssetKind::detect(&AssetKey::new("c.json"), tmj),
            AssetKind::TileMap
        );
        assert_eq!(
            AssetKind::detect(&AssetKey::new("d.tmx"), tmx),
            AssetKind::TileMap
        );
        assert_eq!(
            AssetKind::detect(&AssetKey::new("e.bin"), b"hello"),
            AssetKind::Raw
        );
        assert_eq!(
            AssetKind::detect(
                &AssetKey::new("unknown.bin"),
                &crate::texture::ktx2::tests::rgba8_ktx2(2, 2, &[0; 16])
            ),
            AssetKind::Ktx2
        );
        assert_eq!(
            AssetKind::detect(&AssetKey::new("f.ttf"), b"junk"),
            AssetKind::Font
        );
    }

    #[test]
    fn parse_and_summarize_all_kinds() {
        let reader = MemoryReader::new();
        reader.insert(
            "a.lottie.json",
            br#"{"v":"5.7","fr":30,"ip":0,"op":60,"w":120,"h":80,"layers":[]}"#.to_vec(),
        );
        reader.insert(
            "b.atlas.json",
            br#"{"version":1,"width":256,"height":128,"padding":2,"regions":{}}"#.to_vec(),
        );
        reader.insert("c.tmj", br#"{"orientation":"orthogonal","width":3,"height":2,"tilewidth":16,"tileheight":16,"layers":[],"tilesets":[]}"#.to_vec());
        reader.insert("d.txt", b"hello".to_vec());
        let mut server = AssetServer::new(Arc::new(reader));
        for key in server.reader().keys() {
            let _ = server.load(key, None).unwrap();
        }
        assert_eq!(server.poll().len(), 4);
        let lottie = preview_entry(
            &AssetKey::new("a.lottie.json"),
            server.get(&AssetKey::new("a.lottie.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(lottie.1.kind, AssetKind::Lottie);
        assert!(lottie.1.lines[1].contains("120×80"));
        let atlas = preview_entry(
            &AssetKey::new("b.atlas.json"),
            server.get(&AssetKey::new("b.atlas.json")).unwrap(),
        )
        .unwrap();
        assert!(atlas.1.lines[1].contains("256×128"));
        let map = preview_entry(
            &AssetKey::new("c.tmj"),
            server.get(&AssetKey::new("c.tmj")).unwrap(),
        )
        .unwrap();
        assert!(map.1.lines[1].contains("3×2 瓦片"));
        let raw = preview_entry(
            &AssetKey::new("d.txt"),
            server.get(&AssetKey::new("d.txt")).unwrap(),
        )
        .unwrap();
        assert_eq!(raw.1.bytes, 5);
    }

    #[test]
    fn ktx2_decodes_through_asset_server() {
        let bytes = crate::texture::ktx2::tests::rgba8_ktx2(
            2,
            2,
            &[
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ],
        );
        let reader = MemoryReader::new();
        reader.insert("tex.ktx2", bytes);
        let mut server = AssetServer::new(Arc::new(reader));
        let key = AssetKey::new("tex.ktx2");
        let _ = server.load(key.clone(), None).unwrap();
        assert_eq!(server.poll().len(), 1);
        let (value, summary) = preview_entry(&key, server.get(&key).unwrap()).unwrap();
        assert_eq!(summary.kind, AssetKind::Ktx2);
        assert!(summary.lines[1].contains("2×2"));
        let AssetValue::Ktx2(tex) = value else {
            panic!("应解析为 KTX2 纹理");
        };
        assert_eq!(tex.rgba8_preview().unwrap().rgba[0..4], [255, 0, 0, 255]);
    }

    #[test]
    fn bc7_ktx2_decodes_through_asset_server() {
        let bytes =
            crate::texture::ktx2::tests::bc7_white_ktx2(crate::texture::Ktx2Format::Bc7Srgb);
        let reader = MemoryReader::new();
        reader.insert("bc7.ktx2", bytes);
        let mut server = AssetServer::new(Arc::new(reader));
        let key = AssetKey::new("bc7.ktx2");
        let _ = server.load(key.clone(), None).unwrap();
        assert_eq!(server.poll().len(), 1);
        let (value, summary) = preview_entry(&key, server.get(&key).unwrap()).unwrap();
        assert_eq!(summary.kind, AssetKind::Ktx2);
        assert!(summary.lines.iter().any(|line| line.contains("BC7 sRGB")));
        let AssetValue::Ktx2(tex) = value else {
            panic!("应解析为 KTX2 纹理");
        };
        assert_eq!(tex.rgba8_preview().unwrap().rgba, vec![255u8; 64]);
    }

    #[test]
    fn bc6h_ktx2_decodes_through_asset_server() {
        let bytes =
            crate::texture::ktx2::tests::bc6h_white_ktx2(crate::texture::Ktx2Format::Bc6hSfloat);
        let reader = MemoryReader::new();
        reader.insert("bc6h.ktx2", bytes);
        let mut server = AssetServer::new(Arc::new(reader));
        let key = AssetKey::new("bc6h.ktx2");
        let _ = server.load(key.clone(), None).unwrap();
        assert_eq!(server.poll().len(), 1);
        let (value, summary) = preview_entry(&key, server.get(&key).unwrap()).unwrap();
        assert_eq!(summary.kind, AssetKind::Ktx2);
        assert!(summary.lines.iter().any(|line| line.contains("BC6H SF16")));
        let AssetValue::Ktx2(tex) = value else {
            panic!("应解析为 KTX2 纹理");
        };
        // 锚点纹素 0 用索引 0 取黑色端点 0，其余纹素用索引 15 取白色端点 1。
        let mut expected = vec![0u8, 0, 0, 255];
        expected.extend_from_slice(&[255u8, 255, 255, 255].repeat(15));
        assert_eq!(tex.rgba8_preview().unwrap().rgba, expected);
    }

    #[test]
    fn astc_ktx2_decodes_through_asset_server() {
        let bytes =
            crate::texture::ktx2::tests::astc_solid_ktx2(crate::texture::Ktx2Format::Astc8x8Srgb);
        let reader = MemoryReader::new();
        reader.insert("astc.ktx2", bytes);
        let mut server = AssetServer::new(Arc::new(reader));
        let key = AssetKey::new("astc.ktx2");
        let _ = server.load(key.clone(), None).unwrap();
        assert_eq!(server.poll().len(), 1);
        let (value, summary) = preview_entry(&key, server.get(&key).unwrap()).unwrap();
        assert_eq!(summary.kind, AssetKind::Ktx2);
        assert!(
            summary
                .lines
                .iter()
                .any(|line| line.contains("ASTC 8×8 sRGB"))
        );
        let AssetValue::Ktx2(tex) = value else {
            panic!("应解析为 KTX2 纹理");
        };
        let rgba = tex.rgba8_preview().unwrap().rgba;
        assert_eq!(rgba.len(), 8 * 8 * 4);
        assert!(
            rgba.chunks_exact(4)
                .all(|px| px == [0x12, 0x56, 0x9a, 0xcd])
        );
    }

    #[test]
    fn astc_hdr_ktx2_decodes_through_asset_server() {
        let bytes = crate::texture::ktx2::tests::astc_hdr_solid_ktx2(
            crate::texture::Ktx2Format::AstcHdr(8, 8),
        );
        let reader = MemoryReader::new();
        reader.insert("astc_hdr.ktx2", bytes);
        let mut server = AssetServer::new(Arc::new(reader));
        let key = AssetKey::new("astc_hdr.ktx2");
        let _ = server.load(key.clone(), None).unwrap();
        assert_eq!(server.poll().len(), 1);
        let (value, summary) = preview_entry(&key, server.get(&key).unwrap()).unwrap();
        assert_eq!(summary.kind, AssetKind::Ktx2);
        assert!(
            summary
                .lines
                .iter()
                .any(|line| line.contains("ASTC 8×8 SFLOAT"))
        );
        let AssetValue::Ktx2(tex) = value else {
            panic!("应解析为 KTX2 纹理");
        };
        let rgba = tex.rgba8_preview().unwrap().rgba;
        assert_eq!(rgba.len(), 8 * 8 * 4);
        assert!(rgba.chunks_exact(4).all(|px| px == [128, 64, 255, 191]));
    }

    #[test]
    fn invalid_json_reports_parse_error() {
        assert!(matches!(
            parse_asset(&AssetKey::new("bad.lottie"), b"{broken"),
            Err(AssetError::Parse(_))
        ));
    }
}
