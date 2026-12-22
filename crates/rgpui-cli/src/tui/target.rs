//! 目标选择屏：列出 workspace 里当前平台可用的应用 crate，
//! 选中后把控制台工作目录切到该 crate，让后续所有动作作用于它。
//!
//! 工作目录切换由控制台（`console.rs`）执行——本模块只负责筛选、选择与展示，
//! 保持纯 UI 状态可单测。

use std::path::PathBuf;

use super::console::HomePlatform;
use super::workspace::DevTarget;

/// 当前 workspace 根目录（切回「未选目标」状态时用）。
pub(super) struct TargetScreen {
    /// 启动目录（workspace 根），列表第一项「工作区根目录」指向它。
    root: PathBuf,
    /// 当前平台下可选目标（工作区根 + 过滤后的 crate）。
    entries: Vec<Entry>,
    /// 当前选中下标。
    selected: usize,
    /// 本地提示（如切换失败）。
    notice: Option<String>,
}

/// 列表项：工作区根（哨兵）或某个 crate 目标。
#[derive(Clone, Debug)]
enum Entry {
    /// 工作区根目录：选中后切回启动目录，动作作用于 workspace 本身。
    WorkspaceRoot,
    /// 具体 crate 目标。
    Crate(DevTarget),
}

impl Entry {
    /// 展示标题。
    fn label(&self) -> &str {
        match self {
            Entry::WorkspaceRoot => "工作区根目录",
            Entry::Crate(target) => &target.package,
        }
    }

    /// 展示副标题。
    fn detail(&self) -> String {
        match self {
            Entry::WorkspaceRoot => "整个 workspace（未选具体 crate）".to_string(),
            Entry::Crate(target) => {
                format!("{} · {}", target.run_label(), target.capability_text())
            }
        }
    }

    /// 目标目录：工作区根返回 None（由控制台用保存的 root），crate 返回其目录。
    fn dir(&self) -> Option<&std::path::Path> {
        match self {
            Entry::WorkspaceRoot => None,
            Entry::Crate(target) => Some(&target.dir),
        }
    }
}

impl TargetScreen {
    /// 构造目标屏：`targets` 是全部已发现目标，按 `platform` 过滤后列在工作区根之后。
    pub(super) fn new(root: PathBuf, targets: &[DevTarget], platform: HomePlatform) -> Self {
        let mut entries = vec![Entry::WorkspaceRoot];
        entries.extend(
            targets
                .iter()
                .filter(|target| target.supports(platform))
                .cloned()
                .map(Entry::Crate),
        );
        Self {
            root,
            entries,
            selected: 0,
            notice: None,
        }
    }

    /// 供测试注入条目（绕过 cargo metadata），只测选择 / 切换逻辑。
    #[cfg(test)]
    fn with_entries(root: PathBuf, entries: Vec<Entry>) -> Self {
        Self {
            root,
            entries,
            selected: 0,
            notice: None,
        }
    }

    /// 列表项数量。
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    /// 当前选中下标。
    pub(super) fn selected(&self) -> usize {
        self.selected
    }

    /// 本地提示。
    pub(super) fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// 工作区根目录（首页卡片展示用）。
    pub(super) fn root(&self) -> &std::path::Path {
        &self.root
    }

    /// 第 `index` 项的标题 / 副标题（渲染列表用）。
    pub(super) fn entry_text(&self, index: usize) -> Option<(&str, String)> {
        self.entries
            .get(index)
            .map(|entry| (entry.label(), entry.detail()))
    }

    /// 当前选中项是否是「工作区根目录」。
    pub(super) fn selecting_root(&self) -> bool {
        matches!(self.entries.get(self.selected), Some(Entry::WorkspaceRoot))
    }

    /// 向下 / 向上移动选中项（循环）。
    pub(super) fn select_next(&mut self) {
        self.selected = (self.selected + 1) % self.entries.len();
        self.notice = None;
    }

    pub(super) fn select_prev(&mut self) {
        self.selected = (self.selected + self.entries.len() - 1) % self.entries.len();
        self.notice = None;
    }

    /// 选中指定下标（鼠标点击用）。
    pub(super) fn select(&mut self, index: usize) {
        if index < self.entries.len() {
            self.selected = index;
            self.notice = None;
        }
    }

    /// 当前选中项要切换到的目录：`None` 表示工作区根。
    pub(super) fn chosen_dir(&self) -> Option<&std::path::Path> {
        self.entries.get(self.selected).and_then(Entry::dir)
    }

    /// 写入本地提示。
    pub(super) fn set_notice(&mut self, text: impl Into<String>) {
        self.notice = Some(text.into());
    }
}

#[cfg(test)]
mod tests {
    use super::{Entry, TargetScreen};
    use crate::tui::workspace::DevTarget;

    fn crate_target(name: &str) -> DevTarget {
        DevTarget {
            package: name.to_string(),
            bin: Some(name.to_string()),
            dir: format!("C:/w/{name}").into(),
            android: false,
            bin_target: true,
            web: false,
        }
    }

    /// 第一项恒为工作区根；选中根时 chosen_dir 为 None，选中 crate 时返回其目录。
    #[test]
    fn entries_start_with_workspace_root() {
        let mut screen = TargetScreen::with_entries(
            "C:/w".into(),
            vec![Entry::WorkspaceRoot, Entry::Crate(crate_target("app"))],
        );
        assert_eq!(screen.len(), 2);
        assert!(screen.selecting_root());
        assert_eq!(screen.chosen_dir(), None);
        screen.select_next();
        assert!(!screen.selecting_root());
        assert_eq!(screen.chosen_dir(), Some(std::path::Path::new("C:/w/app")));
        assert_eq!(screen.entry_text(1).map(|(label, _)| label), Some("app"));
    }

    /// 上下选择循环回绕并清掉提示。
    #[test]
    fn selection_wraps_and_clears_notice() {
        let mut screen = TargetScreen::with_entries(
            "C:/w".into(),
            vec![Entry::WorkspaceRoot, Entry::Crate(crate_target("a"))],
        );
        screen.set_notice("旧提示");
        screen.select_prev();
        assert_eq!(screen.selected(), 1, "从根往上应回绕到末尾");
        assert!(screen.notice().is_none(), "切换应清提示");
        screen.select_next();
        assert_eq!(screen.selected(), 0);
    }
}
