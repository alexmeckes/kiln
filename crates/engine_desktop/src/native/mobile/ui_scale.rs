//! Device-scale UI rasterization and upload (H10, H11; MH-06). The stub is today's behavior: the
//! raster is made at logical size, copied at the safe-area origin and uploaded in full every frame.
use super::{core::UiViewport, world_ui::UiWorldProjections};
use crate::{
    Result,
    native_ui::{NativeUi, NativeUiFrame, NativeUiImages},
};
use engine_core::EngineWorld;
use engine_render::SceneRenderer;
use serde::Serialize;

/// What H10 produced and H11 uploads. Borrows the painter's frame; no pixels are copied.
pub(crate) struct UiPaint<'a> {
    frame: &'a NativeUiFrame,
    view: UiViewport,
    /// The safe area in physical pixels.
    ui_surface: [u32; 2],
}

#[derive(Serialize, Default, Clone, Copy)]
pub(crate) struct UiScaleStats {
    pub rasters: u64,
    pub uploads: u64,
    /// `invalidate()` calls (memory warning, renderer re-admission); the stub has no cache to drop.
    pub invalidations: u64,
}

pub(crate) struct UiScale {
    overlay: Vec<u8>,
    stats: UiScaleStats,
}
impl UiScale {
    pub fn new() -> Self {
        Self {
            overlay: Vec::new(),
            stats: UiScaleStats::default(),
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
            .map(|v| (f64::from(v) * view.scale).round().max(1.) as u32);
        ui.set_device(Some(engine_features::UiLayoutDevice {
            surface: ui_surface,
            scale: view.scale as f32,
            pixel_k: None,
            align: [0; 2],
        }));
        let frame = ui.render_with_projected_images(
            world,
            view.size_pt[0],
            view.size_pt[1],
            images,
            anchors,
        )?;
        self.stats.rasters += 1;
        Ok(UiPaint {
            frame,
            view: *view,
            ui_surface,
        })
    }
    /// H11: place the raster at the safe-area origin and upload the overlay.
    pub fn upload(&mut self, renderer: &mut SceneRenderer, paint: &UiPaint<'_>) -> Result<()> {
        let (frame, view) = (paint.frame, &paint.view);
        let scale = view.scale as f32;
        let mut surfaces = frame.layout.view_surfaces(scale)?;
        let origin = view.origin_pt.map(|v| v as f32 * scale);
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
        renderer.set_ui_overlay_nearest(frame.bitmap_text);
        if frame.layout.grid.is_some() {
            let surface = view.surface_px;
            let ui_surface = paint.ui_surface;
            let safe = frame.surface_rgba(ui_surface)?;
            self.overlay
                .resize(surface[0] as usize * surface[1] as usize * 4, 0);
            self.overlay.fill(0);
            let origin = view
                .origin_pt
                .map(|v| (f64::from(v) * view.scale).round() as u32);
            for y in 0..ui_surface[1].min(surface[1].saturating_sub(origin[1])) {
                let columns = ui_surface[0].min(surface[0].saturating_sub(origin[0])) as usize;
                let target = (((y + origin[1]) * surface[0] + origin[0]) * 4) as usize;
                let source = (y * ui_surface[0] * 4) as usize;
                self.overlay[target..target + columns * 4]
                    .copy_from_slice(&safe[source..source + columns * 4]);
            }
            renderer.set_ui_overlay(surface[0], surface[1], &self.overlay)?;
        } else {
            let size = super::core::logical_size(view.surface_px, view.scale);
            self.overlay
                .resize(size[0] as usize * size[1] as usize * 4, 0);
            self.overlay.fill(0);
            let stride = size[0] as usize * 4;
            let row_bytes = frame.width as usize * 4;
            for row in 0..frame.height as usize {
                let offset =
                    (row + view.origin_pt[1] as usize) * stride + view.origin_pt[0] as usize * 4;
                self.overlay[offset..offset + row_bytes]
                    .copy_from_slice(&frame.rgba[row * row_bytes..(row + 1) * row_bytes]);
            }
            renderer.set_ui_overlay(size[0], size[1], &self.overlay)?;
        }
        self.stats.uploads += 1;
        Ok(())
    }
    /// Drop the content key so the next frame repaints (memory warnings, viewport changes).
    pub fn invalidate(&mut self) {
        self.stats.invalidations += 1;
    }
    pub fn stats(&self) -> UiScaleStats {
        self.stats
    }
    /// From `quality.apply` (H12); takes effect at the next `paint`.
    pub fn set_quality_divisor(&mut self, _divisor: u32) {}
}
