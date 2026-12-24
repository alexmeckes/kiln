use super::host::resolve_join_hub_url;
use super::*;
use crate::{Cli, Command, execute};
use clap::Parser;
use engine_cli_core::digest;
use engine_cli_sim::store::AuthoringOperation;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use uuid::Uuid;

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

    let status = Cli::try_parse_from(["kiln", "collab", "status", "--project", "mirror"]).unwrap();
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
    let host_scene: Value =
        serde_json::from_slice(&fs::read(host_dir.path().join("scenes/main.scene.json")).unwrap())
            .unwrap();
    assert_eq!(
        host_scene["entities"][&entity_a]["components"]["engine.transform3d@1"]["translation"][0],
        json!(4.5)
    );
    assert_eq!(
        host_scene["entities"][&entity_b]["components"]["engine.transform3d@1"]["translation"][0],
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
