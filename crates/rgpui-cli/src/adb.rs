use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use crate::output::{LogLevel, Output};
use crate::proc::output_with_timeout;

/// 探测类 adb 调用的超时。`adb devices` 在设备半连接 / adb server 端口被占用时会
/// 永久阻塞，没有超时就会把整个 `rgpui doctor` 挂住（实测踩过）。
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// 查找 adb 可执行文件路径：先查 PATH，再查 ANDROID_HOME/platform-tools。
/// 找不到返回 None。
pub fn find_adb() -> Option<String> {
    // 1. PATH 中直接可用（which 式探测）
    if let Some(output) = output_with_timeout("adb", &["version"], Duration::from_secs(3))
        && output.success()
    {
        return Some("adb".to_string());
    }
    // 2. ANDROID_HOME / ANDROID_SDK_ROOT 的 platform-tools
    let sdk = std::env::var("ANDROID_HOME")
        .or_else(|_| std::env::var("ANDROID_SDK_ROOT"))
        .ok()?;
    let exe = if cfg!(windows) { "adb.exe" } else { "adb" };
    let candidate: PathBuf = PathBuf::from(&sdk).join("platform-tools").join(exe);
    if candidate.exists() {
        return Some(candidate.to_string_lossy().to_string());
    }
    None
}

/// 执行 adb 命令并返回是否成功。adb 找不到时返回 Err。
///
/// 失败时把 adb 自己的 stdout/stderr 打出来——`adb install` 的真实原因
/// （签名冲突、设备离线、USB 安装被拒等）全在子进程输出里，只报布尔值无法诊断。
pub fn run_adb(args: &[&str]) -> anyhow::Result<bool> {
    run_adb_out(args, &crate::output::plain())
}

/// 同 [`run_adb`]，但失败信息写进指定 [`Output`]（TUI 会话不能直接写 stderr）。
pub fn run_adb_out(args: &[&str], out: &Arc<dyn Output>) -> anyhow::Result<bool> {
    let adb = find_adb()
        .ok_or_else(|| anyhow::anyhow!("adb 未找到，请安装 platform-tools 或设置 ANDROID_HOME"))?;
    let output = Command::new(&adb).args(args).output()?;
    if !output.status.success() {
        out.log(
            "",
            LogLevel::Warn,
            &format!(
                "adb {} 失败（{}）：\n{}{}",
                args.first().copied().unwrap_or("<none>"),
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ),
        );
    }
    Ok(output.status.success())
}

/// 执行探测型 adb 命令并捕获 stdout（trim 后）。失败、找不到或超时返回 None。
///
/// 带 [`PROBE_TIMEOUT`]：只给「快进快出」的查询用，不要用它跑 install / logcat。
pub fn adb_output(args: &[&str]) -> Option<String> {
    let adb = find_adb()?;
    let output = output_with_timeout(&adb, args, PROBE_TIMEOUT)?;
    if output.success() {
        String::from_utf8(output.stdout)
            .ok()
            .map(|s| s.trim().to_string())
    } else {
        None
    }
}
