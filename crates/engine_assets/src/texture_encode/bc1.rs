//! Pure-Rust, deterministic, parallel BC1 (DXT1) 8B/block opaque RGB encoder.

use super::ktx2_write::{validate_block_aligned_rgba, write_ktx2};
use super::resize::generate_mip_pyramid;
use crate::moldpack::CompressedTextureFormat;

const PARALLEL_BLOCKS: usize = 256;

/// Encode block-aligned RGBA8 pixels to a full-mip BC1 KTX2 texture (`8 B / 4x4 block`).
pub fn encode_bc1_ktx2(
    width: u32,
    height: u32,
    rgba: &[u8],
    srgb: bool,
) -> Result<Vec<u8>, String> {
    encode_bc1_ktx2_internal(width, height, rgba, srgb, false)
}

pub(crate) fn encode_bc1_ktx2_internal(
    width: u32,
    height: u32,
    rgba: &[u8],
    srgb: bool,
    is_normal_map: bool,
) -> Result<Vec<u8>, String> {
    validate_block_aligned_rgba("BC1", width, height, rgba)?;
    let use_srgb = srgb && !is_normal_map;
    let mips = generate_mip_pyramid(width, height, rgba, use_srgb, is_normal_map);
    let mut encoded_levels = Vec::with_capacity(mips.len());
    for (mw, mh, pixels) in &mips {
        encoded_levels.push(encode_bc1_level(*mw, *mh, pixels));
    }
    let format = if use_srgb {
        CompressedTextureFormat::Bc1RgbaUnormSrgb
    } else {
        CompressedTextureFormat::Bc1RgbaUnorm
    };
    write_ktx2(format, width, height, &encoded_levels)
}

pub(crate) fn encode_bc1_level(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let bx_count = width.div_ceil(4) as usize;
    let by_count = height.div_ceil(4) as usize;
    let w = width as usize;
    let h = height as usize;
    let row_bytes = bx_count * 8;
    let mut out = vec![0u8; by_count * row_bytes];

    let encode_band = |start_by: usize, band: &mut [u8]| {
        let band_rows = band.len() / row_bytes;
        let mut block_rgb = [[0u8; 3]; 16];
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
                        block_rgb[py * 4 + px] = [rgba[off], rgba[off + 1], rgba[off + 2]];
                    }
                }
                let encoded = encode_bc1_block(&block_rgb);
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
fn rgb8_to_rgb565(rgb: [u8; 3]) -> u16 {
    let r5 = ((u16::from(rgb[0]) * 31 + 127) / 255) & 0x1F;
    let g6 = ((u16::from(rgb[1]) * 63 + 127) / 255) & 0x3F;
    let b5 = ((u16::from(rgb[2]) * 31 + 127) / 255) & 0x1F;
    (r5 << 11) | (g6 << 5) | b5
}

#[inline]
fn rgb565_to_rgb8(c: u16) -> [u8; 3] {
    let r5 = ((c >> 11) & 0x1F) as u8;
    let g6 = ((c >> 5) & 0x3F) as u8;
    let b5 = (c & 0x1F) as u8;
    [
        (r5 << 3) | (r5 >> 2),
        (g6 << 2) | (g6 >> 4),
        (b5 << 3) | (b5 >> 2),
    ]
}

#[inline]
fn opaque_palette(c0: u16, c1: u16) -> [[u8; 3]; 4] {
    let p0 = rgb565_to_rgb8(c0);
    if c0 == c1 {
        return [p0; 4];
    }
    let p1 = rgb565_to_rgb8(c1);
    let mut p2 = [0u8; 3];
    let mut p3 = [0u8; 3];
    for ch in 0..3 {
        p2[ch] = ((2 * u16::from(p0[ch]) + u16::from(p1[ch]) + 1) / 3) as u8;
        p3[ch] = ((u16::from(p0[ch]) + 2 * u16::from(p1[ch]) + 1) / 3) as u8;
    }
    [p0, p1, p2, p3]
}

#[inline]
fn ordered_endpoints(a: u16, b: u16) -> (u16, u16) {
    if a >= b { (a, b) } else { (b, a) }
}

fn evaluate_endpoints(pixels: &[[u8; 3]; 16], raw_a: u16, raw_b: u16) -> (u16, u16, u32, u64) {
    let (c0, c1) = ordered_endpoints(raw_a, raw_b);
    let palette = opaque_palette(c0, c1);
    let max_idx = if c0 == c1 { 1 } else { 4 };
    let mut indices = 0u32;
    let mut total_err = 0u64;
    for (i, px) in pixels.iter().enumerate() {
        let mut best_code = 0u32;
        let mut best_err = u32::MAX;
        for (code, pal) in palette[..max_idx].iter().enumerate() {
            let dr = i32::from(px[0]) - i32::from(pal[0]);
            let dg = i32::from(px[1]) - i32::from(pal[1]);
            let db = i32::from(px[2]) - i32::from(pal[2]);
            let err = (dr * dr + dg * dg + db * db) as u32;
            if err < best_err {
                best_err = err;
                best_code = code as u32;
            }
        }
        indices |= best_code << (i * 2);
        total_err += u64::from(best_err);
    }
    (c0, c1, indices, total_err)
}

fn refine_endpoints_lsq(pixels: &[[u8; 3]; 16], indices: u32) -> Option<(u16, u16)> {
    const W0: [f32; 4] = [3.0, 0.0, 2.0, 1.0];
    const W1: [f32; 4] = [0.0, 3.0, 1.0, 2.0];

    let mut aa = 0.0f32;
    let mut ab = 0.0f32;
    let mut bb = 0.0f32;
    let mut sum_a = [0.0f32; 3];
    let mut sum_b = [0.0f32; 3];

    for (i, px) in pixels.iter().enumerate() {
        let code = ((indices >> (i * 2)) & 0x3) as usize;
        let a = W0[code];
        let b = W1[code];
        aa += a * a;
        ab += a * b;
        bb += b * b;
        for ch in 0..3 {
            let v = f32::from(px[ch]) * 3.0;
            sum_a[ch] += a * v;
            sum_b[ch] += b * v;
        }
    }

    let det = aa * bb - ab * ab;
    if det.abs() < 1e-4 {
        return None;
    }
    let inv_det = 1.0 / det;
    let mut c0_rgb = [0u8; 3];
    let mut c1_rgb = [0u8; 3];
    for ch in 0..3 {
        let x0 = (bb * sum_a[ch] - ab * sum_b[ch]) * inv_det;
        let x1 = (aa * sum_b[ch] - ab * sum_a[ch]) * inv_det;
        c0_rgb[ch] = (x0 + 0.5).clamp(0.0, 255.0) as u8;
        c1_rgb[ch] = (x1 + 0.5).clamp(0.0, 255.0) as u8;
    }
    Some((rgb8_to_rgb565(c0_rgb), rgb8_to_rgb565(c1_rgb)))
}

fn encode_bc1_block(pixels: &[[u8; 3]; 16]) -> [u8; 8] {
    let mut min_c = [255u8; 3];
    let mut max_c = [0u8; 3];
    let mut mean = [0.0f32; 3];
    for px in pixels {
        for ch in 0..3 {
            min_c[ch] = min_c[ch].min(px[ch]);
            max_c[ch] = max_c[ch].max(px[ch]);
            mean[ch] += f32::from(px[ch]);
        }
    }
    if min_c == max_c {
        let c = rgb8_to_rgb565(min_c);
        let [lo, hi] = c.to_le_bytes();
        return [lo, hi, lo, hi, 0, 0, 0, 0];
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
    let mut min_px = pixels[0];
    let mut max_px = pixels[0];
    for &px in pixels {
        let proj =
            f32::from(px[0]) * axis[0] + f32::from(px[1]) * axis[1] + f32::from(px[2]) * axis[2];
        if proj < min_proj {
            min_proj = proj;
            min_px = px;
        }
        if proj > max_proj {
            max_proj = proj;
            max_px = px;
        }
    }

    let inset_min = [
        min_c[0].saturating_add((max_c[0] - min_c[0]) >> 4),
        min_c[1].saturating_add((max_c[1] - min_c[1]) >> 4),
        min_c[2].saturating_add((max_c[2] - min_c[2]) >> 4),
    ];
    let inset_max = [
        max_c[0].saturating_sub((max_c[0] - min_c[0]) >> 4),
        max_c[1].saturating_sub((max_c[1] - min_c[1]) >> 4),
        max_c[2].saturating_sub((max_c[2] - min_c[2]) >> 4),
    ];

    let candidates = [
        (rgb8_to_rgb565(max_px), rgb8_to_rgb565(min_px)),
        (rgb8_to_rgb565(inset_max), rgb8_to_rgb565(inset_min)),
        (rgb8_to_rgb565(max_c), rgb8_to_rgb565(min_c)),
    ];

    let mut best = evaluate_endpoints(pixels, candidates[0].0, candidates[0].1);
    for &(a, b) in &candidates[1..] {
        let cand = evaluate_endpoints(pixels, a, b);
        if cand.3 < best.3 {
            best = cand;
        }
    }

    for _ in 0..2 {
        let Some((ra, rb)) = refine_endpoints_lsq(pixels, best.2) else {
            break;
        };
        let refined = evaluate_endpoints(pixels, ra, rb);
        if refined.3 < best.3 {
            best = refined;
        } else {
            break;
        }
    }

    let [c0_lo, c0_hi] = best.0.to_le_bytes();
    let [c1_lo, c1_hi] = best.1.to_le_bytes();
    let [i0, i1, i2, i3] = best.2.to_le_bytes();
    [c0_lo, c0_hi, c1_lo, c1_hi, i0, i1, i2, i3]
}
