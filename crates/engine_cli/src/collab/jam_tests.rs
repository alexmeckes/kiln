use super::jam::{
    CollabJamArgs, derive_coop_ticket, start_jam, write_coop_tickets_map_file,
    write_peer_coop_ticket_file,
};
use crate::collab::{CollabCommand, CollabRelayArgs, apply_request, start_relay};
use crate::network_native::load_peer_ticket;
use crate::{Cli, Command, execute};
use clap::Parser;
use engine_cli_core::digest;
use engine_cli_network::collab::{CollabTicket, DEFAULT_RELAY_BRIDGE_WORKERS};
use engine_cli_sim::store::{ApplyParams, ApplyRequest, AuthoringOperation};
use engine_runtime::network::transport::{NativeClientConfig, NativeNetworkClient};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};
use uuid::Uuid;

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
        scene_json["entities"][&beacon_id]["components"]["engine.transform3d@1"]["translation"][1]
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
