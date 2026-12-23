//! Software RGBA8 canvas rasterization, scanline bands, and glyph outline rendering.
use super::*;

mod bands;
mod blend;
mod glyph_cache;
mod text;

#[cfg(test)]
pub(super) use bands::{blit_quad_band, clear_region_band, fill_rect_band};
#[cfg(test)]
pub(super) use blend::{blend_pixel_unchecked, blend_span_constant_alpha, masked_row_span};
pub(super) use blend::{clear_rgba_buffer, clear_rgba_rect};
pub(super) use glyph_cache::{
    CachedGlyphMask, EmbeddedFaces, GlyphCacheKey, Outline, external_font_id,
    rasterize_outline_to_mask, split_subpixel, with_text_scratch,
};
#[cfg(test)]
pub(super) use glyph_cache::{GlyphCache, clear_glyph_cache, glyph_cache_stats};

use blend::{PARALLEL_UI_MIN_ROWS, PARALLEL_UI_PIXELS};

pub(super) struct Canvas<'a> {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) pixels: &'a mut [u8],
    pub(super) masks: &'a [engine_features::UiResolvedMask],
    pub(super) raster: Raster<'a>,
    /// Optional raster-pixel scissor `[x, y, w, h]` restricting pixel writes to a dirty region
    /// without altering layout/clip/subpixel coverage or UV coordinates.
    pub(super) dirty_clip: Option<[u32; 4]>,
}

pub(super) struct BandSlice<'a> {
    pub(super) band: &'a mut [u8],
    pub(super) row_stride: usize,
    pub(super) start_y: u32,
    pub(super) left: u32,
    pub(super) right: u32,
}

#[derive(Clone, Copy)]
pub(super) struct MaskContext<'a> {
    pub(super) masks: &'a [engine_features::UiResolvedMask],
    pub(super) scale: f32,
}

#[derive(Clone, Copy)]
pub(super) struct QuadBlitSpec<'a> {
    pub(super) image: &'a NativeUiImage,
    pub(super) source: [f32; 4],
    pub(super) rect: [f32; 4],
    pub(super) tint: [f32; 4],
    pub(super) linear: bool,
    pub(super) solid: bool,
}

#[derive(Clone, Copy)]
pub(super) struct GlyphDrawArgs<'a> {
    pub(super) face: &'a Face<'a>,
    pub(super) font_id: u64,
    pub(super) glyph: ttf_parser::GlyphId,
    pub(super) raster_origin: [f32; 2],
    pub(super) glyph_scale: f32,
    pub(super) bold: bool,
    pub(super) italic: bool,
    pub(super) aliased: bool,
    pub(super) clip: [f32; 4],
    pub(super) color: [f32; 4],
    pub(super) overflow_error: &'static str,
}

#[derive(Clone, Copy)]
pub(super) struct ShapedTextArgs<'a> {
    pub(super) face: &'a Face<'a>,
    pub(super) font_id: u64,
    pub(super) origin: [f32; 2],
    pub(super) clip: [f32; 4],
    pub(super) aliased: bool,
    pub(super) color_override: Option<[f32; 4]>,
}

impl Canvas<'_> {
    #[inline]
    pub(super) fn clip_pixel_bounds(&self, bounds: [u32; 4]) -> [u32; 4] {
        let [mut x, mut y, mut ex, mut ey] = bounds;
        if let Some([dx, dy, dw, dh]) = self.dirty_clip {
            let dex = dx.saturating_add(dw).min(self.width);
            let dey = dy.saturating_add(dh).min(self.height);
            x = x.max(dx);
            y = y.max(dy);
            ex = ex.min(dex);
            ey = ey.min(dey);
        }
        [x, y, ex.max(x), ey.max(y)]
    }

    pub(super) fn clear_region(&mut self, rect: [f32; 4], clip: [f32; 4]) {
        if self.width == 0
            || self.height == 0
            || !(rect[2] > 0. && rect[3] > 0. && clip[2] > 0. && clip[3] > 0.)
        {
            return;
        }
        let (rect, clip) = (self.raster.rect(rect), self.raster.rect(clip));
        let raw_left = rect[0].max(clip[0]).max(0.).floor() as u32;
        let raw_top = rect[1].max(clip[1]).max(0.).floor() as u32;
        let raw_right = (rect[0] + rect[2])
            .min(clip[0] + clip[2])
            .min(self.width as f32)
            .max(0.)
            .ceil() as u32;
        let raw_bottom = (rect[1] + rect[3])
            .min(clip[1] + clip[3])
            .min(self.height as f32)
            .max(0.)
            .ceil() as u32;
        let [left, top, right, bottom] =
            self.clip_pixel_bounds([raw_left, raw_top, raw_right, raw_bottom]);
        if left >= right || top >= bottom {
            return;
        }
        let rows = (bottom - top) as usize;
        let cols = (right - left) as usize;
        let row_stride = self.width as usize * 4;
        let masks = self.masks;
        let scale = self.raster.scale;
        let band = &mut self.pixels[(top as usize * row_stride)..(bottom as usize * row_stride)];
        let mask = MaskContext { masks, scale };
        if rows >= PARALLEL_UI_MIN_ROWS && rows.saturating_mul(cols) >= PARALLEL_UI_PIXELS {
            engine_features::parallel::for_each_row_band_mut(
                band,
                row_stride,
                PARALLEL_UI_MIN_ROWS,
                |local_row, sub_band| {
                    bands::clear_region_band(
                        BandSlice {
                            band: sub_band,
                            row_stride,
                            start_y: top + local_row as u32,
                            left,
                            right,
                        },
                        rect,
                        clip,
                        mask,
                    );
                },
            );
        } else {
            bands::clear_region_band(
                BandSlice {
                    band,
                    row_stride,
                    start_y: top,
                    left,
                    right,
                },
                rect,
                clip,
                mask,
            );
        }
    }

    #[inline]
    pub(super) fn pixel_unmasked(&mut self, x: u32, y: u32, color: [f32; 4], coverage: f32) {
        let alpha = color[3] * coverage;
        if alpha <= 0. {
            return;
        }
        let offset = ((y * self.width + x) * 4) as usize;
        blend::blend_pixel_unchecked(&mut self.pixels[offset..offset + 4], color, alpha);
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
        let [x, y, end_x, end_y] = self.clip_pixel_bounds(self.bounds(rect, clip));
        if x >= end_x || y >= end_y {
            return;
        }
        let rows = (end_y - y) as usize;
        let cols = (end_x - x) as usize;
        let row_stride = self.width as usize * 4;
        let masks = self.masks;
        let scale = self.raster.scale;
        let band = &mut self.pixels[(y as usize * row_stride)..(end_y as usize * row_stride)];
        let bounds = [x0, x1, y0, y1];
        let mask = MaskContext { masks, scale };
        if rows >= PARALLEL_UI_MIN_ROWS && rows.saturating_mul(cols) >= PARALLEL_UI_PIXELS {
            engine_features::parallel::for_each_row_band_mut(
                band,
                row_stride,
                PARALLEL_UI_MIN_ROWS,
                |local_row, sub_band| {
                    bands::fill_rect_band(
                        BandSlice {
                            band: sub_band,
                            row_stride,
                            start_y: y + local_row as u32,
                            left: x,
                            right: end_x,
                        },
                        bounds,
                        color,
                        mask,
                    );
                },
            );
        } else {
            bands::fill_rect_band(
                BandSlice {
                    band,
                    row_stride,
                    start_y: y,
                    left: x,
                    right: end_x,
                },
                bounds,
                color,
                mask,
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
                QuadBlitSpec {
                    image,
                    source: quad.source,
                    rect: [origin[0] + qx, origin[1] + qy, w, h],
                    tint: report.tint,
                    linear,
                    solid,
                },
                clip,
            );
        }
    }

    pub(super) fn blit_quad(&mut self, quad: QuadBlitSpec<'_>, clip_raster: [f32; 4]) {
        let QuadBlitSpec {
            image,
            source,
            rect,
            tint,
            linear,
            solid,
        } = quad;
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
        let [x, y, ex, ey] = self.clip_pixel_bounds(self.bounds(rect, clip_raster));
        if x >= ex || y >= ey {
            return;
        }
        let rows = (ey - y) as usize;
        let cols = (ex - x) as usize;
        let row_stride = self.width as usize * 4;
        let masks = self.masks;
        let scale = self.raster.scale;
        let band = &mut self.pixels[(y as usize * row_stride)..(ey as usize * row_stride)];
        let bounds = [x0, x1, y0, y1];
        let raster_quad = QuadBlitSpec {
            image,
            source,
            rect,
            tint,
            linear,
            solid,
        };
        let mask = MaskContext { masks, scale };
        if rows >= PARALLEL_UI_MIN_ROWS && rows.saturating_mul(cols) >= PARALLEL_UI_PIXELS {
            engine_features::parallel::for_each_row_band_mut(
                band,
                row_stride,
                PARALLEL_UI_MIN_ROWS,
                |local_row, sub_band| {
                    bands::blit_quad_band(
                        BandSlice {
                            band: sub_band,
                            row_stride,
                            start_y: y + local_row as u32,
                            left: x,
                            right: ex,
                        },
                        bounds,
                        raster_quad,
                        mask,
                    );
                },
            );
        } else {
            bands::blit_quad_band(
                BandSlice {
                    band,
                    row_stride,
                    start_y: y,
                    left: x,
                    right: ex,
                },
                bounds,
                raster_quad,
                mask,
            );
        }
    }
}
