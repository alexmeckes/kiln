//! Authoritative collaborative scene authoring hub, presence & soft leases,
//! instant long-poll delta event log, SHA-256 asset sync, and local mirror client.

pub mod client;
pub mod protocol;
pub mod relay;
pub mod server;
pub mod state;

#[cfg(test)]
mod tests;

pub use client::{
    CLIENT_CONFIG_RELATIVE_PATH, CollabClient, CollabClientConfig, HttpResponse, MirrorSyncReport,
    apply_event_to_mirror, collab_relay_join_url, ensure_mirror_assets, sync_snapshot_to_mirror,
};
pub use protocol::{
    ActorIdentity, ActorKind, ApplyCollabRequest, ApplyCollabResponse, AssetJobResponse,
    AssetJobStatus, AssetJobsResponse, AssetUploadResponse, ClaimRequest, ClaimResponse,
    ClaimWarning, CollabAssetJob, CollabEvent, CollabTicket, DEFAULT_CLAIM_TTL_SECS,
    DEFAULT_PRESENCE_TTL_MS, EntityClaim, EventsResponse, MAX_ASSET_BYTES, MAX_ASSET_JOBS,
    MAX_CLAIM_TTL_SECS, MAX_CLAIMS, MAX_COMMIT_HISTORY_PER_SCENE, MAX_EVENT_LOG,
    MAX_OP_REQUEST_BYTES, MAX_TICKET_BYTES, MAX_TICKET_FILE_BYTES, MAX_WAIT_MS, MIN_TICKET_BYTES,
    PROTOCOL_VERSION, PresenceEntry, PresenceUpdateRequest, PresenceUpdateResponse,
    ReleaseClaimRequest, ReleaseClaimResponse, SceneHeadSummary, SnapshotResponse, StatusResponse,
    UpsertAssetJobRequest, is_sha256_hex, now_ms, resolve_asset_path, resolve_scene_path,
    validate_asset_relative_path, validate_asset_sha256, validate_scene_relative_path,
};
pub use relay::{
    CollabRelayBridge, CollabRelayServer, DEFAULT_RELAY_BRIDGE_WORKERS, MAX_PENDING_PER_ROOM,
    MAX_RELAY_BODY_BYTES, MAX_RELAY_ROOMS, MAX_RELAY_WAIT_MS, PendingRelayRequest,
    ROOM_IDLE_TTL_SECS, base64_decode, base64_encode, validate_relay_room_code,
};
pub use server::{
    CollabServer, CollabServerConfig, CollabShutdownHandle, DirectStoreApplier, RebaseStoreApplier,
    SceneApplier, SceneApplyOutcome, extract_referenced_assets, outcome_from_receipt,
};
pub use state::{CollabHubState, CommitHistoryEntry, SceneCommitRecord};
