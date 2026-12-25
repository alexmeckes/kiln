// Fullscreen hardware depth -> packed 24-bit RGBA8 soft-depth blit (native & WebGPU).
// Eliminates redundant full-scene opaque geometry rasterization on non-WebGL2 backends.

@group(0) @binding(0) var src_depth: texture_depth_2d;
@group(0) @binding(1) var src_depth_msaa: texture_depth_multisampled_2d;

@vertex fn vs_depth_pack(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let points = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    return vec4<f32>(points[index], 0.0, 1.0);
}

fn pack_depth_24(depth: f32) -> vec4<f32> {
    let packed = u32(clamp(depth, 0.0, 1.0) * 16777215.0);
    return vec4<f32>(
        f32((packed >> 16u) & 255u),
        f32((packed >> 8u) & 255u),
        f32(packed & 255u),
        255.0,
    ) / 255.0;
}

@fragment fn fs_pack_depth_1x(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let dims = vec2<i32>(textureDimensions(src_depth, 0));
    let coord = clamp(vec2<i32>(pos.xy), vec2<i32>(0), max(dims - vec2<i32>(1), vec2<i32>(0)));
    let d = textureLoad(src_depth, coord, 0);
    return pack_depth_24(d);
}

fn load_msaa_min_depth(pos: vec2<f32>) -> f32 {
    let dims = vec2<i32>(textureDimensions(src_depth_msaa));
    let coord = clamp(vec2<i32>(pos), vec2<i32>(0), max(dims - vec2<i32>(1), vec2<i32>(0)));
    let d0 = textureLoad(src_depth_msaa, coord, 0);
    let d1 = textureLoad(src_depth_msaa, coord, 1);
    let d2 = textureLoad(src_depth_msaa, coord, 2);
    let d3 = textureLoad(src_depth_msaa, coord, 3);
    return min(min(d0, d1), min(d2, d3));
}

@fragment fn fs_pack_depth_4x(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    return pack_depth_24(load_msaa_min_depth(pos.xy));
}

struct DepthPackResolveOutput {
    @location(0) packed: vec4<f32>,
    @builtin(frag_depth) depth: f32,
};

@fragment fn fs_pack_depth_4x_resolve(@builtin(position) pos: vec4<f32>) -> DepthPackResolveOutput {
    let d = load_msaa_min_depth(pos.xy);
    return DepthPackResolveOutput(pack_depth_24(d), d);
}
