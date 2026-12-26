// Fused Tone Mapping + Hardware 3D LUT + LDS FXAA Compute Shader (Native / WebGPU).
//
// Entry points:
// - `tone_only_compute` (@workgroup_size(16, 16, 1)): 16x16 output per workgroup, no LUT, no FXAA.
// - `tone_graded_compute` (@workgroup_size(16, 16, 1)): 16x16 output per workgroup, hardware texture_3d LUT.
// - `tone_fxaa_compute` (@workgroup_size(16, 16, 1)): 8x8 output core + 4-pixel LDS apron fusing
//   Tone Mapping + FXAA in one dispatch with zero VRAM round-trip.
// - `tone_graded_fxaa_compute` (@workgroup_size(16, 16, 1)): 8x8 output core + 4-pixel LDS apron
//   fusing Tone Mapping + Hardware texture_3d LUT + FXAA in one dispatch.

struct ToneSettings {
    tone: vec4<f32>,
    tint: vec4<f32>,
    bloom: vec4<f32>,
    lut: vec4<f32>,
    view: vec4<f32>,
    feel: vec4<f32>,
    ssao: vec4<f32>,
    ssao_eye: vec4<f32>,
    ssao_forward: vec4<f32>,
    ssao_inv_vp: mat4x4<f32>,
    dof: vec4<f32>,
    contact: vec4<f32>,
    contact_sun: vec4<f32>,
    ssao_vp: mat4x4<f32>,
};

@group(0) @binding(0) var source_image: texture_2d<f32>;
@group(0) @binding(1) var bloom_image: texture_2d<f32>;
@group(0) @binding(2) var<uniform> settings: ToneSettings;
@group(0) @binding(3) var depth_image: texture_2d<f32>;
@group(0) @binding(4) var ssao_image: texture_2d<f32>;
@group(0) @binding(5) var linear_sampler: sampler;
@group(0) @binding(6) var output_storage: texture_storage_2d<rgba8unorm, write>;

@group(1) @binding(0) var lut_a: texture_3d<f32>;
@group(1) @binding(1) var lut_b: texture_3d<f32>;
@group(1) @binding(2) var lut_sampler: sampler;

// 16x16 LDS cache (8x8 core + 4px apron) for fused Tone + 3D LUT + FXAA (4 KB total).
var<workgroup> lds_r: array<f32, 256>;
var<workgroup> lds_g: array<f32, 256>;
var<workgroup> lds_b: array<f32, 256>;
var<workgroup> lds_luma: array<f32, 256>;

fn finite_channel(value: f32) -> f32 {
    return select(0.0, clamp(value, -65504.0, 65504.0), value == value && abs(value) <= 1e20);
}

fn finite_texel(value: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(
        finite_channel(value.r),
        finite_channel(value.g),
        finite_channel(value.b),
        select(1.0, clamp(value.a, 0.0, 1.0), value.a == value.a),
    );
}

fn luma(color: vec3<f32>) -> f32 {
    return dot(color, vec3<f32>(0.299, 0.587, 0.114));
}

fn sample_post(image: texture_2d<f32>, uv: vec2<f32>) -> vec4<f32> {
    return finite_texel(textureSampleLevel(image, linear_sampler, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0));
}

fn bayer(cell: vec2<u32>) -> f32 {
    let x = cell.x ^ cell.y;
    return f32(((x & 1u) << 3u) | ((cell.y & 1u) << 2u) | (((x >> 1u) & 1u) << 1u) | ((cell.y >> 1u) & 1u));
}

fn ign_noise(pixel: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(pixel, vec2<f32>(0.06711056, 0.00583715))));
}

fn srgb_encode(color: vec3<f32>) -> vec3<f32> {
    let value = clamp(color, vec3<f32>(0.0), vec3<f32>(1.0));
    return select(value * 12.92, 1.055 * pow(value, vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055), value > vec3<f32>(0.0031308));
}

fn srgb_decode(color: vec3<f32>) -> vec3<f32> {
    return select(color / 12.92, pow((color + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4)), color > vec3<f32>(0.04045));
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

fn unpack_linear_depth(packed: vec3<f32>) -> f32 {
    let u = dot(packed, vec3<f32>(65536.0, 256.0, 1.0)) * (255.0 / 16777215.0);
    if u >= 0.99995 {
        return -1.0;
    }
    return 64.0 * u / max(1.0 - u, 1e-5);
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
        let sample_val = textureLoad(ssao_image, hp, 0);
        let zs = unpack_linear_depth(sample_val.gba);
        if zs < 0.0 {
            continue;
        }
        let delta = abs(zs - z0) / sigma;
        if delta < best_delta {
            best_delta = delta;
            best_ao = sample_val.r;
        }
        if delta < 2.5 {
            let w = max(bilerp[i], 0.001) * exp(-delta * delta);
            ao_sum += sample_val.r * w;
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
    let be = e / (vec3<f32>(1.0) + e);
    let bb = b / (vec3<f32>(1.0) + b);
    let bd = d / (vec3<f32>(1.0) + d);
    let bf = f / (vec3<f32>(1.0) + f);
    let bh = h / (vec3<f32>(1.0) + h);
    let mn = min(min(min(bb, bd), min(bf, bh)), be);
    let mx = max(max(max(bb, bd), max(bf, bh)), be);
    let d_min = min(mn, vec3<f32>(1.0) - mx);
    let amp = sqrt(clamp(d_min / max(mx, vec3<f32>(1e-5)), vec3<f32>(0.0), vec3<f32>(1.0)));
    let w = amp * (-0.20 * clamp(strength, 0.0, 1.0));
    let denom = max(vec3<f32>(1.0) + 4.0 * w, vec3<f32>(0.2));
    let sharpened = ((b + d + f + h) * w + e) / denom;
    let flat = (mx - mn) < vec3<f32>(1e-5);
    return select(clamp(sharpened, vec3<f32>(0.0), vec3<f32>(65504.0)), e, flat);
}

fn aces(color: vec3<f32>) -> vec3<f32> {
    let finite = finite_texel(vec4<f32>(color, 1.0)).rgb;
    return clamp(
        (finite * (2.51 * finite + vec3<f32>(0.03)))
            / (finite * (2.43 * finite + vec3<f32>(0.59)) + vec3<f32>(0.14)),
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );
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
    let finite = max(finite_texel(vec4<f32>(color, 1.0)).rgb, vec3<f32>(0.0));
    var val = agx_inset * finite;
    let min_ev = -12.47393;
    let max_ev = 4.026069;
    val = clamp(log2(max(val, vec3<f32>(1e-10))), vec3<f32>(min_ev), vec3<f32>(max_ev));
    val = (val - vec3<f32>(min_ev)) * (1.0 / (max_ev - min_ev));
    val = agx_default_contrast_approx(val);
    val = clamp(agx_outset * val, vec3<f32>(0.0), vec3<f32>(1.0));
    return pow(val, vec3<f32>(2.2));
}

fn reinhard(color: vec3<f32>) -> vec3<f32> {
    let finite = max(finite_texel(vec4<f32>(color, 1.0)).rgb, vec3<f32>(0.0));
    return finite / (vec3<f32>(1.0) + finite);
}

fn eval_tone_linear(pixel: vec2<i32>, dims: vec2<i32>) -> vec3<f32> {
    let clamped_px = clamp(pixel, vec2<i32>(0), max(dims - vec2<i32>(1), vec2<i32>(0)));
    let uv = (vec2<f32>(clamped_px) + vec2<f32>(0.5)) / max(vec2<f32>(dims), vec2<f32>(1.0));
    var color = finite_texel(textureLoad(source_image, clamped_px, 0)).rgb;
    if settings.ssao_eye.w > 0.0 {
        color = cas_sharpen(clamped_px, settings.ssao_eye.w);
    }
    if settings.dof.w > 0.5 && settings.dof.z > 0.0 {
        color = sample_bokeh_dof(clamped_px, uv, color);
    }
    if (settings.ssao.w > 0.5 && settings.ssao.z > 0.0)
        || (settings.contact.w > 0.5 && settings.contact.z > 0.0)
    {
        color *= sample_ssao_upsample(clamped_px);
    }
    if settings.feel.y > 0.0 {
        let centered = uv - vec2<f32>(0.5);
        let radial = length(centered);
        let shift = centered * (settings.feel.y * 0.024 * radial);
        let r = sample_post(source_image, clamp(uv + shift, vec2<f32>(0.0), vec2<f32>(1.0))).r;
        let b = sample_post(source_image, clamp(uv - shift, vec2<f32>(0.0), vec2<f32>(1.0))).b;
        color = vec3<f32>(r, color.g, b);
    }
    if settings.bloom.w > 0.5 {
        color += sample_post(bloom_image, uv).rgb * settings.bloom.y;
    }
    let exposed = color * settings.tone.x;
    if settings.tone.w > 2.5 {
        color = reinhard(exposed);
    } else if settings.tone.w > 1.5 {
        color = agx(exposed);
    } else if settings.tone.w > 0.5 {
        color = finite_texel(vec4<f32>(exposed, 1.0)).rgb;
    } else {
        color = aces(max(exposed, vec3<f32>(0.0)));
    }
    if settings.tone.z != 1.0 {
        color = mix(vec3<f32>(luma(color)), color, settings.tone.z);
    }
    if settings.tone.y != 1.0 {
        color = (color - vec3<f32>(0.5)) * settings.tone.y + vec3<f32>(0.5);
    }
    color = clamp(color * settings.tint.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    if settings.feel.x > 0.0 {
        let d = length((uv - vec2<f32>(0.5)) * vec2<f32>(2.0));
        let vig = 1.0 - settings.feel.x * smoothstep(0.35, 1.4142135, d);
        color *= clamp(vig, 0.0, 1.0);
    }
    if settings.feel.w > 0.0 {
        let row = f32(clamped_px.y);
        let band = row - floor(row * 0.5) * 2.0;
        color *= 1.0 - settings.feel.w * 0.55 * band;
    }
    if settings.feel.z > 0.0 {
        let phase = vec2<f32>(
            fract(settings.view.y * 0.61803399) * 1024.0,
            fract(settings.view.y * 0.38196601) * 1024.0,
        );
        let seed = vec2<f32>(clamped_px) + phase;
        var q = fract(seed * vec2<f32>(123.34, 456.21));
        q += vec2<f32>(dot(q, q + vec2<f32>(45.32)));
        let n = fract(q.x * q.y) * 2.0 - 1.0;
        color = clamp(color + vec3<f32>(n * settings.feel.z * 0.14), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    if settings.ssao_forward.w > 0.5 {
        let pos = vec2<f32>(clamped_px);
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

// 1-tap hardware trilinear 3D LUT lookup (or exact integer texel fetch for nearest/palette-exact).
fn lut_lookup_3d(lut: texture_3d<f32>, color: vec3<f32>) -> vec3<f32> {
    let size = max(settings.lut.x, 2.0);
    if settings.lut.y > 0.5 {
        let uvw = (color * (size - 1.0) + vec3<f32>(0.5)) / size;
        return textureSampleLevel(lut, lut_sampler, uvw, 0.0).rgb;
    }
    let top = vec3<i32>(i32(size) - 1);
    let coord = clamp(vec3<i32>(floor(color * (size - 1.0) + vec3<f32>(0.5))), vec3<i32>(0), top);
    return textureLoad(lut, coord, 0).rgb;
}

fn eval_lut_grade_srgb(pixel: vec2<i32>, linear: vec3<f32>) -> vec3<f32> {
    let color = floor(srgb_encode(linear) * 255.0 + vec3<f32>(0.5)) / 255.0;
    var graded: vec3<f32>;
    if settings.lut.z > 1.5 {
        graded = mix(lut_lookup_3d(lut_a, color), lut_lookup_3d(lut_b, color), settings.lut.w);
    } else if settings.lut.z > 0.5 {
        let cell = bitcast<vec2<u32>>(pixel - vec2<i32>(i32(settings.view.x))) & vec2<u32>(3u);
        if (bayer(cell) + 0.5) / 16.0 < settings.lut.w {
            graded = lut_lookup_3d(lut_b, color);
        } else {
            graded = lut_lookup_3d(lut_a, color);
        }
    } else {
        graded = lut_lookup_3d(lut_a, color);
    }
    return floor(graded * 255.0 + vec3<f32>(0.5)) / 255.0;
}

fn load_lds_rgb(x: i32, y: i32) -> vec3<f32> {
    let cx = u32(clamp(x, 0, 15));
    let cy = u32(clamp(y, 0, 15));
    let idx = cy * 16u + cx;
    return vec3<f32>(lds_r[idx], lds_g[idx], lds_b[idx]);
}

fn sample_lds_bilinear(pos: vec2<f32>) -> vec3<f32> {
    let clamped = clamp(pos, vec2<f32>(0.0), vec2<f32>(15.0));
    let base = vec2<i32>(floor(clamped));
    let frac = clamped - vec2<f32>(base);
    let c00 = load_lds_rgb(base.x, base.y);
    let c10 = load_lds_rgb(base.x + 1, base.y);
    let c01 = load_lds_rgb(base.x, base.y + 1);
    let c11 = load_lds_rgb(base.x + 1, base.y + 1);
    return mix(mix(c00, c10, frac.x), mix(c01, c11, frac.x), frac.y);
}

fn eval_fxaa_from_lds(lx: u32, ly: u32) -> vec3<f32> {
    let idx = ly * 16u + lx;
    let center = vec3<f32>(lds_r[idx], lds_g[idx], lds_b[idx]);
    let middle = lds_luma[idx];
    let nw = lds_luma[(ly - 1u) * 16u + (lx - 1u)];
    let ne = lds_luma[(ly - 1u) * 16u + (lx + 1u)];
    let sw = lds_luma[(ly + 1u) * 16u + (lx - 1u)];
    let se = lds_luma[(ly + 1u) * 16u + (lx + 1u)];
    let low = min(middle, min(min(nw, ne), min(sw, se)));
    let high = max(middle, max(max(nw, ne), max(sw, se)));
    if high - low < max(0.0312, high * 0.125) {
        return center;
    }
    var direction = vec2<f32>(-((nw + ne) - (sw + se)), (nw + sw) - (ne + se));
    let reduce = max((nw + ne + sw + se) * 0.03125, 0.0078125);
    direction = clamp(
        direction / (min(abs(direction.x), abs(direction.y)) + reduce),
        vec2<f32>(-8.0),
        vec2<f32>(8.0),
    );
    let p = vec2<f32>(f32(lx), f32(ly));
    let a = (sample_lds_bilinear(p + direction * (-1.0 / 6.0))
        + sample_lds_bilinear(p + direction * (1.0 / 6.0)))
        * 0.5;
    let b = a * 0.5
        + (sample_lds_bilinear(p - direction * 0.5)
            + sample_lds_bilinear(p + direction * 0.5))
            * 0.25;
    let brightness = luma(b);
    return select(b, a, brightness < low || brightness > high);
}

@compute @workgroup_size(16, 16, 1)
fn tone_only_compute(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dims = vec2<i32>(textureDimensions(output_storage));
    let px = vec2<i32>(gid.xy);
    if px.x >= dims.x || px.y >= dims.y {
        return;
    }
    let linear = eval_tone_linear(px, dims);
    textureStore(output_storage, px, vec4<f32>(srgb_encode(linear), 1.0));
}

@compute @workgroup_size(16, 16, 1)
fn tone_graded_compute(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dims = vec2<i32>(textureDimensions(output_storage));
    let px = vec2<i32>(gid.xy);
    if px.x >= dims.x || px.y >= dims.y {
        return;
    }
    let linear = eval_tone_linear(px, dims);
    let quantized_srgb = eval_lut_grade_srgb(px, linear);
    textureStore(output_storage, px, vec4<f32>(quantized_srgb, 1.0));
}

@compute @workgroup_size(16, 16, 1)
fn tone_fxaa_compute(
    @builtin(workgroup_id) wg_id: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(local_invocation_index) lidx: u32,
) {
    let dims = vec2<i32>(textureDimensions(output_storage));
    let px = vec2<i32>(wg_id.xy * 8u) + vec2<i32>(lid.xy) - vec2<i32>(4, 4);
    let linear = eval_tone_linear(px, dims);
    // Match hardware Rgba8UnormSrgb intermediate quantization between Tone and FXAA.
    let quantized_linear = srgb_decode(floor(srgb_encode(linear) * 255.0 + vec3<f32>(0.5)) / 255.0);
    lds_r[lidx] = quantized_linear.r;
    lds_g[lidx] = quantized_linear.g;
    lds_b[lidx] = quantized_linear.b;
    lds_luma[lidx] = luma(quantized_linear);
    workgroupBarrier();

    if lid.x >= 4u && lid.x < 12u && lid.y >= 4u && lid.y < 12u {
        if px.x >= 0 && px.y >= 0 && px.x < dims.x && px.y < dims.y {
            let result = eval_fxaa_from_lds(lid.x, lid.y);
            textureStore(output_storage, px, vec4<f32>(srgb_encode(result), 1.0));
        }
    }
}

@compute @workgroup_size(16, 16, 1)
fn tone_graded_fxaa_compute(
    @builtin(workgroup_id) wg_id: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(local_invocation_index) lidx: u32,
) {
    let dims = vec2<i32>(textureDimensions(output_storage));
    let px = vec2<i32>(wg_id.xy * 8u) + vec2<i32>(lid.xy) - vec2<i32>(4, 4);
    let linear = eval_tone_linear(px, dims);
    let graded_srgb = eval_lut_grade_srgb(px, linear);
    let graded_linear = srgb_decode(graded_srgb);
    lds_r[lidx] = graded_linear.r;
    lds_g[lidx] = graded_linear.g;
    lds_b[lidx] = graded_linear.b;
    lds_luma[lidx] = luma(graded_linear);
    workgroupBarrier();

    if lid.x >= 4u && lid.x < 12u && lid.y >= 4u && lid.y < 12u {
        if px.x >= 0 && px.y >= 0 && px.x < dims.x && px.y < dims.y {
            let result = eval_fxaa_from_lds(lid.x, lid.y);
            textureStore(output_storage, px, vec4<f32>(srgb_encode(result), 1.0));
        }
    }
}
