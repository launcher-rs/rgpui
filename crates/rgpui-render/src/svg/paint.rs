//! 矢量画刷模型：纯色与线性渐变规格。

use rgpui::{
    Background, Hsla, LinearColorStop, Rgba, linear_color_stop, multi_stop_linear_gradient, rgb,
};

/// 线性渐变规格（最多 4 个停止点，与 `rgpui` 渐变图元的能力一致）。
///
/// 与直接使用 `rgpui::Background` 不同，这里保留原始角度与停止点，便于动画
/// 每帧以新的角度重新构造渐变，也便于 DOM 回退把渐变序列化为 SVG 标记。
#[derive(Clone, Debug, PartialEq)]
pub struct LinearGradientSpec {
    /// 渐变角度（度）：0° 向上，顺时针增大。
    pub angle: f32,
    /// 颜色停止点，按位置升序排列；超过 4 个时保留前 4 个。
    pub stops: Vec<LinearColorStop>,
}

impl LinearGradientSpec {
    /// 单个渐变最多支持的停止点数。
    pub const MAX_STOPS: usize = 4;

    /// 创建线性渐变规格，超出上限的停止点会被截断。
    pub fn new(angle: f32, stops: impl IntoIterator<Item = LinearColorStop>) -> Self {
        Self {
            angle,
            stops: stops.into_iter().take(Self::MAX_STOPS).collect(),
        }
    }

    /// rgpui 品牌渐变：315° 从 `#00A5F8` 经 `#4914FF` 到 `#9010F5`。
    pub fn brand() -> Self {
        Self::new(
            315.0,
            [
                linear_color_stop(rgb(0x00a5f8), 0.0),
                linear_color_stop(rgb(0x4914ff), 0.5),
                linear_color_stop(rgb(0x9010f5), 1.0),
            ],
        )
    }

    /// 以指定角度构造 `rgpui` 渐变背景（用于 GPU 路径绘制）。
    pub(crate) fn background(&self, angle: f32) -> Background {
        multi_stop_linear_gradient(angle, &self.stops)
    }

    /// 首个停止点的颜色（扫光/发光组合时的兜底底色）。
    pub(crate) fn base_color(&self) -> Option<Hsla> {
        self.stops.first().map(|stop| stop.color)
    }
}

/// 矢量路径的填充/描边画刷：纯色或线性渐变。
///
/// 使用本 crate 自有的画刷模型而非直接依赖 `rgpui::Background` 的内部字段，
/// 既让 DOM 回退能把渐变序列化为 SVG `<linearGradient>`，也保持扩展库与核心
/// 颜色内部表示之间的清晰边界。
#[derive(Clone, Debug, PartialEq)]
pub enum SvgPaint {
    /// 纯色。
    Solid(Hsla),
    /// 线性渐变。
    Linear(LinearGradientSpec),
}

impl SvgPaint {
    /// 创建纯色画刷。
    pub fn solid(color: impl Into<Hsla>) -> Self {
        Self::Solid(color.into())
    }

    /// 创建线性渐变画刷。
    pub fn linear(gradient: LinearGradientSpec) -> Self {
        Self::Linear(gradient)
    }

    /// 转为 `rgpui` 渐变背景，交给 GPU 路径图元绘制。
    pub(crate) fn to_background(&self) -> Background {
        match self {
            Self::Solid(color) => Background::from(*color),
            Self::Linear(gradient) => gradient.background(gradient.angle),
        }
    }
}

impl From<Hsla> for SvgPaint {
    fn from(color: Hsla) -> Self {
        Self::Solid(color)
    }
}

impl From<Rgba> for SvgPaint {
    fn from(color: Rgba) -> Self {
        Self::Solid(color.into())
    }
}

impl From<LinearGradientSpec> for SvgPaint {
    fn from(gradient: LinearGradientSpec) -> Self {
        Self::Linear(gradient)
    }
}

#[cfg(test)]
mod tests {
    use super::LinearGradientSpec;
    use rgpui::{Hsla, linear_color_stop, rgb};

    /// 品牌渐变保留三个停止点与 315° 角度；超过 4 个停止点时截断。
    #[test]
    fn gradient_spec_brand_and_max_stops() {
        let brand = LinearGradientSpec::brand();
        assert_eq!(brand.angle, 315.0);
        assert_eq!(brand.stops.len(), 3);
        let first: Hsla = rgb(0x00a5f8).into();
        assert_eq!(brand.stops[0].color, first);
        let many = LinearGradientSpec::new(
            0.0,
            (0..8).map(|index| linear_color_stop(rgb(0x000000), index as f32 / 8.0)),
        );
        assert_eq!(many.stops.len(), LinearGradientSpec::MAX_STOPS);
    }
}
