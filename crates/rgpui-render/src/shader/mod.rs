//! WGSL 效果槽可行性验证：用 `naga` 把一份 WGSL 交叉编译到 HLSL / MSL / SPIR-V。
//!
//! 由 `shader-lab` feature 启用（仅工具链/可行性验证使用，默认依赖图不含 `naga`）。
//! 本模块**不是**可直接接入窗口的渲染管线，而是为「WGSL 唯一源码 + 三端交叉编译」
//! 路线提供可复现的实测证据与后续实例化/后处理管线的入口，详见
//! `docs/shader-effects-research.md`。
//!
//! 内置样例位于 `shaders/blur.wgsl` 与 `shaders/dissolve.wgsl`，对应 [`crate::effects`]
//! 中已用 CPU 实现的模糊与溶解效果。

use std::fmt;

/// 交叉编译目标后端。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShaderBackend {
    /// 原 WGSL（仅做解析与校验）。
    Wgsl,
    /// HLSL（D3D11 / D3D12，naga 默认 Shader Model 5.1）。
    Hlsl,
    /// Metal Shading Language（macOS / iOS，MSL 2.0）。
    Msl,
    /// SPIR-V（Vulkan / wgpu）。
    SpirV,
}

impl ShaderBackend {
    /// 后端名称（用于报告与日志）。
    pub fn name(self) -> &'static str {
        match self {
            Self::Wgsl => "wgsl",
            Self::Hlsl => "hlsl",
            Self::Msl => "msl",
            Self::SpirV => "spirv",
        }
    }

    /// 所有目标后端（不含 WGSL 原源码）。
    pub fn cross_targets() -> [Self; 3] {
        [Self::Hlsl, Self::Msl, Self::SpirV]
    }
}

/// 交叉编译产出。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledShader {
    /// 目标后端。
    pub backend: ShaderBackend,
    /// 文本后端（WGSL / HLSL / MSL）的源码；SPIR-V 时为空。
    pub source: String,
    /// SPIR-V 词序列（仅 `ShaderBackend::SpirV` 非空）。
    pub spirv_words: Vec<u32>,
}

impl CompiledShader {
    /// 产出字节数（SPIR-V 按词数 × 4 计）。
    pub fn len_bytes(&self) -> usize {
        if self.backend == ShaderBackend::SpirV {
            self.spirv_words.len() * 4
        } else {
            self.source.len()
        }
    }
}

/// 验证或交叉编译失败。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShaderError(String);

impl fmt::Display for ShaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WGSL 效果槽编译失败：{}", self.0)
    }
}

impl std::error::Error for ShaderError {}

impl From<String> for ShaderError {
    fn from(message: String) -> Self {
        Self(message)
    }
}

/// 内置效果槽样例（名称、WGSL 源码）。
#[derive(Clone, Copy, Debug)]
pub struct BuiltinShader {
    /// 样例名称。
    pub name: &'static str,
    /// WGSL 源码。
    pub wgsl: &'static str,
}

/// 效果槽样例清单：`blur.wgsl` 与 `dissolve.wgsl`。
pub const BUILTIN_SHADERS: &[BuiltinShader] = &[
    BuiltinShader {
        name: "blur",
        wgsl: include_str!("../../shaders/blur.wgsl"),
    },
    BuiltinShader {
        name: "dissolve",
        wgsl: include_str!("../../shaders/dissolve.wgsl"),
    },
];

/// SPIR-V 魔数（小端序写入的第一词为 `0x0723_0203`）。
pub const SPIRV_MAGIC: u32 = 0x0723_0203;

/// 效果槽统一资源绑定约定（`group(0)`）：
/// `binding(0)` uniform 参数、`binding(1)` 输入纹理、`binding(2)` 采样器。
fn effect_binding(binding: u32) -> naga::ResourceBinding {
    naga::ResourceBinding { group: 0, binding }
}

fn hlsl_options() -> naga::back::hlsl::Options {
    let mut options = naga::back::hlsl::Options::default();
    options.fake_missing_bindings = false;
    for binding in 0..3 {
        options.binding_map.insert(
            effect_binding(binding),
            naga::back::hlsl::BindTarget {
                space: 0,
                register: binding,
                ..Default::default()
            },
        );
    }
    // HLSL 后端把采样器放入 sampler heap，group 0 必须显式绑定索引缓冲。
    options.sampler_buffer_binding_map.insert(
        naga::back::hlsl::SamplerIndexBufferKey { group: 0 },
        naga::back::hlsl::BindTarget {
            space: 255,
            register: 0,
            ..Default::default()
        },
    );
    options
}

fn msl_options() -> naga::back::msl::Options {
    let mut options = naga::back::msl::Options::default();
    options.lang_version = (2, 0);
    options.fake_missing_bindings = false;
    let mut resources = naga::back::msl::BindingMap::new();
    resources.insert(
        effect_binding(0),
        naga::back::msl::BindTarget {
            buffer: Some(0),
            ..Default::default()
        },
    );
    resources.insert(
        effect_binding(1),
        naga::back::msl::BindTarget {
            texture: Some(1),
            ..Default::default()
        },
    );
    resources.insert(
        effect_binding(2),
        naga::back::msl::BindTarget {
            sampler: Some(naga::back::msl::BindSamplerTarget::Resource(2)),
            ..Default::default()
        },
    );
    for entry in ["vs_main", "fs_main"] {
        options.per_entry_point_map.insert(
            entry.to_string(),
            naga::back::msl::EntryPointResources {
                resources: resources.clone(),
                ..Default::default()
            },
        );
    }
    options
}

fn parse_and_validate(
    source: &str,
) -> Result<(naga::Module, naga::valid::ModuleInfo), ShaderError> {
    let module = naga::front::wgsl::parse_str(source)
        .map_err(|err| format!("WGSL 解析：{}", err.emit_to_string(source)))?;
    // 只开放基础能力：确保效果槽样例不依赖 subgroup / f64 / storage buffer 等高阶特性。
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    );
    let info = validator
        .validate(&module)
        .map_err(|err| format!("WGSL 校验：{err:?}"))?;
    Ok((module, info))
}

/// 仅解析并校验 WGSL 源码。
pub fn validate_wgsl(source: &str) -> Result<(), ShaderError> {
    parse_and_validate(source).map(|_| ())
}

/// 将单份 WGSL 源码交叉编译到指定后端。
pub fn compile_wgsl(source: &str, backend: ShaderBackend) -> Result<CompiledShader, ShaderError> {
    let (module, info) = parse_and_validate(source)?;
    let output = match backend {
        ShaderBackend::Wgsl => CompiledShader {
            backend,
            source: source.to_string(),
            spirv_words: Vec::new(),
        },
        ShaderBackend::Hlsl => {
            let options = hlsl_options();
            let pipeline = naga::back::hlsl::PipelineOptions::default();
            let mut out = String::new();
            {
                let mut writer = naga::back::hlsl::Writer::new(&mut out, &options, &pipeline);
                writer
                    .write(&module, &info, None)
                    .map_err(|err| format!("HLSL 输出：{err:?}"))?;
            }
            CompiledShader {
                backend,
                source: out,
                spirv_words: Vec::new(),
            }
        }
        ShaderBackend::Msl => {
            let options = msl_options();
            let pipeline = naga::back::msl::PipelineOptions::default();
            let (out, _) = naga::back::msl::write_string(&module, &info, &options, &pipeline)
                .map_err(|err| format!("MSL 输出：{err:?}"))?;
            CompiledShader {
                backend,
                source: out,
                spirv_words: Vec::new(),
            }
        }
        ShaderBackend::SpirV => {
            let options = naga::back::spv::Options::default();
            let words = naga::back::spv::write_vec(&module, &info, &options, None)
                .map_err(|err| format!("SPIR-V 输出：{err:?}"))?;
            CompiledShader {
                backend,
                source: String::new(),
                spirv_words: words,
            }
        }
    };
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_shaders_are_valid_wgsl() {
        assert_eq!(BUILTIN_SHADERS.len(), 2);
        for shader in BUILTIN_SHADERS {
            validate_wgsl(shader.wgsl)
                .unwrap_or_else(|err| panic!("样例 {} 校验失败：{err}", shader.name));
            let out = compile_wgsl(shader.wgsl, ShaderBackend::Wgsl).unwrap();
            assert_eq!(out.source, shader.wgsl);
            assert_eq!(out.len_bytes(), shader.wgsl.len());
        }
    }

    #[test]
    fn builtin_shaders_cross_compile_to_hlsl_msl_spirv() {
        for shader in BUILTIN_SHADERS {
            for backend in ShaderBackend::cross_targets() {
                let out = compile_wgsl(shader.wgsl, backend).unwrap_or_else(|err| {
                    panic!("{} → {} 失败：{err}", shader.name, backend.name())
                });
                assert!(
                    out.len_bytes() > 0,
                    "{} → {} 产出为空",
                    shader.name,
                    backend.name()
                );
                match backend {
                    ShaderBackend::Hlsl => {
                        assert!(out.source.contains("cbuffer params : register(b0)"));
                        assert!(out.source.contains("Texture2D<float4> src : register(t1)"));
                        // naga HLSL 后端固定使用 sampler heap + 索引缓冲，而非直接绑定 sampler。
                        assert!(out.source.contains("SamplerState nagaSamplerHeap"));
                        assert!(out.source.contains("nagaGroup0SamplerIndexArray"));
                        assert!(out.source.contains("vs_main(uint index : SV_VertexID)"));
                        assert!(out.source.contains("float4 fs_main("));
                    }
                    ShaderBackend::Msl => {
                        assert!(out.source.contains("vertex vs_mainOutput vs_main("));
                        assert!(out.source.contains("fragment fs_mainOutput fs_main("));
                        assert!(out.source.contains("[[buffer(0)]]"));
                        assert!(out.source.contains("[[texture(1)]]"));
                        assert!(out.source.contains("[[sampler(2)]]"));
                    }
                    ShaderBackend::SpirV => {
                        assert_eq!(out.spirv_words.first().copied(), Some(SPIRV_MAGIC));
                        assert!(out.spirv_words.len() > 32, "SPIR-V 指令过少");
                    }
                    ShaderBackend::Wgsl => unreachable!(),
                }
            }
        }
    }

    #[test]
    fn rejects_invalid_wgsl() {
        let err = compile_wgsl("fn broken( {", ShaderBackend::Hlsl).unwrap_err();
        assert!(err.to_string().contains("解析"));
        let err = validate_wgsl(
            "@fragment fn f() -> @location(0) vec4<f32> { let x: i32 = 1.5; return vec4<f32>(0.0); }",
        )
        .unwrap_err();
        assert!(err.to_string().contains("解析"), "实际：{err}");
    }

    #[test]
    fn rejects_capability_beyond_baseline() {
        let source = "enable f16;\n@fragment fn f() -> @location(0) vec4<f32> { let x: f16 = 1.0h; return vec4<f32>(0.0); }";
        let err = validate_wgsl(source).unwrap_err();
        assert!(err.to_string().contains("校验"), "实际：{err}");
    }
}
