//! `rgpui-dev`：自研开发服务 CLI，目标是把 `dx serve --hot-patch` 从依赖链里拿掉。
//!
//! 现状（S1）：胖构建 + 符号表。完整实施地图见 `docs/own-cli.md`。
//!
//! ```text
//! rgpui-dev build   [--bin <名字>] [--profile rgpui-hot] [--features hot-reload]
//! rgpui-dev symbols --exe <exe 路径> [--filter render]
//! ```

mod fat;
mod symbols;

use std::path::PathBuf;

use anyhow::{Context, Result};

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mode = args.first().cloned().unwrap_or_else(|| "help".into());
    if !args.is_empty() {
        args.remove(0);
    }
    match mode.as_str() {
        "build" => cmd_build(args),
        "symbols" => cmd_symbols(args),
        "-h" | "--help" | "help" => {
            print_help();
            Ok(())
        }
        other => anyhow::bail!("不认识的子命令：{other}（--help 看用法）"),
    }
}

fn cmd_build(args: Vec<String>) -> Result<()> {
    let mut opts = fat::Options {
        package: None,
        bin: None,
        profile: "rgpui-hot".into(),
        features: "hot-reload".into(),
        passthrough: Vec::new(),
    };

    let mut rest = args.into_iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--package" => opts.package = Some(take(&mut rest, "--package")?),
            "--bin" => opts.bin = Some(take(&mut rest, "--bin")?),
            "--profile" => opts.profile = take(&mut rest, "--profile")?,
            "--features" => opts.features = take(&mut rest, "--features")?,
            "--" => {
                opts.passthrough.extend(rest.by_ref());
            }
            other => anyhow::bail!("不认识的参数：{other}（--help 看用法）"),
        }
    }

    let artifact = fat::build(&opts)?;
    println!("exe : {}", artifact.exe.display());
    match &artifact.pdb {
        Some(pdb) => println!("pdb : {}", pdb.display()),
        None => println!("pdb : 没找到（这个 profile 可能没开调试信息，符号表读不了）"),
    }
    Ok(())
}

fn cmd_symbols(args: Vec<String>) -> Result<()> {
    let mut exe: Option<PathBuf> = None;
    let mut pdb: Option<PathBuf> = None;
    let mut filter = String::from("render");
    let mut limit = 5usize;

    let mut rest = args.into_iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--exe" => exe = Some(PathBuf::from(take(&mut rest, "--exe")?)),
            "--pdb" => pdb = Some(PathBuf::from(take(&mut rest, "--pdb")?)),
            "--filter" => filter = take(&mut rest, "--filter")?,
            "--limit" => limit = take(&mut rest, "--limit")?.parse()?,
            other => anyhow::bail!("不认识的参数：{other}（--help 看用法）"),
        }
    }

    let exe = exe.context("需要 --exe（或先跑 `rgpui-dev build`）")?;
    let pdb = pdb
        .or_else(|| {
            let sibling = exe.with_extension("pdb");
            sibling.is_file().then_some(sibling)
        })
        .with_context(|| format!("{} 旁边没有同名 PDB，用 --pdb 指定", exe.display()))?;

    println!("exe : {}", exe.display());
    println!("pdb : {}", pdb.display());

    let table = symbols::load(&pdb)?;
    println!(
        "符号：{} 个（public {} / data {}）",
        table.symbols.len(),
        table.publics,
        table.data
    );

    // 跳板表的 aslr_reference 就是主模块 `main` 的地址；拿不到说明符号没公开，
    // 后面的补丁全都做不了，所以单独报一行。
    match table.get("main") {
        Some(rva) => println!("main: RVA 0x{rva:x}（跳板表的 aslr_reference 基准）"),
        None => println!("main: ⚠️ 没找到 `main` 符号，跳板表没法建（检查 /DEBUG 与 publics）"),
    }

    let hits = table.matching(&filter);
    println!(
        "含 “{filter}” 的符号 {} 个{}",
        hits.len(),
        if hits.is_empty() { "" } else { "：" }
    );
    for (name, rva) in hits.iter().take(limit) {
        println!(" 0x{rva:08x}  {name}");
    }
    Ok(())
}

fn take(rest: &mut impl Iterator<Item = String>, flag: &str) -> Result<String> {
    rest.next().with_context(|| format!("{flag} 需要一个值"))
}

fn print_help() {
    println!(
        "rgpui-dev —— 自研开发服务 CLI（替代 dx 的第 1 步：胖构建 + 符号表）\n\n\
         用法：\n  \
           rgpui-dev build   [--bin <名字>] [--package <包>] [--profile rgpui-hot] \
         [--features hot-reload] [-- <cargo 参数>]\n  \
           rgpui-dev symbols --exe <exe 路径> [--pdb <pdb 路径>] [--filter <子串>] [--limit N]\n\n\
         build：调 cargo 构建并打印 exe / pdb 位置（用 --message-format=json 定位，不猜目录）。\n\
         symbols：解析 PDB 的「符号名 → RVA」，打印总数、main 的 RVA 和匹配子串的符号。\n\n\
         后续阶段（薄构建 / stub.o / 跳板表 / devserver）见 docs/own-cli.md。"
    );
}
