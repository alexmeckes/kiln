//! Fixed experiment contracts. Test cases are part of the prepared candidate.
use super::{EvaluationCase, MAX_CASES, MAX_REQUEST_BYTES, error};
use crate::{CliError, query::ProjectObservation, transaction::DocumentGuard};
use engine_model::Scene;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum ChangeRequest {
    Prepare {
        request_id: String,
        observation: ProjectObservation,
        validation_catalog: String,
        read_set: BTreeMap<String, DocumentGuard>,
        writes: BTreeMap<String, Option<Scene>>,
        #[serde(default)]
        world_roots: Vec<String>,
        cases: Vec<EvaluationCase>,
    },
    Status {
        candidate_id: String,
    },
    Evaluate {
        candidate_id: String,
        request_id: String,
    },
    Bundle {
        candidate_id: String,
        evaluation_id: String,
    },
    Publish {
        candidate_id: String,
        evaluation_id: String,
        request_id: String,
    },
}

impl ChangeRequest {
    pub fn from_json(bytes: &[u8]) -> Result<Self, CliError> {
        if bytes.len() > MAX_REQUEST_BYTES {
            return Err(error("change_limit", "Change request exceeds 8 MiB"));
        }
        let parse_error = |cause: String| error("invalid_change", cause);
        let source = std::str::from_utf8(bytes).map_err(|e| parse_error(e.to_string()))?;
        let value = engine_model::parse_unique_json(source, MAX_REQUEST_BYTES)
            .map_err(|e| parse_error(e.to_string()))?;
        let request: Self =
            serde_json::from_value(value).map_err(|e| parse_error(e.to_string()))?;
        request.validate()?;
        Ok(request)
    }

    pub(super) fn request_id(&self) -> Option<&str> {
        match self {
            Self::Prepare { request_id, .. }
            | Self::Evaluate { request_id, .. }
            | Self::Publish { request_id, .. } => Some(request_id),
            _ => None,
        }
    }

    pub(super) fn validate(&self) -> Result<(), CliError> {
        if serde_json::to_vec(self)
            .map_err(crate::serialization_error)?
            .len()
            > MAX_REQUEST_BYTES
        {
            return Err(error("change_limit", "Change request exceeds 8 MiB"));
        }
        engine_core::canonical_hash(self).map_err(|e| error("invalid_change", e))?;
        if let Some(id) = self.request_id() {
            crate::store::check_request_id(id)?;
        }
        match self {
            Self::Prepare {
                observation,
                validation_catalog,
                read_set,
                writes,
                cases,
                ..
            } => {
                crate::query::validate_observation_shape(observation)?;
                if validation_catalog != &observation.validation_catalog {
                    return Err(error(
                        "invalid_change",
                        "Catalog must match the original observation",
                    ));
                }
                if read_set.is_empty()
                    || writes.is_empty()
                    || read_set.len() > 64
                    || writes.len() > 64
                {
                    return Err(error(
                        "change_limit",
                        "Prepare requires 1..64 guarded documents and scene writes",
                    ));
                }
                if cases.is_empty() || cases.len() > MAX_CASES {
                    return Err(error(
                        "change_limit",
                        "Prepare requires 1..8 fixed test cases",
                    ));
                }
                super::evaluation::validate_cases(cases)?;
                for case in cases {
                    if !read_set.contains_key(&case.scenario.path) {
                        return Err(error(
                            "invalid_change",
                            "Every case path must belong to the original guarded read set",
                        ));
                    }
                }
            }
            Self::Status { candidate_id } | Self::Evaluate { candidate_id, .. } => {
                valid_id(candidate_id)?
            }
            Self::Bundle {
                candidate_id,
                evaluation_id,
            }
            | Self::Publish {
                candidate_id,
                evaluation_id,
                ..
            } => {
                valid_id(candidate_id)?;
                valid_id(evaluation_id)?;
            }
        }
        Ok(())
    }
}

pub(super) fn valid_id(id: &str) -> Result<(), CliError> {
    if id.len() != 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(error(
            "invalid_change",
            "Artifact IDs must be lowercase SHA-256 identifiers",
        ));
    }
    Ok(())
}

pub fn request_schema() -> Value {
    let hash = json!({"type":"string","pattern":"^[0-9a-f]{64}$"});
    let id = json!({"type":"string","minLength":1,"maxLength":256});
    let transaction = crate::transaction::request_schema();
    let apply = &transaction["oneOf"][0]["properties"];
    let mut scenario = crate::scenario::request_schema();
    scenario["properties"]["ticks"]["maximum"] = json!(crate::debug::types::MAX_TICKS);
    scenario["properties"]["actions"]["maxItems"] = json!(crate::debug::types::MAX_TICKS);
    json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["operation","request_id","observation","validation_catalog","read_set","writes","cases"],"properties":{
            "operation":{"const":"prepare"},"request_id":id,"observation":crate::query::observation_schema(),
            "validation_catalog":hash,"read_set":apply["read_set"],"writes":apply["writes"],"world_roots":apply["world_roots"],
            "cases":{"type":"array","minItems":1,"maxItems":MAX_CASES,"items":{"type":"object","additionalProperties":false,"required":["name","scenario"],"properties":{
                "name":{"type":"string","minLength":1,"maxLength":128},"scenario":scenario,
                "invariants":{"type":"array","maxItems":128,"items":scenario["properties"]["assertions"]["items"]},"timeout_ms":{"type":"integer","minimum":100,"maximum":super::evaluation::MAX_TIMEOUT_MS,"default":5000}}}}}},
        {"type":"object","additionalProperties":false,"required":["operation","candidate_id"],"properties":{"operation":{"const":"status"},"candidate_id":hash}},
        {"type":"object","additionalProperties":false,"required":["operation","candidate_id","request_id"],"properties":{"operation":{"const":"evaluate"},"candidate_id":hash,"request_id":id}},
        {"type":"object","additionalProperties":false,"required":["operation","candidate_id","evaluation_id"],"properties":{"operation":{"const":"bundle"},"candidate_id":hash,"evaluation_id":hash}},
        {"type":"object","additionalProperties":false,"required":["operation","candidate_id","evaluation_id","request_id"],"properties":{"operation":{"const":"publish"},"candidate_id":hash,"evaluation_id":hash,"request_id":id}}
    ],"description":"Prepare immutable scene/world changes, compare fixed tests in isolated workers, export pinned inputs for separate Wasm evidence, and publish the exact passing candidate with original guards. No source-code or asset-blob writes."})
}
