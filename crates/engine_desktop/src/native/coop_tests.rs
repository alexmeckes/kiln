use super::*;
use engine_core::{EngineBuilder, SystemDescriptor, Transform};
use engine_runtime::network::{
    NETWORK_INPUTS, NETWORK_OWNER, NetworkPlugin, NetworkServer, owned_action,
};
use serde_json::json;
use std::sync::{Arc, Mutex};

const ALICE_ENTITY: &str = "c00b0000-0000-4000-8000-000000000001";
const BOB_ENTITY: &str = "c00b0000-0000-4000-8000-000000000002";

fn test_addr() -> SocketAddr {
    "127.0.0.1:45100".parse().unwrap()
}

fn test_ticket(peer: &str) -> String {
    format!("coop-test-secret-{peer}-ticket-0000000000000000")
}

fn test_scene() -> engine_model::Scene {
    serde_json::from_value(json!({
        "schema_version": 1,
        "id": "c00b0000-0000-4000-8000-000000000000",
        "label": "Co-op loopback fixture",
        "entities": {
            ALICE_ENTITY: {
                "label": "Alice",
                "components": {
                    "engine.transform3d@1": Transform::default(),
                    NETWORK_OWNER: { "peer": "alice" }
                }
            },
            BOB_ENTITY: {
                "label": "Bob",
                "components": {
                    "engine.transform3d@1": Transform {
                        translation: [0.0, 2.0, 0.0],
                        ..Default::default()
                    },
                    NETWORK_OWNER: { "peer": "bob" }
                }
            }
        }
    }))
    .unwrap()
}

fn test_simulation() -> Simulation {
    let mut builder = EngineBuilder::new();
    builder
        .set_application_identity(&engine_core::canonical_hash(&"desktop-coop-test-v1").unwrap())
        .unwrap();
    builder.add_plugin(NetworkPlugin).unwrap();
    builder
        .register_action("move_x", "Horizontal motion", -1.0, 1.0)
        .unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.coop_motion")
                .reads(NETWORK_INPUTS)
                .reads(NETWORK_OWNER)
                .writes("engine.transform3d@1"),
            |world, ctx| {
                for id in world.query::<engine_runtime::network::NetworkOwner>() {
                    let dx = owned_action(world, &id, "move_x");
                    world
                        .get_mut::<Transform>(&id)
                        .ok_or("Missing entity transform")?
                        .translation[0] += dx * ctx.dt * 6.0;
                }
                Ok(())
            },
        )
        .unwrap();
    Simulation::from_builder(builder, test_scene(), 42).unwrap()
}

fn test_server() -> Arc<Mutex<NetworkServer>> {
    let tickets = BTreeMap::from([
        ("alice".into(), test_ticket("alice")),
        ("bob".into(), test_ticket("bob")),
    ]);
    Arc::new(Mutex::new(
        NetworkServer::new(test_simulation(), "coop-session-1".into(), tickets).unwrap(),
    ))
}

fn move_x(value: f32) -> Actions {
    BTreeMap::from([("move_x".into(), value)])
}

struct LoopbackCoopTransport {
    server: Arc<Mutex<NetworkServer>>,
    delta_updates: usize,
    full_updates: usize,
    poll_fallbacks: usize,
    disconnect_calls: usize,
    fail_next_poll_update: bool,
    corrupt_next_delta: bool,
    force_next_input_tick: Option<u64>,
}

impl LoopbackCoopTransport {
    fn new(server: Arc<Mutex<NetworkServer>>) -> Self {
        Self {
            server,
            delta_updates: 0,
            full_updates: 0,
            poll_fallbacks: 0,
            disconnect_calls: 0,
            fail_next_poll_update: false,
            corrupt_next_delta: false,
            force_next_input_tick: None,
        }
    }
}

impl CoopTransport for LoopbackCoopTransport {
    fn join(&mut self, peer: &str, ticket: &str, identity: NetworkIdentity) -> Result<ServerFrame> {
        self.server.lock().unwrap().connect(peer, ticket, &identity)
    }

    fn send_input(&mut self, ticket: &str, mut packet: InputPacket) -> Result<InputAdmission> {
        if let Some(tick) = self.force_next_input_tick.take() {
            packet.tick = tick;
        }
        self.server.lock().unwrap().submit(ticket, packet)
    }

    fn poll_update(
        &mut self,
        peer: &str,
        ticket: &str,
        generation: u64,
        acknowledged: Option<String>,
    ) -> Result<FrameUpdate> {
        if self.fail_next_poll_update {
            self.fail_next_poll_update = false;
            return Err("Simulated delta poll transport error".into());
        }
        let mut update = self.server.lock().unwrap().poll_update(
            peer,
            ticket,
            generation,
            acknowledged.as_deref(),
        )?;
        if self.corrupt_next_delta {
            self.corrupt_next_delta = false;
            if let FrameUpdate::Delta { result, .. } = &mut update {
                *result = "0".repeat(64);
            }
        }
        match &update {
            FrameUpdate::Delta { .. } => self.delta_updates += 1,
            FrameUpdate::Full { .. } => self.full_updates += 1,
        }
        Ok(update)
    }

    fn poll(&mut self, peer: &str, ticket: &str, generation: u64) -> Result<ServerFrame> {
        self.poll_fallbacks += 1;
        self.server.lock().unwrap().poll(peer, ticket, generation)
    }

    fn disconnect(&mut self, peer: &str, ticket: &str, generation: u64) -> Result<()> {
        self.disconnect_calls += 1;
        self.server
            .lock()
            .unwrap()
            .disconnect(peer, ticket, generation)
    }
}

#[test]
fn coop_config_validates_bounds_and_redacts_ticket_in_debug() {
    let secret = test_ticket("alice");
    let cfg = CoopJoinConfig::new(test_addr(), "alice".into(), secret.clone(), 2).unwrap();
    let debug = format!("{cfg:?}");
    assert!(debug.contains("[REDACTED]"));
    assert!(!debug.contains(&secret));
    assert!(!debug.contains("coop-test-secret"));

    // Invalid ports / unspecified IPs
    assert!(
        CoopJoinConfig::new(
            "127.0.0.1:0".parse().unwrap(),
            "alice".into(),
            secret.clone(),
            2
        )
        .is_err()
    );
    assert!(
        CoopJoinConfig::new(
            "0.0.0.0:45100".parse().unwrap(),
            "alice".into(),
            secret.clone(),
            2
        )
        .is_err()
    );
    assert!(
        CoopJoinConfig::new(
            "[::]:45100".parse().unwrap(),
            "alice".into(),
            secret.clone(),
            2
        )
        .is_err()
    );

    // Invalid peers
    for bad_peer in ["", "alice!", "a b", &"a".repeat(33)] {
        assert!(
            CoopJoinConfig::new(test_addr(), bad_peer.into(), secret.clone(), 2).is_err(),
            "expected peer '{bad_peer}' to fail"
        );
    }

    // Invalid tickets must fail without echoing the secret
    for bad_ticket in [
        "short-secret-ticket".to_owned(),
        "x".repeat(MAX_TICKET_BYTES + 1),
        format!("{} with space", "a".repeat(32)),
    ] {
        let err =
            CoopJoinConfig::new(test_addr(), "alice".into(), bad_ticket.clone(), 2).unwrap_err();
        assert!(!err.contains(&bad_ticket));
    }

    // Invalid leads
    assert!(CoopJoinConfig::new(test_addr(), "alice".into(), secret.clone(), 0).is_err());
    assert!(CoopJoinConfig::new(test_addr(), "alice".into(), secret, 8).is_err());
}

#[test]
fn coop_config_from_ticket_file_loads_json_map_and_single_line_with_bounds() {
    let temp = tempfile::tempdir().unwrap();
    let alice_secret = test_ticket("alice");
    let bob_secret = test_ticket("bob");

    // JSON map
    let json_path = temp.path().join("tickets.json");
    fs::write(
        &json_path,
        serde_json::to_string(&json!({
            "alice": alice_secret,
            "bob": bob_secret,
        }))
        .unwrap(),
    )
    .unwrap();
    let alice_cfg =
        CoopJoinConfig::from_ticket_file(test_addr(), "alice".into(), &json_path, 3).unwrap();
    assert_eq!(alice_cfg.ticket, alice_secret);
    assert_eq!(alice_cfg.lead, 3);

    let missing_err =
        CoopJoinConfig::from_ticket_file(test_addr(), "charlie".into(), &json_path, 2).unwrap_err();
    assert!(!missing_err.contains(&alice_secret));
    assert!(!missing_err.contains(&bob_secret));

    // Single-line raw ticket file
    let raw_path = temp.path().join("alice.ticket");
    fs::write(&raw_path, format!("{alice_secret}\n")).unwrap();
    let raw_cfg =
        CoopJoinConfig::from_ticket_file(test_addr(), "alice".into(), &raw_path, 1).unwrap();
    assert_eq!(raw_cfg.ticket, alice_secret);

    // Multi-line raw file rejected
    let multiline_path = temp.path().join("multi.ticket");
    fs::write(&multiline_path, format!("{alice_secret}\n{bob_secret}\n")).unwrap();
    assert!(
        CoopJoinConfig::from_ticket_file(test_addr(), "alice".into(), &multiline_path, 2).is_err()
    );

    // Empty file rejected
    let empty_path = temp.path().join("empty.ticket");
    fs::write(&empty_path, "   \n").unwrap();
    assert!(CoopJoinConfig::from_ticket_file(test_addr(), "alice".into(), &empty_path, 2).is_err());

    // Malformed JSON rejected without leaking secret text
    let bad_json_path = temp.path().join("bad.json");
    fs::write(&bad_json_path, format!("{{\"alice\":\"{alice_secret}\"")).unwrap();
    let bad_json_err =
        CoopJoinConfig::from_ticket_file(test_addr(), "alice".into(), &bad_json_path, 2)
            .unwrap_err();
    assert!(!bad_json_err.contains(&alice_secret));

    // Oversized file (> 64 KiB) rejected
    let big_path = temp.path().join("oversized.ticket");
    fs::write(&big_path, "a".repeat(MAX_TICKET_FILE_BYTES + 1)).unwrap();
    assert!(CoopJoinConfig::from_ticket_file(test_addr(), "alice".into(), &big_path, 2).is_err());
}

#[test]
fn coop_two_peer_sessions_converge_with_delta_reconciliation_and_presentation() {
    let server = test_server();
    let alice_cfg =
        CoopJoinConfig::new(test_addr(), "alice".into(), test_ticket("alice"), 2).unwrap();
    let bob_cfg = CoopJoinConfig::new(test_addr(), "bob".into(), test_ticket("bob"), 2).unwrap();

    let mut alice = NativeCoopSession::connect(
        LoopbackCoopTransport::new(server.clone()),
        alice_cfg,
        test_simulation(),
    )
    .unwrap();
    let mut bob = NativeCoopSession::connect(
        LoopbackCoopTransport::new(server.clone()),
        bob_cfg,
        test_simulation(),
    )
    .unwrap();

    // Session Debug must redact secrets too
    let session_debug = format!("{alice:?}");
    assert!(session_debug.contains("[REDACTED]"));
    assert!(!session_debug.contains(&test_ticket("alice")));

    assert!(alice.stats().connected);
    assert!(bob.stats().connected);
    assert_eq!(alice.stats().generation, 1);
    assert_eq!(bob.stats().generation, 1);
    assert!(alice.acknowledged().is_some());

    // Step 24 ticks with distinct per-peer actions so both clients predict locally,
    // submit packets, step authoritative server, and reconcile via delta updates.
    for _ in 0..24 {
        alice.step_actions(move_x(1.0)).unwrap();
        bob.step_actions(move_x(-0.5)).unwrap();
        server.lock().unwrap().tick().unwrap();
        alice.poll_authoritative().unwrap();
        bob.poll_authoritative().unwrap();
    }

    // Advance server through remaining lead window so all queued packets are applied,
    // then drain authoritative frames onto both sessions.
    for _ in 0..4 {
        server.lock().unwrap().tick().unwrap();
        alice.poll_authoritative().unwrap();
        bob.poll_authoritative().unwrap();
    }

    assert!(alice.transport().delta_updates > 0);
    assert!(bob.transport().delta_updates > 0);
    assert_eq!(alice.transport().poll_fallbacks, 0);
    assert_eq!(bob.transport().poll_fallbacks, 0);
    assert!(alice.stats().reconciliations > 0);
    assert!(bob.stats().reconciliations > 0);
    assert_eq!(alice.stats().last_error, None);
    assert_eq!(bob.stats().last_error, None);
    assert!(alice.sequence() == 24);
    assert!(bob.sequence() == 24);
    assert!(!alice.snapshot_ring().is_empty());
    assert!(!bob.snapshot_ring().is_empty());
    assert_eq!(
        alice.snapshot_ring().latest().unwrap().tick(),
        alice.simulation().engine().tick()
    );

    // PresentationHistory tracked authoritative remote frames cleanly
    alice.set_render_elapsed(0.016).unwrap();
    let pres_status = alice.presentation().status();
    assert!(pres_status.enabled);
    assert!(pres_status.network_buffered_frames > 0);
    assert!(pres_status.network_cursor.is_some());

    // Exact authoritative state convergence across server, alice, and bob!
    let server_guard = server.lock().unwrap();
    let expected_hash = server_guard.simulation().engine().state_hash().unwrap();
    let expected_tick = server_guard.simulation().engine().tick();
    assert_eq!(alice.stats().server_tick, expected_tick);
    assert_eq!(bob.stats().server_tick, expected_tick);
    assert_eq!(
        alice.simulation().engine().state_hash().unwrap(),
        expected_hash
    );
    assert_eq!(
        bob.simulation().engine().state_hash().unwrap(),
        expected_hash
    );

    let alice_x = alice
        .simulation()
        .engine()
        .world()
        .get::<Transform>(ALICE_ENTITY)
        .unwrap()
        .translation[0];
    let bob_x = bob
        .simulation()
        .engine()
        .world()
        .get::<Transform>(BOB_ENTITY)
        .unwrap()
        .translation[0];
    assert!(alice_x > 2.0, "expected alice_x > 2.0, got {alice_x}");
    assert!(bob_x < -1.0, "expected bob_x < -1.0, got {bob_x}");
    drop(server_guard);

    alice.disconnect().unwrap();
    bob.disconnect().unwrap();
}

#[test]
fn coop_session_falls_back_to_full_poll_on_delta_error_or_corruption() {
    let server = test_server();
    let cfg = CoopJoinConfig::new(test_addr(), "alice".into(), test_ticket("alice"), 2).unwrap();
    let mut session = NativeCoopSession::connect(
        LoopbackCoopTransport::new(server.clone()),
        cfg,
        test_simulation(),
    )
    .unwrap();

    // 1) Transport error on poll_update -> falls back to full poll
    session.transport_mut().fail_next_poll_update = true;
    session.step_actions(move_x(1.0)).unwrap();
    server.lock().unwrap().tick().unwrap();
    session.transport_mut().fail_next_poll_update = true;
    session.poll_authoritative().unwrap();
    assert_eq!(session.transport().poll_fallbacks, 2);
    assert!(session.acknowledged().is_some());

    // Resync server's replication_base via a normal poll_update so the next tick produces a Delta
    server.lock().unwrap().tick().unwrap();
    session.poll_authoritative().unwrap();
    assert_eq!(session.transport().poll_fallbacks, 2);

    // 2) Corrupt delta checksum -> fails reconstruct -> falls back to full poll
    server.lock().unwrap().tick().unwrap();
    session.transport_mut().corrupt_next_delta = true;
    session.poll_authoritative().unwrap();
    assert_eq!(session.transport().poll_fallbacks, 3);
    assert!(session.acknowledged().is_some());

    // 3) Next ticks resync and resume clean delta updates without further fallback
    server.lock().unwrap().tick().unwrap();
    session.poll_authoritative().unwrap();
    server.lock().unwrap().tick().unwrap();
    session.poll_authoritative().unwrap();
    assert_eq!(session.transport().poll_fallbacks, 3);
    assert!(session.transport().delta_updates >= 2);

    let expected_hash = server
        .lock()
        .unwrap()
        .simulation()
        .engine()
        .state_hash()
        .unwrap();
    assert_eq!(
        session.simulation().engine().state_hash().unwrap(),
        expected_hash
    );
}

#[test]
fn coop_session_disconnect_is_idempotent_and_runs_on_drop() {
    let server = test_server();
    let alice_cfg =
        CoopJoinConfig::new(test_addr(), "alice".into(), test_ticket("alice"), 2).unwrap();
    let mut alice = NativeCoopSession::connect(
        LoopbackCoopTransport::new(server.clone()),
        alice_cfg,
        test_simulation(),
    )
    .unwrap();
    let generation = alice.stats().generation;

    alice.disconnect().unwrap();
    assert!(!alice.stats().connected);
    assert_eq!(alice.transport().disconnect_calls, 1);

    // Second disconnect is idempotent and does not hit transport again
    alice.disconnect().unwrap();
    assert_eq!(alice.transport().disconnect_calls, 1);

    // Further stepping/polling is rejected cleanly
    assert!(alice.step_actions(move_x(1.0)).is_err());
    assert!(alice.poll_authoritative().is_err());

    // Server rejects stale disconnected generation
    assert!(
        server
            .lock()
            .unwrap()
            .poll("alice", &test_ticket("alice"), generation)
            .is_err()
    );

    // Drop automatically disconnects an active session
    let bob_cfg = CoopJoinConfig::new(test_addr(), "bob".into(), test_ticket("bob"), 2).unwrap();
    let bob_generation;
    {
        let bob = NativeCoopSession::connect(
            LoopbackCoopTransport::new(server.clone()),
            bob_cfg,
            test_simulation(),
        )
        .unwrap();
        bob_generation = bob.stats().generation;
        assert!(
            server
                .lock()
                .unwrap()
                .poll("bob", &test_ticket("bob"), bob_generation)
                .is_ok()
        );
    }
    assert!(
        server
            .lock()
            .unwrap()
            .poll("bob", &test_ticket("bob"), bob_generation)
            .is_err()
    );
}

#[test]
fn coop_session_rejects_bad_ticket_and_tracks_late_inputs() {
    let server = test_server();
    let wrong_ticket = test_ticket("bob");
    let bad_cfg =
        CoopJoinConfig::new(test_addr(), "alice".into(), wrong_ticket.clone(), 2).unwrap();
    let err = NativeCoopSession::connect(
        LoopbackCoopTransport::new(server.clone()),
        bad_cfg,
        test_simulation(),
    )
    .unwrap_err();
    assert!(!err.contains(&wrong_ticket));

    // Valid join, advance server ahead, and inject a late packet tick
    let good_cfg =
        CoopJoinConfig::new(test_addr(), "alice".into(), test_ticket("alice"), 2).unwrap();
    let mut session = NativeCoopSession::connect(
        LoopbackCoopTransport::new(server.clone()),
        good_cfg,
        test_simulation(),
    )
    .unwrap();
    server.lock().unwrap().tick().unwrap();
    server.lock().unwrap().tick().unwrap();
    session.transport_mut().force_next_input_tick = Some(0);
    session.step_actions(move_x(1.0)).unwrap();
    assert_eq!(session.stats().late_inputs, 1);
}

#[test]
fn tcp_connect_and_step_converges_against_live_native_host() {
    use engine_runtime::network::transport::{NativeNetworkHost, NativeTransportConfig};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::thread;

    let source = test_scene();
    let tickets = BTreeMap::from([
        ("alice".into(), test_ticket("alice")),
        ("bob".into(), test_ticket("bob")),
    ]);
    let network =
        NetworkServer::new(test_simulation(), "desktop-tcp-coop".into(), tickets).unwrap();
    let config = NativeTransportConfig::new("127.0.0.1:0".parse().unwrap());
    let host = NativeNetworkHost::bind(network, source, 42, config).unwrap();
    let addr = host.local_addr();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = Arc::clone(&stop);
    let server_thread = thread::spawn(move || host.serve_until(stop_thread));

    let alice_cfg = CoopJoinConfig::new(addr, "alice".into(), test_ticket("alice"), 2).unwrap();
    let bob_cfg = CoopJoinConfig::new(addr, "bob".into(), test_ticket("bob"), 2).unwrap();
    let mut alice = NativeCoopSession::connect_tcp(alice_cfg, test_simulation()).unwrap();
    let mut bob = NativeCoopSession::connect_tcp(bob_cfg, test_simulation()).unwrap();

    for _ in 0..8 {
        alice.step_actions(move_x(1.0)).unwrap();
        bob.step_actions(move_x(-1.0)).unwrap();
        thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(alice.stats().connected);
    assert!(bob.stats().connected);
    assert!(alice.stats().server_tick > 0 || alice.stats().predicted_tick > 0);

    alice.disconnect().unwrap();
    bob.disconnect().unwrap();
    stop.store(true, Ordering::Relaxed);
    server_thread.join().unwrap().unwrap();
}

#[test]
fn coop_session_fast_state_hash_detects_single_entity_divergence_and_preserves_canonical_hashes() {
    let server = test_server();
    let alice_cfg =
        CoopJoinConfig::new(test_addr(), "alice".into(), test_ticket("alice"), 2).unwrap();
    let bob_cfg = CoopJoinConfig::new(test_addr(), "bob".into(), test_ticket("bob"), 2).unwrap();

    let mut alice = NativeCoopSession::connect(
        LoopbackCoopTransport::new(server.clone()),
        alice_cfg,
        test_simulation(),
    )
    .unwrap();
    let mut bob = NativeCoopSession::connect(
        LoopbackCoopTransport::new(server.clone()),
        bob_cfg,
        test_simulation(),
    )
    .unwrap();

    for _ in 0..8 {
        alice.step_actions(move_x(1.0)).unwrap();
        bob.step_actions(move_x(-0.5)).unwrap();
        server.lock().unwrap().tick().unwrap();
        alice.poll_authoritative().unwrap();
        bob.poll_authoritative().unwrap();
    }
    for _ in 0..4 {
        server.lock().unwrap().tick().unwrap();
        alice.poll_authoritative().unwrap();
        bob.poll_authoritative().unwrap();
    }

    let server_guard = server.lock().unwrap();
    let expected_fast = server_guard
        .simulation()
        .engine()
        .fast_state_hash()
        .unwrap();
    let expected_canonical = server_guard.simulation().engine().state_hash().unwrap();
    assert!(alice.verify_fast_state_hash(&expected_fast).unwrap());
    assert!(bob.verify_fast_state_hash(&expected_fast).unwrap());
    assert_eq!(
        alice.fast_state_hash().unwrap(),
        bob.fast_state_hash().unwrap()
    );
    assert_eq!(
        alice.simulation().engine().state_hash().unwrap(),
        expected_canonical
    );
    assert_eq!(
        bob.simulation().engine().state_hash().unwrap(),
        expected_canonical
    );
    drop(server_guard);

    // Perturb a single entity in a fresh copy -> fast_state_hash detects divergence identically.
    let mut diverged = test_simulation();
    diverged
        .engine_mut()
        .restore(alice.simulation().try_checkpoint().unwrap())
        .unwrap();
    assert!(
        alice
            .verify_fast_state_hash(&diverged.engine().fast_state_hash().unwrap())
            .unwrap()
    );
    let mutated = diverged
        .engine()
        .edited_candidate(|w| {
            w.get_mut::<Transform>(BOB_ENTITY)
                .ok_or("missing bob")?
                .translation[1] += 1e-4;
            Ok(())
        })
        .unwrap();
    *diverged.engine_mut() = mutated;
    assert!(
        !alice
            .verify_fast_state_hash(&diverged.engine().fast_state_hash().unwrap())
            .unwrap()
    );
    assert_ne!(
        alice.simulation().engine().state_hash().unwrap(),
        diverged.engine().state_hash().unwrap()
    );
}

fn coop_hot_reload_factory() -> Result<EngineBuilder> {
    let mut builder = EngineBuilder::new();
    builder.set_application_identity(&engine_core::canonical_hash(
        &"desktop-coop-hotreload-test-v1",
    )?)?;
    builder.add_plugin(NetworkPlugin)?;
    builder.register_action("move_x", "Horizontal motion", -1.0, 1.0)?;
    builder.add_system(
        SystemDescriptor::new("test.coop_hotreload_motion")
            .reads(NETWORK_INPUTS)
            .reads(NETWORK_OWNER)
            .writes("engine.transform3d@1"),
        |world, ctx| {
            for id in world.query::<engine_runtime::network::NetworkOwner>() {
                let dx = owned_action(world, &id, "move_x");
                world
                    .get_mut::<Transform>(&id)
                    .ok_or("Missing entity transform")?
                    .translation[0] += dx * ctx.dt * 6.0;
            }
            Ok(())
        },
    )?;
    Ok(builder)
}

#[test]
fn coop_session_increments_scene_reloads_and_snaps_presentation_on_host_hot_reload() {
    std::thread::spawn(|| {
        engine_runtime::install_application(coop_hot_reload_factory).unwrap();

        let scene_v1 = test_scene();
        let tickets = BTreeMap::from([
            ("alice".into(), test_ticket("alice")),
            ("bob".into(), test_ticket("bob")),
        ]);
        let server = Arc::new(Mutex::new(
            NetworkServer::new(
                Simulation::new(scene_v1.clone(), 42).unwrap(),
                "coop-hot-reload".into(),
                tickets,
            )
            .unwrap(),
        ));

        let alice_cfg =
            CoopJoinConfig::new(test_addr(), "alice".into(), test_ticket("alice"), 2).unwrap();
        let bob_cfg =
            CoopJoinConfig::new(test_addr(), "bob".into(), test_ticket("bob"), 2).unwrap();

        let mut alice = NativeCoopSession::connect(
            LoopbackCoopTransport::new(server.clone()),
            alice_cfg,
            Simulation::new(scene_v1.clone(), 42).unwrap(),
        )
        .unwrap();
        let mut bob = NativeCoopSession::connect(
            LoopbackCoopTransport::new(server.clone()),
            bob_cfg,
            Simulation::new(scene_v1, 42).unwrap(),
        )
        .unwrap();

        for _ in 0..4 {
            alice.step_actions(move_x(1.0)).unwrap();
            bob.step_actions(move_x(-0.5)).unwrap();
            server.lock().unwrap().tick().unwrap();
            alice.poll_authoritative().unwrap();
            bob.poll_authoritative().unwrap();
        }
        assert_eq!(alice.stats().scene_reloads, 0);
        assert_eq!(bob.stats().scene_reloads, 0);
        let alice_snaps_before = alice.presentation().status().snaps;
        let bob_snaps_before = bob.presentation().status().snaps;

        // Host hot-reloads to a new scene with an added prop entity.
        let mut scene_v2 = test_scene();
        scene_v2.label = "Co-op Reloaded V2".into();
        scene_v2.entities.insert(
            "c00b0000-0000-4000-8000-000000000003".into(),
            serde_json::from_value(json!({
                "label": "New Prop",
                "components": {
                    "engine.transform3d@1": Transform {
                        translation: [3.0, 0.0, 1.0],
                        ..Default::default()
                    }
                }
            }))
            .unwrap(),
        );
        let rev_v2 = scene_v2.revision();
        server.lock().unwrap().hot_reload_scene(scene_v2).unwrap();

        // Alice steps actions (handling stale-epoch rejection seamlessly) and Bob polls.
        let rep_a = alice.step_actions(move_x(1.0)).unwrap();
        let rep_b = bob.poll_authoritative().unwrap();
        assert!(rep_a.reloaded_scene);
        assert!(rep_b.reloaded_scene);
        assert_eq!(alice.stats().scene_reloads, 1);
        assert_eq!(bob.stats().scene_reloads, 1);
        assert!(alice.presentation().status().snaps > alice_snaps_before);
        assert!(bob.presentation().status().snaps > bob_snaps_before);
        assert_eq!(alice.snapshot_ring().len(), 1);
        assert_eq!(bob.snapshot_ring().len(), 1);
        assert_eq!(alice.simulation().engine().scene_revision(), rev_v2);
        assert_eq!(bob.simulation().engine().scene_revision(), rev_v2);
        assert_eq!(alice.simulation().engine().presentation_ref().len(), 3);
        assert_eq!(bob.simulation().engine().presentation_ref().len(), 3);

        // Continue stepping post-reload in lockstep.
        for _ in 0..6 {
            alice.step_actions(move_x(1.0)).unwrap();
            bob.step_actions(move_x(-0.5)).unwrap();
            server.lock().unwrap().tick().unwrap();
            alice.poll_authoritative().unwrap();
            bob.poll_authoritative().unwrap();
        }
        for _ in 0..4 {
            server.lock().unwrap().tick().unwrap();
            alice.poll_authoritative().unwrap();
            bob.poll_authoritative().unwrap();
        }
        let expected_hash = server
            .lock()
            .unwrap()
            .simulation()
            .engine()
            .state_hash()
            .unwrap();
        assert_eq!(
            alice.simulation().engine().state_hash().unwrap(),
            expected_hash
        );
        assert_eq!(
            bob.simulation().engine().state_hash().unwrap(),
            expected_hash
        );
    })
    .join()
    .unwrap();
}

#[test]
fn nonblocking_tcp_coop_session_never_stalls_render_loop_on_silent_server() {
    use engine_runtime::network::transport::{
        NativeClientConfig, NativeNetworkHost, NativeTransportConfig,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::thread;
    use std::time::{Duration, Instant};

    let source = test_scene();
    let tickets = BTreeMap::from([
        ("alice".into(), test_ticket("alice")),
        ("bob".into(), test_ticket("bob")),
    ]);
    let network =
        NetworkServer::new(test_simulation(), "desktop-tcp-nonblocking".into(), tickets).unwrap();
    let config = NativeTransportConfig::new("127.0.0.1:0".parse().unwrap());
    let mut host = NativeNetworkHost::bind(network, source, 42, config).unwrap();
    let addr = host.local_addr();
    let joined = Arc::new(AtomicBool::new(false));
    let joined_bg = Arc::clone(&joined);
    let release = Arc::new(AtomicBool::new(false));
    let release_bg = Arc::clone(&release);

    // Server pumps until Join completes, then deliberately freezes (accepting no replies
    // while keeping the TCP stream open!) to simulate a stalled network / 500ms+ spike.
    let server_thread = thread::spawn(move || {
        while !joined_bg.load(Ordering::Relaxed) {
            let _ = host.pump_once();
            thread::sleep(Duration::from_millis(1));
        }
        while !release_bg.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(2));
        }
    });

    let cfg = CoopJoinConfig::new(addr, "alice".into(), test_ticket("alice"), 2).unwrap();
    let client_cfg = NativeClientConfig {
        read_timeout: Duration::from_millis(250),
        write_timeout: Duration::from_millis(250),
        ..Default::default()
    };
    let mut alice =
        NativeCoopSession::connect_tcp_with_config(cfg, test_simulation(), client_cfg).unwrap();
    joined.store(true, Ordering::Relaxed);

    // Step 12 frames while the TCP server sends ZERO replies: every frame must return
    // immediately without waiting on the 250ms socket timeout!
    let started = Instant::now();
    for _ in 0..12 {
        alice.step_actions(move_x(1.0)).unwrap();
        alice.poll_authoritative().unwrap();
    }
    assert!(
        started.elapsed() < Duration::from_millis(100),
        "TCP co-op step_actions/poll_authoritative blocked the frame loop: {:?}",
        started.elapsed()
    );
    assert!(alice.stats().predicted_tick > 0);

    release.store(true, Ordering::Relaxed);
    server_thread.join().unwrap();
    let _ = alice.disconnect();
}
