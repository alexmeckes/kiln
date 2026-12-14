//! Shared 64x64 tile dirty-rectangle detection and region packing for host UI overlays.
//! Used by both the desktop native window (`window.rs`) and mobile hosts (`mobile/ui_scale.rs`)
//! to avoid re-uploading an entire full-window RGBA texture when only a small HUD region changes.

#[cfg(feature = "native")]
use crate::Result;
#[cfg(feature = "native")]
use engine_render::SceneRenderer;

/// Tile edge length (in pixels) for dirty-rectangle bounding scans.
pub(crate) const TILE: u32 = 64;

/// Compute the bounding rectangle `[x, y, w, h]` of 64x64 tiles that differ between
/// `previous` and `current`, or `None` when both `size[0] x size[1]` RGBA8 buffers match.
pub(crate) fn dirty_rect(previous: &[u8], current: &[u8], size: [u32; 2]) -> Option<[u32; 4]> {
    let [width, height] = size;
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))?;
    if previous.len() != expected || current.len() != expected || width == 0 || height == 0 {
        return Some([0, 0, width, height]);
    }
    if previous == current {
        return None;
    }
    let stride = width as usize * 4;
    let mut bounds: Option<[u32; 4]> = None; // min/max tile x, min/max tile y
    for ty in 0..height.div_ceil(TILE) {
        let rows = ty * TILE..((ty + 1) * TILE).min(height);
        for tx in 0..width.div_ceil(TILE) {
            let columns = (tx * TILE) as usize * 4..(((tx + 1) * TILE).min(width)) as usize * 4;
            let differs = rows.clone().any(|y| {
                let row = y as usize * stride;
                previous[row + columns.start..row + columns.end]
                    != current[row + columns.start..row + columns.end]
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

/// Copy a sub-rectangle `[x, y, w, h]` from `current` into packed `region` bytes and
/// synchronize `previous` in place.
#[cfg(feature = "native")]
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
    region.clear();
    region.reserve(row_bytes * h as usize);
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

/// Desktop dirty-rect cache: uploads only changed 64x64 tile bounding boxes via
/// `SceneRenderer::set_ui_overlay_region` when dimensions match and the dirty area is
/// at most half of the surface, falling back to full uploads on resize/device-loss.
#[cfg(feature = "native")]
#[derive(Default)]
pub(crate) struct DesktopUiUpload {
    previous: Vec<u8>,
    previous_size: [u32; 2],
    last_paint_key: Option<[u8; 32]>,
    region: Vec<u8>,
    valid: bool,
}

#[cfg(feature = "native")]
impl DesktopUiUpload {
    pub(crate) fn invalidate(&mut self) {
        self.valid = false;
        self.last_paint_key = None;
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
            && paint_key.is_some()
            && self.last_paint_key == paint_key
        {
            return UploadDecision::Skip;
        }
        self.decide(size, rgba)
    }

    #[allow(dead_code)]
    pub(crate) fn upload(
        &mut self,
        renderer: &mut SceneRenderer,
        size: [u32; 2],
        rgba: &[u8],
    ) -> Result<()> {
        self.upload_keyed(renderer, size, rgba, None)
    }

    pub(crate) fn upload_keyed(
        &mut self,
        renderer: &mut SceneRenderer,
        size: [u32; 2],
        rgba: &[u8],
        paint_key: Option<[u8; 32]>,
    ) -> Result<()> {
        let decision = self.decide_keyed(size, rgba, paint_key);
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
                    self.last_paint_key = paint_key;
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
                    self.last_paint_key = paint_key;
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
}
