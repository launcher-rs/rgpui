//! Android 显示器：几何取自系统给的 `ANativeWindow`，密度经 `AConfiguration`。
//!
//! NDK 的 C 层没有多显示器 API；折叠屏/外接屏表现为多个原生窗口，
//! 即多个 `AndroidDisplay` 实例。

use rgpui::{Bounds, DisplayId, Pixels, PlatformDisplay, point, px, size};
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};
use uuid::Uuid;

/// Android 基准密度（mdpi，160dpi；`scale = dpi / 160`）。
const DENSITY_DEFAULT: u32 = 160;

/// 密度转缩放（`dpi / 160`）；无效密度回退 mdpi。
///
/// 分屏/自由窗口下 Activity 密度会覆盖系统基础密度，必须按 Activity 的值换算。
#[cfg(any(target_os = "android", test))]
pub(crate) fn scale_factor_from_density(density: Option<u32>) -> f32 {
    normalize_density_dpi(density) as f32 / DENSITY_DEFAULT as f32
}

/// 归一化密度：0 / DENSITY_ANY / DENSITY_NONE 一律回退 mdpi。
pub(crate) fn normalize_density_dpi(density: Option<u32>) -> u32 {
    density.filter(|dpi| *dpi > 0).unwrap_or(DENSITY_DEFAULT)
}

/// 单块逻辑屏（包一层原生窗口引用计数句柄，真机/桩二态）。
#[derive(Clone, Debug)]
pub struct AndroidDisplay {
    /// 真机原生窗口（主机桩为空）。
    #[cfg(target_os = "android")]
    window: Option<ndk::native_window::NativeWindow>,
    /// Activity 密度（dpi）；放 Arc 里让 `PlatformWindow` 的 clone 同步看到变化。
    density_dpi: Arc<AtomicU32>,
    /// 稳定数字标识（真机取窗口指针，桩取尺寸拼装）。
    id: u64,
    /// 桩显示器物理尺寸（真机实时读窗口）。
    #[cfg(not(target_os = "android"))]
    stub_size: (i32, i32),
}

impl AndroidDisplay {
    /// 头模式显示器（主机单测 + 无 surface 时的占位，默认 xhdpi 320dpi）。
    pub fn headless(width: i32, height: i32) -> Self {
        Self::headless_with_density(width, height, DENSITY_DEFAULT * 2)
    }

    /// 指定密度的桩显示器（回归测试分屏密度换算用）。
    pub fn headless_with_density(width: i32, height: i32, density_dpi: u32) -> Self {
        Self {
            #[cfg(target_os = "android")]
            window: None,
            density_dpi: Arc::new(AtomicU32::new(normalize_density_dpi(Some(density_dpi)))),
            id: ((width as u64) << 32) | (height as u64),
            #[cfg(not(target_os = "android"))]
            stub_size: (width, height),
        }
    }

    /// 更新 Activity 密度（分屏/自由窗口/字体缩放时同步给所有 clone）。
    pub fn set_density_dpi(&self, density_dpi: u32) {
        self.density_dpi
            .store(normalize_density_dpi(Some(density_dpi)), Ordering::Release);
    }

    /// 物理宽（设备像素）。
    pub fn physical_width(&self) -> i32 {
        #[cfg(target_os = "android")]
        {
            self.window
                .as_ref()
                .map(|window| window.width())
                .unwrap_or(0)
        }
        #[cfg(not(target_os = "android"))]
        {
            self.stub_size.0
        }
    }

    /// 物理高（设备像素）。
    pub fn physical_height(&self) -> i32 {
        #[cfg(target_os = "android")]
        {
            self.window
                .as_ref()
                .map(|window| window.height())
                .unwrap_or(0)
        }
        #[cfg(not(target_os = "android"))]
        {
            self.stub_size.1
        }
    }

    /// 显示缩放因子（设备像素 / 逻辑像素）。
    pub fn scale_factor(&self) -> f32 {
        self.density_dpi.load(Ordering::Acquire) as f32 / DENSITY_DEFAULT as f32
    }

    /// 当前 Activity 密度（dpi）。
    pub fn dpi(&self) -> u32 {
        self.density_dpi.load(Ordering::Acquire)
    }

    /// 是否有真实原生窗口。
    pub fn is_real(&self) -> bool {
        #[cfg(target_os = "android")]
        {
            self.window.is_some()
        }
        #[cfg(not(target_os = "android"))]
        {
            false
        }
    }
}

/// 真机构造（仅 Android）：由原生窗口 + Activity 密度建显示器。
#[cfg(target_os = "android")]
impl AndroidDisplay {
    /// 由 `NativeWindow` 与 Activity 当前密度构造（`INIT_WINDOW` 时调用）。
    ///
    /// 密度必须由 `AndroidApp::config().density()` 传入——`AssetManager` 是
    /// Application 级的，分屏/自由窗口下的密度覆盖它读不到。
    pub fn from_activity(window: &ndk::native_window::NativeWindow, density_dpi: u32) -> Self {
        Self {
            window: Some(window.clone()),
            density_dpi: Arc::new(AtomicU32::new(normalize_density_dpi(Some(density_dpi)))),
            id: window.ptr().as_ptr() as u64,
        }
    }
}

impl PlatformDisplay for AndroidDisplay {
    fn id(&self) -> DisplayId {
        DisplayId::new(self.id)
    }

    fn uuid(&self) -> anyhow::Result<Uuid> {
        // NDK 不给显示器稳定 UUID：用窗口指针派生进程内确定的 v5。
        let name = format!("android-display-{:#x}", self.id);
        Ok(Uuid::new_v5(&Uuid::NAMESPACE_OID, name.as_bytes()))
    }

    fn bounds(&self) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(
                px(self.physical_width() as f32 / self.scale_factor()),
                px(self.physical_height() as f32 / self.scale_factor()),
            ),
        }
    }
}

/// 单显示器列表（直板机永远一个，折叠屏可能两个）。
#[derive(Default)]
pub struct DisplayList {
    /// 已连接显示器。
    displays: Vec<AndroidDisplay>,
}

impl DisplayList {
    /// 建只含主屏的列表。
    pub fn single(display: AndroidDisplay) -> Self {
        Self {
            displays: vec![display],
        }
    }

    /// 取主屏。
    pub fn primary(&self) -> Option<&AndroidDisplay> {
        self.displays.first()
    }

    /// 取全部。
    pub fn all(&self) -> &[AndroidDisplay] {
        &self.displays
    }

    /// 显示器数量。
    pub fn len(&self) -> usize {
        self.displays.len()
    }

    /// 是否空。
    pub fn is_empty(&self) -> bool {
        self.displays.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 桩显示器几何：物理尺寸即构造尺寸，非真实窗口。
    #[test]
    fn headless_display_geometry() {
        let display = AndroidDisplay::headless(1080, 1920);
        assert_eq!(display.physical_width(), 1080);
        assert_eq!(display.physical_height(), 1920);
        assert!(!display.is_real());
    }

    /// 桩显示器缩放固定 2.0（xhdpi，常见真机档）。
    #[test]
    fn headless_scale_factor_is_two() {
        let display = AndroidDisplay::headless(1080, 1920);
        assert!((display.scale_factor() - 2.0).abs() < f32::EPSILON);
        assert_eq!(display.dpi(), 320);
    }

    /// 逻辑边界 = 物理 / 缩放。
    #[test]
    fn logical_bounds_divide_by_scale() {
        let bounds = AndroidDisplay::headless(1080, 1920).bounds();
        assert!((f32::from(bounds.size.width) - 540.0).abs() < f32::EPSILON);
        assert!((f32::from(bounds.size.height) - 960.0).abs() < f32::EPSILON);
    }

    /// 不同尺寸 id 不同。
    #[test]
    fn display_id_differs_for_different_sizes() {
        let first = AndroidDisplay::headless(1080, 1920);
        let second = AndroidDisplay::headless(1440, 2560);
        assert_ne!(first.id(), second.id());
    }

    /// 主屏列表行为。
    #[test]
    fn display_list_primary() {
        let list = DisplayList::single(AndroidDisplay::headless(1080, 1920));
        assert!(!list.is_empty());
        assert_eq!(list.len(), 1);
        assert_eq!(list.primary().expect("主屏").physical_width(), 1080);
    }

    /// 分屏/自由窗口会覆盖 Activity 密度（如 321dpi），逻辑边界必须按它换算，
    /// 不能用 Application 资源里的基础密度（420dpi）。
    #[test]
    fn activity_density_drives_scale_and_bounds() {
        let display = AndroidDisplay::headless_with_density(765, 1089, 321);
        assert!((display.scale_factor() - 2.00625).abs() < 0.00001);
        assert_eq!(display.dpi(), 321);
        let bounds = display.bounds();
        assert!((f32::from(bounds.size.width) - 381.2).abs() < 0.2);
        assert!((f32::from(bounds.size.height) - 542.8).abs() < 0.2);
    }

    /// `PlatformWindow` 持有显示器 clone；密度变化必须同步到所有 clone。
    #[test]
    fn density_update_reaches_cloned_display() {
        let display = AndroidDisplay::headless_with_density(765, 1089, 321);
        let cloned = display.clone();
        display.set_density_dpi(420);
        assert!((cloned.scale_factor() - 2.625).abs() < 0.00001);
        assert_eq!(cloned.dpi(), 420);
    }

    /// 无效密度（DENSITY_ANY / NONE / 0）回退 160dpi，不能产生除零或巨幅缩放。
    #[test]
    fn invalid_density_falls_back_to_mdpi() {
        assert!((scale_factor_from_density(None) - 1.0).abs() < f32::EPSILON);
        assert!((scale_factor_from_density(Some(0)) - 1.0).abs() < f32::EPSILON);
    }
}
