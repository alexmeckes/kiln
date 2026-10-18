#[allow(dead_code)]
#[path = "../examples/support/polygon_routes.rs"]
mod fixture;
use engine_physics2d::*;
use fixture::base::*;
use serde_json::json;
#[test]
fn generated_slope_route_executes_and_restores() {
    fixture::run(false).unwrap();
    fixture::run(true).unwrap();
}
#[test]
fn polygon_face_identity_and_clearance_are_explicit() {
    let mut source = fixture::scene();
    let prepared = fixture::prepare(&source).unwrap();
    assert_eq!(prepared.graph.nodes.len(), 3);
    assert!(
        prepared
            .graph
            .nodes
            .values()
            .all(|n| n.tile_edge == Some(2) && n.tile_cell == Some([0, 0]))
    );
    assert_eq!(prepared.graph.links.len(), 4);
    // A lower slope limit cannot silently turn the polygon into a flat box top.
    source
        .entities
        .get_mut(PLAYER)
        .unwrap()
        .components
        .get_mut(CHARACTER_CONTROLLER2D)
        .unwrap()["max_slope_angle"] = json!(0.1);
    assert!(fixture::prepare(&source).is_err());
}
#[test]
fn wrong_edge_is_rejected() {
    let source = fixture::scene();
    let mut prepared = fixture::prepare(&source).unwrap();
    let goal = prepared.graph.nodes.keys().next().unwrap().clone();
    for node in prepared.graph.nodes.values_mut() {
        node.tile_edge = Some(0);
    }
    assert!(
        builder()
            .unwrap()
            .build(fixture::install(source, &prepared, goal), 1)
            .is_err()
    );
}

#[test]
fn polygon_overhang_blocks_walk_without_a_box_proxy() {
    let mut source = fixture::scene();
    let mut ceiling = source.entities[LEFT].clone();
    ceiling.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
        json!([-0.5, 4., 0.]);
    ceiling.components.get_mut(TILE_COLLIDER2D).unwrap()["cell_size"] = json!([1., 2.]);
    ceiling.components.get_mut(TILE_COLLIDER2D).unwrap()["shapes"] =
        json!([{"kind":"polygon","vertices":[[0.,-1.],[1.,-1.],[1.,0.],[0.,0.]]}]);
    source.entities.insert(CARRIER.into(), ceiling);
    let prepared = fixture::prepare(&source).unwrap();
    assert!(
        !prepared
            .graph
            .links
            .values()
            .any(|link| link.kind == PlatformerLinkKind2d::Walk
                && prepared.graph.supports[prepared.graph.nodes[&link.from].support] == LEFT)
    );
    assert!(prepared.rejected_links >= 4);
}
