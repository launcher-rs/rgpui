// 增量呈现 blit：把常驻累积纹理逐像素 1:1 复制到交换链帧。
//
// 用 textureLoad + 整数像素坐标而非 textureSample：源纹理与目标 surface 尺寸恒等，
// 逐像素复制不依赖 UV 插值、y 翻转约定或过滤模式——累积纹理里存的是按 surface
// alpha 约定混合好的最终颜色，原样写到 surface 即可，合成器看到的 alpha 不变。

@group(0) @binding(0) var t_accum: texture_2d<f32>;

struct BlitVarying {
    @builtin(position) position: vec4<f32>,
}

@vertex
fn vs_blit(@builtin(vertex_index) vertex_id: u32) -> BlitVarying {
    // 覆盖裁剪空间的大三角形，避免对角线接缝。
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    var out: BlitVarying;
    out.position = vec4<f32>(positions[vertex_id], 0.0, 1.0);
    return out;
}

@fragment
fn fs_blit(in: BlitVarying) -> @location(0) vec4<f32> {
    // fragment position 位于像素中心 (x+0.5, y+0.5)，转 i32 即整数像素坐标。
    return textureLoad(t_accum, vec2<i32>(in.position.xy), 0);
}
