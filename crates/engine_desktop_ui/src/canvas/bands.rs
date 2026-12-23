//! Row-band clear, solid rectangle fill, and textured quad blit rasterizers.
use super::blend::{
    INV_255, blend_pixel_unchecked, blend_row_pixel_unmasked, blend_span_constant_alpha,
    masked_row_span, pack_opaque_rgba,
};
use super::{BandSlice, MaskContext, NativeUiImage, QuadBlitSpec};

pub(crate) fn clear_region_band(
    target: BandSlice<'_>,
    rect: [f32; 4],
    clip: [f32; 4],
    mask: MaskContext<'_>,
) {
    let BandSlice {
        band,
        row_stride,
        start_y,
        left,
        right,
    } = target;
    let MaskContext { masks, scale } = mask;
    if row_stride == 0
        || band.is_empty()
        || left >= right
        || !(rect[2] > 0. && rect[3] > 0. && clip[2] > 0. && clip[3] > 0.)
    {
        return;
    }
    let rows = band.len() / row_stride;
    if rows == 0 {
        return;
    }
    let min_x = rect[0].max(clip[0]);
    let max_x = (rect[0] + rect[2]).min(clip[0] + clip[2]);
    let min_y = rect[1].max(clip[1]);
    let max_y = (rect[1] + rect[3]).min(clip[1] + clip[3]);
    if min_x > max_x || min_y > max_y {
        return;
    }
    let first_center_y = start_y as f32 + 0.5;
    let last_center_y = (start_y as usize + rows - 1) as f32 + 0.5;
    if max_y < first_center_y || min_y > last_center_y {
        return;
    }
    if masks.is_empty() {
        // Pixel center `x + 0.5` satisfies `min_x <= x + 0.5 <= max_x`.
        let span_left = ((min_x - 0.5).ceil().max(left as f32) as u32).min(right);
        let span_right = (((max_x - 0.5).floor() + 1.).max(0.) as u32).clamp(span_left, right);
        if span_left >= span_right {
            return;
        }
        let byte_start = (span_left as usize) * 4;
        let byte_end = (span_right as usize) * 4;
        for local_y in 0..rows {
            let py_center = (start_y + local_y as u32) as f32 + 0.5;
            if py_center >= min_y && py_center <= max_y {
                let row = &mut band[local_y * row_stride..(local_y + 1) * row_stride];
                row[byte_start..byte_end].fill(0);
            }
        }
        return;
    }
    // Masked clear preserves `contains(rect, point) && contains(clip, point)` strict upper-bound semantics.
    let mut span_left = ((min_x - 0.5).ceil().max(left as f32) as u32).min(right);
    let mut span_right = ((max_x - 0.5).ceil().max(0.) as u32).clamp(span_left, right);
    while span_left > left && {
        let cx = (span_left - 1) as f32 + 0.5;
        cx >= min_x && cx < max_x
    } {
        span_left -= 1;
    }
    while span_right < right && {
        let cx = span_right as f32 + 0.5;
        cx >= min_x && cx < max_x
    } {
        span_right += 1;
    }
    while span_left < span_right && {
        let cx = span_left as f32 + 0.5;
        !(cx >= min_x && cx < max_x)
    } {
        span_left += 1;
    }
    while span_right > span_left && {
        let cx = (span_right - 1) as f32 + 0.5;
        !(cx >= min_x && cx < max_x)
    } {
        span_right -= 1;
    }
    if span_left >= span_right {
        return;
    }
    for local_y in 0..rows {
        let y = start_y + local_y as u32;
        let py_center = y as f32 + 0.5;
        if py_center < min_y || py_center >= max_y {
            continue;
        }
        let Some((ml, mr)) = masked_row_span(masks, y, span_left, span_right, scale) else {
            continue;
        };
        let row = &mut band[local_y * row_stride..(local_y + 1) * row_stride];
        row[(ml as usize) * 4..(mr as usize) * 4].fill(0);
    }
}

pub(crate) fn fill_rect_band(
    target: BandSlice<'_>,
    bounds: [f32; 4],
    color: [f32; 4],
    mask: MaskContext<'_>,
) {
    let BandSlice {
        band,
        row_stride,
        start_y,
        left: x,
        right: end_x,
    } = target;
    let [x0, x1, y0, y1] = bounds;
    let MaskContext { masks, scale } = mask;
    if row_stride == 0 || band.is_empty() || x >= end_x || !(x1 > x0 && y1 > y0 && color[3] > 0.) {
        return;
    }
    let rows = band.len() / row_stride;
    if rows == 0 || y1 <= start_y as f32 || y0 >= (start_y as usize + rows) as f32 {
        return;
    }
    let inner_x = (x0.ceil().max(x as f32) as u32).min(end_x);
    let inner_end_x = (x1.floor().max(0.) as u32).clamp(inner_x, end_x);
    let unmasked = masks.is_empty();
    let opaque = color[3] >= 1.;
    let packed = pack_opaque_rgba(color);
    let packed_full_alpha = [
        packed[0],
        packed[1],
        packed[2],
        (color[3] * 255.).round() as u8,
    ];
    for local_y in 0..rows {
        let py = start_y + local_y as u32;
        let vertical = ((py as f32 + 1.).min(y1) - (py as f32).max(y0)).clamp(0., 1.);
        if vertical <= 0. {
            continue;
        }
        let (row_x, row_end_x) = if unmasked {
            (x, end_x)
        } else {
            let Some(span) = masked_row_span(masks, py, x, end_x, scale) else {
                continue;
            };
            span
        };
        let row_inner_x = inner_x.clamp(row_x, row_end_x);
        let row_inner_end_x = inner_end_x.clamp(row_inner_x, row_end_x);
        let row = &mut band[local_y * row_stride..(local_y + 1) * row_stride];
        for px in row_x..row_inner_x {
            let horizontal = ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
            blend_row_pixel_unmasked(row, px, color, horizontal * vertical);
        }
        if row_inner_x < row_inner_end_x {
            let span = row[(row_inner_x as usize) * 4..(row_inner_end_x as usize) * 4]
                .as_chunks_mut::<4>()
                .0;
            if vertical == 1. {
                if opaque {
                    span.fill(packed);
                } else {
                    blend_span_constant_alpha(span, color, color[3], packed_full_alpha);
                }
            } else {
                let alpha = color[3] * vertical;
                if alpha > 0. {
                    let packed_on_zero = [
                        packed[0],
                        packed[1],
                        packed[2],
                        (alpha * 255.).round() as u8,
                    ];
                    blend_span_constant_alpha(span, color, alpha, packed_on_zero);
                }
            }
        }
        for px in row_inner_end_x..row_end_x {
            let horizontal = ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
            blend_row_pixel_unmasked(row, px, color, horizontal * vertical);
        }
    }
}

pub(crate) fn blit_quad_band(
    target: BandSlice<'_>,
    bounds: [f32; 4],
    quad: QuadBlitSpec<'_>,
    mask: MaskContext<'_>,
) {
    let BandSlice {
        band,
        row_stride,
        start_y,
        left: x,
        right: ex,
    } = target;
    let [x0, x1, y0, y1] = bounds;
    let QuadBlitSpec {
        image,
        source,
        rect,
        tint,
        linear,
        solid,
    } = quad;
    let MaskContext { masks, scale } = mask;
    if row_stride == 0
        || band.is_empty()
        || x >= ex
        || !(x1 > x0 && y1 > y0 && rect[2] > 0. && rect[3] > 0. && tint[3] > 0.)
        || image.width == 0
        || image.height == 0
    {
        return;
    }
    let rows = band.len() / row_stride;
    if rows == 0 || y1 <= start_y as f32 || y0 >= (start_y as usize + rows) as f32 {
        return;
    }
    let (w, h) = (rect[2], rect[3]);
    let inv_w = 1. / w;
    let inv_h = 1. / h;
    let max_sx = image.width - 1;
    let max_sy = image.height - 1;
    let unmasked = masks.is_empty();
    let unit_tint = tint == [1., 1., 1., 1.];
    let tint_inv255 = [
        tint[0] * INV_255,
        tint[1] * INV_255,
        tint[2] * INV_255,
        tint[3] * INV_255,
    ];
    let inner_x = (x0.ceil().max(x as f32) as u32).min(ex);
    let inner_end_x = (x1.floor().max(0.) as u32).clamp(inner_x, ex);
    let sample_nearest_sx = |px: u32| -> u32 {
        let u = ((px as f32 + 0.5 - rect[0]) * inv_w).clamp(0., 0.999999);
        ((source[0] + u * source[2]).floor() as u32).min(max_sx)
    };
    let blend_nearest_px = |row: &mut [u8], px: u32, src_row: usize, coverage: f32| {
        let sx = sample_nearest_sx(px);
        let src_offset = (src_row + sx as usize) * 4;
        let src_alpha = image.rgba[src_offset + 3];
        if src_alpha == 0 {
            return;
        }
        let alpha_f = src_alpha as f32 * tint_inv255[3];
        let color = if solid {
            [tint[0], tint[1], tint[2], alpha_f]
        } else {
            [
                image.rgba[src_offset] as f32 * tint_inv255[0],
                image.rgba[src_offset + 1] as f32 * tint_inv255[1],
                image.rgba[src_offset + 2] as f32 * tint_inv255[2],
                alpha_f,
            ]
        };
        blend_row_pixel_unmasked(row, px, color, coverage);
    };
    for local_y in 0..rows {
        let py = start_y + local_y as u32;
        let vertical = ((py as f32 + 1.).min(y1) - (py as f32).max(y0)).clamp(0., 1.);
        if vertical <= 0. {
            continue;
        }
        let (row_x, row_ex) = if unmasked {
            (x, ex)
        } else {
            let Some(span) = masked_row_span(masks, py, x, ex, scale) else {
                continue;
            };
            span
        };
        let row_inner_x = inner_x.clamp(row_x, row_ex);
        let row_inner_end_x = inner_end_x.clamp(row_inner_x, row_ex);
        let row = &mut band[local_y * row_stride..(local_y + 1) * row_stride];
        let v = ((py as f32 + 0.5 - rect[1]) * inv_h).clamp(0., 0.999999);
        if !linear {
            let sy = ((source[1] + v * source[3]).floor() as u32).min(max_sy);
            let src_row = (sy * image.width) as usize;
            // Constant-texel horizontal span fast path (1-texel nine-slice stretches & solid strips).
            if row_inner_x < row_inner_end_x && source[2] >= 0. {
                let sx_first = sample_nearest_sx(row_inner_x);
                let sx_last = sample_nearest_sx(row_inner_end_x - 1);
                if sx_first == sx_last {
                    for px in row_x..row_inner_x {
                        let horizontal =
                            ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
                        blend_nearest_px(row, px, src_row, horizontal * vertical);
                    }
                    let src_offset = (src_row + sx_first as usize) * 4;
                    let src_alpha = image.rgba[src_offset + 3];
                    if src_alpha != 0 {
                        let span = row[(row_inner_x as usize) * 4..(row_inner_end_x as usize) * 4]
                            .as_chunks_mut::<4>()
                            .0;
                        if !solid && unit_tint && vertical == 1. && src_alpha == 255 {
                            span.fill([
                                image.rgba[src_offset],
                                image.rgba[src_offset + 1],
                                image.rgba[src_offset + 2],
                                255,
                            ]);
                        } else {
                            let alpha_f = src_alpha as f32 * tint_inv255[3];
                            let color = if solid {
                                [tint[0], tint[1], tint[2], alpha_f]
                            } else {
                                [
                                    image.rgba[src_offset] as f32 * tint_inv255[0],
                                    image.rgba[src_offset + 1] as f32 * tint_inv255[1],
                                    image.rgba[src_offset + 2] as f32 * tint_inv255[2],
                                    alpha_f,
                                ]
                            };
                            let eff_alpha = if vertical == 1. {
                                alpha_f
                            } else {
                                alpha_f * vertical
                            };
                            if eff_alpha > 0. {
                                let packed_on_zero = [
                                    (color[0] * 255.).round() as u8,
                                    (color[1] * 255.).round() as u8,
                                    (color[2] * 255.).round() as u8,
                                    (eff_alpha.min(1.) * 255.).round() as u8,
                                ];
                                blend_span_constant_alpha(span, color, eff_alpha, packed_on_zero);
                            }
                        }
                    }
                    for px in row_inner_end_x..row_ex {
                        let horizontal =
                            ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
                        blend_nearest_px(row, px, src_row, horizontal * vertical);
                    }
                    continue;
                }
            }
            if !solid && unit_tint && vertical == 1. && row_inner_x < row_inner_end_x {
                for px in row_x..row_inner_x {
                    let horizontal = ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
                    blend_nearest_px(row, px, src_row, horizontal);
                }
                for px in row_inner_x..row_inner_end_x {
                    let sx = sample_nearest_sx(px);
                    let src_offset = (src_row + sx as usize) * 4;
                    let src_alpha = image.rgba[src_offset + 3];
                    if src_alpha == 0 {
                        continue;
                    }
                    let dst_offset = (px as usize) * 4;
                    if src_alpha == 255 {
                        row[dst_offset..dst_offset + 4]
                            .copy_from_slice(&image.rgba[src_offset..src_offset + 4]);
                    } else {
                        let alpha_f = src_alpha as f32 * INV_255;
                        let color = [
                            image.rgba[src_offset] as f32 * INV_255,
                            image.rgba[src_offset + 1] as f32 * INV_255,
                            image.rgba[src_offset + 2] as f32 * INV_255,
                            alpha_f,
                        ];
                        blend_pixel_unchecked(&mut row[dst_offset..dst_offset + 4], color, alpha_f);
                    }
                }
                for px in row_inner_end_x..row_ex {
                    let horizontal = ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
                    blend_nearest_px(row, px, src_row, horizontal);
                }
                continue;
            }
            for px in row_x..row_inner_x {
                let horizontal = ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
                blend_nearest_px(row, px, src_row, horizontal * vertical);
            }
            for px in row_inner_x..row_inner_end_x {
                blend_nearest_px(row, px, src_row, vertical);
            }
            for px in row_inner_end_x..row_ex {
                let horizontal = ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
                blend_nearest_px(row, px, src_row, horizontal * vertical);
            }
        } else {
            let blend_bilinear_px = |row: &mut [u8], px: u32, coverage: f32| {
                let u = ((px as f32 + 0.5 - rect[0]) * inv_w).clamp(0., 0.999999);
                let texel = bilinear(image, source, [u, v]);
                if texel[3] <= 0. {
                    return;
                }
                let color = if solid {
                    [tint[0], tint[1], tint[2], texel[3] * tint[3]]
                } else {
                    [
                        texel[0] * tint[0],
                        texel[1] * tint[1],
                        texel[2] * tint[2],
                        texel[3] * tint[3],
                    ]
                };
                blend_row_pixel_unmasked(row, px, color, coverage);
            };
            for px in row_x..row_inner_x {
                let horizontal = ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
                blend_bilinear_px(row, px, horizontal * vertical);
            }
            for px in row_inner_x..row_inner_end_x {
                blend_bilinear_px(row, px, vertical);
            }
            for px in row_inner_end_x..row_ex {
                let horizontal = ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
                blend_bilinear_px(row, px, horizontal * vertical);
            }
        }
    }
}

/// Bilinear sample of a quad's source rectangle at `uv` (0..1 across the quad), clamped to the
/// rectangle so a nine-slice neighbour never bleeds in, interpolated premultiplied.
fn bilinear(image: &NativeUiImage, source: [f32; 4], uv: [f32; 2]) -> [f32; 4] {
    let at = |texel: [u32; 2]| -> [f32; 4] {
        let x = texel[0].min(image.width - 1);
        let y = texel[1].min(image.height - 1);
        let offset = ((y * image.width + x) * 4) as usize;
        std::array::from_fn(|i| image.rgba[offset + i] as f32 / 255.)
    };
    let position: [f32; 2] = std::array::from_fn(|i| source[i] + uv[i] * source[2 + i] - 0.5);
    let low: [f32; 2] = std::array::from_fn(|i| source[i].max(0.));
    let high: [f32; 2] = std::array::from_fn(|i| (source[i] + source[2 + i] - 1.).max(low[i]));
    let first: [f32; 2] = std::array::from_fn(|i| position[i].floor().clamp(low[i], high[i]));
    let second: [f32; 2] = std::array::from_fn(|i| (first[i] + 1.).min(high[i]));
    let weight: [f32; 2] = std::array::from_fn(|i| (position[i] - first[i]).clamp(0., 1.));
    let mut sum = [0f32; 4];
    for (dx, wx) in [(first[0], 1. - weight[0]), (second[0], weight[0])] {
        for (dy, wy) in [(first[1], 1. - weight[1]), (second[1], weight[1])] {
            let texel = at([dx as u32, dy as u32]);
            let w = wx * wy;
            for channel in 0..3 {
                sum[channel] += texel[channel] * texel[3] * w;
            }
            sum[3] += texel[3] * w;
        }
    }
    if sum[3] <= 0. {
        return [0.; 4];
    }
    [sum[0] / sum[3], sum[1] / sum[3], sum[2] / sum[3], sum[3]]
}
