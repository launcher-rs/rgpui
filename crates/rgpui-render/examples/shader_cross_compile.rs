//! WGSL → HLSL / MSL / SPIR-V 交叉编译可行性验证。
//!
//! ```bash
//! cargo run -p rgpui-render --features shader-lab --example shader_cross_compile
//! cargo run -p rgpui-render --features shader-lab --example shader_cross_compile -- --out /tmp/shaders
//! ```

use std::env;
use std::fs;
use std::path::PathBuf;

use rgpui_render::shader::{BUILTIN_SHADERS, ShaderBackend, compile_wgsl, validate_wgsl};

fn main() {
    let mut out_dir: Option<PathBuf> = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--out" {
            out_dir = args.next().map(PathBuf::from);
        }
    }
    if let Some(dir) = &out_dir {
        fs::create_dir_all(dir).expect("无法创建输出目录");
    }

    println!("WGSL 效果槽交叉编译验证（naga · 基础能力集）");
    for shader in BUILTIN_SHADERS {
        validate_wgsl(shader.wgsl).expect("内置样例 WGSL 应通过校验");
        println!("\n[{}] wgsl {} bytes", shader.name, shader.wgsl.len());
        for backend in ShaderBackend::cross_targets() {
            let compiled = compile_wgsl(shader.wgsl, backend)
                .unwrap_or_else(|err| panic!("{} → {} 失败：{err}", shader.name, backend.name()));
            println!(
                "  {:?} -> {:>6} bytes",
                backend.name(),
                compiled.len_bytes()
            );
            if let Some(dir) = &out_dir {
                let ext = match backend {
                    ShaderBackend::SpirV => "spv",
                    other => other.name(),
                };
                let path = dir.join(format!("{}.{ext}", shader.name));
                let bytes: Vec<u8> = if backend == ShaderBackend::SpirV {
                    compiled
                        .spirv_words
                        .iter()
                        .flat_map(|word| word.to_le_bytes())
                        .collect()
                } else {
                    compiled.source.into_bytes()
                };
                fs::write(&path, bytes).expect("无法写出编译产物");
            }
        }
    }
    if let Some(dir) = &out_dir {
        println!("\n产物已写入 {}", dir.display());
    }
}
