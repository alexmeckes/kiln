// Native/WebGPU Hi-Z Screen-Space Reflections (SSR) Compute Shader.
//
// Traces reflected view rays hierarchically against the existing SPD Hi-Z R32Float
// depth pyramid with coarse-to-fine stepping, binary sub-pixel refinement, thickness
// rejection, roughness cone fade, screen-edge vignette fade, and seamless fallback
// to procedural sky/IBL reflections on miss.

struct SsrUniforms {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    view_matrix: mat4x4<f32>,
    // (eye.x, eye.y, eye.z, frame_index)
    eye_frame: vec4<f32>,
    // (max_distance, max_steps, thickness, stride)
    ray_params: vec4<f32>,
    // (max_roughness, intensity, edge_fade, ibl_fallback_intensity)
    fade_params: vec4<f32>,
    // (sun_dir.xyz, surface_roughness)
    sun_roughness: vec4<f32>,
    sky_zenith: vec4<f32>,
    sky_horizon: vec4<f32>,
    sky_ground: vec4<f32>,
    // (full_w, full_h, hiz_mips, flags)
    dims: vec4<u32>,
};

@group(0) @binding(0) var<uniform> ssr: SsrUniforms;
@group(0) @binding(1) var scene_color: texture_2d<f32>;
@group(0) @binding(2) var hiz_depth: texture_2d<f32>;
@group(0) @binding(3) var out_ssr: texture_storage_2d<rgba16float, write>;
@group(0) @binding(4) var ssr_sampled: texture_2d<f32>;
@group(0) @binding(5) var ssr_linear_sampler: sampler;

fn load_depth_mip(px: vec2<i32>, mip: i32) -> f32 {
    let mip_dims = max(vec2<i32>(textureDimensions(hiz_depth, mip)), vec2<i32>(1, 1));
    let clamped = clamp(px, vec2<i32>(0, 0), mip_dims - vec2<i32>(1, 1));
    return textureLoad(hiz_depth, clamped, mip).r;
}

fn load_depth_uv_mip(uv: vec2<f32>, mip: i32) -> f32 {
    let mip_dims = max(vec2<i32>(textureDimensions(hiz_depth, mip)), vec2<i32>(1, 1));
    let coord = clamp(vec2<i32>(uv * vec2<f32>(mip_dims)), vec2<i32>(0, 0), mip_dims - vec2<i32>(1, 1));
    return textureLoad(hiz_depth, coord, mip).r;
}

fn reconstruct_world(uv: vec2<f32>, depth: f32) -> vec3<f32> {
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let clip = ssr.inv_view_proj * vec4<f32>(ndc, clamp(depth, 0.0, 1.0), 1.0);
    let inv_w = 1.0 / select(clip.w, 1.0, abs(clip.w) < 1e-6);
    return clip.xyz * inv_w;
}

fn linear_view_depth(uv: vec2<f32>, depth: f32) -> f32 {
    let world_p = reconstruct_world(uv, depth);
    let view_p = ssr.view_matrix * vec4<f32>(world_p, 1.0);
    return -view_p.z;
}

fn project_world(world_p: vec3<f32>) -> vec4<f32> {
    let clip = ssr.view_proj * vec4<f32>(world_p, 1.0);
    let inv_w = 1.0 / select(clip.w, 1e-5, abs(clip.w) < 1e-5);
    let ndc = clip.xyz * inv_w;
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    return vec4<f32>(uv.x, uv.y, ndc.z, clip.w);
}

fn reconstruct_normal(px: vec2<i32>, dims: vec2<f32>, center_world: vec3<f32>) -> vec3<f32> {
    let uv_l = (vec2<f32>(px + vec2<i32>(-1, 0)) + vec2<f32>(0.5)) / dims;
    let uv_r = (vec2<f32>(px + vec2<i32>(1, 0)) + vec2<f32>(0.5)) / dims;
    let uv_u = (vec2<f32>(px + vec2<i32>(0, -1)) + vec2<f32>(0.5)) / dims;
    let uv_d = (vec2<f32>(px + vec2<i32>(0, 1)) + vec2<f32>(0.5)) / dims;

    let dl = load_depth_mip(px + vec2<i32>(-1, 0), 0);
    let dr = load_depth_mip(px + vec2<i32>(1, 0), 0);
    let du = load_depth_mip(px + vec2<i32>(0, -1), 0);
    let dd = load_depth_mip(px + vec2<i32>(0, 1), 0);

    let wl = reconstruct_world(uv_l, dl);
    let wr = reconstruct_world(uv_r, dr);
    let wu = reconstruct_world(uv_u, du);
    let wd = reconstruct_world(uv_d, dd);

    let dx_l = center_world - wl;
    let dx_r = wr - center_world;
    let dx = select(dx_r, dx_l, dot(dx_l, dx_l) < dot(dx_r, dx_r));

    let dy_u = center_world - wu;
    let dy_d = wd - center_world;
    let dy = select(dy_d, dy_u, dot(dy_u, dy_u) < dot(dy_d, dy_d));

    // In screen space +X is right, +Y is down; cross(dy, dx) points toward camera.
    let n = cross(dy, dx);
    let len2 = dot(n, n);
    if len2 < 1e-12 {
        return vec3<f32>(0.0, 1.0, 0.0);
    }
    var normal = n * inverseSqrt(len2);
    let to_eye = ssr.eye_frame.xyz - center_world;
    if dot(normal, to_eye) < 0.0 {
        normal = -normal;
    }
    return normal;
}

fn eval_ibl_fallback(refl_dir: vec3<f32>) -> vec3<f32> {
    let up = clamp(refl_dir.y, -1.0, 1.0);
    let sky_t = smoothstep(0.0, 0.5, up);
    let gnd_t = smoothstep(0.0, -0.4, up);
    var col = mix(mix(ssr.sky_horizon.rgb, ssr.sky_zenith.rgb, sky_t), ssr.sky_ground.rgb, gnd_t);
    let sun_dir = normalize(ssr.sun_roughness.xyz);
    let sun_dot = max(dot(refl_dir, sun_dir), 0.0);
    col += vec3<f32>(1.0, 0.96, 0.88) * (pow(sun_dot, 48.0) * 0.45);
    return col * ssr.fade_params.w;
}

fn screen_edge_vignette(uv: vec2<f32>, edge_width: f32) -> f32 {
    let e = max(edge_width, 0.01);
    let dist = min(min(uv.x, 1.0 - uv.x), min(uv.y, 1.0 - uv.y));
    return smoothstep(0.0, e, dist);
}

fn load_scene_safe(uv: vec2<f32>) -> vec3<f32> {
    let dims = max(vec2<i32>(textureDimensions(scene_color, 0)), vec2<i32>(1, 1));
    let px = clamp(vec2<i32>(uv * vec2<f32>(dims)), vec2<i32>(0, 0), dims - vec2<i32>(1, 1));
    let c = textureLoad(scene_color, px, 0).rgb;
    return clamp(c, vec3<f32>(0.0), vec3<f32>(65504.0));
}

@compute @workgroup_size(8, 8, 1)
fn ssr_trace_hiz(@builtin(global_invocation_id) gid: vec3<u32>) {
    let out_dims = textureDimensions(out_ssr);
    if gid.x >= out_dims.x || gid.y >= out_dims.y {
        return;
    }

    let full_dims = vec2<f32>(max(ssr.dims.xy, vec2<u32>(1u, 1u)));
    let uv = (vec2<f32>(gid.xy) + vec2<f32>(0.5, 0.5)) / vec2<f32>(out_dims);
    let full_px = clamp(vec2<i32>(uv * full_dims), vec2<i32>(0, 0), vec2<i32>(full_dims) - vec2<i32>(1, 1));

    let depth = load_depth_mip(full_px, 0);
    if depth >= 0.9995 || depth <= 0.00001 {
        textureStore(out_ssr, vec2<i32>(gid.xy), vec4<f32>(0.0, 0.0, 0.0, 0.0));
        return;
    }

    let roughness = ssr.sun_roughness.w;
    let max_rough = max(ssr.fade_params.x, 0.01);
    let roughness_fade = 1.0 - smoothstep(0.0, max_rough, roughness);
    if roughness_fade <= 0.001 {
        textureStore(out_ssr, vec2<i32>(gid.xy), vec4<f32>(0.0, 0.0, 0.0, 0.0));
        return;
    }

    let world_pos = reconstruct_world(uv, depth);
    let normal = reconstruct_normal(full_px, full_dims, world_pos);
    let to_eye = ssr.eye_frame.xyz - world_pos;
    let V = normalize(to_eye);
    let R = normalize(reflect(-V, normal));
    let ibl_color = eval_ibl_fallback(R);

    // Fade rays pointing back toward the camera (high chance of missing behind eye).
    let cam_forward = -normalize(vec3<f32>(ssr.view_matrix[0].z, ssr.view_matrix[1].z, ssr.view_matrix[2].z));
    let back_fade = smoothstep(-0.85, -0.15, dot(R, cam_forward));

    let max_dist = ssr.ray_params.x;
    let max_steps = clamp(i32(ssr.ray_params.y + 0.5), 8, 128);
    let thickness = ssr.ray_params.z;
    let max_mip = max(i32(ssr.dims.z) - 1, 0);

    // Bias ray origin slightly off the surface to avoid self-intersection.
    let origin = world_pos + normal * 0.03 + R * 0.04;
    let step_world = max_dist / f32(max_steps);

    var hit = false;
    var hit_uv = vec2<f32>(0.0, 0.0);
    var prev_t = 0.0;
    var cur_t = step_world * 0.5;
    var cur_mip = min(2, max_mip);

    for (var i = 0; i < 128; i = i + 1) {
        if i >= max_steps || cur_t > max_dist {
            break;
        }
        let sample_world = origin + R * cur_t;
        let proj = project_world(sample_world);
        if proj.w <= 0.001 || proj.x < 0.0 || proj.x > 1.0 || proj.y < 0.0 || proj.y > 1.0 || proj.z <= 0.0 || proj.z >= 1.0 {
            break;
        }

        // Hierarchical SPD Hi-Z depth check: descend mip when ray approaches/crosses surface.
        let cell_depth = load_depth_uv_mip(proj.xy, cur_mip);
        if proj.z >= cell_depth - 0.0002 {
            if cur_mip > 0 {
                // Step back slightly and refine at finer Hi-Z mip level.
                cur_t = prev_t;
                cur_mip = cur_mip - 1;
                continue;
            }
            // Mip 0 exact hit test with view-space thickness rejection.
            let scene_z = load_depth_uv_mip(proj.xy, 0);
            if scene_z < 0.9995 {
                let ray_lin = linear_view_depth(proj.xy, proj.z);
                let scene_lin = linear_view_depth(proj.xy, scene_z);
                let delta_z = ray_lin - scene_lin;
                if delta_z >= -0.02 && delta_z <= thickness {
                    // 4-step binary refinement between prev_t and cur_t for sub-pixel accuracy.
                    var lo = prev_t;
                    var hi = cur_t;
                    var best_uv = proj.xy;
                    for (var b = 0; b < 4; b = b + 1) {
                        let mid = 0.5 * (lo + hi);
                        let mp = project_world(origin + R * mid);
                        if mp.w > 0.001 && mp.x >= 0.0 && mp.x <= 1.0 && mp.y >= 0.0 && mp.y <= 1.0 {
                            let md = load_depth_uv_mip(mp.xy, 0);
                            if mp.z >= md {
                                hi = mid;
                                best_uv = mp.xy;
                            } else {
                                lo = mid;
                            }
                        }
                    }
                    hit = true;
                    hit_uv = best_uv;
                    break;
                }
            }
        }

        prev_t = cur_t;
        let mip_scale = f32(1u << u32(cur_mip));
        cur_t += step_world * (0.65 + 0.35 * mip_scale) * max(ssr.ray_params.w, 0.25);
        // Gradually widen mip back up in empty space for fast traversal.
        if cur_mip < min(2, max_mip) && proj.z + 0.004 < cell_depth {
            cur_mip = cur_mip + 1;
        }
    }

    var final_rgb = ibl_color;
    var confidence = 0.0;
    if hit {
        let sampled = load_scene_safe(hit_uv);
        let edge_w = screen_edge_vignette(hit_uv, ssr.fade_params.z);
        let dist_w = 1.0 - smoothstep(max_dist * 0.65, max_dist, cur_t);
        confidence = clamp(edge_w * dist_w * roughness_fade * back_fade, 0.0, 1.0);
        final_rgb = mix(ibl_color, sampled, confidence);
    }

    // Store blended reflection RGB and screen-space hit confidence in alpha.
    // Encode Schlick Fresnel weight factor for downstream composite.
    let ndotv = max(dot(normal, V), 0.0);
    let om = 1.0 - ndotv;
    let fresnel = 0.04 + 0.96 * (om * om * om * om * om);
    let out_alpha = clamp(confidence * fresnel * ssr.fade_params.y, 0.0, 1.0);
    textureStore(out_ssr, vec2<i32>(gid.xy), vec4<f32>(clamp(final_rgb, vec3<f32>(0.0), vec3<f32>(65504.0)), out_alpha));
}

struct SsrCompositeOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_ssr_composite(@builtin(vertex_index) index: u32) -> SsrCompositeOut {
    let positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let pos = positions[index];
    var out: SsrCompositeOut;
    out.clip = vec4<f32>(pos, 0.0, 1.0);
    out.uv = vec2<f32>(pos.x * 0.5 + 0.5, 0.5 - pos.y * 0.5);
    return out;
}

@fragment
fn fs_ssr_composite(input: SsrCompositeOut) -> @location(0) vec4<f32> {
    let uv = clamp(input.uv, vec2<f32>(0.0), vec2<f32>(1.0));
    let refl = textureSampleLevel(ssr_sampled, ssr_linear_sampler, uv, 0.0);
    return vec4<f32>(clamp(refl.rgb, vec3<f32>(0.0), vec3<f32>(65504.0)), clamp(refl.a, 0.0, 1.0));
}
