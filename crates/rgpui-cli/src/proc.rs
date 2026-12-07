//! 带超时的外部命令执行。
//!
//! 环境检查类命令（`adb devices`、`java -version`、`llvm-strip --version` …）
//! 正常几百毫秒就返回，但 `adb devices` 在设备半连接、adb server 端口被占用、
//! 或 Windows 上 adb 卡在 USB 枚举时会**永久阻塞**——`Command::output()` 没有
//! 超时语义，整个 `rgpui doctor` 就跟着挂住不返回。
//!
//! 这里给出一条统一路径：管道输出 + 每根管道一个读取线程 + 轮询 `try_wait`
//! + 超时杀**整棵**进程树。只用于「短命、可重试」的探测命令；长时间运行的
//!   命令（`cargo ndk`、`adb logcat`、`dx serve`）不要用这里。
//!
//! ## 为什么要杀进程树，而不是只 `Child::kill`
//!
//! `kill()` 只杀直接子进程。`adb` 这类工具会再拉起 `adb server`（孙子进程），
//! 孙子继承了管道句柄，父进程被杀后管道**不会** EOF，读取线程照样挂到孙子退出
//! 为止——实测 `cmd /C ping -n 30` 在 300ms 超时下仍然卡了近 30 秒。
//! 所以 Windows 上走 `taskkill /F /T`，并且读取结果用带超时的 channel 收，
//! 保证本函数一定能在 timeout 附近返回。

use std::io::Read;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// 进程退出后等管道收尾的宽限。正常情况下管道随即 EOF，这只是一道保险。
const DRAIN_GRACE: Duration = Duration::from_secs(2);
/// 强杀之后的收尾宽限（孙子进程可能还没退干净，不能无限等）。
const KILL_DRAIN_GRACE: Duration = Duration::from_millis(300);

/// 执行命令并捕获输出，超过 `timeout` 就杀掉整棵进程树。
///
/// 返回 `None` 表示：启动失败、等待出错，或**超时**（此时进程树已被清理）。
/// 调用方通常把 `None` 当作「这个工具不可用」，不必区分原因。
pub fn output_with_timeout(cmd: &str, args: &[&str], timeout: Duration) -> Option<Output> {
    let mut child = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;

    // 两根管道各起一个读取线程：只读 stdout 再读 stderr 会在子进程写满
    // stderr 缓冲区时互锁（adb 会往 stderr 打 server 启动信息）。
    let stdout_rx = drain_pipe(
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    );
    let stderr_rx = drain_pipe(
        child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    );

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let status: Option<ExitStatus> = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(_) => break None,
        }
        if Instant::now() >= deadline {
            kill_tree(&mut child);
            let _ = child.wait();
            timed_out = true;
            break None;
        }
        thread::sleep(Duration::from_millis(20));
    };

    let grace = if timed_out {
        KILL_DRAIN_GRACE
    } else {
        DRAIN_GRACE
    };
    let stdout = stdout_rx.recv_timeout(grace).unwrap_or_default();
    let stderr = stderr_rx.recv_timeout(grace).unwrap_or_default();

    if timed_out {
        return None;
    }
    Some(Output {
        status: status?,
        stdout,
        stderr,
    })
}

/// 起一个线程把管道读干净，结果经 channel 送回（这样调用方可以带超时收，
/// 不会被仍持有管道句柄的孙子进程拖住）。
fn drain_pipe(pipe: Option<Box<dyn Read + Send>>) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    match pipe {
        Some(mut pipe) => {
            thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = pipe.read_to_end(&mut buf);
                let _ = tx.send(buf);
            });
        }
        None => {
            let _ = tx.send(Vec::new());
        }
    }
    rx
}

/// 杀掉子进程及其所有后代。
///
/// Windows 用 `taskkill /F /T`（`/T` 才是关键：`adb` 的 `adb server` 是孙子
/// 进程）；其它平台只有 `kill`，孙子进程要等它自己退出，靠 `KILL_DRAIN_GRACE`
/// 兜住返回时间。
fn kill_tree(child: &mut std::process::Child) {
    #[cfg(windows)]
    {
        // taskkill 自己理论上也可能卡（句柄异常），套一层超时兜底。
        let _ = output_with_timeout(
            "taskkill",
            &["/F", "/T", "/PID", &child.id().to_string()],
            Duration::from_secs(3),
        );
    }
    let _ = child.kill();
}

/// [`output_with_timeout`] 的返回值，字段语义与 [`std::process::Output`] 一致，
/// 但内容已确保读完（不依赖 `wait_with_output`，因为它不能配合已 `try_wait`
/// 过的子进程）。
pub struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Output {
    /// 命令是否成功退出。
    pub fn success(&self) -> bool {
        self.status.success()
    }

    /// stdout + stderr 合并成字符串。部分工具（`java -version`）把版本信息打到
    /// stderr，检查类场景统一合并更省事。
    pub fn merged(&self) -> String {
        let mut text = String::from_utf8_lossy(&self.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&self.stderr));
        text
    }
}

#[cfg(test)]
mod tests {
    use super::output_with_timeout;
    use std::time::{Duration, Instant};

    /// 冒烟：正常命令能在超时内拿到输出。
    #[test]
    fn captures_fast_command() {
        let (cmd, args) = if cfg!(windows) {
            ("cmd", vec!["/C", "echo hi"])
        } else {
            ("echo", vec!["hi"])
        };
        let out = output_with_timeout(cmd, &args, Duration::from_secs(10)).expect("应能执行");
        assert!(out.success());
        assert!(out.merged().contains("hi"));
    }

    /// 超时必须真的返回，而不是跟着卡住——这正是 `adb devices` 卡死 doctor 的场景。
    ///
    /// 用 `cmd /C ping` 而不是 `cmd /C timeout`：ping 是 shell 的**孙子**进程，
    /// 能同时验证「杀进程树」和「带超时收管道」两件事（只杀直接子进程时，
    /// 孙子占着管道会让这里耗到 30 秒）。
    #[test]
    fn times_out_instead_of_hanging() {
        let (cmd, args) = if cfg!(windows) {
            ("cmd", vec!["/C", "ping -n 30 127.0.0.1 >NUL"])
        } else {
            ("sleep", vec!["30"])
        };
        let start = Instant::now();
        let out = output_with_timeout(cmd, &args, Duration::from_millis(300));
        let spent = start.elapsed();
        assert!(out.is_none(), "超时应返回 None");
        assert!(
            spent < Duration::from_secs(3),
            "超时路径耗时 {spent:?}，说明没杀干净或管道收尾没超时"
        );
    }
}
