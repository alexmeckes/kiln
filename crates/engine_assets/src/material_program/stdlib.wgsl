// Engine-owned bounded WGSL standard library prelude.
// Automatically available in Surface, Post, and Sprite programs without counting
// against MAX_PROGRAM_FUNCTIONS or unused-expression budgets.
// All helpers are loop-free and WebGPU/WebGL2 (GLSL ES 300) portable.

fn engine_hash21(p: vec2<f32>) -> f32 {
    var q = fract(p * vec2<f32>(123.34, 456.21));
    q += vec2<f32>(dot(q, q + vec2<f32>(45.32)));
    return fract(q.x * q.y);
}

fn engine_value_noise2d(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (vec2<f32>(3.0) - 2.0 * f);
    let a = engine_hash21(i);
    let b = engine_hash21(i + vec2<f32>(1.0, 0.0));
    let c = engine_hash21(i + vec2<f32>(0.0, 1.0));
    let d = engine_hash21(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn engine_fbm2d(p: vec2<f32>) -> f32 {
    let o0 = engine_value_noise2d(p) * 0.5;
    let o1 = engine_value_noise2d(p * 2.03 + vec2<f32>(17.1, 31.7)) * 0.25;
    let o2 = engine_value_noise2d(p * 4.07 + vec2<f32>(47.3, 11.9)) * 0.125;
    let o3 = engine_value_noise2d(p * 8.11 + vec2<f32>(73.5, 59.3)) * 0.0625;
    return (o0 + o1 + o2 + o3) / 0.9375;
}

fn engine_sdf_circle(p: vec2<f32>, r: f32) -> f32 {
    return length(p) - r;
}

fn engine_sdf_box(p: vec2<f32>, half_size: vec2<f32>) -> f32 {
    let d = abs(p) - half_size;
    return length(max(d, vec2<f32>(0.0))) + min(max(d.x, d.y), 0.0);
}

fn engine_hsv_to_rgb(hsv: vec3<f32>) -> vec3<f32> {
    let k = vec4<f32>(1.0, 2.0 / 3.0, 1.0 / 3.0, 3.0);
    let p = abs(fract(hsv.xxx + k.xyz) * 6.0 - k.www);
    return hsv.z * mix(k.xxx, clamp(p - k.xxx, vec3<f32>(0.0), vec3<f32>(1.0)), hsv.y);
}

fn engine_rgb_to_hsv(rgb: vec3<f32>) -> vec3<f32> {
    let k = vec4<f32>(0.0, -1.0 / 3.0, 2.0 / 3.0, -1.0);
    let p = mix(vec4<f32>(rgb.bg, k.wz), vec4<f32>(rgb.gb, k.xy), step(rgb.b, rgb.g));
    let q = mix(vec4<f32>(p.xyw, rgb.r), vec4<f32>(rgb.r, p.yzx), step(p.x, rgb.r));
    let d = q.x - min(q.w, q.y);
    let e = 1.0e-10;
    return vec3<f32>(abs(q.z + (q.w - q.y) / (6.0 * d + e)), d / (q.x + e), q.x);
}

fn engine_fresnel(n_dot_v: f32, power: f32) -> f32 {
    let base = clamp(1.0 - clamp(n_dot_v, 0.0, 1.0), 0.0, 1.0);
    let p = max(power, 0.0001);
    return select(0.0, pow(max(base, 0.000001), p), base > 0.0);
}

fn engine_remap(v: f32, in_min: f32, in_max: f32, out_min: f32, out_max: f32) -> f32 {
    let span = in_max - in_min;
    let valid = abs(span) > 1.0e-8;
    let safe_span = select(1.0, span, valid);
    let t = select(0.0, (v - in_min) / safe_span, valid);
    return mix(out_min, out_max, t);
}

fn engine_palette_cos(t: f32, a: vec3<f32>, b: vec3<f32>, c: vec3<f32>, d: vec3<f32>) -> vec3<f32> {
    return a + b * cos(6.2831853 * (c * t + d));
}

fn engine_dither_bayer4(pixel: vec2<f32>) -> f32 {
    let wrapped = floor(pixel - floor(pixel * 0.25) * 4.0);
    let p = vec2<u32>(clamp(wrapped, vec2<f32>(0.0), vec2<f32>(3.0)));
    let x = p.x;
    let y = p.y;
    let a = (x ^ y) & 1u;
    let b = y & 1u;
    let c = ((x ^ y) >> 1u) & 1u;
    let d = (y >> 1u) & 1u;
    let idx = (a << 3u) | (b << 2u) | (c << 1u) | d;
    return f32(idx) / 16.0;
}
