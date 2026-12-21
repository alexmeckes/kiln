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
    Explain {
        session_id: String,
        #[serde(default)]
        tick: Option<u64>,
        pointer: String,
        #[serde(default = "crate::why::default_lookback")]
        lookback: usize,
        #[serde(default = "crate::why::default_depth")]
        depth: usize,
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
            | Self::Explain { session_id, .. }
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

/// Lean projection of a persisted `Session` used by `debug.list` so heavy fields
/// (`scene`, `world.scenes`, `checkpoint.scene`, `session_save.checkpoint`,
/// `snapshot.entities`, `actions`, `trace`, `points` payloads, `receipts`,
/// `hashes`, `start_result`) are skipped directly in the JSON stream.
#[derive(Debug, Deserialize)]
pub struct SessionSummaryRecord {
    pub id: String,
    #[serde(default)]
    pub mode: DebugMode,
    #[serde(default)]
    pub world: Option<WorldSummary>,
    #[serde(default)]
    pub session_save: Option<SessionSaveSummary>,
    #[serde(default)]
    pub scene_revisions: Value,
    pub generation: u64,
    pub status: String,
    pub path: String,
    pub seed: u64,
    pub document_revision: String,
    pub build_id: String,
    #[serde(default)]
    pub application_identity: Option<String>,
    pub checkpoint: CheckpointSummary,
    #[serde(default)]
    pub snapshot: SnapshotSummary,
    #[serde(deserialize_with = "deserialize_seq_len")]
    pub actions: usize,
    #[serde(deserialize_with = "deserialize_seq_len")]
    pub trace: usize,
    pub trace_dropped: u64,
    #[serde(deserialize_with = "deserialize_map_keys")]
    pub points: std::collections::BTreeSet<String>,
    #[serde(deserialize_with = "deserialize_map_len")]
    pub receipts: usize,
    #[serde(default)]
    pub last_failure: Option<Value>,
}

#[derive(Debug, Deserialize)]
pub struct WorldSummary {
    pub root_scene: String,
}

#[derive(Debug, Deserialize)]
pub struct SessionSaveSummary {
    pub session_tick: u64,
    pub transition_sequence: u64,
    pub world_revision: String,
}

#[derive(Debug, Deserialize)]
pub struct CheckpointSummary {
    pub tick: u64,
    pub scene_revision: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct SnapshotSceneId {
    #[serde(default)]
    pub id: Value,
}

#[derive(Debug, Default, Deserialize)]
pub struct SnapshotActiveSummary {
    #[serde(default)]
    pub scene: Option<SnapshotSceneId>,
}

#[derive(Debug, Default, Deserialize)]
pub struct SnapshotSummary {
    #[serde(default)]
    pub state_hash: Value,
    #[serde(default)]
    pub scene: Option<SnapshotSceneId>,
    #[serde(default)]
    pub active: Option<SnapshotActiveSummary>,
}

impl SnapshotSummary {
    fn active_scene_id(&self, mode: DebugMode) -> &Value {
        let scene = if mode == DebugMode::Session {
            self.active
                .as_ref()
                .and_then(|active| active.scene.as_ref())
        } else {
            self.scene.as_ref()
        };
        scene.map_or(&Value::Null, |scene| &scene.id)
    }
}

fn deserialize_seq_len<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<usize, D::Error> {
    struct SeqLenVisitor;
    impl<'de> serde::de::Visitor<'de> for SeqLenVisitor {
        type Value = usize;
        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a JSON array")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<usize, A::Error> {
            let mut count = 0usize;
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                count += 1;
            }
            Ok(count)
        }
    }
    deserializer.deserialize_seq(SeqLenVisitor)
}

fn deserialize_map_len<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<usize, D::Error> {
    struct MapLenVisitor;
    impl<'de> serde::de::Visitor<'de> for MapLenVisitor {
        type Value = usize;
        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a JSON object")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<usize, A::Error> {
            let mut count = 0usize;
            while map
                .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                .is_some()
            {
                count += 1;
            }
            Ok(count)
        }
    }
    deserializer.deserialize_map(MapLenVisitor)
}

fn deserialize_map_keys<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<std::collections::BTreeSet<String>, D::Error> {
    struct MapKeysVisitor;
    impl<'de> serde::de::Visitor<'de> for MapKeysVisitor {
        type Value = std::collections::BTreeSet<String>;
        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a JSON object")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<Self::Value, A::Error> {
            let mut keys = std::collections::BTreeSet::new();
            while let Some((key, _)) = map.next_entry::<String, serde::de::IgnoredAny>()? {
                keys.insert(key);
            }
            Ok(keys)
        }
    }
    deserializer.deserialize_map(MapKeysVisitor)
}

impl SessionSummaryRecord {
    fn tick(&self) -> u64 {
        self.session_save
            .as_ref()
            .map_or(self.checkpoint.tick, |save| save.session_tick)
    }

    fn identity(&self) -> Value {
        serde_json::json!({
            "session_id": self.id,
            "mode": self.mode,
            "generation": self.generation,
            "tick": self.tick(),
            "local_tick": self.checkpoint.tick,
            "active_scene": self.snapshot.active_scene_id(self.mode),
            "transition_sequence": self.session_save.as_ref().map(|save| save.transition_sequence),
            "world_id": self.world.as_ref().map(|world| &world.root_scene),
            "world_revision": self.session_save.as_ref().map(|save| &save.world_revision),
            "state_hash": self.snapshot.state_hash,
            "build_id": self.build_id,
            "application_identity": self.application_identity,
            "scene_revision": self.checkpoint.scene_revision,
            "document_revision": self.document_revision,
            "scene_revision_count": self.scene_revisions.as_array().map_or(0, Vec::len),
            "scene_revisions_hash": engine_core::canonical_hash(&self.scene_revisions).ok()
        })
    }

    pub fn summary(&self) -> Value {
        serde_json::json!({
            "identity": self.identity(),
            "status": self.status,
            "path": self.path,
            "seed": self.seed,
            "recorded_ticks": self.actions,
            "retained_trace_ticks": self.trace,
            "trace_dropped": self.trace_dropped,
            "checkpoints": self.points,
            "last_failure": self.last_failure.as_ref().map(failure_summary),
            "request_count": self.receipts
        })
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explain: Option<crate::why::ExplainWorkerRequest>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explain: Option<Value>,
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
            .map(|a| if crate::store::json_byte_len(a).is_ok_and(|len| len <= 2048) { a.clone() }
            else { serde_json::json!({"path":a["path"],"op":a["op"],"passed":false,"values_omitted":true}) }).collect();
        summary.insert("failed_assertions".into(), Value::Array(selected));
    }
    summary.insert("evidence_operation".into(), Value::String("bundle".into()));
    Value::Object(summary)
}

/// Trusted callbacks can return arbitrary diagnostics. Retain bounded evidence
/// and explicitly identify missing coverage instead of losing the durable fault.
pub fn bounded_failure(failure: Value) -> Value {
    let bytes = crate::store::json_byte_len(&failure).unwrap_or(usize::MAX);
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

#[cfg(test)]
mod tests {
    use super::*;
    use engine_model::Scene;
    use engine_runtime::session::{SessionSave, WorldBundle};

    fn sample_session(mode: DebugMode) -> Session {
        let scene = Scene {
            schema_version: 1,
            id: "10000000-0000-4000-8000-000000000001".into(),
            label: "Demo".into(),
            entities: BTreeMap::new(),
        };
        let checkpoint = Checkpoint {
            format: 1,
            engine: "test".into(),
            catalog_hash: "0".repeat(64),
            scene_revision: "1".repeat(64),
            tick: 7,
            seed: 42,
            scene: scene.clone(),
            resources: BTreeMap::new(),
            events: Vec::new(),
            checksum: "2".repeat(64),
        };
        let (world, session_save, snapshot) = if mode == DebugMode::Session {
            (
                Some(WorldBundle {
                    format: "engine.world_bundle@1".into(),
                    version: 1,
                    root_scene: scene.id.clone(),
                    scenes: BTreeMap::from([(scene.id.clone(), scene.clone())]),
                }),
                Some(SessionSave {
                    format: "engine.session_save@1".into(),
                    version: 1,
                    label: "save".into(),
                    world_id: scene.id.clone(),
                    world_revision: "3".repeat(64),
                    active_scene: scene.id.clone(),
                    session_tick: 19,
                    transition_sequence: 2,
                    checkpoint: checkpoint.clone(),
                    checksum: "4".repeat(64),
                    archives: BTreeMap::new(),
                    layer_archives: Default::default(),
                }),
                serde_json::json!({
                    "state_hash": "5".repeat(64),
                    "active": {
                        "scene": { "id": scene.id },
                        "entities": { "heavy": [1, 2, 3, 4] }
                    }
                }),
            )
        } else {
            (
                None,
                None,
                serde_json::json!({
                    "state_hash": "5".repeat(64),
                    "scene": { "id": scene.id },
                    "entities": { "heavy": [1, 2, 3, 4] }
                }),
            )
        };
        let mut points = BTreeMap::new();
        points.insert(
            "beta".into(),
            SavedPoint {
                checkpoint: checkpoint.clone(),
                session_save: session_save.clone(),
                snapshot: snapshot.clone(),
                actions: vec![InputState::default()],
                hashes: vec!["a".repeat(64)],
            },
        );
        points.insert(
            "alpha".into(),
            SavedPoint {
                checkpoint: checkpoint.clone(),
                session_save: None,
                snapshot: snapshot.clone(),
                actions: Vec::new(),
                hashes: Vec::new(),
            },
        );
        let mut receipts = BTreeMap::new();
        receipts.insert(
            "req-1".into(),
            Receipt {
                digest: "6".repeat(64),
                result: serde_json::json!({"ok": true}),
            },
        );
        Session {
            id: "20000000-0000-4000-8000-000000000002".into(),
            mode,
            world,
            session_save,
            scene_revisions: serde_json::json!([{"path": "scene.json", "revision": "7".repeat(64)}]),
            start_digest: "8".repeat(64),
            token: "secret-token".into(),
            generation: 3,
            status: "paused".into(),
            path: "scene.json".into(),
            seed: 42,
            document_revision: "9".repeat(64),
            scene: serde_json::to_value(&scene).unwrap(),
            executable: PathBuf::from("engine"),
            executable_hash: "a".repeat(64),
            build_id: "build-1".into(),
            application_identity: Some("app-id".into()),
            web_root: None,
            checkpoint,
            snapshot,
            actions: vec![InputState::default(), InputState::default()],
            hashes: vec!["b".repeat(64), "c".repeat(64)],
            trace: vec![serde_json::json!({"tick": 1, "events": [1, 2, 3]})],
            trace_dropped: 5,
            system_watch_catalog: None,
            points,
            receipts,
            last_failure: Some(serde_json::json!({"kind": "assertion", "message": "boom"})),
            last_attempt: Some(serde_json::json!({"ignored": true})),
            start_result: serde_json::json!({"ignored": true}),
        }
    }

    #[test]
    fn session_summary_record_matches_full_session_summary() {
        for mode in [DebugMode::Scene, DebugMode::Session] {
            let session = sample_session(mode);
            let encoded = serde_json::to_vec(&session).unwrap();
            let lean: SessionSummaryRecord = serde_json::from_slice(&encoded).unwrap();
            assert_eq!(lean.summary(), session.summary());
        }
    }
}
