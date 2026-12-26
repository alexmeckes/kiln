// Single-Pass Downsampler (SPD) style LDS Hi-Z max-depth pyramid reduction (R32Float).
//
// Computes up to 4 conservative max-depth mip levels (`dst_mip1`..`dst_mip4`) in a single
// `@workgroup_size(16, 16, 1)` compute dispatch using workgroup shared memory (LDS), cutting
// serial Hi-Z dispatches and pipeline barriers by up to 4x while preserving exact conservative
// odd-dimension edge clamping (`max(d)` parity with single-level `downsample_mip`).

struct SpdParams {
    src_dim: vec2<u32>,
    dst1_dim: vec2<u32>,
    dst2_dim: vec2<u32>,
    dst3_dim: vec2<u32>,
    dst4_dim: vec2<u32>,
    active_mips: u32, // 1..=4
    _pad: u32,
};

@group(0) @binding(0) var<uniform> params: SpdParams;
@group(0) @binding(1) var src_mip: texture_2d<f32>;
@group(0) @binding(2) var dst_mip1: texture_storage_2d<r32float, write>;
@group(0) @binding(3) var dst_mip2: texture_storage_2d<r32float, write>;
@group(0) @binding(4) var dst_mip3: texture_storage_2d<r32float, write>;
@group(0) @binding(5) var dst_mip4: texture_storage_2d<r32float, write>;

// Maximum halo extents when all 3 intermediate mips are odd:
// mip3 <= 5x5, mip2 <= 11x11, mip1 <= 23x23 (total LDS = 2,700 bytes).
const LDS1_STRIDE: u32 = 23u;
const LDS2_STRIDE: u32 = 11u;
const LDS3_STRIDE: u32 = 5u;

var<workgroup> lds1: array<f32, 529>;
var<workgroup> lds2: array<f32, 121>;
var<workgroup> lds3: array<f32, 25>;

fn odd_flag(dim: vec2<u32>) -> vec2<u32> {
    return vec2<u32>(
        select(0u, 1u, dim.x > 1u && (dim.x & 1u) != 0u),
        select(0u, 1u, dim.y > 1u && (dim.y & 1u) != 0u),
    );
}

fn reduce_from_src(dst_coord: vec2<u32>, src_dim: vec2<u32>, odd: vec2<u32>) -> f32 {
    let src_max = vec2<i32>(max(src_dim, vec2<u32>(1u)) - vec2<u32>(1u));
    let base = vec2<i32>(dst_coord) * 2;
    let c00 = min(base + vec2<i32>(0, 0), src_max);
    let c10 = min(base + vec2<i32>(1, 0), src_max);
    let c01 = min(base + vec2<i32>(0, 1), src_max);
    let c11 = min(base + vec2<i32>(1, 1), src_max);
    var max_d = max(
        max(textureLoad(src_mip, c00, 0).r, textureLoad(src_mip, c10, 0).r),
        max(textureLoad(src_mip, c01, 0).r, textureLoad(src_mip, c11, 0).r),
    );
    if odd.x != 0u {
        let c20 = min(base + vec2<i32>(2, 0), src_max);
        let c21 = min(base + vec2<i32>(2, 1), src_max);
        max_d = max(
            max_d,
            max(textureLoad(src_mip, c20, 0).r, textureLoad(src_mip, c21, 0).r),
        );
    }
    if odd.y != 0u {
        let c02 = min(base + vec2<i32>(0, 2), src_max);
        let c12 = min(base + vec2<i32>(1, 2), src_max);
        max_d = max(
            max_d,
            max(textureLoad(src_mip, c02, 0).r, textureLoad(src_mip, c12, 0).r),
        );
    }
    if odd.x != 0u && odd.y != 0u {
        let c22 = min(base + vec2<i32>(2, 2), src_max);
        max_d = max(max_d, textureLoad(src_mip, c22, 0).r);
    }
    return max_d;
}

@compute @workgroup_size(16, 16, 1)
fn spd_downsample_4mips(
    @builtin(workgroup_id) wg_id: vec3<u32>,
    @builtin(local_invocation_index) lidx: u32,
) {
    let mip_count = params.active_mips;
    let odd0 = odd_flag(params.src_dim);
    let odd1 = odd_flag(params.dst1_dim);
    let odd2 = odd_flag(params.dst2_dim);
    let odd3 = odd_flag(params.dst3_dim);

    // Exact per-level LDS extents (zero halo when all intermediate dimensions are even).
    var n3 = vec2<u32>(0u, 0u);
    var n2 = vec2<u32>(0u, 0u);
    var n1 = vec2<u32>(16u, 16u);
    if mip_count >= 4u {
        n3 = vec2<u32>(4u, 4u) + odd3;
        n2 = n3 * 2u + odd2;
        n1 = n2 * 2u + odd1;
    } else if mip_count == 3u {
        n3 = vec2<u32>(4u, 4u);
        n2 = vec2<u32>(8u, 8u) + odd2;
        n1 = n2 * 2u + odd1;
    } else if mip_count == 2u {
        n2 = vec2<u32>(8u, 8u);
        n1 = vec2<u32>(16u, 16u) + odd1;
    }

    // Level 1: src_mip -> dst_mip1 + lds1.
    let base1 = wg_id.xy * 16u;
    let total1 = n1.x * n1.y;
    for (var i = lidx; i < total1; i += 256u) {
        let lx = i % n1.x;
        let ly = i / n1.x;
        let g1 = base1 + vec2<u32>(lx, ly);
        if g1.x < params.dst1_dim.x && g1.y < params.dst1_dim.y {
            let d = reduce_from_src(g1, params.src_dim, odd0);
            lds1[ly * LDS1_STRIDE + lx] = d;
            if lx < 16u && ly < 16u {
                textureStore(dst_mip1, vec2<i32>(g1), vec4<f32>(d, 0.0, 0.0, 0.0));
            }
        }
    }
    workgroupBarrier();

    // Level 2: lds1 -> dst_mip2 + lds2.
    if mip_count >= 2u {
        let base2 = wg_id.xy * 8u;
        let max_local1 = vec2<u32>(
            select(0u, params.dst1_dim.x - 1u - base1.x, params.dst1_dim.x > base1.x),
            select(0u, params.dst1_dim.y - 1u - base1.y, params.dst1_dim.y > base1.y),
        );
        let total2 = n2.x * n2.y;
        for (var i = lidx; i < total2; i += 256u) {
            let lx = i % n2.x;
            let ly = i / n2.x;
            let g2 = base2 + vec2<u32>(lx, ly);
            if g2.x < params.dst2_dim.x && g2.y < params.dst2_dim.y {
                let x0 = min(lx * 2u, max_local1.x);
                let x1 = min(lx * 2u + 1u, max_local1.x);
                let y0 = min(ly * 2u, max_local1.y);
                let y1 = min(ly * 2u + 1u, max_local1.y);
                var d = max(
                    max(lds1[y0 * LDS1_STRIDE + x0], lds1[y0 * LDS1_STRIDE + x1]),
                    max(lds1[y1 * LDS1_STRIDE + x0], lds1[y1 * LDS1_STRIDE + x1]),
                );
                if odd1.x != 0u {
                    let x2 = min(lx * 2u + 2u, max_local1.x);
                    d = max(d, max(lds1[y0 * LDS1_STRIDE + x2], lds1[y1 * LDS1_STRIDE + x2]));
                }
                if odd1.y != 0u {
                    let y2 = min(ly * 2u + 2u, max_local1.y);
                    d = max(d, max(lds1[y2 * LDS1_STRIDE + x0], lds1[y2 * LDS1_STRIDE + x1]));
                }
                if odd1.x != 0u && odd1.y != 0u {
                    let x2 = min(lx * 2u + 2u, max_local1.x);
                    let y2 = min(ly * 2u + 2u, max_local1.y);
                    d = max(d, lds1[y2 * LDS1_STRIDE + x2]);
                }
                lds2[ly * LDS2_STRIDE + lx] = d;
                if lx < 8u && ly < 8u {
                    textureStore(dst_mip2, vec2<i32>(g2), vec4<f32>(d, 0.0, 0.0, 0.0));
                }
            }
        }
    }
    workgroupBarrier();

    // Level 3: lds2 -> dst_mip3 + lds3.
    if mip_count >= 3u {
        let base2 = wg_id.xy * 8u;
        let base3 = wg_id.xy * 4u;
        let max_local2 = vec2<u32>(
            select(0u, params.dst2_dim.x - 1u - base2.x, params.dst2_dim.x > base2.x),
            select(0u, params.dst2_dim.y - 1u - base2.y, params.dst2_dim.y > base2.y),
        );
        let total3 = n3.x * n3.y;
        if lidx < total3 {
            let lx = lidx % n3.x;
            let ly = lidx / n3.x;
            let g3 = base3 + vec2<u32>(lx, ly);
            if g3.x < params.dst3_dim.x && g3.y < params.dst3_dim.y {
                let x0 = min(lx * 2u, max_local2.x);
                let x1 = min(lx * 2u + 1u, max_local2.x);
                let y0 = min(ly * 2u, max_local2.y);
                let y1 = min(ly * 2u + 1u, max_local2.y);
                var d = max(
                    max(lds2[y0 * LDS2_STRIDE + x0], lds2[y0 * LDS2_STRIDE + x1]),
                    max(lds2[y1 * LDS2_STRIDE + x0], lds2[y1 * LDS2_STRIDE + x1]),
                );
                if odd2.x != 0u {
                    let x2 = min(lx * 2u + 2u, max_local2.x);
                    d = max(d, max(lds2[y0 * LDS2_STRIDE + x2], lds2[y1 * LDS2_STRIDE + x2]));
                }
                if odd2.y != 0u {
                    let y2 = min(ly * 2u + 2u, max_local2.y);
                    d = max(d, max(lds2[y2 * LDS2_STRIDE + x0], lds2[y2 * LDS2_STRIDE + x1]));
                }
                if odd2.x != 0u && odd2.y != 0u {
                    let x2 = min(lx * 2u + 2u, max_local2.x);
                    let y2 = min(ly * 2u + 2u, max_local2.y);
                    d = max(d, lds2[y2 * LDS2_STRIDE + x2]);
                }
                lds3[ly * LDS3_STRIDE + lx] = d;
                if lx < 4u && ly < 4u {
                    textureStore(dst_mip3, vec2<i32>(g3), vec4<f32>(d, 0.0, 0.0, 0.0));
                }
            }
        }
    }
    workgroupBarrier();

    // Level 4: lds3 -> dst_mip4 (2x2 core).
    if mip_count >= 4u && lidx < 4u {
        let base3 = wg_id.xy * 4u;
        let base4 = wg_id.xy * 2u;
        let max_local3 = vec2<u32>(
            select(0u, params.dst3_dim.x - 1u - base3.x, params.dst3_dim.x > base3.x),
            select(0u, params.dst3_dim.y - 1u - base3.y, params.dst3_dim.y > base3.y),
        );
        let lx = lidx & 1u;
        let ly = lidx >> 1u;
        let g4 = base4 + vec2<u32>(lx, ly);
        if g4.x < params.dst4_dim.x && g4.y < params.dst4_dim.y {
            let x0 = min(lx * 2u, max_local3.x);
            let x1 = min(lx * 2u + 1u, max_local3.x);
            let y0 = min(ly * 2u, max_local3.y);
            let y1 = min(ly * 2u + 1u, max_local3.y);
            var d = max(
                max(lds3[y0 * LDS3_STRIDE + x0], lds3[y0 * LDS3_STRIDE + x1]),
                max(lds3[y1 * LDS3_STRIDE + x0], lds3[y1 * LDS3_STRIDE + x1]),
            );
            if odd3.x != 0u {
                let x2 = min(lx * 2u + 2u, max_local3.x);
                d = max(d, max(lds3[y0 * LDS3_STRIDE + x2], lds3[y1 * LDS3_STRIDE + x2]));
            }
            if odd3.y != 0u {
                let y2 = min(ly * 2u + 2u, max_local3.y);
                d = max(d, max(lds3[y2 * LDS3_STRIDE + x0], lds3[y2 * LDS3_STRIDE + x1]));
            }
            if odd3.x != 0u && odd3.y != 0u {
                let x2 = min(lx * 2u + 2u, max_local3.x);
                let y2 = min(ly * 2u + 2u, max_local3.y);
                d = max(d, lds3[y2 * LDS3_STRIDE + x2]);
            }
            textureStore(dst_mip4, vec2<i32>(g4), vec4<f32>(d, 0.0, 0.0, 0.0));
        }
    }
}
