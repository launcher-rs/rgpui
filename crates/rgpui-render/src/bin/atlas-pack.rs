//! `atlas-pack`：把一组 PNG 精灵打包为单张图集 RGBA8 PNG 与 JSON 清单。
//!
//! 由 `atlas-cli` feature 启用，仅工具链依赖 `image` / `png`；运行时只需
//! `rgpui_render::sprite::Atlas::from_manifest` 读取清单，无需编解码器。
//!
//! 打包核心与核心 CLI 的 `rgpui assets pack` 共用，见 [`rgpui_render::sprite::pack_png_files`]。
//!
//! ```text
//! atlas-pack --out assets --name icons --padding 2 --power-of-two assets/icons/*.png
//! atlas-pack --out assets --name icons --trim --recursive assets/raw
//! ```

use std::env;
use std::process::ExitCode;

use rgpui_render::sprite::{PACK_HELP, format_report, pack_png_files, parse_pack_args};

const HELP: &str = "\
atlas-pack — 将 PNG 精灵打包为图集与 JSON 清单

用法: atlas-pack [选项] <输入...>

";

fn main() -> ExitCode {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let help = format!("{HELP}{PACK_HELP}");
    match parse_pack_args(args) {
        Err(msg) if msg.is_empty() => {
            print!("{help}");
            ExitCode::SUCCESS
        }
        Err(msg) => {
            eprintln!("atlas-pack: {msg}\n\n{help}");
            ExitCode::FAILURE
        }
        Ok(opts) => match pack_png_files(opts) {
            Ok(report) => {
                println!("{}", format_report("atlas-pack", &report));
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
    use super::*;

    #[test]
    fn help_lists_all_shared_options() {
        assert!(HELP.contains("用法: atlas-pack"));
        for flag in [
            "--out",
            "--name",
            "--padding",
            "--max-width",
            "--max-height",
            "--power-of-two",
            "--trim",
            "--recursive",
        ] {
            assert!(PACK_HELP.contains(flag), "帮助缺少 {flag}");
        }
    }
}
