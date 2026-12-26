// Conservative Hi-Z max-depth pyramid generation (R32Float).
// - `copy_depth_mip0`: copies full-resolution 1x hardware depth (`texture_depth_2d`) into mip 0.
// - `copy_depth_mip0_msaa`: conservatively resolves 4x MSAA hardware depth
//   (`texture_depth_multisampled_2d`) via `max(d0, d1, d2, d3)` into mip 0.
// - `downsample_mip`: computes conservative 2x2 max-depth reduction for mip N -> mip N+1,
//   sampling the extra edge column/row whenever `src_dim` is odd so no occluder depth is ever missed.

@group(0) @binding(0) var src_depth: texture_depth_2d;
@group(0) @binding(1) var src_mip: texture_2d<f32>;
@group(0) @binding(2) var dst_mip: texture_storage_2d<r32float, write>;
@group(0) @binding(3) var src_depth_msaa: texture_depth_multisampled_2d;

@compute @workgroup_size(8, 8, 1)
fn copy_depth_mip0(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dst_dim = textureDimensions(dst_mip);
    if gid.x >= dst_dim.x || gid.y >= dst_dim.y {
        return;
    }
    let src_dim = textureDimensions(src_depth);
    let src_max = vec2<i32>(max(src_dim, vec2<u32>(1u)) - vec2<u32>(1u));
    let coord = clamp(vec2<i32>(gid.xy), vec2<i32>(0), src_max);
    let d = textureLoad(src_depth, coord, 0);
    textureStore(dst_mip, vec2<i32>(gid.xy), vec4<f32>(d, 0.0, 0.0, 0.0));
}

@compute @workgroup_size(8, 8, 1)
fn copy_depth_mip0_msaa(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dst_dim = textureDimensions(dst_mip);
    if gid.x >= dst_dim.x || gid.y >= dst_dim.y {
        return;
    }
    let src_dim = textureDimensions(src_depth_msaa);
    let src_max = vec2<i32>(max(src_dim, vec2<u32>(1u)) - vec2<u32>(1u));
    let coord = clamp(vec2<i32>(gid.xy), vec2<i32>(0), src_max);
    let d0 = textureLoad(src_depth_msaa, coord, 0);
    let d1 = textureLoad(src_depth_msaa, coord, 1);
    let d2 = textureLoad(src_depth_msaa, coord, 2);
    let d3 = textureLoad(src_depth_msaa, coord, 3);
    let max_d = max(max(d0, d1), max(d2, d3));
    textureStore(dst_mip, vec2<i32>(gid.xy), vec4<f32>(max_d, 0.0, 0.0, 0.0));
}

@compute @workgroup_size(8, 8, 1)
fn downsample_mip(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dst_dim = textureDimensions(dst_mip);
    if gid.x >= dst_dim.x || gid.y >= dst_dim.y {
        return;
    }
    let src_dim = textureDimensions(src_mip);
    let src_max = vec2<i32>(max(src_dim, vec2<u32>(1u)) - vec2<u32>(1u));
    let base = vec2<i32>(gid.xy) * 2;

    let c00 = min(base + vec2<i32>(0, 0), src_max);
    let c10 = min(base + vec2<i32>(1, 0), src_max);
    let c01 = min(base + vec2<i32>(0, 1), src_max);
    let c11 = min(base + vec2<i32>(1, 1), src_max);

    var max_d = max(
        max(textureLoad(src_mip, c00, 0).r, textureLoad(src_mip, c10, 0).r),
        max(textureLoad(src_mip, c01, 0).r, textureLoad(src_mip, c11, 0).r),
    );

    let odd_x = src_dim.x > 1u && (src_dim.x & 1u) != 0u;
    let odd_y = src_dim.y > 1u && (src_dim.y & 1u) != 0u;

    if odd_x {
        let c20 = min(base + vec2<i32>(2, 0), src_max);
        let c21 = min(base + vec2<i32>(2, 1), src_max);
        max_d = max(
            max_d,
            max(textureLoad(src_mip, c20, 0).r, textureLoad(src_mip, c21, 0).r),
        );
    }
    if odd_y {
        let c02 = min(base + vec2<i32>(0, 2), src_max);
        let c12 = min(base + vec2<i32>(1, 2), src_max);
        max_d = max(
            max_d,
            max(textureLoad(src_mip, c02, 0).r, textureLoad(src_mip, c12, 0).r),
        );
    }
    if odd_x && odd_y {
        let c22 = min(base + vec2<i32>(2, 2), src_max);
        max_d = max(max_d, textureLoad(src_mip, c22, 0).r);
    }

    textureStore(dst_mip, vec2<i32>(gid.xy), vec4<f32>(max_d, 0.0, 0.0, 0.0));
}
