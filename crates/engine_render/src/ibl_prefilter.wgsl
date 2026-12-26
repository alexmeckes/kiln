// Deterministic GPU compute GGX equirectangular IBL prefiltering and 64x32 SH irradiance integration.
// Matches CPU `renderer_ibl.rs` and `renderer_environment.rs` math for WebGPU / Metal / Vulkan / DX12;
// WebGL2 retains the CPU fallback transparently.

const PI: f32 = 3.141592653589793;
const TAU: f32 = 6.283185307179586;
const MAX_F16_FINITE: f32 = 65504.0;

struct PrefilterUniforms {
    dst_size: vec2<u32>,
    sample_count: u32,
    // bit 0: copy mip 0 directly; bit 1: isotropic 1x1 spherical mean
    flags: u32,
    roughness: f32,
    src_base_pixels: f32,
    max_src_mip: f32,
    src_sample_mip: f32,
};

@group(0) @binding(0) var<uniform> params: PrefilterUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_sampler: sampler;
@group(0) @binding(3) var dst_mip: texture_storage_2d<rgba16float, write>;
@group(0) @binding(4) var<storage, read_write> sh_out: array<vec4<f32>, 9>;

fn clamp_f16_channel(v: f32) -> f32 {
    return select(0.0, min(v, MAX_F16_FINITE), v == v && v > 0.0);
}

fn clamp_f16_rgb(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        clamp_f16_channel(c.r),
        clamp_f16_channel(c.g),
        clamp_f16_channel(c.b),
    );
}

fn radical_inverse_vdc(bits_in: u32) -> f32 {
    var bits = (bits_in << 16u) | (bits_in >> 16u);
    bits = ((bits & 0x55555555u) << 1u) | ((bits & 0xAAAAAAAAu) >> 1u);
    bits = ((bits & 0x33333333u) << 2u) | ((bits & 0xCCCCCCCCu) >> 2u);
    bits = ((bits & 0x0F0F0F0Fu) << 4u) | ((bits & 0xF0F0F0F0u) >> 4u);
    bits = ((bits & 0x00FF00FFu) << 8u) | ((bits & 0xFF00FF00u) >> 8u);
    return f32(bits) * 2.3283064365386963e-10;
}

fn hammersley(i: u32, n: u32) -> vec2<f32> {
    let inv_n = 1.0 / f32(n);
    return vec2<f32>(
        (f32(i) + 0.5) * inv_n,
        min(radical_inverse_vdc(i) + 0.5 * inv_n, 0.99999),
    );
}

fn importance_sample_ggx_local(u1: f32, u2: f32, roughness: f32) -> vec3<f32> {
    let a = roughness * roughness;
    let a2 = a * a;
    let phi = TAU * u1;
    let cos_theta = sqrt(max((1.0 - u2) / (1.0 + (a2 - 1.0) * u2), 0.0));
    let sin_theta = sqrt(max(1.0 - cos_theta * cos_theta, 0.0));
    return vec3<f32>(cos(phi) * sin_theta, sin(phi) * sin_theta, cos_theta);
}

fn equirect_uv_to_dir(u: f32, v: f32) -> vec3<f32> {
    let theta = v * PI;
    let phi = (u - 0.5) * TAU;
    let sin_t = sin(theta);
    return vec3<f32>(sin_t * cos(phi), cos(theta), sin_t * sin(phi));
}

fn dir_to_equirect_uv(dir: vec3<f32>) -> vec2<f32> {
    let u = atan2(dir.z, dir.x) * (1.0 / TAU) + 0.5;
    let v = acos(clamp(dir.y, -1.0, 1.0)) * (1.0 / PI);
    return vec2<f32>(u, v);
}

fn ggx_distribution(ndoth: f32, roughness: f32) -> f32 {
    let a = roughness * roughness;
    let a2 = a * a;
    let denom = ndoth * ndoth * (a2 - 1.0) + 1.0;
    return a2 / max(PI * denom * denom, 1e-6);
}

// Resample or 2x2 box-filter `src_tex` at `params.src_sample_mip` into `dst_mip`.
@compute @workgroup_size(8, 8, 1)
fn blit_linear_mip(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= params.dst_size.x || gid.y >= params.dst_size.y {
        return;
    }
    let uv = (vec2<f32>(gid.xy) + vec2<f32>(0.5)) / vec2<f32>(params.dst_size);
    let c = textureSampleLevel(src_tex, src_sampler, uv, params.src_sample_mip).rgb;
    textureStore(dst_mip, vec2<i32>(gid.xy), vec4<f32>(clamp_f16_rgb(c), 1.0));
}

// Importance-sampled GGX equirectangular convolution for one mip level.
@compute @workgroup_size(8, 8, 1)
fn prefilter_ggx_mip(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= params.dst_size.x || gid.y >= params.dst_size.y {
        return;
    }
    let uv = (vec2<f32>(gid.xy) + vec2<f32>(0.5)) / vec2<f32>(params.dst_size);

    // Mip 0: preserve exact mirror-sharp base radiance.
    if (params.flags & 1u) != 0u {
        let c = textureSampleLevel(src_tex, src_sampler, uv, 0.0).rgb;
        textureStore(dst_mip, vec2<i32>(gid.xy), vec4<f32>(clamp_f16_rgb(c), 1.0));
        return;
    }

    // 1x1 terminal mip: isotropic solid-angle-weighted spherical mean.
    if (params.flags & 2u) != 0u {
        var sum = vec3<f32>(0.0);
        var total_omega = 0.0;
        for (var y = 0u; y < 32u; y += 1u) {
            let t0 = f32(y) / 32.0 * PI;
            let t1 = f32(y + 1u) / 32.0 * PI;
            let row_omega = max(cos(t0) - cos(t1), 0.0);
            let sv = (f32(y) + 0.5) / 32.0;
            for (var x = 0u; x < 64u; x += 1u) {
                let su = (f32(x) + 0.5) / 64.0;
                let px = clamp_f16_rgb(
                    textureSampleLevel(src_tex, src_sampler, vec2<f32>(su, sv), params.src_sample_mip).rgb
                );
                sum += px * row_omega;
                total_omega += row_omega;
            }
        }
        let mean_rgb = select(vec3<f32>(0.0), sum / total_omega, total_omega > 0.0);
        textureStore(dst_mip, vec2<i32>(gid.xy), vec4<f32>(clamp_f16_rgb(mean_rgb), 1.0));
        return;
    }

    let n = normalize(equirect_uv_to_dir(uv.x, uv.y));
    let up = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(n.y) > 0.99);
    let tangent = normalize(cross(up, n));
    let bitangent = cross(n, tangent);

    let sample_count = max(params.sample_count, 1u);
    let inv_samples = 1.0 / f32(sample_count);
    let omega_p = (4.0 * PI) / max(params.src_base_pixels, 1.0);

    var acc = vec3<f32>(0.0);
    var total_weight = 0.0;
    for (var i = 0u; i < sample_count; i += 1u) {
        let xi = hammersley(i, sample_count);
        let h_local = importance_sample_ggx_local(xi.x, xi.y, params.roughness);
        let half_vec = normalize(tangent * h_local.x + bitangent * h_local.y + n * h_local.z);
        let l = normalize(2.0 * dot(n, half_vec) * half_vec - n);
        let ndotl = dot(n, l);
        if ndotl > 0.0 {
            let ndoth = max(dot(n, half_vec), 0.0);
            let d = ggx_distribution(ndoth, params.roughness);
            let pdf = max(d * 0.25, 1e-5);
            let omega_s = inv_samples / pdf;
            let mip_level = clamp(0.5 * log2(max(omega_s / omega_p, 1.0)), 0.0, params.max_src_mip);
            let suv = dir_to_equirect_uv(l);
            let sample_rgb = clamp_f16_rgb(textureSampleLevel(src_tex, src_sampler, suv, mip_level).rgb);
            acc += sample_rgb * ndotl;
            total_weight += ndotl;
        }
    }
    let out_rgb = select(
        clamp_f16_rgb(textureSampleLevel(src_tex, src_sampler, uv, 0.0).rgb),
        acc / total_weight,
        total_weight > 1e-6,
    );
    textureStore(dst_mip, vec2<i32>(gid.xy), vec4<f32>(clamp_f16_rgb(out_rgb), 1.0));
}

// Deterministic 64x32 solid-angle Lambertian SH irradiance integration (matches `environment::analyze`).
@compute @workgroup_size(1, 1, 1)
fn integrate_sh_64x32(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x != 0u || gid.y != 0u || gid.z != 0u {
        return;
    }
    var coeffs: array<vec3<f32>, 9>;
    for (var k = 0u; k < 9u; k += 1u) {
        coeffs[k] = vec3<f32>(0.0);
    }
    for (var y = 0u; y < 32u; y += 1u) {
        let t0 = f32(y) / 32.0 * PI;
        let t1 = f32(y + 1u) / 32.0 * PI;
        let theta = (t0 + t1) * 0.5;
        let omega = (cos(t0) - cos(t1)) * TAU / 64.0;
        let sv = (f32(y) + 0.5) / 32.0;
        let sin_t = sin(theta);
        let cos_t = cos(theta);
        for (var x = 0u; x < 64u; x += 1u) {
            let su = (f32(x) + 0.5) / 64.0;
            let phi = (su - 0.5) * TAU;
            let n = vec3<f32>(sin_t * cos(phi), cos_t, sin_t * sin(phi));
            let color = clamp_f16_rgb(
                textureSampleLevel(src_tex, src_sampler, vec2<f32>(su, sv), params.src_sample_mip).rgb
            );
            let w0 = 0.282095 * 1.0 * omega;
            let w1 = 0.488603 * n.y * (2.0 / 3.0) * omega;
            let w2 = 0.488603 * n.z * (2.0 / 3.0) * omega;
            let w3 = 0.488603 * n.x * (2.0 / 3.0) * omega;
            let w4 = 1.092548 * n.x * n.y * 0.25 * omega;
            let w5 = 1.092548 * n.y * n.z * 0.25 * omega;
            let w6 = 0.315392 * (3.0 * n.z * n.z - 1.0) * 0.25 * omega;
            let w7 = 1.092548 * n.x * n.z * 0.25 * omega;
            let w8 = 0.546274 * (n.x * n.x - n.y * n.y) * 0.25 * omega;
            coeffs[0] += color * w0;
            coeffs[1] += color * w1;
            coeffs[2] += color * w2;
            coeffs[3] += color * w3;
            coeffs[4] += color * w4;
            coeffs[5] += color * w5;
            coeffs[6] += color * w6;
            coeffs[7] += color * w7;
            coeffs[8] += color * w8;
        }
    }
    for (var k = 0u; k < 9u; k += 1u) {
        sh_out[k] = vec4<f32>(coeffs[k], 0.0);
    }
}
