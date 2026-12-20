//! 视觉风格族：Material / Cupertino 共享同一棵组件树。
//!
//! 组件不复制两套实现，而是从主题读 [`StyleFamily`]，只切换度量与形状：
//! 圆角大小、控件高度、弹层宽度。平台只决定默认值，业务可显式覆盖。

use crate::{Pixels, px};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 视觉风格族。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum StyleFamily {
    /// Material（Android / Windows / Linux / Web 默认）。
    #[default]
    Material,
    /// Cupertino（iOS / macOS 默认）。
    Cupertino,
}

impl StyleFamily {
    /// 按编译目标取默认风格族。
    #[must_use]
    pub const fn from_platform() -> Self {
        if cfg!(any(target_os = "ios", target_os = "macos")) {
            Self::Cupertino
        } else {
            Self::Material
        }
    }

    /// 风格族名称，用于配置与日志。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Material => "material",
            Self::Cupertino => "cupertino",
        }
    }

    /// 是否 Cupertino。
    #[must_use]
    pub const fn is_cupertino(self) -> bool {
        matches!(self, Self::Cupertino)
    }

    /// 控件圆角。
    ///
    /// Cupertino 的连续圆角在同尺寸下看起来更圆，按比例放大基础圆角。
    #[must_use]
    pub fn control_radius(self, base: Pixels) -> Pixels {
        match self {
            Self::Material => base,
            Self::Cupertino => px(f32::from(base) * 1.25),
        }
    }

    /// 顶栏 / 底栏这类整条容器的圆角（两者都应为 0，保留语义给弹层用）。
    #[must_use]
    pub const fn bar_radius(self) -> Pixels {
        px(0.0)
    }

    /// 顶栏高度：触摸优先时更高。
    #[must_use]
    pub const fn bar_height(self, touch: bool) -> Pixels {
        match (self, touch) {
            (Self::Material, true) => px(64.0),
            (Self::Material, false) => px(52.0),
            (Self::Cupertino, true) => px(56.0),
            (Self::Cupertino, false) => px(52.0),
        }
    }

    /// 弹层（居中对话框）的推荐宽度。
    #[must_use]
    pub const fn dialog_width(self) -> Pixels {
        match self {
            Self::Material => px(360.0),
            Self::Cupertino => px(320.0),
        }
    }

    /// 底部弹层（sheet）的顶部圆角。
    #[must_use]
    pub const fn sheet_radius(self) -> Pixels {
        match self {
            // Material 3 底部弹层用 28dp 顶部圆角。
            Self::Material => px(28.0),
            // Cupertino 用 10pt 的连续圆角。
            Self::Cupertino => px(10.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_default_is_stable() {
        let family = StyleFamily::from_platform();
        let expected = if cfg!(any(target_os = "ios", target_os = "macos")) {
            StyleFamily::Cupertino
        } else {
            StyleFamily::Material
        };
        assert_eq!(family, expected);
        assert_eq!(family.name(), expected.name());
    }

    #[test]
    fn cupertino_rounds_further_than_material() {
        let base = px(8.0);
        assert!(
            StyleFamily::Cupertino.control_radius(base)
                > StyleFamily::Material.control_radius(base)
        );
        assert_eq!(StyleFamily::Material.control_radius(base), base);
    }

    #[test]
    fn touch_targets_are_taller() {
        for family in [StyleFamily::Material, StyleFamily::Cupertino] {
            assert!(family.bar_height(true) >= family.bar_height(false));
            assert!(family.bar_height(false) >= px(44.0));
        }
        assert!(StyleFamily::Material.sheet_radius() > StyleFamily::Cupertino.sheet_radius());
    }
}
