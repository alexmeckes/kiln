// Named-view composition and the display-encoding pass. Assembled after fullscreen.wgsl.
@group(0) @binding(0) var source_image: texture_2d<f32>;
struct ComposeSettings {
    output: vec4<f32>, // opacity, explicit display encoding, unused, unused
};
@group(0) @binding(1) var<uniform> settings: ComposeSettings;
@fragment fn compose_fragment(input: FullscreenOutput) -> @location(0) vec4<f32> {
    var color = sample_image(source_image,input.uv).rgb;
    if settings.output.y > 0.5 {
        color = select(color*12.92,1.055*pow(max(color,vec3(0.)),vec3(1./2.4))-vec3(0.055),color>vec3(0.0031308));
    }
    return vec4(color,settings.output.x);
}
