//! Software RGBA8 canvas rasterization, scanline bands, and glyph outline rendering.
use super::*;

pub(super) struct Canvas<'a> {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) pixels: &'a mut [u8],
    pub(super) masks: &'a [engine_features::UiResolvedMask],
    pub(super) raster: Raster<'a>,
}

type OutlineScratch = (Vec<f32>, Vec<(f32, i32)>, Vec<([f32; 2], [f32; 2])>);

thread_local! {
    static OUTLINE_SCRATCH: std::cell::RefCell<OutlineScratch> =
        const { std::cell::RefCell::new((Vec::new(), Vec::new(), Vec::new())) };
}

#[derive(Default)]
pub(super) struct EmbeddedFaces {
    regular: Option<Face<'static>>,
    italic: Option<Face<'static>>,
}
impl EmbeddedFaces {
    pub(super) fn get(&mut self, italic: bool, bold: bool) -> Result<&mut Face<'static>, String> {
        let slot = if italic {
            &mut self.italic
        } else {
            &mut self.regular
        };
        if slot.is_none() {
            *slot = Some(Face::parse(ui_font_bytes(italic), 0).map_err(|e| e.to_string())?);
        }
        let face = slot.as_mut().expect("embedded face");
        face.set_variation(Tag::from_bytes(b"wght"), if bold { 700. } else { 400. });
        Ok(face)
    }
}

const INV_255: f32 = 1.0 / 255.0;

#[inline(always)]
fn pack_opaque_rgba(color: [f32; 4]) -> [u8; 4] {
    [
        (color[0] * 255.).round() as u8,
        (color[1] * 255.).round() as u8,
        (color[2] * 255.).round() as u8,
        255,
    ]
}

#[inline(always)]
fn blend_pixel_translucent_precomputed(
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
pub(super) fn blend_pixel_unchecked(dest: &mut [u8], color: [f32; 4], alpha: f32) {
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
pub(super) fn blend_span_constant_alpha(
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
const PARALLEL_UI_PIXELS: usize = 65_536;
const PARALLEL_UI_MIN_ROWS: usize = 8;

pub(super) fn clear_rgba_buffer(pixels: &mut [u8]) {
    if pixels.len() >= PARALLEL_UI_PIXELS * 4 {
        engine_features::parallel::for_each_chunk_mut(pixels, 65_536, |_, chunk| {
            chunk.fill(0);
        });
    } else {
        pixels.fill(0);
    }
}

#[inline(always)]
fn blend_row_pixel_unmasked(row: &mut [u8], px: u32, color: [f32; 4], coverage: f32) {
    let alpha = color[3] * coverage;
    if alpha <= 0. {
        return;
    }
    let offset = (px as usize) * 4;
    blend_pixel_unchecked(&mut row[offset..offset + 4], color, alpha);
}

#[inline(always)]
fn blend_row_pixel(
    row: &mut [u8],
    px: u32,
    py: u32,
    color: [f32; 4],
    coverage: f32,
    masks: &[engine_features::UiResolvedMask],
    scale: f32,
) {
    if !masks.is_empty()
        && !engine_features::ui_masks_contain(
            masks,
            [(px as f32 + 0.5) / scale, (py as f32 + 0.5) / scale],
        )
    {
        return;
    }
    blend_row_pixel_unmasked(row, px, color, coverage);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn clear_region_band(
    band: &mut [u8],
    row_stride: usize,
    start_y: u32,
    left: u32,
    right: u32,
    rect: [f32; 4],
    clip: [f32; 4],
    masks: &[engine_features::UiResolvedMask],
    scale: f32,
) {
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
    if masks.is_empty() {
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
    let inv_scale = 1. / scale;
    for local_y in 0..rows {
        let y = start_y + local_y as u32;
        let row = &mut band[local_y * row_stride..(local_y + 1) * row_stride];
        for x in left..right {
            let point = [x as f32 + 0.5, y as f32 + 0.5];
            if contains(rect, point)
                && contains(clip, point)
                && engine_features::ui_masks_contain(
                    masks,
                    [point[0] * inv_scale, point[1] * inv_scale],
                )
            {
                let start = (x as usize) * 4;
                row[start..start + 4].fill(0);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn fill_rect_band(
    band: &mut [u8],
    row_stride: usize,
    start_y: u32,
    x: u32,
    end_x: u32,
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
    color: [f32; 4],
    masks: &[engine_features::UiResolvedMask],
    scale: f32,
) {
    if row_stride == 0 || band.is_empty() || x >= end_x || !(x1 > x0 && y1 > y0 && color[3] > 0.) {
        return;
    }
    let rows = band.len() / row_stride;
    if rows == 0 || y1 <= start_y as f32 || y0 >= (start_y as usize + rows) as f32 {
        return;
    }
    if !masks.is_empty() {
        for local_y in 0..rows {
            let py = start_y + local_y as u32;
            let vertical = ((py as f32 + 1.).min(y1) - (py as f32).max(y0)).clamp(0., 1.);
            if vertical <= 0. {
                continue;
            }
            let row = &mut band[local_y * row_stride..(local_y + 1) * row_stride];
            for px in x..end_x {
                let horizontal = ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
                blend_row_pixel(row, px, py, color, horizontal * vertical, masks, scale);
            }
        }
        return;
    }
    let inner_x = (x0.ceil().max(x as f32) as u32).min(end_x);
    let inner_end_x = (x1.floor().max(0.) as u32).clamp(inner_x, end_x);
    let opaque = color[3] >= 1.;
    let packed = pack_opaque_rgba(color);
    let packed_full_alpha = [
        packed[0],
        packed[1],
        packed[2],
        (color[3] * 255.).round() as u8,
    ];
    let byte_start = (inner_x as usize) * 4;
    let byte_end = (inner_end_x as usize) * 4;
    for local_y in 0..rows {
        let py = start_y + local_y as u32;
        let vertical = ((py as f32 + 1.).min(y1) - (py as f32).max(y0)).clamp(0., 1.);
        if vertical <= 0. {
            continue;
        }
        let row = &mut band[local_y * row_stride..(local_y + 1) * row_stride];
        for px in x..inner_x {
            let horizontal = ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
            blend_row_pixel_unmasked(row, px, color, horizontal * vertical);
        }
        if inner_x < inner_end_x {
            let span = row[byte_start..byte_end].as_chunks_mut::<4>().0;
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
        for px in inner_end_x..end_x {
            let horizontal = ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
            blend_row_pixel_unmasked(row, px, color, horizontal * vertical);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn blit_quad_band(
    band: &mut [u8],
    row_stride: usize,
    start_y: u32,
    x: u32,
    ex: u32,
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
    rect: [f32; 4],
    image: &NativeUiImage,
    source: [f32; 4],
    tint: [f32; 4],
    linear: bool,
    solid: bool,
    masks: &[engine_features::UiResolvedMask],
    scale: f32,
) {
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
    for local_y in 0..rows {
        let py = start_y + local_y as u32;
        let vertical = ((py as f32 + 1.).min(y1) - (py as f32).max(y0)).clamp(0., 1.);
        if vertical <= 0. {
            continue;
        }
        let row = &mut band[local_y * row_stride..(local_y + 1) * row_stride];
        let v = ((py as f32 + 0.5 - rect[1]) * inv_h).clamp(0., 0.999999);
        if !linear {
            let sy = ((source[1] + v * source[3]).floor() as u32).min(max_sy);
            let src_row = (sy * image.width) as usize;
            if unmasked && !solid && unit_tint && vertical == 1. && inner_x < inner_end_x {
                for px in x..inner_x {
                    let u = ((px as f32 + 0.5 - rect[0]) * inv_w).clamp(0., 0.999999);
                    let sx = ((source[0] + u * source[2]).floor() as u32).min(max_sx);
                    let src_offset = (src_row + sx as usize) * 4;
                    let src_alpha = image.rgba[src_offset + 3];
                    if src_alpha == 0 {
                        continue;
                    }
                    let color = [
                        image.rgba[src_offset] as f32 * INV_255,
                        image.rgba[src_offset + 1] as f32 * INV_255,
                        image.rgba[src_offset + 2] as f32 * INV_255,
                        src_alpha as f32 * INV_255,
                    ];
                    let horizontal = ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
                    blend_row_pixel_unmasked(row, px, color, horizontal);
                }
                for px in inner_x..inner_end_x {
                    let u = ((px as f32 + 0.5 - rect[0]) * inv_w).clamp(0., 0.999999);
                    let sx = ((source[0] + u * source[2]).floor() as u32).min(max_sx);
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
                for px in inner_end_x..ex {
                    let u = ((px as f32 + 0.5 - rect[0]) * inv_w).clamp(0., 0.999999);
                    let sx = ((source[0] + u * source[2]).floor() as u32).min(max_sx);
                    let src_offset = (src_row + sx as usize) * 4;
                    let src_alpha = image.rgba[src_offset + 3];
                    if src_alpha == 0 {
                        continue;
                    }
                    let color = [
                        image.rgba[src_offset] as f32 * INV_255,
                        image.rgba[src_offset + 1] as f32 * INV_255,
                        image.rgba[src_offset + 2] as f32 * INV_255,
                        src_alpha as f32 * INV_255,
                    ];
                    let horizontal = ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
                    blend_row_pixel_unmasked(row, px, color, horizontal);
                }
                continue;
            }
            for px in x..ex {
                let u = ((px as f32 + 0.5 - rect[0]) * inv_w).clamp(0., 0.999999);
                let sx = ((source[0] + u * source[2]).floor() as u32).min(max_sx);
                let src_offset = (src_row + sx as usize) * 4;
                let src_alpha = image.rgba[src_offset + 3];
                if src_alpha == 0 {
                    continue;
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
                let horizontal = ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
                if unmasked {
                    blend_row_pixel_unmasked(row, px, color, horizontal * vertical);
                } else {
                    blend_row_pixel(row, px, py, color, horizontal * vertical, masks, scale);
                }
            }
        } else {
            for px in x..ex {
                let u = ((px as f32 + 0.5 - rect[0]) * inv_w).clamp(0., 0.999999);
                let texel = bilinear(image, source, [u, v]);
                if texel[3] <= 0. {
                    continue;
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
                let horizontal = ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
                if unmasked {
                    blend_row_pixel_unmasked(row, px, color, horizontal * vertical);
                } else {
                    blend_row_pixel(row, px, py, color, horizontal * vertical, masks, scale);
                }
            }
        }
    }
}

impl Canvas<'_> {
    pub(super) fn clear_region(&mut self, rect: [f32; 4], clip: [f32; 4]) {
        if self.width == 0
            || self.height == 0
            || !(rect[2] > 0. && rect[3] > 0. && clip[2] > 0. && clip[3] > 0.)
        {
            return;
        }
        let (rect, clip) = (self.raster.rect(rect), self.raster.rect(clip));
        let left = rect[0].max(clip[0]).max(0.).floor() as u32;
        let top = rect[1].max(clip[1]).max(0.).floor() as u32;
        let right = (rect[0] + rect[2])
            .min(clip[0] + clip[2])
            .min(self.width as f32)
            .max(0.)
            .ceil() as u32;
        let bottom = (rect[1] + rect[3])
            .min(clip[1] + clip[3])
            .min(self.height as f32)
            .max(0.)
            .ceil() as u32;
        if left >= right || top >= bottom {
            return;
        }
        let rows = (bottom - top) as usize;
        let cols = (right - left) as usize;
        let row_stride = self.width as usize * 4;
        let masks = self.masks;
        let scale = self.raster.scale;
        let band = &mut self.pixels[(top as usize * row_stride)..(bottom as usize * row_stride)];
        if rows >= PARALLEL_UI_MIN_ROWS && rows.saturating_mul(cols) >= PARALLEL_UI_PIXELS {
            engine_features::parallel::for_each_row_band_mut(
                band,
                row_stride,
                PARALLEL_UI_MIN_ROWS,
                |local_row, sub_band| {
                    clear_region_band(
                        sub_band,
                        row_stride,
                        top + local_row as u32,
                        left,
                        right,
                        rect,
                        clip,
                        masks,
                        scale,
                    );
                },
            );
        } else {
            clear_region_band(band, row_stride, top, left, right, rect, clip, masks, scale);
        }
    }
    /// A raster-pixel position in layout points, for masks.
    pub(super) fn point(&self, point: [f32; 2]) -> [f32; 2] {
        point.map(|v| v / self.raster.scale)
    }
    #[inline]
    pub(super) fn pixel(&mut self, x: u32, y: u32, color: [f32; 4], coverage: f32) {
        if !self.masks.is_empty()
            && !engine_features::ui_masks_contain(
                self.masks,
                self.point([x as f32 + 0.5, y as f32 + 0.5]),
            )
        {
            return;
        }
        self.pixel_unmasked(x, y, color, coverage);
    }

    #[inline]
    pub(super) fn pixel_unmasked(&mut self, x: u32, y: u32, color: [f32; 4], coverage: f32) {
        let alpha = color[3] * coverage;
        if alpha <= 0. {
            return;
        }
        let offset = ((y * self.width + x) * 4) as usize;
        blend_pixel_unchecked(&mut self.pixels[offset..offset + 4], color, alpha);
    }

    pub(super) fn bounds(&self, rect: [f32; 4], clip: [f32; 4]) -> [u32; 4] {
        let x = rect[0].max(clip[0]).max(0.).floor().min(self.width as f32) as u32;
        let y = rect[1].max(clip[1]).max(0.).floor().min(self.height as f32) as u32;
        let end_x = (rect[0] + rect[2])
            .min(clip[0] + clip[2])
            .max(0.)
            .ceil()
            .min(self.width as f32) as u32;
        let end_y = (rect[1] + rect[3])
            .min(clip[1] + clip[3])
            .max(0.)
            .ceil()
            .min(self.height as f32) as u32;
        [x, y, end_x.max(x), end_y.max(y)]
    }

    pub(super) fn rect(&mut self, rect: [f32; 4], clip: [f32; 4], color: [f32; 4]) {
        if !(color[3] > 0. && rect[2] > 0. && rect[3] > 0. && clip[2] > 0. && clip[3] > 0.)
            || self.width == 0
            || self.height == 0
        {
            return;
        }
        let (rect, clip) = (self.raster.rect(rect), self.raster.rect(clip));
        let x0 = rect[0].max(clip[0]);
        let x1 = (rect[0] + rect[2]).min(clip[0] + clip[2]);
        let y0 = rect[1].max(clip[1]);
        let y1 = (rect[1] + rect[3]).min(clip[1] + clip[3]);
        if !(x1 > x0 && y1 > y0) {
            return;
        }
        let [x, y, end_x, end_y] = self.bounds(rect, clip);
        if x >= end_x || y >= end_y {
            return;
        }
        let rows = (end_y - y) as usize;
        let cols = (end_x - x) as usize;
        let row_stride = self.width as usize * 4;
        let masks = self.masks;
        let scale = self.raster.scale;
        let band = &mut self.pixels[(y as usize * row_stride)..(end_y as usize * row_stride)];
        if rows >= PARALLEL_UI_MIN_ROWS && rows.saturating_mul(cols) >= PARALLEL_UI_PIXELS {
            engine_features::parallel::for_each_row_band_mut(
                band,
                row_stride,
                PARALLEL_UI_MIN_ROWS,
                |local_row, sub_band| {
                    fill_rect_band(
                        sub_band,
                        row_stride,
                        y + local_row as u32,
                        x,
                        end_x,
                        x0,
                        x1,
                        y0,
                        y1,
                        color,
                        masks,
                        scale,
                    );
                },
            );
        } else {
            fill_rect_band(
                band, row_stride, y, x, end_x, x0, x1, y0, y1, color, masks, scale,
            );
        }
    }

    pub(super) fn image_layers(
        &mut self,
        report: &engine_features::UiImageReport,
        images: &NativeUiImages,
        origin: [f32; 4],
        clip: [f32; 4],
    ) {
        self.image(report, &images[&report.texture], origin, clip);
        for overlay in &report.overlays {
            self.image(overlay, &images[&overlay.texture], origin, clip);
        }
    }

    pub(super) fn image(
        &mut self,
        report: &engine_features::UiImageReport,
        image: &NativeUiImage,
        origin: [f32; 4],
        clip: [f32; 4],
    ) {
        self.image_mask(report, image, origin, clip, false);
    }
    pub(super) fn image_mask(
        &mut self,
        report: &engine_features::UiImageReport,
        image: &NativeUiImage,
        origin: [f32; 4],
        clip: [f32; 4],
        solid: bool,
    ) {
        if image.is_placeholder() || report.tint[3] <= 0. {
            return;
        }
        // Glyph atlases (`solid` effects and bitmap fonts) are always sampled nearest.
        let linear = !solid && self.raster.linear(&report.texture);
        let clip = self.raster.rect(clip);
        for quad in &report.quads {
            let [qx, qy, w, h] = quad.rect;
            self.blit_quad(
                image,
                quad.source,
                [origin[0] + qx, origin[1] + qy, w, h],
                report.tint,
                clip,
                linear,
                solid,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn blit_quad(
        &mut self,
        image: &NativeUiImage,
        source: [f32; 4],
        rect: [f32; 4],
        tint: [f32; 4],
        clip_raster: [f32; 4],
        linear: bool,
        solid: bool,
    ) {
        if !(tint[3] > 0.
            && rect[2] > 0.
            && rect[3] > 0.
            && clip_raster[2] > 0.
            && clip_raster[3] > 0.)
            || self.width == 0
            || self.height == 0
            || image.width == 0
            || image.height == 0
        {
            return;
        }
        let rect = self.raster.rect(rect);
        let (w, h) = (rect[2], rect[3]);
        if !(w > 0. && h > 0.) {
            return;
        }
        let x0 = rect[0].max(clip_raster[0]);
        let x1 = (rect[0] + w).min(clip_raster[0] + clip_raster[2]);
        let y0 = rect[1].max(clip_raster[1]);
        let y1 = (rect[1] + h).min(clip_raster[1] + clip_raster[3]);
        if !(x1 > x0 && y1 > y0) {
            return;
        }
        let [x, y, ex, ey] = self.bounds(rect, clip_raster);
        if x >= ex || y >= ey {
            return;
        }
        let rows = (ey - y) as usize;
        let cols = (ex - x) as usize;
        let row_stride = self.width as usize * 4;
        let masks = self.masks;
        let scale = self.raster.scale;
        let band = &mut self.pixels[(y as usize * row_stride)..(ey as usize * row_stride)];
        if rows >= PARALLEL_UI_MIN_ROWS && rows.saturating_mul(cols) >= PARALLEL_UI_PIXELS {
            engine_features::parallel::for_each_row_band_mut(
                band,
                row_stride,
                PARALLEL_UI_MIN_ROWS,
                |local_row, sub_band| {
                    blit_quad_band(
                        sub_band,
                        row_stride,
                        y + local_row as u32,
                        x,
                        ex,
                        x0,
                        x1,
                        y0,
                        y1,
                        rect,
                        image,
                        source,
                        tint,
                        linear,
                        solid,
                        masks,
                        scale,
                    );
                },
            );
        } else {
            blit_quad_band(
                band, row_stride, y, x, ex, x0, x1, y0, y1, rect, image, source, tint, linear,
                solid, masks, scale,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn shaped_colored(
        &mut self,
        report: &engine_features::UiShapedReport,
        face: &Face<'_>,
        origin: [f32; 2],
        clip: [f32; 4],
        aliased: bool,
        color_override: Option<[f32; 4]>,
        outline: &mut Outline,
    ) -> Result<(), String> {
        let s = self.raster.scale;
        for glyph in &report.glyphs {
            outline.reset(
                [
                    (origin[0] + glyph.position[0]) * s,
                    self.raster.baseline(origin[1] + glyph.position[1], aliased),
                ],
                glyph.scale * s,
            );
            face.outline_glyph(ttf_parser::GlyphId(glyph.glyph), outline);
            if outline.overflow {
                return Err("Native shaped glyph exceeds 8192 edges".into());
            }
            self.outline(
                outline,
                clip,
                color_override.unwrap_or(glyph.color),
                aliased,
            );
        }
        for decoration in &report.decorations {
            let mut rect = decoration.rect;
            rect[0] += origin[0];
            rect[1] += origin[1];
            self.rect(rect, clip, color_override.unwrap_or(decoration.color));
        }
        Ok(())
    }

    pub(super) fn text(
        &mut self,
        report: &UiTextReport,
        origin: [f32; 2],
        clip: [f32; 4],
    ) -> Result<(), String> {
        let mut faces = EmbeddedFaces::default();
        let mut outline = Outline::new([0.; 2], 1.);
        self.text_colored(report, origin, clip, None, &mut faces, &mut outline)
    }

    pub(super) fn text_colored(
        &mut self,
        report: &UiTextReport,
        origin: [f32; 2],
        clip: [f32; 4],
        color_override: Option<[f32; 4]>,
        faces: &mut EmbeddedFaces,
        outline: &mut Outline,
    ) -> Result<(), String> {
        let aliased = self.raster.aliased(&report.font);
        let s = self.raster.scale;
        for fragment in &report.fragments {
            let face = faces.get(fragment.italic, fragment.bold)?;
            let scale = fragment.font_size / f32::from(face.units_per_em());
            let natural = f32::from(face.ascender() - face.descender()) * scale;
            let baseline = origin[1]
                + fragment.position[1]
                + (fragment.size[1] - natural) / 2.
                + f32::from(face.ascender()) * scale;
            let color = color_override.unwrap_or(fragment.color);
            let mut x = origin[0] + fragment.position[0];
            for character in fragment.text.chars() {
                let glyph = face
                    .glyph_index(character)
                    .or_else(|| face.glyph_index('\u{fffd}'))
                    .ok_or("Native font has no replacement glyph")?;
                outline.reset([x * s, self.raster.baseline(baseline, aliased)], scale * s);
                face.outline_glyph(glyph, outline);
                if outline.overflow {
                    return Err("Native font glyph exceeds 8192 outline edges".into());
                }
                self.outline(outline, clip, color, aliased);
                x += f32::from(face.glyph_hor_advance(glyph).unwrap_or(0)) * scale
                    + report.letter_spacing;
            }
            if fragment.underline {
                self.rect(
                    [
                        origin[0] + fragment.position[0],
                        baseline + fragment.font_size * 0.1,
                        fragment.size[0],
                        (fragment.font_size / 16.).max(1.),
                    ],
                    clip,
                    color,
                );
            }
        }
        Ok(())
    }

    /// `outline` is already in raster pixels; `clip` is in points.
    pub(super) fn outline(
        &mut self,
        outline: &Outline,
        clip: [f32; 4],
        color: [f32; 4],
        aliased: bool,
    ) {
        if outline.edges.is_empty() || color[3] <= 0. {
            return;
        }
        let clip = self.raster.rect(clip);
        let [min, max] = outline.bounds;
        let [x, y, end_x, end_y] =
            self.bounds([min[0], min[1], max[0] - min[0], max[1] - min[1]], clip);
        let span = (end_x - x) as usize;
        if span == 0 || end_y <= y {
            return;
        }
        let unmasked = self.masks.is_empty();
        OUTLINE_SCRATCH.with(|scratch| {
            let mut guard = scratch.borrow_mut();
            let (coverage, crossings, row_edges) = &mut *guard;
            coverage.resize(span, 0.);
            if crossings.capacity() < outline.edges.len() {
                crossings.reserve(outline.edges.len() - crossings.capacity());
            }
            for py in y..end_y {
                let row_top = py as f32;
                let row_bot = row_top + 1.;
                row_edges.clear();
                for &(a, b) in &outline.edges {
                    let (min_y, max_y) = if a[1] <= b[1] {
                        (a[1], b[1])
                    } else {
                        (b[1], a[1])
                    };
                    if max_y > row_top && min_y < row_bot {
                        row_edges.push((a, b));
                    }
                }
                if row_edges.is_empty() {
                    continue;
                }
                coverage.fill(0.);
                for sample in 0..4 {
                    let sy = row_top + (sample as f32 + 0.5) / 4.;
                    if sy < clip[1] || sy >= clip[1] + clip[3] {
                        continue;
                    }
                    crossings.clear();
                    for (a, b) in row_edges.iter() {
                        if (a[1] <= sy && b[1] > sy) || (b[1] <= sy && a[1] > sy) {
                            crossings.push((
                                a[0] + (sy - a[1]) * (b[0] - a[0]) / (b[1] - a[1]),
                                if b[1] > a[1] { 1i32 } else { -1 },
                            ));
                        }
                    }
                    crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
                    let mut winding = 0;
                    let mut start = 0.;
                    for (position, direction) in crossings.iter() {
                        let previous = winding;
                        winding += direction;
                        if previous == 0 && winding != 0 {
                            start = *position;
                        }
                        if previous != 0 && winding == 0 {
                            let left = start.max(clip[0]).max(x as f32);
                            let right = position.min(clip[0] + clip[2]).min(end_x as f32);
                            if right <= left {
                                continue;
                            }
                            for px in left.floor() as u32..right.ceil() as u32 {
                                coverage[(px - x) as usize] +=
                                    ((px as f32 + 1.).min(right) - (px as f32).max(left)).max(0.)
                                        / 4.;
                            }
                        }
                    }
                }
                for (column, cov) in coverage.iter().enumerate() {
                    if *cov > 0. {
                        let cov = cov.min(1.);
                        if aliased {
                            if cov >= 0.5 {
                                if unmasked {
                                    self.pixel_unmasked(x + column as u32, py, color, 1.);
                                } else {
                                    self.pixel(x + column as u32, py, color, 1.);
                                }
                            }
                        } else if unmasked {
                            self.pixel_unmasked(x + column as u32, py, color, cov);
                        } else {
                            self.pixel(x + column as u32, py, color, cov);
                        }
                    }
                }
            }
            if coverage.capacity() > MAX_DIMENSION as usize {
                *coverage = Vec::new();
            }
            if crossings.capacity() > 8192 {
                *crossings = Vec::new();
            }
            if row_edges.capacity() > 8192 {
                *row_edges = Vec::new();
            }
        });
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

/// Font curves are flattened only for painting, never measurement. Fixed
/// subdivisions and edge limits keep device work bounded independently of text.
pub(super) struct Outline {
    origin: [f32; 2],
    scale: f32,
    start: [f32; 2],
    last: [f32; 2],
    edges: Vec<([f32; 2], [f32; 2])>,
    bounds: [[f32; 2]; 2],
    overflow: bool,
}
impl Outline {
    pub(super) fn new(origin: [f32; 2], scale: f32) -> Self {
        Self {
            origin,
            scale,
            start: [0.; 2],
            last: [0.; 2],
            edges: Vec::new(),
            bounds: [[f32::INFINITY; 2], [f32::NEG_INFINITY; 2]],
            overflow: false,
        }
    }
    fn reset(&mut self, origin: [f32; 2], scale: f32) {
        self.origin = origin;
        self.scale = scale;
        self.start = [0.; 2];
        self.last = [0.; 2];
        self.edges.clear();
        self.bounds = [[f32::INFINITY; 2], [f32::NEG_INFINITY; 2]];
        self.overflow = false;
    }
    fn point(&self, x: f32, y: f32) -> [f32; 2] {
        [
            self.origin[0] + x * self.scale,
            self.origin[1] - y * self.scale,
        ]
    }
    fn edge(&mut self, p: [f32; 2]) {
        if self.edges.len() >= MAX_GLYPH_EDGES {
            self.overflow = true;
            return;
        }
        for point in [self.last, p] {
            for (axis, value) in point.into_iter().enumerate() {
                self.bounds[0][axis] = self.bounds[0][axis].min(value);
                self.bounds[1][axis] = self.bounds[1][axis].max(value);
            }
        }
        self.edges.push((self.last, p));
        self.last = p;
    }
}
impl OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.last = self.point(x, y);
        self.start = self.last;
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.edge(self.point(x, y));
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let start = self.last;
        let control = self.point(x1, y1);
        let end = self.point(x, y);
        for step in 1..=12 {
            let t = step as f32 / 12.;
            let u = 1. - t;
            self.edge([
                u * u * start[0] + 2. * u * t * control[0] + t * t * end[0],
                u * u * start[1] + 2. * u * t * control[1] + t * t * end[1],
            ]);
        }
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let start = self.last;
        let a = self.point(x1, y1);
        let b = self.point(x2, y2);
        let end = self.point(x, y);
        for step in 1..=16 {
            let t = step as f32 / 16.;
            let u = 1. - t;
            self.edge([
                u * u * u * start[0]
                    + 3. * u * u * t * a[0]
                    + 3. * u * t * t * b[0]
                    + t * t * t * end[0],
                u * u * u * start[1]
                    + 3. * u * u * t * a[1]
                    + 3. * u * t * t * b[1]
                    + t * t * t * end[1],
            ]);
        }
    }
    fn close(&mut self) {
        self.edge(self.start);
    }
}
