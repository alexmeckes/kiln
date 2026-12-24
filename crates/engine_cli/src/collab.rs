//! Collaborative multi-agent/human CLI workflows (`kiln collab ...`) and shared
//! helpers backing the MCP `kiln_collab_*` agent tools.

use crate::CliError;
use crate::cli::read_request_bytes_for_project;
use engine_cli_core::{confined_path, digest, read_bounded};
use engine_cli_network::collab::{
    ActorIdentity, ActorKind, ApplyCollabRequest, ApplyCollabResponse, AssetJobStatus,
    ClaimRequest, CollabClient, CollabClientConfig, CollabEvent, CollabRelayBridge,
    CollabRelayServer, CollabServer, CollabServerConfig, CollabTicket, DEFAULT_CLAIM_TTL_SECS,
    DEFAULT_RELAY_BRIDGE_WORKERS, MAX_ASSET_BYTES, MAX_OP_REQUEST_BYTES, PresenceUpdateRequest,
    ReleaseClaimRequest, UpsertAssetJobRequest, apply_event_to_mirror, collab_relay_join_url,
    sync_snapshot_to_mirror, validate_relay_room_code, validate_scene_relative_path,
};
use engine_cli_sim::pending_assets::{
    PendingAssetJob, PendingAssetStatus, build_asset_swap_operation,
};
use engine_cli_sim::store::{ApplyParams, ApplyRequest};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use uuid::Uuid;

#[path = "collab_jam.rs"]
pub mod collab_jam;
pub use collab_jam::{
    CollabJamArgs, CollabPlayArgs, StartedCollabJam, derive_coop_ticket, run_jam_until,
    run_play_until, start_jam, write_peer_coop_ticket_file,
};

const DEFAULT_TICKET_RELATIVE_PATH: &str = ".engine/collab.ticket";
pub(crate) const PRESENCE_REFRESH_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Debug, clap::Args)]
pub struct CollabArgs {
    #[command(subcommand)]
    pub command: CollabCommand,
}

#[derive(Debug, clap::Subcommand)]
pub enum CollabCommand {
    /// Start an authoritative collaborative editing hub for a project.
    Host(CollabHostArgs),
    /// Start a self-hostable NAT-friendly room-code HTTP relay for remote collab sessions.
    Relay(CollabRelayArgs),
    /// Join a collaborative hub and mirror scenes and SHA-256 assets locally.
    Join(CollabJoinArgs),
    /// Start a 1-command co-op jam host (collab hub + optional relay + hot-reload co-op server + `kiln play`).
    Jam(CollabJamArgs),
    /// Join a 1-command co-op jam as a guest (live mirror sync + derived co-op ticket + `kiln play`).
    Play(CollabPlayArgs),
    /// Fetch live collaborative hub status (connected actors, claims, asset jobs, scenes, head seq).
    Status(CollabStatusArgs),
    /// Acquire a soft advisory entity claim on the collaborative hub.
    Claim(CollabClaimArgs),
    /// Release an active soft entity claim on the collaborative hub.
    Release(CollabReleaseArgs),
    /// Submit a guarded project.apply request through the hub with automatic semantic rebase.
    Apply(CollabApplyArgs),
    /// Register/update an async placeholder asset job, optionally uploading and auto-swapping it.
    AssetJob(CollabAssetJobArgs),
}

#[derive(Debug, clap::Args)]
pub struct CollabRelayArgs {
    /// Socket address to bind (`IP:PORT`). Non-loopback binds require `--allow-lan`.
    #[arg(long, default_value = "127.0.0.1:7790")]
    pub bind: String,
    /// Allow binding to a non-loopback interface (e.g. `0.0.0.0:7790` behind TLS or on a LAN).
    #[arg(long)]
    pub allow_lan: bool,
}

#[derive(Debug, clap::Args)]
pub struct CollabHostArgs {
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
    #[arg(long, default_value = "127.0.0.1:0")]
    pub bind: String,
    #[arg(long)]
    pub room_code: Option<String>,
    #[arg(long)]
    pub ticket_file: Option<PathBuf>,
    #[arg(long, default_value = "host")]
    pub actor: String,
    #[arg(long)]
    pub agent: bool,
    #[arg(long)]
    pub allow_lan: bool,
    #[arg(long)]
    pub entry_scene: Option<String>,
    #[arg(long)]
    pub print_ticket: bool,
    /// Optional internet relay base URL (`kiln collab relay` or Cloudflare Worker URL) for zero-port-forwarding sessions.
    #[arg(long)]
    pub relay: Option<String>,
    /// Number of concurrent outbound relay puller workers (`1..=8`, default `4`).
    #[arg(long, default_value_t = DEFAULT_RELAY_BRIDGE_WORKERS)]
    pub relay_workers: usize,
}

#[derive(Debug, clap::Args)]
pub struct CollabJoinArgs {
    /// Direct hub URL (e.g. `http://192.168.1.42:4190`). Mutually exclusive with `--relay`.
    #[arg(long, conflicts_with = "relay")]
    pub url: Option<String>,
    /// Relay base URL (e.g. `https://relay.example.workers.dev`). Requires `--room-code`.
    #[arg(long, conflicts_with = "url", requires = "room_code")]
    pub relay: Option<String>,
    /// Room code registered on `--relay`.
    #[arg(long, requires = "relay")]
    pub room_code: Option<String>,
    #[arg(long)]
    pub ticket_file: PathBuf,
    #[arg(long)]
    pub project: PathBuf,
    #[arg(long)]
    pub actor: String,
    #[arg(long)]
    pub display_name: Option<String>,
    #[arg(long)]
    pub agent: bool,
    #[arg(long)]
    pub owner: Option<String>,
    #[arg(long)]
    pub scene: Option<String>,
    #[arg(long)]
    pub once: bool,
    #[arg(long, default_value_t = 15_000)]
    pub poll_ms: u64,
}

#[derive(Debug, clap::Args)]
pub struct CollabStatusArgs {
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
}

#[derive(Debug, clap::Args)]
pub struct CollabClaimArgs {
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
    #[arg(long)]
    pub scene: String,
    #[arg(long, value_delimiter = ',')]
    pub entities: Vec<String>,
    #[arg(long)]
    pub intent: String,
    #[arg(long)]
    pub area: Option<String>,
    #[arg(long, default_value_t = DEFAULT_CLAIM_TTL_SECS)]
    pub ttl_secs: u64,
}

#[derive(Debug, clap::Args)]
pub struct CollabReleaseArgs {
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
    #[arg(long)]
    pub claim_id: String,
}

#[derive(Debug, clap::Args)]
pub struct CollabApplyArgs {
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
    #[arg(long)]
    pub path: String,
    #[arg(long, alias = "request-json")]
    pub request: PathBuf,
    #[arg(long)]
    pub summary: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum CollabAssetStatusArg {
    Pending,
    Generating,
    Ready,
    Failed,
}

impl From<CollabAssetStatusArg> for PendingAssetStatus {
    fn from(value: CollabAssetStatusArg) -> Self {
        match value {
            CollabAssetStatusArg::Pending => Self::Pending,
            CollabAssetStatusArg::Generating => Self::Generating,
            CollabAssetStatusArg::Ready => Self::Ready,
            CollabAssetStatusArg::Failed => Self::Failed,
        }
    }
}

#[derive(Debug, clap::Args)]
pub struct CollabAssetJobArgs {
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
    #[arg(long)]
    pub job_id: String,
    #[arg(long)]
    pub scene: String,
    #[arg(long)]
    pub entity: String,
    #[arg(long)]
    pub component: String,
    #[arg(long)]
    pub pointer: String,
    #[arg(long)]
    pub kind: String,
    #[arg(long)]
    pub label: String,
    #[arg(long, value_enum)]
    pub status: CollabAssetStatusArg,
    #[arg(long)]
    pub placeholder: Option<String>,
    #[arg(long)]
    pub asset_file: Option<PathBuf>,
    #[arg(long)]
    pub error: Option<String>,
    #[arg(long)]
    pub auto_swap: bool,
}

/// Shared input struct for `collab claim` (CLI and MCP).
#[derive(Clone, Debug)]
pub struct CollabClaimInput {
    pub scene: String,
    pub entities: Vec<String>,
    pub intent: String,
    pub area: Option<String>,
    pub ttl_secs: Option<u64>,
}

/// Shared input struct for `collab asset-job` (CLI and MCP).
#[derive(Clone, Debug)]
pub struct CollabAssetJobInput {
    pub job_id: String,
    pub scene: String,
    pub entity: String,
    pub component: String,
    pub pointer: String,
    pub kind: String,
    pub label: String,
    pub status: PendingAssetStatus,
    pub placeholder: Option<String>,
    pub asset_file: Option<PathBuf>,
    pub asset_sha256: Option<String>,
    pub error: Option<String>,
    pub auto_swap: bool,
    pub confine_asset_file_to_project: bool,
}

/// Running collaborative relay handle returned by [`start_relay`].
pub struct StartedCollabRelay {
    pub server: CollabRelayServer,
    pub url: String,
    pub ready_event: Value,
}

/// Running collaborative host handle returned by [`start_host`].
pub struct StartedCollabHost {
    pub server: Arc<CollabServer>,
    pub relay_bridge: Option<CollabRelayBridge>,
    pub relay_join_url: Option<String>,
    pub url: String,
    pub local_client_url: String,
    pub room_code: String,
    pub ticket_file: PathBuf,
    pub config_path: PathBuf,
    pub actor: ActorIdentity,
    pub entry_scene: Option<String>,
    pub ready_event: Value,
}

pub fn run(args: CollabArgs) -> Result<Value, CliError> {
    match args.command {
        CollabCommand::Host(host_args) => {
            run_host_until(host_args, Arc::new(AtomicBool::new(false)))
        }
        CollabCommand::Relay(relay_args) => {
            run_relay_until(relay_args, Arc::new(AtomicBool::new(false)))
        }
        CollabCommand::Join(join_args) => {
            run_join_until(join_args, Arc::new(AtomicBool::new(false)))
        }
        CollabCommand::Jam(jam_args) => run_jam_until(jam_args, Arc::new(AtomicBool::new(false))),
        CollabCommand::Play(play_args) => {
            run_play_until(play_args, Arc::new(AtomicBool::new(false)))
        }
        CollabCommand::Status(status_args) => status(&status_args.project),
        CollabCommand::Claim(claim_args) => claim(
            &claim_args.project,
            CollabClaimInput {
                scene: claim_args.scene,
                entities: claim_args.entities,
                intent: claim_args.intent,
                area: claim_args.area,
                ttl_secs: Some(claim_args.ttl_secs),
            },
        ),
        CollabCommand::Release(release_args) => {
            release(&release_args.project, &release_args.claim_id)
        }
        CollabCommand::Apply(apply_args) => {
            let bytes = read_request_bytes_for_project(
                &apply_args.project,
                &apply_args.request,
                MAX_OP_REQUEST_BYTES as u64,
            )?;
            let source = std::str::from_utf8(&bytes)
                .map_err(|error| CliError::new("invalid_request", error.to_string(), json!({})))?;
            let raw_value = engine_model::parse_unique_json(source, MAX_OP_REQUEST_BYTES)
                .map_err(|error| CliError::new("invalid_request", error, json!({})))?;
            let request: ApplyRequest = serde_json::from_value(raw_value).map_err(|error| {
                crate::request_deserialization_error_with_tool(
                    "invalid_request",
                    "apply",
                    None,
                    error,
                )
            })?;
            apply_request(
                &apply_args.project,
                &apply_args.path,
                request,
                apply_args.summary,
            )
        }
        CollabCommand::AssetJob(job_args) => asset_job(
            &job_args.project,
            CollabAssetJobInput {
                job_id: job_args.job_id,
                scene: job_args.scene,
                entity: job_args.entity,
                component: job_args.component,
                pointer: job_args.pointer,
                kind: job_args.kind,
                label: job_args.label,
                status: job_args.status.into(),
                placeholder: job_args.placeholder,
                asset_file: job_args.asset_file,
                asset_sha256: None,
                error: job_args.error,
                auto_swap: job_args.auto_swap,
                confine_asset_file_to_project: false,
            },
        ),
    }
}

/// Start a self-hostable collaborative room-code HTTP relay server.
pub fn start_relay(args: &CollabRelayArgs) -> Result<StartedCollabRelay, CliError> {
    let bind: SocketAddr = args.bind.parse().map_err(|error| {
        CliError::new(
            "invalid_bind_address",
            format!("Invalid --bind socket address '{}': {error}", args.bind),
            json!({ "bind": args.bind }),
        )
    })?;
    if !bind.ip().is_loopback() && !args.allow_lan {
        return Err(CliError::new(
            "invalid_bind_address",
            "Refusing to bind collab relay to a non-loopback address without --allow-lan",
            json!({ "bind": args.bind }),
        ));
    }
    let server = CollabRelayServer::start(bind)?;
    let url = server.url();
    let ready_event = json!({
        "event": "collab_relay_ready",
        "url": url,
        "bind": server.addr().to_string(),
        "hint": format!(
            "kiln collab host --project <DIR> --relay {url} --room-code <ROOM>"
        ),
    });
    Ok(StartedCollabRelay {
        server,
        url,
        ready_event,
    })
}

pub fn run_relay_until(args: CollabRelayArgs, stop: Arc<AtomicBool>) -> Result<Value, CliError> {
    let started = start_relay(&args)?;
    eprintln!(
        "{}",
        serde_json::to_string(&started.ready_event).map_err(crate::serialization_error)?
    );
    while !stop.load(Ordering::Acquire) {
        thread::sleep(Duration::from_millis(100));
    }
    let result = json!({
        "event": "collab_relay_stopped",
        "url": started.url,
    });
    started.server.shutdown();
    Ok(result)
}

/// Start a collaborative host hub, persist `.engine/collab.ticket` (with `0600` perms on Unix)
/// and `.engine/collab-client.json`, optionally attach an outbound internet relay bridge, and
/// build the structured `collab_host_ready` startup event.
pub fn start_host(args: &CollabHostArgs) -> Result<StartedCollabHost, CliError> {
    let project_root = canonical_existing_dir(&args.project)?;
    let bind: SocketAddr = args.bind.parse().map_err(|error| {
        CliError::new(
            "invalid_bind_address",
            format!("Invalid --bind socket address '{}': {error}", args.bind),
            json!({ "bind": args.bind }),
        )
    })?;
    let actor = ActorIdentity {
        actor_id: args.actor.clone(),
        display_name: args.actor.clone(),
        kind: if args.agent {
            ActorKind::Agent
        } else {
            ActorKind::Human
        },
        owner: None,
    };
    actor.validate()?;

    let room_code = args
        .room_code
        .clone()
        .unwrap_or_else(|| format!("kiln-{}", &Uuid::new_v4().simple().to_string()[..8]));
    if args.relay.is_some() {
        validate_relay_room_code(&room_code)?;
    }

    let (ticket_file, ticket) =
        resolve_or_create_host_ticket(&project_root, args.ticket_file.as_deref())?;

    let server = Arc::new(CollabServer::start(CollabServerConfig {
        project_root: project_root.clone(),
        bind,
        ticket: ticket.clone(),
        room_code: room_code.clone(),
        entry_scene: args.entry_scene.clone(),
        allow_non_loopback: args.allow_lan,
    })?);

    let (relay_bridge, relay_join_url) = if let Some(relay_url) = args.relay.as_deref() {
        match CollabRelayBridge::connect(
            relay_url,
            &room_code,
            Arc::clone(&server),
            args.relay_workers,
        ) {
            Ok(bridge) => {
                let join_url = bridge.join_url();
                (Some(bridge), Some(join_url))
            }
            Err(error) => {
                server.shutdown();
                return Err(error);
            }
        }
    } else {
        (None, None)
    };

    let url = server.url();
    let local_client_url = local_connect_url(server.addr());

    let client_config = CollabClientConfig {
        hub_url: local_client_url.clone(),
        room_code: room_code.clone(),
        actor: actor.clone(),
        ticket_file: ticket_file.clone(),
    };
    let config_path = client_config.save_to_mirror(&project_root)?;

    let _ = server.state().upsert_presence(
        PresenceUpdateRequest {
            actor: actor.clone(),
            active_scene: args.entry_scene.clone(),
            intent: Some("Hosting collaborative session".to_owned()),
            leaving: false,
        },
        engine_cli_network::collab::now_ms(),
    );

    let join_hint = if let Some(relay_url) = args.relay.as_deref() {
        format!(
            "kiln collab join --relay {relay_url} --room-code {room_code} --ticket-file {} --project <MIRROR_DIR> --actor <NAME>",
            ticket_file.display()
        )
    } else {
        format!(
            "kiln collab join --url {url} --ticket-file {} --project <MIRROR_DIR> --actor <NAME>",
            ticket_file.display()
        )
    };
    let mut ready_event = json!({
        "event": "collab_host_ready",
        "url": url,
        "room_code": room_code,
        "ticket_file": ticket_file,
        "join_hint": join_hint,
    });
    if let (Some(relay_url), Some(join_url)) = (args.relay.as_deref(), relay_join_url.as_deref())
        && let Some(obj) = ready_event.as_object_mut()
    {
        obj.insert("relay_url".to_owned(), Value::String(relay_url.to_owned()));
        obj.insert("join_url".to_owned(), Value::String(join_url.to_owned()));
    }
    if args.print_ticket
        && let Some(obj) = ready_event.as_object_mut()
    {
        obj.insert(
            "ticket".to_owned(),
            Value::String(ticket.as_str().to_owned()),
        );
    }

    Ok(StartedCollabHost {
        server,
        relay_bridge,
        relay_join_url,
        url,
        local_client_url,
        room_code,
        ticket_file,
        config_path,
        actor,
        entry_scene: args.entry_scene.clone(),
        ready_event,
    })
}

pub fn run_host_until(args: CollabHostArgs, stop: Arc<AtomicBool>) -> Result<Value, CliError> {
    let started = start_host(&args)?;
    eprintln!(
        "{}",
        serde_json::to_string(&started.ready_event).map_err(crate::serialization_error)?
    );

    let mut last_presence = Instant::now();
    while !stop.load(Ordering::Acquire) {
        thread::sleep(Duration::from_millis(100));
        if last_presence.elapsed() >= PRESENCE_REFRESH_INTERVAL {
            let _ = started.server.state().upsert_presence(
                PresenceUpdateRequest {
                    actor: started.actor.clone(),
                    active_scene: started.entry_scene.clone(),
                    intent: Some("Hosting collaborative session".to_owned()),
                    leaving: false,
                },
                engine_cli_network::collab::now_ms(),
            );
            last_presence = Instant::now();
        }
    }

    let final_seq = started.server.state().current_seq();
    let result = json!({
        "event": "collab_host_stopped",
        "url": started.url,
        "relay_join_url": started.relay_join_url,
        "room_code": started.room_code,
        "ticket_file": started.ticket_file,
        "config_path": started.config_path,
        "seq": final_seq,
    });
    if let Some(bridge) = started.relay_bridge {
        bridge.shutdown();
    }
    started.server.shutdown();
    Ok(result)
}

fn resolve_join_hub_url(args: &CollabJoinArgs) -> Result<String, CliError> {
    if let Some(url) = args.url.as_deref() {
        return Ok(url.to_owned());
    }
    if let (Some(relay), Some(room_code)) = (args.relay.as_deref(), args.room_code.as_deref()) {
        return collab_relay_join_url(relay, room_code);
    }
    Err(CliError::new(
        "invalid_arguments",
        "Pass either --url <HUB_URL> or both --relay <RELAY_URL> and --room-code <CODE>",
        json!({}),
    ))
}

pub fn run_join_until(args: CollabJoinArgs, stop: Arc<AtomicBool>) -> Result<Value, CliError> {
    let hub_url = resolve_join_hub_url(&args)?;
    let ticket_file = resolve_existing_file_path(&args.ticket_file)?;
    let ticket = CollabTicket::from_file(&ticket_file)?;
    let mirror_root = ensure_mirror_directory(&args.project)?;

    let actor = ActorIdentity {
        actor_id: args.actor.clone(),
        display_name: args
            .display_name
            .clone()
            .unwrap_or_else(|| args.actor.clone()),
        kind: if args.agent {
            ActorKind::Agent
        } else {
            ActorKind::Human
        },
        owner: args.owner.clone(),
    };
    actor.validate()?;

    let filter_scene = args
        .scene
        .as_deref()
        .map(validate_scene_relative_path)
        .transpose()?;

    let client = CollabClient::new(&hub_url, ticket)?;
    let status = client.status()?;

    let config = CollabClientConfig {
        hub_url: client.hub_url().to_owned(),
        room_code: status.room_code.clone(),
        actor: actor.clone(),
        ticket_file: ticket_file.clone(),
    };
    let config_path = config.save_to_mirror(&mirror_root)?;

    let scenes_to_sync = select_scenes_to_sync(filter_scene.as_deref(), &status);
    let active_scene = filter_scene
        .clone()
        .or_else(|| status.entry_scene.clone())
        .or_else(|| scenes_to_sync.first().cloned());

    let presence_resp = client.update_presence(&PresenceUpdateRequest {
        actor: actor.clone(),
        active_scene: active_scene.clone(),
        intent: Some("Connected to collab session".to_owned()),
        leaving: false,
    })?;

    let mut cursor_seq = status.seq.max(presence_resp.seq);
    let mut synced_scenes = Vec::with_capacity(scenes_to_sync.len());
    for scene_path in &scenes_to_sync {
        let report = sync_snapshot_to_mirror(&client, &mirror_root, scene_path)?;
        cursor_seq = cursor_seq.max(report.seq);
        synced_scenes.push(report);
    }

    if args.once {
        return Ok(json!({
            "mode": "once",
            "hub_url": client.hub_url(),
            "room_code": status.room_code,
            "project": mirror_root,
            "config_path": config_path,
            "actor": actor,
            "seq": cursor_seq,
            "synced_scenes": synced_scenes,
        }));
    }

    let sync_event = json!({
        "event": "collab_join_ready",
        "hub_url": client.hub_url(),
        "room_code": status.room_code,
        "project": mirror_root,
        "seq": cursor_seq,
        "synced_scenes": synced_scenes.len(),
    });
    eprintln!(
        "{}",
        serde_json::to_string(&sync_event).map_err(crate::serialization_error)?
    );

    let mut events_applied = 0_u64;
    let mut last_presence = Instant::now();
    while !stop.load(Ordering::Acquire) {
        if last_presence.elapsed() >= PRESENCE_REFRESH_INTERVAL {
            let _ = client.update_presence(&PresenceUpdateRequest {
                actor: actor.clone(),
                active_scene: active_scene.clone(),
                intent: Some("Syncing collab mirror".to_owned()),
                leaving: false,
            });
            last_presence = Instant::now();
        }

        match client.events(cursor_seq, args.poll_ms) {
            Ok(batch) => {
                if batch.truncated {
                    if let Ok(fresh_status) = client.status() {
                        for scene_path in
                            select_scenes_to_sync(filter_scene.as_deref(), &fresh_status)
                        {
                            if let Ok(report) =
                                sync_snapshot_to_mirror(&client, &mirror_root, &scene_path)
                            {
                                cursor_seq = cursor_seq.max(report.seq);
                            }
                        }
                    }
                    cursor_seq = cursor_seq.max(batch.seq);
                } else {
                    for event in &batch.events {
                        if let Some(target_scene) = filter_scene.as_deref()
                            && let CollabEvent::SceneCommitted { path, .. } = event
                            && path != target_scene
                        {
                            continue;
                        }
                        if let Ok(report) = apply_event_to_mirror(&client, &mirror_root, event)
                            && (report.scene_written || !report.downloaded_assets.is_empty())
                        {
                            events_applied = events_applied.saturating_add(1);
                            let update = json!({
                                "event": "collab_mirror_updated",
                                "seq": report.seq,
                                "scene_path": report.scene_path,
                                "document_revision": report.document_revision,
                                "downloaded_assets": report.downloaded_assets,
                            });
                            if let Ok(line) = serde_json::to_string(&update) {
                                eprintln!("{line}");
                            }
                        }
                    }
                    cursor_seq = cursor_seq.max(batch.seq);
                }
            }
            Err(_) => {
                if !stop.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(500));
                }
            }
        }
    }

    let _ = client.update_presence(&PresenceUpdateRequest {
        actor: actor.clone(),
        active_scene,
        intent: None,
        leaving: true,
    });

    Ok(json!({
        "mode": "watch",
        "hub_url": client.hub_url(),
        "room_code": status.room_code,
        "project": mirror_root,
        "config_path": config_path,
        "actor": actor,
        "seq": cursor_seq,
        "events_applied": events_applied,
    }))
}

pub fn status(project: &Path) -> Result<Value, CliError> {
    let config = CollabClientConfig::load_from_mirror(project)?;
    let client = config.connect()?;
    let live = client.status()?;
    Ok(json!({
        "hub_url": config.hub_url,
        "actor": config.actor,
        "protocol_version": live.protocol_version,
        "room_code": live.room_code,
        "entry_scene": live.entry_scene,
        "seq": live.seq,
        "scenes": live.scenes,
        "presence": live.presence,
        "claims": live.claims,
        "asset_jobs": live.asset_jobs,
    }))
}

pub fn claim(project: &Path, input: CollabClaimInput) -> Result<Value, CliError> {
    let config = CollabClientConfig::load_from_mirror(project)?;
    let client = config.connect()?;
    let response = client.claim(&ClaimRequest {
        claim_id: None,
        actor: config.actor,
        scene_path: input.scene,
        entity_ids: input.entities,
        area_label: input.area,
        intent: input.intent,
        ttl_secs: input.ttl_secs,
    })?;
    serde_json::to_value(response).map_err(crate::serialization_error)
}

pub fn release(project: &Path, claim_id: &str) -> Result<Value, CliError> {
    let config = CollabClientConfig::load_from_mirror(project)?;
    let client = config.connect()?;
    let response = client.release_claim(&ReleaseClaimRequest {
        actor_id: config.actor.actor_id,
        claim_id: Some(claim_id.to_owned()),
        scene_path: None,
    })?;
    serde_json::to_value(response).map_err(crate::serialization_error)
}

pub fn apply_request(
    project: &Path,
    path: &str,
    request: ApplyRequest,
    summary: Option<String>,
) -> Result<Value, CliError> {
    let dry_run = request.params.dry_run;
    let config = CollabClientConfig::load_from_mirror(project)?;
    let client = config.connect()?;
    let response = client.apply(&ApplyCollabRequest {
        path: path.to_owned(),
        actor: config.actor,
        request,
        summary,
    })?;
    if !dry_run {
        let _ = sync_snapshot_to_mirror(&client, project, &response.path);
    }
    Ok(format_apply_receipt(&response))
}

pub fn asset_job(project: &Path, input: CollabAssetJobInput) -> Result<Value, CliError> {
    if input.status == PendingAssetStatus::Failed && (input.asset_file.is_some() || input.auto_swap)
    {
        return Err(CliError::new(
            "invalid_arguments",
            "Cannot combine --status failed with --asset-file or --auto-swap",
            json!({ "job_id": input.job_id }),
        ));
    }

    let normalized_scene = validate_scene_relative_path(&input.scene)?;
    let config = CollabClientConfig::load_from_mirror(project)?;
    let client = config.connect()?;

    let mut upload_receipt: Option<Value> = None;
    let mut resolved_sha256 = input.asset_sha256.clone();
    let mut effective_status = input.status;

    if let Some(asset_path) = &input.asset_file {
        let resolved_file =
            resolve_asset_source_file(project, asset_path, input.confine_asset_file_to_project)?;
        let meta = fs::symlink_metadata(&resolved_file)
            .map_err(|err| CliError::io(&resolved_file, err))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(CliError::new(
                "invalid_asset_file",
                "Asset file must be an ordinary non-symlink file",
                json!({ "path": resolved_file }),
            ));
        }
        let bytes = read_bounded(&resolved_file, MAX_ASSET_BYTES as u64)?;
        let sha256 = digest(&bytes);
        let uploaded = client.upload_asset(&sha256, &bytes, Some(&config.actor))?;
        upload_receipt = Some(serde_json::to_value(&uploaded).map_err(crate::serialization_error)?);
        resolved_sha256 = Some(sha256);
        effective_status = PendingAssetStatus::Ready;
    } else if input.auto_swap && resolved_sha256.is_none() {
        let existing = client.list_asset_jobs()?;
        if let Some(found) = existing.jobs.iter().find(|job| job.job_id == input.job_id) {
            resolved_sha256 = found.asset_sha256.clone();
        }
    }

    let placeholder_description = input
        .placeholder
        .clone()
        .unwrap_or_else(|| format!("Placeholder for {}", input.label));

    let hub_status = pending_status_to_hub(effective_status);
    let mut job_resp = client.upsert_asset_job(&UpsertAssetJobRequest {
        job_id: Some(input.job_id.clone()),
        actor_id: config.actor.actor_id.clone(),
        scene_path: normalized_scene.clone(),
        entity_id: input.entity.clone(),
        component: input.component.clone(),
        pointer: input.pointer.clone(),
        asset_kind: input.kind.clone(),
        label: input.label.clone(),
        placeholder_description: placeholder_description.clone(),
        status: hub_status,
        asset_sha256: resolved_sha256.clone(),
        error: input.error.clone(),
    })?;

    let mut swap_receipt: Option<Value> = None;
    if input.auto_swap {
        let pending_job = PendingAssetJob {
            job_id: job_resp.job.job_id.clone(),
            actor_id: job_resp.job.actor_id.clone(),
            scene_path: job_resp.job.scene_path.clone(),
            entity_id: job_resp.job.entity_id.clone(),
            component: job_resp.job.component.clone(),
            pointer: job_resp.job.pointer.clone(),
            asset_kind: job_resp.job.asset_kind.clone(),
            label: job_resp.job.label.clone(),
            placeholder_description: job_resp.job.placeholder_description.clone(),
            status: effective_status,
            asset_sha256: resolved_sha256.clone(),
            error: input.error.clone(),
            created_ms: job_resp.job.created_ms,
            updated_ms: job_resp.job.updated_ms,
        };

        let snapshot = client.snapshot(&normalized_scene)?;
        let current_expected = extract_current_pointer_value(
            &snapshot.scene_json,
            &input.entity,
            &input.component,
            &input.pointer,
        )?;
        let swap_op =
            build_asset_swap_operation(&snapshot.document_id, &pending_job, current_expected)?;

        let mut documents = BTreeMap::new();
        documents.insert(snapshot.document_id, snapshot.document_revision);
        let apply_req = ApplyRequest {
            protocol_version: "1.0".to_owned(),
            request_id: Uuid::new_v4().to_string(),
            method: "project.apply".to_owned(),
            params: ApplyParams {
                documents,
                validation_catalog: None,
                operations: vec![swap_op],
                dry_run: false,
            },
        };
        let applied = client.apply(&ApplyCollabRequest {
            path: normalized_scene.clone(),
            actor: config.actor.clone(),
            request: apply_req,
            summary: Some(format!(
                "Swap generated asset '{}' ({})",
                input.label, input.job_id
            )),
        })?;

        job_resp = client.upsert_asset_job(&UpsertAssetJobRequest {
            job_id: Some(job_resp.job.job_id.clone()),
            actor_id: config.actor.actor_id,
            scene_path: normalized_scene.clone(),
            entity_id: input.entity,
            component: input.component,
            pointer: input.pointer,
            asset_kind: input.kind,
            label: input.label,
            placeholder_description,
            status: AssetJobStatus::Applied,
            asset_sha256: resolved_sha256.clone(),
            error: None,
        })?;
        let _ = sync_snapshot_to_mirror(&client, project, &normalized_scene);
        swap_receipt = Some(format_apply_receipt(&applied));
    }

    let mut out = json!({
        "seq": job_resp.seq,
        "status": effective_status,
        "hub_status": job_resp.job.status,
        "job": job_resp.job,
    });
    if let Some(sha) = resolved_sha256 {
        out["asset_sha256"] = Value::String(sha);
    }
    if let Some(upload) = upload_receipt {
        out["upload"] = upload;
    }
    if let Some(swap) = swap_receipt {
        out["swap"] = swap;
    }
    Ok(out)
}

fn format_apply_receipt(response: &ApplyCollabResponse) -> Value {
    json!({
        "seq": response.seq,
        "path": response.path,
        "rebased": response.rebased,
        "rebased_from": response.rebased_from,
        "rebased_over_commits": response.rebased_over_commits,
        "before_revision": response.before_revision,
        "after_revision": response.after_revision,
        "scene_revision": response.scene_revision,
        "claim_warnings": response.warnings,
        "referenced_assets": response.referenced_assets,
        "receipt": response.receipt,
    })
}

fn pending_status_to_hub(status: PendingAssetStatus) -> AssetJobStatus {
    match status {
        PendingAssetStatus::Pending => AssetJobStatus::Queued,
        PendingAssetStatus::Generating => AssetJobStatus::Generating,
        PendingAssetStatus::Ready => AssetJobStatus::Uploaded,
        PendingAssetStatus::Failed => AssetJobStatus::Failed,
    }
}

fn extract_current_pointer_value(
    scene_json: &str,
    entity_id: &str,
    component: &str,
    pointer: &str,
) -> Result<Value, CliError> {
    let scene: Value = serde_json::from_str(scene_json).map_err(|error| {
        CliError::new(
            "invalid_scene",
            format!("Hub snapshot JSON is malformed: {error}"),
            json!({}),
        )
    })?;
    let entity = scene
        .get("entities")
        .and_then(|entities| entities.get(entity_id))
        .ok_or_else(|| {
            CliError::new(
                "entity_not_found",
                format!("Entity '{entity_id}' not found in scene snapshot"),
                json!({ "entity_id": entity_id }),
            )
        })?;
    let comp = entity
        .get("components")
        .and_then(|components| components.get(component))
        .ok_or_else(|| {
            CliError::new(
                "component_not_found",
                format!("Component '{component}' not found on entity '{entity_id}'"),
                json!({ "entity_id": entity_id, "component": component }),
            )
        })?;
    comp.pointer(pointer).cloned().ok_or_else(|| {
        CliError::new(
            "pointer_not_found",
            format!("Pointer '{pointer}' not found in component '{component}'"),
            json!({
                "entity_id": entity_id,
                "component": component,
                "pointer": pointer,
            }),
        )
    })
}

fn select_scenes_to_sync(
    filter_scene: Option<&str>,
    status: &engine_cli_network::collab::StatusResponse,
) -> Vec<String> {
    if let Some(scene) = filter_scene {
        return vec![scene.to_owned()];
    }
    if !status.scenes.is_empty() {
        return status.scenes.iter().map(|s| s.path.clone()).collect();
    }
    status.entry_scene.iter().cloned().collect()
}

fn resolve_or_create_host_ticket(
    project_root: &Path,
    explicit: Option<&Path>,
) -> Result<(PathBuf, CollabTicket), CliError> {
    if let Some(path) = explicit {
        let abs = absolutize_path(path)?;
        match fs::symlink_metadata(&abs) {
            Ok(_) => {
                let ticket = CollabTicket::from_file(&abs)?;
                return Ok((abs, ticket));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if let Some(parent) = abs.parent() {
                    ensure_ordinary_dir_chain(parent)?;
                }
                let ticket = CollabTicket::generate();
                write_ticket_restrictive(&ticket, &abs)?;
                return Ok((abs, ticket));
            }
            Err(error) => return Err(CliError::io(&abs, error)),
        }
    }

    let engine_dir = project_root.join(".engine");
    ensure_ordinary_dir(&engine_dir)?;
    let ticket_path = project_root.join(DEFAULT_TICKET_RELATIVE_PATH);
    let ticket = CollabTicket::generate();
    write_ticket_restrictive(&ticket, &ticket_path)?;
    Ok((ticket_path, ticket))
}

fn write_ticket_restrictive(ticket: &CollabTicket, path: &Path) -> Result<(), CliError> {
    ticket.write_to_file(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|error| CliError::io(path, error))?;
    }
    Ok(())
}

fn local_connect_url(addr: SocketAddr) -> String {
    match addr {
        SocketAddr::V4(v4) if v4.ip().is_unspecified() => {
            format!("http://{}:{}", IpAddr::V4(Ipv4Addr::LOCALHOST), v4.port())
        }
        SocketAddr::V4(v4) => format!("http://{}:{}", v4.ip(), v4.port()),
        SocketAddr::V6(v6) if v6.ip().is_unspecified() => {
            format!("http://[{}]:{}", IpAddr::V6(Ipv6Addr::LOCALHOST), v6.port())
        }
        SocketAddr::V6(v6) => format!("http://[{}]:{}", v6.ip(), v6.port()),
    }
}

fn canonical_existing_dir(dir: &Path) -> Result<PathBuf, CliError> {
    let meta = fs::symlink_metadata(dir).map_err(|error| CliError::io(dir, error))?;
    if !meta.is_dir() {
        return Err(CliError::new(
            "invalid_project_root",
            "Project root must be an existing directory",
            json!({ "path": dir }),
        ));
    }
    fs::canonicalize(dir).map_err(|error| CliError::io(dir, error))
}

fn ensure_mirror_directory(dir: &Path) -> Result<PathBuf, CliError> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => Err(CliError::new(
            "invalid_mirror_directory",
            "Mirror project path must be an ordinary non-symlink directory",
            json!({ "path": dir }),
        )),
        Ok(_) => fs::canonicalize(dir).map_err(|error| CliError::io(dir, error)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(dir).map_err(|err| CliError::io(dir, err))?;
            fs::canonicalize(dir).map_err(|err| CliError::io(dir, err))
        }
        Err(error) => Err(CliError::io(dir, error)),
    }
}

fn ensure_ordinary_dir(dir: &Path) -> Result<(), CliError> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => Err(CliError::new(
            "invalid_directory",
            "Refusing to use symlink or non-directory path",
            json!({ "path": dir }),
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(dir).map_err(|err| CliError::io(dir, err))
        }
        Err(error) => Err(CliError::io(dir, error)),
    }
}

fn ensure_ordinary_dir_chain(dir: &Path) -> Result<(), CliError> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => Err(CliError::new(
            "invalid_directory",
            "Refusing to use symlink or non-directory path",
            json!({ "path": dir }),
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(dir).map_err(|err| CliError::io(dir, err))
        }
        Err(error) => Err(CliError::io(dir, error)),
    }
}

fn absolutize_path(path: &Path) -> Result<PathBuf, CliError> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    let cwd = std::env::current_dir().map_err(|error| CliError::io(Path::new("."), error))?;
    Ok(cwd.join(path))
}

fn resolve_existing_file_path(path: &Path) -> Result<PathBuf, CliError> {
    let abs = absolutize_path(path)?;
    let meta = fs::symlink_metadata(&abs).map_err(|error| CliError::io(&abs, error))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(CliError::new(
            "invalid_collab_ticket_file",
            "Collab ticket file must be a regular non-symlink file",
            json!({ "path": abs }),
        ));
    }
    fs::canonicalize(&abs).map_err(|error| CliError::io(&abs, error))
}

fn resolve_asset_source_file(
    project: &Path,
    asset_path: &Path,
    confine_to_project: bool,
) -> Result<PathBuf, CliError> {
    if confine_to_project {
        let rel = asset_path.to_str().ok_or_else(|| {
            CliError::new(
                "invalid_asset_file",
                "Asset file path must be valid UTF-8",
                json!({}),
            )
        })?;
        return confined_path(project, rel, false);
    }
    if asset_path.exists() {
        return Ok(asset_path.to_path_buf());
    }
    if asset_path.is_relative() {
        let candidate = project.join(asset_path);
        if candidate.exists() {
            return Ok(candidate);
        }
    }
    Ok(asset_path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Command, execute};
    use clap::Parser;
    use engine_cli_sim::store::AuthoringOperation;

    fn write_two_entity_scene(
        project_root: &Path,
        rel_path: &str,
        scene_id: &str,
        entity_a: &str,
        entity_b: &str,
        placeholder_sha: &str,
    ) {
        let scene = json!({
            "schema_version": 1,
            "id": scene_id,
            "label": "Collab CLI Scene",
            "entities": {
                entity_a: {
                    "label": "Hero",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [0.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        "engine.sprite@1": {
                            "texture": placeholder_sha,
                            "orientation": "xy"
                        }
                    }
                },
                entity_b: {
                    "label": "Tower",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [10.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        }
                    }
                }
            }
        });
        let full = project_root.join(rel_path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(&full, serde_json::to_vec_pretty(&scene).unwrap()).unwrap();
    }

    #[test]
    fn cli_parses_all_collab_subcommands() {
        let host = Cli::try_parse_from([
            "kiln",
            "collab",
            "host",
            "--project",
            "proj",
            "--bind",
            "127.0.0.1:0",
            "--room-code",
            "alpha",
            "--actor",
            "alex",
            "--agent",
            "--entry-scene",
            "scenes/main.scene.json",
        ])
        .unwrap();
        assert!(matches!(
            host.command,
            Command::Collab(ref args) if matches!(args.command, CollabCommand::Host(_))
        ));

        let join = Cli::try_parse_from([
            "kiln",
            "collab",
            "join",
            "--url",
            "http://127.0.0.1:9999",
            "--ticket-file",
            "collab.ticket",
            "--project",
            "mirror",
            "--actor",
            "sam-agent",
            "--agent",
            "--owner",
            "sam",
            "--once",
            "--poll-ms",
            "5000",
        ])
        .unwrap();
        assert!(matches!(
            join.command,
            Command::Collab(ref args) if matches!(args.command, CollabCommand::Join(_))
        ));

        let status =
            Cli::try_parse_from(["kiln", "collab", "status", "--project", "mirror"]).unwrap();
        assert!(matches!(
            status.command,
            Command::Collab(ref args) if matches!(args.command, CollabCommand::Status(_))
        ));

        let claim = Cli::try_parse_from([
            "kiln",
            "collab",
            "claim",
            "--project",
            "mirror",
            "--scene",
            "scenes/main.scene.json",
            "--entities",
            "e1,e2",
            "--intent",
            "Editing arena",
            "--area",
            "North",
            "--ttl-secs",
            "90",
        ])
        .unwrap();
        match claim.command {
            Command::Collab(args) => match args.command {
                CollabCommand::Claim(c) => {
                    assert_eq!(c.entities, vec!["e1", "e2"]);
                    assert_eq!(c.ttl_secs, 90);
                    assert_eq!(c.area.as_deref(), Some("North"));
                }
                other => panic!("expected claim, got {other:?}"),
            },
            other => panic!("expected collab, got {other:?}"),
        }

        let release = Cli::try_parse_from([
            "kiln",
            "collab",
            "release",
            "--project",
            "mirror",
            "--claim-id",
            "claim-1",
        ])
        .unwrap();
        assert!(matches!(
            release.command,
            Command::Collab(ref args) if matches!(args.command, CollabCommand::Release(_))
        ));

        let apply = Cli::try_parse_from([
            "kiln",
            "collab",
            "apply",
            "--project",
            "mirror",
            "--path",
            "scenes/main.scene.json",
            "--request",
            "edit.json",
            "--summary",
            "Move tower",
        ])
        .unwrap();
        assert!(matches!(
            apply.command,
            Command::Collab(ref args) if matches!(args.command, CollabCommand::Apply(_))
        ));

        let job = Cli::try_parse_from([
            "kiln",
            "collab",
            "asset-job",
            "--project",
            "mirror",
            "--job-id",
            "job-1",
            "--scene",
            "scenes/main.scene.json",
            "--entity",
            "e1",
            "--component",
            "engine.sprite@1",
            "--pointer",
            "/texture",
            "--kind",
            "texture",
            "--label",
            "Hero Sprite",
            "--status",
            "ready",
            "--asset-file",
            "hero.png",
            "--auto-swap",
        ])
        .unwrap();
        assert!(matches!(
            job.command,
            Command::Collab(ref args) if matches!(args.command, CollabCommand::AssetJob(_))
        ));
    }

    #[test]
    fn host_config_and_ready_event_never_leak_secret_without_print_ticket() {
        let dir = tempfile::tempdir().unwrap();
        let scene_id = Uuid::new_v4().to_string();
        let entity_a = Uuid::new_v4().to_string();
        let entity_b = Uuid::new_v4().to_string();
        let placeholder_sha = digest(b"placeholder-tex");
        fs::create_dir_all(dir.path().join("assets")).unwrap();
        fs::write(
            dir.path().join("assets").join(&placeholder_sha),
            b"placeholder-tex",
        )
        .unwrap();
        write_two_entity_scene(
            dir.path(),
            "scenes/main.scene.json",
            &scene_id,
            &entity_a,
            &entity_b,
            &placeholder_sha,
        );

        let started = start_host(&CollabHostArgs {
            project: dir.path().to_path_buf(),
            bind: "127.0.0.1:0".to_owned(),
            room_code: Some("secret-check".to_owned()),
            ticket_file: None,
            actor: "alex-host".to_owned(),
            agent: true,
            allow_lan: false,
            entry_scene: Some("scenes/main.scene.json".to_owned()),
            print_ticket: false,
            relay: None,
            relay_workers: DEFAULT_RELAY_BRIDGE_WORKERS,
        })
        .unwrap();

        let raw_ticket = fs::read_to_string(&started.ticket_file)
            .unwrap()
            .trim()
            .to_owned();
        assert_eq!(raw_ticket.len(), 64);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&started.ticket_file)
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "ticket file must be 0600 on Unix");
        }

        // Neither collab-client.json nor collab_host_ready may contain the raw secret.
        let cfg_text = fs::read_to_string(&started.config_path).unwrap();
        assert!(!cfg_text.contains(&raw_ticket));
        let ready_text = serde_json::to_string(&started.ready_event).unwrap();
        assert!(!ready_text.contains(&raw_ticket));
        assert_eq!(started.ready_event["event"], "collab_host_ready");
        assert!(started.ready_event.get("ticket").is_none());

        // Host machine can call `kiln collab status` immediately using persisted config.
        let status_json = status(dir.path()).unwrap();
        let status_text = serde_json::to_string(&status_json).unwrap();
        assert!(!status_text.contains(&raw_ticket));
        assert_eq!(status_json["room_code"], "secret-check");
        assert_eq!(status_json["scenes"].as_array().unwrap().len(), 1);

        started.server.shutdown();
    }

    #[test]
    fn end_to_end_two_agent_join_claim_rebase_apply_and_asset_auto_swap() {
        let host_dir = tempfile::tempdir().unwrap();
        let mirror_parent = tempfile::tempdir().unwrap();
        let mirror_dir = mirror_parent.path().join("sam-mirror");
        let work_dir = tempfile::tempdir().unwrap();

        let scene_id = Uuid::new_v4().to_string();
        let entity_a = Uuid::new_v4().to_string();
        let entity_b = Uuid::new_v4().to_string();
        let placeholder_bytes = b"placeholder-sprite-v1";
        let placeholder_sha = digest(placeholder_bytes);
        fs::create_dir_all(host_dir.path().join("assets")).unwrap();
        fs::write(
            host_dir.path().join("assets").join(&placeholder_sha),
            placeholder_bytes,
        )
        .unwrap();
        write_two_entity_scene(
            host_dir.path(),
            "scenes/main.scene.json",
            &scene_id,
            &entity_a,
            &entity_b,
            &placeholder_sha,
        );

        let started = start_host(&CollabHostArgs {
            project: host_dir.path().to_path_buf(),
            bind: "127.0.0.1:0".to_owned(),
            room_code: Some("e2e-room".to_owned()),
            ticket_file: None,
            actor: "alex-agent".to_owned(),
            agent: true,
            allow_lan: false,
            entry_scene: Some("scenes/main.scene.json".to_owned()),
            print_ticket: false,
            relay: None,
            relay_workers: DEFAULT_RELAY_BRIDGE_WORKERS,
        })
        .unwrap();

        let raw_ticket = fs::read_to_string(&started.ticket_file)
            .unwrap()
            .trim()
            .to_owned();

        // 1. Sam joins via `kiln collab join --once` (creates mirror dir + syncs scene & asset).
        let join_cli = Cli::try_parse_from([
            "kiln",
            "collab",
            "join",
            "--url",
            &started.url,
            "--ticket-file",
            started.ticket_file.to_str().unwrap(),
            "--project",
            mirror_dir.to_str().unwrap(),
            "--actor",
            "sam-agent",
            "--agent",
            "--owner",
            "sam",
            "--once",
        ])
        .unwrap();
        let join_out = execute(join_cli).unwrap();
        assert_eq!(join_out["mode"], "once");
        assert_eq!(join_out["room_code"], "e2e-room");
        assert!(
            !serde_json::to_string(&join_out)
                .unwrap()
                .contains(&raw_ticket)
        );
        assert!(mirror_dir.join("scenes/main.scene.json").is_file());
        assert_eq!(
            fs::read(mirror_dir.join("assets").join(&placeholder_sha)).unwrap(),
            placeholder_bytes
        );

        // Mirror client config never contains raw secret bytes.
        let mirror_cfg_text =
            fs::read_to_string(mirror_dir.join(".engine/collab-client.json")).unwrap();
        assert!(!mirror_cfg_text.contains(&raw_ticket));

        // Base revision R1 shared by both Alex (host) and Sam (mirror).
        let r1 = digest(&fs::read(host_dir.path().join("scenes/main.scene.json")).unwrap());
        assert_eq!(
            digest(&fs::read(mirror_dir.join("scenes/main.scene.json")).unwrap()),
            r1
        );

        // 2. Alex claims Entity A via `kiln collab claim`.
        let claim_cli = Cli::try_parse_from([
            "kiln",
            "collab",
            "claim",
            "--project",
            host_dir.path().to_str().unwrap(),
            "--scene",
            "scenes/main.scene.json",
            "--entities",
            &entity_a,
            "--intent",
            "Tuning hero movement",
            "--area",
            "Spawn",
            "--ttl-secs",
            "120",
        ])
        .unwrap();
        let claim_out = execute(claim_cli).unwrap();
        let claim_id = claim_out["claim"]["claim_id"].as_str().unwrap().to_owned();
        assert!(claim_out["warnings"].as_array().unwrap().is_empty());

        // 3. Alex commits an edit to Entity A anchored at R1 (R1 -> R2).
        let alex_req_path = work_dir.path().join("alex-edit.json");
        let alex_req = json!({
            "protocol_version": "1.0",
            "request_id": Uuid::new_v4().to_string(),
            "method": "project.apply",
            "params": {
                "documents": { scene_id.clone(): r1.clone() },
                "operations": [{
                    "op": "component.set",
                    "document_id": scene_id.clone(),
                    "entity_id": entity_a.clone(),
                    "component": "engine.transform3d@1",
                    "pointer": "/translation/0",
                    "expected": 0.0,
                    "value": 4.5
                }],
                "dry_run": false
            }
        });
        fs::write(
            &alex_req_path,
            serde_json::to_vec_pretty(&alex_req).unwrap(),
        )
        .unwrap();
        let alex_apply_cli = Cli::try_parse_from([
            "kiln",
            "collab",
            "apply",
            "--project",
            host_dir.path().to_str().unwrap(),
            "--path",
            "scenes/main.scene.json",
            "--request",
            alex_req_path.to_str().unwrap(),
            "--summary",
            "Move Hero",
        ])
        .unwrap();
        let alex_apply_out = execute(alex_apply_cli).unwrap();
        assert_eq!(alex_apply_out["rebased"], false);
        let r2 = alex_apply_out["after_revision"]
            .as_str()
            .unwrap()
            .to_owned();

        // 4. Sam submits an edit to Entity B still anchored at stale R1 -> auto-rebased onto R2 -> R3!
        let sam_req_path = work_dir.path().join("sam-edit.json");
        let sam_req = json!({
            "protocol_version": "1.0",
            "request_id": Uuid::new_v4().to_string(),
            "method": "project.apply",
            "params": {
                "documents": { scene_id.clone(): r1 },
                "operations": [{
                    "op": "component.set",
                    "document_id": scene_id.clone(),
                    "entity_id": entity_b.clone(),
                    "component": "engine.transform3d@1",
                    "pointer": "/translation/0",
                    "expected": 10.0,
                    "value": 25.0
                }],
                "dry_run": false
            }
        });
        fs::write(&sam_req_path, serde_json::to_vec_pretty(&sam_req).unwrap()).unwrap();
        let sam_apply_cli = Cli::try_parse_from([
            "kiln",
            "collab",
            "apply",
            "--project",
            mirror_dir.to_str().unwrap(),
            "--path",
            "scenes/main.scene.json",
            "--request",
            sam_req_path.to_str().unwrap(),
            "--summary",
            "Move Tower",
        ])
        .unwrap();
        let sam_apply_out = execute(sam_apply_cli).unwrap();
        assert_eq!(sam_apply_out["rebased"], true);
        assert_eq!(sam_apply_out["before_revision"], r2);
        assert_eq!(sam_apply_out["rebased_over_commits"], 1);
        assert!(
            sam_apply_out["claim_warnings"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        // 5. Sam uploads generated sprite via `kiln collab asset-job --asset-file ... --auto-swap`!
        let generated_bytes = b"final-hd-hero-sprite-png-bytes";
        let generated_sha = digest(generated_bytes);
        let generated_file = work_dir.path().join("hero-hd.png");
        fs::write(&generated_file, generated_bytes).unwrap();

        let job_cli = Cli::try_parse_from([
            "kiln",
            "collab",
            "asset-job",
            "--project",
            mirror_dir.to_str().unwrap(),
            "--job-id",
            "job-hero-hd",
            "--scene",
            "scenes/main.scene.json",
            "--entity",
            &entity_a,
            "--component",
            "engine.sprite@1",
            "--pointer",
            "/texture",
            "--kind",
            "texture",
            "--label",
            "Hero HD Sprite",
            "--status",
            "ready",
            "--placeholder",
            "Low-res blue square",
            "--asset-file",
            generated_file.to_str().unwrap(),
            "--auto-swap",
        ])
        .unwrap();
        let job_out = execute(job_cli).unwrap();
        assert_eq!(job_out["status"], "ready");
        assert_eq!(job_out["hub_status"], "applied");
        assert_eq!(job_out["asset_sha256"], generated_sha);
        assert_eq!(job_out["upload"]["sha256"], generated_sha);
        assert!(job_out["swap"]["after_revision"].is_string());
        // Alex still holds a soft claim on Entity A, so swap reports advisory claim_warning!
        assert_eq!(
            job_out["swap"]["claim_warnings"][0]["holder_actor_id"],
            "alex-agent"
        );

        // Verify host disk has: Alex's transform edit + Sam's rebased edit + Sam's swapped texture + asset blob!
        let host_scene: Value = serde_json::from_slice(
            &fs::read(host_dir.path().join("scenes/main.scene.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            host_scene["entities"][&entity_a]["components"]["engine.transform3d@1"]["translation"]
                [0],
            json!(4.5)
        );
        assert_eq!(
            host_scene["entities"][&entity_b]["components"]["engine.transform3d@1"]["translation"]
                [0],
            json!(25.0)
        );
        assert_eq!(
            host_scene["entities"][&entity_a]["components"]["engine.sprite@1"]["texture"],
            json!(generated_sha)
        );
        assert_eq!(
            fs::read(host_dir.path().join("assets").join(&generated_sha)).unwrap(),
            generated_bytes
        );

        // 6. Alex releases claim via `kiln collab release`.
        let release_cli = Cli::try_parse_from([
            "kiln",
            "collab",
            "release",
            "--project",
            host_dir.path().to_str().unwrap(),
            "--claim-id",
            &claim_id,
        ])
        .unwrap();
        let release_out = execute(release_cli).unwrap();
        assert_eq!(release_out["released_claim_ids"], json!([claim_id]));

        // 7. Live status reflects both actors, zero claims, and the applied asset job.
        let status_cli = Cli::try_parse_from([
            "kiln",
            "collab",
            "status",
            "--project",
            mirror_dir.to_str().unwrap(),
        ])
        .unwrap();
        let status_out = execute(status_cli).unwrap();
        assert_eq!(status_out["presence"].as_array().unwrap().len(), 2);
        assert!(status_out["claims"].as_array().unwrap().is_empty());
        assert_eq!(status_out["asset_jobs"].as_array().unwrap().len(), 1);
        assert_eq!(status_out["asset_jobs"][0]["job_id"], "job-hero-hd");
        assert_eq!(status_out["asset_jobs"][0]["status"], "applied");

        // Verify `AuthoringOperation` import stays exercised in test module if needed.
        let _ = std::mem::size_of::<AuthoringOperation>();

        started.server.shutdown();
    }

    #[test]
    fn cli_parses_relay_flags_and_validates_bind_and_join_args() {
        let relay_cli = Cli::try_parse_from([
            "kiln",
            "collab",
            "relay",
            "--bind",
            "127.0.0.1:0",
            "--allow-lan",
        ])
        .unwrap();
        match relay_cli.command {
            Command::Collab(args) => match args.command {
                CollabCommand::Relay(r) => {
                    assert_eq!(r.bind, "127.0.0.1:0");
                    assert!(r.allow_lan);
                }
                other => panic!("expected relay, got {other:?}"),
            },
            other => panic!("expected collab, got {other:?}"),
        }

        // Non-loopback relay bind without --allow-lan fails closed.
        let err = start_relay(&CollabRelayArgs {
            bind: "0.0.0.0:7790".to_owned(),
            allow_lan: false,
        })
        .err()
        .expect("non-loopback without --allow-lan must fail");
        assert_eq!(err.code, "invalid_bind_address");

        let host_cli = Cli::try_parse_from([
            "kiln",
            "collab",
            "host",
            "--project",
            "proj",
            "--relay",
            "https://relay.example.workers.dev",
            "--room-code",
            "SKY-ROOM-1",
            "--relay-workers",
            "6",
        ])
        .unwrap();
        match host_cli.command {
            Command::Collab(args) => match args.command {
                CollabCommand::Host(h) => {
                    assert_eq!(
                        h.relay.as_deref(),
                        Some("https://relay.example.workers.dev")
                    );
                    assert_eq!(h.room_code.as_deref(), Some("SKY-ROOM-1"));
                    assert_eq!(h.relay_workers, 6);
                }
                other => panic!("expected host, got {other:?}"),
            },
            other => panic!("expected collab, got {other:?}"),
        }

        let join_relay_cli = Cli::try_parse_from([
            "kiln",
            "collab",
            "join",
            "--relay",
            "https://relay.example.workers.dev",
            "--room-code",
            "SKY-ROOM-1",
            "--ticket-file",
            "collab.ticket",
            "--project",
            "mirror",
            "--actor",
            "sam",
        ])
        .unwrap();
        match join_relay_cli.command {
            Command::Collab(args) => match args.command {
                CollabCommand::Join(j) => {
                    assert_eq!(j.url, None);
                    assert_eq!(
                        j.relay.as_deref(),
                        Some("https://relay.example.workers.dev")
                    );
                    assert_eq!(j.room_code.as_deref(), Some("SKY-ROOM-1"));
                    assert_eq!(
                        resolve_join_hub_url(&j).unwrap(),
                        "https://relay.example.workers.dev/r/SKY-ROOM-1"
                    );
                }
                other => panic!("expected join, got {other:?}"),
            },
            other => panic!("expected collab, got {other:?}"),
        }

        // Neither --url nor --relay fails closed in resolve_join_hub_url.
        let missing_cli = Cli::try_parse_from([
            "kiln",
            "collab",
            "join",
            "--ticket-file",
            "collab.ticket",
            "--project",
            "mirror",
            "--actor",
            "sam",
        ])
        .unwrap();
        assert_eq!(execute(missing_cli).unwrap_err().code, "invalid_arguments");
    }

    #[test]
    fn end_to_end_cli_collab_through_room_code_relay() {
        let relay = start_relay(&CollabRelayArgs {
            bind: "127.0.0.1:0".to_owned(),
            allow_lan: false,
        })
        .unwrap();
        assert_eq!(relay.ready_event["event"], "collab_relay_ready");

        let host_dir = tempfile::tempdir().unwrap();
        let mirror_parent = tempfile::tempdir().unwrap();
        let mirror_dir = mirror_parent.path().join("sam-mirror");

        let scene_id = Uuid::new_v4().to_string();
        let entity_a = Uuid::new_v4().to_string();
        let entity_b = Uuid::new_v4().to_string();
        let placeholder_bytes = b"relay-placeholder-texture";
        let placeholder_sha = digest(placeholder_bytes);
        fs::create_dir_all(host_dir.path().join("assets")).unwrap();
        fs::write(
            host_dir.path().join("assets").join(&placeholder_sha),
            placeholder_bytes,
        )
        .unwrap();
        write_two_entity_scene(
            host_dir.path(),
            "scenes/main.scene.json",
            &scene_id,
            &entity_a,
            &entity_b,
            &placeholder_sha,
        );

        let started = start_host(&CollabHostArgs {
            project: host_dir.path().to_path_buf(),
            bind: "127.0.0.1:0".to_owned(),
            room_code: Some("RELAY-CLI-01".to_owned()),
            ticket_file: None,
            actor: "alex-host".to_owned(),
            agent: false,
            allow_lan: false,
            entry_scene: Some("scenes/main.scene.json".to_owned()),
            print_ticket: false,
            relay: Some(relay.url.clone()),
            relay_workers: 2,
        })
        .unwrap();
        assert_eq!(started.ready_event["relay_url"], relay.url);
        assert_eq!(
            started.ready_event["join_url"],
            format!("{}/r/RELAY-CLI-01", relay.url)
        );
        assert!(
            started.ready_event["join_hint"]
                .as_str()
                .unwrap()
                .contains("--relay")
        );

        // Join through the relay via `--relay` + `--room-code` (no direct host URL!).
        let join_cli = Cli::try_parse_from([
            "kiln",
            "collab",
            "join",
            "--relay",
            &relay.url,
            "--room-code",
            "RELAY-CLI-01",
            "--ticket-file",
            started.ticket_file.to_str().unwrap(),
            "--project",
            mirror_dir.to_str().unwrap(),
            "--actor",
            "sam-agent",
            "--agent",
            "--once",
        ])
        .unwrap();
        let join_out = execute(join_cli).unwrap();
        assert_eq!(join_out["mode"], "once");
        assert_eq!(join_out["room_code"], "RELAY-CLI-01");
        assert_eq!(join_out["hub_url"], format!("{}/r/RELAY-CLI-01", relay.url));
        assert_eq!(
            fs::read(mirror_dir.join("assets").join(&placeholder_sha)).unwrap(),
            placeholder_bytes
        );

        // Status & claim work through the persisted relay hub_url in `.engine/collab-client.json`.
        let status_cli = Cli::try_parse_from([
            "kiln",
            "collab",
            "status",
            "--project",
            mirror_dir.to_str().unwrap(),
        ])
        .unwrap();
        let status_out = execute(status_cli).unwrap();
        assert_eq!(status_out["room_code"], "RELAY-CLI-01");
        assert_eq!(status_out["presence"].as_array().unwrap().len(), 2);

        let claim_cli = Cli::try_parse_from([
            "kiln",
            "collab",
            "claim",
            "--project",
            mirror_dir.to_str().unwrap(),
            "--scene",
            "scenes/main.scene.json",
            "--entities",
            &entity_b,
            "--intent",
            "Relayed tower tuning",
        ])
        .unwrap();
        let claim_out = execute(claim_cli).unwrap();
        assert!(claim_out["claim"]["claim_id"].is_string());

        if let Some(bridge) = started.relay_bridge {
            bridge.shutdown();
        }
        started.server.shutdown();
        relay.server.shutdown();
    }
}
