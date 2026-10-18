#[path = "../examples/support/top_down.rs"]
mod fixture;

use engine_core::{Checkpoint, InputState, SystemDescriptor, Transform};
use engine_physics2d::*;
use fixture::*;
use serde_json::json;

const OTHER: &str = "d2d00000-0000-4000-8000-000000000004";

#[test]
fn restart_teleports_and_stops_a_moving_motor_without_writing_solver_velocity() {
    let mut app = builder().unwrap();
    app.register_action("restart", "Reset the actor", 0., 1.)
        .unwrap();
    app.add_system(
        SystemDescriptor::new("test.restart")
            .after("top_down_fixture.controls")
            .before("physics2d.step"),
        |world, context| {
            if context.input.action("restart") > 0. {
                let pose = world.get_mut::<Transform>(PLAYER).unwrap();
                pose.translation[0] = -3.;
                pose.translation[1] = -2.;
                set_top_down_velocity(world, PLAYER, [0.; 2])?;
            }
            Ok(())
        },
    )
    .unwrap();
    let mut run = app.build(scene(), 1).unwrap();
    run.step(input([6., 0.])).unwrap();
    assert_ne!(
        run.world().get::<RigidBody2d>(PLAYER).unwrap().velocity,
        [0.; 2]
    );
    let mut restart = InputState::default();
    restart.actions.insert("restart".into(), 1.);
    run.step(restart).unwrap();
    assert_eq!(
        run.world().get::<Transform>(PLAYER).unwrap().translation,
        [-3., -2., 2.]
    );
    assert_eq!(receipt(&run).applied_translation, [0.; 2]);
    assert_eq!(
        run.world().get::<RigidBody2d>(PLAYER).unwrap().velocity,
        [0.; 2]
    );
    let checkpoint = run.checkpoint().unwrap();
    // An uninterrupted reference and a restored copy must continue identically.
    run.advance(10, InputState::default()).unwrap();
    let expected = run.checkpoint().unwrap();
    run.restore(checkpoint).unwrap();
    run.advance(10, InputState::default()).unwrap();
    assert_eq!(run.checkpoint().unwrap(), expected);
}

fn resign(checkpoint: &mut Checkpoint) {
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
fn circle_sweeps_slide_and_preserve_full_checkpoint_continuation() {
    let report = run_conformance().unwrap();
    assert_eq!(report["trials"].as_array().unwrap().len(), 7);
}

#[test]
fn diagonal_speed_is_clamped_by_magnitude_without_gravity_or_depth_changes() {
    let mut source = scene();
    source.entities.remove(WALL);
    source
        .entities
        .get_mut(PLAYER)
        .unwrap()
        .components
        .get_mut(TOP_DOWN_CONTROLLER2D)
        .unwrap()["max_speed"] = json!(6.);
    let mut run = builder().unwrap().build(source, 1).unwrap();
    run.step(input([1000., 1000.])).unwrap();
    let result = receipt(&run);
    assert!((glam::Vec2::from_array(result.requested_translation).length() - 0.1).abs() < 1e-6);
    assert_eq!(
        result.requested_translation[0],
        result.requested_translation[1]
    );
    assert!(!result.blocked);
    assert_eq!(
        run.world().get::<Transform>(PLAYER).unwrap().translation[2],
        2.
    );
    run.advance(20, InputState::default()).unwrap();
    let position = receipt(&run).end_position;
    assert_eq!(position[0], position[1]);
    run.step(input([0.; 2])).unwrap();
    run.advance(20, InputState::default()).unwrap();
    assert_eq!(receipt(&run).end_position, position);
}

#[test]
fn high_speed_cannot_tunnel_through_a_thin_wall_and_can_retreat() {
    let mut run = builder().unwrap().build(scene(), 1).unwrap();
    run.step(input([100., 0.])).unwrap();
    let hit = receipt(&run);
    assert!(hit.blocked);
    assert_eq!(hit.hits, [WALL]);
    assert!(
        hit.end_position[0] > 1.37 && hit.end_position[0] < 1.4,
        "{hit:?}"
    );
    assert!(hit.end_position[1].abs() < 1e-5, "{hit:?}");
    run.advance(4, InputState::default()).unwrap();
    run.step(input([-60., 0.])).unwrap();
    assert!(!receipt(&run).blocked);
    assert!(receipt(&run).end_position[0] < 0.4);
}

#[test]
fn rotated_wall_sliding_is_safe_and_makes_tangent_progress_in_each_quadrant() {
    for angle in [
        0.,
        std::f32::consts::FRAC_PI_2,
        std::f32::consts::PI,
        -std::f32::consts::FRAC_PI_2,
    ] {
        let mut source = scene();
        let rotation = glam::Quat::from_rotation_z(angle);
        let wall_rotation = rotation * glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_4);
        let center = rotation * glam::Vec3::new(2., 0., 0.);
        let transform = source
            .entities
            .get_mut(WALL)
            .unwrap()
            .components
            .get_mut("engine.transform3d@1")
            .unwrap();
        transform["translation"] = json!(center.to_array());
        transform["rotation"] = json!(wall_rotation.to_array());
        let direction = rotation * glam::Vec3::new(100., 0., 0.);
        let mut run = builder().unwrap().build(source, 1).unwrap();
        run.step(input([direction.x, direction.y])).unwrap();
        let result = receipt(&run);
        let end = rotation.inverse()
            * glam::Vec3::new(result.end_position[0], result.end_position[1], 0.);
        assert!(result.blocked, "{angle}: {result:?}");
        assert!(
            end.x > 1.3 && end.x < 1.6 && end.y < -0.1,
            "{angle}: {end:?}"
        );
        // The expanded wall half-space provides an independent geometric bound.
        // GJK may stop conservatively outside it; contact-distance optimality is
        // not required, but penetration or a broken slide must fail this test.
        assert!(
            end.x + end.y <= 2. - 0.62 * std::f32::consts::SQRT_2 + 1e-5,
            "{angle}: {end:?}"
        );
    }
}

#[test]
fn slide_budget_exhaustion_is_observable_and_does_not_apply_unchecked_motion() {
    let mut source = scene();
    source
        .entities
        .get_mut(PLAYER)
        .unwrap()
        .components
        .get_mut(TOP_DOWN_CONTROLLER2D)
        .unwrap()["max_slide_iterations"] = json!(1);
    let mut run = builder().unwrap().build(source, 1).unwrap();
    run.step(input([100., 40.])).unwrap();
    assert!(receipt(&run).iteration_limit_reached);
    assert!(receipt(&run).blocked);
    assert!(receipt(&run).end_position[0] < 1.4);
}

#[test]
fn collider_tiles_and_other_motors_use_actual_geometry_and_stable_order() {
    let mut source = scene();
    source.entities.remove(WALL);
    let mut tile = body([2., 1., 0.], [1.; 3], false);
    tile.components.insert(
        TILE_COLLIDER2D.into(),
        json!(TileCollider2d {
            size: [1, 2],
            cell_size: [0.1, 1.],
            cells: vec![true, true],
            shapes: None
        }),
    );
    source.entities.insert(WALL.into(), tile);
    let mut other = source.entities[PLAYER].clone();
    other.components.get_mut("engine.transform3d@1").unwrap()["translation"] = json!([-2., 0., 2.]);
    other.components.get_mut(TOP_DOWN_MOTOR2D).unwrap()["desired_velocity"] = json!([100., 0.]);
    source.entities.insert(OTHER.into(), other);
    let mut run = builder().unwrap().build(source, 1).unwrap();
    run.step(input([100., 0.])).unwrap();
    run.step(input([100., 0.])).unwrap();
    assert!(receipt(&run).blocked);
    assert_eq!(receipt(&run).hits, [WALL]);
    let other = run
        .world()
        .get::<TopDownMotor2d>(OTHER)
        .unwrap()
        .receipt
        .as_ref()
        .unwrap();
    assert!(other.blocked);
    assert_eq!(other.hits, [PLAYER]);
    assert!(other.end_position[0] + 1. <= receipt(&run).end_position[0]);
}

#[test]
fn invalid_shape_authority_bounds_and_orphan_motor_are_rejected() {
    for mutation in [
        "shape",
        "dynamic",
        "rotation",
        "sensor",
        "platformer",
        "platform",
        "missing_motor",
        "orphan_motor",
        "speed",
        "skin",
        "iterations",
    ] {
        let mut source = scene();
        let components = &mut source.entities.get_mut(PLAYER).unwrap().components;
        match mutation {
            "shape" => components.get_mut(COLLIDER2D).unwrap()["shape"] = json!("box"),
            "dynamic" => components.get_mut(RIGID_BODY2D).unwrap()["kind"] = json!("dynamic"),
            "rotation" => components.get_mut(RIGID_BODY2D).unwrap()["lock_rotation"] = json!(false),
            "sensor" => components.get_mut(COLLIDER2D).unwrap()["sensor"] = json!(true),
            "platformer" => {
                components.insert(
                    CHARACTER_CONTROLLER2D.into(),
                    json!(CharacterController2d::default()),
                );
                components.insert(CHARACTER_MOTOR2D.into(), json!(CharacterMotor2d::default()));
            }
            "platform" => {
                components.insert(
                    CHARACTER_PLATFORM2D.into(),
                    json!(CharacterPlatform2d::default()),
                );
            }
            "missing_motor" => {
                components.remove(TOP_DOWN_MOTOR2D);
            }
            "orphan_motor" => {
                components.remove(TOP_DOWN_CONTROLLER2D);
            }
            "speed" => components.get_mut(TOP_DOWN_CONTROLLER2D).unwrap()["max_speed"] = json!(0.),
            "skin" => components.get_mut(TOP_DOWN_CONTROLLER2D).unwrap()["skin_width"] = json!(0.3),
            "iterations" => {
                components.get_mut(TOP_DOWN_CONTROLLER2D).unwrap()["max_slide_iterations"] =
                    json!(9)
            }
            _ => unreachable!(),
        }
        assert!(
            builder().unwrap().build(source, 1).is_err(),
            "accepted {mutation}"
        );
    }
}

#[test]
fn receipt_tampering_and_post_physics_intent_edits_are_rejected() {
    let source = scene();
    let mut run = builder().unwrap().build(source.clone(), 1).unwrap();
    run.step(input([100., 0.])).unwrap();
    let saved = run.checkpoint().unwrap();
    for mutation in ["future_tick", "applied", "blocked", "intent"] {
        let mut forged = saved.clone();
        let motor = forged
            .scene
            .entities
            .get_mut(PLAYER)
            .unwrap()
            .components
            .get_mut(TOP_DOWN_MOTOR2D)
            .unwrap();
        match mutation {
            "future_tick" => motor["receipt"]["tick"] = json!(100),
            "applied" => motor["receipt"]["applied_translation"] = json!([0., 0.]),
            "blocked" => motor["receipt"]["blocked"] = json!(false),
            "intent" => motor["desired_velocity"] = json!([0., 0.]),
            _ => unreachable!(),
        }
        // Patch both copies to exercise intrinsic/clock validation, except the
        // intent case which must prove component/backend agreement independently.
        if mutation != "intent" {
            forged.resources.get_mut(PHYSICS2D_STATE).unwrap()["links"][PLAYER]["top_down_motor"] =
                motor.clone();
        }
        resign(&mut forged);
        assert!(run.restore(forged).is_err(), "accepted {mutation}");
        assert_eq!(run.checkpoint().unwrap(), saved);
    }
    let mut late = builder().unwrap();
    late.add_system(
        SystemDescriptor::new("test.late").after("physics2d.step"),
        |world, _| set_top_down_velocity(world, PLAYER, [5., 0.]),
    )
    .unwrap();
    let mut late = late.build(source, 1).unwrap();
    assert!(late.step(InputState::default()).is_err());
}

#[test]
fn reconciliation_preserves_completed_receipts_and_pending_intent() {
    let mut run = builder().unwrap().build(scene(), 1).unwrap();
    run.step(input([10., 0.])).unwrap();
    let before = run.snapshot().unwrap();
    let same = run.edited_candidate(|_| Ok(())).unwrap();
    assert_eq!(same.snapshot().unwrap(), before);
    let pending = run
        .edited_candidate(|world| set_top_down_velocity(world, PLAYER, [-12., 0.]))
        .unwrap();
    assert_eq!(receipt(&pending), receipt(&run));
    let saved = pending.checkpoint().unwrap();
    let mut resumed = builder()
        .unwrap()
        .restore_checkpoint(scene(), saved)
        .unwrap();
    resumed.step(InputState::default()).unwrap();
    assert_eq!(
        receipt(&resumed).requested_translation,
        [-12. * (1. / engine_core::TICK_HZ as f32), 0.]
    );
    assert!(
        resumed
            .edited_candidate(|world| set_velocity(world, PLAYER, [1., 0.], 0.))
            .is_err()
    );
}

#[test]
fn historical_hits_survive_obstacle_removal_without_creating_entity_ownership() {
    let mut run = builder().unwrap().build(scene(), 1).unwrap();
    run.step(input([100., 0.])).unwrap();
    assert_eq!(receipt(&run).hits, [WALL]);
    let removed = run
        .edited_candidate(|world| {
            world.despawn(WALL)?;
            Ok(())
        })
        .unwrap();
    assert_eq!(receipt(&removed), receipt(&run));
    assert!(!removed.world().contains(WALL));
    assert!(
        removed.catalog()["components"][TOP_DOWN_MOTOR2D]
            .get("entity_references")
            .is_none()
    );
}

#[test]
fn queued_once_survives_restore_and_is_consumed_before_completed_publication() {
    let mut source = scene();
    source.entities.remove(WALL);
    let run = builder().unwrap().build(source.clone(), 1).unwrap();
    let mut queued = run
        .edited_candidate(|world| submit_top_down_velocity_once(world, PLAYER, [12., 0.]))
        .unwrap();
    assert_eq!(
        queued
            .world()
            .get::<TopDownMotor2d>(PLAYER)
            .unwrap()
            .intent_mode,
        TopDownIntentMode2d::Once
    );
    let mut restored = builder()
        .unwrap()
        .restore_checkpoint(source, queued.checkpoint().unwrap())
        .unwrap();
    queued.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    assert_eq!(queued.checkpoint().unwrap(), restored.checkpoint().unwrap());
    assert_eq!(receipt(&queued).intent_mode, TopDownIntentMode2d::Once);
    assert_eq!(
        queued
            .world()
            .get::<TopDownMotor2d>(PLAYER)
            .unwrap()
            .desired_velocity,
        [0.; 2]
    );
    let endpoint = receipt(&queued).end_position;
    queued.advance(5, InputState::default()).unwrap();
    assert_eq!(receipt(&queued).end_position, endpoint);
    assert_eq!(receipt(&queued).intent_mode, TopDownIntentMode2d::Held);
}

#[test]
fn queued_once_can_be_cancelled_before_the_physical_tick() {
    let run = builder().unwrap().build(scene(), 1).unwrap();
    let queued = run
        .edited_candidate(|world| submit_top_down_velocity_once(world, PLAYER, [12., 0.]))
        .unwrap();
    let mut stopped = queued
        .edited_candidate(|world| set_top_down_velocity(world, PLAYER, [0.; 2]))
        .unwrap();
    stopped.step(InputState::default()).unwrap();
    assert_eq!(receipt(&stopped).requested_translation, [0.; 2]);
    assert_eq!(receipt(&stopped).end_position, [0.; 2]);
}

#[test]
fn pause_save_and_single_resume_preserve_a_moving_solver() {
    let mut app = builder().unwrap();
    app.enable_player_controls("pause").unwrap();
    let mut run = app.clone().build(scene(), 1).unwrap();
    run.step(input([6., 0.])).unwrap();
    let moving = receipt(&run).clone();
    let tick = run.tick();
    run.set_player_paused(true).unwrap();
    let paused = run.checkpoint().unwrap();
    run.advance(20, input([6., 0.])).unwrap();
    assert_eq!(run.tick(), tick);
    assert_eq!(receipt(&run), &moving);
    assert_eq!(run.checkpoint().unwrap(), paused);
    let json = serde_json::to_string(&paused).unwrap();
    let mut restored = app
        .restore_checkpoint(scene(), serde_json::from_str(&json).unwrap())
        .unwrap();
    for runtime in [&mut run, &mut restored] {
        runtime.set_player_paused(false).unwrap();
        runtime.advance(10, input([-6., 0.])).unwrap();
    }
    assert_eq!(run.tick(), tick + 10);
    assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
}

#[test]
fn inactive_motor_keeps_pose_and_restores_before_resuming() {
    let mut app = builder().unwrap();
    app.add_plugin(engine_core::activation::ActivationPlugin)
        .unwrap();
    let mut run = app.build(scene(), 1).unwrap();
    run.step(input([3., 0.])).unwrap();
    run = run
        .edited_candidate(|w| w.set_entity_active(PLAYER, false))
        .unwrap();
    let pose = run.world().get::<Transform>(PLAYER).unwrap().clone();
    let saved = run.checkpoint().unwrap();
    run.advance(4, input([3., 0.])).unwrap();
    assert_eq!(&pose, run.world().get::<Transform>(PLAYER).unwrap());
    let expected = run.checkpoint().unwrap();
    run.restore(saved).unwrap();
    run.advance(4, input([3., 0.])).unwrap();
    assert_eq!(expected, run.checkpoint().unwrap());
    run = run
        .edited_candidate(|w| w.set_entity_active(PLAYER, true))
        .unwrap();
    run.step(input([3., 0.])).unwrap();
    assert_ne!(&pose, run.world().get::<Transform>(PLAYER).unwrap());
}
