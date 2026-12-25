//! Lottie 帧求值：把合成与帧号转成可直接绘制的矢量形状、文本、图片与遮罩。
//!
//! 求值顺序遵循 Lottie 的图层与形状组绘制约定：图层按反向索引绘制（索引 0 在最上），
//! 形状组内按出现顺序累积几何、修剪路径、重复器、圆角与画刷，并在组末尾折叠组变换与
//! 不透明度。预合成层按 `assets` 递归求值并限制最大深度，防止循环引用。
//! 所有结果均为纯数据，不含系统时钟或窗口句柄，便于确定性单测与回放对比。

use rgpui::{FillRule, Hsla, LineCap, LineJoin, Rgba, linear_color_stop};

use crate::svg::{ConicGradientSpec, LinearGradientSpec, RadialGradientSpec, SvgPaint};

use super::expr::LottieEvalContext;
use super::geom::{LottieAffine, LottieBezierPath};
use super::model::{
    LottieAsset, LottieBlendMode, LottieComposition, LottieDash, LottieEffect, LottieGradient,
    LottieLayer, LottieLayerKind, LottieMaskMode, LottieProperty, LottieShapeItem,
    LottieTextDocument, LottieTransform, LottieValue,
};

/// 最大预合成嵌套深度（防御循环 `refId`）。
const MAX_PRECOMP_DEPTH: usize = 8;
/// 重复器最大副本数（防御恶意 `c` 值）。
const MAX_REPEATER_COPIES: usize = 64;

/// 单次求值的时间与合成上下文（帧号 + 帧率/尺寸），统一驱动关键帧与表达式采样。
#[derive(Clone, Copy)]
struct EvalTime<'a> {
    /// 当前合成帧号。
    frame: f32,
    /// 当前合成上下文。
    context: &'a LottieEvalContext,
}

impl<'a> EvalTime<'a> {
    /// 绑定帧号与上下文。
    fn new(frame: f32, context: &'a LottieEvalContext) -> Self {
        Self { frame, context }
    }

    /// 按当前帧号与上下文采样属性（含表达式执行）。
    fn sample(self, property: &LottieProperty) -> LottieValue {
        property.sample_with_context(self.frame, self.context)
    }
}

/// 单条可绘制的 Lottie 形状（已烘焙到合成坐标系）。
#[derive(Clone, Debug, PartialEq)]
pub struct LottieShape {
    /// 贝塞尔路径（合成坐标系）。
    pub path: LottieBezierPath,
    /// 等价 SVG path 数据（供 `SvgPath` 元素或调试复用）。
    pub svg_path: String,
    /// 填充画刷与规则。
    pub fill: Option<(SvgPaint, FillRule)>,
    /// 描边画刷与参数。
    pub stroke: Option<(SvgPaint, LottieStrokeStyle)>,
    /// 所属图层/形状名（调试与事件定位用）。
    pub name: String,
}

/// Lottie 描边参数。
#[derive(Clone, Debug, PartialEq)]
pub struct LottieStrokeStyle {
    /// 线宽（合成坐标系）。
    pub width: f32,
    /// 端点形状。
    pub line_cap: LineCap,
    /// 拐角形状。
    pub line_join: LineJoin,
    /// 斜接上限。
    pub miter_limit: f32,
    /// 虚线样式（实线/间隔交替，空表示实线）。
    pub dashes: Vec<f32>,
    /// 虚线相位偏移（合成坐标系）。
    pub dash_offset: f32,
}

/// 求值后的图层效果（参数已按帧采样）。
#[derive(Clone, Debug, PartialEq)]
pub enum LottieEffectDraw {
    /// 高斯模糊。
    GaussianBlur {
        /// 模糊半径（合成坐标系）。
        radius: f32,
    },
    /// 投影。
    DropShadow {
        /// 阴影颜色（已含累计不透明度）。
        color: Hsla,
        /// 方向角（度）。
        direction: f32,
        /// 偏移距离（合成坐标系）。
        distance: f32,
        /// 柔和度（合成坐标系）。
        softness: f32,
    },
    /// 纯色填充覆盖。
    Fill {
        /// 填充颜色（已含累计不透明度）。
        color: Hsla,
    },
}

/// 文本层求值结果（样式已解析，排版交给核心文本系统）。
#[derive(Clone, Debug, PartialEq)]
pub struct LottieTextDraw {
    /// 文本内容（已按帧采样）。
    pub text: String,
    /// 基线起点（合成坐标系）。
    pub origin: [f32; 2],
    /// 字号（合成坐标系，已乘仿射缩放）。
    pub font_size: f32,
    /// 行高（合成坐标系）。
    pub line_height: f32,
    /// 对齐：0=左，1=右，2=居中。
    pub justification: u8,
    /// 填充颜色。
    pub fill: Option<Hsla>,
    /// 描边颜色与宽度。
    pub stroke: Option<(Hsla, f32)>,
    /// 文本旋转角（度，从仿射提取）。
    pub rotation: f32,
    /// 字体名（对应 `fonts.list[].fName`；为空表示系统默认字体）。
    pub font_name: String,
    /// 所属图层名。
    pub name: String,
}

/// 图片层求值结果（携带合成坐标系下的四边形与资源引用）。
#[derive(Clone, Debug, PartialEq)]
pub struct LottieImageDraw {
    /// 资源 ID（对应 [`LottieAsset::Image`] 的 `id`）。
    pub asset_id: String,
    /// 资源路径（供调用方解析外部图片）。
    pub path: String,
    /// 四边形四角：左上、右上、右下、左下（合成坐标系）。
    pub corners: [[f32; 2]; 4],
    /// 累计不透明度 `0..=1`。
    pub opacity: f32,
    /// 所属图层名。
    pub name: String,
}

/// 图层遮罩求值结果（路径已烘焙到合成坐标系）。
#[derive(Clone, Debug, PartialEq)]
pub struct LottieMaskDraw {
    /// 遮罩合成模式。
    pub mode: LottieMaskMode,
    /// 遮罩路径。
    pub path: LottieBezierPath,
    /// 不透明度 `0..=1`。
    pub opacity: f32,
    /// 是否反转遮罩。
    pub inverted: bool,
}

/// 单个图层的求值结果（携带图层级遮罩，便于渲染时分组裁剪）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LottieLayerFrame {
    /// 图层名。
    pub name: String,
    /// 按绘制顺序排列的形状。
    pub shapes: Vec<LottieShape>,
    /// 按绘制顺序排列的文本。
    pub texts: Vec<LottieTextDraw>,
    /// 按绘制顺序排列的图片。
    pub images: Vec<LottieImageDraw>,
    /// 图层遮罩（空表示不裁剪）。
    pub masks: Vec<LottieMaskDraw>,
    /// 图层混合模式。
    pub blend_mode: LottieBlendMode,
    /// 图层效果（按出现顺序应用）。
    pub effects: Vec<LottieEffectDraw>,
}

/// 一帧求值结果。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LottieFrame {
    /// 求值所使用的帧号。
    pub frame: f32,
    /// 合成视口 `[x, y, width, height]`（用于等比映射到元素 bounds）。
    pub view_box: [f32; 4],
    /// 按绘制顺序（先画在下）排列的形状汇总。
    pub shapes: Vec<LottieShape>,
    /// 按绘制顺序排列的文本汇总。
    pub texts: Vec<LottieTextDraw>,
    /// 按绘制顺序排列的图片汇总。
    pub images: Vec<LottieImageDraw>,
    /// 按绘制顺序排列的图层帧（含遮罩分组）。
    pub layers: Vec<LottieLayerFrame>,
}

/// 形状组内的画刷样式。
#[derive(Clone, Debug, PartialEq)]
enum BrushStyle {
    /// 填充。
    Fill(SvgPaint, FillRule),
    /// 描边。
    Stroke(SvgPaint, LottieStrokeStyle),
}

/// 组内一条路径及其相对不透明度（供重复器逐份衰减）。
type PathEntry = (LottieBezierPath, f32);

/// 形状组累积状态：已收集几何与画刷（路径保持局部坐标）。
#[derive(Default)]
struct GroupState {
    /// 组内几何与相对不透明度。
    entries: Vec<PathEntry>,
    /// 组内画刷（按出现顺序）。
    styles: Vec<BrushStyle>,
    /// 最近一次路径名（用于输出形状命名）。
    name: String,
}

impl LottieComposition {
    /// 在合成帧 `frame` 处求值，返回按绘制顺序排列的全部绘制项。
    pub fn evaluate(&self, frame: f32) -> LottieFrame {
        let mut out = LottieFrame {
            frame,
            view_box: [0.0, 0.0, self.width, self.height],
            ..Default::default()
        };
        let context = self.eval_context();
        let time = EvalTime::new(frame, &context);
        self.evaluate_layers(time, LottieAffine::IDENTITY, 1.0, 0, &mut out);
        out
    }

    /// 递归求值本合成的图层，并把结果追加到 `out`。
    fn evaluate_layers(
        &self,
        time: EvalTime<'_>,
        parent_affine: LottieAffine,
        parent_opacity: f32,
        depth: usize,
        out: &mut LottieFrame,
    ) {
        // Lottie 图层索引 0 最靠前，因此反向遍历让底层先绘制。
        for layer in self.layers.iter().rev() {
            let Some(local_frame) = visible_frame(layer, time.frame) else {
                continue;
            };
            let local_time = EvalTime::new(local_frame, time.context);
            let (affine, opacity) =
                self.layer_transform(layer, local_time, parent_affine, parent_opacity);
            let mut layer_frame = LottieLayerFrame {
                name: layer.name.clone(),
                ..Default::default()
            };
            match &layer.kind {
                LottieLayerKind::Shape => {
                    let mut state = GroupState::default();
                    eval_items(
                        &layer.shapes,
                        local_time,
                        affine,
                        opacity,
                        self,
                        &mut state,
                        &mut layer_frame.shapes,
                    );
                    emit_group(&state, &layer.name, affine, &mut layer_frame.shapes);
                }
                LottieLayerKind::Solid => {
                    emit_solid(layer, affine, opacity, &mut layer_frame.shapes);
                }
                LottieLayerKind::Null => {}
                LottieLayerKind::Precomp {
                    ref_id,
                    time_stretch,
                } => {
                    if depth >= MAX_PRECOMP_DEPTH {
                        continue;
                    }
                    let Some(LottieAsset::Composition { composition, .. }) = self.asset(ref_id)
                    else {
                        continue;
                    };
                    // 预合成层的时间按其 `st` 与 `sr` 映射到资源时间轴，并使用内层合成上下文。
                    let inner_frame = composition.in_point + local_frame / time_stretch.max(1e-3);
                    let inner_context = composition.eval_context();
                    let inner_time = EvalTime::new(inner_frame, &inner_context);
                    composition.evaluate_layers(inner_time, affine, opacity, depth + 1, out);
                    continue;
                }
                LottieLayerKind::Image { ref_id } => {
                    emit_image(
                        layer,
                        ref_id,
                        affine,
                        opacity,
                        self,
                        &mut layer_frame.images,
                    );
                }
                LottieLayerKind::Text => {
                    if let Some(document) = &layer.text {
                        emit_text(
                            layer,
                            document,
                            local_time,
                            affine,
                            opacity,
                            &mut layer_frame.texts,
                        );
                    }
                }
            }
            if layer_frame.shapes.is_empty()
                && layer_frame.texts.is_empty()
                && layer_frame.images.is_empty()
            {
                continue;
            }
            layer_frame.masks = eval_masks(layer, local_time, affine);
            layer_frame.blend_mode = layer.blend_mode;
            layer_frame.effects = eval_effects(layer, local_time, opacity);
            out.shapes.extend(layer_frame.shapes.iter().cloned());
            out.texts.extend(layer_frame.texts.iter().cloned());
            out.images.extend(layer_frame.images.iter().cloned());
            out.layers.push(layer_frame);
        }
    }

    /// 计算图层相对合成的世界仿射与累计不透明度。
    fn layer_transform(
        &self,
        layer: &LottieLayer,
        time: EvalTime<'_>,
        parent_affine: LottieAffine,
        parent_opacity: f32,
    ) -> (LottieAffine, f32) {
        let mut affine = parent_affine;
        let mut opacity = parent_opacity;
        let mut current = Some(layer);
        for _ in 0..32 {
            let Some(layer) = current else {
                break;
            };
            let local = transform_affine(&layer.transform, time);
            let local_opacity =
                (time.sample(&layer.transform.opacity).as_scalar() / 100.0).clamp(0.0, 1.0);
            affine = affine.multiply(local);
            opacity *= local_opacity;
            current = layer.parent.and_then(|index| {
                self.layers
                    .iter()
                    .find(|candidate| candidate.index == index)
            });
        }
        (affine, opacity)
    }

    /// 按资源 ID 查找资源。
    fn asset(&self, id: &str) -> Option<&LottieAsset> {
        self.assets.iter().find(|asset| match asset {
            LottieAsset::Composition { id: key, .. } | LottieAsset::Image { id: key, .. } => {
                key == id
            }
        })
    }
}

/// 图层在帧 `frame` 是否可见，返回局部帧号。
fn visible_frame(layer: &LottieLayer, frame: f32) -> Option<f32> {
    if frame < layer.in_point || frame >= layer.out_point {
        return None;
    }
    Some(frame - layer.start_time)
}

/// 由变换属性构造仿射矩阵。
fn transform_affine(transform: &LottieTransform, time: EvalTime<'_>) -> LottieAffine {
    let scale = time.sample(&transform.scale).as_vec2([100.0, 100.0]);
    LottieAffine::from_parts(
        transform.sample_position(time.frame, time.context),
        time.sample(&transform.anchor).as_vec2([0.0, 0.0]),
        [scale[0] * 0.01, scale[1] * 0.01],
        time.sample(&transform.rotation).as_scalar(),
    )
}

/// 仿射矩阵的实数次幂（用于重复器副本累积变换）。
fn affine_pow(base: LottieAffine, t: f32) -> LottieAffine {
    if t <= 0.0 {
        return LottieAffine::IDENTITY;
    }
    let steps = t.min(MAX_REPEATER_COPIES as f32).floor() as usize;
    let mut result = LottieAffine::IDENTITY;
    for _ in 0..steps {
        result = result.multiply(base);
    }
    let frac = t - steps as f32;
    if frac > 1e-6 {
        result = result.multiply(affine_lerp(LottieAffine::IDENTITY, base, frac));
    }
    result
}

/// 两个仿射矩阵的分量线性插值（用于小数次幂与重复器半步）。
fn affine_lerp(a: LottieAffine, b: LottieAffine, t: f32) -> LottieAffine {
    let lerp = |x: f32, y: f32| x + (y - x) * t;
    LottieAffine {
        a: lerp(a.a, b.a),
        b: lerp(a.b, b.b),
        c: lerp(a.c, b.c),
        d: lerp(a.d, b.d),
        e: lerp(a.e, b.e),
        f: lerp(a.f, b.f),
    }
}

/// 把 Lottie 形状和画刷加入当前组状态。
fn eval_items(
    items: &[LottieShapeItem],
    time: EvalTime<'_>,
    affine: LottieAffine,
    opacity: f32,
    comp: &LottieComposition,
    state: &mut GroupState,
    out: &mut Vec<LottieShape>,
) {
    for item in items {
        match item {
            LottieShapeItem::Group {
                name,
                items,
                transform,
            } => {
                let group_affine = affine.multiply(transform_affine(transform, time));
                let group_opacity =
                    opacity * (time.sample(&transform.opacity).as_scalar() / 100.0).clamp(0.0, 1.0);
                let mut nested = GroupState::default();
                eval_items(
                    items,
                    time,
                    group_affine,
                    group_opacity,
                    comp,
                    &mut nested,
                    out,
                );
                emit_group(&nested, name, group_affine, out);
                // 嵌套组独立绘制（保持自身的变换与不透明度），不把路径泄漏给父组。
            }
            LottieShapeItem::Path { name, path } => {
                let sampled = time.sample(path);
                let Some(data) = sampled.as_path() else {
                    continue;
                };
                let geometry = LottieBezierPath::from_lottie_path(data);
                if !geometry.is_empty() {
                    state.entries.push((geometry, 1.0));
                    state.name = name.clone();
                }
            }
            LottieShapeItem::Ellipse {
                name,
                position,
                size,
            } => {
                let pos = time.sample(position).as_vec2([0.0, 0.0]);
                let size = time.sample(size).as_vec2([0.0, 0.0]);
                let geometry = LottieBezierPath::ellipse(pos, size);
                if !geometry.is_empty() {
                    state.entries.push((geometry, 1.0));
                    state.name = name.clone();
                }
            }
            LottieShapeItem::Rect {
                name,
                position,
                size,
                radius,
            } => {
                let pos = time.sample(position).as_vec2([0.0, 0.0]);
                let size = time.sample(size).as_vec2([0.0, 0.0]);
                let radius = time.sample(radius).as_scalar();
                let geometry = LottieBezierPath::rounded_rect(pos, size, radius);
                if !geometry.is_empty() {
                    state.entries.push((geometry, 1.0));
                    state.name = name.clone();
                }
            }
            LottieShapeItem::Polystar {
                name,
                kind,
                points,
                position,
                rotation,
                outer_radius,
                inner_radius,
                ..
            } => {
                let geometry = LottieBezierPath::polystar(
                    time.sample(position).as_vec2([0.0, 0.0]),
                    *kind,
                    time.sample(points).as_scalar(),
                    time.sample(rotation).as_scalar(),
                    time.sample(outer_radius).as_scalar(),
                    time.sample(inner_radius).as_scalar(),
                );
                if !geometry.is_empty() {
                    state.entries.push((geometry, 1.0));
                    state.name = name.clone();
                }
            }
            LottieShapeItem::Trim {
                start,
                end,
                offset,
                mode,
            } => {
                let s = time.sample(start).as_scalar();
                let e = time.sample(end).as_scalar();
                let o = time.sample(offset).as_scalar();
                for (geometry, _) in &mut state.entries {
                    *geometry = geometry.trim(s, e, o, *mode);
                }
                state.entries.retain(|(geometry, _)| !geometry.is_empty());
            }
            LottieShapeItem::RoundCorners { radius } => {
                let radius = time.sample(radius).as_scalar().max(0.0);
                for (geometry, _) in &mut state.entries {
                    *geometry = geometry.round_corners(radius);
                }
            }
            LottieShapeItem::Repeater {
                copies,
                offset,
                transform,
                start_opacity,
                end_opacity,
                ..
            } => {
                let count = time
                    .sample(copies)
                    .as_scalar()
                    .round()
                    .clamp(0.0, MAX_REPEATER_COPIES as f32) as usize;
                let offset = time.sample(offset).as_scalar();
                let delta = transform_affine(transform, time);
                let so = (time.sample(start_opacity).as_scalar() / 100.0).clamp(0.0, 1.0);
                let eo = (time.sample(end_opacity).as_scalar() / 100.0).clamp(0.0, 1.0);
                let original = std::mem::take(&mut state.entries);
                for index in 0..count {
                    let step = affine_pow(delta, offset + index as f32);
                    let alpha = if count > 1 {
                        so + (eo - so) * index as f32 / (count - 1) as f32
                    } else {
                        so
                    };
                    state
                        .entries
                        .extend(original.iter().map(|(geometry, entry_opacity)| {
                            (geometry.clone().transformed(step), entry_opacity * alpha)
                        }));
                }
            }
            LottieShapeItem::Fill {
                color,
                opacity: fill_opacity,
                rule,
            } => {
                let rgba = time.sample(color).as_color();
                let alpha =
                    opacity * (time.sample(fill_opacity).as_scalar() / 100.0).clamp(0.0, 1.0);
                let paint = SvgPaint::solid(rgba_to_hsla(rgba, alpha));
                let fill_rule = if *rule == 2 {
                    FillRule::EvenOdd
                } else {
                    FillRule::NonZero
                };
                state.styles.push(BrushStyle::Fill(paint, fill_rule));
            }
            LottieShapeItem::Stroke {
                color,
                opacity: stroke_opacity,
                width,
                line_cap,
                line_join,
                miter_limit,
                dashes,
            } => {
                let rgba = time.sample(color).as_color();
                let alpha =
                    opacity * (time.sample(stroke_opacity).as_scalar() / 100.0).clamp(0.0, 1.0);
                let paint = SvgPaint::solid(rgba_to_hsla(rgba, alpha));
                let style = stroke_style(
                    time.sample(width).as_scalar(),
                    *line_cap,
                    *line_join,
                    *miter_limit,
                    dashes,
                    time,
                );
                state.styles.push(BrushStyle::Stroke(paint, style));
            }
            LottieShapeItem::GradientFill {
                kind,
                start,
                end,
                gradient,
                opacity: fill_opacity,
                rule,
            } => {
                let alpha =
                    opacity * (time.sample(fill_opacity).as_scalar() / 100.0).clamp(0.0, 1.0);
                let paint = gradient_paint(
                    *kind,
                    time.sample(start).as_vec2([0.0, 0.0]),
                    time.sample(end).as_vec2([100.0, 0.0]),
                    gradient,
                    alpha,
                    comp,
                );
                let fill_rule = if *rule == 2 {
                    FillRule::EvenOdd
                } else {
                    FillRule::NonZero
                };
                state.styles.push(BrushStyle::Fill(paint, fill_rule));
            }
            LottieShapeItem::GradientStroke {
                kind,
                start,
                end,
                gradient,
                opacity: stroke_opacity,
                width,
                line_cap,
                line_join,
                miter_limit,
                dashes,
            } => {
                let alpha =
                    opacity * (time.sample(stroke_opacity).as_scalar() / 100.0).clamp(0.0, 1.0);
                let paint = gradient_paint(
                    *kind,
                    time.sample(start).as_vec2([0.0, 0.0]),
                    time.sample(end).as_vec2([100.0, 0.0]),
                    gradient,
                    alpha,
                    comp,
                );
                let style = stroke_style(
                    time.sample(width).as_scalar(),
                    *line_cap,
                    *line_join,
                    *miter_limit,
                    dashes,
                    time,
                );
                state.styles.push(BrushStyle::Stroke(paint, style));
            }
            LottieShapeItem::Transform | LottieShapeItem::Unsupported => {}
        }
    }
}

/// 把组内累积的几何与画刷展开为可绘制形状（统一应用组仿射）。
fn emit_group(state: &GroupState, name: &str, affine: LottieAffine, out: &mut Vec<LottieShape>) {
    if state.entries.is_empty() || state.styles.is_empty() {
        return;
    }
    let shape_name = if state.name.is_empty() {
        name.to_owned()
    } else {
        state.name.clone()
    };
    for (local_path, entry_opacity) in &state.entries {
        let geometry = local_path.clone().transformed(affine);
        let svg_path = geometry.to_svg_data();
        if svg_path.is_empty() {
            continue;
        }
        for style in &state.styles {
            match style {
                BrushStyle::Fill(paint, rule) => out.push(LottieShape {
                    path: geometry.clone(),
                    svg_path: svg_path.clone(),
                    fill: Some((scale_paint_alpha(paint, *entry_opacity), *rule)),
                    stroke: None,
                    name: shape_name.clone(),
                }),
                BrushStyle::Stroke(paint, stroke) => {
                    let brush = scale_paint_alpha(paint, *entry_opacity);
                    if stroke.dashes.is_empty() {
                        out.push(LottieShape {
                            path: geometry.clone(),
                            svg_path: svg_path.clone(),
                            fill: None,
                            stroke: Some((brush, stroke.clone())),
                            name: shape_name.clone(),
                        });
                    } else {
                        // 虚线按弧长拆分为独立开放子路径，逐段沿用同一描边参数。
                        let dashed = geometry.dash(&stroke.dashes, stroke.dash_offset);
                        for subpath in dashed.subpaths {
                            let segment = super::geom::LottieBezierPath {
                                subpaths: vec![subpath],
                            };
                            let data = segment.to_svg_data();
                            if data.is_empty() {
                                continue;
                            }
                            out.push(LottieShape {
                                path: segment,
                                svg_path: data,
                                fill: None,
                                stroke: Some((brush.clone(), stroke.clone())),
                                name: shape_name.clone(),
                            });
                        }
                    }
                }
            }
        }
    }
}

/// 缩放画刷透明度（用于重复器副本渐隐），渐变按每个停止点缩放。
fn scale_paint_alpha(paint: &SvgPaint, factor: f32) -> SvgPaint {
    if (factor - 1.0).abs() < 1e-6 {
        return paint.clone();
    }
    let scale_hsla = |color: Hsla| Hsla {
        a: (color.a * factor).clamp(0.0, 1.0),
        ..color
    };
    match paint {
        SvgPaint::Solid(color) => SvgPaint::solid(scale_hsla(*color)),
        SvgPaint::Linear(spec) => SvgPaint::linear(LinearGradientSpec::new(
            spec.angle,
            spec.stops
                .iter()
                .map(|stop| linear_color_stop(scale_hsla(stop.color), stop.percentage))
                .collect::<Vec<_>>(),
        )),
        SvgPaint::Radial(spec) => {
            let stops: Vec<_> = spec
                .stops
                .iter()
                .map(|stop| linear_color_stop(scale_hsla(stop.color), stop.percentage))
                .collect::<Vec<_>>();
            SvgPaint::radial(RadialGradientSpec::new(
                spec.center_x,
                spec.center_y,
                spec.radius,
                stops.into_iter().take(RadialGradientSpec::MAX_STOPS),
            ))
        }
        SvgPaint::Conic(spec) => {
            let stops: Vec<_> = spec
                .stops
                .iter()
                .map(|stop| linear_color_stop(scale_hsla(stop.color), stop.percentage))
                .collect::<Vec<_>>();
            SvgPaint::conic(ConicGradientSpec::new(
                spec.center_x,
                spec.center_y,
                spec.angle_offset,
                stops.into_iter().take(ConicGradientSpec::MAX_STOPS),
            ))
        }
    }
}

/// 纯色层：以合成矩形输出带颜色的填充形状。
fn emit_solid(layer: &LottieLayer, affine: LottieAffine, opacity: f32, out: &mut Vec<LottieShape>) {
    let (Some(color), Some(size)) = (layer.solid_color, layer.solid_size) else {
        return;
    };
    let geometry = LottieBezierPath::rounded_rect([0.0, 0.0], size, 0.0).transformed(affine);
    let svg_path = geometry.to_svg_data();
    out.push(LottieShape {
        path: geometry,
        svg_path,
        fill: Some((
            SvgPaint::solid(rgba_to_hsla(color, opacity)),
            FillRule::NonZero,
        )),
        stroke: None,
        name: layer.name.clone(),
    });
}

/// 图片层：把资源矩形按图层仿射烘焙为四边形。
fn emit_image(
    layer: &LottieLayer,
    ref_id: &str,
    affine: LottieAffine,
    opacity: f32,
    comp: &LottieComposition,
    out: &mut Vec<LottieImageDraw>,
) {
    let Some(LottieAsset::Image { path, .. }) = comp.asset(ref_id) else {
        return;
    };
    let size = image_asset_size(comp, ref_id).unwrap_or([100.0, 100.0]);
    let corners = [
        affine.apply([0.0, 0.0]),
        affine.apply([size[0], 0.0]),
        affine.apply([size[0], size[1]]),
        affine.apply([0.0, size[1]]),
    ];
    out.push(LottieImageDraw {
        asset_id: ref_id.to_owned(),
        path: path.clone(),
        corners,
        opacity,
        name: layer.name.clone(),
    });
}

/// 从资源内嵌 base64 PNG 头部解析像素尺寸（不引入图像解码依赖）。
fn image_asset_size(comp: &LottieComposition, id: &str) -> Option<[f32; 2]> {
    let LottieAsset::Image {
        embedded: Some(data),
        ..
    } = comp.asset(id)?
    else {
        return None;
    };
    decode_embedded_base64(data).and_then(|bytes| png_dimensions(&bytes))
}

/// 解析无换行 base64 字符串（Lottie 内嵌图片资源）。
pub fn decode_embedded_base64(input: &str) -> Option<Vec<u8>> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !clean.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    let lookup = |byte: u8| TABLE.iter().position(|&c| c == byte).map(|v| v as u8);
    for chunk in clean.chunks_exact(4) {
        let v0 = lookup(chunk[0])?;
        let v1 = lookup(chunk[1])?;
        let v2 = if chunk[2] == b'=' {
            0
        } else {
            lookup(chunk[2])?
        };
        let v3 = if chunk[3] == b'=' {
            0
        } else {
            lookup(chunk[3])?
        };
        out.push((v0 << 2) | (v1 >> 4));
        if chunk[2] != b'=' {
            out.push((v1 << 4) | (v2 >> 2));
        }
        if chunk[3] != b'=' {
            out.push((v2 << 6) | v3);
        }
    }
    Some(out)
}

/// 读取 PNG IHDR 中的宽高（无需完整解码）。
fn png_dimensions(bytes: &[u8]) -> Option<[f32; 2]> {
    const SIGNATURE: &[u8] = &[137, 80, 78, 71, 13, 10, 26, 10];
    if bytes.len() < 24 || !bytes.starts_with(SIGNATURE) || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Some([width as f32, height as f32])
}

/// 文本层：采样源文本、仿射提取字号/旋转并烘焙颜色。
fn emit_text(
    layer: &LottieLayer,
    document: &LottieTextDocument,
    time: EvalTime<'_>,
    affine: LottieAffine,
    opacity: f32,
    out: &mut Vec<LottieTextDraw>,
) {
    let text = time
        .sample(&document.text)
        .as_text()
        .unwrap_or("")
        .to_owned();
    if text.is_empty() || opacity <= 0.0 {
        return;
    }
    let scale_x = affine.a.hypot(affine.b);
    let scale_y = affine.c.hypot(affine.d);
    let font_size = document.font_size * scale_y;
    if font_size <= 0.0 {
        return;
    }
    let line_height = if document.line_height > 0.0 {
        document.line_height
    } else {
        document.font_size * 1.2
    } * scale_y;
    let rotation = affine.b.atan2(affine.a).to_degrees();
    out.push(LottieTextDraw {
        text,
        origin: affine.apply([0.0, 0.0]),
        font_size,
        line_height,
        justification: document.justification,
        fill: document
            .fill_color
            .map(|color| rgba_to_hsla(color, opacity)),
        stroke: document.stroke_color.and_then(|color| {
            let width = document.stroke_width * scale_x;
            (width > 0.0).then_some((rgba_to_hsla(color, opacity), width))
        }),
        rotation,
        font_name: document.font_name.clone(),
        name: layer.name.clone(),
    });
}

/// 求值图层遮罩路径并烘焙到合成坐标系。
fn eval_masks(
    layer: &LottieLayer,
    time: EvalTime<'_>,
    affine: LottieAffine,
) -> Vec<LottieMaskDraw> {
    if layer.masks.is_empty() {
        return Vec::new();
    }
    let mut result = Vec::with_capacity(layer.masks.len());
    for mask in &layer.masks {
        if mask.mode == LottieMaskMode::None {
            continue;
        }
        let sampled = time.sample(&mask.path);
        let Some(data) = sampled.as_path() else {
            continue;
        };
        let opacity = (time.sample(&mask.opacity).as_scalar() / 100.0).clamp(0.0, 1.0);
        if opacity <= 0.0 {
            continue;
        }
        let expansion = time.sample(&mask.expansion).as_scalar();
        let mut path = LottieBezierPath::from_lottie_path(data).transformed(affine);
        if expansion.abs() > 1e-4 {
            path = expand_path_bounds(&path, expansion);
        }
        result.push(LottieMaskDraw {
            mode: mask.mode,
            path,
            opacity,
            inverted: mask.inverted,
        });
    }
    result
}

/// 遮罩外扩近似：按路径整体包围盒向外扩张（正向扩大、负向收缩）。
fn expand_path_bounds(path: &LottieBezierPath, expansion: f32) -> LottieBezierPath {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for subpath in &path.subpaths {
        for segment in &subpath.segments {
            for point in [segment.p0, segment.c1, segment.c2, segment.p3] {
                min_x = min_x.min(point[0]);
                min_y = min_y.min(point[1]);
                max_x = max_x.max(point[0]);
                max_y = max_y.max(point[1]);
            }
        }
    }
    if !min_x.is_finite() {
        return path.clone();
    }
    let center = [(min_x + max_x) * 0.5, (min_y + max_y) * 0.5];
    let half = [
        ((max_x - min_x) * 0.5 + expansion).max(0.0),
        ((max_y - min_y) * 0.5 + expansion).max(0.0),
    ];
    if half[0] <= 0.0 || half[1] <= 0.0 {
        return LottieBezierPath::default();
    }
    LottieBezierPath::rounded_rect(center, [half[0] * 2.0, half[1] * 2.0], 0.0)
}

/// Lottie RGBA（0..=1，颜色通常未预乘）转 `Hsla`。
fn rgba_to_hsla(rgba: [f32; 4], opacity: f32) -> Hsla {
    Hsla::from(Rgba {
        r: rgba[0].clamp(0.0, 1.0),
        g: rgba[1].clamp(0.0, 1.0),
        b: rgba[2].clamp(0.0, 1.0),
        a: (rgba[3] * opacity).clamp(0.0, 1.0),
    })
}

/// 映射 Lottie 端点/拐角枚举与虚线样式。
fn stroke_style(
    width: f32,
    line_cap: u8,
    line_join: u8,
    miter_limit: f32,
    dashes: &[LottieDash],
    time: EvalTime<'_>,
) -> LottieStrokeStyle {
    let (pattern, dash_offset) = dash_pattern(dashes, time);
    LottieStrokeStyle {
        width: width.max(0.0),
        line_cap: match line_cap {
            2 => LineCap::Round,
            3 => LineCap::Square,
            _ => LineCap::Butt,
        },
        line_join: match line_join {
            2 => LineJoin::Round,
            3 => LineJoin::Bevel,
            _ => LineJoin::Miter,
        },
        miter_limit: miter_limit.max(1.0),
        dashes: pattern,
        dash_offset,
    }
}

/// 把 Lottie 虚线数组求值成实线/间隔交替的长度序列与相位偏移。
fn dash_pattern(dashes: &[LottieDash], time: EvalTime<'_>) -> (Vec<f32>, f32) {
    let mut pattern = Vec::with_capacity(dashes.len());
    let mut offset = 0.0_f32;
    for item in dashes {
        let value = time.sample(&item.value).as_scalar().max(0.0);
        let name = item.name.as_str();
        if name.eq_ignore_ascii_case("o") || name.eq_ignore_ascii_case("offset") {
            offset = value;
        } else if name.eq_ignore_ascii_case("d") || name.eq_ignore_ascii_case("dash") {
            pattern.push(value);
        } else if name.eq_ignore_ascii_case("g") || name.eq_ignore_ascii_case("gap") {
            pattern.push(value);
        } else {
            pattern.push(value);
        }
    }
    // Lottie 虚线按 dash/gap 成对出现；若末尾缺少间隔则补一个与前一个 dash 相同的间隔。
    if pattern.len() % 2 == 1 {
        let last = pattern.last().copied().unwrap_or(0.0);
        pattern.push(last);
    }
    (pattern, offset)
}

/// 按帧采样图层效果（不透明度已乘图层累计不透明度）。
fn eval_effects(layer: &LottieLayer, time: EvalTime<'_>, opacity: f32) -> Vec<LottieEffectDraw> {
    layer
        .effects
        .iter()
        .map(|effect| match effect {
            LottieEffect::GaussianBlur { radius } => LottieEffectDraw::GaussianBlur {
                radius: time.sample(radius).as_scalar().max(0.0),
            },
            LottieEffect::DropShadow {
                color,
                opacity: shadow_opacity,
                direction,
                distance,
                softness,
            } => {
                let alpha =
                    opacity * (time.sample(shadow_opacity).as_scalar() / 100.0).clamp(0.0, 1.0);
                LottieEffectDraw::DropShadow {
                    color: rgba_to_hsla(time.sample(color).as_color(), alpha),
                    direction: time.sample(direction).as_scalar(),
                    distance: time.sample(distance).as_scalar().max(0.0),
                    softness: time.sample(softness).as_scalar().max(0.0),
                }
            }
            LottieEffect::Fill {
                color,
                opacity: fill_opacity,
            } => {
                let alpha =
                    opacity * (time.sample(fill_opacity).as_scalar() / 100.0).clamp(0.0, 1.0);
                LottieEffectDraw::Fill {
                    color: rgba_to_hsla(time.sample(color).as_color(), alpha),
                }
            }
        })
        .collect()
}

/// 把 Lottie 线性/径向渐变映射为 `SvgPaint`。
fn gradient_paint(
    kind: u8,
    start: [f32; 2],
    end: [f32; 2],
    gradient: &LottieGradient,
    opacity: f32,
    comp: &LottieComposition,
) -> SvgPaint {
    let stops = gradient
        .stops()
        .into_iter()
        .map(|stop| linear_color_stop(rgba_to_hsla(stop.color, opacity), stop.offset))
        .collect::<Vec<_>>();
    if kind == 2 {
        let radius =
            ((end[0] - start[0]).hypot(end[1] - start[1]) / comp.height.max(1.0)).max(0.01);
        SvgPaint::radial(RadialGradientSpec::new(
            start[0] / comp.width.max(1.0),
            start[1] / comp.height.max(1.0),
            radius,
            stops.into_iter().take(RadialGradientSpec::MAX_STOPS),
        ))
    } else {
        // rgpui 线性渐变角度：0° 向上，顺时针增大。
        let angle = (end[0] - start[0]).atan2(-(end[1] - start[1])).to_degrees();
        SvgPaint::linear(LinearGradientSpec::new(angle, stops))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lottie::model::LottieComposition;

    /// 形状层按图层逆序绘制：后出现的层覆盖前面的层。
    #[test]
    fn evaluates_layers_in_back_to_front_order() {
        let json = r#"{
            "fr":30,"ip":0,"op":30,"w":100,"h":100,
            "layers":[
                {"ind":1,"ty":1,"nm":"Front","ip":0,"op":30,"sc":[1,0,0,1],"sw":50,"sh":50,
                 "ks":{"p":{"a":0,"k":[75,50,0]}}},
                {"ind":2,"ty":1,"nm":"Back","ip":0,"op":30,"sc":[0,0,1,1],"sw":50,"sh":50,
                 "ks":{"p":{"a":0,"k":[25,50,0]}}}
            ]
        }"#;
        let comp = LottieComposition::from_json(json).unwrap();
        let frame = comp.evaluate(10.0);
        assert_eq!(frame.shapes.len(), 2);
        assert_eq!(frame.shapes[0].name, "Back");
        assert_eq!(frame.shapes[1].name, "Front");
        let Some((SvgPaint::Solid(back), _)) = frame.shapes[0].fill else {
            panic!("背景应为纯色");
        };
        let Some((SvgPaint::Solid(front), _)) = frame.shapes[1].fill else {
            panic!("前景应为纯色");
        };
        assert!(front.a > 0.0 && back.a > 0.0);
    }

    /// 同一帧重复求值逐 bit 一致（确定性）。
    #[test]
    fn evaluation_is_deterministic() {
        let json = r#"{
            "fr":60,"ip":0,"op":60,"w":100,"h":100,
            "layers":[{"ind":1,"ty":4,"nm":"Anim","ip":0,"op":60,
                "ks":{"p":{"a":1,"k":[{"t":0,"s":[0,0],"o":{"x":0.2,"y":0},"i":{"x":0.8,"y":1}},
                                     {"t":60,"s":[100,100]}]}},
                "shapes":[{"ty":"gr","it":[
                    {"ty":"rc","p":{"a":0,"k":[0,0]},"s":{"a":0,"k":[20,20]},"r":{"a":0,"k":3}},
                    {"ty":"fl","c":{"a":0,"k":[0.2,0.4,0.6,1]},"o":{"a":0,"k":80}},
                    {"ty":"tr","p":{"a":0,"k":[0,0]},"a":{"a":0,"k":[0,0]},"s":{"a":0,"k":[100,100]},"r":{"a":0,"k":0},"o":{"a":0,"k":100}}
                ]}]
            }]
        }"#;
        let comp = LottieComposition::from_json(json).unwrap();
        assert_eq!(comp.evaluate(23.5), comp.evaluate(23.5));
        assert_ne!(comp.evaluate(0.0), comp.evaluate(30.0));
    }

    /// 渐变填充、修剪路径与父图层变换共同作用时生成可绘制形状。
    #[test]
    fn evaluates_gradient_trim_and_parent_transform() {
        let json = r#"{
            "fr":30,"ip":0,"op":30,"w":200,"h":100,
            "layers":[
                {"ind":1,"ty":4,"nm":"Child","parent":2,"ip":0,"op":31,"ks":{},
                 "shapes":[{"ty":"gr","it":[
                     {"ty":"el","p":{"a":0,"k":[0,0]},"s":{"a":0,"k":[40,40]}},
                     {"ty":"tm","s":{"a":0,"k":0},"e":{"a":1,"k":[{"t":0,"s":[25]},{"t":30,"s":[100]}]},"o":{"a":0,"k":0},"m":1},
                     {"ty":"gs","t":1,"g":{"p":2,"k":{"a":0,"k":[0,1,0,0,1,0,0,1]}},
                      "s":{"a":0,"k":[-20,0]},"e":{"a":0,"k":[20,0]},"w":{"a":0,"k":4},
                      "o":{"a":0,"k":100},"lc":2,"lj":2},
                     {"ty":"tr","p":{"a":0,"k":[0,0]},"a":{"a":0,"k":[0,0]},"s":{"a":0,"k":[100,100]},"r":{"a":0,"k":0},"o":{"a":0,"k":100}}
                 ]}]},
                {"ind":2,"ty":3,"nm":"Parent","ip":0,"op":31,
                 "ks":{"p":{"a":0,"k":[100,50,0]},"r":{"a":0,"k":90},"a":{"a":0,"k":[0,0,0]},"s":{"a":0,"k":[100,100,100]},"o":{"a":0,"k":100}}}
            ]
        }"#;
        let comp = LottieComposition::from_json(json).unwrap();
        let frame = comp.evaluate(0.0);
        assert_eq!(frame.shapes.len(), 1);
        let shape = &frame.shapes[0];
        let Some((SvgPaint::Linear(gradient), stroke)) = &shape.stroke else {
            panic!("应为渐变描边");
        };
        assert_eq!(gradient.stops.len(), 2);
        assert_eq!(stroke.line_cap, LineCap::Round);
        assert_eq!(stroke.line_join, LineJoin::Round);
        // 父层 90° 旋转把椭圆顶点 (0, -20) 转到 (20, 0)，再加父层平移 (100, 50)。
        let first = shape.path.subpaths[0].segments[0].p0;
        assert!((first[0] - 120.0).abs() < 1e-3 && (first[1] - 50.0).abs() < 1e-3);
        assert!(!shape.path.subpaths[0].closed, "修剪后的路径应开放");
        let later = comp.evaluate(30.0);
        assert!(
            later.shapes[0].path.subpaths[0].segments.len() > shape.path.subpaths[0].segments.len(),
            "修剪终点增长应包含更多曲线段"
        );
    }

    /// 贝塞尔路径关键帧形变：顶点与切线随时间插值。
    #[test]
    fn morphs_path_between_keyframes() {
        let json = r#"{
            "fr":30,"ip":0,"op":30,"w":100,"h":100,
            "layers":[{"ind":1,"ty":4,"nm":"Morph","ip":0,"op":31,"ks":{},
                "shapes":[{"ty":"gr","it":[
                    {"ty":"sh","ks":{"a":1,"k":[
                        {"t":0,"s":[{"v":[[0,0],[20,0],[20,20]],"i":[[0,0],[0,0],[0,0]],"o":[[0,0],[0,0],[0,0]],"c":true}]},
                        {"t":30,"s":[{"v":[[0,0],[40,0],[40,40]],"i":[[0,0],[0,0],[0,0]],"o":[[0,0],[0,0],[0,0]],"c":true}]}
                    ]}},
                    {"ty":"fl","c":{"a":0,"k":[1,1,1,1]},"o":{"a":0,"k":100}},
                    {"ty":"tr","p":{"a":0,"k":[0,0]},"a":{"a":0,"k":[0,0]},"s":{"a":0,"k":[100,100]},"r":{"a":0,"k":0},"o":{"a":0,"k":100}}
                ]}]}
            ]}"#;
        let comp = LottieComposition::from_json(json).unwrap();
        let start = comp.evaluate(0.0);
        let mid = comp.evaluate(15.0);
        let end = comp.evaluate(30.0);
        assert_eq!(start.shapes[0].path.subpaths[0].segments[1].p3[0], 20.0);
        assert_eq!(mid.shapes[0].path.subpaths[0].segments[1].p3[0], 30.0);
        assert_eq!(end.shapes[0].path.subpaths[0].segments[1].p3[0], 40.0);
    }

    /// 预合成层：引用 `assets` 合成，继承父仿射/不透明度并按 `sr` 映射时间。
    #[test]
    fn evaluates_precomp_layer_with_time_stretch() {
        let json = r#"{
            "fr":30,"ip":0,"op":60,"w":100,"h":100,
            "assets":[{"id":"comp_1","w":100,"h":100,"layers":[
                {"ind":1,"ty":1,"nm":"Inner","ip":0,"op":30,"sc":[1,0,0,1],"sw":20,"sh":20,
                 "ks":{"p":{"a":1,"k":[{"t":0,"s":[10,50]},{"t":30,"s":[90,50]}]}}}
            ]}],
            "layers":[{"ind":1,"ty":0,"nm":"Pre","refId":"comp_1","sr":2,"ip":0,"op":60,
                "ks":{"p":{"a":0,"k":[0,10]},"o":{"a":0,"k":50}}}]
        }"#;
        let comp = LottieComposition::from_json(json).unwrap();
        let start = comp.evaluate(0.0);
        let mid = comp.evaluate(30.0);
        assert_eq!(start.shapes.len(), 1);
        assert_eq!(start.shapes[0].name, "Inner");
        let Some((SvgPaint::Solid(color), _)) = start.shapes[0].fill else {
            panic!("预合成内层应为纯色");
        };
        assert!((color.a - 0.5).abs() < 1e-3, "应继承父层 50% 不透明度");
        let p0 = start.shapes[0].path.subpaths[0].segments[0].p0;
        let p1 = mid.shapes[0].path.subpaths[0].segments[0].p0;
        assert!((p0[1] - 50.0).abs() < 1e-3, "应继承父层 y=10 平移");
        assert!(
            (p1[0] - p0[0] - 40.0).abs() < 1e-3,
            "sr=2 时帧 30 应映射到内层帧 15"
        );
    }

    /// 循环引用预合成在深度上限处安全终止。
    #[test]
    fn precomp_cycle_terminates() {
        let json = r#"{
            "fr":30,"ip":0,"op":30,"w":50,"h":50,
            "assets":[{"id":"a","layers":[
                {"ind":1,"ty":0,"refId":"a","ip":0,"op":30,"ks":{}}
            ]}],
            "layers":[{"ind":1,"ty":0,"refId":"a","ip":0,"op":30,"ks":{}}]
        }"#;
        let comp = LottieComposition::from_json(json).unwrap();
        assert!(comp.evaluate(5.0).shapes.is_empty());
    }

    /// 重复器：复制路径、逐份平移并衰减不透明度。
    #[test]
    fn repeater_duplicates_with_transform_and_opacity() {
        let json = r#"{
            "fr":30,"ip":0,"op":30,"w":200,"h":100,
            "layers":[{"ind":1,"ty":4,"nm":"Repeater","ip":0,"op":30,"ks":{},
                "shapes":[{"ty":"gr","it":[
                    {"ty":"rc","p":{"a":0,"k":[0,0]},"s":{"a":0,"k":[10,10]},"r":{"a":0,"k":0}},
                    {"ty":"fl","c":{"a":0,"k":[1,0,0,1]},"o":{"a":0,"k":100}},
                    {"ty":"rp","c":{"a":0,"k":3},"o":{"a":0,"k":0},"m":1,
                     "tr":{"p":{"a":0,"k":[30,0]},"a":{"a":0,"k":[0,0]},"s":{"a":0,"k":[100,100]},
                           "r":{"a":0,"k":0},"so":{"a":0,"k":100},"eo":{"a":0,"k":20}}},
                    {"ty":"tr","p":{"a":0,"k":[10,10]},"a":{"a":0,"k":[0,0]},"s":{"a":0,"k":[100,100]},"r":{"a":0,"k":0},"o":{"a":0,"k":100}}
                ]}]}
            ]}"#;
        let comp = LottieComposition::from_json(json).unwrap();
        let frame = comp.evaluate(0.0);
        assert_eq!(frame.shapes.len(), 3);
        for (index, shape) in frame.shapes.iter().enumerate() {
            let x = shape.path.subpaths[0].segments[0].p0[0];
            assert!((x - (15.0 + index as f32 * 30.0)).abs() < 1e-3);
            let Some((SvgPaint::Solid(color), _)) = shape.fill else {
                panic!("应为纯色填充");
            };
            let expected = 1.0 - index as f32 * 0.4;
            assert!((color.a - expected).abs() < 1e-3);
        }
    }

    /// 圆角：折线矩形拐角转为三次贝塞尔曲线，曲线段不受影响。
    #[test]
    fn round_corners_applies_to_polyline() {
        let path = LottieBezierPath::rounded_rect([0.0, 0.0], [100.0, 60.0], 0.0);
        let rounded = path.round_corners(10.0);
        assert_eq!(rounded.subpaths.len(), 1);
        assert!(rounded.subpaths[0].segments.len() > path.subpaths[0].segments.len());
        let ellipse = LottieBezierPath::ellipse([0.0, 0.0], [40.0, 40.0]);
        assert_eq!(ellipse.clone().round_corners(10.0), ellipse);
    }

    /// 文本层：源文本按关键帧离散切换，仿射影响字号与旋转。
    #[test]
    fn evaluates_animated_text_layer() {
        let json = r#"{
            "fr":30,"ip":0,"op":30,"w":100,"h":100,
            "layers":[{"ind":1,"ty":5,"nm":"Title","ip":0,"op":30,
                "ks":{"p":{"a":0,"k":[20,40]},"r":{"a":0,"k":90},"s":{"a":0,"k":[200,200]}},
                "t":{"d":{"k":[
                    {"t":0,"s":{"t":"Hello","s":20,"j":2,"fc":[1,0,0,1],"lh":24}},
                    {"t":15,"s":{"t":"World","s":20,"j":2,"fc":[1,0,0,1],"lh":24}}
                ]}}}
            ]}"#;
        let comp = LottieComposition::from_json(json).unwrap();
        let first = comp.evaluate(0.0);
        let second = comp.evaluate(20.0);
        assert_eq!(first.texts.len(), 1);
        assert_eq!(first.texts[0].text, "Hello");
        assert_eq!(second.texts[0].text, "World");
        assert!((first.texts[0].font_size - 40.0).abs() < 1e-3);
        assert!((first.texts[0].rotation - 90.0).abs() < 1e-3);
        assert_eq!(first.texts[0].justification, 2);
        assert_eq!(first.texts[0].origin, [20.0, 40.0]);
    }

    /// 分离维度位置（x 用表达式、y 用关键帧）与文本层源文本表达式都按帧生效。
    #[test]
    fn evaluates_separated_position_and_source_text_expressions() {
        let json = r#"{
            "fr":10,"ip":0,"op":10,"w":200,"h":100,
            "layers":[
                {"ind":1,"ty":4,"nm":"SepRect","ip":0,"op":10,
                    "ks":{"p":{"s":true,
                        "x":{"a":0,"k":0,"x":"time * 20"},
                        "y":{"a":1,"k":[{"t":0,"s":[0]},{"t":10,"s":[50]}]}}},
                    "shapes":[{"ty":"gr","it":[
                        {"ty":"rc","p":{"a":0,"k":[0,0]},"s":{"a":0,"k":[10,10]},"r":{"a":0,"k":0}},
                        {"ty":"fl","c":{"a":0,"k":[1,1,1,1]},"o":{"a":0,"k":100}},
                        {"ty":"tr","p":{"a":0,"k":[0,0]},"a":{"a":0,"k":[0,0]},
                         "s":{"a":0,"k":[100,100]},"r":{"a":0,"k":0},"o":{"a":0,"k":100}}
                    ]}]},
                {"ind":2,"ty":5,"nm":"Score","ip":0,"op":10,
                    "ks":{},
                    "t":{"d":{
                        "k":[{"t":0,"s":{"t":"Score","s":20,"j":0,"fc":[1,1,1,1]}}],
                        "x":"'Score: ' + Math.round(time * 10)"
                    }}}
            ]}"#;
        let comp = LottieComposition::from_json(json).unwrap();
        let start = comp.evaluate(0.0);
        let mid = comp.evaluate(5.0);
        assert_eq!(start.shapes.len(), 1);
        assert_eq!(mid.shapes.len(), 1);
        let start_bounds = path_bounds(&start.shapes[0].path);
        let mid_bounds = path_bounds(&mid.shapes[0].path);
        // 帧 0：位置 [0, 0]，矩形范围 -5..5。
        assert!(((start_bounds[0] + start_bounds[2]) * 0.5).abs() < 1e-3);
        assert!(((start_bounds[1] + start_bounds[3]) * 0.5).abs() < 1e-3);
        // 帧 5 @ 10fps → time = 0.5s：x = 10；y 关键帧 5/10 → 25。
        assert!((((mid_bounds[0] + mid_bounds[2]) * 0.5) - 10.0).abs() < 1e-3);
        assert!((((mid_bounds[1] + mid_bounds[3]) * 0.5) - 25.0).abs() < 1e-3);
        // 文本层源文本表达式随帧生成文本。
        assert_eq!(start.texts.len(), 1);
        assert_eq!(mid.texts.len(), 1);
        assert_eq!(start.texts[0].text, "Score: 0");
        assert_eq!(mid.texts[0].text, "Score: 5");
        assert_eq!(comp.evaluate(5.0), mid);
    }

    /// 图片层与内嵌 PNG 尺寸解析（零解码依赖）。
    #[test]
    fn evaluates_image_layer_and_png_header() {
        // 1x1 透明 PNG 的 base64。
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
        let json = format!(
            r#"{{
                "fr":30,"ip":0,"op":30,"w":100,"h":100,
                "assets":[{{"id":"img_0","w":1,"h":1,"u":"images/","p":"data:image/png;base64,{png}","e":1}}],
                "layers":[{{"ind":1,"ty":2,"nm":"Pic","refId":"img_0","ip":0,"op":30,
                    "ks":{{"p":{{"a":0,"k":[10,20]}},"s":{{"a":0,"k":[200,200]}}}}}}]
            }}"#
        );
        let comp = LottieComposition::from_json(&json).unwrap();
        let frame = comp.evaluate(0.0);
        assert_eq!(frame.images.len(), 1);
        let image = &frame.images[0];
        assert_eq!(image.asset_id, "img_0");
        assert_eq!(image.corners[0], [10.0, 20.0]);
        assert_eq!(image.corners[2], [12.0, 22.0]);
        assert_eq!(
            decode_embedded_base64(png).and_then(|b| png_dimensions(&b)),
            Some([1.0, 1.0])
        );
    }

    /// 图层遮罩：路径烘焙到合成坐标系并按模式求值。
    #[test]
    fn evaluates_layer_masks() {
        let json = r#"{
            "fr":30,"ip":0,"op":30,"w":100,"h":100,
            "layers":[{"ind":1,"ty":4,"nm":"Masked","ip":0,"op":30,
                "ks":{"p":{"a":0,"k":[10,20]}},
                "hasMask":true,
                "masksProperties":[{"inv":false,"mode":"i","pt":{"a":0,"k":{
                    "v":[[0,0],[50,0],[50,50],[0,50]],"i":[[0,0],[0,0],[0,0],[0,0]],
                    "o":[[0,0],[0,0],[0,0],[0,0]],"c":true}},
                    "o":{"a":0,"k":80},"x":{"a":0,"k":0}}],
                "shapes":[{"ty":"gr","it":[
                    {"ty":"rc","p":{"a":0,"k":[0,0]},"s":{"a":0,"k":[20,20]},"r":{"a":0,"k":0}},
                    {"ty":"fl","c":{"a":0,"k":[1,1,1,1]},"o":{"a":0,"k":100}},
                    {"ty":"tr","p":{"a":0,"k":[0,0]},"a":{"a":0,"k":[0,0]},"s":{"a":0,"k":[100,100]},"r":{"a":0,"k":0},"o":{"a":0,"k":100}}
                ]}]}
            ]}"#;
        let comp = LottieComposition::from_json(json).unwrap();
        let frame = comp.evaluate(0.0);
        assert_eq!(frame.layers.len(), 1);
        assert_eq!(frame.layers[0].masks.len(), 1);
        let mask = &frame.layers[0].masks[0];
        assert_eq!(mask.mode, LottieMaskMode::Intersect);
        assert!((mask.opacity - 0.8).abs() < 1e-3);
        assert_eq!(mask.path.subpaths[0].segments[0].p0, [10.0, 20.0]);
    }

    /// 虚线描边按弧长拆为多段，动态偏移改变首段起点。
    #[test]
    fn evaluates_dashed_stroke_with_animated_offset() {
        let json = r#"{
            "fr":30,"ip":0,"op":30,"w":100,"h":100,
            "layers":[{"ind":1,"ty":4,"nm":"Dashed","ip":0,"op":30,"shapes":[
                {"ty":"sh","ks":{"a":0,"k":{"v":[[0,0],[100,0]],"i":[[0,0],[0,0]],"o":[[0,0],[0,0]],"c":false}}},
                {"ty":"st","c":{"a":0,"k":[1,1,1,1]},"o":{"a":0,"k":100},"w":{"a":0,"k":2},
                 "d":[{"n":"d","v":{"a":0,"k":10}},{"n":"g","v":{"a":0,"k":10}},
                      {"n":"o","v":{"a":1,"k":[{"t":0,"s":[0]},{"t":30,"s":[20]}]}}]}
            ]}]}"#;
        let comp = LottieComposition::from_json(json).unwrap();
        let at_zero = comp.evaluate(0.0);
        let at_mid = comp.evaluate(15.0);
        assert_eq!(at_zero.shapes.len(), 5);
        assert_eq!(at_mid.shapes.len(), 5);
        assert!((at_zero.shapes[0].path.subpaths[0].segments[0].p3[0] - 10.0).abs() < 0.1);
        // 中点偏移 10 时第一段落在 [10,20]（首个 dash 从 0 开始被跳过）。
        assert!((at_mid.shapes[0].path.subpaths[0].segments[0].p0[0] - 10.0).abs() < 0.1);
        assert_eq!(comp.evaluate(0.0), at_zero);
    }

    /// 混合模式与图层效果按帧求值并继承累计不透明度。
    #[test]
    fn evaluates_blend_mode_and_effects() {
        let json = r#"{
            "fr":30,"ip":0,"op":30,"w":100,"h":100,
            "layers":[{"ind":1,"ty":4,"nm":"FX","bm":2,"ip":0,"op":30,
                "ks":{"o":{"a":0,"k":50}},
                "ef":[
                    {"ty":29,"ef":[{"nm":"Blurriness","v":{"a":0,"k":6}}]},
                    {"ty":25,"ef":[
                        {"nm":"Shadow Color","v":{"a":0,"k":[0,0,0,1]}},
                        {"nm":"Opacity","v":{"a":0,"k":80}},
                        {"nm":"Direction","v":{"a":0,"k":90}},
                        {"nm":"Distance","v":{"a":0,"k":4}},
                        {"nm":"Softness","v":{"a":0,"k":2}}
                    ]},
                    {"ty":21,"ef":[
                        {"nm":"Fill Color","v":{"a":0,"k":[1,0,0,1]}},
                        {"nm":"Fill Opacity","v":{"a":0,"k":100}}
                    ]}
                ],
                "shapes":[{"ty":"rc","p":{"a":0,"k":[0,0]},"s":{"a":0,"k":[20,20]},"r":{"a":0,"k":0}},
                          {"ty":"fl","c":{"a":0,"k":[1,1,1,1]},"o":{"a":0,"k":100}}]
            }]}"#;
        let comp = LottieComposition::from_json(json).unwrap();
        let frame = comp.evaluate(0.0);
        assert_eq!(frame.layers.len(), 1);
        assert_eq!(frame.layers[0].blend_mode, LottieBlendMode::Screen);
        assert_eq!(frame.layers[0].effects.len(), 3);
        assert!(matches!(
            frame.layers[0].effects[0],
            LottieEffectDraw::GaussianBlur { radius } if (radius - 6.0).abs() < 1e-3
        ));
        let LottieEffectDraw::DropShadow {
            color,
            direction,
            distance,
            softness,
        } = frame.layers[0].effects[1]
        else {
            panic!("应为投影");
        };
        assert!((color.a - 0.4).abs() < 1e-3, "投影应继承图层 50% 不透明度");
        assert!((direction - 90.0).abs() < 1e-3);
        assert!((distance - 4.0).abs() < 1e-3);
        assert!((softness - 2.0).abs() < 1e-3);
        assert!(matches!(
            frame.layers[0].effects[2],
            LottieEffectDraw::Fill { color } if (color.a - 0.5).abs() < 1e-3
        ));
    }

    /// 计算路径全部段控制点的包围盒 `[min_x, min_y, max_x, max_y]`。
    fn path_bounds(path: &LottieBezierPath) -> [f32; 4] {
        let mut bounds = [
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        ];
        for subpath in &path.subpaths {
            for segment in &subpath.segments {
                for point in [segment.p0, segment.c1, segment.c2, segment.p3] {
                    bounds[0] = bounds[0].min(point[0]);
                    bounds[1] = bounds[1].min(point[1]);
                    bounds[2] = bounds[2].max(point[0]);
                    bounds[3] = bounds[3].max(point[1]);
                }
            }
        }
        bounds
    }

    /// 属性表达式按合成帧率、尺寸与时间求值：变换位置与矩形尺寸随表达式变化。
    #[test]
    fn evaluates_property_expressions_with_composition_context() {
        let json = r#"{
            "fr":20,"ip":0,"op":40,"w":200,"h":100,
            "layers":[{"ind":1,"ty":4,"nm":"Expr","ip":0,"op":40,
                "ks":{"p":{"a":0,"k":[50,50],
                    "x":"[thisComp.width / 2 + time * 20, thisComp.height / 2]"}},
                "shapes":[{"ty":"gr","it":[
                    {"ty":"rc","p":{"a":0,"k":[0,0]},
                     "s":{"a":0,"k":[20,20],"x":"[20 + time * 20, 20]"},
                     "r":{"a":0,"k":0}},
                    {"ty":"fl","c":{"a":0,"k":[1,1,1,1]},"o":{"a":0,"k":100}},
                    {"ty":"tr","p":{"a":0,"k":[0,0]},"a":{"a":0,"k":[0,0]},
                     "s":{"a":0,"k":[100,100]},"r":{"a":0,"k":0},"o":{"a":0,"k":100}}
                ]}]}
            ]}"#;
        let comp = LottieComposition::from_json(json).unwrap();
        let start = comp.evaluate(0.0);
        let mid = comp.evaluate(10.0);
        assert_eq!(start.shapes.len(), 1);
        assert_eq!(mid.shapes.len(), 1);
        let start_bounds = path_bounds(&start.shapes[0].path);
        let mid_bounds = path_bounds(&mid.shapes[0].path);
        // 帧 0：位置 [100, 50]，尺寸 20×20。
        assert!((start_bounds[2] - start_bounds[0] - 20.0).abs() < 1e-3);
        assert!((start_bounds[1] - 40.0).abs() < 1e-3);
        // 帧 10 @ 20fps → time = 0.5s：位置 [110, 50]，尺寸 30×20。
        assert!((mid_bounds[2] - mid_bounds[0] - 30.0).abs() < 1e-3);
        assert!(((mid_bounds[0] + mid_bounds[2]) * 0.5 - 110.0).abs() < 1e-3);
        assert!((mid_bounds[1] - 40.0).abs() < 1e-3);
        assert!((mid_bounds[3] - 60.0).abs() < 1e-3);
        // 确定性：同帧重复求值逐 bit 一致。
        assert_eq!(comp.evaluate(10.0), mid);
    }

    /// 预合成内表达式使用内层合成的帧率、尺寸与局部帧号。
    #[test]
    fn evaluates_expressions_inside_precomp_with_inner_context() {
        let json = r#"{
            "fr":30,"ip":0,"op":30,"w":200,"h":100,
            "assets":[{"id":"inner","w":100,"h":50,"fr":10,"ip":0,"op":30,
                "layers":[{"ind":1,"ty":4,"nm":"Inner","ip":0,"op":30,
                    "ks":{"p":{"a":0,"k":[0,0],
                        "x":"[time * 10, thisComp.height / 2]"}},
                    "shapes":[{"ty":"gr","it":[
                        {"ty":"rc","p":{"a":0,"k":[0,0]},"s":{"a":0,"k":[10,10]},"r":{"a":0,"k":0}},
                        {"ty":"fl","c":{"a":0,"k":[1,1,1,1]},"o":{"a":0,"k":100}},
                        {"ty":"tr","p":{"a":0,"k":[0,0]},"a":{"a":0,"k":[0,0]},
                         "s":{"a":0,"k":[100,100]},"r":{"a":0,"k":0},"o":{"a":0,"k":100}}
                    ]}]}
                ]}],
            "layers":[{"ind":1,"ty":0,"nm":"Pre","refId":"inner","sr":1,"ip":0,"op":30,"ks":{}}]
        }"#;
        let comp = LottieComposition::from_json(json).unwrap();
        let start = comp.evaluate(0.0);
        let later = comp.evaluate(10.0);
        assert_eq!(start.shapes.len(), 1);
        assert_eq!(later.shapes.len(), 1);
        let start_bounds = path_bounds(&start.shapes[0].path);
        let later_bounds = path_bounds(&later.shapes[0].path);
        let start_center = [
            (start_bounds[0] + start_bounds[2]) * 0.5,
            (start_bounds[1] + start_bounds[3]) * 0.5,
        ];
        let later_center = [
            (later_bounds[0] + later_bounds[2]) * 0.5,
            (later_bounds[1] + later_bounds[3]) * 0.5,
        ];
        // 内层 fr=10：外层帧 10 → 内层局部帧 10 → time=1s → x=10；高度取内层 50 的一半。
        assert!((start_center[0]).abs() < 1e-3);
        assert!((start_center[1] - 25.0).abs() < 1e-3);
        assert!((later_center[0] - 10.0).abs() < 1e-3);
        assert!((later_center[1] - 25.0).abs() < 1e-3);
    }

    /// 路径表达式经 `createPath` 生成随帧变化的路径，并读取基准路径 `value` 的成员。
    #[test]
    fn evaluates_path_expressions_with_create_path() {
        let json = r#"{
            "fr":10,"ip":0,"op":10,"w":200,"h":100,
            "layers":[{"ind":1,"ty":4,"nm":"PathExpr","ip":0,"op":10,
                "ks":{},
                "shapes":[{"ty":"gr","it":[
                    {"ty":"sh","ks":{"a":0,
                        "k":{"v":[[0,0],[10,0],[10,10]],"i":[[0,0],[0,0],[0,0]],"o":[[0,0],[0,0],[0,0]],"c":false},
                        "x":"createPath([[value.vertices[0][0], value.vertices[0][1]], [value.vertices[1][0] + time * 20, value.vertices[1][1]], [value.vertices[2][0] + time * 20, value.vertices[2][1] + time * 10]], value.inTangents, value.outTangents, value.isClosed)"}},
                    {"ty":"fl","c":{"a":0,"k":[1,1,1,1]},"o":{"a":0,"k":100}},
                    {"ty":"tr","p":{"a":0,"k":[0,0]},"a":{"a":0,"k":[0,0]},
                     "s":{"a":0,"k":[100,100]},"r":{"a":0,"k":0},"o":{"a":0,"k":100}}
                ]}]}
            ]}"#;
        let comp = LottieComposition::from_json(json).unwrap();
        let start = comp.evaluate(0.0);
        let later = comp.evaluate(5.0);
        assert_eq!(start.shapes.len(), 1);
        assert_eq!(later.shapes.len(), 1);
        let start_bounds = path_bounds(&start.shapes[0].path);
        let later_bounds = path_bounds(&later.shapes[0].path);
        // 帧 0：基准路径范围 x 0..10、y 0..10。
        assert!((start_bounds[2] - 10.0).abs() < 1e-3);
        assert!((start_bounds[3] - 10.0).abs() < 1e-3);
        // 帧 5 @ 10fps → time = 0.5s：顶点 x 右移 10、y 下移 5。
        assert!((later_bounds[2] - 20.0).abs() < 1e-3);
        assert!((later_bounds[3] - 15.0).abs() < 1e-3);
        assert_eq!(comp.evaluate(5.0), later);
    }
}
