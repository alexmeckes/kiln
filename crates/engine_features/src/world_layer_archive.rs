//! Opt-in ordinary additive entity retention, scoped by base scene and source.
use crate::{SCENE_LAYERS, SceneLayers, WORLD};
use engine_core::{Component, EngineBuilder};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;

pub const WORLD_LAYER_ARCHIVE: &str = "engine.world_layer_archive@1";
fn default_budget() -> u32 {
    crate::world_archive::MAX_ARCHIVE_BYTES
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WorldLayerArchive {
    pub layers: BTreeSet<String>,
    #[serde(default = "default_budget")]
    pub max_bytes: u32,
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<WorldLayerArchive>(WORLD_LAYER_ARCHIVE, json!({
        "requires":[WORLD, SCENE_LAYERS],
        "description":"Retain ordinary unloaded layer entities per base scene, including deletions, descendants and frozen component clocks. Live persistent groups and shared resources remain authoritative. Complete checkpoint witnesses validate dormant state; only entities rejoin the live world. Budget failure rejects admission without eviction.",
        "fields":{"layers":"1..64 declared additive scene UUIDs","max_bytes":"1..4194304 aggregate witness budget; default4194304"}
    }), |source| {
        if source.layers.is_empty() || source.layers.len() > 64 || source.max_bytes == 0 || source.max_bytes > crate::world_archive::MAX_ARCHIVE_BYTES || source.layers.iter().any(|id| !uuid::Uuid::parse_str(id).is_ok_and(|v| v.to_string() == *id)) {
            return Err("Layer archives require 1..64 canonical source UUIDs and a byte budget in 1..4194304".into());
        }
        Ok(())
    })?;
    builder
        .model_registry_mut()
        .register_scene_validator(WORLD_LAYER_ARCHIVE, |scene| {
            let mut errors = Vec::new();
            for (id, entity) in &scene.entities {
                if let Some(value) = entity.components.get(WORLD_LAYER_ARCHIVE)
                    && let Ok(policy) =
                        <WorldLayerArchive as serde::Deserialize>::deserialize(value)
                {
                    let layers = entity
                        .components
                        .get(SCENE_LAYERS)
                        .and_then(|v| <SceneLayers as serde::Deserialize>::deserialize(v).ok());
                    if layers
                        .as_ref()
                        .is_none_or(|s| policy.layers.iter().any(|id| !s.layers.contains_key(id)))
                    {
                        errors.push(engine_model::Diagnostic::new(
                            "layer_archive",
                            format!("/entities/{id}/components/{WORLD_LAYER_ARCHIVE}"),
                            "Retained layers must belong to the layer declaration on this entity",
                        ));
                    }
                }
            }
            errors
        })?;
    Ok(())
}
