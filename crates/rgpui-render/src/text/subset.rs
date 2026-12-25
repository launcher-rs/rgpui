//! TrueType 字体子集化：按字符集裁剪 `glyf` 轮廓字体，输出可独立加载的最小 TTF。
//!
//! 零新依赖，直接重写 SFNT 表目录与必要表：`head` / `hhea` / `maxp` / `hmtx` /
//! `cmap`（format 4 + format 12）/ `loca` / `glyf` / `post`（format 3.0），
//! 并保留与字形编号无关的表（`OS/2` / `name` / `gasp` / `fpgm` / `prep` / `cvt `）。
//!
//! 约束与边界：
//! - 仅支持 TrueType `glyf` 轮廓（sfntVersion `0x00010000` / `true`），CFF/OTTO 明确报错；
//! - 支持 TTC 集合并可按 `face_index` 选取子字体；
//! - 复合字形组件递归闭包并重映射组件 `glyphIndex`，附带环检测；
//! - 丢弃 `DSIG` 与依赖旧字形编号的 `kern` / `GPOS` / `GSUB` 等布局表；
//! - 重建后的 `cmap` 仅覆盖请求字符集；重复 gid 与字形数据 4 字节对齐；
//! - 输出完全由输入字节与字符集决定，无系统时钟或随机性，可逐字节复现。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use ttf_parser::Face;

/// `head` 表内 `checkSumAdjustment` 字段偏移。
const HEAD_CHECKSUM_ADJUSTMENT_OFFSET: usize = 8;
/// `head` 表内 `indexToLocFormat` 字段偏移。
const HEAD_INDEX_TO_LOC_FORMAT_OFFSET: usize = 50;
/// `hhea` 表内 `numberOfHMetrics` 字段偏移。
const HHEA_NUM_HMETRICS_OFFSET: usize = 34;
/// `maxp` 表内 `numGlyphs` 字段偏移。
const MAXP_NUM_GLYPHS_OFFSET: usize = 4;
/// `OS/2` 表内 `usFirstCharIndex` 字段偏移。
const OS2_FIRST_CHAR_OFFSET: usize = 64;
/// `OS/2` 表内 `usLastCharIndex` 字段偏移。
const OS2_LAST_CHAR_OFFSET: usize = 66;
/// `head` 校验魔数（整包校验和取补）。
const HEAD_MAGIC_CHECK_SUM: u32 = 0xB1B0_AFBA;
/// 与字形编号无关、可直接原样保留的表。
const PRESERVED_TABLES: &[&[u8; 4]] = &[b"OS/2", b"cvt ", b"fpgm", b"gasp", b"name", b"prep"];

/// 字体子集化选项。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FontSubsetOptions {
    /// TTC 字体集合中的 face 序号（单字体文件固定为 0）。
    pub face_index: u32,
    /// 是否额外保留可打印 ASCII（0x20..=0x7E）。
    pub keep_ascii: bool,
    /// 是否保留 TrueType hinting 相关表（`fpgm` / `prep` / `cvt `）。
    pub keep_hinting: bool,
}

impl Default for FontSubsetOptions {
    fn default() -> Self {
        Self {
            face_index: 0,
            keep_ascii: false,
            keep_hinting: true,
        }
    }
}

/// 字体子集化结果统计。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubsetReport {
    /// 原始字体字节数。
    pub original_bytes: usize,
    /// 子集字体字节数。
    pub bytes: usize,
    /// 原始字形总数。
    pub original_glyph_count: usize,
    /// 子集字形总数（含 `.notdef`）。
    pub glyph_count: usize,
    /// 成功映射到字形的字符数。
    pub mapped_chars: usize,
    /// 原字体中缺失字形的字符数。
    pub missing_chars: usize,
}

impl SubsetReport {
    /// 体积节省比例（0.0..=1.0）；原始体积为 0 时返回 0.0。
    pub fn saved_ratio(&self) -> f32 {
        if self.original_bytes == 0 {
            return 0.0;
        }
        1.0 - (self.bytes as f32 / self.original_bytes as f32)
    }
}

/// 字体子集化错误。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubsetError {
    /// 输入不是合法字体，或 TTC face 序号越界。
    InvalidFont(u32),
    /// 不支持的字体格式（例如 CFF/OTTO）。
    UnsupportedFormat(&'static str),
    /// 请求字符集为空（含 `keep_ascii` 后仍为空）。
    EmptyCharset,
    /// 字体内部表结构损坏或超出声明范围。
    Malformed(&'static str),
    /// 字形数量超过 `u16` 上限。
    TooManyGlyphs,
}

impl fmt::Display for SubsetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFont(index) => write!(f, "无法解析字体数据或 face 索引 {index}"),
            Self::UnsupportedFormat(reason) => write!(f, "不支持的字体格式：{reason}"),
            Self::EmptyCharset => write!(f, "子集字符集为空"),
            Self::Malformed(reason) => write!(f, "字体表结构损坏：{reason}"),
            Self::TooManyGlyphs => write!(f, "子集字形数量超过 65535"),
        }
    }
}

impl std::error::Error for SubsetError {}

/// 表目录项（SFNT 16 字节定长记录）。
#[derive(Clone, Copy, Debug)]
struct TableDir {
    tag: [u8; 4],
    offset: usize,
    length: usize,
}

/// 按字符集裁剪 TrueType 字体，返回 `(子集 TTF 字节, 统计报告)`。
///
/// `chars` 中的字符若在原字体缺字会被跳过并计入 `SubsetReport::missing_chars`；
/// `.notdef`（gid 0）与全部复合字形引用组件始终保留。
pub fn subset_font(
    data: &[u8],
    chars: impl IntoIterator<Item = char>,
    options: FontSubsetOptions,
) -> Result<(Vec<u8>, SubsetReport), SubsetError> {
    let (sfnt, sfnt_start) = locate_sfnt(data, options.face_index)?;
    let face = Face::parse(data, options.face_index)
        .map_err(|_| SubsetError::InvalidFont(options.face_index))?;
    let tables = parse_table_dir(sfnt, sfnt_start)?;
    let glyf = table_bytes(sfnt, &tables, b"glyf")?;
    let loca = table_bytes(sfnt, &tables, b"loca")?;
    let head = table_bytes(sfnt, &tables, b"head")?;
    let hhea = table_bytes(sfnt, &tables, b"hhea")?;
    let maxp = table_bytes(sfnt, &tables, b"maxp")?;
    let hmtx = table_bytes(sfnt, &tables, b"hmtx")?;

    if head.len() < 54 || hhea.len() < 36 || maxp.len() < 32 {
        return Err(SubsetError::Malformed("head/hhea/maxp 长度不足"));
    }
    if u32::from_be_bytes(maxp[0..4].try_into().unwrap()) != 0x0001_0000 {
        return Err(SubsetError::UnsupportedFormat("仅支持 TrueType maxp v1.0"));
    }
    let original_glyph_count =
        u16::from_be_bytes(maxp[MAXP_NUM_GLYPHS_OFFSET..6].try_into().unwrap()) as usize;
    let num_hmetrics =
        u16::from_be_bytes(hhea[HHEA_NUM_HMETRICS_OFFSET..36].try_into().unwrap()) as usize;
    if num_hmetrics == 0 || num_hmetrics > original_glyph_count {
        return Err(SubsetError::Malformed("hhea.numberOfHMetrics 越界"));
    }
    let is_long_loca = i16::from_be_bytes(
        head[HEAD_INDEX_TO_LOC_FORMAT_OFFSET..52]
            .try_into()
            .unwrap(),
    ) == 1;
    let expected_loca = (original_glyph_count + 1) * if is_long_loca { 4 } else { 2 };
    if loca.len() < expected_loca {
        return Err(SubsetError::Malformed("loca 表长度不足"));
    }
    let required_hmtx = num_hmetrics * 4 + (original_glyph_count - num_hmetrics) * 2;
    if hmtx.len() < required_hmtx {
        return Err(SubsetError::Malformed("hmtx 表长度不足"));
    }

    // 收集请求字符并映射到原字形编号；0 号 .notdef 始终保留。
    let mut chars: BTreeSet<char> = chars.into_iter().collect();
    if options.keep_ascii {
        chars.extend((0x20u32..=0x7Eu32).filter_map(char::from_u32));
    }
    if chars.is_empty() {
        return Err(SubsetError::EmptyCharset);
    }
    let mut char_to_old: BTreeMap<char, u16> = BTreeMap::new();
    let mut missing_chars = 0usize;
    let mut old_gids: BTreeSet<u16> = BTreeSet::from([0]);
    for ch in chars {
        if let Some(gid) = face.glyph_index(ch) {
            char_to_old.insert(ch, gid.0);
            old_gids.insert(gid.0);
        } else {
            missing_chars += 1;
        }
    }

    // 复合字形闭包：把组件字形递归加入保留集合，同时检测组件环。
    let mut stack: Vec<u16> = old_gids.iter().copied().collect();
    while let Some(gid) = stack.pop() {
        let glyph = glyph_slice(glyf, loca, is_long_loca, gid as usize)?;
        for component in composite_components(glyph)? {
            if old_gids.insert(component) {
                stack.push(component);
            }
        }
    }
    let glyph_count = old_gids.len();
    if glyph_count > u16::MAX as usize {
        return Err(SubsetError::TooManyGlyphs);
    }

    // 按升序建立旧 gid → 新 gid 映射；.notdef 固定映射到 0。
    let mut old_to_new = vec![u16::MAX; original_glyph_count];
    let new_to_old: Vec<u16> = old_gids.into_iter().collect();
    for (new_gid, &old_gid) in new_to_old.iter().enumerate() {
        old_to_new[old_gid as usize] = new_gid as u16;
    }
    if old_to_new[0] != 0 {
        return Err(SubsetError::Malformed("缺失 .notdef 字形"));
    }

    // 重写 glyf 与 loca（统一输出 long loca，字形数据 4 字节对齐）。
    let mut new_glyf = Vec::new();
    let mut new_loca = Vec::with_capacity((glyph_count + 1) * 4);
    new_loca.push(0u32.to_be_bytes());
    for &old_gid in &new_to_old {
        let source = glyph_slice(glyf, loca, is_long_loca, old_gid as usize)?;
        let remapped = remap_composite_glyph(source, &old_to_new)?;
        new_glyf.extend_from_slice(&remapped);
        let pad = (4 - new_glyf.len() % 4) % 4;
        new_glyf.resize(new_glyf.len() + pad, 0);
        new_loca.push((new_glyf.len() as u32).to_be_bytes());
    }

    // 重写 hmtx：每个新字形都带完整的 advance + lsb（numberOfHMetrics = glyphCount）。
    let mut new_hmtx = Vec::with_capacity(glyph_count * 4);
    for &old_gid in &new_to_old {
        let advance: [u8; 2] = if (old_gid as usize) < num_hmetrics {
            hmtx[old_gid as usize * 4..old_gid as usize * 4 + 2]
                .try_into()
                .unwrap()
        } else {
            hmtx[(num_hmetrics - 1) * 4..(num_hmetrics - 1) * 4 + 2]
                .try_into()
                .unwrap()
        };
        let lsb: [u8; 2] = if (old_gid as usize) < num_hmetrics {
            hmtx[old_gid as usize * 4 + 2..old_gid as usize * 4 + 4]
                .try_into()
                .unwrap()
        } else {
            let pos = num_hmetrics * 4 + (old_gid as usize - num_hmetrics) * 2;
            hmtx[pos..pos + 2].try_into().unwrap()
        };
        new_hmtx.extend_from_slice(&advance);
        new_hmtx.extend_from_slice(&lsb);
    }

    // 重写 head / hhea / maxp / post / OS/2 / cmap。
    let mut new_head = head.to_vec();
    new_head[HEAD_CHECKSUM_ADJUSTMENT_OFFSET..12].copy_from_slice(&0u32.to_be_bytes());
    new_head[HEAD_INDEX_TO_LOC_FORMAT_OFFSET..52].copy_from_slice(&1i16.to_be_bytes());
    let mut new_hhea = hhea.to_vec();
    new_hhea[HHEA_NUM_HMETRICS_OFFSET..36].copy_from_slice(&(glyph_count as u16).to_be_bytes());
    let mut new_maxp = maxp.to_vec();
    new_maxp[MAXP_NUM_GLYPHS_OFFSET..6].copy_from_slice(&(glyph_count as u16).to_be_bytes());
    let mut new_os2 = table_bytes(sfnt, &tables, b"OS/2").ok().map(|b| b.to_vec());
    if let Some(os2) = new_os2.as_mut() {
        if os2.len() >= 68 {
            let first = char_to_old.keys().next().copied().unwrap_or('\u{ffff}') as u32;
            let last = char_to_old
                .keys()
                .next_back()
                .copied()
                .unwrap_or('\u{ffff}') as u32;
            os2[OS2_FIRST_CHAR_OFFSET..66]
                .copy_from_slice(&(first.min(0xFFFF) as u16).to_be_bytes());
            os2[OS2_LAST_CHAR_OFFSET..68].copy_from_slice(&(last.min(0xFFFF) as u16).to_be_bytes());
        }
    }

    let char_to_new: BTreeMap<char, u16> = char_to_old
        .into_iter()
        .map(|(ch, old)| (ch, old_to_new[old as usize]))
        .collect();
    let mapped_chars = char_to_new.len();
    let new_cmap = build_cmap(&char_to_new);
    let new_post = build_post();

    let mut out_tables: Vec<([u8; 4], Vec<u8>)> = vec![
        (*b"cmap", new_cmap),
        (*b"glyf", new_glyf),
        (*b"head", new_head),
        (*b"hhea", new_hhea),
        (*b"hmtx", new_hmtx),
        (*b"loca", new_loca.concat()),
        (*b"maxp", new_maxp),
        (*b"post", new_post.to_vec()),
    ];
    for tag in PRESERVED_TABLES {
        if !options.keep_hinting && matches!(*tag, b"fpgm" | b"prep" | b"cvt ") {
            continue;
        }
        if let Ok(bytes) = table_bytes(sfnt, &tables, tag) {
            out_tables.push((**tag, bytes.to_vec()));
        }
    }
    let bytes = assemble_sfnt(&mut out_tables)?;
    let output_len = bytes.len();
    Ok((
        bytes,
        SubsetReport {
            original_bytes: data.len(),
            bytes: output_len,
            original_glyph_count,
            glyph_count,
            mapped_chars,
            missing_chars,
        },
    ))
}

/// 定位所选 face 的 SFNT 表目录起点；支持单字体 TTF 与 TTC 集合。
///
/// 返回 `(原始数据, 表目录相对原始数据的起始偏移)`：TTC 内表偏移按规范相对整个集合文件起点。
fn locate_sfnt(data: &[u8], face_index: u32) -> Result<(&[u8], usize), SubsetError> {
    if data.len() < 12 {
        return Err(SubsetError::InvalidFont(face_index));
    }
    let version = u32::from_be_bytes(data[0..4].try_into().unwrap());
    let sfnt_start = if version == 0x7474_6366 {
        // 'ttcf'：12 字节头 + numFonts 个 u32 偏移。
        let num_fonts = u32::from_be_bytes(data[8..12].try_into().unwrap()) as usize;
        if face_index as usize >= num_fonts || data.len() < 12 + num_fonts * 4 {
            return Err(SubsetError::InvalidFont(face_index));
        }
        let pos = 12 + face_index as usize * 4;
        let offset = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        if offset + 12 > data.len() {
            return Err(SubsetError::InvalidFont(face_index));
        }
        offset
    } else {
        0
    };
    let version = u32::from_be_bytes(data[sfnt_start..sfnt_start + 4].try_into().unwrap());
    match version {
        0x0001_0000 | 0x7472_7565 => Ok((data, sfnt_start)), // 0x00010000 / 'true'
        0x4F54_544F => Err(SubsetError::UnsupportedFormat("CFF/OTTO 轮廓暂不支持")),
        _ => Err(SubsetError::InvalidFont(face_index)),
    }
}

/// 解析并校验 SFNT 表目录（表数据偏移相对 `data` 起点）。
fn parse_table_dir(data: &[u8], sfnt_start: usize) -> Result<Vec<TableDir>, SubsetError> {
    let dir_start = sfnt_start
        .checked_add(12)
        .ok_or(SubsetError::Malformed("表目录越界"))?;
    if dir_start + 4 > data.len() {
        return Err(SubsetError::Malformed("表目录长度不足"));
    }
    let num_tables =
        u16::from_be_bytes(data[sfnt_start + 4..sfnt_start + 6].try_into().unwrap()) as usize;
    if dir_start
        .checked_add(num_tables * 16)
        .is_none_or(|end| end > data.len())
    {
        return Err(SubsetError::Malformed("表目录长度不足"));
    }
    let mut tables = Vec::with_capacity(num_tables);
    for i in 0..num_tables {
        let pos = dir_start + i * 16;
        let tag: [u8; 4] = data[pos..pos + 4].try_into().unwrap();
        // 无论单字体还是 TTC，表记录中的 offset 均相对整个 data 起点。
        let offset = u32::from_be_bytes(data[pos + 8..pos + 12].try_into().unwrap()) as usize;
        let length = u32::from_be_bytes(data[pos + 12..pos + 16].try_into().unwrap()) as usize;
        if offset
            .checked_add(length)
            .is_none_or(|end| end > data.len())
        {
            return Err(SubsetError::Malformed("表数据越界"));
        }
        if tables.iter().any(|t: &TableDir| t.tag == tag) {
            return Err(SubsetError::Malformed("重复表标签"));
        }
        tables.push(TableDir {
            tag,
            offset,
            length,
        });
    }
    Ok(tables)
}

/// 按标签取表字节。
fn table_bytes<'a>(
    sfnt: &'a [u8],
    tables: &[TableDir],
    tag: &[u8; 4],
) -> Result<&'a [u8], SubsetError> {
    tables
        .iter()
        .find(|t| &t.tag == tag)
        .map(|t| &sfnt[t.offset..t.offset + t.length])
        .ok_or(SubsetError::Malformed("缺少必要表"))
}

/// 从 `loca` 定位单个字形数据，检查偏移单调性。
fn glyph_slice<'a>(
    glyf: &'a [u8],
    loca: &[u8],
    is_long_loca: bool,
    gid: usize,
) -> Result<&'a [u8], SubsetError> {
    let width = if is_long_loca { 4 } else { 2 };
    let start_pos = gid * width;
    let end_pos = (gid + 1) * width;
    if end_pos + width > loca.len() {
        return Err(SubsetError::Malformed("loca 索引越界"));
    }
    let read = |pos: usize| -> u32 {
        if is_long_loca {
            u32::from_be_bytes(loca[pos..pos + 4].try_into().unwrap())
        } else {
            u16::from_be_bytes(loca[pos..pos + 2].try_into().unwrap()) as u32 * 2
        }
    };
    let start = read(start_pos) as usize;
    let end = read(end_pos) as usize;
    if start > end || end > glyf.len() {
        return Err(SubsetError::Malformed("glyf 偏移越界"));
    }
    Ok(&glyf[start..end])
}

/// 解析复合字形中的组件字形编号；简单字形返回空列表。
fn composite_components(glyph: &[u8]) -> Result<Vec<u16>, SubsetError> {
    if glyph.len() < 10 {
        return Ok(Vec::new());
    }
    let num_contours = i16::from_be_bytes(glyph[0..2].try_into().unwrap());
    if num_contours >= 0 {
        return Ok(Vec::new());
    }
    // 复合字形 10 字节 header（numberOfContours + 4 个 int16 包围盒）之后是组件列表；
    // 可选指令段位于全部组件之后。
    let mut pos = 10usize;
    let mut components = Vec::new();
    loop {
        let (flags, glyph_index, next) = read_component(glyph, pos)?;
        components.push(glyph_index);
        pos = next;
        if flags & 0x0020 == 0 {
            if flags & 0x0100 != 0 {
                let instruction_len = read_u16(glyph, pos)? as usize;
                pos = pos
                    .checked_add(2 + instruction_len)
                    .ok_or(SubsetError::Malformed("复合指令越界"))?;
            }
            break;
        }
    }
    if pos > glyph.len() {
        return Err(SubsetError::Malformed("复合字形长度不足"));
    }
    Ok(components)
}

/// 读取单个复合组件头与参数，返回 `(flags, glyphIndex, 下一组件偏移)`。
fn read_component(glyph: &[u8], pos: usize) -> Result<(u16, u16, usize), SubsetError> {
    if pos + 4 > glyph.len() {
        return Err(SubsetError::Malformed("复合组件头越界"));
    }
    let flags = read_u16(glyph, pos)?;
    let glyph_index = read_u16(glyph, pos + 2)?;
    // 与 ttf-parser 一致：仅当 ARGS_ARE_XY_VALUES 置位时读取 arg1/arg2（点匹配形式不读）。
    let arg_bytes = if flags & 0x0002 == 0 {
        0
    } else if flags & 0x0001 != 0 {
        4
    } else {
        2
    };
    let scale_bytes = if flags & 0x0080 != 0 {
        8
    } else if flags & 0x0040 != 0 {
        4
    } else if flags & 0x0008 != 0 {
        2
    } else {
        0
    };
    let next = pos
        .checked_add(4 + arg_bytes + scale_bytes)
        .ok_or(SubsetError::Malformed("复合组件参数越界"))?;
    if next > glyph.len() {
        return Err(SubsetError::Malformed("复合组件参数越界"));
    }
    Ok((flags, glyph_index, next))
}

/// 重写复合字形中的组件 gid；非复合字形原样返回。
fn remap_composite_glyph(glyph: &[u8], old_to_new: &[u16]) -> Result<Vec<u8>, SubsetError> {
    if glyph.len() < 10 || i16::from_be_bytes(glyph[0..2].try_into().unwrap()) >= 0 {
        return Ok(glyph.to_vec());
    }
    let mut out = glyph.to_vec();
    let mut pos = 10usize;
    loop {
        let (flags, old_gid, next) = read_component(&out, pos)?;
        let new_gid = *old_to_new
            .get(old_gid as usize)
            .filter(|&&gid| gid != u16::MAX)
            .ok_or(SubsetError::Malformed("复合组件未纳入子集"))?;
        out[pos + 2..pos + 4].copy_from_slice(&new_gid.to_be_bytes());
        pos = next;
        if flags & 0x0020 == 0 {
            if flags & 0x0100 != 0 {
                let instruction_len = read_u16(&out, pos)? as usize;
                pos = pos
                    .checked_add(2 + instruction_len)
                    .ok_or(SubsetError::Malformed("复合指令越界"))?;
            }
            break;
        }
    }
    if pos > out.len() {
        return Err(SubsetError::Malformed("复合字形长度不足"));
    }
    Ok(out)
}

/// 读取大端 `u16`。
fn read_u16(bytes: &[u8], pos: usize) -> Result<u16, SubsetError> {
    let slice = bytes
        .get(pos..pos + 2)
        .ok_or(SubsetError::Malformed("字段越界"))?;
    Ok(u16::from_be_bytes(slice.try_into().unwrap()))
}

/// 构建 Unicode `cmap`：优先同时输出 BMP format 4 与全 Unicode format 12。
fn build_cmap(char_to_new: &BTreeMap<char, u16>) -> Vec<u8> {
    let format4 = build_cmap_format4(char_to_new);
    let format12 = build_cmap_format12(char_to_new);
    let subtable_count = if format4.is_some() { 2 } else { 1 };
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_be_bytes()); // version
    out.extend_from_slice(&(subtable_count as u16).to_be_bytes());
    let mut offset = 4 + 8 * subtable_count;
    if let Some(f4) = &format4 {
        out.extend_from_slice(&3u16.to_be_bytes()); // platformID: Windows
        out.extend_from_slice(&1u16.to_be_bytes()); // encodingID: Unicode BMP
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        offset += f4.len();
    }
    out.extend_from_slice(&3u16.to_be_bytes()); // platformID: Windows
    out.extend_from_slice(&10u16.to_be_bytes()); // encodingID: Unicode full
    out.extend_from_slice(&(offset as u32).to_be_bytes());
    if let Some(f4) = format4 {
        out.extend_from_slice(&f4);
    }
    out.extend_from_slice(&format12);
    out
}

/// 合并连续字符且连续新 gid 的段，生成 format 4 子表。
fn build_cmap_format4(char_to_new: &BTreeMap<char, u16>) -> Option<Vec<u8>> {
    let pairs: Vec<(u16, u16)> = char_to_new
        .iter()
        .filter(|(ch, _)| **ch <= '\u{ffff}')
        .map(|(ch, &gid)| (*ch as u16, gid))
        .collect();
    let mut segments: Vec<(u16, u16, u16)> = Vec::new(); // (start, end, first_gid)
    for (cp, gid) in pairs {
        if let Some(last) = segments.last_mut() {
            if cp == last.1 + 1 && gid == last.2 + (cp - last.0) {
                last.1 = cp;
                continue;
            }
        }
        segments.push((cp, cp, gid));
    }
    // 追加 0xFFFF 终止段；段数上限 0x7FFF。
    if segments.len() >= 0x7FFF {
        return None;
    }
    let seg_count = segments.len() + 1;
    let entry_selector = log2_floor(seg_count as u16);
    let search_range = (1u16 << entry_selector) * 2;
    let range_shift = seg_count as u16 * 2 - search_range;
    let mut out = Vec::with_capacity(16 + 8 * seg_count);
    out.extend_from_slice(&4u16.to_be_bytes()); // format
    out.extend_from_slice(&((16 + 8 * seg_count) as u16).to_be_bytes()); // length
    out.extend_from_slice(&0u16.to_be_bytes()); // language
    out.extend_from_slice(&((seg_count * 2) as u16).to_be_bytes()); // segCountX2
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());
    for &(_, end, _) in &segments {
        out.extend_from_slice(&end.to_be_bytes());
    }
    out.extend_from_slice(&0xFFFFu16.to_be_bytes()); // 终止段 endCode
    out.extend_from_slice(&0u16.to_be_bytes()); // reservedPad
    for &(start, _, _) in &segments {
        out.extend_from_slice(&start.to_be_bytes());
    }
    out.extend_from_slice(&0xFFFFu16.to_be_bytes()); // 终止段 startCode
    for &(start, _, first_gid) in &segments {
        let delta = first_gid.wrapping_sub(start);
        out.extend_from_slice(&delta.to_be_bytes());
    }
    out.extend_from_slice(&1u16.to_be_bytes()); // 终止段 idDelta: 0xFFFF + 1 == 0
    for _ in 0..seg_count {
        out.extend_from_slice(&0u16.to_be_bytes()); // idRangeOffset = 0
    }
    Some(out)
}

/// 合并连续字符且连续新 gid 的段，生成全 Unicode format 12 子表。
fn build_cmap_format12(char_to_new: &BTreeMap<char, u16>) -> Vec<u8> {
    let mut groups: Vec<(u32, u32, u32)> = Vec::new(); // (start, end, start_gid)
    for (&ch, &gid) in char_to_new {
        let cp = ch as u32;
        if let Some(last) = groups.last_mut() {
            if cp == last.1 + 1 && gid as u32 == last.2 + (cp - last.0) {
                last.1 = cp;
                continue;
            }
        }
        groups.push((cp, cp, gid as u32));
    }
    let length = 16 + 12 * groups.len();
    let mut out = Vec::with_capacity(length);
    out.extend_from_slice(&12u16.to_be_bytes()); // format
    out.extend_from_slice(&0u16.to_be_bytes()); // reserved
    out.extend_from_slice(&(length as u32).to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes()); // language
    out.extend_from_slice(&(groups.len() as u32).to_be_bytes());
    for (start, end, gid) in groups {
        out.extend_from_slice(&start.to_be_bytes());
        out.extend_from_slice(&end.to_be_bytes());
        out.extend_from_slice(&gid.to_be_bytes());
    }
    out
}

/// 构造 `post` format 3.0（不含字形名，避免旧名称索引越界）。
fn build_post() -> [u8; 20] {
    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&0x0003_0000u32.to_be_bytes()); // version 3.0
    out[4..8].copy_from_slice(&0i32.to_be_bytes()); // italicAngle
    out[8..10].copy_from_slice(&(-100i16).to_be_bytes()); // underlinePosition
    out[10..12].copy_from_slice(&50i16.to_be_bytes()); // underlineThickness
    out[16..20].copy_from_slice(&0u32.to_be_bytes()); // maxMemType42
    out
}

/// 组装最终 SFNT：按 tag 升序排表、4 字节对齐、修正 `head.checkSumAdjustment`。
fn assemble_sfnt(tables: &mut [([u8; 4], Vec<u8>)]) -> Result<Vec<u8>, SubsetError> {
    tables.sort_by_key(|(tag, _)| *tag);
    if tables.len() > u16::MAX as usize {
        return Err(SubsetError::TooManyGlyphs);
    }
    let num_tables = tables.len() as u16;
    let entry_selector = log2_floor(num_tables);
    let search_range = (1u16 << entry_selector) * 16;
    let range_shift = num_tables * 16 - search_range;
    let mut out = Vec::new();
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // sfntVersion
    out.extend_from_slice(&num_tables.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());
    let mut offset = 12 + num_tables as usize * 16;
    let mut records = Vec::with_capacity(tables.len());
    for (tag, data) in tables.iter_mut() {
        let length = data.len();
        // 计算 head 表校验和时 checkSumAdjustment 已置 0。
        let check_sum = table_checksum(data);
        records.push((*tag, check_sum, offset, length));
        offset += padded_len(length);
        data.resize(padded_len(length), 0);
    }
    for &(tag, check_sum, offset, length) in &records {
        out.extend_from_slice(&tag);
        out.extend_from_slice(&check_sum.to_be_bytes());
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&(length as u32).to_be_bytes());
    }
    for (_, data) in tables.iter() {
        out.extend_from_slice(data);
    }
    let total = table_checksum(&out);
    let adjustment = HEAD_MAGIC_CHECK_SUM.wrapping_sub(total);
    // head 表起始偏移就在表目录中，找到后写回 checkSumAdjustment。
    let head_record = records
        .iter()
        .find(|(tag, ..)| tag == b"head")
        .ok_or(SubsetError::Malformed("缺失 head 表"))?;
    let head_offset = head_record.2 + HEAD_CHECKSUM_ADJUSTMENT_OFFSET;
    out[head_offset..head_offset + 4].copy_from_slice(&adjustment.to_be_bytes());
    Ok(out)
}

/// 表数据 4 字节对齐长度。
fn padded_len(len: usize) -> usize {
    (len + 3) & !3
}

/// 计算不大于 `n` 的 2 的幂指数（用于 SFNT 表目录与 cmap 二分查找字段）。
fn log2_floor(n: u16) -> u16 {
    if n == 0 {
        return 0;
    }
    (15 - n.leading_zeros()) as u16
}

/// 按 4 字节块计算 SFNT 校验和（末尾不足补 0）。
fn table_checksum(bytes: &[u8]) -> u32 {
    let mut sum = 0u32;
    for chunk in bytes.chunks(4) {
        let mut block = [0u8; 4];
        block[..chunk.len()].copy_from_slice(chunk);
        sum = sum.wrapping_add(u32::from_be_bytes(block));
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::{OutlineCmd, SdfFont};

    const FONT: &[u8] =
        include_bytes!("../../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf");

    /// 校验输出字体的整包校验和与表目录合法性。
    fn assert_valid_sfnt(bytes: &[u8]) {
        let (sfnt, start) = locate_sfnt(bytes, 0).expect("定位 sfnt");
        let tables = parse_table_dir(sfnt, start).expect("解析表目录");
        assert_eq!(
            table_checksum(sfnt),
            HEAD_MAGIC_CHECK_SUM,
            "整包校验和修正应正确"
        );
        for (i, t) in tables.iter().enumerate() {
            assert_eq!(t.offset % 4, 0, "表偏移需 4 字节对齐");
            let recorded = u32::from_be_bytes(
                sfnt[start + 12 + i * 16 + 4..start + 12 + i * 16 + 8]
                    .try_into()
                    .unwrap(),
            );
            let mut data = sfnt[t.offset..t.offset + t.length].to_vec();
            if t.tag == *b"head" {
                // 表目录中 head 校验和按 checkSumAdjustment 为 0 计算。
                data[8..12].copy_from_slice(&0u32.to_be_bytes());
            }
            assert_eq!(
                recorded,
                table_checksum(&data),
                "表 {} 校验和",
                String::from_utf8_lossy(&t.tag)
            );
        }
        assert!(
            tables.windows(2).all(|w| w[0].tag < w[1].tag),
            "表标签需升序"
        );
    }

    #[test]
    fn subset_preserves_outlines_and_advances_exactly() {
        // 仓库自带 IBM Plex Sans 为拉丁字体，含 ASCII 但不含 CJK。
        let text = "Hello 世界 123!";
        let (bytes, report) =
            subset_font(FONT, text.chars(), FontSubsetOptions::default()).unwrap();
        assert_valid_sfnt(&bytes);
        assert!(
            bytes.len() < FONT.len() / 3,
            "子集应显著缩小：{} -> {}",
            FONT.len(),
            bytes.len()
        );
        assert!(report.glyph_count < report.original_glyph_count);
        assert_eq!(report.mapped_chars, 9, "去重后 9 个 ASCII/空格有字形");
        assert_eq!(report.missing_chars, 2, "中文字形缺失");
        assert!(report.saved_ratio() > 0.6);

        let original = SdfFont::from_bytes(FONT, 0).unwrap();
        let reduced = SdfFont::from_bytes(&bytes, 0).unwrap();
        assert_eq!(original.metrics(), reduced.metrics());
        for ch in text.chars() {
            let a = original.outline(ch);
            let b = reduced.outline(ch);
            assert_eq!(a.is_some(), b.is_some(), "字符 {ch} 的字形存在性应一致");
            if let (Some(a), Some(b)) = (a, b) {
                // glyph_id 按子集升序重映射，轮廓命令、度量与包围盒应逐项一致。
                assert_eq!(a.advance, b.advance, "字符 {ch} 的 advance 应一致");
                assert_eq!(a.commands, b.commands, "字符 {ch} 的轮廓命令应一致");
                assert_eq!(a.bounds, b.bounds, "字符 {ch} 的包围盒应一致");
            }
        }
        assert!(reduced.outline('Q').is_none(), "未包含字符应缺字");
    }

    #[test]
    fn subset_is_deterministic_and_supports_ascii_option() {
        let opts = FontSubsetOptions {
            keep_ascii: true,
            keep_hinting: false,
            ..FontSubsetOptions::default()
        };
        let (a, ra) = subset_font(FONT, "中文".chars(), opts).unwrap();
        let (b, rb) = subset_font(FONT, "文中".chars(), opts).unwrap();
        assert_eq!(a, b, "字符集集合相同则输出逐字节一致");
        assert_eq!(ra, rb);
        assert!(a.len() < FONT.len());
        let reduced = SdfFont::from_bytes(&a, 0).unwrap();
        for cp in 0x20u32..=0x7E {
            let ch = char::from_u32(cp).unwrap();
            assert!(reduced.outline(ch).is_some(), "ASCII {ch} 应保留");
        }
        assert!(reduced.outline('A').is_some());
    }

    #[test]
    fn subset_rejects_invalid_inputs() {
        assert_eq!(
            subset_font(b"not a font", "A".chars(), FontSubsetOptions::default()).err(),
            Some(SubsetError::InvalidFont(0))
        );
        assert_eq!(
            subset_font(FONT, std::iter::empty(), FontSubsetOptions::default()).err(),
            Some(SubsetError::EmptyCharset)
        );
        // 'OTTO' CFF 头应明确拒绝。
        let mut otto = vec![0u8; 64];
        otto[0..4].copy_from_slice(b"OTTO");
        assert_eq!(
            subset_font(&otto, "A".chars(), FontSubsetOptions::default()).err(),
            Some(SubsetError::UnsupportedFormat("CFF/OTTO 轮廓暂不支持"))
        );
        // 非 BMP 字符（字体缺字）计为 missing_chars，不破坏输出。
        let (bytes, report) =
            subset_font(FONT, "A\u{1f600}".chars(), FontSubsetOptions::default()).unwrap();
        assert_eq!(report.mapped_chars, 1);
        assert_eq!(report.missing_chars, 1);
        assert_valid_sfnt(&bytes);
    }

    #[test]
    fn cmap_format4_and_format12_round_trip() {
        let mut map = BTreeMap::new();
        map.insert('A', 1u16);
        map.insert('B', 2u16);
        map.insert('C', 3u16);
        map.insert('Z', 9u16);
        map.insert('\u{1f600}', 12u16);
        let cmap = build_cmap(&map);
        assert_eq!(u16::from_be_bytes(cmap[0..2].try_into().unwrap()), 0);
        assert_eq!(u16::from_be_bytes(cmap[2..4].try_into().unwrap()), 2);
        let off4 = u32::from_be_bytes(cmap[8..12].try_into().unwrap()) as usize;
        let off12 = u32::from_be_bytes(cmap[16..20].try_into().unwrap()) as usize;
        let f4 = &cmap[off4..off12];
        let f12 = &cmap[off12..];
        assert_eq!(u16::from_be_bytes(f4[0..2].try_into().unwrap()), 4);
        assert_eq!(u16::from_be_bytes(f12[0..2].try_into().unwrap()), 12);
        let groups = u32::from_be_bytes(f12[12..16].try_into().unwrap()) as usize;
        assert_eq!(groups, 3, "A/B/C 应合并为一个连续组，Z 与 emoji 各一组");
        let seg_count_x2 = u16::from_be_bytes(f4[6..8].try_into().unwrap()) as usize;
        let seg_count = seg_count_x2 / 2;
        let ends = &f4[14..14 + seg_count_x2];
        let starts = &f4[16 + seg_count_x2..16 + 2 * seg_count_x2];
        let deltas = &f4[16 + 2 * seg_count_x2..16 + 3 * seg_count_x2];
        // 用 format 4 模拟查表，验证每个 BMP 字符映射到期望的新 gid。
        for (&ch, &gid) in &map {
            if ch > '\u{ffff}' {
                continue;
            }
            let cp = ch as u16;
            let idx = (0..seg_count)
                .find(|&i| cp <= u16::from_be_bytes(ends[i * 2..i * 2 + 2].try_into().unwrap()))
                .unwrap();
            let start = u16::from_be_bytes(starts[idx * 2..idx * 2 + 2].try_into().unwrap());
            assert!(cp >= start);
            let delta = u16::from_be_bytes(deltas[idx * 2..idx * 2 + 2].try_into().unwrap());
            assert_eq!(cp.wrapping_add(delta), gid, "format 4 映射 {ch}");
        }
    }

    #[test]
    fn composite_glyph_closure_and_remap() {
        // 构造一个复合字形：10 字节 header + 两个组件（gid 42 带缩放，gid 7 结束）+ 指令段。
        let mut composite = vec![0u8; 10];
        composite[0..2].copy_from_slice(&(-1i16).to_be_bytes());
        composite.extend_from_slice(&(0x0001u16 | 0x0002 | 0x0020 | 0x0008).to_be_bytes()); // ARGS | XY | MORE | SCALE
        composite.extend_from_slice(&42u16.to_be_bytes());
        composite.extend_from_slice(&1i16.to_be_bytes()); // arg1
        composite.extend_from_slice(&2i16.to_be_bytes()); // arg2
        composite.extend_from_slice(&0x4000u16.to_be_bytes()); // scale
        composite.extend_from_slice(&(0x0001u16 | 0x0002 | 0x0100).to_be_bytes()); // ARGS | XY | INSTRUCTIONS
        composite.extend_from_slice(&7u16.to_be_bytes());
        composite.extend_from_slice(&3i16.to_be_bytes()); // arg1
        composite.extend_from_slice(&4i16.to_be_bytes()); // arg2
        composite.extend_from_slice(&2u16.to_be_bytes()); // instructionLength
        composite.extend_from_slice(&[0xB0, 0xB1]); // instructions
        assert_eq!(composite_components(&composite).unwrap(), vec![42, 7]);
        let mut map = vec![u16::MAX; 64];
        map[42] = 5;
        map[7] = 3;
        let remapped = remap_composite_glyph(&composite, &map).unwrap();
        assert_eq!(composite_components(&remapped).unwrap(), vec![5, 3]);
        assert_eq!(remapped.len(), composite.len());
        assert_eq!(&remapped[12..14], &5u16.to_be_bytes());
        assert_eq!(&remapped[22..24], &3u16.to_be_bytes());
        assert_eq!(&remapped[30..32], &[0xB0, 0xB1]);
    }

    #[test]
    fn ttf_parser_reads_subset_cmap() {
        let (bytes, _) = subset_font(FONT, "RgpUI".chars(), FontSubsetOptions::default()).unwrap();
        let face = Face::parse(&bytes, 0).expect("ttf-parser 解析子集");
        assert!(face.units_per_em() >= 1000);
        for ch in "RgpUI".chars() {
            assert!(face.glyph_index(ch).is_some(), "cmap 应包含 {ch}");
        }
        assert!(face.glyph_index('Q').is_none(), "cmap 不应包含 Q");
        assert!(face.glyph_index('渲').is_none(), "cmap 不应包含缺字");
    }

    #[test]
    fn subset_resolves_real_composite_glyph_components() {
        // IBM Plex Sans 中 'Á' / 'É' 为真实复合字形，组件字形需递归闭包并重映射。
        let text = "ÁÉ";
        let (bytes, report) =
            subset_font(FONT, text.chars(), FontSubsetOptions::default()).unwrap();
        assert_valid_sfnt(&bytes);
        assert_eq!(report.mapped_chars, 2);
        assert!(
            report.glyph_count > 3,
            "应包含 .notdef、两个复合字形与其组件"
        );
        let original = SdfFont::from_bytes(FONT, 0).unwrap();
        let reduced = SdfFont::from_bytes(&bytes, 0).unwrap();
        for ch in text.chars() {
            let a = original.outline(ch).unwrap();
            let b = reduced.outline(ch).unwrap();
            assert_eq!(a.advance, b.advance);
            assert_eq!(a.commands, b.commands, "复合字符 {ch} 展开轮廓应一致");
            assert_eq!(a.bounds, b.bounds);
        }
    }

    #[test]
    fn subset_reads_ttc_face_offset() {
        // 构造最小 TTC 包装：表偏移按规范相对 TTC 文件起点（+16）。
        let mut face = FONT.to_vec();
        let num_tables = u16::from_be_bytes(face[4..6].try_into().unwrap()) as usize;
        for i in 0..num_tables {
            let pos = 12 + 16 * i + 8;
            let old = u32::from_be_bytes(face[pos..pos + 4].try_into().unwrap());
            face[pos..pos + 4].copy_from_slice(&(old + 16).to_be_bytes());
        }
        let mut ttc = Vec::new();
        ttc.extend_from_slice(b"ttcf");
        ttc.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // version
        ttc.extend_from_slice(&1u32.to_be_bytes()); // numFonts
        ttc.extend_from_slice(&16u32.to_be_bytes()); // offsetTable[0]
        ttc.extend_from_slice(&face);
        let (bytes, _) = subset_font(&ttc, "ABC".chars(), FontSubsetOptions::default()).unwrap();
        assert_valid_sfnt(&bytes);
        assert_eq!(
            subset_font(
                &ttc,
                "ABC".chars(),
                FontSubsetOptions {
                    face_index: 1,
                    ..FontSubsetOptions::default()
                }
            )
            .err(),
            Some(SubsetError::InvalidFont(1))
        );
    }

    #[test]
    fn subset_preserves_curve_commands() {
        let (bytes, _) = subset_font(FONT, "OQ".chars(), FontSubsetOptions::default()).unwrap();
        let font = SdfFont::from_bytes(&bytes, 0).unwrap();
        assert!(
            font.outline('O')
                .unwrap()
                .commands
                .iter()
                .any(|c| matches!(c, OutlineCmd::CurveTo(..) | OutlineCmd::QuadTo(..)))
        );
    }
}
