//! Pure-Rust, deterministic, parallel BC4 (R8 UNORM, 8 B/block) and BC5 (RG8 UNORM, 16 B/block)
//! block encoders with exact 8-level & 6-level+0/255 mode selection and least-squares refinement.

use super::ktx2_write::{validate_block_aligned_rgba, write_ktx2};
use super::resize::generate_mip_pyramid;
use crate::moldpack::CompressedTextureFormat;

const PARALLEL_BLOCKS: usize = 256;

/// Encode block-aligned RGBA8 pixels (using the R channel) to a full-mip BC4 KTX2 texture.
pub fn encode_bc4_ktx2(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    validate_block_aligned_rgba("BC4", width, height, rgba)?;
    let mips = generate_mip_pyramid(width, height, rgba, false, false);
    let mut encoded_levels = Vec::with_capacity(mips.len());
    for (mw, mh, pixels) in &mips {
        encoded_levels.push(encode_bc4_level(*mw, *mh, pixels));
    }
    write_ktx2(
        CompressedTextureFormat::Bc4RUnorm,
        width,
        height,
        &encoded_levels,
    )
}

/// Encode block-aligned RGBA8 pixels (using R and G channels) to a full-mip BC5 KTX2 texture.
pub fn encode_bc5_ktx2(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    encode_bc5_ktx2_internal(width, height, rgba, false)
}

pub(crate) fn encode_bc5_ktx2_internal(
    width: u32,
    height: u32,
    rgba: &[u8],
    is_normal_map: bool,
) -> Result<Vec<u8>, String> {
    validate_block_aligned_rgba("BC5", width, height, rgba)?;
    let mips = generate_mip_pyramid(width, height, rgba, false, is_normal_map);
    let mut encoded_levels = Vec::with_capacity(mips.len());
    for (mw, mh, pixels) in &mips {
        encoded_levels.push(encode_bc5_level(*mw, *mh, pixels));
    }
    write_ktx2(
        CompressedTextureFormat::Bc5RgUnorm,
        width,
        height,
        &encoded_levels,
    )
}

pub(crate) fn encode_bc4_level(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let bx_count = width.div_ceil(4) as usize;
    let by_count = height.div_ceil(4) as usize;
    let w = width as usize;
    let h = height as usize;
    let row_bytes = bx_count * 8;
    let mut out = vec![0u8; by_count * row_bytes];

    let encode_band = |start_by: usize, band: &mut [u8]| {
        let band_rows = band.len() / row_bytes;
        let mut block = [0u8; 16];
        for r in 0..band_rows {
            let by = start_by + r;
            let dst_row = &mut band[r * row_bytes..(r + 1) * row_bytes];
            for bx in 0..bx_count {
                for py in 0..4 {
                    let sy = (by * 4 + py).min(h - 1);
                    let row = sy * w;
                    for px in 0..4 {
                        let sx = (bx * 4 + px).min(w - 1);
                        block[py * 4 + px] = rgba[(row + sx) * 4];
                    }
                }
                let encoded = encode_bc4_block(&block);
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

pub(crate) fn encode_bc5_level(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let bx_count = width.div_ceil(4) as usize;
    let by_count = height.div_ceil(4) as usize;
    let w = width as usize;
    let h = height as usize;
    let row_bytes = bx_count * 16;
    let mut out = vec![0u8; by_count * row_bytes];

    let encode_band = |start_by: usize, band: &mut [u8]| {
        let band_rows = band.len() / row_bytes;
        let mut block_r = [0u8; 16];
        let mut block_g = [0u8; 16];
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
                        block_r[py * 4 + px] = rgba[off];
                        block_g[py * 4 + px] = rgba[off + 1];
                    }
                }
                let enc_r = encode_bc4_block(&block_r);
                let enc_g = encode_bc4_block(&block_g);
                dst_row[bx * 16..bx * 16 + 8].copy_from_slice(&enc_r);
                dst_row[bx * 16 + 8..(bx + 1) * 16].copy_from_slice(&enc_g);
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
fn bc4_palette(r0: u8, r1: u8) -> [u8; 8] {
    let mut pal = [0u8; 8];
    pal[0] = r0;
    pal[1] = r1;
    if r0 > r1 {
        for k in 1..=6u16 {
            pal[(k + 1) as usize] = (((7 - k) * u16::from(r0) + k * u16::from(r1) + 3) / 7) as u8;
        }
    } else {
        for k in 1..=4u16 {
            pal[(k + 1) as usize] = (((5 - k) * u16::from(r0) + k * u16::from(r1) + 2) / 5) as u8;
        }
        pal[6] = 0;
        pal[7] = 255;
    }
    pal
}

#[inline]
fn evaluate_bc4(values: &[u8; 16], r0: u8, r1: u8) -> (u8, u8, u64, u32) {
    let pal = bc4_palette(r0, r1);
    let mut bits = 0u64;
    let mut err_sum = 0u32;
    for (i, &v) in values.iter().enumerate() {
        let mut best_code = 0u64;
        let mut best_err = u32::MAX;
        for (code, &p) in pal.iter().enumerate() {
            let d = i32::from(v) - i32::from(p);
            let e = (d * d) as u32;
            if e < best_err {
                best_err = e;
                best_code = code as u64;
                if e == 0 {
                    break;
                }
            }
        }
        bits |= best_code << (i * 3);
        err_sum += best_err;
    }
    (r0, r1, bits, err_sum)
}

fn refine_bc4_lsq(values: &[u8; 16], bits: u64, mode_8: bool) -> Option<(u8, u8)> {
    const W0_8: [f32; 8] = [7.0, 0.0, 6.0, 5.0, 4.0, 3.0, 2.0, 1.0];
    const W1_8: [f32; 8] = [0.0, 7.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
    const W0_6: [f32; 6] = [5.0, 0.0, 4.0, 3.0, 2.0, 1.0];
    const W1_6: [f32; 6] = [0.0, 5.0, 1.0, 2.0, 3.0, 4.0];

    let scale = if mode_8 { 7.0 } else { 5.0 };
    let mut aa = 0.0f32;
    let mut ab = 0.0f32;
    let mut bb = 0.0f32;
    let mut sa = 0.0f32;
    let mut sb = 0.0f32;

    for (i, &v) in values.iter().enumerate() {
        let code = ((bits >> (i * 3)) & 0x7) as usize;
        if !mode_8 && code >= 6 {
            continue;
        }
        let (a, b) = if mode_8 {
            (W0_8[code], W1_8[code])
        } else {
            (W0_6[code], W1_6[code])
        };
        aa += a * a;
        ab += a * b;
        bb += b * b;
        let scaled = f32::from(v) * scale;
        sa += a * scaled;
        sb += b * scaled;
    }

    let det = aa * bb - ab * ab;
    if det.abs() < 1e-4 {
        return None;
    }
    let inv_det = 1.0 / det;
    let x0 = ((bb * sa - ab * sb) * inv_det + 0.5).clamp(0.0, 255.0) as u8;
    let x1 = ((aa * sb - ab * sa) * inv_det + 0.5).clamp(0.0, 255.0) as u8;
    if mode_8 {
        if x0 > x1 {
            Some((x0, x1))
        } else if x1 > x0 {
            Some((x1, x0))
        } else {
            None
        }
    } else if x0 <= x1 {
        Some((x0, x1))
    } else {
        Some((x1, x0))
    }
}

pub(crate) fn encode_bc4_block(values: &[u8; 16]) -> [u8; 8] {
    let mut min_v = 255u8;
    let mut max_v = 0u8;
    let mut has_extreme = false;
    let mut min_inner = 255u8;
    let mut max_inner = 0u8;
    for &v in values {
        min_v = min_v.min(v);
        max_v = max_v.max(v);
        if v == 0 || v == 255 {
            has_extreme = true;
        } else {
            min_inner = min_inner.min(v);
            max_inner = max_inner.max(v);
        }
    }
    if min_v == max_v {
        return [min_v, min_v, 0, 0, 0, 0, 0, 0];
    }

    // Mode A: 8-level interpolation (`r0 > r1`).
    let mut best = evaluate_bc4(values, max_v, min_v);
    for _ in 0..2 {
        if best.3 == 0 {
            break;
        }
        let Some((nr0, nr1)) = refine_bc4_lsq(values, best.2, true) else {
            break;
        };
        let cand = evaluate_bc4(values, nr0, nr1);
        if cand.3 < best.3 {
            best = cand;
        } else {
            break;
        }
    }
    // Micro ±1 endpoint polish around best 8-level solution.
    if best.3 > 0 {
        let (base0, base1) = (best.0, best.1);
        for d0 in [-1i16, 0, 1] {
            for d1 in [-1i16, 0, 1] {
                if d0 == 0 && d1 == 0 {
                    continue;
                }
                let r0 = (i16::from(base0) + d0).clamp(0, 255) as u8;
                let r1 = (i16::from(base1) + d1).clamp(0, 255) as u8;
                if r0 <= r1 {
                    continue;
                }
                let cand = evaluate_bc4(values, r0, r1);
                if cand.3 < best.3 {
                    best = cand;
                }
            }
        }
    }

    // Mode B: 6-level interpolation + exact 0 and 255 (`r0 <= r1`) when extremes exist.
    if has_extreme && best.3 > 0 {
        let (r0_init, r1_init) = if min_inner <= max_inner {
            (min_inner, max_inner)
        } else {
            (min_v, max_v)
        };
        let mut best_b = evaluate_bc4(values, r0_init, r1_init);
        if best_b.3 > 0
            && let Some((nr0, nr1)) = refine_bc4_lsq(values, best_b.2, false)
        {
            let cand = evaluate_bc4(values, nr0, nr1);
            if cand.3 < best_b.3 {
                best_b = cand;
            }
        }
        if best_b.3 < best.3 {
            best = best_b;
        }
    }

    let mut out = [0u8; 8];
    out[0] = best.0;
    out[1] = best.1;
    for i in 0..6 {
        out[2 + i] = ((best.2 >> (i * 8)) & 0xFF) as u8;
    }
    out
}
