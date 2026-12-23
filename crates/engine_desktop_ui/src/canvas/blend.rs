//! Pixel/span RGBA8 blending, buffer clearing, and convex UI mask scanline spans.

pub(super) const INV_255: f32 = 1.0 / 255.0;
pub(super) const PARALLEL_UI_PIXELS: usize = 65_536;
pub(super) const PARALLEL_UI_MIN_ROWS: usize = 8;

#[inline(always)]
pub(super) fn pack_opaque_rgba(color: [f32; 4]) -> [u8; 4] {
    [
        (color[0] * 255.).round() as u8,
        (color[1] * 255.).round() as u8,
        (color[2] * 255.).round() as u8,
        255,
    ]
}

#[inline(always)]
pub(super) fn blend_pixel_translucent_precomputed(
    dest: &mut [u8; 4],
    src_255: [f32; 3],
    alpha: f32,
    inv_alpha: f32,
    packed_on_zero: [u8; 4],
) {
    let dst_a = dest[3];
    if dst_a == 0 {
        *dest = packed_on_zero;
    } else if dst_a == 255 {
        dest[0] = (src_255[0] + dest[0] as f32 * inv_alpha).round() as u8;
        dest[1] = (src_255[1] + dest[1] as f32 * inv_alpha).round() as u8;
        dest[2] = (src_255[2] + dest[2] as f32 * inv_alpha).round() as u8;
        dest[3] = 255;
    } else {
        let old = dst_a as f32 * INV_255;
        let old_inv = old * inv_alpha;
        let combined = alpha + old_inv;
        if combined > 0. {
            let inv_combined = 1. / combined;
            dest[0] = ((src_255[0] + dest[0] as f32 * old_inv) * inv_combined).round() as u8;
            dest[1] = ((src_255[1] + dest[1] as f32 * old_inv) * inv_combined).round() as u8;
            dest[2] = ((src_255[2] + dest[2] as f32 * old_inv) * inv_combined).round() as u8;
            dest[3] = (combined * 255.).round() as u8;
        }
    }
}

#[inline(always)]
pub(crate) fn blend_pixel_unchecked(dest: &mut [u8], color: [f32; 4], alpha: f32) {
    if alpha <= 0. {
        return;
    }
    if alpha >= 1. {
        let packed = pack_opaque_rgba(color);
        dest[0] = packed[0];
        dest[1] = packed[1];
        dest[2] = packed[2];
        dest[3] = 255;
        return;
    }
    let dst_a = dest[3];
    if dst_a == 0 {
        dest[0] = (color[0] * 255.).round() as u8;
        dest[1] = (color[1] * 255.).round() as u8;
        dest[2] = (color[2] * 255.).round() as u8;
        dest[3] = (alpha * 255.).round() as u8;
        return;
    }
    let inv_alpha = 1. - alpha;
    let src_255 = [
        color[0] * alpha * 255.,
        color[1] * alpha * 255.,
        color[2] * alpha * 255.,
    ];
    if dst_a == 255 {
        dest[0] = (src_255[0] + dest[0] as f32 * inv_alpha).round() as u8;
        dest[1] = (src_255[1] + dest[1] as f32 * inv_alpha).round() as u8;
        dest[2] = (src_255[2] + dest[2] as f32 * inv_alpha).round() as u8;
        dest[3] = 255;
        return;
    }
    let old = dst_a as f32 * INV_255;
    let old_inv = old * inv_alpha;
    let combined = alpha + old_inv;
    if combined <= 0. {
        return;
    }
    let inv_combined = 1. / combined;
    dest[0] = ((src_255[0] + dest[0] as f32 * old_inv) * inv_combined).round() as u8;
    dest[1] = ((src_255[1] + dest[1] as f32 * old_inv) * inv_combined).round() as u8;
    dest[2] = ((src_255[2] + dest[2] as f32 * old_inv) * inv_combined).round() as u8;
    dest[3] = (combined * 255.).round() as u8;
}

/// Blends a contiguous RGBA8 horizontal span with a constant source `color` and effective `alpha`.
///
/// Uses a vectorized `fill` fast path for opaque spans (`alpha >= 1.0`), hoists `src_255` and
/// `inv_alpha` for translucent spans, and specializes homogeneous 8-pixel blocks (`dst_a == 0`
/// or `dst_a == 255`) into branchless loops for SIMD auto-vectorization with zero `unsafe`.
#[inline(always)]
pub(crate) fn blend_span_constant_alpha(
    chunks: &mut [[u8; 4]],
    color: [f32; 4],
    alpha: f32,
    packed_on_zero: [u8; 4],
) {
    if chunks.is_empty() || alpha <= 0. {
        return;
    }
    if alpha >= 1. {
        chunks.fill(pack_opaque_rgba(color));
        return;
    }
    let inv_alpha = 1. - alpha;
    let src_255 = [
        color[0] * alpha * 255.,
        color[1] * alpha * 255.,
        color[2] * alpha * 255.,
    ];
    let (blocks, tail) = chunks.as_chunks_mut::<8>();
    for block in blocks {
        let mut alpha_and = 255u8;
        let mut alpha_or = 0u8;
        for px in block.iter() {
            alpha_and &= px[3];
            alpha_or |= px[3];
        }
        if alpha_or == 0 {
            block.fill(packed_on_zero);
        } else if alpha_and == 255 {
            for dest in block.iter_mut() {
                dest[0] = (src_255[0] + dest[0] as f32 * inv_alpha).round() as u8;
                dest[1] = (src_255[1] + dest[1] as f32 * inv_alpha).round() as u8;
                dest[2] = (src_255[2] + dest[2] as f32 * inv_alpha).round() as u8;
                dest[3] = 255;
            }
        } else {
            for dest in block.iter_mut() {
                blend_pixel_translucent_precomputed(
                    dest,
                    src_255,
                    alpha,
                    inv_alpha,
                    packed_on_zero,
                );
            }
        }
    }
    for dest in tail {
        blend_pixel_translucent_precomputed(dest, src_255, alpha, inv_alpha, packed_on_zero);
    }
}

pub(crate) fn clear_rgba_buffer(pixels: &mut [u8]) {
    if pixels.len() >= PARALLEL_UI_PIXELS * 4 {
        engine_features::parallel::for_each_chunk_mut(pixels, 65_536, |_, chunk| {
            chunk.fill(0);
        });
    } else {
        pixels.fill(0);
    }
}

/// Zero-clear only the raster-pixel sub-rectangle `[x, y, w, h]` inside a `width`-wide RGBA8 buffer.
pub(crate) fn clear_rgba_rect(pixels: &mut [u8], width: u32, rect: [u32; 4]) {
    let [rx, ry, rw, rh] = rect;
    if width == 0 || rw == 0 || rh == 0 {
        return;
    }
    let row_stride = width as usize * 4;
    let total_rows = pixels.len() / row_stride;
    let y0 = (ry as usize).min(total_rows);
    let y1 = (ry.saturating_add(rh) as usize).min(total_rows);
    let x0 = (rx as usize).min(width as usize);
    let x1 = (rx.saturating_add(rw) as usize).min(width as usize);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    if x0 == 0 && x1 == width as usize {
        clear_rgba_buffer(&mut pixels[y0 * row_stride..y1 * row_stride]);
        return;
    }
    let byte_x0 = x0 * 4;
    let byte_x1 = x1 * 4;
    for y in y0..y1 {
        let row = &mut pixels[y * row_stride..(y + 1) * row_stride];
        row[byte_x0..byte_x1].fill(0);
    }
}

#[inline(always)]
pub(super) fn blend_row_pixel_unmasked(row: &mut [u8], px: u32, color: [f32; 4], coverage: f32) {
    let alpha = color[3] * coverage;
    if alpha <= 0. {
        return;
    }
    let offset = (px as usize) * 4;
    blend_pixel_unchecked(&mut row[offset..offset + 4], color, alpha);
}

#[inline]
fn single_mask_row_span(
    mask: &engine_features::UiResolvedMask,
    y_pt: f32,
    lo: u32,
    hi: u32,
    scale: f32,
) -> Option<(u32, u32)> {
    let [mx, my, mw, mh] = mask.rect;
    if !y_pt.is_finite()
        || mask.rect.iter().any(|v| !v.is_finite())
        || mw <= 0.
        || mh <= 0.
        || y_pt < my
        || y_pt >= my + mh
    {
        return None;
    }
    let (x_lo_pt, x_hi_pt) = match &mask.shape {
        engine_features::UiMask::RoundedRect { radius } => {
            if !radius.is_finite() || *radius < 0. {
                return None;
            }
            let r = radius.min(mw * 0.5).min(mh * 0.5);
            let inner_top = my + r;
            let inner_bot = my + mh - r;
            if y_pt >= inner_top && y_pt <= inner_bot {
                // Straight middle rows: no corner distance math required.
                (mx, mx + mw)
            } else {
                let dy = y_pt - y_pt.clamp(inner_top, inner_bot);
                let rem = r * r - dy * dy;
                if rem < -1e-4 * (r * r).max(1.0) {
                    return None;
                }
                let dx_max = rem.max(0.0).sqrt();
                let pad = (r * 1e-5).max(1e-4);
                (
                    (mx + r - dx_max - pad).max(mx),
                    (mx + mw - r + dx_max + pad).min(mx + mw),
                )
            }
        }
        engine_features::UiMask::Ellipse => {
            let half_w = mw * 0.5;
            let half_h = mh * 0.5;
            let dy = (y_pt - my) / half_h - 1.0;
            let rem = 1.0 - dy * dy;
            if rem < -1e-4 {
                return None;
            }
            let dx_max = rem.max(0.0).sqrt() + 1e-4;
            (
                (mx + (1.0 - dx_max) * half_w).max(mx),
                (mx + (1.0 + dx_max) * half_w).min(mx + mw),
            )
        }
        engine_features::UiMask::Polygon { points } => {
            if !(3..=32).contains(&points.len()) {
                return None;
            }
            let py_norm = (y_pt - my) / mh;
            let cross_2d = |a: [f32; 2], b: [f32; 2], c: [f32; 2]| {
                (b[0] - a[0]) * (c[1] - b[1]) - (b[1] - a[1]) * (c[0] - b[0])
            };
            let sign = cross_2d(points[0], points[1], points[2]).signum();
            let mut p_lo = 0.0f32;
            let mut p_hi = 1.0f32;
            for (i, &a) in points.iter().enumerate() {
                let b = points[(i + 1) % points.len()];
                let dx_e = b[0] - a[0];
                let dy_e = b[1] - a[1];
                let coeff = -dy_e * sign;
                let c_term = (dx_e * (py_norm - b[1]) + dy_e * b[0]) * sign;
                if coeff.abs() <= 1e-4 {
                    if coeff == 0.0 && c_term < -1e-5 {
                        return None;
                    }
                } else {
                    let bound = -c_term / coeff;
                    if coeff > 0.0 {
                        p_lo = p_lo.max(bound - 1e-4);
                    } else {
                        p_hi = p_hi.min(bound + 1e-4);
                    }
                }
            }
            if !p_lo.is_finite() || !p_hi.is_finite() {
                p_lo = 0.0;
                p_hi = 1.0;
            } else if p_lo > p_hi + 1e-4 {
                return None;
            }
            (
                mx + p_lo.clamp(0.0, 1.0) * mw,
                mx + p_hi.clamp(0.0, 1.0) * mw,
            )
        }
    };
    let mut l = ((x_lo_pt * scale - 0.5).floor() as i64 - 1).clamp(lo as i64, hi as i64) as u32;
    let mut r = ((x_hi_pt * scale - 0.5).ceil() as i64 + 1).clamp(lo as i64, hi as i64) as u32;
    if l > r {
        l = r;
    }
    let contains_px = |px: u32| mask.contains([(px as f32 + 0.5) / scale, y_pt]);
    while l > lo && contains_px(l - 1) {
        l -= 1;
    }
    while r < hi && contains_px(r) {
        r += 1;
    }
    while l < r && !contains_px(l) {
        l += 1;
    }
    while r > l && !contains_px(r - 1) {
        r -= 1;
    }
    (l < r).then_some((l, r))
}

/// Resolves the exact contiguous horizontal pixel interval `[x0, x1)` within `[lo, hi)` on
/// scanline `py` whose pixel centers satisfy `ui_masks_contain(masks, ...)`.
///
/// Every `UiMask` shape (`RoundedRect`, `Ellipse`, convex `Polygon`) is convex and pixel-center
/// X is monotonic in `px`, so any intersection of masks on a single scanline is a single
/// contiguous interval. Boundary pixels are verified against `UiResolvedMask::contains` for
/// 0-LSB bit-exact parity.
#[inline]
pub(crate) fn masked_row_span(
    masks: &[engine_features::UiResolvedMask],
    py: u32,
    mut lo: u32,
    mut hi: u32,
    scale: f32,
) -> Option<(u32, u32)> {
    if lo >= hi {
        return None;
    }
    if masks.is_empty() {
        return Some((lo, hi));
    }
    let y_pt = (py as f32 + 0.5) / scale;
    for mask in masks {
        let (ml, mr) = single_mask_row_span(mask, y_pt, lo, hi, scale)?;
        lo = ml;
        hi = mr;
        if lo >= hi {
            return None;
        }
    }
    Some((lo, hi))
}
