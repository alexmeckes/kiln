#[path = "../examples/support/geometry_queries.rs"]
mod fixture;
use engine_core::{InputState, SystemDescriptor, Transform};
use engine_physics::*;
use fixture::*;
use serde_json::json;

#[test]
fn geometry_queries_and_exact_checkpoint_continuation() {
    run_conformance().unwrap();
}

#[test]
fn legacy_collider_serialization_is_unchanged() {
    let value = json!({"shape":"box","sensor":false});
    let collider: Collider = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(collider).unwrap(), value);
}
#[test]
fn invalid_hulls_and_geometry_authority_fail_admission() {
    for vertices in [
        vec![[0., 0., 0.]; 4],
        vec![[0., 0., 0.], [1., 0., 0.], [0., 0., 1.], [1., 0., 1.]],
        vec![[0., 0., 0.]; 65],
        vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [0., 0., 1001.]],
    ] {
        let mut source = scene();
        source
            .entities
            .get_mut(HULL)
            .unwrap()
            .components
            .insert(CONVEX_COLLIDER.into(), json!(ConvexCollider { vertices }));
        assert!(builder().unwrap().build(source, 1).is_err());
    }
    for mutation in [
        "wrong_shape",
        "missing_hull",
        "wrong_compound_scale",
        "invalid_rotation",
        "missing_body",
        "empty_parts",
        "many_parts",
    ] {
        let mut source = scene();
        let entity = source.entities.get_mut(COMPOUND).unwrap();
        match mutation {
            "wrong_shape" => entity.components.get_mut(COLLIDER).unwrap()["shape"] = json!("box"),
            "missing_hull" => {
                entity.components.remove(COMPOUND_COLLIDER);
            }
            "wrong_compound_scale" => {
                entity.components.get_mut("engine.transform3d@1").unwrap()["scale"] =
                    json!([1., 2., 1.])
            }
            "invalid_rotation" => {
                entity.components.get_mut(COMPOUND_COLLIDER).unwrap()["parts"][0]["rotation"] =
                    json!([0., 0., 0., 2.])
            }
            "missing_body" => {
                entity.components.remove(RIGID_BODY);
            }
            "empty_parts" => {
                entity.components.get_mut(COMPOUND_COLLIDER).unwrap()["parts"] = json!([])
            }
            "many_parts" => {
                entity.components.get_mut(COMPOUND_COLLIDER).unwrap()["parts"] =
                    json!(vec![fork().parts[0].clone(); 17])
            }
            _ => unreachable!(),
        }
        assert!(builder().unwrap().build(source, 1).is_err(), "{mutation}");
    }
}
#[test]
fn filters_exclusions_rotation_and_bad_inputs_are_explicit() {
    let run = builder().unwrap().build(scene(), 1).unwrap();
    let base = ShapeQuery3d {
        position: [10., 2., 0.],
        ..Default::default()
    };
    assert!(
        overlap(
            run.world(),
            &OverlapQuery3d {
                query: base.clone(),
                limit: 5
            }
        )
        .unwrap()
        .entity_ids
        .is_empty()
    );
    let mut query = base.clone();
    query.filter.include_sensors = true;
    query.filter.memberships = 4;
    query.filter.filter = 2;
    query.filter.excluded_entities = vec![SENSOR.into()];
    assert_eq!(
        overlap(
            run.world(),
            &OverlapQuery3d {
                query: query.clone(),
                limit: 5
            }
        )
        .unwrap()
        .entity_ids,
        [TIE]
    );
    query.filter.memberships = 1;
    assert!(
        overlap(
            run.world(),
            &OverlapQuery3d {
                query: query.clone(),
                limit: 5
            }
        )
        .unwrap()
        .entity_ids
        .is_empty()
    );
    query.filter.excluded_entities = vec!["not-an-entity".into()];
    assert!(overlap(run.world(), &OverlapQuery3d { query, limit: 5 }).is_err());
    for limit in [0, 257] {
        assert!(
            overlap(
                run.world(),
                &OverlapQuery3d {
                    query: base.clone(),
                    limit
                }
            )
            .is_err()
        );
    }
    assert!(
        shape_cast(
            run.world(),
            &ShapeCastQuery3d {
                query: base.clone(),
                direction: [0.; 3],
                max_distance: 1.
            }
        )
        .is_err()
    );
    assert!(
        overlap(
            run.world(),
            &OverlapQuery3d {
                query: ShapeQuery3d {
                    rotation: [0.; 4],
                    ..base
                },
                limit: 5
            }
        )
        .is_err()
    );
}
#[test]
fn collision_groups_filter_solver_contacts_and_survive_replacement() {
    let source = scene();
    let mut builder = builder().unwrap();
    builder
        .add_system(
            SystemDescriptor::new("fixture.change_groups").before("physics.step"),
            |world, context| {
                if context.tick == 20 {
                    world.insert(
                        HULL,
                        CollisionGroups {
                            memberships: 2,
                            filter: 0,
                        },
                    )?;
                }
                Ok(())
            },
        )
        .unwrap();
    let mut run = builder.build(source, 1).unwrap();
    run.advance(90, InputState::default()).unwrap();
    assert!(run.world().get::<Transform>(HULL).unwrap().translation[1] < -1.);
    let checkpoint = run.checkpoint().unwrap();
    run.restore(checkpoint).unwrap();
}

#[test]
fn cooking_fills_hulls_preserves_compound_parts_and_rejects_flat_sources() {
    let source = CollisionMeshSource {
        vertices: cube(),
        triangles: vec![[0, 2, 1], [1, 2, 3], [4, 5, 6], [5, 7, 6]],
    };
    let hull = prepare_collision(
        CollisionPreparationKind::ConvexHull,
        std::slice::from_ref(&source),
    )
    .unwrap();
    assert!(
        matches!(hull,PreparedCollision::ConvexHull(ConvexCollider { vertices }) if vertices.len()==8)
    );
    let compound = prepare_collision(
        CollisionPreparationKind::Compound,
        &[source.clone(), source.clone()],
    )
    .unwrap();
    assert!(
        matches!(compound,PreparedCollision::Compound(CompoundCollider {parts}) if parts.len()==2)
    );
    let mesh =
        prepare_collision(CollisionPreparationKind::TriMesh, &[source.clone(), source]).unwrap();
    assert!(
        matches!(mesh,PreparedCollision::TriMesh(TriMeshCollider {vertices,triangles}) if vertices.len()==16 && triangles[4]==[8,10,9])
    );
    let flat = CollisionMeshSource {
        vertices: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
        triangles: vec![[0, 1, 2]],
    };
    assert!(prepare_collision(CollisionPreparationKind::ConvexHull, &[flat]).is_err());
}

#[test]
fn character_sweeps_obey_the_same_collision_groups_as_solver_bodies() {
    let mut source = scene();
    let mut capsule = body([0., 2., 0.], [0.6, 1.8, 0.6], "kinematic", "capsule", false);
    capsule.components.insert(
        CHARACTER_CONTROLLER.into(),
        json!(CharacterController::default()),
    );
    capsule
        .components
        .insert(CHARACTER_MOTOR.into(), json!(CharacterMotor::default()));
    capsule.components.insert(
        COLLISION_GROUPS.into(),
        json!(CollisionGroups {
            memberships: 2,
            filter: 0
        }),
    );
    source.entities.insert(HULL.into(), capsule);
    let mut engine = builder().unwrap().build(source, 1).unwrap();
    engine.advance(60, InputState::default()).unwrap();
    assert!(engine.world().get::<Transform>(HULL).unwrap().translation[1] < -1.);
}

#[test]
fn boolean_rays_preserve_filters_geometry_and_zero_time_restoration() {
    let mut source = scene();
    source.entities.clear();
    source.entities.insert(
        FLOOR.into(),
        body([4., 0., 0.], [1.; 3], "fixed", "box", false),
    );
    let mut build = builder().unwrap();
    build
        .add_plugin(engine_core::activation::ActivationPlugin)
        .unwrap();
    let mut run = build.build(source, 19).unwrap();
    let query = RayQuery3d {
        origin: [0., 0., 0.],
        direction: [1., 0., 0.],
        max_distance: 10.,
        ..Default::default()
    };
    let assert_hit = |run: &engine_core::Engine, query: &RayQuery3d, expected| {
        assert_eq!(ray_intersects(run.world(), query).unwrap(), expected);
        assert_eq!(
            filtered_ray_cast(run.world(), query).unwrap().is_some(),
            expected
        );
    };
    assert_hit(&run, &query, true);
    assert_hit(
        &run,
        &RayQuery3d {
            origin: [4., 0., 0.],
            max_distance: 0.,
            ..query.clone()
        },
        true,
    );
    assert_hit(
        &run,
        &RayQuery3d {
            origin: [0., 0.5, 0.],
            ..query.clone()
        },
        true,
    );
    assert_hit(
        &run,
        &RayQuery3d {
            origin: [0., 0.501, 0.],
            ..query.clone()
        },
        false,
    );
    assert_hit(
        &run,
        &RayQuery3d {
            max_distance: 3.49,
            ..query.clone()
        },
        false,
    );
    assert_hit(
        &run,
        &RayQuery3d {
            excluded_entities: vec![FLOOR.into()],
            ..query.clone()
        },
        false,
    );
    assert_hit(
        &run,
        &RayQuery3d {
            filter: 0,
            ..query.clone()
        },
        false,
    );
    assert_hit(
        &run,
        &RayQuery3d {
            memberships: 0,
            ..query.clone()
        },
        false,
    );
    // The first collider would hit, but a malformed query must still fail before traversal.
    for bad in [
        RayQuery3d {
            direction: [0.; 3],
            ..query.clone()
        },
        RayQuery3d {
            origin: [f32::NAN; 3],
            ..query.clone()
        },
        RayQuery3d {
            max_distance: -1.,
            ..query.clone()
        },
        RayQuery3d {
            excluded_entities: vec!["missing".into()],
            ..query.clone()
        },
        RayQuery3d {
            excluded_entities: vec![FLOOR.into(); 65],
            ..query.clone()
        },
    ] {
        assert_eq!(
            ray_intersects(run.world(), &bad).unwrap_err(),
            filtered_ray_cast(run.world(), &bad).unwrap_err()
        );
    }
    run = run
        .edited_candidate(|w| {
            w.get_mut::<Collider>(FLOOR).unwrap().sensor = true;
            Ok(())
        })
        .unwrap();
    assert_hit(&run, &query, false);
    let sensors = RayQuery3d {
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
                for direction in [[1., 0., 0.], [0., -1., 0.], [1., 0.3, 0.1]] {
                    let query = RayQuery3d {
                        origin: [x as f32, y, 0.],
                        direction,
                        max_distance: 20.,
                        include_sensors: true,
                        ..Default::default()
                    };
                    assert_eq!(
                        ray_intersects(run.world(), &query).unwrap(),
                        filtered_ray_cast(run.world(), &query).unwrap().is_some()
                    );
                }
            }
        }
        assert_eq!(before, run.checkpoint().unwrap());
        run.step(InputState::default()).unwrap();
    }
}
