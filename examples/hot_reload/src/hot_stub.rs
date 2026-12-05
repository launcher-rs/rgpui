//! 热更新关闭时的空实现：release 构建或未启用 `hot-reload` feature 时使用。
//!
//! 这里刻意不引用 `libloading`、不启动线程、不做任何文件 IO，
//! 保证热更新在发布版本里没有任何运行时开销。

use std::sync::Arc;

use crate::ViewData;

pub(crate) struct HotModule;

impl HotModule {
    pub(crate) fn view_data(&self) -> Result<ViewData, String> {
        Ok(ViewData {
            title: "计数器 +1（静态）".to_owned(),
            hint: "当前为 release 构建或未启用 hot-reload feature，热更新已关闭".to_owned(),
            accent: 0x2F6FEB,
            step: 1,
            generation: 0,
        })
    }

    pub(crate) fn apply_action(&self, state: i32, action: u32) -> i32 {
        if action == 1 { state + 1 } else { state }
    }
}

pub(crate) fn initial_module() -> Option<Arc<HotModule>> {
    Some(Arc::new(HotModule))
}

pub(crate) fn initial_status() -> &'static str {
    #[cfg(feature = "hot-reload")]
    {
        // release 下 feature 被 profile 门禁忽略；仅提示对应的动态库文件名，
        // 不启动监听、不加载任何库。
        let _ignored_artifact = libloading::library_filename("hot_reload_view");
        let _ignored_abi = hot_reload_abi::HOT_ABI_VERSION;
        "热更新在 release 构建中已禁用（feature 被忽略）"
    }
    #[cfg(not(feature = "hot-reload"))]
    {
        "热更新未启用：缺少 hot-reload feature"
    }
}

pub(crate) fn verify_once() -> Result<(), String> {
    #[cfg(all(feature = "hot-reload", any(target_os = "ios", target_os = "android")))]
    {
        println!("[热更新] 移动端目标：原生模块通道关闭，仅使用纯数据通道");
        Ok(())
    }
    #[cfg(not(all(feature = "hot-reload", any(target_os = "ios", target_os = "android"))))]
    {
        Err("当前构建未启用热更新：需要调试构建并指定 --features hot-reload".to_owned())
    }
}
