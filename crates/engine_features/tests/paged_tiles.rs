#[allow(dead_code)]
#[path = "../examples/support/paged_tiles.rs"]
mod fixture;
use engine_core::{InputState, Tilemap};
use engine_features::*;
use fixture::*;
use std::collections::BTreeMap;
#[test]
fn paging_preserves_halo_frames_and_exact_saved_continuation() {
    run().unwrap();
}
#[test]
fn incomplete_corrupt_and_stale_delivery_leave_authority_unchanged() {
    let (source, pages) = fixture();
    let mut engine = builder().build(scene(source), 41).unwrap();
    let before = engine.checkpoint().unwrap();
    let plan = chunk_page_plan(&engine).unwrap();
    assert!(prepare_chunk_pages(&engine, &plan, &BTreeMap::new()).is_err());
    let mut selected: BTreeMap<_, _> = plan.owners[0]
        .assets
        .iter()
        .map(|id| (id.clone(), pages[id].clone()))
        .collect();
    selected.values_mut().next().unwrap().push(' ');
    assert!(prepare_chunk_pages(&engine, &plan, &selected).is_err());
    assert_eq!(engine.checkpoint().unwrap(), before);
    engine.step(InputState::default()).unwrap();
    let selected = plan.owners[0]
        .assets
        .iter()
        .map(|id| (id.clone(), pages[id].clone()))
        .collect();
    assert!(prepare_chunk_pages(&engine, &plan, &selected).is_err());
}
#[test]
fn old_geometry_survives_pending_pages_and_unloaded_neighbor_is_not_empty() {
    let (source, pages) = fixture();
    let mut engine = builder().build(scene(source), 41).unwrap();
    engine = admit(&engine, &pages).unwrap();
    let id = chunk_entity_id(OWNER, [0, 0]).unwrap();
    assert_eq!(
        engine.world().get::<Tilemap>(&id).unwrap().tiles,
        vec![Some(14), Some(14), Some(11), Some(11)]
    );
    engine = engine
        .edited_candidate(|w| request_chunk_center(w, OWNER, [5, 0]))
        .unwrap();
    let before = engine.world().get::<Tilemap>(&id).unwrap().clone();
    engine.step(InputState::default()).unwrap();
    assert_eq!(engine.world().get::<Tilemap>(&id).unwrap(), &before);
    assert!(needs_chunk_pages(engine.world()).unwrap());
    engine = admit(&engine, &pages).unwrap();
    assert!(!engine.world().contains(&id));
    assert_eq!(
        engine
            .world()
            .get::<ChunkStreamState>(OWNER)
            .unwrap()
            .pages
            .len(),
        2
    );
}
