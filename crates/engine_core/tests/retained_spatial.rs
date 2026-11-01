use engine_core::{
    Engine, EngineBuilder, Transform,
    activation::ActivationPlugin,
    change_tracking::ChangeTrackingPlugin,
    spatial::{
        RetainedSpatialIndex, SpatialAnchor, SpatialDimensions, SpatialFilter, SpatialIndex,
        SpatialPlugin, SpatialRebuildReason,
    },
};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;

const ROOT: &str = "ae000000-0000-4000-8000-000000000001";
const CHILD: &str = "ae000000-0000-4000-8000-000000000002";
const OTHER: &str = "ae000000-0000-4000-8000-000000000003";

fn entity(parent: Option<&str>, position: [f32; 3]) -> EntityDef {
    EntityDef {
        label: "Retained point".into(),
        parent: parent.map(str::to_owned),
        components: BTreeMap::from([
            (
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: position,
                    ..Default::default()
                }),
            ),
            (
                "engine.spatial_anchor@1".into(),
                json!(SpatialAnchor {
                    offset: [0.; 3],
                    layers: 1
                }),
            ),
        ]),
    }
}
fn engine(capacity: usize) -> Engine {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(SpatialPlugin).unwrap();
    builder.add_plugin(ActivationPlugin).unwrap();
    builder
        .add_plugin(ChangeTrackingPlugin::with_capacity(capacity))
        .unwrap();
    builder
        .build(
            Scene {
                entities: BTreeMap::from([
                    (ROOT.into(), entity(None, [10., 0., 0.])),
                    (CHILD.into(), entity(Some(ROOT), [2., 0., 4.])),
                    (OTHER.into(), entity(None, [-10., 0., 0.])),
                ]),
                ..engine_legacy::sample_scene()
            },
            1,
        )
        .unwrap()
}
fn assert_matches(
    cache: &mut RetainedSpatialIndex,
    world: &engine_core::EngineWorld,
    dimensions: SpatialDimensions,
) {
    let retained = cache.sample(world).unwrap();
    let full = SpatialIndex::sample(world, dimensions).unwrap();
    assert_eq!(retained.scene_id(), full.scene_id());
    assert_eq!(retained.tick(), full.tick());
    assert_eq!(retained.len(), full.len());
    for filter in [
        SpatialFilter::default(),
        SpatialFilter {
            layers: 2,
            active_only: false,
        },
        SpatialFilter {
            layers: u32::MAX,
            active_only: false,
        },
    ] {
        for center in [[0.; 3], [12., 0., 4.], [-10., 0., 0.], [f32::MAX; 3]] {
            for radius in [0., 15., f32::MAX] {
                assert_eq!(
                    retained.radius(center, radius, filter, 512),
                    full.radius(center, radius, filter, 512)
                );
                assert_eq!(
                    retained.nearest(center, radius, filter, 2),
                    full.nearest(center, radius, filter, 2)
                );
            }
            assert_eq!(
                retained.aabb([-10.; 3], center, filter, 512),
                full.aabb([-10.; 3], center, filter, 512)
            );
        }
    }
}

#[test]
fn unchanged_and_sparse_boundaries_do_not_recompute_unaffected_points() {
    engine(4096)
        .edited_candidate(|world| {
            let mut cache = RetainedSpatialIndex::new(SpatialDimensions::Xyz);
            assert_eq!(cache.sample(world)?.refresh_stats().points_recomputed, 3);
            let unchanged = cache.sample(world)?.refresh_stats();
            assert_eq!(unchanged.points_recomputed, 0);
            assert_eq!(unchanged.nodes_refit, 0);
            assert!(!unchanged.tree_rebuilt);
            world.get_mut::<Transform>(OTHER).unwrap().translation[0] = 30.;
            let sparse = cache.sample(world)?.refresh_stats();
            assert_eq!(sparse.points_recomputed, 1);
            assert!(!sparse.tree_rebuilt);
            assert!((1..=2).contains(&sparse.nodes_refit));
            assert_matches(&mut cache, world, SpatialDimensions::Xyz);
            world.get_mut::<Transform>(ROOT).unwrap().translation[0] = -30.;
            assert_eq!(cache.sample(world)?.refresh_stats().points_recomputed, 2);
            assert_matches(&mut cache, world, SpatialDimensions::Xyz);
            world.set_entity_active(ROOT, false)?;
            let activation = cache.sample(world)?.refresh_stats();
            assert_eq!(activation.points_recomputed, 0);
            assert_eq!(activation.activations_refreshed, 2);
            assert_eq!(activation.nodes_refit, 0);
            assert_matches(&mut cache, world, SpatialDimensions::Xyz);
            world.set_parent(CHILD, Some(OTHER))?;
            assert_matches(&mut cache, world, SpatialDimensions::Xyz);
            Ok(())
        })
        .unwrap();
}

#[test]
fn membership_rebuild_reuses_points_and_same_uuid_changes_lifetime() {
    engine(4096)
        .edited_candidate(|world| {
            let mut cache = RetainedSpatialIndex::new(SpatialDimensions::Xy);
            let old =
                cache
                    .sample(world)?
                    .nearest([12., 0., 4.], 0., SpatialFilter::default(), 1)?[0]
                    .owner
                    .clone();
            world.remove_component::<SpatialAnchor>(OTHER)?;
            let removed = cache.sample(world)?.refresh_stats();
            assert!(removed.tree_rebuilt);
            assert_eq!(removed.points_recomputed, 0);
            world.insert(
                OTHER,
                SpatialAnchor {
                    offset: [0., 1., 0.],
                    layers: 2,
                },
            )?;
            let added = cache.sample(world)?.refresh_stats();
            assert!(added.tree_rebuilt);
            assert_eq!(added.points_recomputed, 1);
            world.despawn(CHILD)?;
            world.spawn(CHILD, entity(None, [12., 0., 4.]))?;
            let view = cache.sample(world)?;
            assert!(!view.refresh_stats().tree_rebuilt);
            let new = &view.nearest([12., 0., 4.], 0., SpatialFilter::default(), 1)?[0].owner;
            assert_ne!(&old, new);
            assert_matches(&mut cache, world, SpatialDimensions::Xy);
            world.remove_component::<Transform>(ROOT)?;
            assert_matches(&mut cache, world, SpatialDimensions::Xy);
            world.remove_component::<SpatialAnchor>(ROOT)?;
            world.remove_component::<SpatialAnchor>(CHILD)?;
            world.remove_component::<SpatialAnchor>(OTHER)?;
            assert!(cache.sample(world)?.is_empty());
            Ok(())
        })
        .unwrap();
}

#[test]
fn failed_refresh_keeps_original_cursor_and_retries_all_pending_changes() {
    engine(4096)
        .edited_candidate(|world| {
            let mut cache = RetainedSpatialIndex::new(SpatialDimensions::Xyz);
            cache.sample(world)?;
            world.get_mut::<Transform>(OTHER).unwrap().translation[0] = 50.;
            world.get_mut::<SpatialAnchor>(ROOT).unwrap().offset = [f32::MAX; 3];
            world.get_mut::<Transform>(ROOT).unwrap().scale = [1000.; 3];
            assert!(cache.sample(world).is_err());
            world.get_mut::<SpatialAnchor>(ROOT).unwrap().offset = [f32::NAN; 3];
            assert!(cache.sample(world).is_err());
            world.get_mut::<SpatialAnchor>(ROOT).unwrap().offset = [0.; 3];
            let recovered = cache.sample(world)?.refresh_stats();
            assert_eq!(recovered.points_recomputed, 3);
            assert!(!recovered.tree_rebuilt);
            assert_matches(&mut cache, world, SpatialDimensions::Xyz);
            Ok(())
        })
        .unwrap();
}

#[test]
fn journal_overflow_is_an_explicit_full_baseline() {
    engine(2)
        .edited_candidate(|world| {
            let mut cache = RetainedSpatialIndex::new(SpatialDimensions::Xy);
            cache.sample(world)?;
            for x in 0..5 {
                world.get_mut::<Transform>(OTHER).unwrap().translation[0] = x as f32;
            }
            let stats = cache.sample(world)?.refresh_stats();
            assert_eq!(
                stats.full_rebuild,
                Some(SpatialRebuildReason::JournalOverflow)
            );
            assert_eq!(stats.points_recomputed, 3);
            assert_matches(&mut cache, world, SpatialDimensions::Xy);
            Ok(())
        })
        .unwrap();
}

#[test]
fn source_instances_candidates_and_restores_never_share_a_stale_baseline() {
    let first = engine(4096);
    let mut cache = RetainedSpatialIndex::new(SpatialDimensions::Xyz);
    assert_eq!(
        cache
            .sample(first.world())
            .unwrap()
            .refresh_stats()
            .full_rebuild,
        Some(SpatialRebuildReason::InitialSample)
    );
    let checkpoint = first.checkpoint().unwrap();
    let second = engine(4096);
    assert_eq!(
        cache
            .sample(second.world())
            .unwrap()
            .refresh_stats()
            .full_rebuild,
        Some(SpatialRebuildReason::SourceChanged)
    );
    let restored = first.restored_candidate(checkpoint.clone()).unwrap();
    assert_eq!(
        cache
            .sample(restored.world())
            .unwrap()
            .refresh_stats()
            .full_rebuild,
        Some(SpatialRebuildReason::SourceChanged)
    );
    assert_eq!(restored.checkpoint().unwrap(), checkpoint);
    let edited = first
        .edited_candidate(|world| {
            world.get_mut::<Transform>(OTHER).unwrap().translation[0] = 123.;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        cache
            .sample(edited.world())
            .unwrap()
            .refresh_stats()
            .full_rebuild,
        Some(SpatialRebuildReason::SourceChanged)
    );
    assert_matches(&mut cache, edited.world(), SpatialDimensions::Xyz);
}

#[test]
fn retained_mode_requires_the_journal() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(SpatialPlugin).unwrap();
    let engine = builder
        .build(
            Scene {
                entities: BTreeMap::new(),
                ..engine_legacy::sample_scene()
            },
            1,
        )
        .unwrap();
    let mut cache = RetainedSpatialIndex::new(SpatialDimensions::Xy);
    assert!(
        cache
            .sample(engine.world())
            .err()
            .unwrap()
            .contains("ChangeTrackingPlugin")
    );
    assert!(
        SpatialIndex::sample(engine.world(), SpatialDimensions::Xy)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn repeated_refits_match_full_tree_across_dimension_filters_and_limits() {
    engine(4096)
        .edited_candidate(|world| {
            let ids: Vec<_> = (0..125)
                .map(|i| format!("ae000000-0000-4000-8001-{i:012x}"))
                .collect();
            for (i, id) in ids.iter().enumerate() {
                world.spawn(
                    id,
                    entity(
                        None,
                        [(i % 5) as f32, ((i / 5) % 5) as f32, (i / 25) as f32],
                    ),
                )?;
            }
            let mut xy = RetainedSpatialIndex::new(SpatialDimensions::Xy);
            let mut xyz = RetainedSpatialIndex::new(SpatialDimensions::Xyz);
            xy.sample(world)?;
            xyz.sample(world)?;
            for i in 0..24 {
                let id = &ids[(i * 37) % ids.len()];
                world.get_mut::<Transform>(id).unwrap().translation = [
                    (i as f32 - 12.) * 100.,
                    ((i * 7) % 11) as f32,
                    i as f32 * -250.,
                ];
                world.get_mut::<SpatialAnchor>(id).unwrap().layers = if i % 2 == 0 { 2 } else { 1 };
                assert_eq!(xy.sample(world)?.refresh_stats().points_recomputed, 1);
                assert!(!xyz.sample(world)?.refresh_stats().tree_rebuilt);
                assert_matches(&mut xy, world, SpatialDimensions::Xy);
                assert_matches(&mut xyz, world, SpatialDimensions::Xyz);
            }
            world.set_entity_active(ROOT, false)?;
            xy.sample(world)?;
            world.remove_component::<engine_core::activation::Activation>(ROOT)?;
            assert_matches(&mut xy, world, SpatialDimensions::Xy);
            let view = xy.sample(world)?;
            assert!(
                view.radius([0.; 3], f32::MAX, SpatialFilter::default(), 1)
                    .is_err()
            );
            assert!(
                view.aabb([-f32::MAX; 3], [f32::MAX; 3], SpatialFilter::default(), 1)
                    .is_err()
            );
            assert!(
                view.nearest([0.; 3], 10., SpatialFilter::default(), 0)
                    .is_err()
            );
            assert!(
                view.radius([0., f32::NAN, 0.], 10., SpatialFilter::default(), 1)
                    .is_err()
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn presentation_reset_forces_a_fresh_baseline_without_save_changes() {
    engine(4096)
        .edited_candidate(|world| {
            let mut cache = RetainedSpatialIndex::new(SpatialDimensions::Xyz);
            cache.sample(world)?;
            world.mark_presentation_discontinuity();
            let stats = cache.sample(world)?.refresh_stats();
            assert_eq!(stats.full_rebuild, Some(SpatialRebuildReason::Reset));
            assert_eq!(stats.points_recomputed, 3);
            assert_matches(&mut cache, world, SpatialDimensions::Xyz);
            Ok(())
        })
        .unwrap();
}

#[test]
fn replacing_journal_or_incarnations_invalidates_external_baselines_only_on_success() {
    use engine_core::change_tracking::{CHANGE_TRACKING, ChangeReadError};
    use engine_core::{ENTITY_LIFECYCLE, InputState, SystemDescriptor};
    let mut builder = EngineBuilder::new();
    builder.add_plugin(SpatialPlugin).unwrap();
    builder.add_plugin(ActivationPlugin).unwrap();
    builder.add_plugin(ChangeTrackingPlugin::default()).unwrap();
    builder
        .add_system(SystemDescriptor::new("move"), |w, _| {
            w.get_mut::<Transform>(ROOT).unwrap().translation[0] += 100.;
            Ok(())
        })
        .unwrap();
    let mut e = builder
        .build(engine(4096).world().scene().unwrap(), 1)
        .unwrap();
    let initial_journal = e.checkpoint().unwrap().resources[CHANGE_TRACKING].clone();
    let initial_observation = e.world().observe_changes().unwrap();
    let mut cache = RetainedSpatialIndex::new(SpatialDimensions::Xyz);
    cache.sample(e.world()).unwrap();
    e.step(InputState::default()).unwrap();
    // The original cursor has revision zero, as does the replacement journal.
    e.replace_resources(BTreeMap::from([(CHANGE_TRACKING.into(), initial_journal)]))
        .unwrap();
    assert!(matches!(
        e.world().changes_after(&initial_observation),
        Err(ChangeReadError::ResetRequired { .. })
    ));
    assert_eq!(
        cache
            .sample(e.world())
            .unwrap()
            .refresh_stats()
            .full_rebuild,
        Some(SpatialRebuildReason::Reset)
    );
    assert_matches(&mut cache, e.world(), SpatialDimensions::Xyz);
    let before = e.world().presentation_reset_epoch();
    e.replace_resources(BTreeMap::from([(
        ENTITY_LIFECYCLE.into(),
        json!({"serial":1,"generations":{ROOT:1}}),
    )]))
    .unwrap();
    assert_eq!(e.world().presentation_reset_epoch(), before + 1);
    assert_eq!(
        cache
            .sample(e.world())
            .unwrap()
            .refresh_stats()
            .full_rebuild,
        Some(SpatialRebuildReason::Reset)
    );
    assert_matches(&mut cache, e.world(), SpatialDimensions::Xyz);
    let before = e.world().presentation_reset_epoch();
    let checkpoint = e.checkpoint().unwrap();
    assert!(
        e.replace_resources(BTreeMap::from([(
            ENTITY_LIFECYCLE.into(),
            json!({"serial":0,"generations":{ROOT:1}})
        )]))
        .is_err()
    );
    assert_eq!(e.world().presentation_reset_epoch(), before);
    assert_eq!(e.checkpoint().unwrap(), checkpoint);
    assert_eq!(
        cache
            .sample(e.world())
            .unwrap()
            .refresh_stats()
            .points_recomputed,
        0
    );
}
