//! GPU 离屏纹理演示：在绘制阶段借窗口设备，创建同设备纹理、写入滚动棋盘格，
//! 再经 `GpuTexture::paint`（`surface()` 路径）贴回窗口。
//!
//! 运行：
//!
//! ```text
//! cargo run -p rgpui-render --example gpu_checkerboard
//! ```

#![cfg_attr(target_family = "wasm", no_main)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use rgpui::prelude::*;
use rgpui::{
    App, Bounds, Context, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId,
    Pixels, Render, SharedString, Style, StyleRefinement, Styled, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, px, rgb, rgba, size, v_flex,
};
use rgpui_render::{GpuContext, GpuTexture};

/// 离屏纹理的物理尺寸。
const TEXTURE_WIDTH: u32 = 192;
/// 离屏纹理的物理高度。
const TEXTURE_HEIGHT: u32 = 144;
/// 棋盘格单元边长（像素）。
const CELL: u32 = 12;

/// 视图与绘制元素共享的 GPU 状态（只在窗口 UI 线程访问）。
#[derive(Default)]
struct DemoState {
    /// 借出的窗口 GPU 上下文（保存设备句柄克隆）。
    gpu: Option<GpuContext>,
    /// 创建的离屏纹理。
    texture: Option<GpuTexture>,
    /// 动画起始时间。
    started: Option<Instant>,
    /// 后端名称（`d3d11` / `wgpu`）。
    backend: Option<&'static str>,
    /// 当前后端不支持 `GpuContext`（macOS / Web / TUI）时为 true，用于显示降级提示。
    unsupported: bool,
    /// CPU 像素暂存，避免每帧重新分配。
    pixels: Vec<u8>,
}

/// 在元素绘制阶段驱动 GPU 纹理的示例元素。
struct GpuCanvas {
    state: Rc<RefCell<DemoState>>,
    style: StyleRefinement,
}

impl GpuCanvas {
    /// 滚动棋盘格 RGBA8 像素：格子随时间横向移动，高亮竖条随时间右移。
    fn fill_checkerboard(pixels: &mut Vec<u8>, shift: u32, phase: u32) {
        pixels.resize((TEXTURE_WIDTH * TEXTURE_HEIGHT * 4) as usize, 0);
        for y in 0..TEXTURE_HEIGHT {
            for x in 0..TEXTURE_WIDTH {
                let cell_index = (x / CELL).wrapping_add(shift) + y / CELL;
                let base = if cell_index.is_multiple_of(2) {
                    (0x10u8, 0x18u8, 0x38u8)
                } else {
                    (0x1du8, 0x52u8, 0xd0u8)
                };
                let accent = x.abs_diff(phase % TEXTURE_WIDTH) < CELL / 2;
                let (r, g, b) = if accent {
                    (0x7du8, 0xe3u8, 0xfcu8)
                } else {
                    base
                };
                let offset = ((y * TEXTURE_WIDTH + x) * 4) as usize;
                pixels[offset] = r;
                pixels[offset + 1] = g;
                pixels[offset + 2] = b;
                pixels[offset + 3] = 0xff;
            }
        }
    }
}

impl Element for GpuCanvas {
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
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        _cx: &mut App,
    ) {
        let mut state = self.state.borrow_mut();

        // 首次绘制：借窗口设备并创建同设备纹理；不支持的后端降级显示占位文案。
        if state.gpu.is_none() {
            let Some(gpu) = GpuContext::from_window(window) else {
                state.unsupported = true;
                return;
            };
            match gpu.create_texture(TEXTURE_WIDTH, TEXTURE_HEIGHT) {
                Ok(texture) => {
                    state.backend = Some(gpu.backend_name());
                    state.gpu = Some(gpu);
                    state.texture = Some(texture);
                    state.started = Some(Instant::now());
                    state.unsupported = false;
                }
                Err(err) => {
                    eprintln!("创建 GPU 离屏纹理失败：{err:#}");
                    state.unsupported = true;
                    return;
                }
            }
        }

        let elapsed_ms = state
            .started
            .map(|started| started.elapsed().as_millis() as u32)
            .unwrap_or(0);
        let shift = (elapsed_ms / 80) % (TEXTURE_WIDTH / CELL);
        let phase = (elapsed_ms / 4) % (TEXTURE_WIDTH + 40);
        Self::fill_checkerboard(&mut state.pixels, shift, phase);

        let (Some(gpu), Some(texture)) = (state.gpu.as_ref(), state.texture.as_ref()) else {
            return;
        };
        if let Err(err) = gpu.upload_rgba(texture, state.pixels.as_slice()) {
            eprintln!("上传 GPU 离屏纹理失败：{err:#}");
            return;
        }
        // 经 surface() 贴回窗口；paint() 自动登记纹理存活到呈现完成。
        texture.paint(window, bounds);
    }
}

impl IntoElement for GpuCanvas {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Styled for GpuCanvas {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

/// 示例视图：展示 GPU 上下文探测、纹理上传与呈现。
struct GpuCheckerboard {
    state: Rc<RefCell<DemoState>>,
}

impl Render for GpuCheckerboard {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        // 持续请求动画帧，让棋盘格和亮条保持滚动。
        window.request_animation_frame();

        let (backend, unsupported) = {
            let state = self.state.borrow();
            (
                state.backend.unwrap_or("探测中"),
                state.unsupported && state.gpu.is_none(),
            )
        };
        let title: SharedString = match backend {
            "探测中" => "GPU 离屏纹理".into(),
            name => format!("GPU 离屏纹理 · {name}").into(),
        };

        let mut content = v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_4()
            .p_6()
            .bg(rgb(0x070a16))
            .child(div().text_lg().text_color(rgb(0xf4f6ff)).child(title));

        if unsupported {
            content = content.child(
                div()
                    .p_4()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(rgba(0xffffff33))
                    .text_sm()
                    .text_color(rgb(0x9aa4bf))
                    .child("当前平台没有可借出的窗口 GPU 设备（GpuContext::from_window 返回 None），已安全降级"),
            );
        } else {
            content = content.child(
                GpuCanvas {
                    state: Rc::clone(&self.state),
                    style: StyleRefinement::default(),
                }
                .w(px(TEXTURE_WIDTH as f32 * 2.0))
                .h(px(TEXTURE_HEIGHT as f32 * 2.0))
                .rounded(px(12.0))
                .overflow_hidden(),
            );
        }

        content.child(div().text_sm().text_color(rgb(0x9aa4bf)).child(
            "GpuContext::from_window → create_texture → upload_rgba → GpuTexture::paint（surface）",
        ))
    }
}

/// 启动示例应用。
fn main() {
    rgpui_platform::application().run(|cx: &mut App| {
        rgpui::theme::init(cx);
        let bounds = Bounds::centered(None, size(px(560.0), px(470.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("rgpui-render · GPU 离屏纹理".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| {
                cx.new(|_| GpuCheckerboard {
                    state: Rc::new(RefCell::new(DemoState::default())),
                })
            },
        )
        .unwrap();
        cx.activate(true);
    });
}
