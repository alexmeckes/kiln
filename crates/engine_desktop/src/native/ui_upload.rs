//! Shared 64x64 tile dirty-rectangle detection and region packing for host UI overlays.
//! Used by both the desktop native window (`window.rs`) and mobile hosts (`mobile/ui_scale.rs`)
//! to avoid re-uploading an entire full-window RGBA texture when only a small HUD region changes.

#[cfg(feature = "native")]
use crate::Result;
#[cfg(feature = "native")]
use engine_render::SceneRenderer;

/// Tile edge length (in pixels) for dirty-rectangle bounding scans.
pub(crate) const TILE: u32 = 64;

/// `wgpu::COPY_BYTES_PER_ROW_ALIGNMENT` (256 bytes) expressed in bytes and RGBA8 pixels.
/// Aligning sub-rectangle widths to 64 RGBA8 pixels guarantees `bytes_per_row % 256 == 0`
/// so `wgpu::Queue::write_texture` avoids per-row internal staging copies.
#[cfg(any(feature = "native", feature = "mobile", test))]
pub(crate) const COPY_BYTES_PER_ROW_ALIGNMENT: u32 = 256;
#[cfg(any(feature = "native", feature = "mobile", test))]
pub(crate) const UPLOAD_ALIGN_PIXELS_X: u32 = COPY_BYTES_PER_ROW_ALIGNMENT / 4;
/// Maximum disjoint dirty sub-rectangles uploaded in a single frame before coalescing.
#[cfg(any(feature = "native", test))]
pub(crate) const MAX_DIRTY_RECTS: usize = 4;

#[cfg(feature = "native")]
pub(crate) struct UiOverlayUpload<'a> {
    pub(crate) size: [u32; 2],
    pub(crate) base_rgba: &'a [u8],
    pub(crate) base_paint_key: [u8; 32],
    pub(crate) base_dirty_hints: Option<&'a [[u32; 4]]>,
    pub(crate) hud_rect: Option<[u32; 4]>,
}

/// Host-side UI texture upload and GPU-native UI telemetry counters (strictly presentation diagnostics).
#[cfg(any(feature = "native", test))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct UiUploadTelemetry {
    pub bytes_uploaded: u64,
    pub dirty_rects_uploaded: u64,
    pub skipped_frames: u64,
    pub full_uploads: u64,
    pub gpu_ui_quads: u64,
    pub gpu_ui_atlas_uploads: u64,
    pub gpu_ui_bytes_uploaded: u64,
    pub cpu_fallback_frames: u64,
}

/// Minimum buffer size (256 KiB, e.g. 256x256 RGBA8) to parallelize strip scans.
const PARALLEL_DIRTY_RECT_BYTES: usize = 262_144;
/// Minimum horizontal strip count (`height.div_ceil(TILE)`) for parallel strip scanning.
const PARALLEL_DIRTY_RECT_MIN_STRIPS: u32 = 4;
/// Stack-allocated strip-bounds capacity covering up to 4096px surface height with zero heap allocs.
const STACK_STRIP_SLOTS: usize = 64;

/// Scan a single `TILE`-tall horizontal strip `ty`, returning `Some((x0, x1))`
/// containing the updated horizontal tile bounds if any pixel in the strip differs,
/// or `None` when every row in the strip matches.
///
/// Unchanged rows skip immediately via contiguous slice `memcmp`. When `known_x` is
/// supplied, tiles already covered by `[kx0..=kx1]` are pruned and once `[0..=tiles_x - 1]`
/// is covered the strip exits on the first differing row.
#[derive(Clone, Copy)]
struct TileScanGrid<'a> {
    previous: &'a [u8],
    current: &'a [u8],
    width: u32,
    height: u32,
    stride: usize,
    tiles_x: u32,
}

fn scan_tile_strip(
    grid: TileScanGrid<'_>,
    ty: u32,
    known_x: Option<(u32, u32)>,
) -> Option<(u32, u32)> {
    let TileScanGrid {
        previous,
        current,
        width,
        height,
        stride,
        tiles_x,
    } = grid;
    let y_start = ty * TILE;
    let y_end = ((ty + 1) * TILE).min(height);
    let mut strip_differs = false;
    let mut x_bounds = known_x;

    for y in y_start..y_end {
        let row = y as usize * stride;
        let prev_row = &previous[row..row + stride];
        let curr_row = &current[row..row + stride];
        if prev_row == curr_row {
            continue;
        }
        strip_differs = true;

        match x_bounds {
            None => {
                let mut left = 0u32;
                for tx in 0..tiles_x {
                    let c0 = (tx * TILE) as usize * 4;
                    let c1 = (((tx + 1) * TILE).min(width)) as usize * 4;
                    if prev_row[c0..c1] != curr_row[c0..c1] {
                        left = tx;
                        break;
                    }
                }
                let mut right = left;
                for tx in (left + 1..tiles_x).rev() {
                    let c0 = (tx * TILE) as usize * 4;
                    let c1 = (((tx + 1) * TILE).min(width)) as usize * 4;
                    if prev_row[c0..c1] != curr_row[c0..c1] {
                        right = tx;
                        break;
                    }
                }
                x_bounds = Some((left, right));
                if left == 0 && right + 1 == tiles_x {
                    break;
                }
            }
            Some((mut x0, mut x1)) => {
                if x0 == 0 && x1 + 1 == tiles_x {
                    break;
                }
                for tx in 0..x0 {
                    let c0 = (tx * TILE) as usize * 4;
                    let c1 = (((tx + 1) * TILE).min(width)) as usize * 4;
                    if prev_row[c0..c1] != curr_row[c0..c1] {
                        x0 = tx;
                        break;
                    }
                }
                for tx in (x1 + 1..tiles_x).rev() {
                    let c0 = (tx * TILE) as usize * 4;
                    let c1 = (((tx + 1) * TILE).min(width)) as usize * 4;
                    if prev_row[c0..c1] != curr_row[c0..c1] {
                        x1 = tx;
                        break;
                    }
                }
                x_bounds = Some((x0, x1));
                if x0 == 0 && x1 + 1 == tiles_x {
                    break;
                }
            }
        }
    }

    strip_differs.then(|| x_bounds.expect("differing row yields tile bounds"))
}

fn merge_strip_bounds(strip_bounds: &[Option<(u32, u32)>]) -> Option<[u32; 4]> {
    let mut bounds: Option<[u32; 4]> = None;
    for (ty_idx, &slot) in strip_bounds.iter().enumerate() {
        if let Some((sx0, sx1)) = slot {
            let ty = ty_idx as u32;
            bounds = Some(match bounds {
                Some([x0, x1, y0, y1]) => [x0.min(sx0), x1.max(sx1), y0.min(ty), y1.max(ty)],
                None => [sx0, sx1, ty, ty],
            });
        }
    }
    bounds
}

/// Compute the bounding rectangle `[x, y, w, h]` of 64x64 tiles that differ between
/// `previous` and `current`, or `None` when both `size[0] x size[1]` RGBA8 buffers match.
///
/// Uses a single-pass row-skipping + horizontal bound-pruning scan (parallelized across
/// `TILE`-tall strips on surfaces >= 256 KiB) with 100% bit-exact parity against an
/// exhaustive 64x64 tile scan.
pub(crate) fn dirty_rect(previous: &[u8], current: &[u8], size: [u32; 2]) -> Option<[u32; 4]> {
    let [width, height] = size;
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))?;
    if previous.len() != expected || current.len() != expected || width == 0 || height == 0 {
        return Some([0, 0, width, height]);
    }
    let stride = width as usize * 4;
    let tiles_x = width.div_ceil(TILE);
    let tiles_y = height.div_ceil(TILE);

    let grid = TileScanGrid {
        previous,
        current,
        width,
        height,
        stride,
        tiles_x,
    };
    let bounds = if expected >= PARALLEL_DIRTY_RECT_BYTES
        && tiles_y >= PARALLEL_DIRTY_RECT_MIN_STRIPS
    {
        let strip_count = tiles_y as usize;
        if strip_count <= STACK_STRIP_SLOTS {
            let mut stack_slots = [None; STACK_STRIP_SLOTS];
            let slots = &mut stack_slots[..strip_count];
            engine_model::parallel::for_each_chunk_mut(slots, 1, |start_ty, chunk| {
                for (offset, slot) in chunk.iter_mut().enumerate() {
                    let ty = (start_ty + offset) as u32;
                    *slot = scan_tile_strip(grid, ty, None);
                }
            });
            merge_strip_bounds(slots)
        } else {
            let mut heap_slots = vec![None; strip_count];
            engine_model::parallel::for_each_chunk_mut(&mut heap_slots, 1, |start_ty, chunk| {
                for (offset, slot) in chunk.iter_mut().enumerate() {
                    let ty = (start_ty + offset) as u32;
                    *slot = scan_tile_strip(grid, ty, None);
                }
            });
            merge_strip_bounds(&heap_slots)
        }
    } else {
        let mut bounds: Option<[u32; 4]> = None;
        for ty in 0..tiles_y {
            let known_x = bounds.map(|[x0, x1, _, _]| (x0, x1));
            if let Some((sx0, sx1)) = scan_tile_strip(grid, ty, known_x) {
                bounds = Some(match bounds {
                    Some([x0, x1, y0, y1]) => [x0.min(sx0), x1.max(sx1), y0.min(ty), y1.max(ty)],
                    None => [sx0, sx1, ty, ty],
                });
            }
        }
        bounds
    };

    bounds.map(|[x0, x1, y0, y1]| {
        let (x, y) = (x0 * TILE, y0 * TILE);
        [
            x,
            y,
            ((x1 + 1) * TILE).min(width) - x,
            ((y1 + 1) * TILE).min(height) - y,
        ]
    })
}

/// Maximum idle capacity (2 MiB) retained by the reusable sub-rect packing scratch buffer
/// after a transient large partial upload drops back to small steady-state regions (<= 512 KiB).
#[cfg(any(feature = "native", feature = "mobile", test))]
pub(crate) const MAX_RETAINED_REGION_BYTES: usize = 2 * 1024 * 1024;

#[cfg(any(feature = "native", feature = "mobile", test))]
#[inline]
fn prepare_region_buf(region: &mut Vec<u8>, total: usize) {
    region.clear();
    if region.capacity() > MAX_RETAINED_REGION_BYTES && total <= MAX_RETAINED_REGION_BYTES / 4 {
        region.shrink_to(total.max(64 * 1024));
    }
    region.reserve(total);
}

/// Copy a sub-rectangle `[x, y, w, h]` from `current` into packed `region` bytes without
/// mutating any full-surface shadow buffer.
#[cfg(any(feature = "native", feature = "mobile", test))]
pub(crate) fn extract_subrect(
    current: &[u8],
    size: [u32; 2],
    rect: [u32; 4],
    region: &mut Vec<u8>,
) {
    let [x, y, w, h] = rect;
    let row_bytes = w as usize * 4;
    let stride = size[0] as usize * 4;
    let total = row_bytes * h as usize;
    prepare_region_buf(region, total);
    if total == 0 {
        return;
    }
    if x == 0 && w == size[0] {
        let start = y as usize * stride;
        region.extend_from_slice(&current[start..start + total]);
        return;
    }
    for r in y..y + h {
        let start = r as usize * stride + x as usize * 4;
        region.extend_from_slice(&current[start..start + row_bytes]);
    }
}

/// Bounding union of two non-empty pixel rectangles `[x, y, w, h]`.
#[cfg(any(feature = "native", test))]
pub(crate) fn union_rect(a: [u32; 4], b: [u32; 4]) -> [u32; 4] {
    let x0 = a[0].min(b[0]);
    let y0 = a[1].min(b[1]);
    let x1 = a[0].saturating_add(a[2]).max(b[0].saturating_add(b[2]));
    let y1 = a[1].saturating_add(a[3]).max(b[1].saturating_add(b[3]));
    [x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0)]
}

#[cfg(any(feature = "native", test))]
#[inline]
pub(crate) fn rects_intersect(a: [u32; 4], b: [u32; 4]) -> bool {
    a[0] < b[0].saturating_add(b[2])
        && b[0] < a[0].saturating_add(a[2])
        && a[1] < b[1].saturating_add(b[3])
        && b[1] < a[1].saturating_add(a[3])
}

/// Clamp `rect` to `surface` and align its width up to a multiple of `UPLOAD_ALIGN_PIXELS_X`
/// (64 RGBA8 pixels = 256 bytes = `wgpu::COPY_BYTES_PER_ROW_ALIGNMENT`) whenever `surface[0] >= 64`,
/// keeping exact vertical row bounds `y..y+h`.
#[cfg(any(feature = "native", test))]
pub(crate) fn align_rect_for_upload(rect: [u32; 4], surface: [u32; 2]) -> Option<[u32; 4]> {
    let [sw, sh] = surface;
    if sw == 0 || sh == 0 {
        return None;
    }
    let mut x0 = rect[0].min(sw);
    let y0 = rect[1].min(sh);
    let x1 = rect[0].saturating_add(rect[2]).min(sw);
    let y1 = rect[1].saturating_add(rect[3]).min(sh);
    if x0 >= x1 || y0 >= y1 {
        return None;
    }
    let h = y1 - y0;
    let raw_w = x1 - x0;
    let w = if sw < UPLOAD_ALIGN_PIXELS_X {
        x0 = 0;
        sw
    } else {
        let aligned_w = raw_w
            .div_ceil(UPLOAD_ALIGN_PIXELS_X)
            .saturating_mul(UPLOAD_ALIGN_PIXELS_X);
        if aligned_w >= sw {
            x0 = 0;
            sw
        } else if x0.saturating_add(aligned_w) <= sw {
            aligned_w
        } else {
            x0 = sw - aligned_w;
            aligned_w
        }
    };
    Some([x0, y0, w, h])
}

/// Scan only pixels inside `bounds` between `previous` and `current`, returning the tight
/// 256-byte row-aligned dirty rectangle or `None` when every pixel inside `bounds` matches.
#[cfg(any(feature = "native", test))]
pub(crate) fn refine_dirty_rect_within(
    previous: &[u8],
    current: &[u8],
    size: [u32; 2],
    bounds: [u32; 4],
) -> Option<[u32; 4]> {
    let [width, height] = size;
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))?;
    if previous.len() != expected || current.len() != expected || width == 0 || height == 0 {
        return Some([0, 0, width, height]);
    }
    let bx0 = bounds[0].min(width);
    let by0 = bounds[1].min(height);
    let bx1 = bounds[0].saturating_add(bounds[2]).min(width);
    let by1 = bounds[1].saturating_add(bounds[3]).min(height);
    if bx0 >= bx1 || by0 >= by1 {
        return None;
    }
    let stride = width as usize * 4;
    let byte_x0 = bx0 as usize * 4;
    let byte_x1 = bx1 as usize * 4;

    let mut min_y = u32::MAX;
    let mut max_y = 0u32;
    let mut min_x = u32::MAX;
    let mut max_x = 0u32;

    for y in by0..by1 {
        let row = y as usize * stride;
        let prev_slice = &previous[row + byte_x0..row + byte_x1];
        let curr_slice = &current[row + byte_x0..row + byte_x1];
        if prev_slice == curr_slice {
            continue;
        }
        if min_y == u32::MAX {
            min_y = y;
        }
        max_y = y;
        // Narrow left edge only while current left bound can still improve.
        if min_x > bx0 {
            let search_end = min_x.min(bx1);
            for x in bx0..search_end {
                let off = (x - bx0) as usize * 4;
                if prev_slice[off..off + 4] != curr_slice[off..off + 4] {
                    min_x = x;
                    break;
                }
            }
        }
        // Narrow right edge only while current right bound can still expand.
        if max_x + 1 < bx1 {
            let search_start = if max_x >= bx0 && min_x != u32::MAX {
                (max_x + 1).max(min_x)
            } else {
                min_x.max(bx0)
            };
            for x in (search_start..bx1).rev() {
                let off = (x - bx0) as usize * 4;
                if prev_slice[off..off + 4] != curr_slice[off..off + 4] {
                    max_x = x;
                    break;
                }
            }
        }
        if max_x < min_x {
            max_x = min_x;
        }
    }
    if min_y == u32::MAX {
        return None;
    }
    align_rect_for_upload([min_x, min_y, max_x - min_x + 1, max_y - min_y + 1], size)
}

/// Compute a row-exact, 256-byte row-aligned dirty bounding rectangle across the full surface.
/// Uses the parallel tile scanner to quickly locate coarse bounds, then refines exact vertical
/// and horizontal pixel bounds within that bounding box.
#[cfg(any(feature = "native", test))]
pub(crate) fn tight_dirty_rect(
    previous: &[u8],
    current: &[u8],
    size: [u32; 2],
) -> Option<[u32; 4]> {
    let coarse = dirty_rect(previous, current, size)?;
    refine_dirty_rect_within(previous, current, size, coarse)
}

/// Coalesce dirty upload rectangles into at most `max_rects` disjoint, 256-byte row-aligned rects.
#[cfg(any(feature = "native", test))]
pub(crate) fn coalesce_upload_rects(
    raw: &[[u32; 4]],
    surface: [u32; 2],
    max_rects: usize,
) -> Vec<[u32; 4]> {
    let mut rects: Vec<[u32; 4]> = raw
        .iter()
        .filter_map(|&r| align_rect_for_upload(r, surface))
        .collect();
    let area = |r: [u32; 4]| u64::from(r[2]) * u64::from(r[3]);
    let mut merged = true;
    while merged {
        merged = false;
        'outer: for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                let u = align_rect_for_upload(union_rect(rects[i], rects[j]), surface)
                    .unwrap_or_else(|| union_rect(rects[i], rects[j]));
                let overlap = rects_intersect(rects[i], rects[j]);
                let sum = area(rects[i]) + area(rects[j]);
                if overlap || area(u) * 4 <= sum * 5 {
                    rects[i] = u;
                    rects.swap_remove(j);
                    merged = true;
                    break 'outer;
                }
            }
        }
    }
    let cap = max_rects.max(1);
    while rects.len() > cap {
        let mut best_pair = (0usize, 1usize);
        let mut best_waste = u64::MAX;
        for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                let u = align_rect_for_upload(union_rect(rects[i], rects[j]), surface)
                    .unwrap_or_else(|| union_rect(rects[i], rects[j]));
                let waste = area(u).saturating_sub(area(rects[i]) + area(rects[j]));
                if waste < best_waste {
                    best_waste = waste;
                    best_pair = (i, j);
                }
            }
        }
        let (i, j) = best_pair;
        rects[i] = align_rect_for_upload(union_rect(rects[i], rects[j]), surface)
            .unwrap_or_else(|| union_rect(rects[i], rects[j]));
        rects.swap_remove(j);
        let mut fix_overlap = true;
        while fix_overlap {
            fix_overlap = false;
            'overlap: for a in 0..rects.len() {
                for b in (a + 1)..rects.len() {
                    if rects_intersect(rects[a], rects[b]) {
                        rects[a] = align_rect_for_upload(union_rect(rects[a], rects[b]), surface)
                            .unwrap_or_else(|| union_rect(rects[a], rects[b]));
                        rects.swap_remove(b);
                        fix_overlap = true;
                        break 'overlap;
                    }
                }
            }
        }
    }
    rects.sort_unstable_by_key(|r| (r[1], r[0]));
    rects
}

#[cfg(feature = "native")]
fn union_optional_rect(a: Option<[u32; 4]>, b: Option<[u32; 4]>) -> Option<[u32; 4]> {
    match (a, b) {
        (Some(ra), Some(rb)) => Some(union_rect(ra, rb)),
        (Some(ra), None) => Some(ra),
        (None, Some(rb)) => Some(rb),
        (None, None) => None,
    }
}

/// Copy a sub-rectangle `[x, y, w, h]` from `current` into packed `region` bytes and
/// synchronize `previous` in place.
#[cfg(any(feature = "native", feature = "mobile", test))]
pub(crate) fn pack_and_sync_region(
    previous: &mut [u8],
    current: &[u8],
    size: [u32; 2],
    rect: [u32; 4],
    region: &mut Vec<u8>,
) {
    let [x, y, w, h] = rect;
    let row_bytes = w as usize * 4;
    let stride = size[0] as usize * 4;
    let total = row_bytes * h as usize;
    prepare_region_buf(region, total);
    if total == 0 {
        return;
    }
    if x == 0 && w == size[0] {
        let start = y as usize * stride;
        let slice = &current[start..start + total];
        region.extend_from_slice(slice);
        previous[start..start + total].copy_from_slice(slice);
        return;
    }
    for r in y..y + h {
        let start = r as usize * stride + x as usize * 4;
        let slice = &current[start..start + row_bytes];
        region.extend_from_slice(slice);
        previous[start..start + row_bytes].copy_from_slice(slice);
    }
}

#[cfg(all(test, feature = "native"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UploadDecision {
    Skip,
    Full,
    Region([u32; 4]),
}

/// Fast-path upload plan when combining an application UI overlay with the
/// host-only F3 diagnostics HUD.
#[cfg(all(test, feature = "native"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HudUploadDecision {
    Skip,
    Full,
    /// Upload only `rect`; when `sync_base` is false, `previous` already matches
    /// the clean base UI so zero full-screen copy or dirty scan is performed.
    SubRect {
        rect: [u32; 4],
        sync_base: bool,
    },
}

/// Multi-rect upload plan combining tight dirty base UI sub-rectangles with the F3 HUD.
#[cfg(feature = "native")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MultiHudUploadDecision {
    Skip,
    Full,
    SubRects {
        rects: Vec<[u32; 4]>,
        sync_base: bool,
    },
}

/// Desktop dirty-rect cache: uploads only changed tight 256-byte row-aligned sub-rectangles via
/// `SceneRenderer::set_ui_overlay_region` when dimensions match and total dirty area is
/// below half of the surface, falling back to full uploads on resize/device-loss.
///
/// Invariant: `previous` always stores the clean base UI RGBA (never HUD pixels),
/// while `last_hud_rect` records the sub-rectangle currently overlaid on the GPU.
#[cfg(feature = "native")]
#[derive(Default)]
pub(crate) struct DesktopUiUpload {
    previous: Vec<u8>,
    previous_size: [u32; 2],
    last_paint_key: Option<[u8; 32]>,
    last_hud_rect: Option<[u32; 4]>,
    region: Vec<u8>,
    valid: bool,
    telemetry: UiUploadTelemetry,
}

#[cfg(feature = "native")]
impl DesktopUiUpload {
    pub(crate) fn telemetry(&self) -> UiUploadTelemetry {
        self.telemetry
    }

    pub(crate) fn record_gpu_ui_frame(
        &mut self,
        quads: u64,
        atlas_uploads: u64,
        bytes_uploaded: u64,
        skipped: bool,
    ) {
        self.telemetry.gpu_ui_quads = self.telemetry.gpu_ui_quads.saturating_add(quads);
        self.telemetry.gpu_ui_atlas_uploads = self
            .telemetry
            .gpu_ui_atlas_uploads
            .saturating_add(atlas_uploads);
        self.telemetry.gpu_ui_bytes_uploaded = self
            .telemetry
            .gpu_ui_bytes_uploaded
            .saturating_add(bytes_uploaded);
        if skipped {
            self.telemetry.skipped_frames = self.telemetry.skipped_frames.saturating_add(1);
        }
    }

    pub(crate) fn record_cpu_fallback_frame(&mut self) {
        self.telemetry.cpu_fallback_frames = self.telemetry.cpu_fallback_frames.saturating_add(1);
    }

    pub(crate) fn last_paint_key(&self) -> Option<[u8; 32]> {
        self.valid.then_some(self.last_paint_key).flatten()
    }

    pub(crate) fn invalidate(&mut self) {
        self.valid = false;
        self.last_paint_key = None;
        self.last_hud_rect = None;
        if self.region.capacity() > MAX_RETAINED_REGION_BYTES {
            self.region = Vec::new();
        }
    }

    #[cfg(test)]
    pub(crate) fn decide(&self, size: [u32; 2], rgba: &[u8]) -> UploadDecision {
        if !self.valid || self.previous_size != size || self.previous.len() != rgba.len() {
            return UploadDecision::Full;
        }
        let Some(rect) = dirty_rect(&self.previous, rgba, size) else {
            return UploadDecision::Skip;
        };
        let dirty_pixels = u64::from(rect[2]) * u64::from(rect[3]);
        let total_pixels = u64::from(size[0]) * u64::from(size[1]);
        if dirty_pixels * 2 >= total_pixels {
            UploadDecision::Full
        } else {
            UploadDecision::Region(rect)
        }
    }

    #[cfg(test)]
    pub(crate) fn decide_keyed(
        &self,
        size: [u32; 2],
        rgba: &[u8],
        paint_key: Option<[u8; 32]>,
    ) -> UploadDecision {
        if self.valid
            && self.previous_size == size
            && self.previous.len() == rgba.len()
            && self.last_hud_rect.is_none()
            && paint_key.is_some()
            && self.last_paint_key == paint_key
        {
            return UploadDecision::Skip;
        }
        self.decide(size, rgba)
    }

    /// Decide the minimal GPU upload required for a base UI overlay plus an
    /// optional F3 HUD bounding rectangle without copying or scanning the full
    /// surface when the base UI `paint_key` is unchanged.
    #[cfg(test)]
    pub(crate) fn decide_hud(
        &self,
        size: [u32; 2],
        base_rgba: &[u8],
        base_paint_key: [u8; 32],
        new_hud_rect: Option<[u32; 4]>,
    ) -> HudUploadDecision {
        if !self.valid || self.previous_size != size || self.previous.len() != base_rgba.len() {
            return HudUploadDecision::Full;
        }
        let total_pixels = u64::from(size[0]) * u64::from(size[1]);
        if self.last_paint_key == Some(base_paint_key) {
            let Some(rect) = union_optional_rect(self.last_hud_rect, new_hud_rect) else {
                return HudUploadDecision::Skip;
            };
            let dirty_pixels = u64::from(rect[2]) * u64::from(rect[3]);
            if dirty_pixels * 2 >= total_pixels {
                HudUploadDecision::Full
            } else {
                HudUploadDecision::SubRect {
                    rect,
                    sync_base: false,
                }
            }
        } else {
            let base_dirty = dirty_rect(&self.previous, base_rgba, size);
            let hud_union = union_optional_rect(self.last_hud_rect, new_hud_rect);
            let Some(rect) = union_optional_rect(base_dirty, hud_union) else {
                return HudUploadDecision::Skip;
            };
            let dirty_pixels = u64::from(rect[2]) * u64::from(rect[3]);
            if dirty_pixels * 2 >= total_pixels {
                HudUploadDecision::Full
            } else {
                HudUploadDecision::SubRect {
                    rect,
                    sync_base: base_dirty.is_some(),
                }
            }
        }
    }

    /// Decide the minimal set of 256-byte row-aligned dirty sub-rectangles to upload.
    /// When `base_dirty_hints` is supplied from `NativeUi::last_dirty_rects`, only those
    /// small candidate boxes are pixel-refined instead of scanning the full 1440p/4K surface.
    pub(crate) fn decide_hud_with_hints(
        &self,
        size: [u32; 2],
        base_rgba: &[u8],
        base_paint_key: [u8; 32],
        base_dirty_hints: Option<&[[u32; 4]]>,
        new_hud_rect: Option<[u32; 4]>,
    ) -> MultiHudUploadDecision {
        if !self.valid || self.previous_size != size || self.previous.len() != base_rgba.len() {
            return MultiHudUploadDecision::Full;
        }
        let total_pixels = u64::from(size[0]) * u64::from(size[1]);
        if self.last_paint_key == Some(base_paint_key) {
            let Some(rect) = union_optional_rect(self.last_hud_rect, new_hud_rect)
                .and_then(|r| align_rect_for_upload(r, size))
            else {
                return MultiHudUploadDecision::Skip;
            };
            let dirty_pixels = u64::from(rect[2]) * u64::from(rect[3]);
            if dirty_pixels * 2 >= total_pixels {
                MultiHudUploadDecision::Full
            } else {
                MultiHudUploadDecision::SubRects {
                    rects: vec![rect],
                    sync_base: false,
                }
            }
        } else {
            let mut raw = Vec::new();
            let mut any_base_dirty = false;
            if let Some(hints) = base_dirty_hints {
                for &hint in hints {
                    if let Some(refined) =
                        refine_dirty_rect_within(&self.previous, base_rgba, size, hint)
                    {
                        any_base_dirty = true;
                        raw.push(refined);
                    }
                }
            } else if let Some(tight) = tight_dirty_rect(&self.previous, base_rgba, size) {
                any_base_dirty = true;
                raw.push(tight);
            }
            if let Some(hud_union) = union_optional_rect(self.last_hud_rect, new_hud_rect) {
                raw.push(hud_union);
            }
            let rects = coalesce_upload_rects(&raw, size, MAX_DIRTY_RECTS);
            if rects.is_empty() {
                return MultiHudUploadDecision::Skip;
            }
            let dirty_pixels: u64 = rects
                .iter()
                .map(|r| u64::from(r[2]) * u64::from(r[3]))
                .sum();
            if dirty_pixels * 2 >= total_pixels {
                MultiHudUploadDecision::Full
            } else {
                MultiHudUploadDecision::SubRects {
                    rects,
                    sync_base: any_base_dirty,
                }
            }
        }
    }

    /// Upload the base UI overlay using optional `NativeUi` dirty-rect hints and an optional
    /// F3 HUD overlay, tracking exact `UiUploadTelemetry` counters.
    pub(crate) fn upload_with_hints_and_hud<F>(
        &mut self,
        renderer: &mut SceneRenderer,
        upload: UiOverlayUpload<'_>,
        scratch: &mut Vec<u8>,
        mut stamp_hud: F,
    ) -> Result<()>
    where
        F: FnMut(&mut [u8], [u32; 4]),
    {
        let UiOverlayUpload {
            size,
            base_rgba,
            base_paint_key,
            base_dirty_hints,
            hud_rect,
        } = upload;
        match self.decide_hud_with_hints(
            size,
            base_rgba,
            base_paint_key,
            base_dirty_hints,
            hud_rect,
        ) {
            MultiHudUploadDecision::Skip => {
                renderer.mark_ui_overlay_skipped();
                self.last_paint_key = Some(base_paint_key);
                self.last_hud_rect = hud_rect;
                self.telemetry.skipped_frames = self.telemetry.skipped_frames.saturating_add(1);
                Ok(())
            }
            MultiHudUploadDecision::Full => {
                let (uploaded_bytes, outcome) = if hud_rect.is_some() {
                    scratch.clear();
                    scratch.extend_from_slice(base_rgba);
                    stamp_hud(scratch, [0, 0, size[0], size[1]]);
                    (
                        scratch.len() as u64,
                        renderer.set_ui_overlay(size[0], size[1], scratch),
                    )
                } else {
                    (
                        base_rgba.len() as u64,
                        renderer.set_ui_overlay(size[0], size[1], base_rgba),
                    )
                };
                if outcome.is_ok() {
                    self.previous.clear();
                    self.previous.extend_from_slice(base_rgba);
                    self.previous_size = size;
                    self.last_paint_key = Some(base_paint_key);
                    self.last_hud_rect = hud_rect;
                    self.valid = true;
                    self.telemetry.full_uploads = self.telemetry.full_uploads.saturating_add(1);
                    self.telemetry.bytes_uploaded =
                        self.telemetry.bytes_uploaded.saturating_add(uploaded_bytes);
                } else {
                    self.invalidate();
                }
                outcome
            }
            MultiHudUploadDecision::SubRects { rects, sync_base } => {
                for rect in rects {
                    if sync_base {
                        pack_and_sync_region(
                            &mut self.previous,
                            base_rgba,
                            size,
                            rect,
                            &mut self.region,
                        );
                    } else {
                        extract_subrect(base_rgba, size, rect, &mut self.region);
                    }
                    if let Some(h_rect) = hud_rect
                        && rects_intersect(rect, h_rect)
                    {
                        stamp_hud(&mut self.region, rect);
                    }
                    let outcome = renderer.set_ui_overlay_region(
                        [rect[0], rect[1]],
                        [rect[2], rect[3]],
                        &self.region,
                    );
                    if outcome.is_ok() {
                        self.telemetry.dirty_rects_uploaded =
                            self.telemetry.dirty_rects_uploaded.saturating_add(1);
                        self.telemetry.bytes_uploaded = self
                            .telemetry
                            .bytes_uploaded
                            .saturating_add(self.region.len() as u64);
                    } else {
                        self.invalidate();
                        return outcome;
                    }
                }
                self.last_paint_key = Some(base_paint_key);
                self.last_hud_rect = hud_rect;
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirty_rect_returns_none_when_equal_and_minimal_tile_box_when_changed() {
        let size = [256, 192];
        let previous = vec![0u8; (size[0] * size[1] * 4) as usize];
        let mut current = previous.clone();
        assert_eq!(dirty_rect(&previous, &current, size), None);

        // Mutate one pixel in tile (1, 2) -> [64, 128, 64, 64].
        let idx = ((130 * size[0] + 70) * 4) as usize;
        current[idx] = 255;
        current[idx + 3] = 255;
        assert_eq!(
            dirty_rect(&previous, &current, size),
            Some([64, 128, 64, 64])
        );
    }

    fn brute_force_dirty_rect(previous: &[u8], current: &[u8], size: [u32; 2]) -> Option<[u32; 4]> {
        let [width, height] = size;
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))?;
        if previous.len() != expected || current.len() != expected || width == 0 || height == 0 {
            return Some([0, 0, width, height]);
        }
        let stride = width as usize * 4;
        let mut bounds: Option<[u32; 4]> = None;
        for ty in 0..height.div_ceil(TILE) {
            let rows = ty * TILE..((ty + 1) * TILE).min(height);
            for tx in 0..width.div_ceil(TILE) {
                let c0 = (tx * TILE) as usize * 4;
                let c1 = (((tx + 1) * TILE).min(width)) as usize * 4;
                let differs = rows.clone().any(|y| {
                    let row = y as usize * stride;
                    previous[row + c0..row + c1] != current[row + c0..row + c1]
                });
                if differs {
                    let [x0, x1, y0, y1] = bounds.unwrap_or([tx, tx, ty, ty]);
                    bounds = Some([x0.min(tx), x1.max(tx), y0.min(ty), y1.max(ty)]);
                }
            }
        }
        bounds.map(|[x0, x1, y0, y1]| {
            let (x, y) = (x0 * TILE, y0 * TILE);
            [
                x,
                y,
                ((x1 + 1) * TILE).min(width) - x,
                ((y1 + 1) * TILE).min(height) - y,
            ]
        })
    }

    #[test]
    fn dirty_rect_matches_brute_force_tile_scanner_across_dimensions_and_patterns() {
        // Edge cases: zero dimensions and mismatched lengths.
        for size in [[0, 0], [100, 0], [0, 100]] {
            assert_eq!(
                dirty_rect(&[], &[], size),
                brute_force_dirty_rect(&[], &[], size)
            );
        }
        assert_eq!(
            dirty_rect(&[0u8; 4], &[0u8; 8], [1, 1]),
            brute_force_dirty_rect(&[0u8; 4], &[0u8; 8], [1, 1])
        );

        let set_pixel = |buf: &mut [u8], w: u32, x: u32, y: u32, val: u8| {
            let idx = ((y * w + x) * 4) as usize;
            buf[idx] ^= val;
        };

        // Cover sequential (<256 KiB / <4 strips) and parallel (>=256 KiB & >=4 strips)
        // including non-multiple-of-64 dimensions like 137x99 and 1920x1080.
        for size in [[64, 64], [137, 99], [320, 260], [1920, 1080]] {
            let [w, h] = size;
            let base = vec![17u8; (w as usize) * (h as usize) * 4];

            // 1) Identical buffers -> None.
            assert_eq!(dirty_rect(&base, &base, size), None);
            assert_eq!(
                dirty_rect(&base, &base, size),
                brute_force_dirty_rect(&base, &base, size)
            );

            // 2) Single-pixel mutations at corners, edges, tile seams, and center.
            let probes = [
                (0, 0),
                (w - 1, 0),
                (0, h - 1),
                (w - 1, h - 1),
                (w / 2, h / 2),
                (63.min(w - 1), 63.min(h - 1)),
                (64.min(w - 1), 64.min(h - 1)),
                (w - 1, h / 2),
                (w / 2, h - 1),
            ];
            for &(px, py) in &probes {
                let mut cur = base.clone();
                set_pixel(&mut cur, w, px, py, 0xFF);
                let fast = dirty_rect(&base, &cur, size);
                let expected = brute_force_dirty_rect(&base, &cur, size);
                assert_eq!(
                    fast, expected,
                    "single-pixel mismatch size={size:?} pixel=({px},{py})"
                );
            }

            // 3) Scattered multi-tile / multi-row patterns (tests left & right bound pruning
            //    as well as interior-tile skipping and full-width early strip exit).
            let mut scattered = base.clone();
            set_pixel(&mut scattered, w, w / 2, 1, 1);
            set_pixel(&mut scattered, w, (w / 3).min(w - 1), h / 2, 2);
            set_pixel(&mut scattered, w, (w * 3 / 4).min(w - 1), h / 2, 3);
            set_pixel(&mut scattered, w, 0, h - 1, 4);
            assert_eq!(
                dirty_rect(&base, &scattered, size),
                brute_force_dirty_rect(&base, &scattered, size),
                "scattered mismatch size={size:?}"
            );

            // 4) Opposite corners + full-surface diff.
            let mut opposite = base.clone();
            set_pixel(&mut opposite, w, 0, 0, 9);
            set_pixel(&mut opposite, w, w - 1, h - 1, 9);
            assert_eq!(
                dirty_rect(&base, &opposite, size),
                brute_force_dirty_rect(&base, &opposite, size),
                "opposite-corners mismatch size={size:?}"
            );

            let full_diff = vec![99u8; base.len()];
            assert_eq!(
                dirty_rect(&base, &full_diff, size),
                Some([0, 0, w, h]),
                "full diff size={size:?}"
            );
        }
    }

    #[cfg(feature = "native")]
    #[test]
    fn desktop_ui_upload_uses_region_for_small_hud_updates_and_full_over_half_surface() {
        let mut cache = DesktopUiUpload::default();
        let size = [256, 256];
        let base = vec![0u8; (size[0] * size[1] * 4) as usize];
        assert_eq!(cache.decide(size, &base), UploadDecision::Full);

        // Simulate committed full upload.
        cache.previous = base.clone();
        cache.previous_size = size;
        cache.valid = true;
        assert_eq!(cache.decide(size, &base), UploadDecision::Skip);

        // Single-tile HUD clock update -> Region (1/16th of surface).
        let mut clock_tick = base.clone();
        clock_tick[0] = 42;
        assert_eq!(
            cache.decide(size, &clock_tick),
            UploadDecision::Region([0, 0, 64, 64])
        );

        // Changing opposite corners covers 100% of surface -> falls back to Full.
        let mut full_change = base.clone();
        full_change[0] = 1;
        let last = full_change.len() - 4;
        full_change[last] = 1;
        assert_eq!(cache.decide(size, &full_change), UploadDecision::Full);

        // Invalidation (e.g. device recovery) forces Full and clears cached paint_key.
        cache.last_paint_key = Some([7u8; 32]);
        assert_eq!(
            cache.decide_keyed(size, &full_change, Some([7u8; 32])),
            UploadDecision::Skip
        );
        assert_eq!(
            cache.decide_keyed(size, &full_change, Some([8u8; 32])),
            UploadDecision::Full
        );
        cache.invalidate();
        assert_eq!(cache.decide(size, &base), UploadDecision::Full);
        assert_eq!(
            cache.decide_keyed(size, &base, Some([7u8; 32])),
            UploadDecision::Full
        );
    }

    #[cfg(feature = "native")]
    #[test]
    fn desktop_ui_upload_hud_fast_subrect_shrink_and_toggle_off_restoration() {
        let mut cache = DesktopUiUpload::default();
        let size = [1280u32, 720u32];
        let base = vec![0u8; (size[0] * size[1] * 4) as usize];
        let key_a = [11u8; 32];
        let hud_large = [16u32, 16, 360, 140];
        let hud_small = [16u32, 16, 280, 100];

        // 1. Initial upload with HUD active requires Full.
        assert_eq!(
            cache.decide_hud(size, &base, key_a, Some(hud_large)),
            HudUploadDecision::Full
        );
        // Simulate committed Full upload storing clean base + last_hud_rect.
        cache.previous = base.clone();
        cache.previous_size = size;
        cache.last_paint_key = Some(key_a);
        cache.last_hud_rect = Some(hud_large);
        cache.valid = true;

        // 2. Steady-state HUD update on unchanged base UI -> SubRect without full-screen scan or base sync.
        assert_eq!(
            cache.decide_hud(size, &base, key_a, Some(hud_large)),
            HudUploadDecision::SubRect {
                rect: hud_large,
                sync_base: false,
            }
        );

        // 3. HUD shrinks -> union of previous and current rect restores uncovered pixels cleanly.
        assert_eq!(
            cache.decide_hud(size, &base, key_a, Some(hud_small)),
            HudUploadDecision::SubRect {
                rect: union_rect(hud_large, hud_small),
                sync_base: false,
            }
        );
        cache.last_hud_rect = Some(hud_small);

        // 4. HUD toggles OFF -> restores only `hud_small` from clean base, then next frame skips.
        assert_eq!(
            cache.decide_hud(size, &base, key_a, None),
            HudUploadDecision::SubRect {
                rect: hud_small,
                sync_base: false,
            }
        );
        cache.last_hud_rect = None;
        assert_eq!(
            cache.decide_hud(size, &base, key_a, None),
            HudUploadDecision::Skip
        );

        // 5. Device loss invalidation clears HUD state and forces Full.
        cache.last_hud_rect = Some(hud_small);
        cache.invalidate();
        assert_eq!(
            cache.decide_hud(size, &base, key_a, Some(hud_small)),
            HudUploadDecision::Full
        );
    }

    #[test]
    fn wave49_region_packing_full_width_and_bounded_scratch_reuse() {
        let size = [1280u32, 720u32];
        let bytes = (size[0] * size[1] * 4) as usize;
        let mut previous = vec![0u8; bytes];
        let mut current = vec![0u8; bytes];
        for (i, b) in current.iter_mut().enumerate() {
            *b = ((i * 31 + 7) % 256) as u8;
        }

        let mut region = Vec::new();
        // 1) Full-width strip (contiguous memcpy fast path) matches row-by-row reference bit-for-bit.
        let full_strip = [0u32, 64, 1280, 128];
        extract_subrect(&current, size, full_strip, &mut region);
        let stride = size[0] as usize * 4;
        let expected_strip = &current[64 * stride..(64 + 128) * stride];
        assert_eq!(region.as_slice(), expected_strip);

        pack_and_sync_region(&mut previous, &current, size, full_strip, &mut region);
        assert_eq!(region.as_slice(), expected_strip);
        assert_eq!(&previous[64 * stride..(64 + 128) * stride], expected_strip);
        assert!(previous[..64 * stride].iter().all(|&b| b == 0));

        // 2) Transient large spike (> 2 MiB) grows region, then steady-state small HUD rect
        //    reclaims oversized capacity and stays completely stable (zero growth) across 60 frames.
        let spike_rect = [0u32, 0, 1280, 500]; // 2.56 MiB > MAX_RETAINED_REGION_BYTES
        extract_subrect(&current, size, spike_rect, &mut region);
        assert!(region.capacity() > MAX_RETAINED_REGION_BYTES);

        let small_hud = [16u32, 16, 360, 140]; // ~201 KiB <= MAX_RETAINED_REGION_BYTES / 4
        extract_subrect(&current, size, small_hud, &mut region);
        let steady_cap = region.capacity();
        assert!(
            steady_cap <= MAX_RETAINED_REGION_BYTES,
            "oversized scratch capacity must be reclaimed after transient spike: {steady_cap}"
        );
        for _ in 0..60 {
            extract_subrect(&current, size, small_hud, &mut region);
            assert_eq!(
                region.capacity(),
                steady_cap,
                "steady-state small HUD packing must incur zero reallocations"
            );
        }
    }

    #[cfg(feature = "native")]
    fn apply_simulated_upload(
        cache: &mut DesktopUiUpload,
        gpu_rgba: &mut Vec<u8>,
        upload: UiOverlayUpload<'_>,
        mut stamp_hud: impl FnMut(&mut [u8], [u32; 4]),
    ) -> MultiHudUploadDecision {
        let UiOverlayUpload {
            size,
            base_rgba,
            base_paint_key,
            base_dirty_hints: hints,
            hud_rect,
        } = upload;
        let decision =
            cache.decide_hud_with_hints(size, base_rgba, base_paint_key, hints, hud_rect);
        let stride = size[0] as usize * 4;
        match &decision {
            MultiHudUploadDecision::Skip => {
                cache.last_paint_key = Some(base_paint_key);
                cache.last_hud_rect = hud_rect;
                cache.telemetry.skipped_frames += 1;
            }
            MultiHudUploadDecision::Full => {
                gpu_rgba.clear();
                gpu_rgba.extend_from_slice(base_rgba);
                if hud_rect.is_some() {
                    stamp_hud(gpu_rgba, [0, 0, size[0], size[1]]);
                }
                cache.previous.clear();
                cache.previous.extend_from_slice(base_rgba);
                cache.previous_size = size;
                cache.last_paint_key = Some(base_paint_key);
                cache.last_hud_rect = hud_rect;
                cache.valid = true;
                cache.telemetry.full_uploads += 1;
                cache.telemetry.bytes_uploaded += gpu_rgba.len() as u64;
            }
            MultiHudUploadDecision::SubRects { rects, sync_base } => {
                for &rect in rects {
                    // Verify every sub-rect width is 256-byte row aligned when surface >= 64px wide.
                    if size[0] >= UPLOAD_ALIGN_PIXELS_X {
                        assert_eq!(
                            (rect[2] * 4) % COPY_BYTES_PER_ROW_ALIGNMENT,
                            0,
                            "sub-rect width must satisfy wgpu::COPY_BYTES_PER_ROW_ALIGNMENT: {rect:?}"
                        );
                    }
                    if *sync_base {
                        pack_and_sync_region(
                            &mut cache.previous,
                            base_rgba,
                            size,
                            rect,
                            &mut cache.region,
                        );
                    } else {
                        extract_subrect(base_rgba, size, rect, &mut cache.region);
                    }
                    if let Some(h_rect) = hud_rect
                        && rects_intersect(rect, h_rect)
                    {
                        stamp_hud(&mut cache.region, rect);
                    }
                    // Simulate queue.write_texture(Origin3d { x, y, z: 0 }, &cache.region)
                    let [x, y, w, h] = rect;
                    let row_bytes = w as usize * 4;
                    for ly in 0..h {
                        let dst = (y + ly) as usize * stride + x as usize * 4;
                        let src = ly as usize * row_bytes;
                        gpu_rgba[dst..dst + row_bytes]
                            .copy_from_slice(&cache.region[src..src + row_bytes]);
                    }
                    cache.telemetry.dirty_rects_uploaded += 1;
                    cache.telemetry.bytes_uploaded += cache.region.len() as u64;
                }
                cache.last_paint_key = Some(base_paint_key);
                cache.last_hud_rect = hud_rect;
            }
        }
        decision
    }

    #[cfg(feature = "native")]
    #[test]
    fn dirty_rect_upload_alignment_telemetry_and_simulated_gpu_framebuffer_parity() {
        // 1) Row alignment edge cases (interior, right-edge clamp, narrow surface).
        assert_eq!(
            align_rect_for_upload([10, 12, 100, 20], [2560, 1440]),
            Some([10, 12, 128, 20])
        );
        assert_eq!(
            align_rect_for_upload([2500, 1400, 50, 20], [2560, 1440]),
            Some([2496, 1400, 64, 20])
        );
        assert_eq!(
            align_rect_for_upload([2, 3, 10, 5], [32, 32]),
            Some([0, 3, 32, 5])
        );

        // 2) Full 1440p (14.7 MB) & 4K (33.2 MB) dirty-rect upload parity + <64 KB budget check.
        for size in [[2560u32, 1440u32], [3840u32, 2160u32]] {
            let [w, h] = size;
            let full_bytes = (w as usize) * (h as usize) * 4;
            let mut base = vec![0u8; full_bytes];
            // Seed static HUD panel across left sidebar.
            for y in 40..200u32 {
                for x in 20..220u32 {
                    let off = ((y * w + x) * 4) as usize;
                    base[off..off + 4].copy_from_slice(&[24, 32, 48, 220]);
                }
            }

            let mut cache = DesktopUiUpload::default();
            let mut gpu = Vec::new();
            let key0 = [1u8; 32];

            // Initial upload -> Full.
            let d0 = apply_simulated_upload(
                &mut cache,
                &mut gpu,
                UiOverlayUpload {
                    size,
                    base_rgba: &base,
                    base_paint_key: key0,
                    base_dirty_hints: None,
                    hud_rect: None,
                },
                |_, _| {},
            );
            assert_eq!(d0, MultiHudUploadDecision::Full);
            assert_eq!(gpu, base);
            assert_eq!(cache.telemetry().full_uploads, 1);
            assert_eq!(cache.telemetry().bytes_uploaded, full_bytes as u64);

            // Unchanged frame -> Skip (0 bytes uploaded!).
            let bytes_before = cache.telemetry().bytes_uploaded;
            let d1 = apply_simulated_upload(
                &mut cache,
                &mut gpu,
                UiOverlayUpload {
                    size,
                    base_rgba: &base,
                    base_paint_key: key0,
                    base_dirty_hints: Some(&[]),
                    hud_rect: None,
                },
                |_, _| {},
            );
            assert_eq!(d1, MultiHudUploadDecision::Skip);
            assert_eq!(cache.telemetry().bytes_uploaded, bytes_before);
            assert_eq!(cache.telemetry().skipped_frames, 1);

            // Single partial HUD change (120x24 score counter at top-left).
            let mut frame2 = base.clone();
            let score_rect = [16u32, 16, 120, 24];
            for y in 16..40u32 {
                for x in 16..136u32 {
                    let off = ((y * w + x) * 4) as usize;
                    frame2[off..off + 4].copy_from_slice(&[255, 220, 40, 255]);
                }
            }
            let bytes_before = cache.telemetry().bytes_uploaded;
            let d2 = apply_simulated_upload(
                &mut cache,
                &mut gpu,
                UiOverlayUpload {
                    size,
                    base_rgba: &frame2,
                    base_paint_key: [2u8; 32],
                    base_dirty_hints: Some(&[score_rect]),
                    hud_rect: None,
                },
                |_, _| {},
            );
            let uploaded_score = cache.telemetry().bytes_uploaded - bytes_before;
            assert!(
                matches!(d2, MultiHudUploadDecision::SubRects { ref rects, sync_base: true } if rects.len() == 1),
                "expected single sub-rect upload, got {d2:?}"
            );
            assert!(
                uploaded_score < 64 * 1024,
                "single partial HUD upload must be < 64 KB at {size:?}, got {uploaded_score} B"
            );
            assert_eq!(gpu, frame2, "GPU texture mismatch after single HUD update");

            // Opposite-corner dual HUD change (top-left health bar + bottom-right ammo counter).
            let mut frame3 = frame2.clone();
            let hp_rect = [24u32, 60, 140, 18];
            let ammo_rect = [w - 180, h - 48, 120, 20];
            for r in [hp_rect, ammo_rect] {
                for y in r[1]..r[1] + r[3] {
                    for x in r[0]..r[0] + r[2] {
                        let off = ((y * w + x) * 4) as usize;
                        frame3[off..off + 4].copy_from_slice(&[60, 240, 110, 255]);
                    }
                }
            }
            let bytes_before = cache.telemetry().bytes_uploaded;
            let d3 = apply_simulated_upload(
                &mut cache,
                &mut gpu,
                UiOverlayUpload {
                    size,
                    base_rgba: &frame3,
                    base_paint_key: [3u8; 32],
                    base_dirty_hints: Some(&[hp_rect, ammo_rect]),
                    hud_rect: None,
                },
                |_, _| {},
            );
            let uploaded_dual = cache.telemetry().bytes_uploaded - bytes_before;
            assert!(
                matches!(d3, MultiHudUploadDecision::SubRects { ref rects, sync_base: true } if rects.len() == 2),
                "expected 2 disjoint sub-rects instead of full upload, got {d3:?}"
            );
            assert!(
                uploaded_dual < 64 * 1024,
                "dual opposite-corner HUD upload must be < 64 KB at {size:?}, got {uploaded_dual} B"
            );
            assert_eq!(
                gpu, frame3,
                "GPU texture mismatch after opposite-corner dual HUD update"
            );
            assert_eq!(cache.telemetry().full_uploads, 1);
            assert_eq!(cache.telemetry().dirty_rects_uploaded, 3);
        }
    }

    #[cfg(feature = "native")]
    #[test]
    fn bench_dirty_ui_upload_bytes_and_timing_before_vs_after() {
        use std::time::Instant;

        for (label, size) in [("1440p", [2560u32, 1440u32]), ("4K", [3840u32, 2160u32])] {
            let [w, h] = size;
            let full_bytes = (w as usize) * (h as usize) * 4;
            let mut frame_a = vec![0u8; full_bytes];
            let mut frame_b = vec![0u8; full_bytes];
            let score_rect = [16u32, 16, 120, 24];
            for y in score_rect[1]..score_rect[1] + score_rect[3] {
                for x in score_rect[0]..score_rect[0] + score_rect[2] {
                    let off = ((y * w + x) * 4) as usize;
                    frame_a[off..off + 4].copy_from_slice(&[240, 240, 240, 255]);
                    frame_b[off..off + 4].copy_from_slice(&[255, 200, 40, 255]);
                }
            }

            let iters = 20u32;
            // Before: full-frame staging copy + full-frame upload every tick.
            let mut full_gpu = vec![0u8; full_bytes];
            let t_before = Instant::now();
            let mut before_bytes = 0u64;
            for i in 0..iters {
                let src = if i % 2 == 0 { &frame_a } else { &frame_b };
                full_gpu.copy_from_slice(src);
                before_bytes += full_bytes as u64;
            }
            let before_ms = t_before.elapsed().as_secs_f64() * 1000.0 / f64::from(iters);

            // After: DesktopUiUpload dirty-rect hints (partial HUD updates).
            let mut cache = DesktopUiUpload::default();
            let mut dirty_gpu = Vec::new();
            apply_simulated_upload(
                &mut cache,
                &mut dirty_gpu,
                UiOverlayUpload {
                    size,
                    base_rgba: &frame_b,
                    base_paint_key: [0u8; 32],
                    base_dirty_hints: None,
                    hud_rect: None,
                },
                |_, _| {},
            );
            let start_bytes = cache.telemetry().bytes_uploaded;
            let t_after = Instant::now();
            for i in 0..iters {
                let src = if i % 2 == 0 { &frame_a } else { &frame_b };
                let key = [(i as u8).wrapping_add(1); 32];
                apply_simulated_upload(
                    &mut cache,
                    &mut dirty_gpu,
                    UiOverlayUpload {
                        size,
                        base_rgba: src,
                        base_paint_key: key,
                        base_dirty_hints: Some(&[score_rect]),
                        hud_rect: None,
                    },
                    |_, _| {},
                );
            }
            let after_ms = t_after.elapsed().as_secs_f64() * 1000.0 / f64::from(iters);
            let after_bytes = cache.telemetry().bytes_uploaded - start_bytes;

            // Unchanged steady-state frames: 0 bytes!
            let steady_start = cache.telemetry().bytes_uploaded;
            let last_key = [(iters as u8); 32];
            for _ in 0..iters {
                apply_simulated_upload(
                    &mut cache,
                    &mut dirty_gpu,
                    UiOverlayUpload {
                        size,
                        base_rgba: &frame_b,
                        base_paint_key: last_key,
                        base_dirty_hints: Some(&[]),
                        hud_rect: None,
                    },
                    |_, _| {},
                );
            }
            let unchanged_bytes = cache.telemetry().bytes_uploaded - steady_start;

            assert_eq!(
                dirty_gpu, full_gpu,
                "{label} final GPU framebuffer mismatch"
            );
            let before_per_frame = before_bytes / u64::from(iters);
            let after_per_frame = after_bytes / u64::from(iters);
            assert_eq!(unchanged_bytes, 0);
            assert!(
                after_per_frame < 64 * 1024,
                "{label}: expected <64 KB/frame, got {after_per_frame}"
            );
            eprintln!(
                "[ui_upload bench {label}] before: {before_per_frame} B/frame ({before_ms:.3} ms) | after partial: {after_per_frame} B/frame ({after_ms:.3} ms) | after unchanged: 0 B/frame"
            );
        }
    }
}
