// Deterministic, order-preserving GPU compute frustum culling and DrawIndexedIndirectArgs
// generation for large instanced opaque batches (WebGPU / Metal / Vulkan / DX12).

struct GpuFrustumPlane {
    plane: vec4<f32>,
    abs_plane: vec4<f32>,
    abs_sum: vec4<f32>,
};

struct CullUniforms {
    planes: array<GpuFrustumPlane, 6>,
    // x = batch_count, y = total_wgs, z = frustum_finite (0/1), w = wg_desc_base (in u32s)
    counts: vec4<u32>,
    // x = wg_totals_base (in u32s), y = wg_offsets_base (in u32s), z = batch_desc_base (in u32s), w = reserved
    scratch_layout: vec4<u32>,
};

struct GpuInstance {
    data: array<vec4<f32>, 9>,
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

var<workgroup> shared_scan: array<u32, 64>;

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

    let b_base = uniforms.scratch_layout.z + local_batch * 8u;
    let src_start = metadata[b_base + 0u];
    let count = metadata[b_base + 1u];
    let scratch_start = metadata[b_base + 7u];

    let local_idx = local_wg * 64u + lid;
    var vis = 0u;
    if local_idx < count {
        let aabb = src_aabbs[src_start + local_idx];
        if aabb_visible(aabb.min_pos.xyz, aabb.max_pos.xyz) {
            vis = 1u;
        }
    }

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
        scratch[uniforms.scratch_layout.x + wg_id] = inclusive;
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
    let b_base = uniforms.scratch_layout.z + local_batch * 8u;
    let dst_start = metadata[b_base + 2u];
    let index_count = metadata[b_base + 3u];
    let wg_start = metadata[b_base + 4u];
    let wg_count = metadata[b_base + 5u];
    let indirect_slot = metadata[b_base + 6u];

    let totals_base = uniforms.scratch_layout.x;
    let offsets_base = uniforms.scratch_layout.y;

    var running_total = 0u;
    var chunk = 0u;
    loop {
        if chunk >= wg_count {
            break;
        }
        let w = chunk + lid;
        var val = 0u;
        if w < wg_count {
            val = scratch[totals_base + wg_start + w];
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
            scratch[offsets_base + wg_start + w] = running_total + exclusive;
        }
        let chunk_total = shared_scan[63u];
        workgroupBarrier();
        running_total += chunk_total;
        chunk += 64u;
    }

    if lid == 0u {
        indirect_args[indirect_slot] = DrawIndexedIndirectArgs(
            index_count,
            running_total,
            0u,
            0,
            dst_start,
        );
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

    let b_base = uniforms.scratch_layout.z + local_batch * 8u;
    let src_start = metadata[b_base + 0u];
    let count = metadata[b_base + 1u];
    let dst_start = metadata[b_base + 2u];
    let scratch_start = metadata[b_base + 7u];

    let local_idx = local_wg * 64u + lid;
    if local_idx < count {
        let packed = scratch[scratch_start + local_idx];
        if (packed & 0x80000000u) != 0u {
            let local_offset = packed & 0x7FFFFFFFu;
            let wg_offset = scratch[uniforms.scratch_layout.y + wg_id];
            let dst_idx = dst_start + wg_offset + local_offset;
            dst_instances[dst_idx] = src_instances[src_start + local_idx];
        }
    }
}
