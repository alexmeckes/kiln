// Tiled Forward+ compute light culling shader (2D frustum fallback + 2.5D depth-bounded).
//
// - `main` (@workgroup_size(8, 8, 1)): 1 thread per 16x16 tile frustum-only culling
//   (used when Z-prepass is disabled, on secondary views, pixel mode, or constrained adapters).
// - `main_depth_25d` / `main_depth_25d_msaa` (@workgroup_size(16, 16, 1)): 1 workgroup per
//   16x16 tile (256 threads = 1 thread per pixel) reading completed Z-prepass hardware depth
//   to compute tight LDS `tile_min_z` / `tile_max_z` AND a 32-bit occupied depth bitmask
//   (`wg_depth_mask`) across `[tile_min_z, tile_max_z]`, culling lights in empty depth gaps
//   between foreground and background geometry (classic 2.5D Forward+) with deterministic
//   ascending light index output.

const TILE_SIZE: u32 = 16u;
const MAX_TILED_LIGHTS: u32 = 256u;
const MAX_LIGHTS_PER_TILE: u32 = 32u;
const TILE_LIGHT_LIST_STRIDE: u32 = 33u; // [count, idx_0, ..., idx_31]
const FLT_MAX_BITS: u32 = 0x7f7fffffu;

struct CullParams {
    view: mat4x4<f32>,
    inv_projection: mat4x4<f32>,
    viewport_tiles: vec4<u32>, // (viewport_width, viewport_height, tiles_x, tiles_y)
    light_info: vec4<u32>,     // (light_count, max_lights_per_tile, tile_size, 0)
};

struct LocalLight {
    position_range: vec4<f32>,
    color_intensity: vec4<f32>,
    direction_outer: vec4<f32>,
    inner_kind: vec4<f32>,
    area_x: vec4<f32>,
    area_y: vec4<f32>,
};

struct TileFrustum {
    p_left: vec4<f32>,
    p_right: vec4<f32>,
    p_top: vec4<f32>,
    p_bottom: vec4<f32>,
    p_near: vec4<f32>,
    p_far: vec4<f32>,
};

@group(0) @binding(0) var<uniform> params: CullParams;
@group(0) @binding(1) var<storage, read> lights: array<LocalLight>;
@group(0) @binding(2) var<storage, read_write> tile_light_lists: array<u32>;
@group(0) @binding(3) var depth_tex: texture_depth_2d;
@group(0) @binding(4) var depth_tex_msaa: texture_depth_multisampled_2d;

// Workgroup LDS state for 2.5D depth-bounded tile culling (@workgroup_size(16, 16, 1)).
var<workgroup> wg_min_z_u32: atomic<u32>;
var<workgroup> wg_max_z_u32: atomic<u32>;
var<workgroup> wg_depth_mask: atomic<u32>;
var<workgroup> wg_light_bits: array<atomic<u32>, 8>;

fn unproject_view(inv_proj: mat4x4<f32>, ndc: vec3<f32>) -> vec3<f32> {
    let p = inv_proj * vec4<f32>(ndc, 1.0);
    return p.xyz / p.w;
}

fn depth_to_view_dist(inv_proj: mat4x4<f32>, ndc_xy: vec2<f32>, ndc_d: f32) -> f32 {
    let p = inv_proj * vec4<f32>(ndc_xy, ndc_d, 1.0);
    let view_z = p.z / select(p.w, 1.0, abs(p.w) < 1e-6);
    return max(-view_z, 0.0);
}

fn make_plane(p0: vec3<f32>, e1: vec3<f32>, e2: vec3<f32>) -> vec4<f32> {
    let n = cross(e1, e2);
    let len_sq = dot(n, n);
    let unit = select(vec3<f32>(0.0, 0.0, 0.0), n * inverseSqrt(len_sq), len_sq > 1e-20);
    return vec4<f32>(unit, -dot(unit, p0));
}

fn build_tile_frustum(tx: u32, ty: u32, vp_w: f32, vp_h: f32, tile_sz: u32, inv_p: mat4x4<f32>) -> TileFrustum {
    let px0 = f32(tx * tile_sz);
    let py0 = f32(ty * tile_sz);
    let px1 = min(f32((tx + 1u) * tile_sz), vp_w);
    let py1 = min(f32((ty + 1u) * tile_sz), vp_h);

    // NDC coordinates: x in [-1, 1] left-to-right, y in [-1, 1] bottom-to-top
    // (pixel y=0 at top maps to ndc_y=+1).
    let ndc_x0 = (px0 / vp_w) * 2.0 - 1.0;
    let ndc_x1 = (px1 / vp_w) * 2.0 - 1.0;
    let ndc_y_top = 1.0 - (py0 / vp_h) * 2.0;
    let ndc_y_bot = 1.0 - (py1 / vp_h) * 2.0;

    let ntl = unproject_view(inv_p, vec3<f32>(ndc_x0, ndc_y_top, 0.0));
    let ntr = unproject_view(inv_p, vec3<f32>(ndc_x1, ndc_y_top, 0.0));
    let nbl = unproject_view(inv_p, vec3<f32>(ndc_x0, ndc_y_bot, 0.0));
    let nbr = unproject_view(inv_p, vec3<f32>(ndc_x1, ndc_y_bot, 0.0));
    let ftl = unproject_view(inv_p, vec3<f32>(ndc_x0, ndc_y_top, 1.0));
    let ftr = unproject_view(inv_p, vec3<f32>(ndc_x1, ndc_y_top, 1.0));
    let fbl = unproject_view(inv_p, vec3<f32>(ndc_x0, ndc_y_bot, 1.0));
    let fbr = unproject_view(inv_p, vec3<f32>(ndc_x1, ndc_y_bot, 1.0));

    // Inward-pointing frustum planes in right-handed view space (-Z forward, +X right, +Y up).
    let p_left = make_plane(nbl, fbl - nbl, ftl - fbl);
    let p_right = make_plane(nbr, ftr - fbr, fbr - nbr);
    let p_top = make_plane(ntl, ftl - ntl, ftr - ftl);
    let p_bottom = make_plane(nbl, fbr - fbl, fbl - nbl);
    let near_z = max(max(ntl.z, ntr.z), max(nbl.z, nbr.z));
    let far_z = min(min(ftl.z, ftr.z), min(fbl.z, fbr.z));
    let p_near = vec4<f32>(0.0, 0.0, -1.0, near_z);
    let p_far = vec4<f32>(0.0, 0.0, 1.0, -far_z);
    return TileFrustum(p_left, p_right, p_top, p_bottom, p_near, p_far);
}

fn light_effective_radius(light: LocalLight) -> f32 {
    var radius = light.position_range.w;
    if light.inner_kind.y > 1.5 {
        // Rect light: conservative sphere covering all 4 Gauss sample emitters.
        radius += length(light.area_x.xyz) + length(light.area_y.xyz);
    }
    return radius;
}

fn light_in_frustum(frustum: TileFrustum, center_view: vec3<f32>, radius: f32) -> bool {
    let neg_r = -radius;
    if dot(frustum.p_near.xyz, center_view) + frustum.p_near.w < neg_r { return false; }
    if dot(frustum.p_far.xyz, center_view) + frustum.p_far.w < neg_r { return false; }
    if dot(frustum.p_left.xyz, center_view) + frustum.p_left.w < neg_r { return false; }
    if dot(frustum.p_right.xyz, center_view) + frustum.p_right.w < neg_r { return false; }
    if dot(frustum.p_top.xyz, center_view) + frustum.p_top.w < neg_r { return false; }
    if dot(frustum.p_bottom.xyz, center_view) + frustum.p_bottom.w < neg_r { return false; }
    return true;
}

fn depth_slice_bit(z_pos: f32, min_z: f32, z_span: f32) -> u32 {
    if z_span <= 1e-5 {
        return 0u;
    }
    return min(u32(clamp((z_pos - min_z) / z_span, 0.0, 1.0) * 32.0), 31u);
}

fn test_light_25d(
    frustum: TileFrustum,
    light: LocalLight,
    min_z: f32,
    max_z: f32,
    depth_mask: u32,
) -> bool {
    let radius = light_effective_radius(light);
    if radius <= 0.0 {
        return false;
    }
    let center_view = (params.view * vec4<f32>(light.position_range.xyz, 1.0)).xyz;
    let z_span = max(max_z - min_z, 0.0);
    let eps = max(z_span * 1e-4, 1e-3);
    let light_z_pos = -center_view.z;
    let light_min_z = light_z_pos - radius - eps;
    let light_max_z = light_z_pos + radius + eps;
    if light_max_z < min_z || light_min_z > max_z {
        return false;
    }
    var light_mask = 1u;
    if z_span > 1e-5 {
        let b0 = min(u32(clamp((light_min_z - min_z) / z_span, 0.0, 1.0) * 32.0), 31u);
        let b1 = min(u32(clamp((light_max_z - min_z) / z_span, 0.0, 1.0) * 32.0), 31u);
        let width = b1 - b0 + 1u;
        let bits = select((1u << (width & 31u)) - 1u, 0xffffffffu, width >= 32u);
        light_mask = bits << b0;
    }
    if (depth_mask & light_mask) == 0u {
        return false;
    }
    return light_in_frustum(frustum, center_view, radius);
}

fn emit_sorted_tile_lights(tile_index: u32, max_per_tile: u32) {
    let base = tile_index * TILE_LIGHT_LIST_STRIDE;
    var count = 0u;
    for (var w = 0u; w < 8u; w += 1u) {
        var mask = atomicLoad(&wg_light_bits[w]);
        while mask != 0u && count < max_per_tile {
            let bit = firstTrailingBit(mask);
            tile_light_lists[base + 1u + count] = (w << 5u) | bit;
            count += 1u;
            mask = mask & (mask - 1u);
        }
    }
    tile_light_lists[base] = count;
}

@compute @workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let tx = gid.x;
    let ty = gid.y;
    let tiles_x = params.viewport_tiles.z;
    let tiles_y = params.viewport_tiles.w;
    if tx >= tiles_x || ty >= tiles_y {
        return;
    }

    let vp_w = max(f32(params.viewport_tiles.x), 1.0);
    let vp_h = max(f32(params.viewport_tiles.y), 1.0);
    let tile_sz = max(params.light_info.z, 1u);
    let frustum = build_tile_frustum(tx, ty, vp_w, vp_h, tile_sz, params.inv_projection);

    let tile_index = ty * tiles_x + tx;
    let base = tile_index * TILE_LIGHT_LIST_STRIDE;
    let light_count = min(params.light_info.x, MAX_TILED_LIGHTS);
    let max_per_tile = min(params.light_info.y, MAX_LIGHTS_PER_TILE);

    var count = 0u;
    for (var i = 0u; i < light_count; i += 1u) {
        let light = lights[i];
        let radius = light_effective_radius(light);
        if radius <= 0.0 {
            continue;
        }
        let center_view = (params.view * vec4<f32>(light.position_range.xyz, 1.0)).xyz;
        if !light_in_frustum(frustum, center_view, radius) {
            continue;
        }
        if count < max_per_tile {
            tile_light_lists[base + 1u + count] = i;
            count += 1u;
        }
    }
    tile_light_lists[base] = count;
}

@compute @workgroup_size(16, 16, 1)
fn main_depth_25d(
    @builtin(workgroup_id) wg_id: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(local_invocation_index) lidx: u32,
) {
    let tx = wg_id.x;
    let ty = wg_id.y;
    let tiles_x = params.viewport_tiles.z;
    let tiles_y = params.viewport_tiles.w;
    if tx >= tiles_x || ty >= tiles_y {
        return;
    }

    if lidx == 0u {
        atomicStore(&wg_min_z_u32, FLT_MAX_BITS);
        atomicStore(&wg_max_z_u32, 0u);
        atomicStore(&wg_depth_mask, 0u);
    }
    if lidx < 8u {
        atomicStore(&wg_light_bits[lidx], 0u);
    }
    workgroupBarrier();

    let vp_w_u = max(params.viewport_tiles.x, 1u);
    let vp_h_u = max(params.viewport_tiles.y, 1u);
    let vp_w = f32(vp_w_u);
    let vp_h = f32(vp_h_u);
    let px = tx * TILE_SIZE + lid.x;
    let py = ty * TILE_SIZE + lid.y;
    let in_bounds = px < vp_w_u && py < vp_h_u;

    var has_sample = false;
    var sample_z_pos = 0.0;
    if in_bounds {
        let depth_dim = textureDimensions(depth_tex);
        let d_coord = clamp(
            vec2<i32>(i32(px), i32(py)),
            vec2<i32>(0),
            vec2<i32>(max(depth_dim, vec2<u32>(1u)) - vec2<u32>(1u)),
        );
        let d = textureLoad(depth_tex, d_coord, 0);
        if d < 0.999999 {
            let ndc_xy = vec2<f32>(
                ((f32(px) + 0.5) / vp_w) * 2.0 - 1.0,
                1.0 - ((f32(py) + 0.5) / vp_h) * 2.0,
            );
            sample_z_pos = depth_to_view_dist(params.inv_projection, ndc_xy, d);
            has_sample = true;
            let z_bits = bitcast<u32>(sample_z_pos);
            atomicMin(&wg_min_z_u32, z_bits);
            atomicMax(&wg_max_z_u32, z_bits);
        }
    }
    workgroupBarrier();

    let min_bits = atomicLoad(&wg_min_z_u32);
    let max_bits = atomicLoad(&wg_max_z_u32);
    let min_z = bitcast<f32>(min_bits);
    let max_z = bitcast<f32>(max_bits);
    let has_geometry = min_bits != FLT_MAX_BITS && max_z >= min_z;
    let z_span = max(max_z - min_z, 0.0);

    if has_geometry && has_sample {
        let bit = depth_slice_bit(sample_z_pos, min_z, z_span);
        atomicOr(&wg_depth_mask, 1u << bit);
    }
    workgroupBarrier();

    let depth_mask = atomicLoad(&wg_depth_mask);
    let light_count = min(params.light_info.x, MAX_TILED_LIGHTS);
    let max_per_tile = min(params.light_info.y, MAX_LIGHTS_PER_TILE);

    if has_geometry && depth_mask != 0u && lidx < light_count {
        let tile_sz = max(params.light_info.z, 1u);
        let frustum = build_tile_frustum(tx, ty, vp_w, vp_h, tile_sz, params.inv_projection);
        if test_light_25d(frustum, lights[lidx], min_z, max_z, depth_mask) {
            atomicOr(&wg_light_bits[lidx >> 5u], 1u << (lidx & 31u));
        }
    }
    workgroupBarrier();

    if lidx == 0u {
        emit_sorted_tile_lights(ty * tiles_x + tx, max_per_tile);
    }
}

@compute @workgroup_size(16, 16, 1)
fn main_depth_25d_msaa(
    @builtin(workgroup_id) wg_id: vec3<u32>,
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(local_invocation_index) lidx: u32,
) {
    let tx = wg_id.x;
    let ty = wg_id.y;
    let tiles_x = params.viewport_tiles.z;
    let tiles_y = params.viewport_tiles.w;
    if tx >= tiles_x || ty >= tiles_y {
        return;
    }

    if lidx == 0u {
        atomicStore(&wg_min_z_u32, FLT_MAX_BITS);
        atomicStore(&wg_max_z_u32, 0u);
        atomicStore(&wg_depth_mask, 0u);
    }
    if lidx < 8u {
        atomicStore(&wg_light_bits[lidx], 0u);
    }
    workgroupBarrier();

    let vp_w_u = max(params.viewport_tiles.x, 1u);
    let vp_h_u = max(params.viewport_tiles.y, 1u);
    let vp_w = f32(vp_w_u);
    let vp_h = f32(vp_h_u);
    let px = tx * TILE_SIZE + lid.x;
    let py = ty * TILE_SIZE + lid.y;
    let in_bounds = px < vp_w_u && py < vp_h_u;

    var sample_valid = array<bool, 4>(false, false, false, false);
    var sample_z = array<f32, 4>(0.0, 0.0, 0.0, 0.0);
    if in_bounds {
        let depth_dim = textureDimensions(depth_tex_msaa);
        let d_coord = clamp(
            vec2<i32>(i32(px), i32(py)),
            vec2<i32>(0),
            vec2<i32>(max(depth_dim, vec2<u32>(1u)) - vec2<u32>(1u)),
        );
        let ndc_xy = vec2<f32>(
            ((f32(px) + 0.5) / vp_w) * 2.0 - 1.0,
            1.0 - ((f32(py) + 0.5) / vp_h) * 2.0,
        );
        for (var s = 0u; s < 4u; s += 1u) {
            let d = textureLoad(depth_tex_msaa, d_coord, i32(s));
            if d < 0.999999 {
                let z_pos = depth_to_view_dist(params.inv_projection, ndc_xy, d);
                sample_valid[s] = true;
                sample_z[s] = z_pos;
                let z_bits = bitcast<u32>(z_pos);
                atomicMin(&wg_min_z_u32, z_bits);
                atomicMax(&wg_max_z_u32, z_bits);
            }
        }
    }
    workgroupBarrier();

    let min_bits = atomicLoad(&wg_min_z_u32);
    let max_bits = atomicLoad(&wg_max_z_u32);
    let min_z = bitcast<f32>(min_bits);
    let max_z = bitcast<f32>(max_bits);
    let has_geometry = min_bits != FLT_MAX_BITS && max_z >= min_z;
    let z_span = max(max_z - min_z, 0.0);

    if has_geometry && in_bounds {
        var local_mask = 0u;
        for (var s = 0u; s < 4u; s += 1u) {
            if sample_valid[s] {
                local_mask |= 1u << depth_slice_bit(sample_z[s], min_z, z_span);
            }
        }
        if local_mask != 0u {
            atomicOr(&wg_depth_mask, local_mask);
        }
    }
    workgroupBarrier();

    let depth_mask = atomicLoad(&wg_depth_mask);
    let light_count = min(params.light_info.x, MAX_TILED_LIGHTS);
    let max_per_tile = min(params.light_info.y, MAX_LIGHTS_PER_TILE);

    if has_geometry && depth_mask != 0u && lidx < light_count {
        let tile_sz = max(params.light_info.z, 1u);
        let frustum = build_tile_frustum(tx, ty, vp_w, vp_h, tile_sz, params.inv_projection);
        if test_light_25d(frustum, lights[lidx], min_z, max_z, depth_mask) {
            atomicOr(&wg_light_bits[lidx >> 5u], 1u << (lidx & 31u));
        }
    }
    workgroupBarrier();

    if lidx == 0u {
        emit_sorted_tile_lights(ty * tiles_x + tx, max_per_tile);
    }
}
