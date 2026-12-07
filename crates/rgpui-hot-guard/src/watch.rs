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
    /// `dev` 模式把它设成 true：判定「不能补丁」时本进程会重启 dx，提示文案要跟着变。
    ///
    /// 这个开关不是风格问题：`dev` 给 dx 传了 `--interactive false`（否则 dx 的
    /// 全屏 TUI 会盖掉守卫自己的输出），而 dx 在该模式下 `Output::wait()` 直接
    /// `pending()`，键盘事件一个都不读——「按 r 重建」在 dev 里是**失效**的，
    /// 只能由我们替它重建。
    auto_restart: bool,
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
            auto_restart: false,
        })
    }

    pub fn interval(&self) -> Duration {
        self.interval
    }

    /// 交给 [`crate::launch`] 打开：判定为「不能补丁」时由调用方重启 dx。
    pub fn set_auto_restart(&mut self, on: bool) {
        self.auto_restart = on;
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

    /// 扫一遍，把变化打印出来；返回「这次变化需要整窗重建」。
    pub fn tick(&mut self) -> Result<bool> {
        let next = scan(&self.dirs)?;
        let restart = report(&self.state, &next, &mut self.ctx, self.auto_restart);
        self.state = next;
        Ok(restart)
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

/// 打印一轮增量；返回「是否需要整窗重建」。
fn report(
    before: &BTreeMap<PathBuf, Entry>,
    after: &BTreeMap<PathBuf, Entry>,
    ctx: &mut Ctx,
    auto_restart: bool,
) -> bool {
    let mut restart = false;
    for (path, new) in after {
        let Some(old) = before.get(path) else {
            println!(
                "{} {}",
                marker(false),
                format_args!("新增文件 {} → 需要重启", shown(path))
            );
            ctx.last_restart = Some(Instant::now());
            restart = true;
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
                restart |= print_file_report(path, &report, ctx, auto_restart);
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
            restart = true;
        }
    }
    restart
}

/// 打印单文件判定；返回「需要整窗重建」。
fn print_file_report(path: &Path, report: &Report, ctx: &mut Ctx, auto_restart: bool) -> bool {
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
        return false;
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
        if auto_restart {
            "→ 由本进程重启 dx 做一次干净重建（实体状态会丢）；若绕过本进程直接收补丁，实测会 panic 退出（view type must match → abort）"
        } else {
            "→ 需要整窗重建：dev 模式会自动重启 dx；交互模式的 dx 里可按 r（dev 为不遮自己的输出给 dx 传了 --interactive false，此时 r 无效）；不重建就收补丁会 panic 退出"
        }
    );
    ctx.last_restart = Some(Instant::now());
    true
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

#[cfg(test)]
mod tests {
    use super::Watch;
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rgpui-guard-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    fn write(path: &Path, text: &str) {
        let mut file = std::fs::File::create(path).expect("创建文件");
        file.write_all(text.as_bytes()).expect("写文件");
        file.sync_all().expect("落盘");
    }

    /// 落盘后 mtime 必须变，否则 tick 会以为没改动；给文件系统一点时间。
    fn settle() {
        std::thread::sleep(Duration::from_millis(30));
    }

    /// 端到端验一遍「判定 → tick 返回值」的接线：dev 就是靠它决定要不要重启 dx。
    #[test]
    fn tick_reports_restart_only_for_structural_edits() {
        let dir = temp_dir();
        let file = dir.join("main.rs");
        write(&file, "struct S { a: u32 }\nfn f() -> u32 { 1 }\n");

        let mut watch = Watch::new(vec![dir.clone()], Duration::from_millis(50)).expect("建基线");
        watch.set_auto_restart(true);

        settle();
        write(&file, "struct S { a: u32 }\nfn f() -> u32 { 2 }\n");
        assert!(
            !watch.tick().expect("扫第一轮"),
            "只改函数体：不该触发重启（dx 自己发补丁）"
        );

        settle();
        write(&file, "struct S { a: u32, b: u32 }\nfn f() -> u32 { 2 }\n");
        assert!(
            watch.tick().expect("扫第二轮"),
            "改结构体字段：必须触发重启（不重启就是坏补丁 → 应用 abort）"
        );

        settle();
        write(
            &file,
            "// 只是加一行注释\nstruct S { a: u32, b: u32 }\nfn f() -> u32 { 2 }\n",
        );
        assert!(!watch.tick().expect("扫第三轮"), "只改注释：不该触发重启");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
