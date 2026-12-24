use super::*;
use engine_core::{EngineBuilder, SystemDescriptor, Transform};
use serde_json::json;

const ALICE_ID: &str = "c11e0000-0000-4000-8000-000000000001";
const BOB_ID: &str = "c11e0000-0000-4000-8000-000000000002";

fn prediction_scene(extra_entities: usize) -> engine_model::Scene {
    let mut entities = serde_json::Map::new();
    entities.insert(
        ALICE_ID.into(),
        json!({
            "label": "Alice",
            "components": {
                "engine.transform3d@1": Transform::default(),
                NETWORK_OWNER: { "peer": "alice" }
            }
        }),
    );
    entities.insert(
        BOB_ID.into(),
        json!({
            "label": "Bob",
            "components": {
                "engine.transform3d@1": Transform {
                    translation: [0.0, 2.0, 0.0],
                    ..Default::default()
                },
                NETWORK_OWNER: { "peer": "bob" }
            }
        }),
    );
    for idx in 0..extra_entities {
        let id = format!("c11e0000-0000-4000-8000-{:012x}", idx + 10);
        entities.insert(
            id,
            json!({
                "label": format!("Prop-{idx}"),
                "components": {
                    "engine.transform3d@1": Transform {
                        translation: [(idx % 64) as f32, 0.0, (idx / 64) as f32],
                        ..Default::default()
                    }
                }
            }),
        );
    }
    serde_json::from_value(json!({
        "schema_version": 1,
        "id": "c11e0000-0000-4000-8000-000000000000",
        "label": "PredictedClient fast_state_hash fixture",
        "entities": entities
    }))
    .unwrap()
}

fn prediction_sim(extra_entities: usize) -> Simulation {
    let mut b = EngineBuilder::new();
    b.set_application_identity(&engine_core::canonical_hash(&"client-fast-hash-v1").unwrap())
        .unwrap();
    b.add_plugin(NetworkPlugin).unwrap();
    b.register_action("move_x", "Horizontal motion", -1.0, 1.0)
        .unwrap();
    b.add_system(
        SystemDescriptor::new("fixture.client_motion")
            .reads(NETWORK_INPUTS)
            .reads(NETWORK_OWNER)
            .writes("engine.transform3d@1"),
        |w, c| {
            for id in w.query::<NetworkOwner>() {
                let dx = owned_action(w, &id, "move_x");
                let t = w
                    .get_mut::<Transform>(&id)
                    .ok_or("Missing client fixture transform")?;
                t.translation[0] += dx * c.dt * 4.0;
            }
            Ok(())
        },
    )
    .unwrap();
    Simulation::from_builder(b, prediction_scene(extra_entities), 77).unwrap()
}

#[test]
fn predicted_client_fast_state_hash_reconciliation_detects_single_entity_divergence_and_preserves_canonical_receipts()
 {
    let alice_ticket = "alice-fast-hash-ticket-0123456789abcdef0123456789";
    let bob_ticket = "bob-fast-hash-ticket-0123456789abcdef0123456789ab";
    let tickets = BTreeMap::from([
        ("alice".into(), alice_ticket.into()),
        ("bob".into(), bob_ticket.into()),
    ]);
    let mut server = NetworkServer::new(prediction_sim(64), "pred-fast".into(), tickets).unwrap();
    let mut alice_sim = prediction_sim(64);
    let id = NetworkIdentity::of(&alice_sim);
    let welcome = server.connect("alice", alice_ticket, &id).unwrap();
    let bob_welcome = server.connect("bob", bob_ticket, &id).unwrap();
    let mut alice = PredictedClient::connect(&mut alice_sim, welcome, 1).unwrap();

    // 1) Matching prediction (only Alice moves; Bob is idle) -> zero correction.
    let pkt0 = alice
        .predict(&mut alice_sim, BTreeMap::from([("move_x".into(), 1.0)]))
        .unwrap();
    assert_eq!(
        server.submit(alice_ticket, pkt0).unwrap(),
        InputAdmission::Queued
    );
    // Step server twice to reach tick 2 (alice predicted tick 1, so engine tick == 2).
    server.tick().unwrap();
    server.tick().unwrap();
    let frame0 = server
        .poll("alice", alice_ticket, alice.generation())
        .unwrap();
    assert_eq!(
        frame0.checkpoint.checksum,
        server.simulation().try_checkpoint().unwrap().checksum
    );
    let rep0 = alice.receive(&mut alice_sim, frame0).unwrap();
    assert!(
        !rep0.corrected,
        "matching prediction must not flag a correction"
    );
    assert_eq!(rep0.corrections, 0);
    assert_eq!(
        alice_sim.engine().state_hash().unwrap(),
        server.simulation().engine().state_hash().unwrap()
    );

    // 2) Divergent remote action (Bob moves on tick 3 while Alice only predicted herself)
    // -> single-entity divergence detected by `fast_state_hash()`!
    let pkt1 = alice
        .predict(&mut alice_sim, BTreeMap::from([("move_x".into(), 1.0)]))
        .unwrap();
    let bob_pkt = InputPacket {
        session: bob_welcome.session.clone(),
        peer: "bob".into(),
        generation: bob_welcome.generation,
        ownership_epoch: bob_welcome.ownership_epoch,
        sequence: 1,
        tick: pkt1.tick,
        actions: BTreeMap::from([("move_x".into(), -0.5)]),
    };
    assert_eq!(
        server.submit(alice_ticket, pkt1).unwrap(),
        InputAdmission::Queued
    );
    assert_eq!(
        server.submit(bob_ticket, bob_pkt).unwrap(),
        InputAdmission::Queued
    );
    // Step server through both the idle lead tick and `pkt1.tick` where Bob's input applies.
    server.tick().unwrap();
    server.tick().unwrap();
    let frame1 = server
        .poll("alice", alice_ticket, alice.generation())
        .unwrap();
    let expected_canonical = server.simulation().engine().state_hash().unwrap();
    let expected_cp_checksum = server.simulation().try_checkpoint().unwrap().checksum;
    let rep1 = alice.receive(&mut alice_sim, frame1).unwrap();
    assert!(
        rep1.corrected,
        "single-entity divergence must be detected via fast_state_hash()"
    );
    assert_eq!(rep1.corrections, 1);
    assert_eq!(alice_sim.engine().state_hash().unwrap(), expected_canonical);
    assert_eq!(
        alice_sim.try_checkpoint().unwrap().checksum,
        expected_cp_checksum
    );
    assert_eq!(
        alice_sim.engine().fast_state_hash().unwrap(),
        server.simulation().engine().fast_state_hash().unwrap()
    );
}

fn hot_reload_app_factory() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.set_application_identity(&engine_core::canonical_hash(&"client-hot-reload-v1")?)?;
    b.add_plugin(NetworkPlugin)?;
    b.register_action("move_x", "Horizontal motion", -1.0, 1.0)?;
    b.add_system(
        SystemDescriptor::new("fixture.hot_reload_motion")
            .reads(NETWORK_INPUTS)
            .reads(NETWORK_OWNER)
            .writes("engine.transform3d@1"),
        |w, c| {
            for id in w.query::<NetworkOwner>() {
                let dx = owned_action(w, &id, "move_x");
                let t = w
                    .get_mut::<Transform>(&id)
                    .ok_or("Missing hot-reload fixture transform")?;
                t.translation[0] += dx * c.dt * 4.0;
            }
            Ok(())
        },
    )?;
    Ok(b)
}

fn hot_reload_scene_v(label: &str, extra_entities: usize, alice_x: f32) -> engine_model::Scene {
    let mut scene = prediction_scene(extra_entities);
    scene.label = label.into();
    if let Some(alice) = scene.entities.get_mut(ALICE_ID) {
        alice.components.insert(
            "engine.transform3d@1".into(),
            serde_json::to_value(Transform {
                translation: [alice_x, 0.0, 0.0],
                ..Default::default()
            })
            .unwrap(),
        );
    }
    scene
}

#[test]
fn two_peer_synchronized_hot_reload_converges_and_drops_stale_inputs() {
    std::thread::spawn(|| {
        crate::install_application(hot_reload_app_factory).unwrap();

        let alice_ticket = "alice-hot-reload-ticket-0123456789abcdef012345678";
        let bob_ticket = "bob-hot-reload-ticket-0123456789abcdef0123456789a";
        let tickets = BTreeMap::from([
            ("alice".into(), alice_ticket.into()),
            ("bob".into(), bob_ticket.into()),
        ]);
        let scene_v1 = hot_reload_scene_v("Scene V1", 1, 0.0);
        let rev_v1 = scene_v1.revision();

        let mut server = NetworkServer::new(
            Simulation::new(scene_v1.clone(), 77).unwrap(),
            "hot-reload-sync".into(),
            tickets,
        )
        .unwrap();
        let mut alice_sim = Simulation::new(scene_v1.clone(), 77).unwrap();
        let mut bob_sim = Simulation::new(scene_v1, 77).unwrap();
        let id = NetworkIdentity::of(&alice_sim);
        let alice_welcome = server.connect("alice", alice_ticket, &id).unwrap();
        let bob_welcome = server.connect("bob", bob_ticket, &id).unwrap();
        let prev_pres_epoch = alice_welcome.presentation_epoch;
        let mut alice = PredictedClient::connect(&mut alice_sim, alice_welcome, 2).unwrap();
        let mut bob = PredictedClient::connect(&mut bob_sim, bob_welcome, 2).unwrap();

        // Pre-reload ticks in lockstep.
        for _ in 0..4 {
            let pa = alice
                .predict(&mut alice_sim, BTreeMap::from([("move_x".into(), 1.0)]))
                .unwrap();
            let pb = bob
                .predict(&mut bob_sim, BTreeMap::from([("move_x".into(), -0.5)]))
                .unwrap();
            assert_eq!(
                server.submit(alice_ticket, pa).unwrap(),
                InputAdmission::Queued
            );
            assert_eq!(
                server.submit(bob_ticket, pb).unwrap(),
                InputAdmission::Queued
            );
            server.tick().unwrap();
            let ua = server
                .poll_update(
                    "alice",
                    alice_ticket,
                    alice.generation(),
                    Some(&alice.acknowledged_frame().unwrap()),
                )
                .unwrap();
            let ub = server
                .poll_update(
                    "bob",
                    bob_ticket,
                    bob.generation(),
                    Some(&bob.acknowledged_frame().unwrap()),
                )
                .unwrap();
            assert!(
                !alice
                    .receive_update(&mut alice_sim, ua)
                    .unwrap()
                    .reloaded_scene
            );
            assert!(!bob.receive_update(&mut bob_sim, ub).unwrap().reloaded_scene);
        }

        // Capture a stale pre-reload input packet before the host hot-reloads.
        let stale_pkt = alice
            .predict(&mut alice_sim, BTreeMap::from([("move_x".into(), 1.0)]))
            .unwrap();

        // Host hot-reloads to Scene V2 with extra entities & shifted starting pose.
        let scene_v2 = hot_reload_scene_v("Scene V2", 4, 3.5);
        let expected_rev_v2 = scene_v2.revision();
        assert_ne!(expected_rev_v2, rev_v1);
        let returned_rev = server.hot_reload_scene(scene_v2).unwrap();
        assert_eq!(returned_rev, expected_rev_v2);
        assert_eq!(server.identity().source, expected_rev_v2);

        // Stale pre-reload packet must be rejected by the host.
        assert!(server.submit(alice_ticket, stale_pkt).is_err());

        // Alice polls immediately at tick 0 -> receives full frame with reloaded_scene == true.
        let update_a = server
            .poll_update(
                "alice",
                alice_ticket,
                alice.generation(),
                Some(&alice.acknowledged_frame().unwrap()),
            )
            .unwrap();
        let FrameUpdate::Full { frame: ref fa } = update_a else {
            panic!("hot-reload must publish a full ServerFrame");
        };
        assert!(fa.ownership_epoch > 0);
        assert!(fa.presentation_epoch > prev_pres_epoch);
        let rep_a = alice.receive_update(&mut alice_sim, update_a).unwrap();
        assert!(rep_a.reloaded_scene);
        assert!(rep_a.corrected);
        assert!(!rep_a.ignored);
        assert_eq!(rep_a.pending, 0);
        assert_eq!(alice_sim.engine().scene_revision(), expected_rev_v2);
        assert_eq!(
            alice_sim.engine().state_hash().unwrap(),
            server.simulation().engine().state_hash().unwrap()
        );

        // Advance host 2 ticks BEFORE Bob polls (testing reload_source with tick > 0!).
        let pa_post = alice
            .predict(&mut alice_sim, BTreeMap::from([("move_x".into(), 0.75)]))
            .unwrap();
        assert_eq!(
            server.submit(alice_ticket, pa_post).unwrap(),
            InputAdmission::Queued
        );
        server.tick().unwrap();
        server.tick().unwrap();
        server.tick().unwrap();

        let update_b = server
            .poll_update(
                "bob",
                bob_ticket,
                bob.generation(),
                Some(&bob.acknowledged_frame().unwrap()),
            )
            .unwrap();
        let rep_b = bob.receive_update(&mut bob_sim, update_b).unwrap();
        assert!(rep_b.reloaded_scene);
        assert!(rep_b.corrected);
        assert_eq!(rep_b.pending, 0);
        assert_eq!(bob_sim.engine().scene_revision(), expected_rev_v2);
        assert_eq!(
            bob_sim.engine().state_hash().unwrap(),
            server.simulation().engine().state_hash().unwrap()
        );

        // Simulate post-reload inputs from both peers in bit-exact lockstep.
        for _ in 0..8 {
            let pa = alice
                .predict(&mut alice_sim, BTreeMap::from([("move_x".into(), 1.0)]))
                .unwrap();
            let pb = bob
                .predict(&mut bob_sim, BTreeMap::from([("move_x".into(), -0.25)]))
                .unwrap();
            assert_eq!(
                server.submit(alice_ticket, pa).unwrap(),
                InputAdmission::Queued
            );
            assert_eq!(
                server.submit(bob_ticket, pb).unwrap(),
                InputAdmission::Queued
            );
            server.tick().unwrap();
            let ua = server
                .poll_update(
                    "alice",
                    alice_ticket,
                    alice.generation(),
                    Some(&alice.acknowledged_frame().unwrap()),
                )
                .unwrap();
            let ub = server
                .poll_update(
                    "bob",
                    bob_ticket,
                    bob.generation(),
                    Some(&bob.acknowledged_frame().unwrap()),
                )
                .unwrap();
            assert!(
                !alice
                    .receive_update(&mut alice_sim, ua)
                    .unwrap()
                    .reloaded_scene
            );
            assert!(!bob.receive_update(&mut bob_sim, ub).unwrap().reloaded_scene);
        }
        for _ in 0..4 {
            server.tick().unwrap();
            let fa = server
                .poll("alice", alice_ticket, alice.generation())
                .unwrap();
            let fb = server.poll("bob", bob_ticket, bob.generation()).unwrap();
            alice.receive(&mut alice_sim, fa).unwrap();
            bob.receive(&mut bob_sim, fb).unwrap();
        }

        let expected_hash = server.simulation().engine().state_hash().unwrap();
        assert_eq!(alice_sim.engine().state_hash().unwrap(), expected_hash);
        assert_eq!(bob_sim.engine().state_hash().unwrap(), expected_hash);
        assert_eq!(alice_sim.engine().scene_revision(), expected_rev_v2);
        assert_eq!(bob_sim.engine().scene_revision(), expected_rev_v2);
    })
    .join()
    .unwrap();
}

#[test]
fn failed_hot_reload_scene_rolls_back_cleanly_without_disturbing_peers() {
    std::thread::spawn(|| {
        crate::install_application(hot_reload_app_factory).unwrap();

        let alice_ticket = "alice-rollback-ticket-0123456789abcdef0123456789a";
        let bob_ticket = "bob-rollback-ticket-0123456789abcdef0123456789abc";
        let tickets = BTreeMap::from([
            ("alice".into(), alice_ticket.into()),
            ("bob".into(), bob_ticket.into()),
        ]);
        let scene_v1 = hot_reload_scene_v("Stable Scene", 1, 0.0);
        let rev_v1 = scene_v1.revision();

        let mut server = NetworkServer::new(
            Simulation::new(scene_v1.clone(), 77).unwrap(),
            "hot-reload-rollback".into(),
            tickets,
        )
        .unwrap();
        let mut alice_sim = Simulation::new(scene_v1, 77).unwrap();
        let id = NetworkIdentity::of(&alice_sim);
        let welcome = server.connect("alice", alice_ticket, &id).unwrap();
        let mut alice = PredictedClient::connect(&mut alice_sim, welcome, 1).unwrap();
        server.tick().unwrap();
        let hash_before = server.simulation().engine().state_hash().unwrap();

        // 1) Unknown NetworkOwner peer ("charlie") -> rejected cleanly.
        let mut unknown_owner_scene = hot_reload_scene_v("Unknown Owner", 1, 1.0);
        unknown_owner_scene.entities.insert(
            "c11e0000-0000-4000-8000-000000000099".into(),
            serde_json::from_value(json!({
                "label": "Charlie",
                "components": {
                    "engine.transform3d@1": Transform::default(),
                    NETWORK_OWNER: { "peer": "charlie" }
                }
            }))
            .unwrap(),
        );
        assert!(server.hot_reload_scene(unknown_owner_scene).is_err());

        // 2) Unknown/bad component -> rejected cleanly.
        let mut bad_component_scene = hot_reload_scene_v("Bad Component", 1, 1.0);
        bad_component_scene
            .entities
            .get_mut(ALICE_ID)
            .unwrap()
            .components
            .insert("unknown.bogus@99".into(), json!({"x": 1}));
        assert!(server.hot_reload_scene(bad_component_scene).is_err());

        // Live host state and connected peer are completely undisturbed.
        assert_eq!(server.identity().source, rev_v1);
        assert_eq!(
            server.simulation().engine().state_hash().unwrap(),
            hash_before
        );
        let frame = server
            .poll("alice", alice_ticket, alice.generation())
            .unwrap();
        assert_eq!(frame.ownership_epoch, 0);
        let rep = alice.receive(&mut alice_sim, frame).unwrap();
        assert!(!rep.reloaded_scene);
        assert_eq!(alice_sim.engine().state_hash().unwrap(), hash_before);
    })
    .join()
    .unwrap();
}

#[test]
fn same_epoch_scene_revision_mismatch_is_strictly_rejected() {
    std::thread::spawn(|| {
        crate::install_application(hot_reload_app_factory).unwrap();

        let alice_ticket = "alice-epoch-guard-ticket-0123456789abcdef01234567";
        let bob_ticket = "bob-epoch-guard-ticket-0123456789abcdef0123456789";
        let tickets = BTreeMap::from([
            ("alice".into(), alice_ticket.into()),
            ("bob".into(), bob_ticket.into()),
        ]);
        let scene_v1 = hot_reload_scene_v("Epoch Guard V1", 1, 0.0);
        let scene_v2 = hot_reload_scene_v("Epoch Guard V2", 2, 1.0);
        let rev_v1 = scene_v1.revision();

        let mut server = NetworkServer::new(
            Simulation::new(scene_v1.clone(), 77).unwrap(),
            "epoch-guard".into(),
            tickets,
        )
        .unwrap();
        let mut alice_sim = Simulation::new(scene_v1, 77).unwrap();
        let id = NetworkIdentity::of(&alice_sim);
        let welcome = server.connect("alice", alice_ticket, &id).unwrap();
        let mut alice = PredictedClient::connect(&mut alice_sim, welcome, 1).unwrap();

        // Craft a spoofed frame with a different scene revision at the SAME ownership_epoch.
        let mut forged = server
            .poll("alice", alice_ticket, alice.generation())
            .unwrap();
        let v2_sim = Simulation::new(scene_v2, 77).unwrap();
        forged.identity.source = v2_sim.engine().scene_revision().to_owned();
        forged.checkpoint = v2_sim.try_checkpoint().unwrap();
        assert_eq!(forged.ownership_epoch, 0);

        let err = alice.receive(&mut alice_sim, forged).unwrap_err();
        assert!(
            err.contains("ownership epoch"),
            "expected ownership epoch error, got: {err}"
        );
        assert_eq!(alice_sim.engine().scene_revision(), rev_v1);
        assert_eq!(alice.authoritative_frame().identity.source, rev_v1);
    })
    .join()
    .unwrap();
}

#[test]
fn configurable_future_window_adaptive_lead_and_resend_buffer_work_up_to_32_ticks() {
    let alice_ticket = "alice-window32-ticket-0123456789abcdef0123456789";
    let bob_ticket = "bob-window32-ticket-0123456789abcdef0123456789ab";
    let tickets = BTreeMap::from([
        ("alice".into(), alice_ticket.into()),
        ("bob".into(), bob_ticket.into()),
    ]);
    let mut server = NetworkServer::new(prediction_sim(0), "win-32".into(), tickets)
        .unwrap()
        .with_max_future_ticks(MAX_CONFIGURABLE_FUTURE_TICKS)
        .unwrap();
    assert_eq!(server.max_future_ticks(), 32);
    assert!(server.set_max_future_ticks(0).is_err());
    assert!(
        server
            .set_max_future_ticks(MAX_CONFIGURABLE_FUTURE_TICKS + 1)
            .is_err()
    );

    let mut alice_sim = prediction_sim(0);
    let id = NetworkIdentity::of(&alice_sim);
    let welcome = server.connect("alice", alice_ticket, &id).unwrap();
    assert_eq!(welcome.max_future_ticks, 32);
    // Lead 31 is valid when max_future_ticks == 32, while 32 is rejected.
    assert!(PredictedClient::connect(&mut alice_sim, welcome.clone(), 32).is_err());
    let mut alice = PredictedClient::connect(&mut alice_sim, welcome, 31).unwrap();
    assert_eq!(alice.lead(), 31);
    assert_eq!(alice.max_future_ticks(), 32);

    // Adaptive lead tracks 150 ms RTT + 30 ms jitter cleanly with hysteresis.
    alice.set_adaptive_lead(true);
    assert!(alice.adaptive_lead());
    let lead_150 = alice.adapt_lead_for_rtt_ms(150.0, 30.0).unwrap();
    assert_eq!(lead_150, 13);
    // Small variation inside deadband does not oscillate.
    assert_eq!(alice.adapt_lead_for_rtt_ms(146.0, 29.0).unwrap(), 13);
    assert_eq!(alice.adapt_lead_for_rtt_ms(152.0, 30.0).unwrap(), 13);
    // Higher RTT raises lead quickly; lower RTT decays smoothly.
    let lead_high = alice.adapt_lead_for_rtt_ms(260.0, 40.0).unwrap();
    assert!(lead_high > 13 && lead_high <= 31);
    let mut decayed = lead_high;
    for _ in 0..25 {
        decayed = alice.adapt_lead_for_rtt_ms(20.0, 5.0).unwrap();
    }
    assert!(decayed < lead_150);
    assert!(alice.adapt_lead_for_rtt_ms(-1.0, 0.0).is_err());
    assert!(alice.adapt_lead_for_rtt_ms(f32::NAN, 0.0).is_err());

    // Recent input resend buffer recovers dropped packets cleanly.
    alice.set_lead(13).unwrap();
    let mut packets = Vec::new();
    for i in 0..5 {
        let p = alice
            .predict(
                &mut alice_sim,
                BTreeMap::from([("move_x".into(), (i as f32 + 1.0) * 0.1)]),
            )
            .unwrap();
        packets.push(p);
    }
    let resent = alice.recent_input_packets(3);
    assert_eq!(resent.len(), 3);
    assert_eq!(resent[0], packets[2]);
    assert_eq!(resent[1], packets[3]);
    assert_eq!(resent[2], packets[4]);
    // Simulate dropping packets[3]: submit packets[0..=2] and packets[4], then recover via resend.
    assert_eq!(
        server.submit(alice_ticket, packets[0].clone()).unwrap(),
        InputAdmission::Queued
    );
    assert_eq!(
        server.submit(alice_ticket, packets[1].clone()).unwrap(),
        InputAdmission::Queued
    );
    assert_eq!(
        server.submit(alice_ticket, packets[2].clone()).unwrap(),
        InputAdmission::Queued
    );
    assert_eq!(
        server.submit(alice_ticket, packets[4].clone()).unwrap(),
        InputAdmission::Queued
    );
    // Resending recent_input_packets(3) duplicates [2] and [4] and queues the dropped [3]!
    assert_eq!(
        server.submit(alice_ticket, resent[0].clone()).unwrap(),
        InputAdmission::Duplicate
    );
    assert_eq!(
        server.submit(alice_ticket, resent[1].clone()).unwrap(),
        InputAdmission::Queued
    );
    assert_eq!(
        server.submit(alice_ticket, resent[2].clone()).unwrap(),
        InputAdmission::Duplicate
    );
}

#[test]
fn world_and_platform_correction_distances_and_held_remote_input_prediction() {
    const SHIP_ID: &str = "c11e0000-0000-4000-8000-0000000000aa";
    let scene: engine_model::Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "c11e0000-0000-4000-8000-0000000000ff",
        "label": "Shared Ship Correction Fixture",
        "entities": {
            SHIP_ID: {
                "label": "Ship",
                "components": {
                    "engine.transform3d@1": Transform::default(),
                    NETWORK_OWNER: { "peer": "bob" }
                }
            },
            ALICE_ID: {
                "label": "AliceRider",
                "parent": SHIP_ID,
                "components": {
                    "engine.transform3d@1": Transform {
                        translation: [1.0, 1.0, 0.0],
                        ..Default::default()
                    },
                    NETWORK_OWNER: { "peer": "alice" }
                }
            }
        }
    }))
    .unwrap();
    let make_sim = || {
        let mut b = EngineBuilder::new();
        b.set_application_identity(&engine_core::canonical_hash(&"ship-corr-v1").unwrap())
            .unwrap();
        b.add_plugin(NetworkPlugin).unwrap();
        b.register_action("helm_x", "Ship thrust", -1.0, 1.0)
            .unwrap();
        b.register_action("walk_x", "Deck walk", -1.0, 1.0).unwrap();
        b.add_system(
            SystemDescriptor::new("fixture.ship_and_rider")
                .reads(NETWORK_INPUTS)
                .reads(NETWORK_OWNER)
                .writes("engine.transform3d@1"),
            |w, c| {
                let helm = owned_action(w, SHIP_ID, "helm_x");
                w.get_mut::<Transform>(SHIP_ID).unwrap().translation[0] += helm * c.dt * 12.0;
                let walk = owned_action(w, ALICE_ID, "walk_x");
                w.get_mut::<Transform>(ALICE_ID).unwrap().translation[0] += walk * c.dt * 3.0;
                Ok(())
            },
        )
        .unwrap();
        Simulation::from_builder(b, scene.clone(), 9).unwrap()
    };

    let run_mode = |predict_remote: bool| {
        let alice_ticket = "alice-ship-corr-ticket-0123456789abcdef012345678";
        let bob_ticket = "bob-ship-corr-ticket-0123456789abcdef0123456789a";
        let tickets = BTreeMap::from([
            ("alice".into(), alice_ticket.into()),
            ("bob".into(), bob_ticket.into()),
        ]);
        let mut server = NetworkServer::new(make_sim(), "ship-corr".into(), tickets)
            .unwrap()
            .with_max_future_ticks(20)
            .unwrap();
        let mut alice_sim = make_sim();
        let mut bob_sim = make_sim();
        let id = NetworkIdentity::of(&alice_sim);
        let aw = server.connect("alice", alice_ticket, &id).unwrap();
        let bw = server.connect("bob", bob_ticket, &id).unwrap();
        let mut alice = PredictedClient::connect(&mut alice_sim, aw, 10).unwrap();
        let mut bob = PredictedClient::connect(&mut bob_sim, bw, 10).unwrap();
        alice.set_predict_remote_inputs(predict_remote);

        let mut metrics = CorrectionMetrics::default();
        for step in 0..40 {
            let pa = alice
                .predict(&mut alice_sim, BTreeMap::from([("walk_x".into(), 0.5)]))
                .unwrap();
            let pb = bob
                .predict(&mut bob_sim, BTreeMap::from([("helm_x".into(), 1.0)]))
                .unwrap();
            server.submit(alice_ticket, pa).unwrap();
            server.submit(bob_ticket, pb).unwrap();
            server.tick().unwrap();
            let fa = server
                .poll("alice", alice_ticket, alice.generation())
                .unwrap();
            let fb = server.poll("bob", bob_ticket, bob.generation()).unwrap();
            let rep = alice.receive(&mut alice_sim, fa).unwrap();
            bob.receive(&mut bob_sim, fb).unwrap();
            // Measure steady-state after the initial ramp when Bob's held helm is active.
            if step >= 15 {
                metrics.record(&rep);
            }
        }
        metrics
    };

    let idle_metrics = run_mode(false);
    let held_metrics = run_mode(true);

    // Without held remote input prediction, Alice snaps in world space every tick while
    // her platform-local distance stays ~0 because she is parented to the ship!
    assert!(
        idle_metrics.max_world_correction_m > 0.15,
        "expected large world correction without remote input prediction, got {idle_metrics:?}"
    );
    assert!(
        idle_metrics.max_platform_correction_m < 1e-4,
        "platform-local distance should stay ~0 for rider parented to ship, got {idle_metrics:?}"
    );

    // With held remote input prediction, steady-state corrections drop to zero!
    assert_eq!(held_metrics.corrected_samples, 0);
    assert_eq!(held_metrics.max_world_correction_m, 0.0);
    assert_eq!(held_metrics.corrections_over_25cm, 0);
}
