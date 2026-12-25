// Bloom, exposure and tone mapping, LUT grading and FXAA. Assembled after fullscreen.wgsl.
@group(0) @binding(0) var source_image: texture_2d<f32>;
@group(0) @binding(1) var bloom_image: texture_2d<f32>;
struct ToneSettings {
    tone: vec4<f32>, // exposure, contrast, saturation, mode (0 aces, 1 none, 2 agx, 3 reinhard)
    tint: vec4<f32>, // rgb tint, post.bloom.knee (0..1)
    bloom: vec4<f32>, // threshold, strength, radius, enabled
    lut: vec4<f32>, // size, 1 for linear filtering, 0 one strip / 1 dither / 2 mix, blend
    view: vec4<f32>, // overscan in internal pixels, grain time seconds, ssao px/m scale, ssao perspective flag
    feel: vec4<f32>, // vignette, chromatic_aberration, film_grain, crt_scanlines
    ssao: vec4<f32>, // radius, bias, intensity, enabled
    ssao_eye: vec4<f32>, // eye.xyz, post.sharpen (CAS-lite strength 0..1)
    ssao_forward: vec4<f32>, // forward.xyz, post.dither (1.0 enabled, 0.0 off)
    ssao_inv_vp: mat4x4<f32>,
    dof: vec4<f32>, // focus_distance, focus_range, max_blur, enabled
    contact: vec4<f32>, // length, thickness, intensity, enabled
    contact_sun: vec4<f32>, // sun_dir.xyz pointing toward sun, direct surface sRGB encode mode (0 off, 1 tone, 2 fxaa)
    ssao_vp: mat4x4<f32>, // view-projection matrix for contact shadow raymarching
};
@group(0) @binding(2) var<uniform> settings: ToneSettings;
@group(0) @binding(3) var depth_image: texture_2d<f32>;
@group(0) @binding(4) var ssao_image: texture_2d<f32>;
// ENGINE_POST_SAMPLER_BINDING
// LUT strips (N*N by N, texel x = b*N + r, y = g, row 0 at the top), read as raw bytes.
// The second strip is the first when the grade has none.
@group(1) @binding(0) var lut_a: texture_2d<f32>;
@group(1) @binding(1) var lut_b: texture_2d<f32>;
fn sample_post(image: texture_2d<f32>, uv: vec2<f32>) -> vec4<f32> {
    return sample_image(image, uv);
}
// The 4x4 Bayer matrix 0 8 2 10 / 12 4 14 6 / 3 11 1 9 / 15 7 13 5.
fn bayer(cell: vec2<u32>) -> f32 {
    let x = cell.x ^ cell.y;
    return f32(((x & 1u) << 3u) | ((cell.y & 1u) << 2u) | (((x >> 1u) & 1u) << 1u) | ((cell.y >> 1u) & 1u));
}
// Jorge Jimenez Interleaved Gradient Noise for blue-noise SSAO spiral rotation and 8-bit sRGB debanding.
fn ign_noise(pixel: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(pixel, vec2<f32>(0.06711056, 0.00583715))));
}
fn unpack_depth(pixel: vec2<i32>, dims: vec2<i32>) -> f32 {
    let p = clamp(pixel, vec2<i32>(0), dims - vec2<i32>(1));
    let packed = textureLoad(depth_image, p, 0).rgb;
    return dot(packed, vec3<f32>(65536.0, 256.0, 1.0)) * (255.0 / 16777215.0);
}
fn reconstruct_world(pixel: vec2<i32>, depth: f32, inv_dims: vec2<f32>) -> vec3<f32> {
    let uv = (vec2<f32>(pixel) + vec2<f32>(0.5)) * inv_dims;
    let ndc = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    let h = settings.ssao_inv_vp * ndc;
    return h.xyz / select(h.w, 1.0, abs(h.w) < 1e-6);
}
fn reconstruct_normal(
    pixel: vec2<i32>,
    dims: vec2<i32>,
    inv_dims: vec2<f32>,
    d0: f32,
    p0: vec3<f32>,
    forward: vec3<f32>,
) -> vec3<f32> {
    let dr = unpack_depth(pixel + vec2<i32>(1, 0), dims);
    let dl = unpack_depth(pixel - vec2<i32>(1, 0), dims);
    let dd = unpack_depth(pixel + vec2<i32>(0, 1), dims);
    let du = unpack_depth(pixel - vec2<i32>(0, 1), dims);
    let dx = select(
        p0 - reconstruct_world(pixel - vec2<i32>(1, 0), dl, inv_dims),
        reconstruct_world(pixel + vec2<i32>(1, 0), dr, inv_dims) - p0,
        abs(dr - d0) < abs(dl - d0),
    );
    let dy = select(
        p0 - reconstruct_world(pixel - vec2<i32>(0, 1), du, inv_dims),
        reconstruct_world(pixel + vec2<i32>(0, 1), dd, inv_dims) - p0,
        abs(dd - d0) < abs(du - d0),
    );
    let raw_n = cross(dy, dx);
    let n_len_sq = dot(raw_n, raw_n);
    if n_len_sq < 1e-12 {
        return vec3<f32>(0.0);
    }
    var n0 = raw_n * inverseSqrt(n_len_sq);
    if dot(n0, forward) > 0.0 {
        n0 = -n0;
    }
    return n0;
}
fn sample_ssao_raw(
    pixel: vec2<i32>,
    dims: vec2<i32>,
    inv_dims: vec2<f32>,
    p0: vec3<f32>,
    n0: vec3<f32>,
    forward: vec3<f32>,
) -> f32 {
    let radius = settings.ssao.x;
    let bias = settings.ssao.y;
    let intensity = settings.ssao.z;
    let cam_depth = select(1.0, max(dot(p0 - settings.ssao_eye.xyz, forward), 0.1), settings.view.w > 0.5);
    let screen_r = clamp(radius * settings.view.z / cam_depth, 3.0, 36.0);
    let angle0 = ign_noise(vec2<f32>(pixel)) * 6.2831853;
    var occ = 0.0;
    for (var i = 0u; i < 6u; i += 1u) {
        let frac = (f32(i) + 0.5) * (1.0 / 6.0);
        let theta = angle0 + f32(i) * 2.3999632;
        let step_px = vec2<f32>(cos(theta), sin(theta)) * (screen_r * (0.25 + 0.75 * frac));
        let sp = clamp(pixel + vec2<i32>(round(step_px)), vec2<i32>(0), dims - vec2<i32>(1));
        if sp.x == pixel.x && sp.y == pixel.y {
            continue;
        }
        let ds = unpack_depth(sp, dims);
        if ds >= 0.99998 {
            continue;
        }
        let ps = reconstruct_world(sp, ds, inv_dims);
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
fn sample_contact_shadow(
    pixel: vec2<i32>,
    dims: vec2<i32>,
    inv_dims: vec2<f32>,
    p0: vec3<f32>,
    n0: vec3<f32>,
    forward: vec3<f32>,
) -> f32 {
    let ray_len = settings.contact.x;
    let thickness = settings.contact.y;
    let intensity = settings.contact.z;
    let sun_raw = settings.contact_sun.xyz;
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
    // Use half-res pixel coordinates for IGN blue-noise decorrelation across adjacent half-res taps.
    let jitter = ign_noise(vec2<f32>(pixel) * 0.5 + vec2<f32>(3.7, 9.1));
    let min_dz = thickness * 0.05;
    let ray_vec = sun_dir * ray_len;
    let clip_start = settings.ssao_vp * vec4<f32>(origin, 1.0);
    let clip_delta = settings.ssao_vp * vec4<f32>(ray_vec, 0.0);
    let origin_z = dot(origin - settings.ssao_eye.xyz, forward);
    let ray_dz = dot(ray_vec, forward);
    var occ = 0.0;
    for (var i = 0u; i < 8u; i += 1u) {
        let frac = (f32(i) + 0.25 + 0.75 * jitter) * (1.0 / 8.0);
        let clip = clip_start + clip_delta * frac;
        if clip.w <= 1e-5 {
            break;
        }
        let ndc = clip.xyz / clip.w;
        let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
        if uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || ndc.z <= 0.0 || ndc.z >= 1.0 {
            break;
        }
        let sample_px = clamp(
            vec2<i32>(floor(uv * vec2<f32>(dims))),
            vec2<i32>(0),
            dims - vec2<i32>(1),
        );
        if sample_px.x == pixel.x && sample_px.y == pixel.y {
            continue;
        }
        let ds = unpack_depth(sample_px, dims);
        if ds >= 0.99998 {
            continue;
        }
        let ps = reconstruct_world(sample_px, ds, inv_dims);
        let step_z = origin_z + ray_dz * frac;
        let surf_z = dot(ps - settings.ssao_eye.xyz, forward);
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
fn bilateral_depth_sigma() -> f32 {
    let ssao_on = settings.ssao.w > 0.5 && settings.ssao.z > 0.0;
    let contact_on = settings.contact.w > 0.5 && settings.contact.z > 0.0;
    let ssao_sigma = max(settings.ssao.x * 0.2, 0.04);
    let contact_sigma = clamp(
        min(settings.contact.x * 0.15, settings.contact.y * 0.85),
        0.02,
        0.12,
    );
    if ssao_on && contact_on {
        return min(ssao_sigma, max(settings.contact.y * 1.25, 0.04));
    }
    if contact_on {
        return contact_sigma;
    }
    return ssao_sigma;
}
fn unpack_packed_depth(packed: vec3<f32>) -> f32 {
    return dot(packed, vec3<f32>(65536.0, 256.0, 1.0)) * (255.0 / 16777215.0);
}
// Pack non-negative linear view-space depth into 24-bit RGB (`gba` of `ssao_a`/`ssao_b`)
// via rational compression u = z / (z + 64.0) so near and far distances both retain
// sub-millimetre precision without saturating; u == 1.0 is the sky/background sentinel.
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
fn unpack_linear_depth(packed: vec3<f32>) -> f32 {
    let u = dot(packed, vec3<f32>(65536.0, 256.0, 1.0)) * (255.0 / 16777215.0);
    if u >= 0.99995 {
        return -1.0;
    }
    return 64.0 * u / max(1.0 - u, 1e-5);
}
@fragment fn ssao_raw_fragment(input: FullscreenOutput) -> @location(0) vec4<f32> {
    let full_dims = vec2<i32>(textureDimensions(depth_image, 0));
    let half_pixel = vec2<i32>(floor(input.position.xy));
    if full_dims.x <= 1 || full_dims.y <= 1 {
        return vec4<f32>(1.0, 1.0, 1.0, 1.0);
    }
    let fp = clamp(half_pixel * 2, vec2<i32>(0), full_dims - vec2<i32>(1));
    let packed = textureLoad(depth_image, fp, 0).rgb;
    let d0 = unpack_packed_depth(packed);
    if d0 >= 0.99998 {
        return vec4<f32>(1.0, 1.0, 1.0, 1.0);
    }
    let inv_dims = vec2<f32>(1.0) / vec2<f32>(full_dims);
    let forward = settings.ssao_forward.xyz;
    let p0 = reconstruct_world(fp, d0, inv_dims);
    let n0 = reconstruct_normal(fp, full_dims, inv_dims, d0, p0, forward);
    var ao = 1.0;
    if settings.ssao.w > 0.5 && settings.ssao.z > 0.0 && dot(n0, n0) >= 0.5 {
        ao = sample_ssao_raw(fp, full_dims, inv_dims, p0, n0, forward);
    }
    if settings.contact.w > 0.5 && settings.contact.z > 0.0 {
        ao *= sample_contact_shadow(fp, full_dims, inv_dims, p0, n0, forward);
    }
    let linear_z = max(dot(p0 - settings.ssao_eye.xyz, forward), 0.0);
    return vec4<f32>(ao, pack_linear_depth(linear_z));
}
fn ssao_bilateral_blur(half_pixel: vec2<i32>, axis: vec2<i32>) -> vec4<f32> {
    let half_dims = vec2<i32>(textureDimensions(source_image, 0));
    let clamped_hp = clamp(half_pixel, vec2<i32>(0), max(half_dims - vec2<i32>(1), vec2<i32>(0)));
    let center = textureLoad(source_image, clamped_hp, 0);
    let z0 = unpack_linear_depth(center.gba);
    if z0 < 0.0 {
        return center;
    }
    var ao_sum = center.r * 2.0;
    var w_sum = 2.0;
    let ssao_on = settings.ssao.w > 0.5 && settings.ssao.z > 0.0;
    let sigma = bilateral_depth_sigma();
    for (var tap = -2; tap <= 2; tap += 1) {
        if tap == 0 || (!ssao_on && abs(tap) > 1) {
            continue;
        }
        let np = clamped_hp + axis * tap;
        if np.x < 0 || np.y < 0 || np.x >= half_dims.x || np.y >= half_dims.y {
            continue;
        }
        let neighbor = textureLoad(source_image, np, 0);
        let zn = unpack_linear_depth(neighbor.gba);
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
            ao_sum += neighbor.r * w;
            w_sum += w;
        }
    }
    return vec4<f32>(clamp(ao_sum / w_sum, 0.0, 1.0), center.gba);
}
@fragment fn ssao_blur_horizontal(input: FullscreenOutput) -> @location(0) vec4<f32> {
    return ssao_bilateral_blur(vec2<i32>(floor(input.position.xy)), vec2<i32>(1, 0));
}
@fragment fn ssao_blur_vertical(input: FullscreenOutput) -> @location(0) vec4<f32> {
    return ssao_bilateral_blur(vec2<i32>(floor(input.position.xy)), vec2<i32>(0, 1));
}
fn sample_ssao_upsample(pixel: vec2<i32>) -> f32 {
    let full_dims = vec2<i32>(textureDimensions(depth_image, 0));
    let half_dims = vec2<i32>(textureDimensions(ssao_image, 0));
    if full_dims.x <= 1 || full_dims.y <= 1 || half_dims.x < 1 || half_dims.y < 1 {
        return 1.0;
    }
    let d0 = unpack_depth(pixel, full_dims);
    if d0 >= 0.99998 {
        return 1.0;
    }
    let inv_dims = vec2<f32>(1.0) / vec2<f32>(full_dims);
    let forward = settings.ssao_forward.xyz;
    let p0 = reconstruct_world(pixel, d0, inv_dims);
    let z0 = max(dot(p0 - settings.ssao_eye.xyz, forward), 0.0);
    let sigma = bilateral_depth_sigma();
    let hpos = vec2<f32>(pixel) * 0.5;
    let base = vec2<i32>(floor(hpos));
    let frac = hpos - vec2<f32>(base);
    let offsets = array<vec2<i32>, 4>(
        vec2<i32>(0, 0),
        vec2<i32>(1, 0),
        vec2<i32>(0, 1),
        vec2<i32>(1, 1),
    );
    let bilerp = array<f32, 4>(
        (1.0 - frac.x) * (1.0 - frac.y),
        frac.x * (1.0 - frac.y),
        (1.0 - frac.x) * frac.y,
        frac.x * frac.y,
    );
    var ao_sum = 0.0;
    var w_sum = 0.0;
    var best_delta = 1e20;
    var best_ao = 1.0;
    for (var i = 0u; i < 4u; i += 1u) {
        let hp = clamp(base + offsets[i], vec2<i32>(0), half_dims - vec2<i32>(1));
        let sample = textureLoad(ssao_image, hp, 0);
        let zs = unpack_linear_depth(sample.gba);
        if zs < 0.0 {
            continue;
        }
        let delta = abs(zs - z0) / sigma;
        if delta < best_delta {
            best_delta = delta;
            best_ao = sample.r;
        }
        if delta < 2.5 {
            let w = max(bilerp[i], 0.001) * exp(-delta * delta);
            ao_sum += sample.r * w;
            w_sum += w;
        }
    }
    if w_sum > 0.0001 {
        return clamp(ao_sum / w_sum, 0.0, 1.0);
    }
    if best_delta < 1e19 {
        return best_ao;
    }
    return 1.0;
}
fn source(uv: vec2<f32>) -> vec3<f32> { return sample_post(source_image, uv).rgb; }
fn dof_cam_depth(pixel: vec2<i32>, dims: vec2<i32>, inv_dims: vec2<f32>) -> f32 {
    let d = unpack_depth(pixel, dims);
    if d >= 0.99998 {
        return 1e6;
    }
    let p = reconstruct_world(pixel, d, inv_dims);
    return max(dot(p - settings.ssao_eye.xyz, settings.ssao_forward.xyz), 0.01);
}
fn dof_coc(cam_depth: f32) -> f32 {
    let focus_dist = settings.dof.x;
    let focus_range = max(settings.dof.y, 0.1);
    let max_blur = settings.dof.z;
    let delta = abs(cam_depth - focus_dist) - focus_range * 0.5;
    return clamp(delta / focus_range, 0.0, 1.0) * max_blur;
}
fn sample_bokeh_dof(pixel: vec2<i32>, uv: vec2<f32>, center_color: vec3<f32>) -> vec3<f32> {
    let depth_dims = vec2<i32>(textureDimensions(depth_image, 0));
    let src_dims = vec2<i32>(textureDimensions(source_image, 0));
    if depth_dims.x <= 1 || depth_dims.y <= 1 || src_dims.x <= 1 || src_dims.y <= 1 {
        return center_color;
    }
    let inv_depth_dims = vec2<f32>(1.0) / vec2<f32>(depth_dims);
    let inv_src_dims = vec2<f32>(1.0) / vec2<f32>(src_dims);
    let center_px = clamp(
        vec2<i32>(floor(uv * vec2<f32>(depth_dims))),
        vec2<i32>(0),
        depth_dims - vec2<i32>(1),
    );
    let center_depth = dof_cam_depth(center_px, depth_dims, inv_depth_dims);
    let center_coc = dof_coc(center_depth);
    if center_coc <= 0.25 {
        return center_color;
    }
    let angle0 = ign_noise(vec2<f32>(pixel)) * 6.2831853;
    var accum = center_color;
    var w_sum = 1.0;
    for (var i = 0u; i < 12u; i += 1u) {
        let r_norm = sqrt((f32(i) + 0.5) * (1.0 / 12.0));
        let theta = angle0 + f32(i) * 2.3999632;
        let r_px = r_norm * center_coc;
        let offset_px = vec2<f32>(cos(theta), sin(theta)) * r_px;
        let tap_uv = clamp(uv + offset_px * inv_src_dims, vec2<f32>(0.0), vec2<f32>(1.0));
        let tap_px = clamp(
            vec2<i32>(floor(tap_uv * vec2<f32>(depth_dims))),
            vec2<i32>(0),
            depth_dims - vec2<i32>(1),
        );
        let tap_depth = dof_cam_depth(tap_px, depth_dims, inv_depth_dims);
        let tap_coc = dof_coc(tap_depth);
        var w = 1.0;
        if tap_depth < center_depth - 0.05 {
            w = clamp(tap_coc / max(r_px, 0.5), 0.0, 1.0);
        }
        if w > 0.001 {
            accum += sample_post(source_image, tap_uv).rgb * w;
            w_sum += w;
        }
    }
    return accum / w_sum;
}
fn cas_tap(pixel: vec2<i32>, dims: vec2<i32>) -> vec3<f32> {
    let p = clamp(pixel, vec2<i32>(0), dims - vec2<i32>(1));
    return finite_texel(textureLoad(source_image, p, 0)).rgb;
}
fn cas_sharpen(pixel: vec2<i32>, strength: f32) -> vec3<f32> {
    let dims = vec2<i32>(textureDimensions(source_image, 0));
    if dims.x <= 1 || dims.y <= 1 {
        return cas_tap(pixel, max(dims, vec2<i32>(1)));
    }
    let e = cas_tap(pixel, dims);
    let b = cas_tap(pixel + vec2<i32>(0, -1), dims);
    let d = cas_tap(pixel + vec2<i32>(-1, 0), dims);
    let f = cas_tap(pixel + vec2<i32>(1, 0), dims);
    let h = cas_tap(pixel + vec2<i32>(0, 1), dims);
    // Compress HDR linear taps into [0, 1) for contrast-adaptive local range weighting.
    let be = e / (vec3<f32>(1.0) + e);
    let bb = b / (vec3<f32>(1.0) + b);
    let bd = d / (vec3<f32>(1.0) + d);
    let bf = f / (vec3<f32>(1.0) + f);
    let bh = h / (vec3<f32>(1.0) + h);
    let mn = min(min(min(bb, bd), min(bf, bh)), be);
    let mx = max(max(max(bb, bd), max(bf, bh)), be);
    let d_min = min(mn, vec3<f32>(1.0) - mx);
    let amp = sqrt(clamp(
        d_min / max(mx, vec3<f32>(1e-5)),
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    ));
    let w = amp * (-0.20 * clamp(strength, 0.0, 1.0));
    let denom = max(vec3<f32>(1.0) + 4.0 * w, vec3<f32>(0.2));
    let sharpened = ((b + d + f + h) * w + e) / denom;
    let flat = (mx - mn) < vec3<f32>(1e-5);
    return select(
        clamp(sharpened, vec3<f32>(0.0), vec3<f32>(65504.0)),
        e,
        flat,
    );
}
fn aces(color: vec3<f32>) -> vec3<f32> {
    let finite = finite_texel(vec4(color,1.)).rgb;
    return clamp((finite*(2.51*finite+vec3(0.03)))/(finite*(2.43*finite+vec3(0.59))+vec3(0.14)),vec3(0.),vec3(1.));
}
fn agx_default_contrast_approx(x: vec3<f32>) -> vec3<f32> {
    let x2 = x * x;
    let x4 = x2 * x2;
    return 15.5 * x4 * x2
        - 40.14 * x4 * x
        + 31.96 * x4
        - 6.868 * x2 * x
        + 0.4298 * x2
        + 0.1191 * x
        - 0.00232;
}
fn agx(color: vec3<f32>) -> vec3<f32> {
    let agx_inset = mat3x3<f32>(
        vec3<f32>(0.842479062253094, 0.0423282422610123, 0.0423756549057051),
        vec3<f32>(0.0784335999999992, 0.878468636469772, 0.0784336),
        vec3<f32>(0.0792237451477643, 0.0791661274605434, 0.879142973793104),
    );
    let agx_outset = mat3x3<f32>(
        vec3<f32>(1.19687900512017, -0.0528968517574562, -0.0529716355144438),
        vec3<f32>(-0.0980208811401368, 1.15190312990417, -0.0980434501171241),
        vec3<f32>(-0.0990297440797205, -0.0989611768448433, 1.15107367264116),
    );
    let finite = max(finite_texel(vec4(color, 1.0)).rgb, vec3<f32>(0.0));
    var val = agx_inset * finite;
    let min_ev = -12.47393;
    let max_ev = 4.026069;
    val = clamp(log2(max(val, vec3<f32>(1e-10))), vec3<f32>(min_ev), vec3<f32>(max_ev));
    val = (val - vec3<f32>(min_ev)) * (1.0 / (max_ev - min_ev));
    val = agx_default_contrast_approx(val);
    val = clamp(agx_outset * val, vec3<f32>(0.0), vec3<f32>(1.0));
    // AgX contrast curve outputs 2.2-encoded display values; return linear for the sRGB target.
    return pow(val, vec3<f32>(2.2));
}
fn reinhard(color: vec3<f32>) -> vec3<f32> {
    let finite = max(finite_texel(vec4(color, 1.0)).rgb, vec3<f32>(0.0));
    return finite / (vec3<f32>(1.0) + finite);
}
@fragment fn bloom_extract(input: FullscreenOutput) -> @location(0) vec4<f32> {
    let knee = settings.tint.w;
    if knee > 0.0 {
        let c = max(finite_texel(vec4(source(input.uv), 1.0)).rgb, vec3<f32>(0.0));
        let threshold = settings.bloom.x;
        let k = threshold * clamp(knee, 0.0, 1.0);
        if k > 0.0 {
            let br = max(c.r, max(c.g, c.b));
            let soft = clamp(br - threshold + k, 0.0, 2.0 * k);
            let contrib = max((soft * soft) / (4.0 * k + 1e-5), br - threshold) / max(br, 1e-5);
            return vec4(c * contrib, 1.0);
        }
        return vec4(max(c - vec3<f32>(threshold), vec3<f32>(0.0)), 1.0);
    }
    return vec4(max(source(input.uv)-vec3(settings.bloom.x),vec3(0.)),1.);
}
fn blur(uv: vec2<f32>, direction: vec2<f32>) -> vec4<f32> {
    let texel = direction * settings.bloom.z / vec2<f32>(textureDimensions(source_image,0));
    var color = source(uv)*0.227027;
    color += (source(uv+texel)+source(uv-texel))*0.194595;
    color += (source(uv+texel*2.)+source(uv-texel*2.))*0.121622;
    color += (source(uv+texel*3.)+source(uv-texel*3.))*0.054054;
    color += (source(uv+texel*4.)+source(uv-texel*4.))*0.016216;
    return vec4(color,1.);
}
@fragment fn bloom_horizontal(input: FullscreenOutput) -> @location(0) vec4<f32> {
    return blur(input.uv,vec2(1.,0.));
}
@fragment fn bloom_vertical(input: FullscreenOutput) -> @location(0) vec4<f32> {
    return blur(input.uv,vec2(0.,1.));
}
fn tone_map_color(input: FullscreenOutput) -> vec3<f32> {
    let pixel = vec2<i32>(floor(input.position.xy));
    let src_dims = vec2<i32>(textureDimensions(source_image, 0));
    let clamped_px = clamp(pixel, vec2<i32>(0), max(src_dims - vec2<i32>(1), vec2<i32>(0)));
    var color = finite_texel(textureLoad(source_image, clamped_px, 0)).rgb;
    if settings.ssao_eye.w > 0.0 {
        color = cas_sharpen(pixel, settings.ssao_eye.w);
    }
    if settings.dof.w > 0.5 && settings.dof.z > 0.0 {
        color = sample_bokeh_dof(pixel, input.uv, color);
    }
    if (settings.ssao.w > 0.5 && settings.ssao.z > 0.0)
        || (settings.contact.w > 0.5 && settings.contact.z > 0.0)
    {
        color *= sample_ssao_upsample(pixel);
    }
    if settings.feel.y > 0.0 {
        let centered = input.uv - vec2(0.5);
        let radial = length(centered);
        let shift = centered * (settings.feel.y * 0.024 * radial);
        let r = sample_post(source_image, clamp(input.uv + shift, vec2(0.0), vec2(1.0))).r;
        let b = sample_post(source_image, clamp(input.uv - shift, vec2(0.0), vec2(1.0))).b;
        color = vec3(r, color.g, b);
    }
    if settings.bloom.w > 0.5 {
        color += sample_post(bloom_image, input.uv).rgb * settings.bloom.y;
    }
    let exposed = color * settings.tone.x;
    if settings.tone.w > 2.5 {
        color = reinhard(exposed);
    } else if settings.tone.w > 1.5 {
        color = agx(exposed);
    } else if settings.tone.w > 0.5 {
        // tone_mapping none: no curve; the final clamp is the only limit.
        color = finite_texel(vec4(exposed,1.)).rgb;
    } else {
        color = aces(max(exposed,vec3(0.)));
    }
    if settings.tone.z != 1.0 {
        color = mix(vec3(luma(color)),color,settings.tone.z);
    }
    if settings.tone.y != 1.0 {
        color = (color-vec3(0.5))*settings.tone.y+vec3(0.5);
    }
    color = clamp(color*settings.tint.rgb,vec3(0.),vec3(1.));
    if settings.feel.x > 0.0 {
        let d = length((input.uv - vec2(0.5)) * vec2(2.0));
        let vig = 1.0 - settings.feel.x * smoothstep(0.35, 1.4142135, d);
        color *= clamp(vig, 0.0, 1.0);
    }
    if settings.feel.w > 0.0 {
        let row = floor(input.position.y);
        let band = row - floor(row * 0.5) * 2.0;
        color *= 1.0 - settings.feel.w * 0.55 * band;
    }
    if settings.feel.z > 0.0 {
        let phase = vec2(
            fract(settings.view.y * 0.61803399) * 1024.0,
            fract(settings.view.y * 0.38196601) * 1024.0,
        );
        let seed = floor(input.position.xy) + phase;
        var q = fract(seed * vec2(123.34, 456.21));
        q += vec2(dot(q, q + vec2(45.32)));
        let n = fract(q.x * q.y) * 2.0 - 1.0;
        color = clamp(color + vec3(n * settings.feel.z * 0.14), vec3(0.0), vec3(1.0));
    }
    if settings.ssao_forward.w > 0.5 {
        let pos = floor(input.position.xy);
        let n1 = ign_noise(pos);
        let n2 = ign_noise(pos + vec2<f32>(17.0, 31.0));
        let tri = (n1 + n2) - 1.0;
        let dithered = clamp(
            srgb_encode(color) + vec3<f32>(tri / 255.0),
            vec3<f32>(0.0),
            vec3<f32>(1.0),
        );
        color = srgb_decode(dithered);
    }
    return color;
}
@fragment fn tone_fragment(input: FullscreenOutput) -> @location(0) vec4<f32> {
    var color = tone_map_color(input);
    if settings.contact_sun.w > 0.5 && settings.contact_sun.w < 1.5 {
        color = srgb_encode(color);
    }
    return vec4(color, 1.);
}
fn srgb_encode(color: vec3<f32>) -> vec3<f32> {
    let value = clamp(color,vec3(0.),vec3(1.));
    return select(value*12.92,1.055*pow(value,vec3(1./2.4))-vec3(0.055),value>vec3(0.0031308));
}
fn srgb_decode(color: vec3<f32>) -> vec3<f32> {
    return select(color/12.92,pow((color+vec3(0.055))/1.055,vec3(2.4)),color>vec3(0.04045));
}
fn lut_texel(lut: texture_2d<f32>, size: i32, index: vec3<i32>) -> vec3<f32> {
    return textureLoad(lut,vec2<i32>(index.z*size+index.x,index.y),0).rgb;
}
// `color` is sRGB-encoded in 0..1; the result is the strip's encoded colour.
fn lut_lookup(lut: texture_2d<f32>, color: vec3<f32>) -> vec3<f32> {
    let size = i32(settings.lut.x);
    let top = vec3<i32>(size-1);
    let position = color*f32(size-1);
    if settings.lut.y > 0.5 {
        let base = floor(position);
        let weight = position-base;
        let low = min(vec3<i32>(base),top);
        let high = min(low+vec3<i32>(1),top);
        let c000 = lut_texel(lut,size,vec3(low.x,low.y,low.z));
        let c100 = lut_texel(lut,size,vec3(high.x,low.y,low.z));
        let c010 = lut_texel(lut,size,vec3(low.x,high.y,low.z));
        let c110 = lut_texel(lut,size,vec3(high.x,high.y,low.z));
        let c001 = lut_texel(lut,size,vec3(low.x,low.y,high.z));
        let c101 = lut_texel(lut,size,vec3(high.x,low.y,high.z));
        let c011 = lut_texel(lut,size,vec3(low.x,high.y,high.z));
        let c111 = lut_texel(lut,size,vec3(high.x,high.y,high.z));
        let near = mix(mix(c000,c100,weight.x),mix(c010,c110,weight.x),weight.y);
        let far = mix(mix(c001,c101,weight.x),mix(c011,c111,weight.x),weight.y);
        return mix(near,far,weight.z);
    }
    return lut_texel(lut,size,min(vec3<i32>(floor(position+vec3(0.5))),top));
}
// Fused tone mapping + LUT grading in a single pass. Quantizes to 8-bit sRGB before
// indexing the cube and rounds the graded output to a byte so an identity strip returns
// exact bytes and matches the legacy two-pass pipeline bit-for-bit.
@fragment fn tone_graded_fragment(input: FullscreenOutput) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(floor(input.position.xy));
    let linear = tone_map_color(input);
    let color = floor(srgb_encode(linear)*255.+vec3(0.5))/255.;
    var graded: vec3<f32>;
    if settings.lut.z > 1.5 {
        graded = mix(lut_lookup(lut_a,color),lut_lookup(lut_b,color),settings.lut.w);
    } else if settings.lut.z > 0.5 {
        // Internal-image coordinates, so overscan does not move the pattern.
        let cell = bitcast<vec2<u32>>(pixel-vec2<i32>(i32(settings.view.x))) & vec2<u32>(3u);
        if (bayer(cell)+0.5)/16. < settings.lut.w {
            graded = lut_lookup(lut_b,color);
        } else {
            graded = lut_lookup(lut_a,color);
        }
    } else {
        graded = lut_lookup(lut_a,color);
    }
    let quantized = floor(graded*255.+vec3(0.5))/255.;
    if settings.contact_sun.w > 0.5 && settings.contact_sun.w < 1.5 {
        return vec4(quantized, 1.);
    }
    // Round to the byte here: a hardware sRGB write of a fractional dark value may
    // truncate, and the grade's result is a byte by definition.
    return vec4(srgb_decode(quantized), 1.);
}
@fragment fn fxaa_fragment(input: FullscreenOutput) -> @location(0) vec4<f32> {
    let texel = 1. / vec2<f32>(textureDimensions(source_image,0));
    let center = source(input.uv);
    let nw = luma(source(input.uv+vec2(-1.,-1.)*texel));
    let ne = luma(source(input.uv+vec2(1.,-1.)*texel));
    let sw = luma(source(input.uv+vec2(-1.,1.)*texel));
    let se = luma(source(input.uv+vec2(1.,1.)*texel));
    let middle = luma(center);
    let low = min(middle,min(min(nw,ne),min(sw,se)));
    let high = max(middle,max(max(nw,ne),max(sw,se)));
    var result: vec3<f32>;
    if high-low < max(0.0312,high*0.125) {
        result = center;
    } else {
        var direction = vec2(-((nw+ne)-(sw+se)),(nw+sw)-(ne+se));
        let reduce = max((nw+ne+sw+se)*0.03125,0.0078125);
        direction = clamp(direction/(min(abs(direction.x),abs(direction.y))+reduce),vec2(-8.),vec2(8.))*texel;
        let a = (source(input.uv+direction*(-1./6.))+source(input.uv+direction*(1./6.)))*0.5;
        let b = a*0.5+(source(input.uv-direction*0.5)+source(input.uv+direction*0.5))*0.25;
        let brightness = luma(b);
        result = select(b,a,brightness<low || brightness>high);
    }
    if settings.contact_sun.w > 1.5 {
        result = srgb_encode(result);
    }
    return vec4(result,1.);
}
