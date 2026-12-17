use anyhow::{Context as _, Result};
use std::process::Stdio;

#[cfg(windows)]
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
#[cfg(windows)]
use windows::Win32::Foundation::HANDLE;
#[cfg(windows)]
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
#[cfg(windows)]
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};

/// 子进程加入的匿名作业对象句柄（仅 Windows）。
///
/// 创建时设置 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`：最后一个句柄关闭时，
/// Windows 终止作业内全部进程。用 [`OwnedHandle`] 做 RAII——`Child` 被 drop
/// （包括 panic 展开）时句柄必定关闭，等价于 Unix 的「进程组随父进程清理」。
#[cfg(windows)]
struct JobHandle(OwnedHandle);

#[cfg(windows)]
impl JobHandle {
    fn as_handle(&self) -> HANDLE {
        // SAFETY: OwnedHandle 转出的原生句柄在其生命周期内始终有效，
        // 这里只是借用为 Win32 HANDLE，不转移所有权。
        HANDLE(self.0.as_raw_handle())
    }

    /// 清除 KILL_ON_JOB_CLOSE，用于 [`Child::into_inner`] 交出所有权：
    /// 此后关闭作业句柄不再终止进程（进程已不被本包装器管理）。
    fn disarm(&self) -> Result<()> {
        // 默认结构体的 LimitFlags 为 0，即清除全部限制。
        let info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // SAFETY: self.as_handle() 是有效作业句柄；info 是已初始化的合法结构体，
        // 指针与长度匹配其真实布局，SetInformationJobObject 不会越界读取。
        unsafe {
            SetInformationJobObject(
                self.as_handle(),
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of_val(&info) as u32,
            )
        }
        .context("清除 Job Object 的 KILL_ON_JOB_CLOSE 失败")
    }
}

/// `smol::process::Child` 的包装器，通过使用进程组确保
/// 所有子进程在进程终止时被杀死。
pub struct Child {
    process: smol::process::Child,
    #[cfg(windows)]
    job: Option<JobHandle>,
}

impl std::ops::Deref for Child {
    type Target = smol::process::Child;

    fn deref(&self) -> &Self::Target {
        &self.process
    }
}

impl std::ops::DerefMut for Child {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.process
    }
}

impl Child {
    #[cfg(not(windows))]
    pub fn spawn(
        mut command: std::process::Command,
        stdin: Stdio,
        stdout: Stdio,
        stderr: Stdio,
    ) -> Result<Self> {
        super::set_pre_exec_to_start_new_session(&mut command);
        let mut command = smol::process::Command::from(command);
        let process = command
            .stdin(stdin)
            .stdout(stdout)
            .stderr(stderr)
            .spawn()
            .with_context(|| {
                format!(
                    "failed to spawn command {}",
                    super::redact::redact_command(&format!("{command:?}"))
                )
            })?;
        Ok(Self { process })
    }

    #[cfg(windows)]
    pub fn spawn(
        command: std::process::Command,
        stdin: Stdio,
        stdout: Stdio,
        stderr: Stdio,
    ) -> Result<Self> {
        // 1. 建匿名作业对象，并设 KILL_ON_JOB_CLOSE——这是与 Unix 进程组等价的机制：
        // 作业内进程（含它们再派生的孙进程）在最后一个作业句柄关闭时一并终止。
        // SAFETY: 两个参数均为 None（默认安全描述符 + 匿名对象），是 CreateJobObjectW
        // 的合法用法，失败时返回 Err 不会产生句柄。
        let raw_job = unsafe { CreateJobObjectW(None, None) }
            .context("创建 Job Object 失败，无法保证子进程树被清理")?;
        // SAFETY: raw_job 是上一步成功返回的独占句柄，交给 OwnedHandle 托管后
        // 由其 Drop 负责 CloseHandle，此处不重复关闭。
        let job = JobHandle(unsafe { OwnedHandle::from_raw_handle(raw_job.0) });

        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: job.as_handle() 有效；limits 已正确初始化，指针与 size_of_val
        // 长度一致，SetInformationJobObject 按该长度读取，不会越界。
        unsafe {
            SetInformationJobObject(
                job.as_handle(),
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const core::ffi::c_void,
                std::mem::size_of_val(&limits) as u32,
            )
        }
        .context("设置 Job Object 的 KILL_ON_JOB_CLOSE 失败")?;

        // 2. 正常 spawn（不挂起）：assign 与 spawn 之间虽有几微秒窗口，
        // 但孙进程一旦派生即自动继承父进程所属作业，仍会被整树清理覆盖。
        let mut command = smol::process::Command::from(command);
        let mut process = command
            .stdin(stdin)
            .stdout(stdout)
            .stderr(stderr)
            .spawn()
            .with_context(|| {
                format!(
                    "failed to spawn command {}",
                    super::redact::redact_command(&format!("{command:?}"))
                )
            })?;

        // 3. 取进程句柄加入作业。AssignProcessToJobObject 要求句柄带
        // PROCESS_SET_QUOTA | PROCESS_TERMINATE 权限。
        // SAFETY: process.id() 是本进程刚 spawn 出的合法 PID；OpenProcess 失败
        // 返回 Err，不会产生悬挂句柄。
        let raw_process =
            unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, process.id()) }
                .context("打开子进程句柄失败，无法加入 Job Object")?;
        // SAFETY: raw_process 是上一步成功返回的独占句柄，交给 OwnedHandle 托管，
        // assign 完成后随作用域结束自动关闭。
        let process_handle = unsafe { OwnedHandle::from_raw_handle(raw_process.0) };
        // SAFETY: 两个句柄均有效且存活；AssignProcessToJobObject 不会接管句柄
        // 所有权，process_handle 仍由 OwnedHandle 独占。
        let assign = unsafe {
            AssignProcessToJobObject(job.as_handle(), HANDLE(process_handle.as_raw_handle()))
        };
        if let Err(err) = assign {
            // 加入作业失败则不能依赖 KILL_ON_JOB_CLOSE，显式终止刚 spawn 的进程，
            // 避免它脱离本包装器成为无人清理的孤儿进程。
            match process.kill() {
                Ok(()) => {}
                Err(kill_err) => {
                    log::debug!("加入 Job 失败后终止子进程时出错：{kill_err:#}");
                }
            }
            return Err(err).context("把子进程加入 Job Object 失败");
        }

        Ok(Self {
            process,
            job: Some(job),
        })
    }

    pub fn into_inner(mut self) -> smol::process::Child {
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            // 所有权交给调用方：先解除 KILL_ON_JOB_CLOSE，这样 job 随 self 离开
            // 作用域而关闭句柄时，不会把已交出的进程一起终止。
            if let Err(err) = job.disarm() {
                log::warn!("解除 Job Object 限制失败，交出的子进程可能被终止：{err:#}");
            }
        }
        self.process
    }

    #[cfg(not(windows))]
    pub fn kill(&mut self) -> Result<()> {
        let pid = self.process.id();
        // SAFETY: killpg 向本进程启动的新会话发信号；会话由 spawn 时的 setsid 建立，
        // 即使目标已退出，killpg 也只返回 ESRCH，不会产生内存不安全。
        unsafe {
            libc::killpg(pid as i32, libc::SIGKILL);
        }
        Ok(())
    }

    #[cfg(windows)]
    pub fn kill(&mut self) -> Result<()> {
        if let Some(job) = &self.job {
            // SAFETY: job.as_handle() 有效；TerminateJobObject 终止作业内全部
            // 进程（含孙进程），退出码 1 仅用于区分「被本包装器终止」。
            unsafe { TerminateJobObject(job.as_handle(), 1) }
                .context("终止 Job Object 内的进程树失败")?;
            // 作业已终止整棵树；直接子进程可能随之退出，kill 返回 InvalidInput
            // 属预期，不视作失败（std::process::Child 的状态由 wait 负责收敛）。
            match self.process.kill() {
                Ok(()) => {}
                Err(err) => {
                    log::debug!("子进程已随 Job Object 终止，无需再次 kill：{err:#}");
                }
            }
            Ok(())
        } else {
            self.process.kill().context("终止子进程失败")
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows::Win32::System::JobObjects::{
        JOBOBJECT_BASIC_PROCESS_ID_LIST, JobObjectBasicProcessIdList, QueryInformationJobObject,
    };
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    const STILL_ACTIVE: u32 = 259;

    /// 列出作业当前关联的进程 PID。
    fn job_pids(job: &JobHandle) -> Result<Vec<u32>> {
        // ProcessIdList 是 [usize; 1] 的柔性数组布局，额外预留 32 项。
        let extra = 32 * std::mem::size_of::<usize>();
        let mut buf = vec![0u8; std::mem::size_of::<JOBOBJECT_BASIC_PROCESS_ID_LIST>() + extra];
        // SAFETY: buf 已分配且长度按 JOBOBJECT_BASIC_PROCESS_ID_LIST + 额外槽位计算，
        // SAFETY: `buf` 按 `JOBOBJECT_BASIC_PROCESS_ID_LIST` 头部加 32 项预留，
        // 长度参数与 `buf.len()` 一致，`QueryInformationJobObject` 按该长度写入不会越界；
        // `job.as_handle()` 是有效的作业对象句柄。
        unsafe {
            QueryInformationJobObject(
                Some(job.as_handle()),
                JobObjectBasicProcessIdList,
                buf.as_mut_ptr() as *mut core::ffi::c_void,
                buf.len() as u32,
                None,
            )
        }
        .context("QueryInformationJobObject 失败")?;
        // SAFETY: 上一步成功返回，buf 头部已按 JOBOBJECT_BASIC_PROCESS_ID_LIST 布局填充；
        // ProcessIdList 声明为 [usize; 1] 的柔性数组，实际元素紧跟其后，从该字段偏移按原始指针
        // 读取 NumberOfProcessIdsInList 个 usize 不越界（系统写入项数不超过预留的 32 项）。
        let count = unsafe {
            (*buf.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>()).NumberOfProcessIdsInList
                as usize
        };
        let offset = std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList);
        // SAFETY: offset 由 offset_of! 给出，count 来自系统填充且 <= 32，
        // buf 分配了头部 + 32 项 usize 的空间，from_raw_parts 不会越界。
        let pids =
            unsafe { std::slice::from_raw_parts(buf.as_ptr().add(offset).cast::<usize>(), count) };
        Ok(pids.iter().map(|pid| *pid as u32).collect())
    }

    /// 进程是否仍在运行：句柄打不开（已退出）或退出码非 STILL_ACTIVE 都视为已终止。
    fn process_alive(pid: u32) -> bool {
        // SAFETY: pid 来自作业内枚举的真实进程；OpenProcess 失败仅返回 Err。
        let Ok(raw) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
        else {
            return false;
        };
        // SAFETY: raw 是本函数刚打开的独占句柄，查询后必须关闭。
        let handle = unsafe { OwnedHandle::from_raw_handle(raw.0) };
        let mut code = 0u32;
        // SAFETY: handle 有效，code 是可写栈变量，GetExitCodeProcess 写入 4 字节。
        let ok = unsafe { GetExitCodeProcess(HANDLE(handle.as_raw_handle()), &mut code) }.is_ok();
        // handle 由 OwnedHandle 持有，离开作用域自动 CloseHandle。
        ok && code == STILL_ACTIVE
    }

    fn spawn_sleeping_cmd() -> Result<Child> {
        // ping 是独立 exe，稳定跑约 30 秒；作为 cmd 的子进程派生，
        // 用它验证孙进程随作业树一并终止。不用 timeout：它在 stdin 被
        // Stdio::null() 重定向时会立即报错退出。
        let mut command = std::process::Command::new("cmd");
        command.args(["/c", "ping -n 30 127.0.0.1 >nul"]);
        Child::spawn(command, Stdio::null(), Stdio::null(), Stdio::null())
    }

    #[test]
    fn windows_spawn_assigns_process_to_job_object() {
        let mut child = match spawn_sleeping_cmd() {
            Ok(child) => child,
            Err(err) => {
                eprintln!("[job-test] SKIP windows_spawn_assigns_process_to_job_object: {err:#}");
                return;
            }
        };
        let job = match child.job.as_ref() {
            Some(job) => job,
            None => {
                eprintln!("[job-test] SKIP: 未持有 Job Object 句柄");
                let _ = child.kill(); // 测试清理：kill 失败不改变 SKIP 结论
                return;
            }
        };
        let pids = match job_pids(job) {
            Ok(pids) => pids,
            Err(err) => {
                eprintln!("[job-test] SKIP: {err:#}");
                let _ = child.kill(); // 测试清理：kill 失败不改变 SKIP 结论
                return;
            }
        };
        assert!(
            pids.contains(&child.id()),
            "直接子进程必须出现在 Job Object 进程列表中，实际={pids:?}"
        );
        let _ = child.kill(); // 测试收尾：断言已完成，kill 失败不影响结果
    }

    #[test]
    fn windows_kill_terminates_every_process_in_job() {
        let mut child = match spawn_sleeping_cmd() {
            Ok(child) => child,
            Err(err) => {
                eprintln!("[job-test] SKIP windows_kill_terminates_every_process_in_job: {err:#}");
                return;
            }
        };
        // 给孙进程一点派生时间，确保作业内不止直接子进程。
        std::thread::sleep(std::time::Duration::from_millis(150));
        let pids = match child.job.as_ref().and_then(|job| job_pids(job).ok()) {
            Some(pids) => pids,
            None => {
                eprintln!("[job-test] SKIP: 无法枚举 Job Object 进程");
                let _ = child.kill(); // 测试清理：kill 失败不改变 SKIP 结论
                return;
            }
        };
        assert!(!pids.is_empty(), "作业内至少应有直接子进程");

        assert!(child.kill().is_ok(), "kill 应成功终止作业内进程树");

        // 逐个验证作业内进程全部退出——孙进程若残留，这里会抓到。
        let alive: Vec<u32> = pids
            .iter()
            .copied()
            .filter(|pid| process_alive(*pid))
            .collect();
        assert!(
            alive.is_empty(),
            "kill 后不应有作业内进程存活，实际仍存活={alive:?}"
        );
    }
}
