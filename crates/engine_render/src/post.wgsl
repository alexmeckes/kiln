// Portable fullscreen passes use textureLoad and explicit bilinear reconstruction;
// half-float filtering extensions are not required by either browser backend.
@group(0) @binding(0) var source_image: texture_2d<f32>;
@group(0) @binding(1) var bloom_image: texture_2d<f32>;
struct PostSettings {
    tone: vec4<f32>, // exposure, contrast, saturation, unused
    tint: vec4<f32>,
    bloom: vec4<f32>, // threshold, strength, radius, enabled
    output: vec4<f32>, // opacity, explicit display encoding, unused, unused
};
@group(0) @binding(2) var<uniform> settings: PostSettings;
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
    let base = vec2<i32>(floor(position));
    let fraction = fract(position);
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
fn source(uv: vec2<f32>) -> vec3<f32> { return sample_image(source_image,uv).rgb; }
fn luma(color: vec3<f32>) -> f32 { return dot(color,vec3(0.299,0.587,0.114)); }
fn aces(color: vec3<f32>) -> vec3<f32> {
    let finite = finite_texel(vec4(color,1.)).rgb;
    return clamp((finite*(2.51*finite+vec3(0.03)))/(finite*(2.43*finite+vec3(0.59))+vec3(0.14)),vec3(0.),vec3(1.));
}
@fragment fn bloom_extract(input: FullscreenOutput) -> @location(0) vec4<f32> {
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
@fragment fn tone_fragment(input: FullscreenOutput) -> @location(0) vec4<f32> {
    var color = source(input.uv);
    if settings.bloom.w > 0.5 {
        color += sample_image(bloom_image,input.uv).rgb * settings.bloom.y;
    }
    color = aces(max(color * settings.tone.x,vec3(0.)));
    color = mix(vec3(luma(color)),color,settings.tone.z);
    color = (color-vec3(0.5))*settings.tone.y+vec3(0.5);
    return vec4(clamp(color*settings.tint.rgb,vec3(0.),vec3(1.)),1.);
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
    if high-low < max(0.0312,high*0.125) { return vec4(center,1.); }
    var direction = vec2(-((nw+ne)-(sw+se)),(nw+sw)-(ne+se));
    let reduce = max((nw+ne+sw+se)*0.03125,0.0078125);
    direction = clamp(direction/(min(abs(direction.x),abs(direction.y))+reduce),vec2(-8.),vec2(8.))*texel;
    let a = (source(input.uv+direction*(-1./6.))+source(input.uv+direction*(1./6.)))*0.5;
    let b = a*0.5+(source(input.uv-direction*0.5)+source(input.uv+direction*0.5))*0.25;
    let brightness = luma(b);
    return vec4(select(b,a,brightness<low || brightness>high),1.);
}
@fragment fn compose_fragment(input: FullscreenOutput) -> @location(0) vec4<f32> {
    var color = source(input.uv);
    if settings.output.y > 0.5 {
        color = select(color*12.92,1.055*pow(max(color,vec3(0.)),vec3(1./2.4))-vec3(0.055),color>vec3(0.0031308));
    }
    return vec4(color,settings.output.x);
}
