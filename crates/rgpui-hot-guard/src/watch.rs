//! 盯目录 + 每次保存给一句判定。
//!
//! `rgpui-hot-guard` 的默认模式就是它：另开一个终端，和 `dx serve` 并排跑。
//! `dev` 模式（见 [`crate::launch`]）把同一个 `Watch` 跑在自己的主循环里，
//! 于是「起 dx」和「判定」合成一条命令。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use anyhow::Result;
use rgpui_hot_guard::{Analysis, ChangeKind, Report, analyze, diff};

/// 扫描结果里的一格：文件时间戳 + 解析产物。
struct Entry {
    mtime: SystemTime,
    /// `None` = 解析失败（多半是编辑中间态），本次跳过判定。
    analysis: Option<Analysis>,
}

/// 跨保存之间要记住的东西。
#[derive(Default)]
struct Ctx {
    /// 最近一次「不能热补丁」的判定时刻。用来给紧接着的「可补丁」加一句提醒——
    /// 连着保存两次很常见（先加字段、再补初始化），第二次只看得到函数体变化，
    /// 说「可补丁」在语义上没错，但那时 dx 可能还在为上一次的变化发补丁。
    last_restart: Option<Instant>,
}

/// 触发重启后，多久之内的「可补丁」判定要附带提醒。
const RESTART_REMINDER: Duration = Duration::from_secs(20);

pub struct Watch {
    dirs: Vec<PathBuf>,
    interval: Duration,
    state: BTreeMap<PathBuf, Entry>,
    ctx: Ctx,
}

impl Watch {
    /// 建基线：立刻扫一遍，之后每次 [`Watch::tick`] 只报增量。
    pub fn new(dirs: Vec<PathBuf>, interval: Duration) -> Result<Self> {
        for dir in &dirs {
            if !dir.is_dir() {
                anyhow::bail!("{} 不是目录", dir.display());
            }
        }
        Ok(Self {
            state: scan(&dirs)?,
            dirs,
            interval,
            ctx: Ctx::default(),
        })
    }

    pub fn interval(&self) -> Duration {
        self.interval
    }

    /// 打印「盯了几个目录、几个文件、几个条目」，用来确认盯对了地方。
    pub fn print_baseline(&self) {
        for dir in &self.dirs {
            let files = self
                .state
                .keys()
                .filter(|path| path.starts_with(dir))
                .count();
            let items: usize = self
                .state
                .values()
                .filter_map(|entry| entry.analysis.as_ref())
                .map(|analysis| analysis.slots.len())
                .sum();
            println!("  {} · {files} 个文件 · {items} 个条目", dir.display());
        }
    }

    /// 扫一遍，把变化打印出来。
    pub fn tick(&mut self) -> Result<()> {
        let next = scan(&self.dirs)?;
        report(&self.state, &next, &mut self.ctx);
        self.state = next;
        Ok(())
    }
}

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
        // 读不到就当作解析失败，等下次保存再判。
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
            ctx.last_restart = Some(Instant::now());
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

fn print_file_report(path: &Path, report: &Report, ctx: &mut Ctx) {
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
                        "注意：{} 秒前那次保存不能热补丁，dx 可能还在重建，这次的补丁可能被它吞掉",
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
            ChangeKind::Structure => format!("{}：{}", change.verb, change.slot.display()),
            ChangeKind::Added | ChangeKind::Removed => {
                format!("{}：{}", change.kind.label(), change.slot.display())
            }
        };
        println!("     · {detail}");
    }
    println!(
        "     {}",
        "→ 在 dx 里按 r 重建（实体状态会丢）；不重建直接跑，实测会 panic 退出（view type must match → abort）"
    );
    ctx.last_restart = Some(Instant::now());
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
