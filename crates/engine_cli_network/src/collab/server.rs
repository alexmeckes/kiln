//! Authoritative multi-threaded `tiny_http` hub for collaborative scene authoring,
//! presence, soft entity leases, instant Condvar long-poll events, and SHA-256 assets.

use super::protocol::{
    ActorIdentity, ActorKind, ApplyCollabRequest, ApplyCollabResponse, AssetJobResponse,
    AssetJobsResponse, AssetUploadResponse, ClaimRequest, ClaimResponse, CollabTicket,
    EventsResponse, MAX_ASSET_BYTES, MAX_OP_REQUEST_BYTES, MAX_SUMMARY_CHARS, MAX_WAIT_MS,
    PROTOCOL_VERSION, PresenceUpdateRequest, PresenceUpdateResponse, ReleaseClaimRequest,
    ReleaseClaimResponse, SceneHeadSummary, SnapshotResponse, StatusResponse,
    UpsertAssetJobRequest, canonical_directory, is_sha256_hex, now_ms, resolve_asset_path,
    resolve_scene_path, validate_asset_sha256, validate_room_code, validate_scene_relative_path,
    validate_text_field,
};
use super::state::{CollabHubState, CommitHistoryEntry, SceneCommitRecord};
use crate::{CliError, read_body, read_json_bounded};
use engine_cli_core::{
    MAX_DOCUMENT_BYTES, atomic_write, confined_path, digest, is_scene_path, read_bounded,
    relative_string,
};
use engine_cli_sim::collab_rebase::{CommittedOpRecord, apply_with_rebase};
use engine_cli_sim::store::{ApplyRequest, AuthoringOperation, SceneStore, load_scene_model};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tiny_http::{Header, Request, Response, Server, StatusCode};

const WORKER_THREAD_COUNT: usize = 16;
const MAX_CONTROL_JSON_BYTES: u64 = 64 * 1024;
const MAX_DISCOVERED_SCENES: usize = 128;
const MAX_DISCOVERY_DEPTH: usize = 8;

const FALLBACK_ASSET_EXTENSIONS: [&str; 14] = [
    "glb",
    "png",
    "jpg",
    "wav",
    "flac",
    "mp3",
    "aac",
    "opus",
    "audio",
    "material",
    "tile",
    "terrain",
    "instances",
    "rig",
];

#[derive(Clone, Debug)]
pub struct SceneApplyOutcome {
    pub receipt: Value,
    pub before_revision: String,
    pub after_revision: String,
    pub scene_revision: String,
    pub rebased: bool,
    pub rebased_from: Option<String>,
    pub rebased_over_commits: usize,
    pub operations: Vec<AuthoringOperation>,
    pub dry_run: bool,
}

/// Pluggable scene commit strategy so rebase engines (e.g. `collab_rebase`) can
/// integrate cleanly without changing hub transport or state management.
pub trait SceneApplier: Send + Sync {
    fn apply(
        &self,
        store: &mut SceneStore,
        request: &ApplyRequest,
        history: &[CommitHistoryEntry],
    ) -> Result<SceneApplyOutcome, CliError>;
}

#[derive(Default)]
pub struct DirectStoreApplier;

impl SceneApplier for DirectStoreApplier {
    fn apply(
        &self,
        store: &mut SceneStore,
        request: &ApplyRequest,
        _history: &[CommitHistoryEntry],
    ) -> Result<SceneApplyOutcome, CliError> {
        let receipt = store.apply(request.clone())?;
        outcome_from_receipt(
            receipt,
            request.params.operations.clone(),
            false,
            request.params.dry_run,
        )
    }
}

/// Default semantic auto-rebase applier powered by `engine_cli_sim::collab_rebase`.
#[derive(Default)]
pub struct RebaseStoreApplier;

impl SceneApplier for RebaseStoreApplier {
    fn apply(
        &self,
        store: &mut SceneStore,
        request: &ApplyRequest,
        history: &[CommitHistoryEntry],
    ) -> Result<SceneApplyOutcome, CliError> {
        if request.params.dry_run {
            let receipt = store.apply(request.clone())?;
            return outcome_from_receipt(receipt, request.params.operations.clone(), false, true);
        }
        let committed: Vec<CommittedOpRecord> = history
            .iter()
            .map(|entry| CommittedOpRecord {
                seq: entry.seq,
                actor_id: entry.actor_id.clone(),
                before_revision: entry.before_revision.clone(),
                after_revision: entry.after_revision.clone(),
                operations: entry.operations.clone(),
            })
            .collect();
        let outcome = apply_with_rebase(store, request, &committed)?;
        let receipt_value =
            serde_json::to_value(&outcome.receipt).map_err(crate::serialization_error)?;
        Ok(SceneApplyOutcome {
            before_revision: outcome.receipt.before_revision,
            after_revision: outcome.receipt.after_revision,
            scene_revision: outcome.receipt.scene_revision,
            receipt: receipt_value,
            rebased: outcome.rebased,
            rebased_from: outcome.rebased_from,
            rebased_over_commits: outcome.rebased_over_commits,
            operations: request.params.operations.clone(),
            dry_run: false,
        })
    }
}

pub fn outcome_from_receipt(
    receipt: Value,
    operations: Vec<AuthoringOperation>,
    rebased: bool,
    dry_run: bool,
) -> Result<SceneApplyOutcome, CliError> {
    let field = |name: &str| -> Result<String, CliError> {
        receipt
            .get(name)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| {
                CliError::new(
                    "invalid_receipt",
                    format!("Scene store receipt missing field `{name}`"),
                    json!({ "field": name }),
                )
            })
    };
    Ok(SceneApplyOutcome {
        before_revision: field("before_revision")?,
        after_revision: field("after_revision")?,
        scene_revision: field("scene_revision")?,
        receipt,
        rebased,
        rebased_from: None,
        rebased_over_commits: 0,
        operations,
        dry_run,
    })
}

#[derive(Clone, Debug)]
pub struct CollabServerConfig {
    pub project_root: PathBuf,
    pub bind: SocketAddr,
    pub ticket: CollabTicket,
    pub room_code: String,
    pub entry_scene: Option<String>,
    pub allow_non_loopback: bool,
}

impl CollabServerConfig {
    pub fn validate(&self) -> Result<(PathBuf, Option<String>), CliError> {
        if !self.bind.ip().is_loopback() && !self.allow_non_loopback {
            return Err(CliError::new(
                "non_loopback_disabled",
                "Refusing to bind collaborative hub to a non-loopback address without allow_non_loopback=true",
                json!({ "bind": self.bind.to_string() }),
            ));
        }
        validate_room_code(&self.room_code)?;
        let root = canonical_directory(&self.project_root)?;
        let entry_scene = self
            .entry_scene
            .as_deref()
            .map(validate_scene_relative_path)
            .transpose()?;
        Ok((root, entry_scene))
    }
}

#[derive(Clone)]
pub struct CollabShutdownHandle {
    stop: Arc<AtomicBool>,
    state: CollabHubState,
    http: Arc<Server>,
}

impl CollabShutdownHandle {
    pub fn trigger(&self) {
        self.stop.store(true, Ordering::Release);
        self.state.signal_shutdown();
        for _ in 0..WORKER_THREAD_COUNT {
            self.http.unblock();
        }
    }
}

struct HubContext {
    project_root: PathBuf,
    ticket: CollabTicket,
    room_code: String,
    entry_scene: Option<String>,
    state: CollabHubState,
    applier: Arc<dyn SceneApplier>,
    scene_write_lock: Mutex<()>,
}

enum RouteOutput {
    Json(Value),
    Binary { bytes: Vec<u8>, sha256: String },
}

pub struct CollabServer {
    addr: SocketAddr,
    http: Arc<Server>,
    state: CollabHubState,
    stop: Arc<AtomicBool>,
    context: Arc<HubContext>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

impl CollabServer {
    pub fn start(config: CollabServerConfig) -> Result<Self, CliError> {
        Self::start_with_applier(config, Arc::new(RebaseStoreApplier))
    }

    pub fn start_with_applier(
        config: CollabServerConfig,
        applier: Arc<dyn SceneApplier>,
    ) -> Result<Self, CliError> {
        let (project_root, entry_scene) = config.validate()?;
        let http = Arc::new(Server::http(config.bind).map_err(|error| {
            CliError::new(
                "collab_bind",
                error.to_string(),
                json!({ "bind": config.bind.to_string() }),
            )
        })?);
        let addr = http.server_addr().to_ip().ok_or_else(|| {
            CliError::new(
                "collab_bind",
                "Collab server did not expose an IP socket address",
                json!({}),
            )
        })?;
        let state = CollabHubState::new();
        let stop = Arc::new(AtomicBool::new(false));
        let context = Arc::new(HubContext {
            project_root,
            ticket: config.ticket,
            room_code: config.room_code,
            entry_scene,
            state: state.clone(),
            applier,
            scene_write_lock: Mutex::new(()),
        });

        let mut workers = Vec::with_capacity(WORKER_THREAD_COUNT);
        for index in 0..WORKER_THREAD_COUNT {
            let worker_http = Arc::clone(&http);
            let worker_stop = Arc::clone(&stop);
            let worker_ctx = Arc::clone(&context);
            let handle = thread::Builder::new()
                .name(format!("kiln-collab-hub-{index}"))
                .spawn(move || worker_loop(worker_http, worker_stop, worker_ctx))
                .map_err(|error| {
                    CliError::new(
                        "collab_spawn",
                        error.to_string(),
                        json!({ "worker": index }),
                    )
                })?;
            workers.push(handle);
        }

        Ok(Self {
            addr,
            http,
            state,
            stop,
            context,
            workers: Mutex::new(workers),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn url(&self) -> String {
        match self.addr {
            SocketAddr::V4(v4) => format!("http://{}:{}", v4.ip(), v4.port()),
            SocketAddr::V6(v6) => format!("http://[{}]:{}", v6.ip(), v6.port()),
        }
    }

    pub fn state(&self) -> &CollabHubState {
        &self.state
    }

    /// Execute a relayed HTTP request through the exact same authentication,
    /// confinement, rebase, asset, and Condvar long-poll handlers as direct
    /// HTTP traffic. Returns `(http_status, content_type, raw_body_bytes)`.
    pub fn handle_relayed_request(
        &self,
        method: &str,
        path_and_query: &str,
        authorization: Option<&str>,
        body: &[u8],
    ) -> (u16, String, Vec<u8>) {
        if self.stop.load(Ordering::Acquire) {
            return encode_error_tuple(&CliError::new(
                "hub_shutting_down",
                "Collab hub is shutting down",
                json!({}),
            ));
        }
        let mut incoming = IncomingRequest {
            method,
            path_and_query,
            authorization,
            duplicate_authorization: false,
            actor_headers: ActorHeaders::default(),
            body: RequestBodySource::Buffered(body),
        };
        route_result_to_tuple(dispatch_incoming(&self.context, &mut incoming))
    }

    pub fn shutdown_handle(&self) -> CollabShutdownHandle {
        CollabShutdownHandle {
            stop: Arc::clone(&self.stop),
            state: self.state.clone(),
            http: Arc::clone(&self.http),
        }
    }

    pub fn shutdown(&self) {
        self.stop_and_join();
    }

    fn stop_and_join(&self) {
        self.stop.store(true, Ordering::Release);
        self.state.signal_shutdown();
        let handles: Vec<JoinHandle<()>> = {
            let mut guard = self
                .workers
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.drain(..).collect()
        };
        for _ in 0..handles.len().max(WORKER_THREAD_COUNT) {
            self.http.unblock();
        }
        for handle in handles {
            let _ = handle.join();
        }
    }
}

impl Drop for CollabServer {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

fn worker_loop(http: Arc<Server>, stop: Arc<AtomicBool>, ctx: Arc<HubContext>) {
    while !stop.load(Ordering::Acquire) {
        match http.recv_timeout(Duration::from_millis(50)) {
            Ok(Some(mut request)) => {
                if stop.load(Ordering::Acquire) {
                    let _ = request.respond(json_error_response(&CliError::new(
                        "hub_shutting_down",
                        "Collab hub is shutting down",
                        json!({}),
                    )));
                    break;
                }
                let response = match dispatch_request(&ctx, &mut request) {
                    Ok(RouteOutput::Json(value)) => json_ok_response(&value),
                    Ok(RouteOutput::Binary { bytes, sha256 }) => binary_response(bytes, &sha256),
                    Err(error) => json_error_response(&error),
                };
                let _ = request.respond(response);
            }
            Ok(None) => {}
            Err(_) => {
                if stop.load(Ordering::Acquire) {
                    break;
                }
            }
        }
    }
}

#[derive(Default)]
struct ActorHeaders {
    actor_id: Option<String>,
    actor_name: Option<String>,
    actor_kind: Option<String>,
    actor_owner: Option<String>,
}

enum RequestBodySource<'a> {
    Direct(&'a mut Request),
    Buffered(&'a [u8]),
}

impl RequestBodySource<'_> {
    fn read_json_bounded<T: serde::de::DeserializeOwned>(
        &mut self,
        maximum: u64,
    ) -> Result<T, CliError> {
        match self {
            Self::Direct(request) => read_json_bounded(request, maximum),
            Self::Buffered(bytes) => parse_json_bytes_bounded(bytes, maximum),
        }
    }

    fn read_bytes_bounded(&mut self, maximum: u64) -> Result<Vec<u8>, CliError> {
        match self {
            Self::Direct(request) => read_body(request, maximum),
            Self::Buffered(bytes) => {
                if bytes.len() as u64 > maximum {
                    return Err(CliError::new(
                        "size_limit",
                        "Request body exceeds its limit",
                        json!({ "maximum": maximum }),
                    ));
                }
                Ok(bytes.to_vec())
            }
        }
    }
}

struct IncomingRequest<'a> {
    method: &'a str,
    path_and_query: &'a str,
    authorization: Option<&'a str>,
    duplicate_authorization: bool,
    actor_headers: ActorHeaders,
    body: RequestBodySource<'a>,
}

fn parse_json_bytes_bounded<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
    maximum: u64,
) -> Result<T, CliError> {
    if bytes.len() as u64 > maximum {
        return Err(CliError::new(
            "size_limit",
            "Request body exceeds its limit",
            json!({ "maximum": maximum }),
        ));
    }
    let source = std::str::from_utf8(bytes)
        .map_err(|error| CliError::new("invalid_request", error.to_string(), json!({})))?;
    let value = engine_model::parse_unique_json(source, maximum as usize)
        .map_err(|error| CliError::new("invalid_request", error, json!({})))?;
    serde_json::from_value(value)
        .map_err(|error| CliError::new("invalid_request", error.to_string(), json!({})))
}

fn dispatch_request(ctx: &HubContext, request: &mut Request) -> Result<RouteOutput, CliError> {
    let mut auth_headers = request
        .headers()
        .iter()
        .filter(|header| header.field.equiv("Authorization"));
    let authorization = auth_headers
        .next()
        .map(|header| header.value.as_str().to_owned());
    let duplicate_authorization = auth_headers.next().is_some();
    let header_value = |name: &'static str| -> Option<String> {
        request
            .headers()
            .iter()
            .find(|h| h.field.equiv(name))
            .map(|h| h.value.as_str().to_owned())
    };
    let actor_headers = ActorHeaders {
        actor_id: header_value("X-Collab-Actor-Id"),
        actor_name: header_value("X-Collab-Actor-Name"),
        actor_kind: header_value("X-Collab-Actor-Kind"),
        actor_owner: header_value("X-Collab-Actor-Owner"),
    };
    let raw_url = request.url().to_owned();
    let method = request.method().as_str().to_owned();

    let mut incoming = IncomingRequest {
        method: &method,
        path_and_query: &raw_url,
        authorization: authorization.as_deref(),
        duplicate_authorization,
        actor_headers,
        body: RequestBodySource::Direct(request),
    };
    dispatch_incoming(ctx, &mut incoming)
}

fn dispatch_incoming(
    ctx: &HubContext,
    incoming: &mut IncomingRequest<'_>,
) -> Result<RouteOutput, CliError> {
    authenticate_authorization(
        &ctx.ticket,
        incoming.authorization,
        incoming.duplicate_authorization,
    )?;

    let (raw_path, raw_query) = incoming
        .path_and_query
        .split_once('?')
        .map_or((incoming.path_and_query, ""), |(p, q)| (p, q));
    let method = incoming.method;

    if let Some(asset_id) = raw_path.strip_prefix("/collab/v1/assets/") {
        return match method {
            "GET" => handle_asset_get(ctx, asset_id),
            "PUT" => handle_asset_put(ctx, incoming, asset_id),
            _ => Err(CliError::new(
                "method_not_allowed",
                "Use GET or PUT on /collab/v1/assets/<sha256>",
                json!({}),
            )),
        };
    }

    match (method, raw_path) {
        ("GET", "/collab/v1/status") => handle_status(ctx),
        ("GET", "/collab/v1/snapshot") => handle_snapshot(ctx, raw_query),
        ("GET", "/collab/v1/events") => handle_events(ctx, raw_query),
        ("POST", "/collab/v1/apply") => handle_apply(ctx, &mut incoming.body),
        ("POST", "/collab/v1/presence") => handle_presence(ctx, &mut incoming.body),
        ("POST", "/collab/v1/claim") => handle_claim(ctx, &mut incoming.body),
        ("POST", "/collab/v1/release") => handle_release(ctx, &mut incoming.body),
        ("GET", "/collab/v1/asset-jobs") => handle_asset_jobs_get(ctx),
        ("POST", "/collab/v1/asset-jobs") => handle_asset_jobs_post(ctx, &mut incoming.body),
        (_, path) if path.starts_with("/collab/v1/") => Err(CliError::new(
            "not_found",
            "Unknown collab endpoint or unsupported HTTP method",
            json!({ "method": method, "path": path }),
        )),
        _ => Err(CliError::new(
            "not_found",
            "Unknown route",
            json!({ "path": raw_path }),
        )),
    }
}

fn authenticate_authorization(
    ticket: &CollabTicket,
    authorization: Option<&str>,
    duplicate: bool,
) -> Result<(), CliError> {
    if duplicate {
        return Err(unauthorized_error());
    }
    let Some(token) = authorization.and_then(|value| value.strip_prefix("Bearer ")) else {
        return Err(unauthorized_error());
    };
    if !ticket.constant_time_eq(token) {
        return Err(unauthorized_error());
    }
    Ok(())
}

fn unauthorized_error() -> CliError {
    CliError::new(
        "unauthorized",
        "Valid Bearer collab ticket required",
        json!({}),
    )
}

fn handle_status(ctx: &HubContext) -> Result<RouteOutput, CliError> {
    let (seq, presence, claims, asset_jobs) = ctx.state.snapshot_status_parts(now_ms());
    let scenes = discover_project_scenes(&ctx.project_root)?;
    let response = StatusResponse {
        protocol_version: PROTOCOL_VERSION.to_owned(),
        room_code: ctx.room_code.clone(),
        entry_scene: ctx.entry_scene.clone(),
        seq,
        scenes,
        presence,
        claims,
        asset_jobs,
    };
    to_json_output(&response)
}

fn handle_snapshot(ctx: &HubContext, raw_query: &str) -> Result<RouteOutput, CliError> {
    let query = parse_query_params(raw_query)?;
    let requested_path = query
        .iter()
        .find(|(k, _)| k == "path")
        .map(|(_, v)| v.as_str())
        .or(ctx.entry_scene.as_deref())
        .ok_or_else(|| {
            CliError::new(
                "invalid_request",
                "Snapshot requires a `path` query parameter",
                json!({}),
            )
        })?;
    let (normalized, full_path) = resolve_scene_path(&ctx.project_root, requested_path, false)
        .map_err(map_not_found_scene)?;
    let _write_guard = ctx
        .scene_write_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let bytes = read_bounded(&full_path, MAX_DOCUMENT_BYTES).map_err(map_not_found_scene)?;
    let loaded = load_scene_model(&bytes)?;
    let scene_json = String::from_utf8(bytes)
        .map_err(|error| CliError::new("invalid_scene", error.to_string(), json!({})))?;
    let referenced_assets = extract_referenced_assets(&loaded.model);
    let response = SnapshotResponse {
        path: normalized,
        document_id: loaded.document_id,
        document_revision: loaded.document_revision,
        scene_revision: loaded.model.revision(),
        seq: ctx.state.current_seq(),
        scene_json,
        referenced_assets,
    };
    to_json_output(&response)
}

fn handle_events(ctx: &HubContext, raw_query: &str) -> Result<RouteOutput, CliError> {
    let query = parse_query_params(raw_query)?;
    let since = match query.iter().find(|(k, _)| k == "since") {
        Some((_, value)) => value.parse::<u64>().map_err(|_| {
            CliError::new(
                "invalid_request",
                "Query parameter `since` must be an unsigned integer",
                json!({ "since": value }),
            )
        })?,
        None => 0,
    };
    let wait_ms = match query.iter().find(|(k, _)| k == "wait_ms") {
        Some((_, value)) => value.parse::<u64>().map_err(|_| {
            CliError::new(
                "invalid_request",
                "Query parameter `wait_ms` must be an unsigned integer",
                json!({ "wait_ms": value }),
            )
        })?,
        None => 0,
    };
    let (seq, events, truncated) = ctx.state.wait_for_events(since, wait_ms.min(MAX_WAIT_MS));
    let response = EventsResponse {
        seq,
        events,
        truncated,
    };
    to_json_output(&response)
}

fn handle_apply(
    ctx: &HubContext,
    body_source: &mut RequestBodySource<'_>,
) -> Result<RouteOutput, CliError> {
    let body: ApplyCollabRequest = body_source.read_json_bounded(MAX_OP_REQUEST_BYTES as u64)?;
    body.actor.validate()?;
    if let Some(summary) = &body.summary {
        validate_text_field("summary", summary, MAX_SUMMARY_CHARS)?;
    }
    let (normalized_path, full_path) =
        resolve_scene_path(&ctx.project_root, &body.path, false).map_err(map_not_found_scene)?;

    let affected_entities = extract_affected_entities(&body.request.params.operations);
    let warnings =
        ctx.state
            .check_claim_warnings(&normalized_path, &body.actor.actor_id, &affected_entities);

    let _write_guard = ctx
        .scene_write_lock
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let history = ctx.state.commit_history_for_scene(&normalized_path);
    let mut store = SceneStore::open(&full_path)?;
    let outcome = ctx.applier.apply(&mut store, &body.request, &history)?;

    let (seq, referenced_assets) = if outcome.dry_run {
        (ctx.state.current_seq(), Vec::new())
    } else {
        let after_model = store.read_scene_model()?;
        let referenced = extract_referenced_assets(&after_model.model);
        let seq = ctx.state.record_scene_commit(SceneCommitRecord {
            path: normalized_path.clone(),
            actor: body.actor,
            before_revision: outcome.before_revision.clone(),
            after_revision: outcome.after_revision.clone(),
            scene_revision: outcome.scene_revision.clone(),
            rebased: outcome.rebased,
            summary: body.summary,
            operations: outcome.operations,
            referenced_assets: referenced.clone(),
        });
        (seq, referenced)
    };

    let response = ApplyCollabResponse {
        seq,
        path: normalized_path,
        rebased: outcome.rebased,
        rebased_from: outcome.rebased_from,
        rebased_over_commits: outcome.rebased_over_commits,
        before_revision: outcome.before_revision,
        after_revision: outcome.after_revision,
        scene_revision: outcome.scene_revision,
        receipt: outcome.receipt,
        warnings,
        referenced_assets,
    };
    to_json_output(&response)
}

fn handle_presence(
    ctx: &HubContext,
    body_source: &mut RequestBodySource<'_>,
) -> Result<RouteOutput, CliError> {
    let body: PresenceUpdateRequest = body_source.read_json_bounded(MAX_CONTROL_JSON_BYTES)?;
    let (seq, presence) = ctx.state.upsert_presence(body, now_ms())?;
    to_json_output(&PresenceUpdateResponse { seq, presence })
}

fn handle_claim(
    ctx: &HubContext,
    body_source: &mut RequestBodySource<'_>,
) -> Result<RouteOutput, CliError> {
    let body: ClaimRequest = body_source.read_json_bounded(MAX_CONTROL_JSON_BYTES)?;
    let (seq, claim, warnings) = ctx.state.upsert_claim(body, now_ms())?;
    to_json_output(&ClaimResponse {
        seq,
        claim,
        warnings,
    })
}

fn handle_release(
    ctx: &HubContext,
    body_source: &mut RequestBodySource<'_>,
) -> Result<RouteOutput, CliError> {
    let body: ReleaseClaimRequest = body_source.read_json_bounded(MAX_CONTROL_JSON_BYTES)?;
    let (seq, released_claim_ids) = ctx.state.release_claim(body, now_ms())?;
    to_json_output(&ReleaseClaimResponse {
        seq,
        released_claim_ids,
    })
}

fn handle_asset_jobs_get(ctx: &HubContext) -> Result<RouteOutput, CliError> {
    let (seq, jobs) = ctx.state.list_asset_jobs();
    to_json_output(&AssetJobsResponse { seq, jobs })
}

fn handle_asset_jobs_post(
    ctx: &HubContext,
    body_source: &mut RequestBodySource<'_>,
) -> Result<RouteOutput, CliError> {
    let body: UpsertAssetJobRequest = body_source.read_json_bounded(MAX_CONTROL_JSON_BYTES)?;
    let (seq, job) = ctx.state.upsert_asset_job(body, now_ms())?;
    to_json_output(&AssetJobResponse { seq, job })
}

fn handle_asset_get(ctx: &HubContext, asset_id: &str) -> Result<RouteOutput, CliError> {
    validate_asset_sha256(asset_id)?;
    let exact_path = resolve_asset_path(&ctx.project_root, asset_id, true)?;
    let candidate = if file_exists_regular(&exact_path)? {
        Some(exact_path)
    } else {
        find_extension_asset(&ctx.project_root, asset_id)?
    };
    let Some(asset_path) = candidate else {
        return Err(CliError::new(
            "asset_not_found",
            "Requested SHA-256 asset does not exist on the hub",
            json!({ "sha256": asset_id }),
        ));
    };
    let bytes = read_bounded(&asset_path, MAX_ASSET_BYTES as u64)?;
    let actual = digest(&bytes);
    if actual != asset_id {
        return Err(CliError::new(
            "asset_corrupt",
            "Stored asset bytes do not match their SHA-256 digest",
            json!({ "expected": asset_id, "actual": actual }),
        ));
    }
    Ok(RouteOutput::Binary {
        bytes,
        sha256: asset_id.to_owned(),
    })
}

fn handle_asset_put(
    ctx: &HubContext,
    incoming: &mut IncomingRequest<'_>,
    asset_id: &str,
) -> Result<RouteOutput, CliError> {
    validate_asset_sha256(asset_id)?;
    let actor = actor_from_headers(&incoming.actor_headers)?;
    let bytes = incoming.body.read_bytes_bounded(MAX_ASSET_BYTES as u64)?;
    let actual = digest(&bytes);
    if actual != asset_id {
        return Err(CliError::new(
            "asset_digest_mismatch",
            "Uploaded asset SHA-256 digest does not match URL path",
            json!({ "expected": asset_id, "actual": actual }),
        ));
    }

    ensure_assets_directory(&ctx.project_root)?;
    let dest = resolve_asset_path(&ctx.project_root, asset_id, true)?;
    let already_present = if file_exists_regular(&dest)? {
        let existing = read_bounded(&dest, MAX_ASSET_BYTES as u64)?;
        if digest(&existing) != asset_id {
            return Err(CliError::new(
                "asset_corrupt",
                "Existing asset on hub does not match its SHA-256 digest",
                json!({ "sha256": asset_id }),
            ));
        }
        true
    } else {
        atomic_write(&dest, &bytes)?;
        false
    };

    let seq = if already_present {
        ctx.state.current_seq()
    } else {
        ctx.state
            .record_asset_upload(asset_id.to_owned(), bytes.len() as u64, actor)
    };
    to_json_output(&AssetUploadResponse {
        seq,
        sha256: asset_id.to_owned(),
        bytes: bytes.len() as u64,
        already_present,
    })
}

fn actor_from_headers(headers: &ActorHeaders) -> Result<ActorIdentity, CliError> {
    let Some(actor_id) = headers.actor_id.clone() else {
        return Ok(ActorIdentity {
            actor_id: "peer".to_owned(),
            display_name: "peer".to_owned(),
            kind: ActorKind::Agent,
            owner: None,
        });
    };
    let display_name = headers
        .actor_name
        .clone()
        .unwrap_or_else(|| actor_id.clone());
    let kind = match headers.actor_kind.as_deref() {
        Some("human") => ActorKind::Human,
        Some("agent") | None => ActorKind::Agent,
        Some(other) => {
            return Err(CliError::new(
                "invalid_header",
                "X-Collab-Actor-Kind must be `human` or `agent`",
                json!({ "value": other }),
            ));
        }
    };
    let owner = headers.actor_owner.clone();
    let actor = ActorIdentity {
        actor_id,
        display_name,
        kind,
        owner,
    };
    actor.validate()?;
    Ok(actor)
}

fn file_exists_regular(path: &Path) -> Result<bool, CliError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => Err(CliError::new(
            "invalid_file_type",
            "Refusing to access a symlink or non-regular file",
            json!({ "path": path }),
        )),
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(CliError::io(path, error)),
    }
}

fn ensure_assets_directory(project_root: &Path) -> Result<(), CliError> {
    let assets_dir = project_root.join("assets");
    match fs::symlink_metadata(&assets_dir) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => Err(CliError::new(
            "invalid_asset_path",
            "Project assets path must be an ordinary non-symlink directory",
            json!({ "path": assets_dir }),
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(&assets_dir).map_err(|err| CliError::io(&assets_dir, err))
        }
        Err(error) => Err(CliError::io(&assets_dir, error)),
    }
}

fn find_extension_asset(project_root: &Path, asset_id: &str) -> Result<Option<PathBuf>, CliError> {
    for ext in FALLBACK_ASSET_EXTENSIONS {
        let relative = format!("assets/{asset_id}.{ext}");
        let path = confined_path(project_root, &relative, true)?;
        if file_exists_regular(&path)? {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

fn extract_affected_entities(operations: &[AuthoringOperation]) -> Vec<String> {
    let mut entities = BTreeSet::new();
    for operation in operations {
        match operation {
            AuthoringOperation::EntityCreate { entity_id, .. }
            | AuthoringOperation::EntityDelete { entity_id, .. }
            | AuthoringOperation::EntityRename { entity_id, .. }
            | AuthoringOperation::EntityReparent { entity_id, .. }
            | AuthoringOperation::ComponentAdd { entity_id, .. }
            | AuthoringOperation::ComponentRemove { entity_id, .. }
            | AuthoringOperation::ComponentSet { entity_id, .. } => {
                entities.insert(entity_id.clone());
            }
            AuthoringOperation::SceneReplace { .. } => {
                return Vec::new();
            }
        }
    }
    entities.into_iter().collect()
}

pub fn extract_referenced_assets(scene: &engine_model::Scene) -> Vec<String> {
    let mut assets = BTreeSet::new();
    if let Ok(registry) = engine_runtime::application_registry() {
        for entity in scene.entities.values() {
            if let Ok(refs) = registry.entity_asset_references(entity) {
                for reference in refs {
                    if is_sha256_hex(&reference.asset_id) {
                        assets.insert(reference.asset_id);
                    }
                }
            }
        }
    }
    assets.into_iter().collect()
}

fn discover_project_scenes(project_root: &Path) -> Result<Vec<SceneHeadSummary>, CliError> {
    let mut discovered = Vec::new();
    walk_scenes(project_root, project_root, 0, &mut discovered)?;
    discovered.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(discovered)
}

fn walk_scenes(
    root: &Path,
    dir: &Path,
    depth: usize,
    out: &mut Vec<SceneHeadSummary>,
) -> Result<(), CliError> {
    if depth > MAX_DISCOVERY_DEPTH || out.len() >= MAX_DISCOVERED_SCENES {
        return Ok(());
    }
    let entries = fs::read_dir(dir).map_err(|error| CliError::io(dir, error))?;
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| CliError::io(dir, error))?;
        paths.push(entry.path());
    }
    paths.sort();
    for path in paths {
        if out.len() >= MAX_DISCOVERED_SCENES {
            break;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if matches!(name, "assets" | "target" | "node_modules" | "dist") {
                continue;
            }
            walk_scenes(root, &path, depth + 1, out)?;
        } else if meta.is_file() && is_scene_path(&path) {
            let Ok(rel) = relative_string(root, &path) else {
                continue;
            };
            let Ok(bytes) = read_bounded(&path, MAX_DOCUMENT_BYTES) else {
                continue;
            };
            let Ok(loaded) = load_scene_model(&bytes) else {
                continue;
            };
            out.push(SceneHeadSummary {
                path: rel,
                document_id: loaded.document_id,
                document_revision: loaded.document_revision,
                scene_revision: loaded.model.revision(),
            });
        }
    }
    Ok(())
}

fn map_not_found_scene(error: CliError) -> CliError {
    if error.code == "io_error" && error.message.to_ascii_lowercase().contains("no such file") {
        return CliError::new(
            "scene_not_found",
            "Requested scene file does not exist",
            error.details,
        );
    }
    error
}

fn parse_query_params(raw_query: &str) -> Result<Vec<(String, String)>, CliError> {
    if raw_query.is_empty() {
        return Ok(Vec::new());
    }
    let mut params = Vec::new();
    for pair in raw_query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (raw_key, raw_value) = pair.split_once('=').unwrap_or((pair, ""));
        let key = percent_decode(raw_key)?;
        let value = percent_decode(raw_value)?;
        params.push((key, value));
    }
    Ok(params)
}

fn percent_decode(input: &str) -> Result<String, CliError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' => {
                if i + 2 >= bytes.len() {
                    return Err(CliError::new(
                        "invalid_request",
                        "Malformed percent-encoding in query parameter",
                        json!({}),
                    ));
                }
                let hi = hex_nibble(bytes[i + 1])?;
                let lo = hex_nibble(bytes[i + 2])?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| {
        CliError::new(
            "invalid_request",
            "Query parameter is not valid UTF-8",
            json!({}),
        )
    })
}

fn hex_nibble(byte: u8) -> Result<u8, CliError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(CliError::new(
            "invalid_request",
            "Invalid hex digit in percent-encoded query parameter",
            json!({}),
        )),
    }
}

fn to_json_output(value: &impl Serialize) -> Result<RouteOutput, CliError> {
    let encoded = serde_json::to_value(value).map_err(crate::serialization_error)?;
    Ok(RouteOutput::Json(encoded))
}

fn encode_ok_json(result: &Value) -> Vec<u8> {
    serde_json::to_vec(&json!({ "ok": true, "result": result }))
        .expect("collab response JSON encodes")
}

fn error_status_code(error: &CliError) -> u16 {
    match error.code.as_str() {
        "unauthorized" => 401,
        "claim_forbidden" => 403,
        "not_found" | "asset_not_found" | "scene_not_found" => 404,
        "method_not_allowed" => 405,
        "collab_conflict"
        | "revision_conflict"
        | "catalog_conflict"
        | "value_conflict"
        | "entity_exists"
        | "component_exists"
        | "request_id_conflict" => 409,
        "length_required" => 411,
        "size_limit" => 413,
        "invalid_content_type" => 415,
        "hub_shutting_down" => 503,
        "asset_corrupt" | "io_error" => 500,
        _ => 400,
    }
}

fn encode_error_json(error: &CliError) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "ok": false,
        "error": {
            "code": error.code,
            "message": error.message,
            "details": error.details,
        }
    }))
    .expect("collab error JSON encodes")
}

fn encode_error_tuple(error: &CliError) -> (u16, String, Vec<u8>) {
    (
        error_status_code(error),
        "application/json".to_owned(),
        encode_error_json(error),
    )
}

fn route_result_to_tuple(result: Result<RouteOutput, CliError>) -> (u16, String, Vec<u8>) {
    match result {
        Ok(RouteOutput::Json(value)) => {
            (200, "application/json".to_owned(), encode_ok_json(&value))
        }
        Ok(RouteOutput::Binary { bytes, .. }) => {
            (200, "application/octet-stream".to_owned(), bytes)
        }
        Err(error) => encode_error_tuple(&error),
    }
}

fn json_ok_response(result: &Value) -> Response<std::io::Cursor<Vec<u8>>> {
    let bytes = encode_ok_json(result);
    Response::from_data(bytes)
        .with_status_code(StatusCode(200))
        .with_header(http_header("Content-Type", "application/json"))
        .with_header(http_header("Cache-Control", "no-store"))
        .with_header(http_header("X-Content-Type-Options", "nosniff"))
}

fn binary_response(bytes: Vec<u8>, sha256: &str) -> Response<std::io::Cursor<Vec<u8>>> {
    Response::from_data(bytes)
        .with_status_code(StatusCode(200))
        .with_header(http_header("Content-Type", "application/octet-stream"))
        .with_header(http_header("X-Content-Sha256", sha256))
        .with_header(http_header("Cache-Control", "no-store"))
        .with_header(http_header("X-Content-Type-Options", "nosniff"))
}

fn json_error_response(error: &CliError) -> Response<std::io::Cursor<Vec<u8>>> {
    let status = error_status_code(error);
    let bytes = encode_error_json(error);
    Response::from_data(bytes)
        .with_status_code(StatusCode(status))
        .with_header(http_header("Content-Type", "application/json"))
        .with_header(http_header("Cache-Control", "no-store"))
        .with_header(http_header("X-Content-Type-Options", "nosniff"))
}

fn http_header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("valid static HTTP header")
}
