struct _engine_LocalLight {
    position_range: vec4<f32>,
    color_intensity: vec4<f32>,
    direction_outer: vec4<f32>,
    inner_kind: vec4<f32>,
    area_x: vec4<f32>,
    area_y: vec4<f32>,
};
struct _engine_Camera {
    view_projection: mat4x4<f32>,
    light_projection: mat4x4<f32>,
    eye: vec4<f32>,
    light_direction: vec4<f32>,
    light_color: vec4<f32>,
    ambient_exposure: vec4<f32>,
    fog_color_density: vec4<f32>,
    settings: vec4<f32>,
    lights_info: vec4<f32>,
    lights: array<_engine_LocalLight, 16>,
    local_projections: array<mat4x4<f32>, 12>,
    sky_zenith: vec4<f32>,
    sky_horizon: vec4<f32>,
    sky_ground: vec4<f32>,
    light_projection_far: mat4x4<f32>,
    shadow_cascade: vec4<f32>,
    env_fx: vec4<f32>,
    wind_params: vec4<f32>, // (time_sec, strength, dir_x, dir_z)
};
@group(0) @binding(0) var<uniform> _engine_camera: _engine_Camera;
@group(1) @binding(0) var _engine_shadow_map: texture_depth_2d;
@group(1) @binding(1) var _engine_shadow_sampler: sampler_comparison;
@group(1) @binding(2) var _engine_local_shadow_map: texture_depth_2d;
// @section group2_bindings
@group(2) @binding(0) var _engine_base_color_texture: texture_2d<f32>;
@group(2) @binding(1) var _engine_base_color_sampler: sampler;
@group(2) @binding(2) var _engine_normal_texture: texture_2d<f32>;
@group(2) @binding(3) var _engine_normal_sampler: sampler;
@group(2) @binding(4) var _engine_mr_texture: texture_2d<f32>;
@group(2) @binding(5) var _engine_mr_sampler: sampler;
@group(2) @binding(6) var _engine_emissive_texture: texture_2d<f32>;
@group(2) @binding(7) var _engine_emissive_sampler: sampler;
@group(2) @binding(8) var _engine_occlusion_texture: texture_2d<f32>;
@group(2) @binding(9) var _engine_occlusion_sampler: sampler;
struct _engine_UvTransform { offset_scale: vec4<f32>, rotation_set: vec4<f32> };
struct _engine_MaterialParameters {
    emissive_normal: vec4<f32>,
    alpha: vec4<f32>, // mode; cutoff; has normal map; use authored tangent
    occlusion: vec4<f32>, // occlusion strength; shading mode; outline owner; outline base
    transforms: array<_engine_UvTransform, 5>, // rotation_set.z: (code<<1)|tex_coord ([0]=translucency, [1]=transmission, [2]=ior, [3]=map_mask); rotation_set.w: [0]=clearcoat, [1]=cc_rough, [2]=sheen, [3]=sheen_rough, [4]=rim
};
@group(2) @binding(10) var<uniform> _engine_surface: _engine_MaterialParameters;
struct _engine_ImageLighting {
    sh: array<vec4<f32>, 9>,
    settings: vec4<f32>, // intensity, cos(yaw), sin(yaw), maximum image mip
    lightmap: vec4<f32>, // present, intensity, env_prefilter_mode (0=legacy,1=ggx_hdr_or_srgb,2=ggx_rgbm), rgbm_range
    uv: _engine_UvTransform,
};
@group(2) @binding(20) var _engine_environment_texture: texture_2d<f32>;
@group(2) @binding(21) var _engine_environment_sampler: sampler;
@group(2) @binding(22) var _engine_lightmap_texture: texture_2d<f32>;
@group(2) @binding(23) var _engine_lightmap_sampler: sampler;
@group(2) @binding(24) var<uniform> _engine_image_lighting: _engine_ImageLighting;
@group(2) @binding(27) var _engine_brdf_lut_texture: texture_2d<f32>;
@group(2) @binding(28) var _engine_brdf_lut_sampler: sampler;
// @end group2_bindings
// @section ibl_helpers
fn _engine_environment_direction(n: vec3<f32>) -> vec3<f32> {
    let c = _engine_image_lighting.settings.y;
    let s = _engine_image_lighting.settings.z;
    return vec3<f32>(c*n.x-s*n.z,n.y,s*n.x+c*n.z);
}
fn _engine_environment_diffuse(n: vec3<f32>) -> vec3<f32> {
    let d = _engine_environment_direction(n);
    let sh = _engine_image_lighting.sh;
    return max(vec3<f32>(0.),sh[0].rgb*0.282095 + sh[1].rgb*(0.488603*d.y)
        + sh[2].rgb*(0.488603*d.z) + sh[3].rgb*(0.488603*d.x)
        + sh[4].rgb*(1.092548*d.x*d.y) + sh[5].rgb*(1.092548*d.y*d.z)
        + sh[6].rgb*(0.315392*(3.*d.z*d.z-1.)) + sh[7].rgb*(1.092548*d.x*d.z)
        + sh[8].rgb*(0.546274*(d.x*d.x-d.y*d.y))) * _engine_image_lighting.settings.x;
}
fn _engine_environment_uv(direction: vec3<f32>) -> vec2<f32> {
    return vec2<f32>(atan2(direction.z,direction.x)*0.15915494309+0.5,acos(clamp(direction.y,-1.,1.))*0.31830988618);
}
// @section env_sample_fn
fn _engine_sample_environment_texel(uv: vec2<f32>, mip: f32) -> vec4<f32> {
    return textureSampleLevel(_engine_environment_texture, _engine_environment_sampler, uv, mip);
}
// @end env_sample_fn
fn _engine_environment_specular(reflection: vec3<f32>, roughness: f32) -> vec3<f32> {
    let r = _engine_environment_direction(reflection);
    let mip = clamp(roughness, 0.0, 1.0) * _engine_image_lighting.settings.w;
    let texel = _engine_sample_environment_texel(_engine_environment_uv(r), mip);
    var hdr = texel.rgb;
    if _engine_image_lighting.lightmap.z > 1.5 {
        hdr = texel.rgb * (texel.a * _engine_image_lighting.lightmap.w);
    }
    return hdr * _engine_image_lighting.settings.x;
}
fn _engine_lightmap_uv(uv0:vec2<f32>,uv1:vec2<f32>)->vec2<f32> {
    let t = _engine_image_lighting.uv;
    let uv = select(uv0,uv1,t.rotation_set.z>0.5)*t.offset_scale.zw;
    return t.offset_scale.xy+vec2<f32>(t.rotation_set.x*uv.x-t.rotation_set.y*uv.y,t.rotation_set.y*uv.x+t.rotation_set.x*uv.y);
}
// @end ibl_helpers
// @section group3_bindings
struct _engine_SkinPalette { matrices: array<mat4x4<f32>, 256> };
struct _engine_MorphUniforms {
    weights: array<vec4<f32>, 8>,
    info: vec4<u32>, // (target_count, vertex_count, atlas_width, texels_per_delta)
};
@group(3) @binding(0) var<uniform> _engine_skin_palette: _engine_SkinPalette;
@group(3) @binding(1) var<uniform> _engine_morph: _engine_MorphUniforms;
@group(3) @binding(2) var _engine_morph_deltas: texture_2d<f32>;
fn _engine_morph_weight(t: u32) -> f32 {
    let vec_idx = t >> 2u;
    let lane = t & 3u;
    let v = _engine_morph.weights[vec_idx];
    if lane == 0u { return v.x; }
    if lane == 1u { return v.y; }
    if lane == 2u { return v.z; }
    return v.w;
}
fn _engine_morph_texel(idx: u32, width: u32) -> vec4<f32> {
    let x = i32(idx % width);
    let y = i32(idx / width);
    return textureLoad(_engine_morph_deltas, vec2<i32>(x, y), 0);
}
struct _engine_MorphedVertex {
    position: vec3<f32>,
    normal: vec3<f32>,
    tangent: vec4<f32>,
};
fn _engine_apply_morph(
    vertex_index: u32,
    position: vec3<f32>,
    normal: vec3<f32>,
    tangent: vec4<f32>,
) -> _engine_MorphedVertex {
    let target_count = _engine_morph.info.x;
    if target_count == 0u {
        return _engine_MorphedVertex(position, normal, tangent);
    }
    let width = max(_engine_morph.info.z, 1u);
    let stride = max(_engine_morph.info.w, 2u);
    let base = vertex_index * target_count * stride;
    var pos = position;
    var nrm = normal;
    var tan = tangent.xyz;
    for (var t = 0u; t < 32u; t += 1u) {
        if t >= target_count {
            break;
        }
        let w = _engine_morph_weight(t);
        if w == 0.0 {
            continue;
        }
        let idx = base + t * stride;
        pos += _engine_morph_texel(idx, width).xyz * w;
        nrm += _engine_morph_texel(idx + 1u, width).xyz * w;
        if stride >= 3u {
            tan += _engine_morph_texel(idx + 2u, width).xyz * w;
        }
    }
    let n_len2 = dot(nrm, nrm);
    if n_len2 > 1e-12 {
        nrm = normalize(nrm);
    }
    var out_tan = tangent;
    let t_len2 = dot(tan, tan);
    if stride >= 3u && t_len2 > 1e-12 {
        out_tan = vec4<f32>(normalize(tan), tangent.w);
    }
    return _engine_MorphedVertex(pos, nrm, out_tan);
}
// @end group3_bindings
struct _engine_InstanceData {
    model_row0: vec4<f32>,
    model_row1: vec4<f32>,
    model_row2: vec4<f32>,
    inst_meta: vec4<f32>,
    color: vec4<f32>,
    material: vec4<f32>,
};
struct _engine_VertexInput {
    @location(0) position: vec3<f32>, @location(1) normal: vec3<f32>,
    @location(2) model_row0: vec4<f32>, @location(3) model_row1: vec4<f32>,
    @location(4) model_row2: vec4<f32>, @location(5) inst_meta: vec4<f32>,
    @location(11) uvs: vec4<f32>,
    @location(14) tangent: vec4<f32>,
    @location(12) joints_color: vec4<u32>, @location(13) weights: vec4<f32>,
    @location(9) color: vec4<f32>, @location(10) material: vec4<f32>,
};
struct _engine_VertexOutput {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>, @location(1) color: vec4<f32>,
    @location(2) world: vec3<f32>, @location(3) material: vec4<f32>,
    @location(4) shadow_position: vec4<f32>,
    @location(5) uv: vec2<f32>,
    @location(6) tangent: vec4<f32>,
    @location(7) uv1: vec2<f32>,
    @location(8) terrain_weights: vec4<f32>,
    @location(9) terrain_local: vec3<f32>,
    @location(10) terrain_normal: vec3<f32>,
    @location(11) lod_fade: f32,
    @location(12) no_shadows: f32,
    @location(13) @interpolate(flat) instance_metadata: vec2<f32>,
};
// ENGINE_MATERIAL_PROGRAM
// @section vertex_deform
// Both color and depth consume the same bounded mesh-local deformation.
fn _engine_vertex_deform(position: vec3<f32>, normal: vec3<f32>, uv: vec2<f32>) -> VertexOutput {
    let authored = vertex_effect(VertexInput(position, normal, uv, _engine_camera.lights_info.z));
    var result = VertexOutput(position, normal);
    let delta = authored.position - position;
    let extent = max(max(abs(delta.x),abs(delta.y)),abs(delta.z));
    if all(delta == delta) && extent <= 1e10 {
        let distance = length(delta);
        result.position += delta * min(1., _engine_vertex_radius / max(distance, 0.000001));
    }
    if all(authored.normal == authored.normal) && all(abs(authored.normal) < vec3<f32>(1e10)) && dot(authored.normal,authored.normal)>0.000001 {
        result.normal = normalize(authored.normal);
    }
    return result;
}
// @end vertex_deform
fn _engine_unpack_joints(jc: vec4<u32>) -> vec4<u32> {
    return vec4<u32>(jc.x & 0xffffu, jc.x >> 16u, jc.y & 0xffffu, jc.y >> 16u);
}
fn _engine_unpack_vertex_color(jc: vec4<u32>) -> vec4<f32> {
    return vec4<f32>(
        f32(jc.z & 0xffffu),
        f32(jc.z >> 16u),
        f32(jc.w & 0xffffu),
        f32(jc.w >> 16u),
    ) * (1.0 / 65535.0);
}
// @section skin_helpers
// Skin palettes are mesh-local; the mesh instance matrix is applied once after blending.
fn _engine_skin_matrix(material_z: f32, joints_color: vec4<u32>, weights: vec4<f32>) -> mat4x4<f32> {
    if material_z < 0.5 {
        return mat4x4<f32>(vec4<f32>(1.0,0.0,0.0,0.0),vec4<f32>(0.0,1.0,0.0,0.0),
            vec4<f32>(0.0,0.0,1.0,0.0),vec4<f32>(0.0,0.0,0.0,1.0));
    }
    let joints = _engine_unpack_joints(joints_color);
    return _engine_skin_palette.matrices[joints.x] * weights.x
        + _engine_skin_palette.matrices[joints.y] * weights.y
        + _engine_skin_palette.matrices[joints.z] * weights.z
        + _engine_skin_palette.matrices[joints.w] * weights.w;
}
fn _engine_skin_normal(matrix: mat4x4<f32>, normal: vec3<f32>) -> vec3<f32> {
    // Cofactor / determinant is inverse-transpose. CPU admission rejects singular blends.
    let a = matrix[0].xyz;
    let b = matrix[1].xyz;
    let c = matrix[2].xyz;
    let transformed = mat3x3<f32>(cross(b,c),cross(c,a),cross(a,b)) * normal;
    return transformed / dot(a,cross(b,c));
}
// @end skin_helpers
fn _engine_foliage_wind_offset(
    world_pos: vec3<f32>,
    model_origin: vec3<f32>,
    wind_weights: vec4<f32>,
) -> vec3<f32> {
    let strength = _engine_camera.wind_params.y;
    let trunk_sway = wind_weights.x;
    let branch_flutter = wind_weights.y;
    if strength <= 0.0 || (trunk_sway <= 0.0001 && branch_flutter <= 0.0001) {
        return vec3<f32>(0.0);
    }
    let t = _engine_camera.wind_params.x;
    let dir = _engine_camera.wind_params.zw;
    let leaf_phase = wind_weights.z;
    let phase_seed = dot(model_origin.xz, vec2<f32>(0.37, 0.71)) + leaf_phase * 6.2831853;
    let primary = sin(t * 1.85 + phase_seed) * trunk_sway * strength * 0.28;
    let flutter = sin(t * 4.70 + leaf_phase * 12.56637 + world_pos.y * 1.35) * branch_flutter * strength * 0.09;
    let lateral = cos(t * 1.35 + phase_seed * 1.3) * trunk_sway * strength * 0.09;
    let perp = vec2<f32>(-dir.y, dir.x);
    let disp_xz = dir * (primary + flutter) + perp * lateral;
    let drop_y = -abs(primary) * 0.08 * trunk_sway;
    return vec3<f32>(disp_xz.x, drop_y, disp_xz.y);
}
fn _engine_affine_world(r0: vec4<f32>, r1: vec4<f32>, r2: vec4<f32>, pos: vec3<f32>) -> vec4<f32> {
    let p = vec4<f32>(pos, 1.0);
    return vec4<f32>(dot(r0, p), dot(r1, p), dot(r2, p), 1.0);
}
fn _engine_affine_linear(r0: vec4<f32>, r1: vec4<f32>, r2: vec4<f32>) -> mat3x3<f32> {
    return mat3x3<f32>(
        vec3<f32>(r0.x, r1.x, r2.x),
        vec3<f32>(r0.y, r1.y, r2.y),
        vec3<f32>(r0.z, r1.z, r2.z),
    );
}
fn _engine_cofactor_normal_matrix(m: mat3x3<f32>) -> mat3x3<f32> {
    let c0 = cross(m[1], m[2]);
    let c1 = cross(m[2], m[0]);
    let c2 = cross(m[0], m[1]);
    let det = dot(m[0], c0);
    let inv_det = select(1.0 / det, 0.0, det == 0.0);
    return mat3x3<f32>(c0 * inv_det, c1 * inv_det, c2 * inv_det);
}
fn _engine_eval_vertex_main(
    position: vec3<f32>,
    normal: vec3<f32>,
    uvs: vec4<f32>,
    tangent: vec4<f32>,
    joints_color: vec4<u32>,
    weights: vec4<f32>,
    inst: _engine_InstanceData,
    vertex_index: u32,
    instance_index: u32,
) -> _engine_VertexOutput {
    let model_linear = _engine_affine_linear(inst.model_row0, inst.model_row1, inst.model_row2);
    let skinned = inst.material.z >= 0.5;
    let is_terrain = inst.material.z < -0.5;
    let inst_flags = u32(round(inst.material.w));
    let foliage_wind = !skinned && !is_terrain && (inst_flags & 8u) != 0u;
    let morphed = _engine_apply_morph(vertex_index, position, normal, tangent);
    var local_pos = morphed.position;
    var local_normal = morphed.normal;
    let local_tangent = morphed.tangent;
    var linear = model_linear;
    if skinned && any(weights != vec4<f32>(0.0)) {
        let skin = _engine_skin_matrix(inst.material.z, joints_color, weights);
        local_pos = (skin * vec4<f32>(local_pos, 1.0)).xyz;
        local_normal = _engine_skin_normal(skin, local_normal);
        linear = linear * mat3x3<f32>(skin[0].xyz, skin[1].xyz, skin[2].xyz);
    } else if is_terrain {
        local_pos.y += tangent.w * clamp(-inst.material.z - 1., 0., 1.);
    }
    let deformed = _engine_vertex_deform(local_pos, local_normal, uvs.xy);
    // Match CPU affine point transforms even when normalized f32 weights sum to 1 +/- ULP.
    var world = _engine_affine_world(inst.model_row0, inst.model_row1, inst.model_row2, deformed.position);
    let raw_vc = _engine_unpack_vertex_color(joints_color);
    if foliage_wind {
        let model_origin = vec3<f32>(inst.model_row0.w, inst.model_row1.w, inst.model_row2.w);
        world = vec4<f32>(world.xyz + _engine_foliage_wind_offset(world.xyz, model_origin, raw_vc), 1.0);
    }
    let normal_matrix = _engine_cofactor_normal_matrix(model_linear);
    var output: _engine_VertexOutput;
    output.clip = _engine_camera.view_projection * world;
    output.uv = uvs.xy;
    output.uv1 = uvs.zw;
    output.world = world.xyz;
    output.material = inst.material;
    output.terrain_local = deformed.position;
    output.lod_fade = inst.inst_meta.x;
    output.no_shadows = inst.inst_meta.y;
    output.instance_metadata = vec2<f32>(inst.inst_meta.z, f32(instance_index));
    // Terrain has no skeleton. Reuse inactive skin/UV1 lanes so WebGL2 stays
    // within its portable sixteen vertex attributes (including gl_InstanceID). Maps still use UV0.
    if is_terrain {
        output.color = inst.color * weights;
        output.material.x = uvs.z;
        output.material.y = uvs.w;
        let terrain_normal = normalize(mix(normal, tangent.xyz, clamp(-inst.material.z - 1., 0., 1.)));
        output.normal = normalize(normal_matrix * terrain_normal);
        output.terrain_normal = terrain_normal;
        let raw_weights = vec4<f32>(_engine_unpack_joints(joints_color)) * (1.0 / 65535.0);
        output.terrain_weights = raw_weights / max(dot(raw_weights, vec4<f32>(1.)), 0.00001);
        output.tangent = vec4<f32>(0.);
    } else {
        if foliage_wind {
            let canopy_ao = mix(0.45, 1.0, raw_vc.a);
            output.color = vec4<f32>(inst.color.rgb * canopy_ao, inst.color.a);
        } else {
            let ignore_vc = (inst_flags & 4u) != 0u;
            let vertex_color = select(raw_vc, vec4<f32>(1.0), ignore_vc);
            output.color = inst.color * vertex_color;
        }
        output.normal = normalize(normal_matrix * deformed.normal);
        let orientation = select(-1.0, 1.0, determinant(linear) >= 0.0);
        output.tangent = vec4<f32>(linear * local_tangent.xyz, local_tangent.w * orientation);
        output.terrain_weights = vec4<f32>(0.);
        output.terrain_normal = local_normal;
    }
    output.shadow_position = _engine_camera.light_projection * world;
    return output;
}
@vertex fn _engine_vertex_main(
    input: _engine_VertexInput,
    @builtin(vertex_index) vertex_index: u32,
    @builtin(instance_index) instance_index: u32,
) -> _engine_VertexOutput {
    let inst = _engine_InstanceData(
        input.model_row0,
        input.model_row1,
        input.model_row2,
        input.inst_meta,
        input.color,
        input.material,
    );
    return _engine_eval_vertex_main(
        input.position,
        input.normal,
        input.uvs,
        input.tangent,
        input.joints_color,
        input.weights,
        inst,
        vertex_index,
        instance_index,
    );
}
struct _engine_StaticVertexInput {
    @location(0) position: vec3<f32>,
    @location(1) oct_nrm_tan: vec4<f32>,
    @location(2) model_row0: vec4<f32>,
    @location(3) model_row1: vec4<f32>,
    @location(4) model_row2: vec4<f32>,
    @location(5) inst_meta: vec4<f32>,
    @location(11) uv0: vec2<f32>,
    @location(12) uv1: vec2<f32>,
    @location(13) color: vec4<f32>,
    @location(14) tangent_sign: f32,
    @location(9) inst_color: vec4<f32>,
    @location(10) material: vec4<f32>,
};
fn _engine_decode_oct(e: vec2<f32>) -> vec3<f32> {
    var v = vec3<f32>(e.x, e.y, 1.0 - abs(e.x) - abs(e.y));
    if v.z < 0.0 {
        let folded = (vec2<f32>(1.0) - abs(v.yx)) * select(vec2<f32>(-1.0), vec2<f32>(1.0), v.xy >= vec2<f32>(0.0));
        v.x = folded.x;
        v.y = folded.y;
    }
    return normalize(v);
}
fn _engine_eval_vertex_static(
    position: vec3<f32>,
    oct_nrm_tan: vec4<f32>,
    uv0: vec2<f32>,
    uv1: vec2<f32>,
    vc_color: vec4<f32>,
    tangent_sign: f32,
    inst: _engine_InstanceData,
    instance_index: u32,
) -> _engine_VertexOutput {
    let model_linear = _engine_affine_linear(inst.model_row0, inst.model_row1, inst.model_row2);
    let inst_flags = u32(round(inst.material.w));
    let foliage_wind = (inst_flags & 8u) != 0u;
    let local_normal = _engine_decode_oct(oct_nrm_tan.xy);
    let local_tangent = select(
        vec4<f32>(_engine_decode_oct(oct_nrm_tan.zw), tangent_sign),
        vec4<f32>(0.0),
        tangent_sign == 0.0,
    );
    let deformed = _engine_vertex_deform(position, local_normal, uv0);
    var world = _engine_affine_world(inst.model_row0, inst.model_row1, inst.model_row2, deformed.position);
    let raw_vc = vc_color;
    if foliage_wind {
        let model_origin = vec3<f32>(inst.model_row0.w, inst.model_row1.w, inst.model_row2.w);
        world = vec4<f32>(world.xyz + _engine_foliage_wind_offset(world.xyz, model_origin, raw_vc), 1.0);
    }
    let normal_matrix = _engine_cofactor_normal_matrix(model_linear);
    var output: _engine_VertexOutput;
    output.clip = _engine_camera.view_projection * world;
    output.uv = uv0;
    output.uv1 = uv1;
    output.world = world.xyz;
    output.material = inst.material;
    output.terrain_local = deformed.position;
    output.lod_fade = inst.inst_meta.x;
    output.no_shadows = inst.inst_meta.y;
    output.instance_metadata = vec2<f32>(inst.inst_meta.z, f32(instance_index));
    if foliage_wind {
        let canopy_ao = mix(0.45, 1.0, raw_vc.a);
        output.color = vec4<f32>(inst.color.rgb * canopy_ao, inst.color.a);
    } else {
        let ignore_vc = (inst_flags & 4u) != 0u;
        let vertex_color = select(raw_vc, vec4<f32>(1.0), ignore_vc);
        output.color = inst.color * vertex_color;
    }
    output.normal = normalize(normal_matrix * deformed.normal);
    let orientation = select(-1.0, 1.0, determinant(model_linear) >= 0.0);
    output.tangent = vec4<f32>(model_linear * local_tangent.xyz, local_tangent.w * orientation);
    output.terrain_weights = vec4<f32>(0.0);
    output.terrain_normal = local_normal;
    output.shadow_position = _engine_camera.light_projection * world;
    return output;
}
@vertex fn _engine_vertex_main_static(
    input: _engine_StaticVertexInput,
    @builtin(instance_index) instance_index: u32,
) -> _engine_VertexOutput {
    let inst = _engine_InstanceData(
        input.model_row0,
        input.model_row1,
        input.model_row2,
        input.inst_meta,
        input.inst_color,
        input.material,
    );
    return _engine_eval_vertex_static(
        input.position,
        input.oct_nrm_tan,
        input.uv0,
        input.uv1,
        input.color,
        input.tangent_sign,
        inst,
        instance_index,
    );
}
// ENGINE_OBJECT_ID_VERTEX_ENTRIES
// @section shadow_vertex_entries
struct _engine_ShadowOutput {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) opacity: f32,
    @location(2) facing_flags: f32,
    @location(3) uv1: vec2<f32>,
    @location(4) world: vec3<f32>,
    @location(5) normal: vec3<f32>,
    @location(6) color: vec3<f32>,
    @location(7) lod_fade: f32,
};
fn _engine_eval_vertex_shadow(
    position: vec3<f32>,
    normal: vec3<f32>,
    uvs: vec4<f32>,
    tangent: vec4<f32>,
    joints_color: vec4<u32>,
    weights: vec4<f32>,
    inst: _engine_InstanceData,
    vertex_index: u32,
) -> _engine_ShadowOutput {
    let model_linear = _engine_affine_linear(inst.model_row0, inst.model_row1, inst.model_row2);
    let inst_flags = u32(round(inst.material.w));
    let skinned = inst.material.z >= 0.5;
    let is_terrain = inst.material.z < -0.5;
    let foliage_wind = !skinned && !is_terrain && (inst_flags & 8u) != 0u;
    let morphed = _engine_apply_morph(vertex_index, position, normal, tangent);
    var local_pos = morphed.position;
    var local_normal = morphed.normal;
    if skinned && any(weights != vec4<f32>(0.0)) {
        let skin = _engine_skin_matrix(inst.material.z, joints_color, weights);
        local_pos = (skin * vec4<f32>(local_pos, 1.0)).xyz;
        local_normal = _engine_skin_normal(skin, local_normal);
    } else if is_terrain {
        local_pos.y += tangent.w * clamp(-inst.material.z - 1., 0., 1.);
    }
    let deformed = _engine_vertex_deform(local_pos, local_normal, uvs.xy);
    var world = _engine_affine_world(inst.model_row0, inst.model_row1, inst.model_row2, deformed.position);
    let raw_vc = _engine_unpack_vertex_color(joints_color);
    if foliage_wind {
        let model_origin = vec3<f32>(inst.model_row0.w, inst.model_row1.w, inst.model_row2.w);
        world = vec4<f32>(world.xyz + _engine_foliage_wind_offset(world.xyz, model_origin, raw_vc), 1.0);
    }
    var output: _engine_ShadowOutput;
    output.clip = _engine_camera.light_projection * world;
    output.uv = uvs.xy;
    output.uv1 = uvs.zw;
    output.lod_fade = inst.inst_meta.x;
    output.facing_flags = inst.material.w;
    output.world = world.xyz;
    output.normal = normalize(_engine_cofactor_normal_matrix(model_linear) * deformed.normal);
    if is_terrain {
        output.opacity = inst.color.a;
        output.color = inst.color.rgb * weights.rgb;
    } else if foliage_wind {
        output.opacity = inst.color.a;
        output.color = inst.color.rgb * mix(0.45, 1.0, raw_vc.a);
    } else {
        let ignore_vc = (inst_flags & 4u) != 0u;
        let vertex_color = select(raw_vc, vec4<f32>(1.0), ignore_vc);
        output.opacity = inst.color.a * vertex_color.a;
        output.color = inst.color.rgb * vertex_color.rgb;
    }
    return output;
}
@vertex fn _engine_vertex_shadow(
    input: _engine_VertexInput,
    @builtin(vertex_index) vertex_index: u32,
) -> _engine_ShadowOutput {
    let inst = _engine_InstanceData(
        input.model_row0,
        input.model_row1,
        input.model_row2,
        input.inst_meta,
        input.color,
        input.material,
    );
    return _engine_eval_vertex_shadow(
        input.position,
        input.normal,
        input.uvs,
        input.tangent,
        input.joints_color,
        input.weights,
        inst,
        vertex_index,
    );
}
// Position-only shadow caster vertex entry point for hardware Z-only opaque shadow rendering
// (`fragment: None`, `cull_mode: Back`, no `@group(2)` material bind group).
fn _engine_eval_vertex_shadow_depth(
    position: vec3<f32>,
    normal: vec3<f32>,
    tangent: vec4<f32>,
    joints_color: vec4<u32>,
    weights: vec4<f32>,
    inst: _engine_InstanceData,
    vertex_index: u32,
) -> vec4<f32> {
    let skinned = inst.material.z >= 0.5;
    let is_terrain = inst.material.z < -0.5;
    let morphed = _engine_apply_morph(vertex_index, position, normal, tangent);
    var local_pos = morphed.position;
    if skinned && any(weights != vec4<f32>(0.0)) {
        let skin = _engine_skin_matrix(inst.material.z, joints_color, weights);
        local_pos = (skin * vec4<f32>(local_pos, 1.0)).xyz;
    } else if is_terrain {
        local_pos.y += tangent.w * clamp(-inst.material.z - 1., 0., 1.);
    }
    let world = _engine_affine_world(inst.model_row0, inst.model_row1, inst.model_row2, local_pos);
    return _engine_camera.light_projection * world;
}
@vertex fn _engine_vertex_shadow_depth(
    input: _engine_VertexInput,
    @builtin(vertex_index) vertex_index: u32,
) -> @builtin(position) vec4<f32> {
    let inst = _engine_InstanceData(
        input.model_row0,
        input.model_row1,
        input.model_row2,
        input.inst_meta,
        input.color,
        input.material,
    );
    return _engine_eval_vertex_shadow_depth(
        input.position,
        input.normal,
        input.tangent,
        input.joints_color,
        input.weights,
        inst,
        vertex_index,
    );
}
fn _engine_eval_vertex_shadow_static(
    position: vec3<f32>,
    oct_nrm_tan: vec4<f32>,
    uv0: vec2<f32>,
    uv1: vec2<f32>,
    vc_color: vec4<f32>,
    inst: _engine_InstanceData,
) -> _engine_ShadowOutput {
    let model_linear = _engine_affine_linear(inst.model_row0, inst.model_row1, inst.model_row2);
    let inst_flags = u32(round(inst.material.w));
    let foliage_wind = (inst_flags & 8u) != 0u;
    let local_normal = _engine_decode_oct(oct_nrm_tan.xy);
    let deformed = _engine_vertex_deform(position, local_normal, uv0);
    var world = _engine_affine_world(inst.model_row0, inst.model_row1, inst.model_row2, deformed.position);
    let raw_vc = vc_color;
    if foliage_wind {
        let model_origin = vec3<f32>(inst.model_row0.w, inst.model_row1.w, inst.model_row2.w);
        world = vec4<f32>(world.xyz + _engine_foliage_wind_offset(world.xyz, model_origin, raw_vc), 1.0);
    }
    var output: _engine_ShadowOutput;
    output.clip = _engine_camera.light_projection * world;
    output.uv = uv0;
    output.uv1 = uv1;
    output.lod_fade = inst.inst_meta.x;
    output.facing_flags = inst.material.w;
    output.world = world.xyz;
    output.normal = normalize(_engine_cofactor_normal_matrix(model_linear) * deformed.normal);
    if foliage_wind {
        output.opacity = inst.color.a;
        output.color = inst.color.rgb * mix(0.45, 1.0, raw_vc.a);
    } else {
        let ignore_vc = (inst_flags & 4u) != 0u;
        let vertex_color = select(raw_vc, vec4<f32>(1.0), ignore_vc);
        output.opacity = inst.color.a * vertex_color.a;
        output.color = inst.color.rgb * vertex_color.rgb;
    }
    return output;
}
@vertex fn _engine_vertex_shadow_static(
    input: _engine_StaticVertexInput,
) -> _engine_ShadowOutput {
    let inst = _engine_InstanceData(
        input.model_row0,
        input.model_row1,
        input.model_row2,
        input.inst_meta,
        input.inst_color,
        input.material,
    );
    return _engine_eval_vertex_shadow_static(
        input.position,
        input.oct_nrm_tan,
        input.uv0,
        input.uv1,
        input.color,
        inst,
    );
}
@vertex fn _engine_vertex_shadow_depth_static(
    input: _engine_StaticVertexInput,
) -> @builtin(position) vec4<f32> {
    let world = _engine_affine_world(input.model_row0, input.model_row1, input.model_row2, input.position);
    return _engine_camera.light_projection * world;
}
// ENGINE_OBJECT_ID_SHADOW_VERTEX_ENTRIES
// @end shadow_vertex_entries
fn _engine_mapped_uv(index: u32, uv0: vec2<f32>, uv1: vec2<f32>) -> vec2<f32> {
    let transform = _engine_surface.transforms[index];
    let use_uv1 = (u32(round(abs(transform.rotation_set.z))) & 1u) != 0u;
    let uv = select(uv0, uv1, use_uv1) * transform.offset_scale.zw;
    let c = transform.rotation_set.x;
    let s = transform.rotation_set.y;
    return transform.offset_scale.xy + vec2<f32>(c * uv.x - s * uv.y, s * uv.x + c * uv.y);
}
fn _engine_lod_discard(pixel:vec2<f32>, fade:f32)->bool {
    if fade == 0.0 { return false; }
    let cx = u32(pixel.x) & 3u;
    let cy = u32(pixel.y) & 3u;
    let x = cx ^ cy;
    let bayer = ((x & 1u) << 3u) | ((cy & 1u) << 2u) | (((x >> 1u) & 1u) << 1u) | ((cy >> 1u) & 1u);
    let threshold = (f32(bayer) + 0.5) * 0.0625;
    return (fade > 0. && threshold < fade) || (fade < 0. && threshold >= -fade);
}
// @section shadow_fragment_entry
@fragment fn _engine_fragment_shadow(input: _engine_ShadowOutput, @builtin(front_facing) front: bool) {
    if _engine_lod_discard(input.clip.xy,input.lod_fade) {discard;}
    // Sample before divergent discard; mask color and shadow use the same alpha.
    let effect = _engine_material(MaterialInput(vec4(input.color,input.opacity),_engine_surface.emissive_normal.rgb,input.normal,input.uv,input.world,_engine_camera.lights_info.z));
    let flags = u32(round(input.facing_flags));
    let is_splatmap = (flags & 16u) != 0u;
    let alpha = select(textureSample(_engine_base_color_texture, _engine_base_color_sampler, _engine_mapped_uv(0u, effect.uv, input.uv1)).a * effect.base_color.a, effect.base_color.a, is_splatmap);
    let facing = select(front, !front, (flags & 2u) != 0u);
    let double_sided = (flags & 1u) != 0u;
    if (!double_sided && !facing) || (_engine_surface.alpha.x == 1.0 && alpha < _engine_surface.alpha.y) {
        discard;
    }
}
// @end shadow_fragment_entry
// @section shadow_sampling
// Interleaved Gradient Noise (Jimenez 2014) for per-pixel Poisson disk rotation and
// dithered cascade selection: zero texture fetches, strictly WebGL2 GLSL ES 300 safe.
fn _engine_ign(pixel: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(pixel, vec2<f32>(0.06711056, 0.00583715))));
}
fn _engine_shadow_atlas_sample(
    clip: vec4<f32>,
    ndotl: f32,
    u_offset: f32,
    u_scale: f32,
    pixel: vec2<f32>,
) -> f32 {
    let p = clip.xyz / clip.w;
    let tile_uv = p.xy * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    let outside = any(tile_uv < vec2<f32>(0.0)) || any(tile_uv > vec2<f32>(1.0)) || p.z <= 0.0 || p.z >= 1.0;
    let depth = p.z - max(0.0003, 0.0012 * (1.0 - ndotl));
    let texel = _engine_camera.shadow_cascade.zw;
    let pcf = _engine_camera.lights_info.w;
    let low = vec2<f32>(u_offset + texel.x * 0.5, texel.y * 0.5);
    let high = vec2<f32>(u_offset + u_scale - texel.x * 0.5, 1.0 - texel.y * 0.5);
    let uv = vec2<f32>(u_offset + tile_uv.x * u_scale, tile_uv.y);
    if abs(pcf - 1.0) < 0.0001 {
        var visible = textureSampleCompareLevel(_engine_shadow_map, _engine_shadow_sampler, clamp(uv + vec2<f32>(-0.5, -0.5) * texel, low, high), depth);
        visible += textureSampleCompareLevel(_engine_shadow_map, _engine_shadow_sampler, clamp(uv + vec2<f32>(0.5, -0.5) * texel, low, high), depth);
        visible += textureSampleCompareLevel(_engine_shadow_map, _engine_shadow_sampler, clamp(uv + vec2<f32>(-0.5, 0.5) * texel, low, high), depth);
        visible += textureSampleCompareLevel(_engine_shadow_map, _engine_shadow_sampler, clamp(uv + vec2<f32>(0.5, 0.5) * texel, low, high), depth);
        return select(visible * 0.25, 1.0, outside || _engine_camera.settings.z < 0.5);
    }
    let angle = _engine_ign(pixel) * 6.2831853;
    let ca = cos(angle);
    let sa = sin(angle);
    let r0 = vec2<f32>(ca, sa);
    let r1 = vec2<f32>(-sa, ca);
    let radius = texel * pcf;
    var visible = textureSampleCompareLevel(_engine_shadow_map, _engine_shadow_sampler, clamp(uv + (r0 * 0.28 + r1 * 0.42) * radius, low, high), depth);
    visible += textureSampleCompareLevel(_engine_shadow_map, _engine_shadow_sampler, clamp(uv + (r0 * -0.78 + r1 * 0.34) * radius, low, high), depth);
    visible += textureSampleCompareLevel(_engine_shadow_map, _engine_shadow_sampler, clamp(uv + (r0 * 0.66 + r1 * -0.64) * radius, low, high), depth);
    visible += textureSampleCompareLevel(_engine_shadow_map, _engine_shadow_sampler, clamp(uv + (r0 * -0.22 + r1 * -0.94) * radius, low, high), depth);
    return select(visible * 0.25, 1.0, outside || _engine_camera.settings.z < 0.5);
}
fn _engine_shadow_edge_fade(shadow: f32, p: vec3<f32>) -> f32 {
    let edge = max(abs(p.x), abs(p.y));
    if edge <= 0.9 {
        return shadow;
    }
    return mix(shadow, 1.0, smoothstep(0.9, 1.0, edge));
}
fn _engine_shadow_visibility(position: vec4<f32>, world: vec3<f32>, ndotl: f32, pixel: vec2<f32>) -> f32 {
    if _engine_camera.shadow_cascade.x > 1.5 {
        let p0 = position.xyz / position.w;
        let edge = max(max(abs(p0.x), abs(p0.y)), abs(p0.z * 2.0 - 1.0));
        let c0_valid = edge < 1.0;
        let blend = clamp(_engine_camera.shadow_cascade.y, 0.0, 0.5);
        var use_far = !c0_valid;
        if c0_valid && blend > 0.0001 && edge > 1.0 - blend {
            let t = smoothstep(1.0 - blend, 1.0, edge);
            use_far = _engine_ign(pixel + vec2<f32>(17.0, 31.0)) < t;
        }
        if use_far {
            let far_clip = _engine_camera.light_projection_far * vec4<f32>(world, 1.0);
            let far_vis = _engine_shadow_atlas_sample(far_clip, ndotl, 0.5, 0.5, pixel);
            return _engine_shadow_edge_fade(far_vis, far_clip.xyz / far_clip.w);
        }
        return _engine_shadow_atlas_sample(position, ndotl, 0.0, 0.5, pixel);
    }
    let p = position.xyz / position.w;
    let uv = p.xy * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    // Sampling occurs uniformly; outside the light frustum is explicitly unshadowed.
    let depth = p.z - max(0.0003, 0.0012 * (1.0 - ndotl));
    let texel = _engine_camera.settings.x;
    let pcf = _engine_camera.lights_info.w;
    let outside = any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) || p.z <= 0.0 || p.z >= 1.0;
    if abs(pcf - 1.0) < 0.0001 {
        var visibility = textureSampleCompareLevel(_engine_shadow_map, _engine_shadow_sampler, uv + vec2<f32>(-0.5, -0.5) * texel, depth);
        visibility += textureSampleCompareLevel(_engine_shadow_map, _engine_shadow_sampler, uv + vec2<f32>(0.5, -0.5) * texel, depth);
        visibility += textureSampleCompareLevel(_engine_shadow_map, _engine_shadow_sampler, uv + vec2<f32>(-0.5, 0.5) * texel, depth);
        visibility += textureSampleCompareLevel(_engine_shadow_map, _engine_shadow_sampler, uv + vec2<f32>(0.5, 0.5) * texel, depth);
        let shadow = select(visibility * 0.25, 1.0, outside || _engine_camera.settings.z < 0.5);
        return _engine_shadow_edge_fade(shadow, p);
    }
    let angle = _engine_ign(pixel) * 6.2831853;
    let ca = cos(angle);
    let sa = sin(angle);
    let r0 = vec2<f32>(ca, sa);
    let r1 = vec2<f32>(-sa, ca);
    let radius = texel * pcf;
    var visibility = textureSampleCompareLevel(_engine_shadow_map, _engine_shadow_sampler, uv + (r0 * 0.28 + r1 * 0.42) * radius, depth);
    visibility += textureSampleCompareLevel(_engine_shadow_map, _engine_shadow_sampler, uv + (r0 * -0.78 + r1 * 0.34) * radius, depth);
    visibility += textureSampleCompareLevel(_engine_shadow_map, _engine_shadow_sampler, uv + (r0 * 0.66 + r1 * -0.64) * radius, depth);
    visibility += textureSampleCompareLevel(_engine_shadow_map, _engine_shadow_sampler, uv + (r0 * -0.22 + r1 * -0.94) * radius, depth);
    let shadow = select(visibility * 0.25, 1.0, outside || _engine_camera.settings.z < 0.5);
    return _engine_shadow_edge_fade(shadow, p);
}
// Cube-face order matches the CPU atlas planner: +X,-X,+Y,-Y,+Z,-Z.
fn _engine_point_shadow_face(delta: vec3<f32>) -> u32 {
    let a = abs(delta);
    if a.x >= a.y && a.x >= a.z { return select(1u, 0u, delta.x >= 0.0); }
    if a.y >= a.z { return select(3u, 2u, delta.y >= 0.0); }
    return select(5u, 4u, delta.z >= 0.0);
}
fn _engine_local_shadow_visibility(light: _engine_LocalLight, world: vec3<f32>, ndotl: f32, pixel: vec2<f32>) -> f32 {
    if light.inner_kind.z < 0.5 || _engine_camera.settings.z < 0.5 { return 1.0; }
    var index = u32(light.inner_kind.z) - 1u;
    if light.inner_kind.w > 5.5 { index += _engine_point_shadow_face(world - light.position_range.xyz); }
    let clip = _engine_camera.local_projections[index] * vec4<f32>(world, 1.0);
    let p = clip.xyz / clip.w;
    let face_uv = p.xy * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    let origin = vec2<f32>(f32(index % 4u), f32(index / 4u)) * 0.25;
    let texel = _engine_camera.settings.w;
    let low = origin + vec2<f32>(texel * 0.5);
    let high = origin + vec2<f32>(0.25 - texel * 0.5);
    let uv = origin + face_uv * 0.25;
    let depth = p.z - max(light.area_x.w, light.area_y.w * (1.0 - ndotl));
    let pcf = _engine_camera.lights_info.w;
    let outside = any(face_uv < vec2<f32>(0.0)) || any(face_uv > vec2<f32>(1.0)) || p.z <= 0.0 || p.z >= 1.0 || clip.w <= 0.0;
    // Explicit level avoids implicit-derivative uniformity requirements inside
    // per-light branches on WebGL2. Clamp each tap to its own atlas rectangle.
    if abs(pcf - 1.0) < 0.0001 {
        var visible = textureSampleCompareLevel(_engine_local_shadow_map, _engine_shadow_sampler, clamp(uv + vec2<f32>(-0.5,-0.5) * texel,low,high),depth);
        visible += textureSampleCompareLevel(_engine_local_shadow_map, _engine_shadow_sampler, clamp(uv + vec2<f32>(0.5,-0.5) * texel,low,high),depth);
        visible += textureSampleCompareLevel(_engine_local_shadow_map, _engine_shadow_sampler, clamp(uv + vec2<f32>(-0.5,0.5) * texel,low,high),depth);
        visible += textureSampleCompareLevel(_engine_local_shadow_map, _engine_shadow_sampler, clamp(uv + vec2<f32>(0.5,0.5) * texel,low,high),depth);
        return select(visible * 0.25, 1.0, outside);
    }
    let angle = _engine_ign(pixel) * 6.2831853;
    let ca = cos(angle);
    let sa = sin(angle);
    let r0 = vec2<f32>(ca, sa);
    let r1 = vec2<f32>(-sa, ca);
    let radius = texel * pcf;
    var visible = textureSampleCompareLevel(_engine_local_shadow_map, _engine_shadow_sampler, clamp(uv + (r0 * 0.28 + r1 * 0.42) * radius, low, high), depth);
    visible += textureSampleCompareLevel(_engine_local_shadow_map, _engine_shadow_sampler, clamp(uv + (r0 * -0.78 + r1 * 0.34) * radius, low, high), depth);
    visible += textureSampleCompareLevel(_engine_local_shadow_map, _engine_shadow_sampler, clamp(uv + (r0 * 0.66 + r1 * -0.64) * radius, low, high), depth);
    visible += textureSampleCompareLevel(_engine_local_shadow_map, _engine_shadow_sampler, clamp(uv + (r0 * -0.22 + r1 * -0.94) * radius, low, high), depth);
    return select(visible * 0.25, 1.0, outside);
}
// @end shadow_sampling
// @section pbr_core_helpers
fn _engine_analytic_ibl_specular(reflection: vec3<f32>, roughness: f32) -> vec3<f32> {
    let up = clamp(reflection.y, -1.0, 1.0);
    let ambient = _engine_camera.ambient_exposure.rgb;
    let fog_rgb = _engine_camera.fog_color_density.rgb;
    let sun_rgb = _engine_camera.light_color.rgb;
    var zenith = max(ambient * 1.45 + vec3<f32>(0.12, 0.22, 0.42), vec3<f32>(0.0));
    var horizon = max(mix(ambient, fog_rgb, 0.45) * 1.2 + vec3<f32>(0.18, 0.20, 0.24), vec3<f32>(0.0));
    var ground = max(ambient * 0.35 + vec3<f32>(0.04, 0.035, 0.03), vec3<f32>(0.0));
    if _engine_camera.sky_zenith.w > 0.5 {
        zenith = _engine_camera.sky_zenith.rgb;
        horizon = _engine_camera.sky_horizon.rgb;
        ground = _engine_camera.sky_ground.rgb;
    }
    let sky_t = smoothstep(0.0, 0.75, up);
    let ground_t = smoothstep(0.0, -0.55, up);
    let sharp = mix(mix(horizon, zenith, sky_t), ground, ground_t);
    let hemi_avg = (zenith + horizon * 2.0 + ground) * 0.25;
    var env = mix(sharp, hemi_avg, roughness * roughness);
    let sun_l = normalize(_engine_camera.light_direction.xyz);
    let r_dot_l = max(dot(reflection, sun_l), 0.0);
    let sun_exp = mix(48.0, 4.0, roughness);
    env += sun_rgb * (0.12 * (1.0 - roughness * 0.85) * pow(r_dot_l, sun_exp));
    return env;
}
fn _engine_hemisphere_ambient(n: vec3<f32>) -> vec3<f32> {
    let up = clamp(n.y, -1.0, 1.0);
    let ambient = _engine_camera.ambient_exposure.rgb;
    let fog_rgb = _engine_camera.fog_color_density.rgb;
    var zenith = max(ambient * vec3<f32>(0.78, 1.05, 1.55) + vec3<f32>(0.04, 0.10, 0.22), vec3<f32>(0.0));
    var horizon = max(mix(ambient, fog_rgb, 0.35) * 1.05 + vec3<f32>(0.08, 0.09, 0.11), vec3<f32>(0.0));
    var ground = max(ambient * vec3<f32>(0.72, 0.54, 0.38) + vec3<f32>(0.06, 0.035, 0.015), vec3<f32>(0.0));
    if _engine_camera.sky_zenith.w > 0.5 {
        zenith = _engine_camera.sky_zenith.rgb;
        horizon = _engine_camera.sky_horizon.rgb;
        ground = _engine_camera.sky_ground.rgb;
    }
    let sky_t = smoothstep(0.0, 1.0, up);
    let ground_t = smoothstep(0.0, -1.0, up);
    let raw_hemi = mix(mix(horizon, zenith, sky_t), ground, ground_t);
    let luma_w = vec3<f32>(0.2126, 0.7152, 0.0722);
    let ambient_luma = max(dot(ambient, luma_w), 0.0);
    let hemi_luma = dot((zenith + horizon * 2.0 + ground) * 0.25, luma_w);
    return raw_hemi * (ambient_luma / max(hemi_luma, 0.25));
}
fn _engine_aces(color: vec3<f32>) -> vec3<f32> {
    return clamp((color * (2.51 * color + vec3<f32>(0.03))) / (color * (2.43 * color + vec3<f32>(0.59)) + vec3<f32>(0.14)), vec3<f32>(0.0), vec3<f32>(1.0));
}
fn _engine_brdf(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, base: vec3<f32>, roughness: f32, metallic: f32) -> vec3<f32> {
    let nl = dot(n, l);
    if nl <= 0.0 { return vec3<f32>(0.0); }
    // The safe half-vector also handles a light exactly opposite the eye direction.
    let sum = l + v;
    let h = sum * inverseSqrt(max(dot(sum, sum), 1e-10));
    let nv = max(dot(n, v), 0.001);
    let nh = max(dot(n, h), 0.0);
    let vh = max(dot(v, h), 0.0);
    let f0 = mix(vec3<f32>(0.04), base, metallic);
    let omt = 1.0 - vh;
    let omt2 = omt * omt;
    let fresnel = f0 + (vec3<f32>(1.0) - f0) * (omt2 * omt2 * omt);
    let r2 = roughness * roughness;
    let a2 = r2 * r2;
    let denominator = nh * nh * (a2 - 1.0) + 1.0;
    let distribution = a2 / max(3.14159265 * denominator * denominator, 0.00001);
    let k = (roughness + 1.0) * (roughness + 1.0) * 0.125;
    let one_minus_k = 1.0 - k;
    let geometry = (nv / (nv * one_minus_k + k)) * (nl / (nl * one_minus_k + k));
    let specular = distribution * geometry * fresnel / max(4.0 * nv * nl, 0.001);
    let diffuse = (vec3<f32>(1.0) - fresnel) * (1.0 - metallic) * base * 0.31830988618;
    return (diffuse + specular) * nl;
}
// @end pbr_core_helpers
// @section pbr_advanced_helpers
fn _engine_brdf_ior(
    n: vec3<f32>,
    v: vec3<f32>,
    l: vec3<f32>,
    base: vec3<f32>,
    roughness: f32,
    metallic: f32,
    f0_dielectric: f32,
    diffuse_scale: f32,
) -> vec3<f32> {
    let nl = dot(n, l);
    if nl <= 0.0 { return vec3<f32>(0.0); }
    let sum = l + v;
    let h = sum * inverseSqrt(max(dot(sum, sum), 1e-10));
    let nv = max(dot(n, v), 0.001);
    let nh = max(dot(n, h), 0.0);
    let vh = max(dot(v, h), 0.0);
    let f0 = mix(vec3<f32>(f0_dielectric), base, metallic);
    let omt = 1.0 - vh;
    let omt2 = omt * omt;
    let fresnel = f0 + (vec3<f32>(1.0) - f0) * (omt2 * omt2 * omt);
    let r2 = roughness * roughness;
    let a2 = r2 * r2;
    let denominator = nh * nh * (a2 - 1.0) + 1.0;
    let distribution = a2 / max(3.14159265 * denominator * denominator, 0.00001);
    let k = (roughness + 1.0) * (roughness + 1.0) * 0.125;
    let one_minus_k = 1.0 - k;
    let geometry = (nv / (nv * one_minus_k + k)) * (nl / (nl * one_minus_k + k));
    let specular = distribution * geometry * fresnel / max(4.0 * nv * nl, 0.001);
    let diffuse = (vec3<f32>(1.0) - fresnel) * (1.0 - metallic) * base * (0.31830988618 * diffuse_scale);
    return (diffuse + specular) * nl;
}
fn _engine_subsurface_sss(n: vec3<f32>, v: vec3<f32>, l_dir: vec3<f32>, translucency: f32) -> f32 {
    let back_vec = -l_dir - n * 0.35;
    let back_dir = back_vec * inverseSqrt(max(dot(back_vec, back_vec), 1e-10));
    let back_dot = max(dot(v, back_dir), 0.0);
    let b2 = back_dot * back_dot;
    return (b2 * b2) * translucency;
}
fn _engine_clearcoat_fresnel(cos_theta: f32) -> f32 {
    let omt = 1.0 - clamp(cos_theta, 0.0, 1.0);
    let omt2 = omt * omt;
    return 0.04 + 0.96 * (omt2 * omt2 * omt);
}
fn _engine_clearcoat_spec(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, cc_roughness: f32) -> f32 {
    let nl = dot(n, l);
    if nl <= 0.0 { return 0.0; }
    let sum = l + v;
    let h = sum * inverseSqrt(max(dot(sum, sum), 1e-10));
    let nv = max(dot(n, v), 0.001);
    let nh = max(dot(n, h), 0.0);
    let vh = max(dot(v, h), 0.0);
    let fresnel = _engine_clearcoat_fresnel(vh);
    let r2 = cc_roughness * cc_roughness;
    let a2 = r2 * r2;
    let denominator = nh * nh * (a2 - 1.0) + 1.0;
    let distribution = a2 / max(3.14159265 * denominator * denominator, 1e-12);
    let k = (cc_roughness + 1.0) * (cc_roughness + 1.0) * 0.125;
    let one_minus_k = 1.0 - k;
    let geometry = (nv / (nv * one_minus_k + k)) * (nl / (nl * one_minus_k + k));
    return (distribution * geometry * fresnel / max(4.0 * nv * nl, 0.001)) * nl;
}
fn _engine_sheen_lobe(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, sheen_roughness: f32) -> f32 {
    let nl = dot(n, l);
    if nl <= 0.0 { return 0.0; }
    let sum = l + v;
    let h = sum * inverseSqrt(max(dot(sum, sum), 1e-10));
    let nv = max(dot(n, v), 0.001);
    let nh = clamp(dot(n, h), 0.0, 1.0);
    let inv_r = 1.0 / max(sheen_roughness, 0.07);
    let sin2h = max(1.0 - nh * nh, 0.0078125);
    // sin2h >= 0.0078125 > 0.0 keeps pow strictly WebGL2-safe.
    let d_charlie = (2.0 + inv_r) * pow(sin2h, inv_r * 0.5) * 0.15915494;
    let vis = 1.0 / max(4.0 * (nv + nl - nv * nl), 0.001);
    return d_charlie * vis * nl;
}
// @end pbr_advanced_helpers

fn _engine_mapped_normal(input: _engine_VertexOutput, uv: vec2<f32>, normal_texel: vec3<f32>, facing: bool) -> vec3<f32> {
    let geometric = normalize(input.normal);
    var mapped = geometric;
    // `_engine_surface.alpha.z` is uniform per draw call on standard pipelines:
    // skip derivatives and tangent-frame math entirely when no normal map is bound.
    // On bindless pipelines derivatives execute in uniform control flow first.
    // @section normal_deriv_guard_open
    if _engine_surface.alpha.z > 0.5 {
    // @end normal_deriv_guard_open
        // Evaluate derivatives uniformly even when an authored tangent exists.
        let px = dpdx(input.world);
        let py = dpdy(input.world);
        let ux = dpdx(uv);
        let uy = dpdy(uv);
    // @section normal_deriv_guard_bindless
    // @end normal_deriv_guard_bindless
        let determinant_uv = ux.x * uy.y - ux.y * uy.x;
        var tangent = input.tangent.xyz;
        var handedness = input.tangent.w;
        if dot(tangent, tangent) < 0.00000001 || _engine_surface.alpha.w < 0.5 {
            // Divide by the UV determinant: a numerator-only tangent shrinks with
            // screen resolution and can incorrectly trip the geometric fallback.
            let uv_scale = max(length(ux) * length(uy), 1e-30);
            if abs(determinant_uv) > uv_scale * 0.000001 {
                let inv_det = 1.0 / determinant_uv;
                tangent = (px * uy.y - py * ux.y) * inv_det;
                let bitangent = (py * ux.x - px * uy.x) * inv_det;
                handedness = select(-1.0, 1.0, dot(cross(geometric, tangent), bitangent) >= 0.0);
            } else {
                tangent = vec3<f32>(0.0);
            }
        }
        tangent -= geometric * dot(geometric, tangent);
        if dot(tangent, tangent) > 0.00000001 {
            let t = normalize(tangent);
            let b = cross(geometric, t) * handedness;
            let encoded = normal_texel * 2.0 - vec3<f32>(1.0);
            let sampled = vec3<f32>(encoded.xy * _engine_surface.emissive_normal.w, encoded.z);
            let candidate = mat3x3<f32>(t, b, geometric) * sampled;
            if dot(candidate, candidate) > 0.00000001 { mapped = normalize(candidate); }
        }
    }
    return select(-mapped, mapped, facing);
}

// @section aux_pass_entry_points
// Color-packed 24-bit depth is portable on WebGL, unlike noncomparison depth reads.
fn _engine_packed_depth(input: _engine_VertexOutput, front: bool) -> vec4<f32> {
    if _engine_lod_discard(input.clip.xy,input.lod_fade) {discard;}
    let effect = _engine_material(MaterialInput(input.color,_engine_surface.emissive_normal.rgb,input.normal,input.uv,input.world,_engine_camera.lights_info.z));
    let texel = textureSample(_engine_base_color_texture,_engine_base_color_sampler,_engine_mapped_uv(0u,effect.uv,input.uv1));
    let flags = u32(round(input.material.w));
    let facing = select(front, !front, (flags & 2u) != 0u);
    let double_sided = (flags & 1u) != 0u;
    if (!double_sided && !facing) || (_engine_surface.alpha.x==1. && texel.a*effect.base_color.a<_engine_surface.alpha.y) {discard;}
    let packed = u32(clamp(input.clip.z,0.,1.)*16777215.);
    return vec4<f32>(f32((packed>>16u)&255u),f32((packed>>8u)&255u),f32(packed&255u),255.)/255.;
}

@fragment fn _engine_fragment_soft_depth(input: _engine_VertexOutput, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    return _engine_packed_depth(input,front);
}
struct _engine_OutlineDepth { @location(0) depth: vec4<f32>, @location(1) identity: vec4<f32> };
fn _engine_outline_identity(input: _engine_VertexOutput) -> vec4<f32> {
    let policy=u32(_engine_surface.occlusion.z);
    let owner=policy%1024u;
    let serial=select(0u,(u32(input.instance_metadata.y)-u32(_engine_surface.occlusion.w))&65535u,policy>=1024u);
    let id=select(0u,(owner<<16u)|serial,owner>0u);
    return vec4<f32>(f32((id>>24u)&255u),f32((id>>16u)&255u),f32((id>>8u)&255u),f32(id&255u))/255.;
}
@fragment fn _engine_fragment_outline_depth(input: _engine_VertexOutput, @builtin(front_facing) front: bool) -> _engine_OutlineDepth {
    return _engine_OutlineDepth(_engine_packed_depth(input,front),_engine_outline_identity(input));
}
// @end aux_pass_entry_points


// @section terrain_color
// Explicit local-space projection remains stable when an owner moves. Textures
// are sRGB color; numeric roughness/metallic retain source weight ownership.
fn _engine_terrain_color(input:_engine_VertexOutput)->vec3<f32> {
    if input.material.z >= -0.5 || _engine_program_parameters.values[8].x < 0.5 { return vec3<f32>(1.); }
    let n=abs(normalize(input.terrain_normal));
    let blend=n/max(n.x+n.y+n.z,0.00001);
    var result=vec3<f32>(0.);
    if input.terrain_weights[0] > 0.0 {
        let p0=input.terrain_local*_engine_program_parameters.values[0].x;
        var color0=textureSampleLevel(_engine_program_texture_0,_engine_program_sampler_0,fract(p0.xz),0.).rgb;
        if _engine_program_parameters.values[0].y > 0.5 {
            let xy0=textureSampleLevel(_engine_program_texture_0,_engine_program_sampler_0,fract(p0.xy),0.).rgb;
            let zy0=textureSampleLevel(_engine_program_texture_0,_engine_program_sampler_0,fract(p0.zy),0.).rgb;
            color0=zy0*blend.x+color0*blend.y+xy0*blend.z;
        }
        result+=color0*_engine_program_parameters.values[4].rgb*input.terrain_weights[0];
    }
    if input.terrain_weights[1] > 0.0 {
        let p1=input.terrain_local*_engine_program_parameters.values[1].x;
        var color1=textureSampleLevel(_engine_program_texture_1,_engine_program_sampler_1,fract(p1.xz),0.).rgb;
        if _engine_program_parameters.values[1].y > 0.5 {
            let xy1=textureSampleLevel(_engine_program_texture_1,_engine_program_sampler_1,fract(p1.xy),0.).rgb;
            let zy1=textureSampleLevel(_engine_program_texture_1,_engine_program_sampler_1,fract(p1.zy),0.).rgb;
            color1=zy1*blend.x+color1*blend.y+xy1*blend.z;
        }
        result+=color1*_engine_program_parameters.values[5].rgb*input.terrain_weights[1];
    }
    if input.terrain_weights[2] > 0.0 {
        let p2=input.terrain_local*_engine_program_parameters.values[2].x;
        var color2=textureSampleLevel(_engine_program_texture_2,_engine_program_sampler_2,fract(p2.xz),0.).rgb;
        if _engine_program_parameters.values[2].y > 0.5 {
            let xy2=textureSampleLevel(_engine_program_texture_2,_engine_program_sampler_2,fract(p2.xy),0.).rgb;
            let zy2=textureSampleLevel(_engine_program_texture_2,_engine_program_sampler_2,fract(p2.zy),0.).rgb;
            color2=zy2*blend.x+color2*blend.y+xy2*blend.z;
        }
        result+=color2*_engine_program_parameters.values[6].rgb*input.terrain_weights[2];
    }
    if input.terrain_weights[3] > 0.0 {
        let p3=input.terrain_local*_engine_program_parameters.values[3].x;
        var color3=textureSampleLevel(_engine_program_texture_3,_engine_program_sampler_3,fract(p3.xz),0.).rgb;
        if _engine_program_parameters.values[3].y > 0.5 {
            let xy3=textureSampleLevel(_engine_program_texture_3,_engine_program_sampler_3,fract(p3.xy),0.).rgb;
            let zy3=textureSampleLevel(_engine_program_texture_3,_engine_program_sampler_3,fract(p3.zy),0.).rgb;
            color3=zy3*blend.x+color3*blend.y+xy3*blend.z;
        }
        result+=color3*_engine_program_parameters.values[7].rgb*input.terrain_weights[3];
    }
    return result;
}
// @end terrain_color

// @section splatmap_procedural
// Sin-free deterministic hashes (WebGL2 GLSL ES 3.00 & Metal WGSL identical).
fn _engine_hash12(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.x, p.y, p.x) * 0.1031);
    p3 += vec3<f32>(dot(p3, p3.yzx + vec3<f32>(33.33)));
    return fract((p3.x + p3.y) * p3.z);
}

fn _engine_hash22(p: vec2<f32>) -> vec2<f32> {
    var p3 = fract(vec3<f32>(p.x, p.y, p.x) * vec3<f32>(0.1031, 0.1030, 0.0973));
    p3 += vec3<f32>(dot(p3, p3.yzx + vec3<f32>(33.33)));
    return fract((p3.xx + p3.yz) * p3.zy);
}

fn _engine_value_noise2(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (vec2<f32>(3.0) - 2.0 * f);
    let a = _engine_hash12(i);
    let b = _engine_hash12(i + vec2<f32>(1.0, 0.0));
    let c = _engine_hash12(i + vec2<f32>(0.0, 1.0));
    let d = _engine_hash12(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn _engine_fbm3(p: vec2<f32>) -> f32 {
    var v = 0.0;
    var amp = 0.5;
    var q = p;
    v += amp * _engine_value_noise2(q);
    q = vec2<f32>(q.x * 1.6 - q.y * 1.2, q.x * 1.2 + q.y * 1.6) + vec2<f32>(17.1, 31.7);
    amp *= 0.5;
    v += amp * _engine_value_noise2(q);
    q = vec2<f32>(q.x * 1.6 - q.y * 1.2, q.x * 1.2 + q.y * 1.6) + vec2<f32>(11.3, 23.9);
    amp *= 0.5;
    v += amp * _engine_value_noise2(q);
    return v * (1.0 / 0.875);
}

// Jittered 2D Voronoi flagstone/cobblestone synthesis returning:
//   x = exact distance to nearest mortar seam,
//   y = deterministic per-stone id in [0, 1),
//   zw = analytical bevel + dome normal gradient in XZ.
fn _engine_voronoi_cobble(p: vec2<f32>) -> vec4<f32> {
    let cell = floor(p);
    let frac = fract(p);
    var min_d2 = 16.0;
    var best_r = vec2<f32>(0.0);
    var best_cell = cell;
    for (var oy = -1; oy <= 1; oy += 1) {
        for (var ox = -1; ox <= 1; ox += 1) {
            let nb = vec2<f32>(f32(ox), f32(oy));
            let jitter = 0.14 + 0.72 * _engine_hash22(cell + nb);
            let r = nb + jitter - frac;
            let d2 = dot(r, r);
            if d2 < min_d2 {
                min_d2 = d2;
                best_r = r;
                best_cell = cell + nb;
            }
        }
    }
    var min_edge = 8.0;
    var seam_dir = vec2<f32>(0.0);
    for (var oy = -1; oy <= 1; oy += 1) {
        for (var ox = -1; ox <= 1; ox += 1) {
            let nb = vec2<f32>(f32(ox), f32(oy));
            let jitter = 0.14 + 0.72 * _engine_hash22(cell + nb);
            let r = nb + jitter - frac;
            let diff = r - best_r;
            let diff_len_sq = dot(diff, diff);
            if diff_len_sq > 1e-5 {
                let inv_len = inverseSqrt(diff_len_sq);
                let dir = diff * inv_len;
                let edge_d = dot(0.5 * (best_r + r), dir);
                if edge_d < min_edge {
                    min_edge = edge_d;
                    seam_dir = dir;
                }
            }
        }
    }
    let cell_id = _engine_hash12(best_cell);
    let bevel = smoothstep(0.025, 0.08, min_edge) * (1.0 - smoothstep(0.08, 0.24, min_edge));
    let dome = smoothstep(0.05, 0.18, min_edge);
    let grad_xz = seam_dir * (bevel * 0.95) - best_r * (dome * 0.42);
    return vec4<f32>(min_edge, cell_id, grad_xz.x, grad_xz.y);
}

struct _engine_SplatResult {
    albedo: vec3<f32>,
    roughness: f32,
    normal: vec3<f32>,
};

// 4-channel MOLDPAK1 terrain splatmap (R=grass, G=dirt, B=cliff_rock, A=road_cobble)
// with multi-octave FBM biome detail, jittered Voronoi cobblestones, triplanar fractured
// cliff strata on steep slopes (`abs(world_normal.y) < 0.72`), and world-space micro-bump.
fn _engine_moldpack_splatmap(texel: vec4<f32>, world_pos: vec3<f32>, n: vec3<f32>) -> _engine_SplatResult {
    // Recover linear 0..1 splat weights from sRGB-decoded RGB + linear A channel (strictly >0 base for WebGL2 pow).
    let sw_rgb = select(vec3<f32>(0.0), pow(max(texel.rgb, vec3<f32>(0.0001)), vec3<f32>(0.45454545)), texel.rgb > vec3<f32>(0.0001));
    let sw = vec4<f32>(sw_rgb, texel.a);
    let w = sw / max(dot(sw, vec4<f32>(1.0)), 0.0001);

    let xz = world_pos.xz;
    let slope_rock = clamp((0.72 - abs(n.y)) / 0.26, 0.0, 1.0);
    let rock_weight = clamp(w.b + slope_rock * 0.85 * (1.0 - w.b), 0.0, 1.0);

    let micro_fbm = _engine_fbm3(xz * 2.35 + vec2<f32>(4.1, 7.3));
    let micro_dx = _engine_fbm3((xz + vec2<f32>(0.08, 0.0)) * 2.35 + vec2<f32>(4.1, 7.3)) - micro_fbm;
    let micro_dz = _engine_fbm3((xz + vec2<f32>(0.0, 0.08)) * 2.35 + vec2<f32>(4.1, 7.3)) - micro_fbm;

    var macro_fbm = 0.0;
    if w.r > 0.01 || w.a > 0.01 {
        macro_fbm = _engine_fbm3(xz * 0.24);
    }

    var dirt_fbm = 0.0;
    if w.g > 0.01 || w.a > 0.01 {
        dirt_fbm = _engine_fbm3(xz * 0.55 + vec2<f32>(13.7, 5.9));
    }

    var albedo = vec3<f32>(0.0);
    var rough = 0.0;
    var flat_grad = vec2<f32>(0.0);

    // R = Grass: sunlit mossy highland meadow with 3-octave FBM sun-dappled patches & micro-tufts.
    if w.r > 0.01 {
        let grass_moss = vec3<f32>(0.11, 0.27, 0.055);
        let grass_clover = vec3<f32>(0.24, 0.44, 0.095);
        let grass_sun_tip = vec3<f32>(0.36, 0.42, 0.11);
        let grass_base = mix(grass_moss, grass_clover, smoothstep(0.24, 0.78, macro_fbm));
        let grass_albedo = mix(grass_base, grass_sun_tip, smoothstep(0.55, 0.90, micro_fbm) * 0.42)
            * (0.84 + 0.30 * micro_fbm);
        let grass_grad = vec2<f32>(micro_dx, micro_dz) * 1.45;
        albedo += grass_albedo * w.r;
        rough += 0.86 * w.r;
        flat_grad += grass_grad * w.r;
    }

    // G = Dirt: warm loamy soil with pebbled grain and soft road-shoulder blending.
    if w.g > 0.01 {
        let pebble = _engine_value_noise2(xz * 6.8 + vec2<f32>(2.3, 9.4));
        let pebble_dx = _engine_value_noise2((xz + vec2<f32>(0.06, 0.0)) * 6.8 + vec2<f32>(2.3, 9.4)) - pebble;
        let pebble_dz = _engine_value_noise2((xz + vec2<f32>(0.0, 0.06)) * 6.8 + vec2<f32>(2.3, 9.4)) - pebble;
        let dirt_loam = vec3<f32>(0.23, 0.14, 0.072);
        let dirt_ochre = vec3<f32>(0.42, 0.27, 0.14);
        let dirt_pebble = vec3<f32>(0.50, 0.44, 0.36);
        var dirt_albedo = mix(dirt_loam, dirt_ochre, smoothstep(0.22, 0.80, dirt_fbm));
        dirt_albedo = mix(dirt_albedo, dirt_pebble, smoothstep(0.74, 0.92, pebble) * 0.45);
        let dirt_grad = vec2<f32>(micro_dx * 0.9 + pebble_dx * 1.2, micro_dz * 0.9 + pebble_dz * 1.2);
        albedo += dirt_albedo * w.g;
        rough += 0.90 * w.g;
        flat_grad += dirt_grad * w.g;
    }

    // B = Cliff Rock & steep slopes: triplanar stratified fractured rock with crevice darkening.
    var cliff_albedo = vec3<f32>(0.0);
    var rock_strata_hi = 0.0;
    var rock_dy = 0.0;
    if w.b > 0.01 || slope_rock > 0.01 {
        let an = abs(n);
        let tri_w = an / max(an.x + an.y + an.z, 0.0001);
        let rock_zy = _engine_fbm3(vec2<f32>(world_pos.z * 0.45, world_pos.y * 1.85)) * 0.65
            + _engine_fbm3(vec2<f32>(world_pos.z * 1.9, world_pos.y * 0.65)) * 0.35;
        let rock_xy = _engine_fbm3(vec2<f32>(world_pos.x * 0.45, world_pos.y * 1.85)) * 0.65
            + _engine_fbm3(vec2<f32>(world_pos.x * 1.9, world_pos.y * 0.65)) * 0.35;
        let rock_xz = _engine_fbm3(xz * 0.95 + vec2<f32>(8.2, 14.6));
        let rock_detail = rock_zy * tri_w.x + rock_xz * tri_w.y + rock_xy * tri_w.z;
        let rock_crevice = smoothstep(0.22, 0.56, rock_detail);
        rock_strata_hi = smoothstep(0.58, 0.88, rock_detail);
        let cliff_dark = vec3<f32>(0.11, 0.115, 0.125);
        let cliff_mid = vec3<f32>(0.29, 0.27, 0.25);
        let cliff_warm = vec3<f32>(0.42, 0.38, 0.32);
        cliff_albedo = mix(mix(cliff_dark, cliff_mid, rock_crevice), cliff_warm, rock_strata_hi * 0.55);
        rock_dy = (_engine_fbm3(vec2<f32>(world_pos.x * 0.45, (world_pos.y + 0.08) * 1.85)) - rock_xy) * tri_w.z
            + (_engine_fbm3(vec2<f32>(world_pos.z * 0.45, (world_pos.y + 0.08) * 1.85)) - rock_zy) * tri_w.x;
        albedo += cliff_albedo * w.b;
        rough += (0.84 - 0.14 * rock_strata_hi) * w.b;
    }

    // A = Road Cobble: jittered 2D Voronoi flagstones with recessed mortar seams & per-stone tint.
    if w.a > 0.01 {
        let cobble_p = xz * 1.65 + vec2<f32>(macro_fbm * 0.18, micro_fbm * 0.10);
        let vor = _engine_voronoi_cobble(cobble_p);
        let mortar_mask = smoothstep(0.055, 0.145, vor.x);
        let stone_id = vor.y;
        let stone_sand = vec3<f32>(0.48, 0.41, 0.32);
        let stone_granite = vec3<f32>(0.34, 0.33, 0.31);
        let stone_lime = vec3<f32>(0.55, 0.49, 0.39);
        var stone_tint = mix(stone_granite, stone_sand, smoothstep(0.15, 0.65, stone_id));
        stone_tint = mix(stone_tint, stone_lime, smoothstep(0.65, 0.95, stone_id) * 0.7);
        stone_tint *= 0.86 + 0.24 * micro_fbm;
        let mortar_albedo = vec3<f32>(0.13, 0.11, 0.085) * (0.85 + 0.30 * dirt_fbm);
        let road_albedo = mix(mortar_albedo, stone_tint, mortar_mask);
        let road_rough = mix(0.94, 0.64 + 0.14 * (1.0 - stone_id), mortar_mask);
        let road_grad = vor.zw * 0.42 + vec2<f32>(micro_dx, micro_dz) * 0.55;
        albedo += road_albedo * w.a;
        rough += road_rough * w.a;
        flat_grad += road_grad * w.a;
    }

    // Steep slopes (`abs(world_normal.y) < 0.72`) smoothly transition into triplanar cliff rock.
    if slope_rock > 0.01 {
        albedo = mix(albedo, cliff_albedo, slope_rock * 0.85);
        rough = mix(rough, 0.80 - 0.12 * rock_strata_hi, slope_rock * 0.85);
    }

    // Combine world-space micro-bump perturbation cleanly and renormalize.
    let rock_bump = vec3<f32>(micro_dx * 1.8, rock_dy * 2.4, micro_dz * 1.8) * rock_weight;
    let bump = vec3<f32>(-flat_grad.x, 0.0, -flat_grad.y) * (1.0 - slope_rock * 0.75) + rock_bump;
    let raw_n = n + bump * 0.48;
    let perturbed_n = raw_n * inverseSqrt(max(dot(raw_n, raw_n), 1e-8));
    return _engine_SplatResult(albedo, rough, perturbed_n);
}
// @end splatmap_procedural

fn _engine_shade_surface(
    input: _engine_VertexOutput,
    effect: MaterialOutput,
    texel: vec4<f32>,
    base_uv: vec2<f32>,
    n: vec3<f32>,
    normal_variance: f32,
    occlusion: f32,
    shadow: f32,
    baked: vec3<f32>,
    alpha: f32,
    l: vec3<f32>,
    nl: f32,
    lit_pbr: bool,
    lit_toon: bool,
    mr: vec4<f32>,
    emissive: vec3<f32>,
) -> vec4<f32> {
    let to_eye = _engine_camera.eye.xyz - input.world;
    let eye_dist_sq = dot(to_eye, to_eye);
    let v = to_eye * inverseSqrt(max(eye_dist_sq, 1e-12));
    let surface_flags = u32(round(input.material.w));
    let is_splatmap = (surface_flags & 16u) != 0u;
    let is_foliage_wind = (surface_flags & 8u) != 0u
        && !is_splatmap
        && input.material.z >= -0.5
        && input.material.z < 0.5;
    // @section base_color_with_terrain
    var base = max(effect.base_color.rgb * texel.rgb * _engine_terrain_color(input), vec3<f32>(0.0));
    // @end base_color_with_terrain
    var splat_roughness = input.material.x;
    var surf_n = n;
    var surf_nl = nl;
    // @section shade_splatmap_block
    if is_splatmap {
        let splat = _engine_moldpack_splatmap(texel, input.world, n);
        base = max(effect.base_color.rgb * splat.albedo, vec3<f32>(0.0));
        splat_roughness = splat.roughness;
        surf_n = splat.normal;
        surf_nl = max(dot(surf_n, l), 0.0);
    }
    // @end shade_splatmap_block
    // Unlit retains material-program color/UV/normal preparation, alpha policy,
    // emission and fog. Derivative texture reads above remain unconditional.
    var color = base;
    var out_alpha = alpha;
    // @section shade_toon_branch
    if lit_toon {
        let intensity = _engine_toon_intensity(input, surf_n, l, surf_nl, shadow);
        let glint = _engine_toon_glint(surf_n, l, v, shadow);
        let texel_row = _engine_toon_texel_row(base_uv);
        color = _engine_toon_color(input.clip.xy, intensity, glint, input.instance_metadata.x, texel_row, base);
    }
    // @end shade_toon_branch
    // @section shade_pbr_block
    if lit_pbr {
        var roughness = clamp(splat_roughness * mr.g, 0.045, 1.0);
        let spec_aa = _engine_camera.env_fx.y;
        if spec_aa > 0.0 {
            let r2 = roughness * roughness;
            let widened_r2 = clamp(r2 + normal_variance * spec_aa * 0.5, r2, 1.0);
            roughness = sqrt(widened_r2);
        }
        let metallic = clamp(input.material.y * mr.b, 0.0, 1.0);
        // @section pbr_advanced_params
        let translucency_code = u32(round(abs(_engine_surface.transforms[0].rotation_set.z))) >> 1u;
        let translucency = clamp(f32(translucency_code) * (1.0 / 65535.0), 0.0, 1.0);
        let transmission_code = u32(round(abs(_engine_surface.transforms[1].rotation_set.z))) >> 1u;
        let transmission = clamp(f32(transmission_code) * (1.0 / 65535.0), 0.0, 1.0);
        let ior_code = u32(round(abs(_engine_surface.transforms[2].rotation_set.z))) >> 1u;
        let ior = select(1.0 + f32(ior_code - 1u) * (1.5 / 65535.0), 1.5, ior_code == 0u);
        var f0_dielectric = 0.04;
        if ior_code != 0u {
            let ior_ratio = (ior - 1.0) / (ior + 1.0);
            f0_dielectric = ior_ratio * ior_ratio;
        }
        let diffuse_scale = 1.0 - transmission;
        let custom_dielectric = ior_code != 0u || transmission > 0.0;
        // @end pbr_advanced_params
        var sky: vec3<f32>;
        if _engine_image_lighting.lightmap.x > 0.5 {
            sky = baked;
        } else if _engine_image_lighting.sh[0].w > 0.5 {
            sky = _engine_environment_diffuse(surf_n);
        } else {
            let legacy_sky = _engine_camera.ambient_exposure.rgb * (0.55 + 0.45 * max(surf_n.y, 0.0));
            let hemi_weight = _engine_camera.env_fx.x;
            if hemi_weight > 0.0 {
                sky = mix(legacy_sky, _engine_hemisphere_ambient(surf_n), hemi_weight);
            } else {
                sky = legacy_sky;
            }
        }
        var pbr_occlusion = occlusion;
        let contact_strength = _engine_camera.env_fx.z;
        if contact_strength > 0.0 {
            let height_dist = abs(input.world.y - _engine_camera.light_color.w);
            let proximity = 1.0 - smoothstep(0.0, 0.9, height_dist);
            let facing_ground = 1.0 - max(surf_n.y, 0.0);
            let contact_factor = 1.0 - proximity * facing_ground * 0.72;
            pbr_occlusion *= mix(1.0, contact_factor, contact_strength);
        }
        color = sky * base * (1.0 - metallic * 0.65) * pbr_occlusion;
        // @section pbr_advanced_transmission_diffuse
        if transmission > 0.0 {
            color *= diffuse_scale;
        }
        // @end pbr_advanced_transmission_diffuse
        if _engine_image_lighting.sh[0].w > 0.5 {
            let reflected = _engine_environment_specular(reflect(-v, surf_n), roughness);
            let f0 = mix(vec3<f32>(f0_dielectric), base, metallic);
            let ndotv_ibl = clamp(dot(surf_n, v), 0.001, 1.0);
            let brdf = textureSampleLevel(
                _engine_brdf_lut_texture,
                _engine_brdf_lut_sampler,
                vec2<f32>(ndotv_ibl, roughness),
                0.0,
            ).rg;
            color += reflected * (f0 * brdf.x + vec3<f32>(brdf.y)) * pbr_occlusion;
        }
        if _engine_camera.lights_info.y > 0.0 {
            let reflected = _engine_analytic_ibl_specular(reflect(-v, surf_n), roughness);
            let f0 = mix(vec3<f32>(f0_dielectric), base, metallic);
            let omt = 1.0 - max(dot(surf_n, v), 0.0);
            let omt2 = omt * omt;
            let fresnel = f0 + (vec3<f32>(1.0) - f0) * (omt2 * omt2 * omt);
            let spec_att = (1.0 - roughness * 0.65) * _engine_camera.lights_info.y;
            color += reflected * fresnel * (spec_att * pbr_occlusion);
        }
        if surf_nl > 0.0 {
            // @section pbr_directional_brdf
            if custom_dielectric {
                color += _engine_brdf_ior(surf_n, v, l, base, roughness, metallic, f0_dielectric, diffuse_scale) * _engine_camera.light_color.rgb * shadow;
            } else {
                color += _engine_brdf(surf_n, v, l, base, roughness, metallic) * _engine_camera.light_color.rgb * shadow;
            }
            // @end pbr_directional_brdf
        }
        if is_foliage_wind {
            let wrap_nl = clamp((dot(surf_n, l) + 0.45) / 1.45, 0.0, 1.0);
            let back_l = max(dot(v, -l), 0.0);
            let sss_leaf = (0.22 + 0.45 * back_l * back_l) * mix(0.45, 1.0, shadow);
            let leaf_warm = base * vec3<f32>(1.18, 1.24, 0.72);
            let canopy_bounce = (0.16 + 0.14 * (0.5 + 0.5 * surf_n.y)) * sky;
            color += leaf_warm * _engine_camera.light_color.rgb
                * (0.16 * wrap_nl * mix(0.4, 1.0, shadow) + 0.18 * sss_leaf) * pbr_occlusion
                + base * canopy_bounce * pbr_occlusion;
        } else if !is_splatmap && input.material.z >= -0.5 {
            let edge_glow = _engine_camera.env_fx.w;
            if edge_glow > 0.0 {
                let rim_om = 1.0 - max(dot(surf_n, v), 0.0);
                let rim_fresnel = rim_om * rim_om * rim_om * sqrt(max(rim_om, 0.0));
                let rim_light = max(sky, _engine_camera.ambient_exposure.rgb) * 0.85
                    + _engine_camera.light_color.rgb * (0.18 * (0.35 + 0.65 * shadow));
                let rim_tint = mix(base, vec3<f32>(1.0), 0.45);
                color += rim_tint * rim_light * (rim_fresnel * 0.14 * edge_glow * pbr_occlusion);
            }
        }
        // @section pbr_advanced_directional
        if translucency > 0.0 {
            let sss = _engine_subsurface_sss(surf_n, v, l, translucency);
            let sss_shadow = mix(0.35, 1.0, shadow);
            color += base * _engine_camera.light_color.rgb * (sss * (1.0 - metallic) * sss_shadow * 0.5);
        }
        let clearcoat = clamp(_engine_surface.transforms[0].rotation_set.w, 0.0, 1.0);
        var cc_roughness = clamp(_engine_surface.transforms[1].rotation_set.w, 0.045, 1.0);
        if spec_aa > 0.0 {
            let cc_r2 = cc_roughness * cc_roughness;
            cc_roughness = sqrt(clamp(cc_r2 + normal_variance * spec_aa * 0.5, cc_r2, 1.0));
        }
        let sheen = clamp(_engine_surface.transforms[2].rotation_set.w, 0.0, 1.0);
        let sheen_roughness = clamp(_engine_surface.transforms[3].rotation_set.w, 0.07, 1.0);
        var cc_local = vec3<f32>(0.0);
        var sheen_local = vec3<f32>(0.0);
        // @end pbr_advanced_directional
        let light_count = u32(_engine_camera.lights_info.x);
        for (var index = 0u; index < 16u; index += 1u) {
            if index >= light_count { break; }
            let light = _engine_camera.lights[index];
            let range_sq = light.position_range.w * light.position_range.w;
            let inv_range_sq = 1.0 / range_sq;
            let samples = select(1u,4u,light.inner_kind.y>1.5);
            for (var sample=0u; sample<samples; sample+=1u) {
                var emitter=light;
                if samples==4u {
                    emitter.position_range=vec4<f32>(light.position_range.xyz
                        + light.area_x.xyz*select(-1.,1.,(sample&1u)!=0u)
                        + light.area_y.xyz*select(-1.,1.,(sample&2u)!=0u),light.position_range.w);
                    if light.inner_kind.z>0.5 { emitter.inner_kind.z+=f32(sample); }
                }
                let delta=emitter.position_range.xyz-input.world;
                let distance_squared=dot(delta,delta);
                if distance_squared >= range_sq { continue; }
                let direction=delta*inverseSqrt(max(distance_squared,1e-10));
                let ndotl=dot(surf_n,direction);
                if ndotl <= 0.0 && translucency <= 0.0 { continue; }
                let relative=distance_squared*inv_range_sq;
                let range_falloff=1.0-relative*relative;
                var attenuation=range_falloff*range_falloff/max(distance_squared,0.01);
                if light.inner_kind.y>1.5 {
                    let facing_area=dot(-direction,light.direction_outer.xyz);
                    if facing_area <= 0.0 { continue; }
                    attenuation*=facing_area*0.25;
                } else if light.inner_kind.y>0.5 {
                    let cosine=dot(-direction,light.direction_outer.xyz);
                    if cosine < light.direction_outer.w { continue; }
                    let width=light.inner_kind.x-light.direction_outer.w;
                    let cone=select(1.0,clamp((cosine-light.direction_outer.w)/max(width,0.00001),0.,1.),width>0.00001);
                    attenuation*=cone*cone;
                }
                let local_shadow=select(_engine_local_shadow_visibility(emitter,input.world,max(ndotl,0.0),input.clip.xy),1.,input.no_shadows > 0.5);
                if ndotl > 0.0 {
                    let local_rad=light.color_intensity.rgb*(light.color_intensity.w*attenuation*local_shadow);
                    // @section pbr_local_brdf
                    if custom_dielectric {
                        color+=_engine_brdf_ior(surf_n,v,direction,base,roughness,metallic,f0_dielectric,diffuse_scale)*local_rad;
                    } else {
                        color+=_engine_brdf(surf_n,v,direction,base,roughness,metallic)*local_rad;
                    }
                    if clearcoat > 0.0 {
                        cc_local+=local_rad*(_engine_clearcoat_spec(surf_n,v,direction,cc_roughness)*clearcoat);
                    }
                    if sheen > 0.0 {
                        sheen_local+=local_rad*_engine_sheen_lobe(surf_n,v,direction,sheen_roughness);
                    }
                    // @end pbr_local_brdf
                }
                // @section pbr_advanced_local_sss
                if translucency > 0.0 {
                    let sss = _engine_subsurface_sss(surf_n, v, direction, translucency);
                    let sss_shadow = mix(0.35, 1.0, local_shadow);
                    let sss_rad = light.color_intensity.rgb * (light.color_intensity.w * attenuation * sss_shadow);
                    color += base * sss_rad * (sss * (1.0 - metallic) * 0.5);
                }
                // @end pbr_advanced_local_sss
            }
        }
        // @section pbr_advanced_post
        if transmission > 0.0 {
            let eta = 1.0 / ior;
            var refr = refract(-v, surf_n, eta);
            if dot(refr, refr) < 0.0001 {
                refr = reflect(-v, surf_n);
            } else {
                refr = normalize(refr);
            }
            var env_transmitted: vec3<f32>;
            if _engine_image_lighting.sh[0].w > 0.5 {
                env_transmitted = _engine_environment_specular(refr, roughness);
            } else {
                env_transmitted = _engine_analytic_ibl_specular(refr, roughness);
            }
            let f0_t = mix(vec3<f32>(f0_dielectric), base, metallic);
            let omt_t = 1.0 - max(dot(surf_n, v), 0.0);
            let omt_t2 = omt_t * omt_t;
            let fresnel_t = f0_t + (vec3<f32>(1.0) - f0_t) * (omt_t2 * omt_t2 * omt_t);
            color += env_transmitted * base * ((vec3<f32>(1.0) - fresnel_t) * (transmission * (1.0 - metallic) * pbr_occlusion));
            if _engine_image_lighting.sh[0].w <= 0.5 && _engine_camera.lights_info.y <= 0.0 {
                let sky_refl = _engine_analytic_ibl_specular(reflect(-v, surf_n), roughness);
                color += sky_refl * fresnel_t * (transmission * pbr_occlusion);
            }
            if _engine_surface.alpha.x == 2.0 {
                let fresnel_max = max(max(fresnel_t.r, fresnel_t.g), fresnel_t.b);
                out_alpha = clamp(alpha * mix(1.0 - transmission * 0.75, 1.0, fresnel_max), 0.05, 1.0);
            }
        }
        if sheen > 0.0 {
            let sheen_tint = mix(vec3<f32>(1.0), base, 0.35) * sheen;
            let nv_rim = 1.0 - max(dot(surf_n, v), 0.0);
            let rim = nv_rim * nv_rim * nv_rim;
            color += sheen_tint * sky * (rim * (0.45 + 0.35 * (1.0 - sheen_roughness)) * pbr_occlusion);
            color += sheen_tint * sheen_local;
            if surf_nl > 0.0 {
                color += sheen_tint * _engine_camera.light_color.rgb * (_engine_sheen_lobe(surf_n, v, l, sheen_roughness) * shadow);
            }
        }
        if clearcoat > 0.0 {
            let fc = _engine_clearcoat_fresnel(max(dot(surf_n, v), 0.0)) * clearcoat;
            color = color * (1.0 - fc) + cc_local;
            if surf_nl > 0.0 {
                color += _engine_camera.light_color.rgb * (_engine_clearcoat_spec(surf_n, v, l, cc_roughness) * clearcoat * shadow);
            }
            if _engine_image_lighting.sh[0].w > 0.5 {
                color += _engine_environment_specular(reflect(-v, surf_n), cc_roughness) * (fc * pbr_occlusion);
            }
            if _engine_camera.lights_info.y > 0.0 {
                let cc_spec_att = (1.0 - cc_roughness * 0.65) * _engine_camera.lights_info.y;
                color += _engine_analytic_ibl_specular(reflect(-v, surf_n), cc_roughness) * (fc * cc_spec_att * pbr_occlusion);
            }
        }
        let rim = max(_engine_surface.transforms[4].rotation_set.w, 0.0);
        if rim > 0.0 {
            let om = 1.0 - max(dot(surf_n, v), 0.0);
            let fresnel = om * om * om;
            let light_wrap = (0.35 + 0.65 * surf_nl) * (0.35 + 0.65 * shadow);
            let rim_tint = mix(base, vec3<f32>(1.0), 0.5) * max(_engine_camera.light_color.rgb, vec3<f32>(0.25));
            color += rim_tint * (0.25 * rim * fresnel * light_wrap);
        }
        // @end pbr_advanced_post
    }
    // @end shade_pbr_block
    color += effect.emission * emissive;
    let fog_density = _engine_camera.fog_color_density.w;
    if fog_density > 0.0 {
        let height_falloff = _engine_camera.light_direction.w;
        let height_factor = select(
            1.0,
            exp(-max(input.world.y - _engine_camera.light_color.w, 0.0) * height_falloff),
            height_falloff > 0.0,
        );
        let eff_density = fog_density * height_factor;
        let fog_start = _engine_camera.sky_horizon.w;
        var fog_dist_sq = eye_dist_sq;
        if fog_start > 0.0 {
            let d = max(sqrt(eye_dist_sq) - fog_start, 0.0);
            fog_dist_sq = d * d;
        }
        let fog = 1.0 - exp(-eff_density * eff_density * fog_dist_sq);
        var fog_rgb = _engine_camera.fog_color_density.rgb;
        let sun_scatter = _engine_camera.sky_ground.w;
        if sun_scatter > 0.0 {
            let sun_align = max(dot(-v, l), 0.0);
            let s2 = sun_align * sun_align;
            let s4 = s2 * s2;
            let scatter = (s4 * s4) * sun_scatter;
            let sun_rgb = max(_engine_camera.light_color.rgb, vec3<f32>(0.0));
            let sun_peak = max(max(sun_rgb.r, sun_rgb.g), sun_rgb.b);
            let sun_tint = select(
                vec3<f32>(1.0, 0.92, 0.78),
                sun_rgb / max(sun_peak, 1e-5),
                sun_peak > 1e-5,
            );
            fog_rgb += sun_tint * scatter;
        }
        color = mix(color, fog_rgb, clamp(fog, 0.0, 1.0));
    }
    // Accumulate radiance before blending. Exposure and tone mapping belong to
    // the final view pass; LDR fallback explicitly clamps at its target format.
    return vec4<f32>(_engine_radiance(color), select(1.0, out_alpha, _engine_surface.alpha.x == 2.0));
}

// @section standard_fragment_entries
fn _engine_shade_mesh(input: _engine_VertexOutput, front: bool) -> vec4<f32> {
    if _engine_lod_discard(input.clip.xy,input.lod_fade) {discard;}
    let effect = _engine_material(MaterialInput(input.color,_engine_surface.emissive_normal.rgb,input.normal,input.uv,input.world,_engine_camera.lights_info.z));
    var shaded_input = input;
    shaded_input.normal = effect.normal;
    shaded_input.uv = effect.uv;
    let lit_pbr = _engine_surface.occlusion.y < 0.5;
    let lit_toon = _engine_surface.occlusion.y > 1.5;
    let skip_mask = u32(round(abs(_engine_surface.transforms[3].rotation_set.z))) >> 1u;
    // All sampled/derivative expressions precede alpha/backface discard for WebGL derivatives.
    // Branches here depend solely on uniform flags, preserving uniform control flow.
    let base_uv = _engine_mapped_uv(0u, effect.uv, input.uv1);
    var texel = vec4<f32>(1.0);
    if (skip_mask & 1u) == 0u {
        texel = textureSample(_engine_base_color_texture, _engine_base_color_sampler, base_uv);
    }
    var normal_uv = vec2<f32>(0.0);
    var normal_texel = vec3<f32>(0.5, 0.5, 1.0);
    if _engine_surface.alpha.z > 0.5 {
        normal_uv = _engine_mapped_uv(1u, effect.uv, input.uv1);
        normal_texel = textureSample(_engine_normal_texture, _engine_normal_sampler, normal_uv).rgb;
    }
    var mr = vec4<f32>(1.0);
    if lit_pbr && (skip_mask & 4u) == 0u {
        mr = textureSample(_engine_mr_texture, _engine_mr_sampler, _engine_mapped_uv(2u, effect.uv, input.uv1));
    }
    var emissive = vec3<f32>(1.0);
    if (skip_mask & 8u) == 0u {
        emissive = textureSample(_engine_emissive_texture, _engine_emissive_sampler, _engine_mapped_uv(3u, effect.uv, input.uv1)).rgb;
    }
    let flags = u32(round(input.material.w));
    let facing = select(front, !front, (flags & 2u) != 0u);
    let double_sided = (flags & 1u) != 0u;
    let n = _engine_mapped_normal(shaded_input, normal_uv, normal_texel, facing);
    var normal_variance = 0.0;
    if lit_pbr && _engine_camera.env_fx.y > 0.0 {
        let dndx = dpdx(n);
        let dndy = dpdy(n);
        normal_variance = min(dot(dndx, dndx) + dot(dndy, dndy), 1.0);
    }
    var occlusion = 1.0;
    if lit_pbr && _engine_surface.occlusion.x > 0.0 && (skip_mask & 16u) == 0u {
        occlusion = mix(1.0, textureSample(_engine_occlusion_texture, _engine_occlusion_sampler, _engine_mapped_uv(4u, effect.uv, input.uv1)).r, _engine_surface.occlusion.x);
    }
    let l = normalize(_engine_camera.light_direction.xyz);
    let nl = max(dot(n, l), 0.0);
    var shadow = 1.0;
    // @section standard_shadow_eval_main
    let translucency_code = u32(round(abs(_engine_surface.transforms[0].rotation_set.z))) >> 1u;
    let needs_shadow = nl > 0.0
        || translucency_code != 0u
        || (flags & 24u) != 0u
        || _engine_surface.transforms[4].rotation_set.w > 0.0;
    if _engine_camera.settings.z >= 0.5 && (lit_pbr || lit_toon) && needs_shadow && input.no_shadows <= 0.5 {
        shadow = _engine_shadow_visibility(input.shadow_position, input.world, nl, input.clip.xy);
    }
    // @end standard_shadow_eval_main
    var baked = vec3<f32>(0.0);
    // @section standard_lightmap_eval_main
    if lit_pbr && _engine_image_lighting.lightmap.x > 0.5 {
        baked = textureSample(_engine_lightmap_texture,_engine_lightmap_sampler,_engine_lightmap_uv(input.uv,input.uv1)).rgb * _engine_image_lighting.lightmap.y;
    }
    // @end standard_lightmap_eval_main
    let is_splatmap = (flags & 16u) != 0u;
    let alpha = select(effect.base_color.a * texel.a, effect.base_color.a, is_splatmap);
    if (!double_sided && !facing) || (_engine_surface.alpha.x == 1.0 && alpha < _engine_surface.alpha.y) { discard; }
    return _engine_shade_surface(
        input, effect, texel, base_uv, n, normal_variance, occlusion, shadow, baked, alpha,
        l, nl, lit_pbr, lit_toon, mr, emissive,
    );
}

// Discard-free opaque entry point paired with hardware backface culling (`cull_mode: Back`)
// for single-sided, non-cutout, positive-determinant, non-LOD-fading opaque meshes so GPUs
// can apply hardware backface culling and early-Z rejection.
@fragment fn _engine_fragment_opaque(input: _engine_VertexOutput) -> @location(0) vec4<f32> {
    let effect = _engine_material(MaterialInput(input.color,_engine_surface.emissive_normal.rgb,input.normal,input.uv,input.world,_engine_camera.lights_info.z));
    var shaded_input = input;
    shaded_input.normal = effect.normal;
    shaded_input.uv = effect.uv;
    let lit_pbr = _engine_surface.occlusion.y < 0.5;
    let lit_toon = _engine_surface.occlusion.y > 1.5;
    let skip_mask = u32(round(abs(_engine_surface.transforms[3].rotation_set.z))) >> 1u;
    let base_uv = _engine_mapped_uv(0u, effect.uv, input.uv1);
    var texel = vec4<f32>(1.0);
    if (skip_mask & 1u) == 0u {
        texel = textureSample(_engine_base_color_texture, _engine_base_color_sampler, base_uv);
    }
    var normal_uv = vec2<f32>(0.0);
    var normal_texel = vec3<f32>(0.5, 0.5, 1.0);
    if _engine_surface.alpha.z > 0.5 {
        normal_uv = _engine_mapped_uv(1u, effect.uv, input.uv1);
        normal_texel = textureSample(_engine_normal_texture, _engine_normal_sampler, normal_uv).rgb;
    }
    var mr = vec4<f32>(1.0);
    if lit_pbr && (skip_mask & 4u) == 0u {
        mr = textureSample(_engine_mr_texture, _engine_mr_sampler, _engine_mapped_uv(2u, effect.uv, input.uv1));
    }
    var emissive = vec3<f32>(1.0);
    if (skip_mask & 8u) == 0u {
        emissive = textureSample(_engine_emissive_texture, _engine_emissive_sampler, _engine_mapped_uv(3u, effect.uv, input.uv1)).rgb;
    }
    let n = _engine_mapped_normal(shaded_input, normal_uv, normal_texel, true);
    var normal_variance = 0.0;
    if lit_pbr && _engine_camera.env_fx.y > 0.0 {
        let dndx = dpdx(n);
        let dndy = dpdy(n);
        normal_variance = min(dot(dndx, dndx) + dot(dndy, dndy), 1.0);
    }
    var occlusion = 1.0;
    if lit_pbr && _engine_surface.occlusion.x > 0.0 && (skip_mask & 16u) == 0u {
        occlusion = mix(1.0, textureSample(_engine_occlusion_texture, _engine_occlusion_sampler, _engine_mapped_uv(4u, effect.uv, input.uv1)).r, _engine_surface.occlusion.x);
    }
    let l = normalize(_engine_camera.light_direction.xyz);
    let nl = max(dot(n, l), 0.0);
    var shadow = 1.0;
    // @section standard_shadow_eval_opaque
    let flags = u32(round(input.material.w));
    let translucency_code = u32(round(abs(_engine_surface.transforms[0].rotation_set.z))) >> 1u;
    let needs_shadow = nl > 0.0
        || translucency_code != 0u
        || (flags & 24u) != 0u
        || _engine_surface.transforms[4].rotation_set.w > 0.0;
    if _engine_camera.settings.z >= 0.5 && (lit_pbr || lit_toon) && needs_shadow && input.no_shadows <= 0.5 {
        shadow = _engine_shadow_visibility(input.shadow_position, input.world, nl, input.clip.xy);
    }
    // @end standard_shadow_eval_opaque
    var baked = vec3<f32>(0.0);
    // @section standard_lightmap_eval_opaque
    if lit_pbr && _engine_image_lighting.lightmap.x > 0.5 {
        baked = textureSample(_engine_lightmap_texture,_engine_lightmap_sampler,_engine_lightmap_uv(input.uv,input.uv1)).rgb * _engine_image_lighting.lightmap.y;
    }
    // @end standard_lightmap_eval_opaque
    return _engine_shade_surface(
        input, effect, texel, base_uv, n, normal_variance, occlusion, shadow, baked, 1.0,
        l, nl, lit_pbr, lit_toon, mr, emissive,
    );
}
@fragment fn _engine_fragment_main(input: _engine_VertexOutput, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> { return _engine_shade_mesh(input,front); }
// @end standard_fragment_entries
// @section line_and_oit_entry_points
struct _engine_LineInput { @location(0) position: vec3<f32>, @location(1) color: vec3<f32> };
struct _engine_LineOutput { @builtin(position) clip: vec4<f32>, @location(0) color: vec3<f32> };
@vertex fn _engine_vertex_line(input: _engine_LineInput) -> _engine_LineOutput {
    var out:_engine_LineOutput; out.clip=_engine_camera.view_projection*vec4<f32>(input.position,1.0); out.color=input.color; return out;
}
@fragment fn _engine_fragment_line(input:_engine_LineOutput) -> @location(0) vec4<f32> {
    // Editor line colors are display sRGB colors, independent of the swapchain transfer function.
    var color=input.color;
    if _engine_camera.settings.y < 0.5 {
        color=select(color/12.92,pow((color+vec3<f32>(0.055))/1.055,vec3<f32>(2.4)),color>vec3<f32>(0.04045));
    }
    return vec4<f32>(color,1.0);
}

@fragment fn _engine_fragment_oit(input: _engine_VertexOutput, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> { return _engine_oit(_engine_shade_mesh(input,front),input.clip.z).accumulation; }
@fragment fn _engine_fragment_reveal(input: _engine_VertexOutput, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> { return _engine_oit(_engine_shade_mesh(input,front),input.clip.z).revealage; }
// @end line_and_oit_entry_points
