struct Camera {
    view_projection: mat4x4<f32>,
    light_projection: mat4x4<f32>,
    eye: vec4<f32>, light_direction: vec4<f32>, light_color: vec4<f32>,
    ambient_exposure: vec4<f32>, fog_color_density: vec4<f32>, settings: vec4<f32>,
};
@group(0) @binding(0) var<uniform> camera: Camera;
@group(1) @binding(0) var atlas: texture_2d<f32>;
@group(1) @binding(1) var atlas_sampler: sampler;
struct SpriteInput {
    @location(0) model0: vec4<f32>, @location(1) model1: vec4<f32>,
    @location(2) model2: vec4<f32>, @location(3) model3: vec4<f32>,
    @location(4) uv_rect: vec4<f32>, @location(5) tint: vec4<f32>,
};
struct SpriteOutput {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>, @location(1) tint: vec4<f32>,
    @location(2) @interpolate(flat) uv_rect: vec4<f32>,
};
@vertex fn sprite_vertex(input: SpriteInput, @builtin(vertex_index) index: u32) -> SpriteOutput {
    let positions = array<vec2<f32>,6>(vec2(0.,0.),vec2(1.,0.),vec2(1.,1.),vec2(0.,0.),vec2(1.,1.),vec2(0.,1.));
    let p = positions[index];
    let model = mat4x4<f32>(input.model0,input.model1,input.model2,input.model3);
    var output: SpriteOutput;
    output.clip = camera.view_projection * model * vec4(p,0.,1.);
    output.uv = mix(input.uv_rect.xy,input.uv_rect.zw,vec2(p.x,1.-p.y));
    output.uv_rect = input.uv_rect;
    output.tint = input.tint;
    return output;
}
@fragment fn sprite_fragment(input:SpriteOutput) -> @location(0) vec4<f32> {
    let texel = 0.5 / vec2<f32>(textureDimensions(atlas,0));
    // Sampling mip zero and clamping inside the selected frame prevents adjacent atlas bleed.
    let frame_min = min(input.uv_rect.xy,input.uv_rect.zw);
    let frame_max = max(input.uv_rect.xy,input.uv_rect.zw);
    let inset = min(texel,(frame_max-frame_min)*0.5);
    let uv = clamp(input.uv,frame_min+inset,frame_max-inset);
    let color = textureSampleLevel(atlas,atlas_sampler,uv,0.) * input.tint;
    return color;
}
