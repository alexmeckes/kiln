// GPU compute meshlet culling for large static meshes (>= 512 triangles) stored in
// GeometryMegaBuffer. Performs per-meshlet affine bounding-sphere frustum culling,
// exact local-space normal-cone backface culling, and optional previous-frame Hi-Z
// occlusion culling, emitting compacted DrawIndexedIndirectArgs + 4-byte object_ids
// and atomically incrementing per-group draw counts for multi_draw_indexed_indirect_count.

struct GpuFrustumPlane {
    plane: vec4<f32>,
    abs_plane: vec4<f32>,
    abs_sum: vec4<f32>,
};

struct MeshletCullUniforms {
    planes: array<GpuFrustumPlane, 6>,
    // x = total_tasks, y = group_count, z = frustum_finite (0/1), w = hiz_enabled (0/1)
    counts: vec4<u32>,
    // x = tasks_base_u32, y = groups_base_u32, z = 0, w = 0
    layout_offsets: vec4<u32>,
    // xyz = camera world position, w = 1.0 if perspective, 0.0 if orthographic
    camera_pos: vec4<f32>,
    // xyz = unit camera forward direction (for orthographic backface cone test), w = 0.0
    camera_forward: vec4<f32>,
    // Previous primary view-projection matrix for conservative Hi-Z occlusion culling.
    prev_view_proj: mat4x4<f32>,
    // (hiz_width_f32, hiz_height_f32, max_mip_f32, depth_epsilon)
    hiz_params: vec4<f32>,
};

struct GpuInstance {
    data: array<vec4<f32>, 6>,
};

struct MeshletDesc {
    center_radius: vec4<f32>,
    cone_axis_cutoff: vec4<f32>,
    index_offset: u32,
    index_count: u32,
    vertex_offset: i32,
    _pad: u32,
};

struct DrawIndexedIndirectArgs {
    index_count: u32,
    instance_count: u32,
    first_index: u32,
    base_vertex: i32,
    first_instance: u32,
};

// Keep total storage buffers <= 6 (WebGPU portable floor):
//  0: uniforms
//  1: object_table (read)
//  2: meshlets (read)
//  3: metadata (read) — packs MeshletTask (4 u32s each) and MeshletGroup (4 u32s each)
//  4: out_indirect_args (read_write)
//  5: out_visible_object_ids (read_write)
//  6: out_draw_counts (read_write, atomic<u32>)
//  7: hiz_pyramid (texture_2d<f32>)
@group(0) @binding(0) var<uniform> uniforms: MeshletCullUniforms;
@group(0) @binding(1) var<storage, read> object_table: array<GpuInstance>;
@group(0) @binding(2) var<storage, read> meshlets: array<MeshletDesc>;
@group(0) @binding(3) var<storage, read> metadata: array<u32>;
@group(0) @binding(4) var<storage, read_write> out_indirect_args: array<DrawIndexedIndirectArgs>;
@group(0) @binding(5) var<storage, read_write> out_visible_object_ids: array<u32>;
@group(0) @binding(6) var<storage, read_write> out_draw_counts: array<atomic<u32>>;
@group(0) @binding(7) var hiz_pyramid: texture_2d<f32>;

fn vec3_finite(v: vec3<f32>) -> bool {
    let limit = vec3<f32>(3.4028234e38);
    return all(abs(v) < limit);
}

fn affine_point(r0: vec4<f32>, r1: vec4<f32>, r2: vec4<f32>, p: vec3<f32>) -> vec3<f32> {
    let p4 = vec4<f32>(p, 1.0);
    return vec3<f32>(dot(r0, p4), dot(r1, p4), dot(r2, p4));
}

// Exact affine bounding-sphere frustum test:
// For any affine transform (A, t) and local sphere (c, r),
// max_{|u| <= 1} p.xyz . (A(c + r u) + t) + p.w = p . (Ac + t, 1) + r * |A^T p.xyz|.
fn sphere_frustum_visible(
    world_center: vec3<f32>,
    local_radius: f32,
    col0: vec3<f32>,
    col1: vec3<f32>,
    col2: vec3<f32>,
) -> bool {
    if uniforms.counts.z == 0u || !vec3_finite(world_center) || !(local_radius < 3.4028234e38) {
        return true;
    }
    let center4 = vec4<f32>(world_center, 1.0);
    let abs_extent = (abs(col0) + abs(col1) + abs(col2)) * local_radius;
    let abs_extent4 = vec4<f32>(abs(world_center) + abs_extent, 1.0);
    for (var i = 0u; i < 6u; i += 1u) {
        let p = uniforms.planes[i];
        let center_dot = dot(p.plane, center4);
        let local_p = vec3<f32>(
            dot(p.plane.xyz, col0),
            dot(p.plane.xyz, col1),
            dot(p.plane.xyz, col2),
        );
        let extent = local_radius * length(local_p);
        let magnitude = dot(p.abs_sum, abs_extent4);
        let margin = 128.0 * 1.1920929e-7 * max(magnitude, 1.0);
        if center_dot + extent < -margin {
            return false;
        }
    }
    return true;
}

// Conservative previous-frame Hi-Z occlusion test on the transformed sphere's world AABB.
fn aabb_hiz_visible(bmin: vec3<f32>, bmax: vec3<f32>) -> bool {
    if uniforms.counts.w == 0u || !vec3_finite(bmin) || !vec3_finite(bmax) {
        return true;
    }
    var min_uv = vec2<f32>(1.0, 1.0);
    var max_uv = vec2<f32>(0.0, 0.0);
    var min_z = 1.0;

    for (var i = 0u; i < 8u; i += 1u) {
        let corner = vec3<f32>(
            select(bmin.x, bmax.x, (i & 1u) != 0u),
            select(bmin.y, bmax.y, (i & 2u) != 0u),
            select(bmin.z, bmax.z, (i & 4u) != 0u),
        );
        let clip = uniforms.prev_view_proj * vec4<f32>(corner, 1.0);
        if clip.w <= 0.0 {
            return true;
        }
        let inv_w = 1.0 / clip.w;
        let ndc_z = clip.z * inv_w;
        if ndc_z <= 0.0 {
            return true;
        }
        let uv = vec2<f32>(
            clip.x * inv_w * 0.5 + 0.5,
            0.5 - clip.y * inv_w * 0.5,
        );
        min_uv = min(min_uv, uv);
        max_uv = max(max_uv, uv);
        min_z = min(min_z, ndc_z);
    }

    if max_uv.x < 0.0 || min_uv.x > 1.0 || max_uv.y < 0.0 || min_uv.y > 1.0 {
        return true;
    }

    let clamped_min = clamp(min_uv, vec2<f32>(0.0), vec2<f32>(1.0));
    let clamped_max = clamp(max_uv, vec2<f32>(0.0), vec2<f32>(1.0));

    let hiz_dim = uniforms.hiz_params.xy;
    let max_mip = u32(uniforms.hiz_params.z);
    let epsilon = uniforms.hiz_params.w;

    let rect_px = (clamped_max - clamped_min) * hiz_dim;
    let max_extent = max(rect_px.x, rect_px.y);
    let raw_mip = i32(ceil(log2(max(max_extent, 1.0))));
    var mip = u32(clamp(raw_mip, 0, i32(max_mip)));

    var mip_dim = vec2<i32>(textureDimensions(hiz_pyramid, i32(mip)));
    var max_coord = max(mip_dim - vec2<i32>(1), vec2<i32>(0));
    var min_c = clamp(vec2<i32>(floor(clamped_min * vec2<f32>(mip_dim))), vec2<i32>(0), max_coord);
    var max_c = clamp(vec2<i32>(floor(clamped_max * vec2<f32>(mip_dim))), vec2<i32>(0), max_coord);

    if (max_c.x - min_c.x > 1 || max_c.y - min_c.y > 1) && mip < max_mip {
        mip += 1u;
        mip_dim = vec2<i32>(textureDimensions(hiz_pyramid, i32(mip)));
        max_coord = max(mip_dim - vec2<i32>(1), vec2<i32>(0));
        min_c = clamp(vec2<i32>(floor(clamped_min * vec2<f32>(mip_dim))), vec2<i32>(0), max_coord);
        max_c = clamp(vec2<i32>(floor(clamped_max * vec2<f32>(mip_dim))), vec2<i32>(0), max_coord);
    }

    let d00 = textureLoad(hiz_pyramid, vec2<i32>(min_c.x, min_c.y), i32(mip)).r;
    let d10 = textureLoad(hiz_pyramid, vec2<i32>(max_c.x, min_c.y), i32(mip)).r;
    let d01 = textureLoad(hiz_pyramid, vec2<i32>(min_c.x, max_c.y), i32(mip)).r;
    let d11 = textureLoad(hiz_pyramid, vec2<i32>(max_c.x, max_c.y), i32(mip)).r;
    let max_hiz_depth = max(max(d00, d10), max(d01, d11));

    return min_z <= max_hiz_depth + epsilon;
}

// Exact local-space normal-cone backface test (handles arbitrary non-uniform scale & shear
// whenever det(A) > 0, because (M(p - E)) . ((M^-T) n) == (p - E) . n).
// Returns `true` if the meshlet may contain any frontfacing triangle.
fn meshlet_cone_visible(
    center: vec3<f32>,
    radius: f32,
    cone_axis: vec3<f32>,
    cutoff: f32,
    col0: vec3<f32>,
    col1: vec3<f32>,
    col2: vec3<f32>,
    translation: vec3<f32>,
) -> bool {
    if cutoff >= 0.999 {
        return true;
    }
    let c0 = cross(col1, col2);
    let c1 = cross(col2, col0);
    let c2 = cross(col0, col1);
    let det = dot(col0, c0);
    // Negative determinant flips winding; near-singular matrices skip cone culling.
    if det <= 1e-8 {
        return true;
    }
    let inv_det = 1.0 / det;
    // Rows of A^{-1} are c0 * inv_det, c1 * inv_det, c2 * inv_det.
    if uniforms.camera_pos.w > 0.5 {
        let delta_world = uniforms.camera_pos.xyz - translation;
        let eye_local = vec3<f32>(
            dot(c0, delta_world),
            dot(c1, delta_world),
            dot(c2, delta_world),
        ) * inv_det;
        let to_center = center - eye_local;
        let dist = length(to_center);
        if dist <= radius {
            return true;
        }
        return dot(to_center, cone_axis) < dist * cutoff + radius;
    } else {
        let fwd_world = uniforms.camera_forward.xyz;
        let fwd_local = vec3<f32>(
            dot(c0, fwd_world),
            dot(c1, fwd_world),
            dot(c2, fwd_world),
        ) * inv_det;
        let fwd_len = length(fwd_local);
        if fwd_len <= 1e-8 {
            return true;
        }
        return dot(fwd_local / fwd_len, cone_axis) < cutoff;
    }
}

@compute @workgroup_size(64, 1, 1)
fn cull_meshlets(@builtin(global_invocation_id) gid: vec3<u32>) {
    let task_idx = gid.x;
    if task_idx >= uniforms.counts.x {
        return;
    }
    let t_base = uniforms.layout_offsets.x + task_idx * 4u;
    let object_id = metadata[t_base + 0u];
    let meshlet_idx = metadata[t_base + 1u];
    let group_idx = metadata[t_base + 2u];
    let flags = metadata[t_base + 3u];

    let inst = object_table[object_id];
    let r0 = inst.data[0];
    let r1 = inst.data[1];
    let r2 = inst.data[2];
    // Hidden retained instances have zeroed affine transform rows.
    if all(r0 == vec4<f32>(0.0)) && all(r1 == vec4<f32>(0.0)) && all(r2 == vec4<f32>(0.0)) {
        return;
    }

    let col0 = vec3<f32>(r0.x, r1.x, r2.x);
    let col1 = vec3<f32>(r0.y, r1.y, r2.y);
    let col2 = vec3<f32>(r0.z, r1.z, r2.z);
    let translation = vec3<f32>(r0.w, r1.w, r2.w);

    let m = meshlets[meshlet_idx];
    let local_center = m.center_radius.xyz;
    let local_radius = m.center_radius.w;

    // 1. Normal-cone backface culling (single-sided opaque meshes only).
    if (flags & 1u) != 0u {
        if !meshlet_cone_visible(
            local_center,
            local_radius,
            m.cone_axis_cutoff.xyz,
            m.cone_axis_cutoff.w,
            col0,
            col1,
            col2,
            translation,
        ) {
            return;
        }
    }

    // 2. Per-meshlet affine bounding-sphere frustum culling.
    let world_center = affine_point(r0, r1, r2, local_center);
    if (flags & 2u) == 0u {
        if !sphere_frustum_visible(world_center, local_radius, col0, col1, col2) {
            return;
        }
    }

    // 3. Optional conservative Hi-Z occlusion culling.
    if uniforms.counts.w != 0u {
        let world_half = (abs(col0) + abs(col1) + abs(col2)) * local_radius;
        if !aabb_hiz_visible(world_center - world_half, world_center + world_half) {
            return;
        }
    }

    // 4. Emit compacted indirect draw + 4-byte object_id.
    let g_base = uniforms.layout_offsets.y + group_idx * 4u;
    let indirect_base = metadata[g_base + 0u];
    let obj_id_base = metadata[g_base + 1u];
    let max_draws = metadata[g_base + 2u];
    let dst = atomicAdd(&out_draw_counts[group_idx], 1u);
    if dst < max_draws {
        let out_obj_slot = obj_id_base + dst;
        out_visible_object_ids[out_obj_slot] = object_id;
        out_indirect_args[indirect_base + dst] = DrawIndexedIndirectArgs(
            m.index_count,
            1u,
            m.index_offset,
            m.vertex_offset,
            out_obj_slot,
        );
    }
}
