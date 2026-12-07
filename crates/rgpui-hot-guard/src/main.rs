//! 热更新编辑守卫 —— 盯着源码目录，每次保存给一句人话判定。
//!
//! ```text
//! # 另开一个终端，和 dx serve 并排跑
//! cargo run -q -p rgpui-hot-guard -- --src examples/showcase/src
//! ```
//!
//! 保存后立刻打印「这次会出补丁」还是「这次要重启（实体状态会丢）」，
//! 判定逻辑见 [`rgpui_hot_guard`] 的模块文档。
//!
//! 只读文件、只打印，不改任何东西，随时可以关掉。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::Result;
use rgpui_hot_guard::{Analysis, ChangeKind, analyze, diff};

struct Options {
    dirs: Vec<PathBuf>,
    interval: Duration,
    once: bool,
}

impl Options {
    fn parse() -> Result<Self> {
        let mut dirs = Vec::new();
        let mut interval = Duration::from_millis(300);
        let mut once = false;
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--once" => once = true,
                "--interval" => {
                    let raw = args
                        .next()
                        .ok_or_else(|| anyhow::anyhow!("--interval 需要一个毫秒数"))?;
                    let ms: u64 = raw.parse()?;
                    interval = Duration::from_millis(ms.max(50));
                }
                "--src" => {
                    let raw = args
                        .next()
                        .ok_or_else(|| anyhow::anyhow!("--src 需要一个目录"))?;
                    dirs.push(PathBuf::from(raw));
                }
                "-h" | "--help" => {
                    print_help();
                    std::process::exit(0);
                }
                other if other.starts_with('-') => {
                    anyhow::bail!("不认识的参数：{other}（--help 看用法）")
                }
                other => dirs.push(PathBuf::from(other)),
            }
        }
        if dirs.is_empty() {
            dirs.push(PathBuf::from("src"));
        }
        for dir in &dirs {
            if !dir.is_dir() {
                anyhow::bail!("{} 不是目录", dir.display());
            }
        }
        Ok(Self {
            dirs,
            interval,
            once,
        })
    }
}

fn print_help() {
    println!(
        "rgpui-hot-guard —— 热更新编辑守卫\n\n\
         用法：rgpui-hot-guard [--src <目录>]... [--interval <毫秒>] [--once]\n\n\
         --src        要盯的源码目录，可重复（默认 ./src）\n\
         --interval   轮询间隔，默认 300ms\n\
         --once       只做一次基线扫描并打印条目数，用来确认「盯对了目录」"
    );
}

/// 单文件的当前状态。
struct Entry {
    mtime: SystemTime,
    /// `None` = 解析失败（多半是编辑中间态），本次跳过判定。
    analysis: Option<Analysis>,
}

fn main() -> Result<()> {
    let opts = Options::parse()?;

    println!(
        "热更新编辑守卫：盯着 {} 个目录，每 {}ms 轮询一次",
        opts.dirs.len(),
        opts.interval.as_millis()
    );
    println!("判定是启发式的，最终以 dx 日志的「热补丁已装载」为准；Ctrl+C 退出。");

    let mut state = scan(&opts.dirs)?;
    for dir in &opts.dirs {
        let files = state.keys().filter(|p| p.starts_with(dir)).count();
        let items: usize = state
            .values()
            .filter_map(|entry| entry.analysis.as_ref())
            .map(|analysis| analysis.slots.len())
            .sum();
        println!("  {} · {files} 个文件 · {items} 个条目", dir.display());
    }
    if opts.once {
        return Ok(());
    }
    println!("等待保存...\n");

    let mut ctx = Ctx::default();
    loop {
        std::thread::sleep(opts.interval);
        let next = scan(&opts.dirs)?;
        report(&state, &next, &mut ctx);
        state = next;
    }
}

/// 跨保存之间要记住的东西。
#[derive(Default)]
struct Ctx {
    /// 最近一次「需要重启」的判定时刻。用来给紧接着的「可补丁」加一句提醒——
    /// 连着保存两次很常见（先加字段、再补初始化），第二次只看函数体会说「可补丁」，
    /// 但那时 dx 可能还在为上一次的重建跑着。
    last_restart: Option<std::time::Instant>,
}

/// 触发重启后，多久之内的「可补丁」判定要附带提醒。
const RESTART_REMINDER: Duration = Duration::from_secs(20);

/// 扫描所有 `.rs` 文件；`target`、隐藏目录跳过。
fn scan(dirs: &[PathBuf]) -> Result<BTreeMap<PathBuf, Entry>> {
    let mut files = Vec::new();
    for dir in dirs {
        walk(dir, &mut files);
    }
    let mut state = BTreeMap::new();
    for path in files {
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        let Ok(mtime) = meta.modified() else {
            continue;
        };
        // 解析到这里做，读失败就当作解析失败，等下次保存再判。
        let analysis = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| analyze(&text).ok());
        state.insert(path, Entry { mtime, analysis });
    }
    Ok(state)
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name != "target" && !name.starts_with('.') {
                walk(&path, out);
            }
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

fn report(before: &BTreeMap<PathBuf, Entry>, after: &BTreeMap<PathBuf, Entry>, ctx: &mut Ctx) {
    for (path, new) in after {
        let Some(old) = before.get(path) else {
            println!(
                "{} {}",
                marker(false),
                format_args!("新增文件 {} → 需要重启", shown(path))
            );
            ctx.last_restart = Some(std::time::Instant::now());
            continue;
        };
        if old.mtime == new.mtime {
            continue;
        }
        match (&old.analysis, &new.analysis) {
            (Some(old_analysis), Some(new_analysis)) => {
                let report = diff(old_analysis, new_analysis);
                if report.is_silent() {
                    continue;
                }
                print_file_report(path, &report, ctx);
            }
            (Some(_), None) => println!(
                "{} {}",
                marker(false),
                format_args!(
                    "{} 解析失败（多半是正编辑到一半）→ 这次跳过判定，再保存一次即可",
                    shown(path)
                )
            ),
            // 之前解析失败、现在能解析：没有基线，只能提示重新保存一次。
            (None, Some(_)) => println!(
                "{} {}",
                marker(false),
                format_args!(
                    "{} 上次解析失败、这次成功 → 还没有基线，再保存一次就能判定",
                    shown(path)
                )
            ),
            (None, None) => {}
        }
    }

    // 删除文件只在扫到的目录范围内看得到，提示一句就够。
    for path in before.keys() {
        if !after.contains_key(path) {
            println!(
                "{} {}",
                marker(false),
                format_args!("删除文件 {} → 需要重启", shown(path))
            );
        }
    }
}

fn print_file_report(path: &Path, report: &rgpui_hot_guard::Report, ctx: &mut Ctx) {
    if report.is_patchable() {
        let names = report
            .bodies
            .iter()
            .map(|slot| slot.display())
            .collect::<Vec<_>>()
            .join("、");
        println!(
            "{} {}",
            marker(true),
            format_args!(
                "{} — 只改了函数体或常量值（{names}）→ 会出热补丁",
                shown(path)
            )
        );
        if let Some(at) = ctx.last_restart {
            let elapsed = at.elapsed();
            if elapsed < RESTART_REMINDER {
                println!(
                    "     {}",
                    format_args!(
                        "注意：{} 秒前那次保存触发了重启，dx 可能还在重建，这次的补丁可能被它吞掉",
                        elapsed.as_secs()
                    )
                );
            }
        }
        return;
    }

    println!(
        "{} {}",
        marker(false),
        format_args!(
            "{} → 这次改动不能热补丁（dx 照样会发补丁，但补丁和应用的内存布局对不上）：",
            shown(path)
        )
    );
    for change in &report.structural {
        let detail = match change.kind {
            ChangeKind::Structure => {
                format!("{}：{}", change.verb, change.slot.display())
            }
            ChangeKind::Added | ChangeKind::Removed => {
                format!("{}：{}", change.kind.label(), change.slot.display())
            }
        };
        println!("     · {detail}");
    }
    println!(
        "     {}",
        format_args!(
            "→ 在 dx serve 里按 r 重建（实体状态会丢）；不重建直接跑，实测会 panic 退出（view type must match → abort）"
        )
    );
    ctx.last_restart = Some(std::time::Instant::now());
}

fn marker(ok: bool) -> &'static str {
    if ok { "✅" } else { "⚠️ " }
}

/// 只显示相对当前目录的路径，终端里短一点。
fn shown(path: &Path) -> String {
    path.strip_prefix(std::env::current_dir().unwrap_or_default())
        .unwrap_or(path)
        .display()
        .to_string()
}
