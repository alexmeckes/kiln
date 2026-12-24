//! Backwards-compatible re-export facade over [`engine_cli_network::network_native`] plus
//! CLI flag-parsing integration tests.
pub use engine_cli_network::network_native::*;

#[cfg(test)]
mod cli_flag_tests {
    use crate::{Cli, Command};
    use clap::Parser;
    use serde_json::json;
    use std::fs;
    use std::path::Path;

    fn sample_ticket(tag: &str) -> String {
        format!("kiln_secret_ticket_{tag}_0123456789abcdef0123456789abcdef")
    }

    #[test]
    fn cli_parses_and_validates_play_coop_and_network_serve_native_bind_flags() {
        let dir = tempfile::tempdir().unwrap();
        let ticket_file = dir.path().join("p1.ticket");
        fs::write(&ticket_file, format!("{}\n", sample_ticket("cli_test"))).unwrap();

        let cli = Cli::try_parse_from([
            "engine",
            "play",
            "--coop-join",
            "127.0.0.1:7777",
            "--coop-peer",
            "alice",
            "--coop-ticket-file",
            ticket_file.to_str().unwrap(),
            "--coop-lead",
            "3",
        ])
        .unwrap();
        let Command::Play(opts) = cli.command else {
            panic!("expected Play command");
        };
        assert_eq!(opts.coop_join.as_deref(), Some("127.0.0.1:7777"));
        assert_eq!(opts.coop_peer.as_deref(), Some("alice"));
        assert_eq!(
            opts.coop_ticket_file.as_deref(),
            Some(ticket_file.as_path())
        );
        assert_eq!(opts.coop_lead, Some(3));

        let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for flags in [
            vec!["--coop-join", "127.0.0.1:7777"],
            vec!["--coop-peer", "alice"],
            vec!["--coop-lead", "2"],
            vec![
                "--target",
                "web",
                "--coop-join",
                "127.0.0.1:7777",
                "--coop-peer",
                "alice",
                "--coop-ticket-file",
                ticket_file.to_str().unwrap(),
            ],
        ] {
            let mut args = vec![
                "engine",
                "play",
                "--project",
                sdk.to_str().unwrap(),
                "--scene",
                "examples/physics.scene.json",
            ];
            args.extend(flags);
            let cli = Cli::try_parse_from(args).unwrap();
            assert_eq!(
                crate::execute(cli).unwrap_err().code,
                "invalid_play_options"
            );
        }

        let cli = Cli::try_parse_from([
            "engine",
            "play",
            "--project",
            sdk.to_str().unwrap(),
            "--scene",
            "examples/physics.scene.json",
            "--coop-join",
            "127.0.0.1:7777",
            "--coop-peer",
            "alice",
            "--coop-ticket-file",
            ticket_file.to_str().unwrap(),
            "--coop-lead",
            "9",
        ])
        .unwrap();
        assert_eq!(crate::execute(cli).unwrap_err().code, "invalid_coop_lead");

        let cli = Cli::try_parse_from([
            "engine",
            "network-serve",
            "--scene",
            "examples/physics.scene.json",
            "--tickets",
            ticket_file.to_str().unwrap(),
            "--native-bind",
            "127.0.0.1:7777",
            "--hot-reload",
            "--hot-reload-poll-ms",
            "150",
        ])
        .unwrap();
        let Command::NetworkServe(args) = cli.command else {
            panic!("expected NetworkServe command");
        };
        assert_eq!(args.native_bind.as_deref(), Some("127.0.0.1:7777"));
        assert!(args.hot_reload);
        assert_eq!(args.hot_reload_poll_ms, 150);

        let bad_reload_without_native = Cli::try_parse_from([
            "engine",
            "network-serve",
            "--project",
            sdk.to_str().unwrap(),
            "--scene",
            "examples/physics.scene.json",
            "--tickets",
            ticket_file.to_str().unwrap(),
            "--hot-reload",
        ])
        .unwrap();
        assert_eq!(
            crate::execute(bad_reload_without_native).unwrap_err().code,
            "network"
        );

        let bad_reload_poll = Cli::try_parse_from([
            "engine",
            "network-serve",
            "--project",
            sdk.to_str().unwrap(),
            "--scene",
            "examples/physics.scene.json",
            "--tickets",
            ticket_file.to_str().unwrap(),
            "--native-bind",
            "127.0.0.1:7777",
            "--hot-reload",
            "--hot-reload-poll-ms",
            "0",
        ])
        .unwrap();
        assert_eq!(crate::execute(bad_reload_poll).unwrap_err().code, "network");

        let bad_serve = Cli::try_parse_from([
            "engine",
            "network-serve",
            "--project",
            sdk.to_str().unwrap(),
            "--scene",
            "examples/physics.scene.json",
            "--tickets",
            ticket_file.to_str().unwrap(),
            "--native-bind",
            "invalid-socket-addr",
        ])
        .unwrap();
        assert_eq!(
            crate::execute(bad_serve).unwrap_err().code,
            "invalid_coop_host"
        );
    }

    #[test]
    fn udp_and_ws_bind_cli_flags_parse_reject_invalid_and_enforce_mutual_exclusion() {
        let dir = tempfile::tempdir().unwrap();
        let ticket_path = dir.path().join("tickets.json");
        fs::write(
            &ticket_path,
            serde_json::to_string(&json!({ "alice": sample_ticket("udp_ws") })).unwrap(),
        )
        .unwrap();

        let bad_udp = Cli::try_parse_from([
            "engine",
            "network-serve",
            "--scene",
            "examples/physics.scene.json",
            "--tickets",
            ticket_path.to_str().unwrap(),
            "--udp-bind",
            "not-a-udp-addr",
        ])
        .unwrap();
        assert_eq!(
            crate::execute(bad_udp).unwrap_err().code,
            "invalid_udp_host"
        );

        let both = Cli::try_parse_from([
            "engine",
            "network-serve",
            "--scene",
            "examples/physics.scene.json",
            "--tickets",
            ticket_path.to_str().unwrap(),
            "--native-bind",
            "127.0.0.1:7777",
            "--udp-bind",
            "127.0.0.1:7779",
        ])
        .unwrap();
        assert_eq!(crate::execute(both).unwrap_err().code, "network");

        let bad_ws = Cli::try_parse_from([
            "kiln",
            "network-serve",
            "--scene",
            "examples/physics.scene.json",
            "--tickets",
            ticket_path.to_str().unwrap(),
            "--ws-bind",
            "not-a-ws-addr",
        ])
        .unwrap();
        assert_eq!(crate::execute(bad_ws).unwrap_err().code, "invalid_ws_host");

        let ws_and_native = Cli::try_parse_from([
            "kiln",
            "network-serve",
            "--scene",
            "examples/physics.scene.json",
            "--tickets",
            ticket_path.to_str().unwrap(),
            "--native-bind",
            "127.0.0.1:7777",
            "--ws-bind",
            "127.0.0.1:7781",
        ])
        .unwrap();
        assert_eq!(crate::execute(ws_and_native).unwrap_err().code, "network");

        let ws_and_udp = Cli::try_parse_from([
            "kiln",
            "network-serve",
            "--scene",
            "examples/physics.scene.json",
            "--tickets",
            ticket_path.to_str().unwrap(),
            "--udp-bind",
            "127.0.0.1:7779",
            "--ws-bind",
            "127.0.0.1:7781",
        ])
        .unwrap();
        assert_eq!(crate::execute(ws_and_udp).unwrap_err().code, "network");
    }

    #[test]
    fn prepared_udp_host_binds_authoritative_server_and_applies_inputs_with_compact_snapshots() {
        use engine_core::{EngineBuilder, SystemDescriptor, Transform};
        use engine_runtime::{
            Simulation,
            network::{
                NETWORK_INPUTS, NETWORK_OWNER, NetworkOwner, NetworkPlugin, NetworkServer,
                owned_action,
                udp::{
                    MAX_UDP_PACKET_BYTES, UDP_HEADER_BYTES, UdpControlMessage,
                    UdpFullStateReassembler, UdpInputDatagram, UdpNetworkClient,
                },
            },
        };
        use std::collections::BTreeMap;
        use std::time::{Duration, Instant};

        const ALICE_ID: &str = "c1100000-0000-4000-8000-000000000001";
        let dir = tempfile::tempdir().unwrap();
        let web_dir = dir.path().join("web");
        fs::create_dir_all(&web_dir).unwrap();
        let ticket_path = dir.path().join("tickets.json");
        let alice_ticket = sample_ticket("cli_auth_udp");
        fs::write(
            &ticket_path,
            serde_json::to_string(&json!({ "alice": alice_ticket })).unwrap(),
        )
        .unwrap();

        let prepared =
            crate::network_native::prepare_udp_host("127.0.0.1:0", &ticket_path, &web_dir, None)
                .unwrap();

        let scene: engine_model::Scene = serde_json::from_value(json!({
            "schema_version": 1,
            "id": "c1100000-0000-4000-8000-000000000000",
            "label": "CLI UDP host fixture",
            "entities": {
                ALICE_ID: {
                    "label": "Alice",
                    "components": {
                        "engine.transform3d@1": Transform::default(),
                        NETWORK_OWNER: { "peer": "alice" }
                    }
                }
            }
        }))
        .unwrap();
        let mut b = EngineBuilder::new();
        b.add_plugin(NetworkPlugin).unwrap();
        b.register_action("move_x", "Move X", -1.0, 1.0).unwrap();
        b.add_system(
            SystemDescriptor::new("cli.udp_motion")
                .reads(NETWORK_INPUTS)
                .reads(NETWORK_OWNER)
                .writes("engine.transform3d@1"),
            |w, c| {
                for id in w.query::<NetworkOwner>() {
                    let dx = owned_action(w, &id, "move_x");
                    w.get_mut::<Transform>(&id)
                        .ok_or("Missing transform")?
                        .translation[0] += dx * c.dt * 6.0;
                }
                Ok(())
            },
        )
        .unwrap();
        let sim = Simulation::from_builder(b, scene, 1).unwrap();
        let server =
            NetworkServer::new(sim, "cli-udp-auth".into(), prepared.tickets().clone()).unwrap();
        let mut host = prepared.bind_authoritative(server).unwrap();

        let mut client =
            UdpNetworkClient::connect(host.local_addr(), "alice".into(), Duration::from_millis(20))
                .unwrap();
        let mut now = Instant::now();
        client.join(&alice_ticket, now).unwrap();
        let mut reassembler = UdpFullStateReassembler::new();
        let mut got_full_state = false;
        for _ in 0..40 {
            now += Duration::from_millis(5);
            host.pump_network(now).unwrap();
            client.pump_once(now).unwrap();
            for ctrl in client.take_controls() {
                if let UdpControlMessage::FullStateChunk {
                    transfer_id,
                    chunk_index,
                    total_chunks,
                    data_b64,
                } = ctrl
                    && reassembler
                        .ingest(transfer_id, chunk_index, total_chunks, &data_b64)
                        .unwrap()
                        .is_some()
                {
                    got_full_state = true;
                }
            }
            if client.is_connected() && got_full_state {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(client.is_connected());
        assert!(got_full_state);

        let mut got_compact = false;
        for tick in 0..6u64 {
            client
                .send_input(&UdpInputDatagram {
                    tick,
                    actions: BTreeMap::from([("move_x".into(), 1.0)]),
                    recent_inputs: Vec::new(),
                })
                .unwrap();
            now += Duration::from_millis(16);
            std::thread::sleep(Duration::from_millis(1));
            host.step_and_broadcast(now).unwrap();
            std::thread::sleep(Duration::from_millis(1));
            client.pump_once(now).unwrap();
            for snap in client.take_snapshots() {
                assert!(snap.is_compact_state());
                assert!(UDP_HEADER_BYTES + snap.payload.len() <= MAX_UDP_PACKET_BYTES);
                got_compact = true;
            }
        }
        assert!(got_compact);
        let alice_x = host
            .server()
            .simulation()
            .engine()
            .world()
            .get::<Transform>(ALICE_ID)
            .unwrap()
            .translation[0];
        assert!(
            alice_x > 0.3,
            "authoritative UDP host must apply client inputs, got alice_x={alice_x}"
        );
    }
}
