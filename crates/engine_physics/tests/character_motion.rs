#[path = "../examples/support/character_motion_demo.rs"]
mod demo;
use engine_core::{Engine, EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_model::EntityDef;
use engine_physics::*;
use glam::{Quat, Vec3};
use serde_json::json;
use std::collections::BTreeMap;

fn receipt(engine: &Engine) -> &CharacterMotionReceipt {
    engine
        .world()
        .get::<CharacterMotion>(demo::PLAYER)
        .unwrap()
        .receipt
        .as_ref()
        .unwrap()
}
fn position(engine: &Engine) -> [f32; 3] {
    engine
        .world()
        .world_transform(demo::PLAYER)
        .unwrap()
        .translation
}
fn reschecksum(checkpoint: &mut engine_core::Checkpoint) {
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
fn exact_requested_actual_accounting_and_yaw_do_not_scale_by_capsule_dimensions() {
    let mut engine = demo::builder().unwrap().build(demo::scene(), 73).unwrap();
    let start = position(&engine);
    engine.step(demo::input(1., 0., 1., false)).unwrap();
    let r = receipt(&engine);
    assert_eq!(r.requested_displacement, [0.1, 0., 0.]);
    assert_eq!(
        r.applied_displacement,
        std::array::from_fn(|i| r.end_translation[i] - r.start_translation[i])
    );
    assert_eq!(r.start_translation, start);
    assert_eq!(r.end_translation, position(&engine));
    assert!((r.applied_displacement[0] - 0.1).abs() < 1.0e-6);
    assert_eq!(r.delta_yaw, 0.025);
    assert!(!r.blocked);
    assert_eq!(
        r.end_rotation,
        Quat::from_rotation_y(0.025).normalize().to_array()
    );
    assert!(
        engine
            .world()
            .get::<CharacterMotion>(demo::PLAYER)
            .unwrap()
            .request
            .is_none()
    );
    assert_eq!(r.tick, engine.world().tick() - 1);
}

#[test]
fn thin_wall_blocks_and_slides_while_yaw_remains_unconstrained() {
    let mut engine = demo::builder().unwrap().build(demo::scene(), 73).unwrap();
    engine.advance(60, demo::input(1., 0., 1., false)).unwrap();
    assert!(position(&engine)[0] < -0.40);
    assert!(receipt(&engine).blocked);
    assert!(receipt(&engine).planar_residual[0] > 0.099);
    assert_eq!(receipt(&engine).delta_yaw, 0.025);
    assert!((Quat::from_array(receipt(&engine).end_rotation) * Vec3::Z).x > 0.99);
    let before = position(&engine);
    engine.advance(8, demo::input(1., 1., 0., false)).unwrap();
    assert!(position(&engine)[0] < -0.40);
    assert!(position(&engine)[2] > before[2] + 0.5);
    assert!(receipt(&engine).blocked);
}

#[test]
fn missing_request_holds_planar_motion_but_gravity_jump_and_support_continue() {
    let mut engine = demo::builder().unwrap().build(demo::scene(), 73).unwrap();
    engine.advance(45, InputState::default()).unwrap();
    assert!(
        engine
            .world()
            .get::<CharacterMotor>(demo::PLAYER)
            .unwrap()
            .grounded
    );
    engine.step(demo::input(0., 0., 0., true)).unwrap();
    let takeoff = position(&engine);
    let skip = InputState {
        actions: BTreeMap::from([("motion.skip".into(), 1.)]),
        messages: Vec::new(),
    };
    engine.advance(8, skip.clone()).unwrap();
    assert!(position(&engine)[1] > takeoff[1] + 0.5);
    assert_eq!(receipt(&engine).requested_displacement, [0.; 3]);
    assert_eq!(receipt(&engine).delta_yaw, 0.);
    assert!(!receipt(&engine).blocked);
    engine.advance(90, skip).unwrap();
    assert!(
        engine
            .world()
            .get::<CharacterMotor>(demo::PLAYER)
            .unwrap()
            .grounded
    );
    assert_eq!(position(&engine)[0], takeoff[0]);
}

#[test]
fn request_bounds_conflicts_and_same_tick_reuse_are_rejected_without_helper_writes() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin).unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.submit").before("physics.step"),
            |world, ctx| {
                let valid = CharacterMotionRequest {
                    tick: ctx.tick,
                    displacement: [0.1, 0., 0.],
                    delta_yaw: 0.,
                };
                let before = world.get::<CharacterMotion>(demo::PLAYER).unwrap().clone();
                for case in [
                    "future",
                    "vertical",
                    "overspeed",
                    "yaw",
                    "nonfinite",
                    "conflict",
                ] {
                    let mut request = valid.clone();
                    match case {
                        "future" => request.tick += 1,
                        "vertical" => request.displacement[1] = 0.01,
                        "overspeed" => request.displacement[0] = 0.21,
                        "yaw" => request.delta_yaw = 7.,
                        "nonfinite" => request.displacement[0] = f32::NAN,
                        _ => {
                            world
                                .get_mut::<CharacterMotor>(demo::PLAYER)
                                .unwrap()
                                .desired_velocity = [1., 0.]
                        }
                    }
                    assert!(
                        submit_character_motion(world, demo::PLAYER, request).is_err(),
                        "{case}"
                    );
                    assert_eq!(world.get::<CharacterMotion>(demo::PLAYER).unwrap(), &before);
                    world
                        .get_mut::<CharacterMotor>(demo::PLAYER)
                        .unwrap()
                        .desired_velocity = [0.; 2];
                }
                submit_character_motion(world, demo::PLAYER, valid.clone())?;
                assert!(submit_character_motion(world, demo::PLAYER, valid).is_err());
                Ok(())
            },
        )
        .unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.late").after("physics.step"),
            |world, ctx| {
                assert!(
                    submit_character_motion(
                        world,
                        demo::PLAYER,
                        CharacterMotionRequest {
                            tick: ctx.tick,
                            displacement: [0.; 3],
                            delta_yaw: 0.
                        }
                    )
                    .is_err()
                );
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(demo::scene(), 73).unwrap();
    engine.step(InputState::default()).unwrap();
}

#[test]
fn authored_pending_and_checkpointed_pending_requests_resume_once() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin).unwrap();
    let mut scene = demo::scene();
    scene
        .entities
        .get_mut(demo::PLAYER)
        .unwrap()
        .components
        .get_mut(CHARACTER_MOTION)
        .unwrap()["request"] = json!({"tick":0,"displacement":[0.1,0,0],"delta_yaw":0.1});
    let mut engine = builder.build(scene, 73).unwrap();
    let checkpoint = engine.checkpoint().unwrap();
    engine.step(InputState::default()).unwrap();
    let once = engine.snapshot().unwrap();
    engine.restore(checkpoint).unwrap();
    engine.step(InputState::default()).unwrap();
    assert_eq!(engine.snapshot().unwrap(), once);
    engine.step(InputState::default()).unwrap();
    assert_eq!(receipt(&engine).requested_displacement, [0.; 3]);
}

#[test]
fn rotated_scaled_parent_preserves_world_meter_inputs_and_full_checkpoint_continuation() {
    let mut scene = demo::scene();
    scene.entities.insert(
        demo::ANCHOR.into(),
        EntityDef {
            label: "World-space anchor".into(),
            parent: None,
            components: BTreeMap::from([(
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: [0., 0., 4.],
                    rotation: Quat::from_rotation_y(0.6).to_array(),
                    scale: [2.; 3]
                }),
            )]),
        },
    );
    let player = scene.entities.get_mut(demo::PLAYER).unwrap();
    player.parent = Some(demo::ANCHOR.into());
    player.components.get_mut("engine.transform3d@1").unwrap()["translation"] = json!([-1, 0.5, 0]);
    player.components.get_mut("engine.transform3d@1").unwrap()["scale"] = json!([0.4, 0.9, 0.4]);
    let mut engine = demo::builder().unwrap().build(scene, 73).unwrap();
    engine.advance(5, demo::input(1., 0., 1., false)).unwrap();
    assert!((receipt(&engine).applied_displacement[0] - 0.1).abs() < 1.0e-6);
    assert!(receipt(&engine).applied_displacement[2].abs() < 1.0e-6);
    let checkpoint =
        serde_json::from_str(&serde_json::to_string(&engine.checkpoint().unwrap()).unwrap())
            .unwrap();
    let finish = |e: &mut Engine| {
        e.advance(25, demo::input(1., 1., 1., false)).unwrap();
        e.step(demo::input(0., 1., -1., true)).unwrap();
        e.advance(19, demo::input(0., 1., -1., false)).unwrap();
    };
    finish(&mut engine);
    let expected = engine.snapshot().unwrap();
    engine.restore(checkpoint).unwrap();
    finish(&mut engine);
    assert_eq!(engine.snapshot().unwrap(), expected);
}

#[test]
fn resigned_receipt_backend_and_pending_request_tampering_is_rejected_atomically() {
    let mut engine = demo::builder().unwrap().build(demo::scene(), 73).unwrap();
    engine.advance(3, demo::input(1., 0., 1., false)).unwrap();
    let original = engine.snapshot().unwrap();
    for case in [
        "requested",
        "applied",
        "blocked",
        "yaw",
        "endpoint",
        "cache",
        "both_stale",
        "missing",
        "stale",
        "future",
    ] {
        let mut checkpoint = engine.checkpoint().unwrap();
        let motion = checkpoint
            .scene
            .entities
            .get_mut(demo::PLAYER)
            .unwrap()
            .components
            .get_mut(CHARACTER_MOTION)
            .unwrap();
        match case {
            "requested" => motion["receipt"]["requested_displacement"][0] = json!(0.05),
            "applied" => motion["receipt"]["applied_displacement"][0] = json!(0),
            "blocked" => motion["receipt"]["blocked"] = json!(true),
            "yaw" => motion["receipt"]["delta_yaw"] = json!(0),
            "endpoint" => motion["receipt"]["end_translation"][0] = json!(12),
            "both_stale" => {
                motion["receipt"]["tick"] = json!(0);
                checkpoint.resources.get_mut(PHYSICS_STATE).unwrap()["links"][demo::PLAYER]["motion_receipt"]
                    ["tick"] = json!(0);
            }
            "cache" => {
                checkpoint.resources.get_mut(PHYSICS_STATE).unwrap()["links"][demo::PLAYER]["motion_receipt"]
                    ["tick"] = json!(0)
            }
            "missing" => {
                motion.as_object_mut().unwrap().remove("receipt");
            }
            _ => {
                motion["request"] = json!({"tick":if case=="stale" {0}else{checkpoint.tick+1},"displacement":[0,0,0],"delta_yaw":0})
            }
        }
        reschecksum(&mut checkpoint);
        assert!(engine.restore(checkpoint).is_err(), "{case}");
        assert_eq!(engine.snapshot().unwrap(), original, "{case}");
    }
}

#[test]
fn removing_mode_before_physics_clears_receipt_and_legacy_authority_returns() {
    let mut builder = demo::builder().unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.remove_mode")
                .after("motion_demo.submit")
                .before("physics.step"),
            |world, ctx| {
                if ctx.tick == 3 {
                    let mut entity = world.scene()?.entities.remove(demo::PLAYER).unwrap();
                    entity.components.remove(CHARACTER_MOTION);
                    world.despawn(demo::PLAYER)?;
                    world.spawn(demo::PLAYER, entity)?;
                    world
                        .get_mut::<CharacterMotor>(demo::PLAYER)
                        .unwrap()
                        .desired_velocity = [3., 0.];
                }
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(demo::scene(), 73).unwrap();
    engine.advance(4, demo::input(1., 0., 0., false)).unwrap();
    assert!(
        engine
            .world()
            .get::<CharacterMotion>(demo::PLAYER)
            .is_none()
    );
    let checkpoint = engine.checkpoint().unwrap();
    assert!(
        checkpoint.resources[PHYSICS_STATE]["links"][demo::PLAYER]
            .get("motion_receipt")
            .is_none()
    );
    engine.restore(checkpoint).unwrap();
}

#[test]
fn late_empty_mode_is_checkpointable_and_initializes_on_next_physics_tick() {
    let mut scene = demo::scene();
    scene
        .entities
        .get_mut(demo::PLAYER)
        .unwrap()
        .components
        .remove(CHARACTER_MOTION);
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin).unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.late_mode").after("physics.step"),
            |world, ctx| {
                if ctx.tick == 0 {
                    world.insert(demo::PLAYER, CharacterMotion::default())?;
                }
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(scene, 73).unwrap();
    engine.step(InputState::default()).unwrap();
    assert!(
        engine
            .world()
            .get::<CharacterMotion>(demo::PLAYER)
            .unwrap()
            .receipt
            .is_none()
    );
    let checkpoint = engine.checkpoint().unwrap();
    engine.step(InputState::default()).unwrap();
    assert_eq!(receipt(&engine).tick, 1);
    let expected = engine.snapshot().unwrap();
    engine.restore(checkpoint).unwrap();
    engine.step(InputState::default()).unwrap();
    assert_eq!(engine.snapshot().unwrap(), expected);
}

#[test]
fn zero_maximum_speed_rejects_nonzero_motion_and_accepts_zero() {
    let mut scene = demo::scene();
    scene
        .entities
        .get_mut(demo::PLAYER)
        .unwrap()
        .components
        .get_mut(CHARACTER_CONTROLLER)
        .unwrap()["max_speed"] = json!(0);
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin).unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.zero_speed").before("physics.step"),
            |world, ctx| {
                assert!(
                    submit_character_motion(
                        world,
                        demo::PLAYER,
                        CharacterMotionRequest {
                            tick: ctx.tick,
                            displacement: [f32::from_bits(1), 0., 0.],
                            delta_yaw: 0.,
                        }
                    )
                    .is_err()
                );
                submit_character_motion(
                    world,
                    demo::PLAYER,
                    CharacterMotionRequest {
                        tick: ctx.tick,
                        displacement: [0.; 3],
                        delta_yaw: std::f32::consts::TAU,
                    },
                )
            },
        )
        .unwrap();
    let mut engine = builder.build(scene, 73).unwrap();
    engine.step(InputState::default()).unwrap();
    assert_eq!(receipt(&engine).requested_displacement, [0.; 3]);
    assert_eq!(receipt(&engine).delta_yaw, std::f32::consts::TAU);
}

#[test]
fn displacement_mode_uses_existing_walkable_slope_and_autostep_policy() {
    for (height, climbs) in [(0.2, true), (0.7, false)] {
        let mut scene = demo::scene();
        scene.entities.insert(
            demo::WALL.into(),
            demo::body([1.5, height * 0.5, 0.], [3., height, 4.], "fixed", "box"),
        );
        let mut engine = demo::builder().unwrap().build(scene, 73).unwrap();
        engine.advance(40, InputState::default()).unwrap();
        engine.advance(40, demo::input(1., 0., 0., false)).unwrap();
        let p = position(&engine);
        if climbs {
            assert!(p[0] > 1.4 && p[1] > 1.06, "low step: {p:?}");
        } else {
            assert!(p[0] < -0.35 && p[1] < 1.05, "high wall: {p:?}");
            assert!(receipt(&engine).blocked);
        }
    }
    for (length, rise, walkable) in [(8., 4., true), (2., 6., false)] {
        let mut scene = demo::scene();
        let mut ramp = demo::body([0.; 3], [1.; 3], "fixed", "trimesh");
        ramp.components.insert(
            TRIMESH_COLLIDER.into(),
            json!(TriMeshCollider {
                vertices: vec![
                    [0., 0., -3.],
                    [length, rise, -3.],
                    [0., 0., 3.],
                    [length, rise, 3.]
                ],
                triangles: vec![[0, 2, 1], [1, 2, 3]],
            }),
        );
        scene.entities.insert(demo::WALL.into(), ramp);
        scene
            .entities
            .get_mut(demo::PLAYER)
            .unwrap()
            .components
            .get_mut(CHARACTER_CONTROLLER)
            .unwrap()["step_height"] = json!(0);
        let mut engine = demo::builder().unwrap().build(scene, 73).unwrap();
        engine.advance(40, InputState::default()).unwrap();
        engine.advance(70, demo::input(0.5, 0., 0., false)).unwrap();
        let p = position(&engine);
        if walkable {
            assert!(p[0] > 1. && p[1] > 1.4, "walkable slope: {p:?}");
        } else {
            assert!(p[0] < 0.3 && p[1] < 1.6, "steep slope: {p:?}");
        }
    }
}

#[test]
fn authoring_discovers_authority_and_speed_conflicts_before_runtime() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsTypesPlugin).unwrap();
    for case in ["velocity", "overspeed", "vertical", "missing_controller"] {
        let mut scene = demo::scene();
        let components = &mut scene.entities.get_mut(demo::PLAYER).unwrap().components;
        match case {
            "velocity" => {
                components.get_mut(CHARACTER_MOTOR).unwrap()["desired_velocity"] = json!([1, 0])
            }
            "overspeed" => {
                components.get_mut(CHARACTER_MOTION).unwrap()["request"] =
                    json!({"tick":0,"displacement":[0.21,0,0],"delta_yaw":0})
            }
            "vertical" => {
                components.get_mut(CHARACTER_MOTION).unwrap()["request"] =
                    json!({"tick":0,"displacement":[0,0.01,0],"delta_yaw":0})
            }
            _ => {
                components.remove(CHARACTER_CONTROLLER);
            }
        }
        assert!(
            !scene
                .validate_with_registry(builder.model_registry())
                .is_empty(),
            "{case}"
        );
    }
}

#[test]
fn invalid_trusted_live_request_returns_an_error_and_quarantines_the_runtime() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin).unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.invalid_direct_write").before("physics.step"),
            |world, ctx| {
                world
                    .get_mut::<CharacterMotion>(demo::PLAYER)
                    .unwrap()
                    .request = Some(CharacterMotionRequest {
                    tick: ctx.tick + 1,
                    displacement: [0.1, 0., 0.],
                    delta_yaw: 0.,
                });
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(demo::scene(), 73).unwrap();
    assert!(
        engine
            .step(InputState::default())
            .unwrap_err()
            .contains("current unconsumed tick")
    );
    assert!(engine.checkpoint().is_err());
    assert!(
        engine
            .step(InputState::default())
            .unwrap_err()
            .contains("faulted")
    );
}
