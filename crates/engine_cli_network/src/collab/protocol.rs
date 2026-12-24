//! Wire protocol types, secret-hygienic ticket handling, bounds, and path
//! confinement for collaborative scene authoring sessions.

use crate::CliError;
use engine_cli_core::{atomic_write, confined_path, is_scene_path, read_bounded};
use engine_cli_sim::store::{ApplyRequest, AuthoringOperation};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub const PROTOCOL_VERSION: &str = "1.0";
pub const MIN_TICKET_BYTES: usize = 32;
pub const MAX_TICKET_BYTES: usize = 256;
pub const MAX_TICKET_FILE_BYTES: usize = 64 * 1024;
pub const MAX_OP_REQUEST_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_ASSET_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_EVENT_LOG: usize = 512;
pub const MAX_WAIT_MS: u64 = 25_000;
pub const MAX_CLAIMS: usize = 128;
pub const DEFAULT_CLAIM_TTL_SECS: u64 = 120;
pub const MAX_CLAIM_TTL_SECS: u64 = 600;
pub const DEFAULT_PRESENCE_TTL_MS: u64 = 120_000;
pub const MAX_COMMIT_HISTORY_PER_SCENE: usize = 128;
pub const MAX_ASSET_JOBS: usize = 256;
pub const MAX_ENTITY_IDS_PER_CLAIM: usize = 256;
pub const MAX_ACTOR_FIELD_CHARS: usize = 64;
pub const MAX_INTENT_CHARS: usize = 256;
pub const MAX_SUMMARY_CHARS: usize = 256;
pub const MAX_ROOM_CODE_CHARS: usize = 64;
pub const MAX_SCENE_PATH_BYTES: usize = 256;
pub const MAX_LABEL_CHARS: usize = 128;
pub const MAX_DESCRIPTION_CHARS: usize = 512;

/// Bearer authentication secret for a collaborative session.
///
/// Intentionally does not implement `Serialize` or `Deserialize` so secret
/// bytes cannot accidentally be emitted in status responses or saved configs.
#[derive(Clone)]
pub struct CollabTicket(String);

impl CollabTicket {
    /// Validate and wrap an existing ticket string (`32..=256` printable ASCII bytes).
    pub fn new(raw: impl Into<String>) -> Result<Self, CliError> {
        let value = raw.into();
        validate_ticket_str(&value)?;
        Ok(Self(value))
    }

    /// Generate a fresh 64-character lowercase hex ticket from two v4 UUIDs.
    pub fn generate() -> Self {
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        debug_assert_eq!(token.len(), 64);
        Self(token)
    }

    /// Load a ticket from a regular (non-symlink) file up to `MAX_TICKET_FILE_BYTES`.
    /// Never echoes secret bytes into error messages.
    pub fn from_file(path: &Path) -> Result<Self, CliError> {
        let metadata = fs::symlink_metadata(path).map_err(|error| CliError::io(path, error))?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(CliError::new(
                "invalid_collab_ticket_file",
                "Collab ticket file must be a regular non-symlink file",
                json!({ "path": path }),
            ));
        }
        let bytes = read_bounded(path, MAX_TICKET_FILE_BYTES as u64)?;
        let raw = String::from_utf8(bytes).map_err(|_| {
            CliError::new(
                "invalid_collab_ticket_file",
                "Collab ticket file must be valid UTF-8",
                json!({ "path": path }),
            )
        })?;
        let trimmed = raw.trim_end_matches(['\r', '\n']);
        Self::new(trimmed)
    }

    /// Persist this ticket atomically with restrictive permissions (`0o600` on Unix).
    pub fn write_to_file(&self, path: &Path) -> Result<(), CliError> {
        let mut contents = String::with_capacity(self.0.len() + 1);
        contents.push_str(&self.0);
        contents.push('\n');
        atomic_write(path, contents.as_bytes())
    }

    /// Access the raw secret solely for HTTP `Authorization: Bearer` headers.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Constant-time equality check against a candidate bearer token.
    pub fn constant_time_eq(&self, candidate: &str) -> bool {
        constant_time_eq_bytes(self.0.as_bytes(), candidate.as_bytes())
    }
}

impl PartialEq for CollabTicket {
    fn eq(&self, other: &Self) -> bool {
        self.constant_time_eq(&other.0)
    }
}

impl Eq for CollabTicket {}

impl fmt::Debug for CollabTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CollabTicket([REDACTED])")
    }
}

impl fmt::Display for CollabTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CollabTicket([REDACTED])")
    }
}

fn validate_ticket_str(ticket: &str) -> Result<(), CliError> {
    if !(MIN_TICKET_BYTES..=MAX_TICKET_BYTES).contains(&ticket.len())
        || !ticket.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(CliError::new(
            "invalid_collab_ticket",
            "Collab ticket must be 32..=256 printable ASCII bytes without whitespace or control characters",
            json!({
                "minimum": MIN_TICKET_BYTES,
                "maximum": MAX_TICKET_BYTES,
            }),
        ));
    }
    Ok(())
}

fn constant_time_eq_bytes(expected: &[u8], candidate: &[u8]) -> bool {
    let expected_hash = Sha256::digest(expected);
    let candidate_hash = Sha256::digest(candidate);
    let hash_diff = expected_hash
        .iter()
        .zip(candidate_hash.iter())
        .fold(0u8, |acc, (a, b)| acc | (a ^ b));
    if expected.len() != candidate.len() {
        return false;
    }
    let byte_diff = expected
        .iter()
        .zip(candidate.iter())
        .fold(0u8, |acc, (a, b)| acc | (a ^ b));
    hash_diff == 0 && byte_diff == 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorKind {
    Human,
    Agent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActorIdentity {
    pub actor_id: String,
    pub display_name: String,
    pub kind: ActorKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
}

impl ActorIdentity {
    pub fn validate(&self) -> Result<(), CliError> {
        validate_identifier("actor_id", &self.actor_id, MAX_ACTOR_FIELD_CHARS)?;
        validate_text_field("display_name", &self.display_name, MAX_ACTOR_FIELD_CHARS)?;
        if let Some(owner) = &self.owner {
            validate_text_field("owner", owner, MAX_ACTOR_FIELD_CHARS)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresenceEntry {
    pub actor: ActorIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_scene: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
    pub last_seen_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntityClaim {
    pub claim_id: String,
    pub actor: ActorIdentity,
    pub scene_path: String,
    pub entity_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_label: Option<String>,
    pub intent: String,
    pub expires_at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimWarning {
    pub claim_id: String,
    pub holder_actor_id: String,
    pub holder_display_name: String,
    pub overlapping_entity_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_label: Option<String>,
    pub intent: String,
    pub expires_at_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetJobStatus {
    Queued,
    Generating,
    Uploaded,
    Applied,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CollabAssetJob {
    pub job_id: String,
    pub actor_id: String,
    pub scene_path: String,
    pub entity_id: String,
    pub component: String,
    pub pointer: String,
    pub asset_kind: String,
    pub label: String,
    pub placeholder_description: String,
    pub status: AssetJobStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub created_ms: u64,
    pub updated_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub enum CollabEvent {
    ActorJoined {
        seq: u64,
        actor: ActorIdentity,
    },
    ActorLeft {
        seq: u64,
        actor_id: String,
    },
    PresenceUpdated {
        seq: u64,
        presence: PresenceEntry,
    },
    ClaimUpdated {
        seq: u64,
        claim: EntityClaim,
    },
    ClaimReleased {
        seq: u64,
        claim_id: String,
        actor_id: String,
        scene_path: String,
    },
    SceneCommitted {
        seq: u64,
        path: String,
        actor: ActorIdentity,
        before_revision: String,
        after_revision: String,
        scene_revision: String,
        rebased: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
        operations: Vec<AuthoringOperation>,
        referenced_assets: Vec<String>,
    },
    AssetUploaded {
        seq: u64,
        sha256: String,
        bytes: u64,
        actor: ActorIdentity,
    },
    AssetJobUpdated {
        seq: u64,
        job: CollabAssetJob,
    },
}

impl CollabEvent {
    pub fn seq(&self) -> u64 {
        match self {
            Self::ActorJoined { seq, .. }
            | Self::ActorLeft { seq, .. }
            | Self::PresenceUpdated { seq, .. }
            | Self::ClaimUpdated { seq, .. }
            | Self::ClaimReleased { seq, .. }
            | Self::SceneCommitted { seq, .. }
            | Self::AssetUploaded { seq, .. }
            | Self::AssetJobUpdated { seq, .. } => *seq,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneHeadSummary {
    pub path: String,
    pub document_id: String,
    pub document_revision: String,
    pub scene_revision: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusResponse {
    pub protocol_version: String,
    pub room_code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_scene: Option<String>,
    pub seq: u64,
    pub scenes: Vec<SceneHeadSummary>,
    pub presence: Vec<PresenceEntry>,
    pub claims: Vec<EntityClaim>,
    pub asset_jobs: Vec<CollabAssetJob>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotResponse {
    pub path: String,
    pub document_id: String,
    pub document_revision: String,
    pub scene_revision: String,
    pub seq: u64,
    pub scene_json: String,
    pub referenced_assets: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventsResponse {
    pub seq: u64,
    pub events: Vec<CollabEvent>,
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyCollabRequest {
    pub path: String,
    pub actor: ActorIdentity,
    pub request: ApplyRequest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyCollabResponse {
    pub seq: u64,
    pub path: String,
    pub rebased: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rebased_from: Option<String>,
    #[serde(default)]
    pub rebased_over_commits: usize,
    pub before_revision: String,
    pub after_revision: String,
    pub scene_revision: String,
    pub receipt: Value,
    pub warnings: Vec<ClaimWarning>,
    pub referenced_assets: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresenceUpdateRequest {
    pub actor: ActorIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_scene: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
    #[serde(default)]
    pub leaving: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresenceUpdateResponse {
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presence: Option<PresenceEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_id: Option<String>,
    pub actor: ActorIdentity,
    pub scene_path: String,
    pub entity_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_label: Option<String>,
    pub intent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_secs: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimResponse {
    pub seq: u64,
    pub claim: EntityClaim,
    pub warnings: Vec<ClaimWarning>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseClaimRequest {
    pub actor_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseClaimResponse {
    pub seq: u64,
    pub released_claim_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetUploadResponse {
    pub seq: u64,
    pub sha256: String,
    pub bytes: u64,
    pub already_present: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpsertAssetJobRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    pub actor_id: String,
    pub scene_path: String,
    pub entity_id: String,
    pub component: String,
    pub pointer: String,
    pub asset_kind: String,
    pub label: String,
    pub placeholder_description: String,
    pub status: AssetJobStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetJobsResponse {
    pub seq: u64,
    pub jobs: Vec<CollabAssetJob>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetJobResponse {
    pub seq: u64,
    pub job: CollabAssetJob,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub fn validate_asset_sha256(sha256: &str) -> Result<(), CliError> {
    if !is_sha256_hex(sha256) {
        return Err(CliError::new(
            "invalid_asset_id",
            "Asset ID must be a 64-character lowercase hexadecimal SHA-256 digest",
            json!({ "asset_id": sha256 }),
        ));
    }
    Ok(())
}

pub fn validate_identifier(field: &str, value: &str, max_chars: usize) -> Result<(), CliError> {
    let char_count = value.chars().count();
    if char_count == 0
        || char_count > max_chars
        || value
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(CliError::new(
            "invalid_field",
            format!(
                "{field} must be 1..={max_chars} characters without whitespace or control chars"
            ),
            json!({ "field": field, "maximum": max_chars }),
        ));
    }
    Ok(())
}

pub fn validate_text_field(field: &str, value: &str, max_chars: usize) -> Result<(), CliError> {
    let trimmed = value.trim();
    let char_count = value.chars().count();
    if trimmed.is_empty() || char_count > max_chars || value.chars().any(char::is_control) {
        return Err(CliError::new(
            "invalid_field",
            format!(
                "{field} must be non-empty, at most {max_chars} characters, without control chars"
            ),
            json!({ "field": field, "maximum": max_chars }),
        ));
    }
    Ok(())
}

pub fn validate_room_code(room_code: &str) -> Result<(), CliError> {
    validate_identifier("room_code", room_code, MAX_ROOM_CODE_CHARS)
}

/// Validate and normalize a project-relative scene path (`*.scene.json` or `scene.json`).
/// Rejects absolute paths, `..`, `.`, backslashes, hidden segments, and control characters.
pub fn validate_scene_relative_path(relative: &str) -> Result<String, CliError> {
    if relative.is_empty()
        || relative.len() > MAX_SCENE_PATH_BYTES
        || relative.starts_with('/')
        || relative.contains('\\')
        || relative.chars().any(char::is_control)
    {
        return Err(CliError::new(
            "invalid_scene_path",
            "Scene path must be an ordinary relative *.scene.json path",
            json!({ "path": relative }),
        ));
    }
    let path = Path::new(relative);
    let mut parts = Vec::new();
    for component in path.components() {
        let Component::Normal(segment) = component else {
            return Err(CliError::new(
                "invalid_scene_path",
                "Scene path cannot contain parent, current, or root components",
                json!({ "path": relative }),
            ));
        };
        let Some(text) = segment.to_str() else {
            return Err(CliError::new(
                "invalid_scene_path",
                "Scene path must be valid UTF-8",
                json!({ "path": relative }),
            ));
        };
        if text.is_empty() || text.starts_with('.') {
            return Err(CliError::new(
                "invalid_scene_path",
                "Hidden or empty segments are not allowed in scene paths",
                json!({ "path": relative }),
            ));
        }
        parts.push(text);
    }
    if parts.is_empty() || !is_scene_path(path) {
        return Err(CliError::new(
            "invalid_scene_path",
            "Collab scene paths must end with .scene.json (or be scene.json)",
            json!({ "path": relative }),
        ));
    }
    Ok(parts.join("/"))
}

/// Validate a project-relative asset path (`assets/<64-lowercase-hex-sha256>`).
pub fn validate_asset_relative_path(relative: &str) -> Result<String, CliError> {
    let Some(sha256) = relative.strip_prefix("assets/") else {
        return Err(CliError::new(
            "invalid_asset_path",
            "Asset path must have the form assets/<64-lowercase-hex-sha256>",
            json!({ "path": relative }),
        ));
    };
    validate_asset_sha256(sha256)?;
    Ok(format!("assets/{sha256}"))
}

/// Canonicalize `root`, validate `relative` as an ordinary scene path, and enforce
/// symlink/containment checks via `engine_cli_core::confined_path`.
pub fn resolve_scene_path(
    root: &Path,
    relative: &str,
    allow_missing: bool,
) -> Result<(String, PathBuf), CliError> {
    let normalized = validate_scene_relative_path(relative)?;
    let canonical_root = canonical_directory(root)?;
    let full = confined_path(&canonical_root, &normalized, allow_missing)?;
    Ok((normalized, full))
}

/// Canonicalize `root`, validate `sha256`, and resolve `<root>/assets/<sha256>`
/// rejecting any symlink along the path.
pub fn resolve_asset_path(
    root: &Path,
    sha256: &str,
    allow_missing: bool,
) -> Result<PathBuf, CliError> {
    validate_asset_sha256(sha256)?;
    let canonical_root = canonical_directory(root)?;
    let relative = format!("assets/{sha256}");
    confined_path(&canonical_root, &relative, allow_missing)
}

pub fn canonical_directory(root: &Path) -> Result<PathBuf, CliError> {
    let meta = fs::symlink_metadata(root).map_err(|error| CliError::io(root, error))?;
    if !meta.is_dir() {
        return Err(CliError::new(
            "invalid_project_root",
            "Project root must be an existing directory",
            json!({ "path": root }),
        ));
    }
    fs::canonicalize(root).map_err(|error| CliError::io(root, error))
}
