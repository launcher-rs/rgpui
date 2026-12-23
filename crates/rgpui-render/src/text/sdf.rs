//! 字形轮廓光栅化、精确欧氏距离变换与 SDF / 伪 MSDF 生成。
//!
//! 流程：em 轮廓命令 → 像素坐标折线 → 超采样扫描线覆盖率 → 有符号距离场（单通道 SDF）
//! 或按法向染成 Y/C/M 双通道的三通道距离场（伪 MSDF）。重建时取三通道中值，
//! 在任意放大倍率下保留锐角并维持约 1 像素的抗锯齿过渡，全程纯 CPU 确定性计算。

use super::outline::{GlyphOutline, OutlineCmd};

/// 默认距离场外扩半径（生成字号下的像素）。
pub const DEFAULT_SPREAD: u32 = 4;
/// 默认扫描线超采样倍率（每轴 4 子采样）。
pub const DEFAULT_SUPERSAMPLE: u32 = 4;
/// 重建时的屏幕空间抗锯齿过渡宽度（像素）。
pub const AA_WIDTH: f32 = 1.0;

/// 把 em 轮廓细分为像素坐标闭合折线。
///
/// `pixel_size` 为 em 对应的像素尺寸，`offset` 为左上角平移（通常含 spread 边距），
/// `tolerance` 控制曲线细分误差（像素）。
pub fn flatten_outline(
    outline: &GlyphOutline,
    pixel_size: f32,
    offset: [f32; 2],
    tolerance: f32,
) -> Vec<Vec<[f32; 2]>> {
    let mut contours = Vec::new();
    let mut current: Vec<[f32; 2]> = Vec::new();
    let mut cursor = [0.0f32; 2];
    let tol = tolerance.max(0.05);

    let to_px = |p: [f32; 2]| [p[0] * pixel_size + offset[0], p[1] * pixel_size + offset[1]];
    let segment_count = |control_len: f32| -> usize {
        // 二次/三次贝塞尔的弦误差上界约为 L² / (8 n²)，取 n ≈ L / (2 √tol)。
        let n = (control_len / (2.0 * tol.sqrt())).ceil() as usize;
        n.clamp(4, 48)
    };

    for cmd in &outline.commands {
        match *cmd {
            OutlineCmd::MoveTo(p) => {
                if !current.is_empty() {
                    contours.push(std::mem::take(&mut current));
                }
                cursor = to_px(p);
                current.push(cursor);
            }
            OutlineCmd::LineTo(p) => {
                let end = to_px(p);
                current.push(end);
                cursor = end;
            }
            OutlineCmd::QuadTo(c, p) => {
                let c = to_px(c);
                let end = to_px(p);
                let len = dist(cursor, c) + dist(c, end);
                let n = segment_count(len);
                for i in 1..=n {
                    let t = i as f32 / n as f32;
                    let u = 1.0 - t;
                    current.push([
                        u * u * cursor[0] + 2.0 * u * t * c[0] + t * t * end[0],
                        u * u * cursor[1] + 2.0 * u * t * c[1] + t * t * end[1],
                    ]);
                }
                cursor = end;
            }
            OutlineCmd::CurveTo(c1, c2, p) => {
                let c1 = to_px(c1);
                let c2 = to_px(c2);
                let end = to_px(p);
                let len = dist(cursor, c1) + dist(c1, c2) + dist(c2, end);
                let n = segment_count(len);
                for i in 1..=n {
                    let t = i as f32 / n as f32;
                    let u = 1.0 - t;
                    current.push([
                        u * u * u * cursor[0]
                            + 3.0 * u * u * t * c1[0]
                            + 3.0 * u * t * t * c2[0]
                            + t * t * t * end[0],
                        u * u * u * cursor[1]
                            + 3.0 * u * u * t * c1[1]
                            + 3.0 * u * t * t * c2[1]
                            + t * t * t * end[1],
                    ]);
                }
                cursor = end;
            }
            OutlineCmd::Close => {
                if current.len() >= 2 {
                    // 显式闭合不必重复首点，扫描线会自动补齐；去掉与首点重合的尾点。
                    let first = current[0];
                    if let Some(last) = current.last() {
                        if dist(*last, first) < 1e-4 {
                            current.pop();
                        }
                    }
                    contours.push(std::mem::take(&mut current));
                }
            }
        }
    }
    if current.len() >= 2 {
        contours.push(current);
    }
    contours
}

/// 扫描线超采样光栅化，按非零环绕规则返回 `[0, 1]` 覆盖率（行优先）。
pub fn rasterize_coverage(
    contours: &[Vec<[f32; 2]>],
    width: u32,
    height: u32,
    supersample: u32,
) -> Vec<f32> {
    let mut out = vec![0.0f32; (width * height) as usize];
    if width == 0 || height == 0 || contours.is_empty() {
        return out;
    }
    let ss = supersample.max(1);
    // 每个子行只累加当前 sub_row 的 ss 个子像素，共 ss 行，故每行权重为 1 / ss。
    let weight = 1.0 / ss as f32;

    // 展平所有边并标记垂直方向（向下为 +1），供非零环绕累积使用。
    let mut edges: Vec<([f32; 2], [f32; 2], i32)> = Vec::new();
    for contour in contours {
        let mut prev: Option<[f32; 2]> = None;
        let mut first: Option<[f32; 2]> = None;
        for &p in contour {
            if let Some(q) = prev {
                if dist(p, q) > 1e-6 {
                    edges.push((q, p, if p[1] >= q[1] { 1 } else { -1 }));
                }
            } else {
                first = Some(p);
            }
            prev = Some(p);
        }
        if let (Some(p), Some(q)) = (prev, first) {
            if dist(p, q) > 1e-6 {
                edges.push((p, q, if q[1] >= p[1] { 1 } else { -1 }));
            }
        }
    }
    let mut crossings: Vec<(f32, i32)> = Vec::with_capacity(edges.len());
    for sy in 0..height * ss {
        let y = (sy as f32 + 0.5) / ss as f32;
        crossings.clear();
        for &(p0, p1, dir) in &edges {
            let (y_min, y_max) = if p0[1] < p1[1] {
                (p0[1], p1[1])
            } else {
                (p1[1], p0[1])
            };
            if y >= y_min && y < y_max {
                let t = (y - p0[1]) / (p1[1] - p0[1]);
                crossings.push((p0[0] + t * (p1[0] - p0[0]), dir));
            }
        }
        crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
        let row_base = (sy / ss) as usize * width as usize;
        let sub_row = sy % ss;
        let mut winding = 0i32;
        for pair in crossings.windows(2) {
            winding += pair[0].1;
            if winding == 0 {
                continue;
            }
            let (x0, x1) = (pair[0].0, pair[1].0);
            for x in 0..width {
                let sample_x = (x as f32 * ss as f32 + sub_row as f32 + 0.5) / ss as f32;
                if sample_x >= x0 && sample_x < x1 {
                    out[row_base + x as usize] += weight;
                }
            }
        }
    }
    out
}

/// 二维平方欧氏距离变换（Felzenszwalb–Huttenlocher 抛物线包络，O(w·h)）。
///
/// 输入 `field` 为逐像素初始代价（0 或 `f32::INFINITY`），输出每像素到最近 0 代价点的平方距离。
pub fn edt_squared(field: &[f32], width: u32, height: u32) -> Vec<f32> {
    let w = width as usize;
    let h = height as usize;
    let mut out = vec![f32::INFINITY; w * h];
    if w == 0 || h == 0 || field.len() != w * h {
        return out;
    }
    let mut col = vec![0.0f32; h];
    let mut dist = vec![0.0f32; h];
    for x in 0..w {
        for y in 0..h {
            col[y] = field[y * w + x];
        }
        edt_1d(&col, h, &mut dist);
        for y in 0..h {
            out[y * w + x] = dist[y];
        }
    }
    let mut row = vec![0.0f32; w];
    for y in 0..h {
        let base = y * w;
        row.copy_from_slice(&out[base..base + w]);
        edt_1d(&row, w, &mut dist);
        out[base..base + w].copy_from_slice(&dist);
    }
    out
}

/// 一维平方距离变换：下包络由一组抛物线 `(v[k], f[v[k]])` 构成。
fn edt_1d(f: &[f32], n: usize, d: &mut [f32]) {
    let mut v = vec![0usize; n];
    let mut z = vec![0.0f32; n + 1];
    let mut k = 0usize;
    for q in 0..n {
        if f[q].is_infinite() {
            continue;
        }
        if k == 0 {
            v[0] = q;
            z[0] = f32::NEG_INFINITY;
            z[1] = f32::INFINITY;
            k = 1;
            continue;
        }
        loop {
            let p = v[k - 1];
            let s = ((f[q] + (q * q) as f32) - (f[p] + (p * p) as f32)) / (2.0 * (q - p) as f32);
            if s > z[k] {
                v[k] = q;
                z[k] = s;
                z[k + 1] = f32::INFINITY;
                k += 1;
                break;
            }
            k -= 1;
            if k == 0 {
                v[0] = q;
                z[0] = f32::NEG_INFINITY;
                z[1] = f32::INFINITY;
                k = 1;
                break;
            }
        }
    }
    if k == 0 {
        d.fill(f32::INFINITY);
        return;
    }
    let mut k = 0usize;
    for q in 0..n {
        while k + 1 < n && z[k + 1] < q as f32 {
            k += 1;
        }
        let dx = q as f32 - v[k] as f32;
        d[q] = dx * dx + f[v[k]];
    }
}

/// 从覆盖率生成单通道有符号距离（像素，内部为正、外部为负）。
pub fn sdf_from_coverage(coverage: &[f32], width: u32, height: u32, spread: f32) -> Vec<f32> {
    let n = (width * height) as usize;
    if coverage.len() != n {
        return vec![-spread; n];
    }
    let mut to_outside = vec![f32::INFINITY; n];
    let mut to_inside = vec![f32::INFINITY; n];
    for i in 0..n {
        if coverage[i] >= 0.5 {
            to_outside[i] = 0.0;
        } else {
            to_inside[i] = 0.0;
        }
    }
    let outside = edt_squared(&to_outside, width, height);
    let inside = edt_squared(&to_inside, width, height);
    (0..n)
        .map(|i| {
            if coverage[i] >= 0.5 {
                outside[i].sqrt().min(spread)
            } else {
                -(inside[i].sqrt().min(spread))
            }
        })
        .collect()
}

/// 为边法向选择 Y/C/M 双通道染色（分别缺 B / R / G）。
///
/// 单色直线至少覆盖两个通道，第三通道钳到 ±spread，取中值后仍精确；
/// 相邻不同方向的边在角点处各自缺失不同通道，取中值即可还原锐角。
fn edge_channels(dx: f32, dy: f32) -> [bool; 3] {
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-6 {
        return [true, true, true];
    }
    let mut angle = (-dy / len).atan2(dx / len);
    if angle < 0.0 {
        angle += std::f32::consts::PI;
    }
    let sector = (angle / (std::f32::consts::PI / 3.0)).floor() as i32;
    match sector {
        0 => [false, true, true], // C = G + B
        1 => [true, false, true], // M = R + B
        _ => [true, true, false], // Y = R + G
    }
}

/// 预筛选的轮廓线段：端点与包围盒，用于逐像素精确点到线段距离。
#[derive(Clone, Copy)]
struct Edge {
    p0: [f32; 2],
    p1: [f32; 2],
    min: [f32; 2],
    max: [f32; 2],
    channels: [bool; 3],
}

fn collect_edges(contours: &[Vec<[f32; 2]>]) -> Vec<Edge> {
    let mut edges = Vec::new();
    for contour in contours {
        let mut points: Vec<[f32; 2]> = contour.to_vec();
        if points.len() >= 2 && dist(points[0], points[points.len() - 1]) > 1e-5 {
            points.push(points[0]);
        }
        for pair in points.windows(2) {
            let (p0, p1) = (pair[0], pair[1]);
            let (dx, dy) = (p1[0] - p0[0], p1[1] - p0[1]);
            if dx * dx + dy * dy < 1e-10 {
                continue;
            }
            edges.push(Edge {
                p0,
                p1,
                min: [p0[0].min(p1[0]), p0[1].min(p1[1])],
                max: [p0[0].max(p1[0]), p0[1].max(p1[1])],
                channels: edge_channels(dx, dy),
            });
        }
    }
    edges
}

/// 点到线段的精确欧氏距离（亚像素精度）。
fn point_edge_distance(x: f32, y: f32, edge: &Edge) -> f32 {
    let dx = edge.p1[0] - edge.p0[0];
    let dy = edge.p1[1] - edge.p0[1];
    let len2 = dx * dx + dy * dy;
    let t = if len2 < 1e-10 {
        0.0
    } else {
        (((x - edge.p0[0]) * dx + (y - edge.p0[1]) * dy) / len2).clamp(0.0, 1.0)
    };
    dist([x, y], [edge.p0[0] + t * dx, edge.p0[1] + t * dy])
}

/// 从轮廓与覆盖率生成单通道精确有符号距离（像素，内部为正、外部为负）。
///
/// 与 [`sdf_from_coverage`] 的整数网格 EDT 相比，本函数按像素中心到轮廓的亚像素距离计算，
/// 避免 0.5 像素量化；图集生成优先使用本函数。
pub fn sdf_from_contours(
    contours: &[Vec<[f32; 2]>],
    coverage: &[f32],
    width: u32,
    height: u32,
    spread: f32,
) -> Vec<f32> {
    let n = (width * height) as usize;
    let spread = spread.max(1.0);
    let mut out = vec![-spread; n];
    if coverage.len() != n {
        return out;
    }
    let edges = collect_edges(contours);
    let margin = spread + 1.0;
    for y in 0..height {
        let cy = y as f32 + 0.5;
        for x in 0..width {
            let cx = x as f32 + 0.5;
            let mut nearest = f32::INFINITY;
            for edge in &edges {
                if cx < edge.min[0] - margin
                    || cx > edge.max[0] + margin
                    || cy < edge.min[1] - margin
                    || cy > edge.max[1] + margin
                {
                    continue;
                }
                nearest = nearest.min(point_edge_distance(cx, cy, edge));
            }
            let signed = if coverage[(y * width + x) as usize] >= 0.5 {
                nearest.min(spread)
            } else {
                -nearest.min(spread)
            };
            out[(y * width + x) as usize] = signed;
        }
    }
    out
}

/// 从轮廓与覆盖率生成伪 MSDF（RGB 三通道）与单通道精确 SDF（Alpha）。
///
/// 返回行优先 RGBA8：RGB = `(距离 / spread + 1) × 127.5`，A = 单通道 SDF 同规格。
pub fn msdf_from_contours(
    contours: &[Vec<[f32; 2]>],
    coverage: &[f32],
    width: u32,
    height: u32,
    spread: f32,
) -> Vec<u8> {
    let n = (width * height) as usize;
    let spread = spread.max(1.0);
    let mut rgba = vec![0u8; n * 4];
    if coverage.len() != n {
        return rgba;
    }
    let edges = collect_edges(contours);
    let margin = spread + 1.0;
    for y in 0..height {
        let cy = y as f32 + 0.5;
        for x in 0..width {
            let cx = x as f32 + 0.5;
            let idx = (y * width + x) as usize;
            let inside = coverage[idx] >= 0.5;
            let mut nearest = [f32::INFINITY; 4];
            let mut any = false;
            for edge in &edges {
                if cx < edge.min[0] - margin
                    || cx > edge.max[0] + margin
                    || cy < edge.min[1] - margin
                    || cy > edge.max[1] + margin
                {
                    continue;
                }
                any = true;
                let d = point_edge_distance(cx, cy, edge);
                for ch in 0..3 {
                    if edge.channels[ch] {
                        nearest[ch] = nearest[ch].min(d);
                    }
                }
            }
            // 每条边至少属于两个通道，故三通道最小距离即为到全部轮廓的精确 SDF。
            nearest[3] = nearest[0].min(nearest[1]).min(nearest[2]);
            // 没有近邻边的通道保持 ±spread 饱和，供中值重建排除该方向。
            for ch in 0..4 {
                let d = if any { nearest[ch] } else { f32::INFINITY };
                let signed = if inside {
                    d.min(spread)
                } else {
                    -(d.min(spread))
                };
                let norm = (signed / spread + 1.0) * 0.5;
                rgba[idx * 4 + ch] = (norm * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    rgba
}

/// 双线性采样单通道归一化距离（0..1）。
fn sample_channel(rgba: &[u8], width: u32, height: u32, channel: usize, x: f32, y: f32) -> f32 {
    let w = width as usize;
    let h = height as usize;
    // 生成距离场时以 (x + 0.5, y + 0.5) 为像素中心，采样需减 0.5 对齐。
    let x = x - 0.5;
    let y = y - 0.5;
    let x0 = x.floor().clamp(0.0, w.saturating_sub(1) as f32) as usize;
    let y0 = y.floor().clamp(0.0, h.saturating_sub(1) as f32) as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let fx = (x - x0 as f32).clamp(0.0, 1.0);
    let fy = (y - y0 as f32).clamp(0.0, 1.0);
    let at = |px: usize, py: usize| (rgba[(py * w + px) * 4 + channel] as f32) / 255.0;
    let top = at(x0, y0) * (1.0 - fx) + at(x1, y0) * fx;
    let bottom = at(x0, y1) * (1.0 - fx) + at(x1, y1) * fx;
    top * (1.0 - fy) + bottom * fy
}

/// 从伪 MSDF 采样重建覆盖率 `[0, 1]`。
///
/// `scale` 为目标字号与生成字号的比值，用于把距离场换算到屏幕像素。
pub fn sample_msdf(
    msdf: &[u8],
    width: u32,
    height: u32,
    x: f32,
    y: f32,
    spread: f32,
    scale: f32,
) -> f32 {
    if width == 0 || height == 0 || msdf.len() < (width * height) as usize * 4 {
        return 0.0;
    }
    let r = sample_channel(msdf, width, height, 0, x, y);
    let g = sample_channel(msdf, width, height, 1, x, y);
    let b = sample_channel(msdf, width, height, 2, x, y);
    let median = r.max(g.min(b)).min(r.min(g).max(b));
    let distance_px = (median - 0.5) * 2.0 * spread * scale;
    (0.5 + distance_px / AA_WIDTH).clamp(0.0, 1.0)
}

/// 以目标像素尺寸从伪 MSDF 重建预乘 Alpha 的 RGBA8 字形纹理。
///
/// `tint` 为直通 sRGB 颜色与整体透明度；输出可直接作为 `sprite::Atlas` 区域使用。
pub fn reconstruct_glyph_rgba(
    msdf: &[u8],
    src_size: [u32; 2],
    target_size: [u32; 2],
    spread: f32,
    scale: f32,
    tint: [u8; 4],
) -> Vec<u8> {
    let [sw, sh] = src_size;
    let [tw, th] = target_size;
    let mut out = vec![0u8; (tw * th) as usize * 4];
    if sw == 0 || sh == 0 || tw == 0 || th == 0 {
        return out;
    }
    for ty in 0..th {
        // 统一使用像素中心坐标系：源像素 (0, 0) 的中心为 (0.5, 0.5)。
        let sy = (ty as f32 + 0.5) * sh as f32 / th as f32;
        for tx in 0..tw {
            let sx = (tx as f32 + 0.5) * sw as f32 / tw as f32;
            let coverage = sample_msdf(msdf, sw, sh, sx, sy, spread, scale);
            let alpha = coverage * tint[3] as f32 / 255.0;
            let idx = (ty * tw + tx) as usize * 4;
            // 与 sprite::Atlas 一致，存储预乘 Alpha 颜色，避免透明边缘发黑。
            out[idx] = (tint[0] as f32 * alpha).round().clamp(0.0, 255.0) as u8;
            out[idx + 1] = (tint[1] as f32 * alpha).round().clamp(0.0, 255.0) as u8;
            out[idx + 2] = (tint[2] as f32 * alpha).round().clamp(0.0, 255.0) as u8;
            out[idx + 3] = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

fn dist(a: [f32; 2], b: [f32; 2]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造一个 100×100 的顺时针实心正方形轮廓（屏幕坐标，含内部洞则可用第二条轮廓）。
    fn square(contours: &[Vec<[f32; 2]>], w: u32, h: u32) -> (Vec<f32>, Vec<u8>) {
        let cov = rasterize_coverage(contours, w, h, 4);
        let msdf = msdf_from_contours(contours, &cov, w, h, 4.0);
        (cov, msdf)
    }

    #[test]
    fn scanline_handles_winding_hole() {
        let outer = vec![[10.5, 10.5], [89.5, 10.5], [89.5, 89.5], [10.5, 89.5]];
        let hole = vec![[30.5, 30.5], [30.5, 69.5], [69.5, 69.5], [69.5, 30.5]];
        let (cov, _) = square(&[outer, hole], 100, 100);
        assert!(cov[50 * 100 + 50] < 0.01, "洞内部应为 0");
        assert!(cov[20 * 100 + 20] > 0.99, "外框内部应为 1");
        assert!(cov[5 * 100 + 50] < 0.01, "外部应为 0");
        assert!(
            cov[50 * 100 + 10] > 0.4 && cov[50 * 100 + 10] < 0.7,
            "边界中点应约 0.5"
        );
    }

    #[test]
    fn edt_matches_exact_distance() {
        let mut f = vec![f32::INFINITY; 9];
        f[4] = 0.0;
        let d = edt_squared(&f, 3, 3);
        assert_eq!(d[4], 0.0);
        assert_eq!(d[1], 1.0);
        assert_eq!(d[3], 1.0);
        assert_eq!(d[0], 2.0);
        assert_eq!(d[8], 2.0);
    }

    #[test]
    fn sdf_sign_and_magnitude() {
        let outer = vec![[10.0, 10.0], [90.0, 10.0], [90.0, 90.0], [10.0, 90.0]];
        let cov = rasterize_coverage(std::slice::from_ref(&outer), 100, 100, 4);
        let sdf = sdf_from_contours(&[outer], &cov, 100, 100, 8.0);
        assert!(sdf[50 * 100 + 50] >= 7.9);
        assert!(sdf[50 * 100 + 5] <= -4.4 && sdf[50 * 100 + 5] >= -4.6);
        assert!(sdf[10 * 100 + 50].abs() < 0.7);
        // 网格 EDT 版本保持正确的内外符号与钳制语义。
        let edt = sdf_from_coverage(&cov, 100, 100, 8.0);
        assert!(edt[50 * 100 + 50] >= 7.9);
        assert!(edt[50 * 100 + 5] < 0.0);
    }

    #[test]
    fn msdf_reconstructs_sharp_corner_better_than_sdf() {
        // 尖角三角形：MSDF 三通道中值应在角点附近保留更清晰的轮廓。
        let tri = vec![[50.0, 10.0], [90.0, 90.0], [10.0, 90.0]];
        let contours = vec![tri];
        let cov = rasterize_coverage(&contours, 100, 100, 8);
        let sdf = sdf_from_coverage(&cov, 100, 100, 6.0);
        let msdf = msdf_from_contours(&contours, &cov, 100, 100, 6.0);

        let mut mse_msdf = 0.0f32;
        let mut mse_sdf = 0.0f32;
        let mut samples = 0usize;
        for y in 5..95 {
            for x in 5..95 {
                let r = cov[y * 100 + x];
                let m = sample_msdf(&msdf, 100, 100, x as f32 + 0.5, y as f32 + 0.5, 6.0, 1.0);
                let s = (0.5 + sdf[y * 100 + x] / 2.0).clamp(0.0, 1.0);
                mse_msdf += (m - r).powi(2);
                mse_sdf += (s - r).powi(2);
                samples += 1;
            }
        }
        assert!(mse_msdf / (samples as f32) < mse_sdf / (samples as f32));
    }

    #[test]
    fn reconstruction_scales_without_blur() {
        let outer = vec![[10.0, 10.0], [90.0, 10.0], [90.0, 90.0], [10.0, 90.0]];
        let contours = vec![outer];
        let cov = rasterize_coverage(&contours, 100, 100, 4);
        let msdf = msdf_from_contours(&contours, &cov, 100, 100, 4.0);
        let big = reconstruct_glyph_rgba(&msdf, [100, 100], [200, 200], 4.0, 2.0, [255, 0, 0, 255]);
        // 放大 2 倍后边界过渡仍集中在约 1 像素内（这里按 2× 目标图约 2 像素）。
        let center = (100 * 200 + 100) * 4;
        assert_eq!(big[center + 3], 255);
        assert_eq!(big[center], 255);
        // 放大 2 倍后过渡仍集中在约 2 个目标像素内，而非随字号线性变宽。
        let before_edge = (19 * 200 + 100) * 4;
        let after_edge = (20 * 200 + 100) * 4;
        assert!(big[before_edge + 3] < 60);
        assert!(big[after_edge + 3] > 195);
        let outside = (5 * 200 + 100) * 4;
        assert_eq!(big[outside + 3], 0);
    }
}
