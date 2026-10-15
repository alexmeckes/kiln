#[path = "../examples/support/network_fixture.rs"]
mod fixture;
use engine_runtime::network::*;
#[test]
fn losses_reorder_duplicate_reconnect_ownership_and_full_state_converge() {
    fixture::run().unwrap();
}
#[test]
fn unauthorized_identity_and_conflicting_sequence_rejected() {
    let mut s = fixture::server().unwrap();
    let id = s.identity().clone();
    assert!(s.connect("alice", &fixture::ticket("bob"), &id).is_err());
    let mut bad = id.clone();
    bad.source = "different".into();
    assert!(s.connect("alice", &fixture::ticket("alice"), &bad).is_err());
    let mut sim = fixture::simulation().unwrap();
    let welcome = s.connect("alice", &fixture::ticket("alice"), &id).unwrap();
    let mut c = PredictedClient::connect(&mut sim, welcome, 2).unwrap();
    let mut p = c.predict(&mut sim, fixture::actions(1.)).unwrap();
    s.submit(&fixture::ticket("alice"), p.clone()).unwrap();
    p.actions = fixture::actions(-1.);
    assert!(
        s.submit(&fixture::ticket("alice"), p.clone())
            .unwrap_err()
            .contains("conflicting")
    );
    p.peer = "bob".into();
    assert!(s.submit(&fixture::ticket("alice"), p).is_err());
}
#[test]
fn prediction_bounds_bad_snapshot_atomicity_and_lease_expiry() {
    let mut s = fixture::server().unwrap();
    let id = s.identity().clone();
    let mut sim = fixture::simulation().unwrap();
    let welcome = s.connect("alice", &fixture::ticket("alice"), &id).unwrap();
    let mut c = PredictedClient::connect(&mut sim, welcome, 2).unwrap();
    for _ in 0..7 {
        c.predict(&mut sim, fixture::actions(1.)).unwrap();
    }
    let before = sim.try_checkpoint().unwrap();
    assert!(c.predict(&mut sim, fixture::actions(1.)).is_err());
    assert_eq!(before, sim.try_checkpoint().unwrap());
    s.tick().unwrap();
    let mut f = s
        .poll("alice", &fixture::ticket("alice"), c.generation())
        .unwrap();
    f.checkpoint.checksum = "bad".into();
    assert!(c.receive(&mut sim, f).is_err());
    assert_eq!(before, sim.try_checkpoint().unwrap());
    for _ in 0..LEASE_TICKS + 2 {
        s.tick().unwrap();
    }
    assert!(
        s.poll("alice", &fixture::ticket("alice"), c.generation())
            .is_err()
    );
}

#[test]
fn delta_round_trip_ack_loss_fallback_and_rejection_are_atomic() {
    let mut server = fixture::server().unwrap();
    let identity = server.identity().clone();
    let mut sim = fixture::simulation().unwrap();
    let welcome = server
        .connect("alice", &fixture::ticket("alice"), &identity)
        .unwrap();
    let mut client = PredictedClient::connect(&mut sim, welcome.clone(), 2).unwrap();
    let ack = client.acknowledged_frame().unwrap();
    server.tick().unwrap();
    let update = server
        .poll_update(
            "alice",
            &fixture::ticket("alice"),
            client.generation(),
            Some(&ack),
        )
        .unwrap();
    assert!(matches!(update, FrameUpdate::Delta { .. }));
    let wire = serde_json::to_vec(&update).unwrap();
    let decoded: FrameUpdate = serde_json::from_slice(&wire).unwrap();
    let target = decoded.reconstruct(Some(&welcome)).unwrap();
    assert!(wire.len() < serde_json::to_vec(&target).unwrap().len());
    let before = sim.try_checkpoint().unwrap();
    let mut corrupt = decoded.clone();
    if let FrameUpdate::Delta { result, .. } = &mut corrupt {
        *result = "0".repeat(64);
    }
    assert!(client.receive_update(&mut sim, corrupt).is_err());
    assert_eq!(sim.try_checkpoint().unwrap(), before);
    assert_eq!(client.acknowledged_frame().unwrap(), ack);
    client.receive_update(&mut sim, decoded).unwrap();
    assert_eq!(sim.try_checkpoint().unwrap(), target.checkpoint);
    server.tick().unwrap();
    let fallback = server
        .poll_update(
            "alice",
            &fixture::ticket("alice"),
            client.generation(),
            Some(&ack),
        )
        .unwrap();
    assert!(matches!(fallback, FrameUpdate::Full { .. }));
    client.receive_update(&mut sim, fallback).unwrap();
    assert!(client.receive_update(&mut sim, update).is_err());
    let good = sim.try_checkpoint().unwrap();
    let new = server
        .connect("alice", &fixture::ticket("alice"), &identity)
        .unwrap();
    assert!(
        client
            .receive_update(
                &mut sim,
                FrameUpdate::Full {
                    frame: Box::new(new)
                }
            )
            .is_err()
    );
    assert_eq!(good, sim.try_checkpoint().unwrap());
}

#[test]
fn delta_null_values_removals_and_same_tick_metadata_are_exact() {
    let mut server = fixture::server().unwrap();
    let id = server.identity().clone();
    let source = server
        .connect("alice", &fixture::ticket("alice"), &id)
        .unwrap();
    let mut base = source.clone();
    base.checkpoint
        .scene
        .entities
        .get_mut(fixture::BOB_ENTITY)
        .unwrap()
        .parent = Some(fixture::ALICE_ENTITY.into());
    let mut next = base.clone();
    // Optional parent exercises JSON null, distinct from key removal.
    next.checkpoint
        .scene
        .entities
        .get_mut(fixture::BOB_ENTITY)
        .unwrap()
        .parent = None;
    let update = FrameUpdate::between(Some(&base), next.clone()).unwrap();
    assert!(matches!(update, FrameUpdate::Delta { .. }));
    let wire: FrameUpdate = serde_json::from_str(&serde_json::to_string(&update).unwrap()).unwrap();
    assert_eq!(wire.reconstruct(Some(&base)).unwrap(), next);
    let mut sim = fixture::simulation().unwrap();
    let mut client = PredictedClient::connect(&mut sim, source.clone(), 2).unwrap();
    let packet = client.predict(&mut sim, fixture::actions(1.)).unwrap();
    server.submit(&fixture::ticket("alice"), packet).unwrap();
    let ack = client.acknowledged_frame().unwrap();
    let update = server
        .poll_update(
            "alice",
            &fixture::ticket("alice"),
            client.generation(),
            Some(&ack),
        )
        .unwrap();
    let report = client.receive_update(&mut sim, update).unwrap();
    assert!(report.ignored); // Same simulation frame, newer transport receipt.
    assert_ne!(client.acknowledged_frame().unwrap(), ack);
}
