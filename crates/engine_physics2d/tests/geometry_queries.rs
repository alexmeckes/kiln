#[path = "../examples/support/geometry_queries.rs"]
mod fixture;

use engine_core::{InputState, SystemDescriptor, Transform};
use engine_physics2d::*;
use fixture::*;
use serde_json::json;

#[test]
fn polygons_compounds_queries_and_complete_checkpoint_continuation() {
    run_conformance().unwrap();
}

#[test]
fn legacy_primitive_json_keeps_its_existing_fields() {
    let source = json!({"shape":"box","sensor":false,"friction":0.6f32,
        "restitution":0.0,"memberships":4294967295u32,"filter":4294967295u32});
    let decoded: Collider2d = serde_json::from_value(source.clone()).unwrap();
    assert!(decoded.vertices.is_empty() && decoded.parts.is_empty());
    assert_eq!(serde_json::to_value(decoded).unwrap(), source);
}

#[test]
fn invalid_polygons_are_rejected_without_reordering_or_convex_hull_repair() {
    let invalid = [
        vec![[0., 0.], [1., 0.]],
        vec![[0., 0.], [0., 1.], [1., 0.]], // clockwise
        vec![[0., 0.], [1., 0.], [1., 0.], [0., 1.]],
        vec![[0., 0.], [1., 0.], [2., 0.], [0., 1.]],
        vec![[0., 0.], [2., 0.], [0.5, 0.5], [0., 2.]], // concave
        vec![[0., 0.], [2., 2.], [0., 2.], [2., 0.]],   // self-crossing
        vec![[0., 0.], [0.0001, 0.], [0., 1.]],
        vec![[0., 0.], [1001., 0.], [0., 1.]],
        vec![[0., 0.]; MAX_POLYGON_VERTICES2D + 1],
    ];
    for vertices in invalid {
        let mut source = scene();
        source
            .entities
            .get_mut(POLYGON)
            .unwrap()
            .components
            .get_mut(COLLIDER2D)
            .unwrap()["vertices"] = json!(vertices);
        assert!(
            builder().unwrap().build(source, 29).is_err(),
            "{vertices:?}"
        );
    }
}

#[test]
fn payload_ownership_compound_bounds_and_scaled_polygon_edges_are_validated() {
    for mutation in [
        "primitive_payload",
        "polygon_parts",
        "compound_empty",
        "too_many_parts",
        "nonuniform_compound",
        "part_rotation",
        "part_size",
        "part_extent",
        "scaled_edges",
    ] {
        let mut source = scene();
        match mutation {
            "primitive_payload" => {
                source
                    .entities
                    .get_mut(POLYGON)
                    .unwrap()
                    .components
                    .get_mut(COLLIDER2D)
                    .unwrap()["shape"] = json!("box")
            }
            "polygon_parts" => {
                source
                    .entities
                    .get_mut(POLYGON)
                    .unwrap()
                    .components
                    .get_mut(COLLIDER2D)
                    .unwrap()["parts"] = json!(fork().parts)
            }
            "compound_empty" => {
                source
                    .entities
                    .get_mut(COMPOUND)
                    .unwrap()
                    .components
                    .get_mut(COLLIDER2D)
                    .unwrap()["parts"] = json!([])
            }
            "too_many_parts" => {
                source
                    .entities
                    .get_mut(COMPOUND)
                    .unwrap()
                    .components
                    .get_mut(COLLIDER2D)
                    .unwrap()["parts"] =
                    json!(vec![fork().parts[0].clone(); MAX_COLLIDER_PARTS2D + 1])
            }
            "nonuniform_compound" => {
                source
                    .entities
                    .get_mut(COMPOUND)
                    .unwrap()
                    .components
                    .get_mut("engine.transform3d@1")
                    .unwrap()["scale"] = json!([1., 2., 1.])
            }
            "part_rotation" => {
                source
                    .entities
                    .get_mut(COMPOUND)
                    .unwrap()
                    .components
                    .get_mut(COLLIDER2D)
                    .unwrap()["parts"][0]["rotation"] = json!(7.)
            }
            "part_size" => {
                source
                    .entities
                    .get_mut(COMPOUND)
                    .unwrap()
                    .components
                    .get_mut(COLLIDER2D)
                    .unwrap()["parts"][0]["shape"]["size"] = json!([0., 1.])
            }
            "part_extent" => {
                source
                    .entities
                    .get_mut(COMPOUND)
                    .unwrap()
                    .components
                    .get_mut(COLLIDER2D)
                    .unwrap()["parts"][0]["translation"] = json!([1000., 0.])
            }
            _ => {
                source
                    .entities
                    .get_mut(POLYGON)
                    .unwrap()
                    .components
                    .get_mut(COLLIDER2D)
                    .unwrap()["vertices"] = json!([[0., 0.], [0.1, 0.], [0., 0.1]]);
                source
                    .entities
                    .get_mut(POLYGON)
                    .unwrap()
                    .components
                    .get_mut("engine.transform3d@1")
                    .unwrap()["scale"] = json!([0.001, 0.001, 1.]);
            }
        }
        assert!(builder().unwrap().build(source, 29).is_err(), "{mutation}");
    }
}

fn overlapping_source() -> engine_model::Scene {
    let mut source = scene();
    source.entities.clear();
    for (id, memberships, filter, sensor) in [
        (FLOOR, 1, 2, false),
        (RAMP, 2, 1, false),
        (POLYGON, 1, 2, true),
    ] {
        source.entities.insert(
            id.into(),
            entity(
                [0.; 3],
                Collider2d {
                    memberships,
                    filter,
                    sensor,
                    ..Default::default()
                },
                BodyKind2d::Fixed,
            ),
        );
    }
    source
}

#[test]
fn shape_casts_use_world_witnesses_filters_and_stable_uuid_ties_without_writes() {
    let run = builder().unwrap().build(overlapping_source(), 29).unwrap();
    let before = run.checkpoint().unwrap();
    let mut query = ShapeCastQuery2d {
        query: ShapeQuery2d {
            shape: ConvexShape2d::Circle { diameter: 0.5 },
            position: [0., 2.],
            ..Default::default()
        },
        direction: [0., -4.],
        max_distance: 4.,
    };
    let hit = shape_cast(run.world(), &query).unwrap().unwrap();
    assert_eq!(hit.entity_id, FLOOR);
    assert_eq!(hit.distance, 1.25);
    // Parry support-map witnesses may move slightly along the contact face.
    // Assert the physical face here; conformance compares full witness bits.
    for point in [hit.point, hit.query_point] {
        assert!(point[0].abs() < 0.0001, "{point:?}");
        assert!((point[1] - 0.5).abs() < 0.0001, "{point:?}");
    }
    assert_eq!(hit.normal, [0., 1.]);
    assert!(!hit.started_overlapping);
    query.query.filter.excluded_entities.push(FLOOR.into());
    assert_eq!(
        shape_cast(run.world(), &query).unwrap().unwrap().entity_id,
        RAMP
    );
    query.query.filter.memberships = 2;
    query.query.filter.filter = 1;
    assert!(shape_cast(run.world(), &query).unwrap().is_none());
    query.query.filter.include_sensors = true;
    assert_eq!(
        shape_cast(run.world(), &query).unwrap().unwrap().entity_id,
        POLYGON
    );
    query.query.filter.memberships = 0;
    assert!(shape_cast(run.world(), &query).unwrap().is_none());
    assert_eq!(run.checkpoint().unwrap(), before);
}

#[test]
fn initial_overlap_returns_zero_even_when_moving_out_or_casting_zero_distance() {
    let run = builder().unwrap().build(overlapping_source(), 29).unwrap();
    for max_distance in [0., 5.] {
        let query = ShapeCastQuery2d {
            query: ShapeQuery2d {
                shape: ConvexShape2d::Circle { diameter: 0.5 },
                position: [0.4, 0.],
                ..Default::default()
            },
            direction: [1., 0.],
            max_distance,
        };
        let hit = shape_cast(run.world(), &query).unwrap().unwrap();
        assert_eq!(hit.entity_id, FLOOR);
        assert_eq!(hit.distance, 0.);
        assert!(hit.started_overlapping);
        assert!(
            hit.point
                .iter()
                .chain(hit.query_point.iter())
                .chain(hit.normal.iter())
                .all(|v| v.is_finite())
        );
    }
}

#[test]
fn overlaps_report_sorted_bodies_and_explicit_truncation_with_mutual_filters() {
    let run = builder().unwrap().build(overlapping_source(), 29).unwrap();
    let before = run.checkpoint().unwrap();
    let mut query = OverlapQuery2d {
        limit: 1,
        ..Default::default()
    };
    let result = overlap(run.world(), &query).unwrap();
    assert_eq!(result.entity_ids, [FLOOR]);
    assert_eq!(result.total_matches, 2);
    assert!(result.truncated);
    query.limit = 10;
    query.query.filter.include_sensors = true;
    let result = overlap(run.world(), &query).unwrap();
    assert_eq!(result.entity_ids, [FLOOR, RAMP, POLYGON]);
    assert!(!result.truncated);
    query.query.filter.memberships = 2;
    query.query.filter.filter = 1;
    query.query.filter.excluded_entities = vec![FLOOR.into()];
    assert_eq!(overlap(run.world(), &query).unwrap().entity_ids, [POLYGON]);
    assert_eq!(run.checkpoint().unwrap(), before);
}

#[test]
fn invalid_shape_queries_fail_before_inspecting_or_mutating_geometry() {
    let run = builder().unwrap().build(scene(), 29).unwrap();
    let before = run.checkpoint().unwrap();
    for mutation in [
        "zero_direction",
        "infinite_direction",
        "distance",
        "position",
        "rotation",
        "excluded_unknown",
        "excluded_count",
        "circle_size",
        "capsule_size",
        "polygon",
    ] {
        let mut query = ShapeCastQuery2d::default();
        match mutation {
            "zero_direction" => query.direction = [0.; 2],
            "infinite_direction" => query.direction = [f32::MAX, 0.],
            "distance" => query.max_distance = f32::NAN,
            "position" => query.query.position[0] = 100001.,
            "rotation" => query.query.rotation = 7.,
            "excluded_unknown" => query.query.filter.excluded_entities.push("unknown".into()),
            "excluded_count" => query.query.filter.excluded_entities = vec![FLOOR.into(); 65],
            "circle_size" => query.query.shape = ConvexShape2d::Circle { diameter: -1. },
            "capsule_size" => query.query.shape = ConvexShape2d::Capsule { size: [2., 1.] },
            _ => query.query.shape = ConvexShape2d::Polygon { vertices: vec![] },
        }
        assert!(shape_cast(run.world(), &query).is_err(), "{mutation}");
    }
    for limit in [0, 257] {
        assert!(
            overlap(
                run.world(),
                &OverlapQuery2d {
                    limit,
                    ..Default::default()
                }
            )
            .is_err()
        );
    }
    assert_eq!(run.checkpoint().unwrap(), before);
}

#[test]
fn live_geometry_edits_rebuild_before_step_and_restore_exactly() {
    let build = || {
        let mut builder = builder().unwrap();
        builder
            .add_system(
                SystemDescriptor::new("test.geometry_edit").before("physics2d.step"),
                |world, context| {
                    if context.tick == 12 {
                        let mut collider = world.get::<Collider2d>(COMPOUND).unwrap().clone();
                        collider.parts[0].rotation = 0.2;
                        collider.parts[1].shape = ConvexShape2d::Circle { diameter: 1.2 };
                        world.insert(COMPOUND, collider)?;
                        let mut collider = world.get::<Collider2d>(POLYGON).unwrap().clone();
                        collider.vertices[2] = [0.4, 0.7];
                        world.insert(POLYGON, collider)?;
                    }
                    Ok(())
                },
            )
            .unwrap();
        builder
    };
    let mut run = build().build(scene(), 29).unwrap();
    run.advance(20, InputState::default()).unwrap();
    let mut resumed = build()
        .restore_checkpoint(scene(), run.checkpoint().unwrap())
        .unwrap();
    for _ in 0..45 {
        run.step(InputState::default()).unwrap();
        resumed.step(InputState::default()).unwrap();
        assert_eq!(run.checkpoint().unwrap(), resumed.checkpoint().unwrap());
    }
    assert_eq!(
        run.world().get::<Transform>(POLYGON).unwrap().translation[2],
        2.
    );
}

#[test]
fn compound_primitive_parts_and_polygons_follow_scaled_rotated_anchors() {
    let mut source = scene();
    source.entities.clear();
    let mut anchor = entity([3., 2., 6.], Collider2d::default(), BodyKind2d::Fixed);
    anchor.components.remove(RIGID_BODY2D);
    anchor.components.remove(COLLIDER2D);
    anchor.components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            translation: [3., 2., 6.],
            scale: [2., 2., 1.],
            rotation: glam::Quat::from_rotation_z(0.4).to_array(),
        }),
    );
    source.entities.insert(FLOOR.into(), anchor);
    let mut compound = entity(
        [0., 0., 1.],
        Collider2d {
            shape: ColliderShape2d::Compound,
            parts: [
                ConvexShape2d::Box { size: [1., 1.] },
                ConvexShape2d::Circle { diameter: 1. },
                ConvexShape2d::Capsule { size: [0.5, 1.] },
                ConvexShape2d::Polygon {
                    vertices: square().vertices,
                },
            ]
            .into_iter()
            .enumerate()
            .map(|(index, shape)| ColliderPart2d {
                shape,
                translation: [-3. + index as f32 * 2., 0.],
                rotation: 0.2,
            })
            .collect(),
            ..Default::default()
        },
        BodyKind2d::Fixed,
    );
    compound.parent = Some(FLOOR.into());
    source.entities.insert(COMPOUND.into(), compound);
    let mut polygon = entity([0., 4., 3.], square(), BodyKind2d::Fixed);
    polygon.parent = Some(FLOOR.into());
    polygon.components.get_mut("engine.transform3d@1").unwrap()["scale"] = json!([2., 1., 1.]);
    source.entities.insert(POLYGON.into(), polygon);
    let run = builder().unwrap().build(source.clone(), 29).unwrap();
    for (id, centers) in [(COMPOUND, vec![-3., -1., 1., 3.]), (POLYGON, vec![0.])] {
        let frame = run.world().world_matrix(id).unwrap();
        for x in centers {
            let point = frame.transform_point3(glam::Vec3::new(x, 0., 0.));
            let result = overlap(
                run.world(),
                &OverlapQuery2d {
                    query: ShapeQuery2d {
                        shape: ConvexShape2d::Circle { diameter: 0.1 },
                        position: [point.x, point.y],
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(result.entity_ids, [id]);
        }
    }
    let restored = builder()
        .unwrap()
        .restore_checkpoint(source, run.checkpoint().unwrap())
        .unwrap();
    assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
}

#[test]
fn boolean_rays_preserve_filters_geometry_and_zero_time_restoration() {
    let mut source = scene();
    source.entities.clear();
    source.entities.insert(
        FLOOR.into(),
        entity([4., 0., 0.], Collider2d::default(), BodyKind2d::Fixed),
    );
    let mut build = builder().unwrap();
    build
        .add_plugin(engine_core::activation::ActivationPlugin)
        .unwrap();
    let mut run = build.build(source, 19).unwrap();
    let query = RayQuery2d {
        origin: [0., 0.],
        direction: [1., 0.],
        max_distance: 10.,
        ..Default::default()
    };
    let assert_hit = |run: &engine_core::Engine, query: &RayQuery2d, expected| {
        assert_eq!(ray_intersects(run.world(), query).unwrap(), expected);
        assert_eq!(ray_cast(run.world(), query).unwrap().is_some(), expected);
    };
    assert_hit(&run, &query, true);
    assert_hit(
        &run,
        &RayQuery2d {
            origin: [4., 0.],
            max_distance: 0.,
            ..query.clone()
        },
        true,
    );
    assert_hit(
        &run,
        &RayQuery2d {
            origin: [0., 0.5],
            ..query.clone()
        },
        true,
    );
    assert_hit(
        &run,
        &RayQuery2d {
            origin: [0., 0.501],
            ..query.clone()
        },
        false,
    );
    assert_hit(
        &run,
        &RayQuery2d {
            max_distance: 3.49,
            ..query.clone()
        },
        false,
    );
    assert_hit(
        &run,
        &RayQuery2d {
            excluded_entities: vec![FLOOR.into()],
            ..query.clone()
        },
        false,
    );
    assert_hit(
        &run,
        &RayQuery2d {
            filter: 0,
            ..query.clone()
        },
        false,
    );
    assert_hit(
        &run,
        &RayQuery2d {
            memberships: 0,
            ..query.clone()
        },
        false,
    );
    // The first collider would hit, but a malformed query must still fail before traversal.
    for bad in [
        RayQuery2d {
            direction: [0.; 2],
            ..query.clone()
        },
        RayQuery2d {
            origin: [f32::NAN; 2],
            ..query.clone()
        },
        RayQuery2d {
            max_distance: -1.,
            ..query.clone()
        },
        RayQuery2d {
            excluded_entities: vec!["missing".into()],
            ..query.clone()
        },
        RayQuery2d {
            excluded_entities: vec![FLOOR.into(); 65],
            ..query.clone()
        },
    ] {
        assert_eq!(
            ray_intersects(run.world(), &bad).unwrap_err(),
            ray_cast(run.world(), &bad).unwrap_err()
        );
    }
    run = run
        .edited_candidate(|w| {
            w.get_mut::<Collider2d>(FLOOR).unwrap().sensor = true;
            Ok(())
        })
        .unwrap();
    assert_hit(&run, &query, false);
    let sensors = RayQuery2d {
        include_sensors: true,
        ..query.clone()
    };
    assert_hit(&run, &sensors, true);
    run = run
        .edited_candidate(|w| w.set_entity_active(FLOOR, false))
        .unwrap();
    assert_hit(&run, &sensors, false);
    run = run
        .edited_candidate(|w| {
            w.set_entity_active(FLOOR, true)?;
            w.get_mut::<Transform>(FLOOR).unwrap().translation[1] = 4.;
            Ok(())
        })
        .unwrap();
    // No physical step: stale broad-phase poses must not leak through an optimized query.
    assert_hit(&run, &sensors, false);
    let restored = run.restored_candidate(run.checkpoint().unwrap()).unwrap();
    assert_hit(&restored, &sensors, false);
    assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
}

#[test]
fn boolean_and_nearest_rays_agree_across_compound_and_convex_fixture() {
    let mut run = builder().unwrap().build(scene(), 29).unwrap();
    for _ in 0..3 {
        let before = run.checkpoint().unwrap();
        for x in -6..=12 {
            for y in [-0.5, 0., 1., 3., 4.5, 8.] {
                for direction in [[1., 0.], [0., -1.], [1., 0.3]] {
                    let query = RayQuery2d {
                        origin: [x as f32, y],
                        direction,
                        max_distance: 20.,
                        include_sensors: true,
                        ..Default::default()
                    };
                    assert_eq!(
                        ray_intersects(run.world(), &query).unwrap(),
                        ray_cast(run.world(), &query).unwrap().is_some()
                    );
                }
            }
        }
        assert_eq!(before, run.checkpoint().unwrap());
        run.step(InputState::default()).unwrap();
    }
}
