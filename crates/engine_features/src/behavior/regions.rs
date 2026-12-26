//! Independent bounded FSM lanes. Every lane uses the ordinary FSM executor;
//! commands remain serial and signals retain the common next-tick boundary.
use super::*;
mod controls;
pub(super) fn register_controls(registry: &mut BehaviorRegistry) {
    controls::register(registry);
}
use engine_core::{EngineWorld, TickContext};
use engine_model::{Diagnostic, Scene};
use std::collections::BTreeSet;
pub const BEHAVIOR_REGIONS: &str = "engine.behavior_regions@1";
pub const BEHAVIOR_REGIONS_STATE: &str = "engine.behavior_regions_state@1";
pub const MAX_BEHAVIOR_REGIONS: usize = 4;
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BehaviorRegion {
    pub name: String,
    pub behavior: Behavior,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BehaviorRegions {
    pub regions: Vec<BehaviorRegion>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BehaviorRegionState {
    pub name: String,
    pub state: BehaviorState,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BehaviorRegionsState {
    pub paused: bool,
    pub regions: Vec<BehaviorRegionState>,
}

pub fn validate_behavior_regions(source: &BehaviorRegions) -> Result<(), String> {
    if source.regions.is_empty()
        || source.regions.len() > MAX_BEHAVIOR_REGIONS
        || source.regions.iter().any(|r| !validation::name(&r.name))
        || source
            .regions
            .iter()
            .map(|r| &r.name)
            .collect::<BTreeSet<_>>()
            .len()
            != source.regions.len()
        || source
            .regions
            .iter()
            .map(|r| r.behavior.states.len())
            .sum::<usize>()
            > MAX_BEHAVIOR_STATES
        || source
            .regions
            .iter()
            .flat_map(|r| &r.behavior.states)
            .map(|s| s.transitions.len())
            .sum::<usize>()
            > MAX_BEHAVIOR_TRANSITIONS
        || source
            .regions
            .iter()
            .map(|r| r.behavior.bindings.len())
            .sum::<usize>()
            > MAX_BEHAVIOR_BINDINGS
        || source
            .regions
            .iter()
            .map(|r| r.behavior.parameters.len())
            .sum::<usize>()
            > MAX_BEHAVIOR_PARAMETERS
    {
        return Err("Behavior regions require 1..4 unique bounded names and aggregate FSM limits (32 states/parameters/bindings, 128 transitions)".into());
    }
    for r in &source.regions {
        validate_behavior(&r.behavior)?;
    }
    Ok(())
}
pub(super) fn validate_regions_state(state: &BehaviorRegionsState) -> Result<(), String> {
    validate_state(state)
}
pub(super) fn validate_pair_regions(
    source: &BehaviorRegions,
    state: &BehaviorRegionsState,
) -> Result<(), String> {
    validate_pair(source, state)
}
fn validate_state(state: &BehaviorRegionsState) -> Result<(), String> {
    if state.regions.is_empty()
        || state.regions.len() > MAX_BEHAVIOR_REGIONS
        || state.regions.iter().any(|r| !validation::name(&r.name))
        || state
            .regions
            .iter()
            .map(|r| &r.name)
            .collect::<BTreeSet<_>>()
            .len()
            != state.regions.len()
    {
        return Err("Invalid behavior region state names or capacity".into());
    }
    for r in &state.regions {
        validate_behavior_state(&r.state)?;
    }
    Ok(())
}
fn validate_pair(source: &BehaviorRegions, state: &BehaviorRegionsState) -> Result<(), String> {
    validate_behavior_regions(source)?;
    validate_state(state)?;
    if source.regions.len() != state.regions.len() {
        return Err("Behavior region state coverage differs".into());
    }
    for (s, r) in source.regions.iter().zip(&state.regions) {
        if s.name != r.name {
            return Err("Behavior region order/name differs".into());
        }
        validation::validate_pair(&s.behavior, &r.state)?;
    }
    Ok(())
}
fn scene_source(
    registry: &BehaviorRegistry,
    scene: &Scene,
    id: &str,
    source: &BehaviorRegions,
) -> Result<(), String> {
    scene_source_view(
        registry,
        &registry::BehaviorSceneView::Scene(scene),
        id,
        source,
    )
}
fn scene_source_view(
    registry: &BehaviorRegistry,
    view: &registry::BehaviorSceneView<'_, '_>,
    id: &str,
    source: &BehaviorRegions,
) -> Result<(), String> {
    let scene = view.scene();
    validate_behavior_regions(source)?;
    if scene.entities[id].components.contains_key(BEHAVIOR)
        || scene.entities[id].components.contains_key(BEHAVIOR_TREE)
    {
        return Err("FSM, region group and behavior tree are exclusive on one entity".into());
    }
    for r in &source.regions {
        registry.validate_source_view(view, id, &r.behavior, &r.behavior.parameters)?;
    }
    Ok(())
}
pub(super) fn register(b: &mut EngineBuilder) -> Result<(), String> {
    let refs: Vec<_> = (0..MAX_BEHAVIOR_REGIONS)
        .flat_map(|r| {
            (0..MAX_BEHAVIOR_BINDINGS)
                .map(move |i| format!("/regions/{r}/behavior/bindings/{i}/entity_id"))
        })
        .collect();
    b.register_component::<BehaviorRegions>(BEHAVIOR_REGIONS,json!({
        "description":"Independent named FSM regions on one entity. Authored region order, serial callbacks, one transition per region per tick, independent parameters/clocks and next-tick targeted signals. Exclusive with FSM/tree.",
        "entity_references":refs,"limits":{"regions":4,"total_states":32,"total_transitions":128,"total_parameters":32,"total_bindings":32,"owners_including_single_fsms":128},
        "fields":{"regions":"ordered array {name,behavior: complete engine.behavior@1 graph}"}}),validate_behavior_regions)?;
    b.register_component::<BehaviorRegionsState>(BEHAVIOR_REGIONS_STATE,json!({"scope":"runtime","requires":[BEHAVIOR_REGIONS],"description":"Group pause and exact ordered per-region FSM state; restoration never repeats entry effects."}),validate_state)?;
    let registry = b.extension::<BehaviorRegistry>().unwrap().clone();
    b.model_registry_mut().register_context_scene_validator(
        "engine.behavior_regions.scene@1",
        move |context| {
            let view = registry::BehaviorSceneView::Context(context);
            let mut errors = Vec::new();
            let mut count = 0;
            for (id, e) in &context.scene().entities {
                if e.components.contains_key(BEHAVIOR) {
                    count += 1;
                }
                if e.components.contains_key(BEHAVIOR_REGIONS) {
                    count += 1;
                    if let Ok(source) = view.component::<BehaviorRegions>(id, BEHAVIOR_REGIONS)
                        && let Err(error) = scene_source_view(&registry, &view, id, &source)
                    {
                        errors.push(Diagnostic::new(
                            "behavior_regions_contract",
                            format!("/entities/{id}/components/{BEHAVIOR_REGIONS}"),
                            error,
                        ));
                    }
                }
            }
            if count > MAX_BEHAVIORS {
                errors.push(Diagnostic::new(
                    "behavior_capacity",
                    "/entities",
                    "At most 128 FSM/region owners",
                ));
            }
            errors
        },
    )?;
    b.register_component_clock_fields::<BehaviorRegionsState>(
        BEHAVIOR_REGIONS_STATE,
        engine_core::ClockFields::new(&[
            "/regions/*/state/entered_tick",
            "/regions/*/state/hierarchy/*/entered_tick",
        ]),
    )?;
    Ok(())
}
pub fn inspect_behavior_regions(w: &EngineWorld, id: &str) -> Result<BehaviorRegionsState, String> {
    let source = w
        .get::<BehaviorRegions>(id)
        .ok_or("Entity has no behavior regions")?;
    let state = w
        .get::<BehaviorRegionsState>(id)
        .ok_or("Behavior regions state missing")?;
    validate_pair(source, state)?;
    Ok(state.clone())
}
pub(super) fn read_state(
    w: &EngineWorld,
    id: &str,
    region: Option<&str>,
) -> Result<BehaviorState, String> {
    match region {
        None => inspect_behavior(w, id),
        Some(name) => inspect_behavior_regions(w, id)?
            .regions
            .into_iter()
            .find(|r| r.name == name)
            .map(|r| r.state)
            .ok_or("Unknown behavior region".into()),
    }
}
pub(super) fn publish_state(
    w: &mut EngineWorld,
    id: &str,
    region: Option<&str>,
    state: BehaviorState,
) -> Result<(), String> {
    validation::validate_behavior_state(&state)?;
    if let Some(name) = region {
        // Preserve changes to other regions made by earlier callbacks.
        let mut group = inspect_behavior_regions(w, id)?;
        group
            .regions
            .iter_mut()
            .find(|r| r.name == name)
            .ok_or("Unknown behavior region")?
            .state = state;
        validate_state(&group)?;
        if let Some(current) = w.get_mut::<BehaviorRegionsState>(id) {
            *current = group;
            Ok(())
        } else {
            w.insert(id, group)
        }
    } else if let Some(current) = w.get_mut::<BehaviorState>(id) {
        *current = state;
        Ok(())
    } else {
        w.insert(id, state)
    }
}
pub fn pause_behavior_region(
    w: &mut EngineWorld,
    id: &str,
    name: &str,
    paused: bool,
) -> Result<(), String> {
    let mut state = read_state(w, id, Some(name))?;
    state.paused = paused;
    publish_state(w, id, Some(name), state)
}
pub fn pause_behavior_regions(w: &mut EngineWorld, id: &str, paused: bool) -> Result<(), String> {
    let mut state = inspect_behavior_regions(w, id)?;
    state.paused = paused;
    w.insert(id, state)
}
pub fn set_behavior_region_parameter(
    w: &mut EngineWorld,
    id: &str,
    region: &str,
    name: &str,
    value: BehaviorValue,
) -> Result<(), String> {
    value.validate()?;
    let source = w
        .get::<BehaviorRegions>(id)
        .ok_or("Entity has no regions")?
        .clone();
    let graph = &source
        .regions
        .iter()
        .find(|r| r.name == region)
        .ok_or("Unknown behavior region")?
        .behavior;
    let mut state = read_state(w, id, Some(region))?;
    if state
        .parameters
        .get(name)
        .is_none_or(|v| v.value_type() != value.value_type())
    {
        return Err("Region parameter must exist with its original type".into());
    }
    state.parameters.insert(name.into(), value);
    runtime::registry(w)?.validate_source(&w.scene()?, id, graph, &state.parameters)?;
    publish_state(w, id, Some(region), state)
}
pub fn emit_behavior_region_signal(
    w: &mut EngineWorld,
    source: &str,
    target: &str,
    region: &str,
    name: &str,
) -> Result<u64, String> {
    if !w
        .get::<BehaviorRegions>(target)
        .is_some_and(|s| s.regions.iter().any(|r| r.name == region))
    {
        return Err("Target behavior region does not exist".into());
    }
    runtime::emit_signal(w, source, Some(target), Some(region), name)
}
pub(super) fn initialize_with_scene(
    w: &mut EngineWorld,
    shared_scene: &mut Option<Scene>,
) -> Result<(), String> {
    if !w.has_component_type::<BehaviorRegions>() {
        return Ok(());
    }
    let ids = w.query::<BehaviorRegions>();
    if ids.is_empty() {
        return Ok(());
    }
    let scene = match shared_scene {
        Some(scene) => scene,
        None => shared_scene.insert(w.scene()?),
    };
    let registry = runtime::registry(w)?;
    for id in ids {
        let source = w.get::<BehaviorRegions>(&id).unwrap().clone();
        scene_source(&registry, scene, &id, &source)?;
        for r in &source.regions {
            for action in behavior_input_actions(&r.behavior) {
                if !w.has_action(&action) {
                    return Err(format!("Unknown behavior input action {action}"));
                }
            }
        }
        if let Some(state) = w.get::<BehaviorRegionsState>(&id) {
            validate_pair(&source, state)?;
        } else {
            let regions = source
                .regions
                .iter()
                .map(|r| {
                    Ok(BehaviorRegionState {
                        name: r.name.clone(),
                        state: runtime::initial(&r.behavior, w.tick())?,
                    })
                })
                .collect::<Result<_, String>>()?;
            w.insert(
                &id,
                BehaviorRegionsState {
                    paused: false,
                    regions,
                },
            )?;
        }
    }
    Ok(())
}
pub(super) fn update(
    w: &mut EngineWorld,
    ctx: &TickContext,
    delivered: &[BehaviorSignal],
) -> Result<(), String> {
    if !w.has_component_type::<BehaviorRegions>() {
        return Ok(());
    }
    let ids = w.query::<BehaviorRegions>();
    if ids.is_empty() {
        return Ok(());
    }
    let registry = runtime::registry(w)?;
    for id in ids {
        let source = w.get::<BehaviorRegions>(&id).unwrap().clone();
        for region in &source.regions {
            let group = inspect_behavior_regions(w, &id)?;
            let state = group
                .regions
                .iter()
                .find(|r| r.name == region.name)
                .unwrap()
                .state
                .clone();
            let signals: Vec<_> = delivered
                .iter()
                .filter(|s| {
                    s.target.as_deref().is_none_or(|t| t == id)
                        && s.region.as_deref().is_none_or(|r| r == region.name)
                })
                .cloned()
                .collect();
            let state = runtime::step_one(
                w,
                state,
                &runtime::StepOneContext {
                    id: &id,
                    source: &region.behavior,
                    registry: &registry,
                    delivered: &signals,
                    context: ctx,
                    region: Some(&region.name),
                    paused: group.paused,
                },
            )?;
            publish_state(w, &id, Some(&region.name), state)?;
        }
    }
    Ok(())
}
pub(super) fn validate_world_with_scene(
    w: &EngineWorld,
    shared_scene: &mut Option<Scene>,
) -> Result<(), String> {
    if !w.has_component_type::<BehaviorRegions>() {
        return Ok(());
    }
    let count = w.iter::<BehaviorRegions>().count();
    if count == 0 {
        return Ok(());
    }
    if count + w.iter::<Behavior>().count() > MAX_BEHAVIORS {
        return Err("Behavior owner capacity exceeded".into());
    }
    let scene = match shared_scene {
        Some(scene) => scene,
        None => shared_scene.insert(w.scene()?),
    };
    let registry = runtime::registry(w)?;
    for (id, source) in w.iter::<BehaviorRegions>() {
        let state = inspect_behavior_regions(w, id)?;
        scene_source(&registry, scene, id, source)?;
        for (s, r) in source.regions.iter().zip(&state.regions) {
            runtime::validate_instance(w, &registry, scene, id, &s.behavior, &r.state)?;
        }
    }
    Ok(())
}
