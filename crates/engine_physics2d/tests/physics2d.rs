#[path = "../examples/support/fixture.rs"]
mod fixture;
use engine_core::{InputState, SystemDescriptor, Transform};
use engine_physics2d::*;
use fixture::*;
use serde_json::json;

#[test]
fn falling_shapes_collide_sensors_report_and_depth_is_preserved() {
    let mut run = builder().unwrap().build(scene(), 17).unwrap();
    let hit = ray_cast(
        run.world(),
        &RayQuery2d {
            origin: [-2., 9.],
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(hit.entity_id, BALL);
    run.advance(240, InputState::default()).unwrap();
    for (id, min, max, depth) in [
        (BALL, 0.45, 0.55, 1.),
        (BOX, 0.4, 0.7, 2.),
        (CAPSULE, 0.35, 0.95, 4.),
    ] {
        let transform = run.world().get::<Transform>(id).unwrap();
        assert!(
            (min..max).contains(&transform.translation[1]),
            "{id}: {transform:?}"
        );
        assert_eq!(transform.translation[2], depth);
    }
    let events = &run.snapshot().unwrap().events;
    assert!(
        events
            .iter()
            .any(|e| e.kind == "physics2d.collision.started")
    );
    assert!(events.iter().any(|e| e.kind == "physics2d.sensor.entered"));
    assert!(events.iter().any(|e| e.kind == "physics2d.sensor.exited"));
    assert!(run.world().get::<Transform>(PLATFORM).unwrap().translation[0] > -6.5);
}
#[test]
fn full_checkpoints_retain_rotating_contacts_and_exact_future_state() {
    let mut run = builder().unwrap().build(scene(), 17).unwrap();
    run.advance(83, InputState::default()).unwrap();
    let checkpoint =
        serde_json::from_str(&serde_json::to_string(&run.checkpoint().unwrap()).unwrap()).unwrap();
    let mut restored = builder()
        .unwrap()
        .restore_checkpoint(scene(), checkpoint)
        .unwrap();
    assert_eq!(run.snapshot().unwrap(), restored.snapshot().unwrap());
    for _ in 0..120 {
        run.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(run.snapshot().unwrap(), restored.snapshot().unwrap());
        assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
}
#[test]
fn collision_masks_and_sensor_ray_options_are_explicit() {
    let mut source = scene();
    source
        .entities
        .get_mut(BALL)
        .unwrap()
        .components
        .get_mut(COLLIDER2D)
        .unwrap()["filter"] = json!(0);
    let mut run = builder().unwrap().build(source, 17).unwrap();
    let query = RayQuery2d {
        origin: [0., 3.],
        max_distance: 1.,
        ..Default::default()
    };
    assert_eq!(ray_cast(run.world(), &query).unwrap(), None);
    assert_eq!(
        ray_cast(
            run.world(),
            &RayQuery2d {
                include_sensors: true,
                ..query
            }
        )
        .unwrap()
        .unwrap()
        .entity_id,
        SENSOR
    );
    run.advance(120, InputState::default()).unwrap();
    assert!(run.world().get::<Transform>(BALL).unwrap().translation[1] < -10.);
    assert!(
        !run.snapshot()
            .unwrap()
            .events
            .iter()
            .any(|e| e.entity_id == BALL || e.other_id.as_deref() == Some(BALL))
    );
    assert!(
        ray_cast(
            run.world(),
            &RayQuery2d {
                direction: [f32::MAX, 0.],
                ..Default::default()
            }
        )
        .is_err()
    );
}
#[test]
fn positive_planar_parent_converts_world_motion_back_to_local() {
    let mut source = scene();
    let anchor = "a2d00000-0000-4000-8000-000000000020";
    let mut definition = entity(
        [3., 2., 10.],
        [2., 2., 1.],
        BodyKind2d::Fixed,
        ColliderShape2d::Box,
    );
    definition.components.remove(RIGID_BODY2D);
    definition.components.remove(COLLIDER2D);
    definition
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["rotation"] = json!(glam::Quat::from_rotation_z(0.36).to_array());
    source.entities.insert(anchor.into(), definition);
    source.entities.get_mut(BALL).unwrap().parent = Some(anchor.into());
    let mut run = builder().unwrap().build(source.clone(), 17).unwrap();
    run.advance(240, InputState::default()).unwrap();
    let transform = run.world().world_transform(BALL).unwrap();
    assert!(
        (transform.translation[1] - 1.).abs() < 0.05,
        "{transform:?}"
    );
    assert_eq!(transform.translation[2], 11.);
    let mut restored = builder()
        .unwrap()
        .restore_checkpoint(source, run.checkpoint().unwrap())
        .unwrap();
    run.advance(30, InputState::default()).unwrap();
    restored.advance(30, InputState::default()).unwrap();
    assert_eq!(run.snapshot().unwrap(), restored.snapshot().unwrap());
}
#[test]
fn invalid_shapes_and_ambiguous_transform_authority_are_rejected() {
    for mutation in [
        "ellipse",
        "tilt",
        "nested",
        "nonuniform_parent",
        "animation",
        "mixed",
    ] {
        let mut source = scene();
        match mutation {
            "ellipse" => {
                source
                    .entities
                    .get_mut(BALL)
                    .unwrap()
                    .components
                    .get_mut("engine.transform3d@1")
                    .unwrap()["scale"] = json!([1., 2., 1.])
            }
            "tilt" => {
                source
                    .entities
                    .get_mut(BALL)
                    .unwrap()
                    .components
                    .get_mut("engine.transform3d@1")
                    .unwrap()["rotation"] = json!(glam::Quat::from_rotation_x(0.1).to_array())
            }
            "nested" => source.entities.get_mut(BALL).unwrap().parent = Some(FLOOR.into()),
            "nonuniform_parent" => {
                source
                    .entities
                    .get_mut(FLOOR)
                    .unwrap()
                    .components
                    .remove(RIGID_BODY2D);
                source
                    .entities
                    .get_mut(FLOOR)
                    .unwrap()
                    .components
                    .remove(COLLIDER2D);
                source.entities.get_mut(BALL).unwrap().parent = Some(FLOOR.into());
            }
            "animation" => {
                source.entities.get_mut(BALL).unwrap().components.insert("engine.animation@1".into(),json!({"duration_ticks":10,"tracks":[{"property":"translation","keys":[{"tick":0,"value":[0,1,0]},{"tick":10,"value":[2,1,0]}]}]}));
            }
            _ => {
                source.entities.get_mut(BALL).unwrap().components.insert(
                    "engine.body@1".into(),
                    json!({"kind":"dynamic","solid":true}),
                );
            }
        }
        let mut builder = builder().unwrap();
        builder
            .add_plugin(engine_features::FeaturesTypesPlugin)
            .unwrap();
        let errors = source.validate_with_registry(builder.model_registry());
        assert!(
            errors.iter().any(|e| e.code == "physics2d_authority"),
            "{mutation}:{errors:?}"
        );
        assert!(builder.build(source, 17).is_err(), "{mutation}");
    }
}
#[test]
fn velocity_impulse_shape_changes_and_despawn_reconcile_before_step() {
    let mut build = builder().unwrap();
    build
        .add_system(
            SystemDescriptor::new("test.controls").before("physics2d.step"),
            |world, context| {
                if context.tick == 1 {
                    apply_impulse(world, BALL, [3., 5.])?;
                    set_velocity(world, PLATFORM, [1., 0.], 0.)?;
                }
                if context.tick == 10 {
                    let mut transform = world.get::<Transform>(BOX).unwrap().clone();
                    transform.scale = [1.2, 1.2, 1.];
                    world.insert(BOX, transform)?;
                    let mut body = world.get::<RigidBody2d>(BOX).unwrap().clone();
                    body.mass = 3.;
                    world.insert(BOX, body)?;
                }
                if context.tick == 20 {
                    world.despawn(CAPSULE)?;
                }
                Ok(())
            },
        )
        .unwrap();
    let mut run = build.build(scene(), 17).unwrap();
    run.advance(30, InputState::default()).unwrap();
    assert!(!run.world().contains(CAPSULE));
    assert_eq!(run.world().get::<RigidBody2d>(BOX).unwrap().mass, 3.);
    assert!(run.world().get::<Transform>(BALL).unwrap().translation[0] > -1.);
    assert!(run.world().get::<Transform>(PLATFORM).unwrap().translation[0] > -6.6);
    assert!(run.checkpoint().is_ok());
}

#[test]
fn kinematic_motion_pushes_dynamic_bodies_and_rotation_lock_is_enforced() {
    let mut source = scene();
    source.entities.clear();
    let mut mover = entity(
        [-2., 1., 0.],
        [1., 1., 1.],
        BodyKind2d::Kinematic,
        ColliderShape2d::Box,
    );
    mover.components.get_mut(RIGID_BODY2D).unwrap()["velocity"] = json!([2., 0.]);
    let mut pushed = entity(
        [0., 1., 3.],
        [1., 1., 1.],
        BodyKind2d::Dynamic,
        ColliderShape2d::Box,
    );
    pushed.components.get_mut(RIGID_BODY2D).unwrap()["lock_rotation"] = json!(true);
    source.entities.insert(PLATFORM.into(), mover);
    source.entities.insert(BOX.into(), pushed);
    let mut run = builder()
        .unwrap()
        .build_with_resources(
            source,
            17,
            std::collections::BTreeMap::from([(
                PHYSICS2D_SETTINGS.into(),
                json!(Physics2dSettings { gravity: [0.; 2] }),
            )]),
        )
        .unwrap();
    run.advance(120, InputState::default()).unwrap();
    assert!(run.world().get::<Transform>(BOX).unwrap().translation[0] > 2.5);
    assert_eq!(
        run.world()
            .get::<RigidBody2d>(BOX)
            .unwrap()
            .angular_velocity,
        0.
    );
    assert_eq!(
        run.world().get::<Transform>(BOX).unwrap().rotation,
        [0., 0., 0., 1.]
    );
    assert!(
        run.snapshot()
            .unwrap()
            .events
            .iter()
            .any(|e| e.kind == "physics2d.collision.started")
    );
}

#[test]
fn bodies_can_spawn_before_physics_and_resume_from_their_checkpoint() {
    let create = || {
        let mut builder = builder().unwrap();
        builder
            .add_system(
                SystemDescriptor::new("test.spawn").before("physics2d.step"),
                |world, context| {
                    if context.tick == 10 {
                        world.spawn(
                            "a2d00000-0000-4000-8000-000000000030",
                            entity(
                                [0., 5., 0.],
                                [1., 1., 1.],
                                BodyKind2d::Dynamic,
                                ColliderShape2d::Circle,
                            ),
                        )?;
                    }
                    Ok(())
                },
            )
            .unwrap();
        builder
    };
    let mut run = create().build(scene(), 17).unwrap();
    run.advance(20, InputState::default()).unwrap();
    let mut restored = create()
        .restore_checkpoint(scene(), run.checkpoint().unwrap())
        .unwrap();
    run.advance(120, InputState::default()).unwrap();
    restored.advance(120, InputState::default()).unwrap();
    assert_eq!(run.snapshot().unwrap(), restored.snapshot().unwrap());
}

#[test]
fn late_authority_edits_fail_explicitly_instead_of_saving_stale_solver_state() {
    let mut build = builder().unwrap();
    build
        .add_system(
            SystemDescriptor::new("test.too_late").after("physics2d.step"),
            |world, _| set_velocity(world, BALL, [3., 0.], 0.),
        )
        .unwrap();
    let mut run = build.build(scene(), 17).unwrap();
    let error = run.step(InputState::default()).unwrap_err();
    assert!(
        error.contains("schedule pose/config edits before physics2d.step"),
        "{error}"
    );
    assert!(run.checkpoint().is_err());
}

#[test]
fn identical_ray_hits_use_stable_uuid_order_and_leave_state_unchanged() {
    let mut source = scene();
    source.entities.clear();
    for id in [BALL, BOX] {
        source.entities.insert(
            id.into(),
            entity(
                [0., 0., 0.],
                [1., 1., 1.],
                BodyKind2d::Fixed,
                ColliderShape2d::Box,
            ),
        );
    }
    let run = builder().unwrap().build(source, 17).unwrap();
    let before = run.checkpoint().unwrap();
    let query = RayQuery2d {
        origin: [0., 2.],
        ..Default::default()
    };
    assert_eq!(
        ray_cast(run.world(), &query).unwrap().unwrap().entity_id,
        BALL
    );
    assert_eq!(
        ray_cast(
            run.world(),
            &RayQuery2d {
                excluded_entities: vec![BALL.into()],
                ..query
            }
        )
        .unwrap()
        .unwrap()
        .entity_id,
        BOX
    );
    assert_eq!(run.checkpoint().unwrap(), before);
}
