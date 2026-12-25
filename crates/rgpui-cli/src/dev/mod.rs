//! `rgpui dev`：自研开发服务（把 `dx serve --hot-patch` 从依赖链里拿掉）的实现。
//!
//! 现状：S1 胖构建 + 符号表；S2 链接垫片；S3 thin 补丁 + stub.o；S4 跳板表 + devserver。
//! 完整地图见 `docs/own-cli.md`。
//!
//! ```text
//! rgpui dev build      [--bin <名字>] [--profile rgpui-hot] [--features hot-reload]
//! rgpui dev symbols    --exe <exe 路径> [--filter render]
//! rgpui dev link-probe [--bin <名字>] [--real-linker <link.exe>] [--dump]
//! rgpui dev link-dll   [--bin <名字>] [--out patch.dll] [--extra <参数>]
//! rgpui dev patch      [--bin <名字>] [--out patch.dll] [--exe <旧 exe>] [--aslr-reference N]
//! rgpui dev jump       --patch <patch.dll|patch.so> --exe <旧 exe|旧 so> [--elf] [--out jump.json]
//! rgpui dev serve      [--bin <名字>] [--port 9898] [--src <目录>] [--target-dir <目录>]
//! rgpui dev watch      [--src <目录>]... [--interval <毫秒>] [--once]
//! ```

pub mod android_serve;
mod devserver;
mod fat;
mod fingerprint;
mod guard;
mod jump;
#[cfg(target_os = "linux")]
mod linux_serve;
pub(crate) mod serve;
mod shim;
mod stub;
mod symbols;
mod thin;
mod watch;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

/// 交互界面发给开发内核的指令（行式 CLI 永远不发送）。
///
/// 桌面 `dev serve` 与 Android `android dev` 共用同一套语义，控制台面板
/// 只需把按键转成这里的值；内核在等待与监视循环里主动轮询。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DevCommand {
    /// 不等保存，立刻重编译并下发补丁（TUI 的 `r`）。
    Reload,
    /// 重启应用并等它重连（TUI 的 `R`）。
    Restart,
    /// 结束会话（TUI 的 `q`）。
    Quit,
}

/// 主 CLI 的 `rgpui dev` 子命令把原样参数透传进来（`dev` 本身已被 clap 吃掉）。
pub fn run(mut args: Vec<String>) -> Result<()> {
    let mode = args.first().cloned().unwrap_or_else(|| "help".into());
    if !args.is_empty() {
        args.remove(0);
    }
    // 子命令后面跟 `--help` / `-h` 时打印总帮助，而不是被各子命令的参数解析当成未知参数报错。
    // `--` 之后的参数是透传给 cargo 的，不在这里拦截。
    if args
        .iter()
        .take_while(|a| a.as_str() != "--")
        .any(|a| a == "-h" || a == "--help")
    {
        print_help();
        return Ok(());
    }
    match mode.as_str() {
        "build" => cmd_build(args),
        "symbols" => cmd_symbols(args),
        "link-probe" => cmd_link_probe(args),
        "link-dll" => cmd_link_dll(args),
        "patch" => cmd_patch(args),
        "jump" => cmd_jump(args),
        "serve" => cmd_serve(args),
        "watch" => cmd_watch(args),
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
        target_dir: None,
        passthrough: Vec::new(),
    };

    let mut rest = args.into_iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--package" => opts.package = Some(take(&mut rest, "--package")?),
            "--bin" => opts.bin = Some(take(&mut rest, "--bin")?),
            "--profile" => opts.profile = take(&mut rest, "--profile")?,
            "--features" => opts.features = take(&mut rest, "--features")?,
            "--target-dir" => {
                opts.target_dir = Some(PathBuf::from(take(&mut rest, "--target-dir")?))
            }
            "--" => {
                opts.passthrough.extend(rest.by_ref());
            }
            other => anyhow::bail!("不认识的参数：{other}（--help 看用法）"),
        }
    }

    let out = crate::output::plain();
    let artifact = fat::build(&opts, &out)?;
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

    let exe = exe.context("需要 --exe（或先跑 `rgpui dev build`）")?;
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
    if let Ok(all) = symbols::all_named(&pdb, "main") {
        if all.len() > 1 {
            println!(
                "  ⚠️ PDB 里有 {} 条 main：{}",
                all.len(),
                all.iter()
                    .map(|(_, rva)| format!("0x{rva:x}"))
                    .collect::<Vec<_>>()
                    .join("、")
            );
        }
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

fn cmd_link_probe(args: Vec<String>) -> Result<()> {
    let mut opts = shim::ProbeOptions {
        package: None,
        bin: None,
        profile: "rgpui-hot".into(),
        features: "hot-reload".into(),
        target_dir: None,
        real_linker: None,
        keep_objects: false,
    };
    let mut dump = false;

    let mut rest = args.into_iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--package" => opts.package = Some(take(&mut rest, "--package")?),
            "--bin" => opts.bin = Some(take(&mut rest, "--bin")?),
            "--profile" => opts.profile = take(&mut rest, "--profile")?,
            "--features" => opts.features = take(&mut rest, "--features")?,
            "--target-dir" => {
                opts.target_dir = Some(PathBuf::from(take(&mut rest, "--target-dir")?))
            }
            "--real-linker" => {
                opts.real_linker = Some(PathBuf::from(take(&mut rest, "--real-linker")?))
            }
            "--dump" => dump = true,
            other => anyhow::bail!("不认识的参数：{other}（--help 看用法）"),
        }
    }

    let out = crate::output::plain();
    let probe = shim::probe(&opts, &out)?;
    println!("\n垫片 {}", probe.shim.display());
    println!("抓到 {} 次链接：", probe.commands.len());
    for (index, cmd) in probe.commands.iter().enumerate() {
        let main = probe
            .main_link(opts.bin.as_deref())
            .map(|m| std::ptr::eq(m, cmd))
            .unwrap_or(false);
        println!(
            "  [{}] {}{}",
            index + 1,
            cmd.summary(),
            if main { "  ← 主链接" } else { "" }
        );
    }

    let Some(main) = probe.main_link(opts.bin.as_deref()) else {
        anyhow::bail!("抓到 {} 次链接，但没有一次输出 .exe", probe.commands.len());
    };

    println!("\n主链接：{}", main.output.display());
    println!(
        "对象文件 {} 个，库 {} 个，库路径 {} 个",
        main.objects.len(),
        main.libs.len(),
        main.libdirs.len()
    );
    println!("\n库（出现次数前 8）：");
    for (lib, count) in shim::lib_histogram(main).iter().take(8) {
        println!("  ×{count:<3} {lib}");
    }
    println!("\n对象文件（前 5）：");
    for object in main.objects.iter().take(5) {
        println!("  {}", object.display());
    }
    println!("\n库路径（前 5）：");
    for dir in main.libdirs.iter().take(5) {
        println!("  {}", dir.display());
    }
    if dump {
        println!(
            "\n全部参数（{} 条）：",
            main.flags.len() + main.objects.len() + main.libs.len()
        );
        for flag in &main.flags {
            println!("  {flag}");
        }
    } else {
        println!("\n（加 --dump 看完整参数列表）");
    }
    Ok(())
}

fn cmd_link_dll(args: Vec<String>) -> Result<()> {
    let mut opts = shim::ProbeOptions {
        package: None,
        bin: None,
        profile: "rgpui-hot".into(),
        features: "hot-reload".into(),
        target_dir: None,
        real_linker: None,
        keep_objects: true,
    };
    let mut out: Option<PathBuf> = None;
    let mut extra: Option<String> = None;

    let mut rest = args.into_iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--package" => opts.package = Some(take(&mut rest, "--package")?),
            "--bin" => opts.bin = Some(take(&mut rest, "--bin")?),
            "--profile" => opts.profile = take(&mut rest, "--profile")?,
            "--features" => opts.features = take(&mut rest, "--features")?,
            "--target-dir" => {
                opts.target_dir = Some(PathBuf::from(take(&mut rest, "--target-dir")?))
            }
            "--real-linker" => {
                opts.real_linker = Some(PathBuf::from(take(&mut rest, "--real-linker")?))
            }
            "--out" => out = Some(PathBuf::from(take(&mut rest, "--out")?)),
            "--extra" => extra = Some(take(&mut rest, "--extra")?),
            other => anyhow::bail!("不认识的参数：{other}（--help 看用法）"),
        }
    }

    let out_io = crate::output::plain();
    let probe = shim::probe(&opts, &out_io)?;
    let main = probe
        .main_link(opts.bin.as_deref())
        .context("没有抓到应用 exe 的链接命令")?;

    // 默认输出放在原 exe 旁边，名字叫 patch.dll。
    let dll = out.unwrap_or_else(|| main.output.with_file_name("patch.dll"));
    println!(
        "\n用抓到的 {} 个对象重放成 DLL：{}",
        main.objects.len(),
        dll.display()
    );
    if main
        .libs
        .iter()
        .any(|lib| lib.to_lowercase().contains("libstd-"))
    {
        println!(
            "  注意：这份参数里带着 std 的 rlib，链出来的 DLL 会包含**第二份 std**——\n\
            \x20 补丁要能生效，S3 必须换成「只留 tip crate 的 .rcgu.o + stub.o」。"
        );
    }

    // rustc 已经删掉临时对象目录：改用先前复制出来的持久副本。
    let argv_file = match &probe.objects_dir {
        Some(objects) => shim::retarget_argv(&main.argv_file, objects, &out_io)?,
        None => {
            println!("  注意：这次没留下对象文件副本（构建是增量命中的），重放只能用原路径");
            main.argv_file.clone()
        }
    };

    let outcome = shim::link_dll(
        &probe.shim,
        &shim::LinkDllOptions {
            argv_file,
            dll,
            real_linker: opts.real_linker,
            extra,
        },
        &out_io,
    )?;

    println!(
        "\n结果：{}",
        if outcome.success {
            "链接成功"
        } else {
            "链接失败"
        }
    );
    if outcome.dll.is_file() {
        println!(
            "  dll : {}（{} KB）",
            outcome.dll.display(),
            file_kb(&outcome.dll)
        );
    }
    match &outcome.pdb {
        Some(pdb) => println!("  pdb : {}（{} KB）", pdb.display(), file_kb(pdb)),
        None => println!("  pdb : 没有产出"),
    }
    if let Some(path) = &outcome.rewritten {
        println!("  改写后参数：{}", path.display());
    }
    Ok(())
}

fn file_kb(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len() / 1024).unwrap_or(0)
}

fn cmd_patch(args: Vec<String>) -> Result<()> {
    let mut opts = shim::ProbeOptions {
        package: None,
        bin: None,
        profile: "rgpui-hot".into(),
        features: "hot-reload".into(),
        target_dir: None,
        real_linker: None,
        keep_objects: true,
    };
    let mut out: Option<PathBuf> = None;
    let mut exe: Option<PathBuf> = None;
    let mut aslr: Option<u64> = None;

    let mut rest = args.into_iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--package" => opts.package = Some(take(&mut rest, "--package")?),
            "--bin" => opts.bin = Some(take(&mut rest, "--bin")?),
            "--profile" => opts.profile = take(&mut rest, "--profile")?,
            "--features" => opts.features = take(&mut rest, "--features")?,
            "--target-dir" => {
                opts.target_dir = Some(PathBuf::from(take(&mut rest, "--target-dir")?))
            }
            "--real-linker" => {
                opts.real_linker = Some(PathBuf::from(take(&mut rest, "--real-linker")?))
            }
            "--out" => out = Some(PathBuf::from(take(&mut rest, "--out")?)),
            "--exe" => exe = Some(PathBuf::from(take(&mut rest, "--exe")?)),
            "--aslr-reference" => {
                let raw = take(&mut rest, "--aslr-reference")?;
                aslr = Some(parse_u64(&raw)?);
            }
            other => anyhow::bail!("不认识的参数：{other}（--help 看用法）"),
        }
    }

    let out_io = crate::output::plain();
    let probe = shim::probe(&opts, &out_io)?;
    let main = probe
        .main_link(opts.bin.as_deref())
        .context("没有抓到应用 exe 的链接命令")?;
    let dll = out.unwrap_or_else(|| main.output.with_file_name("patch.dll"));

    println!(
        "\nthin 补丁：{}（只含 tip crate 的对象 + stub.o）",
        dll.display()
    );
    let outcome = thin::run(
        &probe,
        main,
        &thin::Options {
            dll,
            exe,
            aslr_reference: aslr,
        },
        &out_io,
    )?;

    println!(
        "\n结果：{}",
        if outcome.success {
            "链接成功"
        } else {
            "链接失败"
        }
    );
    println!(
        "  tip 对象 {} 个 · 缺失符号 {} 个 · stub 解析 {} 个",
        outcome.tip_objects, outcome.missing, outcome.resolved
    );
    if outcome.dll.is_file() {
        println!(
            "  dll : {}（{} KB）",
            outcome.dll.display(),
            file_kb(&outcome.dll)
        );
    }
    match &outcome.pdb {
        Some(pdb) => {
            println!("  pdb : {}（{} KB）", pdb.display(), file_kb(pdb));
            // 自证：符号数量级。自带一份 std 时会和应用 exe 持平（实测 105310 vs 105226）。
            let exe_pdb = outcome.exe.with_extension("pdb");
            match thin::symbol_counts(pdb, &exe_pdb) {
                Ok((patch, exe)) if patch * 4 < exe => {
                    println!("  ✅ 符号 {patch} 个，远少于 exe 的 {exe} 个（没带 std 副本）")
                }
                Ok((patch, exe)) => {
                    println!("  ⚠️ 符号 {patch} 个，和 exe 的 {exe} 个同量级（可能又拖了一份 std）")
                }
                Err(error) => println!("  （符号数对比失败：{error}）"),
            }
        }
        None => println!("  pdb : 没有产出"),
    }
    println!("  stub: {}", outcome.stub.display());
    Ok(())
}

fn cmd_jump(args: Vec<String>) -> Result<()> {
    let mut patch: Option<PathBuf> = None;
    let mut exe: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    // --elf 走 ELF .symtab（Linux / Android）；默认走 Windows 的 PDB + PE 导出表。
    let mut elf = false;

    let mut rest = args.into_iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--patch" => patch = Some(PathBuf::from(take(&mut rest, "--patch")?)),
            "--exe" => exe = Some(PathBuf::from(take(&mut rest, "--exe")?)),
            "--out" => out = Some(PathBuf::from(take(&mut rest, "--out")?)),
            "--elf" => elf = true,
            other => anyhow::bail!("不认识的参数：{other}（--help 看用法）"),
        }
    }

    let patch = patch.context("需要 --patch（补丁 DLL / .so 路径）")?;
    let exe = exe.context("需要 --exe（旧 exe / .so 路径，用来读它的符号表）")?;

    let (old, new, table) = if elf {
        println!("旧 so 符号表（ELF .symtab）：{}", exe.display());
        let old = symbols::load_elf(&exe)?;
        println!("补丁 so 符号表（ELF .symtab）：{}", patch.display());
        let new = symbols::load_elf(&patch)?;
        // 锚点取 .symtab 里 main 的 st_value——与 map 的 value 同源（dx native 路径）。
        let aslr_reference = jump::main_elf_address(&exe)?;
        let new_base_address = jump::main_elf_address(&patch)?;
        let table = jump::native(&patch, &old, &new, aslr_reference, new_base_address)?;
        (old, new, table)
    } else {
        let patch_pdb = patch.with_extension("pdb");
        let exe_pdb = exe.with_extension("pdb");
        println!("旧 exe 符号表：{}", exe_pdb.display());
        let old = symbols::load(&exe_pdb)?;
        println!("补丁符号表  ：{}", patch_pdb.display());
        let new = symbols::load_publics(&patch_pdb)?;
        // 锚点取 PE 导出表而不是 PDB：link.exe 会给 /EXPORT:main 生成跳板，两者可能不同。
        let aslr_reference = jump::main_export_rva(&exe)?;
        let new_base_address = jump::main_export_rva(&patch)?;
        let table = jump::windows(&patch, &old, &new, aslr_reference, new_base_address)?;
        (old, new, table)
    };
    println!(
        "\n跳板 {} 条（旧 {} / 新 {} 个符号）",
        table.map.len(),
        old.symbols.len(),
        new.symbols.len()
    );
    println!(
        "aslr_reference（旧 {} main 地址）= 0x{:x}；new_base_address（补丁 main 地址）= 0x{:x}",
        if elf { "ELF .symtab" } else { "PE 导出表" },
        table.aslr_reference,
        table.new_base_address
    );
    println!("样例：");
    for (old_rva, new_rva) in table.map.iter().take(3) {
        println!("  0x{old_rva:08x} → 0x{new_rva:08x}");
    }

    if let Some(path) = out {
        let json = serde_json::to_string_pretty(&table)?;
        std::fs::write(&path, json).with_context(|| format!("写不了 {}", path.display()))?;
        println!("\n已写出：{}", path.display());
    }
    Ok(())
}

fn cmd_serve(args: Vec<String>) -> Result<()> {
    let mut opts = serve::Options::default();

    let mut rest = args.into_iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--package" => opts.package = Some(take(&mut rest, "--package")?),
            "--bin" => opts.bin = Some(take(&mut rest, "--bin")?),
            "--profile" => opts.profile = take(&mut rest, "--profile")?,
            "--features" => opts.features = take(&mut rest, "--features")?,
            "--target-dir" => {
                opts.target_dir = Some(PathBuf::from(take(&mut rest, "--target-dir")?))
            }
            "--port" => opts.port = take(&mut rest, "--port")?.parse()?,
            "--src" => opts.src.push(PathBuf::from(take(&mut rest, "--src")?)),
            "--exe" => opts.exe = Some(PathBuf::from(take(&mut rest, "--exe")?)),
            "--interval" => {
                opts.interval =
                    std::time::Duration::from_millis(take(&mut rest, "--interval")?.parse()?)
            }
            "--no-spawn" => opts.no_spawn = true,
            other => anyhow::bail!("不认识的参数：{other}（--help 看用法）"),
        }
    }

    serve::run(opts)
}

/// 独立盯目录：只打印判定，不启停进程。
///
/// `rgpui dev serve` 内部已经跑着同一套指纹判定，这条命令是给「服务已经在跑、
/// 只想另开终端看判定」的场景用的；它不参与补丁下发。
fn cmd_watch(args: Vec<String>) -> Result<()> {
    let mut src: Vec<PathBuf> = Vec::new();
    let mut interval = std::time::Duration::from_millis(300);
    let mut once = false;

    let mut rest = args.into_iter().peekable();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--src" => src.push(PathBuf::from(take(&mut rest, "--src")?)),
            "--interval" => {
                let raw = take(&mut rest, "--interval")?;
                let ms: u64 = raw
                    .parse()
                    .with_context(|| format!("--interval 需要毫秒数，收到 '{raw}'"))?;
                interval = std::time::Duration::from_millis(ms.max(50));
            }
            "--once" => once = true,
            "-h" | "--help" => {
                print_watch_help();
                return Ok(());
            }
            other if other.starts_with('-') => {
                anyhow::bail!("不认识的参数：{other}（--help 看用法）")
            }
            // 位置参数当目录，兼容 `rgpui dev watch src`。
            dir => src.push(PathBuf::from(dir)),
        }
    }
    if src.is_empty() {
        src.push(PathBuf::from("src"));
    }

    println!(
        "热更新编辑守卫：盯着 {} 个目录，每 {}ms 轮询一次",
        src.len(),
        interval.as_millis()
    );
    println!("判定是启发式的，最终以 `rgpui dev serve` 的「补丁已下发」为准；Ctrl+C 退出。");

    let mut watch = guard::Watch::new(src, interval)?;
    watch.print_baseline();
    if once {
        return Ok(());
    }
    println!("等待保存...\n");
    loop {
        let _ = watch.tick()?;
        std::thread::sleep(watch.interval());
    }
}

fn parse_u64(raw: &str) -> Result<u64> {
    let text = raw.trim();
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Ok(u64::from_str_radix(hex, 16).with_context(|| format!("看不懂的十六进制：{raw}"))?)
    } else {
        text.parse::<u64>()
            .with_context(|| format!("看不懂的数字：{raw}"))
    }
}

fn take(rest: &mut impl Iterator<Item = String>, flag: &str) -> Result<String> {
    rest.next().with_context(|| format!("{flag} 需要一个值"))
}

fn print_help() {
    println!(
        "rgpui dev —— 自研开发服务（替代 dx 的第 1 步：胖构建 + 符号表）\n\n\
         用法：\n  \
           rgpui dev build   [--bin <名字>] [--package <包>] [--profile rgpui-hot] \
         [--features hot-reload] [-- <cargo 参数>]\n  \
           rgpui dev symbols --exe <exe 路径> [--pdb <pdb 路径>] [--filter <子串>] [--limit N]\n  \
           rgpui dev link-probe [--bin <名字>] [--package <包>] [--profile rgpui-hot] [--real-linker <link.exe>] [--dump]\n\n\
         build：调 cargo 构建并打印 exe / pdb 位置（用 --message-format=json 定位，不猜目录）。\n\
         symbols：解析 PDB 的「符号名 → RVA」，打印总数、main 的 RVA 和匹配子串的符号。\n\
         link-probe：把自带的链接垫片塞进 `-C linker`，抓一次完整链接命令并解析成\n\
         对象文件 / 库 / 库路径。--dump 打印全部参数。\n\
         link-dll：把抓到的命令原样重放成 DLL（会带一份完整 std，仅作对照）。\n\
         patch：只链 tip crate 的对象 + stub.o，产出真正可用的补丁 DLL。\n\
         --aslr-reference 是运行时 `main` 的绝对地址（十进制或 0x 十六进制）；\n\
         不给则用 exe 的首选加载基址，只能用于离线验证。\n\
         jump：读旧模块与补丁的符号表，按符号名 join 出跳板表（可 --out 存成 JSON）。\n\
         默认走 Windows（PDB + PE 导出表 main 锚点）；加 --elf 走 Linux / Android\n\
         （ELF .symtab + 其中 main 的 st_value 当锚点，与 dx native 路径一致）。\n\
         serve：一条命令跑完整条热补丁链路——胖构建、起 devserver、起应用、盯源码、\n\
         编补丁、下发。应用启动时会连 `RGPUI_DEVSERVER_ADDR`；改函数体保存即生效。\n\
         --port 默认 9898；--src 可多次指定要盯的目录（默认 ./src）；\n\
         --exe 跳过首次胖构建，直接用它当基线；--no-spawn 不代管应用进程。\n\
         所有会构建的子命令都接受 --target-dir <目录>（等价 CARGO_TARGET_DIR）。\n\
         watch：只盯目录、只打印「能补丁 / 需重建」的判定，和已在跑的 serve 并排用；\n\
         --src 可重复，--interval 默认 300ms，--once 只打基线就退出。\n\n\
         Ctrl+C 退出后应用进程不会被带走，需要手动关窗口。"
    );
}

fn print_watch_help() {
    println!(
        "rgpui dev watch —— 热更新编辑守卫（只盯不干预）\n\n\
         用法：\n  \
           rgpui dev watch [--src <目录>]... [--interval <毫秒>] [--once]\n\n\
         --src       要盯的源码目录，可重复（默认 ./src）\n\
         --interval  轮询间隔，默认 300ms\n\
         --once      只做一次基线扫描并打印条目数，用来确认盯对了目录\n\n\
         判定是启发式的；真正生效以 `rgpui dev serve` 的「补丁已下发」为准。"
    );
}

/// 目标工程的 `hot-reload` feature 状态。
///
/// 桌面热补丁链路要求应用把 `hot-reload` 转发给 `rgpui/hot-reload`，
/// 否则入口里的 `rgpui::hot_reload::connect()` 全是空实现，devserver 也连不上。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotReloadFeature {
    /// `[features] hot-reload` 已声明并转发给 `*/hot-reload`。
    Enabled,
    /// 声明了 `hot-reload`，但没有转发给任何 `*/hot-reload`。
    NotForwarded,
    /// 未声明 `[features] hot-reload`。
    Missing,
}

impl HotReloadFeature {
    /// 是否已具备热更新埋点所需的 feature 转发。
    pub fn is_enabled(self) -> bool {
        matches!(self, Self::Enabled)
    }

    /// 面向用户的诊断与修复建议（可直接展示在 TUI 提示或日志里）。
    pub fn hint(self) -> &'static str {
        match self {
            Self::Enabled => "hot-reload feature 已转发给 rgpui",
            Self::NotForwarded => {
                "项目声明了 [features] hot-reload 但未转发给 rgpui；\n\
                 请在 Cargo.toml 中写 hot-reload = [\"rgpui/hot-reload\"]"
            }
            Self::Missing => {
                "项目未开启 [features] hot-reload；\n\
                 请在 Cargo.toml 添加 hot-reload = [\"rgpui/hot-reload\"] 并在入口调用\n\
                 rgpui::hot_reload::connect()，或直接用 cargo run 运行"
            }
        }
    }
}

/// 从 `root` 向上查找最近的 Cargo.toml，判断 `hot-reload` feature 是否已转发给 rgpui。
///
/// 与 `serve::preflight` 的查找规则一致：向上找第一份声明了 `[features] hot-reload`
/// 的清单（可能是 workspace 根或具体 crate），再检查其转发目标。
pub fn detect_hot_reload_feature(root: &Path) -> HotReloadFeature {
    let mut dir = Some(root);
    while let Some(current) = dir {
        let manifest = current.join("Cargo.toml");
        if let Ok(text) = std::fs::read_to_string(&manifest)
            && let Ok(toml::Value::Table(table)) = toml::from_str::<toml::Value>(&text)
            && let Some(feature) = table
                .get("features")
                .and_then(|features| features.get("hot-reload"))
        {
            let forwarded = feature
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(toml::Value::as_str)
                        .any(|item| item == "rgpui/hot-reload" || item.ends_with("/hot-reload"))
                })
                .unwrap_or(false);
            return if forwarded {
                HotReloadFeature::Enabled
            } else {
                HotReloadFeature::NotForwarded
            };
        }
        dir = current.parent();
    }
    HotReloadFeature::Missing
}

/// 自动配置热更新的结果：列出实际改动的文件与仍需手动处理的提示。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HotReloadSetup {
    /// 本次修改过的文件（升序）。
    pub modified: Vec<PathBuf>,
    /// 无法自动完成、需要用户手动处理的提示。
    pub notices: Vec<String>,
}

/// 为当前工程自动配置热更新。
///
/// 在 `Cargo.toml` 声明并转发 `[features] hot-reload = ["rgpui/hot-reload"]`（保留原有注释与格式），
/// 并在常见模板入口 `src/main.rs` 的 `application().run(|cx| {` 后补 `rgpui::hot_reload::connect()`；
/// 入口形态不匹配时不猜改代码，只在 `notices` 里提示手动接入。
pub fn auto_configure_hot_reload(root: &Path) -> Result<HotReloadSetup> {
    let manifest = root.join("Cargo.toml");
    if !manifest.is_file() {
        bail!("当前目录没有 Cargo.toml，无法自动配置热更新");
    }
    let text = std::fs::read_to_string(&manifest)
        .with_context(|| format!("读取 {} 失败", manifest.display()))?;
    let value: toml::Value =
        toml::from_str(&text).with_context(|| format!("解析 {} 失败", manifest.display()))?;
    let table = match value {
        toml::Value::Table(table) => table,
        _ => bail!("{} 不是合法的 Cargo 清单", manifest.display()),
    };
    if !has_rgpui_dependency(&table) {
        bail!("当前工程未声明 rgpui 依赖，无法自动配置热更新；请先接入 rgpui");
    }

    let mut setup = HotReloadSetup::default();
    if !detect_hot_reload_feature(root).is_enabled()
        && let Some(updated) = ensure_hot_reload_feature(&text)
    {
        std::fs::write(&manifest, updated)
            .with_context(|| format!("写入 {} 失败", manifest.display()))?;
        setup.modified.push(manifest.clone());
    }
    let main_rs = root.join("src/main.rs");
    if main_rs.is_file() {
        let main_text = std::fs::read_to_string(&main_rs)
            .with_context(|| format!("读取 {} 失败", main_rs.display()))?;
        if !main_text.contains("hot_reload::connect()") {
            if let Some(updated) = insert_connect_call(&main_text) {
                std::fs::write(&main_rs, updated)
                    .with_context(|| format!("写入 {} 失败", main_rs.display()))?;
                setup.modified.push(main_rs);
            } else {
                setup.notices.push(
                    "入口 src/main.rs 形态不常见，请在应用启动回调中手动调用 rgpui::hot_reload::connect()"
                        .into(),
                );
            }
        }
    }
    if !detect_hot_reload_feature(root).is_enabled() {
        bail!(
            "自动配置后仍未检测到 hot-reload feature 转发，请检查 {}",
            manifest.display()
        );
    }
    setup.modified.sort();
    Ok(setup)
}

/// 检查 Cargo.toml 是否在普通依赖或 target 段依赖里声明了 `rgpui`。
fn has_rgpui_dependency(table: &toml::map::Map<String, toml::Value>) -> bool {
    for key in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if table
            .get(key)
            .and_then(|v| v.as_table())
            .is_some_and(|deps| deps.contains_key("rgpui"))
        {
            return true;
        }
    }
    table
        .get("target")
        .and_then(|v| v.as_table())
        .is_some_and(|targets| {
            targets.values().any(|cfg| {
                cfg.as_table()
                    .and_then(|t| t.get("dependencies"))
                    .and_then(|v| v.as_table())
                    .is_some_and(|deps| deps.contains_key("rgpui"))
            })
        })
}

/// 在 Cargo.toml 文本中幂等地确保 `[features] hot-reload = ["rgpui/hot-reload"]`。
/// 返回 `Some(新文本)` 表示需要写回，`None` 表示已转发无需改动。
fn ensure_hot_reload_feature(text: &str) -> Option<String> {
    let lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let Some(start) = lines.iter().position(|line| line.trim() == "[features]") else {
        let mut result = text.trim_end_matches('\n').to_owned();
        result.push_str("\n\n[features]\nhot-reload = [\"rgpui/hot-reload\"]\n");
        return Some(result);
    };
    let end = lines
        .iter()
        .enumerate()
        .skip(start + 1)
        .find_map(|(i, line)| {
            (line.trim_start().starts_with('[') && line.trim_end().ends_with(']')).then_some(i)
        })
        .unwrap_or(lines.len());
    let existing = lines[start + 1..end]
        .iter()
        .position(|line| {
            line.trim_start()
                .strip_prefix("hot-reload")
                .is_some_and(|rest| rest.trim_start().starts_with('='))
        })
        .map(|offset| start + 1 + offset);
    let mut out = lines;
    if let Some(at) = existing {
        let line = &out[at];
        let (prefix, comment) = match line.as_str().split_once('#') {
            Some((code, comment)) => (code, Some(comment)),
            None => (line.as_str(), None),
        };
        let indent = prefix.len() - prefix.trim_start().len();
        let mut replacement = format!("{}hot-reload = [\"rgpui/hot-reload\"]", " ".repeat(indent));
        if let Some(comment) = comment {
            replacement.push_str(" #");
            replacement.push_str(comment);
        }
        out[at] = replacement;
    } else {
        // 插到 [features] 段末尾（保留段内空行与注释）。
        let insert_at = if end > start + 1 && out[end - 1].trim().is_empty() {
            end - 1
        } else {
            end
        };
        out.insert(insert_at, "hot-reload = [\"rgpui/hot-reload\"]".to_owned());
    }
    let mut result = out.join("\n");
    if text.ends_with('\n') {
        result.push('\n');
    }
    Some(result)
}

/// 在常见 `.run(... |cx...| {` 应用入口插入 `rgpui::hot_reload::connect()`。
fn insert_connect_call(text: &str) -> Option<String> {
    let run_at = text.find(".run(")?;
    let closure_at = text[run_at..].find("|cx")? + run_at;
    let insert_at = text[closure_at..].find('{')?.checked_add(closure_at)? + 1;
    if insert_at.saturating_sub(run_at) > 512 {
        return None;
    }
    let mut out = String::with_capacity(text.len() + 64);
    out.push_str(&text[..insert_at]);
    out.push_str("\n        rgpui::hot_reload::connect();");
    out.push_str(&text[insert_at..]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_hot_reload_feature_status() {
        let root = std::env::temp_dir().join(format!("rgpui_hot_feature_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        let manifest = root.join("Cargo.toml");
        assert_eq!(
            detect_hot_reload_feature(&root.join("src")),
            HotReloadFeature::Missing
        );
        assert!(!HotReloadFeature::Missing.is_enabled());
        assert!(HotReloadFeature::Missing.hint().contains("cargo run"));

        std::fs::write(&manifest, "[package]\nname = \"demo\"\n").unwrap();
        assert_eq!(detect_hot_reload_feature(&root), HotReloadFeature::Missing);

        std::fs::write(
            &manifest,
            "[package]\nname = \"demo\"\n[features]\nhot-reload = []\n",
        )
        .unwrap();
        assert_eq!(
            detect_hot_reload_feature(&root),
            HotReloadFeature::NotForwarded
        );
        assert!(
            HotReloadFeature::NotForwarded
                .hint()
                .contains("rgpui/hot-reload")
        );

        std::fs::write(
            &manifest,
            "[package]\nname = \"demo\"\n[features]\nhot-reload = [\"rgpui/hot-reload\"]\n",
        )
        .unwrap();
        assert_eq!(
            detect_hot_reload_feature(&root.join("src")),
            HotReloadFeature::Enabled
        );
        assert!(HotReloadFeature::Enabled.is_enabled());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn auto_configure_hot_reload_updates_manifest_and_entry() {
        let root = std::env::temp_dir().join(format!("rgpui_auto_hot_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        assert!(auto_configure_hot_reload(&root).is_err(), "无清单应报错");

        let manifest = root.join("Cargo.toml");
        std::fs::write(&manifest, "[package]\nname = \"demo\"\n").unwrap();
        assert!(
            auto_configure_hot_reload(&root)
                .unwrap_err()
                .to_string()
                .contains("rgpui 依赖")
        );

        std::fs::write(
            &manifest,
            "[package]\nname = \"demo\"\n[dependencies]\nrgpui = \"1.9\"\n# keep\n",
        )
        .unwrap();
        std::fs::write(
            root.join("src/main.rs"),
            "fn main() {\n    let app = rgpui_platform::application();\n    app.run(move |cx: &mut App| {\n        open(cx);\n    });\n}\n",
        )
        .unwrap();
        let setup = auto_configure_hot_reload(&root).unwrap();
        assert_eq!(
            setup.modified,
            vec![manifest.clone(), root.join("src/main.rs")]
        );
        assert!(setup.notices.is_empty());
        let manifest_text = std::fs::read_to_string(&manifest).unwrap();
        assert!(manifest_text.contains("# keep"));
        assert!(manifest_text.contains("hot-reload = [\"rgpui/hot-reload\"]"));
        assert!(
            std::fs::read_to_string(root.join("src/main.rs"))
                .unwrap()
                .contains("rgpui::hot_reload::connect();")
        );
        assert_eq!(detect_hot_reload_feature(&root), HotReloadFeature::Enabled);
        // 再次配置应幂等，不重复改动文件。
        assert!(
            auto_configure_hot_reload(&root)
                .unwrap()
                .modified
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn auto_configure_updates_unforwarded_feature_and_notices_unknown_entry() {
        let root = std::env::temp_dir().join(format!("rgpui_auto_hot2_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        let manifest = root.join("Cargo.toml");
        std::fs::write(
            &manifest,
            "[package]\nname = \"demo\"\n[dependencies]\nrgpui = \"1.9\"\n[features]\nhot-reload = [] # 占位\n",
        )
        .unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main() { custom(); }\n").unwrap();
        let setup = auto_configure_hot_reload(&root).unwrap();
        assert_eq!(setup.modified, vec![manifest.clone()]);
        assert_eq!(setup.notices.len(), 1);
        assert!(setup.notices[0].contains("connect()"));
        let text = std::fs::read_to_string(&manifest).unwrap();
        assert!(text.contains("hot-reload = [\"rgpui/hot-reload\"] # 占位"));
        assert_eq!(detect_hot_reload_feature(&root), HotReloadFeature::Enabled);
        let _ = std::fs::remove_dir_all(&root);
    }
}
