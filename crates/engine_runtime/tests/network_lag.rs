#[path = "../examples/support/network_lag_fixture.rs"]
mod fixture;
#[test]
fn delayed_hit_and_current_miss_preserve_authority() {
    fixture::run().unwrap();
}
#[test]
fn stale_epochs_generations_origins_and_query_bounds_fail_closed() {
    let mut s = fixture::server().unwrap();
    let id = s.identity().clone();
    let a = s.connect("alice", &fixture::ticket("alice"), &id).unwrap();
    let initial = s.simulation().try_checkpoint().unwrap();
    for mode in 0..5 {
        let mut q = fixture::query(0);
        match mode {
            0 => q.origin = [5., 0., 0.],
            1 => q.direction = [0.; 3],
            2 => q.distance = 1001.,
            3 => q.tick = 1,
            _ => q.shooter = fixture::BOB_ENTITY.into(),
        }
        assert!(
            s.historical_hits("alice", &fixture::ticket("alice"), a.generation, &q)
                .is_err()
        );
    }
    assert_eq!(initial, s.simulation().try_checkpoint().unwrap());
    s.tick().unwrap();
    let next = s.connect("alice", &fixture::ticket("alice"), &id).unwrap();
    assert!(
        s.historical_hits(
            "alice",
            &fixture::ticket("alice"),
            next.generation,
            &fixture::query(0)
        )
        .is_err()
    );
    assert!(
        s.historical_hits(
            "alice",
            &fixture::ticket("alice"),
            a.generation,
            &fixture::query(1)
        )
        .is_err()
    );
    s.transfer(fixture::ALICE_ENTITY, "bob").unwrap();
    assert!(
        s.historical_hits(
            "alice",
            &fixture::ticket("alice"),
            next.generation,
            &fixture::query(1)
        )
        .is_err()
    );
}

#[test]
fn replaced_invitation_retires_connection_without_changing_checkpoint() {
    let mut s = fixture::server().unwrap();
    let id = s.identity().clone();
    let a = s.connect("alice", &fixture::ticket("alice"), &id).unwrap();
    let before = s.simulation().try_checkpoint().unwrap();
    assert!(s.replace_ticket("alice", "\n".repeat(32)).is_err());
    assert!(s.replace_ticket("alice", fixture::ticket("bob")).is_err());
    let replacement = "replacement-fixture-invitation-0123456789".to_string();
    s.replace_ticket("alice", replacement.clone()).unwrap();
    assert!(
        s.poll("alice", &fixture::ticket("alice"), a.generation)
            .is_err()
    );
    assert!(s.poll("alice", &replacement, a.generation).is_err());
    let fresh = s.connect("alice", &replacement, &id).unwrap();
    assert!(fresh.generation > a.generation);
    assert_eq!(before, s.simulation().try_checkpoint().unwrap());
}
