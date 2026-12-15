// Fullscreen helpers shared by tone.wgsl and compose.wgsl; each module is
// assembled after this file and declares its own bindings and settings struct.
// Portable fullscreen passes use textureLoad and explicit bilinear reconstruction;
// half-float filtering extensions are not required by either browser backend.
struct FullscreenOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};
@vertex fn fullscreen_vertex(@builtin(vertex_index) index: u32) -> FullscreenOutput {
    let points = array<vec2<f32>,3>(vec2(-1.,-1.),vec2(3.,-1.),vec2(-1.,3.));
    var output: FullscreenOutput;
    output.position = vec4(points[index],0.,1.);
    output.uv = points[index] * vec2(0.5,-0.5) + vec2(0.5);
    return output;
}
fn sample_image(image: texture_2d<f32>, uv: vec2<f32>) -> vec4<f32> {
    let dimensions = vec2<i32>(textureDimensions(image,0));
    let position = clamp(uv,vec2(0.),vec2(1.)) * vec2<f32>(dimensions) - vec2(0.5);
    let floored = floor(position);
    let base = vec2<i32>(floored);
    let fraction = position - floored;
    let low = vec2<i32>(0);
    let high = dimensions - vec2<i32>(1);
    // Additive fixed-function blending can overflow a half-float target even
    // when individual fragments are finite. Sanitize each tap before mixing:
    // zero times infinity would otherwise poison neighboring pixels with NaN.
    let a = finite_texel(textureLoad(image,clamp(base,low,high),0));
    let b = finite_texel(textureLoad(image,clamp(base+vec2(1,0),low,high),0));
    let c = finite_texel(textureLoad(image,clamp(base+vec2(0,1),low,high),0));
    let d = finite_texel(textureLoad(image,clamp(base+vec2(1,1),low,high),0));
    return mix(mix(a,b,fraction.x),mix(c,d,fraction.x),fraction.y);
}
fn finite_texel(value: vec4<f32>) -> vec4<f32> {
    return select(vec4(0.),clamp(value,vec4(0.),vec4(65504.)),value==value);
}
fn luma(color: vec3<f32>) -> f32 { return dot(color,vec3(0.299,0.587,0.114)); }
