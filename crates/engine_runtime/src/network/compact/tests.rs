use super::*;

#[test]
fn compact_world_state_binary_roundtrip_and_quat_accuracy() {
    let q = (glam::Quat::from_rotation_y(0.95)
        * glam::Quat::from_rotation_x(-0.27)
        * glam::Quat::from_rotation_z(0.18))
    .normalize();
    let state = CompactWorldState {
        version: COMPACT_STATE_VERSION,
        tick: 12_345,
        ownership_epoch: 2,
        presentation_epoch: 9,
        state_hash_prefix: [1, 2, 3, 4, 5, 6, 7, 8],
        platforms: vec![CompactPlatformState {
            entity_idx: 0,
            position: [12.5, -0.25, -4.75],
            rotation: q.to_array(),
            linear_velocity: Some([2.0, 0.0, -1.0]),
            angular_velocity: Some([0.0, 0.4, 0.0]),
        }],
        riders: vec![CompactRiderState {
            entity_idx: 3,
            platform_idx: Some(0),
            position: [1.25, 0.25, -0.5],
            yaw: -1.35,
            grounded: true,
            vertical_velocity: 0.0,
            ride_velocity: [2.0, 0.25, -1.0],
        }],
        dynamic_entities: vec![CompactEntityState {
            entity_idx: 42,
            position: [-3.0, 4.0, 5.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            linear_velocity: Some([0.5, -1.5, 0.25]),
            angular_velocity: None,
        }],
        peer_last_actions: vec![(
            0,
            vec![
                CompactActionValue {
                    action_idx: 0,
                    value: 1.0,
                },
                CompactActionValue {
                    action_idx: 1,
                    value: -1.0,
                },
                CompactActionValue {
                    action_idx: 2,
                    value: 0.0,
                },
                CompactActionValue {
                    action_idx: 75,
                    value: 0.425,
                },
            ],
        )],
    };

    let bytes = state.encode_binary().unwrap();
    assert!(bytes.len() <= MAX_COMPACT_UDP_PAYLOAD_BYTES);
    assert!(is_compact_state_bytes(&bytes));
    let (hdr_tick, hdr_prefix) = CompactWorldState::decode_header(&bytes).unwrap();
    assert_eq!(hdr_tick, state.tick);
    assert_eq!(hdr_prefix, state.state_hash_prefix);

    let decoded = CompactWorldState::decode_binary(&bytes).unwrap();
    assert_eq!(decoded.version, state.version);
    assert_eq!(decoded.tick, state.tick);
    assert_eq!(decoded.ownership_epoch, state.ownership_epoch);
    assert_eq!(decoded.presentation_epoch, state.presentation_epoch);
    assert_eq!(decoded.state_hash_prefix, state.state_hash_prefix);
    assert_eq!(decoded.platforms.len(), 1);
    assert_eq!(decoded.platforms[0].position, state.platforms[0].position);
    assert_eq!(
        decoded.platforms[0].linear_velocity,
        state.platforms[0].linear_velocity
    );
    let dq = glam::Quat::from_array(decoded.platforms[0].rotation);
    assert!(
        dq.dot(q).abs() > 0.99999,
        "smallest-three quat roundtrip accuracy degraded: dot={}",
        dq.dot(q).abs()
    );
    assert_eq!(decoded.riders[0].platform_idx, Some(0));
    assert_eq!(decoded.riders[0].position, state.riders[0].position);
    assert!((decoded.riders[0].yaw - state.riders[0].yaw).abs() < 2e-4);
    assert!(decoded.riders[0].grounded);
    assert_eq!(decoded.peer_last_actions, state.peer_last_actions);
}

#[test]
fn compact_binary_rejects_malformed_oversized_and_trailing_buffers() {
    assert!(CompactWorldState::decode_binary(&[]).is_err());
    assert!(CompactWorldState::decode_binary(&[0u8; MAX_COMPACT_UDP_BYTES + 1]).is_err());
    assert!(CompactWorldState::decode_binary(b"XX\x01").is_err());
    assert!(CompactWorldState::decode_binary(b"KC\x99").is_err());

    let empty = CompactWorldState {
        version: COMPACT_STATE_VERSION,
        tick: 1,
        ownership_epoch: 0,
        presentation_epoch: 0,
        state_hash_prefix: [0; 8],
        platforms: Vec::new(),
        riders: Vec::new(),
        dynamic_entities: Vec::new(),
        peer_last_actions: Vec::new(),
    };
    let mut bytes = empty.encode_binary().unwrap();
    bytes.push(0xFF);
    assert!(CompactWorldState::decode_binary(&bytes).is_err());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn udp_snapshot_datagram_roundtrips_compact_binary_and_legacy_json() {
    use crate::network::udp::UdpSnapshotDatagram;

    let empty = CompactWorldState {
        version: COMPACT_STATE_VERSION,
        tick: 77,
        ownership_epoch: 1,
        presentation_epoch: 3,
        state_hash_prefix: [0xde, 0xad, 0xbe, 0xef, 0x01, 0x23, 0x45, 0x67],
        platforms: Vec::new(),
        riders: Vec::new(),
        dynamic_entities: Vec::new(),
        peer_last_actions: Vec::new(),
    };
    let compact_bytes = empty.encode_binary().unwrap();
    let dg = UdpSnapshotDatagram::from_compact_bytes(compact_bytes.clone()).unwrap();
    assert!(dg.is_compact_state());
    assert_eq!(dg.tick, 77);
    assert_eq!(dg.state_hash, "deadbeef01234567");
    let wire = dg.encode_wire().unwrap();
    assert_eq!(wire, compact_bytes);
    let back = UdpSnapshotDatagram::decode_wire(&wire).unwrap();
    assert_eq!(back, dg);

    let legacy = UdpSnapshotDatagram {
        tick: 5,
        state_hash: "a".repeat(64),
        payload: b"legacy".to_vec(),
    };
    assert!(!legacy.is_compact_state());
    let legacy_wire = legacy.encode_wire().unwrap();
    assert_eq!(legacy_wire[0], b'{');
    assert_eq!(
        UdpSnapshotDatagram::decode_wire(&legacy_wire).unwrap(),
        legacy
    );
}
