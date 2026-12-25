//! rgpui-3d 3D 场景示例：内置 glTF 模型（`1.glb`）经 scenekit 管线渲染。
//!
//! - 桌面端：后台线程同步渲染，`Scenix3D::blocking_new` + `render`；支持拖拽旋转、
//!   滚轮缩放，空闲时相机自动环绕。
//! - Web 端：异步渲染循环，`Scenix3D::new().await` + `render_async().await`。
//!   scenekit 0.2.2 与核心窗口同为 wgpu 31，共享 WebGPU 设备，不会重复导出 wasm-bindgen 绑定。

use std::sync::{Arc, Mutex};

use rgpui::prelude::*;
use rgpui::{
    Context, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Render, RenderImage,
    ScrollDelta, ScrollWheelEvent, Window, div, img, px, rgb, v_flex,
};
use rgpui_3d::Scenix3D;
use rgpui_3d::scenekit::{self, PerspectiveCamera, SceneGraph, Vec3};

use super::StoryItem;

/// 3D 离屏渲染宽度。
const RENDER_W: u32 = 500;
/// 3D 离屏渲染高度。
const RENDER_H: u32 = 400;

/// 内置演示模型（来自 rgpui-3d 示例资源，编译期嵌入）。
const MODEL_GLB: &[u8] = include_bytes!("../../../../crates/rgpui-3d/examples/3d/1.glb");

/// 注册 3D 场景故事：桌面与 Web 均渲染同一个 glTF 场景。
pub fn stories() -> Vec<StoryItem> {
    vec![StoryItem {
        title: "glTF 场景（scenekit）",
        build: |_, cx| cx.new(|_| ThreeDStory::new()).into(),
    }]
}

/// UI 与渲染线程共享的状态。
struct Shared3d {
    /// 相机水平环绕角（弧度）。
    orbit_x: f32,
    /// 相机俯仰角（弧度）。
    orbit_y: f32,
    /// 相机距离。
    distance: f32,
    /// 是否正在拖拽。
    dragging: bool,
    /// 上一次拖拽的横坐标。
    drag_x: f32,
    /// 上一次拖拽的纵坐标。
    drag_y: f32,
    /// 最新渲染结果。
    image: Option<Arc<RenderImage>>,
    /// 模型信息（网格/材质数量）。
    info: String,
    /// 错误信息（上下文创建/加载/渲染失败）。
    error: Option<String>,
    /// 最近平均帧率。
    fps: f32,
}

impl Shared3d {
    fn new() -> Self {
        Self {
            orbit_x: 0.0,
            orbit_y: 0.35,
            distance: 15.0,
            dragging: false,
            drag_x: 0.0,
            drag_y: 0.0,
            image: None,
            info: "正在加载内置 3D 模型…".into(),
            error: None,
            fps: 0.0,
        }
    }
}

/// 安全锁定共享状态（忽略锁中毒，避免 UI 线程因渲染线程 panic 连锁崩溃）。
fn with_state<R>(shared: &Arc<Mutex<Shared3d>>, f: impl FnOnce(&mut Shared3d) -> R) -> R {
    let mut guard = match shared.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    f(&mut guard)
}

/// 把内置 glTF 资产加载并注册到 GPU 场景，返回场景图与展示信息。
fn load_scene(ctx: &mut Scenix3D) -> Result<(SceneGraph, String), String> {
    let loader = scenekit::GltfLoader::new();
    let asset = loader
        .load_bytes(MODEL_GLB, None)
        .map_err(|err| format!("内置 glTF 加载失败：{err}"))?;
    let info = format!(
        "1.glb（{} 网格, {} 材质）",
        asset.meshes.len(),
        asset.materials.len()
    );
    ctx.register_gltf_asset(&asset)
        .map_err(|err| format!("GPU 场景注册失败：{err}"))?;
    Ok((asset.scene, info))
}

/// 根据共享的轨道参数构建透视相机。
fn make_camera(orbit_x: f32, orbit_y: f32, distance: f32) -> PerspectiveCamera {
    let cam_pos = Vec3::new(
        distance * orbit_x.sin() * orbit_y.cos(),
        distance * orbit_y.sin(),
        distance * orbit_x.cos() * orbit_y.cos(),
    );
    PerspectiveCamera::new(45.0, RENDER_W as f32 / RENDER_H as f32, 0.1, 100.0)
        .position(cam_pos)
        .target(Vec3::ZERO)
}

/// 推进自动环绕并返回当前相机参数。
fn next_camera(shared: &Arc<Mutex<Shared3d>>) -> (f32, f32, f32) {
    with_state(shared, |s| {
        s.orbit_x += 0.012;
        (s.orbit_x, s.orbit_y, s.distance)
    })
}

/// 3D 场景故事视图。
pub struct ThreeDStory {
    /// 共享渲染状态。
    shared: Arc<Mutex<Shared3d>>,
    /// 是否已启动渲染循环。
    started: bool,
}

impl ThreeDStory {
    /// 创建故事视图（实际上下文在首次绘制时再创建，避免所有故事预先启动 GPU 资源）。
    pub fn new() -> Self {
        Self {
            shared: Arc::new(Mutex::new(Shared3d::new())),
            started: false,
        }
    }
}

impl Render for ThreeDStory {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Web 端由异步渲染任务通过 cx.notify() 驱动重绘，避免与动画帧重复排帧。
        #[cfg(not(target_family = "wasm"))]
        _window.request_animation_frame();
        if !self.started {
            self.started = true;
            start_renderer(cx, Arc::clone(&self.shared));
        }

        let (image, info, error, fps, orbit_x, orbit_y, distance) = with_state(&self.shared, |s| {
            (
                s.image.clone(),
                s.info.clone(),
                s.error.clone(),
                s.fps,
                s.orbit_x,
                s.orbit_y,
                s.distance,
            )
        });

        let image_area = match &image {
            Some(image) => div()
                .size(px(RENDER_W as f32))
                .h(px(RENDER_H as f32))
                .child(img(image.clone())),
            None => div()
                .size(px(RENDER_W as f32))
                .h(px(RENDER_H as f32))
                .bg(rgb(0x0f0f23))
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(0xd6dcff))
                .child(match &error {
                    Some(message) => format!("3D 场景加载失败：{message}"),
                    None => "正在初始化 3D 上下文…".into(),
                }),
        };

        let state = Arc::clone(&self.shared);
        let fps_text = if fps > 0.0 {
            format!("{fps:.0} FPS")
        } else {
            "wgpu 离屏渲染".to_string()
        };

        v_flex()
            .id("three-d-story")
            .size_full()
            .p(px(16.0))
            .gap(px(12.0))
            .child(div().text_size(px(16.0)).child("3D 场景 · rgpui-3d（scenekit）"))
            .child(div().text_size(px(12.0)).child(format!(
                "{info} · 角度 ({:.0}°, {:.0}°) · 距离 {distance:.1} · {fps_text}",
                orbit_x.to_degrees(),
                orbit_y.to_degrees()
            )))
            .when_some(error, |root, message| {
                root.child(
                    div()
                        .p(px(12.0))
                        .rounded(px(10.0))
                        .border_1()
                        .border_color(rgpui::rgba(0xff6b6b80))
                        .text_color(rgb(0xb3261e))
                        .text_size(px(12.0))
                        .child(message),
                )
            })
            .child(
                div()
                    .id("three-d-viewport")
                    .cursor_grab()
                    .rounded(px(12.0))
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, {
                        let state = Arc::clone(&state);
                        move |ev: &MouseDownEvent, _, _| {
                            with_state(&state, |s| {
                                s.dragging = true;
                                s.drag_x = ev.position.x.as_f32();
                                s.drag_y = ev.position.y.as_f32();
                            });
                        }
                    })
                    .on_mouse_up(MouseButton::Left, {
                        let state = Arc::clone(&state);
                        move |_: &MouseUpEvent, _, _| {
                            with_state(&state, |s| s.dragging = false);
                        }
                    })
                    .on_mouse_move({
                        let state = Arc::clone(&state);
                        move |ev: &MouseMoveEvent, _, _| {
                            with_state(&state, |s| {
                                if s.dragging {
                                    let dx = ev.position.x.as_f32() - s.drag_x;
                                    let dy = ev.position.y.as_f32() - s.drag_y;
                                    s.drag_x = ev.position.x.as_f32();
                                    s.drag_y = ev.position.y.as_f32();
                                    s.orbit_x += dx * 0.008;
                                    s.orbit_y = (s.orbit_y + dy * 0.008).clamp(-1.5, 1.5);
                                }
                            });
                        }
                    })
                    .on_scroll_wheel(move |ev: &ScrollWheelEvent, _, _| {
                        with_state(&state, |s| {
                            let delta = match ev.delta {
                                ScrollDelta::Pixels(d) => d.y.as_f32(),
                                ScrollDelta::Lines(d) => d.y * 20.0,
                            };
                            s.distance = (s.distance - delta * 0.05).clamp(1.0, 50.0);
                        });
                    })
                    .child(image_area),
            )
            .child(div().text_size(px(12.0)).child(
                "Scenix3D（wgpu 离屏渲染 + 回读像素）→ img(RenderImage)；拖拽旋转、滚轮缩放，空闲时自动环绕",
            ))
    }
}

#[cfg(not(target_family = "wasm"))]
fn start_renderer(_cx: &mut Context<ThreeDStory>, shared: Arc<Mutex<Shared3d>>) {
    let for_error = Arc::clone(&shared);
    match std::thread::Builder::new()
        .name("rgpui-story-3d".into())
        .stack_size(4 * 1024 * 1024)
        .spawn(move || run_native(shared))
    {
        Ok(_) => {}
        Err(err) => with_state(&for_error, |s| {
            s.error = Some(format!("启动 3D 渲染线程失败：{err}"));
        }),
    }
}

#[cfg(not(target_family = "wasm"))]
fn run_native(shared: Arc<Mutex<Shared3d>>) {
    use std::time::{Duration, Instant};

    let mut ctx = match Scenix3D::blocking_new(RENDER_W, RENDER_H) {
        Ok(ctx) => ctx,
        Err(err) => {
            with_state(&shared, |s| {
                s.error = Some(format!("创建 3D 上下文失败：{err}"));
            });
            return;
        }
    };
    let (mut scene, info) = match load_scene(&mut ctx) {
        Ok(loaded) => loaded,
        Err(message) => {
            with_state(&shared, |s| s.error = Some(message));
            return;
        }
    };
    with_state(&shared, |s| s.info = info);

    let mut frame_times: Vec<f32> = Vec::with_capacity(30);
    loop {
        let frame_start = Instant::now();
        let (orbit_x, orbit_y, distance) = next_camera(&shared);
        let camera = make_camera(orbit_x, orbit_y, distance);
        match ctx.render(&mut scene, &camera) {
            Ok(result) => {
                let render_image = Arc::new(result.into_render_image());
                with_state(&shared, |s| {
                    s.image = Some(render_image);
                    s.error = None;
                });
            }
            Err(err) => {
                with_state(&shared, |s| s.error = Some(format!("3D 渲染失败：{err}")));
            }
        }

        let elapsed = frame_start.elapsed().as_secs_f32();
        frame_times.push(elapsed);
        if frame_times.len() > 30 {
            frame_times.remove(0);
        }
        let avg_fps = frame_times.len() as f32 / frame_times.iter().sum::<f32>();
        with_state(&shared, |s| s.fps = avg_fps);

        let target = Duration::from_millis(33);
        let spent = frame_start.elapsed();
        if spent < target {
            std::thread::sleep(target - spent);
        }
    }
}

#[cfg(target_family = "wasm")]
fn start_renderer(cx: &mut Context<ThreeDStory>, shared: Arc<Mutex<Shared3d>>) {
    use std::time::Duration;

    cx.spawn(async move |this, cx| {
        let mut ctx = match Scenix3D::new(RENDER_W, RENDER_H).await {
            Ok(ctx) => ctx,
            Err(err) => {
                with_state(&shared, |s| {
                    s.error = Some(format!("创建 3D 上下文失败：{err}"));
                });
                return;
            }
        };
        let (mut scene, info) = match load_scene(&mut ctx) {
            Ok(loaded) => loaded,
            Err(message) => {
                with_state(&shared, |s| s.error = Some(message));
                return;
            }
        };
        with_state(&shared, |s| s.info = info);

        loop {
            let (orbit_x, orbit_y, distance) = next_camera(&shared);
            let camera = make_camera(orbit_x, orbit_y, distance);
            match ctx.render_async(&mut scene, &camera).await {
                Ok(result) => {
                    let render_image = Arc::new(result.into_render_image());
                    with_state(&shared, |s| {
                        s.image = Some(render_image);
                        s.error = None;
                    });
                }
                Err(err) => {
                    with_state(&shared, |s| s.error = Some(format!("3D 渲染失败：{err}")));
                }
            }
            if this.update(cx, |_, cx| cx.notify()).is_err() {
                break;
            }
            cx.background_executor()
                .timer(Duration::from_millis(33))
                .await;
        }
    })
    .detach();
}
