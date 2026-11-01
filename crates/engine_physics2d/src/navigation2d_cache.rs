//! Derived routing data. Nothing here is serialized or a source of authority.
use super::NavigationAgent2d;
use engine_core::EngineWorld;
use engine_features::{
    GridMap, NavigationGrid2d, NavigationProfile2d, NavigationRouteResult2d, PreparedNavigation2d,
    navigation_grid2d_source_hash, prepare_navigation_grid2d,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Clone)]
struct Source {
    map: GridMap,
    frame: NavigationGrid2d,
    hash: String,
}
#[derive(Clone)]
struct Prepared {
    grid: String,
    source_hash: String,
    value: Arc<PreparedNavigation2d>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Navigation2dCache {
    #[serde(skip)]
    sources: BTreeMap<String, Source>,
    #[serde(skip)]
    prepared: BTreeMap<PreparationKey, Prepared>,
    #[serde(skip)]
    pub routes: BTreeMap<String, NavigationRouteResult2d>,
    #[serde(skip)]
    pub planning_inputs: BTreeMap<u64, super::budgeted::PlanningInputCertificate>,
}
// Private lookup identity only: source/preparation hashes in routes and saves
// still use their original semantic JSON encoding. Fixed-width fields and a
// length-prefixed grid avoid temporary JSON trees without retaining exclusions
// again in the key. Signed zero must share an entry, as in canonical_hash.
type PreparationKey = [u8; 32];
fn key(
    agent: &NavigationAgent2d,
    profile: &NavigationProfile2d,
    exclusions: &BTreeSet<engine_features::GridCell>,
) -> Result<PreparationKey, String> {
    engine_features::validate_navigation_profile2d(profile)?;
    let NavigationProfile2d { radius, skin_width } = *profile;
    let mut hash = Sha256::new();
    hash.update(b"navigation2d-cache-key-v1");
    hash.update((agent.grid.len() as u64).to_be_bytes());
    hash.update(agent.grid.as_bytes());
    for value in [radius, skin_width] {
        hash.update(if value == 0. { 0 } else { value.to_bits() }.to_be_bytes());
    }
    hash.update((exclusions.len() as u64).to_be_bytes());
    for [x, y] in exclusions {
        hash.update(x.to_be_bytes());
        hash.update(y.to_be_bytes());
    }
    Ok(hash.finalize().into())
}
fn source<'a>(
    world: &'a EngineWorld,
    agent: &NavigationAgent2d,
) -> Result<(&'a GridMap, &'a NavigationGrid2d), String> {
    Ok((
        world
            .get::<GridMap>(&agent.grid)
            .ok_or("Navigation2D grid requires GridMap")?,
        world
            .get::<NavigationGrid2d>(&agent.grid)
            .ok_or("Navigation2D grid frame missing")?,
    ))
}
/// Read-only callers can borrow a matching cached preparation; restored worlds
/// have empty caches and reconstruct from the complete current source instead.
pub(super) fn observed_preparation(
    world: &EngineWorld,
    agent: &NavigationAgent2d,
    profile: NavigationProfile2d,
) -> Result<Arc<PreparedNavigation2d>, String> {
    let (map, frame) = source(world, agent)?;
    let exclusions = super::dynamic::exclusions(world, agent)?;
    let cached = world.resource::<Navigation2dCache>();
    if let Some(cache) = cached
        && let Some(observed) = cache.sources.get(&agent.grid)
        && observed.map == *map
        && observed.frame == *frame
        && let Some(prepared) = cache.prepared.get(&key(agent, &profile, &exclusions)?)
        && prepared.source_hash == observed.hash
    {
        return Ok(Arc::clone(&prepared.value));
    }
    Ok(Arc::new(prepare_navigation_grid2d(
        map,
        frame,
        &profile,
        &exclusions,
    )?))
}
/// Refresh each distinct grid once, then prune to the currently admitted followers.
/// At most 64 profile tables and 16 sources (16,384 total cells) are ever retained.
pub(super) fn refresh(world: &mut EngineWorld) -> Result<(), String> {
    let ids = world.query::<NavigationAgent2d>();
    let mut agents = Vec::with_capacity(ids.len());
    let mut grids = BTreeSet::new();
    let mut keys = BTreeSet::new();
    for id in &ids {
        let agent = world.get::<NavigationAgent2d>(id).unwrap().clone();
        let (_, profile, _) = super::runtime::geometry(world, id, &agent)?;
        grids.insert(agent.grid.clone());
        let exclusions = super::dynamic::exclusions(world, &agent)?;
        let key = key(&agent, &profile, &exclusions)?;
        keys.insert(key);
        agents.push((key, agent, profile, exclusions));
    }
    if grids.len() > engine_features::MAX_NAVIGATION_GRIDS2D
        || ids.len() > super::MAX_NAVIGATION_AGENTS2D
    {
        return Err("Navigation2D cache capacity exceeded".into());
    }
    let mut changed = Vec::new();
    let mut total_cells = 0;
    for grid in &grids {
        let map = world
            .get::<GridMap>(grid)
            .ok_or("Navigation2D grid missing")?;
        let frame = world
            .get::<NavigationGrid2d>(grid)
            .ok_or("Navigation2D frame missing")?;
        total_cells += map.costs.len();
        if world
            .resource::<Navigation2dCache>()
            .unwrap()
            .sources
            .get(grid)
            .is_none_or(|old| old.map != *map || old.frame != *frame)
        {
            changed.push((
                grid.clone(),
                Source {
                    map: map.clone(),
                    frame: *frame,
                    hash: navigation_grid2d_source_hash(map, frame)?,
                },
            ));
        }
    }
    if total_cells > engine_features::MAX_NAVIGATION_CELLS2D {
        return Err("Navigation2D source cell budget exceeded".into());
    }
    let cache = world.resource_mut::<Navigation2dCache>().unwrap();
    cache.sources.retain(|id, _| grids.contains(id));
    cache
        .prepared
        .retain(|key, entry| keys.contains(key) && grids.contains(&entry.grid));
    cache.routes.retain(|id, _| ids.binary_search(id).is_ok());
    for (grid, source) in changed {
        cache.prepared.retain(|_, entry| entry.grid != grid);
        cache.sources.insert(grid, source);
    }
    for (key, agent, profile, exclusions) in agents {
        if !cache.prepared.contains_key(&key) {
            let source = &cache.sources[&agent.grid];
            let prepared =
                prepare_navigation_grid2d(&source.map, &source.frame, &profile, &exclusions)?;
            cache.prepared.insert(
                key,
                Prepared {
                    grid: agent.grid,
                    source_hash: source.hash.clone(),
                    value: Arc::new(prepared),
                },
            );
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "navigation2d_cache_tests.rs"]
mod tests;
