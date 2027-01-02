//! A bounded native device/painter adapter for the shared Rust UI report.
//! Layout, visibility, text measurement and virtual-control mapping are owned by
//! engine_features. This module only observes them and paints RGBA pixels.
#![forbid(unsafe_code)]

use engine_core::{EngineWorld, InputState};
mod canvas;
mod collection_touch;
mod drag;
mod gpu_ui;
mod input;
mod inspection;
pub use inspection::UiInspection;
mod nodes;
mod paint;
mod raster;
mod stylized;
mod widgets;
use canvas::{Canvas, blend_pixel_unchecked, clear_rgba_buffer, clear_rgba_rect};
use engine_features::{
    UiControl, UiControlSample, UiElement, UiInputSample, UiLayout, UiLayoutReport,
    UiLayoutRequest, UiResolvedElement, UiState, UiText, UiTextReport, UiWidget,
    map_world_ui_input, measure_ui_text, ui_font_bytes,
};
pub use gpu_ui::{
    GPU_UI_ATLAS_DEFAULT_SIZE, GPU_UI_ATLAS_MAX_SIZE, GPU_UI_FLAG_ALIASED, GPU_UI_FLAG_BORDER,
    GPU_UI_FLAG_GLYPH_MASK, GPU_UI_FLAG_LINEAR_FILTER, GPU_UI_FLAG_MASKED, GPU_UI_FLAG_ROUNDED,
    GPU_UI_FLAG_SOLID, GPU_UI_FLAG_TEXTURE_ALPHA_SOLID, GPU_UI_FLAG_TEXTURED, GPU_UI_MAX_QUADS,
    GPU_UI_QUAD_BYTES, GpuAtlasEntry, GpuAtlasUpload, GpuGlyphAtlas, GpuGlyphAtlasStats,
    GpuUiDrawListView, GpuUiFallbackReason, GpuUiQuad, GpuUiTextureEntry, pack_gpu_ui_quads_le,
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
pub type DirtyUiFrame<'a> = (&'a NativeUiFrame, Option<&'a [[u32; 4]]>);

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
    /// What full-viewport backdrops look like with nothing else drawn: straight-alpha sRGB,
    /// `None` without one or without `RasterOptions.bleed`.
    pub bleed: Option<[u8; 4]>,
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
    /// A solid backdrop over the whole viewport fills the raster to its last pixel, and
    /// `NativeUiFrame.bleed` reports its colour. For hosts whose surface is larger than the UI.
    pub bleed: bool,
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
    non_scroll_interaction_epoch: u64,
    size: [u32; 2],
    raster: (u32, RasterOptions, u64),
    projections: engine_features::UiWorldProjections,
}

pub struct NativeUi {
    paint_epoch: u64,
    interaction_epoch: u64,
    non_scroll_interaction_epoch: u64,
    validated_world_key: Option<u64>,
    steady_cache: Option<SteadyRenderKey>,
    painted_raster: Option<(u32, RasterOptions, u64)>,
    /// Exact raster-pixel dirty rectangles produced by the most recent `render_*` call:
    /// - `None`: full surface was painted (initial frame, resize, raster option change, or >=50% dirty)
    /// - `Some(&[])`: frame was unchanged (zero pixels modified)
    /// - `Some(rects)`: only these disjoint raster-pixel rectangles were cleared and repainted.
    last_dirty_rects: Option<Vec<[u32; 4]>>,
    /// The `paint_key` that `last_dirty_rects` transitioned from, allowing upload caches to
    /// verify that no intermediate paint was missed before trusting incremental dirty hints.
    last_dirty_from_key: Option<[u8; 32]>,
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
    /// Transient device observation: the last focus-moving input was a key or controller
    /// rather than a press. It decides only whether focus is painted.
    focus_visible: bool,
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
    layout_cache: engine_features::UiLayoutCache,
    gpu_atlas: GpuGlyphAtlas,
    gpu_quads: Vec<GpuUiQuad>,
    gpu_textures: Vec<GpuUiTextureEntry>,
    gpu_texture_pages: BTreeMap<String, u32>,
    gpu_bitmap_text: bool,
    gpu_frame_uploads: Vec<GpuAtlasUpload>,
    gpu_last_paint_key: Option<[u8; 32]>,
    gpu_last_fallback: Option<GpuUiFallbackReason>,
    gpu_scroll_only_eligible: bool,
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
            self.bump_non_scroll_interaction();
        }
    }
    #[inline]
    fn bump_non_scroll_interaction(&mut self) {
        self.interaction_epoch = self.interaction_epoch.wrapping_add(1);
        self.non_scroll_interaction_epoch = self.non_scroll_interaction_epoch.wrapping_add(1);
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
            non_scroll_interaction_epoch: 0,
            validated_world_key: None,
            steady_cache: None,
            painted_raster: None,
            last_dirty_rects: None,
            last_dirty_from_key: None,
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
                bleed: None,
            },
            world_projections: BTreeMap::new(),
            scroll: BTreeMap::new(),
            focused: None,
            focus_visible: false,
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
            layout_cache: engine_features::UiLayoutCache::new(),
            gpu_atlas: GpuGlyphAtlas::default(),
            gpu_quads: Vec::new(),
            gpu_textures: Vec::new(),
            gpu_texture_pages: BTreeMap::new(),
            gpu_bitmap_text: false,
            gpu_frame_uploads: Vec::new(),
            gpu_last_paint_key: None,
            gpu_last_fallback: None,
            gpu_scroll_only_eligible: false,
        }
    }

    /// The cache behind painting and input. Typed extractors registered here
    /// also feed `take_input`, so they must return the same scalar as the
    /// resource's JSON.
    pub fn layout_cache_mut(&mut self) -> &mut engine_features::UiLayoutCache {
        &mut self.layout_cache
    }

    pub fn layout_cache_stats(&self) -> engine_features::UiLayoutCacheStats {
        self.layout_cache.stats()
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
            engine_features::validate_ui_text(text).map_err(|error| format!("{error} ({id})"))?;
        }
        static EMBEDDED_FONTS_OK: std::sync::OnceLock<Result<(), String>> =
            std::sync::OnceLock::new();
        EMBEDDED_FONTS_OK
            .get_or_init(|| {
                for italic in [false, true] {
                    ttf_parser::Face::parse(engine_features::ui_font_bytes(italic), 0)
                        .map_err(|error| error.to_string())?;
                }
                Ok(())
            })
            .clone()
    }

    pub fn focused(&self) -> Option<&str> {
        self.focused.as_deref()
    }

    /// The control whose focus is painted: the focused one while focus is visible, and
    /// a focused text input always. Routing and input ownership use `focused`.
    fn painted_focus_id(&self) -> Option<&str> {
        self.focused
            .as_deref()
            .filter(|id| self.focus_visible || self.widgets.is_text(id))
    }

    /// Dirty raster-pixel rectangles produced by the most recent `render_*` call.
    /// Returns `None` when the entire surface was redrawn, `Some(&[])` when unchanged,
    /// or `Some(rects)` when only those sub-rectangles were re-rasterized.
    pub fn last_dirty_rects(&self) -> Option<&[[u32; 4]]> {
        self.last_dirty_rects.as_deref()
    }

    /// Return incremental dirty rects only when they are guaranteed to be the exact delta
    /// from `previous_paint_key` to the current frame's `paint_key`.
    pub fn last_dirty_rects_from(
        &self,
        previous_paint_key: Option<[u8; 32]>,
    ) -> Option<&[[u32; 4]]> {
        let from = previous_paint_key?;
        if from == self.frame.paint_key {
            return Some(&[]);
        }
        (self.last_dirty_from_key == Some(from)).then_some(self.last_dirty_rects.as_deref()?)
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
        self.bump_non_scroll_interaction();
        self.steady_cache = None;
        self.gpu_scroll_only_eligible = false;
        self.drag = drag::Drag::default();
        self.clear_controls();
    }

    /// Release devices in the same runtime. Unlike replacement/load, this keeps
    /// the ordered cancellation for the next fixed input boundary.
    pub fn cancel_input(&mut self) {
        self.bump_non_scroll_interaction();
        self.steady_cache = None;
        self.gpu_scroll_only_eligible = false;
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
        self.focus_visible = false;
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
        let default_options = RasterOptions::default();
        self.render_raster(
            world,
            RasterTarget {
                size_pt: [width, height],
                scale: 1.,
                options: &default_options,
            },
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
    pub fn render_with_projected_images_cached(
        &mut self,
        world: &EngineWorld,
        width: u32,
        height: u32,
        images: &NativeUiImages,
        projections: &engine_features::UiWorldProjections,
        world_cache_key: u64,
    ) -> Result<&NativeUiFrame, String> {
        let default_options = RasterOptions::default();
        self.render_raster(
            world,
            RasterTarget {
                size_pt: [width, height],
                scale: 1.,
                options: &default_options,
            },
            images,
            projections,
            self.presentation_started
                .elapsed()
                .as_millis()
                .min(9_007_199_254_740_991) as u64,
            Some(world_cache_key),
        )
    }

    /// Host steady-state entry point returning both the painted frame and any verified
    /// incremental dirty rectangles relative to `previous_paint_key`.
    pub fn render_with_projected_images_cached_dirty(
        &mut self,
        world: &EngineWorld,
        size: [u32; 2],
        images: &NativeUiImages,
        projections: &engine_features::UiWorldProjections,
        world_cache_key: u64,
        previous_paint_key: Option<[u8; 32]>,
    ) -> Result<DirtyUiFrame<'_>, String> {
        let default_options = RasterOptions::default();
        self.render_raster(
            world,
            RasterTarget {
                size_pt: size,
                scale: 1.,
                options: &default_options,
            },
            images,
            projections,
            self.presentation_started
                .elapsed()
                .as_millis()
                .min(9_007_199_254_740_991) as u64,
            Some(world_cache_key),
        )?;
        let dirty = self.last_dirty_rects_from(previous_paint_key);
        Ok((&self.frame, dirty))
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
            RasterTarget {
                size_pt,
                scale: raster_scale,
                options,
            },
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
    /// Explicit elapsed time for repeatable offscreen probes and tests.
    pub fn render_frame(
        &mut self,
        world: &EngineWorld,
        width: u32,
        height: u32,
        images: &NativeUiImages,
        projections: &engine_features::UiWorldProjections,
        elapsed_ms: u64,
    ) -> Result<&NativeUiFrame, String> {
        let default_options = RasterOptions::default();
        self.render_raster(
            world,
            RasterTarget {
                size_pt: [width, height],
                scale: 1.,
                options: &default_options,
            },
            images,
            projections,
            elapsed_ms,
            None,
        )
    }
}

/// Target viewport point dimensions, raster scale, and rasterization options.
#[derive(Clone, Copy, Debug)]
pub struct RasterTarget<'a> {
    pub size_pt: [u32; 2],
    pub scale: f32,
    pub options: &'a RasterOptions,
}

fn caret_position(report: &UiTextReport, cursor: usize) -> Result<[f32; 3], String> {
    canvas::with_text_scratch(|faces, _| caret_position_with_faces(report, cursor, faces))
}

fn caret_position_with_faces(
    report: &UiTextReport,
    cursor: usize,
    faces: &mut canvas::EmbeddedFaces,
) -> Result<[f32; 3], String> {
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
    bleed: false,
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
mod tests;

#[cfg(test)]
mod visual_tests;

#[cfg(test)]
mod popup_tests;

#[cfg(test)]
mod collection_tests;

#[cfg(test)]
mod grid_tests;

#[cfg(test)]
mod raster_tests;
