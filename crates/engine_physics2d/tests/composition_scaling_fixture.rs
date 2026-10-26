#[path = "../examples/support/composition_scaling.rs"]
mod fixture;
#[test]
fn composed_spawn_navigation_animation_timers_destruction_and_restore() {
    let report = fixture::run().unwrap();
    assert_eq!(report["passed"], true);
    assert_eq!(report["trials"].as_array().unwrap().len(), 3);
}
