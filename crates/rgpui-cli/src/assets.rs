//! 资产工具：`rgpui assets pack` 把 PNG 精灵打包为图集 PNG + JSON 清单。
//!
//! 与 `rgpui-render` 的 `atlas-pack` 共用 [`rgpui_render::sprite::pack_png_files`] 打包核心，
//! 参数语义与输出格式保持一致，避免两套实现漂移。

use std::path::PathBuf;

use clap::{Arg, ArgAction, ArgMatches, Command};
use rgpui_render::sprite::{PackCliOptions, PackOptions, format_report, pack_png_files};

/// 构建 `assets` 命令树。
pub fn command() -> Command {
    Command::new("assets")
        .about("资产处理工具（PNG 图集打包）")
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
}

/// 执行 `assets` 子命令。
pub fn run(matches: &ArgMatches) -> anyhow::Result<()> {
    match matches.subcommand() {
        Some(("pack", m)) => {
            let report = pack_png_files(opts_from(m)?).map_err(|err| anyhow::anyhow!("{err}"))?;
            println!("{}", format_report("rgpui assets pack", &report));
            Ok(())
        }
        _ => unreachable!("subcommand_required"),
    }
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
}
