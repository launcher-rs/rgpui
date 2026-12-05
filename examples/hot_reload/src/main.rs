#![cfg_attr(target_family = "wasm", no_main)]

//! rgpui 热更新原型：宿主长寿，视图描述以数据形式热替换。
//!
//! 开发模式（默认不启用，避免 release 付出任何代价）：
//!
//! ```text
//! cargo run -p hot_reload --features hot-reload
//! ```
//!
//! 启动后编辑 `examples/hot_reload_view/src/lib.rs`（例如把 `generation`
//! 改成 3、`step` 改成 2、标题换个说法）并保存。窗口会自动重新编译那个
//! 只依赖 ABI crate 的小动态库、校验版本与 schema、原子换入新模块，
//! 而宿主里的计数器、窗口和 GPU 资源全部保留。
//!
//! 无界面自检（不打开窗口）：
//!
//! ```text
//! cargo run -p hot_reload --features hot-reload -- --verify
//! ```
//!
//! 不加 `hot-reload` feature，或用 `--release` 构建时，热更新代码完全
//! 不参与编译/运行：界面退化为静态演示，点击仍按固定步长 +1。
//! 设计要点见 `docs/hot-reload-prototype.md`。

#[cfg(all(feature = "hot-reload", debug_assertions))]
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use rgpui::{
    App, Bounds, Button, ButtonVariants, Context, Entity, Render, SharedString, Window,
    WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
};
use rgpui_platform::application;

// 原生动态库通道只在桌面调试构建中启用。移动端不允许从数据目录加载任意
// 原生代码，因此 iOS / Android 只走下面的纯数据通道。
#[cfg(all(
    feature = "hot-reload",
    debug_assertions,
    not(any(target_os = "ios", target_os = "android"))
))]
mod hot;
#[cfg(not(all(
    feature = "hot-reload",
    debug_assertions,
    not(any(target_os = "ios", target_os = "android"))
)))]
#[path = "hot_stub.rs"]
mod hot;

#[cfg(all(feature = "hot-reload", debug_assertions))]
mod data;

/// 后台线程送到 UI 线程的结果。
pub(crate) enum ReloadEvent {
    /// 桌面：加载了新版原生热模块。
    #[cfg(all(
        feature = "hot-reload",
        debug_assertions,
        not(any(target_os = "ios", target_os = "android"))
    ))]
    Module(Arc<hot::HotModule>),
    /// 移动端：收到一份纯数据帧，不需要加载原生代码。
    #[cfg(all(feature = "hot-reload", debug_assertions))]
    Frame(ViewData),
    /// 构建或校验失败，界面保留上一版。
    #[cfg(all(feature = "hot-reload", debug_assertions))]
    Failed(String),
}

/// 去抖后的界面数据。宿主只按这份数据构建元素树。
#[derive(Clone, Debug)]
pub(crate) struct ViewData {
    pub(crate) title: String,
    pub(crate) hint: String,
    pub(crate) accent: u32,
    pub(crate) step: i32,
    pub(crate) generation: u32,
}

pub(crate) fn fallback_view() -> ViewData {
    ViewData {
        title: "热模块尚未加载".to_owned(),
        hint: "保存 examples/hot_reload_view/src/lib.rs 触发首次编译".to_owned(),
        accent: 0x8C8C8C,
        step: 1,
        generation: 0,
    }
}

#[cfg(all(feature = "hot-reload", debug_assertions))]
pub(crate) fn decode_frame(frame: &hot_reload_abi::HotFrame) -> Result<ViewData, String> {
    use hot_reload_abi::{HOT_ABI_VERSION, HOT_SCHEMA, HOT_TEXT_CAP};

    if frame.abi != HOT_ABI_VERSION {
        return Err(format!("帧 ABI 不匹配：{}", frame.abi));
    }
    if frame.schema != HOT_SCHEMA {
        return Err(format!("帧 schema 不匹配：{}", frame.schema));
    }
    if frame.flags != 0 {
        return Err(format!("帧 flags 非零：{}", frame.flags));
    }
    let title_len = frame.title_len as usize;
    let hint_len = frame.hint_len as usize;
    if title_len > HOT_TEXT_CAP || hint_len > HOT_TEXT_CAP {
        return Err(format!(
            "帧文本长度越界：title={title_len}, hint={hint_len}，上限 {HOT_TEXT_CAP}"
        ));
    }
    let title = std::str::from_utf8(&frame.title[..title_len])
        .map_err(|error| format!("title 不是 UTF-8：{error}"))?;
    let hint = std::str::from_utf8(&frame.hint[..hint_len])
        .map_err(|error| format!("hint 不是 UTF-8：{error}"))?;
    if title.is_empty() {
        return Err("帧 title 为空".to_owned());
    }
    Ok(ViewData {
        title: title.to_owned(),
        hint: hint.to_owned(),
        accent: frame.accent,
        step: frame.step,
        generation: frame.generation,
    })
}

/// 由示例目录反推 workspace 根目录，供后台编译子进程使用。
#[cfg(all(feature = "hot-reload", debug_assertions))]
pub(crate) fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")))
}

/// 纯数据热更新文件的位置。桌面放在仓库里便于观察；移动端使用应用沙箱
/// 工作目录，由开发机通过 adb / 局域网调试服务把文件推到这里。
#[cfg(all(feature = "hot-reload", debug_assertions))]
pub(crate) fn hot_data_path() -> PathBuf {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        std::env::current_dir()
            .map(|dir| dir.join("hot_frame.txt"))
            .unwrap_or_else(|_| PathBuf::from("hot_frame.txt"))
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        workspace_root().join("examples/hot_reload/assets/hot_frame.txt")
    }
}

struct HotReloadExample {
    self_handle: Entity<Self>,
    counter: i32,
    module: Option<Arc<hot::HotModule>>,
    /// 纯数据通道的最新帧；存在时优先于原生模块的描述。
    frame_override: Option<ViewData>,
    status: SharedString,
    #[cfg(all(feature = "hot-reload", debug_assertions))]
    rx: Receiver<ReloadEvent>,
}

impl HotReloadExample {
    fn new(cx: &mut Context<Self>, rx: Receiver<ReloadEvent>) -> Self {
        // 未启用热更新时没有监听线程，接收端直接丢弃。
        #[cfg(not(all(feature = "hot-reload", debug_assertions)))]
        let _ = rx;
        Self {
            self_handle: cx.entity(),
            counter: 0,
            module: hot::initial_module(),
            frame_override: None,
            status: hot::initial_status().into(),
            #[cfg(all(feature = "hot-reload", debug_assertions))]
            rx,
        }
    }

    #[cfg(all(feature = "hot-reload", debug_assertions))]
    fn drain_reloads(&mut self) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                #[cfg(all(
                    feature = "hot-reload",
                    debug_assertions,
                    not(any(target_os = "ios", target_os = "android"))
                ))]
                ReloadEvent::Module(module) => {
                    self.module = Some(module);
                    self.frame_override = None;
                    self.status = "热更新已生效，窗口与状态未重建".into();
                }
                #[cfg(all(feature = "hot-reload", debug_assertions))]
                ReloadEvent::Frame(view) => {
                    self.frame_override = Some(view);
                    self.status = "数据热更新已生效（移动端适用），状态未重建".into();
                }
                #[cfg(all(feature = "hot-reload", debug_assertions))]
                ReloadEvent::Failed(error) => {
                    self.status = format!("热更新失败，保留上一版：{error}").into();
                }
            }
        }
    }
}

impl Render for HotReloadExample {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl rgpui::IntoElement {
        #[cfg(all(feature = "hot-reload", debug_assertions))]
        self.drain_reloads();

        let view = if let Some(view) = self.frame_override.clone() {
            view
        } else {
            match self.module.as_ref() {
                Some(module) => module.view_data().unwrap_or_else(|error| {
                    self.status = format!("热模块校验失败，保留界面：{error}").into();
                    fallback_view()
                }),
                None => fallback_view(),
            }
        };

        let handle = self.self_handle.clone();
        let module = self.module.clone();
        let counter = self.counter;
        let data_step = self.frame_override.as_ref().map(|view| view.step);
        let status = self.status.clone();
        let ViewData {
            title,
            hint,
            accent,
            step: declared_step,
            generation,
        } = view;

        div()
            .flex()
            .flex_col()
            .size_full()
            .gap_3()
            .p(px(28.))
            .bg(rgb(0xF5F6F8))
            .text_color(rgb(0x222222))
            .child(
                div()
                    .text_xl()
                    .font_semibold()
                    .child(SharedString::from("rgpui 热更新原型")),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0x666666))
                    .child(SharedString::from(format!(
                        "热模块代号 v{generation} · 声明步长 {declared_step} · 进程 {}",
                        std::process::id()
                    ))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(SharedString::from(format!("当前计数：{counter}")))
                    .child(
                        Button::new("hot-increment")
                            .label(title)
                            .primary()
                            .bg(rgb(accent))
                            .on_click(move |_, _, app| {
                                // 点击行为来自热模块：改 `reduce` 后无需重启。
                                // 动作编号 1 表示「增加」。
                                let next = match data_step {
                                    // 数据通道：移动端没有原生函数可调用，直接按声明步长计算。
                                    Some(step) => counter + step,
                                    None => module.as_ref().map_or(counter + 1, |module| {
                                        module.apply_action(counter, 1)
                                    }),
                                };
                                handle.update(app, |this, cx| {
                                    this.counter = next;
                                    cx.notify();
                                });
                            }),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0x555555))
                    .child(SharedString::from(hint)),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0x2F6FEB))
                    .child(status),
            )
            .child(
                div()
                    .mt_auto()
                    .text_xs()
                    .text_color(rgb(0x999999))
                    .child(SharedString::from(
                        "桌面：编辑 hot_reload_view/src/lib.rs；移动端：推送 hot_frame.txt；失败时保留上一版。",
                    )),
            )
    }
}

#[cfg(all(test, feature = "hot-reload", debug_assertions))]
mod tests {
    use hot_reload_abi::{HOT_ABI_VERSION, HOT_SCHEMA, HOT_TEXT_CAP, HotFrame};

    use super::decode_frame;

    fn valid_frame() -> HotFrame {
        let mut frame = HotFrame::EMPTY;
        frame.abi = HOT_ABI_VERSION;
        frame.schema = HOT_SCHEMA;
        frame.title_len = 5;
        frame.title[..5].copy_from_slice(b"hello");
        frame
    }

    #[test]
    fn accepts_valid_frame() {
        let view = decode_frame(&valid_frame()).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(view.title, "hello");
    }

    #[test]
    fn rejects_wrong_abi_or_schema() {
        let mut frame = valid_frame();
        frame.abi += 1;
        assert!(decode_frame(&frame).is_err());
        let mut frame = valid_frame();
        frame.schema += 1;
        assert!(decode_frame(&frame).is_err());
    }

    #[test]
    fn rejects_nonzero_flags() {
        let mut frame = valid_frame();
        frame.flags = 1;
        assert!(decode_frame(&frame).is_err());
    }

    #[test]
    fn rejects_oversized_text() {
        let mut frame = valid_frame();
        frame.title_len = HOT_TEXT_CAP as u32 + 1;
        assert!(decode_frame(&frame).is_err());
    }

    #[test]
    fn rejects_invalid_utf8() {
        let mut frame = valid_frame();
        frame.title_len = 2;
        frame.title[..2].copy_from_slice(&[0xFF, 0xFE]);
        assert!(decode_frame(&frame).is_err());
    }
}

fn main() {
    if std::env::args_os().any(|argument| argument == "--verify") {
        #[cfg(all(feature = "hot-reload", debug_assertions))]
        if let Err(error) = data::parse(include_str!("../assets/hot_frame.txt")) {
            eprintln!("[热更新] 数据帧自检失败：{error}");
            std::process::exit(1);
        }
        if let Err(error) = hot::verify_once() {
            eprintln!("[热更新] 自检失败：{error}");
            std::process::exit(1);
        }
        return;
    }

    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(720.), px(360.)), cx);
        let (tx, rx) = channel();
        #[cfg(all(feature = "hot-reload", debug_assertions))]
        {
            // 纯数据通道：桌面与移动端都可用，移动端是唯一通道。
            // 每个 cfg 分支的最后一份发送端直接移交，避免多余的克隆。
            #[cfg(any(target_os = "ios", target_os = "android"))]
            data::spawn_watcher(hot_data_path(), tx);
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            {
                data::spawn_watcher(hot_data_path(), tx.clone());
                let source = workspace_root().join("examples/hot_reload_view/src/lib.rs");
                hot::spawn_watcher(source, tx);
            }
        }
        #[cfg(not(all(feature = "hot-reload", debug_assertions)))]
        drop(tx);

        let _ = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_window, cx| cx.new(|cx| HotReloadExample::new(cx, rx)),
        );
        cx.activate(true);
    });
}
