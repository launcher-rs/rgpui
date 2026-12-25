//! 平台注册表：新增平台 = 加一个模块 + 在 `registry()` 里加一行。
//!
//! CLI 的子命令树与 `doctor` 汇总都从这里生成，无需改动 `main.rs`。

mod android;
mod ios;
mod linux;
mod macos;
mod term;
mod web;
mod windows;

use crate::platform::Platform;

/// 所有已接入的平台。顺序即帮助文档里的显示顺序。
///
/// 新增平台步骤：
/// 1. 复制 `platforms/windows.rs`，实现 [`Platform`] trait（至少 name/about/doctor）；
/// 2. 在上面 `mod` 声明加一行，在下面 `vec![]` 加一行 `Box::new(新平台::XXX)`。
pub fn registry() -> Vec<Box<dyn Platform>> {
    vec![
        Box::new(android::Android),
        Box::new(ios::Ios),
        Box::new(windows::Windows),
        Box::new(linux::Linux),
        Box::new(macos::Macos),
        Box::new(term::Term),
        Box::new(web::Web),
    ]
}

/// TUI 控制台复用终端平台的 cargo 参数映射，确保自动选择 TUI feature 的规则一致。
pub(crate) fn tui_target_args(opts: &crate::platform::BuildOpts) -> Vec<String> {
    term::target_args(opts)
}

/// 当前 Cargo crate 是否声明 TUI 编译 feature。
pub(crate) fn tui_feature_available() -> bool {
    term::manifest_has_feature("tui")
}

/// 指定项目目录是否声明 TUI 编译 feature。
pub(crate) fn tui_feature_available_at(root: &std::path::Path) -> bool {
    term::manifest_has_feature_at(root, "tui")
}

/// 强制当前 crate 只构建 TUI 后端，并保留调用方选择的其它 features。
pub(crate) fn enable_tui_feature(opts: &mut crate::platform::BuildOpts) {
    opts.no_default_features = true;
    let mut features = opts
        .features
        .as_deref()
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|feature| !feature.is_empty())
        .map(str::to_string)
        .collect::<Vec<_>>();
    if !features.iter().any(|feature| feature == "tui") {
        features.push("tui".to_string());
    }
    opts.features = Some(features.join(","));
}
