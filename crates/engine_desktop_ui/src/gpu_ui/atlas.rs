//! Shelf-packed CPU-side glyph atlas directory for GPU-native UI rendering.

use super::{GPU_UI_ATLAS_DEFAULT_SIZE, GPU_UI_ATLAS_MAX_SIZE, GpuAtlasUpload};
use crate::canvas::{CachedGlyphMask, GlyphCacheKey};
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

const ATLAS_GUTTER: u32 = 1;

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
    pub(super) generation: u64,
    hits: u64,
    misses: u64,
    resets: u64,
    /// A glyph of the current frame is larger than the whole atlas.
    pub(super) rejected: bool,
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

    pub(super) fn admits(&self, mask: &CachedGlyphMask) -> bool {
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
