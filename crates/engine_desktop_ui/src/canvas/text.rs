//! Canvas glyph mask blitting, cached glyph drawing, text runs, and direct outline rasterization.
use super::blend::{
    INV_255, blend_pixel_translucent_precomputed, blend_pixel_unchecked, masked_row_span,
    pack_opaque_rgba,
};
use super::glyph_cache::{
    CachedGlyphMask, EMBEDDED_ITALIC_FONT_ID, EMBEDDED_REGULAR_FONT_ID, EmbeddedFaces, GLYPH_CACHE,
    GLYPH_CACHE_MAX_SINGLE_BYTES, GlyphCacheKey, OUTLINE_SCRATCH, Outline, canonical_f32_bits,
    clip_cuts_glyph_fractionally, rasterize_outline_to_mask, split_subpixel, with_text_scratch,
};
use super::{Canvas, GlyphDrawArgs, MAX_DIMENSION, ShapedTextArgs, UiTextReport};

impl Canvas<'_> {
    pub(crate) fn blit_glyph_mask(
        &mut self,
        mask: &CachedGlyphMask,
        anchor: [i32; 2],
        clip_raster: [f32; 4],
        color: [f32; 4],
    ) {
        if mask.width == 0
            || mask.height == 0
            || color[3] <= 0.
            || self.width == 0
            || self.height == 0
        {
            return;
        }
        let gx0 = anchor[0] + mask.offset_x;
        let gy0 = anchor[1] + mask.offset_y;
        let gx1 = gx0 + mask.width as i32;
        let gy1 = gy0 + mask.height as i32;

        let cx0 = clip_raster[0].max(0.).floor() as i32;
        let cy0 = clip_raster[1].max(0.).floor() as i32;
        let cx1 = (clip_raster[0] + clip_raster[2])
            .min(self.width as f32)
            .max(0.)
            .ceil() as i32;
        let cy1 = (clip_raster[1] + clip_raster[3])
            .min(self.height as f32)
            .max(0.)
            .ceil() as i32;

        let raw_x0 = gx0.max(cx0).max(0);
        let raw_y0 = gy0.max(cy0).max(0);
        let raw_x1 = gx1.min(cx1).min(self.width as i32);
        let raw_y1 = gy1.min(cy1).min(self.height as i32);
        if raw_x0 >= raw_x1 || raw_y0 >= raw_y1 {
            return;
        }
        let [ux0, uy0, ux1, uy1] =
            self.clip_pixel_bounds([raw_x0 as u32, raw_y0 as u32, raw_x1 as u32, raw_y1 as u32]);
        if ux0 >= ux1 || uy0 >= uy1 {
            return;
        }
        let (x0, y0, x1, y1) = (ux0 as i32, uy0 as i32, ux1 as i32, uy1 as i32);

        let unmasked = self.masks.is_empty();
        let row_stride = self.width as usize * 4;
        let mask_w = mask.width as usize;
        let color_a = color[3];
        let opaque = color_a >= 1.;
        let packed_opaque = pack_opaque_rgba(color);
        let packed_full = [
            packed_opaque[0],
            packed_opaque[1],
            packed_opaque[2],
            (color_a * 255.).round() as u8,
        ];
        let inv_full_a = 1. - color_a;
        let src_255_full = [
            color[0] * color_a * 255.,
            color[1] * color_a * 255.,
            color[2] * color_a * 255.,
        ];
        for py in y0..y1 {
            let (rx0, rx1) = if unmasked {
                (x0 as u32, x1 as u32)
            } else {
                let Some(span) = masked_row_span(
                    self.masks,
                    py as u32,
                    x0 as u32,
                    x1 as u32,
                    self.raster.scale,
                ) else {
                    continue;
                };
                span
            };
            let my = (py - gy0) as usize;
            let mask_row = &mask.alpha_bytes[my * mask_w..(my + 1) * mask_w];
            let mask_slice = &mask_row[(rx0 as i32 - gx0) as usize..(rx1 as i32 - gx0) as usize];
            let dst_row_base = (py as usize) * row_stride;
            let dst_slice = self.pixels
                [dst_row_base + (rx0 as usize) * 4..dst_row_base + (rx1 as usize) * 4]
                .as_chunks_mut::<4>()
                .0;
            for (&cov_byte, dst_px) in mask_slice.iter().zip(dst_slice.iter_mut()) {
                if cov_byte == 0 {
                    continue;
                }
                if cov_byte == 255 {
                    if opaque {
                        *dst_px = packed_opaque;
                    } else {
                        blend_pixel_translucent_precomputed(
                            dst_px,
                            src_255_full,
                            color_a,
                            inv_full_a,
                            packed_full,
                        );
                    }
                } else {
                    let alpha = color_a * (f32::from(cov_byte) * INV_255);
                    if alpha <= 0. {
                        continue;
                    }
                    if alpha >= 1. {
                        *dst_px = packed_opaque;
                    } else if dst_px[3] == 0 {
                        *dst_px = [
                            packed_opaque[0],
                            packed_opaque[1],
                            packed_opaque[2],
                            (alpha * 255.).round() as u8,
                        ];
                    } else {
                        blend_pixel_unchecked(dst_px, color, alpha);
                    }
                }
            }
        }
    }

    pub(crate) fn draw_glyph_cached(
        &mut self,
        args: GlyphDrawArgs<'_>,
        outline: &mut Outline,
    ) -> Result<(), String> {
        let GlyphDrawArgs {
            face,
            font_id,
            glyph,
            raster_origin,
            glyph_scale,
            bold,
            italic,
            aliased,
            clip,
            color,
            overflow_error,
        } = args;
        let (anchor_x, sub_x, frac_x) = split_subpixel(raster_origin[0]);
        let (anchor_y, sub_y, frac_y) = split_subpixel(raster_origin[1]);
        let clip_raster = self.raster.rect(clip);
        let key = GlyphCacheKey {
            font_id,
            glyph_id: glyph.0,
            scale_bits: canonical_f32_bits(glyph_scale),
            bold,
            italic,
            aliased,
            sub_x,
            sub_y,
        };
        let mut needs_fractional_fallback = false;
        let hit = GLYPH_CACHE.with(|cache| {
            let mut guard = cache.borrow_mut();
            if let Some(mask) = guard.get(&key) {
                let gx0 = anchor_x + mask.offset_x;
                let gy0 = anchor_y + mask.offset_y;
                let gx1 = gx0 + mask.width as i32;
                let gy1 = gy0 + mask.height as i32;
                if mask.width > 0
                    && mask.height > 0
                    && clip_cuts_glyph_fractionally(gx0, gy0, gx1, gy1, clip_raster)
                {
                    needs_fractional_fallback = true;
                } else {
                    self.blit_glyph_mask(mask, [anchor_x, anchor_y], clip_raster, color);
                }
                true
            } else {
                false
            }
        });
        if hit {
            if needs_fractional_fallback {
                outline.reset([frac_x, frac_y], glyph_scale);
                face.outline_glyph(glyph, outline);
                if outline.overflow {
                    return Err(overflow_error.into());
                }
                self.outline_at(outline, [anchor_x, anchor_y], clip, color, aliased);
            }
            return Ok(());
        }

        outline.reset([frac_x, frac_y], glyph_scale);
        face.outline_glyph(glyph, outline);
        if outline.overflow {
            return Err(overflow_error.into());
        }
        let mask = rasterize_outline_to_mask(outline, aliased);
        let gx0 = anchor_x + mask.offset_x;
        let gy0 = anchor_y + mask.offset_y;
        let gx1 = gx0 + mask.width as i32;
        let gy1 = gy0 + mask.height as i32;
        let fractional_clip = mask.width > 0
            && mask.height > 0
            && clip_cuts_glyph_fractionally(gx0, gy0, gx1, gy1, clip_raster);
        if fractional_clip {
            self.outline_at(outline, [anchor_x, anchor_y], clip, color, aliased);
        } else {
            self.blit_glyph_mask(&mask, [anchor_x, anchor_y], clip_raster, color);
        }
        if mask.alpha_bytes.len() <= GLYPH_CACHE_MAX_SINGLE_BYTES {
            GLYPH_CACHE.with(|cache| {
                cache.borrow_mut().insert(key, mask);
            });
        }
        Ok(())
    }

    pub(crate) fn shaped_colored(
        &mut self,
        report: &engine_features::UiShapedReport,
        args: ShapedTextArgs<'_>,
        outline: &mut Outline,
    ) -> Result<(), String> {
        let ShapedTextArgs {
            face,
            font_id,
            origin,
            clip,
            aliased,
            color_override,
        } = args;
        let s = self.raster.scale;
        for glyph in &report.glyphs {
            self.draw_glyph_cached(
                GlyphDrawArgs {
                    face,
                    font_id,
                    glyph: ttf_parser::GlyphId(glyph.glyph),
                    raster_origin: [
                        (origin[0] + glyph.position[0]) * s,
                        self.raster.baseline(origin[1] + glyph.position[1], aliased),
                    ],
                    glyph_scale: glyph.scale * s,
                    bold: false,
                    italic: false,
                    aliased,
                    clip,
                    color: color_override.unwrap_or(glyph.color),
                    overflow_error: "Native shaped glyph exceeds 8192 edges",
                },
                outline,
            )?;
        }
        for decoration in &report.decorations {
            let mut rect = decoration.rect;
            rect[0] += origin[0];
            rect[1] += origin[1];
            self.rect(rect, clip, color_override.unwrap_or(decoration.color));
        }
        Ok(())
    }

    pub(crate) fn text(
        &mut self,
        report: &UiTextReport,
        origin: [f32; 2],
        clip: [f32; 4],
    ) -> Result<(), String> {
        with_text_scratch(|faces, outline| {
            self.text_colored(report, origin, clip, None, faces, outline)
        })
    }

    pub(crate) fn text_colored(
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
            let font_id = if fragment.italic {
                EMBEDDED_ITALIC_FONT_ID
            } else {
                EMBEDDED_REGULAR_FONT_ID
            };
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
                self.draw_glyph_cached(
                    GlyphDrawArgs {
                        face,
                        font_id,
                        glyph,
                        raster_origin: [x * s, self.raster.baseline(baseline, aliased)],
                        glyph_scale: scale * s,
                        bold: fragment.bold,
                        italic: fragment.italic,
                        aliased,
                        clip,
                        color,
                        overflow_error: "Native font glyph exceeds 8192 outline edges",
                    },
                    outline,
                )?;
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

    /// `outline` is in local raster pixels offset by integer `anchor`; `clip` is in points.
    pub(crate) fn outline_at(
        &mut self,
        outline: &Outline,
        anchor: [i32; 2],
        clip: [f32; 4],
        color: [f32; 4],
        aliased: bool,
    ) {
        if outline.edges.is_empty() || color[3] <= 0. {
            return;
        }
        let [ax, ay] = anchor;
        let clip = self.raster.rect(clip);
        let [min, max] = outline.bounds;
        let [x, y, end_x, end_y] = self.clip_pixel_bounds(self.bounds(
            [
                min[0] + ax as f32,
                min[1] + ay as f32,
                max[0] - min[0],
                max[1] - min[1],
            ],
            clip,
        ));
        let span = (end_x - x) as usize;
        if span == 0 || end_y <= y {
            return;
        }
        let local_clip_x0 = clip[0] - ax as f32;
        let local_clip_x1 = clip[0] + clip[2] - ax as f32;
        let local_clip_y0 = clip[1] - ay as f32;
        let local_clip_y1 = clip[1] + clip[3] - ay as f32;
        let local_x0 = (x as i32 - ax) as f32;
        let local_x1 = (end_x as i32 - ax) as f32;
        let unmasked = self.masks.is_empty();
        OUTLINE_SCRATCH.with(|scratch| {
            let mut guard = scratch.borrow_mut();
            let (coverage, crossings, row_edges) = &mut *guard;
            coverage.resize(span, 0.);
            if crossings.capacity() < outline.edges.len() {
                crossings.reserve(outline.edges.len() - crossings.capacity());
            }
            for py in y..end_y {
                let row_top = (py as i32 - ay) as f32;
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
                    if sy < local_clip_y0 || sy >= local_clip_y1 {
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
                            let left = start.max(local_clip_x0).max(local_x0);
                            let right = position.min(local_clip_x1).min(local_x1);
                            if right <= left {
                                continue;
                            }
                            for lpx in left.floor() as i32..right.ceil() as i32 {
                                coverage[(lpx + ax - x as i32) as usize] +=
                                    ((lpx as f32 + 1.).min(right) - (lpx as f32).max(left)).max(0.)
                                        / 4.;
                            }
                        }
                    }
                }
                let (col_start, col_end) = if unmasked {
                    (0usize, span)
                } else {
                    let Some((ml, mr)) =
                        masked_row_span(self.masks, py, x, end_x, self.raster.scale)
                    else {
                        continue;
                    };
                    ((ml - x) as usize, (mr - x) as usize)
                };
                for (offset, cov) in coverage[col_start..col_end].iter().enumerate() {
                    if *cov > 0. {
                        let px = x + (col_start + offset) as u32;
                        if aliased {
                            if *cov >= 0.5 {
                                self.pixel_unmasked(px, py, color, 1.);
                            }
                        } else {
                            let cov_byte = (cov.min(1.) * 255.).round() as u8;
                            if cov_byte == 0 {
                                continue;
                            }
                            let cov = if cov_byte == 255 {
                                1.0
                            } else {
                                f32::from(cov_byte) * INV_255
                            };
                            self.pixel_unmasked(px, py, color, cov);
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
