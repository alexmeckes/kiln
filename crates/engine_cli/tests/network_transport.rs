use private_fixture::base as fixture;
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::TcpStream,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
fn request(port: u16, method: &str, path: &str, body: &str, origin: &str) -> (u16, Value) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(stream,"{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: {origin}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
    let mut bytes = vec![];
    stream.read_to_end(&mut bytes).unwrap();
    let text = String::from_utf8(bytes).unwrap();
    let (status, body) = text.split_once("\r\n\r\n").unwrap();
    let code = status.split_whitespace().nth(1).unwrap().parse().unwrap();
    (code, serde_json::from_str(body).unwrap())
}
#[test]
fn real_loopback_authentication_bounds_and_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let web = dir.path().join("web");
    std::fs::create_dir(&web).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let service = engine_cli::network::NetworkHttpService::bind(
            fixture::server().unwrap(),
            fixture::scene(),
            &web,
            None,
            0,
        )
        .unwrap();
        tx.send(service.port()).unwrap();
        service.run(worker_stop, Some(600)).unwrap()
    });
    let port = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let origin = format!("http://127.0.0.1:{port}");
    // Always stop/join even when assertions panic, retaining no background service.
    let checked = std::panic::catch_unwind(|| {
        let (code, boot) = request(port, "GET", "/net/bootstrap", "", &origin);
        assert_eq!(code, 200);
        assert!(!boot.to_string().contains(&fixture::ticket("alice")));
        let join = json!({"action":"join","peer":"alice","ticket":fixture::ticket("alice"),"identity":boot["result"]["identity"]});
        assert_eq!(
            request(
                port,
                "POST",
                "/net",
                &join.to_string(),
                "https://untrusted.example"
            )
            .0,
            400
        );
        let (code, welcome) = request(port, "POST", "/net", &join.to_string(), &origin);
        assert_eq!(code, 200, "{welcome}");
        let generation = welcome["result"]["generation"].clone();
        let initial: engine_runtime::network::ServerFrame =
            serde_json::from_value(welcome["result"].clone()).unwrap();
        let ack = engine_runtime::network::frame_revision(&initial).unwrap();
        let delta_request = json!({"action":"poll_update","peer":"alice","ticket":fixture::ticket("alice"),"generation":generation,"acknowledged":ack});
        let (code, reply) = request(port, "POST", "/net", &delta_request.to_string(), &origin);
        assert_eq!(code, 200, "{reply}");
        let update: engine_runtime::network::FrameUpdate =
            serde_json::from_value(reply["result"].clone()).unwrap();
        assert!(matches!(
            update,
            engine_runtime::network::FrameUpdate::Delta { .. }
        ));
        let admitted = update.reconstruct(Some(&initial)).unwrap();
        assert!(admitted.checkpoint.tick >= initial.checkpoint.tick);
        let mut fresh_request = delta_request.clone();
        fresh_request["acknowledged"] = Value::Null;
        let (code, reply) = request(port, "POST", "/net", &fresh_request.to_string(), &origin);
        assert_eq!(code, 200);
        assert_eq!(reply["result"]["kind"], "full");

        let poll = json!({"action":"poll","peer":"alice","ticket":fixture::ticket("alice"),"generation":generation});
        assert_eq!(
            request(port, "POST", "/net", &poll.to_string(), &origin).0,
            200
        );
        let mut bad = poll.clone();
        bad["ticket"] = json!(fixture::ticket("bob"));
        assert_eq!(
            request(port, "POST", "/net", &bad.to_string(), &origin).0,
            400
        );
        let huge = json!({"padding":"x".repeat(17000)}).to_string();
        assert_eq!(request(port, "POST", "/net", &huge, &origin).0, 400);
        assert_eq!(request(port, "GET", "/../private.json", "", &origin).0, 400);
        let mut disconnect = poll.clone();
        disconnect["action"] = json!("disconnect");
        assert_eq!(
            request(port, "POST", "/net", &disconnect.to_string(), &origin).0,
            200
        );
        assert_eq!(
            request(port, "POST", "/net", &poll.to_string(), &origin).0,
            400
        );
    });
    stop.store(true, Ordering::Relaxed);
    let report = worker.join().unwrap();
    assert_eq!(report["passed"], true);
    if let Err(error) = checked {
        std::panic::resume_unwind(error)
    }
}

#[allow(dead_code)]
#[path = "../../engine_runtime/examples/support/network_view_fixture.rs"]
mod private_fixture;
#[test]
fn private_transport_bootstrap_and_every_checkpoint_route_fail_closed() {
    let dir = tempfile::tempdir().unwrap();
    let web = dir.path().to_path_buf();
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let service = engine_cli::network::NetworkHttpService::bind(
            private_fixture::server().unwrap(),
            private_fixture::scene(),
            &web,
            None,
            0,
        )
        .unwrap();
        tx.send(service.port()).unwrap();
        service.run(worker_stop, Some(600)).unwrap()
    });
    let port = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let origin = format!("http://127.0.0.1:{port}");
    let checked = std::panic::catch_unwind(|| {
        let (code, boot) = request(port, "GET", "/net/bootstrap", "", &origin);
        assert_eq!(code, 200);
        assert_eq!(boot["result"]["mode"], "view");
        assert!(boot["result"].get("source").is_none());
        assert!(!boot.to_string().contains("DO_NOT_SHIP"));
        let join = json!({"action":"join_view","peer":"alice","ticket":private_fixture::ticket("alice"),"identity":boot["result"]["identity"]});
        let (code, welcome) = request(port, "POST", "/net", &join.to_string(), &origin);
        assert_eq!(code, 200, "{welcome}");
        let text = welcome.to_string();
        assert!(!text.contains("DO_NOT_SHIP"));
        assert!(!text.contains("BOB_INVENTORY"));
        assert!(!text.contains(private_fixture::PRIVATE));
        assert!(welcome["result"].get("checkpoint").is_none());
        for action in ["poll", "poll_update"] {
            let poll = json!({"action":action,"peer":"alice","ticket":private_fixture::ticket("alice"),"generation":welcome["result"]["generation"]});
            let (code, body) = request(port, "POST", "/net", &poll.to_string(), &origin);
            assert_eq!(code, 400);
            assert!(!body.to_string().contains("DO_NOT_SHIP"));
        }
        let poll = json!({"action":"poll_view","peer":"alice","ticket":private_fixture::ticket("alice"),"generation":welcome["result"]["generation"]});
        assert_eq!(
            request(port, "POST", "/net", &poll.to_string(), &origin).0,
            200
        );
        assert_eq!(
            request(
                port,
                "GET",
                &format!("/assets/{}", "0".repeat(64)),
                "",
                &origin
            )
            .0,
            400
        );
        let mut impostor = poll;
        impostor["peer"] = json!("bob");
        assert_eq!(
            request(port, "POST", "/net", &impostor.to_string(), &origin).0,
            400
        );
    });
    stop.store(true, Ordering::Relaxed);
    worker.join().unwrap();
    if let Err(error) = checked {
        std::panic::resume_unwind(error);
    }
}

#[test]
fn native_coop_tcp_prepared_host_lifecycle_two_peers_delta_and_redaction() {
    use engine_cli::network_native::{load_peer_ticket, prepare_native_host};
    use engine_core::Transform;
    use engine_runtime::network::{
        FrameUpdate, InputAdmission, NetworkServer, PredictedClient, frame_revision,
        transport::{NativeClientConfig, NativeNetworkClient},
    };

    let dir = tempfile::tempdir().unwrap();
    let web = dir.path().join("web");
    std::fs::create_dir(&web).unwrap();
    let web_canon = std::fs::canonicalize(&web).unwrap();

    let alice_ticket = fixture::ticket("alice");
    let bob_ticket = fixture::ticket("bob");
    let wrong_ticket = "wrong-invalid-secret-invitation-0000000000000000";

    // Write both a JSON peer-map file (for host + alice) and a raw single-ticket file (for bob).
    let tickets_path = dir.path().join("tickets.json");
    std::fs::write(
        &tickets_path,
        serde_json::to_string(&json!({
            "alice": alice_ticket,
            "bob": bob_ticket,
        }))
        .unwrap(),
    )
    .unwrap();
    let bob_raw_ticket_path = dir.path().join("bob.ticket");
    std::fs::write(&bob_raw_ticket_path, format!("{bob_ticket}\n")).unwrap();

    let prepared = prepare_native_host("127.0.0.1:0", &tickets_path, &web_canon, Some(8)).unwrap();
    assert_eq!(prepared.peer_count(), 2);
    let prepared_debug = format!("{prepared:?}");
    assert!(!prepared_debug.contains(&alice_ticket));
    assert!(!prepared_debug.contains(&bob_ticket));
    assert!(prepared_debug.contains("[REDACTED]"));
    let summary_text = prepared.spec.redacted_summary().to_string();
    assert!(!summary_text.contains(&alice_ticket));
    assert!(!summary_text.contains(&bob_ticket));

    let server = NetworkServer::new(
        fixture::simulation().unwrap(),
        "cli-native-tcp-coop".into(),
        prepared.tickets().clone(),
    )
    .unwrap();
    let host = prepared.bind(server, fixture::scene(), 81).unwrap();
    let addr = host.local_addr();
    assert_ne!(addr.port(), 0);

    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    let worker = std::thread::spawn(move || host.serve_until(worker_stop));

    let checked = std::panic::catch_unwind(|| {
        let mut alice_client =
            NativeNetworkClient::connect(addr, NativeClientConfig::default()).unwrap();
        let mut bob_client =
            NativeNetworkClient::connect(addr, NativeClientConfig::default()).unwrap();

        // 1. Bootstrap returns session metadata and NEVER leaks any private ticket.
        let boot = alice_client.bootstrap().unwrap();
        assert_eq!(boot.session_id, "cli-native-tcp-coop");
        assert!(!boot.view_mode);
        let boot_json = serde_json::to_string(&boot).unwrap();
        assert!(!boot_json.contains(&alice_ticket));
        assert!(!boot_json.contains(&bob_ticket));

        // 2. Invalid ticket is rejected without leaking any ticket bytes in the error message.
        let bad_join_err = alice_client
            .join("alice", wrong_ticket, boot.identity.clone())
            .unwrap_err();
        assert!(!bad_join_err.contains(wrong_ticket));
        assert!(!bad_join_err.contains(&alice_ticket));
        assert!(!bad_join_err.contains(&bob_ticket));

        // 3. Load tickets through CLI ticket loader (JSON map + raw single-ticket file) and join both peers.
        let loaded_alice = load_peer_ticket(&tickets_path, "alice").unwrap();
        let loaded_bob = load_peer_ticket(&bob_raw_ticket_path, "bob").unwrap();
        assert_eq!(loaded_alice, alice_ticket);
        assert_eq!(loaded_bob, bob_ticket);

        let mut alice_frame = alice_client
            .join("alice", &loaded_alice, boot.identity.clone())
            .unwrap();
        let mut bob_frame = bob_client
            .join("bob", &loaded_bob, boot.identity.clone())
            .unwrap();
        assert_eq!(alice_frame.generation, 1);
        assert_eq!(bob_frame.generation, 1);

        let mut alice_sim = fixture::simulation().unwrap();
        let mut bob_sim = fixture::simulation().unwrap();
        let mut alice_pred =
            PredictedClient::connect(&mut alice_sim, alice_frame.clone(), 2).unwrap();
        let mut bob_pred = PredictedClient::connect(&mut bob_sim, bob_frame.clone(), 2).unwrap();

        // 4. Submit inputs from both peers, receive delta poll_update frames, and verify motion & convergence.
        let mut alice_saw_delta = false;
        let mut bob_saw_delta = false;
        let initial_tick = alice_frame.checkpoint.tick;

        for _ in 0..12 {
            let alice_pkt = alice_pred
                .predict(&mut alice_sim, fixture::actions(1.0))
                .unwrap();
            let bob_pkt = bob_pred
                .predict(&mut bob_sim, fixture::actions(-0.5))
                .unwrap();

            let alice_receipt = alice_client.send_input(&loaded_alice, alice_pkt).unwrap();
            let bob_receipt = bob_client.send_input(&loaded_bob, bob_pkt).unwrap();
            assert!(matches!(
                alice_receipt.admission,
                InputAdmission::Queued | InputAdmission::Late
            ));
            assert!(matches!(
                bob_receipt.admission,
                InputAdmission::Queued | InputAdmission::Late
            ));

            std::thread::sleep(Duration::from_millis(20));

            let alice_ack = frame_revision(&alice_frame).unwrap();
            let alice_update = alice_client
                .poll_update(
                    "alice",
                    &loaded_alice,
                    alice_frame.generation,
                    Some(alice_ack),
                )
                .unwrap();
            if matches!(alice_update, FrameUpdate::Delta { .. }) {
                alice_saw_delta = true;
            }
            alice_frame = alice_update.reconstruct(Some(&alice_frame)).unwrap();
            alice_pred
                .receive(&mut alice_sim, alice_frame.clone())
                .unwrap();

            let bob_ack = frame_revision(&bob_frame).unwrap();
            let bob_update = bob_client
                .poll_update("bob", &loaded_bob, bob_frame.generation, Some(bob_ack))
                .unwrap();
            if matches!(bob_update, FrameUpdate::Delta { .. }) {
                bob_saw_delta = true;
            }
            bob_frame = bob_update.reconstruct(Some(&bob_frame)).unwrap();
            bob_pred.receive(&mut bob_sim, bob_frame.clone()).unwrap();
        }

        assert!(
            alice_saw_delta,
            "expected at least one delta frame for alice"
        );
        assert!(bob_saw_delta, "expected at least one delta frame for bob");
        assert!(alice_frame.checkpoint.tick > initial_tick);
        assert!(bob_frame.checkpoint.tick > initial_tick);

        // Verify both peers' inputs moved their owned entities on the authoritative host.
        let mut verify_sim = fixture::simulation().unwrap();
        verify_sim.restore(alice_frame.checkpoint.clone()).unwrap();
        let alice_x = verify_sim
            .engine()
            .world()
            .get::<Transform>(fixture::ALICE_ENTITY)
            .unwrap()
            .translation[0];
        let bob_x = verify_sim
            .engine()
            .world()
            .get::<Transform>(fixture::BOB_ENTITY)
            .unwrap()
            .translation[0];
        assert!(alice_x > 0.0, "expected alice_x > 0.0, got {alice_x}");
        assert!(bob_x < 0.0, "expected bob_x < 0.0, got {bob_x}");

        // 5. Disconnect alice and confirm post-disconnect poll is rejected without leaking secrets.
        alice_client
            .disconnect("alice", &loaded_alice, alice_frame.generation)
            .unwrap();
        let after_disc_err = alice_client
            .poll("alice", &loaded_alice, alice_frame.generation)
            .unwrap_err();
        assert!(!after_disc_err.contains(&alice_ticket));
        assert!(!after_disc_err.contains(&bob_ticket));

        // 6. Bob stays connected until explicitly disconnecting.
        let bob_still_live = bob_client
            .poll("bob", &loaded_bob, bob_frame.generation)
            .unwrap();
        assert!(bob_still_live.checkpoint.tick >= bob_frame.checkpoint.tick);
        bob_client
            .disconnect("bob", &loaded_bob, bob_frame.generation)
            .unwrap();
    });

    stop.store(true, Ordering::Relaxed);
    worker.join().unwrap().unwrap();
    if let Err(error) = checked {
        std::panic::resume_unwind(error);
    }
}

#[test]
fn native_coop_prepare_host_rejects_tickets_inside_web_root() {
    use engine_cli::network_native::prepare_native_host;

    let dir = tempfile::tempdir().unwrap();
    let web = dir.path().join("web");
    let nested = web.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    let web_canon = std::fs::canonicalize(&web).unwrap();

    let secret = fixture::ticket("alice");
    for candidate in [web.join("tickets.json"), nested.join("tickets.json")] {
        std::fs::write(
            &candidate,
            serde_json::to_string(&json!({ "alice": secret })).unwrap(),
        )
        .unwrap();
        let err = prepare_native_host("127.0.0.1:0", &candidate, &web_canon, None).unwrap_err();
        assert_eq!(err.code, "network");
        assert!(!format!("{err:?}").contains(&secret));
    }
}
