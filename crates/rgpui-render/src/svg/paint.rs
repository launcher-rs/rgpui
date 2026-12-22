//! 矢量画刷模型：纯色、线性 / 径向 / 锥形渐变规格与分段渲染。
//!
//! `rgpui` 的 GPU 路径着色器单次绘制最多读取 4 个渐变停止点。本模块保留完整
//! 停止点列表，并在超过 4 个时把线性渐变拆成多段单次绘制（见
//! [`linear_gradient_segments`]），DOM 回退则直接输出全部停止点。

use rgpui::{
    Background, Hsla, LinearColorStop, Rgba, conic_gradient, linear_color_stop,
    multi_stop_linear_gradient, radial_gradient, rgb,
};

/// 线性渐变规格。
///
/// 与直接使用 `rgpui::Background` 不同，这里保留原始角度与停止点，便于动画
/// 每帧以新的角度重新构造渐变，也便于 DOM 回退把渐变序列化为 SVG 标记。
/// 停止点超过 4 个时渲染器会自动分段绘制，仍然保持完整的多段颜色过渡。
#[derive(Clone, Debug, PartialEq)]
pub struct LinearGradientSpec {
    /// 渐变角度（度）：0° 向上，顺时针增大。
    pub angle: f32,
    /// 颜色停止点，按位置升序排列；最多保留 [`Self::MAX_STOPS`] 个。
    pub stops: Vec<LinearColorStop>,
}

impl LinearGradientSpec {
    /// 单个线性渐变规格最多保留的停止点数（超出部分截断）。
    pub const MAX_STOPS: usize = 16;
    /// 核心 GPU 着色器单次绘制支持的停止点数。
    pub const SHADER_STOPS: usize = 4;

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

    /// 首个停止点的颜色（扫光/发光组合时的兜底底色）。
    pub(crate) fn base_color(&self) -> Option<Hsla> {
        self.stops.first().map(|stop| stop.color)
    }

    /// 以指定角度构造单次 `rgpui` 线性渐变（只取前 4 个停止点）。
    ///
    /// 停止点不足 2 个时退化为纯色，避免着色器读取未初始化的停止点。
    pub(crate) fn background(&self, angle: f32) -> Background {
        match self.stops.len() {
            0 => Background::from(Hsla::default()),
            1 => Background::from(self.stops[0].color),
            count => {
                multi_stop_linear_gradient(angle, &self.stops[..count.min(Self::SHADER_STOPS)])
            }
        }
    }

    /// 构造一次绘制所需的全部 `rgpui` 渐变背景。
    ///
    /// 停止点不超过 4 个时返回单个渐变；超过 4 个且位置严格递增时按段拆分，
    /// 每段都是一次最多 4 个停止点的 GPU 渐变绘制。
    pub(crate) fn backgrounds(&self, angle: f32) -> Vec<Background> {
        if self.stops.len() > Self::SHADER_STOPS && stops_are_strictly_increasing(&self.stops) {
            linear_gradient_segments(&self.stops)
                .into_iter()
                .map(|segment| {
                    let count = segment.len().min(Self::SHADER_STOPS);
                    multi_stop_linear_gradient(angle, &segment[..count])
                })
                .collect()
        } else {
            vec![self.background(angle)]
        }
    }
}

/// 径向渐变规格（中心与半径使用元素归一化坐标，0.0..=1.0）。
///
/// 与核心 `radial_gradient` 的单次绘制能力一致，最多使用前 4 个停止点。
#[derive(Clone, Debug, PartialEq)]
pub struct RadialGradientSpec {
    /// 中心 X（相对元素宽度归一化）。
    pub center_x: f32,
    /// 中心 Y（相对元素高度归一化）。
    pub center_y: f32,
    /// 半径（相对元素尺寸归一化）。
    pub radius: f32,
    /// 颜色停止点；最多保留 [`Self::MAX_STOPS`] 个。
    pub stops: Vec<LinearColorStop>,
}

impl RadialGradientSpec {
    /// 径向渐变规格保留的最大停止点数（与核心单次着色器能力一致）。
    pub const MAX_STOPS: usize = 4;

    /// 创建径向渐变规格，超出上限的停止点会被截断。
    pub fn new(
        center_x: f32,
        center_y: f32,
        radius: f32,
        stops: impl IntoIterator<Item = LinearColorStop>,
    ) -> Self {
        Self {
            center_x,
            center_y,
            radius,
            stops: stops.into_iter().take(Self::MAX_STOPS).collect(),
        }
    }

    /// 首个停止点的颜色。
    pub(crate) fn base_color(&self) -> Option<Hsla> {
        self.stops.first().map(|stop| stop.color)
    }

    /// 转为 `rgpui` 径向渐变背景。
    pub(crate) fn background(&self) -> Background {
        if self.stops.is_empty() {
            return Background::from(Hsla::default());
        }
        radial_gradient(self.center_x, self.center_y, self.radius, &self.stops)
    }
}

/// 锥形（扫描）渐变规格（中心使用元素归一化坐标，0.0..=1.0）。
///
/// 与核心 `conic_gradient` 的单次绘制能力一致，最多使用前 4 个停止点。
#[derive(Clone, Debug, PartialEq)]
pub struct ConicGradientSpec {
    /// 中心 X（相对元素宽度归一化）。
    pub center_x: f32,
    /// 中心 Y（相对元素高度归一化）。
    pub center_y: f32,
    /// 起始角度偏移（度）。
    pub angle_offset: f32,
    /// 颜色停止点；最多保留 [`Self::MAX_STOPS`] 个。
    pub stops: Vec<LinearColorStop>,
}

impl ConicGradientSpec {
    /// 锥形渐变规格保留的最大停止点数（与核心单次着色器能力一致）。
    pub const MAX_STOPS: usize = 4;

    /// 创建锥形渐变规格，超出上限的停止点会被截断。
    pub fn new(
        center_x: f32,
        center_y: f32,
        angle_offset: f32,
        stops: impl IntoIterator<Item = LinearColorStop>,
    ) -> Self {
        Self {
            center_x,
            center_y,
            angle_offset,
            stops: stops.into_iter().take(Self::MAX_STOPS).collect(),
        }
    }

    /// 首个停止点的颜色。
    pub(crate) fn base_color(&self) -> Option<Hsla> {
        self.stops.first().map(|stop| stop.color)
    }

    /// 转为 `rgpui` 锥形渐变背景。
    pub(crate) fn background(&self) -> Background {
        if self.stops.is_empty() {
            return Background::from(Hsla::default());
        }
        conic_gradient(self.center_x, self.center_y, self.angle_offset, &self.stops)
    }
}

/// 矢量路径的填充/描边画刷：纯色或线性 / 径向 / 锥形渐变。
///
/// 使用本 crate 自有的画刷模型而非直接依赖 `rgpui::Background` 的内部字段，
/// 既让 DOM 回退能把渐变序列化为 SVG 标记，也保持扩展库与核心颜色内部表示
/// 之间的清晰边界。
#[derive(Clone, Debug, PartialEq)]
pub enum SvgPaint {
    /// 纯色。
    Solid(Hsla),
    /// 线性渐变。
    Linear(LinearGradientSpec),
    /// 径向渐变。
    Radial(RadialGradientSpec),
    /// 锥形渐变。
    Conic(ConicGradientSpec),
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

    /// 创建径向渐变画刷。
    pub fn radial(gradient: RadialGradientSpec) -> Self {
        Self::Radial(gradient)
    }

    /// 创建锥形渐变画刷。
    pub fn conic(gradient: ConicGradientSpec) -> Self {
        Self::Conic(gradient)
    }

    /// 首个停止点（或纯色本身）的颜色，用于扫光组合时的兜底底色。
    pub(crate) fn base_color(&self) -> Option<Hsla> {
        match self {
            Self::Solid(color) => Some(*color),
            Self::Linear(gradient) => gradient.base_color(),
            Self::Radial(gradient) => gradient.base_color(),
            Self::Conic(gradient) => gradient.base_color(),
        }
    }

    /// 生成一次绘制所需的 `rgpui` 背景；线性渐变超过 4 个停止点时拆成多段。
    pub(crate) fn backgrounds(&self) -> Vec<Background> {
        match self {
            Self::Solid(color) => vec![Background::from(*color)],
            Self::Linear(gradient) => gradient.backgrounds(gradient.angle),
            Self::Radial(gradient) => vec![gradient.background()],
            Self::Conic(gradient) => vec![gradient.background()],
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

impl From<RadialGradientSpec> for SvgPaint {
    fn from(gradient: RadialGradientSpec) -> Self {
        Self::Radial(gradient)
    }
}

impl From<ConicGradientSpec> for SvgPaint {
    fn from(gradient: ConicGradientSpec) -> Self {
        Self::Conic(gradient)
    }
}

/// 停止点位置是否严格递增（允许落在 0..=1 之外，由着色器钳制）。
fn stops_are_strictly_increasing(stops: &[LinearColorStop]) -> bool {
    stops
        .windows(2)
        .all(|pair| pair[1].percentage > pair[0].percentage)
}

/// 把超过单次绘制上限的线性渐变拆成多段停止点列表。
///
/// 每段最多 4 个停止点，覆盖相邻两个原始停止点之间的颜色过渡。中间段在起点前
/// 有一小段透明→不透明的淡入、终点后有一段不透明→透明的淡出，相邻段按顺序绘制
/// 时后一段覆盖前一段的淡出区，因此分段边界颜色连续且不会漏出背景。
///
/// 调用方需保证 `stops` 至少 5 个且位置严格递增、按百分比升序排列。
pub(crate) fn linear_gradient_segments(stops: &[LinearColorStop]) -> Vec<Vec<LinearColorStop>> {
    debug_assert!(stops.len() > LinearGradientSpec::SHADER_STOPS);
    let min_gap = stops
        .windows(2)
        .map(|pair| pair[1].percentage - pair[0].percentage)
        .fold(f32::INFINITY, f32::min);
    // 淡入/淡出宽度取最小段宽度的十分之一，保证不越过相邻原始停止点。
    let delta = (min_gap * 0.1).clamp(1e-4, 1e-2);

    let last_index = stops.len() - 1;
    let mut segments = Vec::with_capacity(last_index);
    for index in 0..last_index {
        let start = stops[index];
        let end = stops[index + 1];
        let is_first = index == 0;
        let is_last = index + 1 == last_index;
        let mut segment = Vec::with_capacity(4);

        if is_first {
            // 首段：渐变起点之前（百分比 0..start）保持起始颜色且不透明。
            if start.percentage > 0.0 {
                segment.push(linear_color_stop(start.color, 0.0));
            }
            segment.push(start);
        } else {
            // 非首段：从透明淡入，避免覆盖前一段的颜色。
            segment.push(linear_color_stop(
                start.color.opacity(0.0),
                (start.percentage - delta).max(0.0),
            ));
            segment.push(start);
        }

        segment.push(end);

        if is_last {
            // 末段：渐变终点之后（end..1）保持结束颜色且不透明。
            if end.percentage < 1.0 {
                segment.push(linear_color_stop(end.color, 1.0));
            }
        } else {
            // 非末段：在结束处淡出，由下一段覆盖淡出区域。
            segment.push(linear_color_stop(
                end.color.opacity(0.0),
                (end.percentage + delta).min(1.0),
            ));
        }

        debug_assert!(segment.len() <= LinearGradientSpec::SHADER_STOPS);
        segments.push(segment);
    }
    segments
}

#[cfg(test)]
mod tests {
    use super::{
        ConicGradientSpec, LinearGradientSpec, RadialGradientSpec, SvgPaint,
        linear_gradient_segments,
    };
    use rgpui::{Hsla, linear_color_stop, rgb};

    /// 品牌渐变保留三个停止点与 315° 角度；超过上限的停止点被截断。
    #[test]
    fn gradient_spec_brand_and_max_stops() {
        let brand = LinearGradientSpec::brand();
        assert_eq!(brand.angle, 315.0);
        assert_eq!(brand.stops.len(), 3);
        let first: Hsla = rgb(0x00a5f8).into();
        assert_eq!(brand.stops[0].color, first);
        let many = LinearGradientSpec::new(
            0.0,
            (0..32).map(|index| linear_color_stop(rgb(0x000000), index as f32 / 32.0)),
        );
        assert_eq!(many.stops.len(), LinearGradientSpec::MAX_STOPS);
    }

    /// 不超过 4 个停止点时只产生单次绘制；超过时按段拆分且每段最多 4 个停止点。
    #[test]
    fn linear_gradient_segments_cover_whole_range() {
        let four = LinearGradientSpec::new(
            90.0,
            (0..4).map(|index| linear_color_stop(rgb(0x102030), index as f32 / 3.0)),
        );
        assert_eq!(four.backgrounds(90.0).len(), 1);

        let stops: Vec<_> = (0..7)
            .map(|index| linear_color_stop(rgb(0x102030 + index * 0x0f0f0f), index as f32 / 6.0))
            .collect();
        let spec = LinearGradientSpec::new(45.0, stops.clone());
        let backgrounds = spec.backgrounds(45.0);
        assert_eq!(backgrounds.len(), 6);

        let segments = linear_gradient_segments(&stops);
        assert_eq!(segments.len(), 6);
        for (index, segment) in segments.iter().enumerate() {
            assert!(!segment.is_empty());
            assert!(
                segment.len() <= LinearGradientSpec::SHADER_STOPS,
                "第 {index} 段停止点超过着色器上限：{}",
                segment.len()
            );
            let positions: Vec<f32> = segment.iter().map(|stop| stop.percentage).collect();
            assert!(
                positions.windows(2).all(|pair| pair[0] <= pair[1]),
                "第 {index} 段停止点位置必须单调：{positions:?}"
            );
            assert!(positions.iter().all(|p| (0.0..=1.0).contains(p)));
            assert_eq!(segment[1..].len(), segment.len() - 1);
            assert!(
                segment
                    .iter()
                    .any(|stop| stop.percentage == stops[index].percentage
                        && stop.color == stops[index].color),
                "第 {index} 段缺少起点颜色"
            );
            assert!(
                segment
                    .iter()
                    .any(|stop| stop.percentage == stops[index + 1].percentage
                        && stop.color == stops[index + 1].color),
                "第 {index} 段缺少终点颜色"
            );
        }
        // 首段从 0 开始不透明，末段覆盖到 1。
        assert_eq!(segments[0][0].percentage, 0.0);
        assert_eq!(segments[0][0].color, stops[0].color);
        let last = segments.last().unwrap();
        assert_eq!(last.last().unwrap().percentage, 1.0);
        assert_eq!(last.last().unwrap().color, stops[6].color);
        // 中间段首尾透明淡入/淡出，防止覆盖相邻段。
        let interior = &segments[2];
        assert_eq!(interior[0].color.a, 0.0);
        assert!(interior[1].color.a > 0.0);
        assert_eq!(interior.last().unwrap().color.a, 0.0);
    }

    /// 重复停止点位置（硬切换）时不走分段，退化为单次 4 点绘制，避免除零。
    #[test]
    fn non_monotonic_stops_fall_back_to_single_pass() {
        let stops = vec![
            linear_color_stop(rgb(0xff0000), 0.0),
            linear_color_stop(rgb(0x00ff00), 0.2),
            linear_color_stop(rgb(0x00ff00), 0.2),
            linear_color_stop(rgb(0x0000ff), 0.4),
            linear_color_stop(rgb(0xffff00), 0.6),
            linear_color_stop(rgb(0x00ffff), 0.8),
            linear_color_stop(rgb(0xffffff), 1.0),
        ];
        let spec = LinearGradientSpec::new(0.0, stops);
        assert_eq!(spec.backgrounds(0.0).len(), 1);
    }

    /// 径向/锥形规格保留前 4 个停止点并生成对应背景，单停止点退化为纯色背景。
    #[test]
    fn radial_and_conic_specs_build_backgrounds() {
        let radial = RadialGradientSpec::new(
            0.5,
            0.5,
            0.75,
            (0..8).map(|index| linear_color_stop(rgb(0xffffff), index as f32 / 8.0)),
        );
        assert_eq!(radial.stops.len(), RadialGradientSpec::MAX_STOPS);
        let radial_paint = SvgPaint::from(radial);
        let radial_bg = radial_paint.backgrounds();
        assert_eq!(radial_bg.len(), 1);
        assert!(format!("{:?}", radial_bg[0]).starts_with("RadialGradient"));
        assert!(radial_paint.base_color().is_some());

        let conic = ConicGradientSpec::new(
            0.5,
            0.5,
            90.0,
            [
                linear_color_stop(rgb(0xff0000), 0.0),
                linear_color_stop(rgb(0x00ff00), 0.5),
                linear_color_stop(rgb(0x0000ff), 1.0),
            ],
        );
        let conic_bg = SvgPaint::conic(conic).backgrounds();
        assert_eq!(conic_bg.len(), 1);
        assert!(format!("{:?}", conic_bg[0]).starts_with("ConicGradient"));

        // 无停止点的渐变退化为透明纯色，不产生越界/除零。
        let empty = SvgPaint::radial(RadialGradientSpec::new(0.5, 0.5, 0.5, []));
        assert!(empty.backgrounds()[0].as_solid().is_some());
    }
}
