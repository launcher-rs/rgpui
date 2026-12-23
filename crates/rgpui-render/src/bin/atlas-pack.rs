//! `atlas-pack`：把一组 PNG 精灵打包为单张图集 RGBA8 PNG 与 JSON 清单。
//!
//! 由 `atlas-cli` feature 启用，仅工具链依赖 `image` / `png`；运行时只需
//! `rgpui_render::sprite::Atlas::from_manifest` 读取清单，无需编解码器。
//!
//! ```text
//! atlas-pack --out assets --name icons --padding 2 --power-of-two assets/icons/*.png
//! atlas-pack --out assets --name icons --trim --recursive assets/raw
//! ```
//!
//! 输入既可是 `path.png`（以文件名作精灵名），也可是 `name=path.png`（显式指定清单键）；
//! 目录参数会收集其中的 PNG（配合 `--recursive` 递归子目录，以相对路径拼合精灵名）。

use std::collections::BTreeSet;
use std::env;
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rgpui_render::sprite::{
    Atlas, AtlasManifest, MANIFEST_VERSION, PackOptions, PackerInput, pack_atlas,
};

const HELP: &str = "\
atlas-pack — 将 PNG 精灵打包为图集与 JSON 清单

用法: atlas-pack [选项] <输入...>

输入:
  path.png            以文件名（不含扩展名）作为精灵名
  name=path.png       显式指定清单中的精灵名
  <目录>              收集目录下 PNG（用 --recursive 递归子目录）

选项:
  -o, --out <DIR>     输出目录（默认当前目录）
  -n, --name <NAME>   图集与清单文件名（默认 atlas）
      --padding <N>   四周与帧间留白像素（默认 1）
      --max-width <N> 图集最大宽度（默认 1024）
      --max-height <N> 图集最大高度（默认 1024）
      --power-of-two  将最终图集尺寸向上对齐到 2 的幂
      --trim          裁剪每个精灵四周的全透明像素
      --recursive     递归收集目录中的 PNG
  -h, --help          显示此帮助
";

#[derive(Debug, PartialEq, Eq)]
struct Options {
    out_dir: PathBuf,
    name: String,
    pack: PackOptions,
    trim: bool,
    recursive: bool,
    inputs: Vec<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            out_dir: PathBuf::from("."),
            name: "atlas".to_string(),
            pack: PackOptions::default(),
            trim: false,
            recursive: false,
            inputs: Vec::new(),
        }
    }
}

fn parse_args<I>(args: I) -> Result<Options, String>
where
    I: IntoIterator<Item = String>,
{
    let mut opts = Options::default();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Err(String::new()),
            "-o" | "--out" => {
                opts.out_dir =
                    PathBuf::from(iter.next().ok_or_else(|| format!("选项 {arg} 缺少参数"))?);
            }
            "-n" | "--name" => {
                opts.name = iter.next().ok_or_else(|| format!("选项 {arg} 缺少参数"))?;
                if opts.name.is_empty() || opts.name.contains('/') || opts.name.contains('\\') {
                    return Err(format!("非法图集名称：{}", opts.name));
                }
            }
            "--padding" => {
                opts.pack.padding = parse_u32(&arg, iter.next())?;
            }
            "--max-width" => {
                opts.pack.max_width = parse_u32(&arg, iter.next())?;
            }
            "--max-height" => {
                opts.pack.max_height = parse_u32(&arg, iter.next())?;
            }
            "--power-of-two" => opts.pack.power_of_two = true,
            "--trim" => opts.trim = true,
            "--recursive" => opts.recursive = true,
            _ if arg.starts_with('-') => return Err(format!("未知选项：{arg}")),
            _ => opts.inputs.push(arg),
        }
    }
    if opts.inputs.is_empty() {
        return Err("至少需要一张输入图片或目录".to_string());
    }
    Ok(opts)
}

fn parse_u32(flag: &str, value: Option<String>) -> Result<u32, String> {
    let value = value.ok_or_else(|| format!("选项 {flag} 缺少参数"))?;
    value
        .parse::<u32>()
        .map_err(|_| format!("选项 {flag} 需要非负整数，实际为 {value}"))
}

fn is_png(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
}

fn decode_input(name: String, path: &Path) -> Result<PackerInput, String> {
    let image = image::open(path)
        .map_err(|err| format!("无法解码 {}：{err}", path.display()))?
        .to_rgba8();
    PackerInput::new(name, image.width(), image.height(), image.into_raw())
        .map_err(|err| err.to_string())
}

fn collect_dir(
    dir: &Path,
    base: &Path,
    recursive: bool,
    out: &mut Vec<PackerInput>,
) -> Result<(), String> {
    let entries =
        fs::read_dir(dir).map_err(|err| format!("无法读取目录 {}：{err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("读取目录项失败：{err}"))?;
        let path = entry.path();
        if path.is_dir() {
            if recursive {
                collect_dir(&path, base, recursive, out)?;
            }
            continue;
        }
        if !is_png(&path) {
            continue;
        }
        let rel = path.strip_prefix(base).unwrap_or(&path);
        let mut parts: Vec<String> = rel
            .parent()
            .and_then(Path::to_str)
            .map(|parent| {
                parent
                    .split(|c| c == '/' || c == '\\')
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
                    .collect()
            })
            .unwrap_or_default();
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(|| format!("非法文件名：{}", path.display()))?;
        parts.push(stem.to_string());
        out.push(decode_input(parts.join("_"), &path)?);
    }
    Ok(())
}

fn collect_inputs(specs: &[String], recursive: bool) -> Result<Vec<PackerInput>, String> {
    let mut inputs = Vec::new();
    for spec in specs {
        let (name, path) = match spec.split_once('=') {
            Some((name, path)) => (name.to_string(), PathBuf::from(path)),
            None => {
                let path = PathBuf::from(spec);
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .ok_or_else(|| format!("非法输入路径：{spec}"))?;
                (stem.to_string(), path)
            }
        };
        if path.is_dir() {
            let base = path.clone();
            collect_dir(&path, &base, recursive, &mut inputs)?;
        } else {
            inputs.push(decode_input(name, &path)?);
        }
    }
    let mut seen = BTreeSet::new();
    for input in &inputs {
        if !seen.insert(input.name.as_str()) {
            return Err(format!("精灵名称重复：{}", input.name));
        }
    }
    Ok(inputs)
}

/// 裁剪四周全透明像素；若整张图透明则保留 1×1 像素。
fn trim_rgba(input: PackerInput) -> PackerInput {
    let width = input.width as usize;
    let height = input.height as usize;
    let mut left = width;
    let mut top = height;
    let mut right = 0usize;
    let mut bottom = 0usize;
    for y in 0..height {
        for x in 0..width {
            if input.pixels[(y * width + x) * 4 + 3] != 0 {
                left = left.min(x);
                top = top.min(y);
                right = right.max(x + 1);
                bottom = bottom.max(y + 1);
            }
        }
    }
    if left >= right || top >= bottom {
        return PackerInput::new(input.name, 1, 1, vec![0; 4]).expect("1×1 透明像素合法");
    }
    let new_w = right - left;
    let new_h = bottom - top;
    let mut pixels = Vec::with_capacity(new_w * new_h * 4);
    for y in top..bottom {
        let start = (y * width + left) * 4;
        pixels.extend_from_slice(&input.pixels[start..start + new_w * 4]);
    }
    PackerInput::new(input.name, new_w as u32, new_h as u32, pixels).expect("裁剪后尺寸合法")
}

fn write_png(path: &Path, atlas: &Atlas) -> Result<(), String> {
    let file = File::create(path).map_err(|err| format!("无法创建 {}：{err}", path.display()))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), atlas.width(), atlas.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|err| format!("PNG 头写入失败：{err}"))?;
    writer
        .write_image_data(atlas.pixels())
        .map_err(|err| format!("PNG 数据写入失败：{err}"))
}

#[derive(Debug, PartialEq, Eq)]
struct Report {
    sprites: usize,
    width: u32,
    height: u32,
    padding: u32,
    manifest: AtlasManifest,
}

fn run(opts: Options) -> Result<Report, String> {
    let mut inputs = collect_inputs(&opts.inputs, opts.recursive)?;
    if opts.trim {
        inputs = inputs.into_iter().map(trim_rgba).collect();
    }
    let packed = pack_atlas(&inputs, opts.pack).map_err(|err| err.to_string())?;
    let atlas = packed.atlas();
    let manifest = packed.manifest().clone();

    fs::create_dir_all(&opts.out_dir)
        .map_err(|err| format!("无法创建输出目录 {}：{err}", opts.out_dir.display()))?;
    let png_path = opts.out_dir.join(format!("{}.png", opts.name));
    let json_path = opts.out_dir.join(format!("{}.json", opts.name));
    write_png(&png_path, atlas)?;
    let json = packed.to_json();
    fs::write(&json_path, json)
        .map_err(|err| format!("无法写入 {}：{err}", json_path.display()))?;

    // 自检：清单往返后像素与区域必须与打包结果一致。
    let raw = fs::read_to_string(&json_path).map_err(|err| format!("无法读回清单：{err}"))?;
    let parsed = AtlasManifest::from_json(&raw).map_err(|err| err.to_string())?;
    let restored =
        Atlas::from_manifest(&parsed, atlas.pixels().to_vec()).map_err(|err| err.to_string())?;
    if restored.regions().len() != atlas.regions().len()
        || atlas
            .regions()
            .iter()
            .any(|(name, region)| restored.region(name) != Some(*region))
    {
        return Err("清单往返校验失败：区域不一致".to_string());
    }

    Ok(Report {
        sprites: inputs.len(),
        width: atlas.width(),
        height: atlas.height(),
        padding: opts.pack.padding,
        manifest,
    })
}

fn main() -> ExitCode {
    let args = env::args().skip(1).collect::<Vec<_>>();
    match parse_args(args) {
        Err(msg) if msg.is_empty() => {
            print!("{HELP}");
            ExitCode::SUCCESS
        }
        Err(msg) => {
            eprintln!("atlas-pack: {msg}\n\n{HELP}");
            ExitCode::FAILURE
        }
        Ok(opts) => match run(opts) {
            Ok(report) => {
                println!(
                    "atlas-pack: {} sprites -> {}×{} · padding {} · version {}",
                    report.sprites, report.width, report.height, report.padding, MANIFEST_VERSION
                );
                ExitCode::SUCCESS
            }
            Err(msg) => {
                eprintln!("atlas-pack: {msg}");
                ExitCode::FAILURE
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    fn rgba(width: u32, height: u32, pixel: [u8; 4]) -> Vec<u8> {
        (0..width * height).flat_map(|_| pixel).collect()
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("系统时间有效")
            .as_nanos();
        let dir = env::temp_dir().join(format!("rgpui-atlas-pack-{tag}-{nanos}"));
        fs::create_dir_all(&dir).expect("临时目录可创建");
        dir
    }

    fn write_test_png(path: &Path, width: u32, height: u32, pixels: &[u8]) {
        let file = File::create(path).expect("测试 PNG 可创建");
        let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .expect("PNG 头")
            .write_image_data(pixels)
            .expect("PNG 数据");
    }

    #[test]
    fn parses_defaults_and_flags() {
        let opts = parse_args(["a.png".to_string()]).unwrap();
        assert_eq!(opts.name, "atlas");
        assert_eq!(opts.out_dir, PathBuf::from("."));
        assert_eq!(opts.pack, PackOptions::default());
        assert!(!opts.trim);
        assert!(!opts.recursive);
        assert_eq!(opts.inputs, ["a.png"]);

        let opts = parse_args(
            [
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
            .map(str::to_string),
        )
        .unwrap();
        assert_eq!(opts.out_dir, PathBuf::from("dist"));
        assert_eq!(opts.name, "ui");
        assert_eq!(opts.pack.padding, 3);
        assert_eq!(opts.pack.max_width, 256);
        assert_eq!(opts.pack.max_height, 128);
        assert!(opts.pack.power_of_two);
        assert!(opts.trim);
        assert!(opts.recursive);
        assert_eq!(opts.inputs, ["hero=assets/hero.png"]);
    }

    #[test]
    fn rejects_invalid_arguments() {
        assert!(parse_args(Vec::<String>::new()).is_err());
        assert!(parse_args(["--unknown", "a.png"].map(str::to_string)).is_err());
        assert!(parse_args(["--padding", "x", "a.png"].map(str::to_string)).is_err());
        assert!(parse_args(["--name", "../bad", "a.png"].map(str::to_string)).is_err());
        assert!(parse_args(["--help".to_string()]).unwrap_err().is_empty());
    }

    #[test]
    fn trims_transparent_border_and_handles_fully_empty() {
        let mut pixels = rgba(5, 5, [0; 4]);
        pixels[(2 * 5 + 2) * 4] = 10;
        pixels[(2 * 5 + 2) * 4 + 3] = 255;
        pixels[(2 * 5 + 3) * 4] = 20;
        pixels[(2 * 5 + 3) * 4 + 3] = 255;
        let trimmed = trim_rgba(PackerInput::new("dot", 5, 5, pixels).unwrap());
        assert_eq!((trimmed.width, trimmed.height), (2, 1));
        assert_eq!(&trimmed.pixels[0..4], &[10, 0, 0, 255]);
        assert_eq!(&trimmed.pixels[4..8], &[20, 0, 0, 255]);

        let empty = trim_rgba(PackerInput::new("empty", 3, 3, rgba(3, 3, [0; 4])).unwrap());
        assert_eq!((empty.width, empty.height), (1, 1));
        assert_eq!(empty.pixels, vec![0; 4]);
    }

    #[test]
    fn packs_png_files_writes_manifest_and_roundtrips() {
        let dir = temp_dir("roundtrip");
        let input_dir = dir.join("raw");
        let out_dir = dir.join("out");
        fs::create_dir_all(&input_dir).unwrap();

        let red = rgba(4, 3, [255, 0, 0, 255]);
        let blue = rgba(2, 6, [0, 0, 255, 255]);
        write_test_png(&input_dir.join("red.png"), 4, 3, &red);
        write_test_png(&input_dir.join("blue.png"), 2, 6, &blue);

        let opts = parse_args(
            [
                "--out",
                out_dir.to_str().unwrap(),
                "--name",
                "game",
                "--padding",
                "2",
                "--power-of-two",
                "hero=red.png",
                "blue.png",
            ]
            .map(str::to_string),
        )
        .unwrap();
        // 用绝对路径覆盖相对测试输入。
        let mut opts = opts;
        opts.inputs = vec![
            format!("hero={}", input_dir.join("red.png").display()),
            input_dir.join("blue.png").display().to_string(),
        ];
        let report = run(opts).unwrap();
        assert_eq!(report.sprites, 2);
        assert_eq!(report.padding, 2);
        assert_eq!(report.manifest.version, MANIFEST_VERSION);
        assert_eq!(report.manifest.regions.len(), 2);
        assert_eq!(report.width, report.width.next_power_of_two());
        assert_eq!(report.height, report.height.next_power_of_two());

        let png_bytes = fs::read(out_dir.join("game.png")).unwrap();
        let decoded = image::load_from_memory(&png_bytes).unwrap().to_rgba8();
        assert_eq!(
            (decoded.width(), decoded.height()),
            (report.width, report.height)
        );
        let json = fs::read_to_string(out_dir.join("game.json")).unwrap();
        let parsed = AtlasManifest::from_json(&json).unwrap();
        let restored = Atlas::from_manifest(&parsed, decoded.into_raw()).unwrap();
        let hero = restored.region("hero").unwrap();
        for y in 0..hero.height as usize {
            for x in 0..hero.width as usize {
                let idx = ((hero.y as usize + y) * report.width as usize + hero.x as usize + x) * 4;
                assert_eq!(&restored.pixels()[idx..idx + 4], &[255, 0, 0, 255]);
            }
        }
        let blue_region = restored.region("blue").unwrap();
        assert_eq!((blue_region.width, blue_region.height), (2, 6));
        assert_eq!(
            &restored.pixels()
                [(blue_region.y as usize * report.width as usize + blue_region.x as usize) * 4..]
                [..4],
            &[0, 0, 255, 255]
        );

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn collects_directory_recursively_with_relative_names() {
        let dir = temp_dir("recursive");
        let nested = dir.join("sub");
        fs::create_dir_all(&nested).unwrap();
        write_test_png(&dir.join("a.png"), 2, 2, &rgba(2, 2, [1, 2, 3, 255]));
        write_test_png(&nested.join("b.png"), 2, 2, &rgba(2, 2, [4, 5, 6, 255]));

        let inputs = collect_inputs(&[dir.display().to_string()], true).unwrap();
        let names: BTreeSet<&str> = inputs.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["a", "sub_b"].into_iter().collect());

        let flat = collect_inputs(&[dir.display().to_string()], false).unwrap();
        assert_eq!(flat.len(), 1);
        assert_eq!(flat[0].name, "a");

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rejects_duplicate_names() {
        let dir = temp_dir("dup");
        write_test_png(&dir.join("a.png"), 2, 2, &rgba(2, 2, [1, 2, 3, 255]));
        let spec = format!("same={}", dir.join("a.png").display());
        let err = collect_inputs(&[spec.clone(), spec], false).unwrap_err();
        assert!(err.contains("重复"), "实际：{err}");
        fs::remove_dir_all(&dir).unwrap();
    }
}
