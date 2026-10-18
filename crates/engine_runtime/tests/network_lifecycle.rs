#[allow(dead_code)]
#[path = "../examples/support/network_lifecycle_fixture.rs"]
mod fixture;

#[test]
fn preloading_travel_peer_readiness_save_restore_and_unload_compose() {
    fixture::run().unwrap();
}
