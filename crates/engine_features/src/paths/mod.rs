//! Bounded world-space curves, reusable distance sampling and saved intent.
//! Physics consumers read samples; only the explicit nonphysical adapter writes transforms.
mod geometry;
pub mod transform;
use bevy_ecs::prelude::Component;
use engine_core::deferred_commands::EntityLifetime;
use engine_core::{EngineBuilder, EngineWorld, TickContext, canonical_hash};
use engine_model::{Diagnostic, Scene};
pub use geometry::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
pub use transform::{PATH_TRANSFORM, PathTransform};

pub const SPATIAL_PATH: &str = "engine.spatial_path@1";
pub const PATH_FOLLOWER: &str = "engine.path_follower@1";
pub const PATH_FOLLOWER_STATE: &str = "engine.path_follower_state@1";
const CACHE: &str = "engine.path_cache@1";
pub const MAX_PATHS: usize = 32;
pub const MAX_PATH_FOLLOWERS: usize = 128;
pub const MAX_SCENE_PATH_EDGES: usize = 65536;

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct PathFollower {
    pub path: String,
    /// Signed world units per second. Zero holds progress without completing.
    pub speed: f64,
    pub start_distance: f64,
    pub mode: PathSampling,
    pub autoplay: bool,
}
impl Default for PathFollower {
    fn default() -> Self {
        Self {
            path: String::new(),
            speed: 1.,
            start_distance: 0.,
            mode: PathSampling::Clamp,
            autoplay: true,
        }
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PathStatus {
    Ready,
    Finished,
    SourceChanged,
    SourceExpired,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PathFollowerState {
    pub owner: EntityLifetime,
    pub path: EntityLifetime,
    pub source_hash: String,
    /// Normalized distance, in world units, along the baked polyline.
    pub progress: f64,
    pub playing: bool,
    pub status: PathStatus,
    /// Historical sample. Restore does not replace it from a changed live path.
    pub sample: PathSample,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PathCache {
    #[serde(skip)]
    paths: BTreeMap<String, (String, BakedPath)>,
}
fn validate_follower(f: &PathFollower) -> Result<(), String> {
    if uuid::Uuid::parse_str(&f.path).is_err()
        || !f.speed.is_finite()
        || f.speed.abs() > 100000.
        || !f.start_distance.is_finite()
        || f.start_distance.abs() > 1e9
    {
        return Err("Path follower requires a path UUID, speed within +/-100000 and start distance within +/-1e9".into());
    }
    Ok(())
}
fn validate_state(s: &PathFollowerState) -> Result<(), String> {
    let tangent_length: f64 = s.sample.tangent.iter().map(|v| f64::from(*v).powi(2)).sum();
    if [&s.owner, &s.path].iter().any(|v| {
        uuid::Uuid::parse_str(&v.entity_id).is_err() || v.generation > engine_core::MAX_TICK
    }) || !crate::asset_id(&s.source_hash)
        || !s.progress.is_finite()
        || s.progress != s.sample.distance
        || s.progress < 0.
        || s.progress > s.sample.length
        || !s.sample.length.is_finite()
        || s.sample.length <= 0.
        || s.sample.length > 1e9
        || s.sample
            .position
            .iter()
            .any(|v| !v.is_finite() || v.abs() > 300001.)
        || s.sample.tangent.iter().any(|v| !v.is_finite())
        || (tangent_length - 1.).abs() > 1e-5
        || (s.status != PathStatus::Ready && s.playing)
    {
        return Err("Invalid saved path follower sample, lifetime, status or distance".into());
    }
    Ok(())
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<SpatialPath>(SPATIAL_PATH, json!({
        "description":"World-space XY/XYZ cubic Bezier path. Control handles are offsets; path entity transforms are not applied. Distance sampling interpolates a bounded baked polyline; no physics or implicit movement.",
        "limits":{"paths":MAX_PATHS,"points":128,"samples_per_segment":[4,128],"total_scene_edges":MAX_SCENE_PATH_EDGES},
        "fields":{"dimension":{"enum":["xy","xyz"],"default":"xyz"},"points":"2..128 {position:[x,y,z],incoming:[x,y,z] default zero,outgoing:[x,y,z] default zero}; finite coordinates/offsets within +/-100000; XY requires zero z","closed":{"type":"boolean","default":false},"samples_per_segment":{"type":"integer","minimum":4,"maximum":128,"default":32}}
    }), SpatialPath::validate)?;
    builder.register_component::<PathFollower>(PATH_FOLLOWER, json!({
        "description":"Checkpointed distance intent; does not write transforms. Ordinary gameplay pause and inherited activation freeze progress. Source mutation/expiry latches until explicit reset; path is a soft reference so deletion can settle safely.",
        "entity_references":["/path"],
        "limits":{"followers":MAX_PATH_FOLLOWERS},
        "fields":{"path":"path entity UUID","speed":"signed units/second within +/-100000, default1","start_distance":"finite +/-1e9, used only at initialization/reset","mode":{"enum":["clamp","loop"],"default":"clamp"},"autoplay":{"type":"boolean","default":true}}
    }), validate_follower)?;
    builder.register_component::<PathFollowerState>(PATH_FOLLOWER_STATE, json!({
        "scope":"runtime","requires":[PATH_FOLLOWER],
        "description":"Pinned owner/path incarnations and source hash; progress, playing/status and historical position/tangent. Derived geometry caches are excluded. Restore preserves stale samples; trusted historical samples are not authenticated against changed sources.",
        "fields":{"owner":"entity lifetime","path":"entity lifetime","source_hash":"sha256","progress":"normalized world distance","playing":"boolean","status":{"enum":["ready","finished","source_changed","source_expired"]},"sample":"{position:[x,y,z],tangent:unit [x,y,z],distance,length}"}
    }), validate_state)?;
    builder.register_resource(CACHE, PathCache::default(), |_| Ok(()))?;
    builder
        .model_registry_mut()
        .register_scene_validator("engine.paths.scene@1", validate_scene)?;
    transform::register(builder)?;
    Ok(())
}
fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut errors = vec![];
    let mut paths = 0;
    let mut followers = 0;
    let mut edges = 0usize;
    for (id, entity) in &scene.entities {
        if let Some(value) = entity.components.get(SPATIAL_PATH) {
            paths += 1;
            if let Ok(path) = <SpatialPath as serde::Deserialize>::deserialize(value) {
                edges = edges.saturating_add(
                    path.points
                        .len()
                        .saturating_sub(usize::from(!path.closed))
                        .saturating_mul(usize::from(path.samples_per_segment)),
                );
            }
        }
        if entity.components.contains_key(PATH_FOLLOWER) {
            followers += 1;
        }
        if entity.components.contains_key(PATH_FOLLOWER_STATE)
            && !entity.components.contains_key(PATH_FOLLOWER)
        {
            errors.push(Diagnostic::new(
                "path_state_dependency",
                format!("/entities/{id}/components/{PATH_FOLLOWER_STATE}"),
                "Path state requires its follower",
            ));
        }
    }
    if paths > MAX_PATHS || followers > MAX_PATH_FOLLOWERS || edges > MAX_SCENE_PATH_EDGES {
        errors.push(Diagnostic::new(
            "path_capacity",
            "/entities",
            "Scene exceeds path, follower or baked-edge capacity",
        ));
    }
    errors
}
/// Build once per changed source; transient tables are rebuilt after restore.
fn refresh_cache(world: &mut EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<SpatialPath>() {
        if !world.resource::<PathCache>().unwrap().paths.is_empty() {
            world.resource_mut::<PathCache>().unwrap().paths.clear();
        }
        return Ok(());
    }
    let ids = world.query::<SpatialPath>();
    if ids.len() > MAX_PATHS {
        return Err("Path capacity exceeded".into());
    }
    let mut edges = 0usize;
    let mut replacements = vec![];
    for id in &ids {
        let source = world.get::<SpatialPath>(id).unwrap();
        edges = edges.saturating_add(
            source
                .points
                .len()
                .saturating_sub(usize::from(!source.closed))
                .saturating_mul(usize::from(source.samples_per_segment)),
        );
        if edges > MAX_SCENE_PATH_EDGES {
            return Err("Path edge capacity exceeded".into());
        }
        if world
            .resource::<PathCache>()
            .unwrap()
            .paths
            .get(id)
            .is_none_or(|(_, b)| b.source() != source)
        {
            replacements.push((id.clone(), (canonical_hash(source)?, source.bake()?)));
        }
    }
    let cache = world.resource_mut::<PathCache>().unwrap();
    cache.paths.retain(|id, _| ids.binary_search(id).is_ok());
    cache.paths.extend(replacements);
    Ok(())
}
fn new_state(world: &EngineWorld, id: &str) -> Result<PathFollowerState, String> {
    let follower = world
        .get::<PathFollower>(id)
        .ok_or("Missing path follower")?;
    validate_follower(follower)?;
    let path = world
        .entity_lifetime(&follower.path)
        .ok_or("Missing path entity; create/repair it before reset")?;
    let (source_hash, baked) = world
        .resource::<PathCache>()
        .unwrap()
        .paths
        .get(&follower.path)
        .ok_or("Path entity lacks SpatialPath")?;
    let sample = baked.sample(follower.start_distance, follower.mode)?;
    Ok(PathFollowerState {
        owner: world.entity_lifetime(id).unwrap(),
        path,
        source_hash: source_hash.clone(),
        progress: sample.distance,
        playing: follower.autoplay,
        status: PathStatus::Ready,
        sample,
    })
}
/// Explicitly adopts the current source/incarnation and authored start distance.
/// Invalid admission leaves the previous follower state unchanged.
pub fn reset_path_follower(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    refresh_cache(world)?;
    let state = new_state(world, id)?;
    world.insert(id, state)
}
fn source_status(
    world: &EngineWorld,
    f: &PathFollower,
    s: &PathFollowerState,
) -> Option<PathStatus> {
    if world.entity_lifetime(&s.path.entity_id).as_ref() != Some(&s.path)
        || world.get::<SpatialPath>(&s.path.entity_id).is_none()
    {
        Some(PathStatus::SourceExpired)
    } else if f.path != s.path.entity_id
        || world
            .resource::<PathCache>()
            .unwrap()
            .paths
            .get(&f.path)
            .is_none_or(|(hash, _)| hash != &s.source_hash)
    {
        Some(PathStatus::SourceChanged)
    } else {
        None
    }
}
/// Read-only adapter guard: an intervening trusted system may edit a source
/// after sampling. Never publish a stale position or repin that observation.
pub(super) fn binding_is_current(
    world: &EngineWorld,
    f: &PathFollower,
    s: &PathFollowerState,
) -> bool {
    source_status(world, f, s).is_none()
        && world
            .resource::<PathCache>()
            .unwrap()
            .paths
            .get(&f.path)
            .is_some_and(|(_, baked)| world.get::<SpatialPath>(&f.path) == Some(baked.source()))
}
pub(super) fn binding_is_current_read(
    world: &engine_core::ReadWorld<'_>,
    f: &PathFollower,
    s: &PathFollowerState,
) -> Result<bool, String> {
    if world.entity_lifetime(&s.path.entity_id)?.as_ref() != Some(&s.path)
        || world.get::<SpatialPath>(&s.path.entity_id)?.is_none()
    {
        return Ok(false);
    }
    let cache = world.resource::<PathCache>()?.unwrap();
    if f.path != s.path.entity_id
        || cache
            .paths
            .get(&f.path)
            .is_none_or(|(hash, _)| hash != &s.source_hash)
    {
        return Ok(false);
    }
    Ok(cache.paths.get(&f.path).is_some_and(|(_, baked)| {
        world.get::<SpatialPath>(&f.path).ok().flatten() == Some(baked.source())
    }))
}
fn current_state(world: &EngineWorld, id: &str) -> Result<PathFollowerState, String> {
    let f = world
        .get::<PathFollower>(id)
        .ok_or("Missing path follower")?;
    let s = world
        .get::<PathFollowerState>(id)
        .ok_or("Missing path follower state")?;
    if !matches!(s.status, PathStatus::Ready | PathStatus::Finished)
        || source_status(world, f, s).is_some()
    {
        return Err(
            "Path source changed or expired; explicitly reset before controlling it".into(),
        );
    }
    Ok(s.clone())
}
pub fn set_path_playing(world: &mut EngineWorld, id: &str, playing: bool) -> Result<(), String> {
    refresh_cache(world)?;
    let mut s = current_state(world, id)?;
    s.playing = playing;
    if playing {
        s.status = PathStatus::Ready;
    }
    world.insert(id, s)
}
pub fn seek_path_follower(world: &mut EngineWorld, id: &str, distance: f64) -> Result<(), String> {
    if !distance.is_finite() || distance.abs() > 1e9 {
        return Err("Seek distance must be finite within +/-1e9".into());
    }
    refresh_cache(world)?;
    let mut s = current_state(world, id)?;
    let f = world.get::<PathFollower>(id).unwrap();
    s.sample = world.resource::<PathCache>().unwrap().paths[&f.path]
        .1
        .sample(distance, f.mode)?;
    s.progress = s.sample.distance;
    s.status = PathStatus::Ready;
    world.insert(id, s)
}
pub(crate) fn initialize(world: &mut EngineWorld) -> Result<(), String> {
    refresh_cache(world)?;
    if !world.has_component_type::<PathFollower>() {
        return Ok(());
    }
    let ids = world.query::<PathFollower>();
    if ids.len() > MAX_PATH_FOLLOWERS {
        return Err("Follower capacity exceeded".into());
    }
    // Stage all new bindings before publishing any initialization.
    let states: Result<Vec<_>, String> = ids
        .into_iter()
        .filter(|id| world.get::<PathFollowerState>(id).is_none())
        .map(|id| new_state(world, &id).map(|state| (id, state)))
        .collect();
    for (id, state) in states? {
        world.insert(&id, state)?;
    }
    Ok(())
}
pub(crate) fn is_active(world: &EngineWorld, context: &TickContext) -> bool {
    context.dt > 0.
        && (world.has_component_type::<SpatialPath>()
            || world.has_component_type::<PathFollower>()
            || world
                .resource::<PathCache>()
                .is_some_and(|cache| !cache.paths.is_empty()))
}
pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    context: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if context.dt <= 0. {
        return Ok(());
    }
    let existing_cache = world
        .resource::<PathCache>()?
        .ok_or("Missing path cache resource")?;
    let has_paths = world.has_component_type::<SpatialPath>();
    let has_followers = world.has_component_type::<PathFollower>();
    if !has_paths && !has_followers && existing_cache.paths.is_empty() {
        return Ok(());
    }

    // Mirror `refresh_cache`, cloning PathCache only when paths were added, removed, or edited.
    let mut updated_cache: Option<PathCache> = None;
    if !has_paths {
        if !existing_cache.paths.is_empty() {
            updated_cache = Some(PathCache::default());
        }
    } else {
        let mut path_ids: Vec<String> = Vec::new();
        let mut edges = 0usize;
        let mut replacements: Vec<(String, (String, BakedPath))> = Vec::new();
        for (id, source) in world.iter::<SpatialPath>()? {
            if path_ids.len() >= MAX_PATHS {
                return Err("Path capacity exceeded".into());
            }
            edges = edges.saturating_add(
                source
                    .points
                    .len()
                    .saturating_sub(usize::from(!source.closed))
                    .saturating_mul(usize::from(source.samples_per_segment)),
            );
            if edges > MAX_SCENE_PATH_EDGES {
                return Err("Path edge capacity exceeded".into());
            }
            if existing_cache
                .paths
                .get(id)
                .is_none_or(|(_, b)| b.source() != source)
            {
                replacements.push((id.to_owned(), (canonical_hash(source)?, source.bake()?)));
            }
            path_ids.push(id.to_owned());
        }
        let needs_prune = existing_cache
            .paths
            .keys()
            .any(|id| path_ids.binary_search(id).is_err());
        if needs_prune || !replacements.is_empty() {
            let mut next = existing_cache.clone();
            if needs_prune {
                next.paths
                    .retain(|id, _| path_ids.binary_search(id).is_ok());
            }
            next.paths.extend(replacements);
            updated_cache = Some(next);
        }
    }

    let cache_ref = updated_cache.as_ref().unwrap_or(existing_cache);

    if !has_followers {
        if let Some(cache) = updated_cache {
            out.set_resource(cache)?;
        }
        return Ok(());
    }

    // Mirror `initialize`: stage all missing follower states before advancing active followers.
    let mut count = 0usize;
    let mut init_states: std::collections::BTreeMap<String, PathFollowerState> =
        std::collections::BTreeMap::new();
    for (id, follower) in world.iter::<PathFollower>()? {
        count += 1;
        if count > MAX_PATH_FOLLOWERS {
            return Err("Follower capacity exceeded".into());
        }
        if world.get::<PathFollowerState>(id)?.is_none() {
            validate_follower(follower)?;
            let path = world
                .entity_lifetime(&follower.path)?
                .ok_or("Missing path entity; create/repair it before reset")?;
            let (source_hash, baked) = cache_ref
                .paths
                .get(&follower.path)
                .ok_or("Path entity lacks SpatialPath")?;
            let sample = baked.sample(follower.start_distance, follower.mode)?;
            init_states.insert(
                id.to_owned(),
                PathFollowerState {
                    owner: world.entity_lifetime(id)?.unwrap(),
                    path,
                    source_hash: source_hash.clone(),
                    progress: sample.distance,
                    playing: follower.autoplay,
                    status: PathStatus::Ready,
                    sample,
                },
            );
        }
    }

    let mut state_updates: Vec<(engine_core::EntityHandle, PathFollowerState)> = Vec::new();
    for (handle, follower) in world.iter_handles::<PathFollower>()? {
        let id = world.entity_id(handle)?.ok_or("Unknown path follower")?;
        let init_state = init_states.remove(id);
        if !world.is_entity_active(id)? {
            if let Some(state) = init_state {
                state_updates.push((handle, state));
            }
            continue;
        }
        let mut state = match init_state {
            Some(state) => state,
            None => world
                .get_by_handle::<PathFollowerState>(handle)?
                .unwrap()
                .clone(),
        };
        if !matches!(state.status, PathStatus::Ready | PathStatus::Finished) {
            continue;
        }
        let status = if world.entity_lifetime(&state.path.entity_id)?.as_ref() != Some(&state.path)
            || world.get::<SpatialPath>(&state.path.entity_id)?.is_none()
        {
            Some(PathStatus::SourceExpired)
        } else if follower.path != state.path.entity_id
            || cache_ref
                .paths
                .get(&follower.path)
                .is_none_or(|(hash, _)| hash != &state.source_hash)
        {
            Some(PathStatus::SourceChanged)
        } else {
            None
        };
        if let Some(status) = status {
            state.status = status;
            state.playing = false;
        } else if state.playing {
            let distance = state.progress + follower.speed * f64::from(context.dt);
            let baked = &cache_ref.paths[&follower.path].1;
            state.sample = baked.sample(distance, follower.mode)?;
            state.progress = state.sample.distance;
            if follower.mode == PathSampling::Clamp
                && ((follower.speed > 0. && distance >= baked.length())
                    || (follower.speed < 0. && distance <= 0.))
            {
                state.status = PathStatus::Finished;
                state.playing = false;
            }
        }
        state_updates.push((handle, state));
    }

    if let Some(cache) = updated_cache {
        out.set_resource(cache)?;
    }
    if !state_updates.is_empty() {
        out.set_components_by_handle(state_updates)?;
    }
    Ok(())
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<PathFollower>()
        && !world.has_component_type::<PathFollowerState>()
    {
        return Ok(());
    }
    if world.has_component_type::<PathFollower>() {
        let mut count = 0usize;
        for (view, _) in world.iter_views_with::<PathFollower>() {
            count += 1;
            if count > MAX_PATH_FOLLOWERS {
                return Err("Follower capacity exceeded".into());
            }
            if view.get::<PathFollowerState>().is_none() {
                return Err(
                    "Path follower lacks saved state; restore must not restart progress".into(),
                );
            }
        }
    }
    if world.has_component_type::<PathFollowerState>() {
        for (view, s) in world.iter_views_with::<PathFollowerState>() {
            validate_state(s)?;
            if view.get::<PathFollower>().is_none()
                || world.entity_lifetime(view.id()).as_ref() != Some(&s.owner)
            {
                return Err(
                    "Path follower state belongs to another owner or lacks its follower".into(),
                );
            }
            // Stale path observations are valid saved history, including between an
            // accepted source edit and the next gameplay callback. Never resample here.
        }
    }
    Ok(())
}
