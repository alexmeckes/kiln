//! Device-scale UI rasterization and upload (H10, H11). Layout stays in points; the raster
//! is painted at the device scale divided by the setting's divisor (or, for an `engine.ui_grid@1`
//! scene, at the grid's own pixels), and the GPU draws it back ×divisor from the safe-area origin.
//! A frame whose content key is unchanged does no work; a changed one uploads only the 64×64
//! tiles that differ from the raster the overlay already holds.
use super::{core::UiViewport, world_ui::UiWorldProjections};
use crate::{
    Result, UiRaster, UiRasterFilter, UiRasterMode,
    native_ui::{NativeUi, NativeUiFrame, NativeUiImages, PixelFit, RasterOptions},
};
use engine_core::EngineWorld;
use engine_render::SceneRenderer;
use serde::Serialize;

use crate::native::ui_upload::dirty_rect;
/// `NativeUi`'s limits (4,096 per side, 8 Mi pixels): a larger raster takes a larger divisor.
const MAX_SIDE: u32 = 4096;
const MAX_PIXELS: u64 = 8 * 1024 * 1024;

/// What H10 produced and H11 uploads. Borrows the painter's frame; no pixels are copied.
pub(crate) struct UiPaint<'a> {
    frame: &'a NativeUiFrame,
    view: UiViewport,
    /// Where the raster goes: top-left in surface pixels, the ×divisor and the sampler.
    origin_px: [u32; 2],
    divisor: u32,
    nearest: bool,
    key: ContentKey,
    /// The overlay must change (a new content key, or the cache was dropped).
    pub changed: bool,
    /// The raster rectangle `[x, y, w, h]` that differs from the overlay's; `None` when none does.
    pub dirty: Option<[u32; 4]>,
}

#[derive(Serialize, Default, Clone, Copy)]
pub(crate) struct UiScaleStats {
    /// Frames whose UI was painted (the painter's display list or parameters changed).
    pub rasters: u64,
    /// Uploads that reached the renderer, full or partial.
    pub uploads: u64,
    /// Frames that needed no upload.
    pub skipped: u64,
    pub upload_bytes: u64,
    /// The last uploaded raster rectangle `[x, y, w, h]`.
    pub last_dirty: Option<[u32; 4]>,
    /// The raster-to-surface divisor in use (a grid scene's own `d`).
    pub divisor: u32,
    /// Raster pixels per layout point.
    pub raster_scale: f32,
    /// `invalidate()` calls: overlays lost while the host kept its devices (memory warnings and
    /// renderer re-admission after a loss). An attach or a resume does not count.
    pub invalidations: u64,
}

/// Everything that decides what the overlay shows. Equal keys mean an equal overlay.
#[derive(Clone, Copy, PartialEq, Debug)]
struct ContentKey {
    paint: [u8; 32],
    surface_px: [u32; 2],
    origin_px: [u32; 2],
    size_pt: [f64; 2],
    divisor: u32,
    nearest: bool,
    fit: Option<(u32, [i32; 2])>,
}

/// How a setting maps onto this surface.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Plan {
    divisor: u32,
    /// Paint rect edges and text baselines on whole raster pixels.
    snap: bool,
    /// Draw the raster ×divisor with the nearest sampler.
    nearest: bool,
}

/// The divisor table (mobile-hosts.md "Device-scale UI rasterization"): `k` is the pixel mode's
/// integer fit, `None` while pixel mode is off or the receipt is not read yet.
fn plan(raster: &UiRaster, k: Option<u32>) -> Plan {
    let pixel = |divisor: u32, nearest| Plan {
        divisor: divisor.max(1),
        snap: true,
        nearest,
    };
    match (raster.mode, k) {
        (UiRasterMode::Divisor, k) => {
            let n = raster.divisor.unwrap_or(1);
            pixel(
                k.map_or(n, |k| n.min(k)),
                raster.filter == UiRasterFilter::Nearest,
            )
        }
        (UiRasterMode::World, Some(k)) => pixel(k, true),
        (UiRasterMode::WorldHalf, Some(k)) => pixel((k / 2).max(1), true),
        _ => Plan {
            divisor: 1,
            snap: false,
            nearest: false,
        },
    }
}

/// The smallest divisor at least `divisor` whose raster fits the overlay limits.
fn bounded_divisor(surface: [u32; 2], divisor: u32) -> u32 {
    (divisor.max(1)..)
        .find(|d| {
            let side = surface.map(|v| v.div_ceil(*d));
            side.iter().all(|s| *s <= MAX_SIDE)
                && u64::from(side[0]) * u64::from(side[1]) <= MAX_PIXELS
        })
        .unwrap_or(divisor)
}

/// The UI layout device: the safe area as the surface, and the pixel receipt's grid origin
/// relative to the safe-area origin.
fn device(
    view: &UiViewport,
    ui_surface: [u32; 2],
    fit: Option<PixelFit>,
) -> engine_features::UiLayoutDevice {
    let origin = origin_px(view).map(|v| v as i32);
    PixelFit::device(
        fit.map(|fit| PixelFit {
            k: fit.k,
            origin: [fit.origin[0] - origin[0], fit.origin[1] - origin[1]],
        }),
        ui_surface,
        view.scale as f32,
    )
}

fn origin_px(view: &UiViewport) -> [u32; 2] {
    view.origin_pt.map(|v| (v * view.scale).round() as u32)
}

/// The pixel receipt (`capabilities_json()["pixel"]`) read lazily: it has a fit only after a
/// frame was drawn with the current pipeline and surface, so it is re-read once after a drawn
/// frame while stale, never per frame. Mirrors the desktop window's `pixel_fit_stale`.
struct FitCache {
    fit: Option<PixelFit>,
    stale: bool,
    /// The renderer's frame count when the overlay was last uploaded (before that frame's draw).
    frames: u32,
}
impl FitCache {
    fn new() -> Self {
        Self {
            fit: None,
            stale: true,
            frames: 0,
        }
    }
    /// After a draw: re-read the receipt when stale and a frame was really drawn since the last
    /// upload. Returns whether the fit changed.
    fn refresh(&mut self, frames: u32, receipt: impl FnOnce() -> Option<PixelFit>) -> bool {
        if !self.stale || frames == self.frames {
            return false;
        }
        self.stale = false;
        let fit = receipt();
        std::mem::replace(&mut self.fit, fit) != fit
    }
}

/// What `upload` sends, decided without a device.
#[derive(Debug, PartialEq)]
enum Action {
    Nothing,
    Full,
    Region([u32; 4]),
}

pub(crate) struct UiScale {
    raster: UiRaster,
    options: RasterOptions,
    stats: UiScaleStats,
    fit: FitCache,
    /// The raster the overlay holds, kept to diff the next one against.
    previous: Vec<u8>,
    previous_size: [u32; 2],
    /// The key of the overlay's content; `None` after `invalidate()`.
    uploaded: Option<ContentKey>,
    painted: Option<[u8; 32]>,
    /// The viewport the fit was last read for.
    viewport: Option<([u32; 2], [f64; 2], u64)>,
    region: Vec<u8>,
    warned: bool,
}
impl UiScale {
    pub fn new(raster: UiRaster) -> Self {
        let options = RasterOptions {
            aliased_fonts: raster.aliased_fonts.iter().cloned().collect(),
            nearest_images: raster.nearest_images.iter().cloned().collect(),
            snap: false,
            // The surface is larger than the safe area the UI is laid out in.
            bleed: true,
        };
        Self {
            raster,
            options,
            stats: UiScaleStats::default(),
            fit: FitCache::new(),
            previous: Vec::new(),
            previous_size: [0; 2],
            uploaded: None,
            painted: None,
            viewport: None,
            region: Vec::new(),
            warned: false,
        }
    }
    /// H10: lay out and raster the UI for the safe area.
    pub fn paint<'a>(
        &mut self,
        ui: &'a mut NativeUi,
        world: &EngineWorld,
        view: &UiViewport,
        anchors: &UiWorldProjections,
        images: &NativeUiImages,
    ) -> Result<UiPaint<'a>> {
        let ui_surface = view
            .size_pt
            .map(|v| (v * view.scale).round().max(1.) as u32);
        let viewport = (view.surface_px, view.size_pt, view.scale.to_bits());
        if self.viewport.replace(viewport) != Some(viewport) {
            self.fit.stale = true;
        }
        let mut plan = plan(&self.raster, self.fit.fit.map(|fit| fit.k));
        let bounded = bounded_divisor(ui_surface, plan.divisor);
        if bounded != plan.divisor {
            if !std::mem::replace(&mut self.warned, true) {
                eprintln!(
                    "Native UI: a {}x{} raster exceeds the overlay limits; using divisor {bounded}",
                    ui_surface[0], ui_surface[1]
                );
            }
            plan.divisor = bounded;
        }
        ui.set_device(Some(device(view, ui_surface, self.fit.fit)));
        self.options.snap = plan.snap;
        let raster_scale = view.scale as f32 / plan.divisor as f32;
        let frame = ui.render_scaled(
            world,
            // A grid scene paints its own pixels and uses this only for the raster bounds.
            view.size_pt.map(|v| (v as u32).max(1)),
            raster_scale,
            &self.options,
            images,
            anchors,
        )?;
        Ok(self.account(frame, view, plan))
    }
    /// Compare the frame with what the overlay holds. No device is involved.
    fn account<'a>(
        &mut self,
        frame: &'a NativeUiFrame,
        view: &UiViewport,
        plan: Plan,
    ) -> UiPaint<'a> {
        let safe = origin_px(view);
        // A grid scene's raster is its own pixel grid drawn ×d at the grid's origin.
        let (origin, divisor, nearest) = match &frame.layout.grid {
            Some(grid) => (
                [safe[0] + grid.origin[0], safe[1] + grid.origin[1]],
                grid.divisor,
                true,
            ),
            None => (safe, plan.divisor, plan.nearest || frame.bitmap_text),
        };
        let key = ContentKey {
            paint: frame.paint_key,
            surface_px: view.surface_px,
            origin_px: origin,
            size_pt: view.size_pt,
            divisor,
            nearest,
            fit: self.fit.fit.map(|fit| (fit.k, fit.origin)),
        };
        if self.painted.replace(frame.paint_key) != Some(frame.paint_key) {
            self.stats.rasters += 1;
        }
        self.stats.divisor = divisor;
        self.stats.raster_scale = frame.raster_scale;
        let size = [frame.width, frame.height];
        let changed = self.uploaded != Some(key);
        let dirty = changed.then(|| {
            if self.previous_size == size && self.previous.len() == frame.rgba.len() {
                dirty_rect(&self.previous, &frame.rgba, size)
            } else {
                Some([0, 0, size[0], size[1]])
            }
        });
        UiPaint {
            frame,
            view: *view,
            origin_px: origin,
            divisor,
            nearest,
            key,
            changed,
            dirty: dirty.flatten(),
        }
    }
    /// Decide what to send and move the cache to the frame's raster.
    fn commit(&mut self, paint: &UiPaint<'_>) -> Action {
        let frame = paint.frame;
        let size = [frame.width, frame.height];
        let send = match paint.dirty {
            _ if !paint.changed => Action::Nothing,
            None => Action::Nothing,
            Some(rect) if rect == [0, 0, size[0], size[1]] => Action::Full,
            Some(rect) => Action::Region(rect),
        };
        match &send {
            Action::Nothing => {
                if paint.changed {
                    self.uploaded = Some(paint.key);
                }
                self.stats.skipped += 1;
            }
            Action::Full => {
                self.previous.clear();
                self.previous.extend_from_slice(&frame.rgba);
                self.previous_size = size;
            }
            Action::Region(rect) => {
                crate::native::ui_upload::pack_and_sync_region(
                    &mut self.previous,
                    &frame.rgba,
                    size,
                    *rect,
                    &mut self.region,
                );
            }
        }
        if send != Action::Nothing {
            let rect = match &send {
                Action::Region(rect) => *rect,
                _ => [0, 0, size[0], size[1]],
            };
            self.stats.uploads += 1;
            self.stats.upload_bytes += u64::from(rect[2]) * u64::from(rect[3]) * 4;
            self.stats.last_dirty = Some(rect);
            self.uploaded = Some(paint.key);
        }
        send
    }
    /// H11: place the raster at the safe-area origin and upload what changed.
    pub fn upload(&mut self, renderer: &mut SceneRenderer, paint: &UiPaint<'_>) -> Result<()> {
        self.fit.frames = renderer.frame_count();
        let (frame, view) = (paint.frame, &paint.view);
        let scale = view.scale as f32;
        let mut surfaces = frame.layout.view_surfaces(scale)?;
        // A grid scene's surfaces start on the drawn corner, like its raster.
        let origin = match frame.layout.grid {
            Some(_) => origin_px(view).map(|v| v as f32),
            None => view.origin_pt.map(|v| v as f32 * scale),
        };
        for surface in &mut surfaces {
            for rect in std::iter::once(&mut surface.rect)
                .chain(std::iter::once(&mut surface.clip))
                .chain(surface.masks.iter_mut().map(|m| &mut m.rect))
            {
                rect[0] += origin[0];
                rect[1] += origin[1];
            }
        }
        renderer.set_ui_views(surfaces)?;
        renderer.set_ui_overlay_nearest(paint.nearest);
        renderer.set_ui_overlay_placement(paint.origin_px, paint.divisor);
        // Every frame: a re-created renderer needs it back even when no pixel changed.
        renderer.set_ui_overlay_bleed(frame.bleed);
        let sent = match self.commit(paint) {
            Action::Nothing => Ok(()),
            Action::Full => renderer.set_ui_overlay(frame.width, frame.height, &frame.rgba),
            Action::Region([x, y, w, h]) => {
                renderer.set_ui_overlay_region([x, y], [w, h], &self.region)
            }
        };
        if let Err(error) = sent {
            // The overlay is unknown now: the next frame sends everything.
            self.uploaded = None;
            self.previous = Vec::new();
            return Err(error);
        }
        Ok(())
    }
    /// After the frame's draw (H13): read the pixel receipt if it went stale and a frame drew.
    pub fn after_draw(&mut self, renderer: &SceneRenderer) {
        self.fit.refresh(renderer.frame_count(), || {
            PixelFit::from_capabilities(&serde_json::from_str(&renderer.capabilities_json()).ok()?)
        });
    }
    /// The render pipeline changed (a prepare): the receipt is stale until a frame draws with it.
    pub fn mark_fit_stale(&mut self) {
        self.fit.stale = true;
    }
    /// Drop the overlay cache so the next frame uploads in full (renderer re-admission, memory
    /// warnings). The painter's own raster stays; only the copy kept for diffing is released.
    pub fn invalidate(&mut self) {
        self.stats.invalidations += 1;
        self.forget_overlay();
    }
    /// The devices were opened afresh (an attach or a resume after a release): the new renderer
    /// holds no overlay, so the next frame uploads in full. Not counted as an invalidation, which
    /// counts overlays lost while the host kept its devices (losses and memory warnings).
    pub fn forget_overlay(&mut self) {
        self.uploaded = None;
        self.previous = Vec::new();
        self.previous_size = [0; 2];
        self.region = Vec::new();
        self.fit.stale = true;
    }
    pub fn stats(&self) -> UiScaleStats {
        self.stats
    }
    /// From `quality.apply` (H12); takes effect at the next `paint`.
    pub fn set_quality_divisor(&mut self, _divisor: u32) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::{
        mobile::core::logical_size,
        mobile_viewport::{rect_minus_insets, ui_viewport},
    };

    fn raster(mode: UiRasterMode, divisor: Option<u32>, filter: UiRasterFilter) -> UiRaster {
        UiRaster {
            mode,
            divisor,
            filter,
            ..Default::default()
        }
    }

    #[test]
    fn the_divisor_table_follows_the_mode_and_the_pixel_fit() {
        let nearest = UiRasterFilter::Nearest;
        let device_mode = raster(UiRasterMode::Device, None, nearest);
        let four = raster(UiRasterMode::Divisor, Some(4), nearest);
        let world = raster(UiRasterMode::World, None, nearest);
        let half = raster(UiRasterMode::WorldHalf, None, nearest);
        for k in 1..=6u32 {
            assert_eq!(plan(&device_mode, Some(k)).divisor, 1);
            assert_eq!(plan(&four, Some(k)).divisor, 4.min(k));
            assert_eq!(plan(&world, Some(k)).divisor, k);
            assert_eq!(plan(&half, Some(k)).divisor, (k / 2).max(1));
        }
        // Pixel mode off (or not read yet): a divisor stands, world modes fall back to device.
        assert_eq!(plan(&four, None).divisor, 4);
        assert_eq!(plan(&world, None).divisor, 1);
        assert_eq!(plan(&half, None).divisor, 1);
        assert!(!plan(&world, None).snap && plan(&world, Some(3)).snap);
        let linear = raster(UiRasterMode::Divisor, Some(2), UiRasterFilter::Linear);
        assert!(!plan(&linear, None).nearest && plan(&four, None).nearest);
    }

    #[test]
    fn an_oversized_surface_takes_the_smallest_larger_divisor() {
        assert_eq!(bounded_divisor([1290, 2796], 1), 1);
        assert_eq!(bounded_divisor([8192, 4000], 1), 2);
        assert_eq!(bounded_divisor([8192, 4000], 3), 3);
    }

    fn view(origin_pt: [f64; 2]) -> UiViewport {
        UiViewport {
            surface_px: [1170, 2532],
            scale: 3.,
            origin_pt,
            size_pt: [390., 800.],
        }
    }

    #[test]
    fn the_fit_is_read_once_after_a_drawn_frame_and_aligned_to_the_safe_area() {
        let mut cache = FitCache::new();
        cache.frames = 7;
        let fit = Some(PixelFit {
            k: 3,
            origin: [650, 10],
        });
        let mut reads = 0;
        // No frame drawn since the upload: not read.
        assert!(!cache.refresh(7, || {
            reads += 1;
            fit
        }));
        assert_eq!(reads, 0);
        assert!(cache.refresh(8, || {
            reads += 1;
            fit
        }));
        // Fresh now: later frames never read it again.
        assert!(!cache.refresh(9, || {
            reads += 1;
            fit
        }));
        assert_eq!((reads, cache.fit), (1, fit));
        // The safe area starts at point (0, 59): 177 px. `align` is the receipt origin minus it.
        let facts = device(&view([0., 59.]), [1170, 2400], cache.fit);
        assert_eq!((facts.pixel_k, facts.align), (Some(3), [650, 10 - 177]));
        assert_eq!(facts.surface, [1170, 2400]);
        assert_eq!(device(&view([0., 59.]), [1170, 2400], None).pixel_k, None);
    }

    fn frame(width: u32, height: u32, key: u8) -> NativeUiFrame {
        NativeUiFrame {
            bitmap_text: false,
            width,
            height,
            rgba: vec![0; (width * height * 4) as usize],
            layout: engine_features::UiLayoutReport {
                grid: None,
                viewport: [width as f32, height as f32],
                elements: Default::default(),
                focus_order: vec![],
                diagnostics: vec![],
                routing: Default::default(),
                popups: Default::default(),
                popup_hover_surfaces: Default::default(),
            },
            raster_scale: 3.,
            paint_key: [key; 32],
            bleed: None,
        }
    }

    #[test]
    fn a_dirty_rectangle_covers_only_the_tiles_of_the_change() {
        let size = [200, 150];
        let previous = vec![0u8; 200 * 150 * 4];
        let mut current = previous.clone();
        assert_eq!(dirty_rect(&previous, &current, size), None);
        // One control inside tile (1, 2): x 64..128, y 128..150.
        for (x, y) in [(70u32, 130u32), (90, 140)] {
            current[((y * 200 + x) * 4) as usize] = 9;
        }
        assert_eq!(
            dirty_rect(&previous, &current, size),
            Some([64, 128, 64, 22])
        );
        // A second control in the last column extends the box to the tile edge, clipped.
        current[((10 * 200 + 199) * 4) as usize] = 9;
        assert_eq!(
            dirty_rect(&previous, &current, size),
            Some([64, 0, 136, 150])
        );
    }

    #[test]
    fn an_unchanged_frame_is_skipped_and_a_change_uploads_its_tiles() {
        let device_raster = UiRaster::default();
        let mut scale = UiScale::new(device_raster);
        let view = view([0., 0.]);
        let plan = plan(&scale.raster, None);
        let mut first = frame(200, 150, 1);

        let paint = scale.account(&first, &view, plan);
        assert!(paint.changed);
        assert_eq!(scale.commit(&paint), Action::Full);
        assert_eq!(scale.stats().uploads, 1);

        // The same key again: nothing to compare, nothing to send.
        let paint = scale.account(&first, &view, plan);
        assert!(!paint.changed && paint.dirty.is_none());
        assert_eq!(scale.commit(&paint), Action::Nothing);
        assert_eq!((scale.stats().uploads, scale.stats().skipped), (1, 1));
        assert_eq!(scale.stats().rasters, 1);

        // A new key with one tile of different pixels.
        first.paint_key = [2; 32];
        first.rgba[((130 * 200 + 70) * 4) as usize] = 255;
        let paint = scale.account(&first, &view, plan);
        assert_eq!(paint.dirty, Some([64, 128, 64, 22]));
        assert_eq!(scale.commit(&paint), Action::Region([64, 128, 64, 22]));
        assert_eq!(scale.stats().upload_bytes, (200 * 150 + 64 * 22) * 4);
        assert_eq!(scale.stats().rasters, 2);
        assert_eq!(scale.region.len(), 64 * 22 * 4);

        // A dropped cache (memory warning, new renderer) sends everything again.
        scale.invalidate();
        let paint = scale.account(&first, &view, plan);
        assert_eq!(scale.commit(&paint), Action::Full);
        assert_eq!(scale.stats().invalidations, 1);
    }

    #[test]
    fn freshly_opened_devices_upload_in_full_without_counting_an_invalidation() {
        let mut scale = UiScale::new(UiRaster::default());
        let view = view([0., 0.]);
        let plan = plan(&scale.raster, None);
        let first = frame(200, 150, 1);
        let paint = scale.account(&first, &view, plan);
        assert_eq!(scale.commit(&paint), Action::Full);

        // A resume opens a new renderer: the unchanged key must not be skipped against it.
        scale.forget_overlay();
        let paint = scale.account(&first, &view, plan);
        assert!(paint.changed);
        assert_eq!(scale.commit(&paint), Action::Full);
        assert_eq!((scale.stats().uploads, scale.stats().invalidations), (2, 0));
    }

    /// One button, on an `engine.ui_grid@1` scene when `grid` is set.
    fn button_scene(grid: bool) -> engine_core::Engine {
        const GRID: &str = "d8000000-0000-4000-8000-000000000001";
        const BUTTON: &str = "d8000000-0000-4000-8000-000000000002";
        let mut builder = engine_core::EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin).unwrap();
        let mut scene = serde_json::json!({"schema_version":1,
            "id":"d8000000-0000-4000-8000-000000000000","label":"Grid",
            "entities":{
                BUTTON:{"label":"Button","parent":null,"components":{
                    engine_features::UI:{"kind":"button","text":"","rect":[4,4,24,12],
                        "background":[0.9,0.1,0.1,1.0]}}}}});
        if grid {
            scene["entities"][GRID] = serde_json::json!({"label":"Grid","parent":null,
                "components":{engine_features::UI_GRID:{"unit":"world"}}});
        }
        builder
            .build(serde_json::from_value(scene).unwrap(), 1)
            .unwrap()
    }

    #[test]
    fn a_grid_scene_takes_the_receipt_k_as_its_divisor_and_ignores_the_raster_scale() {
        let engine = button_scene(true);
        // Safe area from point (0, 59) at 3x: 177 px. The receipt's origin is the pixel grid's.
        let view = view([0., 59.]);
        let fit = Some(PixelFit {
            k: 3,
            origin: [650, 10],
        });
        let ui_surface = [1170, 2400];
        let mut ui = NativeUi::new();
        ui.set_device(Some(device(&view, ui_surface, fit)));
        // The raster scale a divisor-4 setting would ask for; a grid frame paints in its own pixels.
        let frame = ui
            .render_scaled(
                engine.world(),
                view.size_pt.map(|v| v as u32),
                view.scale as f32 / 4.,
                &RasterOptions::default(),
                &NativeUiImages::new(),
                &UiWorldProjections::new(),
            )
            .unwrap();
        let grid = frame.layout.grid.as_ref().expect("a grid report");
        assert_eq!((frame.raster_scale, grid.divisor), (1., 3));

        let mut scale = UiScale::new(UiRaster::default());
        let plan = plan(&scale.raster, Some(3));
        let paint = scale.account(frame, &view, plan);
        let safe = origin_px(&view);
        assert_eq!((paint.divisor, paint.nearest), (3, true));
        assert_eq!(
            paint.origin_px,
            [safe[0] + grid.origin[0], safe[1] + grid.origin[1]]
        );
        assert_eq!(scale.stats().divisor, 3);
    }

    #[test]
    fn a_grid_scene_fills_the_safe_area_to_its_last_pixel() {
        // The view and the raster of a 2.625x phone with no pixel receipt: `d` = 4 on a grid.
        let paint = |surface: [u32; 2], insets, grid| {
            let rect = rect_minus_insets(surface[0] as i32, surface[1] as i32, insets);
            let viewport = ui_viewport(logical_size(surface, 2.625), 2.625, rect, grid)
                .unwrap()
                .expect("a safe area");
            let view = UiViewport {
                surface_px: surface,
                scale: 2.625,
                origin_pt: viewport.origin,
                size_pt: viewport.size,
            };
            let engine = button_scene(grid);
            let mut ui = NativeUi::new();
            let mut scale = UiScale::new(UiRaster::default());
            let paint = scale
                .paint(
                    &mut ui,
                    engine.world(),
                    &view,
                    &UiWorldProjections::new(),
                    &NativeUiImages::new(),
                )
                .unwrap();
            (
                paint.origin_px,
                paint.divisor,
                [paint.frame.width, paint.frame.height],
                paint.frame.raster_scale,
            )
        };
        // 270 columns from x = 0 reach pixel 1080.
        assert_eq!(
            paint([1080, 2400], [0, 132, 0, 63], true),
            ([0, 132], 4, [270, 551], 1.)
        );
        // A cutout at the left: 567 columns from x = 132 reach pixel 2400.
        assert_eq!(
            paint([2400, 1080], [132, 0, 0, 0], true),
            ([132, 0], 4, [567, 270], 1.)
        );
        // Without a grid the safe area stays in whole points.
        assert_eq!(
            paint([1080, 2400], [0, 132, 0, 63], false),
            ([0, 134], 1, [1079, 2203], 2.625)
        );
    }

    #[test]
    fn a_backdrop_dims_the_insets_without_a_seam() {
        const PANEL: &str = "d8000000-0000-4000-8000-000000000003";
        const BACKDROP: &str = "d8000000-0000-4000-8000-000000000004";
        let scene = |grid: bool| {
            const GRID: &str = "d8000000-0000-4000-8000-000000000001";
            let mut builder = engine_core::EngineBuilder::new();
            builder.add_plugin(engine_features::FeaturesPlugin).unwrap();
            let full = serde_json::json!({"kind":"percent","value":100});
            let mut scene = serde_json::json!({"schema_version":1,
                "id":"d8000000-0000-4000-8000-000000000000","label":"Backdrop",
                "entities":{
                    PANEL:{"label":"Panel","parent":null,"components":{
                        engine_features::UI:{"text":"","rect":[0,0,2000,12],"anchor":"bottom_left",
                            "background":[0.1,0.6,0.9,1.0]}}},
                    BACKDROP:{"label":"Backdrop","parent":null,"components":{
                        engine_features::UI:{"kind":"button","text":"","z_index":1,
                            "background":[0.8,0.2,0.1,0.55]},
                        engine_features::UI_LAYOUT:{"width":full,"height":full}}}}});
            if grid {
                scene["entities"][GRID] = serde_json::json!({"label":"Grid","parent":null,
                    "components":{engine_features::UI_GRID:{"unit":"world"}}});
            }
            builder
                .build(serde_json::from_value(scene).unwrap(), 1)
                .unwrap()
        };
        for (surface, insets, grid) in [
            ([270, 600], [0, 33, 0, 16], false),
            ([270, 600], [0, 33, 0, 16], true),
            ([600, 270], [33, 0, 0, 16], false),
        ] {
            let rect = rect_minus_insets(surface[0] as i32, surface[1] as i32, insets);
            let viewport = ui_viewport(logical_size(surface, 2.625), 2.625, rect, grid)
                .unwrap()
                .expect("a safe area");
            let view = UiViewport {
                surface_px: surface,
                scale: 2.625,
                origin_pt: viewport.origin,
                size_pt: viewport.size,
            };
            let mut renderer =
                pollster::block_on(SceneRenderer::create_native_offscreen(surface)).unwrap();
            renderer.set_grid(false);
            renderer.set_gizmos(false);
            let mut ui = NativeUi::new();
            let mut scale = UiScale::new(UiRaster::default());
            let shown = scene(grid);
            let mut draw = |alpha: Option<f32>| {
                let engine = shown
                    .edited_candidate(|world| {
                        let backdrop = world
                            .get_mut::<engine_features::UiElement>(BACKDROP)
                            .unwrap();
                        backdrop.visible = alpha.is_some();
                        backdrop.background[3] = alpha.unwrap_or(0.);
                        Ok(())
                    })
                    .unwrap();
                let paint = scale
                    .paint(
                        &mut ui,
                        engine.world(),
                        &view,
                        &UiWorldProjections::new(),
                        &NativeUiImages::new(),
                    )
                    .unwrap();
                scale.upload(&mut renderer, &paint).unwrap();
                let frame = paint.frame;
                // The raster on the surface, and the first surface row of the panel in it.
                let [x0, y0] = paint.origin_px;
                let x1 = x0 + frame.width * paint.divisor;
                let y1 = y0 + frame.height * paint.divisor;
                let top = frame.layout.elements[PANEL].rect[1] * frame.raster_scale;
                let panel = y0 + top.floor() as u32 * paint.divisor;
                renderer.draw_entities(&[], &[]).unwrap();
                let rgba = renderer.capture_rgba().unwrap().rgba;
                // The colours outside the raster, and inside it above the panel.
                let mut outside = std::collections::BTreeSet::new();
                let mut inside = std::collections::BTreeSet::new();
                for (index, pixel) in rgba.as_chunks::<4>().0.iter().enumerate() {
                    let (x, y) = (index as u32 % surface[0], index as u32 / surface[0]);
                    if !((x0..x1).contains(&x) && (y0..y1).contains(&y)) {
                        outside.insert(*pixel);
                    } else if y < panel {
                        inside.insert(*pixel);
                    }
                }
                (rgba, outside, inside)
            };
            let case = format!("{surface:?} grid {grid}");

            let (hidden, outside, _) = draw(None);
            assert_eq!(outside.len(), 1, "{case}: a plain scene behind the UI");
            let plain = *outside.first().unwrap();

            let [strong, weak] = [0.55, 0.3].map(|alpha| {
                let (_, outside, inside) = draw(Some(alpha));
                assert_eq!(outside.len(), 1, "{case} at {alpha}: {outside:?}");
                assert_eq!(outside, inside, "{case} at {alpha}");
                *outside.first().unwrap()
            });
            assert!(strong != plain && weak != plain && strong != weak, "{case}");
            for channel in 0..3 {
                let range =
                    plain[channel].min(strong[channel])..=plain[channel].max(strong[channel]);
                assert!(
                    range.contains(&weak[channel]),
                    "{case}: {plain:?} {weak:?} {strong:?}"
                );
            }

            assert_eq!(draw(None).0, hidden, "{case}: the bands are gone");
        }
    }
}
