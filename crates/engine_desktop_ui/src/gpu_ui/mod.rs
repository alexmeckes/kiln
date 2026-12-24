//! GPU-native instanced UI draw-list emitter and shelf-packed cached glyph atlas.
//!
//! Emits compact 96-byte [`GpuUiQuad`] instances (rects, rounded boxes, borders, scissor clips,
//! progress bars, sliders, focus rings, and glyph-atlas quads) directly from resolved `NativeUi`
//! nodes without allocating or rasterizing a full-frame RGBA8 CPU surface.
//!
//! Complex widgets (external UI images, bitmap font atlases, viewport punch-outs, non-rounded
//! clip masks, or integer pixel-grid mode) report [`GpuUiFallbackReason`] so callers can
//! transparently fall back to the existing CPU dirty-rect `NativeUi` rasterizer.

mod atlas;
mod draw;
mod emitter;
mod paint;
#[cfg(test)]
mod tests;

pub use atlas::{GpuAtlasEntry, GpuGlyphAtlas, GpuGlyphAtlasStats};

use crate::UiLayoutReport;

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
