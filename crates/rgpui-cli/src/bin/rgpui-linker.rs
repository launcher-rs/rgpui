//! 链接器垫片（shim）：让 rustc 把完整链接命令交给我们，我们记下来再转发。
//!
//! 用法是 `RUSTFLAGS="-C linker=<这个 exe>" cargo build`。稳定版 rustc 已经不提供
//! `-Z print-link-args`（实测报错），而 dx 的做法是自己写一个 rustc wrapper；
//! 「把自己塞成 linker」是等价但简单得多的路子：cargo 的参数推导、增量编译、
//! feature / profile 解析全部原样保留，我们只在**最终链接**这一步被调用。
//!
//! 两种模式（`RGPUI_SHIM_MODE`）：
//! - `fat`（默认）：只记录 + 原样转发，用来学「一次完整链接长什么样」。
//! - `patch`：按记录的模板改写 —— `/OUT:x.exe` → `/DLL /OUT:x.dll`，去掉
//!   `/ENTRY`、追加 `RGPUI_SHIM_EXTRA` 里的参数（stub.o 等），产出补丁 DLL。
//!
//! 这个程序**绝不 panic**：rustc 会把非零退出当成链接失败，堆栈反而盖住真错误。

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    if let Err(message) = run() {
        eprintln!("[rgpui-shim] {message}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let raw: Vec<OsString> = match std::env::var_os("RGPUI_SHIM_ARGV_FILE") {
        // 复现模式：参数太多（真实应用上千条）会顶到 Windows 32k 命令行上限，
        // 所以把上一次记录的 argv 文件当成输入，不靠命令行传。
        Some(file) => read_argv_file(Path::new(&file))?,
        None => std::env::args_os().skip(1).collect(),
    };
    let log_dir = std::env::var_os("RGPUI_SHIM_LOG")
        .map(PathBuf::from)
        .ok_or("缺 RGPUI_SHIM_LOG（shim 不知道该把抓到的参数写哪）")?;
    fs::create_dir_all(&log_dir).map_err(|e| format!("建日志目录失败：{e}"))?;
    // rustc 在参数长的时候只传 `@C:\...\linker-arguments`：`@` 里藏着的才是真命令。
    let args = expand_response_files(&raw, &log_dir);

    let mode = std::env::var("RGPUI_SHIM_MODE").unwrap_or_else(|_| "fat".to_string());

    let seq = next_seq(&log_dir);
    let shown = format_argv(&args);
    fs::write(log_dir.join("last-argv.txt"), &shown).map_err(|e| format!("写 argv 失败：{e}"))?;
    // 一次构建会调用多次链接器（build script 也是 exe），按序号全存下来，
    // 找「带 /OUT: 且输出是应用 exe」的那一次就知道哪份是主链接。
    let _ = fs::write(log_dir.join(format!("argv-{seq:03}.txt")), &shown);
    // 库路径不在 argv 里：rustc 用 `LIB` 环境变量告诉 link.exe 去哪找
    // kernel32.lib / msvcrt.lib。事后再调链接器没有这个 env，就会 LNK1181。
    record_env(&log_dir, seq);

    let real = resolve_real_linker()?;
    let forwarded = match mode.as_str() {
        "patch" => {
            let rewritten = rewrite_for_patch(&args, &log_dir)?;
            // 改写后的参数单独存一份：核对了才敢相信 `/DLL`、`/PDB` 真的生效。
            let _ = fs::write(log_dir.join("rewritten-argv.txt"), format_argv(&rewritten));
            rewritten
        }
        _ => append_fat_extra(&args),
    };

    // 记下真正转发给 link.exe 的参数（含 fat 模式追加的 /EXPORT:main 等），
    // 便于核对「参数确实进了链接器」而不是只看垫片自己的记录。
    let _ = fs::write(log_dir.join("forwarded-argv.txt"), format_argv(&forwarded));

    // rustc 在链接结束后就把临时对象目录删掉（`build/<pkg>-<hash>/out/rustcXXXX/`），
    // 于是「先抓参数、事后再链接」必然 LNK1181。想留下 obj 只能在**这一刻**复制。
    // 按序号分子目录：`symbols.o` 这类名字在每次链接里都会出现，同目录放会互相覆盖。
    if let Some(keep) = std::env::var_os("RGPUI_SHIM_KEEP") {
        keep_objects(&args, &Path::new(&keep).join(format!("{seq:03}")));
    }

    let mut link = Command::new(&real);
    // 展开之后参数可能超过 Windows 的 32k 命令行上限，那就再由我们写一个响应文件。
    let total: usize = forwarded
        .iter()
        .map(|a| a.to_string_lossy().len() + 3)
        .sum();
    if total > 30_000 {
        let rsp = write_response_file(&log_dir.join("forward.rsp"), &forwarded)?;
        link.arg(format!("@{}", rsp.display()));
    } else {
        link.args(&forwarded);
    }
    if let Some(env_file) = env_source() {
        apply_env(&mut link, &env_file);
    }
    let status = link
        .status()
        .map_err(|e| format!("启动链接器 {} 失败：{e}", real.display()))?;
    if !status.success() {
        // 把「我们改写过」这件事显式说出来，否则看到 link 报错会以为是原始命令有问题。
        if mode == "patch" {
            eprintln!(
                "[rgpui-shim] patch 模式链接失败（{status}），改写后的命令行在 {}",
                log_dir.join("last-argv.txt").display()
            );
        }
        std::process::exit(status.code().unwrap_or(1));
    }
    Ok(())
}

fn next_seq(dir: &Path) -> usize {
    let count = fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("argv-"))
                .count()
        })
        .unwrap_or(0);
    count + 1
}

/// 重放的参数从哪个 env 文件取：显式变量优先，否则按 argv 文件名推出同序号的 `env-NNN.txt`。
fn env_source() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("RGPUI_SHIM_ENV_FILE") {
        return Some(PathBuf::from(explicit));
    }
    let argv = PathBuf::from(std::env::var_os("RGPUI_SHIM_ARGV_FILE")?);
    let name = argv.file_stem()?.to_string_lossy().to_string();
    // `argv-003.txt` / `argv-003-retargeted.txt` → `env-003.txt`
    let seq: String = name
        .strip_prefix("argv-")?
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if seq.is_empty() {
        return None;
    }
    let path = argv.with_file_name(format!("env-{seq}.txt"));
    path.is_file().then_some(path)
}

/// 展开 `@file` 响应文件。msvc 的规则：空白分隔，引号包住的算一个参数。
///
/// 实测触发条件很低：hello world 加几个 std rlib 之后 rustc 就改用
/// `@…\linker-arguments` 了，垫片只会收到**一行**参数。不展开就什么都抓不到。
fn expand_response_files(args: &[OsString], log_dir: &Path) -> Vec<OsString> {
    let mut out = Vec::with_capacity(args.len());
    for arg in args {
        let text = arg.to_string_lossy();
        if let Some(rest) = text.strip_prefix('@') {
            // 响应文件的编码不固定：实测 rustc 在 Windows 写的是 **UTF-16LE**
            // （每字符后面跟一个 \0），按 UTF-8 读会得到一堆乱码，链接自然失败。
            match fs::read(rest) {
                Ok(bytes) => {
                    out.extend(split_response(&decode_response(&bytes)));
                    continue;
                }
                // rustc 之后会删掉这个文件；读不到就说明时机不对，别静默丢掉整条命令。
                Err(e) => {
                    let note = format!("读不到响应文件 {rest}：{e}\n");
                    let _ = fs::write(log_dir.join("expand-error.txt"), note);
                    eprintln!("[rgpui-shim] 响应文件读不到（{rest}）：{e}");
                }
            }
        }
        out.push(arg.clone());
    }
    out
}

/// 响应文件的编码识别：UTF-16LE（rustc 实测行为）/ UTF-16BE / 其余按 UTF-8 lossy。
fn decode_response(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, true);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, false);
    }
    // 没有 BOM 时看零字节分布：UTF-16LE 的 ASCII 文本每隔一个字节就是 0。
    if bytes.len() >= 4 && bytes.len().is_multiple_of(2) {
        let zeros = bytes.chunks_exact(2).filter(|pair| pair[1] == 0).count();
        if zeros * 2 > bytes.len() / 2 {
            return utf16(bytes, true);
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn utf16(bytes: &[u8], little_endian: bool) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| {
            if little_endian {
                u16::from_le_bytes([pair[0], pair[1]])
            } else {
                u16::from_be_bytes([pair[0], pair[1]])
            }
        })
        // BOM 若被重复写进来就去掉
        .filter(|unit| *unit != 0xFEFF)
        .collect();
    String::from_utf16_lossy(&units)
}

fn split_response(text: &str) -> Vec<OsString> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for ch in text.chars() {
        match ch {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !current.is_empty() {
                    out.push(OsString::from(std::mem::take(&mut current)));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        out.push(OsString::from(current));
    }
    out
}

/// 写响应文件（转发时命令行超长就用它）。
fn write_response_file(path: &Path, args: &[OsString]) -> Result<PathBuf, String> {
    let mut body = String::new();
    for arg in args {
        body.push('"');
        body.push_str(&arg.to_string_lossy().replace('"', "\\\""));
        body.push('"');
        body.push('\n');
    }
    fs::write(path, body).map_err(|e| format!("写响应文件失败：{e}"))?;
    Ok(path.to_path_buf())
}

/// 记录 `LIB` / `PATH`：链接器找 `.lib` 和它自己的 DLL 都靠这两个。
fn record_env(log_dir: &Path, seq: usize) {
    let mut out = String::new();
    for key in ["LIB", "PATH"] {
        if let Ok(value) = std::env::var(key) {
            out.push_str(key);
            out.push('\t');
            out.push_str(&value);
            out.push('\n');
        }
    }
    if !out.is_empty() {
        let _ = fs::write(log_dir.join(format!("env-{seq:03}.txt")), out);
    }
}

/// 重放时把当初的环境补回来（`RGPUI_SHIM_ENV_FILE`）。
fn apply_env(cmd: &mut Command, env_file: &Path) {
    let Ok(text) = fs::read_to_string(env_file) else {
        return;
    };
    for line in text.lines() {
        let Some((key, value)) = line.split_once('\t') else {
            continue;
        };
        if matches!(key, "LIB" | "PATH") {
            cmd.env(key, value);
        }
    }
}

/// fat 模式也要能追加参数：`RGPUI_SHIM_EXTRA` 里的 `/EXPORT:main` 是热更新的锚点，
/// `/HIGHENTROPYVA:NO` 是 dx 的胖构建同款参数（把 ASLR 限制在 32 位内）。
///
/// `subsecond::aslr_reference()` 在 Windows 上用
/// `GetProcAddress(GetModuleHandle(NULL), "main")` 取运行时基准——exe 不导出 `main`
/// 就返回 0，客户端上报 0 后 stub 没法算绝对地址，整条热补丁链路直接失效。
///
/// 只对输出是 `.exe` 的链接追加：proc-macro / build script 的 `cdylib` 里没有 `main`，
/// 硬塞 `/EXPORT:main` 会链接失败。
fn append_fat_extra(args: &[OsString]) -> Vec<OsString> {
    let mut out = args.to_vec();
    let Ok(extra) = std::env::var("RGPUI_SHIM_EXTRA") else {
        return out;
    };
    if extra.trim().is_empty() {
        return out;
    }
    let is_exe = args.iter().any(|arg| {
        let text = arg.to_string_lossy().to_ascii_lowercase();
        // 响应文件里的路径可能带引号：`/OUT:"C:\a b\x.exe"`。
        let text = text.trim().trim_matches('"');
        (text.starts_with("/out:") || text.starts_with("-out:")) && text.ends_with(".exe")
    });
    if !is_exe {
        return out;
    }
    for token in extra.split_whitespace() {
        out.push(token.into());
    }
    out
}

/// 把参数里的 `.o` / `.obj` 复制到 `keep` 目录（保留文件名）。
///
/// 重名基本不会发生：rustc 的 `.rcgu.o` 带 crate 名与哈希。真撞了就覆盖——
/// 那是同一个文件，内容一致，不影响。
fn keep_objects(args: &[OsString], keep: &Path) {
    if fs::create_dir_all(keep).is_err() {
        return;
    }
    for arg in args {
        let text = arg.to_string_lossy();
        let lower = text.to_ascii_lowercase();
        if !(lower.ends_with(".o") || lower.ends_with(".obj")) {
            continue;
        }
        let src = Path::new(text.as_ref());
        if let Some(name) = src.file_name() {
            let _ = fs::copy(src, keep.join(name));
        }
    }
}

/// 读回 `format_argv` 写的文件：每行一个带引号的参数。
fn read_argv_file(path: &Path) -> Result<Vec<OsString>, String> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("读 argv 文件 {} 失败：{e}", path.display()))?;
    let args: Vec<OsString> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let trimmed = line.trim();
            let inner = trimmed
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or(trimmed);
            OsString::from(inner.replace("\\\"", "\""))
        })
        .collect();
    if args.is_empty() {
        return Err(format!("argv 文件是空的：{}", path.display()));
    }
    Ok(args)
}

fn format_argv(args: &[OsString]) -> String {
    let mut out = String::new();
    for arg in args {
        // 逐行存：参数里可能有空格，用引号包一层便于人读；解析仍按行切。
        let text = arg.to_string_lossy();
        out.push('"');
        out.push_str(&text.replace('"', "\\\""));
        out.push_str("\"\n");
    }
    out
}

/// `/OUT:x.exe` → `/DLL /OUT:x.dll`，`/ENTRY:` 去掉，外加 stub.o 之类。
fn rewrite_for_patch(args: &[OsString], log_dir: &Path) -> Result<Vec<OsString>, String> {
    let dll = std::env::var_os("RGPUI_SHIM_DLL")
        .map(PathBuf::from)
        .unwrap_or_else(|| log_dir.join("patch.dll"));
    if let Some(dir) = dll.parent() {
        let _ = fs::create_dir_all(dir);
    }

    // PDB 用 `patch.pdb` 而不是 `patch.dll.pdb`：`with_extension` 的语义要和
    // 调用方（thin 补丁的自证逻辑）一致。
    let pdb = dll.with_extension("pdb");

    let mut out: Vec<OsString> = Vec::with_capacity(args.len() + 8);
    out.push("/DLL".into());
    out.push(format!("/OUT:{}", dll.display()).into());
    // 一定要 PDB：跳板表靠「符号名 → RVA」，没有 PDB 这条链路就断了。
    // 自己拼参数时（thin 补丁）原始命令行里没有 /DEBUG，这里统一补上。
    out.push("/DEBUG".into());
    out.push(format!("/PDB:{}", pdb.display()).into());
    // `/EXPORT:main` 是 dx 同款的锚点：没有它，`/OPT:REF` 会把没人引用的函数全丢掉，
    // 补丁 DLL 里就一个函数都不剩（实测：hello 变成 0 个符号）。导出 main 之后
    // 「main → 被它调用的函数」整棵调用树都被保留。
    out.push("/EXPORT:main".into());
    // 增量链接会给每个函数插一层 `e9 rel32` 跳板，连 `__chkstk` 也不例外。
    // 框架的 repair_stack_probe_thunks 只认「call rel32 直接落到 48 b8 … ff e0」，
    // 多这一层就修不到，补丁函数栈帧 > 4KB 时必栈溢出（实测 0xc0000409）。
    out.push("/INCREMENTAL:NO".into());
    // 固定 ASLR 行为，跳板表要算「预期基址」。
    out.push("/HIGHENTROPYVA:NO".into());

    for arg in args {
        let text = arg.to_string_lossy();
        let lower = text.to_ascii_lowercase();
        // 原来的 exe 输出名、入口点、子系统都不适用于 DLL。
        if lower.starts_with("/out:") || lower.starts_with("-out:") {
            continue;
        }
        if lower.starts_with("/entry:") || lower.starts_with("-entry:") {
            continue;
        }
        if lower.starts_with("/subsystem:") || lower.starts_with("-subsystem:") {
            continue;
        }
        // PDB 已经在上面统一指定过（跟 DLL 同名），原命令里的直接丢掉，
        // 否则会覆盖 exe 的 PDB——符号表就废了。
        if lower.starts_with("/pdb:") || lower.starts_with("-pdb:") {
            continue;
        }
        // rustc 把 natvis 也写在同一个临时目录里，事后再链就找不到（LNK1104）。
        // 它只影响调试器的可视化，补丁 DLL 不需要。
        if lower.starts_with("/natvis:") || lower.starts_with("-natvis:") {
            continue;
        }
        out.push(arg.clone());
    }

    if let Ok(extra) = std::env::var("RGPUI_SHIM_EXTRA") {
        for token in extra.split_whitespace() {
            out.push(token.into());
        }
    }
    Ok(out)
}

/// 找真正的链接器：显式变量 → vswhere 找到的 MSVC → 拒绝 Git 自带的假 link.exe。
fn resolve_real_linker() -> Result<PathBuf, String> {
    // 非 Windows 没有 MSVC link.exe，但 cc/clang 就是 rustc 的默认链接器：
    // 垫片在 Linux 上照常「记录 + 转发」，让 dev build/link-probe 可用。
    if cfg!(not(target_os = "windows")) {
        return Ok(PathBuf::from(
            std::env::var_os("RGPUI_SHIM_REAL").unwrap_or_else(|| "cc".into()),
        ));
    }
    if let Some(explicit) = std::env::var_os("RGPUI_SHIM_REAL") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!(
            "RGPUI_SHIM_REAL 指向的文件不存在：{}",
            path.display()
        ));
    }
    if let Some(found) = find_msvc_link() {
        return Ok(found);
    }
    Err(
        "找不到 MSVC 的 link.exe。装 Visual Studio（含 C++ 生成工具），\
         或用 RGPUI_SHIM_REAL 显式指定链接器路径"
            .to_string(),
    )
}

fn find_msvc_link() -> Option<PathBuf> {
    let vswhere = PathBuf::from(
        std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| r"C:\Program Files (x86)".into()),
    )
    .join(r"Microsoft Visual Studio\Installer\vswhere.exe");
    if !vswhere.is_file() {
        return None;
    }
    let output = Command::new(&vswhere)
        .args(["-latest", "-products", "*", "-property", "installationPath"])
        .output()
        .ok()?;
    let root = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if root.is_empty() {
        return None;
    }

    let tools = PathBuf::from(&root).join(r"VC\Tools\MSVC");
    let mut versions: Vec<(Vec<u32>, PathBuf)> = fs::read_dir(&tools)
        .ok()?
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            let key = name
                .split('.')
                .map(|part| part.parse::<u32>().unwrap_or(0))
                .collect::<Vec<_>>();
            (key, entry.path().join(r"bin\Hostx64\x64\link.exe"))
        })
        .collect();
    versions.sort();
    versions
        .pop()
        .map(|(_, link)| link)
        .filter(|link| link.is_file())
}

#[cfg(test)]
mod tests {
    use super::{decode_response, split_response};

    /// 实测：rustc 在 Windows 写的响应文件是 UTF-16LE，按 UTF-8 读会变成乱码。
    #[test]
    fn decodes_utf16le_response() {
        let text = "\"C:\\a b\\x.o\"\n";
        let bytes: Vec<u8> = text
            .encode_utf16()
            .flat_map(|unit| unit.to_le_bytes())
            .collect();
        assert_eq!(decode_response(&bytes), text);
    }

    #[test]
    fn keeps_utf8_response() {
        assert_eq!(decode_response(b"/NOLOGO\n"), "/NOLOGO\n");
    }

    /// 引号里的空格不能切开：带空格的路径是常态。
    #[test]
    fn split_respects_quotes() {
        let args = split_response("\"/a b/c.obj\"\n/NODEFAULTLIB\n");
        assert_eq!(args.len(), 2);
        assert_eq!(args[0].to_string_lossy(), "/a b/c.obj");
        assert_eq!(args[1].to_string_lossy(), "/NODEFAULTLIB");
    }
}
