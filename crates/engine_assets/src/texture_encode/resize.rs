//! Deterministic sRGB-aware & normal-map-aware RGBA8 resizer and full mipmap pyramid generator.
//!
//! All transcendentals route through `libm` so native and `wasm32` outputs stay bit-identical.

use crate::moldpack::MAX_KTX2_DIMENSION;
use std::sync::OnceLock;

const PARALLEL_PIXELS: usize = 65_536;

/// Result of [`resize_rgba_for_compression`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResizedRgba {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub resized_from: Option<(u32, u32)>,
}

/// Number of mip levels in a complete pyramid down to `1x1` (`floor(log2(max(w, h))) + 1`).
pub fn full_mip_count(width: u32, height: u32) -> usize {
    let max_dim = width.max(height);
    if max_dim == 0 {
        0
    } else {
        (32 - max_dim.leading_zeros()) as usize
    }
}

pub(crate) fn srgb_to_linear_lut() -> &'static [f32; 256] {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = [0.0f32; 256];
        for (i, slot) in table.iter_mut().enumerate() {
            let s = (i as f32) / 255.0;
            *slot = if s <= 0.04045 {
                s / 12.92
            } else {
                libm::powf((s + 0.055) / 1.055, 2.4)
            };
        }
        table
    })
}

#[inline]
pub(crate) fn linear_to_srgb_u8(linear: f32) -> u8 {
    let c = linear.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * libm::powf(c, 1.0 / 2.4) - 0.055
    };
    (s * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}

#[inline]
fn renormalize_normal_rgb(r: f32, g: f32, b: f32) -> [u8; 3] {
    let nx = r * 2.0 - 1.0;
    let ny = g * 2.0 - 1.0;
    let nz = b * 2.0 - 1.0;
    let len = libm::sqrtf(nx * nx + ny * ny + nz * nz);
    let (ux, uy, uz) = if len > 1e-6 {
        (nx / len, ny / len, nz / len)
    } else {
        (0.0, 0.0, 1.0)
    };
    [
        ((ux * 0.5 + 0.5) * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
        ((uy * 0.5 + 0.5) * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
        ((uz * 0.5 + 0.5) * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
    ]
}

#[inline]
fn nearest_pot_clamped(v: u32, max_v: u32) -> u32 {
    let cap = max_v.clamp(4, MAX_KTX2_DIMENSION);
    let max_pot = (1u32 << (31 - cap.leading_zeros())).max(4);
    if v <= 4 {
        return 4;
    }
    if v >= max_pot {
        return max_pot;
    }
    let lo = 1u32 << (31 - v.leading_zeros());
    let hi = lo << 1;
    if hi <= max_pot && (hi - v) < (v - lo) {
        hi
    } else {
        lo
    }
}

#[inline]
fn nearest_mult4_clamped(v: u32, max_v: u32) -> u32 {
    let cap = (max_v.clamp(4, MAX_KTX2_DIMENSION) & !3).max(4);
    let rounded = (v.saturating_add(2) & !3).max(4);
    rounded.min(cap)
}

/// Compute block-aligned / max-dim / power-of-two target dimensions for compression.
pub(crate) fn compute_target_dimensions(
    width: u32,
    height: u32,
    max_dim: Option<u32>,
    resize_to_block: bool,
    power_of_two: bool,
) -> Result<(u32, u32), String> {
    if width == 0 || height == 0 {
        return Err(format!(
            "Texture dimensions {width}x{height} must be nonzero"
        ));
    }

    let effective_cap = match max_dim {
        Some(0) => return Err("max_dim must be greater than 0".into()),
        Some(limit) => limit.clamp(4, MAX_KTX2_DIMENSION),
        None => MAX_KTX2_DIMENSION,
    };

    let (mut tw, mut th) = (width, height);
    if let Some(limit) = max_dim {
        let cap = limit.clamp(4, MAX_KTX2_DIMENSION);
        if tw > cap || th > cap {
            if tw >= th {
                let scaled_h =
                    ((u64::from(th) * u64::from(cap) + u64::from(tw) / 2) / u64::from(tw)) as u32;
                tw = cap;
                th = scaled_h.max(1);
            } else {
                let scaled_w =
                    ((u64::from(tw) * u64::from(cap) + u64::from(th) / 2) / u64::from(th)) as u32;
                th = cap;
                tw = scaled_w.max(1);
            }
        }
    }

    if power_of_two {
        tw = nearest_pot_clamped(tw, effective_cap);
        th = nearest_pot_clamped(th, effective_cap);
    } else if resize_to_block {
        tw = nearest_mult4_clamped(tw, effective_cap);
        th = nearest_mult4_clamped(th, effective_cap);
    }

    if tw > MAX_KTX2_DIMENSION || th > MAX_KTX2_DIMENSION {
        return Err(format!(
            "Target texture dimensions {tw}x{th} exceed maximum {MAX_KTX2_DIMENSION}"
        ));
    }

    Ok((tw, th))
}

/// Deterministically resize an RGBA8 texture for block compression.
///
/// - Preserves aspect ratio when clamping to `max_dim`.
/// - Aligns odd/non-block-aligned dimensions to multiples of 4 (`>= 4`) when `resize_to_block`
///   is set, or to nearest power-of-two (`>= 4`) when `power_of_two` is set.
/// - Uses separable linear-light area/box downsampling (and bilinear upsampling when rounding
///   up), with sRGB decoding/encoding when `srgb && !is_normal_map` and unit-normal
///   renormalization when `is_normal_map`.
#[allow(clippy::too_many_arguments)]
pub fn resize_rgba_for_compression(
    width: u32,
    height: u32,
    rgba: &[u8],
    srgb: bool,
    is_normal_map: bool,
    max_dim: Option<u32>,
    resize_to_block: bool,
    power_of_two: bool,
) -> Result<ResizedRgba, String> {
    if width == 0 || height == 0 {
        return Err(format!(
            "Texture dimensions {width}x{height} must be nonzero"
        ));
    }
    let expected_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "RGBA buffer size overflow".to_owned())?;
    if rgba.len() != expected_len {
        return Err(format!(
            "RGBA buffer length {} does not match {width}x{height}x4 ({expected_len})",
            rgba.len()
        ));
    }

    let (tw, th) =
        compute_target_dimensions(width, height, max_dim, resize_to_block, power_of_two)?;
    if (tw, th) == (width, height) {
        return Ok(ResizedRgba {
            width,
            height,
            rgba: rgba.to_vec(),
            resized_from: None,
        });
    }

    let use_srgb = srgb && !is_normal_map;
    let resized = resample_rgba_separable(rgba, width, height, tw, th, use_srgb, is_normal_map);
    Ok(ResizedRgba {
        width: tw,
        height: th,
        rgba: resized,
        resized_from: Some((width, height)),
    })
}

fn resample_axis_weights_box(src_len: usize, dst_len: usize, d: usize) -> (usize, usize, f32, f32) {
    let scale = (src_len as f64) / (dst_len as f64);
    let start = (d as f64) * scale;
    let end = ((d + 1) as f64) * scale;
    let i0 = (start as usize).min(src_len - 1);
    let mut i1 = end.ceil() as usize;
    if i1 <= i0 {
        i1 = i0 + 1;
    }
    i1 = i1.min(src_len);
    (i0, i1, start as f32, end as f32)
}

fn resample_rgba_separable(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    srgb: bool,
    is_normal_map: bool,
) -> Vec<u8> {
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let lut = srgb_to_linear_lut();

    // Pass 1: horizontal resample `sw x sh` -> `dw x sh` in linear float RGBA.
    let mut horiz = vec![[0.0f32; 4]; dw * sh];
    let horiz_row = |sy: usize, out_row: &mut [[f32; 4]]| {
        let src_row_off = sy * sw * 4;
        if dw == sw {
            for (x, slot) in out_row.iter_mut().enumerate() {
                let off = src_row_off + x * 4;
                *slot = load_linear_pixel(src, off, srgb, lut);
            }
        } else if dw < sw {
            for (dx, slot) in out_row.iter_mut().enumerate() {
                let (i0, i1, start, end) = resample_axis_weights_box(sw, dw, dx);
                let mut acc = [0.0f32; 4];
                let mut w_sum = 0.0f32;
                for sx in i0..i1 {
                    let lo = (sx as f32).max(start);
                    let hi = ((sx + 1) as f32).min(end);
                    let w = (hi - lo).max(0.0);
                    if w > 0.0 {
                        let px = load_linear_pixel(src, src_row_off + sx * 4, srgb, lut);
                        acc[0] += px[0] * w;
                        acc[1] += px[1] * w;
                        acc[2] += px[2] * w;
                        acc[3] += px[3] * w;
                        w_sum += w;
                    }
                }
                let inv = if w_sum > 0.0 { 1.0 / w_sum } else { 0.0 };
                *slot = [acc[0] * inv, acc[1] * inv, acc[2] * inv, acc[3] * inv];
            }
        } else {
            let ratio = (sw as f32) / (dw as f32);
            for (dx, slot) in out_row.iter_mut().enumerate() {
                let pos = ((dx as f32) + 0.5) * ratio - 0.5;
                let clamped = pos.clamp(0.0, (sw - 1) as f32);
                let x0 = clamped as usize;
                let x1 = (x0 + 1).min(sw - 1);
                let frac = clamped - (x0 as f32);
                let p0 = load_linear_pixel(src, src_row_off + x0 * 4, srgb, lut);
                let p1 = load_linear_pixel(src, src_row_off + x1 * 4, srgb, lut);
                let w0 = 1.0 - frac;
                *slot = [
                    p0[0] * w0 + p1[0] * frac,
                    p0[1] * w0 + p1[1] * frac,
                    p0[2] * w0 + p1[2] * frac,
                    p0[3] * w0 + p1[3] * frac,
                ];
            }
        }
    };

    if crate::parallel::worker_count() > 1 && dw.saturating_mul(sh) >= PARALLEL_PIXELS && sh >= 16 {
        let min_rows = (16_384 / dw.max(1)).clamp(4, 64);
        crate::parallel::for_each_chunk_mut(&mut horiz, dw * min_rows, |start_elem, chunk| {
            let start_row = start_elem / dw;
            for (r, out_row) in chunk.chunks_exact_mut(dw).enumerate() {
                horiz_row(start_row + r, out_row);
            }
        });
    } else {
        for (sy, out_row) in horiz.chunks_exact_mut(dw).enumerate() {
            horiz_row(sy, out_row);
        }
    }

    // Pass 2: vertical resample `dw x sh` -> `dw x dh` RGBA8.
    let mut dst = vec![0u8; dw * dh * 4];
    let vert_band = |start_y: usize, band: &mut [u8]| {
        let band_rows = band.len() / (dw * 4);
        for row_off in 0..band_rows {
            let dy = start_y + row_off;
            let dst_row = &mut band[row_off * dw * 4..(row_off + 1) * dw * 4];
            if dh == sh {
                let src_row = &horiz[dy * dw..(dy + 1) * dw];
                for (dx, &px) in src_row.iter().enumerate() {
                    store_pixel(dst_row, dx * 4, px, srgb, is_normal_map);
                }
            } else if dh < sh {
                let (i0, i1, start, end) = resample_axis_weights_box(sh, dh, dy);
                for dx in 0..dw {
                    let mut acc = [0.0f32; 4];
                    let mut w_sum = 0.0f32;
                    for sy in i0..i1 {
                        let lo = (sy as f32).max(start);
                        let hi = ((sy + 1) as f32).min(end);
                        let w = (hi - lo).max(0.0);
                        if w > 0.0 {
                            let px = horiz[sy * dw + dx];
                            acc[0] += px[0] * w;
                            acc[1] += px[1] * w;
                            acc[2] += px[2] * w;
                            acc[3] += px[3] * w;
                            w_sum += w;
                        }
                    }
                    let inv = if w_sum > 0.0 { 1.0 / w_sum } else { 0.0 };
                    store_pixel(
                        dst_row,
                        dx * 4,
                        [acc[0] * inv, acc[1] * inv, acc[2] * inv, acc[3] * inv],
                        srgb,
                        is_normal_map,
                    );
                }
            } else {
                let ratio = (sh as f32) / (dh as f32);
                let pos = ((dy as f32) + 0.5) * ratio - 0.5;
                let clamped = pos.clamp(0.0, (sh - 1) as f32);
                let y0 = clamped as usize;
                let y1 = (y0 + 1).min(sh - 1);
                let frac = clamped - (y0 as f32);
                let w0 = 1.0 - frac;
                let row0 = &horiz[y0 * dw..(y0 + 1) * dw];
                let row1 = &horiz[y1 * dw..(y1 + 1) * dw];
                for dx in 0..dw {
                    let p0 = row0[dx];
                    let p1 = row1[dx];
                    store_pixel(
                        dst_row,
                        dx * 4,
                        [
                            p0[0] * w0 + p1[0] * frac,
                            p0[1] * w0 + p1[1] * frac,
                            p0[2] * w0 + p1[2] * frac,
                            p0[3] * w0 + p1[3] * frac,
                        ],
                        srgb,
                        is_normal_map,
                    );
                }
            }
        }
    };

    if crate::parallel::worker_count() > 1 && dw.saturating_mul(dh) >= PARALLEL_PIXELS && dh >= 16 {
        let min_rows = (16_384 / dw.max(1)).clamp(4, 64);
        crate::parallel::for_each_row_band_mut(&mut dst, dh, dw * 4, min_rows, vert_band);
    } else {
        vert_band(0, &mut dst);
    }

    dst
}

#[inline]
fn load_linear_pixel(src: &[u8], off: usize, srgb: bool, lut: &[f32; 256]) -> [f32; 4] {
    if srgb {
        [
            lut[usize::from(src[off])],
            lut[usize::from(src[off + 1])],
            lut[usize::from(src[off + 2])],
            f32::from(src[off + 3]) * (1.0 / 255.0),
        ]
    } else {
        [
            f32::from(src[off]) * (1.0 / 255.0),
            f32::from(src[off + 1]) * (1.0 / 255.0),
            f32::from(src[off + 2]) * (1.0 / 255.0),
            f32::from(src[off + 3]) * (1.0 / 255.0),
        ]
    }
}

#[inline]
fn store_pixel(dst: &mut [u8], off: usize, px: [f32; 4], srgb: bool, is_normal_map: bool) {
    if is_normal_map {
        let rgb = renormalize_normal_rgb(px[0], px[1], px[2]);
        dst[off] = rgb[0];
        dst[off + 1] = rgb[1];
        dst[off + 2] = rgb[2];
        dst[off + 3] = (px[3] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
    } else if srgb {
        dst[off] = linear_to_srgb_u8(px[0]);
        dst[off + 1] = linear_to_srgb_u8(px[1]);
        dst[off + 2] = linear_to_srgb_u8(px[2]);
        dst[off + 3] = (px[3] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
    } else {
        dst[off] = (px[0] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        dst[off + 1] = (px[1] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        dst[off + 2] = (px[2] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        dst[off + 3] = (px[3] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
    }
}

/// Generate a complete mipmap pyramid from `(width, height)` down to `1x1`.
pub(crate) fn generate_mip_pyramid(
    width: u32,
    height: u32,
    base_rgba: &[u8],
    srgb: bool,
    is_normal_map: bool,
) -> Vec<(u32, u32, Vec<u8>)> {
    let count = full_mip_count(width, height);
    let mut levels = Vec::with_capacity(count);
    levels.push((width, height, base_rgba.to_vec()));

    let use_srgb = srgb && !is_normal_map;
    let mut cur_w = width;
    let mut cur_h = height;
    while cur_w > 1 || cur_h > 1 {
        let next_w = (cur_w / 2).max(1);
        let next_h = (cur_h / 2).max(1);
        let prev = &levels.last().expect("mip 0 present").2;
        let next = downsample_mip(prev, cur_w, cur_h, next_w, next_h, use_srgb, is_normal_map);
        levels.push((next_w, next_h, next));
        cur_w = next_w;
        cur_h = next_h;
    }
    levels
}

fn downsample_mip(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    srgb: bool,
    is_normal_map: bool,
) -> Vec<u8> {
    let lut = srgb_to_linear_lut();
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let mut dst = vec![0u8; dw * dh * 4];

    let process_band = |start_y: usize, band: &mut [u8]| {
        let band_rows = band.len() / (dw * 4);
        for row_off in 0..band_rows {
            let dy = start_y + row_off;
            let sy0 = dy * 2;
            let sy1 = if dy + 1 == dh { sh } else { (sy0 + 2).min(sh) };
            let dst_row = &mut band[row_off * dw * 4..(row_off + 1) * dw * 4];
            for dx in 0..dw {
                let sx0 = dx * 2;
                let sx1 = if dx + 1 == dw { sw } else { (sx0 + 2).min(sw) };
                let out_idx = dx * 4;
                if is_normal_map {
                    let mut acc = [0.0f32; 4];
                    let mut n = 0u32;
                    for sy in sy0..sy1 {
                        let row = sy * sw;
                        for sx in sx0..sx1 {
                            let idx = (row + sx) * 4;
                            acc[0] += f32::from(src[idx]) * (1.0 / 255.0);
                            acc[1] += f32::from(src[idx + 1]) * (1.0 / 255.0);
                            acc[2] += f32::from(src[idx + 2]) * (1.0 / 255.0);
                            acc[3] += f32::from(src[idx + 3]);
                            n += 1;
                        }
                    }
                    let inv = 1.0 / (n as f32);
                    let rgb = renormalize_normal_rgb(acc[0] * inv, acc[1] * inv, acc[2] * inv);
                    dst_row[out_idx] = rgb[0];
                    dst_row[out_idx + 1] = rgb[1];
                    dst_row[out_idx + 2] = rgb[2];
                    dst_row[out_idx + 3] = (acc[3] * inv + 0.5).clamp(0.0, 255.0) as u8;
                } else if srgb {
                    let mut acc = [0.0f32; 3];
                    let mut alpha_sum = 0u32;
                    let mut n = 0u32;
                    for sy in sy0..sy1 {
                        let row = sy * sw;
                        for sx in sx0..sx1 {
                            let idx = (row + sx) * 4;
                            acc[0] += lut[usize::from(src[idx])];
                            acc[1] += lut[usize::from(src[idx + 1])];
                            acc[2] += lut[usize::from(src[idx + 2])];
                            alpha_sum += u32::from(src[idx + 3]);
                            n += 1;
                        }
                    }
                    let inv = 1.0 / (n as f32);
                    dst_row[out_idx] = linear_to_srgb_u8(acc[0] * inv);
                    dst_row[out_idx + 1] = linear_to_srgb_u8(acc[1] * inv);
                    dst_row[out_idx + 2] = linear_to_srgb_u8(acc[2] * inv);
                    dst_row[out_idx + 3] = ((alpha_sum + n / 2) / n) as u8;
                } else {
                    let mut acc = [0u32; 4];
                    let mut n = 0u32;
                    for sy in sy0..sy1 {
                        let row = sy * sw;
                        for sx in sx0..sx1 {
                            let idx = (row + sx) * 4;
                            acc[0] += u32::from(src[idx]);
                            acc[1] += u32::from(src[idx + 1]);
                            acc[2] += u32::from(src[idx + 2]);
                            acc[3] += u32::from(src[idx + 3]);
                            n += 1;
                        }
                    }
                    let half = n / 2;
                    dst_row[out_idx] = ((acc[0] + half) / n) as u8;
                    dst_row[out_idx + 1] = ((acc[1] + half) / n) as u8;
                    dst_row[out_idx + 2] = ((acc[2] + half) / n) as u8;
                    dst_row[out_idx + 3] = ((acc[3] + half) / n) as u8;
                }
            }
        }
    };

    if crate::parallel::worker_count() > 1 && dw.saturating_mul(dh) >= PARALLEL_PIXELS && dh >= 16 {
        let min_rows = (16_384 / dw.max(1)).clamp(4, 64);
        crate::parallel::for_each_row_band_mut(&mut dst, dh, dw * 4, min_rows, process_band);
    } else {
        process_band(0, &mut dst);
    }

    dst
}
