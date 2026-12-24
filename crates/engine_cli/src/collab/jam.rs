//! One-command live co-op jam launchers (`kiln collab jam` / `kiln collab play`)
//! and deterministic per-peer co-op ticket derivation.
//!
//! Host and friend share only a single `.engine/collab.ticket` file out-of-band.
//! Per-peer co-op tickets are deterministically derived via:
//! `sha256("kiln-coop-jam-v1:" + collab_ticket + ":" + peer_name)`
//! producing a 64-character lowercase hex string (`32..=256` printable ASCII)
//! persisted with `0600` permissions on Unix and never echoed to logs, events,
//! or `.engine/collab-client.json`.

pub use super::jam_play::run_play_until;

use super::fs_helpers::{
    canonical_existing_dir, discover_first_scene, ensure_ordinary_dir, local_connect_socket_addr,
    write_secret_file_0600,
};
use super::jam_play::spawn_coop_play_child;
use super::{CollabHostArgs, PRESENCE_REFRESH_INTERVAL, StartedCollabHost, start_host};
use crate::CliError;
use crate::network_native::{RedactedTicket, validate_peer_id};
use crate::project::Project;
use engine_cli_core::{MAX_DOCUMENT_BYTES, digest, read_bounded};
use engine_cli_network::collab::{
    CollabTicket, DEFAULT_RELAY_BRIDGE_WORKERS, PresenceUpdateRequest, validate_scene_relative_path,
};
use engine_runtime::Simulation;
use engine_runtime::network::transport::{NativeNetworkHost, NativeTransportConfig};
use engine_runtime::network::{MAX_PEERS, NetworkServer};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use uuid::Uuid;

const COOP_TICKET_DERIVATION_DOMAIN: &str = "kiln-coop-jam-v1:";
const DEFAULT_HOT_RELOAD_POLL_MS: u64 = 250;
const MIN_HOT_RELOAD_POLL_MS: u64 = 1;
const MAX_HOT_RELOAD_POLL_MS: u64 = 60_000;
const COOP_TICKETS_JSON_NAME: &str = "coop-tickets.json";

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
    write_secret_file_0600(&path, contents.as_bytes(), "invalid_coop_ticket_file")?;
    Ok(path)
}

pub(super) fn write_coop_tickets_map_file(
    project_root: &Path,
    tickets: &BTreeMap<String, String>,
) -> Result<PathBuf, CliError> {
    let engine_dir = project_root.join(".engine");
    ensure_ordinary_dir(&engine_dir)?;
    let path = engine_dir.join(COOP_TICKETS_JSON_NAME);
    let mut bytes = serde_json::to_vec_pretty(tickets).map_err(crate::serialization_error)?;
    bytes.push(b'\n');
    write_secret_file_0600(&path, &bytes, "invalid_coop_ticket_file")?;
    Ok(path)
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
