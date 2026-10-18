//! Read-only recipe authoring. Publication uses ordinary guarded apply, including
//! the original complete destination observation; no callback/startup executes.
use super::*;
use engine_runtime::recipes::{self, CharacterRecipeOptions};

pub(super) fn request_schemas() -> Vec<Value> {
    let id = json!({"type":"string","format":"uuid"});
    let name = json!({"type":"string","minLength":1,"maxLength":96});
    let frame = json!({"type":"object","additionalProperties":false,"required":["uv_rect"],"properties":{
        "uv_rect":{"type":"array","minItems":4,"maxItems":4,"items":{"type":"number","minimum":0,"maximum":1}},
        "pivot":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"number","minimum":0,"maximum":1}},
        "size":{"type":["array","null"],"minItems":2,"maxItems":2,"items":{"type":"number","minimum":0.001,"maximum":1000}},
        "flip_x":{"type":"boolean"},"flip_y":{"type":"boolean"}}});
    let step = json!({"type":"object","additionalProperties":false,
        "required":["frame","duration_ticks"],"properties":{
            "frame":name,"duration_ticks":{"type":"integer","minimum":1,"maximum":216000},
            "marker":{"type":["string","null"],"maxLength":96}}});
    let clip = json!({"type":"object","additionalProperties":false,"required":["frames"],
        "properties":{"looped":{"type":"boolean"},
            "frames":{"type":"array","minItems":1,"maxItems":1024,"items":step}}});
    let animation = json!({"type":"object","additionalProperties":false,
        "required":["frames","clips","initial_clip"],"properties":{
            "frames":{"type":"object","minProperties":1,"maxProperties":256,"additionalProperties":frame},
            "clips":{"type":"object","minProperties":1,"maxProperties":64,"additionalProperties":clip},
            "initial_clip":name,"autoplay":{"type":"boolean","default":true}}});
    vec![
        json!({"type":"object","additionalProperties":false,"required":["operation","scene"],"properties":{"operation":{"const":"validate_controllable"},"scene":{"type":"string"}}}),
        json!({"type":"object","additionalProperties":false,"required":["operation","scene","document_revision","validation_catalog","options"],"properties":{
            "operation":{"const":"prepare_controllable"},"scene":{"type":"string"},"document_revision":{"type":"string"},"validation_catalog":{"type":"string"},
            "options":{"type":"object","additionalProperties":false,"required":["actor","visual","camera","hud","texture","animation","idle_clip","move_clip","spawn","max_speed"],"properties":{
                "actor":id,"visual":id,"camera":id,"hud":id,"texture":{"type":"string","pattern":"^[0-9a-f]{64}$"},"animation":animation,
                "idle_clip":name,"move_clip":name,"spawn":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"number","minimum":-10000,"maximum":10000}},"max_speed":{"type":"number","minimum":0.01,"maximum":100}}}}}),
    ]
}
fn catalog() -> Result<(Value, String), CliError> {
    let catalog = engine_runtime::application_catalog().map_err(crate::runtime_error)?;
    let descriptor = recipes::character_recipe_descriptor(&catalog);
    if descriptor["available"] != true {
        return Err(CliError::new(
            "character_recipe_unavailable",
            "Install the recipe in the selected application factory and explicitly rebuild before preparing or validating",
            descriptor,
        ));
    }
    let pause = catalog["extensions"]["engine.player_controls@1"]["pause_action"]
        .as_str()
        .unwrap()
        .to_owned();
    Ok((catalog, pause))
}
pub(super) fn validate(project: &Project, scene: &str) -> Result<Value, CliError> {
    let _ = catalog()?;
    let loaded = project.observe_authoring_scene(scene)?;
    // The selected registry already includes the shared recipe wiring validator.
    let registry = engine_runtime::application_registry().map_err(crate::runtime_error)?;
    let mut diagnostics = loaded.model.validate_with_registry(&registry);
    if !loaded
        .model
        .entities
        .values()
        .any(|e| e.components.contains_key(recipes::CHARACTER))
    {
        diagnostics.push(engine_model::Diagnostic::new(
            "character_missing",
            "/entities",
            "No controllable character is authored; prepare the recipe or select its scene",
        ));
    }
    let mut report = loaded.response(scene, "controllable_character_wiring_without_startup");
    report["passed"] = json!(diagnostics.is_empty());
    report["diagnostics"] = json!(diagnostics);
    Ok(report)
}
pub(super) fn prepare(
    project: &Project,
    scene: &str,
    revision: &str,
    validation_catalog: &str,
    options: CharacterRecipeOptions,
) -> Result<Value, CliError> {
    let (_, pause) = catalog()?;
    if serde_json::to_vec(&options)
        .map_err(crate::serialization_error)?
        .len()
        > 256 * 1024
    {
        return Err(invalid("Recipe options exceed 256 KiB", json!({})));
    }
    let loaded = project.observe_authoring_scene(scene)?;
    if let Some(details) = loaded.guard_conflict(Some(revision), Some(validation_catalog)) {
        return Err(CliError::new(
            "character_recipe_conflict",
            "Original destination/catalog guards changed; inspect and reconsider the recipe",
            details,
        ));
    }
    let entities =
        recipes::prepare_character_entities(&options, &pause).map_err(|e| invalid(e, json!({})))?;
    for id in entities.keys() {
        if loaded.model.entities.contains_key(id) {
            return Err(invalid(
                "Recipe never overwrites an existing entity; supply fresh stable IDs",
                json!({"entity":id}),
            ));
        }
    }
    let mut candidate = loaded.model.clone();
    candidate.entities.extend(entities.clone());
    let registry = engine_runtime::application_registry().map_err(crate::runtime_error)?;
    let diagnostics = candidate.validate_with_registry(&registry);
    if !diagnostics.is_empty() {
        return Err(CliError::new(
            "character_recipe_wiring",
            "Complete recipe candidate has invalid wiring; fix the diagnostic paths",
            json!({"diagnostics":diagnostics}),
        ));
    }
    if serde_json::to_vec(&candidate)
        .map_err(crate::serialization_error)?
        .len()
        > engine_model::MAX_JSON_BYTES
    {
        return Err(invalid(
            "Complete recipe scene exceeds scene byte limit",
            json!({}),
        ));
    }
    project.validate_assets(&candidate)?;
    let operations:Vec<_>=entities.iter().map(|(id,entity)|json!({"op":"entity.create","document_id":loaded.document_id,"entity_id":id,"entity":entity})).collect();
    let preparation_hash = engine_core::canonical_hash(&(
        &loaded.document_revision,
        &loaded.validation_catalog,
        &operations,
    ))
    .map_err(crate::runtime_error)?;
    let mut result = loaded.response(scene, "controllable_character_preparation_without_startup");
    result["recipe"] = json!(recipes::CHARACTER_RECIPE);
    result["preparation_hash"] = json!(preparation_hash);
    result["operations"] = json!(operations);
    result["passed"] = json!(true);
    Ok(result)
}
