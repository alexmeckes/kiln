#[allow(dead_code)]
#[path = "../examples/support/platformer_navigation.rs"]
mod fixture;
use engine_core::InputState;
use engine_physics2d::*;
use fixture::*;
use serde_json::json;
fn recipe() -> PlatformerPrepare2d {
    PlatformerPrepare2d {
        actor: PLAYER.into(),
        speed: 4.,
        max_flight_ticks: 180,
    }
}
#[test]
fn generated_graph_executes_jump_with_exact_midflight_continuation() {
    let mut source = scene(PlatformerLinkKind2d::Jump);
    let result = prepare_platformer2d(&source, &recipe()).unwrap();
    assert!(
        result
            .graph
            .links
            .values()
            .any(|l| l.kind == PlatformerLinkKind2d::Jump)
    );
    let goal = result
        .graph
        .nodes
        .iter()
        .find(|(_, n)| result.graph.supports[n.support] == RIGHT && n.x == 0.)
        .unwrap()
        .0
        .clone();
    source
        .entities
        .get_mut(GRAPH)
        .unwrap()
        .components
        .insert(PLATFORMER_GRAPH2D.into(), json!(result.graph));
    source
        .entities
        .get_mut(PLAYER)
        .unwrap()
        .components
        .get_mut(PLATFORMER_AGENT2D)
        .unwrap()["goal"] = json!(goal);
    let mut live = builder().unwrap().build(source.clone(), 9).unwrap();
    let mut restored = builder().unwrap().build(source, 1).unwrap();
    let mut saved = false;
    for _ in 0..360 {
        live.step(InputState::default()).unwrap();
        if saved {
            restored.step(InputState::default()).unwrap();
            assert_eq!(live.checkpoint().unwrap(), restored.checkpoint().unwrap());
        }
        if !saved && state(&live).cursor.phase == PlatformerPhase2d::Flight {
            restored.restore(live.checkpoint().unwrap()).unwrap();
            saved = true;
        }
    }
    assert!(saved);
    assert_eq!(
        state(&live).cursor.phase,
        PlatformerPhase2d::Arrived,
        "{:?}",
        state(&live)
    );
}
#[test]
fn static_obstruction_rejects_flight_and_unsupported_geometry_is_not_ignored() {
    let mut source = scene(PlatformerLinkKind2d::Jump);
    let mut wall = source.entities[LEFT].clone();
    wall.components.remove(CHARACTER_PLATFORM2D);
    wall.components.get_mut("engine.transform3d@1").unwrap()["translation"] = json!([0., 3., 0.]);
    wall.components.get_mut("engine.transform3d@1").unwrap()["scale"] = json!([0.5, 6., 1.]);
    source.entities.insert(CARRIER.into(), wall);
    let result = prepare_platformer2d(&source, &recipe()).unwrap();
    assert!(
        !result
            .graph
            .links
            .values()
            .any(|l| l.kind == PlatformerLinkKind2d::Jump)
    );
    assert!(result.rejected_links > 0);
    source
        .entities
        .get_mut(CARRIER)
        .unwrap()
        .components
        .get_mut(COLLIDER2D)
        .unwrap()["shape"] = json!("circle");
    assert!(prepare_platformer2d(&source, &recipe()).is_err());
}
