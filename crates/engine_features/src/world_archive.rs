//! Explicit dormant base-scene retention policy, authored beside the world graph.
use crate::{WORLD, WorldDefinition};
use bevy_ecs::prelude::Component;
use engine_core::EngineBuilder;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;
pub const WORLD_ARCHIVE: &str = "engine.world_archive@1";
pub const MAX_ARCHIVE_BYTES: u32 = 4 * 1024 * 1024;
fn default_budget() -> u32 {
    MAX_ARCHIVE_BYTES
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WorldArchive {
    pub scenes: BTreeSet<String>,
    #[serde(default = "default_budget")]
    pub max_bytes: u32,
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<WorldArchive>(WORLD_ARCHIVE, json!({
        "requires":[WORLD],
        "description":"Opt-in complete dormant base-scene checkpoints. Inactive scenes freeze; reentry shifts registered absolute clocks without startup. Active persistent groups and session-scoped resources replace their archived copies. Aggregate archived bytes are bounded; no silent eviction.",
        "fields":{"scenes":"1..64 declared playable scene UUIDs","max_bytes":"1..4194304, default4194304"}
    }), |source| {
        if source.scenes.is_empty() || source.scenes.len() > 64 || source.max_bytes == 0 || source.max_bytes > MAX_ARCHIVE_BYTES {
            return Err("World archives require 1..64 scenes and a byte budget in 1..4194304".into());
        }
        for id in &source.scenes { if !uuid::Uuid::parse_str(id).is_ok_and(|value| value.to_string() == *id) { return Err("Archive scenes require canonical UUIDs".into()); } }
        Ok(())
    })?;
    builder
        .model_registry_mut()
        .register_scene_validator("engine.world_archive@1", |scene| {
            let mut errors = Vec::new();
            for (id, entity) in &scene.entities {
                if let Some(value) = entity.components.get(WORLD_ARCHIVE)
                    && let Ok(source) = <WorldArchive as serde::Deserialize>::deserialize(value)
                {
                    let world = entity.components.get(WORLD).and_then(|value| {
                        <WorldDefinition as serde::Deserialize>::deserialize(value).ok()
                    });
                    if world.as_ref().is_none_or(|world| {
                        source
                            .scenes
                            .iter()
                            .any(|id| !world.scenes.contains_key(id))
                    }) {
                        errors.push(engine_model::Diagnostic::new(
                            "world_archive",
                            format!("/entities/{id}/components/{WORLD_ARCHIVE}"),
                            "Archive scenes must belong to the world graph on this entity",
                        ));
                    }
                }
            }
            errors
        })?;
    Ok(())
}
