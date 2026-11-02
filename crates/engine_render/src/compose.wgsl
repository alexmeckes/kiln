// Named-view composition, the display-encoding pass and the pixel-mode compose entry
// points. Assembled after fullscreen.wgsl.
@group(0) @binding(0) var source_image: texture_2d<f32>;
struct ComposeSettings {
    output: vec4<f32>,    // opacity, explicit display encoding, unused, unused
    crop: vec4<f32>, // normalized source origin and extent; pixel mode: compensation in texels (xy)
    placement: vec4<f32>, // pixel mode: origin x, origin y (surface pixels), scale, overscan
    visible: vec4<f32>,   // pixel mode: visible internal width and height, unused, unused
    backdrop: vec4<f32>,  // pixel mode: sRGB bar colour, unused
};
@group(0) @binding(1) var<uniform> settings: ComposeSettings;
// Linear colour as the surface wants it: encoded here when the surface is not sRGB.
fn surface_color(color: vec3<f32>) -> vec3<f32> {
    if settings.output.y > 0.5 {
        return select(color*12.92,1.055*pow(max(color,vec3(0.)),vec3(1./2.4))-vec3(0.055),color>vec3(0.0031308));
    }
    return color;
}
@fragment fn compose_fragment(input: FullscreenOutput) -> @location(0) vec4<f32> {
    let uv = settings.crop.xy + input.uv * settings.crop.zw;
    var color: vec3<f32>;
    if settings.output.z > 0.5 {
        let size = vec2<i32>(textureDimensions(source_image, 0));
        let pixel = clamp(vec2<i32>(floor(uv * vec2<f32>(size))), vec2<i32>(0), size - vec2<i32>(1));
        color = finite_texel(textureLoad(source_image, pixel, 0)).rgb;
    } else {
        color = sample_image(source_image, uv).rgb;
    }
    return vec4(surface_color(color),settings.output.x);
}

// Pixel mode. The internal image is an `Rgba8UnormSrgb` target of (w + 2m) × (h + 2m)
// texels whose visible part starts at texel m.
fn backdrop_color() -> vec3<f32> {
    let color = settings.backdrop.rgb;
    if settings.output.y > 0.5 { return color; }
    return select(color/12.92,pow((color+vec3(0.055))/1.055,vec3(2.4)),color>vec3(0.04045));
}
// A pixel view composited 1:1 into the internal image: the viewport is the view's
// rectangle, `placement.xy` its origin in internal texels.
@fragment fn compose_texel(input: FullscreenOutput) -> @location(0) vec4<f32> {
    let texel = vec2<i32>(floor(input.position.xy - settings.placement.xy));
    return vec4(textureLoad(source_image,texel,0).rgb,settings.output.x);
}
// Nearest ×k straight into the surface: surface pixel p reads texel
// floor((p - origin)/k) + m, and pixels outside the image are bars of `backdrop`. With a
// compensation c (snapped camera) it reads floor((p + 0.5 - origin)/k + c) + m: the
// pixel centre makes the image move by round(k·c) surface pixels, and c = 0 is the
// integer expression above.
@fragment fn compose_nearest(input: FullscreenOutput) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(floor(input.position.xy));
    let relative = pixel - vec2<i32>(settings.placement.xy);
    let scale = i32(settings.placement.z);
    let visible = vec2<i32>(settings.visible.xy);
    if any(relative < vec2<i32>(0)) || any(relative >= visible*scale) {
        return vec4(backdrop_color(),1.);
    }
    var texel = relative/scale;
    if any(settings.crop.xy != vec2<f32>(0.)) {
        texel = vec2<i32>(floor((vec2<f32>(relative) + vec2(0.5))/f32(scale) + settings.crop.xy));
    }
    texel += vec2<i32>(i32(settings.placement.w));
    return vec4(surface_color(textureLoad(source_image,texel,0).rgb),1.);
}
// Bilinear reconstruction at a position in texel units (centres at +0.5), exact at
// centres: the fraction is zero there, so no neighbour leaks in.
fn sample_texels(image: texture_2d<f32>, position: vec2<f32>) -> vec3<f32> {
    let dimensions = vec2<i32>(textureDimensions(image,0));
    let shifted = position - vec2(0.5);
    let floored = floor(shifted);
    let base = vec2<i32>(floored);
    let fraction = shifted - floored;
    let low = vec2<i32>(0);
    let high = dimensions - vec2<i32>(1);
    let a = textureLoad(image,clamp(base,low,high),0).rgb;
    let b = textureLoad(image,clamp(base+vec2(1,0),low,high),0).rgb;
    let c = textureLoad(image,clamp(base+vec2(0,1),low,high),0).rgb;
    let d = textureLoad(image,clamp(base+vec2(1,1),low,high),0).rgb;
    return mix(mix(a,b,fraction.x),mix(c,d,fraction.x),fraction.y);
}
// Sharp-bilinear at any scale (the below-minimum and clamped fallbacks): nearest inside
// each texel and a one-screen-pixel bilinear seam between texels.
@fragment fn compose_sharp(input: FullscreenOutput) -> @location(0) vec4<f32> {
    let scale = settings.placement.z;
    let visible = settings.visible.xy;
    let overscan = vec2(settings.placement.w);
    let unshifted = (input.position.xy - settings.placement.xy)/scale;
    if any(unshifted < vec2(0.)) || any(unshifted >= visible) {
        return vec4(backdrop_color(),1.);
    }
    let image = unshifted + settings.crop.xy;
    let base = floor(image);
    let range = max(0.5 - 0.5/scale,0.);
    let offset = image - base - vec2(0.5);
    let seam = (offset - clamp(offset,vec2(-range),vec2(range)))*scale + vec2(0.5);
    // Never blend with overscan texels: stay on the visible image's own texel centres,
    // unless a compensation shifts the image into the overscan on purpose.
    let compensated = any(settings.crop.xy != vec2<f32>(0.));
    let low = select(overscan + vec2(0.5),vec2(0.5),compensated);
    let high = select(overscan + visible - vec2(0.5),2.*overscan + visible - vec2(0.5),compensated);
    let position = clamp(base + overscan + seam,low,high);
    return vec4(surface_color(sample_texels(source_image,position)),1.);
}
