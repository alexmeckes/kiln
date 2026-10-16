#[path = "../examples/support/entity_lifecycle.rs"]
mod fixture;
#[test]
fn prefab_physics_cleanup_and_save_continuation() {
    assert_eq!(fixture::run().unwrap()["passed"], true);
}
