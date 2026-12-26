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
/// Shader permutation specialized from the single shared `arena.wgsl` source.
///
/// - `Monolithic`: Full WebGL2-safe monolithic shader with all entry points (shadows, outlines,
///   soft-depth, OIT, lines, PBR, splatmap terrain, toon, unlit) and custom `engine.surface@1`
///   material programs.
/// - `PbrBasic`: Lightweight opaque/cutout PBR without Voronoi/FBM3 splatmap, clearcoat, sheen,
///   transmission, translucency/SSS, rim, foliage wind, or toon (minimizes VGPR pressure).
/// - `PbrAdvanced`: Full PBR with clearcoat, sheen, transmission, translucency/SSS, rim, and
///   foliage wind, without Voronoi/FBM3 splatmap or toon.
/// - `SplatmapTerrain`: Basic PBR + 4-layer terrain + procedural FBM3/Voronoi splatmap, without
///   clearcoat, sheen, transmission, or toon.
/// - `Toon`: Toon ramp + glint + dither + shadows + local lights + fog, without PBR BRDF/IBL/splatmap.
/// - `Unlit`: Base color + emissive + alpha mask + fog, without PBR, shadows, IBL, or toon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ShaderPermutation {
    Monolithic,
    PbrBasic,
    PbrAdvanced,
    SplatmapTerrain,
    Toon,
    Unlit,
}

/// Composition options for `compose_mesh`, generating both standard and native bindless
/// shaders from the single shared `arena.wgsl` lighting/material source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct MeshShaderOptions {
    pub(crate) permutation: ShaderPermutation,
    pub(crate) tiled: bool,
    pub(crate) bindless_capacity: Option<u32>,
}

fn replace_section(source: &str, name: &str, replacement: &str) -> String {
    let start_marker = format!("// @section {name}");
    let end_marker = format!("// @end {name}");
    let Some(start_idx) = source.find(&start_marker) else {
        panic!("arena.wgsl missing section start marker: {start_marker}");
    };
    let after_start = start_idx + start_marker.len();
    let Some(rel_end) = source[after_start..].find(&end_marker) else {
        panic!("arena.wgsl missing section end marker: {end_marker}");
    };
    let end_idx = after_start + rel_end + end_marker.len();
    let mut out = String::with_capacity(source.len() - (end_idx - start_idx) + replacement.len());
    out.push_str(&source[..start_idx]);
    out.push_str(replacement);
    out.push_str(&source[end_idx..]);
    out
}

fn strip_section(source: &str, name: &str) -> String {
    replace_section(source, name, "")
}

/// Compose a mesh shader (monolithic WebGL2, specialized native/WebGPU permutation, or native
/// bindless PBR) from the single shared `arena.wgsl` source.
pub(crate) fn compose_mesh(program: &str, opts: MeshShaderOptions) -> String {
    let bindless = opts.bindless_capacity.is_some();
    let perm = opts.permutation;
    let mut source = if let Some(cap) = opts.bindless_capacity {
        let mut s = format!("enable wgpu_binding_array;\n{}", include_str!("arena.wgsl"));
        s = replace_section(&s, "group2_bindings", BINDLESS_GROUP2_BINDINGS);
        s = replace_section(&s, "env_sample_fn", BINDLESS_ENV_SAMPLE_FN);
        s = s.replacen(
            "// ENGINE_MATERIAL_PROGRAM",
            &format!("{BINDLESS_MATERIAL_SHIM}\n{SANITIZE_COMMON}"),
            1,
        );
        s = replace_section(&s, "vertex_deform", BINDLESS_VERTEX_DEFORM);
        s = strip_section(&s, "normal_deriv_guard_open");
        s = replace_section(
            &s,
            "normal_deriv_guard_bindless",
            "    if _engine_surface.alpha.z > 0.5 {",
        );
        s = replace_section(&s, "standard_fragment_entries", BINDLESS_FRAGMENT_ENTRIES);
        s.replace("{{BINDLESS_CAPACITY}}", &cap.to_string())
    } else {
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
        let extra = if perm == ShaderPermutation::Monolithic {
            format!("{program}\n{bindings}\n{SANITIZE_COMMON}\n{SANITIZE_MATERIAL}\n{OIT}")
        } else {
            format!("{program}\n{bindings}\n{SANITIZE_COMMON}\n{SANITIZE_MATERIAL}")
        };
        include_str!("arena.wgsl").replace("// ENGINE_MATERIAL_PROGRAM", &extra)
    };

    // Color-only specialized permutations and bindless pipelines omit auxiliary pass entry points.
    if perm != ShaderPermutation::Monolithic || bindless {
        source = strip_section(&source, "shadow_vertex_entries");
        source = strip_section(&source, "shadow_fragment_entry");
        source = strip_section(&source, "aux_pass_entry_points");
        source = strip_section(&source, "line_and_oit_entry_points");
    }

    match perm {
        ShaderPermutation::Monolithic => {
            source.push_str(include_str!("toon.wgsl"));
            for module in PRESENTATION_MODULES {
                source.push('\n');
                source.push_str(module);
            }
        }
        ShaderPermutation::PbrBasic => {
            source = strip_section(&source, "pbr_advanced_helpers");
            source = strip_section(&source, "terrain_color");
            source = strip_section(&source, "splatmap_procedural");
            source = replace_section(
                &source,
                "base_color_with_terrain",
                "    var base = max(effect.base_color.rgb * texel.rgb, vec3<f32>(0.0));",
            );
            source = strip_section(&source, "shade_splatmap_block");
            source = strip_section(&source, "shade_toon_branch");
            source = replace_section(
                &source,
                "pbr_advanced_params",
                "        let f0_dielectric = 0.04;\n        let translucency = 0.0;",
            );
            source = strip_section(&source, "pbr_advanced_transmission_diffuse");
            source = replace_section(
                &source,
                "pbr_directional_brdf",
                "            color += _engine_brdf(surf_n, v, l, base, roughness, metallic) * _engine_camera.light_color.rgb * shadow;",
            );
            source = strip_section(&source, "pbr_advanced_directional");
            source = replace_section(
                &source,
                "pbr_local_brdf",
                "                    color += _engine_brdf(surf_n, v, direction, base, roughness, metallic) * local_rad;",
            );
            source = strip_section(&source, "pbr_advanced_local_sss");
            source = strip_section(&source, "pbr_advanced_post");
        }
        ShaderPermutation::PbrAdvanced => {
            source = strip_section(&source, "terrain_color");
            source = strip_section(&source, "splatmap_procedural");
            source = replace_section(
                &source,
                "base_color_with_terrain",
                "    var base = max(effect.base_color.rgb * texel.rgb, vec3<f32>(0.0));",
            );
            source = strip_section(&source, "shade_splatmap_block");
            source = strip_section(&source, "shade_toon_branch");
        }
        ShaderPermutation::SplatmapTerrain => {
            source = strip_section(&source, "pbr_advanced_helpers");
            source = strip_section(&source, "shade_toon_branch");
            source = replace_section(
                &source,
                "pbr_advanced_params",
                "        let f0_dielectric = 0.04;\n        let translucency = 0.0;",
            );
            source = strip_section(&source, "pbr_advanced_transmission_diffuse");
            source = replace_section(
                &source,
                "pbr_directional_brdf",
                "            color += _engine_brdf(surf_n, v, l, base, roughness, metallic) * _engine_camera.light_color.rgb * shadow;",
            );
            source = strip_section(&source, "pbr_advanced_directional");
            source = replace_section(
                &source,
                "pbr_local_brdf",
                "                    color += _engine_brdf(surf_n, v, direction, base, roughness, metallic) * local_rad;",
            );
            source = strip_section(&source, "pbr_advanced_local_sss");
            source = strip_section(&source, "pbr_advanced_post");
        }
        ShaderPermutation::Toon => {
            source = strip_section(&source, "ibl_helpers");
            source = strip_section(&source, "pbr_core_helpers");
            source = strip_section(&source, "pbr_advanced_helpers");
            source = strip_section(&source, "terrain_color");
            source = strip_section(&source, "splatmap_procedural");
            source = replace_section(
                &source,
                "base_color_with_terrain",
                "    var base = max(effect.base_color.rgb * texel.rgb, vec3<f32>(0.0));",
            );
            source = strip_section(&source, "shade_splatmap_block");
            source = strip_section(&source, "shade_pbr_block");
            if !bindless {
                source = strip_section(&source, "standard_lightmap_eval_main");
                source = strip_section(&source, "standard_lightmap_eval_opaque");
            }
            source.push_str(include_str!("toon.wgsl"));
        }
        ShaderPermutation::Unlit => {
            source = strip_section(&source, "ibl_helpers");
            source = strip_section(&source, "shadow_sampling");
            source = strip_section(&source, "pbr_core_helpers");
            source = strip_section(&source, "pbr_advanced_helpers");
            source = strip_section(&source, "terrain_color");
            source = strip_section(&source, "splatmap_procedural");
            source = replace_section(
                &source,
                "base_color_with_terrain",
                "    var base = max(effect.base_color.rgb * texel.rgb, vec3<f32>(0.0));",
            );
            source = strip_section(&source, "shade_splatmap_block");
            source = strip_section(&source, "shade_toon_branch");
            source = strip_section(&source, "shade_pbr_block");
            if !bindless {
                source = strip_section(&source, "standard_shadow_eval_main");
                source = strip_section(&source, "standard_shadow_eval_opaque");
                source = strip_section(&source, "standard_lightmap_eval_main");
                source = strip_section(&source, "standard_lightmap_eval_opaque");
            }
        }
    }

    if opts.tiled {
        source = source.replacen(TILED_GROUP1_ANCHOR, TILED_GROUP1_REPLACEMENT, 1);
        debug_assert!(
            source.contains("var<storage, read> _engine_tiled_lights:"),
            "arena.wgsl group 1 anchor must match"
        );
        if matches!(
            perm,
            ShaderPermutation::Monolithic
                | ShaderPermutation::PbrBasic
                | ShaderPermutation::PbrAdvanced
                | ShaderPermutation::SplatmapTerrain
        ) {
            source = source.replacen(TILED_PBR_LOOP_ANCHOR, TILED_PBR_LOOP_REPLACEMENT, 1);
            debug_assert!(
                source.contains(
                    "let _tiled_base = (_tiled_ty * _engine_tiled_params.tiles_x + _tiled_tx) * 33u;"
                ),
                "arena.wgsl PBR light loop anchor must match"
            );
        }
        if matches!(
            perm,
            ShaderPermutation::Monolithic | ShaderPermutation::Toon
        ) {
            source = source.replacen(TILED_TOON_LOOP_ANCHOR, TILED_TOON_LOOP_REPLACEMENT, 1);
            debug_assert!(
                source.matches("_engine_tile_light_lists[").count()
                    >= if perm == ShaderPermutation::Monolithic {
                        4
                    } else {
                        2
                    },
                "toon.wgsl local light loop anchor must match"
            );
        }
    }

    source
}

pub(super) fn mesh(program: &str) -> String {
    compose_mesh(
        program,
        MeshShaderOptions {
            permutation: ShaderPermutation::Monolithic,
            tiled: false,
            bindless_capacity: None,
        },
    )
}

/// Desktop compute-capable Tiled Forward+ monolithic mesh shader variant.
/// Keeps the default WebGL2-safe `mesh(...)` 16-light UBO path 100% untouched,
/// while injecting read-only tiled light storage buffers into `@group(1)` bindings 3..=5
/// and replacing the PBR and toon local light loops with per-tile index lookups.
pub(super) fn mesh_tiled(program: &str) -> String {
    compose_mesh(
        program,
        MeshShaderOptions {
            permutation: ShaderPermutation::Monolithic,
            tiled: true,
            bindless_capacity: None,
        },
    )
}

/// Native-only bindless PBR mesh shader composed directly from the single shared `arena.wgsl`
/// source (supporting both standard 16-light and Tiled Forward+ lighting, plus `PbrBasic` /
/// `PbrAdvanced` specialization).
#[cfg(any(not(target_arch = "wasm32"), test))]
pub(crate) fn mesh_bindless(capacity: u32, permutation: ShaderPermutation, tiled: bool) -> String {
    debug_assert!(matches!(
        permutation,
        ShaderPermutation::PbrBasic | ShaderPermutation::PbrAdvanced
    ));
    compose_mesh(
        "",
        MeshShaderOptions {
            permutation,
            tiled,
            bindless_capacity: Some(capacity),
        },
    )
}

const BINDLESS_GROUP2_BINDINGS: &str = r#"struct _engine_UvTransform { offset_scale: vec4<f32>, rotation_set: vec4<f32> };
struct _engine_MaterialParameters {
    emissive_normal: vec4<f32>,
    alpha: vec4<f32>,
    occlusion: vec4<f32>,
    transforms: array<_engine_UvTransform, 5>,
};
struct _engine_ImageLighting {
    sh: array<vec4<f32>, 9>,
    settings: vec4<f32>,
    lightmap: vec4<f32>,
    uv: _engine_UvTransform,
};
// Exact 512-byte match for Rust `GpuMaterialEntry` (16-byte / 256-byte aligned).
struct _engine_GpuMaterialEntry {
    surface: _engine_MaterialParameters,       // offset 0..208
    image_lighting: _engine_ImageLighting,     // offset 208..416
    _env_pad: vec4<u32>,                       // offset 416..432
    tex_slots: vec4<u32>,                      // offset 432..448: [base_color, normal, mr, emissive]
    tex_aux: vec4<u32>,                        // offset 448..464: [occlusion, flags, env, lightmap]
    reserved: array<vec4<u32>, 3>,             // offset 464..512
};
@group(2) @binding(0) var<storage, read> _engine_materials: array<_engine_GpuMaterialEntry>;
@group(2) @binding(1) var _engine_textures: binding_array<texture_2d<f32>, {{BINDLESS_CAPACITY}}>;
@group(2) @binding(2) var _engine_tex_sampler: sampler;
@group(2) @binding(3) var _engine_brdf_lut_texture: texture_2d<f32>;
@group(2) @binding(4) var _engine_brdf_lut_sampler: sampler;
@group(2) @binding(5) var _engine_environment_sampler: sampler;
var<private> _engine_surface: _engine_MaterialParameters;
var<private> _engine_image_lighting: _engine_ImageLighting;
var<private> _engine_bindless_env_slot: u32;
var<private> _engine_bindless_flags: u32;
fn _engine_srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let clamped = max(c, vec3<f32>(0.0));
    return select(
        clamped * (1.0 / 12.92),
        pow((clamped + vec3<f32>(0.055)) * (1.0 / 1.055), vec3<f32>(2.4)),
        clamped > vec3<f32>(0.04045),
    );
}"#;

const BINDLESS_ENV_SAMPLE_FN: &str = r#"fn _engine_sample_environment_texel(uv: vec2<f32>, mip: f32) -> vec4<f32> {
    let raw = textureSampleLevel(_engine_textures[_engine_bindless_env_slot], _engine_environment_sampler, uv, mip);
    if (_engine_bindless_flags & 1024u) != 0u {
        return vec4<f32>(_engine_srgb_to_linear(raw.rgb), raw.a);
    }
    return raw;
}"#;

const BINDLESS_MATERIAL_SHIM: &str = r#"struct VertexOutput {
    position: vec3<f32>,
    normal: vec3<f32>,
};
struct MaterialOutput {
    base_color: vec4<f32>,
    emission: vec3<f32>,
    normal: vec3<f32>,
    uv: vec2<f32>,
};"#;

const BINDLESS_VERTEX_DEFORM: &str = r#"fn _engine_vertex_deform(position: vec3<f32>, normal: vec3<f32>, uv: vec2<f32>) -> VertexOutput {
    return VertexOutput(position, normal);
}"#;

const BINDLESS_FRAGMENT_ENTRIES: &str = r#"struct _engine_BindlessPrepared {
    effect: MaterialOutput,
    texel: vec4<f32>,
    base_uv: vec2<f32>,
    n: vec3<f32>,
    normal_variance: f32,
    occlusion: f32,
    baked: vec3<f32>,
    mr: vec4<f32>,
    emissive: vec3<f32>,
    inst_flags: u32,
    facing: bool,
    double_sided: bool,
    alpha: f32,
};

fn _engine_prepare_bindless(input: _engine_VertexOutput, front: bool, use_front_facing: bool) -> _engine_BindlessPrepared {
    let mat_count = max(arrayLength(&_engine_materials), 1u);
    let mat_idx = min(u32(round(max(input.instance_metadata.x, 0.0))), mat_count - 1u);
    let mat = _engine_materials[mat_idx];
    _engine_surface = mat.surface;
    _engine_image_lighting = mat.image_lighting;
    _engine_bindless_env_slot = min(mat.tex_aux.z, {{BINDLESS_CAPACITY}}u - 1u);
    _engine_bindless_flags = mat.tex_aux.y;

    let mat_flags = mat.tex_aux.y;
    let effect = MaterialOutput(input.color, _engine_surface.emissive_normal.rgb, input.normal, input.uv);

    let base_uv = _engine_mapped_uv(0u, input.uv, input.uv1);
    let normal_uv = _engine_mapped_uv(1u, input.uv, input.uv1);
    let mr_uv = _engine_mapped_uv(2u, input.uv, input.uv1);
    let emissive_uv = _engine_mapped_uv(3u, input.uv, input.uv1);
    let occlusion_uv = _engine_mapped_uv(4u, input.uv, input.uv1);
    let lightmap_uv = _engine_lightmap_uv(input.uv, input.uv1);

    // Evaluate derivatives unconditionally in uniform control flow before per-material branches.
    let base_ddx = dpdx(base_uv);
    let base_ddy = dpdy(base_uv);
    let normal_ddx = dpdx(normal_uv);
    let normal_ddy = dpdy(normal_uv);
    let mr_ddx = dpdx(mr_uv);
    let mr_ddy = dpdy(mr_uv);
    let emissive_ddx = dpdx(emissive_uv);
    let emissive_ddy = dpdy(emissive_uv);
    let occlusion_ddx = dpdx(occlusion_uv);
    let occlusion_ddy = dpdy(occlusion_uv);
    let lightmap_ddx = dpdx(lightmap_uv);
    let lightmap_ddy = dpdy(lightmap_uv);

    var texel = vec4<f32>(1.0);
    if (mat_flags & 1u) != 0u {
        let base_slot = min(mat.tex_slots.x, {{BINDLESS_CAPACITY}}u - 1u);
        texel = textureSampleGrad(_engine_textures[base_slot], _engine_tex_sampler, base_uv, base_ddx, base_ddy);
        if (mat_flags & 256u) != 0u {
            texel = vec4<f32>(_engine_srgb_to_linear(texel.rgb), texel.a);
        }
    }
    var normal_texel = vec3<f32>(0.5, 0.5, 1.0);
    if (mat_flags & 2u) != 0u {
        let normal_slot = min(mat.tex_slots.y, {{BINDLESS_CAPACITY}}u - 1u);
        normal_texel = textureSampleGrad(_engine_textures[normal_slot], _engine_tex_sampler, normal_uv, normal_ddx, normal_ddy).rgb;
    }
    var mr = vec4<f32>(1.0);
    if (mat_flags & 4u) != 0u {
        let mr_slot = min(mat.tex_slots.z, {{BINDLESS_CAPACITY}}u - 1u);
        mr = textureSampleGrad(_engine_textures[mr_slot], _engine_tex_sampler, mr_uv, mr_ddx, mr_ddy);
    }
    var emissive = vec3<f32>(1.0);
    if (mat_flags & 8u) != 0u {
        let emissive_slot = min(mat.tex_slots.w, {{BINDLESS_CAPACITY}}u - 1u);
        emissive = textureSampleGrad(_engine_textures[emissive_slot], _engine_tex_sampler, emissive_uv, emissive_ddx, emissive_ddy).rgb;
        if (mat_flags & 512u) != 0u {
            emissive = _engine_srgb_to_linear(emissive);
        }
    }
    var occlusion = 1.0;
    if _engine_surface.occlusion.x > 0.0 && (mat_flags & 16u) != 0u {
        let occlusion_slot = min(mat.tex_aux.x, {{BINDLESS_CAPACITY}}u - 1u);
        let occ_r = textureSampleGrad(_engine_textures[occlusion_slot], _engine_tex_sampler, occlusion_uv, occlusion_ddx, occlusion_ddy).r;
        occlusion = mix(1.0, occ_r, _engine_surface.occlusion.x);
    }
    var baked = vec3<f32>(0.0);
    if _engine_image_lighting.lightmap.x > 0.5 {
        let lightmap_slot = min(mat.tex_aux.w, {{BINDLESS_CAPACITY}}u - 1u);
        var lm = textureSampleGrad(_engine_textures[lightmap_slot], _engine_tex_sampler, lightmap_uv, lightmap_ddx, lightmap_ddy).rgb;
        if (mat_flags & 2048u) != 0u {
            lm = _engine_srgb_to_linear(lm);
        }
        baked = lm * _engine_image_lighting.lightmap.y;
    }

    let inst_flags = u32(round(input.material.w));
    let facing = select(front, !front, (inst_flags & 2u) != 0u);
    let double_sided = (inst_flags & 1u) != 0u;
    let n = _engine_mapped_normal(input, normal_uv, normal_texel, select(true, facing, use_front_facing));
    var normal_variance = 0.0;
    if _engine_camera.env_fx.y > 0.0 {
        let dndx = dpdx(n);
        let dndy = dpdy(n);
        normal_variance = min(dot(dndx, dndx) + dot(dndy, dndy), 1.0);
    }
    let alpha = effect.base_color.a * texel.a;
    return _engine_BindlessPrepared(
        effect, texel, base_uv, n, normal_variance, occlusion, baked, mr, emissive,
        inst_flags, facing, double_sided, alpha,
    );
}

fn _engine_finish_bindless(input: _engine_VertexOutput, prep: _engine_BindlessPrepared, out_alpha: f32) -> vec4<f32> {
    let l = normalize(_engine_camera.light_direction.xyz);
    let nl = max(dot(prep.n, l), 0.0);
    var shadow = 1.0;
    let translucency_code = u32(round(abs(_engine_surface.transforms[0].rotation_set.z))) >> 1u;
    let needs_shadow = nl > 0.0
        || translucency_code != 0u
        || (prep.inst_flags & 24u) != 0u
        || _engine_camera.env_fx.w > 0.0
        || _engine_surface.transforms[4].rotation_set.w > 0.0;
    if _engine_camera.settings.z >= 0.5 && needs_shadow && input.no_shadows <= 0.5 {
        shadow = _engine_shadow_visibility(input.shadow_position, input.world, nl);
    }
    return _engine_shade_surface(
        input, prep.effect, prep.texel, prep.base_uv, prep.n, prep.normal_variance,
        prep.occlusion, shadow, prep.baked, out_alpha, l, nl, true, false, prep.mr, prep.emissive,
    );
}

@fragment fn _engine_fragment_main(
    input: _engine_VertexOutput,
    @builtin(front_facing) front: bool,
) -> @location(0) vec4<f32> {
    let prep = _engine_prepare_bindless(input, front, true);
    if _engine_lod_discard(input.clip.xy, input.lod_fade)
        || (!prep.double_sided && !prep.facing)
        || (_engine_surface.alpha.x == 1.0 && prep.alpha < _engine_surface.alpha.y)
    {
        discard;
    }
    return _engine_finish_bindless(input, prep, prep.alpha);
}

// Strictly discard-free opaque entry point for hardware backface culling and early-Z rejection.
@fragment fn _engine_fragment_opaque(input: _engine_VertexOutput) -> @location(0) vec4<f32> {
    let prep = _engine_prepare_bindless(input, true, false);
    return _engine_finish_bindless(input, prep, 1.0);
}"#;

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
