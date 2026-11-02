//! Transient single-finger collection arbitration. Hosts publish only guarded
//! widget edits and the existing ordered drag messages, never device clocks.
use super::*;

pub const UI_COLLECTION_TOUCH_HOLD_MS: u64 = 350;
const SLOP: f32 = 8.;
const DECELERATION: f32 = 0.004; // CSS pixels per millisecond squared.

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UiCollectionTouchButton {
    pub item: String,
    pub id: String,
    /// Collection-local rectangle, shared with the paint report.
    pub rect: [f32; 4],
    pub disabled: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UiCollectionTouchObservation {
    pub entity: String,
    pub generation: u64,
    pub source: String,
    pub rect: [f32; 4],
    pub clip: [f32; 4],
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clip_masks: Vec<crate::UiResolvedMask>,
    pub enabled: bool,
    pub drag_enabled: bool,
    pub cells: Vec<UiDragCell>,
    #[serde(default)]
    pub buttons: Vec<UiCollectionTouchButton>,
    pub scroll: f32,
    pub scroll_max: f32,
}
impl UiCollectionTouchObservation {
    pub fn from_layout(report: &UiLayoutReport, entity: &str) -> Option<Self> {
        let e = report.elements.get(entity)?;
        let crate::UiValue::Collection(value) = &e.widget.as_ref()?.value else {
            return None;
        };
        let view = e.collection.as_ref()?;
        Some(Self {
            entity: entity.into(),
            generation: *report.routing.lifetimes.get(entity)?,
            source: value.source.clone(),
            rect: e.rect,
            clip: e.clip,
            clip_masks: e.clip_masks.clone(),
            enabled: e.visible
                && e.interactive
                && report
                    .routing
                    .eligible_controls
                    .iter()
                    .any(|id| id == entity),
            drag_enabled: e.drag_source.as_ref().is_some_and(|s| !s.source.disabled),
            cells: view
                .cells
                .iter()
                .map(|c| UiDragCell {
                    id: c.id.clone(),
                    rect: c.rect,
                    disabled: c.disabled,
                })
                .collect(),
            buttons: view
                .cells
                .iter()
                .flat_map(|cell| {
                    cell.buttons.iter().map(|b| UiCollectionTouchButton {
                        item: cell.id.clone(),
                        id: b.id.clone(),
                        disabled: b.disabled,
                        rect: [
                            cell.rect[0] + b.rect[0],
                            cell.rect[1] + b.rect[1],
                            b.rect[2],
                            b.rect[3],
                        ],
                    })
                })
                .collect(),
            scroll: view.scroll,
            scroll_max: view.scroll_max,
        })
    }
    fn hit(&self, point: [f32; 2]) -> Option<&UiDragCell> {
        if !contains(self.rect, point)
            || !contains(self.clip, point)
            || !crate::ui_masks_contain(&self.clip_masks, point)
        {
            return None;
        }
        let local = [point[0] - self.rect[0], point[1] - self.rect[1]];
        self.cells.iter().find(|c| contains(c.rect, local))
    }
    fn hit_button(&self, point: [f32; 2]) -> Option<&UiCollectionTouchButton> {
        if !contains(self.rect, point)
            || !contains(self.clip, point)
            || !crate::ui_masks_contain(&self.clip_masks, point)
        {
            return None;
        }
        let local = [point[0] - self.rect[0], point[1] - self.rect[1]];
        self.buttons.iter().find(|b| contains(b.rect, local))
    }
    fn valid(&self) -> bool {
        if crate::validate_ui_masks(&self.clip_masks).is_err() {
            return false;
        }
        entity_id(&self.entity)
            && self.generation <= engine_core::MAX_TICK
            && self.source.len() == 64
            && self.source.bytes().all(|c| c.is_ascii_hexdigit())
            && self.cells.len() <= crate::MAX_COLLECTION_CELLS
            && self
                .rect
                .iter()
                .chain(&self.clip)
                .all(|v| v.is_finite() && v.abs() <= 1_000_000.)
            && self.cells.iter().all(|c| {
                !c.id.is_empty()
                    && c.id.len() <= 96
                    && !c.id.chars().any(char::is_control)
                    && c.rect
                        .iter()
                        .all(|v| v.is_finite() && v.abs() <= 1_000_000.)
            })
            && self.buttons.len() <= crate::MAX_COLLECTION_CELLS * 3
            && self.buttons.iter().all(|b| {
                crate::ui_collection_presentation::button_id(&b.id)
                    && self.cells.iter().any(|c| c.id == b.item)
                    && b.rect
                        .iter()
                        .all(|v| v.is_finite() && v.abs() <= 1_000_000.)
            })
            && self.scroll.is_finite()
            && self.scroll_max.is_finite()
            && self.scroll >= 0.
            && self.scroll <= self.scroll_max
            && self.scroll_max <= 4_194_304.
    }
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiCollectionTouchPhase {
    #[default]
    Idle,
    Pending,
    Scroll,
    Drag,
    Coast,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UiCollectionTouchState {
    pub entity: Option<String>,
    pub pointer: Option<String>,
    pub phase: UiCollectionTouchPhase,
    generation: u64,
    source: String,
    item: Option<String>,
    button: Option<String>,
    button_disabled: bool,
    origin: [f32; 2],
    point: [f32; 2],
    started: u64,
    last: u64,
    moved: u64,
    velocity: f32,
}
impl UiCollectionTouchState {
    pub fn pressed_button(&self) -> Option<(&str, &str)> {
        (self.phase == UiCollectionTouchPhase::Pending && !self.button_disabled).then_some(())?;
        Some((self.item.as_deref()?, self.button.as_deref()?))
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum UiCollectionTouchCommand {
    Down {
        pointer: String,
        point: [f32; 2],
        elapsed_ms: u64,
    },
    Move {
        pointer: String,
        point: [f32; 2],
        elapsed_ms: u64,
    },
    Up {
        pointer: String,
        point: [f32; 2],
        elapsed_ms: u64,
    },
    Frame {
        elapsed_ms: u64,
    },
    Cancel,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UiCollectionTouchOutput {
    pub handled: bool,
    pub entity: Option<String>,
    pub scroll_delta: f32,
    pub select: Option<String>,
    pub activate: Option<crate::UiCollectionActivation>,
    pub drag: Vec<UiDragCommand>,
}
fn reset(state: &mut UiCollectionTouchState, out: &mut UiCollectionTouchOutput) {
    if state.phase == UiCollectionTouchPhase::Drag {
        out.drag.push(UiDragCommand::Cancel);
    }
    *state = UiCollectionTouchState::default();
}
fn scroll(
    observation: &UiCollectionTouchObservation,
    delta: f32,
    out: &mut UiCollectionTouchOutput,
) {
    out.scroll_delta =
        (observation.scroll + delta).clamp(0., observation.scroll_max) - observation.scroll;
}
/// Pure policy. Deliver outputs in order, then resample the resulting device
/// draft next frame. Cancel/discard on blur, load and session replacement.
pub fn ui_collection_touch_transition(
    observation: Option<&UiCollectionTouchObservation>,
    state: &mut UiCollectionTouchState,
    command: UiCollectionTouchCommand,
) -> UiCollectionTouchOutput {
    use UiCollectionTouchPhase::*;
    let mut out = UiCollectionTouchOutput {
        entity: state.entity.clone(),
        ..Default::default()
    };
    if matches!(command, UiCollectionTouchCommand::Cancel) {
        out.handled = state.entity.is_some();
        reset(state, &mut out);
        return out;
    }
    // Another finger cannot invalidate or steal the existing capture, even on
    // another collection. Host cancellation is explicit and pointer-filtered.
    if let Some(owner) = &state.pointer {
        let incoming = match &command {
            UiCollectionTouchCommand::Down { pointer, .. }
            | UiCollectionTouchCommand::Move { pointer, .. }
            | UiCollectionTouchCommand::Up { pointer, .. } => Some(pointer),
            _ => None,
        };
        if incoming.is_some_and(|p| p != owner) {
            return out;
        }
    }
    let Some(o) =
        observation.filter(|o| o.valid() && o.enabled && o.clip[2] > 0. && o.clip[3] > 0.)
    else {
        reset(state, &mut out);
        return out;
    };
    if matches!(command, UiCollectionTouchCommand::Down { .. }) && state.phase == Coast {
        reset(state, &mut out);
    }
    let coherent = match state.phase {
        Idle => state.entity.is_none() && state.pointer.is_none(),
        Coast => state.entity.is_some() && state.pointer.is_none(),
        _ => state.entity.is_some() && state.pointer.is_some(),
    };
    if !coherent
        || state.started > state.last
        || state.moved > state.last
        || state.last > engine_core::MAX_TICK
        || state.entity.as_ref().is_some_and(|id| {
            id != &o.entity || state.generation != o.generation || state.source != o.source
        })
        || !state.velocity.is_finite()
        || state.velocity.abs() > 3.
        || state
            .point
            .iter()
            .chain(&state.origin)
            .any(|v| !v.is_finite() || v.abs() > 1_000_000.)
        || state
            .pointer
            .as_ref()
            .is_some_and(|p| p.is_empty() || p.len() > 96)
        || state
            .item
            .as_ref()
            .is_some_and(|i| i.is_empty() || i.len() > 96)
    {
        reset(state, &mut out);
        return out;
    }
    let (time, sample) = match &command {
        UiCollectionTouchCommand::Down {
            elapsed_ms,
            pointer,
            point,
        }
        | UiCollectionTouchCommand::Move {
            elapsed_ms,
            pointer,
            point,
        }
        | UiCollectionTouchCommand::Up {
            elapsed_ms,
            pointer,
            point,
        } => (*elapsed_ms, Some((pointer, point))),
        UiCollectionTouchCommand::Frame { elapsed_ms } => (*elapsed_ms, None),
        _ => unreachable!(),
    };
    if time > engine_core::MAX_TICK
        || (state.entity.is_some() && time < state.last)
        || sample.is_some_and(|(p, v)| {
            p.is_empty() || p.len() > 96 || v.iter().any(|v| !v.is_finite() || v.abs() > 1_000_000.)
        })
    {
        reset(state, &mut out);
        return out;
    }
    if let UiCollectionTouchCommand::Down { pointer, point, .. } = command {
        if state.pointer.is_some()
            || !contains(o.rect, point)
            || !contains(o.clip, point)
            || !crate::ui_masks_contain(&o.clip_masks, point)
        {
            return out;
        }
        *state = UiCollectionTouchState {
            entity: Some(o.entity.clone()),
            pointer: Some(pointer),
            phase: Pending,
            generation: o.generation,
            source: o.source.clone(),
            item: o.hit(point).filter(|c| !c.disabled).map(|c| c.id.clone()),
            button: o.hit_button(point).map(|b| b.id.clone()),
            button_disabled: o.hit_button(point).is_some_and(|b| b.disabled),
            origin: point,
            point,
            started: time,
            last: time,
            moved: time,
            velocity: 0.,
        };
        out.entity = state.entity.clone();
        out.handled = true;
        return out;
    }
    if state.entity.is_none() || sample.is_some_and(|(p, _)| Some(p) != state.pointer.as_ref()) {
        return out;
    }
    out.handled = true;
    let dt = time - state.last;
    if dt > 250 && state.phase == Coast {
        reset(state, &mut out);
        return out;
    }
    // Promotion uses the last observed point. A first large Move must scroll,
    // even if the device delivered it after a long stall without hold frames.
    if matches!(command, UiCollectionTouchCommand::Frame { .. })
        && state.phase == Pending
        && time - state.started >= UI_COLLECTION_TOUCH_HOLD_MS
        && o.drag_enabled
        && state.item.is_some()
        && state.button.is_none()
    {
        // Do not recapture a different cell after external scrolling/recycling.
        if o.hit(state.origin).map(|c| &c.id) != state.item.as_ref() {
            reset(state, &mut out);
            return out;
        }
        let pointer = state.pointer.clone().unwrap();
        state.phase = Drag;
        out.drag.push(UiDragCommand::Down {
            entity: o.entity.clone(),
            pointer: pointer.clone(),
            point: state.origin,
        });
        out.drag.push(UiDragCommand::Activate { pointer });
    }
    let up = matches!(&command, UiCollectionTouchCommand::Up { .. });
    match command {
        UiCollectionTouchCommand::Move { pointer, point, .. }
        | UiCollectionTouchCommand::Up { pointer, point, .. } => {
            let distance = (point[0] - state.origin[0])
                .abs()
                .max((point[1] - state.origin[1]).abs());
            if state.phase == Pending && distance >= SLOP {
                state.phase = Scroll;
            }
            match state.phase {
                Scroll => {
                    let delta = state.point[1] - point[1];
                    scroll(o, delta, &mut out);
                    if delta != 0. {
                        state.velocity =
                            (delta / (time - state.moved).max(1) as f32).clamp(-3., 3.);
                        state.moved = time;
                    }
                    if out.scroll_delta != delta && delta != 0. {
                        state.velocity = 0.;
                    }
                }
                Drag => out.drag.push(if up {
                    UiDragCommand::Up { pointer, point }
                } else {
                    UiDragCommand::Move { pointer, point }
                }),
                _ => {}
            }
            state.point = point;
            if up {
                if state.phase == Pending
                    && distance < SLOP
                    && o.hit(point)
                        .is_some_and(|c| !c.disabled && Some(&c.id) == state.item.as_ref())
                {
                    if let Some(button) = &state.button {
                        if !state.button_disabled
                            && o.hit_button(point).is_some_and(|b| {
                                !b.disabled
                                    && &b.id == button
                                    && Some(&b.item) == state.item.as_ref()
                            })
                        {
                            out.activate = Some(crate::UiCollectionActivation {
                                owner_generation: state.generation,
                                source: state.source.clone(),
                                item: state.item.clone().unwrap(),
                                button: button.clone(),
                            });
                        }
                    } else if o.hit_button(point).is_none() {
                        out.select = state.item.clone();
                    }
                }
                if state.phase == Scroll && time - state.moved <= 80 && state.velocity.abs() > 0.02
                {
                    state.phase = Coast;
                    state.pointer = None;
                } else {
                    *state = UiCollectionTouchState::default();
                    return out;
                }
            }
        }
        UiCollectionTouchCommand::Frame { .. } if state.phase == Coast => {
            let step = (dt.min(50) as f32).min(state.velocity.abs() / DECELERATION);
            let sign = state.velocity.signum();
            let delta = state.velocity * step - sign * 0.5 * DECELERATION * step * step;
            scroll(o, delta, &mut out);
            state.velocity = sign * (state.velocity.abs() - DECELERATION * step).max(0.);
            if state.velocity.abs() < 0.02 || (out.scroll_delta - delta).abs() > 0.01 {
                reset(state, &mut out);
                return out;
            }
        }
        _ => {}
    }
    state.last = time;
    out
}
