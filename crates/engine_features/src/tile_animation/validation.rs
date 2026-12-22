use super::*;
use crate::{LEVEL_MAP, TileDiagnostic};
use engine_core::EngineWorld;
use engine_model::{Diagnostic, Scene};
use std::collections::BTreeSet;

fn error(path: String, message: &str) -> TileDiagnostic {
    TileDiagnostic {
        code: "tiles_animation".into(),
        path,
        message: message.into(),
        cell: None,
    }
}

/// Called from complete level-map validation. It also checks dormant definitions,
/// because unused atlas frames remain part of the same declared texture asset.
pub(crate) fn validate_definitions(map: &LevelMap) -> Result<(), TileDiagnostic> {
    let definitions = &map.tileset.frame_animations;
    let path = "/tileset/frame_animations";
    if definitions.len() > MAX_TILE_ANIMATIONS
        || definitions
            .iter()
            .map(|animation| animation.clip.frames.len())
            .sum::<usize>()
            > MAX_TILE_ANIMATION_STEPS
    {
        return Err(error(
            path.into(),
            "At most 64 tile animations and 1024 total steps per map",
        ));
    }
    let capacity = u64::from(map.tileset.atlas_columns) * u64::from(map.tileset.atlas_rows);
    let mut bases = BTreeSet::new();
    for (index, animation) in definitions.iter().enumerate() {
        let path = format!("{path}/{index}");
        let base = animation.base_frame;
        let clip = &animation.clip;
        if u64::from(base) >= capacity || !bases.insert(base) {
            return Err(error(
                path,
                "Animation base frames must be unique and inside the atlas",
            ));
        }
        if clip.frames.is_empty() || clip.frames[0].frame != base {
            return Err(error(
                path,
                "An animation needs at least one step and must start with its base frame",
            ));
        }
        let mut duration = 0u32;
        for (index, step) in clip.frames.iter().enumerate() {
            if u64::from(step.frame) >= capacity
                || !(1..=MAX_TILE_ANIMATION_TICKS).contains(&step.duration_ticks)
            {
                return Err(error(
                    format!("{path}/clip/frames/{index}"),
                    "Every step requires an atlas frame and 1..216000 duration_ticks",
                ));
            }
            duration = duration
                .checked_add(step.duration_ticks)
                .ok_or_else(|| error(path.clone(), "Animation duration overflow"))?;
        }
        if duration > MAX_TILE_ANIMATION_TICKS {
            return Err(error(
                path,
                "Each tile animation lasts at most 216000 ticks",
            ));
        }
    }
    Ok(())
}

pub(super) fn validate_source(map: &LevelMap) -> Result<(), String> {
    if map.tileset.frame_animations.is_empty() {
        return Err("Tile animation controls/state require a map with frame_animations".into());
    }
    if !crate::asset_id(&map.tileset.texture)
        || !(1..=256).contains(&map.tileset.atlas_columns)
        || !(1..=256).contains(&map.tileset.atlas_rows)
    {
        return Err("Tile animation needs a valid texture and atlas dimensions".into());
    }
    validate_definitions(map).map_err(|error| error.to_string())
}

#[derive(Clone, PartialEq, Eq)]
struct TileAnimationHashKey {
    texture: String,
    atlas_columns: u32,
    atlas_rows: u32,
    frame_animations: Vec<TileFrameAnimation>,
    animation_autoplay: bool,
}

static TILE_ANIMATION_HASH_CACHE: crate::SourceHashCache<TileAnimationHashKey> =
    crate::SourceHashCache::new();

fn tile_hash_matches(cached: &TileAnimationHashKey, map: &LevelMap) -> bool {
    cached.atlas_columns == map.tileset.atlas_columns
        && cached.atlas_rows == map.tileset.atlas_rows
        && cached.animation_autoplay == map.animation_autoplay
        && cached.texture == map.tileset.texture
        && cached.frame_animations == map.tileset.frame_animations
}
fn tile_hash_key(map: &LevelMap) -> TileAnimationHashKey {
    TileAnimationHashKey {
        texture: map.tileset.texture.clone(),
        atlas_columns: map.tileset.atlas_columns,
        atlas_rows: map.tileset.atlas_rows,
        frame_animations: map.tileset.frame_animations.clone(),
        animation_autoplay: map.animation_autoplay,
    }
}
fn compute_tile_animation_source_hash(map: &LevelMap) -> Result<String, String> {
    engine_core::canonical_hash(&(
        &map.tileset.texture,
        map.tileset.atlas_columns,
        map.tileset.atlas_rows,
        &map.tileset.frame_animations,
        map.animation_autoplay,
    ))
}

/// Cell placement and collision do not define a shared map clock. Repainting a
/// valid map retains phase; changing its atlas/timing requires explicit restart.
pub fn tile_animation_source_hash(map: &LevelMap) -> Result<String, String> {
    TILE_ANIMATION_HASH_CACHE.get_or_compute(
        map,
        tile_hash_matches,
        tile_hash_key,
        compute_tile_animation_source_hash,
    )
}
pub(super) fn tile_animation_source_hash_matches(
    map: &LevelMap,
    expected: &str,
) -> Result<bool, String> {
    TILE_ANIMATION_HASH_CACHE.matches_hash(
        map,
        expected,
        tile_hash_matches,
        tile_hash_key,
        compute_tile_animation_source_hash,
    )
}

pub fn validate_tile_animation_state(state: &TileAnimationState) -> Result<(), String> {
    if !crate::asset_id(&state.source_hash) || state.position_ticks > engine_core::MAX_TICK {
        return Err(
            "Tile animation state requires a source hash and a bounded integer clock".into(),
        );
    }
    Ok(())
}

pub(super) fn validate_pair(map: &LevelMap, state: &TileAnimationState) -> Result<(), String> {
    validate_source(map)?;
    validate_tile_animation_state(state)?;
    if !tile_animation_source_hash_matches(map, &state.source_hash)? {
        return Err(
            "Tile animation source changed; restart explicitly before advancing or restoring"
                .into(),
        );
    }
    validate_seek_position(map, state.position_ticks)?;
    if state.playing && terminal(map, state.position_ticks) {
        return Err("Tile animation clock disagrees with nonloop completion".into());
    }
    Ok(())
}

/// The behavior authoring validator and runtime seek use the same source-bound
/// range check, so a valid prepared command cannot fail solely on clip length.
pub(crate) fn validate_seek_position(map: &LevelMap, position_ticks: u64) -> Result<(), String> {
    validate_source(map)?;
    if position_ticks > engine_core::MAX_TICK {
        return Err("Tile seek exceeds engine integer clock bound".into());
    }
    if !map
        .tileset
        .frame_animations
        .iter()
        .any(|animation| animation.clip.looped)
    {
        let duration = map
            .tileset
            .frame_animations
            .iter()
            .map(|animation| animation.clip.duration_ticks())
            .max()
            .unwrap();
        if position_ticks > u64::from(duration) {
            return Err("Tile seek exceeds the longest nonloop duration".into());
        }
    }
    Ok(())
}

pub(super) fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut errors = Vec::new();
    for (id, entity) in &scene.entities {
        let Some(state) = entity.components.get(TILE_ANIMATION_STATE) else {
            continue;
        };
        let result = (|| {
            let map: LevelMap = serde_json::from_value(
                entity
                    .components
                    .get(LEVEL_MAP)
                    .ok_or("Tile animation state has no level map")?
                    .clone(),
            )
            .map_err(|e| e.to_string())?;
            let state: TileAnimationState =
                serde::Deserialize::deserialize(state).map_err(|e| e.to_string())?;
            validate_pair(&map, &state)
        })();
        if let Err(error) = result {
            errors.push(Diagnostic::new(
                "tiles_animation_state",
                format!("/entities/{id}/components/{TILE_ANIMATION_STATE}"),
                error,
            ));
        }
    }
    errors
}

pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    for (id, map) in world.iter::<LevelMap>() {
        if let Some(state) = world.get::<TileAnimationState>(id) {
            validate_pair(map, state)?;
        }
    }
    for (id, _) in world.iter::<TileAnimationState>() {
        if world.get::<LevelMap>(id).is_none() {
            return Err("Tile animation state has no level map".into());
        }
    }
    Ok(())
}
