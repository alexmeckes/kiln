// Procedural GPU-Instanced Wind-Animated Grass & Foliage Scatter Shader.
// 100% WebGPU + WebGL2 GLSL ES 300 compatible; zero external 3D mesh assets required!
//
// Features:
// - Per-blade deterministic integer hash placement (jittered grid) + height/yaw/lean/tint variation.
// - Multi-frequency traveling wind-gust wave sway anchored at roots (quadratic tip bend).
// - Smooth distance-based LOD thinning (gradual height/width shrink -> zero popping).
// - Root-to-tip ambient occlusion + two-sided wrapped sun diffuse + backlit sun translucency.
// - Directional shadow map reception (`textureSampleCompareLevel`).

struct GrassUniforms {
    view_proj: mat4x4<f32>,
    light_view_proj: mat4x4<f32>,
    // (eye.x, eye.y, eye.z, time_seconds)
    eye_time: vec4<f32>,
    // (bounds_min.xyz, grid_cols)
    bounds_min_cols: vec4<f32>,
    // (bounds_max.xyz, grid_rows)
    bounds_max_rows: vec4<f32>,
    // (blade_height, blade_width, height_variation, seed_f32)
    blade_params: vec4<f32>,
    // (base_color.rgb, translucency)
    base_translucency: vec4<f32>,
    // (tip_color.rgb, receive_shadows)
    tip_shadows: vec4<f32>,
    // (wind_dir.x, wind_dir.y, wind_strength, wind_speed)
    wind_params: vec4<f32>,
    // (fade_start, fade_end, shadow_u_scale, shadow_enabled)
    lod_shadow: vec4<f32>,
    // (sun_dir.xyz, ambient_boost)
    sun_dir_amb: vec4<f32>,
    // (sun_color.rgb, 1.0)
    sun_color: vec4<f32>,
    // (ambient_color.rgb, 1.0)
    ambient_color: vec4<f32>,
};

@group(0) @binding(0) var<uniform> grass: GrassUniforms;
@group(0) @binding(1) var shadow_map: texture_depth_2d;
@group(0) @binding(2) var shadow_sampler: sampler_comparison;

struct GrassVertexIn {
    // local_pos.x in [-0.5, 0.5] (blade width), local_pos.y in [0.0, 1.0] (height t), local_pos.z = curve
    @location(0) local_pos: vec3<f32>,
};

struct GrassVertexOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) blade_t: f32,
    @location(3) tint_var: f32,
};

fn wang_hash(seed: u32) -> u32 {
    var x = (seed ^ 61u) ^ (seed >> 16u);
    x = x * 9u;
    x = x ^ (x >> 4u);
    x = x * 668265261u;
    x = x ^ (x >> 15u);
    return x;
}

fn hash_unit(seed: u32) -> f32 {
    return f32(wang_hash(seed) & 16777215u) / 16777215.0;
}

@vertex
fn vs_grass(
    input: GrassVertexIn,
    @builtin(instance_index) inst_id: u32,
) -> GrassVertexOut {
    let cols = max(u32(grass.bounds_min_cols.w + 0.5), 1u);
    let rows = max(u32(grass.bounds_max_rows.w + 0.5), 1u);
    let col = inst_id % cols;
    let row = inst_id / cols;

    let base_seed = u32(grass.blade_params.w) ^ (inst_id * 747796405u + 2891336453u);
    let h_x = hash_unit(base_seed + 11u);
    let h_z = hash_unit(base_seed + 23u);
    let h_yaw = hash_unit(base_seed + 37u);
    let h_height = hash_unit(base_seed + 53u);
    let h_lean = hash_unit(base_seed + 71u);
    let h_tint = hash_unit(base_seed + 89u);
    let h_lod = hash_unit(base_seed + 107u);

    let u = (f32(col) + 0.1 + 0.8 * h_x) / f32(cols);
    let v = (f32(min(row, rows - 1u)) + 0.1 + 0.8 * h_z) / f32(rows);
    let root_x = mix(grass.bounds_min_cols.x, grass.bounds_max_rows.x, u);
    let root_z = mix(grass.bounds_min_cols.z, grass.bounds_max_rows.z, v);
    let root_y = mix(grass.bounds_min_cols.y, grass.bounds_max_rows.y, 0.5 * (u + v));
    let root_pos = vec3<f32>(root_x, root_y, root_z);

    // Smooth distance-based LOD thinning without popping.
    let dist = length(root_pos - grass.eye_time.xyz);
    let fade_start = grass.lod_shadow.x;
    let fade_end = max(grass.lod_shadow.y, fade_start + 0.1);
    let keep = 1.0 - smoothstep(fade_start, fade_end, dist);
    let lod_scale = smoothstep(h_lod * 0.85, min(h_lod * 0.85 + 0.2, 1.0), keep);

    let yaw = h_yaw * 6.2831853;
    let cy = cos(yaw);
    let sy = sin(yaw);
    let right = vec3<f32>(cy, 0.0, sy);
    let forward = vec3<f32>(-sy, 0.0, cy);

    let h_var = grass.blade_params.z;
    let height = grass.blade_params.x * (1.0 + (h_height - 0.5) * 2.0 * h_var) * lod_scale;
    let width = grass.blade_params.y * (0.8 + 0.4 * h_lean) * lod_scale;

    let t = clamp(input.local_pos.y, 0.0, 1.0);
    let t2 = t * t;
    // Taper width smoothly to a pointed tip.
    let taper = 1.0 - t * 0.92;
    let side_offset = input.local_pos.x * width * taper;

    // Natural gravity droop along blade forward axis.
    let droop = (0.14 + 0.24 * h_lean) * height * t2;

    // Multi-frequency traveling wind gust field.
    let time = grass.eye_time.w;
    let wdir = normalize(grass.wind_params.xy);
    let wperp = vec2<f32>(-wdir.y, wdir.x);
    let wstrength = grass.wind_params.z;
    let wspeed = grass.wind_params.w;

    let gust_phase = dot(root_pos.xz, wdir) * 0.45 - time * wspeed;
    let flutter_phase = dot(root_pos.xz, wperp) * 1.15 - time * (wspeed * 1.85) + h_yaw * 6.2831853;
    let gust = sin(gust_phase) * 0.65 + sin(gust_phase * 2.1 + 1.3) * 0.25 + 0.35;
    let flutter = sin(flutter_phase) * 0.22;
    let bend = (gust * wdir + flutter * wperp) * (wstrength * height * t2);

    // Preserve approximate blade arc length when bent by wind.
    let bend_len2 = dot(bend, bend);
    let vertical_y = max(height * t - bend_len2 * 0.28, 0.0);

    let world_pos = root_pos
        + right * side_offset
        + forward * droop
        + vec3<f32>(bend.x, vertical_y, bend.y);

    // Analytical bent blade normal tilted upward toward sky for rich meadow shading.
    let bend_dir = vec3<f32>(bend.x, 0.0, bend.y) + forward * droop;
    let normal = normalize(vec3<f32>(0.0, 1.0, 0.0) * 0.65 + forward * 0.35 + bend_dir * 0.35 + right * (input.local_pos.x * 0.5));

    var out: GrassVertexOut;
    out.clip_pos = grass.view_proj * vec4<f32>(world_pos, 1.0);
    out.world_pos = world_pos;
    out.world_normal = normal;
    out.blade_t = t;
    out.tint_var = h_tint;
    return out;
}

fn sample_grass_shadow(world_pos: vec3<f32>) -> f32 {
    let clip = grass.light_view_proj * vec4<f32>(world_pos, 1.0);
    let inv_w = 1.0 / select(clip.w, 1.0, abs(clip.w) < 1e-6);
    let p = clip.xyz * inv_w;
    let raw_uv = p.xy * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5, 0.5);
    let outside = any(raw_uv < vec2<f32>(0.0, 0.0))
        || any(raw_uv > vec2<f32>(1.0, 1.0))
        || p.z <= 0.0
        || p.z >= 1.0
        || clip.w <= 0.0;
    let u_scale = grass.lod_shadow.z;
    let uv = vec2<f32>(clamp(raw_uv.x, 0.0, 1.0) * u_scale, clamp(raw_uv.y, 0.0, 1.0));
    let cmp_depth = clamp(p.z - 0.0018, 0.0, 1.0);
    let vis = textureSampleCompareLevel(shadow_map, shadow_sampler, uv, cmp_depth);
    let enabled = grass.tip_shadows.w > 0.5 && grass.lod_shadow.w > 0.5;
    return select(vis, 1.0, outside || !enabled);
}

@fragment
fn fs_grass(input: GrassVertexOut) -> @location(0) vec4<f32> {
    let t = clamp(input.blade_t, 0.0, 1.0);
    let N = normalize(input.world_normal);
    let sun_dir = normalize(grass.sun_dir_amb.xyz);
    let V = normalize(grass.eye_time.xyz - input.world_pos);

    // Per-blade root-to-tip color gradient with warm/cool natural variation.
    let tint_shift = mix(vec3<f32>(0.86, 0.94, 0.84), vec3<f32>(1.14, 1.05, 0.88), input.tint_var);
    let albedo = mix(grass.base_translucency.rgb, grass.tip_shadows.rgb, pow(t, 1.25)) * tint_shift;

    // Ground contact ambient occlusion at blade roots.
    let ao = 0.35 + 0.65 * smoothstep(0.0, 0.75, t);

    // Two-sided wrapped diffuse lighting from directional sun.
    let ndotl = clamp((dot(N, sun_dir) + 0.45) / 1.45, 0.0, 1.0);
    let shadow = sample_grass_shadow(input.world_pos);
    let direct = albedo * grass.sun_color.rgb * (ndotl * shadow);

    // Directional sun translucency / subsurface tip scattering when backlit.
    let backlit = pow(max(dot(V, -sun_dir), 0.0), 3.0) * t;
    let sss = grass.tip_shadows.rgb * grass.sun_color.rgb * (backlit * grass.base_translucency.w * shadow);

    // Hemisphere ambient with tip sky bounce.
    let ambient = albedo * grass.ambient_color.rgb * (ao * (0.75 + 0.45 * t));

    let color = direct + sss + ambient;
    return vec4<f32>(clamp(color, vec3<f32>(0.0), vec3<f32>(65504.0)), 1.0);
}
