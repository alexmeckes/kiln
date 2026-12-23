//! Anchored UI subtrees and transient, device-clock tooltip activation.
use crate::{UI, UI_LAYOUT, UiLayout, UiLayoutReport, ui_source::UiSource};
use engine_core::{Component, EngineBuilder, EngineWorld};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

pub const UI_POPUP: &str = "engine.ui_popup@1";
/// Largest integer millisecond value that JavaScript can transport exactly.
pub const MAX_UI_POPUP_ELAPSED_MS: u64 = 9_007_199_254_740_991;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiPopupMode {
    #[default]
    Tooltip,
    Manual,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiPopupPlacement {
    Top,
    #[default]
    Bottom,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiPopupAlign {
    Start,
    #[default]
    Center,
    End,
}

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiPopup {
    pub anchor: String,
    pub mode: UiPopupMode,
    pub placement: UiPopupPlacement,
    pub align: UiPopupAlign,
    pub gap: f32,
    pub viewport_margin: f32,
    pub delay_ms: u32,
}

impl Default for UiPopup {
    fn default() -> Self {
        Self {
            anchor: String::new(),
            mode: UiPopupMode::Tooltip,
            placement: UiPopupPlacement::Bottom,
            align: UiPopupAlign::Center,
            gap: 8.,
            viewport_margin: 4.,
            delay_ms: 500,
        }
    }
}

impl crate::ui_source::UiComponent for UiPopup {
    fn numbers_are_finite(&self) -> bool {
        self.gap.is_finite() && self.viewport_margin.is_finite()
    }
}

fn is_lowercase_uuid(anchor: &str) -> bool {
    engine_model::is_canonical_uuid(anchor)
}

pub fn validate_ui_popup(popup: &UiPopup) -> Result<(), String> {
    if !is_lowercase_uuid(&popup.anchor)
        || !popup.gap.is_finite()
        || !(0. ..=1024.).contains(&popup.gap)
        || !popup.viewport_margin.is_finite()
        || !(0. ..=1024.).contains(&popup.viewport_margin)
        || popup.delay_ms > 60_000
    {
        return Err("UI popup requires an anchor UUID, finite gap/margin in [0,1024], and delay_ms in [0,60000]".into());
    }
    Ok(())
}

fn ancestry(source: UiSource<'_>, id: &str) -> Result<Vec<String>, String> {
    let mut path = Vec::new();
    let mut next = Some(id.to_owned());
    while let Some(id) = next {
        if path.len() >= crate::MAX_UI_DEPTH || path.contains(&id) {
            return Err("UI popup ancestry is cyclic or exceeds 32 levels".into());
        }
        if !source.has_ui(&id) {
            return Err("UI popup ancestry requires existing UI entities".into());
        }
        next = source
            .component::<UiLayout>(&id, UI_LAYOUT)?
            .and_then(|v| v.parent.clone());
        path.push(id);
    }
    Ok(path)
}

pub(crate) fn validate_source(source: UiSource<'_>, ids: &[&str]) -> Result<(), String> {
    if ids.len() > crate::MAX_UI_ELEMENTS {
        return Err("UI popup tree exceeds 1024 elements".into());
    }
    if let UiSource::World(world) = source
        && !world.has_component_type::<UiPopup>()
    {
        return Ok(());
    }
    let mut popups = BTreeMap::new();
    for id in ids {
        if let Some(popup) = source.component::<UiPopup>(id, UI_POPUP)? {
            validate_ui_popup(&popup)?;
            if popup.anchor == *id
                || !source.has_ui(&popup.anchor)
                || source
                    .component::<UiLayout>(id, UI_LAYOUT)?
                    .is_none_or(|v| v.parent.as_deref() != Some(popup.anchor.as_str()))
                || source
                    .component::<crate::UiWorldAnchor>(id, crate::UI_WORLD_ANCHOR)?
                    .is_some()
            {
                return Err("UI popup requires a distinct existing UI anchor, ui_layout.parent equal to anchor, and no world anchor".into());
            }
            popups.insert(id.to_string(), popup.into_owned());
        }
    }
    if popups.is_empty() {
        return Ok(());
    }
    let paths = ids
        .iter()
        .map(|id| Ok((id.to_string(), ancestry(source, id)?)))
        .collect::<Result<BTreeMap<_, _>, String>>()?;
    for (id, popup) in &popups {
        if paths[&popup.anchor]
            .iter()
            .any(|ancestor| popups.contains_key(ancestor))
        {
            return Err(
                "UI popup anchors cannot belong to popup subtrees (nested/cyclic popups)".into(),
            );
        }
        for member in ids {
            if !paths[*member].contains(id) {
                continue;
            }
            validate_popup_member(source, member, popup.mode)?;
        }
    }
    Ok(())
}

fn validate_popup_member(
    source: UiSource<'_>,
    member: &str,
    mode: UiPopupMode,
) -> Result<(), String> {
    if source
        .component::<crate::UiFocusScope>(member, crate::UI_FOCUS_SCOPE)?
        .is_some()
    {
        return Err("UI popup subtrees cannot contain focus scopes; use the anchor scope".into());
    }
    if mode != UiPopupMode::Tooltip {
        return Ok(());
    }
    let ui = source.component::<crate::UiElement>(member, UI)?.unwrap();
    if ui.action.is_some()
        || source
            .component::<crate::UiControl>(member, crate::UI_CONTROL)?
            .is_some()
        || source
            .component::<crate::UiWidget>(member, crate::UI_WIDGET)?
            .is_some()
        || source
            .component::<crate::UiDragSource>(member, crate::UI_DRAG_SOURCE)?
            .is_some()
        || source
            .component::<crate::UiDropTarget>(member, crate::UI_DROP_TARGET)?
            .is_some()
        || source
            .component::<UiLayout>(member, UI_LAYOUT)?
            .is_some_and(|v| v.overflow == crate::UiOverflow::Scroll)
    {
        return Err("UI tooltip subtrees must be noninteractive: no actions, controls, widgets, drag/drop, focus scopes, or scrolling".into());
    }
    Ok(())
}

pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<UiPopup>() {
        if world.has_component_type::<crate::UiElement>()
            && world.iter::<crate::UiElement>().count() > crate::MAX_UI_ELEMENTS
        {
            return Err("UI popup tree exceeds 1024 elements".into());
        }
        return Ok(());
    }
    let source = UiSource::World(world);
    validate_source(source, &source.ui_ids())
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<UiPopup>(
        UI_POPUP,
        json!({
            "requires": [UI, UI_LAYOUT],
            "entity_references": ["/anchor"],
            "description": "Anchored UI subtree. ui_layout.parent must equal anchor. Detached from flow and ancestor clips, retaining logical visibility/modal ancestry. Tooltip mode is automatic and noninteractive; manual mode uses ordinary visible intent. Device delay/focus/hover are transient.",
            "fields": {
                "anchor": {"type": "string", "format": "uuid"},
                "mode": {"type": "string", "enum": ["tooltip", "manual"], "default": "tooltip"},
                "placement": {"type": "string", "enum": ["top", "bottom", "left", "right"], "default": "bottom"},
                "align": {"type": "string", "enum": ["start", "center", "end"], "default": "center"},
                "gap": {"type": "number", "minimum": 0, "maximum": 1024, "default": 8},
                "viewport_margin": {"type": "number", "minimum": 0, "maximum": 1024, "default": 4},
                "delay_ms": {"type": "integer", "minimum": 0, "maximum": 60000, "default": 500}
            }
        }),
        validate_ui_popup,
    )?;
    builder.enable_runtime_component_validation::<UiPopup>(UI_POPUP, |p| {
        crate::wire_f32(p.gap) && crate::wire_f32(p.viewport_margin)
    })?;
    builder.enable_runtime_component_hash::<UiPopup>(UI_POPUP)?;
    builder.add_restore_validator(validate_world);
    Ok(())
}

/// Compact immutable metadata; no text/image payload or simulation authority.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiPopupReport {
    pub declaration: UiPopup,
    pub generation: u64,
    pub anchor_generation: u64,
    pub available: bool,
    pub trigger_members: Vec<String>,
    pub members: Vec<String>,
    pub visible_members: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiPopupHoverSurface {
    pub clip: [f32; 4],
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clip_masks: Vec<crate::UiResolvedMask>,
    pub z_index: i32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UiPopupObservation {
    #[serde(default)]
    pub hover_surfaces: BTreeMap<String, UiPopupHoverSurface>,
    #[serde(default)]
    pub popups: BTreeMap<String, UiPopupReport>,
}

impl UiPopupObservation {
    pub fn from_layout(report: &UiLayoutReport) -> Self {
        Self {
            popups: report.popups.clone(),
            hover_surfaces: report.popup_hover_surfaces.clone(),
        }
    }

    // Observations can arrive through the Wasm JSON bridge, so admit the entire
    // bounded projection before advancing any activation state.
    fn is_bounded(&self) -> bool {
        self.popups.len() <= crate::MAX_UI_ELEMENTS
            && self.hover_surfaces.len() <= crate::MAX_UI_ELEMENTS
            && self.hover_surfaces.values().all(|surface| {
                surface
                    .clip
                    .iter()
                    .all(|v| v.is_finite() && v.abs() <= 1_000_000.)
                    && crate::validate_ui_masks(&surface.clip_masks).is_ok()
                    && surface.clip[2] >= 0.
                    && surface.clip[3] >= 0.
            })
            && self.popups.values().all(|popup| {
                popup.members.len() <= crate::MAX_UI_ELEMENTS
                    && popup.trigger_members.len() <= crate::MAX_UI_ELEMENTS
                    && popup.visible_members.len() <= popup.members.len()
                    && popup
                        .visible_members
                        .iter()
                        .all(|id| popup.members.contains(id))
                    && validate_ui_popup(&popup.declaration).is_ok()
            })
            && self.popups.values().map(|p| p.members.len()).sum::<usize>()
                <= crate::MAX_UI_ELEMENTS
    }

    fn hovered_member<'a>(&'a self, sample: &'a UiPopupSample) -> Option<&'a String> {
        match sample.pointer {
            Some(point) => {
                if !point[0].is_finite() || !point[1].is_finite() {
                    return None;
                }
                self.hover_surfaces
                    .iter()
                    .filter(|(_, surface)| {
                        point[0] >= surface.clip[0]
                            && point[1] >= surface.clip[1]
                            && point[0] < surface.clip[0] + surface.clip[2]
                            && point[1] < surface.clip[1] + surface.clip[3]
                            && crate::ui_masks_contain(&surface.clip_masks, point)
                    })
                    .max_by(|a, b| (a.1.z_index, a.0).cmp(&(b.1.z_index, b.0)))
                    .map(|(id, _)| id)
            }
            None => sample.hovered.as_ref(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiPopupSample {
    pub elapsed_ms: u64,
    #[serde(default)]
    pub pointer: Option<[f32; 2]>,
    pub hovered: Option<String>,
    pub focused: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PendingPopup {
    declaration: UiPopup,
    generation: u64,
    anchor_generation: u64,
    since_ms: u64,
}

impl PendingPopup {
    fn new(popup: &UiPopupReport, since_ms: u64) -> Self {
        Self {
            declaration: popup.declaration.clone(),
            generation: popup.generation,
            anchor_generation: popup.anchor_generation,
            since_ms,
        }
    }

    fn matches(&self, popup: &UiPopupReport) -> bool {
        self.declaration == popup.declaration
            && self.generation == popup.generation
            && self.anchor_generation == popup.anchor_generation
    }
}

/// Device observation only. Reset on blur, load, or session replacement; never save.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UiPopupState {
    last_elapsed_ms: Option<u64>,
    pending: BTreeMap<String, PendingPopup>,
}

impl UiPopupState {
    fn tooltip_visible(
        &mut self,
        id: &str,
        popup: &UiPopupReport,
        elapsed_ms: u64,
        active: bool,
    ) -> bool {
        if !active {
            self.pending.remove(id);
            return false;
        }

        let pending = self
            .pending
            .entry(id.to_owned())
            .or_insert_with(|| PendingPopup::new(popup, elapsed_ms));
        if !pending.matches(popup) || pending.since_ms > elapsed_ms {
            *pending = PendingPopup::new(popup, elapsed_ms);
        }
        elapsed_ms.saturating_sub(pending.since_ms) >= u64::from(popup.declaration.delay_ms)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct UiPopupUpdate {
    pub visibility: BTreeMap<String, bool>,
}

/// Advances presentation delay only. It never ticks or writes an EngineWorld.
pub fn ui_popup_observation_transition(
    observation: &UiPopupObservation,
    state: &mut UiPopupState,
    sample: UiPopupSample,
) -> UiPopupUpdate {
    let mut update = UiPopupUpdate::default();
    if !observation.is_bounded() {
        *state = UiPopupState::default();
        return update;
    }
    let reset_required = sample.elapsed_ms > MAX_UI_POPUP_ELAPSED_MS
        || state
            .last_elapsed_ms
            .is_some_and(|last| sample.elapsed_ms < last)
        || state.pending.len() > crate::MAX_UI_ELEMENTS;
    if reset_required {
        *state = UiPopupState::default();
    }
    state
        .pending
        .retain(|id, _| observation.popups.contains_key(id));
    let hovered = observation.hovered_member(&sample);
    for (id, popup) in &observation.popups {
        if popup.declaration.mode != UiPopupMode::Tooltip {
            state.pending.remove(id);
            continue;
        }
        let active = !reset_required
            && popup.available
            && (hovered.is_some_and(|id| popup.trigger_members.contains(id))
                || sample
                    .focused
                    .as_ref()
                    .is_some_and(|id| popup.trigger_members.contains(id)));
        let show = state.tooltip_visible(id, popup, sample.elapsed_ms, active);
        for member in &popup.members {
            update.visibility.insert(
                member.clone(),
                show && popup.visible_members.contains(member),
            );
        }
    }
    if sample.elapsed_ms <= MAX_UI_POPUP_ELAPSED_MS {
        state.last_elapsed_ms = Some(sample.elapsed_ms);
    }
    update
}

pub fn ui_popup_transition(
    report: &mut UiLayoutReport,
    state: &mut UiPopupState,
    sample: UiPopupSample,
) -> UiPopupUpdate {
    let update =
        ui_popup_observation_transition(&UiPopupObservation::from_layout(report), state, sample);
    for (id, visible) in &update.visibility {
        if let Some(element) = report.elements.get_mut(id) {
            element.visible = *visible;
        }
    }
    update
}

/// Preferred side, opposite-side flip when it fits, then deterministic viewport clamp.
pub(crate) fn placed_rect(
    popup: &UiPopup,
    anchor: [f32; 4],
    size: [f32; 2],
    offset: [f32; 2],
    viewport: [f32; 2],
) -> [f32; 4] {
    let vertical = matches!(
        popup.placement,
        UiPopupPlacement::Top | UiPopupPlacement::Bottom
    );
    let main = usize::from(vertical);
    let cross = 1 - main;
    let margin = [
        popup.viewport_margin.min(viewport[0] / 2.),
        popup.viewport_margin.min(viewport[1] / 2.),
    ];
    let positive = matches!(
        popup.placement,
        UiPopupPlacement::Bottom | UiPopupPlacement::Right
    );
    let side = |positive: bool| {
        if positive {
            anchor[main] + anchor[main + 2] + popup.gap + offset[main]
        } else {
            anchor[main] - size[main] - popup.gap + offset[main]
        }
    };
    let fits = |position: f32| {
        position >= margin[main] && position + size[main] <= viewport[main] - margin[main]
    };
    let preferred = side(positive);
    let opposite = side(!positive);
    let mut position = [0.; 2];
    position[main] = if !fits(preferred) && fits(opposite) {
        opposite
    } else {
        preferred
    };
    position[cross] = anchor[cross]
        + match popup.align {
            UiPopupAlign::Start => 0.,
            UiPopupAlign::Center => (anchor[cross + 2] - size[cross]) / 2.,
            UiPopupAlign::End => anchor[cross + 2] - size[cross],
        }
        + offset[cross];
    for axis in 0..2 {
        // Oversized content keeps its leading margin and is clipped, never scaled.
        position[axis] = position[axis].clamp(
            margin[axis],
            (viewport[axis] - margin[axis] - size[axis]).max(margin[axis]),
        );
    }
    [position[0], position[1], size[0], size[1]]
}
