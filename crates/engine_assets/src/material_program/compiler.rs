//! The standalone validator and renderer share this exact generated prelude.
//! GLSL translation is a portability gate, not a claim of device execution.
use super::*;
#[cfg(feature = "shader-compiler")]
use naga::{Expression, Handle, Statement};
#[cfg(feature = "shader-compiler")]
use std::collections::BTreeMap;
#[cfg(feature = "shader-compiler")]
use std::fmt::Write;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompiledMaterialProgram {
    /// Generated structs, uniform bindings, accessors and authored functions.
    /// No entry point; concatenate with the engine's mesh/sprite shader.
    pub wgsl: String,
    pub parameter_bindings: Vec<ProgramParameterBinding>,
    pub texture_bindings: Vec<ProgramTextureBinding>,
    pub stats: ProgramStats,
}

#[cfg(not(feature = "shader-compiler"))]
pub(super) fn compile(
    _program: &MaterialProgram,
) -> Result<CompiledMaterialProgram, MaterialProgramDiagnostic> {
    Err(MaterialProgramDiagnostic::new(
        "feature_disabled",
        "/source",
        "Shader compiler is disabled in this build",
    ))
}

const STDLIB: &str = include_str!("stdlib.wgsl");
#[cfg(feature = "shader-compiler")]
const SPRITE_TYPES: &str = r#"
struct SpriteInput {
    base_color: vec4<f32>,
    uv: vec2<f32>,
    world_position: vec2<f32>,
    time_seconds: f32,
    tint: vec4<f32>,
};
struct SpriteOutput {
    base_color: vec4<f32>,
    emission: vec3<f32>,
};
struct _engine_program_Parameters { values: array<vec4<f32>, 16> };
@group(2) @binding(11) var<uniform> _engine_program_parameters: _engine_program_Parameters;
fn sprite_default(input: SpriteInput) -> SpriteOutput {
    return SpriteOutput(input.base_color * input.tint, vec3<f32>(0.0));
}
"#;
#[cfg(feature = "shader-compiler")]
const SPRITE_WRAPPER: &str = r#"
@fragment fn _engine_program_validate(@location(0) uv: vec2<f32>, @builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let input = SpriteInput(vec4<f32>(1.0), uv, position.xy, position.w, vec4<f32>(1.0));
    let output = sprite_effect(input);
    return output.base_color + vec4<f32>(output.emission, 0.0);
}
"#;
const TYPES: &str = r#"
struct VertexInput { position: vec3<f32>, normal: vec3<f32>, uv: vec2<f32>, time_seconds: f32 };
struct VertexOutput { position: vec3<f32>, normal: vec3<f32> };
fn vertex_default(input: VertexInput) -> VertexOutput { return VertexOutput(input.position, input.normal); }
struct MaterialInput {
    base_color: vec4<f32>,
    emission: vec3<f32>,
    normal: vec3<f32>,
    uv: vec2<f32>,
    world_position: vec3<f32>,
    time_seconds: f32,
};
struct MaterialOutput {
    base_color: vec4<f32>,
    emission: vec3<f32>,
    normal: vec3<f32>,
    uv: vec2<f32>,
};
struct _engine_program_Parameters { values: array<vec4<f32>, 16> };
@group(2) @binding(11) var<uniform> _engine_program_parameters: _engine_program_Parameters;
fn material_default(input: MaterialInput) -> MaterialOutput {
    return MaterialOutput(input.base_color, input.emission, input.normal, input.uv);
}
"#;

/// Static identity surface program WGSL matching `MaterialProgram::compile()` for
/// the default passthrough shader, available even when `shader-compiler` is disabled.
pub fn default_surface_program_wgsl() -> String {
    format!(
        "{TYPES}\n{STDLIB}\nfn vertex_effect(input: VertexInput) -> VertexOutput {{ return vertex_default(input); }}\nconst _engine_vertex_radius: f32 = 0.0;\nfn material_effect(input: MaterialInput) -> MaterialOutput {{ return material_default(input); }}\n"
    )
}
#[cfg(feature = "shader-compiler")]
const WRAPPER: &str = r#"
@fragment fn _engine_program_validate(@location(0) uv: vec2<f32>, @builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let input = MaterialInput(vec4<f32>(1.0), vec3<f32>(0.0), vec3<f32>(0.0, 0.0, 1.0), uv, position.xyz, position.w);
    let output = material_effect(input);
    return output.base_color + vec4<f32>(output.emission + output.normal * 0.001, 0.0) + vec4<f32>(output.uv, 0.0, 0.0) * 0.001;
}
"#;

#[cfg(feature = "shader-compiler")]
pub(super) fn compile(
    program: &MaterialProgram,
) -> Result<CompiledMaterialProgram, MaterialProgramDiagnostic> {
    let post = program.domain == ProgramDomain::Post;
    let surface = program.domain == ProgramDomain::Surface;
    let entry_name = match program.domain {
        ProgramDomain::Surface => "material_effect",
        ProgramDomain::Post => "post_effect",
        ProgramDomain::Sprite => "sprite_effect",
    };
    let functions = source::validate(&program.source)?;
    if let Some((reserved, offset)) = functions
        .iter()
        .find(|(name, _)| STDLIB_FUNCTION_NAMES.contains(&name.as_str()))
    {
        return Err(at_source_owned(
            program,
            "material_source_restricted",
            format!("Function {reserved} is reserved by the engine WGSL standard library"),
            *offset,
        ));
    }
    if functions.len() > MAX_PROGRAM_FUNCTIONS
        || !functions.iter().any(|(name, _)| name == entry_name)
    {
        return Err(at_source_owned(
            program,
            "material_function_contract",
            format!(
                "Source must define {entry_name} with the selected domain interface and at most 16 functions"
            ),
            0,
        ));
    }
    let parameter_bindings: Vec<_> = program
        .parameters
        .iter()
        .enumerate()
        .map(|(slot, (name, value))| ProgramParameterBinding {
            name: name.clone(),
            slot: slot as u32,
            kind: value.kind,
        })
        .collect();
    let texture_bindings: Vec<_> = program
        .textures
        .iter()
        .enumerate()
        .map(|(slot, (name, value))| ProgramTextureBinding {
            name: name.clone(),
            slot: slot as u32,
            asset: value.asset.clone(),
            role: value.role,
        })
        .collect();
    let mut prelude = match program.domain {
        ProgramDomain::Post => include_str!("post.wgsl"),
        ProgramDomain::Surface => TYPES,
        ProgramDomain::Sprite => SPRITE_TYPES,
    }
    .to_string();
    prelude.push('\n');
    prelude.push_str(STDLIB);
    prelude.push('\n');
    for binding in &parameter_bindings {
        let swizzle = ["x", "xy", "xyz", "xyzw"][binding.kind.width() - 1];
        let _ = writeln!(
            prelude,
            "fn param_{}() -> {} {{ return _engine_program_parameters.values[{}u].{}; }}",
            binding.name,
            binding.kind.wgsl(),
            binding.slot,
            swizzle
        );
    }
    for binding in &texture_bindings {
        let slot = binding.slot;
        let texture_binding = 12 + slot * 2;
        let _ = writeln!(
            prelude,
            "@group(2) @binding({texture_binding}) var _engine_program_texture_{slot}: texture_2d<f32>;\n@group(2) @binding({}) var _engine_program_sampler_{slot}: sampler;\nfn sample_{}(uv: vec2<f32>) -> vec4<f32> {{ return textureSampleLevel(_engine_program_texture_{slot}, _engine_program_sampler_{slot}, uv, 0.0); }}",
            texture_binding + 1,
            binding.name
        );
    }
    let has_vertex = functions.iter().any(|(name, _)| name == "vertex_effect");
    if !surface && has_vertex {
        return Err(at_source(
            program,
            if post {
                "post_vertex_contract"
            } else {
                "sprite_vertex_contract"
            },
            "Only surface programs may define vertex_effect",
            0,
        ));
    }
    if surface && has_vertex != program.vertex.is_some() {
        return Err(at_source(
            program,
            "vertex_function_contract",
            "vertex declaration and vertex_effect(VertexInput)->VertexOutput must be supplied together",
            0,
        ));
    }
    if surface && !has_vertex {
        prelude.push_str("fn vertex_effect(input: VertexInput) -> VertexOutput { return vertex_default(input); }\n");
    }
    if surface {
        let radius = program.vertex.as_ref().map_or(0., |v| v.max_displacement);
        let _ = writeln!(prelude, "const _engine_vertex_radius: f32 = {radius:?};");
    }
    let source_start = prelude.len();
    let wgsl = format!("{prelude}{}\n", program.source);
    let vertex_wrapper = "@vertex fn _engine_vertex_validate(@location(0) position: vec3<f32>) -> @builtin(position) vec4<f32> { let result = vertex_effect(VertexInput(position, vec3<f32>(0.,1.,0.), vec2<f32>(0.), 0.)); return vec4<f32>(result.position + result.normal * 0.001, 1.); }";
    let post_wrapper = "@fragment fn _engine_program_validate(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> { return post_effect(PostInput(uv, screen_color(uv), screen_depth(uv), _engine_post_settings.time_seconds)); }";
    let passthrough_vertex = "@vertex fn _engine_vertex_validate(@location(0) position: vec3<f32>) -> @builtin(position) vec4<f32> { return vec4<f32>(position,1.); }";
    let complete = format!(
        "{wgsl}{}{}",
        match program.domain {
            ProgramDomain::Post => post_wrapper,
            ProgramDomain::Surface => WRAPPER,
            ProgramDomain::Sprite => SPRITE_WRAPPER,
        },
        if surface {
            vertex_wrapper
        } else {
            passthrough_vertex
        }
    );
    let source_location = |location: Option<naga::SourceLocation>| -> usize {
        location
            .and_then(|l| (l.offset as usize).checked_sub(source_start))
            .filter(|offset| *offset < program.source.len())
            .unwrap_or_else(|| {
                functions
                    .iter()
                    .find(|(name, _)| name == entry_name)
                    .unwrap()
                    .1
            })
    };
    let module = naga::front::wgsl::parse_str(&complete).map_err(|e| {
        at_source(
            program,
            "material_wgsl_parse",
            e.message(),
            source_location(e.location(&complete)),
        )
    })?;
    if module.global_variables.len() != 1 + usize::from(post) * 3 + 2 * texture_bindings.len()
        || module.entry_points.len() != 2
        || module.constants.len() > 64
    {
        return Err(at_source(
            program,
            "material_global_contract",
            "Authored globals/resources/entry points are prohibited; at most 64 constants are allowed",
            0,
        ));
    }
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .map_err(|e| {
        at_source_owned(
            program,
            "material_wgsl_validate",
            e.to_string(),
            source_location(e.location(&complete)),
        )
    })?;
    let expressions = module
        .functions
        .iter()
        .filter(|(_, f)| {
            !f.name
                .as_deref()
                .is_some_and(|name| STDLIB_FUNCTION_NAMES.contains(&name))
        })
        .map(|(_, f)| f.expressions.len())
        .sum::<usize>()
        + module.global_expressions.len();
    if expressions > MAX_PROGRAM_EXPRESSIONS {
        return Err(at_source(
            program,
            "material_expression_budget",
            "Material program exceeds 4096 IR expressions",
            0,
        ));
    }
    let mut costs = BTreeMap::new();
    let entry = module
        .functions
        .iter()
        .find(|(_, f)| f.name.as_deref() == Some(entry_name))
        .unwrap()
        .0;
    let mut visiting = Vec::new();
    let mut cost = expanded_cost(&module, entry, &mut costs, &mut visiting)
        .map_err(|e| at_source(program, "material_program_cost", e, 0))?;
    if post {
        // The engine constructs PostInput before invoking authored code. Charge
        // those implicit reads too, even when authored code only uses `color`.
        for name in ["screen_color", "screen_depth"] {
            let handle = module
                .functions
                .iter()
                .find(|(_, f)| f.name.as_deref() == Some(name))
                .unwrap()
                .0;
            let input_cost = expanded_cost(&module, handle, &mut costs, &mut visiting)
                .map_err(|e| at_source(program, "material_program_cost", e, 0))?;
            cost.0 = cost.0.saturating_add(input_cost.0);
            cost.1 = cost.1.saturating_add(input_cost.1);
        }
        if cost.0 > MAX_PROGRAM_EXPANDED_COST || cost.1 > MAX_PROGRAM_TEXTURE_SAMPLES {
            return Err(at_source(
                program,
                "material_program_cost",
                "Post inputs and authored work exceed 8192 operations or 32 texture samples",
                0,
            ));
        }
    }
    // Also inspect unreachable helpers. A future small source edit must not
    // activate a hidden unbounded loop or resource operation.
    for (handle, _) in module.functions.iter() {
        expanded_cost(&module, handle, &mut costs, &mut visiting)
            .map_err(|e| at_source(program, "material_program_cost", e, 0))?;
    }
    if has_vertex {
        let handle = module
            .functions
            .iter()
            .find(|(_, f)| f.name.as_deref() == Some("vertex_effect"))
            .unwrap()
            .0;
        let vertex_cost = expanded_cost(&module, handle, &mut costs, &mut visiting)
            .map_err(|e| at_source(program, "material_program_cost", e, 0))?;
        cost.0 = cost.0.saturating_add(vertex_cost.0);
        if cost.0 > MAX_PROGRAM_EXPANDED_COST {
            return Err(at_source(
                program,
                "material_program_cost",
                "Combined vertex and fragment cost exceeds 8192 operations",
                0,
            ));
        }
        if vertex_cost.1 != 0 {
            return Err(at_source(
                program,
                "vertex_texture_contract",
                "Vertex programs cannot sample textures",
                0,
            ));
        }
    }
    let mut glsl = String::new();
    let options = naga::back::glsl::Options {
        version: naga::back::glsl::Version::Embedded {
            version: 300,
            is_webgl: true,
        },
        writer_flags: naga::back::glsl::WriterFlags::ADJUST_COORDINATE_SPACE,
        binding_map: Default::default(),
        zero_initialize_workgroup_memory: true,
    };
    for (shader_stage, entry_point) in [
        (naga::ShaderStage::Vertex, "_engine_vertex_validate"),
        (naga::ShaderStage::Fragment, "_engine_program_validate"),
    ] {
        let pipeline = naga::back::glsl::PipelineOptions {
            shader_stage,
            entry_point: entry_point.into(),
            multiview: None,
        };
        let mut writer = naga::back::glsl::Writer::new(
            &mut glsl,
            &module,
            &info,
            &options,
            &pipeline,
            naga::proc::BoundsCheckPolicies::default(),
        )
        .map_err(|e| at_source_owned(program, "material_glsl_portability", e.to_string(), 0))?;
        writer
            .write()
            .map_err(|e| at_source_owned(program, "material_glsl_portability", e.to_string(), 0))?;
    }
    Ok(CompiledMaterialProgram {
        wgsl,
        parameter_bindings,
        texture_bindings,
        stats: ProgramStats {
            source_bytes: program.source.len(),
            functions: functions.len(),
            expressions,
            expanded_cost: cost.0,
            texture_samples: cost.1,
        },
    })
}

#[cfg(feature = "shader-compiler")]
type Cost = (usize, usize);
#[cfg(feature = "shader-compiler")]
fn expanded_cost(
    module: &naga::Module,
    handle: Handle<naga::Function>,
    cache: &mut BTreeMap<usize, Cost>,
    visiting: &mut Vec<usize>,
) -> Result<Cost, &'static str> {
    if let Some(cost) = cache.get(&handle.index()) {
        return Ok(*cost);
    }
    if visiting.contains(&handle.index()) {
        return Err("Recursive calls are prohibited");
    }
    visiting.push(handle.index());
    let function = &module.functions[handle];
    let mut cost = (
        function.expressions.len() + function.local_variables.len(),
        function
            .expressions
            .iter()
            .filter(|(_, e)| {
                matches!(
                    e,
                    Expression::ImageSample { .. } | Expression::ImageLoad { .. }
                )
            })
            .count(),
    );
    let mut calls = Vec::new();
    visit_block(&function.body, &mut cost.0, &mut calls)?;
    for callee in calls {
        let child = expanded_cost(module, callee, cache, visiting)?;
        cost.0 = cost.0.saturating_add(child.0);
        cost.1 = cost.1.saturating_add(child.1);
        if cost.0 > MAX_PROGRAM_EXPANDED_COST || cost.1 > MAX_PROGRAM_TEXTURE_SAMPLES {
            return Err("Expanded material cost exceeds 8192 operations or 32 texture samples");
        }
    }
    if cost.0 > MAX_PROGRAM_EXPANDED_COST || cost.1 > MAX_PROGRAM_TEXTURE_SAMPLES {
        return Err("Expanded material cost exceeds 8192 operations or 32 texture samples");
    }
    visiting.pop();
    cache.insert(handle.index(), cost);
    Ok(cost)
}
#[cfg(feature = "shader-compiler")]
fn visit_block(
    block: &naga::Block,
    cost: &mut usize,
    calls: &mut Vec<Handle<naga::Function>>,
) -> Result<(), &'static str> {
    for statement in block {
        *cost += 1;
        match statement {
            Statement::Block(block) => visit_block(block, cost, calls)?,
            Statement::If { accept, reject, .. } => {
                visit_block(accept, cost, calls)?;
                visit_block(reject, cost, calls)?;
            }
            Statement::Switch { cases, .. } => {
                for case in cases {
                    visit_block(&case.body, cost, calls)?;
                }
            }
            Statement::Call { function, .. } => calls.push(*function),
            Statement::Loop { .. }
            | Statement::Kill
            | Statement::Atomic { .. }
            | Statement::ImageStore { .. }
            | Statement::WorkGroupUniformLoad { .. } => {
                return Err(
                    "Loops, discard, atomics, image writes and workgroup operations are prohibited",
                );
            }
            _ => {}
        }
    }
    Ok(())
}
#[cfg(feature = "shader-compiler")]
#[cold]
#[inline(never)]
fn at_source(
    program: &MaterialProgram,
    code: &str,
    message: &str,
    offset: usize,
) -> MaterialProgramDiagnostic {
    MaterialProgramDiagnostic::source(code, message, &program.source, offset, 1)
}
#[cfg(feature = "shader-compiler")]
#[cold]
#[inline(never)]
fn at_source_owned(
    program: &MaterialProgram,
    code: &str,
    message: String,
    offset: usize,
) -> MaterialProgramDiagnostic {
    MaterialProgramDiagnostic::source_owned(code, message, &program.source, offset, 1)
}
