//! Page candidates retain additive-layer identity and closed generated lifetime.
#[allow(dead_code)]
#[path = "../examples/support/layers.rs"]
mod layers;
#[allow(dead_code)]
#[path = "../../engine_physics/examples/support/terrain_stream.rs"]
mod terrain;
use engine_core::InputState;
use engine_features::terrain::stream::{TerrainChunk, terrain_chunk_id};
use engine_features::{chunk_page_plan, layer_entity_id};
use engine_runtime::session::WorldSession;
#[test]
fn paged_terrain_layer_admission_save_and_retirement() {
    let (source, pages) = terrain::fixture();
    let mut bundle = layers::bundle();
    bundle
        .scenes
        .get_mut(layers::LAYER)
        .unwrap()
        .entities
        .extend(source.entities);
    let mut world = WorldSession::new(bundle.clone(), 41).unwrap();
    let owner = layer_entity_id(layers::LAYER, terrain::OWNER);
    let chunk = terrain_chunk_id(&owner, [0, 0]).unwrap();
    for _ in 0..2 {
        world
            .prepare_layers(layers::request(true), world.status().epoch)
            .unwrap();
        let prepared = world.take_prepared(world.status().epoch).unwrap();
        let plan = chunk_page_plan(prepared.simulation().engine()).unwrap();
        let selected = plan
            .terrain
            .iter()
            .flat_map(|p| p.assets.iter())
            .map(|id| (id.clone(), pages[id].clone()))
            .collect();
        let prepared = prepared.chunk_page_candidate(&plan, &selected).unwrap();
        world.activate(prepared).unwrap();
        assert!(world.active().engine().world().contains(&chunk));
        let mut restored =
            WorldSession::from_save(bundle.clone(), world.save_game("terrain-layer").unwrap())
                .unwrap();
        for _ in 0..3 {
            world.step(InputState::default()).unwrap();
            restored.step(InputState::default()).unwrap();
            assert_eq!(world.snapshot().unwrap(), restored.snapshot().unwrap());
        }
        world
            .prepare_layers(layers::request(false), world.status().epoch)
            .unwrap();
        world.activate_pending().unwrap();
        assert!(
            world
                .active()
                .engine()
                .world()
                .query::<TerrainChunk>()
                .is_empty()
        );
        world.step(InputState::default()).unwrap();
    }
}
