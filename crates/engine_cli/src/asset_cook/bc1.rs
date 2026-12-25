//! Pure-Rust deterministic BC1 (DXT1) block encoder, linear-light box-filter
//! mipmap pyramid generator, and spec-compliant Khronos KTX2 binary writer.

use engine_assets::moldpack::{
    KTX2_IDENTIFIER, MAX_KTX2_DIMENSION, VK_FORMAT_BC1_RGB_SRGB_BLOCK,
    VK_FORMAT_BC1_RGB_UNORM_BLOCK, parse_ktx2,
};
use std::sync::OnceLock;

const KHR_DF_MODEL_BC1A: u8 = 128;
const KHR_DF_PRIMARIES_BT709: u8 = 1;
const KHR_DF_TRANSFER_LINEAR: u8 = 1;
const KHR_DF_TRANSFER_SRGB: u8 = 2;
const KHR_DF_FLAG_ALPHA_STRAIGHT: u8 = 0;
const KHR_DF_CHANNEL_BC1A_COLOR: u32 = 0;

/// Number of mip levels in a complete pyramid down to `1x1` (`floor(log2(max(w, h))) + 1`).
pub fn full_mip_count(width: u32, height: u32) -> usize {
    let max_dim = width.max(height);
    if max_dim == 0 {
        0
    } else {
        (32 - max_dim.leading_zeros()) as usize
    }
}

/// Compute PSNR (in dB) and RMS per-channel error over RGB channels between two RGBA8 buffers.
pub fn compute_rgb_psnr_and_rms(original_rgba: &[u8], decoded_rgba: &[u8]) -> (f64, f64) {
    assert_eq!(original_rgba.len(), decoded_rgba.len());
    let pixel_count = original_rgba.len() / 4;
    if pixel_count == 0 {
        return (f64::INFINITY, 0.0);
    }
    let mut sq_err = 0.0f64;
    for (a, b) in original_rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(decoded_rgba.as_chunks::<4>().0.iter())
    {
        for ch in 0..3 {
            let d = f64::from(a[ch]) - f64::from(b[ch]);
            sq_err += d * d;
        }
    }
    let mse = sq_err / ((pixel_count * 3) as f64);
    let rms = mse.sqrt();
    let psnr = if mse <= 0.0 {
        f64::INFINITY
    } else {
        10.0 * ((255.0 * 255.0) / mse).log10()
    };
    (psnr, rms)
}

/// Pure-Rust deterministic BC1 (DXT1) KTX2 encoder generating a complete mip pyramid
/// down to `1x1` with a spec-compliant Khronos DFD, validated against `parse_ktx2`.
pub fn encode_bc1_ktx2(
    width: u32,
    height: u32,
    rgba: &[u8],
    srgb: bool,
) -> Result<Vec<u8>, String> {
    if width == 0
        || height == 0
        || width > MAX_KTX2_DIMENSION
        || height > MAX_KTX2_DIMENSION
        || !width.is_multiple_of(4)
        || !height.is_multiple_of(4)
    {
        return Err(format!(
            "BC1 KTX2 dimensions {width}x{height} must be multiples of 4 in 4..={MAX_KTX2_DIMENSION}"
        ));
    }
    let expected_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "BC1 KTX2 pixel buffer size overflow".to_owned())?;
    if rgba.len() != expected_len {
        return Err(format!(
            "RGBA buffer length {} does not match {width}x{height}x4 ({expected_len})",
            rgba.len()
        ));
    }

    let mips = generate_mip_pyramid(width, height, rgba, srgb);
    let level_count = mips.len();
    debug_assert_eq!(level_count, full_mip_count(width, height));

    let mut encoded_levels: Vec<Vec<u8>> = Vec::with_capacity(level_count);
    for (mw, mh, pixels) in &mips {
        encoded_levels.push(encode_bc1_level(*mw, *mh, pixels));
    }

    let vk_format = if srgb {
        VK_FORMAT_BC1_RGB_SRGB_BLOCK
    } else {
        VK_FORMAT_BC1_RGB_UNORM_BLOCK
    };
    let dfd = build_bc1_dfd(srgb);
    let dfd_offset = 80u32 + (level_count as u32) * 24;
    let dfd_length = dfd.len() as u32;

    // Align payload start to 8 bytes (BC1 texel block size).
    let payload_start = align_up(dfd_offset as usize + dfd.len(), 8);
    let mut level_offsets = vec![0u64; level_count];
    let mut cursor = payload_start;
    // Per KTX2 spec, store mip level payloads smallest-to-largest on disk.
    for lvl in (0..level_count).rev() {
        cursor = align_up(cursor, 8);
        level_offsets[lvl] = cursor as u64;
        cursor += encoded_levels[lvl].len();
    }

    let mut out = Vec::with_capacity(cursor);
    out.extend_from_slice(&KTX2_IDENTIFIER);
    out.extend_from_slice(&vk_format.to_le_bytes()); // vkFormat
    out.extend_from_slice(&1u32.to_le_bytes()); // typeSize = 1 for block-compressed
    out.extend_from_slice(&width.to_le_bytes()); // pixelWidth
    out.extend_from_slice(&height.to_le_bytes()); // pixelHeight
    out.extend_from_slice(&0u32.to_le_bytes()); // pixelDepth = 0 (2D)
    out.extend_from_slice(&0u32.to_le_bytes()); // layerCount = 0 (non-array)
    out.extend_from_slice(&1u32.to_le_bytes()); // faceCount = 1
    out.extend_from_slice(&(level_count as u32).to_le_bytes()); // levelCount
    out.extend_from_slice(&0u32.to_le_bytes()); // supercompressionScheme = 0
    out.extend_from_slice(&dfd_offset.to_le_bytes()); // dfdByteOffset
    out.extend_from_slice(&dfd_length.to_le_bytes()); // dfdByteLength
    out.extend_from_slice(&0u32.to_le_bytes()); // kvdByteOffset
    out.extend_from_slice(&0u32.to_le_bytes()); // kvdByteLength
    out.extend_from_slice(&0u64.to_le_bytes()); // sgdByteOffset
    out.extend_from_slice(&0u64.to_le_bytes()); // sgdByteLength
    debug_assert_eq!(out.len(), 80);

    // Level index table (largest to smallest).
    for lvl in 0..level_count {
        let len = encoded_levels[lvl].len() as u64;
        out.extend_from_slice(&level_offsets[lvl].to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
    }

    out.extend_from_slice(&dfd);

    // Mip payloads (smallest to largest, 8-byte aligned).
    for lvl in (0..level_count).rev() {
        let target = level_offsets[lvl] as usize;
        if out.len() < target {
            out.resize(target, 0);
        }
        out.extend_from_slice(&encoded_levels[lvl]);
    }

    let parsed = parse_ktx2(&out)?;
    if parsed.width != width || parsed.height != height || parsed.levels.len() != level_count {
        return Err("Encoded KTX2 failed post-encode header/mip verification".into());
    }
    Ok(out)
}

fn align_up(value: usize, align: usize) -> usize {
    (value + align - 1) & !(align - 1)
}

fn build_bc1_dfd(srgb: bool) -> [u8; 44] {
    fn write_u32(buf: &mut [u8], offset: usize, val: u32) {
        buf[offset..offset + 4].copy_from_slice(&val.to_le_bytes());
    }
    let mut dfd = [0u8; 44];
    let transfer = if srgb {
        KHR_DF_TRANSFER_SRGB
    } else {
        KHR_DF_TRANSFER_LINEAR
    };
    write_u32(&mut dfd, 0, 44);
    write_u32(&mut dfd, 4, 0);
    write_u32(&mut dfd, 8, 2 | (40u32 << 16));
    dfd[12] = KHR_DF_MODEL_BC1A;
    dfd[13] = KHR_DF_PRIMARIES_BT709;
    dfd[14] = transfer;
    dfd[15] = KHR_DF_FLAG_ALPHA_STRAIGHT;
    dfd[16] = 3;
    dfd[17] = 3;
    dfd[18] = 0;
    dfd[19] = 0;
    dfd[20] = 8;
    write_u32(
        &mut dfd,
        28,
        (63u32 << 16) | (KHR_DF_CHANNEL_BC1A_COLOR << 24),
    );
    write_u32(&mut dfd, 32, 0);
    write_u32(&mut dfd, 36, 0);
    write_u32(&mut dfd, 40, u32::MAX);
    dfd
}

fn srgb_to_linear_lut() -> &'static [f32; 256] {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = [0.0f32; 256];
        for (i, slot) in table.iter_mut().enumerate() {
            let s = (i as f32) / 255.0;
            *slot = if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            };
        }
        table
    })
}

#[inline]
fn linear_to_srgb_u8(linear: f32) -> u8 {
    let c = linear.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}

fn generate_mip_pyramid(
    width: u32,
    height: u32,
    base_rgba: &[u8],
    srgb: bool,
) -> Vec<(u32, u32, Vec<u8>)> {
    let count = full_mip_count(width, height);
    let mut levels = Vec::with_capacity(count);
    levels.push((width, height, base_rgba.to_vec()));

    let mut cur_w = width;
    let mut cur_h = height;
    while cur_w > 1 || cur_h > 1 {
        let next_w = (cur_w / 2).max(1);
        let next_h = (cur_h / 2).max(1);
        let prev = &levels.last().expect("mip 0 present").2;
        let next = downsample_box(prev, cur_w, cur_h, next_w, next_h, srgb);
        levels.push((next_w, next_h, next));
        cur_w = next_w;
        cur_h = next_h;
    }
    levels
}

fn downsample_box(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    srgb: bool,
) -> Vec<u8> {
    let lut = srgb_to_linear_lut();
    let sw = src_w as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let mut dst = vec![0u8; dw * dh * 4];

    for dy in 0..dh {
        let sy0 = dy * 2;
        let sy1 = if dy + 1 == dh {
            src_h as usize
        } else {
            (sy0 + 2).min(src_h as usize)
        };
        for dx in 0..dw {
            let sx0 = dx * 2;
            let sx1 = if dx + 1 == dw { sw } else { (sx0 + 2).min(sw) };
            let out_idx = (dy * dw + dx) * 4;
            if srgb {
                let mut acc = [0.0f32; 3];
                let mut alpha_sum = 0u32;
                let mut n = 0u32;
                for sy in sy0..sy1 {
                    for sx in sx0..sx1 {
                        let idx = (sy * sw + sx) * 4;
                        acc[0] += lut[usize::from(src[idx])];
                        acc[1] += lut[usize::from(src[idx + 1])];
                        acc[2] += lut[usize::from(src[idx + 2])];
                        alpha_sum += u32::from(src[idx + 3]);
                        n += 1;
                    }
                }
                let inv = 1.0 / (n as f32);
                dst[out_idx] = linear_to_srgb_u8(acc[0] * inv);
                dst[out_idx + 1] = linear_to_srgb_u8(acc[1] * inv);
                dst[out_idx + 2] = linear_to_srgb_u8(acc[2] * inv);
                dst[out_idx + 3] = ((alpha_sum + n / 2) / n) as u8;
            } else {
                let mut acc = [0u32; 4];
                let mut n = 0u32;
                for sy in sy0..sy1 {
                    for sx in sx0..sx1 {
                        let idx = (sy * sw + sx) * 4;
                        acc[0] += u32::from(src[idx]);
                        acc[1] += u32::from(src[idx + 1]);
                        acc[2] += u32::from(src[idx + 2]);
                        acc[3] += u32::from(src[idx + 3]);
                        n += 1;
                    }
                }
                let half = n / 2;
                dst[out_idx] = ((acc[0] + half) / n) as u8;
                dst[out_idx + 1] = ((acc[1] + half) / n) as u8;
                dst[out_idx + 2] = ((acc[2] + half) / n) as u8;
                dst[out_idx + 3] = ((acc[3] + half) / n) as u8;
            }
        }
    }
    dst
}

fn encode_bc1_level(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let bx_count = width.div_ceil(4) as usize;
    let by_count = height.div_ceil(4) as usize;
    let w = width as usize;
    let h = height as usize;
    let mut out = Vec::with_capacity(bx_count * by_count * 8);

    let mut block_rgb = [[0u8; 3]; 16];
    for by in 0..by_count {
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
            out.extend_from_slice(&encoded);
        }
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

    if let Some((ra, rb)) = refine_endpoints_lsq(pixels, best.2) {
        let refined = evaluate_endpoints(pixels, ra, rb);
        if refined.3 < best.3 {
            best = refined;
        }
    }

    let [c0_lo, c0_hi] = best.0.to_le_bytes();
    let [c1_lo, c1_hi] = best.1.to_le_bytes();
    let [i0, i1, i2, i3] = best.2.to_le_bytes();
    [c0_lo, c0_hi, c1_lo, c1_hi, i0, i1, i2, i3]
}
