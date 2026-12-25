// 确定性噪点溶解 + 发光边缘——Shader 效果槽验证样例，对应 EffectChain::Dissolve 的 GPU 版本。

struct Params {
    progress: f32,
    seed: f32,
    edge: f32,
    _pad: f32,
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

fn hash21(p: vec2<f32>) -> f32 {
    let q = fract(p * vec2<f32>(123.34, 345.45) + vec2<f32>(params.seed));
    let r = q + vec2<f32>(dot(q, q + 34.345));
    return fract(r.x * r.y);
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let noise = hash21(floor(in.uv * 256.0));
    let pixel = textureSample(src, samp, in.uv);
    let threshold = clamp(params.progress, 0.0, 1.0);
    if (noise < threshold) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    if (noise < threshold + params.edge) {
        let glow = (noise - threshold) / max(params.edge, 0.0001);
        return vec4<f32>(mix(pixel.rgb, vec3<f32>(1.0, 0.55, 0.2), glow), pixel.a);
    }
    return pixel;
}
