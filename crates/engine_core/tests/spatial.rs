use engine_core::{
    Engine, EngineBuilder, Transform,
    activation::ActivationPlugin,
    reparent::ReparentMode,
    spatial::{
        MAX_SPATIAL_RESULTS, SpatialAnchor, SpatialDimensions, SpatialFilter, SpatialHit,
        SpatialIndex, SpatialPlugin,
    },
};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;

const ROOT: &str = "ad000000-0000-4000-8000-000000000001";
const CHILD: &str = "ad000000-0000-4000-8000-000000000002";
const OTHER: &str = "ad000000-0000-4000-8000-000000000003";

fn entity(parent: Option<&str>, position: [f32; 3], layers: u32) -> EntityDef {
    EntityDef {
        label: "Spatial point".into(),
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
                    layers
                }),
            ),
        ]),
    }
}
fn engine(entities: BTreeMap<String, EntityDef>) -> Engine {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(SpatialPlugin).unwrap();
    builder.add_plugin(ActivationPlugin).unwrap();
    let scene = Scene {
        entities,
        ..engine_legacy::sample_scene()
    };
    builder.build(scene, 1).unwrap()
}
fn ids(hits: Vec<SpatialHit>) -> Vec<String> {
    hits.into_iter().map(|hit| hit.owner.entity_id).collect()
}

#[test]
fn hierarchy_movement_reparent_and_same_uuid_recreation_require_fresh_samples() {
    let mut engine = engine(BTreeMap::from([
        (ROOT.into(), entity(None, [10., 0., 0.], 1)),
        (CHILD.into(), entity(Some(ROOT), [2., 0., 0.], 2)),
        (OTHER.into(), entity(None, [-10., 0., 0.], 1)),
    ]));
    let child_filter = SpatialFilter {
        layers: 2,
        ..Default::default()
    };
    let original = SpatialIndex::sample(engine.world(), SpatialDimensions::Xyz)
        .unwrap()
        .radius([12., 0., 0.], 0., child_filter, 1)
        .unwrap()
        .remove(0);
    engine = engine
        .edited_candidate(|world| {
            world.get_mut::<Transform>(ROOT).unwrap().translation[0] = 20.;
            Ok(())
        })
        .unwrap();
    let moved = SpatialIndex::sample(engine.world(), SpatialDimensions::Xyz)
        .unwrap()
        .radius([22., 0., 0.], 0., child_filter, 1)
        .unwrap()
        .remove(0);
    assert_eq!(moved.owner, original.owner);
    engine = engine
        .edited_candidate(|world| world.reparent(CHILD, Some(OTHER), ReparentMode::KeepLocal))
        .unwrap();
    assert_eq!(
        ids(SpatialIndex::sample(engine.world(), SpatialDimensions::Xyz)
            .unwrap()
            .radius([-8., 0., 0.], 0., child_filter, 1)
            .unwrap()),
        [CHILD]
    );
    engine = engine
        .edited_candidate(|world| {
            world.despawn(CHILD)?;
            world.spawn(CHILD, entity(None, [-8., 0., 0.], 2))?;
            Ok(())
        })
        .unwrap();
    let replacement = SpatialIndex::sample(engine.world(), SpatialDimensions::Xyz)
        .unwrap()
        .radius([-8., 0., 0.], 0., child_filter, 1)
        .unwrap()
        .remove(0);
    assert_ne!(replacement.owner, original.owner);
}

#[test]
fn composed_offset_rotation_scale_and_dimension_selection() {
    let mut parent = entity(None, [10., 0., 0.], 1);
    parent.components.remove("engine.spatial_anchor@1");
    parent.components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            translation: [10., 0., 0.],
            scale: [2.; 3],
            rotation: glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_2).to_array(),
        }),
    );
    let mut child = entity(Some(ROOT), [1., 0., 50.], 1);
    child.components.insert(
        "engine.spatial_anchor@1".into(),
        json!(SpatialAnchor {
            offset: [1., 0., 0.],
            layers: 1
        }),
    );
    let engine = engine(BTreeMap::from([
        (ROOT.into(), parent),
        (CHILD.into(), child),
    ]));
    let xy = SpatialIndex::sample(engine.world(), SpatialDimensions::Xy).unwrap();
    assert_eq!(
        ids(xy
            .radius([10., 4., -900.], 0.001, SpatialFilter::default(), 1)
            .unwrap()),
        [CHILD]
    );
    let xyz = SpatialIndex::sample(engine.world(), SpatialDimensions::Xyz).unwrap();
    assert!(
        xyz.radius([10., 4., -900.], 0.001, SpatialFilter::default(), 1)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn masks_activation_and_uuid_ties_are_stable() {
    let mut engine = engine(BTreeMap::from([
        (ROOT.into(), entity(None, [-1., 0., 0.], 1)),
        (CHILD.into(), entity(Some(ROOT), [2., 0., 0.], 3)),
        (OTHER.into(), entity(None, [0., 1., 0.], 2)),
    ]));
    let all = SpatialFilter::default();
    let index = SpatialIndex::sample(engine.world(), SpatialDimensions::Xyz).unwrap();
    assert_eq!(
        ids(index.radius([0.; 3], 1., all, 3).unwrap()),
        [ROOT, CHILD, OTHER]
    );
    assert_eq!(
        ids(index.nearest([0.; 3], 1., all, 2).unwrap()),
        [ROOT, CHILD]
    );
    assert_eq!(
        ids(index
            .radius([0.; 3], 1., SpatialFilter { layers: 2, ..all }, 3)
            .unwrap()),
        [CHILD, OTHER]
    );
    drop(index);
    engine = engine
        .edited_candidate(|world| world.set_entity_active(ROOT, false))
        .unwrap();
    let index = SpatialIndex::sample(engine.world(), SpatialDimensions::Xyz).unwrap();
    assert_eq!(ids(index.radius([0.; 3], 1., all, 3).unwrap()), [OTHER]);
    assert_eq!(
        ids(index
            .radius(
                [0.; 3],
                1.,
                SpatialFilter {
                    active_only: false,
                    ..all
                },
                3
            )
            .unwrap()),
        [ROOT, CHILD, OTHER]
    );
    assert!(
        index
            .radius([0.; 3], 1., SpatialFilter { layers: 0, ..all }, 3)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn large_negative_positive_coordinates_and_full_range_query_math() {
    let engine = engine(BTreeMap::from([
        (ROOT.into(), entity(None, [-100_000.; 3], 1)),
        (CHILD.into(), entity(None, [100_000.; 3], 1)),
        (OTHER.into(), entity(None, [0.; 3], 1)),
    ]));
    let index = SpatialIndex::sample(engine.world(), SpatialDimensions::Xyz).unwrap();
    assert_eq!(
        ids(index
            .aabb([-100_000.; 3], [0.; 3], SpatialFilter::default(), 3)
            .unwrap()),
        [ROOT, OTHER]
    );
    assert_eq!(
        ids(index
            .radius([f32::MAX; 3], f32::MAX, SpatialFilter::default(), 3)
            .unwrap()),
        Vec::<String>::new()
    );
    assert_eq!(
        index
            .radius([0.; 3], f32::MAX, SpatialFilter::default(), 3)
            .unwrap()
            .len(),
        3
    );
    let hits = index
        .radius([0.; 3], 200_000., SpatialFilter::default(), 3)
        .unwrap();
    assert_eq!(ids(hits), [OTHER, ROOT, CHILD]);
}

#[test]
fn save_rebuild_matches_and_index_is_not_checkpoint_authority() {
    let engine = engine(BTreeMap::from([(
        ROOT.into(),
        entity(None, [9., -3., 1.], 1),
    )]));
    let checkpoint = engine.checkpoint().unwrap();
    let sampled = SpatialIndex::sample(engine.world(), SpatialDimensions::Xyz).unwrap();
    let expected = sampled
        .nearest([0.; 3], 100., SpatialFilter::default(), 1)
        .unwrap();
    assert_eq!(sampled.scene_id(), engine.world().scene_id());
    assert_eq!(sampled.tick(), engine.tick());
    assert_eq!(checkpoint, engine.checkpoint().unwrap());
    let restored = engine.restored_candidate(checkpoint).unwrap();
    assert_eq!(
        expected,
        SpatialIndex::sample(restored.world(), SpatialDimensions::Xyz)
            .unwrap()
            .nearest([0.; 3], 100., SpatialFilter::default(), 1)
            .unwrap()
    );
}

#[test]
fn bounds_fail_without_truncation_and_nearest_count_is_explicit() {
    let entities = (0..MAX_SPATIAL_RESULTS + 1)
        .map(|i| {
            (
                format!("ad000000-0000-4000-8000-{i:012x}"),
                entity(None, [0.; 3], 1),
            )
        })
        .collect();
    let engine = engine(entities);
    let index = SpatialIndex::sample(engine.world(), SpatialDimensions::Xy).unwrap();
    assert_eq!(index.len(), MAX_SPATIAL_RESULTS + 1);
    assert!(!index.is_empty());
    assert!(
        index
            .radius([0.; 3], 0., SpatialFilter::default(), MAX_SPATIAL_RESULTS)
            .is_err()
    );
    assert!(
        index
            .aabb(
                [0.; 3],
                [0.; 3],
                SpatialFilter::default(),
                MAX_SPATIAL_RESULTS
            )
            .is_err()
    );
    let hits = index
        .nearest([0.; 3], 0., SpatialFilter::default(), MAX_SPATIAL_RESULTS)
        .unwrap();
    assert_eq!(hits.len(), MAX_SPATIAL_RESULTS);
    assert!(
        hits.windows(2)
            .all(|pair| pair[0].owner.entity_id < pair[1].owner.entity_id)
    );
    assert!(
        index
            .radius([0.; 3], 0., SpatialFilter::default(), 0)
            .is_err()
    );
    assert!(
        index
            .nearest(
                [0.; 3],
                0.,
                SpatialFilter::default(),
                MAX_SPATIAL_RESULTS + 1
            )
            .is_err()
    );
}

#[test]
fn invalid_inputs_and_transformed_overflow_reject() {
    let engine = engine(BTreeMap::from([(ROOT.into(), entity(None, [0.; 3], 1))]));
    let index = SpatialIndex::sample(engine.world(), SpatialDimensions::Xyz).unwrap();
    for radius in [-1., f32::INFINITY, f32::NAN] {
        assert!(
            index
                .radius([0.; 3], radius, SpatialFilter::default(), 1)
                .is_err()
        );
    }
    assert!(
        index
            .radius([0., f32::NAN, 0.], 1., SpatialFilter::default(), 1)
            .is_err()
    );
    assert!(
        index
            .aabb([1.; 3], [0.; 3], SpatialFilter::default(), 1)
            .is_err()
    );
    assert!(
        index
            .aabb([0.; 3], [f32::INFINITY; 3], SpatialFilter::default(), 1)
            .is_err()
    );
    engine
        .edited_candidate(|world| {
            world.get_mut::<SpatialAnchor>(ROOT).unwrap().offset = [f32::MAX; 3];
            world.get_mut::<Transform>(ROOT).unwrap().scale = [1000.; 3];
            assert!(SpatialIndex::sample(world, SpatialDimensions::Xyz).is_err());
            world.get_mut::<SpatialAnchor>(ROOT).unwrap().offset = [f32::NAN; 3];
            assert!(SpatialIndex::sample(world, SpatialDimensions::Xyz).is_err());
            world.get_mut::<SpatialAnchor>(ROOT).unwrap().offset = [0.; 3];
            Ok(())
        })
        .unwrap();
}

#[test]
fn empty_index_and_missing_plugin_are_explicit() {
    let engine = engine(BTreeMap::new());
    let index = SpatialIndex::sample(engine.world(), SpatialDimensions::Xy).unwrap();
    assert!(index.is_empty());
    assert!(
        index
            .nearest([0.; 3], 10., SpatialFilter::default(), 1)
            .unwrap()
            .is_empty()
    );
    let engine = EngineBuilder::new()
        .build(
            Scene {
                entities: BTreeMap::new(),
                ..engine_legacy::sample_scene()
            },
            1,
        )
        .unwrap();
    assert!(SpatialIndex::sample(engine.world(), SpatialDimensions::Xyz).is_err());
}

#[test]
fn tree_queries_match_exhaustive_point_reference() {
    let points: Vec<_> = (0..125)
        .map(|i| {
            let id = format!("ad000000-0000-4000-8000-{i:012x}");
            let position = [
                (i % 5 - 2) as f32 * 100.,
                ((i / 5) % 5 - 2) as f32 * 100.,
                (i / 25 - 2) as f32 * 100.,
            ];
            (id, position)
        })
        .collect();
    let engine = engine(
        points
            .iter()
            .map(|(id, p)| (id.clone(), entity(None, *p, 1)))
            .collect(),
    );
    for dimensions in [SpatialDimensions::Xy, SpatialDimensions::Xyz] {
        let index = SpatialIndex::sample(engine.world(), dimensions).unwrap();
        let axes = if dimensions == SpatialDimensions::Xy {
            2
        } else {
            3
        };
        for center in [[0.; 3], [-250., 170., 400.], [155., -91., -133.]] {
            let mut expected: Vec<_> = points
                .iter()
                .filter_map(|(id, p)| {
                    let distance: f64 = (0..axes)
                        .map(|a| (f64::from(p[a]) - f64::from(center[a])).powi(2))
                        .sum();
                    (distance <= 225_f64.powi(2)).then_some((id.clone(), distance))
                })
                .collect();
            expected.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
            assert_eq!(
                ids(index
                    .radius(center, 225., SpatialFilter::default(), 125)
                    .unwrap()),
                expected.iter().map(|p| p.0.clone()).collect::<Vec<_>>()
            );
            assert_eq!(
                ids(index
                    .nearest(center, 225., SpatialFilter::default(), 7)
                    .unwrap()),
                expected
                    .iter()
                    .take(7)
                    .map(|p| p.0.clone())
                    .collect::<Vec<_>>()
            );
            let min = center.map(|v| v - 75.);
            let max = center.map(|v| v + 125.);
            let expected: Vec<_> = points
                .iter()
                .filter(|(_, p)| (0..axes).all(|a| p[a] >= min[a] && p[a] <= max[a]))
                .map(|(id, _)| id.clone())
                .collect();
            assert_eq!(
                ids(index.aabb(min, max, SpatialFilter::default(), 125).unwrap()),
                expected
            );
        }
    }
}
