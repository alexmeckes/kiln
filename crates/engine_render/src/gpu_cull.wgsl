// Deterministic, order-preserving GPU compute frustum culling, distance-based Mesh LOD
// selection, and DrawIndexedIndirectArgs compaction for large instanced opaque and shadow
// batches (WebGPU / Metal / Vulkan / DX12).

struct GpuFrustumPlane {
    plane: vec4<f32>,
    abs_plane: vec4<f32>,
    abs_sum: vec4<f32>,
};

struct CullUniforms {
    planes: array<GpuFrustumPlane, 6>,
    // x = batch_count, y = total_wgs, z = frustum_finite (0/1), w = wg_desc_base (in u32s)
    counts: vec4<u32>,
    // x = wg_totals_base (in u32s), y = wg_offsets_base (in u32s), z = batch_desc_base (in u32s), w = hiz_enabled (0/1)
    scratch_layout: vec4<u32>,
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

struct DrawIndexedIndirectArgs {
    index_count: u32,
    instance_count: u32,
    first_index: u32,
    base_vertex: i32,
    first_instance: u32,
};

@group(0) @binding(0) var<uniform> uniforms: CullUniforms;
@group(0) @binding(1) var<storage, read> src_instances: array<GpuInstance>;
@group(0) @binding(2) var<storage, read> src_aabbs: array<GpuAabb>;
@group(0) @binding(3) var<storage, read> metadata: array<u32>;
@group(0) @binding(4) var<storage, read_write> dst_instances: array<GpuInstance>;
@group(0) @binding(5) var<storage, read_write> indirect_args: array<DrawIndexedIndirectArgs>;
@group(0) @binding(6) var<storage, read_write> scratch: array<u32>;
@group(0) @binding(7) var hiz_pyramid: texture_2d<f32>;

var<workgroup> shared_scan: array<u32, 64>;

// Batch descriptor stride in `metadata` (28 u32 words = 112 bytes):
//  0: src_start
//  1: count
//  2: dst_start
//  3: wg_start
//  4: wg_count
//  5: scratch_start
//  6: lod_count (1..=4)
//  7: flags (bit 0 = skip frustum test when batch AABB is fully inside frustum)
//  8..12: indirect_slots[0..4]
// 12..16: index_counts[0..4]
// 16..20: lod_thresholds[0..4] as f32 bits ([t1, t2, t3, FLT_MAX])
// 20..24: first_indices[0..4] (u32, non-zero for shared geometry mega-buffer parts)
// 24..28: base_vertices[0..4] (i32 bitcast to u32, non-zero for shared geometry mega-buffer parts)
const BATCH_DESC_STRIDE: u32 = 28u;
const MAX_LOD_LEVELS: u32 = 4u;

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
        // never drops a visible instance near a frustum boundary.
        let margin = 128.0 * 1.1920929e-7 * max(magnitude, 1.0);
        if center_dot + extent < -margin {
            return false;
        }
    }
    return true;
}

// Conservative previous-frame Hi-Z screen-space AABB occlusion test.
// Projects all 8 world-space AABB corners with `prev_view_proj`, skips culling if any
// corner lies behind or on the near plane (`w <= 0` or `ndc_z <= 0`) or outside the
// previous screen rect, selects the mip level where the projected footprint fits in
// <= 2x2 texels, and culls only when `min_aabb_depth > max_hiz_depth + epsilon`.
fn aabb_hiz_visible(bmin: vec3<f32>, bmax: vec3<f32>) -> bool {
    if uniforms.scratch_layout.w == 0u || !aabb_finite(bmin, bmax) {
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

@compute @workgroup_size(64)
fn cull_and_local_scan(
    @builtin(workgroup_id) wg_id_vec: vec3<u32>,
    @builtin(local_invocation_id) lid_vec: vec3<u32>,
) {
    let wg_id = wg_id_vec.x;
    let lid = lid_vec.x;
    if wg_id >= uniforms.counts.y {
        return;
    }
    let wg_meta_base = uniforms.counts.w + wg_id * 2u;
    let local_batch = metadata[wg_meta_base];
    let local_wg = metadata[wg_meta_base + 1u];

    let b_base = uniforms.scratch_layout.z + local_batch * BATCH_DESC_STRIDE;
    let src_start = metadata[b_base + 0u];
    let count = metadata[b_base + 1u];
    let scratch_start = metadata[b_base + 5u];
    let lod_count = metadata[b_base + 6u];
    let flags = metadata[b_base + 7u];

    let local_idx = local_wg * 64u + lid;
    var vis = 0u;
    var selected_lod = 0u;
    if local_idx < count {
        let skip_frustum = (flags & 1u) != 0u;
        let hiz_enabled = uniforms.scratch_layout.w != 0u;
        var visible = skip_frustum;
        var aabb: GpuAabb;
        if !visible || hiz_enabled {
            aabb = src_aabbs[src_start + local_idx];
        }
        if !visible {
            visible = aabb_visible(aabb.min_pos.xyz, aabb.max_pos.xyz);
        }
        if visible && hiz_enabled {
            visible = aabb_hiz_visible(aabb.min_pos.xyz, aabb.max_pos.xyz);
        }
        if visible {
            vis = 1u;
            if lod_count > 1u {
                let inst = src_instances[src_start + local_idx];
                let inst_origin = vec3<f32>(inst.data[0].w, inst.data[1].w, inst.data[2].w);
                let dist = distance(uniforms.camera_pos.xyz, inst_origin);
                let t1 = bitcast<f32>(metadata[b_base + 16u]);
                let t2 = bitcast<f32>(metadata[b_base + 17u]);
                let t3 = bitcast<f32>(metadata[b_base + 18u]);
                selected_lod = select_lod(dist, lod_count, t1, t2, t3);
            }
        }
    }

    if lod_count <= 1u {
        shared_scan[lid] = vis;
        workgroupBarrier();
        for (var offset = 1u; offset < 64u; offset <<= 1u) {
            var val = shared_scan[lid];
            if lid >= offset {
                val += shared_scan[lid - offset];
            }
            workgroupBarrier();
            shared_scan[lid] = val;
            workgroupBarrier();
        }
        let inclusive = shared_scan[lid];
        let exclusive = inclusive - vis;
        if local_idx < count {
            scratch[scratch_start + local_idx] = (vis << 31u) | exclusive;
        }
        if lid == 63u {
            scratch[uniforms.scratch_layout.x + wg_id * MAX_LOD_LEVELS] = inclusive;
        }
        return;
    }

    var my_local_offset = 0u;
    for (var lod = 0u; lod < lod_count; lod += 1u) {
        let flag = select(0u, 1u, vis == 1u && selected_lod == lod);
        shared_scan[lid] = flag;
        workgroupBarrier();
        for (var offset = 1u; offset < 64u; offset <<= 1u) {
            var val = shared_scan[lid];
            if lid >= offset {
                val += shared_scan[lid - offset];
            }
            workgroupBarrier();
            shared_scan[lid] = val;
            workgroupBarrier();
        }
        let inclusive = shared_scan[lid];
        let exclusive = inclusive - flag;
        if flag == 1u {
            my_local_offset = exclusive;
        }
        if lid == 63u {
            scratch[uniforms.scratch_layout.x + wg_id * MAX_LOD_LEVELS + lod] = inclusive;
        }
        workgroupBarrier();
    }

    if local_idx < count {
        if vis == 1u {
            scratch[scratch_start + local_idx] = 0x80000000u | (selected_lod << 29u) | my_local_offset;
        } else {
            scratch[scratch_start + local_idx] = 0u;
        }
    }
}

@compute @workgroup_size(64)
fn scan_batch_workgroups(
    @builtin(workgroup_id) wg_id_vec: vec3<u32>,
    @builtin(local_invocation_id) lid_vec: vec3<u32>,
) {
    let local_batch = wg_id_vec.x;
    let lid = lid_vec.x;
    if local_batch >= uniforms.counts.x {
        return;
    }
    let b_base = uniforms.scratch_layout.z + local_batch * BATCH_DESC_STRIDE;
    let dst_start = metadata[b_base + 2u];
    let wg_start = metadata[b_base + 3u];
    let wg_count = metadata[b_base + 4u];
    let lod_count = metadata[b_base + 6u];

    let totals_base = uniforms.scratch_layout.x;
    let offsets_base = uniforms.scratch_layout.y;

    var lod_dst_base = dst_start;
    for (var lod = 0u; lod < lod_count; lod += 1u) {
        var running_total = 0u;
        var chunk = 0u;
        loop {
            if chunk >= wg_count {
                break;
            }
            let w = chunk + lid;
            var val = 0u;
            if w < wg_count {
                val = scratch[totals_base + (wg_start + w) * MAX_LOD_LEVELS + lod];
            }
            shared_scan[lid] = val;
            workgroupBarrier();
            for (var offset = 1u; offset < 64u; offset <<= 1u) {
                var sum = shared_scan[lid];
                if lid >= offset {
                    sum += shared_scan[lid - offset];
                }
                workgroupBarrier();
                shared_scan[lid] = sum;
                workgroupBarrier();
            }
            let inclusive = shared_scan[lid];
            let exclusive = inclusive - val;
            if w < wg_count {
                scratch[offsets_base + (wg_start + w) * MAX_LOD_LEVELS + lod] =
                    lod_dst_base + running_total + exclusive;
            }
            let chunk_total = shared_scan[63u];
            workgroupBarrier();
            running_total += chunk_total;
            chunk += 64u;
        }

        if lid == 0u {
            let indirect_slot = metadata[b_base + 8u + lod];
            let index_count = metadata[b_base + 12u + lod];
            let first_index = metadata[b_base + 20u + lod];
            let base_vertex = bitcast<i32>(metadata[b_base + 24u + lod]);
            indirect_args[indirect_slot] = DrawIndexedIndirectArgs(
                index_count,
                running_total,
                first_index,
                base_vertex,
                lod_dst_base,
            );
        }
        lod_dst_base += running_total;
        workgroupBarrier();
    }
}

@compute @workgroup_size(64)
fn scatter_instances(
    @builtin(workgroup_id) wg_id_vec: vec3<u32>,
    @builtin(local_invocation_id) lid_vec: vec3<u32>,
) {
    let wg_id = wg_id_vec.x;
    let lid = lid_vec.x;
    if wg_id >= uniforms.counts.y {
        return;
    }
    let wg_meta_base = uniforms.counts.w + wg_id * 2u;
    let local_batch = metadata[wg_meta_base];
    let local_wg = metadata[wg_meta_base + 1u];

    let b_base = uniforms.scratch_layout.z + local_batch * BATCH_DESC_STRIDE;
    let src_start = metadata[b_base + 0u];
    let count = metadata[b_base + 1u];
    let scratch_start = metadata[b_base + 5u];

    let local_idx = local_wg * 64u + lid;
    if local_idx < count {
        let packed = scratch[scratch_start + local_idx];
        if (packed & 0x80000000u) != 0u {
            let lod = (packed >> 29u) & 3u;
            let local_offset = packed & 0x1FFFFFFFu;
            let wg_dst_base = scratch[uniforms.scratch_layout.y + wg_id * MAX_LOD_LEVELS + lod];
            let dst_idx = wg_dst_base + local_offset;
            dst_instances[dst_idx] = src_instances[src_start + local_idx];
        }
    }
}
