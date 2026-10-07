#[path = "../examples/support/root_motion_character.rs"]
mod fixture;

use engine_core::{Checkpoint, Engine, InputState, SystemDescriptor, Transform};
use engine_features::{ROOT_MOTION, ROOT_MOTION_STATE, RootMotionState};
use engine_physics::{
    CHARACTER_MOTION, CHARACTER_ROOT_MOTION, CHARACTER_ROOT_MOTION_STATE, CharacterMotion,
    CharacterMotionRequest, CharacterMotor, CharacterRootMotion, CharacterRootMotionState,
    PhysicsRootMotionPlugin, submit_character_motion,
};
use glam::{Mat4, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Serialize, Deserialize)]
struct Injection {
    case: String,
}

fn engine() -> Engine {
    fixture::builder()
        .unwrap()
        .build(fixture::scene(), 23)
        .unwrap()
}
fn position(engine: &Engine) -> [f32; 3] {
    engine
        .world()
        .world_transform(fixture::BODY)
        .unwrap()
        .translation
}
fn receipt(engine: &Engine) -> &engine_physics::CharacterMotionReceipt {
    engine
        .world()
        .get::<CharacterMotion>(fixture::BODY)
        .unwrap()
        .receipt
        .as_ref()
        .unwrap()
}
fn sample(engine: &Engine) -> &engine_physics::CharacterRootMotionSample {
    engine
        .world()
        .get::<CharacterRootMotionState>(fixture::BODY)
        .unwrap()
        .sample
        .as_ref()
        .unwrap()
}
fn component<'a>(scene: &'a mut engine_model::Scene, id: &str, name: &str) -> &'a mut Value {
    scene
        .entities
        .get_mut(id)
        .unwrap()
        .components
        .get_mut(name)
        .unwrap()
}
fn rechecksum(checkpoint: &mut Checkpoint) {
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
fn animation_stride_is_swept_against_a_wall_then_slides_without_a_motion_backlog() {
    let mut run = engine();
    run.advance(60, InputState::default()).unwrap();
    run.advance(60, fixture::input(0., 1., 0.)).unwrap();
    let blocked = position(&run);
    assert!(blocked[2] > -1.56 && blocked[2] < -1.45, "{blocked:?}");
    assert!(receipt(&run).requested_displacement[2] < -0.049);
    assert!(receipt(&run).applied_displacement[2].abs() < 0.001);
    assert!(receipt(&run).blocked);
    run.advance(40, fixture::input(1., 1., 0.)).unwrap();
    let slid = position(&run);
    assert!(slid[0] > blocked[0] + 0.9, "{blocked:?} -> {slid:?}");
    assert!((slid[2] - blocked[2]).abs() < 0.02);
    assert!(receipt(&run).applied_displacement[0] > 0.02);
    run.advance(10, InputState::default()).unwrap();
    assert_eq!([position(&run)[0], position(&run)[2]], [slid[0], slid[2]]);
    assert_eq!(receipt(&run).requested_displacement, [0.; 3]);
    assert!(!receipt(&run).blocked);
    assert_eq!(
        run.world().get::<Transform>(fixture::RIG_OWNER),
        Some(&fixture::rig_transform())
    );
    let hip = run.world().get::<Transform>(fixture::HIP).unwrap();
    assert_eq!(hip.translation, [0., 0.8, 0.]);
    assert_eq!(hip.rotation, [0., 0., 0., 1.]);
}

#[test]
fn turn_uses_the_historical_pre_turn_frame_and_preserves_visual_local_compensation() {
    let mut scene = fixture::scene();
    scene.entities.remove(fixture::WALL);
    let mut run = fixture::builder().unwrap().build(scene, 23).unwrap();
    run.advance(30, InputState::default()).unwrap();
    let before = run.world().world_matrix(fixture::RIG_OWNER).unwrap();
    run.step(fixture::input(0., 1., 1.)).unwrap();
    let sample = sample(&run);
    assert_eq!(sample.rig_matrix_before, before.to_cols_array_2d());
    let prior = before.transform_vector3(Vec3::from_array(sample.local_delta));
    assert_eq!(sample.requested_displacement, [prior.x, 0., prior.z]);
    assert_eq!(
        receipt(&run).requested_displacement,
        sample.requested_displacement
    );
    assert!(sample.delta_yaw > 0.01);
    let after = run
        .world()
        .world_matrix(fixture::RIG_OWNER)
        .unwrap()
        .transform_vector3(Vec3::from_array(sample.local_delta));
    assert!(
        (after - prior).length() > 0.0001,
        "Post-turn reprojection must differ"
    );
    assert_eq!(
        run.world().get::<Transform>(fixture::RIG_OWNER),
        Some(&fixture::rig_transform())
    );
    assert_eq!(
        run.world().get::<Transform>(fixture::HIP).unwrap().rotation,
        [0., 0., 0., 1.]
    );
    let checkpoint = run.checkpoint().unwrap();
    let restored = run.restored_candidate(checkpoint.clone()).unwrap();
    assert_eq!(restored.checkpoint().unwrap(), checkpoint);
}

#[test]
fn only_physics_changes_the_capsule_and_the_bridge_does_not_move_the_rig() {
    let mut builder = fixture::builder().unwrap();
    builder
        .add_system(
            SystemDescriptor::new("fixture.authority_observer")
                .after("physics.root_motion")
                .before("physics.step"),
            |world, _| {
                if world.get::<Transform>(fixture::RIG_OWNER) != Some(&fixture::rig_transform()) {
                    return Err("Bridge changed visual local compensation".into());
                }
                let body = world.get::<Transform>(fixture::BODY).unwrap();
                let motion = world.get::<CharacterMotion>(fixture::BODY).unwrap();
                if let Some(previous) = &motion.receipt {
                    if body.translation != previous.end_translation
                        || body.rotation != previous.end_rotation
                    {
                        return Err("A pre-physics system moved the capsule".into());
                    }
                } else if body.translation != [0., 1.3, 0.] {
                    return Err("Bridge moved the initial capsule".into());
                }
                if motion.request.is_none() {
                    return Err("Bridge did not submit current intent".into());
                }
                Ok(())
            },
        )
        .unwrap();
    let mut run = builder.build(fixture::scene(), 23).unwrap();
    run.advance(150, fixture::input(0.3, 0.8, 0.4)).unwrap();
    assert_eq!(receipt(&run).tick, 149);
}

#[test]
fn paused_animation_emits_zero_intent_while_character_jump_and_gravity_continue() {
    let mut run = engine();
    run.advance(45, InputState::default()).unwrap();
    let start = position(&run);
    let mut input = fixture::input(1., 1., 1.);
    input.actions.insert("fixture.pause".into(), 1.);
    input.actions.insert("fixture.jump".into(), 1.);
    run.step(input).unwrap();
    run.advance(8, fixture::input(1., 1., 1.)).unwrap();
    assert_eq!(receipt(&run).requested_displacement, [0.; 3]);
    assert_eq!(receipt(&run).delta_yaw, 0.);
    assert!(position(&run)[1] > start[1] + 0.5);
    assert_eq!([position(&run)[0], position(&run)[2]], [start[0], start[2]]);
    assert!(
        !run.world()
            .get::<CharacterMotor>(fixture::BODY)
            .unwrap()
            .grounded
    );
    run.checkpoint().unwrap();
}

fn exact_continuation(run: &mut Engine) {
    let checkpoint =
        serde_json::from_str(&serde_json::to_string(&run.checkpoint().unwrap()).unwrap()).unwrap();
    let mut restored = run.restored_candidate(checkpoint).unwrap();
    for tick in 0..80 {
        let input = if tick < 45 {
            fixture::input(0.6, 0.7, 0.5)
        } else {
            InputState::default()
        };
        run.step(input.clone()).unwrap();
        restored.step(input).unwrap();
        assert_eq!(
            run.snapshot().unwrap(),
            restored.snapshot().unwrap(),
            "tick {tick}"
        );
        assert_eq!(
            run.checkpoint().unwrap(),
            restored.checkpoint().unwrap(),
            "tick {tick}"
        );
    }
}

#[test]
fn checkpoints_resume_every_complete_state_at_contact_and_midair() {
    let mut contact = engine();
    contact.advance(90, fixture::input(0., 1., 0.)).unwrap();
    assert!(receipt(&contact).blocked);
    exact_continuation(&mut contact);
    let mut airborne = engine();
    airborne.advance(40, InputState::default()).unwrap();
    let mut jump = fixture::input(0., 0.5, 0.2);
    jump.actions.insert("fixture.jump".into(), 1.);
    airborne.step(jump).unwrap();
    airborne.advance(12, fixture::input(0., 0.5, 0.2)).unwrap();
    assert!(
        !airborne
            .world()
            .get::<CharacterMotor>(fixture::BODY)
            .unwrap()
            .grounded
    );
    exact_continuation(&mut airborne);
}

#[test]
fn authored_binding_rejects_wrong_ancestry_authority_axes_frame_and_pivot() {
    for case in [
        "missing",
        "self",
        "detached",
        "physical_rig",
        "axes",
        "scale",
        "tilted",
        "pivot",
        "duplicate",
    ] {
        let mut scene = fixture::scene();
        match case {
            "missing" => {
                component(&mut scene, fixture::BODY, CHARACTER_ROOT_MOTION)["rig"] =
                    json!("89000000-0000-4000-8000-000000000099")
            }
            "self" => {
                component(&mut scene, fixture::BODY, CHARACTER_ROOT_MOTION)["rig"] =
                    json!(fixture::BODY)
            }
            "detached" => scene.entities.get_mut(fixture::RIG_OWNER).unwrap().parent = None,
            "physical_rig" => {
                scene
                    .entities
                    .get_mut(fixture::RIG_OWNER)
                    .unwrap()
                    .components
                    .insert(
                        engine_physics::RIGID_BODY.into(),
                        json!(engine_physics::RigidBody::default()),
                    );
            }
            "axes" => {
                component(&mut scene, fixture::RIG_OWNER, ROOT_MOTION)["axes"] =
                    json!([true, true, true])
            }
            "scale" => {
                component(&mut scene, fixture::RIG_OWNER, "engine.transform3d@1")["scale"] =
                    json!([1, 1, 1])
            }
            "tilted" => {
                component(&mut scene, fixture::RIG_OWNER, "engine.transform3d@1")["rotation"] =
                    json!(glam::Quat::from_rotation_x(0.2).to_array())
            }
            "pivot" => {
                component(&mut scene, fixture::RIG_OWNER, "engine.transform3d@1")["translation"]
                    [0] = json!(0.2)
            }
            "duplicate" => {
                let body = scene.entities[fixture::BODY].clone();
                scene
                    .entities
                    .insert("89000000-0000-4000-8000-000000000099".into(), body);
            }
            _ => unreachable!(),
        }
        assert!(
            fixture::builder().unwrap().build(scene, 23).is_err(),
            "admitted {case}"
        );
    }
}

#[test]
fn late_stale_duplicate_conflicting_or_invalid_requests_fail_before_body_movement() {
    for case in ["stale", "duplicate", "manual", "binding", "frame", "pivot"] {
        let mut builder = fixture::builder().unwrap();
        builder
            .register_resource(
                "fixture.injection@1",
                Injection { case: case.into() },
                |_| Ok(()),
            )
            .unwrap();
        builder
            .add_system(
                SystemDescriptor::new("fixture.corrupt_before_bridge")
                    .after("features.animation_blend")
                    .before("physics.root_motion"),
                |world, context| {
                    if context.tick != 1 {
                        return Ok(());
                    }
                    let case = world.resource::<Injection>().unwrap().case.clone();
                    match case.as_str() {
                        "stale" => {
                            world
                                .get_mut::<RootMotionState>(fixture::RIG_OWNER)
                                .unwrap()
                                .sampled_tick = 0
                        }
                        "duplicate" => {
                            world
                                .get_mut::<CharacterRootMotionState>(fixture::BODY)
                                .unwrap()
                                .sample
                                .as_mut()
                                .unwrap()
                                .tick = context.tick
                        }
                        "manual" => submit_character_motion(
                            world,
                            fixture::BODY,
                            CharacterMotionRequest {
                                tick: context.tick,
                                displacement: [0.; 3],
                                delta_yaw: 0.,
                            },
                        )?,
                        "binding" => {
                            world
                                .get_mut::<CharacterRootMotion>(fixture::BODY)
                                .unwrap()
                                .rig = fixture::WALL.into()
                        }
                        "frame" => {
                            world
                                .get_mut::<Transform>(fixture::RIG_OWNER)
                                .unwrap()
                                .scale[0] *= 2.
                        }
                        "pivot" => {
                            world
                                .get_mut::<Transform>(fixture::RIG_OWNER)
                                .unwrap()
                                .translation[0] = 0.2
                        }
                        _ => unreachable!(),
                    }
                    Ok(())
                },
            )
            .unwrap();
        let mut run = builder.build(fixture::scene(), 23).unwrap();
        run.step(InputState::default()).unwrap();
        let previous = run.world().get::<Transform>(fixture::BODY).unwrap().clone();
        assert!(
            run.step(fixture::input(1., 0., 0.)).is_err(),
            "accepted {case}"
        );
        assert_eq!(
            run.world().get::<Transform>(fixture::BODY),
            Some(&previous),
            "{case}"
        );
    }
}

#[test]
fn resigned_checkpoint_corruption_is_rejected_without_changing_the_running_world() {
    let mut run = engine();
    run.advance(35, fixture::input(0.3, 0.6, 0.7)).unwrap();
    let original = run.checkpoint().unwrap();
    for case in [
        "missing", "rig", "matrix", "affine", "tick", "delta", "yaw", "root", "receipt",
    ] {
        let mut changed = original.clone();
        match case {
            "missing" => {
                changed
                    .scene
                    .entities
                    .get_mut(fixture::BODY)
                    .unwrap()
                    .components
                    .remove(CHARACTER_ROOT_MOTION_STATE);
            }
            "rig" => {
                component(
                    &mut changed.scene,
                    fixture::BODY,
                    CHARACTER_ROOT_MOTION_STATE,
                )["rig"] = json!(fixture::WALL)
            }
            "matrix" => {
                let state = component(
                    &mut changed.scene,
                    fixture::BODY,
                    CHARACTER_ROOT_MOTION_STATE,
                );
                let mut matrix: [[f32; 4]; 4] =
                    serde_json::from_value(state["sample"]["rig_matrix_before"].clone()).unwrap();
                let rotated = glam::Mat4::from_rotation_y(0.2) * Mat4::from_cols_array_2d(&matrix);
                matrix = rotated.to_cols_array_2d();
                state["sample"]["rig_matrix_before"] = json!(matrix);
            }
            "affine" => {
                component(
                    &mut changed.scene,
                    fixture::BODY,
                    CHARACTER_ROOT_MOTION_STATE,
                )["sample"]["rig_matrix_before"][0][3] = json!(0.1)
            }
            "tick" => {
                component(
                    &mut changed.scene,
                    fixture::BODY,
                    CHARACTER_ROOT_MOTION_STATE,
                )["sample"]["tick"] = json!(0)
            }
            "delta" => {
                component(
                    &mut changed.scene,
                    fixture::BODY,
                    CHARACTER_ROOT_MOTION_STATE,
                )["sample"]["local_delta"][0] = json!(0.1)
            }
            "yaw" => {
                component(
                    &mut changed.scene,
                    fixture::BODY,
                    CHARACTER_ROOT_MOTION_STATE,
                )["sample"]["delta_yaw"] = json!(0.1)
            }
            "root" => {
                component(&mut changed.scene, fixture::RIG_OWNER, ROOT_MOTION_STATE)["delta"][0] =
                    json!(0.1)
            }
            "receipt" => {
                component(&mut changed.scene, fixture::BODY, CHARACTER_MOTION)["receipt"]["requested_displacement"]
                    [0] = json!(0.1)
            }
            _ => unreachable!(),
        }
        rechecksum(&mut changed);
        assert!(run.restore(changed).is_err(), "accepted {case}");
        assert_eq!(
            run.checkpoint().unwrap(),
            original,
            "restore changed state for {case}"
        );
    }
}

#[test]
fn bridge_requires_its_explicit_plugin_dependencies() {
    assert!(
        engine_core::EngineBuilder::new()
            .add_plugin(PhysicsRootMotionPlugin)
            .is_err()
    );
}

#[test]
fn resampling_after_physics_rejects_the_consumed_sample_and_quarantines_the_tick() {
    let mut builder = fixture::builder().unwrap();
    builder
        .add_system(
            SystemDescriptor::new("fixture.late_graph_control")
                .after("physics.step")
                .before("physics.root_motion.complete"),
            |world, _| engine_features::pause_blend_graph(world, fixture::RIG_OWNER),
        )
        .unwrap();
    let mut run = builder.build(fixture::scene(), 23).unwrap();
    let error = run.step(fixture::input(0., 1., 0.5)).unwrap_err();
    assert!(error.contains("physics.root_motion.complete"), "{error}");
    assert!(run.checkpoint().is_err());
    assert!(
        run.step(InputState::default())
            .unwrap_err()
            .contains("faulted")
    );
    // Physics already applied the original request. The rejection is quarantine,
    // not a claim that arbitrary preceding system writes were rolled back.
    assert!(receipt(&run).requested_displacement[2] < 0.);
    assert_eq!(
        run.world()
            .get::<RootMotionState>(fixture::RIG_OWNER)
            .unwrap()
            .delta,
        [0.; 3]
    );
}
