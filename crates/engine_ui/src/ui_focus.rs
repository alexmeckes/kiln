//! Authored modal boundaries and transient, device-owned focus transitions.
use crate::{UI_LAYOUT, UiLayout, UiLayoutReport, ui_source::UiSource};
use engine_core::{Component, EngineBuilder};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
pub const UI_FOCUS_SCOPE: &str = "engine.ui_focus_scope@1";
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct UiFocusScope {
    pub active: bool,
    pub modal: bool,
    pub order: i32,
    pub default_focus: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub back_action: Option<String>,
}
impl Default for UiFocusScope {
    fn default() -> Self {
        Self {
            active: true,
            modal: true,
            order: 0,
            default_focus: None,
            back_action: None,
        }
    }
}
impl crate::ui_source::UiComponent for UiFocusScope {
    fn numbers_are_finite(&self) -> bool {
        true
    }
}
pub fn validate_ui_focus_scope(scope: &UiFocusScope) -> Result<(), String> {
    if scope.default_focus.as_ref().is_some_and(|v| {
        !(v.len() == 36
            && v.bytes().enumerate().all(|(i, c)| {
                if [8, 13, 18, 23].contains(&i) {
                    c == b'-'
                } else {
                    c.is_ascii_digit() || (b'a'..=b'f').contains(&c)
                }
            }))
    }) {
        return Err("Default focus must be an entity UUID".into());
    }
    if let Some(action) = &scope.back_action
        && (!scope.modal
            || action.is_empty()
            || action.len() > 96
            || action.chars().any(char::is_control))
    {
        return Err("UI scope back action requires a modal scope and a bounded action name".into());
    }
    Ok(())
}
pub(crate) fn validate_actions(world: &engine_core::EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<UiFocusScope>() {
        return Ok(());
    }
    for (id, scope) in world.iter::<UiFocusScope>() {
        if let Some(action) = &scope.back_action
            && !world.has_action(action)
        {
            return Err(format!(
                "UI scope {id} references unregistered back action {action}"
            ));
        }
    }
    Ok(())
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<UiFocusScope>(
        UI_FOCUS_SCOPE,
        json!({
            "requires": [crate::UI],
            "entity_references": ["/default_focus"],
            "description": "Active, visible focus boundary in the UI hierarchy. Deeper scopes take precedence; equal depths use order then UUID. Device focus history is transient. A modal's back_action is pulsed once when Escape/Back reaches it.",
            "fields": {
                "active": {"type": "boolean", "default": true},
                "modal": {"type": "boolean", "default": true},
                "order": {"type": "integer", "default": 0},
                "default_focus": {"type": "string_or_null", "format": "uuid", "default": null},
                "back_action": {"type": "string_or_null", "format": "registered action", "default": null}
            }
        }),
        validate_ui_focus_scope,
    )?;
    builder.model_registry_mut().register_scene_validator(
        "engine.ui_focus_scope.scene@1",
        |scene| match routing(UiSource::Scene(scene)) {
            Ok(_) => vec![],
            Err(message) => vec![engine_model::Diagnostic::new(
                "ui_focus_scope",
                "/entities",
                message,
            )],
        },
    )?;
    Ok(())
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct UiFocusRouting {
    pub active_scopes: Vec<String>,
    pub active_modal: Option<String>,
    pub eligible_controls: Vec<String>,
    pub default_focus: Option<String>,
    pub lifetimes: BTreeMap<String, u64>,
    pub restorable_controls: Vec<String>,
}
fn ancestry(source: UiSource<'_>, id: &str) -> Result<Vec<String>, String> {
    let mut path = vec![];
    let mut current = Some(id.to_owned());
    while let Some(id) = current {
        if path.len() >= 32 || path.contains(&id) {
            return Err("UI focus ancestry is cyclic or exceeds 32 levels".into());
        }
        path.push(id.clone());
        current = source
            .component::<UiLayout>(&id, UI_LAYOUT)?
            .and_then(|v| v.parent.clone());
    }
    Ok(path)
}
// Scope admission reads current intent, not UiState's presentation sample from
// the previous features.ui pass. A scope opened before widgets must block queued
// background edits in that very tick.
fn scope_visible(source: UiSource<'_>, id: &str) -> Result<bool, String> {
    for ancestor in ancestry(source, id)? {
        let ui = source
            .component::<crate::UiElement>(&ancestor, crate::UI)?
            .ok_or("UI scope ancestor requires a UI element")?;
        if !ui.visible {
            return Ok(false);
        }
    }
    Ok(true)
}
pub(crate) fn routing(source: UiSource<'_>) -> Result<UiFocusRouting, String> {
    routing_for_ids(source, &source.ui_ids())
}

fn routing_for_ids(source: UiSource<'_>, ids: &[&str]) -> Result<UiFocusRouting, String> {
    if ids.len() > crate::MAX_UI_ELEMENTS {
        return Err("UI focus routing exceeds 1024 elements".into());
    }
    if let UiSource::World(world) = source
        && !world.has_component_type::<UiFocusScope>()
    {
        return Ok(UiFocusRouting::default());
    }
    let mut scopes = vec![];
    for id in ids.iter().copied() {
        if let Some(scope) = source.component::<UiFocusScope>(id, UI_FOCUS_SCOPE)? {
            validate_ui_focus_scope(&scope)?;
            if let Some(target) = &scope.default_focus
                && (!source.has_ui(target) || !ancestry(source, target)?.contains(&id.to_string()))
            {
                return Err(format!(
                    "UI scope {id} default focus must be a UI descendant"
                ));
            }
            if scope.active && scope_visible(source, id)? {
                scopes.push((
                    scope.order,
                    ancestry(source, id)?.len(),
                    id.to_owned(),
                    scope.into_owned(),
                ));
            }
        }
    }
    scopes.sort_by(|a, b| (&a.1, &a.0, &a.2).cmp(&(&b.1, &b.0, &b.2)));
    let modal_id = scopes.iter().rev().find(|v| v.3.modal).map(|v| v.2.clone());
    let top = scopes
        .iter()
        .rev()
        .find(|v| {
            modal_id
                .as_ref()
                .is_none_or(|modal| ancestry(source, &v.2).is_ok_and(|path| path.contains(modal)))
        })
        .map(|v| v.2.clone());
    if let Some(top) = top {
        let path = ancestry(source, &top)?;
        scopes.retain(|v| path.contains(&v.2));
    }
    let modal = scopes.iter().rev().find(|v| v.3.modal);
    Ok(UiFocusRouting {
        active_scopes: scopes.iter().map(|v| v.2.clone()).collect(),
        active_modal: modal.map(|v| v.2.clone()),
        default_focus: scopes.last().and_then(|v| v.3.default_focus.clone()),
        eligible_controls: vec![],
        lifetimes: BTreeMap::new(),
        restorable_controls: vec![],
    })
}
pub(crate) fn eligible(
    source: UiSource<'_>,
    id: &str,
    route: &UiFocusRouting,
) -> Result<bool, String> {
    Ok(route
        .active_modal
        .as_ref()
        .is_none_or(|modal| ancestry(source, id).is_ok_and(|path| path.contains(modal))))
}
fn ancestry_read(world: &engine_core::ReadWorld<'_>, id: &str) -> Result<Vec<String>, String> {
    let mut path = vec![];
    let mut current = Some(id.to_owned());
    while let Some(id) = current {
        if path.len() >= 32 || path.contains(&id) {
            return Err("UI focus ancestry is cyclic or exceeds 32 levels".into());
        }
        path.push(id.clone());
        current = crate::ui_source::read_world_component::<UiLayout>(world, &id)?
            .and_then(|v| v.parent.clone());
    }
    Ok(path)
}
fn scope_visible_read(world: &engine_core::ReadWorld<'_>, id: &str) -> Result<bool, String> {
    for ancestor in ancestry_read(world, id)? {
        let ui = crate::ui_source::read_world_component::<crate::UiElement>(world, &ancestor)?
            .ok_or("UI scope ancestor requires a UI element")?;
        if !ui.visible {
            return Ok(false);
        }
    }
    Ok(true)
}
pub(crate) fn routing_read(world: &engine_core::ReadWorld<'_>) -> Result<UiFocusRouting, String> {
    let ids: Vec<&str> = world
        .iter::<crate::UiElement>()?
        .map(|(id, _)| id)
        .take(crate::MAX_UI_ELEMENTS + 1)
        .collect();
    if ids.len() > crate::MAX_UI_ELEMENTS {
        return Err("UI focus routing exceeds 1024 elements".into());
    }
    if !world.has_component_type::<UiFocusScope>() {
        return Ok(UiFocusRouting::default());
    }
    let mut scopes = vec![];
    for id in ids {
        if let Some(scope) = crate::ui_source::read_world_component::<UiFocusScope>(world, id)? {
            validate_ui_focus_scope(&scope)?;
            if let Some(target) = &scope.default_focus
                && (world.get::<crate::UiElement>(target)?.is_none()
                    || !ancestry_read(world, target)?.contains(&id.to_string()))
            {
                return Err(format!(
                    "UI scope {id} default focus must be a UI descendant"
                ));
            }
            if scope.active && scope_visible_read(world, id)? {
                scopes.push((
                    scope.order,
                    ancestry_read(world, id)?.len(),
                    id.to_owned(),
                    scope.into_owned(),
                ));
            }
        }
    }
    scopes.sort_by(|a, b| (&a.1, &a.0, &a.2).cmp(&(&b.1, &b.0, &b.2)));
    let modal_id = scopes.iter().rev().find(|v| v.3.modal).map(|v| v.2.clone());
    let top = scopes
        .iter()
        .rev()
        .find(|v| {
            modal_id.as_ref().is_none_or(|modal| {
                ancestry_read(world, &v.2).is_ok_and(|path| path.contains(modal))
            })
        })
        .map(|v| v.2.clone());
    if let Some(top) = top {
        let path = ancestry_read(world, &top)?;
        scopes.retain(|v| path.contains(&v.2));
    }
    let modal = scopes.iter().rev().find(|v| v.3.modal);
    Ok(UiFocusRouting {
        active_scopes: scopes.iter().map(|v| v.2.clone()).collect(),
        active_modal: modal.map(|v| v.2.clone()),
        default_focus: scopes.last().and_then(|v| v.3.default_focus.clone()),
        eligible_controls: vec![],
        lifetimes: BTreeMap::new(),
        restorable_controls: vec![],
    })
}
pub(crate) fn eligible_read(
    world: &engine_core::ReadWorld<'_>,
    id: &str,
    route: &UiFocusRouting,
) -> Result<bool, String> {
    Ok(route
        .active_modal
        .as_ref()
        .is_none_or(|modal| ancestry_read(world, id).is_ok_and(|path| path.contains(modal))))
}
pub(crate) fn apply(
    source: UiSource<'_>,
    ids: &[&str],
    report: &mut UiLayoutReport,
) -> Result<(), String> {
    let mut route = routing_for_ids(source, ids)?;
    route.restorable_controls = report.focus_order.clone();
    for (id, element) in &mut report.elements {
        let allowed = eligible(source, id, &route)?;
        element.interactive &= allowed;
        if allowed && element.visible {
            route.eligible_controls.push(id.clone());
        }
        let generation = match source {
            UiSource::Scene(_) => 0,
            UiSource::World(world) => world.entity_lifetime(id).map_or(0, |v| v.generation),
        };
        route.lifetimes.insert(id.clone(), generation);
    }
    report
        .focus_order
        .retain(|id| route.eligible_controls.binary_search(id).is_ok());
    if let Some(scope) = route.active_scopes.last() {
        report
            .focus_order
            .retain(|id| ancestry(source, id).is_ok_and(|path| path.contains(scope)));
    }
    route.default_focus = route
        .default_focus
        .filter(|id| report.focus_order.contains(id));
    report.routing = route;
    Ok(())
}
/// Never serialize this into game saves. Reset on load/world/session replacement.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UiFocusState {
    pub focused: Option<String>,
    scopes: Vec<String>,
    history: BTreeMap<String, Option<String>>,
    lifetimes: BTreeMap<String, u64>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum UiFocusCommand {
    Reconcile,
    Next,
    Previous,
    Clear,
    Set(String),
    Direction([f32; 2]),
}
/// Bounded device observation, excluding text, images and other presentation payloads.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UiFocusObservation {
    pub focus_order: Vec<String>,
    pub routing: UiFocusRouting,
    pub rectangles: BTreeMap<String, [f32; 4]>,
}
impl UiFocusObservation {
    pub fn from_layout(report: &UiLayoutReport) -> Self {
        Self {
            focus_order: report.focus_order.clone(),
            routing: report.routing.clone(),
            rectangles: report
                .elements
                .iter()
                .map(|(id, element)| (id.clone(), element.rect))
                .collect(),
        }
    }
}
pub fn ui_focus_transition(
    report: &UiLayoutReport,
    state: &mut UiFocusState,
    command: UiFocusCommand,
) -> Option<String> {
    ui_focus_observation_transition(&UiFocusObservation::from_layout(report), state, command)
}
pub fn ui_focus_observation_transition(
    report: &UiFocusObservation,
    state: &mut UiFocusState,
    command: UiFocusCommand,
) -> Option<String> {
    if report.routing.lifetimes.len() > crate::MAX_UI_ELEMENTS
        || report.routing.eligible_controls.len() > crate::MAX_UI_ELEMENTS
        || report.routing.restorable_controls.len() > crate::MAX_UI_ELEMENTS
        || report
            .focus_order
            .iter()
            .any(|id| !report.rectangles.contains_key(id))
        || report.rectangles.len() > crate::MAX_UI_ELEMENTS
        || report.focus_order.len() > crate::MAX_UI_ELEMENTS
        || report.routing.active_scopes.len() > crate::MAX_UI_DEPTH
        || state.history.len() > crate::MAX_UI_DEPTH
        || state.scopes.len() > crate::MAX_UI_DEPTH
        || state.lifetimes.len() > crate::MAX_UI_ELEMENTS
    {
        *state = UiFocusState::default();
        return None;
    }
    for saved in state.history.values_mut() {
        if saved.as_ref().is_some_and(|id| {
            state.lifetimes.get(id) != report.routing.lifetimes.get(id)
                || !report.routing.restorable_controls.contains(id)
        }) {
            *saved = None;
        }
    }
    if state.focused.as_ref().is_some_and(|id| {
        state.lifetimes.get(id) != report.routing.lifetimes.get(id)
            || !report.routing.restorable_controls.contains(id)
    }) {
        state.focused = None;
    }
    let previous_lifetimes =
        std::mem::replace(&mut state.lifetimes, report.routing.lifetimes.clone());
    let scopes = &report.routing.active_scopes;
    let common = state
        .scopes
        .iter()
        .zip(scopes)
        .take_while(|(a, b)| {
            a == b && previous_lifetimes.get(*a) == report.routing.lifetimes.get(*b)
        })
        .count();
    for scope in state.scopes[common..].iter().rev() {
        if let Some(saved) = state.history.remove(scope) {
            state.focused = if !report.routing.lifetimes.contains_key(scope)
                || previous_lifetimes.get(scope) == report.routing.lifetimes.get(scope)
            {
                saved
            } else {
                None
            };
        }
    }
    for scope in &scopes[common..] {
        state.history.insert(scope.clone(), state.focused.clone());
        state.focused = report.routing.default_focus.clone();
    }
    state.scopes = scopes.clone();
    let order = &report.focus_order;
    // Prune invalid restoration targets while they are absent, so reusing an ID
    // cannot resurrect a stale device focus receipt.
    for saved in state.history.values_mut() {
        if saved
            .as_ref()
            .is_some_and(|id| !report.rectangles.contains_key(id))
        {
            *saved = None;
        }
    }
    if state.focused.as_ref().is_some_and(|id| !order.contains(id)) {
        state.focused = report
            .routing
            .default_focus
            .clone()
            .or_else(|| order.first().cloned());
    }
    match command {
        UiFocusCommand::Clear => {
            if report.routing.active_modal.is_none() {
                state.focused = None;
            }
        }
        UiFocusCommand::Set(id) => {
            if order.contains(&id) {
                state.focused = Some(id)
            }
        }
        UiFocusCommand::Next | UiFocusCommand::Previous => {
            if !order.is_empty() {
                let previous = matches!(command, UiFocusCommand::Previous);
                let index = state
                    .focused
                    .as_ref()
                    .and_then(|v| order.iter().position(|id| id == v));
                let next = index.map_or(if previous { order.len() - 1 } else { 0 }, |i| {
                    if previous {
                        (i + order.len() - 1) % order.len()
                    } else {
                        (i + 1) % order.len()
                    }
                });
                state.focused = Some(order[next].clone());
            }
        }
        UiFocusCommand::Direction(direction) => {
            let origin = state
                .focused
                .as_ref()
                .and_then(|id| report.rectangles.get(id))
                .map(|e| [e[0] + e[2] / 2., e[1] + e[3] / 2.]);
            if let Some(origin) = origin {
                state.focused = order
                    .iter()
                    .filter_map(|id| {
                        let e = report.rectangles.get(id)?;
                        let delta = [e[0] + e[2] / 2. - origin[0], e[1] + e[3] / 2. - origin[1]];
                        let forward = delta[0] * direction[0] + delta[1] * direction[1];
                        (forward > 0.).then_some((id, delta[0] * delta[0] + delta[1] * delta[1]))
                    })
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|v| v.0.clone())
                    .or_else(|| state.focused.clone());
            } else {
                state.focused = order.first().cloned();
            }
        }
        UiFocusCommand::Reconcile => {
            if state.focused.is_none() && !report.routing.active_scopes.is_empty() {
                state.focused = report
                    .routing
                    .default_focus
                    .clone()
                    .or_else(|| order.first().cloned());
            }
        }
    }
    state.focused.clone()
}
