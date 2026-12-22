//! `doctor` 检查屏的状态与事件消费：后台线程逐平台跑环境检查，界面只展示结果。
//!
//! 检查项会起子进程探测（adb / rustup / xcodebuild 等，带超时），不能阻塞 UI
//! 主循环；因此放到独立线程里跑，每个平台跑完就发一个 [`DoctorEvent::Platform`]，
//! 主线程在定时 tick 里排空并刷新。`r` 重新检查 = 丢弃旧会话并新起一轮。

use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;

use crate::platform::Check;

/// 后台检查线程发给界面的事件。
#[derive(Clone, Debug)]
enum DoctorEvent {
    /// 某个平台的检查结果跑完了（`Err` 是该平台 `doctor()` 调用本身失败）。
    Platform {
        name: &'static str,
        checks: Result<Vec<Check>, String>,
    },
    /// 所有平台都跑完了。
    Done,
}

/// 一个平台区段：`None` 表示还在检查中。
struct Section {
    name: &'static str,
    checks: Option<Result<Vec<Check>, String>>,
}

/// 展平后的结果行类型（决定图标与着色）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RowKind {
    /// 平台标题行。
    Section,
    /// 进行中/等待结果。
    Pending,
    /// 检查通过。
    Ok,
    /// 检查未通过。
    Fail,
    /// 未通过项的修复建议。
    Detail,
}

/// 一条展平后的结果行（渲染与滚动都按行计算）。
pub(super) struct Row {
    pub(super) kind: RowKind,
    pub(super) text: String,
}

/// `doctor` 检查屏状态。
pub struct DoctorScreen {
    rx: Receiver<DoctorEvent>,
    sections: Vec<Section>,
    running: bool,
    /// 检查线程异常中断（没收到 `Done` 通道就断了）。
    aborted: bool,
    /// 当前视口顶部对应的结果行下标。
    scroll_top: usize,
    /// 只跑指定平台（Android 环境面板用）；None 为全平台 doctor。
    only_platform: Option<&'static str>,
    /// 快捷配置的结果提示（如已自动设置 ANDROID_HOME）。
    notice: Option<String>,
}

impl DoctorScreen {
    /// 起后台线程跑全部平台检查，立即返回可渲染的界面状态。
    pub fn start() -> Self {
        Self::start_for(None)
    }

    /// 只跑 Android 平台检查（SDK / NDK / Rust target / 设备与模拟器）。
    #[allow(dead_code)]
    pub fn start_android() -> Self {
        Self::start_for(Some("android"))
    }

    /// 构造检查屏：`only_platform` 为 Some 时只跑该平台，否则跑全部。
    fn start_for(only_platform: Option<&'static str>) -> Self {
        let (tx, rx) = mpsc::channel();
        let spawned = thread::Builder::new()
            .name("rgpui-doctor".into())
            .spawn(move || run_checks(tx, only_platform));
        let mut screen = Self {
            rx,
            sections: Vec::new(),
            running: true,
            aborted: false,
            scroll_top: 0,
            only_platform,
            notice: None,
        };
        if let Err(error) = spawned {
            // 线程都起不来时仍返回可渲染状态，把错误列在结果区而不是 panic。
            screen.running = false;
            screen.aborted = true;
            screen.sections.push(Section {
                name: "doctor",
                checks: Some(Err(format!("无法启动检查线程：{error}"))),
            });
        }
        screen
    }

    /// 排空事件通道；有变化返回 `true`（调用方据此 `cx.notify()`）。
    pub fn drain(&mut self) -> bool {
        let mut changed = false;
        loop {
            match self.rx.try_recv() {
                Ok(event) => {
                    self.apply(event);
                    changed = true;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // 正常路径会先收到 Done（把 running 置 false）；没有 Done 就断开
                    // 说明线程 panic 或被提前中止，标记出来避免界面永远显示「检查中」。
                    if self.running {
                        self.running = false;
                        self.aborted = true;
                        changed = true;
                    }
                    break;
                }
            }
        }
        changed
    }

    /// 消费一条后台事件。
    fn apply(&mut self, event: DoctorEvent) {
        match event {
            DoctorEvent::Platform { name, checks } => {
                self.sections.push(Section {
                    name,
                    checks: Some(checks),
                });
            }
            DoctorEvent::Done => self.running = false,
        }
    }

    /// 是否仍在检查中。
    pub fn running(&self) -> bool {
        self.running
    }

    /// 是否为 Android 专项面板（决定 `r` 重跑范围与 `c` 快捷配置是否可用）。
    pub fn is_android(&self) -> bool {
        self.only_platform == Some("android")
    }

    /// 检查范围标题（渲染用）：Android 面板显示「Android 环境检查」，其余为全平台。
    pub fn title(&self) -> &'static str {
        if self.is_android() {
            "Android 环境（SDK / NDK / 设备）"
        } else {
            "全平台环境检查"
        }
    }

    /// 快捷配置的结果提示。
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// 快捷配置 Android SDK：在常见位置探测 SDK，设置到当前进程环境（子进程继承）。
    /// 只补「未设置」的情况；已设置但无效时保留原值并提示手动检查，不擅自覆盖。
    pub fn quick_config_android(&mut self) {
        let existing = std::env::var("ANDROID_HOME")
            .or_else(|_| std::env::var("ANDROID_SDK_ROOT"))
            .ok();
        if existing.is_some() {
            self.notice = Some("ANDROID_HOME 已设置；若路径无效请手动修正后按 r 重检".into());
            return;
        }
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(std::path::PathBuf::from);
        match home.and_then(|h| guess_sdk_path(&h)) {
            Some(path) => {
                // SAFETY: 单线程 UI 主线程调用；设置环境变量只影响本进程及后续子进程。
                unsafe { std::env::set_var("ANDROID_HOME", &path) };
                self.notice = Some(format!(
                    "已自动设置 ANDROID_HOME={}（按 r 重检；当前终端新开的进程需重启控制台才继承）",
                    path.display()
                ));
            }
            None => {
                self.notice =
                    Some("未找到常见 SDK 路径：请安装 Android SDK 或手动设置 ANDROID_HOME".into());
            }
        }
    }

    /// 检查线程是否异常中断（结果可能不完整）。
    pub fn aborted(&self) -> bool {
        self.aborted
    }

    /// 统计 `(总检查项, 未通过项)`；平台调用失败按一项未通过计。
    pub fn summary(&self) -> (usize, usize) {
        let mut total = 0;
        let mut failed = 0;
        for section in &self.sections {
            match &section.checks {
                Some(Ok(checks)) => {
                    for check in checks {
                        total += 1;
                        if !check.ok {
                            failed += 1;
                        }
                    }
                }
                Some(Err(_)) => {
                    total += 1;
                    failed += 1;
                }
                None => {}
            }
        }
        (total, failed)
    }

    /// 把当前状态展平成结果行（含未通过项的修复建议行）。
    pub fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        if self.sections.is_empty() {
            rows.push(Row {
                kind: RowKind::Pending,
                text: "正在检查各平台环境……".into(),
            });
        }
        for section in &self.sections {
            rows.push(Row {
                kind: RowKind::Section,
                text: format!("━━ {} ━━", section.name),
            });
            match &section.checks {
                None => rows.push(Row {
                    kind: RowKind::Pending,
                    text: "  检查中……".into(),
                }),
                Some(Err(error)) => rows.push(Row {
                    kind: RowKind::Fail,
                    text: format!("  检查调用失败：{error}"),
                }),
                Some(Ok(checks)) => {
                    for check in checks {
                        if check.ok {
                            rows.push(Row {
                                kind: RowKind::Ok,
                                text: format!("  ✓ {}  {}", check.name, check.detail),
                            });
                        } else {
                            rows.push(Row {
                                kind: RowKind::Fail,
                                text: format!("  ✗ {}  {}", check.name, check.detail),
                            });
                            if let Some(fix) = &check.fix {
                                rows.push(Row {
                                    kind: RowKind::Detail,
                                    text: format!("      → 修复：{fix}"),
                                });
                            }
                        }
                    }
                }
            }
        }
        if self.aborted {
            rows.push(Row {
                kind: RowKind::Fail,
                text: "检查线程中断（结果可能不完整）".into(),
            });
        }
        rows
    }

    /// 结果行总数。
    pub fn line_count(&self) -> usize {
        self.rows().len()
    }

    /// 当前视口顶部行下标（供渲染取切片）。
    pub fn scroll_top(&self) -> usize {
        self.scroll_top
    }

    /// 把顶部行夹在 `[0, 总行数 - 视口行数]`。
    pub fn scroll_to(&mut self, top: usize, view_rows: usize) {
        let max_top = self.line_count().saturating_sub(view_rows.max(1));
        self.scroll_top = top.min(max_top);
    }

    /// 按行相对滚动（正数向下/向后），并夹紧。
    pub fn scroll_by(&mut self, delta: isize, view_rows: usize) {
        let next = self.scroll_top as isize + delta;
        self.scroll_to(next.max(0) as usize, view_rows);
    }

    /// 回到首行。
    pub fn scroll_to_top(&mut self) {
        self.scroll_top = 0;
    }

    /// 滚到底（最后视口仍填满内容）。
    pub fn scroll_to_bottom(&mut self, view_rows: usize) {
        self.scroll_to(usize::MAX, view_rows);
    }
}

/// 按用户主目录探测常见 Android SDK 安装位置（第一位是 Windows 默认位置）。
/// 只认含 platform-tools/adb 的目录，避免把空文件夹当有效 SDK。
fn guess_sdk_path(home: &std::path::Path) -> Option<std::path::PathBuf> {
    let candidates = [
        home.join("AppData/Local/Android/Sdk"),
        home.join("Android/Sdk"),
        home.join("Android/sdk"),
        std::path::PathBuf::from("/opt/android-sdk"),
        std::path::PathBuf::from("/usr/local/android-sdk"),
    ];
    candidates.into_iter().find(|dir| {
        let adb = dir
            .join("platform-tools")
            .join(if cfg!(windows) { "adb.exe" } else { "adb" });
        adb.is_file()
    })
}

/// 后台线程：按注册表顺序跑各平台 doctor，边跑边把结果发给界面。
/// `only_platform` 为 Some 时只跑该平台（Android 环境面板）。
fn run_checks(tx: Sender<DoctorEvent>, only_platform: Option<&'static str>) {
    for platform in crate::platforms::registry() {
        if let Some(name) = only_platform
            && platform.name() != name
        {
            continue;
        }
        let name = platform.name();
        let checks = platform.doctor().map_err(|error| format!("{error:#}"));
        if tx.send(DoctorEvent::Platform { name, checks }).is_err() {
            // 界面已离开（`q` / 重跑换掉了接收端），提前收工不跑剩下的平台。
            return;
        }
    }
    let _ = tx.send(DoctorEvent::Done);
}

#[cfg(test)]
mod tests {
    use super::{DoctorEvent, DoctorScreen, RowKind, guess_sdk_path};
    use crate::platform::Check;
    use std::sync::mpsc;

    /// 用一条本地通道造可手动投喂事件的界面状态（不起后台线程）。
    fn dummy() -> (DoctorScreen, mpsc::Sender<DoctorEvent>) {
        let (tx, rx) = mpsc::channel();
        (
            DoctorScreen {
                rx,
                sections: Vec::new(),
                running: true,
                aborted: false,
                scroll_top: 0,
                only_platform: None,
                notice: None,
            },
            tx,
        )
    }

    fn ok(name: &str, detail: &str) -> Check {
        Check::ok(name, detail)
    }

    fn fail(name: &str, detail: &str, fix: &str) -> Check {
        Check::fail(name, detail, fix)
    }

    /// 平台结果到达后展平为区段 + 检查行；未通过项额外带一行修复建议。
    #[test]
    fn platform_events_become_rows_with_fix_lines() {
        let (mut screen, tx) = dummy();
        assert!(screen.running());
        assert_eq!(screen.rows().len(), 1);
        assert_eq!(screen.rows()[0].kind, RowKind::Pending);

        tx.send(DoctorEvent::Platform {
            name: "android",
            checks: Ok(vec![
                ok("JDK", "openjdk 21"),
                fail("cargo-ndk", "未安装", "cargo install cargo-ndk"),
            ]),
        })
        .expect("投递事件");
        assert!(screen.drain(), "有新事件应报告变化");

        let rows = screen.rows();
        assert_eq!(rows[0].kind, RowKind::Section);
        assert!(rows[0].text.contains("android"));
        assert_eq!(rows[1].kind, RowKind::Ok);
        assert!(rows[1].text.contains("JDK"));
        assert_eq!(rows[2].kind, RowKind::Fail);
        assert!(rows[2].text.contains("cargo-ndk"));
        assert_eq!(rows[3].kind, RowKind::Detail);
        assert!(rows[3].text.contains("cargo install cargo-ndk"));
        assert_eq!(screen.summary(), (2, 1));

        tx.send(DoctorEvent::Done).expect("投递结束事件");
        assert!(screen.drain());
        assert!(!screen.running());
        assert!(!screen.aborted);
    }

    /// 平台 `doctor()` 本身报错要显示成失败项，不能静默丢掉。
    #[test]
    fn platform_error_is_shown_as_failure() {
        let (mut screen, tx) = dummy();
        tx.send(DoctorEvent::Platform {
            name: "ios",
            checks: Err("xcodebuild 超时".into()),
        })
        .expect("投递事件");
        screen.drain();
        let rows = screen.rows();
        assert!(
            rows.iter()
                .any(|r| r.kind == RowKind::Fail && r.text.contains("xcodebuild 超时"))
        );
        assert_eq!(screen.summary(), (1, 1));
    }

    /// 通道没收到 Done 就断开（线程 panic）时不能永远停在「检查中」。
    #[test]
    fn disconnected_channel_marks_aborted() {
        let (mut screen, tx) = dummy();
        drop(tx);
        assert!(screen.drain());
        assert!(!screen.running());
        assert!(screen.aborted);
        assert!(
            screen
                .rows()
                .iter()
                .any(|r| r.kind == RowKind::Fail && r.text.contains("中断"))
        );
    }

    /// 滚动夹在内容范围内：g 回顶部、G 到底（最后视口仍填满内容）。
    #[test]
    fn scrolling_clamps_to_content() {
        let (mut screen, tx) = dummy();
        for index in 0..5 {
            tx.send(DoctorEvent::Platform {
                name: "p",
                checks: Ok(vec![ok(&format!("item {index}"), "ok")]),
            })
            .expect("投递事件");
        }
        tx.send(DoctorEvent::Done).expect("投递结束事件");
        screen.drain();
        let total = screen.line_count();
        assert!(total >= 10, "应有区段 + 检查行：{total}");

        screen.scroll_by(3, 4);
        assert_eq!(screen.scroll_top(), 3);
        screen.scroll_to_bottom(4);
        assert_eq!(screen.scroll_top(), total - 4);
        screen.scroll_by(99, 4);
        assert_eq!(screen.scroll_top(), total - 4);
        screen.scroll_to_top();
        assert_eq!(screen.scroll_top(), 0);
        screen.scroll_by(-5, 4);
        assert_eq!(screen.scroll_top(), 0);
        // 视口比内容还高时顶部只能是 0。
        screen.scroll_to_bottom(9999);
        assert_eq!(screen.scroll_top(), 0);
    }

    /// SDK 探测：只认含 platform-tools/adb 的目录，空文件夹不算有效 SDK。
    #[test]
    fn sdk_guess_requires_adb_binary() {
        let base = std::env::temp_dir().join(format!("rgpui-sdk-guess-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let home = base.join("home");
        let sdk = home.join("AppData/Local/Android/Sdk");
        std::fs::create_dir_all(sdk.join("platform-tools")).unwrap();
        assert_eq!(guess_sdk_path(&home), None, "只有空目录不应算 SDK");
        let adb = sdk
            .join("platform-tools")
            .join(if cfg!(windows) { "adb.exe" } else { "adb" });
        std::fs::write(&adb, "stub").unwrap();
        assert_eq!(guess_sdk_path(&home), Some(sdk), "含 adb 的目录应被识别");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Android 检查屏标题与 notice 状态（快捷配置反馈）。
    #[test]
    fn android_doctor_title_and_notice() {
        let (mut screen, _) = dummy();
        assert_eq!(screen.title(), "全平台环境检查");
        screen.only_platform = Some("android");
        assert_eq!(screen.title(), "Android 环境（SDK / NDK / 设备）");
        screen.notice = Some("已自动设置 ANDROID_HOME".into());
        assert_eq!(screen.notice(), Some("已自动设置 ANDROID_HOME"));
    }
}
