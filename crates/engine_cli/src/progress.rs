//! Read-only durable-save inspection, migration and fresh-entry verification.
//!
//! Source observations pin the complete consumed read set. Game callbacks run
//! only after those locks are released; no operation writes a slot or changes a
//! live runtime. Exact checkpoint compatibility remains a separate contract.

use crate::{
    CliError,
    project::Project,
    scenario::{
        Assertion, Operator, PreparedScenario, ScenarioMode, ScenarioRequest, ScenarioRuntime,
        ScenarioSource,
    },
    store::{SceneStore, catalog_revision},
    wire_value,
};
use engine_core::InputState;
use engine_runtime::progress::{self as runtime_progress, ProgressError, ProgressSave};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Ticks a `capture` or `verify` may play: the same 100,000 as scenarios and feedback
/// batches, bounded because progress runs without deadline supervision.
pub const MAX_TICKS: u32 = 100_000;
pub const MAX_SAVE_BYTES: usize = 1024 * 1024;
pub const MAX_REQUEST_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_REPORT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_ERROR_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProgressGuards {
    /// Complete source read set, keyed by stable scene UUID.
    pub documents: BTreeMap<String, String>,
    pub validation_catalog: String,
    /// Full application catalog hash, including executable application identity.
    pub runtime_catalog: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProgressRequest {
    Catalog {
        path: String,
    },
    Inspect {
        path: String,
        save_json: String,
    },
    Prepare {
        path: String,
        guards: ProgressGuards,
        save_json: String,
    },
    Verify {
        path: String,
        guards: ProgressGuards,
        save_json: String,
        preparation_hash: String,
        #[serde(default)]
        ticks: u32,
        #[serde(default)]
        actions: Vec<InputState>,
    },
    Capture {
        path: String,
        guards: ProgressGuards,
        #[serde(default)]
        ticks: u32,
        #[serde(default)]
        actions: Vec<InputState>,
        #[serde(default = "default_seed")]
        seed: u64,
        #[serde(default = "default_label")]
        label: String,
    },
}
fn default_seed() -> u64 {
    1
}
fn default_label() -> String {
    "Progress".into()
}

impl ProgressRequest {
    pub fn from_json(bytes: &[u8]) -> Result<Self, CliError> {
        let text = std::str::from_utf8(bytes)
            .map_err(|error| invalid("invalid_request", error.to_string(), "/", json!({})))?;
        let value = engine_model::parse_unique_json(text, MAX_REQUEST_BYTES)
            .map_err(|error| invalid("invalid_request", error, "/", json!({})))?;
        serde_json::from_value(value).map_err(crate::serialization_error)
    }

    fn path(&self) -> &str {
        match self {
            Self::Catalog { path }
            | Self::Inspect { path, .. }
            | Self::Prepare { path, .. }
            | Self::Verify { path, .. }
            | Self::Capture { path, .. } => path,
        }
    }
    fn guards(&self) -> Option<&ProgressGuards> {
        match self {
            Self::Prepare { guards, .. }
            | Self::Verify { guards, .. }
            | Self::Capture { guards, .. } => Some(guards),
            _ => None,
        }
    }
    fn tape(&self) -> (u32, &[InputState]) {
        match self {
            Self::Verify { ticks, actions, .. } | Self::Capture { ticks, actions, .. } => {
                (*ticks, actions)
            }
            _ => (0, &[]),
        }
    }
    fn save_json(&self) -> Option<&str> {
        match self {
            Self::Inspect { save_json, .. }
            | Self::Prepare { save_json, .. }
            | Self::Verify { save_json, .. } => Some(save_json),
            _ => None,
        }
    }
    fn validate(&self) -> Result<(), CliError> {
        let (ticks, actions) = self.tape();
        if ticks > MAX_TICKS || actions.len() > ticks as usize {
            return Err(invalid(
                "progress_limit",
                format!(
                    "Progress experiments allow at most {MAX_TICKS} ticks and no extra action frames"
                ),
                "/ticks",
                json!({"ticks":ticks,"action_frames":actions.len(),"limits":limits()}),
            ));
        }
        for (index, input) in actions.iter().enumerate() {
            input.validate().map_err(|message| {
                invalid(
                    "invalid_actions",
                    message,
                    &format!("/actions/{index}"),
                    json!({}),
                )
            })?;
        }
        if let Self::Capture { seed, label, .. } = self {
            if *seed > u32::MAX as u64 {
                return Err(invalid(
                    "progress_limit",
                    "Progress seed must fit an unsigned 32-bit integer",
                    "/seed",
                    json!({"maximum":u32::MAX}),
                ));
            }
            if label.len() > 128 || label.chars().any(char::is_control) {
                return Err(invalid(
                    "progress_invalid",
                    "Save label must be at most 128 bytes without control characters",
                    "/label",
                    json!({}),
                ));
            }
        }
        if self
            .save_json()
            .is_some_and(|save| save.len() > MAX_SAVE_BYTES)
        {
            return Err(invalid(
                "progress_limit",
                "Progress save exceeds 1 MiB",
                "/save_json",
                json!({"maximum_bytes":MAX_SAVE_BYTES}),
            ));
        }
        let bytes = crate::store::json_byte_len(self)?;
        if bytes > MAX_REQUEST_BYTES {
            return Err(invalid(
                "progress_limit",
                "Progress request exceeds its transport limit",
                "/",
                json!({"bytes":bytes,"maximum_bytes":MAX_REQUEST_BYTES}),
            ));
        }
        Ok(())
    }
}

fn invalid(code: &str, message: impl Into<String>, path: &str, details: Value) -> CliError {
    CliError::new(code, message, json!({"path":path,"evidence":details}))
}
fn progress_error(error: ProgressError) -> CliError {
    let mut details = error.details;
    let path = match error.code.as_str() {
        "progress_json" | "progress_format" | "progress_checksum" | "progress_size" => {
            Some("/save_json")
        }
        "progress_preparation_conflict" => Some("/preparation_hash"),
        "progress_data_invalid" | "progress_migration_failed" | "progress_migration_missing" => {
            Some("/save_json/data")
        }
        _ => None,
    };
    if let Some(path) = path
        && let Some(object) = details.as_object_mut()
    {
        object.entry("path").or_insert_with(|| json!(path));
    }
    CliError::new(&error.code, error.message, details)
}

/// Trusted game callbacks can return arbitrary diagnostics. Keep failure evidence
/// bounded too, preserving the original digest rather than silently dropping it.
fn bounded_error(error: CliError) -> CliError {
    let Ok(len) = crate::store::json_byte_len(&error) else {
        return error;
    };
    if len <= MAX_ERROR_BYTES {
        return error;
    }
    let Ok((sha, orig_len)) = crate::store::json_digest_and_len(&error) else {
        return error;
    };
    CliError::new(
        &error.code,
        error.message.chars().take(2048).collect::<String>(),
        json!({
            "truncated":true,"original_bytes":orig_len,"original_sha256":sha,"maximum_bytes":MAX_ERROR_BYTES
        }),
    )
}

struct ProgressObservation {
    source: PreparedScenario,
    guards: ProgressGuards,
    response: Value,
}

impl Project {
    pub fn progress(&self, request: ProgressRequest) -> Result<Value, CliError> {
        self.progress_read_only(request).map_err(bounded_error)
    }

    fn progress_read_only(&self, request: ProgressRequest) -> Result<Value, CliError> {
        request.validate()?;
        // Dispatch precedes project locks. A stale or missing build fails here;
        // observing/migrating progress never compiles or selects an application.
        if let Some(result) =
            crate::toolchain::dispatch_read_only(self.root(), "progress", wire_value(&request)?)
        {
            return result;
        }
        let mut observation = self.observe_progress_source(request.path())?;
        if let Some(expected) = request.guards()
            && expected != &observation.guards
        {
            return Err(CliError::new(
                "progress_conflict",
                "Progress guards no longer match the complete observed source/application; inspect and reconsider the request",
                json!({"expected":expected,"actual":observation.guards}),
            ));
        }
        // These may invoke trusted game validators/migrations. The source locks
        // were dropped by observe_progress_source, and the source is immutable.
        let catalog = runtime_progress::catalog().map_err(progress_error)?;
        observation.response["catalog"] = wire_value(&catalog)?;
        observation.response["supported"] = json!(catalog.is_some());
        match request {
            ProgressRequest::Catalog { .. } => {}
            ProgressRequest::Inspect { save_json, .. } => {
                let save = ProgressSave::from_json(&save_json).map_err(progress_error)?;
                observation.response["save"] = inspect_save(&save, catalog.as_ref())?;
            }
            ProgressRequest::Prepare { save_json, .. } => {
                let save = ProgressSave::from_json(&save_json).map_err(progress_error)?;
                let preparation = runtime_progress::prepare(save).map_err(progress_error)?;
                observation.response["preparation"] = wire_value(&preparation)?;
                observation.response["scope"] = json!("migration_preview_without_game_startup");
            }
            ProgressRequest::Capture {
                ticks,
                actions,
                seed,
                label,
                ..
            } => {
                if catalog.is_none() {
                    return Err(CliError::new(
                        "progress_unavailable",
                        "The selected application has not registered a durable progress contract",
                        json!({"path":"/catalog"}),
                    ));
                }
                let mut scenario = observation.source;
                scenario.request.ticks = ticks;
                scenario.request.actions = actions;
                scenario.request.seed = seed;
                let mut run = scenario.start()?;
                for index in 0..ticks {
                    let input = scenario
                        .request
                        .actions
                        .get(index as usize)
                        .cloned()
                        .unwrap_or_default();
                    if !run.step(input) {
                        return Err(CliError::new(
                            "progress_execution_failed",
                            "Isolated capture faulted before completion",
                            json!({"input_index":index,"fault":run.fault}),
                        ));
                    }
                }
                observation.response["capture"] = capture_result(&run.runtime, &label, ticks)?;
                observation.response["scope"] = json!("isolated_fresh_play_progress_capture");
            }
            ProgressRequest::Verify {
                save_json,
                preparation_hash,
                ticks,
                actions,
                ..
            } => {
                let save = ProgressSave::from_json(&save_json).map_err(progress_error)?;
                let label = save.label.clone();
                let mut candidate = match observation.source.source() {
                    ScenarioSource::Scene(scene) => ScenarioRuntime::Scene(Box::new(
                        runtime_progress::candidate_scene(scene.clone(), save, &preparation_hash)
                            .map_err(progress_error)?,
                    )),
                    ScenarioSource::Session(bundle) => ScenarioRuntime::Session(Box::new(
                        runtime_progress::candidate_world(bundle.clone(), save, &preparation_hash)
                            .map_err(progress_error)?,
                    )),
                };
                let assets_project = Project::open(self.root())?;
                let assets: crate::scenario::AssetBytesLoader =
                    std::sync::Arc::new(move |id| assets_project.asset_bytes(id));
                for index in 0..ticks {
                    let input = actions.get(index as usize).cloned().unwrap_or_default();
                    let pre = if index == 0 {
                        candidate.admit_pages(&assets)
                    } else {
                        Ok(())
                    };
                    pre.and_then(|()| candidate.step(input))
                        .and_then(|()| candidate.admit_pages(&assets))
                        .map_err(|fault| {
                            CliError::new(
                                "progress_execution_failed",
                                "Reconstructed candidate faulted before completion",
                                json!({"input_index":index,"fault":fault}),
                            )
                        })?;
                }
                observation.response["verification"] = capture_result(&candidate, &label, ticks)?;
                observation.response["preparation_hash"] = json!(preparation_hash);
                observation.response["scope"] = json!("isolated_fresh_entry_reconstruction");
            }
        }
        let bytes = crate::store::json_byte_len(&observation.response)?;
        if bytes > MAX_REPORT_BYTES {
            return Err(CliError::new(
                "progress_report_limit",
                "Progress observation exceeds its bounded response limit",
                json!({"bytes":bytes,"maximum_bytes":MAX_REPORT_BYTES}),
            ));
        }
        Ok(observation.response)
    }

    fn observe_progress_source(&self, path: &str) -> Result<ProgressObservation, CliError> {
        let (source, documents) = {
            let _guard = self.observation_guard()?;
            let loaded =
                SceneStore::open_for_observation(&self.scene_path(path)?)?.read_scene_model()?;
            let is_world = crate::world::has_world(&loaded.model);
            let mode = if is_world {
                ScenarioMode::Session
            } else {
                ScenarioMode::Scene
            };
            let request = ScenarioRequest {
                response: None,
                path: path.into(),
                mode,
                ticks: 0,
                checkpoint_at: None,
                playtest: None,
                platform: None,
                seed: 1,
                actions: vec![],
                device_inputs: None,
                ui_observations: vec![],
                invariants: vec![],
                assertions: vec![Assertion {
                    path: "/state_hash".into(),
                    op: Operator::Exists,
                    value: None,
                    other: None,
                    numeric: None,
                }],
            };
            let source = if is_world {
                PreparedScenario::observe(self, request)?
            } else {
                PreparedScenario::from_observed_scene(self, request, loaded)?
            };
            let documents = match source.source() {
                ScenarioSource::Scene(scene) => {
                    self.validate_assets(scene)?;
                    BTreeMap::from([(
                        scene.id.clone(),
                        source.identity()["document_revision"]
                            .as_str()
                            .expect("scenario observes document revision")
                            .into(),
                    )])
                }
                ScenarioSource::Session(_) => source.identity()["scenes"]
                    .as_array()
                    .expect("session observes source scenes")
                    .iter()
                    .map(|scene| {
                        (
                            scene["scene_id"]
                                .as_str()
                                .expect("observed scene ID")
                                .into(),
                            scene["document_revision"]
                                .as_str()
                                .expect("observed document revision")
                                .into(),
                        )
                    })
                    .collect(),
            };
            (source, documents)
        };
        let runtime_catalog =
            engine_runtime::application_catalog().map_err(crate::runtime_error)?;
        let build = if crate::toolchain::has_manifest(self.root()) {
            let current = crate::toolchain::observe_current_build(self.root())?;
            let authoring_catalog =
                engine_runtime::application_authoring_catalog().map_err(crate::runtime_error)?;
            validate_worker_build(&current, &runtime_catalog, &authoring_catalog)?;
            let mut build = json!({"build_id":current["build_id"],"source_hash":current["source_hash"],"profile":current["profile"]});
            if let Some(identities) = current.get("identities") {
                build["identities"] = identities.clone();
            }
            build
        } else {
            json!({"kind":"direct_application","application_identity":runtime_catalog["application_identity"]})
        };
        let guards = ProgressGuards {
            documents,
            validation_catalog: catalog_revision(),
            runtime_catalog: engine_core::canonical_hash(&runtime_catalog)
                .map_err(crate::runtime_error)?,
        };
        let response = json!({
            "path":path,"read_only":true,"scope":"pinned_source_progress_observation","guards":guards,
            "source":source.identity(),"build":build,"limits":limits(),
            "resume_policy":"fresh_entry_from_validated_progress; exact_checkpoints_unchanged",
            "execution_policy":"trusted_game_callbacks_without_deadline_supervision; no_slot_writes_or_live_runtime_changes"
        });
        Ok(ProgressObservation {
            source,
            guards,
            response,
        })
    }
}

fn inspect_save(save: &ProgressSave, catalog: Option<&Value>) -> Result<Value, CliError> {
    let current = catalog.and_then(|catalog| catalog["schema_version"].as_u64());
    let save_value = wire_value(save)?;
    let incoming = save_value["schema_version"].as_u64().unwrap_or(0);
    let same_game = catalog.is_some_and(|catalog| catalog["game_id"] == save_value["game_id"]);
    let status = if catalog.is_none() {
        "contract_unavailable"
    } else if !same_game {
        "different_game"
    } else if current.is_some_and(|version| incoming > version) {
        "future_schema"
    } else if current == Some(incoming) {
        "current_schema_requires_validation"
    } else {
        "migration_requires_preparation"
    };
    Ok(json!({
        "game_id":save_value["game_id"],"schema_version":save_value["schema_version"],"label":save_value["label"],
        "seed":save_value["seed"],"checksum":save_value["checksum"],"provenance":save_value["provenance"],
        "data_bytes":crate::store::json_byte_len(&save_value["data"])?,
        "data_hash":engine_core::canonical_hash(&save_value["data"]).map_err(crate::runtime_error)?,
        "compatibility":{"status":status,"same_game":same_game,"current_schema_version":current,"migration_validated":false,"startup_run":false}
    }))
}

/// A same-simulation native worker can still be stale for authoring. Check both
/// before attaching the current publication's provenance to progress evidence.
fn validate_worker_build(
    current: &Value,
    runtime_catalog: &Value,
    authoring_catalog: &Value,
) -> Result<(), CliError> {
    let simulation_identity = current
        .pointer("/identities/simulation")
        .unwrap_or(&current["source_hash"]);
    if *simulation_identity != runtime_catalog["application_identity"] {
        return Err(CliError::new(
            "build_inputs_changed",
            "Progress worker differs from the selected current application",
            json!({"expected":simulation_identity,"actual":runtime_catalog["application_identity"]}),
        ));
    }
    if let Some(expected) = current.pointer("/identities/authoring")
        && *expected != authoring_catalog["authoring_identity"]
    {
        return Err(CliError::new(
            "build_inputs_changed",
            "Progress worker authoring identity differs from the selected current application",
            json!({"expected":expected,"actual":authoring_catalog["authoring_identity"]}),
        ));
    }
    Ok(())
}

fn capture_result(
    runtime: &ScenarioRuntime,
    label: &str,
    requested_ticks: u32,
) -> Result<Value, CliError> {
    let (save, snapshot, tick) = match runtime {
        ScenarioRuntime::Scene(simulation) => {
            let save = simulation.capture_progress(label).map_err(progress_error)?;
            let snapshot = simulation
                .engine()
                .snapshot()
                .map_err(crate::runtime_error)?;
            if snapshot.fault.is_some() {
                return Err(CliError::new(
                    "progress_execution_failed",
                    "Candidate runtime is faulted",
                    json!({"fault":snapshot.fault}),
                ));
            }
            (save, snapshot.state_hash, snapshot.tick)
        }
        ScenarioRuntime::Session(session) => {
            let save = session.capture_progress(label).map_err(progress_error)?;
            let snapshot = session.snapshot().map_err(crate::runtime_error)?;
            if snapshot.active.fault.is_some() {
                return Err(CliError::new(
                    "progress_execution_failed",
                    "Candidate session is faulted",
                    json!({"fault":snapshot.active.fault}),
                ));
            }
            (save, snapshot.state_hash, snapshot.session_tick)
        }
    };
    let save_json = serde_json::to_string(&save).map_err(crate::serialization_error)?;
    if save_json.len() > MAX_SAVE_BYTES {
        return Err(CliError::new(
            "progress_limit",
            "Captured progress exceeds 1 MiB",
            json!({"bytes":save_json.len(),"maximum_bytes":MAX_SAVE_BYTES}),
        ));
    }
    Ok(
        json!({"passed":true,"save_json":save_json,"state_hash":snapshot,"tick":tick,"requested_ticks":requested_ticks,"resume":"fresh_entry","exact_checkpoint":false}),
    )
}

pub fn limits() -> Value {
    json!({"max_ticks":MAX_TICKS,"max_save_bytes":MAX_SAVE_BYTES,"max_request_bytes":MAX_REQUEST_BYTES,"max_report_bytes":MAX_REPORT_BYTES,"max_error_bytes":MAX_ERROR_BYTES,"complete_source_guards_required":true,"slot_writes":false,"automatic_builds":false})
}

pub fn request_schema() -> Value {
    let path = json!({"type":"string","description":"Existing project-relative scene or complete world root. World roots are detected automatically."});
    let guards = json!({"type":"object","additionalProperties":false,"required":["documents","validation_catalog","runtime_catalog"],"properties":{
        "documents":{"type":"object","additionalProperties":{"type":"string"},"description":"Complete original source read set keyed by scene UUID"},
        "validation_catalog":{"type":"string"},"runtime_catalog":{"type":"string","description":"Original complete application catalog hash, including compiled identity"}}});
    let save = json!({"type":"string","maxLength":MAX_SAVE_BYTES,"description":"Original engine-progress-save JSON text; duplicate keys, checksums and byte limits are checked before migration"});
    let ticks = json!({"type":"integer","minimum":0,"maximum":MAX_TICKS,"default":0});
    let actions = crate::schema::input_frames_schema(MAX_TICKS as usize);
    json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["action","path"],"properties":{"action":{"const":"catalog"},"path":path}},
        {"type":"object","additionalProperties":false,"required":["action","path","save_json"],"properties":{"action":{"const":"inspect"},"path":path,"save_json":save}},
        {"type":"object","additionalProperties":false,"required":["action","path","guards","save_json"],"properties":{"action":{"const":"prepare"},"path":path,"guards":guards,"save_json":save}},
        {"type":"object","additionalProperties":false,"required":["action","path","guards","save_json","preparation_hash"],"properties":{"action":{"const":"verify"},"path":path,"guards":guards,"save_json":save,"preparation_hash":{"type":"string"},"ticks":ticks,"actions":actions}},
        {"type":"object","additionalProperties":false,"required":["action","path","guards"],"properties":{"action":{"const":"capture"},"path":path,"guards":guards,"ticks":ticks,"actions":actions,"seed":{"type":"integer","minimum":0,"maximum":u32::MAX,"default":1},"label":{"type":"string","maxLength":128,"default":"Progress"}}}
    ]})
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    #[test]
    fn progress_worker_checks_simulation_and_authoring_independently() {
        let build = json!({"source_hash":"3".repeat(64),
            "identities":{"simulation":"1".repeat(64),"authoring":"2".repeat(64)}});
        let runtime = json!({"application_identity":"1".repeat(64)});
        let authoring = json!({"authoring_identity":"2".repeat(64)});
        validate_worker_build(&build, &runtime, &authoring).unwrap();
        let error = validate_worker_build(
            &build,
            &runtime,
            &json!({"authoring_identity":"4".repeat(64)}),
        )
        .unwrap_err();
        assert_eq!(error.code, "build_inputs_changed");
        assert_eq!(error.details["expected"], "2".repeat(64));
        let error = validate_worker_build(
            &build,
            &json!({"application_identity":"4".repeat(64)}),
            &authoring,
        )
        .unwrap_err();
        assert_eq!(error.details["expected"], "1".repeat(64));
        assert!(validate_worker_build(&build, &runtime, &json!({})).is_err());
    }

    #[test]
    fn legacy_progress_workers_still_use_the_complete_source_hash() {
        let build = json!({"source_hash":"1".repeat(64)});
        let runtime = json!({"application_identity":"1".repeat(64)});
        validate_worker_build(&build, &runtime, &json!({})).unwrap();
    }
}
