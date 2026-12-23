//! Shared UI pointer drag policy. Capture is device state; admitted semantic
//! deliveries are ordered fixed-tick input and never perform game-specific moves.
use crate::{UiLayoutReport, ui_source::UiSource};
use engine_core::{Component, EngineBuilder, EngineWorld, InputMessage, TickContext};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

#[path = "ui_drop.rs"]
mod drop;
pub use drop::{UiDropAxis, UiDropDestination, UiDropPlacement};
#[path = "ui_drag_feedback.rs"]
mod feedback;
pub use feedback::{UiDragFeedback, UiDragTargetFeedback};
#[path = "ui_collection_touch.rs"]
mod touch;
pub use touch::*;

pub const UI_DRAG_SOURCE: &str = "engine.ui_drag_source@1";
pub const UI_DROP_TARGET: &str = "engine.ui_drop_target@1";
pub const UI_DRAG_SOURCE_STATE: &str = "engine.ui_drag_source_state@1";
pub const UI_DRAG_EVENTS: &str = "engine.ui_drag_events@1";
pub const UI_DRAG_CHANNEL: &str = "engine.ui.drag@1";
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UiDragPayload {
    pub kind: String,
    pub value: String,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiDragSource {
    pub payload: UiDragPayload,
    #[serde(default = "threshold")]
    pub threshold: f32,
    #[serde(default)]
    pub disabled: bool,
}
fn threshold() -> f32 {
    8.
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UiDropTarget {
    pub accepts: Vec<String>,
    /// None preserves whole-entity targets; item targeting requires a collection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_axis: Option<UiDropAxis>,
    #[serde(default)]
    pub disabled: bool,
}
#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UiDragSourceState {
    pub revision: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiDragSourceReport {
    #[serde(flatten)]
    pub source: UiDragSource,
    pub revision: u64,
}
impl crate::ui_source::UiComponent for UiDragSource {
    fn numbers_are_finite(&self) -> bool {
        self.threshold.is_finite()
    }
}
impl crate::ui_source::UiComponent for UiDropTarget {
    fn numbers_are_finite(&self) -> bool {
        true
    }
}
fn tag(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 96
        && v.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}
pub fn validate_ui_drag_source(v: &UiDragSource) -> Result<(), String> {
    if !tag(&v.payload.kind)
        || v.payload.value.len() > 1024
        || v.payload.value.chars().any(char::is_control)
        || !v.threshold.is_finite()
        || !(0. ..=128.).contains(&v.threshold)
    {
        return Err("Drag requires a bounded payload kind/value and threshold 0..128".into());
    }
    Ok(())
}
pub fn validate_ui_drop_target(v: &UiDropTarget) -> Result<(), String> {
    if v.accepts.is_empty()
        || v.accepts.len() > 16
        || v.accepts.iter().any(|v| !tag(v))
        || v.accepts.iter().collect::<BTreeSet<_>>().len() != v.accepts.len()
    {
        return Err("Drop target requires 1..16 unique payload kinds".into());
    }
    Ok(())
}
pub(crate) fn apply(source: UiSource<'_>, report: &mut UiLayoutReport) -> Result<(), String> {
    if let UiSource::World(world) = source
        && !world.has_component_type::<UiDragSource>()
        && !world.has_component_type::<UiDropTarget>()
    {
        return Ok(());
    }
    for (id, element) in &mut report.elements {
        if let Some(v) = source.component::<UiDragSource>(id, UI_DRAG_SOURCE)? {
            validate_ui_drag_source(&v)?;
            let revision = match source {
                UiSource::Scene(scene) => scene.entities[id]
                    .components
                    .get(UI_DRAG_SOURCE_STATE)
                    .and_then(|v| v.get("revision"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0),
                UiSource::World(world) => {
                    world.get::<UiDragSourceState>(id).map_or(0, |s| s.revision)
                }
            };
            let widget_disabled = source
                .component::<crate::UiWidget>(id, crate::UI_WIDGET)?
                .is_some_and(|w| w.disabled || w.read_only);
            let mut source = v.into_owned();
            source.disabled |= widget_disabled;
            source.disabled |= element.visual.as_ref().is_some_and(|v| v.disabled);
            element.interactive |= element.visible
                && !source.disabled
                && report.routing.eligible_controls.contains(id);
            element.drag_source = Some(UiDragSourceReport { source, revision });
        }
        if let Some(v) = source.component::<UiDropTarget>(id, UI_DROP_TARGET)? {
            validate_ui_drop_target(&v)?;
            drop::validate_owner(source, id, &v)?;
            let widget_disabled = v.item_axis.is_some()
                && source
                    .component::<crate::UiWidget>(id, crate::UI_WIDGET)?
                    .is_some_and(|w| w.disabled || w.read_only);
            let mut target = v.into_owned();
            target.disabled |= widget_disabled;
            target.disabled |= element.visual.as_ref().is_some_and(|v| v.disabled);
            element.drop_target = Some(target);
        }
    }
    Ok(())
}
/// Stable collection provenance, independent of scrolling/selection revisions.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UiDragItem {
    pub id: String,
    pub source: String,
}
impl UiDragItem {
    fn valid(&self) -> bool {
        !self.id.is_empty()
            && self.id.len() <= 96
            && !self.id.chars().any(char::is_control)
            && self.source.len() == 64
            && self
                .source
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UiDragCell {
    pub id: String,
    pub rect: [f32; 4],
    pub disabled: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UiDragCollection {
    pub source: String,
    pub cells: Vec<UiDragCell>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UiDragElement {
    pub rect: [f32; 4],
    pub clip: [f32; 4],
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clip_masks: Vec<crate::UiResolvedMask>,
    pub z_index: i32,
    #[serde(default)]
    pub interactive: bool,
    pub visible: bool,
    pub eligible: bool,
    pub generation: u64,
    pub source: Option<UiDragSourceReport>,
    pub target: Option<UiDropTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection: Option<UiDragCollection>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UiDragObservation {
    pub elements: BTreeMap<String, UiDragElement>,
}
impl UiDragObservation {
    pub fn from_layout(report: &UiLayoutReport) -> Self {
        Self {
            elements: report
                .elements
                .iter()
                .map(|(id, e)| {
                    (
                        id.clone(),
                        UiDragElement {
                            rect: e.rect,
                            clip: e.clip,
                            clip_masks: e.clip_masks.clone(),
                            z_index: e.z_index,
                            interactive: e.interactive,
                            visible: e.visible,
                            eligible: report.routing.eligible_controls.contains(id),
                            generation: *report.routing.lifetimes.get(id).unwrap_or(&0),
                            source: e.drag_source.clone(),
                            target: e.drop_target.clone(),
                            collection: e.widget.as_ref().and_then(|w| match &w.value {
                                crate::UiValue::Collection(v) => {
                                    e.collection.as_ref().map(|view| UiDragCollection {
                                        source: v.source.clone(),
                                        cells: view
                                            .cells
                                            .iter()
                                            .map(|cell| UiDragCell {
                                                id: cell.id.clone(),
                                                rect: cell.rect,
                                                disabled: cell.disabled,
                                            })
                                            .collect(),
                                    })
                                }
                                _ => None,
                            }),
                        },
                    )
                })
                .collect(),
        }
    }
}
/// Transient device ownership. Reset with discarded queued input on load/session replacement.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UiDragState {
    pub source: Option<String>,
    pub pointer: Option<String>,
    pub dragging: bool,
    origin: [f32; 2],
    point: [f32; 2],
    generation: u64,
    declaration: Option<UiDragSource>,
    item: Option<UiDragItem>,
    revisions: BTreeMap<String, (u64, u64)>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum UiDragCommand {
    /// Promote an already captured pointer after shared hold arbitration.
    Activate {
        pointer: String,
    },
    Down {
        entity: String,
        pointer: String,
        point: [f32; 2],
    },
    Move {
        pointer: String,
        point: [f32; 2],
    },
    Up {
        pointer: String,
        point: [f32; 2],
    },
    Reconcile,
    Synchronize,
    Cancel,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiDragEventKind {
    Start,
    Move,
    Drop,
    Cancel,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiDragEvent {
    pub kind: UiDragEventKind,
    pub source: String,
    pub source_generation: u64,
    pub target: Option<String>,
    pub target_generation: Option<u64>,
    pub payload: UiDragPayload,
    pub point: [f32; 2],
    pub expected_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<UiDragItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<UiDropDestination>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UiDragOutput {
    pub feedback: Option<UiDragFeedback>,
    pub messages: Vec<InputMessage>,
    pub events: Vec<UiDragEvent>,
}
fn contains(rect: [f32; 4], p: [f32; 2]) -> bool {
    rect[2] > 0.
        && rect[3] > 0.
        && p[0] >= rect[0]
        && p[1] >= rect[1]
        && p[0] < rect[0] + rect[2]
        && p[1] < rect[1] + rect[3]
}
fn available(e: &UiDragElement) -> bool {
    e.visible && e.eligible && e.clip[2] > 0. && e.clip[3] > 0.
}
fn top_interactive_at(report: &UiDragObservation, point: [f32; 2]) -> Option<&str> {
    report
        .elements
        .iter()
        .filter(|(_, element)| {
            element.interactive
                && available(element)
                && contains(element.rect, point)
                && contains(element.clip, point)
                && crate::ui_masks_contain(&element.clip_masks, point)
        })
        .max_by(|(a, x), (b, y)| (x.z_index, a).cmp(&(y.z_index, b)))
        .map(|(id, _)| id.as_str())
}
fn emit(
    report: &UiDragObservation,
    state: &mut UiDragState,
    kind: UiDragEventKind,
    out: &mut UiDragOutput,
) {
    let Some(source) = state.source.clone() else {
        return;
    };
    let Some(declaration) = &state.declaration else {
        return;
    };
    let (_, revision) = state
        .revisions
        .entry(source.clone())
        .or_insert((state.generation, 0));
    if *revision >= engine_core::MAX_TICK {
        return;
    }
    let hit = if kind == UiDragEventKind::Drop {
        drop::target_at(
            report,
            &source,
            state.item.as_ref(),
            &declaration.payload.kind,
            state.point,
        )
    } else {
        None
    };
    let (target, destination) =
        hit.map_or((None, None), |(id, destination)| (Some(id), destination));
    let event = UiDragEvent {
        kind,
        destination,
        source: source.clone(),
        source_generation: state.generation,
        target_generation: target.as_ref().map(|id| report.elements[id].generation),
        target,
        payload: UiDragPayload {
            kind: declaration.payload.kind.clone(),
            value: state
                .item
                .as_ref()
                .map_or_else(|| declaration.payload.value.clone(), |i| i.id.clone()),
        },
        item: state.item.clone(),
        point: state.point,
        expected_revision: *revision,
    };
    *revision += 1;
    out.messages.push(InputMessage {
        channel: UI_DRAG_CHANNEL.into(),
        entity: source,
        payload: serde_json::to_value(&event).unwrap_or(serde_json::Value::Null),
    });
    out.events.push(event);
}
fn release(state: &mut UiDragState) {
    state.source = None;
    state.pointer = None;
    state.dragging = false;
    state.declaration = None;
    state.item = None;
}
pub fn ui_drag_transition(
    report: &UiLayoutReport,
    state: &mut UiDragState,
    command: UiDragCommand,
) -> UiDragOutput {
    ui_drag_observation_transition(&UiDragObservation::from_layout(report), state, command)
}
pub fn ui_drag_observation_transition(
    report: &UiDragObservation,
    state: &mut UiDragState,
    command: UiDragCommand,
) -> UiDragOutput {
    let mut out = UiDragOutput::default();
    if report.elements.len() > crate::MAX_UI_ELEMENTS
        || state.revisions.len() > crate::MAX_UI_ELEMENTS
        || report.elements.iter().any(|(id, e)| {
            !entity_id(id)
                || crate::validate_ui_masks(&e.clip_masks).is_err()
                || e.rect.iter().chain(&e.clip).any(|v| !v.is_finite())
                || e.source.as_ref().is_some_and(|s| {
                    validate_ui_drag_source(&s.source).is_err()
                        || s.revision > engine_core::MAX_TICK
                })
                || e.collection.as_ref().is_some_and(|c| {
                    c.cells.len() > crate::MAX_COLLECTION_CELLS
                        || c.cells.iter().any(|cell| {
                            !UiDragItem {
                                id: cell.id.clone(),
                                source: c.source.clone(),
                            }
                            .valid()
                                || cell.rect.iter().any(|v| !v.is_finite())
                        })
                })
                || e.target
                    .as_ref()
                    .is_some_and(|t| validate_ui_drop_target(t).is_err())
        })
        || state
            .point
            .iter()
            .chain(&state.origin)
            .any(|v| !v.is_finite())
        || state
            .declaration
            .as_ref()
            .is_some_and(|s| validate_ui_drag_source(s).is_err())
        || state
            .revisions
            .iter()
            .any(|(id, (_, r))| !entity_id(id) || *r > engine_core::MAX_TICK)
        || state.item.as_ref().is_some_and(|i| !i.valid())
        || state.source.as_ref().is_some_and(|v| !entity_id(v))
        || state
            .pointer
            .as_ref()
            .is_some_and(|v| v.is_empty() || v.len() > 96)
        || (state.source.is_some() != state.pointer.is_some())
        || (state.source.is_some() != state.declaration.is_some())
        || (state.item.is_some() && state.source.is_none())
        || (state.dragging && state.source.is_none())
    {
        *state = UiDragState::default();
        return out;
    }
    state.revisions.retain(|id, (generation, _)| {
        report
            .elements
            .get(id)
            .is_some_and(|e| e.generation == *generation && e.source.is_some())
    });
    if state.source.as_ref().is_some_and(|id| {
        report.elements.get(id).is_none_or(|e| {
            !available(e)
                || e.generation != state.generation
                || e.collection.as_ref().map(|c| &c.source)
                    != state.item.as_ref().map(|i| &i.source)
                || e.source.as_ref().is_none_or(|v| {
                    v.source.disabled || Some(&v.source) != state.declaration.as_ref()
                })
        })
    }) {
        if state.dragging {
            emit(report, state, UiDragEventKind::Cancel, &mut out);
        }
        release(state);
        return out;
    }
    let up = matches!(&command, UiDragCommand::Up { .. });
    match command {
        UiDragCommand::Synchronize => {
            if state.source.as_ref().is_some_and(|id| {
                report
                    .elements
                    .get(id)
                    .and_then(|e| e.source.as_ref())
                    .zip(state.revisions.get(id))
                    .is_none_or(|(source, (_, reserved))| source.revision != *reserved)
            }) {
                release(state);
            }
            if state.source.is_none() {
                state.revisions.clear();
            }
        }
        UiDragCommand::Down {
            entity,
            pointer,
            point,
        } if state.source.is_none()
            && pointer.len() <= 96
            && !pointer.is_empty()
            && point.iter().all(|v| v.is_finite())
            && top_interactive_at(report, point) == Some(entity.as_str()) =>
        {
            if let Some(e) = report.elements.get(&entity).filter(|e| {
                available(e)
                    && contains(e.rect, point)
                    && contains(e.clip, point)
                    && crate::ui_masks_contain(&e.clip_masks, point)
            }) && let Some(source) = e.source.as_ref().filter(|s| !s.source.disabled)
            {
                let item = if let Some(collection) = &e.collection {
                    let local = [point[0] - e.rect[0], point[1] - e.rect[1]];
                    let Some(cell) = collection
                        .cells
                        .iter()
                        .find(|c| !c.disabled && contains(c.rect, local))
                    else {
                        return out;
                    };
                    Some(UiDragItem {
                        id: cell.id.clone(),
                        source: collection.source.clone(),
                    })
                } else {
                    None
                };
                state.item = item;
                state
                    .revisions
                    .entry(entity.clone())
                    .and_modify(|(_, r)| *r = (*r).max(source.revision))
                    .or_insert((e.generation, source.revision));
                state.source = Some(entity);
                state.pointer = Some(pointer);
                state.origin = point;
                state.point = point;
                state.generation = e.generation;
                state.declaration = Some(source.source.clone());
            }
        }
        UiDragCommand::Move { pointer, point } | UiDragCommand::Up { pointer, point }
            if state.pointer.as_ref() == Some(&pointer) && point.iter().all(|v| v.is_finite()) =>
        {
            state.point = point;
            let threshold = state.declaration.as_ref().map_or(8., |s| s.threshold);
            if !state.dragging
                && (point[0] - state.origin[0]) * (point[0] - state.origin[0])
                    + (point[1] - state.origin[1]) * (point[1] - state.origin[1])
                    >= threshold * threshold
            {
                state.dragging = true;
                emit(report, state, UiDragEventKind::Start, &mut out);
            }
            if state.dragging {
                let kind = if up {
                    if drop::target_at(
                        report,
                        state.source.as_deref().unwrap(),
                        state.item.as_ref(),
                        &state.declaration.as_ref().unwrap().payload.kind,
                        point,
                    )
                    .is_some()
                    {
                        UiDragEventKind::Drop
                    } else {
                        UiDragEventKind::Cancel
                    }
                } else {
                    UiDragEventKind::Move
                };
                emit(report, state, kind, &mut out);
            }
            if up {
                release(state);
            }
        }
        UiDragCommand::Activate { pointer }
            if state.pointer.as_ref() == Some(&pointer) && !state.dragging =>
        {
            state.dragging = true;
            emit(report, state, UiDragEventKind::Start, &mut out);
        }
        UiDragCommand::Cancel => {
            if state.dragging {
                emit(report, state, UiDragEventKind::Cancel, &mut out);
            }
            release(state);
        }
        _ => {}
    }
    out.feedback = feedback::sample(report, state);
    out
}
/// Producer-owned current-tick delivery. Consumers run after features.ui_drag;
/// zero-time reconciliation and restores retain this frame without resampling.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiDragEvents {
    pub tick: u64,
    pub events: Vec<UiDragEvent>,
}
fn entity_id(v: &str) -> bool {
    v.len() == 36
        && v.bytes().enumerate().all(|(i, c)| {
            if [8, 13, 18, 23].contains(&i) {
                c == b'-'
            } else {
                c.is_ascii_digit() || (b'a'..=b'f').contains(&c)
            }
        })
}
fn validate_event_fields(e: &UiDragEvent) -> Result<(), String> {
    if e.point.iter().any(|v| !v.is_finite())
        || !entity_id(&e.source)
        || !tag(&e.payload.kind)
        || e.payload.value.len() > 1024
        || e.payload.value.chars().any(char::is_control)
        || e.item
            .as_ref()
            .is_some_and(|i| !i.valid() || i.id != e.payload.value)
        || e.destination.as_ref().is_some_and(|d| !d.item.valid())
        || e.expected_revision >= engine_core::MAX_TICK
        || (e.kind == UiDragEventKind::Drop
            && (e.target.as_ref().is_none_or(|v| !entity_id(v))
                || e.target_generation.is_none()
                || !drop::same_owner_valid(e)))
        || (e.kind != UiDragEventKind::Drop
            && (e.target.is_some() || e.target_generation.is_some() || e.destination.is_some()))
    {
        return Err("Invalid UI drag delivery".into());
    }
    Ok(())
}
fn validate_events(v: &UiDragEvents) -> Result<(), String> {
    if v.tick > engine_core::MAX_TICK || v.events.len() > 32 {
        return Err("Invalid UI drag delivery frame".into());
    }
    let mut revisions = BTreeMap::new();
    for e in &v.events {
        validate_event_fields(e)?;
        if revisions
            .insert((&e.source, e.source_generation), e.expected_revision)
            .is_some_and(|old| old >= e.expected_revision)
        {
            return Err("Invalid UI drag delivery".into());
        }
    }
    Ok(())
}
fn validate_source_state(v: &UiDragSourceState) -> Result<(), String> {
    if v.revision > engine_core::MAX_TICK {
        Err("Drag revision exhausted".into())
    } else {
        Ok(())
    }
}
pub(crate) fn initialize(world: &mut EngineWorld) -> Result<(), String> {
    if world.has_component_type::<UiDragSource>() {
        for id in world.query::<UiDragSource>() {
            if world.get::<UiDragSourceState>(&id).is_none() {
                world.insert(&id, UiDragSourceState::default())?;
            }
        }
    }
    validate_world(world)
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if world.has_component_type::<UiDragSource>() {
        for (id, source) in world.iter::<UiDragSource>() {
            validate_ui_drag_source(source)?;
            if world
                .get::<crate::UiElement>(id)
                .is_none_or(|u| u.action.is_some())
                || world
                    .get::<crate::UiWidget>(id)
                    .is_some_and(|w| !matches!(w.control, crate::UiWidgetKind::Collection { .. }))
                || world.get::<crate::UiControl>(id).is_some()
            {
                return Err("Drag source requires exclusive UI pointer ownership".into());
            }
            validate_source_state(
                world
                    .get::<UiDragSourceState>(id)
                    .ok_or("Missing drag source state")?,
            )?;
        }
    }
    if world.has_component_type::<UiDropTarget>() {
        for (id, target) in world.iter::<UiDropTarget>() {
            validate_ui_drop_target(target)?;
            drop::validate_owner(UiSource::World(world), id, target)?;
        }
    }
    let events = world
        .resource::<UiDragEvents>()
        .ok_or("Missing drag events")?;
    validate_events(events)?;
    if events.tick > world.tick() {
        return Err("Drag events from future tick".into());
    }
    for event in &events.events {
        if world
            .entity_lifetime(&event.source)
            .is_some_and(|v| v.generation == event.source_generation)
            && world
                .get::<UiDragSourceState>(&event.source)
                .is_some_and(|s| s.revision <= event.expected_revision)
        {
            return Err("Drag delivery has no admitted source revision".into());
        }
    }
    Ok(())
}
fn payload_matches(world: &EngineWorld, event: &UiDragEvent, source: &UiDragSource) -> bool {
    if let Some(widget) = world.get::<crate::UiWidget>(&event.source) {
        let crate::UiWidgetKind::Collection { collection } = &widget.control else {
            return false;
        };
        let Some(item) = &event.item else {
            return false;
        };
        return !widget.disabled
            && !widget.read_only
            && item.source == collection.source()
            && item.id == event.payload.value
            && source.payload.kind == event.payload.kind
            && collection
                .items
                .iter()
                .any(|i| i.id == item.id && !i.disabled);
    }
    event.item.is_none() && source.payload == event.payload
}
pub(crate) fn is_active(world: &EngineWorld, context: &TickContext) -> bool {
    world.has_component_type::<UiDragSource>()
        || world.has_component_type::<UiDragSourceState>()
        || world.has_component_type::<UiDropTarget>()
        || context
            .input
            .messages
            .iter()
            .any(|message| message.channel == UI_DRAG_CHANNEL)
        || world
            .resource::<UiDragEvents>()
            .is_some_and(|events| !events.events.is_empty())
}

fn payload_matches_read(
    world: &engine_core::ReadWorld<'_>,
    event: &UiDragEvent,
    source: &UiDragSource,
) -> Result<bool, String> {
    if let Some(widget) = world.get::<crate::UiWidget>(&event.source)? {
        let crate::UiWidgetKind::Collection { collection } = &widget.control else {
            return Ok(false);
        };
        let Some(item) = &event.item else {
            return Ok(false);
        };
        return Ok(!widget.disabled
            && !widget.read_only
            && item.source == collection.source()
            && item.id == event.payload.value
            && source.payload.kind == event.payload.kind
            && collection
                .items
                .iter()
                .any(|i| i.id == item.id && !i.disabled));
    }
    Ok(event.item.is_none() && source.payload == event.payload)
}

pub(crate) fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let has_drag_components = world.has_component_type::<UiDragSource>()
        || world.has_component_type::<UiDragSourceState>()
        || world.has_component_type::<UiDropTarget>();
    if has_drag_components {
        initialize(world)?;
    }
    let has_drag_message = context
        .input
        .messages
        .iter()
        .any(|message| message.channel == UI_DRAG_CHANNEL);
    if !has_drag_message {
        let events = world.resource_mut::<UiDragEvents>().unwrap();
        if !has_drag_components && events.events.is_empty() {
            return Ok(());
        }
        events.tick = context.tick;
        events.events.clear();
        return Ok(());
    }
    let mut events = UiDragEvents {
        tick: context.tick,
        events: vec![],
    };
    for message in &context.input.messages {
        if message.channel != UI_DRAG_CHANNEL {
            continue;
        }
        let accepted = (|| -> Result<UiDragEvent, String> {
            let e = UiDragEvent::deserialize(&message.payload).map_err(|v| v.to_string())?;
            if context.tick > engine_core::MAX_TICK {
                return Err("Invalid UI drag delivery frame".into());
            }
            validate_event_fields(&e)?;
            if e.source != message.entity || e.point.iter().any(|v| !v.is_finite()) {
                return Err("Invalid drag source or point".into());
            }
            let source = world
                .get::<UiDragSource>(&e.source)
                .ok_or("Absent drag source")?;
            if ((source.disabled
                || world
                    .get::<crate::UiStyle>(&e.source)
                    .is_some_and(|s| s.disabled))
                && e.kind != UiDragEventKind::Cancel)
                || !payload_matches(world, &e, source)
                || world
                    .entity_lifetime(&e.source)
                    .is_none_or(|v| v.generation != e.source_generation)
                || world
                    .get::<UiDragSourceState>(&e.source)
                    .is_none_or(|s| s.revision != e.expected_revision)
                || e.expected_revision >= engine_core::MAX_TICK
            {
                return Err("Stale drag source".into());
            }
            let input = UiSource::World(world);
            let routing = crate::ui_focus::routing(input)?;
            let visible = |id: &str| -> Result<bool, String> {
                let mut current = Some(id);
                for _ in 0..crate::MAX_UI_DEPTH {
                    let Some(id) = current else { return Ok(true) };
                    if world.get::<crate::UiElement>(id).is_none_or(|u| !u.visible) {
                        return Ok(false);
                    }
                    current = world
                        .get::<crate::UiLayout>(id)
                        .and_then(|l| l.parent.as_deref());
                }
                Ok(false)
            };
            if e.kind != UiDragEventKind::Cancel
                && (!visible(&e.source)? || !crate::ui_focus::eligible(input, &e.source, &routing)?)
            {
                return Err("Drag source is covered or hidden".into());
            }
            if e.kind == UiDragEventKind::Drop {
                let id = e.target.as_ref().ok_or("Missing drop target")?;
                let target = world.get::<UiDropTarget>(id).ok_or("Absent drop target")?;
                if target.disabled
                    || !drop::destination_matches(world, &e, target)
                    || world.get::<crate::UiStyle>(id).is_some_and(|s| s.disabled)
                    || !target.accepts.contains(&e.payload.kind)
                    || world.entity_lifetime(id).map(|v| v.generation) != e.target_generation
                    || !visible(id)?
                    || !crate::ui_focus::eligible(input, id, &routing)?
                {
                    return Err("Stale or incompatible drop target".into());
                }
            } else if e.target.is_some() || e.target_generation.is_some() {
                return Err("Unexpected drag target".into());
            }
            Ok(e)
        })();
        match accepted {
            Ok(e) => {
                world
                    .get_mut::<UiDragSourceState>(&e.source)
                    .unwrap()
                    .revision += 1;
                events.events.push(e);
            }
            Err(reason) => world.emit("ui.drag_rejected", &message.entity, None, &reason),
        }
    }
    *world.resource_mut::<UiDragEvents>().unwrap() = events;
    Ok(())
}

pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    context: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    let has_drag_components = world.has_component_type::<UiDragSource>()
        || world.has_component_type::<UiDragSourceState>()
        || world.has_component_type::<UiDropTarget>();
    let has_drag_message = context
        .input
        .messages
        .iter()
        .any(|message| message.channel == UI_DRAG_CHANNEL);
    let current_events = world
        .resource::<UiDragEvents>()?
        .ok_or("Missing drag events")?;
    if !has_drag_components && !has_drag_message && current_events.events.is_empty() {
        return Ok(());
    }

    let mut updated_states: BTreeMap<String, UiDragSourceState> = BTreeMap::new();
    if has_drag_components {
        if world.has_component_type::<UiDragSource>() {
            for (id, source) in world.iter::<UiDragSource>()? {
                if world.get::<UiDragSourceState>(id)?.is_none() {
                    updated_states.insert(id.to_owned(), UiDragSourceState::default());
                }
                validate_ui_drag_source(source)?;
                if world
                    .get::<crate::UiElement>(id)?
                    .is_none_or(|u| u.action.is_some())
                    || world.get::<crate::UiWidget>(id)?.is_some_and(|w| {
                        !matches!(w.control, crate::UiWidgetKind::Collection { .. })
                    })
                    || world.get::<crate::UiControl>(id)?.is_some()
                {
                    return Err("Drag source requires exclusive UI pointer ownership".into());
                }
                let state = updated_states
                    .get(id)
                    .or(world.get::<UiDragSourceState>(id)?)
                    .ok_or("Missing drag source state")?;
                validate_source_state(state)?;
            }
        }
        if world.has_component_type::<UiDropTarget>() {
            for (id, target) in world.iter::<UiDropTarget>()? {
                validate_ui_drop_target(target)?;
                drop::validate_owner_read(world, id, target)?;
            }
        }
        validate_events(current_events)?;
        if current_events.tick > world.tick() {
            return Err("Drag events from future tick".into());
        }
        for event in &current_events.events {
            if world
                .entity_lifetime(&event.source)?
                .is_some_and(|v| v.generation == event.source_generation)
                && updated_states
                    .get(&event.source)
                    .or(world.get::<UiDragSourceState>(&event.source)?)
                    .is_some_and(|s| s.revision <= event.expected_revision)
            {
                return Err("Drag delivery has no admitted source revision".into());
            }
        }
    }

    if !has_drag_message {
        if !updated_states.is_empty() {
            out.set_components(updated_states.into_iter().collect())?;
        }
        if current_events.tick != context.tick || !current_events.events.is_empty() {
            out.set_resource(UiDragEvents {
                tick: context.tick,
                events: vec![],
            })?;
        }
        return Ok(());
    }

    let mut events = UiDragEvents {
        tick: context.tick,
        events: vec![],
    };
    for message in &context.input.messages {
        if message.channel != UI_DRAG_CHANNEL {
            continue;
        }
        let accepted = (|| -> Result<UiDragEvent, String> {
            let e = UiDragEvent::deserialize(&message.payload).map_err(|v| v.to_string())?;
            if context.tick > engine_core::MAX_TICK {
                return Err("Invalid UI drag delivery frame".into());
            }
            validate_event_fields(&e)?;
            if e.source != message.entity || e.point.iter().any(|v| !v.is_finite()) {
                return Err("Invalid drag source or point".into());
            }
            let source = world
                .get::<UiDragSource>(&e.source)?
                .ok_or("Absent drag source")?;
            let current_state = updated_states
                .get(&e.source)
                .or(world.get::<UiDragSourceState>(&e.source)?);
            if ((source.disabled
                || world
                    .get::<crate::UiStyle>(&e.source)?
                    .is_some_and(|s| s.disabled))
                && e.kind != UiDragEventKind::Cancel)
                || !payload_matches_read(world, &e, source)?
                || world
                    .entity_lifetime(&e.source)?
                    .is_none_or(|v| v.generation != e.source_generation)
                || current_state.is_none_or(|s| s.revision != e.expected_revision)
                || e.expected_revision >= engine_core::MAX_TICK
            {
                return Err("Stale drag source".into());
            }
            let routing = crate::ui_focus::routing_read(world)?;
            let visible = |id: &str| -> Result<bool, String> {
                let mut current = Some(id);
                for _ in 0..crate::MAX_UI_DEPTH {
                    let Some(id) = current else { return Ok(true) };
                    if world
                        .get::<crate::UiElement>(id)?
                        .is_none_or(|u| !u.visible)
                    {
                        return Ok(false);
                    }
                    current = world
                        .get::<crate::UiLayout>(id)?
                        .and_then(|l| l.parent.as_deref());
                }
                Ok(false)
            };
            if e.kind != UiDragEventKind::Cancel
                && (!visible(&e.source)?
                    || !crate::ui_focus::eligible_read(world, &e.source, &routing)?)
            {
                return Err("Drag source is covered or hidden".into());
            }
            if e.kind == UiDragEventKind::Drop {
                let id = e.target.as_ref().ok_or("Missing drop target")?;
                let target = world.get::<UiDropTarget>(id)?.ok_or("Absent drop target")?;
                if target.disabled
                    || !drop::destination_matches_read(world, &e, target)?
                    || world.get::<crate::UiStyle>(id)?.is_some_and(|s| s.disabled)
                    || !target.accepts.contains(&e.payload.kind)
                    || world.entity_lifetime(id)?.map(|v| v.generation) != e.target_generation
                    || !visible(id)?
                    || !crate::ui_focus::eligible_read(world, id, &routing)?
                {
                    return Err("Stale or incompatible drop target".into());
                }
            } else if e.target.is_some() || e.target_generation.is_some() {
                return Err("Unexpected drag target".into());
            }
            Ok(e)
        })();
        match accepted {
            Ok(e) => {
                let next_rev = updated_states
                    .get(&e.source)
                    .or(world.get::<UiDragSourceState>(&e.source)?)
                    .unwrap()
                    .revision
                    + 1;
                updated_states.insert(e.source.clone(), UiDragSourceState { revision: next_rev });
                events.events.push(e);
            }
            Err(reason) => out.emit("ui.drag_rejected", &message.entity, None, reason),
        }
    }
    if !updated_states.is_empty() {
        out.set_components(updated_states.into_iter().collect())?;
    }
    out.set_resource(events)?;
    Ok(())
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<UiDragSource>(
        UI_DRAG_SOURCE,
        json!({
            "requires": [crate::UI],
            "description": "Pointer drag source; collections emit stable item IDs as payload values with source hashes. Other widgets cannot share ownership. Capture is transient; shared ui_drag transition feedback supplies a bounded identity caption, ghost and type-compatible target/placement marker without game authorization.",
            "fields": {
                "payload": {
                    "kind": "1..96 ASCII tag",
                    "value": "string at most 1024 bytes; on collections replaced with the captured item ID"
                },
                "threshold": "finite 0..128, default 8",
                "disabled": "boolean default false"
            }
        }),
        validate_ui_drag_source,
    )?;
    builder.register_component::<UiDropTarget>(
        UI_DROP_TARGET,
        json!({
            "requires": [crate::UI],
            "fields": {
                "accepts": "1..16 unique payload kinds",
                "item_axis": "null (whole entity, default), horizontal or vertical (collection cells; first quarter before, middle half onto, last quarter after). Drop events retain destination item ID, content hash, axis and placement.",
                "disabled": "boolean default false"
            }
        }),
        validate_ui_drop_target,
    )?;
    builder.register_component::<UiDragSourceState>(
        UI_DRAG_SOURCE_STATE,
        json!({
            "scope": "runtime",
            "requires": [UI_DRAG_SOURCE],
            "fields": {"revision": "integer 0..MAX_TICK"}
        }),
        validate_source_state,
    )?;
    builder.register_resource(UI_DRAG_EVENTS, UiDragEvents::default(), validate_events)?;
    builder
        .model_registry_mut()
        .register_scene_validator("engine.ui_drag.scene@1", |scene| {
            scene
                .entities
                .iter()
                .filter(|(_, e)| e.components.contains_key(UI_DRAG_SOURCE))
                .filter(|(_, e)| {
                    !e.components.contains_key(crate::UI)
                        || e.components.get(crate::UI_WIDGET).is_some_and(|w| {
                            w.pointer("/control/kind").and_then(|v| v.as_str())
                                != Some("collection")
                        })
                        || e.components.contains_key(crate::UI_CONTROL)
                        || e.components
                            .get(crate::UI)
                            .and_then(|u| u.get("action"))
                            .is_some_and(|v| !v.is_null())
                })
                .map(|(id, _)| {
                    engine_model::Diagnostic::new(
                        "ui_drag_owner",
                        format!("/entities/{id}"),
                        "Drag source requires exclusive UI pointer ownership",
                    )
                })
                .collect()
        })?;
    builder
        .model_registry_mut()
        .register_scene_validator("engine.ui_drop.scene@1", drop::scene_diagnostics)?;
    Ok(())
}
