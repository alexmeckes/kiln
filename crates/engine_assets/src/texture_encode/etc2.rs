//! Pure-Rust, deterministic, parallel Khronos ETC2 RGB8 (`8 B / 4x4 block`) encoder.
//!
//! Evaluates **Planar**, **Differential** (both vertical and horizontal splits), and
//! **Individual** (both splits) modes per 4x4 block and selects the lowest squared-error encoding.

use super::ktx2_write::{validate_block_aligned_rgba, write_ktx2};
use super::resize::generate_mip_pyramid;
use crate::moldpack::CompressedTextureFormat;

const PARALLEL_BLOCKS: usize = 256;

const ETC2_MODIFIER_TABLE: [[i32; 4]; 8] = [
    [2, 8, -2, -8],
    [5, 17, -5, -17],
    [9, 29, -9, -29],
    [13, 42, -13, -42],
    [18, 60, -18, -60],
    [24, 80, -24, -80],
    [33, 106, -33, -106],
    [47, 183, -47, -183],
];

const ETC2_TH_DISTANCES: [i32; 8] = [3, 6, 11, 16, 23, 32, 41, 64];

/// Encode block-aligned RGBA8 pixels (opaque RGB) to a full-mip ETC2 RGB8 KTX2 texture.
pub fn encode_etc2_ktx2(
    width: u32,
    height: u32,
    rgba: &[u8],
    srgb: bool,
) -> Result<Vec<u8>, String> {
    encode_etc2_ktx2_internal(width, height, rgba, srgb, false)
}

pub(crate) fn encode_etc2_ktx2_internal(
    width: u32,
    height: u32,
    rgba: &[u8],
    srgb: bool,
    is_normal_map: bool,
) -> Result<Vec<u8>, String> {
    validate_block_aligned_rgba("ETC2", width, height, rgba)?;
    let use_srgb = srgb && !is_normal_map;
    let mips = generate_mip_pyramid(width, height, rgba, use_srgb, is_normal_map);
    let mut encoded_levels = Vec::with_capacity(mips.len());
    for (mw, mh, pixels) in &mips {
        encoded_levels.push(encode_etc2_level(*mw, *mh, pixels));
    }
    let format = if use_srgb {
        CompressedTextureFormat::Etc2Rgb8UnormSrgb
    } else {
        CompressedTextureFormat::Etc2Rgb8Unorm
    };
    write_ktx2(format, width, height, &encoded_levels)
}

pub(crate) fn encode_etc2_level(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let bx_count = width.div_ceil(4) as usize;
    let by_count = height.div_ceil(4) as usize;
    let w = width as usize;
    let h = height as usize;
    let row_bytes = bx_count * 8;
    let mut out = vec![0u8; by_count * row_bytes];

    let encode_band = |start_by: usize, band: &mut [u8]| {
        let band_rows = band.len() / row_bytes;
        let mut block = [[0u8; 3]; 16];
        for r in 0..band_rows {
            let by = start_by + r;
            let dst_row = &mut band[r * row_bytes..(r + 1) * row_bytes];
            for bx in 0..bx_count {
                for py in 0..4 {
                    let sy = (by * 4 + py).min(h - 1);
                    let row = sy * w;
                    for px in 0..4 {
                        let sx = (bx * 4 + px).min(w - 1);
                        let off = (row + sx) * 4;
                        block[py * 4 + px] = [rgba[off], rgba[off + 1], rgba[off + 2]];
                    }
                }
                let encoded = encode_etc2_block(&block);
                dst_row[bx * 8..(bx + 1) * 8].copy_from_slice(&encoded);
            }
        }
    };

    if crate::parallel::worker_count() > 1
        && bx_count.saturating_mul(by_count) >= PARALLEL_BLOCKS
        && by_count >= 4
    {
        let min_rows = (64 / bx_count.max(1)).clamp(1, 16);
        crate::parallel::for_each_row_band_mut(
            &mut out,
            by_count,
            row_bytes,
            min_rows,
            encode_band,
        );
    } else {
        encode_band(0, &mut out);
    }
    out
}

#[inline]
fn extend_4_to_8(v: u8) -> u8 {
    let v = v & 0xF;
    (v << 4) | v
}

#[inline]
fn extend_5_to_8(v: u8) -> u8 {
    let v = v & 0x1F;
    (v << 3) | (v >> 2)
}

#[inline]
fn extend_6_to_8(v: u8) -> u8 {
    let v = v & 0x3F;
    (v << 2) | (v >> 4)
}

#[inline]
fn extend_7_to_8(v: u8) -> u8 {
    let v = v & 0x7F;
    (v << 1) | (v >> 6)
}

#[inline]
fn quant_4(v: f32) -> u8 {
    ((v * 15.0 / 255.0) + 0.5).clamp(0.0, 15.0) as u8
}

#[inline]
fn quant_5(v: f32) -> u8 {
    ((v * 31.0 / 255.0) + 0.5).clamp(0.0, 31.0) as u8
}

#[inline]
fn quant_6(v: f32) -> u8 {
    ((v * 63.0 / 255.0) + 0.5).clamp(0.0, 63.0) as u8
}

#[inline]
fn quant_7(v: f32) -> u8 {
    ((v * 127.0 / 255.0) + 0.5).clamp(0.0, 127.0) as u8
}

#[inline]
fn clamp_u8(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

const SUBBLOCK_COORDS_VERT: [[(usize, usize); 8]; 2] = [
    [
        (0, 0),
        (0, 1),
        (0, 2),
        (0, 3),
        (1, 0),
        (1, 1),
        (1, 2),
        (1, 3),
    ],
    [
        (2, 0),
        (2, 1),
        (2, 2),
        (2, 3),
        (3, 0),
        (3, 1),
        (3, 2),
        (3, 3),
    ],
];

const SUBBLOCK_COORDS_HORIZ: [[(usize, usize); 8]; 2] = [
    [
        (0, 0),
        (1, 0),
        (2, 0),
        (3, 0),
        (0, 1),
        (1, 1),
        (2, 1),
        (3, 1),
    ],
    [
        (0, 2),
        (1, 2),
        (2, 2),
        (3, 2),
        (0, 3),
        (1, 3),
        (2, 3),
        (3, 3),
    ],
];

fn subblock_mean(pixels: &[[u8; 3]; 16], coords: &[(usize, usize); 8]) -> [f32; 3] {
    let mut sum = [0.0f32; 3];
    for &(x, y) in coords {
        let px = pixels[y * 4 + x];
        sum[0] += f32::from(px[0]);
        sum[1] += f32::from(px[1]);
        sum[2] += f32::from(px[2]);
    }
    [sum[0] * 0.125, sum[1] * 0.125, sum[2] * 0.125]
}

fn evaluate_subblock(
    pixels: &[[u8; 3]; 16],
    coords: &[(usize, usize); 8],
    base: [u8; 3],
) -> (usize, [u8; 8], u32) {
    let mut best_table = 0usize;
    let mut best_sels = [0u8; 8];
    let mut best_err = u32::MAX;

    for (tab_idx, mods) in ETC2_MODIFIER_TABLE.iter().enumerate() {
        let mut pal = [[0u8; 3]; 4];
        for s in 0..4 {
            let m = mods[s];
            pal[s] = [
                clamp_u8(i32::from(base[0]) + m),
                clamp_u8(i32::from(base[1]) + m),
                clamp_u8(i32::from(base[2]) + m),
            ];
        }
        let mut sels = [0u8; 8];
        let mut err = 0u32;
        for (k, &(x, y)) in coords.iter().enumerate() {
            let px = pixels[y * 4 + x];
            let mut b_sel = 0u8;
            let mut b_e = u32::MAX;
            for (s, p) in pal.iter().enumerate() {
                let dr = i32::from(px[0]) - i32::from(p[0]);
                let dg = i32::from(px[1]) - i32::from(p[1]);
                let db = i32::from(px[2]) - i32::from(p[2]);
                let e = (dr * dr + dg * dg + db * db) as u32;
                if e < b_e {
                    b_e = e;
                    b_sel = s as u8;
                }
            }
            sels[k] = b_sel;
            err += b_e;
            if err >= best_err {
                break;
            }
        }
        if err < best_err {
            best_err = err;
            best_table = tab_idx;
            best_sels = sels;
            if err == 0 {
                break;
            }
        }
    }
    (best_table, best_sels, best_err)
}

#[inline]
fn pack_selectors(
    coords0: &[(usize, usize); 8],
    sels0: &[u8; 8],
    coords1: &[(usize, usize); 8],
    sels1: &[u8; 8],
) -> u32 {
    let mut lo = 0u32;
    for (&(x, y), &sel) in coords0.iter().zip(sels0.iter()) {
        let col_idx = x * 4 + y;
        lo |= u32::from(sel & 1) << col_idx;
        lo |= u32::from((sel >> 1) & 1) << (col_idx + 16);
    }
    for (&(x, y), &sel) in coords1.iter().zip(sels1.iter()) {
        let col_idx = x * 4 + y;
        lo |= u32::from(sel & 1) << col_idx;
        lo |= u32::from((sel >> 1) & 1) << (col_idx + 16);
    }
    lo
}

fn encode_individual(pixels: &[[u8; 3]; 16], flip: bool) -> (u64, u32) {
    let coords = if flip {
        &SUBBLOCK_COORDS_HORIZ
    } else {
        &SUBBLOCK_COORDS_VERT
    };
    let m0 = subblock_mean(pixels, &coords[0]);
    let m1 = subblock_mean(pixels, &coords[1]);

    let mut q0 = [quant_4(m0[0]), quant_4(m0[1]), quant_4(m0[2])];
    let mut q1 = [quant_4(m1[0]), quant_4(m1[1]), quant_4(m1[2])];

    let mut b0 = [
        extend_4_to_8(q0[0]),
        extend_4_to_8(q0[1]),
        extend_4_to_8(q0[2]),
    ];
    let mut b1 = [
        extend_4_to_8(q1[0]),
        extend_4_to_8(q1[1]),
        extend_4_to_8(q1[2]),
    ];

    let (mut t0, mut s0, mut e0) = evaluate_subblock(pixels, &coords[0], b0);
    let (mut t1, mut s1, mut e1) = evaluate_subblock(pixels, &coords[1], b1);

    // 1-step base refinement subtracting the average chosen modifier.
    if e0 > 0 {
        let avg_mod: f32 = s0
            .iter()
            .map(|&s| ETC2_MODIFIER_TABLE[t0][usize::from(s)] as f32)
            .sum::<f32>()
            * 0.125;
        let nq0 = [
            quant_4(m0[0] - avg_mod),
            quant_4(m0[1] - avg_mod),
            quant_4(m0[2] - avg_mod),
        ];
        if nq0 != q0 {
            let nb0 = [
                extend_4_to_8(nq0[0]),
                extend_4_to_8(nq0[1]),
                extend_4_to_8(nq0[2]),
            ];
            let (nt, ns, ne) = evaluate_subblock(pixels, &coords[0], nb0);
            if ne < e0 {
                q0 = nq0;
                b0 = nb0;
                t0 = nt;
                s0 = ns;
                e0 = ne;
            }
        }
    }
    let _ = b0;
    if e1 > 0 {
        let avg_mod: f32 = s1
            .iter()
            .map(|&s| ETC2_MODIFIER_TABLE[t1][usize::from(s)] as f32)
            .sum::<f32>()
            * 0.125;
        let nq1 = [
            quant_4(m1[0] - avg_mod),
            quant_4(m1[1] - avg_mod),
            quant_4(m1[2] - avg_mod),
        ];
        if nq1 != q1 {
            let nb1 = [
                extend_4_to_8(nq1[0]),
                extend_4_to_8(nq1[1]),
                extend_4_to_8(nq1[2]),
            ];
            let (nt, ns, ne) = evaluate_subblock(pixels, &coords[1], nb1);
            if ne < e1 {
                q1 = nq1;
                b1 = nb1;
                t1 = nt;
                s1 = ns;
                e1 = ne;
            }
        }
    }
    let _ = b1;

    let hi = (u32::from(q0[0]) << 28)
        | (u32::from(q1[0]) << 24)
        | (u32::from(q0[1]) << 20)
        | (u32::from(q1[1]) << 16)
        | (u32::from(q0[2]) << 12)
        | (u32::from(q1[2]) << 8)
        | ((t0 as u32) << 5)
        | ((t1 as u32) << 2)
        | u32::from(flip);
    let lo = pack_selectors(&coords[0], &s0, &coords[1], &s1);
    (((hi as u64) << 32) | (lo as u64), e0 + e1)
}

fn encode_differential(pixels: &[[u8; 3]; 16], flip: bool) -> (u64, u32) {
    let coords = if flip {
        &SUBBLOCK_COORDS_HORIZ
    } else {
        &SUBBLOCK_COORDS_VERT
    };
    let m0 = subblock_mean(pixels, &coords[0]);
    let m1 = subblock_mean(pixels, &coords[1]);

    let mut q0 = [quant_5(m0[0]), quant_5(m0[1]), quant_5(m0[2])];
    let clamp_q1 = |base0: [u8; 3], target: [f32; 3]| -> ([u8; 3], [i32; 3]) {
        let mut q1 = [0u8; 3];
        let mut d = [0i32; 3];
        for c in 0..3 {
            let b0 = i32::from(base0[c]);
            let desired = i32::from(quant_5(target[c]));
            let lo = (b0 - 4).max(0);
            let hi = (b0 + 3).min(31);
            let clamped = desired.clamp(lo, hi);
            q1[c] = clamped as u8;
            d[c] = clamped - b0;
        }
        (q1, d)
    };

    let (mut q1, mut d) = clamp_q1(q0, m1);
    let b0 = [
        extend_5_to_8(q0[0]),
        extend_5_to_8(q0[1]),
        extend_5_to_8(q0[2]),
    ];
    let b1 = [
        extend_5_to_8(q1[0]),
        extend_5_to_8(q1[1]),
        extend_5_to_8(q1[2]),
    ];
    let (mut t0, mut s0, mut e0) = evaluate_subblock(pixels, &coords[0], b0);
    let (mut t1, mut s1, mut e1) = evaluate_subblock(pixels, &coords[1], b1);

    // 1-step base refinement.
    if e0 + e1 > 0 {
        let avg_m0: f32 = s0
            .iter()
            .map(|&s| ETC2_MODIFIER_TABLE[t0][usize::from(s)] as f32)
            .sum::<f32>()
            * 0.125;
        let avg_m1: f32 = s1
            .iter()
            .map(|&s| ETC2_MODIFIER_TABLE[t1][usize::from(s)] as f32)
            .sum::<f32>()
            * 0.125;
        let nq0 = [
            quant_5(m0[0] - avg_m0),
            quant_5(m0[1] - avg_m0),
            quant_5(m0[2] - avg_m0),
        ];
        let (nq1, nd) = clamp_q1(nq0, [m1[0] - avg_m1, m1[1] - avg_m1, m1[2] - avg_m1]);
        if nq0 != q0 || nq1 != q1 {
            let nb0 = [
                extend_5_to_8(nq0[0]),
                extend_5_to_8(nq0[1]),
                extend_5_to_8(nq0[2]),
            ];
            let nb1 = [
                extend_5_to_8(nq1[0]),
                extend_5_to_8(nq1[1]),
                extend_5_to_8(nq1[2]),
            ];
            let (nt0, ns0, ne0) = evaluate_subblock(pixels, &coords[0], nb0);
            let (nt1, ns1, ne1) = evaluate_subblock(pixels, &coords[1], nb1);
            if ne0 + ne1 < e0 + e1 {
                q0 = nq0;
                q1 = nq1;
                d = nd;
                t0 = nt0;
                s0 = ns0;
                e0 = ne0;
                t1 = nt1;
                s1 = ns1;
                e1 = ne1;
            }
        }
    }
    let _ = q1;

    let hi = (u32::from(q0[0]) << 27)
        | (((d[0] & 0x7) as u32) << 24)
        | (u32::from(q0[1]) << 19)
        | (((d[1] & 0x7) as u32) << 16)
        | (u32::from(q0[2]) << 11)
        | (((d[2] & 0x7) as u32) << 8)
        | ((t0 as u32) << 5)
        | ((t1 as u32) << 2)
        | (1 << 1) // diff = 1
        | u32::from(flip);
    let lo = pack_selectors(&coords[0], &s0, &coords[1], &s1);
    (((hi as u64) << 32) | (lo as u64), e0 + e1)
}

/// Encode Khronos ETC2 Planar mode via closed-form 2D least-squares plane fit.
fn encode_planar(pixels: &[[u8; 3]; 16]) -> (u64, u32) {
    let mut o_f = [0.0f32; 3];
    let mut h_f = [0.0f32; 3];
    let mut v_f = [0.0f32; 3];

    for c in 0..3 {
        let mut sum = 0.0f32;
        let mut sx = 0.0f32;
        let mut sy = 0.0f32;
        for y in 0..4usize {
            let fy = (y as f32) - 1.5;
            for x in 0..4usize {
                let fx = (x as f32) - 1.5;
                let val = f32::from(pixels[y * 4 + x][c]);
                sum += val;
                sx += fx * val;
                sy += fy * val;
            }
        }
        let mean = sum * (1.0 / 16.0);
        let ax = sx * (1.0 / 20.0);
        let ay = sy * (1.0 / 20.0);
        o_f[c] = mean - 1.5 * ax - 1.5 * ay;
        h_f[c] = o_f[c] + 4.0 * ax;
        v_f[c] = o_f[c] + 4.0 * ay;
    }

    let ro = quant_6(o_f[0]);
    let go = quant_7(o_f[1]);
    let bo = quant_6(o_f[2]);
    let rh = quant_6(h_f[0]);
    let gh = quant_7(h_f[1]);
    let bh = quant_6(h_f[2]);
    let rv = quant_6(v_f[0]);
    let gv = quant_7(v_f[1]);
    let bv = quant_6(v_f[2]);

    let ro8 = i32::from(extend_6_to_8(ro));
    let go8 = i32::from(extend_7_to_8(go));
    let bo8 = i32::from(extend_6_to_8(bo));
    let rh8 = i32::from(extend_6_to_8(rh));
    let gh8 = i32::from(extend_7_to_8(gh));
    let bh8 = i32::from(extend_6_to_8(bh));
    let rv8 = i32::from(extend_6_to_8(rv));
    let gv8 = i32::from(extend_7_to_8(gv));
    let bv8 = i32::from(extend_6_to_8(bv));

    let mut err = 0u32;
    for y in 0..4i32 {
        for x in 0..4i32 {
            let pr = clamp_u8((x * (rh8 - ro8) + y * (rv8 - ro8) + 4 * ro8 + 2) >> 2);
            let pg = clamp_u8((x * (gh8 - go8) + y * (gv8 - go8) + 4 * go8 + 2) >> 2);
            let pb = clamp_u8((x * (bh8 - bo8) + y * (bv8 - bo8) + 4 * bo8 + 2) >> 2);
            let px = pixels[(y * 4 + x) as usize];
            let dr = i32::from(px[0]) - i32::from(pr);
            let dg = i32::from(px[1]) - i32::from(pg);
            let db = i32::from(px[2]) - i32::from(pb);
            err += (dr * dr + dg * dg + db * db) as u32;
        }
    }

    // Pack planar fields into the 64-bit big-endian ETC2 word with guard bits guaranteeing:
    //   1) diff = 1 (bit 33)
    //   2) r1 + dr in 0..=31 (no T-mode trigger)
    //   3) g1 + dg in 0..=31 (no H-mode trigger)
    //   4) b1 + db NOT in 0..=31 (triggers Planar mode!)
    let go1 = u64::from((go >> 6) & 0x1);
    let go2 = u64::from(go & 0x3F);
    let bo1 = u64::from((bo >> 5) & 0x1);
    let bo2 = u64::from((bo >> 3) & 0x3);
    let bo3 = u64::from(bo & 0x7);
    let rh1 = u64::from((rh >> 1) & 0x1F);
    let rh2 = u64::from(rh & 0x1);

    // Guard bit 63: matches sign bit of dr (bit 58 = (ro >> 1) & 1) so r1 + dr stays in 0..=31.
    let guard_r = u64::from((ro >> 1) & 0x1);
    // Guard bit 55: matches sign bit of dg (bit 50 = (go2 >> 1) & 1) so g1 + dg stays in 0..=31.
    let guard_g = (go2 >> 1) & 0x1;
    // Guard bits [47..45] and [42]: guarantee b1 + db < 0 or b1 + db > 31 for all (bo2, bo3).
    let (guard_b_top3, guard_db_sign) = if bo2 + (bo3 >> 1) < 4 {
        (0u64, 1u64) // b1 = bo2 (0..3), db = (bo3>>1) - 4 (-4..-1) => sum < 0
    } else {
        (7u64, 0u64) // b1 = 28 + bo2 (28..31), db = bo3>>1 (1..3) => sum >= 32
    };

    let word = (guard_r << 63)
        | (u64::from(ro) << 57)
        | (go1 << 56)
        | (guard_g << 55)
        | (go2 << 49)
        | (bo1 << 48)
        | (guard_b_top3 << 45)
        | (bo2 << 43)
        | (guard_db_sign << 42)
        | (bo3 << 39)
        | (rh1 << 34)
        | (1u64 << 33) // diff = 1
        | (rh2 << 32)
        | (u64::from(gh) << 25)
        | (u64::from(bh) << 19)
        | (u64::from(rv) << 13)
        | (u64::from(gv) << 6)
        | u64::from(bv);

    (word, err)
}

/// Encode Khronos ETC2 T-mode (two independent 4:4:4 base colors + 8-level distance table).
/// Excels on sharp two-tone / opposing-chroma blocks that cannot be split cleanly into 2x4 or 4x2 halves.
fn encode_t_mode(pixels: &[[u8; 3]; 16]) -> (u64, u32) {
    // 2-means clustering seeded with the extrema along the widest RGB channel.
    let mut min_c = [255u8; 3];
    let mut max_c = [0u8; 3];
    for px in pixels {
        for c in 0..3 {
            min_c[c] = min_c[c].min(px[c]);
            max_c[c] = max_c[c].max(px[c]);
        }
    }
    let span = [
        max_c[0] - min_c[0],
        max_c[1] - min_c[1],
        max_c[2] - min_c[2],
    ];
    let dom = if span[0] >= span[1] && span[0] >= span[2] {
        0
    } else if span[1] >= span[2] {
        1
    } else {
        2
    };
    let mut seed0 = pixels[0];
    let mut seed1 = pixels[0];
    for &px in pixels {
        if px[dom] < seed0[dom] {
            seed0 = px;
        }
        if px[dom] > seed1[dom] {
            seed1 = px;
        }
    }

    let mut mean0 = [
        f32::from(seed0[0]),
        f32::from(seed0[1]),
        f32::from(seed0[2]),
    ];
    let mut mean1 = [
        f32::from(seed1[0]),
        f32::from(seed1[1]),
        f32::from(seed1[2]),
    ];
    for _ in 0..3 {
        let mut s0 = [0.0f32; 3];
        let mut s1 = [0.0f32; 3];
        let mut n0 = 0u32;
        let mut n1 = 0u32;
        for &px in pixels {
            let d0 = (f32::from(px[0]) - mean0[0]) * (f32::from(px[0]) - mean0[0])
                + (f32::from(px[1]) - mean0[1]) * (f32::from(px[1]) - mean0[1])
                + (f32::from(px[2]) - mean0[2]) * (f32::from(px[2]) - mean0[2]);
            let d1 = (f32::from(px[0]) - mean1[0]) * (f32::from(px[0]) - mean1[0])
                + (f32::from(px[1]) - mean1[1]) * (f32::from(px[1]) - mean1[1])
                + (f32::from(px[2]) - mean1[2]) * (f32::from(px[2]) - mean1[2]);
            if d0 <= d1 {
                s0[0] += f32::from(px[0]);
                s0[1] += f32::from(px[1]);
                s0[2] += f32::from(px[2]);
                n0 += 1;
            } else {
                s1[0] += f32::from(px[0]);
                s1[1] += f32::from(px[1]);
                s1[2] += f32::from(px[2]);
                n1 += 1;
            }
        }
        if n0 > 0 {
            let inv = 1.0 / (n0 as f32);
            mean0 = [s0[0] * inv, s0[1] * inv, s0[2] * inv];
        }
        if n1 > 0 {
            let inv = 1.0 / (n1 as f32);
            mean1 = [s1[0] * inv, s1[1] * inv, s1[2] * inv];
        }
    }

    let q_a = [quant_4(mean0[0]), quant_4(mean0[1]), quant_4(mean0[2])];
    let q_b = [quant_4(mean1[0]), quant_4(mean1[1]), quant_4(mean1[2])];

    let mut best_word = 0u64;
    let mut best_err = u32::MAX;

    for (q0, q1) in [(q_a, q_b), (q_b, q_a)] {
        let c0 = [
            extend_4_to_8(q0[0]),
            extend_4_to_8(q0[1]),
            extend_4_to_8(q0[2]),
        ];
        let c1 = [
            extend_4_to_8(q1[0]),
            extend_4_to_8(q1[1]),
            extend_4_to_8(q1[2]),
        ];
        for (d_idx, &dist) in ETC2_TH_DISTANCES.iter().enumerate() {
            let pal = [
                c0,
                [
                    clamp_u8(i32::from(c1[0]) + dist),
                    clamp_u8(i32::from(c1[1]) + dist),
                    clamp_u8(i32::from(c1[2]) + dist),
                ],
                c1,
                [
                    clamp_u8(i32::from(c1[0]) - dist),
                    clamp_u8(i32::from(c1[1]) - dist),
                    clamp_u8(i32::from(c1[2]) - dist),
                ],
            ];
            let mut lo = 0u32;
            let mut err = 0u32;
            for y in 0..4usize {
                for x in 0..4usize {
                    let px = pixels[y * 4 + x];
                    let mut b_sel = 0u32;
                    let mut b_e = u32::MAX;
                    for (s, p) in pal.iter().enumerate() {
                        let dr = i32::from(px[0]) - i32::from(p[0]);
                        let dg = i32::from(px[1]) - i32::from(p[1]);
                        let db = i32::from(px[2]) - i32::from(p[2]);
                        let e = (dr * dr + dg * dg + db * db) as u32;
                        if e < b_e {
                            b_e = e;
                            b_sel = s as u32;
                        }
                    }
                    let col_idx = x * 4 + y;
                    lo |= (b_sel & 1) << col_idx;
                    lo |= ((b_sel >> 1) & 1) << (col_idx + 16);
                    err += b_e;
                    if err >= best_err {
                        break;
                    }
                }
                if err >= best_err {
                    break;
                }
            }
            if err < best_err {
                best_err = err;
                let r1a = u64::from((q0[0] >> 2) & 0x3);
                let r1b = u64::from(q0[0] & 0x3);
                // Guarantee r1 + dr overflows 0..=31 for every possible (r1a, r1b) in 0..=3.
                let (guard_top3, guard_sign) = if r1a + r1b < 4 {
                    (0u64, 1u64)
                } else {
                    (7u64, 0u64)
                };
                let da = ((d_idx >> 1) & 0x3) as u64;
                let db = (d_idx & 0x1) as u64;
                best_word = (guard_top3 << 61)
                    | (r1a << 59)
                    | (guard_sign << 58)
                    | (r1b << 56)
                    | (u64::from(q0[1]) << 52)
                    | (u64::from(q0[2]) << 48)
                    | (u64::from(q1[0]) << 44)
                    | (u64::from(q1[1]) << 40)
                    | (u64::from(q1[2]) << 36)
                    | (da << 34)
                    | (1u64 << 33) // diff = 1
                    | (db << 32)
                    | u64::from(lo);
                if err == 0 {
                    return (best_word, 0);
                }
            }
        }
    }

    (best_word, best_err)
}

pub(crate) fn encode_etc2_block(pixels: &[[u8; 3]; 16]) -> [u8; 8] {
    let mut best = encode_planar(pixels);
    if best.1 > 0 {
        for flip in [false, true] {
            let diff = encode_differential(pixels, flip);
            if diff.1 < best.1 {
                best = diff;
                if best.1 == 0 {
                    break;
                }
            }
            let ind = encode_individual(pixels, flip);
            if ind.1 < best.1 {
                best = ind;
                if best.1 == 0 {
                    break;
                }
            }
        }
    }
    if best.1 > 0 {
        let t_mode = encode_t_mode(pixels);
        if t_mode.1 < best.1 {
            best = t_mode;
        }
    }
    best.0.to_be_bytes()
}
