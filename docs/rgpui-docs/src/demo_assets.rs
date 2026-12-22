//! 交互文档的内置演示资源。
//!
//! ImageViewer / 图片组件需要真实可加载的图片；这里用 `include_bytes!`
//! 把几张 SVG 编进二进制，通过 AssetSource 暴露给 `img()` 的 Embedded 分支，
//! 桌面与 WASM 都不依赖外部网络。

use std::borrow::Cow;

use rgpui::{AssetSource, Result, SharedString};

/// 用 `images/demo-1.svg` 这类路径访问。
pub(crate) struct DemoAssetSource;

impl AssetSource for DemoAssetSource {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let data: Option<&'static [u8]> = match path {
            "images/demo-1.svg" => Some(include_bytes!("../assets/images/demo-1.svg")),
            "images/demo-2.svg" => Some(include_bytes!("../assets/images/demo-2.svg")),
            "images/demo-3.svg" => Some(include_bytes!("../assets/images/demo-3.svg")),
            "images/logo.svg" => Some(include_bytes!("../assets/images/logo.svg")),
            "images/logo-mark.svg" => Some(include_bytes!("../assets/images/logo-mark.svg")),
            _ => None,
        };
        Ok(data.map(Cow::Borrowed))
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(vec![
            "images/demo-1.svg".into(),
            "images/demo-2.svg".into(),
            "images/demo-3.svg".into(),
            "images/logo.svg".into(),
            "images/logo-mark.svg".into(),
        ])
    }
}

/// 在 App 启动时注册内置资源。
pub(crate) fn register(app: rgpui::Application) -> rgpui::Application {
    app.with_assets(DemoAssetSource)
}

#[allow(dead_code)]
fn _assert_asset_source(_: &dyn AssetSource) {}
