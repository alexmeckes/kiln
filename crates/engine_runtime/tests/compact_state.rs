#![cfg(feature = "physics3d")]

use engine_core::kinematic_commands::{KinematicCommands, acknowledge_kinematic_command};
use engine_core::rotation_move::RotationMove;
use engine_core::{EngineBuilder, SystemDescriptor, Transform};
use engine_physics::{
    CHARACTER_CONTROLLER, CHARACTER_MOTOR, CHARACTER_PLATFORM, CHARACTER_RIDE, COLLIDER,
    CharacterController, CharacterMotor, CharacterRide, PhysicsPlugin, RIGID_BODY, RigidBody,
    queue_platform_move,
};
use engine_runtime::network::udp::{
    MAX_UDP_PACKET_BYTES, UDP_HEADER_BYTES, UdpNetworkClient, UdpNetworkHost, UdpSnapshotDatagram,
    UdpTransportConfig,
};
use engine_runtime::network::{
    Actions, COMPACT_STATE_VERSION, CompactLayoutTable, CompactWorldState, CorrectionMetrics,
    ImpairedNetTransport, ImpairmentStats, InputAdmission, InputPacket, MAX_COMPACT_UDP_BYTES,
    MAX_COMPACT_UDP_PAYLOAD_BYTES, MAX_PEERS, NETWORK_INPUTS, NETWORK_OWNER, NetChannel, NetPacket,
    NetTransport, NetworkImpairmentConfig, NetworkPlugin, NetworkServer, PredictedClient,
    PredictionReport, owned_action,
};
use engine_runtime::{Simulation, TICK_HZ};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

const PEER_COUNT: usize = 10;
const DECK_A_ID: &str = "c0160000-0000-4000-8000-000000000001";
const DECK_B_ID: &str = "c0160000-0000-4000-8000-000000000002";

fn peer_name(idx: usize) -> String {
    format!("bot_{idx}")
}

fn peer_ticket(idx: usize) -> String {
    format!("compact-net-bot-{idx:02}-invitation-ticket-0123456789abcd")
}

fn rider_id(idx: usize) -> String {
    format!("c0160000-0000-4000-8000-{:012x}", 0x100 + idx)
}

fn dynamic_prop_id(idx: usize) -> String {
    format!("c0160000-0000-4000-8000-{:012x}", 0x1000 + idx)
}

fn two_platform_ten_bot_scene(extra_props: &[(f32, f32, f32)]) -> engine_model::Scene {
    let mut entities = serde_json::Map::new();

    // Two rotating & tilting CharacterPlatforms separated laterally.
    entities.insert(
        DECK_A_ID.into(),
        json!({
            "label": "DeckA",
            "components": {
                "engine.transform3d@1": Transform {
                    translation: [-8.0, -0.25, 0.0],
                    scale: [12.0, 0.5, 12.0],
                    ..Default::default()
                },
                RIGID_BODY: RigidBody {
                    kind: "kinematic".into(),
                    ..Default::default()
                },
                COLLIDER: { "shape": "box", "sensor": false },
                CHARACTER_PLATFORM: { "rotating": true, "tilting": true },
                NETWORK_OWNER: { "peer": peer_name(0) }
            }
        }),
    );
    entities.insert(
        DECK_B_ID.into(),
        json!({
            "label": "DeckB",
            "components": {
                "engine.transform3d@1": Transform {
                    translation: [8.0, -0.25, 0.0],
                    scale: [12.0, 0.5, 12.0],
                    ..Default::default()
                },
                RIGID_BODY: RigidBody {
                    kind: "kinematic".into(),
                    ..Default::default()
                },
                COLLIDER: { "shape": "box", "sensor": false },
                CHARACTER_PLATFORM: { "rotating": true, "tilting": true },
                NETWORK_OWNER: { "peer": peer_name(1) }
            }
        }),
    );

    // 10 bot riders (5 on DeckA, 5 on DeckB) with CharacterController + Motor + Ride.
    for idx in 0..PEER_COUNT {
        let on_b = idx >= 5;
        let local_idx = idx % 5;
        let base_x = if on_b { 8.0 } else { -8.0 };
        let offset_x = (local_idx as f32 - 2.0) * 1.4;
        let offset_z = if local_idx.is_multiple_of(2) {
            -1.2
        } else {
            1.2
        };
        entities.insert(
            rider_id(idx),
            json!({
                "label": format!("BotRider-{idx}"),
                "components": {
                    "engine.transform3d@1": Transform {
                        translation: [base_x + offset_x, 0.92, offset_z],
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
                    NETWORK_OWNER: { "peer": peer_name(idx) }
                }
            }),
        );
    }

    // Optional dynamic props (for interest filtering & nearby sync tests).
    for (idx, &(x, y, z)) in extra_props.iter().enumerate() {
        entities.insert(
            dynamic_prop_id(idx),
            json!({
                "label": format!("Crate-{idx}"),
                "components": {
                    "engine.transform3d@1": Transform {
                        translation: [x, y, z],
                        scale: [0.6, 0.6, 0.6],
                        ..Default::default()
                    },
                    RIGID_BODY: RigidBody {
                        kind: "dynamic".into(),
                        mass: 1.5,
                        gravity_scale: 0.0,
                        velocity: [0.25, 0.0, -0.15],
                        ..Default::default()
                    },
                    COLLIDER: { "shape": "box", "sensor": false }
                }
            }),
        );
    }

    serde_json::from_value(json!({
        "schema_version": 1,
        "id": "c0160000-0000-4000-8000-ffffffffffff",
        "label": "Wave 16 Compact State 10-Bot 2-Platform Fixture",
        "entities": entities
    }))
    .unwrap()
}

fn build_two_platform_sim(scene: engine_model::Scene) -> Simulation {
    let mut b = EngineBuilder::new();
    b.set_application_identity(&engine_core::canonical_hash(&"compact-state-v1").unwrap())
        .unwrap();
    b.add_plugin(PhysicsPlugin).unwrap();
    b.add_plugin(NetworkPlugin).unwrap();
    b.register_action("helm_fwd", "Deck forward speed", -1.0, 1.0)
        .unwrap();
    b.register_action("helm_yaw", "Deck turn rate", -1.0, 1.0)
        .unwrap();
    b.register_action("walk_x", "Rider walk X", -1.0, 1.0)
        .unwrap();
    b.register_action("walk_z", "Rider walk Z", -1.0, 1.0)
        .unwrap();
    b.add_system(
        SystemDescriptor::new("fixture.compact_platforms_and_riders")
            .before("physics.step")
            .reads(NETWORK_INPUTS)
            .reads(NETWORK_OWNER)
            .reads("engine.transform3d@1")
            .writes(CHARACTER_MOTOR)
            .writes("engine.physics.kinematic_commands@1"),
        |w, c| {
            let done: Vec<_> = w
                .resource::<KinematicCommands<3>>()
                .unwrap()
                .records
                .iter()
                .filter(|r| r.outcome.is_some())
                .map(|r| r.id)
                .collect();
            for rec in done {
                acknowledge_kinematic_command::<3>(w, rec)?;
            }

            // Drive both moving/turning decks from their helmsman actions.
            for (deck_id, z_dir) in [(DECK_A_ID, 1.0f32), (DECK_B_ID, -1.0f32)] {
                let fwd = owned_action(w, deck_id, "helm_fwd");
                let yaw = owned_action(w, deck_id, "helm_yaw");
                if fwd.abs() > 0.0 || yaw.abs() > 0.0 {
                    let target = w.entity_lifetime(deck_id).unwrap();
                    let tilt_sign = if (c.tick / 30).is_multiple_of(2) {
                        1.0
                    } else {
                        -1.0
                    };
                    queue_platform_move(
                        w,
                        &target,
                        RotationMove {
                            displacement: [fwd * c.dt * 2.4, 0.0, fwd * c.dt * 0.6 * z_dir],
                            pivot: [0.0; 3],
                            axis: [0.0, 0.96, 0.28 * tilt_sign],
                            angle: yaw * c.dt * 0.24,
                            max_pair_tests: 65536,
                            max_samples: 65536,
                        },
                    )?;
                }
            }

            // Drive all 10 bot riders on deck.
            for idx in 0..PEER_COUNT {
                let id = rider_id(idx);
                let wx = owned_action(w, &id, "walk_x");
                let wz = owned_action(w, &id, "walk_z");
                if let Some(motor) = w.get_mut::<CharacterMotor>(&id) {
                    motor.desired_velocity = [wx * 1.2, wz * 1.2];
                }
            }
            Ok(())
        },
    )
    .unwrap();
    Simulation::from_builder(b, scene, 16299).unwrap()
}

fn bot_actions(peer_idx: usize, tick: u64) -> Actions {
    let mut a = Actions::new();
    // Wait 12 ticks for all 10 capsules to settle onto their decks cleanly.
    if tick >= 12 {
        if peer_idx == 0 {
            a.insert("helm_fwd".into(), 1.0);
            a.insert("helm_yaw".into(), 0.6);
        } else if peer_idx == 1 {
            a.insert("helm_fwd".into(), 0.8);
            a.insert("helm_yaw".into(), -0.5);
        }
        let phase = ((tick / 45) + peer_idx as u64) % 2;
        a.insert("walk_x".into(), if phase == 0 { 0.35 } else { -0.35 });
        a.insert(
            "walk_z".into(),
            if peer_idx.is_multiple_of(2) {
                0.2
            } else {
                -0.2
            },
        );
    }
    a
}

#[test]
fn wire_size_and_speed_benchmark_ten_players_two_platforms() {
    const {
        assert!(MAX_PEERS >= PEER_COUNT);
        assert!(MAX_COMPACT_UDP_BYTES == MAX_UDP_PACKET_BYTES);
    }

    let scene = two_platform_ten_bot_scene(&[]);
    let mut tickets = BTreeMap::new();
    for idx in 0..PEER_COUNT {
        tickets.insert(peer_name(idx), peer_ticket(idx));
    }
    let mut server = NetworkServer::new(
        build_two_platform_sim(scene.clone()),
        "bench-10".into(),
        tickets,
    )
    .unwrap()
    .with_max_future_ticks(20)
    .unwrap();
    let identity = server.identity().clone();
    let layout = server.compact_layout();
    assert_eq!(layout.version, COMPACT_STATE_VERSION);
    assert_eq!(layout.peers.len(), PEER_COUNT);

    let mut clients = Vec::with_capacity(PEER_COUNT);
    for idx in 0..PEER_COUNT {
        let name = peer_name(idx);
        let ticket = peer_ticket(idx);
        let welcome = server.connect(&name, &ticket, &identity).unwrap();
        let mut sim = build_two_platform_sim(scene.clone());
        let client = PredictedClient::connect(&mut sim, welcome, 4).unwrap();
        clients.push((name, ticket, sim, client));
    }

    // Advance 25 ticks so all 10 riders are grounded/attached on the 2 moving decks
    // and active `peer_last_actions` are populated.
    for tick in 0..25u64 {
        for (idx, (_, ticket, sim, client)) in clients.iter_mut().enumerate() {
            let pkt = client.predict(sim, bot_actions(idx, tick)).unwrap();
            let _ = server.submit(ticket, pkt).unwrap();
        }
        server.tick().unwrap();
        if tick.is_multiple_of(2) {
            for (name, _, sim, client) in &mut clients {
                let bytes = server.encode_compact_state(name, Some(30.0)).unwrap();
                assert!(bytes.len() <= MAX_COMPACT_UDP_PAYLOAD_BYTES);
                client.receive_compact_state(sim, &bytes, &layout).unwrap();
            }
        }
    }

    // Measure wire sizes for peer 0: Full ServerFrame JSON vs CompactWorldState binary.
    let p0_name = clients[0].0.clone();
    let p0_ticket = clients[0].1.clone();
    let p0_gen = clients[0].3.generation();
    let full_frame = server.poll(&p0_name, &p0_ticket, p0_gen).unwrap();
    let full_json_bytes = serde_json::to_vec(&full_frame).unwrap();
    let compact_bytes = server.encode_compact_state(&p0_name, Some(30.0)).unwrap();
    let udp_datagram_bytes = compact_bytes.len() + UDP_HEADER_BYTES;

    assert!(
        compact_bytes.len() <= MAX_COMPACT_UDP_PAYLOAD_BYTES,
        "compact payload {} B must fit in MAX_COMPACT_UDP_PAYLOAD_BYTES ({})",
        compact_bytes.len(),
        MAX_COMPACT_UDP_PAYLOAD_BYTES
    );
    assert!(
        udp_datagram_bytes <= MAX_COMPACT_UDP_BYTES,
        "total UDP datagram {} B must fit in 1 MTU packet ({})",
        udp_datagram_bytes,
        MAX_COMPACT_UDP_BYTES
    );
    let ratio = (full_json_bytes.len() as f64) / (compact_bytes.len() as f64);
    assert!(
        ratio > 10.0,
        "expected >10x wire-size reduction, got {ratio:.2}x (full={} B, compact={} B)",
        full_json_bytes.len(),
        compact_bytes.len()
    );

    // Measure encode latency (average over 20 encodes).
    let iters = 20u32;
    let t0 = Instant::now();
    for _ in 0..iters {
        let f = server.poll(&p0_name, &p0_ticket, p0_gen).unwrap();
        let _ = serde_json::to_vec(&f).unwrap();
    }
    let full_encode_us = t0.elapsed().as_micros() as f64 / f64::from(iters);

    let t1 = Instant::now();
    for _ in 0..iters {
        let _ = server.encode_compact_state(&p0_name, Some(30.0)).unwrap();
    }
    let compact_encode_us = t1.elapsed().as_micros() as f64 / f64::from(iters);

    // Measure reconcile latency (compact vs full JSON on an identical fresh step).
    let mut full_sim = build_two_platform_sim(scene.clone());
    let mut compact_sim = build_two_platform_sim(scene.clone());
    let full_welcome = server.poll(&p0_name, &p0_ticket, p0_gen).unwrap();
    let mut full_client = PredictedClient::connect(&mut full_sim, full_welcome.clone(), 4).unwrap();
    let mut compact_client = PredictedClient::connect(&mut compact_sim, full_welcome, 4).unwrap();

    // Advance 6 ticks to build snapshot ring & pending queue, then reconcile tick-by-tick.
    let mut compact_reconcile_total_us = 0u128;
    let mut full_reconcile_total_us = 0u128;
    let reconcile_samples = 10u64;
    for step in 0..reconcile_samples {
        let t = 25 + step;
        let _ = full_client
            .predict(&mut full_sim, bot_actions(0, t))
            .unwrap();
        let pkt = compact_client
            .predict(&mut compact_sim, bot_actions(0, t))
            .unwrap();
        let _ = server.submit(&p0_ticket, pkt).unwrap();
        for (idx, (_, ticket, sim, client)) in clients.iter_mut().enumerate().skip(1) {
            let p = client.predict(sim, bot_actions(idx, t)).unwrap();
            let _ = server.submit(ticket, p).unwrap();
        }
        server.tick().unwrap();

        let f_frame = server
            .poll(&p0_name, &p0_ticket, full_client.generation())
            .unwrap();
        let f_wire = serde_json::to_vec(&f_frame).unwrap();
        let c_wire = server.encode_compact_state(&p0_name, Some(30.0)).unwrap();

        let sf = Instant::now();
        let decoded_frame = serde_json::from_slice(&f_wire).unwrap();
        let _ = full_client.receive(&mut full_sim, decoded_frame).unwrap();
        full_reconcile_total_us += sf.elapsed().as_micros();

        let sc = Instant::now();
        let _ = compact_client
            .receive_compact_state(&mut compact_sim, &c_wire, &layout)
            .unwrap();
        compact_reconcile_total_us += sc.elapsed().as_micros();
    }
    let full_reconcile_us = full_reconcile_total_us as f64 / reconcile_samples as f64;
    let compact_reconcile_us = compact_reconcile_total_us as f64 / reconcile_samples as f64;

    eprintln!(
        "[WAVE16-COMPACT-BENCH] 10-player + 2-platform: full_json={} B vs compact={} B (udp_total={} B, {:.2}x smaller) | encode: full={:.1}us compact={:.1}us | reconcile: full={:.1}us compact={:.1}us",
        full_json_bytes.len(),
        compact_bytes.len(),
        udp_datagram_bytes,
        ratio,
        full_encode_us,
        compact_encode_us,
        full_reconcile_us,
        compact_reconcile_us
    );

    // Verify real loopback UDP delivery of CompactWorldState via UdpSnapshotDatagram.
    let now = Instant::now();
    let host_tickets = BTreeMap::from([(p0_name.clone(), p0_ticket.clone())]);
    let mut udp_host = UdpNetworkHost::bind(
        "compact-udp".into(),
        host_tickets,
        UdpTransportConfig::new(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
    )
    .unwrap();
    let mut udp_client = UdpNetworkClient::connect(
        udp_host.local_addr(),
        p0_name.clone(),
        Duration::from_millis(20),
    )
    .unwrap();
    udp_client.join(&p0_ticket, now).unwrap();
    for _ in 0..50 {
        let _ = udp_host.pump_once(Instant::now()).unwrap();
        let _ = udp_client.pump_once(Instant::now()).unwrap();
        if udp_client.is_connected() {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(udp_client.is_connected());

    let latest_compact = server.encode_compact_state(&p0_name, Some(30.0)).unwrap();
    udp_host
        .send_compact_state(&p0_name, &latest_compact)
        .unwrap();
    let mut received: Option<UdpSnapshotDatagram> = None;
    for _ in 0..50 {
        let _ = udp_client.pump_once(Instant::now()).unwrap();
        if let Some(snap) = udp_client.take_snapshots().into_iter().last() {
            received = Some(snap);
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let snap = received.expect("UDP client must receive compact UdpSnapshotDatagram");
    assert!(snap.is_compact_state());
    assert_eq!(snap.compact_bytes(), Some(latest_compact.as_slice()));
    let decoded = CompactWorldState::decode_binary(snap.compact_bytes().unwrap()).unwrap();
    assert_eq!(decoded.tick, snap.tick);
    assert_eq!(decoded.platforms.len(), 2);
    assert_eq!(decoded.riders.len(), PEER_COUNT);
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct CompactPeerSummary {
    peer: String,
    compact_snapshots_applied: u64,
    full_resyncs: u64,
    max_compact_bytes: usize,
    late_inputs: u64,
    steady_metrics: CorrectionMetrics,
    c2s_stats: ImpairmentStats,
    s2c_stats: ImpairmentStats,
    reports: Vec<PredictionReport>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct CompactHarnessResult {
    max_packet_bytes: usize,
    aggregate_steady_metrics: CorrectionMetrics,
    peers: Vec<CompactPeerSummary>,
}

struct CompactPeerNode {
    name: String,
    ticket: String,
    sim: Simulation,
    client: PredictedClient,
    c2s: ImpairedNetTransport<engine_runtime::network::MemoryNetTransport>,
    s2c: ImpairedNetTransport<engine_runtime::network::MemoryNetTransport>,
    compact_applied: u64,
    full_resyncs: u64,
    max_compact_bytes: usize,
    late_inputs: u64,
    steady_metrics: CorrectionMetrics,
    reports: Vec<PredictionReport>,
}

fn run_ten_bot_two_platform_impaired_harness(seed: u64, ticks: u64) -> CompactHarnessResult {
    let scene = two_platform_ten_bot_scene(&[]);
    let mut tickets = BTreeMap::new();
    for idx in 0..PEER_COUNT {
        tickets.insert(peer_name(idx), peer_ticket(idx));
    }
    let mut server = NetworkServer::new(
        build_two_platform_sim(scene.clone()),
        "compact-impaired-10".into(),
        tickets,
    )
    .unwrap()
    .with_max_future_ticks(20)
    .unwrap();
    let identity = server.identity().clone();
    let layout = server.compact_layout();

    let mut welcomes = Vec::with_capacity(PEER_COUNT);
    for idx in 0..PEER_COUNT {
        welcomes.push(
            server
                .connect(&peer_name(idx), &peer_ticket(idx), &identity)
                .unwrap(),
        );
    }
    // 75 ms one-way welcome flight delay (5 ticks at 60 Hz).
    for _ in 0..5 {
        server.tick().unwrap();
    }

    let mut nodes = Vec::with_capacity(PEER_COUNT);
    for (idx, welcome) in welcomes.into_iter().enumerate() {
        let mut sim = build_two_platform_sim(scene.clone());
        let mut client = PredictedClient::connect(&mut sim, welcome, 2).unwrap();
        client.set_adaptive_lead(true);
        client.set_predict_remote_inputs(true);
        let adapted = client.adapt_lead_for_rtt_ms(150.0, 30.0).unwrap();
        assert_eq!(adapted, 13);

        let c2s_cfg =
            NetworkImpairmentConfig::target_internet(seed.wrapping_add((idx as u64) * 2 + 1));
        let s2c_cfg =
            NetworkImpairmentConfig::target_internet(seed.wrapping_add((idx as u64) * 2 + 2));
        let (c2s, s2c) = ImpairedNetTransport::memory_pair(c2s_cfg, s2c_cfg).unwrap();

        nodes.push(CompactPeerNode {
            name: peer_name(idx),
            ticket: peer_ticket(idx),
            sim,
            client,
            c2s,
            s2c,
            compact_applied: 0,
            full_resyncs: 0,
            max_compact_bytes: 0,
            late_inputs: 0,
            steady_metrics: CorrectionMetrics::default(),
            reports: Vec::new(),
        });
    }

    let steady_start_tick = 36u64;
    let mut snap_seq = 0u64;
    let mut input_seq = 0u64;

    for tick in 0..ticks {
        let now_ms = (tick * 1000) / u64::from(TICK_HZ);
        for node in &mut nodes {
            node.c2s.set_time_ms(now_ms).unwrap();
            node.s2c.set_time_ms(now_ms).unwrap();
        }

        // 1. Server ingests arrived input bundles.
        for node in &mut nodes {
            while let Some(pkt) = node.s2c.recv().unwrap() {
                if pkt.channel != NetChannel::UnreliableInput {
                    continue;
                }
                let bundle: Vec<InputPacket> = pkt.decode_json().unwrap();
                for input_pkt in bundle {
                    if matches!(
                        server.submit(&node.ticket, input_pkt).unwrap(),
                        InputAdmission::Late
                    ) {
                        node.late_inputs += 1;
                    }
                }
            }
        }

        // 2. Authoritative server ticks once.
        server.tick().unwrap();

        // Check zero rider fall-through on authoritative server!
        for idx in 0..PEER_COUNT {
            let deck_id = if idx < 5 { DECK_A_ID } else { DECK_B_ID };
            let rt = server
                .simulation()
                .engine()
                .world()
                .get::<Transform>(&rider_id(idx))
                .unwrap();
            let dt = server
                .simulation()
                .engine()
                .world()
                .get::<Transform>(deck_id)
                .unwrap();
            assert!(rt.translation.iter().all(|v| v.is_finite()));
            assert!(
                rt.translation[1] > dt.translation[1],
                "server rider {idx} fell through deck at tick {tick}: rider_y={} deck_y={}",
                rt.translation[1],
                dt.translation[1]
            );
        }

        // 3. Server transmits MTU-safe binary CompactWorldState at 30 Hz (every 2 ticks).
        if tick.is_multiple_of(2) {
            for node in &mut nodes {
                snap_seq += 1;
                let compact_bytes = server.encode_compact_state(&node.name, Some(25.0)).unwrap();
                assert!(
                    compact_bytes.len() <= MAX_COMPACT_UDP_PAYLOAD_BYTES,
                    "compact packet {} B exceeded MTU payload limit",
                    compact_bytes.len()
                );
                node.max_compact_bytes = node.max_compact_bytes.max(compact_bytes.len());
                let pkt = NetPacket::new(NetChannel::UnreliableSnapshot, snap_seq, compact_bytes);
                node.s2c.send(pkt).unwrap();
            }
        }

        // 4. Clients receive arrived compact snapshots, reconcile, predict, and send redundant inputs.
        for (idx, node) in nodes.iter_mut().enumerate() {
            while let Some(pkt) = node.c2s.recv().unwrap() {
                if pkt.channel != NetChannel::UnreliableSnapshot {
                    continue;
                }
                let report =
                    match node
                        .client
                        .receive_compact_state(&mut node.sim, &pkt.payload, &layout)
                    {
                        Ok(rep) => {
                            node.compact_applied += 1;
                            rep
                        }
                        Err(_) => {
                            // Graceful fallback to full checkpoint if out of snapshot ring.
                            node.full_resyncs += 1;
                            let full = server
                                .poll(&node.name, &node.ticket, node.client.generation())
                                .unwrap();
                            node.client.receive(&mut node.sim, full).unwrap()
                        }
                    };
                if !report.ignored && tick >= steady_start_tick {
                    node.steady_metrics.record(&report);
                }
                node.reports.push(report);
            }

            let _pkt = node
                .client
                .predict(&mut node.sim, bot_actions(idx, tick))
                .unwrap();
            let bundle = node.client.recent_input_packets(4);
            input_seq += 1;
            let wire =
                NetPacket::from_json(NetChannel::UnreliableInput, input_seq, &bundle).unwrap();
            node.c2s.send(wire).unwrap();

            // Verify zero rider fall-through on every client's predicted world!
            for r_idx in 0..PEER_COUNT {
                let deck_id = if r_idx < 5 { DECK_A_ID } else { DECK_B_ID };
                let rt = node
                    .sim
                    .engine()
                    .world()
                    .get::<Transform>(&rider_id(r_idx))
                    .unwrap();
                let dt = node.sim.engine().world().get::<Transform>(deck_id).unwrap();
                assert!(rt.translation.iter().all(|v| v.is_finite()));
                assert!(
                    rt.translation[1] > dt.translation[1],
                    "client {} saw rider {r_idx} fall through deck at tick {tick}: rider_y={} deck_y={}",
                    node.name,
                    rt.translation[1],
                    dt.translation[1]
                );
            }
        }
    }

    let mut max_packet_bytes = 0usize;
    let mut aggregate_steady_metrics = CorrectionMetrics::default();
    let mut peers = Vec::with_capacity(PEER_COUNT);
    for node in nodes {
        max_packet_bytes = max_packet_bytes.max(node.max_compact_bytes);
        aggregate_steady_metrics.merge(&node.steady_metrics);
        peers.push(CompactPeerSummary {
            peer: node.name,
            compact_snapshots_applied: node.compact_applied,
            full_resyncs: node.full_resyncs,
            max_compact_bytes: node.max_compact_bytes,
            late_inputs: node.late_inputs,
            steady_metrics: node.steady_metrics,
            c2s_stats: node.c2s.stats(),
            s2c_stats: node.s2c.stats(),
            reports: node.reports,
        });
    }

    CompactHarnessResult {
        max_packet_bytes,
        aggregate_steady_metrics,
        peers,
    }
}

#[test]
fn ten_bots_two_moving_turning_platforms_target_internet_compact_state() {
    let seed = 0x5EED_0016_0299;
    let run_a = run_ten_bot_two_platform_impaired_harness(seed, 90);
    let run_b = run_ten_bot_two_platform_impaired_harness(seed, 90);

    // 1. Exact seed determinism across all 10 bots, 2 moving/turning platforms, and 20 impaired links.
    assert_eq!(
        serde_json::to_vec(&run_a).unwrap(),
        serde_json::to_vec(&run_b).unwrap(),
        "identical bad-network seeds must produce byte-identical compact-state runs"
    );

    // 2. Every packet stayed strictly within 1 UDP MTU.
    assert!(
        run_a.max_packet_bytes + UDP_HEADER_BYTES <= MAX_COMPACT_UDP_BYTES,
        "max compact UDP datagram {} B exceeded 1200 B MTU",
        run_a.max_packet_bytes + UDP_HEADER_BYTES
    );

    // 3. Impairments genuinely exercised loss and jitter/reordering.
    let dropped: u64 = run_a
        .peers
        .iter()
        .map(|p| p.c2s_stats.dropped + p.s2c_stats.dropped)
        .sum();
    let reordered: u64 = run_a
        .peers
        .iter()
        .map(|p| p.c2s_stats.reordered + p.s2c_stats.reordered)
        .sum();
    assert!(dropped > 0, "target_internet 2% loss should drop packets");
    assert!(
        reordered > 0,
        "target_internet jitter should reorder packets"
    );

    // 4. All 10 peers reconciled via compact state with zero full resyncs, zero late inputs,
    //    and strictly <25cm steady-state corrections!
    for peer in &run_a.peers {
        assert!(
            peer.compact_snapshots_applied >= 20,
            "peer {} applied only {} compact snapshots",
            peer.peer,
            peer.compact_snapshots_applied
        );
        assert_eq!(
            peer.full_resyncs, 0,
            "peer {} should not need full checkpoint fallback during steady-state target_internet",
            peer.peer
        );
        assert_eq!(
            peer.late_inputs, 0,
            "peer {} had {} late inputs",
            peer.peer, peer.late_inputs
        );
        assert_eq!(
            peer.steady_metrics.corrections_over_25cm, 0,
            "peer {} exceeded 25cm world correction threshold: {:?}",
            peer.peer, peer.steady_metrics
        );
        assert_eq!(
            peer.steady_metrics.platform_corrections_over_25cm, 0,
            "peer {} exceeded 25cm platform correction threshold: {:?}",
            peer.peer, peer.steady_metrics
        );
    }
    eprintln!(
        "[WAVE16-IMPAIRED-10BOTS] max_compact_payload={} B (udp={} B), max_world_corr={:.4}m, max_plat_corr={:.4}m, mean_world_corr={:.4}m",
        run_a.max_packet_bytes,
        run_a.max_packet_bytes + UDP_HEADER_BYTES,
        run_a.aggregate_steady_metrics.max_world_correction_m,
        run_a.aggregate_steady_metrics.max_platform_correction_m,
        run_a.aggregate_steady_metrics.mean_world_correction_m()
    );
}

#[test]
fn nearby_interest_filtering_keeps_packet_under_mtu_with_over_100_entities() {
    // Place 5 nearby dynamic props within 10 m of bot_0 (anchored near x=-8, z=0),
    // plus 120 distant dynamic props scattered 30..200 m away!
    let mut props = Vec::with_capacity(125);
    for i in 0..5usize {
        props.push((-8.0 + (i as f32 - 2.0) * 1.5, 2.5, 2.0));
    }
    for i in 0..120usize {
        let ring = 35.0 + (i as f32) * 1.4;
        let x = if i.is_multiple_of(2) { ring } else { -ring };
        let z = ((i % 10) as f32 - 5.0) * 6.0;
        props.push((x, 2.0, z));
    }
    let scene = two_platform_ten_bot_scene(&props);
    let mut tickets = BTreeMap::new();
    for idx in 0..PEER_COUNT {
        tickets.insert(peer_name(idx), peer_ticket(idx));
    }
    let mut server = NetworkServer::new(
        build_two_platform_sim(scene.clone()),
        "interest-125".into(),
        tickets,
    )
    .unwrap();
    let identity = server.identity().clone();
    let layout = server.compact_layout();
    assert!(layout.entities.len() >= 137);

    let p0 = peer_name(0);
    let t0 = peer_ticket(0);
    let welcome = server.connect(&p0, &t0, &identity).unwrap();
    let mut client_sim = build_two_platform_sim(scene);
    let mut client = PredictedClient::connect(&mut client_sim, welcome, 3).unwrap();

    // Advance 6 ticks so all 125 dynamic entities move.
    for tick in 0..6u64 {
        let pkt = client
            .predict(&mut client_sim, bot_actions(0, tick))
            .unwrap();
        let _ = server.submit(&t0, pkt).unwrap();
        server.tick().unwrap();
    }

    // 1. With interest_radius = Some(15.0): only the 5 nearby dynamic props are included,
    //    all 120 distant background props are omitted, and all platforms + riders stay included.
    let state = server.export_compact_state(&p0, Some(15.0)).unwrap();
    assert_eq!(state.platforms.len(), 2);
    assert_eq!(state.riders.len(), PEER_COUNT);
    assert_eq!(
        state.dynamic_entities.len(),
        5,
        "only the 5 props within 15m should be exported; got {}",
        state.dynamic_entities.len()
    );
    for i in 0..5usize {
        let expected_idx = layout.entity_index(&dynamic_prop_id(i)).unwrap();
        assert!(
            state
                .dynamic_entities
                .iter()
                .any(|e| e.entity_idx == expected_idx),
            "nearby prop {i} must be present"
        );
    }
    for i in 5..125usize {
        let distant_idx = layout.entity_index(&dynamic_prop_id(i)).unwrap();
        assert!(
            !state
                .dynamic_entities
                .iter()
                .any(|e| e.entity_idx == distant_idx),
            "distant prop {i} outside interest_radius must be omitted"
        );
    }
    let filtered_bytes = server.encode_compact_state(&p0, Some(15.0)).unwrap();
    assert!(
        filtered_bytes.len() + UDP_HEADER_BYTES < MAX_COMPACT_UDP_BYTES,
        "filtered packet {} B (+24 B UDP header) must stay strictly < 1200 B",
        filtered_bytes.len()
    );

    // 2. Even with interest_radius = None (all 125 dynamic entities eligible),
    //    encode_compact_state trims farthest entities to stay strictly under the MTU cap!
    let unbounded_bytes = server.encode_compact_state(&p0, None).unwrap();
    assert!(
        unbounded_bytes.len() + UDP_HEADER_BYTES <= MAX_COMPACT_UDP_BYTES,
        "auto-trimmed packet {} B (+24 B UDP header) must stay <= 1200 B",
        unbounded_bytes.len()
    );
    let trimmed_state = CompactWorldState::decode_binary(&unbounded_bytes).unwrap();
    assert_eq!(trimmed_state.platforms.len(), 2);
    assert_eq!(trimmed_state.riders.len(), PEER_COUNT);
    assert!(
        trimmed_state.dynamic_entities.len() < 125 && trimmed_state.dynamic_entities.len() >= 5,
        "auto-trim should keep nearest entities and drop farthest ones, kept {}",
        trimmed_state.dynamic_entities.len()
    );
    // All 5 nearest props must survive trimming.
    for i in 0..5usize {
        let expected_idx = layout.entity_index(&dynamic_prop_id(i)).unwrap();
        assert!(
            trimmed_state
                .dynamic_entities
                .iter()
                .any(|e| e.entity_idx == expected_idx),
            "nearest prop {i} must survive distance-priority trimming"
        );
    }

    // 3. Reconciling the filtered compact state succeeds cleanly on the client and keeps
    //    nearby entities + platforms + riders in sync.
    let rep = client
        .receive_compact_state(&mut client_sim, &filtered_bytes, &layout)
        .unwrap();
    assert!(!rep.ignored);
}

#[test]
fn compact_state_signals_resync_on_epoch_change_or_missing_tick() {
    let scene = two_platform_ten_bot_scene(&[]);
    let mut tickets = BTreeMap::new();
    for idx in 0..PEER_COUNT {
        tickets.insert(peer_name(idx), peer_ticket(idx));
    }
    let mut server = NetworkServer::new(
        build_two_platform_sim(scene.clone()),
        "resync-test".into(),
        tickets,
    )
    .unwrap();
    let identity = server.identity().clone();
    let layout = server.compact_layout();

    // Verify CompactLayoutTable binary round-trip.
    let layout_bytes = layout.encode_binary().unwrap();
    let decoded_layout = CompactLayoutTable::decode_binary(&layout_bytes).unwrap();
    assert_eq!(decoded_layout, layout);

    let p0 = peer_name(0);
    let t0 = peer_ticket(0);
    let welcome = server.connect(&p0, &t0, &identity).unwrap();
    let mut sim = build_two_platform_sim(scene);
    let mut client = PredictedClient::connect(&mut sim, welcome, 3).unwrap();

    // Server advances past client's snapshot ring (client is still at tick 0) -> must signal resync!
    for _ in 0..4 {
        server.tick().unwrap();
    }
    let future_bytes = server.encode_compact_state(&p0, None).unwrap();
    let before_hash = sim.engine().fast_state_hash().unwrap();
    let err = client
        .receive_compact_state(&mut sim, &future_bytes, &layout)
        .unwrap_err();
    assert!(err.contains("resync"), "expected resync signal, got: {err}");
    assert_eq!(
        sim.engine().fast_state_hash().unwrap(),
        before_hash,
        "failed compact receive must leave simulation untouched"
    );

    // Ownership transfer increments ownership_epoch -> old layout / mismatched epoch must signal resync!
    server.transfer(&rider_id(2), &peer_name(3)).unwrap();
    let new_bytes = server.encode_compact_state(&p0, None).unwrap();
    let epoch_err = client
        .receive_compact_state(&mut sim, &new_bytes, &layout)
        .unwrap_err();
    assert!(
        epoch_err.contains("resync"),
        "expected resync signal on ownership_epoch change, got: {epoch_err}"
    );
}
