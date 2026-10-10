use super::*;
use engine_core::{EngineBuilder, RenderEntity};
use engine_model::{EntityDef, Scene};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TileAnimationPreview {
    /// Static sampled tilemap plus transform ancestry. No source ownership,
    /// collision, game plugin, or clock survives in this detached preview scene.
    pub scene: Scene,
    pub entity: String,
    pub ticks: u32,
    pub state: Option<TileAnimationState>,
    pub cells: Vec<TileAnimationCell>,
    pub presentation: Vec<RenderEntity>,
}

/// Bounded deterministic sampling of one authored map, including solid maps,
/// without loading physics or invoking game startup. Preview advances a private
/// clock regardless of authored autoplay and leaves source bytes untouched.
pub fn preview_tile_animation(
    scene: &Scene,
    entity: &str,
    ticks: u32,
) -> Result<TileAnimationPreview, String> {
    if scene.entities.len() > engine_model::MAX_ENTITIES || ticks > 600 {
        return Err("Tile animation preview requires a bounded scene and at most 600 ticks".into());
    }
    let original = scene
        .entities
        .get(entity)
        .ok_or("Tile preview entity does not exist")?;
    let map: LevelMap = serde_json::from_value(
        original
            .components
            .get(crate::LEVEL_MAP)
            .ok_or("Entity has no level map")?
            .clone(),
    )
    .map_err(|e| e.to_string())?;
    let cells = sample_tile_animation(&map, u64::from(ticks))?;
    let mut tilemap: engine_core::Tilemap = serde_json::from_value(
        crate::level_map_components(&map).map_err(|e| e.to_string())?["engine.tilemap@1"].clone(),
    )
    .map_err(|e| e.to_string())?;
    tilemap.tiles = cells.iter().map(|cell| cell.frame).collect();
    let state = if map.tileset.frame_animations.is_empty() {
        None
    } else {
        let mut state = initial(&map)?;
        state.position_ticks = if map
            .tileset
            .frame_animations
            .iter()
            .any(|animation| animation.clip.looped)
        {
            u64::from(ticks)
        } else {
            u64::from(ticks).min(u64::from(
                map.tileset
                    .frame_animations
                    .iter()
                    .map(|animation| animation.clip.duration_ticks())
                    .max()
                    .unwrap(),
            ))
        };
        state.playing = !terminal(&map, state.position_ticks);
        Some(state)
    };
    let mut entities = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut cursor = Some(entity.to_owned());
    while let Some(id) = cursor {
        if !seen.insert(id.clone()) {
            return Err("Tile preview ancestry contains a cycle".into());
        }
        let original = scene
            .entities
            .get(&id)
            .ok_or("Tile preview ancestor is missing")?;
        let mut components = BTreeMap::new();
        if let Some(transform) = original.components.get("engine.transform3d@1") {
            components.insert("engine.transform3d@1".into(), transform.clone());
        }
        if id == entity {
            components.insert(
                "engine.tilemap@1".into(),
                serde_json::to_value(&tilemap).map_err(|e| e.to_string())?,
            );
        }
        entities.insert(
            id,
            EntityDef {
                label: original.label.clone(),
                parent: original.parent.clone(),
                components,
            },
        );
        cursor = original.parent.clone();
    }
    let isolated = Scene {
        schema_version: scene.schema_version,
        id: scene.id.clone(),
        label: "Tile animation preview".into(),
        entities,
    };
    let run = EngineBuilder::new()
        .for_preview()
        .build(isolated.clone(), 0)?;
    Ok(TileAnimationPreview {
        scene: isolated,
        entity: entity.into(),
        ticks,
        state,
        cells,
        presentation: run.world().presentation()?,
    })
}
