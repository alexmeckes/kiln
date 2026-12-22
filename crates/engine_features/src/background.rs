//! Reduced offscreen models. Callbacks are pure typed value transformations, not
//! hidden ECS/physics worlds. Session membership owns when each model advances.
mod registry;
use crate::{SceneLayerState, SessionContext, WORLD, WorldDefinition};
use bevy_ecs::prelude::Component;
use engine_core::{
    EngineBuilder, EngineWorld, MAX_TICK, SystemDescriptor, TickContext, canonical_hash,
};
pub use registry::{BackgroundModels, RateChannel, RateModel};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const WORLD_BACKGROUND: &str = "engine.world_background@1";
pub const BACKGROUND_STATE: &str = "engine.background_state@1";
pub const BACKGROUND_MODELS: &str = "engine.background_models@1";
const MAX_REGIONS: usize = 32;
const MAX_STATE_BYTES: usize = 512 * 1024;

#[derive(Component, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct WorldBackground {
    pub regions: BTreeMap<String, BackgroundRegion>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BackgroundRegion {
    pub model: String,
    pub period_ticks: u32,
    pub initial: Value,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BackgroundRecord {
    pub value: Value,
    pub pending_ticks: u32,
    pub simulated_ticks: u64,
    pub revision: u64,
    pub loaded: bool,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BackgroundState {
    pub world_id: String,
    pub source: WorldBackground,
    pub source_hash: String,
    pub completed_tick: Option<u64>,
    pub regions: BTreeMap<String, BackgroundRecord>,
}
fn uuid(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|v| v.to_string() == id)
}
fn value_valid(value: &Value) -> Result<(), String> {
    let _ = canonical_hash(value)?;
    if crate::json_exceeds_limit(value, 16 * 1024)? {
        return Err("Each background model value is limited to 16 KiB".into());
    }
    Ok(())
}
pub fn validate_source(source: &WorldBackground) -> Result<(), String> {
    if source.regions.is_empty() || source.regions.len() > MAX_REGIONS {
        return Err("Background policy requires 1..32 regions".into());
    }
    for (id, region) in &source.regions {
        if !uuid(id)
            || region.model.is_empty()
            || region.model.len() > 128
            || region.model.chars().any(char::is_control)
            || !(1..=3600).contains(&region.period_ticks)
        {
            return Err("Background regions require canonical scene UUIDs, bounded model names and period_ticks 1..3600".into());
        }
        value_valid(&region.initial)?;
    }
    Ok(())
}
pub fn validate_state(state: &BackgroundState) -> Result<(), String> {
    if *state == BackgroundState::default() {
        return Ok(());
    }
    validate_source(&state.source)?;
    if !uuid(&state.world_id)
        || state.completed_tick.is_none_or(|n| n > MAX_TICK)
        || state.source_hash != canonical_hash(&state.source)?
        || state.regions.keys().ne(state.source.regions.keys())
    {
        return Err(
            "Background state requires pinned source, world and exact region membership".into(),
        );
    }
    for (id, record) in &state.regions {
        value_valid(&record.value)?;
        if record.pending_ticks >= state.source.regions[id].period_ticks
            || record.loaded && record.pending_ticks != 0
            || record.simulated_ticks > state.completed_tick.unwrap_or(0)
            || record.revision > MAX_TICK
            || record
                .simulated_ticks
                .checked_add(u64::from(record.pending_ticks))
                .is_none_or(|n| n > state.completed_tick.unwrap_or(0))
        {
            return Err("Invalid background pending time, loaded membership or revision".into());
        }
    }
    if crate::json_exceeds_limit(state, MAX_STATE_BYTES)? {
        return Err("Background session state exceeds 512 KiB".into());
    }
    Ok(())
}
/// Runtime session seed. Authoring validates initial values but never steps models.
pub fn seed(
    world_id: &str,
    source: WorldBackground,
    models: &BackgroundModels,
) -> Result<BackgroundState, String> {
    validate_source(&source)?;
    let mut regions = BTreeMap::new();
    for (id, region) in &source.regions {
        models.validate(&region.model, &region.initial)?;
        regions.insert(
            id.clone(),
            BackgroundRecord {
                value: region.initial.clone(),
                pending_ticks: 0,
                simulated_ticks: 0,
                revision: 0,
                loaded: false,
            },
        );
    }
    let state = BackgroundState {
        world_id: world_id.into(),
        source_hash: canonical_hash(&source)?,
        source,
        completed_tick: Some(0),
        regions,
    };
    validate_state(&state)?;
    Ok(state)
}
/// Explicit game-owned handoff while a region is loaded. The revision guards a
/// read/modify/write; engine code never infers entity meaning from this value.
pub fn replace_loaded<T: Serialize>(
    world: &mut EngineWorld,
    region: &str,
    expected_revision: u64,
    value: &T,
) -> Result<u64, String> {
    let mut state = world
        .resource::<BackgroundState>()
        .ok_or("Missing background state")?
        .clone();
    let source = state
        .source
        .regions
        .get(region)
        .ok_or("Unknown background region")?;
    let record = state
        .regions
        .get_mut(region)
        .ok_or("Unknown background region")?;
    if !record.loaded || record.revision != expected_revision {
        return Err("Background handoff requires loaded region and original revision".into());
    }
    let value = serde_json::to_value(value).map_err(|e| e.to_string())?;
    value_valid(&value)?;
    world
        .extension::<BackgroundModels>()
        .ok_or("Missing background models")?
        .validate(&source.model, &value)?;
    record.value = value;
    record.revision = record
        .revision
        .checked_add(1)
        .filter(|n| *n <= MAX_TICK)
        .ok_or("Background revision exhausted")?;
    let revision = record.revision;
    validate_state(&state)?;
    *world.resource_mut::<BackgroundState>().unwrap() = state;
    Ok(revision)
}
fn flush(
    models: &BackgroundModels,
    source: &BackgroundRegion,
    record: &mut BackgroundRecord,
) -> Result<(), String> {
    if record.pending_ticks == 0 {
        return Ok(());
    }
    record.value = models.advance(&source.model, &record.value, record.pending_ticks)?;
    record.simulated_ticks = record
        .simulated_ticks
        .checked_add(u64::from(record.pending_ticks))
        .ok_or("Background time exhausted")?;
    record.revision = record
        .revision
        .checked_add(1)
        .filter(|n| *n <= MAX_TICK)
        .ok_or("Background revision exhausted")?;
    record.pending_ticks = 0;
    Ok(())
}
fn membership(world: &EngineWorld, state: &mut BackgroundState) -> Result<(), String> {
    let context = world
        .resource::<SessionContext>()
        .ok_or("Missing session context")?;
    let layers = world
        .resource::<SceneLayerState>()
        .ok_or("Missing layer state")?;
    if context.world_id != state.world_id {
        return Err("Background models require their owning world session".into());
    }
    let models = world
        .extension::<BackgroundModels>()
        .ok_or("Missing background models")?;
    for (id, record) in &mut state.regions {
        let loaded = id == &context.scene_id || layers.loaded.contains(id);
        if loaded && !record.loaded {
            flush(models, &state.source.regions[id], record)?;
        }
        record.loaded = loaded;
    }
    Ok(())
}
fn reconcile(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let is_empty = world
        .resource::<BackgroundState>()
        .ok_or("Missing background state")?
        .world_id
        .is_empty();
    if is_empty {
        if world.has_component_type::<WorldBackground>()
            && world.iter::<WorldBackground>().next().is_some()
        {
            return Err("Background policy requires WorldSession admission".into());
        }
        return Ok(());
    }
    let mut state = world.resource::<BackgroundState>().unwrap().clone();
    membership(world, &mut state)?;
    validate_state(&state)?;
    *world.resource_mut::<BackgroundState>().unwrap() = state;
    Ok(())
}
fn is_active(world: &EngineWorld, _: &TickContext) -> bool {
    world
        .resource::<BackgroundState>()
        .is_none_or(|state| !state.world_id.is_empty())
}
fn membership_read(
    world: &engine_core::ReadWorld<'_>,
    state: &mut BackgroundState,
) -> Result<(), String> {
    let context = world
        .resource::<SessionContext>()?
        .ok_or("Missing session context")?;
    let layers = world
        .resource::<SceneLayerState>()?
        .ok_or("Missing layer state")?;
    if context.world_id != state.world_id {
        return Err("Background models require their owning world session".into());
    }
    let models = world
        .extension::<BackgroundModels>()
        .ok_or("Missing background models")?;
    for (id, record) in &mut state.regions {
        let loaded = id == &context.scene_id || layers.loaded.contains(id);
        if loaded && !record.loaded {
            flush(models, &state.source.regions[id], record)?;
        }
        record.loaded = loaded;
    }
    Ok(())
}
fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    context: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    let retained = world
        .resource::<BackgroundState>()?
        .ok_or("Missing background state")?;
    if retained.world_id.is_empty() {
        return Ok(());
    }
    let mut state = retained.clone();
    if state.completed_tick != Some(context.tick) {
        return Err("Background model clock differs from continuous session clock".into());
    }
    membership_read(world, &mut state)?;
    let models = world
        .extension::<BackgroundModels>()
        .ok_or("Missing background models")?;
    for (id, record) in &mut state.regions {
        if !record.loaded {
            record.pending_ticks += 1;
            if record.pending_ticks == state.source.regions[id].period_ticks {
                flush(models, &state.source.regions[id], record)?;
            }
        }
    }
    state.completed_tick = Some(context.tick + 1);
    validate_state(&state)?;
    out.set_resource(state)
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let state = world
        .resource::<BackgroundState>()
        .ok_or("Missing background state")?;
    validate_state(state)?;
    if state.world_id.is_empty() {
        if world.has_component_type::<WorldBackground>()
            && world.iter::<WorldBackground>().next().is_some()
        {
            return Err("Authored background policy lacks session state".into());
        }
        return Ok(());
    }
    let models = world
        .extension::<BackgroundModels>()
        .ok_or("Missing background models")?;
    let context = world
        .resource::<SessionContext>()
        .ok_or("Missing session context")?;
    let layers = world
        .resource::<SceneLayerState>()
        .ok_or("Missing layer state")?;
    if context.world_id != state.world_id || state.completed_tick != Some(world.tick()) {
        return Err("Background model session/clock mismatch".into());
    }
    for (id, record) in &state.regions {
        models.validate(&state.source.regions[id].model, &record.value)?;
        if record.loaded != (id == &context.scene_id || layers.loaded.contains(id)) {
            return Err("Background loaded membership differs from composed world".into());
        }
    }
    Ok(())
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    if builder.extension::<BackgroundModels>().is_none() {
        BackgroundModels::default().install(builder)?;
    }
    builder.register_component::<WorldBackground>(WORLD_BACKGROUND, json!({"requires":[WORLD],"description":"Explicit reduced offscreen models for declared world regions. Pure registered value updates; never steps dormant physics or gameplay schedules.","fields":{"regions":"1..32 scene UUIDs => {model, period_ticks:1..3600, initial:typed value <=16KiB}"}}), validate_source)?;
    builder.register_session_resource(
        BACKGROUND_STATE,
        BackgroundState::default(),
        validate_state,
    )?;
    builder.register_resource_clock_fields::<BackgroundState>(
        BACKGROUND_STATE,
        engine_core::ClockFields::new(&["/completed_tick"]),
    )?;
    let models = builder
        .extension::<BackgroundModels>()
        .expect("models installed")
        .clone();
    builder
        .model_registry_mut()
        .register_scene_validator(WORLD_BACKGROUND, move |scene| {
            scene
                .entities
                .iter()
                .filter_map(|(id, entity)| {
                    let value = entity.components.get(WORLD_BACKGROUND)?;
                    let source: WorldBackground = serde::Deserialize::deserialize(value).ok()?;
                    for region in source.regions.values() {
                        if let Err(error) = models.validate(&region.model, &region.initial) {
                            return Some(engine_model::Diagnostic::new(
                                "background_model",
                                format!("/entities/{id}/components/{WORLD_BACKGROUND}"),
                                error,
                            ));
                        }
                    }
                    let graph = entity
                        .components
                        .get(WORLD)
                        .and_then(|v| <WorldDefinition as serde::Deserialize>::deserialize(v).ok());
                    graph
                        .as_ref()
                        .is_none_or(|graph| {
                            source
                                .regions
                                .keys()
                                .any(|id| !graph.scenes.contains_key(id))
                        })
                        .then(|| {
                            engine_model::Diagnostic::new(
                                "world_background",
                                format!("/entities/{id}/components/{WORLD_BACKGROUND}"),
                                "Background regions must belong to the world graph on this entity",
                            )
                        })
                })
                .collect()
        })?;
    Ok(())
}
pub(crate) fn install(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.add_startup_system(
        SystemDescriptor::new("background.initialize")
            .before("features.initialize")
            .before("behavior.initialize")
            .writes(BACKGROUND_STATE),
        reconcile,
    )?;
    builder.add_reconcile_system(
        SystemDescriptor::new("background.reconcile")
            .before("features.reconcile")
            .before("behavior.reconcile")
            .writes(BACKGROUND_STATE),
        reconcile,
    )?;
    builder.add_parallel_write_system_when(
        SystemDescriptor::new("background.update")
            .before("features.behavior")
            .reads(crate::SESSION_CONTEXT)
            .reads(crate::SCENE_LAYERS)
            .writes(BACKGROUND_STATE),
        is_active,
        update_parallel,
    )?;
    builder.add_restore_validator(validate_world);
    Ok(())
}
