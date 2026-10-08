//! Isolated sprite authoring. Preview controls never become source edits, and
//! every candidate retains the document/catalog pair observed by its caller.
use crate::{CliError, project::Project, store::SceneStore, wire_value};
use engine_features::{SPRITE_ANIMATION, SpriteAnimation};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum SpritesRequest {
    Inspect {
        scene: String,
        #[serde(default)]
        entity: Option<String>,
    },
    Preview {
        scene: String,
        entity: String,
        ticks: u32,
        #[serde(default)]
        clip: Option<String>,
        #[serde(default)]
        candidate: Option<Box<SpriteAnimation>>,
        document_revision: String,
        validation_catalog: String,
    },
}
impl SpritesRequest {
    fn scene(&self) -> &str {
        match self {
            Self::Inspect { scene, .. } | Self::Preview { scene, .. } => scene,
        }
    }
}
fn sprite_error(message: impl ToString) -> CliError {
    CliError::new("sprites_invalid", message.to_string(), json!({}))
}
impl Project {
    pub fn sprites(&self, request: SpritesRequest) -> Result<Value, CliError> {
        if let Some(result) =
            crate::toolchain::dispatch_read_only(self.root(), "sprites", wire_value(&request)?)
        {
            return result;
        }
        let loaded = {
            let _guard = self.observation_guard()?;
            SceneStore::open_for_observation(&self.scene_path(request.scene())?)?.read_scene()?
        };
        let mut result = json!({
            "path":request.scene(), "scope":"isolated_sprite_without_game_startup", "read_only":true,
            "document_id":loaded.document_id, "document_revision":loaded.document_revision,
            "scene_revision":loaded.model.revision(), "validation_catalog":crate::store::catalog_revision(),
            "limits":{"preview_ticks":600,"frames":256,"clips":64,"steps":1024}
        });
        match request {
            SpritesRequest::Inspect { entity, .. } => {
                let ids = match entity {
                    Some(id) => vec![id],
                    None => loaded
                        .model
                        .entities
                        .iter()
                        .filter(|(_, e)| e.components.contains_key("engine.sprite@1"))
                        .map(|(id, _)| id.clone())
                        .collect(),
                };
                let mut sprites = Vec::new();
                for id in ids {
                    let source = loaded
                        .model
                        .entities
                        .get(&id)
                        .ok_or_else(|| sprite_error("Unknown sprite entity"))?;
                    let sprite = source
                        .components
                        .get("engine.sprite@1")
                        .ok_or_else(|| sprite_error("Selected entity has no sprite"))?;
                    let sprite: engine_core::Sprite = serde_json::from_value(sprite.clone())
                        .map_err(crate::serialization_error)?;
                    sprites.push(json!({"id":id,"label":source.label,"sprite":sprite,
                        "component":source.components.get(SPRITE_ANIMATION)}));
                }
                result["sprites"] = json!(sprites);
            }
            SpritesRequest::Preview {
                entity,
                ticks,
                clip,
                candidate,
                document_revision,
                validation_catalog,
                ..
            } => {
                if document_revision != loaded.document_revision
                    || validation_catalog != crate::store::catalog_revision()
                {
                    return Err(CliError::new(
                        "sprites_conflict",
                        "Preview guards no longer match the observed source/application; inspect and reconsider the edit",
                        json!({"expected_document_revision":document_revision,"actual_document_revision":loaded.document_revision,
                            "expected_validation_catalog":validation_catalog,"actual_validation_catalog":crate::store::catalog_revision()}),
                    ));
                }
                if ticks > 600 {
                    return Err(sprite_error("Sprite preview is bounded to 600 ticks"));
                }
                let mut source = loaded.model;
                let components = &mut source
                    .entities
                    .get_mut(&entity)
                    .ok_or_else(|| sprite_error("Unknown sprite entity"))?
                    .components;
                if !components.contains_key("engine.sprite@1") {
                    return Err(sprite_error("Selected entity has no sprite"));
                }
                let component = match candidate {
                    Some(candidate) => wire_value(&candidate)?,
                    None => components.get(SPRITE_ANIMATION).cloned().ok_or_else(|| {
                        sprite_error("Provide a candidate to animate a static sprite")
                    })?,
                };
                let registry =
                    engine_runtime::application_registry().map_err(crate::runtime_error)?;
                let diagnostics = registry.validate_component(SPRITE_ANIMATION, &component);
                if !diagnostics.is_empty() {
                    return Err(CliError::new(
                        "sprites_unsupported",
                        "Selected application does not admit this sprite animation",
                        json!({"diagnostics":diagnostics}),
                    ));
                }
                components.insert(SPRITE_ANIMATION.into(), component.clone());
                let diagnostics = source.validate_with_registry(&registry);
                if !diagnostics.is_empty() {
                    return Err(CliError::new(
                        "sprites_unsupported",
                        "Selected application does not admit the complete candidate scene",
                        json!({"diagnostics":diagnostics}),
                    ));
                }
                if serde_json::to_vec_pretty(&source)
                    .map_err(crate::serialization_error)?
                    .len()
                    > engine_model::MAX_JSON_BYTES
                {
                    return Err(sprite_error(
                        "Candidate scene exceeds the 8 MiB scene limit",
                    ));
                }
                // The runtime helper retains only presentation dependencies and
                // runs reusable sprite playback; no application startup is called.
                let preview = engine_features::preview_sprite_animation(
                    &source,
                    &entity,
                    clip.as_deref(),
                    ticks,
                )
                .map_err(sprite_error)?;
                {
                    let _guard = self.observation_guard()?;
                    self.validate_assets(&preview.scene)?;
                }
                result["entity"] = json!(entity);
                result["candidate_component"] = json!({SPRITE_ANIMATION:component});
                result["preview"] = wire_value(&preview)?;
            }
        }
        Ok(result)
    }
}

pub fn request_schema() -> Value {
    let scene = json!({"type":"string","description":"Existing project-relative scene"});
    let entity =
        json!({"type":"string","format":"uuid","description":"Entity containing engine.sprite@1"});
    json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["action","scene"],"properties":{
            "action":{"const":"inspect"},"scene":scene,"entity":entity}},
        {"type":"object","additionalProperties":false,"required":["action","scene","entity","ticks","document_revision","validation_catalog"],"properties":{
            "action":{"const":"preview"},"scene":scene,"entity":entity,
            "ticks":{"type":"integer","minimum":0,"maximum":600},
            "clip":{"type":"string","description":"Preview-only clip override"},
            "candidate":{"type":"object","description":"Complete engine.sprite_animation@1 source; no persistent change occurs"},
            "document_revision":{"type":"string","description":"Original source observation"},
            "validation_catalog":{"type":"string","description":"Original application catalog"}}}
    ]})
}
