use super::client::{
    CURL_STATIC_ARGS, CurlStdinConfig, HubScheme, ParsedHubUrl, build_curl_stdin_config,
    parse_curl_header_dump, read_http_response,
};
use super::*;
use engine_cli_core::digest;
use engine_cli_sim::store::{ApplyParams, ApplyRequest, AuthoringOperation};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use uuid::Uuid;

fn actor_alex() -> ActorIdentity {
    ActorIdentity {
        actor_id: "alex-agent".to_owned(),
        display_name: "Alex Agent".to_owned(),
        kind: ActorKind::Agent,
        owner: Some("alex".to_owned()),
    }
}

fn actor_sam() -> ActorIdentity {
    ActorIdentity {
        actor_id: "sam-agent".to_owned(),
        display_name: "Sam Agent".to_owned(),
        kind: ActorKind::Agent,
        owner: Some("sam".to_owned()),
    }
}

fn write_minimal_scene(project_root: &Path, rel_path: &str, scene_id: &str) -> String {
    let scene = json!({
        "schema_version": 1,
        "id": scene_id,
        "label": "Collab Test Scene",
        "entities": {}
    });
    let bytes = serde_json::to_vec_pretty(&scene).expect("scene json");
    let full = project_root.join(rel_path);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).expect("create scene parent");
    }
    fs::write(&full, &bytes).expect("write scene");
    digest(&bytes)
}

fn start_loopback_hub(
    project_root: &Path,
    ticket: CollabTicket,
    entry_scene: Option<&str>,
) -> CollabServer {
    CollabServer::start(CollabServerConfig {
        project_root: project_root.to_path_buf(),
        bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        ticket,
        room_code: "room-alpha".to_owned(),
        entry_scene: entry_scene.map(str::to_owned),
        allow_non_loopback: false,
    })
    .expect("start loopback collab hub")
}

fn make_apply_request(
    scene_id: &str,
    expected_revision: &str,
    operations: Vec<AuthoringOperation>,
) -> ApplyRequest {
    let mut documents = BTreeMap::new();
    documents.insert(scene_id.to_owned(), expected_revision.to_owned());
    ApplyRequest {
        protocol_version: "1.0".to_owned(),
        request_id: Uuid::new_v4().to_string(),
        method: "project.apply".to_owned(),
        params: ApplyParams {
            documents,
            validation_catalog: None,
            operations,
            dry_run: false,
        },
    }
}

fn sprite_entity(label: &str, texture_sha256: &str) -> engine_model::EntityDef {
    let mut components = BTreeMap::new();
    components.insert(
        "engine.transform3d@1".to_owned(),
        json!({
            "translation": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0]
        }),
    );
    components.insert(
        "engine.sprite@1".to_owned(),
        json!({
            "texture": texture_sha256,
            "orientation": "xy"
        }),
    );
    engine_model::EntityDef {
        label: label.to_owned(),
        parent: None,
        components,
    }
}

fn plain_entity(label: &str) -> engine_model::EntityDef {
    let mut components = BTreeMap::new();
    components.insert(
        "engine.transform3d@1".to_owned(),
        json!({
            "translation": [1.0, 2.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0]
        }),
    );
    engine_model::EntityDef {
        label: label.to_owned(),
        parent: None,
        components,
    }
}

#[test]
fn ticket_security_redaction_and_file_loading() {
    let ticket = CollabTicket::generate();
    assert_eq!(ticket.as_str().len(), 64);
    assert!(is_sha256_hex(ticket.as_str()));
    assert_eq!(format!("{ticket:?}"), "CollabTicket([REDACTED])");
    assert_eq!(format!("{ticket}"), "CollabTicket([REDACTED])");
    assert!(!format!("{ticket:?}").contains(ticket.as_str()));
    assert!(ticket.constant_time_eq(ticket.as_str()));
    assert!(!ticket.constant_time_eq("wrong_ticket_0123456789abcdef0123456789abcdef"));
    assert!(!ticket.constant_time_eq(""));

    let dir = tempfile::tempdir().unwrap();
    let valid_path = dir.path().join("collab.ticket");
    ticket.write_to_file(&valid_path).unwrap();
    let loaded = CollabTicket::from_file(&valid_path).unwrap();
    assert_eq!(loaded, ticket);

    let crlf_path = dir.path().join("crlf.ticket");
    fs::write(&crlf_path, format!("{}\r\n", ticket.as_str())).unwrap();
    assert_eq!(CollabTicket::from_file(&crlf_path).unwrap(), ticket);

    let short_path = dir.path().join("short.ticket");
    fs::write(&short_path, "too-short\n").unwrap();
    let err = CollabTicket::from_file(&short_path).unwrap_err();
    assert_eq!(err.code, "invalid_collab_ticket");
    assert!(!err.to_string().contains("too-short"));

    let empty_path = dir.path().join("empty.ticket");
    fs::write(&empty_path, "").unwrap();
    assert!(CollabTicket::from_file(&empty_path).is_err());

    let huge_path = dir.path().join("huge.ticket");
    fs::write(&huge_path, vec![b'a'; MAX_TICKET_FILE_BYTES + 1]).unwrap();
    assert_eq!(
        CollabTicket::from_file(&huge_path).unwrap_err().code,
        "size_limit"
    );

    #[cfg(unix)]
    {
        let link_path = dir.path().join("link.ticket");
        std::os::unix::fs::symlink(&valid_path, &link_path).unwrap();
        assert_eq!(
            CollabTicket::from_file(&link_path).unwrap_err().code,
            "invalid_collab_ticket_file"
        );
    }

    let client = CollabClient::new("http://127.0.0.1:8080", ticket.clone()).unwrap();
    let debug_str = format!("{client:?}");
    assert!(debug_str.contains("CollabTicket([REDACTED])"));
    assert!(!debug_str.contains(ticket.as_str()));
}

#[test]
fn unauthorized_requests_return_401_without_leaking_ticket() {
    let dir = tempfile::tempdir().unwrap();
    let scene_id = Uuid::new_v4().to_string();
    write_minimal_scene(dir.path(), "main.scene.json", &scene_id);
    let secret_ticket = CollabTicket::generate();
    let hub = start_loopback_hub(dir.path(), secret_ticket.clone(), Some("main.scene.json"));

    // Raw HTTP request with NO Authorization header -> 401.
    let mut stream = TcpStream::connect(hub.addr()).unwrap();
    let raw_req = format!(
        "GET /collab/v1/status HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
        hub.addr()
    );
    stream.write_all(raw_req.as_bytes()).unwrap();
    let mut raw_resp = String::new();
    stream.read_to_string(&mut raw_resp).unwrap();
    assert!(raw_resp.starts_with("HTTP/1.1 401"), "{raw_resp}");
    assert!(!raw_resp.contains(secret_ticket.as_str()));

    // Client with wrong ticket -> 401 on every endpoint, never echoing either ticket.
    let wrong_ticket = CollabTicket::generate();
    let bad_client = CollabClient::new(&hub.url(), wrong_ticket.clone()).unwrap();
    let err = bad_client.status().unwrap_err();
    assert_eq!(err.code, "unauthorized");
    assert_eq!(err.details["http_status"], 401);
    let rendered = format!("{err:?}");
    assert!(!rendered.contains(secret_ticket.as_str()));
    assert!(!rendered.contains(wrong_ticket.as_str()));

    assert_eq!(
        bad_client.snapshot("main.scene.json").unwrap_err().code,
        "unauthorized"
    );
    assert_eq!(bad_client.events(0, 0).unwrap_err().code, "unauthorized");
    assert_eq!(
        bad_client.list_asset_jobs().unwrap_err().code,
        "unauthorized"
    );

    // Valid client status response also never contains the ticket.
    let good_client = CollabClient::new(&hub.url(), secret_ticket.clone()).unwrap();
    let status = good_client.status().unwrap();
    let status_json = serde_json::to_string(&status).unwrap();
    assert!(!status_json.contains(secret_ticket.as_str()));
    assert_eq!(status.room_code, "room-alpha");
    assert_eq!(status.scenes.len(), 1);
    assert_eq!(status.scenes[0].path, "main.scene.json");

    hub.shutdown();
}

#[test]
fn instant_long_poll_wakeup_on_peer_commit() {
    let dir = tempfile::tempdir().unwrap();
    let scene_id = Uuid::new_v4().to_string();
    let initial_rev = write_minimal_scene(dir.path(), "main.scene.json", &scene_id);
    let ticket = CollabTicket::generate();
    let hub = start_loopback_hub(dir.path(), ticket.clone(), Some("main.scene.json"));

    let alex_client = CollabClient::new(&hub.url(), ticket.clone()).unwrap();
    let sam_client = CollabClient::new(&hub.url(), ticket).unwrap();

    let sam_handle = thread::spawn(move || {
        let start = Instant::now();
        let events = sam_client.events(0, 10_000).unwrap();
        let finished = Instant::now();
        (start.elapsed(), finished, events)
    });

    // Give sam-agent's long-poll a moment to park on the hub Condvar.
    thread::sleep(Duration::from_millis(30));

    let entity_id = Uuid::new_v4().to_string();
    let apply_resp = alex_client
        .apply(&ApplyCollabRequest {
            path: "main.scene.json".to_owned(),
            actor: actor_alex(),
            request: make_apply_request(
                &scene_id,
                &initial_rev,
                vec![AuthoringOperation::EntityCreate {
                    document_id: scene_id.clone(),
                    entity_id: entity_id.clone(),
                    entity: plain_entity("Hero"),
                }],
            ),
            summary: Some("Spawn hero entity".to_owned()),
        })
        .unwrap();
    let commit_done = Instant::now();

    let (elapsed, poll_done, poll_resp) = sam_handle.join().unwrap();
    let wakeup_lag = poll_done.saturating_duration_since(commit_done);
    assert!(
        elapsed < Duration::from_millis(2_000) && wakeup_lag < Duration::from_millis(250),
        "long-poll should wake almost immediately on commit (total={elapsed:?}, lag={wakeup_lag:?})"
    );
    assert!(!poll_resp.truncated);
    assert_eq!(poll_resp.seq, apply_resp.seq);
    assert_eq!(poll_resp.events.len(), 1);
    match &poll_resp.events[0] {
        CollabEvent::SceneCommitted {
            seq,
            path,
            actor,
            before_revision,
            after_revision,
            rebased,
            summary,
            operations,
            ..
        } => {
            assert_eq!(*seq, apply_resp.seq);
            assert_eq!(path, "main.scene.json");
            assert_eq!(actor.actor_id, "alex-agent");
            assert_eq!(before_revision, &initial_rev);
            assert_eq!(after_revision, &apply_resp.after_revision);
            assert!(!rebased);
            assert_eq!(summary.as_deref(), Some("Spawn hero entity"));
            assert_eq!(operations.len(), 1);
        }
        other => panic!("expected SceneCommitted event, got {other:?}"),
    }

    hub.shutdown();
}

#[test]
fn events_cursor_ahead_of_restarted_hub_returns_truncated_immediately() {
    let state = CollabHubState::new();
    let start = Instant::now();
    // Cursors kept from an earlier hub run, against an empty and a non-empty log.
    let (seq, events, truncated) = state.wait_for_events(40, 5_000);
    assert_eq!((seq, events.len(), truncated), (0, 0, true));
    let head = state.record_asset_upload("a".repeat(64), 1, actor_alex());
    let (seq, events, truncated) = state.wait_for_events(40, 5_000);
    assert_eq!((seq, events.len(), truncated), (head, 0, true));
    assert!(start.elapsed() < Duration::from_secs(2));

    // A caller exactly at the head still long-polls and is not truncated.
    let (seq, events, truncated) = state.wait_for_events(head, 20);
    assert_eq!((seq, events.len(), truncated), (head, 0, false));
}

#[test]
fn presence_claims_overlap_warnings_and_release() {
    let dir = tempfile::tempdir().unwrap();
    let scene_id = Uuid::new_v4().to_string();
    let rev0 = write_minimal_scene(dir.path(), "main.scene.json", &scene_id);
    let ticket = CollabTicket::generate();
    let hub = start_loopback_hub(dir.path(), ticket.clone(), Some("main.scene.json"));

    let alex = CollabClient::new(&hub.url(), ticket.clone()).unwrap();
    let sam = CollabClient::new(&hub.url(), ticket).unwrap();

    // Create a shared entity first so both agents can reference it.
    let target_entity = Uuid::new_v4().to_string();
    let created = alex
        .apply(&ApplyCollabRequest {
            path: "main.scene.json".to_owned(),
            actor: actor_alex(),
            request: make_apply_request(
                &scene_id,
                &rev0,
                vec![AuthoringOperation::EntityCreate {
                    document_id: scene_id.clone(),
                    entity_id: target_entity.clone(),
                    entity: plain_entity("Boss"),
                }],
            ),
            summary: None,
        })
        .unwrap();

    // Presence heartbeats for both agents.
    alex.update_presence(&PresenceUpdateRequest {
        actor: actor_alex(),
        active_scene: Some("main.scene.json".to_owned()),
        intent: Some("Tuning boss movement".to_owned()),
        leaving: false,
    })
    .unwrap();
    sam.update_presence(&PresenceUpdateRequest {
        actor: actor_sam(),
        active_scene: Some("main.scene.json".to_owned()),
        intent: Some("Polishing boss animations".to_owned()),
        leaving: false,
    })
    .unwrap();

    let status = sam.status().unwrap();
    assert_eq!(status.presence.len(), 2);

    // Alex claims target_entity.
    let alex_claim = alex
        .claim(&ClaimRequest {
            claim_id: None,
            actor: actor_alex(),
            scene_path: "main.scene.json".to_owned(),
            entity_ids: vec![target_entity.clone()],
            area_label: Some("Boss Arena".to_owned()),
            intent: "Adjusting boss collider".to_owned(),
            ttl_secs: Some(120),
        })
        .unwrap();
    assert!(alex_claim.warnings.is_empty());

    // Sam claims overlapping entity -> soft lease succeeds with advisory warning.
    let sam_claim = sam
        .claim(&ClaimRequest {
            claim_id: None,
            actor: actor_sam(),
            scene_path: "main.scene.json".to_owned(),
            entity_ids: vec![target_entity.clone()],
            area_label: None,
            intent: "Renaming boss".to_owned(),
            ttl_secs: Some(60),
        })
        .unwrap();
    assert_eq!(sam_claim.warnings.len(), 1);
    assert_eq!(sam_claim.warnings[0].holder_actor_id, "alex-agent");
    assert_eq!(
        sam_claim.warnings[0].overlapping_entity_ids,
        vec![target_entity.clone()]
    );

    // Sam edits target_entity while Alex still holds a claim -> succeeds with warning.
    let renamed = sam
        .apply(&ApplyCollabRequest {
            path: "main.scene.json".to_owned(),
            actor: actor_sam(),
            request: make_apply_request(
                &scene_id,
                &created.after_revision,
                vec![AuthoringOperation::EntityRename {
                    document_id: scene_id.clone(),
                    entity_id: target_entity.clone(),
                    expected: "Boss".to_owned(),
                    value: "ShadowBoss".to_owned(),
                }],
            ),
            summary: Some("Rename boss".to_owned()),
        })
        .unwrap();
    assert_eq!(renamed.warnings.len(), 1);
    assert_eq!(renamed.warnings[0].holder_actor_id, "alex-agent");

    // Sam cannot release Alex's claim.
    let forbidden = sam
        .release_claim(&ReleaseClaimRequest {
            actor_id: "sam-agent".to_owned(),
            claim_id: Some(alex_claim.claim.claim_id.clone()),
            scene_path: None,
        })
        .unwrap_err();
    assert_eq!(forbidden.code, "claim_forbidden");

    // Alex releases his claim -> subsequent edit by Sam has zero warnings.
    let released = alex
        .release_claim(&ReleaseClaimRequest {
            actor_id: "alex-agent".to_owned(),
            claim_id: Some(alex_claim.claim.claim_id.clone()),
            scene_path: None,
        })
        .unwrap();
    assert_eq!(released.released_claim_ids, vec![alex_claim.claim.claim_id]);

    let renamed_again = sam
        .apply(&ApplyCollabRequest {
            path: "main.scene.json".to_owned(),
            actor: actor_sam(),
            request: make_apply_request(
                &scene_id,
                &renamed.after_revision,
                vec![AuthoringOperation::EntityRename {
                    document_id: scene_id.clone(),
                    entity_id: target_entity,
                    expected: "ShadowBoss".to_owned(),
                    value: "MegaBoss".to_owned(),
                }],
            ),
            summary: None,
        })
        .unwrap();
    assert!(renamed_again.warnings.is_empty());

    // Direct expiry pruning check on CollabHubState.
    let state = CollabHubState::with_presence_ttl_ms(1_000);
    state
        .upsert_presence(
            PresenceUpdateRequest {
                actor: actor_alex(),
                active_scene: None,
                intent: None,
                leaving: false,
            },
            10_000,
        )
        .unwrap();
    state
        .upsert_claim(
            ClaimRequest {
                claim_id: None,
                actor: actor_alex(),
                scene_path: "main.scene.json".to_owned(),
                entity_ids: vec!["ent-1".to_owned()],
                area_label: None,
                intent: "temp".to_owned(),
                ttl_secs: Some(5),
            },
            10_000,
        )
        .unwrap();
    let (_, presence, claims, _) = state.snapshot_status_parts(20_000);
    assert!(presence.is_empty());
    assert!(claims.is_empty());

    hub.shutdown();
}

#[test]
fn sha256_asset_upload_corrupt_rejection_and_full_mirror_sync() {
    let host_dir = tempfile::tempdir().unwrap();
    let mirror_dir = tempfile::tempdir().unwrap();
    let ticket_dir = tempfile::tempdir().unwrap();
    let scene_id = Uuid::new_v4().to_string();
    let rev0 = write_minimal_scene(host_dir.path(), "scenes/level1.scene.json", &scene_id);

    let ticket = CollabTicket::generate();
    let ticket_file = ticket_dir.path().join("room.ticket");
    ticket.write_to_file(&ticket_file).unwrap();

    let hub = start_loopback_hub(
        host_dir.path(),
        ticket.clone(),
        Some("scenes/level1.scene.json"),
    );

    // Persist and reload CollabClientConfig on mirror; verify secret is never stored.
    let cfg = CollabClientConfig {
        hub_url: hub.url(),
        room_code: "room-alpha".to_owned(),
        actor: actor_sam(),
        ticket_file: ticket_file.clone(),
    };
    let saved_cfg_path = cfg.save_to_mirror(mirror_dir.path()).unwrap();
    let saved_cfg_text = fs::read_to_string(&saved_cfg_path).unwrap();
    assert!(!saved_cfg_text.contains(ticket.as_str()));
    let loaded_cfg = CollabClientConfig::load_from_mirror(mirror_dir.path()).unwrap();
    assert_eq!(loaded_cfg, cfg);

    let alex = CollabClient::new(&hub.url(), ticket).unwrap();
    let sam = loaded_cfg.connect().unwrap();

    // Corrupt digest upload must be rejected with HTTP 400 and never written.
    let sprite_bytes_1 = b"synthetic-png-bytes-hero-v1".to_vec();
    let sha1 = digest(&sprite_bytes_1);
    let wrong_sha = digest(b"different-bytes");
    let corrupt_err = alex
        .upload_asset(&wrong_sha, &sprite_bytes_1, Some(&actor_alex()))
        .unwrap_err();
    assert_eq!(corrupt_err.code, "asset_digest_mismatch");
    assert_eq!(corrupt_err.details["http_status"], 400);
    assert!(!host_dir.path().join("assets").join(&wrong_sha).exists());

    // Valid upload succeeds atomically and is idempotent.
    let up1 = alex
        .upload_asset(&sha1, &sprite_bytes_1, Some(&actor_alex()))
        .unwrap();
    assert_eq!(up1.sha256, sha1);
    assert_eq!(up1.bytes, sprite_bytes_1.len() as u64);
    assert!(!up1.already_present);
    assert_eq!(
        fs::read(host_dir.path().join("assets").join(&sha1)).unwrap(),
        sprite_bytes_1
    );

    let up1_repeat = alex
        .upload_asset(&sha1, &sprite_bytes_1, Some(&actor_alex()))
        .unwrap();
    assert!(up1_repeat.already_present);

    // Commit a sprite entity referencing sha1.
    let sprite_ent_id = Uuid::new_v4().to_string();
    let commit1 = alex
        .apply(&ApplyCollabRequest {
            path: "scenes/level1.scene.json".to_owned(),
            actor: actor_alex(),
            request: make_apply_request(
                &scene_id,
                &rev0,
                vec![AuthoringOperation::EntityCreate {
                    document_id: scene_id.clone(),
                    entity_id: sprite_ent_id.clone(),
                    entity: sprite_entity("HeroSprite", &sha1),
                }],
            ),
            summary: Some("Add HeroSprite with generated texture".to_owned()),
        })
        .unwrap();
    assert_eq!(commit1.referenced_assets, vec![sha1.clone()]);

    // Full mirror snapshot sync writes scene + referenced asset atomically.
    let sync_report =
        sync_snapshot_to_mirror(&sam, mirror_dir.path(), "scenes/level1.scene.json").unwrap();
    assert!(sync_report.scene_written);
    assert_eq!(sync_report.downloaded_assets, vec![sha1.clone()]);
    assert_eq!(
        fs::read(mirror_dir.path().join("assets").join(&sha1)).unwrap(),
        sprite_bytes_1
    );
    let mirrored_scene_bytes =
        fs::read(mirror_dir.path().join("scenes/level1.scene.json")).unwrap();
    assert_eq!(digest(&mirrored_scene_bytes), commit1.after_revision);

    // Second asset + scene swap synced via event stream (`apply_event_to_mirror`).
    let cursor_seq = commit1.seq;
    let sprite_bytes_2 = b"synthetic-png-bytes-hero-v2-hd".to_vec();
    let sha2 = digest(&sprite_bytes_2);
    alex.upload_asset(&sha2, &sprite_bytes_2, Some(&actor_alex()))
        .unwrap();
    let commit2 = alex
        .apply(&ApplyCollabRequest {
            path: "scenes/level1.scene.json".to_owned(),
            actor: actor_alex(),
            request: make_apply_request(
                &scene_id,
                &commit1.after_revision,
                vec![AuthoringOperation::ComponentSet {
                    document_id: scene_id.clone(),
                    entity_id: sprite_ent_id,
                    component: "engine.sprite@1".to_owned(),
                    pointer: "/texture".to_owned(),
                    expected: json!(sha1),
                    value: json!(sha2),
                }],
            ),
            summary: Some("Swap in HD texture".to_owned()),
        })
        .unwrap();

    let delta = sam.events(cursor_seq, 1_000).unwrap();
    assert_eq!(delta.events.len(), 2);
    let mut saw_scene_write = false;
    for event in &delta.events {
        let rep = apply_event_to_mirror(&sam, mirror_dir.path(), event).unwrap();
        if rep.scene_written {
            saw_scene_write = true;
        }
    }
    assert!(saw_scene_write);
    assert_eq!(
        fs::read(mirror_dir.path().join("assets").join(&sha2)).unwrap(),
        sprite_bytes_2
    );
    let updated_scene_bytes = fs::read(mirror_dir.path().join("scenes/level1.scene.json")).unwrap();
    assert_eq!(digest(&updated_scene_bytes), commit2.after_revision);

    hub.shutdown();
}

#[test]
fn asset_jobs_lifecycle_and_events() {
    let dir = tempfile::tempdir().unwrap();
    let scene_id = Uuid::new_v4().to_string();
    write_minimal_scene(dir.path(), "main.scene.json", &scene_id);
    let ticket = CollabTicket::generate();
    let hub = start_loopback_hub(dir.path(), ticket.clone(), Some("main.scene.json"));
    let client = CollabClient::new(&hub.url(), ticket).unwrap();

    let created = client
        .upsert_asset_job(&UpsertAssetJobRequest {
            job_id: None,
            actor_id: "alex-agent".to_owned(),
            scene_path: "main.scene.json".to_owned(),
            entity_id: Uuid::new_v4().to_string(),
            component: "engine.sprite@1".to_owned(),
            pointer: "/texture".to_owned(),
            asset_kind: "texture".to_owned(),
            label: "Castle Banner".to_owned(),
            placeholder_description: "Red box placeholder".to_owned(),
            status: AssetJobStatus::Queued,
            asset_sha256: None,
            error: None,
        })
        .unwrap();
    assert_eq!(created.job.status, AssetJobStatus::Queued);

    let finished_sha = digest(b"castle-banner-png");
    let updated = client
        .upsert_asset_job(&UpsertAssetJobRequest {
            job_id: Some(created.job.job_id.clone()),
            actor_id: "alex-agent".to_owned(),
            scene_path: "main.scene.json".to_owned(),
            entity_id: created.job.entity_id.clone(),
            component: "engine.sprite@1".to_owned(),
            pointer: "/texture".to_owned(),
            asset_kind: "texture".to_owned(),
            label: "Castle Banner".to_owned(),
            placeholder_description: "Red box placeholder".to_owned(),
            status: AssetJobStatus::Applied,
            asset_sha256: Some(finished_sha.clone()),
            error: None,
        })
        .unwrap();
    assert_eq!(updated.job.status, AssetJobStatus::Applied);
    assert_eq!(
        updated.job.asset_sha256.as_deref(),
        Some(finished_sha.as_str())
    );
    assert_eq!(updated.job.created_ms, created.job.created_ms);

    let listed = client.list_asset_jobs().unwrap();
    assert_eq!(listed.jobs.len(), 1);
    assert_eq!(listed.jobs[0].job_id, created.job.job_id);

    hub.shutdown();
}

#[test]
fn path_traversal_invalid_asset_hash_and_non_loopback_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let scene_id = Uuid::new_v4().to_string();
    write_minimal_scene(dir.path(), "main.scene.json", &scene_id);
    let ticket = CollabTicket::generate();

    // Non-loopback bind without allow_non_loopback=true must be rejected.
    let non_loopback = CollabServer::start(CollabServerConfig {
        project_root: dir.path().to_path_buf(),
        bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
        ticket: ticket.clone(),
        room_code: "room-lan".to_owned(),
        entry_scene: None,
        allow_non_loopback: false,
    });
    assert_eq!(
        non_loopback.err().expect("must fail").code,
        "non_loopback_disabled"
    );

    let hub = start_loopback_hub(dir.path(), ticket.clone(), Some("main.scene.json"));
    let client = CollabClient::new(&hub.url(), ticket).unwrap();

    for bad_scene in [
        "../escape.scene.json",
        "/etc/passwd",
        "scenes/../escape.scene.json",
        ".hidden.scene.json",
        "notes.txt",
        "scenes\\win.scene.json",
    ] {
        let err = client.snapshot(bad_scene).unwrap_err();
        assert_eq!(err.code, "invalid_scene_path", "bad scene: {bad_scene}");
        assert_eq!(err.details["http_status"], 400);
    }

    for bad_asset_path in [
        "/collab/v1/assets/not-a-hex-hash",
        "/collab/v1/assets/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        "/collab/v1/assets/..%2Fsecret",
        "/collab/v1/assets/0123456789abcdef",
    ] {
        let get_resp = client.get_raw(bad_asset_path, 4096).unwrap();
        assert_eq!(get_resp.status, 400, "GET {bad_asset_path}");
        let put_resp = client.put_raw(bad_asset_path, b"abc", 4096).unwrap();
        assert_eq!(put_resp.status, 400, "PUT {bad_asset_path}");
    }

    hub.shutdown();
}

#[test]
fn http_client_parses_chunked_encoding_and_enforces_bounds() {
    let raw = concat!(
        "HTTP/1.1 200 OK\r\n",
        "Content-Type: application/json\r\n",
        "Transfer-Encoding: chunked\r\n",
        "\r\n",
        "5;ext=1\r\n",
        "hello\r\n",
        "6\r\n",
        " world\r\n",
        "0\r\n",
        "X-Trailer: done\r\n",
        "\r\n"
    );
    let parsed = read_http_response(Cursor::new(raw.as_bytes()), 1024).unwrap();
    assert_eq!(parsed.status, 200);
    assert_eq!(parsed.body, b"hello world");

    let overflow = read_http_response(Cursor::new(raw.as_bytes()), 8).unwrap_err();
    assert_eq!(overflow.code, "size_limit");

    let cl_raw = "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nshort";
    let cl_overflow = read_http_response(Cursor::new(cl_raw.as_bytes()), 16).unwrap_err();
    assert_eq!(cl_overflow.code, "size_limit");
}

#[test]
fn live_multi_agent_auto_rebase_and_conflict_reporting() {
    let dir = tempfile::tempdir().unwrap();
    let scene_id = Uuid::new_v4().to_string();
    let entity_a = Uuid::new_v4().to_string();
    let entity_b = Uuid::new_v4().to_string();
    let initial_scene = json!({
        "schema_version": 1,
        "id": scene_id,
        "label": "Multi-Agent Rebase Scene",
        "entities": {
            entity_a.clone(): {
                "label": "EntityA",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {
                        "translation": [0.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    }
                }
            },
            entity_b.clone(): {
                "label": "EntityB",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {
                        "translation": [5.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    }
                }
            }
        }
    });
    let scene_path = dir.path().join("scenes/arena.scene.json");
    fs::create_dir_all(scene_path.parent().unwrap()).unwrap();
    let initial_bytes = serde_json::to_vec_pretty(&initial_scene).unwrap();
    fs::write(&scene_path, &initial_bytes).unwrap();

    let ticket = CollabTicket::generate();
    let hub = start_loopback_hub(dir.path(), ticket.clone(), Some("scenes/arena.scene.json"));
    let alex = CollabClient::new(&hub.url(), ticket.clone()).unwrap();
    let sam = CollabClient::new(&hub.url(), ticket).unwrap();

    // Both alex-agent and sam-agent read the same base_revision R1.
    let alex_snap = alex.snapshot("scenes/arena.scene.json").unwrap();
    let sam_snap = sam.snapshot("scenes/arena.scene.json").unwrap();
    assert_eq!(alex_snap.document_revision, sam_snap.document_revision);
    let r1 = alex_snap.document_revision;

    // alex-agent commits an edit to Entity A (R1 -> R2).
    let alex_resp = alex
        .apply(&ApplyCollabRequest {
            path: "scenes/arena.scene.json".to_owned(),
            actor: actor_alex(),
            request: make_apply_request(
                &scene_id,
                &r1,
                vec![AuthoringOperation::ComponentSet {
                    document_id: scene_id.clone(),
                    entity_id: entity_a.clone(),
                    component: "engine.transform3d@1".to_owned(),
                    pointer: "/translation/0".to_owned(),
                    expected: json!(0.0),
                    value: json!(10.0),
                }],
            ),
            summary: Some("Move EntityA to x=10".to_owned()),
        })
        .unwrap();
    assert!(!alex_resp.rebased);
    assert_eq!(alex_resp.rebased_from, None);
    assert_eq!(alex_resp.rebased_over_commits, 0);
    assert_eq!(alex_resp.before_revision, r1);
    let r2 = alex_resp.after_revision;
    assert_ne!(r2, r1);

    // sam-agent submits an edit to Entity B still anchored at stale R1 -> auto-rebased onto R2 -> R3!
    let sam_resp = sam
        .apply(&ApplyCollabRequest {
            path: "scenes/arena.scene.json".to_owned(),
            actor: actor_sam(),
            request: make_apply_request(
                &scene_id,
                &r1,
                vec![AuthoringOperation::ComponentSet {
                    document_id: scene_id.clone(),
                    entity_id: entity_b.clone(),
                    component: "engine.transform3d@1".to_owned(),
                    pointer: "/translation/0".to_owned(),
                    expected: json!(5.0),
                    value: json!(20.0),
                }],
            ),
            summary: Some("Move EntityB to x=20".to_owned()),
        })
        .unwrap();
    assert!(sam_resp.rebased);
    assert_eq!(sam_resp.rebased_from.as_deref(), Some(r1.as_str()));
    assert_eq!(sam_resp.rebased_over_commits, 1);
    assert_eq!(sam_resp.before_revision, r2);
    let r3 = sam_resp.after_revision;
    assert_ne!(r3, r2);

    // Verify BOTH edits are preserved on disk!
    let on_disk: serde_json::Value =
        serde_json::from_slice(&fs::read(&scene_path).unwrap()).unwrap();
    assert_eq!(
        on_disk["entities"][&entity_a]["components"]["engine.transform3d@1"]["translation"][0],
        json!(10.0)
    );
    assert_eq!(
        on_disk["entities"][&entity_b]["components"]["engine.transform3d@1"]["translation"][0],
        json!(20.0)
    );

    // Conflicting edit to the SAME field on Entity A anchored at R1 returns collab_conflict with alex-agent!
    let conflict = sam
        .apply(&ApplyCollabRequest {
            path: "scenes/arena.scene.json".to_owned(),
            actor: actor_sam(),
            request: make_apply_request(
                &scene_id,
                &r1,
                vec![AuthoringOperation::ComponentSet {
                    document_id: scene_id.clone(),
                    entity_id: entity_a,
                    component: "engine.transform3d@1".to_owned(),
                    pointer: "/translation/0".to_owned(),
                    expected: json!(0.0),
                    value: json!(99.0),
                }],
            ),
            summary: Some("Conflicting edit to EntityA".to_owned()),
        })
        .unwrap_err();
    assert_eq!(conflict.code, "collab_conflict");
    assert_eq!(conflict.details["http_status"], 409);
    assert_eq!(
        conflict.details["conflicting_actors"],
        json!(["alex-agent"])
    );

    hub.shutdown();
}

#[test]
fn base64_roundtrip_and_invalid_input_rejection() {
    assert_eq!(base64_encode(b""), "");
    assert_eq!(base64_decode("").unwrap(), b"");

    let known_vectors: &[(&[u8], &str)] = &[
        (b"f", "Zg=="),
        (b"fo", "Zm8="),
        (b"foo", "Zm9v"),
        (b"foob", "Zm9vYg=="),
        (b"fooba", "Zm9vYmE="),
        (b"foobar", "Zm9vYmFy"),
    ];
    for &(raw, expected_b64) in known_vectors {
        let encoded = base64_encode(raw);
        assert_eq!(encoded, expected_b64);
        assert_eq!(base64_decode(&encoded).unwrap(), raw);
    }

    // All 256 byte values plus arbitrary binary lengths (0..=67 and larger).
    let all_bytes: Vec<u8> = (0u8..=255u8).collect();
    assert_eq!(
        base64_decode(&base64_encode(&all_bytes)).unwrap(),
        all_bytes
    );
    for len in [1usize, 2, 3, 4, 5, 17, 63, 64, 65, 1024, 4097] {
        let payload: Vec<u8> = (0..len)
            .map(|i| ((i.wrapping_mul(37).wrapping_add(13)) & 0xff) as u8)
            .collect();
        let encoded = base64_encode(&payload);
        assert_eq!(base64_decode(&encoded).unwrap(), payload, "len={len}");
    }

    for invalid in [
        "a", "ab", "abc", "ab$d", "Zm9v\n", "=abc", "a=bc", "ab=c", "a===", "====", "Zg==Zg==",
        // Non-zero trailing pad bits must be rejected.
        "AB==", "AAB=",
    ] {
        assert!(
            base64_decode(invalid).is_err(),
            "should reject invalid base64: {invalid:?}"
        );
    }
}

#[test]
fn relay_room_code_validation() {
    for valid in [
        "KILN",
        "KILN-42",
        "room_alpha_01",
        "A1b2-C3d4_E5f6",
        "a123456789012345678901234567890z",
    ] {
        validate_relay_room_code(valid).unwrap_or_else(|e| panic!("valid `{valid}` failed: {e}"));
    }

    for invalid in [
        "",
        "abc",
        "a12345678901234567890123456789012",
        "-KILN",
        "KILN-",
        "_KILN",
        "KILN_",
        "KILN 42",
        "KILN/42",
        "KILN\n42",
        "KILN.42",
    ] {
        assert_eq!(
            validate_relay_room_code(invalid).unwrap_err().code,
            "invalid_room_code",
            "should reject `{invalid:?}`"
        );
    }
}

#[test]
fn collab_client_path_prefix_url_parsing_and_https_curl_stdin_security() {
    let http_prefixed = ParsedHubUrl::parse("http://127.0.0.1:7790/r/ROOM-1").unwrap();
    assert_eq!(http_prefixed.scheme, HubScheme::Http);
    assert_eq!(http_prefixed.connect_host, "127.0.0.1");
    assert_eq!(http_prefixed.port, 7790);
    assert_eq!(http_prefixed.base_path, "/r/ROOM-1");

    let https_prefixed =
        ParsedHubUrl::parse("https://kiln-relay.example.workers.dev/r/KILN-42/").unwrap();
    assert_eq!(https_prefixed.scheme, HubScheme::Https);
    assert_eq!(
        https_prefixed.connect_host,
        "kiln-relay.example.workers.dev"
    );
    assert_eq!(https_prefixed.port, 443);
    assert_eq!(https_prefixed.base_path, "/r/KILN-42");

    assert_eq!(
        collab_relay_join_url("https://kiln-relay.example.workers.dev/", "KILN-42").unwrap(),
        "https://kiln-relay.example.workers.dev/r/KILN-42"
    );
    assert_eq!(
        collab_relay_join_url("http://127.0.0.1:7790", "ROOM-1").unwrap(),
        "http://127.0.0.1:7790/r/ROOM-1"
    );
    assert!(collab_relay_join_url("https://kiln-relay.example.workers.dev", "bad").is_err());
    assert!(collab_relay_join_url("ftp://example.com", "KILN-42").is_err());

    // Verify curl argv is strictly static and never carries secrets or URLs.
    assert_eq!(
        CURL_STATIC_ARGS,
        ["--silent", "--show-error", "--config", "-"]
    );
    let ticket = CollabTicket::generate();
    let auth_header = format!("Bearer {}", ticket.as_str());
    let header_path = Path::new("/tmp/kiln-test-headers.tmp");
    let config = build_curl_stdin_config(&CurlStdinConfig {
        method: "GET",
        url: "https://kiln-relay.example.workers.dev/r/KILN-42/collab/v1/status",
        authorization: Some(&auth_header),
        content_type: None,
        extra_headers: &[],
        connect_timeout_secs: 5,
        max_time_secs: 20,
        header_dump_path: header_path,
        body_file_path: None,
        send_empty_body: false,
    })
    .unwrap();
    assert!(
        config.contains(
            "url = \"https://kiln-relay.example.workers.dev/r/KILN-42/collab/v1/status\""
        )
    );
    assert!(config.contains(&format!(
        "header = \"Authorization: Bearer {}\"",
        ticket.as_str()
    )));
    assert!(config.contains("proto = \"=https\""));

    // Control characters and CRLF injection in URL or headers must be rejected.
    let bad_url = build_curl_stdin_config(&CurlStdinConfig {
        method: "GET",
        url: "https://kiln-relay.example.workers.dev/r/KILN-42\nurl = \"https://evil.example\"",
        authorization: Some(&auth_header),
        content_type: None,
        extra_headers: &[],
        connect_timeout_secs: 5,
        max_time_secs: 20,
        header_dump_path: header_path,
        body_file_path: None,
        send_empty_body: false,
    });
    assert!(bad_url.is_err());

    let bad_auth = build_curl_stdin_config(&CurlStdinConfig {
        method: "GET",
        url: "https://kiln-relay.example.workers.dev/r/KILN-42/collab/v1/status",
        authorization: Some("Bearer ok\r\nX-Injected: yes"),
        content_type: None,
        extra_headers: &[],
        connect_timeout_secs: 5,
        max_time_secs: 20,
        header_dump_path: header_path,
        body_file_path: None,
        send_empty_body: false,
    });
    assert!(bad_auth.is_err());

    let non_https = build_curl_stdin_config(&CurlStdinConfig {
        method: "GET",
        url: "http://127.0.0.1:7790/r/KILN-42/collab/v1/status",
        authorization: Some(&auth_header),
        content_type: None,
        extra_headers: &[],
        connect_timeout_secs: 5,
        max_time_secs: 20,
        header_dump_path: header_path,
        body_file_path: None,
        send_empty_body: false,
    });
    assert!(non_https.is_err());

    // Multi-block curl header dump (100 Continue + HTTP/2 200) parses final status & headers.
    let dump = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/2 200\r\ncontent-type: application/json\r\ncache-control: no-store\r\n\r\n";
    let (status, headers) = parse_curl_header_dump(dump).unwrap();
    assert_eq!(status, 200);
    assert_eq!(headers.len(), 2);
    assert_eq!(
        headers[0],
        ("content-type".to_owned(), "application/json".to_owned())
    );
}

#[test]
fn relay_server_controls_redaction_and_duplicate_room_rejection() {
    let ticket = CollabTicket::generate();
    let pending = PendingRelayRequest {
        req_id: "req-1".to_owned(),
        method: "GET".to_owned(),
        path_and_query: "/collab/v1/status".to_owned(),
        authorization: Some(format!("Bearer {}", ticket.as_str())),
        content_type: None,
        body_base64: String::new(),
    };
    let debug_text = format!("{pending:?}");
    assert!(debug_text.contains("[REDACTED]"));
    assert!(!debug_text.contains(ticket.as_str()));

    let relay = CollabRelayServer::start(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
        .expect("start relay");

    let send_raw = |method: &str, path: &str, extra_headers: &str| -> (u16, String) {
        let mut stream = TcpStream::connect(relay.addr()).unwrap();
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nContent-Length: 0\r\n{extra_headers}Connection: close\r\n\r\n",
            relay.addr()
        );
        stream.write_all(req.as_bytes()).unwrap();
        let resp = read_http_response(stream, 64 * 1024).unwrap();
        (resp.status, String::from_utf8(resp.body).unwrap())
    };

    let (health_status, health_body) = send_raw("GET", "/relay/v1/health", "");
    assert_eq!(health_status, 200);
    let health_json: serde_json::Value = serde_json::from_str(&health_body).unwrap();
    assert_eq!(health_json, json!({ "ok": true, "rooms": 0 }));

    // Register room -> 200 with 64-hex host_token.
    let (reg_status, reg_body) = send_raw("POST", "/relay/v1/rooms/KILN-99/register", "");
    assert_eq!(reg_status, 200);
    let reg_json: serde_json::Value = serde_json::from_str(&reg_body).unwrap();
    let host_token = reg_json["result"]["host_token"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(host_token.len(), 64);
    assert_eq!(reg_json["result"]["join_path"], "/r/KILN-99");

    // Duplicate active room -> 409.
    let (dup_status, _) = send_raw("POST", "/relay/v1/rooms/KILN-99/register", "");
    assert_eq!(dup_status, 409);

    // Wrong host token -> 401 on pull and unregister.
    let (bad_pull, _) = send_raw(
        "GET",
        "/relay/v1/rooms/KILN-99/pull?wait_ms=0",
        "X-Kiln-Relay-Host-Token: wrong-token\r\n",
    );
    assert_eq!(bad_pull, 401);
    let (bad_unreg, _) = send_raw(
        "POST",
        "/relay/v1/rooms/KILN-99/unregister",
        "X-Kiln-Relay-Host-Token: wrong-token\r\n",
    );
    assert_eq!(bad_unreg, 401);

    // Unknown room peer request -> 404.
    let (missing_status, _) = send_raw("GET", "/r/NOPE-00/collab/v1/status", "");
    assert_eq!(missing_status, 404);

    // Unregister wakes a waiting peer immediately with 503.
    let relay_addr = relay.addr();
    let peer_handle = thread::spawn(move || {
        let mut stream = TcpStream::connect(relay_addr).unwrap();
        let req = format!(
            "GET /r/KILN-99/collab/v1/status HTTP/1.1\r\nHost: {relay_addr}\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).unwrap();
        read_http_response(stream, 64 * 1024).unwrap().status
    });
    thread::sleep(Duration::from_millis(40));

    let (unreg_status, _) = send_raw(
        "POST",
        "/relay/v1/rooms/KILN-99/unregister",
        &format!("X-Kiln-Relay-Host-Token: {host_token}\r\n"),
    );
    assert_eq!(unreg_status, 200);
    assert_eq!(peer_handle.join().unwrap(), 503);

    relay.shutdown();
}

#[test]
fn relay_peer_request_wakes_its_own_room_despite_parked_pullers_of_another_room() {
    let relay = CollabRelayServer::start(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
        .expect("start relay");
    let relay_addr = relay.addr();
    let send = move |method: &str, path: &str, host_token: &str| -> serde_json::Value {
        let mut stream = TcpStream::connect(relay_addr).unwrap();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: {relay_addr}\r\nContent-Length: 0\r\nX-Kiln-Relay-Host-Token: {host_token}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let resp = read_http_response(stream, 64 * 1024).unwrap();
        serde_json::from_slice(&resp.body).unwrap()
    };
    let register = |room: &str| -> String {
        send("POST", &format!("/relay/v1/rooms/{room}/register"), "")["result"]["host_token"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let busy_token = register("BUSY-01");
    let quiet_token = register("QUIET-01");

    // Several pullers of the other room park first, then the only puller of QUIET-01.
    let wrong_room_pullers: Vec<_> = (0..4)
        .map(|_| {
            let token = busy_token.clone();
            thread::spawn(move || send("GET", "/relay/v1/rooms/BUSY-01/pull?wait_ms=20000", &token))
        })
        .collect();
    thread::sleep(Duration::from_millis(300));
    let token = quiet_token.clone();
    let puller = thread::spawn(move || {
        let pulled = send("GET", "/relay/v1/rooms/QUIET-01/pull?wait_ms=6000", &token);
        (Instant::now(), pulled)
    });
    thread::sleep(Duration::from_millis(300));

    let sent_at = Instant::now();
    let peer = thread::spawn(move || send("GET", "/r/QUIET-01/collab/v1/status", ""));
    let (pulled_at, pulled) = puller.join().unwrap();
    assert_eq!(
        pulled["result"]["request"]["path_and_query"],
        "/collab/v1/status"
    );
    let lag = pulled_at.saturating_duration_since(sent_at);
    assert!(
        lag < Duration::from_secs(3),
        "peer request must wake its own room's puller promptly (lag={lag:?})"
    );

    // Unregistering releases the unanswered peer and the parked pullers.
    for (room, token) in [("QUIET-01", &quiet_token), ("BUSY-01", &busy_token)] {
        send("POST", &format!("/relay/v1/rooms/{room}/unregister"), token);
    }
    peer.join().unwrap();
    for handle in wrong_room_pullers {
        handle.join().unwrap();
    }
    relay.shutdown();
}

#[test]
fn end_to_end_internet_relay_auth_rebase_long_poll_and_binary_assets() {
    let dir = tempfile::tempdir().unwrap();
    let scene_id = Uuid::new_v4().to_string();
    let entity_a = Uuid::new_v4().to_string();
    let entity_b = Uuid::new_v4().to_string();
    let initial_scene = json!({
        "schema_version": 1,
        "id": scene_id,
        "label": "Relayed Multi-Agent Scene",
        "entities": {
            entity_a.clone(): {
                "label": "TowerA",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {
                        "translation": [0.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    }
                }
            },
            entity_b.clone(): {
                "label": "TowerB",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {
                        "translation": [5.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    }
                }
            }
        }
    });
    let scene_path = dir.path().join("scenes/relay.scene.json");
    fs::create_dir_all(scene_path.parent().unwrap()).unwrap();
    fs::write(
        &scene_path,
        serde_json::to_vec_pretty(&initial_scene).unwrap(),
    )
    .unwrap();

    let ticket = CollabTicket::generate();
    let relay = CollabRelayServer::start(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
        .expect("start collab relay server");
    let server = Arc::new(start_loopback_hub(
        dir.path(),
        ticket.clone(),
        Some("scenes/relay.scene.json"),
    ));
    let bridge = CollabRelayBridge::connect(&relay.url(), "KILN-42", Arc::clone(&server), 4)
        .expect("connect host bridge to relay");
    assert_eq!(bridge.room_code(), "KILN-42");
    assert_eq!(bridge.join_url(), format!("{}/r/KILN-42", relay.url()));
    let bridge_debug = format!("{bridge:?}");
    assert!(bridge_debug.contains("RelayHostToken([REDACTED])"));

    // 1. Wrong ticket is rejected 401 end-to-end by host without leaking either secret.
    let wrong_ticket = CollabTicket::generate();
    let bad_client = CollabClient::new(&bridge.join_url(), wrong_ticket.clone()).unwrap();
    let err = bad_client.status().unwrap_err();
    assert_eq!(err.code, "unauthorized");
    assert_eq!(err.details["http_status"], 401);
    let err_rendered = format!("{err:?}");
    assert!(!err_rendered.contains(ticket.as_str()));
    assert!(!err_rendered.contains(wrong_ticket.as_str()));

    // Both alex-agent and sam-agent connect ONLY through the relay join URL.
    let alex = CollabClient::new(&bridge.join_url(), ticket.clone()).unwrap();
    let sam = CollabClient::new(&bridge.join_url(), ticket).unwrap();

    // 2. Concurrent edits at the same base_revision auto-rebase cleanly through the relay.
    let alex_snap = alex.snapshot("scenes/relay.scene.json").unwrap();
    let sam_snap = sam.snapshot("scenes/relay.scene.json").unwrap();
    assert_eq!(alex_snap.document_revision, sam_snap.document_revision);
    let r1 = alex_snap.document_revision;

    let alex_resp = alex
        .apply(&ApplyCollabRequest {
            path: "scenes/relay.scene.json".to_owned(),
            actor: actor_alex(),
            request: make_apply_request(
                &scene_id,
                &r1,
                vec![AuthoringOperation::ComponentSet {
                    document_id: scene_id.clone(),
                    entity_id: entity_a.clone(),
                    component: "engine.transform3d@1".to_owned(),
                    pointer: "/translation/0".to_owned(),
                    expected: json!(0.0),
                    value: json!(12.0),
                }],
            ),
            summary: Some("Move TowerA via relay".to_owned()),
        })
        .unwrap();
    assert!(!alex_resp.rebased);

    let sam_resp = sam
        .apply(&ApplyCollabRequest {
            path: "scenes/relay.scene.json".to_owned(),
            actor: actor_sam(),
            request: make_apply_request(
                &scene_id,
                &r1,
                vec![AuthoringOperation::ComponentSet {
                    document_id: scene_id.clone(),
                    entity_id: entity_b.clone(),
                    component: "engine.transform3d@1".to_owned(),
                    pointer: "/translation/0".to_owned(),
                    expected: json!(5.0),
                    value: json!(25.0),
                }],
            ),
            summary: Some("Move TowerB via relay".to_owned()),
        })
        .unwrap();
    assert!(sam_resp.rebased);
    assert_eq!(sam_resp.rebased_from.as_deref(), Some(r1.as_str()));
    assert_eq!(sam_resp.rebased_over_commits, 1);

    let on_disk: serde_json::Value =
        serde_json::from_slice(&fs::read(&scene_path).unwrap()).unwrap();
    assert_eq!(
        on_disk["entities"][&entity_a]["components"]["engine.transform3d@1"]["translation"][0],
        json!(12.0)
    );
    assert_eq!(
        on_disk["entities"][&entity_b]["components"]["engine.transform3d@1"]["translation"][0],
        json!(25.0)
    );

    // 3. Instant long-poll wakeup through the relay (< 500 ms) while concurrent apply runs in parallel!
    let cursor_seq = sam_resp.seq;
    let sam_poll_client = sam.clone();
    let poll_handle = thread::spawn(move || {
        let events = sam_poll_client.events(cursor_seq, 15_000).unwrap();
        (Instant::now(), events)
    });
    // Allow sam's long-poll to pass through the relay and park on the host Condvar.
    thread::sleep(Duration::from_millis(60));

    let spawned_id = Uuid::new_v4().to_string();
    let commit_start = Instant::now();
    let parallel_apply = alex
        .apply(&ApplyCollabRequest {
            path: "scenes/relay.scene.json".to_owned(),
            actor: actor_alex(),
            request: make_apply_request(
                &scene_id,
                &sam_resp.after_revision,
                vec![AuthoringOperation::EntityCreate {
                    document_id: scene_id.clone(),
                    entity_id: spawned_id,
                    entity: plain_entity("RelayedProp"),
                }],
            ),
            summary: Some("Parallel edit while long-poll is parked".to_owned()),
        })
        .unwrap();
    let (poll_done, poll_events) = poll_handle.join().unwrap();
    let wakeup_elapsed = poll_done.saturating_duration_since(commit_start);
    assert!(
        wakeup_elapsed < Duration::from_millis(500),
        "relayed long-poll should wake in < 500ms, got {wakeup_elapsed:?}"
    );
    assert_eq!(poll_events.seq, parallel_apply.seq);
    assert_eq!(poll_events.events.len(), 1);

    // 4. Binary SHA-256 asset upload + download through the relay with exact digest verification.
    let mut binary_asset = Vec::with_capacity(256 * 16);
    for _ in 0..16 {
        binary_asset.extend(0u8..=255u8);
    }
    let asset_sha = digest(&binary_asset);
    let upload = alex
        .upload_asset(&asset_sha, &binary_asset, Some(&actor_alex()))
        .unwrap();
    assert_eq!(upload.sha256, asset_sha);
    assert_eq!(upload.bytes, binary_asset.len() as u64);
    assert!(!upload.already_present);

    let downloaded = sam.download_asset(&asset_sha).unwrap();
    assert_eq!(downloaded, binary_asset);
    assert_eq!(digest(&downloaded), asset_sha);

    // 5. Clean shutdown of bridge, relay, and server.
    bridge.shutdown();
    relay.shutdown();
    server.shutdown();
}
