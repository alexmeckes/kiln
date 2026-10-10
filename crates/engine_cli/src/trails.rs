//! Guarded trail authoring shared by CLI, HTTP and MCP. Candidate admission uses
//! the complete selected application before an isolated, reproducible preview.
use crate::{
    CliError,
    authoring::{AuthoringObservation, component_change_operations},
    project::Project,
    wire_value,
};
use engine_features::{TRAIL_EMITTER, TrailEmitter, TrailPreviewRequest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum TrailsRequest {
    Inspect {
        scene: String,
        #[serde(default)]
        emitter: Option<String>,
    },
    Prepare {
        scene: String,
        emitter: String,
        document_revision: String,
        validation_catalog: String,
        candidate: Box<TrailEmitter>,
    },
    Preview {
        scene: String,
        emitter: String,
        document_revision: String,
        validation_catalog: String,
        #[serde(default)]
        candidate: Option<Box<TrailEmitter>>,
        preview: TrailPreviewRequest,
    },
}

impl TrailsRequest {
    fn scene(&self) -> &str {
        match self {
            Self::Inspect { scene, .. }
            | Self::Prepare { scene, .. }
            | Self::Preview { scene, .. } => scene,
        }
    }
}

fn trail_error(message: impl ToString) -> CliError {
    CliError::new("trails_invalid", message.to_string(), json!({}))
}

fn check_guards(
    loaded: &AuthoringObservation,
    document_revision: &str,
    validation_catalog: &str,
) -> Result<(), CliError> {
    if let Some(details) = loaded.guard_conflict(Some(document_revision), Some(validation_catalog))
    {
        return Err(CliError::new(
            "trails_conflict",
            "Trail guards no longer match the observed scene/application; inspect and reconsider the request",
            details,
        ));
    }
    Ok(())
}

fn observed_emitter(scene: &engine_model::Scene, id: &str) -> Result<TrailEmitter, CliError> {
    let component = scene
        .entities
        .get(id)
        .and_then(|entity| entity.components.get(TRAIL_EMITTER))
        .ok_or_else(|| {
            CliError::new(
                "trails_emitter_missing",
                "Selected entity has no authored trail emitter",
                json!({"entity": id}),
            )
        })?;
    let emitter = serde_json::from_value(component.clone()).map_err(crate::serialization_error)?;
    engine_features::validate_trail_emitter(&emitter).map_err(trail_error)?;
    Ok(emitter)
}

impl Project {
    pub fn trails(&self, request: TrailsRequest) -> Result<Value, CliError> {
        // Read-only dispatch precedes every lock and never rebuilds a stale game.
        if let Some(result) =
            crate::toolchain::dispatch_read_only(self.root(), "trails", wire_value(&request)?)
        {
            return result;
        }
        let loaded = self.observe_authoring_scene(request.scene())?;
        let mut result = loaded.response(
            request.scene(),
            "isolated_trail_authoring_without_game_startup",
        );
        result["limits"] = json!({
            "emitters": engine_features::MAX_TRAIL_EMITTERS,
            "points_per_emitter": engine_features::MAX_TRAIL_POINTS_PER_EMITTER,
            "world_points": engine_features::MAX_WORLD_TRAIL_POINTS,
            "preview_ticks": 600,
        });
        match request {
            TrailsRequest::Inspect { emitter, .. } => {
                let ids: Vec<_> = match emitter {
                    Some(id) => vec![id],
                    None => loaded
                        .model
                        .entities
                        .iter()
                        .filter(|(_, entity)| entity.components.contains_key(TRAIL_EMITTER))
                        .map(|(id, _)| id.clone())
                        .collect(),
                };
                if ids.len() > engine_features::MAX_TRAIL_EMITTERS {
                    return Err(trail_error("Trail inspection exceeds the emitter budget"));
                }
                result["emitters"] = ids.into_iter().map(|id| {
                    let source = observed_emitter(&loaded.model, &id)?;
                    Ok(json!({
                        "id": id, "label": loaded.model.entities[&id].label,
                        "source_hash": engine_features::trail_source_hash(&source).map_err(trail_error)?,
                        "sample_target": source.sample_target, "texture": source.texture,
                        "component": source,
                    }))
                }).collect::<Result<Value, CliError>>()?;
                result["component_schema"] = engine_features::trail_emitter_schema();
                result["preview_schema"] = engine_features::trail_preview_request_schema();
            }
            TrailsRequest::Prepare {
                emitter,
                document_revision,
                validation_catalog,
                candidate,
                ..
            } => {
                check_guards(&loaded, &document_revision, &validation_catalog)?;
                let (_, operations, component) =
                    self.admit_trail_candidate(&loaded, &emitter, &candidate)?;
                result["entity"] = json!(emitter);
                result["candidate_component"] = json!({TRAIL_EMITTER: component});
                result["operations"] = json!(operations);
            }
            TrailsRequest::Preview {
                emitter,
                document_revision,
                validation_catalog,
                candidate,
                preview,
                ..
            } => {
                check_guards(&loaded, &document_revision, &validation_catalog)?;
                let candidate = match candidate {
                    Some(candidate) => *candidate,
                    None => observed_emitter(&loaded.model, &emitter)?,
                };
                let (scene, operations, component) =
                    self.admit_trail_candidate(&loaded, &emitter, &candidate)?;
                // No project/source locks survive into this isolated runtime.
                // Autoplay and motion stimuli apply only to its detached source.
                let preview = engine_features::preview_trails(&scene, &emitter, &preview)
                    .map_err(trail_error)?;
                result["entity"] = json!(emitter);
                result["candidate_component"] = json!({TRAIL_EMITTER: component});
                result["operations"] = json!(operations);
                result["preview"] = wire_value(&preview)?;
            }
        }
        Ok(result)
    }

    fn admit_trail_candidate(
        &self,
        loaded: &AuthoringObservation,
        emitter: &str,
        candidate: &TrailEmitter,
    ) -> Result<(engine_model::Scene, Vec<Value>, Value), CliError> {
        let original = loaded.model.entities.get(emitter).ok_or_else(|| {
            CliError::new(
                "trails_entity_missing",
                "Trail preparation requires an existing destination entity",
                json!({"entity": emitter}),
            )
        })?;
        let component = wire_value(candidate)?;
        let operations = component_change_operations(
            &loaded.document_id,
            emitter,
            TRAIL_EMITTER,
            original.components.get(TRAIL_EMITTER),
            Some(&component),
        )?;
        let mut scene = loaded.model.clone();
        scene
            .entities
            .get_mut(emitter)
            .unwrap()
            .components
            .insert(TRAIL_EMITTER.into(), component.clone());
        let registry = engine_runtime::application_registry().map_err(crate::runtime_error)?;
        let diagnostics = scene.validate_with_registry(&registry);
        if !diagnostics.is_empty() {
            return Err(CliError::new(
                "trails_unsupported",
                "Selected application does not admit the complete candidate trail scene",
                json!({"diagnostics": diagnostics}),
            ));
        }
        let bytes = serde_json::to_vec_pretty(&scene).map_err(crate::serialization_error)?;
        if bytes.len() > engine_model::MAX_JSON_BYTES {
            return Err(CliError::new(
                "trails_scene_capacity",
                "Prepared scene exceeds the persisted scene byte limit",
                json!({"actual_bytes": bytes.len(), "maximum_bytes": engine_model::MAX_JSON_BYTES}),
            ));
        }
        {
            let _guard = self.observation_guard()?;
            self.validate_assets(&scene)?;
        }
        Ok((scene, operations, component))
    }
}

pub fn request_schema() -> Value {
    let scene = json!({"type": "string", "description": "Project-relative authored scene path"});
    let emitter = json!({"type": "string", "format": "uuid", "description": "Stable authored destination entity UUID"});
    let document = json!({"type": "string", "description": "Original document revision. Do not refresh blindly after conflict."});
    let catalog = json!({"type": "string", "description": "Original selected-application validation catalog"});
    let candidate = engine_features::trail_emitter_schema();
    json!({
        "description": "Inspect, prepare or preview bounded trails without game startup or authored writes. Prepare/preview require original guards; publish exact returned operations through apply/transact.",
        "oneOf": [
            {"type": "object", "additionalProperties": false, "required": ["action", "scene"], "properties": {
                "action": {"const": "inspect"}, "scene": scene, "emitter": {"anyOf": [emitter, {"type": "null"}]}
            }},
            {"type": "object", "additionalProperties": false, "required": ["action", "scene", "emitter", "document_revision", "validation_catalog", "candidate"], "properties": {
                "action": {"const": "prepare"}, "scene": scene, "emitter": emitter,
                "document_revision": document, "validation_catalog": catalog, "candidate": candidate
            }},
            {"type": "object", "additionalProperties": false, "required": ["action", "scene", "emitter", "document_revision", "validation_catalog", "preview"], "properties": {
                "action": {"const": "preview"}, "scene": scene, "emitter": emitter,
                "document_revision": document, "validation_catalog": catalog,
                "candidate": {"anyOf": [candidate, {"type": "null"}]},
                "preview": engine_features::trail_preview_request_schema()
            }}
        ]
    })
}
