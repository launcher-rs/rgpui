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
//! 不加 `hot-reload` feature，或用 `--release` 构建时，热更新代码完全
//! 不参与编译/运行：界面退化为静态演示，点击仍按固定步长 +1。
//! 设计要点见 `docs/hot-reload-prototype.md`。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use rgpui::{
    App, Bounds, Button, ButtonVariants, Context, Entity, Render, SharedString, Window,
    WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
};
use rgpui_platform::application;

#[cfg(all(feature = "hot-reload", debug_assertions))]
mod hot;
#[cfg(not(all(feature = "hot-reload", debug_assertions)))]
#[path = "hot_stub.rs"]
mod hot;

use hot::spawn_watcher;

/// 后台线程送到 UI 线程的结果；成功时携带整个模块的 `Arc`。
pub(crate) type ReloadEvent = Result<Arc<hot::HotModule>, String>;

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
pub(crate) fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")))
}

struct HotReloadExample {
    self_handle: Entity<Self>,
    counter: i32,
    module: Option<Arc<hot::HotModule>>,
    status: SharedString,
    rx: Receiver<ReloadEvent>,
}

impl HotReloadExample {
    fn new(cx: &mut Context<Self>, rx: Receiver<ReloadEvent>) -> Self {
        Self {
            self_handle: cx.entity(),
            counter: 0,
            module: hot::initial_module(),
            status: hot::initial_status().into(),
            rx,
        }
    }

    fn drain_reloads(&mut self) {
        let mut events = Vec::new();
        while let Ok(event) = self.rx.try_recv() {
            events.push(event);
        }
        for event in events {
            match event {
                Ok(module) => {
                    self.module = Some(module);
                    self.status = "热更新已生效，窗口与状态未重建".into();
                }
                Err(error) => {
                    self.status = format!("编译失败，保留上一版：{error}").into();
                }
            }
        }
    }
}

impl Render for HotReloadExample {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl rgpui::IntoElement {
        self.drain_reloads();

        let view = match self.module.as_ref() {
            Some(module) => module.view_data().unwrap_or_else(|error| {
                self.status = format!("热模块校验失败，保留界面：{error}").into();
                fallback_view()
            }),
            None => fallback_view(),
        };

        let handle = self.self_handle.clone();
        let module = self.module.clone();
        let counter = self.counter;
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
                                let next = module.as_ref().map_or(counter + 1, |module| {
                                    module.apply_action(counter, 1)
                                });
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
                        "编辑 examples/hot_reload_view/src/lib.rs 并保存；编译错误时保持上一版界面。",
                    )),
            )
    }
}

fn main() {
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(720.), px(360.)), cx);
        let (tx, rx) = channel();
        let source = workspace_root().join("examples/hot_reload_view/src/lib.rs");
        spawn_watcher(source, tx);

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
