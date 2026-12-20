//! A bounded native device/painter adapter for the shared Rust UI report.
//! Layout, visibility, text measurement and virtual-control mapping are owned by
//! engine_features. This module only observes them and paints RGBA pixels.
use engine_core::{EngineWorld, InputState};
#[path = "native_ui_canvas.rs"]
mod canvas;
#[path = "native_ui_collection_touch.rs"]
mod collection_touch;
#[path = "native_ui_drag.rs"]
mod drag;
#[path = "native_ui_stylized.rs"]
mod stylized;
#[path = "native_ui_widgets.rs"]
mod widgets;
use canvas::{Canvas, clear_rgba_buffer};
use engine_features::{
    UiControl, UiControlSample, UiElement, UiInputSample, UiLayout, UiLayoutReport,
    UiLayoutRequest, UiResolvedElement, UiState, UiText, UiTextReport, UiWidget,
    map_world_ui_input, measure_ui_text, ui_font_bytes,
};
use std::collections::{BTreeMap, BTreeSet};
use ttf_parser::{Face, OutlineBuilder, Tag};

pub struct NativeUiImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}
impl NativeUiImage {
    /// F5: what a UI texture that degraded after prepare paints as. It has no pixels, so it is
    /// exempt from the dimension checks (layout and hit rects stay those of the real image) and
    /// the painter draws nothing for it.
    pub fn placeholder() -> Self {
        Self {
            width: 0,
            height: 0,
            rgba: Vec::new(),
        }
    }
    pub fn is_placeholder(&self) -> bool {
        self.rgba.is_empty()
    }
}
pub type NativeUiImages = BTreeMap<String, std::sync::Arc<NativeUiImage>>;

const MAX_DIMENSION: u32 = 4096;
const MAX_PIXELS: usize = 8 * 1024 * 1024;
const MAX_GLYPHS: usize = 32768;
const MAX_GLYPH_EDGES: usize = 8192;

#[derive(Clone, Debug)]
pub struct NativeUiFrame {
    /// Select nearest overlay expansion for frames containing atlas glyphs.
    pub bitmap_text: bool,
    pub width: u32,
    pub height: u32,
    /// Straight-alpha sRGB pixels, row-major, for the renderer overlay.
    pub rgba: Vec<u8>,
    pub layout: UiLayoutReport,
    /// Raster pixels per layout point (1 for every `render*` caller and for grid frames, whose
    /// units are already pixels). `width` and `height` are raster pixels.
    pub raster_scale: f32,
    /// Identifies what was painted: equal for two renders of the same state (the second paints
    /// nothing), different after the display list, an image, or the raster parameters changed.
    pub paint_key: [u8; 32],
}

/// How a raster differs from a plain one-pixel-per-point paint. The default is that plain paint.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RasterOptions {
    /// Text whose `UiTextReport.font` is listed paints with coverage 0 or 255 on integer rows.
    pub aliased_fonts: BTreeSet<String>,
    /// `UiImage.texture` values listed are sampled nearest at any scale; others are filtered
    /// bilinearly when the raster scale is not 1 and `snap` is off.
    pub nearest_images: BTreeSet<String>,
    /// Snap rect edges, nine-slice borders and text baselines to whole raster pixels.
    pub snap: bool,
}

/// A grid frame above this surface is not expanded on the CPU.
fn surface_oversized(surface: [u32; 2]) -> bool {
    surface[0] > MAX_DIMENSION
        || surface[1] > MAX_DIMENSION
        || u64::from(surface[0]) * u64::from(surface[1]) > MAX_PIXELS as u64
}

/// The raster a host uploads for a device surface and its size.
pub struct NativeUiOverlay<'a> {
    pub size: [u32; 2],
    pub rgba: std::borrow::Cow<'a, [u8]>,
    /// A grid frame whose surface exceeds the expansion budget: `rgba` is the
    /// unexpanded UI-viewport raster, which the overlay stretches (nearest). When
    /// that raster itself exceeds the overlay limits (`d` = 1), it is
    /// nearest-subsampled by the smallest integer factor that fits them.
    pub oversized: bool,
}

impl NativeUiFrame {
    /// Expand an integer UI raster into its safe-area device surface. The unused
    /// final pixels remain transparent; stretching would destroy the UI grid.
    /// Above 4096 px per side or 8 Mi pixels the UI raster stays unexpanded (exact
    /// ×`d` there is the GPU draw of the mobile host).
    pub fn surface_overlay(&self, surface: [u32; 2]) -> NativeUiOverlay<'_> {
        let unexpanded = |oversized| NativeUiOverlay {
            size: [self.width, self.height],
            rgba: std::borrow::Cow::Borrowed(&self.rgba),
            oversized,
        };
        let Some(grid) = &self.layout.grid else {
            return unexpanded(false);
        };
        if surface.contains(&0) || surface_oversized(surface) {
            return if surface_oversized([self.width, self.height]) {
                self.subsampled()
            } else {
                unexpanded(true)
            };
        }
        let mut rgba = vec![0; surface[0] as usize * surface[1] as usize * 4];
        let d = grid.divisor as usize;
        let surf_w = surface[0] as usize;
        let surf_h = surface[1] as usize;
        let ox = grid.origin[0] as usize;
        let oy = grid.origin[1] as usize;
        if d > 0 && ox < surf_w && oy < surf_h {
            let src_w = self.width as usize;
            let max_src_y = (surf_h - oy).div_ceil(d).min(self.height as usize);
            let max_src_x = (surf_w - ox).div_ceil(d).min(src_w);
            let dst_row_end = (ox + max_src_x * d).min(surf_w);
            let span_len = dst_row_end - ox;
            if span_len > 0 {
                let src_pixels = self.rgba.as_chunks::<4>().0;
                let dst_pixels = rgba.as_chunks_mut::<4>().0;
                for y in 0..max_src_y {
                    let py0 = oy + y * d;
                    let py_end = (py0 + d).min(surf_h);
                    let src_row = &src_pixels[y * src_w..y * src_w + max_src_x];
                    let src_start = py0 * surf_w + ox;
                    let first_dst_row = &mut dst_pixels[src_start..src_start + span_len];
                    if d == 1 {
                        first_dst_row.copy_from_slice(src_row);
                    } else {
                        let mut dst_pos = 0usize;
                        for &px in src_row {
                            let end = (dst_pos + d).min(span_len);
                            first_dst_row[dst_pos..end].fill(px);
                            dst_pos = end;
                        }
                    }
                    for py in (py0 + 1)..py_end {
                        let dst_start = py * surf_w + ox;
                        dst_pixels.copy_within(src_start..src_start + span_len, dst_start);
                    }
                }
            }
        }
        NativeUiOverlay {
            size: surface,
            rgba: rgba.into(),
            oversized: false,
        }
    }

    /// The UI raster nearest-subsampled by the smallest integer factor that fits
    /// the overlay limits, for a grid surface where `d` = 1 leaves it oversized.
    fn subsampled(&self) -> NativeUiOverlay<'_> {
        let factor = (1..)
            .find(|f| !surface_oversized([self.width.div_ceil(*f), self.height.div_ceil(*f)]))
            .unwrap_or(1);
        let size = [self.width.div_ceil(factor), self.height.div_ceil(factor)];
        let mut rgba = Vec::with_capacity(size[0] as usize * size[1] as usize * 4);
        for y in 0..size[1] {
            for x in 0..size[0] {
                let source = (((y * factor) * self.width + x * factor) * 4) as usize;
                rgba.extend_from_slice(&self.rgba[source..source + 4]);
            }
        }
        NativeUiOverlay {
            size,
            rgba: rgba.into(),
            oversized: true,
        }
    }

    /// The surface-sized raster for hosts that cannot upload an unexpanded one.
    pub fn surface_rgba(&self, surface: [u32; 2]) -> Result<Vec<u8>, String> {
        let overlay = self.surface_overlay(surface);
        if overlay.oversized {
            return Err("Native UI surface exceeds overlay budget".into());
        }
        Ok(overlay.rgba.into_owned())
    }
}

/// The renderer's pixel receipt (`capabilities_json()["pixel"]`): the integer fit
/// `k` and `origin`, the surface pixel of the visible world image's top-left corner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelFit {
    pub k: u32,
    pub origin: [i32; 2],
}

impl PixelFit {
    /// `None` without pixel mode, or before a frame was drawn with the current
    /// pipeline and surface (the receipt has no fit until then).
    pub fn from_capabilities(capabilities: &serde_json::Value) -> Option<Self> {
        let pixel = &capabilities["pixel"];
        if pixel["active"] != true {
            return None;
        }
        let axis = |index: usize| i32::try_from(pixel["origin"][index].as_i64()?).ok();
        Some(Self {
            k: u32::try_from(pixel["k"].as_u64()?).ok()?,
            origin: [axis(0)?, axis(1)?],
        })
    }

    /// Device facts for a grid scene. With pixel mode the UI area is the whole
    /// surface, so `align` (the world-pixel grid origin relative to it) is the
    /// receipt's origin; without it the grid keeps its scale fallback.
    pub fn device(
        fit: Option<Self>,
        surface: [u32; 2],
        scale: f32,
    ) -> engine_features::UiLayoutDevice {
        engine_features::UiLayoutDevice {
            surface,
            scale,
            pixel_k: fit.map(|fit| fit.k),
            align: fit.map_or([0, 0], |fit| fit.origin),
        }
    }
}

#[derive(Clone, PartialEq)]
struct Node {
    lifetime: engine_core::deferred_commands::EntityLifetime,
    ui: UiElement,
    resolved: UiResolvedElement,
    control: Option<UiControl>,
    parent: Option<String>,
    text: UiTextReport,
    paint: Option<engine_features::UiPaint>,
    selection: Option<(usize, usize)>,
    option: Option<usize>,
    collection_cells: Vec<(engine_features::UiCollectionCell, UiTextReport)>,
}

/// Device touch phases; cancellation never produces a button click.
#[derive(Clone, Copy)]
pub enum TouchPhase {
    Started,
    Moved,
    Ended,
    Cancelled,
}

#[derive(PartialEq)]
struct SteadyRenderKey {
    world_key: u64,
    interaction_epoch: u64,
    size: [u32; 2],
    raster: (u32, RasterOptions, u64),
    projections: engine_features::UiWorldProjections,
}

pub struct NativeUi {
    paint_epoch: u64,
    interaction_epoch: u64,
    steady_cache: Option<SteadyRenderKey>,
    painted_raster: Option<(u32, RasterOptions, u64)>,
    device: Option<engine_features::UiLayoutDevice>,
    bitmap_text_nonintegral: usize,
    grid_frame_oversized: bool,
    oversized_warned: bool,
    released: BTreeMap<String, u64>,
    nodes: BTreeMap<String, Node>,
    widgets: widgets::Widgets,
    drag: drag::Drag,
    collection_touch: engine_features::UiCollectionTouchState,
    shortcut: [bool; 4],
    frame: NativeUiFrame,
    world_projections: engine_features::UiWorldProjections,
    scroll: BTreeMap<String, [f32; 2]>,
    focused: Option<String>,
    focus_state: engine_features::UiFocusState,
    popup_state: engine_features::UiPopupState,
    presentation_started: std::time::Instant,
    painted_focus: Option<String>,
    painted_drag: Option<engine_features::UiDragFeedback>,
    pointer: [f32; 2],
    popup_pointer: Option<[f32; 2]>,
    pointer_owner: Option<String>,
    touches: BTreeMap<u64, (String, [f32; 2])>,
    key_owner: Option<(String, String)>,
    pending_controls: BTreeMap<String, [f32; 2]>,
    pulses: BTreeSet<String>,
    back: Option<(String, u64)>,
}

impl Default for NativeUi {
    fn default() -> Self {
        Self::new()
    }
}

impl NativeUi {
    /// Device-only raster diagnostics. These never enter the shared layout/save.
    pub fn stats(&self) -> serde_json::Value {
        let grid = self.frame.layout.grid.as_ref();
        serde_json::json!({
            "bitmap_text_nonintegral":self.bitmap_text_nonintegral,
            "grid_frame_oversized":self.grid_frame_oversized,
            // What the last paint resolved: the window capture proof compares these
            // with the renderer's pixel receipt.
            "grid":grid.map(|g| serde_json::json!({"divisor":g.divisor,"origin":g.origin,"viewport":g.viewport})),
            "device":self.device.as_ref().map(|d| serde_json::json!({"surface":d.surface,"scale":d.scale,"pixel_k":d.pixel_k,"align":d.align})),
        })
    }
    pub fn set_device(&mut self, device: Option<engine_features::UiLayoutDevice>) {
        if self.device != device {
            self.device = device;
            self.interaction_epoch = self.interaction_epoch.wrapping_add(1);
        }
    }
    fn layout_point(&self, point: [f32; 2]) -> [f32; 2] {
        self.frame.layout.grid.as_ref().map_or(point, |g| {
            g.point(point, self.device.as_ref().map_or(1., |d| d.scale))
        })
    }
    fn mark_released(&mut self, id: &str) {
        if let Some(v) = self.nodes.get(id).and_then(|n| n.resolved.visual.as_ref())
            && v.release_ms > 0
        {
            self.released.insert(
                id.into(),
                self.presentation_started.elapsed().as_millis() as u64 + u64::from(v.release_ms),
            );
        }
    }
    pub fn new() -> Self {
        Self {
            paint_epoch: 0,
            interaction_epoch: 0,
            steady_cache: None,
            painted_raster: None,
            device: None,
            bitmap_text_nonintegral: 0,
            grid_frame_oversized: false,
            oversized_warned: false,
            released: BTreeMap::new(),
            nodes: BTreeMap::new(),
            widgets: widgets::Widgets::default(),
            drag: drag::Drag::default(),
            collection_touch: Default::default(),
            shortcut: [false; 4],
            frame: NativeUiFrame {
                bitmap_text: false,
                width: 1,
                height: 1,
                rgba: vec![0; 4],
                layout: UiLayoutReport {
                    grid: None,
                    viewport: [1., 1.],
                    elements: BTreeMap::new(),
                    focus_order: Vec::new(),
                    diagnostics: Vec::new(),
                    routing: Default::default(),
                    popups: Default::default(),
                    popup_hover_surfaces: Default::default(),
                },
                raster_scale: 1.,
                paint_key: [0; 32],
            },
            world_projections: BTreeMap::new(),
            scroll: BTreeMap::new(),
            focused: None,
            focus_state: Default::default(),
            popup_state: Default::default(),
            presentation_started: std::time::Instant::now(),
            painted_focus: None,
            painted_drag: None,
            pointer: [-1.; 2],
            popup_pointer: None,
            pointer_owner: None,
            touches: BTreeMap::new(),
            key_owner: None,
            pending_controls: BTreeMap::new(),
            pulses: BTreeSet::new(),
            back: None,
        }
    }

    pub fn capabilities() -> serde_json::Value {
        serde_json::json!({
            "layout":"shared Rust solver", "text":"embedded Roboto and authored-font Rust shaping",
            "controls":["button", "hold", "stick", "text_entry", "toggle", "slider", "select", "list", "collection"], "keyboard_focus":true,
            "scroll":true, "max_dimension":MAX_DIMENSION, "max_rgba_bytes":MAX_PIXELS*4,
            "max_glyphs":MAX_GLYPHS,
            "visuals":["images", "nine_slice", "themes", "state_paints"],
            "popups":["anchored", "hover_focus_tooltips"],
            "text_input":"committed OS text and IME; device-local editing",
            "unsupported":["accessibility tree", "clipboard integration"]
        })
    }

    /// Preflight candidates before replacing the active runtime or device state.
    /// Unsupported content is rejected even when currently invisible.
    pub fn validate(world: &EngineWorld) -> Result<(), String> {
        for (id, text) in world.iter::<UiText>() {
            crate::capabilities::ui_text(text).map_err(|error| format!("{error} ({id})"))?;
        }
        crate::capabilities::embedded_fonts()?;
        Ok(())
    }

    pub fn focused(&self) -> Option<&str> {
        self.focused.as_deref()
    }

    pub fn frame_modal(&self) -> Option<&str> {
        self.frame.layout.routing.active_modal.as_deref()
    }

    pub fn modal_active(&self) -> bool {
        self.frame.layout.routing.active_modal.is_some()
    }

    pub fn input_captured(&self) -> bool {
        self.focused.is_some() || self.modal_active() || self.drag.captured()
    }

    fn focus_command(&mut self, command: engine_features::UiFocusCommand) {
        self.focus_state.focused = self.focused.clone();
        self.focused = engine_features::ui_focus_transition(
            &self.frame.layout,
            &mut self.focus_state,
            command,
        );
    }

    /// While true, the host must keep pointer motion out of gameplay bindings.
    pub fn pointer_captured(&self) -> bool {
        self.pointer_owner.is_some()
            || self.modal_active()
            || self.drag.captured()
            || self.collection_touch.pointer.is_some()
    }

    pub fn clear_input(&mut self) {
        self.interaction_epoch = self.interaction_epoch.wrapping_add(1);
        self.steady_cache = None;
        self.drag = drag::Drag::default();
        self.clear_controls();
    }

    /// Release devices in the same runtime. Unlike replacement/load, this keeps
    /// the ordered cancellation for the next fixed input boundary.
    pub fn cancel_input(&mut self) {
        self.interaction_epoch = self.interaction_epoch.wrapping_add(1);
        self.steady_cache = None;
        self.drag.soft_cancel(&self.frame.layout);
        self.clear_controls();
    }

    fn clear_controls(&mut self) {
        self.collection_touch = Default::default();
        self.widgets.clear();
        self.pointer = [-1.; 2];
        self.popup_pointer = None;
        self.shortcut = [false; 4];
        self.focused = None;
        self.focus_state = Default::default();
        self.popup_state = Default::default();
        self.presentation_started = std::time::Instant::now();
        self.pointer_owner = None;
        self.touches.clear();
        self.key_owner = None;
        self.released.clear();
        self.pending_controls.clear();
        self.pulses.clear();
        self.back = None;
    }

    pub fn render(
        &mut self,
        world: &EngineWorld,
        width: u32,
        height: u32,
    ) -> Result<&NativeUiFrame, String> {
        self.render_with_images(world, width, height, &BTreeMap::new())
    }

    pub fn render_with_images(
        &mut self,
        world: &EngineWorld,
        width: u32,
        height: u32,
        images: &NativeUiImages,
    ) -> Result<&NativeUiFrame, String> {
        self.render_with_projected_images(world, width, height, images, &BTreeMap::new())
    }
    pub fn render_with_projected_images(
        &mut self,
        world: &EngineWorld,
        width: u32,
        height: u32,
        images: &NativeUiImages,
        projections: &engine_features::UiWorldProjections,
    ) -> Result<&NativeUiFrame, String> {
        self.render_raster(
            world,
            [width, height],
            (1., &RasterOptions::default()),
            images,
            projections,
            self.presentation_started
                .elapsed()
                .as_millis()
                .min(9_007_199_254_740_991) as u64,
            None,
        )
    }

    /// Host steady-state entry point: supplies a monotonic `world_cache_key` that
    /// changes whenever the runtime steps, swaps scenes, or replaces state, allowing
    /// O(1) reuse between ticks when inputs, viewport, and projections are unchanged.
    #[cfg(any(feature = "native", test))]
    pub fn render_with_projected_images_cached(
        &mut self,
        world: &EngineWorld,
        width: u32,
        height: u32,
        images: &NativeUiImages,
        projections: &engine_features::UiWorldProjections,
        world_cache_key: u64,
    ) -> Result<&NativeUiFrame, String> {
        self.render_raster(
            world,
            [width, height],
            (1., &RasterOptions::default()),
            images,
            projections,
            self.presentation_started
                .elapsed()
                .as_millis()
                .min(9_007_199_254_740_991) as u64,
            Some(world_cache_key),
        )
    }

    /// Lay out in points exactly as `render*` does, then paint at `raster_scale` raster pixels per
    /// point (`width` and `height` of the frame are raster pixels). A grid frame ignores the
    /// scale: its units are the pixels. Hit testing and touch stay in points.
    pub fn render_scaled(
        &mut self,
        world: &EngineWorld,
        size_pt: [u32; 2],
        raster_scale: f32,
        options: &RasterOptions,
        images: &NativeUiImages,
        projections: &engine_features::UiWorldProjections,
    ) -> Result<&NativeUiFrame, String> {
        self.render_raster(
            world,
            size_pt,
            (raster_scale, options),
            images,
            projections,
            self.presentation_started
                .elapsed()
                .as_millis()
                .min(9_007_199_254_740_991) as u64,
            None,
        )
    }

    // Presentation time deliberately follows a monotonic device clock, never
    // simulation ticks: a paused runtime can still reveal a delayed tooltip.
    // Explicit elapsed time keeps the adapter's observation/painting tests exact.
    #[cfg(test)]
    fn render_frame(
        &mut self,
        world: &EngineWorld,
        width: u32,
        height: u32,
        images: &NativeUiImages,
        projections: &engine_features::UiWorldProjections,
        elapsed_ms: u64,
    ) -> Result<&NativeUiFrame, String> {
        self.render_raster(
            world,
            [width, height],
            (1., &RasterOptions::default()),
            images,
            projections,
            elapsed_ms,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_raster(
        &mut self,
        world: &EngineWorld,
        [width, height]: [u32; 2],
        (raster_scale, options): (f32, &RasterOptions),
        images: &NativeUiImages,
        projections: &engine_features::UiWorldProjections,
        elapsed_ms: u64,
        world_cache_key: Option<u64>,
    ) -> Result<&NativeUiFrame, String> {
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
        // Zero-UI O(1) fast path: when the world has no UI elements/text and no prior UI state
        // or drag ghost exists, reuse the blank frame without running layout or validation.
        if !world.has_component_type::<UiElement>()
            && !world.has_component_type::<UiText>()
            && self.nodes.is_empty()
            && self.drag.feedback.is_none()
            && self.focused.is_none()
            && self.touches.is_empty()
            && self.pending_controls.is_empty()
            && self.pulses.is_empty()
            && steady_timers_idle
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
            return Ok(&self.frame);
        }
        // Caller-keyed steady-state O(1) fast path: between simulation ticks (e.g. 120-240 Hz
        // draw frames with identical world key, interactions, viewport, and projections), skip
        // redundant layout resolution, widget reconciliation, and deep node comparisons.
        if let Some(world_key) = world_cache_key
            && steady_timers_idle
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
            return Ok(&self.frame);
        }
        Self::validate(world)?;
        self.scroll.retain(|id, _| {
            world
                .get::<UiLayout>(id)
                .is_some_and(|layout| layout.overflow == engine_features::UiOverflow::Scroll)
        });
        let mut report = engine_features::resolve_world_ui_layout_projected(
            world,
            &UiLayoutRequest {
                device: self.device.clone(),
                viewport: [width as f32, height as f32],
                scroll: self.scroll.clone(),
            },
            projections,
        )?;
        let [width, height] = report
            .grid
            .as_ref()
            .map_or([width, height], |g| g.viewport.map(|v| v as u32));
        // Grid units are already pixels; everything else paints `raster_scale` per point.
        let grid_frame = report.grid.is_some();
        let raster_scale = if grid_frame { 1. } else { raster_scale };
        let [raster_width, raster_height] = [width, height].map(|points| {
            if raster_scale == 1. {
                points
            } else {
                (points as f32 * raster_scale - 1e-3).ceil().max(1.) as u32
            }
        });
        // A grid frame keeps its own unbounded-pixel path (`surface_overlay` subsamples it).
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
        // Only changed device drafts lost their presentation when reprojected.
        // Keep the public frame report and painted cells on the same observation.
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
        // The solver can clamp offsets after a resize or content change. Keep
        // the event accumulator aligned with the last admitted layout.
        for (id, offset) in &mut self.scroll {
            if let Some(node) = report.elements.get(id) {
                *offset = node.scroll;
            }
        }
        let mut bitmap_text = false;
        let mut bitmap_text_nonintegral = 0usize;
        let check_nonintegral = report.grid.is_none();
        // A device-scale raster is drawn 1:1 (or exactly ×d); a point-sized one is stretched.
        let nonintegral_scale = if raster_scale == 1. {
            self.device.as_ref().map_or(1., |d| d.scale)
        } else {
            raster_scale
        };
        for bitmap in report
            .elements
            .values()
            .filter(|e| e.visible)
            .flat_map(|e| {
                e.text.iter().chain(e.collection.iter().flat_map(|v| {
                    v.cells.iter().flat_map(|c| {
                        c.presentation
                            .iter()
                            .chain(c.buttons.iter().filter_map(|b| b.presentation.as_ref()))
                            .flat_map(|p| p.texts.iter().map(|p| &p.text))
                    })
                }))
            })
            .filter_map(|t| t.bitmap.as_ref())
            .filter(|b| !b.glyphs.is_empty())
        {
            bitmap_text = true;
            if check_nonintegral && (nonintegral_scale * f32::from(bitmap.scale)).fract() != 0. {
                bitmap_text_nonintegral += 1;
            }
        }
        self.bitmap_text_nonintegral = bitmap_text_nonintegral;
        self.grid_frame_oversized = report.grid.is_some()
            && self
                .device
                .as_ref()
                .is_some_and(|d| surface_oversized(d.surface));
        if self.grid_frame_oversized && !std::mem::replace(&mut self.oversized_warned, true) {
            eprintln!(
                "Native UI: the device surface exceeds the {MAX_DIMENSION} px / 8 Mi pixel \
                 expansion budget; the grid UI is drawn unexpanded and stretched"
            );
        }
        let mut nodes = BTreeMap::new();
        // Reserve the bounded caption before admitting authored glyphs, so
        // starting a drag cannot push a previously admitted overlay over budget.
        let mut glyph_count = if report.elements.values().any(|e| e.drag_source.is_some()) {
            32usize
        } else {
            0
        };
        for (id, resolved) in &report.elements {
            let mut ui = world
                .get::<UiElement>(id)
                .ok_or("Resolved UI entity disappeared")?
                .clone();
            let paint = resolved.visual.as_ref().map(|visual| {
                visual
                    .paint_released(
                        resolved.contains_point(self.pointer),
                        self.pointer_owner.as_deref() == Some(id)
                            || self.drag.source() == Some(id)
                            || self.touches.values().any(|(owner, _)| owner == id)
                            || self
                                .key_owner
                                .as_ref()
                                .is_some_and(|(_, owner)| owner == id),
                        self.released
                            .get(id)
                            .is_some_and(|deadline| *deadline > elapsed_ms),
                        self.focused.as_deref() == Some(id),
                    )
                    .clone()
            });
            if let Some(visual) = &resolved.visual {
                ui.font_size = visual.font_size;
            }
            if let Some(paint) = &paint {
                ui.color = paint.color.unwrap();
                ui.background = paint.background.unwrap();
            }
            if let Some(image) = &resolved.image {
                for layer in std::iter::once(image).chain(image.overlays.iter()) {
                    let pixels = images
                        .get(&layer.texture)
                        .ok_or("UI image was not admitted")?;
                    if !pixels.is_placeholder()
                        && (layer.size != [pixels.width, pixels.height]
                            || pixels.rgba.len()
                                != pixels.width as usize * pixels.height as usize * 4)
                    {
                        return Err("UI image dimensions differ from immutable texture".into());
                    }
                }
            }
            for image in resolved
                .visual
                .iter()
                .flat_map(|v| v.paints())
                .filter_map(|p| p.face_image.as_ref())
            {
                for (texture, size) in image.texture_declarations() {
                    let pixels = images
                        .get(texture)
                        .ok_or("UI face image was not admitted")?;
                    if !pixels.is_placeholder() && size != [pixels.width, pixels.height] {
                        return Err("UI face image dimensions differ".into());
                    }
                }
            }
            if let Some(bitmap) = resolved.text.as_ref().and_then(|t| t.bitmap.as_ref()) {
                let atlas = images
                    .get(&bitmap.texture)
                    .ok_or("Bitmap atlas was not admitted")?;
                if !atlas.is_placeholder() && bitmap.size != [atlas.width, atlas.height] {
                    return Err("Bitmap atlas dimensions differ".into());
                }
            }
            if let Some(view) = &resolved.collection {
                for (id, size) in &view.images {
                    let image = images.get(id).ok_or("Collection image was not admitted")?;
                    if !image.is_placeholder()
                        && (*size != [image.width, image.height]
                            || image.rgba.len() != image.width as usize * image.height as usize * 4)
                    {
                        return Err(
                            "Collection image dimensions differ from immutable texture".into()
                        );
                    }
                }
            }
            let mut collection_cells = Vec::new();
            let mut text = match &resolved.text {
                Some(text) => text.clone(),
                None => measure_ui_text(
                    &UiText::default(),
                    world
                        .get::<UiState>(id)
                        .map_or(ui.text.as_str(), |state| state.text.as_str()),
                    ui.font_size,
                    ui.color,
                    resolved.rect[2],
                )?,
            };
            if let Some(paint) = &paint {
                // State color replaces runs matching the base color; other rich-span
                // colors retain their authored emphasis.
                let inherited = resolved.visual.as_ref().unwrap().normal.color.unwrap();
                for fragment in &mut text.fragments {
                    if fragment.color == inherited {
                        fragment.color = paint.color.unwrap();
                    }
                }
                if let Some(bitmap) = &mut text.bitmap {
                    for glyph in &mut bitmap.glyphs {
                        if glyph.color == inherited {
                            glyph.color = paint.color.unwrap();
                        }
                    }
                }
                if let Some(shaped) = &mut text.shaped {
                    for glyph in &mut shaped.glyphs {
                        if glyph.color == inherited {
                            glyph.color = paint.color.unwrap();
                        }
                    }
                    for decoration in &mut shaped.decorations {
                        if decoration.color == inherited {
                            decoration.color = paint.color.unwrap();
                        }
                    }
                }
            }
            if let Some(widget) = world.get::<UiWidget>(id) {
                let value = self
                    .widgets
                    .value(id)
                    .cloned()
                    .or_else(|| resolved.widget.as_ref().map(|s| s.value.clone()))
                    .unwrap_or_else(|| widget.initial_value());
                let mut options = world.get::<UiText>(id).cloned().unwrap_or_default();
                options.spans.clear();
                if matches!(widget.control, engine_features::UiWidgetKind::List { .. }) {
                    options.wrap = engine_features::UiTextWrap::None;
                }
                let font = options
                    .shaping
                    .as_ref()
                    .map(|shaping| {
                        world
                            .get::<engine_features::UiFont>(&shaping.font)
                            .ok_or("Widget font missing")
                    })
                    .transpose()?;
                let bytes = font.map(engine_features::decode_font).transpose()?;
                let measure = |label: &str, width: f32| {
                    if let Some(bitmap) = options.bitmap.as_ref() {
                        engine_features::measure_bitmap_text(
                            &options,
                            label,
                            ui.color,
                            width,
                            world
                                .get::<engine_features::UiBitmapFont>(&bitmap.font)
                                .ok_or("Widget bitmap font missing")?,
                        )
                    } else if let (Some(font), Some(bytes)) = (font, bytes.as_ref()) {
                        engine_features::measure_shaped_text(
                            &options,
                            label,
                            ui.font_size,
                            ui.color,
                            width,
                            bytes,
                            &font.sha256,
                        )
                    } else {
                        measure_ui_text(&options, label, ui.font_size, ui.color, width)
                    }
                };
                // Window list rows using the actual chosen font's metrics;
                // authored scripts may have taller line boxes than Roboto.
                let row_height = measure("M", resolved.rect[2])?.size[1].max(1.);
                let rows = (resolved.rect[3] / row_height).floor().max(1.) as usize;
                let label = self.widgets.label(id, widget, &value, rows);
                text = measure(&label, resolved.rect[2])?;
                if let (
                    engine_features::UiWidgetKind::Collection { .. },
                    engine_features::UiValue::Collection(_),
                ) = (&widget.control, &value)
                {
                    text = measure("", resolved.rect[2])?;
                    for cell in resolved
                        .collection
                        .as_ref()
                        .ok_or("Collection view missing")?
                        .cells
                        .clone()
                    {
                        let mut measured = measure(
                            if cell.presentation.is_some() {
                                ""
                            } else {
                                &cell.label
                            },
                            cell.rect[2],
                        )?;
                        if cell.disabled {
                            for fragment in &mut measured.fragments {
                                fragment.color[3] *= 0.45;
                            }
                            if let Some(shaped) = &mut measured.shaped {
                                for glyph in &mut shaped.glyphs {
                                    glyph.color[3] *= 0.45;
                                }
                                for decoration in &mut shaped.decorations {
                                    decoration.color[3] *= 0.45;
                                }
                            }
                        }
                        glyph_count += measured.shaped.as_ref().map_or(0, |s| s.glyphs.len());
                        glyph_count += measured
                            .fragments
                            .iter()
                            .map(|f| f.text.chars().count())
                            .sum::<usize>();
                        if let Some(p) = &cell.presentation {
                            for part in &p.texts {
                                glyph_count += part.text.shaped.as_ref().map_or_else(
                                    || {
                                        part.text
                                            .fragments
                                            .iter()
                                            .map(|f| f.text.chars().count())
                                            .sum()
                                    },
                                    |s| s.glyphs.len(),
                                );
                            }
                        }
                        let button_cells = cell
                            .buttons
                            .iter()
                            .enumerate()
                            .map(|(index, button)| {
                                let mut painted = cell.clone();
                                painted.id = format!("{}:{}", cell.id, button.id);
                                painted.rect = [
                                    cell.rect[0] + button.rect[0],
                                    cell.rect[1] + button.rect[1],
                                    button.rect[2],
                                    button.rect[3],
                                ];
                                painted.label = button.id.clone();
                                painted.disabled = cell.disabled || button.disabled;
                                painted.selected = false;
                                painted.focused = false;
                                painted.buttons.clear();
                                painted.presentation = button.presentation.clone();
                                let (pressed, focused) =
                                    self.widgets.button_visual(id, &cell.id, &button.id, index);
                                let touch_pressed = self.collection_touch.entity.as_deref()
                                    == Some(id)
                                    && self.collection_touch.pressed_button()
                                        == Some((cell.id.as_str(), button.id.as_str()));
                                if !painted.disabled
                                    && let Some(presentation) = &mut painted.presentation
                                {
                                    let released = button.visual.as_ref().is_some_and(|v| {
                                        self.widgets.button_released(
                                            id,
                                            &cell.id,
                                            &button.id,
                                            v.release_ms,
                                        )
                                    });
                                    let paint = if let Some(visual) = &button.visual {
                                        Some(visual.paint_released(
                                            false,
                                            pressed || touch_pressed,
                                            released,
                                            focused && self.focused.as_deref() == Some(id),
                                        ))
                                    } else if pressed || touch_pressed {
                                        Some(&button.pressed_paint)
                                    } else if focused && self.focused.as_deref() == Some(id) {
                                        Some(&button.focused_paint)
                                    } else {
                                        None
                                    };
                                    if let Some(paint) = paint {
                                        presentation.paint = paint.clone();
                                        if let Some(color) = paint.color {
                                            for part in &mut presentation.texts {
                                                for fragment in &mut part.text.fragments {
                                                    fragment.color = color;
                                                }
                                                if let Some(bitmap) = &mut part.text.bitmap {
                                                    for glyph in &mut bitmap.glyphs {
                                                        glyph.color = color;
                                                    }
                                                }
                                                if let Some(shaped) = &mut part.text.shaped {
                                                    for glyph in &mut shaped.glyphs {
                                                        glyph.color = color;
                                                    }
                                                    for decoration in &mut shaped.decorations {
                                                        decoration.color = color;
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                painted
                            })
                            .collect::<Vec<_>>();
                        collection_cells.push((cell, measured));
                        for button in button_cells {
                            let measured = measure(
                                if button.presentation.is_some() {
                                    ""
                                } else {
                                    &button.label
                                },
                                button.rect[2],
                            )?;
                            glyph_count += measured.shaped.as_ref().map_or(0, |s| s.glyphs.len());
                            glyph_count += measured
                                .fragments
                                .iter()
                                .map(|f| f.text.chars().count())
                                .sum::<usize>();
                            if let Some(p) = &button.presentation {
                                for part in &p.texts {
                                    glyph_count += part.text.shaped.as_ref().map_or_else(
                                        || {
                                            part.text
                                                .fragments
                                                .iter()
                                                .map(|f| f.text.chars().count())
                                                .sum()
                                        },
                                        |s| s.glyphs.len(),
                                    );
                                }
                            }
                            collection_cells.push((button, measured));
                        }
                    }
                }
            }
            glyph_count += text.shaped.as_ref().map_or(0, |s| s.glyphs.len());
            glyph_count += text
                .fragments
                .iter()
                .map(|f| f.text.chars().count())
                .sum::<usize>();
            if glyph_count > MAX_GLYPHS {
                return Err("Native UI exceeds 32768 total glyphs".into());
            }
            nodes.insert(
                id.clone(),
                Node {
                    lifetime: world
                        .entity_lifetime(id)
                        .ok_or("UI entity has no lifetime")?,
                    ui,
                    resolved: resolved.clone(),
                    text,
                    paint,
                    selection: self.widgets.selection(id),
                    option: self.widgets.option(id),
                    collection_cells,
                    control: world.get::<UiControl>(id).cloned(),
                    parent: world
                        .get::<UiLayout>(id)
                        .and_then(|layout| layout.parent.clone()),
                },
            );
        }
        // Capture belongs to the observed control declaration. Reusing an ID
        // for a changed control must not deliver old pointer/key observations.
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
        let scale_bits = raster_scale.to_bits();
        let effective_snap = options.snap && !grid_frame;
        let raster_unchanged = self.painted_raster.as_ref().is_some_and(|r| {
            r.0 == scale_bits
                && r.1.snap == effective_snap
                && r.1.aliased_fonts == options.aliased_fonts
                && r.1.nearest_images == options.nearest_images
                && r.2 == img_fp
        });
        let changed = self.nodes != nodes
            || self.frame.width != raster_width
            || self.frame.height != raster_height
            || !raster_unchanged
            || self.painted_focus != self.focused
            || self.painted_drag != self.drag.feedback;
        self.nodes = nodes;
        self.frame.layout = report;
        if changed {
            let effective_options = RasterOptions {
                snap: effective_snap,
                ..options.clone()
            };
            let raster = (scale_bits, effective_options, img_fp);
            // Reuse existing RGBA backing buffer in-place to avoid 8-15 MiB allocations per HUD change.
            let needed = raster_width as usize * raster_height as usize * 4;
            let mut pixels = std::mem::take(&mut self.frame.rgba);
            pixels.resize(needed, 0);
            clear_rgba_buffer(&mut pixels);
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
            let mut canvas = Canvas {
                masks: &[],
                width: raster_width,
                height: raster_height,
                pixels: &mut pixels,
                raster: Raster {
                    scale: raster_scale,
                    options: &raster.1,
                },
            };
            for (id, node) in ordered {
                canvas.masks = &node.resolved.clip_masks;
                if !node.resolved.visible {
                    continue;
                }
                let inherited = stylized::inherited_offset(node, &self.nodes);
                let base_rect = stylized::face_rect(node.resolved.rect, None, inherited);
                let face_rect =
                    stylized::face_rect(node.resolved.rect, node.paint.as_ref(), inherited);
                let paint_clip = node.resolved.paint_clip.unwrap_or(node.resolved.clip);
                // Opting into any face field creates the new stationary base.
                // Legacy images retain their existing background/image blend order.
                let face_layers = node.resolved.visual.as_ref().is_some_and(|v| {
                    v.paints().any(|p| {
                        p.face_image.is_some() || p.face_offset.is_some() || p.face_inset.is_some()
                    })
                });
                if face_layers && let Some(image) = &node.resolved.image {
                    canvas.image_layers(image, images, base_rect, paint_clip);
                }
                if face_rect[2] <= 0. || face_rect[3] <= 0. {
                    continue;
                }
                canvas.rect(face_rect, paint_clip, node.ui.background);
                if !face_layers && let Some(image) = &node.resolved.image {
                    canvas.image_layers(image, images, base_rect, paint_clip);
                }
                if let Some(progress) = &node.resolved.progress {
                    let [x, y, w, h] = progress.rect;
                    canvas.rect(
                        [node.resolved.rect[0] + x, node.resolved.rect[1] + y, w, h],
                        node.resolved.clip,
                        progress.color,
                    );
                }
                if node.resolved.viewport.is_some() {
                    canvas.clear_region(node.resolved.rect, node.resolved.clip);
                }
                if let Some(paint) = &node.paint {
                    let [x, y, w, h] = face_rect;
                    let b = paint.border_width.unwrap().min(w / 2.).min(h / 2.);
                    let border_color = paint.border_color.unwrap();
                    if b > 0. && border_color[3] > 0. {
                        for rect in [
                            [x, y, w, b],
                            [x, y + h - b, w, b],
                            [x, y + b, b, h - 2. * b],
                            [x + w - b, y + b, b, h - 2. * b],
                        ] {
                            canvas.rect(rect, paint_clip, border_color);
                        }
                    }
                }
                if let Some(image) = node.paint.as_ref().and_then(|p| p.face_image.as_ref()) {
                    canvas.image_layers(
                        &image.resolve([face_rect[2], face_rect[3]]),
                        images,
                        face_rect,
                        paint_clip,
                    );
                }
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
                        canvas.rect(face, clip, tint(p.paint.background.unwrap()));
                        let b = p
                            .paint
                            .border_width
                            .unwrap()
                            .min(face[2] * 0.5)
                            .min(face[3] * 0.5);
                        let [x, y, w, h] = face;
                        let border_color = tint(p.paint.border_color.unwrap());
                        if b > 0. && border_color[3] > 0. {
                            for border in [
                                [x, y, w, b],
                                [x, y + h - b, w, b],
                                [x, y + b, b, h - 2. * b],
                                [x + w - b, y + b, b, h - 2. * b],
                            ] {
                                canvas.rect(border, clip, border_color);
                            }
                        }
                        if let Some(image) = &p.paint.face_image {
                            let mut image = image.resolve([w, h]);
                            image.tint[3] *= p.opacity;
                            for overlay in &mut image.overlays {
                                overlay.tint[3] *= p.opacity;
                            }
                            canvas.image_layers(&image, images, face, clip);
                        }
                        let offset = p.paint.face_offset.unwrap_or([0.; 2]);
                        let content = [r[0] + offset[0], r[1] + offset[1], r[2], r[3]];
                        if let Some(image) = &p.image {
                            let mut image = image.clone();
                            image.tint[3] *= p.opacity;
                            for overlay in &mut image.overlays {
                                overlay.tint[3] *= p.opacity;
                            }
                            canvas.image_layers(&image, images, content, clip);
                        }
                        for part in &p.texts {
                            let mut text = part.text.clone();
                            for f in &mut text.fragments {
                                f.color[3] *= p.opacity;
                            }
                            if let Some(s) = &mut text.shaped {
                                for g in &mut s.glyphs {
                                    g.color[3] *= p.opacity;
                                }
                                for d in &mut s.decorations {
                                    d.color[3] *= p.opacity;
                                }
                            }
                            if let Some(bitmap) = &mut text.bitmap {
                                for g in &mut bitmap.glyphs {
                                    g.color[3] *= p.opacity;
                                }
                            }
                            canvas.styled_text(
                                &text,
                                (world, id),
                                images,
                                [content[0] + part.rect[0], content[1] + part.rect[1]],
                                clip,
                                Some(&p.paint),
                            )?;
                        }
                        continue;
                    }
                    if cell.selected {
                        canvas.rect(r, clip, [0.16, 0.36, 0.52, 1.]);
                    }
                    if cell.focused {
                        canvas.rect([r[0], r[1], r[2], 1.], clip, ui_accent());
                    }
                    canvas.styled_text(
                        text,
                        (world, id),
                        images,
                        [r[0], r[1]],
                        clip,
                        node.paint.as_ref(),
                    )?;
                }

                if self.focused.as_ref() == Some(id) {
                    if let Some(option) = node.option {
                        let row_height = node.text.size[1] / node.text.line_count.max(1) as f32;
                        canvas.rect(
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
                        let caret = caret_position(&node.text, cursor)?;
                        let other = caret_position(&node.text, anchor)?;
                        if caret[1] == other[1] && cursor != anchor {
                            canvas.rect(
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
                        canvas.rect(
                            [origin[0] + caret[0], origin[1] + caret[1], 1., caret[2]],
                            node.resolved.clip,
                            ui_accent(),
                        );
                    }
                }
                canvas.styled_text(
                    &node.text,
                    (world, id),
                    images,
                    origin,
                    paint_clip,
                    node.paint.as_ref(),
                )?;
                if let Some(engine_features::UiValue::Number(value)) = self.widgets.value(id)
                    && let Some(UiWidget {
                        control: engine_features::UiWidgetKind::Slider { min, max, .. },
                        ..
                    }) = world.get::<UiWidget>(id)
                {
                    let [x, y, w, h] = node.resolved.rect;
                    canvas.rect(
                        [x, y + h - 5., w, 4.],
                        node.resolved.clip,
                        [0.2, 0.2, 0.2, 1.],
                    );
                    canvas.rect(
                        [x, y + h - 5., w * ((value - min) / (max - min)) as f32, 4.],
                        node.resolved.clip,
                        ui_accent(),
                    );
                }
                if self.focused.as_ref() == Some(id) && node.paint.is_none() {
                    let [x, y, w, h] = node.resolved.rect;
                    for rect in [
                        [x, y, w, 2.],
                        [x, y + h - 2., w, 2.],
                        [x, y, 2., h],
                        [x + w - 2., y, 2., h],
                    ] {
                        canvas.rect(rect, node.resolved.clip, [0.3, 0.8, 1., 1.]);
                    }
                }
            }
            if let Some(feedback) = &self.drag.feedback {
                canvas.masks = &[];
                let clip = [0., 0., width as f32, height as f32];
                if let Some(target) = &feedback.target {
                    canvas.rect(target.marker, clip, [0.2, 0.9, 0.6, 0.6]);
                }
                canvas.rect(feedback.ghost, clip, [0.06, 0.1, 0.16, 0.95]);
                let text =
                    measure_ui_text(&UiText::default(), &feedback.caption, 14., [1.; 4], 232.)?;
                canvas.text(
                    &text,
                    [feedback.ghost[0] + 4., feedback.ghost[1] + 4.],
                    feedback.ghost,
                )?;
            }
            self.painted_drag = self.drag.feedback.clone();
            self.frame.bitmap_text = bitmap_text;
            self.frame.width = raster_width;
            self.frame.height = raster_height;
            self.frame.raster_scale = raster_scale;
            self.frame.rgba = pixels;
            self.painted_focus = self.focused.clone();
            self.paint_epoch += 1;
            self.frame.paint_key =
                paint_key(self.paint_epoch, [raster_width, raster_height], &raster);
            self.painted_raster = Some(raster);
        }
        if let Some(world_key) = world_cache_key {
            if let Some(cached) = &mut self.steady_cache {
                cached.world_key = world_key;
                cached.interaction_epoch = self.interaction_epoch;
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
                    size: [width, height],
                    raster: (scale_bits, options.clone(), img_fp),
                    projections: projections.clone(),
                });
            }
        } else {
            self.steady_cache = None;
        }
        Ok(&self.frame)
    }

    fn reconcile_popups(&mut self, report: &mut UiLayoutReport, elapsed_ms: u64) {
        engine_features::ui_popup_transition(
            report,
            &mut self.popup_state,
            engine_features::UiPopupSample {
                elapsed_ms,
                pointer: self.popup_pointer,
                hovered: None,
                focused: self.focused.clone(),
            },
        );
    }

    fn hit(&self, point: [f32; 2], interactive: bool) -> Option<String> {
        self.nodes
            .iter()
            .filter(|(_, node)| {
                node.resolved.visible
                    && (!interactive || node.resolved.interactive)
                    && node.resolved.contains_point(point)
            })
            .max_by_key(|(id, node)| (node.resolved.z_index, *id))
            .map(|(id, _)| id.clone())
    }

    pub fn pointer_move(&mut self, point: [f32; 2]) {
        self.interaction_epoch = self.interaction_epoch.wrapping_add(1);
        let point = self.layout_point(point);
        if point.iter().all(|value| value.is_finite()) {
            self.widgets.pointer_move(point, &self.frame.layout);
            self.pointer = point;
            self.popup_pointer = Some(point);
            self.drag.command(
                &self.frame.layout,
                engine_features::UiDragCommand::Move {
                    pointer: "mouse".into(),
                    point,
                },
            );
        }
    }

    /// Hover ends at the window boundary without releasing an owned drag/click.
    pub fn pointer_leave(&mut self) {
        self.interaction_epoch = self.interaction_epoch.wrapping_add(1);
        self.popup_pointer = None;
        self.widgets.cancel_button_presses();
    }

    /// One primary pointer is supported. Returns whether authored UI owns it.
    pub fn pointer_button(&mut self, down: bool) -> bool {
        self.interaction_epoch = self.interaction_epoch.wrapping_add(1);
        if down {
            if let Some(id) = self.hit(self.pointer, true) {
                self.released.remove(&id);
            }
            if self.drag.pointer() == Some("mouse") {
                return true;
            }
            if let Some(id) = self.hit(self.pointer, true)
                && let Some(node) = self.nodes.get(&id)
                && self
                    .widgets
                    .button_at(&id, self.pointer, node.resolved.rect)
            {
                self.widgets
                    .pointer_down(&id, self.pointer, node.resolved.rect);
                self.pointer_owner = Some(id.clone());
                self.focus_command(engine_features::UiFocusCommand::Set(id));
                return true;
            }
            if let Some(id) = self.hit(self.pointer, true)
                && self.frame.layout.elements[&id].drag_source.is_some()
            {
                self.drag.command(
                    &self.frame.layout,
                    engine_features::UiDragCommand::Down {
                        entity: id.clone(),
                        pointer: "mouse".into(),
                        point: self.pointer,
                    },
                );
                if self.drag.pointer() == Some("mouse") {
                    self.focus_command(engine_features::UiFocusCommand::Set(id.clone()));
                    if let Some(node) = self.nodes.get(&id) {
                        self.widgets
                            .pointer_down(&id, self.pointer, node.resolved.rect);
                    }
                }
                return true;
            }
            self.pointer_owner = self.hit(self.pointer, true);
            if let Some(id) = self.pointer_owner.clone() {
                self.focus_command(engine_features::UiFocusCommand::Set(id));
            } else {
                self.focus_command(engine_features::UiFocusCommand::Clear);
            }
            if let Some(id) = &self.pointer_owner {
                if self.widgets.is_widget(id) {
                    if let Some(node) = self.nodes.get(id) {
                        self.widgets
                            .pointer_down(id, self.pointer, node.resolved.rect);
                    }
                    return true;
                }
                if let Some(value) = self.control_value(id, self.pointer) {
                    self.pending_controls.insert(id.clone(), value);
                }
                return true;
            }
            self.modal_active()
        } else if self.drag.pointer() == Some("mouse") {
            self.drag.command(
                &self.frame.layout,
                engine_features::UiDragCommand::Up {
                    pointer: "mouse".into(),
                    point: self.pointer,
                },
            );
            self.collection_drag_tap(self.pointer);
            true
        } else if let Some(id) = self.pointer_owner.take() {
            if self.widgets.is_widget(&id) {
                if let Some(node) = self.nodes.get(&id)
                    && node.resolved.contains_point(self.pointer)
                {
                    self.widgets.click(
                        &id,
                        self.pointer,
                        node.resolved.rect,
                        node.text.size[1] / node.text.line_count.max(1) as f32,
                    );
                }
                return true;
            }
            if self.nodes.get(&id).is_some_and(|node| {
                node.control.is_none() && node.resolved.contains_point(self.pointer)
            }) {
                self.mark_released(&id);
                self.pulses.insert(id);
            }
            true
        } else {
            self.modal_active()
        }
    }

    /// At most ten independently captured controls. Ownership begins on touch
    /// down and never jumps to another control while a finger is held.
    pub fn touch(&mut self, finger: u64, phase: TouchPhase, point: [f32; 2]) -> bool {
        self.interaction_epoch = self.interaction_epoch.wrapping_add(1);
        self.touch_at(
            finger,
            phase,
            point,
            self.presentation_started.elapsed().as_millis() as u64,
        )
    }

    fn touch_at(
        &mut self,
        finger: u64,
        phase: TouchPhase,
        point: [f32; 2],
        elapsed_ms: u64,
    ) -> bool {
        let point = self.layout_point(point);
        if point.iter().any(|value| !value.is_finite()) {
            return false;
        }
        let pointer = format!("touch:{finger}");
        if !matches!(phase, TouchPhase::Started)
            && self.collection_touch.pointer.as_deref() == Some(&pointer)
        {
            let report = self.frame.layout.clone();
            let command = match phase {
                TouchPhase::Moved => engine_features::UiCollectionTouchCommand::Move {
                    pointer,
                    point,
                    elapsed_ms,
                },
                TouchPhase::Ended => engine_features::UiCollectionTouchCommand::Up {
                    pointer,
                    point,
                    elapsed_ms,
                },
                _ => engine_features::UiCollectionTouchCommand::Cancel,
            };
            self.collection_touch_command(&report, None, command);
            self.widgets.project_collections(&mut self.frame.layout);
            if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                self.touches.remove(&finger);
            }
            return true;
        }
        // A canceled/replaced collection cannot fall through to legacy click handling.
        if !matches!(phase, TouchPhase::Started)
            && self.touches.get(&finger).is_some_and(|(id, _)| {
                self.frame
                    .layout
                    .elements
                    .get(id)
                    .is_some_and(|e| e.collection.is_some())
            })
        {
            self.touches.remove(&finger);
            return true;
        }
        match phase {
            TouchPhase::Started => {
                if self.collection_touch.phase == engine_features::UiCollectionTouchPhase::Coast {
                    self.collection_touch_command(
                        &self.frame.layout.clone(),
                        None,
                        engine_features::UiCollectionTouchCommand::Cancel,
                    );
                }
                // Touch establishes focus when eligible, never persistent hover.
                // Preserve the mouse position used by its independent capture.
                self.popup_pointer = None;
                if self.touches.len() >= 10 || self.touches.contains_key(&finger) {
                    return self.modal_active();
                }
                let Some(id) = self.hit(point, true) else {
                    return self.modal_active();
                };
                self.released.remove(&id);
                if self.frame.layout.elements[&id].collection.is_some() {
                    if self.drag.captured() {
                        return true;
                    }
                    let report = self.frame.layout.clone();
                    let handled = self.collection_touch_command(
                        &report,
                        Some(&id),
                        engine_features::UiCollectionTouchCommand::Down {
                            pointer: format!("touch:{finger}"),
                            point,
                            elapsed_ms,
                        },
                    );
                    if handled {
                        self.focus_command(engine_features::UiFocusCommand::Set(id.clone()));
                        self.touches.insert(finger, (id, point));
                    }
                    return handled || self.modal_active();
                }
                if self.frame.layout.elements[&id].drag_source.is_some() {
                    let pointer = format!("touch:{finger}");
                    self.drag.command(
                        &self.frame.layout,
                        engine_features::UiDragCommand::Down {
                            entity: id.clone(),
                            pointer: pointer.clone(),
                            point,
                        },
                    );
                    if self.drag.pointer() == Some(pointer.as_str()) {
                        self.focus_command(engine_features::UiFocusCommand::Set(id.clone()));
                        if let Some(node) = self.nodes.get(&id) {
                            self.widgets.pointer_down(&id, point, node.resolved.rect);
                        }
                    }
                    self.touches.insert(finger, (id, point));
                    return true;
                }
                if self.touches.values().any(|(owner, _)| owner == &id)
                    || self.pointer_owner.as_ref() == Some(&id)
                {
                    return self.modal_active();
                }
                if let Some(value) = self.control_value(&id, point) {
                    self.pending_controls.insert(id.clone(), value);
                }
                if self.frame.layout.focus_order.contains(&id) {
                    self.focus_command(engine_features::UiFocusCommand::Set(id.clone()));
                }
                if let Some(node) = self.nodes.get(&id) {
                    self.widgets.pointer_down(&id, point, node.resolved.rect);
                }
                self.touches.insert(finger, (id, point));
                true
            }
            TouchPhase::Moved => {
                if let Some((_, position)) = self.touches.get_mut(&finger) {
                    *position = point;
                    self.drag.command(
                        &self.frame.layout,
                        engine_features::UiDragCommand::Move {
                            pointer: format!("touch:{finger}"),
                            point,
                        },
                    );
                    true
                } else {
                    self.modal_active()
                }
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                let Some((id, _)) = self.touches.remove(&finger) else {
                    return self.modal_active();
                };
                if self
                    .frame
                    .layout
                    .elements
                    .get(&id)
                    .is_some_and(|node| node.drag_source.is_some())
                {
                    let pointer = format!("touch:{finger}");
                    if self.drag.pointer() == Some(pointer.as_str()) {
                        self.drag.command(
                            &self.frame.layout,
                            if matches!(phase, TouchPhase::Cancelled) {
                                engine_features::UiDragCommand::Cancel
                            } else {
                                engine_features::UiDragCommand::Up { pointer, point }
                            },
                        );
                        self.collection_drag_tap(point);
                    }
                    return true;
                }
                if matches!(phase, TouchPhase::Cancelled) {
                    self.pending_controls.remove(&id);
                } else if self.widgets.is_widget(&id) {
                    if let Some(node) = self.nodes.get(&id)
                        && node.resolved.contains_point(point)
                    {
                        self.widgets.click(
                            &id,
                            point,
                            node.resolved.rect,
                            node.text.size[1] / node.text.line_count.max(1) as f32,
                        );
                    }
                } else if self.nodes.get(&id).is_some_and(|node| {
                    node.control.is_none() && node.resolved.contains_point(point)
                }) {
                    self.mark_released(&id);
                    self.pulses.insert(id);
                }
                true
            }
        }
    }

    fn collection_drag_tap(&mut self, point: [f32; 2]) {
        if let Some(id) = self.drag.take_tap()
            && let Some(node) = self.nodes.get(&id)
            && node.resolved.collection.is_some()
            && node.resolved.contains_point(point)
        {
            self.widgets.click(&id, point, node.resolved.rect, 0.);
        }
    }

    fn control_value(&self, id: &str, point: [f32; 2]) -> Option<[f32; 2]> {
        let node = self.nodes.get(id)?;
        match node.control.as_ref()? {
            UiControl::Hold { .. } => Some([1., 0.]),
            UiControl::Stick { .. } => {
                let [x, y, w, h] = node.resolved.rect;
                Some([
                    ((point[0] - x - w / 2.) / (w / 2.).max(1.)).clamp(-1., 1.),
                    ((y + h / 2. - point[1]) / (h / 2.).max(1.)).clamp(-1., 1.),
                ])
            }
        }
    }

    pub fn text_input(&mut self, text: &str) -> bool {
        self.interaction_epoch = self.interaction_epoch.wrapping_add(1);
        self.focused
            .as_ref()
            .is_some_and(|id| self.widgets.text(id, text))
    }
    pub fn ime_position(&self) -> Option<[f32; 2]> {
        let node = self.nodes.get(self.focused.as_ref()?)?;
        let (cursor, _) = node.selection?;
        let caret = caret_position(&node.text, cursor).ok()?;
        let point = [
            node.resolved.rect[0] + caret[0],
            node.resolved.rect[1] + caret[1] + caret[2],
        ];
        // Hosts take points; a grid scene's rects are UI pixels at `(x·d + o) / scale`.
        let scale = self.device.as_ref().map_or(1., |d| d.scale);
        Some(self.frame.layout.grid.as_ref().map_or(point, |g| {
            std::array::from_fn(|i| (point[i] * g.divisor as f32 + g.origin[i] as f32) / scale)
        }))
    }
    pub fn text_focused(&self) -> bool {
        self.focused
            .as_ref()
            .is_some_and(|id| self.widgets.is_text(id))
    }
    pub fn key(&mut self, code: &str, down: bool, repeat: bool, shift: bool) -> bool {
        self.interaction_epoch = self.interaction_epoch.wrapping_add(1);
        if down && self.collection_touch.entity.is_some() {
            self.collection_touch_command(
                &self.frame.layout.clone(),
                None,
                engine_features::UiCollectionTouchCommand::Cancel,
            );
        }
        if code == "Escape" && self.drag.captured() {
            if down && !repeat {
                self.drag
                    .command(&self.frame.layout, engine_features::UiDragCommand::Cancel);
            }
            return true;
        }
        if let Some(index) = ["ControlLeft", "ControlRight", "SuperLeft", "SuperRight"]
            .iter()
            .position(|key| *key == code)
        {
            self.shortcut[index] = down;
        }
        if let Some(id) = &self.focused {
            if code == "Escape" && down {
                self.widgets.cancel(id);
            }
            if !matches!(code, "Tab" | "Escape")
                && self
                    .widgets
                    .key(id, code, down, shift, self.shortcut.iter().any(|v| *v))
            {
                return true;
            }
        }
        if code == "Tab" {
            if down && !repeat {
                self.move_focus(if shift { -1 } else { 1 });
            }
            return true;
        }
        if self
            .key_owner
            .as_ref()
            .is_some_and(|(owner, _)| owner == code)
            && !down
        {
            if let Some((_, id)) = self.key_owner.take() {
                self.mark_released(&id);
            }
            return true;
        }
        if code == "Escape"
            && let Some(modal) = self.frame.layout.routing.active_modal.clone()
        {
            // Back: the modal consumes Escape and may pulse its back_action.
            if down && !repeat {
                self.back = self
                    .frame
                    .layout
                    .routing
                    .lifetimes
                    .get(&modal)
                    .map(|generation| (modal, *generation));
            }
            if down {
                self.key_owner = None;
            }
            return true;
        }
        let Some(id) = self.focused.clone() else {
            return false;
        };
        match code {
            "Escape" => {
                if down {
                    self.focus_command(engine_features::UiFocusCommand::Clear);
                    self.key_owner = None;
                }
                true
            }
            "ArrowDown" | "ArrowRight" | "ArrowUp" | "ArrowLeft" => {
                if down && !repeat {
                    self.focus_command(engine_features::UiFocusCommand::Direction(match code {
                        "ArrowUp" => [0., -1.],
                        "ArrowDown" => [0., 1.],
                        "ArrowLeft" => [-1., 0.],
                        _ => [1., 0.],
                    }));
                    self.key_owner = None;
                }
                true
            }
            "Enter" | "Space" => {
                if down
                    && !repeat
                    && let Some(node) = self.nodes.get(&id)
                {
                    if matches!(node.control, Some(UiControl::Hold { .. })) {
                        self.key_owner = Some((code.into(), id.clone()));
                        self.pending_controls.insert(id, [1., 0.]);
                    } else if node.control.is_none() && node.ui.action.is_some() {
                        self.released.remove(&id);
                        self.key_owner = Some((code.into(), id.clone()));
                        self.pulses.insert(id);
                    }
                }
                true
            }
            "PageUp" | "PageDown" | "Home" | "End" => {
                if down {
                    self.scroll_focused(code);
                }
                true
            }
            _ => false,
        }
    }

    fn move_focus(&mut self, direction: isize) {
        self.focus_command(if direction > 0 {
            engine_features::UiFocusCommand::Next
        } else {
            engine_features::UiFocusCommand::Previous
        });
        self.key_owner = None;
    }

    pub fn scroll(&mut self, delta: [f32; 2]) -> bool {
        self.interaction_epoch = self.interaction_epoch.wrapping_add(1);
        if self.collection_touch.entity.is_some() {
            self.collection_touch_command(
                &self.frame.layout.clone(),
                None,
                engine_features::UiCollectionTouchCommand::Cancel,
            );
        }
        if delta.iter().any(|v| !v.is_finite()) {
            return false;
        }
        let mut id = self.hit(self.pointer, false);
        while let Some(current) = id {
            if let Some(modal) = &self.frame.layout.routing.active_modal {
                let mut ancestor = Some(current.as_str());
                let mut inside = false;
                while let Some(id) = ancestor {
                    if id == modal {
                        inside = true;
                        break;
                    }
                    ancestor = self.nodes.get(id).and_then(|node| node.parent.as_deref());
                }
                if !inside {
                    return true;
                }
            }
            let Some(node) = self.nodes.get(&current) else {
                break;
            };
            if self.widgets.collection_command(
                &current,
                engine_features::UiCollectionCommand::Scroll { delta: delta[1] },
            ) {
                self.widgets.project_collections(&mut self.frame.layout);
                self.drag.command(
                    &self.frame.layout,
                    engine_features::UiDragCommand::Reconcile,
                );
                return true;
            }
            if node.resolved.scrollable {
                let offset = self
                    .scroll
                    .get(&current)
                    .copied()
                    .unwrap_or(node.resolved.scroll);
                self.scroll.insert(
                    current,
                    [
                        (offset[0] + delta[0]).clamp(0., node.resolved.scroll_max[0]),
                        (offset[1] + delta[1]).clamp(0., node.resolved.scroll_max[1]),
                    ],
                );
                return true;
            }
            id = node.parent.clone();
        }
        self.modal_active()
    }

    fn scroll_focused(&mut self, code: &str) {
        let mut id = self.focused.clone();
        while let Some(current) = id {
            let Some(node) = self.nodes.get(&current) else {
                break;
            };
            if node.resolved.scrollable {
                let offset = self
                    .scroll
                    .get(&current)
                    .copied()
                    .unwrap_or(node.resolved.scroll);
                let y = match code {
                    "Home" => 0.,
                    "End" => node.resolved.scroll_max[1],
                    "PageUp" => offset[1] - node.resolved.rect[3] * 0.8,
                    _ => offset[1] + node.resolved.rect[3] * 0.8,
                };
                self.scroll.insert(
                    current,
                    [offset[0], y.clamp(0., node.resolved.scroll_max[1])],
                );
                break;
            }
            id = node.parent.clone();
        }
    }

    /// One step's UI input with the whole input lane: 31 messages and 48 KiB.
    pub fn take_input(&mut self, world: &EngineWorld) -> Result<InputState, String> {
        self.take_input_capped(world, 31, 48 * 1024)
    }

    /// `take_input` with an explicit message and byte budget for the drag and widget messages.
    /// MobileCore passes 23 messages and 40 KiB while a host channel is registered (the platform
    /// reserves 8 messages and 16 KiB, `docs/mobile-hosts.md` B4).
    pub fn take_input_capped(
        &mut self,
        world: &EngineWorld,
        messages: usize,
        bytes: usize,
    ) -> Result<InputState, String> {
        if !world.has_component_type::<UiElement>()
            && self.nodes.is_empty()
            && self.frame.layout.elements.is_empty()
            && self.pending_controls.is_empty()
            && self.pulses.is_empty()
            && self.back.is_none()
            && self.touches.is_empty()
            && self.pointer_owner.is_none()
            && self.key_owner.is_none()
            && !self.drag.captured()
        {
            return Ok(InputState::default());
        }
        self.interaction_epoch = self.interaction_epoch.wrapping_add(1);
        let mut layout = engine_features::resolve_world_ui_layout_projected(
            world,
            &UiLayoutRequest {
                device: self.device.clone(),
                viewport: self.frame.layout.viewport,
                scroll: self
                    .scroll
                    .iter()
                    .filter(|(id, _)| {
                        world.get::<UiLayout>(id).is_some_and(|layout| {
                            layout.overflow == engine_features::UiOverflow::Scroll
                        })
                    })
                    .map(|(id, offset)| (id.clone(), *offset))
                    .collect(),
            },
            &self.world_projections,
        )?;
        self.widgets.reconcile(world, &layout);
        self.drag
            .command(&layout, engine_features::UiDragCommand::Reconcile);
        self.focus_state.focused = self.focused.clone();
        self.focused = engine_features::ui_focus_transition(
            &layout,
            &mut self.focus_state,
            engine_features::UiFocusCommand::Reconcile,
        );
        self.reconcile_popups(
            &mut layout,
            self.presentation_started
                .elapsed()
                .as_millis()
                .min(9_007_199_254_740_991) as u64,
        );
        self.frame.layout = layout;
        // Several fixed ticks may run between device paints. Reconcile against
        // current source and visibility before consuming an observation, so a
        // destroyed/recreated or rebound control cannot inherit old capture.
        if !self.pending_controls.is_empty()
            || !self.pulses.is_empty()
            || self.pointer_owner.is_some()
            || self.key_owner.is_some()
            || !self.touches.is_empty()
        {
            let current = &self.frame.layout;
            let eligible = |id: &String| {
                self.nodes.get(id).is_some_and(|old| {
                    world.entity_lifetime(id).as_ref() == Some(&old.lifetime)
                        && world.get::<UiControl>(id) == old.control.as_ref()
                        && world.get::<engine_features::UiDragSource>(id)
                            == old.resolved.drag_source.as_ref().map(|v| &v.source)
                        && world
                            .get::<UiElement>(id)
                            .is_some_and(|ui| ui.action == old.ui.action)
                        && current
                            .elements
                            .get(id)
                            .is_some_and(|node| node.interactive)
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
        }
        let mut controls = self.pending_controls.clone();
        if let Some(id) = &self.pointer_owner
            && let Some(value) = self.control_value(id, self.pointer)
        {
            controls.insert(id.clone(), value);
        }
        for (id, point) in self.touches.values() {
            if let Some(value) = self.control_value(id, *point) {
                controls.insert(id.clone(), value);
            }
        }
        if let Some((_, id)) = &self.key_owner
            && self.nodes.get(id).is_some_and(|n| n.control.is_some())
        {
            controls.insert(id.clone(), [1., 0.]);
        }
        let mut input = map_world_ui_input(
            world,
            &UiInputSample {
                controls: controls
                    .into_iter()
                    .map(|(entity, value)| UiControlSample { entity, value })
                    .collect(),
            },
        )?;
        for id in &self.pulses {
            if let Some(node) = self.nodes.get(id)
                && node.resolved.interactive
                && let Some(action) = &node.ui.action
            {
                input.actions.insert(action.clone(), 1.);
            }
        }
        if let Some((modal, generation)) = self.back.take()
            && self.frame.layout.routing.active_modal.as_ref() == Some(&modal)
            && world.entity_lifetime(&modal).map(|l| l.generation) == Some(generation)
            && let Some(action) = world
                .get::<engine_features::UiFocusScope>(&modal)
                .and_then(|scope| scope.back_action.clone())
        {
            input.actions.insert(action, 1.);
        }
        input.messages = self.drag.messages(&self.frame.layout, world.tick());
        let drag_bytes = serde_json::to_vec(&input.messages)
            .map_err(|error| error.to_string())?
            .len();
        input.messages.extend(self.widgets.messages(
            messages.saturating_sub(input.messages.len()),
            bytes.saturating_sub(drag_bytes),
        )?);
        input.validate()?;
        self.pending_controls.clear();
        self.pulses.clear();
        Ok(input)
    }
}

fn caret_position(report: &UiTextReport, cursor: usize) -> Result<[f32; 3], String> {
    if let Some(shaped) = &report.shaped {
        if let Some(glyph) = shaped
            .glyphs
            .iter()
            .filter(|g| g.cluster >= cursor)
            .min_by_key(|g| g.cluster)
        {
            let height = report.size[1] / report.line_count.max(1) as f32;
            return Ok([
                glyph.position[0],
                (glyph.position[1] - height).max(0.),
                height,
            ]);
        }
        return Ok([
            report.size[0],
            0.,
            report.size[1] / report.line_count.max(1) as f32,
        ]);
    }
    let mut offset = 0;
    let mut last = [0., 0., 20.];
    canvas::with_text_scratch(|faces, _| {
        for fragment in &report.fragments {
            let start = report.plain_text[offset..]
                .find(&fragment.text)
                .map_or(offset, |i| offset + i);
            let end = start + fragment.text.len();
            offset = end;
            let face = faces.get(fragment.italic, fragment.bold)?;
            let scale = fragment.font_size / f32::from(face.units_per_em());
            let prefix = cursor.saturating_sub(start).min(fragment.text.len());
            let mut width = 0.;
            for (i, c) in fragment.text.char_indices() {
                if i >= prefix {
                    break;
                }
                let glyph = face
                    .glyph_index(c)
                    .or_else(|| face.glyph_index('\u{fffd}'))
                    .ok_or("Native caret glyph missing")?;
                width += f32::from(face.glyph_hor_advance(glyph).unwrap_or(0)) * scale
                    + report.letter_spacing;
            }
            last = [
                fragment.position[0] + width,
                fragment.position[1],
                fragment.size[1],
            ];
            if cursor <= end {
                return Ok(last);
            }
        }
        Ok(last)
    })
}

fn ui_accent() -> [f32; 4] {
    [0.3, 0.8, 1., 1.]
}

#[cfg(test)]
fn contains(rect: [f32; 4], point: [f32; 2]) -> bool {
    point[0] >= rect[0]
        && point[1] >= rect[1]
        && point[0] < rect[0] + rect[2]
        && point[1] < rect[1] + rect[3]
}

/// What an image fingerprint hashes: the admitted pixels' identity, not their bytes (images
/// are immutable once admitted; a re-admission is a new allocation).
fn images_fingerprint(images: &NativeUiImages) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for (name, image) in images {
        (
            name,
            std::sync::Arc::as_ptr(image) as usize,
            image.width,
            image.height,
        )
            .hash(&mut hasher);
    }
    hasher.finish()
}

fn paint_key(epoch: u64, size: [u32; 2], raster: &(u32, RasterOptions, u64)) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(epoch.to_le_bytes());
    for value in size {
        hash.update(value.to_le_bytes());
    }
    hash.update(raster.0.to_le_bytes());
    hash.update([u8::from(raster.1.snap)]);
    for names in [&raster.1.aliased_fonts, &raster.1.nearest_images] {
        for name in names {
            hash.update((name.len() as u32).to_le_bytes());
            hash.update(name.as_bytes());
        }
        hash.update([0xff]);
    }
    hash.update(raster.2.to_le_bytes());
    hash.finalize().into()
}

/// The painter's scale. Callers give every coordinate in layout points; the canvas converts
/// to raster pixels where it touches them.
#[derive(Clone, Copy)]
struct Raster<'a> {
    scale: f32,
    options: &'a RasterOptions,
}
#[cfg(test)]
static PLAIN_OPTIONS: RasterOptions = RasterOptions {
    aliased_fonts: BTreeSet::new(),
    nearest_images: BTreeSet::new(),
    snap: false,
};
#[cfg(test)]
impl Raster<'static> {
    const PLAIN: Self = Self {
        scale: 1.,
        options: &PLAIN_OPTIONS,
    };
}
impl Raster<'_> {
    /// A rectangle in raster pixels. Plain paint (scale 1, no snapping) returns it untouched.
    fn rect(&self, rect: [f32; 4]) -> [f32; 4] {
        let s = self.scale;
        if s == 1. && !self.options.snap {
            return rect;
        }
        let snap = |v: f32| if self.options.snap { v.round() } else { v };
        let (x0, y0) = (snap(rect[0] * s), snap(rect[1] * s));
        let (x1, y1) = (snap((rect[0] + rect[2]) * s), snap((rect[1] + rect[3]) * s));
        [x0, y0, x1 - x0, y1 - y0]
    }
    fn aliased(&self, font: &str) -> bool {
        self.options.aliased_fonts.contains(font)
    }
    /// Text rows land on whole raster pixels in snapped and aliased painting.
    fn baseline(&self, y: f32, aliased: bool) -> f32 {
        let y = y * self.scale;
        if self.options.snap || aliased {
            y.round()
        } else {
            y
        }
    }
    fn linear(&self, texture: &str) -> bool {
        self.scale != 1. && !self.options.snap && !self.options.nearest_images.contains(texture)
    }
}

#[cfg(test)]
#[path = "native_ui_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "native_ui_visual_tests.rs"]
mod visual_tests;

#[cfg(test)]
#[path = "native_ui_popup_tests.rs"]
mod popup_tests;

#[cfg(test)]
#[path = "native_ui_collection_tests.rs"]
mod collection_tests;

#[cfg(test)]
#[path = "native_ui_grid_tests.rs"]
mod grid_tests;

#[cfg(test)]
#[path = "native_ui_raster_tests.rs"]
mod raster_tests;
