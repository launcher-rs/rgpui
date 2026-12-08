//! Android 运行时权限（移植自 gpui-mobile 的 permission_handler 包）。
//!
//! `android-activity` 的 NativeActivity 收不到 `onRequestPermissionsResult`，
//! 所以由透明辅助 Activity `RgpuiPermissionActivity` 代收并回传结果。
//!
//! 线程约定：`check` 可任意线程调用；`request` 会弹系统对话框，必须从
//! **原生事件线程**调用（不能是 Java UI 线程），Java 侧用 CountDownLatch
//! 等用户选择，native 等 Java 不会反向等 native，因此无 AB-BA 死锁。

#[cfg(target_os = "android")]
use crate::bridge::{find_app_class, with_env};
#[cfg(target_os = "android")]
use jni::objects::JValue;

#[cfg(target_os = "android")]
const HELPER_CLASS: &str = "launcher.rgpui.RgpuiPermissions";

/// Android 平台可申请的权限类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AndroidPermission {
    Camera,
    Microphone,
    LocationWhenInUse,
    LocationAlways,
    Contacts,
    Calendar,
    Photos,
    Videos,
    Audio,
    Sensors,
    Bluetooth,
    Notification,
    Storage,
    Phone,
    SystemAlertWindow,
}

impl AndroidPermission {
    /// 对应 Android Manifest 权限字符串（iOS 专属项为空）。
    pub fn manifest_name(self) -> &'static str {
        match self {
            Self::Camera => "android.permission.CAMERA",
            Self::Microphone => "android.permission.RECORD_AUDIO",
            Self::LocationWhenInUse => "android.permission.ACCESS_FINE_LOCATION",
            Self::LocationAlways => "android.permission.ACCESS_BACKGROUND_LOCATION",
            Self::Contacts => "android.permission.READ_CONTACTS",
            Self::Calendar => "android.permission.READ_CALENDAR",
            Self::Photos => "android.permission.READ_MEDIA_IMAGES",
            Self::Videos => "android.permission.READ_MEDIA_VIDEO",
            Self::Audio => "android.permission.READ_MEDIA_AUDIO",
            Self::Sensors => "android.permission.BODY_SENSORS",
            Self::Bluetooth => "android.permission.BLUETOOTH_CONNECT",
            Self::Notification => "android.permission.POST_NOTIFICATIONS",
            Self::Storage => "android.permission.READ_EXTERNAL_STORAGE",
            Self::Phone => "android.permission.READ_PHONE_STATE",
            Self::SystemAlertWindow => "android.permission.SYSTEM_ALERT_WINDOW",
        }
    }
}

/// 权限状态（比核心 `PermissionStatus` 多一个「永久拒绝」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AndroidPermissionStatus {
    Granted,
    Denied,
    PermanentlyDenied,
    Restricted,
}

impl AndroidPermissionStatus {
    pub fn is_granted(self) -> bool {
        matches!(self, Self::Granted)
    }
}

/// Java 状态码 → Rust 状态（主机侧也保留以便单测）。
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn from_int(status: i32) -> AndroidPermissionStatus {
    match status {
        0 => AndroidPermissionStatus::Granted,
        2 => AndroidPermissionStatus::PermanentlyDenied,
        3 => AndroidPermissionStatus::Restricted,
        _ => AndroidPermissionStatus::Denied,
    }
}

/// 查询权限状态，不弹窗。
#[cfg(target_os = "android")]
/// 按 Android 版本归一化权限名（与 Java 侧保持一致）。
#[cfg(target_os = "android")]
fn normalized_manifest_name(permission: AndroidPermission) -> String {
    let sdk = with_env(|env| {
        let build_version = env
            .find_class(jni::jni_str!("android/os/Build$VERSION"))
            .map_err(|e| e.to_string())?;
        env.get_static_field(&build_version, jni::jni_str!("SDK_INT"), jni::jni_sig!("I"))
            .and_then(|v| v.i())
            .map_err(|e| e.to_string())
    })
    .unwrap_or(0);

    if sdk < 33 {
        match permission {
            AndroidPermission::Photos | AndroidPermission::Videos | AndroidPermission::Audio => {
                return "android.permission.READ_EXTERNAL_STORAGE".to_string();
            }
            AndroidPermission::Notification => return String::new(),
            _ => {}
        }
    }
    if sdk < 29 && permission == AndroidPermission::LocationAlways {
        return "android.permission.ACCESS_FINE_LOCATION".to_string();
    }
    permission.manifest_name().to_string()
}

pub fn check_permission(permission: AndroidPermission) -> Result<AndroidPermissionStatus, String> {
    let manifest = normalized_manifest_name(permission);
    if manifest.is_empty() {
        return Ok(AndroidPermissionStatus::Granted);
    }
    with_env(|env| {
        let activity = crate::bridge::activity(env)?;
        let name = env
            .new_string(&manifest)
            .map_err(|error| error.to_string())?;
        let result = env
            .call_method(
                &activity,
                jni::jni_str!("checkSelfPermission"),
                jni::jni_sig!("(Ljava/lang/String;)I"),
                &[JValue::Object(&name)],
            )
            .and_then(|value| value.i())
            .map_err(|error| {
                env.exception_clear();
                format!("checkSelfPermission({manifest}) 失败: {error}")
            })?;
        // PackageManager.PERMISSION_GRANTED == 0
        Ok(if result == 0 {
            AndroidPermissionStatus::Granted
        } else {
            AndroidPermissionStatus::Denied
        })
    })
}

/// 请求权限（弹系统对话框）。**必须在原生事件线程调用**，不可在 Java UI 线程。
#[cfg(target_os = "android")]
pub fn request_permission(
    permission: AndroidPermission,
) -> Result<AndroidPermissionStatus, String> {
    with_env(|env| {
        let activity = crate::bridge::activity(env)?;
        let class = find_app_class(env, HELPER_CLASS)?;
        let name = env
            .new_string(permission.manifest_name())
            .map_err(|error| error.to_string())?;
        let status = env
            .call_static_method(
                &class,
                jni::jni_str!("requestPermission"),
                jni::jni_sig!("(Landroid/app/Activity;Ljava/lang/String;)I"),
                &[JValue::Object(&activity), JValue::Object(&name)],
            )
            .and_then(|value| value.i())
            .map_err(|error| {
                env.exception_describe();
                env.exception_clear();
                error.to_string()
            })?;
        Ok(from_int(status))
    })
}

/// 是否应向用户解释为何需要该权限（用户拒绝过但未勾选「不再询问」）。
#[cfg(target_os = "android")]
pub fn should_show_rationale(permission: AndroidPermission) -> Result<bool, String> {
    with_env(|env| {
        let activity = crate::bridge::activity(env)?;
        let class = find_app_class(env, HELPER_CLASS)?;
        let name = env
            .new_string(permission.manifest_name())
            .map_err(|error| error.to_string())?;
        let shown = env
            .call_static_method(
                &class,
                jni::jni_str!("shouldShowRationale"),
                jni::jni_sig!("(Landroid/app/Activity;Ljava/lang/String;)Z"),
                &[JValue::Object(&activity), JValue::Object(&name)],
            )
            .and_then(|value| value.z())
            .map_err(|error| {
                env.exception_describe();
                env.exception_clear();
                error.to_string()
            })?;
        Ok(shown)
    })
}

/// 打开应用设置页（永久拒绝后引导用户手动授权）。
#[cfg(target_os = "android")]
pub fn open_app_settings() -> Result<bool, String> {
    with_env(|env| {
        let activity = crate::bridge::activity(env)?;
        let class = find_app_class(env, HELPER_CLASS)?;
        let opened = env
            .call_static_method(
                &class,
                jni::jni_str!("openAppSettings"),
                jni::jni_sig!("(Landroid/app/Activity;)Z"),
                &[JValue::Object(&activity)],
            )
            .and_then(|value| value.z())
            .map_err(|error| {
                env.exception_describe();
                env.exception_clear();
                error.to_string()
            })?;
        Ok(opened)
    })
}

#[cfg(not(target_os = "android"))]
pub fn check_permission(permission: AndroidPermission) -> Result<AndroidPermissionStatus, String> {
    log::info!("主机桩：查询 Android 权限 {permission:?}");
    Ok(AndroidPermissionStatus::Denied)
}

#[cfg(not(target_os = "android"))]
pub fn request_permission(
    permission: AndroidPermission,
) -> Result<AndroidPermissionStatus, String> {
    log::info!("主机桩：请求 Android 权限 {permission:?}");
    Ok(AndroidPermissionStatus::Denied)
}

#[cfg(not(target_os = "android"))]
pub fn should_show_rationale(permission: AndroidPermission) -> Result<bool, String> {
    let _ = permission;
    Ok(false)
}

#[cfg(not(target_os = "android"))]
pub fn open_app_settings() -> Result<bool, String> {
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::{AndroidPermission, AndroidPermissionStatus, from_int};

    #[test]
    fn permission_maps_to_manifest_names() {
        assert_eq!(
            AndroidPermission::Camera.manifest_name(),
            "android.permission.CAMERA"
        );
        assert_eq!(
            AndroidPermission::LocationWhenInUse.manifest_name(),
            "android.permission.ACCESS_FINE_LOCATION"
        );
        assert_eq!(
            AndroidPermission::Notification.manifest_name(),
            "android.permission.POST_NOTIFICATIONS"
        );
        assert_eq!(
            AndroidPermission::Videos.manifest_name(),
            "android.permission.READ_MEDIA_VIDEO"
        );
    }

    #[test]
    fn java_status_codes_map_to_rust_status() {
        assert_eq!(from_int(0), AndroidPermissionStatus::Granted);
        assert_eq!(from_int(1), AndroidPermissionStatus::Denied);
        assert_eq!(from_int(2), AndroidPermissionStatus::PermanentlyDenied);
        assert_eq!(from_int(3), AndroidPermissionStatus::Restricted);
        // 未知码保守当作拒绝。
        assert_eq!(from_int(-1), AndroidPermissionStatus::Denied);
        assert!(!AndroidPermissionStatus::Denied.is_granted());
        assert!(AndroidPermissionStatus::Granted.is_granted());
    }
}
