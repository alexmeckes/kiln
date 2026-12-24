//! One-command live co-op jam launchers (`kiln collab jam` / `kiln collab play`)
//! and deterministic per-peer co-op ticket derivation.
//!
//! Host and friend share only a single `.engine/collab.ticket` file out-of-band.
//! Per-peer co-op tickets are deterministically derived via:
//! `sha256("kiln-coop-jam-v1:" + collab_ticket + ":" + peer_name)`
//! producing a 64-character lowercase hex string (`32..=256` printable ASCII)
//! persisted with `0600` permissions on Unix and never echoed to logs, events,
//! or `.engine/collab-client.json`.

use super::{
    CollabHostArgs, PRESENCE_REFRESH_INTERVAL, StartedCollabHost, canonical_existing_dir,
    ensure_mirror_directory, ensure_ordinary_dir, resolve_existing_file_path,
    select_scenes_to_sync, start_host,
};
use crate::CliError;
use crate::network_native::{NativeCoopJoinSpec, RedactedTicket, validate_peer_id};
use crate::project::Project;
use engine_cli_core::{MAX_DOCUMENT_BYTES, digest, is_scene_path, read_bounded, relative_string};
use engine_cli_network::collab::{
    ActorIdentity, ActorKind, CollabClient, CollabClientConfig, CollabEvent, CollabTicket,
    DEFAULT_RELAY_BRIDGE_WORKERS, PresenceUpdateRequest, apply_event_to_mirror,
    collab_relay_join_url, sync_snapshot_to_mirror, validate_scene_relative_path,
};
use engine_runtime::Simulation;
use engine_runtime::network::transport::{NativeNetworkHost, NativeTransportConfig};
use engine_runtime::network::{MAX_PEERS, NetworkServer};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use uuid::Uuid;

const COOP_TICKET_DERIVATION_DOMAIN: &str = "kiln-coop-jam-v1:";
const DEFAULT_HOT_RELOAD_POLL_MS: u64 = 250;
const MIN_HOT_RELOAD_POLL_MS: u64 = 1;
const MAX_HOT_RELOAD_POLL_MS: u64 = 60_000;
const MAX_SCENE_DISCOVERY_DEPTH: usize = 8;
const COOP_TICKETS_JSON_NAME: &str = "coop-tickets.json";
const MAX_PLAY_MIRROR_POLL_MS: u64 = 2_000;

/// Arguments for `kiln collab jam` (host 1-command co-op + collaborative editing launcher).
#[derive(Debug, clap::Args)]
pub struct CollabJamArgs {
    /// Host project directory (default `.`).
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
    /// Relative scene path to host (defaults to `engine.toml`'s `entry_scene` or first discovered scene).
    #[arg(long)]
    pub scene: Option<String>,
    /// Collab HTTP hub bind address (`IP:PORT`). Non-loopback binds require `--allow-lan`.
    #[arg(long, default_value = "127.0.0.1:0")]
    pub bind: String,
    /// Authoritative native TCP co-op bind address (`IP:PORT`). Non-loopback binds require `--allow-lan`.
    #[arg(long, default_value = "127.0.0.1:0")]
    pub coop_bind: String,
    /// Optional internet room-code relay base URL (`kiln collab relay` or Cloudflare Worker URL).
    #[arg(long)]
    pub relay: Option<String>,
    /// Number of concurrent outbound relay puller workers (`1..=8`, default `4`).
    #[arg(long, default_value_t = DEFAULT_RELAY_BRIDGE_WORKERS)]
    pub relay_workers: usize,
    /// Optional room code (auto-generated if omitted).
    #[arg(long)]
    pub room_code: Option<String>,
    /// Host peer/actor name (`1..=32` ASCII alphanumeric, '_' or '-').
    #[arg(long, default_value = "host")]
    pub actor: String,
    /// Comma-separated allowed guest peer names (default `guest`, e.g. `--guests sam,kai`).
    #[arg(long, value_delimiter = ',', default_values_t = [String::from("guest")])]
    pub guests: Vec<String>,
    /// Allow non-loopback binds for both collab hub and authoritative TCP co-op listener.
    #[arg(long)]
    pub allow_lan: bool,
    /// Host scene hot-reload polling interval in milliseconds (`1..=60000`, default `250`).
    #[arg(long, default_value_t = DEFAULT_HOT_RELOAD_POLL_MS)]
    pub hot_reload_poll_ms: u64,
    /// Headless mode: start collab hub + optional relay + co-op server without launching `kiln play`.
    #[arg(long)]
    pub no_play: bool,
}

/// Arguments for `kiln collab play` (guest 1-command mirror sync + co-op launcher).
#[derive(Debug, clap::Args)]
pub struct CollabPlayArgs {
    /// Direct collab hub URL (e.g. `http://192.168.1.42:4190`). Mutually exclusive with `--relay`.
    #[arg(long, conflicts_with = "relay")]
    pub url: Option<String>,
    /// Internet room-code relay base URL. Mutually exclusive with `--url`; requires `--room-code`.
    #[arg(long, conflicts_with = "url", requires = "room_code")]
    pub relay: Option<String>,
    /// Room code registered on `--relay`.
    #[arg(long, requires = "relay")]
    pub room_code: Option<String>,
    /// Authoritative native TCP co-op host address (`IP:PORT`).
    #[arg(long)]
    pub coop_join: String,
    /// Shared `.engine/collab.ticket` file obtained out-of-band from the host.
    #[arg(long)]
    pub ticket_file: PathBuf,
    /// Local mirror project directory.
    #[arg(long)]
    pub project: PathBuf,
    /// Peer/actor name (`1..=32` ASCII alphanumeric, '_' or '-', e.g. `guest` or `sam`).
    #[arg(long)]
    pub actor: String,
    /// Optional relative scene path (defaults to hub's `entry_scene`).
    #[arg(long)]
    pub scene: Option<String>,
    /// Collab long-poll interval in milliseconds (default `15000`).
    #[arg(long, default_value_t = 15_000)]
    pub poll_ms: u64,
    /// Run mirror sync and emit `collab_play_ready` without opening a native window.
    #[arg(long)]
    pub no_play: bool,
    /// Sync once, write derived `0600` co-op ticket file, and exit with JSON receipt.
    #[arg(long)]
    pub once: bool,
}

/// Running collaborative co-op jam session returned by [`start_jam`].
pub struct StartedCollabJam {
    pub host: StartedCollabHost,
    pub coop_addr: SocketAddr,
    pub local_coop_addr: SocketAddr,
    pub scene: String,
    pub scene_path: PathBuf,
    pub peers: Vec<String>,
    pub coop_tickets_file: PathBuf,
    pub host_coop_ticket_file: PathBuf,
    pub join_command: String,
    pub ready_event: Value,
    coop_stop: Arc<AtomicBool>,
    coop_thread: Option<JoinHandle<Result<(), String>>>,
}

impl StartedCollabJam {
    /// Stop the authoritative TCP co-op server, optional relay bridge, and collab hub cleanly.
    pub fn shutdown(mut self) {
        self.coop_stop.store(true, Ordering::Release);
        if let Some(handle) = self.coop_thread.take() {
            let _ = handle.join();
        }
        if let Some(bridge) = self.host.relay_bridge.take() {
            bridge.shutdown();
        }
        self.host.server.shutdown();
    }

    fn coop_thread_finished(&self) -> bool {
        self.coop_thread
            .as_ref()
            .is_some_and(JoinHandle::is_finished)
    }
}

/// Deterministically derive a peer-specific 64-character hex co-op ticket from the
/// shared [`CollabTicket`] secret and a validated peer name.
///
/// Formula: `sha256("kiln-coop-jam-v1:" + collab_ticket + ":" + peer_name)`.
pub fn derive_coop_ticket(ticket: &CollabTicket, peer: &str) -> Result<RedactedTicket, CliError> {
    validate_peer_id(peer)?;
    let mut material = Vec::with_capacity(
        COOP_TICKET_DERIVATION_DOMAIN.len() + ticket.as_str().len() + 1 + peer.len(),
    );
    material.extend_from_slice(COOP_TICKET_DERIVATION_DOMAIN.as_bytes());
    material.extend_from_slice(ticket.as_str().as_bytes());
    material.push(b':');
    material.extend_from_slice(peer.as_bytes());
    let derived = digest(&material);
    RedactedTicket::new(derived)
}

/// Write a single derived peer co-op ticket to `<project>/.engine/coop-<peer>.ticket`
/// with restrictive `0600` permissions on Unix.
pub fn write_peer_coop_ticket_file(
    project_root: &Path,
    peer: &str,
    ticket: &RedactedTicket,
) -> Result<PathBuf, CliError> {
    validate_peer_id(peer)?;
    let engine_dir = project_root.join(".engine");
    ensure_ordinary_dir(&engine_dir)?;
    let path = engine_dir.join(format!("coop-{peer}.ticket"));
    let mut contents = String::with_capacity(ticket.as_str().len() + 1);
    contents.push_str(ticket.as_str());
    contents.push('\n');
    write_secret_file_0600(&path, contents.as_bytes())?;
    Ok(path)
}

fn write_coop_tickets_map_file(
    project_root: &Path,
    tickets: &BTreeMap<String, String>,
) -> Result<PathBuf, CliError> {
    let engine_dir = project_root.join(".engine");
    ensure_ordinary_dir(&engine_dir)?;
    let path = engine_dir.join(COOP_TICKETS_JSON_NAME);
    let mut bytes = serde_json::to_vec_pretty(tickets).map_err(crate::serialization_error)?;
    bytes.push(b'\n');
    write_secret_file_0600(&path, &bytes)?;
    Ok(path)
}

fn write_secret_file_0600(path: &Path, bytes: &[u8]) -> Result<(), CliError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
            return Err(CliError::new(
                "invalid_coop_ticket_file",
                "Refusing to overwrite symlink or non-regular ticket file",
                json!({ "path": path }),
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(CliError::io(path, error)),
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let parent = path.parent().ok_or_else(|| {
            CliError::new(
                "invalid_coop_ticket_file",
                "Ticket path has no parent directory",
                json!({ "path": path }),
            )
        })?;
        let tmp_path = parent.join(format!(".tmp-ticket-{}", Uuid::new_v4().simple()));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp_path)
            .map_err(|error| CliError::io(&tmp_path, error))?;
        let write_result = (|| -> std::io::Result<()> {
            file.write_all(bytes)?;
            file.sync_all()?;
            Ok(())
        })();
        drop(file);
        if let Err(error) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(CliError::io(&tmp_path, error));
        }
        if let Err(error) = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600)) {
            let _ = fs::remove_file(&tmp_path);
            return Err(CliError::io(&tmp_path, error));
        }
        if let Err(error) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(CliError::io(path, error));
        }
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|error| CliError::io(path, error))?;
        Ok(())
    }

    #[cfg(not(unix))]
    {
        let _ = Write::flush;
        engine_cli_core::atomic_write(path, bytes)
    }
}

/// Start a complete 1-command co-op jam session:
/// collab hub (+ optional internet relay), derived `0600` per-peer co-op tickets,
/// and authoritative TCP co-op server with live scene hot-reload.
pub fn start_jam(args: &CollabJamArgs) -> Result<StartedCollabJam, CliError> {
    let project_root = canonical_existing_dir(&args.project)?;
    if !(MIN_HOT_RELOAD_POLL_MS..=MAX_HOT_RELOAD_POLL_MS).contains(&args.hot_reload_poll_ms) {
        return Err(CliError::new(
            "invalid_hot_reload_poll_ms",
            format!(
                "--hot-reload-poll-ms must be between {MIN_HOT_RELOAD_POLL_MS} and {MAX_HOT_RELOAD_POLL_MS}"
            ),
            json!({ "hot_reload_poll_ms": args.hot_reload_poll_ms }),
        ));
    }

    let coop_bind = parse_bind_addr("--coop-bind", &args.coop_bind, args.allow_lan)?;
    let peers = collect_jam_peers(&args.actor, &args.guests)?;
    let scene_rel = resolve_jam_scene(&project_root, args.scene.as_deref())?;

    // Validate scene + assets + rigs before starting any network listeners.
    let project = Project::open(&project_root)?;
    let scene_path = project.scene_path(&scene_rel)?;
    let scene_bytes = read_bounded(&scene_path, MAX_DOCUMENT_BYTES)?;
    let scene_text = std::str::from_utf8(&scene_bytes).map_err(|error| {
        CliError::new(
            "invalid_scene",
            format!("Scene file must be valid UTF-8: {error}"),
            json!({ "scene": scene_rel }),
        )
    })?;
    let source = engine_runtime::parse_scene(scene_text).map_err(|diagnostics| {
        CliError::new(
            "invalid_scene",
            "Scene failed validation before starting co-op jam",
            json!({ "scene": scene_rel, "diagnostics": diagnostics }),
        )
    })?;
    project.validate_assets(&source)?;
    if source
        .entities
        .values()
        .any(|entity| entity.components.contains_key(engine_features::WORLD))
    {
        return Err(CliError::new(
            "unsupported_scene",
            "kiln collab jam requires a single-scene project (World streaming scenes are not supported for live hot-reload co-op)",
            json!({ "scene": scene_rel }),
        ));
    }
    let mut hydrated = source;
    project.hydrate_scene_rigs(&mut hydrated)?;

    let host_args = CollabHostArgs {
        project: project_root.clone(),
        bind: args.bind.clone(),
        room_code: args.room_code.clone(),
        ticket_file: None,
        actor: args.actor.clone(),
        agent: false,
        allow_lan: args.allow_lan,
        entry_scene: Some(scene_rel.clone()),
        print_ticket: false,
        relay: args.relay.clone(),
        relay_workers: args.relay_workers,
    };
    let mut host = start_host(&host_args)?;

    struct CoopJamServerSetup {
        coop_addr: SocketAddr,
        coop_tickets_file: PathBuf,
        host_coop_ticket_file: PathBuf,
        coop_stop: Arc<AtomicBool>,
        coop_thread: JoinHandle<Result<(), String>>,
    }

    let setup = (|| -> Result<CoopJamServerSetup, CliError> {
        let collab_ticket = CollabTicket::from_file(&host.ticket_file)?;
        let mut tickets_map = BTreeMap::new();
        let mut host_derived: Option<RedactedTicket> = None;
        for peer in &peers {
            let derived = derive_coop_ticket(&collab_ticket, peer)?;
            if peer == &args.actor {
                host_derived = Some(derived.clone());
            }
            tickets_map.insert(peer.clone(), derived.into_string());
        }

        let coop_tickets_file = write_coop_tickets_map_file(&project_root, &tickets_map)?;
        let host_ticket = host_derived.expect("actor is always included in jam peer list");
        let host_coop_ticket_file =
            write_peer_coop_ticket_file(&project_root, &args.actor, &host_ticket)?;

        let sim = Simulation::new(hydrated.clone(), 1).map_err(crate::runtime_error)?;
        let session_id = Uuid::new_v4().to_string();
        let network =
            NetworkServer::new(sim, session_id, tickets_map).map_err(crate::runtime_error)?;
        let transport_config = NativeTransportConfig::new(coop_bind);
        let mut native_host = NativeNetworkHost::bind(network, hydrated, 1, transport_config)
            .map_err(|message| {
                CliError::new(
                    "coop_server_bind",
                    message,
                    json!({ "coop_bind": args.coop_bind }),
                )
            })?;
        native_host
            .set_hot_reload_scene(
                scene_path.clone(),
                Duration::from_millis(args.hot_reload_poll_ms),
            )
            .map_err(|message| CliError::new("hot_reload_error", message, json!({})))?;
        let coop_addr = native_host.local_addr();

        let coop_stop = Arc::new(AtomicBool::new(false));
        let coop_stop_thread = Arc::clone(&coop_stop);
        let coop_thread = thread::Builder::new()
            .name("kiln-collab-jam-coop".to_owned())
            .spawn(move || native_host.serve_until(coop_stop_thread))
            .map_err(|error| {
                CliError::new(
                    "coop_server_spawn",
                    format!("Failed to spawn co-op server thread: {error}"),
                    json!({}),
                )
            })?;

        Ok(CoopJamServerSetup {
            coop_addr,
            coop_tickets_file,
            host_coop_ticket_file,
            coop_stop,
            coop_thread,
        })
    })();

    let CoopJamServerSetup {
        coop_addr,
        coop_tickets_file,
        host_coop_ticket_file,
        coop_stop,
        coop_thread,
    } = match setup {
        Ok(parts) => parts,
        Err(error) => {
            if let Some(bridge) = host.relay_bridge.take() {
                bridge.shutdown();
            }
            host.server.shutdown();
            return Err(error);
        }
    };

    let local_coop_addr = local_connect_socket_addr(coop_addr);
    let sample_guest = peers
        .iter()
        .find(|peer| peer.as_str() != args.actor.as_str())
        .map(String::as_str)
        .unwrap_or("guest");
    let join_command = build_join_command(
        args.relay.as_deref(),
        &host.url,
        &host.room_code,
        coop_addr,
        &host.ticket_file,
        sample_guest,
    );

    let mut ready_event = json!({
        "event": "collab_jam_ready",
        "collab_url": host.url,
        "coop_addr": coop_addr.to_string(),
        "room_code": host.room_code,
        "scene": scene_rel,
        "peers": peers,
        "ticket_file": host.ticket_file,
        "coop_tickets_file": coop_tickets_file,
        "host_coop_ticket_file": host_coop_ticket_file,
        "join_command": join_command,
    });
    if let (Some(relay_url), Some(relay_join_url)) =
        (args.relay.as_deref(), host.relay_join_url.as_deref())
        && let Some(obj) = ready_event.as_object_mut()
    {
        obj.insert("relay_url".to_owned(), Value::String(relay_url.to_owned()));
        obj.insert(
            "relay_join_url".to_owned(),
            Value::String(relay_join_url.to_owned()),
        );
    }

    Ok(StartedCollabJam {
        host,
        coop_addr,
        local_coop_addr,
        scene: scene_rel,
        scene_path,
        peers,
        coop_tickets_file,
        host_coop_ticket_file,
        join_command,
        ready_event,
        coop_stop,
        coop_thread: Some(coop_thread),
    })
}

/// Run a `kiln collab jam` host session until the launched player exits or `stop` is triggered.
pub fn run_jam_until(args: CollabJamArgs, stop: Arc<AtomicBool>) -> Result<Value, CliError> {
    let started = start_jam(&args)?;
    eprintln!(
        "{}",
        serde_json::to_string(&started.ready_event).map_err(crate::serialization_error)?
    );

    let project_root = canonical_existing_dir(&args.project)?;
    let mut play_child = if args.no_play {
        None
    } else {
        match spawn_coop_play_child(
            &project_root,
            &started.scene,
            started.local_coop_addr,
            &args.actor,
            &started.host_coop_ticket_file,
        ) {
            Ok(child) => Some(child),
            Err(error) => {
                started.shutdown();
                return Err(error);
            }
        }
    };

    let mut last_presence = Instant::now();
    let mut play_exit_code: Option<i32> = None;
    let mut play_error: Option<CliError> = None;

    while !stop.load(Ordering::Acquire) {
        if let Some(child) = play_child.as_mut() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    play_exit_code = status.code();
                    play_child = None;
                    if !status.success() {
                        play_error = Some(CliError::new(
                            "play_exit",
                            "Host native player exited unsuccessfully",
                            json!({
                                "exit_code": status.code(),
                                "exit_status": status.to_string(),
                            }),
                        ));
                    }
                    break;
                }
                Ok(None) => {}
                Err(error) => {
                    play_error = Some(CliError::new(
                        "play_wait",
                        format!("Failed waiting on host kiln play process: {error}"),
                        json!({}),
                    ));
                    break;
                }
            }
        }

        if started.coop_thread_finished() {
            break;
        }

        if last_presence.elapsed() >= PRESENCE_REFRESH_INTERVAL {
            let _ = started.host.server.state().upsert_presence(
                PresenceUpdateRequest {
                    actor: started.host.actor.clone(),
                    active_scene: Some(started.scene.clone()),
                    intent: Some("Hosting live co-op jam".to_owned()),
                    leaving: false,
                },
                engine_cli_network::collab::now_ms(),
            );
            last_presence = Instant::now();
        }
        thread::sleep(Duration::from_millis(100));
    }

    if let Some(mut child) = play_child {
        let _ = child.kill();
        let _ = child.wait();
    }

    let final_seq = started.host.server.state().current_seq();
    let result = json!({
        "event": "collab_jam_stopped",
        "collab_url": started.host.url,
        "relay_join_url": started.host.relay_join_url,
        "coop_addr": started.coop_addr.to_string(),
        "room_code": started.host.room_code,
        "scene": started.scene,
        "peers": started.peers,
        "ticket_file": started.host.ticket_file,
        "coop_tickets_file": started.coop_tickets_file,
        "host_coop_ticket_file": started.host_coop_ticket_file,
        "seq": final_seq,
        "no_play": args.no_play,
        "play_exit_code": play_exit_code,
    });
    started.shutdown();

    if let Some(error) = play_error {
        return Err(error);
    }
    Ok(result)
}

/// Run a `kiln collab play` friend/guest session:
/// sync scenes + SHA-256 assets into the mirror directory, derive the peer's `0600`
/// co-op ticket file from `--ticket-file`, keep live mirror syncing running, and
/// launch `kiln play --hot-reload` connected to `--coop-join` (unless `--no-play` or `--once`).
pub fn run_play_until(args: CollabPlayArgs, stop: Arc<AtomicBool>) -> Result<Value, CliError> {
    let hub_url = resolve_play_hub_url(&args)?;
    validate_peer_id(&args.actor)?;
    let actor = ActorIdentity {
        actor_id: args.actor.clone(),
        display_name: args.actor.clone(),
        kind: ActorKind::Human,
        owner: None,
    };
    actor.validate()?;

    let filter_scene = args
        .scene
        .as_deref()
        .map(validate_scene_relative_path)
        .transpose()?;

    let ticket_file = resolve_existing_file_path(&args.ticket_file)?;
    let ticket = CollabTicket::from_file(&ticket_file)?;
    let mirror_root = ensure_mirror_directory(&args.project)?;
    ensure_ordinary_dir(&mirror_root.join("assets"))?;

    let derived_ticket = derive_coop_ticket(&ticket, &args.actor)?;
    let coop_ticket_file = write_peer_coop_ticket_file(&mirror_root, &args.actor, &derived_ticket)?;
    let coop_spec = NativeCoopJoinSpec::parse(
        &args.coop_join,
        args.actor.clone(),
        coop_ticket_file.clone(),
        None,
    )?;

    let client = CollabClient::new(&hub_url, ticket)?;
    let status = client.status()?;

    let config = CollabClientConfig {
        hub_url: client.hub_url().to_owned(),
        room_code: status.room_code.clone(),
        actor: actor.clone(),
        ticket_file,
    };
    let config_path = config.save_to_mirror(&mirror_root)?;

    let scenes_to_sync = select_scenes_to_sync(filter_scene.as_deref(), &status);
    let resolved_scene = filter_scene
        .clone()
        .or_else(|| status.entry_scene.clone())
        .or_else(|| scenes_to_sync.first().cloned())
        .ok_or_else(|| {
            CliError::new(
                "scene_not_found",
                "Collab hub reports no scenes to sync; pass --scene or ensure the host project has a scene",
                json!({ "hub_url": client.hub_url() }),
            )
        })?;

    let presence_resp = client.update_presence(&PresenceUpdateRequest {
        actor: actor.clone(),
        active_scene: Some(resolved_scene.clone()),
        intent: Some("Playing live co-op jam".to_owned()),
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
            "coop_join": coop_spec.addr.to_string(),
            "project": mirror_root,
            "scene": resolved_scene,
            "config_path": config_path,
            "coop_ticket_file": coop_ticket_file,
            "actor": actor,
            "seq": cursor_seq,
            "synced_scenes": synced_scenes,
        }));
    }

    let ready_event = json!({
        "event": "collab_play_ready",
        "hub_url": client.hub_url(),
        "room_code": status.room_code,
        "coop_join": coop_spec.addr.to_string(),
        "project": mirror_root,
        "scene": resolved_scene,
        "actor": args.actor,
        "coop_ticket_file": coop_ticket_file,
        "seq": cursor_seq,
        "synced_scenes": synced_scenes.len(),
    });
    eprintln!(
        "{}",
        serde_json::to_string(&ready_event).map_err(crate::serialization_error)?
    );

    let mirror_stop = Arc::new(AtomicBool::new(false));
    let mirror_state = MirrorLoopConfig {
        client,
        mirror_root: mirror_root.clone(),
        actor: actor.clone(),
        active_scene: resolved_scene.clone(),
        filter_scene,
        poll_ms: args.poll_ms.clamp(1, MAX_PLAY_MIRROR_POLL_MS),
        initial_seq: cursor_seq,
    };
    let mirror_stop_thread = Arc::clone(&mirror_stop);
    let mirror_handle = thread::Builder::new()
        .name("kiln-collab-play-mirror".to_owned())
        .spawn(move || run_mirror_loop(mirror_state, mirror_stop_thread))
        .map_err(|error| {
            CliError::new(
                "mirror_spawn_failed",
                format!("Failed to spawn collab mirror thread: {error}"),
                json!({}),
            )
        })?;

    let mut play_exit_code: Option<i32> = None;
    let mut play_error: Option<CliError> = None;

    if args.no_play {
        while !stop.load(Ordering::Acquire) {
            thread::sleep(Duration::from_millis(100));
        }
    } else {
        match spawn_coop_play_child(
            &mirror_root,
            &resolved_scene,
            coop_spec.addr,
            &args.actor,
            &coop_ticket_file,
        ) {
            Ok(mut child) => {
                while !stop.load(Ordering::Acquire) {
                    match child.try_wait() {
                        Ok(Some(exit_status)) => {
                            play_exit_code = exit_status.code();
                            if !exit_status.success() {
                                play_error = Some(CliError::new(
                                    "play_exit",
                                    "Native player exited unsuccessfully",
                                    json!({
                                        "exit_code": exit_status.code(),
                                        "exit_status": exit_status.to_string(),
                                    }),
                                ));
                            }
                            break;
                        }
                        Ok(None) => thread::sleep(Duration::from_millis(100)),
                        Err(error) => {
                            let _ = child.kill();
                            let _ = child.wait();
                            play_error = Some(CliError::new(
                                "play_wait",
                                format!("Failed waiting on kiln play process: {error}"),
                                json!({}),
                            ));
                            break;
                        }
                    }
                }
                if stop.load(Ordering::Acquire) {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            Err(error) => {
                play_error = Some(error);
            }
        }
    }

    mirror_stop.store(true, Ordering::Release);
    let (final_seq, events_applied) = mirror_handle.join().unwrap_or((cursor_seq, 0));

    if let Some(error) = play_error {
        return Err(error);
    }

    Ok(json!({
        "mode": if args.no_play { "headless" } else { "play" },
        "hub_url": config.hub_url,
        "room_code": status.room_code,
        "coop_join": coop_spec.addr.to_string(),
        "project": mirror_root,
        "scene": resolved_scene,
        "config_path": config_path,
        "coop_ticket_file": coop_ticket_file,
        "actor": actor,
        "seq": final_seq,
        "events_applied": events_applied,
        "play_exit_code": play_exit_code,
    }))
}

struct MirrorLoopConfig {
    client: CollabClient,
    mirror_root: PathBuf,
    actor: ActorIdentity,
    active_scene: String,
    filter_scene: Option<String>,
    poll_ms: u64,
    initial_seq: u64,
}

fn run_mirror_loop(cfg: MirrorLoopConfig, stop: Arc<AtomicBool>) -> (u64, u64) {
    let mut cursor_seq = cfg.initial_seq;
    let mut events_applied = 0_u64;
    let mut last_presence = Instant::now();

    while !stop.load(Ordering::Acquire) {
        if last_presence.elapsed() >= PRESENCE_REFRESH_INTERVAL {
            let _ = cfg.client.update_presence(&PresenceUpdateRequest {
                actor: cfg.actor.clone(),
                active_scene: Some(cfg.active_scene.clone()),
                intent: Some("Playing live co-op jam".to_owned()),
                leaving: false,
            });
            last_presence = Instant::now();
        }

        match cfg.client.events(cursor_seq, cfg.poll_ms) {
            Ok(batch) => {
                if batch.truncated {
                    if let Ok(fresh_status) = cfg.client.status() {
                        for scene_path in
                            select_scenes_to_sync(cfg.filter_scene.as_deref(), &fresh_status)
                        {
                            if let Ok(report) =
                                sync_snapshot_to_mirror(&cfg.client, &cfg.mirror_root, &scene_path)
                            {
                                cursor_seq = cursor_seq.max(report.seq);
                            }
                        }
                    }
                    cursor_seq = cursor_seq.max(batch.seq);
                } else {
                    for event in &batch.events {
                        if let Some(target_scene) = cfg.filter_scene.as_deref()
                            && let CollabEvent::SceneCommitted { path, .. } = event
                            && path != target_scene
                        {
                            continue;
                        }
                        if let Ok(report) =
                            apply_event_to_mirror(&cfg.client, &cfg.mirror_root, event)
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
                    thread::sleep(Duration::from_millis(250));
                }
            }
        }
    }

    let _ = cfg.client.update_presence(&PresenceUpdateRequest {
        actor: cfg.actor,
        active_scene: Some(cfg.active_scene),
        intent: None,
        leaving: true,
    });

    (cursor_seq, events_applied)
}

fn resolve_play_hub_url(args: &CollabPlayArgs) -> Result<String, CliError> {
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

fn parse_bind_addr(flag: &str, raw: &str, allow_lan: bool) -> Result<SocketAddr, CliError> {
    let bind: SocketAddr = raw.parse().map_err(|error| {
        CliError::new(
            "invalid_bind_address",
            format!("Invalid {flag} socket address '{raw}': {error}"),
            json!({ "flag": flag, "bind": raw }),
        )
    })?;
    if !bind.ip().is_loopback() && !allow_lan {
        return Err(CliError::new(
            "invalid_bind_address",
            format!("Refusing to bind {flag} to a non-loopback address without --allow-lan"),
            json!({ "flag": flag, "bind": raw }),
        ));
    }
    Ok(bind)
}

fn collect_jam_peers(actor: &str, guests: &[String]) -> Result<Vec<String>, CliError> {
    validate_peer_id(actor)?;
    let mut seen = BTreeSet::new();
    let mut peers = Vec::with_capacity(1 + guests.len());
    seen.insert(actor.to_owned());
    peers.push(actor.to_owned());
    for raw_guest in guests {
        let guest = raw_guest.trim();
        validate_peer_id(guest)?;
        if seen.insert(guest.to_owned()) {
            peers.push(guest.to_owned());
        }
    }
    if peers.len() > MAX_PEERS {
        return Err(CliError::new(
            "too_many_peers",
            format!("Co-op jam supports at most {MAX_PEERS} total peers (host + guests)"),
            json!({ "peers": peers.len(), "maximum": MAX_PEERS }),
        ));
    }
    Ok(peers)
}

fn resolve_jam_scene(project_root: &Path, explicit: Option<&str>) -> Result<String, CliError> {
    if let Some(scene) = explicit {
        return validate_scene_relative_path(scene);
    }
    if crate::toolchain::has_manifest(project_root) {
        let (_, manifest) = crate::toolchain::manifest(project_root)?;
        if !manifest.entry_scene.is_empty() {
            return validate_scene_relative_path(&manifest.entry_scene);
        }
    }
    discover_first_scene(project_root)?.ok_or_else(|| {
        CliError::new(
            "scene_not_found",
            "No scene file found in project; pass --scene <REL_PATH> or configure entry_scene in engine.toml",
            json!({ "project": project_root }),
        )
    })
}

fn discover_first_scene(project_root: &Path) -> Result<Option<String>, CliError> {
    let mut scenes = Vec::new();
    walk_scene_paths(project_root, project_root, 0, &mut scenes)?;
    scenes.sort();
    Ok(scenes.into_iter().next())
}

fn walk_scene_paths(
    root: &Path,
    dir: &Path,
    depth: usize,
    out: &mut Vec<String>,
) -> Result<(), CliError> {
    if depth > MAX_SCENE_DISCOVERY_DEPTH {
        return Ok(());
    }
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir).map_err(|error| CliError::io(dir, error))? {
        entries.push(entry.map_err(|error| CliError::io(dir, error))?.path());
    }
    entries.sort();
    for path in entries {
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
            walk_scene_paths(root, &path, depth + 1, out)?;
        } else if meta.is_file()
            && is_scene_path(&path)
            && let Ok(rel) = relative_string(root, &path)
        {
            out.push(rel);
        }
    }
    Ok(())
}

fn local_connect_socket_addr(addr: SocketAddr) -> SocketAddr {
    match addr {
        SocketAddr::V4(v4) if v4.ip().is_unspecified() => {
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), v4.port())
        }
        SocketAddr::V6(v6) if v6.ip().is_unspecified() => {
            SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), v6.port())
        }
        other => other,
    }
}

fn build_join_command(
    relay_url: Option<&str>,
    collab_url: &str,
    room_code: &str,
    coop_addr: SocketAddr,
    ticket_file: &Path,
    guest: &str,
) -> String {
    let ticket_display = ticket_file.display();
    if let Some(relay) = relay_url {
        format!(
            "kiln collab play --relay {relay} --room-code {room_code} --coop-join {coop_addr} --ticket-file {ticket_display} --project <MIRROR> --actor {guest}"
        )
    } else {
        format!(
            "kiln collab play --url {collab_url} --coop-join {coop_addr} --ticket-file {ticket_display} --project <MIRROR> --actor {guest}"
        )
    }
}

fn spawn_coop_play_child(
    project: &Path,
    scene: &str,
    coop_join: SocketAddr,
    peer: &str,
    coop_ticket_file: &Path,
) -> Result<Child, CliError> {
    let exe = std::env::current_exe().map_err(|error| {
        CliError::new(
            "play_spawn_failed",
            format!("Failed to locate current kiln executable: {error}"),
            json!({}),
        )
    })?;
    let mut cmd = Command::new(exe);
    cmd.arg("play")
        .arg("--project")
        .arg(project)
        .arg("--scene")
        .arg(scene)
        .arg("--coop-join")
        .arg(coop_join.to_string())
        .arg("--coop-peer")
        .arg(peer)
        .arg("--coop-ticket-file")
        .arg(coop_ticket_file)
        .arg("--hot-reload")
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    cmd.spawn().map_err(|error| {
        CliError::new(
            "play_spawn_failed",
            format!("Failed to launch kiln play: {error}"),
            json!({ "project": project, "scene": scene }),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collab::{CollabCommand, CollabRelayArgs, apply_request, start_relay};
    use crate::network_native::load_peer_ticket;
    use crate::{Cli, Command, execute};
    use clap::Parser;
    use engine_cli_sim::store::{ApplyParams, ApplyRequest, AuthoringOperation};
    use engine_runtime::network::transport::{NativeClientConfig, NativeNetworkClient};
    use std::time::Instant;

    fn copy_dir_recursive(src: &Path, dst: &Path) {
        fs::create_dir_all(dst).unwrap();
        for entry in fs::read_dir(src).unwrap() {
            let entry = entry.unwrap();
            let src_path = entry.path();
            let dst_path = dst.join(entry.file_name());
            if src_path.is_dir() {
                copy_dir_recursive(&src_path, &dst_path);
            } else {
                fs::copy(&src_path, &dst_path).unwrap();
            }
        }
    }

    fn coop_arena_example_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/coop-arena")
            .canonicalize()
            .unwrap()
    }

    #[test]
    fn cli_parses_collab_jam_and_collab_play_flags() {
        let jam_default = Cli::try_parse_from(["kiln", "collab", "jam"]).unwrap();
        match jam_default.command {
            Command::Collab(args) => match args.command {
                CollabCommand::Jam(j) => {
                    assert_eq!(j.project, PathBuf::from("."));
                    assert_eq!(j.scene, None);
                    assert_eq!(j.bind, "127.0.0.1:0");
                    assert_eq!(j.coop_bind, "127.0.0.1:0");
                    assert_eq!(j.actor, "host");
                    assert_eq!(j.guests, vec!["guest"]);
                    assert_eq!(j.hot_reload_poll_ms, 250);
                    assert!(!j.allow_lan);
                    assert!(!j.no_play);
                }
                other => panic!("expected Jam, got {other:?}"),
            },
            other => panic!("expected Collab, got {other:?}"),
        }

        let jam_full = Cli::try_parse_from([
            "kiln",
            "collab",
            "jam",
            "--project",
            "examples/coop-arena",
            "--scene",
            "scenes/arena.scene.json",
            "--bind",
            "0.0.0.0:4190",
            "--coop-bind",
            "0.0.0.0:7777",
            "--relay",
            "https://relay.example.workers.dev",
            "--relay-workers",
            "6",
            "--room-code",
            "COOP-JAM-1",
            "--actor",
            "alex",
            "--guests",
            "sam,kai",
            "--allow-lan",
            "--hot-reload-poll-ms",
            "100",
            "--no-play",
        ])
        .unwrap();
        match jam_full.command {
            Command::Collab(args) => match args.command {
                CollabCommand::Jam(j) => {
                    assert_eq!(j.project, PathBuf::from("examples/coop-arena"));
                    assert_eq!(j.scene.as_deref(), Some("scenes/arena.scene.json"));
                    assert_eq!(j.bind, "0.0.0.0:4190");
                    assert_eq!(j.coop_bind, "0.0.0.0:7777");
                    assert_eq!(
                        j.relay.as_deref(),
                        Some("https://relay.example.workers.dev")
                    );
                    assert_eq!(j.relay_workers, 6);
                    assert_eq!(j.room_code.as_deref(), Some("COOP-JAM-1"));
                    assert_eq!(j.actor, "alex");
                    assert_eq!(j.guests, vec!["sam", "kai"]);
                    assert!(j.allow_lan);
                    assert_eq!(j.hot_reload_poll_ms, 100);
                    assert!(j.no_play);
                }
                other => panic!("expected Jam, got {other:?}"),
            },
            other => panic!("expected Collab, got {other:?}"),
        }

        let play_relay = Cli::try_parse_from([
            "kiln",
            "collab",
            "play",
            "--relay",
            "https://relay.example.workers.dev",
            "--room-code",
            "COOP-JAM-1",
            "--coop-join",
            "127.0.0.1:7777",
            "--ticket-file",
            ".engine/collab.ticket",
            "--project",
            "mirror",
            "--actor",
            "sam",
            "--scene",
            "scenes/arena.scene.json",
            "--poll-ms",
            "3000",
            "--no-play",
            "--once",
        ])
        .unwrap();
        match play_relay.command {
            Command::Collab(args) => match args.command {
                CollabCommand::Play(p) => {
                    assert_eq!(p.url, None);
                    assert_eq!(
                        p.relay.as_deref(),
                        Some("https://relay.example.workers.dev")
                    );
                    assert_eq!(p.room_code.as_deref(), Some("COOP-JAM-1"));
                    assert_eq!(p.coop_join, "127.0.0.1:7777");
                    assert_eq!(p.ticket_file, PathBuf::from(".engine/collab.ticket"));
                    assert_eq!(p.project, PathBuf::from("mirror"));
                    assert_eq!(p.actor, "sam");
                    assert_eq!(p.scene.as_deref(), Some("scenes/arena.scene.json"));
                    assert_eq!(p.poll_ms, 3000);
                    assert!(p.no_play);
                    assert!(p.once);
                }
                other => panic!("expected Play, got {other:?}"),
            },
            other => panic!("expected Collab, got {other:?}"),
        }

        // --url and --relay conflict in clap.
        assert!(
            Cli::try_parse_from([
                "kiln",
                "collab",
                "play",
                "--url",
                "http://127.0.0.1:4190",
                "--relay",
                "https://relay.example.workers.dev",
                "--room-code",
                "ROOM-1",
                "--coop-join",
                "127.0.0.1:7777",
                "--ticket-file",
                "t.ticket",
                "--project",
                "mirror",
                "--actor",
                "guest",
            ])
            .is_err()
        );

        // --relay without --room-code rejected by clap.
        assert!(
            Cli::try_parse_from([
                "kiln",
                "collab",
                "play",
                "--relay",
                "https://relay.example.workers.dev",
                "--coop-join",
                "127.0.0.1:7777",
                "--ticket-file",
                "t.ticket",
                "--project",
                "mirror",
                "--actor",
                "guest",
            ])
            .is_err()
        );
    }

    #[test]
    fn coop_ticket_derivation_is_deterministic_redacted_and_0600_on_unix() {
        let collab_ticket =
            CollabTicket::new("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
                .unwrap();

        let host_a = derive_coop_ticket(&collab_ticket, "host").unwrap();
        let host_b = derive_coop_ticket(&collab_ticket, "host").unwrap();
        let guest = derive_coop_ticket(&collab_ticket, "guest").unwrap();

        assert_eq!(host_a, host_b);
        assert_ne!(host_a, guest);
        assert_eq!(host_a.as_str().len(), 64);
        assert_eq!(guest.as_str().len(), 64);
        assert!(
            host_a
                .as_str()
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );

        // Matches exact documented formula sha256("kiln-coop-jam-v1:" + collab_ticket + ":" + peer).
        let expected_host =
            digest(format!("kiln-coop-jam-v1:{}:host", collab_ticket.as_str()).as_bytes());
        assert_eq!(host_a.as_str(), expected_host);

        // Redacted Display/Debug never exposes raw secret bytes.
        assert!(!format!("{host_a:?}").contains(host_a.as_str()));
        assert!(!format!("{host_a}").contains(host_a.as_str()));

        // Invalid peer names fail closed.
        assert_eq!(
            derive_coop_ticket(&collab_ticket, "bad:peer")
                .unwrap_err()
                .code,
            "invalid_coop_peer"
        );
        assert_eq!(
            derive_coop_ticket(&collab_ticket, "").unwrap_err().code,
            "invalid_coop_peer"
        );

        // Ticket files written with 0600 perms on Unix and readable by load_peer_ticket.
        let dir = tempfile::tempdir().unwrap();
        let host_path = write_peer_coop_ticket_file(dir.path(), "host", &host_a).unwrap();
        assert_eq!(
            load_peer_ticket(&host_path, "host").unwrap(),
            host_a.as_str()
        );

        let mut map = BTreeMap::new();
        map.insert("host".to_owned(), host_a.as_str().to_owned());
        map.insert("guest".to_owned(), guest.as_str().to_owned());
        let map_path = write_coop_tickets_map_file(dir.path(), &map).unwrap();
        assert_eq!(
            load_peer_ticket(&map_path, "guest").unwrap(),
            guest.as_str()
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let host_mode = fs::metadata(&host_path).unwrap().permissions().mode() & 0o777;
            let map_mode = fs::metadata(&map_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(host_mode, 0o600, "coop-<peer>.ticket must be 0600 on Unix");
            assert_eq!(map_mode, 0o600, "coop-tickets.json must be 0600 on Unix");
        }
    }

    #[test]
    fn start_jam_rejects_non_loopback_coop_bind_without_allow_lan_and_bad_poll_ms() {
        let host_tmp = tempfile::tempdir().unwrap();
        copy_dir_recursive(&coop_arena_example_dir(), host_tmp.path());

        let err = start_jam(&CollabJamArgs {
            project: host_tmp.path().to_path_buf(),
            scene: None,
            bind: "127.0.0.1:0".to_owned(),
            coop_bind: "0.0.0.0:0".to_owned(),
            relay: None,
            relay_workers: DEFAULT_RELAY_BRIDGE_WORKERS,
            room_code: None,
            actor: "host".to_owned(),
            guests: vec!["guest".to_owned()],
            allow_lan: false,
            hot_reload_poll_ms: 250,
            no_play: true,
        })
        .err()
        .expect("non-loopback coop-bind without --allow-lan must fail");
        assert_eq!(err.code, "invalid_bind_address");

        let poll_err = start_jam(&CollabJamArgs {
            project: host_tmp.path().to_path_buf(),
            scene: None,
            bind: "127.0.0.1:0".to_owned(),
            coop_bind: "127.0.0.1:0".to_owned(),
            relay: None,
            relay_workers: DEFAULT_RELAY_BRIDGE_WORKERS,
            room_code: None,
            actor: "host".to_owned(),
            guests: vec!["guest".to_owned()],
            allow_lan: false,
            hot_reload_poll_ms: 0,
            no_play: true,
        })
        .err()
        .expect("hot_reload_poll_ms=0 must fail");
        assert_eq!(poll_err.code, "invalid_hot_reload_poll_ms");
    }

    #[test]
    fn end_to_end_coop_jam_relay_play_two_peers_and_live_scene_hot_reload() {
        let relay = start_relay(&CollabRelayArgs {
            bind: "127.0.0.1:0".to_owned(),
            allow_lan: false,
        })
        .unwrap();

        let host_tmp = tempfile::tempdir().unwrap();
        copy_dir_recursive(&coop_arena_example_dir(), host_tmp.path());
        let mirror_parent = tempfile::tempdir().unwrap();
        let mirror_dir = mirror_parent.path().join("guest-mirror");

        // 1. Start `kiln collab jam` on a copy of examples/coop-arena through the room-code relay.
        let jam = start_jam(&CollabJamArgs {
            project: host_tmp.path().to_path_buf(),
            scene: None,
            bind: "127.0.0.1:0".to_owned(),
            coop_bind: "127.0.0.1:0".to_owned(),
            relay: Some(relay.url.clone()),
            relay_workers: 2,
            room_code: Some("ARENA-JAM-01".to_owned()),
            actor: "host".to_owned(),
            guests: vec!["guest".to_owned()],
            allow_lan: false,
            hot_reload_poll_ms: 25,
            no_play: true,
        })
        .unwrap();

        assert_eq!(jam.scene, "scenes/arena.scene.json");
        assert_eq!(jam.peers, vec!["host", "guest"]);
        assert_eq!(jam.ready_event["event"], "collab_jam_ready");
        assert_eq!(jam.ready_event["relay_url"], relay.url);
        assert_eq!(
            jam.ready_event["relay_join_url"],
            format!("{}/r/ARENA-JAM-01", relay.url)
        );
        assert!(jam.join_command.contains("kiln collab play --relay"));
        assert!(jam.join_command.contains("--room-code ARENA-JAM-01"));
        assert!(
            jam.join_command
                .contains(&format!("--coop-join {}", jam.coop_addr))
        );

        let raw_collab_ticket = fs::read_to_string(&jam.host.ticket_file)
            .unwrap()
            .trim()
            .to_owned();
        let host_derived_ticket = load_peer_ticket(&jam.host_coop_ticket_file, "host").unwrap();
        let guest_derived_expected = load_peer_ticket(&jam.coop_tickets_file, "guest").unwrap();

        // Zero raw or derived secrets in ready_event or host collab-client.json!
        let ready_text = serde_json::to_string(&jam.ready_event).unwrap();
        let host_cfg_text = fs::read_to_string(&jam.host.config_path).unwrap();
        for secret in [
            &raw_collab_ticket,
            &host_derived_ticket,
            &guest_derived_expected,
        ] {
            assert!(!ready_text.contains(secret), "ready_event leaked secret");
            assert!(
                !host_cfg_text.contains(secret),
                "host collab-client.json leaked secret"
            );
        }

        // 2. Friend runs `kiln collab play --relay --room-code --coop-join ... --once`.
        let play_cli = Cli::try_parse_from([
            "kiln",
            "collab",
            "play",
            "--relay",
            &relay.url,
            "--room-code",
            "ARENA-JAM-01",
            "--coop-join",
            &jam.coop_addr.to_string(),
            "--ticket-file",
            jam.host.ticket_file.to_str().unwrap(),
            "--project",
            mirror_dir.to_str().unwrap(),
            "--actor",
            "guest",
            "--once",
        ])
        .unwrap();
        let play_out = execute(play_cli).unwrap();
        assert_eq!(play_out["mode"], "once");
        assert_eq!(play_out["room_code"], "ARENA-JAM-01");
        assert_eq!(play_out["scene"], "scenes/arena.scene.json");
        assert!(mirror_dir.join("scenes/arena.scene.json").is_file());
        assert!(mirror_dir.join("assets").is_dir());

        let guest_ticket_path = PathBuf::from(play_out["coop_ticket_file"].as_str().unwrap());
        let guest_derived_ticket = load_peer_ticket(&guest_ticket_path, "guest").unwrap();
        assert_eq!(guest_derived_ticket, guest_derived_expected);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let guest_mode = fs::metadata(&guest_ticket_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(guest_mode, 0o600);
        }

        // Zero secrets in play receipt or mirror collab-client.json!
        let play_text = serde_json::to_string(&play_out).unwrap();
        let mirror_cfg_text =
            fs::read_to_string(mirror_dir.join(".engine/collab-client.json")).unwrap();
        for secret in [
            &raw_collab_ticket,
            &host_derived_ticket,
            &guest_derived_ticket,
        ] {
            assert!(!play_text.contains(secret), "play receipt leaked secret");
            assert!(
                !mirror_cfg_text.contains(secret),
                "mirror collab-client.json leaked secret"
            );
        }

        // 3. Connect BOTH `host` and `guest` NativeNetworkClient peers to `jam.coop_addr`
        //    using their independently derived tickets and verify live frames.
        let mut host_client =
            NativeNetworkClient::connect(jam.coop_addr, NativeClientConfig::default()).unwrap();
        let mut guest_client =
            NativeNetworkClient::connect(jam.coop_addr, NativeClientConfig::default()).unwrap();

        let bootstrap = host_client.bootstrap().unwrap();
        let initial_source_rev = bootstrap.identity.source.clone();

        let host_frame = host_client
            .join("host", &host_derived_ticket, bootstrap.identity.clone())
            .unwrap();
        let guest_frame = guest_client
            .join("guest", &guest_derived_ticket, bootstrap.identity.clone())
            .unwrap();

        assert_eq!(host_frame.peer, "host");
        assert_eq!(guest_frame.peer, "guest");
        assert_eq!(host_frame.ownership_epoch, 0);
        assert_eq!(guest_frame.ownership_epoch, 0);
        assert!(guest_frame.connected.contains(&"host".to_owned()));
        assert!(guest_frame.connected.contains(&"guest".to_owned()));

        // Let the authoritative simulation advance a few ticks and confirm live polling.
        thread::sleep(Duration::from_millis(80));
        let host_live = host_client
            .poll("host", &host_derived_ticket, host_frame.generation)
            .unwrap();
        let guest_live = guest_client
            .poll("guest", &guest_derived_ticket, guest_frame.generation)
            .unwrap();
        assert!(host_live.checkpoint.tick > host_frame.checkpoint.tick);
        assert!(guest_live.checkpoint.tick >= guest_frame.checkpoint.tick);

        // 4. Edit the scene through `collab apply` from the guest mirror (routed through the relay!)
        //    and verify `jam`'s co-op server hot-reloads the scene cleanly!
        let scene_bytes = fs::read(mirror_dir.join("scenes/arena.scene.json")).unwrap();
        let doc_rev = digest(&scene_bytes);
        let scene_json: Value = serde_json::from_slice(&scene_bytes).unwrap();
        let scene_id = scene_json["id"].as_str().unwrap().to_owned();
        let beacon_id = "70000000-0000-4000-8000-000000000021".to_owned();
        let expected_y =
            scene_json["entities"][&beacon_id]["components"]["engine.transform3d@1"]["translation"]
                [1]
            .clone();

        let mut documents = BTreeMap::new();
        documents.insert(scene_id.clone(), doc_rev);
        let apply_req = ApplyRequest {
            protocol_version: "1.0".to_owned(),
            request_id: Uuid::new_v4().to_string(),
            method: "project.apply".to_owned(),
            params: ApplyParams {
                documents,
                validation_catalog: None,
                operations: vec![AuthoringOperation::ComponentSet {
                    document_id: scene_id,
                    entity_id: beacon_id,
                    component: "engine.transform3d@1".to_owned(),
                    pointer: "/translation/1".to_owned(),
                    expected: expected_y,
                    value: json!(1.35),
                }],
                dry_run: false,
            },
        };
        let apply_out = apply_request(
            &mirror_dir,
            "scenes/arena.scene.json",
            apply_req,
            Some("Raise beacon height during live co-op jam".to_owned()),
        )
        .unwrap();
        let expected_new_scene_rev = apply_out["scene_revision"].as_str().unwrap().to_owned();
        assert_ne!(expected_new_scene_rev, initial_source_rev);

        // Poll until the co-op server hot-reloads the edited scene and bumps ownership_epoch!
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut reloaded_host = None;
        let mut reloaded_guest = None;
        while Instant::now() < deadline {
            let hf = host_client
                .poll("host", &host_derived_ticket, host_frame.generation)
                .unwrap();
            let gf = guest_client
                .poll("guest", &guest_derived_ticket, guest_frame.generation)
                .unwrap();
            if hf.ownership_epoch >= 1
                && hf.identity.source == expected_new_scene_rev
                && gf.ownership_epoch >= 1
                && gf.identity.source == expected_new_scene_rev
            {
                reloaded_host = Some(hf);
                reloaded_guest = Some(gf);
                break;
            }
            thread::sleep(Duration::from_millis(30));
        }

        let reloaded_host = reloaded_host.expect("host peer must observe hot-reloaded scene");
        let reloaded_guest = reloaded_guest.expect("guest peer must observe hot-reloaded scene");
        assert_eq!(reloaded_host.ownership_epoch, 1);
        assert_eq!(reloaded_guest.ownership_epoch, 1);
        assert_eq!(reloaded_host.identity.source, expected_new_scene_rev);
        assert_eq!(reloaded_guest.identity.source, expected_new_scene_rev);

        jam.shutdown();
        relay.server.shutdown();
    }

    #[test]
    fn coop_arena_example_passes_validate_scenes_and_health() {
        let dir = coop_arena_example_dir();
        assert!(crate::scripted_runtime::is_scripted_project(&dir));

        let validated = execute(
            Cli::try_parse_from([
                "kiln",
                "validate-scenes",
                "--project",
                dir.to_str().unwrap(),
            ])
            .unwrap(),
        )
        .unwrap();
        assert_eq!(validated["passed"], json!(true), "{validated}");
        assert_eq!(validated["total_errors"], json!(0), "{validated}");

        let health = execute(
            Cli::try_parse_from(["kiln", "health", "--project", dir.to_str().unwrap()]).unwrap(),
        )
        .unwrap();
        assert_eq!(health["passed"], json!(true), "{health}");
        assert_eq!(health["issue_count"], json!(0), "{health}");
    }
}
