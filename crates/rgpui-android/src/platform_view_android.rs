//! Android PlatformView 实装：通过 JNI 把原生 View 挂到独立 PopupWindow。
//!
//! `NativeActivity` 把窗口 surface 交给 native 渲染，窗口内普通 View 无可绘制
//! surface；因此每个 PlatformView 用独立窗口承载才能叠在 GPUI 画面之上。
//! 框架胶水在应用工程的 `launcher/rgpui/RgpuiPlatformViews.java`（示例与 CLI
//! 模板各一份）。Rust 侧只负责发 JNI 指令；所有 View 操作都切到 UI 线程。
//!
//! 内置一个 `text_view` 工厂做最小验证场景：视频/地图等具体包照同一套路注册
//! 自己的工厂即可。PopupWindow 内的原生 View 自己消费触摸；`process_input_events`
//! 里的 `hit_test` + `dispatch_touch` 是 NativeActivity 仍收到事件时的兜底。

use super::platform_view::{
    PlatformView, PlatformViewBounds, PlatformViewFactory, PlatformViewId, PlatformViewParams,
    PlatformViewRegistry,
};
use crate::bridge;
use jni::objects::JValue;
use std::sync::atomic::{AtomicBool, Ordering};

/// Java 胶水类（应用 ClassLoader，原生线程上必须走 `find_app_class`）。
const GLUE_CLASS: &str = "launcher.rgpui.RgpuiPlatformViews";
/// 内置最小验证场景的视图类型。
const VIEW_TYPE: &str = "text_view";

/// 注册框架自带的简单工厂（幂等）。
///
/// `init_platform` 在启动时调用，应用可直接用
/// `PlatformViewRegistry::create_view("text_view", params)` 做冒烟验证。
pub fn register_default_factories() {
    let registry = PlatformViewRegistry::global();
    if !registry.has_factory(VIEW_TYPE) {
        registry.register(VIEW_TYPE, Box::new(TextViewFactory));
    }
}

/// 解析 `creation_params` 里的 `#RRGGBB` 颜色，失败回默认。
fn parse_color(value: Option<&String>, default: u32) -> i32 {
    value
        .and_then(|text| {
            let hex = text.trim().trim_start_matches('#');
            u32::from_str_radix(hex, 16).ok()
        })
        .unwrap_or(default) as i32
}

/// 内置 TextView 工厂。
struct TextViewFactory;

impl PlatformViewFactory for TextViewFactory {
    fn create(&self, params: &PlatformViewParams) -> Result<Box<dyn PlatformView>, String> {
        let id = PlatformViewId::next();
        let text = params
            .creation_params
            .get("text")
            .cloned()
            .unwrap_or_else(|| "Rgpui 原生 View".to_string());
        let bg = parse_color(params.creation_params.get("bg"), 0xff2563eb);
        let fg = parse_color(params.creation_params.get("fg"), 0xffffffff);
        let bounds = params.bounds;

        bridge::with_env(|env| {
            let class = bridge::find_app_class(env, GLUE_CLASS)?;
            let activity = bridge::activity(env)?;
            let text = env.new_string(&text).map_err(|e| e.to_string())?;
            let created = env
                .call_static_method(
                    &class,
                    jni::jni_str!("addTextView"),
                    jni::jni_sig!("(Landroid/app/Activity;JLjava/lang/String;FFFFII)Z"),
                    &[
                        JValue::Object(&activity),
                        JValue::Long(id.0 as i64),
                        JValue::Object(&text),
                        JValue::Float(bounds.x),
                        JValue::Float(bounds.y),
                        JValue::Float(bounds.width),
                        JValue::Float(bounds.height),
                        JValue::Int(bg),
                        JValue::Int(fg),
                    ],
                )
                .and_then(|value| value.z())
                .map_err(|e| {
                    env.exception_describe();
                    env.exception_clear();
                    e.to_string()
                })?;
            env.exception_clear();
            if created {
                Ok(())
            } else {
                Err("Java addTextView 返回 false".to_string())
            }
        })?;

        Ok(Box::new(AndroidView {
            id,
            view_type: VIEW_TYPE.to_string(),
            disposed: AtomicBool::new(false),
        }))
    }

    fn view_type(&self) -> &str {
        VIEW_TYPE
    }
}

/// 存活的 Android View 句柄（销毁走 JNI `remove`）。
struct AndroidView {
    id: PlatformViewId,
    view_type: String,
    disposed: AtomicBool,
}

impl AndroidView {
    /// 当前 Java 胶水是否还在（Activity 收尾后 JNI 会失败，只记日志不 panic）。
    fn with_view<T>(
        &self,
        task: impl FnOnce(
            &mut jni::Env,
            jni::objects::JClass,
            jni::objects::JObject,
        ) -> Result<T, String>,
    ) -> Option<T> {
        match bridge::with_env(|env| {
            let class = bridge::find_app_class(env, GLUE_CLASS)?;
            let activity = bridge::activity(env)?;
            let result = task(env, class, activity)?;
            env.exception_clear();
            Ok(result)
        }) {
            Ok(value) => Some(value),
            Err(error) => {
                log::warn!("PlatformView {} JNI 调用失败：{error}", self.id);
                None
            }
        }
    }
}

impl PlatformView for AndroidView {
    fn id(&self) -> PlatformViewId {
        self.id
    }

    fn view_type(&self) -> &str {
        &self.view_type
    }

    fn set_bounds(&self, bounds: PlatformViewBounds) {
        self.with_view(|env, class, activity| {
            env.call_static_method(
                &class,
                jni::jni_str!("setBounds"),
                jni::jni_sig!("(Landroid/app/Activity;JFFFF)V"),
                &[
                    JValue::Object(&activity),
                    JValue::Long(self.id.0 as i64),
                    JValue::Float(bounds.x),
                    JValue::Float(bounds.y),
                    JValue::Float(bounds.width),
                    JValue::Float(bounds.height),
                ],
            )
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })?;
            Ok(())
        });
    }

    fn set_visible(&self, visible: bool) {
        self.with_view(|env, class, activity| {
            env.call_static_method(
                &class,
                jni::jni_str!("setVisible"),
                jni::jni_sig!("(Landroid/app/Activity;JZ)V"),
                &[
                    JValue::Object(&activity),
                    JValue::Long(self.id.0 as i64),
                    JValue::Bool(visible),
                ],
            )
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })?;
            Ok(())
        });
    }

    fn set_z_index(&self, z_index: i32) {
        self.with_view(|env, class, activity| {
            env.call_static_method(
                &class,
                jni::jni_str!("setZ"),
                jni::jni_sig!("(Landroid/app/Activity;JF)V"),
                &[
                    JValue::Object(&activity),
                    JValue::Long(self.id.0 as i64),
                    JValue::Float(z_index as f32),
                ],
            )
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })?;
            Ok(())
        });
    }

    fn dispose(&self) {
        if self.disposed.swap(true, Ordering::AcqRel) {
            return;
        }
        self.with_view(|env, class, activity| {
            env.call_static_method(
                &class,
                jni::jni_str!("remove"),
                jni::jni_sig!("(Landroid/app/Activity;J)V"),
                &[JValue::Object(&activity), JValue::Long(self.id.0 as i64)],
            )
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })?;
            Ok(())
        });
    }

    fn is_disposed(&self) -> bool {
        self.disposed.load(Ordering::Acquire)
    }
}

/// 命中原生 View 的触摸：从 wgpu 场景分流后转给 Java 的 `dispatchTouchEvent`。
///
/// 坐标为相对窗口的逻辑像素（`process_input_events` 已按 `scale_factor` 换算）。
pub fn dispatch_touch(action: u32, x: f32, y: f32) {
    let result = bridge::with_env(|env| {
        let class = bridge::find_app_class(env, GLUE_CLASS)?;
        let activity = bridge::activity(env)?;
        env.call_static_method(
            &class,
            jni::jni_str!("dispatchTouch"),
            jni::jni_sig!("(Landroid/app/Activity;FFI)V"),
            &[
                JValue::Object(&activity),
                JValue::Float(x),
                JValue::Float(y),
                JValue::Int(action as i32),
            ],
        )
        .map_err(|e| {
            env.exception_clear();
            e.to_string()
        })?;
        env.exception_clear();
        Ok(())
    });
    if let Err(error) = result {
        log::warn!("PlatformView 触摸转发失败：{error}");
    }
}

/// 原生 View 点击回调（Java 的 `nativePlatformViewTapped`）。
///
/// 只打日志，避免把 JNI 回调绑到具体应用状态；应用可用同一套路自己注册。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_launcher_rgpui_RgpuiPlatformViews_nativePlatformViewTapped(
    _env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jobject,
    id: jni::sys::jlong,
) {
    log::info!("PlatformView 原生 View 点击：id={id}");
}

/// Java `AccessibilityManager` 状态回调：控制是否继续构建 AccessKit 树。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_launcher_rgpui_RgpuiPlatformViews_nativeA11yClients(
    _env: *mut jni::sys::JNIEnv,
    _class: jni::sys::jobject,
    enabled: jni::sys::jboolean,
) {
    super::window::a11y_clients_changed(enabled);
}
