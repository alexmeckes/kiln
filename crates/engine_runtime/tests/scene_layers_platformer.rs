//! Dormant sources install one stable bridge; namespacing remaps binding tables.
#[allow(dead_code)]
#[path = "../../engine_physics2d/examples/support/platformer_navigation.rs"]
mod fixture;
#[allow(dead_code)]
#[path = "../examples/support/layers.rs"]
mod layers;
use engine_core::InputState;
use engine_features::layer_entity_id;
use engine_physics2d::*;
use engine_runtime::session::WorldSession;

#[test]
fn dormant_platformer_layer_remaps_bindings_and_restores_completed_history() {
    let mut source = layers::bundle();
    source
        .scenes
        .get_mut(layers::LAYER)
        .unwrap()
        .entities
        .extend(fixture::scene(PlatformerLinkKind2d::Jump).entities);
    let mut world = WorldSession::new(source.clone(), 41).unwrap();
    assert!(
        world.active().engine().catalog()["systems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["name"] == "platformer2d.follow")
    );
    for _ in 0..3 {
        world.step(InputState::default()).unwrap();
    }
    world
        .prepare_layers(layers::request(true), world.status().epoch)
        .unwrap();
    world.activate_pending().unwrap();
    let actor = layer_entity_id(layers::LAYER, fixture::PLAYER);
    let graph = layer_entity_id(layers::LAYER, fixture::GRAPH);
    let engine = world.active().engine();
    assert_eq!(
        engine
            .world()
            .get::<PlatformerState2d>(&actor)
            .unwrap()
            .admitted_tick,
        engine.tick()
    );
    assert_eq!(
        engine
            .world()
            .get::<PlatformerAgent2d>(&actor)
            .unwrap()
            .graph,
        graph
    );
    assert_eq!(
        engine
            .world()
            .get::<PlatformerGraph2d>(&graph)
            .unwrap()
            .supports[0],
        layer_entity_id(layers::LAYER, fixture::LEFT)
    );
    for _ in 0..10 {
        world.step(InputState::default()).unwrap();
    }
    let save = world.save_game("platformer-layer-flight").unwrap();
    let mut restored = WorldSession::from_save(source, save).unwrap();
    for _ in 0..70 {
        world.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(world.snapshot().unwrap(), restored.snapshot().unwrap());
    }
    assert_eq!(
        world
            .active()
            .engine()
            .world()
            .get::<PlatformerState2d>(&actor)
            .unwrap()
            .cursor
            .phase,
        PlatformerPhase2d::Arrived
    );
    world
        .prepare_layers(layers::request(false), world.status().epoch)
        .unwrap();
    world.activate_pending().unwrap();
    assert!(
        world
            .active()
            .engine()
            .world()
            .get::<PlatformerAgent2d>(&actor)
            .is_none()
    );
    world.step(InputState::default()).unwrap();
}
