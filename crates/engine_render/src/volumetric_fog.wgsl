// Volumetric Fog & Directional God-Rays + WebGL2 Analytical Height-Fog Fallback.
//
// Entry points (all WebGPU + WebGL2 GLSL ES 300 safe):
// - `vs_volumetric`: fullscreen triangle vertex shader.
// - `fs_volumetric_raymarch`: half-res raymarched volumetric scattering using scene
//   packed depth + directional shadow map + Henyey-Greenstein phase + exponential
//   height-density falloff + Interleaved Gradient Noise (IGN) jitter + temporal blend.
// - `fs_volumetric_bilateral`: edge-preserving depth-aware bilateral smoothing pass.
// - `fs_volumetric_composite`: bilinear upsample & transmittance/in-scatter composite.
// - `fs_analytical_height_fog`: WebGL2 analytical exponential height-fog + sun scatter.

struct VolumetricFogUniforms {
    inv_view_proj: mat4x4<f32>,
    light_view_proj: mat4x4<f32>,
    prev_view_proj: mat4x4<f32>,
    // (eye.x, eye.y, eye.z, frame_jitter_phase)
    eye_phase: vec4<f32>,
    // (sun_dir.x, sun_dir.y, sun_dir.z, hg_anisotropy_g)
    sun_dir_g: vec4<f32>,
    // (sun_color_tinted.rgb, scattering_strength)
    sun_color_scatter: vec4<f32>,
    // (fog_color.rgb, base_density)
    fog_color_density: vec4<f32>,
    // (base_height, height_falloff, max_distance, step_count)
    height_dist: vec4<f32>,
    // (temporal_blend, shadow_enabled, shadow_u_scale, has_history)
    params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> fog: VolumetricFogUniforms;
@group(0) @binding(1) var soft_depth: texture_2d<f32>;
@group(0) @binding(2) var shadow_map: texture_depth_2d;
@group(0) @binding(3) var shadow_sampler: sampler_comparison;
@group(0) @binding(4) var aux_tex: texture_2d<f32>;
@group(0) @binding(5) var linear_sampler: sampler;

struct FullscreenOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_volumetric(@builtin(vertex_index) index: u32) -> FullscreenOut {
    let positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let pos = positions[index];
    var out: FullscreenOut;
    out.clip = vec4<f32>(pos, 0.0, 1.0);
    out.uv = vec2<f32>(pos.x * 0.5 + 0.5, 0.5 - pos.y * 0.5);
    return out;
}

fn unpack_depth_24(encoded: vec4<f32>) -> f32 {
    let r = floor(clamp(encoded.r, 0.0, 1.0) * 255.0 + 0.5);
    let g = floor(clamp(encoded.g, 0.0, 1.0) * 255.0 + 0.5);
    let b = floor(clamp(encoded.b, 0.0, 1.0) * 255.0 + 0.5);
    return (r * 65536.0 + g * 256.0 + b) / 16777215.0;
}

fn sample_scene_depth(uv: vec2<f32>) -> f32 {
    let dims = textureDimensions(soft_depth, 0);
    let max_coord = max(vec2<i32>(dims) - vec2<i32>(1, 1), vec2<i32>(0, 0));
    let px = clamp(vec2<i32>(uv * vec2<f32>(dims)), vec2<i32>(0, 0), max_coord);
    return unpack_depth_24(textureLoad(soft_depth, px, 0));
}

fn reconstruct_world(uv: vec2<f32>, depth: f32) -> vec3<f32> {
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let clip = fog.inv_view_proj * vec4<f32>(ndc, clamp(depth, 0.0, 1.0), 1.0);
    let inv_w = 1.0 / select(clip.w, 1.0, abs(clip.w) < 1e-6);
    return clip.xyz * inv_w;
}

// Interleaved Gradient Noise (Jimenez 2014) for blue-noise-like raymarch jitter.
fn ign(pixel: vec2<f32>, phase: f32) -> f32 {
    let shifted = pixel + vec2<f32>(phase * 5.588238, phase * 11.176476);
    return fract(52.9829189 * fract(dot(shifted, vec2<f32>(0.06711056, 0.00583715))));
}

// Normalized Henyey-Greenstein phase function.
fn henyey_greenstein(cos_theta: f32, g: f32) -> f32 {
    let g2 = g * g;
    let denom = max(1.0 + g2 - 2.0 * g * cos_theta, 0.001);
    return (1.0 - g2) / (12.5663706 * denom * sqrt(denom));
}

fn sample_directional_shadow(world_pos: vec3<f32>) -> f32 {
    let clip = fog.light_view_proj * vec4<f32>(world_pos, 1.0);
    let inv_w = 1.0 / select(clip.w, 1.0, abs(clip.w) < 1e-6);
    let p = clip.xyz * inv_w;
    let raw_uv = p.xy * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5, 0.5);
    let outside = any(raw_uv < vec2<f32>(0.0, 0.0))
        || any(raw_uv > vec2<f32>(1.0, 1.0))
        || p.z <= 0.0
        || p.z >= 1.0
        || clip.w <= 0.0;
    let u_scale = fog.params.z;
    let uv = vec2<f32>(clamp(raw_uv.x, 0.0, 1.0) * u_scale, clamp(raw_uv.y, 0.0, 1.0));
    let cmp_depth = clamp(p.z - 0.0015, 0.0, 1.0);
    let vis = textureSampleCompareLevel(shadow_map, shadow_sampler, uv, cmp_depth);
    return select(vis, 1.0, outside || fog.params.y < 0.5);
}

fn height_density(world_y: f32) -> f32 {
    let base_h = fog.height_dist.x;
    let falloff = fog.height_dist.y;
    let dy = max(world_y - base_h, 0.0);
    return fog.fog_color_density.w * exp(-dy * falloff);
}

@fragment
fn fs_volumetric_raymarch(input: FullscreenOut) -> @location(0) vec4<f32> {
    let depth = sample_scene_depth(input.uv);
    let eye = fog.eye_phase.xyz;
    let world_end = reconstruct_world(input.uv, min(depth, 0.9995));
    let delta = world_end - eye;
    let total_dist = length(delta);
    let max_dist = fog.height_dist.z;
    let march_dist = min(total_dist, max_dist);
    if march_dist <= 0.001 || fog.fog_color_density.w <= 0.0 {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }

    let ray_dir = delta / max(total_dist, 1e-5);
    let sun_dir = normalize(fog.sun_dir_g.xyz);
    let cos_theta = dot(ray_dir, sun_dir);
    let phase = henyey_greenstein(cos_theta, fog.sun_dir_g.w);
    // Combine directional HG lobe with soft ambient isotropic scatter.
    let sun_radiance = fog.sun_color_scatter.rgb * (fog.sun_color_scatter.w * (phase * 4.0 + 0.15));
    let ambient_radiance = fog.fog_color_density.rgb * (0.28 * fog.sun_color_scatter.w);

    let step_count = clamp(i32(fog.height_dist.w + 0.5), 8, 64);
    let step_len = march_dist / f32(step_count);
    let jitter = ign(input.clip.xy, fog.eye_phase.w);

    var in_scatter = vec3<f32>(0.0, 0.0, 0.0);
    var transmittance = 1.0;

    for (var i = 0; i < 64; i = i + 1) {
        if i >= step_count {
            break;
        }
        let t = (f32(i) + jitter) * step_len;
        let sample_pos = eye + ray_dir * t;
        let rho = height_density(sample_pos.y);
        let shadow = sample_directional_shadow(sample_pos);
        let step_ext = rho * step_len;
        let step_trans = exp(-step_ext);
        let step_scatter = sun_radiance * shadow + ambient_radiance;
        // Analytical energy-conserving integration across the constant-density segment.
        let integ = (1.0 - step_trans) / max(rho, 1e-5);
        in_scatter += transmittance * step_scatter * (rho * integ);
        transmittance *= step_trans;
        if transmittance < 0.01 {
            break;
        }
    }

    var result = vec4<f32>(clamp(in_scatter, vec3<f32>(0.0), vec3<f32>(64.0)), clamp(transmittance, 0.0, 1.0));

    // Temporal reprojection & exponential history smoothing (prevents IGN shimmer).
    let temporal_w = fog.params.x;
    if fog.params.w > 0.5 && temporal_w > 0.001 {
        let mid_world = eye + ray_dir * (march_dist * 0.5);
        let prev_clip = fog.prev_view_proj * vec4<f32>(mid_world, 1.0);
        if prev_clip.w > 1e-5 {
            let prev_ndc = prev_clip.xy / prev_clip.w;
            let prev_uv = vec2<f32>(prev_ndc.x * 0.5 + 0.5, 0.5 - prev_ndc.y * 0.5);
            if prev_uv.x >= 0.0 && prev_uv.x <= 1.0 && prev_uv.y >= 0.0 && prev_uv.y <= 1.0 {
                let prev_val = textureSampleLevel(aux_tex, linear_sampler, prev_uv, 0.0);
                // Reject stale history on large luminance jumps.
                let diff = length(prev_val.rgb - result.rgb) + abs(prev_val.a - result.a);
                let weight = temporal_w * (1.0 - smoothstep(0.15, 0.85, diff));
                result = mix(result, prev_val, weight);
            }
        }
    }

    return result;
}

@fragment
fn fs_volumetric_bilateral(input: FullscreenOut) -> @location(0) vec4<f32> {
    let dims = vec2<f32>(max(textureDimensions(aux_tex, 0), vec2<u32>(1u, 1u)));
    let texel = vec2<f32>(1.0, 1.0) / dims;
    let center_depth = sample_scene_depth(input.uv);
    let center_val = textureSampleLevel(aux_tex, linear_sampler, input.uv, 0.0);

    var sum = center_val * 0.28;
    var wsum = 0.28;

    let offsets = array<vec2<f32>, 8>(
        vec2<f32>(-1.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, -1.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(1.0, -1.0),
        vec2<f32>(-1.0, 1.0),
        vec2<f32>(1.0, 1.0),
    );
    let spatial = array<f32, 8>(0.12, 0.12, 0.12, 0.12, 0.06, 0.06, 0.06, 0.06);

    for (var i = 0; i < 8; i = i + 1) {
        let nuv = clamp(input.uv + offsets[i] * texel, vec2<f32>(0.0), vec2<f32>(1.0));
        let ndepth = sample_scene_depth(nuv);
        let d_diff = abs(ndepth - center_depth);
        let depth_w = exp(-d_diff * 180.0);
        let w = spatial[i] * depth_w;
        sum += textureSampleLevel(aux_tex, linear_sampler, nuv, 0.0) * w;
        wsum += w;
    }

    return sum / max(wsum, 1e-5);
}

@fragment
fn fs_volumetric_composite(input: FullscreenOut) -> @location(0) vec4<f32> {
    // Premultiplied transmittance composite via blend (src = One, dst = SrcAlpha):
    // output_scene = in_scatter.rgb + scene.rgb * transmittance.
    let v = textureSampleLevel(aux_tex, linear_sampler, clamp(input.uv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);
    return vec4<f32>(clamp(v.rgb, vec3<f32>(0.0), vec3<f32>(64.0)), clamp(v.a, 0.0, 1.0));
}

@fragment
fn fs_analytical_height_fog(input: FullscreenOut) -> @location(0) vec4<f32> {
    let depth = sample_scene_depth(input.uv);
    let eye = fog.eye_phase.xyz;
    let world_end = reconstruct_world(input.uv, min(depth, 0.9995));
    let delta = world_end - eye;
    let total_dist = length(delta);
    let march_dist = min(total_dist, fog.height_dist.z);
    if march_dist <= 0.001 || fog.fog_color_density.w <= 0.0 {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }

    let ray_dir = delta / max(total_dist, 1e-5);
    let base_h = fog.height_dist.x;
    let falloff = fog.height_dist.y;
    let y0 = max(eye.y - base_h, 0.0);
    let dy = ray_dir.y * march_dist;

    // Closed-form integral of exponential height fog along the view ray.
    var optical_depth = fog.fog_color_density.w * march_dist * exp(-y0 * falloff);
    if falloff > 1e-4 && abs(dy) > 1e-4 {
        let exponent = clamp(dy * falloff, -30.0, 30.0);
        optical_depth = fog.fog_color_density.w * march_dist * exp(-y0 * falloff) * (1.0 - exp(-exponent)) / exponent;
    }
    let transmittance = clamp(exp(-max(optical_depth, 0.0)), 0.0, 1.0);
    let sun_dir = normalize(fog.sun_dir_g.xyz);
    let phase = henyey_greenstein(dot(ray_dir, sun_dir), fog.sun_dir_g.w);
    let fog_radiance = fog.fog_color_density.rgb * 0.45
        + fog.sun_color_scatter.rgb * (fog.sun_color_scatter.w * phase * 2.5);
    let in_scatter = fog_radiance * (1.0 - transmittance);
    return vec4<f32>(clamp(in_scatter, vec3<f32>(0.0), vec3<f32>(64.0)), transmittance);
}
