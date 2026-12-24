//! Collaborative relay, host hub, and mirror-join lifecycle orchestration.

use super::fs_helpers::{
    absolutize_path, canonical_existing_dir, ensure_mirror_directory, ensure_ordinary_dir,
    ensure_ordinary_dir_chain, local_connect_url, resolve_existing_file_path, resolve_hub_url,
    select_scenes_to_sync, write_secret_file_0600,
};
use super::{CollabHostArgs, CollabJoinArgs, CollabRelayArgs, PRESENCE_REFRESH_INTERVAL};
use crate::CliError;
use engine_cli_network::collab::{
    ActorIdentity, ActorKind, CollabClient, CollabClientConfig, CollabEvent, CollabRelayBridge,
    CollabRelayServer, CollabServer, CollabServerConfig, CollabTicket, PresenceUpdateRequest,
    apply_event_to_mirror, sync_snapshot_to_mirror, validate_relay_room_code,
    validate_scene_relative_path,
};
use serde_json::{Value, json};
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use uuid::Uuid;

const DEFAULT_TICKET_RELATIVE_PATH: &str = ".engine/collab.ticket";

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

pub(super) fn resolve_join_hub_url(args: &CollabJoinArgs) -> Result<String, CliError> {
    resolve_hub_url(
        args.url.as_deref(),
        args.relay.as_deref(),
        args.room_code.as_deref(),
    )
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

    let hub_url_out = client.hub_url().to_owned();
    let (final_seq, events_applied) = run_mirror_loop(
        MirrorLoopConfig {
            client,
            mirror_root: mirror_root.clone(),
            actor: actor.clone(),
            active_scene,
            filter_scene,
            poll_ms: args.poll_ms,
            initial_seq: cursor_seq,
            presence_intent: "Syncing collab mirror",
            error_backoff: Duration::from_millis(500),
        },
        stop,
    );

    Ok(json!({
        "mode": "watch",
        "hub_url": hub_url_out,
        "room_code": status.room_code,
        "project": mirror_root,
        "config_path": config_path,
        "actor": actor,
        "seq": final_seq,
        "events_applied": events_applied,
    }))
}

pub(super) struct MirrorLoopConfig {
    pub(super) client: CollabClient,
    pub(super) mirror_root: PathBuf,
    pub(super) actor: ActorIdentity,
    pub(super) active_scene: Option<String>,
    pub(super) filter_scene: Option<String>,
    pub(super) poll_ms: u64,
    pub(super) initial_seq: u64,
    pub(super) presence_intent: &'static str,
    pub(super) error_backoff: Duration,
}

pub(super) fn run_mirror_loop(cfg: MirrorLoopConfig, stop: Arc<AtomicBool>) -> (u64, u64) {
    let mut cursor_seq = cfg.initial_seq;
    let mut events_applied = 0_u64;
    let mut last_presence = Instant::now();

    while !stop.load(Ordering::Acquire) {
        if last_presence.elapsed() >= PRESENCE_REFRESH_INTERVAL {
            let _ = cfg.client.update_presence(&PresenceUpdateRequest {
                actor: cfg.actor.clone(),
                active_scene: cfg.active_scene.clone(),
                intent: Some(cfg.presence_intent.to_owned()),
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
                    thread::sleep(cfg.error_backoff);
                }
            }
        }
    }

    let _ = cfg.client.update_presence(&PresenceUpdateRequest {
        actor: cfg.actor,
        active_scene: cfg.active_scene,
        intent: None,
        leaving: true,
    });

    (cursor_seq, events_applied)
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
    let mut contents = String::with_capacity(ticket.as_str().len() + 1);
    contents.push_str(ticket.as_str());
    contents.push('\n');
    write_secret_file_0600(path, contents.as_bytes(), "invalid_collab_ticket_file")
}
