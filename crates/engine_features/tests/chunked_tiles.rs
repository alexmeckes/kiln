#[allow(dead_code)]
#[path = "../examples/support/chunked_tiles_source.rs"]
mod fixture;
use engine_core::{InputState, Tilemap};
use engine_features::*;
use engine_model::EntityDef;
use fixture::*;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
#[test]
fn unloaded_neighbors_resolve_across_negative_and_positive_seams() {
    let source = source();
    let map = project_chunk(&source, OWNER, [0, 0]).unwrap();
    let tiles: Tilemap =
        serde_json::from_value(map.components["engine.tilemap@1"].clone()).unwrap();
    assert_eq!(tiles.tiles, vec![Some(14), Some(14), Some(11), Some(11)]);
    assert_eq!(
        select_chunks(&source, [0, 0], &BTreeSet::new()).unwrap(),
        BTreeSet::from([[0, 0]])
    );
    let left = project_chunk(&source, OWNER, [-1, 0]).unwrap();
    assert_eq!(
        left.components["engine.transform3d@1"]["translation"],
        json!([-2., 0., 0.])
    );
    assert_ne!(
        chunk_entity_id(OWNER, [-1, 0]).unwrap(),
        chunk_entity_id(OWNER, [1, 0]).unwrap()
    );
}
#[test]
fn bounded_selection_retains_hysteresis_but_never_displaces_required_chunks() {
    let mut source = source();
    source.max_resident = 2;
    assert_eq!(
        select_chunks(&source, [0, 0], &BTreeSet::from([[-1, 0], [1, 0]])).unwrap(),
        BTreeSet::from([[-1, 0], [0, 0]])
    );
    assert_eq!(
        select_chunks(&source, [1, 0], &BTreeSet::from([[-1, 0], [0, 0]])).unwrap(),
        BTreeSet::from([[0, 0], [1, 0]])
    );
    assert!(chunk_coordinate("01,0").is_err());
    assert!(chunk_coordinate("-32769,0").is_err());
    source.load_radius = 1;
    assert!(validate_chunked_level_map(&source).is_err());
}
#[test]
fn retirement_reload_pending_selection_and_save_continue_exactly() {
    let source = scene(source());
    let mut run = builder().build(source.clone(), 7).unwrap();
    let middle = chunk_entity_id(OWNER, [0, 0]).unwrap();
    assert!(run.world().contains(&middle));
    assert_eq!(run.world().query::<LevelChunk>().len(), 1);
    run = run
        .edited_candidate(|w| request_chunk_center(w, OWNER, [1, 0]))
        .unwrap();
    assert!(run.world().contains(&middle));
    let checkpoint =
        serde_json::from_str(&serde_json::to_string(&run.checkpoint().unwrap()).unwrap()).unwrap();
    let mut resumed = builder().restore_checkpoint(source, checkpoint).unwrap();
    for _ in 0..3 {
        run.step(InputState::default()).unwrap();
        resumed.step(InputState::default()).unwrap();
        assert_eq!(run.checkpoint().unwrap(), resumed.checkpoint().unwrap());
    }
    assert!(!run.world().contains(&middle));
    assert!(
        run.world()
            .contains(&chunk_entity_id(OWNER, [1, 0]).unwrap())
    );
    run = run
        .edited_candidate(|w| request_chunk_center(w, OWNER, [0, 0]))
        .unwrap();
    run.step(InputState::default()).unwrap();
    assert!(run.world().contains(&middle));
    assert_eq!(run.world().query::<LevelChunk>().len(), 1);
    let unchanged = run.edited_candidate(|_| Ok(())).unwrap();
    assert_eq!(run.snapshot().unwrap(), unchanged.snapshot().unwrap());
}
#[test]
fn generated_projection_and_unreviewed_source_changes_are_rejected() {
    let mut run = builder().build(scene(source()), 7).unwrap();
    run.step(InputState::default()).unwrap();
    let id = chunk_entity_id(OWNER, [0, 0]).unwrap();
    assert!(
        run.edited_candidate(|w| {
            w.get_mut::<Tilemap>(&id).unwrap().tiles[0] = Some(0);
            Ok(())
        })
        .is_err()
    );
    assert!(
        run.edited_candidate(|w| {
            w.get_mut::<ChunkedLevelMap>(OWNER)
                .unwrap()
                .chunks
                .get_mut("0,0")
                .unwrap()[0] = None;
            Ok(())
        })
        .is_err()
    );
    let mut changed = source();
    changed.chunks.get_mut("0,0").unwrap()[0] = None;
    let replacement = run
        .edited_candidate(|w| restart_chunked_level_map(w, OWNER, changed))
        .unwrap();
    assert_eq!(
        replacement.world().get::<Tilemap>(&id).unwrap().tiles[0],
        None
    );
}

#[test]
fn one_animation_clock_survives_retirement_and_never_rewrites_base_frames() {
    let mut s = source();
    s.tileset.frame_animations = vec![TileFrameAnimation {
        base_frame: 14,
        clip: TileAnimationClip {
            frames: vec![
                TileAnimationStep {
                    frame: 14,
                    duration_ticks: 2,
                },
                TileAnimationStep {
                    frame: 1,
                    duration_ticks: 2,
                },
            ],
            looped: true,
        },
    }];
    let source_scene = scene(s);
    let mut run = builder().build(source_scene.clone(), 7).unwrap();
    let center = chunk_entity_id(OWNER, [0, 0]).unwrap();
    run.advance(3, InputState::default()).unwrap();
    assert_eq!(
        run.world().get::<Tilemap>(&center).unwrap().tiles[0],
        Some(14)
    );
    assert_eq!(
        run.world()
            .presentation()
            .unwrap()
            .iter()
            .find(|e| e.id == center)
            .unwrap()
            .tilemap
            .as_ref()
            .unwrap()
            .tiles[0],
        Some(1)
    );
    run = run
        .edited_candidate(|w| request_chunk_center(w, OWNER, [1, 0]))
        .unwrap();
    run.step(InputState::default()).unwrap();
    run = run
        .edited_candidate(|w| request_chunk_center(w, OWNER, [0, 0]))
        .unwrap();
    run.step(InputState::default()).unwrap();
    assert_eq!(
        run.world()
            .get::<ChunkStreamState>(OWNER)
            .unwrap()
            .position_ticks,
        5
    );
    assert_eq!(
        run.world().get::<Tilemap>(&center).unwrap().tiles[0],
        Some(14)
    );
    let dormant = run.dormant_candidate(45).unwrap();
    assert_eq!(
        dormant
            .world()
            .get::<ChunkStreamState>(OWNER)
            .unwrap()
            .position_ticks,
        5
    );
    let restored = builder()
        .restore_checkpoint(source_scene, dormant.checkpoint().unwrap())
        .unwrap();
    assert_eq!(restored.snapshot().unwrap(), dormant.snapshot().unwrap());
}

#[test]
fn invalid_residency_and_generated_uuid_collision_are_rejected() {
    let source_scene = scene(source());
    let run = builder().build(source_scene.clone(), 7).unwrap();
    assert!(
        run.edited_candidate(|w| {
            w.get_mut::<ChunkStreamState>(OWNER)
                .unwrap()
                .resident
                .clear();
            Ok(())
        })
        .is_err()
    );
    let mut collision = source_scene;
    collision.entities.insert(
        chunk_entity_id(OWNER, [0, 0]).unwrap(),
        EntityDef {
            label: "Unrelated entity".into(),
            parent: None,
            components: BTreeMap::new(),
        },
    );
    assert!(builder().build(collision, 7).is_err());
}
