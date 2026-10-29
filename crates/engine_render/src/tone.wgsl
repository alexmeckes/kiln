// Bloom, exposure and tone mapping, and FXAA. Assembled after fullscreen.wgsl.
@group(0) @binding(0) var source_image: texture_2d<f32>;
@group(0) @binding(1) var bloom_image: texture_2d<f32>;
struct ToneSettings {
    tone: vec4<f32>, // exposure, contrast, saturation, bypass ACES
    tint: vec4<f32>,
    bloom: vec4<f32>, // threshold, strength, radius, enabled
};
@group(0) @binding(2) var<uniform> settings: ToneSettings;
fn source(uv: vec2<f32>) -> vec3<f32> { return sample_image(source_image,uv).rgb; }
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
    color = max(color * settings.tone.x,vec3(0.));
    if settings.tone.w < 0.5 {
        color = aces(color);
    }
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
