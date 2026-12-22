//! 链接垫片的驱动器：让 cargo 生成一次完整链接命令，把它抓下来。
//!
//! 垫片本体是同一个 crate 的另一个 bin（`src/bin/linker.rs`）。这里负责：
//! 1. 定位垫片 exe；
//! 2. 用 `-C linker=<垫片>` 跑一次构建（`fat` 模式：垫片只记录并转发）；
//! 3. 从抓到的 argv 里挑出「输出是应用 exe」的那一份，解析成结构化字段。
//!
//! 为什么值得这么做：稳定版 rustc 没有 `-Z print-link-args`，而 dx 为此写了整套
//! rustc wrapper。垫片方案不用解析任何 cargo/rustc 参数，只在最终链接时被调一次。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use anyhow::{Context, Result, bail};

use crate::output::{self, LogLevel, Output};

/// 抓一次链接命令的结果。
pub struct Probe {
    /// 垫片 exe 的路径。
    pub shim: PathBuf,
    /// 抓到的所有链接调用（一次构建里 build script 也会链接）。
    pub commands: Vec<LinkCommand>,
    /// 若本次把对象文件留下来了，这里是持久副本目录。
    pub objects_dir: Option<PathBuf>,
}

/// 一次链接调用，按我们关心的维度拆开。
pub struct LinkCommand {
    /// 记录这份 argv 的文件（可原样回放）。
    pub argv_file: PathBuf,
    /// `/OUT:` 指定的输出。
    pub output: PathBuf,
    /// 所有 `.o` / `.obj`（cargo 的 `.rcgu.o` 就在这里）。
    pub objects: Vec<PathBuf>,
    /// `/LIBPATH:` 目录。
    pub libdirs: Vec<PathBuf>,
    /// `xxx.lib` 形式的系统/静态库。
    pub libs: Vec<String>,
    /// 其余参数（`/DEBUG`、`/NOLOGO`、`/MACHINE:x64` 等）。
    pub flags: Vec<String>,
}

impl Probe {
    /// 挑出「应用自己的最终链接」。
    ///
    /// 不能只按 obj 数量挑：实测真实应用里 `build_script_build.exe` 有 100 个 obj，
    /// 目标应用只有 56 个，按数量会选错。所以先用 bin 名精确匹配，退而排除
    /// build script / proc macro（它们都在 `build/<pkg>-<hash>/out/` 下且名字带哈希）。
    pub fn main_link(&self, bin: Option<&str>) -> Option<&LinkCommand> {
        let exes = || {
            self.commands
                .iter()
                .filter(|cmd| cmd.output.extension().and_then(|e| e.to_str()) == Some("exe"))
        };
        if let Some(bin) = bin {
            let exact = exes()
                .filter(|cmd| cmd.output.file_stem().and_then(|s| s.to_str()) == Some(bin))
                .max_by_key(|cmd| cmd.objects.len());
            if exact.is_some() {
                return exact;
            }
        }
        exes()
            .filter(|cmd| {
                let stem = cmd
                    .output
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                stem != "build_script_build" && !looks_hashed(&stem)
            })
            .max_by_key(|cmd| cmd.objects.len())
            .or_else(|| exes().max_by_key(|cmd| cmd.objects.len()))
    }
}

/// `foo-1a2b3c4d5e6f7890` 这种名字是 cargo 给 build script / proc macro 的产物。
fn looks_hashed(name: &str) -> bool {
    match name.rsplit_once('-') {
        Some((_, tail)) => tail.len() == 16 && tail.chars().all(|c| c.is_ascii_hexdigit()),
        None => false,
    }
}

/// 上一次成功抓取的快照目录。
///
/// 增量构建如果什么都没改，cargo 连链接都不会跑，垫片自然一次也不会被调用。
/// 这时复用上次的抓取结果，而不是报错或强迫用户 touch 源文件。
fn cache_dir() -> PathBuf {
    std::env::temp_dir().join("rgpui-shim-cache")
}

pub fn probe(opts: &ProbeOptions, out: &Arc<dyn Output>) -> Result<Probe> {
    let shim = locate_shim()?;
    let log_dir = std::env::temp_dir().join(format!("rgpui-shim-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&log_dir);
    std::fs::create_dir_all(&log_dir).context("建 shim 日志目录失败")?;

    let mut cmd = Command::new("cargo");
    cmd.arg("build").arg("--message-format=json");
    if let Some(package) = &opts.package {
        cmd.args(["--package", package]);
    }
    if let Some(bin) = &opts.bin {
        cmd.args(["--bin", bin]);
    }
    cmd.args(["--profile", &opts.profile]);
    cmd.args(["--features", &opts.features]);
    if let Some(dir) = &opts.target_dir {
        cmd.arg("--target-dir").arg(dir);
    }

    // -C linker 会被 rustc 原样交给链接阶段。用 encoded 形式避免路径含空格时被切开。
    let mut rustflags: Vec<String> = match std::env::var("CARGO_ENCODED_RUSTFLAGS") {
        Ok(encoded) if !encoded.is_empty() => encoded.split('\u{1f}').map(String::from).collect(),
        _ => std::env::var("RUSTFLAGS")
            .unwrap_or_default()
            .split_whitespace()
            .map(String::from)
            .collect(),
    };
    rustflags.push("-C".into());
    rustflags.push(format!("linker={}", shim.display()));

    cmd.env("CARGO_ENCODED_RUSTFLAGS", rustflags.join("\u{1f}"));
    cmd.env_remove("RUSTFLAGS");
    cmd.env("RGPUI_SHIM_LOG", &log_dir);
    cmd.env("RGPUI_SHIM_MODE", "fat");
    // 照 dx 的胖构建参数：导出 `main` 给 `subsecond::aslr_reference()` 当运行时基准，
    // `/HIGHENTROPYVA:NO` 把 exe 和补丁 DLL 都压在 32 位地址空间内（dx 的注释：
    // "Prevent alsr from overflowing 32 bits"）。垫片只对 `.exe` 输出追加，
    // proc-macro 的 dll 不受影响。
    cmd.env("RGPUI_SHIM_EXTRA", "/EXPORT:main /HIGHENTROPYVA:NO");
    let keep_dir = opts
        .keep_objects
        .then(|| std::env::temp_dir().join(format!("rgpui-shim-objs-{}", std::process::id())));
    if let Some(dir) = &keep_dir {
        cmd.env("RGPUI_SHIM_KEEP", dir);
    }
    if let Some(real) = &opts.real_linker {
        cmd.env("RGPUI_SHIM_REAL", real);
    }
    cmd.stdout(Stdio::null());

    out.log(
        "",
        LogLevel::Info,
        &format!(
            "$ cargo build --profile {} --features {}",
            opts.profile, opts.features
        ),
    );
    out.log(
        "",
        LogLevel::Info,
        &format!("  （链接器 = {}）", shim.display()),
    );
    // stdout 是空转（JSON 由垫片记录），只把 stderr（cargo 进度与编译错误）转给界面。
    let status = output::run_command_io(&mut cmd, out, false, true).context("启动 cargo 失败")?;
    if !status.success() {
        bail!("构建失败（{status}），垫片的记录留在 {}", log_dir.display());
    }

    let commands = read_commands(&log_dir)?;
    if commands.is_empty() {
        let cached = read_commands(&cache_dir())?;
        if cached.is_empty() {
            bail!(
                "垫片一次都没被调用（记录目录 {}）——`-C linker` 没生效？",
                log_dir.display()
            );
        }
        out.log(
            "",
            LogLevel::Info,
            &format!(
                "cargo 没有重新链接（增量命中），复用上次抓到的 {} 次调用",
                cached.len()
            ),
        );
        // 上次保留下来的对象副本和这份 argv 是配套的，一并返回。
        let objects = cache_dir().join("objs");
        return Ok(Probe {
            shim,
            commands: cached,
            objects_dir: objects.is_dir().then_some(objects),
        });
    }

    // 抓到了新的：更新快照，下次增量命中时还能用。
    let cache = cache_dir();
    let _ = std::fs::remove_dir_all(&cache);
    if std::fs::create_dir_all(&cache).is_ok() {
        if let Ok(entries) = std::fs::read_dir(&log_dir) {
            for entry in entries.flatten() {
                let _ = std::fs::copy(entry.path(), cache.join(entry.file_name()));
            }
        }
    }

    out.log(
        "",
        LogLevel::Info,
        &format!(
            "抓取到 {} 次链接调用，日志 {}",
            commands.len(),
            log_dir.display()
        ),
    );
    let objects_dir = keep_dir.and_then(|dir| persist_objects(&dir, out));
    Ok(Probe {
        shim,
        commands,
        objects_dir,
    })
}

pub struct ProbeOptions {
    pub package: Option<String>,
    pub bin: Option<String>,
    pub profile: String,
    pub features: String,
    /// 显式指定 cargo 的 target 目录（等价 `--target-dir`）。
    pub target_dir: Option<PathBuf>,
    /// 显式指定的真链接器（不给就让垫片自己找 MSVC）。
    pub real_linker: Option<PathBuf>,
    /// 让垫片把链接用的 `.o` 复制出来（rustc 之后会删掉临时目录）。
    pub keep_objects: bool,
}

/// 把临时目录里留下的对象文件搬进持久缓存（下次增量命中时还能用）。
fn persist_objects(src: &Path, out: &Arc<dyn Output>) -> Option<PathBuf> {
    let dest = cache_dir().join("objs");
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::create_dir_all(&dest).ok()?;
    let mut kept = 0;
    // 源目录是 `keep/<seq>/`：按批次原样搬过去，避免同名 obj 互相覆盖。
    for batch in std::fs::read_dir(src).ok()?.flatten() {
        let batch_dir = dest.join(batch.file_name());
        if std::fs::create_dir_all(&batch_dir).is_err() {
            continue;
        }
        for entry in std::fs::read_dir(batch.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            if std::fs::copy(entry.path(), batch_dir.join(entry.file_name())).is_ok() {
                kept += 1;
            }
        }
    }
    if kept == 0 {
        return None;
    }
    out.log(
        "",
        LogLevel::Info,
        &format!("留下 {kept} 个对象文件副本：{}", dest.display()),
    );
    Some(dest)
}

/// 把 argv 里的对象路径改成持久副本（原路径的临时目录已被 rustc 删掉）。
pub fn retarget_argv(argv_file: &Path, objects: &Path, out: &Arc<dyn Output>) -> Result<PathBuf> {
    let text = std::fs::read_to_string(argv_file)
        .with_context(|| format!("读不到 argv：{}", argv_file.display()))?;
    // 同一次构建里每批链接的 obj 分在不同子目录（`objs/<seq>/`）。
    let seq: String = argv_file
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default()
        .strip_prefix("argv-")
        .map(|rest| rest.chars().take_while(|c| c.is_ascii_digit()).collect())
        .unwrap_or_default();
    let batch = if seq.is_empty() {
        objects.to_path_buf()
    } else {
        let dir = objects.join(&seq);
        if dir.is_dir() {
            dir
        } else {
            objects.to_path_buf()
        }
    };

    let mut body = String::new();
    let mut swapped = 0;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let inner = trimmed
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(trimmed)
            .replace("\\\"", "\"");
        let lower = inner.to_ascii_lowercase();
        let is_object = lower.ends_with(".o") || lower.ends_with(".obj");
        let replacement = is_object
            .then(|| Path::new(&inner).file_name().map(|n| batch.join(n)))
            .flatten()
            .filter(|path| path.is_file());
        let value = match replacement {
            Some(path) => {
                swapped += 1;
                path.display().to_string()
            }
            None => inner,
        };
        body.push('"');
        body.push_str(&value.replace('"', "\\\""));
        body.push_str("\"\n");
    }
    // 文件名要保留序号：垫片靠它找到同序号的 `env-NNN.txt`（LIB / PATH）。
    let stem = argv_file
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "argv-000".into());
    let dest = argv_file.with_file_name(format!("{stem}-retargeted.txt"));
    std::fs::write(&dest, body).with_context(|| format!("写不了 {}", dest.display()))?;
    out.log(
        "",
        LogLevel::Info,
        &format!("对象路径改指持久副本：{swapped} 个 → {}", dest.display()),
    );
    Ok(dest)
}

/// 把上一次抓到的链接命令重放成 DLL（`patch` 模式）。
pub struct LinkDllOptions {
    /// 抓到的 argv 文件（`LinkCommand::argv_file`）。
    pub argv_file: PathBuf,
    /// 输出的 DLL（PDB 会用同名）。
    pub dll: PathBuf,
    pub real_linker: Option<PathBuf>,
    /// 追加参数，例如 stub.o 的路径。
    pub extra: Option<String>,
}

pub struct LinkDllOutcome {
    pub success: bool,
    pub dll: PathBuf,
    pub pdb: Option<PathBuf>,
    /// 改写后的参数（便于核对 `/DLL` 是否生效）。
    pub rewritten: Option<PathBuf>,
}

pub fn link_dll(
    shim: &Path,
    opts: &LinkDllOptions,
    out: &Arc<dyn Output>,
) -> Result<LinkDllOutcome> {
    let log_dir = std::env::temp_dir().join(format!("rgpui-shim-patch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&log_dir);

    let mut cmd = Command::new(shim);
    cmd.env("RGPUI_SHIM_ARGV_FILE", &opts.argv_file);
    cmd.env("RGPUI_SHIM_LOG", &log_dir);
    cmd.env("RGPUI_SHIM_MODE", "patch");
    cmd.env("RGPUI_SHIM_DLL", &opts.dll);
    if let Some(real) = &opts.real_linker {
        cmd.env("RGPUI_SHIM_REAL", real);
    }
    if let Some(extra) = &opts.extra {
        cmd.env("RGPUI_SHIM_EXTRA", extra);
    }
    let status = output::run_command_io(&mut cmd, out, true, true).context("启动垫片失败")?;
    let success = status.success();
    if !success {
        out.log(
            "",
            LogLevel::Warn,
            &format!(
                "（改写后的参数在 {}，可对照看 /DLL 与 /OUT 是否如预期）",
                log_dir.join("last-argv.txt").display()
            ),
        );
    }

    let pdb = opts.dll.with_extension("pdb");
    Ok(LinkDllOutcome {
        success,
        dll: opts.dll.clone(),
        pdb: pdb.is_file().then_some(pdb),
        rewritten: log_dir
            .join("last-argv.txt")
            .is_file()
            .then(|| log_dir.join("last-argv.txt")),
    })
}

/// 垫片 exe 与当前 exe 同目录：`cargo build -p rgpui-cli` 会一起产出。
pub fn locate_shim() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("拿不到自己的路径")?;
    let dir = exe.parent().context("exe 没有父目录")?;
    let candidate = dir.join(format!("rgpui-linker{}", std::env::consts::EXE_SUFFIX));
    if candidate.is_file() {
        return Ok(candidate);
    }
    bail!(
        "找不到垫片 {}（先 `cargo build -p rgpui-cli` 把 bin 都编出来）",
        candidate.display()
    )
}

fn read_commands(log_dir: &Path) -> Result<Vec<LinkCommand>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(log_dir)
        .context("读 shim 日志目录失败")?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .map(|name| {
                    let name = name.to_string_lossy();
                    name.starts_with("argv-") && name.ends_with(".txt")
                })
                .unwrap_or(false)
        })
        .collect();
    files.sort();

    let mut commands = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let args = parse_argv(&text);
        if let Some(mut cmd) = classify(&args) {
            cmd.argv_file = file;
            commands.push(cmd);
        }
    }
    Ok(commands)
}

/// 每行一个被引号包起来的参数（见垫片的 `format_argv`）。
fn parse_argv(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| {
            let trimmed = line.trim();
            let inner = trimmed
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or(trimmed);
            inner.replace("\\\"", "\"")
        })
        .collect()
}

fn classify(args: &[String]) -> Option<LinkCommand> {
    let mut output = None;
    let mut objects = Vec::new();
    let mut libdirs = Vec::new();
    let mut libs = Vec::new();
    let mut flags = Vec::new();

    for arg in args {
        let lower = arg.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("/out:") {
            // 保留大小写（Windows 路径大小写不敏感，但打印出来要能复制）。
            output = Some(PathBuf::from(&arg[arg.len() - rest.len()..]));
        } else if let Some(rest) = lower.strip_prefix("/libpath:") {
            libdirs.push(PathBuf::from(&arg[arg.len() - rest.len()..]));
        } else if lower.ends_with(".o") || lower.ends_with(".obj") {
            objects.push(PathBuf::from(arg));
        } else if lower.ends_with(".lib") && !lower.starts_with('/') {
            libs.push(arg.clone());
        } else {
            flags.push(arg.clone());
        }
    }

    let output = output?;
    Some(LinkCommand {
        argv_file: PathBuf::new(),
        output,
        objects,
        libdirs,
        libs,
        flags,
    })
}

impl LinkCommand {
    /// 打印摘要：这次链接由哪些部分组成。
    pub fn summary(&self) -> String {
        let names: BTreeSet<String> = self
            .objects
            .iter()
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
            .collect();
        format!(
            "out={} objects={} libdirs={} libs={} flags={}",
            self.output.display(),
            self.objects.len(),
            self.libdirs.len(),
            self.libs.len(),
            self.flags.len()
        ) + &if names.is_empty() {
            String::new()
        } else {
            let sample: Vec<String> = names.iter().take(3).cloned().collect();
            format!("（objs 示例：{}）", sample.join(", "))
        }
    }
}

/// 把 `n` 个最常见的 rlib 名字摘要出来，方便判断「链接了哪些 crate」。
pub fn lib_histogram(cmd: &LinkCommand) -> Vec<(String, usize)> {
    let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
    for lib in &cmd.libs {
        *counts.entry(lib.clone()).or_default() += 1;
    }
    let mut pairs: Vec<(String, usize)> = counts.into_iter().collect();
    pairs.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    pairs
}
