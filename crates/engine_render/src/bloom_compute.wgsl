// Native/WebGPU Compute Dual-Filter Bloom (Kawase downsample + tent upsample pyramid).
//
// Executes extract + multi-level downsample + multi-level upsample inside a single
// compute pass with zero render-pass switches, outputting the final half-resolution
// bloom texture (`Rgba16Float`) consumed by tone mapping.

struct BloomComputeParams {
    // (threshold, knee, radius, blend_weight)
    bloom: vec4<f32>,
};

@group(0) @binding(0) var<uniform> params: BloomComputeParams;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var base_tex: texture_2d<f32>;
@group(0) @binding(3) var linear_sampler: sampler;
@group(0) @binding(4) var dst_tex: texture_storage_2d<rgba16float, write>;

fn sanitize_rgb(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        select(0.0, clamp(c.r, 0.0, 65504.0), c.r == c.r && abs(c.r) <= 1e20),
        select(0.0, clamp(c.g, 0.0, 65504.0), c.g == c.g && abs(c.g) <= 1e20),
        select(0.0, clamp(c.b, 0.0, 65504.0), c.b == c.b && abs(c.b) <= 1e20),
    );
}

fn sample_linear(tex: texture_2d<f32>, uv: vec2<f32>) -> vec3<f32> {
    let clamped = clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0));
    return sanitize_rgb(textureSampleLevel(tex, linear_sampler, clamped, 0.0).rgb);
}

fn soft_threshold(c: vec3<f32>, threshold: f32, knee: f32) -> vec3<f32> {
    if knee > 0.0 {
        let k = threshold * clamp(knee, 0.0, 1.0);
        if k > 0.0 {
            let br = max(c.r, max(c.g, c.b));
            let soft = clamp(br - threshold + k, 0.0, 2.0 * k);
            let contrib = max((soft * soft) / (4.0 * k + 1e-5), br - threshold) / max(br, 1e-5);
            return c * contrib;
        }
    }
    return max(c - vec3<f32>(threshold), vec3<f32>(0.0));
}

fn karis_weight(c: vec3<f32>) -> f32 {
    let luma = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    return 1.0 / (1.0 + luma);
}

@compute @workgroup_size(8, 8, 1)
fn bloom_extract_down(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dst_dim = textureDimensions(dst_tex);
    if gid.x >= dst_dim.x || gid.y >= dst_dim.y {
        return;
    }
    let uv = (vec2<f32>(gid.xy) + vec2<f32>(0.5)) / vec2<f32>(dst_dim);
    let src_texel = vec2<f32>(1.0) / max(vec2<f32>(textureDimensions(src_tex, 0)), vec2<f32>(1.0));
    let half_px = src_texel * 0.5;
    let threshold = params.bloom.x;
    let knee = params.bloom.y;

    let c0 = soft_threshold(sample_linear(src_tex, uv), threshold, knee);
    let c1 = soft_threshold(sample_linear(src_tex, uv + vec2<f32>(-half_px.x, -half_px.y)), threshold, knee);
    let c2 = soft_threshold(sample_linear(src_tex, uv + vec2<f32>(half_px.x, -half_px.y)), threshold, knee);
    let c3 = soft_threshold(sample_linear(src_tex, uv + vec2<f32>(-half_px.x, half_px.y)), threshold, knee);
    let c4 = soft_threshold(sample_linear(src_tex, uv + vec2<f32>(half_px.x, half_px.y)), threshold, knee);

    let w0 = karis_weight(c0) * 0.5;
    let w1 = karis_weight(c1) * 0.125;
    let w2 = karis_weight(c2) * 0.125;
    let w3 = karis_weight(c3) * 0.125;
    let w4 = karis_weight(c4) * 0.125;
    let w_sum = max(w0 + w1 + w2 + w3 + w4, 1e-5);
    let out_c = (c0 * w0 + c1 * w1 + c2 * w2 + c3 * w3 + c4 * w4) / w_sum;
    textureStore(dst_tex, vec2<i32>(gid.xy), vec4<f32>(out_c, 1.0));
}

@compute @workgroup_size(8, 8, 1)
fn bloom_dual_down(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dst_dim = textureDimensions(dst_tex);
    if gid.x >= dst_dim.x || gid.y >= dst_dim.y {
        return;
    }
    let uv = (vec2<f32>(gid.xy) + vec2<f32>(0.5)) / vec2<f32>(dst_dim);
    let src_texel = vec2<f32>(1.0) / max(vec2<f32>(textureDimensions(src_tex, 0)), vec2<f32>(1.0));
    let off = src_texel * max(params.bloom.z, 0.25);

    var sum = sample_linear(src_tex, uv) * 4.0;
    sum += sample_linear(src_tex, uv + vec2<f32>(-off.x, -off.y));
    sum += sample_linear(src_tex, uv + vec2<f32>(off.x, -off.y));
    sum += sample_linear(src_tex, uv + vec2<f32>(-off.x, off.y));
    sum += sample_linear(src_tex, uv + vec2<f32>(off.x, off.y));
    textureStore(dst_tex, vec2<i32>(gid.xy), vec4<f32>(sum * 0.125, 1.0));
}

@compute @workgroup_size(8, 8, 1)
fn bloom_dual_up(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dst_dim = textureDimensions(dst_tex);
    if gid.x >= dst_dim.x || gid.y >= dst_dim.y {
        return;
    }
    let uv = (vec2<f32>(gid.xy) + vec2<f32>(0.5)) / vec2<f32>(dst_dim);
    let src_texel = vec2<f32>(1.0) / max(vec2<f32>(textureDimensions(src_tex, 0)), vec2<f32>(1.0));
    let off = src_texel * max(params.bloom.z, 0.25);

    var up = sample_linear(src_tex, uv + vec2<f32>(-off.x * 2.0, 0.0));
    up += sample_linear(src_tex, uv + vec2<f32>(off.x * 2.0, 0.0));
    up += sample_linear(src_tex, uv + vec2<f32>(0.0, -off.y * 2.0));
    up += sample_linear(src_tex, uv + vec2<f32>(0.0, off.y * 2.0));
    up += sample_linear(src_tex, uv + vec2<f32>(-off.x, -off.y)) * 2.0;
    up += sample_linear(src_tex, uv + vec2<f32>(off.x, -off.y)) * 2.0;
    up += sample_linear(src_tex, uv + vec2<f32>(-off.x, off.y)) * 2.0;
    up += sample_linear(src_tex, uv + vec2<f32>(off.x, off.y)) * 2.0;
    up *= (1.0 / 12.0);

    let base_c = sample_linear(base_tex, uv);
    let blend_w = clamp(params.bloom.w, 0.0, 1.0);
    let out_c = mix(base_c, up, blend_w);
    textureStore(dst_tex, vec2<i32>(gid.xy), vec4<f32>(out_c, 1.0));
}
