//! Shared CSS-pixel layout. This is a presentation query over immutable UI data:
//! no simulation step, resource write, or browser dependency.
use crate::ui_bitmap_font::PreparedBitmapFont;
use crate::ui_source::{UiReadSource, UiSource};
use crate::{
    UI, UI_CONTROL, UI_STATE, UI_TEXT, UiControl, UiElement, UiKind, UiState, UiText, UiTextReport,
    layout_ui, measure_ui_text,
};
use crate::{UI_WIDGET, UI_WIDGET_STATE, UiLocalizationReport, UiWidget, UiWidgetState};
use engine_core::{Component, EngineBuilder, EngineWorld};
use engine_model::{Diagnostic, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    borrow::Cow,
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    rc::Rc,
};

pub const UI_LAYOUT: &str = "engine.ui_layout@1";
pub const MAX_UI_ELEMENTS: usize = 1024;
pub const MAX_UI_DEPTH: usize = 32;
pub const MAX_UI_DIAGNOSTICS: usize = 256;
const MAX_SIZE: f32 = 32768.;
const MAX_SCRATCH_CAP: usize = MAX_UI_ELEMENTS * 4;

/// Reusable scratch storage for UI layout resolution (`resolve_ui_layout_with_scratch`
/// and `resolve_world_ui_layout_with_scratch`).
///
/// Pools height memoization, child ordering, line wrapping, flow/grid sizing, and
/// recursive child-rectangle stacks across frames with bounded capacity caps so
/// steady-state UI passes avoid intermediate `Vec` and `HashMap` allocations.
#[derive(Debug, Default)]
pub struct UiLayoutScratch {
    pub(super) heights: HashMap<(usize, u32), f32>,
    pub(super) floats: Vec<f32>,
    pub(super) fill_free: Vec<(usize, f32)>,
    pub(super) fill_allocs: Vec<(usize, f32, f32)>,
    pub(super) line_ranges: Vec<(usize, usize)>,
    pub(super) child_rects: Vec<(usize, [f32; 4])>,
    pub(super) ancestor_ranks: Vec<usize>,
    pub(super) edge_ranks: Vec<(i32, usize, Option<usize>)>,
    pub(super) face_chain: Vec<String>,
    pub(super) regular_roots: Vec<usize>,
    pub(super) popup_roots: Vec<usize>,
}

impl UiLayoutScratch {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.heights.clear();
        self.floats.clear();
        self.fill_free.clear();
        self.fill_allocs.clear();
        self.line_ranges.clear();
        self.child_rects.clear();
        self.ancestor_ranks.clear();
        self.edge_ranks.clear();
        self.face_chain.clear();
        self.regular_roots.clear();
        self.popup_roots.clear();
    }

    pub fn shrink_to_cap(&mut self) {
        self.clear();
        if self.heights.capacity() > MAX_SCRATCH_CAP {
            self.heights.shrink_to(MAX_SCRATCH_CAP);
        }
        if self.floats.capacity() > MAX_SCRATCH_CAP {
            self.floats.shrink_to(MAX_SCRATCH_CAP);
        }
        if self.fill_free.capacity() > MAX_SCRATCH_CAP {
            self.fill_free.shrink_to(MAX_SCRATCH_CAP);
        }
        if self.fill_allocs.capacity() > MAX_SCRATCH_CAP {
            self.fill_allocs.shrink_to(MAX_SCRATCH_CAP);
        }
        if self.line_ranges.capacity() > MAX_SCRATCH_CAP {
            self.line_ranges.shrink_to(MAX_SCRATCH_CAP);
        }
        if self.child_rects.capacity() > MAX_SCRATCH_CAP {
            self.child_rects.shrink_to(MAX_SCRATCH_CAP);
        }
        if self.ancestor_ranks.capacity() > MAX_UI_DEPTH * 2 {
            self.ancestor_ranks.shrink_to(MAX_UI_DEPTH * 2);
        }
        if self.edge_ranks.capacity() > MAX_UI_ELEMENTS {
            self.edge_ranks.shrink_to(MAX_UI_ELEMENTS);
        }
        if self.face_chain.capacity() > MAX_UI_DEPTH * 2 {
            self.face_chain.shrink_to(MAX_UI_DEPTH * 2);
        }
        if self.regular_roots.capacity() > MAX_UI_ELEMENTS {
            self.regular_roots.shrink_to(MAX_UI_ELEMENTS);
        }
        if self.popup_roots.capacity() > MAX_UI_ELEMENTS {
            self.popup_roots.shrink_to(MAX_UI_ELEMENTS);
        }
    }

    #[cfg(test)]
    pub(crate) fn buffer_capacities(&self) -> [usize; 6] {
        [
            self.heights.capacity(),
            self.floats.capacity(),
            self.fill_free.capacity(),
            self.line_ranges.capacity(),
            self.child_rects.capacity(),
            self.edge_ranks.capacity(),
        ]
    }
}

thread_local! {
    static UI_LAYOUT_SCRATCH: RefCell<UiLayoutScratch> = RefCell::new(UiLayoutScratch::default());
}

fn with_thread_scratch<R>(f: impl FnOnce(&mut UiLayoutScratch) -> R) -> R {
    UI_LAYOUT_SCRATCH.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            guard.clear();
            let result = f(&mut guard);
            guard.shrink_to_cap();
            result
        } else {
            let mut fallback = UiLayoutScratch::default();
            f(&mut fallback)
        }
    })
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiLengthKind {
    Auto,
    Px,
    Percent,
    Fill,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiLength {
    pub kind: UiLengthKind,
    pub value: f32,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiDirection {
    #[default]
    Overlay,
    Row,
    Column,
    Grid,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiAlign {
    #[default]
    Start,
    Center,
    End,
    Stretch,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiJustify {
    #[default]
    Start,
    Center,
    End,
    SpaceBetween,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiOverflow {
    #[default]
    Visible,
    Clip,
    Scroll,
}

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiLayout {
    pub parent: Option<String>,
    pub order: i32,
    pub direction: UiDirection,
    pub width: Option<UiLength>,
    pub height: Option<UiLength>,
    pub min_size: [f32; 2],
    pub max_size: [f32; 2],
    pub padding: [f32; 4],
    pub gap: f32,
    pub align: UiAlign,
    pub justify: UiJustify,
    pub overflow: UiOverflow,
    /// Wrap row/column children into additional lines; each line allocates fill independently.
    pub wrap: bool,
    /// Positive fractional column widths, used by grid direction.
    pub columns: Vec<f32>,
}
impl Default for UiLayout {
    fn default() -> Self {
        Self {
            parent: None,
            order: 0,
            direction: UiDirection::Overlay,
            width: None,
            height: None,
            min_size: [0.; 2],
            max_size: [MAX_SIZE; 2],
            padding: [0.; 4],
            gap: 0.,
            align: UiAlign::Start,
            justify: UiJustify::Start,
            overflow: UiOverflow::Visible,
            wrap: false,
            columns: vec![1.],
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiLayoutRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<crate::UiLayoutDevice>,
    pub viewport: [f32; 2],
    #[serde(default)]
    pub scroll: BTreeMap<String, [f32; 2]>,
}
impl UiLayoutRequest {
    /// Validate device observation bounds without reading a scene or executing startup.
    /// Scroll-container membership is checked against the observed live tree later.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(device) = &self.device {
            device.validate()?;
        }
        if !self.viewport.iter().all(|v| bounded(*v, 1., MAX_SIZE))
            || self.scroll.len() > MAX_UI_ELEMENTS
        {
            return Err(format!(
                "UI layout requires viewport dimensions in [1,32768] and at most {MAX_UI_ELEMENTS} scroll requests"
            ));
        }
        for (id, scroll) in &self.scroll {
            if scroll
                .iter()
                .any(|v| !bounded(*v, -1000000000., 1000000000.))
            {
                return Err(format!(
                    "UI scroll request {id} requires finite bounded offsets"
                ));
            }
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiResolvedElement {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<crate::UiViewport>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub face_chain: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paint_clip: Option<[f32; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection: Option<crate::UiCollectionView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drag_source: Option<crate::UiDragSourceReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drop_target: Option<crate::UiDropTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<crate::UiProgressReport>,
    /// Host-only paint for an explicit visual preview; absent in ordinary queries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual_preview: Option<crate::ui_preview::UiPreviewPatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual: Option<crate::UiVisualReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<crate::UiImageReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub widget: Option<UiWidgetState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub localization: Option<UiLocalizationReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<UiTextReport>,
    pub rect: [f32; 4],
    /// Actual painted/hittable part of this element, intersected with viewport
    /// and ancestor clips. Children may extend beyond it for visible overflow.
    pub clip: [f32; 4],
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clip_masks: Vec<crate::UiResolvedMask>,
    /// Scrollable inner content extent, excluding padding; at least inner size.
    pub content_size: [f32; 2],
    pub scroll: [f32; 2],
    /// Authored scroll container, even when its content currently fits.
    pub scrollable: bool,
    pub scroll_max: [f32; 2],
    pub visible: bool,
    pub interactive: bool,
    pub z_index: i32,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct UiLayoutDiagnostic {
    pub code: String,
    pub entity: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub related: Option<String>,
    pub message: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiLayoutReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid: Option<crate::UiGridReport>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub popup_hover_surfaces: BTreeMap<String, crate::UiPopupHoverSurface>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub popups: BTreeMap<String, crate::UiPopupReport>,
    #[serde(default)]
    pub routing: crate::UiFocusRouting,
    pub viewport: [f32; 2],
    pub elements: BTreeMap<String, UiResolvedElement>,
    pub focus_order: Vec<String>,
    pub diagnostics: Vec<UiLayoutDiagnostic>,
}

fn bounded(value: f32, min: f32, max: f32) -> bool {
    value.is_finite() && (min..=max).contains(&value)
}
// Derived serde preserves every nonnumeric field. Only layouts whose floats
// are within the CSS-pixel bound take the live path. All other values use
// ordinary serialization and wire checks before their semantic validation.
fn layout_wire_eligible(layout: &UiLayout) -> bool {
    let UiLayout {
        parent: _,
        order: _,
        direction: _,
        width,
        height,
        min_size,
        max_size,
        padding,
        gap,
        align: _,
        justify: _,
        overflow: _,
        wrap: _,
        columns,
    } = layout;
    let bounded = |value: &f32| value.abs() <= MAX_SIZE;
    let bounded_length = |length: &UiLength| {
        let UiLength { kind: _, value } = length;
        bounded(value)
    };
    width.as_ref().is_none_or(bounded_length)
        && height.as_ref().is_none_or(bounded_length)
        && bounded(gap)
        && min_size
            .iter()
            .chain(max_size)
            .chain(padding)
            .chain(columns)
            .all(bounded)
}

pub fn validate_ui_layout(layout: &UiLayout) -> Result<(), String> {
    for length in [layout.width, layout.height].into_iter().flatten() {
        let (min, max) = match length.kind {
            UiLengthKind::Auto => (0., 0.),
            UiLengthKind::Px => (0., MAX_SIZE),
            UiLengthKind::Percent => (0., 100.),
            UiLengthKind::Fill => (0.0001, 1000000.),
        };
        if !bounded(length.value, min, max) {
            return Err("UI length is outside its finite px/percent/fill bounds".into());
        }
    }
    for axis in 0..2 {
        if !bounded(layout.min_size[axis], 0., MAX_SIZE)
            || !bounded(layout.max_size[axis], layout.min_size[axis], MAX_SIZE)
        {
            return Err("UI min/max sizes must be finite, ordered, and within [0,32768]".into());
        }
    }
    if layout.columns.is_empty()
        || layout.columns.len() > 32
        || layout
            .columns
            .iter()
            .any(|v| !bounded(*v, 0.0001, 1000000.))
    {
        return Err("UI grid requires 1..32 positive finite column weights".into());
    }
    if !layout.padding.iter().all(|v| bounded(*v, 0., MAX_SIZE))
        || !bounded(layout.gap, 0., MAX_SIZE)
    {
        return Err("UI padding/gap must be finite within [0,32768]".into());
    }
    if let Some(parent) = &layout.parent
        && !(parent.len() == 36
            && parent.bytes().enumerate().all(|(i, c)| {
                if [8, 13, 18, 23].contains(&i) {
                    c == b'-'
                } else {
                    c.is_ascii_digit() || (b'a'..=b'f').contains(&c)
                }
            }))
    {
        return Err("UI parent must be a lowercase hyphenated UUID".into());
    }
    Ok(())
}

#[path = "ui_layout_cache.rs"]
mod cache;
pub use cache::{UiLayoutCache, UiLayoutCacheStats, UiTypedBindings};

struct Node<'a> {
    id: &'a str,
    memo_index: usize,
    motion: [f32; 2],
    bitmap_font: Option<Rc<PreparedBitmapFont<'a>>>,
    progress: Option<crate::UiProgress>,
    world_anchor: Option<crate::UiWorldAnchor>,
    popup: Option<crate::UiPopup>,
    visual: Option<crate::UiVisualReport>,
    has_face_geometry: bool,
    image: Option<crate::UiImage>,
    widget: Option<Cow<'a, UiWidget>>,
    widget_state: Option<UiWidgetState>,
    localization: Option<UiLocalizationReport>,
    ui: Cow<'a, UiElement>,
    layout: Cow<'a, UiLayout>,
    has_layout: bool,
    visible: bool,
    control: Option<Cow<'a, UiControl>>,
    drag_source_enabled: bool,
    children: Vec<usize>,
    text: Option<Cow<'a, UiText>>,
    plain_text: Cow<'a, str>,
    font: Option<(String, std::sync::Arc<Vec<u8>>)>,
    intrinsic: [f32; 2],
}
struct Tree<'a> {
    /// Dense nodes in canonical ascending entity-ID order (index == `node.memo_index`).
    nodes: Vec<Node<'a>>,
    id_to_index: HashMap<&'a str, usize>,
    roots: Vec<usize>,
}
impl<'a> Tree<'a> {
    #[inline]
    fn node_index(&self, id: &str) -> Option<usize> {
        self.id_to_index.get(id).copied()
    }
    #[cfg(test)]
    fn node_by_id(&self, id: &str) -> &Node<'a> {
        &self.nodes[self.id_to_index[id]]
    }
    fn read<'scene: 'a>(
        source: impl Into<UiReadSource<'a, 'scene>>,
        scratch: &mut UiLayoutScratch,
    ) -> Result<Self, String> {
        let source = source.into();
        let mut bound_json = Vec::new();
        Self::read_preview(
            source,
            &source.ui_ids(),
            &BTreeMap::new(),
            scratch,
            None,
            &mut bound_json,
        )
    }
    fn read_preview<'scene: 'a>(
        source: impl Into<UiReadSource<'a, 'scene>>,
        ui_ids: &[&'a str],
        overrides: &BTreeMap<String, crate::ui_preview::UiPreviewPatch>,
        scratch: &mut UiLayoutScratch,
        typed_bindings: Option<&UiTypedBindings>,
        bound_resources: &mut Vec<(String, serde_json::Value)>,
    ) -> Result<Self, String> {
        let source = source.into();
        let has_layout_comp = source.may_have(UI_LAYOUT);
        let has_style = source.may_have(crate::UI_STYLE);
        let has_world_anchor = source.may_have(crate::UI_WORLD_ANCHOR);
        let has_popup = source.may_have(crate::UI_POPUP);
        let has_progress = source.may_have(crate::UI_PROGRESS);
        let has_image = source.may_have(crate::UI_IMAGE);
        let has_widget = source.may_have(UI_WIDGET);
        let has_widget_state = source.may_have(UI_WIDGET_STATE);
        let has_state = source.may_have(UI_STATE);
        let has_locale = source.may_have(crate::UI_LOCALIZED);
        let has_text = source.may_have(UI_TEXT);
        let has_control = source.may_have(UI_CONTROL);
        let has_drag = source.may_have(crate::UI_DRAG_SOURCE);
        let has_motion = source.may_have(crate::UI_MOTION);
        // The popup validator also owns the first capacity diagnostic.
        if ui_ids.len() > MAX_UI_ELEMENTS || has_popup {
            crate::ui_popup::validate_source(source.ui_source(), ui_ids)?;
        }
        let mut nodes: Vec<Node<'a>> = Vec::with_capacity(ui_ids.len().min(MAX_UI_ELEMENTS));
        let mut id_to_index: HashMap<&'a str, usize> =
            HashMap::with_capacity(ui_ids.len().min(MAX_UI_ELEMENTS));
        #[cfg(feature = "text-shaping")]
        type LoadedFontEntry = (String, (String, std::sync::Arc<Vec<u8>>));
        #[cfg(feature = "text-shaping")]
        let mut fonts: Vec<LoadedFontEntry> = Vec::new();
        let mut themes = crate::ui_visual::UiThemes::new();
        let mut bitmap_fonts: Vec<(String, Rc<PreparedBitmapFont<'a>>)> = Vec::new();
        let mut image_sizes: Vec<(String, [u32; 2])> = Vec::new();
        let mut image_bytes = 0u64;
        #[cfg(feature = "text-shaping")]
        let mut shaped_labels = 0;
        #[cfg(feature = "text-shaping")]
        let mut shaped_bytes = 0;
        let register_image_size = |image_sizes: &mut Vec<(String, [u32; 2])>,
                                   image_bytes: &mut u64,
                                   texture: &str,
                                   img_size: [u32; 2],
                                   conflict_msg: &'static str|
         -> Result<(), String> {
            if let Some((_, existing)) = image_sizes.iter().find(|(k, _)| k == texture) {
                if *existing != img_size {
                    return Err(conflict_msg.into());
                }
            } else {
                image_sizes.push((texture.to_owned(), img_size));
                *image_bytes += u64::from(img_size[0]) * u64::from(img_size[1]) * 4;
            }
            if image_sizes.len() > 128 || *image_bytes > 32 * 1024 * 1024 {
                return Err("UI images exceed 128 textures or 32 MiB decoded pixels".into());
            }
            Ok(())
        };
        for node in source.layout_nodes(ui_ids) {
            let id = node?;
            if nodes.len() == MAX_UI_ELEMENTS {
                return Err(format!("UI tree exceeds {MAX_UI_ELEMENTS} elements"));
            }
            let mut ui = source
                .component::<UiElement>(id, UI)
                .map_err(|error| format!("UI element {id}: {error}"))?
                .expect("UI presence was checked on an immutable source");
            crate::validate_ui(&ui).map_err(|e| format!("UI element {id}: {e}"))?;
            let layout = if has_layout_comp {
                source
                    .component::<UiLayout>(id, UI_LAYOUT)
                    .map_err(|e| format!("UI layout {id}: {e}"))?
            } else {
                None
            };
            let has_layout = layout.is_some();
            let mut layout = layout.unwrap_or_else(|| Cow::Owned(UiLayout::default()));
            let mut visual = if has_style {
                crate::ui_visual::resolve_style(source, id, &mut ui, &mut layout, &mut themes)?
            } else {
                None
            };
            let preview = overrides.get(id);
            if let Some(patch) = preview {
                patch.apply(ui.to_mut(), layout.to_mut())?;
                // Explicit preview paint wins over themed interaction paints.
                if let Some(visual) = &mut visual {
                    visual.font_size = ui.font_size;
                    for paint in [
                        &mut visual.normal,
                        &mut visual.hover,
                        &mut visual.pressed,
                        &mut visual.focused,
                        &mut visual.disabled_paint,
                    ] {
                        if let Some(color) = patch.color {
                            paint.color = Some(color);
                        }
                        if let Some(background) = patch.background {
                            paint.background = Some(background);
                        }
                    }
                }
            }
            let world_anchor = if has_world_anchor {
                crate::ui_world_anchor::read(source.ui_source(), id)?
            } else {
                None
            };
            let popup = if has_popup {
                source
                    .component::<crate::UiPopup>(id, crate::UI_POPUP)?
                    .map(Cow::into_owned)
            } else {
                None
            };
            let progress = if has_progress {
                crate::ui_progress::resolve_with_bindings(
                    source.ui_source(),
                    id,
                    typed_bindings,
                    bound_resources,
                )?
            } else {
                None
            };
            let widget = if has_widget {
                source.component::<UiWidget>(id, UI_WIDGET)?
            } else {
                None
            };
            if progress.is_some() && widget.is_some() {
                return Err("UI progress requires a separate element behind typed widgets".into());
            }
            let image = if has_image {
                source
                    .component::<crate::UiImage>(id, crate::UI_IMAGE)?
                    .map(Cow::into_owned)
            } else {
                None
            };
            if let Some(image) = &image {
                if widget.is_some() {
                    return Err("UI images require a separate element behind typed widgets".into());
                }
                crate::validate_ui_image(image)?;
                for (texture, img_size) in image.texture_declarations() {
                    register_image_size(
                        &mut image_sizes,
                        &mut image_bytes,
                        texture,
                        img_size,
                        "Conflicting UI image dimensions",
                    )?;
                }
            }
            if let Some(visual) = &visual {
                for image in visual.paints().filter_map(|p| p.face_image.as_ref()) {
                    if widget.is_some() {
                        return Err(
                            "UI face images require a separate element behind typed widgets".into(),
                        );
                    }
                    for (texture, img_size) in image.texture_declarations() {
                        register_image_size(
                            &mut image_sizes,
                            &mut image_bytes,
                            texture,
                            img_size,
                            "Conflicting UI image dimensions",
                        )?;
                    }
                }
            }
            if let Some(widget_ref) = widget.as_ref()
                && let crate::UiWidgetKind::Collection { collection } = &widget_ref.control
            {
                collection.validate()?;
                for (texture, size) in collection.image_declarations()? {
                    register_image_size(
                        &mut image_sizes,
                        &mut image_bytes,
                        &texture,
                        size,
                        "Conflicting UI image dimensions",
                    )?;
                }
            }
            if has_layout || visual.is_some() || preview.is_some() {
                validate_ui_layout(&layout).map_err(|e| format!("UI layout {id}: {e}"))?;
            }
            let state = if has_state {
                source
                    .component::<UiState>(id, UI_STATE)
                    .map_err(|e| format!("UI state {id}: {e}"))?
            } else {
                None
            };
            if let Some(state) = &state {
                crate::validate_ui_state(state)?;
            }
            let visible = state.as_ref().map_or(ui.visible, |state| state.visible);
            let localization = if has_locale {
                match source.ui_source() {
                    UiSource::Scene(scene) => crate::ui_locale::scene_localization(scene, id)?,
                    UiSource::World(world) => crate::ui_locale::world_localization(world, id)?,
                }
            } else {
                None
            };
            let plain_text: Cow<'a, str> = if let Some(text) = preview.and_then(|p| p.text.as_ref())
            {
                Cow::Owned(text.clone())
            } else if let Some(report) = localization.as_ref() {
                Cow::Owned(report.text.clone())
            } else if let Some(state) = state.as_ref() {
                match state {
                    Cow::Borrowed(s) => Cow::Borrowed(s.text.as_str()),
                    Cow::Owned(s) => Cow::Owned(s.text.clone()),
                }
            } else {
                match &ui {
                    Cow::Borrowed(u) => Cow::Borrowed(u.text.as_str()),
                    Cow::Owned(u) => {
                        if u.text.is_empty() {
                            Cow::Borrowed("")
                        } else {
                            Cow::Owned(u.text.clone())
                        }
                    }
                }
            };
            let mut text = if has_text {
                source.component::<UiText>(id, UI_TEXT)?
            } else {
                None
            };
            if let Some(ui_text) = text.as_ref()
                && ui_text.spans.iter().any(|s| s.binding.is_some())
            {
                crate::validate_ui_text(ui_text)?;
                if let UiSource::World(world) = source.ui_source() {
                    let resolved = text.as_mut().unwrap().to_mut();
                    let mut total_bytes = 0usize;
                    for span in &mut resolved.spans {
                        if let Some(binding) = span.binding.take() {
                            let typed = typed_bindings
                                .and_then(|tb| {
                                    tb.resolve(world, &binding.resource, &binding.pointer)
                                        .transpose()
                                })
                                .transpose()?;
                            if let Some(bound_value) = typed {
                                span.text =
                                    crate::ui::resolve_ui_binding_typed(&binding, &bound_value)?;
                            } else {
                                let resource = if let Some((_, cached)) = bound_resources
                                    .iter()
                                    .find(|(name, _)| name == &binding.resource)
                                {
                                    cached
                                } else {
                                    let json = world.resource_json(&binding.resource)?;
                                    bound_resources.push((binding.resource.clone(), json));
                                    &bound_resources.last().unwrap().1
                                };
                                span.text =
                                    crate::ui::resolve_ui_binding(&binding, Some(resource))?;
                            }
                        }
                        total_bytes = total_bytes.saturating_add(span.text.len());
                    }
                    if total_bytes > 8192 {
                        return Err("Resolved UI text exceeds 8192 bytes".into());
                    }
                }
            }
            let bitmap_font = match text.as_ref().and_then(|t| t.bitmap.as_ref()) {
                Some(b) => {
                    if let Some((_, existing)) = bitmap_fonts.iter().find(|(k, _)| k == &b.font) {
                        Some(existing.clone())
                    } else {
                        let prepared = Rc::new(PreparedBitmapFont::read(source, &b.font)?);
                        bitmap_fonts.push((b.font.clone(), prepared.clone()));
                        Some(prepared)
                    }
                }
                None => None,
            };
            if let Some(font) = bitmap_font.as_deref().map(PreparedBitmapFont::font) {
                register_image_size(
                    &mut image_sizes,
                    &mut image_bytes,
                    &font.texture,
                    font.size,
                    "Conflicting bitmap atlas dimensions",
                )?;
            }
            #[cfg(feature = "text-shaping")]
            let font = if let Some(options) = text.as_ref().and_then(|t| t.shaping.as_ref()) {
                shaped_labels += 1;
                shaped_bytes += if text.as_ref().unwrap().spans.is_empty() {
                    plain_text.len()
                } else {
                    text.as_ref()
                        .unwrap()
                        .spans
                        .iter()
                        .map(|s| s.text.len())
                        .sum()
                };
                if shaped_labels > 16 || shaped_bytes > 32768 {
                    return Err("Shaped UI exceeds16 labels or32KiB combined logical text".into());
                }

                if let Some((_, existing)) = fonts.iter().find(|(k, _)| k == &options.font) {
                    Some(existing.clone())
                } else {
                    let packet: crate::UiFont = match source.ui_source() {
                        UiSource::Scene(scene) => serde_json::from_value(
                            scene
                                .entities
                                .get(&options.font)
                                .and_then(|e| e.components.get(crate::UI_FONT))
                                .ok_or("Shaped font entity missing")?
                                .clone(),
                        )
                        .map_err(|e| e.to_string())?,
                        UiSource::World(world) => world
                            .get::<crate::UiFont>(&options.font)
                            .ok_or("Shaped font entity missing")?
                            .clone(),
                    };
                    let decoded = (packet.sha256.clone(), crate::decode_font(&packet)?);
                    fonts.push((options.font.clone(), decoded.clone()));
                    Some(decoded)
                }
            } else {
                None
            };
            #[cfg(not(feature = "text-shaping"))]
            let font: Option<(String, std::sync::Arc<Vec<u8>>)> =
                if text.as_ref().and_then(|t| t.shaping.as_ref()).is_some() {
                    return Err(crate::ui_shaping::TEXT_SHAPING_DISABLED_ERROR.into());
                } else {
                    None
                };

            if text.as_ref().is_some_and(|text| !text.spans.is_empty()) && ui.binding.is_some() {
                return Err(format!(
                    "UI text {id} cannot combine explicit spans and resource binding"
                ));
            }
            let intrinsic = text
                .as_ref()
                .map(|text| {
                    measure_text_metrics(
                        text,
                        &plain_text,
                        ui.font_size,
                        ui.color,
                        MAX_SIZE,
                        font.as_ref(),
                        bitmap_font.as_deref(),
                    )
                    .map(|r| [r.unwrapped_width, r.size[1]])
                })
                .transpose()?
                .unwrap_or([ui.rect[2], ui.rect[3]]);
            let control = if has_control {
                source
                    .component::<UiControl>(id, UI_CONTROL)
                    .map_err(|e| format!("UI control {id}: {e}"))?
            } else {
                None
            };
            if let Some(control) = &control {
                crate::validate_ui_control(control)?;
                if ui.action.is_some() {
                    return Err(format!(
                        "UI control {id} cannot also declare a click action"
                    ));
                }
            }
            let drag_source_enabled = if has_drag {
                source
                    .component::<crate::UiDragSource>(id, crate::UI_DRAG_SOURCE)?
                    .map(|drag| {
                        crate::validate_ui_drag_source(&drag)?;
                        Ok::<_, String>(!drag.disabled)
                    })
                    .transpose()?
                    .unwrap_or(false)
            } else {
                false
            };
            let widget_state = widget
                .as_ref()
                .map(|widget| -> Result<UiWidgetState, String> {
                    crate::validate_ui_widget(widget)?;
                    if control.is_some() || ui.action.is_some() {
                        return Err("Widget conflicts with click/virtual control".into());
                    }
                    let state = if has_widget_state {
                        source
                            .component::<UiWidgetState>(id, UI_WIDGET_STATE)?
                            .map_or_else(|| widget.initial_state(), |state| state.into_owned())
                    } else {
                        widget.initial_state()
                    };
                    crate::validate_widget_value(widget, &state.value, false)?;
                    Ok(state)
                })
                .transpose()?;
            let memo_index = nodes.len();
            let motion = if has_motion {
                source
                    .component::<crate::UiMotion>(id, crate::UI_MOTION)?
                    .map(|m| {
                        crate::validate_ui_motion(&m)?;
                        Ok::<_, String>(m.offset)
                    })
                    .transpose()?
                    .unwrap_or([0.; 2])
            } else {
                [0.; 2]
            };
            let has_face_geometry = visual
                .as_ref()
                .is_some_and(|v| v.paints().any(|p| p.has_face_geometry()));
            nodes.push(Node {
                id,
                memo_index,
                bitmap_font,
                motion,
                world_anchor,
                popup,
                progress,
                visual,
                has_face_geometry,
                image,
                widget,
                widget_state,
                localization,
                ui,
                layout,
                has_layout,
                visible,
                control,
                drag_source_enabled,
                children: Vec::new(),
                text,
                plain_text,
                font,
                intrinsic,
            });
        }
        // Keep canonical ascending entity-ID order (usually already sorted from BTreeMap/EntityTable).
        if !nodes.windows(2).all(|w| w[0].id < w[1].id) {
            nodes.sort_unstable_by(|a, b| a.id.cmp(b.id));
        }
        for (rank, node) in nodes.iter_mut().enumerate() {
            node.memo_index = rank;
            id_to_index.insert(node.id, rank);
        }
        // Each chain is bounded to 32 ancestors. Reuse scratch ranks across nodes,
        // preserving the exact first invalid path and diagnostic precedence.
        for rank in 0..nodes.len() {
            let id = nodes[rank].id;
            scratch.ancestor_ranks.clear();
            let mut next = Some(id);
            while let Some(current) = next {
                let current_idx = id_to_index.get(current).copied();
                if let Some(idx) = current_idx
                    && scratch.ancestor_ranks.contains(&idx)
                {
                    return Err(format!("UI parent cycle at {current}"));
                }
                if scratch.ancestor_ranks.len() == MAX_UI_DEPTH {
                    return Err(format!("UI ancestry for {id} exceeds32 levels"));
                }
                let idx = current_idx.ok_or_else(|| {
                    format!(
                        "UI parent {current} referenced by {id} is missing or has no UI element"
                    )
                })?;
                scratch.ancestor_ranks.push(idx);
                next = nodes[idx].layout.parent.as_deref();
            }
        }
        // Sorting `(order, rank)` once leaves each parent's children and the render
        // roots in the exact `(layout order, entity ID)` order using pooled scratch.
        scratch.edge_ranks.clear();
        for (rank, node) in nodes.iter().enumerate() {
            let parent_rank = if node.popup.is_some() {
                None
            } else {
                node.layout
                    .parent
                    .as_deref()
                    .and_then(|p| id_to_index.get(p).copied())
            };
            scratch
                .edge_ranks
                .push((node.layout.order, rank, parent_rank));
        }
        scratch
            .edge_ranks
            .sort_unstable_by(|(a_order, a_rank, _), (b_order, b_rank, _)| {
                (a_order, a_rank).cmp(&(b_order, b_rank))
            });
        let mut roots = Vec::new();
        for &(_, rank, parent_rank) in &scratch.edge_ranks {
            if let Some(p_rank) = parent_rank {
                nodes[p_rank].children.push(rank);
            } else {
                roots.push(rank);
            }
        }
        let mut tree = Self {
            nodes,
            id_to_index,
            roots,
        };
        tree.measure_containers()?;
        if source.may_have(crate::UI_MASK) {
            crate::ui_mask::validate_source(source.ui_source(), ui_ids)?;
        }
        if source.may_have(crate::UI_VIEWPORT) {
            crate::ui_viewport::validate_source(source.ui_source(), ui_ids)?;
        }
        Ok(tree)
    }
    fn measure_containers(&mut self) -> Result<(), String> {
        // A bounded postorder pass supplies natural widths before top-down allocation.
        // Reject parent-dependent lengths instead of iterating a circular equation.
        fn visit(tree: &mut Tree<'_>, idx: usize) -> Result<(), String> {
            let children = std::mem::take(&mut tree.nodes[idx].children);
            let result = (|| -> Result<(), String> {
                for &child in &children {
                    visit(tree, child)?;
                }
                let node = &tree.nodes[idx];
                let id = node.id;
                for axis in 0..2 {
                    if ![node.layout.width, node.layout.height][axis]
                        .is_some_and(|l| l.kind == UiLengthKind::Auto)
                    {
                        continue;
                    }
                    if node.layout.direction == UiDirection::Column && node.layout.wrap {
                        return Err(format!(
                            "UI intrinsic sizing {id}: wrapped column requires explicit width and height"
                        ));
                    }
                    for &child_idx in &children {
                        let child = &tree.nodes[child_idx];
                        let length = [child.layout.width, child.layout.height][axis];
                        let stretched = length.is_none()
                            && node.layout.align == UiAlign::Stretch
                            && match node.layout.direction {
                                // Horizontal rows with auto height + stretch resolve in two passes:
                                // measure each child's natural height, compute the row's max height,
                                // then stretch children to it.
                                UiDirection::Row => false,
                                UiDirection::Column => axis == 0 && !node.layout.wrap,
                                UiDirection::Grid => axis == 0,
                                UiDirection::Overlay => false,
                            };
                        if length.is_some_and(|l| {
                            matches!(l.kind, UiLengthKind::Percent | UiLengthKind::Fill)
                        }) || stretched
                        {
                            let child_id = child.id;
                            return Err(format!(
                                "UI intrinsic sizing cycle: parent {id} auto axis {axis} depends on child {child_id} percent/fill/stretch"
                            ));
                        }
                    }
                }
                let mut content = if node.text.is_some() {
                    node.intrinsic
                } else {
                    [0.; 2]
                };
                let natural_width = match node.layout.direction {
                    UiDirection::Row => {
                        let mut cursor: f32 = 0.;
                        let mut extent: f32 = 0.;
                        for &child_idx in &children {
                            let child = &tree.nodes[child_idx];
                            let width = dimension(child, 0, 0., false);
                            extent = extent.max(cursor + child.ui.rect[0] + width);
                            cursor += width + node.layout.gap;
                        }
                        extent
                    }
                    UiDirection::Grid if !children.is_empty() => {
                        let columns = node.layout.columns.len();
                        let mut unit: f32 = 0.;
                        for (i, &child_idx) in children.iter().enumerate() {
                            let child = &tree.nodes[child_idx];
                            let width = dimension(child, 0, 0., false) + child.ui.rect[0].max(0.);
                            unit = unit.max(width / node.layout.columns[i % columns]);
                        }
                        unit * node.layout.columns.iter().sum::<f32>()
                            + node.layout.gap * columns.saturating_sub(1) as f32
                    }
                    _ => {
                        let mut extent: f32 = 0.;
                        for &child_idx in &children {
                            let child = &tree.nodes[child_idx];
                            let width = dimension(child, 0, 0., false) + child.ui.rect[0].max(0.);
                            extent = extent.max(width);
                        }
                        extent
                    }
                };
                content[0] = content[0].max(natural_width);
                tree.nodes[idx].intrinsic = content;
                Ok(())
            })();
            tree.nodes[idx].children = children;
            result
        }
        let roots = std::mem::take(&mut self.roots);
        let mut result = Ok(());
        for &idx in &roots {
            if let Err(err) = visit(self, idx) {
                result = Err(err);
                break;
            }
        }
        self.roots = roots;
        result
    }
}

#[path = "ui_layout_geometry.rs"]
mod geometry;
use geometry::{
    Geometry, dimension, geometry, height_at_width, intersection, measure_text_metrics, translated,
};

struct Resolver<'a, 'data> {
    tree: &'a mut Tree<'data>,
    geometry: &'a mut [Option<Geometry>],
    request: &'a UiLayoutRequest,
    report: UiLayoutReport,
}
impl Resolver<'_, '_> {
    fn diagnostic(&mut self, code: &str, entity: &str, related: Option<&str>, message: &str) {
        if self.report.diagnostics.len() < MAX_UI_DIAGNOSTICS - 1 {
            self.report.diagnostics.push(UiLayoutDiagnostic {
                code: code.into(),
                entity: entity.into(),
                related: related.map(str::to_owned),
                message: message.into(),
            });
        } else if self.report.diagnostics.len() == MAX_UI_DIAGNOSTICS - 1 {
            self.report.diagnostics.push(UiLayoutDiagnostic {
                code: "ui_diagnostics_truncated".into(),
                entity: entity.into(),
                related: None,
                message: "Further layout diagnostics omitted at256 entries".into(),
            });
        }
    }
    fn ancestor_face_chain<'s>(&'s self, mut parent: Option<&'s str>) -> Vec<String> {
        let mut chain = Vec::new();
        while let Some(ancestor_id) = parent {
            let ancestor_idx = self.tree.id_to_index[ancestor_id];
            let ancestor = &self.tree.nodes[ancestor_idx];
            if ancestor.has_face_geometry {
                chain.push(ancestor_id.to_owned());
            }
            parent = ancestor.layout.parent.as_deref();
        }
        chain.reverse();
        chain
    }
    fn resolve(
        &mut self,
        idx: usize,
        offset: [f32; 2],
        ancestor_clip: [f32; 4],
        ancestor_visible: bool,
        face_chain: &mut Vec<String>,
    ) {
        let node = &mut self.tree.nodes[idx];
        let id = node.id;
        let geometry = self.geometry[idx]
            .as_mut()
            .expect("Every resolved UI node has measured geometry");
        let offset = [offset[0] - node.motion[0], offset[1] - node.motion[1]];
        let mut rect = translated(geometry.rect, offset);
        let mut inner = translated(geometry.inner, offset);
        if self.report.grid.is_some() {
            rect = crate::ui_grid::snap(rect);
            inner = crate::ui_grid::snap(inner);
        }
        let clip = intersection(rect, ancestor_clip);
        let visible = ancestor_visible && node.visible && clip[2] > 0. && clip[3] > 0.;
        let actionable = node.ui.kind == UiKind::Button && node.ui.action.is_some();
        let widget_active = node.widget.as_ref().is_some_and(|widget| {
            !widget.disabled
                && (!widget.read_only
                    || matches!(widget.control, crate::UiWidgetKind::TextEntry { .. }))
        });
        let interactive = visible
            && !node.visual.as_ref().is_some_and(|v| v.disabled)
            && (actionable || node.control.is_some() || widget_active || node.drag_source_enabled);
        // Drag owns pointer gestures exclusively, but may still receive device
        // focus. Admit it before scope routing so defaults and restoration use
        // the same visibility, clipping and modal rules as other focus targets.
        let focusable = interactive
            && (actionable
                || widget_active
                || node.drag_source_enabled
                || matches!(node.control.as_deref(), Some(UiControl::Hold { .. })));
        let wanted = self.request.scroll.get(id).copied().unwrap_or([0.; 2]);
        let scrollable = node.layout.overflow == UiOverflow::Scroll;
        let mut scroll_max = if scrollable {
            [
                (geometry.content_size[0] - inner[2]).max(0.),
                (geometry.content_size[1] - inner[3]).max(0.),
            ]
        } else {
            [0.; 2]
        };
        let mut scroll = if scrollable {
            [
                wanted[0].clamp(0., scroll_max[0]),
                wanted[1].clamp(0., scroll_max[1]),
            ]
        } else {
            [0.; 2]
        };
        if self.report.grid.is_some() {
            scroll = scroll.map(|v| (v + 0.5).floor());
            scroll_max = scroll_max.map(|v| (v + 0.5).floor());
        }
        let node_has_face_geometry = node.has_face_geometry;
        let has_paint_clip = !face_chain.is_empty()
            || node_has_face_geometry
            || node
                .visual
                .as_ref()
                .is_some_and(|v| v.paints().any(|p| p.has_text_effects()));
        let widget_disabled = node.widget.as_ref().is_some_and(|w| w.disabled);
        let visual = node.visual.take().map(|mut visual| {
            visual.disabled |= widget_disabled;
            visual
        });
        let widget_state = node.widget_state.take();
        let localization = node.localization.take();
        let node_visible = node.visible;
        let node_overflow = node.layout.overflow;
        let padding = node.layout.padding;
        let vertical_align = node.text.as_ref().map(|options| options.vertical_align);
        let z_index = node.ui.z_index;
        let progress = node
            .progress
            .as_ref()
            .map(|p| p.resolve([rect[2], rect[3]]));
        let image = node
            .image
            .as_ref()
            .map(|image| image.resolve([rect[2], rect[3]]));
        let geometry_overflows = geometry.overflows;
        let content_size = geometry.content_size;
        let text = geometry.text.take().map(|mut text| {
            // Only surplus space aligns. Overflow retains its leading edge and
            // the same scroll extent; measurement and automatic sizing stay unchanged.
            let surplus = (inner[3] - text.size[1]).max(0.);
            let alignment = match vertical_align {
                Some(crate::UiTextAlign::Center) => surplus * 0.5,
                Some(crate::UiTextAlign::End) => surplus,
                _ => 0.,
            };
            let text_top = padding[0] + alignment - scroll[1];
            if let Some(bitmap) = &mut text.bitmap {
                for glyph in &mut bitmap.glyphs {
                    glyph.position[0] += padding[3] - scroll[0];
                    glyph.position[1] += text_top.floor();
                }
            }
            if let Some(shaped) = &mut text.shaped {
                for glyph in &mut shaped.glyphs {
                    glyph.position[0] += padding[3] - scroll[0];
                    glyph.position[1] += text_top;
                }
                for decoration in &mut shaped.decorations {
                    decoration.rect[0] += padding[3] - scroll[0];
                    decoration.rect[1] += text_top;
                }
            }
            for fragment in &mut text.fragments {
                fragment.position[0] += padding[3] - scroll[0];
                fragment.position[1] += text_top;
            }
            text
        });
        let children = std::mem::take(&mut node.children);
        self.report.elements.insert(
            id.into(),
            UiResolvedElement {
                clip_masks: Vec::new(),
                viewport: None,
                face_chain: face_chain.clone(),
                paint_clip: has_paint_clip.then_some(ancestor_clip),
                drag_source: None,
                drop_target: None,
                progress,
                visual_preview: None,
                visual,
                image,
                collection: None,
                widget: widget_state,
                localization,
                // Each node is published once per observation. Move its measured
                // report; popup placement rebuilds its own geometry before publication.
                text,
                rect,
                clip,
                content_size,
                scroll,
                scrollable,
                scroll_max,
                visible,
                interactive,
                z_index,
            },
        );
        if focusable {
            self.report.focus_order.push(id.into());
        }
        if geometry_overflows {
            self.diagnostic(
                "ui_overflow",
                id,
                None,
                "Children exceed the inner content area",
            );
        }
        if ancestor_visible && node_visible && (clip[2] < rect[2] || clip[3] < rect[3]) {
            self.diagnostic(
                "ui_clipped",
                id,
                None,
                "Element is partially or fully clipped by viewport or ancestor",
            );
        }
        let points = self.report.grid.as_ref().map_or(1., |g| g.points_per_unit);
        if interactive && (clip[2] < (44. / points).ceil() || clip[3] < (32. / points).ceil()) {
            self.diagnostic(
                "ui_small_hit_target",
                id,
                None,
                "Visible interactive target is smaller than 44 by 32 CSS pixels",
            );
        }
        let child_clip = if node_overflow == UiOverflow::Visible {
            ancestor_clip
        } else {
            intersection(ancestor_clip, inner)
        };
        // Visibility and clipping are separate: a visible-overflow child can be
        // on-screen while its parent's own rectangle lies outside the viewport.
        let child_visible = ancestor_visible && node_visible;
        let child_offset = [offset[0] + scroll[0], offset[1] + scroll[1]];
        if node_has_face_geometry {
            face_chain.push(id.to_owned());
        }
        for &child_idx in &children {
            self.resolve(
                child_idx,
                child_offset,
                child_clip,
                child_visible,
                face_chain,
            );
        }
        if node_has_face_geometry {
            face_chain.pop();
        }
        self.tree.nodes[idx].children = children;
    }
}

pub fn resolve_ui_layout(
    scene: &Scene,
    request: &UiLayoutRequest,
) -> Result<UiLayoutReport, String> {
    with_thread_scratch(|scratch| resolve_ui_layout_with_scratch(scene, request, scratch))
}

/// Resolve UI layout for an authored [`Scene`] reusing caller-owned [`UiLayoutScratch`].
pub fn resolve_ui_layout_with_scratch(
    scene: &Scene,
    request: &UiLayoutRequest,
    scratch: &mut UiLayoutScratch,
) -> Result<UiLayoutReport, String> {
    resolve_from_source_projected(
        UiSource::Scene(scene),
        request,
        &BTreeMap::new(),
        &BTreeMap::new(),
        scratch,
    )
}

/// Resolve current typed UI without constructing a JSON scene. Components are
/// borrowed only for this call; validation and geometry use the same path as
/// authored scene queries, including current UiState visibility.
pub fn resolve_world_ui_layout(
    world: &EngineWorld,
    request: &UiLayoutRequest,
) -> Result<UiLayoutReport, String> {
    with_thread_scratch(|scratch| resolve_world_ui_layout_with_scratch(world, request, scratch))
}

/// Resolve current typed UI for an [`EngineWorld`] reusing caller-owned [`UiLayoutScratch`].
pub fn resolve_world_ui_layout_with_scratch(
    world: &EngineWorld,
    request: &UiLayoutRequest,
    scratch: &mut UiLayoutScratch,
) -> Result<UiLayoutReport, String> {
    resolve_from_source_projected(
        UiSource::World(world),
        request,
        &BTreeMap::new(),
        &BTreeMap::new(),
        scratch,
    )
}

/// Projected positions belong to this immutable device observation. Missing
/// projections hide world-anchored roots and their descendants.
pub fn resolve_world_ui_layout_projected(
    world: &EngineWorld,
    request: &UiLayoutRequest,
    projections: &crate::UiWorldProjections,
) -> Result<UiLayoutReport, String> {
    with_thread_scratch(|scratch| {
        resolve_from_source_projected(
            UiSource::World(world),
            request,
            &BTreeMap::new(),
            projections,
            scratch,
        )
    })
}

#[doc(hidden)]
pub fn resolve_world_ui_preview(
    world: &EngineWorld,
    request: &UiLayoutRequest,
    overrides: &BTreeMap<String, crate::ui_preview::UiPreviewPatch>,
) -> Result<UiLayoutReport, String> {
    resolve_world_ui_preview_projected(world, request, overrides, &BTreeMap::new())
}
#[doc(hidden)]
pub fn resolve_world_ui_preview_projected(
    world: &EngineWorld,
    request: &UiLayoutRequest,
    overrides: &BTreeMap<String, crate::ui_preview::UiPreviewPatch>,
    projections: &crate::UiWorldProjections,
) -> Result<UiLayoutReport, String> {
    let mut report = with_thread_scratch(|scratch| {
        resolve_from_source_projected(
            UiSource::World(world),
            request,
            overrides,
            projections,
            scratch,
        )
    })?;
    for (id, patch) in overrides {
        if let Some(element) = report.elements.get_mut(id) {
            element.visual_preview = Some(patch.clone());
        }
    }
    Ok(report)
}

/// Resolve current typed UI for an [`EngineWorld`] using a persistent [`UiLayoutCache`].
/// Skips full layout recomputation whenever UI inputs, viewport, scroll, and bound values
/// are unchanged, preserving 100% bit-identical layout outputs.
pub fn resolve_world_ui_layout_cached<'c>(
    world: &EngineWorld,
    request: &UiLayoutRequest,
    cache: &'c mut UiLayoutCache,
) -> Result<&'c UiLayoutReport, String> {
    cache.resolve_world(world, request)
}

/// Resolve current projected typed UI for an [`EngineWorld`] using a persistent [`UiLayoutCache`].
pub fn resolve_world_ui_layout_projected_cached<'c>(
    world: &EngineWorld,
    request: &UiLayoutRequest,
    projections: &crate::UiWorldProjections,
    cache: &'c mut UiLayoutCache,
) -> Result<&'c UiLayoutReport, String> {
    cache.resolve_world_projected(world, request, projections)
}

fn resolve_from_source_projected(
    source: UiSource<'_>,
    request: &UiLayoutRequest,
    overrides: &BTreeMap<String, crate::ui_preview::UiPreviewPatch>,
    projections: &crate::UiWorldProjections,
    scratch: &mut UiLayoutScratch,
) -> Result<UiLayoutReport, String> {
    let mut bound_json = Vec::new();
    resolve_from_source_projected_with_bindings(
        source,
        request,
        overrides,
        projections,
        scratch,
        None,
        &mut bound_json,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn resolve_from_source_projected_with_bindings(
    source: UiSource<'_>,
    request: &UiLayoutRequest,
    overrides: &BTreeMap<String, crate::ui_preview::UiPreviewPatch>,
    projections: &crate::UiWorldProjections,
    scratch: &mut UiLayoutScratch,
    typed_bindings: Option<&UiTypedBindings>,
    bound_resources: &mut Vec<(String, serde_json::Value)>,
    scroll_snapshot_out: Option<&mut Option<cache::CachedScrollLayout>>,
) -> Result<UiLayoutReport, String> {
    scratch.clear();
    if projections.len() > MAX_UI_ELEMENTS
        || projections
            .values()
            .flatten()
            .flatten()
            .any(|v| !v.is_finite() || v.abs() > 1_000_000.)
    {
        return Err("World UI projections exceed bounded normalized coordinates".into());
    }
    let grid = crate::ui_grid::read(source)?
        .map(|grid| grid.resolve(request.viewport, request.device.as_ref()))
        .transpose()?;
    let effective_request = if let Some(grid) = &grid {
        let mut adjusted = request.clone();
        adjusted.viewport = grid.viewport;
        Cow::Owned(adjusted)
    } else {
        Cow::Borrowed(request)
    };
    let request = effective_request.as_ref();
    request.validate()?;
    let ui_ids = source.ui_ids();
    let mut tree = Tree::read_preview(
        source,
        &ui_ids,
        overrides,
        scratch,
        typed_bindings,
        bound_resources,
    )?;
    if grid.is_some() {
        validate_grid_tree(&tree)?;
    }
    for id in request.scroll.keys() {
        if tree
            .node_index(id.as_str())
            .is_none_or(|idx| tree.nodes[idx].layout.overflow != UiOverflow::Scroll)
        {
            return Err(format!(
                "UI scroll request {id} requires a scroll container and finite bounded offsets"
            ));
        }
    }
    let mut boxes: Vec<Option<Geometry>> = vec![None; tree.nodes.len()];
    for &idx in &tree.roots {
        let node = &tree.nodes[idx];
        let mut rect = if node.has_layout {
            let root_width = dimension(node, 0, request.viewport[0], false);
            let size = [
                root_width,
                height_at_width(&tree, node, request.viewport[1], root_width, false, scratch)?,
            ];
            if node.popup.is_some() {
                // Popup placement owns position. Legacy fit_viewport must not
                // shrink it: oversized subtrees retain size and viewport clip.
                [0., 0., size[0], size[1]]
            } else {
                crate::ui::anchored_rect(&node.ui, request.viewport, size)
            }
        } else {
            layout_ui(&node.ui, request.viewport)?
        };
        if let Some(anchor) = &node.world_anchor {
            let point = projections
                .get(node.id)
                .copied()
                .flatten()
                .unwrap_or([0.; 2]);
            rect[0] = point[0] * request.viewport[0] + node.ui.rect[0] - anchor.pivot[0] * rect[2];
            rect[1] = point[1] * request.viewport[1] + node.ui.rect[1] - anchor.pivot[1] * rect[3];
        }
        geometry(&tree, idx, rect, &mut boxes, scratch)?;
    }
    scratch.regular_roots.clear();
    scratch.popup_roots.clear();
    for (root_idx, &node_idx) in tree.roots.iter().enumerate() {
        if tree.nodes[node_idx].popup.is_none() {
            scratch.regular_roots.push(root_idx);
        } else {
            scratch.popup_roots.push(root_idx);
        }
    }
    let mut resolver = Resolver {
        tree: &mut tree,
        geometry: &mut boxes,
        request,
        report: UiLayoutReport {
            grid,
            popup_hover_surfaces: BTreeMap::new(),
            popups: BTreeMap::new(),
            routing: crate::UiFocusRouting::default(),
            viewport: request.viewport,
            elements: BTreeMap::new(),
            focus_order: Vec::new(),
            diagnostics: Vec::new(),
        },
    };
    scratch.face_chain.clear();
    for &root_idx in &scratch.regular_roots {
        let node_idx = resolver.tree.roots[root_idx];
        let node = &resolver.tree.nodes[node_idx];
        let ancestor_visible =
            node.world_anchor.is_none() || projections.get(node.id).is_some_and(Option::is_some);
        resolver.resolve(
            node_idx,
            [0.; 2],
            [0., 0., request.viewport[0], request.viewport[1]],
            ancestor_visible,
            &mut scratch.face_chain,
        );
    }
    // Popup roots have logical parents but no flow/measurement edges. Resolve
    // their anchor first, then rebuild only their detached subtree at its shared
    // placed rectangle. Local overflow clips remain; ancestor clips do not.
    let Resolver { report, .. } = resolver;
    for idx in 0..scratch.popup_roots.len() {
        let node_idx = tree.roots[scratch.popup_roots[idx]];
        let node = &tree.nodes[node_idx];
        let popup = node.popup.as_ref().unwrap();
        let anchor = &report.elements[&popup.anchor];
        let box_rect = boxes[node_idx].as_ref().expect("popup box").rect;
        let size = [box_rect[2], box_rect[3]];
        let rect = crate::ui_popup::placed_rect(
            popup,
            anchor.rect,
            size,
            [node.ui.rect[0], node.ui.rect[1]],
            request.viewport,
        );
        geometry(&tree, node_idx, rect, &mut boxes, scratch)?;
    }
    let mut resolver = Resolver {
        tree: &mut tree,
        geometry: &mut boxes,
        request,
        report,
    };
    for &root_idx in &scratch.popup_roots {
        let node_idx = resolver.tree.roots[root_idx];
        let popup = resolver.tree.nodes[node_idx].popup.as_ref().unwrap();
        let anchor = &resolver.report.elements[&popup.anchor];
        let anchor_idx = resolver.tree.id_to_index[popup.anchor.as_str()];
        let enabled = !anchor.visual.as_ref().is_some_and(|v| v.disabled)
            && !resolver.tree.nodes[anchor_idx]
                .widget
                .as_ref()
                .is_some_and(|v| v.disabled)
            && !source
                .component::<crate::UiDragSource>(&popup.anchor, crate::UI_DRAG_SOURCE)?
                .is_some_and(|v| v.disabled);
        let visible = anchor.visible && enabled;
        let mut popup_chain =
            resolver.ancestor_face_chain(resolver.tree.nodes[node_idx].layout.parent.as_deref());
        resolver.resolve(
            node_idx,
            [0.; 2],
            [0., 0., request.viewport[0], request.viewport[1]],
            visible,
            &mut popup_chain,
        );
    }
    // Modal-covered controls remain painted, but cannot compete for activation.
    // Diagnose overlap only after shared routing has resolved that eligibility.
    crate::ui_mask::apply(source, &mut resolver.report)?;
    crate::ui_viewport::apply(source, &mut resolver.report)?;
    crate::ui_focus::apply(source, &ui_ids, &mut resolver.report)?;
    let overlaps = {
        let active: Vec<(&str, [f32; 4])> = resolver
            .report
            .elements
            .iter()
            .filter(|(_, element)| element.interactive)
            .map(|(id, element)| (id.as_str(), element.clip))
            .collect();
        let mut found = Vec::new();
        for (index, (a, a_rect)) in active.iter().enumerate() {
            for (b, b_rect) in &active[index + 1..] {
                let overlap = intersection(*a_rect, *b_rect);
                if overlap[2] > 0. && overlap[3] > 0. {
                    found.push(((*a).to_owned(), (*b).to_owned()));
                }
            }
        }
        found
    };
    for (a, b) in &overlaps {
        resolver.diagnostic(
            "ui_interactive_overlap",
            a,
            Some(b),
            "Visible interactive rectangles overlap; check z-order and hit routing",
        );
    }
    let Resolver { mut report, .. } = resolver;
    crate::ui_drag::apply(source, &mut report)?;
    for &root_idx in &scratch.popup_roots {
        let node_idx = tree.roots[root_idx];
        let id = tree.nodes[node_idx].id;
        let popup = tree.nodes[node_idx].popup.as_ref().unwrap();
        let mut members = Vec::new();
        fn collect(tree: &Tree<'_>, idx: usize, members: &mut Vec<String>) {
            members.push(tree.nodes[idx].id.to_owned());
            for &child in &tree.nodes[idx].children {
                collect(tree, child, members);
            }
        }
        collect(&tree, node_idx, &mut members);
        let mut trigger_members = Vec::new();
        let anchor_idx = tree.id_to_index[popup.anchor.as_str()];
        collect(&tree, anchor_idx, &mut trigger_members);
        trigger_members.retain(|member| {
            report.routing.eligible_controls.contains(member) && report.elements[member].visible
        });
        let allowed = crate::ui_focus::eligible(source, &popup.anchor, &report.routing)?;
        let available = allowed && report.elements[id].visible;
        let visible_members = members
            .iter()
            .filter(|member| allowed && report.elements[*member].visible)
            .cloned()
            .collect();
        for member in &members {
            if !allowed || popup.mode == crate::UiPopupMode::Tooltip {
                let element = report.elements.get_mut(member).unwrap();
                element.visible = false;
                element.interactive = false;
                report.focus_order.retain(|id| id != member);
                report.routing.eligible_controls.retain(|id| id != member);
                report.routing.restorable_controls.retain(|id| id != member);
            }
        }
        let generation = |id: &str| match source {
            UiSource::Scene(_) => 0,
            UiSource::World(world) => world.entity_lifetime(id).map_or(0, |v| v.generation),
        };
        report.popups.insert(
            id.to_owned(),
            crate::UiPopupReport {
                declaration: popup.clone(),
                generation: generation(id),
                anchor_generation: generation(&popup.anchor),
                available,
                trigger_members,
                members,
                visible_members,
            },
        );
    }
    if !report.popups.is_empty() {
        let triggers: BTreeSet<_> = report
            .popups
            .values()
            .flat_map(|popup| popup.trigger_members.iter())
            .collect();
        let tooltip_members: BTreeSet<_> = report
            .popups
            .values()
            .filter(|popup| popup.declaration.mode == crate::UiPopupMode::Tooltip)
            .flat_map(|popup| popup.members.iter())
            .collect();
        report.popup_hover_surfaces = report
            .elements
            .iter()
            .filter(|(id, element)| {
                element.visible
                    && report.routing.eligible_controls.contains(id)
                    && (element.interactive || triggers.contains(id))
                    && !tooltip_members.contains(id)
            })
            .map(|(id, element)| {
                (
                    id.clone(),
                    crate::UiPopupHoverSurface {
                        clip: element.clip,
                        clip_masks: element.clip_masks.clone(),
                        z_index: element.z_index,
                    },
                )
            })
            .collect();
    }
    let bitmap_glyphs = report
        .elements
        .values()
        .filter_map(|e| e.text.as_ref().and_then(|t| t.bitmap.as_ref()))
        .map(|b| b.glyphs.len())
        .sum::<usize>();
    if bitmap_glyphs > 8192 {
        return Err("UI bitmap labels exceed 8192 output glyphs per report".into());
    }
    let mut collection_glyphs = 0usize;
    for (id, resolved) in &mut report.elements {
        let node = &tree.nodes[tree.id_to_index[id.as_str()]];
        if let (
            Some(UiWidget {
                control: crate::UiWidgetKind::Collection { collection },
                ..
            }),
            Some(UiWidgetState {
                value: crate::UiValue::Collection(value),
                ..
            }),
        ) = (node.widget.as_deref(), resolved.widget.as_ref())
        {
            let mut view = collection.view(value, [resolved.rect[2], resolved.rect[3]])?;
            crate::ui_collection_presentation::present(source, id, collection, &mut view)?;
            for part in view
                .cells
                .iter()
                .flat_map(|c| {
                    c.presentation
                        .iter()
                        .chain(c.buttons.iter().filter_map(|b| b.presentation.as_ref()))
                })
                .flat_map(|p| &p.texts)
            {
                collection_glyphs += part.text.shaped.as_ref().map_or_else(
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
            if collection_glyphs > 32768 {
                return Err("UI collections exceed 32768 visible glyphs".into());
            }
            resolved.collection = Some(view);
        }
    }
    if let Some(out) = scroll_snapshot_out {
        let has_masks =
            matches!(source, UiSource::World(w) if w.has_component_type::<crate::UiMask>());
        let scroll_eligible = report.grid.is_none()
            && report.popups.is_empty()
            && scratch.popup_roots.is_empty()
            && matches!(source, UiSource::World(w)
                if !w.has_component_type::<crate::UiFocusScope>()
                    && !w.has_component_type::<crate::UiViewport>()
                    && !w.has_component_type::<crate::UiDragSource>()
                    && !w.has_component_type::<crate::UiDropTarget>())
            && report
                .elements
                .values()
                .all(|e| e.collection.is_none() && e.viewport.is_none());
        if scroll_eligible {
            let mut node_has_mask = Vec::new();
            if has_masks && let UiSource::World(w) = source {
                node_has_mask.reserve(tree.nodes.len());
                for node in &tree.nodes {
                    node_has_mask.push(w.get::<crate::UiMask>(node.id).is_some());
                }
            }
            let mut scrollable_ids = HashMap::new();
            let mut cached_nodes = Vec::with_capacity(tree.nodes.len());
            for (idx, node) in tree.nodes.iter().enumerate() {
                let mut mask_owners = Vec::new();
                if has_masks {
                    let mut cur = Some(idx);
                    while let Some(owner) = cur {
                        if node_has_mask[owner] {
                            mask_owners.push(owner);
                        }
                        cur = tree.nodes[owner]
                            .layout
                            .parent
                            .as_deref()
                            .and_then(|p| tree.id_to_index.get(p).copied());
                    }
                    mask_owners.reverse();
                }
                let geom = boxes[idx].as_ref().expect("box");
                let resolved_el = &report.elements[node.id];
                let scrollable = node.layout.overflow == UiOverflow::Scroll;
                if scrollable {
                    scrollable_ids.insert(node.id.to_owned(), idx);
                }
                let actionable = node.ui.kind == UiKind::Button && node.ui.action.is_some();
                let widget_active = node.widget.as_ref().is_some_and(|widget| {
                    !widget.disabled
                        && (!widget.read_only
                            || matches!(widget.control, crate::UiWidgetKind::TextEntry { .. }))
                });
                let visual_disabled = resolved_el.visual.as_ref().is_some_and(|v| v.disabled);
                let can_be_interactive = !visual_disabled
                    && (actionable
                        || node.control.is_some()
                        || widget_active
                        || node.drag_source_enabled);
                let can_be_focusable = can_be_interactive
                    && (actionable
                        || widget_active
                        || node.drag_source_enabled
                        || matches!(node.control.as_deref(), Some(UiControl::Hold { .. })));
                let root_ancestor_visible = node.world_anchor.is_none()
                    || projections.get(node.id).is_some_and(Option::is_some);
                let base_rect = translated(geom.rect, [-node.motion[0], -node.motion[1]]);
                let base_inner = translated(geom.inner, [-node.motion[0], -node.motion[1]]);
                let unshifted_scroll_text = if scrollable {
                    resolved_el.text.as_ref().map(|t| {
                        let mut unshifted = t.clone();
                        let s = resolved_el.scroll;
                        if let Some(bitmap) = &mut unshifted.bitmap {
                            for glyph in &mut bitmap.glyphs {
                                glyph.position[0] += s[0];
                                glyph.position[1] += s[1];
                            }
                        }
                        if let Some(shaped) = &mut unshifted.shaped {
                            for glyph in &mut shaped.glyphs {
                                glyph.position[0] += s[0];
                                glyph.position[1] += s[1];
                            }
                            for decoration in &mut shaped.decorations {
                                decoration.rect[0] += s[0];
                                decoration.rect[1] += s[1];
                            }
                        }
                        for fragment in &mut unshifted.fragments {
                            fragment.position[0] += s[0];
                            fragment.position[1] += s[1];
                        }
                        unshifted
                    })
                } else {
                    None
                };
                cached_nodes.push(cache::CachedScrollNode {
                    id: node.id.to_owned(),
                    children: node.children.clone(),
                    base_rect,
                    base_inner,
                    scroll_max: resolved_el.scroll_max,
                    scrollable,
                    overflow_visible: node.layout.overflow == UiOverflow::Visible,
                    node_visible: node.visible,
                    root_ancestor_visible,
                    can_be_interactive,
                    can_be_focusable,
                    has_paint_clip: resolved_el.paint_clip.is_some(),
                    geometry_overflows: geom.overflows,
                    unshifted_scroll_text,
                    mask_owners,
                });
            }
            *out = Some(cache::CachedScrollLayout {
                viewport: request.viewport,
                roots: tree.roots.clone(),
                nodes: cached_nodes,
                scrollable_ids,
                interactive_scratch: Vec::new(),
            });
        } else {
            *out = None;
        }
    }
    Ok(report)
}

fn length_schema() -> serde_json::Value {
    json!({"type":"object_or_null","default":null,"fields":{
        "kind":{"type":"string","enum":["auto","px","percent","fill"]},
        "value":{"type":"number","description":"auto value0 measures text and children, px0..32768, percent0..100, fill weight0.0001..1000000"}
    }})
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<UiLayout>(UI_LAYOUT,json!({
        "requires":[UI],"entity_references":["/parent"],
        "description":"Presentation-only CSS-pixel tree. Roots use UI anchor/offsets; overlay children anchor inside padded parent. Row/column use stable(order,UUID) flow and rect x/y relative offsets. Intrinsic sizing measures text and children; circular auto/percent/fill/stretch dependencies are rejected. Grid uses fractional columns; row/column can wrap. Hidden elements retain layout space.",
        "limits":{"elements":MAX_UI_ELEMENTS,"depth":MAX_UI_DEPTH,"diagnostics":MAX_UI_DIAGNOSTICS},
        "fields":{
            "wrap":{"type":"boolean","default":false},
            "columns":{"type":"number_array","description":"1..32 positive fractional grid column widths","default":[1]},
            "parent":{"type":"string_or_null","format":"uuid","default":null},
            "order":{"type":"integer","default":0},
            "direction":{"type":"string","enum":["overlay","row","column","grid"],"default":"overlay"},
            "width":length_schema(),"height":length_schema(),
            "min_size":{"type":"number_array","length":2,"minimum":0,"maximum":32768,"default":[0,0]},
            "max_size":{"type":"number_array","length":2,"minimum":0,"maximum":32768,"default":[32768,32768]},
            "padding":{"type":"number_array","length":4,"minimum":0,"maximum":32768,"default":[0,0,0,0]},
            "gap":{"type":"number","minimum":0,"maximum":32768,"default":0},
            "align":{"type":"string","enum":["start","center","end","stretch"],"default":"start"},
            "justify":{"type":"string","enum":["start","center","end","space_between"],"default":"start"},
            "overflow":{"type":"string","enum":["visible","clip","scroll"],"default":"visible"}
        }
    }),validate_ui_layout)?;
    builder.enable_runtime_component_validation::<UiLayout>(UI_LAYOUT, layout_wire_eligible)?;
    builder.enable_runtime_component_hash::<UiLayout>(UI_LAYOUT)?;
    builder
        .model_registry_mut()
        .register_context_scene_validator("engine.ui_layout.scene@1", |context| {
            let validate = || {
                with_thread_scratch(|scratch| {
                    let tree = Tree::read(UiReadSource::validation(context), scratch)?;
                    if context.has_component(crate::UI_GRID)
                        && crate::ui_grid::read(UiSource::Scene(context.scene()))?.is_some()
                    {
                        validate_grid_tree(&tree)?;
                    }
                    Ok::<_, String>(())
                })
            };
            match validate() {
                Ok(_) => Vec::new(),
                Err(message) => vec![Diagnostic::new("ui_layout_tree", "/entities", message)],
            }
        })?;
    Ok(())
}

fn validate_grid_tree(tree: &Tree<'_>) -> Result<(), String> {
    for node in &tree.nodes {
        let id = node.id;
        let check = |field: &str, values: &[f32]| -> Result<(), String> {
            if values.iter().any(|v| v.fract() != 0.) {
                Err(format!(
                    "UI grid {id} field {field} requires integer UI pixels"
                ))
            } else {
                Ok(())
            }
        };
        check("rect", &node.ui.rect)?;
        check("padding", &node.layout.padding)?;
        check("gap", &[node.layout.gap])?;
        check("min_size", &node.layout.min_size)?;
        check("max_size", &node.layout.max_size)?;
        // Motion is a sampled translation, not a layout length. Tween samples
        // and their saved checkpoints may be fractional; edges snap afterwards.
        for (name, length) in [("width", node.layout.width), ("height", node.layout.height)] {
            if let Some(length) = length
                && length.kind == UiLengthKind::Px
            {
                check(name, &[length.value])?;
            }
        }
        if let Some(text) = &node.text {
            check("letter_spacing", &[text.letter_spacing])?;
        }
        if let Some(visual) = &node.visual {
            for paint in visual.paints() {
                if let Some(v) = paint.face_offset {
                    check("face_offset", &v)?;
                }
                if let Some(v) = paint.face_inset {
                    check("face_inset", &v)?;
                }
            }
        }
        if let Some(widget) = &node.widget
            && let crate::UiWidgetKind::Collection { collection } = &widget.control
        {
            check("row_height", &[collection.row_height])?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "ui_layout_tests.rs"]
mod tests;
