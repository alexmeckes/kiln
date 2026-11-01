use engine_core::{
    Engine, EngineBuilder, Transform,
    activation::ActivationPlugin,
    change_tracking::ChangeTrackingPlugin,
    spatial::{SpatialDimensions, SpatialFilter},
    spatial_volumes::{
        RetainedSpatialVolumeIndex, SpatialVolume, SpatialVolumeIndex, SpatialVolumePlugin,
        SpatialVolumeQuery, SpatialVolumeRebuildReason, SpatialVolumeShape,
    },
};
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;

const ROOT: &str = "af000000-0000-4000-8000-000000000001";
const CHILD: &str = "af000000-0000-4000-8000-000000000002";
const OTHER: &str = "af000000-0000-4000-8000-000000000003";
fn sphere(radius: f32) -> SpatialVolumeShape {
    SpatialVolumeShape::Sphere { radius }
}
fn cuboid(half_extents: [f32; 3]) -> SpatialVolumeShape {
    SpatialVolumeShape::Box { half_extents }
}
fn entity(position: [f32; 3], shape: SpatialVolumeShape) -> EntityDef {
    EntityDef {
        label: "Volume".into(),
        parent: None,
        components: BTreeMap::from([
            (
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: position,
                    ..Default::default()
                }),
            ),
            (
                "engine.spatial_volume@1".into(),
                json!(SpatialVolume {
                    offset: [0.; 3],
                    shape,
                    layers: 1
                }),
            ),
        ]),
    }
}
fn engine(entities: BTreeMap<String, EntityDef>, capacity: usize) -> Engine {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(SpatialVolumePlugin).unwrap();
    builder.add_plugin(ActivationPlugin).unwrap();
    builder
        .add_plugin(ChangeTrackingPlugin::with_capacity(capacity))
        .unwrap();
    builder
        .build(
            Scene {
                entities,
                ..engine_legacy::sample_scene()
            },
            1,
        )
        .unwrap()
}
fn ids(index: &SpatialVolumeIndex<'_>, q: &SpatialVolumeQuery) -> Vec<String> {
    index
        .overlap(q, SpatialFilter::default(), 512)
        .unwrap()
        .into_iter()
        .map(|h| h.owner.entity_id)
        .collect()
}
#[test]
fn shape_extent_is_distinct_from_center_queries_and_boundaries_are_inclusive() {
    let e = engine(
        BTreeMap::from([
            (ROOT.into(), entity([3., 0., 0.], sphere(2.))),
            (CHILD.into(), entity([0., 3., 0.], cuboid([1., 2., 1.]))),
            (OTHER.into(), entity([3., 3., 0.], sphere(1.))),
        ]),
        4096,
    );
    for dimensions in [SpatialDimensions::Xy, SpatialDimensions::Xyz] {
        let index = SpatialVolumeIndex::sample(e.world(), dimensions).unwrap();
        assert_eq!(
            ids(&index, &SpatialVolumeQuery::sphere([0.; 3], 1.)),
            [ROOT, CHILD]
        );
        assert_eq!(
            ids(
                &index,
                &SpatialVolumeQuery::cuboid([0.; 3], [1.; 3], [0., 0., 0., 1.])
            ),
            [ROOT, CHILD]
        );
        assert_eq!(
            ids(&index, &SpatialVolumeQuery::sphere([5., 0., 0.], 0.)),
            [ROOT]
        );
        assert!(ids(&index, &SpatialVolumeQuery::sphere([5.01, 0., 0.], 0.)).is_empty());
    }
}
#[test]
fn rotated_box_aabb_is_only_broadphase() {
    let mut b = entity([0.; 3], cuboid([3., 0.1, 0.1]));
    b.components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            rotation: glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_4).to_array(),
            ..Default::default()
        }),
    );
    let e = engine(BTreeMap::from([(ROOT.into(), b)]), 4096);
    for dims in [SpatialDimensions::Xy, SpatialDimensions::Xyz] {
        let index = SpatialVolumeIndex::sample(e.world(), dims).unwrap();
        assert!(ids(&index, &SpatialVolumeQuery::sphere([2., -2., 0.], 0.1)).is_empty());
        assert!(
            ids(
                &index,
                &SpatialVolumeQuery::cuboid([2., -2., 0.], [0.1; 3], [0., 0., 0., 1.])
            )
            .is_empty()
        );
        assert_eq!(
            ids(&index, &SpatialVolumeQuery::sphere([2., 2., 0.], 0.1)),
            [ROOT]
        );
        assert_eq!(
            ids(
                &index,
                &SpatialVolumeQuery::cuboid([2., 2., 0.], [0.1; 3], [0., 0., 0., 1.])
            ),
            [ROOT]
        );
    }
}
#[test]
fn affine_box_preserves_composed_shear_and_sphere_rejects_it() {
    let mut parent = entity([0.; 3], sphere(1.));
    parent.components.remove("engine.spatial_volume@1");
    parent.components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            scale: [2., 1., 1.],
            ..Default::default()
        }),
    );
    let mut child = entity([0.; 3], cuboid([1.; 3]));
    child.parent = Some(ROOT.into());
    child.components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            rotation: glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_4).to_array(),
            ..Default::default()
        }),
    );
    let e = engine(
        BTreeMap::from([(ROOT.into(), parent), (CHILD.into(), child)]),
        4096,
    );
    let index = SpatialVolumeIndex::sample(e.world(), SpatialDimensions::Xyz).unwrap();
    assert_eq!(
        ids(&index, &SpatialVolumeQuery::sphere([2., 0., 0.], 0.)),
        [CHILD]
    );
    assert!(ids(&index, &SpatialVolumeQuery::sphere([2., 1., 0.], 0.)).is_empty());
    assert!(
        ids(
            &index,
            &SpatialVolumeQuery::cuboid([2., 1., 0.], [0.01; 3], [0., 0., 0., 1.])
        )
        .is_empty()
    );
    let e = e
        .edited_candidate(|w| {
            w.get_mut::<SpatialVolume>(CHILD).unwrap().shape = sphere(1.);
            Ok(())
        })
        .unwrap();
    assert!(SpatialVolumeIndex::sample(e.world(), SpatialDimensions::Xyz).is_err());
}
#[test]
fn xy_ignores_z_but_rejects_tilt_and_xyz_uses_height() {
    let e = engine(
        BTreeMap::from([(ROOT.into(), entity([0., 0., 100.], sphere(1.)))]),
        4096,
    );
    assert_eq!(
        ids(
            &SpatialVolumeIndex::sample(e.world(), SpatialDimensions::Xy).unwrap(),
            &SpatialVolumeQuery::sphere([0.; 3], 0.)
        ),
        [ROOT]
    );
    assert!(
        ids(
            &SpatialVolumeIndex::sample(e.world(), SpatialDimensions::Xyz).unwrap(),
            &SpatialVolumeQuery::sphere([0.; 3], 0.)
        )
        .is_empty()
    );
    let e = e
        .edited_candidate(|w| {
            w.get_mut::<Transform>(ROOT).unwrap().rotation =
                glam::Quat::from_rotation_x(0.5).to_array();
            Ok(())
        })
        .unwrap();
    assert!(SpatialVolumeIndex::sample(e.world(), SpatialDimensions::Xy).is_err());
    assert!(SpatialVolumeIndex::sample(e.world(), SpatialDimensions::Xyz).is_ok());
}
#[test]
fn masks_inherited_activation_and_uuid_order() {
    let mut child = entity([0.; 3], sphere(1.));
    child.parent = Some(ROOT.into());
    let e = engine(
        BTreeMap::from([
            (ROOT.into(), entity([0.; 3], sphere(1.))),
            (CHILD.into(), child),
            (OTHER.into(), entity([0.; 3], sphere(1.))),
        ]),
        4096,
    )
    .edited_candidate(|w| {
        w.set_entity_active(ROOT, false)?;
        w.get_mut::<SpatialVolume>(OTHER).unwrap().layers = 2;
        Ok(())
    })
    .unwrap();
    let index = SpatialVolumeIndex::sample(e.world(), SpatialDimensions::Xyz).unwrap();
    let q = SpatialVolumeQuery::sphere([0.; 3], 0.);
    assert_eq!(ids(&index, &q), [OTHER]);
    let all = SpatialFilter {
        layers: 3,
        active_only: false,
    };
    assert_eq!(
        index
            .overlap(&q, all, 3)
            .unwrap()
            .into_iter()
            .map(|h| h.owner.entity_id)
            .collect::<Vec<_>>(),
        [ROOT, CHILD, OTHER]
    );
    assert_eq!(
        index
            .overlap(&q, SpatialFilter { layers: 1, ..all }, 3)
            .unwrap()
            .len(),
        2
    );
    assert!(
        index
            .overlap(&q, SpatialFilter { layers: 0, ..all }, 3)
            .unwrap()
            .is_empty()
    );
}
#[test]
fn result_capacity_rejects_instead_of_truncating_and_queries_validate() {
    let e = engine(
        BTreeMap::from([
            (ROOT.into(), entity([0.; 3], sphere(1.))),
            (CHILD.into(), entity([0.; 3], sphere(1.))),
        ]),
        4096,
    );
    let index = SpatialVolumeIndex::sample(e.world(), SpatialDimensions::Xyz).unwrap();
    let q = SpatialVolumeQuery::sphere([0.; 3], 1.);
    assert!(index.overlap(&q, SpatialFilter::default(), 1).is_err());
    assert!(index.overlap(&q, SpatialFilter::default(), 0).is_err());
    assert!(index.overlap(&q, SpatialFilter::default(), 513).is_err());
    for q in [
        SpatialVolumeQuery::sphere([f32::NAN, 0., 0.], 1.),
        SpatialVolumeQuery::sphere([0.; 3], -1.),
        SpatialVolumeQuery::sphere([0.; 3], f32::INFINITY),
        SpatialVolumeQuery::cuboid([0.; 3], [0.; 3], [0., 0., 0., 1.]),
        SpatialVolumeQuery::cuboid([0.; 3], [1.; 3], [0.; 4]),
    ] {
        assert!(index.overlap(&q, SpatialFilter::default(), 512).is_err());
    }
}
#[test]
fn large_finite_coordinates_and_extents_do_not_alias_or_overflow() {
    let e = engine(
        BTreeMap::from([
            (ROOT.into(), entity([0.; 3], sphere(1.))),
            (CHILD.into(), entity([0.; 3], cuboid([1.; 3]))),
        ]),
        4096,
    );
    e.edited_candidate(|w| {
        let negative = w.get_mut::<SpatialVolume>(ROOT).unwrap();
        negative.offset = [-f32::MAX, 0., 0.];
        negative.shape = sphere(f32::MAX);
        let positive = w.get_mut::<SpatialVolume>(CHILD).unwrap();
        positive.offset = [f32::MAX, 0., 0.];
        positive.shape = cuboid([f32::MAX; 3]);
        let index = SpatialVolumeIndex::sample(w, SpatialDimensions::Xyz)?;
        assert_eq!(
            ids(&index, &SpatialVolumeQuery::sphere([0.; 3], 0.)),
            [ROOT, CHILD]
        );
        assert_eq!(
            ids(&index, &SpatialVolumeQuery::sphere([-f32::MAX, 0., 0.], 0.)),
            [ROOT]
        );
        assert_eq!(
            ids(&index, &SpatialVolumeQuery::sphere([f32::MAX, 0., 0.], 0.)),
            [CHILD]
        );
        drop(index);
        let negative = w.get_mut::<SpatialVolume>(ROOT).unwrap();
        negative.offset = [0.; 3];
        negative.shape = sphere(1.);
        let positive = w.get_mut::<SpatialVolume>(CHILD).unwrap();
        positive.offset = [0.; 3];
        positive.shape = cuboid([1.; 3]);
        Ok(())
    })
    .unwrap();
}
#[test]
fn invalid_authored_shape_and_nonuniform_spheres_fail_admission_or_sample() {
    for shape in [sphere(-1.), cuboid([0., 1., 1.])] {
        let mut b = EngineBuilder::new();
        b.add_plugin(SpatialVolumePlugin).unwrap();
        assert!(
            b.build(
                Scene {
                    entities: BTreeMap::from([(ROOT.into(), entity([0.; 3], shape))]),
                    ..engine_legacy::sample_scene()
                },
                1
            )
            .is_err()
        );
    }
    let e = engine(
        BTreeMap::from([(ROOT.into(), entity([0.; 3], sphere(1.)))]),
        4096,
    )
    .edited_candidate(|w| {
        w.get_mut::<Transform>(ROOT).unwrap().scale = [2., 1., 1.];
        Ok(())
    })
    .unwrap();
    assert!(SpatialVolumeIndex::sample(e.world(), SpatialDimensions::Xyz).is_err());
}
#[test]
fn retained_sparse_updates_activation_and_atomic_retry() {
    let e = engine(
        BTreeMap::from([
            (ROOT.into(), entity([0.; 3], sphere(1.))),
            (CHILD.into(), entity([10., 0., 0.], cuboid([1.; 3]))),
        ]),
        4096,
    );
    e.edited_candidate(|w| {
        let mut cache = RetainedSpatialVolumeIndex::new(SpatialDimensions::Xyz);
        assert_eq!(cache.sample(w)?.refresh_stats().volumes_recomputed, 2);
        assert_eq!(cache.sample(w)?.refresh_stats().volumes_recomputed, 0);
        w.get_mut::<Transform>(ROOT).unwrap().translation = [8., 0., 0.];
        let stats = cache.sample(w)?.refresh_stats();
        assert_eq!(stats.volumes_recomputed, 1);
        assert!(!stats.tree_rebuilt);
        w.set_entity_active(ROOT, false)?;
        let stats = cache.sample(w)?.refresh_stats();
        assert_eq!(stats.volumes_recomputed, 0);
        assert_eq!(stats.activations_refreshed, 1);
        w.get_mut::<SpatialVolume>(ROOT).unwrap().shape = sphere(-1.);
        assert!(cache.sample(w).is_err());
        w.get_mut::<SpatialVolume>(ROOT).unwrap().shape = sphere(2.);
        let q = SpatialVolumeQuery::sphere([10., 0., 0.], 1.);
        assert_eq!(
            cache.sample(w)?.overlap(&q, SpatialFilter::default(), 2)?,
            SpatialVolumeIndex::sample(w, SpatialDimensions::Xyz)?.overlap(
                &q,
                SpatialFilter::default(),
                2
            )?
        );
        Ok(())
    })
    .unwrap();
}
#[test]
fn retained_membership_lifetimes_restore_and_overflow_rebuilds() {
    let mut e = engine(
        BTreeMap::from([(ROOT.into(), entity([0.; 3], sphere(1.)))]),
        8,
    );
    let mut cache = RetainedSpatialVolumeIndex::new(SpatialDimensions::Xyz);
    let q = SpatialVolumeQuery::sphere([0.; 3], 1.);
    let old = cache
        .sample(e.world())
        .unwrap()
        .overlap(&q, SpatialFilter::default(), 1)
        .unwrap()[0]
        .clone();
    e = e
        .edited_candidate(|w| {
            w.despawn(ROOT)?;
            w.spawn(ROOT, entity([0.; 3], sphere(1.)))?;
            Ok(())
        })
        .unwrap();
    let index = cache.sample(e.world()).unwrap();
    assert_eq!(
        index.refresh_stats().full_rebuild,
        Some(SpatialVolumeRebuildReason::SourceChanged)
    );
    let new = index
        .overlap(&q, SpatialFilter::default(), 1)
        .unwrap()
        .remove(0);
    assert_ne!(new.owner, old.owner);
    drop(index);
    let saved = e.checkpoint().unwrap();
    let restored = e.restored_candidate(saved).unwrap();
    assert_eq!(
        cache
            .sample(restored.world())
            .unwrap()
            .refresh_stats()
            .full_rebuild,
        Some(SpatialVolumeRebuildReason::SourceChanged)
    );
    e.edited_candidate(|w| {
        let mut cache = RetainedSpatialVolumeIndex::new(SpatialDimensions::Xyz);
        cache.sample(w)?;
        for i in 0..32 {
            w.get_mut::<Transform>(ROOT).unwrap().translation[0] = i as f32;
        }
        assert_eq!(
            cache.sample(w)?.refresh_stats().full_rebuild,
            Some(SpatialVolumeRebuildReason::JournalOverflow)
        );
        w.remove_component::<SpatialVolume>(ROOT)?;
        assert!(cache.sample(w)?.is_empty());
        Ok(())
    })
    .unwrap();
}
#[test]
fn sphere_and_axis_box_results_match_independent_brute_force_reference() {
    let mut entities = BTreeMap::new();
    let mut authored = Vec::new();
    for i in 0..80 {
        let id = format!("af000000-0000-4000-8000-{:012x}", i + 1);
        let position = [
            ((i * 17) % 31) as f32 - 15.,
            ((i * 11) % 29) as f32 - 14.,
            ((i * 7) % 13) as f32 - 6.,
        ];
        let shape = if i % 2 == 0 {
            sphere(0.5 + (i % 5) as f32)
        } else {
            cuboid([1., 2., 3.])
        };
        entities.insert(id.clone(), entity(position, shape.clone()));
        authored.push((id, position, shape));
    }
    let e = engine(entities, 4096);
    for dimensions in [SpatialDimensions::Xy, SpatialDimensions::Xyz] {
        let n = if dimensions == SpatialDimensions::Xy {
            2
        } else {
            3
        };
        let index = SpatialVolumeIndex::sample(e.world(), dimensions).unwrap();
        for j in 0..30 {
            let center = [j as f32 - 15., (j % 11) as f32 - 5., (j % 7) as f32 - 3.];
            let radius = 2.;
            let expected: Vec<_> = authored
                .iter()
                .filter(|(_, p, s)| match s {
                    SpatialVolumeShape::Sphere { radius: r } => {
                        (0..n)
                            .map(|i| f64::from(p[i] - center[i]).powi(2))
                            .sum::<f64>()
                            <= f64::from(radius + r).powi(2)
                    }
                    SpatialVolumeShape::Box { half_extents: h } => {
                        (0..n)
                            .map(|i| f64::from((p[i] - center[i]).abs() - h[i]).max(0.).powi(2))
                            .sum::<f64>()
                            <= f64::from(radius).powi(2)
                    }
                })
                .map(|(id, _, _)| id.clone())
                .collect();
            assert_eq!(
                ids(&index, &SpatialVolumeQuery::sphere(center, radius)),
                expected
            );
        }
    }
}

#[test]
fn shared_hierarchy_offset_scale_and_parent_movement_refresh() {
    let mut parent = entity([10., 0., 0.], sphere(1.));
    parent.components.remove("engine.spatial_volume@1");
    parent.components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            translation: [10., 0., 0.],
            scale: [2.; 3],
            ..Default::default()
        }),
    );
    let mut child = entity([1., 0., 0.], cuboid([1.; 3]));
    child.parent = Some(ROOT.into());
    child.components.insert(
        "engine.spatial_volume@1".into(),
        json!(SpatialVolume {
            offset: [1., 0., 0.],
            shape: cuboid([1.; 3]),
            layers: 1
        }),
    );
    let e = engine(
        BTreeMap::from([(ROOT.into(), parent), (CHILD.into(), child)]),
        4096,
    );
    e.edited_candidate(|world| {
        let mut cache = RetainedSpatialVolumeIndex::new(SpatialDimensions::Xyz);
        assert_eq!(
            ids(
                &cache.sample(world)?,
                &SpatialVolumeQuery::sphere([12., 0., 0.], 0.)
            ),
            [CHILD]
        );
        world.get_mut::<Transform>(ROOT).unwrap().translation = [20., 0., 0.];
        let index = cache.sample(world)?;
        assert_eq!(index.refresh_stats().volumes_recomputed, 1);
        assert_eq!(
            ids(&index, &SpatialVolumeQuery::sphere([22., 0., 0.], 0.)),
            [CHILD]
        );
        assert!(ids(&index, &SpatialVolumeQuery::sphere([12., 0., 0.], 0.)).is_empty());
        Ok(())
    })
    .unwrap();
}

#[test]
fn retained_reset_and_missing_opt_in_are_explicit() {
    let e = engine(
        BTreeMap::from([(ROOT.into(), entity([0.; 3], sphere(1.)))]),
        4096,
    );
    let before = e.checkpoint().unwrap();
    let index = SpatialVolumeIndex::sample(e.world(), SpatialDimensions::Xyz).unwrap();
    assert_eq!(before, e.checkpoint().unwrap());
    drop(index);
    e.edited_candidate(|w| {
        let mut cache = RetainedSpatialVolumeIndex::new(SpatialDimensions::Xyz);
        cache.sample(w)?;
        w.mark_presentation_discontinuity();
        assert_eq!(
            cache.sample(w)?.refresh_stats().full_rebuild,
            Some(SpatialVolumeRebuildReason::Reset)
        );
        Ok(())
    })
    .unwrap();
    let mut b = EngineBuilder::new();
    b.add_plugin(SpatialVolumePlugin).unwrap();
    let e = b
        .build(
            Scene {
                entities: BTreeMap::new(),
                ..engine_legacy::sample_scene()
            },
            1,
        )
        .unwrap();
    assert!(
        SpatialVolumeIndex::sample(e.world(), SpatialDimensions::Xyz)
            .unwrap()
            .is_empty()
    );
    assert!(
        RetainedSpatialVolumeIndex::new(SpatialDimensions::Xyz)
            .sample(e.world())
            .is_err()
    );
    let e = EngineBuilder::new()
        .build(
            Scene {
                entities: BTreeMap::new(),
                ..engine_legacy::sample_scene()
            },
            1,
        )
        .unwrap();
    assert!(SpatialVolumeIndex::sample(e.world(), SpatialDimensions::Xyz).is_err());
}

#[test]
fn transformed_overflow_and_singular_basis_fail_without_stale_view() {
    let e = engine(
        BTreeMap::from([(ROOT.into(), entity([0.; 3], cuboid([1.; 3])))]),
        4096,
    );
    e.edited_candidate(|w| {
        let mut cache = RetainedSpatialVolumeIndex::new(SpatialDimensions::Xyz);
        cache.sample(w)?;
        w.get_mut::<Transform>(ROOT).unwrap().scale = [0., 1., 1.];
        assert!(cache.sample(w).is_err());
        w.get_mut::<Transform>(ROOT).unwrap().scale = [f32::MAX; 3];
        w.get_mut::<SpatialVolume>(ROOT).unwrap().offset = [f32::MAX; 3];
        assert!(cache.sample(w).is_err());
        w.get_mut::<SpatialVolume>(ROOT).unwrap().offset = [0.; 3];
        assert_eq!(cache.sample(w)?.len(), 1);
        w.get_mut::<Transform>(ROOT).unwrap().scale = [1.; 3];
        cache.sample(w)?;
        Ok(())
    })
    .unwrap();
}

#[test]
fn xyz_edge_cross_separating_axes_do_not_report_bounding_box_overlap() {
    let mut b = entity([0.; 3], cuboid([4., 0.05, 0.05]));
    b.components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            rotation: glam::Quat::from_rotation_y(std::f32::consts::FRAC_PI_4).to_array(),
            ..Default::default()
        }),
    );
    let e = engine(BTreeMap::from([(ROOT.into(), b)]), 4096);
    let index = SpatialVolumeIndex::sample(e.world(), SpatialDimensions::Xyz).unwrap();
    assert!(
        ids(
            &index,
            &SpatialVolumeQuery::cuboid([2., 0., 2.], [0.1; 3], [0., 0., 0., 1.])
        )
        .is_empty()
    );
    assert_eq!(
        ids(&index, &SpatialVolumeQuery::sphere([2., 0., -2.], 0.1)),
        [ROOT]
    );
}

#[test]
fn rotated_corner_tangency_and_zero_radius_interior_are_exact() {
    let mut b = entity([0.; 3], cuboid([1.; 3]));
    b.components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            rotation: [0., 0., 1., 0.],
            ..Default::default()
        }),
    );
    let e = engine(BTreeMap::from([(ROOT.into(), b)]), 4096);
    for dimensions in [SpatialDimensions::Xy, SpatialDimensions::Xyz] {
        let index = SpatialVolumeIndex::sample(e.world(), dimensions).unwrap();
        assert_eq!(
            ids(&index, &SpatialVolumeQuery::sphere([-4., -5., 0.], 5.)),
            [ROOT]
        );
        assert!(ids(&index, &SpatialVolumeQuery::sphere([-4., -5.01, 0.], 5.)).is_empty());
        assert_eq!(
            ids(
                &index,
                &SpatialVolumeQuery::sphere([0.123, -0.456, 0.234], 0.)
            ),
            [ROOT]
        );
    }
    let mut parent = entity([0.; 3], sphere(1.));
    parent.components.remove("engine.spatial_volume@1");
    parent.components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            scale: [2., 1., 1.],
            ..Default::default()
        }),
    );
    let mut child = entity([0.; 3], cuboid([1.; 3]));
    child.parent = Some(ROOT.into());
    child.components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            rotation: [0., 0., 0.6, 0.8],
            ..Default::default()
        }),
    );
    let e = engine(
        BTreeMap::from([(ROOT.into(), parent), (CHILD.into(), child)]),
        4096,
    );
    let tangent = e
        .world()
        .world_matrix(CHILD)
        .unwrap()
        .x_axis
        .truncate()
        .to_array();
    for dimensions in [SpatialDimensions::Xy, SpatialDimensions::Xyz] {
        let index = SpatialVolumeIndex::sample(e.world(), dimensions).unwrap();
        assert_eq!(
            ids(
                &index,
                &SpatialVolumeQuery::sphere([0.123, -0.456, 0.234], 0.)
            ),
            [CHILD]
        );
        assert_eq!(
            ids(&index, &SpatialVolumeQuery::sphere(tangent, 0.)),
            [CHILD]
        );
    }
}

#[test]
fn nearly_parallel_affine_axes_reject_explicitly_before_closest_feature_queries() {
    let mut parent = entity([0.; 3], sphere(1.));
    parent.components.remove("engine.spatial_volume@1");
    parent.components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            scale: [1000., 0.001, 1.],
            ..Default::default()
        }),
    );
    let mut child = entity([0.; 3], cuboid([1.; 3]));
    child.parent = Some(ROOT.into());
    child.components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            rotation: glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_4).to_array(),
            ..Default::default()
        }),
    );
    let e = engine(
        BTreeMap::from([(ROOT.into(), parent), (CHILD.into(), child)]),
        4096,
    );
    for dimensions in [SpatialDimensions::Xy, SpatialDimensions::Xyz] {
        let error = match SpatialVolumeIndex::sample(e.world(), dimensions) {
            Ok(_) => panic!("ill-conditioned box was admitted"),
            Err(error) => error,
        };
        assert!(error.contains("ill-conditioned"), "{error}");
    }
}
