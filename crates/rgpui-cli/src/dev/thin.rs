//! thin 补丁：只链 tip crate 的对象 + stub.o，产出真正「小」的补丁 DLL。
//!
//! 与 dx 的差别：dx 还要重放被修改的 workspace crate（rgpui 自身）并重跑一次 cargo，
//! 我们这一版只处理 tip crate（应用自己的 `main.rs` 那一层）——这已经覆盖了
//! 热更新实际会被用到的范围，也只依赖已经抓到的那份链接参数。
//!
//! 链路：probe（拿参数）→ 挑 `.rcgu.o` → 读旧 exe 的 PDB → 算缺失符号 → 造 stub.o
//! → 交给垫片以 `patch` 模式链接。

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};

use crate::dev::shim::{self, LinkCommand};
use crate::dev::stub;
use crate::dev::symbols;
use crate::output::{self, LogLevel, Output};

/// msvc 下 thin 链接固定要的系统库（照 dx 的 `thin_link_args`）。
const SYSTEM_LIBS: [&str; 8] = [
    "shlwapi.lib",
    "kernel32.lib",
    "advapi32.lib",
    "ntdll.lib",
    "userenv.lib",
    "ws2_32.lib",
    "dbghelp.lib",
    "/defaultlib:msvcrt",
];

pub struct Options {
    pub dll: PathBuf,
    /// 旧 exe（用来读符号表；不给就和 dll 同级找同名 exe）。
    pub exe: Option<PathBuf>,
    /// 运行时 `main` 的绝对地址。不给就用 exe 的首选加载基址（静态可验证）。
    pub aslr_reference: Option<u64>,
}

pub struct Outcome {
    pub dll: PathBuf,
    /// 用于比对的旧 exe。
    pub exe: PathBuf,
    pub pdb: Option<PathBuf>,
    pub stub: PathBuf,
    pub tip_objects: usize,
    pub missing: usize,
    pub resolved: usize,
    pub success: bool,
}

pub fn run(
    probe: &shim::Probe,
    main: &LinkCommand,
    opts: &Options,
    out: &Arc<dyn Output>,
) -> Result<Outcome> {
    let objects_dir = probe
        .objects_dir
        .as_ref()
        .context("这次构建没有留下对象副本（cargo 增量命中不会重新链接）——先 touch 一下源码再跑")?;
    let batch = batch_dir(objects_dir, &main.argv_file);

    // 只保留 tip crate 的对象。dx 同样只挑 `.rcgu.o`：符号对象（symbols.o）和
    // 依赖的 rlib 都不进补丁，后者要靠 stub 指向运行中的旧代码。
    let tip: Vec<PathBuf> = main
        .objects
        .iter()
        .filter(|path| path.to_string_lossy().ends_with(".rcgu.o"))
        .filter_map(|path| {
            let name = path.file_name()?;
            let candidate = batch.join(name);
            candidate.is_file().then_some(candidate)
        })
        .collect();
    if tip.is_empty() {
        bail!(
            "没找到 tip 对象（{} 里有 {} 个文件），检查 {}",
            batch.display(),
            std::fs::read_dir(&batch).map(|d| d.count()).unwrap_or(0),
            main.argv_file.display()
        );
    }

    let exe = match &opts.exe {
        Some(path) => path.clone(),
        None => main.output.clone(),
    };
    let pdb = exe.with_extension("pdb");
    let symbols = symbols::load(&pdb)
        .with_context(|| format!("读不了旧 exe 的符号表（{}）", pdb.display()))?;

    let (missing, _defined) = stub::missing_symbols(&tip);
    let aslr_reference = match opts.aslr_reference {
        Some(value) => value,
        // 没有运行时地址时用 PE 的首选加载基址：算出来的地址是「假设没开 ASLR」的，
        // 只用于离线验证链接与符号集合，真补丁必须用客户端上报的 aslr_reference。
        None => preferred_base(&exe)?,
    };

    let stub_report = stub::build(stub::StubOptions {
        symbols: &symbols,
        aslr_reference,
        missing: &missing,
        // 和跳板表用同一个锚点：导出表的 main RVA（可能与 PDB 不同）。
        main_rva: Some(crate::dev::jump::main_export_rva(&exe)?),
    })?;

    let stub_path = opts.dll.with_file_name("stub.o");
    if let Some(dir) = stub_path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::write(&stub_path, &stub_report.bytes)
        .with_context(|| format!("写不了 {}", stub_path.display()))?;

    // 自拼一份链接参数，交给垫片以 patch 模式转发（它负责找 link.exe 与 LIB）。
    let mut argv: Vec<OsString> = Vec::new();
    for object in &tip {
        argv.push(object.clone().into_os_string());
    }
    argv.push(stub_path.clone().into_os_string());
    for lib in SYSTEM_LIBS {
        argv.push(lib.into());
    }
    let argv_file = opts.dll.with_file_name("patch-argv.txt");
    write_argv(&argv_file, &argv)?;

    out.log(
        "",
        LogLevel::Info,
        &format!(
            "tip 对象 {} 个；缺失符号 {} 个（stub 解析 {}，跳过 {}）",
            tip.len(),
            missing.len(),
            stub_report.resolved,
            stub_report.skipped.len()
        ),
    );
    if !stub_report.skipped.is_empty() {
        out.log(
            "",
            LogLevel::Info,
            "  跳过示例（符号表里查不到，多为外部导入）：",
        );
        for name in stub_report.skipped.iter().take(5) {
            out.log("", LogLevel::Info, &format!("    {name}"));
        }
    }

    let mut cmd = std::process::Command::new(&probe.shim);
    cmd.env("RGPUI_SHIM_ARGV_FILE", &argv_file);
    cmd.env("RGPUI_SHIM_MODE", "patch");
    cmd.env("RGPUI_SHIM_DLL", &opts.dll);
    cmd.env(
        "RGPUI_SHIM_LOG",
        std::env::temp_dir().join("rgpui-shim-thin"),
    );
    // 原始链接记录里的 `LIB`/`PATH` 就是 link.exe 需要的那份环境。
    if let Some(env_file) = sibling_env(&main.argv_file) {
        cmd.env("RGPUI_SHIM_ENV_FILE", env_file);
    }
    let status = output::run_command_io(&mut cmd, out, true, true).context("启动垫片失败")?;

    let dll_pdb = opts.dll.with_extension("pdb");
    Ok(Outcome {
        dll: opts.dll.clone(),
        exe,
        pdb: dll_pdb.is_file().then_some(dll_pdb),
        stub: stub_path,
        tip_objects: tip.len(),
        missing: missing.len(),
        resolved: stub_report.resolved,
        success: status.success(),
    })
}

/// `objs/<seq>/`：同一次构建里每批链接的对象分开存放（`symbols.o` 会重名）。
fn batch_dir(objects_dir: &Path, argv_file: &Path) -> PathBuf {
    let seq: String = argv_file
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default()
        .strip_prefix("argv-")
        .map(|rest| rest.chars().take_while(|c| c.is_ascii_digit()).collect())
        .unwrap_or_default();
    let candidate = objects_dir.join(&seq);
    if candidate.is_dir() {
        candidate
    } else {
        objects_dir.to_path_buf()
    }
}

fn sibling_env(argv_file: &Path) -> Option<PathBuf> {
    let stem = argv_file.file_stem()?.to_string_lossy().to_string();
    let seq: String = stem
        .strip_prefix("argv-")?
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if seq.is_empty() {
        return None;
    }
    let path = argv_file.with_file_name(format!("env-{seq}.txt"));
    path.is_file().then_some(path)
}

fn write_argv(path: &Path, args: &[OsString]) -> Result<()> {
    let mut body = String::new();
    for arg in args {
        body.push('"');
        body.push_str(&arg.to_string_lossy().replace('"', "\\\""));
        body.push_str("\"\n");
    }
    std::fs::write(path, body).with_context(|| format!("写不了 {}", path.display()))
}

/// PE 的首选加载基址（`ImageBase`）。
fn preferred_base(exe: &Path) -> Result<u64> {
    let data = std::fs::read(exe).with_context(|| format!("读不了 {}", exe.display()))?;
    let file = object::File::parse(data.as_slice()).context("解析 exe 失败")?;
    use object::read::Object as _;
    Ok(file.relative_address_base())
}

/// 自证用的对照数字：(补丁里的符号数, 旧 exe 的符号数)。
///
/// 不能用「补丁里有没有 `___rust_alloc`」判断：stub 本身就给这个符号造了跳板，
/// 它出现在补丁 PDB 里是**正确**的。真正的判据是数量级——自带一份 std 时
/// 补丁的符号数会和 exe 几乎持平（实测 105310 vs 105226）。
pub fn symbol_counts(patch_pdb: &Path, exe_pdb: &Path) -> Result<(usize, usize)> {
    let patch = symbols::load(patch_pdb)?.symbols.len();
    let exe = symbols::load(exe_pdb)?.symbols.len();
    Ok((patch, exe))
}
