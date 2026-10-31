#[path = "../examples/support/entity_pools.rs"]
mod fixture;
#[test]
fn pooled_prefab_physics_and_stale_work_restore_exactly() {
    let report = fixture::run().unwrap();
    assert_eq!(report["tape"].as_array().unwrap().len(), 11);
}
