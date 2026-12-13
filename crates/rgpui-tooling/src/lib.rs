//! rgpui 的 agent 自检工具底座。
//!
//! 借鉴 rune 的思路，但只取对自己有用的部分：**具名场景**（每个状态一个场景）、
//! **同一套无头渲染器**（与真实窗口共用 Scene → GPU 路径）和 **结构化输出**
//! （PNG + 元素树 JSON）。这里没有虚拟时钟的完整实现，只有确定性的调度器时钟
//! 步进；动画若直接读 `Instant::now()` 仍不保证逐像素可复现。
//!
//! 两个有意的选择：截图固定 DPR 2（与 `TestWindow::render_to_image` 一致）；
//! 文本走 `CosmicTextSystem` 而不是 `current_platform(true)`，因为后者在
//! Windows 上刻意不初始化 DirectWrite，会让无头截图整段丢字。代价是字体依赖
//! 本机字库，跨机器做像素基线时还需要固定字体集。
//!
//! 应用侧只需要提供一个 [`SceneRegistry`]，再调用 [`cli_main`]：
//!
//! ```text
//! fn main() -> anyhow::Result<()> {
//!     let mut scenes = rgpui_tooling::SceneRegistry::new();
//!     scenes.register(rgpui_tooling::Scene {
//!         name: "hello",
//!         description: "最简单的文本场景",
//!         build: |_window, _app| div().size_full().bg(rgb(0xffffff)).into_any_element(),
//!     })?;
//!     rgpui_tooling::cli_main(scenes)
//! }
//! ```

use anyhow::{Result, anyhow, bail};
use image::RgbaImage;
use rgpui::{
    AnyElement, AnyWindowHandle, App, AppContext, Context, DevicePixels, HeadlessAppContext,
    IntoElement, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point, Render, ScrollDelta,
    ScrollWheelEvent, Size, Window, point, px, size,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::HashMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

pub use rgpui_wgpu::WgpuHeadlessRenderer;

/// 固定 60 FPS 的调度器步长，用于 `--at` 的确定性推进。
const FRAME_STEP: Duration = Duration::from_micros(16_667);
/// `--at` 的上限，防止手误写出几小时的长循环。
const MAX_SCENE_SECONDS: f64 = 60.0;
/// 限制 DPR 2 下的无头纹理大小，避免 CLI 尺寸导致大额显存/内存分配。
const MAX_WINDOW_DIMENSION: u32 = 4096;
const MAX_WINDOW_PIXELS: u64 = 4_194_304;
/// 限制脚本解析和执行的总工作量。
const MAX_SCRIPT_BYTES: u64 = 1_048_576;
const MAX_SCRIPT_EVENTS: usize = 1_000;
const MAX_SCRIPT_TEXT_CHARS: usize = 16_384;
const MAX_DRAG_STEPS: usize = 120;
const MAX_TOTAL_VIRTUAL_FRAMES: u32 = 3_600;
/// 无头测试窗口的 DPR；与 `TestWindow::render_to_image` 保持一致。
const HEADLESS_DPR: f32 = 2.0;

/// 一个具名状态快照。与 rune 的 scenes 对应：同一个 build 可以在无头截图、
/// 元素树 dump 和未来的交互脚本里复用。
pub struct Scene {
    /// 稳定名称，CLI 用 `--scene <name>` 选择。
    pub name: &'static str,
    /// 一行说明，会出现在 `--list` 输出里。
    pub description: &'static str,
    /// 直接构造根元素。返回 `AnyElement` 而不是 `AnyView`，避免额外包一层 view
    /// 导致 `size_full()` 拿到 0 宽度（文本被挤成竖排）。
    pub build: fn(&mut Window, &mut App) -> AnyElement,
}

/// 具名场景注册表。名字唯一，注册重复名字直接报错。
#[derive(Default)]
pub struct SceneRegistry {
    scenes: Vec<Scene>,
}

impl SceneRegistry {
    /// 空注册表。
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册一个场景；同名场景视为应用侧缺陷，直接拒绝。
    pub fn register(&mut self, scene: Scene) -> Result<()> {
        if self.scenes.iter().any(|known| known.name == scene.name) {
            bail!("场景名 '{}' 重复注册", scene.name);
        }
        self.scenes.push(scene);
        Ok(())
    }

    /// 按名字查找场景。
    pub fn get(&self, name: &str) -> Option<&Scene> {
        self.scenes.iter().find(|scene| scene.name == name)
    }

    /// 全部场景名，顺序即注册顺序。
    pub fn names(&self) -> Vec<&'static str> {
        self.scenes.iter().map(|scene| scene.name).collect()
    }

    /// 场景数量。
    pub fn len(&self) -> usize {
        self.scenes.len()
    }

    /// 注册表是否为空。
    pub fn is_empty(&self) -> bool {
        self.scenes.is_empty()
    }

    ///  humans 可读的场景列表。
    pub fn describe(&self) -> String {
        let mut out = String::new();
        for scene in &self.scenes {
            out.push_str(&format!("  {:<24} {}\n", scene.name, scene.description));
        }
        out
    }
}

/// 把场景构建函数装进一个 `Render` 实体，作为窗口根。
struct SceneRoot {
    build: fn(&mut Window, &mut App) -> AnyElement,
}

impl Render for SceneRoot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        (self.build)(window, cx)
    }
}

/// CLI 参数。项目里没有 clap，手写解析保持依赖面最小。
#[derive(Debug, Clone, PartialEq)]
pub struct RunOptions {
    /// 场景名；空表示注册表只有一个场景时自动选用。
    pub scene: String,
    /// `--snap <path>`：写出 RGBA 截图（PNG）。
    pub snap: Option<PathBuf>,
    /// `--tree <path>`：写出元素树 / a11y 树 JSON。
    pub tree: Option<PathBuf>,
    /// `--script <path>`：截图前注入 JSON 输入事件。
    pub script: Option<PathBuf>,
    /// `--trace <path>`：写出虚拟时钟时间锚点 JSONL。
    pub trace: Option<PathBuf>,
    /// 逻辑窗口宽度（CSS px）。
    pub width: u32,
    /// 逻辑窗口高度（CSS px）。
    pub height: u32,
    /// 截图前推进的调度器时间（秒）。
    pub at_seconds: f64,
    /// 只列出场景。
    pub list: bool,
    /// 打印用法。
    pub help: bool,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            scene: String::new(),
            snap: None,
            tree: None,
            script: None,
            trace: None,
            width: 800,
            height: 600,
            at_seconds: 0.0,
            list: false,
            help: false,
        }
    }
}

impl RunOptions {
    /// 解析参数；未知参数与缺少值都直接报错，避免 agent 静默跑错场景。
    pub fn parse(args: &[String]) -> Result<Self> {
        let mut options = Self::default();
        let mut index = 0usize;
        while index < args.len() {
            let flag = args[index].as_str();
            match flag {
                "--scene" => {
                    options.scene = take_value(args, &mut index, flag)?;
                }
                "--snap" => {
                    options.snap = Some(PathBuf::from(take_value(args, &mut index, flag)?));
                }
                "--tree" => {
                    options.tree = Some(PathBuf::from(take_value(args, &mut index, flag)?));
                }
                "--script" => {
                    options.script = Some(PathBuf::from(take_value(args, &mut index, flag)?));
                }
                "--trace" => {
                    options.trace = Some(PathBuf::from(take_value(args, &mut index, flag)?));
                }
                "--width" => {
                    let raw = take_value(args, &mut index, flag)?;
                    options.width = raw
                        .parse()
                        .map_err(|_| anyhow!("--width 需要正整数，收到 '{raw}'"))?;
                }
                "--height" => {
                    let raw = take_value(args, &mut index, flag)?;
                    options.height = raw
                        .parse()
                        .map_err(|_| anyhow!("--height 需要正整数，收到 '{raw}'"))?;
                }
                "--at" => {
                    let raw = take_value(args, &mut index, flag)?;
                    let seconds: f64 = raw
                        .parse()
                        .map_err(|_| anyhow!("--at 需要秒数，收到 '{raw}'"))?;
                    if !seconds.is_finite() || seconds < 0.0 {
                        bail!("--at 必须是有限非负数，收到 '{raw}'");
                    }
                    options.at_seconds = seconds;
                }
                "--list" => {
                    options.list = true;
                    index += 1;
                }
                "--help" | "-h" => {
                    options.help = true;
                    index += 1;
                }
                other => bail!("未知参数 '{other}'，用 --help 查看用法"),
            }
        }
        options.validate_size()?;
        if options.at_seconds > MAX_SCENE_SECONDS {
            bail!("--at 上限为 {MAX_SCENE_SECONDS} 秒");
        }
        Ok(options)
    }

    fn validate_size(&self) -> Result<()> {
        if self.width == 0 || self.height == 0 {
            bail!("窗口尺寸必须大于 0");
        }
        if self.width > MAX_WINDOW_DIMENSION || self.height > MAX_WINDOW_DIMENSION {
            bail!("窗口宽高不能超过 {MAX_WINDOW_DIMENSION} 像素");
        }
        let pixels = u64::from(self.width) * u64::from(self.height);
        if pixels > MAX_WINDOW_PIXELS {
            bail!("窗口总像素不能超过 {MAX_WINDOW_PIXELS}");
        }
        Ok(())
    }
}

fn take_value(args: &[String], index: &mut usize, flag: &str) -> Result<String> {
    let next = index.checked_add(1).and_then(|i| args.get(i));
    match next {
        Some(value) => {
            *index += 2;
            Ok(value.clone())
        }
        None => bail!("{flag} 缺少参数"),
    }
}

/// 脚本里的一条输入事件。JSON 用 `type` 区分：
///
/// ```json
/// [
///   { "type": "click", "x": 120, "y": 40 },
///   { "type": "click_key", "key": "increment" },
///   { "type": "wheel", "x": 60, "y": 40, "dx": 0, "dy": -40 },
///   { "type": "wheel_key", "key": "scroll-area", "dx": 0, "dy": -40 },
///   { "type": "drag", "x": 40, "y": 20, "dx": 30, "dy": 0 },
///   { "type": "drag_key", "key": "slider", "dx": 30, "dy": 0, "steps": 12 },
///   { "type": "wait", "seconds": 0.25 },
///   { "type": "key", "key": "Enter" },
///   { "type": "text", "text": "hello" }
/// ]
/// ```
///
/// `click_key` / `wheel_key` / `drag_key` 用元素 `.id("...")` 的名字查 inspector
/// 树，取 bounds 中心。滚轮增量用像素而非行数，保证跨平台与跨 DPI 的脚本可复现。
/// `drag` 会先把指针移到起点，再按下、缓动移动 `steps` 步、释放；每一步都推进
/// 虚拟时钟并把时间记入 trace，因此拖拽轨迹可复现。`wait` 按固定帧步推进同一个
/// 虚拟时钟，不会读取墙钟。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ScriptEvent {
    /// 在逻辑坐标处点击。
    Click { x: f32, y: f32 },
    /// 按元素 key 点击（从 inspector 树解析 bounds）。
    ClickKey { key: String },
    /// 移动鼠标到逻辑坐标。
    Move { x: f32, y: f32 },
    /// 原地推进虚拟时钟（秒），用于验证定时器与动画中间态。
    Wait { seconds: f64 },
    /// 在逻辑坐标处以像素增量滚动。
    Wheel { x: f32, y: f32, dx: f32, dy: f32 },
    /// 按元素 key 定位后以像素增量滚动。
    WheelKey { key: String, dx: f32, dy: f32 },
    /// 从逻辑坐标拖拽，增量用像素；`steps` 默认 8，`dur` 默认 0.3 秒。
    Drag {
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
        #[serde(default = "default_drag_steps")]
        steps: usize,
        #[serde(default = "default_drag_duration")]
        dur: f64,
    },
    /// 按元素 key 定位后拖拽，参数同 `drag`。
    DragKey {
        key: String,
        dx: f32,
        dy: f32,
        #[serde(default = "default_drag_steps")]
        steps: usize,
        #[serde(default = "default_drag_duration")]
        dur: f64,
    },
    /// 按下并释放一个按键，键名用 rgpui 的 keystroke 语法（如 `Enter`、`cmd-s`）。
    Key { key: String },
    /// 逐字符输入文本。
    Text { text: String },
}

fn default_drag_steps() -> usize {
    8
}

fn default_drag_duration() -> f64 {
    0.3
}

/// 读取 JSON 输入脚本。
pub fn load_script(path: &Path) -> Result<Vec<ScriptEvent>> {
    let file = fs::File::open(path)
        .map_err(|error| anyhow!("读取脚本 '{}' 失败: {error}", path.display()))?;
    let mut raw = String::new();
    file.take(MAX_SCRIPT_BYTES + 1)
        .read_to_string(&mut raw)
        .map_err(|error| anyhow!("读取脚本 '{}' 失败: {error}", path.display()))?;
    if raw.len() as u64 > MAX_SCRIPT_BYTES {
        bail!("脚本 '{}' 超过 {MAX_SCRIPT_BYTES} 字节", path.display());
    }
    let events: Vec<ScriptEvent> = serde_json::from_str(&raw)
        .map_err(|error| anyhow!("解析脚本 '{}' 失败: {error}", path.display()))?;
    validate_script(&events)?;
    Ok(events)
}

fn validate_script(events: &[ScriptEvent]) -> Result<()> {
    if events.len() > MAX_SCRIPT_EVENTS {
        bail!("脚本事件数不能超过 {MAX_SCRIPT_EVENTS}");
    }
    for event in events {
        match event {
            ScriptEvent::Drag { steps, .. } | ScriptEvent::DragKey { steps, .. }
                if *steps > MAX_DRAG_STEPS =>
            {
                bail!("拖拽 steps 不能超过 {MAX_DRAG_STEPS}");
            }
            ScriptEvent::Text { text } if text.chars().count() > MAX_SCRIPT_TEXT_CHARS => {
                bail!("单个 text 事件不能超过 {MAX_SCRIPT_TEXT_CHARS} 个字符");
            }
            _ => {}
        }
    }
    Ok(())
}

/// 时间锚点：虚拟时钟下的一次可观测事件，写成 JSONL 后 agent 可以逐帧对齐截图。
#[derive(Debug, Clone, Serialize)]
pub struct TraceEntry {
    /// 调度器帧序号，从 0 开始；每次推进固定步长 +1。
    pub frame: u32,
    /// 虚拟时钟毫秒（由帧序号乘固定步长算出，与真实时间无关）。
    pub time_ms: f64,
    /// 事件类型：`scene` / `tick` / `input` / `capture`。
    pub kind: &'static str,
    /// 事件来源：场景名，输入事件用 `script` 标记。
    pub scene: &'static str,
    /// 事件细节（场景尺寸、输入事件、命中的元素边界等）。
    pub detail: Value,
}

/// 虚拟时钟时间锚点收集器。
///
/// 帧号而非 `Instant::now()` 决定时间戳，所以同脚本重跑得到完全一致的 JSONL。
#[derive(Debug, Default)]
pub struct TraceRecorder {
    frame: u32,
    entries: Vec<TraceEntry>,
}

impl TraceRecorder {
    /// 当前帧序号。
    pub fn frame(&self) -> u32 {
        self.frame
    }

    /// 已记录的锚点。
    pub fn entries(&self) -> &[TraceEntry] {
        &self.entries
    }

    fn push(&mut self, scene: &'static str, kind: &'static str, detail: Value) {
        self.entries.push(TraceEntry {
            frame: self.frame,
            // 毫秒保留 3 位，避免 50.001000000000005 这类浮点噪声混进 JSONL。
            time_ms: (self.frame as f64 * FRAME_STEP.as_secs_f64() * 1_000_000.0).round() / 1000.0,
            kind,
            scene,
            detail,
        });
    }

    fn advance(&mut self) -> Result<()> {
        if self.frame >= MAX_TOTAL_VIRTUAL_FRAMES {
            bail!("虚拟帧数不能超过 {MAX_TOTAL_VIRTUAL_FRAMES}");
        }
        self.frame += 1;
        Ok(())
    }
}

fn needs_element_bounds(events: &[ScriptEvent]) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            ScriptEvent::ClickKey { .. }
                | ScriptEvent::WheelKey { .. }
                | ScriptEvent::DragKey { .. }
        )
    })
}

/// 从检查器树里取 `label -> [x, y, w, h]`，供 `click_key` 定位。
fn capture_element_bounds(
    cx: &mut HeadlessAppContext,
    handle: AnyWindowHandle,
) -> Result<HashMap<String, [f32; 4]>> {
    // 用工具链自己的边界记录：prepaint 当场取 hitbox bounds，不依赖 inspector
    // 的树映射（后者在无头 retained 帧里可能拿到旧布局的 0 宽度）。
    cx.update_window(handle, |_, window, app| {
        window.start_element_bounds_recording();
        // 无头窗口的 refresh-draw 会把内容尺寸归零，重新 resize 回当前视口，
        // 否则记录到的是 0 宽度布局（文字竖排、按钮 bounds 错位）。
        let size = window.viewport_size();
        window.resize(size);
        let _ = window.draw(app);
    })?;
    let bounds = cx
        .update_window(handle, |_, window, _app| window.take_element_bounds())?
        .ok_or_else(|| anyhow!("元素边界记录未启动"))?;
    Ok(bounds
        .into_iter()
        .map(|(key, bounds)| (key, bounds_array(&bounds)))
        .collect())
}

fn bounds_array(bounds: &rgpui::Bounds<Pixels>) -> [f32; 4] {
    [
        bounds.origin.x.as_f32(),
        bounds.origin.y.as_f32(),
        bounds.size.width.as_f32(),
        bounds.size.height.as_f32(),
    ]
}

fn dispatch_input(
    cx: &mut HeadlessAppContext,
    handle: AnyWindowHandle,
    input: PlatformInput,
) -> Result<()> {
    cx.update_window(handle, |_, window, app| {
        let _ = window.dispatch_event(input, app);
    })?;
    Ok(())
}

fn dispatch_click(
    cx: &mut HeadlessAppContext,
    handle: AnyWindowHandle,
    at: Point<Pixels>,
) -> Result<()> {
    dispatch_input(
        cx,
        handle,
        PlatformInput::MouseDown(MouseDownEvent {
            position: at,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 1,
            first_mouse: false,
        }),
    )?;
    dispatch_input(
        cx,
        handle,
        PlatformInput::MouseUp(MouseUpEvent {
            position: at,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 1,
        }),
    )
}

fn dispatch_wheel(
    cx: &mut HeadlessAppContext,
    handle: AnyWindowHandle,
    at: Point<Pixels>,
    dx: f32,
    dy: f32,
) -> Result<()> {
    dispatch_input(
        cx,
        handle,
        PlatformInput::ScrollWheel(ScrollWheelEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
            ..Default::default()
        }),
    )
}

fn dispatch_key(
    cx: &mut HeadlessAppContext,
    handle: AnyWindowHandle,
    keystroke: Keystroke,
) -> Result<()> {
    dispatch_input(
        cx,
        handle,
        PlatformInput::KeyDown(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        }),
    )?;
    dispatch_input(cx, handle, PlatformInput::KeyUp(KeyUpEvent { keystroke }))
}

/// 让输入真正落到窗口上：跑空调度器、重绘一帧，并把 trace 的虚拟帧号 +1。
fn finish_input_step(
    cx: &mut HeadlessAppContext,
    handle: AnyWindowHandle,
    trace: &mut TraceRecorder,
) -> Result<()> {
    trace.advance()?;
    cx.run_until_parked();
    cx.update_window(handle, |_, window, app| {
        let _ = window.draw(app);
    })?;
    Ok(())
}

/// 按固定帧步推进虚拟时钟，和 `--at` 走同一套确定性口径。
fn advance_virtual_seconds(
    cx: &mut HeadlessAppContext,
    seconds: f64,
    trace: &mut TraceRecorder,
) -> Result<()> {
    if !seconds.is_finite() || seconds < 0.0 || seconds > MAX_SCENE_SECONDS {
        bail!("wait 的 seconds 必须是 0 到 {MAX_SCENE_SECONDS} 秒之间的有限数，收到 '{seconds}'");
    }
    let total_micros = (seconds * 1_000_000.0).round() as u64;
    let steps = total_micros.div_ceil(FRAME_STEP.as_micros() as u64);
    if steps > u64::from(MAX_TOTAL_VIRTUAL_FRAMES.saturating_sub(trace.frame())) {
        bail!("虚拟帧数不能超过 {MAX_TOTAL_VIRTUAL_FRAMES}");
    }
    for _ in 0..steps {
        trace.advance()?;
        cx.advance_clock(FRAME_STEP);
        cx.run_until_parked();
        trace.push("script", "tick", serde_json::json!({}));
    }
    Ok(())
}

/// 合成一次拖拽：move → down → N 步缓动 move → up。
///
/// 每一步之间推进虚拟时钟并重绘，避免把整段手势压进同一帧；`dur` 用秒，
/// 为零时只推进输入帧、不推进时钟，方便极端边界测试。
fn dispatch_drag(
    cx: &mut HeadlessAppContext,
    handle: AnyWindowHandle,
    start: Point<Pixels>,
    dx: f32,
    dy: f32,
    steps: usize,
    dur: f64,
    trace: &mut TraceRecorder,
) -> Result<()> {
    if steps == 0 {
        bail!("拖拽的 steps 必须大于 0");
    }
    if steps > MAX_DRAG_STEPS {
        bail!("拖拽 steps 不能超过 {MAX_DRAG_STEPS}");
    }
    if !dur.is_finite() || dur < 0.0 || dur > MAX_SCENE_SECONDS {
        bail!("拖拽的 dur 必须是 0 到 {MAX_SCENE_SECONDS} 秒之间的有限数，收到 '{dur}'");
    }

    let start_x = start.x.as_f32();
    let start_y = start.y.as_f32();
    let end = point(px(start_x + dx), px(start_y + dy));

    trace.push(
        "script",
        "input",
        serde_json::json!({ "gesture": "drag_move", "phase": "start", "x": start_x, "y": start_y }),
    );
    dispatch_input(
        cx,
        handle,
        PlatformInput::MouseMove(MouseMoveEvent {
            position: start,
            modifiers: Modifiers::none(),
            pressed_button: None,
        }),
    )?;
    finish_input_step(cx, handle, trace)?;

    trace.push(
        "script",
        "input",
        serde_json::json!({ "gesture": "drag_down", "x": start_x, "y": start_y }),
    );
    dispatch_input(
        cx,
        handle,
        PlatformInput::MouseDown(MouseDownEvent {
            position: start,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 1,
            first_mouse: false,
        }),
    )?;
    finish_input_step(cx, handle, trace)?;

    let step_clock = Duration::from_secs_f64(dur / steps as f64);
    for index in 1..=steps {
        if step_clock > Duration::ZERO {
            cx.advance_clock(step_clock);
        }
        let t = index as f32 / steps as f32;
        // smoothstep：起停平缓，和 rune 的 eased_input 使用同一条曲线。
        let eased = t * t * (3.0 - 2.0 * t);
        let at = point(px(start_x + dx * eased), px(start_y + dy * eased));
        trace.push(
            "script",
            "input",
            serde_json::json!({
                "gesture": "drag_move",
                "step": index,
                "steps": steps,
                "x": at.x.as_f32(),
                "y": at.y.as_f32(),
            }),
        );
        dispatch_input(
            cx,
            handle,
            PlatformInput::MouseMove(MouseMoveEvent {
                position: at,
                modifiers: Modifiers::none(),
                pressed_button: Some(MouseButton::Left),
            }),
        )?;
        finish_input_step(cx, handle, trace)?;
    }

    trace.push(
        "script",
        "input",
        serde_json::json!({
            "gesture": "drag_up",
            "x": end.x.as_f32(),
            "y": end.y.as_f32(),
        }),
    );
    dispatch_input(
        cx,
        handle,
        PlatformInput::MouseUp(MouseUpEvent {
            position: end,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 1,
        }),
    )?;
    finish_input_step(cx, handle, trace)?;
    Ok(())
}

/// 按脚本注入输入，每条事件之间让调度器跑空并重绘一帧。
pub fn apply_script(
    cx: &mut HeadlessAppContext,
    handle: AnyWindowHandle,
    events: &[ScriptEvent],
    bounds_by_key: &HashMap<String, [f32; 4]>,
    trace: &mut TraceRecorder,
) -> Result<()> {
    validate_script(events)?;
    for event in events {
        let Value::Object(mut detail) = serde_json::to_value(event)? else {
            bail!("输入事件应序列化为 JSON 对象");
        };
        if let ScriptEvent::ClickKey { key }
        | ScriptEvent::WheelKey { key, .. }
        | ScriptEvent::DragKey { key, .. } = event
            && let Some(bounds) = bounds_by_key.get(key)
        {
            detail.insert("bounds".into(), serde_json::json!(bounds));
        }
        trace.push("script", "input", Value::Object(detail));
        match event {
            ScriptEvent::Click { x, y } => {
                dispatch_click(cx, handle, point(px(*x), px(*y)))?;
            }
            ScriptEvent::ClickKey { key } => {
                let bounds = bounds_by_key
                    .get(key)
                    .ok_or_else(|| anyhow!("脚本点击的元素 '{key}' 不在检查器树里"))?;
                let center = point(
                    px(bounds[0] + bounds[2] / 2.0),
                    px(bounds[1] + bounds[3] / 2.0),
                );
                dispatch_click(cx, handle, center)?;
            }
            ScriptEvent::Move { x, y } => {
                dispatch_input(
                    cx,
                    handle,
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: point(px(*x), px(*y)),
                        modifiers: Modifiers::none(),
                        pressed_button: None,
                    }),
                )?;
            }
            ScriptEvent::Wait { seconds } => {
                advance_virtual_seconds(cx, *seconds, trace)?;
                finish_input_step(cx, handle, trace)?;
                continue;
            }
            ScriptEvent::Wheel { x, y, dx, dy } => {
                dispatch_wheel(cx, handle, point(px(*x), px(*y)), *dx, *dy)?;
            }
            ScriptEvent::WheelKey { key, dx, dy } => {
                let bounds = bounds_by_key
                    .get(key)
                    .ok_or_else(|| anyhow!("脚本滚动的元素 '{key}' 不在检查器树里"))?;
                let center = point(
                    px(bounds[0] + bounds[2] / 2.0),
                    px(bounds[1] + bounds[3] / 2.0),
                );
                dispatch_wheel(cx, handle, center, *dx, *dy)?;
            }
            ScriptEvent::Drag {
                x,
                y,
                dx,
                dy,
                steps,
                dur,
            } => {
                dispatch_drag(
                    cx,
                    handle,
                    point(px(*x), px(*y)),
                    *dx,
                    *dy,
                    *steps,
                    *dur,
                    trace,
                )?;
                continue;
            }
            ScriptEvent::DragKey {
                key,
                dx,
                dy,
                steps,
                dur,
            } => {
                let bounds = bounds_by_key
                    .get(key)
                    .ok_or_else(|| anyhow!("脚本拖拽的元素 '{key}' 不在检查器树里"))?;
                let center = point(
                    px(bounds[0] + bounds[2] / 2.0),
                    px(bounds[1] + bounds[3] / 2.0),
                );
                dispatch_drag(cx, handle, center, *dx, *dy, *steps, *dur, trace)?;
                continue;
            }
            ScriptEvent::Key { key } => {
                let keystroke = Keystroke::parse(key)
                    .map_err(|error| anyhow!("非法 keystroke '{key}': {error:?}"))?;
                dispatch_key(cx, handle, keystroke)?;
            }
            ScriptEvent::Text { text } => {
                for ch in text.chars() {
                    let ch = ch.to_string();
                    dispatch_key(
                        cx,
                        handle,
                        Keystroke {
                            modifiers: Modifiers::none(),
                            key: ch.clone(),
                            key_char: Some(ch),
                        },
                    )?;
                }
            }
        }
        finish_input_step(cx, handle, trace)?;
    }
    Ok(())
}

/// CLI 用法文本。
pub fn usage() -> &'static str {
    "\
用法: scene_tool_demo [选项]\n\
  --scene <name>   选择具名场景（注册表只有一个场景时可省略）\n\
  --snap <path>    渲染 PNG 到指定路径\n\
  --tree <path>    导出检查器元素树与 a11y 树 JSON\n\
  --script <path>  注入 JSON 输入脚本（click/click_key/move/wait/wheel/wheel_key/drag/drag_key/key/text）\n\
  --trace <path>   写出虚拟时钟时间锚点 JSONL\n\
  --width <px>     逻辑窗口宽度，默认 800\n\
  --height <px>    逻辑窗口高度，默认 600\n\
  --at <seconds>   截图前推进调度器时间，默认 0\n\
  --list           列出全部场景\n\
  --help           显示本帮助"
}

/// 一次无头运行的结构化结果。截图单独返回，避免把像素塞进 JSON。
#[derive(Debug, Serialize)]
pub struct RunOutput {
    /// 实际运行的场景名。
    pub scene: String,
    /// 请求的逻辑尺寸。
    pub size: SizeJson,
    /// 实际 PNG 像素尺寸（DPR 2）。
    pub image_size: SizeJson,
    /// 推进的时间。
    pub at_seconds: f64,
    /// 检查器树（打开 inspector 后采集）。
    pub inspector: Option<Value>,
    /// a11y 树，原样解析为 JSON。
    pub a11y: Option<Value>,
    /// 虚拟时钟时间锚点（与帧截图按 frame 对齐）。
    pub trace: Vec<TraceEntry>,
}

/// JSON 里的宽高。
#[derive(Debug, Clone, Serialize)]
pub struct SizeJson {
    /// 宽。
    pub width: u32,
    /// 高。
    pub height: u32,
}

/// 两张 RGBA 图的比对结果。
#[derive(Debug, Clone, Serialize)]
pub struct PixelDiff {
    /// 期望图尺寸。
    pub expected: SizeJson,
    /// 实际图尺寸。
    pub actual: SizeJson,
    /// 尺寸是否一致。
    pub same_size: bool,
    /// 超出容差的像素数。
    pub different_pixels: u64,
    /// 单通道最大差值。
    pub max_channel_delta: u8,
    /// 允许的单通道差值。
    pub tolerance: u8,
    /// 是否通过。
    pub passed: bool,
}

impl PixelDiff {
    /// 一行可读结论，测试失败时直接打出来。
    pub fn summary(&self) -> String {
        if !self.same_size {
            return format!(
                "尺寸不一致: 期望 {}x{}，实际 {}x{}",
                self.expected.width, self.expected.height, self.actual.width, self.actual.height
            );
        }
        format!(
            "{} / {} 像素超出容差（max delta {} > {}）",
            self.different_pixels,
            u64::from(self.expected.width) * u64::from(self.expected.height),
            self.max_channel_delta,
            self.tolerance
        )
    }
}

/// 逐像素比较两张 RGBA 图。`tolerance` 是单通道允许的最大差值。
///
/// 尺寸不一致直接判失败；否则统计每个通道差值都超过容差的像素数。
pub fn compare_rgba(expected: &RgbaImage, actual: &RgbaImage, tolerance: u8) -> PixelDiff {
    let same_size = expected.dimensions() == actual.dimensions();
    let mut different_pixels = 0u64;
    let mut max_channel_delta = 0u8;
    if same_size {
        for (expected_pixel, actual_pixel) in expected.pixels().zip(actual.pixels()) {
            let mut pixel_differs = false;
            for (expected_channel, actual_channel) in
                expected_pixel.0.iter().zip(actual_pixel.0.iter())
            {
                let delta = expected_channel.abs_diff(*actual_channel);
                max_channel_delta = max_channel_delta.max(delta);
                if delta > tolerance {
                    pixel_differs = true;
                }
            }
            if pixel_differs {
                different_pixels += 1;
            }
        }
    }
    PixelDiff {
        expected: SizeJson {
            width: expected.width(),
            height: expected.height(),
        },
        actual: SizeJson {
            width: actual.width(),
            height: actual.height(),
        },
        same_size,
        different_pixels,
        max_channel_delta,
        tolerance,
        passed: same_size && different_pixels == 0,
    }
}

/// 生成差异图：相同像素压暗，超出容差的像素标红，便于人眼定位。
pub fn diff_image(expected: &RgbaImage, actual: &RgbaImage, tolerance: u8) -> RgbaImage {
    let width = expected.width().max(actual.width());
    let height = expected.height().max(actual.height());
    let mut output = RgbaImage::new(width, height);
    for y in 0..height {
        for x in 0..width {
            let expected_pixel = expected.get_pixel_checked(x, y);
            let actual_pixel = actual.get_pixel_checked(x, y);
            let color = match (expected_pixel, actual_pixel) {
                (Some(expected_pixel), Some(actual_pixel)) => {
                    let differs = expected_pixel.0.iter().zip(actual_pixel.0.iter()).any(
                        |(expected_channel, actual_channel)| {
                            expected_channel.abs_diff(*actual_channel) > tolerance
                        },
                    );
                    if differs {
                        image::Rgba([255, 0, 0, 255])
                    } else {
                        let [r, g, b, _] = expected_pixel.0;
                        image::Rgba([r / 3, g / 3, b / 3, 255])
                    }
                }
                _ => image::Rgba([255, 0, 255, 255]),
            };
            output.put_pixel(x, y, color);
        }
    }
    output
}

/// 在无头上下文中运行一个场景，返回结构化结果与 RGBA 截图。
///
/// 渲染走的是 `WgpuHeadlessRenderer`，与真实窗口共用 `Scene` 编码和 shader；
/// 文本走平台真实 text system，避免假字体导致布局偏移。
pub fn run(registry: &SceneRegistry, options: &RunOptions) -> Result<(RunOutput, RgbaImage)> {
    options.validate_size()?;
    if !options.at_seconds.is_finite()
        || options.at_seconds < 0.0
        || options.at_seconds > MAX_SCENE_SECONDS
    {
        bail!("--at 必须是 0 到 {MAX_SCENE_SECONDS} 秒之间的有限数");
    }
    let scene = match registry.get(&options.scene) {
        Some(scene) => scene,
        None if options.scene.is_empty() && registry.len() == 1 => registry
            .get(registry.names()[0])
            .ok_or_else(|| anyhow!("注册表为空"))?,
        None => bail!(
            "找不到场景 '{}'，可用场景:\n{}",
            options.scene,
            registry.describe()
        ),
    };

    let script_events = options
        .script
        .as_ref()
        .map(|path| load_script(path))
        .transpose()?;
    let mut trace = TraceRecorder::default();
    trace.push(
        scene.name,
        "scene",
        serde_json::json!({ "width": options.width, "height": options.height }),
    );
    let logical_size = size(px(options.width as f32), px(options.height as f32));
    let device_size: Size<DevicePixels> = logical_size.to_device_pixels(HEADLESS_DPR);
    // Windows 的 `current_platform(true)` 刻意不初始化 DirectWrite，文字会整段消失；
    // 用 wgpu 自带的 CosmicTextSystem 读系统字体，保证无头截图里文字可见。
    let text_system = Arc::new(rgpui_wgpu::CosmicTextSystem::new("fallback"));
    // 渲染器初始化失败必须带根因暴露。原先这里的 `.ok()` 把错误吞成 `None`，
    // 无可用 GPU / 驱动缺失时最终只报泛泛的 "no HeadlessRenderer configured"，
    // 掩盖真正原因——与 A2 收据 / S10「失败不得伪装成通过」的口径冲突。
    let renderer = WgpuHeadlessRenderer::new(device_size).map_err(|err| {
        anyhow!(
            "无法初始化无头 GPU 渲染器：{err}；请确认本机有可用 GPU 或软件适配器（llvmpipe / WARP）"
        )
    })?;
    // scene 工具只打开一个窗口，渲染器工厂只会被调用一次；`take()` 交出这唯一的实例，
    // 避免重复建设备，也让「工厂拿不到渲染器」成为不可能发生的状态。
    let renderer = RefCell::new(Some(
        Box::new(renderer) as Box<dyn rgpui::PlatformHeadlessRenderer>
    ));
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), move || {
        renderer.borrow_mut().take()
    });

    let handle: AnyWindowHandle = cx
        .open_window(logical_size, |_window, app| {
            app.new(|_| SceneRoot { build: scene.build })
        })?
        .into();

    // 首帧先画一次，让 use_state / 布局 / 字形任务都有落点。
    cx.update_window(handle, |_, window, app| {
        window.refresh();
        let _ = window.draw(app);
    })?;
    cx.run_until_parked();

    let total_micros = (options.at_seconds * 1_000_000.0).round() as u64;
    let steps = total_micros.div_ceil(FRAME_STEP.as_micros() as u64);
    if steps > u64::from(MAX_TOTAL_VIRTUAL_FRAMES) {
        bail!("虚拟帧数不能超过 {MAX_TOTAL_VIRTUAL_FRAMES}");
    }
    for _ in 0..steps {
        trace.advance()?;
        cx.advance_clock(FRAME_STEP);
        cx.run_until_parked();
        trace.push(scene.name, "tick", serde_json::json!({}));
    }

    if let Some(events) = &script_events {
        let bounds = if needs_element_bounds(events) {
            capture_element_bounds(&mut cx, handle)?
        } else {
            HashMap::new()
        };
        apply_script(&mut cx, handle, events, &bounds, &mut trace)?;
    }

    let mut inspector = None;
    let mut a11y = None;
    if options.tree.is_some() {
        // 无头平台不会触发系统无障碍激活，`debug_a11y_tree_json` 会一直返回 `None`；
        // 强制打开活跃标志，让 a11y 树（角色 / 文本 / 值）真正产出。
        cx.update_window(handle, |_, window, _app| {
            window.force_a11y_active_for_test();
        })?;
        // 同时记一份按元素 id 的当帧边界，覆盖 inspector 树里可能过期的 bounds。
        cx.update_window(handle, |_, window, app| {
            window.start_element_bounds_recording();
            let size = window.viewport_size();
            window.resize(size);
            let _ = window.draw(app);
        })?;
        let recorded: HashMap<String, [f32; 4]> = cx
            .update_window(handle, |_, window, _app| window.take_element_bounds())?
            .unwrap_or_default()
            .into_iter()
            .map(|(key, bounds)| (key, bounds_array(&bounds)))
            .collect();
        // 结构必须在检查器打开时采集；但检查器面板会把无头布局压成 0 宽度，
        // 所以边界先用上面的独立记录拿好，再开检查器只取树结构。
        cx.update_window(handle, |_, window, app| {
            window.toggle_inspector(app);
            let _ = window.draw(app);
        })?;
        let snapshot = cx.update_window(handle, |_, window, app| {
            window.capture_inspector_snapshot(app)
        })?;
        let mut snapshot = snapshot.ok_or_else(|| anyhow!("检查器快照不可用"))?;
        for node in snapshot
            .tree
            .iter_mut()
            .chain(snapshot.ancestors.iter_mut())
            .chain(snapshot.active.iter_mut())
        {
            if let Some(bounds) = recorded.get(&node.label) {
                node.bounds = Some(*bounds);
            }
        }
        inspector = Some(serde_json::to_value(snapshot)?);
        let a11y_json =
            cx.update_window(handle, |_, window, _app| window.debug_a11y_tree_json())?;
        if let Some(raw) = a11y_json {
            a11y = serde_json::from_str(&raw).ok();
        }
        cx.update_window(handle, |_, window, app| {
            window.toggle_inspector(app);
        })?;
    }

    cx.update_window(handle, |_, window, app| {
        window.refresh();
        let _ = window.draw(app);
    })?;
    // 文本排版/字形上传走后台任务，先让调度器跑空再取最终帧。
    cx.run_until_parked();
    cx.update_window(handle, |_, window, app| {
        let _ = window.draw(app);
    })?;
    let image = cx.capture_screenshot(handle)?;
    trace.push(
        scene.name,
        "capture",
        serde_json::json!({ "image": [image.width(), image.height()] }),
    );

    // C8：像素已拿到，主动释放无头渲染器的 GPU context，而不是等函数返回时
    // 上下文/窗口作用域结束的隐式 drop。锚点写进 trace 便于验证释放确实发生。
    cx.release_headless_renderer(handle)?;
    trace.push(
        scene.name,
        "gpu_context_released",
        serde_json::json!({ "released": true }),
    );

    Ok((
        RunOutput {
            scene: scene.name.to_owned(),
            size: SizeJson {
                width: options.width,
                height: options.height,
            },
            image_size: SizeJson {
                width: image.width(),
                height: image.height(),
            },
            at_seconds: options.at_seconds,
            inspector,
            a11y,
            trace: trace.entries().to_vec(),
        },
        image,
    ))
}

/// 应用侧 `main` 的一句话入口：解析参数、跑场景、写文件。
pub fn cli_main(registry: SceneRegistry) -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let options = RunOptions::parse(&args)?;

    if options.help {
        println!("{}", usage());
        return Ok(());
    }
    if options.list {
        print!("{}", registry.describe());
        return Ok(());
    }

    let (output, image) = run(&registry, &options)?;

    if let Some(path) = &options.snap {
        write_png(path, &image)?;
        println!("截图: {}", path.display());
    }
    if let Some(path) = &options.tree {
        write_json(path, &output)?;
        println!("元素树: {}", path.display());
    }
    if let Some(path) = &options.trace {
        write_jsonl(path, &output.trace)?;
        println!("时间锚点: {}", path.display());
    }
    println!(
        "场景 {}  {}x{} -> {}x{}  t={:.3}s",
        output.scene,
        output.size.width,
        output.size.height,
        output.image_size.width,
        output.image_size.height,
        output.at_seconds
    );
    Ok(())
}

/// 写 PNG 并按需创建父目录。
fn write_png(path: &Path, image: &RgbaImage) -> Result<()> {
    create_parent(path)?;
    image
        .save(path)
        .map_err(|error| anyhow!("写 PNG '{}' 失败: {error}", path.display()))
}

/// 写格式化 JSON 并按需创建父目录。
fn write_json(path: &Path, output: &RunOutput) -> Result<()> {
    create_parent(path)?;
    let text = serde_json::to_string_pretty(output)?;
    fs::write(path, text).map_err(|error| anyhow!("写 JSON '{}' 失败: {error}", path.display()))
}

/// 写 JSONL：一行一个时间锚点，便于按帧 grep 或与截图对齐。
fn write_jsonl(path: &Path, entries: &[TraceEntry]) -> Result<()> {
    create_parent(path)?;
    let mut text = String::new();
    for entry in entries {
        text.push_str(&serde_json::to_string(entry)?);
        text.push('\n');
    }
    fs::write(path, text).map_err(|error| anyhow!("写 JSONL '{}' 失败: {error}", path.display()))
}

fn create_parent(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn parses_full_command_line() {
        let options = RunOptions::parse(&args(&[
            "--scene",
            "hello",
            "--snap",
            "out/hello.png",
            "--tree",
            "out/hello.json",
            "--width",
            "640",
            "--height",
            "480",
            "--at",
            "0.25",
            "--trace",
            "out/trace.jsonl",
        ]))
        .expect("参数应合法");
        assert_eq!(options.scene, "hello");
        assert_eq!(options.snap, Some(PathBuf::from("out/hello.png")));
        assert_eq!(options.tree, Some(PathBuf::from("out/hello.json")));
        assert_eq!((options.width, options.height), (640, 480));
        assert_eq!(options.at_seconds, 0.25);
        assert_eq!(options.trace, Some(PathBuf::from("out/trace.jsonl")));
    }

    #[test]
    fn trace_uses_virtual_clock_not_wall_time() {
        let mut trace = TraceRecorder::default();
        trace.push("hello", "scene", serde_json::json!({ "width": 800 }));
        trace.advance().expect("帧数未超限");
        trace.push("hello", "tick", serde_json::json!({}));
        trace.advance().expect("帧数未超限");
        trace.push("hello", "input", serde_json::json!({ "type": "click" }));

        let entries = trace.entries();
        assert_eq!(trace.frame(), 2);
        assert_eq!(
            entries.iter().map(|e| e.frame).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
        assert_eq!(entries[0].time_ms, 0.0);
        assert!((entries[1].time_ms - 16.667).abs() < 1e-6);
        assert!((entries[2].time_ms - 33.334).abs() < 1e-6);
        assert!(entries.iter().all(|e| e.scene == "hello"));
        assert_eq!(entries[2].detail["type"].as_str(), Some("click"));

        // 同样的记录顺序必须得到同样的 JSONL。
        let mut again = TraceRecorder::default();
        again.push("hello", "scene", serde_json::json!({ "width": 800 }));
        again.advance().expect("帧数未超限");
        again.push("hello", "tick", serde_json::json!({}));
        again.advance().expect("帧数未超限");
        again.push("hello", "input", serde_json::json!({ "type": "click" }));
        let serialize = |entries: &[TraceEntry]| {
            entries
                .iter()
                .map(|e| serde_json::to_string(e).expect("锚点应可序列化"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(serialize(entries), serialize(again.entries()));
    }

    #[test]
    fn defaults_and_flags() {
        let options = RunOptions::parse(&args(&["--list"])).expect("--list 应合法");
        assert!(options.list);
        assert_eq!(options.width, 800);
        assert_eq!(options.at_seconds, 0.0);
    }

    #[test]
    fn rejects_unknown_and_missing_values() {
        assert!(RunOptions::parse(&args(&["--bogus"])).is_err());
        assert!(RunOptions::parse(&args(&["--at"])).is_err());
        assert!(RunOptions::parse(&args(&["--at", "-1"])).is_err());
        assert!(RunOptions::parse(&args(&["--width", "0"])).is_err());
    }

    #[test]
    fn compare_reports_matching_and_different_pixels() {
        let expected = RgbaImage::from_pixel(2, 1, image::Rgba([10, 20, 30, 255]));
        let same = expected.clone();
        let diff = compare_rgba(&expected, &same, 0);
        assert!(diff.passed);
        assert_eq!(diff.different_pixels, 0);

        let mut changed = expected.clone();
        changed.put_pixel(1, 0, image::Rgba([10, 20, 31, 255]));
        let diff = compare_rgba(&expected, &changed, 0);
        assert!(!diff.passed);
        assert_eq!(diff.different_pixels, 1);
        assert_eq!(diff.max_channel_delta, 1);

        let diff = compare_rgba(&expected, &changed, 1);
        assert!(diff.passed);
    }

    #[test]
    fn compare_reports_size_mismatch() {
        let expected = RgbaImage::from_pixel(2, 1, image::Rgba([0, 0, 0, 255]));
        let actual = RgbaImage::from_pixel(1, 1, image::Rgba([0, 0, 0, 255]));
        let diff = compare_rgba(&expected, &actual, 0);
        assert!(!diff.same_size);
        assert!(!diff.passed);
    }

    #[test]
    fn parses_script_events() {
        let raw = r#"[
            {"type":"click","x":12.0,"y":34.0},
            {"type":"click_key","key":"increment"},
            {"type":"wheel","x":60.0,"y":40.0,"dx":0.0,"dy":-40.0},
            {"type":"wheel_key","key":"scroll-area","dx":0.0,"dy":-20.0},
            {"type":"drag","x":20.0,"y":30.0,"dx":40.0,"dy":5.0},
            {"type":"drag_key","key":"slider","dx":10.0,"dy":0.0,"steps":12,"dur":0.2},
            {"type":"wait","seconds":0.25},
            {"type":"key","key":"Enter"},
            {"type":"text","text":"hi"}
        ]"#;
        let events: Vec<ScriptEvent> = serde_json::from_str(raw).expect("脚本应合法");
        assert_eq!(events.len(), 9);
        assert!(matches!(events[0], ScriptEvent::Click { x, y } if x == 12.0 && y == 34.0));
        assert!(matches!(events[1], ScriptEvent::ClickKey { ref key } if key == "increment"));
        assert!(
            matches!(events[2], ScriptEvent::Wheel { x, y, dx, dy } if x == 60.0 && y == 40.0 && dx == 0.0 && dy == -40.0)
        );
        assert!(
            matches!(events[3], ScriptEvent::WheelKey { ref key, dx, dy } if key == "scroll-area" && dx == 0.0 && dy == -20.0)
        );
        assert!(
            matches!(events[4], ScriptEvent::Drag { x, y, dx, dy, steps, dur } if x == 20.0 && y == 30.0 && dx == 40.0 && dy == 5.0 && steps == 8 && dur == 0.3)
        );
        assert!(
            matches!(events[5], ScriptEvent::DragKey { ref key, dx, dy, steps, dur } if key == "slider" && dx == 10.0 && dy == 0.0 && steps == 12 && dur == 0.2)
        );
        assert!(
            matches!(events[6], ScriptEvent::Wait { seconds } if (seconds - 0.25).abs() < f64::EPSILON)
        );
        assert!(matches!(events[7], ScriptEvent::Key { ref key } if key == "Enter"));
        assert!(matches!(events[8], ScriptEvent::Text { ref text } if text == "hi"));
    }

    #[test]
    fn wheel_key_requires_element_bounds() {
        assert!(!needs_element_bounds(&[ScriptEvent::Wheel {
            x: 10.0,
            y: 10.0,
            dx: 0.0,
            dy: -40.0,
        }]));
        assert!(needs_element_bounds(&[ScriptEvent::WheelKey {
            key: "scroll-area".to_owned(),
            dx: 0.0,
            dy: -40.0,
        }]));
        assert!(!needs_element_bounds(&[ScriptEvent::Drag {
            x: 10.0,
            y: 10.0,
            dx: 40.0,
            dy: 0.0,
            steps: 8,
            dur: 0.3,
        }]));
        assert!(needs_element_bounds(&[ScriptEvent::DragKey {
            key: "slider".to_owned(),
            dx: 40.0,
            dy: 0.0,
            steps: 8,
            dur: 0.3,
        }]));
    }

    #[test]
    fn registry_rejects_duplicate_names() {
        let mut registry = SceneRegistry::new();
        assert!(registry.is_empty());
        registry
            .register(Scene {
                name: "hello",
                description: "demo",
                build: |_window, _app| rgpui::div().into_any_element(),
            })
            .expect("首次注册应成功");
        let duplicate = registry.register(Scene {
            name: "hello",
            description: "demo 2",
            build: |_window, _app| rgpui::div().into_any_element(),
        });
        assert!(duplicate.is_err());
        assert_eq!(registry.names(), vec!["hello"]);
    }
}
