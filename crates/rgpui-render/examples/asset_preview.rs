//! 资源加载与热重载预览器：ZIP 打包资源 + 磁盘覆盖层 → 后台异步加载 →
//! 版本化缓存 → 后台自动监听 → Lottie / 图集清单 / Tiled 地图 / 字体统一预览。
//!
//! 交互：←/→ 切换预览资源，A 开关自动监听，R 立即扫描磁盘，空格暂停/恢复。
//! 默认每 15 帧在后台扫描一次元数据；修改 `assets/` 下的同名资源或向
//! `assets/demo/` 放入新文件后会自动看到版本递增，也可按 R 立即触发。
//! 内置包在启动时用标准 Store ZIP 构造并由 [`ZipReader`] 读取，
//! 与 `rgpui assets pak` 产出的 RGPK 一样可直接作为 [`OverlayReader`] 底层。
//!
//! 运行：
//!
//! ```text
//! cargo run -p rgpui-render --example asset_preview
//! ```

#![cfg_attr(target_family = "wasm", no_main)]

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use rgpui::BackgroundExecutor;
use rgpui::prelude::*;
use rgpui::{
    App, Bounds, Context, Element, ElementId, FocusHandle, GlobalElementId, InspectorElementId,
    KeyDownEvent, LayoutId, Pixels, Render, SharedString, Style, StyleRefinement, Styled,
    TitlebarOptions, Window, WindowBounds, WindowOptions, div, px, rgb, size,
};
use rgpui_render::{
    AssetEvent, AssetKey, AssetServer, AssetSummary, AutoWatchConfig, AutoWatcher, Camera2D,
    ClipRect, FileReader, OverlayReader, SdfAtlas, SdfFont, SdfText, TextAlign, TextSpan,
    ZipReader, crc32_ieee, preview_entry,
};

/// 预览画布宽度。
const CANVAS_WIDTH: u32 = 620;
/// 预览画布高度。
const CANVAS_HEIGHT: u32 = 260;
/// 内置 SDF 字体（仓库自有，Apache-2.0 / OFL）。
const FONT_REGULAR: &[u8] =
    include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf");
const FONT_SEMIBOLD: &[u8] =
    include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-SemiBold.ttf");

/// 打包进内存的示例资源（磁盘覆盖层未命中时使用）。
const BUNDLED_LOTTIE: &str = r#"{"v":"5.7.4","fr":30,"ip":0,"op":90,"w":320,"h":180,"layers":[]}"#;
const BUNDLED_ATLAS: &str = r#"{"version":1,"width":256,"height":128,"padding":2,"regions":{"hero":{"x":0,"y":0,"width":64,"height":64},"badge":{"x":66,"y":0,"width":32,"height":32}}}"#;
const BUNDLED_TILEMAP: &str = r#"{"orientation":"orthogonal","width":4,"height":3,"tilewidth":16,"tileheight":16,"layers":[{"type":"tilelayer","name":"ground","width":4,"height":3,"data":[1,1,1,1,1,0,0,1,1,1,1,1]}],"tilesets":[]}"#;

/// 预览清单顺序。
const PREVIEW_KEYS: &[&str] = &[
    "demo/badge.lottie.json",
    "demo/atlas.atlas.json",
    "demo/level.tmj",
    "demo/ui.ttf",
];

/// 驱动资源加载与热重载的示例状态。
struct DemoState {
    /// 版本化资源服务器。
    server: AssetServer<OverlayReader>,
    /// 后台自动监听器。
    watcher: AutoWatcher<OverlayReader>,
    /// SDF 文本渲染器（绘制摘要行）。
    text: SdfText,
    /// 当前选中的资源序号。
    selected: usize,
    /// 最近的热重载事件文本（最多保留最近 4 条）。
    last_events: Vec<String>,
    /// 累计热重载次数。
    reloads: usize,
    /// 动画起点。
    started: Option<Instant>,
    /// 暂停时冻结的时间（秒）。
    frozen_t: f32,
    /// 是否暂停。
    paused: bool,
    /// 是否开启后台自动监听。
    auto_enabled: bool,
}

impl DemoState {
    /// 构造内置 ZIP 打包资源 + 仓库 `assets/` 覆盖层，并加载全部预览资源。
    fn new(assets_dir: PathBuf, executor: &BackgroundExecutor) -> Self {
        let zip_bytes = build_bundled_zip(&[
            (PREVIEW_KEYS[0], BUNDLED_LOTTIE.as_bytes()),
            (PREVIEW_KEYS[1], BUNDLED_ATLAS.as_bytes()),
            (PREVIEW_KEYS[2], BUNDLED_TILEMAP.as_bytes()),
            (PREVIEW_KEYS[3], FONT_REGULAR),
        ]);
        let bundled = ZipReader::from_bytes(zip_bytes).expect("解析内置 ZIP 资源包");
        let reader = OverlayReader::new(
            Box::new(FileReader::new(assets_dir).scoped("demo/")),
            Box::new(bundled),
        );
        // 启动时同步加载内置资源，之后由后台自动监听器负责增量热重载。
        let mut server = AssetServer::new(std::sync::Arc::new(reader));
        for key in PREVIEW_KEYS {
            let _ = server.load(AssetKey::new(*key), None);
        }
        let _ = server.poll();
        let watcher = AutoWatcher::with_config(
            std::sync::Arc::clone(server.reader()),
            executor.clone(),
            AutoWatchConfig {
                interval_ticks: 15,
                scan_on_start: true,
            },
        );

        let font = Rc::new(SdfFont::from_bytes(FONT_SEMIBOLD, 0).expect("解析内置 SemiBold 字体"));
        let chars = "ASSET0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz·×/:.#-_()";
        let atlas = SdfAtlas::new(font, 48, 6, &chars).expect("构建预览字体图集");
        Self {
            server,
            watcher,
            text: SdfText::new(atlas),
            selected: 0,
            last_events: Vec::new(),
            reloads: 0,
            started: None,
            frozen_t: 0.0,
            paused: false,
            auto_enabled: true,
        }
    }

    /// 帧节拍驱动的自动监听：仅在开启时按间隔发起后台扫描，始终收取已完成结果。
    fn tick_auto(&mut self, executor: &BackgroundExecutor) {
        let changes = if self.auto_enabled {
            self.watcher.tick()
        } else {
            self.watcher.poll()
        };
        if changes.is_empty() {
            return;
        }
        self.reloads += changes.len();
        let events = self.server.apply_changes(&changes, Some(executor));
        self.record_events(&events);
    }

    /// 追加事件文本到最近事件列表。
    fn record_events(&mut self, events: &[AssetEvent]) -> Vec<String> {
        for event in events {
            let message = match event {
                AssetEvent::Loaded {
                    key,
                    version,
                    bytes,
                    ..
                } => format!("已加载 {} · v{} · {bytes}B", key.as_str(), version.0),
                AssetEvent::Reloaded {
                    key,
                    version,
                    bytes,
                    ..
                } => format!("已热重载 {} · v{} · {bytes}B", key.as_str(), version.0),
                AssetEvent::Failed { key, message } => {
                    format!("失败 {}：{message}", key.as_str())
                }
                AssetEvent::Removed { key } => format!("已移除 {}", key.as_str()),
            };
            self.last_events.push(message);
        }
        if self.last_events.len() > 4 {
            let drain = self.last_events.len() - 4;
            self.last_events.drain(..drain);
        }
        self.last_events.clone()
    }

    /// 当前选中资源的预览摘要。
    fn summary(&self) -> Option<AssetSummary> {
        let key = AssetKey::new(PREVIEW_KEYS[self.selected]);
        let entry = self.server.get(&key)?;
        preview_entry(&key, entry).ok().map(|(_, summary)| summary)
    }

    /// 当前动画时间（秒）。
    fn time(&mut self) -> f32 {
        if self.paused {
            return self.frozen_t;
        }
        let t = self.started.map_or(0.0, |s| s.elapsed().as_secs_f32());
        self.frozen_t = t;
        t
    }
}

/// 示例主视图。
struct AssetPreviewDemo {
    focus: FocusHandle,
    state: Rc<RefCell<DemoState>>,
}

impl AssetPreviewDemo {
    /// 构建预览画布上的 SDF 文本段。
    fn spans(state: &mut DemoState) -> Vec<TextSpan> {
        let t = state.time();
        let key = PREVIEW_KEYS[state.selected];
        let mut spans = Vec::new();
        spans.push(
            TextSpan::new("ASSET PREVIEW", 0.0, 12.0, 88.0, [255, 205, 120, 255])
                .align(TextAlign::Center, Some(CANVAS_WIDTH as f32)),
        );
        spans.push(
            TextSpan::new(key, 0.0, 60.0, 24.0, [120, 225, 255, 255])
                .align(TextAlign::Center, Some(CANVAS_WIDTH as f32 - 24.0)),
        );
        if let Some(summary) = state.summary() {
            let kind = match summary.kind {
                rgpui_render::AssetKind::Raw => "RAW BYTES",
                rgpui_render::AssetKind::Lottie => "LOTTIE ANIMATION",
                rgpui_render::AssetKind::AtlasManifest => "ATLAS MANIFEST",
                rgpui_render::AssetKind::TileMap => "TILED MAP",
                rgpui_render::AssetKind::Font => "SDF FONT",
                rgpui_render::AssetKind::Ktx2 => "KTX2 TEXTURE",
            };
            spans.push(
                TextSpan::new(kind, 24.0, 108.0, 20.0, [240, 245, 255, 255])
                    .align(TextAlign::Left, Some(CANVAS_WIDTH as f32 - 48.0)),
            );
            spans.push(
                TextSpan::new(
                    format!(
                        "{} bytes  /  checksum {:08X}",
                        summary.bytes, summary.checksum.0
                    ),
                    24.0,
                    146.0,
                    17.0,
                    [175, 192, 224, 255],
                )
                .align(TextAlign::Left, Some(CANVAS_WIDTH as f32 - 48.0)),
            );
            spans.push(
                TextSpan::new(
                    format!(
                        "version {}  /  {} summary lines",
                        summary.version.0,
                        summary.lines.len()
                    ),
                    24.0,
                    182.0,
                    14.0,
                    [135, 160, 200, 255],
                )
                .align(TextAlign::Left, Some(CANVAS_WIDTH as f32 - 48.0)),
            );
        }
        spans.push(
            TextSpan::new(
                format!(
                    "AUTO {} · R RESCAN · {:.1}s",
                    if state.auto_enabled { "ON" } else { "OFF" },
                    t
                ),
                0.0,
                232.0,
                11.0,
                [110, 130, 170, 255],
            )
            .align(TextAlign::Right, Some(CANVAS_WIDTH as f32 - 24.0)),
        );
        spans
    }
}

impl Render for AssetPreviewDemo {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = SharedString::from("rgpui-render · 资源加载与热重载预览器");
        let mut state = self.state.borrow_mut();
        let pending = state.server.poll();
        state.record_events(&pending);
        let selected = state.selected;
        let reloads = state.reloads;
        let auto_enabled = state.auto_enabled;
        let events = state.last_events.join(" | ");
        let list: String = PREVIEW_KEYS
            .iter()
            .enumerate()
            .map(|(i, key)| {
                let mark = if i == selected { ">" } else { " " };
                let version = state
                    .server
                    .get(&AssetKey::new(*key))
                    .map(|entry| format!("v{}", entry.version.0))
                    .unwrap_or_else(|| "--".into());
                format!("{mark} {key} ({version})")
            })
            .collect::<Vec<_>>()
            .join("\n");
        let summary = state
            .summary()
            .map(|s| s.lines.join(" · "))
            .unwrap_or_else(|| "资源未就绪".to_owned());

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .track_focus(&self.focus)
            .p(px(20.0))
            .bg(rgb(0x0d1220))
            .text_color(rgb(0xf4f6ff))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {
                let mut state = this.state.borrow_mut();
                match event.keystroke.key.as_ref() {
                    "left" => {
                        state.selected = state.selected.saturating_sub(1);
                    }
                    "right" => {
                        state.selected = (state.selected + 1).min(PREVIEW_KEYS.len() - 1);
                    }
                    "a" => {
                        state.auto_enabled = !state.auto_enabled;
                    }
                    "r" => {
                        state.watcher.rescan();
                    }
                    " " => {
                        state.paused = !state.paused;
                    }
                    _ => {}
                }
                cx.notify();
                cx.stop_propagation();
            }))
            .child(div().text_lg().text_color(rgb(0xf4f6ff)).child(title))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0xa9b8da))
                    .child(format!("资源列表（←/→ 切换）\n{list}")),
            )
            .child(
                PreviewCanvas {
                    state: Rc::clone(&self.state),
                    style: StyleRefinement::default(),
                }
                .w(px(CANVAS_WIDTH as f32))
                .h(px(CANVAS_HEIGHT as f32))
                .rounded(px(12.0))
                .overflow_hidden(),
            )
            .child(div().text_sm().text_color(rgb(0x9fe8d0)).child(summary))
            .child(
                div().text_xs().text_color(rgb(0x9aa4bf)).child(format!(
                    "自动监听 {} · 扫描 {} 次 · 最近事件：{}",
                    if auto_enabled { "ON" } else { "OFF" },
                    reloads,
                    if events.is_empty() { "无变更" } else { events.as_str() }
                )),
            )
            .child(
                div().text_xs().text_color(rgb(0x6d7a9c)).child(
                    "←/→ 切换资源 · A 自动监听开关 · R 立即扫描 · 空格 暂停 | ZipReader + FileReader 覆盖层 → BackgroundExecutor → 版本化缓存",
                ),
            )
    }
}

/// 自定义绘制元素：用 SDF 文本绘制资源摘要与版本信息。
struct PreviewCanvas {
    state: Rc<RefCell<DemoState>>,
    style: StyleRefinement,
}

impl Element for PreviewCanvas {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.refine(&self.style);
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut state = self.state.borrow_mut();
        if state.started.is_none() {
            state.started = Some(Instant::now());
        }
        state.tick_auto(cx.background_executor());
        let spans = AssetPreviewDemo::spans(&mut state);
        let camera = Camera2D::new(
            [CANVAS_WIDTH as f32 * 0.5, CANVAS_HEIGHT as f32 * 0.5],
            1.0,
            0.0,
        );
        let clip = ClipRect {
            x: 0,
            y: 0,
            width: CANVAS_WIDTH,
            height: CANVAS_HEIGHT,
        };
        let _ = state
            .text
            .paint_spans(window, bounds, &spans, camera, Some(clip));
        window.request_animation_frame();
    }
}

impl IntoElement for PreviewCanvas {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Styled for PreviewCanvas {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

/// 用 Store 方式构造标准 ZIP 归档，作为内置打包资源演示（零外部文件）。
fn build_bundled_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let raw_name = name.as_bytes();
        let offset = out.len() as u32;
        let crc = crc32_ieee(data);
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&45u16.to_le_bytes());
        out.extend_from_slice(&0x0800u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(raw_name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(raw_name);
        out.extend_from_slice(data);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&45u16.to_le_bytes());
        central.extend_from_slice(&45u16.to_le_bytes());
        central.extend_from_slice(&0x0800u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(raw_name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&(0o100644u32 << 16).to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(raw_name);
    }
    let cd_offset = out.len() as u32;
    out.extend_from_slice(&central);
    let cd_size = central.len() as u32;
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// 示例默认磁盘覆盖目录。
fn default_assets_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets")
}

/// 启动示例应用。
fn main() {
    rgpui_platform::application().run(|cx: &mut App| {
        rgpui::theme::init(cx);
        let bounds = Bounds::centered(None, size(px(720.0), px(640.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("rgpui-render · 资源预览与热重载".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| {
                cx.new(|cx| AssetPreviewDemo {
                    focus: cx.focus_handle(),
                    state: Rc::new(RefCell::new(DemoState::new(
                        default_assets_dir(),
                        cx.background_executor(),
                    ))),
                })
            },
        )
        .unwrap();
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use rgpui::TestDispatcher;
    use rgpui_render::{AssetChange, AssetKind, AssetVersion, MemoryReader, ResourceReader};
    use std::sync::Arc;

    /// 构造确定性测试后台执行器。
    fn test_executor() -> (TestDispatcher, BackgroundExecutor) {
        let dispatcher = TestDispatcher::new(0);
        let executor = BackgroundExecutor::new(Arc::new(dispatcher.clone()));
        (dispatcher, executor)
    }

    #[test]
    fn builtin_zip_reader_matches_source_entries() {
        let bytes = build_bundled_zip(&[
            (PREVIEW_KEYS[0], BUNDLED_LOTTIE.as_bytes()),
            (PREVIEW_KEYS[1], BUNDLED_ATLAS.as_bytes()),
            (PREVIEW_KEYS[2], BUNDLED_TILEMAP.as_bytes()),
            (PREVIEW_KEYS[3], FONT_REGULAR),
        ]);
        let reader = ZipReader::from_bytes(bytes).unwrap();
        assert_eq!(reader.len(), 4);
        assert_eq!(
            reader.read(&AssetKey::new(PREVIEW_KEYS[0])).unwrap(),
            BUNDLED_LOTTIE.as_bytes()
        );
        assert_eq!(
            reader.read(&AssetKey::new(PREVIEW_KEYS[3])).unwrap(),
            FONT_REGULAR
        );
    }

    #[test]
    fn bundled_assets_parse_into_four_kinds() {
        let (_dispatcher, executor) = test_executor();
        let mut state = DemoState::new(default_assets_dir(), &executor);
        assert_eq!(state.server.len(), 4);
        for (i, expected) in [
            AssetKind::Lottie,
            AssetKind::AtlasManifest,
            AssetKind::TileMap,
            AssetKind::Font,
        ]
        .into_iter()
        .enumerate()
        {
            state.selected = i;
            let summary = state.summary().unwrap_or_else(|| {
                let key = AssetKey::new(PREVIEW_KEYS[i]);
                let entry = state.server.get(&key).expect("缓存条目");
                let err = preview_entry(&key, entry).err().expect("预览错误");
                panic!("{} 预览失败：{err}", PREVIEW_KEYS[i]);
            });
            assert_eq!(summary.kind, expected);
            assert!(summary.version.0 > 0, "版本应单调递增");
            assert!(summary.lines.len() >= 2);
        }
    }

    #[test]
    fn hot_reload_updates_version_and_summary() {
        let dir = std::env::temp_dir().join(format!("rgpui_asset_preview_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("demo")).unwrap();
        let path = dir.join("demo/badge.lottie.json");
        std::fs::write(
            &path,
            br#"{"v":"5.9","fr":60,"ip":0,"op":120,"w":640,"h":360,"layers":[]}"#,
        )
        .unwrap();

        let memory = MemoryReader::new();
        memory.insert("demo/badge.lottie.json", BUNDLED_LOTTIE.as_bytes().to_vec());
        let overlay = Arc::new(OverlayReader::new(
            Box::new(FileReader::new(&dir).scoped("demo/")),
            Box::new(memory),
        ));
        let (dispatcher, executor) = test_executor();
        let mut watcher = AutoWatcher::with_config(
            Arc::clone(&overlay),
            executor,
            AutoWatchConfig {
                interval_ticks: 1,
                scan_on_start: false,
            },
        );
        let mut server = AssetServer::new(Arc::clone(&overlay));
        let key = AssetKey::new("demo/badge.lottie.json");
        // 帧节拍触发后台扫描，收取后应用到服务器。
        assert_eq!(watcher.tick(), Vec::<AssetChange>::new());
        dispatcher.run_until_parked();
        let added = watcher.poll();
        assert_eq!(added, vec![AssetChange::Added(key.clone())]);
        assert_eq!(server.apply_changes(&added, None).len(), 1);

        std::fs::write(
            &path,
            br#"{"v":"5.9","fr":60,"ip":0,"op":120,"w":800,"h":450,"nm":"updated","layers":[]}"#,
        )
        .unwrap();
        assert!(watcher.rescan());
        dispatcher.run_until_parked();
        let events = watcher.apply_to(&mut server, None);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AssetEvent::Reloaded { .. }))
        );
        let entry = server.get(&key).unwrap();
        let (_, summary) = preview_entry(&key, entry).unwrap();
        assert!(summary.lines[1].contains("800×450"));
        assert_eq!(summary.version, AssetVersion(2));

        std::fs::remove_file(&path).unwrap();
        // 磁盘覆盖移除后回落到底层打包资源，表现为一次内容修改。
        assert!(watcher.rescan());
        dispatcher.run_until_parked();
        let events = watcher.apply_to(&mut server, None);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AssetEvent::Reloaded { .. }))
        );
        let (_, summary) = preview_entry(&key, server.get(&key).unwrap()).unwrap();
        assert!(summary.lines[1].contains("320×180"));
        assert_eq!(overlay.read(&key).unwrap(), BUNDLED_LOTTIE.as_bytes());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_spans_render_deterministically() {
        let (_dispatcher, executor_a) = test_executor();
        let (_dispatcher_b, executor_b) = test_executor();
        let mut a = DemoState::new(default_assets_dir(), &executor_a);
        let mut b = DemoState::new(default_assets_dir(), &executor_b);
        a.frozen_t = 1.5;
        b.frozen_t = 1.5;
        let a_spans = AssetPreviewDemo::spans(&mut a);
        let b_spans = AssetPreviewDemo::spans(&mut b);
        assert_eq!(a_spans.len(), b_spans.len());
        let frame_a = a
            .text
            .render_rgba_spans(CANVAS_WIDTH, CANVAS_HEIGHT, &a_spans, [0; 4])
            .unwrap();
        let frame_b = b
            .text
            .render_rgba_spans(CANVAS_WIDTH, CANVAS_HEIGHT, &b_spans, [0; 4])
            .unwrap();
        assert_eq!(frame_a, frame_b);
        assert!(frame_a.chunks_exact(4).any(|p| p[3] > 200));
    }
}
