// One-shot compute unpack of a 2D N^2 x N color-grading LUT strip into a hardware
// N x N x N 3D texture (`texture_storage_3d<rgba8unorm, write>`) for 1-tap hardware
// trilinear filtering on native/WebGPU adapters.

@group(0) @binding(0) var src_strip: texture_2d<f32>;
@group(0) @binding(1) var dst_volume: texture_storage_3d<rgba8unorm, write>;

@compute @workgroup_size(4, 4, 4)
fn unpack_lut_strip_to_3d(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dim = textureDimensions(dst_volume);
    if gid.x >= dim.x || gid.y >= dim.y || gid.z >= dim.z {
        return;
    }
    let size = i32(dim.x);
    let sx = i32(gid.z) * size + i32(gid.x);
    let sy = i32(gid.y);
    let texel = textureLoad(src_strip, vec2<i32>(sx, sy), 0);
    textureStore(dst_volume, vec3<i32>(gid), vec4<f32>(texel.rgb, 1.0));
}
