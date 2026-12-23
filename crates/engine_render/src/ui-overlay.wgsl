@group(0) @binding(0) var image: texture_2d<f32>;
@group(0) @binding(1) var image_sampler: sampler;
struct Output {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}
@vertex fn fullscreen_vertex(@builtin(vertex_index) index: u32) -> Output {
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    var output: Output;
    output.position = vec4<f32>(uv * vec2<f32>(2., -2.) + vec2<f32>(-1., 1.), 0., 1.);
    output.uv = uv;
    return output;
}
@fragment fn ui_fragment(input: Output) -> @location(0) vec4<f32> {
    return textureSample(image, image_sampler, input.uv);
}
// A GPU-painted overlay canvas: sRGB-encoded colour, premultiplied by its alpha.
fn canvas_encoded(uv: vec2<f32>) -> vec4<f32> {
    let sampled = textureSample(image, image_sampler, uv);
    return vec4<f32>(clamp(sampled.rgb / max(sampled.a, 1e-5), vec3<f32>(0.), vec3<f32>(1.)), sampled.a);
}
@fragment fn ui_canvas_fragment(input: Output) -> @location(0) vec4<f32> {
    let color = canvas_encoded(input.uv);
    let decoded = select(pow((color.rgb + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4)), color.rgb / 12.92, color.rgb <= vec3<f32>(0.04045));
    return vec4<f32>(decoded, color.a);
}
@fragment fn ui_canvas_encoded_fragment(input: Output) -> @location(0) vec4<f32> {
    return canvas_encoded(input.uv);
}
@fragment fn ui_encoded_fragment(input: Output) -> @location(0) vec4<f32> {
    let sampled = textureSample(image, image_sampler, input.uv);
    let color = max(sampled.rgb, vec3<f32>(0.));
    let encoded = select(1.055 * pow(color, vec3<f32>(1. / 2.4)) - vec3<f32>(0.055), 12.92 * color, color <= vec3<f32>(0.0031308));
    return vec4<f32>(encoded, sampled.a);
}
