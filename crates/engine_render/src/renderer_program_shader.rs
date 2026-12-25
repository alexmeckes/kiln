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

/// Hardware-bilinear variant of `TONE` used whenever the adapter supports linear
/// filtering on half-float targets (`hdr_filterable`). Replaces manual 4-tap
/// `textureLoad` bilinear reconstruction with hardware `textureSampleLevel` and
/// compresses the 9-tap separable bloom blur to 5 hardware-bilinear taps (10 total
/// vs 72 manual loads).
pub(super) fn tone_filtered() -> String {
    let with_sampler = TONE.replacen(
        "// ENGINE_POST_SAMPLER_BINDING",
        "@group(0) @binding(5) var linear_sampler: sampler;",
        1,
    );
    debug_assert!(
        with_sampler.contains("@group(0) @binding(5) var linear_sampler: sampler;"),
        "tone.wgsl sampler binding anchor must match"
    );
    let with_sample_post = with_sampler.replacen(
        "fn sample_post(image: texture_2d<f32>, uv: vec2<f32>) -> vec4<f32> {\n    return sample_image(image, uv);\n}",
        "fn sample_post(image: texture_2d<f32>, uv: vec2<f32>) -> vec4<f32> {\n    return finite_texel(textureSampleLevel(image, linear_sampler, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0));\n}",
        1,
    );
    debug_assert!(
        with_sample_post.contains("textureSampleLevel(image, linear_sampler,"),
        "tone.wgsl sample_post anchor must match"
    );
    let with_blur = with_sample_post.replacen(TONE_BLUR_9TAP_ANCHOR, TONE_BLUR_5TAP_REPLACEMENT, 1);
    debug_assert!(
        with_blur.contains("1.38461538"),
        "tone.wgsl 9-tap bloom blur anchor must match"
    );
    with_blur
}

const TONE_BLUR_9TAP_ANCHOR: &str = r#"fn blur(uv: vec2<f32>, direction: vec2<f32>) -> vec4<f32> {
    let texel = direction * settings.bloom.z / vec2<f32>(textureDimensions(source_image,0));
    var color = source(uv)*0.227027;
    color += (source(uv+texel)+source(uv-texel))*0.194595;
    color += (source(uv+texel*2.)+source(uv-texel*2.))*0.121622;
    color += (source(uv+texel*3.)+source(uv-texel*3.))*0.054054;
    color += (source(uv+texel*4.)+source(uv-texel*4.))*0.016216;
    return vec4(color,1.);
}"#;
const TONE_BLUR_5TAP_REPLACEMENT: &str = r#"fn blur(uv: vec2<f32>, direction: vec2<f32>) -> vec4<f32> {
    let texel = direction * settings.bloom.z / vec2<f32>(textureDimensions(source_image,0));
    var color = source(uv)*0.22702703;
    color += (source(uv+texel*1.38461538)+source(uv-texel*1.38461538))*0.31621622;
    color += (source(uv+texel*3.23076923)+source(uv-texel*3.23076923))*0.07027027;
    return vec4(color,1.);
}"#;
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
    engine_assets::default_surface_program_wgsl()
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
        &format!("{program}\n{bindings}\n{SANITIZE_COMMON}\n{SANITIZE_MATERIAL}\n{OIT}"),
    );
    source.push_str(include_str!("toon.wgsl"));
    for module in PRESENTATION_MODULES {
        source.push('\n');
        source.push_str(module);
    }
    source
}

/// Desktop compute-capable Tiled Forward+ mesh shader variant.
/// Keeps the default WebGL2-safe `mesh(...)` 16-light UBO path 100% untouched,
/// while injecting read-only tiled light storage buffers into `@group(1)` bindings 3..=5
/// and replacing the PBR and toon local light loops with per-tile index lookups.
pub(super) fn mesh_tiled(program: &str) -> String {
    let base = mesh(program);
    let with_bindings = base.replacen(TILED_GROUP1_ANCHOR, TILED_GROUP1_REPLACEMENT, 1);
    debug_assert!(
        with_bindings.contains("var<storage, read> _engine_tiled_lights:"),
        "arena.wgsl group 1 anchor must match"
    );
    let with_pbr = with_bindings.replacen(TILED_PBR_LOOP_ANCHOR, TILED_PBR_LOOP_REPLACEMENT, 1);
    debug_assert!(
        with_pbr.contains(
            "let _tiled_base = (_tiled_ty * _engine_tiled_params.tiles_x + _tiled_tx) * 33u;"
        ),
        "arena.wgsl PBR light loop anchor must match"
    );
    let with_toon = with_pbr.replacen(TILED_TOON_LOOP_ANCHOR, TILED_TOON_LOOP_REPLACEMENT, 1);
    debug_assert!(
        with_toon.matches("_engine_tile_light_lists[").count() >= 4,
        "toon.wgsl local light loop anchor must match"
    );
    with_toon
}

const TILED_GROUP1_ANCHOR: &str =
    "@group(1) @binding(2) var _engine_local_shadow_map: texture_depth_2d;";
const TILED_GROUP1_REPLACEMENT: &str = r#"@group(1) @binding(2) var _engine_local_shadow_map: texture_depth_2d;
struct _engine_TiledParams {
    tiles_x: u32,
    tiles_y: u32,
    light_count: u32,
    tile_size: u32,
};
@group(1) @binding(3) var<uniform> _engine_tiled_params: _engine_TiledParams;
@group(1) @binding(4) var<storage, read> _engine_tiled_lights: array<_engine_LocalLight>;
@group(1) @binding(5) var<storage, read> _engine_tile_light_lists: array<u32>;"#;

const TILED_PBR_LOOP_ANCHOR: &str = r#"        let light_count = u32(_engine_camera.lights_info.x);
        for (var index = 0u; index < 16u; index += 1u) {
            if index >= light_count { break; }
            let light = _engine_camera.lights[index];"#;
const TILED_PBR_LOOP_REPLACEMENT: &str = r#"        let _tiled_tx = min(u32(max(input.clip.x, 0.0)) / max(_engine_tiled_params.tile_size, 1u), max(_engine_tiled_params.tiles_x, 1u) - 1u);
        let _tiled_ty = min(u32(max(input.clip.y, 0.0)) / max(_engine_tiled_params.tile_size, 1u), max(_engine_tiled_params.tiles_y, 1u) - 1u);
        let _tiled_base = (_tiled_ty * _engine_tiled_params.tiles_x + _tiled_tx) * 33u;
        let _tiled_count = min(_engine_tile_light_lists[_tiled_base], 32u);
        for (var _tiled_slot = 0u; _tiled_slot < 32u; _tiled_slot += 1u) {
            if _tiled_slot >= _tiled_count { break; }
            let index = _engine_tile_light_lists[_tiled_base + 1u + _tiled_slot];
            let light = _engine_tiled_lights[index];"#;

const TILED_TOON_LOOP_ANCHOR: &str = r#"    let light_count = u32(_engine_camera.lights_info.x);
    for (var index = 0u; index < 16u; index += 1u) {
        if index >= light_count { break; }
        let light = _engine_camera.lights[index];"#;
const TILED_TOON_LOOP_REPLACEMENT: &str = r#"    let _tiled_tx = min(u32(max(input.clip.x, 0.0)) / max(_engine_tiled_params.tile_size, 1u), max(_engine_tiled_params.tiles_x, 1u) - 1u);
    let _tiled_ty = min(u32(max(input.clip.y, 0.0)) / max(_engine_tiled_params.tile_size, 1u), max(_engine_tiled_params.tiles_y, 1u) - 1u);
    let _tiled_base = (_tiled_ty * _engine_tiled_params.tiles_x + _tiled_tx) * 33u;
    let _tiled_count = min(_engine_tile_light_lists[_tiled_base], 32u);
    for (var _tiled_slot = 0u; _tiled_slot < 32u; _tiled_slot += 1u) {
        if _tiled_slot >= _tiled_count { break; }
        let index = _engine_tile_light_lists[_tiled_base + 1u + _tiled_slot];
        let light = _engine_tiled_lights[index];"#;
pub(super) fn sprite(program: &str) -> String {
    include_str!("sprites.wgsl").replace(
        "// ENGINE_MATERIAL_PROGRAM",
        &format!("{program}\n{SANITIZE_COMMON}\n{SANITIZE_MATERIAL}\n{OIT}\n{SOFT_DEPTH}"),
    )
}
/// Dedicated 2D `ProgramDomain::Sprite` assembly: samples the sprite atlas first
/// and passes `SpriteInput { base_color, uv, world_position, time_seconds, tint }`
/// into authored `sprite_effect`.
pub(super) fn sprite_domain(program: &str) -> String {
    let base = include_str!("sprites.wgsl").replace(
        "// ENGINE_MATERIAL_PROGRAM",
        &format!("{program}\n{SANITIZE_COMMON}\n{SANITIZE_SPRITE}\n{OIT}\n{SOFT_DEPTH}"),
    );
    let assembled = base.replace(SPRITE_SURFACE_BODY, SPRITE_DOMAIN_BODY);
    debug_assert!(
        assembled.contains("_engine_sprite_effect("),
        "sprites.wgsl surface body anchor must match"
    );
    assembled
}
/// Ribbons share the unlit sprite fragment path while supplying their own
/// sampled world-space triangle vertices rather than affine quad instances.
pub(super) fn trail(program: &str) -> String {
    format!("{}\n{}", sprite(program), include_str!("trails.wgsl"))
}
const SANITIZE_COMMON: &str = r#"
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
"#;
const SANITIZE_MATERIAL: &str = r#"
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
const SANITIZE_SPRITE: &str = r#"
fn _engine_sprite_effect(input:SpriteInput)->SpriteOutput {
    let authored=sprite_effect(input);
    let fallback=sprite_default(input);
    var result=fallback;
    result.base_color=vec4<f32>(
        _engine_finite(authored.base_color.r,fallback.base_color.r,0.,64.),
        _engine_finite(authored.base_color.g,fallback.base_color.g,0.,64.),
        _engine_finite(authored.base_color.b,fallback.base_color.b,0.,64.),
        _engine_finite(authored.base_color.a,fallback.base_color.a,0.,1.));
    result.emission=vec3<f32>(
        _engine_finite(authored.emission.r,0.,0.,64.),
        _engine_finite(authored.emission.g,0.,0.,64.),
        _engine_finite(authored.emission.b,0.,0.,64.));
    return result;
}
"#;
const SPRITE_SURFACE_BODY: &str = r#"    let effect = _engine_material(MaterialInput(input.tint,vec3(0.),normal,input.uv,input.world,_engine_camera.lights_info.z));
    let texel = 0.5 / vec2<f32>(textureDimensions(_engine_atlas,0));
    // Clamp inside the selected frame to prevent adjacent _engine_atlas bleed.
    // Pre-clamp gradients enable trilinear mip selection for linear samplers while
    // nearest samplers clamp lod_max to 0 for crisp mip-0 pixel art.
    let inset = min(texel,frame_half);
    let uv = clamp(effect.uv,frame_min+inset,frame_max-inset);
    let color = textureSampleGrad(_engine_atlas,_engine_atlas_sampler,uv,dpdx(effect.uv),dpdy(effect.uv)) * effect.base_color;
    let lit = _engine_illumination2d(input.world,input.lighting,effect.normal);
    let receiver_emissive = _engine_receiver_emissive(effect.uv,frame_min,frame_max,frame_half);
    let fade = _engine_soft_fade(input.clip.xy,input.world,max(0.,-input.lighting.w));
    return vec4(_engine_radiance(color.rgb*lit.diffuse+lit.specular+effect.emission+receiver_emissive),color.a*fade);"#;
const SPRITE_DOMAIN_BODY: &str = r#"    let texel = 0.5 / vec2<f32>(textureDimensions(_engine_atlas,0));
    let inset = min(texel,frame_half);
    let uv = clamp(input.uv,frame_min+inset,frame_max-inset);
    let atlas_color = textureSampleGrad(_engine_atlas,_engine_atlas_sampler,uv,dpdx(input.uv),dpdy(input.uv));
    let effect = _engine_sprite_effect(SpriteInput(atlas_color,input.uv,input.world.xy,_engine_camera.lights_info.z,input.tint));
    let lit = _engine_illumination2d(input.world,input.lighting,normal);
    let receiver_emissive = _engine_receiver_emissive(input.uv,frame_min,frame_max,frame_half);
    let fade = _engine_soft_fade(input.clip.xy,input.world,max(0.,-input.lighting.w));
    return vec4(_engine_radiance(effect.base_color.rgb*lit.diffuse+lit.specular+effect.emission+receiver_emissive),effect.base_color.a*fade);"#;

const SOFT_DEPTH: &str = include_str!("soft-depth.wgsl");
const OIT: &str = include_str!("oit-output.wgsl");

pub(super) const UI_VIEWS: &str = concat!(
    include_str!("fullscreen.wgsl"),
    "\n",
    include_str!("ui-views.wgsl")
);
