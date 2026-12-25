//! Guest 1-command co-op jam launcher (`kiln collab play`) and shared
//! `kiln play` child process spawning.

use super::fs_helpers::{
    ensure_mirror_directory, ensure_ordinary_dir, resolve_existing_file_path, resolve_hub_url,
    select_scenes_to_sync,
};
use super::host::{MirrorLoopConfig, run_mirror_loop};
use super::jam::{CollabPlayArgs, derive_coop_ticket, write_peer_coop_ticket_file};
use crate::CliError;
use crate::network_native::{NativeCoopJoinSpec, validate_peer_id};
use engine_cli_network::collab::{
    ActorIdentity, ActorKind, CollabClient, CollabClientConfig, CollabTicket,
    PresenceUpdateRequest, sync_snapshot_to_mirror, validate_scene_relative_path,
};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

const MAX_PLAY_MIRROR_POLL_MS: u64 = 2_000;

/// Run a `kiln collab play` friend/guest session:
/// sync scenes + SHA-256 assets into the mirror directory, derive the peer's `0600`
/// co-op ticket file from `--ticket-file`, keep live mirror syncing running, and
/// launch `kiln play --hot-reload` connected to `--coop-join` (unless `--no-play` or `--once`).
pub fn run_play_until(args: CollabPlayArgs, stop: Arc<AtomicBool>) -> Result<Value, CliError> {
    let hub_url = resolve_hub_url(
        args.url.as_deref(),
        args.relay.as_deref(),
        args.room_code.as_deref(),
    )?;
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

    client.update_presence(&PresenceUpdateRequest {
        actor: actor.clone(),
        active_scene: Some(resolved_scene.clone()),
        intent: Some("Playing live co-op jam".to_owned()),
        leaving: false,
    })?;

    // Resume from the head seq observed before the first snapshot: a commit landing
    // between two snapshots is then replayed, which is idempotent, not skipped.
    let cursor_seq = status.seq;
    let mut synced_scenes = Vec::with_capacity(scenes_to_sync.len());
    for scene_path in &scenes_to_sync {
        synced_scenes.push(sync_snapshot_to_mirror(&client, &mirror_root, scene_path)?);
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
        active_scene: Some(resolved_scene.clone()),
        filter_scene,
        poll_ms: args.poll_ms.clamp(1, MAX_PLAY_MIRROR_POLL_MS),
        initial_seq: cursor_seq,
        presence_intent: "Playing live co-op jam",
        error_backoff: Duration::from_millis(250),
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

pub(super) fn spawn_coop_play_child(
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
