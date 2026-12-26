// 1-Pass LDS Compute SSAO + Half-Res Contact Shadows + Separable Bilateral Blur.
//
// Fuses all 3 half-resolution screen-space occlusion/contact-shadow passes into a single
// `@workgroup_size(16, 16, 1)` compute dispatch using a 12x12 core + 2-pixel apron in LDS,
// reading hardware depth directly and reconstructing view-space positions from 4 cached
// projection scalars `(proj_x, proj_y, proj_z, proj_w)` (zero mat4 unprojects/projects).

struct UberPostParams {
    // Perspective: (1/m00, 1/m11, m22, m32) -> z_lin = w / (d + z)
    // Ortho:       (1/m00, 1/m11, -1/m22, m32/m22) -> z_lin = d * z + w
    proj_scalars: vec4<f32>,
    // (ndc_offset_x, ndc_offset_y, pixels_per_meter, perspective_flag)
    view_info: vec4<f32>,
    // (radius, bias, intensity, enabled)
    ssao: vec4<f32>,
    // (length, thickness, intensity, enabled)
    contact: vec4<f32>,
    // (sun_dir_view.xyz, 0.0)
    contact_sun_view: vec4<f32>,
    // (full_w, full_h, half_w, half_h)
    dims: vec4<u32>,
};

@group(0) @binding(0) var<uniform> params: UberPostParams;
@group(0) @binding(1) var depth_1x: texture_depth_2d;
@group(0) @binding(2) var depth_4x: texture_depth_multisampled_2d;
@group(0) @binding(3) var ssao_out: texture_storage_2d<rgba8unorm, write>;

var<workgroup> lds_ao: array<f32, 256>;
var<workgroup> lds_z: array<f32, 256>;
var<workgroup> lds_ao_h: array<f32, 256>;

fn ign_noise(pixel: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(pixel, vec2<f32>(0.06711056, 0.00583715))));
}

fn depth_to_z_lin(d: f32) -> f32 {
    if params.view_info.w > 0.5 {
        let denom = d + params.proj_scalars.z;
        let safe_denom = select(denom, -1e-6, abs(denom) < 1e-6);
        return max(params.proj_scalars.w / safe_denom, 0.01);
    }
    return max(d * params.proj_scalars.z + params.proj_scalars.w, 0.01);
}

fn reconstruct_view(pixel: vec2<i32>, z_lin: f32, inv_dims: vec2<f32>) -> vec3<f32> {
    let uv = (vec2<f32>(pixel) + vec2<f32>(0.5)) * inv_dims;
    let ndc_x = uv.x * 2.0 - 1.0 - params.view_info.x;
    let ndc_y = 1.0 - uv.y * 2.0 - params.view_info.y;
    if params.view_info.w > 0.5 {
        return vec3<f32>(
            ndc_x * params.proj_scalars.x * z_lin,
            ndc_y * params.proj_scalars.y * z_lin,
            -z_lin,
        );
    }
    return vec3<f32>(
        ndc_x * params.proj_scalars.x,
        ndc_y * params.proj_scalars.y,
        -z_lin,
    );
}

fn project_view_to_uv_ndcz(p: vec3<f32>) -> vec3<f32> {
    if params.view_info.w > 0.5 {
        let z = -p.z;
        if z <= 1e-5 {
            return vec3<f32>(-1.0, -1.0, -1.0);
        }
        let ndc_x = p.x / (params.proj_scalars.x * z) + params.view_info.x;
        let ndc_y = p.y / (params.proj_scalars.y * z) + params.view_info.y;
        let ndc_z = params.proj_scalars.w / z - params.proj_scalars.z;
        return vec3<f32>(ndc_x * 0.5 + 0.5, 0.5 - ndc_y * 0.5, ndc_z);
    }
    let ndc_x = p.x / params.proj_scalars.x + params.view_info.x;
    let ndc_y = p.y / params.proj_scalars.y + params.view_info.y;
    let safe_z = select(params.proj_scalars.z, 1.0, abs(params.proj_scalars.z) < 1e-6);
    let ndc_z = (-p.z - params.proj_scalars.w) / safe_z;
    return vec3<f32>(ndc_x * 0.5 + 0.5, 0.5 - ndc_y * 0.5, ndc_z);
}

fn bilateral_depth_sigma() -> f32 {
    let ssao_on = params.ssao.w > 0.5 && params.ssao.z > 0.0;
    let contact_on = params.contact.w > 0.5 && params.contact.z > 0.0;
    let ssao_sigma = max(params.ssao.x * 0.2, 0.04);
    let contact_sigma = clamp(
        min(params.contact.x * 0.15, params.contact.y * 0.85),
        0.02,
        0.12,
    );
    if ssao_on && contact_on {
        return min(ssao_sigma, max(params.contact.y * 1.25, 0.04));
    }
    if contact_on {
        return contact_sigma;
    }
    return ssao_sigma;
}

fn pack_linear_depth(z: f32) -> vec3<f32> {
    let clamped = max(z, 0.0);
    let u = clamp(clamped / (clamped + 64.0), 0.0, 0.9999);
    let q = floor(u * 16777215.0 + 0.5);
    let hi = floor(q / 65536.0);
    let rem = q - hi * 65536.0;
    let mid = floor(rem / 256.0);
    let lo = rem - mid * 256.0;
    return vec3<f32>(hi, mid, lo) * (1.0 / 255.0);
}

fn load_depth_1x(pixel: vec2<i32>, full_dims: vec2<i32>) -> f32 {
    let p = clamp(pixel, vec2<i32>(0), full_dims - vec2<i32>(1));
    return textureLoad(depth_1x, p, 0);
}

fn load_depth_4x(pixel: vec2<i32>, full_dims: vec2<i32>) -> f32 {
    let p = clamp(pixel, vec2<i32>(0), full_dims - vec2<i32>(1));
    let d0 = textureLoad(depth_4x, p, 0);
    let d1 = textureLoad(depth_4x, p, 1);
    let d2 = textureLoad(depth_4x, p, 2);
    let d3 = textureLoad(depth_4x, p, 3);
    return min(min(d0, d1), min(d2, d3));
}

fn compute_normal_from_neighbors(
    pixel: vec2<i32>,
    inv_dims: vec2<f32>,
    d0: f32,
    p0: vec3<f32>,
    dr: f32,
    dl: f32,
    dd: f32,
    du: f32,
) -> vec3<f32> {
    let dx = select(
        p0 - reconstruct_view(pixel - vec2<i32>(1, 0), depth_to_z_lin(dl), inv_dims),
        reconstruct_view(pixel + vec2<i32>(1, 0), depth_to_z_lin(dr), inv_dims) - p0,
        abs(dr - d0) < abs(dl - d0),
    );
    let dy = select(
        p0 - reconstruct_view(pixel - vec2<i32>(0, 1), depth_to_z_lin(du), inv_dims),
        reconstruct_view(pixel + vec2<i32>(0, 1), depth_to_z_lin(dd), inv_dims) - p0,
        abs(dd - d0) < abs(du - d0),
    );
    let raw_n = cross(dy, dx);
    let n_len_sq = dot(raw_n, raw_n);
    if n_len_sq < 1e-12 {
        return vec3<f32>(0.0);
    }
    var n0 = raw_n * inverseSqrt(n_len_sq);
    // In RH view space, forward is (0, 0, -1), so visible normals have n0.z >= 0.
    if n0.z < 0.0 {
        n0 = -n0;
    }
    return n0;
}

fn eval_ssao_1x(
    pixel: vec2<i32>,
    full_dims: vec2<i32>,
    inv_dims: vec2<f32>,
    p0: vec3<f32>,
    n0: vec3<f32>,
    z0: f32,
) -> f32 {
    let radius = params.ssao.x;
    let bias = params.ssao.y;
    let intensity = params.ssao.z;
    let cam_depth = select(1.0, max(z0, 0.1), params.view_info.w > 0.5);
    let screen_r = clamp(radius * params.view_info.z / cam_depth, 3.0, 36.0);
    let angle0 = ign_noise(vec2<f32>(pixel)) * 6.2831853;
    var occ = 0.0;
    for (var i = 0u; i < 6u; i += 1u) {
        let frac = (f32(i) + 0.5) * (1.0 / 6.0);
        let theta = angle0 + f32(i) * 2.3999632;
        let step_px = vec2<f32>(cos(theta), sin(theta)) * (screen_r * (0.25 + 0.75 * frac));
        let sp = clamp(pixel + vec2<i32>(round(step_px)), vec2<i32>(0), full_dims - vec2<i32>(1));
        if sp.x == pixel.x && sp.y == pixel.y {
            continue;
        }
        let ds = load_depth_1x(sp, full_dims);
        if ds >= 0.99998 {
            continue;
        }
        let ps = reconstruct_view(sp, depth_to_z_lin(ds), inv_dims);
        let diff = ps - p0;
        let dist = length(diff);
        if dist > 0.0001 && dist < radius * 1.5 {
            let horizon = dot(n0, diff) / dist;
            let range_w = smoothstep(radius * 1.5, radius * 0.15, dist);
            occ += max(0.0, horizon - bias) * range_w;
        }
    }
    return clamp(1.0 - (occ * (1.0 / 6.0)) * intensity * 1.8, 0.0, 1.0);
}

fn eval_ssao_4x(
    pixel: vec2<i32>,
    full_dims: vec2<i32>,
    inv_dims: vec2<f32>,
    p0: vec3<f32>,
    n0: vec3<f32>,
    z0: f32,
) -> f32 {
    let radius = params.ssao.x;
    let bias = params.ssao.y;
    let intensity = params.ssao.z;
    let cam_depth = select(1.0, max(z0, 0.1), params.view_info.w > 0.5);
    let screen_r = clamp(radius * params.view_info.z / cam_depth, 3.0, 36.0);
    let angle0 = ign_noise(vec2<f32>(pixel)) * 6.2831853;
    var occ = 0.0;
    for (var i = 0u; i < 6u; i += 1u) {
        let frac = (f32(i) + 0.5) * (1.0 / 6.0);
        let theta = angle0 + f32(i) * 2.3999632;
        let step_px = vec2<f32>(cos(theta), sin(theta)) * (screen_r * (0.25 + 0.75 * frac));
        let sp = clamp(pixel + vec2<i32>(round(step_px)), vec2<i32>(0), full_dims - vec2<i32>(1));
        if sp.x == pixel.x && sp.y == pixel.y {
            continue;
        }
        let ds = load_depth_4x(sp, full_dims);
        if ds >= 0.99998 {
            continue;
        }
        let ps = reconstruct_view(sp, depth_to_z_lin(ds), inv_dims);
        let diff = ps - p0;
        let dist = length(diff);
        if dist > 0.0001 && dist < radius * 1.5 {
            let horizon = dot(n0, diff) / dist;
            let range_w = smoothstep(radius * 1.5, radius * 0.15, dist);
            occ += max(0.0, horizon - bias) * range_w;
        }
    }
    return clamp(1.0 - (occ * (1.0 / 6.0)) * intensity * 1.8, 0.0, 1.0);
}

fn eval_contact_1x(
    pixel: vec2<i32>,
    full_dims: vec2<i32>,
    p0: vec3<f32>,
    n0: vec3<f32>,
) -> f32 {
    let ray_len = params.contact.x;
    let thickness = params.contact.y;
    let intensity = params.contact.z;
    let sun_raw = params.contact_sun_view.xyz;
    let sun_len_sq = dot(sun_raw, sun_raw);
    if sun_len_sq < 1e-8 {
        return 1.0;
    }
    let sun_dir = sun_raw * inverseSqrt(sun_len_sq);
    let has_normal = dot(n0, n0) >= 0.5;
    let ndl_fade = select(1.0, smoothstep(0.0, 0.1, dot(n0, sun_dir)), has_normal);
    if ndl_fade <= 0.001 {
        return 1.0;
    }
    let origin = select(p0, p0 + n0 * min(thickness * 0.1, 0.01), has_normal);
    let jitter = ign_noise(vec2<f32>(pixel) * 0.5 + vec2<f32>(3.7, 9.1));
    let min_dz = thickness * 0.05;
    let ray_vec = sun_dir * ray_len;
    let origin_z = -origin.z;
    let ray_dz = -ray_vec.z;
    var occ = 0.0;
    for (var i = 0u; i < 8u; i += 1u) {
        let frac = (f32(i) + 0.25 + 0.75 * jitter) * (1.0 / 8.0);
        let p_step = origin + ray_vec * frac;
        let proj = project_view_to_uv_ndcz(p_step);
        let uv = proj.xy;
        if uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || proj.z <= 0.0 || proj.z >= 1.0 {
            break;
        }
        let sample_px = clamp(
            vec2<i32>(floor(uv * vec2<f32>(full_dims))),
            vec2<i32>(0),
            full_dims - vec2<i32>(1),
        );
        if sample_px.x == pixel.x && sample_px.y == pixel.y {
            continue;
        }
        let ds = load_depth_1x(sample_px, full_dims);
        if ds >= 0.99998 {
            continue;
        }
        let step_z = origin_z + ray_dz * frac;
        let surf_z = depth_to_z_lin(ds);
        let dz = step_z - surf_z;
        if dz > min_dz && dz < thickness {
            let dist_fade = 1.0 - smoothstep(0.65, 1.0, frac);
            let edge_fade = smoothstep(
                0.0,
                0.05,
                min(min(uv.x, 1.0 - uv.x), min(uv.y, 1.0 - uv.y)),
            );
            let thick_fade = 1.0 - smoothstep(thickness * 0.6, thickness, dz);
            occ = max(occ, dist_fade * edge_fade * thick_fade);
            if occ >= 0.995 {
                break;
            }
        }
    }
    return clamp(1.0 - occ * intensity * ndl_fade, 0.0, 1.0);
}

fn eval_contact_4x(
    pixel: vec2<i32>,
    full_dims: vec2<i32>,
    p0: vec3<f32>,
    n0: vec3<f32>,
) -> f32 {
    let ray_len = params.contact.x;
    let thickness = params.contact.y;
    let intensity = params.contact.z;
    let sun_raw = params.contact_sun_view.xyz;
    let sun_len_sq = dot(sun_raw, sun_raw);
    if sun_len_sq < 1e-8 {
        return 1.0;
    }
    let sun_dir = sun_raw * inverseSqrt(sun_len_sq);
    let has_normal = dot(n0, n0) >= 0.5;
    let ndl_fade = select(1.0, smoothstep(0.0, 0.1, dot(n0, sun_dir)), has_normal);
    if ndl_fade <= 0.001 {
        return 1.0;
    }
    let origin = select(p0, p0 + n0 * min(thickness * 0.1, 0.01), has_normal);
    let jitter = ign_noise(vec2<f32>(pixel) * 0.5 + vec2<f32>(3.7, 9.1));
    let min_dz = thickness * 0.05;
    let ray_vec = sun_dir * ray_len;
    let origin_z = -origin.z;
    let ray_dz = -ray_vec.z;
    var occ = 0.0;
    for (var i = 0u; i < 8u; i += 1u) {
        let frac = (f32(i) + 0.25 + 0.75 * jitter) * (1.0 / 8.0);
        let p_step = origin + ray_vec * frac;
        let proj = project_view_to_uv_ndcz(p_step);
        let uv = proj.xy;
        if uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || proj.z <= 0.0 || proj.z >= 1.0 {
            break;
        }
        let sample_px = clamp(
            vec2<i32>(floor(uv * vec2<f32>(full_dims))),
            vec2<i32>(0),
            full_dims - vec2<i32>(1),
        );
        if sample_px.x == pixel.x && sample_px.y == pixel.y {
            continue;
        }
        let ds = load_depth_4x(sample_px, full_dims);
        if ds >= 0.99998 {
            continue;
        }
        let step_z = origin_z + ray_dz * frac;
        let surf_z = depth_to_z_lin(ds);
        let dz = step_z - surf_z;
        if dz > min_dz && dz < thickness {
            let dist_fade = 1.0 - smoothstep(0.65, 1.0, frac);
            let edge_fade = smoothstep(
                0.0,
                0.05,
                min(min(uv.x, 1.0 - uv.x), min(uv.y, 1.0 - uv.y)),
            );
            let thick_fade = 1.0 - smoothstep(thickness * 0.6, thickness, dz);
            occ = max(occ, dist_fade * edge_fade * thick_fade);
            if occ >= 0.995 {
                break;
            }
        }
    }
    return clamp(1.0 - occ * intensity * ndl_fade, 0.0, 1.0);
}

fn bilateral_blur_lds_horizontal(lx: u32, ly: u32) -> f32 {
    let idx = ly * 16u + lx;
    let z0 = lds_z[idx];
    let ao0 = lds_ao[idx];
    if z0 < 0.0 {
        return ao0;
    }
    var ao_sum = ao0 * 2.0;
    var w_sum = 2.0;
    let ssao_on = params.ssao.w > 0.5 && params.ssao.z > 0.0;
    let sigma = bilateral_depth_sigma();
    for (var tap = -2; tap <= 2; tap += 1) {
        if tap == 0 || (!ssao_on && abs(tap) > 1) {
            continue;
        }
        let nx = i32(lx) + tap;
        let nidx = ly * 16u + u32(nx);
        let zn = lds_z[nidx];
        if zn < 0.0 {
            continue;
        }
        let delta = abs(zn - z0) / sigma;
        if delta >= 2.5 {
            continue;
        }
        let spatial = select(1.0, 0.5, abs(tap) > 1);
        let w = spatial * exp(-delta * delta);
        if w > 0.001 {
            ao_sum += lds_ao[nidx] * w;
            w_sum += w;
        }
    }
    return clamp(ao_sum / w_sum, 0.0, 1.0);
}

fn bilateral_blur_lds_vertical(lx: u32, ly: u32) -> f32 {
    let idx = ly * 16u + lx;
    let z0 = lds_z[idx];
    let ao0 = lds_ao_h[idx];
    if z0 < 0.0 {
        return ao0;
    }
    var ao_sum = ao0 * 2.0;
    var w_sum = 2.0;
    let ssao_on = params.ssao.w > 0.5 && params.ssao.z > 0.0;
    let sigma = bilateral_depth_sigma();
    for (var tap = -2; tap <= 2; tap += 1) {
        if tap == 0 || (!ssao_on && abs(tap) > 1) {
            continue;
        }
        let ny = i32(ly) + tap;
        let nidx = u32(ny) * 16u + lx;
        let zn = lds_z[nidx];
        if zn < 0.0 {
            continue;
        }
        let delta = abs(zn - z0) / sigma;
        if delta >= 2.5 {
            continue;
        }
        let spatial = select(1.0, 0.5, abs(tap) > 1);
        let w = spatial * exp(-delta * delta);
        if w > 0.001 {
            ao_sum += lds_ao_h[nidx] * w;
            w_sum += w;
        }
    }
    return clamp(ao_sum / w_sum, 0.0, 1.0);
}

@compute @workgroup_size(16, 16, 1)
fn uber_ssao_contact_blur_1x(
    @builtin(workgroup_id) wg_id: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(local_invocation_index) lidx: u32,
) {
    let full_dims = vec2<i32>(params.dims.xy);
    let half_dims = vec2<i32>(params.dims.zw);
    let hp = vec2<i32>(wg_id.xy * 12u) + vec2<i32>(lid.xy) - vec2<i32>(2, 2);

    var raw_ao = 1.0;
    var linear_z = -1.0;
    if full_dims.x > 1 && full_dims.y > 1 && hp.x >= 0 && hp.y >= 0 && hp.x < half_dims.x && hp.y < half_dims.y {
        let fp = clamp(hp * 2, vec2<i32>(0), full_dims - vec2<i32>(1));
        let d0 = load_depth_1x(fp, full_dims);
        if d0 < 0.99998 {
            let inv_dims = vec2<f32>(1.0) / vec2<f32>(full_dims);
            let z0 = depth_to_z_lin(d0);
            let p0 = reconstruct_view(fp, z0, inv_dims);
            let dr = load_depth_1x(fp + vec2<i32>(1, 0), full_dims);
            let dl = load_depth_1x(fp - vec2<i32>(1, 0), full_dims);
            let dd = load_depth_1x(fp + vec2<i32>(0, 1), full_dims);
            let du = load_depth_1x(fp - vec2<i32>(0, 1), full_dims);
            let n0 = compute_normal_from_neighbors(fp, inv_dims, d0, p0, dr, dl, dd, du);
            if params.ssao.w > 0.5 && params.ssao.z > 0.0 && dot(n0, n0) >= 0.5 {
                raw_ao = eval_ssao_1x(fp, full_dims, inv_dims, p0, n0, z0);
            }
            if params.contact.w > 0.5 && params.contact.z > 0.0 {
                raw_ao *= eval_contact_1x(fp, full_dims, p0, n0);
            }
            linear_z = max(z0, 0.0);
        }
    }
    lds_ao[lidx] = raw_ao;
    lds_z[lidx] = linear_z;
    workgroupBarrier();

    if lid.x >= 2u && lid.x < 14u {
        lds_ao_h[lidx] = bilateral_blur_lds_horizontal(lid.x, lid.y);
    } else {
        lds_ao_h[lidx] = raw_ao;
    }
    workgroupBarrier();

    if lid.x >= 2u && lid.x < 14u && lid.y >= 2u && lid.y < 14u {
        if hp.x >= 0 && hp.y >= 0 && hp.x < half_dims.x && hp.y < half_dims.y {
            if linear_z < 0.0 {
                textureStore(ssao_out, hp, vec4<f32>(1.0, 1.0, 1.0, 1.0));
            } else {
                let ao_final = bilateral_blur_lds_vertical(lid.x, lid.y);
                textureStore(ssao_out, hp, vec4<f32>(ao_final, pack_linear_depth(linear_z)));
            }
        }
    }
}

@compute @workgroup_size(16, 16, 1)
fn uber_ssao_contact_blur_4x(
    @builtin(workgroup_id) wg_id: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(local_invocation_index) lidx: u32,
) {
    let full_dims = vec2<i32>(params.dims.xy);
    let half_dims = vec2<i32>(params.dims.zw);
    let hp = vec2<i32>(wg_id.xy * 12u) + vec2<i32>(lid.xy) - vec2<i32>(2, 2);

    var raw_ao = 1.0;
    var linear_z = -1.0;
    if full_dims.x > 1 && full_dims.y > 1 && hp.x >= 0 && hp.y >= 0 && hp.x < half_dims.x && hp.y < half_dims.y {
        let fp = clamp(hp * 2, vec2<i32>(0), full_dims - vec2<i32>(1));
        let d0 = load_depth_4x(fp, full_dims);
        if d0 < 0.99998 {
            let inv_dims = vec2<f32>(1.0) / vec2<f32>(full_dims);
            let z0 = depth_to_z_lin(d0);
            let p0 = reconstruct_view(fp, z0, inv_dims);
            let dr = load_depth_4x(fp + vec2<i32>(1, 0), full_dims);
            let dl = load_depth_4x(fp - vec2<i32>(1, 0), full_dims);
            let dd = load_depth_4x(fp + vec2<i32>(0, 1), full_dims);
            let du = load_depth_4x(fp - vec2<i32>(0, 1), full_dims);
            let n0 = compute_normal_from_neighbors(fp, inv_dims, d0, p0, dr, dl, dd, du);
            if params.ssao.w > 0.5 && params.ssao.z > 0.0 && dot(n0, n0) >= 0.5 {
                raw_ao = eval_ssao_4x(fp, full_dims, inv_dims, p0, n0, z0);
            }
            if params.contact.w > 0.5 && params.contact.z > 0.0 {
                raw_ao *= eval_contact_4x(fp, full_dims, p0, n0);
            }
            linear_z = max(z0, 0.0);
        }
    }
    lds_ao[lidx] = raw_ao;
    lds_z[lidx] = linear_z;
    workgroupBarrier();

    if lid.x >= 2u && lid.x < 14u {
        lds_ao_h[lidx] = bilateral_blur_lds_horizontal(lid.x, lid.y);
    } else {
        lds_ao_h[lidx] = raw_ao;
    }
    workgroupBarrier();

    if lid.x >= 2u && lid.x < 14u && lid.y >= 2u && lid.y < 14u {
        if hp.x >= 0 && hp.y >= 0 && hp.x < half_dims.x && hp.y < half_dims.y {
            if linear_z < 0.0 {
                textureStore(ssao_out, hp, vec4<f32>(1.0, 1.0, 1.0, 1.0));
            } else {
                let ao_final = bilateral_blur_lds_vertical(lid.x, lid.y);
                textureStore(ssao_out, hp, vec4<f32>(ao_final, pack_linear_depth(linear_z)));
            }
        }
    }
}
