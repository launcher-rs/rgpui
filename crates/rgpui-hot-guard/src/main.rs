//! 热更新编辑守卫 —— 两种模式：
//!
//! ```text
//! # 1) 单独盯着源码目录（和已有的 dx serve 并排跑）
//! cargo run -q -p rgpui-hot-guard -- watch --src examples/showcase/src
//!
//! # 2) 一体启动：预检 + 起 dx serve + 边跑边判定（推荐）
//! cargo run -q -p rgpui-hot-guard -- dev --package showcase --bin form_gallery
//! ```
//!
//! 判定逻辑见 [`rgpui_hot_guard`] 的模块文档；预检与启动见 `launch`，
//! 轮询与提示见 `watch`。只读源码文件、只打印，不改任何东西。

mod launch;
mod proc;
mod watch;

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mode = args.first().map(|first| first.as_str()).unwrap_or("watch");

    match mode {
        "dev" => {
            args.remove(0);
            launch::run(parse_dev(args)?)
        }
        "watch" => {
            args.remove(0);
            run_watch(args)
        }
        "-h" | "--help" | "help" => {
            print_help();
            Ok(())
        }
        // 不带子命令时兼容旧用法：`--src …` 直接就是 watch。
        _ => run_watch(args),
    }
}

/// 两种模式共用的参数。
#[derive(Default)]
struct Common {
    src: Vec<PathBuf>,
    interval: Duration,
    once: bool,
}

impl Common {
    fn new() -> Self {
        Self {
            interval: Duration::from_millis(300),
            ..Default::default()
        }
    }

    /// 认领一个参数；认领了就返回 `true`。
    fn take(
        &mut self,
        arg: &str,
        rest: &mut std::iter::Peekable<std::vec::IntoIter<String>>,
    ) -> Result<bool> {
        match arg {
            "--src" => {
                let raw = rest
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--src 需要一个目录"))?;
                self.src.push(PathBuf::from(raw));
            }
            "--interval" => {
                let raw = rest
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--interval 需要一个毫秒数"))?;
                let ms: u64 = raw.parse()?;
                self.interval = Duration::from_millis(ms.max(50));
            }
            "--once" => self.once = true,
            _ => return Ok(false),
        }
        Ok(true)
    }
}

fn run_watch(args: Vec<String>) -> Result<()> {
    let mut common = Common::new();
    let mut rest = args.into_iter().peekable();
    while let Some(arg) = rest.next() {
        if common.take(&arg, &mut rest)? {
            continue;
        }
        match arg.as_str() {
            "-h" | "--help" => {
                return {
                    print_help();
                    Ok(())
                };
            }
            other if other.starts_with('-') => {
                anyhow::bail!("不认识的参数：{other}（--help 看用法）")
            }
            // 位置参数当目录，兼容 `rgpui-hot-guard src`。
            dir => common.src.push(PathBuf::from(dir)),
        }
    }
    if common.src.is_empty() {
        common.src.push(PathBuf::from("src"));
    }

    println!(
        "热更新编辑守卫：盯着 {} 个目录，每 {}ms 轮询一次",
        common.src.len(),
        common.interval.as_millis()
    );
    println!("判定是启发式的，最终以 dx 日志的「热补丁已装载」为准；Ctrl+C 退出。");

    let mut watch = crate::watch::Watch::new(common.src, common.interval)?;
    watch.print_baseline();
    if common.once {
        return Ok(());
    }
    println!("等待保存...\n");
    loop {
        // watch 模式下没人能替 dx 重建，判定结果只是一句提示，重启留给用户。
        let _ = watch.tick()?;
        std::thread::sleep(watch.interval());
    }
}

fn parse_dev(args: Vec<String>) -> Result<launch::Options> {
    let mut common = Common::new();
    let mut opts = launch::Options {
        package: None,
        bin: None,
        port: 9911,
        addr: "127.0.0.1".into(),
        profile: "rgpui-hot".into(),
        features: "hot-reload".into(),
        open: false,
        dry_run: false,
        passthrough: Vec::new(),
        src: Vec::new(),
        interval: Duration::from_millis(300),
    };

    let mut rest = args.into_iter().peekable();
    while let Some(arg) = rest.next() {
        if common.take(&arg, &mut rest)? {
            continue;
        }
        match arg.as_str() {
            "--package" => {
                opts.package = Some(
                    rest.next()
                        .ok_or_else(|| anyhow::anyhow!("--package 需要一个包名"))?,
                )
            }
            "--bin" => {
                opts.bin = Some(
                    rest.next()
                        .ok_or_else(|| anyhow::anyhow!("--bin 需要一个 bin 名"))?,
                )
            }
            "--port" => {
                let raw = rest
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--port 需要一个端口号"))?;
                opts.port = raw.parse()?;
            }
            "--addr" => {
                opts.addr = rest
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--addr 需要一个地址"))?;
            }
            "--profile" => {
                opts.profile = rest
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--profile 需要一个名字"))?;
            }
            "--features" => {
                opts.features = rest
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--features 需要一段值"))?;
            }
            "--open" => opts.open = true,
            "--dry-run" => opts.dry_run = true,
            "--" => {
                // 其余参数原样交给 dx。
                opts.passthrough.extend(rest.by_ref());
            }
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            other => anyhow::bail!("不认识的参数：{other}（--help 看用法）"),
        }
    }

    opts.src = common.src;
    opts.interval = common.interval;
    Ok(opts)
}

fn print_help() {
    println!(
        "rgpui-hot-guard —— 热更新编辑守卫\n\n\
         用法：\n  \
           rgpui-hot-guard watch [--src <目录>]... [--interval <毫秒>] [--once]\n  \
           rgpui-hot-guard dev   [--package <包>] [--bin <bin>] [--port <端口>] [--dry-run] [-- <dx 参数>]...\n\n\
         watch（默认）：只盯目录、只打印判定，和已有的 dx serve 并排跑。\n\
         dev：预检 + 起 dx serve + 边跑边判定，一条命令搞定。\n\n\
         --src        要盯的源码目录，可重复（watch 默认 ./src，dev 默认目标 crate 的 src/）\n\
         --interval   轮询间隔，默认 300ms\n\
         --once       只做一次基线扫描并打印条目数，用来确认「盯对了目录」\n\
         --dry-run    （dev）只做预检并打印将要执行的 dx 命令行\n\
         --open       （dev）让 dx 打开浏览器（桌面窗口应用一般不需要）"
    );
}
