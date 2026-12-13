//! Serialized debugger contracts. Every mutation is guarded and retryable.
use crate::scenario::Assertion;
use engine_core::{Checkpoint, InputState};
use engine_runtime::session::{SessionSave, WorldBundle};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, path::PathBuf};

pub const MAX_SESSION_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_REPLY_BYTES: usize = 64 * 1024;
pub const MAX_TICKS: usize = 10_000;
pub const MAX_TRACE_TICKS: usize = 128;
pub const MAX_RECEIPTS: usize = 256;
pub fn timeout_default() -> u64 {
    5_000
}
pub fn seed_default() -> u64 {
    1
}
pub fn page_default() -> usize {
    25
}

/// Scene mode remains the default for existing clients and persisted records.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DebugMode {
    #[default]
    Scene,
    Session,
}

impl DebugMode {
    fn is_scene(&self) -> bool {
        *self == Self::Scene
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Control {
    pub session_id: String,
    pub token: String,
    pub generation: u64,
    pub expected_tick: u64,
    pub request_id: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum DebugRequest {
    Start {
        request_id: String,
        #[serde(default, skip_serializing_if = "DebugMode::is_scene")]
        mode: DebugMode,
        path: String,
        #[serde(default = "seed_default")]
        seed: u64,
        #[serde(default = "timeout_default")]
        timeout_ms: u64,
    },
    List,
    Status {
        session_id: String,
    },
    Step {
        control: Control,
        ticks: u32,
        #[serde(default)]
        actions: Vec<InputState>,
        #[serde(default)]
        assertions: Vec<Assertion>,
        #[serde(default)]
        watch: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        system_watch: Option<engine_core::SystemWatchConfig>,
        #[serde(default = "timeout_default")]
        timeout_ms: u64,
    },
    Query {
        session_id: String,
        generation: u64,
        tick: u64,
        #[serde(default)]
        after: Option<String>,
        #[serde(default = "page_default")]
        limit: usize,
        #[serde(default)]
        components: Vec<String>,
        #[serde(default)]
        paths: Vec<String>,
    },
    Read {
        session_id: String,
        generation: u64,
        tick: u64,
        paths: Vec<String>,
    },
    Trace {
        session_id: String,
        generation: u64,
        #[serde(default)]
        after_tick: Option<u64>,
        #[serde(default = "page_default")]
        limit: usize,
    },
    Checkpoint {
        control: Control,
        name: String,
    },
    Restore {
        control: Control,
        name: String,
    },
    Replay {
        session_id: String,
        #[serde(default = "timeout_default")]
        timeout_ms: u64,
    },
    Bundle {
        session_id: String,
    },
    Stop {
        control: Control,
    },
}
impl DebugRequest {
    pub fn session_id(&self) -> Option<&str> {
        match self {
            Self::Start { request_id, .. } => Some(request_id),
            Self::List => None,
            Self::Status { session_id }
            | Self::Query { session_id, .. }
            | Self::Read { session_id, .. }
            | Self::Trace { session_id, .. }
            | Self::Replay { session_id, .. }
            | Self::Bundle { session_id } => Some(session_id),
            Self::Step { control, .. }
            | Self::Checkpoint { control, .. }
            | Self::Restore { control, .. }
            | Self::Stop { control } => Some(&control.session_id),
        }
    }
    pub fn control(&self) -> Option<&Control> {
        match self {
            Self::Step { control, .. }
            | Self::Checkpoint { control, .. }
            | Self::Restore { control, .. }
            | Self::Stop { control } => Some(control),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Receipt {
    pub digest: String,
    pub result: Value,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SavedPoint {
    pub checkpoint: Checkpoint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_save: Option<SessionSave>,
    pub snapshot: Value,
    pub actions: Vec<InputState>,
    pub hashes: Vec<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Session {
    pub id: String,
    #[serde(default)]
    pub mode: DebugMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub world: Option<WorldBundle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_save: Option<SessionSave>,
    #[serde(default)]
    pub scene_revisions: Value,
    pub start_digest: String,
    pub token: String,
    pub generation: u64,
    pub status: String,
    pub path: String,
    pub seed: u64,
    pub document_revision: String,
    pub scene: Value,
    pub executable: PathBuf,
    pub executable_hash: String,
    pub build_id: String,
    #[serde(default)]
    pub application_identity: Option<String>,
    pub web_root: Option<PathBuf>,
    pub checkpoint: Checkpoint,
    pub snapshot: Value,
    pub actions: Vec<InputState>,
    pub hashes: Vec<String>,
    pub trace: Vec<Value>,
    pub trace_dropped: u64,
    #[serde(default)]
    pub system_watch_catalog: Option<SystemWatchCatalog>,
    pub points: BTreeMap<String, SavedPoint>,
    pub receipts: BTreeMap<String, Receipt>,
    pub last_failure: Option<Value>,
    pub last_attempt: Option<Value>,
    pub start_result: Value,
}
impl Session {
    pub fn tick(&self) -> u64 {
        self.session_save
            .as_ref()
            .map_or(self.checkpoint.tick, |save| save.session_tick)
    }
    pub fn active_snapshot(&self) -> &Value {
        if self.mode == DebugMode::Session {
            &self.snapshot["active"]
        } else {
            &self.snapshot
        }
    }
    pub fn identity(&self) -> Value {
        let active = self.active_snapshot();
        serde_json::json!({
            "session_id": self.id,
            "mode": self.mode,
            "generation": self.generation,
            "tick": self.tick(),
            "local_tick": self.checkpoint.tick,
            "active_scene": active["scene"]["id"],
            "transition_sequence": self.session_save.as_ref().map(|save| save.transition_sequence),
            "world_id": self.world.as_ref().map(|world| &world.root_scene),
            "world_revision": self.session_save.as_ref().map(|save| &save.world_revision),
            "state_hash": self.snapshot["state_hash"],
            "build_id": self.build_id,
            "application_identity": self.application_identity,
            "scene_revision": self.checkpoint.scene_revision,
            "document_revision": self.document_revision,
            "scene_revision_count": self.scene_revisions.as_array().map_or(0, Vec::len),
            "scene_revisions_hash": engine_core::canonical_hash(&self.scene_revisions).ok()
        })
    }
    pub fn summary(&self) -> Value {
        serde_json::json!({"identity":self.identity(),"status":self.status,"path":self.path,
            "seed":self.seed,"recorded_ticks":self.actions.len(),"retained_trace_ticks":self.trace.len(),
            "trace_dropped":self.trace_dropped,"checkpoints":self.points.keys().collect::<Vec<_>>(),
            "last_failure":self.last_failure.as_ref().map(failure_summary),"request_count":self.receipts.len()})
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct WorldSource {
    pub project: PathBuf,
    pub path: String,
}
#[derive(Debug, Deserialize, Serialize)]
pub struct PinnedWorld {
    pub world: WorldBundle,
    pub document_revision: String,
    pub scene_revisions: Value,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct WorkerRequest {
    #[serde(default)]
    pub pin_world: Option<WorldSource>,
    #[serde(default)]
    pub mode: DebugMode,
    #[serde(default)]
    pub world: Option<WorldBundle>,
    #[serde(default)]
    pub session_save: Option<SessionSave>,
    pub scene: Value,
    pub seed: u64,
    pub checkpoint: Option<Checkpoint>,
    pub actions: Vec<InputState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_inputs: Option<Vec<engine_features::InputSample>>,
    pub ticks: u32,
    pub assertions: Vec<Assertion>,
    pub watch: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_watch: Option<engine_core::SystemWatchConfig>,
    pub replay_hashes: Option<Vec<String>>,
    pub baseline_hash: Option<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SystemWatchCatalog {
    pub components: Vec<String>,
    pub resources: Vec<String>,
}
impl SystemWatchCatalog {
    pub fn validate(&self, config: &engine_core::SystemWatchConfig) -> Result<(), String> {
        config.validate()?;
        for selector in &config.selectors {
            let (name, registrations) = match selector {
                engine_core::SystemWatchSelector::Component { component, .. } => {
                    (component, &self.components)
                }
                engine_core::SystemWatchSelector::Resource { resource, .. } => {
                    (resource, &self.resources)
                }
            };
            if !registrations.contains(name) {
                return Err(format!("Unknown watched registration {name}"));
            }
        }
        Ok(())
    }
}
#[derive(Debug, Deserialize, Serialize)]
pub struct WorkerResult {
    #[serde(default)]
    pub system_watch_catalog: Option<SystemWatchCatalog>,
    #[serde(default)]
    pub pinned_world: Option<PinnedWorld>,
    #[serde(default)]
    pub application_identity: Option<String>,
    pub checkpoint: Checkpoint,
    #[serde(default)]
    pub session_save: Option<SessionSave>,
    pub snapshot: Value,
    pub trace: Vec<Value>,
    pub hashes: Vec<String>,
    pub advanced: usize,
    pub failure: Option<Value>,
    pub replay: Option<Value>,
}

/// Failure details belong in artifacts. A mutation receipt must remain small
/// enough to publish even when a plugin returns a large diagnostic or subtree.
pub fn failure_summary(failure: &Value) -> Value {
    let mut summary = serde_json::Map::new();
    for field in [
        "kind",
        "attempted_tick",
        "last_good_tick",
        "first_failing_tick",
        "detail_truncated",
        "detail_bytes",
    ] {
        if let Some(value) = failure.get(field) {
            summary.insert(field.into(), value.clone());
        }
    }
    if let Some(message) = failure["message"].as_str() {
        summary.insert(
            "message".into(),
            Value::String(message.chars().take(1024).collect()),
        );
        summary.insert(
            "message_truncated".into(),
            Value::Bool(message.chars().count() > 1024),
        );
    }
    if let Some(assertions) = failure["assertions"].as_array() {
        let selected: Vec<_> = assertions.iter().filter(|a| a["passed"] == false).take(8)
            .map(|a| if serde_json::to_vec(a).is_ok_and(|bytes| bytes.len() <= 2048) { a.clone() }
            else { serde_json::json!({"path":a["path"],"op":a["op"],"passed":false,"values_omitted":true}) }).collect();
        summary.insert("failed_assertions".into(), Value::Array(selected));
    }
    summary.insert("evidence_operation".into(), Value::String("bundle".into()));
    Value::Object(summary)
}

/// Trusted callbacks can return arbitrary diagnostics. Retain bounded evidence
/// and explicitly identify missing coverage instead of losing the durable fault.
pub fn bounded_failure(failure: Value) -> Value {
    let bytes = serde_json::to_vec(&failure)
        .map(|b| b.len())
        .unwrap_or(usize::MAX);
    if bytes <= 128 * 1024 {
        return failure;
    }
    let mut summary = failure_summary(&failure);
    summary["detail_truncated"] = Value::Bool(true);
    summary["detail_bytes"] = serde_json::json!(bytes);
    summary["coverage"] = serde_json::json!(
        "Fault detail exceeded128KiB; retained summary only. Full systems/values are unavailable."
    );
    summary
}
