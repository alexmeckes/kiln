//! Authored behavior discovery and guarded preparation. Registered validators
//! admit candidates; these operations never execute commands or game startup.

use crate::{CliError, authoring::component_change_operations, project::Project, wire_value};
use engine_features::behavior::{
    BEHAVIOR, BEHAVIOR_REGIONS, BEHAVIOR_REGIONS_STATE, BEHAVIOR_TREE, Behavior, BehaviorRegions,
    BehaviorTree,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const MAX_INSPECT_ENTITIES: usize = 32;

fn default_limit() -> usize {
    16
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum BehaviorRequest {
    Inspect {
        scene: String,
        #[serde(default)]
        entity_id: Option<String>,
        #[serde(default)]
        after_entity_id: Option<String>,
        #[serde(default = "default_limit")]
        limit: usize,
        #[serde(default)]
        document_revision: Option<String>,
        #[serde(default)]
        validation_catalog: Option<String>,
    },
    PrepareRegions {
        scene: String,
        entity_id: String,
        document_revision: String,
        validation_catalog: String,
        candidate: Box<BehaviorRegions>,
    },
    PrepareTree {
        scene: String,
        entity_id: String,
        document_revision: String,
        validation_catalog: String,
        candidate: Box<BehaviorTree>,
    },
    Prepare {
        scene: String,
        entity_id: String,
        document_revision: String,
        validation_catalog: String,
        candidate: Box<Behavior>,
    },
}

impl BehaviorRequest {
    fn scene(&self) -> &str {
        match self {
            Self::Inspect { scene, .. }
            | Self::Prepare { scene, .. }
            | Self::PrepareRegions { scene, .. }
            | Self::PrepareTree { scene, .. } => scene,
        }
    }

    fn guards(&self) -> (Option<&str>, Option<&str>) {
        match self {
            Self::Inspect {
                document_revision,
                validation_catalog,
                ..
            } => (document_revision.as_deref(), validation_catalog.as_deref()),
            Self::PrepareRegions {
                document_revision,
                validation_catalog,
                ..
            }
            | Self::PrepareTree {
                document_revision,
                validation_catalog,
                ..
            }
            | Self::Prepare {
                document_revision,
                validation_catalog,
                ..
            } => (Some(document_revision), Some(validation_catalog)),
        }
    }
}

fn invalid(message: &str) -> CliError {
    CliError::new("behavior_invalid", message, json!({}))
}

impl Project {
    pub fn behavior(&self, request: BehaviorRequest) -> Result<Value, CliError> {
        if let Some(result) =
            crate::toolchain::dispatch_read_only(self.root(), "behavior", wire_value(&request)?)
        {
            return result;
        }
        let observed = self.observe_authoring_scene(request.scene())?;
        let (document_revision, validation_catalog) = request.guards();
        if let Some(details) = observed.guard_conflict(document_revision, validation_catalog) {
            return Err(CliError::new(
                "behavior_conflict",
                "Original behavior observation changed; inspect and reconsider the edit",
                details,
            ));
        }
        let mut result = observed.response(request.scene(), "authored_behavior_without_startup");
        result["limits"] = json!({"inspect_entities":MAX_INSPECT_ENTITIES});
        match request {
            BehaviorRequest::Inspect {
                entity_id,
                after_entity_id,
                limit,
                document_revision,
                validation_catalog,
                ..
            } => {
                if !(1..=MAX_INSPECT_ENTITIES).contains(&limit) {
                    return Err(invalid("Inspection limit must be between 1 and 32"));
                }
                if after_entity_id.is_some()
                    && (entity_id.is_some()
                        || document_revision.is_none()
                        || validation_catalog.is_none())
                {
                    return Err(invalid(
                        "Paged inspection requires original document/catalog guards and cannot select one entity",
                    ));
                }
                if let Some(id) = entity_id.as_ref().or(after_entity_id.as_ref())
                    && !observed.model.entities.contains_key(id)
                {
                    return Err(invalid("Unknown inspection entity"));
                }
                let matching = observed
                    .model
                    .entities
                    .iter()
                    .filter(|(id, entity)| {
                        entity_id.as_ref().map_or_else(
                            || {
                                entity.components.contains_key(BEHAVIOR)
                                    || entity.components.contains_key(BEHAVIOR_TREE)
                                    || entity.components.contains_key(BEHAVIOR_REGIONS)
                            },
                            |selected| selected == *id,
                        ) && after_entity_id.as_ref().is_none_or(|after| *id > after)
                    })
                    .collect::<Vec<_>>();
                let entities = matching
                    .iter()
                    .take(limit)
                    .map(|(id, entity)| {
                        json!({
                            "entity_id":id, "label":entity.label,
                            "behavior":entity.components.get(BEHAVIOR),
                            "behavior_tree":entity.components.get(BEHAVIOR_TREE),
                            "behavior_regions":entity.components.get(BEHAVIOR_REGIONS),
                        })
                    })
                    .collect::<Vec<_>>();
                let truncated = matching.len() > limit;
                result["page"] = json!({
                    "limit":limit, "remaining_entities":matching.len(),
                    "returned":entities.len(), "truncated":truncated,
                    "next_after_entity_id":if truncated {entities.last().map(|row|row["entity_id"].clone())} else {None},
                });
                result["entities"] = json!(entities);
                result["contracts"] = wire_value(
                    &engine_runtime::application_behavior_registry()
                        .map_err(crate::runtime_error)?
                        .descriptors(),
                )?;
                result["runtime_observation"] = json!({
                    "component":"engine.behavior_state@1",
                    "regions_component":BEHAVIOR_REGIONS_STATE,
                    "access":"Inspect an isolated debugger snapshot for current state, timers and transition decisions",
                    "executed":false,
                });
            }
            request @ (BehaviorRequest::Prepare { .. }
            | BehaviorRequest::PrepareTree { .. }
            | BehaviorRequest::PrepareRegions { .. }) => {
                let (entity_id, key, component) = match request {
                    BehaviorRequest::Prepare {
                        entity_id,
                        candidate,
                        ..
                    } => (entity_id, BEHAVIOR, wire_value(&candidate)?),
                    BehaviorRequest::PrepareRegions {
                        entity_id,
                        candidate,
                        ..
                    } => (entity_id, BEHAVIOR_REGIONS, wire_value(&candidate)?),
                    BehaviorRequest::PrepareTree {
                        entity_id,
                        candidate,
                        ..
                    } => (entity_id, BEHAVIOR_TREE, wire_value(&candidate)?),
                    _ => unreachable!(),
                };
                let original = observed
                    .model
                    .entities
                    .get(&entity_id)
                    .ok_or_else(|| invalid("Destination behavior entity does not exist"))?;
                let mut candidate_scene = observed.model.clone();
                candidate_scene
                    .entities
                    .get_mut(&entity_id)
                    .expect("Destination was checked above")
                    .components
                    .insert(key.into(), component.clone());
                let registry =
                    engine_runtime::application_registry().map_err(crate::runtime_error)?;
                let diagnostics = candidate_scene.validate_with_registry(&registry);
                if !diagnostics.is_empty() {
                    return Err(CliError::new(
                        "behavior_candidate_invalid",
                        "Selected application does not admit the complete behavior candidate",
                        json!({"diagnostics":diagnostics}),
                    ));
                }
                let bytes = serde_json::to_vec_pretty(&candidate_scene)
                    .map_err(crate::serialization_error)?;
                if bytes.len() > engine_model::MAX_JSON_BYTES {
                    return Err(invalid("Candidate exceeds the persisted scene byte limit"));
                }
                {
                    let _guard = self.observation_guard()?;
                    self.validate_assets(&candidate_scene)?;
                }
                result["entity_id"] = json!(entity_id);
                result["candidate_component"] = json!({key:component});
                result["operations"] = json!(component_change_operations(
                    &observed.document_id,
                    &entity_id,
                    key,
                    original.components.get(key),
                    Some(&component),
                )?);
            }
        }
        Ok(result)
    }
}

pub fn request_schema() -> Value {
    let scene = json!({"type":"string","description":"Existing project-relative scene"});
    let entity = json!({"type":"string","format":"uuid"});
    let guard =
        json!({"type":"string","description":"Original observation; never refresh silently"});
    json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["action","scene"],"properties":{
            "action":{"const":"inspect"},"scene":scene,"entity_id":entity,
            "after_entity_id":entity,"limit":{"type":"integer","minimum":1,"maximum":32,"default":16},
            "document_revision":guard,"validation_catalog":guard
        }},
        {"type":"object","additionalProperties":false,
        "required":["action","scene","entity_id","document_revision","validation_catalog","candidate"],
        "properties":{
            "action":{"const":"prepare"},"scene":scene,"entity_id":entity,
            "document_revision":guard,"validation_catalog":guard,
            "candidate":{"type":"object","description":"Complete engine.behavior@1 replacement. Discover its registered contract and inspect available command/condition descriptors."}
        }},
        {"type":"object","additionalProperties":false,"required":["action","scene","entity_id","document_revision","validation_catalog","candidate"],"properties":{
            "action":{"const":"prepare_tree"},"scene":scene,"entity_id":entity,"document_revision":guard,"validation_catalog":guard,
            "candidate":{"type":"object","description":"Complete engine.behavior_tree@1 replacement. Uses the same typed capability/binding registry; exclusive with FSM on this owner."}
        }},
        {"type":"object","additionalProperties":false,"required":["action","scene","entity_id","document_revision","validation_catalog","candidate"],"properties":{
            "action":{"const":"prepare_regions"},"scene":scene,"entity_id":entity,"document_revision":guard,"validation_catalog":guard,
            "candidate":{"type":"object","description":"Complete engine.behavior_regions@1 replacement: 1..4 named FSM graphs, exclusive with FSM/tree."}
        }}
    ]})
}
