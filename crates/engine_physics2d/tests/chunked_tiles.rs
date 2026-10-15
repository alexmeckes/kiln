#[allow(dead_code)]
#[path = "../examples/support/chunked_tiles.rs"]
mod fixture;
use engine_core::InputState;
use engine_features::*;
use fixture::*;
#[test]
fn capsule_crosses_streaming_seams_and_restores_exact_solver_history() {
    let report = conformance().unwrap();
    assert!(report["peak_resident"].as_u64().unwrap() <= 4);
}
#[test]
fn either_plugin_order_admits_collision_before_physics_startup() {
    for features_first in [false, true] {
        let mut run = builder(features_first).unwrap().build(scene(), 13).unwrap();
        assert_eq!(run.world().query::<LevelChunk>().len(), 3);
        run.advance(5, InputState::default()).unwrap();
        assert!(run.world().world_transform(PLAYER).unwrap().translation[1] > -0.15);
    }
}
