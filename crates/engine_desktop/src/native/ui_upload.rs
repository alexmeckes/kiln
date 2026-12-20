//! Shared 64x64 tile dirty-rectangle detection and region packing for host UI overlays.
//! Used by both the desktop native window (`window.rs`) and mobile hosts (`mobile/ui_scale.rs`)
//! to avoid re-uploading an entire full-window RGBA texture when only a small HUD region changes.

#[cfg(feature = "native")]
use crate::Result;
#[cfg(feature = "native")]
use engine_render::SceneRenderer;

/// Tile edge length (in pixels) for dirty-rectangle bounding scans.
pub(crate) const TILE: u32 = 64;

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
#[allow(clippy::too_many_arguments)]
fn scan_tile_strip(
    previous: &[u8],
    current: &[u8],
    width: u32,
    height: u32,
    stride: usize,
    tiles_x: u32,
    ty: u32,
    known_x: Option<(u32, u32)>,
) -> Option<(u32, u32)> {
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
                    *slot = scan_tile_strip(
                        previous, current, width, height, stride, tiles_x, ty, None,
                    );
                }
            });
            merge_strip_bounds(slots)
        } else {
            let mut heap_slots = vec![None; strip_count];
            engine_model::parallel::for_each_chunk_mut(&mut heap_slots, 1, |start_ty, chunk| {
                for (offset, slot) in chunk.iter_mut().enumerate() {
                    let ty = (start_ty + offset) as u32;
                    *slot = scan_tile_strip(
                        previous, current, width, height, stride, tiles_x, ty, None,
                    );
                }
            });
            merge_strip_bounds(&heap_slots)
        }
    } else {
        let mut bounds: Option<[u32; 4]> = None;
        for ty in 0..tiles_y {
            let known_x = bounds.map(|[x0, x1, _, _]| (x0, x1));
            if let Some((sx0, sx1)) = scan_tile_strip(
                previous, current, width, height, stride, tiles_x, ty, known_x,
            ) {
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
#[cfg(feature = "native")]
pub(crate) fn union_rect(a: [u32; 4], b: [u32; 4]) -> [u32; 4] {
    let x0 = a[0].min(b[0]);
    let y0 = a[1].min(b[1]);
    let x1 = a[0].saturating_add(a[2]).max(b[0].saturating_add(b[2]));
    let y1 = a[1].saturating_add(a[3]).max(b[1].saturating_add(b[3]));
    [x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0)]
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

#[cfg(feature = "native")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UploadDecision {
    Skip,
    Full,
    Region([u32; 4]),
}

/// Fast-path upload plan when combining an application UI overlay with the
/// host-only F3 diagnostics HUD.
#[cfg(feature = "native")]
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

/// Desktop dirty-rect cache: uploads only changed 64x64 tile bounding boxes via
/// `SceneRenderer::set_ui_overlay_region` when dimensions match and the dirty area is
/// at most half of the surface, falling back to full uploads on resize/device-loss.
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
}

#[cfg(feature = "native")]
impl DesktopUiUpload {
    pub(crate) fn invalidate(&mut self) {
        self.valid = false;
        self.last_paint_key = None;
        self.last_hud_rect = None;
        if self.region.capacity() > MAX_RETAINED_REGION_BYTES {
            self.region = Vec::new();
        }
    }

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

    /// Upload the base UI overlay optionally composited with an F3 HUD inside
    /// only the minimal sub-rectangle. Restores covered base pixels cleanly
    /// when `hud_rect` shrinks or toggles to `None`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn upload_with_hud<F>(
        &mut self,
        renderer: &mut SceneRenderer,
        size: [u32; 2],
        base_rgba: &[u8],
        base_paint_key: [u8; 32],
        hud_rect: Option<[u32; 4]>,
        scratch: &mut Vec<u8>,
        stamp_hud: F,
    ) -> Result<()>
    where
        F: FnOnce(&mut [u8], [u32; 4]),
    {
        match self.decide_hud(size, base_rgba, base_paint_key, hud_rect) {
            HudUploadDecision::Skip => {
                renderer.mark_ui_overlay_skipped();
                self.last_paint_key = Some(base_paint_key);
                self.last_hud_rect = hud_rect;
                Ok(())
            }
            HudUploadDecision::Full => {
                let outcome = if hud_rect.is_some() {
                    scratch.clear();
                    scratch.extend_from_slice(base_rgba);
                    stamp_hud(scratch, [0, 0, size[0], size[1]]);
                    renderer.set_ui_overlay(size[0], size[1], scratch)
                } else {
                    renderer.set_ui_overlay(size[0], size[1], base_rgba)
                };
                if outcome.is_ok() {
                    self.previous.clear();
                    self.previous.extend_from_slice(base_rgba);
                    self.previous_size = size;
                    self.last_paint_key = Some(base_paint_key);
                    self.last_hud_rect = hud_rect;
                    self.valid = true;
                } else {
                    self.invalidate();
                }
                outcome
            }
            HudUploadDecision::SubRect { rect, sync_base } => {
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
                if hud_rect.is_some() {
                    stamp_hud(&mut self.region, rect);
                }
                let outcome = renderer.set_ui_overlay_region(
                    [rect[0], rect[1]],
                    [rect[2], rect[3]],
                    &self.region,
                );
                if outcome.is_ok() {
                    self.last_paint_key = Some(base_paint_key);
                    self.last_hud_rect = hud_rect;
                } else {
                    self.invalidate();
                }
                outcome
            }
        }
    }

    #[allow(dead_code)]
    pub(crate) fn upload_keyed(
        &mut self,
        renderer: &mut SceneRenderer,
        size: [u32; 2],
        rgba: &[u8],
        paint_key: Option<[u8; 32]>,
    ) -> Result<()> {
        if let Some(key) = paint_key {
            let mut empty = Vec::new();
            return self.upload_with_hud(renderer, size, rgba, key, None, &mut empty, |_, _| {});
        }
        let decision = self.decide_keyed(size, rgba, None);
        match decision {
            UploadDecision::Skip => {
                renderer.mark_ui_overlay_skipped();
                Ok(())
            }
            UploadDecision::Full => {
                let outcome = renderer.set_ui_overlay(size[0], size[1], rgba);
                if outcome.is_ok() {
                    self.previous.clear();
                    self.previous.extend_from_slice(rgba);
                    self.previous_size = size;
                    self.last_paint_key = None;
                    self.last_hud_rect = None;
                    self.valid = true;
                } else {
                    self.invalidate();
                }
                outcome
            }
            UploadDecision::Region(rect) => {
                pack_and_sync_region(&mut self.previous, rgba, size, rect, &mut self.region);
                let outcome = renderer.set_ui_overlay_region(
                    [rect[0], rect[1]],
                    [rect[2], rect[3]],
                    &self.region,
                );
                if outcome.is_ok() {
                    self.last_paint_key = None;
                    self.last_hud_rect = None;
                } else {
                    self.invalidate();
                }
                outcome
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
}
