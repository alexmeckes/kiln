#[path = "../examples/support/entity_lifecycle.rs"]
mod fixture;
#[test]
fn prefab_physics_cleanup_and_save_continuation() {
    assert_eq!(fixture::run().unwrap()["passed"], true);
}
#[test]
fn deferred_prefab_lifetimes_and_saved_solver_continuation() {
    assert_eq!(fixture::run_deferred().unwrap()["passed"], true);
}
