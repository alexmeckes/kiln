// Portable fullscreen-triangle render-pass mipmap downsample shader.
// Uses hardware linear filtering + RENDER_ATTACHMENT so Rgba8UnormSrgb performs
// hardware sRGB-to-linear filtering and linear-to-sRGB encoding across Metal,
// DX12, Vulkan, WebGPU, and WebGL2 without storage-texture format restrictions.

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@group(0) @binding(0) var src_texture: texture_2d<f32>;
@group(0) @binding(1) var src_sampler: sampler;

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOutput {
    let points = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    var out: VertexOutput;
    out.position = vec4<f32>(points[index], 0.0, 1.0);
    out.uv = points[index] * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    return out;
}

@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {
    return textureSample(src_texture, src_sampler, input.uv);
}
