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
    borrow::Cow,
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
#[inline]
fn profile_bits(profile: NavigationProfile2d) -> (u32, u32) {
    let norm = |value: f32| if value == 0. { 0 } else { value.to_bits() };
    (norm(profile.radius), norm(profile.skin_width))
}
fn key(
    grid: &str,
    profile: &NavigationProfile2d,
    exclusions: &BTreeSet<engine_features::GridCell>,
) -> Result<PreparationKey, String> {
    engine_features::validate_navigation_profile2d(profile)?;
    let (radius_bits, skin_bits) = profile_bits(*profile);
    let mut hash = Sha256::new();
    hash.update(b"navigation2d-cache-key-v1");
    hash.update((grid.len() as u64).to_be_bytes());
    hash.update(grid.as_bytes());
    hash.update(radius_bits.to_be_bytes());
    hash.update(skin_bits.to_be_bytes());
    hash.update((exclusions.len() as u64).to_be_bytes());
    for [x, y] in exclusions {
        hash.update(x.to_be_bytes());
        hash.update(y.to_be_bytes());
    }
    Ok(hash.finalize().into())
}
fn source<'a>(
    world: &'a EngineWorld,
    grid: &str,
) -> Result<(&'a GridMap, &'a NavigationGrid2d), String> {
    Ok((
        world
            .get::<GridMap>(grid)
            .ok_or("Navigation2D grid requires GridMap")?,
        world
            .get::<NavigationGrid2d>(grid)
            .ok_or("Navigation2D grid frame missing")?,
    ))
}
/// Read-only callers can borrow a matching cached preparation; restored worlds
/// have empty caches and reconstruct from the complete current source instead.
pub(super) fn observed_preparation_parts(
    world: &EngineWorld,
    grid: &str,
    excluded_cells: &BTreeSet<engine_features::GridCell>,
    profile: NavigationProfile2d,
) -> Result<Arc<PreparedNavigation2d>, String> {
    let (map, frame) = source(world, grid)?;
    let exclusions = super::dynamic::exclusions_cow_parts(world, grid, excluded_cells);
    let cached = world.resource::<Navigation2dCache>();
    if let Some(cache) = cached
        && let Some(observed) = cache.sources.get(grid)
        && observed.map == *map
        && observed.frame == *frame
        && let Some(prepared) = cache.prepared.get(&key(grid, &profile, &exclusions)?)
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

pub(super) fn observed_preparation(
    world: &EngineWorld,
    agent: &NavigationAgent2d,
    profile: NavigationProfile2d,
) -> Result<Arc<PreparedNavigation2d>, String> {
    observed_preparation_parts(world, &agent.grid, &agent.excluded_cells, profile)
}

struct MemoEntry<'a> {
    grid: &'a str,
    radius_bits: u32,
    skin_bits: u32,
    exclusions: &'a BTreeSet<engine_features::GridCell>,
    prepared: Arc<PreparedNavigation2d>,
}

struct UniqueKeyEntry<'a> {
    grid: &'a str,
    radius_bits: u32,
    skin_bits: u32,
    exclusions: Cow<'a, BTreeSet<engine_features::GridCell>>,
    key: PreparationKey,
    profile: NavigationProfile2d,
}

/// Short-lived deduplication helper for read-only multi-follower passes where
/// grids, carving, and agent policies do not change during the pass.
pub(super) struct ObservedPreparationMemo<'a> {
    entries: Vec<MemoEntry<'a>>,
}
impl<'a> ObservedPreparationMemo<'a> {
    pub(super) fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
    pub(super) fn get_parts(
        &mut self,
        world: &'a EngineWorld,
        grid: &'a str,
        excluded_cells: &'a BTreeSet<engine_features::GridCell>,
        profile: NavigationProfile2d,
    ) -> Result<Arc<PreparedNavigation2d>, String> {
        let (r_bits, s_bits) = profile_bits(profile);
        if let Some(entry) = self.entries.iter().find(|entry| {
            entry.grid == grid
                && entry.radius_bits == r_bits
                && entry.skin_bits == s_bits
                && *entry.exclusions == *excluded_cells
        }) {
            return Ok(Arc::clone(&entry.prepared));
        }
        let prepared = observed_preparation_parts(world, grid, excluded_cells, profile)?;
        self.entries.push(MemoEntry {
            grid,
            radius_bits: r_bits,
            skin_bits: s_bits,
            exclusions: excluded_cells,
            prepared: Arc::clone(&prepared),
        });
        Ok(prepared)
    }

    pub(super) fn get(
        &mut self,
        world: &'a EngineWorld,
        agent: &'a NavigationAgent2d,
        profile: NavigationProfile2d,
    ) -> Result<Arc<PreparedNavigation2d>, String> {
        self.get_parts(world, agent.grid.as_str(), &agent.excluded_cells, profile)
    }
}

/// Refresh each distinct grid once, then prune to the currently admitted followers.
/// At most 64 profile tables and 16 sources (16,384 total cells) are ever retained.
/// Writes each follower's `Arc<PreparedNavigation2d>` into `out` in the same order.
pub(super) fn refresh_with_followers_into(
    world: &mut EngineWorld,
    followers: &[super::runtime::FollowerSnapshot],
    out: &mut Vec<Arc<PreparedNavigation2d>>,
) -> Result<(), String> {
    out.clear();
    if followers.len() > super::MAX_NAVIGATION_AGENTS2D {
        return Err("Navigation2D cache capacity exceeded".into());
    }
    if followers.is_empty() {
        let needs_clear = {
            let cache = world.resource::<Navigation2dCache>().unwrap();
            !cache.sources.is_empty() || !cache.prepared.is_empty() || !cache.routes.is_empty()
        };
        if needs_clear {
            let cache = world.resource_mut::<Navigation2dCache>().unwrap();
            cache.sources.clear();
            cache.prepared.clear();
            cache.routes.clear();
        }
        return Ok(());
    }
    let mut grids: Vec<&str> = Vec::new();
    let mut unique_keys: Vec<UniqueKeyEntry<'_>> = Vec::new();
    let mut follower_key_indices = [0u8; super::MAX_NAVIGATION_AGENTS2D];
    for (follower_idx, follower) in followers.iter().enumerate() {
        let agent = world.get::<NavigationAgent2d>(&follower.id).unwrap();
        let grid = agent.grid.as_str();
        if !grids.contains(&grid) {
            grids.push(grid);
        }
        let (r_bits, s_bits) = profile_bits(follower.profile);
        let exclusions = super::dynamic::exclusions_cow(world, agent);
        if let Some(pos) = unique_keys.iter().position(|entry| {
            entry.grid == grid
                && entry.radius_bits == r_bits
                && entry.skin_bits == s_bits
                && *entry.exclusions == *exclusions
        }) {
            follower_key_indices[follower_idx] = pos as u8;
        } else {
            let prep_key = key(grid, &follower.profile, &exclusions)?;
            follower_key_indices[follower_idx] = unique_keys.len() as u8;
            unique_keys.push(UniqueKeyEntry {
                grid,
                radius_bits: r_bits,
                skin_bits: s_bits,
                exclusions,
                key: prep_key,
                profile: follower.profile,
            });
        }
    }
    if grids.len() > engine_features::MAX_NAVIGATION_GRIDS2D {
        return Err("Navigation2D cache capacity exceeded".into());
    }
    let mut changed = Vec::new();
    let mut total_cells = 0usize;
    {
        let cache = world.resource::<Navigation2dCache>().unwrap();
        for &grid in &grids {
            let map = world
                .get::<GridMap>(grid)
                .ok_or("Navigation2D grid missing")?;
            let frame = world
                .get::<NavigationGrid2d>(grid)
                .ok_or("Navigation2D frame missing")?;
            total_cells += map.costs.len();
            if cache
                .sources
                .get(grid)
                .is_none_or(|old| old.map != *map || old.frame != *frame)
            {
                changed.push((
                    grid.to_owned(),
                    Source {
                        map: map.clone(),
                        frame: *frame,
                        hash: navigation_grid2d_source_hash(map, frame)?,
                    },
                ));
            }
        }
    }
    if total_cells > engine_features::MAX_NAVIGATION_CELLS2D {
        return Err("Navigation2D source cell budget exceeded".into());
    }
    // Fast path: if no grid source changed and cache membership already matches,
    // borrow preparations directly without dirtying Navigation2dCache or pruning.
    let cache_steady = if changed.is_empty() {
        let cache = world.resource::<Navigation2dCache>().unwrap();
        cache.sources.len() == grids.len()
            && cache.prepared.len() == unique_keys.len()
            && unique_keys.iter().all(|entry| {
                cache
                    .prepared
                    .get(&entry.key)
                    .is_some_and(|cached| cached.grid == entry.grid)
            })
            && cache.routes.keys().all(|id| {
                followers
                    .binary_search_by(|f| f.id.as_str().cmp(id.as_str()))
                    .is_ok()
            })
    } else {
        false
    };
    if cache_steady {
        let cache = world.resource::<Navigation2dCache>().unwrap();
        out.reserve(followers.len());
        for &idx in &follower_key_indices[..followers.len()] {
            let k = &unique_keys[usize::from(idx)].key;
            out.push(Arc::clone(&cache.prepared[k].value));
        }
        return Ok(());
    }
    let owned_grids: Vec<String> = grids.into_iter().map(str::to_owned).collect();
    let owned_keys: Vec<(
        String,
        BTreeSet<engine_features::GridCell>,
        PreparationKey,
        NavigationProfile2d,
    )> = unique_keys
        .into_iter()
        .map(|entry| {
            (
                entry.grid.to_owned(),
                entry.exclusions.into_owned(),
                entry.key,
                entry.profile,
            )
        })
        .collect();
    let cache = world.resource_mut::<Navigation2dCache>().unwrap();
    cache
        .sources
        .retain(|id, _| owned_grids.iter().any(|g| g == id));
    cache.prepared.retain(|k, entry| {
        owned_keys.iter().any(|(_, _, uk, _)| uk == k)
            && owned_grids.iter().any(|g| g == &entry.grid)
    });
    cache.routes.retain(|id, _| {
        followers
            .binary_search_by(|f| f.id.as_str().cmp(id.as_str()))
            .is_ok()
    });
    for (grid, source) in changed {
        cache.prepared.retain(|_, entry| entry.grid != grid);
        cache.sources.insert(grid, source);
    }
    let mut unique_prepared = Vec::with_capacity(owned_keys.len());
    for (grid, exclusions, k, profile) in owned_keys {
        if let Some(entry) = cache.prepared.get(&k) {
            unique_prepared.push(Arc::clone(&entry.value));
        } else {
            let source = &cache.sources[&grid];
            let prepared = Arc::new(prepare_navigation_grid2d(
                &source.map,
                &source.frame,
                &profile,
                &exclusions,
            )?);
            cache.prepared.insert(
                k,
                Prepared {
                    grid,
                    source_hash: source.hash.clone(),
                    value: Arc::clone(&prepared),
                },
            );
            unique_prepared.push(prepared);
        }
    }
    out.reserve(followers.len());
    for &idx in &follower_key_indices[..followers.len()] {
        out.push(Arc::clone(&unique_prepared[usize::from(idx)]));
    }
    Ok(())
}

#[cfg(test)]
#[path = "navigation2d_cache_tests.rs"]
mod tests;
