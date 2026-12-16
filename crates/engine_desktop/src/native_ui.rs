//! A bounded native device/painter adapter for the shared Rust UI report.
//! Layout, visibility, text measurement and virtual-control mapping are owned by
//! engine_features. This module only observes them and paints RGBA pixels.
use engine_core::{EngineWorld, InputState};
#[path = "native_ui_collection_touch.rs"]
mod collection_touch;
#[path = "native_ui_drag.rs"]
mod drag;
#[path = "native_ui_stylized.rs"]
mod stylized;
#[path = "native_ui_widgets.rs"]
mod widgets;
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
        for y in 0..self.height {
            for x in 0..self.width {
                let source = ((y * self.width + x) * 4) as usize;
                for dy in 0..grid.divisor {
                    for dx in 0..grid.divisor {
                        let px = grid.origin[0] + x * grid.divisor + dx;
                        let py = grid.origin[1] + y * grid.divisor + dy;
                        if px < surface[0] && py < surface[1] {
                            let target = ((py * surface[0] + px) * 4) as usize;
                            rgba[target..target + 4]
                                .copy_from_slice(&self.rgba[source..source + 4]);
                        }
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
        self.world_projections = projections.clone();
        // The solver can clamp offsets after a resize or content change. Keep
        // the event accumulator aligned with the last admitted layout.
        for (id, offset) in &mut self.scroll {
            if let Some(node) = report.elements.get(id) {
                *offset = node.scroll;
            }
        }
        let bitmap_labels = report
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
            .collect::<Vec<_>>();
        let bitmap_text = !bitmap_labels.is_empty();
        self.bitmap_text_nonintegral = if report.grid.is_none() {
            // A device-scale raster is drawn 1:1 (or exactly ×d); a point-sized one is stretched.
            let scale = if raster_scale == 1. {
                self.device.as_ref().map_or(1., |d| d.scale)
            } else {
                raster_scale
            };
            bitmap_labels
                .iter()
                .filter(|b| (scale * f32::from(b.scale)).fract() != 0.)
                .count()
        } else {
            0
        };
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
        let options_orig = options.clone();
        let options = RasterOptions {
            snap: options.snap && !grid_frame,
            ..options.clone()
        };
        let raster = (raster_scale.to_bits(), options, img_fp);
        let changed = self.nodes != nodes
            || self.frame.width != raster_width
            || self.frame.height != raster_height
            || self.painted_raster.as_ref() != Some(&raster)
            || self.painted_focus != self.focused
            || self.painted_drag != self.drag.feedback;
        self.nodes = nodes;
        self.frame.layout = report;
        if changed {
            // Reuse existing RGBA backing buffer in-place to avoid 8-15 MiB allocations per HUD change.
            let needed = raster_width as usize * raster_height as usize * 4;
            let mut pixels = std::mem::take(&mut self.frame.rgba);
            pixels.resize(needed, 0);
            clear_rgba_buffer(&mut pixels);
            let mut ordered: Vec<_> = self.nodes.iter().collect();
            ordered.sort_by_key(|(id, node)| (node.resolved.z_index, *id));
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
                    for rect in [
                        [x, y, w, b],
                        [x, y + h - b, w, b],
                        [x, y + b, b, h - 2. * b],
                        [x + w - b, y + b, b, h - 2. * b],
                    ] {
                        canvas.rect(rect, paint_clip, paint.border_color.unwrap());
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
                        for border in [
                            [x, y, w, b],
                            [x, y + h - b, w, b],
                            [x, y + b, b, h - 2. * b],
                            [x + w - b, y + b, b, h - 2. * b],
                        ] {
                            canvas.rect(border, clip, tint(p.paint.border_color.unwrap()));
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
        self.steady_cache = world_cache_key.map(|world_key| SteadyRenderKey {
            world_key,
            interaction_epoch: self.interaction_epoch,
            size: [width, height],
            raster: (raster_scale.to_bits(), options_orig, img_fp),
            projections: projections.clone(),
        });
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
    let mut faces = EmbeddedFaces::default();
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
}

fn ui_accent() -> [f32; 4] {
    [0.3, 0.8, 1., 1.]
}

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

struct Canvas<'a> {
    width: u32,
    height: u32,
    pixels: &'a mut [u8],
    masks: &'a [engine_features::UiResolvedMask],
    raster: Raster<'a>,
}

type OutlineScratch = (Vec<f32>, Vec<(f32, i32)>, Vec<([f32; 2], [f32; 2])>);

thread_local! {
    static OUTLINE_SCRATCH: std::cell::RefCell<OutlineScratch> =
        const { std::cell::RefCell::new((Vec::new(), Vec::new(), Vec::new())) };
}

#[derive(Default)]
struct EmbeddedFaces {
    regular: Option<Face<'static>>,
    italic: Option<Face<'static>>,
}
impl EmbeddedFaces {
    fn get(&mut self, italic: bool, bold: bool) -> Result<&mut Face<'static>, String> {
        let slot = if italic {
            &mut self.italic
        } else {
            &mut self.regular
        };
        if slot.is_none() {
            *slot = Some(Face::parse(ui_font_bytes(italic), 0).map_err(|e| e.to_string())?);
        }
        let face = slot.as_mut().expect("embedded face");
        face.set_variation(Tag::from_bytes(b"wght"), if bold { 700. } else { 400. });
        Ok(face)
    }
}

#[inline(always)]
fn blend_pixel_unchecked(dest: &mut [u8], color: [f32; 4], alpha: f32) {
    if alpha <= 0. {
        return;
    }
    if alpha == 1. {
        dest[0] = (color[0] * 255.).round() as u8;
        dest[1] = (color[1] * 255.).round() as u8;
        dest[2] = (color[2] * 255.).round() as u8;
        dest[3] = 255;
        return;
    }
    let old = dest[3] as f32 / 255.;
    let inv_alpha = 1. - alpha;
    let combined = alpha + old * inv_alpha;
    if combined <= 0. {
        return;
    }
    for channel in 0..3 {
        dest[channel] = (((color[channel] * alpha + dest[channel] as f32 / 255. * old * inv_alpha)
            / combined)
            * 255.)
            .round() as u8;
    }
    dest[3] = (combined * 255.).round() as u8;
}
const PARALLEL_UI_PIXELS: usize = 65_536;
const PARALLEL_UI_MIN_ROWS: usize = 8;

fn clear_rgba_buffer(pixels: &mut [u8]) {
    if pixels.len() >= PARALLEL_UI_PIXELS * 4 {
        engine_features::parallel::for_each_chunk_mut(pixels, 65_536, |_, chunk| {
            chunk.fill(0);
        });
    } else {
        pixels.fill(0);
    }
}

#[inline(always)]
fn blend_row_pixel_unmasked(row: &mut [u8], px: u32, color: [f32; 4], coverage: f32) {
    let alpha = color[3] * coverage;
    if alpha <= 0. {
        return;
    }
    let offset = (px as usize) * 4;
    blend_pixel_unchecked(&mut row[offset..offset + 4], color, alpha);
}

#[inline(always)]
fn blend_row_pixel(
    row: &mut [u8],
    px: u32,
    py: u32,
    color: [f32; 4],
    coverage: f32,
    masks: &[engine_features::UiResolvedMask],
    scale: f32,
) {
    if !masks.is_empty()
        && !engine_features::ui_masks_contain(
            masks,
            [(px as f32 + 0.5) / scale, (py as f32 + 0.5) / scale],
        )
    {
        return;
    }
    blend_row_pixel_unmasked(row, px, color, coverage);
}

#[allow(clippy::too_many_arguments)]
fn clear_region_band(
    band: &mut [u8],
    row_stride: usize,
    start_y: u32,
    left: u32,
    right: u32,
    rect: [f32; 4],
    clip: [f32; 4],
    masks: &[engine_features::UiResolvedMask],
    scale: f32,
) {
    let rows = band.len() / row_stride;
    for local_y in 0..rows {
        let y = start_y + local_y as u32;
        let row = &mut band[local_y * row_stride..(local_y + 1) * row_stride];
        for x in left..right {
            let point = [x as f32 + 0.5, y as f32 + 0.5];
            if contains(rect, point)
                && contains(clip, point)
                && engine_features::ui_masks_contain(masks, point.map(|v| v / scale))
            {
                let start = (x as usize) * 4;
                row[start..start + 4].fill(0);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_rect_band(
    band: &mut [u8],
    row_stride: usize,
    start_y: u32,
    x: u32,
    end_x: u32,
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
    color: [f32; 4],
    masks: &[engine_features::UiResolvedMask],
    scale: f32,
) {
    let rows = band.len() / row_stride;
    if !masks.is_empty() {
        for local_y in 0..rows {
            let py = start_y + local_y as u32;
            let vertical = ((py as f32 + 1.).min(y1) - (py as f32).max(y0)).clamp(0., 1.);
            if vertical <= 0. {
                continue;
            }
            let row = &mut band[local_y * row_stride..(local_y + 1) * row_stride];
            for px in x..end_x {
                let horizontal = ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
                blend_row_pixel(row, px, py, color, horizontal * vertical, masks, scale);
            }
        }
        return;
    }
    let inner_x = (x0.ceil().max(x as f32) as u32).min(end_x);
    let inner_end_x = (x1.floor().max(0.) as u32).clamp(inner_x, end_x);
    let opaque = color[3] == 1.;
    let packed = [
        (color[0] * 255.).round() as u8,
        (color[1] * 255.).round() as u8,
        (color[2] * 255.).round() as u8,
        255,
    ];
    for local_y in 0..rows {
        let py = start_y + local_y as u32;
        let vertical = ((py as f32 + 1.).min(y1) - (py as f32).max(y0)).clamp(0., 1.);
        if vertical <= 0. {
            continue;
        }
        let row = &mut band[local_y * row_stride..(local_y + 1) * row_stride];
        for px in x..inner_x {
            let horizontal = ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
            blend_row_pixel_unmasked(row, px, color, horizontal * vertical);
        }
        if inner_x < inner_end_x {
            let start = (inner_x as usize) * 4;
            let end = (inner_end_x as usize) * 4;
            if opaque && vertical == 1. {
                row[start..end].as_chunks_mut::<4>().0.fill(packed);
            } else {
                let alpha = color[3] * vertical;
                for dest in row[start..end].as_chunks_mut::<4>().0 {
                    blend_pixel_unchecked(dest, color, alpha);
                }
            }
        }
        for px in inner_end_x..end_x {
            let horizontal = ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
            blend_row_pixel_unmasked(row, px, color, horizontal * vertical);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn blit_quad_band(
    band: &mut [u8],
    row_stride: usize,
    start_y: u32,
    x: u32,
    ex: u32,
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
    rect: [f32; 4],
    image: &NativeUiImage,
    source: [f32; 4],
    tint: [f32; 4],
    linear: bool,
    solid: bool,
    masks: &[engine_features::UiResolvedMask],
    scale: f32,
) {
    let rows = band.len() / row_stride;
    let (w, h) = (rect[2], rect[3]);
    let max_sx = image.width - 1;
    let max_sy = image.height - 1;
    let unmasked = masks.is_empty();
    for local_y in 0..rows {
        let py = start_y + local_y as u32;
        let vertical = ((py as f32 + 1.).min(y1) - (py as f32).max(y0)).clamp(0., 1.);
        if vertical <= 0. {
            continue;
        }
        let row = &mut band[local_y * row_stride..(local_y + 1) * row_stride];
        let v = ((py as f32 + 0.5 - rect[1]) / h).clamp(0., 0.999999);
        if !linear {
            let sy = ((source[1] + v * source[3]).floor() as u32).min(max_sy);
            let src_row = (sy * image.width) as usize;
            for px in x..ex {
                let u = ((px as f32 + 0.5 - rect[0]) / w).clamp(0., 0.999999);
                let sx = ((source[0] + u * source[2]).floor() as u32).min(max_sx);
                let src_offset = (src_row + sx as usize) * 4;
                let src_alpha = image.rgba[src_offset + 3];
                if src_alpha == 0 {
                    continue;
                }
                let alpha_f = src_alpha as f32 / 255. * tint[3];
                let color = if solid {
                    [tint[0], tint[1], tint[2], alpha_f]
                } else {
                    [
                        image.rgba[src_offset] as f32 / 255. * tint[0],
                        image.rgba[src_offset + 1] as f32 / 255. * tint[1],
                        image.rgba[src_offset + 2] as f32 / 255. * tint[2],
                        alpha_f,
                    ]
                };
                let horizontal = ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
                if unmasked {
                    blend_row_pixel_unmasked(row, px, color, horizontal * vertical);
                } else {
                    blend_row_pixel(row, px, py, color, horizontal * vertical, masks, scale);
                }
            }
        } else {
            for px in x..ex {
                let u = ((px as f32 + 0.5 - rect[0]) / w).clamp(0., 0.999999);
                let texel = bilinear(image, source, [u, v]);
                if texel[3] <= 0. {
                    continue;
                }
                let color = if solid {
                    [tint[0], tint[1], tint[2], texel[3] * tint[3]]
                } else {
                    [
                        texel[0] * tint[0],
                        texel[1] * tint[1],
                        texel[2] * tint[2],
                        texel[3] * tint[3],
                    ]
                };
                let horizontal = ((px as f32 + 1.).min(x1) - (px as f32).max(x0)).clamp(0., 1.);
                if unmasked {
                    blend_row_pixel_unmasked(row, px, color, horizontal * vertical);
                } else {
                    blend_row_pixel(row, px, py, color, horizontal * vertical, masks, scale);
                }
            }
        }
    }
}

impl Canvas<'_> {
    fn clear_region(&mut self, rect: [f32; 4], clip: [f32; 4]) {
        let (rect, clip) = (self.raster.rect(rect), self.raster.rect(clip));
        let left = rect[0].max(clip[0]).max(0.).floor() as u32;
        let top = rect[1].max(clip[1]).max(0.).floor() as u32;
        let right = (rect[0] + rect[2])
            .min(clip[0] + clip[2])
            .min(self.width as f32)
            .max(0.)
            .ceil() as u32;
        let bottom = (rect[1] + rect[3])
            .min(clip[1] + clip[3])
            .min(self.height as f32)
            .max(0.)
            .ceil() as u32;
        if left >= right || top >= bottom {
            return;
        }
        let rows = (bottom - top) as usize;
        let cols = (right - left) as usize;
        let row_stride = self.width as usize * 4;
        let masks = self.masks;
        let scale = self.raster.scale;
        let band = &mut self.pixels[(top as usize * row_stride)..(bottom as usize * row_stride)];
        if rows >= PARALLEL_UI_MIN_ROWS && rows.saturating_mul(cols) >= PARALLEL_UI_PIXELS {
            engine_features::parallel::for_each_row_band_mut(
                band,
                row_stride,
                PARALLEL_UI_MIN_ROWS,
                |local_row, sub_band| {
                    clear_region_band(
                        sub_band,
                        row_stride,
                        top + local_row as u32,
                        left,
                        right,
                        rect,
                        clip,
                        masks,
                        scale,
                    );
                },
            );
        } else {
            clear_region_band(band, row_stride, top, left, right, rect, clip, masks, scale);
        }
    }
    /// A raster-pixel position in layout points, for masks.
    fn point(&self, point: [f32; 2]) -> [f32; 2] {
        point.map(|v| v / self.raster.scale)
    }
    #[inline]
    fn pixel(&mut self, x: u32, y: u32, color: [f32; 4], coverage: f32) {
        if !self.masks.is_empty()
            && !engine_features::ui_masks_contain(
                self.masks,
                self.point([x as f32 + 0.5, y as f32 + 0.5]),
            )
        {
            return;
        }
        self.pixel_unmasked(x, y, color, coverage);
    }

    #[inline]
    fn pixel_unmasked(&mut self, x: u32, y: u32, color: [f32; 4], coverage: f32) {
        let alpha = color[3] * coverage;
        if alpha <= 0. {
            return;
        }
        let offset = ((y * self.width + x) * 4) as usize;
        blend_pixel_unchecked(&mut self.pixels[offset..offset + 4], color, alpha);
    }

    fn bounds(&self, rect: [f32; 4], clip: [f32; 4]) -> [u32; 4] {
        let x = rect[0].max(clip[0]).max(0.).floor().min(self.width as f32) as u32;
        let y = rect[1].max(clip[1]).max(0.).floor().min(self.height as f32) as u32;
        let end_x = (rect[0] + rect[2])
            .min(clip[0] + clip[2])
            .max(0.)
            .ceil()
            .min(self.width as f32) as u32;
        let end_y = (rect[1] + rect[3])
            .min(clip[1] + clip[3])
            .max(0.)
            .ceil()
            .min(self.height as f32) as u32;
        [x, y, end_x.max(x), end_y.max(y)]
    }

    fn rect(&mut self, rect: [f32; 4], clip: [f32; 4], color: [f32; 4]) {
        if color[3] <= 0. {
            return;
        }
        let (rect, clip) = (self.raster.rect(rect), self.raster.rect(clip));
        let [x, y, end_x, end_y] = self.bounds(rect, clip);
        if x >= end_x || y >= end_y {
            return;
        }
        let x0 = rect[0].max(clip[0]);
        let x1 = (rect[0] + rect[2]).min(clip[0] + clip[2]);
        let y0 = rect[1].max(clip[1]);
        let y1 = (rect[1] + rect[3]).min(clip[1] + clip[3]);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let rows = (end_y - y) as usize;
        let cols = (end_x - x) as usize;
        let row_stride = self.width as usize * 4;
        let masks = self.masks;
        let scale = self.raster.scale;
        let band = &mut self.pixels[(y as usize * row_stride)..(end_y as usize * row_stride)];
        if rows >= PARALLEL_UI_MIN_ROWS && rows.saturating_mul(cols) >= PARALLEL_UI_PIXELS {
            engine_features::parallel::for_each_row_band_mut(
                band,
                row_stride,
                PARALLEL_UI_MIN_ROWS,
                |local_row, sub_band| {
                    fill_rect_band(
                        sub_band,
                        row_stride,
                        y + local_row as u32,
                        x,
                        end_x,
                        x0,
                        x1,
                        y0,
                        y1,
                        color,
                        masks,
                        scale,
                    );
                },
            );
        } else {
            fill_rect_band(
                band, row_stride, y, x, end_x, x0, x1, y0, y1, color, masks, scale,
            );
        }
    }

    fn image_layers(
        &mut self,
        report: &engine_features::UiImageReport,
        images: &NativeUiImages,
        origin: [f32; 4],
        clip: [f32; 4],
    ) {
        self.image(report, &images[&report.texture], origin, clip);
        for overlay in &report.overlays {
            self.image(overlay, &images[&overlay.texture], origin, clip);
        }
    }

    fn image(
        &mut self,
        report: &engine_features::UiImageReport,
        image: &NativeUiImage,
        origin: [f32; 4],
        clip: [f32; 4],
    ) {
        self.image_mask(report, image, origin, clip, false);
    }
    fn image_mask(
        &mut self,
        report: &engine_features::UiImageReport,
        image: &NativeUiImage,
        origin: [f32; 4],
        clip: [f32; 4],
        solid: bool,
    ) {
        if image.is_placeholder() || report.tint[3] <= 0. {
            return;
        }
        // Glyph atlases (`solid` effects and bitmap fonts) are always sampled nearest.
        let linear = !solid && self.raster.linear(&report.texture);
        let clip = self.raster.rect(clip);
        for quad in &report.quads {
            let [qx, qy, w, h] = quad.rect;
            self.blit_quad(
                image,
                quad.source,
                [origin[0] + qx, origin[1] + qy, w, h],
                report.tint,
                clip,
                linear,
                solid,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn blit_quad(
        &mut self,
        image: &NativeUiImage,
        source: [f32; 4],
        rect: [f32; 4],
        tint: [f32; 4],
        clip_raster: [f32; 4],
        linear: bool,
        solid: bool,
    ) {
        if tint[3] <= 0. {
            return;
        }
        let rect = self.raster.rect(rect);
        let (w, h) = (rect[2], rect[3]);
        if w <= 0. || h <= 0. {
            return;
        }
        let [x, y, ex, ey] = self.bounds(rect, clip_raster);
        if x >= ex || y >= ey {
            return;
        }
        let x0 = rect[0].max(clip_raster[0]);
        let x1 = (rect[0] + w).min(clip_raster[0] + clip_raster[2]);
        let y0 = rect[1].max(clip_raster[1]);
        let y1 = (rect[1] + h).min(clip_raster[1] + clip_raster[3]);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let rows = (ey - y) as usize;
        let cols = (ex - x) as usize;
        let row_stride = self.width as usize * 4;
        let masks = self.masks;
        let scale = self.raster.scale;
        let band = &mut self.pixels[(y as usize * row_stride)..(ey as usize * row_stride)];
        if rows >= PARALLEL_UI_MIN_ROWS && rows.saturating_mul(cols) >= PARALLEL_UI_PIXELS {
            engine_features::parallel::for_each_row_band_mut(
                band,
                row_stride,
                PARALLEL_UI_MIN_ROWS,
                |local_row, sub_band| {
                    blit_quad_band(
                        sub_band,
                        row_stride,
                        y + local_row as u32,
                        x,
                        ex,
                        x0,
                        x1,
                        y0,
                        y1,
                        rect,
                        image,
                        source,
                        tint,
                        linear,
                        solid,
                        masks,
                        scale,
                    );
                },
            );
        } else {
            blit_quad_band(
                band, row_stride, y, x, ex, x0, x1, y0, y1, rect, image, source, tint, linear,
                solid, masks, scale,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn shaped_colored(
        &mut self,
        report: &engine_features::UiShapedReport,
        face: &Face<'_>,
        origin: [f32; 2],
        clip: [f32; 4],
        aliased: bool,
        color_override: Option<[f32; 4]>,
        outline: &mut Outline,
    ) -> Result<(), String> {
        let s = self.raster.scale;
        for glyph in &report.glyphs {
            outline.reset(
                [
                    (origin[0] + glyph.position[0]) * s,
                    self.raster.baseline(origin[1] + glyph.position[1], aliased),
                ],
                glyph.scale * s,
            );
            face.outline_glyph(ttf_parser::GlyphId(glyph.glyph), outline);
            if outline.overflow {
                return Err("Native shaped glyph exceeds 8192 edges".into());
            }
            self.outline(
                outline,
                clip,
                color_override.unwrap_or(glyph.color),
                aliased,
            );
        }
        for decoration in &report.decorations {
            let mut rect = decoration.rect;
            rect[0] += origin[0];
            rect[1] += origin[1];
            self.rect(rect, clip, color_override.unwrap_or(decoration.color));
        }
        Ok(())
    }

    fn text(
        &mut self,
        report: &UiTextReport,
        origin: [f32; 2],
        clip: [f32; 4],
    ) -> Result<(), String> {
        let mut faces = EmbeddedFaces::default();
        let mut outline = Outline::new([0.; 2], 1.);
        self.text_colored(report, origin, clip, None, &mut faces, &mut outline)
    }

    fn text_colored(
        &mut self,
        report: &UiTextReport,
        origin: [f32; 2],
        clip: [f32; 4],
        color_override: Option<[f32; 4]>,
        faces: &mut EmbeddedFaces,
        outline: &mut Outline,
    ) -> Result<(), String> {
        let aliased = self.raster.aliased(&report.font);
        let s = self.raster.scale;
        for fragment in &report.fragments {
            let face = faces.get(fragment.italic, fragment.bold)?;
            let scale = fragment.font_size / f32::from(face.units_per_em());
            let natural = f32::from(face.ascender() - face.descender()) * scale;
            let baseline = origin[1]
                + fragment.position[1]
                + (fragment.size[1] - natural) / 2.
                + f32::from(face.ascender()) * scale;
            let color = color_override.unwrap_or(fragment.color);
            let mut x = origin[0] + fragment.position[0];
            for character in fragment.text.chars() {
                let glyph = face
                    .glyph_index(character)
                    .or_else(|| face.glyph_index('\u{fffd}'))
                    .ok_or("Native font has no replacement glyph")?;
                outline.reset([x * s, self.raster.baseline(baseline, aliased)], scale * s);
                face.outline_glyph(glyph, outline);
                if outline.overflow {
                    return Err("Native font glyph exceeds 8192 outline edges".into());
                }
                self.outline(outline, clip, color, aliased);
                x += f32::from(face.glyph_hor_advance(glyph).unwrap_or(0)) * scale
                    + report.letter_spacing;
            }
            if fragment.underline {
                self.rect(
                    [
                        origin[0] + fragment.position[0],
                        baseline + fragment.font_size * 0.1,
                        fragment.size[0],
                        (fragment.font_size / 16.).max(1.),
                    ],
                    clip,
                    color,
                );
            }
        }
        Ok(())
    }

    /// `outline` is already in raster pixels; `clip` is in points.
    fn outline(&mut self, outline: &Outline, clip: [f32; 4], color: [f32; 4], aliased: bool) {
        if outline.edges.is_empty() || color[3] <= 0. {
            return;
        }
        let clip = self.raster.rect(clip);
        let [min, max] = outline.bounds;
        let [x, y, end_x, end_y] =
            self.bounds([min[0], min[1], max[0] - min[0], max[1] - min[1]], clip);
        let span = (end_x - x) as usize;
        if span == 0 || end_y <= y {
            return;
        }
        let unmasked = self.masks.is_empty();
        OUTLINE_SCRATCH.with(|scratch| {
            let mut guard = scratch.borrow_mut();
            let (coverage, crossings, row_edges) = &mut *guard;
            coverage.resize(span, 0.);
            if crossings.capacity() < outline.edges.len() {
                crossings.reserve(outline.edges.len() - crossings.capacity());
            }
            for py in y..end_y {
                let row_top = py as f32;
                let row_bot = row_top + 1.;
                row_edges.clear();
                for &(a, b) in &outline.edges {
                    let (min_y, max_y) = if a[1] <= b[1] {
                        (a[1], b[1])
                    } else {
                        (b[1], a[1])
                    };
                    if max_y > row_top && min_y < row_bot {
                        row_edges.push((a, b));
                    }
                }
                if row_edges.is_empty() {
                    continue;
                }
                coverage.fill(0.);
                for sample in 0..4 {
                    let sy = row_top + (sample as f32 + 0.5) / 4.;
                    if sy < clip[1] || sy >= clip[1] + clip[3] {
                        continue;
                    }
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
                            let left = start.max(clip[0]).max(x as f32);
                            let right = position.min(clip[0] + clip[2]).min(end_x as f32);
                            if right <= left {
                                continue;
                            }
                            for px in left.floor() as u32..right.ceil() as u32 {
                                coverage[(px - x) as usize] +=
                                    ((px as f32 + 1.).min(right) - (px as f32).max(left)).max(0.)
                                        / 4.;
                            }
                        }
                    }
                }
                for (column, cov) in coverage.iter().enumerate() {
                    if *cov > 0. {
                        let cov = cov.min(1.);
                        if aliased {
                            if cov >= 0.5 {
                                if unmasked {
                                    self.pixel_unmasked(x + column as u32, py, color, 1.);
                                } else {
                                    self.pixel(x + column as u32, py, color, 1.);
                                }
                            }
                        } else if unmasked {
                            self.pixel_unmasked(x + column as u32, py, color, cov);
                        } else {
                            self.pixel(x + column as u32, py, color, cov);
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
    }
}

/// Bilinear sample of a quad's source rectangle at `uv` (0..1 across the quad), clamped to the
/// rectangle so a nine-slice neighbour never bleeds in, interpolated premultiplied.
fn bilinear(image: &NativeUiImage, source: [f32; 4], uv: [f32; 2]) -> [f32; 4] {
    let at = |texel: [u32; 2]| -> [f32; 4] {
        let x = texel[0].min(image.width - 1);
        let y = texel[1].min(image.height - 1);
        let offset = ((y * image.width + x) * 4) as usize;
        std::array::from_fn(|i| image.rgba[offset + i] as f32 / 255.)
    };
    let position: [f32; 2] = std::array::from_fn(|i| source[i] + uv[i] * source[2 + i] - 0.5);
    let low: [f32; 2] = std::array::from_fn(|i| source[i].max(0.));
    let high: [f32; 2] = std::array::from_fn(|i| (source[i] + source[2 + i] - 1.).max(low[i]));
    let first: [f32; 2] = std::array::from_fn(|i| position[i].floor().clamp(low[i], high[i]));
    let second: [f32; 2] = std::array::from_fn(|i| (first[i] + 1.).min(high[i]));
    let weight: [f32; 2] = std::array::from_fn(|i| (position[i] - first[i]).clamp(0., 1.));
    let mut sum = [0f32; 4];
    for (dx, wx) in [(first[0], 1. - weight[0]), (second[0], weight[0])] {
        for (dy, wy) in [(first[1], 1. - weight[1]), (second[1], weight[1])] {
            let texel = at([dx as u32, dy as u32]);
            let w = wx * wy;
            for channel in 0..3 {
                sum[channel] += texel[channel] * texel[3] * w;
            }
            sum[3] += texel[3] * w;
        }
    }
    if sum[3] <= 0. {
        return [0.; 4];
    }
    [sum[0] / sum[3], sum[1] / sum[3], sum[2] / sum[3], sum[3]]
}

/// Font curves are flattened only for painting, never measurement. Fixed
/// subdivisions and edge limits keep device work bounded independently of text.
struct Outline {
    origin: [f32; 2],
    scale: f32,
    start: [f32; 2],
    last: [f32; 2],
    edges: Vec<([f32; 2], [f32; 2])>,
    bounds: [[f32; 2]; 2],
    overflow: bool,
}
impl Outline {
    fn new(origin: [f32; 2], scale: f32) -> Self {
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
    fn reset(&mut self, origin: [f32; 2], scale: f32) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::EngineBuilder;
    use engine_features::resolve_world_ui_layout;
    use engine_features::{FeaturesPlugin, UI, UI_LAYOUT, UI_TEXT};
    use serde_json::json;
    const BUTTON: &str = "d2000000-0000-4000-8000-000000000001";
    fn engine() -> engine_core::Engine {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder
            .register_action("confirm", "Confirm", 0., 1.)
            .unwrap();
        builder.register_action("back", "Back", 0., 1.).unwrap();
        builder.build(serde_json::from_value(json!({"schema_version":1,"id":"d2000000-0000-4000-8000-000000000099","label":"Native UI fixture","entities":{
            BUTTON:{"label":"Button","parent":null,"components":{
                UI:{"kind":"button","text":"Native button","rect":[8,8,180,48],"background":[0.1,0.2,0.3,0.8],"action":"confirm"},
                UI_LAYOUT:{"padding":[4,4,4,4]},UI_TEXT:{}
            }}
        }})).unwrap(),1).unwrap()
    }

    const DRAG_SOURCE: &str = "d2000000-0000-4000-8000-000000000020";
    const DROP_TARGET: &str = "d2000000-0000-4000-8000-000000000021";

    fn drag_engine() -> engine_core::Engine {
        engine()
            .edited_candidate(|world| {
                for (id, rect, declaration) in [
                    (
                        DRAG_SOURCE,
                        [8, 75, 80, 40],
                        (
                            engine_features::UI_DRAG_SOURCE,
                            json!({"payload":{"kind":"fixture","value":"card"},"threshold":8}),
                        ),
                    ),
                    (
                        DROP_TARGET,
                        [180, 75, 100, 40],
                        (
                            engine_features::UI_DROP_TARGET,
                            json!({"accepts":["fixture"]}),
                        ),
                    ),
                ] {
                    world.spawn(
                        id,
                        engine_model::EntityDef {
                            label: "Drag surface".into(),
                            parent: None,
                            components: [
                                (UI.into(), json!({"kind":"panel","rect":rect})),
                                (declaration.0.into(), declaration.1),
                            ]
                            .into(),
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap()
    }

    fn drag_kinds(input: &InputState) -> Vec<&str> {
        input
            .messages
            .iter()
            .filter(|message| message.channel == engine_features::UI_DRAG_CHANNEL)
            .map(|message| message.payload["kind"].as_str().unwrap())
            .collect()
    }

    /// MH-09a: a drag in flight and more pending widget edits than the 23-message cap admits
    /// beside a host channel; the capped frame, the capture reset and a full platform batch
    /// (8 messages, 16 KiB) fill the 32-message lane exactly and step.
    #[test]
    fn capped_frame_with_a_drag_leaves_room_for_the_platform_batch() {
        let mut engine = drag_engine()
            .edited_candidate(|world| {
                for n in 0..30u32 {
                    world.spawn(
                        &format!("d2000000-0000-4000-8000-0000000001{n:02}"),
                        engine_model::EntityDef {
                            label: "Text".into(),
                            parent: None,
                            components: [
                                (
                                    UI.into(),
                                    json!({"rect":[(n % 10) * 31, 125 + (n / 10) * 15, 30, 14]}),
                                ),
                                (
                                    engine_features::UI_WIDGET.into(),
                                    json!({"control":{"kind":"text_entry","initial":"","max_bytes":64}}),
                                ),
                                (UI_TEXT.into(), json!({})),
                            ]
                            .into(),
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap();
        let mut ui = NativeUi::new();
        ui.render(engine.world(), 320, 180).unwrap();
        for _ in 0..40 {
            ui.key("Tab", true, false, false);
            ui.text_input("x");
        }
        ui.pointer_move([20., 90.]);
        assert!(ui.pointer_button(true));
        ui.pointer_move([205., 90.]);
        let frame = ui.take_input_capped(engine.world(), 23, 40 * 1024).unwrap();
        let bytes = serde_json::to_vec(&frame.messages).unwrap().len();
        assert_eq!(frame.messages.len(), 23, "more than 23 were pending");
        assert!(bytes <= 40 * 1024, "{bytes}");
        assert!(!drag_kinds(&frame).is_empty(), "the drag rides first");
        let mut lane = vec![engine_core::input_contexts::capture_reset_message()];
        lane.extend((0..8).map(|n| engine_core::InputMessage {
            channel: "engine.platform@1".into(),
            entity: DRAG_SOURCE.into(),
            payload: json!({"pad": "p".repeat(1900), "n": n}),
        }));
        let mut full = frame.clone();
        full.messages.extend(lane);
        assert_eq!(full.messages.len(), 32);
        full.validate().expect("the full lane validates");
        engine.step(frame).expect("the capped frame steps");
    }

    #[test]
    fn pointer_drag_threshold_and_ordered_delivery_are_read_only() {
        let mut engine = drag_engine();
        let checkpoint = engine.checkpoint().unwrap();
        let mut ui = NativeUi::new();
        ui.render(engine.world(), 320, 180).unwrap();
        ui.pointer_move([20., 90.]);
        assert!(ui.pointer_button(true));
        assert!(ui.pointer_captured());
        assert_eq!(ui.focused(), Some(DRAG_SOURCE));
        ui.pointer_move([23., 91.]);
        ui.pointer_button(false);
        assert!(ui.take_input(engine.world()).unwrap().messages.is_empty());
        ui.pointer_move([20., 90.]);
        ui.pointer_button(true);
        ui.pointer_move([205., 90.]);
        ui.pointer_button(false);
        let input = ui.take_input(engine.world()).unwrap();
        assert_eq!(drag_kinds(&input), ["start", "move", "drop"]);
        assert_eq!(input.messages[2].payload["target"], DROP_TARGET);
        assert!(input.actions.is_empty());
        assert!(!ui.pointer_captured());
        assert_eq!(engine.checkpoint().unwrap(), checkpoint);
        engine.step(input).unwrap();
        assert_eq!(
            engine
                .world()
                .resource::<engine_features::UiDragEvents>()
                .unwrap()
                .events
                .len(),
            3
        );
        assert!(ui.take_input(engine.world()).unwrap().messages.is_empty());
    }

    #[test]
    fn touch_drag_keeps_one_pointer_and_cancellation_never_clicks() {
        let engine = drag_engine();
        let mut ui = NativeUi::new();
        ui.render(engine.world(), 320, 180).unwrap();
        assert!(ui.touch(1, TouchPhase::Started, [20., 90.]));
        assert_eq!(ui.focused(), Some(DRAG_SOURCE));
        assert!(ui.touch(2, TouchPhase::Started, [30., 90.]));
        ui.touch(2, TouchPhase::Moved, [205., 90.]);
        ui.touch(2, TouchPhase::Ended, [205., 90.]);
        assert!(ui.take_input(engine.world()).unwrap().messages.is_empty());
        ui.touch(1, TouchPhase::Moved, [205., 90.]);
        ui.touch(1, TouchPhase::Cancelled, [205., 90.]);
        let input = ui.take_input(engine.world()).unwrap();
        assert_eq!(drag_kinds(&input), ["start", "move", "cancel"]);
        assert!(input.actions.is_empty());
        assert!(!ui.touch(1, TouchPhase::Ended, [205., 90.]));
    }

    #[test]
    fn drag_source_keyboard_focus_never_synthesizes_click_or_drag() {
        let engine = drag_engine();
        let before = engine.checkpoint().unwrap();
        let mut ui = NativeUi::new();
        ui.render(engine.world(), 320, 180).unwrap();
        assert!(ui.key("Tab", true, false, false));
        assert_eq!(ui.focused(), Some(BUTTON));
        assert!(ui.key("Tab", true, false, false));
        assert_eq!(ui.focused(), Some(DRAG_SOURCE));
        for code in ["Enter", "Space"] {
            assert!(ui.key(code, true, false, false));
            assert!(ui.key(code, false, false, false));
            assert!(ui.pulses.is_empty());
            let sample = ui.take_input(engine.world()).unwrap();
            assert!(sample.actions.is_empty());
            assert!(sample.messages.is_empty());
            assert!(!ui.pointer_captured());
        }
        assert_eq!(engine.checkpoint().unwrap(), before);
    }

    #[test]
    fn focus_cancel_delivers_once_while_load_discards_old_device_observations() {
        let mut engine = drag_engine();
        let mut ui = NativeUi::new();
        ui.render(engine.world(), 320, 180).unwrap();
        ui.pointer_move([20., 90.]);
        ui.pointer_button(true);
        ui.pointer_move([205., 90.]);
        let started = ui.take_input(engine.world()).unwrap();
        assert_eq!(drag_kinds(&started), ["start", "move"]);
        engine.step(started).unwrap();
        ui.cancel_input();
        let input = ui.take_input(engine.world()).unwrap();
        assert_eq!(drag_kinds(&input), ["cancel"]);
        assert!(!ui.pointer_button(false));
        assert!(ui.take_input(engine.world()).unwrap().messages.is_empty());
        ui.pointer_move([20., 90.]);
        ui.pointer_button(true);
        ui.pointer_move([205., 90.]);
        ui.clear_input();
        assert!(ui.take_input(engine.world()).unwrap().messages.is_empty());
        assert!(!ui.pointer_captured());
    }

    #[test]
    fn pointer_motion_coalesces_and_gesture_queue_stays_bounded() {
        let mut engine = drag_engine();
        let mut ui = NativeUi::new();
        ui.render(engine.world(), 320, 180).unwrap();
        for _ in 0..12 {
            ui.pointer_move([20., 90.]);
            ui.pointer_button(true);
            for x in 30..210 {
                ui.pointer_move([x as f32, 90.]);
            }
            ui.pointer_button(false);
        }
        let input = ui.take_input(engine.world()).unwrap();
        assert!(input.messages.len() <= 16);
        assert!(input.messages.len() >= 3);
        assert!(input.messages.chunks(3).all(|gesture| {
            gesture.len() == 3
                && gesture[0].payload["kind"] == "start"
                && gesture[1].payload["kind"] == "move"
                && gesture[2].payload["kind"] == "drop"
        }));
        engine.step(input).unwrap();
        ui.render(engine.world(), 320, 180).unwrap();
        ui.pointer_move([20., 90.]);
        ui.pointer_button(true);
        ui.pointer_move([205., 90.]);
        ui.pointer_button(false);
        let next = ui.take_input(engine.world()).unwrap();
        assert_eq!(drag_kinds(&next), ["start", "move", "drop"]);
        engine.step(next).unwrap();
        assert_eq!(
            engine
                .world()
                .resource::<engine_features::UiDragEvents>()
                .unwrap()
                .events
                .len(),
            3
        );
    }

    #[test]
    fn source_recreation_before_tick_releases_native_drag_capture() {
        let mut engine = drag_engine();
        let mut ui = NativeUi::new();
        ui.render(engine.world(), 320, 180).unwrap();
        ui.pointer_move([20., 90.]);
        ui.pointer_button(true);
        ui.pointer_move([205., 90.]);
        let started = ui.take_input(engine.world()).unwrap();
        engine.step(started).unwrap();
        let mut recreated = engine
            .edited_candidate(|world| {
                world.despawn(DRAG_SOURCE)?;
                world.spawn(
                    DRAG_SOURCE,
                    engine_model::EntityDef {
                        label: "Replacement source".into(),
                        parent: None,
                        components: [
                            (UI.into(), json!({"kind":"panel","rect":[8,75,80,40]})),
                            (
                                engine_features::UI_DRAG_SOURCE.into(),
                                json!({"payload":{"kind":"fixture","value":"card"},"threshold":8}),
                            ),
                        ]
                        .into(),
                    },
                )?;
                Ok(())
            })
            .unwrap();
        let input = ui.take_input(recreated.world()).unwrap();
        assert!(!ui.pointer_captured());
        assert!(!ui.pointer_button(false));
        recreated.step(input).unwrap();
        assert!(
            recreated
                .world()
                .resource::<engine_features::UiDragEvents>()
                .unwrap()
                .events
                .is_empty()
        );
    }
    #[test]
    fn nested_modal_focus_restores_and_blocks_background_capture() {
        const OUTER: &str = "d2000000-0000-4000-8000-000000000010";
        const INNER: &str = "d2000000-0000-4000-8000-000000000011";
        let engine = engine().edited_candidate(|world| {
            for (id, parent, x) in [(OUTER, None, 200), (INNER, Some(OUTER), 0)] {
                world.spawn(id, engine_model::EntityDef {
                    label: "Modal".into(), parent: None,
                    components: [
                        (UI.into(), json!({"kind":"button","text":"Modal","rect":[x,70,100,40],"action":"confirm"})),
                        (UI_LAYOUT.into(), json!({"parent":parent})),
                        (engine_features::UI_FOCUS_SCOPE.into(), json!({"active":false,"default_focus":id})),
                    ].into(),
                })?;
            }
            Ok(())
        }).unwrap();
        let mut ui = NativeUi::new();
        ui.render(engine.world(), 400, 240).unwrap();
        ui.key("Tab", true, false, false);
        assert_eq!(ui.focused(), Some(BUTTON));
        ui.pointer_move([30., 20.]);
        ui.pointer_button(true);
        ui.pointer_button(false);
        let outer = engine
            .edited_candidate(|world| {
                world
                    .get_mut::<engine_features::UiFocusScope>(OUTER)
                    .unwrap()
                    .active = true;
                Ok(())
            })
            .unwrap();
        assert!(ui.take_input(outer.world()).unwrap().actions.is_empty());
        assert_eq!(ui.focused(), Some(OUTER));
        ui.render(outer.world(), 400, 240).unwrap();
        assert!(ui.pointer_button(true));
        assert_eq!(ui.focused(), Some(OUTER));
        assert!(ui.key("Escape", true, false, false));
        assert_eq!(ui.focused(), Some(OUTER));
        let inner = outer
            .edited_candidate(|world| {
                world
                    .get_mut::<engine_features::UiFocusScope>(INNER)
                    .unwrap()
                    .active = true;
                Ok(())
            })
            .unwrap();
        ui.render(inner.world(), 400, 240).unwrap();
        assert_eq!(ui.focused(), Some(INNER));
        ui.render(outer.world(), 400, 240).unwrap();
        assert_eq!(ui.focused(), Some(OUTER));
        ui.render(engine.world(), 400, 240).unwrap();
        assert_eq!(ui.focused(), Some(BUTTON));
        ui.clear_input();
        ui.render(outer.world(), 400, 240).unwrap();
        ui.render(engine.world(), 400, 240).unwrap();
        assert_eq!(ui.focused(), None);
    }

    const BACK_MODAL: &str = "d2000000-0000-4000-8000-000000000030";

    fn back_modal(
        engine: &engine_core::Engine,
        scope: serde_json::Value,
        drag: bool,
    ) -> engine_core::Engine {
        engine
            .edited_candidate(|world| {
                world.spawn(
                    BACK_MODAL,
                    engine_model::EntityDef {
                        label: "Back modal".into(),
                        parent: None,
                        components: [
                            (UI.into(), if drag { json!({"kind":"panel","rect":[0,0,320,180]}) } else { json!({"kind":"button","text":"Modal","rect":[0,0,320,180],"action":"confirm"}) }),
                            (engine_features::UI_FOCUS_SCOPE.into(), scope),
                        ]
                        .into(),
                    },
                )?;
                if drag {
                    for (id, rect, declaration) in [
                        (DRAG_SOURCE, [8, 75, 80, 40], (engine_features::UI_DRAG_SOURCE, json!({"payload":{"kind":"fixture","value":"card"},"threshold":8}))),
                        (DROP_TARGET, [180, 75, 100, 40], (engine_features::UI_DROP_TARGET, json!({"accepts":["fixture"]}))),
                    ] {
                        world.spawn(
                            id,
                            engine_model::EntityDef {
                                label: "Drag surface".into(),
                                parent: None,
                                components: [
                                    (UI.into(), json!({"kind":"panel","rect":rect})),
                                    (UI_LAYOUT.into(), json!({"parent":BACK_MODAL})),
                                    (declaration.0.into(), declaration.1),
                                ]
                                .into(),
                            },
                        )?;
                    }
                }
                Ok(())
            })
            .unwrap()
    }

    fn esc(ui: &mut NativeUi) -> bool {
        let down = ui.key("Escape", true, false, false);
        ui.key("Escape", false, false, false) && down
    }

    #[test]
    fn modal_back_pulses_its_action_for_one_tick_and_clear_drops_it() {
        let modal = back_modal(&engine(), json!({"back_action":"back"}), false);
        let mut ui = NativeUi::new();
        ui.render(modal.world(), 400, 240).unwrap();
        assert!(esc(&mut ui));
        assert_eq!(ui.take_input(modal.world()).unwrap().actions["back"], 1.);
        assert!(
            !ui.take_input(modal.world())
                .unwrap()
                .actions
                .contains_key("back")
        );
        assert!(ui.key("Escape", true, true, false));
        assert!(ui.key("Escape", false, false, false));
        assert!(
            !ui.take_input(modal.world())
                .unwrap()
                .actions
                .contains_key("back")
        );
        assert!(ui.key("Escape", true, false, false));
        ui.clear_input();
        assert!(
            !ui.take_input(modal.world())
                .unwrap()
                .actions
                .contains_key("back")
        );
    }

    #[test]
    fn modal_back_with_focused_control_pulses_and_keeps_focus() {
        let modal = back_modal(
            &engine(),
            json!({"back_action":"back","default_focus":BACK_MODAL}),
            false,
        );
        let mut ui = NativeUi::new();
        ui.render(modal.world(), 400, 240).unwrap();
        assert_eq!(ui.focused(), Some(BACK_MODAL));
        assert!(esc(&mut ui));
        assert_eq!(ui.focused(), Some(BACK_MODAL));
        assert_eq!(ui.take_input(modal.world()).unwrap().actions["back"], 1.);
    }

    #[test]
    fn modal_back_never_pulses_for_a_captured_drag_or_a_modal_without_back_action() {
        let modal = back_modal(&engine(), json!({"back_action":"back"}), true);
        let mut ui = NativeUi::new();
        ui.render(modal.world(), 320, 180).unwrap();
        ui.pointer_move([20., 90.]);
        ui.pointer_button(true);
        ui.pointer_move([205., 90.]);
        let started = ui.take_input(modal.world()).unwrap();
        assert!(drag_kinds(&started).contains(&"start"));
        assert!(ui.drag.captured());
        assert!(esc(&mut ui));
        let input = ui.take_input(modal.world()).unwrap();
        assert!(drag_kinds(&input).contains(&"cancel"));
        assert!(!input.actions.contains_key("back"));
        let plain = back_modal(&engine(), json!({}), false);
        ui.render(plain.world(), 400, 240).unwrap();
        assert!(esc(&mut ui));
        assert!(ui.take_input(plain.world()).unwrap().actions.is_empty());
    }

    #[test]
    fn modal_back_is_dropped_when_the_modal_changes_and_works_before_a_repaint() {
        let base = engine();
        let modal = back_modal(&base, json!({"back_action":"back"}), false);
        let mut ui = NativeUi::new();
        ui.render(modal.world(), 400, 240).unwrap();
        assert!(esc(&mut ui));
        let closed = modal
            .edited_candidate(|world| {
                world
                    .get_mut::<engine_features::UiFocusScope>(BACK_MODAL)
                    .unwrap()
                    .active = false;
                Ok(())
            })
            .unwrap();
        assert!(
            !ui.take_input(closed.world())
                .unwrap()
                .actions
                .contains_key("back")
        );
        assert!(!ui.modal_active());
        ui.render(modal.world(), 400, 240).unwrap();
        assert!(esc(&mut ui));
        let replaced = modal
            .edited_candidate(|world| {
                world.despawn(BACK_MODAL)?;
                world.spawn(
                    BACK_MODAL,
                    engine_model::EntityDef {
                        label: "Back modal".into(),
                        parent: None,
                        components: [
                            (UI.into(), json!({"kind":"button","text":"Modal","rect":[0,0,320,180],"action":"confirm"})),
                            (engine_features::UI_FOCUS_SCOPE.into(), json!({"back_action":"back"})),
                        ]
                        .into(),
                    },
                )?;
                Ok(())
            })
            .unwrap();
        assert!(
            !ui.take_input(replaced.world())
                .unwrap()
                .actions
                .contains_key("back")
        );
        // The modal became active in a take_input with no paint after it.
        let mut ui = NativeUi::new();
        ui.render(base.world(), 400, 240).unwrap();
        ui.take_input(modal.world()).unwrap();
        assert!(esc(&mut ui));
        assert_eq!(ui.take_input(modal.world()).unwrap().actions["back"], 1.);
    }

    #[cfg(feature = "native")]
    #[test]
    fn controller_confirm_and_cancel_keep_ui_ownership_until_release() {
        let engine = engine();
        let mut ui = NativeUi::new();
        ui.render(engine.world(), 320, 180).unwrap();
        let mut navigation = crate::native_gamepad::ControllerUi::default();
        let mut input = crate::native_input::NativeInput::default();
        let pad = |button: Option<usize>| {
            let mut buttons = vec![0.; 17];
            if let Some(button) = button {
                buttons[button] = 1.;
            }
            vec![engine_features::GamepadSample {
                buttons,
                axes: vec![0.; 4],
            }]
        };
        navigation.update(&pad(Some(9)), &mut ui);
        assert!(ui.focused().is_some());
        input.set_keyboard_captured(true);
        navigation.update(&pad(None), &mut ui);
        navigation.update(&pad(Some(0)), &mut ui);
        assert_eq!(
            ui.take_input(engine.world()).unwrap().actions["confirm"],
            1.
        );
        navigation.update(&pad(None), &mut ui);
        navigation.update(&pad(Some(1)), &mut ui);
        assert!(ui.focused().is_none());
        input.set_keyboard_captured(false);
        input.gamepads(pad(Some(1))).unwrap();
        // The cancel press cannot become gameplay input on focus exit.
        assert!(
            input
                .sample(engine.world(), Default::default(), false)
                .unwrap()
                .actions
                .is_empty()
        );
        assert!(ui.take_input(engine.world()).unwrap().actions.is_empty());
        input.gamepads(pad(None)).unwrap();
        navigation.update(&pad(None), &mut ui);
    }

    #[test]
    fn touch_cancel_reset_and_release_do_not_retarget_or_replay_clicks() {
        let engine = engine();
        let mut ui = NativeUi::new();
        ui.render(engine.world(), 320, 180).unwrap();
        assert!(ui.touch(1, TouchPhase::Started, [20., 20.]));
        assert!(!ui.touch(2, TouchPhase::Started, [20., 20.]));
        assert!(ui.touch(1, TouchPhase::Cancelled, [20., 20.]));
        assert!(ui.take_input(engine.world()).unwrap().actions.is_empty());
        assert!(!ui.touch(1, TouchPhase::Ended, [20., 20.]));
        ui.touch(3, TouchPhase::Started, [20., 20.]);
        ui.clear_input();
        assert!(!ui.touch(3, TouchPhase::Moved, [30., 20.]));
        assert!(!ui.touch(3, TouchPhase::Ended, [30., 20.]));
        assert!(ui.take_input(engine.world()).unwrap().actions.is_empty());
        ui.touch(4, TouchPhase::Started, [20., 20.]);
        ui.touch(4, TouchPhase::Ended, [20., 20.]);
        assert_eq!(
            ui.take_input(engine.world()).unwrap().actions["confirm"],
            1.
        );
        assert!(ui.take_input(engine.world()).unwrap().actions.is_empty());
    }

    #[test]
    fn simultaneous_touch_controls_keep_independent_ownership() {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder.register_action("left", "Left", 0., 1.).unwrap();
        builder.register_action("right", "Right", 0., 1.).unwrap();
        let second = "d2000000-0000-4000-8000-000000000002";
        let scene = serde_json::from_value(json!({"schema_version":1,
            "id":"d2000000-0000-4000-8000-000000000099","label":"Touch fixture","entities":{
            BUTTON:{"label":"Left","parent":null,"components":{
                UI:{"kind":"button","rect":[0,0,100,100]},
                engine_features::UI_CONTROL:{"kind":"hold","action":"left"}}},
            second:{"label":"Right","parent":null,"components":{
                UI:{"kind":"button","rect":[120,0,100,100]},
                engine_features::UI_CONTROL:{"kind":"hold","action":"right"}}}
        }}))
        .unwrap();
        let engine = builder.build(scene, 1).unwrap();
        let mut ui = NativeUi::new();
        ui.render(engine.world(), 320, 180).unwrap();
        assert!(ui.touch(1, TouchPhase::Started, [20., 20.]));
        assert!(ui.touch(2, TouchPhase::Started, [140., 20.]));
        let sample = ui.take_input(engine.world()).unwrap();
        assert_eq!(sample.actions["left"], 1.);
        assert_eq!(sample.actions["right"], 1.);
        ui.touch(1, TouchPhase::Cancelled, [20., 20.]);
        let sample = ui.take_input(engine.world()).unwrap();
        assert_eq!(sample.actions.get("left").copied().unwrap_or(0.), 0.);
        assert_eq!(sample.actions["right"], 1.);
        ui.touch(2, TouchPhase::Ended, [20., 20.]);
        assert!(
            ui.take_input(engine.world())
                .unwrap()
                .actions
                .values()
                .all(|v| *v == 0.)
        );
    }

    #[test]
    fn shared_report_pixels_focus_and_one_sample_click_are_read_only() {
        let engine = engine();
        let checkpoint = engine.checkpoint().unwrap();
        let mut ui = NativeUi::new();
        let frame = ui.render(engine.world(), 320, 180).unwrap();
        assert_eq!(
            frame.layout,
            resolve_world_ui_layout(
                engine.world(),
                &UiLayoutRequest {
                    device: None,
                    viewport: [320., 180.],
                    scroll: BTreeMap::new()
                }
            )
            .unwrap()
        );
        assert!(
            frame
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[0] > 200 && pixel[3] > 200)
        );
        assert!(ui.key("Tab", true, false, false));
        assert_eq!(ui.focused(), Some(BUTTON));
        ui.key("Enter", true, false, false);
        ui.key("Enter", true, true, false);
        assert_eq!(
            ui.take_input(engine.world()).unwrap().actions["confirm"],
            1.
        );
        assert!(ui.take_input(engine.world()).unwrap().actions.is_empty());
        ui.pointer_move([30., 20.]);
        assert!(ui.pointer_button(true));
        assert!(ui.pointer_button(false));
        assert_eq!(
            ui.take_input(engine.world()).unwrap().actions["confirm"],
            1.
        );
        ui.clear_input();
        assert!(ui.take_input(engine.world()).unwrap().actions.is_empty());
        assert_eq!(engine.checkpoint().unwrap(), checkpoint);
    }
    #[test]
    fn progress_fill_paints_shared_rectangle_without_changing_checkpoint() {
        let engine = engine()
            .edited_candidate(|world| {
                let ui = world.get_mut::<UiElement>(BUTTON).unwrap();
                ui.text.clear();
                ui.background = [0., 0., 1., 1.];
                world.insert(
                    BUTTON,
                    UiState {
                        text: String::new(),
                        visible: true,
                    },
                )?;
                world.insert(
                    BUTTON,
                    engine_features::UiProgress {
                        value: 0.5,
                        color: [1., 0., 0., 1.],
                        ..Default::default()
                    },
                )?;
                Ok(())
            })
            .unwrap();
        let before = engine.checkpoint().unwrap();
        let mut ui = NativeUi::new();
        let frame = ui.render(engine.world(), 320, 180).unwrap();
        let pixel = |x: usize, y: usize| &frame.rgba[(y * 320 + x) * 4..(y * 320 + x) * 4 + 4];
        assert_eq!(pixel(20, 20), [255, 0, 0, 255]);
        assert_eq!(pixel(120, 20), [0, 0, 255, 255]);
        assert_eq!(engine.checkpoint().unwrap(), before);
    }

    #[test]
    fn pixels_and_hits_share_clipping_and_overlay_has_hard_bounds() {
        let engine = engine();
        let mut ui = NativeUi::new();
        let frame = ui.render(engine.world(), 80, 40).unwrap();
        assert_eq!(frame.layout.elements[BUTTON].clip, [8., 8., 72., 32.]);
        assert_eq!(&frame.rgba[..4], &[0, 0, 0, 0]);
        ui.pointer_move([100., 20.]);
        assert!(!ui.pointer_button(true));
        assert!(ui.render(engine.world(), 4097, 10).is_err());
        assert!(ui.render(engine.world(), 4096, 4096).is_err());
    }

    #[test]
    fn wheel_and_page_events_accumulate_before_repainting() {
        let engine = engine()
            .edited_candidate(|world| {
                *world.get_mut::<UiLayout>(BUTTON).unwrap() = serde_json::from_value(json!({
                    "direction":"column","overflow":"scroll"
                }))
                .unwrap();
                world.spawn(
                    "d2000000-0000-4000-8000-000000000002",
                    engine_model::EntityDef {
                        label: "Tall scroll content".into(),
                        parent: None,
                        components: [
                            (UI.into(), json!({"kind":"panel","rect":[0,0,160,400]})),
                            (UI_LAYOUT.into(), json!({"parent":BUTTON})),
                        ]
                        .into(),
                    },
                )?;
                Ok(())
            })
            .unwrap();
        let mut ui = NativeUi::new();
        ui.render(engine.world(), 320, 180).unwrap();
        ui.pointer_move([30., 20.]);
        assert!(ui.scroll([0., 10.]));
        assert!(ui.scroll([0., 15.]));
        assert_eq!(ui.scroll[BUTTON], [0., 25.]);
        assert_eq!(
            ui.render(engine.world(), 320, 180).unwrap().layout.elements[BUTTON].scroll,
            [0., 25.]
        );
        assert!(ui.key("Tab", true, false, false));
        assert!(ui.key("PageDown", true, false, false));
        assert!(ui.key("PageDown", true, true, false));
        let expected = 25. + ui.nodes[BUTTON].resolved.rect[3] * 1.6;
        assert!((ui.scroll[BUTTON][1] - expected).abs() < 0.001);
        ui.render(engine.world(), 320, 180).unwrap();
        assert!((ui.frame.layout.elements[BUTTON].scroll[1] - expected).abs() < 0.001);
        assert!(ui.key("Home", true, false, false));
        assert_eq!(ui.scroll[BUTTON], [0., 0.]);
    }

    #[test]
    fn removed_scroll_container_discards_stale_offsets_and_capture_before_paint() {
        const CONTENT: &str = "d2000000-0000-4000-8000-000000000002";
        let engine = engine()
            .edited_candidate(|world| {
                *world.get_mut::<UiLayout>(BUTTON).unwrap() = serde_json::from_value(json!({
                    "direction":"column","overflow":"scroll"
                }))
                .unwrap();
                world.spawn(
                    CONTENT,
                    engine_model::EntityDef {
                        label: "Tall scroll content".into(),
                        parent: None,
                        components: [
                            (UI.into(), json!({"kind":"panel","rect":[0,0,160,400]})),
                            (UI_LAYOUT.into(), json!({"parent":BUTTON})),
                        ]
                        .into(),
                    },
                )?;
                Ok(())
            })
            .unwrap();
        let mut ui = NativeUi::new();
        ui.render(engine.world(), 320, 180).unwrap();
        ui.pointer_move([30., 20.]);
        assert!(ui.scroll([0., 25.]));
        assert_eq!(ui.scroll[BUTTON], [0., 25.]);
        assert!(ui.pointer_button(true));
        assert!(ui.pointer_button(false));
        assert!(ui.pointer_button(true));
        assert!(ui.pointer_captured());
        assert!(ui.pulses.contains(BUTTON));
        let removed = engine
            .edited_candidate(|world| {
                world.despawn(CONTENT)?;
                world.despawn(BUTTON)?;
                Ok(())
            })
            .unwrap();
        // No intervening render: stale device scroll must not enter the fresh
        // layout request, and the deleted button cannot retain its queued click.
        let input = ui.take_input(removed.world()).unwrap();
        assert!(input.actions.is_empty());
        assert!(!ui.pointer_captured());
        assert!(ui.pulses.is_empty());
        assert!(ui.pending_controls.is_empty());
        assert_eq!(ui.focused(), None);
    }

    #[test]
    fn stale_click_does_not_reach_recreated_entity_before_next_paint() {
        let engine = engine();
        let mut ui = NativeUi::new();
        ui.render(engine.world(), 320, 180).unwrap();
        ui.pointer_move([30., 20.]);
        ui.pointer_button(true);
        ui.pointer_button(false);
        let replacement = engine_model::EntityDef {
            label:"Replacement button".into(), parent:None,
            components:[(UI.into(),json!({"kind":"button","text":"Replacement","rect":[8,8,180,48],"action":"confirm"}))].into(),
        };
        let changed = engine
            .edited_candidate(|world| {
                world.despawn(BUTTON)?;
                world.spawn(BUTTON, replacement)?;
                Ok(())
            })
            .unwrap();
        assert!(ui.take_input(changed.world()).unwrap().actions.is_empty());
        assert!(!ui.pointer_captured());
    }

    #[test]
    fn hidden_control_cancels_a_queued_click_without_redraw() {
        let engine = engine();
        let mut ui = NativeUi::new();
        ui.render(engine.world(), 320, 180).unwrap();
        ui.pointer_move([30., 20.]);
        ui.pointer_button(true);
        ui.pointer_button(false);
        let changed = engine
            .edited_candidate(|world| {
                world.get_mut::<UiState>(BUTTON).unwrap().visible = false;
                Ok(())
            })
            .unwrap();
        assert!(ui.take_input(changed.world()).unwrap().actions.is_empty());
    }

    #[test]
    fn steady_state_cache_and_in_place_rgba_reuse_avoid_reallocs() {
        let mut ui = NativeUi::new();
        let images = NativeUiImages::default();
        let projections = engine_features::UiWorldProjections::default();

        // 1) Zero-UI scene hits the O(1) blank-frame fast path with stable RGBA backing pointer.
        let empty_scene = engine_model::Scene {
            schema_version: 1,
            id: "55000000-0000-4000-8000-000000000001".into(),
            label: "Empty UI".into(),
            entities: BTreeMap::new(),
        };
        let empty_engine = engine_core::EngineBuilder::new()
            .build(empty_scene, 1)
            .unwrap();
        let f0 = ui
            .render_with_projected_images(empty_engine.world(), 120, 80, &images, &projections)
            .unwrap();
        let empty_ptr = f0.rgba.as_ptr();
        let empty_key = f0.paint_key;
        let f1 = ui
            .render_with_projected_images(empty_engine.world(), 120, 80, &images, &projections)
            .unwrap();
        assert_eq!(f1.rgba.as_ptr(), empty_ptr);
        assert_eq!(f1.paint_key, empty_key);
        assert!(
            ui.take_input(empty_engine.world())
                .unwrap()
                .actions
                .is_empty()
        );

        // 2) UI scene with cached world key reuses layout/frame on identical key, invalidates on
        // key bump, and reuses the same RGBA Vec allocation in-place when text repaints.
        let base = engine();
        let f2 = ui
            .render_with_projected_images_cached(base.world(), 320, 200, &images, &projections, 1)
            .unwrap();
        let ptr_before = f2.rgba.as_ptr();
        let key_before = f2.paint_key;
        let f3 = ui
            .render_with_projected_images_cached(base.world(), 320, 200, &images, &projections, 1)
            .unwrap();
        assert_eq!(f3.paint_key, key_before);
        assert_eq!(f3.rgba.as_ptr(), ptr_before);

        // Mutate text + bump world_cache_key: repaints into the exact same RGBA Vec allocation!
        let updated = base
            .edited_candidate(|world| {
                world.get_mut::<UiElement>(BUTTON).unwrap().text = "Changed Score 999".into();
                Ok(())
            })
            .unwrap();
        let f4 = ui
            .render_with_projected_images_cached(
                updated.world(),
                320,
                200,
                &images,
                &projections,
                2,
            )
            .unwrap();
        assert_ne!(f4.paint_key, key_before);
        assert_eq!(f4.rgba.as_ptr(), ptr_before);
    }

    #[test]
    fn parallel_canvas_rasterization_matches_sequential_bit_exact() {
        const W: u32 = 512;
        const H: u32 = 256;
        let row_stride = W as usize * 4;
        let pixel_bytes = W as usize * H as usize * 4;

        // 1) Parallel full-buffer clear.
        let mut cleared = vec![0xA5_u8; pixel_bytes];
        clear_rgba_buffer(&mut cleared);
        assert!(cleared.iter().all(|&b| b == 0));

        // Seed deterministic non-uniform background to verify alpha blending parity.
        let mut seed_buf = vec![0_u8; pixel_bytes];
        for (idx, px) in seed_buf.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px[0] = ((idx * 37) % 256) as u8;
            px[1] = ((idx * 73 + 11) % 256) as u8;
            px[2] = ((idx * 19 + 41) % 256) as u8;
            px[3] = ((idx * 53 + 97) % 256) as u8;
        }

        let options = RasterOptions::default();
        let rect = [10.25_f32, 8.5, 480.5, 232.25];
        let clip = [0.0_f32, 0.0, W as f32, H as f32];
        let mask = engine_features::UiResolvedMask {
            rect: [24.0, 16.0, 448.0, 216.0],
            shape: engine_features::UiMask::RoundedRect { radius: 18.0 },
        };
        let masks = [mask];

        // 2) Rect fills: opaque, alpha-blended, and masked.
        for &(color, use_mask) in &[
            ([0.85_f32, 0.35, 0.2, 1.0], false),
            ([0.2, 0.65, 0.9, 0.55], false),
            ([0.95, 0.85, 0.15, 0.7], true),
        ] {
            let mut par_buf = seed_buf.clone();
            let mut seq_buf = seed_buf.clone();
            let active_masks: &[engine_features::UiResolvedMask] =
                if use_mask { &masks } else { &[] };
            let mut canvas = Canvas {
                width: W,
                height: H,
                pixels: &mut par_buf,
                masks: active_masks,
                raster: Raster {
                    scale: 1.0,
                    options: &options,
                },
            };
            canvas.rect(rect, clip, color);

            let [x, y, end_x, end_y] = canvas.bounds(rect, clip);
            let x0 = rect[0].max(clip[0]);
            let x1 = (rect[0] + rect[2]).min(clip[0] + clip[2]);
            let y0 = rect[1].max(clip[1]);
            let y1 = (rect[1] + rect[3]).min(clip[1] + clip[3]);
            fill_rect_band(
                &mut seq_buf[(y as usize * row_stride)..(end_y as usize * row_stride)],
                row_stride,
                y,
                x,
                end_x,
                x0,
                x1,
                y0,
                y1,
                color,
                active_masks,
                1.0,
            );
            assert_eq!(
                par_buf, seq_buf,
                "parallel rect mismatch (alpha={}, masked={use_mask})",
                color[3]
            );
        }

        // 3) Clear region (masked).
        {
            let mut par_buf = seed_buf.clone();
            let mut seq_buf = seed_buf.clone();
            let mut canvas = Canvas {
                width: W,
                height: H,
                pixels: &mut par_buf,
                masks: &masks,
                raster: Raster {
                    scale: 1.0,
                    options: &options,
                },
            };
            canvas.clear_region(rect, clip);

            let left = rect[0].max(clip[0]).max(0.).floor() as u32;
            let top = rect[1].max(clip[1]).max(0.).floor() as u32;
            let right = (rect[0] + rect[2])
                .min(clip[0] + clip[2])
                .min(W as f32)
                .max(0.)
                .ceil() as u32;
            let bottom = (rect[1] + rect[3])
                .min(clip[1] + clip[3])
                .min(H as f32)
                .max(0.)
                .ceil() as u32;
            clear_region_band(
                &mut seq_buf[(top as usize * row_stride)..(bottom as usize * row_stride)],
                row_stride,
                top,
                left,
                right,
                rect,
                clip,
                &masks,
                1.0,
            );
            assert_eq!(par_buf, seq_buf, "parallel clear_region mismatch");
        }

        // 4) Blit quad: nearest & bilinear, textured & solid, masked & unmasked.
        let mut tex_rgba = vec![0_u8; 64 * 64 * 4];
        for (i, px) in tex_rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px[0] = ((i * 13) % 256) as u8;
            px[1] = ((i * 29 + 5) % 256) as u8;
            px[2] = ((i * 47 + 17) % 256) as u8;
            px[3] = if i % 11 == 0 {
                0
            } else {
                ((i * 31 + 128) % 256) as u8
            };
        }
        let image = NativeUiImage {
            width: 64,
            height: 64,
            rgba: tex_rgba,
        };
        let source = [0.0_f32, 0.0, 64.0, 64.0];
        let tint = [0.9_f32, 0.75, 0.6, 0.85];
        for &(linear, solid, use_mask) in &[
            (false, false, false),
            (true, false, false),
            (false, true, false),
            (true, true, true),
        ] {
            let mut par_buf = seed_buf.clone();
            let mut seq_buf = seed_buf.clone();
            let active_masks: &[engine_features::UiResolvedMask] =
                if use_mask { &masks } else { &[] };
            let mut canvas = Canvas {
                width: W,
                height: H,
                pixels: &mut par_buf,
                masks: active_masks,
                raster: Raster {
                    scale: 1.0,
                    options: &options,
                },
            };
            canvas.blit_quad(&image, source, rect, tint, clip, linear, solid);

            let [x, y, ex, ey] = canvas.bounds(rect, clip);
            let x0 = rect[0].max(clip[0]);
            let x1 = (rect[0] + rect[2]).min(clip[0] + clip[2]);
            let y0 = rect[1].max(clip[1]);
            let y1 = (rect[1] + rect[3]).min(clip[1] + clip[3]);
            blit_quad_band(
                &mut seq_buf[(y as usize * row_stride)..(ey as usize * row_stride)],
                row_stride,
                y,
                x,
                ex,
                x0,
                x1,
                y0,
                y1,
                rect,
                &image,
                source,
                tint,
                linear,
                solid,
                active_masks,
                1.0,
            );
            assert_eq!(
                par_buf, seq_buf,
                "parallel blit_quad mismatch (linear={linear}, solid={solid}, masked={use_mask})"
            );
        }
    }
}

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
