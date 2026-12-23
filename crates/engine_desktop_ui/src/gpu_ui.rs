//! GPU-native instanced UI draw-list emitter and shelf-packed cached glyph atlas.
//!
//! Emits compact 96-byte [`GpuUiQuad`] instances (rects, rounded boxes, borders, scissor clips,
//! progress bars, sliders, focus rings, and glyph-atlas quads) directly from resolved `NativeUi`
//! nodes without allocating or rasterizing a full-frame RGBA8 CPU surface.
//!
//! Complex widgets (external UI images, bitmap font atlases, viewport punch-outs, non-rounded
//! clip masks, or integer pixel-grid mode) report [`GpuUiFallbackReason`] so callers can
//! transparently fall back to the existing CPU dirty-rect `NativeUi` rasterizer.

use super::*;
use canvas::{CachedGlyphMask, EmbeddedFaces, GlyphCacheKey, Outline};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

#[derive(Default)]
struct GlyphKeyHasher(u64);

impl Hasher for GlyphKeyHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(5) ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }
    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.0 = (self.0.rotate_left(5) ^ u64::from(i)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    #[inline]
    fn write_u16(&mut self, i: u16) {
        self.0 = (self.0.rotate_left(5) ^ u64::from(i)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.0 = (self.0.rotate_left(5) ^ u64::from(i)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

type GlyphAtlasMap = HashMap<GlyphCacheKey, GpuAtlasEntry, BuildHasherDefault<GlyphKeyHasher>>;

/// Default width and height (in texels) of the single-channel `R8Unorm` glyph coverage atlas.
pub const GPU_UI_ATLAS_DEFAULT_SIZE: u32 = 1024;
/// Upper bound on glyph atlas edge length (in texels).
pub const GPU_UI_ATLAS_MAX_SIZE: u32 = 2048;
/// Exact tightly packed byte size of one [`GpuUiQuad`] instance in GPU buffers.
pub const GPU_UI_QUAD_BYTES: usize = 96;

/// Solid filled quad (optionally with rounded corners and/or border).
pub const GPU_UI_FLAG_SOLID: u32 = 0;
/// Sample single-channel alpha coverage from the cached glyph atlas (`R8Unorm`).
pub const GPU_UI_FLAG_GLYPH_MASK: u32 = 1 << 0;
/// Hard 0/1 alpha threshold (`cov >= 0.5`) for aliased glyph rendering.
pub const GPU_UI_FLAG_ALIASED: u32 = 1 << 1;
/// Evaluate rounded-rectangle SDF using `corner_radius`.
pub const GPU_UI_FLAG_ROUNDED: u32 = 1 << 2;
/// Render analytical border ring using `border_width` and `border_color`.
pub const GPU_UI_FLAG_BORDER: u32 = 1 << 3;

/// Clip a solid quad to the rounded rectangle in `uv_rect` (`[x, y, width, height]` raster
/// pixels) with radius `corner_radius`.
pub const GPU_UI_FLAG_MASKED: u32 = 1 << 4;
/// Most quads one GPU UI frame draws; a larger frame falls back to the CPU raster.
pub const GPU_UI_MAX_QUADS: usize = 65_536;

const ATLAS_GUTTER: u32 = 1;

/// Compact 96-byte GPU-native UI quad instance.
///
/// Layout matches the WGSL vertex instance attributes in `engine_desktop`'s instanced UI pass
/// with zero padding bytes and deterministic little-endian serialization (no `unsafe`).
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct GpuUiQuad {
    /// Bounding rectangle in raster pixels: `[x, y, width, height]`.
    pub rect: [f32; 4],
    /// Scissor/clip rectangle in raster pixels: `[x0, y0, x1, y1]`.
    pub clip_rect: [f32; 4],
    /// Straight-alpha sRGB fill / glyph tint color `[r, g, b, a]`.
    pub fill_color: [f32; 4],
    /// Straight-alpha sRGB border color `[r, g, b, a]`.
    pub border_color: [f32; 4],
    /// Normalized UV rectangle in the cached glyph atlas: `[u0, v0, u1, v1]`.
    pub uv_rect: [f32; 4],
    /// Rounded-rectangle corner radius in raster pixels.
    pub corner_radius: f32,
    /// Analytical border stroke thickness in raster pixels.
    pub border_width: f32,
    /// Bitmask of `GPU_UI_FLAG_*`.
    pub flags: u32,
    /// Atlas page index (0 = primary glyph coverage atlas).
    pub atlas_page: u32,
}

impl GpuUiQuad {
    #[inline]
    pub fn solid(rect: [f32; 4], clip_rect: [f32; 4], fill_color: [f32; 4]) -> Self {
        Self {
            rect,
            clip_rect,
            fill_color,
            border_color: [0.; 4],
            uv_rect: [0., 0., 1., 1.],
            corner_radius: 0.,
            border_width: 0.,
            flags: GPU_UI_FLAG_SOLID,
            atlas_page: 0,
        }
    }

    #[inline]
    pub fn rounded_box(
        rect: [f32; 4],
        clip_rect: [f32; 4],
        fill_color: [f32; 4],
        border_color: [f32; 4],
        corner_radius: f32,
        border_width: f32,
    ) -> Self {
        let mut flags = GPU_UI_FLAG_SOLID;
        if corner_radius > 0. {
            flags |= GPU_UI_FLAG_ROUNDED;
        }
        if border_width > 0. && border_color[3] > 0. {
            flags |= GPU_UI_FLAG_BORDER;
        }
        Self {
            rect,
            clip_rect,
            fill_color,
            border_color,
            uv_rect: [0., 0., 1., 1.],
            corner_radius: corner_radius.max(0.),
            border_width: border_width.max(0.),
            flags,
            atlas_page: 0,
        }
    }

    #[inline]
    pub fn glyph(
        rect: [f32; 4],
        clip_rect: [f32; 4],
        fill_color: [f32; 4],
        uv_rect: [f32; 4],
        aliased: bool,
    ) -> Self {
        let mut flags = GPU_UI_FLAG_GLYPH_MASK;
        if aliased {
            flags |= GPU_UI_FLAG_ALIASED;
        }
        Self {
            rect,
            clip_rect,
            fill_color,
            border_color: [0.; 4],
            uv_rect,
            corner_radius: 0.,
            border_width: 0.,
            flags,
            atlas_page: 0,
        }
    }

    /// Serialize this quad in canonical little-endian byte order without `unsafe`.
    #[inline]
    pub fn write_le_bytes(&self, out: &mut Vec<u8>) {
        for arr in [
            self.rect,
            self.clip_rect,
            self.fill_color,
            self.border_color,
            self.uv_rect,
        ] {
            for v in arr {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        out.extend_from_slice(&self.corner_radius.to_le_bytes());
        out.extend_from_slice(&self.border_width.to_le_bytes());
        out.extend_from_slice(&self.flags.to_le_bytes());
        out.extend_from_slice(&self.atlas_page.to_le_bytes());
    }
}

/// Serialize a slice of [`GpuUiQuad`] instances into `out`, clearing `out` and reusing its buffer.
pub fn pack_gpu_ui_quads_le(quads: &[GpuUiQuad], out: &mut Vec<u8>) {
    out.clear();
    out.reserve(quads.len() * GPU_UI_QUAD_BYTES);
    for quad in quads {
        quad.write_le_bytes(out);
    }
}

/// Incremental single-channel (`R8Unorm`) glyph sub-rectangle queued for GPU atlas upload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuAtlasUpload {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub alpha_bytes: Vec<u8>,
}

/// Reason a frame opted out of the GPU-native instanced UI pass and fell back to CPU rasterization.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuUiFallbackReason {
    GridFrame,
    CustomImage,
    BitmapFont,
    ViewportPunchout,
    ComplexClipMask,
    /// The frame's glyphs do not fit one atlas, or it has more quads than one draw holds.
    Capacity,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GpuAtlasEntry {
    pub offset_x: i32,
    pub offset_y: i32,
    pub width: u32,
    pub height: u32,
    pub uv_rect: [f32; 4],
    pub empty: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct GpuGlyphAtlasStats {
    pub width: u32,
    pub height: u32,
    pub entries: usize,
    pub hits: u64,
    pub misses: u64,
    pub resets: u64,
    pub generation: u64,
}

/// Shelf-packed CPU-side glyph atlas directory that queues minimal dirty sub-rect uploads
/// for a resident GPU `R8Unorm` texture.
pub struct GpuGlyphAtlas {
    width: u32,
    height: u32,
    cursor_x: u32,
    cursor_y: u32,
    shelf_height: u32,
    entries: GlyphAtlasMap,
    pending_uploads: Vec<GpuAtlasUpload>,
    reset_pending: bool,
    generation: u64,
    hits: u64,
    misses: u64,
    resets: u64,
    /// A glyph of the current frame is larger than the whole atlas.
    rejected: bool,
}

impl Default for GpuGlyphAtlas {
    fn default() -> Self {
        Self::new(GPU_UI_ATLAS_DEFAULT_SIZE, GPU_UI_ATLAS_DEFAULT_SIZE)
    }
}

impl GpuGlyphAtlas {
    pub fn new(width: u32, height: u32) -> Self {
        let width = width.clamp(64, GPU_UI_ATLAS_MAX_SIZE);
        let height = height.clamp(64, GPU_UI_ATLAS_MAX_SIZE);
        Self {
            width,
            height,
            cursor_x: ATLAS_GUTTER,
            cursor_y: ATLAS_GUTTER,
            shelf_height: 0,
            entries: GlyphAtlasMap::default(),
            pending_uploads: Vec::new(),
            reset_pending: true,
            generation: 1,
            hits: 0,
            misses: 0,
            resets: 0,
            rejected: false,
        }
    }

    pub fn size(&self) -> [u32; 2] {
        [self.width, self.height]
    }

    pub fn stats(&self) -> GpuGlyphAtlasStats {
        GpuGlyphAtlasStats {
            width: self.width,
            height: self.height,
            entries: self.entries.len(),
            hits: self.hits,
            misses: self.misses,
            resets: self.resets,
            generation: self.generation,
        }
    }

    pub fn reset(&mut self) {
        self.entries.clear();
        self.pending_uploads.clear();
        self.cursor_x = ATLAS_GUTTER;
        self.cursor_y = ATLAS_GUTTER;
        self.shelf_height = 0;
        self.reset_pending = true;
        self.generation = self.generation.wrapping_add(1);
        self.resets = self.resets.saturating_add(1);
    }

    pub(crate) fn lookup(&mut self, key: &GlyphCacheKey) -> Option<GpuAtlasEntry> {
        if let Some(&entry) = self.entries.get(key) {
            self.hits = self.hits.saturating_add(1);
            Some(entry)
        } else {
            self.misses = self.misses.saturating_add(1);
            None
        }
    }

    fn admits(&self, mask: &CachedGlyphMask) -> bool {
        mask.width + ATLAS_GUTTER * 2 <= self.width && mask.height + ATLAS_GUTTER * 2 <= self.height
    }

    pub(crate) fn insert_mask(
        &mut self,
        key: GlyphCacheKey,
        mask: &CachedGlyphMask,
    ) -> Result<GpuAtlasEntry, String> {
        if mask.width == 0 || mask.height == 0 {
            let entry = GpuAtlasEntry {
                offset_x: 0,
                offset_y: 0,
                width: 0,
                height: 0,
                uv_rect: [0.; 4],
                empty: true,
            };
            self.entries.insert(key, entry);
            return Ok(entry);
        }
        let max_glyph_w = self.width.saturating_sub(ATLAS_GUTTER * 2);
        let max_glyph_h = self.height.saturating_sub(ATLAS_GUTTER * 2);
        if mask.width > max_glyph_w || mask.height > max_glyph_h {
            return Err(format!(
                "Glyph {}x{} exceeds GPU glyph atlas capacity {}x{}",
                mask.width, mask.height, self.width, self.height
            ));
        }

        if self.cursor_x + mask.width + ATLAS_GUTTER > self.width {
            self.cursor_x = ATLAS_GUTTER;
            self.cursor_y = self
                .cursor_y
                .saturating_add(self.shelf_height)
                .saturating_add(ATLAS_GUTTER);
            self.shelf_height = 0;
        }
        if self.cursor_y + mask.height + ATLAS_GUTTER > self.height {
            self.reset();
        }

        let x = self.cursor_x;
        let y = self.cursor_y;
        self.cursor_x = self.cursor_x + mask.width + ATLAS_GUTTER;
        self.shelf_height = self.shelf_height.max(mask.height);

        let inv_w = 1.0 / self.width as f32;
        let inv_h = 1.0 / self.height as f32;
        let uv_rect = [
            x as f32 * inv_w,
            y as f32 * inv_h,
            (x + mask.width) as f32 * inv_w,
            (y + mask.height) as f32 * inv_h,
        ];
        let entry = GpuAtlasEntry {
            offset_x: mask.offset_x,
            offset_y: mask.offset_y,
            width: mask.width,
            height: mask.height,
            uv_rect,
            empty: false,
        };
        self.entries.insert(key, entry);
        self.pending_uploads.push(GpuAtlasUpload {
            x,
            y,
            width: mask.width,
            height: mask.height,
            alpha_bytes: mask.alpha_bytes.clone(),
        });
        Ok(entry)
    }

    pub fn take_pending(&mut self, dst: &mut Vec<GpuAtlasUpload>) -> bool {
        dst.clear();
        dst.append(&mut self.pending_uploads);
        std::mem::take(&mut self.reset_pending)
    }
}

/// Borrowed view of the GPU-native draw list produced for a single UI frame.
#[derive(Debug)]
pub struct GpuUiDrawListView<'a> {
    pub width: u32,
    pub height: u32,
    pub raster_scale: f32,
    pub paint_key: [u8; 32],
    pub changed: bool,
    pub eligible: bool,
    pub fallback_reason: Option<GpuUiFallbackReason>,
    pub quads: &'a [GpuUiQuad],
    pub atlas_uploads: &'a [GpuAtlasUpload],
    pub atlas_reset: bool,
    pub atlas_size: [u32; 2],
    pub layout: &'a UiLayoutReport,
}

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

fn check_gpu_eligibility(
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
        if node.resolved.image.is_some()
            || node
                .paint
                .as_ref()
                .and_then(|p| p.face_image.as_ref())
                .is_some()
        {
            return Some(GpuUiFallbackReason::CustomImage);
        }
        if node.text.bitmap.is_some() {
            return Some(GpuUiFallbackReason::BitmapFont);
        }
        if !node.resolved.clip_masks.is_empty() {
            // Single rounded-rect clip mask aligned to the element itself is handled natively via SDF.
            let supported_rounded = node.resolved.clip_masks.len() == 1
                && matches!(
                    node.resolved.clip_masks[0].shape,
                    engine_features::UiMask::RoundedRect { .. }
                )
                && node.resolved.clip_masks[0].rect == node.resolved.rect
                && node.collection_cells.is_empty()
                && node.text.fragments.is_empty()
                && node.text.shaped.is_none();
            if !supported_rounded {
                return Some(GpuUiFallbackReason::ComplexClipMask);
            }
        }
        for (cell, text) in &node.collection_cells {
            if text.bitmap.is_some() {
                return Some(GpuUiFallbackReason::BitmapFont);
            }
            if let Some(p) = &cell.presentation {
                if p.image.is_some() || p.paint.face_image.is_some() {
                    return Some(GpuUiFallbackReason::CustomImage);
                }
                if p.texts.iter().any(|part| part.text.bitmap.is_some()) {
                    return Some(GpuUiFallbackReason::BitmapFont);
                }
            }
        }
    }
    None
}

struct GpuQuadEmitter<'a> {
    viewport: [u32; 2],
    raster: Raster<'a>,
    atlas: &'a mut GpuGlyphAtlas,
    quads: &'a mut Vec<GpuUiQuad>,
    /// The current element's rounded clip mask, in points: rectangle and radius.
    mask: Option<([f32; 4], f32)>,
}

impl<'a> GpuQuadEmitter<'a> {
    #[inline]
    fn push_solid(&mut self, rect_pt: [f32; 4], clip_pt: [f32; 4], color: [f32; 4]) {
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
    fn push_box(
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

    fn emit_text_colored(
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

    fn emit_styled_text_with_scratch(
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
        if text.shaped.is_none() && text.fragments.is_empty() {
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

struct TextEmitTarget<'a> {
    world: &'a EngineWorld,
    id: &'a str,
    origin: [f32; 2],
    clip_pt: [f32; 4],
    paint: Option<&'a engine_features::UiPaint>,
}

impl NativeUi {
    /// Diagnostics for the GPU-native glyph atlas cache.
    pub fn gpu_atlas_stats(&self) -> GpuGlyphAtlasStats {
        self.gpu_atlas.stats()
    }

    /// Reset the GPU glyph atlas cache (e.g. after a GPU device loss/reconstruction).
    pub fn invalidate_gpu_atlas(&mut self) {
        self.gpu_atlas.reset();
        self.gpu_last_paint_key = None;
    }

    fn refuse_gpu_frame(&mut self, reason: GpuUiFallbackReason) {
        self.gpu_last_fallback = Some(reason);
        self.gpu_scroll_only_eligible = false;
        self.gpu_quads.clear();
        self.gpu_frame_uploads.clear();
        self.gpu_last_paint_key = None;
    }

    /// Resolve UI layout and emit compact [`GpuUiQuad`] instances directly without allocating
    /// or rasterizing a full-frame RGBA8 CPU surface.
    ///
    /// When `eligible` is `false`, `quads` is empty and the caller should invoke
    /// [`Self::render_cpu_fallback_dirty`] to rasterize using the existing CPU dirty-rect path
    /// without re-running layout.
    pub fn emit_gpu_draw_list_cached(
        &mut self,
        world: &EngineWorld,
        width: u32,
        height: u32,
        images: &NativeUiImages,
        projections: &engine_features::UiWorldProjections,
        world_cache_key: Option<u64>,
    ) -> Result<GpuUiDrawListView<'_>, String> {
        let elapsed_ms = self
            .presentation_started
            .elapsed()
            .as_millis()
            .min(9_007_199_254_740_991) as u64;
        let default_options = RasterOptions::default();
        self.emit_gpu_draw_list_inner(
            world,
            RasterTarget {
                size_pt: [width, height],
                scale: 1.0,
                options: &default_options,
            },
            images,
            projections,
            elapsed_ms,
            world_cache_key,
        )
    }

    /// Scaled variant of [`Self::emit_gpu_draw_list_cached`] supporting custom raster scale & options.
    pub fn emit_gpu_draw_list_scaled(
        &mut self,
        world: &EngineWorld,
        target: RasterTarget<'_>,
        images: &NativeUiImages,
        projections: &engine_features::UiWorldProjections,
        world_cache_key: Option<u64>,
    ) -> Result<GpuUiDrawListView<'_>, String> {
        let elapsed_ms = self
            .presentation_started
            .elapsed()
            .as_millis()
            .min(9_007_199_254_740_991) as u64;
        self.emit_gpu_draw_list_inner(
            world,
            target,
            images,
            projections,
            elapsed_ms,
            world_cache_key,
        )
    }

    fn emit_gpu_draw_list_inner(
        &mut self,
        world: &EngineWorld,
        target: RasterTarget<'_>,
        images: &NativeUiImages,
        projections: &engine_features::UiWorldProjections,
        elapsed_ms: u64,
        world_cache_key: Option<u64>,
    ) -> Result<GpuUiDrawListView<'_>, String> {
        let RasterTarget {
            size_pt: [width, height],
            scale: raster_scale,
            options,
        } = target;
        if !raster_scale.is_finite() || raster_scale <= 0. || raster_scale > 16. {
            return Err("Native UI raster scale must be above 0 and at most 16".into());
        }
        if width == 0
            || height == 0
            || width > MAX_DIMENSION
            || height > MAX_DIMENSION
            || width as usize * height as usize > MAX_PIXELS
        {
            return Err("Native UI viewport exceeds 4096 pixels per side or 32 MiB overlay".into());
        }
        let steady_timers_idle = self.released.is_empty()
            && self.frame.layout.popups.is_empty()
            && self.collection_touch.entity.is_none()
            && self.collection_touch.pointer.is_none();
        let [est_rw, est_rh] = [width, height].map(|points| {
            if raster_scale == 1. {
                points
            } else {
                (points as f32 * raster_scale - 1e-3).ceil().max(1.) as u32
            }
        });
        let img_fp = images_fingerprint(images);

        // Zero-UI O(1) fast path.
        if !world.has_component_type::<UiElement>()
            && !world.has_component_type::<UiText>()
            && self.nodes.is_empty()
            && self.drag.feedback.is_none()
            && self.focused.is_none()
            && self.touches.is_empty()
            && self.pending_controls.is_empty()
            && self.pulses.is_empty()
            && steady_timers_idle
            && self.gpu_last_paint_key == Some(self.frame.paint_key)
            && self.frame.width == est_rw
            && self.frame.height == est_rh
            && self.frame.layout.elements.is_empty()
            && self.frame.layout.grid.is_none()
            && self.frame.layout.viewport == [width as f32, height as f32]
            && self
                .painted_raster
                .as_ref()
                .is_some_and(|r| r.0 == raster_scale.to_bits() && r.1 == *options && r.2 == img_fp)
        {
            self.gpu_frame_uploads.clear();
            return Ok(GpuUiDrawListView {
                width: self.frame.width,
                height: self.frame.height,
                raster_scale: self.frame.raster_scale,
                paint_key: self.frame.paint_key,
                changed: false,
                eligible: true,
                fallback_reason: None,
                quads: &self.gpu_quads,
                atlas_uploads: &self.gpu_frame_uploads,
                atlas_reset: false,
                atlas_size: self.gpu_atlas.size(),
                layout: &self.frame.layout,
            });
        }

        // Steady-state O(1) cache hit when world key + interaction + viewport + projections match.
        if let Some(world_key) = world_cache_key
            && steady_timers_idle
            && self.gpu_last_paint_key == Some(self.frame.paint_key)
            && self.gpu_last_fallback.is_none()
            && self.steady_cache.as_ref().is_some_and(|cached| {
                cached.world_key == world_key
                    && cached.interaction_epoch == self.interaction_epoch
                    && cached.size == [width, height]
                    && cached.raster.0 == raster_scale.to_bits()
                    && cached.raster.1 == *options
                    && cached.raster.2 == img_fp
                    && cached.projections == *projections
            })
        {
            self.gpu_frame_uploads.clear();
            return Ok(GpuUiDrawListView {
                width: self.frame.width,
                height: self.frame.height,
                raster_scale: self.frame.raster_scale,
                paint_key: self.frame.paint_key,
                changed: false,
                eligible: true,
                fallback_reason: None,
                quads: &self.gpu_quads,
                atlas_uploads: &self.gpu_frame_uploads,
                atlas_reset: false,
                atlas_size: self.gpu_atlas.size(),
                layout: &self.frame.layout,
            });
        }

        // Scroll-only fast path: when only scroll offsets changed on a steady GPU-eligible HUD
        // (same world_key, viewport, raster options, projections, and non-scroll interactions),
        // update resolved geometry in-place via `UiLayoutCache`'s O(N) scroll fast-path without
        // cloning the full `UiLayoutReport` or rebuilding `BTreeMap<String, Node>`.
        if let Some(world_key) = world_cache_key
            && steady_timers_idle
            && self.gpu_scroll_only_eligible
            && self.gpu_last_paint_key == Some(self.frame.paint_key)
            && self.gpu_last_fallback.is_none()
            && self.steady_cache.as_ref().is_some_and(|cached| {
                cached.world_key == world_key
                    && cached.non_scroll_interaction_epoch == self.non_scroll_interaction_epoch
                    && cached.size == [width, height]
                    && cached.raster.0 == raster_scale.to_bits()
                    && cached.raster.1 == *options
                    && cached.raster.2 == img_fp
                    && cached.projections == *projections
            })
        {
            let request = UiLayoutRequest {
                device: self.device.clone(),
                viewport: [width as f32, height as f32],
                scroll: self.scroll.clone(),
            };
            let report = self.layout_cache.resolve_world_projected_with_key(
                world,
                &request,
                projections,
                world_key,
            )?;
            if report.grid.is_none()
                && report.popups.is_empty()
                && report.elements.len() == self.nodes.len()
                && report.elements.len() == self.frame.layout.elements.len()
            {
                let mut all_matched = true;
                for (id, el) in &report.elements {
                    if let (Some(node), Some(frame_el)) = (
                        self.nodes.get_mut(id),
                        self.frame.layout.elements.get_mut(id),
                    ) {
                        node.resolved.rect = el.rect;
                        node.resolved.clip = el.clip;
                        node.resolved.paint_clip = el.paint_clip;
                        node.resolved.scroll = el.scroll;
                        node.resolved.visible = el.visible;
                        node.resolved.interactive = el.interactive;
                        if !el.clip_masks.is_empty() || !node.resolved.clip_masks.is_empty() {
                            node.resolved.clip_masks.clone_from(&el.clip_masks);
                        }
                        if el.scrollable
                            && let Some(t) = &el.text
                        {
                            node.text.clone_from(t);
                        }

                        frame_el.rect = el.rect;
                        frame_el.clip = el.clip;
                        frame_el.paint_clip = el.paint_clip;
                        frame_el.scroll = el.scroll;
                        frame_el.visible = el.visible;
                        frame_el.interactive = el.interactive;
                        if !el.clip_masks.is_empty() || !frame_el.clip_masks.is_empty() {
                            frame_el.clip_masks.clone_from(&el.clip_masks);
                        }
                        if el.scrollable {
                            frame_el.text.clone_from(&el.text);
                        }
                    } else {
                        all_matched = false;
                        break;
                    }
                }
                if all_matched {
                    self.frame
                        .layout
                        .focus_order
                        .clone_from(&report.focus_order);
                    self.frame
                        .layout
                        .diagnostics
                        .clone_from(&report.diagnostics);
                    self.frame
                        .layout
                        .routing
                        .eligible_controls
                        .clone_from(&report.routing.eligible_controls);
                    self.frame
                        .layout
                        .routing
                        .restorable_controls
                        .clone_from(&report.routing.restorable_controls);
                    for (id, offset) in &mut self.scroll {
                        if let Some(el) = report.elements.get(id) {
                            *offset = el.scroll;
                        }
                    }
                    if let Some(reason) = check_gpu_eligibility(&self.nodes, false) {
                        self.refuse_gpu_frame(reason);
                        return Ok(GpuUiDrawListView {
                            width: est_rw,
                            height: est_rh,
                            raster_scale,
                            paint_key: self.frame.paint_key,
                            changed: true,
                            eligible: false,
                            fallback_reason: Some(reason),
                            quads: &self.gpu_quads,
                            atlas_uploads: &self.gpu_frame_uploads,
                            atlas_reset: false,
                            atlas_size: self.gpu_atlas.size(),
                            layout: &self.frame.layout,
                        });
                    }
                    let effective_options = self
                        .painted_raster
                        .as_ref()
                        .map(|r| r.1.clone())
                        .unwrap_or_else(|| options.clone());
                    if !self.emit_quads_from_nodes(
                        world,
                        [width, height],
                        [est_rw, est_rh],
                        raster_scale,
                        &effective_options,
                    )? {
                        self.refuse_gpu_frame(GpuUiFallbackReason::Capacity);
                        return Ok(GpuUiDrawListView {
                            width: est_rw,
                            height: est_rh,
                            raster_scale,
                            paint_key: self.frame.paint_key,
                            changed: true,
                            eligible: false,
                            fallback_reason: self.gpu_last_fallback,
                            quads: &self.gpu_quads,
                            atlas_uploads: &self.gpu_frame_uploads,
                            atlas_reset: false,
                            atlas_size: self.gpu_atlas.size(),
                            layout: &self.frame.layout,
                        });
                    }
                    self.frame.rgba.truncate(4);
                    let atlas_reset = self.gpu_atlas.take_pending(&mut self.gpu_frame_uploads);
                    self.paint_epoch += 1;
                    let raster_tuple = (raster_scale.to_bits(), effective_options, img_fp);
                    self.frame.paint_key =
                        paint_key(self.paint_epoch, [est_rw, est_rh], &raster_tuple);
                    self.gpu_last_paint_key = Some(self.frame.paint_key);
                    self.last_dirty_rects = None;
                    self.last_dirty_from_key = None;
                    if let Some(cached) = &mut self.steady_cache {
                        cached.interaction_epoch = self.interaction_epoch;
                    }
                    return Ok(GpuUiDrawListView {
                        width: self.frame.width,
                        height: self.frame.height,
                        raster_scale: self.frame.raster_scale,
                        paint_key: self.frame.paint_key,
                        changed: true,
                        eligible: true,
                        fallback_reason: None,
                        quads: &self.gpu_quads,
                        atlas_uploads: &self.gpu_frame_uploads,
                        atlas_reset,
                        atlas_size: self.gpu_atlas.size(),
                        layout: &self.frame.layout,
                    });
                }
            }
        }

        if world_cache_key.is_none() || self.validated_world_key != world_cache_key {
            Self::validate(world)?;
            self.validated_world_key = world_cache_key;
        }
        self.scroll.retain(|id, _| {
            world
                .get::<UiLayout>(id)
                .is_some_and(|layout| layout.overflow == engine_features::UiOverflow::Scroll)
        });
        let request = UiLayoutRequest {
            device: self.device.clone(),
            viewport: [width as f32, height as f32],
            scroll: self.scroll.clone(),
        };
        let mut report = match world_cache_key {
            Some(key) => self
                .layout_cache
                .resolve_world_projected_with_key(world, &request, projections, key)?
                .clone(),
            None => self
                .layout_cache
                .resolve_world_projected(world, &request, projections)?
                .clone(),
        };

        let [width, height] = report
            .grid
            .as_ref()
            .map_or([width, height], |g| g.viewport.map(|v| v as u32));
        let grid_frame = report.grid.is_some();
        let raster_scale = if grid_frame { 1. } else { raster_scale };
        let [raster_width, raster_height] = [width, height].map(|points| {
            if raster_scale == 1. {
                points
            } else {
                (points as f32 * raster_scale - 1e-3).ceil().max(1.) as u32
            }
        });
        if !grid_frame
            && (raster_width > MAX_DIMENSION
                || raster_height > MAX_DIMENSION
                || raster_width as usize * raster_height as usize > MAX_PIXELS)
        {
            return Err("Native UI raster exceeds 4096 pixels per side or 32 MiB overlay".into());
        }

        self.released
            .retain(|id, deadline| *deadline > elapsed_ms && report.elements.contains_key(id));
        self.focus_state.focused = self.focused.clone();
        self.focused = engine_features::ui_focus_transition(
            &report,
            &mut self.focus_state,
            engine_features::UiFocusCommand::Reconcile,
        );
        self.reconcile_popups(&mut report, elapsed_ms);
        self.widgets.reconcile(world, &report);
        self.widgets.project_collections(&mut report);
        self.collection_touch_command(
            &report,
            None,
            engine_features::UiCollectionTouchCommand::Frame { elapsed_ms },
        );
        self.widgets.project_collections(&mut report);
        for (id, element) in &mut report.elements {
            if let Some(view) = &mut element.collection
                && view
                    .cells
                    .first()
                    .is_some_and(|cell| cell.presentation.is_none())
                && let Some(engine_features::UiWidget {
                    control: engine_features::UiWidgetKind::Collection { collection },
                    ..
                }) = world.get::<engine_features::UiWidget>(id)
                && collection.presentation.is_some()
            {
                engine_features::present_world_ui_collection(world, id, collection, view)?;
            }
        }
        self.widgets.pointer_move(self.pointer, &report);
        self.drag.synchronize(&report, world.tick());
        self.drag.flush(&report);
        self.drag
            .command(&report, engine_features::UiDragCommand::Reconcile);
        if self.world_projections != *projections {
            self.world_projections.clone_from(projections);
        }
        for (id, offset) in &mut self.scroll {
            if let Some(node) = report.elements.get(id) {
                *offset = node.scroll;
            }
        }
        let nodes = self.build_render_nodes(world, &report, images, elapsed_ms)?;
        let eligible = |id: &String| {
            nodes.get(id).is_some_and(|node| {
                node.resolved.interactive
                    && self.nodes.get(id).is_some_and(|old| {
                        old.control == node.control
                            && old.ui.action == node.ui.action
                            && old.lifetime == node.lifetime
                            && old.resolved.drag_source.as_ref().map(|v| &v.source)
                                == node.resolved.drag_source.as_ref().map(|v| &v.source)
                    })
            })
        };
        self.touches.retain(|_, (id, _)| eligible(id));
        self.pending_controls.retain(|id, _| eligible(id));
        self.pulses.retain(&eligible);
        if self.pointer_owner.as_ref().is_some_and(|id| !eligible(id)) {
            self.pointer_owner = None;
        }
        if self.key_owner.as_ref().is_some_and(|(_, id)| !eligible(id)) {
            self.key_owner = None;
        }

        let fallback_reason = check_gpu_eligibility(&nodes, grid_frame);
        self.gpu_last_fallback = None;
        if let Some(reason) = fallback_reason {
            self.refuse_gpu_frame(reason);
            return Ok(GpuUiDrawListView {
                width: raster_width,
                height: raster_height,
                raster_scale,
                paint_key: self.frame.paint_key,
                changed: true,
                eligible: false,
                fallback_reason: Some(reason),
                quads: &self.gpu_quads,
                atlas_uploads: &self.gpu_frame_uploads,
                atlas_reset: false,
                atlas_size: self.gpu_atlas.size(),
                layout: &self.frame.layout,
            });
        }

        let scale_bits = raster_scale.to_bits();
        let effective_snap = options.snap && !grid_frame;
        let raster_unchanged = self.painted_raster.as_ref().is_some_and(|r| {
            r.0 == scale_bits
                && r.1.snap == effective_snap
                && r.1.aliased_fonts == options.aliased_fonts
                && r.1.nearest_images == options.nearest_images
                && r.2 == img_fp
        });
        let changed = self.gpu_last_paint_key != Some(self.frame.paint_key)
            || self.nodes != nodes
            || self.frame.width != raster_width
            || self.frame.height != raster_height
            || !raster_unchanged
            || self.painted_focus != self.focused
            || self.painted_drag != self.drag.feedback;

        let previous_nodes = std::mem::replace(&mut self.nodes, nodes);
        let previous_layout = std::mem::replace(&mut self.frame.layout, report);
        self.gpu_scroll_only_eligible = !grid_frame
            && self.frame.layout.popups.is_empty()
            && self.drag.feedback.is_none()
            && self.focused.is_none()
            && self.touches.is_empty()
            && self.pending_controls.is_empty()
            && self.pulses.is_empty()
            && self.pointer_owner.is_none()
            && self.key_owner.is_none()
            && self.nodes.values().all(|n| {
                n.resolved.visual.is_none()
                    && n.resolved.widget.is_none()
                    && n.resolved.collection.is_none()
                    && n.resolved.drag_source.is_none()
            });

        let mut atlas_reset = false;
        if changed {
            let effective_options = RasterOptions {
                snap: effective_snap,
                ..options.clone()
            };
            let raster_tuple = (scale_bits, effective_options, img_fp);
            if !self.emit_quads_from_nodes(
                world,
                [width, height],
                [raster_width, raster_height],
                raster_scale,
                &raster_tuple.1,
            )? {
                // The CPU raster diffs against the frame it painted last.
                self.nodes = previous_nodes;
                self.frame.layout = previous_layout;
                self.refuse_gpu_frame(GpuUiFallbackReason::Capacity);
                return Ok(GpuUiDrawListView {
                    width: raster_width,
                    height: raster_height,
                    raster_scale,
                    paint_key: self.frame.paint_key,
                    changed: true,
                    eligible: false,
                    fallback_reason: self.gpu_last_fallback,
                    quads: &self.gpu_quads,
                    atlas_uploads: &self.gpu_frame_uploads,
                    atlas_reset: false,
                    atlas_size: self.gpu_atlas.size(),
                    layout: &self.frame.layout,
                });
            }
            // The CPU pixels are now out of date: the next CPU frame repaints all of them.
            self.frame.rgba.truncate(4);
            atlas_reset = self.gpu_atlas.take_pending(&mut self.gpu_frame_uploads);

            self.painted_drag = self.drag.feedback.clone();
            self.frame.bitmap_text = false;
            self.frame.width = raster_width;
            self.frame.height = raster_height;
            self.frame.raster_scale = raster_scale;
            self.painted_focus = self.focused.clone();
            self.paint_epoch += 1;
            self.frame.paint_key = paint_key(
                self.paint_epoch,
                [raster_width, raster_height],
                &raster_tuple,
            );
            self.painted_raster = Some(raster_tuple);
            self.gpu_last_paint_key = Some(self.frame.paint_key);
            // CPU backing buffer was not updated for this GPU-native frame.
            self.last_dirty_rects = None;
            self.last_dirty_from_key = None;
        } else {
            self.gpu_frame_uploads.clear();
        }

        if let Some(world_key) = world_cache_key {
            if let Some(cached) = &mut self.steady_cache {
                cached.world_key = world_key;
                cached.interaction_epoch = self.interaction_epoch;
                cached.non_scroll_interaction_epoch = self.non_scroll_interaction_epoch;
                cached.size = [width, height];
                cached.raster.0 = scale_bits;
                if cached.raster.1 != *options {
                    cached.raster.1.clone_from(options);
                }
                cached.raster.2 = img_fp;
                if cached.projections != *projections {
                    cached.projections.clone_from(projections);
                }
            } else {
                self.steady_cache = Some(SteadyRenderKey {
                    world_key,
                    interaction_epoch: self.interaction_epoch,
                    non_scroll_interaction_epoch: self.non_scroll_interaction_epoch,
                    size: [width, height],
                    raster: (scale_bits, options.clone(), img_fp),
                    projections: projections.clone(),
                });
            }
        } else {
            self.steady_cache = None;
        }

        Ok(GpuUiDrawListView {
            width: self.frame.width,
            height: self.frame.height,
            raster_scale: self.frame.raster_scale,
            paint_key: self.frame.paint_key,
            changed,
            eligible: true,
            fallback_reason: None,
            quads: &self.gpu_quads,
            atlas_uploads: &self.gpu_frame_uploads,
            atlas_reset,
            atlas_size: self.gpu_atlas.size(),
            layout: &self.frame.layout,
        })
    }

    /// Emit the whole frame against one atlas generation. `false` when it cannot be drawn in one
    /// GPU pass: a glyph larger than the atlas, more glyphs than it holds, or too many quads.
    fn emit_quads_from_nodes(
        &mut self,
        world: &EngineWorld,
        size: [u32; 2],
        raster_size: [u32; 2],
        raster_scale: f32,
        options: &RasterOptions,
    ) -> Result<bool, String> {
        for retry in [false, true] {
            if retry {
                // The atlas filled up part-way, so earlier quads point at replaced glyphs.
                self.gpu_atlas.reset();
            }
            let generation = self.gpu_atlas.generation;
            self.gpu_atlas.rejected = false;
            self.gpu_quads.clear();
            self.emit_quads_once(world, size, raster_size, raster_scale, options)?;
            if self.gpu_atlas.rejected || self.gpu_quads.len() > GPU_UI_MAX_QUADS {
                return Ok(false);
            }
            if self.gpu_atlas.generation == generation {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn emit_quads_once(
        &mut self,
        world: &EngineWorld,
        [width, height]: [u32; 2],
        [raster_width, raster_height]: [u32; 2],
        raster_scale: f32,
        options: &RasterOptions,
    ) -> Result<(), String> {
        enum PaintOrder<'a> {
            Direct(std::collections::btree_map::Iter<'a, String, Node>),
            Sorted(std::vec::IntoIter<(&'a String, &'a Node)>),
        }
        impl<'a> Iterator for PaintOrder<'a> {
            type Item = (&'a String, &'a Node);
            fn next(&mut self) -> Option<Self::Item> {
                match self {
                    Self::Direct(iter) => iter.next(),
                    Self::Sorted(iter) => iter.next(),
                }
            }
        }
        let uniform_z = self.nodes.values().next().is_none_or(|first| {
            self.nodes
                .values()
                .all(|n| n.resolved.z_index == first.resolved.z_index)
        });
        let ordered = if uniform_z {
            PaintOrder::Direct(self.nodes.iter())
        } else {
            let mut vec: Vec<_> = self.nodes.iter().collect();
            vec.sort_by_key(|(id, node)| (node.resolved.z_index, *id));
            PaintOrder::Sorted(vec.into_iter())
        };

        let raster = Raster {
            scale: raster_scale,
            options,
        };
        let mut emitter = GpuQuadEmitter {
            viewport: [raster_width, raster_height],
            raster,
            atlas: &mut self.gpu_atlas,
            quads: &mut self.gpu_quads,
            mask: None,
        };

        canvas::with_text_scratch(|faces, outline| {
            for (id, node) in ordered {
                if !node.resolved.visible {
                    continue;
                }
                let inherited = stylized::inherited_offset(node, &self.nodes);
                let base_rect = stylized::face_rect(node.resolved.rect, None, inherited);
                let face_rect =
                    stylized::face_rect(node.resolved.rect, node.paint.as_ref(), inherited);
                let paint_clip = node.resolved.paint_clip.unwrap_or(node.resolved.clip);
                if face_rect[2] <= 0. || face_rect[3] <= 0. {
                    continue;
                }
                let corner_radius = node
                    .resolved
                    .clip_masks
                    .first()
                    .map_or(0.0, |mask| match mask.shape {
                        engine_features::UiMask::RoundedRect { radius } => radius,
                        _ => 0.0,
                    });
                let (border_width, border_color) = if let Some(paint) = &node.paint {
                    (
                        paint
                            .border_width
                            .unwrap()
                            .min(face_rect[2] / 2.)
                            .min(face_rect[3] / 2.),
                        paint.border_color.unwrap(),
                    )
                } else {
                    (0.0, [0.; 4])
                };
                emitter.mask = (corner_radius > 0.).then_some((node.resolved.rect, corner_radius));
                emitter.push_box(
                    face_rect,
                    paint_clip,
                    node.ui.background,
                    [0.; 4],
                    corner_radius,
                    0.,
                );

                if let Some(progress) = &node.resolved.progress {
                    let [x, y, w, h] = progress.rect;
                    emitter.push_solid(
                        [node.resolved.rect[0] + x, node.resolved.rect[1] + y, w, h],
                        node.resolved.clip,
                        progress.color,
                    );
                }
                // Over the background and the progress bar, as the CPU raster paints it.
                emitter.push_box(
                    face_rect,
                    paint_clip,
                    [0.; 4],
                    border_color,
                    corner_radius,
                    border_width,
                );

                let own_offset = node
                    .paint
                    .as_ref()
                    .and_then(|p| p.face_offset)
                    .unwrap_or([0.; 2]);
                let origin = [base_rect[0] + own_offset[0], base_rect[1] + own_offset[1]];

                for (cell, text) in &node.collection_cells {
                    let r = [
                        origin[0] + cell.rect[0],
                        origin[1] + cell.rect[1],
                        cell.rect[2],
                        cell.rect[3],
                    ];
                    let c = node.resolved.clip;
                    let left = r[0].max(c[0]);
                    let top = r[1].max(c[1]);
                    let clip = [
                        left,
                        top,
                        (r[0] + r[2]).min(c[0] + c[2]).max(left) - left,
                        (r[1] + r[3]).min(c[1] + c[3]).max(top) - top,
                    ];
                    if let Some(p) = &cell.presentation {
                        let tint = |mut color: [f32; 4]| {
                            color[3] *= p.opacity;
                            color
                        };
                        let face = stylized::face_rect(r, Some(&p.paint), [0.; 2]);
                        let clip = paint_clip;
                        if face[2] <= 0. || face[3] <= 0. {
                            continue;
                        }
                        let b = p
                            .paint
                            .border_width
                            .unwrap()
                            .min(face[2] * 0.5)
                            .min(face[3] * 0.5);
                        emitter.push_box(
                            face,
                            clip,
                            tint(p.paint.background.unwrap()),
                            tint(p.paint.border_color.unwrap()),
                            0.0,
                            b,
                        );
                        let offset = p.paint.face_offset.unwrap_or([0.; 2]);
                        let content = [r[0] + offset[0], r[1] + offset[1], r[2], r[3]];
                        for part in &p.texts {
                            let mut part_text = part.text.clone();
                            for f in &mut part_text.fragments {
                                f.color[3] *= p.opacity;
                            }
                            if let Some(s) = &mut part_text.shaped {
                                for g in &mut s.glyphs {
                                    g.color[3] *= p.opacity;
                                }
                                for d in &mut s.decorations {
                                    d.color[3] *= p.opacity;
                                }
                            }
                            emitter.emit_styled_text_with_scratch(
                                &part_text,
                                TextEmitTarget {
                                    world,
                                    id,
                                    origin: [content[0] + part.rect[0], content[1] + part.rect[1]],
                                    clip_pt: clip,
                                    paint: Some(&p.paint),
                                },
                                faces,
                                outline,
                            )?;
                        }
                        continue;
                    }
                    if cell.selected {
                        emitter.push_solid(r, clip, [0.16, 0.36, 0.52, 1.]);
                    }
                    if cell.focused {
                        emitter.push_solid([r[0], r[1], r[2], 1.], clip, ui_accent());
                    }
                    emitter.emit_styled_text_with_scratch(
                        text,
                        TextEmitTarget {
                            world,
                            id,
                            origin: [r[0], r[1]],
                            clip_pt: clip,
                            paint: node.paint.as_ref(),
                        },
                        faces,
                        outline,
                    )?;
                }

                if self.focused.as_ref() == Some(id) {
                    if let Some(option) = node.option {
                        let row_height = node.text.size[1] / node.text.line_count.max(1) as f32;
                        emitter.push_solid(
                            [
                                origin[0],
                                origin[1] + option as f32 * row_height,
                                node.resolved.rect[2],
                                row_height,
                            ],
                            node.resolved.clip,
                            [0.3, 0.8, 1., 0.15],
                        );
                    }
                    if let Some((cursor, anchor)) = node.selection {
                        let caret = caret_position_with_faces(&node.text, cursor, faces)?;
                        let other = caret_position_with_faces(&node.text, anchor, faces)?;
                        if caret[1] == other[1] && cursor != anchor {
                            emitter.push_solid(
                                [
                                    origin[0] + caret[0].min(other[0]),
                                    origin[1] + caret[1],
                                    (caret[0] - other[0]).abs(),
                                    caret[2],
                                ],
                                node.resolved.clip,
                                [0.3, 0.8, 1., 0.3],
                            );
                        }
                        emitter.push_solid(
                            [origin[0] + caret[0], origin[1] + caret[1], 1., caret[2]],
                            node.resolved.clip,
                            ui_accent(),
                        );
                    }
                }

                emitter.emit_styled_text_with_scratch(
                    &node.text,
                    TextEmitTarget {
                        world,
                        id,
                        origin,
                        clip_pt: paint_clip,
                        paint: node.paint.as_ref(),
                    },
                    faces,
                    outline,
                )?;

                if let Some(engine_features::UiValue::Number(value)) = self.widgets.value(id)
                    && let Some(UiWidget {
                        control: engine_features::UiWidgetKind::Slider { min, max, .. },
                        ..
                    }) = world.get::<UiWidget>(id)
                {
                    let [x, y, w, h] = node.resolved.rect;
                    emitter.push_solid(
                        [x, y + h - 5., w, 4.],
                        node.resolved.clip,
                        [0.2, 0.2, 0.2, 1.],
                    );
                    emitter.push_solid(
                        [x, y + h - 5., w * ((value - min) / (max - min)) as f32, 4.],
                        node.resolved.clip,
                        ui_accent(),
                    );
                }

                if self.focused.as_ref() == Some(id) && node.paint.is_none() {
                    emitter.push_box(
                        node.resolved.rect,
                        node.resolved.clip,
                        [0.; 4],
                        [0.3, 0.8, 1., 1.],
                        0.0,
                        2.0,
                    );
                }
            }

            emitter.mask = None;
            if let Some(feedback) = &self.drag.feedback {
                let clip = [0., 0., width as f32, height as f32];
                if let Some(target) = &feedback.target {
                    emitter.push_solid(target.marker, clip, [0.2, 0.9, 0.6, 0.6]);
                }
                emitter.push_solid(feedback.ghost, clip, [0.06, 0.1, 0.16, 0.95]);
                let text =
                    measure_ui_text(&UiText::default(), &feedback.caption, 14., [1.; 4], 232.)?;
                emitter.emit_text_colored(
                    &text,
                    [feedback.ghost[0] + 4., feedback.ghost[1] + 4.],
                    feedback.ghost,
                    None,
                    faces,
                    outline,
                )?;
            }

            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::EngineBuilder;
    use engine_features::{FeaturesPlugin, UI, UI_LAYOUT, UI_MASK, UI_PROGRESS, UI_TEXT};
    use serde_json::json;

    #[test]
    fn gpu_ui_quad_layout_and_glyph_atlas_packing_caching_and_reset() {
        assert_eq!(std::mem::size_of::<GpuUiQuad>(), GPU_UI_QUAD_BYTES);
        let q = GpuUiQuad::rounded_box(
            [10., 20., 200., 60.],
            [0., 0., 1920., 1080.],
            [0.1, 0.2, 0.3, 0.9],
            [0.8, 0.9, 1.0, 1.0],
            8.0,
            2.0,
        );
        assert_eq!(q.flags, GPU_UI_FLAG_ROUNDED | GPU_UI_FLAG_BORDER);
        let mut packed = Vec::new();
        pack_gpu_ui_quads_le(&[q, q], &mut packed);
        assert_eq!(packed.len(), GPU_UI_QUAD_BYTES * 2);

        // Shelf packing, non-overlapping UVs, cache hit reuse, and reset on overflow.
        let mut atlas = GpuGlyphAtlas::new(64, 64);
        let mut uploads = Vec::new();
        let mut uv_rects = Vec::new();
        for gid in 0u16..10 {
            let key = GlyphCacheKey {
                font_id: 0,
                glyph_id: gid,
                scale_bits: 1.0f32.to_bits(),
                bold: false,
                italic: false,
                aliased: false,
                sub_x: 0,
                sub_y: 0,
            };
            let mask = CachedGlyphMask {
                offset_x: 0,
                offset_y: -12,
                width: 12,
                height: 12,
                alpha_bytes: vec![200u8; 12 * 12],
            };
            let entry = atlas.insert_mask(key, &mask).unwrap();
            assert!(!entry.empty);
            assert!(entry.uv_rect[2] > entry.uv_rect[0]);
            assert!(entry.uv_rect[3] > entry.uv_rect[1]);
            for prev in &uv_rects {
                let p: &[f32; 4] = prev;
                let overlaps = entry.uv_rect[0] < p[2]
                    && p[0] < entry.uv_rect[2]
                    && entry.uv_rect[1] < p[3]
                    && p[1] < entry.uv_rect[3];
                assert!(!overlaps, "packed glyph UVs must not overlap");
            }
            uv_rects.push(entry.uv_rect);
        }
        let was_reset = atlas.take_pending(&mut uploads);
        assert!(was_reset);
        assert_eq!(uploads.len(), 10);

        // Repeat lookups hit cache with zero pending uploads.
        for gid in 0u16..10 {
            let key = GlyphCacheKey {
                font_id: 0,
                glyph_id: gid,
                scale_bits: 1.0f32.to_bits(),
                bold: false,
                italic: false,
                aliased: false,
                sub_x: 0,
                sub_y: 0,
            };
            assert!(atlas.lookup(&key).is_some());
        }
        let reset2 = atlas.take_pending(&mut uploads);
        assert!(!reset2);
        assert!(uploads.is_empty());
        assert_eq!(atlas.stats().hits, 10);

        // Force shelf overflow -> atlas resets cleanly.
        let resets_before = atlas.stats().resets;
        for gid in 10u16..40 {
            let key = GlyphCacheKey {
                font_id: 0,
                glyph_id: gid,
                scale_bits: 1.0f32.to_bits(),
                bold: false,
                italic: false,
                aliased: false,
                sub_x: 0,
                sub_y: 0,
            };
            let mask = CachedGlyphMask {
                offset_x: 0,
                offset_y: -12,
                width: 14,
                height: 14,
                alpha_bytes: vec![180u8; 14 * 14],
            };
            atlas.insert_mask(key, &mask).unwrap();
        }
        assert!(atlas.stats().resets > resets_before);
    }

    #[test]
    fn gpu_ui_emitter_quad_parity_scrolling_zero_atlas_uploads_and_fallback_detection() {
        let id = |n: u32| format!("e5000000-0000-4000-8000-{n:012x}");
        let mut entities = serde_json::Map::new();
        entities.insert(
            id(1),
            json!({
                "label": "RoundedBadge",
                "parent": null,
                "components": {
                    UI: {
                        "kind": "panel",
                        "text": "",
                        "rect": [16, 16, 220, 48],
                        "background": [0.1, 0.2, 0.35, 0.9]
                    },
                    UI_MASK: { "kind": "rounded_rect", "radius": 8.0 },
                    UI_PROGRESS: {
                        "value": 65.0,
                        "min": 0.0,
                        "max": 100.0,
                        "color": [0.2, 0.85, 0.4, 1.0]
                    }
                }
            }),
        );
        entities.insert(
            id(2),
            json!({
                "label": "ScrollContainer",
                "parent": null,
                "components": {
                    UI: {
                        "kind": "panel",
                        "text": "",
                        "rect": [16, 80, 400, 120],
                        "background": [0.05, 0.08, 0.12, 0.85]
                    },
                    UI_LAYOUT: {
                        "direction": "column",
                        "width": {"kind": "px", "value": 400.0},
                        "height": {"kind": "px", "value": 120.0},
                        "padding": [6.0, 6.0, 6.0, 6.0],
                        "gap": 4.0,
                        "overflow": "scroll",
                        "align": "stretch"
                    }
                }
            }),
        );
        for row in 0u32..16 {
            entities.insert(
                id(10 + row),
                json!({
                    "label": format!("Row{row}"),
                    "parent": null,
                    "components": {
                        UI: {
                            "kind": "panel",
                            "text": format!("Item {row:02} HP 100"),
                            "rect": [0, 0, 380, 28],
                            "background": [0.12, 0.16, 0.24, 0.9],
                            "font_size": 14.0
                        },
                        UI_LAYOUT: {
                            "parent": id(2),
                            "order": row as i32,
                            "height": {"kind": "px", "value": 28.0},
                            "padding": [4.0, 8.0, 4.0, 8.0]
                        },
                        UI_TEXT: {}
                    }
                }),
            );
        }

        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        let engine = builder
            .build(
                serde_json::from_value(json!({
                    "schema_version": 1,
                    "id": id(0),
                    "label": "GPU UI Emitter Parity",
                    "entities": entities
                }))
                .unwrap(),
                1,
            )
            .unwrap();

        let images = NativeUiImages::new();
        let projections = BTreeMap::new();
        let mut ui = NativeUi::new();

        // 1) Initial 4K GPU draw list emission populates glyph atlas and emits rounded/progress/text quads.
        let view1 = ui
            .emit_gpu_draw_list_cached(engine.world(), 3840, 2160, &images, &projections, Some(1))
            .unwrap();
        assert!(view1.eligible);
        assert_eq!(view1.fallback_reason, None);
        assert!(view1.changed);
        assert!(!view1.quads.is_empty());
        assert!(!view1.atlas_uploads.is_empty());
        assert!(
            view1
                .quads
                .iter()
                .any(|q| (q.flags & GPU_UI_FLAG_ROUNDED) != 0 && q.corner_radius == 8.0),
            "expected rounded-rect SDF quad"
        );
        assert!(
            view1
                .quads
                .iter()
                .any(|q| (q.flags & GPU_UI_FLAG_GLYPH_MASK) != 0),
            "expected glyph atlas quads"
        );
        // Zero 33 MiB CPU RGBA buffer allocation!
        assert_eq!(ui.frame.rgba.len(), 4);

        // 2) Steady-state re-emit: changed == false, 0 atlas uploads.
        let view2 = ui
            .emit_gpu_draw_list_cached(engine.world(), 3840, 2160, &images, &projections, Some(1))
            .unwrap();
        assert!(view2.eligible);
        assert!(!view2.changed);
        assert!(view2.atlas_uploads.is_empty());

        // 3) Scroll the list repeatedly -> quads update cleanly, offscreen items clipped,
        //    and after warming digits, steady-state scrolling triggers 0 atlas uploads!
        ui.pointer_move([100., 120.]);
        assert!(ui.scroll([0., 60.]));
        let _ = ui
            .emit_gpu_draw_list_cached(engine.world(), 3840, 2160, &images, &projections, Some(1))
            .unwrap();
        assert!(ui.scroll([0., 60.]));
        let _ = ui
            .emit_gpu_draw_list_cached(engine.world(), 3840, 2160, &images, &projections, Some(1))
            .unwrap();
        // Scroll back to already-seen rows -> 0 atlas uploads!
        assert!(ui.scroll([0., -30.]));
        let view_scroll = ui
            .emit_gpu_draw_list_cached(engine.world(), 3840, 2160, &images, &projections, Some(1))
            .unwrap();
        assert!(view_scroll.eligible);
        assert!(view_scroll.changed);
        assert!(
            view_scroll.atlas_uploads.is_empty(),
            "scrolling over cached glyphs must upload 0 atlas glyphs"
        );
        assert_eq!(ui.frame.rgba.len(), 4);

        // 4) Non-rounded (ellipse) mask cleanly reports ComplexClipMask fallback and CPU path works.
        let mut builder2 = EngineBuilder::new();
        builder2.add_plugin(FeaturesPlugin).unwrap();
        let fallback_engine = builder2
            .build(
                serde_json::from_value(json!({
                    "schema_version": 1,
                    "id": id(0),
                    "label": "CPU Fallback Fixture",
                    "entities": {
                        id(1): {
                            "label": "EllipsePanel",
                            "parent": null,
                            "components": {
                                UI: {
                                    "kind": "panel",
                                    "text": "",
                                    "rect": [10, 10, 64, 64],
                                    "background": [1.0, 0.0, 0.0, 1.0]
                                },
                                UI_MASK: { "kind": "ellipse" }
                            }
                        }
                    }
                }))
                .unwrap(),
                1,
            )
            .unwrap();
        let fb = ui
            .emit_gpu_draw_list_cached(
                fallback_engine.world(),
                128,
                128,
                &images,
                &projections,
                Some(2),
            )
            .unwrap();
        assert!(!fb.eligible);
        assert_eq!(
            fb.fallback_reason,
            Some(GpuUiFallbackReason::ComplexClipMask)
        );
        let cpu_frame = ui
            .render_with_images(fallback_engine.world(), 128, 128, &images)
            .unwrap();
        assert_eq!(cpu_frame.rgba.len(), 128 * 128 * 4);
        // Center of ellipse is opaque red.
        let center = ((42 * 128 + 42) * 4) as usize;
        assert_eq!(&cpu_frame.rgba[center..center + 4], &[255, 0, 0, 255]);
    }

    fn text_engine(text: &str, font_size: f32) -> engine_core::Engine {
        let id = |n: u32| format!("f5600000-0000-4000-8000-{n:012x}");
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder
            .build(
                serde_json::from_value(json!({
                    "schema_version": 1, "id": id(0), "label": "Text", "entities": {
                        id(1): {"label": "Text", "parent": null, "components": {
                            UI: {"kind": "panel", "text": text, "rect": [0, 0, 600, 100],
                                "background": [0.1, 0.1, 0.1, 1.0], "font_size": font_size},
                            UI_TEXT: {}
                        }}
                    }
                }))
                .unwrap(),
                1,
            )
            .unwrap()
    }

    #[test]
    fn a_full_glyph_atlas_restarts_the_frame_and_an_impossible_one_uses_the_cpu() {
        let images = NativeUiImages::new();
        let none = BTreeMap::new();
        let first = text_engine("ABCDEFGH", 20.);
        let second = text_engine("AijklmnopqB", 20.);
        let mut ui = NativeUi::new();
        ui.gpu_atlas = GpuGlyphAtlas::new(64, 64);
        let view = ui
            .emit_gpu_draw_list_cached(first.world(), 640, 120, &images, &none, Some(1))
            .unwrap();
        assert!(view.eligible);

        // The second text overflows what the first left: every glyph it draws is uploaded again.
        let view = ui
            .emit_gpu_draw_list_cached(second.world(), 640, 120, &images, &none, Some(2))
            .unwrap();
        assert!(view.eligible && view.atlas_reset);
        let glyphs: Vec<_> = view
            .quads
            .iter()
            .filter(|quad| quad.flags & GPU_UI_FLAG_GLYPH_MASK != 0)
            .collect();
        assert_eq!(glyphs.len(), 11);
        for glyph in glyphs {
            let at = [glyph.uv_rect[0] * 64., glyph.uv_rect[1] * 64.];
            assert!(
                view.atlas_uploads
                    .iter()
                    .any(|upload| [upload.x as f32, upload.y as f32] == at),
                "glyph at {at:?} was replaced"
            );
        }

        // Too many glyphs for one atlas: the CPU paints the frame instead.
        let crowded = text_engine("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnop", 20.);
        let view = ui
            .emit_gpu_draw_list_cached(crowded.world(), 640, 120, &images, &none, Some(3))
            .unwrap();
        assert!(!view.eligible);
        assert_eq!(view.fallback_reason, Some(GpuUiFallbackReason::Capacity));
        let expected = NativeUi::new()
            .render_with_images(crowded.world(), 640, 120, &images)
            .unwrap()
            .rgba
            .clone();
        let painted = ui
            .render_with_images(crowded.world(), 640, 120, &images)
            .unwrap();
        assert_eq!(painted.rgba, expected);

        // A single glyph larger than the atlas is refused too, not an error.
        let large = text_engine("W", 96.);
        let view = ui
            .emit_gpu_draw_list_cached(large.world(), 640, 120, &images, &none, Some(4))
            .unwrap();
        assert_eq!(view.fallback_reason, Some(GpuUiFallbackReason::Capacity));
    }
}
