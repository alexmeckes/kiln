#[allow(dead_code)]
#[path = "../examples/support/network_world_fixture.rs"]
mod fixture;
use engine_runtime::network::*;
#[test]
fn prepared_peer_barrier_continuous_authority_and_save_continuation() {
    fixture::run().unwrap();
}
#[test]
fn cancellation_stale_ack_and_expiring_waiting_peer() {
    let mut s = fixture::server().unwrap();
    let identity = s.view_identity().unwrap();
    let a = s
        .connect_view("alice", &fixture::ticket("alice"), &identity)
        .unwrap();
    let b = s
        .connect_view("bob", &fixture::ticket("bob"), &identity)
        .unwrap();
    let epoch = s
        .prepare_world_transition(fixture::OUT, s.world_observation().unwrap().epoch)
        .unwrap()
        .epoch;
    s.cancel_world_transition(epoch).unwrap();
    assert!(
        s.ready_for_world("alice", &fixture::ticket("alice"), a.generation, epoch)
            .is_err()
    );
    assert!(
        s.prepared_world_view("alice", &fixture::ticket("alice"), a.generation, epoch)
            .is_err()
    );
    let epoch = s
        .prepare_world_transition(fixture::OUT, s.world_observation().unwrap().epoch)
        .unwrap()
        .epoch;
    s.ready_for_world("alice", &fixture::ticket("alice"), a.generation, epoch)
        .unwrap();
    for _ in 0..=LEASE_TICKS {
        s.poll_view("alice", &fixture::ticket("alice"), a.generation)
            .unwrap();
        s.tick().unwrap();
    }
    assert!(
        s.poll_view("bob", &fixture::ticket("bob"), b.generation)
            .is_err()
    );
    assert!(s.activate_ready_world().unwrap());
}

#[test]
fn failed_destination_owner_admission_preserves_source_and_can_cancel() {
    let mut bundle = fixture::bundle();
    bundle
        .scenes
        .get_mut(fixture::DEST)
        .unwrap()
        .entities
        .get_mut(fixture::DECOR)
        .unwrap()
        .components
        .insert(
            NETWORK_OWNER.into(),
            serde_json::json!({"peer":"unadmitted"}),
        );
    let world = engine_runtime::session::WorldSession::from_builder(
        bundle,
        99,
        fixture::builder().unwrap(),
    )
    .unwrap();
    let mut s = fixture::server_from_world(world).unwrap();
    let before = s.simulation().try_checkpoint().unwrap();
    let epoch = s
        .prepare_world_transition(fixture::OUT, s.world_observation().unwrap().epoch)
        .unwrap()
        .epoch;
    assert!(s.activate_ready_world().is_err());
    assert_eq!(s.simulation().try_checkpoint().unwrap(), before);
    assert_eq!(
        s.world_observation().unwrap().phase,
        engine_runtime::session::SessionPhase::Failed
    );
    s.cancel_world_transition(epoch).unwrap();
    s.tick().unwrap();
    assert_eq!(s.simulation().engine().tick(), before.tick + 1);
}
