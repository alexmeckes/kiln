use super::*;
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};

fn ticket(tag: &str) -> String {
    format!("udp_secret_ticket_{tag}_0123456789abcdef0123456789")
}

#[test]
fn udp_header_roundtrip_and_malformed_rejection() {
    let payload = b"hello-udp-fast-action";
    let header = UdpHeader::new(
        UdpChannel::UnreliableInput,
        42,
        41,
        0b1010_0101,
        0x1122_3344_5566_7788,
        payload.len() as u16,
    );
    let wire = encode_packet(header, payload).unwrap();
    assert_eq!(wire.len(), UDP_HEADER_BYTES + payload.len());
    let (decoded, decoded_payload) = decode_packet(&wire).unwrap();
    assert_eq!(decoded, header);
    assert_eq!(decoded_payload, payload);

    // Wrong magic rejected.
    let mut bad_magic = wire.clone();
    bad_magic[0] = b'X';
    assert!(decode_packet(&bad_magic).is_err());

    // Wrong version rejected.
    let mut bad_ver = wire.clone();
    bad_ver[4] = 99;
    assert!(decode_packet(&bad_ver).is_err());

    // Unknown channel rejected.
    let mut bad_chan = wire.clone();
    bad_chan[5] = 77;
    assert!(decode_packet(&bad_chan).is_err());

    // Length mismatch rejected.
    let mut truncated = wire.clone();
    truncated.pop();
    assert!(decode_packet(&truncated).is_err());

    // Oversized payload > MTU-safe 1200-byte total rejected.
    let oversized = vec![0xAA; MAX_UDP_PAYLOAD_BYTES + 1];
    assert!(
        encode_packet(
            UdpHeader::new(
                UdpChannel::UnreliableSnapshot,
                1,
                0,
                0,
                1,
                oversized.len() as u16,
            ),
            &oversized,
        )
        .is_err()
    );
}

#[test]
fn seq_wraparound_and_ack_bitmask_handle_u16_boundary() {
    assert!(seq_greater_than(1, 0));
    assert!(seq_greater_than(0, 65_535));
    assert!(seq_greater_than(5, 65_530));
    assert!(!seq_greater_than(65_535, 0));
    assert!(!seq_greater_than(42, 42));
    assert_eq!(seq_distance(2, 65_534), Some(4));
    assert_eq!(seq_distance(65_534, 2), None);

    let mut tracker = AckTracker::new();
    assert_eq!(
        tracker.observe_inbound(65_534),
        InboundSeqStatus {
            is_newest: true,
            is_duplicate_or_stale: false
        }
    );
    // Skip 65_535 and 0, receive 1.
    assert_eq!(
        tracker.observe_inbound(1),
        InboundSeqStatus {
            is_newest: true,
            is_duplicate_or_stale: false
        }
    );
    let (ack, bits) = tracker.ack_fields();
    assert_eq!(ack, 1);
    assert!(AckTracker::is_acked(1, ack, bits));
    assert!(!AckTracker::is_acked(0, ack, bits));
    assert!(!AckTracker::is_acked(65_535, ack, bits));
    assert!(AckTracker::is_acked(65_534, ack, bits));

    // Receive out-of-order 65_535 -> not newest, not duplicate.
    assert_eq!(
        tracker.observe_inbound(65_535),
        InboundSeqStatus {
            is_newest: false,
            is_duplicate_or_stale: false
        }
    );
    let (ack, bits) = tracker.ack_fields();
    assert!(AckTracker::is_acked(65_535, ack, bits));

    // Duplicate 65_535 is detected.
    assert_eq!(
        tracker.observe_inbound(65_535),
        InboundSeqStatus {
            is_newest: false,
            is_duplicate_or_stale: true
        }
    );
}

#[test]
fn reliable_queue_acks_resends_and_enforces_bound() {
    let start = Instant::now();
    let mut queue = ReliableQueue::new(Duration::from_millis(50));
    queue.enqueue(10, b"a".to_vec(), start).unwrap();
    queue.enqueue(11, b"b".to_vec(), start).unwrap();
    queue.enqueue(12, b"c".to_vec(), start).unwrap();
    assert_eq!(queue.pending_len(), 3);

    // Not due yet at +20ms.
    assert!(
        queue
            .collect_due_resends(start + Duration::from_millis(20))
            .is_empty()
    );
    // Due at +50ms.
    let due = queue.collect_due_resends(start + Duration::from_millis(50));
    assert_eq!(due.len(), 3);

    // ACK seq=12 and bit 1 (seq=10), leaving seq=11 pending.
    let cleared = queue.process_ack(12, 1u32 << 1);
    assert_eq!(cleared, 2);
    assert_eq!(queue.pending_len(), 1);
    let remaining = queue.collect_due_resends(start + Duration::from_millis(100));
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].0, 11);

    // Fill up to MAX_PENDING_RELIABLE and verify bounded overflow rejection.
    let mut bounded = ReliableQueue::new(Duration::from_millis(50));
    for i in 0..MAX_PENDING_RELIABLE {
        bounded.enqueue(i as u16 + 1, b"x".to_vec(), start).unwrap();
    }
    assert!(bounded.enqueue(999, b"overflow".to_vec(), start).is_err());
}

#[test]
fn reliable_seq_behind_the_ack_window_is_delivered_once_and_acked() {
    let now = Instant::now();
    let mut queue = ReliableQueue::new(Duration::from_millis(50));
    queue.enqueue(65_530, b"chunk".to_vec(), now).unwrap();

    // 65_530 is lost while far more than 32 newer packets arrive across the u16 wrap.
    let mut tracker = AckTracker::new();
    for step in 0..200u16 {
        let seq = 65_500u16.wrapping_add(step);
        if seq != 65_530 {
            tracker.observe_inbound(seq);
        }
    }
    tracker.observe_inbound(65_530);
    assert!(tracker.observe_reliable(65_530));

    // The rolling fields no longer cover it, so the ack must name it explicitly.
    let (ack, bits) = tracker.ack_fields();
    assert_eq!(queue.process_ack(ack, bits), 0);
    let (ack, bits) = tracker.ack_fields_for(65_530);
    assert_eq!(queue.process_ack(ack, bits), 1);

    // A resend after a lost ack is a duplicate, however late it lands.
    assert!(!tracker.observe_reliable(65_530));
    for step in 0..20_000u16 {
        tracker.observe_inbound(200u16.wrapping_add(step));
    }
    assert!(!tracker.observe_reliable(65_530));

    // The same u16 one full lap later is a new packet, not a remembered duplicate.
    for step in 20_000..65_331u32 {
        tracker.observe_inbound(200u16.wrapping_add(step as u16));
    }
    assert_eq!(tracker.ack_fields().0, 65_530);
    assert!(tracker.observe_reliable(65_530));

    // A sequence older than the first observed packet is still deliverable.
    let mut late_start = AckTracker::new();
    late_start.observe_inbound(5);
    assert!(late_start.observe_reliable(5));
    assert!(late_start.observe_reliable(65_000));
    assert!(!late_start.observe_reliable(65_000));
}

#[test]
fn tickets_are_redacted_in_debug_for_messages_and_host() {
    let secret = ticket("alice");
    let msg = UdpControlMessage::JoinRequest {
        peer: "alice".into(),
        ticket: secret.clone(),
    };
    let debug_msg = format!("{msg:?}");
    assert!(debug_msg.contains("[REDACTED]"));
    assert!(!debug_msg.contains(&secret));

    let host = UdpNetworkHost::bind(
        "udp-redact-session".into(),
        BTreeMap::from([("alice".into(), secret.clone())]),
        UdpTransportConfig::new(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
    )
    .unwrap();
    let debug_host = format!("{host:?}");
    assert!(debug_host.contains("[REDACTED]"));
    assert!(!debug_host.contains(&secret));
}

#[test]
fn live_loopback_host_and_client_exchange_reliable_control_and_unreliable_inputs() {
    let alice_ticket = ticket("alice");
    let mut host = UdpNetworkHost::bind(
        "udp-live-session".into(),
        BTreeMap::from([("alice".into(), alice_ticket.clone())]),
        UdpTransportConfig::new(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
    )
    .unwrap();
    let mut client =
        UdpNetworkClient::connect(host.local_addr(), "alice".into(), Duration::from_millis(25))
            .unwrap();

    let t0 = Instant::now();
    client.join(&alice_ticket, t0).unwrap();

    // Pump host & client until handshake completes and ACKs settle.
    for step in 0..20 {
        let now = t0 + Duration::from_millis(step * 10);
        host.pump_once(now).unwrap();
        client.pump_once(now).unwrap();
        if client.is_connected() && client.pending_reliable_len() == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(client.is_connected());
    assert_eq!(client.session_id(), Some("udp-live-session"));
    assert_eq!(host.connected_peers(), vec!["alice".to_string()]);
    assert_eq!(client.pending_reliable_len(), 0);

    // Send unreliable inputs and unreliable snapshot.
    let input = UdpInputDatagram {
        tick: 7,
        actions: BTreeMap::from([("move_x".into(), 1.0)]),
        recent_inputs: Vec::new(),
    };
    client.send_input(&input).unwrap();
    let mut got_input = Vec::new();
    for _ in 0..10 {
        host.pump_once(Instant::now()).unwrap();
        got_input.extend(host.poll_inputs());
        if !got_input.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(got_input, vec![("alice".to_string(), input)]);

    let snapshot = UdpSnapshotDatagram {
        tick: 7,
        state_hash: "deadbeef".into(),
        payload: vec![1, 2, 3],
    };
    host.send_snapshot("alice", &snapshot).unwrap();
    let mut got_snapshots = Vec::new();
    for _ in 0..10 {
        client.pump_once(Instant::now()).unwrap();
        got_snapshots.extend(client.take_snapshots());
        if !got_snapshots.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(got_snapshots, vec![snapshot]);

    // Unauthorized peer is rejected without leaking secret.
    let mut intruder =
        UdpNetworkClient::connect(host.local_addr(), "alice".into(), Duration::from_millis(25))
            .unwrap();
    intruder.join(&ticket("wrong"), Instant::now()).unwrap();
    let mut controls = Vec::new();
    for _ in 0..10 {
        host.pump_once(Instant::now()).unwrap();
        intruder.pump_once(Instant::now()).unwrap();
        controls.extend(intruder.take_controls());
        if !controls.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!intruder.is_connected());
    assert!(matches!(
        controls.first(),
        Some(UdpControlMessage::JoinRejected { reason }) if reason == "unauthorized"
    ));
}

#[test]
fn live_udp_room_relay_pairs_room_code_and_forwards_datagrams() {
    let mut relay = UdpRoomRelay::bind(UdpRoomRelayConfig::new(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        0,
    )))
    .unwrap();
    let relay_addr = relay.local_addr();

    let host_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    let peer_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    host_sock.set_nonblocking(true).unwrap();
    peer_sock.set_nonblocking(true).unwrap();

    let room_code = "FIGHT-99";
    let reg = encode_relay_datagram(UdpRelayKind::RegisterHost, 0, room_code.as_bytes()).unwrap();
    host_sock.send_to(&reg, relay_addr).unwrap();
    let mut buf = [0u8; MAX_UDP_PACKET_BYTES];
    let mut registered = false;
    for _ in 0..20 {
        relay.pump_once(Instant::now()).unwrap();
        if let Ok((len, _)) = host_sock.recv_from(&mut buf) {
            let (kind, slot, payload) = decode_relay_datagram(&buf[..len]).unwrap();
            assert_eq!(kind, UdpRelayKind::HostRegistered);
            assert_eq!(slot, 0);
            assert_eq!(payload, room_code.as_bytes());
            registered = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(registered);
    assert_eq!(relay.active_rooms(), 1);

    // Peer joins by room code.
    let join = encode_relay_datagram(UdpRelayKind::JoinRoom, 0, room_code.as_bytes()).unwrap();
    peer_sock.send_to(&join, relay_addr).unwrap();
    let mut assigned_slot = 0u8;
    for _ in 0..20 {
        relay.pump_once(Instant::now()).unwrap();
        if let Ok((len, _)) = peer_sock.recv_from(&mut buf) {
            let (kind, slot, _) = decode_relay_datagram(&buf[..len]).unwrap();
            assert_eq!(kind, UdpRelayKind::PeerJoined);
            assert!(slot >= 1);
            assigned_slot = slot;
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(assigned_slot, 1);

    // Drain host notice.
    let _ = host_sock.recv_from(&mut buf);

    // Peer forwards opaque datagram to host.
    let msg_to_host =
        encode_relay_datagram(UdpRelayKind::ForwardToHost, 0, b"peer-input-frame").unwrap();
    peer_sock.send_to(&msg_to_host, relay_addr).unwrap();
    let mut host_got = None;
    for _ in 0..20 {
        relay.pump_once(Instant::now()).unwrap();
        if let Ok((len, _)) = host_sock.recv_from(&mut buf) {
            let (kind, slot, payload) = decode_relay_datagram(&buf[..len]).unwrap();
            if kind == UdpRelayKind::ForwardToHost {
                assert_eq!(slot, 1);
                host_got = Some(payload.to_vec());
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(host_got.as_deref(), Some(b"peer-input-frame".as_slice()));

    // Host replies to peer slot 1.
    let msg_to_peer =
        encode_relay_datagram(UdpRelayKind::ForwardToPeer, 1, b"host-snapshot-frame").unwrap();
    host_sock.send_to(&msg_to_peer, relay_addr).unwrap();
    let mut peer_got = None;
    for _ in 0..20 {
        relay.pump_once(Instant::now()).unwrap();
        if let Ok((len, _)) = peer_sock.recv_from(&mut buf) {
            let (kind, slot, payload) = decode_relay_datagram(&buf[..len]).unwrap();
            if kind == UdpRelayKind::ForwardToPeer {
                assert_eq!(slot, 0);
                peer_got = Some(payload.to_vec());
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(peer_got.as_deref(), Some(b"host-snapshot-frame".as_slice()));
    assert_eq!(relay.forwarded_packets(), 2);

    // Host unregisters room -> room count drops to 0.
    let unreg = encode_relay_datagram(UdpRelayKind::UnregisterHost, 0, &[]).unwrap();
    host_sock.send_to(&unreg, relay_addr).unwrap();
    for _ in 0..10 {
        relay.pump_once(Instant::now()).unwrap();
        if relay.active_rooms() == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(relay.active_rooms(), 0);
}

fn authoritative_udp_fixture_sim() -> crate::Simulation {
    use crate::network::{
        NETWORK_INPUTS, NETWORK_OWNER, NetworkOwner, NetworkPlugin, owned_action,
    };
    use engine_core::{EngineBuilder, SystemDescriptor, Transform};

    const ALICE_ID: &str = "a9800000-0000-4000-8000-000000000001";
    const BOB_ID: &str = "a9800000-0000-4000-8000-000000000002";

    let scene: engine_model::Scene = serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "id": "a9800000-0000-4000-8000-000000000000",
        "label": "Authoritative UDP E2E fixture",
        "entities": {
            ALICE_ID: {
                "label": "Alice",
                "components": {
                    "engine.transform3d@1": Transform::default(),
                    NETWORK_OWNER: { "peer": "alice" }
                }
            },
            BOB_ID: {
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
    .unwrap();
    let mut b = EngineBuilder::new();
    b.set_application_identity(&engine_core::canonical_hash(&"authoritative-udp-e2e-v1").unwrap())
        .unwrap();
    b.add_plugin(NetworkPlugin).unwrap();
    b.register_action("move_x", "Horizontal motion", -1.0, 1.0)
        .unwrap();
    b.add_system(
        SystemDescriptor::new("test.authoritative_udp_motion")
            .reads(NETWORK_INPUTS)
            .reads(NETWORK_OWNER)
            .writes("engine.transform3d@1"),
        |w, c| {
            for id in w.query::<NetworkOwner>() {
                let dx = owned_action(w, &id, "move_x");
                let t = w
                    .get_mut::<Transform>(&id)
                    .ok_or("Missing fixture transform")?;
                t.translation[0] += dx * c.dt * 6.0;
            }
            Ok(())
        },
    )
    .unwrap();
    crate::Simulation::from_builder(b, scene, 77).unwrap()
}

struct TestUdpClientNode {
    client: UdpNetworkClient,
    sim: crate::Simulation,
    predicted: crate::network::PredictedClient,
    layout: crate::network::CompactLayoutTable,
    reassembler: UdpFullStateReassembler,
    recent: VecDeque<UdpInputHistoryEntry>,
    compact_snapshots_applied: u64,
    max_compact_wire_bytes: usize,
    full_state_bundles_received: u64,
}

impl TestUdpClientNode {
    fn join_live(
        host: &mut AuthoritativeUdpHost,
        peer: &str,
        peer_ticket: &str,
        lead: u64,
        now: &mut Instant,
    ) -> Self {
        let mut client = UdpNetworkClient::connect(
            host.local_addr(),
            peer.to_owned(),
            Duration::from_millis(20),
        )
        .unwrap();
        client.join(peer_ticket, *now).unwrap();
        let mut reassembler = UdpFullStateReassembler::new();
        let mut bundle = None;
        for _ in 0..80 {
            *now += Duration::from_millis(5);
            host.pump_network(*now).unwrap();
            client.pump_once(*now).unwrap();
            for ctrl in client.take_controls() {
                if let UdpControlMessage::FullStateChunk {
                    transfer_id,
                    chunk_index,
                    total_chunks,
                    data_b64,
                } = ctrl
                    && let Some(done) = reassembler
                        .ingest(transfer_id, chunk_index, total_chunks, &data_b64)
                        .unwrap()
                {
                    bundle = Some(done);
                }
            }
            if client.is_connected() && bundle.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(client.is_connected(), "{peer} failed to complete UDP join");
        let bundle = bundle.expect("expected reliable UdpFullStateBundle on join");
        let mut sim = authoritative_udp_fixture_sim();
        let predicted =
            crate::network::PredictedClient::connect(&mut sim, bundle.frame, lead).unwrap();
        Self {
            client,
            sim,
            predicted,
            layout: bundle.layout,
            reassembler,
            recent: VecDeque::new(),
            compact_snapshots_applied: 0,
            max_compact_wire_bytes: 0,
            full_state_bundles_received: 1,
        }
    }

    fn predict_and_send(&mut self, actions: Actions) {
        let packet = self.predicted.predict(&mut self.sim, actions).unwrap();
        let recent_inputs: Vec<UdpInputHistoryEntry> = self.recent.iter().rev().cloned().collect();
        if self.recent.len() >= 4 {
            self.recent.pop_front();
        }
        self.recent.push_back(UdpInputHistoryEntry {
            tick: packet.tick,
            actions: packet.actions.clone(),
        });
        self.client
            .send_input(&UdpInputDatagram {
                tick: packet.tick,
                actions: packet.actions,
                recent_inputs,
            })
            .unwrap();
    }

    fn drain_and_apply(&mut self, now: Instant) {
        self.client.pump_once(now).unwrap();
        for ctrl in self.client.take_controls() {
            if let UdpControlMessage::FullStateChunk {
                transfer_id,
                chunk_index,
                total_chunks,
                data_b64,
            } = ctrl
                && let Some(bundle) = self
                    .reassembler
                    .ingest(transfer_id, chunk_index, total_chunks, &data_b64)
                    .unwrap()
            {
                self.predicted.receive(&mut self.sim, bundle.frame).unwrap();
                self.layout = bundle.layout;
                self.full_state_bundles_received += 1;
            }
        }
        for snap in self.client.take_snapshots() {
            assert!(
                snap.is_compact_state(),
                "authoritative UDP snapshot must carry real CompactWorldState payload"
            );
            let wire_len = UDP_HEADER_BYTES + snap.payload.len();
            assert!(
                wire_len <= MAX_UDP_PACKET_BYTES,
                "compact UDP datagram {wire_len} B exceeded {MAX_UDP_PACKET_BYTES} B MTU cap"
            );
            self.max_compact_wire_bytes = self.max_compact_wire_bytes.max(wire_len);
            match self
                .predicted
                .receive_compact_state(&mut self.sim, &snap.payload, &self.layout)
            {
                Ok(_) => {
                    self.compact_snapshots_applied += 1;
                }
                Err(reason) => {
                    let _ = self.client.request_resync(reason, now);
                }
            }
        }
    }
}

#[test]
fn authoritative_udp_two_clients_converge_dropout_timeout_and_rejoin_over_real_sockets() {
    use crate::network::NetworkServer;
    use engine_core::Transform;

    const ALICE_ID: &str = "a9800000-0000-4000-8000-000000000001";
    const BOB_ID: &str = "a9800000-0000-4000-8000-000000000002";

    let alice_ticket = ticket("auth_alice");
    let bob_ticket = ticket("auth_bob");
    let server = NetworkServer::new(
        authoritative_udp_fixture_sim(),
        "auth-udp-e2e".into(),
        BTreeMap::from([
            ("alice".into(), alice_ticket.clone()),
            ("bob".into(), bob_ticket.clone()),
        ]),
    )
    .unwrap();
    let mut cfg = UdpTransportConfig::new(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0));
    cfg.resend_interval = Duration::from_millis(20);
    cfg.peer_timeout = Duration::from_millis(200);
    let mut host = AuthoritativeUdpHost::bind(server, cfg).unwrap();

    let mut now = Instant::now();
    let mut alice = TestUdpClientNode::join_live(&mut host, "alice", &alice_ticket, 2, &mut now);
    let mut bob = TestUdpClientNode::join_live(&mut host, "bob", &bob_ticket, 2, &mut now);
    assert_eq!(host.connected_peers(), vec!["alice", "bob"]);
    assert_eq!(host.server().connected_peers(), vec!["alice", "bob"]);

    let move_x = |v: f32| BTreeMap::from([("move_x".to_owned(), v)]);

    // (a) Both clients send distinct inputs and converge via compact <= 1,200 B snapshots.
    for _ in 0..20 {
        alice.predict_and_send(move_x(1.0));
        bob.predict_and_send(move_x(-0.5));
        now += Duration::from_millis(16);
        std::thread::sleep(Duration::from_millis(1));
        host.step_and_broadcast(now).unwrap();
        std::thread::sleep(Duration::from_millis(1));
        alice.drain_and_apply(now);
        bob.drain_and_apply(now);
    }
    // Flush lead window so both clients sit on exact same authoritative tick as the server.
    for _ in 0..4 {
        now += Duration::from_millis(16);
        host.step_and_broadcast(now).unwrap();
        std::thread::sleep(Duration::from_millis(1));
        alice.drain_and_apply(now);
        bob.drain_and_apply(now);
    }

    assert!(alice.compact_snapshots_applied >= 10);
    assert!(bob.compact_snapshots_applied >= 10);
    assert!(alice.max_compact_wire_bytes > UDP_HEADER_BYTES);
    assert!(alice.max_compact_wire_bytes <= MAX_UDP_PACKET_BYTES);
    assert!(bob.max_compact_wire_bytes <= MAX_UDP_PACKET_BYTES);

    let srv_alice_x = host
        .server()
        .simulation()
        .engine()
        .world()
        .get::<Transform>(ALICE_ID)
        .unwrap()
        .translation[0];
    let srv_bob_x = host
        .server()
        .simulation()
        .engine()
        .world()
        .get::<Transform>(BOB_ID)
        .unwrap()
        .translation[0];
    assert!(
        srv_alice_x > 1.5,
        "expected server alice_x > 1.5, got {srv_alice_x}"
    );
    assert!(
        srv_bob_x < -0.7,
        "expected server bob_x < -0.7, got {srv_bob_x}"
    );

    for (name, node) in [("alice", &alice), ("bob", &bob)] {
        let ax = node
            .sim
            .engine()
            .world()
            .get::<Transform>(ALICE_ID)
            .unwrap()
            .translation[0];
        let bx = node
            .sim
            .engine()
            .world()
            .get::<Transform>(BOB_ID)
            .unwrap()
            .translation[0];
        assert!(
            (ax - srv_alice_x).abs() < 1e-3,
            "{name} alice_x diverged: {ax} vs {srv_alice_x}"
        );
        assert!(
            (bx - srv_bob_x).abs() < 1e-3,
            "{name} bob_x diverged: {bx} vs {srv_bob_x}"
        );
    }

    // (b) Bob drops out silently (no Leave packet!) and times out -> slot freed cleanly!
    drop(bob);
    for _ in 0..16 {
        alice.predict_and_send(move_x(1.0));
        now += Duration::from_millis(20);
        std::thread::sleep(Duration::from_millis(1));
        host.step_and_broadcast(now).unwrap();
        std::thread::sleep(Duration::from_millis(1));
        alice.drain_and_apply(now);
    }
    assert_eq!(host.connected_peers(), vec!["alice"]);
    assert_eq!(host.server().connected_peers(), vec!["alice"]);
    assert_eq!(host.metrics().timeouts, 1);

    let srv_alice_x_after_solo = host
        .server()
        .simulation()
        .engine()
        .world()
        .get::<Transform>(ALICE_ID)
        .unwrap()
        .translation[0];
    assert!(srv_alice_x_after_solo > srv_alice_x + 1.0);

    // (c) Bob rejoins cleanly on a brand-new socket, receives reliable full-state resync
    //     + subsequent compact snapshots, and converges with Alice and the server!
    let mut bob_rejoined = TestUdpClientNode::join_live(&mut host, "bob", &bob_ticket, 2, &mut now);
    assert_eq!(bob_rejoined.predicted.generation(), 2);
    assert_eq!(host.connected_peers(), vec!["alice", "bob"]);
    assert_eq!(host.server().connected_peers(), vec!["alice", "bob"]);

    for _ in 0..12 {
        alice.predict_and_send(move_x(-0.25));
        bob_rejoined.predict_and_send(move_x(1.0));
        now += Duration::from_millis(16);
        std::thread::sleep(Duration::from_millis(1));
        host.step_and_broadcast(now).unwrap();
        std::thread::sleep(Duration::from_millis(1));
        alice.drain_and_apply(now);
        bob_rejoined.drain_and_apply(now);
    }
    for _ in 0..4 {
        now += Duration::from_millis(16);
        host.step_and_broadcast(now).unwrap();
        std::thread::sleep(Duration::from_millis(1));
        alice.drain_and_apply(now);
        bob_rejoined.drain_and_apply(now);
    }

    assert!(bob_rejoined.compact_snapshots_applied >= 8);
    let final_srv_alice_x = host
        .server()
        .simulation()
        .engine()
        .world()
        .get::<Transform>(ALICE_ID)
        .unwrap()
        .translation[0];
    let final_srv_bob_x = host
        .server()
        .simulation()
        .engine()
        .world()
        .get::<Transform>(BOB_ID)
        .unwrap()
        .translation[0];
    assert!(final_srv_bob_x > srv_bob_x + 0.5);

    for (name, node) in [("alice", &alice), ("bob_rejoined", &bob_rejoined)] {
        let ax = node
            .sim
            .engine()
            .world()
            .get::<Transform>(ALICE_ID)
            .unwrap()
            .translation[0];
        let bx = node
            .sim
            .engine()
            .world()
            .get::<Transform>(BOB_ID)
            .unwrap()
            .translation[0];
        assert!(
            (ax - final_srv_alice_x).abs() < 1e-3,
            "{name} final alice_x diverged: {ax} vs {final_srv_alice_x}"
        );
        assert!(
            (bx - final_srv_bob_x).abs() < 1e-3,
            "{name} final bob_x diverged: {bx} vs {final_srv_bob_x}"
        );
    }

    // (d) Mid-session ownership transfer advances ownership_epoch -> server automatically
    //     pushes a reliable full-state resync so both peers stay in sync without dropping!
    host.server_mut().transfer(BOB_ID, "alice").unwrap();
    for _ in 0..20 {
        now += Duration::from_millis(16);
        host.step_and_broadcast(now).unwrap();
        std::thread::sleep(Duration::from_millis(1));
        alice.drain_and_apply(now);
        bob_rejoined.drain_and_apply(now);
        if alice.full_state_bundles_received >= 2 && bob_rejoined.full_state_bundles_received >= 2 {
            break;
        }
    }
    assert!(alice.full_state_bundles_received >= 2);
    assert!(bob_rejoined.full_state_bundles_received >= 2);
    assert_eq!(alice.layout.ownership_epoch, 1);
    assert_eq!(bob_rejoined.layout.ownership_epoch, 1);

    // (e) Clean explicit Leave frees slot immediately on host + NetworkServer.
    alice.client.leave(now).unwrap();
    for _ in 0..10 {
        now += Duration::from_millis(5);
        std::thread::sleep(Duration::from_millis(1));
        host.pump_network(now).unwrap();
        if host.connected_peers() == vec!["bob"] {
            break;
        }
    }
    assert_eq!(host.connected_peers(), vec!["bob"]);
    assert_eq!(host.server().connected_peers(), vec!["bob"]);
}

/// Forwards datagrams between one client and the host over real sockets, dropping any
/// packet `drop` selects. `drop` sees the direction (`true` = toward the client).
struct LossyLink {
    socket: UdpSocket,
    host: SocketAddr,
    client: Option<SocketAddr>,
}

impl LossyLink {
    fn new(host: SocketAddr) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(2)))
            .unwrap();
        Self {
            socket,
            host,
            client: None,
        }
    }

    fn forward(&mut self, mut drop: impl FnMut(bool, UdpHeader, &[u8]) -> bool) {
        let mut buf = [0u8; MAX_UDP_PACKET_BYTES];
        while let Ok((len, from)) = self.socket.recv_from(&mut buf) {
            let to_client = from == self.host;
            if !to_client {
                self.client = Some(from);
            }
            let (header, payload) = decode_packet(&buf[..len]).unwrap();
            if drop(to_client, header, payload) {
                continue;
            }
            let target = if to_client {
                self.client.unwrap()
            } else {
                self.host
            };
            self.socket.send_to(&buf[..len], target).unwrap();
        }
    }
}

#[test]
fn reliable_messages_lost_behind_the_ack_window_recover_in_both_directions() {
    let alice_ticket = ticket("lossy_alice");
    let mut host = UdpNetworkHost::bind(
        "udp-lossy-session".into(),
        BTreeMap::from([("alice".into(), alice_ticket.clone())]),
        UdpTransportConfig::new(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)),
    )
    .unwrap();
    let mut link = LossyLink::new(host.local_addr());
    let mut client = UdpNetworkClient::connect(
        link.socket.local_addr().unwrap(),
        "alice".into(),
        DEFAULT_RESEND_INTERVAL,
    )
    .unwrap();

    let mut now = Instant::now();
    client.join(&alice_ticket, now).unwrap();
    for _ in 0..3 {
        link.forward(|_, _, _| false);
        host.pump_once(now).unwrap();
        link.forward(|_, _, _| false);
        client.pump_once(now).unwrap();
    }
    assert!(client.is_connected());
    assert_eq!(host.pending_reliable_len("alice"), Some(0));
    client.take_controls();

    // Lose exactly one full-state chunk and one client request, then let more than 32
    // newer packets overtake each of them before the resend timer fires.
    let chunk = |chunk_index| UdpControlMessage::FullStateChunk {
        transfer_id: 1,
        chunk_index,
        total_chunks: 3,
        data_b64: "AAAA".into(),
    };
    let request = UdpControlMessage::ResyncRequest {
        reason: "lost".into(),
    };
    for index in 0..3 {
        host.send_control("alice", &chunk(index), now).unwrap();
    }
    client.send_control(&request, now).unwrap();
    let snapshot = UdpSnapshotDatagram {
        tick: 1,
        state_hash: "deadbeef".into(),
        payload: Vec::new(),
    };
    for _ in 0..40 {
        host.send_snapshot("alice", &snapshot).unwrap();
        client.send_heartbeat().unwrap();
    }
    let (mut lost_chunks, mut lost_requests) = (0, 0);
    link.forward(|to_client, header, payload| {
        if header.channel != UdpChannel::ReliableControl {
            return false;
        }
        let message: UdpControlMessage = serde_json::from_slice(payload).unwrap();
        if to_client && message == chunk(1) {
            lost_chunks += 1;
            return true;
        }
        if !to_client {
            lost_requests += 1;
            return true;
        }
        false
    });
    assert_eq!((lost_chunks, lost_requests), (1, 1));

    // Also lose the first explicit ack in each direction so both sides redeliver.
    let (mut lost_client_ack, mut lost_host_ack) = (false, false);
    let mut got_chunks = Vec::new();
    let mut got_requests = Vec::new();
    for round in 0..6 {
        client.pump_once(now).unwrap();
        host.pump_once(now).unwrap();
        got_chunks.extend(client.take_controls());
        got_requests.extend(host.poll_controls());
        link.forward(|to_client, header, _| {
            let lost = if to_client {
                &mut lost_host_ack
            } else {
                &mut lost_client_ack
            };
            let explicit_ack =
                round > 0 && header.channel == UdpChannel::Heartbeat && header.ack_bits == 0;
            explicit_ack && !std::mem::replace(lost, true)
        });
        now += DEFAULT_RESEND_INTERVAL;
    }
    assert_eq!(got_chunks, vec![chunk(0), chunk(2), chunk(1)]);
    assert_eq!(got_requests, vec![("alice".to_string(), request)]);
    assert!(lost_client_ack && lost_host_ack);
    assert_eq!(host.pending_reliable_len("alice"), Some(0));
    assert_eq!(client.pending_reliable_len(), 0);
}

fn shared_socket_fixture() -> (BTreeMap<String, String>, UdpTransportConfig, UdpSocket) {
    let tickets = BTreeMap::from([
        ("alice".to_string(), ticket("shared_alice")),
        ("bob".to_string(), ticket("shared_bob")),
    ]);
    let cfg = UdpTransportConfig::new(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0));
    (tickets, cfg, UdpSocket::bind("127.0.0.1:0").unwrap())
}

fn send_raw_join(socket: &UdpSocket, host: SocketAddr, peer: &str, ticket: &str, seq: u16) {
    let payload = serde_json::to_vec(&UdpControlMessage::JoinRequest {
        peer: peer.into(),
        ticket: ticket.into(),
    })
    .unwrap();
    let len = payload.len() as u16;
    let header = UdpHeader::new(UdpChannel::ReliableControl, seq, 0, 0, 0, len);
    let packet = encode_packet(header, &payload).unwrap();
    socket.send_to(&packet, host).unwrap();
    std::thread::sleep(Duration::from_millis(5));
}

#[test]
fn second_join_from_one_socket_reports_the_evicted_peer_as_left() {
    let (tickets, cfg, socket) = shared_socket_fixture();
    let mut host = UdpNetworkHost::bind("udp-shared-addr".into(), tickets.clone(), cfg).unwrap();
    send_raw_join(&socket, host.local_addr(), "alice", &tickets["alice"], 1);
    send_raw_join(&socket, host.local_addr(), "bob", &tickets["bob"], 2);
    host.pump_once(Instant::now()).unwrap();
    let joined = |peer: &str| UdpHostEvent::PeerJoined {
        peer: peer.into(),
        rejoined: false,
    };
    let left = UdpHostEvent::PeerLeft {
        peer: "alice".into(),
    };
    assert_eq!(
        host.poll_events(),
        vec![joined("alice"), left, joined("bob")]
    );
}

#[test]
fn second_join_from_one_socket_does_not_stop_the_authoritative_host() {
    let (tickets, cfg, socket) = shared_socket_fixture();
    let server = crate::network::NetworkServer::new(
        authoritative_udp_fixture_sim(),
        "udp-shared-addr".into(),
        tickets.clone(),
    )
    .unwrap();
    let mut host = AuthoritativeUdpHost::bind(server, cfg).unwrap();
    let now = Instant::now();
    send_raw_join(&socket, host.local_addr(), "alice", &tickets["alice"], 1);
    host.step_and_broadcast(now).unwrap();
    assert_eq!(host.connected_peers(), vec!["alice"]);
    send_raw_join(&socket, host.local_addr(), "bob", &tickets["bob"], 2);
    assert_eq!(host.step_and_broadcast(now), Ok(1));
    assert_eq!(host.connected_peers(), vec!["bob"]);
    assert_eq!(host.server().connected_peers(), vec!["bob"]);
    assert_eq!(host.metrics().disconnects, 1);
}

#[test]
fn broadcast_drops_a_peer_the_transport_lost_without_an_event() {
    let (tickets, cfg, socket) = shared_socket_fixture();
    let server = crate::network::NetworkServer::new(
        authoritative_udp_fixture_sim(),
        "udp-lost-peer".into(),
        tickets.clone(),
    )
    .unwrap();
    let mut host = AuthoritativeUdpHost::bind(server, cfg).unwrap();
    let now = Instant::now();
    send_raw_join(&socket, host.local_addr(), "alice", &tickets["alice"], 1);
    host.step_and_broadcast(now).unwrap();
    assert!(host.host.disconnect_peer("alice"));
    assert_eq!(host.step_and_broadcast(now), Ok(0));
    assert!(host.connected_peers().is_empty());
    assert!(host.server().connected_peers().is_empty());
}
