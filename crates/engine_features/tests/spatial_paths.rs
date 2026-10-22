#[path = "../examples/support/spatial_paths.rs"]
mod fixture;

use engine_core::{Checkpoint, InputState};
use engine_features::{PATH_FOLLOWER, PATH_FOLLOWER_STATE, SPATIAL_PATH, SpatialPath};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn checksum(checkpoint: &mut Checkpoint) {
    checkpoint.checksum = engine_core::canonical_hash(&(
        checkpoint.format,
        &checkpoint.engine,
        &checkpoint.catalog_hash,
        &checkpoint.scene_revision,
        checkpoint.tick,
        checkpoint.seed,
        &checkpoint.scene,
        &checkpoint.resources,
        &checkpoint.events,
    ))
    .unwrap();
}

#[test]
fn complete_fixture_asserts_behavior_and_every_boundary_restoration() {
    let result = fixture::run().unwrap();
    assert_eq!(result["passed"], true);
    assert_eq!(result["trials"].as_array().unwrap().len(), 2);
}

#[test]
fn malformed_saved_state_and_missing_state_are_rejected_without_live_mutation() {
    let mut run = fixture::builder()
        .unwrap()
        .build(fixture::scene(), 17)
        .unwrap();
    run.step(InputState::default()).unwrap();
    let checkpoint = run.checkpoint().unwrap();
    for (field, value) in [
        (
            "owner",
            json!({"entity_id":fixture::INTENT,"generation":999}),
        ),
        ("progress", json!(2.)),
        (
            "sample",
            json!({"position":[0,0,0],"tangent":[0,0,0],"distance":1.0000000521540642,"length":4.}),
        ),
        ("status", json!("source_changed")),
        ("source_hash", json!("not_a_hash")),
    ] {
        let mut corrupt = checkpoint.clone();
        corrupt
            .scene
            .entities
            .get_mut(fixture::INTENT)
            .unwrap()
            .components
            .get_mut(PATH_FOLLOWER_STATE)
            .unwrap()[field] = value;
        checksum(&mut corrupt);
        let before = run.checkpoint().unwrap();
        assert!(run.restore(corrupt.clone()).is_err(), "{field}");
        assert_eq!(run.checkpoint().unwrap(), before, "{field}");
        assert!(
            fixture::builder()
                .unwrap()
                .restore_checkpoint(fixture::scene(), corrupt)
                .is_err(),
            "{field}"
        );
    }
    let mut missing = checkpoint;
    missing
        .scene
        .entities
        .get_mut(fixture::INTENT)
        .unwrap()
        .components
        .remove(PATH_FOLLOWER_STATE);
    checksum(&mut missing);
    let before = run.checkpoint().unwrap();
    assert!(run.restore(missing.clone()).is_err());
    assert_eq!(run.checkpoint().unwrap(), before);
    assert!(
        fixture::builder()
            .unwrap()
            .restore_checkpoint(fixture::scene(), missing)
            .is_err()
    );
}

fn capacity_scene(component: &str, value: Value, count: usize) -> engine_model::Scene {
    let mut scene = fixture::scene();
    scene.entities.clear();
    if component == PATH_FOLLOWER {
        scene.entities.insert(
            fixture::XY.into(),
            fixture::scene().entities.remove(fixture::XY).unwrap(),
        );
    }
    for index in 0..count {
        scene.entities.insert(
            format!("ba7a1111-0000-4000-8000-{index:012x}"),
            engine_model::EntityDef {
                label: "Capacity fixture".into(),
                parent: None,
                components: BTreeMap::from([(component.into(), value.clone())]),
            },
        );
    }
    scene
}

#[test]
fn scene_path_follower_and_complete_edge_capacities_are_enforced() {
    let source = json!(fixture::source_xy());
    assert!(
        fixture::builder()
            .unwrap()
            .build(capacity_scene(SPATIAL_PATH, source.clone(), 32), 17)
            .is_ok()
    );
    assert!(
        fixture::builder()
            .unwrap()
            .build(capacity_scene(SPATIAL_PATH, source, 33), 17)
            .is_err()
    );
    let follower = json!({"path":fixture::XY,"speed":0.});
    assert!(
        fixture::builder()
            .unwrap()
            .build(capacity_scene(PATH_FOLLOWER, follower.clone(), 128), 17)
            .is_ok()
    );
    assert!(
        fixture::builder()
            .unwrap()
            .build(capacity_scene(PATH_FOLLOWER, follower, 129), 17)
            .is_err()
    );
    let mut maximal = fixture::source_xy();
    maximal.closed = true;
    maximal.samples_per_segment = 128;
    maximal.points = (0..128)
        .map(|index| engine_features::PathPoint {
            position: [index as f32, 0., 0.],
            ..Default::default()
        })
        .collect();
    let source = json!(maximal);
    assert!(
        fixture::builder()
            .unwrap()
            .build(capacity_scene(SPATIAL_PATH, source.clone(), 4), 17)
            .is_ok()
    );
    assert!(
        fixture::builder()
            .unwrap()
            .build(capacity_scene(SPATIAL_PATH, source, 5), 17)
            .is_err()
    );
}

#[test]
fn invalid_reset_and_seek_keep_existing_state_even_when_errors_are_handled() {
    let run = fixture::builder()
        .unwrap()
        .build(fixture::scene(), 17)
        .unwrap();
    let candidate = run
        .edited_candidate(|world| {
            let before = world
                .get::<engine_features::PathFollowerState>(fixture::INTENT)
                .unwrap()
                .clone();
            let original = world.get::<SpatialPath>(fixture::XY).unwrap().clone();
            world
                .get_mut::<SpatialPath>(fixture::XY)
                .unwrap()
                .points
                .clear();
            assert!(engine_features::reset_path_follower(world, fixture::INTENT).is_err());
            assert_eq!(
                world.get::<engine_features::PathFollowerState>(fixture::INTENT),
                Some(&before)
            );
            *world.get_mut::<SpatialPath>(fixture::XY).unwrap() = original;
            assert!(engine_features::seek_path_follower(world, fixture::INTENT, f64::NAN).is_err());
            assert_eq!(
                world.get::<engine_features::PathFollowerState>(fixture::INTENT),
                Some(&before)
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(run.checkpoint().unwrap(), candidate.checkpoint().unwrap());
}

#[test]
fn declared_path_reference_remaps_without_rewriting_runtime_history() {
    let builder = fixture::builder().unwrap();
    let mut entity = fixture::scene().entities.remove(fixture::INTENT).unwrap();
    engine_features::remap_entity_references(
        &mut entity,
        &BTreeMap::from([(fixture::XY.into(), fixture::XYZ.into())]),
        builder.model_registry(),
    )
    .unwrap();
    assert_eq!(entity.components[PATH_FOLLOWER]["path"], fixture::XYZ);
    assert_eq!(
        entity.components[engine_model::TRANSFORM]["translation"],
        json!([91., 92., 93.])
    );
}
