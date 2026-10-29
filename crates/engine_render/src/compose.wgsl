// Named-view composition and the display-encoding pass. Assembled after fullscreen.wgsl.
@group(0) @binding(0) var source_image: texture_2d<f32>;
struct ComposeSettings {
    output: vec4<f32>, // opacity, explicit display encoding, nearest, unused
    crop: vec4<f32>, // normalized source origin and extent
};
@group(0) @binding(1) var<uniform> settings: ComposeSettings;
@fragment fn compose_fragment(input: FullscreenOutput) -> @location(0) vec4<f32> {
    let uv=settings.crop.xy+input.uv*settings.crop.zw;
    var color: vec3<f32>;
    if settings.output.z > 0.5 {
        let size = vec2<i32>(textureDimensions(source_image, 0));
        let pixel = clamp(vec2<i32>(floor(uv * vec2<f32>(size))), vec2<i32>(0), size - vec2<i32>(1));
        color = finite_texel(textureLoad(source_image, pixel, 0)).rgb;
    } else {
        color = sample_image(source_image,uv).rgb;
    }
    if settings.output.y > 0.5 {
        color = select(color*12.92,1.055*pow(max(color,vec3(0.)),vec3(1./2.4))-vec3(0.055),color>vec3(0.0031308));
    }
    return vec4(color,settings.output.x);
}
