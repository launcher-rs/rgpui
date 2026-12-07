//! iOS 平台：环境检查（Xcode / rust target）已具备；构建/部署暂为预留。

use anyhow::Result;

use crate::platform::{Check, Platform, desktop};

pub struct Ios;

impl Platform for Ios {
    fn name(&self) -> &'static str {
        "ios"
    }

    fn about(&self) -> &'static str {
        "iOS 平台（环境检查已具备，构建/部署规划中）"
    }

    fn doctor(&self) -> Result<Vec<Check>> {
        Ok(vec![
            desktop::check_rust_target("aarch64-apple-ios", "rustup target add aarch64-apple-ios"),
            desktop::check_command("xcodebuild", &["-version"], "安装 Xcode"),
        ])
    }

    fn build(&self, _opts: &crate::platform::BuildOpts) -> Result<()> {
        anyhow::bail!("iOS 构建尚未接入 CLI，见 docs/mobile/cli-tool-plan.md §6")
    }

    fn run(&self, _opts: &crate::platform::BuildOpts) -> Result<()> {
        anyhow::bail!("iOS 运行尚未接入 CLI，见 docs/mobile/cli-tool-plan.md §6")
    }
}
