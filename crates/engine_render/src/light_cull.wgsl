// Tiled Forward+ compute light culling shader.
//
// Partitions the viewport into 16x16 pixel tiles, constructs each tile's 6
// view-space frustum planes (4 side planes + near + far) from the inverse
// projection matrix (supporting both perspective and orthographic cameras),
// and tests up to 256 active local lights' bounding spheres in view space.
//
// Uses 1 thread per tile (@workgroup_size(8, 8, 1)) for zero atomic contention
// and deterministic ascending light index ordering matching CPU reference tests.

const TILE_SIZE: u32 = 16u;
const MAX_TILED_LIGHTS: u32 = 256u;
const MAX_LIGHTS_PER_TILE: u32 = 32u;
const TILE_LIGHT_LIST_STRIDE: u32 = 33u; // [count, idx_0, ..., idx_31]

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

@group(0) @binding(0) var<uniform> params: CullParams;
@group(0) @binding(1) var<storage, read> lights: array<LocalLight>;
@group(0) @binding(2) var<storage, read_write> tile_light_lists: array<u32>;

fn unproject_view(inv_proj: mat4x4<f32>, ndc: vec3<f32>) -> vec3<f32> {
    let p = inv_proj * vec4<f32>(ndc, 1.0);
    return p.xyz / p.w;
}

fn make_plane(p0: vec3<f32>, e1: vec3<f32>, e2: vec3<f32>) -> vec4<f32> {
    let n = cross(e1, e2);
    let len_sq = dot(n, n);
    let unit = select(vec3<f32>(0.0, 0.0, 0.0), n * inverseSqrt(len_sq), len_sq > 1e-20);
    return vec4<f32>(unit, -dot(unit, p0));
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

    let inv_p = params.inv_projection;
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

    let tile_index = ty * tiles_x + tx;
    let base = tile_index * TILE_LIGHT_LIST_STRIDE;
    let light_count = min(params.light_info.x, MAX_TILED_LIGHTS);
    let max_per_tile = min(params.light_info.y, MAX_LIGHTS_PER_TILE);

    var count = 0u;
    for (var i = 0u; i < light_count; i += 1u) {
        let light = lights[i];
        var radius = light.position_range.w;
        if light.inner_kind.y > 1.5 {
            // Rect light: conservative sphere covering all 4 Gauss sample emitters.
            radius += length(light.area_x.xyz) + length(light.area_y.xyz);
        }
        if radius <= 0.0 {
            continue;
        }
        let center_view = (params.view * vec4<f32>(light.position_range.xyz, 1.0)).xyz;
        let neg_r = -radius;
        if dot(p_near.xyz, center_view) + p_near.w < neg_r { continue; }
        if dot(p_far.xyz, center_view) + p_far.w < neg_r { continue; }
        if dot(p_left.xyz, center_view) + p_left.w < neg_r { continue; }
        if dot(p_right.xyz, center_view) + p_right.w < neg_r { continue; }
        if dot(p_top.xyz, center_view) + p_top.w < neg_r { continue; }
        if dot(p_bottom.xyz, center_view) + p_bottom.w < neg_r { continue; }

        if count < max_per_tile {
            tile_light_lists[base + 1u + count] = i;
            count += 1u;
        }
    }
    tile_light_lists[base] = count;
}
