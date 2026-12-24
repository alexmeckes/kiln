use engine_core::{EngineBuilder, SystemDescriptor, Transform};
use engine_runtime::network::{
    Actions, CorrectionMetrics, ImpairedNetTransport, ImpairmentStats, InputAdmission, InputPacket,
    MAX_CONFIGURABLE_FUTURE_TICKS, MAX_PEERS, NETWORK_INPUTS, NETWORK_OWNER, NetChannel, NetPacket,
    NetTransport, NetworkIdentity, NetworkImpairmentConfig, NetworkPlugin, NetworkServer,
    PredictedClient, PredictionReport, ServerFrame, owned_action,
};
use engine_runtime::{Simulation, TICK_HZ};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

const PEER_COUNT: usize = 10;
const SHIP_ID: &str = "b0010000-0000-4000-8000-000000000000";

fn peer_name(idx: usize) -> String {
    format!("peer_{idx}")
}

fn peer_entity_id(idx: usize) -> String {
    format!("b0010000-0000-4000-8000-{:012x}", idx + 1)
}

fn peer_ticket(idx: usize) -> String {
    format!("bad-net-peer-{idx:02}-invitation-ticket-0123456789abcdef")
}

fn ship_scene() -> engine_model::Scene {
    let mut entities = serde_json::Map::new();
    entities.insert(
        SHIP_ID.into(),
        json!({
            "label": "SharedShip",
            "components": {
                "engine.transform3d@1": Transform::default(),
                NETWORK_OWNER: { "peer": peer_name(0) }
            }
        }),
    );
    for idx in 0..PEER_COUNT {
        let deck_x = (idx as f32 - 4.5) * 0.8;
        let deck_z = if idx.is_multiple_of(2) { -1.2 } else { 1.2 };
        entities.insert(
            peer_entity_id(idx),
            json!({
                "label": format!("Crew-{idx}"),
                "parent": SHIP_ID,
                "components": {
                    "engine.transform3d@1": Transform {
                        translation: [deck_x, 1.0, deck_z],
                        ..Default::default()
                    },
                    NETWORK_OWNER: { "peer": peer_name(idx) }
                }
            }),
        );
    }
    serde_json::from_value(json!({
        "schema_version": 1,
        "id": "b0010000-0000-4000-8000-ffffffffffff",
        "label": "10-Peer Bad-Network Ship Fixture",
        "entities": entities
    }))
    .unwrap()
}

fn ship_simulation() -> Simulation {
    let mut b = EngineBuilder::new();
    b.set_application_identity(&engine_core::canonical_hash(&"bad-network-ship-v1").unwrap())
        .unwrap();
    b.add_plugin(NetworkPlugin).unwrap();
    b.register_action("helm_x", "Ship thrust", -1.0, 1.0)
        .unwrap();
    b.register_action("helm_yaw", "Ship turn rate", -1.0, 1.0)
        .unwrap();
    b.register_action("walk_x", "Crew deck X walk", -1.0, 1.0)
        .unwrap();
    b.register_action("walk_z", "Crew deck Z walk", -1.0, 1.0)
        .unwrap();
    b.add_system(
        SystemDescriptor::new("fixture.ship_and_crew")
            .reads(NETWORK_INPUTS)
            .reads(NETWORK_OWNER)
            .writes("engine.transform3d@1"),
        |w, c| {
            let helm_x = owned_action(w, SHIP_ID, "helm_x");
            let helm_yaw = owned_action(w, SHIP_ID, "helm_yaw");
            {
                let ship = w
                    .get_mut::<Transform>(SHIP_ID)
                    .ok_or("Missing ship transform")?;
                let q = glam::Quat::from_array(ship.rotation);
                let delta_q = glam::Quat::from_rotation_y(helm_yaw * c.dt * 0.65);
                let next_q = (delta_q * q).normalize();
                let forward = next_q * glam::Vec3::X;
                let step = forward * (helm_x * c.dt * 6.0);
                ship.translation[0] += step.x;
                ship.translation[1] += step.y;
                ship.translation[2] += step.z;
                ship.rotation = next_q.to_array();
            }
            for idx in 0..PEER_COUNT {
                let id = peer_entity_id(idx);
                let wx = owned_action(w, &id, "walk_x");
                let wz = owned_action(w, &id, "walk_z");
                let t = w
                    .get_mut::<Transform>(&id)
                    .ok_or("Missing crew transform")?;
                t.translation[0] += wx * c.dt * 1.5;
                t.translation[2] += wz * c.dt * 1.5;
            }
            Ok(())
        },
    )
    .unwrap();
    Simulation::from_builder(b, ship_scene(), 295).unwrap()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct PeerRunSummary {
    peer: String,
    final_lead: u64,
    queued_inputs: u64,
    duplicate_inputs: u64,
    late_inputs: u64,
    steady_metrics: CorrectionMetrics,
    reports: Vec<PredictionReport>,
    c2s_stats: ImpairmentStats,
    s2c_stats: ImpairmentStats,
    final_state_hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct HarnessResult {
    server_state_hash: String,
    aggregate_steady_metrics: CorrectionMetrics,
    peers: Vec<PeerRunSummary>,
}

struct PeerNode {
    name: String,
    ticket: String,
    sim: Simulation,
    client: PredictedClient,
    c2s: ImpairedNetTransport<engine_runtime::network::MemoryNetTransport>,
    s2c: ImpairedNetTransport<engine_runtime::network::MemoryNetTransport>,
    queued_inputs: u64,
    duplicate_inputs: u64,
    late_inputs: u64,
    steady_metrics: CorrectionMetrics,
    reports: Vec<PredictionReport>,
}

fn actions_for_peer(peer_idx: usize, tick: u64) -> Actions {
    if peer_idx == 0 {
        // Helmsman holds steady forward thrust and steady turn rate.
        let mut a = Actions::new();
        if tick >= 5 {
            a.insert("helm_x".into(), 1.0);
            a.insert("helm_yaw".into(), 0.5);
        }
        a
    } else {
        // Riders walk gently on deck in deterministic patterns.
        let mut a = Actions::new();
        let phase = (tick / 60 + peer_idx as u64) % 2;
        a.insert("walk_x".into(), if phase == 0 { 0.4 } else { -0.4 });
        a.insert(
            "walk_z".into(),
            if peer_idx.is_multiple_of(2) {
                0.2
            } else {
                -0.2
            },
        );
        a
    }
}

fn run_ten_client_harness(
    seed: u64,
    ticks: u64,
    steady_start_tick: u64,
    predict_remote_inputs: bool,
    redundancy: usize,
) -> HarnessResult {
    const {
        assert!(MAX_PEERS >= PEER_COUNT);
        assert!(MAX_CONFIGURABLE_FUTURE_TICKS >= 20);
    }

    let mut tickets = BTreeMap::new();
    for idx in 0..PEER_COUNT {
        tickets.insert(peer_name(idx), peer_ticket(idx));
    }
    let mut server = NetworkServer::new(ship_simulation(), "bad-net-10".into(), tickets)
        .unwrap()
        .with_max_future_ticks(20)
        .unwrap();
    let identity = server.identity().clone();

    let mut welcomes = Vec::with_capacity(PEER_COUNT);
    for idx in 0..PEER_COUNT {
        let name = peer_name(idx);
        let ticket = peer_ticket(idx);
        welcomes.push(server.connect(&name, &ticket, &identity).unwrap());
    }
    // Model the 75 ms (4-5 tick) one-way welcome delivery delay before clients start predicting,
    // so `last_tick` starts 5 ticks behind the live server tick just as on a real 150 ms RTT link.
    for _ in 0..5 {
        server.tick().unwrap();
    }

    let mut nodes = Vec::with_capacity(PEER_COUNT);
    for (idx, welcome) in welcomes.into_iter().enumerate() {
        let name = peer_name(idx);
        let ticket = peer_ticket(idx);
        let mut sim = ship_simulation();
        let mut client = PredictedClient::connect(&mut sim, welcome, 2).unwrap();
        client.set_adaptive_lead(true);
        client.set_predict_remote_inputs(predict_remote_inputs);
        // Adapt lead to the target 150 ms RTT + 30 ms jitter profile -> lead 13 ticks.
        let adapted = client.adapt_lead_for_rtt_ms(150.0, 30.0).unwrap();
        assert_eq!(adapted, 13);

        let c2s_cfg =
            NetworkImpairmentConfig::target_internet(seed.wrapping_add((idx as u64) * 2 + 1));
        let s2c_cfg =
            NetworkImpairmentConfig::target_internet(seed.wrapping_add((idx as u64) * 2 + 2));
        let (c2s, s2c) = ImpairedNetTransport::memory_pair(c2s_cfg, s2c_cfg).unwrap();

        nodes.push(PeerNode {
            name,
            ticket,
            sim,
            client,
            c2s,
            s2c,
            queued_inputs: 0,
            duplicate_inputs: 0,
            late_inputs: 0,
            steady_metrics: CorrectionMetrics::default(),
            reports: Vec::new(),
        });
    }

    let mut frame_seq = 0u64;
    let mut input_bundle_seq = 0u64;

    for tick in 0..ticks {
        let now_ms = (tick * 1000) / u64::from(TICK_HZ);
        for node in &mut nodes {
            node.c2s.set_time_ms(now_ms).unwrap();
            node.s2c.set_time_ms(now_ms).unwrap();
        }

        // 1. Server ingests arrived input bundles from all 10 impaired links.
        for node in &mut nodes {
            while let Some(pkt) = node.s2c.recv().unwrap() {
                if pkt.channel != NetChannel::UnreliableInput {
                    continue;
                }
                let bundle: Vec<InputPacket> = pkt.decode_json().unwrap();
                for input_pkt in bundle {
                    match server.submit(&node.ticket, input_pkt).unwrap() {
                        InputAdmission::Queued => node.queued_inputs += 1,
                        InputAdmission::Duplicate => node.duplicate_inputs += 1,
                        InputAdmission::Late => node.late_inputs += 1,
                    }
                }
            }
        }

        // 2. Authoritative server advances one fixed simulation tick.
        server.tick().unwrap();

        // 3. Server transmits snapshots at 30 Hz (every 2 ticks) over each peer's
        //    impaired downlink, matching action-game snapshot cadence.
        if tick.is_multiple_of(2) {
            for node in &mut nodes {
                frame_seq += 1;
                let frame = server
                    .poll(&node.name, &node.ticket, node.client.generation())
                    .unwrap();
                let pkt = NetPacket::from_json(NetChannel::UnreliableSnapshot, frame_seq, &frame)
                    .unwrap();
                node.s2c.send(pkt).unwrap();
            }
        }

        // 4. Each client receives arrived server frames, reconciles, predicts next input,
        //    and transmits a redundant bundle of recent inputs over its impaired uplink.
        for (idx, node) in nodes.iter_mut().enumerate() {
            while let Some(pkt) = node.c2s.recv().unwrap() {
                if pkt.channel != NetChannel::UnreliableSnapshot {
                    continue;
                }
                let frame: ServerFrame = pkt.decode_json().unwrap();
                let report = node.client.receive(&mut node.sim, frame).unwrap();
                if !report.ignored && tick >= steady_start_tick {
                    node.steady_metrics.record(&report);
                }
                node.reports.push(report);
            }

            let actions = actions_for_peer(idx, tick);
            let _pkt = node.client.predict(&mut node.sim, actions).unwrap();
            let bundle = node.client.recent_input_packets(redundancy);
            input_bundle_seq += 1;
            let wire = NetPacket::from_json(NetChannel::UnreliableInput, input_bundle_seq, &bundle)
                .unwrap();
            node.c2s.send(wire).unwrap();
        }
    }

    // Drain in-flight packets and step a short convergence tail so all 10 peers converge
    // to the exact authoritative server state.
    let mut drain_ms = (ticks * 1000) / u64::from(TICK_HZ);
    for tail in 0..24 {
        drain_ms += 17;
        for node in &mut nodes {
            node.c2s.set_time_ms(drain_ms).unwrap();
            node.s2c.set_time_ms(drain_ms).unwrap();
            while let Some(pkt) = node.s2c.recv().unwrap() {
                if pkt.channel == NetChannel::UnreliableInput {
                    let bundle: Vec<InputPacket> = pkt.decode_json().unwrap();
                    for input_pkt in bundle {
                        let _ = server.submit(&node.ticket, input_pkt);
                    }
                }
            }
        }
        server.tick().unwrap();
        if tail == 23 {
            for node in &mut nodes {
                let frame = server
                    .poll(&node.name, &node.ticket, node.client.generation())
                    .unwrap();
                let _ = node.client.receive(&mut node.sim, frame).unwrap();
            }
        }
    }

    let server_state_hash = server.simulation().engine().state_hash().unwrap();
    let mut aggregate_steady_metrics = CorrectionMetrics::default();
    let mut peers = Vec::with_capacity(PEER_COUNT);
    for node in nodes {
        aggregate_steady_metrics.merge(&node.steady_metrics);
        peers.push(PeerRunSummary {
            peer: node.name,
            final_lead: node.client.lead(),
            queued_inputs: node.queued_inputs,
            duplicate_inputs: node.duplicate_inputs,
            late_inputs: node.late_inputs,
            steady_metrics: node.steady_metrics,
            reports: node.reports,
            c2s_stats: node.c2s.stats(),
            s2c_stats: node.s2c.stats(),
            final_state_hash: node.sim.engine().state_hash().unwrap(),
        });
    }

    HarnessResult {
        server_state_hash,
        aggregate_steady_metrics,
        peers,
    }
}

#[test]
fn ten_clients_target_internet_is_exact_seed_deterministic_and_inputs_arrive_on_time() {
    let seed = 0x5EED_0295_0297;
    let run_a = run_ten_client_harness(seed, 96, 32, true, 4);
    let run_b = run_ten_client_harness(seed, 96, 32, true, 4);

    // 1. Byte-identical determinism for identical seed across all 10 peers.
    let json_a = serde_json::to_vec(&run_a).unwrap();
    let json_b = serde_json::to_vec(&run_b).unwrap();
    assert_eq!(
        json_a, json_b,
        "identical bad-network seeds must produce byte-identical reports and metrics"
    );
    assert_eq!(run_a.peers.len(), PEER_COUNT);

    // 2. Verify impairments genuinely fired across the 10 full-duplex links.
    let total_dropped: u64 = run_a
        .peers
        .iter()
        .map(|p| p.c2s_stats.dropped + p.s2c_stats.dropped)
        .sum();
    let total_reordered: u64 = run_a
        .peers
        .iter()
        .map(|p| p.c2s_stats.reordered + p.s2c_stats.reordered)
        .sum();
    assert!(
        total_dropped > 0,
        "target_internet 2% loss should drop packets across 10 peers"
    );
    assert!(
        total_reordered > 0,
        "target_internet jitter/reorder should reorder packets across 10 peers"
    );

    // 3. Inputs arrive on time (zero late inputs across all 10 clients) and every peer
    //    converges to the exact authoritative server state hash.
    for peer in &run_a.peers {
        assert_eq!(
            peer.late_inputs, 0,
            "peer {} had {} late inputs under 150ms RTT + 30ms jitter + 2% loss",
            peer.peer, peer.late_inputs
        );
        assert!(
            peer.queued_inputs >= 75,
            "peer {} should have almost all ticks queued via resend buffer, got {}",
            peer.peer,
            peer.queued_inputs
        );
        assert_eq!(
            peer.final_state_hash, run_a.server_state_hash,
            "peer {} failed to converge to server state hash",
            peer.peer
        );
        assert_eq!(
            peer.steady_metrics.corrections_over_25cm, 0,
            "peer {} exceeded 25cm correction threshold in steady state: {:?}",
            peer.peer, peer.steady_metrics
        );
    }
}

#[test]
fn held_remote_helm_input_prediction_drastically_reduces_world_correction_distance() {
    let seed = 0xCAFE_BEEF_0297;
    // Steady helm window: ticks 32..96 (after initial helm start and round-trip warmup).
    let idle_pred = run_ten_client_harness(seed, 96, 32, false, 4);
    let held_pred = run_ten_client_harness(seed, 96, 32, true, 4);

    // Aggregate rider metrics (peers 1..10 riding on the helmsman's turning ship).
    let mut idle_riders = CorrectionMetrics::default();
    let mut held_riders = CorrectionMetrics::default();
    for peer in &idle_pred.peers[1..] {
        idle_riders.merge(&peer.steady_metrics);
    }
    for peer in &held_pred.peers[1..] {
        held_riders.merge(&peer.steady_metrics);
    }

    // Without remote held-input prediction, riders suffer large world-space snaps (> 25 cm!)
    // while platform-local distance stays small because riders are parented to the ship deck.
    assert!(
        idle_riders.max_world_correction_m > 0.25,
        "expected large world corrections (>25cm) under idle remote prediction, got {idle_riders:?}"
    );
    assert!(
        idle_riders.corrections_over_25cm > 0,
        "expected >25cm corrections under idle remote prediction, got {idle_riders:?}"
    );
    assert!(
        idle_riders.max_platform_correction_m < 0.05,
        "platform-local distance should isolate deck-local error from ship helm motion, got {idle_riders:?}"
    );

    // With held remote input prediction (`peer_last_actions`), riders experience zero
    // >25cm corrections and vastly smaller world correction distances!
    assert_eq!(
        held_riders.corrections_over_25cm, 0,
        "held remote input prediction must eliminate >25cm corrections on steady helm, got {held_riders:?}"
    );
    assert!(
        held_riders.max_world_correction_m < idle_riders.max_world_correction_m * 0.25,
        "held prediction max world correction ({}) should be much smaller than idle ({})",
        held_riders.max_world_correction_m,
        idle_riders.max_world_correction_m
    );
    assert!(
        held_riders.mean_world_correction_m() < idle_riders.mean_world_correction_m() * 0.1,
        "held prediction mean world correction ({}) should be <10% of idle ({})",
        held_riders.mean_world_correction_m(),
        idle_riders.mean_world_correction_m()
    );
}

#[cfg(feature = "physics3d")]
#[test]
fn character_ride_deck_relative_platform_correction_distance_isolates_deck_slip() {
    use engine_core::kinematic_commands::{KinematicCommands, acknowledge_kinematic_command};
    use engine_core::rotation_move::RotationMove;
    use engine_physics::{
        CHARACTER_CONTROLLER, CHARACTER_MOTOR, CHARACTER_PLATFORM, CHARACTER_RIDE, COLLIDER,
        CharacterController, CharacterMotor, CharacterRide, PhysicsPlugin, RIGID_BODY, RigidBody,
        queue_platform_move,
    };

    const DECK_ID: &str = "d3cc0000-0000-4000-8000-000000000001";
    const RIDER_ID: &str = "d3cc0000-0000-4000-8000-000000000002";

    let scene: engine_model::Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "d3cc0000-0000-4000-8000-000000000000",
        "label": "Deck-Relative CharacterRide Correction Fixture",
        "entities": {
            DECK_ID: {
                "label": "Deck",
                "components": {
                    "engine.transform3d@1": Transform {
                        translation: [0.0, -0.5, 0.0],
                        scale: [12.0, 1.0, 12.0],
                        ..Default::default()
                    },
                    RIGID_BODY: RigidBody {
                        kind: "kinematic".into(),
                        ..Default::default()
                    },
                    COLLIDER: { "shape": "box", "sensor": false },
                    CHARACTER_PLATFORM: { "rotating": true, "tilting": true },
                    NETWORK_OWNER: { "peer": "helm" }
                }
            },
            RIDER_ID: {
                "label": "Rider",
                "components": {
                    "engine.transform3d@1": Transform {
                        translation: [0.0, 0.92, 0.0],
                        scale: [0.8, 1.8, 0.8],
                        ..Default::default()
                    },
                    RIGID_BODY: RigidBody {
                        kind: "kinematic".into(),
                        ..Default::default()
                    },
                    COLLIDER: { "shape": "capsule", "sensor": false },
                    CHARACTER_CONTROLLER: CharacterController::default(),
                    CHARACTER_MOTOR: CharacterMotor::default(),
                    CHARACTER_RIDE: CharacterRide::default(),
                    NETWORK_OWNER: { "peer": "rider" }
                }
            }
        }
    }))
    .unwrap();

    let make_sim = || {
        let mut b = EngineBuilder::new();
        b.set_application_identity(&engine_core::canonical_hash(&"deck-ride-corr-v1").unwrap())
            .unwrap();
        b.add_plugin(PhysicsPlugin).unwrap();
        b.add_plugin(NetworkPlugin).unwrap();
        b.register_action("deck_x", "Deck lateral velocity", -1.0, 1.0)
            .unwrap();
        b.add_system(
            SystemDescriptor::new("fixture.deck_driver")
                .before("physics.step")
                .reads(NETWORK_INPUTS)
                .reads(NETWORK_OWNER)
                .reads("engine.transform3d@1")
                .writes("engine.physics.kinematic_commands@1"),
            |w, c| {
                let done: Vec<_> = w
                    .resource::<KinematicCommands<3>>()
                    .unwrap()
                    .records
                    .iter()
                    .filter(|r| r.outcome.is_some() && r.target.entity_id == DECK_ID)
                    .map(|r| r.id)
                    .collect();
                for record in done {
                    acknowledge_kinematic_command::<3>(w, record)?;
                }
                let speed = owned_action(w, DECK_ID, "deck_x") * 6.0;
                if speed.abs() > 0.0 {
                    let target = w.entity_lifetime(DECK_ID).unwrap();
                    queue_platform_move(
                        w,
                        &target,
                        RotationMove {
                            displacement: [speed * c.dt, 0.0, 0.0],
                            pivot: [0.0; 3],
                            axis: [0.0, 1.0, 0.0],
                            angle: 0.0,
                            max_pair_tests: 65536,
                            max_samples: 65536,
                        },
                    )?;
                }
                Ok(())
            },
        )
        .unwrap();
        Simulation::from_builder(b, scene.clone(), 319).unwrap()
    };

    let helm_ticket = "helm-deck-ride-ticket-0123456789abcdef0123456789";
    let rider_ticket = "rider-deck-ride-ticket-0123456789abcdef012345678";
    let tickets = BTreeMap::from([
        ("helm".into(), helm_ticket.into()),
        ("rider".into(), rider_ticket.into()),
    ]);
    let mut server = NetworkServer::new(make_sim(), "deck-ride".into(), tickets)
        .unwrap()
        .with_max_future_ticks(16)
        .unwrap();
    let mut rider_sim = make_sim();
    let mut helm_sim = make_sim();
    let id = NetworkIdentity::of(&rider_sim);
    let rw = server.connect("rider", rider_ticket, &id).unwrap();
    let hw = server.connect("helm", helm_ticket, &id).unwrap();
    let mut rider = PredictedClient::connect(&mut rider_sim, rw, 6).unwrap();
    let mut helm = PredictedClient::connect(&mut helm_sim, hw, 6).unwrap();
    // Disable remote input prediction on purpose so the rider experiences a world-space
    // correction from the moving deck while remaining planted in deck-local space.
    rider.set_predict_remote_inputs(false);

    // Let the character settle onto the deck so CharacterRide.attachment is populated.
    for _ in 0..20 {
        let rp = rider.predict(&mut rider_sim, Actions::new()).unwrap();
        let hp = helm.predict(&mut helm_sim, Actions::new()).unwrap();
        server.submit(rider_ticket, rp).unwrap();
        server.submit(helm_ticket, hp).unwrap();
        server.tick().unwrap();
        let rf = server
            .poll("rider", rider_ticket, rider.generation())
            .unwrap();
        let hf = server.poll("helm", helm_ticket, helm.generation()).unwrap();
        rider.receive(&mut rider_sim, rf).unwrap();
        helm.receive(&mut helm_sim, hf).unwrap();
    }
    assert!(
        server
            .simulation()
            .engine()
            .world()
            .get::<CharacterRide>(RIDER_ID)
            .and_then(|r| r.attachment.as_ref())
            .is_some(),
        "rider must be attached to the CharacterPlatform deck before testing correction distance"
    );

    // Now helm moves the deck laterally; rider predicts idle deck, causing a world correction
    // while remaining planted on the same deck-local foot coordinate.
    let mut max_world = 0.0f32;
    let mut max_platform = 0.0f32;
    for _ in 0..20 {
        let rp = rider.predict(&mut rider_sim, Actions::new()).unwrap();
        let hp = helm
            .predict(&mut helm_sim, Actions::from([("deck_x".into(), 1.0)]))
            .unwrap();
        server.submit(rider_ticket, rp).unwrap();
        server.submit(helm_ticket, hp).unwrap();
        server.tick().unwrap();
        let rf = server
            .poll("rider", rider_ticket, rider.generation())
            .unwrap();
        let hf = server.poll("helm", helm_ticket, helm.generation()).unwrap();
        let rep = rider.receive(&mut rider_sim, rf).unwrap();
        helm.receive(&mut helm_sim, hf).unwrap();
        if rep.corrected {
            max_world = max_world.max(rep.world_correction_distance_m);
            max_platform = max_platform.max(rep.platform_correction_distance_m);
        }
    }

    assert!(
        max_world > 0.08,
        "expected measurable world correction when deck moves unexpectedly, got {max_world}"
    );
    assert!(
        max_platform < 0.01,
        "CharacterRide deck-local platform correction distance should stay near zero, got {max_platform} (world={max_world})"
    );
}
