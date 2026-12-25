//! 资产工具：`pack` 打包 PNG 图集、`pak` 打包/检视 RGPK 资源包、`zip` 打包/检视标准 ZIP、
//! `preview` 预览资源摘要、`subset` 按字符集裁剪 TrueType 字体、`ktx2` 编码/检视/解出 KTX2 纹理。
//!
//! 图集打包与 `rgpui-render` 的 `atlas-pack` 共用 [`rgpui_render::sprite::pack_png_files`]；
//! 资源包与预览共用 `rgpui_render::asset`，与预览器/热重载保持同一套解析与校验规则。

use std::path::{Path, PathBuf};

use clap::{Arg, ArgAction, ArgMatches, Command};
use rgpui_render::asset::{
    AssetChecksum, AssetEntry, AssetKey, AssetVersion, FileReader, PakReader, PakWriter,
    ResourceReader, ZipCompression, ZipReader, ZipWriter, ZipWriterOptions, preview_entry,
};
use rgpui_render::sprite::{PackCliOptions, PackOptions, format_report, pack_png_files};
use rgpui_render::texture::{
    Ktx2EncodeFormat, Ktx2EncodeOptions, Ktx2Image, Ktx2MipLevels, Ktx2Reader,
    Ktx2Supercompression, encode_rgba8,
};
use rgpui_render::{FontSubsetOptions, subset_font};

/// 构建 `assets` 命令树。
pub fn command() -> Command {
    Command::new("assets")
        .about("资产处理工具（图集打包、RGPK/ZIP 资源包、字体子集与预览）")
        .subcommand(
            Command::new("zip")
                .about("打包或检视标准 ZIP 归档（支持 RGPK / ZIP 互转）")
                .long_about(
                    "把文件/目录/ZIP/RGPK 打包为确定性标准 ZIP（固定时间戳、UTF-8 键名、CRC-32、\n\
                     可选 Zip64），或配合 --list 列出校验、--extract 安全解包。\n\
                     目录默认递归收集；指定 --root 时所有输入统一按相对该根目录的路径命名；\n\
                     .zip / .pak 输入会原样展开内部资源键，不能与 --root 同用。",
                )
                .arg(
                    Arg::new("out")
                        .short('o')
                        .long("out")
                        .value_name("FILE")
                        .help("输出归档文件（默认 assets.zip）"),
                )
                .arg(
                    Arg::new("root")
                        .long("root")
                        .value_name("DIR")
                        .help("资源根：所有输入的键都相对该目录计算"),
                )
                .arg(
                    Arg::new("list")
                        .long("list")
                        .help("仅列出归档内容并校验，不打包")
                        .action(ArgAction::SetTrue),
                )
                .arg(
                    Arg::new("extract")
                        .long("extract")
                        .value_name("DIR")
                        .help("解包归档到指定目录（自动创建，拒绝路径逃逸）"),
                )
                .arg(
                    Arg::new("store")
                        .long("store")
                        .help("使用 Store 原样存储，不执行 Deflate 压缩")
                        .action(ArgAction::SetTrue),
                )
                .arg(
                    Arg::new("level")
                        .long("level")
                        .value_name("N")
                        .value_parser(clap::value_parser!(u32))
                        .help("Deflate 压缩级别 0..=9（默认 6）"),
                )
                .arg(
                    Arg::new("comment")
                        .long("comment")
                        .value_name("TEXT")
                        .help("写入 UTF-8 归档注释（最长 65535 字节）"),
                )
                .arg(
                    Arg::new("zip64")
                        .long("zip64")
                        .help("强制写出 Zip64 扩展字段与 Zip64 EOCD")
                        .action(ArgAction::SetTrue),
                )
                .arg(
                    Arg::new("inputs")
                        .required(true)
                        .num_args(1..)
                        .value_name("INPUT")
                        .help("输入文件/目录/ZIP/RGPK；--list 或 --extract 时为 ZIP 归档"),
                ),
        )
        .subcommand_required(true)
        .subcommand(
            Command::new("pack")
                .about("把 PNG 精灵打包为单张图集 PNG 与 JSON 清单")
                .long_about(
                    "打包多张 PNG 为 RGBA8 图集与 JSON 清单，写出后自动校验清单往返一致。\n\
                     输入支持 path.png、name=path.png 或目录（配合 --recursive 递归收集，\n\
                     以相对路径拼合精灵名）。与 atlas-pack 共用同一打包核心。",
                )
                .arg(
                    Arg::new("out")
                        .short('o')
                        .long("out")
                        .value_name("DIR")
                        .help("输出目录（默认当前目录）"),
                )
                .arg(
                    Arg::new("name")
                        .short('n')
                        .long("name")
                        .value_name("NAME")
                        .help("图集与清单文件名（默认 atlas）"),
                )
                .arg(
                    Arg::new("padding")
                        .long("padding")
                        .value_name("N")
                        .value_parser(clap::value_parser!(u32))
                        .help("四周与帧间留白像素（默认 1）"),
                )
                .arg(
                    Arg::new("max-width")
                        .long("max-width")
                        .value_name("N")
                        .value_parser(clap::value_parser!(u32))
                        .help("图集最大宽度（默认 1024）"),
                )
                .arg(
                    Arg::new("max-height")
                        .long("max-height")
                        .value_name("N")
                        .value_parser(clap::value_parser!(u32))
                        .help("图集最大高度（默认 1024）"),
                )
                .arg(
                    Arg::new("power-of-two")
                        .long("power-of-two")
                        .help("将最终图集尺寸向上对齐到 2 的幂")
                        .action(ArgAction::SetTrue),
                )
                .arg(
                    Arg::new("trim")
                        .long("trim")
                        .help("裁剪每个精灵四周的全透明像素")
                        .action(ArgAction::SetTrue),
                )
                .arg(
                    Arg::new("recursive")
                        .long("recursive")
                        .help("递归收集目录中的 PNG")
                        .action(ArgAction::SetTrue),
                )
                .arg(
                    Arg::new("inputs")
                        .required(true)
                        .num_args(1..)
                        .value_name("INPUT")
                        .help("输入 PNG、name=path.png 或目录"),
                ),
        )
        .subcommand(
            Command::new("pak")
                .about("打包或检视 RGPK 资源包（支持 ZIP 输入）")
                .long_about(
                    "把文件/目录/ZIP 归档为确定性 RGPK 单文件（排序、FNV-1a 逐项与整包校验），\n\
                     或配合 --list 列出并校验既有归档。目录默认递归收集；\n\
                     指定 --root 时，所有输入统一按相对该根目录的路径命名；\n\
                     .zip / .pak 输入会原样展开内部资源键，不能与 --root 同用。",
                )
                .arg(
                    Arg::new("out")
                        .short('o')
                        .long("out")
                        .value_name("FILE")
                        .help("输出归档文件（默认 assets.pak）"),
                )
                .arg(
                    Arg::new("root")
                        .long("root")
                        .value_name("DIR")
                        .help("资源根：所有输入的键都相对该目录计算"),
                )
                .arg(
                    Arg::new("list")
                        .long("list")
                        .help("仅列出归档内容并校验，不打包")
                        .action(ArgAction::SetTrue),
                )
                .arg(
                    Arg::new("inputs")
                        .required(true)
                        .num_args(1..)
                        .value_name("INPUT")
                        .help("输入文件/目录/ZIP；--list 时为 RGPK 归档文件"),
                ),
        )
        .subcommand(
            Command::new("preview")
                .about("预览资源摘要（Lottie / 图集 / 地图 / 字体 / KTX2 / RGPK / ZIP）")
                .long_about(
                    "按内容嗅探并解析资源，打印类型、尺寸、帧率、图层/区域/瓦片/UPM、纹理格式与校验和。\n\
                     支持文件、目录（递归）、.pak 与 .zip 归档；解析失败会汇总报错并以非零码退出。",
                )
                .arg(
                    Arg::new("inputs")
                        .required(true)
                        .num_args(1..)
                        .value_name("INPUT")
                        .help("输入文件、目录、RGPK 或 ZIP 归档"),
                ),
        )
        .subcommand(
            Command::new("subset")
                .about("按字符集裁剪 TrueType 字体（输出最小 TTF）")
                .long_about(
                    "解析 TTF / TTC 轮廓并重建 glyf / loca / hmtx / cmap / head 等表，\n\
                     仅保留请求字符与复合字形组件，输出确定性最小字体；\n\
                     --chars 与 --text-file 可同时使用，字符集按并集合并。\n\
                     仅支持 TrueType glyf 轮廓，CFF/OTTO 会给出明确错误。",
                )
                .arg(
                    Arg::new("out")
                        .short('o')
                        .long("out")
                        .required(true)
                        .value_name("FILE")
                        .help("输出子集字体路径（.ttf）"),
                )
                .arg(
                    Arg::new("chars")
                        .long("chars")
                        .value_name("TEXT")
                        .help("需要保留的字符集合"),
                )
                .arg(
                    Arg::new("text-file")
                        .long("text-file")
                        .value_name("FILE")
                        .help("从 UTF-8 文本文件读取需要保留的字符"),
                )
                .arg(
                    Arg::new("face")
                        .long("face")
                        .value_name("N")
                        .value_parser(clap::value_parser!(u32))
                        .help("TTC 字体集合中的 face 序号（默认 0）"),
                )
                .arg(
                    Arg::new("keep-ascii")
                        .long("keep-ascii")
                        .help("额外保留可打印 ASCII（0x20..=0x7E）")
                        .action(ArgAction::SetTrue),
                )
                .arg(
                    Arg::new("no-hinting")
                        .long("no-hinting")
                        .help("丢弃 fpgm / prep / cvt 提示表以进一步缩小体积")
                        .action(ArgAction::SetTrue),
                )
                .arg(
                    Arg::new("input")
                        .required(true)
                        .value_name("INPUT")
                        .help("输入 TTF / TTC 字体文件"),
                ),
        )
        .subcommand(
            Command::new("ktx2")
                .about("编码 / 检视 / 解出 KTX2 纹理（PNG ↔ 压缩 KTX2 闭环）")
                .long_about(
                    "把 PNG 等位图编码为确定性 KTX2（RGBA8/BGRA8 与 BC1/BC3/BC4/BC5，\n\
                     支持完整 mip 链与 ZLIB/Zstandard 超压缩），或配合 --list 检视容器、\n\
                     --extract 把指定 mip 级解码为 RGBA8 PNG。\n\
                     编码后即用 Ktx2Reader 自检，确保写出容器可被运行时读回。",
                )
                .arg(
                    Arg::new("out")
                        .short('o')
                        .long("out")
                        .value_name("FILE")
                        .help("输出 KTX2 文件（默认与输入同目录同名 .ktx2）"),
                )
                .arg(
                    Arg::new("format")
                        .long("format")
                        .value_name("NAME")
                        .help("目标编码格式（默认 rgba8）：r8、r8g8、rgb8、bgr8、rgba8、bgra8、\n\
                               bc1-rgb、bc1-rgba、bc2、bc3、bc4、bc5、etc2-rgb、etc2-rgb-a1、\n\
                               etc2-rgba8、eac-r11、eac-r11g11、bc7、bc6h-uf16、bc6h-sf16、\n\
                               astc-4x4/5x4/5x5/6x5/6x6/8x5/8x6/8x8/10x5/10x6/10x8/10x10/12x10/12x12\n\
                               astc-4x4-hdr/5x4-hdr/5x5-hdr/6x5-hdr/6x6-hdr/8x5-hdr/8x6-hdr/8x8-hdr/10x5-hdr/10x6-hdr/10x8-hdr/10x10-hdr/12x10-hdr/12x12-hdr\n\
                               （未压缩/BC1/BC2/BC3/BC7/ETC2/ASTC 支持 -srgb 变体）"),
                )
                .arg(
                    Arg::new("transcode")
                        .long("transcode")
                        .help("从已有 KTX2 解码为 RGBA8 后重新编码为目标格式（输入为 .ktx2 时自动启用）")
                        .action(ArgAction::SetTrue),
                )
                .arg(
                    Arg::new("mipmaps")
                        .long("mipmaps")
                        .help("从 0 级盒式缩小生成完整 mip 链直到 1×1")
                        .action(ArgAction::SetTrue),
                )
                .arg(
                    Arg::new("zlib")
                        .long("zlib")
                        .help("使用 ZLIB 超压缩各级 mip 数据")
                        .action(ArgAction::SetTrue),
                )
                .arg(
                    Arg::new("zstd")
                        .long("zstd")
                        .help("使用 Zstandard 超压缩各级 mip 数据")
                        .action(ArgAction::SetTrue),
                )
                .arg(
                    Arg::new("list")
                        .long("list")
                        .help("仅列出 KTX2 容器摘要与各级 mip 尺寸，不编码")
                        .action(ArgAction::SetTrue),
                )
                .arg(
                    Arg::new("extract")
                        .long("extract")
                        .value_name("DIR")
                        .help("把指定 mip 级解码为 PNG 并写入该目录"),
                )
                .arg(
                    Arg::new("mip")
                        .long("mip")
                        .value_name("N")
                        .value_parser(clap::value_parser!(u32))
                        .help("配合 --extract 选择 mip 级（默认 0）"),
                )
                .arg(
                    Arg::new("input")
                        .required(true)
                        .value_name("INPUT")
                        .help("输入 PNG 等位图（编码）或 KTX2 文件（--list / --extract）"),
                ),
        )
}

/// 执行 `assets` 子命令。
pub fn run(matches: &ArgMatches) -> anyhow::Result<()> {
    match matches.subcommand() {
        Some(("pack", m)) => {
            let report = pack_png_files(opts_from(m)?).map_err(|err| anyhow::anyhow!("{err}"))?;
            println!("{}", format_report("rgpui assets pack", &report));
            Ok(())
        }
        Some(("pak", m)) => run_pak(m),
        Some(("zip", m)) => run_zip(m),
        Some(("preview", m)) => run_preview(m),
        Some(("subset", m)) => run_subset(m),
        Some(("ktx2", m)) => run_ktx2(m),
        _ => unreachable!("subcommand_required"),
    }
}

/// 收集磁盘输入为 `(资源键, 字节)` 列表。
fn collect_from_disk(
    inputs: &[String],
    root: Option<&Path>,
) -> anyhow::Result<Vec<(AssetKey, Vec<u8>)>> {
    let mut out = Vec::new();
    for input in inputs {
        let path = PathBuf::from(input);
        if path.is_dir() {
            let reader = FileReader::new(&path);
            for key in reader.keys() {
                let bytes = reader.read(&key).map_err(|err| anyhow::anyhow!("{err}"))?;
                let full = match root {
                    Some(root) => {
                        let rel = path
                            .strip_prefix(root)
                            .map_err(|_| anyhow::anyhow!("目录不在 --root 下：{input}"))?;
                        join_key(rel, key.as_str())
                    }
                    None => key.as_str().to_owned(),
                };
                out.push((AssetKey::new(full), bytes));
            }
        } else if path.is_file() {
            let full = match root {
                Some(root) => {
                    let rel = path
                        .strip_prefix(root)
                        .map_err(|_| anyhow::anyhow!("文件不在 --root 下：{input}"))?;
                    normalize_key(rel)
                }
                None => normalize_key(
                    path.file_name()
                        .ok_or_else(|| anyhow::anyhow!("无法取得文件名：{input}"))?,
                ),
            };
            out.push((AssetKey::new(full), std::fs::read(&path)?));
        } else {
            anyhow::bail!("输入不存在：{input}");
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// 将路径片段统一为 `/` 分隔的资源键。
fn normalize_key(path: impl AsRef<Path>) -> String {
    path.as_ref()
        .to_string_lossy()
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_owned()
}

/// 拼接目录相对根路径与目录内资源键。
fn join_key(dir: &Path, inner: &str) -> String {
    let dir_key = normalize_key(dir);
    if dir_key.is_empty() || dir_key == "." {
        inner.to_owned()
    } else {
        format!("{}/{}", dir_key.trim_end_matches('/'), inner)
    }
}

/// 返回归档输入的扩展名（小写）；非归档输入返回 `None`。
fn archive_ext(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    matches!(ext.as_str(), "pak" | "zip").then_some(ext)
}

/// 从归档文件（RGPK / ZIP）收集全部资源；非归档返回 `None`。
fn collect_from_archive(path: &Path) -> anyhow::Result<Option<Vec<(AssetKey, Vec<u8>)>>> {
    match archive_ext(path).as_deref() {
        Some("pak") => {
            let reader = PakReader::open(path)?;
            let mut items = Vec::new();
            for key in reader.keys() {
                items.push((key.clone(), reader.read(&key)?));
            }
            Ok(Some(items))
        }
        Some("zip") => {
            let reader = ZipReader::open(path)?;
            let mut items = Vec::new();
            for key in reader.keys() {
                items.push((key.clone(), reader.read(&key)?));
            }
            Ok(Some(items))
        }
        _ => Ok(None),
    }
}

/// 构造资源服务器同款的预览条目。
fn preview_entry_of(bytes: Vec<u8>) -> AssetEntry {
    AssetEntry {
        checksum: AssetChecksum::of(&bytes),
        version: AssetVersion(1),
        meta: None,
        bytes,
    }
}

/// 格式化单个资源的预览摘要。
fn format_preview(key: &AssetKey, bytes: Vec<u8>) -> anyhow::Result<String> {
    let entry = preview_entry_of(bytes);
    let (_, summary) =
        preview_entry(key, &entry).map_err(|err| anyhow::anyhow!("{}：{err}", key.as_str()))?;
    Ok(format!(
        "{}\n{}",
        key.as_str(),
        summary
            .lines
            .iter()
            .map(|line| format!("  {line}"))
            .collect::<Vec<_>>()
            .join("\n")
    ))
}

/// 执行 `assets pak`。
fn run_pak(m: &ArgMatches) -> anyhow::Result<()> {
    let inputs: Vec<String> = m
        .get_many::<String>("inputs")
        .expect("required")
        .cloned()
        .collect();
    if m.get_flag("list") {
        let mut total = 0usize;
        for input in &inputs {
            let reader = PakReader::open(input)?;
            println!(
                "{} · {} 项 · 数据区校验和 {:016X}",
                input,
                reader.len(),
                reader.checksum()
            );
            for key in reader.keys() {
                let bytes = reader.read(&key)?;
                let checksum = AssetChecksum::of(&bytes);
                println!(
                    "  {:08X}  {:>8} B  {}",
                    checksum.0,
                    bytes.len(),
                    key.as_str()
                );
                total += 1;
            }
        }
        println!("共 {total} 项，全部校验通过");
        return Ok(());
    }
    let root = m.get_one::<String>("root").map(PathBuf::from);
    let mut writer = PakWriter::new();
    if root.is_some() && inputs.iter().any(|i| archive_ext(Path::new(i)).is_some()) {
        anyhow::bail!("ZIP / RGPK 归档输入已自带资源键，不能与 --root 同时使用");
    }
    for input in &inputs {
        let path = PathBuf::from(input);
        let items = match collect_from_archive(&path)? {
            Some(items) => items,
            None => collect_from_disk(std::slice::from_ref(input), root.as_deref())?,
        };
        for (key, bytes) in items {
            writer
                .add(key, bytes)
                .map_err(|err| anyhow::anyhow!("{err}"))?;
        }
    }
    let out = m
        .get_one::<String>("out")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("assets.pak"));
    let pak = writer.finish();
    let reader = PakReader::from_bytes(pak.clone()).map_err(|err| anyhow::anyhow!("{err}"))?;
    std::fs::write(&out, &pak)?;
    println!(
        "已写出 {} · {} 项 · {} B · 数据区校验和 {:016X}",
        out.display(),
        reader.len(),
        pak.len(),
        reader.checksum()
    );
    Ok(())
}

/// 执行 `assets zip`。
fn run_zip(m: &ArgMatches) -> anyhow::Result<()> {
    let inputs: Vec<String> = m
        .get_many::<String>("inputs")
        .expect("required")
        .cloned()
        .collect();
    let extract = m.get_one::<String>("extract").map(PathBuf::from);
    if m.get_flag("list") && extract.is_some() {
        anyhow::bail!("--list 与 --extract 不能同时使用");
    }
    if m.get_flag("list") || extract.is_some() {
        let mut total = 0usize;
        for input in &inputs {
            let reader = ZipReader::open(input)?;
            println!("{} · {} 项 · 标准 ZIP", input, reader.len());
            for key in reader.keys() {
                let bytes = reader.read(&key)?;
                let crc = reader
                    .metadata(&key)
                    .map(|meta| meta.revision >> 32)
                    .unwrap_or(0);
                if m.get_flag("list") {
                    println!("  {:08X}  {:>8} B  {}", crc, bytes.len(), key.as_str());
                } else {
                    let dest = safe_extract_path(extract.as_deref().expect("extract"), &key)?;
                    if let Some(parent) = dest.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::write(&dest, &bytes)?;
                    println!("  → {}  ({} B)", dest.display(), bytes.len());
                }
                total += 1;
            }
        }
        if let Some(dir) = extract.as_deref() {
            println!(
                "共解包 {total} 项到 {}，全部 CRC-32 校验通过",
                dir.display()
            );
        } else {
            println!("共 {total} 项，全部 CRC-32 校验通过");
        }
        return Ok(());
    }

    let root = m.get_one::<String>("root").map(PathBuf::from);
    if root.is_some() && inputs.iter().any(|i| archive_ext(Path::new(i)).is_some()) {
        anyhow::bail!("ZIP / RGPK 归档输入已自带资源键，不能与 --root 同时使用");
    }
    let compression = if m.get_flag("store") {
        ZipCompression::Store
    } else {
        ZipCompression::Deflate
    };
    let options = ZipWriterOptions {
        compression,
        deflate_level: m.get_one::<u32>("level").copied().unwrap_or(6),
        comment: m
            .get_one::<String>("comment")
            .map(|s| s.as_bytes().to_vec())
            .unwrap_or_default(),
        force_zip64: m.get_flag("zip64"),
        ..ZipWriterOptions::default()
    };
    let mut writer = ZipWriter::with_options(options).map_err(|err| anyhow::anyhow!("{err}"))?;
    for input in &inputs {
        let path = PathBuf::from(input);
        let items = match collect_from_archive(&path)? {
            Some(items) => items,
            None => collect_from_disk(std::slice::from_ref(input), root.as_deref())?,
        };
        for (key, bytes) in items {
            writer
                .add(key.as_str(), &bytes)
                .map_err(|err| anyhow::anyhow!("{err}"))?;
        }
    }
    let out = m
        .get_one::<String>("out")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("assets.zip"));
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let bytes = writer.finish().map_err(|err| anyhow::anyhow!("{err}"))?;
    std::fs::write(&out, &bytes)?;
    // 写出后立刻用读取器自检，确保 CRC-32 与目录结构无歧义。
    let reader = ZipReader::open(&out).map_err(|err| anyhow::anyhow!("{err}"))?;
    println!(
        "已写出 {} · {} 项 · {} B · {} · CRC-32 校验通过",
        out.display(),
        reader.len(),
        bytes.len(),
        compression_label(compression)
    );
    Ok(())
}

/// 压缩方式的展示名。
fn compression_label(compression: ZipCompression) -> &'static str {
    match compression {
        ZipCompression::Store => "store",
        ZipCompression::Deflate => "deflate",
    }
}

/// 把归档键安全映射为解包路径，拒绝绝对路径、`..` 与非法分隔符。
fn safe_extract_path(root: &Path, key: &AssetKey) -> anyhow::Result<PathBuf> {
    AssetKey::validate(key.as_str()).map_err(|err| anyhow::anyhow!("{err}"))?;
    let mut target = root.to_path_buf();
    for part in key.as_str().split('/') {
        if part.is_empty() || part == "." || part == ".." {
            anyhow::bail!("非法解包路径：{}", key.as_str());
        }
        target.push(part);
    }
    Ok(target)
}

/// 执行 `assets preview`。
fn run_preview(m: &ArgMatches) -> anyhow::Result<()> {
    let inputs: Vec<String> = m
        .get_many::<String>("inputs")
        .expect("required")
        .cloned()
        .collect();
    let mut items: Vec<(AssetKey, Vec<u8>)> = Vec::new();
    for input in &inputs {
        let path = PathBuf::from(input);
        if let Some(archived) = collect_from_archive(&path)? {
            items.extend(archived);
        } else {
            items.extend(collect_from_disk(std::slice::from_ref(input), None)?);
        }
    }
    let mut failures = 0usize;
    for (key, bytes) in items {
        match format_preview(&key, bytes) {
            Ok(text) => println!("{text}\n"),
            Err(err) => {
                eprintln!("{err}");
                failures += 1;
            }
        }
    }
    if failures > 0 {
        anyhow::bail!("{failures} 个资源预览失败");
    }
    Ok(())
}

/// 执行 `assets subset`。
fn run_subset(m: &ArgMatches) -> anyhow::Result<()> {
    let input = PathBuf::from(m.get_one::<String>("input").expect("required"));
    let out = PathBuf::from(m.get_one::<String>("out").expect("required"));
    let mut chars = String::new();
    if let Some(text) = m.get_one::<String>("chars") {
        chars.push_str(text);
    }
    if let Some(path) = m.get_one::<String>("text-file") {
        let text = std::fs::read_to_string(path)
            .map_err(|err| anyhow::anyhow!("读取字符集文件 {} 失败：{err}", path))?;
        chars.push_str(&text);
    }
    let keep_ascii = m.get_flag("keep-ascii");
    if chars.is_empty() && !keep_ascii {
        anyhow::bail!("请通过 --chars 或 --text-file 指定字符集，或使用 --keep-ascii");
    }
    let data = std::fs::read(&input)
        .map_err(|err| anyhow::anyhow!("读取字体 {} 失败：{err}", input.display()))?;
    let options = FontSubsetOptions {
        face_index: m.get_one::<u32>("face").copied().unwrap_or(0),
        keep_ascii,
        keep_hinting: !m.get_flag("no-hinting"),
    };
    let (bytes, report) =
        subset_font(&data, chars.chars(), options).map_err(|err| anyhow::anyhow!("{err}"))?;
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(&out, &bytes)?;
    println!(
        "已写出 {} · {} B → {} B（节省 {:.1}%）· 字形 {}/{} · 映射 {} 字符 · 缺失 {} 字符",
        out.display(),
        report.original_bytes,
        report.bytes,
        report.saved_ratio() * 100.0,
        report.glyph_count,
        report.original_glyph_count,
        report.mapped_chars,
        report.missing_chars,
    );
    Ok(())
}

/// 执行 `assets ktx2`（编码 / 检视 / 解出）。
fn run_ktx2(m: &ArgMatches) -> anyhow::Result<()> {
    let input = PathBuf::from(m.get_one::<String>("input").expect("required"));
    let list = m.get_flag("list");
    let extract = m.get_one::<String>("extract").map(PathBuf::from);

    if list || extract.is_some() {
        let bytes = std::fs::read(&input)
            .map_err(|err| anyhow::anyhow!("读取 {} 失败：{err}", input.display()))?;
        let reader = Ktx2Reader::from_bytes(bytes).map_err(|err| anyhow::anyhow!("{err}"))?;
        if list {
            for line in reader.summary_lines() {
                println!("{line}");
            }
            for level in 0..reader.level_count() {
                let (w, h) = reader
                    .level_dimensions(level)
                    .map_err(|err| anyhow::anyhow!("{err}"))?;
                println!(
                    "  mip {level}: {w}×{h} · {} B",
                    reader
                        .level_data(level)
                        .map_err(|err| anyhow::anyhow!("{err}"))?
                        .len()
                );
            }
        }
        if let Some(dir) = extract {
            let mip = m.get_one::<u32>("mip").copied().unwrap_or(0);
            let image = reader
                .decode_rgba8(mip, 0, 0)
                .map_err(|err| anyhow::anyhow!("{err}"))?;
            std::fs::create_dir_all(&dir)?;
            let stem = input
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("texture");
            let out = dir.join(format!("{stem}_mip{mip}.png"));
            write_png_rgba8(&out, &image)?;
            println!(
                "已解出 {} · {}×{} · {} B",
                out.display(),
                image.width,
                image.height,
                std::fs::metadata(&out)?.len()
            );
        }
        return Ok(());
    }

    let zlib = m.get_flag("zlib");
    let zstd = m.get_flag("zstd");
    if zlib && zstd {
        anyhow::bail!("--zlib 与 --zstd 不能同时使用");
    }
    let format_name = m
        .get_one::<String>("format")
        .map(String::as_str)
        .unwrap_or("rgba8");
    let format = Ktx2EncodeFormat::from_name(format_name)
        .ok_or_else(|| anyhow::anyhow!("不支持的编码格式：{format_name}"))?;
    let supercompression = if zlib {
        Ktx2Supercompression::Zlib
    } else if zstd {
        Ktx2Supercompression::Zstandard
    } else {
        Ktx2Supercompression::None
    };

    let from_ktx2 = m.get_flag("transcode")
        || input
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("ktx2"));
    let source = if from_ktx2 {
        Ktx2Reader::open(&input)
            .map_err(|err| anyhow::anyhow!("{err}"))?
            .rgba8_preview()
            .map_err(|err| anyhow::anyhow!("{err}"))?
    } else {
        read_png_rgba8(&input)?
    };
    let options = Ktx2EncodeOptions::default()
        .levels(if m.get_flag("mipmaps") {
            Ktx2MipLevels::Full
        } else {
            Ktx2MipLevels::Single
        })
        .supercompression(supercompression);
    let bytes = encode_rgba8(&source, format, options).map_err(|err| anyhow::anyhow!("{err}"))?;
    // 写出前自检：确保运行时 Ktx2Reader 能按容器头与 DFD 读回。
    let reader = Ktx2Reader::from_bytes(bytes.clone())
        .map_err(|err| anyhow::anyhow!("编码自检失败：{err}"))?;
    let out = m
        .get_one::<String>("out")
        .map(PathBuf::from)
        .unwrap_or_else(|| input.with_extension("ktx2"));
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(&out, &bytes)?;
    println!(
        "已写出 {} · {}×{} · {} · {} mip · {} B → {} B",
        out.display(),
        source.width,
        source.height,
        format.label(),
        reader.level_count(),
        source.rgba.len(),
        bytes.len()
    );
    for line in reader.summary_lines() {
        println!("  {line}");
    }
    Ok(())
}

/// 读取 PNG 等位图为行优先 RGBA8。
fn read_png_rgba8(path: &Path) -> anyhow::Result<Ktx2Image> {
    let image = image::open(path)
        .map_err(|err| anyhow::anyhow!("无法解码 {}：{err}", path.display()))?
        .to_rgba8();
    Ok(Ktx2Image {
        width: image.width(),
        height: image.height(),
        rgba: image.into_raw(),
    })
}

/// 将 RGBA8 图像写出为 8 位 PNG。
fn write_png_rgba8(path: &Path, image: &Ktx2Image) -> anyhow::Result<()> {
    use std::io::BufWriter;
    let file = std::fs::File::create(path)?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&image.rgba)?;
    Ok(())
}

fn opts_from(m: &ArgMatches) -> anyhow::Result<PackCliOptions> {
    let name = m
        .get_one::<String>("name")
        .cloned()
        .unwrap_or_else(|| "atlas".to_string());
    if name.is_empty() || name.contains('/') || name.contains('\\') {
        anyhow::bail!("非法图集名称：{name}");
    }
    let defaults = PackOptions::default();
    Ok(PackCliOptions {
        out_dir: m
            .get_one::<String>("out")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(".")),
        name,
        pack: PackOptions {
            padding: m
                .get_one::<u32>("padding")
                .copied()
                .unwrap_or(defaults.padding),
            max_width: m
                .get_one::<u32>("max-width")
                .copied()
                .unwrap_or(defaults.max_width),
            max_height: m
                .get_one::<u32>("max-height")
                .copied()
                .unwrap_or(defaults.max_height),
            power_of_two: m.get_flag("power-of-two"),
        },
        trim: m.get_flag("trim"),
        recursive: m.get_flag("recursive"),
        inputs: m
            .get_many::<String>("inputs")
            .expect("required")
            .cloned()
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rgpui_render::sprite::parse_pack_args;

    /// `assets pack` 与 `atlas-pack` 的参数语义必须一致，避免两套 CLI 漂移。
    #[test]
    fn pack_matches_shared_parser_semantics() {
        let raw = [
            "--out",
            "dist",
            "--name",
            "ui",
            "--padding",
            "3",
            "--max-width",
            "256",
            "--max-height",
            "128",
            "--power-of-two",
            "--trim",
            "--recursive",
            "hero=assets/hero.png",
        ]
        .map(str::to_string);
        let expected = parse_pack_args(raw.clone()).unwrap();
        let matches = command()
            .try_get_matches_from(
                ["assets".to_string(), "pack".to_string()]
                    .into_iter()
                    .chain(raw),
            )
            .unwrap();
        let Some(("pack", m)) = matches.subcommand() else {
            panic!("应有 pack 子命令");
        };
        assert_eq!(opts_from(m).unwrap(), expected);
    }

    #[test]
    fn pack_defaults_match_shared_parser() {
        let expected = parse_pack_args(["a.png".to_string()]).unwrap();
        let matches = command()
            .try_get_matches_from(["assets", "pack", "a.png"])
            .unwrap();
        let Some(("pack", m)) = matches.subcommand() else {
            panic!("应有 pack 子命令");
        };
        assert_eq!(opts_from(m).unwrap(), expected);
    }

    #[test]
    fn pack_rejects_unsafe_name() {
        let matches = command()
            .try_get_matches_from(["assets", "pack", "--name", "../bad", "a.png"])
            .unwrap();
        let Some(("pack", m)) = matches.subcommand() else {
            panic!("应有 pack 子命令");
        };
        assert!(opts_from(m).is_err());
    }

    /// 端到端：目录打包为 RGPK、按键升序、--root 保留相对层级、--list 校验通过。
    #[test]
    fn pak_cli_packs_and_lists() {
        let root = std::env::temp_dir().join(format!("rgpui_cli_pak_{}", std::process::id()));
        let demo = root.join("demo");
        std::fs::create_dir_all(&demo).unwrap();
        let lottie = br#"{"v":"5.9","fr":30,"ip":0,"op":60,"w":320,"h":180,"layers":[]}"#;
        std::fs::write(demo.join("badge.lottie.json"), lottie).unwrap();
        std::fs::write(root.join("note.txt"), b"hello").unwrap();
        let out = root.join("bundle.pak");

        let args = [
            "assets".to_string(),
            "pak".to_string(),
            "--root".to_string(),
            root.to_string_lossy().into_owned(),
            "--out".to_string(),
            out.to_string_lossy().into_owned(),
            demo.to_string_lossy().into_owned(),
            root.join("note.txt").to_string_lossy().into_owned(),
        ];
        let matches = command().try_get_matches_from(args).unwrap();
        run(&matches).unwrap();

        let reader = PakReader::open(&out).unwrap();
        assert_eq!(
            reader.keys(),
            vec![
                AssetKey::new("demo/badge.lottie.json"),
                AssetKey::new("note.txt")
            ]
        );
        assert_eq!(reader.read(&AssetKey::new("note.txt")).unwrap(), b"hello");
        assert_eq!(
            reader
                .read(&AssetKey::new("demo/badge.lottie.json"))
                .unwrap(),
            lottie
        );

        let list_args = [
            "assets".to_string(),
            "pak".to_string(),
            "--list".to_string(),
            out.to_string_lossy().into_owned(),
        ];
        let list_matches = command().try_get_matches_from(list_args).unwrap();
        run(&list_matches).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `assets preview` 对目录与 RGPK 归档均可输出结构化摘要，解析失败应报错。
    #[test]
    fn preview_cli_recognizes_assets_and_reports_errors() {
        let root = std::env::temp_dir().join(format!("rgpui_cli_preview_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("badge.lottie.json"),
            br#"{"v":"5.9","fr":30,"ip":0,"op":60,"w":320,"h":180,"layers":[]}"#,
        )
        .unwrap();
        let dir_matches = command()
            .try_get_matches_from([
                "assets".to_string(),
                "preview".to_string(),
                root.to_string_lossy().into_owned(),
            ])
            .unwrap();
        run(&dir_matches).unwrap();

        let out = root.join("bundle.pak");
        let pak_matches = command()
            .try_get_matches_from([
                "assets".to_string(),
                "pak".to_string(),
                "--root".to_string(),
                root.to_string_lossy().into_owned(),
                "--out".to_string(),
                out.to_string_lossy().into_owned(),
                root.join("badge.lottie.json")
                    .to_string_lossy()
                    .into_owned(),
            ])
            .unwrap();
        run(&pak_matches).unwrap();
        let preview_pak = command()
            .try_get_matches_from([
                "assets".to_string(),
                "preview".to_string(),
                out.to_string_lossy().into_owned(),
            ])
            .unwrap();
        run(&preview_pak).unwrap();

        std::fs::write(
            root.join("broken.lottie.json"),
            br#"{"layers":[],"fr":30,"ip":0,"op":"#,
        )
        .unwrap();
        let broken = command()
            .try_get_matches_from([
                "assets".to_string(),
                "preview".to_string(),
                root.join("broken.lottie.json")
                    .to_string_lossy()
                    .into_owned(),
            ])
            .unwrap();
        assert!(run(&broken).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 构造 Store 方式的最小标准 ZIP，仅供 CLI 端到端测试。
    fn write_test_zip(path: &Path, entries: &[(&str, &[u8])]) {
        use rgpui_render::crc32_ieee;
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let raw_name = name.as_bytes();
            let offset = out.len() as u32;
            let crc = crc32_ieee(data);
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&45u16.to_le_bytes());
            out.extend_from_slice(&0x0800u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(raw_name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(raw_name);
            out.extend_from_slice(data);

            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&45u16.to_le_bytes());
            central.extend_from_slice(&45u16.to_le_bytes());
            central.extend_from_slice(&0x0800u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(raw_name.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&(0o100644u32 << 16).to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(raw_name);
        }
        let cd_offset = out.len() as u32;
        out.extend_from_slice(&central);
        let cd_size = central.len() as u32;
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        std::fs::write(path, out).unwrap();
    }

    /// `assets preview` / `assets pak` 支持 ZIP 输入，并可转换为 RGPK。
    #[test]
    fn zip_cli_previews_and_packs() {
        let root = std::env::temp_dir().join(format!("rgpui_cli_zip_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let zip_path = root.join("bundle.zip");
        let lottie = br#"{"v":"5.9","fr":30,"ip":0,"op":60,"w":320,"h":180,"layers":[]}"#;
        write_test_zip(
            &zip_path,
            &[("demo/badge.lottie.json", lottie), ("note.txt", b"hello")],
        );
        let zip_str = zip_path.to_string_lossy().into_owned();

        let preview = command()
            .try_get_matches_from(["assets".to_string(), "preview".to_string(), zip_str.clone()])
            .unwrap();
        run(&preview).unwrap();

        let out = root.join("converted.pak");
        let pak = command()
            .try_get_matches_from([
                "assets".to_string(),
                "pak".to_string(),
                "--out".to_string(),
                out.to_string_lossy().into_owned(),
                zip_str.clone(),
            ])
            .unwrap();
        run(&pak).unwrap();
        let reader = PakReader::open(&out).unwrap();
        assert_eq!(
            reader.keys(),
            vec![
                AssetKey::new("demo/badge.lottie.json"),
                AssetKey::new("note.txt")
            ]
        );
        assert_eq!(reader.read(&AssetKey::new("note.txt")).unwrap(), b"hello");
        assert_eq!(
            reader
                .read(&AssetKey::new("demo/badge.lottie.json"))
                .unwrap(),
            lottie
        );

        let conflict = command()
            .try_get_matches_from([
                "assets".to_string(),
                "pak".to_string(),
                "--root".to_string(),
                root.to_string_lossy().into_owned(),
                "--out".to_string(),
                out.to_string_lossy().into_owned(),
                zip_str,
            ])
            .unwrap();
        assert!(run(&conflict).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn normalize_key_uses_forward_slashes() {
        assert_eq!(normalize_key("demo/sub/a.json"), "demo/sub/a.json");
        assert_eq!(join_key(Path::new("demo"), "sub/a.json"), "demo/sub/a.json");
        assert_eq!(join_key(Path::new("."), "a.json"), "a.json");
    }

    /// 构造最小 RGBA8 KTX2 文件，供预览命令测试。
    fn write_test_ktx2(path: &Path) {
        let mut out = Vec::new();
        out.extend_from_slice(&[
            0xAB, b'K', b'T', b'X', b' ', b'2', b'0', 0xBB, b'\r', b'\n', 0x1A, b'\n',
        ]);
        out.extend_from_slice(&37u32.to_le_bytes()); // VK_FORMAT_R8G8B8A8_UNORM
        out.extend_from_slice(&1u32.to_le_bytes()); // typeSize
        out.extend_from_slice(&4u32.to_le_bytes()); // width
        out.extend_from_slice(&4u32.to_le_bytes()); // height
        out.extend_from_slice(&0u32.to_le_bytes()); // depth
        out.extend_from_slice(&1u32.to_le_bytes()); // layers
        out.extend_from_slice(&1u32.to_le_bytes()); // faces
        out.extend_from_slice(&1u32.to_le_bytes()); // levels
        out.extend_from_slice(&0u32.to_le_bytes()); // supercompression = none
        out.extend_from_slice(&104u32.to_le_bytes()); // dfdByteOffset
        out.extend_from_slice(&28u32.to_le_bytes()); // dfdByteLength
        out.extend_from_slice(&132u32.to_le_bytes()); // kvdByteOffset
        out.extend_from_slice(&0u32.to_le_bytes()); // kvdByteLength
        out.extend_from_slice(&0u64.to_le_bytes()); // sgdByteOffset
        out.extend_from_slice(&0u64.to_le_bytes()); // sgdByteLength
        out.extend_from_slice(&132u64.to_le_bytes()); // level0 byteOffset
        out.extend_from_slice(&64u64.to_le_bytes()); // level0 byteLength
        out.extend_from_slice(&0u64.to_le_bytes()); // level0 uncompressedByteLength
        // DFD：4 字节总长 + 8 字节 DfdHeader + 16 字节基础头。
        out.extend_from_slice(&28u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // vendorId | descriptorType
        out.extend_from_slice(&2u16.to_le_bytes()); // versionNumber
        out.extend_from_slice(&24u16.to_le_bytes()); // descriptorBlockSize
        out.push(1); // RGBSDA
        out.push(1); // BT709
        out.push(1); // linear
        out.push(0); // flags
        out.extend_from_slice(&[0, 0, 0, 0]); // texelBlockDimension = 1×1×1×1
        out.extend_from_slice(&[4, 0, 0, 0, 0, 0, 0, 0]); // bytesPlane[0] = 4
        out.extend_from_slice(&[0x11u8; 64]); // RGBA8 数据
        assert_eq!(out.len(), 196);
        std::fs::write(path, out).unwrap();
    }

    /// `assets preview` 识别 KTX2 纹理并输出格式与尺寸摘要；损坏文件报错。
    #[test]
    fn preview_cli_recognizes_ktx2() {
        let root = std::env::temp_dir().join(format!("rgpui_cli_ktx2_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("sprite.ktx2");
        write_test_ktx2(&path);
        let matches = command()
            .try_get_matches_from([
                "assets".to_string(),
                "preview".to_string(),
                path.to_string_lossy().into_owned(),
            ])
            .unwrap();
        run(&matches).unwrap();

        let broken = root.join("broken.ktx2");
        std::fs::write(&broken, b"not a ktx2 file").unwrap();
        let matches = command()
            .try_get_matches_from([
                "assets".to_string(),
                "preview".to_string(),
                broken.to_string_lossy().into_owned(),
            ])
            .unwrap();
        assert!(run(&matches).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `assets subset` 端到端：按字符集裁剪字体，输出可被预览解析为合法字体。
    #[test]
    fn subset_cli_creates_smaller_valid_font() {
        let root = std::env::temp_dir().join(format!("rgpui_cli_subset_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let font = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf");
        let text_file = root.join("chars.txt");
        std::fs::write(&text_file, "LEVEL UP").unwrap();
        let out = root.join("out/ui.subset.ttf");
        let matches = command()
            .try_get_matches_from([
                "assets".to_string(),
                "subset".to_string(),
                "--out".to_string(),
                out.to_string_lossy().into_owned(),
                "--chars".to_string(),
                "GAME OVER 123".to_string(),
                "--text-file".to_string(),
                text_file.to_string_lossy().into_owned(),
                "--no-hinting".to_string(),
                font.to_string_lossy().into_owned(),
            ])
            .unwrap();
        run(&matches).unwrap();
        let bytes = std::fs::read(&out).unwrap();
        assert!(bytes.len() < std::fs::metadata(&font).unwrap().len() as usize / 3);
        let value =
            rgpui_render::asset::parse_asset(&AssetKey::new("ui.subset.ttf"), &bytes).unwrap();
        let rgpui_render::AssetValue::Font(parsed) = value else {
            panic!("子集输出应被识别为字体");
        };
        assert!(parsed.metrics().units_per_em >= 1000);
        assert!(parsed.outline('G').is_some());
        assert!(parsed.outline('U').is_some());
        assert!(parsed.outline('Q').is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn subset_cli_requires_charset() {
        let matches = command()
            .try_get_matches_from(["assets", "subset", "--out", "subset.ttf", "font.ttf"])
            .unwrap();
        assert!(run(&matches).is_err());
    }

    /// 端到端：`assets zip` 打包 / 列出 / 解包，并与 RGPK 双向互转。
    #[test]
    fn zip_cli_packs_lists_extracts_and_converts() {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "rgpui_cli_zip_{}_{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let demo = root.join("demo");
        std::fs::create_dir_all(&demo).unwrap();
        let lottie = br#"{"v":"5.9","fr":30,"ip":0,"op":60,"w":320,"h":180,"layers":[]}"#;
        std::fs::write(demo.join("badge.lottie.json"), lottie).unwrap();
        std::fs::write(root.join("note.txt"), b"hello zip").unwrap();
        let zip_path = root.join("bundle.zip");
        let zip_str = zip_path.to_string_lossy().into_owned();

        let matches = command()
            .try_get_matches_from([
                "assets".to_string(),
                "zip".to_string(),
                "--root".to_string(),
                root.to_string_lossy().into_owned(),
                "--out".to_string(),
                zip_str.clone(),
                "--comment".to_string(),
                "rgpui zip".to_string(),
                "--level".to_string(),
                "9".to_string(),
                demo.to_string_lossy().into_owned(),
                root.join("note.txt").to_string_lossy().into_owned(),
            ])
            .unwrap();
        run(&matches).unwrap();
        let bytes = std::fs::read(&zip_path).unwrap();
        assert!(bytes.ends_with(b"rgpui zip"));
        let reader = ZipReader::from_bytes(bytes).unwrap();
        assert_eq!(reader.len(), 2);
        assert_eq!(
            reader.read(&AssetKey::new("note.txt")).unwrap(),
            b"hello zip"
        );
        assert_eq!(
            reader
                .read(&AssetKey::new("demo/badge.lottie.json"))
                .unwrap(),
            lottie
        );

        let list = command()
            .try_get_matches_from([
                "assets".to_string(),
                "zip".to_string(),
                "--list".to_string(),
                zip_str.clone(),
            ])
            .unwrap();
        run(&list).unwrap();

        let extract_dir = root.join("unpacked");
        let extract = command()
            .try_get_matches_from([
                "assets".to_string(),
                "zip".to_string(),
                "--extract".to_string(),
                extract_dir.to_string_lossy().into_owned(),
                zip_str.clone(),
            ])
            .unwrap();
        run(&extract).unwrap();
        assert_eq!(
            std::fs::read(extract_dir.join("note.txt")).unwrap(),
            b"hello zip"
        );
        assert_eq!(
            std::fs::read(extract_dir.join("demo/badge.lottie.json")).unwrap(),
            lottie
        );

        // ZIP → RGPK → ZIP 双向互转，资源键与内容保持一致。
        let pak_path = root.join("bundle.pak");
        let to_pak = command()
            .try_get_matches_from([
                "assets".to_string(),
                "pak".to_string(),
                "--out".to_string(),
                pak_path.to_string_lossy().into_owned(),
                zip_str,
            ])
            .unwrap();
        run(&to_pak).unwrap();
        let pak_reader = PakReader::open(&pak_path).unwrap();
        assert_eq!(pak_reader.len(), 2);
        assert_eq!(
            pak_reader.read(&AssetKey::new("note.txt")).unwrap(),
            b"hello zip"
        );

        let plain_zip = root.join("plain.zip");
        let to_zip = command()
            .try_get_matches_from([
                "assets".to_string(),
                "zip".to_string(),
                "--store".to_string(),
                "--zip64".to_string(),
                "--out".to_string(),
                plain_zip.to_string_lossy().into_owned(),
                pak_path.to_string_lossy().into_owned(),
            ])
            .unwrap();
        run(&to_zip).unwrap();
        let plain_reader = ZipReader::open(&plain_zip).unwrap();
        assert_eq!(plain_reader.len(), 2);
        assert_eq!(
            plain_reader
                .read(&AssetKey::new("demo/badge.lottie.json"))
                .unwrap(),
            lottie
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn zip_cli_rejects_invalid_options() {
        let conflict = command()
            .try_get_matches_from(["assets", "zip", "--list", "--extract", "out", "a.zip"])
            .unwrap();
        assert!(run(&conflict).is_err());

        let root_conflict = command()
            .try_get_matches_from(["assets", "zip", "--root", ".", "a.zip"])
            .unwrap();
        assert!(run(&root_conflict).is_err());

        let bad_level = command()
            .try_get_matches_from(["assets", "zip", "--level", "10", "a.txt"])
            .unwrap();
        assert!(run(&bad_level).is_err());
    }

    #[test]
    fn ktx2_cli_encodes_lists_and_extracts() {
        let root =
            std::env::temp_dir().join(format!("rgpui_cli_ktx2_encode_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let png = root.join("src.png");
        let mut rgba = Vec::new();
        for y in 0..8u32 {
            for x in 0..8u32 {
                if (x + y) % 3 == 0 {
                    rgba.extend_from_slice(&[0, 0, 0, 0]);
                } else {
                    rgba.extend_from_slice(&[32, 128, 200, 255]);
                }
            }
        }
        let source = Ktx2Image {
            width: 8,
            height: 8,
            rgba,
        };
        write_png_rgba8(&png, &source).unwrap();

        let ktx2 = root.join("out.ktx2");
        let encode = command()
            .try_get_matches_from([
                "assets",
                "ktx2",
                "--format",
                "rgba8",
                "--mipmaps",
                "--zstd",
                "--out",
                ktx2.to_str().unwrap(),
                png.to_str().unwrap(),
            ])
            .unwrap();
        run(&encode).unwrap();
        let reader = Ktx2Reader::open(&ktx2).unwrap();
        assert_eq!(reader.format(), Ktx2EncodeFormat::Rgba8.format());
        assert_eq!(reader.level_count(), 4);
        assert_eq!(reader.rgba8_preview().unwrap(), source);

        let list = command()
            .try_get_matches_from(["assets", "ktx2", "--list", ktx2.to_str().unwrap()])
            .unwrap();
        run(&list).unwrap();

        let dir = root.join("out");
        let extract = command()
            .try_get_matches_from([
                "assets",
                "ktx2",
                "--extract",
                dir.to_str().unwrap(),
                "--mip",
                "1",
                ktx2.to_str().unwrap(),
            ])
            .unwrap();
        run(&extract).unwrap();
        let decoded = read_png_rgba8(&dir.join("out_mip1.png")).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 4));

        // 有损 BC3 + ZLIB：alpha 逐像素精确，RGB 有界误差。
        let bc3 = root.join("bc3.ktx2");
        let encode_bc3 = command()
            .try_get_matches_from([
                "assets",
                "ktx2",
                "--format",
                "bc3",
                "--zlib",
                "--out",
                bc3.to_str().unwrap(),
                png.to_str().unwrap(),
            ])
            .unwrap();
        run(&encode_bc3).unwrap();
        let bc3_image = Ktx2Reader::open(&bc3).unwrap().rgba8_preview().unwrap();
        for i in 0..64 {
            assert_eq!(bc3_image.rgba[i * 4 + 3], source.rgba[i * 4 + 3]);
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ktx2_cli_transcodes_between_formats() {
        let root =
            std::env::temp_dir().join(format!("rgpui_cli_ktx2_transcode_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let png = root.join("src.png");
        write_png_rgba8(
            &png,
            &Ktx2Image {
                width: 4,
                height: 4,
                rgba: [40, 180, 220, 255].repeat(16),
            },
        )
        .unwrap();
        let base = root.join("base.ktx2");
        let encode = command()
            .try_get_matches_from([
                "assets",
                "ktx2",
                "--out",
                base.to_str().unwrap(),
                png.to_str().unwrap(),
            ])
            .unwrap();
        run(&encode).unwrap();

        // 输入为 .ktx2 时自动转码；显式 --transcode 也应生效。
        let etc = root.join("etc.ktx2");
        let to_etc = command()
            .try_get_matches_from([
                "assets",
                "ktx2",
                "--format",
                "etc2-rgba8",
                "--out",
                etc.to_str().unwrap(),
                base.to_str().unwrap(),
            ])
            .unwrap();
        run(&to_etc).unwrap();
        let reader = Ktx2Reader::open(&etc).unwrap();
        assert_eq!(reader.format(), Ktx2EncodeFormat::Etc2RgbA8.format());
        assert_eq!((reader.width(), reader.height()), (4, 4));

        let bc1 = root.join("bc1.ktx2");
        let to_bc1 = command()
            .try_get_matches_from([
                "assets",
                "ktx2",
                "--transcode",
                "--format",
                "bc1-rgb",
                "--out",
                bc1.to_str().unwrap(),
                etc.to_str().unwrap(),
            ])
            .unwrap();
        run(&to_bc1).unwrap();
        assert_eq!(
            Ktx2Reader::open(&bc1).unwrap().format(),
            Ktx2EncodeFormat::Bc1Rgb.format()
        );

        let bc7 = root.join("bc7.ktx2");
        let to_bc7 = command()
            .try_get_matches_from([
                "assets",
                "ktx2",
                "--format",
                "bc7",
                "--out",
                bc7.to_str().unwrap(),
                base.to_str().unwrap(),
            ])
            .unwrap();
        run(&to_bc7).unwrap();
        assert_eq!(
            Ktx2Reader::open(&bc7).unwrap().format(),
            Ktx2EncodeFormat::Bc7.format()
        );

        let astc = root.join("astc.ktx2");
        let to_astc = command()
            .try_get_matches_from([
                "assets",
                "ktx2",
                "--format",
                "astc-4x4",
                "--out",
                astc.to_str().unwrap(),
                base.to_str().unwrap(),
            ])
            .unwrap();
        run(&to_astc).unwrap();
        assert_eq!(
            Ktx2Reader::open(&astc).unwrap().format(),
            Ktx2EncodeFormat::Astc4x4.format()
        );
        let astc66 = root.join("astc66.ktx2");
        let to_astc66 = command()
            .try_get_matches_from([
                "assets",
                "ktx2",
                "--format",
                "astc-6x6-srgb",
                "--out",
                astc66.to_str().unwrap(),
                base.to_str().unwrap(),
            ])
            .unwrap();
        run(&to_astc66).unwrap();
        assert_eq!(
            Ktx2Reader::open(&astc66).unwrap().format(),
            Ktx2EncodeFormat::Astc6x6Srgb.format()
        );
        let bc2 = root.join("bc2.ktx2");
        let to_bc2 = command()
            .try_get_matches_from([
                "assets",
                "ktx2",
                "--format",
                "bc2-srgb",
                "--out",
                bc2.to_str().unwrap(),
                base.to_str().unwrap(),
            ])
            .unwrap();
        run(&to_bc2).unwrap();
        assert_eq!(
            Ktx2Reader::open(&bc2).unwrap().format(),
            Ktx2EncodeFormat::Bc2Srgb.format()
        );

        let bc6h = root.join("bc6h.ktx2");
        let to_bc6h = command()
            .try_get_matches_from([
                "assets",
                "ktx2",
                "--format",
                "bc6h-sf16",
                "--out",
                bc6h.to_str().unwrap(),
                base.to_str().unwrap(),
            ])
            .unwrap();
        run(&to_bc6h).unwrap();
        assert_eq!(
            Ktx2Reader::open(&bc6h).unwrap().format(),
            Ktx2EncodeFormat::Bc6hSfloat.format()
        );

        let astc_hdr = root.join("astc_hdr.ktx2");
        let to_astc_hdr = command()
            .try_get_matches_from([
                "assets",
                "ktx2",
                "--format",
                "astc-6x6-hdr",
                "--out",
                astc_hdr.to_str().unwrap(),
                base.to_str().unwrap(),
            ])
            .unwrap();
        run(&to_astc_hdr).unwrap();
        assert_eq!(
            Ktx2Reader::open(&astc_hdr).unwrap().format(),
            Ktx2EncodeFormat::AstcHdr6x6.format()
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ktx2_cli_rejects_invalid_options() {
        let bad_format = command()
            .try_get_matches_from(["assets", "ktx2", "--format", "astc", "a.png"])
            .unwrap();
        assert!(run(&bad_format).is_err());

        let conflict = command()
            .try_get_matches_from(["assets", "ktx2", "--zlib", "--zstd", "a.png"])
            .unwrap();
        assert!(run(&conflict).is_err());
    }

    #[test]
    fn safe_extract_path_blocks_escape() {
        let root = Path::new("out");
        assert_eq!(
            safe_extract_path(root, &AssetKey::new("a/b.json")).unwrap(),
            PathBuf::from("out/a/b.json")
        );
        for bad in [
            "../evil.txt",
            "/abs.txt",
            "a/../b.txt",
            "C:/win.ini",
            "a\\b.txt",
        ] {
            assert!(safe_extract_path(root, &AssetKey::new(bad)).is_err());
        }
    }
}
