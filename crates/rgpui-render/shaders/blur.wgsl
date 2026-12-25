// 可分离高斯模糊（水平/垂直由 uniform direction 决定）——Shader 效果槽验证样例。
// 约定：纹理为预乘 Alpha RGBA8，全屏三角形覆盖目标，采样钳制在图集/纹理范围内。

struct Params {
    texel: vec2<f32>,
    direction: vec2<f32>,
    radius: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

struct VertexOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let p = positions[index];
    var out: VertexOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>((p.x + 1.0) * 0.5, (1.0 - p.y) * 0.5);
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let step = params.texel * params.direction * (params.radius / 4.0);
    var sum = textureSample(src, samp, in.uv) * 0.227027;
    sum = sum + textureSample(src, samp, in.uv + step) * 0.1945946;
    sum = sum + textureSample(src, samp, in.uv - step) * 0.1945946;
    sum = sum + textureSample(src, samp, in.uv + step * 2.0) * 0.1216216;
    sum = sum + textureSample(src, samp, in.uv - step * 2.0) * 0.1216216;
    sum = sum + textureSample(src, samp, in.uv + step * 3.0) * 0.054054;
    sum = sum + textureSample(src, samp, in.uv - step * 3.0) * 0.054054;
    sum = sum + textureSample(src, samp, in.uv + step * 4.0) * 0.016216;
    sum = sum + textureSample(src, samp, in.uv - step * 4.0) * 0.016216;
    return sum;
}
