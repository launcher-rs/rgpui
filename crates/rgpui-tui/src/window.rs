//! TUI 窗口实现：存储平台回调，draw 时把 Scene 栅格化并推给终端。
//! 参考 rgpui 核心的 TestWindow 与 Linux HeadlessWindow。

use crate::{
    atlas::TuiAtlas,
    raster,
    terminal::{FrameMsg, RenderMode},
    text_grid,
    text_system::TuiTextSystem,
};
use raw_window_handle::{HandleError, HasDisplayHandle, HasWindowHandle};
use rgpui::{
    AnyWindowHandle, Bounds, DispatchEventResult, GpuSpecs, PlatformAtlas, PlatformDisplay,
    PlatformInput, PlatformInputHandler, PlatformWindow, Point, PromptButton, RequestFrameOptions,
    Scene, Size, WindowAppearance, WindowBackgroundAppearance, WindowBounds, WindowControlArea,
    WindowParams,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{Arc, mpsc},
};

type ResizeCallback = Box<dyn FnMut(Size<rgpui::Pixels>, f32)>;

/// 终端输出上下文：把渲染模式、帧通道和像素尺寸打包，避免窗口构造参数过长。
pub(crate) struct TerminalContext {
    pub(crate) mode: RenderMode,
    pub(crate) tx: mpsc::Sender<FrameMsg>,
    pub(crate) pixel_size: (usize, usize),
    pub(crate) cell_size: (usize, usize),
}

pub(crate) struct TuiWindowState {
    pub(crate) bounds: Bounds<rgpui::Pixels>,
    pub(crate) handle: Option<AnyWindowHandle>,
    display: Rc<dyn PlatformDisplay>,
    pub(crate) title: String,
    atlas: Arc<TuiAtlas>,
    text_system: Arc<TuiTextSystem>,
    mode: RenderMode,
    input_callback: Option<Box<dyn FnMut(PlatformInput) -> DispatchEventResult>>,
    frame_callback: Option<Box<dyn FnMut(RequestFrameOptions)>>,
    pub(crate) resize_callback: Option<ResizeCallback>,
    close_callback: Option<Box<dyn FnOnce()>>,
    should_close_callback: Option<Box<dyn FnMut() -> bool>>,
    active_callback: Option<Box<dyn FnMut(bool)>>,
    appearance_callback: Option<Box<dyn FnMut()>>,
    input_handler: Option<PlatformInputHandler>,
    pub(crate) appearance: WindowAppearance,
    /// 终端窗口跟随 FocusGained/FocusLost，而不是永远 active。
    active: Cell<bool>,
    pub(crate) needs_render: RefCell<bool>,
    pending_frame: RefCell<Option<RequestFrameOptions>>,
    /// Sixel Hybrid 图片区域缓存：(图元签名, clip 尺寸, 紧凑 RGBA)。
    image_cache: RefCell<Option<(u64, (usize, usize), std::sync::Arc<Vec<u8>>)>>,
    /// 终端渲染器：接收 RGBA 帧并推送到终端。
    pub(crate) terminal_tx: std::sync::mpsc::Sender<FrameMsg>,
    pub(crate) pixel_size: (usize, usize),
    /// 字符格的物理像素尺寸，帧发送时用于反推终端 cols/rows。
    pub(crate) cell_size: (usize, usize),
    /// 最近一次鼠标状态，供 `mouse_position()` / `modifiers()` / `is_hovered()` 查询。
    mouse_position: Cell<Point<rgpui::Pixels>>,
    modifiers: Cell<rgpui::Modifiers>,
    hovered: Cell<bool>,
}

#[derive(Clone)]
pub(crate) struct TuiWindow(Rc<RefCell<TuiWindowState>>);

impl TuiWindow {
    pub(crate) fn new(
        handle: AnyWindowHandle,
        params: WindowParams,
        display: Rc<dyn PlatformDisplay>,
        atlas: Arc<TuiAtlas>,
        text_system: Arc<TuiTextSystem>,
        terminal: TerminalContext,
    ) -> Self {
        Self(Rc::new(RefCell::new(TuiWindowState {
            bounds: params.bounds,
            handle: Some(handle),
            display,
            title: String::new(),
            atlas,
            text_system,
            mode: terminal.mode,
            input_callback: None,
            frame_callback: None,
            resize_callback: None,
            close_callback: None,
            should_close_callback: None,
            active_callback: None,
            appearance_callback: None,
            input_handler: None,
            appearance: WindowAppearance::Dark,
            active: Cell::new(true),
            needs_render: RefCell::new(true),
            pending_frame: RefCell::new(None),
            image_cache: RefCell::new(None),
            terminal_tx: terminal.tx,
            pixel_size: terminal.pixel_size,
            cell_size: terminal.cell_size,
            mouse_position: Cell::new(Point::default()),
            modifiers: Cell::new(rgpui::Modifiers::default()),
            hovered: Cell::new(true),
        })))
    }

    pub(crate) fn state(&self) -> &Rc<RefCell<TuiWindowState>> {
        &self.0
    }

    pub(crate) fn dispatch_input(&self, event: PlatformInput) -> DispatchEventResult {
        // 可打印按键产生的文本：与 X11/Android 平台一致，在事件未被绑定消费（propagate）
        // 且修饰键仅为 shift 时补发给输入处理器。核心的 `dispatch_key_event` 只做绑定与
        // 监听器派发，不会因平台 KeyDown 自动调用 `replace_text_in_range`。
        let text_input = match &event {
            PlatformInput::KeyDown(key_down)
                if key_down
                    .keystroke
                    .modifiers
                    .is_subset_of(&rgpui::Modifiers::shift()) =>
            {
                key_down.keystroke.key_char.clone()
            }
            _ => None,
        };

        // rgpui 处理按键时会回调 take_input_handler()/set_input_handler()
        // （见 rgpui/src/window.rs 的 dispatch_keystroke）。若此处持有 borrow_mut
        // 执行回调，就会在同一 state 上重入借用并 panic。参照 pump_frame/set_active：
        // 先把回调 take 出来、释放借用，执行完再放回。
        let callback = self.0.borrow_mut().input_callback.take();
        let Some(mut callback) = callback else {
            return DispatchEventResult::default();
        };
        let result = callback(event);
        self.0.borrow_mut().input_callback = Some(callback);

        if result.propagate
            && let Some(text) = text_input
        {
            // 先取出并释放 state 借用：输入处理器会同步更新实体、触发重绘与
            // 下一轮渲染，重入回调若仍持有状态借用会 panic。
            let input_handler = self.0.borrow_mut().input_handler.take();
            if let Some(mut input_handler) = input_handler {
                input_handler.replace_text_in_range(None, &text);
                self.0.borrow_mut().input_handler = Some(input_handler);
            }
        }
        result
    }

    /// 终端 resize 的完整几何同步入口：像素尺寸与字符格尺寸必须在同一次借用里更新。
    ///
    /// `FrameSink::resize` 会重新探测字符格像素（终端换行/字体变化、或
    /// `RGPUI_TUI_CELL` 覆盖值变化都会改变它）。若只更新像素尺寸而沿用启动时
    /// 的 `cell_size`，`draw` 反推出的 cols/rows 就与真实终端网格错位，帧缓冲
    /// 会被按错误的行列数栅格化。平台 resize 路径必须走这里，而不是裸 `resize`。
    pub(crate) fn apply_terminal_resize(
        &self,
        size: Size<rgpui::Pixels>,
        cell_w: usize,
        cell_h: usize,
    ) {
        let mut state = self.0.borrow_mut();
        state.bounds.size = size;
        state.pixel_size = (
            size.width.as_f32().max(1.0) as usize,
            size.height.as_f32().max(1.0) as usize,
        );
        state.cell_size = (cell_w.max(1), cell_h.max(1));
        *state.needs_render.borrow_mut() = true;
    }

    /// 平台收到 resize 后通知 rgpui。回调内部可能回访窗口（draw 时会
    /// take_input_handler），因此同样必须先释放 state 借用再执行。
    pub(crate) fn dispatch_resize(&self, size: Size<rgpui::Pixels>, scale: f32) {
        let callback = self.0.borrow_mut().resize_callback.take();
        if let Some(mut callback) = callback {
            callback(size, scale);
            self.0.borrow_mut().resize_callback = Some(callback);
        }
    }

    /// 主循环调用：取出待交付帧的回调并执行一次。
    pub(crate) fn pump_frame(&self) {
        let (callback, options) = {
            let mut state = self.0.borrow_mut();
            let options = state.pending_frame.borrow_mut().take();
            (state.frame_callback.take(), options)
        };
        if let Some(mut callback) = callback {
            callback(options.unwrap_or(RequestFrameOptions {
                require_presentation: false,
                force_render: false,
            }));
            self.0.borrow_mut().frame_callback = Some(callback);
        }
    }

    /// 主循环调用：窗口刚创建/尺寸变化时投递一帧。
    pub(crate) fn schedule_frame(&self) {
        *self.0.borrow().pending_frame.borrow_mut() = Some(RequestFrameOptions {
            require_presentation: false,
            force_render: false,
        });
    }

    /// 平台收到鼠标事件后同步窗口侧查询结果。
    pub(crate) fn update_mouse_state(
        &self,
        position: Point<rgpui::Pixels>,
        modifiers: rgpui::Modifiers,
        hovered: bool,
    ) {
        let state = self.0.borrow();
        state.mouse_position.set(position);
        state.modifiers.set(modifiers);
        state.hovered.set(hovered);
    }

    /// 键盘/鼠标事件携带的修饰键状态发生变化时同步到窗口查询接口。
    pub(crate) fn set_modifiers(&self, modifiers: rgpui::Modifiers) {
        self.0.borrow().modifiers.set(modifiers);
    }

    /// 终端获焦/失焦：同步 `is_active()` 并通知 rgpui。
    pub(crate) fn set_active(&self, active: bool) {
        let callback = {
            let mut state = self.0.borrow_mut();
            if state.active.get() == active {
                None
            } else {
                state.active.set(active);
                state.active_callback.take()
            }
        };
        if let Some(mut callback) = callback {
            callback(active);
            self.0.borrow_mut().active_callback = Some(callback);
        }
    }
}

/// 由像素尺寸与字符格尺寸反推终端行列；draw 与单测共用同一套口径。
/// 两侧都先 `.max(1)`，避免零尺寸终端把行列算成 0 或除零。
pub(crate) fn grid_dimensions(pixel_size: (usize, usize), cell_size: (usize, usize)) -> (u16, u16) {
    (
        (pixel_size.0.max(1) / cell_size.0.max(1)) as u16,
        (pixel_size.1.max(1) / cell_size.1.max(1)) as u16,
    )
}

/// 终端窗口标题：`ESC ] 0 ; <title> BEL`。过滤控制字符避免终止序列被提前截断。
pub(crate) fn osc_title_sequence(title: &str) -> String {
    let clean: String = title.chars().filter(|ch| !ch.is_control()).collect();
    format!("\x1b]0;{clean}\x07")
}

/// 从 `WindowParams.titlebar` 提取初始标题；平台在窗口打开时立即下发 OSC 标题。
pub(crate) fn initial_window_title(titlebar: Option<&rgpui::TitlebarOptions>) -> Option<String> {
    titlebar
        .and_then(|titlebar| titlebar.title.as_ref())
        .map(|title| title.to_string())
}

impl HasWindowHandle for TuiWindow {
    fn window_handle(&self) -> Result<raw_window_handle::WindowHandle<'_>, HandleError> {
        Err(HandleError::NotSupported)
    }
}

impl HasDisplayHandle for TuiWindow {
    fn display_handle(&self) -> Result<raw_window_handle::DisplayHandle<'_>, HandleError> {
        Err(HandleError::NotSupported)
    }
}

impl PlatformWindow for TuiWindow {
    fn bounds(&self) -> Bounds<rgpui::Pixels> {
        self.0.borrow().bounds
    }

    fn window_bounds(&self) -> WindowBounds {
        WindowBounds::Windowed(self.bounds())
    }

    fn is_maximized(&self) -> bool {
        false
    }

    fn content_size(&self) -> Size<rgpui::Pixels> {
        self.bounds().size
    }

    fn resize(&mut self, size: Size<rgpui::Pixels>) {
        // 平台侧 resize 走 apply_terminal_resize 同步新探测的 cell 尺寸；
        // 这里仅保留 trait 契约的降级路径（如内核主动改 bounds），沿用当前 cell 尺寸。
        let cell_size = self.0.borrow().cell_size;
        self.apply_terminal_resize(size, cell_size.0, cell_size.1);
    }

    fn scale_factor(&self) -> f32 {
        1.0
    }

    fn appearance(&self) -> WindowAppearance {
        self.0.borrow().appearance
    }

    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(self.0.borrow().display.clone())
    }

    fn mouse_position(&self) -> Point<rgpui::Pixels> {
        self.0.borrow().mouse_position.get()
    }

    fn modifiers(&self) -> rgpui::Modifiers {
        self.0.borrow().modifiers.get()
    }

    fn capslock(&self) -> rgpui::Capslock {
        rgpui::Capslock::default()
    }

    fn set_input_handler(&mut self, input_handler: PlatformInputHandler) {
        self.0.borrow_mut().input_handler = Some(input_handler);
    }

    fn take_input_handler(&mut self) -> Option<PlatformInputHandler> {
        self.0.borrow_mut().input_handler.take()
    }

    fn prompt(
        &self,
        _level: rgpui::PromptLevel,
        _msg: &str,
        _detail: Option<&str>,
        _answers: &[PromptButton],
    ) -> Option<futures::channel::oneshot::Receiver<usize>> {
        None
    }

    fn activate(&self) {}

    fn is_active(&self) -> bool {
        self.0.borrow().active.get()
    }

    fn is_hovered(&self) -> bool {
        self.0.borrow().hovered.get()
    }

    fn background_appearance(&self) -> WindowBackgroundAppearance {
        WindowBackgroundAppearance::Opaque
    }

    fn is_subpixel_rendering_supported(&self) -> bool {
        self.0.borrow().text_system.subpixel_enabled()
    }

    fn get_title(&self) -> String {
        self.0.borrow().title.clone()
    }

    fn set_title(&mut self, title: &str) {
        self.0.borrow_mut().title = title.to_owned();
        // OSC 0 同时设置窗口标题与图标标题。控制字符必须剔除，否则会破坏
        // BEL 结尾的序列并可能向终端注入任意控制指令。
        crate::terminal::with_stdout_lock(|| {
            let mut stdout = std::io::stdout();
            let _ = std::io::Write::write_all(&mut stdout, osc_title_sequence(title).as_bytes());
            let _ = std::io::Write::flush(&mut stdout);
        });
    }

    fn set_background_appearance(&self, _background: WindowBackgroundAppearance) {}

    fn minimize(&self) {}

    fn zoom(&self) {}

    fn toggle_fullscreen(&self) {}

    fn is_fullscreen(&self) -> bool {
        false
    }

    fn on_request_frame(&self, callback: Box<dyn FnMut(RequestFrameOptions)>) {
        self.0.borrow_mut().frame_callback = Some(callback);
    }

    fn on_input(&self, callback: Box<dyn FnMut(PlatformInput) -> DispatchEventResult>) {
        self.0.borrow_mut().input_callback = Some(callback);
    }

    fn on_active_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.0.borrow_mut().active_callback = Some(callback);
    }

    fn on_hover_status_change(&self, _callback: Box<dyn FnMut(bool)>) {}

    fn on_resize(&self, callback: Box<dyn FnMut(Size<rgpui::Pixels>, f32)>) {
        self.0.borrow_mut().resize_callback = Some(callback);
    }

    fn on_moved(&self, _callback: Box<dyn FnMut()>) {}

    fn on_should_close(&self, callback: Box<dyn FnMut() -> bool>) {
        self.0.borrow_mut().should_close_callback = Some(callback);
    }

    fn on_close(&self, callback: Box<dyn FnOnce()>) {
        self.0.borrow_mut().close_callback = Some(callback);
    }

    fn on_hit_test_window_control(&self, _callback: Box<dyn FnMut() -> Option<WindowControlArea>>) {
    }

    fn on_appearance_changed(&self, callback: Box<dyn FnMut()>) {
        self.0.borrow_mut().appearance_callback = Some(callback);
    }

    fn draw(&self, scene: &Scene) {
        let profile = std::env::var_os("RGPUI_TUI_PROFILE").is_some();
        let t0 = std::time::Instant::now();
        let state = self.0.borrow();
        let (cols, rows) = grid_dimensions(state.pixel_size, state.cell_size);

        let msg = if matches!(
            state.mode,
            RenderMode::Text | RenderMode::Hybrid | RenderMode::SixelHybrid
        ) {
            let grid = text_grid::rasterize_text(
                scene,
                &state.atlas,
                &state.text_system,
                text_grid::TextGridConfig {
                    cols: cols as usize,
                    rows: rows as usize,
                    cell_w: state.cell_size.0,
                    cell_h: state.cell_size.1,
                    include_underlines: state.mode == RenderMode::Text
                        || state.mode == RenderMode::SixelHybrid,
                    include_borders: state.mode == RenderMode::Text
                        || state.mode == RenderMode::SixelHybrid,
                    include_shadows: state.mode == RenderMode::Text
                        || state.mode == RenderMode::SixelHybrid,
                },
            );
            if state.mode == RenderMode::SixelHybrid {
                let image_rects = text_grid::image_sprite_rects(
                    scene,
                    &state.atlas,
                    cols as usize,
                    rows as usize,
                    state.cell_size.0,
                    state.cell_size.1,
                );
                // 只光栅化图片矩形的并集区域：编辑文字时无需每帧重画全屏背景，
                // 静止图片则由渲染线程按像素 diff 跳过 Sixel 重编码。
                let (pixel_w, pixel_h) = state.pixel_size;
                let cell_w = pixel_w / cols.max(1) as usize;
                let cell_h = pixel_h / rows.max(1) as usize;
                let mut clip = (usize::MAX, usize::MAX, 0usize, 0usize);
                for rect in &image_rects {
                    let x0 = rect.x0 as usize * cell_w;
                    let y0 = rect.y0 as usize * cell_h;
                    let x1 = (rect.x1 as usize * cell_w).min(pixel_w);
                    let y1 = (rect.y1 as usize * cell_h).min(pixel_h);
                    if x1 > x0 && y1 > y0 {
                        clip.0 = clip.0.min(x0);
                        clip.1 = clip.1.min(y0);
                        clip.2 = clip.2.max(x1);
                        clip.3 = clip.3.max(y1);
                    }
                }
                let (image_rgba, clip_origin, clip_size) = if clip.0 < clip.2 && clip.1 < clip.3 {
                    let size = (clip.2 - clip.0, clip.3 - clip.1);
                    let sig = raster::image_clip_signature(scene, clip);
                    let hit = state
                        .image_cache
                        .borrow()
                        .as_ref()
                        .filter(|(cached_sig, cached_size, _)| {
                            *cached_sig == sig && *cached_size == size
                        })
                        .map(|(_, _, rgba)| rgba.clone());
                    let rgba = match hit {
                        Some(rgba) => rgba,
                        None => {
                            let fb = raster::rasterize_graphics_clipped(
                                scene,
                                &state.atlas,
                                pixel_w,
                                pixel_h,
                                clip,
                            );
                            let rgba = std::sync::Arc::new(fb.rgba);
                            *state.image_cache.borrow_mut() = Some((sig, size, rgba.clone()));
                            rgba
                        }
                    };
                    (rgba, (clip.0, clip.1), size)
                } else {
                    (std::sync::Arc::new(Vec::new()), (0, 0), (0, 0))
                };
                FrameMsg::SixelHybrid {
                    image_rgba,
                    width: pixel_w,
                    height: pixel_h,
                    cells: grid.cells,
                    cols,
                    rows,
                    clip_origin,
                    clip_size,
                    image_rects,
                }
            } else if state.mode == RenderMode::Hybrid {
                // 图形层跳过字形 sprite，文字层输出真字符，两者 z-order 合成。
                let fb = raster::rasterize_graphics(
                    scene,
                    &state.atlas,
                    state.pixel_size.0,
                    state.pixel_size.1,
                );
                FrameMsg::Hybrid {
                    rgba: fb.rgba,
                    width: fb.width,
                    height: fb.height,
                    cells: grid.cells,
                    cols,
                    rows,
                }
            } else {
                FrameMsg::Chars {
                    cells: grid.cells,
                    cols,
                    rows,
                }
            }
        } else {
            let fb = raster::rasterize(scene, &state.atlas, state.pixel_size.0, state.pixel_size.1);
            FrameMsg::Rgba {
                rgba: fb.rgba,
                width: fb.width,
                height: fb.height,
                cols,
                rows,
            }
        };
        let t1 = std::time::Instant::now();
        if state.terminal_tx.send(msg).is_err() {
            // 终端渲染线程已退出，忽略。
        }
        *state.needs_render.borrow_mut() = false;
        if profile {
            eprintln!(
                "[profile] draw total={:.2}ms scene={} quads={} mono={} sub={} poly={}",
                t1.duration_since(t0).as_secs_f64() * 1000.0,
                t0.elapsed().as_secs_f64() * 1000.0,
                scene.quads.len(),
                scene.monochrome_sprites.len(),
                scene.subpixel_sprites.len(),
                scene.polychrome_sprites.len()
            );
        }
    }

    fn request_frame(&self) {
        self.schedule_frame();
    }

    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        let atlas: Arc<dyn PlatformAtlas> = self.0.borrow().atlas.clone();
        atlas
    }

    fn gpu_specs(&self) -> Option<GpuSpecs> {
        None
    }

    fn update_ime_position(&self, _bounds: Bounds<rgpui::Pixels>) {}

    /// 空 HWND（TUI 窗口没有原生句柄，仅满足 Windows 主机编译下的 trait）。
    #[cfg(target_os = "windows")]
    fn get_raw_handle(&self) -> windows::Win32::Foundation::HWND {
        windows::Win32::Foundation::HWND(std::ptr::null_mut())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[derive(Debug)]
    struct MockDisplay;

    impl PlatformDisplay for MockDisplay {
        fn id(&self) -> rgpui::DisplayId {
            rgpui::DisplayId::new(0)
        }
        fn uuid(&self) -> rgpui::Result<Uuid> {
            Ok(Uuid::nil())
        }
        fn bounds(&self) -> Bounds<rgpui::Pixels> {
            Bounds::from_corners(
                Point::default(),
                Point::new(rgpui::px(80.0), rgpui::px(24.0)),
            )
        }
    }

    fn test_window() -> TuiWindow {
        let (tx, _rx) = mpsc::channel();
        TuiWindow(Rc::new(RefCell::new(TuiWindowState {
            bounds: Bounds::from_corners(
                Point::default(),
                Point::new(rgpui::px(80.0), rgpui::px(24.0)),
            ),
            handle: None,
            display: Rc::new(MockDisplay),
            title: String::new(),
            atlas: TuiAtlas::new(),
            text_system: Arc::new(TuiTextSystem::new(1.0, None)),
            mode: RenderMode::Text,
            input_callback: None,
            frame_callback: None,
            resize_callback: None,
            close_callback: None,
            should_close_callback: None,
            active_callback: None,
            appearance_callback: None,
            input_handler: None,
            appearance: WindowAppearance::Dark,
            active: Cell::new(true),
            needs_render: RefCell::new(true),
            pending_frame: RefCell::new(None),
            image_cache: RefCell::new(None),
            terminal_tx: tx,
            pixel_size: (80, 24),
            cell_size: (10, 20),
            mouse_position: Cell::new(Point::default()),
            modifiers: Cell::new(rgpui::Modifiers::default()),
            hovered: Cell::new(true),
        })))
    }

    #[test]
    fn input_callback_can_reenter_window_methods() {
        let window = test_window();
        let mut reenter = window.clone();
        window.on_input(Box::new(move |_| {
            // rgpui 处理按键时会调用 take_input_handler()/set_input_handler()。
            // 修复前 dispatch_input 仍持有 state 的 borrow_mut，这里会重入并 panic。
            let _ = reenter.take_input_handler();
            let _ = reenter.bounds();
            DispatchEventResult::default()
        }));

        window.dispatch_input(PlatformInput::KeyDown(rgpui::KeyDownEvent {
            keystroke: rgpui::Keystroke {
                key: "down".into(),
                ..Default::default()
            },
            is_held: false,
            prefer_character_input: false,
        }));
    }

    #[test]
    fn resize_callback_can_reenter_window_methods() {
        let window = test_window();
        let mut reenter = window.clone();
        window.on_resize(Box::new(move |_, _| {
            let _ = reenter.take_input_handler();
        }));

        window.dispatch_resize(rgpui::size(rgpui::px(80.0), rgpui::px(24.0)), 1.0);
    }

    #[test]
    fn grid_dimensions_derives_cols_rows_from_cell_size() {
        // 同一像素尺寸：cell 从 10×20 变成 8×16 后，行列数必须跟着变。
        assert_eq!(grid_dimensions((800, 480), (10, 20)), (80, 24));
        assert_eq!(grid_dimensions((800, 480), (8, 16)), (100, 30));
        // 零尺寸回退到 1，避免除零。
        assert_eq!(grid_dimensions((0, 0), (0, 0)), (1, 1));
    }

    #[test]
    fn apply_terminal_resize_syncs_pixel_and_cell_size_together() {
        let window = test_window();
        assert_eq!(window.state().borrow().cell_size, (10, 20));

        // 模拟终端 resize 后 FrameSink 探测到新的 cell 尺寸 8×16、像素 800×480。
        window.apply_terminal_resize(rgpui::size(rgpui::px(800.0), rgpui::px(480.0)), 8, 16);

        let state = window.state().borrow();
        assert_eq!(state.pixel_size, (800, 480));
        // 回归点：旧路径只更新 pixel_size，cell_size 会停留在 (10,20)，
        // draw() 据此反推出 (80,24) 而非真实网格 (100,30)，帧缓冲与终端错位。
        assert_eq!(state.cell_size, (8, 16));
        assert_eq!(
            grid_dimensions(state.pixel_size, state.cell_size),
            (100, 30)
        );
        assert_eq!(state.bounds.size.width.as_f32(), 800.0);
        assert!(*state.needs_render.borrow(), "resize 后必须请求重绘");
    }

    #[test]
    fn trait_resize_preserves_current_cell_size() {
        let mut window = test_window();
        PlatformWindow::resize(
            &mut window,
            rgpui::size(rgpui::px(1200.0), rgpui::px(600.0)),
        );
        let state = window.state().borrow();
        assert_eq!(state.pixel_size, (1200, 600));
        // 内核主动改 bounds 的降级路径沿用当前 cell 尺寸，不重置为默认值。
        assert_eq!(state.cell_size, (10, 20));
        assert_eq!(
            grid_dimensions(state.pixel_size, state.cell_size),
            (120, 30)
        );
    }

    #[test]
    fn window_title_roundtrips_and_initial_title_is_read_from_titlebar() {
        let window = test_window();
        window.state().borrow_mut().title = "rgpui-tui".to_string();
        assert_eq!(PlatformWindow::get_title(&window), "rgpui-tui");

        let titlebar = rgpui::TitlebarOptions {
            title: Some("initial title".into()),
            ..Default::default()
        };
        assert_eq!(
            initial_window_title(Some(&titlebar)).as_deref(),
            Some("initial title")
        );
        assert_eq!(initial_window_title(None), None);
        assert_eq!(
            initial_window_title(Some(&rgpui::TitlebarOptions::default())),
            None
        );
    }
}
