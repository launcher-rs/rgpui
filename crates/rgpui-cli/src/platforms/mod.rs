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
