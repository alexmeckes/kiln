//! Pure-Rust, deterministic, parallel Khronos BC7 (`16 B / 4x4 block`) encoder.
//!
//! Uses **BC7 Mode 6** (1 subset, 7-bit RGBA endpoints + unique P-bits = 8-bit effective precision,
//! 4-bit 16-level interpolation, 4D RGBA PCA + iterative least-squares refinement + coordinate
//! micro-polish + anchor MSB=0 endpoint swap) and evaluates **BC7 Mode 5** (1 subset, separate
//! RGB and 8-bit Alpha index planes) on blocks with varying alpha, selecting whichever yields
//! strictly lower RGBA squared error.

use super::ktx2_write::{validate_block_aligned_rgba, write_ktx2};
use super::resize::generate_mip_pyramid;
use crate::moldpack::CompressedTextureFormat;

const PARALLEL_BLOCKS: usize = 128;

const BC7_WEIGHTS_2: [u16; 4] = [0, 21, 43, 64];
const BC7_WEIGHTS_4: [u16; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];

struct Bc7BitWriter {
    bits: u128,
    pos: u32,
}

impl Bc7BitWriter {
    #[inline]
    fn new() -> Self {
        Self { bits: 0, pos: 0 }
    }

    #[inline]
    fn write(&mut self, val: u32, count: u32) {
        let mask = if count == 32 {
            u32::MAX
        } else {
            (1u32 << count) - 1
        };
        self.bits |= u128::from(val & mask) << self.pos;
        self.pos += count;
    }

    #[inline]
    fn finish(self) -> [u8; 16] {
        debug_assert_eq!(self.pos, 128);
        self.bits.to_le_bytes()
    }
}

/// Encode block-aligned RGBA8 pixels (preserving full alpha!) to a full-mip BC7 KTX2 texture.
pub fn encode_bc7_ktx2(
    width: u32,
    height: u32,
    rgba: &[u8],
    srgb: bool,
) -> Result<Vec<u8>, String> {
    encode_bc7_ktx2_internal(width, height, rgba, srgb, false)
}

pub(crate) fn encode_bc7_ktx2_internal(
    width: u32,
    height: u32,
    rgba: &[u8],
    srgb: bool,
    is_normal_map: bool,
) -> Result<Vec<u8>, String> {
    validate_block_aligned_rgba("BC7", width, height, rgba)?;
    let use_srgb = srgb && !is_normal_map;
    let mips = generate_mip_pyramid(width, height, rgba, use_srgb, is_normal_map);
    let mut encoded_levels = Vec::with_capacity(mips.len());
    for (mw, mh, pixels) in &mips {
        encoded_levels.push(encode_bc7_level(*mw, *mh, pixels));
    }
    let format = if use_srgb {
        CompressedTextureFormat::Bc7RgbaUnormSrgb
    } else {
        CompressedTextureFormat::Bc7RgbaUnorm
    };
    write_ktx2(format, width, height, &encoded_levels)
}

pub(crate) fn encode_bc7_level(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let bx_count = width.div_ceil(4) as usize;
    let by_count = height.div_ceil(4) as usize;
    let w = width as usize;
    let h = height as usize;
    let row_bytes = bx_count * 16;
    let mut out = vec![0u8; by_count * row_bytes];

    let encode_band = |start_by: usize, band: &mut [u8]| {
        let band_rows = band.len() / row_bytes;
        let mut block = [[0u8; 4]; 16];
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
                        block[py * 4 + px] =
                            [rgba[off], rgba[off + 1], rgba[off + 2], rgba[off + 3]];
                    }
                }
                let encoded = encode_bc7_block(&block);
                dst_row[bx * 16..(bx + 1) * 16].copy_from_slice(&encoded);
            }
        }
    };

    if crate::parallel::worker_count() > 1
        && bx_count.saturating_mul(by_count) >= PARALLEL_BLOCKS
        && by_count >= 4
    {
        let min_rows = (32 / bx_count.max(1)).clamp(1, 16);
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
fn bc7_interp(e0: u8, e1: u8, weight: u16) -> u8 {
    (((64 - weight) * u16::from(e0) + weight * u16::from(e1) + 32) >> 6) as u8
}

#[inline]
fn quantize_with_pbit(x: f32, p: u8) -> u8 {
    let q7 = ((x - f32::from(p)) * 0.5 + 0.5).clamp(0.0, 127.0) as u8;
    (q7 << 1) | (p & 1)
}

#[inline]
fn unquant_7(v: u8) -> u8 {
    let v = v & 0x7F;
    (v << 1) | (v >> 6)
}

#[inline]
fn quant_7(x: f32) -> u8 {
    let target = x.clamp(0.0, 255.0);
    let q = ((target * 127.0 / 255.0) + 0.5).clamp(0.0, 127.0) as u8;
    q & 0x7F
}

struct Mode6Solution {
    ep0: [u8; 4],
    ep1: [u8; 4],
    p0: u8,
    p1: u8,
    indices: [u8; 16],
    err: u64,
}

#[inline]
fn evaluate_mode6(
    pixels: &[[u8; 4]; 16],
    ep0: [u8; 4],
    ep1: [u8; 4],
    p0: u8,
    p1: u8,
) -> Mode6Solution {
    let mut pal = [[0u8; 4]; 16];
    for (k, &w) in BC7_WEIGHTS_4.iter().enumerate() {
        pal[k] = [
            bc7_interp(ep0[0], ep1[0], w),
            bc7_interp(ep0[1], ep1[1], w),
            bc7_interp(ep0[2], ep1[2], w),
            bc7_interp(ep0[3], ep1[3], w),
        ];
    }
    let mut indices = [0u8; 16];
    let mut total_err = 0u64;
    for (i, px) in pixels.iter().enumerate() {
        let mut best_idx = 0u8;
        let mut best_err = u32::MAX;
        for (k, p) in pal.iter().enumerate() {
            let dr = i32::from(px[0]) - i32::from(p[0]);
            let dg = i32::from(px[1]) - i32::from(p[1]);
            let db = i32::from(px[2]) - i32::from(p[2]);
            let da = i32::from(px[3]) - i32::from(p[3]);
            let e = (dr * dr + dg * dg + db * db + da * da) as u32;
            if e < best_err {
                best_err = e;
                best_idx = k as u8;
                if e == 0 {
                    break;
                }
            }
        }
        indices[i] = best_idx;
        total_err += u64::from(best_err);
    }
    Mode6Solution {
        ep0,
        ep1,
        p0,
        p1,
        indices,
        err: total_err,
    }
}

fn evaluate_mode6_float_endpoints(
    pixels: &[[u8; 4]; 16],
    f0: [f32; 4],
    f1: [f32; 4],
) -> Mode6Solution {
    let mut best: Option<Mode6Solution> = None;
    for p0 in 0..=1u8 {
        let ep0 = [
            quantize_with_pbit(f0[0], p0),
            quantize_with_pbit(f0[1], p0),
            quantize_with_pbit(f0[2], p0),
            quantize_with_pbit(f0[3], p0),
        ];
        for p1 in 0..=1u8 {
            let ep1 = [
                quantize_with_pbit(f1[0], p1),
                quantize_with_pbit(f1[1], p1),
                quantize_with_pbit(f1[2], p1),
                quantize_with_pbit(f1[3], p1),
            ];
            let sol = evaluate_mode6(pixels, ep0, ep1, p0, p1);
            if best.as_ref().is_none_or(|b| sol.err < b.err) {
                best = Some(sol);
            }
        }
    }
    best.expect("4 parity combinations evaluated")
}

fn refine_mode6_lsq(pixels: &[[u8; 4]; 16], indices: &[u8; 16]) -> Option<([f32; 4], [f32; 4])> {
    let mut aa = 0.0f32;
    let mut ab = 0.0f32;
    let mut bb = 0.0f32;
    let mut sa = [0.0f32; 4];
    let mut sb = [0.0f32; 4];

    for (i, px) in pixels.iter().enumerate() {
        let w1 = f32::from(BC7_WEIGHTS_4[usize::from(indices[i])]) * (1.0 / 64.0);
        let w0 = 1.0 - w1;
        aa += w0 * w0;
        ab += w0 * w1;
        bb += w1 * w1;
        for c in 0..4 {
            let v = f32::from(px[c]);
            sa[c] += w0 * v;
            sb[c] += w1 * v;
        }
    }

    let det = aa * bb - ab * ab;
    if det.abs() < 1e-4 {
        return None;
    }
    let inv_det = 1.0 / det;
    let mut f0 = [0.0f32; 4];
    let mut f1 = [0.0f32; 4];
    for c in 0..4 {
        f0[c] = ((bb * sa[c] - ab * sb[c]) * inv_det).clamp(0.0, 255.0);
        f1[c] = ((aa * sb[c] - ab * sa[c]) * inv_det).clamp(0.0, 255.0);
    }
    Some((f0, f1))
}

fn polish_mode6_channels(pixels: &[[u8; 4]; 16], sol: &mut Mode6Solution) {
    if sol.err == 0 {
        return;
    }
    for endpoint in 0..2 {
        for ch in 0..4 {
            let orig = if endpoint == 0 {
                sol.ep0[ch]
            } else {
                sol.ep1[ch]
            };
            let mut cur_ch_err = 0u32;
            for (i, px) in pixels.iter().enumerate() {
                let w = BC7_WEIGHTS_4[usize::from(sol.indices[i])];
                let pred = bc7_interp(sol.ep0[ch], sol.ep1[ch], w);
                let d = i32::from(px[ch]) - i32::from(pred);
                cur_ch_err += (d * d) as u32;
            }
            let mut best_val = orig;
            let mut best_ch_err = cur_ch_err;
            for delta in [-2i16, 2i16] {
                let cand = i16::from(orig) + delta;
                if !(0..=255).contains(&cand) {
                    continue;
                }
                let cand_u8 = cand as u8;
                let (e0, e1) = if endpoint == 0 {
                    (cand_u8, sol.ep1[ch])
                } else {
                    (sol.ep0[ch], cand_u8)
                };
                let mut err = 0u32;
                for (i, px) in pixels.iter().enumerate() {
                    let w = BC7_WEIGHTS_4[usize::from(sol.indices[i])];
                    let pred = bc7_interp(e0, e1, w);
                    let d = i32::from(px[ch]) - i32::from(pred);
                    err += (d * d) as u32;
                }
                if err < best_ch_err {
                    best_ch_err = err;
                    best_val = cand_u8;
                }
            }
            if best_val != orig {
                if endpoint == 0 {
                    sol.ep0[ch] = best_val;
                } else {
                    sol.ep1[ch] = best_val;
                }
                sol.err = sol.err - u64::from(cur_ch_err) + u64::from(best_ch_err);
            }
        }
    }
}

fn pack_mode6(mut sol: Mode6Solution) -> [u8; 16] {
    // Enforce BC7 Mode 6 anchor constraint: pixel 0 index MSB must be 0 (`idx[0] <= 7`).
    if sol.indices[0] >= 8 {
        std::mem::swap(&mut sol.ep0, &mut sol.ep1);
        std::mem::swap(&mut sol.p0, &mut sol.p1);
        for idx in &mut sol.indices {
            *idx = 15 - *idx;
        }
    }
    let mut w = Bc7BitWriter::new();
    w.write(1 << 6, 7); // Mode 6 prefix: 0b0100_0000
    for c in 0..4 {
        w.write(u32::from(sol.ep0[c] >> 1), 7);
        w.write(u32::from(sol.ep1[c] >> 1), 7);
    }
    w.write(u32::from(sol.p0), 1);
    w.write(u32::from(sol.p1), 1);
    for (i, &idx) in sol.indices.iter().enumerate() {
        w.write(u32::from(idx), if i == 0 { 3 } else { 4 });
    }
    w.finish()
}

fn encode_mode6_constant(px: [u8; 4]) -> Mode6Solution {
    let mut best: Option<Mode6Solution> = None;
    for p0 in 0..=1u8 {
        for p1 in 0..=1u8 {
            // Try exact interpolation at index 7 (w=30, anchor-safe) and index 0 (w=0).
            let mut ep0 = [0u8; 4];
            let mut ep1 = [0u8; 4];
            for c in 0..4 {
                let target = px[c];
                let q0 = quantize_with_pbit(f32::from(target), p0);
                let q1 = quantize_with_pbit(f32::from(target), p1);
                ep0[c] = q0;
                ep1[c] = q1;
                // Search tiny ±2 neighborhood around target to hit exact byte via w[7]=30.
                let mut best_c_err = i32::MAX;
                for d0 in [-2i16, 0, 2] {
                    let c0 = i16::from(q0) + d0;
                    if !(0..=255).contains(&c0) {
                        continue;
                    }
                    for d1 in [-2i16, 0, 2] {
                        let c1 = i16::from(q1) + d1;
                        if !(0..=255).contains(&c1) {
                            continue;
                        }
                        let v = bc7_interp(c0 as u8, c1 as u8, BC7_WEIGHTS_4[7]);
                        let e = (i32::from(target) - i32::from(v)).abs();
                        if e < best_c_err {
                            best_c_err = e;
                            ep0[c] = c0 as u8;
                            ep1[c] = c1 as u8;
                            if e == 0 {
                                break;
                            }
                        }
                    }
                    if best_c_err == 0 {
                        break;
                    }
                }
            }
            let mut err = 0u64;
            for c in 0..4 {
                let d = i32::from(px[c]) - i32::from(bc7_interp(ep0[c], ep1[c], BC7_WEIGHTS_4[7]));
                err += 16 * (d * d) as u64;
            }
            let sol = Mode6Solution {
                ep0,
                ep1,
                p0,
                p1,
                indices: [7; 16],
                err,
            };
            if best.as_ref().is_none_or(|b| sol.err < b.err) {
                best = Some(sol);
                if err == 0 {
                    return best.unwrap();
                }
            }
        }
    }
    best.expect("constant mode 6 solution")
}

fn solve_mode6(pixels: &[[u8; 4]; 16], min_c: [u8; 4], max_c: [u8; 4]) -> Mode6Solution {
    if min_c == max_c {
        return encode_mode6_constant(min_c);
    }

    let mut mean = [0.0f32; 4];
    for px in pixels {
        for c in 0..4 {
            mean[c] += f32::from(px[c]);
        }
    }
    for m in &mut mean {
        *m *= 1.0 / 16.0;
    }

    // 4x4 symmetric covariance matrix stored as 10 upper-triangular entries.
    let mut cov = [0.0f32; 10];
    for px in pixels {
        let d = [
            f32::from(px[0]) - mean[0],
            f32::from(px[1]) - mean[1],
            f32::from(px[2]) - mean[2],
            f32::from(px[3]) - mean[3],
        ];
        cov[0] += d[0] * d[0];
        cov[1] += d[0] * d[1];
        cov[2] += d[0] * d[2];
        cov[3] += d[0] * d[3];
        cov[4] += d[1] * d[1];
        cov[5] += d[1] * d[2];
        cov[6] += d[1] * d[3];
        cov[7] += d[2] * d[2];
        cov[8] += d[2] * d[3];
        cov[9] += d[3] * d[3];
    }

    let mut axis = [
        f32::from(max_c[0] - min_c[0]),
        f32::from(max_c[1] - min_c[1]),
        f32::from(max_c[2] - min_c[2]),
        f32::from(max_c[3] - min_c[3]),
    ];
    for _ in 0..8 {
        let nx = cov[0] * axis[0] + cov[1] * axis[1] + cov[2] * axis[2] + cov[3] * axis[3];
        let ny = cov[1] * axis[0] + cov[4] * axis[1] + cov[5] * axis[2] + cov[6] * axis[3];
        let nz = cov[2] * axis[0] + cov[5] * axis[1] + cov[7] * axis[2] + cov[8] * axis[3];
        let nw = cov[3] * axis[0] + cov[6] * axis[1] + cov[8] * axis[2] + cov[9] * axis[3];
        let norm = (nx * nx + ny * ny + nz * nz + nw * nw).sqrt();
        if norm <= 1e-6 {
            break;
        }
        axis = [nx / norm, ny / norm, nz / norm, nw / norm];
    }

    let mut min_proj = f32::INFINITY;
    let mut max_proj = f32::NEG_INFINITY;
    let mut min_px = pixels[0];
    let mut max_px = pixels[0];
    for &px in pixels {
        let proj = f32::from(px[0]) * axis[0]
            + f32::from(px[1]) * axis[1]
            + f32::from(px[2]) * axis[2]
            + f32::from(px[3]) * axis[3];
        if proj < min_proj {
            min_proj = proj;
            min_px = px;
        }
        if proj > max_proj {
            max_proj = proj;
            max_px = px;
        }
    }

    let to_f32 = |p: [u8; 4]| {
        [
            f32::from(p[0]),
            f32::from(p[1]),
            f32::from(p[2]),
            f32::from(p[3]),
        ]
    };
    let mut best = evaluate_mode6_float_endpoints(pixels, to_f32(min_px), to_f32(max_px));

    if best.err > 0 {
        let bbox = evaluate_mode6_float_endpoints(pixels, to_f32(min_c), to_f32(max_c));
        if bbox.err < best.err {
            best = bbox;
        }
    }

    // Iterative least-squares endpoint refinement.
    for _ in 0..3 {
        if best.err == 0 {
            break;
        }
        let Some((rf0, rf1)) = refine_mode6_lsq(pixels, &best.indices) else {
            break;
        };
        let refined = evaluate_mode6_float_endpoints(pixels, rf0, rf1);
        if refined.err < best.err {
            best = refined;
        } else {
            break;
        }
    }

    polish_mode6_channels(pixels, &mut best);
    best
}

struct Mode5Solution {
    rgb0_7: [u8; 3],
    rgb1_7: [u8; 3],
    a0: u8,
    a1: u8,
    c_idx: [u8; 16],
    a_idx: [u8; 16],
    err: u64,
}

fn evaluate_mode5_rgb(pixels: &[[u8; 4]; 16], rgb0_7: [u8; 3], rgb1_7: [u8; 3]) -> ([u8; 16], u64) {
    let e0 = [
        unquant_7(rgb0_7[0]),
        unquant_7(rgb0_7[1]),
        unquant_7(rgb0_7[2]),
    ];
    let e1 = [
        unquant_7(rgb1_7[0]),
        unquant_7(rgb1_7[1]),
        unquant_7(rgb1_7[2]),
    ];
    let mut pal = [[0u8; 3]; 4];
    for (k, &w) in BC7_WEIGHTS_2.iter().enumerate() {
        pal[k] = [
            bc7_interp(e0[0], e1[0], w),
            bc7_interp(e0[1], e1[1], w),
            bc7_interp(e0[2], e1[2], w),
        ];
    }
    let mut idx = [0u8; 16];
    let mut total = 0u64;
    for (i, px) in pixels.iter().enumerate() {
        let mut best_k = 0u8;
        let mut best_e = u32::MAX;
        for (k, p) in pal.iter().enumerate() {
            let dr = i32::from(px[0]) - i32::from(p[0]);
            let dg = i32::from(px[1]) - i32::from(p[1]);
            let db = i32::from(px[2]) - i32::from(p[2]);
            let e = (dr * dr + dg * dg + db * db) as u32;
            if e < best_e {
                best_e = e;
                best_k = k as u8;
            }
        }
        idx[i] = best_k;
        total += u64::from(best_e);
    }
    (idx, total)
}

fn evaluate_mode5_alpha(pixels: &[[u8; 4]; 16], a0: u8, a1: u8) -> ([u8; 16], u64) {
    let pal = [
        bc7_interp(a0, a1, BC7_WEIGHTS_2[0]),
        bc7_interp(a0, a1, BC7_WEIGHTS_2[1]),
        bc7_interp(a0, a1, BC7_WEIGHTS_2[2]),
        bc7_interp(a0, a1, BC7_WEIGHTS_2[3]),
    ];
    let mut idx = [0u8; 16];
    let mut total = 0u64;
    for (i, px) in pixels.iter().enumerate() {
        let mut best_k = 0u8;
        let mut best_e = u32::MAX;
        for (k, &p) in pal.iter().enumerate() {
            let da = i32::from(px[3]) - i32::from(p);
            let e = (da * da) as u32;
            if e < best_e {
                best_e = e;
                best_k = k as u8;
            }
        }
        idx[i] = best_k;
        total += u64::from(best_e);
    }
    (idx, total)
}

/// BC7 Mode 5 (1 subset, rotation=0, 7-bit RGB + 8-bit A, separate 2-bit RGB and 2-bit A indices).
/// Excels on alpha-cutout and UI blocks where alpha edges are uncorrelated with RGB gradients.
fn solve_mode5(pixels: &[[u8; 4]; 16], min_c: [u8; 4], max_c: [u8; 4]) -> Mode5Solution {
    // 3D RGB PCA for RGB endpoints.
    let mut mean = [0.0f32; 3];
    for px in pixels {
        for c in 0..3 {
            mean[c] += f32::from(px[c]);
        }
    }
    for m in &mut mean {
        *m *= 1.0 / 16.0;
    }
    let mut cov = [0.0f32; 6];
    for px in pixels {
        let dx = f32::from(px[0]) - mean[0];
        let dy = f32::from(px[1]) - mean[1];
        let dz = f32::from(px[2]) - mean[2];
        cov[0] += dx * dx;
        cov[1] += dx * dy;
        cov[2] += dx * dz;
        cov[3] += dy * dy;
        cov[4] += dy * dz;
        cov[5] += dz * dz;
    }
    let mut axis = [
        f32::from(max_c[0] - min_c[0]),
        f32::from(max_c[1] - min_c[1]),
        f32::from(max_c[2] - min_c[2]),
    ];
    for _ in 0..6 {
        let nx = cov[0] * axis[0] + cov[1] * axis[1] + cov[2] * axis[2];
        let ny = cov[1] * axis[0] + cov[3] * axis[1] + cov[4] * axis[2];
        let nz = cov[2] * axis[0] + cov[4] * axis[1] + cov[5] * axis[2];
        let norm = (nx * nx + ny * ny + nz * nz).sqrt();
        if norm <= 1e-6 {
            break;
        }
        axis = [nx / norm, ny / norm, nz / norm];
    }
    let mut min_proj = f32::INFINITY;
    let mut max_proj = f32::NEG_INFINITY;
    let mut min_rgb = [pixels[0][0], pixels[0][1], pixels[0][2]];
    let mut max_rgb = min_rgb;
    for &px in pixels {
        let proj =
            f32::from(px[0]) * axis[0] + f32::from(px[1]) * axis[1] + f32::from(px[2]) * axis[2];
        if proj < min_proj {
            min_proj = proj;
            min_rgb = [px[0], px[1], px[2]];
        }
        if proj > max_proj {
            max_proj = proj;
            max_rgb = [px[0], px[1], px[2]];
        }
    }

    let mut rgb0_7 = [
        quant_7(f32::from(min_rgb[0])),
        quant_7(f32::from(min_rgb[1])),
        quant_7(f32::from(min_rgb[2])),
    ];
    let mut rgb1_7 = [
        quant_7(f32::from(max_rgb[0])),
        quant_7(f32::from(max_rgb[1])),
        quant_7(f32::from(max_rgb[2])),
    ];
    let (mut c_idx, mut c_err) = evaluate_mode5_rgb(pixels, rgb0_7, rgb1_7);

    // 2 rounds of LSQ refinement for RGB.
    for _ in 0..2 {
        if c_err == 0 {
            break;
        }
        let mut aa = 0.0f32;
        let mut ab = 0.0f32;
        let mut bb = 0.0f32;
        let mut sa = [0.0f32; 3];
        let mut sb = [0.0f32; 3];
        for (i, px) in pixels.iter().enumerate() {
            let w1 = f32::from(BC7_WEIGHTS_2[usize::from(c_idx[i])]) * (1.0 / 64.0);
            let w0 = 1.0 - w1;
            aa += w0 * w0;
            ab += w0 * w1;
            bb += w1 * w1;
            for c in 0..3 {
                let v = f32::from(px[c]);
                sa[c] += w0 * v;
                sb[c] += w1 * v;
            }
        }
        let det = aa * bb - ab * ab;
        if det.abs() < 1e-4 {
            break;
        }
        let inv = 1.0 / det;
        let cand0 = [
            quant_7((bb * sa[0] - ab * sb[0]) * inv),
            quant_7((bb * sa[1] - ab * sb[1]) * inv),
            quant_7((bb * sa[2] - ab * sb[2]) * inv),
        ];
        let cand1 = [
            quant_7((aa * sb[0] - ab * sa[0]) * inv),
            quant_7((aa * sb[1] - ab * sa[1]) * inv),
            quant_7((aa * sb[2] - ab * sa[2]) * inv),
        ];
        let (n_idx, n_err) = evaluate_mode5_rgb(pixels, cand0, cand1);
        if n_err < c_err {
            rgb0_7 = cand0;
            rgb1_7 = cand1;
            c_idx = n_idx;
            c_err = n_err;
        } else {
            break;
        }
    }

    // Independent 8-bit Alpha endpoints + 2 rounds LSQ refinement.
    let mut a0 = min_c[3];
    let mut a1 = max_c[3];
    let (mut a_idx, mut a_err) = evaluate_mode5_alpha(pixels, a0, a1);
    for _ in 0..2 {
        if a_err == 0 {
            break;
        }
        let mut aa = 0.0f32;
        let mut ab = 0.0f32;
        let mut bb = 0.0f32;
        let mut sa = 0.0f32;
        let mut sb = 0.0f32;
        for (i, px) in pixels.iter().enumerate() {
            let w1 = f32::from(BC7_WEIGHTS_2[usize::from(a_idx[i])]) * (1.0 / 64.0);
            let w0 = 1.0 - w1;
            aa += w0 * w0;
            ab += w0 * w1;
            bb += w1 * w1;
            let v = f32::from(px[3]);
            sa += w0 * v;
            sb += w1 * v;
        }
        let det = aa * bb - ab * ab;
        if det.abs() < 1e-4 {
            break;
        }
        let inv = 1.0 / det;
        let na0 = ((bb * sa - ab * sb) * inv + 0.5).clamp(0.0, 255.0) as u8;
        let na1 = ((aa * sb - ab * sa) * inv + 0.5).clamp(0.0, 255.0) as u8;
        let (n_idx, n_err) = evaluate_mode5_alpha(pixels, na0, na1);
        if n_err < a_err {
            a0 = na0;
            a1 = na1;
            a_idx = n_idx;
            a_err = n_err;
        } else {
            break;
        }
    }

    Mode5Solution {
        rgb0_7,
        rgb1_7,
        a0,
        a1,
        c_idx,
        a_idx,
        err: c_err + a_err,
    }
}

fn pack_mode5(mut sol: Mode5Solution) -> [u8; 16] {
    if sol.c_idx[0] >= 2 {
        std::mem::swap(&mut sol.rgb0_7, &mut sol.rgb1_7);
        for idx in &mut sol.c_idx {
            *idx = 3 - *idx;
        }
    }
    if sol.a_idx[0] >= 2 {
        std::mem::swap(&mut sol.a0, &mut sol.a1);
        for idx in &mut sol.a_idx {
            *idx = 3 - *idx;
        }
    }
    let mut w = Bc7BitWriter::new();
    w.write(1 << 5, 6); // Mode 5 prefix: 0b0010_0000
    w.write(0, 2); // rotation = 0
    for c in 0..3 {
        w.write(u32::from(sol.rgb0_7[c]), 7);
        w.write(u32::from(sol.rgb1_7[c]), 7);
    }
    w.write(u32::from(sol.a0), 8);
    w.write(u32::from(sol.a1), 8);
    for (i, &idx) in sol.c_idx.iter().enumerate() {
        w.write(u32::from(idx), if i == 0 { 1 } else { 2 });
    }
    for (i, &idx) in sol.a_idx.iter().enumerate() {
        w.write(u32::from(idx), if i == 0 { 1 } else { 2 });
    }
    w.finish()
}

pub(crate) fn encode_bc7_block(pixels: &[[u8; 4]; 16]) -> [u8; 16] {
    let mut min_c = [255u8; 4];
    let mut max_c = [0u8; 4];
    for px in pixels {
        for c in 0..4 {
            min_c[c] = min_c[c].min(px[c]);
            max_c[c] = max_c[c].max(px[c]);
        }
    }

    let m6 = solve_mode6(pixels, min_c, max_c);
    if min_c[3] != max_c[3] && m6.err > 0 {
        let m5 = solve_mode5(pixels, min_c, max_c);
        if m5.err < m6.err {
            return pack_mode5(m5);
        }
    }
    pack_mode6(m6)
}
