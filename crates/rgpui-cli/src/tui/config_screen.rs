//! 配置屏：展示当前目录生效的配置项（与 `rgpui config show` 同源），
//! 并可在缺省时生成默认 `rgpui.toml`（对应 `rgpui config init`）。
//!
//! 配置加载是本地同步读文件，不涉及子进程，直接在界面线程完成；滚动与 doctor
//! 面板一样按「顶部行下标 + 视口行数」计算。

use std::path::{Path, PathBuf};

use crate::config::PROJECT_CONFIG_FILE;

/// 配置屏状态。
pub struct ConfigScreen {
    dir: PathBuf,
    rows: Vec<(String, String)>,
    /// 当前目录是否有 rgpui.toml（决定状态条文案）。
    has_project_config: bool,
    notice: Option<String>,
    /// 当前视口顶部对应的配置行下标。
    scroll_top: usize,
}

impl ConfigScreen {
    /// 读取当前目录的生效配置。
    pub fn load() -> Self {
        Self::load_in(Path::new("."))
    }

    /// 指定目录读取（测试用，避免依赖进程当前目录）。
    fn load_in(dir: &Path) -> Self {
        let mut screen = Self {
            dir: dir.to_path_buf(),
            rows: Vec::new(),
            has_project_config: false,
            notice: None,
            scroll_top: 0,
        };
        screen.reload();
        screen
    }

    /// 重新读取配置（`r` / 生成默认文件后）。
    pub fn reload(&mut self) {
        self.has_project_config = self.dir.join(PROJECT_CONFIG_FILE).is_file();
        match crate::config::load(&self.dir) {
            Ok((cfg, sources)) => {
                self.rows = cfg
                    .effective_rows(&self.dir, &sources)
                    .into_iter()
                    .map(|(key, value)| (key.to_string(), value))
                    .collect();
            }
            Err(error) => {
                self.rows = vec![("加载失败".to_string(), format!("{error:#}"))];
            }
        }
    }

    /// 生成默认 `rgpui.toml`（已存在则拒绝覆盖）并重新读取；返回是否写入成功。
    pub fn init(&mut self) -> bool {
        let path = self.dir.join(PROJECT_CONFIG_FILE);
        if path.exists() {
            self.notice = Some(format!("{PROJECT_CONFIG_FILE} 已存在，拒绝覆盖"));
            return false;
        }
        match std::fs::write(&path, crate::config::default_config_toml()) {
            Ok(()) => {
                self.notice = Some(format!("已生成 {PROJECT_CONFIG_FILE}"));
                self.reload();
                true
            }
            Err(error) => {
                self.notice = Some(format!("生成 {PROJECT_CONFIG_FILE} 失败：{error}"));
                false
            }
        }
    }

    /// 生效配置行（key / 生效值）。
    pub fn rows(&self) -> &[(String, String)] {
        &self.rows
    }

    /// 当前目录是否有 rgpui.toml。
    pub fn has_project_config(&self) -> bool {
        self.has_project_config
    }

    /// 最近一次操作的提示（生成结果 / 拒绝覆盖 / 失败原因）。
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// 当前视口顶部行下标（供渲染取切片）。
    pub fn scroll_top(&self) -> usize {
        self.scroll_top
    }

    /// 把顶部行夹在 `[0, 总行数 - 视口行数]`。
    pub fn scroll_to(&mut self, top: usize, view_rows: usize) {
        let max_top = self.rows.len().saturating_sub(view_rows.max(1));
        self.scroll_top = top.min(max_top);
    }

    /// 按行相对滚动（正数向下），并夹紧。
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

#[cfg(test)]
mod tests {
    use super::ConfigScreen;
    use std::path::PathBuf;

    /// 每个用例独享临时目录（带进程号与标签，避免并行测试互相踩）。
    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("rgpui-config-screen-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    /// 空目录读到默认配置；`init` 写入默认文件并拒绝覆盖，重新读取带上 project 来源。
    #[test]
    fn load_defaults_init_writes_file_and_refuses_overwrite() {
        let dir = temp_dir("init");
        let mut screen = ConfigScreen::load_in(&dir);
        assert!(!screen.has_project_config());
        assert!(screen.notice().is_none());
        assert!(screen.rows().iter().any(|(key, value)| {
            key == "project.version"
                && value == &crate::config::Config::default().version().to_string()
        }));
        assert!(
            screen
                .rows()
                .iter()
                .any(|(key, value)| key == "已加载" && value.is_empty()),
            "默认配置没有加载来源：{:?}",
            screen.rows()
        );

        assert!(screen.init(), "空目录应能写入默认 rgpui.toml");
        assert!(dir.join("rgpui.toml").is_file());
        assert!(screen.has_project_config());
        assert_eq!(screen.notice(), Some("已生成 rgpui.toml"));
        assert!(
            screen
                .rows()
                .iter()
                .any(|(key, value)| key == "已加载" && value.contains("project")),
            "生成后应体现 project 来源：{:?}",
            screen.rows()
        );
        assert!(
            screen
                .rows()
                .iter()
                .any(|(key, value)| key == "android.min_sdk" && value == "26"),
            "生成默认文件后应读到其显式值：{:?}",
            screen.rows()
        );

        assert!(!screen.init(), "已有 rgpui.toml 应拒绝覆盖");
        assert!(
            screen
                .notice()
                .is_some_and(|notice| notice.contains("拒绝覆盖"))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 滚动偏移夹在内容范围内：g 回顶部、G 到底（最后视口仍填满内容）。
    #[test]
    fn scrolling_clamps_to_content() {
        let dir = temp_dir("scroll");
        let mut screen = ConfigScreen::load_in(&dir);
        let total = screen.rows().len();
        assert!(total > 4, "配置行应多于视口行数：{total}");

        screen.scroll_by(5, 4);
        assert_eq!(screen.scroll_top(), 5);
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
        let _ = std::fs::remove_dir_all(&dir);
    }
}
