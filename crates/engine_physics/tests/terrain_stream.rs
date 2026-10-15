#[path = "../examples/support/terrain_stream.rs"]
mod fixture;
use engine_core::InputState;
use engine_features::terrain::stream::*;
use engine_features::{chunk_page_plan, prepare_chunk_pages};
use std::collections::BTreeMap;
#[test]
fn bounded_page_residency_deformation_and_save_continuation() {
    fixture::run().unwrap();
}
#[test]
fn corrupt_stale_and_forged_terrain_admission_preserves_authority() {
    let (scene, pages) = fixture::fixture();
    let mut e = fixture::builder().build(scene, 7).unwrap();
    let plan = chunk_page_plan(&e).unwrap();
    let before = e.checkpoint().unwrap();
    let mut selected: BTreeMap<_, _> = plan.terrain[0]
        .assets
        .iter()
        .map(|id| (id.clone(), pages[id].clone()))
        .collect();
    selected.values_mut().next().unwrap().push(' ');
    assert!(prepare_chunk_pages(&e, &plan, &selected).is_err());
    assert_eq!(before, e.checkpoint().unwrap());
    let selected = plan.terrain[0]
        .assets
        .iter()
        .map(|id| (id.clone(), pages[id].clone()))
        .collect();
    e.step(InputState::default()).unwrap();
    assert!(prepare_chunk_pages(&e, &plan, &selected).is_err());
    e = fixture::admit(&e, &pages).unwrap();
    let before = e.checkpoint().unwrap();
    let id = terrain_chunk_id(fixture::OWNER, [0, 0]).unwrap();
    assert!(
        e.edited_candidate(|w| {
            w.get_mut::<engine_core::Terrain>(&id).unwrap().0.heights[0] += 1.;
            Ok(())
        })
        .is_err()
    );
    assert_eq!(before, e.checkpoint().unwrap());
}
