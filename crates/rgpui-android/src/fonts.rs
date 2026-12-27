//! Android 系统字体发现与可渲染性判断（主机可测）。
//!
//! 旧实现只硬编码读取十几个 `/system/fonts/*` 文件，并且把系统 Emoji 直接交给
//! swash：Android 13+ 的 `NotoColorEmoji.ttf` 是 COLR v1，而当前渲染栈
//! （swash 0.2）只支持 CBDT / sbix 位图与 COLR v0 图层，选中它会静默丢掉 Emoji
//! 字形。这里改为解析 `/system/etc/fonts.xml`（Android 8+ 字体配置）发现系统
//! 实际安装的字体文件，并过滤当前渲染栈无法渲染的字体。

// 主机（非 Android）只编译测试用到的纯函数，其余常量/辅助函数允许闲置。
#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use std::collections::HashSet;
use std::path::PathBuf;

use quick_xml::Reader;
use quick_xml::events::Event;

/// 系统字体配置（按分区顺序读取并合并）。
pub(crate) const FONTS_XML_PATHS: &[&str] = &[
    "/system/etc/fonts.xml",
    "/system_ext/etc/fonts.xml",
    "/product/etc/fonts.xml",
    "/vendor/etc/fonts.xml",
];

/// 系统字体目录。
pub(crate) const SYSTEM_FONTS_DIR: &str = "/system/fonts";

/// fonts.xml 缺失或未列出时的基础兜底字体（只放 Android 各版本常见的文件名）。
pub(crate) const FALLBACK_FONT_FILES: &[&str] = &[
    "Roboto-Regular.ttf",
    "Roboto-Bold.ttf",
    "Roboto-Italic.ttf",
    "Roboto-BoldItalic.ttf",
    "Roboto-Medium.ttf",
    "Roboto-Light.ttf",
    "DroidSans.ttf",
    "DroidSans-Bold.ttf",
    "DroidSansMono.ttf",
    "NotoSans-Regular.ttf",
    "NotoSans-Bold.ttf",
    "NotoSansCJK-Regular.ttc",
    "NotoSerif-Regular.ttf",
    "NotoSerif-Bold.ttf",
    "NotoColorEmojiFlags.ttf",
];

/// 解析单个 fonts.xml 中与界面/CJK 相关的 `<font>` 字体文件名。
///
/// Android 的 fonts.xml 会列出所有语言（阿拉伯、泰、印地等）的系统字体，全量加载会
/// 占用上百 MB 内存；这里只收集通用 UI 族（sans-serif 系列 / serif / monospace /
/// emoji / CJK）与中文、日文、韩文字体，兼顾中文界面与粗体等字重，同时控制启动
/// 内存占用。保持出现顺序并去重；XML 畸形时返回已解析出的部分，不抛错。
pub(crate) fn parse_font_files(xml: &str) -> Vec<String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut files = Vec::new();
    let mut family_selected = false;
    let mut in_font = false;
    let mut current = String::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(start)) if start.name().as_ref() == b"family" => {
                let mut name = None;
                let mut lang = None;
                for attribute in start.attributes().flatten() {
                    let value = attribute
                        .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                        .ok()
                        .map(|value| value.into_owned());
                    match attribute.key.as_ref() {
                        b"name" => name = value,
                        b"lang" => lang = value,
                        _ => {}
                    }
                }
                family_selected = family_is_selected(name.as_deref(), lang.as_deref());
            }
            Ok(Event::End(end)) if end.name().as_ref() == b"family" => {
                family_selected = false;
            }
            Ok(Event::Start(start)) if start.name().as_ref() == b"font" => {
                in_font = family_selected;
                current.clear();
            }
            Ok(Event::End(end)) if end.name().as_ref() == b"font" => {
                if in_font {
                    push_unique(&mut files, &current);
                }
                in_font = false;
            }
            Ok(Event::Text(text)) if in_font => {
                if let Ok(decoded) = text.decode()
                    && let Ok(unescaped) = quick_xml::escape::unescape(&decoded)
                {
                    current.push_str(&unescaped);
                }
            }
            Ok(Event::CData(data)) if in_font => {
                if let Ok(decoded) = data.decode() {
                    current.push_str(&decoded);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    files
}

/// family 是否属于界面通用族或 CJK 语言。
fn family_is_selected(name: Option<&str>, lang: Option<&str>) -> bool {
    if let Some(name) = name {
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("sans-serif")
            || lower == "serif"
            || lower == "monospace"
            || lower == "emoji"
            || lower.contains("cjk")
        {
            return true;
        }
    }
    if let Some(lang) = lang {
        if lang.split(',').any(|tag| {
            let tag = tag.trim().to_ascii_lowercase();
            tag == "zh"
                || tag.starts_with("zh-")
                || tag == "ja"
                || tag.starts_with("ja-")
                || tag == "ko"
                || tag.starts_with("ko-")
        }) {
            return true;
        }
    }
    name.is_none() && lang.is_none()
}

/// 合并多份 fonts.xml 的字体文件名与兜底列表，去重并保持顺序。
pub(crate) fn collect_font_files(xml_docs: &[String]) -> Vec<String> {
    let mut files = Vec::new();
    let mut seen = HashSet::new();
    for xml in xml_docs {
        for file in parse_font_files(xml) {
            if seen.insert(file.clone()) {
                files.push(file);
            }
        }
    }
    for file in FALLBACK_FONT_FILES {
        let file = (*file).to_owned();
        if seen.insert(file.clone()) {
            files.push(file);
        }
    }
    files
}

/// 系统字体文件的绝对路径。
pub(crate) fn font_file_path(file: &str) -> PathBuf {
    PathBuf::from(SYSTEM_FONTS_DIR).join(file)
}

/// 文件名是否像 Emoji 字体（用于判断是否已有可渲染的 Emoji 兜底）。
pub(crate) fn is_emoji_font_file(file: &str) -> bool {
    file.to_ascii_lowercase().contains("emoji")
}

fn push_unique(files: &mut Vec<String>, raw: &str) {
    let name = raw.trim();
    if name.is_empty()
        || name.starts_with('/')
        || name.contains('\\')
        || name.split('/').any(|part| part == "..")
    {
        return;
    }
    if !files.iter().any(|existing| existing == name) {
        files.push(name.to_owned());
    }
}

/// sfnt 表记录。
struct TableRecord {
    tag: [u8; 4],
    offset: usize,
    length: usize,
}

/// 解析字体文件（含 TTC 集合）的全部 face 表目录；格式不认识时返回 `None`。
fn face_table_directories(data: &[u8]) -> Option<Vec<Vec<TableRecord>>> {
    if data.len() < 12 {
        return None;
    }
    if &data[..4] == b"ttcf" {
        let num_fonts = read_u32(data, 8)? as usize;
        if num_fonts == 0 || num_fonts > 64 || data.len() < 12 + num_fonts * 4 {
            return None;
        }
        let mut faces = Vec::with_capacity(num_fonts);
        for index in 0..num_fonts {
            let offset = read_u32(data, 12 + index * 4)? as usize;
            faces.push(parse_face_tables(data, offset)?);
        }
        return Some(faces);
    }
    parse_face_tables(data, 0).map(|tables| vec![tables])
}

fn parse_face_tables(data: &[u8], offset: usize) -> Option<Vec<TableRecord>> {
    if offset.checked_add(12)? > data.len() {
        return None;
    }
    // 0x00010000 / 'OTTO' / 'true' 都是合法 sfnt 版本标记。
    let magic = &data[offset..offset + 4];
    if magic != [0, 1, 0, 0] && magic != b"OTTO" && magic != b"true" {
        return None;
    }
    let num_tables = u16::from_be_bytes([data[offset + 4], data[offset + 5]]) as usize;
    if offset.checked_add(12 + num_tables * 16)? > data.len() {
        return None;
    }
    let mut tables = Vec::with_capacity(num_tables);
    for index in 0..num_tables {
        let record = offset + 12 + index * 16;
        let tag = [
            data[record],
            data[record + 1],
            data[record + 2],
            data[record + 3],
        ];
        let table_offset = read_u32(data, record + 8)? as usize;
        let table_length = read_u32(data, record + 12)? as usize;
        // 表越界说明字体损坏，交给 fontdb 拒绝而不是在这里读越界。
        if table_offset.checked_add(table_length)? > data.len() {
            return None;
        }
        tables.push(TableRecord {
            tag,
            offset: table_offset,
            length: table_length,
        });
    }
    Some(tables)
}

fn read_u16(data: &[u8], offset: usize) -> Option<u16> {
    let bytes = data.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_be_bytes([bytes[0], bytes[1]]))
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// COLR 表是否包含 swash 的 `ColorProxy` 能读取的 v0 图层记录。
fn colr_v0_compatible(data: &[u8], table: &TableRecord) -> bool {
    if table.length < 4
        || table
            .offset
            .checked_add(4)
            .is_none_or(|end| end > data.len())
    {
        return false;
    }
    match read_u16(data, table.offset) {
        // v0：直接是 BaseGlyphRecord 数组。
        Some(0) => true,
        // v1：只有同时保留 v0 记录（numBaseGlyphRecords > 0）才能渲。
        Some(1) => read_u16(data, table.offset + 2).is_some_and(|count| count > 0),
        _ => false,
    }
}

/// 字体是否包含当前渲染栈（swash 0.2 + 文本系统）能画出的字形。
///
/// 有轮廓表（`glyf` / `CFF ` / `CFF2`）或有可渲染的彩色表（`CBDT` / `sbix` /
/// COLR v0）即视为可用；纯 COLR v1 彩色 Emoji 字体（无轮廓表）会被跳过，
/// 避免 Emoji 码点被它抢占后渲染成空白。无法识别的字体交给 fontdb 自行判断，
/// 不在这里误杀。
pub(crate) fn font_is_renderable(data: &[u8]) -> bool {
    let Some(faces) = face_table_directories(data) else {
        return true;
    };
    let mut has_outline = false;
    let mut has_color = false;
    for tables in &faces {
        for table in tables {
            match &table.tag {
                b"glyf" | b"CFF " | b"CFF2" => has_outline = true,
                b"CBDT" | b"CBLC" | b"sbix" => has_color = true,
                b"COLR" => {
                    if colr_v0_compatible(data, table) {
                        has_color = true;
                    }
                }
                _ => {}
            }
        }
    }
    has_outline || has_color
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造最小 sfnt：指定表标签与表内容。
    fn build_sfnt(tables: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let num_tables = tables.len();
        let mut data = vec![0u8; 12 + num_tables * 16];
        data[..4].copy_from_slice(&[0, 1, 0, 0]);
        data[4..6].copy_from_slice(&(num_tables as u16).to_be_bytes());
        for (index, (tag, body)) in tables.iter().enumerate() {
            while !data.len().is_multiple_of(4) {
                data.push(0);
            }
            let offset = data.len();
            data.extend_from_slice(body);
            let record = 12 + index * 16;
            data[record..record + 4].copy_from_slice(*tag);
            data[record + 8..record + 12].copy_from_slice(&(offset as u32).to_be_bytes());
            data[record + 12..record + 16].copy_from_slice(&(body.len() as u32).to_be_bytes());
        }
        data
    }

    fn colr(version: u16, base_glyph_records: u16) -> Vec<u8> {
        let mut body = vec![0u8; 16];
        body[0..2].copy_from_slice(&version.to_be_bytes());
        body[2..4].copy_from_slice(&base_glyph_records.to_be_bytes());
        body
    }

    #[test]
    fn parse_font_files_extracts_names_in_order_and_dedups() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
            <families>
                <family name="sans-serif">
                    <font weight="400" style="normal">Roboto-Regular.ttf</font>
                    <font weight="700" style="normal">Roboto-Bold.ttf</font>
                    <font weight="400" style="normal">Roboto-Regular.ttf</font>
                </family>
                <family lang="zh-Hans">
                    <font weight="400" style="normal" index="0">NotoSansCJK-Regular.ttc</font>
                </family>
                <family name="emoji">
                    <font weight="400" style="normal">NotoColorEmoji.ttf</font>
                </family>
                <alias name="sans-serif" to="Roboto" />
                <family lang="th">
                    <font weight="400" style="normal">NotoSansThai-Regular.ttf</font>
                </family>
                <family name="sans-serif-condensed">
                    <font weight="400" style="normal">RobotoCondensed-Regular.ttf</font>
                </family>
            </families>"#;
        assert_eq!(
            parse_font_files(xml),
            vec![
                "Roboto-Regular.ttf",
                "Roboto-Bold.ttf",
                "NotoSansCJK-Regular.ttc",
                "NotoColorEmoji.ttf",
                "RobotoCondensed-Regular.ttf",
            ]
        );
    }

    #[test]
    fn parse_font_files_skips_non_ui_languages() {
        let xml = r#"<families>
            <family lang="ar"><font>NotoNaskhArabic-Regular.ttf</font></family>
            <family lang="zh-Hant,zh-Hans"><font>NotoSansCJKtc-Regular.otf</font></family>
            <family lang="ja"><font>NotoSansCJKjp-Regular.otf</font></family>
        </families>"#;
        assert_eq!(
            parse_font_files(xml),
            vec!["NotoSansCJKtc-Regular.otf", "NotoSansCJKjp-Regular.otf"]
        );
    }

    #[test]
    fn parse_font_files_ignores_unsafe_or_empty_names() {
        let xml = r#"<families>
            <family><font> </font><font>../secret.ttf</font><font>/abs.ttf</font>
            <font>sub/Font.ttf</font></family>
        </families>"#;
        assert_eq!(parse_font_files(xml), vec!["sub/Font.ttf"]);
    }

    #[test]
    fn collect_font_files_merges_xml_and_fallbacks() {
        let docs = vec![
            "<families><family><font>Custom.ttf</font></family></families>".to_owned(),
            "<families><family><font>Custom.ttf</font><font>Second.ttf</font></family></families>"
                .to_owned(),
        ];
        let files = collect_font_files(&docs);
        assert_eq!(files[0], "Custom.ttf");
        assert_eq!(files[1], "Second.ttf");
        assert!(files.iter().any(|file| file == "Roboto-Regular.ttf"));
        let unique: HashSet<_> = files.iter().collect();
        assert_eq!(unique.len(), files.len());
    }

    #[test]
    fn colr_v1_without_outline_is_not_renderable() {
        let font = build_sfnt(&[(b"COLR", colr(1, 0)), (b"CPAL", vec![0; 8])]);
        assert!(!font_is_renderable(&font));
    }

    #[test]
    fn colr_v1_with_outline_or_v0_records_is_renderable() {
        let with_outline = build_sfnt(&[
            (b"COLR", colr(1, 0)),
            (b"glyf", vec![0; 4]),
            (b"loca", vec![0; 4]),
        ]);
        assert!(font_is_renderable(&with_outline));

        let colr_v0 = build_sfnt(&[(b"COLR", colr(0, 0)), (b"CPAL", vec![0; 8])]);
        assert!(font_is_renderable(&colr_v0));

        let colr_v1_v0_records = build_sfnt(&[(b"COLR", colr(1, 2)), (b"CPAL", vec![0; 8])]);
        assert!(font_is_renderable(&colr_v1_v0_records));
    }

    #[test]
    fn bitmap_emoji_fonts_are_renderable() {
        let cbdt = build_sfnt(&[(b"CBDT", vec![0; 8]), (b"CBLC", vec![0; 8])]);
        assert!(font_is_renderable(&cbdt));
        let sbix = build_sfnt(&[(b"sbix", vec![0; 8])]);
        assert!(font_is_renderable(&sbix));
    }

    #[test]
    fn ttc_faces_are_inspected() {
        let face = build_sfnt(&[(b"COLR", colr(1, 0)), (b"CPAL", vec![0; 8])]);
        let mut ttc = Vec::new();
        ttc.extend_from_slice(b"ttcf");
        ttc.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        ttc.extend_from_slice(&1u32.to_be_bytes());
        ttc.extend_from_slice(&16u32.to_be_bytes());
        ttc.extend_from_slice(&face);
        assert!(!font_is_renderable(&ttc));
    }

    #[test]
    fn unknown_font_data_is_left_to_fontdb() {
        assert!(font_is_renderable(b"not a font"));
        assert!(font_is_renderable(&[]));
    }

    #[test]
    fn emoji_font_file_detection() {
        assert!(is_emoji_font_file("NotoColorEmoji.ttf"));
        assert!(is_emoji_font_file("NotoEmoji-Regular.ttf"));
        assert!(!is_emoji_font_file("Roboto-Regular.ttf"));
    }
}
