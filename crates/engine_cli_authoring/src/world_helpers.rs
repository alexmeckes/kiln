//! Pure world-definition helpers shared across CLI authoring, transactions, and world resolution.

use engine_cli_core::{CliError, serialization_error};
use engine_features::{WORLD, WorldDefinition};
use engine_model::Scene;
use serde_json::json;

pub fn has_world(scene: &Scene) -> bool {
    scene
        .entities
        .values()
        .any(|entity| entity.components.contains_key(WORLD))
}

pub fn definition(scene: &Scene) -> Result<WorldDefinition, CliError> {
    let mut values = scene
        .entities
        .values()
        .filter_map(|entity| entity.components.get(WORLD));
    let value = values.next().ok_or_else(|| {
        CliError::new(
            "no_world_definition",
            "The selected scene has no engine.world@1 component",
            json!({"scene_id": scene.id}),
        )
    })?;
    if values.next().is_some() {
        return Err(CliError::new(
            "world_invalid",
            "A world root requires exactly one definition",
            json!({}),
        ));
    }
    let definition: WorldDefinition =
        serde_json::from_value(value.clone()).map_err(serialization_error)?;
    engine_features::validate_world_definition(&definition).map_err(|message| {
        CliError::new("world_invalid", message, json!({"scene_id": scene.id}))
    })?;
    Ok(definition)
}
