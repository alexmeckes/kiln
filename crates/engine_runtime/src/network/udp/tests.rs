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
