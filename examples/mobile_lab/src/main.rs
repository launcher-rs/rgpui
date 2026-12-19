//! 桌面端预览入口：复用移动端共享 UI。

fn main() {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        rgpui_platform::application().run(|cx: &mut rgpui::App| {
            mobile_lab::open_main_window(cx);
        });
    }
}
