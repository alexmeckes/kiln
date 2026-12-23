//! Glyph outline flattening, alpha-mask rasterization, LRU glyph cache, and embedded faces.
use super::*;

pub(super) type OutlineScratch = (Vec<f32>, Vec<(f32, i32)>, Vec<([f32; 2], [f32; 2])>);

pub(crate) const GLYPH_CACHE_MAX_ENTRIES: usize = 1024;
pub(crate) const GLYPH_CACHE_MAX_BYTES: usize = 2 * 1024 * 1024;
pub(super) const GLYPH_CACHE_MAX_SINGLE_BYTES: usize = GLYPH_CACHE_MAX_BYTES / 4;
const SUBPIXEL_BINS: u8 = 4;
pub(super) const EMBEDDED_REGULAR_FONT_ID: u64 = 0;
pub(super) const EMBEDDED_ITALIC_FONT_ID: u64 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct GlyphCacheKey {
    pub(crate) font_id: u64,
    pub(crate) glyph_id: u16,
    pub(crate) scale_bits: u32,
    pub(crate) bold: bool,
    pub(crate) italic: bool,
    pub(crate) aliased: bool,
    pub(crate) sub_x: u8,
    pub(crate) sub_y: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CachedGlyphMask {
    pub(crate) offset_x: i32,
    pub(crate) offset_y: i32,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) alpha_bytes: Vec<u8>,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GlyphCacheStats {
    pub(crate) entries: usize,
    pub(crate) bytes: usize,
    pub(crate) hits: u64,
    pub(crate) misses: u64,
    pub(crate) evictions: u64,
}

struct GlyphCacheEntry {
    mask: CachedGlyphMask,
    last_used: u64,
}

pub(crate) struct GlyphCache {
    entries: std::collections::HashMap<GlyphCacheKey, GlyphCacheEntry>,
    bytes: usize,
    stamp: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
    max_entries: usize,
    max_bytes: usize,
}

impl Default for GlyphCache {
    fn default() -> Self {
        Self::with_limits(GLYPH_CACHE_MAX_ENTRIES, GLYPH_CACHE_MAX_BYTES)
    }
}

impl GlyphCache {
    pub(crate) fn with_limits(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: std::collections::HashMap::new(),
            bytes: 0,
            stamp: 0,
            hits: 0,
            misses: 0,
            evictions: 0,
            max_entries,
            max_bytes,
        }
    }

    fn next_stamp(&mut self) -> u64 {
        self.stamp = self.stamp.wrapping_add(1);
        self.stamp
    }

    pub(crate) fn get(&mut self, key: &GlyphCacheKey) -> Option<&CachedGlyphMask> {
        let stamp = self.next_stamp();
        if let Some(entry) = self.entries.get_mut(key) {
            entry.last_used = stamp;
            self.hits += 1;
            Some(&entry.mask)
        } else {
            self.misses += 1;
            None
        }
    }

    pub(crate) fn insert(&mut self, key: GlyphCacheKey, mask: CachedGlyphMask) -> bool {
        let entry_bytes = mask.alpha_bytes.len();
        if self.max_entries == 0 || entry_bytes > self.max_bytes {
            return false;
        }
        if let Some(prev) = self.entries.remove(&key) {
            self.bytes = self.bytes.saturating_sub(prev.mask.alpha_bytes.len());
        }
        while (self.entries.len() >= self.max_entries || self.bytes + entry_bytes > self.max_bytes)
            && !self.entries.is_empty()
        {
            let victim = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(&k, _)| k);
            if let Some(victim_key) = victim
                && let Some(removed) = self.entries.remove(&victim_key)
            {
                self.bytes = self.bytes.saturating_sub(removed.mask.alpha_bytes.len());
                self.evictions += 1;
            }
        }
        let stamp = self.next_stamp();
        self.bytes += entry_bytes;
        self.entries.insert(
            key,
            GlyphCacheEntry {
                mask,
                last_used: stamp,
            },
        );
        true
    }

    #[cfg(test)]
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
        self.stamp = 0;
        self.hits = 0;
        self.misses = 0;
        self.evictions = 0;
    }

    #[cfg(test)]
    pub(crate) fn stats(&self) -> GlyphCacheStats {
        GlyphCacheStats {
            entries: self.entries.len(),
            bytes: self.bytes,
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
        }
    }
}

thread_local! {
    pub(super) static OUTLINE_SCRATCH: std::cell::RefCell<OutlineScratch> =
        const { std::cell::RefCell::new((Vec::new(), Vec::new(), Vec::new())) };
    pub(super) static GLYPH_CACHE: std::cell::RefCell<GlyphCache> =
        std::cell::RefCell::new(GlyphCache::default());
    static TEXT_SCRATCH: std::cell::RefCell<(EmbeddedFaces, Outline)> =
        std::cell::RefCell::new((EmbeddedFaces::default(), Outline::new([0.; 2], 1.)));
}

#[cfg(test)]
pub(crate) fn clear_glyph_cache() {
    GLYPH_CACHE.with(|cache| cache.borrow_mut().clear());
}

#[cfg(test)]
pub(crate) fn glyph_cache_stats() -> GlyphCacheStats {
    GLYPH_CACHE.with(|cache| cache.borrow().stats())
}

pub(crate) fn with_text_scratch<R>(f: impl FnOnce(&mut EmbeddedFaces, &mut Outline) -> R) -> R {
    TEXT_SCRATCH.with(|scratch| {
        let mut guard = scratch.borrow_mut();
        let (faces, outline) = &mut *guard;
        let result = f(faces, outline);
        outline.edges.clear();
        if outline.edges.capacity() > MAX_GLYPH_EDGES {
            outline.edges = Vec::new();
        }
        result
    })
}

pub(crate) fn external_font_id(sha256: &str) -> u64 {
    // FNV-1a 64-bit hash with bit 63 set so external font IDs never collide with embedded IDs 0/1.
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in sha256.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash | (1u64 << 63)
}

#[inline]
pub(super) fn canonical_f32_bits(value: f32) -> u32 {
    if value == 0.0 { 0 } else { value.to_bits() }
}

/// Split a raster-pixel coordinate into an integer pixel anchor plus a quantized
/// `1 / SUBPIXEL_BINS` subpixel phase (`0.0, 0.25, 0.5, 0.75` — exact IEEE-754 fractions).
#[inline]
pub(crate) fn split_subpixel(coord: f32) -> (i32, u8, f32) {
    let q = (coord * f32::from(SUBPIXEL_BINS)).round() as i64;
    let bin = q.rem_euclid(i64::from(SUBPIXEL_BINS)) as u8;
    let anchor = q.div_euclid(i64::from(SUBPIXEL_BINS)) as i32;
    let frac = f32::from(bin) / f32::from(SUBPIXEL_BINS);
    (anchor, bin, frac)
}

#[inline]
pub(super) fn clip_cuts_glyph_fractionally(
    gx0: i32,
    gy0: i32,
    gx1: i32,
    gy1: i32,
    clip_raster: [f32; 4],
) -> bool {
    let cl = clip_raster[0];
    let ct = clip_raster[1];
    let cr = cl + clip_raster[2];
    let cb = ct + clip_raster[3];
    (gx0 < cl.ceil() as i32 && cl.fract() != 0.)
        || (gx1 > cr.floor() as i32 && cr.fract() != 0.)
        || (gy0 < ct.ceil() as i32 && ct.fract() != 0.)
        || (gy1 > cb.floor() as i32 && cb.fract() != 0.)
}

/// Rasterize an outline already positioned at local subpixel origin `[frac_x, frac_y]`
/// into a compact `u8` alpha-coverage mask matching `Canvas::outline` bit-for-bit.
pub(crate) fn rasterize_outline_to_mask(outline: &Outline, aliased: bool) -> CachedGlyphMask {
    if outline.edges.is_empty() {
        return CachedGlyphMask {
            offset_x: 0,
            offset_y: 0,
            width: 0,
            height: 0,
            alpha_bytes: Vec::new(),
        };
    }
    let [min, max] = outline.bounds;
    if !(min[0].is_finite() && min[1].is_finite() && max[0].is_finite() && max[1].is_finite()) {
        return CachedGlyphMask {
            offset_x: 0,
            offset_y: 0,
            width: 0,
            height: 0,
            alpha_bytes: Vec::new(),
        };
    }
    let min_x = min[0].floor() as i32;
    let min_y = min[1].floor() as i32;
    let max_x = max[0].ceil() as i32;
    let max_y = max[1].ceil() as i32;
    if max_x <= min_x || max_y <= min_y {
        return CachedGlyphMask {
            offset_x: 0,
            offset_y: 0,
            width: 0,
            height: 0,
            alpha_bytes: Vec::new(),
        };
    }
    let width = (max_x - min_x) as u32;
    let height = (max_y - min_y) as u32;
    let span = width as usize;
    let mut alpha_bytes = vec![0u8; span * height as usize];
    OUTLINE_SCRATCH.with(|scratch| {
        let mut guard = scratch.borrow_mut();
        let (coverage, crossings, row_edges) = &mut *guard;
        coverage.resize(span, 0.);
        if crossings.capacity() < outline.edges.len() {
            crossings.reserve(outline.edges.len() - crossings.capacity());
        }
        for row_idx in 0..height as usize {
            let py = min_y + row_idx as i32;
            let row_top = py as f32;
            let row_bot = row_top + 1.;
            row_edges.clear();
            for &(a, b) in &outline.edges {
                let (e_min_y, e_max_y) = if a[1] <= b[1] {
                    (a[1], b[1])
                } else {
                    (b[1], a[1])
                };
                if e_max_y > row_top && e_min_y < row_bot {
                    row_edges.push((a, b));
                }
            }
            if row_edges.is_empty() {
                continue;
            }
            coverage.fill(0.);
            for sample in 0..4 {
                let sy = row_top + (sample as f32 + 0.5) / 4.;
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
                        let left = start.max(min_x as f32);
                        let right = position.min(max_x as f32);
                        if right <= left {
                            continue;
                        }
                        let start_px = left.floor() as i32;
                        let end_px = right.ceil() as i32;
                        for px in start_px..end_px {
                            coverage[(px - min_x) as usize] +=
                                ((px as f32 + 1.).min(right) - (px as f32).max(left)).max(0.) / 4.;
                        }
                    }
                }
            }
            let dst_row = &mut alpha_bytes[row_idx * span..(row_idx + 1) * span];
            if aliased {
                for (dst, &cov) in dst_row.iter_mut().zip(coverage.iter()) {
                    if cov >= 0.5 {
                        *dst = 255;
                    }
                }
            } else {
                for (dst, &cov) in dst_row.iter_mut().zip(coverage.iter()) {
                    if cov > 0. {
                        *dst = (cov.min(1.) * 255.).round() as u8;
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
    CachedGlyphMask {
        offset_x: min_x,
        offset_y: min_y,
        width,
        height,
        alpha_bytes,
    }
}

pub(crate) struct AsciiGlyphMetrics {
    pub(crate) entries: [Option<(ttf_parser::GlyphId, u16)>; 128],
}

impl AsciiGlyphMetrics {
    fn from_face(face: &Face<'_>) -> Self {
        let replacement = face.glyph_index('\u{fffd}');
        let mut entries = [None; 128];
        for (code, slot) in entries.iter_mut().enumerate() {
            if let Some(ch) = char::from_u32(code as u32)
                && let Some(glyph) = face.glyph_index(ch).or(replacement)
            {
                let adv = face.glyph_hor_advance(glyph).unwrap_or(0);
                *slot = Some((glyph, adv));
            }
        }
        Self { entries }
    }
}

#[derive(Default)]
pub(crate) struct EmbeddedFaces {
    regular: Option<Face<'static>>,
    regular_bold: Option<bool>,
    italic: Option<Face<'static>>,
    italic_bold: Option<bool>,
    ascii: [Option<AsciiGlyphMetrics>; 4],
}
impl EmbeddedFaces {
    pub(crate) fn get(&mut self, italic: bool, bold: bool) -> Result<&mut Face<'static>, String> {
        let (slot, last_bold) = if italic {
            (&mut self.italic, &mut self.italic_bold)
        } else {
            (&mut self.regular, &mut self.regular_bold)
        };
        if slot.is_none() {
            *slot = Some(Face::parse(ui_font_bytes(italic), 0).map_err(|e| e.to_string())?);
            *last_bold = None;
        }
        let face = slot.as_mut().expect("embedded face");
        if *last_bold != Some(bold) {
            face.set_variation(Tag::from_bytes(b"wght"), if bold { 700. } else { 400. });
            *last_bold = Some(bold);
        }
        Ok(face)
    }

    pub(crate) fn get_with_ascii(
        &mut self,
        italic: bool,
        bold: bool,
    ) -> Result<(&Face<'static>, &AsciiGlyphMetrics), String> {
        let table_idx = (usize::from(italic) << 1) | usize::from(bold);
        let (slot, last_bold) = if italic {
            (&mut self.italic, &mut self.italic_bold)
        } else {
            (&mut self.regular, &mut self.regular_bold)
        };
        if slot.is_none() {
            *slot = Some(Face::parse(ui_font_bytes(italic), 0).map_err(|e| e.to_string())?);
            *last_bold = None;
        }
        let face = slot.as_mut().expect("embedded face");
        if *last_bold != Some(bold) {
            face.set_variation(Tag::from_bytes(b"wght"), if bold { 700. } else { 400. });
            *last_bold = Some(bold);
        }
        if self.ascii[table_idx].is_none() {
            self.ascii[table_idx] = Some(AsciiGlyphMetrics::from_face(face));
        }
        let face_ref = if italic {
            self.italic.as_ref().expect("italic face")
        } else {
            self.regular.as_ref().expect("regular face")
        };
        Ok((
            face_ref,
            self.ascii[table_idx].as_ref().expect("ascii metrics"),
        ))
    }
}

/// Font curves are flattened only for painting, never measurement. Fixed
/// subdivisions and edge limits keep device work bounded independently of text.
pub(crate) struct Outline {
    origin: [f32; 2],
    scale: f32,
    start: [f32; 2],
    last: [f32; 2],
    pub(super) edges: Vec<([f32; 2], [f32; 2])>,
    pub(super) bounds: [[f32; 2]; 2],
    pub(super) overflow: bool,
}
impl Outline {
    pub(crate) fn new(origin: [f32; 2], scale: f32) -> Self {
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
    pub(crate) fn overflow(&self) -> bool {
        self.overflow
    }
    pub(crate) fn reset(&mut self, origin: [f32; 2], scale: f32) {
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
