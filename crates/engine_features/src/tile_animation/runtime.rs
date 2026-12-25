use super::*;
use engine_core::{EngineWorld, RenderEntity, TickContext};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TileAnimationSample {
    pub frame: u32,
    pub step: usize,
    pub position_ticks: u32,
    pub cycles: u64,
    pub finished: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TileAnimationCell {
    pub cell: [u32; 2],
    pub tile: Option<String>,
    pub base_frame: Option<u32>,
    pub frame: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub animation: Option<TileAnimationSample>,
}

fn sample(clip: &TileAnimationClip, ticks: u64) -> TileAnimationSample {
    let duration = u64::from(clip.duration_ticks());
    let position = if clip.looped {
        ticks % duration
    } else {
        ticks.min(duration)
    };
    let mut end = 0u64;
    let mut index = clip.frames.len() - 1;
    for (candidate, step) in clip.frames.iter().enumerate() {
        end += u64::from(step.duration_ticks);
        if position < end {
            index = candidate;
            break;
        }
    }
    TileAnimationSample {
        frame: clip.frames[index].frame,
        step: index,
        position_ticks: position as u32,
        cycles: if clip.looped { ticks / duration } else { 0 },
        finished: !clip.looped && ticks >= duration,
    }
}

pub(crate) fn sampled_frames(animations: &[TileFrameAnimation], ticks: u64) -> BTreeMap<u32, u32> {
    animations
        .iter()
        .map(|a| (a.base_frame, sample(&a.clip, ticks).frame))
        .collect()
}

fn samples(map: &LevelMap, ticks: u64) -> BTreeMap<u32, TileAnimationSample> {
    map.tileset
        .frame_animations
        .iter()
        .map(|animation| (animation.base_frame, sample(&animation.clip, ticks)))
        .collect()
}

/// Explain every row-major cell at a requested shared map clock. Terrain resolves
/// the base frame first. Sampled output is never recursively animated, even if it
/// happens to equal another animation's base frame.
pub fn sample_tile_animation(
    map: &LevelMap,
    position_ticks: u64,
) -> Result<Vec<TileAnimationCell>, String> {
    if position_ticks > engine_core::MAX_TICK {
        return Err("Tile sampling clock exceeds the engine integer bound".into());
    }
    let cells = crate::resolve_level_map(map).map_err(|error| error.to_string())?;
    let samples = samples(map, position_ticks);
    Ok(cells
        .into_iter()
        .map(|cell| {
            let animation = cell.frame.and_then(|frame| samples.get(&frame)).cloned();
            TileAnimationCell {
                cell: cell.cell,
                tile: cell.tile,
                base_frame: cell.frame,
                frame: animation.as_ref().map(|value| value.frame).or(cell.frame),
                animation,
            }
        })
        .collect())
}

fn current<'a>(
    world: &'a EngineWorld,
    id: &str,
) -> Result<(&'a LevelMap, TileAnimationState), String> {
    let source = world.get::<LevelMap>(id).ok_or("Entity has no level map")?;
    let state = world
        .get::<TileAnimationState>(id)
        .cloned()
        .map(Ok)
        .unwrap_or_else(|| initial(source))?;
    validation::validate_pair(source, &state)?;
    Ok((source, state))
}

/// Resume a retained clock. A map containing only completed nonloops stays paused.
pub fn tile_animation_play(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let (source, mut state) = current(world, id)?;
    state.playing = !terminal(source, state.position_ticks);
    world.insert(id, state)
}

pub fn tile_animation_pause(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let (_, mut state) = current(world, id)?;
    state.playing = false;
    world.insert(id, state)
}

/// Restart every declared tile animation at zero and play. This explicit command
/// may adopt a changed animation source; all ordinary controls reject source drift.
pub fn tile_animation_restart(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let source = world.get::<LevelMap>(id).ok_or("Entity has no level map")?;
    let mut state = initial(source)?;
    state.playing = true;
    world.insert(id, state)
}

/// Set the shared clock without stepping or emitting gameplay events. Loops use
/// modulo sampling; nonloops hold their endpoint. A completed all-nonloop map is
/// paused. Other seeks preserve playback. Clocks outside the bound are rejected.
pub fn tile_animation_seek(
    world: &mut EngineWorld,
    id: &str,
    position_ticks: u64,
) -> Result<(), String> {
    let (source, mut state) = current(world, id)?;
    state.position_ticks = position_ticks;
    if terminal(source, position_ticks) {
        state.playing = false;
    }
    validation::validate_pair(source, &state)?;
    world.insert(id, state)
}

pub(crate) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<LevelMap>() {
        return Ok(());
    }
    for id in world.query::<LevelMap>() {
        let source = world.get::<LevelMap>(&id).unwrap();
        if source.tileset.frame_animations.is_empty()
            || world.get::<TileAnimationState>(&id).is_some()
        {
            continue;
        }
        let state = initial(source)?;
        world.insert(&id, state)?;
    }
    Ok(())
}

pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    _: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    let has_maps = world.has_component_type::<LevelMap>();
    let has_states = world.has_component_type::<TileAnimationState>();
    if !has_maps && !has_states {
        return Ok(());
    }
    let mut initialized: Vec<(engine_core::EntityHandle, TileAnimationState)> = Vec::new();
    let mut handles: Vec<engine_core::EntityHandle> = Vec::new();
    if has_maps {
        for (handle, source) in world.iter_handles::<LevelMap>()? {
            if !source.tileset.frame_animations.is_empty()
                && world.get_by_handle::<TileAnimationState>(handle)?.is_none()
            {
                initialized.push((handle, initial(source)?));
                handles.push(handle);
            }
        }
    }
    if has_states {
        for (handle, _) in world.iter_handles::<TileAnimationState>()? {
            handles.push(handle);
        }
    }
    let mut updates: Vec<(engine_core::EntityHandle, TileAnimationState)> = Vec::new();
    for handle in handles {
        let source = world
            .get_by_handle::<LevelMap>(handle)?
            .ok_or("Entity has no level map")?;
        let (mut state, was_missing) =
            if let Some(pos) = initialized.iter().position(|(h, _)| *h == handle) {
                (initialized.swap_remove(pos).1, true)
            } else {
                (
                    world
                        .get_by_handle::<TileAnimationState>(handle)?
                        .unwrap()
                        .clone(),
                    false,
                )
            };
        validation::validate_pair(source, &state)?;
        if !state.playing {
            if was_missing {
                updates.push((handle, state));
            }
            continue;
        }
        let next_position = state
            .position_ticks
            .checked_add(1)
            .filter(|tick| *tick <= engine_core::MAX_TICK)
            .ok_or("Tile animation clock bound reached")?;
        let stop = terminal(source, next_position);
        state.position_ticks = next_position;
        if stop {
            state.playing = false;
        }
        validation::validate_tile_animation_state(&state)?;
        updates.push((handle, state));
    }
    if !updates.is_empty() {
        out.set_components_by_handle(updates)?;
    }
    Ok(())
}

pub(super) fn project(world: &EngineWorld, entities: &mut [RenderEntity]) -> Result<(), String> {
    if !world.has_component_type::<LevelMap>() {
        return Ok(());
    }
    for entity in entities {
        let Some(source) = world.get::<LevelMap>(&entity.id) else {
            continue;
        };
        if source.tileset.frame_animations.is_empty() {
            continue;
        }
        let (_, state) = current(world, &entity.id)?;
        let samples = samples(source, state.position_ticks);
        let tilemap = entity
            .tilemap
            .as_mut()
            .ok_or("Animated level map has no tilemap presentation")?;
        // The generated Tilemap already contains the terrain-resolved base frame.
        // Mutating this presentation clone preserves exact source/projection guards.
        for frame in tilemap.tiles.iter_mut().flatten() {
            if let Some(sample) = samples.get(frame) {
                *frame = sample.frame;
            }
        }
    }
    Ok(())
}
