//! `rgpui`（无参数）/ `rgpui tui`：交互控制台。
//!
//! 入口规则只有两条：
//! - 不带任何参数且 stdin/stdout 都是终端 → 进入本控制台（`bare_invocation_enters_console`）；
//! - 带任何参数 → 一律走行式 CLI 子命令，不在子命令里响应 `r`/`R`/`q`。
//!
//! 控制台本身是普通 rgpui 应用（跑在 `rgpui-tui` 后端上）：首页列出快捷动作，
//! 进入 Android / 桌面热更新后显示状态条 + 日志 + 可点击按钮，按键 `r`/`R`/`q`
//! 对应内核的 [`crate::dev::DevCommand`]；任务面板在后台跑一次性命令（如构建
//! Android APK）并展示日志；Android 工程维护面板把 sync / init / install /
//! keystore 四个维护动作放进可选择的动作菜单后台执行；环境检查（doctor）把后台
//! 检查结果以可滚动列表展示（`r` 重新检查 / `q` 返回）；配置屏展示生效配置并可
//! 生成默认 `rgpui.toml`；场景自检面板可编辑 `scene` 参数并在后台运行、日志逐行
//! 回显；新建项目向导在后台生成工程骨架并把日志逐行展示。

mod android_tools;
mod auto_keys;
mod config_screen;
mod console;
mod doctor;
mod logbuf;
mod new_project;
mod runtime;
mod scene;
mod target;
mod target_monitor;
mod task;
mod theme;
mod widgets;
mod workspace;

use std::io::IsTerminal as _;

/// 无参数时是否进控制台：stdin 与 stdout 必须都是交互终端。
///
/// 管道 / 重定向 / CI / agent 调用即使无参数也返回 `false`——此时应打印帮助，
/// 绝不能在非终端环境里挂起一个全屏界面。
pub fn bare_invocation_enters_console(stdin_tty: bool, stdout_tty: bool) -> bool {
    stdin_tty && stdout_tty
}

/// 启动交互控制台；`rgpui tui` 显式调用时非终端直接报错，不静默降级。
pub fn run() -> anyhow::Result<()> {
    let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    // `RGPUI_TUI_ALLOW_NON_TTY=1` 仅用于自动化冒烟/截图：非 TTY 下 rgpui-tui 会跳过 raw mode
    // 并照常把帧写到重定向目标（配合 RGPUI_TUI_AUTO_QUIT_MS 自动退出）。
    if !interactive && std::env::var_os("RGPUI_TUI_ALLOW_NON_TTY").is_none() {
        anyhow::bail!(
            "交互控制台需要交互终端（stdin/stdout 都是 TTY）；脚本与 CI 请直接使用带参数的子命令"
        );
    }
    console::run()
}
