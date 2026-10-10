//! Read-only sequence discovery and guarded candidate preparation. This layer
//! never starts a game: preview returns a descriptor for the isolated Wasm API.

use crate::{CliError, authoring::component_change_operations, project::Project, wire_value};
use engine_features::sequence::{SEQUENCE, Sequence};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const MAX_INSPECT_ENTITIES: usize = 32;
const MAX_TARGETS_PER_ENTITY: usize = 256;
const MAX_PREVIEW_TICKS: u32 = 600;

fn default_inspect_limit() -> usize {
    16
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum SequenceRequest {
    Inspect {
        scene: String,
        #[serde(default)]
        entity_id: Option<String>,
        /// Focus parameter-heavy plugin catalogs without dropping diagnostics.
        #[serde(default)]
        property: Option<String>,
        #[serde(default)]
        after_entity_id: Option<String>,
        #[serde(default = "default_inspect_limit")]
        limit: usize,
        #[serde(default)]
        document_revision: Option<String>,
        #[serde(default)]
        validation_catalog: Option<String>,
    },
    Prepare {
        scene: String,
        entity_id: String,
        document_revision: String,
        validation_catalog: String,
        candidate: Box<Sequence>,
    },
    Preview {
        scene: String,
        entity_id: String,
        document_revision: String,
        validation_catalog: String,
        #[serde(default)]
        candidate: Option<Box<Sequence>>,
        #[serde(default)]
        ticks: u32,
        #[serde(default)]
        seed: u32,
    },
}

impl SequenceRequest {
    fn scene(&self) -> &str {
        match self {
            Self::Inspect { scene, .. }
            | Self::Prepare { scene, .. }
            | Self::Preview { scene, .. } => scene,
        }
    }

    fn guards(&self) -> (Option<&str>, Option<&str>) {
        match self {
            Self::Inspect {
                document_revision,
                validation_catalog,
                ..
            } => (document_revision.as_deref(), validation_catalog.as_deref()),
            Self::Prepare {
                document_revision,
                validation_catalog,
                ..
            }
            | Self::Preview {
                document_revision,
                validation_catalog,
                ..
            } => (Some(document_revision), Some(validation_catalog)),
        }
    }
}

fn sequence_error(message: impl ToString) -> CliError {
    CliError::new("sequence_invalid", message.to_string(), json!({}))
}

impl Project {
    pub fn sequence(&self, request: SequenceRequest) -> Result<Value, CliError> {
        // Dispatch before acquiring source locks. A stale selected build or
        // pending recovery is a rejection, never an implicit rebuild or repair.
        if let Some(result) =
            crate::toolchain::dispatch_read_only(self.root(), "sequence", wire_value(&request)?)
        {
            return result;
        }
        let observed = self.observe_authoring_scene(request.scene())?;
        let (document_revision, validation_catalog) = request.guards();
        if let Some(details) = observed.guard_conflict(document_revision, validation_catalog) {
            return Err(CliError::new(
                "sequence_conflict",
                "Original sequence observation changed; inspect and reconsider the edit",
                details,
            ));
        }
        let targets =
            engine_runtime::application_sequence_targets().map_err(crate::runtime_error)?;
        let mut result =
            observed.response(request.scene(), "isolated_sequence_without_game_startup");
        result["limits"] = json!({
            "inspect_entities": MAX_INSPECT_ENTITIES,
            "targets_per_entity": MAX_TARGETS_PER_ENTITY,
            "preview_ticks": MAX_PREVIEW_TICKS,
        });
        match request {
            SequenceRequest::Inspect {
                entity_id,
                property,
                after_entity_id,
                limit,
                document_revision,
                validation_catalog,
                ..
            } => {
                if !(1..=MAX_INSPECT_ENTITIES).contains(&limit) {
                    return Err(sequence_error("Inspection limit must be between 1 and 32"));
                }
                let contracts = targets.descriptors();
                if property.as_ref().is_some_and(|property| {
                    !contracts
                        .iter()
                        .any(|contract| &contract.property == property)
                }) {
                    return Err(sequence_error("Unknown registered target property"));
                }
                if after_entity_id.is_some()
                    && (entity_id.is_some()
                        || document_revision.is_none()
                        || validation_catalog.is_none())
                {
                    return Err(sequence_error(
                        "Paged inspection requires original document/catalog guards and cannot select one entity",
                    ));
                }
                if let Some(id) = entity_id.as_ref().or(after_entity_id.as_ref())
                    && !observed.model.entities.contains_key(id)
                {
                    return Err(sequence_error("Unknown inspection entity"));
                }
                let remaining: Vec<_> = observed
                    .model
                    .entities
                    .iter()
                    .filter(|(id, _)| {
                        entity_id.as_ref().is_none_or(|selected| selected == *id)
                            && after_entity_id.as_ref().is_none_or(|after| *id > after)
                    })
                    .collect();
                let truncated = remaining.len() > limit;
                let entities = remaining
                    .iter()
                    .take(limit)
                    .map(|(id, entity)| {
                        let (inspected, total_targets) = targets.inspect_entity_limited(
                            &observed.model,
                            id,
                            property.as_deref(),
                            MAX_TARGETS_PER_ENTITY,
                        );
                        json!({
                            "entity_id":id,
                            "label":entity.label,
                            "sequence":entity.components.get(SEQUENCE),
                            "targets":inspected,
                            "total_targets":total_targets,
                            "targets_truncated":total_targets > MAX_TARGETS_PER_ENTITY,
                        })
                    })
                    .collect::<Vec<_>>();
                result["target_contracts"] = wire_value(&contracts)?;
                result["page"] = json!({
                    "limit":limit,
                    "total_entities":observed.model.entities.len(),
                    "returned":entities.len(),
                    "truncated":truncated,
                    "next_after_entity_id":if truncated {entities.last().map(|row|row["entity_id"].clone())} else {None},
                });
                result["entities"] = json!(entities);
            }
            request => {
                let (entity_id, candidate, preview) = match request {
                    SequenceRequest::Prepare {
                        entity_id,
                        candidate,
                        ..
                    } => (entity_id, Some(candidate), None),
                    SequenceRequest::Preview {
                        entity_id,
                        candidate,
                        ticks,
                        seed,
                        ..
                    } => {
                        if ticks > MAX_PREVIEW_TICKS {
                            return Err(sequence_error(
                                "Sequence previews allow at most 600 ticks",
                            ));
                        }
                        (entity_id, candidate, Some((ticks, seed)))
                    }
                    SequenceRequest::Inspect { .. } => unreachable!(),
                };
                let original = observed.model.entities.get(&entity_id).ok_or_else(|| {
                    CliError::new(
                        "sequence_entity_missing",
                        "Destination sequence entity does not exist",
                        json!({"entity_id":entity_id}),
                    )
                })?;
                let old = original.components.get(SEQUENCE);
                let source = match candidate {
                    Some(candidate) => *candidate,
                    None => serde_json::from_value(old.cloned().ok_or_else(|| {
                        sequence_error("Provide a candidate to create a sequence")
                    })?)
                    .map_err(crate::serialization_error)?,
                };
                let component = wire_value(&source)?;
                let mut candidate_scene = observed.model.clone();
                candidate_scene
                    .entities
                    .get_mut(&entity_id)
                    .expect("Destination was checked above")
                    .components
                    .insert(SEQUENCE.into(), component.clone());
                let registry =
                    engine_runtime::application_registry().map_err(crate::runtime_error)?;
                let diagnostics = candidate_scene.validate_with_registry(&registry);
                if !diagnostics.is_empty() {
                    return Err(CliError::new(
                        "sequence_candidate_invalid",
                        "Selected application does not admit the complete sequence candidate",
                        json!({"diagnostics":diagnostics}),
                    ));
                }
                let bytes = serde_json::to_vec_pretty(&candidate_scene)
                    .map_err(crate::serialization_error)?;
                if bytes.len() > engine_model::MAX_JSON_BYTES {
                    return Err(CliError::new(
                        "sequence_scene_capacity",
                        "Candidate exceeds the persisted scene byte limit",
                        json!({"actual_bytes":bytes.len(),"maximum_bytes":engine_model::MAX_JSON_BYTES}),
                    ));
                }
                {
                    let _guard = self.observation_guard()?;
                    self.validate_assets(&candidate_scene)?;
                }
                result["entity_id"] = json!(entity_id);
                result["candidate_component"] = json!({SEQUENCE:component});
                result["operations"] = json!(component_change_operations(
                    &observed.document_id,
                    &entity_id,
                    SEQUENCE,
                    old,
                    Some(&component),
                )?);
                if let Some((ticks, seed)) = preview {
                    result["preview"] = json!({
                        "format":"engine-sequence-preview",
                        "version":1,
                        "api":"WasmSimulation.sequence_preview",
                        "isolation":"Detached feature runtime; no game startup, live stepping or publication",
                        "executed":false,
                        "gpu_verified":false,
                        "candidate_scene":candidate_scene,
                        "sequence_entity_id":entity_id,
                        "ticks":ticks,
                        "seed":seed,
                        "document_revision":observed.document_revision,
                        "validation_catalog":observed.validation_catalog,
                    });
                }
            }
        }
        Ok(result)
    }
}

pub fn request_schema() -> Value {
    let scene = json!({"type":"string","description":"Existing project-relative scene"});
    let entity = json!({"type":"string","format":"uuid"});
    let revision = json!({"type":"string","description":"Original observation; never silently refresh on conflict"});
    let candidate = json!({"type":"object","description":"Complete engine.sequence@1 replacement; inspect its registered component descriptor for typed tracks, keys, cues and sections"});
    let mut variants = vec![json!({
        "type":"object","additionalProperties":false,"required":["action","scene"],"properties":{
            "action":{"const":"inspect"},"scene":scene,"entity_id":entity,
            "property":{"type":"string","description":"Optional exact registered property name, useful when an entity's target list is truncated"},
            "after_entity_id":{"type":"string","format":"uuid","description":"Continue after this entity using the original document_revision and validation_catalog; incompatible with entity_id"},
            "limit":{"type":"integer","minimum":1,"maximum":MAX_INSPECT_ENTITIES,"default":16},
            "document_revision":revision,"validation_catalog":revision,
        }
    })];
    for action in ["prepare", "preview"] {
        let mut variant = json!({
            "type":"object","additionalProperties":false,
            "required":["action","scene","entity_id","document_revision","validation_catalog"],
            "properties":{
                "action":{"const":action},"scene":scene,"entity_id":entity,
                "document_revision":revision,"validation_catalog":revision,"candidate":candidate,
            }
        });
        if action == "prepare" {
            variant["required"]
                .as_array_mut()
                .unwrap()
                .push(json!("candidate"));
        } else {
            variant["properties"]["ticks"] =
                json!({"type":"integer","minimum":0,"maximum":MAX_PREVIEW_TICKS,"default":0});
            variant["properties"]["seed"] =
                json!({"type":"integer","minimum":0,"maximum":u32::MAX,"default":0});
        }
        variants.push(variant);
    }
    json!({"oneOf":variants})
}
