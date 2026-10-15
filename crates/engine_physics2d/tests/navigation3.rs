#[allow(dead_code)]
#[path = "../examples/support/navigation3.rs"]
mod fixture;
use engine_physics2d::*;
use fixture::*;
use serde_json::json;
#[test]
fn generated_tile_routes_and_rotating_rides_save_exactly() {
    run().unwrap();
}
#[test]
fn tile_station_identity_rejects_mid_run_and_wrong_map() {
    for cell in [json!([1, 0]), json!([0, 1])] {
        let mut scene = tile_scene(false, true);
        let graph = scene
            .entities
            .get_mut(GRAPH)
            .unwrap()
            .components
            .get_mut(PLATFORMER_GRAPH2D)
            .unwrap();
        let node = graph["nodes"]
            .as_object_mut()
            .unwrap()
            .values_mut()
            .next()
            .unwrap();
        node["tile_cell"] = cell;
        assert!(builder().unwrap().build(scene, 17).is_err());
    }
}
#[test]
fn tile_preparation_is_repeatable_and_keeps_run_bindings() {
    let source = tile_scene(true, true);
    let recipe = PlatformerPrepare2d {
        actor: PLAYER.into(),
        speed: 4.,
        max_flight_ticks: 180,
    };
    let a = prepare_platformer2d(&source, &recipe).unwrap();
    let b = prepare_platformer2d(&source, &recipe).unwrap();
    assert_eq!(a, b);
    assert_eq!(a.graph.supports, vec![LEFT.to_owned()]);
    assert!(a.graph.nodes.values().any(|n| n.tile_cell == Some([0, 0])));
    assert!(a.graph.nodes.values().any(|n| n.tile_cell == Some([0, 2])));
}
