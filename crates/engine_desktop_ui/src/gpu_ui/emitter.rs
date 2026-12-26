//! Quad emission, rounded/clipped box batching, and glyph atlas lookup for GPU UI frames.

use super::{GPU_UI_FLAG_MASKED, GpuGlyphAtlas, GpuUiFallbackReason, GpuUiQuad, GpuUiTextureEntry};
use crate::canvas::{self, EmbeddedFaces, GlyphCacheKey, Outline};
use crate::{BTreeMap, EngineWorld, Face, NativeUiImages, Node, Raster, UiText, UiTextReport};

#[inline]
fn clip_xywh_to_x0y0x1y1(clip: [f32; 4], viewport: [u32; 2]) -> Option<[f32; 4]> {
    let x0 = clip[0].max(0.0);
    let y0 = clip[1].max(0.0);
    let x1 = (clip[0] + clip[2]).min(viewport[0] as f32);
    let y1 = (clip[1] + clip[3]).min(viewport[1] as f32);
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1, y1])
}

#[inline]
fn quad_visible_in_clip(rect: [f32; 4], clip: [f32; 4]) -> bool {
    rect[2] > 0.0
        && rect[3] > 0.0
        && rect[0] < clip[2]
        && rect[1] < clip[3]
        && rect[0] + rect[2] > clip[0]
        && rect[1] + rect[3] > clip[1]
}

pub(super) fn check_gpu_eligibility(
    nodes: &BTreeMap<String, Node>,
    grid_frame: bool,
) -> Option<GpuUiFallbackReason> {
    if grid_frame {
        return Some(GpuUiFallbackReason::GridFrame);
    }
    for node in nodes.values() {
        if !node.resolved.visible {
            continue;
        }
        if node.resolved.viewport.is_some() {
            return Some(GpuUiFallbackReason::ViewportPunchout);
        }
        if !node.resolved.clip_masks.is_empty() {
            // Single rounded-rect clip mask aligned to the element itself is handled natively via SDF
            // (for both solid/box/progress fills and textured images).
            let supported_rounded = node.resolved.clip_masks.len() == 1
                && matches!(
                    node.resolved.clip_masks[0].shape,
                    engine_features::UiMask::RoundedRect { .. }
                )
                && node.resolved.clip_masks[0].rect == node.resolved.rect
                && node.collection_cells.is_empty()
                && node.text.fragments.is_empty()
                && node.text.shaped.is_none()
                && node.text.bitmap.is_none();
            if !supported_rounded {
                return Some(GpuUiFallbackReason::ComplexClipMask);
            }
        }
    }
    None
}

pub(super) struct GpuQuadEmitter<'a> {
    pub(super) viewport: [u32; 2],
    pub(super) raster: Raster<'a>,
    pub(super) atlas: &'a mut GpuGlyphAtlas,
    pub(super) quads: &'a mut Vec<GpuUiQuad>,
    pub(super) images: &'a NativeUiImages,
    pub(super) textures: &'a mut Vec<GpuUiTextureEntry>,
    pub(super) texture_pages: &'a mut BTreeMap<String, u32>,
    /// The current element's rounded clip mask, in points: rectangle and radius.
    pub(super) mask: Option<([f32; 4], f32)>,
}

impl<'a> GpuQuadEmitter<'a> {
    fn register_texture(&mut self, texture_id: &str) -> Option<(u32, u32, u32)> {
        let image = self.images.get(texture_id)?;
        if image.is_placeholder() || image.width == 0 || image.height == 0 {
            return None;
        }
        if let Some(&page) = self.texture_pages.get(texture_id) {
            return Some((page, image.width, image.height));
        }
        let page = (self.textures.len() + 1) as u32;
        self.textures.push(GpuUiTextureEntry {
            id: texture_id.to_owned(),
            image: std::sync::Arc::clone(image),
        });
        self.texture_pages.insert(texture_id.to_owned(), page);
        Some((page, image.width, image.height))
    }

    pub(super) fn emit_image_layers(
        &mut self,
        report: &engine_features::UiImageReport,
        origin: [f32; 4],
        clip_pt: [f32; 4],
    ) {
        self.emit_image(report, origin, clip_pt);
        for overlay in &report.overlays {
            self.emit_image(overlay, origin, clip_pt);
        }
    }

    fn emit_image(
        &mut self,
        report: &engine_features::UiImageReport,
        origin: [f32; 4],
        clip_pt: [f32; 4],
    ) {
        if report.tint[3] <= 0.0 {
            return;
        }
        let Some((page, tex_w, tex_h)) = self.register_texture(&report.texture) else {
            return;
        };
        let Some(clip_px) = clip_xywh_to_x0y0x1y1(self.raster.rect(clip_pt), self.viewport) else {
            return;
        };
        let linear = self.raster.linear(&report.texture);
        let inv_w = 1.0 / tex_w as f32;
        let inv_h = 1.0 / tex_h as f32;
        for quad in &report.quads {
            let [qx, qy, w, h] = quad.rect;
            if w <= 0.0 || h <= 0.0 {
                continue;
            }
            let rect = self.raster.rect([origin[0] + qx, origin[1] + qy, w, h]);
            if !quad_visible_in_clip(rect, clip_px) {
                continue;
            }
            let uv_rect = [
                quad.source[0] * inv_w,
                quad.source[1] * inv_h,
                (quad.source[0] + quad.source[2]) * inv_w,
                (quad.source[1] + quad.source[3]) * inv_h,
            ];
            let mut gpu_quad =
                GpuUiQuad::textured(rect, clip_px, report.tint, uv_rect, page, linear, false);
            if let Some((mask, radius)) = self.mask {
                gpu_quad.flags |= GPU_UI_FLAG_MASKED;
                gpu_quad.border_color = self.raster.rect(mask);
                gpu_quad.corner_radius = radius * self.raster.scale;
            }
            self.quads.push(gpu_quad);
        }
    }

    fn emit_bitmap_colored(
        &mut self,
        text: &engine_features::UiBitmapTextReport,
        origin: [f32; 2],
        clip_pt: [f32; 4],
        solid: bool,
        color_override: Option<[f32; 4]>,
    ) -> Result<(), String> {
        let atlas = self
            .images
            .get(&text.texture)
            .ok_or("Bitmap font atlas was not admitted")?;
        if atlas.is_placeholder() {
            return Ok(());
        }
        if [atlas.width, atlas.height] != text.size {
            return Err("Bitmap atlas dimensions differ".into());
        }
        let Some((page, tex_w, tex_h)) = self.register_texture(&text.texture) else {
            return Ok(());
        };
        let Some(clip_px) = clip_xywh_to_x0y0x1y1(self.raster.rect(clip_pt), self.viewport) else {
            return Ok(());
        };
        let linear = !solid && self.raster.linear(&text.texture);
        let origin = origin.map(|v| (v + 0.5).floor());
        let scale = f32::from(text.scale);
        let inv_w = 1.0 / tex_w as f32;
        let inv_h = 1.0 / tex_h as f32;
        for glyph in &text.glyphs {
            let tint = color_override.unwrap_or(glyph.color);
            if tint[3] <= 0.0 || glyph.source[2] == 0 || glyph.source[3] == 0 {
                continue;
            }
            let rect = self.raster.rect([
                (origin[0] + glyph.position[0] + 0.5).floor(),
                (origin[1] + glyph.position[1] + 0.5).floor(),
                glyph.source[2] as f32 * scale,
                glyph.source[3] as f32 * scale,
            ]);
            if !quad_visible_in_clip(rect, clip_px) {
                continue;
            }
            let uv_rect = [
                glyph.source[0] as f32 * inv_w,
                glyph.source[1] as f32 * inv_h,
                (glyph.source[0] + glyph.source[2]) as f32 * inv_w,
                (glyph.source[1] + glyph.source[3]) as f32 * inv_h,
            ];
            let mut gpu_quad =
                GpuUiQuad::textured(rect, clip_px, tint, uv_rect, page, linear, solid);
            if let Some((mask, radius)) = self.mask {
                gpu_quad.flags |= GPU_UI_FLAG_MASKED;
                gpu_quad.border_color = self.raster.rect(mask);
                gpu_quad.corner_radius = radius * self.raster.scale;
            }
            self.quads.push(gpu_quad);
        }
        Ok(())
    }
    #[inline]
    pub(super) fn push_solid(&mut self, rect_pt: [f32; 4], clip_pt: [f32; 4], color: [f32; 4]) {
        if color[3] <= 0.0 || rect_pt[2] <= 0.0 || rect_pt[3] <= 0.0 {
            return;
        }
        let rect = self.raster.rect(rect_pt);
        let Some(clip) = clip_xywh_to_x0y0x1y1(self.raster.rect(clip_pt), self.viewport) else {
            return;
        };
        if !quad_visible_in_clip(rect, clip) {
            return;
        }
        let mut quad = GpuUiQuad::solid(rect, clip, color);
        if let Some((mask, radius)) = self.mask {
            quad.flags |= GPU_UI_FLAG_MASKED;
            quad.uv_rect = self.raster.rect(mask);
            quad.corner_radius = radius * self.raster.scale;
        }
        self.quads.push(quad);
    }

    #[inline]
    pub(super) fn push_box(
        &mut self,
        rect_pt: [f32; 4],
        clip_pt: [f32; 4],
        fill_color: [f32; 4],
        border_color: [f32; 4],
        corner_radius_pt: f32,
        border_width_pt: f32,
    ) {
        let has_fill = fill_color[3] > 0.0;
        let has_border = border_width_pt > 0.0 && border_color[3] > 0.0;
        if (!has_fill && !has_border) || rect_pt[2] <= 0.0 || rect_pt[3] <= 0.0 {
            return;
        }
        let rect = self.raster.rect(rect_pt);
        let Some(clip) = clip_xywh_to_x0y0x1y1(self.raster.rect(clip_pt), self.viewport) else {
            return;
        };
        if !quad_visible_in_clip(rect, clip) {
            return;
        }
        let scale = self.raster.scale;
        let max_border = (rect[2] * 0.5).min(rect[3] * 0.5);
        let border_px = (border_width_pt * scale).clamp(0.0, max_border);
        let radius_px = (corner_radius_pt * scale).clamp(0.0, max_border);
        self.quads.push(GpuUiQuad::rounded_box(
            rect,
            clip,
            fill_color,
            border_color,
            radius_px,
            border_px,
        ));
    }

    fn emit_glyph(
        &mut self,
        args: canvas::GlyphDrawArgs<'_>,
        outline: &mut Outline,
    ) -> Result<(), String> {
        let canvas::GlyphDrawArgs {
            face,
            font_id,
            glyph,
            raster_origin,
            glyph_scale,
            bold,
            italic,
            aliased,
            clip: clip_px,
            color,
            overflow_error,
        } = args;
        if color[3] <= 0.0 {
            return Ok(());
        }
        let (anchor_x, sub_x, frac_x) = canvas::split_subpixel(raster_origin[0]);
        let (anchor_y, sub_y, frac_y) = canvas::split_subpixel(raster_origin[1]);
        let scale_bits = if glyph_scale == 0.0 {
            0
        } else {
            glyph_scale.to_bits()
        };
        let key = GlyphCacheKey {
            font_id,
            glyph_id: glyph.0,
            scale_bits,
            bold,
            italic,
            aliased,
            sub_x,
            sub_y,
        };
        let entry = if let Some(cached) = self.atlas.lookup(&key) {
            cached
        } else {
            outline.reset([frac_x, frac_y], glyph_scale);
            face.outline_glyph(glyph, outline);
            if outline.overflow() {
                return Err(overflow_error.into());
            }
            let mask = canvas::rasterize_outline_to_mask(outline, aliased);
            if !self.atlas.admits(&mask) {
                self.atlas.rejected = true;
                return Ok(());
            }
            self.atlas.insert_mask(key, &mask)?
        };
        if entry.empty {
            return Ok(());
        }
        let rect = [
            (anchor_x + entry.offset_x) as f32,
            (anchor_y + entry.offset_y) as f32,
            entry.width as f32,
            entry.height as f32,
        ];
        if !quad_visible_in_clip(rect, clip_px) {
            return Ok(());
        }
        self.quads.push(GpuUiQuad::glyph(
            rect,
            clip_px,
            color,
            entry.uv_rect,
            aliased,
        ));
        Ok(())
    }

    pub(super) fn emit_text_colored(
        &mut self,
        report: &UiTextReport,
        origin: [f32; 2],
        clip_pt: [f32; 4],
        color_override: Option<[f32; 4]>,
        faces: &mut EmbeddedFaces,
        outline: &mut Outline,
    ) -> Result<(), String> {
        let Some(clip_px) = clip_xywh_to_x0y0x1y1(self.raster.rect(clip_pt), self.viewport) else {
            return Ok(());
        };
        let aliased = self.raster.aliased(&report.font);
        let s = self.raster.scale;
        for fragment in &report.fragments {
            // Quick vertical reject before touching face/glyph metrics for offscreen scrolled lines.
            let line_top = (origin[1] + fragment.position[1]) * s - fragment.font_size * s;
            let line_bot =
                (origin[1] + fragment.position[1] + fragment.size[1]) * s + fragment.font_size * s;
            if line_bot < clip_px[1] || line_top > clip_px[3] {
                continue;
            }
            let (face, ascii) = faces.get_with_ascii(fragment.italic, fragment.bold)?;
            let font_id = if fragment.italic { 1u64 } else { 0u64 };
            let scale = fragment.font_size / f32::from(face.units_per_em());
            let natural = f32::from(face.ascender() - face.descender()) * scale;
            let baseline = origin[1]
                + fragment.position[1]
                + (fragment.size[1] - natural) / 2.
                + f32::from(face.ascender()) * scale;
            let color = color_override.unwrap_or(fragment.color);
            let mut x = origin[0] + fragment.position[0];
            let baseline_px = self.raster.baseline(baseline, aliased);
            let glyph_scale = scale * s;
            let margin_px = fragment.font_size * s;
            for character in fragment.text.chars() {
                let (glyph, raw_adv) = if (character as u32) < 128
                    && let Some(entry) = ascii.entries[character as usize]
                {
                    entry
                } else {
                    let glyph = face
                        .glyph_index(character)
                        .or_else(|| face.glyph_index('\u{fffd}'))
                        .ok_or("Native font has no replacement glyph")?;
                    (glyph, face.glyph_hor_advance(glyph).unwrap_or(0))
                };
                let advance = f32::from(raw_adv) * scale + report.letter_spacing;
                if (x + advance) * s + margin_px >= clip_px[0] && x * s - margin_px <= clip_px[2] {
                    self.emit_glyph(
                        canvas::GlyphDrawArgs {
                            face,
                            font_id,
                            glyph,
                            raster_origin: [x * s, baseline_px],
                            glyph_scale,
                            bold: fragment.bold,
                            italic: fragment.italic,
                            aliased,
                            clip: clip_px,
                            color,
                            overflow_error: "Native font glyph exceeds 8192 outline edges",
                        },
                        outline,
                    )?;
                }
                x += advance;
            }
            if fragment.underline {
                self.push_solid(
                    [
                        origin[0] + fragment.position[0],
                        baseline + fragment.font_size * 0.1,
                        fragment.size[0],
                        (fragment.font_size / 16.).max(1.),
                    ],
                    clip_pt,
                    color,
                );
            }
        }
        Ok(())
    }

    fn emit_shaped_colored(
        &mut self,
        report: &engine_features::UiShapedReport,
        args: canvas::ShapedTextArgs<'_>,
        outline: &mut Outline,
    ) -> Result<(), String> {
        let canvas::ShapedTextArgs {
            face,
            font_id,
            origin,
            clip: clip_pt,
            aliased,
            color_override,
        } = args;
        let Some(clip_px) = clip_xywh_to_x0y0x1y1(self.raster.rect(clip_pt), self.viewport) else {
            return Ok(());
        };
        let s = self.raster.scale;
        for glyph in &report.glyphs {
            self.emit_glyph(
                canvas::GlyphDrawArgs {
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
                    clip: clip_px,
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
            self.push_solid(rect, clip_pt, color_override.unwrap_or(decoration.color));
        }
        Ok(())
    }

    pub(super) fn emit_styled_text_with_scratch(
        &mut self,
        text: &UiTextReport,
        target: TextEmitTarget<'_>,
        faces: &mut EmbeddedFaces,
        outline: &mut Outline,
    ) -> Result<(), String> {
        let TextEmitTarget {
            world,
            id,
            origin,
            clip_pt,
            paint,
        } = target;
        if text.bitmap.is_none() && text.shaped.is_none() && text.fragments.is_empty() {
            return Ok(());
        }
        let mut copies = Vec::new();
        if let Some(paint) = paint {
            let outline_offsets = paint
                .text_outline
                .as_ref()
                .map(|o| o.offsets())
                .unwrap_or_default();
            if let Some(shadow) = &paint.text_shadow
                && shadow.offset != [0; 2]
            {
                for offset in std::iter::once([0, 0]).chain(outline_offsets.iter().copied()) {
                    copies.push((
                        [
                            offset[0] + i32::from(shadow.offset[0]),
                            offset[1] + i32::from(shadow.offset[1]),
                        ],
                        shadow.color,
                    ));
                }
            }
            if let Some(effect) = &paint.text_outline {
                for offset in outline_offsets {
                    copies.push((offset, effect.color));
                }
            }
        }
        if let Some(bitmap) = &text.bitmap {
            for (offset, color) in copies {
                self.emit_bitmap_colored(
                    bitmap,
                    [origin[0] + offset[0] as f32, origin[1] + offset[1] as f32],
                    clip_pt,
                    true,
                    Some(color),
                )?;
            }
            return self.emit_bitmap_colored(bitmap, origin, clip_pt, false, None);
        }
        if let Some(shaped) = &text.shaped {
            let options = world
                .get::<UiText>(id)
                .and_then(|t| t.shaping.as_ref())
                .ok_or("Shaped native text has no font binding")?;
            let packet = world
                .get::<engine_features::UiFont>(&options.font)
                .ok_or("Shaped native font missing")?;
            let bytes = engine_features::decode_font(packet)?;
            let face = Face::parse(&bytes, 0).map_err(|e| e.to_string())?;
            let font_id = canvas::external_font_id(&packet.sha256);
            let aliased = self.raster.aliased(&text.font);
            for (offset, color) in copies {
                self.emit_shaped_colored(
                    shaped,
                    canvas::ShapedTextArgs {
                        face: &face,
                        font_id,
                        origin: [origin[0] + offset[0] as f32, origin[1] + offset[1] as f32],
                        clip: clip_pt,
                        aliased,
                        color_override: Some(color),
                    },
                    outline,
                )?;
            }
            self.emit_shaped_colored(
                shaped,
                canvas::ShapedTextArgs {
                    face: &face,
                    font_id,
                    origin,
                    clip: clip_pt,
                    aliased,
                    color_override: None,
                },
                outline,
            )
        } else {
            for (offset, color) in copies {
                self.emit_text_colored(
                    text,
                    [origin[0] + offset[0] as f32, origin[1] + offset[1] as f32],
                    clip_pt,
                    Some(color),
                    faces,
                    outline,
                )?;
            }
            self.emit_text_colored(text, origin, clip_pt, None, faces, outline)
        }
    }
}

pub(super) struct TextEmitTarget<'a> {
    pub(super) world: &'a EngineWorld,
    pub(super) id: &'a str,
    pub(super) origin: [f32; 2],
    pub(super) clip_pt: [f32; 4],
    pub(super) paint: Option<&'a engine_features::UiPaint>,
}
