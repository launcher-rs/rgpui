//! `rgpui-render` 综合 CPU 基准：RTT 后处理、精灵批、粒子、Lottie 求值与 KTX2 块编码。
//!
//! 运行：
//!
//! ```text
//! cargo bench -p rgpui-render --bench render --offline
//! ```
//!
//! 全部输入程序化生成且结果确定，不依赖窗口、GPU 设备或外部资源文件，适合纵向对比
//! 不同提交的 CPU 侧开销；真实 GPU 光栅化时间不在覆盖范围内（与 `benches/svg.rs` 同口径）。

use std::f32::consts::TAU;
use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use rgpui_render::{
    Atlas, AtlasRegion, BlurQuality, Camera2D, ClipRect, ColorRamp, Effect, EffectChain,
    EmitterShape, Force, Ktx2EncodeFormat, Ktx2EncodeOptions, Ktx2Image, LottieComposition,
    LottiePlayer, ParticleConfig, ParticleSystem, Sprite, SpriteBatch, encode_rgba8,
};

/// 生成用于后处理的 256×192 渐变 + 高频条纹 RGBA8 源图。
fn make_source(width: u32, height: u32) -> Vec<u8> {
    let mut source = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let idx = ((y * width + x) * 4) as usize;
            source[idx] = ((x * 255) / width) as u8;
            source[idx + 1] = ((y * 255) / height) as u8;
            source[idx + 2] = if (x + y) % 32 < 16 { 200 } else { 40 };
            source[idx + 3] = 255;
        }
    }
    source
}

/// RTT 后处理链：单项效果与整链组合同屏对比。
fn bench_effects(c: &mut Criterion) {
    let (width, height) = (256u32, 192u32);
    let source = make_source(width, height);
    let mut chain = EffectChain::new(width, height);

    c.bench_function("effects/blur/256x192", |b| {
        let effects = [Effect::Blur {
            radius: 6.0,
            quality: BlurQuality::Balanced,
        }];
        b.iter(|| {
            let out = chain.apply(black_box(&source), &effects).unwrap();
            black_box(out[0]);
        });
    });

    c.bench_function("effects/bloom/256x192", |b| {
        let effects = [Effect::Bloom {
            threshold: 0.35,
            intensity: 0.9,
            radius: 6.0,
        }];
        b.iter(|| {
            let out = chain.apply(black_box(&source), &effects).unwrap();
            black_box(out[0]);
        });
    });

    c.bench_function("effects/dissolve/256x192", |b| {
        let effects = [Effect::Dissolve {
            progress: 0.5,
            edge_width: 0.08,
            edge_color: [255, 210, 120, 255],
        }];
        b.iter(|| {
            let out = chain.apply(black_box(&source), &effects).unwrap();
            black_box(out[0]);
        });
    });

    c.bench_function("effects/chain/bloom_grade_tonemap_vignette", |b| {
        let effects = [
            Effect::Bloom {
                threshold: 0.35,
                intensity: 0.9,
                radius: 6.0,
            },
            Effect::ChromaticAberration { offset: 2.0 },
            Effect::ColorGrade {
                exposure: 1.1,
                contrast: 1.05,
                saturation: 1.15,
            },
            Effect::Sharpen { strength: 0.4 },
            Effect::ToneMap {
                exposure: 1.15,
                curve: rgpui_render::effects::ToneMapCurve::Aces,
            },
            Effect::Vignette { strength: 0.3 },
        ];
        b.iter(|| {
            let out = chain.apply(black_box(&source), &effects).unwrap();
            black_box(out[0]);
        });
    });
}

/// 2D 精灵批：1000 个旋转/缩放/着色精灵的合批与 CPU 光栅化。
fn bench_sprite(c: &mut Criterion) {
    let atlas_size = 256u32;
    let mut pixels = vec![0u8; (atlas_size * atlas_size * 4) as usize];
    for y in 0..atlas_size {
        for x in 0..atlas_size {
            let idx = ((y * atlas_size + x) * 4) as usize;
            let dx = (x % 32) as f32 - 15.5;
            let dy = (y % 32) as f32 - 15.5;
            let dist = (dx * dx + dy * dy).sqrt();
            pixels[idx] = (x % 256) as u8;
            pixels[idx + 1] = (y % 256) as u8;
            pixels[idx + 2] = 200;
            pixels[idx + 3] = ((16.0 - dist).clamp(0.0, 1.0) * 255.0) as u8;
        }
    }
    let atlas = Atlas::from_rgba(atlas_size, atlas_size, pixels).unwrap();

    let (width, height) = (640u32, 360u32);
    let mut batch = SpriteBatch::new(width, height);
    let (cols, rows) = (40u32, 25u32);
    for row in 0..rows {
        for col in 0..cols {
            let index = row * cols + col;
            let region = AtlasRegion {
                x: (index % 8) * 32,
                y: ((index / 8) % 8) * 32,
                width: 32,
                height: 32,
            };
            batch.push(
                Sprite::new(region)
                    .position(col as f32 * 16.0 + 8.0, row as f32 * 14.0 + 8.0)
                    .size(24.0, 24.0)
                    .rotation((index % 7) as f32 * 0.3)
                    .scale_uniform(0.75 + (index % 5) as f32 * 0.1)
                    .tint([200, 220, 255, 190])
                    .z((index % 13) as f32 * 0.1),
            );
        }
    }
    let camera = Camera2D::new([width as f32 * 0.5, height as f32 * 0.5], 1.0, 0.0);
    let clip = ClipRect {
        x: 0,
        y: 0,
        width,
        height,
    };

    c.bench_function("sprite/build/1000", |b| {
        b.iter(|| black_box(batch.build(&atlas, camera, Some(clip))));
    });

    let mut target = vec![0u8; (width * height * 4) as usize];
    c.bench_function("sprite/rasterize/640x360_1000", |b| {
        b.iter(|| {
            target.fill(0);
            black_box(
                batch
                    .rasterize(&atlas, camera, Some(clip), &mut target)
                    .unwrap(),
            )
        });
    });
}

/// 构造 2000 个稳定存活粒子的粒子系统（长寿命避免基准期间衰减）。
fn make_particle_system() -> ParticleSystem {
    let ramp = ColorRamp::new([
        (0.0, [255, 240, 200, 255]),
        (0.5, [255, 120, 60, 255]),
        (1.0, [80, 20, 10, 0]),
    ])
    .unwrap();
    let config = ParticleConfig::default()
        .shape(EmitterShape::Disk { radius: 8.0 })
        .origin(128.0, 128.0)
        .rate(0.0)
        .capacity(2048)
        .lifetime(1_000_000.0, 2_000_000.0)
        .speed(5.0, 15.0)
        .direction(0.0, TAU)
        .size(2.0, 6.0)
        .size_curve(1.0, 0.5)
        .rotation(0.0, TAU)
        .spin(-2.0, 2.0)
        .color(ramp)
        .force(Force::Gravity([0.0, 60.0]))
        .force(Force::Drag(0.25))
        .seed(0x5EED_2026);
    let mut system = ParticleSystem::new(config).unwrap();
    assert_eq!(system.emit(2000), 2000);
    system
}

/// 粒子系统：单步模拟与实例数据构建。
fn bench_particle(c: &mut Criterion) {
    let mut system = make_particle_system();
    c.bench_function("particle/step/2000", |b| {
        b.iter(|| black_box(system.step(black_box(1.0 / 120.0))));
    });

    let system = make_particle_system();
    c.bench_function("particle/instances/2000", |b| {
        b.iter(|| black_box(system.instances(black_box(0.0))));
    });
}

/// 动画合成：路径形变 + 渐变描边 + 修剪路径 + 重复器 + 父层旋转 + 遮罩 + 纯色底层。
const LOTTIE_COMPOSITION: &str = r#"{
    "fr":30,"ip":0,"op":60,"w":200,"h":200,
    "layers":[
        {"ind":1,"ty":4,"nm":"Morph","parent":2,"ip":0,"op":61,
         "ks":{"o":{"a":1,"k":[{"t":0,"s":[20]},{"t":60,"s":[100]}]}},
         "hasMask":true,
         "masksProperties":[{"inv":false,"mode":"i","pt":{"a":0,"k":{
             "v":[[0,0],[80,0],[80,80],[0,80]],"i":[[0,0],[0,0],[0,0],[0,0]],
             "o":[[0,0],[0,0],[0,0],[0,0]],"c":true}},
             "o":{"a":0,"k":90},"x":{"a":0,"k":0}}],
         "shapes":[{"ty":"gr","it":[
             {"ty":"sh","ks":{"a":1,"k":[
                 {"t":0,"s":[{"v":[[0,0],[40,0],[40,40],[0,40]],"i":[[0,0],[0,0],[0,0],[0,0]],"o":[[0,0],[0,0],[0,0],[0,0]],"c":true}]},
                 {"t":60,"s":[{"v":[[0,0],[60,10],[50,50],[10,40]],"i":[[0,0],[0,0],[0,0],[0,0]],"o":[[0,0],[0,0],[0,0],[0,0]],"c":true}]}
             ]}},
             {"ty":"tm","s":{"a":0,"k":0},"e":{"a":1,"k":[{"t":0,"s":[25]},{"t":60,"s":[100]}]},"o":{"a":0,"k":0},"m":1},
             {"ty":"gs","t":1,"g":{"p":2,"k":{"a":0,"k":[0,1,0,0,1,0,0,1]}},
              "s":{"a":0,"k":[-20,0]},"e":{"a":0,"k":[20,0]},"w":{"a":0,"k":4},
              "o":{"a":0,"k":100},"lc":2,"lj":2},
             {"ty":"fl","c":{"a":0,"k":[0.2,0.5,0.9,1]},"o":{"a":0,"k":60}},
             {"ty":"rp","c":{"a":0,"k":3},"o":{"a":0,"k":0},"m":1,
              "tr":{"p":{"a":0,"k":[6,0]},"a":{"a":0,"k":[0,0]},"s":{"a":0,"k":[100,100]},
                    "r":{"a":0,"k":0},"so":{"a":0,"k":100},"eo":{"a":0,"k":15}}},
             {"ty":"tr","p":{"a":0,"k":[0,0]},"a":{"a":0,"k":[0,0]},"s":{"a":0,"k":[100,100]},"r":{"a":0,"k":0},"o":{"a":0,"k":100}}
         ]}]},
        {"ind":2,"ty":3,"nm":"Parent","ip":0,"op":61,
         "ks":{"p":{"a":0,"k":[100,100,0]},"r":{"a":1,"k":[{"t":0,"s":[0]},{"t":60,"s":[120]}]},
               "a":{"a":0,"k":[0,0,0]},"s":{"a":0,"k":[100,100,100]},"o":{"a":0,"k":100}}},
        {"ind":3,"ty":1,"nm":"Solid","ip":0,"op":61,"sc":[0,0,0,1],"sw":200,"sh":200,
         "ks":{"o":{"a":0,"k":35}}}
    ]
}"#;

/// Lottie 合成逐帧求值与播放器推进。
fn bench_lottie(c: &mut Criterion) {
    use std::sync::Arc;

    let composition = Arc::new(LottieComposition::from_json(LOTTIE_COMPOSITION).unwrap());

    c.bench_function("lottie/evaluate/animated_shapes", |b| {
        let mut frame = 0.0f32;
        b.iter(|| {
            frame = (frame + 0.5) % 60.0;
            black_box(composition.evaluate(black_box(frame)))
        });
    });

    c.bench_function("lottie/player/advance_60fps", |b| {
        let mut player = LottiePlayer::new(Arc::clone(&composition));
        b.iter(|| {
            player.advance(black_box(1.0 / 60.0));
            black_box(player.evaluate())
        });
    });
}

/// 生成伪随机 RGBA8 纹理，避免块编码器命中全同色快速路径。
fn make_noise_image(width: u32, height: u32) -> Ktx2Image {
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let idx = ((y * width + x) * 4) as usize;
            let noise = ((x * 73 + y * 151 + (x * y) % 37) % 255) as u8;
            rgba[idx] = ((x * 4) as u8).wrapping_add(noise / 4);
            rgba[idx + 1] = ((y * 4) as u8).wrapping_add(noise / 3);
            rgba[idx + 2] = ((x + y) * 2) as u8 ^ (noise & 0x3f);
            rgba[idx + 3] = 255;
        }
    }
    Ktx2Image {
        width,
        height,
        rgba,
    }
}

/// KTX2 块编码：BC1 / ETC2 用 64×64 伪随机纹理，ASTC LDR / HDR 4×4 按单块评估。
///
/// ASTC 编码器对每个块做完整的候选配置与分区种子搜索，单块需数毫秒；
/// 基准以单个 4×4 块为单位，既覆盖热路径又避免单次迭代耗时过长。
fn bench_texture_encode(c: &mut Criterion) {
    let image = make_noise_image(64, 64);
    let block = make_noise_image(4, 4);
    let options = Ktx2EncodeOptions::default();

    for (name, format) in [
        ("texture/encode/ktx2_bc1_64x64", Ktx2EncodeFormat::Bc1Rgb),
        ("texture/encode/ktx2_etc2_64x64", Ktx2EncodeFormat::Etc2Rgb),
    ] {
        c.bench_function(name, |b| {
            b.iter(|| {
                let bytes = encode_rgba8(black_box(&image), format, options).unwrap();
                black_box(bytes.len())
            });
        });
    }

    c.bench_function("texture/encode/ktx2_astc4x4_block", |b| {
        b.iter(|| {
            let bytes =
                encode_rgba8(black_box(&block), Ktx2EncodeFormat::Astc4x4, options).unwrap();
            black_box(bytes.len())
        });
    });

    c.bench_function("texture/encode/ktx2_astc4x4_hdr_block", |b| {
        b.iter(|| {
            let bytes =
                encode_rgba8(black_box(&block), Ktx2EncodeFormat::AstcHdr4x4, options).unwrap();
            black_box(bytes.len())
        });
    });
}

criterion_group!(
    benches,
    bench_effects,
    bench_sprite,
    bench_particle,
    bench_lottie,
    bench_texture_encode
);
criterion_main!(benches);
