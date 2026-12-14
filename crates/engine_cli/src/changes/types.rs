//! Fixed experiment contracts. Test cases are part of the prepared candidate.
use super::{EvaluationCase, MAX_CASES, MAX_REQUEST_BYTES, error};
use crate::{CliError, query::ProjectObservation, transaction::DocumentGuard};
use engine_model::Scene;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Original suite discovery identity and an explicit budget for its fixed cases.
/// The deadline changes supervision only; it never replaces scenario assertions.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SuiteSelection {
    pub suite_id: String,
    #[serde(default = "crate::debug::types::timeout_default")]
    pub timeout_ms: u64,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum ChangeRequest {
    Suite,
    Prepare {
        request_id: String,
        observation: ProjectObservation,
        validation_catalog: String,
        read_set: BTreeMap<String, DocumentGuard>,
        writes: BTreeMap<String, Option<Scene>>,
        #[serde(default)]
        world_roots: Vec<String>,
        #[serde(default)]
        cases: Vec<EvaluationCase>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        suite: Option<SuiteSelection>,
    },
    /// Derive all scene writes from one observed prefab source and its archives.
    /// Selection is deliberately complete; a conflict cannot silently skip an instance.
    PreparePrefabRebase {
        request_id: String,
        observation: ProjectObservation,
        source: String,
        #[serde(default)]
        cases: Vec<EvaluationCase>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        suite: Option<SuiteSelection>,
    },
    Status {
        candidate_id: String,
    },
    Evaluate {
        candidate_id: String,
        request_id: String,
    },
    JobStart {
        candidate_id: String,
        request_id: String,
    },
    JobStatus {
        job_id: String,
    },
    JobCancel {
        job_id: String,
        generation: u64,
        request_id: String,
    },
    JobResume {
        job_id: String,
        generation: u64,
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

    pub(crate) fn from_value(value: Value) -> Result<Self, CliError> {
        if crate::store::json_byte_len(&value)? > MAX_REQUEST_BYTES {
            return Err(error("change_limit", "Change request exceeds 8 MiB"));
        }
        let request: Self =
            serde_json::from_value(value).map_err(|e| error("invalid_change", e.to_string()))?;
        request.validate()?;
        Ok(request)
    }

    pub(super) fn request_id(&self) -> Option<&str> {
        match self {
            Self::Prepare { request_id, .. }
            | Self::PreparePrefabRebase { request_id, .. }
            | Self::Evaluate { request_id, .. }
            | Self::JobStart { request_id, .. }
            | Self::JobCancel { request_id, .. }
            | Self::JobResume { request_id, .. }
            | Self::Publish { request_id, .. } => Some(request_id),
            _ => None,
        }
    }

    pub(super) fn validate(&self) -> Result<(), CliError> {
        if crate::store::json_byte_len(self)? > MAX_REQUEST_BYTES {
            return Err(error("change_limit", "Change request exceeds 8 MiB"));
        }
        engine_core::canonical_hash(self).map_err(|e| error("invalid_change", e))?;
        if let Some(id) = self.request_id() {
            crate::store::check_request_id(id)?;
        }
        match self {
            Self::PreparePrefabRebase {
                observation,
                source,
                cases,
                suite,
                ..
            } => {
                crate::query::validate_observation_shape(observation)?;
                if source.len() > 1024
                    || !source.ends_with(".prefab.json")
                    || source.contains('\\')
                    || source.chars().any(char::is_control)
                    || source
                        .split('/')
                        .any(|part| part.is_empty() || part == "." || part == "..")
                {
                    return Err(error(
                        "invalid_change",
                        "Source must be a canonical project-relative .prefab.json path within 1024 bytes",
                    ));
                }
                validate_case_selection(cases, suite.as_ref())?;
            }
            Self::Prepare {
                observation,
                validation_catalog,
                read_set,
                writes,
                cases,
                suite,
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
                validate_case_selection(cases, suite.as_ref())?;
                for case in cases {
                    if !read_set.contains_key(&case.scenario.path) {
                        return Err(error(
                            "invalid_change",
                            "Every case path must belong to the original guarded read set",
                        ));
                    }
                }
            }
            Self::Status { candidate_id }
            | Self::Evaluate { candidate_id, .. }
            | Self::JobStart { candidate_id, .. } => valid_id(candidate_id)?,
            Self::JobStatus { job_id } => valid_id(job_id)?,
            Self::JobCancel {
                job_id, generation, ..
            }
            | Self::JobResume {
                job_id, generation, ..
            } => {
                valid_id(job_id)?;
                if !(1..=32).contains(generation) {
                    return Err(error(
                        "invalid_change",
                        "Job control generation must be within 1..32",
                    ));
                }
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
            Self::Suite => {}
        }
        Ok(())
    }
}

fn validate_case_selection(
    cases: &[EvaluationCase],
    suite: Option<&SuiteSelection>,
) -> Result<(), CliError> {
    if (cases.is_empty() && suite.is_none()) || cases.len() > MAX_CASES {
        return Err(error(
            "change_limit",
            "Prepare requires a pinned suite or 1..8 fixed test cases",
        ));
    }
    if !cases.is_empty() {
        super::evaluation::validate_cases(cases)?;
    }
    if let Some(suite) = suite {
        valid_id(&suite.suite_id)?;
        if !(100..=super::evaluation::MAX_TIMEOUT_MS).contains(&suite.timeout_ms) {
            return Err(error(
                "invalid_timeout",
                "Suite worker deadline must be 100–300000 milliseconds",
            ));
        }
    }
    Ok(())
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
    let generation = json!({"type":"integer","minimum":1,"maximum":32});
    let transaction = crate::transaction::request_schema();
    let apply = &transaction["oneOf"][0]["properties"];
    let mut scenario = crate::scenario::request_schema();
    scenario["properties"]["ticks"]["maximum"] = json!(crate::debug::types::MAX_TICKS);
    scenario["properties"]["actions"]["maxItems"] = json!(crate::debug::types::MAX_TICKS);
    let mut schema = json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["operation","request_id","observation","validation_catalog","read_set","writes"],"properties":{
            "operation":{"const":"prepare"},"request_id":id,"observation":crate::query::observation_schema(),
            "validation_catalog":hash,"read_set":apply["read_set"],"writes":apply["writes"],"world_roots":apply["world_roots"],
            "suite":{"type":"object","additionalProperties":false,"required":["suite_id"],"properties":{"suite_id":hash,"timeout_ms":{"type":"integer","minimum":100,"maximum":super::evaluation::MAX_TIMEOUT_MS,"default":5000}}},
            "cases":{"type":"array","minItems":0,"maxItems":MAX_CASES,"default":[],"items":{"type":"object","additionalProperties":false,"required":["name","scenario"],"properties":{
                "name":{"type":"string","minLength":1,"maxLength":128},"scenario":scenario,
                "invariants":{"type":"array","maxItems":128,"items":scenario["properties"]["assertions"]["items"]},"timeout_ms":{"type":"integer","minimum":100,"maximum":super::evaluation::MAX_TIMEOUT_MS,"default":5000}}}}}},
        {"type":"object","additionalProperties":false,"required":["operation","candidate_id"],"properties":{"operation":{"const":"status"},"candidate_id":hash}},
        {"type":"object","additionalProperties":false,"required":["operation","candidate_id","request_id"],"properties":{"operation":{"const":"evaluate"},"candidate_id":hash,"request_id":id}},
        {"type":"object","additionalProperties":false,"required":["operation","candidate_id","request_id"],"properties":{"operation":{"const":"job_start"},"candidate_id":hash,"request_id":id}},
        {"type":"object","additionalProperties":false,"required":["operation","job_id"],"properties":{"operation":{"const":"job_status"},"job_id":hash}},
        {"type":"object","additionalProperties":false,"required":["operation","job_id","generation","request_id"],"properties":{"operation":{"const":"job_cancel"},"job_id":hash,"generation":generation,"request_id":id}},
        {"type":"object","additionalProperties":false,"required":["operation","job_id","generation","request_id"],"properties":{"operation":{"const":"job_resume"},"job_id":hash,"generation":generation,"request_id":id}},
        {"type":"object","additionalProperties":false,"required":["operation","candidate_id","evaluation_id"],"properties":{"operation":{"const":"bundle"},"candidate_id":hash,"evaluation_id":hash}},
        {"type":"object","additionalProperties":false,"required":["operation","candidate_id","evaluation_id","request_id"],"properties":{"operation":{"const":"publish"},"candidate_id":hash,"evaluation_id":hash,"request_id":id}},
        {"type":"object","additionalProperties":false,"required":["operation"],"properties":{"operation":{"const":"suite"}}}
    ],"description":"Prepare immutable scene/world changes, including all linked instances of an observed prefab source; compare fixed tests synchronously or through durable background jobs, and publish the exact passing candidate with original guards. No prefab-source, code or asset-blob writes."});
    // Both preparation forms use exactly the same fixed-case and suite contract.
    let prefab = json!({"type":"object","additionalProperties":false,
        "required":["operation","request_id","observation","source"],
        "properties":{"operation":{"const":"prepare_prefab_rebase"},"request_id":id,
            "observation":crate::query::observation_schema(),
            "source":{"type":"string","minLength":1,"maxLength":1024,"pattern":"\\.prefab\\.json$"},
            "cases":{"$ref":"#/oneOf/0/properties/cases"},
            "suite":{"$ref":"#/oneOf/0/properties/suite"}}});
    schema["oneOf"]
        .as_array_mut()
        .expect("request variants")
        .push(prefab);
    schema
}
