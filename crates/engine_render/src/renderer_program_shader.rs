//! Shader assembly is shared by native portability tests and actual pipelines.
//! User source occupies one fragment hook; vertices, bindings and stages stay owned.

/// Fullscreen post modules: the shared helpers followed by the module's own
/// bindings, settings struct and entry points. `renderer_tone.rs` and
/// `renderer_compose.rs` build their pipelines from these, and the shader tests
/// validate the same strings.
pub(super) const TONE: &str = concat!(
    include_str!("fullscreen.wgsl"),
    "\n",
    include_str!("tone.wgsl")
);
pub(super) const COMPOSE: &str = concat!(
    include_str!("fullscreen.wgsl"),
    "\n",
    include_str!("compose.wgsl")
);
/// WGSL appended to the mesh shader after `arena.wgsl`, so a presentation
/// feature (toon shading, outlines) joins it by adding one `include_str!` here
/// instead of editing `arena.wgsl`.
const PRESENTATION_MODULES: &[&str] = &[include_str!("outline_prepass.wgsl")];
pub(super) fn default_program() -> String {
    engine_assets::MaterialProgram {
        domain: engine_assets::ProgramDomain::Surface,
        format: engine_assets::MATERIAL_PROGRAM_FORMAT.into(),
        version: 1,
        label: String::new(),
        parameters: Default::default(),
        textures: Default::default(),
        vertex: None,
        source: "fn material_effect(input: MaterialInput) -> MaterialOutput { return material_default(input); }".into(),
    }
    .compile()
    .expect("engine default material program is valid")
    .wgsl
}
pub(super) fn mesh(program: &str) -> String {
    const DECLS: [&str; 4] = [
        "var _engine_program_texture_0:",
        "var _engine_program_texture_1:",
        "var _engine_program_texture_2:",
        "var _engine_program_texture_3:",
    ];
    const FALLBACKS: [&str; 4] = [
        "@group(2) @binding(12) var _engine_program_texture_0: texture_2d<f32>;\n@group(2) @binding(13) var _engine_program_sampler_0: sampler;\n",
        "@group(2) @binding(14) var _engine_program_texture_1: texture_2d<f32>;\n@group(2) @binding(15) var _engine_program_sampler_1: sampler;\n",
        "@group(2) @binding(16) var _engine_program_texture_2: texture_2d<f32>;\n@group(2) @binding(17) var _engine_program_sampler_2: sampler;\n",
        "@group(2) @binding(18) var _engine_program_texture_3: texture_2d<f32>;\n@group(2) @binding(19) var _engine_program_sampler_3: sampler;\n",
    ];
    let mut bindings = String::new();
    // Terrain reuses the four portable program texture slots. Programs still own
    // their declared slots; textured terrain and custom programs are exclusive.
    for slot in 0..4 {
        if !program.contains(DECLS[slot]) {
            bindings.push_str(FALLBACKS[slot]);
        }
    }
    let mut source = include_str!("arena.wgsl").replace(
        "// ENGINE_MATERIAL_PROGRAM",
        &format!("{program}\n{bindings}\n{SANITIZE}\n{OIT}"),
    );
    source.push_str(include_str!("toon.wgsl"));
    for module in PRESENTATION_MODULES {
        source.push('\n');
        source.push_str(module);
    }
    source
}
pub(super) fn sprite(program: &str) -> String {
    include_str!("sprites.wgsl").replace(
        "// ENGINE_MATERIAL_PROGRAM",
        &format!("{program}\n{SANITIZE}\n{OIT}\n{SOFT_DEPTH}"),
    )
}
/// Ribbons share the unlit sprite fragment path while supplying their own
/// sampled world-space triangle vertices rather than affine quad instances.
pub(super) fn trail(program: &str) -> String {
    format!("{}\n{}", sprite(program), include_str!("trails.wgsl"))
}
const SANITIZE: &str = r#"
// Fragment arithmetic may overflow despite finite authored parameters. Keep
// outputs bounded before they enter lighting or half-float attachments.
fn _engine_finite(value:f32, fallback:f32, low:f32, high:f32)->f32 {
    return select(fallback,clamp(value,low,high),value==value && abs(value)<=1e20);
}
fn _engine_radiance_channel(value:f32)->f32 {
    return select(0.,clamp(value,0.,65504.),value==value);
}
fn _engine_radiance(value:vec3<f32>)->vec3<f32> {
    return vec3<f32>(_engine_radiance_channel(value.r),_engine_radiance_channel(value.g),_engine_radiance_channel(value.b));
}
fn _engine_material(input:MaterialInput)->MaterialOutput {
    let authored=material_effect(input);
    var result=material_default(input);
    result.base_color=vec4<f32>(
        _engine_finite(authored.base_color.r,input.base_color.r,0.,64.),
        _engine_finite(authored.base_color.g,input.base_color.g,0.,64.),
        _engine_finite(authored.base_color.b,input.base_color.b,0.,64.),
        _engine_finite(authored.base_color.a,input.base_color.a,0.,1.));
    result.emission=vec3<f32>(
        _engine_finite(authored.emission.r,input.emission.r,0.,64.),
        _engine_finite(authored.emission.g,input.emission.g,0.,64.),
        _engine_finite(authored.emission.b,input.emission.b,0.,64.));
    result.uv=vec2<f32>(_engine_finite(authored.uv.x,input.uv.x,-10000.,10000.),_engine_finite(authored.uv.y,input.uv.y,-10000.,10000.));
    let normal=vec3<f32>(_engine_finite(authored.normal.x,input.normal.x,-1.,1.),_engine_finite(authored.normal.y,input.normal.y,-1.,1.),_engine_finite(authored.normal.z,input.normal.z,-1.,1.));
    if dot(normal,normal)>0.000001 { result.normal=normalize(normal); }
    return result;
}
"#;

const SOFT_DEPTH: &str = include_str!("soft-depth.wgsl");
const OIT: &str = include_str!("oit-output.wgsl");

pub(super) const UI_VIEWS: &str = concat!(
    include_str!("fullscreen.wgsl"),
    "\n",
    include_str!("ui-views.wgsl")
);
