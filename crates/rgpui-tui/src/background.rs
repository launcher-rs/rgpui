//! `rgpui::Background` 的非纯色采样（线性/径向/锥形渐变、棋盘格、斜纹）。
//!
//! `Background` 的字段是 `pub(crate)`，外部只能通过公开的 `Serialize` 契约
//! （serde 字段名与十六进制颜色）读出参数。采样公式逐行对照
//! `rgpui-wgpu/src/shaders.wgsl` 的 `prepare_gradient_color` / `gradient_color`，
//! 包括其 sRGB 与 Oklab 插值里的颜色空间转换顺序。
#![allow(clippy::excessive_precision)]

use rgpui::Background;

const STOP_COUNT: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ColorSpace {
    Srgb,
    Oklab,
}

#[derive(Clone, Copy)]
pub(crate) struct Stops {
    colors: [[f32; 4]; STOP_COUNT],
    percentages: [f32; STOP_COUNT],
    stop_count: u32,
    color_space: ColorSpace,
}

impl Stops {
    fn mix_pair(&self, a: usize, b: usize, local_t: f32) -> [f32; 4] {
        let t = local_t.clamp(0.0, 1.0);
        let from = self.colors[a];
        let to = self.colors[b];
        let mixed = [
            from[0] + (to[0] - from[0]) * t,
            from[1] + (to[1] - from[1]) * t,
            from[2] + (to[2] - from[2]) * t,
            from[3] + (to[3] - from[3]) * t,
        ];
        let rgb = match self.color_space {
            ColorSpace::Srgb => srgb_to_linear([mixed[0], mixed[1], mixed[2]]),
            ColorSpace::Oklab => oklab_to_linear_srgb([mixed[0], mixed[1], mixed[2]]),
        };
        [rgb[0], rgb[1], rgb[2], mixed[3]]
    }

    fn sample(&self, t: f32) -> [f32; 4] {
        let count = if self.stop_count > 0 {
            self.stop_count.min(STOP_COUNT as u32) as usize
        } else {
            2
        };
        let p = &self.percentages;
        if count == 2 {
            let local_t = (t - p[0]) / (p[1] - p[0]);
            return self.mix_pair(0, 1, local_t);
        }
        if count == 3 {
            if t < p[1] {
                let local_t = (t - p[0]) / (p[1] - p[0]);
                return self.mix_pair(0, 1, local_t);
            }
            let local_t = (t - p[1]) / (p[2] - p[1]);
            return self.mix_pair(1, 2, local_t);
        }
        if t < p[1] {
            let local_t = (t - p[0]) / (p[1] - p[0]);
            self.mix_pair(0, 1, local_t)
        } else if t < p[2] {
            let local_t = (t - p[1]) / (p[2] - p[1]);
            self.mix_pair(1, 2, local_t)
        } else {
            let local_t = (t - p[2]) / (p[3] - p[2]);
            self.mix_pair(2, 3, local_t)
        }
    }
}

/// 解析后的背景。颜色分量语义与 WGSL 着色器输出一致，直接参与 CPU 混合。
pub(crate) enum PaintBackground {
    Solid([f32; 4]),
    Linear {
        angle: f32,
        stops: Stops,
    },
    Radial {
        center: [f32; 2],
        radius: [f32; 2],
        stops: Stops,
    },
    Conic {
        center: [f32; 2],
        stops: Stops,
    },
    PatternSlash {
        solid: [f32; 4],
        encoded_height: f32,
    },
    Checkerboard {
        solid: [f32; 4],
        size: f32,
    },
}

impl PaintBackground {
    pub(crate) fn parse(background: &Background) -> Option<Self> {
        if let Some(solid) = background.as_solid() {
            let rgba = solid.to_rgb();
            return Some(Self::Solid([rgba.r, rgba.g, rgba.b, rgba.a]));
        }
        let value = serde_json::to_value(background).ok()?;
        let tag = value.get("tag")?.as_str()?;
        match tag {
            "LinearGradient" => Some(Self::Linear {
                angle: json_f32(value.get("gradient_angle_or_pattern_height")?)?,
                stops: parse_stops(&value)?,
            }),
            "RadialGradient" => Some(Self::Radial {
                center: json_vec2(value.get("center")?)?,
                radius: json_vec2(value.get("radius")?)?,
                stops: parse_stops(&value)?,
            }),
            "ConicGradient" => Some(Self::Conic {
                center: json_vec2(value.get("center")?)?,
                stops: parse_stops(&value)?,
            }),
            "PatternSlash" => Some(Self::PatternSlash {
                solid: parse_color(value.get("solid")?.as_str()?)?,
                encoded_height: json_f32(value.get("gradient_angle_or_pattern_height")?)?,
            }),
            "Checkerboard" => Some(Self::Checkerboard {
                solid: parse_color(value.get("solid")?.as_str()?)?,
                size: json_f32(value.get("gradient_angle_or_pattern_height")?)?,
            }),
            _ => None,
        }
    }

    /// 纯色背景可继续走快速路径；其余类型必须逐像素/逐格采样。
    pub(crate) fn solid_color(&self) -> Option<[f32; 4]> {
        match self {
            Self::Solid(color) => Some(*color),
            _ => None,
        }
    }

    pub(crate) fn sample(
        &self,
        position: [f32; 2],
        bounds_origin: [f32; 2],
        bounds_size: [f32; 2],
    ) -> [f32; 4] {
        let [sx, sy] = bounds_size;
        let half_size = [sx / 2.0, sy / 2.0];
        match self {
            Self::Solid(color) => *color,
            Self::Linear { angle, stops } => {
                let radians = (angle % 360.0 - 90.0) * std::f32::consts::PI / 180.0;
                let mut direction = [radians.cos(), radians.sin()];
                if sx > sy {
                    direction[1] *= sy / sx;
                } else {
                    direction[0] *= sx / sy;
                }
                let center = [
                    bounds_origin[0] + half_size[0],
                    bounds_origin[1] + half_size[1],
                ];
                let center_to_point = [position[0] - center[0], position[1] - center[1]];
                let direction_length = direction[0].hypot(direction[1]);
                let mut t = if direction_length > 0.0 {
                    (center_to_point[0] * direction[0] + center_to_point[1] * direction[1])
                        / direction_length
                } else {
                    0.0
                };
                if direction[0].abs() > direction[1].abs() {
                    t = (t + half_size[0]) / sx;
                } else {
                    t = (t + half_size[1]) / sy;
                }
                stops.sample(t)
            }
            Self::Radial {
                center,
                radius,
                stops,
            } => {
                let gradient_center = [
                    bounds_origin[0] + half_size[0] + center[0] * sx,
                    bounds_origin[1] + half_size[1] + center[1] * sy,
                ];
                let gradient_radius = (radius[0] * sx).hypot(radius[1] * sy);
                let center_to_point = [
                    position[0] - gradient_center[0],
                    position[1] - gradient_center[1],
                ];
                let t = if gradient_radius > 0.0 {
                    (center_to_point[0].hypot(center_to_point[1]) / gradient_radius).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                stops.sample(t)
            }
            Self::Conic { center, stops } => {
                let gradient_center = [
                    bounds_origin[0] + half_size[0] + center[0] * sx,
                    bounds_origin[1] + half_size[1] + center[1] * sy,
                ];
                let center_to_point = [
                    position[0] - gradient_center[0],
                    position[1] - gradient_center[1],
                ];
                let mut angle = center_to_point[1].atan2(center_to_point[0]);
                if angle < 0.0 {
                    angle += 2.0 * std::f32::consts::PI;
                }
                stops.sample(angle / (2.0 * std::f32::consts::PI))
            }
            Self::PatternSlash {
                solid,
                encoded_height,
            } => {
                let mut color = *solid;
                let encoded = *encoded_height;
                let pattern_width = (encoded / 65535.0) / 255.0;
                let pattern_interval = (encoded % 65535.0) / 255.0;
                let pattern_height = pattern_width + pattern_interval;
                if !pattern_height.is_finite() || pattern_height <= 0.0 {
                    color[3] = 0.0;
                    return color;
                }
                let stripe_angle = std::f32::consts::FRAC_PI_4;
                let pattern_period = pattern_height * stripe_angle.sin();
                if !pattern_period.is_finite() || pattern_period <= 0.0 {
                    color[3] = 0.0;
                    return color;
                }
                let (sin, cos) = stripe_angle.sin_cos();
                let relative = [
                    position[0] - bounds_origin[0],
                    position[1] - bounds_origin[1],
                ];
                // WGSL mat2x2 按列填充：(cos, -sin), (sin, cos) → x' = cos*x + sin*y。
                let rotated_x = cos * relative[0] + sin * relative[1];
                let pattern = rotated_x % pattern_period;
                let distance = pattern.min(pattern_period - pattern)
                    - pattern_period * (pattern_width / pattern_height) / 2.0;
                color[3] *= (0.5 - distance).clamp(0.0, 1.0);
                color
            }
            Self::Checkerboard { solid, size } => {
                let mut color = *solid;
                let size = *size;
                if !size.is_finite() || size <= 0.0 {
                    color[3] = 0.0;
                    return color;
                }
                let relative = [
                    position[0] - bounds_origin[0],
                    position[1] - bounds_origin[1],
                ];
                let x_index = (relative[0] / size).floor();
                let y_index = (relative[1] / size).floor();
                let should_be_colored = (x_index + y_index) % 2.0;
                color[3] *= should_be_colored.clamp(0.0, 1.0);
                color
            }
        }
    }
}

fn json_f32(value: &serde_json::Value) -> Option<f32> {
    value.as_f64().map(|v| v as f32)
}

fn json_vec2(value: &serde_json::Value) -> Option<[f32; 2]> {
    let array = value.as_array()?;
    Some([json_f32(array.first()?)?, json_f32(array.get(1)?)?])
}

fn parse_stops(value: &serde_json::Value) -> Option<Stops> {
    let colors = value.get("colors")?.as_array()?;
    if colors.len() < STOP_COUNT {
        return None;
    }
    let mut stop_colors = [[0.0f32; 4]; STOP_COUNT];
    let mut percentages = [0.0f32; STOP_COUNT];
    for (index, stop) in colors.iter().take(STOP_COUNT).enumerate() {
        stop_colors[index] = parse_color(stop.get("color")?.as_str()?)?;
        percentages[index] = json_f32(stop.get("percentage")?)?;
    }
    let stop_count = value.get("stop_count")?.as_u64()? as u32;
    let color_space = match value.get("color_space")?.as_str()? {
        "Oklab" => ColorSpace::Oklab,
        _ => ColorSpace::Srgb,
    };
    for color in &mut stop_colors {
        let converted = match color_space {
            ColorSpace::Srgb => linear_to_srgb([color[0], color[1], color[2]]),
            ColorSpace::Oklab => linear_srgb_to_oklab([color[0], color[1], color[2]]),
        };
        color[0] = converted[0];
        color[1] = converted[1];
        color[2] = converted[2];
    }
    Some(Stops {
        colors: stop_colors,
        percentages,
        stop_count,
        color_space,
    })
}

/// serde 把 `Hsla` 序列化为 `#rrggbbaa` 十六进制字符串。
fn parse_color(hex: &str) -> Option<[f32; 4]> {
    let hex = hex.strip_prefix('#')?;
    if hex.len() != 8 {
        return None;
    }
    let byte = |range: std::ops::Range<usize>| -> Option<f32> {
        let value = u8::from_str_radix(hex.get(range)?, 16).ok()?;
        Some(value as f32 / 255.0)
    };
    Some([byte(0..2)?, byte(2..4)?, byte(4..6)?, byte(6..8)?])
}

fn srgb_to_linear_component(value: f32) -> f32 {
    if value < 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb_component(value: f32) -> f32 {
    if value < 0.0031308 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

fn srgb_to_linear(rgb: [f32; 3]) -> [f32; 3] {
    [
        srgb_to_linear_component(rgb[0]),
        srgb_to_linear_component(rgb[1]),
        srgb_to_linear_component(rgb[2]),
    ]
}

fn linear_to_srgb(rgb: [f32; 3]) -> [f32; 3] {
    [
        linear_to_srgb_component(rgb[0]),
        linear_to_srgb_component(rgb[1]),
        linear_to_srgb_component(rgb[2]),
    ]
}

fn linear_srgb_to_oklab(rgb: [f32; 3]) -> [f32; 3] {
    let l = 0.4122214708 * rgb[0] + 0.5363325363 * rgb[1] + 0.0514459929 * rgb[2];
    let m = 0.2119034982 * rgb[0] + 0.6806995451 * rgb[1] + 0.1073969566 * rgb[2];
    let s = 0.0883024619 * rgb[0] + 0.2817188376 * rgb[1] + 0.6299787005 * rgb[2];
    let l_ = l.powf(1.0 / 3.0);
    let m_ = m.powf(1.0 / 3.0);
    let s_ = s.powf(1.0 / 3.0);
    [
        0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_,
        1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_,
        0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_,
    ]
}

fn oklab_to_linear_srgb(lab: [f32; 3]) -> [f32; 3] {
    let l_ = lab[0] + 0.3963377774 * lab[1] + 0.2158037573 * lab[2];
    let m_ = lab[0] - 0.1055613458 * lab[1] - 0.0638541728 * lab[2];
    let s_ = lab[0] - 0.0894841775 * lab[1] - 1.2914855480 * lab[2];
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    [
        4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use rgpui::{hsla, linear_color_stop, linear_gradient, rgb};

    fn assert_rgb_close(actual: [f32; 4], expected: [f32; 3], tolerance: f32) {
        for (index, expected) in expected.into_iter().enumerate() {
            assert!(
                (actual[index] - expected).abs() <= tolerance,
                "channel {index}: {:?} != {expected} ({actual:?})",
                actual[index]
            );
        }
        assert!(
            (actual[3] - 1.0).abs() <= tolerance,
            "alpha {:?}",
            actual[3]
        );
    }

    #[test]
    fn linear_gradient_matches_wgsl_color_space_pipeline() {
        let background = linear_gradient(
            90.0,
            linear_color_stop(rgb(0x000000), 0.0),
            linear_color_stop(rgb(0xFFFFFF), 1.0),
        );
        let paint = PaintBackground::parse(&background).unwrap();
        assert!(paint.solid_color().is_none());
        let origin = [0.0, 0.0];
        let size = [100.0, 20.0];
        assert_rgb_close(paint.sample([0.0, 10.0], origin, size), [0.0; 3], 1e-4);
        assert_rgb_close(paint.sample([100.0, 10.0], origin, size), [1.0; 3], 1e-4);
        // WGSL 在 sRGB 分支先把 stop 当线性值编码、混合、再解码，中点因此是 0.214。
        let mid = paint.sample([50.0, 10.0], origin, size);
        assert_rgb_close(mid, [0.21404114; 3], 2e-3);

        let oklab = linear_gradient(
            90.0,
            linear_color_stop(rgb(0x000000), 0.0),
            linear_color_stop(rgb(0xFFFFFF), 1.0),
        )
        .color_space(rgpui::ColorSpace::Oklab);
        let paint = PaintBackground::parse(&oklab).unwrap();
        // 黑白在 Oklab 的中点 L=0.5 换回线性 sRGB 是 0.125。
        assert_rgb_close(paint.sample([50.0, 10.0], origin, size), [0.125; 3], 2e-3);
    }

    #[test]
    fn multi_stop_linear_gradient_breaks_at_interior_stops() {
        let background = rgpui::multi_stop_linear_gradient(
            90.0,
            &[
                linear_color_stop(rgb(0xFF0000), 0.0),
                linear_color_stop(rgb(0x00FF00), 0.25),
                linear_color_stop(rgb(0x0000FF), 1.0),
            ],
        );
        let paint = PaintBackground::parse(&background).unwrap();
        let origin = [0.0, 0.0];
        let size = [100.0, 10.0];
        assert_rgb_close(
            paint.sample([0.0, 5.0], origin, size),
            [1.0, 0.0, 0.0],
            2e-3,
        );
        assert_rgb_close(
            paint.sample([25.0, 5.0], origin, size),
            [0.0, 1.0, 0.0],
            2e-3,
        );
        assert_rgb_close(
            paint.sample([100.0, 5.0], origin, size),
            [0.0, 0.0, 1.0],
            2e-3,
        );
    }

    #[test]
    fn radial_and_conic_gradients_sample_position_from_bounds() {
        let radial = rgpui::radial_gradient(
            0.0,
            0.0,
            0.5,
            &[
                linear_color_stop(rgb(0xFFFFFF), 0.0),
                linear_color_stop(rgb(0x000000), 1.0),
            ],
        );
        let paint = PaintBackground::parse(&radial).unwrap();
        let origin = [0.0, 0.0];
        let size = [60.0, 60.0];
        // 中心 = bounds 中心，半径 = length([0.5,0.5]*[60,60]) ≈ 42.43。
        assert_rgb_close(paint.sample([30.0, 30.0], origin, size), [1.0; 3], 2e-3);
        assert_rgb_close(
            paint.sample([30.0 + 42.43, 30.0], origin, size),
            [0.0; 3],
            2e-3,
        );

        let conic = rgpui::conic_gradient(
            0.0,
            0.0,
            0.0,
            &[
                linear_color_stop(rgb(0xFF0000), 0.0),
                linear_color_stop(rgb(0x0000FF), 1.0),
            ],
        );
        let paint = PaintBackground::parse(&conic).unwrap();
        let bounds_size = [100.0, 100.0];
        // 正右方角度 0 -> t=0 纯红；正下方 π/2 -> t=0.25；正左方 π -> t=0.5。
        assert_rgb_close(
            paint.sample([60.0, 50.0], origin, bounds_size),
            [1.0, 0.0, 0.0],
            2e-3,
        );
        let down = paint.sample([50.0, 60.0], origin, bounds_size);
        assert!(down[0] > down[2] && down[0] > 0.0 && down[2] > 0.0);
        let left = paint.sample([40.0, 50.0], origin, bounds_size);
        assert_rgb_close(left, [0.21404114, 0.0, 0.21404114], 3e-3);
    }

    #[test]
    fn checkerboard_and_pattern_slash_toggle_alpha() {
        let checker = rgpui::checkerboard(rgb(0xFF0000), 10.0);
        let paint = PaintBackground::parse(&checker).unwrap();
        let origin = [0.0, 0.0];
        let size = [40.0, 40.0];
        for (position, visible) in [
            ([5.0, 5.0], false),
            ([15.0, 5.0], true),
            ([5.0, 15.0], true),
            ([15.0, 15.0], false),
        ] {
            let color = paint.sample(position, origin, size);
            assert_eq!(color[0], 1.0);
            assert_eq!(color[3], if visible { 1.0 } else { 0.0 });
        }

        let pattern = rgpui::pattern_slash(hsla(0.333, 1.0, 0.5, 1.0), 2.0, 2.0);
        let paint = PaintBackground::parse(&pattern).unwrap();
        let on_stripe = paint.sample([0.0, 0.0], origin, size);
        assert_eq!(on_stripe[3], 1.0);
        // rotated_x = (x + y)/√2；周期 ≈ 2.828，x=y=1 时落在条纹间隙中央。
        let in_gap = paint.sample([1.0, 1.0], origin, size);
        assert_eq!(in_gap[3], 0.0);
    }
}
