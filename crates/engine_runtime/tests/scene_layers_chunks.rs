//! Generated identities derive from admitted owners, and parent lifetime removes
//! streamed geometry when its source layer leaves the composed world.
#[allow(dead_code)]
#[path = "../../engine_physics2d/examples/support/chunked_tiles.rs"]
mod fixture;
#[allow(dead_code)]
#[path = "../examples/support/layers.rs"]
mod layers;
use engine_core::InputState;
use engine_features::{ChunkedLevelMap, LevelChunk, chunk_entity_id, layer_entity_id};
use engine_runtime::session::WorldSession;
#[test]
fn layer_chunks_remap_focus_save_and_retire_with_their_owner() {
    let mut bundle = layers::bundle();
    bundle
        .scenes
        .get_mut(layers::LAYER)
        .unwrap()
        .entities
        .extend(fixture::scene().entities);
    let mut world = WorldSession::new(bundle.clone(), 41).unwrap();
    world.step(InputState::default()).unwrap();
    world
        .prepare_layers(layers::request(true), world.status().epoch)
        .unwrap();
    world.activate_pending().unwrap();
    let owner = layer_entity_id(layers::LAYER, fixture::OWNER);
    let actor = layer_entity_id(layers::LAYER, fixture::PLAYER);
    let chunk = chunk_entity_id(&owner, [0, 0]).unwrap();
    assert_eq!(
        world
            .active()
            .engine()
            .world()
            .get::<ChunkedLevelMap>(&owner)
            .unwrap()
            .focus,
        Some(actor)
    );
    assert!(world.active().engine().world().contains(&chunk));
    let mut restored =
        WorldSession::from_save(bundle, world.save_game("chunk-layer").unwrap()).unwrap();
    for _ in 0..3 {
        world.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(world.snapshot().unwrap(), restored.snapshot().unwrap());
    }
    world
        .prepare_layers(layers::request(false), world.status().epoch)
        .unwrap();
    world.activate_pending().unwrap();
    assert!(!world.active().engine().world().contains(&chunk));
    assert!(
        world
            .active()
            .engine()
            .world()
            .query::<LevelChunk>()
            .is_empty()
    );
    world.step(InputState::default()).unwrap();
    world
        .prepare_layers(layers::request(true), world.status().epoch)
        .unwrap();
    world.activate_pending().unwrap();
    assert!(world.active().engine().world().contains(&chunk));
}
