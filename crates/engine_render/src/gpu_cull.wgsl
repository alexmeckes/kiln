// Flat 100%-occupancy single-pass GPU compute frustum + Hi-Z occlusion + distance LOD
// culling over a persistent GPU ObjectTable + MeshDesc storage buffer.
//
// Writes compact 4-byte `u32` `object_id`s into `visible_object_ids` (24x less scatter
// bandwidth than copying 96-byte `Instance` structs) while atomically incrementing
// `DrawIndexedIndirectArgs.instance_count` per mesh/LOD draw bucket.

struct GpuFrustumPlane {
    plane: vec4<f32>,
    abs_plane: vec4<f32>,
    abs_sum: vec4<f32>,
};

struct CullUniforms {
    planes: array<GpuFrustumPlane, 6>,
    // x = item_count, y = indirect_slot_count, z = frustum_finite (0/1), w = hiz_enabled (0/1)
    counts: vec4<u32>,
    // x = mesh_desc_base_u32, y = indirect_template_base_u32, z = item_base_u32, w = item_start
    layout_offsets: vec4<u32>,
    // xyz = camera world position for deterministic distance-based Mesh LOD selection, w = 0.0
    camera_pos: vec4<f32>,
    // Previous frame's primary-view projection matrix for conservative Hi-Z occlusion culling.
    prev_view_proj: mat4x4<f32>,
    // (hiz_width_f32, hiz_height_f32, max_mip_f32, depth_epsilon)
    hiz_params: vec4<f32>,
};

struct GpuInstance {
    data: array<vec4<f32>, 6>,
};

struct GpuAabb {
    min_pos: vec4<f32>,
    max_pos: vec4<f32>,
};

struct DrawIndexedIndirectArgsAtomic {
    index_count: u32,
    instance_count: atomic<u32>,
    first_index: u32,
    base_vertex: i32,
    first_instance: u32,
};

// Binding budget: 5 storage buffers (well under WebGPU's 6-storage-buffer floor).
//  0: uniforms (dynamic offset per frustum / lane)
//  1: object_table (persistent 96-byte Instance storage buffer)
//  2: object_bounds (persistent 32-byte world AABB storage buffer)
//  3: cull_data (packed u32 storage: MeshDesc[16 u32s], IndirectTemplate[5 u32s], CullItem[2 u32s])
//  4: visible_object_ids (4-byte u32 output stream read by vertex shader @location(2))
//  5: indirect_args (DrawIndexedIndirectArgs with atomic instance_count)
//  6: hiz_pyramid (previous frame depth pyramid)
@group(0) @binding(0) var<uniform> uniforms: CullUniforms;
@group(0) @binding(1) var<storage, read> object_table: array<GpuInstance>;
@group(0) @binding(2) var<storage, read> object_bounds: array<GpuAabb>;
@group(0) @binding(3) var<storage, read> cull_data: array<u32>;
@group(0) @binding(4) var<storage, read_write> visible_object_ids: array<u32>;
@group(0) @binding(5) var<storage, read_write> indirect_args: array<DrawIndexedIndirectArgsAtomic>;
@group(0) @binding(6) var hiz_pyramid: texture_2d<f32>;

// MeshDesc stride in `cull_data` (16 u32 words = 64 bytes = 1 GPU cache line):
//  0..4: indirect_slots[0..4]
//  4..8: dst_bases[0..4] (output base in `visible_object_ids` per LOD)
//  8..12: lod_thresholds[0..4] as f32 bits ([t1, t2, t3, FLT_MAX])
//  12: lod_count (1..=4)
//  13: flags (bit 0 = skip frustum test when batch is fully inside frustum)
//  14..16: reserved
const MESH_DESC_STRIDE: u32 = 16u;

// IndirectTemplate stride in `cull_data` (5 u32 words = 20 bytes):
//  0: index_count, 1: 0, 2: first_index, 3: bitcast<u32>(base_vertex), 4: first_instance
const INDIRECT_TEMPLATE_STRIDE: u32 = 5u;

// CullItem stride in `cull_data` (2 u32 words = 8 bytes):
//  0: object_id (index in `object_table` & `object_bounds`)
//  1: (mesh_desc_idx << 2u) | flags (bit 0 = skip_frustum, bit 1 = inactive)
const CULL_ITEM_STRIDE: u32 = 2u;

fn aabb_finite(bmin: vec3<f32>, bmax: vec3<f32>) -> bool {
    let limit = vec3<f32>(3.4028234e38);
    return all(abs(bmin) < limit) && all(abs(bmax) < limit);
}

fn aabb_visible(bmin: vec3<f32>, bmax: vec3<f32>) -> bool {
    if uniforms.counts.z == 0u || !aabb_finite(bmin, bmax) {
        return true;
    }
    let center = (bmin + bmax) * 0.5;
    let half = abs(bmax - bmin) * 0.5;
    let center4 = vec4<f32>(center, 1.0);
    let abs_extent4 = vec4<f32>(abs(center) + half, 1.0);
    for (var i = 0u; i < 6u; i += 1u) {
        let p = uniforms.planes[i];
        let center_dot = dot(p.plane, center4);
        let extent = dot(p.abs_plane.xyz, half);
        let magnitude = dot(p.abs_sum, abs_extent4);
        // Conservative margin wider than CPU f64 test (128 * f32::EPSILON) so f32 rounding
        // never drops a visible object near a frustum boundary.
        let margin = 128.0 * 1.1920929e-7 * max(magnitude, 1.0);
        if center_dot + extent < -margin {
            return false;
        }
    }
    return true;
}

// Conservative previous-frame Hi-Z screen-space AABB occlusion test.
fn aabb_hiz_visible(bmin: vec3<f32>, bmax: vec3<f32>) -> bool {
    if uniforms.counts.w == 0u || !aabb_finite(bmin, bmax) {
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

// Deterministic distance-based LOD selection matching CPU `MeshLodDefinition::sample`
// and `renderer_mesh_lod::select_lod_level` (`levels[0].min_distance == 0.0`).
fn select_lod(dist: f32, lod_count: u32, t1: f32, t2: f32, t3: f32) -> u32 {
    var lod = 0u;
    if lod_count > 1u && dist >= t1 {
        lod = 1u;
    }
    if lod_count > 2u && dist >= t2 {
        lod = 2u;
    }
    if lod_count > 3u && dist >= t3 {
        lod = 3u;
    }
    return lod;
}

// Initialize `indirect_args` templates and zero `instance_count` on GPU before flat culling.
@compute @workgroup_size(64, 1, 1)
fn reset_indirect_args(@builtin(global_invocation_id) gid: vec3<u32>) {
    let slot = gid.x;
    if slot >= uniforms.counts.y {
        return;
    }
    let t_base = uniforms.layout_offsets.y + slot * INDIRECT_TEMPLATE_STRIDE;
    indirect_args[slot].index_count = cull_data[t_base + 0u];
    atomicStore(&indirect_args[slot].instance_count, 0u);
    indirect_args[slot].first_index = cull_data[t_base + 2u];
    indirect_args[slot].base_vertex = bitcast<i32>(cull_data[t_base + 3u]);
    indirect_args[slot].first_instance = cull_data[t_base + 4u];
}

// 1 flat 100%-occupancy compute cull pass over all dispatched objects:
// frustum + Hi-Z occlusion + hidden-instance skip + distance LOD -> writes 4-byte `object_id`s
// into `visible_object_ids` and atomically increments `DrawIndexedIndirectArgs.instance_count`.
@compute @workgroup_size(64, 1, 1)
fn flat_cull_objects(@builtin(global_invocation_id) gid: vec3<u32>) {
    let local_idx = gid.x;
    if local_idx >= uniforms.counts.x {
        return;
    }
    let item_word = uniforms.layout_offsets.z + (uniforms.layout_offsets.w + local_idx) * CULL_ITEM_STRIDE;
    let object_id = cull_data[item_word + 0u];
    let mesh_and_flags = cull_data[item_word + 1u];
    let flags = mesh_and_flags & 3u;
    if (flags & 2u) != 0u {
        return;
    }
    let mesh_idx = mesh_and_flags >> 2u;
    let m_base = uniforms.layout_offsets.x + mesh_idx * MESH_DESC_STRIDE;
    let lod_count = cull_data[m_base + 12u];
    let mesh_flags = cull_data[m_base + 13u];

    let skip_frustum = ((flags | mesh_flags) & 1u) != 0u;
    let hiz_enabled = uniforms.counts.w != 0u;

    let aabb = object_bounds[object_id];
    let bmin = aabb.min_pos.xyz;
    let bmax = aabb.max_pos.xyz;

    // Zero-extent AABB check for in-place deactivated retained objects (`model_rows == 0`).
    if all(bmin == vec3<f32>(0.0)) && all(bmax == vec3<f32>(0.0)) {
        let inst = object_table[object_id];
        if all(inst.data[0] == vec4<f32>(0.0))
            && all(inst.data[1] == vec4<f32>(0.0))
            && all(inst.data[2] == vec4<f32>(0.0))
        {
            return;
        }
    }

    var visible = skip_frustum || aabb_visible(bmin, bmax);
    if visible && hiz_enabled {
        visible = aabb_hiz_visible(bmin, bmax);
    }
    if !visible {
        return;
    }

    var lod = 0u;
    if lod_count > 1u {
        let inst = object_table[object_id];
        let inst_origin = vec3<f32>(inst.data[0].w, inst.data[1].w, inst.data[2].w);
        let dist = distance(uniforms.camera_pos.xyz, inst_origin);
        let t1 = bitcast<f32>(cull_data[m_base + 8u]);
        let t2 = bitcast<f32>(cull_data[m_base + 9u]);
        let t3 = bitcast<f32>(cull_data[m_base + 10u]);
        lod = select_lod(dist, lod_count, t1, t2, t3);
    }

    let indirect_slot = cull_data[m_base + lod];
    let dst_base = cull_data[m_base + 4u + lod];
    let local_slot = atomicAdd(&indirect_args[indirect_slot].instance_count, 1u);
    visible_object_ids[dst_base + local_slot] = object_id;
}

struct CopyObjectParams {
    // x = count, y = dst_base, z = src_base, w = 0
    params: vec4<u32>,
};

@group(1) @binding(0) var<uniform> copy_params: CopyObjectParams;
@group(1) @binding(1) var<storage, read> copy_src_instances: array<GpuInstance>;
@group(1) @binding(2) var<storage, read> copy_src_aabbs: array<GpuAabb>;
@group(1) @binding(3) var<storage, read_write> copy_dst_instances: array<GpuInstance>;
@group(1) @binding(4) var<storage, read_write> copy_dst_aabbs: array<GpuAabb>;

// One-time GPU blit of immutable InstanceSet or mixed-source slices into the persistent
// unified ObjectTable so multi-chunk static sets share one bind group and coalesce into 1 MDI call.
@compute @workgroup_size(64, 1, 1)
fn copy_static_objects(@builtin(global_invocation_id) gid: vec3<u32>) {
    let idx = gid.x;
    if idx >= copy_params.params.x {
        return;
    }
    let src_idx = copy_params.params.z + idx;
    let dst_idx = copy_params.params.y + idx;
    copy_dst_instances[dst_idx] = copy_src_instances[src_idx];
    copy_dst_aabbs[dst_idx] = copy_src_aabbs[src_idx];
}
