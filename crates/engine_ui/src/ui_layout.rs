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

mod tree;
use tree::{Node, Tree};

#[path = "ui_layout_geometry.rs"]
mod geometry;
use geometry::{
    Geometry, dimension, geometry, height_at_width, intersection, measure_text_metrics, translated,
};

mod resolve;
use resolve::{ResolveBindings, resolve_from_source_projected_with_bindings};
pub use resolve::{
    resolve_ui_layout, resolve_ui_layout_with_scratch, resolve_world_ui_layout,
    resolve_world_ui_layout_cached, resolve_world_ui_layout_projected,
    resolve_world_ui_layout_projected_cached, resolve_world_ui_layout_with_scratch,
    resolve_world_ui_preview, resolve_world_ui_preview_projected,
};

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
    builder
        .model_registry_mut()
        .declare_builtin_scene_validator_watch(
            "engine.ui_layout.scene@1",
            &[UI, UI_STATE, UI_LAYOUT, UI_TEXT],
            &[
                (&[crate::UI_STYLE], &[crate::UI_STYLE, crate::UI_THEME]),
                (&[crate::UI_WORLD_ANCHOR], &[crate::UI_WORLD_ANCHOR]),
                (&[crate::UI_POPUP], &[crate::UI_POPUP]),
                (&[crate::UI_PROGRESS], &[crate::UI_PROGRESS]),
                (&[crate::UI_IMAGE], &[crate::UI_IMAGE]),
                (
                    &[crate::UI_WIDGET],
                    &[crate::UI_WIDGET, crate::UI_WIDGET_STATE],
                ),
                (&[crate::UI_WIDGET_STATE], &[crate::UI_WIDGET_STATE]),
                (&[crate::UI_CONTROL], &[crate::UI_CONTROL]),
                (&[crate::UI_DRAG_SOURCE], &[crate::UI_DRAG_SOURCE]),
                (&[crate::UI_MOTION], &[crate::UI_MOTION]),
                (
                    &[crate::UI_LOCALIZED],
                    &[
                        crate::UI_LOCALIZED,
                        crate::UI_LOCALE,
                        crate::UI_LOCALE_STATE,
                    ],
                ),
                (&[crate::UI_MASK], &[crate::UI_MASK]),
                (
                    &[crate::UI_VIEWPORT],
                    &[crate::UI_VIEWPORT, "engine.render_pipeline@1"],
                ),
                (&[crate::UI_GRID], &[crate::UI_GRID]),
                (&[crate::UI_BITMAP_FONT], &[crate::UI_BITMAP_FONT]),
                (&[crate::UI_FONT], &[crate::UI_FONT]),
            ],
            false,
            false,
        )?;
    builder.register_scene_validator_live_guard(
        "engine.ui_layout.scene@1",
        &[UI_STATE, crate::UI_MOTION],
        |world, handle| {
            if world.has_component_type::<crate::UiGrid>() {
                return false;
            }
            let Some(view) = world.entity_view_by_handle(handle) else {
                return false;
            };
            view.get::<UiText>().is_none_or(|t| t.shaping.is_none())
        },
    )?;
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
