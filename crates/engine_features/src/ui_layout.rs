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
    pub visual_preview: Option<crate::visual_preview::UiPreviewPatch>,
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

struct Node<'a> {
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
    children: Vec<String>,
    text: Option<Cow<'a, UiText>>,
    plain_text: String,
    font: Option<(String, std::sync::Arc<Vec<u8>>)>,
    intrinsic: [f32; 2],
}
struct Tree<'a> {
    nodes: BTreeMap<String, Node<'a>>,
    roots: Vec<String>,
    heights: RefCell<HashMap<(usize, u32), f32>>,
}
impl<'a> Tree<'a> {
    fn read<'scene: 'a>(source: impl Into<UiReadSource<'a, 'scene>>) -> Result<Self, String> {
        let source = source.into();
        Self::read_preview(source, &source.ui_ids(), &BTreeMap::new())
    }
    fn read_preview<'scene: 'a>(
        source: impl Into<UiReadSource<'a, 'scene>>,
        ui_ids: &[&'a str],
        overrides: &BTreeMap<String, crate::visual_preview::UiPreviewPatch>,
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
        let mut nodes = BTreeMap::new();
        #[cfg(feature = "text-shaping")]
        let mut fonts = BTreeMap::new();
        let mut themes = crate::ui_visual::UiThemes::new();
        let mut bitmap_fonts: BTreeMap<String, Rc<PreparedBitmapFont<'a>>> = BTreeMap::new();
        let mut bound_resources = BTreeMap::<String, serde_json::Value>::new();
        let mut image_sizes = BTreeMap::new();
        let mut image_bytes = 0u64;
        #[cfg(feature = "text-shaping")]
        let mut shaped_labels = 0;
        #[cfg(feature = "text-shaping")]
        let mut shaped_bytes = 0;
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
                crate::ui_progress::resolve(source.ui_source(), id)?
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
                    if let Some(size) = image_sizes.insert(texture.to_owned(), img_size) {
                        if size != img_size {
                            return Err("Conflicting UI image dimensions".into());
                        }
                    } else {
                        image_bytes += u64::from(img_size[0]) * u64::from(img_size[1]) * 4;
                    }
                }
                if image_sizes.len() > 128 || image_bytes > 32 * 1024 * 1024 {
                    return Err("UI images exceed 128 textures or 32 MiB decoded pixels".into());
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
                        if let Some(size) = image_sizes.insert(texture.to_owned(), img_size) {
                            if size != img_size {
                                return Err("Conflicting UI image dimensions".into());
                            }
                        } else {
                            image_bytes += u64::from(img_size[0]) * u64::from(img_size[1]) * 4;
                        }
                    }
                }
                if image_sizes.len() > 128 || image_bytes > 32 * 1024 * 1024 {
                    return Err("UI images exceed 128 textures or 32 MiB decoded pixels".into());
                }
            }
            if let Some(widget_ref) = widget.as_ref()
                && let crate::UiWidgetKind::Collection { collection } = &widget_ref.control
            {
                collection.validate()?;
                for (texture, size) in collection.image_declarations()? {
                    if let Some(prior) = image_sizes.insert(texture, size) {
                        if prior != size {
                            return Err("Conflicting UI image dimensions".into());
                        }
                    } else {
                        image_bytes += u64::from(size[0]) * u64::from(size[1]) * 4;
                    }
                }
                if image_sizes.len() > 128 || image_bytes > 32 * 1024 * 1024 {
                    return Err("UI images exceed 128 textures or 32 MiB decoded pixels".into());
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
            let mut plain_text = localization.as_ref().map_or_else(
                || {
                    state
                        .as_ref()
                        .map_or_else(|| ui.text.clone(), |state| state.text.clone())
                },
                |report| report.text.clone(),
            );
            if let Some(text) = preview.and_then(|p| p.text.as_ref()) {
                plain_text.clone_from(text);
            }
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
                            if !bound_resources.contains_key(&binding.resource) {
                                let json = world.resource_json(&binding.resource)?;
                                bound_resources.insert(binding.resource.clone(), json);
                            }
                            let resource = bound_resources.get(&binding.resource);
                            span.text = crate::ui::resolve_ui_binding(&binding, resource)?;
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
                    if !bitmap_fonts.contains_key(&b.font) {
                        let prepared = PreparedBitmapFont::read(source, &b.font)?;
                        bitmap_fonts.insert(b.font.clone(), Rc::new(prepared));
                    }
                    Some(bitmap_fonts[&b.font].clone())
                }
                None => None,
            };
            if let Some(font) = bitmap_font.as_deref().map(PreparedBitmapFont::font) {
                if let Some(size) = image_sizes.insert(font.texture.clone(), font.size) {
                    if size != font.size {
                        return Err("Conflicting bitmap atlas dimensions".into());
                    }
                } else {
                    image_bytes += u64::from(font.size[0]) * u64::from(font.size[1]) * 4;
                }
                if image_sizes.len() > 128 || image_bytes > 32 * 1024 * 1024 {
                    return Err("UI images exceed 128 textures or 32 MiB decoded pixels".into());
                }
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

                if !fonts.contains_key(&options.font) {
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
                    fonts.insert(
                        options.font.clone(),
                        (packet.sha256.clone(), crate::decode_font(&packet)?),
                    );
                }
                Some(fonts[&options.font].clone())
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
            nodes.insert(
                id.to_string(),
                Node {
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
                },
            );
        }
        // Each chain is bounded to 32 ancestors. Borrow their IDs and reuse the
        // scratch space across nodes, preserving the first invalid path.
        let mut ancestors = Vec::new();
        for id in nodes.keys() {
            ancestors.clear();
            let mut next = Some(id.as_str());
            while let Some(current) = next {
                if ancestors.contains(&current) {
                    return Err(format!("UI parent cycle at {current}"));
                }
                if ancestors.len() == MAX_UI_DEPTH {
                    return Err(format!("UI ancestry for {id} exceeds32 levels"));
                }
                ancestors.push(current);
                let node = nodes.get(current).ok_or_else(|| {
                    format!(
                        "UI parent {current} referenced by {id} is missing or has no UI element"
                    )
                })?;
                next = node.layout.parent.as_deref();
            }
        }
        // Sorting the edges once leaves each parent's children and the render
        // roots in the same (layout order, entity ID) order.
        let mut edges = nodes
            .iter()
            .map(|(id, node)| {
                let parent = if node.popup.is_some() {
                    None
                } else {
                    node.layout.parent.clone()
                };
                (node.layout.order, id.clone(), parent)
            })
            .collect::<Vec<_>>();
        edges.sort_unstable_by(|(a_order, a_id, _), (b_order, b_id, _)| {
            (a_order, a_id).cmp(&(b_order, b_id))
        });
        let mut roots = Vec::new();
        for (_, id, parent) in edges {
            if let Some(parent) = parent {
                nodes.get_mut(&parent).unwrap().children.push(id);
            } else {
                roots.push(id);
            }
        }
        let mut tree = Self {
            nodes,
            roots,
            heights: RefCell::new(HashMap::new()),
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
        fn visit(tree: &mut Tree<'_>, id: &str) -> Result<(), String> {
            let children = std::mem::take(&mut tree.nodes.get_mut(id).unwrap().children);
            let result = (|| -> Result<(), String> {
                for child in &children {
                    visit(tree, child)?;
                }
                let node = &tree.nodes[id];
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
                    for child_id in &children {
                        let child = &tree.nodes[child_id];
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
                        for child_id in &children {
                            let child = &tree.nodes[child_id];
                            let width = dimension(child, 0, 0., false);
                            extent = extent.max(cursor + child.ui.rect[0] + width);
                            cursor += width + node.layout.gap;
                        }
                        extent
                    }
                    UiDirection::Grid if !children.is_empty() => {
                        let columns = node.layout.columns.len();
                        let mut unit: f32 = 0.;
                        for (i, child_id) in children.iter().enumerate() {
                            let child = &tree.nodes[child_id];
                            let width = dimension(child, 0, 0., false) + child.ui.rect[0].max(0.);
                            unit = unit.max(width / node.layout.columns[i % columns]);
                        }
                        unit * node.layout.columns.iter().sum::<f32>()
                            + node.layout.gap * columns.saturating_sub(1) as f32
                    }
                    _ => {
                        let mut extent: f32 = 0.;
                        for child_id in &children {
                            let child = &tree.nodes[child_id];
                            let width = dimension(child, 0, 0., false) + child.ui.rect[0].max(0.);
                            extent = extent.max(width);
                        }
                        extent
                    }
                };
                content[0] = content[0].max(natural_width);
                tree.nodes.get_mut(id).unwrap().intrinsic = content;
                Ok(())
            })();
            tree.nodes.get_mut(id).unwrap().children = children;
            result
        }
        let roots = std::mem::take(&mut self.roots);
        let mut result = Ok(());
        for id in &roots {
            if let Err(err) = visit(self, id) {
                result = Err(err);
                break;
            }
        }
        self.roots = roots;
        result
    }
}

#[derive(Clone)]
struct Geometry {
    text: Option<UiTextReport>,
    rect: [f32; 4],
    inner: [f32; 4],
    content_size: [f32; 2],
    overflows: bool,
}
fn inner_rect(rect: [f32; 4], padding: [f32; 4]) -> [f32; 4] {
    let [top, right, bottom, left] = padding;
    [
        rect[0] + left,
        rect[1] + top,
        (rect[2] - left - right).max(0.),
        (rect[3] - top - bottom).max(0.),
    ]
}
fn dimension(node: &Node, axis: usize, available: f32, stretch: bool) -> f32 {
    let length = [node.layout.width, node.layout.height][axis];
    let value = match length {
        Some(UiLength {
            kind: UiLengthKind::Auto,
            ..
        }) => {
            node.intrinsic[axis]
                + if axis == 0 {
                    node.layout.padding[1] + node.layout.padding[3]
                } else {
                    node.layout.padding[0] + node.layout.padding[2]
                }
        }
        Some(UiLength {
            kind: UiLengthKind::Px,
            value,
        }) => value,
        Some(UiLength {
            kind: UiLengthKind::Percent,
            value,
        }) => available * (value / 100.),
        Some(UiLength {
            kind: UiLengthKind::Fill,
            ..
        }) => available,
        None if stretch => available,
        None => node.ui.rect[axis + 2],
    };
    value.clamp(node.layout.min_size[axis], node.layout.max_size[axis])
}

/// Weighted allocation with min/max freezing. Fixed/percentage children never
/// shrink implicitly; unsatisfied minimums produce honest overflow diagnostics.
fn flow_sizes(
    tree: &Tree,
    children: &[String],
    axis: usize,
    available: f32,
    cross_available: f32,
    stretch: bool,
    gap: f32,
) -> Result<Vec<f32>, String> {
    let mut sizes = vec![0.; children.len()];
    let mut free = Vec::new();
    let mut remaining = available - gap * children.len().saturating_sub(1) as f32;
    for (index, id) in children.iter().enumerate() {
        let node = &tree.nodes[id];
        if let Some(UiLength {
            kind: UiLengthKind::Fill,
            value,
        }) = [node.layout.width, node.layout.height][axis]
        {
            free.push((index, value));
        } else {
            sizes[index] = if axis == 1 {
                height_at_width(
                    tree,
                    node,
                    available,
                    dimension(node, 0, cross_available, stretch),
                    false,
                )?
            } else {
                dimension(node, axis, available, false)
            };
            remaining -= sizes[index];
        }
    }
    while !free.is_empty() {
        let total_weight: f32 = free.iter().map(|(_, weight)| *weight).sum();
        let allocations = free
            .iter()
            .map(|(index, weight)| {
                let proposed = remaining.max(0.) * (*weight / total_weight);
                let node = &tree.nodes[&children[*index]];
                let clamped =
                    proposed.clamp(node.layout.min_size[axis], node.layout.max_size[axis]);
                (*index, proposed, clamped)
            })
            .collect::<Vec<_>>();
        let clamped_total: f32 = allocations.iter().map(|(_, _, clamped)| *clamped).sum();
        // Freeze only constraints that move the total toward the available
        // size. Freezing lower and upper violations together can manufacture
        // overflow even when a feasible allocation exists (max40 + min80 in100).
        let freeze_minimums = clamped_total > remaining;
        let mut frozen = BTreeSet::new();
        for (index, proposed, clamped) in &allocations {
            if (freeze_minimums && clamped > proposed) || (!freeze_minimums && clamped < proposed) {
                sizes[*index] = *clamped;
                remaining -= *clamped;
                frozen.insert(*index);
            }
        }
        if frozen.is_empty() {
            for (index, _, clamped) in allocations {
                sizes[index] = clamped;
            }
            break;
        }
        free.retain(|(index, _)| !frozen.contains(index));
    }
    Ok(sizes)
}

fn measure_text(
    text: &UiText,
    plain: &str,
    size: f32,
    color: [f32; 4],
    width: f32,
    font: Option<&(String, std::sync::Arc<Vec<u8>>)>,
    bitmap_font: Option<&PreparedBitmapFont<'_>>,
) -> Result<crate::UiTextReport, String> {
    if let Some(bitmap) = bitmap_font {
        bitmap.measure_size(text, plain, color, width)
    } else if let Some((_hash, _bytes)) = font {
        #[cfg(feature = "text-shaping")]
        {
            let face = rustybuzz::Face::from_slice(_bytes, 0).ok_or("Invalid shaping font")?;
            crate::ui_shaping::measure_shaped_with_face(
                text, plain, size, color, width, &face, _hash,
            )
        }
        #[cfg(not(feature = "text-shaping"))]
        {
            Err(crate::ui_shaping::TEXT_SHAPING_DISABLED_ERROR.into())
        }
    } else {
        measure_ui_text(text, plain, size, color, width)
    }
}
// Intrinsic sizing only consumes dimensions. Shaped/bitmap text retains its
// full measurement path; only bundled scalar text has a dimensions-only path.
fn measure_text_metrics(
    text: &UiText,
    plain: &str,
    size: f32,
    color: [f32; 4],
    width: f32,
    font: Option<&(String, std::sync::Arc<Vec<u8>>)>,
    bitmap_font: Option<&PreparedBitmapFont<'_>>,
) -> Result<crate::ui_text::UiTextMetrics, String> {
    if bitmap_font.is_some() || font.is_some() {
        measure_text(text, plain, size, color, width, font, bitmap_font).map(|report| {
            crate::ui_text::UiTextMetrics {
                size: report.size,
                unwrapped_width: report.unwrapped_width,
            }
        })
    } else {
        crate::ui_text::measure_ui_text_metrics(text, plain, size, color, width)
    }
}

fn height_at_width(
    tree: &Tree,
    node: &Node,
    available: f32,
    width: f32,
    stretch: bool,
) -> Result<f32, String> {
    if node
        .layout
        .height
        .is_some_and(|length| length.kind == UiLengthKind::Auto)
    {
        // Auto height is independent of the offered height. Memoization bounds
        // repeated flow basis/allocation queries across deep nested containers.
        let key = (node.memo_index, width.to_bits());
        let height = if let Some(&height) = tree.heights.borrow().get(&key) {
            height
        } else {
            let inner_width =
                (width - node.layout.padding[1] - node.layout.padding[3]).clamp(0., MAX_SIZE);
            let text_height = node
                .text
                .as_ref()
                .map(|text| {
                    measure_text_metrics(
                        text,
                        &node.plain_text,
                        node.ui.font_size,
                        node.ui.color,
                        inner_width,
                        node.font.as_ref(),
                        node.bitmap_font.as_deref(),
                    )
                    .map(|report| report.size[1])
                })
                .transpose()?
                .unwrap_or(0.);
            // Measurement ignores alignment/justification surplus and overlay anchors:
            // those position content after its natural size is known.
            let child_height = if node.layout.direction == UiDirection::Overlay {
                let mut height: f32 = 0.;
                for id in &node.children {
                    let child = &tree.nodes[id];
                    let child_width = dimension(child, 0, inner_width, false);
                    height = height.max(
                        height_at_width(tree, child, 0., child_width, false)?
                            + child.ui.rect[1].max(0.),
                    );
                }
                height
            } else {
                let align_override =
                    (node.layout.direction == UiDirection::Row).then_some(UiAlign::Start);
                child_rects(
                    tree,
                    node,
                    [0., 0., inner_width, 0.],
                    align_override,
                    Some(UiJustify::Start),
                )?
                .into_iter()
                .map(|(_, rect)| rect[1] + rect[3])
                .fold(0., f32::max)
            };
            let height =
                (text_height.max(child_height) + node.layout.padding[0] + node.layout.padding[2])
                    .clamp(node.layout.min_size[1], node.layout.max_size[1]);
            tree.heights.borrow_mut().insert(key, height);
            height
        };
        if stretch {
            return Ok(height
                .max(available)
                .clamp(node.layout.min_size[1], node.layout.max_size[1]));
        }
        Ok(height)
    } else {
        Ok(dimension(node, 1, available, stretch))
    }
}

fn child_rects<'node>(
    tree: &Tree,
    node: &'node Node,
    inner: [f32; 4],
    align_override: Option<UiAlign>,
    justify_override: Option<UiJustify>,
) -> Result<Vec<(&'node str, [f32; 4])>, String> {
    if node.layout.direction == UiDirection::Overlay {
        return node
            .children
            .iter()
            .map(|id| {
                let child = &tree.nodes[id];
                let width = dimension(child, 0, inner[2], false);
                let size = [width, height_at_width(tree, child, inner[3], width, false)?];
                let mut rect = crate::ui::anchored_rect(&child.ui, [inner[2], inner[3]], size);
                rect[0] += inner[0];
                rect[1] += inner[1];
                Ok((id.as_str(), rect))
            })
            .collect();
    }
    if node.layout.direction == UiDirection::Grid {
        return grid_rects(tree, node, inner);
    }
    flow_rects(tree, node, inner, align_override, justify_override)
}

fn grid_rects<'node>(
    tree: &Tree,
    node: &'node Node,
    inner: [f32; 4],
) -> Result<Vec<(&'node str, [f32; 4])>, String> {
    let columns = node.layout.columns.len();
    let available = (inner[2] - node.layout.gap * columns.saturating_sub(1) as f32).max(0.);
    let weight: f32 = node.layout.columns.iter().sum();
    let widths: Vec<f32> = node
        .layout
        .columns
        .iter()
        .map(|value| available * (*value / weight))
        .collect();
    let mut output = Vec::with_capacity(node.children.len());
    let mut y = inner[1];
    for row in node.children.chunks(columns) {
        let heights: Vec<f32> = row
            .iter()
            .enumerate()
            .map(|(column, id)| {
                let child = &tree.nodes[id];
                let width = dimension(
                    child,
                    0,
                    widths[column],
                    node.layout.align == UiAlign::Stretch,
                );
                height_at_width(tree, child, inner[3], width, false)
            })
            .collect::<Result<_, String>>()?;
        let height = heights.iter().copied().fold(0., f32::max);
        let mut x = inner[0];
        for (column, id) in row.iter().enumerate() {
            let child = &tree.nodes[id];
            let width = dimension(
                child,
                0,
                widths[column],
                node.layout.align == UiAlign::Stretch,
            );
            let offset = match node.layout.align {
                UiAlign::Center => (widths[column] - width) / 2.,
                UiAlign::End => widths[column] - width,
                _ => 0.,
            };
            output.push((
                id.as_str(),
                [
                    x + offset + child.ui.rect[0],
                    y + child.ui.rect[1],
                    width,
                    heights[column],
                ],
            ));
            x += widths[column] + node.layout.gap;
        }
        y += height + node.layout.gap;
    }
    Ok(output)
}

fn flow_rects<'node>(
    tree: &Tree,
    node: &'node Node,
    inner: [f32; 4],
    align_override: Option<UiAlign>,
    justify_override: Option<UiJustify>,
) -> Result<Vec<(&'node str, [f32; 4])>, String> {
    let align = align_override.unwrap_or(node.layout.align);
    let justify = justify_override.unwrap_or(node.layout.justify);
    let axis = usize::from(node.layout.direction == UiDirection::Column);
    let cross = 1 - axis;
    let stretch_cross = !node.layout.wrap && align == UiAlign::Stretch;
    // Wrapping partitions the already ordered child list into contiguous slices.
    // Both line grouping and rectangle placement can borrow IDs for this call.
    let mut lines = Vec::with_capacity(1);
    let mut line_start = 0;
    let mut used = 0.;
    for (index, id) in node.children.iter().enumerate() {
        let child = &tree.nodes[id];
        let basis = if [child.layout.width, child.layout.height][axis]
            .is_some_and(|l| l.kind == UiLengthKind::Fill)
        {
            child.layout.min_size[axis]
        } else if axis == 1 {
            let width = dimension(child, 0, inner[2], stretch_cross);
            height_at_width(tree, child, inner[3], width, false)?
        } else {
            dimension(child, axis, inner[axis + 2], false)
        };
        if node.layout.wrap
            && index > line_start
            && used + node.layout.gap + basis > inner[axis + 2]
        {
            lines.push(&node.children[line_start..index]);
            line_start = index;
            used = basis;
        } else {
            if index > line_start {
                used += node.layout.gap;
            }
            used += basis;
        }
    }
    lines.push(&node.children[line_start..]);
    let wrapped = node.layout.wrap;
    let mut output = Vec::with_capacity(node.children.len());
    let mut line_offset = 0.;
    for line in lines {
        let mut sizes = flow_sizes(
            tree,
            line,
            axis,
            inner[axis + 2],
            inner[cross + 2],
            stretch_cross,
            node.layout.gap,
        )?;
        if axis == 1 {
            for (index, id) in line.iter().enumerate() {
                let child = &tree.nodes[id];
                if child
                    .layout
                    .height
                    .is_some_and(|l| l.kind == UiLengthKind::Auto)
                {
                    let width = dimension(child, 0, inner[2], stretch_cross);
                    sizes[index] = height_at_width(tree, child, inner[3], width, false)?;
                }
            }
        }
        let mut cross_sizes: Vec<f32> = line
            .iter()
            .enumerate()
            .map(|(index, id)| {
                let child = &tree.nodes[id];
                if cross == 1 {
                    height_at_width(tree, child, inner[3], sizes[index], stretch_cross)
                } else {
                    Ok(dimension(child, cross, inner[cross + 2], stretch_cross))
                }
            })
            .collect::<Result<_, String>>()?;
        let line_cross = if wrapped {
            let max_cross = cross_sizes.iter().copied().fold(0., f32::max);
            if cross == 1 && align == UiAlign::Stretch {
                for (index, id) in line.iter().enumerate() {
                    let child = &tree.nodes[id];
                    let stretchable = child.layout.height.is_none()
                        || child
                            .layout
                            .height
                            .is_some_and(|l| l.kind == UiLengthKind::Auto);
                    if stretchable {
                        cross_sizes[index] = cross_sizes[index]
                            .max(max_cross)
                            .clamp(child.layout.min_size[1], child.layout.max_size[1]);
                    }
                }
            }
            max_cross
        } else {
            inner[cross + 2]
        };
        let used =
            sizes.iter().sum::<f32>() + node.layout.gap * sizes.len().saturating_sub(1) as f32;
        let spare = (inner[axis + 2] - used).max(0.);
        let mut cursor = match justify {
            UiJustify::Center => spare / 2.,
            UiJustify::End => spare,
            _ => 0.,
        };
        let gap = node.layout.gap
            + if justify == UiJustify::SpaceBetween && sizes.len() > 1 {
                spare / (sizes.len() - 1) as f32
            } else {
                0.
            };
        for (index, id) in line.iter().enumerate() {
            let child = &tree.nodes[id];
            let cross_size = cross_sizes[index];
            let offset = match align {
                UiAlign::Center => (line_cross - cross_size) / 2.,
                UiAlign::End => line_cross - cross_size,
                _ => 0.,
            };
            let mut rect = [0.; 4];
            rect[axis] = inner[axis] + cursor + child.ui.rect[axis];
            rect[cross] = inner[cross] + line_offset + offset + child.ui.rect[cross];
            rect[axis + 2] = sizes[index];
            rect[cross + 2] = cross_size;
            output.push((id.as_str(), rect));
            cursor += sizes[index] + gap;
        }
        line_offset += line_cross + node.layout.gap;
    }
    Ok(output)
}

fn union(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let left = a[0].min(b[0]);
    let top = a[1].min(b[1]);
    [
        left,
        top,
        (a[0] + a[2]).max(b[0] + b[2]) - left,
        (a[1] + a[3]).max(b[1] + b[3]) - top,
    ]
}
fn geometry(
    tree: &Tree,
    id: &str,
    rect: [f32; 4],
    output: &mut BTreeMap<String, Geometry>,
) -> Result<[f32; 4], String> {
    let node = &tree.nodes[id];
    let inner = inner_rect(rect, node.layout.padding);
    let text = node
        .text
        .as_ref()
        .map(|text| {
            let mut report = measure_text(
                text,
                &node.plain_text,
                node.ui.font_size,
                node.ui.color,
                inner[2].clamp(0., MAX_SIZE),
                node.font.as_ref(),
                node.bitmap_font.as_deref(),
            )?;
            // Only reports that leave the tree carry the font hash.
            if let Some(font) = &node.bitmap_font {
                report.font = font.label()?;
            }
            Ok::<_, String>(report)
        })
        .transpose()?;
    let mut extent = text.as_ref().map_or(inner, |text| {
        union(inner, [inner[0], inner[1], text.size[0], text.size[1]])
    });
    for (child, rect) in child_rects(tree, node, inner, None, None)? {
        extent = union(extent, geometry(tree, child, rect, output)?);
    }
    let content_size = [
        (extent[0] + extent[2] - inner[0]).max(inner[2]),
        (extent[1] + extent[3] - inner[1]).max(inner[3]),
    ];
    const OVERFLOW_EPSILON: f32 = 1e-3;
    let overflows = extent[0] + OVERFLOW_EPSILON < inner[0]
        || extent[1] + OVERFLOW_EPSILON < inner[1]
        || extent[0] + extent[2] > inner[0] + inner[2] + OVERFLOW_EPSILON
        || extent[1] + extent[3] > inner[1] + inner[3] + OVERFLOW_EPSILON
        || node.layout.padding[1] + node.layout.padding[3] > rect[2] + OVERFLOW_EPSILON
        || node.layout.padding[0] + node.layout.padding[2] > rect[3] + OVERFLOW_EPSILON;
    output.insert(
        id.into(),
        Geometry {
            text,
            rect,
            inner,
            content_size,
            overflows,
        },
    );
    if node.layout.overflow == UiOverflow::Visible {
        Ok(union(rect, extent))
    } else {
        Ok(rect)
    }
}
fn intersection(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let (x, width) = intersect_span(a[0], a[2], b[0], b[2]);
    let (y, height) = intersect_span(a[1], a[3], b[1], b[3]);
    [x, y, width, height]
}

fn intersect_span(a: f32, a_size: f32, b: f32, b_size: f32) -> (f32, f32) {
    // A contained span is unchanged. Reconstructing its size with f32
    // (start + size) - start can lose an ULP and invent a clipped diagnostic.
    // Widen boundary arithmetic so partial intersections do not first round
    // each endpoint; results still use the shared f32 presentation contract.
    let a_end = f64::from(a) + f64::from(a_size);
    let b_end = f64::from(b) + f64::from(b_size);
    if a >= b && a_end <= b_end {
        return (a, a_size);
    }
    if b >= a && b_end <= a_end {
        return (b, b_size);
    }
    let start = a.max(b);
    (start, (a_end.min(b_end) - f64::from(start)).max(0.) as f32)
}
fn translated(mut rect: [f32; 4], offset: [f32; 2]) -> [f32; 4] {
    rect[0] -= offset[0];
    rect[1] -= offset[1];
    rect
}

struct Resolver<'a, 'data> {
    tree: &'a mut Tree<'data>,
    geometry: &'a mut BTreeMap<String, Geometry>,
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
            let ancestor = &self.tree.nodes[ancestor_id];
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
        id: &str,
        offset: [f32; 2],
        ancestor_clip: [f32; 4],
        ancestor_visible: bool,
        face_chain: &mut Vec<String>,
    ) {
        let node = self
            .tree
            .nodes
            .get_mut(id)
            .expect("Every resolved UI node exists");
        let geometry = self
            .geometry
            .get_mut(id)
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
        for child in &children {
            self.resolve(child, child_offset, child_clip, child_visible, face_chain);
        }
        if node_has_face_geometry {
            face_chain.pop();
        }
        self.tree.nodes.get_mut(id).unwrap().children = children;
    }
}

pub fn resolve_ui_layout(
    scene: &Scene,
    request: &UiLayoutRequest,
) -> Result<UiLayoutReport, String> {
    resolve_from_source(UiSource::Scene(scene), request)
}

/// Resolve current typed UI without constructing a JSON scene. Components are
/// borrowed only for this call; validation and geometry use the same path as
/// authored scene queries, including current UiState visibility.
pub fn resolve_world_ui_layout(
    world: &EngineWorld,
    request: &UiLayoutRequest,
) -> Result<UiLayoutReport, String> {
    resolve_from_source(UiSource::World(world), request)
}

/// Projected positions belong to this immutable device observation. Missing
/// projections hide world-anchored roots and their descendants.
pub fn resolve_world_ui_layout_projected(
    world: &EngineWorld,
    request: &UiLayoutRequest,
    projections: &crate::UiWorldProjections,
) -> Result<UiLayoutReport, String> {
    resolve_from_source_projected(
        UiSource::World(world),
        request,
        &BTreeMap::new(),
        projections,
    )
}
fn resolve_from_source(
    source: UiSource<'_>,
    request: &UiLayoutRequest,
) -> Result<UiLayoutReport, String> {
    resolve_from_source_preview(source, request, &BTreeMap::new())
}

pub(crate) fn resolve_world_ui_preview(
    world: &EngineWorld,
    request: &UiLayoutRequest,
    overrides: &BTreeMap<String, crate::visual_preview::UiPreviewPatch>,
) -> Result<UiLayoutReport, String> {
    resolve_world_ui_preview_projected(world, request, overrides, &BTreeMap::new())
}
pub(crate) fn resolve_world_ui_preview_projected(
    world: &EngineWorld,
    request: &UiLayoutRequest,
    overrides: &BTreeMap<String, crate::visual_preview::UiPreviewPatch>,
    projections: &crate::UiWorldProjections,
) -> Result<UiLayoutReport, String> {
    let mut report =
        resolve_from_source_projected(UiSource::World(world), request, overrides, projections)?;
    for (id, patch) in overrides {
        if let Some(element) = report.elements.get_mut(id) {
            element.visual_preview = Some(patch.clone());
        }
    }
    Ok(report)
}

fn resolve_from_source_preview(
    source: UiSource<'_>,
    request: &UiLayoutRequest,
    overrides: &BTreeMap<String, crate::visual_preview::UiPreviewPatch>,
) -> Result<UiLayoutReport, String> {
    resolve_from_source_projected(source, request, overrides, &BTreeMap::new())
}
fn resolve_from_source_projected(
    source: UiSource<'_>,
    request: &UiLayoutRequest,
    overrides: &BTreeMap<String, crate::visual_preview::UiPreviewPatch>,
    projections: &crate::UiWorldProjections,
) -> Result<UiLayoutReport, String> {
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
    let mut tree = Tree::read_preview(source, &ui_ids, overrides)?;
    if grid.is_some() {
        validate_grid_tree(&tree)?;
    }
    for id in request.scroll.keys() {
        if tree
            .nodes
            .get(id)
            .is_none_or(|node| node.layout.overflow != UiOverflow::Scroll)
        {
            return Err(format!(
                "UI scroll request {id} requires a scroll container and finite bounded offsets"
            ));
        }
    }
    let mut boxes = BTreeMap::new();
    for id in &tree.roots {
        let node = &tree.nodes[id];
        let mut rect = if node.has_layout {
            let root_width = dimension(node, 0, request.viewport[0], false);
            let size = [
                root_width,
                height_at_width(&tree, node, request.viewport[1], root_width, false)?,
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
            let point = projections.get(id).copied().flatten().unwrap_or([0.; 2]);
            rect[0] = point[0] * request.viewport[0] + node.ui.rect[0] - anchor.pivot[0] * rect[2];
            rect[1] = point[1] * request.viewport[1] + node.ui.rect[1] - anchor.pivot[1] * rect[3];
        }
        geometry(&tree, id, rect, &mut boxes)?;
    }
    let regular_roots: Vec<_> = tree
        .roots
        .iter()
        .filter(|id| tree.nodes[*id].popup.is_none())
        .cloned()
        .collect();
    let popup_roots: Vec<_> = tree
        .roots
        .iter()
        .filter(|id| tree.nodes[*id].popup.is_some())
        .cloned()
        .collect();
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
    let mut face_chain = Vec::new();
    for id in &regular_roots {
        let ancestor_visible = resolver.tree.nodes[id].world_anchor.is_none()
            || projections.get(id).is_some_and(Option::is_some);
        resolver.resolve(
            id,
            [0.; 2],
            [0., 0., request.viewport[0], request.viewport[1]],
            ancestor_visible,
            &mut face_chain,
        );
    }
    // Popup roots have logical parents but no flow/measurement edges. Resolve
    // their anchor first, then rebuild only their detached subtree at its shared
    // placed rectangle. Local overflow clips remain; ancestor clips do not.
    let Resolver { report, .. } = resolver;
    for id in &popup_roots {
        let node = &tree.nodes[id];
        let popup = node.popup.as_ref().unwrap();
        let anchor = &report.elements[&popup.anchor];
        let size = [boxes[id].rect[2], boxes[id].rect[3]];
        let rect = crate::ui_popup::placed_rect(
            popup,
            anchor.rect,
            size,
            [node.ui.rect[0], node.ui.rect[1]],
            request.viewport,
        );
        geometry(&tree, id, rect, &mut boxes)?;
    }
    let mut resolver = Resolver {
        tree: &mut tree,
        geometry: &mut boxes,
        request,
        report,
    };
    for id in &popup_roots {
        let popup = resolver.tree.nodes[id].popup.as_ref().unwrap();
        let anchor = &resolver.report.elements[&popup.anchor];
        let enabled = !anchor.visual.as_ref().is_some_and(|v| v.disabled)
            && !resolver.tree.nodes[&popup.anchor]
                .widget
                .as_ref()
                .is_some_and(|v| v.disabled)
            && !source
                .component::<crate::UiDragSource>(&popup.anchor, crate::UI_DRAG_SOURCE)?
                .is_some_and(|v| v.disabled);
        let visible = anchor.visible && enabled;
        let mut popup_chain =
            resolver.ancestor_face_chain(resolver.tree.nodes[id].layout.parent.as_deref());
        resolver.resolve(
            id,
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
    for id in popup_roots {
        let popup = tree.nodes[&id].popup.as_ref().unwrap();
        let mut members = Vec::new();
        fn collect(tree: &Tree<'_>, id: &str, members: &mut Vec<String>) {
            members.push(id.to_owned());
            for child in &tree.nodes[id].children {
                collect(tree, child, members);
            }
        }
        collect(&tree, &id, &mut members);
        let mut trigger_members = Vec::new();
        collect(&tree, &popup.anchor, &mut trigger_members);
        trigger_members.retain(|member| {
            report.routing.eligible_controls.contains(member) && report.elements[member].visible
        });
        let allowed = crate::ui_focus::eligible(source, &popup.anchor, &report.routing)?;
        let available = allowed && report.elements[&id].visible;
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
            id.clone(),
            crate::UiPopupReport {
                declaration: popup.clone(),
                generation: generation(&id),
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
        let node = &tree.nodes[id];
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
                let tree = Tree::read(UiReadSource::validation(context))?;
                if context.has_component(crate::UI_GRID)
                    && crate::ui_grid::read(UiSource::Scene(context.scene()))?.is_some()
                {
                    validate_grid_tree(&tree)?;
                }
                Ok::<_, String>(())
            };
            match validate() {
                Ok(_) => Vec::new(),
                Err(message) => vec![Diagnostic::new("ui_layout_tree", "/entities", message)],
            }
        })?;
    Ok(())
}

fn validate_grid_tree(tree: &Tree<'_>) -> Result<(), String> {
    for (id, node) in &tree.nodes {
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
mod intrinsic_tests {
    use super::*;
    use engine_model::EntityDef;

    #[test]
    fn deepest_auto_columns_measure_each_width_once() {
        let mut scene = Scene {
            schema_version: 1,
            id: "82000000-0000-4000-8000-000000000100".into(),
            label: "bounded intrinsic measurement".into(),
            entities: BTreeMap::new(),
        };
        let id = |i| format!("82000000-0000-4000-8000-{i:012x}");
        for i in 0..MAX_UI_DEPTH {
            let layout = UiLayout {
                parent: (i > 0).then(|| id(i - 1)),
                direction: UiDirection::Column,
                width: Some(UiLength {
                    kind: UiLengthKind::Px,
                    value: 100.,
                }),
                height: Some(UiLength {
                    kind: UiLengthKind::Auto,
                    value: 0.,
                }),
                ..Default::default()
            };
            scene.entities.insert(
                id(i),
                EntityDef {
                    label: format!("level {i}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            UI.into(),
                            serde_json::to_value(UiElement::default()).unwrap(),
                        ),
                        (UI_LAYOUT.into(), serde_json::to_value(layout).unwrap()),
                    ]),
                },
            );
        }
        let tree = Tree::read(UiSource::Scene(&scene)).unwrap();
        let root = &tree.nodes[&id(0)];
        assert_eq!(height_at_width(&tree, root, 240., 100., false).unwrap(), 0.);
        assert_eq!(tree.heights.borrow().len(), MAX_UI_DEPTH);
        assert_eq!(height_at_width(&tree, root, 500., 100., false).unwrap(), 0.);
        assert_eq!(tree.heights.borrow().len(), MAX_UI_DEPTH);
    }

    #[test]
    fn shared_bitmap_font_is_read_once_per_tree() {
        let id = |i| format!("82000000-0000-4000-8000-{i:012x}");
        let font = json!({"name":"Fixture","texture":"a".repeat(64),"size":[8,8],"line_height":8,"baseline":7,"glyphs":[{"char":" ","source":[0,0,0,0],"offset":[0,0],"advance":2},{"char":"?","source":[0,0,2,3],"offset":[0,-3],"advance":3},{"char":"A","source":[2,0,3,4],"offset":[0,-4],"advance":4}],"fallback":"?","license":"Fixture authored for engine tests"});
        let mut scene = Scene {
            schema_version: 1,
            id: id(0),
            label: "shared bitmap font".into(),
            entities: BTreeMap::new(),
        };
        let entity = |label: &str, components: Vec<(&str, serde_json::Value)>| EntityDef {
            label: label.into(),
            parent: None,
            components: components
                .into_iter()
                .map(|(name, value)| (name.to_string(), value))
                .collect(),
        };
        scene.entities.insert(
            id(1),
            entity("font one", vec![(crate::UI_BITMAP_FONT, font.clone())]),
        );
        scene.entities.insert(
            id(2),
            entity("font two", vec![(crate::UI_BITMAP_FONT, font)]),
        );
        for (node, font) in [(10, 1), (11, 1), (12, 2)] {
            scene.entities.insert(
                id(node),
                entity(
                    "text",
                    vec![
                        (UI, json!({"kind":"text","text":"AA"})),
                        (UI_TEXT, json!({"bitmap":{"font":id(font)},"wrap":"none"})),
                    ],
                ),
            );
        }
        let tree = Tree::read(UiSource::Scene(&scene)).unwrap();
        let font_of = |i| tree.nodes[&id(i)].bitmap_font.as_ref().unwrap();
        assert!(Rc::ptr_eq(font_of(10), font_of(11)));
        assert!(!Rc::ptr_eq(font_of(10), font_of(12)));
        assert!(
            [10, 11, 12]
                .iter()
                .all(|i| font_of(*i).hash.get().is_none())
        );
    }
}

#[cfg(test)]
mod wire_eligibility_tests {
    use super::*;

    #[test]
    fn bounded_layout_keeps_wire_values_and_semantic_errors() {
        let layout = UiLayout {
            parent: Some("82000000-0000-4000-8000-000000000120".into()),
            order: i32::MIN,
            width: Some(UiLength {
                kind: UiLengthKind::Px,
                value: 14.25,
            }),
            height: Some(UiLength {
                kind: UiLengthKind::Auto,
                value: -0.0,
            }),
            min_size: [-0.0, f32::from_bits(1)],
            columns: vec![2.5, 1.0],
            ..Default::default()
        };
        assert!(layout_wire_eligible(&layout));
        let decoded: UiLayout =
            serde_json::from_value(serde_json::to_value(&layout).unwrap()).unwrap();
        assert_eq!(decoded, layout);
        assert_eq!(decoded.min_size[0].to_bits(), (-0.0f32).to_bits());
        assert_eq!(decoded.height.unwrap().value.to_bits(), (-0.0f32).to_bits());
        let invalid = UiLayout {
            gap: -1.0,
            ..layout
        };
        assert!(layout_wire_eligible(&invalid));
        assert!(validate_ui_layout(&invalid).is_err());
    }

    #[test]
    fn outlying_and_nonfinite_values_fall_back_for_every_numeric_field() {
        for value in [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::MAX,
            MAX_SIZE * 2.0,
        ] {
            let length = Some(UiLength {
                kind: UiLengthKind::Fill,
                value,
            });
            for layout in [
                UiLayout {
                    width: length,
                    ..Default::default()
                },
                UiLayout {
                    height: length,
                    ..Default::default()
                },
                UiLayout {
                    min_size: [0.0, value],
                    ..Default::default()
                },
                UiLayout {
                    max_size: [value, MAX_SIZE],
                    ..Default::default()
                },
                UiLayout {
                    padding: [0.0, 0.0, value, 0.0],
                    ..Default::default()
                },
                UiLayout {
                    gap: value,
                    ..Default::default()
                },
                UiLayout {
                    columns: vec![1.0, value],
                    ..Default::default()
                },
            ] {
                assert!(!layout_wire_eligible(&layout));
            }
        }
        let large_fill = UiLayout {
            width: Some(UiLength {
                kind: UiLengthKind::Fill,
                value: MAX_SIZE * 2.0,
            }),
            ..Default::default()
        };
        assert!(validate_ui_layout(&large_fill).is_ok());
        assert!(!layout_wire_eligible(&large_fill));
    }
}
