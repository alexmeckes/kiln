// Procedural Animated Water Surface Shader (100% WebGPU + WebGL2 GLSL ES 300 compatible).
//
// Features:
// - 4-octave Gerstner wave vertex displacement with exact analytical tangent/bitangent normals.
// - Micro-ripple analytical normal detail in fragment shader.
// - Beer-Lambert per-channel depth-based color absorption reading scene packed depth (`soft_depth`).
// - Schlick Fresnel reflection combining procedural sky/IBL + optional Screen-Space Reflections (SSR)
//   + crisp GGX directional sun specular highlight.
// - Animated dual-layer shoreline contact foam where water intersects geometry + wave crest whitecaps.

struct WaterUniforms {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    // (eye.x, eye.y, eye.z, time_seconds)
    eye_time: vec4<f32>,
    // (center.x, center.y, center.z, foam_depth)
    center_foam_depth: vec4<f32>,
    // (size_x, size_z, wave_amplitude, wave_frequency)
    size_wave: vec4<f32>,
    // (wave_speed, wave_steepness, wind_dir_x, wind_dir_z)
    wave_motion: vec4<f32>,
    // (shallow_color.rgb, foam_intensity)
    shallow_foam: vec4<f32>,
    // (deep_color.rgb, fresnel_bias)
    deep_fresnel: vec4<f32>,
    // (absorption.rgb, reflection_strength)
    absorption_refl: vec4<f32>,
    // (foam_color.rgb, ssr_blend)
    foam_ssr: vec4<f32>,
    // (sun_dir.xyz, roughness)
    sun_dir_rough: vec4<f32>,
    // (sun_color.rgb, ssr_available)
    sun_color_ssr: vec4<f32>,
    // Sky/IBL fallback hemisphere colors
    sky_zenith: vec4<f32>,
    sky_horizon: vec4<f32>,
    sky_ground: vec4<f32>,
};

@group(0) @binding(0) var<uniform> water: WaterUniforms;
@group(0) @binding(1) var soft_depth: texture_2d<f32>;
@group(0) @binding(2) var ssr_tex: texture_2d<f32>;
@group(0) @binding(3) var linear_sampler: sampler;

struct WaterVertexIn {
    // Normalized grid coordinates in [-0.5, 0.5] x [-0.5, 0.5].
    @location(0) grid_pos: vec2<f32>,
};

struct WaterVertexOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) crest: f32,
};

struct GerstnerEval {
    disp: vec3<f32>,
    tangent: vec3<f32>,
    bitangent: vec3<f32>,
    crest: f32,
};

fn add_gerstner_wave(
    pos_xz: vec2<f32>,
    dir_raw: vec2<f32>,
    steepness: f32,
    freq: f32,
    amp: f32,
    speed: f32,
    time: f32,
    acc: GerstnerEval,
) -> GerstnerEval {
    var out = acc;
    if amp <= 1e-5 || freq <= 1e-5 {
        return out;
    }
    let d = normalize(dir_raw);
    let k = freq;
    let phase = k * dot(d, pos_xz) - speed * time;
    let c = cos(phase);
    let s = sin(phase);
    // Clamp Q*k*A <= 0.85 across octaves so waves never self-intersect.
    let qa = min(steepness * amp, 0.22 / max(k, 0.01));
    let kqa = k * qa;
    let ka = k * amp;

    out.disp += vec3<f32>(d.x * qa * c, amp * s, d.y * qa * c);
    out.tangent += vec3<f32>(-d.x * d.x * kqa * s, d.x * ka * c, -d.x * d.y * kqa * s);
    out.bitangent += vec3<f32>(-d.x * d.y * kqa * s, d.y * ka * c, -d.y * d.y * kqa * s);
    out.crest += max(s, 0.0) * steepness;
    return out;
}

@vertex
fn vs_water(input: WaterVertexIn) -> WaterVertexOut {
    let base_xz = water.center_foam_depth.xz + input.grid_pos * water.size_wave.xy;
    let base_y = water.center_foam_depth.y;
    let amp = water.size_wave.z;
    let freq = water.size_wave.w;
    let speed = water.wave_motion.x;
    let steep = water.wave_motion.y;
    let wdir = normalize(water.wave_motion.zw);
    let time = water.eye_time.w;

    var eval: GerstnerEval;
    eval.disp = vec3<f32>(0.0, 0.0, 0.0);
    eval.tangent = vec3<f32>(1.0, 0.0, 0.0);
    eval.bitangent = vec3<f32>(0.0, 0.0, 1.0);
    eval.crest = 0.0;

    // 4-octave Gerstner wave spectrum with golden-angle rotated directions.
    let d0 = wdir;
    let d1 = vec2<f32>(wdir.x * 0.84 - wdir.y * 0.54, wdir.x * 0.54 + wdir.y * 0.84);
    let d2 = vec2<f32>(wdir.x * 0.62 + wdir.y * 0.78, -wdir.x * 0.78 + wdir.y * 0.62);
    let d3 = vec2<f32>(-wdir.x * 0.35 + wdir.y * 0.94, -wdir.x * 0.94 - wdir.y * 0.35);

    eval = add_gerstner_wave(base_xz, d0, steep * 0.45, freq * 1.00, amp * 0.50, speed * 1.00, time, eval);
    eval = add_gerstner_wave(base_xz, d1, steep * 0.35, freq * 1.73, amp * 0.27, speed * 1.28, time, eval);
    eval = add_gerstner_wave(base_xz, d2, steep * 0.28, freq * 2.89, amp * 0.14, speed * 1.62, time, eval);
    eval = add_gerstner_wave(base_xz, d3, steep * 0.22, freq * 4.61, amp * 0.07, speed * 2.05, time, eval);

    let world_pos = vec3<f32>(base_xz.x, base_y, base_xz.y) + eval.disp;
    let normal = normalize(cross(eval.bitangent, eval.tangent));

    var out: WaterVertexOut;
    out.clip_pos = water.view_proj * vec4<f32>(world_pos, 1.0);
    out.world_pos = world_pos;
    out.world_normal = normal;
    out.uv = input.grid_pos + vec2<f32>(0.5, 0.5);
    out.crest = clamp(eval.crest * 0.45, 0.0, 1.0);
    return out;
}

fn unpack_depth_24(encoded: vec4<f32>) -> f32 {
    let r = floor(clamp(encoded.r, 0.0, 1.0) * 255.0 + 0.5);
    let g = floor(clamp(encoded.g, 0.0, 1.0) * 255.0 + 0.5);
    let b = floor(clamp(encoded.b, 0.0, 1.0) * 255.0 + 0.5);
    return (r * 65536.0 + g * 256.0 + b) / 16777215.0;
}

fn reconstruct_world(uv: vec2<f32>, depth: f32) -> vec3<f32> {
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let clip = water.inv_view_proj * vec4<f32>(ndc, clamp(depth, 0.0, 1.0), 1.0);
    let inv_w = 1.0 / select(clip.w, 1.0, abs(clip.w) < 1e-6);
    return clip.xyz * inv_w;
}

fn foam_hash(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.x, p.y, p.x) * 0.1031);
    p3 += vec3<f32>(dot(p3, p3.yzx + vec3<f32>(33.33, 33.33, 33.33)));
    return fract((p3.x + p3.y) * p3.z);
}

fn foam_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (vec2<f32>(3.0, 3.0) - 2.0 * f);
    let a = foam_hash(i);
    let b = foam_hash(i + vec2<f32>(1.0, 0.0));
    let c = foam_hash(i + vec2<f32>(0.0, 1.0));
    let d = foam_hash(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn sample_sky_ibl(refl_dir: vec3<f32>, sun_dir: vec3<f32>) -> vec3<f32> {
    let up = clamp(refl_dir.y, -1.0, 1.0);
    let sky_t = smoothstep(0.0, 0.5, up);
    let gnd_t = smoothstep(0.0, -0.4, up);
    var col = mix(mix(water.sky_horizon.rgb, water.sky_zenith.rgb, sky_t), water.sky_ground.rgb, gnd_t);
    let sun_dot = max(dot(refl_dir, sun_dir), 0.0);
    let sun_halo = pow(sun_dot, 32.0) * 0.35;
    col += water.sun_color_ssr.rgb * sun_halo;
    return col;
}

@fragment
fn fs_water(input: WaterVertexOut) -> @location(0) vec4<f32> {
    let time = water.eye_time.w;
    let eye = water.eye_time.xyz;
    let view_vec = eye - input.world_pos;
    let view_dist = max(length(view_vec), 1e-4);
    let V = view_vec / view_dist;

    // High-frequency analytical capillary ripple perturbation.
    let wdir = normalize(water.wave_motion.zw);
    let r1 = dot(input.world_pos.xz, wdir) * 5.2 - time * 2.4;
    let r2 = dot(input.world_pos.xz, vec2<f32>(-wdir.y, wdir.x)) * 7.8 + time * 1.9;
    let ripple = vec3<f32>(cos(r1) * 0.025 + sin(r2) * 0.018, 0.0, sin(r1) * 0.025 - cos(r2) * 0.018);
    let N = normalize(input.world_normal + ripple * (0.3 + 0.7 * clamp(water.size_wave.z * 3.0, 0.0, 1.0)));

    // Read scene depth underneath the water surface for absorption & shoreline foam.
    let depth_dims = textureDimensions(soft_depth, 0);
    let max_px = max(vec2<i32>(depth_dims) - vec2<i32>(1, 1), vec2<i32>(0, 0));
    let px = clamp(vec2<i32>(input.clip_pos.xy), vec2<i32>(0, 0), max_px);
    let screen_uv = clamp(input.clip_pos.xy / max(vec2<f32>(depth_dims), vec2<f32>(1.0, 1.0)), vec2<f32>(0.0), vec2<f32>(1.0));
    let scene_d = unpack_depth_24(textureLoad(soft_depth, px, 0));

    var water_depth = 12.0;
    var ray_depth = 12.0;
    if scene_d < 0.9995 {
        let bottom_world = reconstruct_world(screen_uv, scene_d);
        water_depth = max(input.world_pos.y - bottom_world.y, 0.0);
        ray_depth = max(length(bottom_world - eye) - view_dist, water_depth);
    }

    // Beer-Lambert exponential per-channel color absorption.
    let transmittance = exp(-water.absorption_refl.rgb * ray_depth);
    let body_color = mix(water.deep_fresnel.rgb, water.shallow_foam.rgb, transmittance);

    // Schlick Fresnel reflection (sky/IBL + optional SSR).
    let ndotv = max(dot(N, V), 0.0);
    let f0 = water.deep_fresnel.w;
    let one_minus = 1.0 - ndotv;
    let one_minus2 = one_minus * one_minus;
    let fresnel = clamp(f0 + (1.0 - f0) * (one_minus2 * one_minus2 * one_minus), 0.0, 1.0);

    let sun_dir = normalize(water.sun_dir_rough.xyz);
    let R = reflect(-V, N);
    var refl_color = sample_sky_ibl(R, sun_dir);

    if water.sun_color_ssr.w > 0.5 && water.foam_ssr.w > 0.0 {
        let ssr_uv = clamp(screen_uv + N.xz * 0.035, vec2<f32>(0.0), vec2<f32>(1.0));
        let ssr = textureSampleLevel(ssr_tex, linear_sampler, ssr_uv, 0.0);
        refl_color = mix(refl_color, ssr.rgb, clamp(ssr.a * water.foam_ssr.w, 0.0, 1.0));
    }
    refl_color *= water.absorption_refl.w;

    // GGX micro-facet sun specular highlight.
    let H = normalize(sun_dir + V);
    let ndoth = max(dot(N, H), 0.0);
    let ndotl = max(dot(N, sun_dir), 0.0);
    let rough = max(water.sun_dir_rough.w, 0.02);
    let a = rough * rough;
    let a2 = a * a;
    let denom = ndoth * ndoth * (a2 - 1.0) + 1.0;
    let spec_d = a2 / max(3.14159265 * denom * denom, 1e-5);
    let sun_spec = water.sun_color_ssr.rgb * (spec_d * ndotl * fresnel * 0.65);

    // Subtle subsurface turquoise wave-crest scattering when backlit by sun.
    let sss = pow(max(dot(V, -sun_dir + N * 0.35), 0.0), 3.0) * (0.25 + 0.75 * input.crest);
    let sss_color = water.shallow_foam.rgb * water.sun_color_ssr.rgb * (sss * 0.45);

    var color = mix(body_color + sss_color, refl_color, fresnel) + sun_spec;

    // Animated shoreline contact foam + subtle wave-crest whitecaps.
    let foam_range = water.center_foam_depth.w;
    let foam_strength = water.shallow_foam.w;
    var foam_factor = 0.0;
    if foam_strength > 0.0 {
        let n1 = foam_noise(input.world_pos.xz * 2.6 + wdir * (time * 0.55));
        let n2 = foam_noise(input.world_pos.xz * 6.2 - wdir.yx * (time * 0.85));
        let pattern = n1 * 0.6 + n2 * 0.4;

        if foam_range > 1e-4 && water_depth < foam_range {
            let shore_t = 1.0 - clamp(water_depth / foam_range, 0.0, 1.0);
            let wave_band = 0.5 + 0.5 * sin(water_depth * 14.0 - time * 3.2 + pattern * 4.5);
            let shore_foam = smoothstep(0.22, 0.78, shore_t * 1.15 + pattern * 0.45 * shore_t)
                * (0.55 + 0.45 * wave_band);
            foam_factor = max(foam_factor, shore_foam);
        }
        let crest_foam = smoothstep(0.58, 0.92, input.crest + pattern * 0.35 - 0.15) * 0.55;
        foam_factor = clamp(max(foam_factor, crest_foam) * foam_strength, 0.0, 1.0);
    }

    let lit_foam = water.foam_ssr.rgb * (0.35 + 0.65 * ndotl) * (vec3<f32>(0.55) + 0.45 * water.sun_color_ssr.rgb);
    color = mix(color, lit_foam, foam_factor);

    // Smooth depth-based alpha so water feathers softly along shallow shorelines.
    let opacity = clamp(max(1.0 - min(transmittance.r, min(transmittance.g, transmittance.b)) * 0.85, max(fresnel, foam_factor)), 0.0, 1.0);
    let edge_feather = smoothstep(0.0, 0.05, water_depth);
    let alpha = clamp(max(opacity * edge_feather, foam_factor), 0.15 * edge_feather, 1.0);

    return vec4<f32>(clamp(color, vec3<f32>(0.0), vec3<f32>(65504.0)), alpha);
}
