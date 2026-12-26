use super::*;
use engine_core::{EngineWorld, EntityHandle, RenderEntity, TickContext, Transform};
use engine_model::{Diagnostic, Scene};
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Copy, PartialEq, Eq)]
struct ChunkSourceCacheKey {
    world_instance_id: u64,
    world_swap_epoch: u64,
    topology_epoch: u64,
    handle: u32,
    changed_tick: u32,
}

static CHUNK_OWNER_HASH_CACHE: OnceLock<Mutex<Vec<(ChunkSourceCacheKey, String)>>> =
    OnceLock::new();

fn verify_chunk_source_hash_for_handle(
    world: &EngineWorld,
    handle: EntityHandle,
    s: &ChunkedLevelMap,
    expected_hash: &str,
) -> Result<bool, String> {
    let changed_tick = world.component_last_changed_by_handle::<ChunkedLevelMap>(handle);
    let current_tick = world.ecs_change_tick();
    // Only reuse/populate the O(1) change-tick cache once the component's last write
    // occurred in a closed earlier tick so repeated in-tick mutations are never masked.
    if let Some(changed_tick) = changed_tick
        && changed_tick != current_tick
    {
        let key = ChunkSourceCacheKey {
            world_instance_id: world.world_instance_id(),
            world_swap_epoch: world.world_swap_epoch(),
            topology_epoch: world.topology_epoch(),
            handle: handle.raw(),
            changed_tick,
        };
        let cache = CHUNK_OWNER_HASH_CACHE.get_or_init(|| Mutex::new(Vec::new()));
        {
            let entries = cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((_, cached_hash)) = entries.iter().find(|(k, _)| *k == key) {
                return Ok(cached_hash == expected_hash);
            }
        }
        let hash = chunk_source_hash(s)?;
        let matches = hash == expected_hash;
        let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, slot)) = entries.iter_mut().find(|(k, _)| *k == key) {
            *slot = hash;
        } else {
            if entries.len() >= 64 {
                entries.remove(0);
            }
            entries.push((key, hash));
        }
        return Ok(matches);
    }
    source::chunk_source_hash_matches(s, expected_hash)
}

fn expected_for_handle<'a>(
    world: &EngineWorld,
    handle: EntityHandle,
    s: &'a ChunkedLevelMap,
    state: &ChunkStreamState,
) -> Result<std::borrow::Cow<'a, ChunkedLevelMap>, String> {
    state_valid(state)?;
    if !verify_chunk_source_hash_for_handle(world, handle, s, &state.source_hash)?
        || (state.ready
            && source::select_chunks_validated(s, state.sampled_center, &state.previous)?
                != state.resident)
        || (!state.ready
            && (!state.resident.is_empty()
                || !state.previous.is_empty()
                || !state.pages.is_empty()))
    {
        return Err("Chunk source or deterministic residency differs from saved selection; restart explicitly after source edits".into());
    }
    pages::resolve_chunk_pages_cow(s, &state.pages, &state.resident)
}

fn initial(s: &ChunkedLevelMap) -> Result<ChunkStreamState, String> {
    let resident = select_chunks(s, s.initial_center, &BTreeSet::new())?;
    let ready = pages::required(s, &resident).is_empty();
    Ok(ChunkStreamState {
        source_hash: chunk_source_hash(s)?,
        requested_center: s.initial_center,
        sampled_center: s.initial_center,
        previous: BTreeSet::new(),
        resident: if ready { resident } else { BTreeSet::new() },
        ready,
        pages: BTreeMap::new(),
        position_ticks: 0,
        playing: s.animation_autoplay,
    })
}
fn expected<'a>(
    s: &'a ChunkedLevelMap,
    state: &ChunkStreamState,
) -> Result<std::borrow::Cow<'a, ChunkedLevelMap>, String> {
    state_valid(state)?;
    if !source::chunk_source_hash_matches(s, &state.source_hash)?
        || (state.ready
            && source::select_chunks_validated(s, state.sampled_center, &state.previous)?
                != state.resident)
        || (!state.ready
            && (!state.resident.is_empty()
                || !state.previous.is_empty()
                || !state.pages.is_empty()))
    {
        return Err("Chunk source or deterministic residency differs from saved selection; restart explicitly after source edits".into());
    }
    pages::resolve_chunk_pages_cow(s, &state.pages, &state.resident)
}
fn projection_equal(a: &EntityDef, b: &EntityDef) -> bool {
    engine_core::canonical_hash(&json!(a)).ok() == engine_core::canonical_hash(&json!(b)).ok()
}
pub(super) fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut errors = Vec::new();
    let mut owners = 0;
    let mut source_cells = 0;
    let mut active_cells = 0;
    let mut cached_bytes = 0;
    let mut expected_children = BTreeSet::new();
    for (owner, e) in &scene.entities {
        let Some(v) = e.components.get(CHUNKED_LEVEL_MAP) else {
            continue;
        };
        owners += 1;
        let result: Result<(), String> = (|| {
            let source: ChunkedLevelMap =
                serde::Deserialize::deserialize(v).map_err(|e| e.to_string())?;
            validate_chunked_level_map(&source)?;
            source_cells += source.chunks.values().map(Vec::len).sum::<usize>();
            let pose: Transform = serde_json::from_value(
                e.components
                    .get("engine.transform3d@1")
                    .ok_or("Chunk owner transform missing")?
                    .clone(),
            )
            .map_err(|e| e.to_string())?;
            if pose != Transform::default()
                || e.parent.is_some()
                || e.components.contains_key(crate::LEVEL_MAP)
                || e.components.contains_key("engine.tilemap@1")
                || e.components.contains_key("engine.rigid_body2d@1")
                || e.components.contains_key("engine.rigid_body@1")
            {
                return Err("Chunk source requires an unparented identity nonphysical owner; position through explicit origin".into());
            }
            if source
                .focus
                .as_ref()
                .is_some_and(|id| !scene.entities.contains_key(id))
            {
                return Err("Chunk focus entity missing".into());
            }
            if let Some(v) = e.components.get(CHUNK_STREAM_STATE) {
                let state: ChunkStreamState =
                    serde::Deserialize::deserialize(v).map_err(|e| e.to_string())?;
                cached_bytes += state.pages.values().map(String::len).sum::<usize>();
                source_cells +=
                    state.pages.len() * (source.chunk_size[0] * source.chunk_size[1]) as usize;
                let resolved = expected(&source, &state)?;
                for c in &state.resident {
                    let id = chunk_entity_id(owner, *c)?;
                    let projected = source::project_validated(&resolved, owner, *c)?;
                    if scene
                        .entities
                        .get(&id)
                        .is_none_or(|actual| !projection_equal(actual, &projected))
                    {
                        return Err(format!(
                            "Owned chunk {id} is missing or its complete projection changed"
                        ));
                    }
                    expected_children.insert(id);
                    active_cells += (source.chunk_size[0] * source.chunk_size[1]) as usize;
                }
            }
            Ok(())
        })();
        if let Err(message) = result {
            errors.push(Diagnostic::new(
                "chunk_projection",
                format!("/entities/{owner}/components/{CHUNKED_LEVEL_MAP}"),
                message,
            ));
        }
    }
    for (id, e) in &scene.entities {
        if e.components.contains_key(LEVEL_CHUNK) && !expected_children.contains(id) {
            errors.push(Diagnostic::new(
                "chunk_ownership",
                format!("/entities/{id}"),
                "Generated chunk has no matching initialized owner",
            ));
        }
        if e.parent.as_ref().is_some_and(|p| {
            scene
                .entities
                .get(p)
                .is_some_and(|e| e.components.contains_key(LEVEL_CHUNK))
        }) {
            errors.push(Diagnostic::new("chunk_descendant",format!("/entities/{id}/parent"),"Generated chunks cannot own game entities; parent game state to an independent anchor"));
        }
    }
    if owners > 4 || source_cells > 131072 || active_cells > 16384 || cached_bytes > 4 * 1024 * 1024
    {
        errors.push(Diagnostic::new(
            "chunk_capacity",
            "/entities",
            "At most 4 chunk sources, 131072 inline/cached cells, 16384 resident cells and 4 MiB cached source bytes",
        ));
    }
    errors
}
pub(super) fn install(
    world: &mut EngineWorld,
    owner: &str,
    s: &ChunkedLevelMap,
    state: ChunkStreamState,
    replace: bool,
) -> Result<(), String> {
    // Build every fragment first. Ownership disallows game data on generated
    // entities, so replacement cannot silently discard gameplay components.
    let old = world
        .get::<ChunkStreamState>(owner)
        .map(|v| v.resident.clone())
        .unwrap_or_default();
    let mut additions = BTreeMap::new();
    for c in &state.resident {
        if replace || !old.contains(c) {
            let id = chunk_entity_id(owner, *c)?;
            if world.contains(&id)
                && world
                    .get::<LevelChunk>(&id)
                    .is_none_or(|m| m.owner != owner || m.coordinate != *c)
            {
                return Err("Generated chunk UUID collides with an existing entity".into());
            }
            additions.insert(id, source::project_validated(s, owner, *c)?);
        }
    }
    for c in &old {
        if replace || !state.resident.contains(c) {
            let id = chunk_entity_id(owner, *c)?;
            if world.contains(&id) {
                world.despawn(&id)?;
            }
        }
    }
    world.insert(owner, state)?;
    if !additions.is_empty() {
        world.spawn_batch(additions)?;
    }
    Ok(())
}
pub(crate) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<ChunkedLevelMap>() {
        return Ok(());
    }
    let uninitialized: Vec<String> = world
        .iter::<ChunkedLevelMap>()
        .filter(|(owner, _)| world.get::<ChunkStreamState>(owner).is_none())
        .map(|(owner, _)| owner.to_owned())
        .collect();
    for owner in uninitialized {
        let s = world.get::<ChunkedLevelMap>(&owner).unwrap().clone();
        let state = initial(&s)?;
        install(world, &owner, &s, state, false)?;
    }
    Ok(())
}
pub(crate) fn reconcile(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
    initialize(world, ctx)?;
    validate_world(world)
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<ChunkedLevelMap>() {
        return Ok(());
    }
    for (handle, source) in world.iter_handles::<ChunkedLevelMap>() {
        expected_for_handle(
            world,
            handle,
            source,
            world
                .get_by_handle::<ChunkStreamState>(handle)
                .ok_or("Chunk source missing initialized state")?,
        )?;
    }
    Ok(())
}
pub(super) fn center(
    world: &EngineWorld,
    s: &ChunkedLevelMap,
    state: &ChunkStreamState,
) -> Result<[i32; 2], String> {
    let Some(focus) = &s.focus else {
        return Ok(state.requested_center);
    };
    let position = world.world_transform(focus)?.translation;
    let value = [
        libm::floorf((position[0] - s.origin[0]) / (s.chunk_size[0] as f32 * s.cell_size[0])),
        libm::floorf((s.origin[1] - position[1]) / (s.chunk_size[1] as f32 * s.cell_size[1])),
    ];
    if value
        .iter()
        .any(|n| !n.is_finite() || !(-32768. ..=32767.).contains(n))
    {
        return Err("Chunk focus outside supported coordinate domain".into());
    }
    Ok(value.map(|v| v as i32))
}
fn verify_chunk_source_hash_for_handle_read(
    world: &engine_core::ReadWorld<'_>,
    handle: EntityHandle,
    s: &ChunkedLevelMap,
    expected_hash: &str,
) -> Result<bool, String> {
    let changed_tick = world.component_last_changed_by_handle::<ChunkedLevelMap>(handle)?;
    let current_tick = world.ecs_change_tick();
    if let Some(changed_tick) = changed_tick
        && changed_tick != current_tick
    {
        let key = ChunkSourceCacheKey {
            world_instance_id: world.world_instance_id(),
            world_swap_epoch: world.world_swap_epoch(),
            topology_epoch: world.topology_epoch(),
            handle: handle.raw(),
            changed_tick,
        };
        let cache = CHUNK_OWNER_HASH_CACHE.get_or_init(|| Mutex::new(Vec::new()));
        {
            let entries = cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((_, cached_hash)) = entries.iter().find(|(k, _)| *k == key) {
                return Ok(cached_hash == expected_hash);
            }
        }
        let hash = chunk_source_hash(s)?;
        let matches = hash == expected_hash;
        let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, slot)) = entries.iter_mut().find(|(k, _)| *k == key) {
            *slot = hash;
        } else {
            if entries.len() >= 64 {
                entries.remove(0);
            }
            entries.push((key, hash));
        }
        return Ok(matches);
    }
    source::chunk_source_hash_matches(s, expected_hash)
}

fn expected_for_handle_read<'a>(
    world: &engine_core::ReadWorld<'_>,
    handle: EntityHandle,
    s: &'a ChunkedLevelMap,
    state: &ChunkStreamState,
) -> Result<std::borrow::Cow<'a, ChunkedLevelMap>, String> {
    state_valid(state)?;
    if !verify_chunk_source_hash_for_handle_read(world, handle, s, &state.source_hash)?
        || (state.ready
            && source::select_chunks_validated(s, state.sampled_center, &state.previous)?
                != state.resident)
        || (!state.ready
            && (!state.resident.is_empty()
                || !state.previous.is_empty()
                || !state.pages.is_empty()))
    {
        return Err("Chunk source or deterministic residency differs from saved selection; restart explicitly after source edits".into());
    }
    pages::resolve_chunk_pages_cow(s, &state.pages, &state.resident)
}

fn center_read(
    world: &engine_core::ReadWorld<'_>,
    s: &ChunkedLevelMap,
    state: &ChunkStreamState,
) -> Result<[i32; 2], String> {
    let Some(focus) = &s.focus else {
        return Ok(state.requested_center);
    };
    let position = world.world_transform(focus)?.translation;
    let value = [
        libm::floorf((position[0] - s.origin[0]) / (s.chunk_size[0] as f32 * s.cell_size[0])),
        libm::floorf((s.origin[1] - position[1]) / (s.chunk_size[1] as f32 * s.cell_size[1])),
    ];
    if value
        .iter()
        .any(|n| !n.is_finite() || !(-32768. ..=32767.).contains(n))
    {
        return Err("Chunk focus outside supported coordinate domain".into());
    }
    Ok(value.map(|v| v as i32))
}

fn stage_install(
    world: &engine_core::ReadWorld<'_>,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
    owner: &str,
    s: &ChunkedLevelMap,
    old_resident: &BTreeSet<[i32; 2]>,
    state: ChunkStreamState,
) -> Result<(), String> {
    let mut additions = BTreeMap::new();
    for c in &state.resident {
        if !old_resident.contains(c) {
            let id = chunk_entity_id(owner, *c)?;
            if world.contains(&id)?
                && world
                    .get::<LevelChunk>(&id)?
                    .is_none_or(|m| m.owner != owner || m.coordinate != *c)
            {
                return Err("Generated chunk UUID collides with an existing entity".into());
            }
            additions.insert(id, source::project_validated(s, owner, *c)?);
        }
    }
    for c in old_resident {
        if !state.resident.contains(c) {
            let id = chunk_entity_id(owner, *c)?;
            if world.contains(&id)? {
                out.stage_despawn(id)?;
            }
        }
    }
    out.set_component(owner, state)?;
    if !additions.is_empty() {
        out.stage_spawn_batch(additions)?;
    }
    Ok(())
}

pub(crate) fn is_active(world: &EngineWorld, _: &TickContext) -> bool {
    world.has_component_type::<ChunkedLevelMap>()
}

pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    _: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if !world.has_component_type::<ChunkedLevelMap>() {
        return Ok(());
    }
    let owners: Vec<(EntityHandle, String)> = world
        .iter_handles::<ChunkedLevelMap>()?
        .map(|(h, _)| Ok((h, world.entity_id(h)?.unwrap().to_owned())))
        .collect::<Result<_, String>>()?;

    for (handle, owner) in owners {
        let source = world.get_by_handle::<ChunkedLevelMap>(handle)?.unwrap();
        let existing_state = world.get_by_handle::<ChunkStreamState>(handle)?;
        let (state_owned, already_initialized) = if let Some(state) = existing_state {
            (std::borrow::Cow::Borrowed(state), true)
        } else {
            let init_state = initial(source)?;
            let empty_old = BTreeSet::new();
            stage_install(world, out, &owner, source, &empty_old, init_state.clone())?;
            (std::borrow::Cow::Owned(init_state), false)
        };
        let state = state_owned.as_ref();
        if already_initialized {
            expected_for_handle_read(world, handle, source, state)?;
        }
        let center = center_read(world, source, state)?;
        let selected = source::select_chunks_validated(source, center, &state.resident)?;
        let required = pages::required(source, &selected);
        let available = required.iter().all(|id| state.pages.contains_key(id));
        let next_ticks = if state.playing && !source.tileset.frame_animations.is_empty() {
            Some(
                state
                    .position_ticks
                    .checked_add(1)
                    .filter(|n| *n <= engine_core::MAX_TICK)
                    .ok_or("Chunk animation clock exhausted")?,
            )
        } else {
            None
        };
        let pages_unchanged = !available || state.pages.len() == required.len();
        let residency_unchanged = !available
            || (state.previous == state.resident
                && state.resident == selected
                && state.sampled_center == center
                && state.ready
                && pages_unchanged);
        if residency_unchanged {
            if let Some(ticks) = next_ticks {
                let mut next = state.clone();
                next.position_ticks = ticks;
                out.set_by_handle(handle, next)?;
            }
            continue;
        }
        let old_resident = state.resident.clone();
        let mut next_state = state.clone();
        let geometry_unchanged = next_state.resident == selected && pages_unchanged;
        if available {
            next_state.previous = next_state.resident.clone();
            next_state.resident = selected;
            next_state.sampled_center = center;
            next_state.ready = true;
            if !pages_unchanged {
                next_state.pages.retain(|id, _| required.contains(id));
            }
        }
        if let Some(ticks) = next_ticks {
            next_state.position_ticks = ticks;
        }
        if geometry_unchanged {
            out.set_component(&owner, next_state)?;
            continue;
        }
        let resolved =
            pages::resolve_chunk_pages_cow(source, &next_state.pages, &next_state.resident)?;
        stage_install(world, out, &owner, &resolved, &old_resident, next_state)?;
    }
    Ok(())
}

#[allow(dead_code)]
pub(crate) fn update(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<ChunkedLevelMap>() {
        return Ok(());
    }
    initialize(world, ctx)?;
    for owner in world.query::<ChunkedLevelMap>() {
        let (
            available,
            center,
            selected,
            required,
            next_ticks,
            residency_unchanged,
            pages_unchanged,
        ) = {
            let handle = world.entity_handle(&owner).unwrap();
            let source = world.get_by_handle::<ChunkedLevelMap>(handle).unwrap();
            let state = world.get_by_handle::<ChunkStreamState>(handle).unwrap();
            expected_for_handle(world, handle, source, state)?;
            let center = center(world, source, state)?;
            let selected = source::select_chunks_validated(source, center, &state.resident)?;
            let required = pages::required(source, &selected);
            let available = required.iter().all(|id| state.pages.contains_key(id));
            let next_ticks = if state.playing && !source.tileset.frame_animations.is_empty() {
                Some(
                    state
                        .position_ticks
                        .checked_add(1)
                        .filter(|n| *n <= engine_core::MAX_TICK)
                        .ok_or("Chunk animation clock exhausted")?,
                )
            } else {
                None
            };
            let pages_unchanged = !available || state.pages.len() == required.len();
            let residency_unchanged = !available
                || (state.previous == state.resident
                    && state.resident == selected
                    && state.sampled_center == center
                    && state.ready
                    && pages_unchanged);
            (
                available,
                center,
                selected,
                required,
                next_ticks,
                residency_unchanged,
                pages_unchanged,
            )
        };
        if residency_unchanged {
            if let Some(ticks) = next_ticks {
                world
                    .get_mut::<ChunkStreamState>(&owner)
                    .unwrap()
                    .position_ticks = ticks;
            }
            continue;
        }
        let mut state = world.get::<ChunkStreamState>(&owner).unwrap().clone();
        let geometry_unchanged = state.resident == selected && pages_unchanged;
        if available {
            state.previous = state.resident.clone();
            state.resident = selected;
            state.sampled_center = center;
            state.ready = true;
            if !pages_unchanged {
                state.pages.retain(|id, _| required.contains(id));
            }
        }
        // Keep the complete old geometry while the host fetches missing pages.
        // Never turn missing terrain data into an empty neighbor or partial floor.
        if let Some(ticks) = next_ticks {
            state.position_ticks = ticks;
        }
        if geometry_unchanged {
            world.insert(&owner, state)?;
            continue;
        }
        let source = world.get::<ChunkedLevelMap>(&owner).unwrap().clone();
        let resolved = pages::resolve_chunk_pages_cow(&source, &state.pages, &state.resident)?;
        install(world, &owner, &resolved, state, false)?;
    }
    Ok(())
}
pub fn request_chunk_center(
    world: &mut EngineWorld,
    owner: &str,
    center: [i32; 2],
) -> Result<(), String> {
    if !valid_coord(center) {
        return Err("Chunk center outside signed coordinate domain".into());
    }
    let s = world
        .get::<ChunkedLevelMap>(owner)
        .ok_or("Chunk source missing")?;
    if s.focus.is_some() {
        return Err(
            "Chunk center is owned by explicit focus; clear focus in source before manual control"
                .into(),
        );
    }
    let mut state = world
        .get::<ChunkStreamState>(owner)
        .ok_or("Chunk state missing")?
        .clone();
    state.requested_center = center;
    world.insert(owner, state)
}
/// Explicitly rebind a changed source and replace the complete active projection.
/// On a live trusted system failure the engine quarantines; use edited_candidate
/// with this entire operation when the old world must remain active on rejection.
pub fn restart_chunked_level_map(
    world: &mut EngineWorld,
    owner: &str,
    source: ChunkedLevelMap,
) -> Result<(), String> {
    let state = initial(&source)?;
    if world.get::<ChunkedLevelMap>(owner).is_none() {
        return Err("Chunk source missing".into());
    }
    world.insert(owner, source.clone())?;
    install(world, owner, &source, state, true)
}
pub(super) fn project_animation(
    world: &EngineWorld,
    entities: &mut [RenderEntity],
) -> Result<(), String> {
    if !world.has_component_type::<LevelChunk>() {
        return Ok(());
    }
    let mut frames = BTreeMap::new();
    for (owner, source) in world.iter::<ChunkedLevelMap>() {
        let ticks = world
            .get::<ChunkStreamState>(owner)
            .map_or(0, |s| s.position_ticks);
        frames.insert(
            owner,
            crate::tile_animation::sampled_frames(&source.tileset.frame_animations, ticks),
        );
    }
    for e in entities {
        if let Some(chunk) = world.get::<LevelChunk>(&e.id) {
            let samples = frames
                .get(chunk.owner.as_str())
                .ok_or("Chunk animation owner missing")?;
            let tiles = &mut e.tilemap.as_mut().ok_or("Chunk tilemap missing")?.tiles;
            for frame in tiles.iter_mut().flatten() {
                if let Some(value) = samples.get(frame) {
                    *frame = *value;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TileDefinition, Tileset};
    use engine_core::{EngineBuilder, InputState};

    #[test]
    fn chunk_source_hash_cache_stays_fast_and_catches_in_place_edits_immediately() {
        const OWNER: &str = "cc100000-0000-4000-8000-000000000001";
        let mut b = EngineBuilder::new();
        super::register(&mut b).unwrap();
        b.add_startup_system(
            engine_core::SystemDescriptor::new("features.chunks.initialize"),
            initialize,
        )
        .unwrap();
        b.add_system(
            engine_core::SystemDescriptor::new("features.chunks"),
            update,
        )
        .unwrap();
        b.add_system(
            engine_core::SystemDescriptor::new("test.chunk.mutator").after("features.chunks"),
            |world, ctx| {
                if ctx.tick == 5 {
                    world
                        .get_mut::<ChunkedLevelMap>(OWNER)
                        .unwrap()
                        .chunks
                        .get_mut("0,0")
                        .unwrap()[0] = None;
                }
                Ok(())
            },
        )
        .unwrap();
        b.add_restore_validator(validate_world);

        let mut tiles = BTreeMap::new();
        tiles.insert(
            "floor".into(),
            TileDefinition {
                frame: 0,
                solid: false,
                collision: None,
                terrain: None,
                tags: Vec::new(),
            },
        );
        let source = ChunkedLevelMap {
            tileset: Tileset {
                texture: "a".repeat(64),
                atlas_columns: 2,
                atlas_rows: 2,
                tiles,
                frame_animations: Vec::new(),
            },
            chunk_size: [4, 4],
            cell_size: [1.0, 1.0],
            chunks: BTreeMap::from([("0,0".into(), vec![Some("floor".into()); 16])]),
            chunk_assets: BTreeMap::new(),
            origin: [0.0, 0.0],
            initial_center: [0, 0],
            focus: None,
            load_radius: 0,
            keep_radius: 1,
            max_resident: 4,
            layer: 0,
            tint: [1.0; 4],
            filter: "nearest".into(),
            animation_autoplay: false,
        };
        let scene = Scene {
            schema_version: 1,
            id: "cc100000-0000-4000-8000-ffffffffffff".into(),
            label: "ChunkCacheTest".into(),
            entities: BTreeMap::from([(
                OWNER.into(),
                EntityDef {
                    label: "Map".into(),
                    parent: None,
                    components: BTreeMap::from([
                        ("engine.transform3d@1".into(), json!(Transform::default())),
                        (CHUNKED_LEVEL_MAP.into(), json!(source)),
                    ]),
                },
            )]),
        };
        let mut engine = b.build(scene, 7).unwrap();
        // Steady-state ticks (0..5) warm and hit the O(1) change-tick source hash cache.
        for _ in 0..5 {
            engine.step(InputState::default()).unwrap();
        }
        // Tick 5: in-place edit to ChunkedLevelMap AFTER features.chunks ran MUST be caught
        // IMMEDIATELY at the end of the very same tick by `validate_world`!
        let err = engine.step(InputState::default()).unwrap_err();
        assert!(
            err.contains("Chunk source or deterministic residency differs"),
            "expected source mismatch error, got {err}"
        );
    }
}
