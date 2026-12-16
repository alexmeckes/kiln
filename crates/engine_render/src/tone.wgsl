// Bloom, exposure and tone mapping, LUT grading and FXAA. Assembled after fullscreen.wgsl.
@group(0) @binding(0) var source_image: texture_2d<f32>;
@group(0) @binding(1) var bloom_image: texture_2d<f32>;
struct ToneSettings {
    tone: vec4<f32>, // exposure, contrast, saturation, 1 for tone_mapping none
    tint: vec4<f32>,
    bloom: vec4<f32>, // threshold, strength, radius, enabled
    lut: vec4<f32>, // size, 1 for linear filtering, 0 one strip / 1 dither / 2 mix, blend
    view: vec4<f32>, // overscan in internal pixels, presentation time seconds (when grain active), unused
    feel: vec4<f32>, // vignette, chromatic_aberration, film_grain, crt_scanlines
};
@group(0) @binding(2) var<uniform> settings: ToneSettings;
// LUT strips (N*N by N, texel x = b*N + r, y = g, row 0 at the top), read as raw bytes.
// The second strip is the first when the grade has none.
@group(1) @binding(0) var lut_a: texture_2d<f32>;
@group(1) @binding(1) var lut_b: texture_2d<f32>;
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
    if settings.feel.y > 0.0 {
        let centered = input.uv - vec2(0.5);
        let radial = length(centered);
        let shift = centered * (settings.feel.y * 0.024 * radial);
        let r = sample_image(source_image, clamp(input.uv + shift, vec2(0.0), vec2(1.0))).r;
        let b = sample_image(source_image, clamp(input.uv - shift, vec2(0.0), vec2(1.0))).b;
        color = vec3(r, color.g, b);
    }
    if settings.bloom.w > 0.5 {
        color += sample_image(bloom_image,input.uv).rgb * settings.bloom.y;
    }
    if settings.tone.w > 0.5 {
        // tone_mapping none: no curve; the final clamp is the only limit.
        color = finite_texel(vec4(color * settings.tone.x,1.)).rgb;
    } else {
        color = aces(max(color * settings.tone.x,vec3(0.)));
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
    return vec4(color,1.);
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
// The 4x4 Bayer matrix 0 8 2 10 / 12 4 14 6 / 3 11 1 9 / 15 7 13 5.
fn bayer(cell: vec2<u32>) -> f32 {
    let x = cell.x ^ cell.y;
    return f32(((x & 1u) << 3u) | ((cell.y & 1u) << 2u) | (((x >> 1u) & 1u) << 1u) | ((cell.y >> 1u) & 1u));
}
// Grades the display image. The input is the 8-bit sRGB image tone mapping wrote, so
// each channel is rounded to its byte before it indexes the cube, and the result is
// rounded to a byte: an identity strip then returns exactly the bytes it was given.
@fragment fn lut_fragment(input: FullscreenOutput) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(floor(input.position.xy));
    let linear = finite_texel(textureLoad(source_image,pixel,0)).rgb;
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
    // Round to the byte here: a hardware sRGB write of a fractional dark value may
    // truncate, and the grade's result is a byte by definition.
    return vec4(srgb_decode(floor(graded*255.+vec3(0.5))/255.),1.);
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
